# AGENTS.md · XShell 桌面端

> 打开本仓先读这一页。它是 Rust 源码；**打 tag 即发版**：GitHub Release 一发布，webhook 就会通知
> mf01 触发香港同步（秒级；15 分钟 timer 兜底），产物落到 <https://xshell.xiaochengxu.dev/>
> （脚本与 systemd 单元在私有仓 `ops/servers/hk/xshell/`）。页面上的版本 / SHA256 与下载文件始终是同一份字节。
> 产品说明见 [README.md](README.md)。

## 提交前跑什么

```powershell
cargo fmt --check
cargo clippy --locked --all-targets
cargo test --locked --all-targets
powershell -NoProfile -ExecutionPolicy Bypass -File tools/check-exe.ps1
```

最后一条是 **exe 资源门禁**：图标 / 版本信息 / 应用清单 / DPI 声明，缺一项就失败。它直接读 PE 资源目录，
因为构建、测试、clippy 全绿也发现不了「release 产物资源目录 size=0」这种事。

## 版本号与 bridge 轴

- **下一次对外发布目标：0.10.0**。0.9.0 已作为上一版本使用，**不复用**；1.0.0 留到旧回退路径清理、
  新壳稳定运行之后。
- 壳版本：`Cargo.toml` 的 `version` 是唯一真源。`0.MINOR.PATCH`：新增能力 / 权限 / 桥协议 /
  存储 schema / 凭据边界变化升 minor，纯修复升 patch。
- bridge 是独立轴：`src/model.rs::BRIDGE_VERSION`。0.10.0 为 **0.8**（新增 `media.openUrl`，
  `credential.request` 增补 `replace` 语义）；`CAPS.since` 用 bridge 版本，不与壳版本混用。
- 发版必须得到用户明确授权。流程：先升版本 → `cargo fmt --check` / `clippy` / `test` →
  release 构建 → `tools/check-exe.ps1` → 打一次 `v0.10.0` tag。**一个 tag 只发一次**。

## 真源文档

| 改什么 | 看哪 |
|---|---|
| 能力契约、权限模型、app 身份 | [docs/xshell-v0.2-能力契约.md](docs/xshell-v0.2-能力契约.md) |
| 网络出口与文件下载 | [docs/xshell-v0.3-网络出口与文件下载能力设计.md](docs/xshell-v0.3-网络出口与文件下载能力设计.md) |
| 插件（带本机进程）能力 v0.4 | [docs/xshell-v0.4-应用扩展能力.md](docs/xshell-v0.4-应用扩展能力.md) |
| 插件直连 `svc.localhost`（+ 声明式安装）v0.5 | [docs/xshell-v0.5-本机服务直连.md](docs/xshell-v0.5-本机服务直连.md) |
| 插件会话：app → 自己的插件免密（壳签发票据）v0.7 | [docs/xshell-v0.7-插件会话.md](docs/xshell-v0.7-插件会话.md) |
| 插件管理面（开关/重启）与凭据档案 v0.8（计划，含评审） | [docs/xshell-v0.8-插件管理面与凭据档案.md](docs/xshell-v0.8-插件管理面与凭据档案.md) |
| 壳内置插件（凭据 / 腾讯云 COS）与插件归属 v0.9（已实现，随 0.10.0 待发版） | [docs/xshell-v0.9-壳内置插件与云存储.md](docs/xshell-v0.9-壳内置插件与云存储.md) |
| App 配置固定文件、主题 / 插件配置标准 v1（模板与 Schema 在 `assets/`） | [docs/应用配置规范.md](docs/应用配置规范.md) |
| 应用与插件统一方案（壳为真源；壳配置/插件/凭据；App 继承/调用；设计稿，待实施） | [docs/应用与插件统一方案.md](docs/应用与插件统一方案.md) |
| 应用数据、插件与备份同步方案 v1（历史架构与 M1/M2a/M2b/M3 实施记录；架构模型已被统一方案取代） | [docs/应用数据与插件备份同步方案.md](docs/应用数据与插件备份同步方案.md) |
| 下一批规范候选与插件自动备份 / 同步（研究稿，未冻结） | [docs/应用与插件规范研究.md](docs/应用与插件规范研究.md) |
| **写 / 改 / 发插件**（包格式、签名信任、安装回滚、catalog 发布、排错） | [docs/插件开发指南.md](docs/插件开发指南.md) |
| 插件包与签名的设计取舍（为什么这样、还缺什么） | [docs/xshell-v0.6-插件包与签名设计.md](docs/xshell-v0.6-插件包与签名设计.md) |
| 整体设计与实施计划 | [docs/xshell-v0-设计与实施计划.md](docs/xshell-v0-设计与实施计划.md) |
| 自更新（已实现：自动/手动检查、下载校验、确认重启、回滚） | [docs/xshell-自更新设计.md](docs/xshell-自更新设计.md) |
| **深链 `xshell://` 与站点「点一下就装」** | [docs/xshell-深链与在线安装.md](docs/xshell-深链与在线安装.md) |
| 每次提交的记录 | `gits/<YYYYMMDD>-<主题>/`：`summary` / `detail` / `decision-chain` / `lessons` |

