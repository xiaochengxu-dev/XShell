//! 深链协议 `xshell://`：注册表登记、URI 解析与参数校验。
//!
//! ## 为什么是 HKCU
//!
//! 只写 `HKCU\Software\Classes\xshell`：不需要管理员、不弹 UAC、不影响其他用户。
//! 代价是「只对当前用户生效」——这正是我们要的（壳本来就是当前用户的托盘程序）。
//!
//! ## 为什么每次启动都要写一遍
//!
//! exe 换目录后旧命令行就指向不存在的路径（和开机自启 `autostart::sync` 同一个坑）。
//! 启动时幂等重写一次，用户挪了目录也能自愈。
//!
//! ## 不劫持别人的协议
//!
//! 写之前先看 `shell\open\command`：如果它已经指向**别的程序**，就跳过并返回
//! [`Outcome::Skipped`]。宁可深链用不了，也不能把人家的 `xshell://` 抢过来。
//!
//! ## 只做「预填」，不做安装
//!
//! 协议入口把 URL 交给面板的安装页预填，权限审批一步都不能省——深链**不是**授权通道。

use std::path::Path;

use url::Url;
use windows_sys::Win32::Foundation::{ERROR_FILE_NOT_FOUND, ERROR_SUCCESS};
use windows_sys::Win32::System::Registry::{
    HKEY, HKEY_CURRENT_USER, KEY_QUERY_VALUE, REG_SAM_FLAGS, REG_SZ, RegCloseKey, RegCreateKeyW,
    RegDeleteTreeW, RegOpenKeyExW, RegQueryValueExW, RegSetValueExW,
};

/// 协议名（`xshell://install?...` 的 `xshell`）。
pub const SCHEME: &str = "xshell";

/// 协议登记位置（相对 `HKEY_CURRENT_USER`）。
pub const KEY_PATH: &str = "Software\\Classes\\xshell";

/// 键的默认值：资源管理器「打开方式」里显示的名字。
const PROTOCOL_LABEL: &str = "URL:XShell 安装链接";

/// 协议的 host：只认 `xshell://install`。
const ACTION_INSTALL: &str = "install";

/// 命令行里携带 URL 的参数名。
pub const URL_FLAG: &str = "--url";

/// URL 长度上限：正常安装地址远小于这个数；超长一律当恶意输入拒绝。
pub const MAX_URL_LEN: usize = 2048;

/// 注册结果。
#[derive(Debug, PartialEq, Eq)]
pub enum Outcome {
    /// 本次写入（首次注册 / exe 路径变了 / 键被清理了）。
    Written,
    /// 已经是正确的值，没有动注册表。
    Unchanged,
    /// 协议被别的程序占着，**没有**覆盖。
    Skipped(String),
    /// 写注册表失败（策略锁定 / 权限不足）。
    Failed(String),
}

/// 协议注册的命令行：`"<exe 绝对路径>" --url "%1"`。
///
/// 路径与 `%1` 都加引号：前者可能是 `C:\Program Files\...`，后者是浏览器给的任意 URL。
pub fn command_line(exe: &Path) -> String {
    format!("\"{}\" {URL_FLAG} \"%1\"", exe.display())
}

/// 把 `xshell://install?url=...`（或直接的 https 地址）解析成「要安装的 manifest URL」。
///
/// 两个入口共用：协议命令行 `--url <uri>` 和脚本直接给的 `--url <https://...>`。
pub fn parse_arg(raw: &str) -> Result<String, String> {
    let s = raw.trim();
    if s.is_empty() {
        return Err("安装链接为空".into());
    }
    if s.len() > MAX_URL_LEN {
        return Err(format!("安装链接过长（>{MAX_URL_LEN} 字符）"));
    }
    if s.starts_with("xshell://") || s.starts_with("XSHELL://") {
        return parse_install_uri(s);
    }
    validate_https(s)
}

