# XShell v0.7 插件会话（壳签发）

> 状态：**已实现**（2026-12-05，XShell 0.7.0）｜代码：新增 `src/svcsession.rs`；接线 `src/svcproxy_webview.rs`（注入）、`src/service.rs`（`SvcAuth` + 子进程环境变量）、`src/manifest.rs`（`svc[].auth` 校验）、`src/main.rs`（`svc.session` 审计）
> 上位方案：`docs/xshell-v0.5-本机服务直连.md`——v0.5 把「传输」补完了，本版补的是「**信任**」。
> 起因：云匣首启要求用户给**自己的插件**记访问密码（2026-12-05 实测）；用户不该承担这件事。
> 跨语言一致性：固定 seed/时间戳/nonce 的测试向量在本仓 `svcsession::tests::cross_language_vector`，
> 云匣插件 `server/internal/api/shellsession_test.go` 断言同一串——任一边改了格式就红。

---

## 0. 版本与变更纪律

| 项 | 本版 |
|---|---|
| bridge | **不变（0.5）**：页面侧没有新能力、没有新调用 |
| DB schema | 不变（`auth` 是 manifest 字段，随 `manifest_snapshot` 一起存） |
| 新权限 | 无（沿用 `svc.local`） |
| manifest | `x_shell.svc[]` 新增可选字段 `auth`（`"none"` 缺省 / `"shell"`） |
| 新环境变量 | `XSHELL_SVC_PUBKEY`（壳 → 子进程，base64url 公钥） |
| 新请求头 | `X-Shell-Session`（壳 → 上游，签名票据） |
| 对 v0.5 §2 的修改 | 「不注入任何头」→「**只**对声明 `auth:"shell"` 的服务注入 `X-Shell-Session` 一条」 |

纪律：能力只增不改；本版**不改**任何页面 API，所以 bridge 不升、旧页面零改动。
`auth` 是新增可选字段，旧壳读到未知字段按原样忽略（serde 缺省行为），不会拒绝安装。

---

## 1. 问题：传输通了，信任没通

| 壳已经保证的（v0.5） | 缺的那一环 |
|---|---|
| `https://svc.localhost/<id>/…` 按 `(app_id, svc_id)` 查表转发 | 上游分不清「这条请求来自壳、来自这个 App」还是「本机随便一个进程」 |
| 端口由壳动态分配、不出现在页面/日志 | 插件只好自带一道**用户口令**，于是用户要给自己的插件设密码 |
| 窗口级 WebView2 过滤（别的窗口摸不到） | 壳「忠实透传、不注入任何头」，没有可传递的凭证 |

实测佐证（云匣 0.2.0 + XShell 0.5.11）：插件 `/api/healthz` 报 `setupRequired:true`，页面被判成「首启」，
用户必须设一个访问密码才能进自己的网盘；而插件的数据目录是明文的，同用户进程本来就能直读。

> **当前密码页对同用户进程其实不设防**：会话密钥落在 `<state>/session_secret`（0600），token 是 HMAC 签名，
> 同用户进程读了它就能自签一个合法会话。它只挡得住「别的 Windows 用户」和「不会读文件的程序」。

---

## 2. 威胁模型与边界（先读这节，别高估它）

**要防的**：本机任意程序 / 脚本 / 另一个 App 通过 loopback HTTP 接口读写本 App 的数据。

**不防的**（明确写出来）：同一 Windows 用户下的进程可以直接读 `apps/<app_id>/data/**`（明文落盘）、
可以读插件自己 `config.json` 里的存储 AK/SK。**数据保密需要磁盘/存储加密，本版不做。**

**为什么非对称而不是共享密钥**：共享密钥不管放 argv、环境变量还是文件里，同用户都可读 → 可伪造，等于没提升；
Ed25519 私钥只在壳进程内存、进程退出即销毁，插件只拿公钥（公钥泄露无害），把伪造门槛从「读文件」抬到「注入壳内存」。

