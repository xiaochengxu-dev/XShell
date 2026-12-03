# XShell v0.6 · 插件包、发现与签名（与 bridge 0.5 对齐）

> 状态：**P0/P1 已实现（2026-12-03）**，P2（catalog 发现/App 一键装/撤销列表）未做。最后核对：2026-12-03。
> 上位：`docs/xshell-v0.5-本机服务直连.md`（已实现：声明式 artifact 下载 + svc.localhost 直连）。
> 本篇只解决上一版没覆盖的三件事：**插件包、签名信任、可发现**。

## 0. 先划清：服务 ≠ 插件包

bridge 0.5 解决的是「本机服务怎么声明、下载、校验、托管」，它的 artifact 规则是
**单个 exe + 与 manifest 同 origin + sha256**。这条路只适合「官方/合法服务」
（例如网盘的 `xdrive-server`：站点自己托管、用户点一次确认、无文件浏览）。

插件（音源适配器那类）是完全不同的东西：**代码要在 App 页面里跑**，且**来源可能是第三方**。
所以：

| | 本机服务（bridge 0.5） | 插件包（本篇） |
|---|---|---|
| 制品 | 单个 exe | `.xplugin`（zip：json + js + 资源） |
| 来源 | 与 manifest 同 origin | catalog / 本地文件 |
| 校验 | sha256（+size） | sha256（lock 清单）+ **Ed25519 签名** |
| 落位 | `<app_dir>/svc/<id>/` | `<DataRoot>/plugins/<id>/`（shared）或 app 私有目录 |
| 谁能写 | 壳 | 壳（`pkg.install`） |
| 用户交互 | 一次确认框 | 一次确认框 |

**两条线要能接起来**：非官方引擎（如 go-music-dl）既不是「同 origin 的 exe」，也不该让用户去翻文件。
唯一合规的接法是：**包里带 exe，壳校验包签名后落位，再作为本地 artifact 交给 svc 托管**（§4）。

## 1. 作用域：shared / app / builtin

| scope | 落位 | 可见 | 信任要求 |
|---|---|---|---|
| `builtin` | 随应用发布 `web/plugins/<id>/` | 该应用 | 构建清单 sha256 |
| `shared` | `<DataRoot>/plugins/<id>/` | 全部 App（按 capabilities/apps 过滤） | **只认官方签名**；第三方不得 shared |
| `app` | `<DataRoot>/apps/<app_id>/data/plugins/<id>/` | 该 App | 官方签名 / 已信任第三方 / `--dev` 未签名 |

规则：id 全局唯一；shared 只能由壳写入；**配置仍按 App 隔离**（文件共享、状态不共享）。

## 2. 包格式 `.xplugin`

```
foo-1.2.0.xplugin                (zip/deflate)
├─ plugin.lock.json              # 元数据 + 每个文件 sha256（签名对象，按原始字节签）
├─ plugin.json                   # 插件描述（现有 schema + scope/apps/minShell）
├─ main.js
├─ svc/<name>.exe                # 可选：随包携带的本机服务（§4，非官方引擎走这里）
├─ assets/**                     # 可选，白名单后缀
└─ LICENSE
```

`SIGNATURE`（detached，base64）签的是 `plugin.lock.json` **原始字节**，安装时原样保留、不重排。

硬规则（安装器拒绝，逐条给原因）：

- 路径相对、无 `..`、无绝对路径、无符号链接；后缀白名单 `.json .js .md .txt .png .svg .css .woff2 .exe`；
- `.exe` 只允许出现在 `svc/` 下且**必须声明在 lock 里**（其余位置一律拒绝）；
- 单包 ≤ 64 MiB（含 exe）、文件数 ≤ 200；
- `id` 与目录/lock 一致；`api` 等于宿主 API 版本；`minShell` ≤ 当前壳版本。

## 3. 签名与信任（不需要 CA）

**Ed25519**（`ed25519-dalek`，纯 Rust）。密钥是**两级**，不是每包一把：

