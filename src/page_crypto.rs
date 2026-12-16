//! 页面凭据的本地加解密代理：口令在 Windows 凭据管理器，派生密钥留在壳内存，
//! 页面只拿到密文/明文，拿不到口令或派生密钥。
//!
//! 算法与墨匣现有数据兼容：PBKDF2-SHA256 150000 次 → AES-256-GCM，12 字节 IV；
//! 输出格式由调用方给 `prefix`（墨匣为 `XNOTE-ENC1`）。

use std::collections::HashMap;
use std::path::Path;
use std::sync::{Mutex, OnceLock};

use aes_gcm::aead::{Aead, KeyInit};
use aes_gcm::{Aes256Gcm, Nonce};
use pbkdf2::pbkdf2_hmac;
use sha2_10::Sha256;

use crate::page_secrets;
use crate::util;

const ITERATIONS: u32 = 150_000;
const IV_BYTES: usize = 12;
const MAX_TEXT_BYTES: usize = 8 * 1024 * 1024;
const MAX_PREFIX: usize = 64;

type CacheKey = (String, String, String, String);
static KEY_CACHE: OnceLock<Mutex<HashMap<CacheKey, [u8; 32]>>> = OnceLock::new();

fn cache() -> &'static Mutex<HashMap<CacheKey, [u8; 32]>> {
    KEY_CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

fn check_prefix(prefix: &str) -> Result<(), String> {
    if prefix.is_empty() || prefix.len() > MAX_PREFIX {
        return Err("prefix 长度必须为 1..64".into());
    }
    if prefix
        .chars()
        .any(|c| c == '\n' || c == '\r' || c.is_control())
    {
        return Err("prefix 不能含控制字符".into());
    }
    Ok(())
}

fn derive_key(
    root: &Path,
    app_id: &str,
    credential_id: &str,
    field: &str,
    salt_b64: &str,
) -> Result<[u8; 32], String> {
    let salt = util::b64_decode(salt_b64).map_err(|e| format!("salt {e}"))?;
    if salt.is_empty() || salt.len() > 64 {
        return Err("salt 解码后必须为 1..64 字节".into());
    }
    let key_id = (
        app_id.to_string(),
        credential_id.to_string(),
        field.to_string(),
        salt_b64.to_string(),
    );
    if let Some(key) = cache()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&key_id)
    {
        return Ok(*key);
    }
    let fields = page_secrets::read_fields(root, app_id, credential_id)?;
    let passphrase = fields
        .get(field)
        .ok_or_else(|| format!("凭据缺少字段 {field}"))?;
    if passphrase.is_empty() {
        return Err("口令不能为空".into());
    }
    let mut key = [0u8; 32];
    pbkdf2_hmac::<Sha256>(passphrase.as_bytes(), &salt, ITERATIONS, &mut key);
    cache()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(key_id, key);
    Ok(key)
}

fn cipher_for(key: &[u8; 32]) -> Result<Aes256Gcm, String> {
    Aes256Gcm::new_from_slice(key).map_err(|e| format!("初始化 AES-GCM 失败：{e}"))
}

pub fn encrypt(
    root: &Path,
    app_id: &str,
    credential_id: &str,
    field: &str,
    salt_b64: &str,
    text: &str,
    prefix: &str,
) -> Result<String, String> {
    check_prefix(prefix)?;
    if text.len() > MAX_TEXT_BYTES {
        return Err("明文超过 8 MiB".into());
    }
    let key = derive_key(root, app_id, credential_id, field, salt_b64)?;
    let mut iv = [0u8; IV_BYTES];
    getrandom::fill(&mut iv).map_err(|e| format!("生成随机 IV 失败：{e}"))?;
    let cipher = cipher_for(&key)?;
    let ciphertext = cipher
        .encrypt(Nonce::from_slice(&iv), text.as_bytes())
        .map_err(|_| "AES-GCM 加密失败".to_string())?;
    Ok(format!(
        "{prefix}\n{}\n{}",
        util::b64(&iv),
        util::b64(&ciphertext)
    ))
}

