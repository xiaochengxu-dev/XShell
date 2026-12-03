# 发布 0.5.5：磁贴显示 manifest 的 short_name（summary）

- logid: `20261203-short-name-tile`
- 时间: 2026-12-03（Asia/Shanghai）
- 基线: `e4d5044 feat(panel): 磁贴改用 manifest 的 short_name` + `98fd17e release: 0.5.5`（tag `v0.5.5`）
- 目标: 用户反馈「磁贴里应用名被截断（Xiaochengx…），手动改名太麻烦」。PWA 的 `short_name`
  本来就是给主屏图标/磁贴的短名，壳之前只读 `name`。

## 链路结果

```
tag v0.5.5 → GitHub Release(v0.5.5) → webhook(release 事件) → 香港同步
  → /xshell.exe 302 /dl/xshell-0.5.5.exe（4,525,056 B）
  → /latest.json version=0.5.5 sha256=4e3bf720…（已线上核对）
```

| 项 | 值 |
|---|---|
| Release | `v0.5.5`，非 draft / 非 prerelease，4 个资产（exe 4,525,056 B） |
| 站点 | `latest.json` 已是 0.5.5；`/xshell.exe` → 302 `/dl/xshell-0.5.5.exe` |
| 哈希 | GitHub `SHA256SUMS.txt` 与站点 `latest.json.sha256` 同为 `4e3bf7208b46…3c33` |
| 本地门禁 | fmt / clippy / test（195 + 4）/ check-exe（ProductVersion 0.5.5）全绿 |
| Release 流水线 | success，含「复核已发布的资产」 |

## 改了什么

1. 磁贴标题用 `short_name`（面板显示壳算好的 `AppView.label`），窗口标题仍用全名；
   没声明 `short_name` 的应用退回全名，不会变空白。
2. 搜索同时匹配短名 / 全名 / origin。
3. DB schema v5（`apps.short_name`）+ **回填**：升级时从已存 manifest 快照里取
   `short_name`，已装应用不用重装、不用等下一次更新，磁贴立刻是「XUI」。
4. 不做手动重命名界面（用户明确说逐个改名太麻烦）。短名由站点 manifest 决定：
   站点改一次、装它的所有人受益（`ui` 站本来就有 `"short_name": "XUI"`）。

## 验证

- 单测：`short_name` 归一化（trim / 空白视为未声明）、v4→v5 迁移与回填、
  `list_views` 的 label 回退全名。
- 面板：抽取真实 `PANEL_HTML` + 假 host 渲染，磁贴显示「XUI」（`name` 仍是全名）。
- 线上：Release 资产哈希与站点 `latest.json` 一致。

## 遗留

- 短名只影响磁贴，窗口标题/权限页仍显示全名——这是有意的（磁贴窄、标题栏宽）。
- 已装应用若当初安装时 manifest 里没有 `short_name`，磁贴仍是全名；等站点补上并更新一次即可。
- 「去掉原生标题栏」尚未做（需要 `ui` 站声明 `window.frameless` 并自绘极简标题栏），
  壳侧能力（`win.chrome`）已具备。
