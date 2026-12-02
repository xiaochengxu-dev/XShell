# 决策链（20261202-release-0.4.1）

## ADR-1 首个发布直接发 0.4.1，不回退成 0.4.0

- **背景**：v0.4.1 的功能（定时 manifest 更新检查 + 面板「应用扩展」）已合入，版本号停在 0.4.0。
- **决策**：`2298f04 release: 0.4.1` 对齐版本后，直接 tag `v0.4.1` 发布。
- **为什么不选「先发 0.4.0，再发 0.4.1」**：0.4.0 从未发布过，退回 0.4.0 要么砍功能、要么发一个
  名不副实的版本；首个发布把已合入的东西一起发更诚实。
- **回退**：删 tag + 删 Release（`gh release delete v0.4.1 --yes` + `git push --delete origin v0.4.1`），
  版本号回 0.4.0 再重来。

## ADR-2 自动发版 + 事后手写说明（照 VitalTray 的做法）

- **决策**：`draft: false`，tag 一推就公开；说明先由 `generate_release_notes` 生成，
  随后 `gh release edit --notes-file` 换成手写版。
- **理由**：这是首个发布，自动生成的 notes 只有 commit 列表，对外不可读；而 draft 模式需要
  「记得去点发布」的人，忘了就是 tag 有、包没有。
- **代价**：手写说明要人写；忘记换的话对外仍是 commit 列表（不致命）。
- **回退**：想改成人工把关，把 `draft` 改 `true` 即可。

## ADR-3 tag 用 annotated + 一句话变更

- **决策**：`XShell v0.4.1 — 定时 manifest 更新检查（启动 5 分钟后 + 每 24h）+ 面板「应用扩展」`。
- **理由**：与 VitalTray 的 tag 风格一致；`git tag -n` / `gh api` 能直接看出这一版的主题，
  比裸 tag 更适合「一堆 tag 里找某次改了什么」。
- **代价**：写 tag 消息多一步；发错要 `git tag -d` + 重推。

## ADR-4 再升 action-gh-release 到 v3.0.5（node24）

- **决策**：发布成功后 CI 仍报 Node 20 弃用（`softprops/action-gh-release@v2.6.2`），升到
  `v3.0.5`（`using: node24`），SHA 重新钉死。
- **为什么不直接跳 upload-artifact v7**：dependabot 已开 PR（`upload-artifact-7.0.2`），
  大版本单独 review + 跑一次 CI 再合，不和发版混在一个提交里。
- **回退**：改回 v2 的 SHA 注释即可；功能面没有变化（`files` / `prerelease` / `generate_release_notes` 都兼容）。

## ADR-5 发版记录进 gits/

- **决策**：`gits/20261202-release-0.4.1/{summary,decision-chain}.md`，与代码提交分开。
- **理由**：仓库既有惯例是「一批变更配一份 gits 记录」；发版是可回溯的里程碑，
  记录里保留 tag、run id、哈希与复验结论，比散在聊天里可靠。
- **代价**：每次发版多两个文件；内容以事实表为主，不写流水账。
