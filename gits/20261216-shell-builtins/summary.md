# v0.9：壳内置插件（凭据 / COS）与插件归属整理

## 做了什么

- 插件归属拆成 **壳内置 / 共享插件 / 专有插件** 三条线；共享插件自声明的 service 不再被
  写进每个 App 的 `svc_count` / 面板归属，面板单独显示「共享插件」。
- 专有插件支持包内 `service`：扫描 `<AppData>/plugins/<id>/plugin.json`，只挂到该 App；
  为把 `gomusicdl` 引擎迁出共享目录做准备。
- 壳内置插件清单 + 面板「壳内置」区：`credentials`（凭据管理）、`cos`（腾讯云 COS）。
- COS：`src/cos.rs`（SigV4、ListBuckets/ListObjectsV2/GetObject/PutObject/DeleteObject）；
  壳自己的备份配置 + 每 App 绑定；App `storage.info/list/read/write/remove`（bridge 0.6）。
- 壳状态备份 / 恢复：`src/backup.rs`；元数据 + App 固定 `config.json`（密码 / 密钥字段剥离后再上传），
  恢复时与本地 JSON 合并、保留本地凭据值，并可为缺失 App 预置配置；恢复前自动建当前快照、预览、
  拒绝写运行中 App 的配置。
- 新增 **App 配置规范 v1**（`docs/应用配置规范.md`）：固定文件、XUI 主题映射（颜色 / 白天黑夜 /
  皮肤 / 密度 / 动效）、插件配置信封；模板与 Schema 在 `assets/`。
- 新增 **应用数据、插件与备份同步方案 v1**（`docs/应用数据与插件备份同步方案.md`），已做两份
  独立审查并修订；M1 记录壳内置 COS 配置（只记录不自动恢复），旧 state 兼容，敏感字段按分词规则加固。
- M2a：恢复预览列出权限/网络/凭据引用/档案/存储绑定/服务批准，需用户确认；服务批准不再自动恢复；
  凭据引用与存储绑定校验档案与授权；本地可读插件清单按 `secret` / `password` 过滤字段；
  `stateHash` 绑定预览/恢复；新增档案不恢复 allowed_apps；恢复后复核 1 MiB 上限。
- M2b：备份默认建议独立 COS 档案；按用户要求允许共享模式复用已有 App 档案/桶；`state.sig` HMAC 来源签名；自动快照
  （`kind/device_id/content_hash`、默认关、去重、按设备保留 auto、删除/GC、失败清理）；
  `backup.delete`、自动设置与上次错误面板入口；`sync_auto` 自动检查其他设备较新快照
  （验签后只写 pending，面板提示，不自动覆盖）。
- M3 壳侧：主窗/浮层注入 `window.__XSHELL__.config`；页面级凭据固定 `secrets.json`；恢复预览列出
  壳已知的缺失插件 / 版本差异；新增 `plugin.report` 让 App 上报 L1 插件清单；包安装写
  `.xshell-install.json`；`plugin-data/<id>/backup.json` 插件数据协议与恢复。App 侧：
  音匣/墨匣/云匣页面配置迁到 `config.json`，音匣/墨匣页面凭据进 `secrets.json`，音匣
  `ctx.storage` 镜像到 `plugin-data/<id>/`；云匣服务配置 `xdrive/config.json` 仍归插件。
- DB schema 6 → 7（`storage_bindings`）；版本 0.8.5 → 0.9.0；build 出本地 0.9.0。

## 关键取舍

- 应用内选桶 / `storage.options` / `storage.bind` 留到后续；v0.9 由壳面板维护每 App 绑定。
- 备份不含凭据值、未声明的 App 私有数据、目录授权；声明 `backup.data` 的插件数据可按
  manual/auto 进入；凭据档案元数据（不含值）进备份。
- 恢复不自动安装缺失 App，但会把其配置预置到数据目录；权限/网络/凭据引用由面板确认后恢复；
  服务批准不再自动恢复，需重新确认；恢复是叠加式。
- App 配置固定为 `<AppData>/config.json`；壳不按文件名扫描、不依赖 manifest 声明。音匣 / 墨匣 /
  云匣页面配置已迁移；含页面级凭据的应用把凭据放同目录 `secrets.json`，不进壳备份。
- 本机 `gomusicdl` 数据迁移没有在运行的 0.8.5 上直接做（避免打断当前进程）；等新壳接管后
  迁到 app scope。因为 spec hash 含 exe 路径，需要用户在音匣里重新确认一次插件参数。

