# 应用身份 + 版本 + 发布链路（detail）

## 1. `build.rs`（新）

两件事，**都不引第三方构建依赖**：

### 1.1 构建元数据（跨平台）

```text
cargo:rustc-env=XSHELL_GIT_COMMIT=<short sha>   # git rev-parse --short HEAD
cargo:rustc-env=XSHELL_GIT_DIRTY=<0|1>          # git status --porcelain 非空
cargo:rustc-env=XSHELL_GIT_DATE=<YYYY-MM-DD>    # git log -1 --format=%cs
cargo:rustc-env=XSHELL_BUILD_TIME=<UTC ISO8601> # 构建时刻
cargo:rustc-env=XSHELL_BUILD_PROFILE=<debug|release>
cargo:rustc-env=XSHELL_BUILD_TARGET=<triple>
```

- 取不到 git（源码 zip、`cargo install`、机器没装 git）时全部退化成 `unknown` / `0`，**构建不失败**。
- `cargo:rerun-if-changed` 额外声明 `.git/logs/HEAD`、`.git/HEAD`：否则提交后源码没变，Cargo 不会重建，
  exe 里会留着上一次构建的 commit。
- 构建时刻用 Howard Hinnant 的 `civil_from_days` 自己算（+20 行），不引时间库。

### 1.2 Windows 资源（仅 `windows-msvc`）

`.rc` 生成 → `rc.exe /fo <res>` → `cargo:rustc-link-arg=<res>`：

```text
1 ICON "assets/xshell.ico"
1 24   "<OUT_DIR>/xshell.manifest"        # RT_MANIFEST
1 VERSIONINFO                             # FILEVERSION/PRODUCTVERSION 4 段
    StringFileInfo: 040904B0(en-US) + 080404B0(zh-CN) 两块
    VarFileInfo: Translation 0x0409,1200  0x0804,1200
```

- `find_rc()`：先看 `RC` 环境变量，再按 `%ProgramFiles(x86)%\Windows Kits\10\bin\<版本>\<arch>\rc.exe`
  从高到低找（本机实测有 3 个 SDK 版本，都不在 PATH）。
- 失败策略：`rc.exe` 缺失 / 图标缺失 / 写文件失败 → `cargo:warning=…`，**不失败**。
  源码构建仍可用；CI 与 release 用 `tools/check-exe.ps1` 拦。
- `Comments` 塞构建戳（`commit=…, built=…`）：属性页直接能看到这个 exe 是哪次构建的，支持成本最低。
- 清单内容：comctl32 v6 + `PerMonitorV2` + `longPathAware` + Win10/11 `supportedOS` + `asInvoker`。
  DPI 声明比 `tao` 运行时的 `SetProcessDpiAwarenessContext` 更早生效 —— 单实例提示框、首启 Data Root
  选择框都弹在 `EventLoop::new` 之前，没有清单时会被系统 DPI 虚拟化。

## 2. 图标资产 `assets/xshell.ico` + `examples/gen_icon.rs`（新）

- 尺寸：16 / 20 / 24 / 32 / 40 / 48 / 64 用 **BMP 段**（32bpp BGRA 自底向上 + AND 掩码全 0），
  128 / 256 用 **PNG 段**（`png` crate 真压缩）。全用 BMP 要 363 KB（光 256 就 263 KB）；实测 74,639 B。
- 为什么生成而不是手画：图标设计固化在 `src/icon.rs`（还有 4 个像素级单测），手画等于复制一份设计稿。
  生成器用 `#[path = "../src/icon.rs"] mod icon;` 复用同一份代码；放 `examples/` 是为了
  `cargo build --release` 不会多出一个 `gen-icon.exe`。
- 验证：`LoadImageW` 对 16/32/48/128/256 全部成功；`ExtractAssociatedIcon` 从最终 exe 取出的就是品牌 `>_`。
- 注意：`System.Drawing.Icon.ToBitmap()` 不支持 PNG 段（报「请求的范围扩展超过了数组的结尾」），
  这是 .NET 的限制，不是 ICO 的问题 —— 用 `LoadImageW` 验证才准。

## 3. 版本单一真源

```rust
// src/model.rs
pub const APP_NAME: &str = "XShell";
pub const SHELL_VERSION: &str = env!("CARGO_PKG_VERSION");   // 原 "0.1"
```

三个出口保持一致：`--version`、面板 footer（由壳注入）、`sys.info.shell_version`；
manifest 的 `x_shell.min_shell_version` 仍走 `version_ge` 数值比较，应用里写 `"0.1"` 照样被 `0.1.0` 满足。

