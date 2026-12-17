# XShell v0.2 能力契约（bridge 0.2）

> 读者：壳侧实现者、应用侧（音匣 XPlayer）接入者、评审者。
> 定位：**规范性文档**。§3–§12 的接口签名、错误码、配额、审计事件、验收用例是对外契约；
> 实现方式可自行决定，但不得裁剪契约里的安全约束。
> 状态：**v0.2 已实现**（待手工验收；实现偏差登记见 §18）｜初稿 draft-2 据 `src/*` 与 `wry-0.57.4` / `tao-0.37.3` 源码实测校正
> 当前实现的桥版本是 **bridge 0.8**（0.10.0，含 v0.9 的 `storage.*` / 页面凭据 API 与 0.10.0 的 `media.openUrl`、`credential.request.replace` 增量）；
> 本文保留 v0.2 基线语义，后续增量以对应版本文档为准。
> 上游需求：`D:\xiaochengxu-dev\music-player\docs\XShell-v0.2-能力扩展需求文档.md`（R1–R9 出处）
> 基线契约：`docs/xshell-v0-设计与实施计划.md` §8.4（bridge 0.1）
> 测试台已迁至独立仓 `xiaochengxu-dev/xshell-test`（线上 <https://xshell-test.xiaochengxu.dev/>）；
> 本文出现的 `test-pwa/` 是旧名，现指该仓的 `site/`（页面）与 `tools/`（本地服务）。

---

## 0. 版本与变更纪律

| 项 | 值 | 说明 |
|---|---|---|
| `bridge_version` | `"0.2"` | 桥协议轴，**与 `Cargo.toml` 的 `version` 解耦**（理由见规划文档 ADR-2） |
| `SHELL_VERSION` | `env!("CARGO_PKG_VERSION")` | 发布版本轴，不变 |
| 能力标识 | `caps[].name` + `caps[].since` | 应用**只按 `caps` 判断**，禁止比较版本号 |
| 契约冻结后 | 新增能力 → 只增不改；改语义 → 新 cap 名 + 新 `since` | 已发布的能力签名不得破坏 |

v0.1 的 9 个能力（`sys.info` / `fs.dirs` / `fs.list` / `fs.read` / `fs.write` / `fs.mkdir` /
`fs.remove` / `fs.stat` / `fs.dir.request`）在 0.2 里**签名与语义全部不变**；只允许在 `sys.info`
回包里**追加**字段（`bridge_version` / `caps`）。这是 §13 回归验收的前提。

---

## 1. 通用约定（所有能力共用）

1. **入口**：`window.__XSHELL__.call(cap, args) → Promise`。失败 `reject({code, message})`，
   判断逻辑必须基于 `code`，`message` 只用于展示。
2. **`args.dir`** 永远是目录授权的 `grant_id`，**不是路径**；`args.rel` 是相对授权根的安全相对路径。
   `normalize_rel_path`（`src/util.rs:64`）的拒绝集照旧：绝对路径、盘符、UNC、`..`、
   空段、结尾点/空格、Windows 保留设备名、ADS、控制字符。
3. **`rel` 省略** 表示授权根本身，仅 `fs.list` / `fs.stat` 允许；其余能力要求非空
   （`util::normalize_rel_path` 对 `""` 直接报错，`src/util.rs:96`）。
4. **门禁五步**（§7.3，一处不减）：token 有效 → 窗口 == token 绑定窗口 → origin == 注册 origin →
   能力 ∈ granted_perms（**每次现查**授权表）→ 路径落在 grant 作用域内。
   新能力（协议 handler、`win.*`、`ev.publish`、`hotkey.*`）**全部复用这五步**，不得另开信任通道。
5. **绝对路径只出不进**：`host_root` 等本机绝对路径**绝不**出现在任何 `window.__XSHELL__` 的回包里；
   只有壳本地页（`window.xshellHost`，受信）能看到（R8）。
6. **审计只记元数据**：不记文件内容、不记事件 `data` 正文（`core::audit_args`，`src/core.rs:554` 的白名单同步扩）。
7. **能力注册表单一真源**：`model.rs` 里新增 `pub const CAPS: &[CapDescriptor]`，
   `sys.info.caps`、`perm_for_cap`、`REQUESTABLE_PERMS` 都从它派生，避免三处漂移。

---

## 2. 能力清单总表（0.2）

| cap | 所需权限 | 阶段 | 一句话 |
|---|---|---|---|
| `sys.info`（扩字段） | 无（会话内） | P1 | 能力探测：`bridge_version` + `caps` |
| `fs.dir.pick` | `fs.dir.external` | P1 | 用户亲自选一个外部目录，得到持久 grant |
| `fs.readRange` | `fs.own` | P1 | 定点读，≤4MB/次，不整读 |
| `media.open` / `media.close` | `fs.own` | P1 | 换一个可被 `<audio>` 直接播放的 URL |
| `music` 自定义协议 | （随 `media_id`） | P1 | Range/206/HEAD 的字节通道，**不走桥** |
| `win.create` / `win.set` / `win.close` / `win.list` | `win.overlay` | P2 | 同 app 的第二个窗口（桌面歌词） |
| `ev.publish` | 基线（`window.render`） | P2 | 壳 → 该 app 全部窗口的事件广播 |
| `win.chrome` | `window.frameless` | P2+ | 主窗口 `minimize` / `toggle_maximize` / `restore` / `state`（只读，返回当前 `maximized`） / `hide_to_tray` / `close` / `start_drag` / `start_resize` / `set_size`（无边框自绘标题栏、「迷你播放器=应用窗口本身」用；非契约原文，2026-12-01 增补；`state` 与 `win.state` 2026-12-04 增补） |
| `hotkey.bind` / `hotkey.list` / `hotkey.unbind` | `hotkey.global` | P2 | 系统级快捷键 → 以 `ev` 事件投递 |

---

## 3. R1｜`fs.dir.pick`：外部目录授权

**动机**：音乐库在 `D:\Music`，不可能搬进 `<DataRoot>`。v0 的 grant 全部收敛在 Data Root 内
（v0 文档 §15-1 的开放决策点），本能力补上「外链真实目录」的挂载模型。

### 3.1 接口

```text
call("fs.dir.pick", { label?: string, mode?: "ro" | "rw" }) → {
  cancelled?: false,
  grant_id: string,        // 高熵，App 唯一凭据
  label: string,           // 人类可读，默认取目录名
  mode: "ro" | "rw",
  root_kind: "external",
  display_path: string     // 仅供 UI 显示（如 "D:\Music"），App 不得据此拼路径
} | { cancelled: true }
```

