# 2026-12-16 · 面板页头换成「最小化 / 最大化·还原 / 关闭」

- logid: `20261216-panel-window-controls`
- 时间: 2026-12-16（Asia/Shanghai）
- 基线: `ac718a9 feat: v0.9.0 壳内置插件、备份同步与 App 配置`
- 目标: 用户不习惯面板右上角的「＋ / ⋯ / −」，要求换成音匣标题栏那三个窗口按钮：
  最小化、最大化 / 还原、关闭；其中最小化和关闭都要**保留任务栏右下角的 XShell 托盘图标**。

## 做法

1. **页头窗控**（`src/panel.rs`）：删掉 `btnInstall`（＋）与 `btnHide`（−），
   保留更新入口，换成 `winMin` / `winMax` / `winClose`。尺寸与图标照音匣标题栏：
   `30×22` 按钮、`10×10` 图标、`1.2` 描边；关闭悬停用 `--danger` 底色。
2. **最小化 / 关闭 = 隐藏到托盘**：两者都调 `panel.hide`，托盘图标始终存在；
   真正退出仍在托盘右键菜单。最大化后图标切成「还原」，双击标题区也能切换。
3. **壳侧**（`src/main.rs`）：新增面板命令 `panel.toggle_maximize`（返回 `{maximized}`）；
   `show_panel` 的 `onShow` 载荷带 `maximized`，`Resized` 时发现状态变化就推
   `window.xshellPanel.onWindowState`，与 App 窗口的 `win.state` 同一思路。
4. **放进托盘前的收尾**：`hide_panel` 先退出最大化再隐藏，`panel.set_size`（紧凑 / 标准 / 宽敞）
   也先退出最大化——下次从托盘打开仍是贴边的小面板，不会一直顶在最大化状态；
   最大化时不再按托盘重排（避免改坏「还原」后的矩形），并隐藏自绘 resize 热区。
5. **搬走的两个入口**：页头不再放「安装应用」，网格里的「安装应用」磁贴、`Ctrl+N`、
   壳菜单仍有；「更多」挪到底栏（右键空白区仍可打开壳菜单），避免设置 / 插件 / 凭据档案失去可见入口。

## 验证

- `cargo fmt --check` / `cargo clippy --locked --all-targets` / `cargo test --locked --all-targets`
  （263 + 6 全绿，新增 `panel::tests::panel_header_uses_window_controls`）。
- 从 `src/panel.rs` 抽出内嵌 JS 跑 `node --check`：通过。
- `cargo build --release --locked` 通过；`tools/check-exe.ps1` 0 项失败；`--version` 仍为 `0.9.0`。
- 用 `PANEL_HTML` + 假 host 在浏览器里渲染（`.tmp/`，不入库）核对：暗色下页头右上角依次是
  「更新（待确认时）→ 最小化 → 最大化 → 关闭」，底栏「更多」可见；`maximized: true` 时
  最大化图标切为「还原」。
- **真机重启待做**：截图时用户正在运行的是旧壳进程（按 AGENTS 约定未杀，构建前已把被占用的
  exe 改名备份），新 exe 已构建在 `target/release/xshell.exe`；
  需从托盘退出旧壳后重新启动，再按 `docs/verification.md` §1 的两条新用例目视验收。

## 没做 / 注意

- 没有改版本号，也没有打 tag 发版。
- 最大化是临时状态：收进托盘会先还原，所以从托盘重新打开永远是普通尺寸。
- 面板仍保留「失焦即收起」的托盘面板行为，最大化不会改变这一点。
