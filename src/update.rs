//! XShell 自更新（方案 B：检查 → 下载校验 → **用户确认**后重启升级）。
//!
//! 约定（见 `docs/xshell-自更新设计.md`）：
//! - 清单固定域名 `xshell.xiaochengxu.dev/latest.json`，不做可配置更新源
//!   （`XSHELL_UPDATE_MANIFEST` 只给测试/开发用）；
//! - 下载只认清单里的 `versionedUrl`（不可变文件），并校验 sha256 + size；
//! - 版本必须**严格更新**：拒绝降级、拒绝同版本重装；
//! - 不做静默替换：下载完必须用户点一次「立即重启升级」；
//! - 替换用「先改名 .old、再拷贝自身、再拉起」：Windows 允许给运行中的 exe 改名，
//!   所以不需要等待旧进程退出，失败也能靠 `.old` 回滚。

use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::Deserialize;
use sha2::{Digest, Sha256};

use crate::manifest::version_ge;

/// 清单域名（写死；清单里的下载地址必须与它同源）。
pub const MANIFEST_HOST: &str = "xshell.xiaochengxu.dev";
/// 默认清单地址。
pub const MANIFEST_URL: &str = "https://xshell.xiaochengxu.dev/latest.json";
const MAX_EXE_BYTES: u64 = 64 * 1024 * 1024;
const HTTP_TIMEOUT: Duration = Duration::from_secs(30);

#[derive(Debug, Clone, Deserialize)]
pub struct Manifest {
    pub version: String,
    #[serde(default)]
    pub tag: Option<String>,
    #[serde(default)]
    pub sha256: String,
    #[serde(default)]
    pub size: Option<u64>,
    /// 给人点的下载页（会 302 到当前版本），更新器不用它。
    #[serde(default, rename = "url")]
    pub url: String,
    /// 不可变文件：更新器只下这个。
    #[serde(default, rename = "versionedUrl")]
    pub versioned_url: String,
    #[serde(default)]
    pub notes: Option<String>,
    #[serde(default, rename = "notesUrl")]
    pub notes_url: Option<String>,
    #[serde(default, rename = "releasedAt")]
    pub released_at: Option<String>,
}

/// 清单地址：测试/开发可用 `XSHELL_UPDATE_MANIFEST` 覆盖。
pub fn manifest_url() -> String {
    std::env::var("XSHELL_UPDATE_MANIFEST").unwrap_or_else(|_| MANIFEST_URL.to_string())
}

fn host_of(url: &str) -> Option<String> {
    url::Url::parse(url).ok().and_then(|u| {
        if u.scheme() == "https" {
            u.host_str().map(|h| h.to_ascii_lowercase())
        } else {
            None
        }
    })
}

/// 校验清单：是否是新版本、哈希/大小是否合法、下载地址是否与清单同源。
/// 返回 `Ok(None)` = 已是最新（或同版本）。
pub fn validate(m: &Manifest, current: &str) -> Result<Option<Manifest>, String> {
    if m.version.trim().is_empty() {
        return Err("清单缺 version".into());
    }
    if !version_ge(m.version.trim(), current) || m.version.trim() == current {
        // 比当前旧 / 相同：都不更新
        return Ok(None);
    }
    let sha = m.sha256.trim().to_ascii_lowercase();
    if sha.len() != 64 || !sha.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err("清单的 sha256 不是 64 位 hex".into());
    }
    if let Some(size) = m.size {
        if size == 0 || size > MAX_EXE_BYTES {
            return Err(format!("清单 size 越界：{size}"));
        }
    }
    if m.versioned_url.trim().is_empty() {
        return Err("清单缺 versionedUrl".into());
    }
    let want = host_of(&manifest_url()).ok_or("清单地址不是 https")?;
    let got = host_of(&m.versioned_url).ok_or("versionedUrl 必须是 https")?;
    if got != want {
        return Err(format!("versionedUrl 与清单不同源：{got} != {want}"));
    }
    Ok(Some(m.clone()))
}

/// 拉清单并校验。
pub fn check(current: &str) -> Result<Option<Manifest>, String> {
    let url = manifest_url();
    let agent = ureq::Agent::new_with_config(
        ureq::config::Config::builder()
            .timeout_global(Some(HTTP_TIMEOUT))
            .user_agent(concat!("XShell/", env!("CARGO_PKG_VERSION")))
            .build(),
    );
    let res = agent
        .get(&url)
        .call()
        .map_err(|e| format!("拉取更新清单失败：{e}"))?;
    let mut body = String::new();
    res.into_body()
        .into_reader()
        .take(256 * 1024)
        .read_to_string(&mut body)
        .map_err(|e| format!("读更新清单失败：{e}"))?;
    let m: Manifest =
        serde_json::from_str(&body).map_err(|e| format!("更新清单不是合法 JSON：{e}"))?;
    validate(&m, current)
}