| 角色 | 签什么 | 存放 | 轮换 |
|---|---|---|---|
| **root**（离线） | 发布者证书、root 过渡证书 | 离线机/纸质 | 5 年双签过渡 |
| **publisher**（CI 或人） | 包（lock）、catalog | CI secret / 本机 | 1 年 |

- `publisher.crt` = root 签的 `{keyId, pub, publisher, scope:["official"]|["third-party"], validFrom, validUntil}`；
  **第三方证书永远不含 shared**。
- 壳内置 root 公钥（编译期常量）；用户导入的第三方证书放 `%APPDATA%\XShell\trust\`，导入时展示指纹并确认。
- catalog 带 `revoked.keys` / `revoked.packages`，24h 拉取、离线用缓存；被撤销 key 签的包不能装/不能更新，已装标「已撤销」。
- 回滚保护：默认拒绝降级，`--allow-downgrade` 需二次确认并审计。

**「把签名发给别人？」**

1. root 私钥：**永不外发**（外发=交出生态）。
2. publisher 私钥 + 证书：**可以且应该**——给的是发布权，不是生态；泄露只影响该 publisher，root 一条 `revoked.keys` 作废；scope 已限死。
3. 公钥/证书公开部分：随便发（就是用来公开验证的）。

## 4. 与本机服务接线：artifact 的两种来源

bridge 0.5 的 manifest 声明扩一个可选字段（向后兼容，缺省即现有行为）：

```jsonc
"svc": [{
  "id": "gomusicdl-engine",
  "artifact": {
    "source": "package",                       // 新增；缺省 "remote"（= 0.5 现行为，同 origin URL）
    "path": "svc/engine.exe",                  // 相对包内路径，必须出现在 lock 里
    "sha256": "…"
  },
  "args": ["web", "-p", "{port}", "--base-path", "/music", "--no-browser"],
  "health": "/music/api/ai/index"
}]
```

- `source: "package"` 时壳**不下载**，而是从 `pkg.install` 落位后的插件目录取文件；安全性由**包签名**保证
  （等价于 0.5 里「同 origin + sha256」的强度，且更强：有发布者身份）。
- 谁的 manifest 声明它，谁就能用它 —— 与现有 0.5 的「声明即授权、确认框展示完整命令行」一致。
- **必须仍然一次确认框**（展示 exe 路径、sha256、完整命令行），不因为签名而免确认。

## 5. 安装：一份实现，三种入口

壳内 Rust 子命令（GUI / App / 脚本共用）：

```
xshell.exe plugin verify  foo.xplugin
xshell.exe plugin install foo.xplugin | https://…/foo.xplugin
xshell.exe plugin list [--scope shared|app] [--app <id>]
xshell.exe plugin remove <id> [--app <id>]
xshell.exe trust import publisher.crt --yes | list | revoke <keyId>
```

流程（一次事务）：解压到 `tmp/` → 结构/白名单/上限 → 逐文件 sha256 → 验签 → 兼容性(api/minShell/apps/scope)
→ 冲突检查（同 id 不同 scope 拒绝）→ 原子落位 → 写 `shell.db.plugins` → 审计 `plugin.install`。

**App 不再直接写插件目录**（否则签名失效）：App 只调 `pkg.install{id}` / `pkg.list` / `pkg.remove`，
由壳校验后落位。这与 0.5「页面不能传 exe/args」是同一条原则。

## 6. 发现：一份 catalog，两个入口

`https://plugins.xiaochengxu.dev/catalog.json`（schemaVersion 2）+ `catalog.json.sig`：

```jsonc
{ "schemaVersion": 2,
  "keys": [{ "keyId": "rel-2026", "alg": "ed25519", "pub": "…" }],
  "plugins": [{
    "id": "xdrive-server", "version": "0.1.1", "scope": "shared",
    "apps": { "any": true },
    "capabilities": ["storage.local"], "minShell": "0.5.0",
    "package": { "url": "https://…/xdrive-server-0.1.1.xplugin", "sha256": "…", "size": 4053223 }
  }],
  "revoked": { "keys": [], "packages": [] } }
```

