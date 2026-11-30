//! GUI 子系统下的控制台挂接。
//!
//! release 版是 `#![windows_subsystem = "windows"]`：双击运行不会弹黑框，代价是**没有 stdout**。
//! 带参数跑 CLI（`--version` / `--help`）时要把输出接回终端，规则是：
//!
//! - 当前 std 句柄已经可用（被调用方重定向到管道 / 文件）→ 原样保留，别把输出抢到控制台上；
//! - 否则尝试挂到父控制台（`AttachConsole(ATTACH_PARENT_PROCESS)`）并重绑 `CONOUT$` / `CONIN$`；
//! - 连父控制台都没有（双击、计划任务）→ 返回 false，由调用方决定退化成对话框。

use windows_sys::Win32::Foundation::{HANDLE, INVALID_HANDLE_VALUE};
use windows_sys::Win32::System::Console::{
    ATTACH_PARENT_PROCESS, AttachConsole, GetStdHandle, STD_ERROR_HANDLE, STD_INPUT_HANDLE,
    STD_OUTPUT_HANDLE, SetStdHandle,
};

fn usable(handle: HANDLE) -> bool {
    !handle.is_null() && handle != INVALID_HANDLE_VALUE
}

/// 让 stdout 可用；返回 true 表示「可以往 stdout 打印」。
pub fn attach_parent_console() -> bool {
    unsafe {
        if usable(GetStdHandle(STD_OUTPUT_HANDLE)) && usable(GetStdHandle(STD_ERROR_HANDLE)) {
            return true;
        }
        if AttachConsole(ATTACH_PARENT_PROCESS) == 0 {
            return false;
        }
        rebind("CONOUT$", STD_OUTPUT_HANDLE);
        rebind("CONOUT$", STD_ERROR_HANDLE);
        rebind("CONIN$", STD_INPUT_HANDLE);
        usable(GetStdHandle(STD_OUTPUT_HANDLE))
    }
}

/// 把 `CONOUT$` / `CONIN$` 重新绑到 std 句柄上。句柄要继续有效，所以文件不能在这里被关掉。
unsafe fn rebind(device: &str, which: u32) {
    use std::os::windows::io::AsRawHandle;
    if let Ok(file) = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(device)
    {
        unsafe { SetStdHandle(which, file.as_raw_handle() as HANDLE) };
        std::mem::forget(file);
    }
}
