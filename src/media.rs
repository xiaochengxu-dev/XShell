//! 媒体流（R3）：`media.open` / `media.close` + `music` 自定义协议。
//!
//! 契约：`docs/xshell-v0.2-能力契约.md` §5。要点：
//! - 桥只传 JSON 元数据；字节走自定义协议（页面实际地址是
//!   `https://music.localhost/m/<media_id>`，by wry 的 URI 改写 + `with_https_scheme(true)`）。
//! - handler 在 webview 线程上，**不在那里读盘**：`serve` 由调用方投到工作线程执行。
//! - 每次请求都复查：句柄存在 → 未过期 → app 一致 → grant 仍有效 → 文件仍存在。
//! - Range 语义按 RFC 9110：206 / `Content-Range` / 416，以及 `HEAD` 与 `OPTIONS`。

use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::time::Duration;

use rusqlite::{Connection, OpenFlags, OptionalExtension, params};
use serde_json::Value;
use wry::http::{Request, Response};

use crate::audit::Audit;
use crate::capability::{self, CapError};
use crate::db::Db;
use crate::model::{DirGrant, MediaHandle, RemoteMedia};
use crate::page_secrets;
use crate::util::{new_token, now_ms, url_encode_component};

/// 句柄 TTL（毫秒）：12 小时，播放中每次请求滑动续期。
pub const MEDIA_TTL_MS: i64 = 12 * 60 * 60 * 1000;
/// 单 app 同时有效的句柄上限。
pub const MAX_MEDIA_PER_APP: i64 = 64;
/// 无 Range 的全量响应上限（64MB），超过要求用 Range 分段。
const MAX_FULL_BODY: u64 = 64 * 1024 * 1024;
const MAX_REMOTE_BODY: u64 = 256 * 1024 * 1024;
/// 远程媒体句柄的寿命：库里的封面/播放 URL 可能长期保留，使用时滑动续期。
const REMOTE_MEDIA_TTL_MS: i64 = 30 * 24 * 60 * 60 * 1000;
const MAX_REMOTE_MEDIA_PER_APP: i64 = 512;
/// 协议名（页面侧真实主机名是 `music.localhost`）。
pub const PROTOCOL: &str = "music";

/// 协议 handler 需要的运行态（每窗口一份）。
#[derive(Debug, Clone)]
pub struct MediaCtx {
    pub app_id: String,
    pub origin: String,
    pub db_path: PathBuf,
    pub data_root: PathBuf,
}

/// 登记一个远程媒体句柄。DB 里只放 URL/headers 模板和 token→凭据字段引用，
/// 不存凭据值；实际请求时再由壳读取凭据并替换。
pub fn open_remote(
    db: &Db,
    app_id: &str,
    url: String,
    headers: Vec<(String, String)>,
    replace: Value,
    mime: String,
) -> Result<(String, i64), CapError> {
    let now = now_ms();
    let media_id = new_token();
    let expires_at = now + REMOTE_MEDIA_TTL_MS;
    db.prune_expired_remote_media(now)
        .map_err(|e| CapError::new("EIO", e.to_string()))?;
    if db
        .count_remote_media(app_id)
        .map_err(|e| CapError::new("EIO", e.to_string()))?
        >= MAX_REMOTE_MEDIA_PER_APP
    {
        if let Some(oldest) = db
            .oldest_remote_media(app_id)
            .map_err(|e| CapError::new("EIO", e.to_string()))?
        {
            let _ = db.delete_remote_media(&oldest);
        }
    }
    let headers_json =
        serde_json::to_string(&headers).map_err(|e| CapError::new("EIO", e.to_string()))?;
    let replace_json =
        serde_json::to_string(&replace).map_err(|e| CapError::new("EINVAL", e.to_string()))?;
    db.insert_remote_media(&RemoteMedia {
        media_id: media_id.clone(),
        app_id: app_id.to_string(),
        url,
        headers: headers_json,
        replace: replace_json,
        mime,
        created_at: now,
        expires_at,
    })
    .map_err(|e| CapError::new("EIO", e.to_string()))?;
    Ok((media_id, expires_at))
}

