//! 壳内置腾讯云 COS（S3 兼容口）的最小客户端。
//!
//! v0.9 只做壳状态备份 / App 小对象存储需要的东西：
//! ListBuckets / ListObjectsV2 / GetObject / PutObject / DeleteObject。
//! 凭据由调用方从凭据档案读取后传入；这里不读取、不保存、不打印凭据值。
//!
//! 签名用 AWS SigV4 + `UNSIGNED-PAYLOAD`（与云匣 xdrive 的 S3 驱动同一口径，
//! COS 的 S3 兼容口接受）。不做 multipart、流式或大文件。

use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

/// 单个 App 对象的大小上限（文本 / JSON）。
pub const MAX_OBJECT_BYTES: usize = 8 * 1024 * 1024;

const UNSIGNED_PAYLOAD: &str = "UNSIGNED-PAYLOAD";
const SERVICE_HOST: &str = "service.cos.myqcloud.com";

/// 凭据值。刻意不实现 Debug，避免被日志 / 错误字符串带出来。
#[derive(Clone)]
pub struct Creds {
    pub access_key: String,
    pub secret_key: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Default)]
pub struct Connection {
    /// 用户可见的连接 id；凭据档案与它同名。
    pub id: String,
    #[serde(default)]
    pub bucket: String,
    #[serde(default)]
    pub region: String,
}

/// 壳自己使用 COS 的配置。只存连接/桶/地域，不存密钥值。
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct Config {
    #[serde(default)]
    pub enabled: bool,
    /// 默认连接 id；备份、App storage 默认继承都走它。
    #[serde(default)]
    pub default_connection: String,
    #[serde(default)]
    pub connections: Vec<Connection>,
    /// 兼容旧配置的默认连接镜像；normalize 时永远与默认连接一致。
    #[serde(default)]
    pub profile_id: String,
    #[serde(default)]
    pub bucket: String,
    #[serde(default)]
    pub region: String,
}

impl Config {
    pub fn normalize(&mut self) {
        if self.connections.is_empty() && !self.profile_id.trim().is_empty() {
            self.connections.push(Connection {
                id: self.profile_id.trim().to_string(),
                bucket: self.bucket.trim().to_string(),
                region: self.region.trim().to_string(),
            });
        }
        let mut seen = HashSet::new();
        self.connections.retain(|c| seen.insert(c.id.clone()));
        if !self
            .connections
            .iter()
            .any(|c| c.id == self.default_connection.trim())
        {
            self.default_connection = self
                .connections
                .iter()
                .find(|c| c.id == self.profile_id.trim())
                .or_else(|| self.connections.first())
                .map(|c| c.id.clone())
                .unwrap_or_else(|| self.profile_id.trim().to_string());
        }
        self.default_connection = self.default_connection.trim().to_string();
        if let Some(c) = self
            .connections
            .iter()
            .find(|c| c.id == self.default_connection)
        {
            self.profile_id = c.id.clone();
            self.bucket = c.bucket.clone();
            self.region = c.region.clone();
        } else {
            self.profile_id.clear();
            self.bucket.clear();
            self.region.clear();
        }
    }

    pub fn default_connection(&self) -> Option<&Connection> {
        self.connections
            .iter()
            .find(|c| c.id == self.default_connection)
    }

    pub fn is_ready(&self) -> bool {
        self.enabled
            && !self.profile_id.trim().is_empty()
            && valid_bucket(&self.bucket)
            && valid_region(&self.region)
    }
}

/// `<DataRoot>/builtins/cos/config.json`（0600 不重要：这里没有密钥值）。
pub struct ConfigStore {
    dir: PathBuf,
}

impl ConfigStore {
    pub fn new(data_root: &Path) -> Self {
        Self {
            dir: data_root.join("builtins").join("cos"),
        }
    }

    pub fn path(&self) -> PathBuf {
        self.dir.join("config.json")
    }

    pub fn load(&self) -> Config {
        let mut cfg: Config = std::fs::read_to_string(self.path())
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default();
        cfg.normalize();
        cfg
    }

