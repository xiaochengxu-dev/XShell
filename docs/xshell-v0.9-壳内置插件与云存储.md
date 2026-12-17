# XShell v0.9 · 壳内置插件与云存储（设计）

> 状态：**v0.9 功能已实现；计划随 0.10.0（bridge 0.8）发布，未发版**。实现记录与未做项见 §14。
>
> v0.10.0 清理：运行时不再读取 `storage_bindings`（启动时迁到 `storage_overrides`，与默认连接相同的
> 组合折叠为继承）；该表只作为旧备份恢复入口保留，面板旧绑定入口已移除。
> 上位：`docs/xshell-v0.6-插件包与签名设计.md`（插件归属）、`docs/xshell-v0.7-插件会话.md`（App ↔ 插件鉴权）、
> `docs/xshell-v0.8-插件管理面与凭据档案.md`（凭据档案）。
> 本版解决三件事：
> 1. 把插件归属说清楚：**壳内置 / 共享 / 专有 / 应用内置**，修「共享插件的 service 被列给所有 App」；
> 2. **凭据管理**、**腾讯云 COS** 做成壳内置插件：壳自己用，也按权限给 App 用；
> 3. COS 保存**壳自身元数据 + App 的配置**；**每个 App 可以用不同的桶**。
>
> 最后核对：2026-12-16。来源：`src/{main,panel,model,manifest,service,credstore,secrets,pkg,cos,backup}.rs`、
> `docs/应用配置规范.md`、XShell 0.8.5 运行中的 `<DataRoot>`（`C:\Users\boyce\XShellData`）。

---

## 0. 一句话目标

**XShell 不只管理 App 的插件，还要有自己的插件和云端存储**：凭据不出壳、存储可复用、壳能备份自己的状态，同时让插件的归属一眼能看懂。

## 1. 现状与问题（0.8.5，2026-12-16）

| 问题 | 现状 | 后果 |
|---|---|---|
| 共享插件的 service 被复制给每个 App | `svc_decls()` 把 `<DataRoot>/plugins/*` 里自声明的 service 追加到每个 App 的声明；`apps.list.svc_count`、`apps.svc_all` 都用它 | 面板「插件」页把 `gomusicdl-engine` 列 5 次（5 个 App）+ 云匣 `xdrive` = 6 条；实际只有音匣一条批准记录 |
| 专有插件的本机进程无处可放 | 壳只扫描共享插件目录里的 `service`；App 私有目录里的 `svc/*.exe` 不进 `svc_decls()` | 私有的音乐引擎为了被壳托管，只能打进 shared 包；和音匣「未授权源只放 L2」口径冲突 |
| 「专有 / 本机」混用 | 面板把 service 页叫「本机插件（专有插件）」 | 「专有」被读成「本机专有」，而不是「只属于一个 App」 |
| 凭据管理不在插件里 | 凭据档案只能由面板管理，目前只用于启动 App 的插件服务 | 壳内置功能要用凭据时还得另写一套 |
| COS 在云匣里 | COS/S3 驱动在 `xdrive-server` 插件里，壳只出凭据档案 | 壳没有自己的云存储，不能备份壳状态；每个 App 各写一份实现 |
| 缺少壳内置归属 | 只有共享 / 专有；设计里的 `builtin` 是随 App 发布的 L1 | 用户想要的「XShell 自带插件」没有位置 |

## 2. 词汇与归属（先定这个）

### 2.1 两条轴，不要混

| 轴 | 取值 | 回答的问题 |
|---|---|---|
| 归属 | 壳内置 / 共享 / 专有 / 应用内置 | 这个插件归谁、谁能用、升级跟谁走？ |
| 形态 | 页面 JS / 带本机进程 | 它有没有 exe、是不是壳托管的进程？ |

**「专有」= 只属于某个 App**，不是「本机专有」；**「本机」= 有本机进程**，不是归属。两者正交：
一个共享插件也可以带本机进程，一个专有插件也可以只是页面 JS。

### 2.2 四种归属

| 类型 | 归谁 | 落位 / 来源 | 谁能用 | 更新 |
|---|---|---|---|---|
| **壳内置插件** | XShell 自己 | 编进壳；不落 `.xplugin` | 壳自己；按能力给 App | 跟壳发版 |
| 共享插件 | 装一次，所有 App 可见 | `<DataRoot>/plugins/<id>/` | 声明 `pkg.read` 的 App（配置按 App 隔离） | 插件包（官方签名） |
| 专有插件 | 某个 App | App 私有目录 / manifest `x_shell.svc` | 只有该 App | App 发布者 / 本机自用 |
| 应用内置（L1） | 某个 App | 随 App 静态站发布 | 只有该 App | 随 App |

规则：

- **壳内置插件不是共享插件**，也不走安装 / 卸载 / 签名流程；第三方不能新增壳内置。
- 共享插件只放**真正跨 App** 的通用能力；音乐源这类只有一个 App 用的，放专有（音匣 L2）。
- App 随包发布的 L1 叫「应用内置」，不要单独叫「内置」，避免和「壳内置」撞。
- 面板 / 文档按**归属**分组；「带本机进程」只做徽标 / 说明，不做分组名。

## 3. 前置修复：插件归属与显示

这一节独立于壳内置，可以先做。它解决 `gomusicdl` 被列 5 次、以及私有插件带引擎的问题。

### 3.1 共享插件的 service 不再复制给所有 App

