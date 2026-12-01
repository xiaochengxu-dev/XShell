# XShell v0.2 实施规划（壳侧）

> 状态：**已按本计划实施**（2026-12-01，v0.2.0；实现与偏差见契约 §18，
> 变更记录见 `gits/20261201-xshell-v0.2/`）。§4 的任务表保留原编号，用于对照与复核。
> 读者：实现者（下一个 session）、评审者。
> 定位：**执行计划**。契约在 `docs/xshell-v0.2-能力契约.md`（下称「契约」），本文回答
> 「现状到底缺什么、按什么顺序改、改哪个文件哪个函数、怎么验」。
> 状态：draft-2 ｜ 依据：`src/*` 与本机 `wry-0.57.4` / `tao-0.37.3` / `cap-std-4.0.3` 源码核对
> 目标应用：音匣 XPlayer（`D:\work\xiaozhai-dev-music-player`），M1 = 直读曲库 + 播放 50MB FLAC，
> M2 = 桌面歌词浮层。

---

## 0. 结论先行

1. **你列的 P1/P2 清单是准的**，但 v0.2 需求文档里有 **7 处与当前依赖实测不符**（§1.3），
   照它直接写代码会在 R3/R4 上返工。
2. **真正的第一件事不是 R1，而是两个 spike**（S1 自定义协议 + 媒体 Range、S2 透明浮层）。
   这两个不确定项各自能让一整条路径返工，且都只需半天。
3. **R4（浮层）的工作量 ≈ R1+R2+R3 之和**：不是「再加一个窗口」，而是把
   `Shell.apps: HashMap<String, AppWindow>` 的单窗口模型改成「app → 多窗口」，
   并解决 wry 每窗口新建 environment 的问题（§2 ADR-4）。
4. **快捷键不在 v0.2 需求文档里**（R1–R9 无此项），是本轮新增的 R10；
   好消息是 `windows-sys` 已能覆盖（`RegisterHotKey`），坏消息是 **tao 0.37.3 没有全局快捷键模块**，
   必须自己接 `WM_HOTKEY`（§2 ADR-7）。
5. 全量约 **16–19 人日**；P1 约 7–8 人日、P2 约 8–9 人日、P3 约 1–2 人日（§8）。

---

## 1. 现状核实

### 1.1 已实现（对照契约「0.1 基线」）

| 事实 | 证据 |
|---|---|
| 能力执行集中在 `capability::execute`，9 个 cap | `src/capability.rs:64` |
| `fs.dir.request` 是特例，走 `core::dir_request`（壳建 `shared/<slug>/`） | `src/core.rs:447`、`:481` |
| 单次 IO ≤32MB，结果 base64/utf8 全量回包 | `src/capability.rs:17`、`:134` |
| 结果回传靠 `evaluate_script` 拼 JS（大 payload 会卡页面） | `src/bridge.rs:144`、`src/main.rs:1114` |
| 一 app 一窗口：`apps: HashMap<String, AppWindow>` | `src/main.rs:158`、`:1651` |
| 每 app 独立 `WebContext`（独立 WebView2 分区） | `src/main.rs:1695` |
| 会话表 `token → (app_id, origin, window_id)`，IPC 先查 token 再比窗口 | `src/main.rs:1738`、`:1531` |
| 导航守卫只允许注册 origin 与 `about:blank` | `src/main.rs:1812` |
| WebView2 权限处理器只放行 `notify` / `clipboard` | `src/main.rs:1820` |
| DB 只有 `CREATE TABLE IF NOT EXISTS`，**无版本机制** | `src/db.rs:24` |
| `dir_grants` 六列，无绝对路径 | `src/db.rs:46` |
| `REQUESTABLE_PERMS` 六项，白名单驱动安装过滤 | `src/model.rs:19`、`src/manifest.rs:264` |
| 审计 `Audit::record(event, app_id, detail)`，30 天保留 | `src/audit.rs:26` |

### 1.2 缺口（对照契约目标）

| 契约 | 现状 | 结论 |
|---|---|---|
| `fs.dir.pick` | 无；所有 grant 收敛在 Data Root（`is_within` 兜底） | 缺 |
| `fs.readRange` | 无；只有整读 `fs.read` | 缺 |
| `media.open` + `music` 协议 | 全仓无 `custom_protocol` 字样 | 缺 |
| `win.*` | 单窗口，无 `WindowId → app` 反查 | 缺（含重构） |
| `ev.publish` | 只有壳 → 面板的 `push_panel`，无壳 → App 推送 | 缺 |
| `sys.info.caps` | `sys.info` 回包无 `bridge_version`/`caps` | 缺 |
| `hotkey.*` | 全仓无热键相关代码 | 缺（新增） |
| 面板权限/目录/浮层管理 | `apps.perms` 只回 6 项 + dirs；无 `root_kind`/`display_path`；无浮层入口 | 缺 |

