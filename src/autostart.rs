//! 开机自启：只写 `HKCU\Software\Microsoft\Windows\CurrentVersion\Run`（参考 BatteryHub 的同名模块）。
//!
//! 选型：只做「当前用户的一个 Run 值」，不碰 `HKLM`。
//! - 不需要管理员，不弹 UAC，也不会影响同一台机器上的其他用户；
//! - 不建计划任务、不放「启动」文件夹：Run 值在「任务管理器 → 启动」里可见可禁用，
//!   用户自己禁用后我们不会偷偷改回来（值还在，只是被 `StartupApproved\Run` 标记为禁用）；
//! - 值的内容就是一条完整命令行，因此 **exe 换路径后必须重写**——[`sync`] 每次启动都比对一次。
//!
//! 开机拉起时命令行带 [`AUTOSTART_FLAG`]，`main.rs` 据此静默启动（不弹首启目录框、
//! 已有实例在跑就直接退出），避免登录瞬间堆一屏对话框。

use std::path::Path;

use windows_sys::Win32::Foundation::{ERROR_FILE_NOT_FOUND, ERROR_SUCCESS};
use windows_sys::Win32::System::Registry::{
    HKEY, HKEY_CURRENT_USER, KEY_QUERY_VALUE, KEY_SET_VALUE, REG_SAM_FLAGS, REG_SZ, RegCloseKey,
    RegCreateKeyW, RegDeleteValueW, RegOpenKeyExW, RegQueryValueExW, RegSetValueExW,
};

/// 自启项所在的键：当前用户、每次登录时执行。
const RUN_KEY: &str = "Software\\Microsoft\\Windows\\CurrentVersion\\Run";

/// 自启项名称：任务管理器「启动」页里显示的就是它。
const VALUE_NAME: &str = "XShell";

/// 自启命令行附加的开关：开机拉起时静默启动。
pub const AUTOSTART_FLAG: &str = "--autostart";