pub fn update_dir() -> PathBuf {
    let base = std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("USERPROFILE").map(|p| PathBuf::from(p).join("AppData/Local")))
        .unwrap_or_else(std::env::temp_dir);
    base.join("XShell").join("update")
}

fn sha256_hex(bytes: &[u8]) -> String {
    let mut h = Sha256::new();
    h.update(bytes);
    let mut s = String::with_capacity(64);
    for b in h.finalize() {
        use std::fmt::Write as _;
        let _ = write!(s, "{b:02x}");
    }
    s
}

/// 下载 `versionedUrl` → 校验 size + sha256 → 落成 `<update_dir>/xshell-<version>.exe.new`。
pub fn download(m: &Manifest) -> Result<PathBuf, String> {
    let dir = update_dir();
    fs::create_dir_all(&dir).map_err(|e| format!("建更新目录失败：{e}"))?;
    let dest = dir.join(format!("xshell-{}.exe.new", m.version.trim()));
    let agent = ureq::Agent::new_with_config(
        ureq::config::Config::builder()
            .timeout_global(Some(Duration::from_secs(300)))
            .user_agent(concat!("XShell/", env!("CARGO_PKG_VERSION")))
            .build(),
    );
    let res = agent
        .get(m.versioned_url.trim())
        .call()
        .map_err(|e| format!("下载失败：{e}"))?;
    let mut reader = res.into_body().into_reader();
    let mut buf = Vec::new();
    reader
        .read_to_end(&mut buf)
        .map_err(|e| format!("读下载内容失败：{e}"))?;
    if buf.len() as u64 > MAX_EXE_BYTES {
        return Err("更新包超过上限".into());
    }
    if let Some(size) = m.size {
        if buf.len() as u64 != size {
            return Err(format!("大小不符（期望 {size}，实际 {}）", buf.len()));
        }
    }
    let got = sha256_hex(&buf);
    if !got.eq_ignore_ascii_case(m.sha256.trim()) {
        return Err(format!(
            "sha256 不符（期望 {}，实际 {got}）",
            m.sha256.trim()
        ));
    }
    let tmp = dest.with_extension("part");
    fs::write(&tmp, &buf).map_err(|e| format!("写临时文件失败：{e}"))?;
    fs::rename(&tmp, &dest).map_err(|e| format!("落盘失败：{e}"))?;
    Ok(dest)
}

/// 启动 updater：把自己（新版本）拷到临时目录，用 `--apply-update --target <exe>` 拉起来。
/// 返回后调用方应尽快退出，让 updater 完成替换。
pub fn spawn_apply(new_exe: &Path) -> Result<(), String> {
    let target = std::env::current_exe().map_err(|e| format!("取当前 exe 失败：{e}"))?;
    let tmp = std::env::temp_dir().join(format!(
        "xshell-updater-{}-{}.exe",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis())
            .unwrap_or(0)
    ));
    fs::copy(new_exe, &tmp).map_err(|e| format!("准备 updater 失败：{e}"))?;
    std::process::Command::new(&tmp)
        .arg("--apply-update")
        .arg("--target")
        .arg(&target)
        .spawn()
        .map_err(|e| format!("拉起 updater 失败：{e}"))?;
    Ok(())
}

/// updater 侧：`xshell-updater --apply-update --target <安装目录>\xshell.exe`
///
/// 顺序很关键：**先给旧 exe 改名**（Windows 允许给运行中的文件改名），再把自己拷成新 exe，
/// 最后拉起新 exe。旧进程随后自然退出；`.old` 在下一次启动时清理。
pub fn run_apply_update(target: &Path) -> Result<String, String> {
    let self_exe = std::env::current_exe().map_err(|e| format!("取自身路径失败：{e}"))?;
    let old = target.with_extension("old");
    if target.exists() {
        let _ = fs::remove_file(&old);
        let mut last = String::new();
        let mut ok = false;
        for _ in 0..20 {
            match fs::rename(target, &old) {
                Ok(()) => {
                    ok = true;
                    break;
                }
                Err(e) => {
                    last = e.to_string();
                    std::thread::sleep(Duration::from_millis(150));
                }
            }
        }
        if !ok {
            return Err(format!("旧版本改名失败：{last}"));
        }
    }
    // 从临时目录拷贝（不能直接从新 exe 运行位置拷到自身）
    if let Err(e) = fs::copy(&self_exe, target) {
        // 尽力回滚
        let _ = fs::rename(&old, target);
        return Err(format!("写入新版本失败：{e}"));
    }
    std::process::Command::new(target)
        .spawn()
        .map_err(|e| format!("拉起新版本失败：{e}"))?;
    Ok(format!("已升级：{}", target.display()))
}