/// `net.download` 遇到 music.localhost 句柄时，在壳内解析成真实 URL/headers。
/// 页面只拿到句柄地址；下载记录和审计也使用句柄地址，不写真实路径或凭据。
pub fn resolve_remote_download(
    db: &Db,
    app_id: &str,
    data_root: &Path,
    media_url: &str,
) -> Result<Option<(String, Vec<(String, String)>, String)>, CapError> {
    let u = url::Url::parse(media_url).map_err(|e| CapError::new("EINVAL", e.to_string()))?;
    if u.host_str() != Some("music.localhost") {
        return Ok(None);
    }
    let media_id = u
        .path()
        .strip_prefix("/m/")
        .filter(|s| !s.is_empty() && !s.contains('/'))
        .ok_or_else(|| CapError::new("EINVAL", "媒体地址不合法"))?;
    let Some(m) = db
        .get_remote_media(media_id)
        .map_err(|e| CapError::new("EIO", e.to_string()))?
    else {
        return Err(CapError::new("ENOENT", "媒体句柄不存在"));
    };
    if m.app_id != app_id {
        return Err(CapError::new("EPERM", "媒体句柄不属于该应用"));
    }
    if m.expires_at <= now_ms() {
        let _ = db.delete_remote_media(media_id);
        return Err(CapError::new("ENOENT", "媒体句柄已过期"));
    }
    let _ = db.touch_remote_media(media_id, now_ms() + REMOTE_MEDIA_TTL_MS);
    let (url, headers) =
        resolve_remote_request(data_root, app_id, &m).map_err(|e| CapError::new("EPERM", e))?;
    Ok(Some((url, headers, media_id.to_string())))
}

// ---------------------------------------------------------------- media.open

/// `media.open`：校验并登记句柄，返回可直接喂给 `<audio>` 的 URL。
pub fn open(
    db: &Db,
    root: &Path,
    app_id: &str,
    origin: &str,
    grants: &[DirGrant],
    args: &Value,
) -> Result<Value, CapError> {
    // 复用 capability 的解析：目录授权作用域 + 路径归一化，一处口径。
    let target = capability::resolve(grants, root, args)?;
    let rel = if target.rel.is_empty() {
        return Err(CapError::new(
            "EINVAL",
            "缺少 rel（media.open 需要文件路径）",
        ));
    } else {
        target.rel.clone()
    };
    let meta = target
        .dir
        .metadata(&rel)
        .map_err(|e| map_err(e, "文件不存在"))?;
    if meta.is_dir() {
        return Err(CapError::new("EINVAL", "目标是目录，不能作为媒体打开"));
    }

    // 配额：超出后淘汰最旧（静默）。
    while db
        .count_media(app_id)
        .map_err(|e| CapError::new("EIO", e.to_string()))?
        >= MAX_MEDIA_PER_APP
    {
        let Some(oldest) = db
            .oldest_media(app_id)
            .map_err(|e| CapError::new("EIO", e.to_string()))?
        else {
            break;
        };
        let _ = db.delete_media(&oldest);
    }

    let media_id = new_token();
    let now = now_ms();
    let handle = MediaHandle {
        media_id: media_id.clone(),
        app_id: app_id.to_string(),
        grant_id: target.grant.grant_id.clone(),
        rel_path: rel.clone(),
        mime: mime_for(&rel).to_string(),
        size: meta.len() as i64,
        created_at: now,
        expires_at: now + MEDIA_TTL_MS,
    };
    db.insert_media(&handle)
        .map_err(|e| CapError::new("EIO", e.to_string()))?;

    Ok(serde_json::json!({
        "media_id": media_id,
        "url": format!("https://{PROTOCOL}.localhost/m/{media_id}"),
        "mime": handle.mime,
        "size": handle.size,
        "expires_at": handle.expires_at,
        // 供审计/面板展示，App 不需要也不应据此拼地址。
        "origin": origin,
    }))
}

/// `media.close`：主动释放句柄（幂等）。
pub fn close(db: &Db, app_id: &str, args: &Value) -> Result<Value, CapError> {
    let media_id = args
        .get("media_id")
        .and_then(|v| v.as_str())
        .ok_or_else(|| CapError::new("EINVAL", "缺少 media_id"))?;
    if let Some(remote) = db
        .get_remote_media(media_id)
        .map_err(|e| CapError::new("EIO", e.to_string()))?
    {
        if remote.app_id == app_id {
            db.delete_remote_media(media_id)
                .map_err(|e| CapError::new("EIO", e.to_string()))?;
        }
        return Ok(serde_json::json!({ "ok": true }));
    }
    let handle = db
        .get_media(media_id)
        .map_err(|e| CapError::new("EIO", e.to_string()))?;
    match handle {
        Some(h) if h.app_id == app_id => {
            db.delete_media(media_id)
                .map_err(|e| CapError::new("EIO", e.to_string()))?;
            Ok(serde_json::json!({ "ok": true }))
        }
        // 别人的或不存在：都不告诉调用方细节，幂等返回 ok。
        _ => Ok(serde_json::json!({ "ok": true })),
    }
}

