//! Windows 凭据管理器读取（通用凭据 / `CRED_TYPE_GENERIC`）。
//!
//! 只**读**，不写、不删、不打印。值只在内存里活一次（启动插件时拿去做环境量注入）。
//! 不依赖第三方 crate：直接 `#[link(advapi32)]` 声明两个函数。

use std::ffi::c_void;

#[cfg(windows)]
mod imp {
    use super::c_void;
    use std::ptr::null_mut;

    const CRED_TYPE_GENERIC: u32 = 1;

    #[repr(C)]
    struct Filetime {
        low: u32,
        high: u32,
    }

    /// Win32 `CREDENTIALW`（字段顺序必须与系统一致）。
    #[repr(C)]
    struct CredentialW {
        flags: u32,
        typ: u32,
        target_name: *mut u16,
        comment: *mut u16,
        last_written: Filetime,
        credential_blob_size: u32,
        credential_blob: *mut u8,
        persist: u32,
        attribute_count: u32,
        attributes: *mut c_void,
        target_alias: *mut u16,
        user_name: *mut u16,
    }

    #[link(name = "advapi32")]
    unsafe extern "system" {
        fn CredReadW(target: *const u16, typ: u32, flags: u32, cred: *mut *mut CredentialW) -> i32;
        fn CredFree(buffer: *mut c_void);
    }

    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    unsafe fn wide_to_string(p: *const u16) -> String {
        if p.is_null() {
            return String::new();
        }
        let mut len = 0usize;
        while unsafe { *p.add(len) } != 0 {
            len += 1;
            if len > 4096 {
                break; // 防御：不该出现的畸形数据
            }
        }
        String::from_utf16_lossy(unsafe { std::slice::from_raw_parts(p, len) })
    }

    pub fn read_generic(target: &str) -> Result<(String, String), String> {
        let target = target.trim();
        if target.is_empty() {
            return Err("凭据目标名为空".to_string());
        }
        let target_w = wide(target);
        let mut ptr: *mut CredentialW = null_mut();
        let ok = unsafe { CredReadW(target_w.as_ptr(), CRED_TYPE_GENERIC, 0, &mut ptr) };
        if ok == 0 || ptr.is_null() {
            let err = std::io::Error::last_os_error();
            return Err(format!("读取系统凭据 {target:?} 失败：{err}"));
        }
        let cred = unsafe { &*ptr };
        let user = unsafe { wide_to_string(cred.user_name) };
        let blob = if cred.credential_blob.is_null() || cred.credential_blob_size == 0 {
            &[][..]
        } else {
            unsafe {
                std::slice::from_raw_parts(cred.credential_blob, cred.credential_blob_size as usize)
            }
        };
        let pass = decode_blob(blob);
        unsafe { CredFree(ptr as *mut c_void) };
        Ok((user, pass))
    }

    /// 凭据体可能是裸 UTF-8，也可能是 UTF-16LE（PowerShell SecureString 路线）。
    /// 判据：偶数长度且过半的奇数位是 0 → UTF-16LE。（2026-12-06 实测：COS 的
    /// SecretId/SecretKey 是裸 UTF-8，误按 UTF-16 解会变成乱码却不报错。）
    pub fn decode_blob(b: &[u8]) -> String {
        if b.is_empty() {
            return String::new();
        }
        let utf16 = looks_like_utf16le(b);
        let out = if utf16 {
            let units: Vec<u16> = b
                .chunks_exact(2)
                .map(|c| u16::from(c[0]) | (u16::from(c[1]) << 8))
                .collect();
            String::from_utf16_lossy(&units)
        } else {
            String::from_utf8_lossy(b).into_owned()
        };
        out.trim_end_matches('\0').to_string()
    }

    fn looks_like_utf16le(b: &[u8]) -> bool {
        if b.len() < 2 || b.len() % 2 != 0 {
            return false;
        }
        let zeros = b.iter().skip(1).step_by(2).filter(|&&c| c == 0).count();
        zeros * 2 >= b.len() / 2
    }
}

#[cfg(windows)]
pub use imp::read_generic;

#[cfg(not(windows))]
pub fn read_generic(_target: &str) -> Result<(String, String), String> {
    Err("系统凭据读取只在 Windows 上可用".to_string())
}

#[cfg(test)]
mod tests {
    #[cfg(windows)]
    use super::imp::decode_blob;

    #[test]
    #[cfg(windows)]
    fn decode_blob_handles_raw_utf8_and_utf16le() {
        let raw = b"AKIDxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx";
        assert_eq!(decode_blob(raw), "AKIDxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx");
        let mut utf16 = Vec::new();
        for u in "AKIDabc".encode_utf16() {
            utf16.extend_from_slice(&u.to_le_bytes());
        }
        assert_eq!(decode_blob(&utf16), "AKIDabc");
        assert_eq!(decode_blob(b""), "");
    }

    #[test]
    fn missing_target_is_an_error_not_a_panic() {
        // 不存在的目标名必须返回 Err（不 panic、不阻塞）。
        let target = format!("xshell-test-missing-{}", std::process::id());
        assert!(super::read_generic(&target).is_err());
    }
}
