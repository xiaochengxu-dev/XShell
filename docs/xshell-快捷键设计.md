# XShell 快捷键设计（R10 / v0.2）

> 读者：壳侧实现者、播放器（音匣 XPlayer）交互与前端。
> 定位：R10 的**设计说明**；接口与错误码以 `docs/xshell-v0.2-能力契约.md` §12 为准。
> 状态：draft-1 ｜ 关联：契约 R5（`ev.publish`）、R8（面板）、R10（本文件）

---

## 0. 一句话

**页面内快捷键归应用，系统级快捷键归壳。** 壳只做三件事：注册/注销系统热键、把按键翻译成
应用的动作词、在面板里让用户改键；它**不**实现播放逻辑，也**不**替应用决定键位。

---

## 1. 为什么需要（场景）

桌面歌词播放器的真实使用姿势是「播放器在后台，用户在看别的窗口」：

| 场景 | 页面内快捷键 | 需要系统级快捷键 |
|---|---|---|
| 播放器窗口有焦点 | ✅ 够用 | 锦上添花 |
| 播放器最小化 / 在别的应用里 | ❌ 收不到 `keydown` | ✅ 唯一可能 |
| 桌面歌词浮层开点击穿透 | ❌ 浮层不接收任何鼠标/键盘 | ✅ 否则用户无法操作播放 |
| 耳机/键盘媒体键 | ✅ 但走 SMTC（见 §8） | 不注册 |

播放器已有页面内键位表（`web/js/app.js:1807` 的「快捷键」设置页、`:2477` 的 keydown）：
`Space` 播放/暂停、`←/→` ±5s、`Ctrl+←/→` 上/下一首、`↑/↓` 音量、`M` 静音、`/` 或 `Ctrl+F` 搜索、
`Esc` 关闭、`L` 桌面歌词、`F` 进正在播放、`Alt+↑/↓` 列表移动。**本设计不改这些键位**，
只给它们加一层「系统级副本」。

---

## 2. 两层的职责边界

| | 页面内（应用实现） | 系统级（壳实现，R10） |
|---|---|---|
| 触发条件 | 窗口有焦点 | 进程存活 + 该 app 有窗口 |
| 实现 | `keydown` 监听 | `RegisterHotKey` + `WM_HOTKEY` |
| 键位来源 | 应用自己（设置页可改） | `hotkey.bind`（面板或应用设置页发起的桥调用） |
| 冲突处理 | 应用自己（`preventDefault`） | 壳统一注册表，冲突 → `ECONFLICT` |
| 生命周期 | 页面生命周期 | App 有窗口时注册、全关时注销 |
| 失败降级 | `EUNSUPPORTED`（不在壳里） | 未获批 / 被占用 → 静默降级为「只有页面内快捷键」 |

**重要**：两层用**同一套动作词**（§3）。应用内部把「键 → 动作」的映射和「动作 → 行为」分离，
页面内 keydown 与 `__XSHELL_EV__("hotkey", {action})` 走同一个 `dispatchAction(action)`。
这样加一个全局快捷键不需要改播放逻辑，也不会出现「页面里按 Space 和全局按 Ctrl+Alt+Space
行为不一致」。

---

## 3. 动作词表（action vocabulary，**冻结**）

| action | 含义 | 建议全局默认 | 备注 |
|---|---|---|---|
| `play_pause` | 播放 / 暂停 | `Ctrl+Alt+Space` | 最高频，必须有 |
| `next` | 下一首 | `Ctrl+Alt+N` | |
| `prev` | 上一首 | `Ctrl+Alt+P` | |
| `vol_up` | 音量 +5% | `Ctrl+Alt+Up` | |
| `vol_down` | 音量 −5% | `Ctrl+Alt+Down` | |
| `mute` | 静音切换 | `Ctrl+Alt+M` | |
| `lyric_toggle` | 桌面歌词显隐 | `Ctrl+Alt+O` | |
| `window_show` | 唤出主窗口 | 不设默认 | 可选 |