// ---------------------------------------------------------------- 协议 handler

/// 处理一次 `music` 协议请求（**在工作线程上调用**，可以阻塞读盘）。
pub fn serve(ctx: &MediaCtx, req: &Request<Vec<u8>>, data_root: &Path) -> Response<Vec<u8>> {
    let method = req.method().as_str().to_ascii_uppercase();
    let path = req.uri().path().to_string();
    let range = req
        .headers()
        .get("range")
        .and_then(|v| v.to_str().ok())
        .map(|s| s.to_string());

    if method == "OPTIONS" {
        return build(204, cors_headers(&ctx.origin, None), Vec::new());
    }
    let Some(media_id) = path
        .strip_prefix("/m/")
        .filter(|s| !s.is_empty() && !s.contains('/'))
    else {
        return build(404, cors_headers(&ctx.origin, None), Vec::new());
    };

    if let Ok(remote_db) = Db::open(&ctx.db_path) {
        if let Some(m) = remote_db.get_remote_media(media_id).ok().flatten() {
            if m.app_id != ctx.app_id {
                deny(ctx, data_root, media_id, "app_mismatch");
                return build(404, cors_headers(&ctx.origin, None), Vec::new());
            }
            if m.expires_at <= now_ms() {
                let _ = remote_db.delete_remote_media(media_id);
                deny(ctx, data_root, media_id, "expired");
                return build(404, cors_headers(&ctx.origin, None), Vec::new());
            }
            let _ = remote_db.touch_remote_media(media_id, now_ms() + REMOTE_MEDIA_TTL_MS);
            match resolve_remote_request(data_root, &ctx.app_id, &m) {
                Ok((url, headers)) => {
                    return serve_remote(ctx, &method, range.as_deref(), &url, &headers, &m.mime);
                }
                Err(_) => {
                    deny(ctx, data_root, media_id, "credential_missing");
                    return build(404, cors_headers(&ctx.origin, None), Vec::new());
                }
            }
        }
    }

    let Some(conn) = connect(&ctx.db_path) else {
        return build(500, cors_headers(&ctx.origin, None), Vec::new());
    };
    let handle = match load_handle(&conn, media_id) {
        Some(h) => h,
        None => {
            deny(ctx, data_root, media_id, "orphan");
            return build(404, cors_headers(&ctx.origin, None), Vec::new());
        }
    };
    if handle.app_id != ctx.app_id {
        deny(ctx, data_root, media_id, "app_mismatch");
        return build(404, cors_headers(&ctx.origin, None), Vec::new());
    }
    if handle.expires_at <= now_ms() {
        deny(ctx, data_root, media_id, "expired");
        return build(404, cors_headers(&ctx.origin, None), Vec::new());
    }
    let Some(grant) = load_grant(&conn, &handle.grant_id) else {
        deny(ctx, data_root, media_id, "revoked");
        return build(404, cors_headers(&ctx.origin, None), Vec::new());
    };
    if grant.app_id != ctx.app_id {
        deny(ctx, data_root, media_id, "app_mismatch");
        return build(404, cors_headers(&ctx.origin, None), Vec::new());
    }

    // 用授权根重新解析一次（外部目录被移动 → grant_stale）。
    let args = serde_json::json!({ "dir": handle.grant_id, "rel": handle.rel_path });
    let target = match capability::resolve(std::slice::from_ref(&grant), data_root, &args) {
        Ok(t) => t,
        Err(_) => {
            deny(ctx, data_root, media_id, "revoked");
            return build(404, cors_headers(&ctx.origin, None), Vec::new());
        }
    };
    let meta = match target.dir.metadata(&handle.rel_path) {
        Ok(m) if !m.is_dir() => m,
        _ => {
            deny(ctx, data_root, media_id, "orphan");
            return build(404, cors_headers(&ctx.origin, None), Vec::new());
        }
    };
    let size = meta.len();

    // 合法请求 → 滑动续期。
    let _ = conn.execute(
        "UPDATE media_handles SET expires_at = ?2 WHERE media_id = ?1",
        params![media_id, now_ms() + MEDIA_TTL_MS],
    );

    if method == "HEAD" {
        let headers = content_headers(&ctx.origin, &handle.mime, size);
        return build(200, headers, Vec::new());
    }
    if method != "GET" {
        return build(405, cors_headers(&ctx.origin, None), Vec::new());
    }

    let parsed = parse_range(range.as_deref(), size);
    let (status, start, end) = match parsed {
        RangeOutcome::Unsatisfiable => {
            let mut h = cors_headers(&ctx.origin, None);
            h.push(("Content-Range".into(), format!("bytes */{size}")));
            return build(416, h, Vec::new());
        }
        RangeOutcome::Full => {
            if size > MAX_FULL_BODY {
                let mut h = cors_headers(&ctx.origin, None);
                h.push(("Content-Range".into(), format!("bytes */{size}")));
                h.push(("X-XShell-Hint".into(), "use Range".into()));
                return build(416, h, Vec::new());
            }
            (200, 0, size)
        }
        RangeOutcome::Partial { start, end } => (206, start, end),
    };

    // `end` 是**含**端点（RFC 9110），长度要 +1。
    let want = (end - start + 1) as usize;
    let body = match read_at(&target.dir, &handle.rel_path, start, want) {
        Ok(bytes) => bytes,
        Err(_) => return build(500, cors_headers(&ctx.origin, None), Vec::new()),
    };
    let mut headers = content_headers(&ctx.origin, &handle.mime, size);
    headers.retain(|(k, _)| !k.eq_ignore_ascii_case("Content-Length"));
    headers.push(("Content-Length".into(), body.len().to_string()));
    if status == 206 {
        headers.push((
            "Content-Range".into(),
            format!("bytes {start}-{}/{size}", start + want as u64 - 1),
        ));
    }
    build(status, headers, body)
}