### 1.3 对 v0.2 需求文档的 7 处修正（**必读，避免返工**）

| # | 文档说法 | 实测 | 影响 |
|---|---|---|---|
| C1 | `music://` 页面真实地址是 `https://music.localhost/...` | wry 默认改写为 **`http://`**；要 https 必须 `with_https_scheme(true)`（`wry-0.57.4/src/lib.rs:1902`、`custom_protocol_workaround.rs:21`） | 播放器是 HTTPS PWA，`http://` 媒体 URL 会被当混合内容 → 必须显式开 https，否则 R3 直接不通 |
| C2 | 自定义协议只要返回 206 就行 | `<audio>` 是 no-cors 取，但 `fetch()` + Web Audio 需要 CORS 头与 `OPTIONS` | 不加 CORS 头，波形/分析类功能（以及某些站点逻辑）会失败 |
| C3 | 「wry 有 `with_asynchronous_custom_protocol`」 | 属实（`lib.rs:1140`），但 handler 在 webview 线程；读 50MB 必须在工作线程 | 直接读盘会卡整个窗口 |
| C4 | 「tao `with_skip_taskbar(true)` 即可不进 Alt+Tab」 | tao 用 `ITaskbarList::DeleteTab`（`platform_impl/windows/window.rs:1555`），**不设** `WS_EX_TOOLWINDOW` | 验收项「Alt+Tab 看不到浮层」会失败，必须补 `SetWindowLongPtrW` |
| C5 | 「浮层用 `win.set{click_through}` 可运行时切」 | tao 运行时只有 `Window::set_ignore_cursor_events`（`src/window.rs:1331`），builder 无此项；`set_skip_taskbar` 是 `pub(crate)` | 穿透可切、skip_taskbar 只能在建窗时定 —— 契约里 `win.set` 的可改字段要收窄 |
| C6 | 浮层「再建一个 WebView 就行」 | wry 每个 `WebViewBuilder` **新建 environment**（`webview2/mod.rs:145`）；同 UDF 多 environment 有失败风险 | 必须 `.with_environment(首窗口.environment())`（`lib.rs:2370` 有访问器） |
| C7 | 需求文档未提快捷键 | tao 0.37.3 **没有**全局快捷键模块（`lib.rs` 导出里无 `global_shortcut`） | 用 `RegisterHotKey` + `WM_HOTKEY` + `EventLoopBuilderExtWindows::with_msg_hook`（`tao platform/windows.rs:87`）自建，见 R10 |

另外两处**非代码**问题：

