# XShell v0.2 能力扩展（detail）

> 契约：`docs/xshell-v0.2-能力契约.md`（§18 是实现偏差登记）。本文记**怎么实现的**与**踩过的坑**。

## 1. 持久层：`PRAGMA user_version` 迁移

- `Db::open` 先只读探测旧版本（避免为读版本触发写），旧库存在且 `< SCHEMA_VERSION` 时
  复制 `shell.db.bak-v<old>`，再进事务迁移。
- `migrate_inner` 统一按**最新形状** `CREATE TABLE IF NOT EXISTS`，然后对 v0 库显式
  `ALTER TABLE dir_grants ADD COLUMN root_kind/host_root`（先 `PRAGMA table_info` 判重）。
- 迁移失败：`ROLLBACK` + 保留原库；单测 `migrates_v0_db_and_preserves_rows` 真的造一份 v0 形状库
  并断言旧行数据与默认列。
- 新增表：`media_handles`（外键级联）、`overlay_prefs`（`(app_id,name)` 主键）、
  `hotkey_bindings`（`(app_id, accelerator)` 唯一索引）。

## 2. `fs.dir.pick`：外部目录

- 目录框必须**独立线程**：`rfd::FileDialog::pick_folder()` 是同步 API，在事件循环线程上会假死整个壳
  （托盘、面板、其它 App 全无响应）。结果用 `UserEvent::DirPicked` 回投。
- 桥调用是异步的：`on_app_ipc` 的 outcome 用 `Result<Option<Value>, _>`，`Ok(None)` 表示
  「暂不回包」；完成后用**同一个 call_id** 调 `resolve_window`。
- 安全：`host_root` 只存在 `dir_grants`，绝不回传；失效时 `ENOENT` + `data:{grant_stale:true}`，
  且 `message` 不含绝对路径。
- 同一 App 同时只允许一个进行中的 pick（`EBUSY`）；用户可能在框开着时关窗口，
  完成时复查 session 是否还在（不在 → `EAUTH` + 审计 `dir.pick.cancel{reason:"session_gone"}`）。
- 权限撤销级联：`fs.dir.external` 被撤 → 删除外部 grant + 该 App 全部 media 句柄。

## 3. `fs.readRange`

- `capability::resolve` 拿到 `cap_std::fs::Dir` 后 `open` + `Seek::seek(Start(offset))` +
  `Read::take(want).read_to_end`；**不整读**。
- 坑：`Range` 的 `end` 是**含**端点，`take` 长度要 `end-start+1`（第一版写成 `end-start`，
  单测立刻抓到）。
- `len=0` → `EINVAL`；`len>4MB` → `ETOOLARGE`；`offset>=size` → `len:0`（不报错）。

## 4. `media.open` + `music` 协议

- URL 固定 `https://music.localhost/m/<media_id>`；**必须** `with_https_scheme(true)`——
  wry 在 Windows 默认把自定义协议改写成 `http://music.localhost`，HTTPS 页面里会被当混合内容。
- handler 在 webview 线程，**只负责把请求投到工作线程**；工作线程里：
  1. 用独立 SQLite 连接（`busy_timeout=2s`）复查句柄 → 未过期 → app 一致 → grant 仍在 → 文件仍在；
  2. 滑动续期；
  3. 解析 Range（纯函数 `parse_range`，单测覆盖 `a-b`/`a-`/`-n`/越界/多段/非法）；
  4. `capability::resolve` 重新打开授权根（外部目录被移动 → 404）；
  5. 返回 `206/200/416/404/405/204` + `Content-Range` + CORS 头。
- 配额 64/App，超出淘汰最旧（`oldest_media`）；TTL 12h；无 Range 且 >64MB → 416 提示用 Range。
- `Access-Control-Allow-Origin` 用该 App 的注册 origin（不是 `*`）。

## 5. 多窗口与浮层

- `Session` 增加 `window_key`（`main` / `overlay:<name>`）；`UserEvent::AppIpc`/`NavBlocked`
  改成携带 `(app_id, window_key)` 而不是 tao `WindowId`：
  **webview 的 ipc 闭包必须早于窗口 id 可用**，所以只能靠 app 侧标识；校验时再与 session 比对。
- `overlays: HashMap<WindowId, OverlayWindow>`；主窗口仍在 `apps: HashMap<String, AppWindow>`。
- `win.create` 需要 `&mut WebContext` + 首窗口的 `WebView`（共享 environment）：
  把 `AppWindow` 解构成 `{ ctx, webview, .. }` 两个不相交借用，再把
  `Some(webview)` 传给 `overlay::build`，builder 里 `.with_environment(first.environment())`。