fn read_at(dir: &cap_std::fs::Dir, rel: &str, start: u64, len: usize) -> std::io::Result<Vec<u8>> {
    let mut file = dir.open(rel)?;
    file.seek(SeekFrom::Start(start))?;
    let mut bytes = Vec::with_capacity(len);
    file.take(len as u64).read_to_end(&mut bytes)?;
    Ok(bytes)
}

fn content_headers(origin: &str, mime: &str, size: u64) -> Vec<(String, String)> {
    let mut h = cors_headers(origin, None);
    h.push(("Content-Type".into(), mime.to_string()));
    h.push(("Accept-Ranges".into(), "bytes".into()));
    h.push(("Content-Length".into(), size.to_string()));
    h.push(("Cache-Control".into(), "no-store".into()));
    h
}

fn resolve_remote_request(
    data_root: &Path,
    app_id: &str,
    m: &RemoteMedia,
) -> Result<(String, Vec<(String, String)>), String> {
    let mut headers: Vec<(String, String)> =
        serde_json::from_str(&m.headers).map_err(|e| format!("headers 模板损坏：{e}"))?;
    let replace: Value =
        serde_json::from_str(&m.replace).map_err(|e| format!("replace 模板损坏：{e}"))?;
    let obj = replace
        .as_object()
        .ok_or_else(|| "replace 模板不是对象".to_string())?;
    let mut pairs: Vec<(String, String)> = Vec::with_capacity(obj.len());
    for (token, target) in obj {
        let id = target
            .get("id")
            .and_then(|v| v.as_str())
            .ok_or_else(|| "replace 缺少 id".to_string())?;
        let field = target
            .get("field")
            .and_then(|v| v.as_str())
            .ok_or_else(|| "replace 缺少 field".to_string())?;
        let fields = page_secrets::read_fields(data_root, app_id, id)?;
        let value = fields
            .get(field)
            .cloned()
            .ok_or_else(|| format!("凭据 {id} 缺少字段 {field}"))?;
        pairs.push((token.clone(), value));
    }
    pairs.sort_by(|a, b| b.0.len().cmp(&a.0.len()));
    let mut url = m.url.clone();
    for (token, value) in &pairs {
        url = url.replace(token, &url_encode_component(value));
        for (_, v) in headers.iter_mut() {
            *v = v.replace(token, value);
        }
    }
    Ok((url, headers))
}

