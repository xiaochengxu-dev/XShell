# 教训（20261201-xshell-v0.2）

## 1. Range 的 `end` 是含端点

`Content-Range: bytes 2-5/10` 表示 4 个字节（2,3,4,5）。第一版按 `end - start` 取长度，
单测 `open_then_serve_returns_partial_content` 立刻报「期望 2345，实际 234」。
凡是「a-b」式区间都要问一句：闭区间还是半开？RFC 9110 这里是**闭区间**。

## 2. wry 在 Windows 上默认把自定义协议改写成 `http://`

`with_custom_protocol("music", ...)` 之后，页面里的真实主机名是 `http://music.localhost`，
不是 `music://`，也**不是** https。HTTPS 远程 PWA 用它会被 Chromium 当混合内容拦掉。
必须同时 `.with_https_scheme(true)`，地址才是 `https://music.localhost/...`。
（`wry-0.57.4/src/custom_protocol_workaround.rs` + `lib.rs` 的 `https_scheme` 文档。）

## 3. tao 的 `with_skip_taskbar` ≠ 不进 Alt+Tab

实现是 `ITaskbarList::DeleteTab`（只删任务栏按钮），不设 `WS_EX_TOOLWINDOW`。
Alt+Tab 里照样能看到浮层。必须 `SetWindowLongPtrW(GWL_EXSTYLE, | WS_EX_TOOLWINDOW)`。
验收项写「Alt+Tab 不可见」时，一定要问「谁负责设这个样式」。

## 4. wry 每个 `WebViewBuilder` 都会新建 WebView2 environment

同一个 `WebContext` 只提供 `data_directory`，environment 是 builder 内 `create_environment` 新建的。
同一 UserDataFolder 上多 environment 是 WebView2 明确警告的失败面。
第二窗口必须 `.with_environment(first_webview.environment())`（`WebViewExtWindows::environment()`）。

## 5. 透明窗要 `with_transparent(true)` + wry 自动把 WebView2 背景设成全透明

tao 用 DWM blur-behind 空区域实现窗口透明（`on_create`，且与 `no_redirection_bitmap` 互斥）；
wry 在 `transparent` 时会把 `DefaultBackgroundColor` 设成 `(0,0,0,0)`。
所以「黑底」多半不是 wry 没设，而是窗口层/合成器的问题——排查看这两处，不要重复造轮子。

## 6. wry 的 IPC 里 `Request::uri()` 是**文档 URL**，不是空串

`args.Source()` 填进去的。所以 origin 校验可以直接用它；浮层的 IPC 闭包也要把 url 带出来，
否则 `util::origin_of("")` 返回 `None`，所有浮层桥调用都会被判 `EPERM`。
（第一版浮层就是这么写的，编译能过、运行时才炸——这类「空串兜底」要专门写用例。）

## 7. `windows-sys 0.61` 的虚拟键码是 `u16`

`VK_A`/`VK_SPACE`/`MOD_*` 都是 `u16`，`HOT_KEY_MODIFIERS` 才是 `u32`。
`RegisterHotKey` 的 `vk` 参数要 `as u32`。`Accelerator.vk` 用 `u16` 最省事。

## 8. `RegisterHotKey` 是线程绑定的

`WM_HOTKEY` 只会投递给注册它的线程。注册/注销都必须在事件循环线程；
tao 的 `with_msg_hook` 是消息泵里唯一的合法接管点，钩子里只做「转发成 UserEvent」，别做业务。

## 9. `rfd` 的同步目录框不能在事件循环线程上弹

`pick_folder()` 会阻塞当前线程直到用户操作。放在事件循环里 = 整个壳假死（托盘都不响应）。
独立线程 + `EventLoopProxy::send_event` 回投是标准做法；记得处理「框还开着窗口被关了」的竞态。

## 10. 迁移测试要真的造旧库

`migrates_v0_db_and_preserves_rows` 用 `rusqlite` 直连手写 v0 的 DDL + 数据行，然后 `Db::open`；
不是「新库跑两遍」。否则 `ALTER TABLE` 分支永远没被执行到，测试是假的。

## 11. 结构体加字段会波及所有测试夹具

`DirGrant` 加 `root_kind`/`host_root` 后，`capability.rs` 的测试夹具字面量直接编译失败。
早点收敛到 `DirGrant::own/shared/external` 构造器，比逐个补字段便宜。