规则：

- action 是**开放字符串**（`[a-z][a-z0-9_.]{0,31}`），壳不认识语义，只负责搬运；
  上表是**约定**，播放器与壳两仓文档同步维护。
- 一个 action 可以绑多个键（不同 accelerator），但**一个 accelerator 只能绑一个 action**（同 app 内）。
- 未知 action 不报错（前向兼容）：壳只投递，应用自己忽略。

---

## 4. 键位规则

### 4.1 语法

```text
accelerator := modifier ("+" modifier)* "+" key
modifier    := "Ctrl" | "Alt" | "Shift"
key         := "A".."Z" | "0".."9" | "F1".."F24" | "Space" | "Tab"
             | "Left" | "Right" | "Up" | "Down" | "Home" | "End"
             | "PageUp" | "PageDown" | "Insert" | "Delete"
             | "Comma" | "Period" | "Slash" | "Semicolon" | "Minus" | "Equal"
```

- 修饰键**至少一个**，顺序固定按 `Ctrl→Alt→Shift` 归一化后再落库（`Ctrl+Alt+X` 与
  `Alt+Ctrl+X` 视为同一个）。
- 大小写不敏感；键名归一化为上表写法（`space` → `Space`，`pgup` 不接受）。
- **必须有非修饰键**：`Ctrl+Alt` 本身 → `EINVAL`。

### 4.2 拒绝集（`EINVAL`，注册前就挡住，给出明确原因）

| 类别 | 组合 | 原因 |
|---|---|---|
| Win 键 | 任何 `Win+*` | 系统保留，`RegisterHotKey` 不支持 Win 修饰键 |
| 无修饰 | `Space`、`A`、`F5` 等裸键 | 会吞掉全局输入，灾难级体验 |
| 系统保留 | `Alt+Tab`、`Alt+F4`、`Ctrl+Esc`、`Ctrl+Alt+Del`、`Ctrl+Shift+Esc`、`Alt+Space` | 系统/安全界面 |
| 输入法 | `Ctrl+Space`、`Ctrl+Shift`、`Shift+Space` | 中英切换/输入法占用 |
| 壳自留 | `Ctrl+Alt+L` | 浮层穿透逃生舱（§6），任何 app 不得绑走 |

### 4.3 被占用

`RegisterHotKey` 失败（`GetLastError() == 1409 ERROR_HOTKEY_ALREADY_REGISTERED`）→ `ECONFLICT`，
回包带 `accelerator`。壳**不重试、不降级、不抢占**；用户在面板里换一个键即可。
原因：热键是系统级合作机制，「悄悄换一个键」比「明确失败」更让用户困惑
（按了没反应 vs 界面告诉你是哪个键冲突）。

---

## 5. 实现（壳侧）

### 5.1 注册

```rust
// src/hotkey.rs
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    RegisterHotKey, UnregisterHotKey, MOD_ALT, MOD_CONTROL, MOD_NOREPEAT, MOD_SHIFT,
};
use windows_sys::Win32::UI::WindowsAndMessaging::WM_HOTKEY;

// id 分段：0x1000 起按 app slot 分配，0x0100 段留给壳自身（Ctrl+Alt+L 用 0x0001）
const ID_BASE: i32 = 0x1000;
```

- `RegisterHotKey(None, id, MOD_NOREPEAT | mods, vk)`：`MOD_NOREPEAT`（`…/KeyboardAndMouse/mod.rs:354`）
  **必带**，否则按住键会以系统重复率刷事件，`ev` 通道直接被打满。
- **线程绑定**：必须在事件循环线程注册；`WM_HOTKEY` 只会投递到注册它的线程。
- `hwnd = None`（`0`）表示线程级热键；壳有隐藏消息窗（`tray_window`），但**不要**挂在托盘窗口上——
  托盘窗口生命周期由 tray-icon 管理，挂上去以后换托盘实现会连带失效。