**为什么不是 mTLS / 本地证书**：需要证书分发与信任根，收益与票据相同，成本更高；Ed25519 与插件包签名（`src/sign.rs`）
同一套实现（`ed25519-dalek` 已在本仓依赖里），插件侧用 Go 标准库 `crypto/ed25519` 即可。

**不做**：用户账户体系、多设备登录、撤销列表、替代分享密码。

---

## 3. 密钥

- 壳每次启动生成一对 Ed25519（32 字节随机 seed，`getrandom`），**只存内存**，不落盘、不进日志/审计/DB。
- 启动声明了 `auth:"shell"` 的服务时，壳给子进程环境加两条：
  - `XSHELL_SVC_PUBKEY=<base64url(32B 公钥，无 pad)>`
  - `XSHELL_SVC_ID=<service id>`（插件用它校验票据里的 `svc`，不必把 id 再写进 args）
- 壳退出 → 子进程随 Job 对象（`JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE`，已有）一起结束；下次启动是新密钥，
  **密钥轮换 = 重启壳**，不需要额外的轮换协议。
- 公钥/ID 是**壳派生值**，不进 args、不进 spec hash，因此不会让用户重复确认安装。
  但 `auth` 模式本身**进 spec hash**：从 `none` 改成 `shell` 等于换了启动语义，要求重新确认一次。

---

## 4. 票据

```text
X-Shell-Session: v1.<base64url(payload)>.<base64url(sig)>
```

`payload` 是紧凑 JSON（键序固定，便于复算签名）：

```json
{"v":1,"app":"<app_id>","svc":"<svc_id>","origin":"<应用 origin>","iat":<unix>,"exp":<unix>,"nonce":"<16 位 hex>"}
```

- **签名对象**（域分隔，避免与插件包签名串用）：
  `b"XSHELL-SVC-SESSION\x00v1." ++ base64url(payload)` 的 ASCII 字节。
- **TTL 60 秒**；插件侧允许 ±5 秒时钟偏差。壳对每个转发请求现签（Ed25519 签名量级几十微秒，可忽略）。
- `nonce` 每次随机，插件**不维护重放缓存**：重放窗口被 60 秒 TTL 收敛，且能抓本机 loopback 流量的进程
  已经能读内存与文件，不构成新增暴露面（这是有意识的取舍，不是遗漏）。
- 插件必须校验：`v==1`、`svc` 等于自己声明的 id、`origin` 非空、`iat/exp` 在窗口内、签名通过。
  任一不满足 → **按未认证处理**（`401 {"error":{"code":"EAUTH"}}`），不区分失败原因（防探测）。

---

## 5. 注入语义（对 v0.5 §2 的唯一修改）

| 问题 | 答案 |
|---|---|
| 何时注入 | 目标是 `https://svc.localhost/<svc_id>/…`，且该 svc 的 manifest 声明 `auth:"shell"`，且壳 ≥ v0.7、签名器可用 |
| 在哪注入 | `svcproxy` 写上游请求时（壳自己构造 HTTP 请求）；**不是**改 WebView2 的请求头（那层没有改请求头的 API） |
| 请求里已有同名头 | 先删掉页面带来的同名头，再压回壳签的那条——页面无法伪造 |
| 其它头 | 仍然零注入（`Authorization` / `Cookie` / `Range` / `Content-Type` 原样透传） |
| 不注入到 | 别的 App 的 svc、别的 host；`/s/<token>/…` 这类公开分享路径**也会带上**这一条——公开端点本来就不看它，无副作用（不按路径再分一次，少一处能写错的地方） |
| 失败 | 票据构造失败 → 不注入（上游按未认证处理），转发本身照常 |

> 一次注入解决了两个老问题：① 认证；② `<img>/<video>/<iframe>` 这类**带不了 header** 的请求
> 也能直连（v0.5 §1 的老限制），不再必须走 `/api/link` 短签名（应用可以后续简化，不在本版范围）。

---

## 6. 插件侧义务

1. 读环境变量 `XSHELL_SVC_PUBKEY`（没读到 → **维持现状**：密码模式，不认识就别改任何行为）；
   再读 `XSHELL_SVC_ID`，用它校验票据里的 `svc` 与自己一致。
   **两个必须成对出现**：只有公钥没有 id（或反之）一律当作「没配置壳会话」——宁可回落密码页，不猜。
