# 教训（20261130-app-identity）

## 1. GUI 子系统 exe 在 PowerShell 里「不会等」

`xshell.exe` 是 `windows_subsystem = "windows"`。`& .\xshell.exe --version` 在 PowerShell 里
**不会阻塞等待**：输出会晚一拍出现（跑到下一条命令后面），`$LASTEXITCODE` 也是空的。
CI 里如果按 `$out = (& exe --version)` 取版本，会拿到空串。

可靠写法：

```powershell
$outFile = Join-Path $env:TEMP 'version.txt'
Start-Process -FilePath ./target/release/xshell.exe -ArgumentList '--version' `
  -Wait -NoNewWindow -RedirectStandardOutput $outFile
$out = Get-Content $outFile -Raw
```

## 2. `wry` 的剪贴板默认是关的

`WebViewAttributes.clipboard` 默认 `false`（`wry-0.57.4/src/lib.rs:871`），对应 WebView2 的
`SetJavascriptCanAccessClipboard`。应用窗口显式 `.with_clipboard(true)` 了，面板没设 ——
所以「复制诊断信息」会在 `navigator.clipboard.writeText` 处直接失败。面板也要显式打开。

## 3. `.ps1` 必须 UTF-8 with BOM（本机只有 PS 5.1）

无 BOM 的 UTF-8 脚本被 Windows PowerShell 5.1 按 ANSI 解析，中文字符串里的引号字节会「吞掉」
后面的代码，报错还很不像话（`表达式或语句中包含意外的标记“)”`、`字符串缺少终止符`）。
BatteryHub 的所有 `.ps1` 都带 BOM —— 照做。

## 4. 不要用 `Get-Content`/`Set-Content` 改 UTF-8 源码

PS 5.1 的 `Get-Content -Raw` 对无 BOM 的 UTF-8 按 ANSI 解码，`Set-Content -Encoding utf8` 再写回去
= **双重编码**：中文全变乱码，换行也丢。本次就把 `src/build_info.rs` 写坏过一次（已整文件重写）。
改源码只用编辑器/专用工具（本会话用 `write`/`edit`），批量文本替换一律用 `[System.IO.File]::ReadAllText(path, [Text.Encoding]::UTF8)`。

## 5. 构建产物被运行实例锁住时，用独立 target 目录验证

`cargo build --release` 报 `failed to remove …xshell.exe: 拒绝访问` = 有实例正在跑。
先确认是不是自己留的（`Get-CimInstance Win32_Process` 看命令行、`Get-Process` 看启动时间），
再决定结束它；验证阶段可以用 `CARGO_TARGET_DIR=target/verify cargo build --release` 并行推进，
不动对方正在用的产物。

## 6. 并发写同一个工作树

本次实施期间另一个会话在同一仓库改了 `main.rs` / `README.md` / `docs/*`（并提交了 `60de680`）。
做法：动手前把 `main.rs` / `panel.rs` / `README.md` / `Cargo.toml` / `Cargo.lock` 与
`git diff` 快照到 `target/backup-before-appinfo/`；所有改动只做追加式编辑；
提交前用 `git diff HEAD -- src/main.rs | grep '^-'` 逐条确认「删掉的每一行都是我自己要替换的旧代码」。
