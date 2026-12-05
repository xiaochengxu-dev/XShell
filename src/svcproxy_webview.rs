//! `svc.localhost` 的 WebView2 接线（bridge 0.5，契约见 `docs/xshell-v0.5-本机服务直连.md` §2）。
//!
//! 为什么不用 wry 的 `with_asynchronous_custom_protocol`：它的回包是 `Vec<u8>` 全缓冲，
//! 一个 3 GB 的视频会整块进壳内存。这里直接挂 WebView2 的 `WebResourceRequested`：
//!
//! - 请求（方法/头/体）从 WebView2 取出来，交给 `svcproxy::forward` 转发到 loopback；
//! - 响应头用 `CreateWebResourceResponse` 交回去，**体是自定义 IStream**：
//!   worker 线程从上游边读边写进管道，WebView2 自己按需读，壳里不落整块。
//!
//! 线程模型：`WebResourceRequested` 在 WebView2 的 UI 线程上触发；`SetResponse` 也必须在
//! 这个线程上，所以 handler 只等「响应头」就返回（loopback 上是毫秒级），体由 worker 继续流。

#![allow(dead_code)]

use std::io::Read;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::sync::{Arc, Condvar, Mutex};
use std::thread;
use std::time::Duration;

use webview2_com::Microsoft::Web::WebView2::Win32::{
    COREWEBVIEW2_WEB_RESOURCE_CONTEXT_ALL, ICoreWebView2Environment,
    ICoreWebView2WebResourceRequest, ICoreWebView2WebResourceRequestedEventArgs,
};
use webview2_com::WebResourceRequestedEventHandler;
use windows::Win32::Foundation::{E_NOTIMPL, E_POINTER, S_OK};
use windows::Win32::System::Com::{
    IAgileObject, IAgileObject_Impl, ISequentialStream, ISequentialStream_Impl, IStream,
    IStream_Impl, LOCKTYPE, STATFLAG, STATFLAG_NONAME, STATSTG, STGC, STGTY_STREAM, STREAM_SEEK,
    STREAM_SEEK_CUR, STREAM_SEEK_SET,
};
use windows::Win32::UI::Shell::SHCreateMemStream;
use windows::core::{HRESULT, HSTRING, Interface, PWSTR, Ref, Result as WinResult, implement};
use wry::WebViewExtWindows;

use crate::service::Supervisor;
use crate::svcproxy;

/// 页面侧逻辑主机（与 `service.rs` / `svcproxy.rs` 一致）。
const FILTER: &str = "https://svc.localhost/*";
/// 等上游响应头的上限；loopback 上正常是毫秒级。
const HEAD_WAIT: Duration = Duration::from_secs(5);
/// 管道里最多压多少字节未消费数据（背压，防止 3 GB 文件灌进内存）。
const MAX_BUFFERED: usize = 4 * 1024 * 1024;
const READ_CHUNK: usize = 64 * 1024;

/// 挂到 App 窗口上；返回错误只记日志，不影响窗口。
pub fn attach(
    webview: &wry::WebView,
    app_id: String,
    origin: String,
    svc: Arc<Supervisor>,
) -> Result<(), String> {
    let core = webview.webview();
    let env = webview.environment();
    let filter = HSTRING::from(FILTER);
    unsafe {
        core.AddWebResourceRequestedFilter(&filter, COREWEBVIEW2_WEB_RESOURCE_CONTEXT_ALL)
            .map_err(|e| e.message())?;
    }
    let handler = WebResourceRequestedEventHandler::create(Box::new(move |_sender, args| {
        if let Some(args) = args {
            // 任何失败都回 JSON 错误，别让页面看到 WebView2 的网络错误页。
            let _ = handle(&env, &args, &app_id, &origin, &svc);
        }
        Ok(())
    }));
    let mut token = 0i64;
    unsafe {
        core.add_WebResourceRequested(&handler, &mut token)
            .map_err(|e| e.message())?;
    }
    Ok(())
}

