//! 网络出口与文件下载（v0.3）：`net.fetch` / `net.download` 共用的策略、检查与字节管线。
//!
//! 设计：`docs/xshell-v0.3-网络出口与文件下载能力设计.md`。
//! 分工：
//! - 本模块只管"一个 URL 能不能打、字节能不能落、是什么类型"，不碰运行态与 UI；
//! - `main` 负责权限门禁、异步回包、进度事件、审计与面板。
//!
//! 三条硬规则（与契约一致，不得放宽）：
//! 1. 出网目标 ∈ 自身 origin ∪ manifest 静态 hosts ∪ 用户运行时批准的主机；
//! 2. 落盘目标 ∈ 某个 grant 内，且 `mode = rw`；
//! 3. 类型只认魔数，白名单外的字节一律拒（HTML / 可执行 / 压缩包全拒）。

use std::io::{Read, Seek, SeekFrom, Write};
use std::net::{IpAddr, Ipv4Addr, ToSocketAddrs};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU64, Ordering};
use std::time::{Duration, Instant};

use cap_std::fs::{FileExt as _, OpenOptions};
use serde_json::Value;
use sha2::{Digest, Sha256};
use url::Url;

use crate::capability::CapError;
use crate::model::{DirGrant, NetHost};
use crate::util::normalize_rel_path;

/// `net.fetch` 响应体上限（4MB）。
pub const MAX_FETCH_BODY: u64 = 4 * 1024 * 1024;
/// `net.fetch` POST body 上限（64KB）。
pub const MAX_POST_BODY: usize = 64 * 1024;
/// 页面凭据代理的单次请求/响应体上限。
pub const MAX_CREDENTIAL_BODY: usize = 16 * 1024 * 1024;
/// URL 长度上限。
pub const MAX_URL_LEN: usize = 2048;
/// manifest 静态 hosts 上限。
pub const MAX_STATIC_HOSTS: usize = 20;
/// 每个 App 运行时批准的主机上限。
pub const MAX_APPROVED_HOSTS: i64 = 10;
/// 重定向跳数上限。
pub const MAX_REDIRECTS: usize = 3;

pub const AUDIO_MAX_BYTES: u64 = 2 * 1024 * 1024 * 1024;
pub const VIDEO_MAX_BYTES: u64 = 20 * 1024 * 1024 * 1024;
pub const IMAGE_MAX_BYTES: u64 = 200 * 1024 * 1024;
pub const PDF_MAX_BYTES: u64 = 1024 * 1024 * 1024;
pub const TEXT_MAX_BYTES: u64 = 200 * 1024 * 1024;
pub const ARCHIVE_MAX_BYTES: u64 = 10 * 1024 * 1024 * 1024;
pub const OTHER_MAX_BYTES: u64 = 10 * 1024 * 1024 * 1024;
/// 类型未知前只做这个上限的粗筛（= 视频上限）。
pub const HARD_MAX_BYTES: u64 = VIDEO_MAX_BYTES;

/// 超过这个大小且服务器支持 Range 时默认切分多连接（App 可传 `threads` 覆盖）。
#[cfg(not(test))]
pub const MULTI_THRESHOLD_BYTES: u64 = 64 * 1024 * 1024;
#[cfg(test)]
pub const MULTI_THRESHOLD_BYTES: u64 = 256 * 1024;

/// 多连接下载的最小分片。
#[cfg(not(test))]
pub const MIN_CHUNK_BYTES: u64 = 8 * 1024 * 1024;
#[cfg(test)]
pub const MIN_CHUNK_BYTES: u64 = 64 * 1024;

pub const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
pub const IDLE_TIMEOUT: Duration = Duration::from_secs(30);
pub const DEFAULT_DOWNLOAD_TIMEOUT_MS: u64 = 60 * 60 * 1000;
pub const MAX_DOWNLOAD_TIMEOUT_MS: u64 = 6 * 60 * 60 * 1000;
pub const DEFAULT_FETCH_TIMEOUT_MS: u64 = 10_000;
pub const MAX_FETCH_TIMEOUT_MS: u64 = 30_000;

const SNIFF_LEN: usize = 512;
const CHUNK: usize = 64 * 1024;
const DISK_CHECK_STEP: u64 = 64 * 1024 * 1024;
const DISK_FLOOR: u64 = 1024 * 1024 * 1024;

// ---------------------------------------------------------------- 主机策略

/// 一个静态 host 模式：精确域名，或 `*.` 前缀（匹配任意子域、不含裸域）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HostPattern {
    wildcard: bool,
    suffix: String,
}

impl HostPattern {
    pub fn parse(raw: &str) -> Result<Self, String> {
        let s = raw.trim().trim_end_matches('.');
        if s.is_empty() || s.len() > 253 {
            return Err("主机名长度非法".into());
        }
        let lower = s.to_ascii_lowercase();
        let (wildcard, host) = match lower.strip_prefix("*.") {
            Some(rest) => (true, rest.to_string()),
            None => (false, lower.clone()),
        };
        if host.contains('*') {
            return Err("通配只允许出现在最前面（*.）".into());
        }
        if host.starts_with('[') || host.parse::<IpAddr>().is_ok() {
            return Err("IP 地址只能通过运行时批准".into());
        }
        if !host
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '.')
        {
            return Err("主机名只允许字母、数字、- 与 .".into());
        }
        if host.starts_with('.') || host.contains("..") || host.ends_with('-') {
            return Err("主机名格式非法".into());
        }
        let suffix = normalize_host(&host)?;
        if is_forbidden_host(&suffix) {
            return Err("不允许 localhost / 内部域名".into());
        }
        Ok(Self { wildcard, suffix })
    }

    pub fn matches(&self, host: &str) -> bool {
        if self.wildcard {
            host.len() > self.suffix.len()
                && host.ends_with(&self.suffix)
                && host.as_bytes()[host.len() - self.suffix.len() - 1] == b'.'
        } else {
            host == self.suffix
        }
    }

    pub fn canonical(&self) -> String {
        if self.wildcard {
            format!("*.{}", self.suffix)
        } else {
            self.suffix.clone()
        }
    }
}

fn normalize_host(raw: &str) -> Result<String, String> {
    let u =
        Url::parse(&format!("https://{raw}/")).map_err(|e| format!("主机名非法（{raw}）：{e}"))?;
    let h = u.host_str().ok_or_else(|| "缺少主机名".to_string())?;
    Ok(h.trim_start_matches('[')
        .trim_end_matches(']')
        .trim_end_matches('.')
        .to_ascii_lowercase())
}

fn is_forbidden_host(h: &str) -> bool {
    h == "localhost"
        || h.ends_with(".localhost")
        || h.ends_with(".local")
        || h.ends_with(".internal")
        || h.ends_with(".home.arpa")
}

/// 校验并归一化一个"用户批准的私有主机"。
///
/// 允许 IP 字面量（IPv6 可带/不带方括号）与任意端口形态的主机名；不允许 scheme、路径、通配。
pub fn normalize_net_host(raw: &str) -> Result<String, String> {
    let raw = raw.trim();
    if raw.is_empty() || raw.len() > 253 {
        return Err("主机名长度非法".into());
    }
    if raw.contains(['/', '*', ' ', '@', '?', '#']) {
        return Err("主机名不能包含 / * 空格 @ ? #".into());
    }
    let bracketed = if raw.contains(':') && !raw.starts_with('[') {
        format!("[{raw}]")
    } else {
        raw.to_string()
    };
    normalize_host(&bracketed)
}

fn is_ip_literal(h: &str) -> bool {
    h.parse::<IpAddr>().is_ok()
}

/// 全局单播判据：内网 / 回环 / 链路本地 / CGNAT / 保留地址都算"不公开"。
pub fn is_public_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => is_public_v4(v4),
        IpAddr::V6(v6) => {
            !(v6.is_loopback()
                || v6.is_unspecified()
                || v6.is_multicast()
                || v6.is_unique_local()
                || v6.is_unicast_link_local())
        }
    }
}

fn is_public_v4(v4: Ipv4Addr) -> bool {
    let o = v4.octets();
    let cgnat = o[0] == 100 && (o[1] & 0xC0) == 64;
    let this_network = o[0] == 0;
    let benchmark = o[0] == 198 && (o[1] & 0xFE) == 18;
    !(v4.is_private()
        || v4.is_loopback()
        || v4.is_link_local()
        || v4.is_broadcast()
        || v4.is_documentation()
        || v4.is_unspecified()
        || v4.is_multicast()
        || cgnat
        || this_network
        || benchmark)
}

fn deny(code: &'static str, msg: impl Into<String>, reason: &'static str) -> CapError {
    CapError::new(code, msg).with_data(serde_json::json!({ "reason": reason }))
}

fn check_public_dns(host: &str, port: u16) -> Result<(), CapError> {
    let addrs: Vec<_> = (host, port)
        .to_socket_addrs()
        .map_err(|e| deny("EIO", format!("解析主机失败：{e}"), "resolve"))?
        .collect();
    if addrs.is_empty() {
        return Err(deny("EIO", "解析主机失败：没有地址", "resolve"));
    }
    if addrs.iter().any(|a| !is_public_ip(a.ip())) {
        return Err(deny(
            "EPERM",
            "目标解析到内网或保留地址，已拒绝（SSRF）",
            "ssrf",
        ));
    }
    Ok(())
}

/// 一次请求的目标策略：自身 origin + 静态 hosts + 用户批准的主机。
pub struct NetPolicy {
    origin_scheme: String,
    origin_host: String,
    origin_port: u16,
    patterns: Vec<HostPattern>,
    approved: Vec<NetHost>,
}

impl NetPolicy {
    pub fn new(origin: &str, static_hosts: &[String], approved: Vec<NetHost>) -> Self {
        let (origin_scheme, origin_host, origin_port) = match Url::parse(origin) {
            Ok(u) => (
                u.scheme().to_ascii_lowercase(),
                u.host_str()
                    .map(|h| {
                        h.trim_start_matches('[')
                            .trim_end_matches(']')
                            .to_ascii_lowercase()
                    })
                    .unwrap_or_default(),
                u.port_or_known_default().unwrap_or(443),
            ),
            Err(_) => ("https".into(), String::new(), 443),
        };
        Self {
            origin_scheme,
            origin_host,
            origin_port,
            patterns: static_hosts
                .iter()
                .filter_map(|s| HostPattern::parse(s).ok())
                .collect(),
            approved,
        }
    }

    pub fn is_origin(&self, u: &Url) -> bool {
        u.scheme() == self.origin_scheme
            && u.host_str()
                .map(|h| {
                    h.trim_start_matches('[')
                        .trim_end_matches(']')
                        .to_ascii_lowercase()
                })
                .as_deref()
                == Some(self.origin_host.as_str())
            && u.port_or_known_default() == Some(self.origin_port)
    }

    /// 是否是用户批准过的主机（精确 host + port + scheme）。
    pub fn is_approved(&self, u: &Url) -> bool {
        let Some(host) = u.host_str() else {
            return false;
        };
        let host = host
            .trim_start_matches('[')
            .trim_end_matches(']')
            .to_ascii_lowercase();
        let port = u.port_or_known_default().unwrap_or(0);
        self.approved
            .iter()
            .any(|a| a.host == host && a.port == port && a.scheme == u.scheme())
    }

    /// 自身 origin 或已批准主机：允许携带 `Authorization`。
    pub fn is_trusted(&self, u: &Url) -> bool {
        self.is_origin(u) || self.is_approved(u)
    }

    /// 校验一个 URL。`resolve_dns = true` 时会额外做一次解析 + 公网地址检查（防 SSRF）。
    pub fn check(&self, raw: &str, resolve_dns: bool) -> Result<Url, CapError> {
        let raw = raw.trim();
        if raw.is_empty() {
            return Err(CapError::new("EINVAL", "URL 不能为空"));
        }
        if raw.len() > MAX_URL_LEN {
            return Err(CapError::new("EINVAL", "URL 过长（>2048）"));
        }
        let u = Url::parse(raw).map_err(|e| CapError::new("EINVAL", format!("URL 非法：{e}")))?;
        let scheme = u.scheme().to_ascii_lowercase();
        if scheme != "https" && scheme != "http" {
            return Err(deny("EPERM", "只允许 https（私有主机可 http）", "scheme"));
        }
        if !u.username().is_empty() || u.password().is_some() {
            return Err(deny("EPERM", "URL 不允许内嵌用户名/密码", "userinfo"));
        }
        let Some(host_raw) = u.host_str() else {
            return Err(CapError::new("EINVAL", "URL 缺少主机名"));
        };
        let host = normalize_host(host_raw).map_err(|e| CapError::new("EINVAL", e))?;
        let Some(port) = u.port_or_known_default() else {
            return Err(CapError::new("EINVAL", "URL 端口非法"));
        };

        if self.is_origin(&u) {
            return Ok(u);
        }
        if self.is_approved(&u) {
            return Ok(u);
        }

        let static_ok =
            scheme == "https" && port == 443 && self.patterns.iter().any(|p| p.matches(&host));
        if !static_ok {
            return Err(deny("EPERM", format!("主机不在白名单：{host}"), "host"));
        }
        if is_forbidden_host(&host) || is_ip_literal(&host) {
            return Err(deny("EPERM", "静态白名单不允许 IP / 本机地址", "ssrf"));
        }
        if resolve_dns {
            check_public_dns(&host, port)?;
        }
        Ok(u)
    }
}

