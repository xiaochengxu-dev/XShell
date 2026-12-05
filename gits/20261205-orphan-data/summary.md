# 2026-12-05 · 「其他数据」页：清理卸载时保留的残留目录

- logid: `20261205-orphan-data`
- 时间: 2026-12-05（Asia/Shanghai）
- 状态: 本地门禁通过，随 **v0.5.11** 发布
- 触发: 上一条改动让卸载默认保留配置与数据（`gits/20261205-uninstall-keep/`），
  副作用是「卸载了但没重装」会在 `apps/<id>/` 与 `webview/<id>/` 留下无人认领的目录，
  面板里既看不见也删不掉。

## 做法

- `core::list_orphans()`：扫 `apps/` 与 `webview/`，只列 `shell.db` 里没有的目录；
  跳过壳自己的 `_shell` 分区；递归算体积与最新修改时间（读不到的条目跳过，不整页失败）。
- `core::remove_orphan(app_id, remove_data, remove_config)`：删除选中部分，返回释放字节数。
  三道闸：只接受目录名（拒绝 `../` 等路径）、拒绝仍处于安装状态的应用、拒绝 `_shell`。
- 面板：壳菜单新增「其他数据…」→ 独立视图（`renderOrphans`），
  汇总「N 个应用 · 共 X」+ 每行「数据 / 配置 / 最后改动 / 清理」，顶部「全部清理」；
  删除前 `confirm`，删完刷新列表。Esc / 返回箭头回到应用列表（沿用现有视图机制）。
- `data.orphans` / `data.orphans.remove` 是**面板命令**（与 `apps.*` 同一路由），不是应用能力，
  不新增 app 权限、不进 `sys.info.caps`。

## 顺手修的偶发失败

`svcproxy::tests::forward_fails_when_upstream_is_closed` 原先写的是
「bind(0) 拿端口 → drop → 期望连接失败」。这个用例和同 run 的其它 bind(0) 用例并行，
刚释放的临时端口可能立刻被别的线程抢走，于是 connect 成功、断言随机炸
（本机 10 次里复现 1 次，打在 CI 上就是一次假红）。改成换新端口重试最多 8 次，
12 次连跑全绿。

## 验证

- `cargo fmt --check` / `cargo clippy --locked --all-targets`（仅既有 unused-import 警告）/
  `cargo test --locked --all-targets` 210 + 6 全绿（新增 `list_orphans_only_reports_unregistered_dirs`、
  `remove_orphan_deletes_only_selected_parts`、`remove_orphan_rejects_registered_app_and_unsafe_names`、
  `orphans_view_is_wired`）。
- 面板页：从 `src/panel.rs` 抽取真实 `PANEL_HTML` + 假 host（临时文件，不入库），
  在浏览器里核对汇总、三行数据（含"只有配置没有数据"）、清理按钮、返回箭头；内联 JS 单独 `node --check`。
- 真机仍待走 `docs/verification.md` §5 的新增行。

## 注意

- 清理是**不可恢复**的删除，所以列表只显示注册表外的目录、且删除前必确认。
- 体积统计是 best-effort（跳过坏文件/无权限项），与资源管理器的数字可能有小差。
- 本页只管「残留」；已安装应用的占用要不要也做成一个面板（每应用多少 MB），还没做。