- v0.2 文档在**播放器仓库**（`D:\work\xiaozhai-dev-music-player\docs\`），壳仓库 `docs/` 里没有；
  本文与契约放进壳仓库后，两边要互相引用（避免「契约在 A、实现在 B」）。
- v0.2 文档的行号引用（`main.rs:1531` / `core.rs:424` / `capability.rs:64`）目前**仍然准确**，
  但 `main.rs` 已 2090 行、`panel.rs` 59KB —— 本版必须**新开模块**，不能再往 main 里堆（§2 ADR-1）。

---

## 2. 架构决策（ADR）

每条记「选了什么 / 为什么不选另一条 / 后悔了怎么退」。

### ADR-1 新增三个模块，主文件只保留接线

- **决策**：`src/media.rs`（协议 + 句柄表 + Range 解析）、`src/overlay.rs`（浮层窗口与样式）、
  `src/hotkey.rs`（RegisterHotKey 封装）。`main.rs` 只加：`UserEvent` 变体、`dispatch_panel`
  分支、窗口生命周期接线。
- **理由**：`main.rs` 2090 行里已有托盘/面板/安装/窗口/审计五套逻辑；再塞协议 handler 与
  窗口样式，review 成本会失控。协议 handler 天然是「纯函数 + 一次 IO」，能单测。
- **回退**：模块内部用 `pub(crate)` 暴露最小面；若发现要穿太多参数，退化为 `media::Handler`
  结构体持有 `Core` 引用。

### ADR-2 `bridge_version` 独立成常量

- **背景**：上一次变更的 ADR-1 明确「v0 阶段只保留发布版本一个轴」。
- **决策**：现在**拆轴**：`model::BRIDGE_VERSION: &str = "0.2"`，`SHELL_VERSION` 不动。
- **理由**：`sys.info.caps.since` 表达的是「协议能力引入于哪版桥」，用发布版本表达会出现
  「0.2.0 加了 cap、0.2.1 只是修 bug」时 `since` 语义漂移；且应用只按 `caps` 判断，
  轴一拆就不会再有人拿 `shell_version` 做能力判断。
- **退路**：若坚持单轴，`since` 写发布版本（`"0.2.0"`）也能跑，只是解释成本更高。

### ADR-3 外部目录的 grant 仍用 `dir_grants`，不新建表

- **决策**：加 `root_kind` + `host_root` 两列；`rel_path` 对外部 grant 置空/占位，
  解析时按 `root_kind` 分支。
- **理由**：撤销、审计、级联删除、面板列举全部复用现成 SQL；新建表要把这些逻辑抄一遍。
- **代价**：`DirGrant` 结构体新增两个字段，所有构造点（`core.rs:185`、`:391`、`:505`、
  `capability.rs` 测试夹具）都要填 —— 用 `..Default::default()` 不适用于本项目风格，
  直接在 `DirGrant::own()/shared()/external()` 三个构造器里收口。
- **回退**：若外部目录字段继续膨胀（如 per-grant 配额），再拆 `external_grants` 表。

### ADR-4 浮层复用首窗口的 WebView2 environment

- **决策**：`AppWindow` 保存 `environment: ICoreWebView2Environment`（建主窗口后取
  `webview.environment()`），浮层 builder 调 `.with_environment(env.clone())`。
- **理由**：wry 默认每 webview 新建 environment；同一 UserDataFolder 上多 environment 是
  WebView2 文档明确警告的失败面（`wry web_context.rs:42-44` 引用了官方说明）。
- **代价**：`AppWindow` 多一个字段；wry 的 `ICoreWebView2Environment` 类型来自
  `webview2-com`（wry 的公开依赖），本项目要 `use wry::...` 转出，或直接存
  `Arc<...>`。
- **退路**：若类型穿不出去，退化方案是「主窗口 + 浮层**同时**建」（两个 builder 在同一函数内
  各建 environment，但要接受两个浏览进程）；**不推荐**，内存与 cookie 同步都会变复杂。

### ADR-5 media 句柄落 SQLite

- **决策**：`media_handles` 表（契约 §5.4），TTL 滑动续期。
- **理由**：卸载 App 时 `ON DELETE CASCADE` 直接清干净，符合「零残留」；句柄数 ≤64/app，
  表永远很小。纯内存方案在壳崩溃后留下「孤儿 id」，而 DB 方案重启即失效（都能接受），
  但 DB 方案还能让面板显示「正在播放的文件」。
- **回退**：若写放大明显（播放时每 Range 都 UPDATE 一次续期），改成「内存 LRU + 启动时清表」，
  契约不变（TTL 是语义，不规定存储）。

### ADR-6 `fs.dir.pick` 在独立线程弹框

- **决策**：IPC handler 里投 `UserEvent::PickRequest{app_id}`，事件循环里 `thread::spawn`
  调 `rfd::FileDialog::pick_folder()`，结果再 `proxy.send_event(UserEvent::PickDone{...})`。
- **理由**：`rfd` 的同步 API 会阻塞调用线程；在事件循环线程上弹 30 秒 = 整个壳假死
  （托盘、面板、其它 App 都没响应）。
- **约束**：`PickDone` 回来时**必须复查** session 仍存在（用户可能在对话框开着时关了窗口），
  否则丢弃结果并审计 `dir.pick.cancel{reason:"session_gone"}`。

### ADR-7 全局快捷键用 `RegisterHotKey`，不用钩子、不用 SMTC

- **决策**：`hotkey.rs` 封装 `RegisterHotKey(hwnd=null, id, MOD_NOREPEAT|mods, vk)`，
  `WM_HOTKEY` 通过 `EventLoopBuilderExtWindows::with_msg_hook` 截获，再转成 `UserEvent::Hotkey`。
- **理由**：`RegisterHotKey` 是系统支持的**合作式**机制：只拿你声明的组合、不吞其它输入、
  不需要管理员、不需要低层键盘钩子（钩子会被反作弊/安全软件盯上）。
- **不选**：键盘钩子（`WH_KEYBOARD_LL`）—— 全局吞键、杀软误报、性能差；
  SMTC（`GlobalSystemMediaTransportControlsSession`）—— 那是**媒体键**的道路，
  由 Chromium 的 MediaSession 自己接，壳不该抢。
- **代价**：`RegisterHotKey` 是**线程绑定**的，必须在事件循环线程注册/注销；
  组合被占用时只能失败返回（`ERROR_HOTKEY_ALREADY_REGISTERED = 1409`），
  没有「抢占」手段 —— 所以契约里有 `ECONFLICT` 与面板可改键。
- **回退**：若某些组合（如含 IME 的）注册失败率高，把默认组合换成 `Ctrl+Alt+<字母>`，
  并在面板提示「被占用，换一个」。

### ADR-8 媒体键不接管

- **决策**：`MediaPlayPause` / `MediaNextTrack` 等**不由壳注册**；播放器页面用
  `navigator.mediaSession`（Chromium 会桥到 Windows SMTC）。
- **理由**：媒体键归属由系统按「当前媒体会话」仲裁，壳硬注册会跟浏览器/其它播放器打架，
  且用户预期是「谁在放歌，媒体键控制谁」。
- **风险**：WebView2 里 MediaSession → SMTC 的链路需要在 spike S4 里确认一次；
  若不通，壳只提供「全局快捷键」作为替代，不承诺媒体键。

---

## 3. 落点表（改哪个文件 / 哪个函数）

> 「现有」列的行号是当前工作树（commit `07ce05f`）的位置，改动后必然漂移，**以函数名为准**。

### 3.1 模型与持久层

| 文件 | 现有 | 改动 |
|---|---|---|
| `src/model.rs` | `BASELINE_PERMS:16`、`REQUESTABLE_PERMS:19`、`DirGrant:51`、`WindowPref:66` | 加 `BRIDGE_VERSION`、`CAPS` 注册表、`CapDescriptor{name,since,perm}`；`REQUESTABLE_PERMS` 加 `fs.dir.external`/`win.overlay`/`hotkey.global`；`DirGrant` 加 `root_kind`/`host_root` + 三个构造器；新增 `OverlayPref`、`MediaHandle`、`HotkeyBinding` 结构 |
| `src/db.rs` | `migrate:24`、`dir_grants` DDL:46、`add_dir_grant:240`、`list_dir_grants:249`、`find_dir_grant_by_label:291`、`remove_dir_grant:312` | 引入 `PRAGMA user_version`：`0 → 1` 事务内 `ALTER TABLE dir_grants` + 建 `media_handles`/`overlay_prefs`/`hotkey_bindings`；迁移前备份 `shell.db.bak-v<old>`；`DirGrant` 读写补两列；新增 `media_*`/`overlay_*`/`hotkey_*` CRUD；`list_dir_grants` 支持按 `root_kind` 过滤 |

### 3.2 业务与门禁

| 文件 | 现有 | 改动 |
|---|---|---|
| `src/core.rs` | `app_call:424`、`dir_request:481`、`perm_for_cap:543`、`perm_views:67`、`audit_args:554`、`set_perm:318`、`update_manifest:224` | `app_call` 增加 `fs.dir.pick` / `media.*` / `win.*` / `ev.publish` / `hotkey.*` 分支（协议类不经过 `app_call`，只经过 `media.open` 换 id）；`perm_for_cap` 改由 `CAPS` 派生；`perm_views` 增加三项；`audit_args` 白名单加 `offset`/`len`/`name`/`path`/`accelerator`/`action`/`topic`；`set_perm` 撤销 `win.overlay`/`fs.dir.external` 时要级联关浮层/失效句柄（回调到 main） |
| `src/capability.rs` | `MAX_IO:17`、`execute:64`、`resolve:276`、`require_rw:307` | `execute` 加 `fs.readRange`（Seek+take）；`resolve` 按 `root_kind` 分支：外部用 `open_ambient_dir(host_root)`、不查 `is_within`；`fs.dirs`/`sys.info` 的 dirs 加 `root_kind`；新增 `MAX_RANGE = 4MB` |
| `src/manifest.rs` | `REQUESTABLE` 过滤:264、`XShellExt:40` | 无需改代码（白名单来自 `REQUESTABLE_PERMS`）；测试补一条：声明 `fs.dir.external` 不再进 `unknown_perms` |

### 3.3 桥与窗口

| 文件 | 现有 | 改动 |
|---|---|---|
| `src/bridge.rs` | `app_bootstrap_js:16`、`shell_host_js:63`、`app_result_js:144` | 注入脚本加 `__XSHELL_EV__` 可覆盖占位（`defineProperty(writable:true)`）；新增 `event_js(topic, data, meta)`（走 JSON 序列化，不拼字符串） |
| `src/main.rs` | `UserEvent:68`、`AppWindow:115`、`Session:138`、`Shell:145`、`on_panel_ipc:1104`、`dispatch_panel:1118`、`on_app_ipc:1531`、`open_app:1651`、`close_app:1767`、`uninstall:1789` | `UserEvent` 加 `PickRequest/PickDone`、`Hotkey`、`OverlayClose`；`AppWindow` 改造为 `AppHost{ main: AppWindow, overlays: HashMap<String, OverlayWindow>, environment }`，`Shell.apps` 改成 `HashMap<String, AppHost>`；`sessions` 增加 `window_key`（`main`/`overlay:<name>`）；新增 `WindowId → (app_id, window_key)` 映射供 `ev.publish` 与 `win.*` 校验；`open_app` 里为每个 app 注册 `music` 协议与初始 hotkey；`close_app` 先关浮层再关主窗、注销 hotkey、失效 media 句柄；`dispatch_panel` 加 `apps.check_dir`、`win.list`、`win.control` |
| `src/main.rs`（新接线） | — | 事件循环 builder 加 `.with_msg_hook(hotkey::msg_hook)`（`tao platform/windows.rs:87`）；`Proxy` 的 `send_event` 用于把 `WM_HOTKEY` 转成 `UserEvent::Hotkey` |

### 3.4 新增模块

| 文件 | 内容 | 关键点 |
|---|---|---|
| `src/media.rs`（新） | `MEDIA_TTL`、`MAX_MEDIA_PER_APP=64`、`MAX_BODY=64MB`；`parse_range(header,&SizeHint) -> RangeSpec`（纯函数，可单测）；`open(dir,rel)` 建句柄；`serve(request, responder, ctx)`；`deny(reason)` 审计 | handler 在工作线程读盘；`request.headers()` 取 `Range`；`responder.respond(Response)` 带 206/416 与 CORS 头 |
| `src/overlay.rs`（新） | `create(app, name, path, opts, env, ctx)`；`apply_style(hwnd, opts)`（`WS_EX_TOOLWINDOW`/`WS_EX_NOACTIVATE`/`WS_EX_LAYERED`）；`toggle_click_through`；`restore_position`/`persist` | 样式在 `build` 之后用 `windows-sys` 补；`hwnd` 来自 `window.hwnd()`（已有用法 `layout.rs:409`） |
| `src/hotkey.rs`（新） | `HOTKEY_ID_BASE`、`parse_accelerator(&str) -> Accelerator`（纯函数）、`register/unregister(id, acc)`、`msg_hook(&msg) -> bool`、`route(hwnd_less id)` | `MOD_NOREPEAT` 必带；id 段按 app 分配（`0x1000 + slot`），避免与壳自身 `Ctrl+Alt+L` 冲突 |

### 3.5 壳 UI 与文档

| 文件 | 改动 |
|---|---|
| `src/panel.rs` | 权限详情加三项；目录区加 `root_kind=external` 的绝对路径 + 重新检查 + 撤销；浮层控制入口（面板内 + 托盘菜单）；快捷键页（列表/改键/重置，见快捷键文档） |
| `src/model.rs` / `panel.rs` | `AppView` 不变；`PermView` 不变（三项从 `REQUESTABLE_PERMS` 自动出现） |
| `docs/verification.md` | 新增「v0.2」章节（R1–R10 逐条验收），与契约 §16 对齐 |
| `README.md` | 实现状态表补一行「v0.2 规划中」并链到本文件与契约 |
| `Cargo.toml` | `windows-sys` features 加 `Win32_UI_Input_KeyboardAndMouse`（`RegisterHotKey`/`MOD_*` 在这里；`WM_HOTKEY` 在已启用的 `Win32_UI_WindowsAndMessaging`） |

---

## 4. 分阶段与验收

### S0｜两个 spike（先做，0.5–1 天）

| id | 内容 | 通过标准 | 不通过的退路 |
|---|---|---|---|
| **S1** | `test-pwa/ranges.html` + 20 行 `music` handler：`<audio src=…>` 播一个 10MB WAV | `currentTime`/`duration` 正确；拖动 seek 后抓包见 `206`；`HEAD` 有 `Content-Length` | 退回「`file://` + 每 app 临时目录」（失去授权粒度，不推荐）或改 Range 分段 `fetch` + MSE（复杂度大增） |
| **S2** | 一个透明、置顶、`skip_taskbar`、穿透的小窗，加载同一个 origin 的 `overlay.html` | Win10 + Win11 上：盖住其它窗口、点击穿透、Alt+Tab 不可见、无黑底 | 退「不透明圆角小窗 + 置顶」（视觉降级，功能保住）；或退「仅 Win11 支持透明」并在设置页标注 |
| **S3**（P2 前） | 同一 app 建第二个 WebView：`.with_environment(首窗.environment())`，同时补 `WS_EX_TOOLWINDOW` | 两个窗口都能加载同 origin 页面；Alt+Tab 只见主窗；关主窗后进程数回落 | 若 environment 共享不可行 → 退「两窗口同时建」（见 ADR-4 退路） |
| **S4**（可选） | 页面 `navigator.mediaSession` → 硬件媒体键是否经 SMTC 生效 | 按键盘媒体键能控制播放 | 不成立就明确「媒体键不支持」，只承诺 §3 的全局快捷键 |