- `mode` 默认 `"ro"`（播放器只要读）。
- **壳弹 `rfd` 目录框**，在**独立线程**里弹（不能阻塞事件循环，见规划 ADR-6）；
  用户取消 → `{cancelled: true}`，不建 grant、不写库、审计 `dir.pick.cancel`。
- 幂等：同一 `(app_id, host_root)` 重复 pick 返回既有 grant（不重复弹框必须由 App 侧 UI 保证；
  壳只在已有同根 grant 时直接返回，不再弹）。
- 同一时刻每个 app 只允许 **1 个**进行中的 pick，第二次 → `EBUSY`（避免弹窗风暴）。
- 权限：`fs.dir.external`。未获批 → `EPERM`，**且不弹框**。

### 3.2 数据模型（迁移 v0_1 → v0_2）

```sql
ALTER TABLE dir_grants ADD COLUMN root_kind TEXT NOT NULL DEFAULT 'data_root'; -- 'data_root' | 'external'
ALTER TABLE dir_grants ADD COLUMN host_root TEXT;                              -- 绝对路径，仅壳内可见
```

- 迁移由 `PRAGMA user_version` 驱动（当前库是 0，没有版本机制，本次引入）。
- 迁移前把 `shell.db` 复制一份 `shell.db.bak-<old_version>`（beta 期低成本保险）。
- 已存在的行默认 `root_kind='data_root'`、`host_root=NULL`，行为完全不变。

### 3.3 安全约束

- 外部 grant 的解析：`Dir::open_ambient_dir(host_root, ambient_authority())` 拿句柄，
  之后一切操作都是**相对路径** —— 越界由 `cap-std` 在句柄层拦住，**不写**「前缀字符串比对」。
  （Data Root 内的 grant 仍保留 `is_within` 兜底，`src/capability.rs:293`。）
- `host_root` 非法/不可达（删了、换盘、改名）→ `ENOENT`，回包带 `grant_stale: true`，
  App 据此提示「重新选择目录」。
- 外部 grant 的 `rel_path` **固定为空串**（列是 `NOT NULL`，空串合法）；读取时以 `host_root`
  为根，语义来源只有 `root_kind` + `host_root`，不要再用 `rel_path` 拼路径。
- `fs.dirs` / `sys.info.dirs` 只回 `grant_id / label / mode / source / root_kind`。

### 3.4 审计

`dir.pick`（grant_id、root_kind、`host_root` 前 120 字符、mode）、`dir.revoke`（grant_id）。
`host_root` 全量不入审计（可能有用户名等隐私片段）。

### 3.5 验收

- [ ] 未获批 `fs.dir.external` 调 `fs.dir.pick` → `EPERM`，不弹框，审计 `bridge.deny`。
- [ ] 获批后 pick `D:\Music` → `fs.list` 能列子目录、`fs.readRange` 能读标签头。
- [ ] 同一目录再 pick → 返回同一 `grant_id`，不弹第二次框。
- [ ] 伪造 `grant_id` → `EPERM`；`rel: "../../shell.db"` → `EINVAL`。
- [ ] 面板撤销该 grant 后，下一次 `fs.list` 立即 `EPERM`（不重启）。
- [ ] 重启壳后 grant 仍有效（不再弹框，App 用 `grant_id` 直接读）。
- [ ] 把目录改名后 `fs.stat` → `ENOENT` + `grant_stale: true`。

---

## 4. R2｜`fs.readRange`：定点读

**动机**：扫 5000 首曲库的标签只需读每个文件头 256KB；`fs.read` 是整读 + base64 回包
（`src/capability.rs:17` 的 32MB 上限、结果走 `evaluate_script`），大文件既慢又卡页面。

### 4.1 接口

```text
call("fs.readRange", { dir, rel, offset: u64, len: u64 }) → {
  offset: u64, len: u64, size: u64,   // len = 实际读到的字节数；size = 文件大小
  encoding: "base64",
  data: string
}
```

- `len` 上限 **4MB**（`len > 4MB` → `ETOOLARGE`）；`len = 0` → `EINVAL`。
- `offset + len > size` → **截断而非报错**；`offset ≥ size` → `len: 0`、`data: ""`。
- `offset` 非整数 / 负数 / 超过 `i64` → `EINVAL`。
- 权限：`fs.own`（目录 grant 的 `mode` 不限制读）。
- 目录 → `EINVAL`；文件不存在 → `ENOENT`。

### 4.2 实现约束

- 用 `cap_std::fs::Dir::open` 拿 `File`，`Seek::seek(Start(offset))` + `take(len).read_to_end`
  （`cap-std-4.0.3` 的 `File` 实现了 `Seek`；`Read::take` 保证不会多读）。
- **不得**先 `metadata` 再 `read` 整个文件再切片（那就是现在的 `fs.read`）。

### 4.3 验收

- [ ] 40MB FLAC `offset=0,len=262144` → 返回 262144 字节，不报 `ETOOLARGE`。
- [ ] `len=8MB` → `ETOOLARGE`。
- [ ] `offset` 超出文件尾 → `len: 0`，不报错。
- [ ] 外部 grant（`root_kind=external`）上同样可用。
- [ ] 首字节 ≈ `offset`（用 `xxd`/十六进制对比一次，防 off-by-one）。

---

## 5. R3｜媒体流：`media.open` + `music` 协议 ★ 关键路径

**动机**：音频必须能被 `<audio>` 以 URL 直接播放并任意 seek。桥只传 JSON 元数据（≤64KB），
字节走自定义协议 —— 这是「二进制不走桥」原则的落地。

### 5.1 接口

```text
call("media.open", { dir, rel }) → {
  media_id: string,      // ≥32 字节随机，base64url，不可猜
  url: string,           // 完整可播放 URL（见 §5.2），不要自己拼
  mime: string,          // audio/mpeg | audio/flac | audio/mp4 | audio/ogg | audio/wav | audio/aac | audio/webm
  size: u64,
  expires_at: i64        // 毫秒时间戳
}

call("media.close", { media_id }) → { ok: true }   // 可选；TTL/关窗也会回收
```

- 权限：`fs.own`；目录 grant 必须是 `ro` 或 `rw` 均可。
- 推断不出扩展名 → `mime: "application/octet-stream"`（不拒绝），但审计里记 `mime_unknown`。
- 文件不存在 → `ENOENT`；是目录 → `EINVAL`。

### 5.2 URL 形态（重要，与 wry 实测一致）