fn handle(
    env: &ICoreWebView2Environment,
    args: &ICoreWebView2WebResourceRequestedEventArgs,
    app_id: &str,
    origin: &str,
    svc: &Supervisor,
) -> WinResult<()> {
    unsafe {
        let req = args.Request()?;
        let uri = pwstr_of(|p| req.Uri(p));
        let Some((id, target)) = svcproxy::parse_url(&uri) else {
            return Ok(()); // 不是我们的 URL（理论上不会发生）
        };
        let Some(port) = svc.status(app_id, &id) else {
            respond_json(env, args, 404, "ENOENT", "扩展未启动：请先 svc.start")?;
            return Ok(());
        };

        let method = pwstr_of(|p| req.Method(p));
        let mut headers = collect_headers(&req)?;
        // v0.7：声明了 auth:"shell" 的服务，注入壳现签的会话票据。
        // 页面自带的同名头先删掉再压回去——页面无法伪造，也不需要知道密钥。
        if svc.shell_auth(app_id, &id) {
            headers.retain(|(k, _)| !k.eq_ignore_ascii_case(crate::svcsession::HEADER));
            if let Ok(ticket) = svc.ticket(app_id, &id, origin) {
                headers.push((crate::svcsession::HEADER.to_string(), ticket));
            }
        }
        let body = match read_request_body(&req) {
            Ok(b) => b,
            Err(too_large) => {
                respond_json(
                    env,
                    args,
                    if too_large { 413 } else { 400 },
                    if too_large { "ELIMIT" } else { "EINVAL" },
                    if too_large {
                        "请求体超过 8 MiB"
                    } else {
                        "读取请求体失败"
                    },
                )?;
                return Ok(());
            }
        };
        let request = svcproxy::Request {
            method,
            target,
            headers,
            body,
        };

        let (pipe, writer) = Pipe::new();
        let (head_tx, head_rx) = mpsc::channel();
        let worker_pipe = writer.clone();
        thread::spawn(move || match svcproxy::forward(port, &request) {
            Ok(up) => {
                worker_pipe.set_len(up.head.content_length);
                if head_tx.send(Ok(up.head)).is_err() {
                    return;
                }
                let mut body = up.body;
                let mut buf = vec![0u8; READ_CHUNK];
                loop {
                    match body.read(&mut buf) {
                        Ok(0) => break,
                        Ok(n) => {
                            if !worker_pipe.write(&buf[..n]) {
                                return; // 页面放弃了读取
                            }
                        }
                        Err(_) => {
                            worker_pipe.fail();
                            return;
                        }
                    }
                }
                worker_pipe.finish();
            }
            Err(e) => {
                let _ = head_tx.send(Err(e.to_string()));
            }
        });

        match head_rx.recv_timeout(HEAD_WAIT) {
            Ok(Ok(head)) => {
                let stream: Option<IStream> = if head.content_length == Some(0) {
                    None
                } else {
                    Some(PipeStream { pipe: pipe.clone() }.into())
                };
                let headers = response_headers(&head);
                let resp = env.CreateWebResourceResponse(
                    stream.as_ref(),
                    head.status as i32,
                    &HSTRING::from(head.reason.clone()),
                    &HSTRING::from(headers),
                )?;
                args.SetResponse(&resp)?;
            }
            Ok(Err(msg)) => {
                pipe.cancel();
                respond_json(env, args, 502, "EIO", &format!("转发失败：{msg}"))?;
            }
            Err(RecvTimeoutError::Timeout) => {
                pipe.cancel();
                respond_json(env, args, 504, "EIO", "扩展响应超时")?;
            }
            Err(RecvTimeoutError::Disconnected) => {
                pipe.cancel();
                respond_json(env, args, 502, "EIO", "扩展转发线程退出")?;
            }
        }
        Ok(())
    }
}

/// 调一个 `out: *mut PWSTR` 的 COM getter，返回字符串（失败给空串）。
fn pwstr_of(f: impl FnOnce(*mut PWSTR) -> WinResult<()>) -> String {
    let mut p = PWSTR::null();
    if f(&mut p).is_ok() {
        take_pwstr(p)
    } else {
        String::new()
    }
}

fn response_headers(head: &svcproxy::ResponseHead) -> String {
    let mut out = String::new();
    for (k, v) in &head.headers {
        let lk = k.to_ascii_lowercase();
        if matches!(
            lk.as_str(),
            "connection" | "keep-alive" | "transfer-encoding" | "trailer" | "upgrade"
        ) {
            continue;
        }
        if lk == "content-length" && head.content_length.is_none() {
            continue;
        }
        out.push_str(k);
        out.push_str(": ");
        out.push_str(v);
        out.push_str("\r\n");
    }
    out
}