// ---------------------------------------------------------------- 请求头

const ALLOWED_HEADERS: &[&str] = &["referer", "accept", "authorization", "content-type"];

/// 解析 App 传来的 headers（`{ "Referer": "..." }`）。只允许白名单键，禁 CRLF。
pub fn headers_from_value(
    v: Option<&Value>,
    allow_content_type: bool,
) -> Result<Vec<(String, String)>, CapError> {
    let Some(obj) = v else {
        return Ok(Vec::new());
    };
    let Some(map) = obj.as_object() else {
        return Err(CapError::new("EINVAL", "headers 必须是对象"));
    };
    let mut out = Vec::new();
    for (k, val) in map {
        let key = k.to_ascii_lowercase();
        if key == "content-type" && !allow_content_type {
            return Err(CapError::new("EINVAL", "下载不支持 Content-Type 头"));
        }
        if !ALLOWED_HEADERS.contains(&key.as_str()) {
            return Err(CapError::new(
                "EINVAL",
                format!("不允许的请求头：{k}（仅 Referer/Accept/Authorization/Content-Type）"),
            ));
        }
        let Some(s) = val.as_str() else {
            return Err(CapError::new("EINVAL", format!("请求头 {k} 必须是字符串")));
        };
        if s.len() > 1024 || s.contains('\r') || s.contains('\n') {
            return Err(CapError::new("EINVAL", format!("请求头 {k} 非法")));
        }
        if out.iter().any(|(exist, _)| exist == &key) {
            return Err(CapError::new("EINVAL", format!("请求头重复：{k}")));
        }
        out.push((key, s.to_string()));
    }
    Ok(out)
}

fn has_auth_header(headers: &[(String, String)]) -> bool {
    headers.iter().any(|(k, _)| k == "authorization")
}

fn hex_lower(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        out.push_str(&format!("{b:02x}"));
    }
    out
}

fn build_agent(global: Duration) -> ureq::Agent {
    let cfg = ureq::config::Config::builder()
        .http_status_as_error(false)
        // 关键：不读系统代理（否则策略校验与实际连接不是同一条路）。
        .proxy(None)
        // 重定向由我们手动跟，才能逐跳校验白名单。
        .max_redirects(0)
        .user_agent(concat!("XShell/", env!("CARGO_PKG_VERSION")))
        .timeout_global(Some(global))
        .timeout_connect(Some(CONNECT_TIMEOUT))
        .timeout_per_read(Some(IDLE_TIMEOUT))
        .build();
    ureq::Agent::new_with_config(cfg)
}

fn map_ureq_error(e: ureq::Error) -> CapError {
    match e {
        ureq::Error::Timeout(_) => deny("EIO", "网络超时", "timeout"),
        ureq::Error::StatusCode(code) => deny("EIO", format!("HTTP {code}"), "status"),
        ureq::Error::Tls(_) | ureq::Error::Rustls(_) => deny("EIO", "TLS 握手/证书失败", "tls"),
        other => deny("EIO", format!("网络请求失败：{other}"), "network"),
    }
}

fn header_str<'a>(res: &'a ureq::http::Response<ureq::Body>, name: &str) -> Option<&'a str> {
    res.headers().get(name).and_then(|v| v.to_str().ok())
}

fn response_headers(res: &ureq::http::Response<ureq::Body>) -> Vec<(String, String)> {
    FETCH_RESPONSE_HEADERS
        .iter()
        .filter_map(|name| header_str(res, name).map(|v| ((*name).to_string(), v.to_string())))
        .collect()
}

/// GET 并手动跟随重定向（≤3 跳，每跳重做 `policy.check`）。
fn get_following(
    agent: &ureq::Agent,
    policy: &NetPolicy,
    url: &Url,
    headers: &[(String, String)],
) -> Result<(Url, ureq::http::Response<ureq::Body>), CapError> {
    let mut current = url.clone();
    for hop in 0..=MAX_REDIRECTS {
        let mut rb = agent.get(current.as_str());
        for (k, v) in headers {
            // 跨跳不转发 Authorization，避免把凭据带给重定向目标。
            if hop > 0 && k == "authorization" {
                continue;
            }
            rb = rb.header(k.as_str(), v.as_str());
        }
        let res = rb.call().map_err(map_ureq_error)?;
        let status = res.status().as_u16();
        if (300..400).contains(&status) {
            if hop == MAX_REDIRECTS {
                return Err(deny("EPERM", "重定向次数过多", "redirect"));
            }
            let loc = header_str(&res, "location")
                .ok_or_else(|| deny("EIO", "重定向缺少 Location", "redirect"))?;
            let next = current
                .join(loc)
                .map_err(|e| deny("EPERM", format!("重定向地址非法：{e}"), "redirect"))?;
            current = policy.check(next.as_str(), true)?;
            continue;
        }
        return Ok((current, res));
    }
    Err(deny("EPERM", "重定向次数过多", "redirect"))
}

// ---------------------------------------------------------------- net.fetch

pub struct FetchSpec {
    pub url: String,
    pub method: String,
    pub headers: Vec<(String, String)>,
    pub body: Option<String>,
    pub timeout: Duration,
    /// false = 不跟随重定向，把 3xx 与 `location` 原样回给调用方。
    /// 用于「跳转即答案」的接口（音源直链）：壳只做一次请求，**不会**去连跳转目标，
    /// 因此目标是不是 https、在不在白名单，都不影响这次调用。
    pub follow: bool,
}

pub struct FetchOutcome {
    pub status: u16,
    pub headers: Vec<(String, String)>,
    pub body: String,
}

pub struct CredentialRequestSpec {
    pub url: String,
    pub method: String,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
    pub timeout: Duration,
}

pub struct CredentialRequestOutcome {
    pub status: u16,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

/// 页面凭据代理使用：任意受支持方法、二进制请求/响应体，最多 16 MiB。
///
/// 仍走同一个 `NetPolicy`（自身 origin / 声明 hosts / 用户批准 hosts）和同一套
/// `Authorization` 主机限制；不跟随重定向，避免跨主机转发凭据。
pub fn request_credential(
    policy: &NetPolicy,
    spec: &CredentialRequestSpec,
) -> Result<CredentialRequestOutcome, CapError> {
    let method = spec.method.trim().to_ascii_uppercase();
    if !matches!(method.as_str(), "GET" | "HEAD" | "POST" | "PUT" | "DELETE") {
        return Err(CapError::new(
            "EINVAL",
            "method 只支持 GET/HEAD/POST/PUT/DELETE",
        ));
    }
    if spec.body.len() > MAX_CREDENTIAL_BODY {
        return Err(CapError::new(
            "ETOOLARGE",
            format!("请求体超过 {}MiB", MAX_CREDENTIAL_BODY / 1024 / 1024),
        ));
    }
    let url = policy.check(&spec.url, true)?;
    if has_auth_header(&spec.headers) && !policy.is_trusted(&url) {
        return Err(deny(
            "EPERM",
            "凭据/Authorization 只允许发给自身 origin 或已批准的主机",
            "auth",
        ));
    }
    let agent = build_agent(spec.timeout);
    let mut request = ureq::http::Request::builder()
        .method(method.as_str())
        .uri(url.as_str());
    for (k, v) in &spec.headers {
        request = request.header(k.as_str(), v.as_str());
    }
    let request = request
        .body(spec.body.clone())
        .map_err(|e| deny("EIO", format!("构造请求失败：{e}"), "request"))?;
    let response = agent.run(request).map_err(map_ureq_error)?;
    let status = response.status().as_u16();
    let headers = response_headers(&response);
    let mut body = response.into_body();
    let bytes = body
        .with_config()
        .limit(MAX_CREDENTIAL_BODY as u64 + 1)
        .read_to_vec()
        .map_err(|e| deny("EIO", format!("读取响应失败：{e}"), "network"))?;
    if bytes.len() > MAX_CREDENTIAL_BODY {
        return Err(CapError::new("ETOOLARGE", "响应体超过 16MiB"));
    }
    Ok(CredentialRequestOutcome {
        status,
        headers,
        body: bytes,
    })
}

const FETCH_RESPONSE_HEADERS: &[&str] = &[
    "content-type",
    "content-length",
    "etag",
    "last-modified",
    "cache-control",
    "location",
];

/// 文本 / JSON 出网：≤4MB、UTF-8、二进制拒。
pub fn fetch_text(policy: &NetPolicy, spec: &FetchSpec) -> Result<FetchOutcome, CapError> {
    if spec.method != "GET" && spec.method != "POST" {
        return Err(CapError::new("EINVAL", "method 只支持 GET / POST"));
    }
    let url = policy.check(&spec.url, true)?;
    if has_auth_header(&spec.headers) && !policy.is_trusted(&url) {
        return Err(deny(
            "EPERM",
            "Authorization 只允许发给自身 origin 或已批准的主机",
            "auth",
        ));
    }
    let agent = build_agent(spec.timeout);

    let (final_url, res) = if spec.method == "GET" {
        if spec.follow {
            get_following(&agent, policy, &url, &spec.headers)?
        } else {
            // 只发一次、不跟随：调用方要的是 302 的 Location，而不是跳过去的内容。
            let mut rb = agent.get(url.as_str());
            for (k, v) in &spec.headers {
                rb = rb.header(k.as_str(), v.as_str());
            }
            let res = rb.call().map_err(map_ureq_error)?;
            (url.clone(), res)
        }
    } else {
        let body = spec.body.as_deref().unwrap_or("");
        if body.len() > MAX_POST_BODY {
            return Err(CapError::new("ETOOLARGE", "POST body 超过 64KB"));
        }
        let mut rb = agent.post(url.as_str());
        for (k, v) in &spec.headers {
            rb = rb.header(k.as_str(), v.as_str());
        }
        let res = if body.is_empty() {
            rb.send_empty()
        } else {
            rb.send(body.to_string())
        }
        .map_err(map_ureq_error)?;
        let status = res.status().as_u16();
        if (300..400).contains(&status) {
            return Err(deny("EPERM", "POST 不接受重定向", "redirect"));
        }
        (url.clone(), res)
    };
    let _ = &final_url;

    let status = res.status().as_u16();
    // 不跟随时把 3xx 原样回给调用方（body 为空，content-type 往往缺失）
    if !spec.follow && (300..400).contains(&status) {
        let mut headers = Vec::new();
        for name in FETCH_RESPONSE_HEADERS {
            if let Some(v) = header_str(&res, name) {
                headers.push(((*name).to_string(), v.to_string()));
            }
        }
        return Ok(FetchOutcome {
            status,
            headers,
            body: String::new(),
        });
    }
    if status == 204 {
        return Ok(FetchOutcome {
            status,
            headers: Vec::new(),
            body: String::new(),
        });
    }
    let content_type = header_str(&res, "content-type").unwrap_or("").to_string();
    if !is_text_content_type(&content_type) {
        return Err(deny(
            "EBADTYPE",
            "响应不是文本/JSON（二进制请用 net.download）",
            "content_type",
        ));
    }
    let mut headers = Vec::new();
    for name in FETCH_RESPONSE_HEADERS {
        if let Some(v) = header_str(&res, name) {
            headers.push(((*name).to_string(), v.to_string()));
        }
    }
    let mut body = res.into_body();
    let bytes = body
        .with_config()
        .limit(MAX_FETCH_BODY + 1)
        .read_to_vec()
        .map_err(|e| deny("EIO", format!("读取响应失败：{e}"), "network"))?;
    if bytes.len() as u64 > MAX_FETCH_BODY {
        return Err(CapError::new("ETOOLARGE", "响应体超过 4MB"));
    }
    let text = String::from_utf8(bytes).map_err(|_| deny("EIO", "响应不是 UTF-8", "encoding"))?;
    Ok(FetchOutcome {
        status,
        headers,
        body: text,
    })
}

fn is_text_content_type(ct: &str) -> bool {
    let ct = ct
        .split(';')
        .next()
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    ct.starts_with("text/")
        || ct == "application/json"
        || ct == "application/xml"
        || ct.ends_with("+json")
        || ct.ends_with("+xml")
}

// ---------------------------------------------------------------- 类型嗅探

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Audio,
    Video,
    Image,
    Pdf,
    Text,
    Archive,
    Other,
}

