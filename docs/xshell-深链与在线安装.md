# XShell 深链与在线安装（`xshell://`）· 计划与设计

> 状态：**已实现并发布（v0.5.3，2026-12-03）**｜代码：`src/protocol.rs` + `src/ipc.rs` + `main.rs`/`panel.rs` 接线；
> 站点侧：`www/tools/gen-app-pages.py`、`www/assets/{detail,site}.js`、`www/tools/check-catalog-manifest.py`。
> 读者：壳侧实现者、站点（www）维护者、评审者。
> 关联：`docs/xshell-自更新设计.md`（`latest.json`，已实现）、站点仓 `xiaochengxu-dev/www` 的
> `catalog.json`（应用目录，已上线）、`webhook/projects/www.sh`（发布流水线与门禁）。

## 0. 背景：为什么只剩这件事

2026-12-02 的判断是「壳没有深链、没有商店、没有自更新」。20 小时后（v0.5.2）复盘的结论：

| 当时 | 现在 | 证据 |
|---|---|---|
| 没有自更新 | **已有**：`latest.json` + sha256 + `.old` 回滚 | `src/update.rs`、`docs/xshell-自更新设计.md` |
| 没有商店 | **应用目录已上线**：`www.xiaochengxu.dev/catalog.json` + 详情页 + 复制安装地址 | `www/catalog.json`、`www/tools/gen-app-pages.py` |
| 没有深链 | 当时确实没有（第二实例弹「已在运行」后退出）→ **本版本补齐**（见 §8，v0.5.3 已发布） | `src/protocol.rs` / `src/ipc.rs` |

所以本计划只做**剩下那一件**：把站点上的「复制地址 → 切到壳 → 粘贴」压成「点一下就装」。
其余（目录、版本、商店）明确不做，理由见 §1。

## 1. 目标 / 非目标

**目标**

- 站点（`www.xiaochengxu.dev`）详情页 / 首页卡片点「在 XShell 中安装」→ 壳弹出面板、切到安装页、
  预填 URL、自动拉 manifest → 用户逐项批准 → 装完。
- 已运行的壳收到第二次点击时**不重开进程**，由命名管道转交给现有实例。
- 没装壳 / 老壳未注册协议时，**复制安装地址**的旧路径必须仍然可用（渐进降级）。

**非目标**

- 不做壳内商店 / 浏览 / 搜索：目录归站点，壳只认一个 URL。
- 不做版本管理：应用永远最新（远程部署）；`catalog.json` 里的 `minShellVersion` 只用于展示。
- 不做静默安装：深链**只预填**，权限审批一步都不能省（唯一授权点仍是安装页）。
- 不做「已装应用→直接打开」：留给后续（见 §6 待定）。
- 不发版：本次只落代码与文档，版本号在发版时再升。

## 2. 契约

### 2.1 URI 格式

```
xshell://install?url=<percent-encoded https URL>
```

- scheme 固定 `xshell`，authority 固定 `install`；多余参数一律忽略。
- `url` 必须是 `https:`；`http:` / `file:` / UNC / 非 URL 一律拒绝（`EINVAL`）。
- 长度 ≤ 2048 字符。
- 站点的规范安装地址 = `catalog.json` 里每个应用的 `manifest` 字段（manifest URL，
  壳 `manifest::fetch_manifest` 支持直接吃 manifest URL，见 `src/manifest.rs`）。

### 2.2 注册表（仅 HKCU，不需要管理员）

```
HKCU\Software\Classes\xshell
  (默认)            = "URL:XShell 安装链接"
  URL Protocol      = ""
  shell\open\command = "<exe 绝对路径>" --url "%1"
```

- 每次启动**幂等写入**：exe 换目录后自愈（与开机自启 `autostart::sync` 同一思路）。
- **不覆盖别人的协议**：若该键已存在且 command 指向别的程序，则跳过注册并打日志（不劫持）。
- 清理：删除该键即彻底卸载（写进 README 已知限制）。

### 2.3 命令行

| 参数 | 行为 |
|---|---|
| `--url <xshell://…>` | 协议入口。也接受直接给 `https://` 地址（脚本 / 调试用） |
| `--version` / `--help` / `--check-update` / `--apply-update` | 不变，优先级最高（不抢锁） |

