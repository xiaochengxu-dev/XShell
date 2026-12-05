//! `svc.localhost` 转发（bridge 0.5，契约见 `docs/xshell-v0.5-本机服务直连.md`）。
//!
//! 职责只有一件事：把页面发往 `https://svc.localhost/<id>/…` 的请求，**忠实地**转给
//! 该 App 实例的 `127.0.0.1:<port>`，并把响应**流式**交回去。
//!
//! 设计约束：
//! - 不缓冲大响应：`Upstream.body` 是 `Read`，调用方（WebView2 的 IStream）读多少取多少；
//! - 不注入任何头：CORS / Cookie / 3xx 都是插件的语义，壳只做传输；
//! - 请求体有上限（8 MiB），因为分片契约就是 8 MiB；响应体不限；
//! - 本模块不依赖 WebView2，全部可单测。

use std::io::{self, BufRead, BufReader, Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::time::Duration;

/// 页面侧逻辑主机（与 `service.rs` 的 `HOST` 一致）。
pub const HOST: &str = "svc.localhost";
/// 请求体上限：8 MiB（分片契约）。
pub const MAX_REQUEST_BODY: usize = 8 * 1024 * 1024;
/// 响应头上限。
const MAX_HEADER_BYTES: usize = 64 * 1024;
const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);
const HEAD_TIMEOUT: Duration = Duration::from_secs(15);
const BODY_IDLE_TIMEOUT: Duration = Duration::from_secs(300);

/// 逐跳头：不转发（RFC 9110 §7.6.1）。
const HOP_BY_HOP: &[&str] = &[
    "connection",
    "keep-alive",
    "proxy-connection",
    "transfer-encoding",
    "te",
    "trailer",
    "upgrade",
    "expect",
];

/// 把 `https://svc.localhost/<id>/<tail>?<query>` 解析成 `(id, "/tail?query")`。
///
/// `id` 的合法性由调用方用服务注册表校验；这里只要求非空且不含 `/`。
pub fn parse_url(raw: &str) -> Option<(String, String)> {
    let rest = raw.strip_prefix("https://")?;
    let rest = rest.strip_prefix(HOST)?;
    let rest = rest.strip_prefix('/')?;
    let (id, tail) = match rest.find('/') {
        Some(i) => (&rest[..i], &rest[i..]),
        None => (rest, ""),
    };
    if id.is_empty() || id.len() > 32 {
        return None;
    }
    let target = if tail.is_empty() {
        "/".to_string()
    } else {
        tail.to_string()
    };
    Some((id.to_string(), target))
}

