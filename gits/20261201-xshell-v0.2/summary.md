# 提交「XShell v0.2 能力扩展」变更（summary）

- logid: `20261201-xshell-v0.2`
- 时间: 2026-12-01 (Asia/Shanghai)
- 基线: `07ce05f ci: 显式安装 rustfmt 组件（dtolnay/rust-toolchain 默认 minimal）`
- 目标: 用户要求「快捷键是要申请的，避免冲突，也许要 xshell 全局管理。开始吧。全部处理」
  —— 即按 `docs/xshell-v0.2-能力契约.md` 落地 P1+P2，供音匣 XPlayer（带桌面歌词）使用。

## 结论

v0.2 的 10 条能力（R1–R10）全部落地，壳版本升到 **0.2.0**，桥协议版本 `bridge_version = "0.2"`：

1. **P1（播放器 M1 阻塞项）**：DB `user_version` 0→1 迁移（迁移前自动备份、事务、失败回滚）；
   `fs.dir.pick` 外部目录 grant（`root_kind`/`host_root` 两列、系统目录框在独立线程弹）；
   `fs.readRange`（Seek+take，≤4MB）；`media.open/close` + `music` 自定义协议
   （206/416/HEAD/OPTIONS、CORS、TTL 12h 滑动、64 句柄配额、**每次请求复查 grant**）；
   `sys.info` 增加 `bridge_version` + `caps`。
2. **P2（M2 阻塞项）**：多窗口模型（`overlays: HashMap<WindowId, OverlayWindow>`）+
   `win.create/set/close/list`（透明/置顶/不进任务栏与 Alt+Tab/点击穿透/建窗不抢焦点/
   environment 共享）；`ev.publish` + `__XSHELL_EV__`（30/s 合并、64KB 上限）；
   `hotkey.bind/list/unbind`（申请式权限 + 壳全局分配 + 冲突检测 + 生命周期）；
   面板补外部目录（绝对路径/重新检查/撤销）、浮层控制、快捷键管理。
3. **P3**：审计事件与配额、`docs/verification.md` 增加 §11 v0.2 验收、`test-pwa/v02*.html` 探针、
   本 `gits/` 记录。
4. **R10 是新增项**：v0.2 需求文档（R1–R9）没有快捷键，本轮补了「申请 + 壳统一管理」的契约与实现；
   `Ctrl+Alt+L` 作为壳保留的「穿透逃生键」，任何 App 不得绑走。

## 关键事实

| 项 | 值 |
|---|---|
| 代码改动 | `src/` 新增 `media.rs` / `overlay.rs` / `hotkey.rs`；改 `model/db/core/capability/bridge/main/panel/manifest` |
| 新能力 | `fs.dir.pick` / `fs.readRange` / `media.open` / `media.close` / `win.create` / `win.set` / `win.close` / `win.list` / `ev.publish` / `hotkey.bind` / `hotkey.list` / `hotkey.unbind` |
| 新权限 | `fs.dir.external` / `win.overlay` / `hotkey.global` |
| 新表 | `media_handles` / `overlay_prefs` / `hotkey_bindings` |
| 新错误码 | `EBUSY`（pick 并发）/ `ECONFLICT`（快捷键被占） |
| `cargo test --all-targets` | ✅ 94 + 4 项全绿（新增：迁移 4、媒体 5、Range 4、快捷键 4、overlay URL 3） |
| `cargo fmt --check` / `cargo clippy --all-targets` | ✅ 通过 / ✅ 0 warning |
| `cargo build --locked --release` | ✅ `target/verify/release/xshell.exe`，3,544,064 B |
| `xshell.exe --version` | ✅ `XShell 0.2.0` + commit/build/profile/target |
| `tools/check-exe.ps1 -ExpectedVersion 0.2.0` | ✅ 7 项全 PASS（ICON/VERSION/MANIFEST/FileVersion/ProductName/CompanyName/ProductVersion） |
| 真实 v0 库迁移演练 | ✅ 用本机 `C:\Users\boyce\XShellData\shell.db` 的 SQLite 在线备份做样本：版本 0→1、2 个 App / 4 条 grant 全保留、生成 `.bak-v0`（`XSHELL_LEGACY_DB=<副本>` 时才跑的 gated 测试） |
| 手工验收 | 待执行：`docs/verification.md` §11（GUI 场景：透明浮层、Alt+Tab、系统目录框、真实按键） |

## 不可自动化验证的部分（必须人工过一遍）

- 透明浮层在 Win10/Win11 的实际观感（黑底？）、Alt+Tab 不可见、点击穿透与收回；
- 系统目录框（`rfd`）在真实桌面上的交互；
- 全局快捷键与其它软件的冲突（`ERROR_HOTKEY_ALREADY_REGISTERED`）；
- `<audio>` 对 `https://music.localhost` 的 Range 行为（探针页已备好，但需真实 WebView2 跑）。

> 这四项都不影响代码合入；按 `docs/verification.md` §11 逐条勾即可。