wry 在 Windows 上把自定义协议改写成 `{http|https}://{scheme}.localhost/...`
（`wry-0.57.4/src/custom_protocol_workaround.rs:21`）。默认是 **`http`**；要得到
`https://music.localhost/...` **必须**显式 `WebViewBuilderExtWindows::with_https_scheme(true)`
（`wry-0.57.4/src/lib.rs:1902`）。

**契约要求**：`media.open` 回包里的 `url` 必须是**壳自己算好的、与页面同 scheme 的**地址。
应用（HTTPS 远程 PWA）里如果拿到 `http://` 地址，会被 Chromium 当混合内容处理 ——
所以壳侧固定 `with_https_scheme(true)`，`url` 形如：

```text
https://music.localhost/m/<media_id>
```

（协议名 `music` 只是内部标识；页面侧永远用回包里的 `url`，不要手拼。）

### 5.3 HTTP 语义（契约级，按 RFC 9110 §14 / §15.5.7 实现）

| 请求 | 期望响应 |
|---|---|
| `GET` 无 `Range` | `200` + `Content-Length: size` + 全量（大文件按块读完再回，见 §5.4） |
| `GET Range: bytes=a-b` | `206` + `Content-Range: bytes a-b/size` + `Content-Length: b-a+1` |
| `GET Range: bytes=a-` | `206`，到文件尾 |
| `GET Range: bytes=-n` | `206`，最后 n 字节 |
| `Range` 越界/不可满足 | `416` + `Content-Range: bytes */size` |
| `HEAD` | `200`，头部与 GET 一致，**无 body** |
| 多段 `bytes=0-1,5-9` | 允许降级为 `200` 全量（Chromium 媒体元素不会用多段） |
| `OPTIONS` | `204` + `Allow: GET, HEAD, OPTIONS`（给 `fetch()`/Web Audio 的预检用） |

固定头：`Accept-Ranges: bytes`、`Cache-Control: no-store`、
`Access-Control-Allow-Origin: <该 app 的 origin>`、`Access-Control-Allow-Methods: GET, HEAD, OPTIONS`、
`Access-Control-Expose-Headers: Content-Range, Content-Length, Accept-Ranges`。
（`<audio>` 本身是 no-cors 取，不需要 CORS；但 `fetch()` + `Web Audio` 解码需要，一次给全。）

### 5.4 句柄与回收

```sql
CREATE TABLE media_handles (
  media_id   TEXT PRIMARY KEY,
  app_id     TEXT NOT NULL,
  grant_id   TEXT NOT NULL,
  rel_path   TEXT NOT NULL,
  mime       TEXT NOT NULL,
  size       INTEGER NOT NULL,
  created_at INTEGER NOT NULL,
  expires_at INTEGER NOT NULL,
  FOREIGN KEY (app_id) REFERENCES apps(app_id) ON DELETE CASCADE
);
```

- 选 DB 而不是纯内存：**卸载 App 时级联清干净**（零残留目标）；表很小（每 app ≤64 行）。
- TTL 默认 **12 小时**，**每次请求续期**（滑动过期，播放中不会突然 404）。
- 单 app 有效句柄上限 **64**，超出淘汰最旧（静默，不报错）。
- 关窗 / 卸载 / 撤销该目录 grant → 该 app 全部句柄立即失效（每次请求现查）。

### 5.5 每次请求的复查链（缺一即 404）

1. `media_id` 命中句柄表；
2. 未过期（`expires_at > now`）；
3. 所属 app 与**本 webview 绑定的 app** 一致（`media_id` 按 app 隔离，A 的 id 给 B 也无用）；
4. 该 app 的 `grant_id` 仍在 `dir_grants` 里、`mode` 允许读；
5. 文件仍存在（`metadata`）。

任一失败 → **`404`**（不用 403，避免泄露「id 存在但无权」），审计 `media.deny{reason}`。

### 5.6 实现约束

- `WebViewBuilder::with_asynchronous_custom_protocol("music", handler)`（`wry-0.57.4/src/lib.rs:1140`），
  签名 `Fn(WebViewId, Request<Vec<u8>>, RequestAsyncResponder)`。
- handler 里**不读盘**：把 `(media_id, range, responder)` 投到工作线程，读完再
  `responder.respond(...)`（`RequestAsyncResponder` 是 `Send`，`lib.rs:446`）。
- 单次响应 body 上限 **64MB**（无 Range 的全量请求）；超过 → `416` 并提示用 Range。
- `music` 协议**只注册在 App 窗口**上，不注册在面板（面板不需要，少一个攻击面）。
  浮层窗口若也要播音频，重复注册即可（幂等，handler 各自绑定自己的 app_id）。

### 5.7 验收

- [ ] 50MB FLAC 用 `<audio>` 播放成功，`duration` 正确（说明 `HEAD`/首段 Range 都对）。
- [ ] 拖到 80% 位置，首字节 < 300ms。
- [ ] `Range: bytes=0-1023` 抓包看到 `206` + 正确 `Content-Range`。
- [ ] `<audio>` 播完自动下一首（连续 `media.open`）不泄漏句柄（句柄数不涨）。
- [ ] `media_id` 改一个字符 → `404`，审计 `media.deny`。
- [ ] 播放中在面板撤销目录 grant → 下一次 Range 请求 `404`，音频停止。
- [ ] 13 小时不访问后 fetch → `404`（应重新 `media.open`）。
- [ ] A app 的 `media_id` 拿去 B app 的窗口请求 → `404`。
- [ ] 第 65 个句柄 → 最旧的失效，其余可用。

---

## 6. R4｜多窗口与浮层：`win.create` / `win.set` / `win.close` / `win.list`

**动机**：桌面歌词必须是第二个窗口：透明、置顶、不抢焦点、点击穿透、不进任务栏/Alt+Tab。
v0 是「一 app 一窗口」，没有这个原语。

### 6.1 接口

```text
call("win.create", {
  name: string,            // app 内唯一，[a-z0-9_-]{1,32}，如 "lyric"
  path: string,            // 相对 start_url 的页面路径或 hash，如 "overlay.html#/main"
  opts?: {
    width?: u32, height?: u32,        // 逻辑像素，默认 480×160
    x?: i32, y?: i32,                 // 物理像素（本机绑定）
    transparent?: bool,               // 默认 false
    topmost?: bool,                   // 默认 false
    frameless?: bool,                 // 默认 true（浮层基本都不要边框）
    skip_taskbar?: bool,              // 默认 true
    click_through?: bool,             // 默认 false（开窗后由 App 显式切）
    focusable?: bool,                 // 默认 true；建窗时一律不抢焦点（with_focused(false)）
    resizable?: bool                  // 默认 false
  }
}) → { window_id: string, name: string, visible: true }

call("win.set", { window_id, opts }) → { ok: true }
  // 可改：topmost / click_through / focusable / visible / x+y / width+height(+anchor)
  // 尺寸：width / height 逻辑像素（120–8192 截断），只对 resizable:true 的浮层生效
  // anchor：改尺寸时哪条边不动——"east" 保持右边缘（窗口往左长），缺省保持左上角
  // 不可改：transparent / skip_taskbar / frameless（建窗时定型；tao 的 skip_taskbar 无运行时接口）
call("win.close", { window_id }) → { ok: true }
call("win.list", {}) → [{ window_id, name, visible, click_through, topmost }]
```