把「归属」和「可用」拆开：

- **归属口径**：该 App manifest `x_shell.svc` 声明的 service + 该 App 私有插件包内的 `service`。
  面板的 `svc_count`、`apps.svc_all` 只用这个口径。
- **可用口径**：归属 + 该 App 能读到的共享插件 service（App 声明了 `pkg.read`、且它在壳里启用）。
  App 页面侧 `svc.list` 用这个口径，保住了「音匣用共享插件」的现有路径；`svc_approvals` 仍按
  `(app_id, service_id)` 存，启动前照旧检查批准。

共享插件自声明的 service **属于共享插件**，不属于任何 App：

- 面板在「共享插件」区只显示共享插件本身（含 `service` id），不再写进每个 App 的 `svc_count`；
  `apps.svc_all` 单独返回 `shared_plugins`。
- 某个 App 真要运行它，仍要有该 App 自己的批准记录（`svc_approvals` 按 `(app_id, service_id)` 存）；
  运行实例本来就按 App 隔离。
- 对当前这台机器：迁移完成前 shared 副本仍在，面板会把它列在共享插件区，但不再复制到 5 个 App
  名下；3.2 迁移后 `gomusicdl-engine` 只剩 1 条归属（音匣），其他 4 个 App 不再出现幽灵条目。

### 3.2 专有插件支持带本机进程

- 扫描 `<DataRoot>/apps/<app_id>/data/plugins/<id>/plugin.json` 的 `service` 块，只挂到该 App。
- 包内 `svc/*.exe` 的路径解析支持 app scope（现在只解析共享目录）；批准（spec hash）仍按 App 存。
- 迁移 `gomusicdl`：
  1. 按 `scope=app` 装进音匣私有目录，含 `svc/engine.exe`；
  2. 壳用 3.2 的扫描把它挂到音匣，批准 / 启动仍归音匣；
  3. 删除 `<DataRoot>/plugins/gomusicdl`，清理 `.prev` 和 `tmp/pkg-*` 里的旧副本；
  4. 结果：面板只显示音匣 1 条 gomusicdl；其余 App 的 `svc_count` 归零（云匣只留 `xdrive`）。
- 音匣侧扫描 L2 / 共享的规则不变（同名时 L1 / 私有优先），不用改 UI。
- `private-plugins` 的安装脚本后续要支持「带引擎的 app scope 安装」；本次先写设计，不改脚本。

### 3.3 面板文案

- 分组：`壳内置` / `共享插件` / `专有插件（按 App）`。
- 形态用徽标：`带本机进程`、`页面插件`。
- 不再出现「本机插件（专有插件）」这类把两条轴拼在一起的标题。

## 4. 壳内置插件机制

### 4.1 定义

壳内置插件 = 随 XShell 发布的自身能力，**编译进壳，不是 `.xplugin` 包**：

- 不安装、不卸载、不验包签名；跟壳一起升级。
- 面板「插件」页有「壳内置」分组，独立于共享 / 专有。
- 可以有自己的配置、状态、面板页；可以给 App 暴露能力。
- 第三方不能新增壳内置；新增只能改壳的发布。
- **凭据管理不可禁用**；COS 可禁用（禁用后 App 存储、壳备份都报可读的错）。

### 4.2 清单（v0.9）

| id | 名称 | 形态 | 能力 | 备注 |
|---|---|---|---|---|
| `credentials` | 凭据管理 | 壳内 | 面板管理 + 壳内部解析 | 壳和 App 的凭据唯一来源 |
| `cos` | 腾讯云 COS | 壳内 | 壳状态备份；App `storage.*` | 每个 App 可绑不同桶 |

配置落在 `<DataRoot>/builtins/<id>/config.json`（0600，只存非机密配置）；跨 App 的绑定点落
`shell.db`（见 §8）。不在 `<DataRoot>/plugins/` 里，也不出现在 `.xplugin` 列表里。

### 4.3 调用关系

```text
壳进程
 ├─ credentials   读 Windows 凭据管理器，按 profile id 解析值
 ├─ cos           通过 credentials 取 profile → 调 COS
 └─ bridge        向 App 页面暴露 storage.* 能力（配置发现 / 备份由壳处理）
```

- v0.9 的壳内置**在壳进程内实现**，不托管 exe，不走 `svc.localhost`。
- 以后若需要大文件流式 / 进程隔离，再升级成「壳自有服务」；这一版不做。

### 4.4 面板

「插件…」页自上而下是：壳内置 → 共享插件 → 专有插件。壳内置卡片显示启用状态和配置入口：

- 凭据管理：状态 + 进「凭据档案」页（沿用 v0.8 的 UI）。
- 腾讯云 COS：是否配置 / 绑定到壳的桶 / 绑定给哪些 App。

## 5. 壳内置 ①：凭据管理

### 5.1 已有基础（v0.8）

- `<DataRoot>/secrets/profiles.json`：只存档案名、`allowed_apps`、凭据目标名等元数据，**没有值**。
- **值在 Windows 凭据管理器**；壳通过 `CredReadW` 只在需要时读，读完即丢。
- manifest 的 `x_shell.svc[].secrets[]` 声明用途；启动 App 插件时通过 **stdin 一行 JSON** 注入；
  值不进 argv / 环境变量 / 日志 / 页面。
- `svc_secrets(app_id, purpose, profile_id)` 记引用；`secret.read` 审计只记档案 id 与结果。

### 5.2 目标

