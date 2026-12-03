# XShell 自更新设计（已实现 · 方案 B）

> 状态：**已实现（v0.5.1）**｜代码：`src/update.rs` + `main.rs`（定时器 / 托盘菜单 / CLI）
> 落地前按 AGENTS.md 的规矩先定文档再改代码；本文末尾「实现说明」是实际行为。
> 关联：站点发布已全自动（`ops/servers/hk/xshell/sync/xshell-sync-release.py`），
> `https://xshell.xiaochengxu.dev/latest.json` 恒等于最新 Release 资产。

## 1. 目标 / 非目标

**目标**

- 用户不离开壳就知道有没有新版本，并能一步升上去（不必回站点手动下载）。
- 升级后用户数据（Data Root、已装应用、权限、目录授权）完全不变。
- 任何环节出问题都能回到旧版本，且不会执行未校验的文件。

**非目标**

- 不做增量更新（exe 只有 ~3.8 MB，全量替换足够）。
- 不做后台静默替换「趁用户没注意就换掉」——必须有一次明确确认。
- 不引入第三方更新框架（自研约 300 行，可控）。

## 2. 数据源

`GET https://xshell.xiaochengxu.dev/latest.json`（香港服务器从 GitHub Release 同步，
见 `ops/servers/hk/xshell/`）：

```json
{ "version": "0.4.1", "tag": "v0.4.1", "commit": "…", "sha256": "…",
  "size": 3869184,
  "url": "https://xshell.xiaochengxu.dev/xshell.exe",
  "versionedUrl": "https://xshell.xiaochengxu.dev/dl/xshell-0.4.1.exe",
  "notes": "## XShell v0.4.1 …", "notesUrl": "https://github.com/…/releases/tag/v0.4.1",
  "releasedAt": "…", "minWindows": "Windows 10 1809+", "webview2": true }
```

- **下载用 `versionedUrl`（不可变文件），不要请求 `url`**：`url` 是给人点的、会 302 到当前版本；
  更新器按 `versionedUrl` 下载，天然满足「下到的就是 manifest 描述的那一版」。
- `notes` 可直接展示成「本次更新内容」，`notesUrl` 给完整发布说明。

**信任边界**：域名写死为常量（`UPDATE_MANIFEST_HOST = "xshell.xiaochengxu.dev"`），
不做可配置更新源；manifest 里的 `url` / `versionedUrl` 必须与固定域名同源，否则拒绝。

## 3. 三个档位

| 档 | 行为 | 代价 |
|---|---|---|
| **A 只提示** | 启动 5 分钟后 + 每 24h 查一次；有新版本时面板/托盘提示「vX.Y.Z 可用」，点击打开站点下载页 | 最小改动，但用户仍要手动装 |
| **B 下载 + 确认重启**（推荐） | A 的基础上，在面板点「更新到 vX.Y.Z」→ 下载到 `%LOCALAPPDATA%\XShell\update\` → 校验 sha256 + size → 按钮变「立即重启升级」→ 自替换并重启 | 需要自替换逻辑，约 300 行 |
| **C 全自动** | 静默下载，下次启动时自动完成替换（不询问） | 风险最高：用户没预期时二进制被换掉；出问题难解释 |

推荐 **B**：把「检查」和「替换」都做掉，但替换前必须有一次点击。

## 4. 自替换机制（Windows 不能覆盖运行中的 exe）

```
当前进程 (xshell.exe, v0.4.1, PID 1234)
  ├─ 下载 → %LOCALAPPDATA%\XShell\update\xshell-0.4.2.exe.new  (校验 sha256/size)
  ├─ 用户点「立即重启升级」
  ├─ 复制到 %TEMP%\xshell-updater-<rand>.exe（新版本，从临时目录运行）
  ├─ spawn: xshell-updater --apply-update --pid 1234 --target <安装目录>\xshell.exe
  └─ 当前进程退出
        ↓
updater（新版本代码，跑在 %TEMP%）
  ├─ 轮询等 PID 1234 退出（最多 60s）
  ├─ rename target → target.old
  ├─ 复制自己 → target（此时 target 已不被占用）
  ├─ 启动 target（正常启动，非 --autostart）
  └─ 退出；下次启动时清理残留 .old
