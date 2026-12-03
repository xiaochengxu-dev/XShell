# 细节：包、签名、能力、自更新

## 1. 包格式 `.xplugin`

```
plugins/<id>/
  plugin.json          id == 目录名；api == 1；main 指向同目录文件
  main.js              XPlayerPlugins.define({ id, create(ctx) })
  svc/<name>.exe       可选：随包本机程序
plugin.lock.json       壳生成的唯一真相：format/id/version/scope/api/minShell(+keyId)/files[]
SIGNATURE              可选：对 lock **原始字节**的 Ed25519 签名（base64）
```

规则：路径相对、无 `..`、无盘符、`/` 分隔；后缀白名单（json/js/md/txt/png/svg/css/woff2/exe）；
`.exe` 只在 `svc/`；包里不能有清单外文件；≤64 MiB / ≤200 文件；`plugin.json` 与 `main.js` 必须存在。

## 2. CLI（`xshell plugin ...`）

| 子命令 | 说明 |
|---|---|
| `pack <dir> [--out] [--scope] [--version] [--with-exe] [--service-artifact]` | 打包；`--with-exe` 把引擎拷进 `svc/` 并写 `service.artifact`（只改包内副本） |
| `verify <pkg>` | 验签 + 校验清单/sha256/白名单，打印 id/version/scope/签名者 |
| `install <pkg> [--app] [--dev] [--allow-downgrade]` | 原子落位；保留 `plugins/.prev/<id>`；默认拒绝降级 |
| `list` / `remove <id>` / `rollback <id>` | 列表 / 删除 / 回退上一版 |
| `keygen --id <k> --out <dir>` | 生成 `<k>.key.json`（私钥）/ `<k>.pub.json` |
| `sign <pkg> --key <priv>` | 写 `keyId` 进 lock，对 lock 字节签名，产出 `SIGNATURE` |
| `sign-catalog <catalog.json> --key <priv>` / `verify-catalog` | 目录签名与发布前自检 |
| `trust import <pub> [--scope app,shared]` / `list` / `remove` | 信任存管理（作用域绑定） |
| `trust revoke <k>` / `unrevoke` / `revoke-pkg <id> [ver]` / `revocations` | 撤销清单 |

## 3. 能力（bridge 0.5 起）

| 能力 | 权限 | 形状 | 说明 |
|---|---|---|---|
| `pkg.list` | `pkg.read` | `{plugins:[{id,name,version,description}]}` | 只读扫描 `<data_root>/plugins/*/plugin.json` |
| `pkg.read` | `pkg.read` | `{path,size,sha256,content}` | 单文件 ≤512 KiB，路径校验（禁 `..`/盘符） |
| `pkg.install` | `pkg.install` | `{url}` → 异步 `{installed,message}` | https、≤64 MiB、强制验签、只装不启用、审计 |
| `pkg.catalog` | `pkg.read` | `{url}` → `{keyId,catalog}` | 拉 `url` + `url.sig`（≤2 MiB/4 KiB），信任存验签 |

签名/信任模型：一层 `keyId + 公钥`，信任由本机 `trust import` 建立（SSH known_hosts 式），
撤销清单拦“安装/更新”，`--scope` 限定 key 能签的作用域。不需要 CA；要多人发布时再上「离线 root 签 publisher 证书」。

## 4. 本机服务

| 声明方式 | 程序来源 | 备注 |
|---|---|---|
| manifest `x_shell.svc[]` | 同 origin URL | 官方服务 |
| 插件 `service.artifact` | 包内 `svc/<name>.exe` | 第三方/自用；壳读包时现场算 sha256 |
| 手填地址 | 用户自己起 | 兜底 |

生命周期：`svc.list` → 用户确认一次 → `svc.start`（随机端口、替换 `{port}`、健康检查 15s/250ms、
换端口重试 3 次、同 spec 幂等）→ 页面只认 `https://svc.localhost/<id><path>` → 关窗/停用回收 → 崩溃按 5s/20s/60s 退避重启（≤3 次）。

## 5. 自更新（`src/update.rs`）

- 清单固定 `xshell.xiaochengxu.dev/latest.json`（`XSHELL_UPDATE_MANIFEST` 仅供本地调试）；
- `validate`：严格更新（拒降级/同版本）、sha256 64 位 hex、size ≤64 MiB、`versionedUrl` 与清单同源且 https；
- `download`：只下 `versionedUrl`，size + sha256 双校验，落 `%LOCALAPPDATA%\XShell\update\xshell-<ver>.exe.new`；
- `spawn_apply`：把新 exe 拷到 `%TEMP%\xshell-updater-*.exe`，以 `--apply-update --target <exe>` 启动后进程退出；
- `run_apply_update`：旧 exe 改名 `.old` → 自身拷成目标 → 拉起新 exe（不等待旧进程，改名不受占用限制）；
- `recover`：启动时先自愈（`.old` 且正式名缺失 → 改回；否则清 `.old`），再处理 CLI；
- 节流：`update.self.checked`（24h）；审计 `update.self.check/download/apply`。

## 6. 应用侧（音匣）

- 扫描顺序 L1 → 私有 L2 → 共享（同 id 先到先得，所以旧 L2 副本会**遮蔽**共享版）；
- 设置→音源 顶部「插件市场」：发现（`pkg.catalog` 优先，旧壳退回 `net.fetch`）、从链接安装（`pkg.install`）、
  版本比对（安装 / 更新到 vX / 已装）；
- 启动后每会话静默查一次更新，有新版只提示，不自动装/启用。

## 7. 文件落位

```
<data_root>/plugins/<id>/             shared 插件（pack/install 产物）
<data_root>/plugins/.prev/<id>/       上一版（rollback 用）
<data_root>/trust/keys.json           信任存（keyId/scopes/pub）
<data_root>/trust/revoked.json        撤销清单
<data_root>/apps/<app_id>/data/plugins/<id>/   app scope 插件（L2）
%LOCALAPPDATA%\XShell\update\         自更新下载缓存
```