- 作为壳内置插件对外呈现，内部保持 v0.8 的存储与注入机制，不做第二套凭据库。
- **壳内置功能（先 COS，未来其他）通过同一份凭据档案取值**；COS 的配置只存 `profile` id，
  绝不存 AK/SK。
- App 默认**拿不到凭据值**：
  - 用 COS 的 App：只走 `storage.*`，由壳用档案签请求；
  - 需要直连其他服务的 App：沿用现有的「服务启动时 stdin 注入」路径；
  - 不新增「页面读值」的能力。
- 绑定时校验 `allowed_apps`：为某个 App 绑定 COS 档案时，档案必须允许该 App；
  壳自己使用不受 `allowed_apps` 限制。
- 轮换：COS 每次操作按 profile id 取当前值，**换值后无需重启壳或 COS**；
  走 stdin 的 App 服务仍需重启，面板提示「重启相关服务」。
- 审计：`secret.read` 增加调用者（壳内置 id / App 服务 id）+ 档案 id + 成功失败；永不记值。
- 备份：只备份档案**元数据**（id、目标名、allowed_apps 等），值不进出 Windows 凭据管理器。
  换机后档案可恢复但「测试可读」会失败，界面明确提示重新登记。

## 6. 壳内置 ②：腾讯云 COS

### 6.1 职责

- 壳自身：把壳元数据 + App 配置备份到 COS（§7）。
- 其他 App：通过壳的能力保存/读取**本应用自己的文本配置或状态**（JSON 之类）。
- **不做**：替代云匣的文件管理器 / 大文件上传下载 / 多厂商抽象；这些仍在 App 自己的服务里。

### 6.2 配置与绑定

**壳自己用**：在壳面板里选凭据档案 + 桶 + 地域，前缀固定 `xshell/`。

**每个 App 一组绑定**（不同 App 可以不同桶）：

| 字段 | 说明 |
|---|---|
| `app_id` | 哪个 App |
| `profile_id` | 用哪个凭据档案（必须在档案的 `allowed_apps` 里） |
| `bucket` | 这个 App 的桶；可以和别的 App 不同 |
| `region` / `endpoint` | 由桶推导，兜底手选 |
| 命名空间 | 固定 `apps/<app_id>/` |
| `enabled` | 默认关闭；没有绑定不能调用 |

绑定流程（实现按壳面板维护；应用内选桶留待后续）：

1. 壳面板「插件 → 腾讯云 COS → App 存储绑定」为每个 App 选凭据档案、桶、地域并启用。
   只列出已把该 App 放进 `allowed_apps` 的档案。
2. 壳面板点「列出我的桶」时，`cos.list_buckets` 用档案调 ListBuckets 填充候选（仅面板可见）；失败可手填。
3. 页面始终看不到凭据值；改绑 / 解除也在壳面板完成。改桶不迁移旧对象。

### 6.3 数据布局

```text
<壳自己绑定的桶>/
  xshell/backups/<backup-id>/...     # 壳自身的备份（§7）

<某 App 绑定的桶>/
  apps/<app_id>/...                  # 该 App 的命名空间；换桶是换到新桶的 apps/<app_id>/
```

同一个桶可以同时被壳和多个 App 使用，靠前缀隔离。

### 6.4 App 可用能力

新增权限 **`storage`**（manifest `x_shell.permissions` 里声明，安装 / 更新时用户批准）。
未批准或未绑定时 fail-closed。

| 能力 | 作用 |
|---|---|
| `storage.info` | 是否已绑定、本应用的命名空间前缀、对象大小上限；不返回凭据 |
| `storage.list` | 列本应用命名空间下的对象 |
| `storage.read` | 读对象（UTF-8 文本 / JSON） |
| `storage.write` | 写对象（UTF-8 文本 / JSON） |
| `storage.remove` | 删对象 |

约束：

- 调用里**不传 bucket / profile / 绝对路径**；壳从绑定取，固定加 `apps/<app_id>/` 前缀。
- 对象 key 相对、`/` 分隔；拒绝空段、`..`、前导 `/`、控制字符；长度上限 512。
- v0.9 只支持**文本 / JSON，单对象 ≤ 8 MiB**；二进制、分片、流式留后。大文件继续走 App 服务
  （例如云匣的 xdrive）。
- 跨 App 访问、访问 `xshell/`：直接 `EPERM`；无绑定 `EPERM`；超限 `ETOOLARGE`；非法 key `EINVAL`。
- 每次 list / read / write / remove 落审计（app_id、key、大小、结果），**不记内容**。
- 沿用现有错误码；冲突检测（etag / If-Match）不在 v0.9，作为后续项。

### 6.5 与云匣 xdrive 的关系

- 云匣现在的 COS/S3 驱动在 `xdrive-server` 里，继续保留，服务网盘的大文件与目录语义。
- 壳内置 COS 面向「**壳元数据 + App 配置 / 小状态**」；xdrive 的服务侧读写另走 S3 网关，
  不复用页面的 `storage.*` 小对象接口。
- 服务网关支持 `cos_gateway.prefix: true`：对象请求映射到 `apps/<app_id>/`，ListObjects 的
  `prefix` 自动加上 App 前缀并剥离响应里的前缀；CopySource 同样加前缀。首次启用时把桶根旧对象
  服务端复制到新前缀（保留原件，写迁移标记）。xdrive 已启用该字段。

### 6.6 实现建议