- `window_id` 是壳内标识：主窗口固定为 `"main"`，浮层为 `"overlay:<name>"`（app 内唯一），
  **不可跨 app 使用**；`win.list` 会同时返回主窗口与浮层。
- 新窗口由壳注入**自己的** `session_token`（同 `app_id`、绑定新 `window_id`），
  App 在浮层页里同样看到 `window.__XSHELL__`，**不需要**跨窗口传 token。
- `path` 校验：解析成 URL 后必须 **origin == 注册 origin**，且路径必须在 `start_url` 的同级前缀内
  （防止 `../admin/` 跳到同源别的应用）；禁止绝对 URL / `javascript:` / `data:`。
  支持两种写法：`"overlay.html#/x"` 与 `"#/overlay"`（后者等价于 start_url + hash）。

### 6.2 安全与配额

- 权限：`win.overlay`，未获批 → `EPERM`。
- 同 app 浮层上限 **2**，第 3 个 → `EPERM`；`name` 重复 → `EINVAL`。
- 导航守卫对浮层同样生效（`with_navigation_handler`），跳离注册 origin 即拦。
- 主窗口关闭 / App 卸载 / 权限被撤销 → 该 app 全部浮层随之关闭（并且**先于** webview 析构）。
- 浮层不能创建浮层（禁止递归；浮层里调 `win.create` → `EPERM`）。

### 6.3 Windows 样式矩阵（实测校正）

| 需求 | 落点 | 备注 |
|---|---|---|
| 透明 | tao `WindowBuilder::with_transparent(true)` + wry `with_background_color(RGBA(0,0,0,0))` | tao 用 DWM blur-behind 空区域实现（`tao-0.37.3/src/platform_impl/windows/window.rs:1219`）；wry 在 `transparent` 时自动把 WebView2 `DefaultBackgroundColor` 设为全透明（`wry-0.57.4/src/webview2/mod.rs:139`、`:507`） |
| 置顶 | `with_always_on_top(true)` / `Window::set_always_on_top` | |
| 不进任务栏 | `with_skip_taskbar(true)` | tao 用 `ITaskbarList::DeleteTab`（`window.rs:1555`），**只去任务栏按钮** |
| 不进 Alt+Tab | **额外** `SetWindowLongPtrW(GWL_EXSTYLE) |= WS_EX_TOOLWINDOW` | tao 的 skip_taskbar **不设** TOOLWINDOW —— 不补这一步 `Alt+Tab 看不到浮层` 的验收会失败 |
| 不抢焦点 | `WindowBuilder::with_focused(false)`；需要彻底不可聚焦（连点击也不给焦点）时 `set_focusable(false)` / `WS_EX_NOACTIVATE` | 默认 `focusable=true`，只是**建窗时不抢焦点**；「不抢焦点」≠「不可交互」 |
| 点击穿透 | `Window::set_ignore_cursor_events(true)`（`tao-0.37.3/src/window.rs:1331`） | 运行时可逆；tao 无 builder 选项 |
| 同一 app 的第二 webview | `.with_environment(main_webview.environment())` | wry 每个 `WebViewBuilder` 默认**新建 environment**（`webview2/mod.rs:145`）；共享首窗口 environment 才能同 UDF/同 profile。访问器：`WebViewExtWindows::environment()`（`wry-0.57.4/src/lib.rs:2370`） |

> **P2 第一件事是 spike**（S2/S3）：Win10/Win11 上「透明 + 子 WebView2 + 穿透」是否真的每像素透明；
> 若 Win10 出现黑底，退路是「不透明圆角小窗 + 置顶」（功能保住，视觉降级）。

### 6.4 位置持久化

新表（不动 `window_prefs`）：

```sql
CREATE TABLE overlay_prefs (
  app_id    TEXT NOT NULL,
  name      TEXT NOT NULL,
  x         INTEGER, y INTEGER,
  width     INTEGER NOT NULL DEFAULT 480,
  height    INTEGER NOT NULL DEFAULT 160,
  topmost   INTEGER NOT NULL DEFAULT 0,
  click_through INTEGER NOT NULL DEFAULT 0,
  visible   INTEGER NOT NULL DEFAULT 1,
  PRIMARY KEY (app_id, name),
  FOREIGN KEY (app_id) REFERENCES apps(app_id) ON DELETE CASCADE
);
```

坐标按物理像素存（本机绑定，v0 §5.4），宽高按逻辑像素存（可漫游）。

**`click_through` 列只为兼容老库保留：恒写 0、建窗时不恢复。** 穿透是运行期危险态——窗口收不到
任何鼠标与键盘，应用自己的「关闭」也点不到，只能靠壳侧逃生入口。按偏好恢复会让「锁过一次」的浮层
以后每次 `win.create` 都**天生不可点击**（2026-12-04 测试台踩过：审计里 `win.create` 带着
`click_through=true`，而应用根本没传这个字段）。重启 / 重开一律回到可点击，App 需要时再显式
`win.set`（§6.1 的默认值也是 `false`）。

### 6.5 验收

- [ ] 浮层盖在其它应用窗口之上；点击**穿透**到下层。
- [ ] 任务栏只有主窗口一个按钮；**Alt+Tab 里看不到浮层**。
- [ ] 主窗口获得焦点时浮层保持显示、不闪烁。
- [ ] 关闭主窗口 → 浮层跟着消失；面板/托盘无残留。
- [ ] 重启壳 → 浮层位置按上次恢复。
- [ ] 收回穿透（`Ctrl+Alt+L` / 托盘「收回浮层穿透」/ 面板「切换穿透」）后浮层**仍不进 Alt+Tab**
      —— 改样式会整体重写 EX 样式，`WS_EX_TOOLWINDOW` 必须补回去。
- [ ] 关掉再重开浮层 → 新窗口默认**可点击**（穿透不持久化）。
- [ ] `win.create` 指向 `https://evil.com` / `../other/` → `EPERM` + 审计。
- [ ] 第 3 个浮层 → `EPERM`；`win.list` 不跨 app 泄露。
- [ ] 退出穿透态必须有壳侧入口（面板/托盘，见 R8）。

