//! 插件会话（v0.7）：壳给「app → 自己的插件」发短期签名票据，免掉用户的访问密码。
//!
//! 契约见 `docs/xshell-v0.7-插件会话.md`。要点：
//!
//! - 密钥对**每次壳启动重新生成**，只存内存（`ed25519-dalek`，与插件包签名同一套实现）；
//!   私钥不落盘、不进日志/审计，壳退出即销毁，所以「轮换 = 重启壳」。
//! - 公钥以 `XSHELL_SVC_PUBKEY`（base64url，无 padding）交给声明了 `auth:"shell"` 的子进程；
//!   另一种写法 `XSHELL_SVC_ID` 告诉插件自己的 service id（验票据里的 `svc`）。
//! - 票据是 `v1.<b64url(payload)>.<b64url(sig)>`，签名对象带域分隔，避免与插件包签名串用；
//!   TTL 60 秒，壳对每个转发请求现签。
//!
//! 这不是「数据保密」方案：同一 Windows 用户下的进程仍可直读插件数据目录。它要挡的是
//! 「本机随便一个程序通过 loopback HTTP 接口操作插件」。

use std::time::{SystemTime, UNIX_EPOCH};

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use ed25519_dalek::{Signer as _, SigningKey};

/// 壳注入的请求头（只给声明了 `auth:"shell"` 的服务）。
pub const HEADER: &str = "X-Shell-Session";
/// 公钥环境变量（base64url，无 padding，32 字节）。
pub const ENV_PUBKEY: &str = "XSHELL_SVC_PUBKEY";
/// service id 环境变量：插件校验票据里的 `svc` 用。
pub const ENV_SVC_ID: &str = "XSHELL_SVC_ID";
/// 票据版本前缀。
pub const TICKET_VERSION: &str = "v1";
/// 票据有效期（秒）。
pub const TICKET_TTL_SECS: u64 = 60;

/// 签名域分隔：与插件包签名（`sign.rs`）不共用任何可签字节。
const DOMAIN: &[u8] = b"XSHELL-SVC-SESSION\x00v1.";

/// 壳进程内的临时签名器（每个壳实例一把）。
pub struct Signer {
    sk: SigningKey,
}

impl Signer {
    /// 取系统随机数生成密钥对；随机源不可用 → 返回错误（调用方降级为「不注入票据」）。
    pub fn try_new() -> Result<Self, String> {
        let mut seed = [0u8; 32];
        getrandom::fill(&mut seed).map_err(|e| format!("取随机数失败：{e}"))?;
        Ok(Self {
            sk: SigningKey::from_bytes(&seed),
        })
    }

    /// 测试用：固定 seed（生产路径只有 `try_new`）。
    #[cfg(test)]
    fn from_seed(seed: [u8; 32]) -> Self {
        Self {
            sk: SigningKey::from_bytes(&seed),
        }
    }

    /// base64url(无 padding) 的 32 字节公钥——即 `XSHELL_SVC_PUBKEY` 的值。
    pub fn public_b64(&self) -> String {
        URL_SAFE_NO_PAD.encode(self.sk.verifying_key().to_bytes())
    }

    /// 签一张票据（`iat`/`exp` 取当前时间，`nonce` 每次随机）。
    pub fn ticket(&self, app: &str, svc: &str, origin: &str) -> Result<String, String> {
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_err(|e| format!("系统时间异常：{e}"))?
            .as_secs();
        let mut nonce = [0u8; 8];
        getrandom::fill(&mut nonce).map_err(|e| format!("取随机数失败：{e}"))?;
        self.ticket_at(app, svc, origin, now, nonce)
    }

    /// 固定时间戳 / nonce 的版本：单测与跨语言测试向量都走它（生产由 `ticket` 调）。
    pub fn ticket_at(
        &self,
        app: &str,
        svc: &str,
        origin: &str,
        now: u64,
        nonce: [u8; 8],
    ) -> Result<String, String> {
        let payload = serde_json::json!({
            "v": 1,
            "app": app,
            "svc": svc,
            "origin": origin,
            "iat": now,
            "exp": now + TICKET_TTL_SECS,
            "nonce": hex(&nonce),
        })
        .to_string();
        let payload_b64 = URL_SAFE_NO_PAD.encode(payload.as_bytes());
        let sig = self.sk.sign(&signing_input(&payload_b64));
        Ok(format!(
            "{TICKET_VERSION}.{payload_b64}.{}",
            URL_SAFE_NO_PAD.encode(sig.to_bytes())
        ))
    }
}

/// 签名对象：`DOMAIN ++ base64url(payload)` 的 UTF-8 字节。
fn signing_input(payload_b64: &str) -> Vec<u8> {
    let mut out = Vec::with_capacity(DOMAIN.len() + payload_b64.len());
    out.extend_from_slice(DOMAIN);
    out.extend_from_slice(payload_b64.as_bytes());
    out
}