/// 解析 `xshell://install?url=<percent-encoded https URL>`。
pub fn parse_install_uri(raw: &str) -> Result<String, String> {
    let u = Url::parse(raw).map_err(|e| format!("深链格式非法：{e}"))?;
    if !u.scheme().eq_ignore_ascii_case(SCHEME) {
        return Err(format!("只接受 {SCHEME}:// 链接，收到 {}://", u.scheme()));
    }
    match u.host_str() {
        Some(h) if h.eq_ignore_ascii_case(ACTION_INSTALL) => {}
        _ => return Err("只支持 xshell://install?url=".into()),
    }
    let target = u
        .query_pairs()
        .find(|(k, _)| k == "url")
        .map(|(_, v)| v.into_owned())
        .ok_or_else(|| "缺少 url 参数".to_string())?;
    validate_https(&target)
}

/// 安装地址必须是 `https` + 有主机名。
///
/// 不额外限制域名：应用是谁由 manifest 的 origin + 用户在安装页的审批决定，
/// 深链只负责「别把明显不该进来的东西放进来」（`file:` / UNC / 空主机）。
pub fn validate_https(raw: &str) -> Result<String, String> {
    if raw.len() > MAX_URL_LEN {
        return Err(format!("安装地址过长（>{MAX_URL_LEN} 字符）"));
    }
    let u = Url::parse(raw).map_err(|e| format!("安装地址非法：{e}"))?;
    if u.scheme() != "https" {
        return Err(format!("只接受 https 安装地址，收到 {}://", u.scheme()));
    }
    if u.host_str().unwrap_or("").is_empty() {
        return Err("安装地址缺少主机名".into());
    }
    Ok(u.to_string())
}

// -------------------- 注册表 --------------------

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

/// 逐级创建子键，返回最后一级的句柄（中间句柄会关掉）。
///
/// 逐级创建而不是一把 `RegCreateKeyW` 写全路径：不同 Windows 版本对「中间键是否自动创建」
/// 的行为不完全一致，逐级最稳。
fn create_tree(path: &str) -> Option<HKEY> {
    let mut acc = String::new();
    let mut prev: Option<HKEY> = None;
    for seg in path.split('\\') {
        if !acc.is_empty() {
            acc.push('\\');
        }
        acc.push_str(seg);
        let mut key: HKEY = std::ptr::null_mut();
        let rc = unsafe { RegCreateKeyW(HKEY_CURRENT_USER, wide(&acc).as_ptr(), &mut key) };
        if rc != ERROR_SUCCESS {
            if let Some(p) = prev {
                unsafe { RegCloseKey(p) };
            }
            return None;
        }
        if let Some(p) = prev {
            unsafe { RegCloseKey(p) };
        }
        prev = Some(key);
    }
    prev
}

fn open_key(path: &str, access: REG_SAM_FLAGS) -> Option<HKEY> {
    let mut key: HKEY = std::ptr::null_mut();
    let rc = unsafe { RegOpenKeyExW(HKEY_CURRENT_USER, wide(path).as_ptr(), 0, access, &mut key) };
    if rc == ERROR_SUCCESS { Some(key) } else { None }
}

/// 写一个 `REG_SZ` 值。`name` 为 `None` 表示键的默认值。
fn set_sz(key: HKEY, name: Option<&str>, value: &str) -> bool {
    let name_w = name.map(wide);
    let data: Vec<u16> = wide(value);
    let bytes = data.len() * std::mem::size_of::<u16>();
    let rc = unsafe {
        RegSetValueExW(
            key,
            name_w.as_ref().map_or(std::ptr::null(), |v| v.as_ptr()),
            0,
            REG_SZ,
            data.as_ptr() as *const u8,
            bytes as u32,
        )
    };
    rc == ERROR_SUCCESS
}

