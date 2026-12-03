//! 单实例之间的「外部链接」转交：命名管道。
//!
//! ## 为什么是命名管道
//!
//! 第二个实例（浏览器点 `xshell://` 拉起）必须把 URL 交给已在运行的那个实例，然后自己退出。
//! 现在没有 IPC，第二个实例只会弹「XShell 已在运行」——深链就断在这里。
//!
//! 选管道而不是 `WM_COPYDATA`：托盘窗口是 `tray-icon` 内部建的隐藏窗口，句柄不稳定；
//! 自己再建一个消息窗要额外的窗口过程与线程，管道一个后台线程就够，也更好测。
//!
//! ## 安全边界
//!
//! - 管道名带 `config_dir` 的 sha256 前缀：同一台机器上的不同用户互不干扰。
//! - 只读一条 ≤2 KiB 的 UTF-8 文本；不是合法链接的正文由调用方（`protocol::parse_arg`）拒绝。
//! - 同机其他用户理论上能连上（默认可写 ACL），但最多只能让面板「预填一个地址」，
//!   装不装仍要用户逐项批准。
//!
//! ## 时序
//!
//! 首实例在拿到单实例锁之后才启动监听，所以**刚启动的一瞬间**可能还没有管道。
//! 发送端因此重试 [`SEND_TIMEOUT`]；超时由调用方回退到旧对话框。

use std::time::{Duration, Instant};

use windows_sys::Win32::Foundation::{CloseHandle, ERROR_PIPE_CONNECTED, GENERIC_WRITE, HANDLE};
use windows_sys::Win32::Storage::FileSystem::{CreateFileW, OPEN_EXISTING, ReadFile, WriteFile};
use windows_sys::Win32::System::Pipes::{
    ConnectNamedPipe, CreateNamedPipeW, DisconnectNamedPipe, PIPE_READMODE_BYTE, PIPE_TYPE_BYTE,
    PIPE_UNLIMITED_INSTANCES, PIPE_WAIT,
};

/// `PIPE_ACCESS_INBOUND`：windows-sys 0.61 的 `Win32_System_Pipes` 只导出了模式位，没导出访问位。
const PIPE_ACCESS_INBOUND: u32 = 0x0000_0001;

/// 单条消息上限（与 `protocol::MAX_URL_LEN` 同量级，留余量）。
const MAX_MESSAGE: usize = 4096;

/// 第二个实例最多等多久（覆盖「首实例正在启动 / 正弹 Data Root 选择框」）。
pub const SEND_TIMEOUT: Duration = Duration::from_secs(3);

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

/// 管道名：按用户配置目录哈希，同机多用户/多份安装不会串。
pub fn pipe_name() -> String {
    let dir = crate::paths::config_dir();
    let hash = crate::util::sha256_hex(dir.to_string_lossy().as_bytes());
    format!(r"\\.\pipe\xshell-invoke-{}", &hash[..16])
}

/// 作为**第二个实例**把 URL 交给已在运行的壳。
///
/// 返回 `true` = 已经送达（调用方应静默退出）；`false` = 超时（调用方回退到旧提示）。
pub fn send(url: &str) -> bool {
    send_to(&pipe_name(), url, SEND_TIMEOUT)
}