impl Kind {
    pub fn name(self) -> &'static str {
        match self {
            Kind::Audio => "audio",
            Kind::Video => "video",
            Kind::Image => "image",
            Kind::Pdf => "pdf",
            Kind::Text => "text",
            Kind::Archive => "archive",
            Kind::Other => "other",
        }
    }

    pub fn max_bytes(self) -> u64 {
        match self {
            Kind::Audio => AUDIO_MAX_BYTES,
            Kind::Video => VIDEO_MAX_BYTES,
            Kind::Image => IMAGE_MAX_BYTES,
            Kind::Pdf => PDF_MAX_BYTES,
            Kind::Text => TEXT_MAX_BYTES,
            Kind::Archive => ARCHIVE_MAX_BYTES,
            Kind::Other => OTHER_MAX_BYTES,
        }
    }

    /// 音频/视频/图片/PDF/文本是基线类型；压缩包与其它任意文件需运行时申请。
    pub fn requires_approval(self) -> bool {
        matches!(self, Kind::Archive | Kind::Other)
    }
}

/// 可执行 / 脚本 / 活动内容的扩展名黑名单：即使魔数没认出来也一律拒绝。
const DANGEROUS_EXTS: &[&str] = &[
    "exe",
    "dll",
    "sys",
    "scr",
    "com",
    "bat",
    "cmd",
    "ps1",
    "psm1",
    "psd1",
    "vbs",
    "vbe",
    "js",
    "mjs",
    "jse",
    "wsf",
    "wsh",
    "hta",
    "msi",
    "msp",
    "cpl",
    "lnk",
    "reg",
    "inf",
    "url",
    "scf",
    "jar",
    "sh",
    "bash",
    "zsh",
    "py",
    "rb",
    "pl",
    "php",
    "asp",
    "aspx",
    "jsp",
    "cgi",
    "svg",
    "iso",
    "img",
    "vhd",
    "vhdx",
    "msix",
    "appx",
    "appxbundle",
    "docm",
    "xlsm",
    "pptm",
    "xlam",
    "dotm",
];

/// 扩展名是否危险（大小写不敏感；取最后一段扩展名）。
pub fn dangerous_ext(rel: &str) -> Option<&'static str> {
    let name = rel.rsplit('/').next().unwrap_or(rel);
    let (_, ext) = name.rsplit_once('.')?;
    let ext = ext.to_ascii_lowercase();
    DANGEROUS_EXTS.iter().find(|e| **e == ext).copied()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Sniff {
    pub kind: Kind,
    pub mime: &'static str,
    pub ext: &'static str,
    /// Content-Type 与嗅探结果的大类不一致（仍接受，审计里记 `mime_mismatch`）。
    pub mismatch: bool,
}

/// 前 512B 的类型判定。返回 `Err(reason)` 表示必须拒绝。
pub fn sniff(bytes: &[u8], content_type: &str) -> Result<Sniff, &'static str> {
    if bytes.is_empty() {
        return Err("empty");
    }
    // 伪装检测优先：HTML / SVG / XML / 可执行，无论扩展名与 Content-Type 写什么。
    let after_bom = bytes.strip_prefix(&[0xEF, 0xBB, 0xBF]).unwrap_or(bytes);
    let trimmed = after_bom
        .iter()
        .position(|b| !b.is_ascii_whitespace())
        .map(|i| &after_bom[i..])
        .unwrap_or(&[]);
    let head = ascii_lower(trimmed, 16);
    if head.starts_with("<!doctype")
        || head.starts_with("<html")
        || head.starts_with("<head")
        || head.starts_with("<script")
        || head.starts_with("<svg")
        || head.starts_with("<?xml")
    {
        return Err("masked_html");
    }
    if bytes.starts_with(b"MZ")
        || bytes.starts_with(b"\x7FELF")
        || bytes.starts_with(&[0xFE, 0xED, 0xFA, 0xCE])
        || bytes.starts_with(&[0xCE, 0xFA, 0xED, 0xFE])
        || bytes.starts_with(&[0xCA, 0xFE, 0xBA, 0xBE])
        || bytes.starts_with(b"#!")
        || is_lnk(bytes)
    {
        return Err("executable");
    }

    let ct = content_type
        .split(';')
        .next()
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();

    // 媒体 / PDF（基线类型）
    if bytes.starts_with(b"ID3") {
        return Ok(done(Kind::Audio, "audio/mpeg", "mp3", &ct));
    }
    if bytes.starts_with(b"fLaC") {
        return Ok(done(Kind::Audio, "audio/flac", "flac", &ct));
    }
    if bytes.starts_with(b"OggS") {
        return Ok(done(Kind::Audio, "audio/ogg", "ogg", &ct));
    }
    if bytes.len() >= 12 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WAVE" {
        return Ok(done(Kind::Audio, "audio/wav", "wav", &ct));
    }
    if bytes.len() >= 4 && bytes[0] == 0xFF && (bytes[1] & 0xE0) == 0xE0 {
        if (bytes[1] & 0x06) == 0x00 {
            return Ok(done(Kind::Audio, "audio/aac", "aac", &ct));
        }
        return Ok(done(Kind::Audio, "audio/mpeg", "mp3", &ct));
    }
    if bytes.len() >= 12 && &bytes[4..8] == b"ftyp" {
        let brand = ascii_lower(&bytes[8..12], 12).trim().to_string();
        if brand == "avif" || brand == "avis" {
            return Ok(done(Kind::Image, "image/avif", "avif", &ct));
        }
        if ct.starts_with("audio/") || brand == "m4a" || brand == "m4b" || brand == "m4p" {
            return Ok(done(Kind::Audio, "audio/mp4", "m4a", &ct));
        }
        return Ok(done(Kind::Video, "video/mp4", "mp4", &ct));
    }
    if bytes.starts_with(&[0x1A, 0x45, 0xDF, 0xA3]) {
        if ct.starts_with("audio/") {
            return Ok(done(Kind::Audio, "audio/webm", "webm", &ct));
        }
        return Ok(done(Kind::Video, "video/webm", "webm", &ct));
    }
    if bytes.starts_with(&[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A]) {
        return Ok(done(Kind::Image, "image/png", "png", &ct));
    }
    if bytes.starts_with(&[0xFF, 0xD8, 0xFF]) {
        return Ok(done(Kind::Image, "image/jpeg", "jpg", &ct));
    }
    if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") {
        return Ok(done(Kind::Image, "image/gif", "gif", &ct));
    }
    if bytes.len() >= 12 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        return Ok(done(Kind::Image, "image/webp", "webp", &ct));
    }
    if bytes.starts_with(b"%PDF-") {
        return Ok(done(Kind::Pdf, "application/pdf", "pdf", &ct));
    }

    // 压缩包（非可执行容器；App 需先申请 archive 类型）
    for (sig, ext) in [
        (&b"PK\x03\x04"[..], "zip"),
        (&b"PK\x05\x06"[..], "zip"),
        (&b"Rar!\x1A\x07"[..], "rar"),
        (&b"7z\xBC\xAF\x27\x1C"[..], "7z"),
        (&b"\x1F\x8B"[..], "gz"),
        (&b"BZh"[..], "bz2"),
        (&b"\xFD7zXZ\x00"[..], "xz"),
    ] {
        if bytes.starts_with(sig) {
            return Ok(done(Kind::Archive, "application/octet-stream", ext, &ct));
        }
    }
    if bytes.len() >= 262 && &bytes[257..262] == b"ustar" {
        return Ok(done(Kind::Archive, "application/x-tar", "tar", &ct));
    }

    // 文本（LRC / JSON / CSV / TXT…）：默认允许，扩展名保持原样（没有则补 .txt）
    if looks_like_text(bytes) {
        return Ok(done(Kind::Text, "text/plain", "txt", &ct));
    }

    // 其余非可执行二进制：允许下载，但需要 App 先申请 other 类型
    Ok(done(Kind::Other, "application/octet-stream", "", &ct))
}

fn done(kind: Kind, mime: &'static str, ext: &'static str, ct: &str) -> Sniff {
    let mismatch = if ct.is_empty() {
        false
    } else {
        match kind {
            Kind::Audio => !(ct.starts_with("audio/") || ct == "application/ogg"),
            Kind::Video => !ct.starts_with("video/"),
            Kind::Image => !ct.starts_with("image/"),
            Kind::Pdf => ct != "application/pdf",
            // 文本 / 压缩包 / 其它不参与“媒体类”交叉校验
            _ => false,
        }
    };
    Sniff {
        kind,
        mime,
        ext,
        mismatch,
    }
}

/// 前 512B 是否像文本：无 NUL、基本是 UTF-8、可打印字符占绝大多数。
fn looks_like_text(bytes: &[u8]) -> bool {
    if bytes.contains(&0) {
        return false;
    }
    let valid = match std::str::from_utf8(bytes) {
        Ok(s) => s,
        Err(e) if e.valid_up_to() + 4 >= bytes.len() => {
            std::str::from_utf8(&bytes[..e.valid_up_to()]).unwrap_or("")
        }
        Err(_) => return false,
    };
    let total = valid.chars().count();
    if total == 0 {
        return false;
    }
    let printable = valid
        .chars()
        .filter(|c| !c.is_control() || matches!(c, '\n' | '\r' | '\t'))
        .count();
    printable * 100 >= total * 90
}

fn ascii_lower(bytes: &[u8], max: usize) -> String {
    let n = bytes.len().min(max);
    bytes[..n]
        .iter()
        .map(|b| {
            let b = if b.is_ascii_uppercase() { b + 32 } else { *b };
            if b.is_ascii() && !b.is_ascii_control() {
                b as char
            } else {
                '\u{FFFD}'
            }
        })
        .collect()
}

fn is_lnk(bytes: &[u8]) -> bool {
    bytes.starts_with(&[0x4C, 0x00, 0x00, 0x00, 0x01, 0x14, 0x02, 0x00])
}

// ---------------------------------------------------------------- 下载

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Expected {
    pub size: Option<u64>,
    pub sha256: Option<String>,
    pub mime: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Overwrite {
    Never,
    Replace,
}

pub struct DownloadSpec {
    pub grant: DirGrant,
    pub data_root: PathBuf,
    pub rel: String,
    pub url: String,
    pub headers: Vec<(String, String)>,
    pub expected: Option<Expected>,
    pub overwrite: Overwrite,
    pub max_bytes: Option<u64>,
    pub timeout: Duration,
    /// 续传起点（>0 时向服务器发 `Range` 并追加到既有 `.part`）。
    pub resume_from: u64,
    /// 上次记录的总大小；续传时若与服务器不一致直接拒绝，避免拼坏文件。
    pub expected_total: Option<u64>,
    /// 多连接数（1 = 单连接；仅对全新文件 + 服务器支持 Range + ≥64MB 生效）。
    pub threads: usize,
    /// 已批准的额外类型：`archive` / `other` / `*`。
    pub approved_types: Vec<String>,
    /// 本次使用的临时文件名（续传时复用旧 `.part`）。
    pub tmp_rel: String,
}

#[derive(Debug)]
pub struct DownloadOutcome {
    pub rel: String,
    pub size: u64,
    pub mime: &'static str,
    pub kind: &'static str,
    pub sha256: String,
    pub etag: Option<String>,
    pub last_modified: Option<String>,
    pub mime_mismatch: bool,
    pub elapsed_ms: u64,
    pub resumed: bool,
    pub threads: usize,
    pub total_size: u64,
}

/// `.part` 清理守卫：成功 / 暂停时把 `keep` 置 true，其余情况删除临时文件。
struct TempGuard<'a> {
    dir: &'a cap_std::fs::Dir,
    path: String,
    keep: bool,
}

impl<'a> TempGuard<'a> {
    fn new(dir: &'a cap_std::fs::Dir, path: &str) -> Self {
        Self {
            dir,
            path: path.to_string(),
            keep: false,
        }
    }
}