/// 一次转发请求（body 已由调用方读好并检查过上限）。
#[derive(Debug, Clone)]
pub struct Request {
    pub method: String,
    /// origin-form：`/api/…?x=1`
    pub target: String,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

/// 上游响应头。
#[derive(Debug, Clone)]
pub struct ResponseHead {
    pub status: u16,
    /// 状态文本；构造 WebView2 回包时使用。
    #[allow(dead_code)]
    pub reason: String,
    pub headers: Vec<(String, String)>,
    pub content_length: Option<u64>,
}

/// 上游响应：头已读好，body 按需流式读取。
pub struct Upstream {
    pub head: ResponseHead,
    pub body: BodyReader,
}

/// 把请求转给 loopback 端口，返回已解析的响应头 + 流式 body。
pub fn forward(port: u16, req: &Request) -> io::Result<Upstream> {
    let addr: SocketAddr = ([127, 0, 0, 1], port).into();
    let stream = TcpStream::connect_timeout(&addr, CONNECT_TIMEOUT)?;
    stream.set_nodelay(true).ok();
    stream.set_read_timeout(Some(HEAD_TIMEOUT))?;
    stream.set_write_timeout(Some(HEAD_TIMEOUT))?;
    let mut writer = stream.try_clone()?;
    write_request(&mut writer, port, req)?;
    writer.flush()?;
    drop(writer);

    let mut reader = BufReader::new(stream);
    let head = read_head(&mut reader)?;
    let content_length = head.content_length;
    let chunked = head.headers.iter().any(|(k, v)| {
        k.eq_ignore_ascii_case("transfer-encoding") && v.to_ascii_lowercase().contains("chunked")
    });
    // 头和 body 共用一个 reader；body 可能一读十几分钟，放宽空闲超时。
    reader.get_ref().set_read_timeout(Some(BODY_IDLE_TIMEOUT))?;
    let body = if req.method.eq_ignore_ascii_case("HEAD") {
        BodyReader::Empty
    } else if chunked {
        BodyReader::Chunked(Chunked::new(reader))
    } else if let Some(n) = content_length {
        BodyReader::Length(reader, n)
    } else {
        // 无 Content-Length、也不是 chunked：读到对端关闭（HTTP/1.0 风格）。
        BodyReader::Eof(reader)
    };
    Ok(Upstream { head, body })
}

fn write_request(w: &mut impl Write, port: u16, req: &Request) -> io::Result<()> {
    let method = if req.method.is_empty() {
        "GET"
    } else {
        req.method.as_str()
    };
    let target = if req.target.starts_with('/') {
        req.target.clone()
    } else {
        format!("/{}", req.target)
    };
    write!(w, "{method} {target} HTTP/1.1\r\n")?;
    write!(w, "Host: 127.0.0.1:{port}\r\n")?;
    for (k, v) in &req.headers {
        let lk = k.to_ascii_lowercase();
        if lk == "host" || lk == "content-length" || HOP_BY_HOP.contains(&lk.as_str()) {
            continue;
        }
        if k.contains(['\r', '\n']) || v.contains(['\r', '\n']) {
            continue; // 头注入：直接丢弃，不报错（上游不该看到）
        }
        write!(w, "{k}: {v}\r\n")?;
    }
    // 请求体已完整读入内存：统一用 Content-Length，不用 chunked。
    if !req.body.is_empty() || !matches!(method, "GET" | "HEAD" | "DELETE" | "OPTIONS") {
        write!(w, "Content-Length: {}\r\n", req.body.len())?;
    }
    write!(w, "Connection: close\r\n\r\n")?;
    if !req.body.is_empty() {
        w.write_all(&req.body)?;
    }
    Ok(())
}

fn read_head(r: &mut BufReader<TcpStream>) -> io::Result<ResponseHead> {
    let mut total = 0usize;
    let line = read_line(r, &mut total)?;
    let mut parts = line.splitn(3, ' ');
    let version = parts.next().unwrap_or("");
    if !version.starts_with("HTTP/1.") {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("上游不是 HTTP/1.x 响应：{line}"),
        ));
    }
    let status: u16 = parts
        .next()
        .and_then(|s| s.parse().ok())
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "状态码非法"))?;
    let reason = parts.next().unwrap_or("").to_string();

    let mut headers: Vec<(String, String)> = Vec::new();
    loop {
        let line = read_line(r, &mut total)?;
        if line.is_empty() {
            break;
        }
        if let Some((k, v)) = line.split_once(':') {
            let k = k.trim();
            let v = v.trim();
            if k.is_empty() || k.contains(['\r', '\n']) || v.contains(['\r', '\n']) {
                return Err(io::Error::new(io::ErrorKind::InvalidData, "响应头非法"));
            }
            headers.push((k.to_string(), v.to_string()));
        }
    }
    let content_length = headers
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case("content-length"))
        .and_then(|(_, v)| v.parse::<u64>().ok());
    Ok(ResponseHead {
        status,
        reason,
        headers,
        content_length,
    })
}

fn read_line(r: &mut BufReader<TcpStream>, total: &mut usize) -> io::Result<String> {
    let mut buf = Vec::new();
    let n = r.read_until(b'\n', &mut buf)?;
    if n == 0 {
        return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "上游提前关闭"));
    }
    *total += n;
    if *total > MAX_HEADER_BYTES {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "响应头超过 64 KiB",
        ));
    }
    while matches!(buf.last(), Some(b'\n') | Some(b'\r')) {
        buf.pop();
    }
    String::from_utf8(buf)
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "响应头不是 UTF-8"))
}

/// 响应体读取器：Length / Chunked / Eof。
pub enum BodyReader {
    Empty,
    Length(BufReader<TcpStream>, u64),
    Chunked(Chunked),
    Eof(BufReader<TcpStream>),
}

impl Read for BodyReader {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        match self {
            BodyReader::Empty => Ok(0),
            BodyReader::Length(r, left) => {
                if *left == 0 {
                    return Ok(0);
                }
                let want = (*left).min(buf.len() as u64) as usize;
                let n = r.read(&mut buf[..want])?;
                if n == 0 {
                    return Err(io::Error::new(
                        io::ErrorKind::UnexpectedEof,
                        "上游响应体提前结束",
                    ));
                }
                *left -= n as u64;
                Ok(n)
            }
            BodyReader::Chunked(c) => c.read(buf),
            BodyReader::Eof(r) => r.read(buf),
        }
    }
}

