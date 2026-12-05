# 2026-12-05 插件会话：app → 自己的插件免密（壳签发 Ed25519 票据）

- logid: `20261205-svc-session`
- 时间: 2026-12-05（Asia/Shanghai）
- 状态: **已闭环**——本地门禁通过；云匣插件 0.3.0 已发站；**v0.7.0 已发版并同步到
  <https://xshell.xiaochengxu.dev/>（latest.json = 0.7.0，sha256 a75ee0c3…）**；
  本机真壳实测：清掉后端地址后重开云匣 → 不出现任何密码页 → 直接进「我的云盘」，审计有
  `svc.session {"mode":"shell","ok":true,"pubkey":"eRkyJ8V8","svc":"xdrive"}`。
- 触发: 用户要求「XShell 要处理好 app 和插件的关系，app 应该能访问自己的插件」。
  实测现场：云匣（xdrive 0.2.0）在 XShell 0.5.11 里首启要求用户给**自己的插件**设访问密码。

## 决策

| 选项 | 结论 |
|---|---|
| 让用户在壳里输密码 | 否决：密码页对同用户进程本来就不设防（会话密钥在 `<state>/session_secret`，读了就能自签），只是把负担转给用户 |
| 对称共享密钥（argv/env/文件） | 否决：同用户可读 → 可伪造 → 等于没提升 |
| **非对称：壳每次启动生成临时 Ed25519，票据随转发注入** | 采纳：私钥只在壳内存，插件只拿公钥；与插件包签名同栈（`ed25519-dalek` 已在依赖里，Go 侧标准库） |
| 页面自己带 token | 否决：`<img>/<video>/<iframe>` 带不了 header（v0.5 §1 老问题）；代理注入一次解决两件事 |
| 改 WebView2 请求头 | 不可行：那层没有改请求头的 API；在 `svcproxy` 写上游请求时注入 |

边界（写进契约、不美化）：同一 Windows 用户下的进程仍可直读 `apps/<id>/data/**` 与插件 config 里的
存储 AK/SK。本版提升的是「能不能**通过 API** 操作」，**不是**数据保密。

## 改动

- 新增 `src/svcsession.rs`：临时密钥对（内存）、`XSHELL_SVC_PUBKEY`/`XSHELL_SVC_ID` 的环境变量名、
  票据 `v1.<b64url(payload)>.<b64url(sig)>`（域分隔 `XSHELL-SVC-SESSION\0v1.`，TTL 60s）、
  跨语言固定测试向量。
- `src/service.rs`：`SvcAuth { None, Shell }` + `Spec.auth`（**进 spec hash**：换鉴权模式要重新确认）；
  `Supervisor` 持有签名器，`try_start` 给声明 `auth:"shell"` 的子进程注入两条环境变量；
  新增 `pubkey_b64` / `ticket` / `shell_auth`。
- `src/svcproxy_webview.rs`：`attach` 多收 `origin`；转发前先删掉页面自带的同名头，再压回壳签的票据
  （只对 `shell_auth` 服务；其它头仍零注入）。
- `src/manifest.rs`：`x_shell.svc[].auth` 只认 `none` / `shell`（拼错 `EINVAL`）；包内 `service` 块沿用老行为。
- `src/main.rs`：`svc_spec` 带 `auth`；窗口 attach 传 origin；新增 `audit_svc_session`（启动时记一条
  `svc.session`，不逐请求记）。
- `docs/xshell-v0.7-插件会话.md`（新）：契约、威胁边界、票据格式、注入语义、兼容矩阵、验收。
  `docs/xshell-v0.5-本机服务直连.md` §2/§3 补「v0.7 的唯一例外」；`docs/插件开发指南.md` §5 补一节；
  `AGENTS.md` 真源表加一行。
- `Cargo.toml` 0.5.11 → 0.7.0（`Cargo.lock` 随包版本更新）。

云匣侧（同批，另一仓）：`server/internal/api/shellsession.go`（验签）+ `shellsession_test.go`
（断言与 Rust 同一向量）；`withAuth` 放行有效票据；`healthz` 增 `trusted` 且 `trusted` 时
`setupRequired=false`；`config` 读两个环境变量；`web/manifest.webmanifest` 声明 `auth:"shell"`；
`app.js` 在 `hz.trusted` 时直接 `bootstrap()`；插件版本 0.3.0。

## 验证

- `cargo fmt --check` / `cargo clippy --locked --all-targets`（仅既有 unused-import 警告）/
  `cargo test --locked --all-targets`（215 + 6 全绿）/ `tools/check-exe.ps1`（0 项失败，0.7.0）。
- 跨语言向量：Rust `svcsession::tests::cross_language_vector` 与 Go
  `api.TestShellTicketCrossLanguageVector` 断言同一串票据与公钥。
- 云匣 `go vet ./...` / `go test ./...` / `node tools/check-web.js`（105 项）全绿。
- 真机闭环（2026-12-05 22:31）：壳换成 0.7.0 → 打开云匣 → `svc.install` 下载新插件 9904128 B
  （sha `100d4f7c…`）→ 用户确认 → `svc.start` → 页面直接进主界面（驱动：local · XShell 0.7.0，0 项）。
  注：本机应用记录里的 manifest 快照是用 `shell.db` 直写刷新的（面板「更新」入口在 UIA 自动化下不稳定），
  等价于「更新应用」那一步；权限与数据目录未动。