- **App 内**（音源页）：「发现可用插件」→ 拉 catalog → 按自身 `origin/id` + capabilities 过滤 → 「安装」（走壳）→ 就地出配置表单（复用 `config[]`）。
- **壳级插件管理页**：跨 App 视角「共享 / 某 App 专有 / 内置」，含版本、来源、签名状态、更新、撤销。
- 离线：catalog 缓存 24h，无网显示缓存并标「离线」；本地已装插件永不因拉不到 catalog 而消失。

## 7. 与现有实现的对齐 / 已知冲突

| 项 | 状态 | 处理 |
|---|---|---|
| bridge 0.5 声明式 `svc.install{id}` | 实现中（6285fb0 + 在途改动） | 本篇新增 `artifact.source:"package"`，其余沿用 |
| 0.5 **不再接受**页面传 `exe/args/health` | 破坏性 | 现有音匣 `app.js` 仍在传 → 升 0.5 后 `EINVAL`；音匣需按 `svc.list` 探测分支（已知风险，需立即排期） |
| 非官方引擎（go-music-dl） | 无合法 artifact | 走 `source:"package"`：exe 进签名包，壳校验后托管 |
| L1 内置 | 不变 | `builtin`，不进 catalog |
| L2 手放目录 | 保留 | 视为 `--dev` 未签名，标红、不得进 shared |
| L3 远程加载 JS | 取消 | 改为「从 URL 装包」：先落盘校验再加载 |
| 插件中心 `plugins.json` | 雏形 | 升级 schemaVersion 2（scope/apps/签名/撤销） |

## 8. 分期

| 阶段 | 内容 | 估算 |
|---|---|---|
| **P0** | `.xplugin` + lock + 壳 `plugin verify/install/list/remove`（sha256）+ `svc.artifact.source:"package"` + shell.db 表 | 1 周 |
| **P1** | Ed25519 + root 内置 + catalog/包签名 + 撤销 + 信任页 + `--dev` 标注 | 1 周 |
| **P2** | 第三方证书签发流程、自动更新（含回滚保护）、App 内「发现→安装」闭环、插件管理页 | 1 周 |

## 9. 验收

- 篡改 `main.js` 一字节 → 拒绝；篡改 lock → 签名失败；路径穿越/非法后缀/超限 → 各自可读报错；
- 签名包（`source:"package"`）装完 → 壳能拉起 exe，确认框展示完整命令行；
- shared 包两个 App 都可见，`plugin remove` 后都消失；
- 撤销 key → 该 key 的包不能安装/更新，已装标「已撤销」；
- 旧壳（0.4）打开 0.5 应用 → 明确提示升级，不降级。

## 10. 待拍板

1. `svc.artifact.source:"package"` 是否接受（这是给非官方引擎开的口子，靠包签名兜底）。
2. 第三方是否允许 `shared`（建议否）。
3. 音匣对 bridge 0.5 的迁移排期（现版本传 `exe/args/health` 会被 `EINVAL`）。

---

## 11. 实现进度（P0 已落地，2026-12-03）

已实现（`src/pkg.rs`，161 项单测通过）：