2. 鉴权顺序：`Authorization: Bearer` / Cookie 会话优先 → 否则验 `X-Shell-Session` → 通过即视为
   「本机单用户、经壳转发、属于本 App」，不再要求注册/登录。
3. `/api/healthz` 新增字段 `"trusted": true|false`（本次请求是否经壳认证）；`trusted:true` 时
   `setupRequired` 一律为 `false`（否则页面仍会弹设密码引导）。
4. 写请求仍必须带 `X-XD-Request: 1`（CSRF 口径不变）；密码、分享、签名直链逻辑全部不变。
5. 参考实现：Go `crypto/ed25519.Verify` + `base64.RawURLEncoding`，公钥 32 字节。

---

## 7. 应用侧（以云匣为例）

1. 壳内 + `svc.list`（bridge ≥ 0.5）→ 起服务（同 v0.5 §7）；
2. `GET /api/healthz` → `trusted:true` → **跳过登录/设密码页**，直接进主界面；
3. `trusted` 缺失或 `false`（旧壳 / 未声明 `auth:"shell"`）→ 现有密码流程**一字不改**；
4. 页面拿不到也不关心密钥与票据，**不需要新增桥能力**。

---

## 8. 审计

| 事件 | 时机 | 记什么 |
|---|---|---|
| `svc.session` | 服务以 `auth:"shell"` 启动时（`svc.start` 与窗口打开时的 autostart 都算）一条 | `svc`、`mode:"shell"`、`pubkey` 前 8 位、`ok`；**不记票据全文** |
| `svc.proxy` | 沿用 v0.5：handler 挂载失败 | 错误信息 |
| 插件侧 | 验签失败 | 由插件自己记（本版不强制） |

不逐请求记审计（云匣一次进目录就是几十个请求），否则日志会被刷爆。

---

## 9. 未做

- 按键（method/path）绑定票据：重放窗口靠 60 秒 TTL 收敛；
- 撤销/吊销单个插件：密钥随壳重启轮换，没有持久化身份；
- 壳外访问的密码 UI：声明了 `auth:"shell"` 后应用不会再走 setup，用户也就没法在壳外设密码（要的话另开一版）；
- WebSocket / SSE（沿用 v0.5 未做）；
- 包内 `service` 块（`plugin.json`）声明 `auth`：本版只认 manifest 的 `x_shell.svc[].auth`；
- 数据落盘加密（真正的「防同用户读盘」得靠它，另议）。

---

## 10. 兼容、回归、验收

| 组合 | 行为 |
|---|---|
| 新壳 + 未声明 `auth` 的 v0.5 应用 | 完全同 v0.5：不设环境变量、不注入、密码流程照旧 |
| 新壳 + 声明 `auth:"shell"` 但插件不读环境变量 | 插件忽略公钥；壳注入的头无人校验；密码页照旧（可用） |
| 旧壳（0.5.x）+ 声明 `auth:"shell"` 的新 manifest | 旧壳忽略该字段、不注入；插件没有公钥 → 密码页（可用，每台机设一次） |
| 新壳 + 新插件 | 壳内**免密直接进主界面** |

回归门禁：`cargo fmt --check`、`cargo clippy --locked --all-targets`、`cargo test --locked --all-targets`、
`tools/check-exe.ps1`。

新增单测：票据签/验往返、过期与 ±5s 边界、`svc` 不匹配、畸形票据、页面自带同名头被覆盖、
未声明 `auth` 时不注入、`manifest` 里 `auth` 非法值报 `EINVAL`、`XSHELL_SVC_PUBKEY` 只给声明过的服务。

真壳验收（`docs/verification.md` 追加一节）：清空 `<data_root>/apps/<netdisk_id>/data/xdrive` → 打开云匣 →
**不出现密码页**、直接列出目录；审计里有一条 `svc.session`；关壳再开（新密钥）后仍免密；
把 manifest 的 `auth` 去掉（旧行为）→ 回到设密码页。