/// 指定管道名的发送（测试用；生产走 [`send`]）。
///
/// 测试必须用**独立的管道名**：单测进程里如果连的是真实管道路径，会跟用户正在跑的壳
/// 抢同一条管道（那台机器上的壳会把测试 URL 当外部链接处理掉）。
fn send_to(pipe: &str, url: &str, timeout: Duration) -> bool {
    let name = wide(pipe);
    let deadline = Instant::now() + timeout;
    let payload = url.as_bytes();
    if payload.len() > MAX_MESSAGE {
        return false;
    }
    loop {
        let handle = unsafe {
            CreateFileW(
                name.as_ptr(),
                GENERIC_WRITE,
                0,
                std::ptr::null(),
                OPEN_EXISTING,
                0,
                std::ptr::null_mut(),
            )
        };
        if handle != windows_sys::Win32::Foundation::INVALID_HANDLE_VALUE {
            let mut written = 0u32;
            let ok = unsafe {
                WriteFile(
                    handle,
                    payload.as_ptr(),
                    payload.len() as u32,
                    &mut written,
                    std::ptr::null_mut(),
                )
            };
            unsafe { CloseHandle(handle) };
            if ok != 0 && written as usize == payload.len() {
                return true;
            }
        }
        if Instant::now() >= deadline {
            return false;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// 作为**第一个实例**启动监听线程。每收到一条消息调用一次 `on_url`。
///
/// 线程随进程退出，不需要 join；创建管道失败（极少见）就静默返回。
pub fn spawn_server(on_url: impl FnMut(String) + Send + 'static) {
    spawn_server_at(&pipe_name(), on_url);
}

fn spawn_server_at(pipe: &str, mut on_url: impl FnMut(String) + Send + 'static) {
    let name = wide(pipe);
    std::thread::spawn(move || {
        loop {
            let handle = unsafe {
                CreateNamedPipeW(
                    name.as_ptr(),
                    PIPE_ACCESS_INBOUND,
                    PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT,
                    PIPE_UNLIMITED_INSTANCES,
                    0,
                    MAX_MESSAGE as u32,
                    0,
                    std::ptr::null(),
                )
            };
            if handle == windows_sys::Win32::Foundation::INVALID_HANDLE_VALUE {
                return;
            }
            let connected = unsafe { ConnectNamedPipe(handle, std::ptr::null_mut()) };
            // 客户端在 ConnectNamedPipe 之前就连上了 → ERROR_PIPE_CONNECTED，同样算连上。
            let connected = connected != 0 || last_error() == ERROR_PIPE_CONNECTED;
            if !connected {
                unsafe { CloseHandle(handle) };
                continue;
            }
            if let Some(msg) = read_message(handle)
                && let Ok(text) = String::from_utf8(msg)
            {
                let text = text.trim();
                if !text.is_empty() {
                    on_url(text.to_string());
                }
            }
            unsafe {
                DisconnectNamedPipe(handle);
                CloseHandle(handle);
            }
        }
    });
}

fn last_error() -> u32 {
    unsafe { windows_sys::Win32::Foundation::GetLastError() }
}

/// 读到对端关闭为止（客户端写完就关 → `ReadFile` 返回 0，天然是消息边界）。
fn read_message(handle: HANDLE) -> Option<Vec<u8>> {
    let mut acc = Vec::new();
    let mut buf = [0u8; 1024];
    loop {
        let mut read = 0u32;
        let ok = unsafe {
            ReadFile(
                handle,
                buf.as_mut_ptr(),
                buf.len() as u32,
                &mut read,
                std::ptr::null_mut(),
            )
        };
        if ok == 0 || read == 0 {
            break;
        }
        acc.extend_from_slice(&buf[..read as usize]);
        if acc.len() > MAX_MESSAGE {
            return None;
        }
    }
    if acc.is_empty() { None } else { Some(acc) }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU32, Ordering};
    use std::sync::mpsc;

    /// 测试专用管道名：**绝不能**用真实名字，否则会连到用户正在跑的那个壳。
    fn test_pipe() -> String {
        static N: AtomicU32 = AtomicU32::new(0);
        format!(
            r"\\.\pipe\xshell-invoke-test-{}-{}",
            std::process::id(),
            N.fetch_add(1, Ordering::Relaxed)
        )
    }

    #[test]
    fn pipe_name_is_stable_and_scoped() {
        let a = pipe_name();
        let b = pipe_name();
        assert_eq!(a, b, "同一用户同一配置目录必须算出同一个管道名");
        assert!(a.starts_with(r"\\.\pipe\xshell-invoke-"));
        assert_eq!(a.len(), r"\\.\pipe\xshell-invoke-".len() + 16);
    }

    #[test]
    fn round_trip_delivers_url() {
        let pipe = test_pipe();
        let (tx, rx) = mpsc::channel();
        spawn_server_at(&pipe, move |url| {
            let _ = tx.send(url);
        });
        let url = "xshell://install?url=https%3A%2F%2Fexample.com%2Fmanifest.webmanifest";
        assert!(
            send_to(&pipe, url, Duration::from_secs(5)),
            "应当送达测试管道"
        );
        let got = rx
            .recv_timeout(Duration::from_secs(5))
            .expect("服务端应收到消息");
        assert_eq!(got, url);
    }

    #[test]
    fn oversized_message_is_refused_locally() {
        let big = "a".repeat(MAX_MESSAGE + 1);
        assert!(!send_to(&test_pipe(), &big, Duration::from_millis(10)));
    }
}