pub fn decrypt(
    root: &Path,
    app_id: &str,
    credential_id: &str,
    field: &str,
    salt_b64: &str,
    payload: &str,
    prefix: &str,
) -> Result<String, String> {
    check_prefix(prefix)?;
    if payload.len() > MAX_TEXT_BYTES.saturating_mul(2) {
        return Err("密文过大".into());
    }
    let mut parts = payload.split('\n');
    if parts.next() != Some(prefix) {
        return Err("密文前缀不匹配".into());
    }
    let iv_b64 = parts.next().ok_or_else(|| "密文格式不完整".to_string())?;
    let ciphertext_b64 = parts.next().ok_or_else(|| "密文格式不完整".to_string())?;
    if parts.next().is_some() {
        return Err("密文格式不合法".into());
    }
    let iv = util::b64_decode(iv_b64).map_err(|e| format!("IV {e}"))?;
    if iv.len() != IV_BYTES {
        return Err("IV 长度不是 12 字节".into());
    }
    let ciphertext = util::b64_decode(ciphertext_b64).map_err(|e| format!("密文 {e}"))?;
    let key = derive_key(root, app_id, credential_id, field, salt_b64)?;
    let cipher = cipher_for(&key)?;
    let plain = cipher
        .decrypt(Nonce::from_slice(&iv), ciphertext.as_ref())
        .map_err(|_| "解密失败：密钥不匹配或密文损坏".to_string())?;
    String::from_utf8(plain).map_err(|_| "解密结果不是 UTF-8".to_string())
}

/// 页面更新/删除凭据后，丢弃该凭据的派生密钥缓存。
pub fn forget(app_id: &str, credential_id: &str) {
    cache()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .retain(|(a, c, _, _), _| a != app_id || c != credential_id);
}

/// 卸载/清理 App 数据时丢弃该 App 的全部派生密钥。
pub fn forget_app(app_id: &str) {
    cache()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .retain(|(a, _, _, _), _| a != app_id);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::page_secrets;
    use serde_json::json;

    #[test]
    fn encrypt_decrypt_roundtrip_and_wrong_password() {
        let root = std::env::temp_dir().join(format!(
            "xshell-page-crypto-{}-{}",
            std::process::id(),
            uuid::Uuid::new_v4().simple()
        ));
        std::fs::create_dir_all(&root).unwrap();
        let fields = json!({"passphrase":"correct horse"})
            .as_object()
            .unwrap()
            .clone();
        page_secrets::save(&root, "app-1", "note-enc", "note", "Notes", &fields).unwrap();
        let salt = util::b64(&[7u8; 16]);
        let out = encrypt(
            &root,
            "app-1",
            "note-enc",
            "passphrase",
            &salt,
            "hello\nworld",
            "XNOTE-ENC1",
        )
        .unwrap();
        assert!(out.starts_with("XNOTE-ENC1\n"));
        assert_eq!(
            decrypt(
                &root,
                "app-1",
                "note-enc",
                "passphrase",
                &salt,
                &out,
                "XNOTE-ENC1"
            )
            .unwrap(),
            "hello\nworld"
        );
        // WebCrypto（PBKDF2 150000 + AES-GCM）用同一口令/盐/IV 生成的密文必须能解。
        let webcrypto = "XNOTE-ENC1\nAAECAwQFBgcICQoL\nXvP5qGgrQwrhDt0aVi2cwE29UMHm+KqPsLu6";
        assert_eq!(
            decrypt(
                &root,
                "app-1",
                "note-enc",
                "passphrase",
                "BwcHBwcHBwcHBwcHBwcHBw==",
                webcrypto,
                "XNOTE-ENC1"
            )
            .unwrap(),
            "hello\nworld"
        );
        let bad = json!({"passphrase":"wrong"}).as_object().unwrap().clone();
        page_secrets::save(&root, "app-1", "note-enc", "note", "Notes", &bad).unwrap();
        forget("app-1", "note-enc");
        assert!(
            decrypt(
                &root,
                "app-1",
                "note-enc",
                "passphrase",
                &salt,
                &out,
                "XNOTE-ENC1"
            )
            .is_err()
        );
        let _ = std::fs::remove_dir_all(&root);
    }
}