> S1/S2 的产物直接留在 `test-pwa/` 与 `examples/`，不删 —— 后续每个版本都能复跑。
> S3 在 P2 第 8 步前做（多窗口重构前必须先确认 environment 共享可行）；S4 与 P2 并行即可。

### P1｜直读曲库 + 播放大文件（7–8 人日，阻塞播放器 M1）

| # | 任务 | 依赖 | 验收 |
|---|---|---|---|
| 1 | DB 迁移框架（`user_version`，0→1，备份，事务，坏库回滚测试） | — | 旧库升级后所有既有数据不变；`cargo test` 有「v0 库 → 打开 → 断言新列」用例 |
| 2 | R1 `fs.dir.pick`（含 `DirGrant` 构造器收口、`resolve` 外部分支、独立线程弹框、幂等、`EBUSY`） | 1 | 契约 §3.5 |
| 3 | R2 `fs.readRange` | 1 | 契约 §4.3 |
| 4 | R3 `media.rs` + 协议注册（含 Range 解析纯函数单测、TTL、配额、CORS/OPTIONS） | S1、1 | 契约 §5.7 |
| 5 | R6 `sys.info` 扩字段 + `CAPS` 单一真源 | — | 老 `test-pwa` 全功能回归；`host.js` 五项能力变可用 |
| 6 | R7 审计事件 + `audit_args` 白名单 | 2–5 | 审计文件里能看到 `dir.pick`/`media.open`，且无文件内容 |
| 7 | `test-pwa` 扩两个页面（`library.html` 选目录 → 列表 → 播放；`ranges.html` 留作回归） | 2–5 | 手工验收清单 |

