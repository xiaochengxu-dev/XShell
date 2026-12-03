# 修复记录：测试台两个误报（20261203-test-pwa-fix）

- logid: `20261203-test-pwa-fix`
- 时间: 2026-12-03（Asia/Shanghai）
- 目标: 用户贴来 v0.4.1 测试台日志，要求看两个红项：`列共享目录 × EINVAL: 路径不能为空`、
  `fs.dir.request（反例）✗ 未按预期被拒`。

## 结论

两处都是**测试台自己的问题**，壳的行为符合契约，不需要改 Rust、不需要发 v0.4.2。

### 1. `fs.list { rel: "" }` → `EINVAL: 路径不能为空`

契约 [docs/xshell-v0-设计与实施计划.md §8.4](../../docs/xshell-v0-设计与实施计划.md) 写得很清楚：
`rel` 可**省略**表示授权根，**显式空串视为非法参数**。实现两端一致——
`capability::resolve` 在缺省时给 `String::new()`，`util::normalize_rel_path` 对空串报错。
测试台 `shared.list` 却写成了 `rel: ''`，于是 `fs.list` 在真正列目录之前就被参数校验挡住。
同一页的 `bad.forged_dir` 也带着 `rel: ''`（这次靠「先查 grant 再校验 rel」的顺序蒙对），一并去掉。

### 2. `fs.dir.request` 反例未按预期被拒

`bad.perm` 的意图是验证「未批准 `fs.dir.request` 时调用 → `EPERM`」，但同一份安装为了跑
「申请共享目录」又必须批准它。已批准的安装里创建成功是**正确行为**，旧代码用 `expectReject`
一律按失败打 ✗，所以每跑一次就多一个 `probe-*` 授权（日志 `fs.dirs` 里的
`probe-1796022513509` / `probe-1796269420364` 就是两次误报的残渣）。

## 改动

| 文件 | 改动 |
|---|---|
| `test-pwa/index.html` | `shared.list` 省略 `rel`；`bad.forged_dir` 去掉 `rel: ''`；`bad.perm` 先读 `sys.info.granted_perms` 再定预期（未批准断言 `EPERM`，已批准打「✓ 创建成功（预期）」），slug 固定 `probe-perm`；按钮移到「能力门禁」 |
| `test-pwa/sw.js` | `CACHE` `xshell-test-v1` → `v2`，并注明「改页面必须改缓存名」 |
| `README.md` | 「未授权能力」反例标注适用条件；补 SW 缓存改名提醒 |
| `docs/verification.md` | §3「反例：未授权能力」补上已批准时的预期 |

## 验证

- 桩桥模拟（`sys.info` / `fs.list` / `fs.dir.request`）：已批准分支输出「✓ 已批准，创建成功（预期）」，
  未批准分支输出「✓ 已拒绝 EPERM」；`shared.list` 省略 `rel` 后返回 `items`，不再 `EINVAL`。
- 提交前门禁：`cargo fmt --check` / `cargo clippy --locked --all-targets` /
  `cargo test --locked --all-targets` / `tools/check-exe.ps1` 全绿。
- 真机复跑需重开测试台窗口（SW 是 cache-first，旧缓存要等 `sw.js` 变化后才更新）。

## 未做

- 没有放宽壳对 `rel: ""` 的校验——那是改契约（§8.4 + `resolve` + 单测），不在本次范围。
- 没有清理历史 `probe-*` 授权：它们只能在壳面板里手工撤销，不在仓库侧。