impl Drop for TempGuard<'_> {
    fn drop(&mut self) {
        if !self.keep {
            let _ = self.dir.remove_file(&self.path);
        }
    }
}

fn paused_err(resume_from: u64) -> CapError {
    CapError::new("ECANCELED", "下载已暂停").with_data(serde_json::json!({
        "paused": true,
        "resume_from": resume_from,
    }))
}

fn cancelled_err() -> CapError {
    deny("ECANCELED", "下载已取消", "cancelled")
}

fn is_paused(e: &CapError) -> bool {
    e.data
        .as_ref()
        .and_then(|d| d.get("paused"))
        .and_then(|v| v.as_bool())
        .unwrap_or(false)
}

fn parse_content_range(v: &str) -> Option<(u64, u64, u64)> {
    let v = v.trim().strip_prefix("bytes ")?;
    let (range, total) = v.split_once('/')?;
    let total = total.trim().parse::<u64>().ok()?;
    let (a, b) = range.split_once('-')?;
    Some((a.trim().parse().ok()?, b.trim().parse().ok()?, total))
}

fn response_header(res: &ureq::http::Response<ureq::Body>, name: &str) -> Option<String> {
    res.headers()
        .get(name)
        .and_then(|v| v.to_str().ok())
        .map(|s| s.to_string())
}

fn response_len(res: &ureq::http::Response<ureq::Body>) -> Option<u64> {
    response_header(res, "content-length").and_then(|v| v.trim().parse().ok())
}

fn range_headers(base: &[(String, String)], range: &str) -> Vec<(String, String)> {
    let mut out = base.to_vec();
    out.push(("range".into(), range.to_string()));
    out
}

fn read_prefix_reader(reader: &mut dyn Read) -> Result<Vec<u8>, CapError> {
    let mut pre = Vec::with_capacity(SNIFF_LEN);
    let mut buf = [0u8; SNIFF_LEN];
    while pre.len() < SNIFF_LEN {
        let n = reader
            .read(&mut buf[..SNIFF_LEN - pre.len()])
            .map_err(|e| deny("EIO", format!("读取响应失败：{e}"), "network"))?;
        if n == 0 {
            break;
        }
        pre.extend_from_slice(&buf[..n]);
    }
    Ok(pre)
}

fn read_prefix_file(file: &mut cap_std::fs::File) -> Result<Vec<u8>, CapError> {
    file.seek(SeekFrom::Start(0))
        .map_err(|e| deny("EIO", format!("定位临时文件失败：{e}"), "io"))?;
    let mut pre = Vec::with_capacity(SNIFF_LEN);
    let mut buf = [0u8; SNIFF_LEN];
    while pre.len() < SNIFF_LEN {
        let n = file
            .read(&mut buf[..SNIFF_LEN - pre.len()])
            .map_err(|e| deny("EIO", format!("读取临时文件失败：{e}"), "io"))?;
        if n == 0 {
            break;
        }
        pre.extend_from_slice(&buf[..n]);
    }
    file.seek(SeekFrom::End(0))
        .map_err(|e| deny("EIO", format!("定位临时文件失败：{e}"), "io"))?;
    Ok(pre)
}

fn open_temp_rw(dir: &cap_std::fs::Dir, tmp: &str) -> Result<Option<cap_std::fs::File>, CapError> {
    match dir.open_with(tmp, OpenOptions::new().read(true).write(true)) {
        Ok(f) => Ok(Some(f)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(deny("EIO", format!("打开临时文件失败：{e}"), "io")),
    }
}

fn create_temp(dir: &cap_std::fs::Dir, tmp: &str) -> Result<cap_std::fs::File, CapError> {
    dir.open_with(
        tmp,
        OpenOptions::new().read(true).write(true).create_new(true),
    )
    .map_err(|e| deny("EIO", format!("创建临时文件失败：{e}"), "io"))
}

fn hash_prefix(
    dir: &cap_std::fs::Dir,
    tmp: &str,
    len: u64,
    hasher: &mut Sha256,
) -> Result<(), CapError> {
    let mut f = dir
        .open(tmp)
        .map_err(|e| deny("EIO", format!("读取临时文件失败：{e}"), "io"))?;
    let mut left = len;
    let mut buf = vec![0u8; CHUNK];
    while left > 0 {
        let want = (left as usize).min(CHUNK);
        let n = f
            .read(&mut buf[..want])
            .map_err(|e| deny("EIO", format!("读取临时文件失败：{e}"), "io"))?;
        if n == 0 {
            return Err(deny("EIO", "临时文件不完整", "short"));
        }
        hasher.update(&buf[..n]);
        left -= n as u64;
    }
    Ok(())
}

fn hash_file(dir: &cap_std::fs::Dir, tmp: &str, total: u64) -> Result<String, CapError> {
    let mut f = dir
        .open(tmp)
        .map_err(|e| deny("EIO", format!("读取临时文件失败：{e}"), "io"))?;
    let mut hasher = Sha256::new();
    let mut left = total;
    let mut buf = vec![0u8; CHUNK];
    while left > 0 {
        let want = (left as usize).min(CHUNK);
        let n = f
            .read(&mut buf[..want])
            .map_err(|e| deny("EIO", format!("读取临时文件失败：{e}"), "io"))?;
        if n == 0 {
            return Err(deny("EIO", "临时文件不完整", "short"));
        }
        hasher.update(&buf[..n]);
        left -= n as u64;
    }
    Ok(hex_lower(hasher.finalize().as_slice()))
}

#[cfg(windows)]
fn write_all_at(file: &cap_std::fs::File, mut buf: &[u8], mut off: u64) -> std::io::Result<()> {
    while !buf.is_empty() {
        let n = file.seek_write(buf, off)?;
        if n == 0 {
            return Err(std::io::Error::new(
                std::io::ErrorKind::WriteZero,
                "write zero",
            ));
        }
        buf = &buf[n..];
        off += n as u64;
    }
    Ok(())
}

#[cfg(not(windows))]
fn write_all_at(file: &cap_std::fs::File, mut buf: &[u8], mut off: u64) -> std::io::Result<()> {
    while !buf.is_empty() {
        let n = file.write_at(buf, off)?;
        if n == 0 {
            return Err(std::io::Error::new(
                std::io::ErrorKind::WriteZero,
                "write zero",
            ));
        }
        buf = &buf[n..];
        off += n as u64;
    }
    Ok(())
}

fn gate_type(spec: &DownloadSpec, sniffed: &Sniff) -> Result<u64, CapError> {
    if sniffed.kind.requires_approval()
        && !spec
            .approved_types
            .iter()
            .any(|t| t == "*" || t == sniffed.kind.name())
    {
        return Err(CapError::new(
            "EPERM",
            format!(
                "下载 {} 类型需要先在应用里申请（net.types.request）",
                sniffed.kind.name()
            ),
        )
        .with_data(serde_json::json!({
            "reason": "type",
            "kind": sniffed.kind.name(),
        })));
    }
    let kind_limit = sniffed.kind.max_bytes();
    Ok(spec
        .max_bytes
        .map(|m| m.min(kind_limit))
        .unwrap_or(kind_limit))
}

fn final_rel_for(rel: &str, sniffed: &Sniff) -> Result<String, CapError> {
    let out = match sniffed.kind {
        Kind::Text => ensure_ext(rel, "txt"),
        Kind::Archive => ensure_ext(rel, sniffed.ext),
        Kind::Other => rel.to_string(),
        _ => normalize_ext(rel, sniffed.ext),
    };
    validate_download_rel(&out)?;
    Ok(out)
}

fn ensure_ext(rel: &str, ext: &str) -> String {
    let name = rel.rsplit('/').next().unwrap_or(rel);
    let has_ext = name.rfind('.').map(|i| i > 0).unwrap_or(false);
    if has_ext || ext.is_empty() {
        rel.to_string()
    } else {
        format!("{rel}.{ext}")
    }
}

struct StreamCtx<'a> {
    space_base: &'a Path,
    stop: &'a AtomicU8,
    timeout: Duration,
    started: Instant,
    total: Option<u64>,
    limit: u64,
}

/// 把 body 写入临时文件；`prefix_len > 0` 表示前面已有字节（续传）。
#[allow(clippy::too_many_arguments)]
fn stream_body(
    ctx: &StreamCtx<'_>,
    file: &mut cap_std::fs::File,
    reader: &mut dyn Read,
    pre: &[u8],
    write_pre: bool,
    prefix_len: u64,
    hasher: &mut Sha256,
    progress: &mut dyn FnMut(u64, u64),
) -> Result<u64, CapError> {
    let mut count = prefix_len;
    if write_pre {
        if pre.len() as u64 > ctx.limit {
            return Err(CapError::new("ETOOLARGE", "文件超过类型上限"));
        }
        file.write_all(pre)
            .map_err(|e| deny("EIO", format!("写临时文件失败：{e}"), "io"))?;
        hasher.update(pre);
        count += pre.len() as u64;
        progress(count, ctx.total.unwrap_or(0));
    } else {
        progress(count, ctx.total.unwrap_or(0));
    }

    let mut next_disk_check = count + DISK_CHECK_STEP;
    let mut buf = vec![0u8; CHUNK];
    loop {
        match ctx.stop.load(Ordering::Relaxed) {
            1 => return Err(cancelled_err()),
            2 => return Err(paused_err(count)),
            _ => {}
        }
        if ctx.started.elapsed() > ctx.timeout {
            return Err(deny("EIO", "下载超时", "timeout"));
        }
        let n = reader
            .read(&mut buf)
            .map_err(|e| deny("EIO", format!("读取失败：{e}"), "network"))?;
        if n == 0 {
            break;
        }
        count += n as u64;
        if count > ctx.limit {
            return Err(CapError::new("ETOOLARGE", "文件超过类型上限"));
        }
        file.write_all(&buf[..n])
            .map_err(|e| deny("EIO", format!("写临时文件失败：{e}"), "io"))?;
        hasher.update(&buf[..n]);
        if count >= next_disk_check {
            ensure_disk_space(
                ctx.space_base,
                ctx.total
                    .map(|t| t.saturating_sub(count))
                    .unwrap_or(64 * 1024 * 1024),
            )?;
            next_disk_check += DISK_CHECK_STEP;
        }
        progress(count, ctx.total.unwrap_or(0));
    }
    Ok(count)
}

fn set_err(slot: &Mutex<Option<CapError>>, e: CapError) {
    if let Ok(mut g) = slot.lock()
        && g.is_none()
    {
        *g = Some(e);
    }
}