fn serve_remote(
    ctx: &MediaCtx,
    method: &str,
    range: Option<&str>,
    url: &str,
    headers: &[(String, String)],
    mime: &str,
) -> Response<Vec<u8>> {
    if method != "GET" && method != "HEAD" {
        return build(405, cors_headers(&ctx.origin, None), Vec::new());
    }
    let cfg = ureq::config::Config::builder()
        .http_status_as_error(false)
        .timeout_global(Some(Duration::from_secs(60)))
        .build();
    let agent = ureq::Agent::new_with_config(cfg);
    let mut rb = if method == "HEAD" {
        agent.head(url)
    } else {
        agent.get(url)
    };
    for (name, value) in headers {
        rb = rb.header(name.as_str(), value.as_str());
    }
    if let Some(range) = range {
        rb = rb.header("range", range);
    }
    let response = match rb.call() {
        Ok(r) => r,
        Err(_) => return build(502, cors_headers(&ctx.origin, None), Vec::new()),
    };
    let status = response.status().as_u16();
    let upstream_length = response
        .headers()
        .get("content-length")
        .and_then(|v| v.to_str().ok())
        .map(|v| v.to_string());
    let mut out = cors_headers(&ctx.origin, None);
    for name in [
        "content-type",
        "content-range",
        "accept-ranges",
        "etag",
        "last-modified",
        "cache-control",
    ] {
        if let Some(v) = response.headers().get(name).and_then(|v| v.to_str().ok()) {
            out.push((name.to_string(), v.to_string()));
        }
    }
    let has_type = out
        .iter()
        .any(|(k, _)| k.eq_ignore_ascii_case("content-type"));
    if !has_type && !mime.is_empty() {
        out.push(("content-type".into(), mime.to_string()));
    }
    let body = if method == "HEAD" || status == 204 || status == 304 {
        Vec::new()
    } else {
        match response
            .into_body()
            .with_config()
            .limit(MAX_REMOTE_BODY + 1)
            .read_to_vec()
        {
            Ok(bytes) if bytes.len() as u64 <= MAX_REMOTE_BODY => bytes,
            _ => return build(502, cors_headers(&ctx.origin, None), Vec::new()),
        }
    };
    if method == "HEAD" {
        if let Some(len) = upstream_length {
            out.push(("content-length".into(), len));
        }
    } else if method != "HEAD" {
        out.push(("content-length".into(), body.len().to_string()));
    }
    build(status, out, body)
}

fn cors_headers(origin: &str, extra: Option<(&str, &str)>) -> Vec<(String, String)> {
    let mut h = vec![
        ("Access-Control-Allow-Origin".into(), origin.to_string()),
        (
            "Access-Control-Allow-Methods".into(),
            "GET, HEAD, OPTIONS".into(),
        ),
        (
            "Access-Control-Allow-Headers".into(),
            "Range, If-Range".into(),
        ),
        (
            "Access-Control-Expose-Headers".into(),
            "Content-Range, Content-Length, Accept-Ranges".into(),
        ),
        ("Vary".into(), "Origin".into()),
    ];
    if let Some((k, v)) = extra {
        h.push((k.into(), v.into()));
    }
    h
}

fn build(status: u16, headers: Vec<(String, String)>, body: Vec<u8>) -> Response<Vec<u8>> {
    let mut builder = Response::builder().status(status);
    for (k, v) in headers {
        builder = builder.header(k, v);
    }
    builder
        .body(body)
        .unwrap_or_else(|_| Response::new(Vec::new()))
}

// ---------------------------------------------------------------- Range 解析

/// Range 解析结果（纯函数，见 `parse_range`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RangeOutcome {
    /// 无 Range / 多段 / 语法错误 → 按全量 200 处理。
    Full,
    /// `bytes=a-b` / `bytes=a-` / `bytes=-n`。
    Partial { start: u64, end: u64 },
    /// 越界 → 416。
    Unsatisfiable,
}

/// 解析 `Range` 头（RFC 9110 §14）。`end` 为**含**端点。
///
/// - 无头 → `Full`；
/// - 多段（`bytes=0-1,5-9`）→ `Full`（Chromium 媒体元素不会用多段）；
/// - 语法错误 → `Full`（RFC 允许忽略非法 Range）；
/// - `start >= size`、`start > end`、`-0` → `Unsatisfiable`。
pub fn parse_range(header: Option<&str>, size: u64) -> RangeOutcome {
    let Some(raw) = header else {
        return RangeOutcome::Full;
    };
    let mut parts = raw.split('=');
    let unit = parts.next().unwrap_or("").trim();
    let spec = parts.next().unwrap_or("").trim();
    if !unit.eq_ignore_ascii_case("bytes") || spec.is_empty() || spec.contains(',') {
        return RangeOutcome::Full;
    }
    let (a, b) = match spec.split_once('-') {
        Some(v) => v,
        None => return RangeOutcome::Full,
    };
    let (a, b) = (a.trim(), b.trim());

    if a.is_empty() {
        // 后缀：bytes=-n = 最后 n 字节
        let Ok(n) = b.parse::<u64>() else {
            return RangeOutcome::Full;
        };
        if n == 0 {
            return RangeOutcome::Unsatisfiable;
        }
        if size == 0 {
            return RangeOutcome::Unsatisfiable;
        }
        let start = size.saturating_sub(n);
        return RangeOutcome::Partial {
            start,
            end: size - 1,
        };
    }

    let Ok(start) = a.parse::<u64>() else {
        return RangeOutcome::Full;
    };
    if start >= size {
        return RangeOutcome::Unsatisfiable;
    }
    if b.is_empty() {
        return RangeOutcome::Partial {
            start,
            end: size - 1,
        };
    }
    let Ok(end) = b.parse::<u64>() else {
        return RangeOutcome::Full;
    };
    if end < start {
        return RangeOutcome::Unsatisfiable;
    }
    RangeOutcome::Partial {
        start,
        end: end.min(size - 1),
    }
}