`src/build_info.rs`（新）：`COMMIT / COMMIT_DATE / BUILD_TIME / PROFILE / TARGET / LICENSE / REPO`，
以及 `version_text()` / `help_text()` / `diagnostics(facts)`。
`dirty()` 是**函数不是 const**：edition 2024 的常量求值不允许对 `&str` 做 `matches!`（E0015）。

## 4. CLI：`--version` / `--help`

- 在 `main()` 最前面处理，**早于单实例锁与 Data Root 选择**：否则「只想看版本」会抢锁、
  甚至弹「XShell 已在运行」。
- release 是 `windows_subsystem = "windows"`（没有 stdout）：`src/console.rs` 先看当前 std 句柄是否可用
  （被重定向到管道/文件就原样保留），否则 `AttachConsole(ATTACH_PARENT_PROCESS)` + 重绑 `CONOUT$/CONIN$`；
  都失败才退化成 `rfd::MessageDialog`。`XSHELL_CLI_NO_DIALOG=1` 时只打印不弹框（CI 用）。

## 5. 关于页（面板内）

- 数据流：`Shell::sys_info()` → `show_panel()` 之后推 `window.xshellPanel.showAbout(json)`；
  同一份 JSON 也是 `shell.info` 的返回值（此前面板从未调用过这个命令）。
- 诊断块由 Rust 侧 `build_info::diagnostics()` 拼装（字段口径只维护一处），JS 只负责展示与复制。
- 面板 WebView 显式 `.with_clipboard(true)`：`wry` 的 `WebViewAttributes.clipboard` 默认 `false`
  （`wry-0.57.4/src/lib.rs:871`），不打开 `navigator.clipboard.writeText` 直接失败。
  复制失败时退到 `execCommand('copy')`，再失败就把文本摊进只读 `<textarea>`（不静默失败）。
- 入口：托盘「关于 XShell」→ 打开面板并停在关于页；面板「更多 → 关于 XShell」走同一路径
  （`shell.about` 语义从「弹框」改为「进页」）。`Esc` / 返回箭头从关于页回列表，且不误调 `install.cancel`。
- 「打开仓库」= `shell.open_repo`，只允许打开 `build_info::REPO` 这一个编译期常量，不做通用 `open_url`；
  打开方式用 `ShellExecuteW`（不会像 `cmd /c start` 那样闪控制台）。

## 6. 门禁与流水线

- `tools/check-exe.ps1`：直接解析 PE 资源目录（不信任 `VersionInfo`），断言
  ICON / VERSION / MANIFEST / FileVersion / ProductName=XShell / CompanyName 非空，可选 `-ExpectedVersion`。
  只用 `[System.IO.File]` / `[BitConverter]`，兼容 Windows PowerShell 5.1 与 pwsh 7。
- `ci.yml`：fmt → clippy → test(--all-targets) → build release → 资源门禁 → `--version` 自检 → artifact。
- `release.yml`：tag↔`cargo metadata` 版本一致性 → fmt/test/build → 资源门禁 → `SHA256SUMS.txt` → gh-release。
- `--version` 自检**必须** `Start-Process -Wait -RedirectStandardOutput`：GUI 子系统进程不会被
  PowerShell 的 `& exe` 等待，输出会晚一拍、`$LASTEXITCODE` 为空。

## 7. 验收证据（本机实测）

```text
$ tools\check-exe.ps1 -ExpectedVersion 0.1.0
资源类型 : GROUP_ICON, ICON, MANIFEST, VERSION
PASS × 7                                        → 0 项失败
对 vitaltray.exe 复跑                            → FAIL ProductName + exit 1
(Get-Item xshell.exe).VersionInfo                → 全字段非空，Comments 带 commit/built
xshell.exe --version                             → 7 行（版本/commit/日期/时刻/profile/target/repo）
cargo test --all-targets                         → 78 passed
面板预览（深色/浅色 400×580）                     → 无溢出；复制成功提示；Esc 回列表
```

## 8. 未做（留给后续）

- `THIRD-PARTY-NOTICES.txt` + `tools/gen-notices.ps1` + CI 门禁（**公开分发前必须补**：
  `rusqlite` bundled SQLite、`rustls`、`wry` / `tao` / `tray-icon` 等）；
- 应用窗口按 App 自定义图标（任务栏 / Alt+Tab 目前统一是 XShell 图标）；
- 应用内「检查更新」（GitHub Releases API）；
- 代码签名（SmartScreen 首次运行仍提示未知发布者）。
