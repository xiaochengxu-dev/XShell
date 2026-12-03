# 决策链（20261203-release-pipeline）

收尾时对「发布链路怎么摆」做的几个取舍。每条记「选了什么 / 为什么不选另一条 / 后悔怎么退」。

## ADR-1 下载改「版本化文件 + 302」，不再原地覆盖

- **决策**：每个版本落 `dl/xshell-<version>.exe`（不可变），`/xshell.exe` 由 `live/redirect.conf`
  302 过去；302 带 `no-store`，`/dl/` 带一年 `immutable`。
- **为什么不选「同一个文件反复覆盖」**：虽然 `rename(2)` 本身是原子的、读者不会读到半截，
  但「同一 URL 背后字节会变」对**续传**和**外部缓存**不友好；日志里也看不出用户下的是哪一版。
- **代价**：多一跳 302；服务器要留旧版本文件（目前不清理，单个 3.8MB，量很小）。
- **回退**：把 `live/redirect.conf` 改回 `alias` 段并 reload，即可退回单文件模式。

## ADR-2 同步动作留在香港，mf01 只做触发

- **决策**：mf01 的 worker 收到 release 事件后只 `ssh hk systemctl start xshell-sync.service`；
  真正的下载/校验/落盘在香港本地。
- **理由**：mf01 在境内，实测拉 `github.com/.../releases/download/...` **60s 0 字节超时**（exit 28）；
  香港拉 GitHub 正常。让文件走「香港 ↔ GitHub」这一跳，避免「GitHub → mf01 → rsync → 香港」。
- **代价**：mf01 需要能 ssh 香港（已有现成的 `~/.ssh/autional_hk`，站点流水线本来就用它）。
- **回退**：若哪天香港出口受限，可改成 mf01 下载后 rsync 过去（多一跳，逻辑要重写校验）。

## ADR-3 香港运行时脚本放 `ops`，不放站点仓

- **背景**：最初把 `xshell-sync-release.py` / systemd 单元放在 `xshell-web/tools/hk/`。
- **决策**：迁到 `ops/servers/hk/xshell/{sync,migrations}` 与 `ops/servers/hk/systemd/`。
- **为什么不选站点仓**：`deploy_hk_static` 用 `--exclude='tools/'`，放那里的脚本**不会被部署**，
  改了只能手工 scp——「改了不生效」是最坏的坑；同时会和 ops 的快照形成第二份真相。
- **代价**：改动要手动 `scp` + `systemctl daemon-reload`（ops 仓 README 里写了步骤）。
- **回退**：无（这条是纠正，不是权衡）。

## ADR-4 复用 webhook 队列，不另建「mf01 自动处理服务」

- **决策**：`webhookd` 增加 `events: ["release"]` 支持，注册 `xshell` 项目，流水线
  `projects/xshell-release.sh`。
- **为什么不另起服务**：mf01 上已有串行队列、作业日志、失败重查、自更新部署；再造一套等于把
  运维面翻倍，且它对 HK 只是「触发」这一件事。
- **代价**：webhookd 多一个事件分支（已加 6 个 selftest 用例）；`.env` 需要 `HOOK_SECRET_XSHELL`
  （接收端启动时读，改了要重启 webhookd）。
- **回退**：把 `xshell` 项目从 `config/projects.json` 移除即可（接收端 10s 热加载），站点仍有 timer 兜底。

## ADR-5 `latest.json` 由服务器生成，nginx 用 include 指向 `live/`

- **决策**：`/latest.json` 走 `location = /latest.json { root .../live; }`；站点仓库里那份只作兜底。
- **理由**：站点部署会把 `current/` 换成新 release 目录，如果版本信息放在站点文件里，每次部署都会
  回滚成仓库里的旧值（实测过一次）。`live/` 不在部署范围内，天然免疫。
- **代价**：nginx 多一个 location 段；改配置要 `nginx -t` + reload（ops 快照里留了备份文件名）。
- **回退**：删掉该 location，`/latest.json` 回落到站点目录里的静态文件。