- 注销：`UnregisterHotKey(None, id)`。

### 5.2 收消息

```rust
EventLoopBuilder::<UserEvent>::with_user_event()
    .with_msg_hook(|msg| {
        if msg.message == WM_HOTKEY {
            // wparam = id；转成 UserEvent::Hotkey 投给自己，别在 hook 里做业务
            proxy.send_event(UserEvent::Hotkey(msg.wparam as i32)).ok();
            true // 已消费
        } else {
            false
        }
    })
```

- `with_msg_hook` 是 tao 的 Windows 扩展（`tao-0.37.3/src/platform/windows.rs:87`）；
  返回 `true` 表示吞掉消息。
- `msg_hook` 在事件循环线程上执行，**只做转发**，不做立即执行（否则热键处理里再弹窗/读库会卡输入）。

### 5.3 生命周期

```text
App 打开（第一个窗口） ──► 从 hotkey_bindings 读回该 app 的绑定 ──► 逐条 RegisterHotKey
                          失败条目记 registered=false + error，等面板提示
App 全部窗口关闭 ─────────► 逐条 UnregisterHotKey（**必须**，否则关掉播放器还在吞键）
权限撤销（hotkey.global）──► 立即全部注销 + 审计
壳退出 ───────────────────► 逐条注销 + 写库（期望状态），退出即释放
```

- 绑定持久化在 `hotkey_bindings(app_id, binding_id, accelerator, action, title, enabled)`
  （`PRIMARY KEY(app_id, binding_id)`，外键级联删除）。
- 壳启动时**不预注册**任何 App 的热键（只有壳自身的 `Ctrl+Alt+L`）：不然用户没开播放器，
  播放器的键位也会被占住。

### 5.4 事件投递

```js
// 页面侧（应用自己写，壳只注入可覆盖的占位）
window.__XSHELL_EV__ = function (topic, data, meta) {
  if (topic === "hotkey") dispatchAction(data.action);   // 和页面内 keydown 同一个入口
};
```

- 走 R5 的 `ev.publish` 通道（同一套限流/审计），**不新开推送路径**。
- 投递给该 app **全部窗口**（主窗 + 浮层），浮层可自己决定要不要响应。
- 审计 `hotkey.fire` 只记 `accelerator` + `action`，不记击键频率（防日志刷爆）。

---

## 6. 逃生舱（安全设计，必须有）

点击穿透的浮层**不接收任何鼠标/键盘事件**。如果用户开了穿透又忘了怎么关，等于把窗口锁死。
三重保底：

| 入口 | 实现 | 覆盖场景 |
|---|---|---|
| 壳保留热键 `Ctrl+Alt+L` | 壳自己的绑定（id `0x0001`），不进 App 配额、不可被 App 绑走 | 应用卡死/无响应时仍有效 |
| 托盘右键「收回浮层穿透」 | `retract_click_through`：把**所有**浮层一次切回可点击（只收不放，不显示勾选） | 用户不记得快捷键 |
| 面板 App 详情「浮层窗口」区「切换穿透 / 关闭」 | `win.control{action:"toggle_click_through" / "close"}` | 上面两条都失效时的最后手段 |

`Ctrl+Alt+L` 的语义**固定**为「切换所有浮层的穿透态」，当前态在面板「浮层窗口」区显示
（`已穿透（不可点击）` 徽标）；托盘的「收回浮层穿透」是**单向收回**——逃生舱不该有「再点一下就锁回去」
的二义性。不提供「只切某个浮层」：逃生舱要一眼能按。三条入口都会留 `win.set` 审计（`by` =
`hotkey` / `tray` / `panel`），出事时不用猜「到底按没按过」。

---

## 7. 用户可配置（面板 R8 的一部分）

面板 App 详情新增「快捷键」区：

