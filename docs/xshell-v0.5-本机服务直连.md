# XShell v0.5 本机服务直连（bridge 0.5）

> 状态：进行中（2026-12-03）｜代码：`src/svcproxy.rs`（新增）＋ `src/service.rs` / `src/main.rs` / `src/manifest.rs` / `src/model.rs`
> 上位方案：`docs/xshell-v0.4-应用扩展能力.md`（本版是它的传输层补完 + 声明式安装）｜验收：`docs/verification.md` §16

---

## 0. 版本与变更纪律

| 项 | 本版 |
|---|---|
| bridge | **0.5**（`model::BRIDGE_VERSION`） |
| DB schema | **4**（不新增表：声明从已存的 `apps.manifest_snapshot` 解析） |
| 新权限 | 无（沿用 `svc.local`） |
| 能力 | 新增 `svc.list`；`svc.install` / `svc.start` 改为**声明式** |
| 兼容性 | **不兼容 0.4**：页面传 `exe` / `args` / `health` 一律 `EINVAL`；应用必须把服务写进 manifest |

纪律（沿用 v0.2 §0）：能力只增不改；`svc.install` 的入参形态变更是破坏性变更，所以 bridge 升 0.5。
不做兼容层：旧应用会得到明确错误（「bridge 0.5 起由 manifest 声明服务」），页面据此提示升级。

---

## 1. 要解决的问题（G4）

| 现状（v0.4） | 后果 |
|---|---|
| `svc.localhost` 只在 `net.fetch` 里改写到 loopback | `fetch` / XHR / `<video>` / `<img>` / `<iframe>` 这类「浏览器自己发请求」的用法全部到不了服务 |
| `svc.localhost` 不是页面可直连的 origin | 后端无法处理 JSON API 之外的：8 MiB 分片 `PUT`、视频 `Range`、ZIP 流、签名直链 |

本版把 `https://svc.localhost/<id>/…` 变成**普通 https origin**：除了壳的转发，页面感知不到任何特殊之处。

---

## 2. 传输语义

- **拦截**：WebView2 `WebResourceRequested`，filter `https://svc.localhost/*`，handler 绑定窗口的 `app_id`
  （与 `media.rs` 的 per-window 注入同构）。不新增协议名、不注册 wry custom protocol
  （wry 的回包是 `Vec<u8>`，大文件会进内存）。
- **请求**：method / headers / body / query 原样透传（`Host` 改写为上游 loopback；`Authorization`、`Cookie`、
  `Range`、`Content-Type` 全部保留）。请求体上限 **8 MiB**，超出 → `413 ELIMIT`（分片契约就是 8 MiB）。
- **响应**：状态码、状态文本、headers 原样；**body 流式**（上游读多少写多少，不落内存、不落盘）；
  客户端断开 → 立即断开上游。`Content-Length` / `Content-Range` 有就透传，没有就按 chunked 结束。
- **不注入** CORS、不注入 cookie、不跟随 3xx：跨源与否由服务端自己决定，壳只做忠实转发。
  （v0.7 的唯一例外：声明 `auth:"shell"` 的服务会注入 `X-Shell-Session` 一条，见
  [xshell-v0.7-插件会话.md](xshell-v0.7-插件会话.md)）
- **超时**：连接 5 s、响应头 15 s、空闲 300 s；上传/下载不设总时长。
- **错误**：服务未启动 → `404 {"error":{"code":"ENOENT","message":"扩展未启动：请先 svc.start"}}`；
  非本 App 的 id → 同样 404（不暴露存在性）；上游拒绝/端口不通 → `502 EIO`。
- **地址**：上游由壳 `bind 127.0.0.1:0` 分配；端口不出现在页面、配置、日志、截图、审计里。

---

## 3. manifest 声明（`x_shell.svc`）

```jsonc
"x_shell": {
  "permissions": ["net.download", "fs.dir.request", "svc.local"],
  "svc": [
    {
      "id": "xdrive",
      "name": "XDrive Server",
      "artifact": {
        "url": "/plugin/xdrive-server-0.2.0.exe",   // 与 manifest 同 origin
        "sha256": "<64 位 hex>",
        "size": 9879552                              // 可选；声明了就校验
      },
      "args": ["-addr", "127.0.0.1:{port}", "-data", "{appdata}/xdrive",
               "-app-origin", "{origin}"],
      "health": "/api/healthz",
      "startOnOpen": true
    }
  ]
}
```

校验规则（任一不满足 → 安装失败，`EINVAL`）：

- `id` 匹配 `^[a-z][a-z0-9_-]{1,31}$`，同一 App 内唯一；
- `artifact.url` 必须与 manifest **同 origin**（相对路径或同源绝对 URL）。loopback origin 允许 `http`，其余必须 `https`；
- `sha256` 必填 64 位 hex；`size` 若声明则必须与实际一致；`format` 目前只有 `exe`（解压包等真正需要时再加）；
- `args` 非空、至少一个元素包含 `{port}`；占位符只有 `{port}`、`{appdata}`、`{origin}`
  （`{origin}` = 应用自己的 origin，避免在 manifest 里硬编码域名）；
- `health` 以 `/` 开头；`startOnOpen` 缺省 `true`；关窗必停（沿用 Job 对象，不可配）；
- `auth`（可选，v0.7 起）：缺省 `"none"`；`"shell"` = 壳给子进程 `XSHELL_SVC_PUBKEY` 并在转发时注入
  `X-Shell-Session`（应用即可免去访问密码）；其它值 → 安装失败 `EINVAL`。细节见 v0.7 文档。

---

## 4. 能力