**P1 门禁**：`cargo fmt --check` / `clippy --all-targets` / `test --all-targets` /
`build --release` / `tools/check-exe.ps1` / `--version` 自检（与 CI 一致）。

### P2｜桌面歌词 + 快捷键（8–9 人日，阻塞播放器 M2）

| # | 任务 | 依赖 | 验收 |
|---|---|---|---|
| 8 | 多窗口重构：`AppHost`、`WindowId → (app, window_key)`、`sessions` 扩字段、`close_app` 级联 | S2、P1 | 现有单窗口行为零变化（先只做重构，不接新功能，单独一次提交） |
| 9 | R4 `overlay.rs`：`win.create/set/close/list`、样式矩阵、`with_environment` 共享、位置持久化、配额 | 8 | 契约 §6.5 |
| 10 | R5 `ev.publish` + `__XSHELL_EV__` + 限流合并 | 8 | 契约 §7.3 |
| 11 | R10 `hotkey.rs`：`RegisterHotKey` + `msg_hook` + 绑定表 + `ECONFLICT` + 壳保留 `Ctrl+Alt+L` | 8 | 快捷键文档 §7 |
| 12 | R8 面板：三项权限、外部目录管理、浮层控制、快捷键页 | 9–11 | 契约 §10 + 快捷键文档 |
| 13 | 面板/托盘「关闭歌词窗」三入口（面板详情、托盘菜单、`Ctrl+Alt+L`） | 9、11 | 穿透态下三种方式都能收回 |

