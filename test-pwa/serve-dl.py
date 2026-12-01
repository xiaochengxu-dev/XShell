#!/usr/bin/env python3
"""XShell v0.3 下载测试服务：静态 test-pwa + /dl/* 反例路由。

用法：
    python test-pwa/serve-dl.py 8788
    在面板里安装 http://127.0.0.1:8788/  （与 /dl/* 同源，便于测 net.fetch / net.download）

路由：
    /dl/status          JSON 探测
    /dl/audio.mp3       正常音频（ID3 + 2MB，支持 Range）
    /dl/big             80MB 音频（支持 Range，测多连接）
    /dl/no-range        慢速、忽略 Range（测续传安全失败）
    /dl/noext           无扩展名音频（验证扩展名归一）
    /dl/redirect        302 → /dl/audio.mp3
    /dl/redirect-evil   302 → 站外（应被壳拒绝）
    /dl/masked.mp3      audio/mpeg 头 + HTML 正文（应 EBADTYPE）
    /dl/short           声明 4096，只发 10 字节（应 EIO short）
    /dl/huge            声明 6GB（应 ETOOLARGE，不读 body）
    /dl/pdf             %PDF
    /dl/png             PNG
    /dl/zip             PK 压缩包（需 archive 类型审批）
    /dl/bin             未知二进制（需 other 类型审批）
    /dl/svg             SVG（活动内容，应拒绝）
    /dl/slow            慢速音频（支持 Range，测暂停/续传）
    POST /dl/echo       回显 body（测 net.fetch POST）
"""

import http.server
import json
import os
import sys
import time

PORT = int(sys.argv[1]) if len(sys.argv) > 1 else 8788
HERE = os.path.dirname(os.path.abspath(__file__))

MP3 = b"ID3\x04\x00\x00\x00\x00\x00\x00" + (b"\xff\xfb\x90\x64" + b"\x00" * 508) * 4096
SLOW = b"ID3\x04\x00\x00\x00\x00\x00\x00" + b"\x00" * (4 * 1024 * 1024)
BIG = b"ID3\x04\x00\x00\x00\x00\x00\x00" + b"\x00" * (80 * 1024 * 1024)
PDF = b"%PDF-1.7\n" + b"0" * 4096 + b"\n%%EOF\n"
PNG = bytes([0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A]) + b"\x00" * 1024
ZIP = b"PK\x03\x04" + b"\x00" * 64
BIN = b"\x00BIN\x00" + b"\x01\x02\x03" * 200
SVG = b"<svg xmlns=\"http://www.w3.org/2000/svg\"><script>alert(1)</script></svg>"


