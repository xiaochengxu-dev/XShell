# XShell v0

[![CI](https://github.com/xiaochengxu-dev/XShell/actions/workflows/ci.yml/badge.svg)](https://github.com/xiaochengxu-dev/XShell/actions/workflows/ci.yml)
[![License: MIT](https://img.shields.io/badge/license-MIT-blue.svg)](LICENSE)

专注**远程 PWA** 的 Windows 宿主 + 跨源可信能力桥 + 托盘启动器。

> 设计依据：[docs/xshell-v0-设计与实施计划.md](docs/xshell-v0-设计与实施计划.md)（下称「设计文档」）。
> 本仓库是该文档的 **v0 落地实现**：Rust + `tao` / `wry` / `tray-icon` + WebView2 + SQLite。

---

## 它是什么

Windows 传统软件权限过大、到处写注册表、卸载留垃圾。XShell 把 iOS / Android 式的治理方式
搬到桌面：应用只是**远程 PWA**，壳负责**注册、授权、注入会话凭据、校验每次调用、按需清理数据**。

壳**不打包、不签名代码**，只提供四件事：

| 能力 | 说明 |
|---|---|
| 安装 = 注册一条记录 | 只认 URL 加载的远程 PWA，无本地包 |
| 权限 = 声明上限 + 用户批准 | manifest 的 `x_shell.permissions` 是上限，批准不能越界 |
| 会话 = 每次开窗重签 token | token 只回答「你是谁」，**不携带权限** |
| 卸载 = 只删应用本身 | 吊销会话 → 关窗 → 删注册信息与图标；**配置与应用数据默认保留**（可勾选删除），重装后直接可读 |

---

## 实现状态（对应设计文档 §14 路线）

| 阶段 | 内容 | 状态 | 落地位置 |
|---|---|---|---|
| **P0 骨架** | 托盘 + 弹出面板 + 单窗口托管 + 桥握手 | 完成 | `main.rs` / `panel.rs` / `bridge.rs` |
| **P1 注册/安装** | URL 安装 + manifest 解析 + 审批 UI | 完成 | `manifest.rs` / `panel.rs` |
| **P2 权限门禁** | token + 授权表 + `fs.own` 打通 | 完成 | `main.rs`（校验链）/ `core.rs` / `capability.rs` |
| **P3 目录申请** | `fs.dir.request` → `shared/<slug>/` | 完成 | `core.rs` / `panel.rs` |
| **P4 权限管理** | 详情页 + 增删/撤销实时生效 | 完成 | `panel.rs` / `core.rs` |
| **P5 卸载闭环** | 关窗 + 删注册信息 +（可选）清分区 +（可选）删数据 | 完成（2026-12-05 改为默认保留） | `main.rs` / `core.rs` / `panel.rs` |
| **P6 迁移** | 可漫游区抽取 | 未实现（仅按 §5.4 分区存放） | — |

**v0.2（已实现，待手工验收）**：为「音匣 XPlayer」（带桌面歌词的音乐播放器）补四类底座能力 ——
外部目录授权、定点读、媒体流协议、多窗口浮层/事件通道/全局快捷键。
契约见 [docs/xshell-v0.2-能力契约.md](docs/xshell-v0.2-能力契约.md)（§18 有实现偏差登记），
执行计划与落点表见 [docs/xshell-v0.2-实施规划.md](docs/xshell-v0.2-实施规划.md)，
快捷键设计见 [docs/xshell-快捷键设计.md](docs/xshell-快捷键设计.md)，
手工验收见 [docs/verification.md](docs/verification.md) §11。

| 能力 | 状态 | 落点 |
|---|---|---|
| R1 `fs.dir.pick` 外部目录 | ✅ | `core.rs` / `capability.rs` / `db.rs`（`user_version` 迁移） |
| R2 `fs.readRange`（≤4MB） | ✅ | `capability.rs` |
| R3 `media.open` + `music` 协议（206/416/HEAD/OPTIONS） | ✅ | `media.rs`（新） |
| R4 `win.*` 透明置顶穿透浮层 | ✅ | `overlay.rs`（新） / `main.rs`（多窗口） |
| R5 `ev.publish` + `__XSHELL_EV__` | ✅ | `bridge.rs` / `main.rs` |
| R6 `sys.info` → `bridge_version` + `caps` | ✅ | `model.rs` / `capability.rs` |
| R7 审计与配额 | ✅ | `audit.rs` / `core.rs` / 各模块 |
| R8 面板权限/目录/浮层/快捷键管理 | ✅ | `panel.rs` / `main.rs` |
| R9 明确不做（net.proxy / sys.* / 本地包） | 保持 | — |
| R10 全局快捷键（申请 + 冲突检测） | ✅ | `hotkey.rs`（新） / `main.rs` |

验收探针：`xshell-test` 仓的验收控制台 → 侧栏「文件 / 媒体 / 窗口与事件」（歌词浮层页仍是 `site/v02-overlay.html`；安装线上测试台并批准新增三项权限后使用）。

**v0.3（已实现，待手工验收）**：网络出口与文件下载。先关闭 wry 默认的页面下载（页面 `a[download]`
一律拒绝），再提供受策略约束的 `net.fetch` / `net.download`：静态 hosts + 用户运行时批准、
五段检查（URL / 响应 / 魔数 / 落盘 / sha256）、类型白名单（音频 / 视频 / 图片 / PDF）、
面板下载历史与缓存清理。设计见
[docs/xshell-v0.3-网络出口与文件下载能力设计.md](docs/xshell-v0.3-网络出口与文件下载能力设计.md)
（§18 有实现偏差登记），手工验收见 [docs/verification.md](docs/verification.md) §12。

| 能力 | 状态 | 落点 |
|---|---|---|
| `net.download`（流式写盘 + 检查 + 审计） | ✅ | `net.rs`（新） / `main.rs` / `db.rs` |
| 断点续传（`pause` + `resume:true`） | ✅ | `net.rs` / `main.rs` / `db.rs`（v3 迁移） |
| 大文件多连接（`threads`，Range/206） | ✅ | `net.rs` |
| 下载类型审批（`net.types.request`） | ✅ | `main.rs` / `db.rs`（`net_types`） |
| 进度快照（`status` / `list` / `speed_bps`） | ✅ | `main.rs` |
| `net.fetch`（文本 / JSON，≤4MB） | ✅ | `net.rs` / `main.rs` |
| `net.download.cancel` / `net.hosts.request` | ✅ | `main.rs` / `db.rs`（`net_hosts`） |
| 页面自发下载拦截 + `page.download.denied` 审计 | ✅ | `main.rs` / `overlay.rs` |
| 面板：网络主机 / 下载历史 / 缓存 | ✅ | `panel.rs` |
| `media.open` mime 扩到图片 / 视频 / PDF | ✅ | `media.rs` |

验收探针：`xshell-test` 仓验收控制台的「网络与下载」域 + `tools/serve-dl.py`（本地 8788 起服务后安装，逐条覆盖正例与反例）。

文档 §17.2 / §17.3 中的待办也已补齐：

- 桥 API 清单 + 错误码（设计文档 §8.4）
- manifest 权限变更 → 重新审批（`core::update_manifest` + 面板「检查更新」）
- 单实例锁 + 托盘菜单项（打开数据目录 / 关于）
- 审计日志（`<DataRoot>/audit/shell-YYYYMMDD.jsonl`）
- 开机自启（设计文档 §17.2-3）：托盘 / 面板「开机自动启动」开关，只写 `HKCU\...\Run`

**v0.4 – v0.5.3（已实现，细节以各文档为准）**：

| 能力 | 状态 | 真源 |
|---|---|---|
| 插件（带本机进程）`svc.*`（壳只做开关 + 转发） | ✅ 0.4 | [docs/xshell-v0.4-应用扩展能力.md](docs/xshell-v0.4-应用扩展能力.md) |
| 插件直连 `svc.localhost`（bridge 0.5：页面可达 + 声明式安装） | ✅ 0.5 | [docs/xshell-v0.5-本机服务直连.md](docs/xshell-v0.5-本机服务直连.md) |
| 定时 manifest 更新检查 + 面板「插件」 | ✅ 0.4.1 | [docs/verification.md](docs/verification.md) §15 |
| 插件包 `.xplugin`、Ed25519 签名、撤销列表、`pkg.*`、插件目录 | ✅ 0.5（P0–P2） | [docs/插件开发指南.md](docs/插件开发指南.md)、[docs/xshell-v0.6-插件包与签名设计.md](docs/xshell-v0.6-插件包与签名设计.md) |
| 壳自更新（检查 / 下载校验 / 确认重启 / `.old` 回滚） | ✅ 0.5.1–0.5.2 | [docs/xshell-自更新设计.md](docs/xshell-自更新设计.md) |
| 深链 `xshell://` 一键在线安装（站点按钮 → 面板预填 → 审批） | ✅ 0.5.3 | [docs/xshell-深链与在线安装.md](docs/xshell-深链与在线安装.md) |

**v0.9（本地实现，未发版）**：插件归属与壳内置插件。

- 面板插件页按「壳内置 / 共享插件 / 专有插件」分组；共享插件的 service 不再被列到每个 App 名下。
- 壳内置 **凭据管理** 与 **腾讯云 COS**：每个 App 可绑定不同桶，App 通过 `storage.*` 只访问
  自己的 `apps/<app_id>/` 前缀；凭据不出壳。
- 壳状态备份 / 恢复：元数据 + App 固定配置 `config.json`（规范见
  [docs/应用配置规范.md](docs/应用配置规范.md)；敏感字段先剥离，恢复时合并、保留本地凭据值）；
  不含凭据值、未声明的 App 私有数据和目录授权；声明 `backup.data` 的插件数据可按
  manual/auto 进入。备份默认建议专用 COS 凭据档案，也可按用户要求复用已有 App 档案和桶
  （共享模式，隔离性降低）；快照带 HMAC 来源签名，支持自动快照（默认关闭）、
  自动检查其他设备新快照（只提示）与面板删除。
- 专有插件支持包内 `service`（带本机进程）；bridge 升到 0.6。

真源：[docs/xshell-v0.9-壳内置插件与云存储.md](docs/xshell-v0.9-壳内置插件与云存储.md)。

**v0.10（本地实现，未发版；bridge 0.8）**：页面凭据、媒体代理与音匣插件密钥迁移。

- 页面凭据索引 / Windows 凭据管理器；`credential.*` 加上 `credential.request` 的 token 替换。
- 服务侧 COS 网关按 App 前缀隔离；xdrive 已声明 `cos_gateway.prefix`，旧数据复制迁移、保留原件。
- `media.openUrl` 远程媒体代理（DB 只存模板与凭据引用），播放/封面 URL 不再带明文。
- 音匣插件 `secret` 字段迁入壳；旧壳能力不足时回退 `secrets.json`。
- 旧 `storage_bindings` 启动时迁到连接覆盖，运行时不再回退；旧备份仍可恢复并自动迁移。

真源：[docs/应用与插件统一方案.md](docs/应用与插件统一方案.md) 与
[docs/xshell-v0.9-壳内置插件与云存储.md](docs/xshell-v0.9-壳内置插件与云存储.md)。

---

## 架构

```text
┌─────────────────────────────────────────────────────────┐
│ 渲染层  每个 App 一个 WebView2（主框架注入桥 + session_token）│
└───────────────▲─────────────────────────┬───────────────┘
                │ 桥调用（带 token）        │ 注入 / 导航守卫 / 权限请求
┌───────────────┴─────────────────────────▼───────────────┐
│ 壳内核   窗口·托盘·注册表·§7.3 校验链·审计               │
└───────────────▲─────────────────────────┬───────────────┘
                │                          │
     shell.db（注册表/权限/窗口配置）     Data Root（App 私域与授权目录）
```

### 数据布局

```text
<DataRoot>/
├── apps/<app_id>/data|tmp      # App 私有目录（安装时由壳创建并授权）
├── shared/<slug>/              # 申请型共享目录（壳创建后授权）
├── webview/<app_id>/           # 每个 App 独立 WebView2 分区（本机绑定）
├── audit/shell-YYYYMMDD.jsonl  # 审计日志（保留最近 30 天）
└── shell.db                    # 注册表 / 权限表 / 目录授权 / 窗口配置
```

壳自身配置（与 Data Root 解耦）：`%APPDATA%\XShell\config.json`。

### 模块

| 文件 | 职责 |
|---|---|
| `src/main.rs` | 事件循环、托盘、窗口生命周期、§7.3 校验链、导航守卫、权限处理器 |
| `src/core.rs` | 安装/卸载/更新、权限与目录授权、「能力 → 权限」映射、审计埋点 |
| `src/capability.rs` | 已授权后的实际执行；`cap-std` 句柄级隔离与路径校验 |
| `src/bridge.rs` | 注入脚本（主框架判据、不可写入口）与信封解析 |
| `src/panel.rs` | 壳本地页：应用网格、安装审批、更新审批、权限详情、主题 / 拖拽改尺寸 |
| `src/layout.rs` | 面板摆放（四边任务栏 / 工作区收敛 / 拖拽改尺寸）与无边框客户区修正 |
| `src/icon.rs` | 程序内绘制的托盘 / 品牌图标（圆角品牌橙底 + 深墨 `>_`，超采样抗锯齿；ico / 站点 PNG / 面板 SVG 都从这里出） |
| `src/manifest.rs` | manifest 拉取/解析（含 `<link rel="manifest">` 发现）、版本门槛、体积上限 |
| `src/db.rs` | SQLite 持久层（含级联删除） |
| `src/paths.rs` | Data Root / 配置目录布局 |
| `src/autostart.rs` | 开机自启：`HKCU\...\Run` 读写与路径自愈（仅当前用户，无需管理员） |
| `src/audit.rs` | 追加写 JSONL 审计与按天保留 |
| `src/model.rs` | 数据模型与内置权限清单（`SHELL_VERSION` 是发布版本的单一出口） |
| `src/build_info.rs` | 构建信息（commit / 构建时刻 / profile / 目标平台）、`--version` / `--help` 文本、诊断信息拼装 |
| `src/console.rs` | GUI 子系统下挂接父控制台，让 `--version` 能在终端里看到输出 |
| `build.rs` | 构建元数据 + exe 资源（图标 / 版本信息 / 应用清单） |
| `examples/gen_icon.rs` | 从 `src/icon.rs` 渲染 `assets/xshell.ico`（9 个尺寸，供 build.rs 编进 exe） |
| `src/util.rs` | origin 解析、相对路径归一化、slug 校验、token/hash/base64 |

### 应用信息 / 版本 / 发布

- **版本单一真源**：`Cargo.toml` 的 `version` → `model::SHELL_VERSION` → `--version`、面板「关于」页、
  `sys.info.shell_version` 三处完全一致；manifest 的 `x_shell.min_shell_version` 也按它比较。
- **构建信息**：commit、提交日期、构建时刻（UTC）、profile、目标三元组由 `build.rs` 在编译期写入
  `cargo:rustc-env`，`src/build_info.rs` 用 `env!()` 读出来——运行期不读文件、不跑 git，
  exe 报的就是它自己被构建时的事实，能直接对上 GitHub 的 tag 与 CI 记录。
- **exe 资源**：`build.rs` 生成 `.rc` → Windows SDK `rc.exe` → 图标 + VERSIONINFO（en-US / zh-CN 两份
  描述，资源管理器按系统语言自选）+ 应用清单（comctl32 v6、`PerMonitorV2`、`longPathAware`、
  Win10/11 声明、`asInvoker`）。找不到 `rc.exe` 只警告不失败（源码构建仍可用），发布由
  `tools/check-exe.ps1` 拦截。
- **图标资产**：`assets/xshell.ico` 不是手画的，是 `cargo run --example gen_icon` 从 `src/icon.rs`
  的同一份设计稿渲染出来的（16–256 共 9 个尺寸，小尺寸 BMP + 128/256 PNG，约 73 KB）。
- **关于页**：托盘「关于 XShell」/ 面板「更多 → 关于 XShell」都进面板内的关于页：图标、版本、
  提交、构建时间、目标平台、Data Root / 配置 / 审计路径、开机自启、许可证、仓库，
  外加「复制诊断信息」「打开数据目录」「打开仓库」。

![关于页](docs/screenshot-about.png)

---

## 安全模型（对应设计文档 §7.3 / §8.3 / §11）

每次桥调用都必须通过完整校验链，**缺一即拒**：

1. `token` 合法且未失效（窗口关闭 / 卸载即失效）；
2. 调用来源 `origin` == 该 App 注册的 `origin`；
3. 调用窗口 == token 绑定的窗口实例；
4. 目标能力属于**当前**授权表（每次现查，撤销实时生效）；
5. 参数落在目录授权作用域内（`grant_id` + 归一化相对路径 + `cap-std` 句柄隔离）。

补充防线：

- **导航守卫**：主框架尝试跳离注册 origin 时直接取消导航并审计（`NavBlocked`）。
- **仅主框架持有桥**：WebView2 会把初始化脚本注入子框架，注入脚本用
  `window.top === window.self` 兜底，跨源 iframe 拿不到 `window.__XSHELL__`。
- **token 不外露**：引导脚本内部持有 token，`window.__XSHELL__` 冻结且不含 token 字段。
- **权限处理器默认拒绝**：`notify` / `clipboard` 之外（相机、麦克风、定位、MIDI…）一律 `Deny`。
- **路径规则**：拒绝 `..`、盘符、UNC、保留设备名（含 `NUL.txt`）、ADS（`:`）、结尾点/空格、控制字符。
- **体积上限**：单次读写 32MB；manifest 与图标各 4MB。

错误码（设计文档 §8.4.3）：`EAUTH` / `EPERM` / `EROFS` / `EINVAL` / `ENOENT` / `ETOOLARGE` /
`EUNSUPPORTED` / `EIO`。

---

## 桥协议 v0.1（摘要）

页面侧入口：

- App 窗口：`window.__XSHELL__.call(cap, args) → Promise`
- 壳本地页：`window.xshellHost.call(cmd, args) → Promise`

线路格式：

```text
App → 壳   { __xshell__: 1, id, token, cap, args }
壳 → App   window.__XSHELL__._resolve(id, ok, data, code, msg)
壳页 → 壳 { __xshell_shell__: 1, id, cmd, args }
壳 → 壳页 window.xshellHost._resolve(id, ok, data, code, msg)
```

能力与命令的完整清单见设计文档 §8.4.1 / §8.4.2。`args.dir` 一律是 **grant_id**，
`args.rel` 是可省略的相对路径（`fs.list` 省略即列出授权根；显式传空串视为非法）。

---

## 构建与运行

环境：Windows 10/11 + WebView2 Runtime + Rust 1.88+（edition 2024）。

```powershell
cargo run                 # 调试运行
cargo build --release     # 产物 target/release/xshell.exe（体积优先配置）
cargo test                # 单元测试
cargo clippy --all-targets
cargo fmt --check

cargo run --example gen_icon   # 改了 src/icon.rs 后重新生成 assets/xshell.ico（产物要一起提交）
powershell -File tools/check-exe.ps1 -Path target/release/xshell.exe   # exe 资源门禁
.\target\release\xshell.exe --version   # 版本 + commit + 构建时间 + 目标平台 + 桥协议版本 + 仓库
.\target\release\xshell.exe --help
```

首次启动会要求选择 **Data Root**（默认 `%USERPROFILE%\XShellData`）；之后壳常驻托盘，
左键点击托盘图标打开面板，菜单里可安装应用、打开数据目录、清理卸载残留（「其他数据…」）、看「关于」页。

**开机自动启动**：托盘右键菜单或面板「更多」里的「开机自动启动」开关，勾选后写
`HKCU\Software\Microsoft\Windows\CurrentVersion\Run`（只影响当前用户，不需要管理员、不建计划任务），
命令行为 `"<exe>" --autostart`。

- 登录拉起时全程静默：不弹首启目录选择框；若已有实例在跑则直接退出，不会再弹「已在运行」。
- Data Root 在登录瞬间还没就绪（外置盘 / 网络盘）时会等约 10 秒；仍不可用就放弃本次启动，
  等你手动启动时再走选择流程。
- 路径自愈：`config.json` 记录期望状态，每次启动比对一遍命令行，exe 换了目录会重写注册表值。
- 在「任务管理器 → 启动」里禁用本项后，壳不会覆盖该禁用状态（Run 值还在，只是被系统标记为禁用）。

面板交互（参考系统开始菜单）：

- **自适应摆放**：读取托盘所在显示器的工作区与任务栏所在边（上 / 下 / 左 / 右），
  面板始终贴任务栏内侧弹出，并收敛到工作区内；自动隐藏任务栏时按「离托盘最近的屏幕边」判断。
  高 DPI、窄屏下会按可用空间收缩，内容区滚动。
- **图标**：圆角品牌橙底 `#FF7A45` + 深墨终端提示符 `>_`（不再用字母 X，避免被误读为关闭 / 错误），
  与「匣」家族（墨匣 / 音匣 / 云匣 / XUI）同一套几何（32 网格、圆角 7、笔画 3.2、满画布）。
- **可调整大小**：拖面板上 / 下 / 左 / 右边缘或四角改尺寸；贴任务栏的一侧作为锚定边，
  松开后尺寸写入 `config.json`。默认 400×580（逻辑像素），最小 320×360，也可在
  「更多 → 面板尺寸」选择紧凑 / 标准 / 宽敞。
- **窗口按钮**：页头右上角是「最小化 / 最大化·还原 / 关闭」（与音匣标题栏同一套图标与尺寸）。
  最小化与关闭都只把面板收进托盘，**托盘图标始终保留**（真正退出在托盘右键菜单）；最大化 / 还原也可双击标题区，
  收进托盘时先退出最大化，下次打开仍是贴边的小面板。
- **拖动与收起**：拖标题区移动面板；点击外部 / `Esc` / 再次点托盘图标收起。
- **颜色**：深色 / 浅色 / 跟随系统（持久化）；右键空白区或页脚「更多」打开壳菜单。
- **托盘右键菜单**：按任务栏所在边向工作区内侧展开（底部任务栏时向上弹），不会压住任务栏或托盘图标。
- **开机自动启动**：托盘菜单 / 面板「更多」里的勾选开关（只写当前用户 `HKCU\...\Run`，细节见上文）。
- **键盘**：`Ctrl+F` 搜索、`Ctrl+N` 安装、方向键在图标间移动、`Enter` 打开、
  `Shift+F10` / 菜单键打开应用右键菜单。

---

## 验收测试台（独立仓 `xshell-test`）

测试台不再放在本仓：它是公开站点，按产品站的方式发布，**正式身份是 https + 子域、没有端口**。

```powershell
# 本地预览（只用于改页面时看一眼；验收请用线上）
powershell -NoProfile -ExecutionPolicy Bypass -File ..\xshell-test\tools\serve.ps1    # http://127.0.0.1:8789/
# v0.3 下载反例（/dl/* 需要能造畸形响应，只能本地跑）
python ..\xshell-test\tools\serve-dl.py 8788
```

- 线上：<https://xshell-test.xiaochengxu.dev/>（反例 origin：`xshell-test-evil.xiaochengxu.dev`）
- 源码与说明：<https://github.com/xiaochengxu-dev/xshell-test>
- 装法：面板「安装应用」→ 填线上地址 → 批准 manifest 里的权限；逐条预期见
  [docs/verification.md](docs/verification.md)。

改测试台页面要改的是 `xshell-test` 仓的 `site/`；发布流水线会注入 build-id 换 SW 缓存名
（本地预览停在 `dev`，手改页面时自己改 `site/sw.js` 的 `VERSION`）。

验收清单与逐条预期见 [docs/verification.md](docs/verification.md)。

---

## 自更新（v0.5.1+）

- **自动**：启动 3 分钟后查一次 <https://xshell.xiaochengxu.dev/latest.json>，之后每 24h；**只查清单，不下载**。
- **手动**：托盘右键 →「检查更新…」；或 `xshell.exe --check-update`（打印结果，脚本可用）。
- **升级**：确认下载 → 只下 `versionedUrl`（≤64 MiB）→ 校验 size + sha256 → 再确认「立即重启升级」
  → 新版本自改名 `.old`、拷贝自身、拉起新进程；启动时 `update::recover()` 自愈回滚。
- **首次必须手动一次**：`v0.4.1` / `v0.5.0` 没有更新客户端，要先去站点下一次；从 `v0.5.1` 起才会自动收到更新。
- 边界与取舍见 [docs/xshell-自更新设计.md](docs/xshell-自更新设计.md) §10–§11。

## 发布流程

**打 tag 就是发版**，之后不用再手动跑任何东西：

1. 改 `Cargo.toml` 的 `version`（唯一真源；`--version`、关于页、VERSIONINFO 都跟着走）；
   如果新增能力或改变能力语义，同时升 `BRIDGE_VERSION`，并在 `CAPS.since` 里写 bridge 版本；
2. 本地先把流水线的门跑一遍：`cargo fmt --check`、`cargo clippy --locked --all-targets`、
   `cargo test --locked --all-targets`；
3. `git tag v0.5.2` → `git push --tags`；
   （打 tag 前先退出正在运行的 XShell：`target/release/xshell.exe` 被占用时构建会拒绝覆盖）
   **一个 tag 只能发一次**：重跑同一 tag 会被发布门禁拒掉（exe 内嵌构建时间，两次构建哈希不同，
   见 `docs/xshell-自更新设计.md` §10–§11 与 2026-12-04 的 `gits/20261204-release-guard`）。
4. `.github/workflows/release.yml`（**只有 tag 才发版**）：tag 与 `Cargo.toml` 版本一致 →
   格式 / clippy / 单测 → 构建（`SOURCE_DATE_EPOCH` = 该提交时间 + msvc `/Brepro`，
   同一提交重跑出同一份字节）→ 资源门禁（图标 / 版本信息 / 清单 / ProductVersion）→
   `--version` 自检（版本 + commit + bridge + repo）→ `SHA256SUMS.txt`（LF + 无 BOM，
   linux/macOS 上 `sha256sum -c` 可直接用）→ `THIRD-PARTY-NOTICES.txt`（缺原文即失败）→
   发 GitHub Release → **把资产拉回来复核哈希**。
5. **站点自动跟上（两条路，都不用手动）**：
   - **秒级**：GitHub 的 `release` 事件 → `webhook.xiaochengxu.dev` → mf01 的 worker 跑
     `projects/xshell-release.sh`，只做「触发香港同步 + 验证线上确实切到该 tag」
     （二进制不跨公网搬，下载/校验/落盘都在香港）；
   - **兜底**：香港的 systemd timer 每 15 分钟自己拉一次 GitHub Release 的
     `xshell.exe` + `SHA256SUMS.txt`，校验后原子替换 `/xshell.exe` 并重写 `latest.json`
     （脚本与 systemd 单元在私有仓 `ops/servers/hk/xshell/`）。
   两条路都是幂等的，页面上的版本 / SHA256 与下载文件永远是同一份字节。
6. 手动 `workflow_dispatch` **只构建并上传产物，不发布**：ref 不是 tag，发布那一步会跳过——
   用它在分支上先验「构建 + 门禁」这一段，不会把分支名当 tag 发出去。
7. 发布资产：`xshell.exe` + `SHA256SUMS.txt` + `THIRD-PARTY-NOTICES.txt` + `LICENSE`。

> 想强制立刻同步一次：`ssh hk 'systemctl start xshell-sync.service'`，
> 或在服务器上看 `journalctl -u xshell-sync`；站点发布链路断了不会影响 GitHub Release 本身。

`.github/workflows/ci.yml` 在每次 push / PR 上跑 `fmt --check`、clippy、单测、release 构建、
**exe 资源门禁**、`--version` 自检与第三方许可清单自检——正是为了拦住 v0.1 那类
「构建全绿但产物没有图标和版本信息」的漏检。workflow 里的 action 一律钉在 commit SHA 上
（浮动 tag 可被上游改写），由 `.github/dependabot.yml` 每周提升级 PR。

---

## 与设计文档的偏差（v0 有意为之）

1. **安装/更新审批在托盘面板内完成**，而非独立的居中模态窗口（§9.2）：两者都是壳本地页，
   安全边界一致；面板复用一套 `xshellHost` 命令路由。
2. **每个 App 独立 WebView2 `UserDataFolder`**（§10.2 的备选方案）：换取「一个应用一个存储分区」，
   卸载时可整目录删除或整目录保留（2026-12-05 起默认保留，见 §4.3），代价是内存底噪更高。
3. **跨源导航直接拦截**（§8.3 的「可阻止」选项）：因此 OAuth 等需要跨源跳转的流程在 v0 不适用；
   文档 §15 已将类似流程列为开放问题。
4. **开机自启选 `HKCU\...\Run`**（§17.2-3）：身份是「当前用户登录」，免管理员、不建计划任务，
   因此做不到「开机即运行（未登录）」；用户可在「任务管理器 → 启动」单独禁用它。命令行带
   `--autostart`，登录拉起时静默。
5. **外链 Data Root 之外的既有目录**（如 `D:\Music`）未实现，参见设计文档 §15-1。

---

## 已知限制

- 离线能力完全依赖站点自身的 Service Worker，壳不落地资源。
- **更新检查节奏**：启动 5 分钟后一次、之后每 24h 一次（只拉 manifest，不打扰）；需要重新审批时在面板应用图标上打强调色点，
  不会自动弹窗。强制立即检查走右键「检查更新」（只在那个磁贴上转圈，结果就地显示）；多个应用一起检查走
  「更多 → 全部更新…」的「更新」页：逐行进度，遇到新增权限会停在那一行等「审阅」（批量不绕过审批）。
- **插件（带本机进程，`svc.*`）**：面板里只能「停止 / 忘记」；启动权始终在应用手里（只有它带回与用户确认一致的参数 hash 才能拉起）。
- 远程 PWA 在 WebView2 中的 SW / 存储清理粒度已按每 App 独立分区规避，但未做跨版本回归实测。
- `sys.*` 仍为占位权限；`net.proxy` 在 v0.3 退役，由 `net.fetch` / `net.download` 取代。
- 页面自发下载（`<a download>` / blob）在 v0.3 起一律被壳拒绝，应用需改用 `net.download`。
- 下载类型：音频 / 视频 / 图片 / PDF / 文本默认允许；压缩包与其它非可执行文件需
  `net.types.request` 审批；可执行 / 脚本 / HTML-SVG 永远拒绝。不做 MOTW、不自动打开文件。
- 断点续传只走单连接；暂停的多连接下载恢复时从连续完成前缀继续（多连接续传留 P2）。
- 开机拉起时若 Data Root 不可用（外置盘 / 网络盘）、或从没选过 Data Root，本次启动会被跳过且不弹框；
  手动启动时会重新走目录选择流程。
- **应用窗口图标**：v0.2 起用安装时缓存的 manifest PNG 设置窗口图标（`png` 解码 → `tao::window::Icon`），
  失败回退 exe 图标；SVG/WebP 暂不支持。
- **无边框主窗口的尺寸拖拽**：v0.2 增补 `win.chrome {action:"start_resize", direction}`（8 方向，走 tao `drag_resize_window`），
  网页侧用 8 个透明边缘热区触发；浮层窗口仍是固定尺寸（`win.set` 只能改位置/可见性）。
- **深链协议 `xshell://`**：每次启动会幂等写入 `HKCU\Software\Classes\xshell`（免管理员），
  卸载 = 删掉这个键；若该协议已被别的程序占用，壳**不会**覆盖（启动日志会给提示），
  站点上的按钮此时退化为「复制安装地址」。深链只预填安装页，权限仍要用户逐项批准。
  注册表指向**当前在跑的那个 exe**：换了构建（例如临时跑 `target\release` 的开发构建）它会跟着改，
  启动一次正式版即自愈。
- **自更新只从 0.5.1 起有**：0.4.1 / 0.5.0 没有更新客户端，那些用户只能手动下载新版。
- **无代码签名**：公开的 exe 未做 Authenticode 签名，首次运行会看到 SmartScreen「未知发布者」提示；
  发布资产提供 `SHA256SUMS.txt`（LF，`sha256sum -c SHA256SUMS.txt` 可直接校验）。
- **第三方许可清单**：`THIRD-PARTY-NOTICES.txt` 由 `tools/third-party-notices.ps1` 在发布时生成，
  只统计 Windows 构建真正链接的依赖（164 个左右），许可原文按内容去重归并；`webview2-com*`
  这类包里没带 LICENSE 文件的，从 `tools/notices-fallback/` 兜底。缺任何组件的许可原文，
  发布流水线直接失败。

---

## 许可

MIT，见 [LICENSE](LICENSE)。