fn hex(bytes: &[u8]) -> String {
    use std::fmt::Write as _;
    let mut s = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        let _ = write!(s, "{b:02x}");
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;
    use ed25519_dalek::{Signature, Verifier as _, VerifyingKey};

    fn verifying_key(signer: &Signer) -> VerifyingKey {
        signer.sk.verifying_key()
    }

    fn split(ticket: &str) -> (String, String) {
        let mut it = ticket.split('.');
        assert_eq!(it.next(), Some(TICKET_VERSION), "版本前缀");
        let payload = it.next().expect("payload").to_string();
        let sig = it.next().expect("sig").to_string();
        assert!(it.next().is_none(), "票据只应有 3 段");
        (payload, sig)
    }

    #[test]
    fn roundtrip_signature_and_fields() {
        let s = Signer::from_seed([7u8; 32]);
        let t = s
            .ticket_at(
                "app-1",
                "xdrive",
                "https://a.example",
                1_700_000_000,
                [0xAB; 8],
            )
            .unwrap();
        let (payload_b64, sig_b64) = split(&t);
        let sig_raw = URL_SAFE_NO_PAD.decode(&sig_b64).unwrap();
        let sig = Signature::from_slice(&sig_raw).unwrap();
        verifying_key(&s)
            .verify(&signing_input(&payload_b64), &sig)
            .expect("签名应能验证");

        let payload: serde_json::Value =
            serde_json::from_slice(&URL_SAFE_NO_PAD.decode(&payload_b64).unwrap()).unwrap();
        assert_eq!(payload["v"], 1);
        assert_eq!(payload["app"], "app-1");
        assert_eq!(payload["svc"], "xdrive");
        assert_eq!(payload["origin"], "https://a.example");
        assert_eq!(payload["iat"], 1_700_000_000u64);
        assert_eq!(payload["exp"], 1_700_000_060u64);
        assert_eq!(payload["nonce"], "abababababababab");
    }

    #[test]
    fn tampered_payload_fails() {
        let s = Signer::from_seed([7u8; 32]);
        let t = s
            .ticket_at(
                "app-1",
                "xdrive",
                "https://a.example",
                1_700_000_000,
                [1; 8],
            )
            .unwrap();
        let (payload_b64, sig_b64) = split(&t);
        let mut raw = URL_SAFE_NO_PAD.decode(&payload_b64).unwrap();
        let mid = raw.len() / 2;
        raw[mid] ^= 0x01; // 翻一位
        let changed = URL_SAFE_NO_PAD.encode(&raw);
        let sig = Signature::from_slice(&URL_SAFE_NO_PAD.decode(&sig_b64).unwrap()).unwrap();
        assert!(
            verifying_key(&s)
                .verify(&signing_input(&changed), &sig)
                .is_err(),
            "payload 被改动后必须验签失败"
        );
    }

    #[test]
    fn another_key_cannot_forge() {
        let a = Signer::from_seed([7u8; 32]);
        let b = Signer::from_seed([9u8; 32]);
        let t = a
            .ticket_at(
                "app-1",
                "xdrive",
                "https://a.example",
                1_700_000_000,
                [2; 8],
            )
            .unwrap();
        let (payload_b64, sig_b64) = split(&t);
        let sig = Signature::from_slice(&URL_SAFE_NO_PAD.decode(&sig_b64).unwrap()).unwrap();
        assert!(
            verifying_key(&b)
                .verify(&signing_input(&payload_b64), &sig)
                .is_err(),
            "换一把公钥必须验签失败"
        );
    }

    #[test]
    fn public_key_is_32_bytes_base64url() {
        let s = Signer::from_seed([3u8; 32]);
        let raw = URL_SAFE_NO_PAD.decode(s.public_b64()).unwrap();
        assert_eq!(raw.len(), 32);
        assert_eq!(
            s.public_b64(),
            URL_SAFE_NO_PAD.encode(s.sk.verifying_key().to_bytes()),
            "公钥编码必须与子进程侧约定一致"
        );
    }

    /// 跨语言测试向量：Go 侧（云匣插件）必须解出同一串签名。
    /// 固定 seed / 时间戳 / nonce → 结果必须逐字节稳定；两边断言同一条常量。
    #[test]
    fn cross_language_vector() {
        let s = Signer::from_seed([7u8; 32]);
        let ticket = s
            .ticket_at(
                "8579c768d586a18c",
                "xdrive",
                "https://netdisk.xiaochengxu.dev",
                1_796_500_000,
                [0xAA; 8],
            )
            .unwrap();
        assert_eq!(
            s.public_b64(),
            "6kpsY-KcUgq-9VB7Ey7F-ZVHdq6-vnuSQh7qaRRG0iw"
        );
        assert_eq!(
            ticket,
            "v1.eyJhcHAiOiI4NTc5Yzc2OGQ1ODZhMThjIiwiZXhwIjoxNzk2NTAwMDYwLCJpYXQiOjE3OTY1MDAwMDAsIm5vbmNlIjoiYWFhYWFhYWFhYWFhYWFhYSIsIm9yaWdpbiI6Imh0dHBzOi8vbmV0ZGlzay54aWFvY2hlbmd4dS5kZXYiLCJzdmMiOiJ4ZHJpdmUiLCJ2IjoxfQ.imqTd6ZsEhBkiO8b7Y4BMLhXIwInF1tITyEurstS9E2pHvyyJIUA0TUUAgHdUkIIn7BnZuu_K_sbb6V8XpPpCg"
        );
    }
}