    pub fn save(&self, cfg: &Config) -> Result<(), String> {
        let mut cfg = cfg.clone();
        cfg.normalize();
        std::fs::create_dir_all(&self.dir).map_err(|e| format!("创建 COS 配置目录失败：{e}"))?;
        let body = serde_json::to_vec_pretty(&cfg).map_err(|e| format!("序列化失败：{e}"))?;
        let tmp = self
            .dir
            .join(format!("config.json.tmp-{}", std::process::id()));
        std::fs::write(&tmp, body).map_err(|e| format!("写临时配置失败：{e}"))?;
        std::fs::rename(&tmp, self.path()).map_err(|e| {
            let _ = std::fs::remove_file(&tmp);
            format!("替换 COS 配置失败：{e}")
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct BucketInfo {
    pub name: String,
    pub location: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ObjectInfo {
    pub key: String,
    pub size: u64,
    pub last_modified: String,
}

/// 桶名：COS 的 S3 兼容口走虚拟主机风格，桶名里不允许点；保守地只收
/// 小写字母 / 数字 / 连字符，1..64，首尾不是连字符。
pub fn valid_bucket(s: &str) -> bool {
    let s = s.trim();
    !s.is_empty()
        && s.len() <= 64
        && !s.starts_with('-')
        && !s.ends_with('-')
        && s.chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
}

pub fn valid_region(s: &str) -> bool {
    let s = s.trim();
    !s.is_empty()
        && s.len() <= 32
        && s.chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
}

/// 存储 key：相对、`/` 分隔；拒绝空段、`.`/`..`、前导 `/`、反斜杠、控制字符。
pub fn valid_key(key: &str) -> bool {
    if key.is_empty() || key.len() > 512 || key.starts_with('/') || key.ends_with('/') {
        return false;
    }
    if key.contains('\\') || key.chars().any(|c| c.is_control()) {
        return false;
    }
    key.split('/').all(|seg| {
        !seg.is_empty() && seg != "." && seg != ".." && !seg.starts_with(' ') && !seg.ends_with(' ')
    })
}

/// 某 App 的对象前缀（返回值带末尾 `/`）。
pub fn app_prefix(app_id: &str) -> String {
    format!("apps/{app_id}/")
}

pub struct Client {
    agent: ureq::Agent,
}

impl Default for Client {
    fn default() -> Self {
        Self::new()
    }
}

impl Client {
    pub fn new() -> Self {
        let cfg = ureq::config::Config::builder()
            .timeout_global(Some(std::time::Duration::from_secs(15)))
            .http_status_as_error(false)
            .user_agent(concat!("XShell/", env!("CARGO_PKG_VERSION")))
            .build();
        Self {
            agent: ureq::Agent::new_with_config(cfg),
        }
    }

    /// 列出账号下的桶（壳面板「选桶」用）。子账号可能没有 ListBuckets 权限，
    /// 调用方要保留手填兜底。
    pub fn list_buckets(&self, creds: &Creds, region: &str) -> Result<Vec<BucketInfo>, String> {
        let now = unix_now();
        let auth = authorize(
            "GET",
            SERVICE_HOST,
            "/",
            "",
            creds,
            region,
            "s3",
            &amz_date(now),
        );
        let url = format!("https://{SERVICE_HOST}/");
        let body = self.send("GET", &url, &auth, None, 2 * 1024 * 1024)?;
        if body.status != 200 {
            return Err(http_error("列桶", body.status, &body.bytes));
        }
        Ok(parse_buckets(&String::from_utf8_lossy(&body.bytes)))
    }

    /// 创建桶。地域在 bucket 域名里，body 按 S3 CreateBucket 兼容口带 LocationConstraint。
    pub fn create_bucket(&self, creds: &Creds, bucket: &str, region: &str) -> Result<(), String> {
        if !valid_bucket(bucket) || !valid_region(region) {
            return Err("COS 桶名或地域不合法".into());
        }
        let host = bucket_host(bucket, region)?;
        let now = unix_now();
        let auth = authorize("PUT", &host, "/", "", creds, region, "s3", &amz_date(now));
        let body = format!(
            "<CreateBucketConfiguration><LocationConstraint>{region}</LocationConstraint></CreateBucketConfiguration>"
        );
        let url = format!("https://{host}/");
        let resp = self.send("PUT", &url, &auth, Some(body.as_bytes()), 2 * 1024 * 1024)?;
        if !(200..300).contains(&resp.status) {
            return Err(http_error("创建桶", resp.status, &resp.bytes));
        }
        Ok(())
    }

    pub fn list_objects(
        &self,
        creds: &Creds,
        bucket: &str,
        region: &str,
        prefix: &str,
    ) -> Result<Vec<ObjectInfo>, String> {
        if !valid_bucket(bucket) || !valid_region(region) {
            return Err("COS 桶名或地域不合法".into());
        }
        let host = format!("{bucket}.cos.{region}.myqcloud.com");
        let mut out = Vec::new();
        let mut token: Option<String> = None;
        for _ in 0..10 {
            let mut query: Vec<(String, String)> = vec![
                ("list-type".into(), "2".into()),
                ("prefix".into(), prefix.to_string()),
                ("max-keys".into(), "1000".into()),
            ];
            if let Some(t) = &token {
                query.push(("continuation-token".into(), t.clone()));
            }
            let now = unix_now();
            let q = canonical_query(&query);
            let auth = authorize("GET", &host, "/", &q, creds, region, "s3", &amz_date(now));
            let url = format!("https://{host}/?{q}");
            let body = self.send("GET", &url, &auth, None, 4 * 1024 * 1024)?;
            if body.status != 200 {
                return Err(http_error("列出对象", body.status, &body.bytes));
            }
            let text = String::from_utf8_lossy(&body.bytes);
            let (items, next) = parse_objects(&text);
            out.extend(items);
            match next {
                Some(t) => token = Some(t),
                None => return Ok(out),
            }
        }
        Err("COS 对象列表超过 10 页上限".into())
    }

    pub fn put_object(
        &self,
        creds: &Creds,
        bucket: &str,
        region: &str,
        key: &str,
        bytes: &[u8],
    ) -> Result<(), String> {
        if !valid_key(key) {
            return Err("对象 key 不合法".into());
        }
        if bytes.len() > MAX_OBJECT_BYTES {
            return Err(format!(
                "对象超过 {} MiB 上限",
                MAX_OBJECT_BYTES / 1024 / 1024
            ));
        }
        let host = bucket_host(bucket, region)?;
        let now = unix_now();
        let path = encode_path(key);
        let auth = authorize("PUT", &host, &path, "", creds, region, "s3", &amz_date(now));
        let url = format!("https://{host}{path}");
        let body = self.send("PUT", &url, &auth, Some(bytes), 256 * 1024)?;
        if !(200..300).contains(&body.status) {
            return Err(http_error("写对象", body.status, &body.bytes));
        }
        Ok(())
    }

    pub fn get_object(
        &self,
        creds: &Creds,
        bucket: &str,
        region: &str,
        key: &str,
    ) -> Result<Option<Vec<u8>>, String> {
        if !valid_key(key) {
            return Err("对象 key 不合法".into());
        }
        let host = bucket_host(bucket, region)?;
        let now = unix_now();
        let path = encode_path(key);
        let auth = authorize("GET", &host, &path, "", creds, region, "s3", &amz_date(now));
        let url = format!("https://{host}{path}");
        let body = self.send("GET", &url, &auth, None, MAX_OBJECT_BYTES + 1)?;
        match body.status {
            200 => {
                if body.bytes.len() > MAX_OBJECT_BYTES {
                    return Err(format!(
                        "对象超过 {} MiB 上限",
                        MAX_OBJECT_BYTES / 1024 / 1024
                    ));
                }
                Ok(Some(body.bytes))
            }
            404 => Ok(None),
            status => Err(http_error("读对象", status, &body.bytes)),
        }
    }

    pub fn delete_object(
        &self,
        creds: &Creds,
        bucket: &str,
        region: &str,
        key: &str,
    ) -> Result<(), String> {
        if !valid_key(key) {
            return Err("对象 key 不合法".into());
        }
        let host = bucket_host(bucket, region)?;
        let now = unix_now();
        let path = encode_path(key);
        let auth = authorize(
            "DELETE",
            &host,
            &path,
            "",
            creds,
            region,
            "s3",
            &amz_date(now),
        );
        let url = format!("https://{host}{path}");
        let body = self.send("DELETE", &url, &auth, None, 256 * 1024)?;
        if !(200..300).contains(&body.status) && body.status != 404 {
            return Err(http_error("删对象", body.status, &body.bytes));
        }
        Ok(())
    }

    /// 服务端复制（同桶）。只用于壳的旧数据前缀迁移，避免大对象经过内存。
    pub fn copy_object(
        &self,
        creds: &Creds,
        bucket: &str,
        region: &str,
        src_key: &str,
        dst_key: &str,
    ) -> Result<(), String> {
        if !valid_copy_key(src_key) || !valid_copy_key(dst_key) {
            return Err("对象 key 不合法".into());
        }
        let host = bucket_host(bucket, region)?;
        let path = encode_path(dst_key);
        let source = format!("/{bucket}{}", encode_path(src_key));
        let mut auth = gateway_auth_headers(
            "PUT",
            &host,
            &path,
            "",
            creds,
            region,
            &[("x-amz-copy-source", source.clone())],
        )?;
        auth.push(("x-amz-copy-source".into(), source));
        let url = format!("https://{host}{path}");
        let auth = AuthHeaders {
            host,
            headers: auth,
        };
        let body = self.send("PUT", &url, &auth, Some(b""), 256 * 1024)?;
        if !(200..300).contains(&body.status) {
            return Err(http_error("复制对象", body.status, &body.bytes));
        }
        if String::from_utf8_lossy(&body.bytes).contains("<Error>") {
            return Err("COS 复制对象失败（200 响应内带 Error）".into());
        }
        Ok(())
    }

    fn send(
        &self,
        method: &str,
        url: &str,
        auth: &AuthHeaders,
        payload: Option<&[u8]>,
        limit: usize,
    ) -> Result<HttpResponse, String> {
        let res = match (method, payload) {
            ("GET", None) => {
                let mut rb = self.agent.get(url).header("host", &auth.host);
                for (k, v) in &auth.headers {
                    rb = rb.header(k.as_str(), v.as_str());
                }
                rb.call()
            }
            ("DELETE", None) => {
                let mut rb = self.agent.delete(url).header("host", &auth.host);
                for (k, v) in &auth.headers {
                    rb = rb.header(k.as_str(), v.as_str());
                }
                rb.call()
            }
            ("PUT", Some(b)) => {
                let mut rb = self.agent.put(url).header("host", &auth.host);
                for (k, v) in &auth.headers {
                    rb = rb.header(k.as_str(), v.as_str());
                }
                rb.send(b)
            }
            _ => return Err(format!("不支持的 COS 方法：{method}")),
        };
        let res = res.map_err(|e| format!("COS 请求失败：{e}"))?;
        let status = res.status().as_u16();
        let bytes = res
            .into_body()
            .with_config()
            .limit(limit as u64)
            .read_to_vec()
            .map_err(|e| format!("读取 COS 响应失败：{e}"))?;
        Ok(HttpResponse { status, bytes })
    }
}

fn valid_copy_key(key: &str) -> bool {
    if let Some(rest) = key.strip_suffix('/') {
        !rest.is_empty() && valid_key(rest)
    } else {
        valid_key(key)
    }
}

struct HttpResponse {
    status: u16,
    bytes: Vec<u8>,
}

struct AuthHeaders {
    host: String,
    headers: Vec<(String, String)>,
}

fn bucket_host(bucket: &str, region: &str) -> Result<String, String> {
    if !valid_bucket(bucket) || !valid_region(region) {
        return Err("COS 桶名或地域不合法".into());
    }
    Ok(format!("{bucket}.cos.{region}.myqcloud.com"))
}

/// 服务侧 COS 网关使用：把壳默认连接解析成 COS 虚拟主机名。
pub fn gateway_host(bucket: &str, region: &str) -> Result<String, String> {
    bucket_host(bucket, region)
}

/// 服务侧 COS 网关使用：为转发的 S3 请求生成 SigV4 头（不含 host 头本身）。
pub fn gateway_auth_headers(
    method: &str,
    host: &str,
    canonical_path: &str,
    canonical_query: &str,
    creds: &Creds,
    region: &str,
    extra: &[(&'static str, String)],
) -> Result<Vec<(String, String)>, String> {
    if !matches!(method, "GET" | "HEAD" | "PUT" | "DELETE") {
        return Err(format!("不支持的网关方法：{method}"));
    }
    let now = unix_now();
    let amz_date = amz_date(now);
    let mut headers: BTreeMap<&str, String> = BTreeMap::from([
        ("host", host.to_string()),
        ("x-amz-content-sha256", UNSIGNED_PAYLOAD.to_string()),
        ("x-amz-date", amz_date.clone()),
    ]);
    for (name, value) in extra {
        headers.insert(name, value.trim().to_string());
    }
    let signed: Vec<&str> = headers.keys().copied().collect();
    let canonical = canonical_request(
        method,
        canonical_path,
        canonical_query,
        &headers,
        &signed,
        UNSIGNED_PAYLOAD,
    );
    let day = &amz_date[..8];
    let scope = format!("{day}/{region}/s3/aws4_request");
    let string_to_sign = format!(
        "AWS4-HMAC-SHA256\n{amz_date}\n{scope}\n{}",
        sha256_hex(canonical.as_bytes())
    );
    let signing_key = signing_key(&creds.secret_key, day, region, "s3");
    let signature = hex(&hmac_sha256(&signing_key, string_to_sign.as_bytes()));
    Ok(vec![
        ("x-amz-content-sha256".into(), UNSIGNED_PAYLOAD.into()),
        ("x-amz-date".into(), amz_date),
        (
            "authorization".into(),
            format!(
                "AWS4-HMAC-SHA256 Credential={}/{scope}, SignedHeaders={}, Signature={signature}",
                creds.access_key,
                signed.join(";")
            ),
        ),
    ])
}

fn http_error(what: &str, status: u16, body: &[u8]) -> String {
    let text = String::from_utf8_lossy(body);
    let code = extract_tag(&text, "Code").unwrap_or_default();
    let msg = extract_tag(&text, "Message").unwrap_or_default();
    if code.is_empty() && msg.is_empty() {
        format!("COS {what}失败：HTTP {status}")
    } else {
        format!("COS {what}失败：HTTP {status}（{code} {msg}）")
    }
}

/// 构造 `X-Amz-Date` / `Authorization` 与要发送的 host 头。
fn authorize(
    method: &str,
    host: &str,
    canonical_uri: &str,
    canonical_query: &str,
    creds: &Creds,
    region: &str,
    service: &str,
    amz_date: &str,
) -> AuthHeaders {
    let day = &amz_date[..8];
    let scope = format!("{day}/{region}/{service}/aws4_request");
    let headers: BTreeMap<&str, String> = BTreeMap::from([
        ("host", host.to_string()),
        ("x-amz-content-sha256", UNSIGNED_PAYLOAD.to_string()),
        ("x-amz-date", amz_date.to_string()),
    ]);
    let signed: Vec<&str> = headers.keys().copied().collect();
    let canonical = canonical_request(
        method,
        canonical_uri,
        canonical_query,
        &headers,
        &signed,
        UNSIGNED_PAYLOAD,
    );
    let string_to_sign = format!(
        "AWS4-HMAC-SHA256\n{amz_date}\n{scope}\n{}",
        sha256_hex(canonical.as_bytes())
    );
    let signing_key = signing_key(&creds.secret_key, day, region, service);
    let signature = hex(&hmac_sha256(&signing_key, string_to_sign.as_bytes()));
    let authorization = format!(
        "AWS4-HMAC-SHA256 Credential={}/{scope}, SignedHeaders={}, Signature={signature}",
        creds.access_key,
        signed.join(";")
    );
    let mut out = Vec::new();
    for (k, v) in &headers {
        if *k == "host" {
            continue;
        }
        out.push((k.to_string(), v.clone()));
    }
    out.push(("authorization".into(), authorization.clone()));
    AuthHeaders {
        host: host.to_string(),
        headers: out,
    }
}

fn canonical_request(
    method: &str,
    canonical_uri: &str,
    canonical_query: &str,
    headers: &BTreeMap<&str, String>,
    signed: &[&str],
    payload_hash: &str,
) -> String {
    let mut out = String::new();
    out.push_str(method);
    out.push('\n');
    out.push_str(if canonical_uri.is_empty() {
        "/"
    } else {
        canonical_uri
    });
    out.push('\n');
    out.push_str(canonical_query);
    out.push('\n');
    for name in signed {
        out.push_str(name);
        out.push(':');
        out.push_str(headers.get(name).map(String::as_str).unwrap_or(""));
        out.push('\n');
    }
    out.push('\n');
    out.push_str(&signed.join(";"));
    out.push('\n');
    out.push_str(payload_hash);
    out
}

/// 只供单测：直接算 Authorization，验证 SigV4 向量。
#[cfg(test)]
fn authorize_for_test(
    method: &str,
    host: &str,
    uri: &str,
    query: &str,
    creds: &Creds,
    region: &str,
    service: &str,
    amz_date: &str,
) -> String {
    authorize(method, host, uri, query, creds, region, service, amz_date)
        .headers
        .into_iter()
        .find(|(k, _)| k == "authorization")
        .map(|(_, v)| v)
        .unwrap_or_default()
}

pub fn canonical_query(pairs: &[(String, String)]) -> String {
    let mut v: Vec<(String, String)> = pairs
        .iter()
        .map(|(k, val)| {
            (
                uri_encode(k.as_bytes(), true),
                uri_encode(val.as_bytes(), true),
            )
        })
        .collect();
    v.sort();
    v.iter()
        .map(|(k, val)| format!("{k}={val}"))
        .collect::<Vec<_>>()
        .join("&")
}

/// 服务端网关加前缀时，改 ListObjectsV2 的 `prefix` 参数；不是 list 请求返回 None。
pub fn prefix_list_query(query: &str, prefix: &str) -> Option<String> {
    let pairs: Vec<(String, String)> = url::form_urlencoded::parse(query.as_bytes())
        .map(|(k, v)| (k.into_owned(), v.into_owned()))
        .collect();
    if !pairs.iter().any(|(k, v)| k == "list-type" && v == "2") {
        return None;
    }
    let mut out: Vec<(String, String)> = Vec::with_capacity(pairs.len() + 1);
    let mut saw_prefix = false;
    for (k, v) in pairs {
        if k == "prefix" {
            out.push((k, format!("{prefix}{v}")));
            saw_prefix = true;
        } else {
            out.push((k, v));
        }
    }
    if !saw_prefix {
        out.push(("prefix".into(), prefix.to_string()));
    }
    Some(canonical_query(&out))
}

fn encode_path(key: &str) -> String {
    let mut out = String::from("/");
    for (i, seg) in key.split('/').enumerate() {
        if i > 0 {
            out.push('/');
        }
        out.push_str(&uri_encode(seg.as_bytes(), false));
    }
    out
}

/// RFC 3986（AWS 规范）：除 unreserved 外全部百分号编码。
fn uri_encode(bytes: &[u8], encode_slash: bool) -> String {
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    let mut out = String::new();
    for &b in bytes {
        let keep = b.is_ascii_alphanumeric()
            || matches!(b, b'-' | b'_' | b'.' | b'~')
            || (!encode_slash && b == b'/');
        if keep {
            out.push(b as char);
        } else {
            out.push('%');
            out.push(HEX[(b >> 4) as usize] as char);
            out.push(HEX[(b & 0x0f) as usize] as char);
        }
    }
    out
}

fn parse_buckets(xml: &str) -> Vec<BucketInfo> {
    let mut out = Vec::new();
    for block in tag_blocks(xml, "Bucket") {
        let name = extract_tag(&block, "Name").unwrap_or_default();
        if name.is_empty() {
            continue;
        }
        let location = extract_tag(&block, "Location").unwrap_or_default();
        out.push(BucketInfo {
            name: name.trim().to_string(),
            location: location.trim().to_string(),
        });
    }
    out
}

fn parse_objects(xml: &str) -> (Vec<ObjectInfo>, Option<String>) {
    let mut out = Vec::new();
    for block in tag_blocks(xml, "Contents") {
        let key = extract_tag(&block, "Key").unwrap_or_default();
        if key.is_empty() {
            continue;
        }
        let size = extract_tag(&block, "Size")
            .and_then(|s| s.trim().parse::<u64>().ok())
            .unwrap_or(0);
        let last_modified = extract_tag(&block, "LastModified").unwrap_or_default();
        out.push(ObjectInfo {
            key,
            size,
            last_modified,
        });
    }
    let truncated = extract_tag(xml, "IsTruncated")
        .map(|s| s.trim().eq_ignore_ascii_case("true"))
        .unwrap_or(false);
    let next = if truncated {
        extract_tag(xml, "NextContinuationToken").filter(|s| !s.is_empty())
    } else {
        None
    };
    (out, next)
}

fn tag_blocks(xml: &str, tag: &str) -> Vec<String> {
    let open = format!("<{tag}>");
    let close = format!("</{tag}>");
    let mut out = Vec::new();
    let mut rest = xml;
    while let Some(i) = rest.find(&open) {
        let after = &rest[i + open.len()..];
        let Some(j) = after.find(&close) else {
            break;
        };
        out.push(xml_unescape(&after[..j]));
        rest = &after[j + close.len()..];
    }
    out
}

fn extract_tag(xml: &str, tag: &str) -> Option<String> {
    let open = format!("<{tag}>");
    let close = format!("</{tag}>");
    let i = xml.find(&open)?;
    let rest = &xml[i + open.len()..];
    let j = rest.find(&close)?;
    Some(xml_unescape(&rest[..j]))
}

fn xml_unescape(s: &str) -> String {
    s.replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&apos;", "'")
        .replace("&amp;", "&")
}

fn amz_date(unix: u64) -> String {
    let days = (unix / 86_400) as i64;
    let rem = unix % 86_400;
    let (y, m, d) = civil_from_days(days);
    let h = rem / 3600;
    let mi = (rem % 3600) / 60;
    let s = rem % 60;
    format!("{y:04}{m:02}{d:02}T{h:02}{mi:02}{s:02}Z")
}

/// 备份快照 id 用同样的 UTC 时间戳。
pub fn utc_stamp(unix: u64) -> String {
    amz_date(unix)
}

fn unix_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn civil_from_days(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    (if m <= 2 { y + 1 } else { y }, m as u32, d as u32)
}

fn sha256_hex(bytes: &[u8]) -> String {
    hex(&Sha256::digest(bytes))
}

fn hmac_sha256(key: &[u8], data: &[u8]) -> [u8; 32] {
    const BLOCK: usize = 64;
    let mut k = [0u8; BLOCK];
    if key.len() > BLOCK {
        k[..32].copy_from_slice(&Sha256::digest(key));
    } else {
        k[..key.len()].copy_from_slice(key);
    }
    let mut ipad = [0x36u8; BLOCK];
    let mut opad = [0x5cu8; BLOCK];
    for i in 0..BLOCK {
        ipad[i] ^= k[i];
        opad[i] ^= k[i];
    }
    let mut inner = Sha256::new();
    inner.update(ipad);
    inner.update(data);
    let ih = inner.finalize();
    let mut outer = Sha256::new();
    outer.update(opad);
    outer.update(ih);
    outer.finalize().into()
}

/// 给备份 state 做来源校验的 HMAC-SHA256（十六进制）。
/// 备份使用独立 COS 凭据档案；能写桶的 App 凭据拿不到这个 SecretKey。
pub fn backup_state_mac(secret_key: &str, state_bytes: &[u8]) -> String {
    let key = format!("xshell-backup-state-v1\0{secret_key}");
    hex(&hmac_sha256(key.as_bytes(), state_bytes))
}

fn signing_key(secret: &str, day: &str, region: &str, service: &str) -> [u8; 32] {
    let k = hmac_sha256(format!("AWS4{secret}").as_bytes(), day.as_bytes());
    let k = hmac_sha256(&k, region.as_bytes());
    let k = hmac_sha256(&k, service.as_bytes());
    hmac_sha256(&k, b"aws4_request")
}

fn hex(bytes: &[u8]) -> String {
    const DIGITS: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        out.push(DIGITS[(b >> 4) as usize] as char);
        out.push(DIGITS[(b & 0x0f) as usize] as char);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const ACCESS: &str = "AKIDEXAMPLE";
    const SECRET: &str = "wJalrXUtnFEMI/K7MDENG+bPxRfiCYEXAMPLEKEY";

    #[test]
    fn amz_date_formats_utc() {
        let stamp = amz_date(1_440_938_160); // 2015-08-30T12:36:00Z
        assert_eq!(stamp, "20150830T123600Z");
        assert_eq!(&stamp[..8], "20150830");
    }

    #[test]
    fn sigv4_unsigned_payload_vector() {
        let creds = Creds {
            access_key: ACCESS.into(),
            secret_key: SECRET.into(),
        };
        let got = authorize_for_test(
            "PUT",
            "127.0.0.1:18333",
            "/xdrive/docs/%E6%8A%A5%E5%91%8A.txt",
            "",
            &creds,
            "us-east-1",
            "s3",
            "20261202T000000Z",
        );
        assert!(got.starts_with(
            "AWS4-HMAC-SHA256 Credential=AKIDEXAMPLE/20261202/us-east-1/s3/aws4_request, SignedHeaders=host;x-amz-content-sha256;x-amz-date, Signature="
        ));
        assert!(got.ends_with(
            "Signature=ef032834beec1bb27b3dc9783e693c88a4c9978c1b7cd658c14c4afc7da20d69"
        ));
    }

    #[test]
    fn gateway_signs_copy_source_and_content_type() {
        let creds = Creds {
            access_key: ACCESS.into(),
            secret_key: SECRET.into(),
        };
        let headers = gateway_auth_headers(
            "PUT",
            "bucket-1250000000.cos.ap-guangzhou.myqcloud.com",
            "/dst.txt",
            "",
            &creds,
            "ap-guangzhou",
            &[
                ("content-type", "text/plain".into()),
                ("x-amz-copy-source", "/bucket-1250000000/src.txt".into()),
            ],
        )
        .unwrap();
        let auth = headers
            .iter()
            .find(|(k, _)| k == "authorization")
            .map(|(_, v)| v.as_str())
            .unwrap();
        assert!(auth.contains(
            "SignedHeaders=content-type;host;x-amz-content-sha256;x-amz-copy-source;x-amz-date"
        ));
    }

    #[test]
    fn backup_state_mac_is_keyed_and_stable() {
        let a = backup_state_mac("secret-a", b"{\"a\":1}");
        let b = backup_state_mac("secret-a", b"{\"a\":1}");
        let c = backup_state_mac("secret-b", b"{\"a\":1}");
        let d = backup_state_mac("secret-a", b"{\"a\":2}");
        assert_eq!(a, b);
        assert_ne!(a, c);
        assert_ne!(a, d);
        assert_eq!(a.len(), 64);
    }

    #[test]
    fn canonical_query_sorts_and_encodes() {
        let q = canonical_query(&[
            ("prefix".into(), "docs/报告 2026/".into()),
            ("list-type".into(), "2".into()),
            ("delimiter".into(), "/".into()),
        ]);
        assert_eq!(
            q,
            "delimiter=%2F&list-type=2&prefix=docs%2F%E6%8A%A5%E5%91%8A%202026%2F"
        );
    }

    #[test]
    fn prefix_list_query_adds_and_encodes_app_prefix() {
        assert_eq!(
            prefix_list_query("list-type=2&prefix=docs%2F", "apps/app/"),
            Some("list-type=2&prefix=apps%2Fapp%2Fdocs%2F".into())
        );
        assert_eq!(
            prefix_list_query("list-type=2", "apps/app/"),
            Some("list-type=2&prefix=apps%2Fapp%2F".into())
        );
        assert_eq!(prefix_list_query("versioning", "apps/app/"), None);
    }

    #[test]
    fn validates_keys_and_buckets() {
        assert!(valid_key("settings.json"));
        assert!(valid_key("a/b/c.json"));
        assert!(!valid_key(""));
        assert!(!valid_key("/abs"));
        assert!(!valid_key("a//b"));
        assert!(!valid_key("a/../b"));
        assert!(!valid_key("a\\b"));
        assert!(valid_bucket("xiaochengxu-netdisk-1251407851"));
        assert!(!valid_bucket("Bad_Bucket"));
        assert!(valid_region("ap-guangzhou"));
        assert!(!valid_region(""));
    }

    #[test]
    fn config_normalize_migrates_legacy_and_keeps_default_mirror() {
        let mut old = Config {
            enabled: true,
            profile_id: "cos-base".into(),
            bucket: "examplebucket-1250000000".into(),
            region: "ap-guangzhou".into(),
            ..Default::default()
        };
        old.normalize();
        assert_eq!(old.connections.len(), 1);
        assert_eq!(old.default_connection, "cos-base");
        assert_eq!(old.connections[0].id, "cos-base");

        old.connections.push(Connection {
            id: "cos-other".into(),
            bucket: "otherbucket-1250000000".into(),
            region: "ap-shanghai".into(),
        });
        old.default_connection = "cos-other".into();
        old.normalize();
        assert_eq!(old.profile_id, "cos-other");
        assert_eq!(old.bucket, "otherbucket-1250000000");
        assert_eq!(old.region, "ap-shanghai");
        assert_eq!(old.default_connection().unwrap().id, "cos-other");
    }

    #[test]
    fn parses_list_buckets_and_objects() {
        let xml = r#"<ListAllMyBucketsResult><Buckets>
            <Bucket><Name>a-bucket</Name><Location>ap-guangzhou</Location></Bucket>
            <Bucket><Name>b-bucket</Name><Location>ap-shanghai</Location></Bucket>
        </Buckets></ListAllMyBucketsResult>"#;
        let b = parse_buckets(xml);
        assert_eq!(b.len(), 2);
        assert_eq!(b[0].name, "a-bucket");
        assert_eq!(b[1].location, "ap-shanghai");

        let xml = r#"<ListBucketResult>
            <IsTruncated>false</IsTruncated>
            <Contents><Key>apps/abc/settings.json</Key><Size>12</Size><LastModified>2026-12-16T00:00:00.000Z</LastModified></Contents>
        </ListBucketResult>"#;
        let (items, next) = parse_objects(xml);
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].key, "apps/abc/settings.json");
        assert_eq!(items[0].size, 12);
        assert!(next.is_none());
    }
}
