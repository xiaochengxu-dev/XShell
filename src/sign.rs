//! 插件包签名（P1）：Ed25519 + 本地信任存。
//!
//! 设计取舍：
//! - **没有 CA**：一个 `keyId` + 一把公钥就够；信任由用户显式 `trust import` 建立。
//! - 签名对象是 `plugin.lock.json` 的**原始字节**（签完再写入包，验签读原字节），
//!   不做 JSON 重排，避免序列化差异导致验签失败。
//! - 私钥只存在本地文件里；壳只保存公钥（`<data_root>/trust/keys.json`）。
//!
//! 格式：
//! ```jsonc
//! // <key>.key.json（私钥，自己保管）
//! { "keyId": "k-1", "alg": "ed25519", "private": "<base64(32B seed)>" }
//! // <key>.pub.json（可公开）
//! { "keyId": "k-1", "alg": "ed25519", "pub": "<base64(32B)>" }
//! ```
use std::collections::BTreeMap;
use std::fs;
use std::io::{Read, Write};
use std::path::Path;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as B64;
use ed25519_dalek::{Signature, Signer, SigningKey, Verifier, VerifyingKey};
use serde::{Deserialize, Serialize};

/// 信任存路径（相对 DataRoot）。
pub const TRUST_REL: &str = "trust/keys.json";

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct KeyFile {
    #[serde(rename = "keyId")]
    pub key_id: String,
    #[serde(default = "default_alg")]
    pub alg: String,
    pub private: String,
}