## 验证

- `cargo fmt --check` / `cargo clippy --locked --all-targets`：通过。
- `cargo test --locked --all-targets`：284 passed（example 6 passed；含 1000 App 规模测试与旧绑定迁移测试）。
- `cargo build --release --locked`：本地 0.10.0（bridge 0.8）；`tools/check-exe.ps1` 0 失败；未打 tag/未发布。
- 根仓 `doc-check --strict` / `terms-check`：通过；面板内嵌 JS `node --check`：通过。
- 音匣/墨匣/云匣迁移检查：各自语法、门禁、单测通过（音匣 plugin L1 / UI / store；墨匣
  `npm test` + `npm run test:store`；云匣 `check-web` + Go 测试）。
- 面板用 mock host 渲染了插件页与 COS 页；**未做真机 COS 联调**。

## 还没做

- 本机 `gomusicdl` 实际迁移；`private-plugins` 带引擎 app scope 安装脚本。
- 墨匣 / 云匣接入 `storage`；应用内选桶。
- 真实 COS 读写验证；L1 插件签名上报；自动覆盖 / 冲突合并与每 App 自动快照开关。

## 后续增补（本地未发版，bridge 0.8）

- COS 连接模型：一个壳可维护多个连接（id / 桶 / 地域），密钥进 Windows 凭据管理器；默认连接 +
  App 按连接覆盖（`storage_overrides`，schema v8），COS 页面不再逐个 App 绑定；备份/恢复覆盖覆盖关系。
- DB schema v8 → v9：新增 `remote_media`（URL/headers 模板、token→凭据字段引用），供媒体代理跨重启使用。
- 发布版本规划（2026-12-17）：下一次对外发布用 **0.10.0**（0.9.0 不复用），bridge 轴升 **0.8**
  （新增 `media.openUrl` / `credential.request.replace`）；规则已写入 `AGENTS.md` 与 `CLAUDE.md`。
- 旧存储绑定清理：启动时把 `storage_bindings` 迁到 `storage_overrides`（默认组合折叠为继承，
  缺失档案的坏绑定丢弃并计数）；运行时只读覆盖；备份恢复后立即迁移。
- 壳服务侧 S3 网关：服务插件拿随机 token 的本机 endpoint，由壳代签转发；xdrive 接入壳网关，
  不再直接拿 SecretId/SecretKey，旧壳回退保留。
- 服务侧前缀：`cos_gateway.prefix` 把对象键、ListObjects 前缀/响应与 CopySource 映射到
  `apps/<app_id>/`；xdrive 已声明该字段，首次启用把桶根旧对象服务端复制到新前缀（保留原件）。
- 页面级用户凭据：索引在 `secrets/page/<app_id>.json`，字段值在 Windows 凭据管理器；
  `credential.save/list/delete` 无读取值接口；`credential.request` 壳内代发（basic/bearer/header/query/cos-s3，
  走同一网络白名单，16 MiB 上限）；`credential.encrypt/decrypt` 在壳内做 PBKDF2-SHA256 + AES-GCM。
- 页面密钥单字段更新：`credential.patch`（SecretId / SecretKey 可分开更新，不向页面回读旧值）。
- 凭据占位符：`credential.request` 可带 `replace`，壳在 URL（组件编码）/headers/body 里
  替换 token 后再出网；音匣插件 ctx 请求已接入。
- 壳内媒体代理：`media.openUrl` + 凭据替换 + `music.localhost` Range 代理；DB 只存模板与凭据引用，
  凭据值仍只在 Windows 凭据管理器/壳内存；音匣封面/播放 URL 已接入。
- `net.download` 支持 `music.localhost/m/<id>` 句柄，下载时由壳解析真实 URL/headers；
  下载记录与审计仍用句柄地址。`credential.request` 的 token 请求可保留 Authorization 模板。
- 墨匣已迁 WebDAV/COS/加密口令到壳（新壳 + `net.fetch` 权限 + 主机批准）；音匣插件密钥也已迁入壳
  （`secrets.json` 只作首次迁移；旧壳能力不全时回退），设置页只显示 token 状态。

> 远程媒体句柄使用 `remote_media`（schema v9）；旧库迁移前自动备份。

真源与完整实现记录见 `docs/xshell-v0.9-壳内置插件与云存储.md`。