#[allow(clippy::too_many_arguments)]
fn download_parallel(
    spec: &DownloadSpec,
    policy: &NetPolicy,
    url: &Url,
    _dir: &cap_std::fs::Dir,
    _tmp: &str,
    file: &cap_std::fs::File,
    total: u64,
    stop: &AtomicU8,
    progress: &mut dyn FnMut(u64, u64),
) -> Result<(), CapError> {
    let want = spec.threads.clamp(1, 8) as u64;
    let by_size = total.div_ceil(MIN_CHUNK_BYTES).max(1);
    let n = want.min(by_size).min(8) as usize;
    let chunk = total.div_ceil(n as u64);
    let mut chunks: Vec<(u64, u64)> = Vec::new();
    for i in 0..n {
        let s = i as u64 * chunk;
        let e = total.min(s + chunk);
        if s < e {
            chunks.push((s, e));
        }
    }
    if chunks.len() <= 1 {
        return Err(deny("EIO", "分片数不足，回退单连接", "range"));
    }

    let done = AtomicU64::new(0);
    let abort = AtomicBool::new(false);
    let errors: Mutex<Option<CapError>> = Mutex::new(None);
    let chunk_done: Vec<AtomicBool> = chunks.iter().map(|_| AtomicBool::new(false)).collect();
    let headers = spec.headers.clone();
    let started = Instant::now();
    let timeout = spec.timeout;

    let done_ref = &done;
    std::thread::scope(|scope| {
        let mut handles = Vec::new();
        for (idx, (s, e)) in chunks.iter().cloned().enumerate() {
            let headers = headers.clone();
            let abort = &abort;
            let done = done_ref;
            let errors = &errors;
            let chunk_done = &chunk_done[idx];
            handles.push(scope.spawn(move || {
                if abort.load(Ordering::Relaxed) || stop.load(Ordering::Relaxed) != 0 {
                    return;
                }
                let agent = build_agent(timeout);
                let mut hs = headers;
                hs.push(("range".into(), format!("bytes={}-{}", s, e - 1)));
                let res = match get_following(&agent, policy, url, &hs) {
                    Ok((_, r)) => r,
                    Err(err) => {
                        set_err(errors, err);
                        abort.store(true, Ordering::Relaxed);
                        return;
                    }
                };
                if res.status().as_u16() != 206 {
                    set_err(errors, deny("EIO", "分片请求未返回 206", "protocol"));
                    abort.store(true, Ordering::Relaxed);
                    return;
                }
                let cr = response_header(&res, "content-range").unwrap_or_default();
                match parse_content_range(&cr) {
                    Some((cs, _, ct)) if cs == s && ct == total => {}
                    _ => {
                        set_err(errors, deny("EIO", "分片 Content-Range 不符", "protocol"));
                        abort.store(true, Ordering::Relaxed);
                        return;
                    }
                }
                let mut reader = res.into_body().into_reader();
                let mut off = s;
                let mut buf = vec![0u8; CHUNK];
                while off < e {
                    if abort.load(Ordering::Relaxed) || stop.load(Ordering::Relaxed) != 0 {
                        return;
                    }
                    let want = ((e - off) as usize).min(CHUNK);
                    let n = match reader.read(&mut buf[..want]) {
                        Ok(n) => n,
                        Err(err) => {
                            set_err(
                                errors,
                                deny("EIO", format!("分片读取失败：{err}"), "network"),
                            );
                            abort.store(true, Ordering::Relaxed);
                            return;
                        }
                    };
                    if n == 0 {
                        set_err(errors, deny("EIO", "分片提前结束", "short"));
                        abort.store(true, Ordering::Relaxed);
                        return;
                    }
                    if let Err(err) = write_all_at(file, &buf[..n], off) {
                        set_err(errors, deny("EIO", format!("分片写盘失败：{err}"), "io"));
                        abort.store(true, Ordering::Relaxed);
                        return;
                    }
                    off += n as u64;
                    done.fetch_add(n as u64, Ordering::Relaxed);
                }
                chunk_done.store(true, Ordering::Relaxed);
            }));
        }

        loop {
            if stop.load(Ordering::Relaxed) != 0 {
                abort.store(true, Ordering::Relaxed);
                break;
            }
            if errors.lock().map(|g| g.is_some()).unwrap_or(false) {
                abort.store(true, Ordering::Relaxed);
                break;
            }
            if done.load(Ordering::Relaxed) >= total {
                break;
            }
            if started.elapsed() > timeout {
                set_err(&errors, deny("EIO", "下载超时", "timeout"));
                abort.store(true, Ordering::Relaxed);
                break;
            }
            progress(done.load(Ordering::Relaxed), total);
            std::thread::sleep(Duration::from_millis(100));
        }
        for h in handles {
            let _ = h.join();
        }
    });

    if stop.load(Ordering::Relaxed) == 2 {
        let mut prefix = 0;
        for (i, (_, e)) in chunks.iter().enumerate() {
            if chunk_done[i].load(Ordering::Relaxed) {
                prefix = *e;
            } else {
                break;
            }
        }
        let _ = file.set_len(prefix);
        return Err(paused_err(prefix));
    }
    if stop.load(Ordering::Relaxed) == 1 {
        return Err(cancelled_err());
    }
    if let Some(e) = errors.into_inner().unwrap_or(None) {
        return Err(e);
    }
    if done.load(Ordering::Relaxed) != total {
        return Err(deny("EIO", "分片未全部完成", "short"));
    }
    Ok(())
}

/// 执行一次下载。返回前保证：成功 → 目标文件完整落盘；失败 → 目标不存在，
/// 且临时文件只在「暂停」时保留（供 `resume`）。
pub fn run_download(
    spec: &DownloadSpec,
    policy: &NetPolicy,
    stop: &AtomicU8,
    progress: &mut dyn FnMut(u64, u64),
) -> Result<DownloadOutcome, CapError> {
    let started = Instant::now();
    let url = policy.check(&spec.url, true)?;
    if has_auth_header(&spec.headers) && !policy.is_trusted(&url) {
        return Err(deny(
            "EPERM",
            "Authorization 只允许发给自身 origin 或已批准的主机",
            "auth",
        ));
    }

    let args = serde_json::json!({
        "dir": spec.grant.grant_id,
        "rel": spec.rel,
    });
    let target =
        crate::capability::resolve(std::slice::from_ref(&spec.grant), &spec.data_root, &args)?;
    if target.grant.mode != "rw" {
        return Err(CapError::new("EROFS", "目标目录是只读授权"));
    }
    let rel = target.rel.clone();
    validate_download_rel(&rel)?;
    if let Some((parent, _)) = rel.rsplit_once('/')
        && !parent.is_empty()
    {
        target
            .dir
            .create_dir_all(parent)
            .map_err(|e| deny("EIO", format!("创建目录失败：{e}"), "io"))?;
    }
    if spec.overwrite == Overwrite::Never && target.dir.symlink_metadata(&rel).is_ok() {
        return Err(CapError::new("EEXIST", "目标文件已存在"));
    }

    let space_base = grant_base_path(&spec.grant, &spec.data_root);
    let agent = build_agent(spec.timeout);
    let tmp_rel = spec.tmp_rel.clone();

    // ---- 续传：从既有 .part 的末尾继续 ----
    if spec.resume_from > 0 {
        if let Some(mut file) = open_temp_rw(&target.dir, &tmp_rel)? {
            let actual = file
                .metadata()
                .map(|m| m.len())
                .map_err(|e| deny("EIO", format!("读取临时文件失败：{e}"), "io"))?;
            let start = actual;
            if start > 0 {
                let mut guard = TempGuard::new(&target.dir, &tmp_rel);
                let pre = read_prefix_file(&mut file)?;
                let headers = range_headers(&spec.headers, &format!("bytes={start}-"));
                let (_, res) = get_following(&agent, policy, &url, &headers)?;
                let status = res.status().as_u16();
                if status == 200 {
                    // 服务器忽略 Range：无法安全续传，让 App 改用 resume:false 重下。
                    return Err(deny(
                        "EIO",
                        "服务器不支持断点续传（忽略了 Range），请重新下载",
                        "no_range",
                    )
                    .with_data(serde_json::json!({ "restart": true })));
                }
                if status != 206 {
                    return Err(deny("EIO", format!("HTTP {status}"), "status"));
                }
                let content_range = response_header(&res, "content-range").unwrap_or_default();
                let Some((cr_start, _, total)) = parse_content_range(&content_range) else {
                    return Err(deny("EIO", "Content-Range 非法", "protocol"));
                };
                if cr_start != start {
                    return Err(deny("EIO", "Content-Range 起点不符", "protocol"));
                }
                if let Some(expect) = spec.expected_total
                    && expect != total
                {
                    return Err(deny(
                        "EBADHASH",
                        "文件在续传期间发生变化（总大小不同），请重新下载",
                        "size_changed",
                    )
                    .with_data(serde_json::json!({ "restart": true })));
                }
                let content_type = response_header(&res, "content-type").unwrap_or_default();
                let sniffed = sniff(&pre, &content_type)
                    .map_err(|reason| deny("EBADTYPE", bad_type_message(reason), reason))?;
                let limit = gate_type(spec, &sniffed)?;
                if total > limit {
                    return Err(CapError::new(
                        "ETOOLARGE",
                        format!("文件超过 {} 的上限", sniffed.kind.name()),
                    ));
                }
                ensure_disk_space(&space_base, total.saturating_sub(start))?;
                let final_rel = final_rel_for(&rel, &sniffed)?;
                let etag = response_header(&res, "etag");
                let last_modified = response_header(&res, "last-modified");
                let mut hasher = Sha256::new();
                hash_prefix(&target.dir, &tmp_rel, start, &mut hasher)?;
                file.seek(SeekFrom::End(0))
                    .map_err(|e| deny("EIO", format!("定位临时文件失败：{e}"), "io"))?;
                let ctx = StreamCtx {
                    space_base: &space_base,
                    stop,
                    timeout: spec.timeout,
                    started,
                    total: Some(total),
                    limit,
                };
                let mut reader = res.into_body().into_reader();
                let count = match stream_body(
                    &ctx,
                    &mut file,
                    &mut reader,
                    &pre,
                    false,
                    start,
                    &mut hasher,
                    progress,
                ) {
                    Ok(n) => n,
                    Err(e) => {
                        if is_paused(&e) {
                            guard.keep = true;
                        }
                        return Err(e);
                    }
                };
                let sha256 = hex_lower(hasher.finalize().as_slice());
                let outcome = complete(
                    spec,
                    &target.dir,
                    &mut guard,
                    &tmp_rel,
                    &final_rel,
                    count,
                    Some(total),
                    sha256,
                    &sniffed,
                    etag,
                    last_modified,
                    started,
                    true,
                    spec.threads.clamp(1, 8),
                )?;
                guard.keep = true;
                return Ok(outcome);
            }
            // 空 part：清掉后按全新下载处理
            drop(file);
            let _ = target.dir.remove_file(&tmp_rel);
        }
    }

    // ---- 全新下载：先探测是否支持 Range，再决定单连接 / 多连接 ----
    if spec.threads > 1 {
        let probe_headers = range_headers(&spec.headers, "bytes=0-511");
        let (_, probe) = get_following(&agent, policy, &url, &probe_headers)?;
        let status = probe.status().as_u16();
        if status == 206 {
            let content_range = response_header(&probe, "content-range").unwrap_or_default();
            let Some((_, _, total)) = parse_content_range(&content_range) else {
                return Err(deny("EIO", "Content-Range 非法", "protocol"));
            };
            let content_type = response_header(&probe, "content-type").unwrap_or_default();
            let etag = response_header(&probe, "etag");
            let last_modified = response_header(&probe, "last-modified");
            let mut probe_reader = probe.into_body().into_reader();
            let pre = read_prefix_reader(&mut probe_reader)?;
            let sniffed = sniff(&pre, &content_type)
                .map_err(|reason| deny("EBADTYPE", bad_type_message(reason), reason))?;
            let limit = gate_type(spec, &sniffed)?;
            if total > limit {
                return Err(CapError::new(
                    "ETOOLARGE",
                    format!("文件超过 {} 的上限", sniffed.kind.name()),
                ));
            }
            if total >= MULTI_THRESHOLD_BYTES {
                let final_rel = final_rel_for(&rel, &sniffed)?;
                ensure_disk_space(&space_base, total)?;
                let file = create_temp(&target.dir, &tmp_rel)?;
                let mut guard = TempGuard::new(&target.dir, &tmp_rel);
                file.set_len(total)
                    .map_err(|e| deny("EIO", format!("预分配文件失败：{e}"), "io"))?;
                let result = download_parallel(
                    spec,
                    policy,
                    &url,
                    &target.dir,
                    &tmp_rel,
                    &file,
                    total,
                    stop,
                    progress,
                );
                drop(file);
                if let Err(e) = result {
                    if is_paused(&e) {
                        guard.keep = true;
                    }
                    return Err(e);
                }
                let sha256 = hash_file(&target.dir, &tmp_rel, total)?;
                let outcome = complete(
                    spec,
                    &target.dir,
                    &mut guard,
                    &tmp_rel,
                    &final_rel,
                    total,
                    Some(total),
                    sha256,
                    &sniffed,
                    etag,
                    last_modified,
                    started,
                    false,
                    spec.threads.clamp(1, 8),
                )?;
                guard.keep = true;
                return Ok(outcome);
            }
            // 太小：落到单连接全量请求
        } else if status == 200 {
            // 服务器忽略 Range：这个响应本身就是全量 body，直接写盘。
            let content_type = response_header(&probe, "content-type").unwrap_or_default();
            let etag = response_header(&probe, "etag");
            let last_modified = response_header(&probe, "last-modified");
            let content_length = response_len(&probe);
            let mut reader = probe.into_body().into_reader();
            let pre = read_prefix_reader(&mut reader)?;
            let sniffed = sniff(&pre, &content_type)
                .map_err(|reason| deny("EBADTYPE", bad_type_message(reason), reason))?;
            let limit = gate_type(spec, &sniffed)?;
            if let Some(cl) = content_length
                && cl > limit
            {
                return Err(CapError::new(
                    "ETOOLARGE",
                    format!("文件超过 {} 的上限", sniffed.kind.name()),
                ));
            }
            let final_rel = final_rel_for(&rel, &sniffed)?;
            ensure_disk_space(
                &space_base,
                content_length.unwrap_or(64 * 1024 * 1024).min(limit),
            )?;
            let mut file = create_temp(&target.dir, &tmp_rel)?;
            let mut guard = TempGuard::new(&target.dir, &tmp_rel);
            let mut hasher = Sha256::new();
            let ctx = StreamCtx {
                space_base: &space_base,
                stop,
                timeout: spec.timeout,
                started,
                total: content_length,
                limit,
            };
            let count = match stream_body(
                &ctx,
                &mut file,
                &mut reader,
                &pre,
                true,
                0,
                &mut hasher,
                progress,
            ) {
                Ok(n) => n,
                Err(e) => {
                    if is_paused(&e) {
                        guard.keep = true;
                    }
                    return Err(e);
                }
            };
            let _ = file.sync_all();
            drop(file);
            let sha256 = hex_lower(hasher.finalize().as_slice());
            let outcome = complete(
                spec,
                &target.dir,
                &mut guard,
                &tmp_rel,
                &final_rel,
                count,
                content_length,
                sha256,
                &sniffed,
                etag,
                last_modified,
                started,
                false,
                1,
            )?;
            guard.keep = true;
            return Ok(outcome);
        }
        // 探测失败/其他状态：继续走单连接全量 GET
    }

    // ---- 单连接全量 ----
    let (_, res) = get_following(&agent, policy, &url, &spec.headers)?;
    let status = res.status().as_u16();
    if status != 200 {
        return Err(deny("EIO", format!("HTTP {status}"), "status"));
    }
    if let Some(enc) = response_header(&res, "content-encoding")
        && !enc.eq_ignore_ascii_case("identity")
    {
        return Err(deny(
            "EIO",
            "不支持压缩传输（Content-Encoding）",
            "encoding",
        ));
    }
    let content_type = response_header(&res, "content-type").unwrap_or_default();
    let content_length = response_len(&res);
    let etag = response_header(&res, "etag");
    let last_modified = response_header(&res, "last-modified");
    if let Some(cl) = content_length
        && cl > HARD_MAX_BYTES
    {
        return Err(CapError::new("ETOOLARGE", "文件超过类型上限"));
    }
    let mut reader = res.into_body().into_reader();
    let pre = read_prefix_reader(&mut reader)?;
    if pre.is_empty() {
        return Err(deny("EBADTYPE", "响应为空", "empty"));
    }
    let sniffed = sniff(&pre, &content_type)
        .map_err(|reason| deny("EBADTYPE", bad_type_message(reason), reason))?;
    let limit = gate_type(spec, &sniffed)?;
    if let Some(cl) = content_length
        && cl > limit
    {
        return Err(CapError::new(
            "ETOOLARGE",
            format!("文件超过 {} 的上限", sniffed.kind.name()),
        ));
    }
    let final_rel = final_rel_for(&rel, &sniffed)?;
    ensure_disk_space(
        &space_base,
        content_length.unwrap_or(64 * 1024 * 1024).min(limit),
    )?;
    let mut file = create_temp(&target.dir, &tmp_rel)?;
    let mut guard = TempGuard::new(&target.dir, &tmp_rel);
    let mut hasher = Sha256::new();
    let ctx = StreamCtx {
        space_base: &space_base,
        stop,
        timeout: spec.timeout,
        started,
        total: content_length,
        limit,
    };
    let count = match stream_body(
        &ctx,
        &mut file,
        &mut reader,
        &pre,
        true,
        0,
        &mut hasher,
        progress,
    ) {
        Ok(n) => n,
        Err(e) => {
            if is_paused(&e) {
                guard.keep = true;
            }
            return Err(e);
        }
    };
    let _ = file.sync_all();
    drop(file);
    let sha256 = hex_lower(hasher.finalize().as_slice());
    let outcome = complete(
        spec,
        &target.dir,
        &mut guard,
        &tmp_rel,
        &final_rel,
        count,
        content_length,
        sha256,
        &sniffed,
        etag,
        last_modified,
        started,
        false,
        1,
    )?;
    guard.keep = true;
    Ok(outcome)
}