// ---------------------------------------------------------------- 杂项

fn connect(path: &Path) -> Option<Connection> {
    let conn = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_WRITE).ok()?;
    let _ = conn.busy_timeout(Duration::from_secs(2));
    Some(conn)
}

fn load_handle(conn: &Connection, media_id: &str) -> Option<MediaHandle> {
    conn.query_row(
        "SELECT media_id, app_id, grant_id, rel_path, mime, size, created_at, expires_at
         FROM media_handles WHERE media_id = ?1",
        params![media_id],
        |r| {
            Ok(MediaHandle {
                media_id: r.get(0)?,
                app_id: r.get(1)?,
                grant_id: r.get(2)?,
                rel_path: r.get(3)?,
                mime: r.get(4)?,
                size: r.get(5)?,
                created_at: r.get(6)?,
                expires_at: r.get(7)?,
            })
        },
    )
    .optional()
    .ok()
    .flatten()
}

fn load_grant(conn: &Connection, grant_id: &str) -> Option<DirGrant> {
    conn.query_row(
        "SELECT grant_id, app_id, label, rel_path, mode, source, root_kind, host_root
         FROM dir_grants WHERE grant_id = ?1",
        params![grant_id],
        |r| {
            Ok(DirGrant {
                grant_id: r.get(0)?,
                app_id: r.get(1)?,
                label: r.get(2)?,
                rel_path: r.get(3)?,
                mode: r.get(4)?,
                source: r.get(5)?,
                root_kind: r.get(6)?,
                host_root: r.get(7)?,
            })
        },
    )
    .optional()
    .ok()
    .flatten()
}

fn deny(ctx: &MediaCtx, data_root: &Path, media_id: &str, reason: &str) {
    // 审计只记 id 前 8 位，不记内容。
    let short: String = media_id.chars().take(8).collect();
    Audit::new(data_root).record(
        "media.deny",
        Some(&ctx.app_id),
        serde_json::json!({ "media_id": short, "reason": reason }),
    );
}

fn map_err(e: std::io::Error, msg: &str) -> CapError {
    if e.kind() == std::io::ErrorKind::NotFound {
        CapError::new("ENOENT", msg)
    } else {
        CapError::new("EIO", format!("{msg}: {e}"))
    }
}