- 在壳进程内实现（已有 `ureq` + `credstore`），走 COS 的 S3 兼容口；v0.9 只需要
  ListBuckets / ListObjectsV2 / PutObject / GetObject / DeleteObject，不做 multipart。
- 凭据值只经 `credentials` 的内存路径进来；不写日志、不落盘、不进审计。
- 若以后需要流式大文件或进程隔离，再升级成壳自有服务，App 侧能力名不变。

### 6.7 页面级用户凭据（bridge 0.7）

> 0.10.0 在同一能力族上增补 `credential.request.replace`；新增 `media.openUrl` 属 bridge 0.8。

- 每个 App 可以通过 `credential.save / credential.list / credential.delete` 管理自己的页面凭据；
  `id` 是 App 自己生成的 credential id，`kind` 由 App 定义（如 `webdav` / `cos`）。
- `credential.patch` 只覆盖传入字段，未传入的字段保留；页面仍拿不到旧值，适合 SecretId / SecretKey
  分字段更新。
- 索引只存元数据：`<DataRoot>/secrets/page/<app_id>.json`（id、kind、label、字段名、更新时间）；
  字段值在 Windows 凭据管理器，目标名 `xshell/page/<app_id>/<id>`。
- **没有 `credential.read`**：页面拿不到字段值；`credential.request` 是壳侧凭据代理，
  `secrets.json` 迁移是下一阶段。
- 字段总量超过 Windows 凭据管理器单条上限时拒绝（要求拆成多个 credential id）；审计只记 id / kind / 字段名，
  不记值。
- App 卸载保留数据时保留页面凭据；彻底删除 App 数据（`purge_data` / 清理残留数据）时删除元数据与对应
  Windows 凭据。
- `credential.request`（需要 `net.fetch` 权限）接受 `{id, method, url, headers?, body?, bodyEncoding?,
  timeoutMs?, auth?}`；请求仍走同一套网络主机白名单，`Authorization` 只发给自身 origin 或用户批准的主机，
  不跟随重定向，请求/响应体上限 16 MiB。支持 `auth.type`：
  - `basic`：`password_field`，`user_field` 或字面 `user`；
  - `bearer`：`field`；
  - `header`：`name`、`field`、可选 `prefix`；
  - `query`：`name`、`field`；
  - `cos-s3`：`access_key_field` / `secret_key_field` 与可选 `region`（默认从 COS 域名推导），壳内生成 S3 SigV4；
  - `none`：无认证。
  返回 `{status, headers, body, bodyEncoding:"base64", bytes}`；壳只按字段名取凭据，字段值不返回页面。
- `credential.request` 还可带 `replace`：`{ "<token>": {"id":"<credential>", "field":"<name>"} }`。
  壳先把 token 在 URL（按 URL 组件编码）、headers（原样）、body（字节级）里替换成凭据值，
  再走同一网络白名单；使用 `replace` 时审计里的 host/path 记为 `<redacted>`，不写真实路径。
  该能力用于需要占位符的插件/页面，让凭据值只在壳内出现。
  使用 `replace` 且 `auth.type=none` 时，页面传入的 `Authorization` 模板可保留到替换后（仍要求主机已批准）。
- `media.openUrl`（需要 `net.fetch`）：接受 `{url, headers?, replace?, mime?}`，校验后登记并返回
  `https://music.localhost/m/<media_id>`。DB 只存 URL/headers 模板与 token→凭据字段引用（`remote_media`，
  schema v9），不存凭据值；媒体协议请求时再读 Windows 凭据管理器并替换，按 GET/HEAD + Range 代理上游。
  句柄 30 天滑动续期（库里的封面/播放 URL 可跨重启使用），`media.close` 可释放；App 关闭/卸载或撤销
  `net.fetch` 会清掉该 App 的句柄。审计只记 media_id 前 8 位、host/path（用了替换则为 `<redacted>`）。
  `net.download` 也认得 `music.localhost/m/<id>`：下载时由壳解析真实 URL/headers，下载记录和审计仍
  只用句柄地址，不落真实 URL。
- `credential.encrypt` / `credential.decrypt`（无网络权限）：壳用页面凭据里的口令做
  PBKDF2-SHA256 150000 次 → AES-256-GCM（12 字节随机 IV），输出/输入格式由 `prefix` 指定
  （墨匣为 `XNOTE-ENC1`）；派生密钥按 App + 凭据 + 字段 + salt 缓存在壳内存，凭据更新/删除时失效。
  页面只拿密文/明文，拿不到口令。单次明文上限 8 MiB。

## 7. 壳状态备份（元数据 + App 配置）

### 7.1 范围（已定）

- **备份**：壳元数据 + App 固定配置文件 `config.json`（格式见 [App 配置规范 v1](应用配置规范.md)）。
- **不备份**：凭据值；未声明的 App 私有数据（曲库、文档、上传文件等）；本机目录授权；下载历史、
  媒体句柄、审计日志；插件二进制；WebView 数据。

**壳元数据**（进 `state.json`）：

- `shell.db` 里的注册 / 配置类数据：`apps`（含 manifest 快照 / hash / 声明权限）、`perm_grants`、
  `window_prefs`、`overlay_prefs`、`hotkey_bindings`、`net_hosts`、`net_types`、`svc_secrets`
  （只有 profile id 引用）、`svc_approvals`（服务 id + spec hash）、`storage_bindings`（旧备份迁移入口）。