/// 启动时自愈：清掉上次遗留的 `.old`；如果目标缺失但 `.old` 在，回滚。
pub fn recover() {
    let Ok(target) = std::env::current_exe() else {
        return;
    };
    recover_at(&target);
}

fn recover_at(target: &Path) {
    // 正在从 `.old` 运行（上次替换失败，用户手动点了旧文件）：把自己改回正式名字。
    if target.extension().and_then(|s| s.to_str()) == Some("old") {
        let real = target.with_extension("exe");
        if !real.exists() {
            let _ = fs::rename(target, &real);
        }
        return;
    }
    let old = target.with_extension("old");
    if target.exists() {
        let _ = fs::remove_file(&old);
    } else if old.exists() {
        let _ = fs::rename(&old, target);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn m(version: &str, sha: &str, size: Option<u64>, url: &str) -> Manifest {
        Manifest {
            version: version.into(),
            tag: None,
            sha256: sha.into(),
            size,
            url: String::new(),
            versioned_url: url.into(),
            notes: None,
            notes_url: None,
            released_at: None,
        }
    }

    const SHA: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";

    #[test]
    fn newer_version_is_accepted() {
        let got = validate(
            &m(
                "0.6.0",
                SHA,
                Some(4_000_000),
                "https://xshell.xiaochengxu.dev/dl/x.exe",
            ),
            "0.5.1",
        )
        .unwrap();
        assert!(got.is_some());
    }

    #[test]
    fn same_or_older_version_is_ignored() {
        for v in ["0.5.1", "0.5.0", "0.4.9"] {
            let got = validate(
                &m(v, SHA, None, "https://xshell.xiaochengxu.dev/dl/x.exe"),
                "0.5.1",
            )
            .unwrap();
            assert!(got.is_none(), "{v} 不应被当作更新");
        }
    }

    #[test]
    fn bad_sha_or_size_is_rejected() {
        assert!(
            validate(
                &m("0.6.0", "abc", None, "https://xshell.xiaochengxu.dev/x.exe"),
                "0.5.1"
            )
            .is_err()
        );
        assert!(
            validate(
                &m(
                    "0.6.0",
                    SHA,
                    Some(0),
                    "https://xshell.xiaochengxu.dev/x.exe"
                ),
                "0.5.1"
            )
            .is_err()
        );
        assert!(
            validate(
                &m(
                    "0.6.0",
                    SHA,
                    Some(MAX_EXE_BYTES + 1),
                    "https://xshell.xiaochengxu.dev/x.exe"
                ),
                "0.5.1"
            )
            .is_err()
        );
    }

    #[test]
    fn cross_origin_versioned_url_is_rejected() {
        assert!(
            validate(
                &m("0.6.0", SHA, None, "https://evil.example/x.exe"),
                "0.5.1"
            )
            .is_err()
        );
        // 非 https 也不行
        assert!(
            validate(
                &m("0.6.0", SHA, None, "http://xshell.xiaochengxu.dev/x.exe"),
                "0.5.1"
            )
            .is_err()
        );
    }

    #[test]
    fn recover_rolls_back_and_cleans() {
        let dir = std::env::temp_dir().join(format!("xshell-update-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let target = dir.join("xshell.exe");
        let old = dir.join("xshell.old");

        // 目标在、.old 也在：清掉 .old
        fs::write(&target, b"new").unwrap();
        fs::write(&old, b"old").unwrap();
        recover_at(&target);
        assert!(target.exists());
        assert!(!old.exists());

        // 目标缺失但 .old 在：回滚
        fs::remove_file(&target).unwrap();
        fs::write(&old, b"old").unwrap();
        recover_at(&target);
        assert!(target.exists());
        assert!(!old.exists());

        // 正在从 .old 跑：把自己改回正式名字
        fs::remove_file(&target).unwrap();
        fs::write(&old, b"old").unwrap();
        recover_at(&old);
        assert!(target.exists(), "从 .old 启动后应改回 xshell.exe");
        assert!(!old.exists());
        let _ = fs::remove_dir_all(&dir);
    }
}