第二个实例：若带 `--url` → 通过命名管道转交给第一个实例，**静默退出**；
不带 `--url` → 行为不变（弹「XShell 已在运行」）。

### 2.4 进程间通信

- 管道名：`\\.\pipe\xshell-invoke-<sha256(config_dir) 前 16 位 hex>`（按用户隔离，不会串）。
- 首实例：后台线程 `CreateNamedPipeW` 循环，读到一条 UTF-8 URL 即投递事件。
- 第二实例：`CreateFileW` 重试 ≤3s（覆盖首实例还在启动的窗口），失败回退到「已在运行」对话框。
- 单条消息上限 2 KiB；超长/非 UTF-8 直接丢弃并审计。

### 2.5 壳内行为

1. 校验 → 去重（同一 URL 10s 内忽略）→ 审计 `install.deeplink`。
2. `show_panel` + 切到安装页、预填地址、自动 `install.fetch`。
3. 面板未加载完成时不能丢事件：壳保存 `pending_external`，面板启动后主动 `panel.ready` 取走；
   已加载则直接推送 `onExternalInstall`。

### 2.6 站点契约（www）

- `catalog.json` 结构不变；`manifest` 字段成为唯一「规范安装地址」。
- **一致性检查规则（审核后定稿）**：catalog 的 `permissions` 是「给用户看的子集」，
  不要求与 manifest 相等，只要求 **⊆**（多写一个 manifest 没声明的权限才算错）；
  `minShellVersion` 只比 manifest 里**有值**的情况，必须相等（manifest 没写 = 不设门槛，catalog 写了只作展示）。
- 详情页 CTA：主按钮「在 XShell 中安装」→ `xshell://install?url=<manifest>`；次按钮「复制安装地址」。
- 首页卡片：同样的主/次分工（`data-xshell` / `data-install`）。
- 安装说明三步改为：点按钮 → 浏览器询问「打开 XShell」→ 在壳里逐项批准。
- `inShell`（站点被壳打开）时不弹协议，提示「在面板里安装」。

## 3. 实施步骤

**A. 站点（零壳改动）**

- A1 `www/tools/gen-app-pages.py`：详情页与卡片按钮、安装说明文案（生成物，改生成器）。
- A2 `www/assets/detail.js` / `site.js`：协议优先 + 复制兜底 + `inShell` 分支。
- A3 `www/tools/check-catalog-manifest.py`：拉每个应用的 manifest，比对
  `x_shell.permissions` ↔ `catalog.permissions`、`x_shell.min_shell_version` ↔ `catalog.minShellVersion`，
  不一致即失败（防「目录写了 A、应用实际要 B」的静默漂移）。
- A4 `webhook/projects/www.sh` 第 2 步调用 A3（该仓是私有发布仓，改完等下一次作业生效）。

**B. 壳（一次发版）**

- B1 `src/protocol.rs`：注册 / 反注册 / URI 解析与校验 + 单测（键名可注入，测试不碰真键）。
- B2 `src/ipc.rs`：管道名、发送、服务线程 + 单测（进程内往返）。
- B3 `src/main.rs`：`--url` 解析、第二实例转发、`UserEvent::ExternalUrl`、协议自愈注册、
  管道启动、`panel.ready` 命令、审计。
- B4 `src/panel.rs`：`onExternalInstall(url)` + 启动时 `panel.ready` 兜底。
- B5 `src/build_info.rs`：`--help` 增加 `--url`；`Cargo.toml` 加 `Win32_System_Pipes` feature。

**C. 文档与验收**

- C1 本文 §7 补「实现说明」；README「已知限制」补注册表键与清理方式。
- C2 `docs/verification.md` 增手动验收清单（见 §4）。

## 4. 验收

自动化（提交前必跑，见 AGENTS.md）：

```powershell
cargo fmt --check
cargo clippy --locked --all-targets
cargo test --locked --all-targets
powershell -NoProfile -ExecutionPolicy Bypass -File tools/check-exe.ps1
```

单测覆盖：URI 解析（合法 / http / file / 缺参 / 超长 / 非法 percent）、管道往返、注册表命令行拼装。