## 坑

- **版本号源头是 `Cargo.toml`**；`check-exe.ps1` 会核对 exe 的 ProductVersion 与它一致，防止「tag 对了、资源没编进去」。
- **0.4.1 / 0.5.0 没有自更新客户端**：只能手动下载；从 **0.5.1** 起才有「自动检查 + 手动检查 + 确认重启」
  （托盘「检查更新…」/ `--check-update`）。发版后别指望老版本自己升上来。
- **升级替换用「改名」而不是删除**：Windows 允许给运行中的 exe 改名，所以 `.old` 方案不用等旧进程退出；
  动这块逻辑前先看 `docs/xshell-自更新设计.md` §10–§11 与 `src/update.rs` 的单测。
- 本机只装了 Windows PowerShell 5.1（没有 `pwsh`）：文档里的 `pwsh` 命令要换成
  `powershell -NoProfile -ExecutionPolicy Bypass -File`。
- **别用 PowerShell 5.1 的 `Get-Content`/`Set-Content` 改含中文的文件**：它按 ANSI 读、按 UTF-8 写
  （还会带 BOM），`Cargo.toml` 的 description 与中文注释会被写坏、TOML 直接解析失败（2026-12-05 踩过）。
  改文本用文件编辑工具，或 `[System.IO.File]::WriteAllText($p, $s, (New-Object System.Text.UTF8Encoding($false)))`。
  提交信息同理：`Out-File -Encoding utf8` 会给首行加 BOM，用上面的 `WriteAllText` 写消息文件再 `git commit -F`。
- **构建时 release exe 被运行中的壳占用**：`cargo build --release` 会报「拒绝访问」。把
  `target/release/xshell.exe` **改名**（自更新同款手法）再构建，别去杀用户正在跑的壳。
- **轮询 Actions 用 `gh`**：未认证 REST API 60 次/小时，发版轮询会撞 403（2026-12-05 撞过）。
  `gh run list --workflow release.yml` / `gh release view vX.Y.Z --json ...` 更稳；
  站点侧的验收看 `latest.json` 与 `/xshell.exe` 的 302。
- `target/`、`.screenshots/`、`.trae-html-share-packages/` 已在 `.gitignore`，别硬加进来。
- 改了能力边界（新增权限、新出口）**先改契约文档再改代码**——壳和应用的兼容性靠那份契约，不靠实现。
- **深链 `xshell://` 只预填、不安装**：协议入口把 URL 交给面板安装页，权限审批一步都不能省。
  `HKCU\Software\Classes\xshell` 由每次启动幂等写入（在取单实例锁**之前**，第二实例也会自愈）；
  被别的程序占用时不覆盖。
- **单测不要碰真实管道**：`ipc` 的测试必须用 `xshell-invoke-test-<pid>-<n>`，
  用生产名字会连到本机正在跑的壳（2026-12-03 真撞过：测试 URL 被真壳当外部链接处理掉）。
- **发布顺序：先 `www`，再 `webhook`**：`projects/www.sh` 第 2 步要跑站点仓的
  `tools/check-catalog-manifest.py`；webhook 先推、站点仓还没有该脚本，下一次 www 发布会直接 `wh_die`。
- **图标只有一份源**：`src/icon.rs`（几何 + 配色 + 单测）。改图标 = 改它 →
  `cargo run --example gen_icon` 重出 `assets/xshell.ico` 与 `assets/xshell-{192,256,512,maskable-512}.png`
  + `xshell.svg` → 再把 PNG/SVG 拷到 `xshell-web/assets/` 与 `xshell-test/site/`（那边把 manifest 的 `?v=`
  递增，否则已装应用不换图标）。面板页头 / 关于页品牌标都由 `panel_html()` 注入 `icon::svg_markup()`，
  不要手抄第二份 SVG。口径跟着「匣」家族走：32 网格 / 圆角 7 / 底 `#FF7A45` / 墨 `#14161A` / 笔画 3.2 / 满画布。
  **`svg_markup()` 必须带 `xmlns`**：导出的 `xshell.svg` 在测试台是当独立图片用的（`<img src>`、
  manifest icons），没有命名空间就是破图——内联进 HTML 时看不出问题，单测专门守着这一条。
  口径与居中阈值见 `.github/docs/icon-spec.md`，改完在根仓跑 `node tools/icon-check.mjs`。
- **一个 tag 只发一次**：发布流水线在发布前比对已发布资产的 sha，同 tag 换字节会被拒。
  2026-12-04 踩过：Actions 降级时删 tag 重推，恢复后两次事件各构建一遍（exe 内嵌构建时间），
  同一版本出了两个哈希；处置与教训见 `gits/20261204-release-guard/`。