- 发布：tag `v0.7.0` → Actions 6m50s 成功 → GitHub Release + `latest.json` 同步。

## 注意

- 老壳（0.5.x）读到 `auth` 字段会忽略、不注入、不发公钥 → 云匣回落密码页，**不破坏现网**。
- 新壳 + 新 manifest 会让 spec hash 变化 → 用户需要再点一次「启用插件」并确认（有意的授权语义）。
- 壳外访问的密码 UI 本版没做：声明了 `auth:"shell"` 后应用不会再走 setup，用户也就设不了密码。
- 数据落盘仍是明文；真要防同用户读盘得做加密存储，另议。

## 0.7.1 补丁（同日）

- 批准对话框补一句「壳会话」说明：声明了 `auth:"shell"` 时告诉用户 XShell 会代应用认证、
  不必给插件设访问密码（否则对话框里的命令行看不出模式差异）。
- 契约 §5 修正「不注入 `/s/…`」的措辞：实现按 svc 全路径注入（公开端点不看这个头，少一处能写错的分支）。
- 契约 §6 明确「公钥与 service id 必须成对」；云匣侧 0.3.1 落实为**失败关闭**：
  只有 `XSHELL_SVC_PUBKEY` 没有 `XSHELL_SVC_ID` 时拒绝启动，不猜。
- 插件侧联调（不经壳）：带票据 `healthz.trusted:true` + `/api/me` 200；不带票据 401；
  缺 id 启动直接失败并打印原因（云匣 0.3.1）。

## 自审补丁（同日，闭环后再过一遍）

| 发现 | 处理 |
|---|---|
| 装过一次之后，插件不可用时页面只剩「连不上的登录框」，没有「启用插件」入口（resolveBackend 走 stored 分支） | 云匣 `startSession` 的 catch：在壳内且 `XD.service.supported()` → 切 enable 模式，自愈入口回来 |
| 壳会话下 localStorage 残留旧 token，首次 `/api/me` 先撞 401 → 闪一句「会话已过期」再恢复 | `healthz.trusted` 时先 `setToken("")` 再 bootstrap |
| v0.5 契约说确认框展示「已展开的完整命令行」，实测是原样占位符（`{port}` 安装时还没有值） | 改文档，不改实现 |
| 契约 §5 写「不注入 `/s/…`」，实现是按 svc 全路径注入 | 改文档（公开端点不看这个头，少一处分支） |
| 公钥与 `XSHELL_SVC_ID` 是否必须成对没写清 | 契约补「必须成对」；插件 0.3.1 失败关闭 |
| 真机确认框文案看不出「壳会话」模式 | 对话框补一行说明（0.7.1，已在真壳确认显示） |

> 0.7.1 与云匣 0.3.1 已分别发版/发站；本机壳与插件均为发布版本，`latest.json = 0.7.1`。

## 第二轮自审：把「会话已过期」和「下载 401」查到底（0.7.2 / 云匣 0.3.2）

用户反馈：装插件（下载那两分钟里）看到「会话已过期，请重新登录」+ 密码框。顺着这条线挖出三个真 bug：

| # | 根因 | 修法 |
|---|---|---|
| 1 | `net.fetch` / `net.download` 把 `https://svc.localhost/<id>/…` 改写成 loopback 时**没注入票据**（v0.7 只接了 WebView2 那条路），声明 `auth:"shell"` 的插件把这批请求判 401 | 壳 0.7.2：新增 `svc_session_header()`，两条 `net.*` 路径改写后都补 `X-Shell-Session`，并先删页面自带的同名头 |
| 2 | 云匣把 401 一律当「会话过期」踢回登录页——壳里那页没有任何可用入口 | 云匣：`healthz.trusted` 时置 `shellSessionMode`，`onUnauthorized` 在该模式下直接忽略；显式 logout 复位 |
| 3 | `/api/download` 自带一套鉴权（session token 或 `st/exp` 短签名），**不认壳票据** → 壳会话下「下载到本机」必 401 | 云匣 0.3.2：`downloadAuthorized` 先认壳票据 |

顺带修掉：云匣 `fs.dir.request` 传 `label` 而壳契约要 `slug` → 壳内下载第一步就 `EINVAL`
（壳在 `<DataRoot>/shared/<slug>/` 建目录再授权）；改成 `slug: "xdrive-download"`。

验证：
- 不经壳：固定 seed 签一条当前时刻票据 → 0.3.2 `/api/download` 带票据 200、不带 401；`/api/list` 带票据 200。
- 真壳（0.7.2 + 0.3.2）：选中 `img_0004.png` 点「下载」→ `fs.dir.request ok` → `dl.start` → `dl.done size=1012718`，
  文件落在 `XShellData\shared\xdrive-download\`。修之前同一操作是 `dl.deny reason=status`（401）。
- 发版：`v0.7.2` Actions 成功、`latest.json = 0.7.2`；云匣 `build=02bea39`、插件 sha `b31223512…`。
