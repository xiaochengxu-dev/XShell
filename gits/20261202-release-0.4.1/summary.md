# 发版记录：XShell v0.4.1（首个发布）

- logid: `20261202-release-0.4.1`
- 时间: 2026-12-02 22:40 (Asia/Shanghai)
- 发版 commit: `49d6edc ci: upload-artifact 再升到 v6.0.0（v5 仍是 node20）`
- tag: `v0.4.1`（annotated，`872bfc1`）
- 目标: 用户「参考 D:\work\batteryhub 是先自动 release？也帮我运行起来」——按 VitalTray 的做法
  走一遍「打 tag 即自动发版 → 发布后回验 → 换手写说明 → 记档」。

## 结论

首个 Release 已发出：<https://github.com/xiaochengxu-dev/XShell/releases/tag/v0.4.1>

- 触发方式：`git tag -a v0.4.1 && git push origin v0.4.1`，Release 工作流 `46904823465` **success**。
- 流水线逐门通过（这是发布链硬化后第一次真跑）：tag 版本一致（`v0.4.1` ↔ `0.4.1`）→
  格式 / clippy / 单测（134 + 4）→ 构建 → 资源门禁（含 `ProductVersion=0.4.1`）→
  `--version` 四行断言（版本 / commit / bridge 0.4 / repo）→ `SHA256SUMS.txt`（LF）→
  第三方许可清单硬门禁（164 组件 / 88 段原文 / 缺 0）→ 发布 → **发布后回验**（拉回资产比对哈希）。
- 发布物 4 个：`xshell.exe`（3778.5 KB）、`SHA256SUMS.txt`、`THIRD-PARTY-NOTICES.txt`（1021.1 KB）、`LICENSE`。
- 独立复验（下载回来自己算）：`sha256(xshell.exe) = ad9278d3…5b8b72d`，与 `SHA256SUMS.txt` 一致；
  exe 的 VERSIONINFO = `0.4.1` / `xiaochengxu-dev`。
- 发布说明：先由 `generate_release_notes` 自动生成，随后用
  `gh release edit v0.4.1 --notes-file …` 换成手写说明（覆盖 v0.4.x 全部内容，因为这是首个发布）。
- 顺手修掉最后一个 Node 20 告警：`softprops/action-gh-release` → `v3.0.5`（node24，仍钉 SHA）。

## 关键事实

| 项 | 值 |
|---|---|
| Release run | `46904823465`（success，含「复核已发布的资产」这一步） |
| CI run（tag 上） | 同时触发，用于兜住 main 分支上的门禁回归 |
| exe 大小 | 3,868,928 B（3778.5 KB） |
| 组件数（notices） | 164 个依赖、88 段许可原文、缺原文 0 |
| 发布后回验 | 工作流内自动一次 + 本次手工再验一次，哈希一致 |