---

## 7. R5｜事件通道：`ev.publish`

**动机**：主窗口的播放进度要同步给歌词窗口；两个 WebView2 实例没有共享 JS 上下文。

### 7.1 接口

```text
call("ev.publish", { topic: string, data?: any, target?: "all" | "others" | "main" })
  → { delivered: number }

// 壳 → 页面（注入挂钩子，应用自行赋值）
window.__XSHELL_EV__ = function (topic, data, meta) { ... }
// meta: { from: window_id, ts: i64 }
```

- `topic`：`[a-zA-Z0-9._-]{1,64}`；`data` 序列化后 ≤ **64KB**（超 → `ETOOLARGE`）。
- `target` 默认 `"all"`（含发起方自己，App 自己决定是否忽略；浮层回推状态用它）。
- 送达方式：`webview.evaluate_script("window.__XSHELL_EV__ && window.__XSHELL_EV__(<topic>,<json>,<meta>)")`。
- 限流：每 app **30 次/秒**。超出**不报错**，按 `topic` **合并为最后一次**（33ms 窗口），
  `delivered` 回真实投递窗口数。
- 权限：基线即可（`window.render` 已覆盖多窗口渲染）；没有 `win.overlay` 时只有一个窗口，
  广播退化为自发自收，不算错误。

### 7.2 安全约束

- 只投递给**同一 app** 的窗口；`topic` / `data` 不落盘（除审计记 `topic` + 字节数）。
- 注入钩子必须是 `Object.defineProperty(window,'__XSHELL_EV__', {writable:true})` 可覆盖：
  应用要能赋值自己的 handler；壳不调用 `_resolve`，**不走**请求-响应通道。

### 7.3 验收

- [ ] 主窗口 `ev.publish{topic:"play",data:{t:12.5}}` → 浮层 `__XSHELL_EV__` 被调用，< 16ms。
- [ ] 1 秒 200 次 → 不报错，实际 ≤ 30 次（合并）。
- [ ] 100KB payload → `ETOOLARGE`。
- [ ] 跨 app 不可见（B app 的窗口收不到 A 的 topic）。

---

## 8. R6｜能力探测：`sys.info` 扩字段

```json
{
  "shell_version": "0.2.0",
  "bridge_version": "0.2",
  "app_id": "…",
  "origin": "https://…",
  "granted_perms": ["window.render", "fs.own", "kv", "fs.dir.external", "win.overlay"],
  "baseline_perms": ["window.render", "fs.own", "kv"],
  "dirs": [{ "grant_id": "…", "label": "Music", "mode": "ro", "source": "external", "root_kind": "external" }],
  "caps": [
    { "name": "fs.dir.pick",  "since": "0.2" },
    { "name": "fs.readRange", "since": "0.2" },
    { "name": "media.open",   "since": "0.2" },
    { "name": "win.create",   "since": "0.2" },
    { "name": "win.set",      "since": "0.2" },
    { "name": "ev.publish",   "since": "0.2" },
    { "name": "hotkey.bind",  "since": "0.2" }
  ]
}
```

- `caps` 是**白名单**（壳当前实现的能力），不是权限；判据 `caps.some(c => c.name === X)`。
- `since` 用 `bridge_version` 语义（`"0.1"` / `"0.2"`）。
- **回归**：v0.1 应用在 v0.2 壳里，除 `sys.info` 多两个字段外行为完全不变。

---

## 9. R7｜审计与配额

新增事件（写 `<DataRoot>/audit/shell-YYYYMMDD.jsonl`，格式同现网）：

| event | 关键字段 |
|---|---|
| `dir.pick` / `dir.pick.cancel` | grant_id、root_kind、host_root[:120]、mode |
| `dir.revoke` | grant_id |
| `media.open` | media_id[:8]、mime、size |
| `media.deny` | media_id[:8]、reason(`expired`/`revoked`/`orphan`/`app_mismatch`) |
| `win.create` / `win.set` / `win.close` | window_id、name、opts(白名单字段) |
| `ev.publish` | topic、bytes（**不记 data**） |
| `hotkey.bind` / `hotkey.deny` / `hotkey.fire` | accelerator、action、reason |

配额汇总：media 句柄 ≤64/app；浮层 ≤2/app；`ev.publish` ≤30/s/app；`hotkey` 绑定 ≤8/app；
pick 并发 ≤1/app。

---

## 10. R8｜面板 UI 契约（壳本地页）

新增/扩展的 `xshellHost.call` 命令（全部走受信通道，可返回绝对路径）：

| cmd | args | 返回 |
|---|---|---|
| `apps.perms`（扩） | `{app_id}` | 原结构 + `dirs[].root_kind`、`dirs[].display_path` |
| `apps.check_dir`（新） | `{grant_id}` | `{ok, stale?, reason?}`（重新检查外部目录是否还在） |
| `apps.add_dir`（扩） | `{app_id, slug, mode}` | 仅 `shared/` 目录；外部目录只能走 `fs.dir.pick` |
| `apps.remove_dir`（不变） | `{grant_id}` | `{ok:true}`，并关闭依赖它的 media 句柄 |
| `win.list`（壳侧） | `{app_id}` | 该 app 所有窗口（含主窗口），供面板「关闭歌词窗」 |
| `win.control`（新） | `{app_id, window_id, action:"close"\|"toggle_click_through"\|"toggle_topmost"}` | `{ok:true}` |

面板必须提供（对应 R8 原文三点）：

1. **权限详情页**：`fs.dir.external` / `win.overlay` / `hotkey.global` 三项，名称 + 说明 +
   已批准状态 + 撤销（撤销后立即失效，不重启）。
2. **目录管理区**：列出该 app 全部 grant；`root_kind=external` 显示**绝对路径** +
   「重新检查」+ 「撤销」。撤销时提示「正在播放的音频会停止」。
3. **浮层控制**：面板 app 详情「浮层窗口」区一个「切换穿透 / 关闭」入口；托盘右键一个「收回浮层穿透」
   （只收不放，把所有浮层一次切回可点击）。**这是点击穿透的逃生舱**：穿透态下用户点不到浮层，
   只能从壳侧收回（第三条是 `Ctrl+Alt+L`，见 §12）。

验收：`fs.dir.pick` 授予的目录能在面板看到并撤销；撤销后播放器下一次请求立即失败并提示；
穿透态下能用面板/托盘/快捷键三种方式之一恢复。

---

## 11. R9｜本版明确不做（防范围蔓延）