手动（需真机，写进 verification）：

| 场景 | 期望 |
|---|---|
| 站点详情页点「在 XShell 中安装」 | 壳弹面板 → 安装页已预填 → 自动拉到 manifest |
| 壳已在运行时再点 | 不重开进程；面板切到安装页 |
| 同 URL 10 秒内连点 | 只处理一次 |
| 未装壳点按钮 | 浏览器无反应/提示；「复制安装地址」路径仍可用 |
| `xshell://install?url=http://…` | 拒绝并审计 |
| 删除 `HKCU\Software\Classes\xshell` 后启动壳 | 下次启动自动写回 |
| 已有别的程序占用 `xshell` 协议 | 壳不覆盖，日志提示 |

## 5. 风险

| 风险 | 处置 |
|---|---|
| 任意网页可唤起面板（骚扰） | 只预填、不安装；同 URL 去重；审计 `install.deeplink`；审批仍是唯一授权点 |
| 注册表写入被策略锁定 | 注册失败只 `eprintln` + 审计，不影响启动（与自启同一策略） |
| 第二实例在首实例启动窗口内发送 | 发送端重试 3s，超时回退旧对话框 |
| 站点按钮在壳内页面点击 | `inShell` 分支改为「在面板里安装」提示 |
| 发布流水线依赖应用站点在线 | 每个 manifest 请求 8s 超时；失败即拒发布（宁可挡住，不静默放行） |

## 6. 待定 / 后续

- 「已安装的应用点安装 → 直接打开」：需要按 origin 反查 app_id，属于另一件事。
- 深链不止安装：`xshell://app/<id>?path=` 需要 manifest 里声明 `x_shell.deep_links` 白名单，
  等安装路径稳定后再议。
- 卸载清注册表：壳没有卸载器（单文件 exe），先靠文档；将来若有卸载流程再加。

## 7. 审核记录（实施前自审，2026-12-03）

按「可用性 / 安全性 / 闭环性 / 生命周期」四维审了一遍，改了 9 处，其中 1 处是**已经发生的真实问题**。

### 7.1 审核发现的真实漂移（不修就会被新门禁挡住）

线上实测（2026-12-03）：

| 应用 | catalog.json 声称 | manifest 实际 | 结论 |
|---|---|---|---|
| music-player | 0.2；9 项权限 | 0.2；11 项（多 `pkg.read`/`pkg.install`） | 子集关系，OK |
| netdisk | **0.3**；2 项权限 | **0.5**；3 项（多 `svc.local`） | **漂移**：老壳按 catalog 以为能装，实际会被 manifest 门槛拒绝 |
| markdown-editor | 0.2；4 项 | 0.2；4 项 | 一致 |
| ui | 0.0；0 项 | 无 `x_shell` | 展示值，允许 |

→ 处置：本次把 netdisk 的 catalog 条目改成 `minShellVersion: "0.5"` 并补 `svc.local`，
同时把 A3 的门禁接上，防止再次漂移。

### 7.2 计划本身的修改

| # | 问题 | 处置 |
|---|---|---|
| F1 | `--url` 若进 `handle_cli()` 会早退，首实例永远装不上 | `--url` 不进 `handle_cli`，只在单实例锁**之后**处理 |
| F2 | 面板还没加载完就 `push_panel`，事件会丢 | 壳存 `pending_external`，面板启动后 `panel.ready` 主动取走；已加载则直接推送 |
| F3 | 可能劫持别人的 `xshell` 协议 | 写之前读 `shell\open\command`：不是本程序写的就跳过并记日志 |
| F4 | 管道在 Data Root 之后才启动，首实例首启时可能收不到 | 发送端重试 3s，超时回退旧「已在运行」对话框（记为已知限制，不改启动顺序） |
| F5 | 卡片按钮换成协议后，未注册协议时点击「无反应」 | 卡片：协议 + 同时复制 + toast 提示；详情页：主按钮协议 + 明确「复制安装地址」 |
| F6 | 站点自身在壳里打开时点协议会递归唤起 | `inShell` 分支改为提示「在面板里安装」 |
| F7 | 权限相等比较会误伤（catalog 是子集） | 规则改为子集比较 + 版本仅在 manifest 有值时比较 |
| F8 | 去重窗口没定义会被脚本刷 | 同 URL 10s 去重 + 每秒最多 1 次外部唤起（壳侧限流） |
| F9 | 本次改代码会顺手改版本号，和「不发版」冲突 | 版本号不动，发版时统一升 |
| F10 | （实施后真机发现）协议写在 `Shell::new` 里，而第二实例拿到锁就退出、根本走不到建壳 → 用户第一次点按钮时注册表还是空的，浏览器把 `xshell://…` 当搜索词 | 注册挪到 `main()` 取锁**之前**，任何一次启动（含第二实例）都会自愈 |

