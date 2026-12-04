# XShell v0.3 网络出口与文件下载能力设计（draft-1）

> 读者：壳侧实现者、应用接入者、评审者。
> 定位：**已实现**（v0.3）。实现与设计的偏差统一登记在 §18；§15 是仍可调整的产品决策。
> 上游：`docs/xshell-v0.2-能力契约.md`（bridge 0.2）；
> `D:\xiaochengxu-dev\music-player\docs\音源插件方案与界面落点.md` §4（`net.fetch` 原始提案）。
> 实测：2026-12-01，Windows 11 + WebView2 + `wry 0.57.4` / `ureq 3.5.2`（依赖源码实读）。
> 隐私：本文不出现任何私有实例地址，一律写 `<你的私有实例>`。
> 测试台已迁至独立仓 `xiaochengxu-dev/xshell-test`（线上 <https://xshell-test.xiaochengxu.dev/>）；
> 本文出现的 `test-pwa/` 是旧名，现指独立仓 `xshell-test` 的 `site/`（页面）与 `tools/`（本地服务）。
> `/dl/*` 反例是动态响应，只能在本地跑（`tools/serve-dl.py`），静态线上站没有这些路由。

---

## 0. 一页结论

| 你的要求 | 设计回答 |
|---|---|
| 文件下载是不是搞个接口 | 是。加**一个**能力原语 `net.download`（壳内流式写盘），不是做下载器 |
| 文件本身要各种检查 | §6 五段管线：URL → 响应 → 内容（魔数）→ 落盘 → 完成校验 |
| 还要审核 | §10：安装审批 + 运行时主机审批 + 面板下载历史；§9：每次尝试都有审计 |
| 音乐 / 视频 / PDF / 图片 | §6.4 四类白名单 + 单文件上限；其它类型一律拒 |

六条结论：

1. **要做，而且第一件事是"关一个已有的口子"。** wry 默认允许页面下载
   （`wry-0.57.4/src/lib.rs:868`，注释在 `:1361` 明说"默认放行、对齐浏览器行为"），
   XShell 没有设置自己的 handler（`src/` 里搜不到 `with_download`）。也就是说，**今天任何一个
   App 页面都能用 `<a download>` / blob 静默下载任意文件到用户「下载」目录**，
   没有 UI、没有类型检查、没有审计。不先关掉，新接口只是"多一条路"。
2. **只加一个原语：`net.download`。** 参数是「URL + 目标 grant 里的相对路径」，
   壳负责发请求、检查、写盘、算哈希、写审计；队列 UI 与缓存淘汰归 App，壳只做并发上限。
3. **出网策略抽成 `net.policy`，`net.fetch` 与 `net.download` 共用。**
   私有实例地址不能进公开 manifest，所以除静态 `hosts` 外，必须有
   **用户运行时批准的主机**（`net.hosts.request`）——否则音乐私有源那条路根本走不通。
4. **"检查"和"审核"分开落地**：检查是自动的（§6），审核是人可见可撤的
   （安装审批、主机审批、下载历史、面板开关），两者都进审计（§9）。
5. **播放缓存 / 下载到曲库 / 导出 PDF 图片视频是同一个原语**，区别只在落点：
   自有目录（不可见、可淘汰）vs 用户选的目录（可见、不淘汰）。不需要第二套接口。
6. **v1 刻意不做**：下载管理器（队列 UI / 调度策略归 App）、流式代理（边下边播）、
   解压、自动打开文件、MOTW 标记。理由见 §15 / §16；断点续传/多连接/类型审批见 §19。

> 本文的"审核"指**安全审批与可追溯**，不包含版权 / 内容合规审核；后者是分发方责任。
> 如果"审核"指的是内容层面（版权、违规）：壳做不了也不该做——壳没有服务端、不解码内容，
> 只能在音源 / 私有实例侧或 App 侧完成。
>
> **v0.3 扩展（已实现，详见 §19）**：任意非可执行文件类型（压缩包/其它需 `net.types.request`
> 审批）、断点续传（`pause` + `resume:true`）、大文件多连接下载（`threads`）、
> 进度快照（`net.download.status` / `net.download.list`）。

---

## 1. 现状核查：已经有一条不受控的下载路

### 1.1 页面今天就能下载，且是静默的

| 事实 | 证据 |
|---|---|
| wry 默认装一个"全部允许"的下载 handler | `wry-0.57.4/src/lib.rs:868` `download_started_handler: Some(Box::new(\|_, _\| true))` |
| 该 handler 一定被注册（条件只看 `is_some`） | `wry-0.57.4/src/webview2/mod.rs:907` |
| 放行时 wry 直接 `SetHandled(true)` + 指定结果路径 | 同上 `:972`、`:975-976`；拒绝分支 `:978` |
| `Handled=true` 意味着不显示 WebView2 默认下载 UI | `ICoreWebView2DownloadStartingEventArgs::put_Handled` 语义 |
| XShell 没有覆盖它 | `src/` 内无 `with_download_started_handler` 调用（只有 `with_navigation_handler`） |

**后果**：远程 PWA（哪怕是被 XSS 攻陷的版本）可以悄悄把文件写进 `%USERPROFILE%\Downloads`，
用户看不到"是谁下的、从哪下的、多大"，壳也记不到。这与 XShell「零信任基线 + 每次调用可审计」
的产品前提直接冲突。

### 1.2 现有三条写路径都不适合大文件

| 路径 | 形态 / 上限 | 为什么不够 |
|---|---|---|
| `fs.write` | base64 过桥，**32MB**（`src/capability.rs:17`、`:238`） | 内存翻倍、JSON 字符串过 `evaluate_script`、无 Range/重试/校验 |
| `net.fetch`（本版提案） | 文本 / JSON，**4MB** | 二进制与大文件不可行 |
| `media.open` | 只读本地文件 | 不产生文件 |
| 页面 `a[download]` | 无上限 | 无审计、无类型检查、静默落用户目录（§1.1） |

结论：缺的正是"**远程字节 → 受控落盘**"这一段。

### 1.3 下载回来的非音频文件现在"播不了"

`mime_for`（`src/media.rs`）只映射音频扩展名，其余一律 `application/octet-stream`。
所以即使下载了图片 / PDF / 视频，`media.open` 给出的 URL 也只能按 octet-stream 提供。
v0.3 需要把 mime 表扩到 `image/*`、`video/*`、`application/pdf`（协议名 `music` 不用改，
页面侧只用回包里的 `url`）。这是下载能力可用的**前置小改动**，不是可选项。

---

## 2. 场景与不变量

### 2.1 四个场景

| 场景 | 谁发起 | 落点 | 用户可见 | 生命周期 |
|---|---|---|---|---|
| **播放即缓存**（播放器 P2） | App 后台 | 自有目录 `apps/<app_id>/data/cache/media/`（`fs.own`，rw） | 否 | 可淘汰；卸载即删 |
| **下载到曲库**（播放器 P2 设置页） | 用户点按钮 | 用户 `fs.dir.pick` 选的目录（外部 grant） | 是 | 不淘汰；卸载保留 |
| **导出 / 保存 PDF、图片、视频** | 用户点按钮 | 用户选的目录 | 是 | 同上 |
| **在线播放** | 自动 | 不落盘 | — | 仍走 `net.fetch` 解析 + `<audio>` 直连 |

