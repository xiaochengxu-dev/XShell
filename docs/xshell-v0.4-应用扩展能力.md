# XShell v0.4 应用扩展能力（bridge 0.4）

> **v0.5 起已改**：安装改为 manifest 声明式（`x_shell.svc`），页面不再传 exe/args/health，
> `svc.localhost` 也可被页面直连。新契约见 [xshell-v0.5-本机服务直连.md](xshell-v0.5-本机服务直连.md)；
> 本文保留 v0.4 的历史语义，便于对照旧记录。

> 状态：已实现（2026-12-02）｜代码：`src/service.rs`、`src/main.rs`、`src/db.rs`、`src/model.rs`
> 上位方案：`docs/本地引擎托管与端口治理方案.md` ｜ 验收：`docs/verification.md` §13
> 写作口径对齐：`docs/xshell-v0.2-能力契约.md`、`docs/xshell-v0.3-网络出口与文件下载能力设计.md`

---

## 0. 版本与变更纪律

| 项 | 本版 |
|---|---|
| bridge | **0.4**（新增 `svc.*`，见 `src/model.rs::BRIDGE_VERSION`） |
| DB schema | **4**（新增 `svc_approvals`，`PRAGMA user_version=4`） |
| 新权限 | `svc.local`（可申请，必须在 manifest 声明，用户批准） |
| 新能力 | `svc.install` / `svc.start` / `svc.stop` / `svc.status` / `svc.forget` |

纪律（沿用 v0.2 §0）：能力只增不改；删除/改语义必须升 bridge；手册与实现同 PR。

---

## 1. 定位：扩展属于应用，壳只做开关 + 转发

**不是壳在管理引擎。** 扩展的安装、删除、配置、更新、启停都由应用自己的插件系统决定；
壳只提供两件事：

1. **开关**：用户确认后启动进程、停止进程、报告状态；
2. **转发**：把 `https://svc.localhost/<id>/...` 转发到该进程的 `127.0.0.1:<动态端口>`。

壳**不保存** exe 路径与启动参数，只保存「用户确认过的参数哈希」。应用每次 `svc.start` 带回来 spec，
哈希对不上就拒绝——即使页面代码被改，也不能悄悄换一个可执行文件。

**端口由 XShell 动态分配**（`bind 127.0.0.1:0`），应用/插件只写 `{port}` 占位符；
任何一方的配置（应用、插件、截图、日志）都不会出现端口。

---

## 2. 通用约定

- 所有能力经 `bridge` 调用；`svc.install` / `svc.start` 是**异步回包**（`Ok(None)` + 事件），
  页面侧拿 Promise 结果；
- 参数只接受下面列出的键，未知键忽略；
- 错误码统一见 §9；失败必须带可读 `msg`；
- 每次调用都过权限门禁（`perm_for_cap`）+ 审计（§4.4、§8）；
- 壳不信任页面送来的路径：**exe 只能来自用户在系统文件框里的选择**。

### 2.1 端口与 spec 的约束（壳定义）

- `args` 必须是非空字符串数组，且**至少一个元素包含 `{port}`**；
- 壳把 `{port}` 替换成动态端口后原样传给 exe；
- `health` 必须是 `/` 开头的同端口路径，壳启动后轮询它（200 视为就绪，最长 15s）；
- `id` 形如 `^[a-z][a-z0-9_-]{1,31}$`；
- spec 的规范化哈希 = FNV-1a(exe + `\x1f` + args + `\x1e` + health)；只用于比对「参数有没有变」。

### 2.2 一个 App 多个扩展（service id）

- 壳按 **(app_id, service_id)** 记录与监管，同一 App 可以同时运行多个扩展；
- **service_id 在同一 App 内必须唯一**；重复声明会互相覆盖（`svc.install` 按 id upsert）；
  应用侧必须拦截并提示（XPlayer 已对重复 id 显示「service.id 冲突」并禁用按钮）；
- 命名约定：`<插件id>`，一个插件要多个服务时用 `<插件id>-<名字>`（如 `myplugin-engine`）；
  当前 XPlayer 约定**一个插件一个 service**；同一插件真要跑多个服务，拆成多个插件即可（壳本身支持一个 App 多服务）；
- 不同 App 可以用同一个 service_id，互不影响（转发只查本 App 的实例）。

### 2.3 URL 里为什么只有 service id

逻辑地址是 `https://svc.localhost/<service_id>/...`，**不带 App 名，也不带 App id**：

- 调用方身份是隐式的：`net.fetch` 本来就知道 `app_id`，转发时只查该 App 的实例；
  将来的自定义协议 handler 也按窗口注入 app 上下文（与 `media.rs` 同构）；
- App 名可变、可重复、可能含空格/中文，不能作为稳定标识，**绝不能进 URL**；
- App id 虽然稳定，但放进 URL 没有安全收益（跨 App 访问本来就做不到），只会让配置变长；
- 如果将来要「跨 App 共享一个扩展」或「全局可读的调试地址」，再引入
  `svc.localhost/<app_id>/<service_id>` 并单独设计授权；当前不做。

---

## 3. 能力清单

| 能力 | 权限 | 形态 |
|---|---|---|
| `svc.install` | `svc.local` | 异步：选 exe + 确认命令行 → 记 hash |
| `svc.start` | `svc.local` | 异步：校验 hash → 起进程 → 等健康 → 返回逻辑地址 |
| `svc.stop` | `svc.local` | 同步 |
| `svc.status` | `svc.local` | 同步（**不返回端口**） |
| `svc.forget` | `svc.local` | 同步：停进程 + 删确认记录 |

