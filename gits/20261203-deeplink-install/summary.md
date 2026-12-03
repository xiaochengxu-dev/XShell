# 深链与一键在线安装（`xshell://`）+ catalog↔manifest 门禁（summary）

- logid: `20261203-deeplink-install`
- 时间: 2026-12-03 (Asia/Shanghai)
- 基线: `55171df fix(update): 从 .old 启动时回滚不生效 + 先自愈再处理 CLI（v0.5.2）`
- 目标: 用户「写个计划、审核计划、然后实施」——把站点上的「复制地址 → 切壳 → 粘贴」
  压成「点一下就装」；顺带修掉审核阶段发现的 catalog 与 manifest 真实漂移。

## 结论：三句话的现状（比 12-02 的判断又变了一格）

| 当时 | 现在 |
|---|---|
| 没有自更新 | 已有（v0.5.1/0.5.2，`latest.json` + sha256 + `.old` 回滚） |
| 没有商店 | 应用目录已在线（`www/catalog.json` + 详情页）；插件目录另有签名体系（v0.6） |
| 没有深链 | **本次补齐**：`xshell://install?url=<manifest>` + 单实例管道转交 |

## 改动

### `xshell`（壳）

| 文件 | 改动 |
|---|---|
| `src/protocol.rs`（新） | `xshell://` 注册（HKCU，幂等，**不覆盖别人的协议**）、URI 解析、`https` 校验、8 个单测 |
| `src/ipc.rs`（新） | 命名管道：首实例监听 / 第二实例转交（重试 3s）、3 个单测（含真实往返） |
| `src/main.rs` | `--url` 解析（不进 `handle_cli`）、第二实例静默转交、`UserEvent::ExternalUrl`、协议自愈注册、`panel.ready`、去重/限流、审计 `install.deeplink` |
| `src/panel.rs` | `onExternalInstall(url)`（切安装页 + 预填 + 自动拉取）、启动时 `panel.ready` 取走早到链接 |
| `src/build_info.rs` | `--help` 增加 `--url` |
| `Cargo.toml` | windows-sys 增加 `Win32_System_Pipes`、`Win32_Security` |
| `docs/xshell-深链与在线安装.md`（新） | 契约 + 计划 + 审核记录 + 实现说明 |
| `docs/verification.md` §17 | 自动化断言表 + 10 条真机手动验收 + 注册表核对 |
| `README.md` | 已知限制补「协议注册 / 卸载 = 删键 / 被占用不覆盖」 |

### `www`（站点）

| 文件 | 改动 |
|---|---|
| `tools/gen-app-pages.py` | 详情页主按钮「在 XShell 中安装」（`data-link=xshell://…`）、「复制安装地址」改用 `manifest`；首页卡片 `data-xshell`；安装说明三步重写 |
| `assets/detail.js` / `site.js` | 协议优先 + 复制兜底（协议没注册时浏览器是静默失败）；`inShell` 时提示不递归唤起 |
| `tools/check-catalog-manifest.py`（新） | catalog ↔ 线上 manifest 一致性门禁（权限子集 / 最低壳版本相等 / 拉不到即失败） |
| `catalog.json` | **修漂移**：netdisk `minShellVersion 0.3 → 0.5`，补 `svc.local`；`updatedAt` 更新 |
| 生成物 | 4 个详情页 + 首页 + sitemap 重跑 |
| `AGENTS.md` | 提交前加跑门禁脚本；坑里记下深链契约与「权限/版本要对得上」 |

### `webhook`（发布流水线）

| 文件 | 改动 |
|---|---|
| `projects/www.sh` | 第 2 步调用 `check-catalog-manifest.py`，不一致 / 拉不到 manifest 直接 `wh_die` |

## 审核阶段发现（真实问题）

线上实测 catalog 与 manifest：

| 应用 | catalog | manifest | 结论 |
|---|---|---|---|
| music-player | 0.2；9 项 | 0.2；11 项 | 子集，OK |
| netdisk | **0.3**；2 项 | **0.5**；3 项 | **漂移**（站点说 0.3，壳按 0.5 拒绝安装） |
| markdown-editor | 0.2；4 项 | 0.2；4 项 | 一致 |
| ui | 0.0；0 项 | 无 `x_shell` | 展示值，允许 |

→ 已修 netdisk；门禁规则定为「权限子集 + 版本相等」。

## 关键事实（门禁）

| 项 | 值 |
|---|---|
| `cargo fmt --check` | 干净 |
| `cargo clippy --locked --all-targets` | 0 error（仅剩仓内既有 warning） |
| `cargo test --locked --all-targets` | **188 + 4** 全绿（新增 11 个：protocol 8 / ipc 3） |
| `tools/check-exe.ps1` | 0 项失败（图标 / 版本信息 / 清单 / DPI） |
| `webhook tests/selftest.py` | 全绿 |
| `check-catalog-manifest.py`（联网） | `catalog 与 manifest 一致：4 个应用` |
| 站点本地预览 | 详情页 3 个 CTA、安装地址 = manifest URL、三步说明正确（见 `.screenshots/deeplink-detail.png`） |

## 决策与取舍

1. **只预填，不安装**：深链不是授权通道；权限审批仍是唯一授权点。
2. **不覆盖别人的 `xshell` 协议**：写之前读 `shell\open\command`，不是自己的就跳过（宁可退化成复制）。
3. **第二实例静默退出**：带链接时经管道转交；3s 超时才回退旧「已在运行」对话框。
4. **不发版、不升版本号**：版本留给发版时统一升（`Cargo.toml` 仍是 0.5.2）。
5. **catalog 的 `permissions` 是子集**：不要求与 manifest 相等（music-player 有 2 项内部权限没对外展示）。

## 未完成 / 需要人工确认

- **真机手动验收**：`docs/verification.md` §17.2 的 10 条（需要浏览器 + 真壳；协议注册要壳至少跑过一次）。
- **首次协议写入**：本机跑一次壳后 `HKCU\Software\Classes\xshell` 才存在；之前站点按钮会静默失败（复制兜底可用）。
- **发布**：`www` 与 `webhook` 的改动要各自 push 才生效（webhook 改完等下一次作业，不是没部署成功）。
- **壳发版**：本次只落代码；下次 tag 时把版本升到合适号位并走一遍 Release → 香港同步。
- 未做：已装应用点安装 → 直接打开；`xshell://app/<id>` 深链（等安装路径稳定再议）。