```

要点：

- `--apply-update` 必须在**单实例锁与 Data Root 选择之前**处理（与 `--version` 同级），
  否则会去抢锁、或弹目录选择框。
- 失败回滚：target 缺失而 `.old` 存在时，启动流程直接回滚（rename 回去）。
- 目录权限：exe 放在用户目录（本项目的分发形态是单文件 exe），无需 UAC；若将来装到
  Program Files 需要提权，另案处理。

## 5. 校验与安全

1. HTTPS + 固定域名；manifest 的 `url` 必须同源。
2. `sha256` + `size` 双重比对（服务器端已经保证与 Release 资产一致）。
3. 版本必须**严格更新**（`version_ge` 复用 `manifest.rs` 的比较，拒绝降级/同版本重装）。
4. 拒绝执行任何未通过校验的文件；校验失败即删除临时文件并记审计 `update.fail`。
5. 审计：`update.check` / `update.download` / `update.apply` 三个事件（成功与失败都记）。
6. 面板/托盘里的「检查更新」是**用户主动**动作；自动检查只读 manifest、不下载。

## 6. UI 落点

- 托盘右键菜单：「检查更新」→ 结果用 toast 提示（已是最新 / 有新版本）。
- 面板「关于」页：版本行下方显示更新状态与按钮（检查 / 下载 / 立即重启升级）。
- 启动 5 分钟后自动检查一次，之后每 24h（复用 `main.rs` 里已有的 `UpdateTick` 定时器思路）。

## 7. 测试计划

| 场景 | 做法 |
|---|---|
| manifest 解析 / 版本比较 / 拒绝降级 | 单测（含 malformed JSON、缺字段、大小写） |
| 校验失败 | 用本地 http 服务供给错误 sha256，断言不落盘、记审计 |
| 真实升级 | 本机装 0.4.1 → 临时把 manifest 指向 0.4.2 的构建（`XSHELL_UPDATE_MANIFEST` 仅供开发）→ 走一遍下载/替换/重启，确认 Data Root、已装应用、权限不变 |
| 回滚 | 替换后手动删掉 target，确认下次启动从 `.old` 回滚 |

## 8. 风险

- **杀软 / SmartScreen**：新 exe 从临时目录启动可能被拦；缓解：升级前后都不改签名状态（本来就没签名），
  提示用户可能出现「未知发布者」。
- **断网 / 代理**：检查失败只提示，不打扰；不重试刷屏。
- **旧版本兼容**：升级只换 exe，不动 Data Root 与 SQLite schema；schema 迁移仍走现有版本化迁移。

## 9. 工作量

约 300 行 Rust（`update.rs` + `main.rs` 接线 + 面板/托盘 UI）+ 4 个单测 + 1 次真实升级演练。

---

## 10. 实现说明（v0.5.1 实际落地）

| 项 | 实现 |
|---|---|
| 自动检查 | 启动 3 分钟后查一次，之后每 24h（`update.self.checked` 节流）；**只查清单，不下载** |
| 手动检查 | 托盘菜单「**检查更新…**」；或 CLI `xshell.exe --check-update`（打印结果，脚本可用） |
| 有新版 | 弹「发现新版本 vX」：显示 notes 摘要 → 用户点「是」才下载（≤64 MiB，只下 `versionedUrl`） |
| 下载后 | 校验 size + sha256 → 弹「立即重启升级？」→ 是 → 启动 updater 并退出当前进程 |
| 替换机制 | 新版本拷到 `%TEMP%` → `--apply-update --target <exe>`：先给旧 exe 改名 `.old`，再拷成目标 exe，最后拉起新 exe；旧进程自然退出 |
| 回滚 | 启动时 `update::recover()`：目标缺失且 `.old` 在 → 改回；目标在且有 `.old` → 清理 |
| 校验 | 固定域名；`versionedUrl` 必须同源 + https；sha256 64 位 hex；size 上限；拒绝降级/同版本 |
| 审计 | `update.self.check` / `update.self.download` / `update.self.apply`（成功失败都记） |
| 开发 | `XSHELL_UPDATE_MANIFEST` 可覆盖清单地址（仅本地调试） |
| 单测 | 清单校验（新版本/同版本/降级/坏 sha/坏 size/跨源）+ `recover` 回滚清理 |

**有意不做**：静默下载、静默替换、增量更新、第三方更新框架、可配置更新源。

---

## 11. v0.5.2：真机测试发现并修复回滚缺陷

v0.5.1 上线后按“更新 + 测试”流程实机演练，发现 `recover()` 的早退分支写反了：

| 缺陷 | 后果 | 修复 |
|---|---|---|
| 当前 exe 以 `.old` 结尾时直接 `return` | 替换失败后用户手动点 `xshell.old`，回滚**永远不执行** | `.old` 且正式名不存在 → 把自己改回 `xshell.exe` |
| `recover()` 排在 `handle_cli()` 之后 | `--version` 等 CLI 场合走不到自愈 | 提到 `handle_cli()` 之前 |

顺带确认的升级须知：**`v0.4.1` / `v0.5.0` 没有更新客户端**，升级到 `v0.5.1+` 必须手动下一次；
从 `v0.5.1` 起才有「自动检查 + 手动检查 + 确认重启」。

真机测试记录（2026-12-03）：

| # | 场景 | 结果 |
|---|---|---|
| 1 | 0.5.1 `--check-update`，线上已 0.5.2 | 报「有新版本：v0.5.2」，带下载/说明链接 |
| 2 | 隔离目录 `--apply-update` 替换旧 exe | 旧版改名 → 新版本落位（sha 变化）→ 拉起新进程 |
| 3 | 真实升级（停旧 → apply-update → 新进程接管） | 落位 sha 与发布资产一致，Data Root/插件/信任不受影响 |
| 4 | 只留 `xshell.old` 手动启动 | 自动改回 `xshell.exe` 后正常报版本 |
| 5 | 0.5.2 `--check-update` | 已是最新（v0.5.2） |
| 6 | GUI 定时器 | 审计日志出现 `update.self.check`（启动后自动检查生效） |