/// 读一个 `REG_SZ` 值（两趟调用：先问长度再取数据）。
fn get_sz(key: HKEY, name: Option<&str>) -> Option<String> {
    let name_w = name.map(wide);
    unsafe {
        let mut kind = 0u32;
        let mut len = 0u32;
        let rc = RegQueryValueExW(
            key,
            name_w.as_ref().map_or(std::ptr::null(), |v| v.as_ptr()),
            std::ptr::null(),
            &mut kind,
            std::ptr::null_mut(),
            &mut len,
        );
        if rc != ERROR_SUCCESS || kind != REG_SZ || len < 2 {
            return None;
        }
        let mut buf = vec![0u8; len as usize];
        let mut got = len;
        let rc = RegQueryValueExW(
            key,
            name_w.as_ref().map_or(std::ptr::null(), |v| v.as_ptr()),
            std::ptr::null(),
            &mut kind,
            buf.as_mut_ptr(),
            &mut got,
        );
        if rc != ERROR_SUCCESS {
            return None;
        }
        let units: Vec<u16> = buf
            .chunks_exact(2)
            .map(|c| u16::from_le_bytes([c[0], c[1]]))
            .collect();
        let s = String::from_utf16_lossy(&units);
        let s = s.trim_end_matches('\0').to_string();
        if s.is_empty() { None } else { Some(s) }
    }
}

/// 当前登记的命令行（没登记则 `None`）。
fn registered_command_at(path: &str) -> Option<String> {
    let key = open_key(&format!("{path}\\shell\\open\\command"), KEY_QUERY_VALUE)?;
    let out = get_sz(key, None);
    unsafe { RegCloseKey(key) };
    out
}

/// 已登记的协议是不是**我们自己**写的。
///
/// 判据：值为空（没登记）、与本机 exe 完全一致，或含 `--url` 且可执行文件名是 `xshell`
/// （exe 被挪过目录时的旧值）。其余一律视为「别人的协议」，不覆盖。
fn is_ours(current: Option<&str>, ours: &str) -> bool {
    let Some(cur) = current else { return true };
    if cur == ours {
        return true;
    }
    cur.contains(URL_FLAG) && cur.to_ascii_lowercase().contains("xshell")
}

/// 登记（或更新）协议。幂等：值已经对就不碰注册表。
pub fn register(exe: &Path) -> Outcome {
    register_at(KEY_PATH, exe)
}

fn register_at(path: &str, exe: &Path) -> Outcome {
    let want = command_line(exe);
    match registered_command_at(path) {
        Some(cur) if cur == want => return Outcome::Unchanged,
        Some(cur) if !is_ours(Some(&cur), &want) => {
            return Outcome::Skipped(format!("协议已被其他程序占用：{cur}"));
        }
        _ => {}
    }

    let Some(key) = create_tree(path) else {
        return Outcome::Failed("创建协议注册表键失败".into());
    };
    let mut ok = set_sz(key, None, PROTOCOL_LABEL);
    ok &= set_sz(key, Some("URL Protocol"), "");
    unsafe { RegCloseKey(key) };
    if !ok {
        return Outcome::Failed("写入协议说明失败".into());
    }

    let Some(cmd_key) = create_tree(&format!("{path}\\shell\\open\\command")) else {
        return Outcome::Failed("创建 protocol command 键失败".into());
    };
    let ok = set_sz(cmd_key, None, &want);
    unsafe { RegCloseKey(cmd_key) };
    if ok {
        Outcome::Written
    } else {
        Outcome::Failed("写入协议命令行失败".into())
    }
}

/// 撤销登记（整棵键删掉）。返回是否成功。
///
/// 目前没有卸载器（单文件 exe，删掉即卸载），这里给将来的清理流程 / 排障脚本留口。
#[allow(dead_code)]
pub fn unregister() -> bool {
    unregister_at(KEY_PATH)
}