前两个是"同一首歌的两种归宿"，第三个是通用导出；三者共用 `net.download`。

### 2.2 五条不变量（评审时逐条对）

1. 任何出网请求都必须先过主机策略（自身 origin + manifest 静态 hosts + 用户批准的主机）。
2. 任何落盘都必须先有 **grant**（`dir` = `grant_id`，不是路径），且 `mode = rw`。
3. 所有字节都必须过类型 / 大小检查；不认识的类型一律拒，不做"先存后看"。
4. 每次尝试（成功 / 拒绝 / 取消 / 中断）都有审计；审计只记元数据。
5. 壳**不自动打开、不执行、不解压**下载物；也不把绝对路径回给 App。

---

## 3. 威胁模型

**防**：

- 被 XSS 攻陷的 App 页面（拥有全部已批准能力）；
- 恶意 / 被劫持的服务器（错误 Content-Type、HTML 冒充媒体、超长响应、重定向钓鱼）；
- SSRF（App 诱导壳访问内网 / 云元数据 / 本机端口，再把响应读走）；
- 用户误操作（同名覆盖、磁盘塞满、下载一坨看不懂的东西）；
- 伪装文件（`.mp3` 实为 HTML / 可执行文件）。

**不防**（明确写在契约里，避免过度承诺）：

- 已控制本机的攻击者（可改文件、可提权）；
- 用户主动保存危险文件后，在壳外用别的程序打开；
- 已有 rw grant 的 App 改写该目录——`fs.write` 本来就能，`net.download` 不新增这一类能力；
- WebView2 / 浏览器内核自身的漏洞。

**残余风险登记**（§15 有对应决策）：

| # | 风险 | 现状与缓解 |
|---|---|---|
| R-1 | DNS rebinding：预解析时是公网 IP，连接时变内网 | 先解析并校验全部地址；残余风险接受（静态 host 由 App 声明，攻击者需控制该域） |
| R-2 | 目录内的 junction / symlink 指向别处 | 落点由 `cap-std` 句柄约束；同用户可建链接属本机威胁，登记不处理 |
| R-3 | File System Access API（若 WebView2 暴露）可经用户对话框直接存盘 | 用户对话框即授权；审计缺口登记，P2 实测后再定是否拦 |
| R-4 | 私有源 `http` 明文 | 仅用户批准的主机可用；批准对话框明示"明文传输" |
| R-5 | 自签证书 | v1 直接拒绝（`EIO` reason=`tls`）；不给"跳过校验"开关（§15-2） |
| R-6 | App 用页面 `fetch` + `fs.write` 把 ≤32MB 的 CORS 开放数据写进自有目录，绕过下载检查 | 它写的是自己目录、不产生用户可见文件；`fs.write` 本来就有这个权限。登记并接受 |

---

## 4. 网络出口策略（`net.policy`）

### 4.1 允许的主机来自三处

| 来源 | 形态 | 适用 |
|---|---|---|
| **自身 origin** | 与 App 注册 origin 完全一致（scheme + host + port） | 自动允许（等同浏览器同源） |
| **manifest 静态 hosts** | `x_shell.net.hosts: ["music.163.com", "*.music.126.net"]` | 公开、可写进清单的主机 |
| **用户运行时批准** | `net_hosts` 表（app_id, host, port, scheme） | 私有实例、局域网、IP 直连 |

为什么必须有第三类：`<你的私有实例>` 的地址与凭据**不能进公开 manifest**
（既不安全也会泄露）。没有运行时批准，音乐私有源就走不通。

### 4.2 URL 硬规则（拒绝即 `EPERM`，带 `data.reason`）

- 仅 `https`。`http` 只允许**用户批准过的主机**（且端口匹配），批准框明示明文风险。
- 禁 `file:` / `data:` / `blob:` / `javascript:` / `about:`；禁 URL 内嵌 `user:pass@`。
- 禁 IP 直连、`localhost`、`*.localhost`、`.local`、`.internal`、`home.arpa`——
  除非该 IP/主机被用户单独批准。
- 解析后的所有 A/AAAA 必须是**全局单播**：拒 loopback、私网（10/8、172.16/12、192.168/16、fc00::/7）、
  链路本地（169.254/16、fe80::/10）、CGNAT（100.64/10）、未指定、组播、广播。
- 端口：静态 hosts 只允许 443（https）；其它端口必须走运行时批准（逐端口）。
- 重定向：**手动跟随，最多 3 跳**；每跳重新做 §4.2 全部检查；跨主机跳转的目标必须在允许列表；
  `https → http` 只允许目标是"已批准 http 主机"；**跨跳不转发 `Authorization`**。
- 禁止读取系统代理（`HTTP_PROXY` / `HTTPS_PROXY`）。ureq 默认会读环境变量
  （`ureq-3.5.2/src/config.rs:1073`），必须显式 `proxy(None)`，否则策略检查与实际连接不是同一条路。
- URL 长度 ≤ 2048；控制字符直接拒。

### 4.3 私有主机的批准流程

```text
call("net.hosts.request", { host, port?, scheme? })   → 用户确认框 → { approved: true, host, port, scheme }
                                                    → 取消       → { approved: false }
```

- 权限：**任一** `net.fetch` / `net.download`（契约这么写，实现加 `check_any_perm`）。
- 壳弹**原生确认框**（独立线程，沿用 `fs.dir.pick` 的 ADR-6 模式），文案必须含：
  申请方 App 名、主机、端口、scheme；`http` 时追加"明文传输"；IP 直连时追加"直连地址"。
- 粒度：`(app_id, host, port, scheme)` 一条；上限 **10 条/App**；可在面板逐条撤销。
- 同一 App 同时只允许 **1 个**待批准请求（`EBUSY`）；用户拒绝后 5 分钟内同 host 不再弹，直接 `EPERM`。
- `sys.info` 回包追加 `net_hosts: [{ host, port, scheme }]`（只回已批准的，用于设置页展示）。

### 4.4 超时、并发、限速

| 项 | 值 | 说明 |
|---|---|---|
| 连接超时 | 10s | 含 TLS 握手 |
| 空闲超时 | 30s（每次读） | `ureq` 的 `timeout_per_read` |
| 总时长 | 默认 60 分钟，最大 6 小时 | App 可在区间内用 `timeoutMs` 调整 |
| 并发下载 | 2/App，全局 8 | 超出 → `EBUSY`（v1 不做排队，App 自己串行化） |
| `net.fetch` 限速 | 20 次/秒/App | 超出 `EBUSY`（与 `ev.publish` 的合并策略不同：这里不合并） |
| 同目标占用 | 1 | 同 `(app, dir, rel)` 已有进行中 → `EBUSY` |

---

## 5. 接口契约

### 5.1 能力与权限