---

## 4. `svc.install`

### 4.1 接口

```text
输入: {
  id: string,          // 扩展 id（稳定）
  args: string[],      // 启动参数模板，必须含 {port}
  health?: string      // 健康检查路径，默认 "/"
}
返回（异步）: { cancelled: false, id, exe, installed: true }
        或: { cancelled: true }
```

流程：系统文件框选 exe → 原生确认框展示完整命令行（exe + args）→ 确认后写 `svc_approvals`。
取消/窗口已关闭都返回 `cancelled: true`，不写任何记录。

### 4.2 数据模型（迁移 v3 → v4）

```sql
CREATE TABLE svc_approvals (
    app_id      TEXT NOT NULL,
    service_id  TEXT NOT NULL,
    spec_hash   TEXT NOT NULL,
    approved_at INTEGER NOT NULL,
    PRIMARY KEY (app_id, service_id),
    FOREIGN KEY (app_id) REFERENCES apps(app_id) ON DELETE CASCADE
);
```

只存 hash；卸载应用时级联删除。

### 4.3 安全

- 页面不能传 exe 路径；
- 确认框展示的是**将要执行的完整命令行**，不是摘要；
- 参数一变（应用更新、插件改 args）→ hash 不同 → 必须重新确认；
- 同一 App 同时只允许一个进行中的 install（`EBUSY`）。

### 4.4 审计

`svc.install` 记录 `id`、`exe`（路径）、结果；取消不记成功。壳不记 args（可能含路径/参数）。

### 4.5 验收

- [ ] 文件框取消 → `cancelled: true`，`svc_approvals` 无记录；
- [ ] 确认后 `svc.status.installed === true`；
- [ ] 换一个 exe 再 install → 旧记录被覆盖，旧进程已停。

---

## 5. `svc.start`

```text
输入: { id, exe, args, health? }
返回（异步）: { running: true, baseUrl: "https://svc.localhost/<id>" }
```

- 校验 exe 存在、hash 与确认记录一致（否则 `EPERM`）；
- 动态端口 → spawn（`CREATE_NO_WINDOW`）→ 放进 Job 对象（`KILL_ON_JOB_CLOSE`）；
- 健康轮询：每 250ms 一次，子进程提前退出（端口冲突/参数错）立即失败并**换端口重试，最多 3 次**；
- 同一 (app, id) 重复 start 先停旧实例。

---

## 6. `svc.stop` / `svc.status` / `svc.forget`

| 能力 | 返回 |
|---|---|
| `svc.stop { id }` | `{ running: false, stopped: bool }`（同时回收已退出的子进程） |
| `svc.status { id }` | `{ installed: bool, running: bool }`（**端口不返回**） |
| `svc.forget { id }` | `{ forgotten: true }`：停进程 + 删 hash |

`status` 会先 `try_wait`：进程已崩溃/被外部杀掉时清掉运行态，不会假装 running。

---

## 7. 转发：`svc.localhost`

`net.fetch` 的目标是 `https://svc.localhost/<id>/<rest>` 时：

1. 校验该 App 拥有 `svc.local`；
2. 查该 (App, id) 的运行端口；未启动 → `ENOENT`「扩展未启动：请先调用 svc.start」；
3. URL 改写成 `http://127.0.0.1:<port>/<rest>`；
4. 自动登记该 loopback 主机（系统授予，不弹框；替换旧的 loopback 行）；
5. 之后走现有 `NetPolicy`（禁内网/SSRF 规则对已批准 loopback 不生效，但审计照记）；
6. 审计记**逻辑主机** `svc.localhost` + 路径前 40 字符，不记端口。

**未做（v1 明确）**：`svc` 自定义协议反代（给 `<audio>` 直读扩展流用）。当前音频走解析出的 CDN
直链，不经过扩展；需要时按 `media.rs` 同构补，届时加 `svc` 协议 handler。

---

## 8. manifest 增补

```jsonc
"x_shell": {
  "permissions": ["svc.local"]
}
```

- 未声明 → `svc.*` 一律 `EPERM`；
- 旧壳（bridge < 0.4）不认识该权限，记为 unknown，不阻断安装/更新。

---

## 9. 错误码

| 码 | 场景 |
|---|---|
| `EINVAL` | id / args / health 不合法；args 缺 `{port}` |
| `ENOENT` | exe 不存在；扩展未启动时请求 `svc.localhost` |
| `EPERM` | 缺少 `svc.local`；spec 未确认或已变化 |
| `EBUSY` | 已有进行中的 install 确认 |
| `EIO` | 启动失败、健康检查超时、DB 失败 |
| `EAUTH` | 会话/窗口已关闭（异步回包前检查） |

---

## 10. 兼容与回归

| 组合 | 行为 |
|---|---|
| 新壳 + 旧应用 | 能力存在、无人调用，零副作用 |
| 旧壳 + 新应用 | 应用检测 `host.has("svc.install")` 为假 → 隐藏「本地引擎」并回退手填/自动查找 |
| 新壳 + 新应用 + 扩展未安装 | 设置页显示「安装」；`baseUrl` 为空时插件显示「需要配置」 |
| 壳升级（bridge 0.3 → 0.4） | 仅新增能力/表，不迁移旧数据；旧库 v3 自动升 v4 |

回归门禁：`cargo test`（含 `service::tests::*` 与 `db::tests::svc_approvals_*`）。