| 元素 | 行为 |
|---|---|
| 列表 | 每个绑定一行：动作名（中文）· 当前键位 · 状态（已注册 / 冲突原因 / 未启用） |
| 改键 | 点击进入录制态（按下组合即捕获），实时校验 §4.2 拒绝集与 §4.3 冲突，通过才提交 `hotkey.bind` |
| 开关 | 单条启用/禁用（禁用 = 注销但保留记录） |
| 重置默认 | 恢复 §3 的建议默认值，逐条重新注册并报告失败的键 |
| 说明 | 面板底部注明「系统级快捷键在应用窗口打开时生效；关闭应用后不再占用」 |

应用内设置页（播放器 `app.js` 的「快捷键」卡片）可以自己画一份同样的界面，
数据源用 `hotkey.list` / `hotkey.bind` / `hotkey.unbind`；两处都改同一份绑定，
面板是**受信兜底**（应用 UI 挂了也能改）。

---

## 8. 媒体键（不归壳）

- 硬件媒体键（`MediaPlayPause` / `MediaNextTrack` / `MediaPrevTrack` / `MediaStop`）**不由壳注册**。
- 播放器页面应使用 **W3C Media Session API**：

```js
navigator.mediaSession.metadata = new MediaMetadata({ title, artist, album, artwork });
navigator.mediaSession.setActionHandler("play", () => player.play());
navigator.mediaSession.setActionHandler("pause", () => player.pause());
navigator.mediaSession.setActionHandler("previoustrack", () => player.prev());
navigator.mediaSession.setActionHandler("nexttrack", () => player.next());
navigator.mediaSession.setActionHandler("seekto", (d) => player.seek(d.seekTime));
```

- Chromium/WebView2 会把 MediaSession 桥到 Windows 的 SMTC，媒体键由**系统按当前媒体会话**仲裁
  —— 这正是用户预期（谁在放歌，媒体键控制谁）。
- 壳硬注册媒体键会跟浏览器/其它播放器打架，且 `RegisterHotKey` 对媒体键支持本来就不一致，
  **不做**。
- 风险：WebView2 里 MediaSession → SMTC 的链路需实测（spike S4）。若不成立：
  媒体键不可用，但 §3 的全局快捷键仍覆盖核心操作，验收里明确标注「媒体键不支持」而不是假装支持。

---

## 9. 无障碍与体验约束

- **WCAG 2.1.1 键盘可访问**：所有播放操作都要有键盘路径；全局快捷键是「在窗口外也能操作」的增强，
  不是唯一路径。
- **WCAG 2.1.2 无键盘陷阱**：穿透浮层 + 全局热键都不能让用户「只能重启」——见 §6 三重保底。
- **不吞输入**：只用 `RegisterHotKey`（合作式），不用低层键盘钩子；不注册裸键与高频组合。
- **可见性**：面板与应用设置页都列全键位（不是「藏在文档里」）；禁用/冲突状态明确可见。
- **不要默认占用**他人常用组合：默认值只覆盖播放器必需动作，且用户可一键重置。
  已知冲突源：Intel 核显 `Ctrl+Alt+方向键`（屏幕旋转）、NVIDIA/AMD 录屏、输入法。
  所以 §3 默认用 `Ctrl+Alt+Space/N/P/M/O`，**方向键只用于音量且不作为首发默认**——
  若用户机器上 `Ctrl+Alt+Up` 被占，`ECONFLICT` 会指出来，改键即可。

---

## 10. 验收

**功能**

