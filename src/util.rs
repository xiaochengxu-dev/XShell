//! 通用工具：哈希、base64、路径 sanitize、origin 解析。

use base64::Engine;
use sha2::{Digest, Sha256};
use url::Url;

/// 十六进制 SHA-256。
pub fn sha256_hex(data: &[u8]) -> String {
    let mut h = Sha256::new();
    h.update(data);
    let out = h.finalize();
    let mut s = String::with_capacity(64);
    for b in out {
        s.push_str(&format!("{b:02x}"));
    }
    s
}

/// 标准 base64 编码。
pub fn b64(data: &[u8]) -> String {
    base64::engine::general_purpose::STANDARD.encode(data)
}

/// 标准 base64 解码。
pub fn b64_decode(s: &str) -> Result<Vec<u8>, String> {
    base64::engine::general_purpose::STANDARD
        .decode(s.trim())
        .map_err(|e| format!("base64 解码失败: {e}"))
}

/// 解析 URL 的 origin（scheme://host[:port]）；非法 URL 返回 None。
pub fn origin_of(raw: &str) -> Option<String> {
    let u = Url::parse(raw).ok()?;
    match u.origin() {
        url::Origin::Tuple(scheme, host, port) => {
            let host = host.to_string();
            // 省略默认端口，保持稳定比较。
            let default = matches!((scheme.as_str(), port), ("http", 80) | ("https", 443));
            if default {
                Some(format!("{scheme}://{host}"))
            } else {
                Some(format!("{scheme}://{host}:{port}"))
            }
        }
        _ => None,
    }
}

fn is_windows_reserved(name: &str) -> bool {
    const RESERVED: &[&str] = &[
        "con", "prn", "aux", "nul", "com1", "com2", "com3", "com4", "com5", "com6", "com7", "com8",
        "com9", "lpt1", "lpt2", "lpt3", "lpt4", "lpt5", "lpt6", "lpt7", "lpt8", "lpt9",
    ];
    let n = name.trim_end_matches(['.', ' ']);
    RESERVED.contains(&n)
}

/// 归一化并校验 App 传入的相对路径，返回以 `/` 分隔的安全相对路径。
///
/// 拒绝：绝对路径、盘符、UNC、`..` 逃逸、空段、结尾点/空格、Windows 保留设备名、
/// ADS 备用数据流（`:`）。
pub fn normalize_rel_path(rel: &str) -> Result<String, String> {
    let rel = rel.replace('\\', "/");
    if rel.starts_with('/') {
        return Err("不允许绝对路径".into());
    }
    // 盘符 / UNC
    if rel.len() >= 2 && rel.as_bytes()[1] == b':' {
        return Err("不允许盘符路径".into());
    }
    let mut parts: Vec<&str> = Vec::new();
    for seg in rel.split('/') {
        if seg.is_empty() || seg == "." {
            continue;
        }
        if seg == ".." {
            return Err("不允许 .. 越界".into());
        }
        if seg.contains(':') {
            return Err("不允许备用数据流(ADS)".into());
        }
        if seg.ends_with('.') || seg.ends_with(' ') {
            return Err("路径段不允许以点或空格结尾".into());
        }
        if is_windows_reserved(seg) {
            return Err(format!("不允许 Windows 保留名: {seg}"));
        }
        // 控制字符
        if seg.chars().any(|c| c.is_control()) {
            return Err("路径含控制字符".into());
        }
        parts.push(seg);
    }
    if parts.is_empty() {
        return Err("路径不能为空".into());
    }
    Ok(parts.join("/"))
}

/// slug 校验（用于 shared/<slug>）。
pub fn validate_slug(slug: &str) -> Result<String, String> {
    let s = slug.trim();
    if s.is_empty() || s.len() > 48 {
        return Err("目录名长度须在 1-48 之间".into());
    }
    if !s
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
    {
        return Err("目录名仅允许字母、数字、- 和 _".into());
    }
    if is_windows_reserved(s) {
        return Err("目录名为系统保留名".into());
    }
    Ok(s.to_string())
}

/// 当前 Unix 毫秒时间戳。
pub fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

/// 生成高熵随机 token。
pub fn new_token() -> String {
    format!(
        "{}{}",
        uuid::Uuid::new_v4().simple(),
        uuid::Uuid::new_v4().simple()
    )
}
