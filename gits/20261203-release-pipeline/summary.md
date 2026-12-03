# 发布链路收尾：tag → Release → webhook → 香港同步 → 版本化下载（summary）

- logid: `20261203-release-pipeline`
- 时间: 2026-12-03 (Asia/Shanghai)
- 基线: `176f1c1 docs: 发布链路补上 webhook 秒级触发（timer 兜底）`
- 目标: 用户「审查 并 收尾」——把上一轮铺开的发布链路（Release / webhook / 香港同步 / 下载站）
  逐项核一遍、把散在四个仓的改动对齐、删掉旧路径与临时产物。

## 结论：现在的链路

```
git tag → GitHub Release
  ├─ 秒级：release 事件 → webhook.xiaochengxu.dev → mf01 worker(projects/xshell-release.sh)
  │        → ssh 香港 `systemctl start xshell-sync.service`
  └─ 兜底：香港 xshell-sync.timer 每 15 分钟跑同一脚本
        ↓（香港本机，顺序固定）
  dl/xshell-<version>.exe（不可变）→ live/redirect.conf（/xshell.exe 302 过去，版本变了才 reload）
        → live/latest.json（version/sha256/size/versionedUrl/notes/notesUrl）
        → 页面「本次更新内容」由 notes 渲染
```

四个仓的分工（这次收尾时定下来）：

| 仓 | 放什么 | 不放什么 |
|---|---|---|
| `xshell` | Rust 源码、契约/设计文档、gits 记录 | 站点文件、运维脚本 |
| `xshell-web` | 只放会被 rsync 到线上 `current/` 的站点文件 + 手动兜底脚本 | 服务器运行时脚本（`tools/` 不部署） |
| `webhook` | 发布流水线 `projects/*.sh`、hook 注册脚本（跑在 mf01） | 服务器配置副本 |
| `ops`（私有） | 只存在于机器上的运行时文件与配置快照（`servers/hk/xshell/`、`servers/hk/systemd/`、`servers/hk/nginx/`） | 部署逻辑 |

## 关键事实

| 项 | 值 |
|---|---|
| xshell 门禁 | fmt 干净；clippy 0 warning；`cargo test --all-targets` **134 + 4** 全绿；`check-exe.ps1 -ExpectedVersion 0.4.1` 0 项失败 |
| webhook selftest | 32 项全绿（新增 release 事件：入队/去重/prerelease/action/反向 push） |
| 站点 | `/xshell.exe` → 302 `/dl/xshell-0.4.1.exe`；`/latest.json` = 0.4.1、sha256 `ad9278d3…`、`notes` 1025 字 |
| 香港 | `dl/xshell-0.4.1.exe` 3,869,184 B 不可变；`live/` 只有 latest.json / redirect.conf / .state.json / .sync.lock（旧 `bin/` 与 `.state.json.bak` 已删） |
| 线上脚本 = 仓内 | `sha256(xshell-sync-release.py)` = `7d5f3d95ea05…`（ops 仓 ↔ 香港一致） |
| nginx 快照 | `ops/servers/hk/nginx/{xiaochengxu-static,xiaochengxu.dev}.conf` 与线上**逐字节一致**（归一化 CRLF 后） |
| 旧副本清理 | 老 `deploy/hk/*.conf`（webhook 仓）已删；`bin/xshell.exe` 已删；`tools/hk/`（站点仓）已删 |
| 遗留 | mf01 在收尾时**连不上**（cf01 WireGuard 超时），最后一次 `a9c835c` 的部署与 webhook 投递待确认 |

## 本轮收尾做的事

1. 三个仓的未推送提交（`xshell d014029`、`webhook a9c835c`、`ops 2b5004d`）逐个 review 后推送。
2. 复核四套门禁（见上表），全部通过。
3. 删掉香港的旧路径与临时产物：`bin/xshell.exe`、`live/.state.json.bak`。
4. 修掉 nginx 注释里指向已不存在的 `tools/hk/` 的旧路径（线上 + ops 快照同步改）。
5. 文档对齐：`docs/verification.md` §14 补「站点同步两条路 + 五步顺序 + 302/versioned/notes」；
   `docs/xshell-自更新设计.md` 明确「下载用 `versionedUrl`，不要请求会 302 的 `url`」。
6. 记下待办：自更新仍是**方案**（`docs/xshell-自更新设计.md`），未实现。

## 未完成 / 需要人工确认

- **mf01 连通性**：收尾时 `ssh -J home mf01-lan` 超时（cf01/VPN 侧断）。恢复后确认
  `git -C ~/webhook log -1` 是 `a9c835c`、`systemctl is-active webhookd webhook-worker`；
  若 webhook 投递已失败，用 `gh api repos/xiaochengxu-dev/webhook/hooks/<id>/deliveries/<id>/attempts -X POST` 重投。
  期间站点同步不受影响（香港 timer 独立工作）。
- **首个真实 release 事件**：`v0.4.1` 之外还没打过新 tag；下个 tag 才真正走一遍 GitHub→webhook→香港。
- 自更新（应用自替换）按设计文档待实现；`latest.json` 已具备所需字段。