| 项 | 实现 |
|---|---|
| 共享插件目录 | `<data_root>/plugins/<id>/`（`paths::plugins_dir()`；`init_layout` 建目录） |
| 只读通道 | 能力 `pkg.list` / `pkg.read`，权限 **`pkg.read`**（新权限族「插件」）；只允许 `plugin.json` / `main.js`，≤512 KiB，id 严格校验，审计 `pkg.read` |
| 包校验 | `plugin.lock.json` 为唯一真相；结构/后缀白名单/`..` 拒绝/exe 只许 `svc/`/逐文件 sha256/清单外文件一律拒绝/`min_shell` 版本闸 |
| 安装 | `xshell plugin install <包> [--app <id>]`：解压到 `tmp/` → 校验 → 原子替换（旧的挪开，失败回滚） |
| 其它子命令 | `plugin verify` / `plugin list` / `plugin remove`；`XSHELL_DATA_ROOT` 可指定根（测试/脚本用） |
| 随包程序 | manifest `svc[].artifact.source:"package"` + `package` + `path`（`svc/<name>.exe`）；`svc_install` 不下载，改为校验该文件 sha256；**仍然一次确认框**（展示路径/哈希/完整命令行） |
| **共享插件自声明服务** | `<data_root>/plugins/<id>/plugin.json` 的 `service` 块（`{id, artifact:"svc/engine.exe", args, health}`）→ 壳扫到后与 manifest 声明合并（**manifest 优先**），sha256 现场计算写进 approval；文件一变就要重新确认 |

未做（P2）：catalog 发现、撤销列表（`revoked.keys/packages`）、App 内一键安装（`pkg.install` 能力）、自动更新。

包格式补充：`.exe` 允许出现在 `svc/` 下（随包程序），其余位置一律拒绝。

---

## 12. P1 已落地：签名与信任（2026-12-03）

`src/sign.rs`（Ed25519，`ed25519-dalek`）+ `src/pkg.rs` 集成，168 项单测通过。

| 项 | 实现 |
|---|---|
| 密钥 | `xshell plugin keygen [--id k] [--out dir]` → `<id>.key.json`（私钥，自己保管）/ `<id>.pub.json`（公钥） |
| 信任存 | `<data_root>/trust/keys.json`；`plugin trust import <pub.json>` / `list` / `remove <keyId>` |
| 签名 | `plugin sign <包> --key <私钥>`：把 `keyId` 写进 lock，对 **lock 原始字节**签名，写入 `SIGNATURE`（base64） |
| 验签 | `verify` / `install` 必验；未签名 → 必须 `--dev`，且**不得 shared** |
| 作用域绑定 | `trust import <pub> --scope app,shared` 可限定这把 key 能签什么；不写 = 不限制（兼容老信任存）。验签时用 lock 的 `scope` 比对 |
| 回滚 | 安装保留上一版到 `plugins/.prev/<id>/`；`plugin rollback <id>` 一键回退 |
| 降级闸 | 默认拒绝把已装的新版本换成更旧的版本；确需降级用 `--allow-downgrade` |

实测（真机 CLI）：keygen → trust import → 未签名包被拒 → sign → verify 通过 → install（shared）→ 再装（保留上一版）→ rollback 成功 → 未签名 `--dev` 装 shared 被拒。

**还没有的**：撤销列表（被撤销的 key 现在只能本地 `trust remove`）、root/发布者证书层级（现在是一层 keyId+公钥，够自用与单机多发布者）、catalog 签名。

---

## 13. P2 已落地：`pkg.install`（应用内一键装）

应用不再需要弹出命令行让用户自己跑 `xshell plugin <…>`：

```jsonc
// 页面 → 壳
host.call("pkg.install", { url: "https://…/foo.xplugin" })
// 壳 → 页面（异步回包）
{ "installed": true, "message": "已安装 foo v1.2.0（shared）…" }
```

约束（都在壳侧强制，应用绕不过去）：

| 约束 | 说明 |
|---|---|
| 权限 | 需要 manifest 声明并获批 `pkg.install`（「插件」权限族） |
| 只收 https | `http://` 直接 `EINVAL` |
| 体积 | ≤ 64 MiB（边下边数） |
| 必须验签 | 复用 P1 的签名校验；未知 keyId → 拒绝 |
| 不改用户意图 | 只安装、**不启用**；启用仍要用户在应用里点，`svc.install` 仍单独确认 |
| 审计 | `pkg.install` 记录成功/失败与错误码 |

应用侧配套（music-player）：设置 →「音源」顶部有「插件市场」：`发现插件`（拉 catalog，按 `apps`/origin 过滤）
与 `从链接安装`（粘贴 `.xplugin` 的 https 地址）。catalog 条目形如：