- **Alt+Tab**：tao 的 `with_skip_taskbar` 只调 `ITaskbarList::DeleteTab`（去任务栏按钮），
  **不设** `WS_EX_TOOLWINDOW`；必须再 `SetWindowLongPtrW(GWL_EXSTYLE, | WS_EX_TOOLWINDOW)`。
- 点击穿透用 `Window::set_ignore_cursor_events`（运行时可逆）；`win.set` 可改
  `click_through/topmost/visible/focusable/x+y`，`transparent/skip_taskbar/frameless` 建窗定型。
- `path` 校验 `overlay_url`：同 origin + 必须落在 `start_url` 的目录前缀内；拒绝绝对 URL、
  `data:`、`javascript:`、`../` 跳出。
- 浮层 `window_id` 直接用 `overlay:<name>`（App 好记，面板好显示）；`win.list` 含 `main`。

## 6. `ev.publish`

- `bridge.rs` 注入 `__XSHELL_EV__` 可写占位（`defineProperty` `writable:true`），
  应用先赋值再订阅。
- 投递走 `evaluate_script`，同一个 JS 文本推给主窗 + 该 App 所有浮层；
  `target` 支持 `all`/`others`/`main`。
- 节流：`(app_id, topic)` 33ms 窗口合并（返回 `coalesced:true`）；payload ≤64KB。

## 7. 全局快捷键

- tao 0.37.3 **没有**全局快捷键模块，`windows-sys` 已有 `RegisterHotKey`/`WM_HOTKEY`：
  事件循环 builder 加 `.with_msg_hook(hotkey::msg_hook)`，钩子只做转发（`UserEvent::Hotkey(id)`），
  业务在事件循环里跑。
- `RegisterHotKey` 是**线程绑定**的：注册/注销都在事件循环线程；必须带 `MOD_NOREPEAT`。
- 组合解析 `parse_accelerator`：归一化 `Ctrl+Alt+Shift` 顺序、至少一个修饰键、拒绝 Win/裸键/
  系统保留（Alt+Tab、Alt+F4、Ctrl+Alt+Del、Ctrl+Shift+Esc、Ctrl+Esc、Ctrl+Space、Shift+Space）、
  拒绝壳保留的 `Ctrl+Alt+L`。
- 冲突：先查库（跨 App 同组合 → `ECONFLICT` 并指出占用者），再查运行中注册表，
  最后 `RegisterHotKey` 失败（1409）也转 `ECONFLICT`。
- 生命周期：App 开窗时从 `hotkey_bindings` 重建注册；全部窗口关闭 / 撤销权限 → 注销。
- 壳保留键 `Ctrl+Alt+L`（id `0x0001`）：切换**所有**浮层穿透态，不占 App 配额，是穿透的逃生舱。

## 8. 面板

- 权限页新增「浮层窗口」「全局快捷键」两块 + 目录区支持外部目录（绝对路径 / 状态 /
  重新检查 / 撤销）；新增面板命令 `apps.check_dir`、`win.list`、`win.control`、
  `apps.hotkeys`、`apps.bind_hotkey`、`apps.unbind_hotkey`、`apps.set_hotkey_enabled`。
- `apps.perms` 现在直接返回 `DirGrantView`（含 `display_path`/`stale`）——**只给受信面板**，
  App 桥的 `sys.info`/`fs.dirs` 仍只有 `grant_id/label/mode/source/root_kind`。

## 9. 测试与探针

- 单测：迁移（v0 库→v1、幂等、备份、级联删除）、`parse_range`（8 类）、
  `parse_accelerator`（合法/非法/保留/F 键/方向键）、`overlay_url`（同源/前缀/伪协议）、
  `media.serve` 端到端（206 + HEAD + 404 + TTL 过期）、`readRange` 截断。
- 探针页：`test-pwa/v02.html`（R1–R10 逐个按钮）+ `v02-overlay.html`（透明歌词页，
  自身可切穿透/关闭）。
- `docs/verification.md` §11 是人工验收清单（透明观感 / Alt+Tab / 系统目录框 / 真实按键）。

## 10. 未做 / 后续

- `manifest.x_shell.dir_requests` 解析（契约 §11 明确不做；播放器走 `fs.dir.pick`）。
- `net.proxy` / `sys.*` / 媒体键接管（媒体键应由页面 `navigator.mediaSession` 接 SMTC）。
- 壳窗口图标仍统一 XShell 图标；`media_handles` 清理只在启动时 prune（运行期靠 TTL 现查）。