- `net.proxy` / `sys.*` 继续占位；不做本地资源托管、`.xapp` 包。
- 不做音频解码 / DSP / 歌词渲染 —— 壳只搬字节。
- 不改 `WindowPref` 语义（浮层配置在 `overlay_prefs`）。
- 不做 `manifest.x_shell.dir_requests` 的解析（v0.2 需求文档 §5 提到，
  但当前 `manifest.rs` 没有该字段；播放器走 `fs.dir.pick`，**不阻塞 M1**。留 v0.3 再定）。

---

## 12. R10｜全局快捷键（新增，v0.2-draft2 加入）

**动机**：播放器最小化/在后台时，`Space` / `Ctrl+←/→` 只在页面有焦点时有效。
桌面歌词场景下用户往往在别的应用里工作，需要**系统级**快捷键（播放/暂停、上一首/下一首、
音量、锁定穿透）。v0.2 需求文档未覆盖，本版补上。

详细设计见 `docs/xshell-快捷键设计.md`，这里只冻结接口：

```text
call("hotkey.bind", { accelerator: string, action: string, title?: string })
  → { binding_id: string, registered: true }

call("hotkey.list", {}) → [{ binding_id, accelerator, action, title, registered, error? }]
call("hotkey.unbind", { binding_id }) → { ok: true }
```

- 权限：`hotkey.global`。未获批 → `EPERM`。
- `accelerator`：`[Ctrl+][Alt+][Shift+]Key`，**至少一个修饰键**；禁止纯 `Win+*`、禁止裸键、
  禁止系统保留组合（`Alt+Tab` / `Alt+F4` / `Ctrl+Alt+Del` / `Ctrl+Shift+Esc` / `Ctrl+Esc` /
  `Ctrl+Space`（输入法）/ `Ctrl+Shift`）→ `EINVAL`。
- 被系统或其它程序占用（`RegisterHotKey` 返回 `ERROR_HOTKEY_ALREADY_REGISTERED`）→
  **`ECONFLICT`**，回包带冲突的 `accelerator`。
- 同 app 内重复绑同一个 `accelerator`：
  - `action` 相同 → **幂等**，返回既有 `binding_id`（不重复注册）；
  - `action` 不同 → **`ECONFLICT`**（改绑请先 `hotkey.unbind`，避免静默改语义）。
- 按键触发 → 向该 app **全部窗口**投递 `ev` 事件：`topic: "hotkey"`，
  `data: { action, accelerator, ts }`（复用 R5 通道，不新开推送路径）。
- 生命周期：App 有窗口时注册、全部窗口关闭时注销；绑定持久化，重启后按 `hotkey.list` 恢复。
  上限 **8 个/app**（超出 `ETOOLARGE`）。
- 壳自身保留一个**安全快捷键** `Ctrl+Alt+L`（不占 App 配额、不可绑走）：切换所有浮层窗口的
  点击穿透态 —— 应用卡死时用户也能自救（见快捷键文档 §6）。

验收：

- [ ] 播放中焦点在记事本，按 `Ctrl+Alt+Space` → 播放器暂停（`ev` 事件到达，音频停）。
- [ ] 绑一个已被占用的组合 → `ECONFLICT`，不崩溃、其它绑定不受影响。
- [ ] 同一个组合绑两次（同 app、同 action）→ 幂等返回同一 `binding_id`；不同 action → `ECONFLICT`。
- [ ] 关闭播放器主窗口 → 绑定注销，快捷键不再吞按键。
- [ ] 按 `Ctrl+Alt+L` → 浮层穿透态切换，面板「浮层窗口」徽标同步（审计 `win.set by=hotkey`）。
- [ ] 未获批 `hotkey.global` → `EPERM`，不注册任何系统热键。

---

## 13. manifest 增补

```json
{
  "x_shell": {
    "min_shell_version": "0.2",
    "permissions": ["fs.dir.external", "win.overlay", "hotkey.global", "notify", "clipboard"]
  }
}
```

- `REQUESTABLE_PERMS`（`src/model.rs:19`）必须同步加入三项，否则 `manifest.rs:264` 会把它们
  当「壳不认识的权限」丢进 `unknown_perms`（安装能过，但永远批不下来）。
- 老应用不改 manifest 即可继续工作（0.1 的权限名不变）。

---

## 14. 错误码总表（0.2）

| code | 新增? | 含义 / 触发 |
|---|---|---|
| `EAUTH` | | token 无效；窗口 ≠ token 绑定窗口 |
| `EPERM` | | origin 不符；能力 ∉ granted；未授权 grant；浮层配额超限；未获批 `win.overlay`/`fs.dir.external`/`hotkey.global` |
| `EROFS` | | 对 `mode=ro` 目录写 |
| `EINVAL` | | 参数非法：`rel`/`slug`/`name`/`path`/`accelerator`/`len=0` 等 |
| `ENOENT` | | 目标不存在（含外部目录被移动 → 附 `grant_stale: true`） |
| `ETOOLARGE` | | `fs.read`/`fs.write` 32MB；`fs.readRange` 4MB；`ev.publish` 64KB；`hotkey` >8 个 |
| `EUNSUPPORTED` | | 未知 cap / 命令；0.1 壳遇到 0.2 能力 |
| `EIO` | | 底层 IO / DB 异常 |
| `EBUSY` | ✅ | 同 app 已有进行中的 `fs.dir.pick` |
| `ECONFLICT` | ✅ | 快捷键被系统/其它程序占用（`ERROR_HOTKEY_ALREADY_REGISTERED`） |

`EBUSY` / `ECONFLICT` 是 0.2 新增；应用侧按 `code` 分支，未知 code 一律按「不可用」降级。

---

## 15. 兼容与回归

| 场景 | 期望 |
|---|---|
| v0.1 应用装进 v0.2 壳 | 安装、打开、`fs.*`、权限页全部照旧；`sys.info` 多两个字段不破坏解析 |
| v0.1 壳装 v0.2 应用 | `min_shell_version` 挡在安装前（若写 `"0.2"`）；写 `"0.1"` 则装得上，新能力全 `EUNSUPPORTED` |
| 已有 `shell.db` | 迁移后所有既有 grant/权限/窗口偏好不变；迁移失败回滚并保留 `.bak` |
| 撤销后实时性 | 权限、目录、media 句柄、hotkey 绑定，全部在下一次调用/请求/按键时生效 |

---

## 16. 验收清单（发布前逐条勾）

**安全（全绿才算过）**