```jsonc
{ "plugins": [{ "id": "x", "name": "X", "version": "1.0.0", "scope": "shared",
  "apps": { "any": true },           // 或 { "origins": ["https://music-player.xiaochengxu.dev"] }
  "package": { "url": "https://…/x-1.0.0.xplugin", "sha256": "…", "size": 1234 } }] }
```

还缺的（下一步）：catalog 自身签名、撤销列表、安装后自动跳到「启用」引导。

---

## 14. P2 补完：撤销列表（本地信任存）

`<data_root>/trust/revoked.json`：

```jsonc
{ "version": 1,
  "keys": ["k-2026a"],                                  // 整把证书作废
  "packages": [{ "id": "foo", "version": "1.0.0" }] }   // 单版本作废（省略 version = 全部）
```

| 命令 | 作用 |
|---|---|
| `plugin trust revoke <keyId>` | 该 key 签的包不能再安装/更新（验签直接拒绝） |
| `plugin trust unrevoke <keyId>` | 恢复 |
| `plugin trust revoke-pkg <id> [version]` | 撤销某个包（或某版本） |
| `plugin trust revocations` | 查看撤销清单 |

行为：撤销是**安装/更新闸**；已装的包不会被自动删除（避免误伤），但界面与 `verify` 都会拒绝它。
真机验证：revoke → `verify` 失败；unrevoke → 通过；revoke-pkg → 失败。

至此 P0/P1/P2 的落地项：包格式与安装器、共享插件只读通道、随包程序、签名与信任存、
回滚与降级闸、`pkg.install`、catalog 发现、撤销列表。仍待做：catalog 自身签名、自动更新检查、`v0.5.0` 发版。

### 12.1 为什么现在不需要 CA（以及什么时候需要）

当前模型是「一层 keyId + 公钥 + 本地信任存 + 撤销清单」，信任由**本人在自己机器上 import** 建立，
等价于 SSH 的 known_hosts / TOFU。单发布者场景下，CA 只会增加"证书签发 + 有效期"的运维成本。

需要 CA（或更准确：**离线 root + 发布者证书**）的信号：

1. 发布者 > 1 且互不信任；2. 要把发布权委托给别人；3. 需要按作用域/有效期自动授权与吊销。

届时也不是传统 PKI：离线 root 签 `publisher.crt{keyId, scopes, validUntil}`，壳内置 root 公钥验
证书链，再用 publisher key 验包。**现在能先做的是把 `scopes` 绑进信任存**（已实现 `--scope`），
这就是"穷人版证书"：一把 key 只能签它被授权的作用域。

---

## 15. catalog 自身签名 + 更新检查

目录也签名，防止"指向被换掉的包列表"：

```
catalog.json        含顶层 "keyId"（sign-catalog 写入）
catalog.json.sig    detached Ed25519 签名（base64，对 catalog.json 原始字节）
```

- 发布侧：`xshell plugin sign-catalog <catalog.json> --key <私钥>`（写回格式化 JSON + 生成 `.sig`）
- 校验侧（发布前自检）：`xshell plugin verify-catalog <catalog.json>`（读同名 `.sig`，用信任存验）
- 消费侧：新能力 **`pkg.catalog`**（权限 `pkg.read`）——壳拉 `url` 与 `url.sig`（各 ≤2MiB/4KiB），
  用信任存验签，回 `{ keyId, catalog }`；验签失败 → `EPERM`
- 应用侧：有 `pkg.catalog` 就走它（目录已验签），旧壳退回 `net.fetch`（提示"目录未验签，安装时仍强制校验包签名"）

**更新检查**在应用侧完成：`pkg.list`（插件列表）+ catalog 版本比对 → 条目显示
「已装 vX / 更新到 vY / 已装」，更新走同一个 `pkg.install`（壳侧仍有降级闸与撤销检查）。