- 壳设置：`panel`（面板尺寸 / 主题）与 `autostart`；自动快照的 `auto/interval_hours/keep`
  不进快照，恢复后保留本机当前开关。
- 凭据档案元数据：`<DataRoot>/secrets/profiles.json`（不含值）。
- 插件清单：壳内置 / 共享 / 专有目录里扫到的 id、版本、scope（不打包文件）；包安装额外记录
  `.xshell-install.json` 的 source/signed/keyId/dev/installedAt。应用内置（L1）由 App 通过
  `plugin.report` 上报 id/version，不在目录清单中。
- 壳内置插件配置的**记录**：当前记录 COS 的 `enabled/profile_id/bucket/region`；只记录、不自动恢复
  （连接配置是本机信任锚，见 [应用数据、插件与备份同步方案](应用数据与插件备份同步方案.md) M1）。
- 每个 App 固定 `config.json` 的清单 + sha256 / 大小。
- 声明 `backup.data` 的插件数据清单 + sha256 / 大小（`plugin-data/<id>/backup.json`；
  默认不备份，见 [App 配置规范 §4.1](应用配置规范.md)）。

**明确不迁**：目录授权（绝对路径 / 句柄）、凭据值（DPAPI 绑本机本用户）、App 私有数据。

### 7.2 App 配置怎么来（固定文件）

每个 App 只有一份配置：`<DataRoot>/apps/<app_id>/data/config.json`；字段、主题和插件配置信封见
[App 配置规范 v1](应用配置规范.md)。壳 v0.9 的行为：

- **配置只读这个固定文件**；文件不存在就不备份该 App 的配置。插件数据另按
  `plugin-data/<id>/backup.json` 声明处理，不读其他无名文件。
- 旧位置（墨匣 `settings.json`、云匣 `xdrive/config.json`）需要 App / 插件按规范迁移；迁移完成前
  不属于备份范围。音匣 `ctx.storage` 已镜像到 `plugin-data/<id>/storage.json`，但只有
  `plugin.json` 声明 `backup.data` 时才进入快照。
- 敏感字段按 key 名分词剥离（`password` / `pass` / `pwd` / `secret` / `token` / `apiKey` /
  `accessKey` / `privateKey` / `credential` / `authorization` / `cookie` / `session*` /
  `auth` / `key` 等），并记一条 warning（不记值）。
- M2a 起，本地可读的插件 `plugin.json` 还会按 `config[].secret` / `type:"password"` 再过滤一次；
  L1 远端清单不在本地可读范围时仍依赖字段名规则与 App 迁移不自带凭据。
  这里只是防御；规范要求凭据不要写进配置。
- 恢复时备份 JSON 与本地 JSON 深度合并：只覆盖备份里有的非敏感字段，本地已有但备份没有的字段
  （包括本地凭据值）保留；本地文件不存在时写入脱敏后的备份。
- 单文件 ≤ 1 MiB；App 运行中拒绝写回。

### 7.3 备份格式

```text
<壳绑定的桶>/
  xshell/backups/<backup-id>/
    state.json
    state.sig
    apps/<app_id>/config/config.json
    apps/<app_id>/plugin-data/<plugin_id>/<file>
```

`state.json` 含：schema 版本、创建时间、壳版本、设备名（不含密钥）、`kind`、`device_id`、
`content_hash`、元数据本体、配置/插件数据文件清单（路径 + sha256 + 大小）。快照命名用 UTC 时间并带类型后缀，
列表按时间倒序；`state.sig` 是备份 SecretKey 派生的 HMAC-SHA256。

- **触发**：手动「立即备份 / 从备份恢复」；自动快照默认关闭，开启后按 1–168 小时间隔调度
  （壳每 30 分钟检查一次），内容哈希未变化时跳过；`backup.data=auto` 的插件数据才进自动快照。
- **自动同步检查**：`sync_auto` 默认关闭；每 30 分钟列出其他设备的较新快照，验签后只写
  `backup.pending_sync`，面板提示“待确认”。用户查看内容/确认恢复或忽略后才更新 last_seen；
  **不自动下载配置、不自动覆盖本机**。
- 旧快照不自动删除；面板可按 ID 删除（先删 `state.json`，再删其余对象）；自动保留只清 `auto`，
  按设备分组保留最近 N 份，手动 / 安全快照不自动删除。

### 7.4 恢复流程

1. 列出 `xshell/backups/` 下的快照；读取 `state.json` 并校验 schema 与 `state.sig`；配置文件
   下载后校验 sha256。旧快照缺少签名必须额外确认。
2. 先出**预览**，不直接覆盖：
   - 缺少的 App；
   - 权限、网络主机、下载类型、凭据引用、存储绑定、凭据档案、窗口/快捷键等明细；
   - 声明 `backup.data` 的插件数据（App / 插件 / 文件数 / 字节）；
   - 会被合并 / 预先写入的 App 固定 `config.json`（含当前文件的备份）；
   - 需要重新登记的凭据档案、目录授权。
   预览返回 `stateHash`；恢复请求必须带同一个 hash，hash / 确认 / 运行中检查在恢复前安全快照之前完成。
