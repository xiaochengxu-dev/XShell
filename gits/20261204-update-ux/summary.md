# 2026-12-04 · 面板更新交互：单个转圈、批量进「更新」页

- logid: `20261204-update-ux`
- 时间: 2026-12-04（Asia/Shanghai）
- 基线: `288b415 release: 0.5.9`（tag `v0.5.9`；feature 提交 `4bcecd2`）
- 目标: 用户反馈「更新时选的是一个，展示却是整体，页面还晃」。根因是**所有提示都插在
  `#main` 顶部**（`toastBanner` 的 `main.insertBefore`），一条横幅把整个磁贴网格顶下去；
  单个应用的检查结果也因此在整页范围内播报，而不是落在被选中的应用上。

## 链路结果

```
tag v0.5.9 → GitHub Release(v0.5.9) → webhook(release 事件) → 香港同步
  → /xshell.exe 302 /dl/xshell-0.5.9.exe（4,524,544 B）
  → /latest.json version=0.5.9 sha256=75a3fb45…74d1（已线上核对）
```

| 项 | 值 |
|---|---|
| Release | `v0.5.9`，非 draft / 非 prerelease，4 个资产（exe 4,524,544 B / SHA256SUMS 77 B / THIRD-PARTY-NOTICES 1,165,737 B / LICENSE 1,072 B） |
| 站点 | `latest.json` 已是 0.5.9（`releasedAt` 12:45:18Z）；`/xshell.exe` → 302 `/dl/xshell-0.5.9.exe`；HEAD 200，长度一致 |
| 哈希 | GitHub `SHA256SUMS.txt` 与站点 `latest.json.sha256` 同为 `75a3fb452959…74d1`；经 302 下载复算一致 |
| 本地门禁 | fmt / clippy / test（200 + 6）/ check-exe（ProductVersion 0.5.9）全绿 |
| Release 流水线 | `47336700727` `completed success`（含「复核已发布的资产」） |

## 做法

1. **提示浮层化**：`toastBanner` 改为 body 下的 `#toasts`（`position:fixed`，底栏上方），
   不参与 `main` 布局；最多 3 条、3.8s 淡出。安全提示 `showAlert` 本来就是 fixed，保持不动。
2. **单应用**：右键「检查更新」→ `state.checking` 只让该磁贴加 `.working`：
   图标变暗 + 图标中心转圈（`.tile.working .ico::after`，纯 CSS，不新增占位元素）；
   回包后 ✓ / ! 徽标 1.4s 自动复原。不切视图、不弹横幅。
   新增权限的单应用检查仍然进「更新应用」审批页（契约不变）；后台检查则只亮磁贴点 + 浮层。
3. **批量**：新增「更新」页（页头入口：有 `pending_update` 时出现「更新 N」；菜单：全部更新…）。
   顶栏「全部更新 / 停止」+ 固定进度条；逐行固定 58px 高、右侧 84px 控件槽位，
   检查中只换行内状态，页面不上下跳。壳的每个回包都带 `app_id`，批量按行认领；
   遇到新增权限时整批停在该行等「审阅」，批准 / 暂不更新后继续（不离开「更新」页）。
4. **壳侧**：`onUpdateNone` / `onUpdated` / `onUpdateError` 补 `app_id`；
   `pending` 槽被占用时回 `onUpdateQueued`（以前直接 return，批量那行会永远停在「检查中」）；
   `install.commit` 接受可选 `app_id`，待审批被换成别的应用时拒绝，防止把权限批错对象。
5. 列表重渲染保住 `scrollTop` 与磁贴焦点（后台回包不再让列表跳回顶部）。

## 验证

- 门禁：`cargo fmt` / `cargo clippy --locked --all-targets` / `cargo test --locked --all-targets`
  （200 + 6 全绿，新增 `panel_update_feedback_does_not_shift_layout`）。
- 面板：从 `src/panel.rs` 抽取真实 `PANEL_HTML` + 假 host（写在 `.tmp/`，不入库），
  在浏览器里跑：列表 / 单个检查中 / 已是最新 / 单应用审批 / 批量检查中 / 批量待确认 /
  批量批准 / 批量暂不更新 / 浅色 / 400×580 与 420×680。
  截图（本机 `.screenshots/`，已被 .gitignore）：`update-single-ring.png`、
  `update-single-latest.png`、`update-single-review.png`、`update-page.png`、
  `update-batch-paused.png`、`update-batch-done.png`、`update-batch-skipped.png`。
- 真机仍待逐条走 `docs/verification.md` §18.2（WebView2 的字体与 DPI 和浏览器预览可能有 1–2px 差异）。

## 注意

- 单个检查的「进度」是**不确定态**（manifest 拉取没有字节进度），所以是旋转环而不是百分比；
  只有批量顶栏用「已检查 n / N」表示完成度。
- 批量不绕过权限：Apple 的「全部更新」没有审批步，XShell 有。遇到新增权限时批量会停止，
  这是有意的——否则一次点击就能扩大出网/剪贴板等权限范围。
- 更新页的「结束」不是取消已完成的检查，只是结束这一批（结果保留，待确认行仍可「审阅」）。
- **文档提交错位（已知）**：改的过程中另一个会话提交并推送了 `8933987 docs(xshell-test)`，
  把 `docs/verification.md` §18 与 README 的更新说明一起带进了那条提交（消息里没提）。
  内容是对的，但历史里这次 UI 变更的文档没有和 `src/` 同一条提交；再遇到并发改动时，
  先 `git status` 看别人的未提交文件，别让自己的文档改动被顺手提交。
- **1 个 tag 只发一次**：本次 tag `v0.5.9` 与 Cargo.toml 一致，发布门禁已挡重复字节；
  不要为了「重跑」删 tag 重推。