| cap | 权限 | since | 一句话 |
|---|---|---|---|
| `net.fetch` | `net.fetch` | 0.3 | 文本 / JSON，≤4MB，整包进内存 |
| `net.download` | `net.download` | 0.3 | 流式下载到 grant 内的路径，返回元数据 |
| `net.download.cancel` | `net.download` | 0.3 | 取消进行中的下载 |
| `net.download.pause` | `net.download` | 0.3 | 暂停并保留 `.part`（可续传） |
| `net.download.status` | `net.download` | 0.3 | 单条下载进度快照 |
| `net.download.list` | `net.download` | 0.3 | 本 App 的下载列表 |
| `net.hosts.request` | 任一 `net.*` | 0.3 | 请求用户批准一个私有主机 |
| `net.types.request` | 需 `net.download` | 0.3 | 申请压缩包 / 其它 / 任意非可执行类型 |

`BRIDGE_VERSION` 升到 `"0.3"`，以上能力的 `since` 均为 `"0.3"`；v0.2 应用只按 `sys.info.caps`
判断，不看版本号，因此不受影响。

`REQUESTABLE_PERMS` 新增 `net.fetch` / `net.download`；**退役 `net.proxy`**——
它从未被任何能力消费（grep 可见 `perm_for_cap` 无映射），详见 §11。

### 5.2 `net.download`

```text
call("net.download", {
  url: string,                                  // 必填；https（私有源可 http）
  dir: string,                                  // 必填；目录 grant_id
  rel: string,                                  // 必填；目标文件路径（不是目录）
  headers?: {                                   // 只允许下列键，大小写不敏感
    Referer?: string,
    Accept?: string,
    Authorization?: string                      // 仅"用户批准的私有主机"允许
  },
  expected?: { size?: u64, sha256?: string, mime?: string },
  overwrite?: "never" | "replace",              // 默认 never
  maxBytes?: u64,                               // 只能调小，不能超过类型上限
  timeoutMs?: number,                           // 60000..21600000
  resume?: boolean,                             // 从同目标最近的 .part 续传（见 §19.2）
  threads?: number                              // 1..8，大文件多连接（见 §19.4）
}) → (pending)                                   // 不立即回包：先发 download/start 事件（带 download_id），
                                                 // 完成/失败时用同一个 call_id 回包
```

页面从 `download` 事件的 `phase:"start"` 拿到 `download_id`（用于进度匹配与 cancel），
promise 在下载结束时 resolve（成功）或 reject（失败）。

完成时用**同一个 `call_id`** 回包（与 `fs.dir.pick` 同一套 pending 机制）：

```text
→ {
  download_id: string,
  dir: string,               // 原 grant_id
  rel: string,               // 最终相对路径（扩展名可能被归一，见 §6.4）
  size: u64,                 // 实际字节数
  mime: string,              // 嗅探结果
  kind: "audio" | "video" | "image" | "pdf",
  sha256: string,            // 小写十六进制
  etag?: string,
  last_modified?: string,
  elapsed_ms: number,
  resumed: boolean,
  threads: number,
  total_size: u64
}
```

失败：`reject({ code, message, data? })`，已写的 `.part` 一定被删除，目标文件不会出现半截。

- `rel` 的父目录自动创建（与 `fs.write` 一致）。
- 只支持 **GET**；需要 POST 拿字节的场景用 `net.fetch`（不落盘）。
- `rel` 额外拒绝：空、以 `/` 结尾（必须指向文件）、段内含 `<>"|?*`、单段 >200 字符。
- **`rel` 由 App 决定，壳不用 `Content-Disposition` 的文件名拼路径**（v1 完全忽略它）。
- 目标已存在且 `overwrite=never` → `EEXIST`；`overwrite=replace` → 原子替换。
- 进度事件（壳 → App，走既有 `__XSHELL_EV__` 通道）：

```js
window.__XSHELL_EV__("download", {
  id, phase: "start" | "progress" | "pause" | "done" | "error" | "cancel",
  received, total,          // total 未知时为 0
  speed_bps,                // 本次下载平均速度（字节/秒）
  error: { code, message }  // 仅 error 阶段
}, { from: "main", ts });
```

  合并频率 **200ms**（不跟 `ev.publish` 的 30/s 抢通道）；`done` / `error` 与 promise 回包
  二选一即可，建议 App 以 promise 为准、事件只做进度条。

示例：播放即缓存

```js
const { dirs } = await __XSHELL__.call("fs.dirs", {});
const own = dirs.find(d => d.source === "own");
const r = await __XSHELL__.call("net.download", {
  url: track.playableUrl,
  dir: own.grant_id,
  rel: `cache/media/${track.source}-${track.sourceId}.mp3`,
  headers: { Referer: "https://music.163.com/" },
  expected: { mime: "audio/mpeg" },
});
const media = await __XSHELL__.call("media.open", { dir: own.grant_id, rel: r.rel });
audioEl.src = media.url;
```

示例：下载到曲库（首次 `fs.dir.pick` 后记住 grant_id，之后不再弹框）

```js
const grant = localStorage.getItem("libGrant") || await pickLibrary();
const r = await __XSHELL__.call("net.download", {
  url: track.playableUrl,
  dir: grant,
  rel: `${track.artist} - ${track.title}.flac`,
});
```

### 5.3 `net.download.cancel`

```text
call("net.download.cancel", { download_id }) → { ok: true, cancelled: boolean }
```

- 幂等：已结束的 id 返回 `cancelled:false`，不报错。
- 取消后：连接关闭、`.part` 删除、审计 `dl.cancel`。
- 关窗 / 卸载 / 撤销权限 / 壳退出 → 该 App 全部下载自动取消（reason 不同，见 §9）。

### 5.4 `net.fetch`

```text
call("net.fetch", {
  url: string,
  method?: "GET" | "POST",                    // 默认 GET
  headers?: { Referer?, Accept?, Authorization?, "Content-Type"? },
  body?: string,                              // POST 用，≤64KB
  timeoutMs?: number                          // 默认 10000，最大 30000
}) → {
  status: number,
  headers: { "content-type"?: string, ... },  // 只回白名单头，不回 Set-Cookie
  body: string,                               // UTF-8；≤4MB，超出 ETOOLARGE
  encoding: "utf8"
}
```

- 响应 `Content-Type` 必须是 `text/*`、`application/json`、`application/xml`、`*+json`；
  二进制 → `EBADTYPE`（请改用 `net.download`）。
- 只按 **UTF-8** 解码；其它 charset → `EIO`（v1 不做编码转换）。
- 与下载共用 §4 的全部策略；同样 `proxy(None)`、手动重定向。
- 用途：搜索 / 解析直链 / 歌词 / 榜单等 JSON；**不探测未经批准的主机**。

> 与音乐会话里那份提案的差异：`net.fetch` 收窄为"文本"，二进制走 `net.download`；
> 新增 `net.hosts.request`（没有它，私有源无法落地）。

### 5.5 生命周期与并发

