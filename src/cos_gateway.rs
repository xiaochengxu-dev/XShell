//! 壳内的 COS S3 网关：服务插件不再拿 SecretId/SecretKey，而是拿到一个带随机
//! token 的本机回环 endpoint。请求由壳代签并发往壳的默认 COS 连接。
//!
//! v1 只服务当前 xdrive 的 S3 驱动：支持 GET/HEAD/PUT/DELETE、ListBuckets、
//! EnsureBucket、ListObjectsV2、Get/Put/Delete/Copy；暂不做 multipart（xdrive
//! 的单文件上传使用已知大小的 PutObject，不上 multipart）。
//!
//! 安全边界：只监听 127.0.0.1；token 在路径里且每个 App 独立；不打印、不审计
//! token 或密钥值。

use std::collections::HashMap;
use std::fs::{File, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use std::thread;
use std::time::Duration;

use serde_json::json;

const MAX_HEAD_BYTES: usize = 64 * 1024;
const MAX_BODY_BYTES: u64 = 40 * 1024 * 1024 * 1024;

struct Tokens {
    by_app: HashMap<String, String>,
    by_token: HashMap<String, Grant>,
}

#[derive(Clone)]
struct Grant {
    app_id: String,
    prefix: bool,
}

struct Gateway {
    addr: SocketAddr,
    data_root: PathBuf,
    tokens: Mutex<Tokens>,
    agent: ureq::Agent,
    audit: crate::audit::Audit,
    upstream_override: Option<String>,
}

static GATEWAY: OnceLock<Result<Arc<Gateway>, String>> = OnceLock::new();

/// 为某个 App 取得（首次时启动）网关 endpoint。endpoint 自带 token。
pub fn endpoint_for(data_root: &Path, app_id: &str, prefix: bool) -> Result<String, String> {
    let gw = match GATEWAY.get_or_init(|| start(data_root)) {
        Ok(gw) => gw.clone(),
        Err(e) => return Err(e.clone()),
    };
    if prefix {
        gw.ensure_prefix_migration(app_id)?;
    }
    Ok(gw.endpoint_for(app_id, prefix))
}

fn start(data_root: &Path) -> Result<Arc<Gateway>, String> {
    let listener =
        TcpListener::bind(("127.0.0.1", 0)).map_err(|e| format!("启动 COS 网关监听失败：{e}"))?;
    let addr = listener
        .local_addr()
        .map_err(|e| format!("读取 COS 网关地址失败：{e}"))?;
    let cfg = ureq::config::Config::builder()
        .timeout_global(None)
        .http_status_as_error(false)
        .user_agent(concat!("XShellCosGateway/", env!("CARGO_PKG_VERSION")))
        .build();
    let gateway = Arc::new(Gateway {
        addr,
        data_root: data_root.to_path_buf(),
        tokens: Mutex::new(Tokens {
            by_app: HashMap::new(),
            by_token: HashMap::new(),
        }),
        agent: ureq::Agent::new_with_config(cfg),
        audit: crate::audit::Audit::new(data_root),
        upstream_override: None,
    });
    let worker = gateway.clone();
    thread::spawn(move || {
        for stream in listener.incoming() {
            match stream {
                Ok(stream) => {
                    let gateway = worker.clone();
                    thread::spawn(move || handle_client(stream, gateway));
                }
                Err(_) => break,
            }
        }
    });
    Ok(gateway)
}

impl Gateway {
    fn endpoint_for(&self, app_id: &str, prefix: bool) -> String {
        let mut tokens = self.tokens.lock().unwrap_or_else(|e| e.into_inner());
        let key = format!("{app_id}:{}", if prefix { "app" } else { "root" });
        if let Some(token) = tokens.by_app.get(&key) {
            return format!("http://{}/{}", self.addr, token);
        }
        // 同一 App 切换 root/prefix 时，旧 token 立即失效，避免两种作用域并存。
        let old_keys: Vec<String> = tokens
            .by_app
            .keys()
            .filter(|k| k.starts_with(&format!("{app_id}:")))
            .cloned()
            .collect();
        for old_key in old_keys {
            if let Some(old_token) = tokens.by_app.remove(&old_key) {
                tokens.by_token.remove(&old_token);
            }
        }
        let token = uuid::Uuid::new_v4().simple().to_string();
        tokens.by_app.insert(key, token.clone());
        tokens.by_token.insert(
            token.clone(),
            Grant {
                app_id: app_id.to_string(),
                prefix,
            },
        );
        format!("http://{}/{}", self.addr, token)
    }

    fn grant_for(&self, token: &str) -> Option<Grant> {
        self.tokens
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .by_token
            .get(token)
            .cloned()
    }

    /// 旧壳把 xdrive 放在桶根；启用 `apps/<app_id>/` 前缀前，先把桶根对象复制到新前缀。
    ///
    /// 复制保留原件、不删数据；迁移标记按桶/地域/前缀记录，避免每次启动重复复制。
    fn ensure_prefix_migration(&self, app_id: &str) -> Result<(), String> {
        if app_id.is_empty()
            || !app_id
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
        {
            return Err("app id 不合法，无法执行 COS 前缀迁移".into());
        }
        let cfg = load_config(self)?;
        let prefix = crate::cos::app_prefix(app_id);
        let marker = self
            .data_root
            .join("builtins")
            .join("cos")
            .join("prefix-migrations")
            .join(format!("{app_id}.json"));
        if let Ok(raw) = std::fs::read_to_string(&marker)
            && let Ok(v) = serde_json::from_str::<serde_json::Value>(&raw)
            && v.get("bucket").and_then(|x| x.as_str()) == Some(cfg.bucket.as_str())
            && v.get("region").and_then(|x| x.as_str()) == Some(cfg.region.as_str())
            && v.get("prefix").and_then(|x| x.as_str()) == Some(prefix.as_str())
        {
            return Ok(());
        }

        let profile = crate::secrets::Profiles::new(&self.data_root)
            .get(&cfg.profile_id)
            .ok_or_else(|| "壳 COS 连接的凭据不存在".to_string())?;
        let (ak, sk) = profile.read_values()?;
        let creds = crate::cos::Creds {
            access_key: ak,
            secret_key: sk,
        };
        let client = crate::cos::Client::new();
        let objects = client.list_objects(&creds, &cfg.bucket, &cfg.region, "")?;
        let mut migrated = 0usize;
        for obj in objects {
            let top = obj.key.split('/').next().unwrap_or("");
            if top == "apps" || top == "xshell" {
                continue;
            }
            let dst = format!("{prefix}{}", obj.key);
            client.copy_object(&creds, &cfg.bucket, &cfg.region, &obj.key, &dst)?;
            migrated += 1;
        }
        if let Some(dir) = marker.parent() {
            std::fs::create_dir_all(dir).map_err(|e| format!("创建前缀迁移标记目录失败：{e}"))?;
        }
        let body = serde_json::json!({
            "bucket": cfg.bucket,
            "region": cfg.region,
            "prefix": prefix,
            "migrated": migrated,
            "at": crate::util::now_ms(),
        });
        let tmp = marker.with_extension(format!(
            "json.tmp-{}-{}",
            std::process::id(),
            uuid::Uuid::new_v4().simple()
        ));
        std::fs::write(
            &tmp,
            serde_json::to_vec_pretty(&body).map_err(|e| e.to_string())?,
        )
        .map_err(|e| format!("写前缀迁移标记失败：{e}"))?;
        std::fs::rename(&tmp, &marker).map_err(|e| {
            let _ = std::fs::remove_file(&tmp);
            format!("替换前缀迁移标记失败：{e}")
        })?;
        self.audit.record(
            "cos.prefix_migrate",
            Some(app_id),
            serde_json::json!({
                "bucket": cfg.bucket,
                "migrated": migrated,
                "prefix": prefix,
            }),
        );
        Ok(())
    }
}

struct RequestHead {
    method: String,
    target: String,
    headers: Vec<(String, String)>,
    leftover: Vec<u8>,
}

struct TempBody {
    path: PathBuf,
}

impl Drop for TempBody {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

fn handle_client(mut stream: TcpStream, gateway: Arc<Gateway>) {
    let _ = stream.set_read_timeout(Some(Duration::from_secs(120)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(120)));
    let result = serve(&mut stream, &gateway);
    if let Err((status, code, message)) = result {
        let _ = write_error(&mut stream, status, &code, &message);
    }
}

fn serve(stream: &mut TcpStream, gateway: &Gateway) -> Result<(), (u16, String, String)> {
    let head = read_head(stream).map_err(|e| (400, "BadRequest".into(), e))?;
    let (path, query) = split_target(&head.target);
    let mut query = query.to_string();
    let rest = path.strip_prefix('/').unwrap_or(&path);
    let (token, tail) = rest.split_once('/').unwrap_or((rest, ""));
    let grant = gateway
        .grant_for(token)
        .ok_or_else(|| (403, "AccessDenied".into(), "COS 网关 token 无效".into()))?;
    let app_id = grant.app_id;
    let (bucket_hint, key) = if tail.is_empty() {
        ("", "")
    } else if let Some((bucket, key)) = tail.split_once('/') {
        (bucket, key)
    } else {
        (tail, "")
    };
    let bucketless = bucket_hint.is_empty();
    let method = head.method.as_str();
    if method == "GET" && bucketless {
        let cfg = load_config(gateway).map_err(|e| (503, "ServiceUnavailable".into(), e))?;
        let body = list_buckets_xml(&cfg.bucket, &cfg.region);
        write_xml(stream, 200, &body).map_err(write_err)?;
        gateway.audit.record(
            "cos.gateway",
            Some(&app_id),
            json!({ "method": "GET", "key": "", "status": 200, "op": "ListBuckets" }),
        );
        return Ok(());
    }
    if bucketless {
        return Err((400, "InvalidRequest".into(), "缺少桶名".into()));
    }
    let cfg = load_config(gateway).map_err(|e| (503, "ServiceUnavailable".into(), e))?;
    if method == "PUT" && key.is_empty() && query.is_empty() {
        write_empty(stream, 200).map_err(write_err)?;
        gateway.audit.record(
            "cos.gateway",
            Some(&app_id),
            json!({ "method": "PUT", "key": "", "status": 200, "op": "EnsureBucket" }),
        );
        return Ok(());
    }

    let app_prefix = if grant.prefix {
        crate::cos::app_prefix(&app_id)
    } else {
        String::new()
    };
    let mut key = key.to_string();
    let mut is_list = false;
    if !app_prefix.is_empty() {
        if !key.is_empty() {
            key = format!("{app_prefix}{key}");
        }
        if let Some(prefixed) = crate::cos::prefix_list_query(&query, &app_prefix) {
            query = prefixed;
            is_list = true;
        }
    }

    let expect_continue = head
        .headers
        .iter()
        .any(|(k, v)| k == "expect" && v.eq_ignore_ascii_case("100-continue"));
    let content_length = head
        .headers
        .iter()
        .find(|(k, _)| k == "content-length")
        .and_then(|(_, v)| v.trim().parse::<u64>().ok());
    if let Some(len) = content_length
        && len > MAX_BODY_BYTES
    {
        return Err((413, "EntityTooLarge".into(), "请求体超过网关上限".into()));
    }
    if expect_continue {
        stream
            .write_all(b"HTTP/1.1 100 Continue\r\n\r\n")
            .map_err(write_err)?;
        stream.flush().map_err(write_err)?;
    }
    let (body_file, _temp) = match content_length {
        Some(len) if len > 0 => {
            let (file, temp) = spool_body(stream, &head.leftover, len, &gateway.data_root)
                .map_err(|e| (400, "InvalidRequest".into(), e))?;
            (Some(file), Some(temp))
        }
        _ => (None, None),
    };

    let host = crate::cos::gateway_host(&cfg.bucket, &cfg.region)
        .map_err(|e| (503, "ServiceUnavailable".into(), e))?;
    let profile = crate::secrets::Profiles::new(&gateway.data_root)
        .get(&cfg.profile_id)
        .ok_or_else(|| {
            (
                503,
                "ServiceUnavailable".into(),
                "壳 COS 连接的凭据不存在".into(),
            )
        })?;
    let (access_key, secret_key) = profile
        .read_values()
        .map_err(|e| (503, "ServiceUnavailable".into(), e))?;
    let creds = crate::cos::Creds {
        access_key,
        secret_key,
    };
    let canonical_path = if key.is_empty() {
        "/".to_string()
    } else {
        format!("/{key}")
    };
    let mut extra_signed: Vec<(&'static str, String)> = Vec::new();
    for (name, value) in &head.headers {
        match name.as_str() {
            "content-type" => extra_signed.push(("content-type", value.clone())),
            "x-amz-copy-source" => extra_signed.push((
                "x-amz-copy-source",
                prefix_copy_source(value, &cfg.bucket, &app_prefix),
            )),
            _ => {}
        }
    }
    let auth = crate::cos::gateway_auth_headers(
        method,
        &host,
        &canonical_path,
        &query,
        &creds,
        &cfg.region,
        &extra_signed,
    )
    .map_err(|e| (502, "BadGateway".into(), e))?;
    let mut forward_headers: Vec<(String, String)> = Vec::new();
    for (name, value) in &head.headers {
        if matches!(
            name.as_str(),
            "host"
                | "authorization"
                | "x-amz-date"
                | "x-amz-content-sha256"
                | "content-length"
                | "transfer-encoding"
                | "connection"
                | "expect"
                | "accept-encoding"
                | "x-amz-security-token"
        ) {
            continue;
        }
        let value = if name == "x-amz-copy-source" {
            prefix_copy_source(value, &cfg.bucket, &app_prefix)
        } else {
            value.clone()
        };
        forward_headers.push((name.clone(), value));
    }
    forward_headers.push(("accept-encoding".into(), "identity".into()));
    forward_headers.extend(auth);

    let base = gateway
        .upstream_override
        .clone()
        .unwrap_or_else(|| format!("https://{host}"));
    let url = if query.is_empty() {
        format!("{base}{canonical_path}")
    } else {
        format!("{base}{canonical_path}?{query}")
    };
    let response = forward(&gateway.agent, method, &url, &forward_headers, body_file)
        .map_err(|e| (502, "BadGateway".into(), e))?;
    let status = response.status().as_u16();
    let response_headers: Vec<(String, String)> = response
        .headers()
        .iter()
        .map(|(k, v)| (k.as_str().to_string(), v.to_str().unwrap_or("").to_string()))
        .collect();
    let mut response_body = Some(response.into_body());
    let reason = ureq::http::StatusCode::from_u16(status)
        .ok()
        .and_then(|s| s.canonical_reason())
        .unwrap_or("");
    let mut rewritten: Option<Vec<u8>> = None;
    if is_list && !app_prefix.is_empty() && method != "HEAD" && status != 204 && status != 304 {
        if let Some(body) = response_body.take() {
            let reader = body.into_reader();
            let mut bytes = Vec::new();
            reader
                .take(16 * 1024 * 1024)
                .read_to_end(&mut bytes)
                .map_err(|e| (502, "BadGateway".into(), format!("读取列表响应失败：{e}")))?;
            rewritten = Some(strip_prefix_xml(&bytes, &app_prefix));
        }
    }
    let mut out = Vec::new();
    out.extend_from_slice(format!("HTTP/1.1 {status} {reason}\r\n").as_bytes());
    for (name, value) in &response_headers {
        if matches!(
            name.as_str(),
            "connection" | "transfer-encoding" | "keep-alive" | "proxy-connection"
        ) {
            continue;
        }
        if rewritten.is_some() && name.eq_ignore_ascii_case("content-length") {
            continue;
        }
        out.extend_from_slice(format!("{name}: {value}\r\n").as_bytes());
    }
    if let Some(bytes) = &rewritten {
        out.extend_from_slice(format!("content-length: {}\r\n", bytes.len()).as_bytes());
    }
    out.extend_from_slice(b"connection: close\r\n\r\n");
    stream.write_all(&out).map_err(write_err)?;
    if let Some(bytes) = rewritten {
        stream.write_all(&bytes).map_err(write_err)?;
    } else if method != "HEAD"
        && status != 204
        && status != 304
        && let Some(body) = response_body
    {
        let mut reader = body.into_reader();
        std::io::copy(&mut reader, stream).map_err(write_err)?;
    }
    stream.flush().map_err(write_err)?;
    gateway.audit.record(
        "cos.gateway",
        Some(&app_id),
        json!({
            "method": method,
            "key": key,
            "status": status,
            "op": if key.is_empty() { "Bucket" } else { "Object" },
        }),
    );
    Ok(())
}

struct ConfigView {
    bucket: String,
    region: String,
    profile_id: String,
}

fn load_config(gateway: &Gateway) -> Result<ConfigView, String> {
    let cfg = crate::cos::ConfigStore::new(&gateway.data_root).load();
    if !cfg.enabled || !cfg.is_ready() {
        return Err("壳内置 COS 未启用或默认连接不完整".into());
    }
    Ok(ConfigView {
        bucket: cfg.bucket.clone(),
        region: cfg.region.clone(),
        profile_id: cfg.profile_id.clone(),
    })
}

fn read_head(stream: &mut TcpStream) -> Result<RequestHead, String> {
    let mut buf = Vec::new();
    let mut chunk = [0u8; 8192];
    let header_end = loop {
        if let Some(pos) = find_header_end(&buf) {
            break pos;
        }
        if buf.len() > MAX_HEAD_BYTES {
            return Err("HTTP 头超过上限".into());
        }
        let n = stream.read(&mut chunk).map_err(|e| e.to_string())?;
        if n == 0 {
            return Err("连接在 HTTP 头结束前关闭".into());
        }
        buf.extend_from_slice(&chunk[..n]);
    };
    let head_text = std::str::from_utf8(&buf[..header_end]).map_err(|_| "HTTP 头不是 UTF-8")?;
    let mut lines = head_text.split("\r\n");
    let first = lines.next().ok_or("缺少请求行")?;
    let mut parts = first.split_whitespace();
    let method = parts.next().ok_or("缺少方法")?.to_string();
    let target = parts.next().ok_or("缺少目标")?.to_string();
    let mut headers = Vec::new();
    for line in lines {
        if line.is_empty() {
            continue;
        }
        let (name, value) = line.split_once(':').ok_or("请求头缺少冒号")?;
        headers.push((name.trim().to_ascii_lowercase(), value.trim().to_string()));
    }
    Ok(RequestHead {
        method,
        target,
        headers,
        leftover: buf[header_end + 4..].to_vec(),
    })
}

fn find_header_end(buf: &[u8]) -> Option<usize> {
    buf.windows(4).position(|w| w == b"\r\n\r\n")
}

fn split_target(target: &str) -> (String, &str) {
    let path = if let Some(rest) = target
        .strip_prefix("http://")
        .or_else(|| target.strip_prefix("https://"))
    {
        match rest.find('/') {
            Some(pos) => &rest[pos..],
            None => "/",
        }
    } else {
        target
    };
    let (path, query) = path.split_once('?').unwrap_or((path, ""));
    (path.to_string(), query)
}

fn prefix_copy_source(value: &str, bucket: &str, prefix: &str) -> String {
    if prefix.is_empty() {
        return value.to_string();
    }
    let (lead, rest) = if let Some(rest) = value.strip_prefix('/') {
        ("/", rest)
    } else {
        ("", value)
    };
    let Some((src_bucket, key)) = rest.split_once('/') else {
        return value.to_string();
    };
    if src_bucket != bucket {
        return value.to_string();
    }
    format!("{lead}{src_bucket}/{prefix}{key}")
}

fn strip_prefix_xml(body: &[u8], prefix: &str) -> Vec<u8> {
    let text = String::from_utf8_lossy(body);
    let key = format!("<Key>{prefix}");
    let cp = format!("<Prefix>{prefix}");
    text.replace(&key, "<Key>")
        .replace(&cp, "<Prefix>")
        .into_bytes()
}

fn spool_body(
    stream: &mut TcpStream,
    leftover: &[u8],
    len: u64,
    data_root: &Path,
) -> Result<(File, TempBody), String> {
    let dir = data_root.join("tmp").join("cos-gateway");
    std::fs::create_dir_all(&dir).map_err(|e| format!("创建网关临时目录失败：{e}"))?;
    let path = dir.join(format!("body-{}.bin", uuid::Uuid::new_v4().simple()));
    let mut file = OpenOptions::new()
        .read(true)
        .write(true)
        .create_new(true)
        .open(&path)
        .map_err(|e| format!("创建网关临时文件失败：{e}"))?;
    let prefix = &leftover[..leftover.len().min(len as usize)];
    file.write_all(prefix)
        .map_err(|e| format!("写入网关请求体失败：{e}"))?;
    let mut remaining = len - prefix.len() as u64;
    let mut buf = [0u8; 64 * 1024];
    while remaining > 0 {
        let want = remaining.min(buf.len() as u64) as usize;
        let n = stream
            .read(&mut buf[..want])
            .map_err(|e| format!("读取网关请求体失败：{e}"))?;
        if n == 0 {
            return Err("请求体提前结束".into());
        }
        file.write_all(&buf[..n])
            .map_err(|e| format!("写入网关请求体失败：{e}"))?;
        remaining -= n as u64;
    }
    file.flush()
        .map_err(|e| format!("刷新网关请求体失败：{e}"))?;
    file.seek(SeekFrom::Start(0))
        .map_err(|e| format!("重置网关请求体失败：{e}"))?;
    Ok((file, TempBody { path }))
}

fn forward(
    agent: &ureq::Agent,
    method: &str,
    url: &str,
    headers: &[(String, String)],
    body: Option<File>,
) -> Result<ureq::http::Response<ureq::Body>, String> {
    let make_builder = || {
        let mut builder = ureq::http::Request::builder().method(method).uri(url);
        for (name, value) in headers {
            builder = builder.header(name.as_str(), value.as_str());
        }
        builder
    };
    let response = match body {
        Some(file) => agent.run(
            make_builder()
                .body(file)
                .map_err(|e| format!("构造 COS 请求失败：{e}"))?,
        ),
        None => agent.run(
            make_builder()
                .body(())
                .map_err(|e| format!("构造 COS 请求失败：{e}"))?,
        ),
    };
    response.map_err(|e| format!("转发 COS 请求失败：{e}"))
}

fn list_buckets_xml(bucket: &str, region: &str) -> String {
    format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\
         <ListAllMyBucketsResult><Buckets><Bucket><Name>{bucket}</Name>\
         <Location>{region}</Location></Bucket></Buckets></ListAllMyBucketsResult>"
    )
}

fn write_xml(stream: &mut TcpStream, status: u16, body: &str) -> Result<(), String> {
    let header = format!(
        "HTTP/1.1 {status} OK\r\ncontent-type: application/xml\r\ncontent-length: {}\r\nconnection: close\r\n\r\n",
        body.len()
    );
    stream
        .write_all(header.as_bytes())
        .and_then(|_| stream.write_all(body.as_bytes()))
        .and_then(|_| stream.flush())
        .map_err(|e| e.to_string())
}

fn write_empty(stream: &mut TcpStream, status: u16) -> Result<(), String> {
    stream
        .write_all(
            format!("HTTP/1.1 {status} OK\r\ncontent-length: 0\r\nconnection: close\r\n\r\n")
                .as_bytes(),
        )
        .and_then(|_| stream.flush())
        .map_err(|e| e.to_string())
}

fn write_error(
    stream: &mut TcpStream,
    status: u16,
    code: &str,
    message: &str,
) -> Result<(), String> {
    let body = format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?><Error><Code>{}</Code><Message>{}</Message></Error>",
        escape_xml(code),
        escape_xml(message)
    );
    let reason = ureq::http::StatusCode::from_u16(status)
        .ok()
        .and_then(|s| s.canonical_reason())
        .unwrap_or("Error");
    let header = format!(
        "HTTP/1.1 {status} {reason}\r\ncontent-type: application/xml\r\ncontent-length: {}\r\nconnection: close\r\n\r\n",
        body.len()
    );
    stream
        .write_all(header.as_bytes())
        .and_then(|_| stream.write_all(body.as_bytes()))
        .and_then(|_| stream.flush())
        .map_err(|e| e.to_string())
}

fn escape_xml(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

fn write_err<E: std::fmt::Display>(e: E) -> (u16, String, String) {
    (500, "InternalError".into(), e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn splits_origin_and_absolute_targets() {
        assert_eq!(
            split_target("/token/bucket?list-type=2"),
            ("/token/bucket".to_string(), "list-type=2")
        );
        assert_eq!(
            split_target("http://127.0.0.1:1/token/bucket/key?x=1"),
            ("/token/bucket/key".to_string(), "x=1")
        );
    }

    #[test]
    fn escapes_xml_error_messages() {
        assert_eq!(escape_xml("a&<b>"), "a&amp;&lt;b&gt;");
    }

    #[test]
    fn rewrites_copy_source_only_for_the_same_bucket() {
        assert_eq!(
            prefix_copy_source("/bucket/src/a.txt", "bucket", "apps/app/"),
            "/bucket/apps/app/src/a.txt"
        );
        assert_eq!(
            prefix_copy_source("bucket/src/a.txt", "bucket", "apps/app/"),
            "bucket/apps/app/src/a.txt"
        );
        assert_eq!(
            prefix_copy_source("/other/src/a.txt", "bucket", "apps/app/"),
            "/other/src/a.txt"
        );
        assert_eq!(
            prefix_copy_source("/bucket/src/a.txt", "bucket", ""),
            "/bucket/src/a.txt"
        );
    }

    #[test]
    fn strips_app_prefix_from_list_xml() {
        let out = strip_prefix_xml(
            b"<ListBucketResult><Prefix>apps/app/docs/</Prefix><Contents><Key>apps/app/docs/a.txt</Key></Contents></ListBucketResult>",
            "apps/app/",
        );
        let text = String::from_utf8(out).unwrap();
        assert!(text.contains("<Prefix>docs/</Prefix>"), "{text}");
        assert!(text.contains("<Key>docs/a.txt</Key>"), "{text}");
        assert!(!text.contains("apps/app/"), "{text}");
    }

    #[test]
    fn forwards_file_body_with_content_length() {
        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let addr = listener.local_addr().unwrap();
        let server = thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut buf = Vec::new();
            let mut chunk = [0u8; 1024];
            let header_end = loop {
                if let Some(pos) = find_header_end(&buf) {
                    break pos;
                }
                let n = stream.read(&mut chunk).unwrap();
                if n == 0 {
                    break 0;
                }
                buf.extend_from_slice(&chunk[..n]);
            };
            let head = String::from_utf8_lossy(&buf[..header_end]).to_string();
            assert!(
                head.to_ascii_lowercase().contains("content-length: 5"),
                "{head}"
            );
            let mut body = buf[header_end + 4..].to_vec();
            while body.len() < 5 {
                let n = stream.read(&mut chunk).unwrap();
                if n == 0 {
                    break;
                }
                body.extend_from_slice(&chunk[..n]);
            }
            assert_eq!(&body[..5], b"hello");
            stream
                .write_all(b"HTTP/1.1 200 OK\r\ncontent-length: 2\r\nconnection: close\r\n\r\nok")
                .unwrap();
            stream.flush().unwrap();
        });
        let path = std::env::temp_dir().join(format!(
            "xshell-gateway-test-{}.bin",
            uuid::Uuid::new_v4().simple()
        ));
        std::fs::write(&path, b"hello").unwrap();
        let mut file = File::open(&path).unwrap();
        file.seek(SeekFrom::Start(0)).unwrap();
        let config = ureq::config::Config::builder()
            .http_status_as_error(false)
            .build();
        let agent = ureq::Agent::new_with_config(config);
        let response = forward(
            &agent,
            "PUT",
            &format!("http://{addr}/token/bucket/key"),
            &[("content-type".into(), "text/plain".into())],
            Some(file),
        )
        .unwrap();
        assert_eq!(response.status().as_u16(), 200);
        let mut reader = response.into_body().into_reader();
        let mut body = Vec::new();
        reader.read_to_end(&mut body).unwrap();
        assert_eq!(body, b"ok");
        server.join().unwrap();
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn routes_bucket_list_through_gateway_token() {
        let fake = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let fake_addr = fake.local_addr().unwrap();
        let (seen_tx, seen_rx) = std::sync::mpsc::channel();
        let fake_thread = thread::spawn(move || {
            let (mut stream, _) = fake.accept().unwrap();
            let mut buf = Vec::new();
            let mut chunk = [0u8; 1024];
            let header_end = loop {
                if let Some(pos) = find_header_end(&buf) {
                    break pos;
                }
                let n = stream.read(&mut chunk).unwrap();
                if n == 0 {
                    break 0;
                }
                buf.extend_from_slice(&chunk[..n]);
            };
            let head = String::from_utf8_lossy(&buf[..header_end]).to_string();
            seen_tx.send(head).unwrap();
            let body = "<ListBucketResult><Prefix>apps/app/docs/</Prefix><Contents><Key>apps/app/docs/a.txt</Key></Contents></ListBucketResult>";
            stream
                .write_all(
                    format!(
                        "HTTP/1.1 200 OK\r\ncontent-type: application/xml\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                        body.len()
                    )
                    .as_bytes(),
                )
                .unwrap();
            stream.flush().unwrap();
        });

        let root = std::env::temp_dir().join(format!(
            "xshell-gateway-test-{}",
            uuid::Uuid::new_v4().simple()
        ));
        std::fs::create_dir_all(&root).unwrap();
        let cred_target = format!("xshell-test-gateway-{}", uuid::Uuid::new_v4().simple());
        crate::credstore::write_generic(&cred_target, "AK-test", "SK-test").unwrap();
        crate::secrets::Profiles::new(&root)
            .upsert(crate::secrets::Profile {
                id: "cos-test".into(),
                access_target: cred_target.clone(),
                ..Default::default()
            })
            .unwrap();
        crate::cos::ConfigStore::new(&root)
            .save(&crate::cos::Config {
                enabled: true,
                profile_id: "cos-test".into(),
                bucket: "bucket-1250000000".into(),
                region: "ap-guangzhou".into(),
                ..Default::default()
            })
            .unwrap();
        let config = ureq::config::Config::builder()
            .http_status_as_error(false)
            .build();
        let gateway = Gateway {
            addr: "127.0.0.1:1".parse().unwrap(),
            data_root: root.clone(),
            tokens: Mutex::new(Tokens {
                by_app: HashMap::from([("app:app".to_string(), "tok".to_string())]),
                by_token: HashMap::from([(
                    "tok".to_string(),
                    Grant {
                        app_id: "app".to_string(),
                        prefix: true,
                    },
                )]),
            }),
            agent: ureq::Agent::new_with_config(config),
            audit: crate::audit::Audit::new(&root),
            upstream_override: Some(format!("http://{fake_addr}")),
        };
        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let addr = listener.local_addr().unwrap();
        let gateway = Arc::new(gateway);
        let server_gateway = gateway.clone();
        let server = thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let _ = serve(&mut stream, &server_gateway);
        });
        let mut client = TcpStream::connect(addr).unwrap();
        client
            .write_all(b"GET /tok/bucket-1250000000?list-type=2&prefix=docs%2F HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n")
            .unwrap();
        client.flush().unwrap();
        let mut response = Vec::new();
        client.read_to_end(&mut response).unwrap();
        let response = String::from_utf8_lossy(&response);
        assert!(response.starts_with("HTTP/1.1 200"), "{response}");
        assert!(response.contains("<Key>docs/a.txt</Key>"), "{response}");
        assert!(response.contains("<Prefix>docs/</Prefix>"), "{response}");
        assert!(!response.contains("apps/app/"), "{response}");
        server.join().unwrap();
        fake_thread.join().unwrap();
        let seen = seen_rx.recv().unwrap();
        assert!(
            seen.starts_with("GET /?list-type=2&prefix=apps%2Fapp%2Fdocs%2F"),
            "{seen}"
        );
        assert!(
            seen.to_ascii_lowercase()
                .contains("authorization: aws4-hmac-sha256"),
            "{seen}"
        );
        let _ = crate::credstore::delete_generic(&cred_target);
        let _ = std::fs::remove_dir_all(&root);
    }
}