- [ ] 任一能力缺 token / 错 origin / 错窗口 → 拒绝 + 审计
- [ ] 伪造 `grant_id`、`../`、UNC、保留设备名、ADS → 全拒
- [ ] `host_root` 不出现在任何 App 桥回包（抓一遍 `sys.info`/`fs.dirs`/`apps.perms` 的 App 侧返回）
- [ ] `media_id` 跨 app 无效；TTL 过期无效；撤销 grant 后立即无效
- [ ] 浮层 URL 不能跳出注册 origin / 不能逃出 start_url 前缀
- [ ] 浮层 ≤2、media ≤64、`ev.publish` ≤30/s、hotkey ≤8 全部生效
- [ ] `Ctrl+Alt+L` 总能收回穿透态（应用无响应时也有效）

**功能**

- [ ] 50MB FLAC 播放 + 任意 seek < 300ms
- [ ] 透明置顶穿透浮层：盖住其它窗口、点击穿透、不进任务栏/Alt+Tab、不抢焦点
- [ ] 主窗口 → 浮层事件 < 16ms
- [ ] 焦点在其它应用时全局快捷键生效；关窗后不再吞按键
- [ ] 重启后外部 grant、浮层位置、快捷键绑定都还在

**回归**

- [ ] `cargo test --all-targets` 全绿（含 `capability.rs` 现有 610 行用例）
- [ ] `xshell-test` 验收控制台的正向 + 反例流程与 `docs/verification.md` 一致
- [ ] `cargo fmt --check` / `clippy --all-targets` / release 构建 / `tools/check-exe.ps1` 全绿

---

## 17. 引用标准

