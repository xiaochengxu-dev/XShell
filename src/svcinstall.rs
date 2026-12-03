//! bridge 0.5：按 manifest 声明下载并校验插件 artifact（契约 §3/§4.1）。
//!
//! 只做三件事：流式下载（有上限）、边下边算 sha256、校验后原子改名。
//! 不做解压（本版 artifact 只能是单个 exe），避免 zip 路径穿越。

use std::fs;
use std::io::{Read, Write};
use std::path::Path;
use std::time::Duration;

use sha2::{Digest, Sha256};

use crate::manifest::MAX_ARTIFACT_BYTES;

/// 下载 `url` 到 `dest`，校验 sha256（与可选 size）。
pub fn download(
    url: &str,
    dest: &Path,
    want_sha256: &str,
    want_size: Option<u64>,
) -> Result<(), String> {
    let agent = ureq::Agent::new_with_config(
        ureq::config::Config::builder()
            .timeout_global(Some(Duration::from_secs(180)))
            .user_agent(concat!("XShell/", env!("CARGO_PKG_VERSION")))
            .build(),
    );
    let res = agent
        .get(url)
        .call()
        .map_err(|e| format!("下载失败：{e}"))?;
    if let Some(parent) = dest.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("创建插件目录失败：{e}"))?;
    }
    let tmp = dest.with_extension("part");
    let mut out = fs::File::create(&tmp).map_err(|e| format!("写临时文件失败：{e}"))?;
    let mut reader = res.into_body().into_reader();
    let mut hasher = Sha256::new();
    let mut total: u64 = 0;
    let mut buf = [0u8; 64 * 1024];
    loop {
        let n = reader
            .read(&mut buf)
            .map_err(|e| format!("读取下载流失败：{e}"))?;
        if n == 0 {
            break;
        }
        total += n as u64;
        if total > MAX_ARTIFACT_BYTES {
            let _ = fs::remove_file(&tmp);
            return Err(format!(
                "artifact 超过上限（{} MiB）",
                MAX_ARTIFACT_BYTES / (1024 * 1024)
            ));
        }
        hasher.update(&buf[..n]);
        out.write_all(&buf[..n])
            .map_err(|e| format!("写临时文件失败：{e}"))?;
    }
    let _ = out.flush();
    drop(out);
    if let Some(exp) = want_size
        && total != exp
    {
        let _ = fs::remove_file(&tmp);
        return Err(format!("artifact 大小不符（{total} != {exp}）"));
    }
    let got = hex(&hasher.finalize());
    if !got.eq_ignore_ascii_case(want_sha256) {
        let _ = fs::remove_file(&tmp);
        return Err(format!("artifact sha256 不匹配（{got}）"));
    }
    fs::rename(&tmp, dest).map_err(|e| format!("落盘失败：{e}"))?;
    Ok(())
}

/// 计算本地文件的 sha256（「随包程序」与 manifest 声明比对用）。
pub fn file_sha256(path: &Path) -> Result<String, String> {
    let data = fs::read(path).map_err(|e| format!("读不到程序文件：{e}"))?;
    if data.len() as u64 > MAX_ARTIFACT_BYTES {
        return Err("程序文件超过上限".into());
    }
    let mut h = Sha256::new();
    h.update(&data);
    Ok(hex(h.finalize().as_slice()))
}

fn hex(bytes: &[u8]) -> String {
    let mut s = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        s.push_str(&format!("{b:02x}"));
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;
    use std::thread;

    fn serve_once(body: Vec<u8>) -> (String, thread::JoinHandle<()>) {
        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let port = listener.local_addr().unwrap().port();
        let handle = thread::spawn(move || {
            let (mut s, _) = listener.accept().unwrap();
            let mut buf = [0u8; 1024];
            let _ = s.read(&mut buf);
            let head = format!(
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            );
            let _ = s.write_all(head.as_bytes());
            let _ = s.write_all(&body);
        });
        (format!("http://127.0.0.1:{port}/plugin/xdrive.exe"), handle)
    }

    fn sha256_hex(data: &[u8]) -> String {
        hex(&Sha256::digest(data))
    }

    #[test]
    fn downloads_verifies_and_renames() {
        let body = b"fake-exe-bytes".to_vec();
        let (url, handle) = serve_once(body.clone());
        let dir = std::env::temp_dir().join(format!(
            "xshell-svc-dl-{}",
            std::process::id() as u64
                ^ std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .unwrap()
                    .as_nanos() as u64
        ));
        let dest = dir.join("xdrive.exe");
        download(&url, &dest, &sha256_hex(&body), Some(body.len() as u64)).unwrap();
        assert_eq!(fs::read(&dest).unwrap(), body);
        assert!(!dest.with_extension("part").exists());
        handle.join().unwrap();
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn rejects_sha_mismatch_and_leaves_nothing() {
        let body = b"tampered".to_vec();
        let (url, handle) = serve_once(body.clone());
        let dir = std::env::temp_dir().join(format!("xshell-svc-bad-{}", std::process::id()));
        let dest = dir.join("xdrive.exe");
        let err = download(&url, &dest, &"ab".repeat(32), None).unwrap_err();
        assert!(err.contains("sha256"), "{err}");
        assert!(!dest.exists());
        assert!(!dest.with_extension("part").exists());
        handle.join().unwrap();
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn rejects_size_mismatch() {
        let body = b"short".to_vec();
        let (url, handle) = serve_once(body.clone());
        let dir = std::env::temp_dir().join(format!("xshell-svc-size-{}", std::process::id()));
        let dest = dir.join("xdrive.exe");
        let err =
            download(&url, &dest, &sha256_hex(&body), Some(body.len() as u64 + 1)).unwrap_err();
        assert!(err.contains("大小"), "{err}");
        handle.join().unwrap();
        let _ = fs::remove_dir_all(&dir);
    }
}