fn default_alg() -> String {
    "ed25519".into()
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PubFile {
    #[serde(rename = "keyId")]
    pub key_id: String,
    #[serde(default = "default_alg")]
    pub alg: String,
    pub pub_key: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub added_at: Option<String>,
    /// 这把密钥允许签什么（`app` / `shared`）。缺省 = 不限制（向后兼容老信任存）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scopes: Option<Vec<String>>,
}

#[derive(Debug, Default, Serialize, Deserialize)]
pub struct TrustStore {
    #[serde(default = "one")]
    pub version: u32,
    #[serde(default)]
    pub keys: Vec<PubFile>,
}

fn one() -> u32 {
    1
}

fn b64d(s: &str) -> Result<Vec<u8>, String> {
    B64.decode(s.trim())
        .map_err(|e| format!("base64 解码失败：{e}"))
}

fn key_id_ok(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 64
        && id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_' || c == '.')
}

/// 生成一对密钥，写到 `out_dir`：`<id>.key.json`（私钥）+ `<id>.pub.json`（公钥）。
pub fn keygen(out_dir: &Path, key_id: &str) -> Result<String, String> {
    if !key_id_ok(key_id) {
        return Err("keyId 只能包含字母/数字/-/_/.（≤64）".into());
    }
    let mut seed = [0u8; 32];
    getrandom::fill(&mut seed).map_err(|e| format!("取随机数失败：{e}"))?;
    let sk = SigningKey::from_bytes(&seed);
    let pub_key = B64.encode(sk.verifying_key().to_bytes());
    fs::create_dir_all(out_dir).map_err(|e| format!("建目录失败：{e}"))?;
    let key_path = out_dir.join(format!("{key_id}.key.json"));
    let pub_path = out_dir.join(format!("{key_id}.pub.json"));
    let key = KeyFile {
        key_id: key_id.to_string(),
        alg: "ed25519".into(),
        private: B64.encode(seed),
    };
    let pubf = PubFile {
        key_id: key_id.to_string(),
        alg: "ed25519".into(),
        pub_key,
        added_at: None,
        scopes: None,
    };
    fs::write(
        &key_path,
        serde_json::to_string_pretty(&key).unwrap() + "\n",
    )
    .map_err(|e| format!("写私钥失败：{e}"))?;
    fs::write(
        &pub_path,
        serde_json::to_string_pretty(&pubf).unwrap() + "\n",
    )
    .map_err(|e| format!("写公钥失败：{e}"))?;
    Ok(format!(
        "已生成密钥对\n  私钥 {}（自己保管，别提交、别发给别人）\n  公钥 {}\n\n下一步：xshell plugin trust import \"{}\"",
        key_path.display(),
        pub_path.display(),
        pub_path.display()
    ))
}

fn load_signing_key(path: &Path) -> Result<(String, SigningKey), String> {
    let text = fs::read_to_string(path).map_err(|e| format!("读私钥失败：{e}"))?;
    let k: KeyFile = serde_json::from_str(&text).map_err(|e| format!("私钥文件不合法：{e}"))?;
    if k.alg != "ed25519" {
        return Err(format!("不支持的算法：{}", k.alg));
    }
    let seed = b64d(&k.private)?;
    let seed: [u8; 32] = seed
        .try_into()
        .map_err(|_| "私钥必须是 32 字节（base64）".to_string())?;
    Ok((k.key_id, SigningKey::from_bytes(&seed)))
}

/* ---------------- 信任存 ---------------- */

pub fn trust_path(data_root: &Path) -> std::path::PathBuf {
    data_root.join(TRUST_REL)
}

pub fn load_trust(data_root: &Path) -> Result<TrustStore, String> {
    let p = trust_path(data_root);
    match fs::read_to_string(&p) {
        Ok(t) => serde_json::from_str(&t).map_err(|e| format!("信任存损坏：{e}")),
        Err(_) => Ok(TrustStore {
            version: 1,
            keys: Vec::new(),
        }),
    }
}

fn save_trust(data_root: &Path, store: &TrustStore) -> Result<(), String> {
    let p = trust_path(data_root);
    if let Some(dir) = p.parent() {
        fs::create_dir_all(dir).map_err(|e| format!("建信任目录失败：{e}"))?;
    }
    let text = serde_json::to_string_pretty(store).map_err(|e| e.to_string())?;
    fs::write(&p, text + "\n").map_err(|e| format!("写信任存失败：{e}"))
}

pub fn trust_import(
    data_root: &Path,
    pub_path: &Path,
    scopes: Option<&[String]>,
) -> Result<String, String> {
    let text = fs::read_to_string(pub_path).map_err(|e| format!("读公钥失败：{e}"))?;
    let mut f: PubFile = serde_json::from_str(&text).map_err(|e| format!("公钥文件不合法：{e}"))?;
    if f.alg != "ed25519" {
        return Err(format!("不支持的算法：{}", f.alg));
    }
    if !key_id_ok(&f.key_id) {
        return Err("keyId 不合法".into());
    }
    if let Some(s) = scopes {
        for x in s {
            if x != "app" && x != "shared" {
                return Err(format!("作用域只能是 app / shared：{x}"));
            }
        }
        f.scopes = Some(s.to_vec());
    }
    let raw = b64d(&f.pub_key)?;
    let raw: [u8; 32] = raw
        .try_into()
        .map_err(|_| "公钥必须是 32 字节（base64）".to_string())?;
    // 构造一次，确保是合法公钥
    let _ = VerifyingKey::from_bytes(&raw).map_err(|e| format!("不是合法 ed25519 公钥：{e}"))?;

    let mut store = load_trust(data_root)?;
    store.keys.retain(|k| k.key_id != f.key_id);
    f.added_at = Some(now_iso());
    store.keys.push(f.clone());
    save_trust(data_root, &store)?;
    Ok(format!(
        "已信任发布者 {}（公钥 {}…）\n信任存：{}",
        f.key_id,
        f.pub_key.chars().take(16).collect::<String>(),
        trust_path(data_root).display()
    ))
}

pub fn trust_list(data_root: &Path) -> Result<String, String> {
    let store = load_trust(data_root)?;
    if store.keys.is_empty() {
        return Ok(format!(
            "（还没有信任的发布者；信任存：{}）",
            trust_path(data_root).display()
        ));
    }
    let mut out = format!("信任的发布者（{}）：", trust_path(data_root).display());
    for k in &store.keys {
        out.push_str(&format!(
            "\n  {:<24} {}…  {}",
            k.key_id,
            k.pub_key.chars().take(16).collect::<String>(),
            k.added_at.clone().unwrap_or_default()
        ));
    }
    Ok(out)
}

pub fn trust_remove(data_root: &Path, key_id: &str) -> Result<String, String> {
    let mut store = load_trust(data_root)?;
    let before = store.keys.len();
    store.keys.retain(|k| k.key_id != key_id);
    if store.keys.len() == before {
        return Err(format!("信任存里没有 {key_id}"));
    }
    save_trust(data_root, &store)?;
    Ok(format!("已取消信任 {key_id}"))
}

/// 给 catalog 签名：写入 `keyId`、对文件字节签名、产出 `<file>.sig`。
pub fn sign_catalog_file(path: &Path, key_path: &Path) -> Result<String, String> {
    let (key_id, sk) = load_signing_key(key_path)?;
    let text = fs::read_to_string(path).map_err(|e| format!("读目录失败：{e}"))?;
    let mut v: serde_json::Value =
        serde_json::from_str(&text).map_err(|e| format!("目录不是合法 JSON：{e}"))?;
    v["keyId"] = serde_json::Value::String(key_id.clone());
    let bytes = serde_json::to_vec_pretty(&v).map_err(|e| e.to_string())?;
    fs::write(path, &bytes).map_err(|e| format!("写目录失败：{e}"))?;
    let sig = B64.encode(sk.sign(&bytes).to_bytes());
    let sig_path = path.with_extension("json.sig");
    fs::write(&sig_path, &sig).map_err(|e| format!("写签名失败：{e}"))?;
    Ok(format!(
        "已签名目录：{}\n  keyId {key_id}\n  签名  {}",
        path.display(),
        sig_path.display()
    ))
}

/// 校验 catalog 签名：`keyId` 从 JSON 顶层取，`sig` 是 detached 签名（base64）。
pub fn verify_catalog(
    catalog_bytes: &[u8],
    sig_b64: &str,
    data_root: &Path,
) -> Result<String, String> {
    let v: serde_json::Value =
        serde_json::from_slice(catalog_bytes).map_err(|e| format!("目录不是合法 JSON：{e}"))?;
    let key_id = v
        .get("keyId")
        .and_then(|x| x.as_str())
        .ok_or("目录没有 keyId：先用 plugin sign-catalog 签名")?;
    verify_signature(catalog_bytes, sig_b64.trim(), key_id, data_root, None)?;
    Ok(key_id.to_string())
}

/// 用信任存验签：`sig_b64` 是 `plugin.lock.json` 原始字节的签名。
/// `scope` 给出时，会与信任存里该 key 的 `scopes` 比对（缺省 = 不限制）。
pub fn verify_signature(
    lock_bytes: &[u8],
    sig_b64: &str,
    key_id: &str,
    data_root: &Path,
    scope: Option<&str>,
) -> Result<(), String> {
    if is_key_revoked(data_root, key_id)? {
        return Err(format!("发布者 {key_id} 已被撤销：拒绝验签"));
    }
    let store = load_trust(data_root)?;
    let key = store
        .keys
        .iter()
        .find(|k| k.key_id == key_id)
        .ok_or_else(|| format!("发布者 {key_id} 未被信任：先 xshell plugin trust import"))?;
    if let (Some(allowed), Some(need)) = (&key.scopes, scope) {
        if !allowed.iter().any(|s| s == need) {
            return Err(format!(
                "发布者 {key_id} 未被授权签 {need} 作用域的包（信任时限定为 {}）",
                allowed.join(" / ")
            ));
        }
    }
    let raw = b64d(&key.pub_key)?;
    let raw: [u8; 32] = raw
        .try_into()
        .map_err(|_| "信任存里的公钥不是 32 字节".to_string())?;
    let vk = VerifyingKey::from_bytes(&raw).map_err(|e| format!("公钥非法：{e}"))?;
    let sig = Signature::from_slice(&b64d(sig_b64)?).map_err(|e| format!("签名格式非法：{e}"))?;
    vk.verify(lock_bytes, &sig)
        .map_err(|_| format!("签名校验失败（lock 被改动，或不是 {key_id} 签的）"))
}

/* ---------------- 撤销列表 ---------------- */

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RevokedPkg {
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
}

#[derive(Debug, Default, Serialize, Deserialize)]
pub struct Revocations {
    #[serde(default = "one")]
    pub version: u32,
    #[serde(default)]
    pub keys: Vec<String>,
    #[serde(default)]
    pub packages: Vec<RevokedPkg>,
}

pub fn revocations_path(data_root: &Path) -> std::path::PathBuf {
    data_root.join("trust/revoked.json")
}

fn load_revocations(data_root: &Path) -> Result<Revocations, String> {
    match fs::read_to_string(revocations_path(data_root)) {
        Ok(t) => serde_json::from_str(&t).map_err(|e| format!("撤销清单损坏：{e}")),
        Err(_) => Ok(Revocations {
            version: 1,
            ..Default::default()
        }),
    }
}

fn save_revocations(data_root: &Path, r: &Revocations) -> Result<(), String> {
    let p = revocations_path(data_root);
    if let Some(dir) = p.parent() {
        fs::create_dir_all(dir).map_err(|e| format!("建目录失败：{e}"))?;
    }
    let text = serde_json::to_string_pretty(r).map_err(|e| e.to_string())?;
    fs::write(&p, text + "\n").map_err(|e| format!("写撤销清单失败：{e}"))
}

pub fn is_key_revoked(data_root: &Path, key_id: &str) -> Result<bool, String> {
    Ok(load_revocations(data_root)?
        .keys
        .iter()
        .any(|k| k == key_id))
}

pub fn is_package_revoked(data_root: &Path, id: &str, version: &str) -> Result<bool, String> {
    let r = load_revocations(data_root)?;
    Ok(r.packages
        .iter()
        .any(|p| p.id == id && p.version.as_deref().map(|v| v == version).unwrap_or(true)))
}

pub fn revoke(data_root: &Path, key_id: &str) -> Result<String, String> {
    let mut r = load_revocations(data_root)?;
    if !r.keys.iter().any(|k| k == key_id) {
        r.keys.push(key_id.to_string());
    }
    save_revocations(data_root, &r)?;
    Ok(format!(
        "已撤销 {key_id}：它签的包将无法安装/更新（已装的可继续运行，但标记为已撤销）"
    ))
}

pub fn unrevoke(data_root: &Path, key_id: &str) -> Result<String, String> {
    let mut r = load_revocations(data_root)?;
    let before = r.keys.len();
    r.keys.retain(|k| k != key_id);
    if r.keys.len() == before {
        return Err(format!("{key_id} 不在撤销清单里"));
    }
    save_revocations(data_root, &r)?;
    Ok(format!("已恢复信任 {key_id}"))
}

pub fn revoke_package(data_root: &Path, id: &str, version: Option<&str>) -> Result<String, String> {
    let mut r = load_revocations(data_root)?;
    r.packages.push(RevokedPkg {
        id: id.to_string(),
        version: version.map(|v| v.to_string()),
    });
    save_revocations(data_root, &r)?;
    Ok(format!(
        "已撤销包 {id}{}",
        version.map(|v| format!(" v{v}")).unwrap_or_default()
    ))
}

pub fn list_revocations(data_root: &Path) -> Result<String, String> {
    let r = load_revocations(data_root)?;
    if r.keys.is_empty() && r.packages.is_empty() {
        return Ok(format!(
            "（没有撤销项；清单：{}）",
            revocations_path(data_root).display()
        ));
    }
    let mut out = format!("撤销清单（{}）：", revocations_path(data_root).display());
    for k in &r.keys {
        out.push_str(&format!("\n  key    {k}"));
    }
    for p in &r.packages {
        out.push_str(&format!(
            "\n  pkg    {}{}",
            p.id,
            p.version
                .clone()
                .map(|v| format!(" v{v}"))
                .unwrap_or_else(|| " (全部版本)".into())
        ));
    }
    Ok(out)
}

/// 给已有 `.xplugin` 签名：把 `keyId` 写进 lock、对 lock 原始字节签名、重写包。
pub fn sign_package(pkg: &Path, key_path: &Path) -> Result<String, String> {
    let (key_id, sk) = load_signing_key(key_path)?;

    let file = fs::File::open(pkg).map_err(|e| format!("打开包失败：{e}"))?;
    let mut zip = zip::ZipArchive::new(file).map_err(|e| format!("不是合法 zip：{e}"))?;
    let mut entries: Vec<(String, Vec<u8>)> = Vec::new();
    let mut lock_idx = None;
    for i in 0..zip.len() {
        let mut f = zip.by_index(i).map_err(|e| format!("读条目失败：{e}"))?;
        if f.is_dir() {
            continue;
        }
        let name = f
            .name()
            .map_err(|e| format!("读条目名失败：{e}"))?
            .to_string();
        if name == "SIGNATURE" {
            continue; // 旧签名丢掉，重新签
        }
        let mut buf = Vec::new();
        f.read_to_end(&mut buf)
            .map_err(|e| format!("读 {name} 失败：{e}"))?;
        if name == "plugin.lock.json" {
            lock_idx = Some(entries.len());
        }
        entries.push((name, buf));
    }
    let idx = lock_idx.ok_or("包里缺 plugin.lock.json")?;

    // 把 keyId 写进 lock（签名对象就是这一步之后的字节）
    let mut lock: serde_json::Value =
        serde_json::from_slice(&entries[idx].1).map_err(|e| format!("lock 解析失败：{e}"))?;
    lock["keyId"] = serde_json::Value::String(key_id.clone());
    let lock_bytes = serde_json::to_vec_pretty(&lock).map_err(|e| e.to_string())?;
    entries[idx].1 = lock_bytes.clone();

    let sig = sk.sign(&lock_bytes);
    let sig_b64 = B64.encode(sig.to_bytes());

    // 重写包（先写临时文件，再替换）
    let tmp = pkg.with_extension("signed.part");
    {
        let out = fs::File::create(&tmp).map_err(|e| format!("建临时包失败：{e}"))?;
        let mut zw = zip::ZipWriter::new(out);
        let opts = zip::write::SimpleFileOptions::default()
            .compression_method(zip::CompressionMethod::Deflated);
        for (name, buf) in &entries {
            zw.start_file(name, opts)
                .map_err(|e| format!("写条目失败：{e}"))?;
            zw.write_all(buf).map_err(|e| format!("写条目失败：{e}"))?;
        }
        zw.start_file("SIGNATURE", opts)
            .map_err(|e| format!("写签名失败：{e}"))?;
        zw.write_all(sig_b64.as_bytes())
            .map_err(|e| format!("写签名失败：{e}"))?;
        zw.finish().map_err(|e| format!("收尾失败：{e}"))?;
    }
    fs::rename(&tmp, pkg).map_err(|e| format!("替换包失败：{e}"))?;
    Ok(format!(
        "已签名：{}\n  keyId {key_id}\n  签名 {}…\n（安装端必须有同名公钥在信任存里）",
        pkg.display(),
        &sig_b64[..16.min(sig_b64.len())]
    ))
}

fn now_iso() -> String {
    // 只用于展示，不参与校验
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    format!("unix:{secs}")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp(name: &str) -> std::path::PathBuf {
        let d = std::env::temp_dir().join(format!("xshell-sign-{}-{}", name, std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn keygen_import_then_verify_roundtrip() {
        let dir = tmp("ok");
        let out = keygen(&dir, "k-test").unwrap();
        assert!(out.contains("k-test"));
        let pub_path = dir.join("k-test.pub.json");
        trust_import(&dir, &pub_path, None).unwrap();

        let (key_id, sk) = load_signing_key(&dir.join("k-test.key.json")).unwrap();
        let msg = b"{\"format\":1}";
        let sig = B64.encode(sk.sign(msg).to_bytes());
        assert!(verify_signature(msg, &sig, &key_id, &dir, None).is_ok());
        // 内容一改就失败
        assert!(verify_signature(b"{\"format\":2}", &sig, &key_id, &dir, None).is_err());
        // 未知 key 失败
        assert!(verify_signature(msg, &sig, "k-other", &dir, None).is_err());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn trust_remove_revokes() {
        let dir = tmp("revoke");
        let _ = keygen(&dir, "k1").unwrap();
        trust_import(&dir, &dir.join("k1.pub.json"), None).unwrap();
        let (key_id, sk) = load_signing_key(&dir.join("k1.key.json")).unwrap();
        let sig = B64.encode(sk.sign(b"m").to_bytes());
        assert!(verify_signature(b"m", &sig, &key_id, &dir, None).is_ok());
        trust_remove(&dir, "k1").unwrap();
        assert!(verify_signature(b"m", &sig, &key_id, &dir, None).is_err());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn key_ids_are_restricted() {
        assert!(key_id_ok("k-1.a_b"));
        assert!(!key_id_ok(""));
        assert!(!key_id_ok("a b"));
        assert!(!key_id_ok(&"a".repeat(65)));
    }

    #[test]
    fn scoped_key_cannot_sign_other_scopes() {
        let dir = tmp("scope");
        let _ = keygen(&dir, "ks").unwrap();
        trust_import(&dir, &dir.join("ks.pub.json"), Some(&["app".to_string()])).unwrap();
        let (key_id, sk) = load_signing_key(&dir.join("ks.key.json")).unwrap();
        let sig = B64.encode(sk.sign(b"m").to_bytes());
        assert!(verify_signature(b"m", &sig, &key_id, &dir, Some("app")).is_ok());
        assert!(verify_signature(b"m", &sig, &key_id, &dir, Some("shared")).is_err());
        // 不声明 scope 时不限制（catalog 等无作用域对象）
        assert!(verify_signature(b"m", &sig, &key_id, &dir, None).is_ok());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn catalog_sign_and_verify_roundtrip() {
        let dir = tmp("catalog");
        let _ = keygen(&dir, "kc").unwrap();
        trust_import(&dir, &dir.join("kc.pub.json"), None).unwrap();
        let cat = dir.join("catalog.json");
        fs::write(&cat, br#"{"schemaVersion":2,"plugins":[]}"#).unwrap();
        sign_catalog_file(&cat, &dir.join("kc.key.json")).unwrap();

        let bytes = fs::read(&cat).unwrap();
        let sig = fs::read_to_string(dir.join("catalog.json.sig")).unwrap();
        assert!(verify_catalog(&bytes, &sig, &dir).is_ok());
        // 改动一个字节即失败
        let mut bad = bytes.clone();
        bad.extend_from_slice(b" ");
        assert!(verify_catalog(&bad, &sig, &dir).is_err());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn revoked_key_is_rejected_even_if_still_trusted() {
        let dir = tmp("revoked");
        let _ = keygen(&dir, "k3").unwrap();
        trust_import(&dir, &dir.join("k3.pub.json"), None).unwrap();
        let (key_id, sk) = load_signing_key(&dir.join("k3.key.json")).unwrap();
        let sig = B64.encode(sk.sign(b"m").to_bytes());
        assert!(verify_signature(b"m", &sig, &key_id, &dir, None).is_ok());
        revoke(&dir, &key_id).unwrap();
        assert!(is_key_revoked(&dir, &key_id).unwrap());
        assert!(verify_signature(b"m", &sig, &key_id, &dir, None).is_err());
        unrevoke(&dir, &key_id).unwrap();
        assert!(verify_signature(b"m", &sig, &key_id, &dir, None).is_ok());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn revoked_package_is_detected() {
        let dir = tmp("revokedpkg");
        assert!(!is_package_revoked(&dir, "x", "1.0.0").unwrap());
        revoke_package(&dir, "x", Some("1.0.0")).unwrap();
        assert!(is_package_revoked(&dir, "x", "1.0.0").unwrap());
        assert!(!is_package_revoked(&dir, "x", "1.1.0").unwrap());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn signs_and_verifies_package_roundtrip() {
        let dir = tmp("pkg");
        let _ = keygen(&dir, "k2").unwrap();
        trust_import(&dir, &dir.join("k2.pub.json"), None).unwrap();

        // 造一个最小包
        let pkg = dir.join("p.xplugin");
        {
            let f = fs::File::create(&pkg).unwrap();
            let mut zw = zip::ZipWriter::new(f);
            let opts = zip::write::SimpleFileOptions::default();
            zw.start_file("plugin.lock.json", opts).unwrap();
            zw.write_all(br#"{"format":1,"id":"x","version":"1.0.0","files":[]}"#)
                .unwrap();
            zw.start_file("plugin.json", opts).unwrap();
            zw.write_all(br#"{"id":"x"}"#).unwrap();
            zw.finish().unwrap();
        }
        sign_package(&pkg, &dir.join("k2.key.json")).unwrap();

        // 读回：lock 里有 keyId，SIGNATURE 存在且能验过
        let mut zip = zip::ZipArchive::new(fs::File::open(&pkg).unwrap()).unwrap();
        let mut lock = Vec::new();
        zip.by_name("plugin.lock.json")
            .unwrap()
            .read_to_end(&mut lock)
            .unwrap();
        let v: serde_json::Value = serde_json::from_slice(&lock).unwrap();
        assert_eq!(v["keyId"], "k2");
        let mut sig = String::new();
        zip.by_name("SIGNATURE")
            .unwrap()
            .read_to_string(&mut sig)
            .unwrap();
        assert!(verify_signature(&lock, &sig, "k2", &dir, None).is_ok());
        let _ = fs::remove_dir_all(&dir);
    }
}
