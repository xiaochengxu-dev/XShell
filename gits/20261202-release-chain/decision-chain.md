# 决策链（20261202-release-chain）

本轮用户明确说「你帮我定吧」，所以下面每条都记「选了 A、为什么不选 B、后悔怎么退」，
便于下次有人质疑时直接看结论与代价。契约/架构层面的决策见各 `docs/` 设计文档，这里只记本轮新出现的。

## ADR-1 版本号现在就升到 0.4.0

- **背景**：`svc.*`（bridge 0.4）已合入，`Cargo.toml` 仍为 `0.3.0`；release 的 tag 校验要求
  `v0.4.0` ↔ `0.4.0`，不升就打不了 tag。
- **决策**：本轮直接把 `Cargo.toml` 与 `Cargo.lock` 的 root 版本改成 `0.4.0`，不等发版前再动。
- **为什么不选「发版前再改」**：留 0.3.0 会让每个开发构建都自称 0.3.0，而它的 bridge 是 0.4；
  自测与 `--version` 的对齐成本高，且容易被误当已发布版本。
- **代价**：未发布期间的构建版本号领先于线上；`bridge` 与 `shell` 两个轴会同时出现在 `--version`。
- **回退**：改回 0.3.0 只是一行 + 一次 `cargo build`（`Cargo.lock` 同步一行）；发版前必须再升。

## ADR-2 保持自动发版（`draft: false`），用「发布后复核」替代人工暂存

- **决策**：tag 推送即公开 Release；新增一步在发布后 `gh release download` 把资产拉回来比对
  SHA256，对不上就让流水线红。
- **为什么不选 `draft: true`**：draft 需要一个「记得去点发布」的人；忘了就是 tag 有、包没有，
  比发错更难查。而门禁（tag 版本 / 资源 / `--version` / 许可清单）已经能拦住内容性错误。
- **代价**：一旦有问题，Release 已经公开了几十秒；补救是删 Release + `git tag -d` 重打。
- **回退**：改成 `draft: true` 只改一行，复核步骤可保留（draft 也能下载）。
- 加分项：`prerelease: ${{ contains(github.ref_name, '-') }}` 让 `v0.4.0-rc.1` 自动进预发布。

## ADR-3 第三方许可清单自己写脚本，不引入 cargo-about

- **决策**：新增 `tools/third-party-notices.ps1`：读 `cargo metadata --locked`，从本地 registry
  源码里找 LICENSE 文件，按原文去重归并，输出 `THIRD-PARTY-NOTICES.txt`。
- **为什么不选 `cargo-about`**：它需要在 CI 里 `cargo install`（每次多 2–4 分钟）并维护
  `about.toml` + Handlebars 模板；本项目只有一个二进制、依赖图稳定，脚本方案零新工具链、
  输出可 diff、失败可读。
- **代价**：许可文件识别靠文件名正则（`LICENSE*` / `COPYING*` / `NOTICE*`），crate 换个奇怪名字
  不会自动识别 → 这时 `-Strict` 会红，需要人工补。
- **回退**：真要更规范的输出（按 SPDX 分组、生成网页），换 `cargo-about`，脚本保留做兜底。

## ADR-4 许可范围只算 Windows 可达依赖，另设 fallback 目录

- **决策**：只保留依赖图中「从 root 出发、且边目标为 `cfg(windows)` 或无 target」能走到的包；
  包内没有 LICENSE 的，从 `tools/notices-fallback/<上游项目>/{LICENSE,crates.txt}` 兜底。
- **理由**：`cargo metadata` 会把 objc2 / ndk / gtk 这类**其他平台**的传递依赖也列出来，
  全算会让清单从 164 个膨胀到 369 个，还冒出 34 个「缺原文」的假警报。
  `webview2-com*` 三个 crate 的 .crate 确实不带 LICENSE（同属 wravery/webview2-rs），
  取该仓库根目录的 MIT 原文补齐，并在清单里标注「原文取自上游仓库」。
- **代价**：`target` 匹配用的是 `-match 'windows'` 的启发式，理论上 `cfg(not(windows))` 会误判；
  实际依赖图里没有这种边，且误判方向是「多算」而不是「漏算」。
- **回退**：改成完整解析 cfg 表达式（或按 `--target` 跑一次 `cargo metadata` 的替代方案）。

## ADR-5 action 钉 commit SHA，但不跟到最新大版本

- **决策**：`actions/checkout@11d5960…`（v4.3.0）、`Swatinem/rust-cache@d1527c8…`（v2.9.3）、
  `actions/upload-artifact@ea165f8…`（v4.6.2）、`softprops/action-gh-release@3bb1273…`（v2.6.2）、
  `dtolnay/rust-toolchain@3900882…`（stable 分支），各带版本注释；由 dependabot 周更。
- **为什么不顺手升到最新**：上游当前已是 checkout v7 / upload-artifact v7 / gh-release v3，
  跨大版本升级要单独验证（v7 对 runner 的要求、输入项变更），不该混在「发布链体检」里。
- **代价**：钉 SHA 后不会自动拿到上游安全修复，依赖 dependabot 的 PR 被及时处理。
- **回退**：去掉 `@<sha>` 后的注释与 SHA 改回 `@v4` 即可；或让 dependabot PR 自动合并。
- **2026-12-02 追加**：CI 报 Node 20 弃用告警（`checkout` / `upload-artifact` 被强制跑在 node24 上），
  把这两个单独提到 `checkout v5.0.0` + `upload-artifact v6.0.0`（都是 node24），仍钉 SHA；其余保持 v2/v4 不动——升大版本只按需做，
  不跟着上游最新走。

## ADR-6 权限分组只做展示层

- **决策**：`model::PERM_FAMILIES` + `family_of()` 显式表 → `PermView.family` → 面板按族渲染；
  授权仍是 `perm_grants` 逐条记录，开关逐项操作，只提供「已生效 n/m」计数与未声明折叠。
- **为什么不选「组作为授权单位」**：一次点击批量开启多项，等于把审批疲劳制度化；
  撤销可以批量、开启不能。
- **代价**：族表需要与权限表同步维护（新增权限忘记登记会落到「其他」兜底组，单元测试会提醒）。
- **回退**：删掉 `family` 字段与面板分组渲染即可，数据库与协议无改动。

## ADR-7 历史审查文档与旧 URL 不改

- **决策**：`docs/应用信息与构建信息-审查与方案.md`、`gits/20261130-app-identity/` 里旧组织名保留。
- **理由**：它们记录的是「当时仓库长什么样」（审查对象 HEAD `49d47a6`）；改写等于篡改历史，
  且 GitHub 对旧组织地址有重定向，链接不会坏。
- **代价**：全仓库 grep 仍会命中旧名，需要知道那是历史记录而非配置。
- **回退**：若坚持全仓库统一，直接批量替换后在这两份文档顶部加一句「组织已更名为…」。