| 事件 | 行为 |
|---|---|
| App 主窗关闭 | 取消该 App 全部下载；未完成 `.part` 删除 |
| 卸载 App | 同上；`downloads` 行随 `apps` 级联删除 |
| 撤销 `net.download` 权限 | 取消在途下载；已完成文件保留（是否删由用户决定） |
| 撤销目录 grant | 取消正在写该 grant 的下载 |
| 壳退出 | 取消全部；`.part` 删除 |
| 壳重启 | `downloads` 里 `status=running` 的行改为 `interrupted`，并按 `tmp_rel` 删 `.part` |

---

## 6. 文件检查管线（"检查"落地）

### 6.1 五段门禁

| 段 | 检查 | 拒绝 | 审计 |
|---|---|---|---|
| **G0 门禁** | token / 窗口 / origin / 权限 / grant（复用五步） | `EAUTH` / `EPERM` | `bridge.call` |
| **G1 来源** | §4.2 URL、主机、端口、重定向、SSRF | `EPERM` + `data.reason` | `dl.deny` |
| **G2 响应** | 状态码、Content-Length、Content-Encoding、超时 | `EIO` / `ETOOLARGE` | `dl.deny` |
| **G3 内容** | 魔数、类型白名单、HTML 伪装、扩展名归一 | `EBADTYPE` | `dl.deny` |
| **G4 落盘** | grant rw、路径归一、磁盘余量、临时文件 | `EINVAL` / `EROFS` / `ENOSPC` | `dl.deny` |
| **G5 完成** | 实际大小、sha256、`expected.*` | `EBADHASH` / `EIO` | `dl.deny` |

任何一段失败：**目标文件不出现**，`.part` 立即删除，App 收到明确 `code` + `data.reason`。

### 6.2 G1 来源

同 §4.2。重定向的每一跳都要重做；记 `final_url` 的 host/path 到 `dl.done`（不记 query）。

### 6.3 G2 响应

- 只接受 **200**（重定向已手动走完）；3xx 残留、4xx、5xx → `EIO`（带 `data.status`）。
- `Content-Length` 已知且 > 上限 → 立刻 `ETOOLARGE`，不读 body。
- `Content-Length` 未知（chunked）→ 边写边计数，超上限中止。
- `Content-Encoding` 必须是 `identity` 或缺省；否则 `EIO`（避免"解压炸弹"和长度失真）。
- 超时 / 连接错误 → `EIO` + `data.reason`（`timeout` / `connect` / `tls` / `short`）。
- 先读前 **512B** 做魔数嗅探，再决定是否继续写 `.part`（避免把 HTML 写满磁盘）。

### 6.4 G3 内容（魔数优先，Content-Type 只做交叉校验）

> **v0.3 扩展后以 §19.1 为准**：类型从 4 类扩到 8 类（新增文本 / 压缩包 / 其它），
> 压缩包与其它类型需要 `net.types.request` 审批；可执行/脚本类永远拒绝。

| kind | 魔数（前 512B） | 归一扩展名 | 单文件上限 |
|---|---|---|---|
| **audio** | `ID3`；`FF Ex`（MPEG 帧同步）；`fLaC`；`OggS`；`RIFF....WAVE`；`ftyp` + M4A 品牌；`FF F1/F9`（ADTS） | `.mp3` `.flac` `.ogg` `.wav` `.m4a` `.aac` | **500MB** |
| **video** | `ftyp` + `isom/iso2/mp41/mp42/avc1/M4V`；`1A 45 DF A3`（EBML/WebM） | `.mp4` `.m4v` `.webm` | **4GB** |
| **image** | PNG `89 50 4E 47`；JPEG `FF D8 FF`；GIF `GIF8`；WebP `RIFF....WEBP`；AVIF `ftypavif` | `.png` `.jpg` `.gif` `.webp` `.avif` | **50MB** |
| **pdf** | `%PDF-` (`25 50 44 46 2D`) | `.pdf` | **300MB** |

**一律拒绝**（无论扩展名 / Content-Type 写什么）：

- PE（`MZ`）、ELF（`7F ELF`）、脚本（`#!`）、LNK、REG、HTA、MSI/CAB；
- HTML / XHTML / SVG / JavaScript（含 `<!doctype html`、`<html`、`<script`、`<svg`
  的"伪装媒体"——这是下载场景最常见的钓鱼手法）；
- 压缩包（zip/rar/7z/gzip）——v1 不做，避免"下载 → 解压 → 执行"的链式攻击；
- 其它未列出类型。

规则：

- **魔数决定 kind 与扩展名**；`Content-Type` 与 `Content-Disposition` 只作交叉校验。
  魔数 / Content-Type / 文件名扩展名三者不一致时记 `mime_mismatch: true`（进 `dl.done`），以魔数为准。
- 归一扩展名：**一律替换为嗅探得到的扩展名**（FLAC 存成 `.mp3` 会改成 `.flac`，无扩展名则补），
  保证 `media.open` 按扩展名给出的 mime 正确；App 必须使用回包里的 `rel`，不要自己拼。
- `ftyp` 同时服务 M4A 与 MP4：先看品牌，再退 `Content-Type`，仍不确定按 `video/mp4` 处理
  （`<audio>` 播 audio/mp4 也成立，反之不行）。
- 空 body（0 字节）→ `EBADTYPE`（reason=`empty`）。

### 6.5 G4 落盘

- `dir` 必须是当前 App 的 grant；`mode` 必须 `rw`（`EROFS`）；外部目录失效 → `ENOENT` + `grant_stale`。
- 路径：`util::normalize_rel_path`（`src/util.rs:64`）+ §5.2 的额外拒绝集。
- 临时文件：**同目录** `<rel>.part-<download_id>`，用 `create_new` 创建（目标已存在即失败）。
- 磁盘余量：写之前查一次，之后每 64MB 再查一次；要求
  `free ≥ max(1GB, 预估文件大小 × 1.2)`，不足 → `ENOSPC`，删 `.part`。
  Windows 用 `GetDiskFreeSpaceExW`（需给 `windows-sys` 加 `Win32_Storage_FileSystem` feature）。
- 外部目录 grant：落点仍是相对路径；绝对路径只出现在面板，不回 App。
- 不写 MOTW（`Zone.Identifier`）；理由见 §15-5。

### 6.6 G5 完成校验

1. 实际字节数 == `Content-Length`（已知时）；否则 `EIO`（reason=`short` / `long`）。
2. 流式计算 `sha256`（`sha2` 已是依赖）。
3. `expected.size` / `expected.sha256` 不符 → `EBADHASH`；`expected.mime` 不符 → `EBADTYPE`；
   **删 `.part`，不落最终文件**。
4. 全部通过后才做原子改名：
   - `overwrite=never`：`hard_link(temp, final)` 占位（NTFS 同卷，目标存在即失败）→ 删 temp；
     文件系统不支持硬链接时退"先查存在再 rename"（登记 TOCTOU 残余风险）。
   - `overwrite=replace`：`std::fs::rename`（Windows 语义为 `MoveFileExW` + REPLACE_EXISTING）。
5. 写 `downloads` 行 + `dl.done` 审计。

> 壳不解码媒体：能不能播（时长 / 编码 / 损坏帧）由 App 用 `<audio>` / `<video>` 验证；
> 壳只保证"字节完整、类型可信、来源可查"。

---

## 7. 数据模型与迁移