**P2 门禁**：P1 全部门禁 + 二窗口内存/退出无泄漏（任务管理器看 WebView2 进程数回落）。

### P3｜收口与发布（1–2 人日）

- R7 配额/审计复核；`docs/verification.md` 补 v0.2 章节；README 状态表更新；
- 全量回归（含老 `test-pwa` 反例集）；`gits/<日期>-xshell-v0.2/` 四件套记录；
- tag `v0.2.0`（release 工作流会校验 tag ↔ `Cargo.toml`）。

---

## 5. 测试策略（反例优先）

| 层 | 内容 | 位置 |
|---|---|---|
| 纯函数单测 | `parse_range`（8 种 header）、`parse_accelerator`（合法/非法/保留组合）、`normalize` 复用、`path` 校验（`#/x`、`../`、绝对 URL）、`grants` 配额淘汰 | `src/media.rs` / `hotkey.rs` / `overlay.rs` 的 `#[cfg(test)]` |
| 迁移单测 | 手写 v0 schema + 数据 → `Db::open` → 断言新列默认值、旧行不丢、`user_version=1`；再跑一次不报错（幂等） | `src/db.rs` |
| 门禁单测 | 新增 cap 的 `perm_for_cap` 映射；未授权 → `EPERM`；撤销后立即失效 | `src/core.rs` / `capability.rs` |
| 集成（手工） | 契约 §16 清单；`test-pwa` 反例页（伪造 grant、`../`、跨 app media_id、跨 origin 浮层） | `test-pwa/` |
| 回归 | 老 `test-pwa/index.html` + `docs/verification.md` P0–P5 全流程 | 手工 |
| 冒烟 | release 产物启动、面板开合、装一个 URL、开窗、关窗、卸载 | 手工 + CI `--version` |