fn unregister_at(path: &str) -> bool {
    let rc = unsafe { RegDeleteTreeW(HKEY_CURRENT_USER, wide(path).as_ptr()) };
    // 键本来就不存在也算成功。
    rc == ERROR_SUCCESS || rc == ERROR_FILE_NOT_FOUND
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_install_link() {
        let uri = format!(
            "xshell://install?url={}",
            url::form_urlencoded::byte_serialize(
                b"https://music-player.xiaochengxu.dev/manifest.webmanifest"
            )
            .collect::<String>()
        );
        assert_eq!(
            parse_install_uri(&uri).unwrap(),
            "https://music-player.xiaochengxu.dev/manifest.webmanifest"
        );
    }

    #[test]
    fn accepts_plain_https_for_scripts() {
        assert_eq!(
            parse_arg("https://example.com/app/manifest.webmanifest").unwrap(),
            "https://example.com/app/manifest.webmanifest"
        );
    }

    #[test]
    fn rejects_http_and_file_and_local() {
        for bad in [
            "xshell://install?url=http%3A%2F%2Fexample.com%2F",
            "xshell://install?url=file%3A%2F%2F%2FC%3A%2Fevil.exe",
            "xshell://install?url=https%3A%2F%2F%2F",
            "xshell://install",
            "xshell://other?url=https%3A%2F%2Fexample.com%2F",
            "http://example.com/",
            "",
        ] {
            assert!(parse_arg(bad).is_err(), "应当拒绝：{bad}");
        }
    }

    #[test]
    fn rejects_overlong_url() {
        let long = format!("https://example.com/{}", "a".repeat(MAX_URL_LEN));
        assert!(parse_arg(&long).is_err());
    }

    #[test]
    fn deep_link_round_trips() {
        // 站点那边按同样的规则拼：`xshell://install?url=<percent-encoded manifest>`。
        let manifest = "https://music-player.xiaochengxu.dev/manifest.webmanifest";
        let link = format!(
            "xshell://install?url={}",
            url::form_urlencoded::byte_serialize(manifest.as_bytes()).collect::<String>()
        );
        assert!(link.starts_with("xshell://install?url="));
        assert_eq!(parse_install_uri(&link).unwrap(), manifest);
    }

    #[test]
    fn command_line_quotes_exe_and_param() {
        let cmd = command_line(Path::new(r"C:\Program Files\XShell\xshell.exe"));
        assert_eq!(cmd, r#""C:\Program Files\XShell\xshell.exe" --url "%1""#);
    }

    #[test]
    fn ours_detection() {
        let ours = r#""C:\a\xshell.exe" --url "%1""#;
        assert!(is_ours(None, ours));
        assert!(is_ours(Some(ours), ours));
        // exe 挪过目录：还是我们的（含 --url 且程序名是 xshell）。
        assert!(is_ours(Some(r#""D:\old\xshell.exe" --url "%1""#), ours));
        // 别的程序占了这个协议：不能覆盖。
        assert!(!is_ours(Some(r#""C:\Other\foo.exe" "%1""#), ours));
        assert!(!is_ours(Some(r#""C:\Other\xshellclient.exe" "%1""#), ours));
    }

    #[test]
    fn registers_and_unregisters_test_key() {
        let key = format!(r"Software\Classes\xshell-test-{}", std::process::id());
        let exe = Path::new(r"C:\tmp\xshell.exe");
        // 先清干净，避免上次测试残留。
        let _ = unregister_at(&key);

        let first = register_at(&key, exe);
        assert_eq!(first, Outcome::Written, "首次注册应写入");
        assert_eq!(
            registered_command_at(&key).as_deref(),
            Some(command_line(exe).as_str())
        );

        let again = register_at(&key, exe);
        assert_eq!(again, Outcome::Unchanged, "值没变不应重写");

        // exe 换目录：属于我们自己的旧值，允许覆盖。
        let moved = Path::new(r"C:\other\xshell.exe");
        assert_eq!(register_at(&key, moved), Outcome::Written);
        assert_eq!(
            registered_command_at(&key).as_deref(),
            Some(command_line(moved).as_str())
        );

        // 别的程序占着：跳过，且不改写。
        unsafe {
            let k = create_tree(&format!(r"{key}\shell\open\command")).unwrap();
            assert!(set_sz(k, None, r#""C:\Other\foo.exe" "%1""#));
            RegCloseKey(k);
        }
        match register_at(&key, exe) {
            Outcome::Skipped(_) => {}
            other => panic!("应跳过别人的协议，实际 {other:?}"),
        }
        assert!(
            !registered_command_at(&key)
                .unwrap()
                .contains("tmp\\xshell.exe")
        );

        assert!(unregister_at(&key));
        assert!(registered_command_at(&key).is_none());
    }
}