| 能力 | 入参 | 返回（异步回包） | 语义 |
|---|---|---|---|
| `svc.list` | `{}` | `{ services: [{ id, name, installed, running, sha256 }] }` | 只列本 App 声明的服务 |
| `svc.install` | `{ id }` | `{ id, installed: true, sha256 }` 或 `{ cancelled: true }` | 见 §4.1 |
| `svc.start` | `{ id }` | `{ running: true, baseUrl: "https://svc.localhost/<id>" }` | 校验 approval → 起进程 → 健康检查（15 s / 250 ms） |
| `svc.stop` | `{ id }` | `{ running: false, stopped: bool }` | 停进程（含已崩溃回收） |
| `svc.status` | `{ id }` | `{ installed, running }` | **不返回端口** |
| `svc.forget` | `{ id }` | `{ forgotten: true }` | 停进程 + 删 approval（不删程序文件） |

### 4.1 `svc.install` 流程（声明式）

1. 从 `manifest_snapshot` 读本次声明；`id` 不在声明里 → `ENOENT`。
2. 已有 approval 且 spec hash 一致 → 直接 `installed: true`（幂等，不重复下载）。
3. 下载 `artifact.url`（流式、上限 64 MiB、只允许同 origin）→ 校验 `sha256` / `size`。
4. 落盘到 `<app_dir>/svc/<id>/<文件名>`（0700；随 App 卸载级联删除）。
5. **原生确认框**展示：服务名、artifact URL、sha256、**启动参数**——原样带 `{port}` / `{appdata}` /
   `{origin}` 占位符（`{port}` 要等 `svc.start` 才分配，安装时没有值可展开）。
6. 确认 → 写 `svc_approvals`（只存 spec hash）→ 返回；取消 → `{ cancelled: true }`，不写任何记录。
7. 同一 App 同时只允许一个进行中的 install（`EBUSY`）。

spec hash = FNV-1a(exe 相对路径 + `\x1f` + args + `\x1e` + health + `\x1f` + sha256)。
**args 或 artifact 变了必须重新确认**：应用更新换插件版本 → 自动落回第 3 步。

---

## 5. 数据与端口

| 项 | 值 |
|---|---|
| `{port}` | 壳 `bind 127.0.0.1:0` 分配（沿用 0.4） |
| `{appdata}` | `<data_root>/apps/<app_id>/data`（0700，壳创建） |
| 程序落点 | `<data_root>/apps/<app_id>/svc/<id>/<文件名>` |
| 子进程工作目录 | `<appdata>/svc/<service id>`（壳创建，**保证可写**） |
| 端口暴露面 | 仅壳内部；不回给页面、不写日志/审计/配置 |

> **工作目录必须由壳给**：壳自己开机自启（`Run` 键 + `--autostart`）时 CWD 是 `C:\Windows\System32`，
> 服务若在此建 `data/` 会直接失败退出（`mkdir data: Access is denied`）。所以 `try_start` 统一
> `current_dir(<appdata>/svc/<id>)`，服务的相对路径写入都落在该目录；**cwd 不进 spec hash**
> （它是壳派生值，用户没有可确认的语义）。

---

## 6. 安全

- 页面不能传 exe 路径、URL、参数：一切来自 manifest，而 manifest 在安装/更新时用户已批准；
- artifact 必须同 origin + sha256 匹配 + 大小上限；下载失败/校验失败 → `EIO`，不执行；
- 只接受单个 exe（不做解压，避免 zip 路径穿越）；
- approval 只存 hash、卸载级联删除；参数变化必须重新确认；
- 转发只查 `(app_id, service_id)`：其它 App 同 id 实例不可达；
- 审计：`svc.install`（artifact url、sha256、结果）、`svc.start` / `svc.stop` / `svc.forget`（id、结果）；
  **不记 args、不记端口**。

---

## 7. 应用侧怎么用（以网盘为例）

1. 页面在壳内且 `host.has("svc.list")`（bridge ≥ 0.5）→ 读 `svc.list`；
2. 未安装 → `svc.install { id: "xdrive" }`（用户选确认）；已装未启动 → `svc.start`；
3. 拿到 `baseUrl` → API 基址 = `https://svc.localhost/xdrive/api`；跨站用 Bearer token，媒体用短签名 URL；
4. 浏览器里（无 `window.XSHELL`）→ 明示「需要在 XShell 中使用」，不假装有后端；
5. 旧壳（无 `svc.list`）→ 提示升级，不降级到手工路径。

---

## 8. 本版明确未做

- WebSocket / SSE 透传（需要时按同一 handler 补）；
- 按需启动 / 空闲自动停；
- 跨 App 共享服务；
- 插件自动更新（manifest 变了会要求重新安装/确认，这是有意的）；
- 多个 artifact（只支持单文件 exe）。

---

## 9. 错误码

沿用 0.4 表，新增两条：

| 码 | 场景 |
|---|---|
| `ELIMIT` | 请求体超过 8 MiB；artifact 超过 64 MiB |
| `ENOENT` | `svc.localhost` 转发时服务未启动（404，与「无此接口」同文案） |

---

## 10. 兼容与回归

| 组合 | 行为 |
|---|---|
| 新壳 + 0.4 应用（manifest 无 `svc`） | 一切照旧；页面调 `svc.install` → `EINVAL`；`svc.list` → 空列表 |
| 新壳 + 0.5 应用 | 完整能力 |
| 旧壳 + 0.5 应用 | 页面检测不到 `svc.list` → 提示「请升级 XShell」，不做降级 |

回归门禁：`cargo fmt --check`、`cargo clippy --locked --all-targets`、`cargo test --locked --all-targets`、
`tools/check-exe.ps1`；新增单测覆盖 `svcproxy`（方法/头/Range/body 上限/上游断开）与 manifest `svc` 校验。