```sql
-- 用户运行时批准的主机（§4.3）
CREATE TABLE net_hosts (
  app_id      TEXT NOT NULL,
  host        TEXT NOT NULL,          -- 小写、IDN 归一；允许 IP 字面量
  port        INTEGER NOT NULL,
  scheme      TEXT NOT NULL,          -- 'https' | 'http'
  approved_at INTEGER NOT NULL,
  PRIMARY KEY (app_id, host, port, scheme),
  FOREIGN KEY (app_id) REFERENCES apps(app_id) ON DELETE CASCADE
);

-- 下载记录（面板历史 + 重启清理 + 卸载级联）
CREATE TABLE downloads (
  download_id TEXT PRIMARY KEY,
  app_id      TEXT NOT NULL,
  grant_id    TEXT NOT NULL,
  rel_path    TEXT NOT NULL,          -- 最终相对路径
  tmp_rel     TEXT,                   -- .part 相对路径（重启清理用）
  url_host    TEXT NOT NULL,
  url_path    TEXT NOT NULL,          -- 截断 120，不含 query
  status      TEXT NOT NULL,          -- running | done | failed | cancelled | interrupted
  kind        TEXT,
  mime        TEXT,
  size        INTEGER,
  sha256      TEXT,
  error       TEXT,
  created_at  INTEGER NOT NULL,
  finished_at INTEGER,
  FOREIGN KEY (app_id) REFERENCES apps(app_id) ON DELETE CASCADE
);
CREATE INDEX idx_downloads_app ON downloads(app_id, created_at DESC);
```

- 迁移：`PRAGMA user_version` 1 → 2 → 3；迁移前复制 `shell.db.bak-v<旧版本>`（沿用 v0.2 做法）。
  v3 给 `downloads` 加续传列并新增 `net_types`，见 §19.5。
- 启动清理：`status=running` → `interrupted`，按 `tmp_rel` 删 `.part`；30 天前的记录可清（审计另有 30 天滚动）。
- 卸载：`downloads` / `net_hosts` 随 `apps` 级联删除；**外部目录里已保存的文件不删**（用户财产）。

---

## 8. 进度与取消

- 沿用 `fs.dir.pick` 的 pending 模式：`app_ext_call` 返回 `None`，下载线程完成后用
  `EventLoopProxy<UserEvent::DownloadFinished>` 回投，`resolve_window` 用原 `call_id` 回包。
- 进度由下载线程 `EventLoopProxy<UserEvent::DownloadProgress>` 驱动，壳侧按 200ms 合并后
  `evaluate_script` 调 `__XSHELL_EV__`；窗口已关则丢弃并取消。
- 取消：`net.download.cancel` 置原子标志 + 关闭连接（`ureq` 的 body reader drop 即断），
  worker 检查标志后删 `.part`。

---

## 9. 审计

**只记元数据，不记 query / header / body / cookie**。写入现有
`<DataRoot>/audit/shell-YYYYMMDD.jsonl`。

| event | 字段（白名单） |
|---|---|
| `net.fetch` | host、path[:40]、status、bytes、elapsed_ms |
| `dl.start` | download_id[:8]、host、path[:40]、grant_id、rel[:120]、declared_size? |
| `dl.done` | download_id[:8]、host、path[:40]、rel[:120]、size、kind、mime、sha256[:16]、mime_mismatch?、elapsed_ms |
| `dl.deny` | host、path[:40]、rel[:120]、code、reason |
| `dl.cancel` | download_id[:8]、reason（v1 统一 `app`）、bytes |
| `dl.pause` | download_id[:8]、resume_from |
| `dl.expire` | download_id[:8] |
| `net.type.approve` / `net.type.deny` / `net.type.revoke` | kind |
| `dl.interrupted` | download_id[:8]、reason=`restart`、bytes |
| `net.host.approve` / `net.host.revoke` | host、port、scheme |
| `page.download.denied` | host、path[:40]（wry handler 拦截时；经 `EventLoopProxy` 投递，不在 UI 线程写盘） |

实现约束：`core::audit_args`（`src/core.rs:641`）是**白名单**，
`url` 字段绝不能加进去（query 里常有签名 / 凭据）。`net.*` 的 `bridge.call` 行只保留
`{cap, ok, code}`，细节由上面的专用事件承载。

---

## 10. 面板与用户审核面（壳本地页）

在每个 App 详情页新增三块：

1. **网络主机**
   - manifest 静态 hosts：只读列表（来自安装快照）；
   - 运行时批准：列表 + 「撤销」；撤销后立即生效（下一次请求 `EPERM`）。
2. **下载历史**（最近 50 条）
   - 列：名称 / 大小 / 来源 host / 时间 / 状态 / sha256 前 8；暂停/中断显示已下载/总大小与「可续传」；
   - 操作：「打开所在文件夹」（`explorer /select`，仅壳本地页可用）、「删除」（确认后删文件 + 行 + `.part`）。
3. **下载类型**
   - 基线类型只读展示；运行时批准的类型（压缩包 / 其它 / `*`）列表 + 「撤销」。
3. **缓存占用**
   - 按需遍历 `apps/<app_id>/data/` 汇总（不常驻扫描）；
   - 「清理」：App 未运行 → 直接删 `cache/`；运行中 → 发 `__XSHELL_EV__("cache.clear")` 让 App 自己清，
     避免壳删掉 App 正在读的文件。

安装 / 更新审批页：展示 `net.fetch` / `net.download` 说明与 manifest 声明的 hosts 列表；
新增权限或新增 hosts → 走重新审批（§11）。

---

## 11. manifest 与权限面

```jsonc
{
  "x_shell": {
    "min_shell_version": "0.3",
    "permissions": ["net.fetch", "net.download"],
    "net": {
      "hosts": ["music.163.com", "*.music.126.net"]
    }
  }
}
```

- `hosts` 仅在声明了 `net.*` 时有效；≤20 条；只允许 `example.com` 或 `*.example.com`
  （`*.` 只许在开头，匹配**任意子域、不含裸域**）；小写；不含端口 / 路径 / IP 字面量。
  非法 → 安装报错。
- **hosts 属于权限面**：`apply_update`（`src/main.rs:1740`）现在的再审批判据只看
  "是否新增权限"；必须扩成"**权限或 hosts 新增/变更**"，否则一次静默更新就能把
  出网范围扩到新域名。这是本设计里最容易漏的一处。
- `net.proxy` 退役：从 `REQUESTABLE_PERMS` 移除。旧 manifest 若仍声明它，会进
  `unknown_perms`（安装/更新时提示一次），**不影响安装**与其它权限；它从未被任何 cap 消费，
  所以不存在"撤销"动作。

---

## 12. 错误码