3. 确认后：
   - 备份中出现的 App 只要仍在运行就阻止恢复（避免运行态权限/窗口偏好被覆盖）；
   - App 未安装：**不静默安装**，走正常安装流程（重新拉 manifest、重新批准权限）；但备份里的配置会
     预置到 `<DataRoot>/apps/<app_id>/data/`，安装后可直接读到；
   - 权限 / 网络授权 / 凭据引用 / 凭据档案元数据：恢复前显示明细并确认；
   - 服务批准：只显示，不在恢复时自动写回；需要在应用内重新确认；
   - 新增凭据档案的 `allowed_apps` 不自动恢复，需在面板重新授权；
   - 配置文件：先备份当前文件，做 JSON 合并后原子写入；App 运行中则提示先退出（避免写回被覆盖）；
   - 插件数据：先完整下载校验整组再写回，并重建 `backup.json` 声明；不自动执行插件代码；
   - 壳内置插件连接配置：只记录在快照里，**不自动恢复**；面板需重新填写/确认；
   - 凭据档案元数据恢复，但值要重新登记；预览显示档案可读性。
4. 恢复前先在当前 COS 配置下留一份当前状态快照，失败可回退。

### 7.5 安全与隐私

- 备份在用户自己的私有桶；包含 App 配置，可能含个人数据，用户手动触发并预览文件清单。
- 不含凭据值；换机的边界写在恢复预览里，不假装能完整迁移。
- 备份默认建议专用凭据档案；2026-12-16 按用户要求允许共享模式：壳可直接复用已授权给 App 的
  COS 档案/桶，此时应用服务也能访问备份，隔离性降低。`state.sig` 绑定备份 SecretKey；
  未做客户端加密，建议桶开启服务端加密，后续再评估客户端加密。

## 8. 契约变更清单

| 面 | 变更 | 兼容性 |
|---|---|---|
| manifest | 申请权限新增 `storage`；App 配置固定为 `config.json`，不在 manifest 声明 | 旧壳忽略未知字段；不声明 `storage` 的 App 行为不变；配置由固定文件约定 |
| bridge | 新增 `storage.info/list/read/write/remove` 与 `plugin.report`；`BRIDGE_VERSION` 0.5 → 0.6 | 旧 App 不调用即不受影响；新 App 用 `sys.info.caps` 探测 |
| bridge | 增补 `credential.save/list/patch/delete`；`BRIDGE_VERSION` 0.6 → 0.7 | 新能力无读取值接口；旧 App 不调用即不受影响 |
| bridge | 增补 `credential.request`（需要 `net.fetch` 权限） | 页面只按字段名取用；受同一套网络白名单约束 |
| bridge | 增补 `credential.encrypt/decrypt`（本地 PBKDF2 + AES-GCM） | 页面不接触口令与派生密钥；格式由调用方 prefix 决定 |
| 权限 | 新请求权限 `storage`（归属「壳内置」）；能力 → 权限映射 | 未批准 fail-closed |
| 面板 IPC | 壳内置列表 / 配置；storage 绑定管理；备份列表 / 创建 / 恢复；插件归属口径 | 面板与壳同版本 |
| DB | 新增 `storage_bindings`（app_id, profile_id, bucket, region, enabled, updated_at）；`SCHEMA_VERSION` 6 → 7 | 迁移前自动备份旧库 |
| 路径 | `<DataRoot>/builtins/<id>/config.json`；App 私有插件 `service` 扫描 | 旧数据不受影响 |
| 审计 | `storage.*`、`backup.create/restore/auto/delete/settings/sync/ack`；`secret.read` 带调用者 | 只增不改；不记值 / 内容 |
| 文档 | 插件开发指南词汇加「壳内置插件」；面板按钮 / 文案按归属分组 | 根仓 `terms-check` 不受影响（只扫 HTML/JS） |
| `svc` | 归户口径不再包含共享插件；App 侧可用口径保持 | 现有 App 的 `svc.list` 不断；面板条目会变少（预期） |

## 9. 安全模型

- **凭据值**：只在 Windows 凭据管理器 → 壳内存；App 页面拿不到；审计不记值。
  DPAPI 仍只防别的用户 / 拷贝，防不了同用户的恶意进程（沿用 v0.8 的诚实边界）。
- **App 存储**：按 App 绑定 + `apps/<app_id>/` 前缀隔离；能力代码里强制，不参数化 bucket。
- **壳内置**：信任边界就是壳本身；第三方不能安装壳内置；壳二进制更新走现有自更新校验。
- **备份**：用户手动触发 + 预览；不含凭据值；桶应私有。默认推荐专用档案/最小权限子账号，
  也允许显式复用已有 App COS 档案和桶（共享模式，隔离性降低）。
- **不做**：多用户 / 跨机同步冲突解决 / 任意第三方壳内置 / 把用户密钥存进 COS。

## 10. 用户故事与验收