/// 自启命令行：`"<exe>" --autostart`。
///
/// 路径一律加引号——`C:\Program Files\...` 含空格，不加会被拆成多个参数。
pub fn command_line(exe: &Path) -> String {
    format!("\"{}\" {AUTOSTART_FLAG}", exe.display())
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

/// 打开 Run 键。`create` 时若键被组策略 / 清理工具删掉则顺手建回来。
fn open_run_key(access: REG_SAM_FLAGS, create: bool) -> Option<HKEY> {
    let sub = wide(RUN_KEY);
    let mut key: HKEY = std::ptr::null_mut();
    let rc = unsafe { RegOpenKeyExW(HKEY_CURRENT_USER, sub.as_ptr(), 0, access, &mut key) };
    if rc == ERROR_SUCCESS {
        return Some(key);
    }
    if create && rc == ERROR_FILE_NOT_FOUND {
        let rc = unsafe { RegCreateKeyW(HKEY_CURRENT_USER, sub.as_ptr(), &mut key) };
        if rc == ERROR_SUCCESS {
            return Some(key);
        }
    }
    None
}

/// 读取指定值（`None` = 不存在 / 空串 / 不是 `REG_SZ`）。
///
/// 两趟调用：先问长度再取数据，避免「缓冲区猜小了」。
fn read_named(value: &str) -> Option<String> {
    let key = open_run_key(KEY_QUERY_VALUE, false)?;
    let name = wide(value);
    let mut out = None;
    unsafe {
        let mut kind = 0u32;
        let mut len = 0u32;
        let rc = RegQueryValueExW(
            key,
            name.as_ptr(),
            std::ptr::null(),
            &mut kind,
            std::ptr::null_mut(),
            &mut len,
        );
        // len 含结尾 NUL；`REG_SZ` 之外的类型（如 `REG_EXPAND_SZ`）不认。
        if rc == ERROR_SUCCESS && kind == REG_SZ && len >= 2 {
            let mut buf = vec![0u8; len as usize];
            let mut got = len;
            let rc = RegQueryValueExW(
                key,
                name.as_ptr(),
                std::ptr::null(),
                &mut kind,
                buf.as_mut_ptr(),
                &mut got,
            );
            if rc == ERROR_SUCCESS {
                buf.truncate(got as usize);
                let units: Vec<u16> = buf
                    .chunks_exact(2)
                    .map(|c| u16::from_le_bytes([c[0], c[1]]))
                    .collect();
                let s = String::from_utf16_lossy(&units);
                // 有的安装程序会写多个结尾 NUL，一并去掉。
                let s = s.trim_end_matches('\0');
                if !s.trim().is_empty() {
                    out = Some(s.to_string());
                }
            }
        }
        RegCloseKey(key);
    }
    out
}

/// 写入 `REG_SZ` 值（不存在则新建）。值数据是 UTF-16LE + 结尾 NUL。
fn write_named(value: &str, data: &str) -> bool {
    let Some(key) = open_run_key(KEY_SET_VALUE, true) else {
        return false;
    };
    let name = wide(value);
    let text = wide(data);
    let bytes = unsafe {
        std::slice::from_raw_parts(
            text.as_ptr().cast::<u8>(),
            text.len() * std::mem::size_of::<u16>(),
        )
    };
    let rc = unsafe {
        RegSetValueExW(
            key,
            name.as_ptr(),
            0,
            REG_SZ,
            bytes.as_ptr(),
            bytes.len() as u32,
        )
    };
    unsafe { RegCloseKey(key) };
    rc == ERROR_SUCCESS
}

/// 删除值（值本来就不存在也算成功，保证幂等）。
fn delete_named(value: &str) -> bool {
    let Some(key) = open_run_key(KEY_SET_VALUE, false) else {
        // 连键都没有 → 肯定没有值，视为已删除。
        return true;
    };
    let name = wide(value);
    let rc = unsafe { RegDeleteValueW(key, name.as_ptr()) };
    unsafe { RegCloseKey(key) };
    rc == ERROR_SUCCESS || rc == ERROR_FILE_NOT_FOUND
}

/// 读取当前自启命令行（`None` = 未开启）。
pub fn current() -> Option<String> {
    read_named(VALUE_NAME)
}

/// 自启项是否存在。注意：存在不代表可执行文件还在原位置，[`sync`] 会修正路径。
pub fn is_enabled() -> bool {
    current().is_some()
}

/// 写入自启项。命令行 = `"<exe>" --autostart`。
pub fn enable(exe: &Path) -> bool {
    write_named(VALUE_NAME, &command_line(exe))
}

/// 删除自启项（幂等）。
pub fn disable() -> bool {
    delete_named(VALUE_NAME)
}

/// 把注册表同步到期望状态，返回**同步后是否真的等于期望**（写失败时返回 `false`）。
///
/// 开启状态下会比对完整命令行：exe 被移动 / 升级到别的目录后，登录时会指向不存在的文件，
/// 这里发现路径不同就重写成当前 exe。
pub fn sync(exe: &Path, wanted: bool) -> bool {
    if wanted {
        let want = command_line(exe);
        if current().as_deref() != Some(want.as_str()) {
            enable(exe);
        }
    } else if is_enabled() {
        disable();
    }
    is_enabled() == wanted
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 自测用的独立值名：不碰真实的自启项，结束时由 [`Cleanup`] 删掉（panic 也删）。
    const TEST_VALUE: &str = "XShell_selftest_autostart";

    struct Cleanup;

    impl Drop for Cleanup {
        fn drop(&mut self) {
            let _ = delete_named(TEST_VALUE);
        }
    }

    #[test]
    fn command_line_quotes_exe_and_marks_autostart() {
        assert_eq!(
            command_line(Path::new(r"C:\Program Files\XShell\xshell.exe")),
            r#""C:\Program Files\XShell\xshell.exe" --autostart"#
        );
        // 没有空格的路径同样加引号：登录时由 Shell 解析，保持一种格式最省心。
        assert_eq!(
            command_line(Path::new(r"D:\tools\xshell.exe")),
            r#""D:\tools\xshell.exe" --autostart"#
        );
    }

    #[test]
    fn enabled_is_current() {
        assert_eq!(is_enabled(), current().is_some());
    }

    /// 真实读写 HKCU：只用独立值名，绝不覆盖用户已开启的 `XShell` 项。
    #[test]
    fn run_value_roundtrip() {
        let _guard = Cleanup;
        let _ = delete_named(TEST_VALUE);
        assert!(read_named(TEST_VALUE).is_none());

        let data = r#""C:\tmp\x shell.exe" --autostart"#;
        assert!(write_named(TEST_VALUE, data));
        assert_eq!(read_named(TEST_VALUE).as_deref(), Some(data));

        // 覆盖写：同一次打开键不能残留上一次的内容。
        let data2 = r#""D:\other\xshell.exe" --autostart"#;
        assert!(write_named(TEST_VALUE, data2));
        assert_eq!(read_named(TEST_VALUE).as_deref(), Some(data2));

        assert!(delete_named(TEST_VALUE));
        assert!(read_named(TEST_VALUE).is_none());
        // 幂等：删第二次仍然算成功。
        assert!(delete_named(TEST_VALUE));
    }
}