| code | 新增 | 含义 |
|---|---|---|
| `EAUTH` / `EPERM` / `EINVAL` / `ENOENT` / `EROFS` / `EIO` / `ETOOLARGE` / `EBUSY` / `EUNSUPPORTED` | 沿用 | 语义同 v0.2 |
| `EEXIST` | ✅ | 目标已存在且 `overwrite=never` |
| `ENOSPC` | ✅ | 磁盘余量不足（低于 1GB 或 1.2× 文件大小） |
| `EBADTYPE` | ✅ | 类型不在白名单 / 魔数与声明不符 / HTML 伪装 / 空文件 |
| `EBADHASH` | ✅ | `expected.size` / `expected.sha256` 不符（`expected.mime` 不符为 `EBADTYPE`） |
| `ECANCELED` | ✅ | 被取消 / 被暂停（`data.paused` 区分；暂停时 `data.resume_from` 给续传起点） |

约定：`EPERM` / `EIO` / `EBADTYPE` 等带 `data.reason`
（`host` / `scheme` / `ssrf` / `redirect` / `timeout` / `tls` / `short` / `empty` / `mime` / `quota`），
App 按 `code` 分支、用 `reason` 提示文案。

---

## 13. 落地清单

| 文件 | 改动 |
|---|---|
| `src/net.rs`（新） | `net.policy`（主机匹配 / IP 分类 / 重定向）、`fetch`、`download` worker、魔数嗅探、扩展名归一、文件名消毒；单测表 |
| `src/model.rs` | `CAPS` 增 4 项、`REQUESTABLE_PERMS` 增 2 项删 `net.proxy`；`NetHost` / `DownloadRecord`；manifest hosts 字段 |
| `src/manifest.rs` | 解析/校验 `x_shell.net.hosts`；快照里带上 hosts |
| `src/db.rs` | `net_hosts` / `downloads` 表 + CRUD；`SCHEMA_VERSION=2` 迁移 |
| `src/core.rs` | `check_perm` 支持"任一 net 权限"；host 批准/撤销；`audit_args` 不放 `url`；`apply_update` 审批面扩围 |
| `src/main.rs` | 能力分发；`UserEvent::DownloadProgress/DownloadFinished`；**给主窗与浮层都装 `with_download_started_handler(\|_,_\| false)`**；投放 `page.download.denied` |
| `src/overlay.rs` | 同上装拒绝 handler |
| `src/media.rs` | `mime_for` 扩 image / video / pdf |
| `src/panel.rs` | 网络主机、下载历史、缓存占用三块；安装审批页展示 hosts |
| `src/util.rs` | 下载路径的额外字符拒绝（或放在 `net.rs`） |
| `xshell-test/tools/serve-dl.py`（新） | 测试路由：正常音频 / 重定向 / HTML 伪装 / 短包 / 超大 / 未知长度 / 慢速 |
| `xshell-test` 验收控制台「网络与下载」域 | 手工验收（正例 + 反例逐条断言错误码） |
| 文档 | 本文件；`docs/verification.md` 增 v0.3 章节 |

依赖：`windows-sys` 加 `Win32_Storage_FileSystem`；`ureq` 无需新 feature（流式读用 `into_reader`）。

---

## 14. 验收（发布前逐条勾）

**安全（全绿才算过）**

- [ ] 未批准 `net.download` → `EPERM`，不建 `.part`、不建目标
- [ ] manifest 未声明的 host / IP 直连 / `http://127.0.0.1` / `169.254.169.254` → `EPERM` + `data.reason`
- [ ] 302 跳出白名单（3 跳内）→ `EPERM`；不落盘、`.part` 已删
- [ ] 用户批准 `<你的私有实例>` 后可用；撤销后下一次请求立即 `EPERM`
- [ ] HTML 冒充 `.mp3`（Content-Type 也写 audio）→ `EBADTYPE`，磁盘无残留（`.part` 已删）
- [ ] `.exe` / `.bat` / `.zip` / `.svg` 伪装成媒体 → `EBADTYPE`
- [ ] 谎报 Content-Length（声明 1KB 实发 10B）→ `EIO`(short)，无目标文件
- [ ] 超过类型上限（如 600MB 音频）→ `ETOOLARGE`，不写满磁盘
- [ ] 同名文件存在 + `overwrite=never` → `EEXIST`，原文件字节不变
- [ ] 取消 / 拔网 / 关窗 → `.part` 删除，审计有 `dl.cancel` 或 `dl.interrupted`
- [ ] 重启壳后无 `.part` 残留，`downloads` 里旧 `running` 变 `interrupted`
- [ ] 审计行不含 query / Authorization / Cookie / 文件内容；`bridge.call` 里没有 `url`
- [ ] 页面 `<a download>`（https、blob）全部被拒，用户下载目录无新文件；
      `data:` 同样验证（若 WebView2 不经 `DownloadStarting`，登记为已知缺口）
- [ ] `fs.write` 的 32MB 老路径不受影响

**功能**

- [ ] 50MB FLAC：下载完成 → `media.open` → `<audio>` 播放 + 任意 seek
- [ ] 300MB PDF：下载完成，`media.open` 回 `application/pdf`
- [ ] 1.5GB 视频：进度事件连续、可取消、磁盘余量保护生效
- [ ] 80MB 文件 `threads:4` 多连接完成，sha256 正确
- [ ] 4MB 音频暂停 → `.part` 保留 → `resume:true` 续传后 sha256 与整包一致
- [ ] 压缩包 / 未知二进制未申请类型 → `EPERM`(type)；批准后成功
- [ ] `status` / `list` 返回正确 state/received/total/speed_bps
- [ ] 外部目录（`fs.dir.pick`）落点正确，面板显示绝对路径，App 回包不含绝对路径
- [ ] 无扩展名 URL（`/download?id=1`）→ 按魔数补 `.mp3`，回包 `rel` 可直接 `media.open`
- [ ] 并发 3 个下载（上限 2）→ 第 3 个 `queued`，不报错

**回归**

- [ ] `cargo test --all-targets` 全绿（`net.rs` 新增策略 / 嗅探 / 路径单测）
- [ ] `cargo fmt --check` / `clippy --all-targets` / release 构建 / `tools/check-exe.ps1` 全绿
- [ ] v0.2 能力（`fs.*` / `media.*` / `win.*` / `hotkey.*` / `ev.*`）行为不变
- [ ] 迁移：带 0.2 数据的 `shell.db` 升级后，grant / 权限 / 偏好不丢
- [ ] manifest 新增/变更 hosts → 触发重新审批；只改内容仍走静默更新（`apply_update` 判据）

---

## 15. 开放决策（需要拍板）

| # | 问题 | 推荐 | 备选 |
|---|---|---|---|
| 1 | 页面自发下载（`<a download>`）v1 全拒？ | **全拒**，只留 `net.download` 一条路 | 同源放行（需另做大小/类型检查，复杂度高） |
| 2 | 私有源自签证书 | **v1 拒绝**（`EIO` reason=`tls`）；用户给实例挂有效证书 | 按主机显式"跳过校验"（风险高）；P2 做 SPKI pin |
| 3 | 单文件上限 音频 500MB / 视频 4GB / PDF 300MB / 图片 50MB | 接受，常量可调 | 按 App 在 manifest 里申请更大 |
| 4 | 缓存清理 | App 运行时发事件让它清；未运行时面板直接删 | 一律面板直删（可能删到正在读的文件） |
| 5 | 完成通知 / MOTW | >100MB 完成发托盘通知；**不写 MOTW** | 写 MOTW（PDF 会进保护视图，体验差） |
| 6 | 断点续传 | **v0.3 已实现**（单连接 Range 续传；`pause` + `resume:true`，见 §19.2） | 多连接续传（P2） |
| 7 | 系统级病毒扫描（`IAttachmentExecute`） | v1 不做，P2 评估 | v1 用类型白名单 + 哈希 |