### 7.3 审核后仍保留的风险

- 同机其他用户理论上能连管道（默认 pipe ACL），只能触发「预填 + 面板弹出」，不能安装。
- 站点发布门禁依赖应用站点在线：manifest 拉不到就拒发布（宁可挡住，不静默放行）。

## 8. 实现说明（v0.5.2 基线上落地，2026-12-03）

| 计划项 | 落点 |
|---|---|
| 协议注册 / 解析 / 校验 | `src/protocol.rs`（`register` / `parse_arg` / `parse_install_uri` / `validate_https`） |
| 单实例转交 | `src/ipc.rs`（`spawn_server` / `send`，管道名 = `sha256(config_dir)` 前 16 位） |
| 命令行入口 | `src/main.rs`：`extract_external_arg()`（锁之前解析，不进 `handle_cli`） |
| 事件与面板 | `UserEvent::ExternalUrl` → `on_external_url()` → `panel.onExternalInstall()` |
| 早到链接 | `Shell::pending_external` + 面板启动时 `host('panel.ready')` 主动取走 |
| 审计 | `install.deeplink`（成功记 `url`；拒绝记 `rejected`；去重/限流记 `deduped`/`throttled`） |
| 站点按钮 | `www/tools/gen-app-pages.py` 生成 `data-link` / `data-xshell`；`detail.js` / `site.js` 协议优先 + 复制兜底 |
| 一致性门禁 | `www/tools/check-catalog-manifest.py`，由 `webhook/projects/www.sh` 第 2 步调用 |

**与计划的偏差（有意为之）**

1. 除 10s 去重外，另加**全局限流 1 次/秒**：任何网页都能唤起面板，不设上限就是弹窗炸弹。
2. `--url` 除深链外**也接受裸 https 地址**：脚本 / 调试不必先拼 URL 编码。
3. **不提供 `--unregister` CLI**：`protocol::unregister()` 留了实现，但壳没有卸载器，README 写「删键即卸载」。
4. 管道监听在 Data Root 之后启动：首实例「第一次启动且正在弹目录框」时收不到转交，
   发送端 3s 超时后回退旧对话框（已知限制，不改启动顺序）。
5. 站点两种入口的兜底方式不同：详情页 = 主按钮唤起 + 独立「复制安装地址」；
   首页卡片 = **先复制再唤起**（卡片太挤，塞不下第二个按钮）。

**注册时机（真机踩过）**：在 `main()` 里、取单实例锁**之前**登记，不是建壳时。浏览器点深链总会先拉起
一个新进程，而第二实例拿到锁后立即退出——把注册放在 `Shell::new` 里，用户第一次点按钮时注册表仍是空的，
浏览器只会把 `xshell://…` 当搜索词（两个浏览器表现一致）。

**真机验收**：见 [verification.md](verification.md) §17（自动断言 + 10 条手动场景 + 注册表核对）。

**发布（2026-12-03）**：`v0.5.3` → Release → 香港同步；线上 `latest.json` = 0.5.3、
`/xshell.exe` 302 → `/dl/xshell-0.5.3.exe`（4,515,328 B）。已实测：注册表写入、
浏览器唤起（Chrome/Edge 都会先问一次）、第二实例管道转交（审计里
`install.deeplink` 与 `install.fetch` 同毫秒落地）。剩余手动场景（去重 / 限流 / 被占用不覆盖等）
按 §17.2 逐条走一遍即可。

**本次未做**：版本号未动（发版时统一升）；已装应用点安装 → 直接打开；`xshell://app/<id>` 应用内深链。
