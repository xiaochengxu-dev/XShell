# 教训（20261202-release-chain）

## 1. Windows PowerShell 5.1 会把「没有 BOM 的 UTF-8 .ps1」按 ANSI(GBK) 解码

`tools/third-party-notices.ps1` 第一次落地是 UTF-8 无 BOM，`pwsh`（7.x）能跑，
但本地 `powershell`（5.1）直接解析失败——中文被按 GBK 解成乱码，字符串里的全角括号变成 `?`，
语法树当场崩。仓库里 `tools/check-exe.ps1` 早就是 UTF-8 **带 BOM**，这正是原因。

**结论**：`tools/*.ps1` 一律存 UTF-8 with BOM（`[System.IO.File]::WriteAllText(path, text,
(New-Object System.Text.UTF8Encoding($true)))`）。写完用前三字节 `ef bb bf` 自查一次。

## 2. `$ErrorActionPreference = 'Stop'` 会把原生命令的 stderr 变成终止错误

`cargo metadata` 会往 stderr 打「Downloading crates ...」这类进度。在 5.1 里，
`& cargo ... | Out-String` 遇到 stderr 就抛 `NativeCommandError`，脚本在第一步就死。
`2>&1` 更糟：ErrorRecord 会混进 stdout，`ConvertFrom-Json` 解析失败。

**结论**：调用原生命令时只取 stdout、单独看 `$LASTEXITCODE`：

```powershell
$lines = & cargo metadata --locked --format-version 1 2>$null
if ($LASTEXITCODE -ne 0) { throw "cargo metadata 失败（退出码 $LASTEXITCODE）" }
```

## 3. PowerShell 的 `>` 重定向在 5.1 是 UTF-16，不是 UTF-8

排查格式漂移时用 `git show HEAD:src/main.rs > x.rs` 得到的是 UTF-16 文件，rustfmt 直接报
`stream did not contain valid UTF-8`，差点把「工具链问题」误判成「源码问题」。

**结论**：要字节精确就用 .NET：`[System.IO.File]::ReadAllText/WriteAllText` 显式指定编码；
`git show` 落盘要么走 `cmd /c "git show ... > file"`，要么直接 `git show` 到变量。

## 4. CRLF 会让 `sha256sum -c` 在 Linux/macOS 上必失败

原来的 `Out-File -Encoding ascii` 写出 CRLF；`sha256sum` 会把行尾 `\r` 当成文件名的一部分，
于是「文件不存在」。发布资产是给跨平台用户校验的，这类细节必须自己先验：
**写完读回最后一个字节，确认是 `0a` 而不是 `0d 0a`**。

## 5. 门禁「看起来在跑」不等于「能过」

`cargo fmt --check` 在 CI 里一直有，但 HEAD 上本来就过不了（9 处漂移）。这类门禁只有
「最近一次真的跑过并绿」才有意义：体检发布链时不要只看 workflow 里写了什么，
要在本地把每段脚本原样跑一遍，拿到 PASS 的输出。