/// chunked 解码（`transfer-encoding: chunked`）。
pub struct Chunked {
    r: BufReader<TcpStream>,
    remaining: u64,
    need_crlf: bool,
    done: bool,
}

impl Chunked {
    fn new(r: BufReader<TcpStream>) -> Self {
        Self {
            r,
            remaining: 0,
            need_crlf: false,
            done: false,
        }
    }

    fn read_line(&mut self) -> io::Result<String> {
        let mut buf = Vec::new();
        let n = self.r.read_until(b'\n', &mut buf)?;
        if n == 0 {
            return Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "chunked 响应提前结束",
            ));
        }
        while matches!(buf.last(), Some(b'\n') | Some(b'\r')) {
            buf.pop();
        }
        String::from_utf8(buf)
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "chunk 行不是 UTF-8"))
    }
}

impl Read for Chunked {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.done {
            return Ok(0);
        }
        if self.remaining == 0 {
            if self.need_crlf {
                let l = self.read_line()?;
                if !l.is_empty() {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        "chunk 后缺少 CRLF",
                    ));
                }
                self.need_crlf = false;
            }
            let line = self.read_line()?;
            let size_hex = line.split(';').next().unwrap_or("").trim();
            let size = u64::from_str_radix(size_hex, 16).map_err(|_| {
                io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!("chunk 大小非法：{line}"),
                )
            })?;
            if size == 0 {
                // 尾部 header 直到空行。
                while !self.read_line()?.is_empty() {}
                self.done = true;
                return Ok(0);
            }
            self.remaining = size;
            self.need_crlf = true;
        }
        let want = (self.remaining.min(buf.len() as u64)) as usize;
        let n = self.r.read(&mut buf[..want])?;
        if n == 0 {
            return Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "chunked 数据提前结束",
            ));
        }
        self.remaining -= n as u64;
        Ok(n)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;
    use std::thread;

    fn read_all(mut r: impl Read) -> Vec<u8> {
        let mut out = Vec::new();
        r.read_to_end(&mut out).unwrap();
        out
    }

    /// 读满一个请求（头 + Content-Length 指定的 body），避免测试服务器提前关连接导致 RST。
    fn read_request(s: &mut TcpStream) -> String {
        let mut buf: Vec<u8> = Vec::new();
        let mut tmp = [0u8; 1024];
        loop {
            let n = s.read(&mut tmp).unwrap();
            if n == 0 {
                break;
            }
            buf.extend_from_slice(&tmp[..n]);
            if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                let head = String::from_utf8_lossy(&buf[..pos]).to_string();
                let cl = head
                    .lines()
                    .find_map(|l| l.strip_prefix("Content-Length: "))
                    .and_then(|v| v.trim().parse::<usize>().ok())
                    .unwrap_or(0);
                if buf.len() >= pos + 4 + cl {
                    break;
                }
            }
        }
        String::from_utf8_lossy(&buf).to_string()
    }

    #[test]
    fn parse_url_maps_svc_origin() {
        assert_eq!(
            parse_url("https://svc.localhost/xdrive/api/healthz?x=1"),
            Some(("xdrive".into(), "/api/healthz?x=1".into()))
        );
        assert_eq!(
            parse_url("https://svc.localhost/xdrive"),
            Some(("xdrive".into(), "/".into()))
        );
        assert_eq!(parse_url("https://svc.localhost/"), None);
        assert_eq!(parse_url("https://example.com/xdrive/api"), None);
        assert_eq!(
            parse_url("https://svc.localhost/xdrive/api"),
            Some(("xdrive".into(), "/api".into()))
        );
    }

    #[test]
    fn forwards_method_headers_range_and_body() {
        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let port = listener.local_addr().unwrap().port();
        let seen = thread::spawn(move || {
            let (mut s, _) = listener.accept().unwrap();
            let text = read_request(&mut s);
            s.write_all(
                b"HTTP/1.1 206 Partial Content\r\nContent-Range: bytes 0-3/10\r\nContent-Length: 4\r\n\r\n0123",
            )
            .unwrap();
            text
        });

        let req = Request {
            method: "PUT".into(),
            target: "/api/upload/part?uploadId=u1&offset=0".into(),
            headers: vec![
                ("Host".into(), "svc.localhost".into()),
                ("Range".into(), "bytes=0-3".into()),
                ("Authorization".into(), "Bearer t".into()),
                ("Connection".into(), "keep-alive".into()),
            ],
            body: b"abcd".to_vec(),
        };
        let up = forward(port, &req).unwrap();
        assert_eq!(up.head.status, 206);
        assert_eq!(
            up.head
                .headers
                .iter()
                .find(|(k, _)| k.eq_ignore_ascii_case("content-range"))
                .map(|(_, v)| v.as_str()),
            Some("bytes 0-3/10")
        );
        assert_eq!(up.head.content_length, Some(4));
        assert_eq!(read_all(up.body), b"0123");

        let seen = seen.join().unwrap();
        assert!(seen.starts_with("PUT /api/upload/part?uploadId=u1&offset=0 HTTP/1.1\r\n"));
        assert!(seen.contains("Host: 127.0.0.1:"), "{seen}");
        assert!(seen.contains("Range: bytes=0-3\r\n"), "{seen}");
        assert!(seen.contains("Authorization: Bearer t\r\n"), "{seen}");
        assert!(seen.contains("Content-Length: 4\r\n"), "{seen}");
        assert!(
            !seen.to_ascii_lowercase().contains("connection: keep-alive"),
            "{seen}"
        );
        assert!(seen.ends_with("abcd"), "{seen}");
    }

    #[test]
    fn decodes_chunked_response() {
        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let port = listener.local_addr().unwrap().port();
        thread::spawn(move || {
            let (mut s, _) = listener.accept().unwrap();
            let _ = read_request(&mut s);
            s.write_all(
                b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n3\r\nabc\r\n2\r\nde\r\n0\r\nX-T: 1\r\n\r\n",
            )
            .unwrap();
        });

        let req = Request {
            method: "GET".into(),
            target: "/api/zip".into(),
            headers: vec![],
            body: vec![],
        };
        let up = forward(port, &req).unwrap();
        assert_eq!(up.head.status, 200);
        assert_eq!(read_all(up.body), b"abcde");
    }

    #[test]
    fn rejects_non_http_upstream() {
        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let port = listener.local_addr().unwrap().port();
        thread::spawn(move || {
            let (mut s, _) = listener.accept().unwrap();
            let _ = read_request(&mut s);
            let _ = s.write_all(b"GARBAGE\r\n\r\n");
        });
        let req = Request {
            method: "GET".into(),
            target: "/".into(),
            headers: vec![],
            body: vec![],
        };
        assert!(forward(port, &req).is_err());
    }

    #[test]
    fn body_limit_is_contract_constant() {
        assert_eq!(MAX_REQUEST_BODY, 8 * 1024 * 1024);
    }

    #[test]
    fn forward_fails_when_upstream_is_closed() {
        // 端口上没人监听：必须快速失败，而不是挂住 UI 线程。
        //
        // 注意别写成「bind(0) → 拿端口 → drop → forward」一把梭：这个测试和同 run 的其它用例
        // 并行，刚释放的临时端口可能立刻被**别的线程的 bind(0)** 抢走，于是 connect 成功、
        // 断言随机炸（2026-12-05 复现：10 次里 1 次）。这里换新端口重试，把竞态压成 0。
        let req = Request {
            method: "GET".into(),
            target: "/api/healthz".into(),
            headers: vec![],
            body: vec![],
        };
        for _ in 0..8 {
            let port = {
                let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
                listener.local_addr().unwrap().port()
            };
            match forward(port, &req) {
                Err(err) => {
                    assert!(
                        matches!(
                            err.kind(),
                            io::ErrorKind::ConnectionRefused
                                | io::ErrorKind::TimedOut
                                | io::ErrorKind::Other
                        ),
                        "意外错误类型：{err:?}"
                    );
                    return;
                }
                // 端口被别人抢走了（不是被测行为）：换个端口再来
                Ok(_) => continue,
            }
        }
        panic!("连续 8 次都没拿到空闲端口，无法构造「上游已关闭」的场景");
    }

    #[test]
    fn rejects_oversized_response_headers() {
        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let port = listener.local_addr().unwrap().port();
        thread::spawn(move || {
            let (mut s, _) = listener.accept().unwrap();
            let _ = read_request(&mut s);
            let _ = s.write_all(b"HTTP/1.1 200 OK\r\n");
            // 每行 ~90 字节，累计超过 64 KiB 上限。
            for i in 0..800 {
                let _ = s.write_all(format!("X-Pad-{i}: 0123456789012345678901234567890123456789012345678901234567890123456789\r\n").as_bytes());
            }
            let _ = s.write_all(b"\r\n");
        });
        let req = Request {
            method: "GET".into(),
            target: "/".into(),
            headers: vec![],
            body: vec![],
        };
        let err = forward(port, &req).err().expect("超长响应头应被拒绝");
        assert_eq!(err.kind(), io::ErrorKind::InvalidData);
    }
}