**禁止的测试写法**：不为通过而放宽断言；不用 `unwrap()` 掩盖 `Err` 分支；迁移测试必须
真的造一份旧库文件（`rusqlite` 直连建表），而不是「新库跑两遍」。

---

## 6. 文档与流程标准

1. **契约先行**：本版先冻结 `docs/xshell-v0.2-能力契约.md`，代码与之不符时**改代码或改契约**
   （改契约要 bump `bridge_version` 并在文档头部记变更），不允许「代码为准、文档过时」。
2. **两仓互链**：壳仓契约 ↔ 播放器仓 `docs/PWA与XShell接入方案.md` §3.4 降级矩阵；
   壳仓 `README.md` 状态表补指针。
3. **ADR 落在 `gits/<YYYYMMDD>-<slug>/decision-chain.md`**（仓库既有约定），
   格式同 `gits/20261130-app-identity/decision-chain.md`：背景/决策/理由/回退。
4. **提交粒度**：P2 的第 8 步（多窗口重构）**必须单独提交**（行为不变），
   再提交 R4 —— 否则回归时无法二分。
5. **验收文档**：`docs/verification.md` 是唯一验收清单；契约 §16 与它逐条对应，
   不新增第三份清单（避免三处漂移）。
6. **门禁不可跳过**：fmt / clippy / test / release / check-exe / `--version` 六项，
   与 `.github/workflows/ci.yml` 完全一致；本地跑不过不提交。
7. **审计事件命名**：`<域>.<动作>`（`dir.pick`/`media.deny`/`win.create`/`hotkey.fire`），
   与现网 `bridge.call`/`perm.grant` 风格一致；新增事件必须同步 `audit_args` 白名单。

---

## 7. 风险与回退

