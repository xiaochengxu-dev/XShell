# 决策链（20261201-xshell-v0.2）

每条记「选了什么 / 为什么不选另一条 / 后悔了怎么退」。契约层面的决策见
`docs/xshell-v0.2-实施规划.md` §2；这里只记**实现时**新出现、或与规划不同的选择。

## ADR-1 `bridge_version` 独立成常量

- **背景**：上一次变更（`20261130-app-identity` ADR-1）明确「v0 阶段只保留发布版本一个轴」。
- **决策**：拆轴。`model::BRIDGE_VERSION = "0.2"`；`SHELL_VERSION` 仍是 `Cargo.toml` 的版本
  （本次升到 `0.2.0`）。
- **理由**：`caps[].since` 要表达「协议能力引入于哪版桥」；发布版本会因修 bug 而漂移。
  应用只按 `caps` 判断，拆轴后不会再有人拿 `shell_version` 做能力判断。
- **回退**：若坚持单轴，把 `since` 改成发布版本即可，代码里只有渲染点。

## ADR-2 外部目录复用 `dir_grants` 表，不新建表

- **决策**：`dir_grants` 加 `root_kind` / `host_root`；外部 grant 的 `rel_path` 固定空串。
- **理由**：撤销 / 审计 / 级联删除 / 面板列举全部复用现成 SQL；新建表要抄一遍且容易漏级联。
- **代价**：`DirGrant` 结构体两个新字段，所有构造点收敛到 `DirGrant::own/shared/external`。
- **回退**：字段继续膨胀（per-grant 配额等）时再拆 `external_grants`。

## ADR-3 媒体句柄落 SQLite，但读取用独立连接

- **决策**：`media_handles` 表 + 协议 handler 每次请求**新开一个 SQLite 连接**（`busy_timeout=2s`），
  而不是把 `Core`/`Db` 共享给 handler。
- **理由**：`rusqlite::Connection` 不是 `Sync`，把 `Db` 塞进跨线程 handler 需要 `Arc<Mutex>` 并
  牵连整个 `Core`；handler 每秒最多几次请求，开连接是毫秒级，代价可忽略。
- **代价**：`media.rs` 里有一份 `dir_grants` 的行读取（与 `db.rs` 的 `row_to_grant` 重复）。
  已在契约 §18 登记；后续可抽 `Db::open_readonly(path)` 共享。
- **回退**：若出现锁竞争（日志里的 SQLITE_BUSY），改成「事件循环代查 + 工作线程只读文件」。

## ADR-4 `UserEvent::AppIpc` 携带 `(app_id, window_key)` 而不是 `WindowId`

- **背景**：wry 的 `with_ipc_handler` 闭包在窗口/WebView 建好**之前**就要创建，
  那时拿不到 `WindowId`；而 handler 里也没有 WindowId。
- **决策**：闭包捕获 `(app_id, window_key)`，IPC 到达时用 session 里的同一对值做绑定校验；
  回包按 `window_key` 找 webview。
- **理由**：闭包里捕获的值由壳构造，页面不可篡改；等价于「窗口实例绑定」，且没有竞态
  （用 `Arc<Mutex<Option<WindowId>>>` 占位再回填会有 IPC 早到的窗口期）。
- **回退**：wry 将来若在 IPC 回调里给 webview id，可改回 WindowId。

## ADR-5 浮层 `window_id` 直接用 `overlay:<name>`

- **决策**：不生成随机 id，暴露 `overlay:<name>`（`win.list` 里主窗是 `main`）。
- **理由**：App 侧要记住 id 才能 `win.set/close`；name 本来就是 App 内唯一，随机 id 只是增加
  一次映射与一份状态。安全边界靠 `(app_id, name)` 归属校验，不靠 id 不可猜。
- **回退**：若将来允许同名多实例，再改成 `overlay:<name>#<seq>`。

## ADR-6 多窗口靠 `overlays` 第二张表，而不是改造 `apps` 为 `AppHost`

- **决策**：`Shell.apps: HashMap<String, AppWindow>` 保持不变（主窗口），新增
  `Shell.overlays: HashMap<WindowId, OverlayWindow>`；`close_app` 负责级联。
- **理由**：改动面最小，`apps` 的所有既有调用点（running_set、面板、open/close、nav 提示）
  零改动；浮层与主窗口的生命周期本就不同（浮层可单独开关）。
- **代价**：`ev.publish`/`win.*` 要同时遍历两张表；`window_key` 需要两处解析。
- **回退**：真出现「一个 App 多个主窗口」需求时，再合并成 `AppHost{ mains, overlays }`。

## ADR-7 `fs.dir.pick` 异步回包，靠 `call_id` 完成

- **决策**：`on_app_ipc` 的 outcome 是 `Result<Option<Value>, CapError>`；`Ok(None)` = 挂起，
  由 `DirPicked` 事件用同一个 id 回包。
- **理由**：比「阻塞事件循环等用户选目录」唯一可行；也不必给桥加第二条通信路径。
- **代价**：`on_app_ipc` 的回包逻辑从「就地」改成「两处」；必须处理 session 已消失的竞态。
- **回退**：将来若加通用「长任务」能力，可把它抽成 `PendingCall` 表统一管理。

## ADR-8 快捷键跨 App 冲突在绑定时就判，而不是等 `RegisterHotKey` 失败

- **决策**：先查 `hotkey_bindings` 全表（跨 App）+ 运行中注册表；都过不了才 `RegisterHotKey`。
- **理由**：错误信息能指出「被哪个应用占用」，比系统错误码可读；且不会先注册成功再回滚。
- **代价**：库里有「已绑定但当前未注册」（App 未开窗）的记录也会被判冲突——这是有意的：
  用户改键时应看到全局占用。
- **回退**：若用户抱怨「应用没开也占着」，改成只在运行时判 + 开窗时提示冲突。
