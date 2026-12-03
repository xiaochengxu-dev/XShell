# 发布 0.5.3：深链 `xshell://` 一键在线安装（summary）

- logid: `20261203-release-0.5.3`
- 时间: 2026-12-03 (Asia/Shanghai)
- 基线: `e0152b8 release: 0.5.3`（tag `v0.5.3`）
- 目标: 用户「发」——把深链能力真正交到用户手里（线上按钮已上线，但老壳没有深链）。

## 链路结果

```
tag v0.5.3 → GitHub Release(v0.5.3) → webhook(release 事件) → 香港同步
  → /xshell.exe 302 /dl/xshell-0.5.3.exe（4,515,328 B，不可变）
  → /latest.json version=0.5.3 sha256=e51c8281b454…（已线上核对）
```

| 项 | 值 |
|---|---|
| Release | `v0.5.3`，非 draft / 非 prerelease，4 个资产（exe / SHA256SUMS / THIRD-PARTY-NOTICES 1.1 MB / LICENSE） |
| 站点 | `latest.json` 已是 0.5.3；`/xshell.exe` → 302 `/dl/xshell-0.5.3.exe`；`versionedUrl` HEAD 200 |
| 本地门禁 | fmt / clippy / test（188 + 4）/ check-exe（ProductVersion 0.5.3）全绿 |
| Release 流水线 | `completed success` |

## 本次发布包含

1. `c1fb432` 深链 `xshell://install?url=<manifest>`：协议登记、单实例管道转交、面板预填 + 自动拉取；
   站点（www）按钮与 catalog↔manifest 门禁同批上线。
2. `a6b303a` **门禁踩出来的真问题**：`ipc` 的单测用了生产管道名，本机有壳在跑时，
   测试消息被那个壳当成外部链接处理（审计里留下 `install.deeplink: https://example.com/…`），
   测试自己反而超时。修法：管道名参数化，测试用 `xshell-invoke-test-<pid>-<n>`。
3. `e0152b8` 版本 0.5.3。

## 节奏（对用户意味着什么）

- **0.5.1 / 0.5.2 用户**：托盘「检查更新…」或启动 3 分钟后的自动检查 → 提示 v0.5.3 → 下载校验 → 确认重启升级。
- **0.4.1 / 0.5.0 用户**：没有自更新客户端，只能手动下载（AGENTS.md 坑里已记）。
- 升级到 0.5.3 后**首次启动**即写入 `HKCU\Software\Classes\xshell`，站点按钮从「复制地址」变成「一键唤起」。

## 遗留

- 真机验收清单（verification §17.2 共 10 条）尚未逐条走完；目前已验证：注册表写入、浏览器唤起、
  第二实例转交（`install.deeplink` → `install.fetch` 同毫秒落地）。
- 注册表当前指向开发构建（`D:\work\xiaozhai-dev\target\release\xshell.exe`）；
  用正式版启动一次会自愈到正式路径。