| 风险 | 概率 | 影响 | 缓解 / 回退 |
|---|---|---|---|
| S1 失败：WebView2 对自定义协议媒体的 Range 不如预期 | 中 | R3 方案失效，M1 阻塞 | 先 spike；退路 `file://`+临时目录（失去授权粒度）或 MSE 分片（工作量大） |
| S2 失败：Win10 透明黑底 / 穿透后 WebView2 不重绘 | 中 | 桌面歌词不可用 | 退不透明圆角窗；或按 OS 版本降级并在验收里标注 |
| 多环境/多窗口导致 WebView2 崩溃或内存翻倍 | 中 | 稳定性 | ADR-4 共享 environment；P2 单独提交重构；退出时验证进程数回落 |
| `RegisterHotKey` 组合冲突率高（用户常用 Ctrl+Alt+X 被占） | 高 | 快捷键不可用 | `ECONFLICT` + 面板改键 + 默认用 `Ctrl+Alt+Space/←/→/↑/↓`（冲突相对少） |
| DB 迁移把老用户数据写坏 | 低 | 数据丢失 | 迁移前 `.bak` + 事务 + 单测造旧库；失败保留原文件并提示 |
| 外部目录被移动/改名 | 高 | 曲库失效 | `grant_stale` + 面板「重新检查」+ App 提示重选 |
| 审计被 `media.open`/`ev.publish` 刷爆 | 中 | 磁盘 | media 只记 open/deny 且 id 截 8 位；ev 只记 topic+bytes；沿用 30 天/16MB 清理 |
| 与另一 session 并发改同一工作树 | 中 | 冲突 | 动手前 `git status`；P1/P2 各开一次 `gits/` 记录；合并前 `git diff` 逐条看「删掉的每一行是不是自己要替换的」 |

---

## 8. 工时与排期（单人）

| 阶段 | 内容 | 人日 |
|---|---|---|
| S0 | 两个 spike + `test-pwa` 探针 | 1.0 |
| P1 | 迁移 0.5 + R1 1.5 + R2 0.5 + R3 2.5 + R6 0.5 + R7 0.5 + test-pwa 0.5 + 测试 1.0 | 7.0–8.0 |
| P2 | 重构 1.5 + R4 3.0 + R5 1.0 + R10 2.0 + R8 1.5（+R4 样式返工余量 1.0） | 8.5–9.0 |
| P3 | 收口、回归、文档、发版 | 1.0–2.0 |
| 合计 | | **17.5–20.0 人日** |

可并行点：R1/R2 与 R3 可两人并行（都依赖迁移那一步）；R5 与 R4 可并行；R10 只依赖 `hotkey.rs`，
与 R4 完全独立（但面板入口要等 R8）。

---

## 9. 播放器侧对齐（M1 / M2）

播放器已经写好接入层（`web/js/host.js`），壳侧只需**兑现签名**，但有三处要对齐：

| 项 | 播放器现状 | 壳侧要求 |
|---|---|---|
| 能力探测 | 只读 `sys.info.caps`，缺字段一律按不可用 | P1 必须同时发 `bridge_version` + `caps`，否则 `host.js` 永远降级 |
| `pickDir` 回包 | 读 `grant_id/label/mode/display_path` | 契约 §3.1 的字段名与大小写严格一致（`grant_id` 不是 `grantId`） |
| `openMedia` 回包 | 直接 `audio.src = res.url` | 壳必须回**完整可用 URL**（`https://music.localhost/m/<id>`），不要让应用拼 |
| `onEvent` | 先赋值 `__XSHELL_EV__` 再订阅 | 注入时该属性必须**可写**（`writable:true`），否则订阅抛错 |
| 快捷键 | 页面内 keydown 已有 action 词表（`play_pause`/`next`/`prev`/`vol_up`/`vol_down`/`mute`/`lyric_toggle`） | 全局快捷键的 `action` 必须复用同一套词表，否则应用要维护两套映射 |
| 降级 | 浏览器走 File System Access + Blob URL | 壳侧不得假设「应用一定在壳里」；`EUNSUPPORTED` 原样返回，由应用降级 |

播放器侧待办（不在本仓，列出来防「以为壳做完就完了」）：

1. 曲库索引从 `mock.js` 换成「`fs.dir.pick` → `fs.list` 递归 → `fs.readRange` 读标签头」；
2. `<audio>` 的 `src` 换成 `media.open().url`，`ended` 时 `media.close` 上一首；
3. `overlay.html` 走 `win.create`，主窗 ↔ 浮层用 `ev.publish` 同步 `{action, t, title, artist, lyricLine}`；
4. 快捷键设置页把 action 词表暴露给壳（或从壳 `hotkey.list` 反读），两处键位保持一致；
5. `manifest.webmanifest` 的 `min_shell_version` 从 `"0.1"` 升到 `"0.2"`、权限加 `hotkey.global`
   （**在壳 P1/P2 发版之后**再升，否则老壳装不上）。

> 顺序建议（与播放器仓 `docs/PWA与XShell接入方案.md` §5 一致）：
> S1/S2 → P1 → 播放器接 M1 → P2 → 播放器接 M2（桌面歌词 + 全局快捷键）。