| # | 故事 | 验收 |
|---|---|---|
| U1 | 我在面板看插件归属 | 面板分组为 壳内置 / 共享插件 / 专有插件；`gomusicdl-engine` 只列 1 条（音匣）；其余 App 不再有它 |
| U2 | 剪掉共享幽灵 | `apps.list` 的 `svc_count`：音匣 1（迁移后）、云匣 1（xdrive）、其余 0；`apps.svc_all` 不再出现 5 条 gomusicdl |
| U3 | 私有音乐引擎 | `gomusicdl` 的 `engine.exe` 在音匣私有目录；壳能扫描并批准 / 启动；`plugins/` 里没有 gomusicdl；`.prev` / `tmp` 清理 |
| U4 | 我在壳里登记一次 COS 凭据 | 凭据档案是唯一值来源；COS 配置只有 profile id；面板能看到「被哪些 App 引用」 |
| U5 | 不同 App 用不同桶 | 音匣 / 墨匣 / 云匣在壳面板各自绑定不同桶；各自读写命中各自的 `apps/<app_id>/` |
| U6 | App 之间隔离 | 一个 App 读 / 写另一个 App 的 key 返回 `EPERM`；读 `xshell/` 也 `EPERM`；未绑定 / 未批准同样 `EPERM` |
| U7 | 壳备份 | 面板可创建快照；`state.json` 含元数据 + App 固定 `config.json`（敏感字段已剥离）+ 内置插件配置记录（不自动恢复）；记录里没有任何凭据值；恢复预览列出差异 |
| U8 | 换机 / 重装恢复 | 元数据可恢复；服务批准需重新确认；新增凭据档案的 allowed_apps 需重新授权；缺的 App 走正常安装 + 审批；其配置已预置到数据目录；凭据重新登记；目录授权重新选；不假装能恢复 DPAPI |
| U9 | 凭据轮换 | 改 Windows 凭据值后，COS 下一次调用用新值；走 stdin 的 App 服务提示重启；审计有记录、无值 |
| U10 | 旧 App 不受影响 | 不声明 `storage` 的 App 行为不变；配置备份只读固定 `config.json`，不需要 manifest 声明；旧壳忽略新字段 |

## 11. 里程碑（实现状态）

| 阶段 | 内容 | 状态 |
|---|---|---|
| **M0** | 归属口径拆分 + App scope 插件 service 支持 + 面板分组 / 文案 | 代码已实现；本机 `gomusicdl` 数据迁移待新壳首次运行后执行（当前 0.8.5 仍在用 shared 副本，先不打断） |
| **M1** | 壳内置清单 + 凭据管理壳内置化（UI 挂入「壳内置」） | 已实现 |
| **M2** | COS 壳内置：壳自己的桶、App `storage.*`、每 App 绑定 | 已实现（bridge 0.6；应用内选桶改为壳面板绑定） |
| **M3** | 壳状态备份 / 恢复（固定 `config.json` + 快照） | 已实现（手动/自动快照 + 签名 + 删除 + 预览 + 合并恢复 + 声明过的插件数据 + 自动同步检查） |
| 跟进 | 已做：音匣 / 墨匣 / 云匣页面配置迁到 `config.json`；L1 插件清单上报；L2/共享安装来源/签名记录；插件数据协议与音匣 localStorage 镜像。未做：墨匣 / 云匣接入 `storage`；`private-plugins` 安装脚本支持带引擎 app scope；应用内选桶；L1 签名；自动跨机同步 | 部分已做 |

## 12. 非目标

- 不做任意第三方「壳内置」；不做壳内置安装 / 卸载 / 签名体系。
- 不做通用文件同步 / 大文件流式 / 多厂商抽象；网盘文件仍归 xdrive。
- 不做凭据值跨机同步，不把 Windows 凭据管理器换成云 KMS。
- 不做 App 数据（曲库 / 文档 / 上传文件）的整目录备份。
- 不做多用户、跨机实时同步、自动冲突合并（v0.9 用快照 + 预览 + 覆盖前备份）。

## 13. 已决议（实现时定）

1. **自动备份**：v0.9 已做手动快照 + 可选定时自动快照（默认关闭）；变更触发 / 按 App 开关留到后续。
2. **选桶入口**：v0.9 在壳面板「腾讯云 COS → App 存储绑定」里维护；App 内选桶与
   `storage.options` / `storage.bind` 留到后续。
3. **App 配置**：固定为 `<AppData>/config.json`；格式、主题与插件配置见 [App 配置规范 v1](应用配置规范.md)，
   模板 / Schema 在 `assets/`。壳不扫描其他文件名，也不通过 manifest 声明发现。
4. **凭据档案元数据是否进备份**：进备份，但只带元数据，不带值；换机后仍要重新登记凭据。

## 14. 实现记录（2026-12-16）

### 14.1 已落地

- `model::BRIDGE_VERSION` 0.5 → 0.6；新增请求权限 `storage` 与 `storage.info/list/read/write/remove`
  能力（`main.rs` 异步执行，`cos.rs` 做 S3 兼容口 SigV4 签名）。
- 新增 `src/cos.rs`：ListBuckets / ListObjectsV2 / GetObject / PutObject / DeleteObject；
  配置落在 `<DataRoot>/builtins/cos/config.json`，凭据从凭据管理取。
- 新增 `src/backup.rs`：壳体元数据 + 固定 App `config.json` 快照、预览与恢复；
  备份前剥掉敏感字段；恢复时与本地 JSON 合并、保留本地凭据值；上传顺序为配置文件 →
  `state.json`（提交标记）；恢复前先自动建一份当前快照，并检查运行中的 App。
- M1（2026-12-16 晚）：`state.json` 增加 `builtin_configs` 记录（当前 COS，只记录不自动恢复）；
  旧 state 通过 `serde(default)` 兼容；敏感字段按分词规则加固（如 `db_pwd` / `smtp_pass` /
  `session` / `auth` / `key`）。实施与审查见
  [应用数据、插件与备份同步方案](应用数据与插件备份同步方案.md) §6/§8。