- [ ] 焦点在记事本，按 `Ctrl+Alt+Space` → 播放器暂停/播放（`hotkey.fire` 审计 1 条）。
- [ ] 按住 `Ctrl+Alt+Space` 不放 3 秒 → 只触发 **1** 次（`MOD_NOREPEAT` 生效）。
- [ ] 浮层开启穿透后，`Ctrl+Alt+L` 能切回可点击；**浮层仍不进 Alt+Tab**（`WS_EX_TOOLWINDOW` 没被样式重写抹掉）。
- [ ] 托盘「收回浮层穿透」→ 全部浮层切回可点击（`win.set` 审计 `by=tray`），面板徽标同步。
- [ ] 关掉再重开浮层 → 默认**可点击**（穿透不随 `overlay_prefs` 恢复）。
- [ ] 关闭播放器主窗口 → 所有全局键失效（不再吞键，记事本里 `Ctrl+Alt+N` 无反应）。
- [ ] 重开播放器 → 键位自动恢复（不重新设置）。
- [ ] 改键：录一个已被其它程序占用的组合 → 面板显示 `ECONFLICT` 且旧绑定仍有效。
- [ ] 录 `Ctrl+Space` / 裸 `Space` / `Win+X` → 面板直接拒绝（`EINVAL`），不发桥调用。

**安全 / 边界**

- [ ] 未获批 `hotkey.global` → `hotkey.bind` 返回 `EPERM`，系统里无任何新注册热键。
- [ ] 第 9 个绑定 → `ETOOLARGE`，前 8 个不受影响。
- [ ] A app 的 `binding_id` 给 B app 用 → `EPERM`。
- [ ] 撤销 `hotkey.global` → 下一次按键不再触发，审计 `perm.revoke` + `hotkey.deny`。

**回归**

- [ ] 页面内快捷键（Space / ←→ / M / L）行为完全不变（不因为全局绑定而重复触发）。
  说明：页面有焦点时，全局热键 **也会** 触发 —— 应用侧必须去重（比如全局收到
  `play_pause` 时，若 `e.repeat` 或同一 50ms 内已处理过则忽略），否则按一次 `Ctrl+Alt+Space`
  主窗同时收到 keydown 与事件会执行两次。**这一条必须写进播放器实现清单。**

---

## 11. 与播放器现有键位的映射

| 播放器页面内（现状） | action | 全局默认（新增） |
|---|---|---|
| `Space` | `play_pause` | `Ctrl+Alt+Space` |
| `Ctrl+←` / `Ctrl+→` | `prev` / `next` | `Ctrl+Alt+P` / `Ctrl+Alt+N` |
| `↑` / `↓` | `vol_up` / `vol_down` | `Ctrl+Alt+Up` / `Ctrl+Alt+Down` |
| `M` | `mute` | `Ctrl+Alt+M` |
| `L` | `lyric_toggle` | `Ctrl+Alt+O` |
| — | `window_show` | 默认不绑 |

播放器要做的改动（壳侧发版后）：

1. 抽出 `dispatchAction(action)`，页面内 keydown 只做「key → action」；
2. `host.js` 的 `onEvent` 里接 `topic === "hotkey"` → `dispatchAction(data.action)`；
3. 去重（§10 回归第 1 条）；
4. 设置页「快捷键」卡片增加「系统级（壳）」列，读 `hotkey.list`，可改键（`hotkey.bind`）；
5. 在设置页说明「关闭应用后全局快捷键失效」。

---

## 12. 风险

| 风险 | 影响 | 缓解 |
|---|---|---|
| 用户常用组合被其它软件占用（`ECONFLICT`） | 快捷键不可用 | 明确报错 + 面板改键 + 默认选低频组合 |
| 全局 + 页面内重复触发 | 播放/暂停执行两次 | §10 回归第 1 条（应用侧去重），验收必查 |
| 壳退出未注销导致「幽灵热键」 | 关了仍吞键 | 退出流程逐条 `UnregisterHotKey`；进程死掉系统会自动释放（注册是进程级的） |
| 输入法/多键盘布局下 `Ctrl+Alt+<字母>` 行为差异 | 偶发不触发 | 用 VK 码（布局无关字母键）；面板记录实际注册结果 |
| 媒体键不生效（SMTC 链路） | 用户预期落空 | spike S4 先验；文档与设置页如实标注 |