fn collect_headers(req: &ICoreWebView2WebResourceRequest) -> WinResult<Vec<(String, String)>> {
    unsafe {
        let mut out = Vec::new();
        let headers = req.Headers()?.GetIterator()?;
        let mut has = windows::core::BOOL::default();
        headers.HasCurrentHeader(&mut has)?;
        while has.as_bool() {
            let mut k = PWSTR::null();
            let mut v = PWSTR::null();
            headers.GetCurrentHeader(&mut k, &mut v)?;
            out.push((take_pwstr(k), take_pwstr(v)));
            headers.MoveNext(&mut has)?;
        }
        Ok(out)
    }
}

fn take_pwstr(p: PWSTR) -> String {
    if p.is_null() {
        return String::new();
    }
    unsafe { p.to_string().unwrap_or_default() }
}

/// 读请求体；超过 8 MiB 立即拒绝（分片契约就是 8 MiB）。
fn read_request_body(req: &ICoreWebView2WebResourceRequest) -> Result<Vec<u8>, bool> {
    unsafe {
        let Ok(content) = req.Content() else {
            return Ok(Vec::new());
        };
        let seq: ISequentialStream = content.cast().map_err(|_| false)?;
        let mut out = Vec::new();
        let mut buf = [0u8; READ_CHUNK];
        loop {
            let mut read = 0u32;
            seq.Read(
                buf.as_mut_ptr() as *mut _,
                buf.len() as u32,
                Some(&mut read),
            )
            .ok()
            .map_err(|_| false)?;
            if read == 0 {
                break;
            }
            out.extend_from_slice(&buf[..read as usize]);
            if out.len() > svcproxy::MAX_REQUEST_BODY {
                return Err(true);
            }
        }
        Ok(out)
    }
}

fn respond_json(
    env: &ICoreWebView2Environment,
    args: &ICoreWebView2WebResourceRequestedEventArgs,
    status: i32,
    code: &str,
    msg: &str,
) -> WinResult<()> {
    let body = format!(
        "{{\"error\":{{\"code\":\"{code}\",\"message\":\"{}\"}}}}",
        msg.replace('\\', "\\\\").replace('"', "\\\"")
    );
    let headers = HSTRING::from(
        "Content-Type: application/json; charset=utf-8\r\nAccess-Control-Allow-Origin: *\r\nCache-Control: no-store\r\n",
    );
    unsafe {
        let stream = SHCreateMemStream(Some(body.as_bytes()));
        let resp =
            env.CreateWebResourceResponse(stream.as_ref(), status, &HSTRING::from("OK"), &headers)?;
        args.SetResponse(&resp)?;
    }
    Ok(())
}

// ============================================================ 管道（IStream）

struct PipeState {
    data: Vec<u8>,
    start: usize,
    closed: bool,
    error: Option<HRESULT>,
    reader_gone: bool,
    cancelled: bool,
}

/// 一个「写端继续写、读端按需读」的字节管道，带背压。
pub struct Pipe {
    st: Mutex<PipeState>,
    cv: Condvar,
    len: Mutex<Option<u64>>,
    cancelled: AtomicBool,
}

impl Pipe {
    fn new() -> (Arc<Pipe>, PipeWriter) {
        let p = Arc::new(Pipe {
            st: Mutex::new(PipeState {
                data: Vec::new(),
                start: 0,
                closed: false,
                error: None,
                reader_gone: false,
                cancelled: false,
            }),
            cv: Condvar::new(),
            len: Mutex::new(None),
            cancelled: AtomicBool::new(false),
        });
        (p.clone(), PipeWriter { pipe: p })
    }

    fn read(&self, out: &mut [u8]) -> (usize, Option<HRESULT>) {
        let mut st = self.st.lock().unwrap();
        while st.data.len() == st.start && !st.closed && !st.reader_gone {
            st = self.cv.wait(st).unwrap();
        }
        if let Some(e) = st.error {
            return (0, Some(e));
        }
        if st.data.len() == st.start {
            return (0, None);
        }
        let n = (st.data.len() - st.start).min(out.len());
        out[..n].copy_from_slice(&st.data[st.start..st.start + n]);
        st.start += n;
        // 及时回收已消费的前缀，内存只保留「还没读走」的部分。
        if st.start > 1024 * 1024 {
            let consumed = st.start;
            st.data.drain(..consumed);
            st.start = 0;
        }
        drop(st);
        self.cv.notify_all();
        (n, None)
    }