**已落地的默认值**（本版按"推荐"列实现）：1 页面下载全拒；2 自签证书直接拒绝（`EIO`/tls）；
3 上限按表；4 App 运行中发 `cache.clear` 事件、未运行面板直删；5 不写 MOTW、完成通知未做；
6 断点续传见 §19.2（单连接），多连接见 §19.4；7 不做系统扫描。

---

## 16. 分期（单人估算）

> **状态**：S0 的关键点已用 `wry`/`ureq` 实读 + 单测覆盖（拒绝 handler、流式 1GB、磁盘余量、硬链接）；
> P1–P3 代码已落地（`src/net.rs` / `main.rs` / `db.rs` / `panel.rs` / `manifest.rs` / `media.rs`）；
> 类型审批 / 续传 / 多连接 / 进度快照为 §19 的扩展并已实现。
> `xshell-test/tools/serve-dl.py` + 验收控制台「网络与下载」域已提供手工验收入口；README 已同步。

| 阶段 | 内容 | 验收 | 工时 |
|---|---|---|---|
| **S0 spike** | ① wry 拒绝 handler 真的能挡住 `a[download]` / blob；② `ureq` 流式 1GB 写 `.part` + 空闲超时 + 手动重定向；③ `GetDiskFreeSpaceExW`；④ `hard_link` 原子占位 | 4 条都通，否则先改方案 | 0.5–1 天 |
| **P1 核心** | `net.policy` + `net.download` + 五段检查 + `downloads` 表 + 审计 + 单测 | §14 安全项全绿 | 3–4 天 |
| **P2 出网面** | `net.fetch` + `net.hosts.request` + 面板三块 + manifest hosts + `apply_update` 扩围 | 私有源能搜能下；hosts 变更必再审批 | 2–3 天 |
| **P3 收口** | mime 表扩容 + `xshell-test` 验收控制台 / 测试服务 + `verification.md` + README | 回归全绿，可发 0.3.0 | 1–2 天 |

---

## 17. 引用

| 主题 | 位置 |
|---|---|
| wry 默认放行下载 | `wry-0.57.4/src/lib.rs:868`、`:1361`；`src/webview2/mod.rs:907`、`:972-978` |
| ureq 默认读环境代理 | `ureq-3.5.2/src/config.rs:1073` |
| 现有 32MB 上限 | `src/capability.rs:17`、`:238` |
| 路径拒绝集 | `src/util.rs:64` |
| 审计参数白名单 | `src/core.rs:641` |
| 更新审批只看新增权限 | `src/main.rs:1740-1757` |
| 媒体 mime 表 | `src/media.rs`（`mime_for`） |
| 能力注册表 | `src/model.rs`（`CAPS` / `REQUESTABLE_PERMS`） |
| 桥协议 | `docs/xshell-v0.2-能力契约.md` §1 / §5 |

---

## 18. 实现落地说明（偏差登记）

> 只记录与上文契约的差异；未列出的条目按上文实现。

| 契约条目 | 实现方式 / 偏差 | 原因 |
|---|---|---|
| §5.2 回执 | 不立即回包：`net.download` 先发 `download` 事件 `phase:"start"`（带 `download_id`），promise 在结束时 resolve；`net.fetch` 同样 pending 后回包 | bridge 的 promise 只能 resolve 一次（`fs.dir.pick` 同款） |
| §5.2 `dir` 字段 | 完成回包里的 `dir` 是原 `grant_id`（不是路径） | 与文档一致，但实现里从 `downloads` 行取 |
| §5.4 `net.fetch` 响应 | 3xx 之外（含 4xx/5xx）都返回 `status` + body，由 App 判断 | 搜索/解析常需读 4xx 的错误 JSON |
| §6.4 扩展名 | **总是**改成嗅探扩展名（不再保留未知扩展名） | `media.open` 的 mime 由扩展名决定，保留 `.bin` 会播不了 |
| §6.5 磁盘余量 | 用 `GetDiskFreeSpaceExW`（`windows-sys` 加 `Win32_Storage_FileSystem`） | 无新增三方依赖 |
| §6.6 原子改名 | `overwrite=never` → `hard_link` 占位；不支持硬链接时退"先查后 rename" | NTFS 同卷可原子占位 |
| §5.2 `maxBytes` | 先按 4GB 粗筛 `Content-Length`，嗅探出 kind 后再夹到类型上限 | 嗅探前不知道 kind |
| §4.4 并发 | 超出 2/App 或 8 全局直接 `EBUSY`，不做排队 | v1 简化；App 自己串行化 |
| §7 `downloads.tmp_rel` | 启动清理按 `tmp_rel` 删 `.part`，并把 `running` 改成 `interrupted` | 崩溃恢复 |
| §9 `dl.cancel` | 取消原因统一记 `app`（worker 只能看到 `ECANCELED`；窗口/权限取消走同一路径） | 简化 v1 审计 |
| §4.3 主机批准 | 同时只允许 1 个待批准；批准表 `(app_id, host, port, scheme)`，上限 10 | 按契约 |
| §10 面板命令 | 实际：`apps.perms`（含 `net_hosts` / `downloads` / `cache_bytes`）、`apps.net_revoke`、`apps.downloads`、`apps.cache_usage`、`apps.cache_clear`、`dl.reveal`、`dl.delete` | §10 意图不变，名字以此为准 |
| §11 再审批判据 | `apply_update` 改为"新增权限 **或 hosts 新增/变更**" 触发 | 否则静默更新可扩出网范围 |
| 页面下载拦截 | 主窗 + 浮层都装 `with_download_started_handler` 返回 `false`，审计 `page.download.denied` | §1.1 的前提 |
| `net.proxy` | 从 `REQUESTABLE_PERMS` 移除；旧 manifest 声明会进 `unknown_perms` | 从未有 cap 消费 |
| 未做 | 完成通知、MOTW、系统扫描、`net.stream`、下载器 UI；多连接续传 | §15 / §16 的边界 + §19 |

---

## 19. v0.3 扩展：类型审批 / 续传 / 多连接 / 进度（已实现）

> 本节是 §4–§14 的增量契约；冲突处以本节为准。

### 19.1 下载类型：任意非可执行文件 + 类型审批

**基线类型**（默认允许，无需申请）：

| kind | 上限 | 扩展名归一 |
|---|---|---|
| `audio` | 2GB | 按魔数 |
| `video` | 20GB | 按魔数 |
| `image` | 200MB | 按魔数 |
| `pdf` | 1GB | 按魔数 |
| `text` | 200MB | 无扩展名时补 `.txt` |

**需审批类型**（`net.types.request`）：