/// 扩展名 → MIME（与音匣 `host.js` 的映射保持一致）。
pub fn mime_for(name: &str) -> &'static str {
    let ext = name
        .rsplit_once('.')
        .map(|(_, e)| e.to_ascii_lowercase())
        .unwrap_or_default();
    match ext.as_str() {
        "mp3" => "audio/mpeg",
        "flac" => "audio/flac",
        "m4a" => "audio/mp4",
        "aac" => "audio/aac",
        "ogg" | "opus" => "audio/ogg",
        "wav" => "audio/wav",
        // webm 容器音视频同扩展名；按 v0.2 契约保持 audio/webm（<video> 按容器嗅探仍可播）。
        "webm" => "audio/webm",
        // v0.3：下载回来的图片 / 视频 / PDF 也要能被页面直接引用。
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "avif" => "image/avif",
        "mp4" | "m4v" => "video/mp4",
        "pdf" => "application/pdf",
        _ => "application/octet-stream",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::paths::DataRoot;

    #[test]
    fn mime_table_covers_common_formats() {
        assert_eq!(mime_for("a.mp3"), "audio/mpeg");
        assert_eq!(mime_for("a.FLAC"), "audio/flac");
        assert_eq!(mime_for("a.m4a"), "audio/mp4");
        assert_eq!(mime_for("a.png"), "image/png");
        assert_eq!(mime_for("a.JPG"), "image/jpeg");
        assert_eq!(mime_for("a.mp4"), "video/mp4");
        assert_eq!(mime_for("a.pdf"), "application/pdf");
        assert_eq!(mime_for("noext"), "application/octet-stream");
    }

    #[test]
    fn range_without_header_is_full() {
        assert_eq!(parse_range(None, 100), RangeOutcome::Full);
        assert_eq!(parse_range(Some("items=0-1"), 100), RangeOutcome::Full);
    }

    #[test]
    fn range_variants() {
        assert_eq!(
            parse_range(Some("bytes=0-9"), 100),
            RangeOutcome::Partial { start: 0, end: 9 }
        );
        assert_eq!(
            parse_range(Some("bytes=10-"), 100),
            RangeOutcome::Partial { start: 10, end: 99 }
        );
        assert_eq!(
            parse_range(Some("bytes=-10"), 100),
            RangeOutcome::Partial { start: 90, end: 99 }
        );
        // 超出文件尾 → 截断到 size-1
        assert_eq!(
            parse_range(Some("bytes=90-500"), 100),
            RangeOutcome::Partial { start: 90, end: 99 }
        );
        // 后缀长度大于文件 → 全文件
        assert_eq!(
            parse_range(Some("bytes=-500"), 100),
            RangeOutcome::Partial { start: 0, end: 99 }
        );
    }

    #[test]
    fn range_unsatisfiable_and_multi() {
        assert_eq!(
            parse_range(Some("bytes=100-"), 100),
            RangeOutcome::Unsatisfiable
        );
        assert_eq!(
            parse_range(Some("bytes=5-2"), 100),
            RangeOutcome::Unsatisfiable
        );
        assert_eq!(
            parse_range(Some("bytes=-0"), 100),
            RangeOutcome::Unsatisfiable
        );
        // 多段：允许降级为全量
        assert_eq!(parse_range(Some("bytes=0-1,5-9"), 100), RangeOutcome::Full);
        assert_eq!(parse_range(Some("bytes=abc"), 100), RangeOutcome::Full);
    }

    /// 端到端：open 之后用 serve 读一段，验证 206 + Content-Range。
    #[test]
    fn open_then_serve_returns_partial_content() {
        let root = std::env::temp_dir().join(format!("xshell-media-{}", new_token()));
        std::fs::create_dir_all(root.join("apps/a1/data")).unwrap();
        std::fs::write(root.join("apps/a1/data/song.wav"), b"0123456789").unwrap();

        let data_root = DataRoot::new(root.clone());
        data_root.init_layout().unwrap();
        let db = Db::open(&data_root.db_path()).unwrap();
        db.insert_app(&crate::model::AppRecord {
            app_id: "a1".into(),
            origin: "https://example.com".into(),
            start_url: "https://example.com/".into(),
            name: "T".into(),
            short_name: None,
            icon_path: None,
            manifest_snapshot: "{}".into(),
            manifest_hash: "h".into(),
            declared_perms: vec![],
            declared_hosts: vec![],
            created_at: 1,
        })
        .unwrap();
        let g = DirGrant::own("a1");
        db.add_dir_grant(&g).unwrap();

        let opened = open(
            &db,
            &root,
            "a1",
            "https://example.com",
            std::slice::from_ref(&g),
            &serde_json::json!({ "dir": g.grant_id, "rel": "song.wav" }),
        )
        .unwrap();
        let url = opened["url"].as_str().unwrap().to_string();
        assert!(url.starts_with("https://music.localhost/m/"));
        assert_eq!(opened["mime"], "audio/wav");
        assert_eq!(opened["size"], 10);

        let ctx = MediaCtx {
            app_id: "a1".into(),
            origin: "https://example.com".into(),
            db_path: data_root.db_path(),
            data_root: root.clone(),
        };
        let media_id = opened["media_id"].as_str().unwrap();
        let req = Request::builder()
            .method("GET")
            .uri(format!("/m/{media_id}"))
            .header("range", "bytes=2-5")
            .body(Vec::new())
            .unwrap();
        let resp = serve(&ctx, &req, &root);
        assert_eq!(resp.status(), 206);
        assert_eq!(resp.body().as_slice(), b"2345");
        assert_eq!(
            resp.headers()
                .get("content-range")
                .unwrap()
                .to_str()
                .unwrap(),
            "bytes 2-5/10"
        );

        // HEAD：没有 body，但有长度。
        let head = Request::builder()
            .method("HEAD")
            .uri(format!("/m/{media_id}"))
            .body(Vec::new())
            .unwrap();
        let resp = serve(&ctx, &head, &root);
        assert_eq!(resp.status(), 200);
        assert_eq!(resp.headers().get("content-length").unwrap(), "10");
        assert!(resp.body().is_empty());

        // 伪造 id → 404。
        let bad = Request::builder()
            .method("GET")
            .uri("/m/not-a-real-id")
            .body(Vec::new())
            .unwrap();
        assert_eq!(serve(&ctx, &bad, &root).status(), 404);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn expired_handle_is_404() {
        let root = std::env::temp_dir().join(format!("xshell-media-exp-{}", new_token()));
        std::fs::create_dir_all(root.join("apps/a1/data")).unwrap();
        std::fs::write(root.join("apps/a1/data/x.mp3"), b"abc").unwrap();
        let data_root = DataRoot::new(root.clone());
        data_root.init_layout().unwrap();
        let db = Db::open(&data_root.db_path()).unwrap();
        db.insert_app(&crate::model::AppRecord {
            app_id: "a1".into(),
            origin: "https://example.com".into(),
            start_url: "https://example.com/".into(),
            name: "T".into(),
            short_name: None,
            icon_path: None,
            manifest_snapshot: "{}".into(),
            manifest_hash: "h".into(),
            declared_perms: vec![],
            declared_hosts: vec![],
            created_at: 1,
        })
        .unwrap();
        db.insert_media(&MediaHandle {
            media_id: "old".into(),
            app_id: "a1".into(),
            grant_id: "g".into(),
            rel_path: "x.mp3".into(),
            mime: "audio/mpeg".into(),
            size: 3,
            created_at: 0,
            expires_at: 1,
        })
        .unwrap();
        let ctx = MediaCtx {
            app_id: "a1".into(),
            origin: "https://example.com".into(),
            db_path: data_root.db_path(),
            data_root: root.clone(),
        };
        let req = Request::builder()
            .method("GET")
            .uri("/m/old")
            .body(Vec::new())
            .unwrap();
        assert_eq!(serve(&ctx, &req, &root).status(), 404);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn remote_media_proxies_range_requests() {
        use std::io::{Read as _, Write as _};
        use std::net::TcpListener;

        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let addr = listener.local_addr().unwrap();
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut buf = Vec::new();
            let mut chunk = [0u8; 1024];
            let header_end = loop {
                if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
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
                head.to_ascii_lowercase().contains("range: bytes=2-5"),
                "{head}"
            );
            stream
                .write_all(
                    b"HTTP/1.1 206 Partial Content\r\ncontent-type: audio/mpeg\r\ncontent-range: bytes 2-5/10\r\ncontent-length: 4\r\nconnection: close\r\n\r\n2345",
                )
                .unwrap();
            stream.flush().unwrap();
        });
        let root = std::env::temp_dir().join(format!("xshell-media-remote-{}", new_token()));
        std::fs::create_dir_all(&root).unwrap();
        let data_root = DataRoot::new(root.clone());
        data_root.init_layout().unwrap();
        let db = Db::open(&data_root.db_path()).unwrap();
        db.insert_app(&crate::model::AppRecord {
            app_id: "remote-test-app".into(),
            origin: "https://example.com".into(),
            start_url: "https://example.com/".into(),
            name: "Remote".into(),
            short_name: None,
            icon_path: None,
            manifest_snapshot: "{}".into(),
            manifest_hash: "h".into(),
            declared_perms: vec![],
            declared_hosts: vec![],
            created_at: 1,
        })
        .unwrap();
        let (media_id, _) = open_remote(
            &db,
            "remote-test-app",
            format!("http://{addr}/song.mp3"),
            vec![],
            serde_json::json!({}),
            "audio/mpeg".into(),
        )
        .unwrap();
        let download = resolve_remote_download(
            &db,
            "remote-test-app",
            &root,
            &format!("https://music.localhost/m/{media_id}"),
        )
        .unwrap()
        .unwrap();
        assert_eq!(download.0, format!("http://{addr}/song.mp3"));
        assert_eq!(download.2, media_id);
        let ctx = MediaCtx {
            app_id: "remote-test-app".into(),
            origin: "https://example.com".into(),
            db_path: root.join("shell.db"),
            data_root: root.clone(),
        };
        let req = Request::builder()
            .method("GET")
            .uri(format!("/m/{media_id}"))
            .header("range", "bytes=2-5")
            .body(Vec::new())
            .unwrap();
        let resp = serve(&ctx, &req, &root);
        assert_eq!(resp.status(), 206);
        assert_eq!(resp.body().as_slice(), b"2345");
        assert_eq!(
            resp.headers()
                .get("content-range")
                .unwrap()
                .to_str()
                .unwrap(),
            "bytes 2-5/10"
        );
        server.join().unwrap();
        db.delete_remote_media_for_app("remote-test-app").unwrap();
        let _ = std::fs::remove_dir_all(&root);
    }
}