#[allow(clippy::too_many_arguments)]
fn complete(
    spec: &DownloadSpec,
    dir: &cap_std::fs::Dir,
    guard: &mut TempGuard<'_>,
    tmp_rel: &str,
    final_rel: &str,
    size: u64,
    total: Option<u64>,
    sha256: String,
    sniffed: &Sniff,
    etag: Option<String>,
    last_modified: Option<String>,
    started: Instant,
    resumed: bool,
    threads: usize,
) -> Result<DownloadOutcome, CapError> {
    if let Some(t) = total
        && t != size
    {
        return Err(deny(
            "EIO",
            "实际字节数与服务器声明的大小不符",
            if size < t { "short" } else { "long" },
        ));
    }
    if let Some(exp) = &spec.expected {
        if let Some(want) = exp.size
            && want != size
        {
            return Err(deny("EBADHASH", "大小与 expected.size 不符", "size"));
        }
        if let Some(want) = &exp.sha256
            && !want.eq_ignore_ascii_case(&sha256)
        {
            return Err(deny("EBADHASH", "sha256 与 expected.sha256 不符", "sha256"));
        }
        if let Some(want) = &exp.mime
            && want != sniffed.mime
        {
            return Err(deny("EBADTYPE", "响应类型与 expected.mime 不符", "mime"));
        }
    }

    if spec.overwrite == Overwrite::Never {
        match dir.hard_link(tmp_rel, dir, final_rel) {
            Ok(()) => {
                let _ = dir.remove_file(tmp_rel);
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                return Err(CapError::new("EEXIST", "目标文件已存在"));
            }
            Err(_) => {
                if dir.symlink_metadata(final_rel).is_ok() {
                    return Err(CapError::new("EEXIST", "目标文件已存在"));
                }
                dir.rename(tmp_rel, dir, final_rel)
                    .map_err(|e| deny("EIO", format!("改名失败：{e}"), "io"))?;
            }
        }
    } else {
        dir.rename(tmp_rel, dir, final_rel)
            .map_err(|e| deny("EIO", format!("改名失败：{e}"), "io"))?;
    }
    guard.keep = true;
    Ok(DownloadOutcome {
        rel: final_rel.to_string(),
        size,
        mime: sniffed.mime,
        kind: sniffed.kind.name(),
        sha256,
        etag,
        last_modified,
        mime_mismatch: sniffed.mismatch,
        elapsed_ms: started.elapsed().as_millis() as u64,
        resumed,
        threads,
        total_size: size,
    })
}

fn bad_type_message(reason: &'static str) -> String {
    match reason {
        "executable" => "目标看起来是可执行文件/脚本，已拒绝".into(),
        "archive" => "压缩包不在本版允许的类型内".into(),
        "masked_html" => "目标是 HTML/SVG/XML（伪装成媒体），已拒绝".into(),
        "empty" => "响应为空".into(),
        _ => "无法识别的文件类型（不在音频/视频/图片/PDF 白名单）".into(),
    }
}

/// 下载路径的额外校验（在 `normalize_rel_path` 之上）。
pub fn validate_download_rel(rel: &str) -> Result<(), CapError> {
    if rel.is_empty() || rel.ends_with('/') {
        return Err(CapError::new("EINVAL", "rel 必须指向一个文件"));
    }
    if let Some(ext) = dangerous_ext(rel) {
        return Err(CapError::new(
            "EBADTYPE",
            format!("不允许下载可执行/脚本类扩展名：.{ext}"),
        ));
    }
    // 给 `.part-<token>` 与目录前缀留余量，避免撞 Windows 260 限制。
    if rel.chars().count() > 200 {
        return Err(CapError::new("EINVAL", "rel 过长（>200 字符）"));
    }
    for seg in rel.split('/') {
        if seg.len() > 200 {
            return Err(CapError::new("EINVAL", "路径段过长（>200）"));
        }
        if seg.contains(|c: char| "<>\"|?*".contains(c)) {
            return Err(CapError::new("EINVAL", format!("路径段含非法字符：{seg}")));
        }
    }
    normalize_rel_path(rel).map_err(|e| CapError::new("EINVAL", e))?;
    Ok(())
}

/// 把扩展名替换为嗅探结果（保证 media.open 的 mime 正确）。
pub fn normalize_ext(rel: &str, ext: &str) -> String {
    let (dir, name) = match rel.rsplit_once('/') {
        Some((d, n)) => (format!("{d}/"), n),
        None => (String::new(), rel),
    };
    let stem = match name.rfind('.') {
        Some(0) | None => name,
        Some(i) => &name[..i],
    };
    format!("{dir}{stem}.{ext}")
}

fn grant_base_path(grant: &DirGrant, data_root: &Path) -> PathBuf {
    match grant.host_root.as_deref() {
        Some(p) if grant.is_external() => PathBuf::from(p),
        _ => data_root.join(&grant.rel_path),
    }
}

fn ensure_disk_space(base: &Path, remaining: u64) -> Result<(), CapError> {
    let Some(free) = free_space(base) else {
        return Ok(());
    };
    let need = remaining.saturating_add(DISK_FLOOR);
    if free < need {
        return Err(deny(
            "ENOSPC",
            format!("磁盘空间不足：需要约 {}，可用 {}", human(need), human(free)),
            "disk",
        ));
    }
    Ok(())
}

fn human(bytes: u64) -> String {
    if bytes >= 1024 * 1024 * 1024 {
        format!("{:.1}GB", bytes as f64 / (1024.0 * 1024.0 * 1024.0))
    } else {
        format!("{:.1}MB", bytes as f64 / (1024.0 * 1024.0))
    }
}

#[cfg(windows)]
fn free_space(path: &Path) -> Option<u64> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Storage::FileSystem::GetDiskFreeSpaceExW;

    let mut wide: Vec<u16> = path.as_os_str().encode_wide().collect();
    wide.push(0);
    let mut free: u64 = 0;
    let ok = unsafe {
        GetDiskFreeSpaceExW(
            wide.as_ptr(),
            &mut free,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
        )
    };
    (ok != 0).then_some(free)
}

#[cfg(not(windows))]
fn free_space(_path: &Path) -> Option<u64> {
    None
}