class Handler(http.server.SimpleHTTPRequestHandler):
    protocol_version = "HTTP/1.1"

    def __init__(self, *args, **kwargs):
        super().__init__(*args, directory=HERE, **kwargs)

    def log_message(self, fmt, *args):
        sys.stderr.write("[dl] " + (fmt % args) + "\n")

    # ---- helpers ----
    def _head(self, status, ctype, length, extra=None):
        self.send_response(status)
        self.send_header("Content-Type", ctype)
        self.send_header("Content-Length", str(length))
        for k, v in (extra or {}).items():
            self.send_header(k, v)
        self.end_headers()

    def _send(self, status, ctype, body, extra=None, declared=None):
        self._head(status, ctype, len(body) if declared is None else declared, extra)
        try:
            self.wfile.write(body)
        except (BrokenPipeError, ConnectionResetError):
            pass

    def _redirect(self, location):
        self.send_response(302)
        self.send_header("Location", location)
        self.send_header("Content-Length", "0")
        self.end_headers()

    def _ranged(self, ctype, body):
        """支持 Range 的响应（206 / Content-Range），给续传与多连接用。"""
        rng = self.headers.get("Range")
        total = len(body)
        if rng and rng.startswith("bytes="):
            spec = rng[len("bytes="):].split(",")[0].strip()
            a, _, b = spec.partition("-")
            try:
                start = int(a) if a else 0
                end = int(b) if b else total - 1
            except ValueError:
                start, end = 0, total - 1
            if start >= total or start > end:
                self.send_response(416)
                self.send_header("Content-Range", f"bytes */{total}")
                self.send_header("Content-Length", "0")
                self.end_headers()
                return
            end = min(end, total - 1)
            chunk = body[start : end + 1]
            self.send_response(206)
            self.send_header("Content-Type", ctype)
            self.send_header("Content-Range", f"bytes {start}-{end}/{total}")
            self.send_header("Content-Length", str(len(chunk)))
            self.send_header("Accept-Ranges", "bytes")
            self.send_header("Connection", "close")
            self.end_headers()
            try:
                self.wfile.write(chunk)
            except (BrokenPipeError, ConnectionResetError):
                pass
            return
        self._send(200, ctype, body)

    def do_GET(self):
        path = self.path.split("?", 1)[0]
        if path == "/dl/status":
            body = json.dumps(
                {"ok": True, "service": "xshell-dl", "port": PORT, "routes": 12}
            ).encode()
            return self._send(200, "application/json", body)
        if path == "/dl/audio.mp3":
            return self._ranged("audio/mpeg", MP3)
        if path == "/dl/big":
            return self._ranged("audio/mpeg", BIG)
        if path == "/dl/noext":
            return self._ranged("audio/mpeg", MP3)
        if path == "/dl/no-range":
            # 忽略 Range，慢慢发完整 body：用于验证续传会安全失败（restart）。
            self._head(200, "audio/mpeg", len(MP3))
            try:
                for i in range(0, len(MP3), 64 * 1024):
                    self.wfile.write(MP3[i : i + 64 * 1024])
                    self.wfile.flush()
                    time.sleep(0.08)
            except (BrokenPipeError, ConnectionResetError):
                pass
            return
        if path == "/dl/bin":
            return self._send(200, "application/octet-stream", BIN)
        if path == "/dl/svg":
            return self._send(200, "image/svg+xml", SVG)
        if path == "/dl/redirect":
            return self._redirect("/dl/audio.mp3")
        if path == "/dl/redirect-evil":
            return self._redirect("http://example.com/x")
        if path == "/dl/masked.mp3":
            return self._send(
                200, "audio/mpeg", b"<!doctype html><html><body>not audio</body></html>"
            )
        if path == "/dl/short":
            self._head(200, "audio/mpeg", 4096)
            self.wfile.write(MP3[:10])
            self.close_connection = True
            return
        if path == "/dl/huge":
            self._head(200, "audio/mpeg", 6 * 1024 * 1024 * 1024)
            self.close_connection = True
            return
        if path == "/dl/pdf":
            return self._ranged("application/pdf", PDF)
        if path == "/dl/png":
            return self._ranged("image/png", PNG)
        if path == "/dl/zip":
            return self._send(200, "application/zip", ZIP)
        if path == "/dl/slow":
            total = len(SLOW)
            start, end, status = 0, total - 1, 200
            rng = self.headers.get("Range")
            if rng and rng.startswith("bytes="):
                a, _, b = rng[len("bytes="):].split(",")[0].partition("-")
                try:
                    start = int(a) if a else 0
                    end = int(b) if b else total - 1
                except ValueError:
                    start, end = 0, total - 1
                if start >= total or start > end:
                    self.send_response(416)
                    self.send_header("Content-Range", f"bytes */{total}")
                    self.send_header("Content-Length", "0")
                    self.end_headers()
                    return
                end = min(end, total - 1)
                status = 206
            extra = (
                {"Content-Range": f"bytes {start}-{end}/{total}"} if status == 206 else None
            )
            self._head(status, "audio/mpeg", end - start + 1, extra)
            try:
                for i in range(start, end + 1, 64 * 1024):
                    self.wfile.write(SLOW[i : min(i + 64 * 1024, end + 1)])
                    self.wfile.flush()
                    time.sleep(0.12)
            except (BrokenPipeError, ConnectionResetError):
                pass
            return
        return super().do_GET()

    def do_POST(self):
        if self.path.split("?", 1)[0] == "/dl/echo":
            n = int(self.headers.get("Content-Length", "0"))
            body = self.rfile.read(n)
            out = json.dumps(
                {
                    "received": len(body),
                    "ctype": self.headers.get("Content-Type"),
                    "body": body.decode("utf-8", "replace"),
                }
            ).encode()
            return self._send(200, "application/json", out)
        self.send_error(404)


if __name__ == "__main__":
    srv = http.server.ThreadingHTTPServer(("127.0.0.1", PORT), Handler)
    print(f"Serving {HERE} + /dl/* on http://127.0.0.1:{PORT}/")
    print(f"安装地址: http://127.0.0.1:{PORT}/   （Ctrl+C 退出）")
    srv.serve_forever()