    fn write(&self, buf: &[u8]) -> bool {
        let mut st = self.st.lock().unwrap();
        loop {
            if st.reader_gone || st.cancelled {
                return false;
            }
            if st.data.len() - st.start <= MAX_BUFFERED {
                break;
            }
            st = self.cv.wait(st).unwrap();
        }
        st.data.extend_from_slice(buf);
        drop(st);
        self.cv.notify_all();
        true
    }

    fn finish(&self) {
        let mut st = self.st.lock().unwrap();
        st.closed = true;
        drop(st);
        self.cv.notify_all();
    }

    fn fail(&self) {
        let mut st = self.st.lock().unwrap();
        st.error = Some(E_NOTIMPL);
        st.closed = true;
        drop(st);
        self.cv.notify_all();
    }

    fn cancel(&self) {
        self.cancelled.store(true, Ordering::Relaxed);
        let mut st = self.st.lock().unwrap();
        st.cancelled = true;
        st.closed = true;
        drop(st);
        self.cv.notify_all();
    }

    fn set_len(&self, len: Option<u64>) {
        *self.len.lock().unwrap() = len;
    }

    fn reader_gone(&self) {
        let mut st = self.st.lock().unwrap();
        st.reader_gone = true;
        drop(st);
        self.cv.notify_all();
    }
}

#[derive(Clone)]
pub struct PipeWriter {
    pipe: Arc<Pipe>,
}

impl PipeWriter {
    fn write(&self, buf: &[u8]) -> bool {
        self.pipe.write(buf)
    }
    fn finish(&self) {
        self.pipe.finish();
    }
    fn fail(&self) {
        self.pipe.fail();
    }
    fn set_len(&self, len: Option<u64>) {
        self.pipe.set_len(len)
    }
}

/// 给 WebView2 的响应体流：顺序读 + 背压 + agile（WebView2 会在自己的线程上读）。
#[implement(IStream, IAgileObject)]
struct PipeStream {
    pipe: Arc<Pipe>,
}

impl Drop for PipeStream {
    fn drop(&mut self) {
        self.pipe.reader_gone();
    }
}

impl ISequentialStream_Impl for PipeStream_Impl {
    fn Read(&self, pv: *mut core::ffi::c_void, cb: u32, pcbread: *mut u32) -> HRESULT {
        if pv.is_null() || cb == 0 {
            unsafe {
                if !pcbread.is_null() {
                    *pcbread = 0;
                }
            }
            return S_OK;
        }
        let out = unsafe { std::slice::from_raw_parts_mut(pv as *mut u8, cb as usize) };
        let (n, err) = self.pipe.read(out);
        unsafe {
            if !pcbread.is_null() {
                *pcbread = n as u32;
            }
        }
        err.unwrap_or(S_OK)
    }

    fn Write(&self, _pv: *const core::ffi::c_void, _cb: u32, _pcbwritten: *mut u32) -> HRESULT {
        E_NOTIMPL
    }
}

impl IStream_Impl for PipeStream_Impl {
    fn Seek(
        &self,
        dlibmove: i64,
        dworigin: STREAM_SEEK,
        plibnewposition: *mut u64,
    ) -> WinResult<()> {
        // 顺序流：只接受「不动」的 Seek（有的实现会拿它探当前位置）。
        if dlibmove == 0 && (dworigin == STREAM_SEEK_CUR || dworigin == STREAM_SEEK_SET) {
            unsafe {
                if !plibnewposition.is_null() {
                    *plibnewposition = 0;
                }
            }
            return Ok(());
        }
        Err(E_NOTIMPL.into())
    }

    fn SetSize(&self, _libnewsize: u64) -> WinResult<()> {
        Err(E_NOTIMPL.into())
    }

    fn CopyTo(
        &self,
        _pstm: Ref<IStream>,
        _cb: u64,
        _pcbread: *mut u64,
        _pcbwritten: *mut u64,
    ) -> WinResult<()> {
        Err(E_NOTIMPL.into())
    }

    fn Commit(&self, _grfcommitflags: &STGC) -> WinResult<()> {
        Err(E_NOTIMPL.into())
    }

    fn Revert(&self) -> WinResult<()> {
        Err(E_NOTIMPL.into())
    }

    fn LockRegion(&self, _liboffset: u64, _cb: u64, _dwlocktype: &LOCKTYPE) -> WinResult<()> {
        Err(E_NOTIMPL.into())
    }