// ---------------------------------------------------------------- 测试

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;

    fn approved(host: &str, port: u16, scheme: &str) -> NetHost {
        NetHost {
            app_id: "app".into(),
            host: host.into(),
            port,
            scheme: scheme.into(),
            approved_at: 1,
        }
    }

    #[test]
    fn host_patterns_match_only_their_scope() {
        let exact = HostPattern::parse("music.163.com").unwrap();
        assert!(exact.matches("music.163.com"));
        assert!(!exact.matches("api.music.163.com"));
        assert!(!exact.matches("evil.com"));

        let wild = HostPattern::parse("*.music.126.net").unwrap();
        assert!(wild.matches("m701.music.126.net"));
        assert!(wild.matches("a.b.music.126.net"));
        assert!(!wild.matches("music.126.net"));
        assert!(!wild.matches("evilmusic.126.net"));
        assert_eq!(wild.canonical(), "*.music.126.net");
    }

    #[test]
    fn host_patterns_reject_ssrf_shapes() {
        for bad in [
            "1.2.3.4",
            "localhost",
            "*.localhost",
            "a..b",
            "*foo.com",
            "a:b",
            "[::1]",
        ] {
            assert!(HostPattern::parse(bad).is_err(), "应拒绝: {bad}");
        }
    }

    #[test]
    fn public_ip_classification() {
        for good in ["8.8.8.8", "1.1.1.1", "2001:4860:4860::8888"] {
            assert!(is_public_ip(good.parse().unwrap()), "应为公网: {good}");
        }
        for bad in [
            "127.0.0.1",
            "10.0.0.1",
            "172.16.0.1",
            "192.168.1.1",
            "169.254.1.1",
            "100.64.0.1",
            "0.0.0.0",
            "224.0.0.1",
            "::1",
            "fc00::1",
            "fe80::1",
        ] {
            assert!(!is_public_ip(bad.parse().unwrap()), "应拒绝: {bad}");
        }
    }

    #[test]
    fn policy_allows_origin_and_static_and_approved() {
        let policy = NetPolicy::new(
            "https://app.example",
            &["*.cdn.example".into()],
            vec![approved("192.168.1.9", 8080, "http")],
        );
        assert!(policy.check("https://app.example/x", false).is_ok());
        assert!(policy.check("http://app.example/x", false).is_err());
        assert!(policy.check("https://a.cdn.example/x", false).is_ok());
        assert!(policy.check("https://cdn.example/x", false).is_err());
        assert!(policy.check("https://evil.example/x", false).is_err());
        assert!(policy.check("http://192.168.1.9:8080/x", false).is_ok());
        assert!(policy.check("http://192.168.1.9:9090/x", false).is_err());
        assert!(policy.check("https://192.168.1.9:8080/x", false).is_err());
        assert!(
            policy
                .check("https://user:pass@app.example/x", false)
                .is_err()
        );
        assert!(policy.check("file:///c:/x", false).is_err());
    }

    #[test]
    fn sniff_accepts_media_and_pdf() {
        assert_eq!(
            sniff(&[0xFF, 0xFB, 0x90, 0x64], "audio/mpeg").unwrap().ext,
            "mp3"
        );
        assert_eq!(
            sniff(b"fLaC\x00\x00\x00\x22", "audio/flac").unwrap().ext,
            "flac"
        );
        assert_eq!(
            sniff(b"GIF89a\x01\x00\x01\x00", "image/gif").unwrap().mime,
            "image/gif"
        );
        assert_eq!(
            sniff(b"%PDF-1.7\n", "application/pdf").unwrap().kind,
            Kind::Pdf
        );
        let png = [0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A, 0, 0, 0, 0];
        assert_eq!(sniff(&png, "image/png").unwrap().ext, "png");
    }

    #[test]
    fn sniff_rejects_disguised_and_dangerous() {
        assert_eq!(
            sniff(b"<!doctype html><html>", "audio/mpeg"),
            Err("masked_html")
        );
        assert_eq!(
            sniff(b"\xEF\xBB\xBF<html><body>", "audio/mpeg"),
            Err("masked_html")
        );
        assert_eq!(sniff(b"<svg xmlns=", "image/png"), Err("masked_html"));
        assert_eq!(sniff(b"MZ\x90\x00", "audio/mpeg"), Err("executable"));
        assert_eq!(sniff(b"#! /bin/sh\n", "audio/mpeg"), Err("executable"));
        assert_eq!(sniff(b"", "audio/mpeg"), Err("empty"));
    }

    #[test]
    fn sniff_accepts_non_executable_containers_and_text() {
        assert_eq!(
            sniff(b"PK\x03\x04rest", "application/zip").unwrap().kind,
            Kind::Archive
        );
        assert_eq!(
            sniff(b"\x1F\x8B\x08", "application/gzip").unwrap().kind,
            Kind::Archive
        );
        assert_eq!(
            sniff(b"hello world\n", "text/plain").unwrap().kind,
            Kind::Text
        );
        assert_eq!(
            sniff(b"{\"a\":1}", "application/json").unwrap().kind,
            Kind::Text
        );
        let blob = [0x00u8, 0x01, 0x02, 0x03, 0x00];
        assert_eq!(
            sniff(&blob, "application/octet-stream").unwrap().kind,
            Kind::Other
        );
        assert_eq!(dangerous_ext("a/b.exe"), Some("exe"));
        assert_eq!(dangerous_ext("a/b.JS"), Some("js"));
        assert_eq!(dangerous_ext("a/b.zip"), None);
    }

    #[test]
    fn sniff_m4a_uses_content_type() {
        let m4a = b"\x00\x00\x00\x20ftypM4A \x00\x00\x00\x00";
        assert_eq!(sniff(m4a, "audio/mp4").unwrap().kind, Kind::Audio);
        assert_eq!(sniff(m4a, "").unwrap().kind, Kind::Audio);
        let mp4 = b"\x00\x00\x00\x20ftypisom\x00\x00\x00\x00";
        assert_eq!(sniff(mp4, "video/mp4").unwrap().kind, Kind::Video);
        let avif = b"\x00\x00\x00\x1cftypavif\x00\x00\x00\x00";
        assert_eq!(sniff(avif, "image/avif").unwrap().kind, Kind::Image);
    }

    #[test]
    fn extension_is_normalized() {
        assert_eq!(normalize_ext("a/b.mp3", "flac"), "a/b.flac");
        assert_eq!(normalize_ext("a/b", "mp3"), "a/b.mp3");
        assert_eq!(normalize_ext("a/b.tar.gz", "pdf"), "a/b.tar.pdf");
        assert_eq!(normalize_ext(".hidden", "mp3"), ".hidden.mp3");
    }

    #[test]
    fn download_rel_is_strict() {
        assert!(validate_download_rel("a/b.mp3").is_ok());
        for bad in ["", "a/", "../x", "C:/x", "a/b:c", "a/b<.mp3", "CON"] {
            assert!(validate_download_rel(bad).is_err(), "应拒绝: {bad}");
        }
    }

    #[test]
    fn free_space_is_available() {
        let Some(bytes) = free_space(&std::env::temp_dir()) else {
            return; // 非 Windows 或查询失败：跳过
        };
        assert!(bytes > 0);
    }

    #[test]
    fn headers_allowlist_and_crlf() {
        let ok = serde_json::json!({ "Referer": "https://x/", "Accept": "*/*" });
        assert_eq!(headers_from_value(Some(&ok), false).unwrap().len(), 2);
        let bad = serde_json::json!({ "Cookie": "a=b" });
        assert!(headers_from_value(Some(&bad), false).is_err());
        let ct = serde_json::json!({ "Content-Type": "application/json" });
        assert!(headers_from_value(Some(&ct), false).is_err());
        assert!(headers_from_value(Some(&ct), true).is_ok());
        let crlf = serde_json::json!({ "Referer": "a\r\nX-Evil: 1" });
        assert!(headers_from_value(Some(&crlf), false).is_err());
    }

    // ---- 用本机回环 HTTP 服务做一次真实下载 ----

    struct Server {
        url: String,
        join: Option<std::thread::JoinHandle<()>>,
    }

    impl Drop for Server {
        fn drop(&mut self) {
            if let Some(j) = self.join.take() {
                let _ = j.join();
            }
        }
    }

    fn serve_once(
        status: u16,
        content_type: &str,
        declared_len: Option<usize>,
        body: Vec<u8>,
    ) -> Server {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let ct = content_type.to_string();
        let join = std::thread::spawn(move || {
            let Ok((mut stream, _)) = listener.accept() else {
                return;
            };
            let mut req = [0u8; 4096];
            let _ = stream.read(&mut req);
            let len = declared_len.unwrap_or(body.len());
            let head = format!(
                "HTTP/1.1 {status} OK\r\nContent-Type: {ct}\r\nContent-Length: {len}\r\nConnection: close\r\n\r\n"
            );
            let _ = stream.write_all(head.as_bytes());
            let _ = stream.write_all(&body);
            let _ = stream.flush();
        });
        Server {
            url: format!("http://{addr}/x"),
            join: Some(join),
        }
    }

    fn temp_root(tag: &str) -> PathBuf {
        let root =
            std::env::temp_dir().join(format!("xshell-net-{tag}-{}", crate::util::new_token()));
        std::fs::create_dir_all(root.join("apps/app/data")).unwrap();
        root
    }

    fn download_spec(root: &Path, url: String, rel: &str) -> DownloadSpec {
        DownloadSpec {
            grant: DirGrant::own("app"),
            data_root: root.to_path_buf(),
            rel: rel.into(),
            url,
            headers: vec![],
            expected: None,
            overwrite: Overwrite::Never,
            max_bytes: None,
            timeout: Duration::from_secs(10),
            resume_from: 0,
            expected_total: None,
            threads: 1,
            approved_types: vec![],
            tmp_rel: format!("{rel}.part-{}", crate::util::new_token()),
        }
    }

    fn local_policy(url: &str) -> NetPolicy {
        let u = Url::parse(url).unwrap();
        NetPolicy::new(
            "https://app.example",
            &[],
            vec![approved(
                u.host_str().unwrap(),
                u.port_or_known_default().unwrap(),
                "http",
            )],
        )
    }

    #[test]
    fn downloads_a_valid_audio_file() {
        let mut body = b"ID3\x04\x00\x00\x00\x00\x00\x00".to_vec();
        body.extend(std::iter::repeat_n(0u8, 4096));
        let server = serve_once(200, "audio/mpeg", None, body.clone());
        let root = temp_root("ok");
        let spec = download_spec(&root, server.url.clone(), "media/song");
        let policy = local_policy(&server.url);
        let cancel = AtomicU8::new(0);
        let mut noop = |_: u64, _: u64| {};
        let out = run_download(&spec, &policy, &cancel, &mut noop).unwrap();

        assert_eq!(out.kind, "audio");
        assert_eq!(out.mime, "audio/mpeg");
        assert_eq!(out.rel, "media/song.mp3");
        assert_eq!(out.size, body.len() as u64);
        let saved = std::fs::read(root.join("apps/app/data/media/song.mp3")).unwrap();
        assert_eq!(saved, body);
        // 没有 .part 残留
        assert!(
            !root
                .join("apps/app/data/media")
                .read_dir()
                .unwrap()
                .any(|e| { e.unwrap().file_name().to_string_lossy().contains(".part") })
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn rejects_html_masquerading_as_audio_and_leaves_nothing() {
        let body = b"<!doctype html><html><body>nope</body></html>".to_vec();
        let server = serve_once(200, "audio/mpeg", None, body);
        let root = temp_root("html");
        let spec = download_spec(&root, server.url.clone(), "media/song.mp3");
        let policy = local_policy(&server.url);
        let cancel = AtomicU8::new(0);
        let mut noop = |_: u64, _: u64| {};
        let err = run_download(&spec, &policy, &cancel, &mut noop).unwrap_err();
        assert_eq!(err.code, "EBADTYPE");
        let dir = root.join("apps/app/data/media");
        assert!(!dir.exists() || dir.read_dir().unwrap().next().is_none());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn expected_sha256_is_enforced() {
        let mut body = b"ID3\x04\x00\x00\x00\x00\x00\x00".to_vec();
        body.extend(std::iter::repeat_n(0u8, 2048));
        let want = hex_lower(Sha256::digest(&body).as_slice());

        let server = serve_once(200, "audio/mpeg", None, body.clone());
        let root = temp_root("sha-ok");
        let mut spec = download_spec(&root, server.url.clone(), "media/a.mp3");
        spec.expected = Some(Expected {
            size: Some(body.len() as u64),
            sha256: Some(want.clone()),
            mime: Some("audio/mpeg".into()),
        });
        let policy = local_policy(&server.url);
        let cancel = AtomicU8::new(0);
        let mut noop = |_: u64, _: u64| {};
        let out = run_download(&spec, &policy, &cancel, &mut noop).unwrap();
        assert_eq!(out.sha256, want);
        let _ = std::fs::remove_dir_all(&root);

        let server = serve_once(200, "audio/mpeg", None, body);
        let root = temp_root("sha-bad");
        let mut spec = download_spec(&root, server.url.clone(), "media/a.mp3");
        spec.expected = Some(Expected {
            size: None,
            sha256: Some("0".repeat(64)),
            mime: None,
        });
        let policy = local_policy(&server.url);
        let cancel = AtomicU8::new(0);
        let err = run_download(&spec, &policy, &cancel, &mut noop).unwrap_err();
        assert_eq!(err.code, "EBADHASH");
        let dir = root.join("apps/app/data/media");
        assert!(!dir.exists() || dir.read_dir().unwrap().next().is_none());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn rejects_short_body_against_content_length() {
        let body = b"ID3\x04\x00\x00\x00\x00\x00\x00".to_vec();
        let server = serve_once(200, "audio/mpeg", Some(body.len() + 100), body);
        let root = temp_root("short");
        let spec = download_spec(&root, server.url.clone(), "media/x.mp3");
        let policy = local_policy(&server.url);
        let cancel = AtomicU8::new(0);
        let mut noop = |_: u64, _: u64| {};
        let err = run_download(&spec, &policy, &cancel, &mut noop).unwrap_err();
        assert_eq!(err.code, "EIO");
        let dir = root.join("apps/app/data/media");
        assert!(!dir.exists() || dir.read_dir().unwrap().next().is_none());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn cancellation_removes_partial_file() {
        let mut body = b"ID3\x04\x00\x00\x00\x00\x00\x00".to_vec();
        body.extend(std::iter::repeat_n(0u8, 8192));
        let server = serve_once(200, "audio/mpeg", None, body);
        let root = temp_root("cancel");
        let spec = download_spec(&root, server.url.clone(), "media/x.mp3");
        let policy = local_policy(&server.url);
        let cancel = AtomicU8::new(1);
        let mut noop = |_: u64, _: u64| {};
        let err = run_download(&spec, &policy, &cancel, &mut noop).unwrap_err();
        assert_eq!(err.code, "ECANCELED");
        let dir = root.join("apps/app/data/media");
        assert!(!dir.exists() || dir.read_dir().unwrap().next().is_none());
        let _ = std::fs::remove_dir_all(&root);
    }

    // ---- Range 服务器：支持 206 / Content-Range，供续传与多连接测试 ----

    use std::net::TcpStream;
    use std::sync::Arc;
    use std::sync::atomic::AtomicUsize;

    struct RangeServer {
        url: String,
        addr: std::net::SocketAddr,
        stop: Arc<AtomicBool>,
        hits: Arc<AtomicUsize>,
        join: Option<std::thread::JoinHandle<()>>,
    }

    impl Drop for RangeServer {
        fn drop(&mut self) {
            self.stop.store(true, Ordering::Relaxed);
            // 唤醒阻塞在 accept 上的线程，然后等它退出（避免端口/Drop 竞态）。
            let _ = TcpStream::connect(self.addr);
            if let Some(j) = self.join.take() {
                let _ = j.join();
            }
        }
    }

    fn serve_range(body: Vec<u8>, content_type: &str) -> RangeServer {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let stop = Arc::new(AtomicBool::new(false));
        let hits = Arc::new(AtomicUsize::new(0));
        let body = Arc::new(body);
        let ct = Arc::new(content_type.to_string());
        let th_stop = stop.clone();
        let th_hits = hits.clone();
        let join = std::thread::spawn(move || {
            for stream in listener.incoming() {
                if th_stop.load(Ordering::Relaxed) {
                    break;
                }
                let Ok(mut stream) = stream else { continue };
                handle_range(&mut stream, &body, &ct, &th_hits);
            }
        });
        RangeServer {
            url: format!("http://{addr}/file"),
            addr,
            stop,
            hits,
            join: Some(join),
        }
    }
    fn handle_range(stream: &mut TcpStream, body: &[u8], content_type: &str, hits: &AtomicUsize) {
        hits.fetch_add(1, Ordering::Relaxed);
        let mut req = Vec::new();
        let mut buf = [0u8; 2048];
        loop {
            match stream.read(&mut buf) {
                Ok(0) => break,
                Ok(n) => {
                    req.extend_from_slice(&buf[..n]);
                    if req.windows(4).any(|w| w == b"\r\n\r\n") || req.len() > 16 * 1024 {
                        break;
                    }
                }
                Err(_) => break,
            }
        }
        let text = String::from_utf8_lossy(&req).to_ascii_lowercase();
        let range = text.lines().find_map(|l| {
            let l = l.trim();
            l.strip_prefix("range:").map(|v| v.trim().to_string())
        });
        let (status, start, end, payload): (&str, usize, usize, &[u8]) =
            if let Some(r) = range.as_deref().and_then(parse_range_header) {
                let start = (r.0 as usize).min(body.len().saturating_sub(1));
                let end = (r.1 as usize).min(body.len().saturating_sub(1));
                ("206 Partial Content", start, end, &body[start..=end])
            } else {
                ("200 OK", 0, body.len().saturating_sub(1), body)
            };
        let mut resp = format!(
            "HTTP/1.1 {status}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nAccept-Ranges: bytes\r\n",
            payload.len()
        );
        if status.starts_with("206") {
            resp.push_str(&format!(
                "Content-Range: bytes {start}-{end}/{}\r\n",
                body.len()
            ));
        }
        resp.push_str("Connection: close\r\n\r\n");
        let _ = stream.write_all(resp.as_bytes());
        let _ = stream.write_all(payload);
        let _ = stream.flush();
    }
    fn parse_range_header(v: &str) -> Option<(u64, u64)> {
        let v = v.strip_prefix("bytes=")?;
        let (a, b) = v.split_once('-')?;
        let start: u64 = a.trim().parse().ok()?;
        let end = if b.trim().is_empty() {
            u64::MAX
        } else {
            b.trim().parse().ok()?
        };
        Some((start, end))
    }

    #[test]
    fn resume_from_part_appends_the_rest() {
        let mut body = b"ID3\x04\x00\x00\x00\x00\x00\x00".to_vec();
        body.extend(std::iter::repeat_n(0u8, 1024 * 1024));
        let total = body.len() as u64;
        let server = serve_range(body.clone(), "audio/mpeg");
        let root = temp_root("resume");
        let part_rel = "media/x.mp3.part-0123456789abcdef";
        let part_path = root.join("apps/app/data").join(part_rel);
        std::fs::create_dir_all(part_path.parent().unwrap()).unwrap();
        std::fs::write(&part_path, &body[..300 * 1024]).unwrap();

        let mut spec = download_spec(&root, server.url.clone(), "media/x.mp3");
        spec.resume_from = 300 * 1024;
        spec.expected_total = Some(total);
        spec.tmp_rel = part_rel.into();
        let policy = local_policy(&server.url);
        let stop = AtomicU8::new(0);
        let mut noop = |_: u64, _: u64| {};
        let out = run_download(&spec, &policy, &stop, &mut noop).unwrap();
        assert!(out.resumed);
        assert_eq!(out.size, total);
        let saved = std::fs::read(root.join("apps/app/data/media/x.mp3")).unwrap();
        assert_eq!(saved, body);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn pause_keeps_part_and_resume_finishes() {
        let mut body = b"ID3\x04\x00\x00\x00\x00\x00\x00".to_vec();
        body.extend(std::iter::repeat_n(0u8, 1024 * 1024));
        let total = body.len() as u64;
        let server = serve_range(body.clone(), "audio/mpeg");
        let root = temp_root("pause");
        let spec = download_spec(&root, server.url.clone(), "media/x.mp3");
        let policy = local_policy(&server.url);
        let stop = AtomicU8::new(2);
        let mut noop = |_: u64, _: u64| {};
        let err = run_download(&spec, &policy, &stop, &mut noop).unwrap_err();
        assert_eq!(err.code, "ECANCELED");
        assert!(err.data.as_ref().unwrap()["paused"].as_bool().unwrap());
        let part_path = root.join("apps/app/data").join(&spec.tmp_rel);
        let got = std::fs::metadata(&part_path).unwrap().len();
        assert!(got > 0 && got < total, "part 应保留且未完成：{got}");

        let mut spec2 = download_spec(&root, server.url.clone(), "media/x.mp3");
        spec2.resume_from = got;
        spec2.expected_total = Some(total);
        spec2.tmp_rel = spec.tmp_rel.clone();
        let stop2 = AtomicU8::new(0);
        let out = run_download(&spec2, &policy, &stop2, &mut noop)
            .unwrap_or_else(|e| panic!("resume failed: {e:?}"));
        assert!(out.resumed);
        let saved = std::fs::read(root.join("apps/app/data/media/x.mp3")).unwrap();
        assert_eq!(saved, body);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn parallel_download_writes_all_bytes() {
        let mut body = b"ID3\x04\x00\x00\x00\x00\x00\x00".to_vec();
        body.extend(std::iter::repeat_n(0u8, 1024 * 1024));
        let server = serve_range(body.clone(), "audio/mpeg");
        let root = temp_root("parallel");
        let mut spec = download_spec(&root, server.url.clone(), "media/x.mp3");
        spec.threads = 4;
        let policy = local_policy(&server.url);
        let stop = AtomicU8::new(0);
        let mut noop = |_: u64, _: u64| {};
        let out = run_download(&spec, &policy, &stop, &mut noop)
            .unwrap_or_else(|e| panic!("parallel failed: {e:?}"));
        assert_eq!(out.threads, 4);
        assert!(server.hits.load(Ordering::Relaxed) >= 4);
        let saved = std::fs::read(root.join("apps/app/data/media/x.mp3")).unwrap();
        assert_eq!(saved, body);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn archive_needs_type_approval_but_not_executables() {
        let body = b"PK\x03\x04rest-of-zip".to_vec();
        let server = serve_once(200, "application/zip", None, body.clone());
        let root = temp_root("archive");
        let spec = download_spec(&root, server.url.clone(), "media/a.zip");
        let policy = local_policy(&server.url);
        let stop = AtomicU8::new(0);
        let mut noop = |_: u64, _: u64| {};
        let err = run_download(&spec, &policy, &stop, &mut noop).unwrap_err();
        assert_eq!(err.code, "EPERM");
        assert_eq!(err.data.as_ref().unwrap()["reason"].as_str(), Some("type"));
        let _ = std::fs::remove_dir_all(&root);

        let server = serve_once(200, "application/zip", None, body);
        let root = temp_root("archive-ok");
        let mut spec = download_spec(&root, server.url.clone(), "media/a.zip");
        spec.approved_types = vec!["archive".into()];
        let policy = local_policy(&server.url);
        let out = run_download(&spec, &policy, &stop, &mut noop).unwrap();
        assert_eq!(out.kind, "archive");
        let _ = std::fs::remove_dir_all(&root);

        let root = temp_root("exe");
        let spec = download_spec(&root, "http://127.0.0.1:1/x".into(), "media/a.exe");
        assert_eq!(spec.rel, "media/a.exe");
        assert!(validate_download_rel(&spec.rel).is_err());
        let _ = std::fs::remove_dir_all(&root);
    }

    /// follow:false 必须把 3xx 与 location 原样回给调用方，且不去连跳转目标。
    #[test]
    fn fetch_without_follow_returns_302_and_location() {
        use std::io::{Read as _, Write as _};

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let hits = Arc::new(AtomicUsize::new(0));
        let th_hits = hits.clone();
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(mut s) = stream else { continue };
                let mut buf = [0u8; 1024];
                let _ = s.read(&mut buf);
                th_hits.fetch_add(1, Ordering::Relaxed);
                let _ = s.write_all(
                    b"HTTP/1.1 302 Found\r\nLocation: https://m801.music.126.net/x.mp3\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                );
            }
        });

        let policy = NetPolicy::new(
            "https://app.example",
            &[],
            vec![approved("127.0.0.1", addr.port(), "http")],
        );
        let mk = |follow: bool| FetchSpec {
            url: format!("http://{addr}/song.mp3"),
            method: "GET".into(),
            headers: vec![],
            body: None,
            timeout: Duration::from_secs(5),
            follow,
        };

        // ① 不跟随：302 + location 原样回，body 为空，且只打了一次上游
        let out = fetch_text(&policy, &mk(false)).expect("302 应正常返回，而不是 EBADTYPE / EPERM");
        assert_eq!(out.status, 302);
        let loc = out
            .headers
            .iter()
            .find(|(k, _)| k == "location")
            .map(|(_, v)| v.as_str());
        assert_eq!(loc, Some("https://m801.music.126.net/x.mp3"));
        assert!(out.body.is_empty(), "302 不应带回 body");
        assert_eq!(hits.load(Ordering::Relaxed), 1, "不跟随就不该打第二次");

        // ② 跟随：跳转目标不在白名单 → EPERM（反证我们确实没有去连它）
        let err = match fetch_text(&policy, &mk(true)) {
            Ok(_) => panic!("跳到未批准域应被拒"),
            Err(e) => e,
        };
        assert_eq!(err.code, "EPERM");
    }

    #[test]
    fn credential_request_forwards_method_body_and_headers() {
        use std::io::{Read as _, Write as _};
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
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
                buf.extend_from_slice(&chunk[..n]);
            };
            let head = String::from_utf8_lossy(&buf[..header_end]).to_string();
            assert!(head.starts_with("PUT /x HTTP/1.1"), "{head}");
            assert!(
                head.to_ascii_lowercase().contains("content-length: 5"),
                "{head}"
            );
            assert!(
                head.to_ascii_lowercase()
                    .contains("authorization: bearer test"),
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
                .write_all(b"HTTP/1.1 201 Created\r\ncontent-type: text/plain\r\ncontent-length: 2\r\nconnection: close\r\n\r\nok")
                .unwrap();
            stream.flush().unwrap();
        });
        let url = format!("http://{addr}/x");
        let policy = local_policy(&url);
        let out = request_credential(
            &policy,
            &CredentialRequestSpec {
                url,
                method: "PUT".into(),
                headers: vec![("authorization".into(), "Bearer test".into())],
                body: b"hello".to_vec(),
                timeout: Duration::from_secs(5),
            },
        )
        .unwrap();
        assert_eq!(out.status, 201);
        assert_eq!(out.body, b"ok");
        assert!(
            out.headers
                .iter()
                .any(|(k, v)| k == "content-type" && v == "text/plain")
        );
        server.join().unwrap();
    }
}
