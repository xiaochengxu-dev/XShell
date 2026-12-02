# 提交「组织更名 + 发布链硬化」变更（summary）

- logid: `20261202-release-chain`
- 时间: 2026-12-02 (Asia/Shanghai)
- 基线: `04d275b feat: 应用扩展 svc.*（bridge 0.4，壳只做开关+转发）+ net.fetch follow:false`
  （工作区另有未提交的权限分组 / 下载清理改动，见「关联变更」）
- 目标: 用户先后提出「仓库的组织名换了 https://github.com/xiaochengxu-dev/XShell」
  「发布链路也要看」「你帮我定吧」——即：把仓库标识改到新组织，并把发版链路体检到能安全发 0.4.0。

## 结论

1. **仓库标识换到 `xiaochengxu-dev`**：`Cargo.toml` 的 `repository`、`build.rs` 的 VERSIONINFO
   `CompanyName`、`build_info::REPO`（`--version` 与关于页「打开仓库」的唯一来源）、README 徽章、
   `LICENSE` 版权人、`docs/verification.md` 验收行；本地 `origin` 改为
   `git@github.com:xiaochengxu-dev/XShell.git`。历史审查快照（`docs/应用信息与构建信息-审查与方案.md`、
   `gits/20261130-app-identity/`）**不改**，保留当时事实。
2. **版本升到 0.4.0**：`svc.*`（bridge 0.4）已合入而 `Cargo.toml` 仍写 0.3.0，tag 门禁会拦住；
   同时 `Cargo.lock` 只变 root 版本这一行。
3. **发布链体检出 6 个会咬人的点并全部修掉**（详见 decision-chain ADR-1…ADR-6）：格式门禁在 HEAD
   就是红的、`workflow_dispatch` 会把分支名当 tag 发版、缺 clippy、`SHA256SUMS.txt` 是 CRLF、
   `--version` 自检太松、`prerelease` 写死。
4. **第三方许可清单落地**：新增 `tools/third-party-notices.ps1`，发布时生成
   `THIRD-PARTY-NOTICES.txt`（164 个组件 / 88 段原文 / 0 缺），并作为**硬门禁**；CI 也跑一遍自检。
   `webview2-com*` 三个 crate 上游包内不带 LICENSE，走 `tools/notices-fallback/webview2-rs/` 兜底。
5. **供应链加固**：workflow 里的 action 全部钉到 commit SHA（附版本注释），新增
   `.github/dependabot.yml`（github-actions + cargo 周更）；发布后增加「把资产拉回来复核 SHA256」。
6. **`--version` 增加 `bridge` 行**：发布版本与桥协议版本解耦后，发出去的 exe 必须自己说清说的是哪版协议。

## 关键事实

| 项 | 值 |
|---|---|
| 代码改动 | `src/build_info.rs`（+bridge 行、REPO）、`Cargo.toml`（0.4.0）、`build.rs`（CompanyName） |
| CI / 发布 | `.github/workflows/ci.yml`（11 步）、`release.yml`（15 步）、新增 `.github/dependabot.yml` |
| 新工具 | `tools/third-party-notices.ps1` + `tools/notices-fallback/webview2-rs/{LICENSE,crates.txt}` |
| `cargo fmt --check` | ✅ 通过（修复前 HEAD 就红：`db.rs` / `main.rs` / `service.rs` 共 9 处） |
| `cargo clippy --locked --all-targets` | ✅ 0 warning |
| `cargo test --locked --all-targets` | ✅ 132 + 4 项全绿 |
| `tools/check-exe.ps1 -ExpectedVersion 0.4.0` | ✅ 7 项全 PASS（含 `CompanyName=xiaochengxu-dev`、`ProductVersion=0.4.0`） |
| `xshell.exe --version` | ✅ `XShell 0.4.0` + commit/commit_at/built/profile/target/**bridge 0.4**/repo（新组织） |
| 许可清单 | ✅ 164 组件、88 段原文、缺原文 0、1021 KB（`target/THIRD-PARTY-NOTICES.txt`，不进 git） |
| 发布后复核 | 已加步骤：`gh release download` 拉回 `xshell.exe`/`SHA256SUMS.txt`/notices/LICENSE 再比对哈希 |

## 关联变更（本批次工作区里、不属于本轮目标）

- 面板权限按「族」分组（`src/model.rs` / `src/core.rs` / `src/main.rs` / `src/panel.rs`）；
- 已完成下载记录只留 24h（`db::prune_done_downloads`）；
- manifest 更新判定：hash 相同但声明集合变多也要重新审批（`main.rs`）。

## 提交与迁移

- 本批改为三次提交：
  - `99568fc feat: v0.4 收口——权限按域分组 + 下载记录 24h 清理 + manifest 更新判定修正`
  - `23ac77a chore: 仓库迁到 xiaochengxu-dev 组织`
  - `5d51333 ci: 发布链硬化（0.4.0 / 许可清单 / 钉 SHA / 发布后复核）`
- 仓库实际位置迁到 **`D:\xiaochengxu-dev\xshell`**（原来是 `D:\work\xiaozhai-dev`，
  `D:\xiaochengxu-dev\xshell` 只是指向它的 junction）。无法直接 `Move-Item`：DSH 会话自身
  以旧目录为工作目录，目录被占用；改为 robocopy 全量复制（排除 `target/`）到新路径，
  两端 HEAD / 工作区一致，随后在新路径重建 release 产物。
- 自启注册表项已从旧路径改为 `D:\xiaochengxu-dev\xshell\target\release\xshell.exe`。

## 未完成 / 需人工确认

- **旧目录尚未删除**：`D:\work\xiaozhai-dev` 仍是本 DSH 会话的工作目录，会话结束前删不掉；
  关掉 DSH 后执行 `cmd /c rmdir /s /q D:\work\xiaozhai-dev` 即可（新路径已验证可用）。
- 旧路径上的 `target/`（约 5.4 GB）随旧目录一起待删；新路径已重建 release 产物。
- 首次打 tag（`v0.4.0`）前建议先 `workflow_dispatch` 在 main 上走一遍「构建 + 全部门禁」。
