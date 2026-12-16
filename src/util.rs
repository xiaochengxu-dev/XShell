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

/// URL 组件级百分号编码（空格编码为 `%20`，不产生 `+`）。
pub fn url_encode_component(value: &str) -> String {
    let encoded: String = url::form_urlencoded::byte_serialize(value.as_bytes()).collect();
    encoded.replace('+', "%20")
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
    // 带扩展名的写法同样保留（如 `NUL.txt` 在 Windows 上依旧指向设备）。
    let stem = n.split('.').next().unwrap_or(n);
    RESERVED.contains(&stem.to_ascii_lowercase().as_str())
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn origin_is_normalized_without_default_port() {
        assert_eq!(
            origin_of("https://example.com/app/index.html").as_deref(),
            Some("https://example.com")
        );
        assert_eq!(
            origin_of("https://example.com:443/a").as_deref(),
            Some("https://example.com")
        );
        assert_eq!(
            origin_of("http://127.0.0.1:8787/").as_deref(),
            Some("http://127.0.0.1:8787")
        );
        // 非 http(s) 的 opaque origin 一律无效（桥只接受已注册 origin）。
        assert_eq!(origin_of("about:blank"), None);
        assert_eq!(origin_of("file:///C:/x.html"), None);
        assert_eq!(origin_of("not a url"), None);
    }

    #[test]
    fn rel_path_rejects_escape_vectors() {
        for bad in [
            r"../../shell.db",
            r"a/../../b",
            r"..",
            r"/abs/path",
            r"\\server\share",
            r"C:/Windows",
            r"c:\x",
            r"a:b",
            r"a/b:stream",
            "a.",
            "a ",
            "CON",
            "nul.txt",
            "aux/file",
            "",
            ".",
            "a\x07b",
        ] {
            assert!(
                normalize_rel_path(bad).is_err(),
                "应拒绝非法相对路径: {bad:?}"
            );
        }
    }

    #[test]
    fn rel_path_is_normalized() {
        assert_eq!(normalize_rel_path("a/b.txt").unwrap(), "a/b.txt");
        assert_eq!(normalize_rel_path("a//b").unwrap(), "a/b");
        assert_eq!(normalize_rel_path("./a/./b").unwrap(), "a/b");
        assert_eq!(normalize_rel_path(r"a\b\c.txt").unwrap(), "a/b/c.txt");
        assert_eq!(
            normalize_rel_path("notes/中文.txt").unwrap(),
            "notes/中文.txt"
        );
    }

    #[test]
    fn slug_rules() {
        for ok in ["music", "a-b_c", "A1", "1234567890"] {
            assert!(validate_slug(ok).is_ok(), "应接受 {ok:?}");
        }
        for bad in [
            "",
            " ",
            "con",
            "NUL",
            "a b",
            "a.b",
            "a/b",
            "中文",
            "a-very-long-slug-that-exceeds-the-forty-eight-character-limit",
        ] {
            assert!(validate_slug(bad).is_err(), "应拒绝 {bad:?}");
        }
    }

    #[test]
    fn sha256_matches_known_digest() {
        assert_eq!(
            sha256_hex(b""),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
        assert_eq!(
            sha256_hex(b"abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
    }

    #[test]
    fn base64_roundtrip() {
        let raw = "hello 世界".as_bytes();
        assert_eq!(b64_decode(&b64(raw)).unwrap(), raw);
        assert!(b64_decode("!!!not base64!!!").is_err());
    }

    #[test]
    fn tokens_are_unique_and_hex() {
        let a = new_token();
        let b = new_token();
        assert_eq!(a.len(), 64);
        assert_ne!(a, b);
        assert!(a.chars().all(|c| c.is_ascii_hexdigit()));
    }
}