| kind | 含义 | 上限 |
|---|---|---|
| `archive` | zip / rar / 7z / tar / gz / bz2 / xz | 10GB |
| `other` | 其它非可执行二进制（未知格式、数据库、文档容器等） | 10GB |
| `*` | 任意非可执行文件（含以上两类） | 按实际类型 |

**永远拒绝**（即使已批准 `*`）：PE（`MZ`）、ELF、Mach-O、脚本（`#!`）、LNK、REG、HTA、
HTML / XHTML / SVG / XML 等活动内容，以及危险扩展名：
`exe dll sys scr com bat cmd ps1 psm1 psd1 vbs vbe js mjs jse wsf wsh hta msi msp cpl lnk reg
inf url scf jar sh bash zsh py rb pl php asp aspx jsp cgi svg iso img vhd vhdx msix appx
appxbundle docm xlsm pptm xlam dotm`。

- `net.types.request { type: "archive" | "other" | "*" }` → 原生确认框 → 写 `net_types`；
  同一 App 同时 1 个待确认；`sys.info.net_types` 回已批准列表。
- 类型门禁在**嗅探之后、创建 `.part` 之前**执行：未批准 → `EPERM`（`data.reason="type"`），
  不留临时文件。
- 面板可逐项撤销；撤销后下一次下载立即 `EPERM`。

### 19.2 断点续传

```text
call("net.download", { ..., resume?: boolean, threads?: number }) → (pending)
```

- `pause` 保留 `.part`；`cancel` 删除 `.part`。
- 续传时壳按 `(app_id, grant_id, rel)` 找最近一条 `paused/interrupted` 且 `.part` 仍在的记录，
  取文件实际长度作为起点，发 `Range: bytes=<N>-`：
  - `206` + `Content-Range` 起点/总大小校验通过 → 追加写，哈希先重算既有前缀；
  - 总大小与上次记录不同 → `EBADHASH`（`data.restart=true`），要求重新下载；
  - 服务器忽略 `Range` 回 `200` → `EIO`（`data.restart=true`），不拼坏文件。
- 续传只走**单连接**（`threads` 被忽略为 1）；多连接续传留 P2。
- 启动时 `running → interrupted`，**保留** `.part`；超过 7 天的 `.part` 自动清理并标记不可续传。
- 面板显示「已暂停（可续传）/ 已中断（可续传）」与已下载/总大小。

### 19.3 暂停 / 进度接口

```text
call("net.download.pause", { download_id })  → { ok: true, paused: boolean }
call("net.download.status", { download_id }) → {
  download_id, state: "running"|"paused"|"done"|"failed"|"cancelled"|"interrupted",
  received, total, speed_bps, resumable, rel, host, kind, mime, error, resume_from, created_at
}
call("net.download.list", {}) → { downloads: [{ download_id, state, rel, received, total,
                                                 speed_bps, resumable }] }
```

进度事件（`__XSHELL_EV__("download")`）：

```js
{ id, phase: "start" | "progress" | "pause" | "done" | "error" | "cancel",
  received, total, speed_bps, error? }
```

`start` 事件带 `download_id`；`speed_bps` 是本次下载的平均速度（字节/秒）。
promise 在 `done` 时 resolve；`pause` / `cancel` / `error` 时 reject
（`pause` 的 `data` 里带 `{paused:true, resume_from}`）。

### 19.4 大文件多连接下载

- `threads` 默认 4，范围 1–8；仅对**全新文件**、服务器支持 Range、且 `total ≥ 64MB` 生效。
- 先发 `Range: bytes=0-511` 探测：`206` 且总大小足够 → 按 `threads` 切片并发；
  分片最小 8MB（不足则自动减连接数）；`200` → 回退单连接。
- 每片独立 `Range` + 校验 `Content-Range`；写同一预分配文件（Windows 用
  `seek_write` 定位写，不共享文件指针）。
- 任一分片失败/超时 → 取消其它分片、删 `.part`；暂停时截断到**连续完成前缀**并记录
  `resume_from`，之后可用单连接续传。
- 进度由协调线程每 100ms 汇总；`net.download.list` 里仍算作 1 个下载任务
  （占 App 的 2 并发名额，但会开最多 8 条连接）。

### 19.5 数据模型（schema v3）

`downloads` 新增列：`resume_from INTEGER NOT NULL DEFAULT 0`、`total_size INTEGER`、
`etag TEXT`、`last_modified TEXT`。新表：

```sql
CREATE TABLE net_types (
  app_id      TEXT NOT NULL,
  kind        TEXT NOT NULL,   -- archive | other | *
  approved_at INTEGER NOT NULL,
  PRIMARY KEY (app_id, kind),
  FOREIGN KEY (app_id) REFERENCES apps(app_id) ON DELETE CASCADE
);
```

迁移：`user_version` 2 → 3（v2 旧库 `ALTER TABLE downloads` 补列；新库建表即带）。

### 19.6 新增审计事件

| event | 字段 |
|---|---|
| `dl.pause` | download_id[:8]、resume_from |
| `dl.expire` | download_id[:8]（7 天前的 `.part` 清理） |
| `net.type.approve` / `net.type.deny` / `net.type.revoke` | kind |

`dl.done` 追加 `resumed`、`threads`；`dl.start` 追加 `resume_from`、`threads`。

### 19.7 验收补充

- [ ] 下载 `.zip` 未申请 → `EPERM`(type)；申请 `archive` 后成功；`*` 批准后 `.db` 等其它文件可下。
- [ ] `.exe` / `.js` / `.svg` 即使批准 `*` 也拒绝（扩展名 + 魔数双保险）。
- [ ] 4MB 音频下到一半暂停 → `.part` 保留；`resume:true` 续传后文件 sha256 与整包一致。
- [ ] 暂停后改服务器文件总大小 → 续传 `EBADHASH` + `data.restart=true`。
- [ ] 80MB 文件 `threads:4` → 抓包看到 ≥4 条 `Range` 请求；完成后 sha256 正确。
- [ ] 暂停多连接下载 → 记录 `resume_from` 为连续前缀；续传后文件完整。
- [ ] `net.download.status` 在运行/暂停/完成三态返回正确 `state/received/total/speed_bps`。
- [ ] `net.download.list` 只列本 App 的下载。
- [ ] 端口/主机 `Content-Range` 不符 → `EIO`，不落盘。
- [ ] 7 天前的 `.part` 启动时清理（审计 `dl.expire`）。

### 19.8 已知限制

- 多连接续传未做：暂停的多连接下载恢复时走单连接（从连续前缀继续）。
- 依赖服务器正确实现 `Range/Content-Range`；HTTP/2/CDN 若忽略 Range 会回退或报 `restart`。
- 多连接不校验分片级哈希，最终只做整文件 sha256。
- 续传用总大小做变化检测；中断记录尚未保存 ETag/Last-Modified，极端情况下服务端同大小换内容无法识别。
- `net.types.request` 的 `*` 是较宽的授权；建议只给确实需要的 App。
- 磁盘保护仍是「剩余空间 ≥ 1GB + 预计剩余大小」；多连接会预分配目标文件，极端情况下
  同一磁盘的并发大文件仍可能挤爆（`ENOSPC` 中止）。