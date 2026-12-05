# 2026-12-04 浮层穿透：锁死之后关不掉（偏好继承 + 逃生舱副作用）

- logid: `20261204-overlay-penetration`
- 时间: 2026-12-04（Asia/Shanghai）
- 基线: `0846a12 docs(gits): 0.5.9 发布记录`
- 触发: 测试台「浮层探针」点『锁定穿透』后浮层点不动、也关不掉；
  现场 `shell.db` 里 `overlay_prefs.click_through=1`，审计里 `win.create` 却带着
  `click_through:true`（应用根本没传这个字段）。

## 根因（三条，都能复现）

1. **穿透被落库，`win.create` 又按偏好恢复**。`overlay_prefs.click_through` 在 `win.set`
   与 `close_overlay` 时都会写库，`OverlayOpts::from_pref` 原样读回 —— 于是「锁过一次」的浮层
   以后**每次新建都天生不可点击**，应用自己的「关闭」也点不到。契约 §6.1 默认值是 `false`，
   §6.4 只承诺恢复位置/尺寸，这条既越界又没有出口。
2. **收回穿透会把 `WS_EX_TOOLWINDOW` 抹掉**。tao 的 `set_ignore_cursor_events` /
   `set_always_on_top` / `set_visible` 都按自己的 `WindowFlags` **整体重写** EX 样式，
   而 `WS_EX_TOOLWINDOW`（不进 Alt+Tab）不在那套模型里。实测：`0x000C01B8`（穿透）
   → 按 `Ctrl+Alt+L` → `0x00040118`，`0x80` 位消失 ⇒ 逃生一次就回退
   「Alt+Tab 看不到浮层」这条验收。
3. **托盘的穿透入口只写在文档里**。契约 §8 / 快捷键设计 §6 都说「面板 + 托盘 + `Ctrl+Alt+L`」
   三重保底，实际托盘菜单没有这一项；且逃生操作不留审计，事后无法判断「按没按过」——
   这次排障就是靠窗口 EX 样式反推的。

## 做法

- `overlay.rs`：`from_pref` 不再恢复 `click_through`；新增 `ensure_toolwindow`，在
  `set_click_through / set_topmost / set_visible / set_focusable` 改完样式后把
  `WS_EX_TOOLWINDOW` 补回去（按建窗时的 `skip_taskbar` 决定）。
- `db.rs`：`save_overlay_pref` 的 `click_through` **恒写 0**（列保留兼容老库），
  加回归用例 `overlay_click_through_is_never_persisted`。
- `main.rs`：`win.create` / `win.set` 不再把穿透写进偏好；`close_overlay` 顺手把老库里的
  1 洗成 0；`on_hotkey` 落 `win.set by=hotkey` 审计；新增托盘「收回浮层穿透」
  （`retract_click_through`，只收不放，审计 `by=tray`）；`OverlayWindow` 记 `skip_taskbar`。
- 文档同步：契约 §6.4 / §6.5 / §8、快捷键设计 §6 / §10、verification §11.5。
- 夹具（另一个仓 `xshell-test`）：浮层探针锁定后 20s 自动收回，控制台补
  `win.clickthrough.back`「收回穿透」用例 —— 夹具不该把操作者也锁死。

## 验证

`cargo fmt --check` / `cargo test --locked --all-targets`（201 + 6）全绿；
`check-exe.ps1`（ProductVersion 0.5.9）全绿。clippy 只剩本机工具链带来的
`sign/svcproxy/pkg/update` 7 条基线告警（与本次改动无关，改动文件 0 告警）。

真机（新 release 构建，测试台 app 实测窗口 EX 样式）：

| 步骤 | 旧构建 | 新构建 |
|---|---|---|
| `win.create` | 偏好里有 1 时 `0x000C01B8`（天生锁定） | `0x00040198`（无可穿透位，可点击） |
| `win.set click_through:true` | `0x000C01B8` | `0x000C01B8` |
| `Ctrl+Alt+L` 收回 | `0x00040118`（`0x80` 丢失） | `0x00040198`（`0x80` 保留、穿透清掉） |
| 库里写回 1 再建浮层 | 天生锁定 | 仍 `0x00040198`，落库被写回 0 |
| 浮层自己的「关闭」 | 点不到 | 可点，`win.close reason=app-close` |

## 注意

- **穿透是运行期状态，不是配置**。以后想「记住穿透」要先回答：窗口锁死后用户从哪收回？
  目前只有 `Ctrl+Alt+L` / 托盘 / 面板三条壳侧入口，任何一条失效都等于把窗口锁死。
- tao 的 `WindowFlags` 不认识的 EX 位，在**每次**样式变更后都要补。后续再往浮层上加
  样式（例如点击穿透以外的行为）时，走 `overlay::set_*`，不要直接调 `Window::set_*`。
- 托盘菜单按位置回查命令 id（`tray_menu_layout_matches_hmenu`），加项必须同步改这条测试。
