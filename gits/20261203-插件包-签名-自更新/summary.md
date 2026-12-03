# 2026-12-03 · 插件包/签名体系 + 壳自更新

## 一句话

把「插件怎么装、谁签的、怎么更新、怎么发」从“散落约定 + 私有脚本”收成一套可执行的机制：
`.xplugin` 包 + Ed25519 签名 + 信任存/撤销 + `pkg.install`/`pkg.catalog` + GUI 自更新，
并补了两份可照着做的开发指南。

## 交付物

| 类别 | 内容 | 关键提交 |
|---|---|---|
| 包与安装 | `.xplugin` 格式、`pack`（含 `--with-exe`）、verify/install/list/remove/rollback、降级闸 | `dbfd954` `974b59e` `63e1375` |
| 签名与信任 | Ed25519 keygen/sign/verify、trust import/list/remove、`--scope`、撤销清单、catalog 签名 | `756caba` `28fc93f` `5699e21` `107a1af` |
| 应用侧 | `pkg.list`/`pkg.read`/`pkg.install`/`pkg.catalog`、共享插件扫描、引擎托管 UI、插件市场 | `d579892` `26b3b1d` `9984a17` `de03167` |
| 自更新 | 自动/手动检查、下载校验、确认重启、回滚 | `8f42510` `55171df` |
| 文档 | 壳侧/应用侧开发指南、0.6 设计、密钥管理、自更新设计 §10–§11 | 见各仓 `git log` |

## 验证

- 壳：`cargo test` **177 passed**；fmt/clippy 干净；v0.5.0 / v0.5.1 / v0.5.2 三次 release CI 全绿。
- 真机：keygen → trust → 未签名拒装 → sign → verify → install(shared) → 再装保留上一版 → rollback；
  撤销 key/包后 verify 拒绝；`--scope app` 的 key 签不出 shared；`plugin pack` 含真实引擎 47.5 MB 打包并安装成功。
- 更新：0.5.1 检测到 0.5.2；隔离目录 apply-update 替换；真实升级；`.old` 回滚；审计有 `update.self.check`。
- 应用：线上 build 已发布两轮，门禁（`node --check` / L1 / UI hooks）全过。

## 关联

- 设计：[`docs/xshell-v0.6-插件包与签名设计.md`](../docs/xshell-v0.6-插件包与签名设计.md)、
  [`docs/xshell-自更新设计.md`](../docs/xshell-自更新设计.md)、
  [`docs/插件开发指南.md`](../docs/插件开发指南.md)
- 应用侧运行时：[`music-player/docs/插件开发指南.md`](../../../work/xiaozhai-dev-music-player/docs/插件开发指南.md)
- 私有实现：`private-plugins`（未入公开仓）