- M2a（2026-12-16 晚）：恢复预览列出权限/网络/凭据引用/档案/存储绑定/服务批准明细，需用户确认；
  服务批准不自动恢复；凭据引用与存储绑定校验档案存在且允许该 App；本地可读插件清单按
  `secret` / `password` 过滤字段；`stateHash` 绑定预览与恢复，安全快照前先做 hash/确认/运行中检查；
  新增档案不恢复 allowed_apps、ID 规范化/去重。
- M2b（2026-12-16 晚）：初版要求备份档案独立（`allowed_apps=[]`）；后按用户要求允许共享模式
  复用已有 COS 档案和桶；`state.sig` 来源签名；快照
  `kind/device_id/content_hash`；自动快照（默认关、去重、按设备保留 auto、删除 API、失败清理/GC）。
- 新增 [App 配置规范 v1](应用配置规范.md)：固定文件、XUI 主题映射、插件配置信封；
  配 `assets/app-config.template.json`、`assets/app-config.schema.json` 与插件条目模板。
- M3 起：主窗/浮层文档开始时注入 `window.__XSHELL__.config`；音匣/墨匣/云匣页面配置迁到
  `config.json`，页面级凭据进固定 `secrets.json`；恢复预览列缺失插件（壳已知的共享/App 私有 +
  App 通过 `plugin.report` 上报的 L1）；包安装写 `.xshell-install.json`；
  `plugin-data/<id>/backup.json` 声明过的手动/自动插件数据进入快照，音匣 `ctx.storage`
  在壳内镜像到 `plugin-data/<id>/storage.json`。
- 自动同步检查（`sync_auto` 默认关）：列出其他设备较新的快照，验签后写 pending 并在面板提示；
  不自动覆盖，恢复仍走预览确认。
- DB schema 6 → 7，新增 `storage_bindings`；`manifest` 新增 `storage` 权限；
  面板插件页新增「壳内置 / 共享插件 / 专有插件」分区与 COS 配置页。
- `svc` 归属口径与可用口径拆分；App 私有插件包内的 `service` 会被扫描；共享插件的
  service 不再进入每个 App 的 `svc_count` / 面板归属。

### 14.2 未做 / 后续

- **本机数据迁移**：`<DataRoot>/plugins/gomusicdl` 与音匣私有目录的旧副本尚未移动；
  等新壳接管后再迁到 app scope（需要重新确认一次插件参数，因为 spec hash 含 exe 路径）。
- **App 配置迁移**：音匣/墨匣的 `config.json` + `secrets.json`、云匣页面偏好已迁；云匣服务配置
  `xdrive/config.json` 仍归插件自己的读取方案，不机械搬进 App config。
- App 侧：墨匣 / 云匣接入 `storage`；应用内选桶；`private-plugins` 安装脚本支持带引擎的 app scope。
- 自动覆盖 / 冲突合并与每 App 自动快照开关；L1 插件签名上报（当前只上报 id/version；
  L2/共享已有安装记录）。
- 凭据档案元数据替换策略（当前恢复只补缺失档案，不覆盖已有档案）。
- 真机 COS 联调（本次只验证了 SigV4 向量与离线逻辑；未用真实凭据访问 COS）。

### 14.3 已知限制

- 面板里的 COS 配置 / 备份 / 恢复以及自动快照调度 / GC 是同步网络调用；网络慢或桶很大时会
  阻塞壳事件循环（而不只是面板），目前没有取消/后台任务；App 侧 `storage.*` 走后台线程回包。
- 自动同步只做“发现其他设备的较新快照 + 提示/预览”；不自动拉取配置、不做冲突合并或覆盖。
- 备份覆盖每个 App 的固定 `config.json` 和声明过 `backup.data` 的 `plugin-data`；旧
  `settings.json` / `xdrive/config.json` 需按 [App 配置规范 v1](应用配置规范.md) 迁移，
  App 私有数据（曲库/文档/上传文件）仍不备份。脱敏按字段名 + 本地可读插件
  清单的 `secret` 声明，不是内容级 DLP。
- 服务批准不自动恢复；凭据档案/凭据引用/网络授权仍需用户确认。备份有 HMAC 来源签名，
  但未做客户端加密，恢复输入仍按不可信处理。
- `state.sig` 绑定当前备份 COS 凭据的 SecretKey；轮换/更换备份凭据后旧快照会验签失败，
  需要旧凭据恢复或后续加入签名密钥迁移方案。
- v0.9 恢复不自动安装缺失 App，也不恢复凭据值 / 目录授权；缺失 App 的配置和声明过的插件数据
  会预置到数据目录。
- 恢复是叠加式：备份里没有的现有权限 / 绑定不会被删除。
- `storage` 对象仅 UTF-8 文本，单对象 8 MiB；二进制 / 大文件仍走 App 自己的服务。

### 14.4 验证

- `cargo fmt --check` / `cargo clippy --locked --all-targets`：通过。
- `cargo test --locked --all-targets`：284 passed（另有 example 6 passed；含 1000 App 配置/前缀/备份规模测试与旧绑定迁移测试）。
- `cargo build --release --locked`：本地 0.10.0（bridge 0.8），`--version` 确认；未打 tag、未发布。
  `tools/check-exe.ps1` 0 项失败。
- 根仓 `node tools/doc-check.mjs --strict`、`node tools/terms-check.mjs` 通过。
- 面板内嵌 JS 用 `node --check` 通过（插件页 / COS 页另用 mock host 渲染过）；真机 COS 联调与
  面板点击验收未做（当前运行的仍是 0.8.5）。