    fn UnlockRegion(&self, _liboffset: u64, _cb: u64, _dwlocktype: u32) -> WinResult<()> {
        Err(E_NOTIMPL.into())
    }

    fn Stat(&self, pstatstg: *mut STATSTG, _grfstatflag: &STATFLAG) -> WinResult<()> {
        if pstatstg.is_null() {
            return Err(E_POINTER.into());
        }
        // 长度未知（chunked / ZIP 流）时返回 E_NOTIMPL，而不是 cbSize=0：
        // 报 0 会让消费方误判「空 body」。
        let Some(len) = *self.pipe.len.lock().unwrap() else {
            return Err(E_NOTIMPL.into());
        };
        unsafe {
            (*pstatstg).r#type = STGTY_STREAM.0 as u32;
            (*pstatstg).cbSize = len;
        }
        Ok(())
    }

    fn Clone(&self) -> WinResult<IStream> {
        Err(E_NOTIMPL.into())
    }
}

impl IAgileObject_Impl for PipeStream_Impl {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pipe_streams_bytes_with_backpressure() {
        let (pipe, writer) = Pipe::new();
        let stream: IStream = PipeStream { pipe: pipe.clone() }.into();
        let seq: ISequentialStream = stream.cast().unwrap();
        let handle = thread::spawn(move || {
            writer.write(b"hello ");
            writer.write(b"world");
            writer.finish();
        });
        let mut out = Vec::new();
        let mut buf = [0u8; 4];
        loop {
            let mut n = 0u32;
            unsafe { seq.Read(buf.as_mut_ptr() as *mut _, buf.len() as u32, Some(&mut n)) }
                .ok()
                .unwrap();
            if n == 0 {
                break;
            }
            out.extend_from_slice(&buf[..n as usize]);
        }
        handle.join().unwrap();
        assert_eq!(out, b"hello world");
    }

    #[test]
    fn response_headers_drop_hop_by_hop_and_unknown_length() {
        let head = svcproxy::ResponseHead {
            status: 200,
            reason: "OK".into(),
            headers: vec![
                ("Content-Type".into(), "application/zip".into()),
                ("Connection".into(), "keep-alive".into()),
                ("Transfer-Encoding".into(), "chunked".into()),
                ("Content-Length".into(), "999".into()),
                ("Content-Disposition".into(), "attachment".into()),
            ],
            content_length: None,
        };
        let text = response_headers(&head);
        assert!(text.contains("Content-Type: application/zip"));
        assert!(text.contains("Content-Disposition: attachment"));
        assert!(!text.to_ascii_lowercase().contains("connection:"));
        assert!(!text.to_ascii_lowercase().contains("transfer-encoding:"));
        assert!(!text.to_ascii_lowercase().contains("content-length:"));

        // 已知长度时保留 Content-Length（让 WebView2 能做进度/大小判断）。
        let known = svcproxy::ResponseHead {
            content_length: Some(4),
            ..head
        };
        assert!(
            response_headers(&known)
                .to_ascii_lowercase()
                .contains("content-length: 999")
        );
    }

    #[test]
    fn pipe_cancel_unblocks_writer() {
        let (pipe, writer) = Pipe::new();
        pipe.cancel();
        assert!(
            !writer.write(b"x"),
            "取消后写端应立即失败，而不是卡在背压上"
        );
        writer.finish();
    }

    #[test]
    fn stat_reports_unknown_length_as_not_implemented() {
        // 未知长度（chunked/ZIP）不能报 cbSize=0，否则消费方可能当成空 body。
        let (pipe, _writer) = Pipe::new();
        let stream: IStream = PipeStream { pipe }.into();
        let mut stg = STATSTG::default();
        let err = unsafe { stream.Stat(&mut stg, STATFLAG_NONAME) }.unwrap_err();
        assert_eq!(err.code(), E_NOTIMPL, "未知长度应返回 E_NOTIMPL");

        // 已知长度时给出 cbSize。
        let (pipe2, writer2) = Pipe::new();
        writer2.set_len(Some(42));
        let stream2: IStream = PipeStream { pipe: pipe2 }.into();
        let mut stg2 = STATSTG::default();
        unsafe { stream2.Stat(&mut stg2, STATFLAG_NONAME) }.unwrap();
        assert_eq!(stg2.cbSize, 42);
    }
}