| 主题 | 标准 / 文档 | 本契约用在哪 |
|---|---|---|
| 字节范围请求 | [RFC 9110 §14 Range Requests](https://www.rfc-editor.org/rfc/rfc9110.html#name-range-requests)、[§15.5.7 206](https://www.rfc-editor.org/rfc/rfc9110.html#name-206-partial-content) | R3 的 `206` / `Content-Range` / `416` 语义 |
| 应用清单扩展 | [W3C Web App Manifest](https://www.w3.org/TR/appmanifest/) | `x_shell` 命名空间（浏览器忽略、壳读取） |
| 媒体会话 | [W3C Media Session](https://www.w3.org/TR/media-session/) | 媒体键走页面 `navigator.mediaSession`，壳不接管（快捷键文档 §8） |
| 键盘可访问性 | [WCAG 2.1 SC 2.1.1 / 2.1.2](https://www.w3.org/TR/WCAG21/#keyboard-accessible) | 快捷键不能成为唯一路径；穿透浮层必须有键盘逃生舱 |
| 全局热键 | [`RegisterHotKey`](https://learn.microsoft.com/en-us/windows/win32/api/winuser/nf-winuser-registerhotkey) | R10 注册/冲突（`ERROR_HOTKEY_ALREADY_REGISTERED`） |
| 扩展窗口样式 | [Extended Window Styles](https://learn.microsoft.com/en-us/windows/win32/winmsg/extended-window-styles) | `WS_EX_TOOLWINDOW` / `WS_EX_NOACTIVATE` / `WS_EX_TRANSPARENT` |
| WebView2 宿主 | [WebView2 文档](https://learn.microsoft.com/en-us/microsoft-edge/webview2/) | 自定义 scheme、`DefaultBackgroundColor`、UserDataFolder 约束 |
| 依赖行为 | 本机 `wry-0.57.4` / `tao-0.37.3` / `cap-std-4.0.3` / `windows-sys-0.61.2` 源码 | §6.3 样式矩阵、§5.2 scheme、§12 热键能力（行号见 `docs/xshell-v0.2-实施规划.md` §1.3） |

---

## 18. 实现落地说明（偏差登记）

> 本版实现与上文契约的差异**只记录在这里**；未列出的条目按上文逐字实现。
> 代码位置：`src/{model,db,core,capability,bridge,media,overlay,hotkey,main,panel}.rs`。

| 契约条目 | 实现方式 / 偏差 | 原因 |
|---|---|---|
| §3.1 `fs.dir.pick` | **异步**：先返回 pending，用户选完/取消后用同一 `call_id` 回包；响应含 `cancelled:false/true`、`grant_id`、`label`、`mode`、`root_kind`、`display_path`。同 App 并发第二次 → `EBUSY` | 系统目录框是同步 API，不能阻塞事件循环 |
| §3.1 幂等 | 同一 `(app_id, host_root)` 重复 pick 返回既有 grant；**但每次仍需用户亲自选一次目录**（壳无法凭空知道路径） | 安全：不接受 App 传任意绝对路径 |
| §3.3 `grant_stale` | 通过错误对象的 `data` 字段返回：`reject({code:"ENOENT", message, data:{grant_stale:true}})`，`message` 里**不含**绝对路径 | 与 bridge 0.1 的 `{code,message}` 向后兼容 |
| §5.1 `media.open` | 回包额外带 `origin` 字段（供审计/调试）；URL 固定 `https://music.localhost/m/<media_id>` | 页面侧直接用它，不拼地址 |
| §5.3 全量 GET | 无 Range 且文件 > 64MB → `416` + `Content-Range: bytes */size` + `X-XShell-Hint: use Range` | 避免一次读 500MB 进内存 |
| §5.3 CORS | `Access-Control-Allow-Origin` = 该 App 的注册 origin（不是 `*`） | 收紧口径 |
| §6.1 `win.create` 回包 | `window_id` = `"overlay:<name>"`（不是随机串）；`win.list` 含 `window_id:"main"` | App 侧好记、面板好显示；app 内 name 唯一已足够防混淆 |
| §6.1 `win.set` 可改字段 | `click_through` / `topmost` / `visible` / `focusable` / `x`+`y` / `width`+`height`(+`anchor`)；**不可改** `transparent` / `skip_taskbar` / `frameless` | tao 的 `skip_taskbar` 无运行时接口；另两项建窗即定型。尺寸为逻辑像素（80–4000 截断），只对 `resizable:true` 的浮层生效；`anchor:"east"` 由壳算新 x（页面拿不到边框宽度，自己算会逐次漂移）（2026-12-01 增补：迷你播放器展开列表用） |
| §6.2 配额 | 浮层 ≤2/App；第 3 个 `EPERM` | 按契约 |
| §6.3 Alt+Tab | 除 `with_skip_taskbar` 外**补设** `WS_EX_TOOLWINDOW`（`overlay::apply_ext_style`） | tao 只做 `ITaskbarList::DeleteTab`，不设 TOOLWINDOW |
| §6.3 共享 environment | 浮层复用主窗口 `WebView::environment()` | wry 每个 builder 默认新建 environment，同 UDF 有失败面 |
| §7.1 `ev.publish` | 节流键为 `(app_id, topic)`，33ms 窗口内合并；返回 `{delivered}` 或 `{delivered:0, coalesced:true}` | 简单可预期 |
| §7.1 `target` | 支持 `all`（默认）/ `others` / `main` | 浮层回推状态用 `others` 不回声 |
| §12 `hotkey.bind` | 同 App 同 accelerator + 同 action → 幂等返回既有绑定；不同 action → `ECONFLICT`；**跨 App 相同组合也 `ECONFLICT`**（`list_all_hotkeys` 预检）；`Ctrl+Alt+L` 恒 `EINVAL` | 用户能看懂"被谁占用" |
| §12 `hotkey.list` | 返回 `{bindings:[{binding_id, accelerator, action, title, enabled, registered}]}` | 面板与 App 共用 |
| §12 生命周期 | 注册时机 = App 开窗时从 `hotkey_bindings` 重建；全部窗口关闭 / 撤销 `hotkey.global` → 注销 | 按契约 |
| §12 上限 | 8 个/App（超出 `ETOOLARGE`） | 按契约 |
| §10 面板命令 | 实际命令：`apps.perms`（含 `dirs` 绝对路径 / `hotkeys` / `windows`）、`apps.check_dir`、`win.list`、`win.control`、`apps.hotkeys`、`apps.bind_hotkey`、`apps.unbind_hotkey`、`apps.set_hotkey_enabled` | 契约 §10 的意图不变，名字以此为准 |
| §12 壳保留键 | `Ctrl+Alt+L` = 切换所有浮层穿透（`SHELL_SAFETY_ID=0x0001`，不占 App 配额） | 逃生舱 |
| **新增** `win.chrome` | 主窗口 `minimize` / `toggle_maximize` / `restore` / `state`（只读） / `hide_to_tray` / `close` / `start_drag` / `start_resize`（8 方向）/ `set_size`（`width`+`height` 逻辑像素，可选 `anchor:"east"` 保右边缘；改完夹进当前显示器并写回 `window_prefs`）；`toggle_maximize` 与 `state` 的返回里带 `maximized`；**系统改最大化**（Win+↑ / 拖到屏幕边缘 / 双击原生标题栏）时壳推 `win.state` 事件 `{maximized: bool}`，页面据此画「最大化 / 还原」；权限 `window.frameless`；只接受 `window_key="main"` | 无边框窗口的自绘标题栏、边缘 resize、以及「迷你播放器就是应用窗口」需要按档位改整窗尺寸；JS 无法最小化/改原生窗口尺寸。主窗最小内尺寸下调到 320×240 才装得下 360×560 的迷你档位（2026-12-01 增补；`state` / `win.state` 2026-12-04 增补，实现见 `src/main.rs` 的 `Resized` 分支与 `toggle_maximize`/`state`） |
| **新增** 窗口图标 | `open_app` 读安装时缓存的 manifest 图标（PNG）→ `png` 解码 → `tao::window::Icon::from_rgba`；失败回退 exe 图标 | 之前所有 App 共用 exe 图标（README 已知限制） |
| **新增** 注入字段 | `window.__XSHELL__.chrome = { frameless, window_id, controls }`，页面据此决定是否启用自绘标题栏、控制哪个窗口 | 浮层页需要知道自己的 `window_id` 才能 `win.set` 点击穿透/位置 |
| **新增** 注入字段 | `window.__XSHELL__.config = <AppData>/config.json` 的 JSON（或 `null`），在文档开始时注入；不注入 `secrets.json` | App 配置标准需要同步读初值；凭据不进页面注入 |
| §4 R2 `fs.readRange` | `offset` 缺省按 0；`len` 必填且 >0；`offset>=size` 返回 `len:0` | 与契约一致 |
| 迁移 | `PRAGMA user_version` 0→1；迁移前备份 `shell.db.bak-v0`；失败回滚 | 按契约 |
| 审计 | 新增事件全部落地：`dir.pick`/`dir.pick.cancel`/`dir.revoke`/`media.open`(经 bridge.call)/`media.deny`/`win.create`/`win.set`/`win.close`/`ev.publish`(经 bridge.call)/`hotkey.bind`/`hotkey.deny`/`hotkey.fire`/`hotkey.unbind` | 按契约 |
| 未做 | `manifest.x_shell.dir_requests` 解析；`net.proxy`；`sys.*`；媒体键接管（走页面 MediaSession） | 契约 §11 明确不做 |

### 18.1 文件落点（实现后）

| 文件 | 内容 |
|---|---|
| `src/model.rs` | `BRIDGE_VERSION`、`CAPS` 注册表、`perm_for_cap`/`cap_known`、`DirGrant` 三构造器 + 两字段、`OverlayPref`、`MediaHandle`、`HotkeyBinding`、`DirGrantView` |
| `src/db.rs` | `SCHEMA_VERSION=1`、备份 + 事务迁移、`media_handles`/`overlay_prefs`/`hotkey_bindings` CRUD、`find_external_grant` |
| `src/core.rs` | `check_perm`/`audit_bridge`、`add_external_grant`、`dir_views`、撤销级联（external → media；overlay/hotkey 由 main 收） |
| `src/capability.rs` | `fs.readRange`（Seek+take，4MB）、`resolve` 外部分支、`CapError.data`、`sys.info.caps` |
| `src/bridge.rs` | `__XSHELL_EV__` 可写占位、`event_js`、错误 `data` 透传 |
| `src/media.rs`（新） | `open`/`close`/`serve`、Range 解析（单测）、TTL/配额、CORS/OPTIONS、每次请求复查 |
| `src/overlay.rs`（新） | 浮层建窗 + 样式矩阵（含 `WS_EX_TOOLWINDOW`）、`overlay_url` 同源同目录校验、位置持久化辅助 |
| `src/hotkey.rs`（新） | accelerator 解析/归一化/拒绝集（单测）、`RegisterHotKey`+`MOD_NOREPEAT`、`WM_HOTKEY` 钩子、注册表与冲突检测 |
| `src/main.rs` | `UserEvent`（`AppIpc{app_id,window_key}` / `DirPicked` / `Hotkey`）、`AppHost` 式多窗口（`overlays`）、能力分发、媒体协议接线、面板命令 |
| `src/panel.rs` | 外部目录（绝对路径/重新检查/撤销）、浮层控制、快捷键管理、能力区 |
| `xshell-test` 验收控制台（「文件 / 媒体 / 窗口与事件」域）+ `site/v02-overlay.html` | R1–R10 手工验收 |
