# XShell v0 验收清单

> 对应设计文档 §16「验证与验收」。每条都给出**可观察预期**，反例优先。
> 执行环境：Windows 10/11，WebView2 Runtime 已安装。
> 测试台已迁到独立仓 `xshell-test`，线上 <https://xshell-test.xiaochengxu.dev/>（反例 origin `xshell-test-evil.xiaochengxu.dev`）。

## 0. 准备

```powershell
cargo run                   # 起壳（首次会要求选择 Data Root）
```

在面板点「安装应用」→ 输入 `https://xshell-test.xiaochengxu.dev/` → 拉取 manifest → 批准
`fs.dir.request` 与 `notify`（可附加共享目录 `music`）→ 安装。

> 只想本地预览页面（不安装）时：`powershell -File ..\xshell-test\tools\serve.ps1`，8789 端口；
> 它只是预览，**验收以线上地址为准**（无端口、https、真实域名）。

## 1. P0：托盘与握手

| 步骤 | 预期 |
|---|---|
| 左键点托盘图标 | 面板贴任务栏内侧弹出（上 / 下 / 左 / 右任意任务栏位置都不越界、不被任务栏遮挡）；再次点击 / 失去焦点 / Esc 收起 |
| 面板页头右上角 | 「最小化 / 最大化·还原 / 关闭」三个按钮，图标与音匣标题栏一致；点最大化后按钮变「还原」，双击标题区也能切换 |
| 点最小化 / 关闭 | 面板收进托盘；**任务栏右下角的 XShell 图标仍在**；再次点托盘图标打开时回到普通（未最大化）尺寸，面板仍贴任务栏内侧 |
| 任务栏分别在 上 / 下 / 左 / 右 时重复上一步 | 面板始终完整落在工作区内，与托盘保持约 8 逻辑像素间距；窄屏 / 高 DPI 下自动收缩并出现滚动条 |
| 拖动面板左 / 上 / 右边缘（Windows 11 圆角） | 可改尺寸；贴任务栏的一侧作为锚定边保持不动；尺寸写入 `%APPDATA%\XShell\config.json` 的 `panel.width/height` |
| 拖动面板标题区 | 面板跟随移动；关闭后再次打开仍回到托盘旁 |
| 面板「更多」→ 深色 / 浅色 / 跟随系统 | 立即换色并持久化；系统切换浅深色时「跟随系统」实时响应 |
| 面板「更多」→ 面板尺寸 → 紧凑 / 标准 / 宽敞 | 面板按预设尺寸重新贴边摆放 |
| 安装完成后点应用图标 | 新窗口打开测试台，顶部横幅显示「已连接 XShell 桥 · shell 0.1.0」（版本来自 `Cargo.toml`，不再是硬编码的 `0.1`） |
| 右键托盘图标 | 原生菜单按任务栏所在边朝工作区内侧弹出（底部任务栏时整体在任务栏上方），不压住任务栏 / 托盘图标；点击菜单项生效 |
| 勾选「开机自动启动」 | `HKCU\Software\Microsoft\Windows\CurrentVersion\Run` 出现 `XShell = "<exe>" --autostart`；取消勾选后值被删除；exe 换路径后下次启动自动重写 |
| 注销 / 重启后（已勾选自启） | 不出现 Data Root 选择框，托盘直接出现；若此时已有手动启动的实例在跑，自启实例静默退出、不弹「已在运行」 |
| 把 `config.json` 的 `data_root` 改成不可用路径后由自启拉起 | 约 10 秒后进程退出且**不弹框**（命令行带 `--autostart`）；不带该开关手动启动时仍会弹出目录选择框 |
| 托盘菜单「打开数据目录」 | 资源管理器打开 Data Root |
| 重复启动 `xshell.exe` | 弹窗提示「XShell 已在运行」，不出现第二个托盘图标 |

> 托盘图标为圆角品牌橙底 `#FF7A45` + 深墨终端提示符 `>_`，不再是字母 X（避免被误读为关闭 / 错误）。

## 2. P1：安装与 manifest

| 步骤 | 预期 |
|---|---|
| 安装一个无 manifest 的页面 | 报错「该页面未声明 link rel=manifest」 |
| 安装 `https://example.com`（无 x_shell 字段） | 以基线权限安装成功，期望权限列表为空 |
| 查看面板中的图标与名称 | 与 manifest 的 name / icon 一致，**图标显示完整**（壳取的是最大那张图，不能只露中心一块） |
| 重复安装同一 URL | 转为「更新应用」流程；manifest 未变时提示「已是最新 manifest」 |
| 拉取成功后看「获取信息」按钮 | 恢复可点，且不残留「正在拉取 manifest…」（v0.5.4：成功分支曾不复位加载态） |
| 已拉到一个应用后，把 URL 改成不可解析的地址再拉取 | 出现错误横幅，**旧应用卡片与「安装」按钮一起消失**；此时没有可安装对象（v0.5.4 前会装成上一个应用） |
| 连拉两次、第二次先返回 | 只认后发起的那次；卡片、URL 框、实际提交的应用三者一致（v0.5.4 起回包带请求号） |
| 停在安装页时后台「检查更新」命中别的应用 | 不跳页、不丢已填 URL，只提示到该应用的右键菜单确认（v0.5.4 起安装页/关于页不被推送顶掉） |

## 3. P2：权限门禁（正向 + 反例）

| 用例 | 操作 | 预期 |
|---|---|---|
| 正向 | `fs.write` 写 `notes/hi.txt` 到自有目录 | 返回 `{size:n}`；磁盘上 `<DataRoot>/apps/<app_id>/data/notes/hi.txt` 出现 |
| 正向 | `fs.read` 读回 | 内容一致 |
| 反例：伪造目录 | `fs.list { dir:"not-a-grant" }` | `EPERM` |
| 反例：路径越界 | `fs.read { rel:"../../shell.db" }` | `EINVAL`，且 `shell.db` 未被改动 |
| 反例：盘符路径 | `fs.read { rel:"C:/Windows/win.ini" }` | `EINVAL` |
| 反例：未知能力 | `net.request` | `EUNSUPPORTED` |
| 反例：未授权能力 | 未批准 `fs.dir.request` 的安装里点「能力门禁」的 `fs.dir.request` 按钮 | `EPERM`，且 `shared/demo` 不被创建；已批准时按钮显示「创建成功（预期）」 |
| 反例：跨源导航 | 测试台点「跳到另一 origin」 | 导航被取消，页面停留在注册 origin；面板出现安全提示；审计记录 `nav.blocked` |
| 反例：iframe 注入 | 测试台点「iframe 内桥注入」 | 日志显示「iframe 内无桥」 |
| 反例：伪造 origin | 在普通浏览器打开 `https://xshell-test-evil.xiaochengxu.dev/evil.html`；或若壳未拦截时跨源调用 | 调用被拒（`EPERM` / `EAUTH`） |

## 4. P4：权限管理实时生效

| 步骤 | 预期 |
|---|---|
| 应用运行中，在面板权限页关闭 `notify` | 下一次 Notification 请求被拒；批准时可用 |
| 运行中关闭 `fs.dir.request` | 该 App 的申请型目录授权立即消失；再次调用 `fs.dir.request` → `EPERM` |
| 「一键全部撤销」 | 期望权限与申请目录清空，基线与自有目录保留；应用仍可读写自有目录 |
| 运行中关闭 `fs.own`（基线） | 不允许（基线不可撤销，调用返回错误） |

## 5. P5：卸载闭环（2026-12-05 起「默认保留配置与数据」）

| 步骤 | 预期 |
|---|---|
| 面板右键 →「卸载…」 | 弹出选项对话框：两个勾选框**默认不勾**（保留配置 / 保留数据），按钮「取消 / 卸载」 |
| 直接点「卸载」 | 窗口关闭、面板列表移除；`<DataRoot>/apps/<app_id>/data/` **仍在**；`webview/<app_id>/` **仍在** |
| 勾「同时删除配置信息」再卸载 | `webview/<app_id>/` 不存在 |
| 勾「同时删除应用数据」再卸载 | `apps/<app_id>/` 不存在 |
| 检查 `shell.db` | `apps` / `perm_grants` / `dir_grants` / `window_prefs` 均无该 app_id 行 |
| 检查 `<DataRoot>/audit/` | 存在 `uninstall` 事件，detail 带 `purge_data` |
| 保留后重装同一应用 | 打开后能读到 `apps/<app_id>/data/` 里的旧文件；音乐目录授权需重新点一次（授权记录属于权限） |
| 面板菜单 →「其他数据…」 | 列出注册表外的 `apps/<id>` / `webview/<id>`：数据体积、配置体积、最后改动时间 |
| 页内点「清理」/「全部清理」 | 对应目录被删除，列表与合计刷新；`shell.db` 里仍安装的应用不会出现在列表里 |
| 直接调 `data.orphans.remove` 删一个仍安装的应用 / 传 `../etc` | 返回错误（「该应用仍处于安装状态」/「目录名不合法」），目录不受影响 |

- 单测：`uninstall_keeps_app_data_by_default`、`uninstall_purge_data_removes_app_dir`、
  `reinstall_after_keep_can_read_preserved_data`、`install_rollback_keeps_preserved_data_dir`、
  `uninstall_dialog_keeps_config_and_data_by_default`（面板文案/参数防回退）。

## 6. 更新检测与再审批

| 步骤 | 预期 |
|---|---|
| 修改测试台 manifest 追加新权限（如 `clipboard`）后重启测试台 | 面板右键「检查更新 / 权限变更」→ 弹出更新审批，显示新增权限 |
| 批准后 | 注册表 declared / manifest 快照更新；新权限生效 |
| 移除 manifest 中某权限后再检查 | 自动收敛：该权限被吊销；若为 `fs.dir.request`，申请目录授权一并移除 |

## 7. 审计日志

每行一个 JSON 对象，字段：`ts` / `event` / `app_id` / `pid` / `seq` / `detail`。
关键事件：`install.commit` / `app.open` / `bridge.call` / `bridge.deny` / `bridge.reject` /
`nav.blocked` / `perm.grant` / `perm.revoke` / `dir.add` / `dir.remove` / `uninstall` /
`shell.autostart`（开关切换，含 `enabled` 实际状态与 `wanted` 期望值）。
审计**不含文件正文**，只记录 `bytes` 长度与 `dir`/`rel` 元数据。

## 8. 自动化测试

```powershell
cargo test
```

覆盖：路径逃逸（`..` / 盘符 / UNC / 保留名 / ADS / 结尾点空格 / 控制字符）、slug 规则、
origin 归一化、sha256 / base64、capability 的 EPERM / EROFS / EINVAL / ENOENT / ETOOLARGE、
安装回滚、基线权限、撤销实时生效、卸载级联、更新收敛、导航白名单、审计落盘。

面板几何另有纯函数用例（`src/layout.rs`）：四种任务栏位置、自动隐藏任务栏、窄屏 / 150% DPI
尺寸收敛、从左 / 上边缘拖拽时锚定边不动、最小尺寸与工作区边界；
托盘图标绘制也有像素级断言（`src/icon.rs`）：四角透明、品牌橙底、深墨提示符、16px 可辨认。

构建信息另有用例（`src/build_info.rs`）：`--version` 文本包含名称/版本/commit，诊断信息带版本与路径，
`SHELL_VERSION` 必须等于 `CARGO_PKG_VERSION`（版本单一真源的守门）。

开机自启在真实 `HKCU` 上做一次「写 → 读 → 覆盖写 → 删」往返（`src/autostart.rs`，只用独立值名
`XShell_selftest_autostart`，不碰用户自己的 `XShell` 项）；托盘菜单另有 HMENU 对齐用例
（`src/main.rs`）：`GetMenuItemCount` 必须等于 `menu.items()`，否则右键菜单会「点 A 触发 B」。

## 9. 应用身份：图标 / 版本信息 / 清单

先构建产物，再跑资源门禁（`cargo build --release` 之后）：

```powershell
powershell -File tools/check-exe.ps1 -Path target/release/xshell.exe -ExpectedVersion 0.1.0
```

| 步骤 | 预期 |
|---|---|
| 资源门禁 | `ICON` / `VERSION` / `MANIFEST` 全 PASS，`FileVersion` / `ProductName` / `CompanyName` 非空，`ProductVersion` = `Cargo.toml` 版本 |
| 资源管理器看 `xshell.exe` | 显示品牌 `>_` 图标（16 / 32 / 48 / 256 视图都不是通用白窗）；属性页有产品名、版本、公司、版权 MIT、备注里的 commit |
| 高 DPI（150%+）下首次启动 | 单实例提示框 / Data Root 选择框不发虚（清单声明 PerMonitorV2 在进程启动前生效） |
| 删掉 `assets/xshell.ico` 后重新构建 | 构建只警告、不失败；`check-exe.ps1` 必须 FAIL（证明门禁真的拦得住） |
| `xshell.exe --version` | 8 行：版本、commit（clean/dirty）、提交日期、构建时间、profile、target、bridge（桥协议版本）、repo；退出码 0；不起面板、不留托盘图标 |
| `xshell.exe --help` | 列出 `--autostart` / `--version` / `--help` |
| 面板「更多 → 关于 XShell」 | 进关于页：图标、版本、提交、构建时间、目标平台、Data Root / 配置 / 审计路径、自启、许可证、仓库 |
| 托盘「关于 XShell」 | 打开面板并停在关于页（与上一条同一页） |
| 关于页「复制诊断信息」 | 剪贴板里是一整块文本，含版本、commit、构建时间、路径；粘贴到记事本核对 |
| 关于页「打开仓库」 | 默认浏览器打开 `https://github.com/xiaochengxu-dev/XShell` |
| 关于页 `Esc` / 返回箭头 | 回到应用网格（不关面板、不报错） |

> `--version` 的 PowerShell 取用要注意：`xshell.exe` 是 GUI 子系统，`& exe --version` 不会等它结束
> （输出会晚一拍、`$LASTEXITCODE` 也为空）；脚本里应使用
> `Start-Process -Wait -RedirectStandardOutput <文件>` 再读文件。

## 10. 设计文档 §17.1 三项待实测的现状

| 项 | 现状 |
|---|---|
| WebView2 能否按 origin 精确清空存储分区 | **已规避**：每个 App 独立 `UserDataFolder`，卸载删除目录即彻底清空（§10.2 备选方案） |
| 远程 PWA 的 Service Worker 在 WebView2 中是否工作 | 测试台 `sw.js` 已注册成功；离线打开仍依赖站点缓存策略，未做断网回归 |
| `cap-std` 对 Junction / 符号链接的越界拦截 | 未做 Junction 实测；`..` / 盘符 / UNC / 保留名 / ADS 的字典级校验已有自动化用例 |

> 上述第 2、3 项在真实发布前仍需按设计文档 §17.1 补做实测。

## 11. v0.2 验收（R1–R10，bridge 0.2）

> 对应 `docs/xshell-v0.2-能力契约.md` §16。执行环境同上；测试台（独立仓 `xshell-test`）的
> 验收控制台把 R1–R10 拆到「文件 / 媒体 / 窗口与事件」三个能力域（`site/v02.html` 现在只是重定向，
> 歌词浮层页仍是 `site/v02-overlay.html`）；安装线上测试台时需批准
> `fs.dir.external` / `win.overlay` / `hotkey.global`。

### 11.1 准备

```powershell
cargo run                          # 起壳
```

安装 `https://xshell-test.xiaochengxu.dev/` → 审批页应出现新增三项权限（`fs.dir.external` / `win.overlay` /
`hotkey.global`）→ 全部批准 → 打开测试台 → 侧栏「窗口与事件」（R1 选目录在「文件」、R2/R3 在「媒体」）。

### 11.2 能力探测（R6）

| 步骤 | 预期 |
|---|---|
| 探针页点 `sys.info → caps` | 打开控制台即自动拉取：概览的「壳 / 桥」卡显示 `bridge=0.2`；`caps` 含 `fs.dir.pick` / `fs.readRange` / `media.open` / `win.create` / `ev.publish` / `hotkey.bind` |
| 老测试台（index.html）原有按钮 | 行为与 v0.1 完全一致（回归） |

### 11.3 媒体协议 + 定点读（R2 / R3）

| 步骤 | 预期 |
|---|---|
| 点「生成 2s WAV → media.open → 播放」 | 日志出现 `mime=audio/wav size=176444 url=https://music.localhost/m/...`；音频可播放，`duration≈2.0` |
| DevTools（F12，壳内可用）看网络 | 媒体请求带 `Range`，响应 `206` + `Content-Range`；`HEAD` 返回 `Content-Length` |
| 点「seek 到 1.0s」 | 立即跳转（本地 SSD 首字节 < 300ms） |
| `fs.readRange(0,64)` | `len=64`、头部含 `RIFF` 标识 |
| `len=5MB` | `ETOOLARGE` |
| 播完后点「关闭浮层」/切歌 | 不泄漏句柄（面板权限页仍可操作；`shell.db` 里 `media_handles` 行数受 TTL 清理） |

### 11.4 外部目录（R1）

| 步骤 | 预期 |
|---|---|
| 未批准 `fs.dir.external` 时点 `fs.dir.pick` | `EPERM`，**不弹**系统目录框 |
| 批准后点 `fs.dir.pick` | 弹出系统目录框（不在 WebView 内）；选一个音乐目录 → 日志出现 `display_path`（如 `D:\Music`）与 `grant_id` |
| 点「fs.list 已选目录」 | 列出子项 |
| 面板权限页 | 该目录显示为「外部」+ 绝对路径 + 「重新检查」「撤销」 |
| 面板撤销该目录 | 探针页再点 `fs.list` → 立即 `EPERM`（不重启） |
| 重启壳后再 `fs.list` | 仍可用（grant 持久化），不重复弹框 |
| 把目录改名后 `fs.list` | `ENOENT` 且 `message` 提示可能已移动；面板显示「目录已失效」 |

### 11.5 桌面歌词浮层（R4 / R5 / R8）

| 步骤 | 预期 |
|---|---|
| 点「win.create 歌词窗」 | 出现第二个窗口：透明背景、无边框、置顶；主窗口不被遮挡 |
| 任务栏 | 只有主窗口一个按钮 |
| Alt+Tab | **看不到**浮层（`WS_EX_TOOLWINDOW` 生效） |
| 点浮层上的按钮 | 能点击（未穿透时）；创建时不抢焦点（主窗口焦点不跳） |
| 点「ev.publish 推送一行歌词」 | 浮层文字在 16ms 级更新 |
| 点「切换浮层穿透」 | 鼠标点击穿透到下层窗口；`Ctrl+Alt+L`、托盘「收回浮层穿透」、面板「切换穿透」任一条都能收回，审计 `win.set` 的 `by` = `hotkey` / `tray` / `panel` |
| 收回穿透后 | 浮层**仍不进 Alt+Tab**（改样式会整体重写 EX 样式，`WS_EX_TOOLWINDOW` 必须还在）；面板徽标回到「可点击」 |
| 关掉浮层再点「win.create 歌词窗」 | 新窗口默认**可点击**（穿透不随 `overlay_prefs` 恢复，不会一出生就点不动） |
| 点「关闭浮层」/关主窗口 | 浮层消失，无残留 |
| 重启壳 | 浮层位置/尺寸按上次恢复（`overlay_prefs`） |
| 面板「权限与目录」页 | 显示浮层窗口，可「切换穿透」「关闭」 |

### 11.6 全局快捷键（R10）

| 步骤 | 预期 |
|---|---|
| 点「绑 Ctrl+Alt+Space → play_pause」 | 返回 `registered=true` |
| 焦点切到记事本按 `Ctrl+Alt+Space` | 探针页收到 `hotkey` 事件（切回可见文字更新）；按住 3 秒只触发 1 次（`MOD_NOREPEAT`） |
| 点「绑 Ctrl+Alt+L」 | `EINVAL`（壳保留逃生键） |
| 绑一个已被其它程序占用的组合 | `ECONFLICT`，其余绑定不受影响 |
| 面板 App 详情「全局快捷键」区 | 列出绑定，可移除；状态显示已注册/未注册 |
| 关闭应用主窗口 | 快捷键不再占用（记事本里按键无反应）；重开应用后自动恢复 |
| 撤销 `hotkey.global` | 立即注销，下一次按键不再触发 |

### 11.7 安全反例（全绿才算过）

| 步骤 | 预期 |
|---|---|
| 探针页直接 `fs.readRange` 读 `../../shell.db` | `EINVAL` |
| 用别的 app 的 `grant_id` 调 `fs.list` | `EPERM` |
| 用别的 app 的 `media_id` 请求 `https://music.localhost/m/<id>` | `404`（审计 `media.deny`） |
| `win.create` 传 `path: "https://evil.com/x"` 或 `"../admin/"` | `EPERM`/`EINVAL`，不创建窗口 |
| 连开 3 个浮层 | 第 3 个 `EPERM` |
| `ev.publish` 100KB payload | `ETOOLARGE`；1 秒 200 次 → 合并（不报错） |
| 第 9 个 `hotkey.bind` | `ETOOLARGE` |

### 11.8 工程门禁

```powershell
cargo fmt --check
cargo clippy --all-targets          # 0 warning
cargo test --all-targets            # 含迁移 / Range 解析 / 快捷键解析用例
cargo build --locked --release
./tools/check-exe.ps1 -Path target/release/xshell.exe -ExpectedVersion 0.2.0
```

| 步骤 | 预期 |
|---|---|
| 用 v0.1 的 `shell.db` 启动 | 自动迁移到 user_version=1，生成 `shell.db.bak-v<旧版本>`，原有 App/权限/窗口偏好不变 |
| 迁移后打开旧 App | 一切照旧；`sys.info.caps` 多出 v0.2 能力 |

> 迁移已用真实 v0 库副本演练过（`XSHELL_LEGACY_DB=<副本路径> cargo test migrates_real_legacy_db_snapshot`）；
> 现场仍需确认一遍：**先退出旧版 `xshell.exe`**（单实例锁 + 库文件占用），再启动新版。

## 12. v0.3：网络与下载（`net.fetch` / `net.download`）

### 12.1 准备

```powershell
python ..\xshell-test\tools\serve-dl.py 8788     # site/ + /dl/* 反例路由（只本地跑）
cargo run                                        # 壳
```

面板「安装应用」输入 `http://127.0.0.1:8788/`，批准 `net.fetch` / `net.download`（其它权限随意），
安装后打开应用 → 侧栏「网络与下载」。

> 用 8788 自己的服务安装，是为了让页面与 `/dl/*` 同源：`net.fetch` / `net.download` 无需再批准主机。
> 另开 `powershell -NoProfile -ExecutionPolicy Bypass -File ..\xshell-test\tools\serve.ps1` 可测「运行时主机批准」（网络域里请求 `127.0.0.1:8789`）。
> 线上 <https://xshell-test.xiaochengxu.dev/> 的下载域只能看：`/dl/*` 是动态响应，静态站没有，控制台会把它们标成「跳过」。

### 12.2 正向

| 步骤 | 预期 |
|---|---|
| v03 点 `sys.info` | `bridge_version=0.3`；`caps` 含 `net.fetch` / `net.download` / `net.download.cancel` / `net.download.pause` / `net.download.status` / `net.download.list` / `net.hosts.request` / `net.types.request` |
| 点 `net.fetch GET JSON` | 返回 200 + `{"ok":true,...}` |
| 点 `net.fetch POST 回显` | 返回收到的 body（证明 POST/headers 可用） |
| 下载「音频 2MB」 | 进度事件连续；完成回包含 `kind=audio`、`mime=audio/mpeg`、`size≈2MB`、`sha256`；`media.open` 后 `<audio>` 可播放 |
| 下载「302 重定向」 | 成功（逐跳校验后落到同源 `/dl/audio.mp3`） |
| 下载「无扩展名」 | 回包 `rel` 变成 `.../noext.mp3`，`media.open` 可播 |
| 下载「PDF」/「PNG」 | 成功；`media.open` 回 `application/pdf` / `image/png` |
| 面板 App 详情 → 下载区 | 出现上述记录（名称 / 大小 / host / 状态 / sha256 前 8）；「定位」打开资源管理器；「删除」删文件 + 记录 |
| 面板 → 网络主机 | 有 manifest 声明列表；运行时批准的主机可撤销，撤销后下一次请求 `EPERM` |

### 12.3 反例（全绿才算过）

| 步骤 | 预期 |
|---|---|
| 下载「HTML 伪装 mp3」 | `EBADTYPE`（reason=masked_html），磁盘无残留 |
| 下载「短包」 | `EIO`（reason=short），无目标文件、无 `.part` |
| 下载「声明 6GB」 | `ETOOLARGE`，不写盘 |
| 下载「压缩包」 | `EBADTYPE`（archive） |
| 下载「重定向到站外」 | `EPERM`（redirect），不落盘 |
| 下载「慢速」并 500ms 后取消 | `net.download.cancel` 返回 `cancelled:true`；promise 以 `ECANCELED` 拒绝；`.part` 删除 |
| 点 `a[download] 页面下载` | 用户「下载」目录**不**出现 `page-download.mp3`；审计有 `page.download.denied` |
| 未批准主机时在页面里 `net.fetch("http://192.168.1.9:8080/")` | `EPERM`（host），不发起请求 |
| 撤销 `net.download` 权限后下载 | `EPERM`；在途下载被取消 |
| 关主窗口时正在下载 | 下载取消；`.part` 删除；审计 `dl.cancel` |
| 下载中强杀壳进程后重启 | `downloads` 里旧 `running` 变 `interrupted`，磁盘无 `.part` |
| 审计 JSONL | `dl.start` / `dl.done` / `dl.deny` / `page.download.denied`；**无** query / Authorization / 文件内容；`bridge.call` 里无 `url` |

### 12.4 工程门禁

```powershell
cargo fmt --check
cargo clippy --all-targets          # 0 warning
cargo test --all-targets            # 含 net 策略 / 魔数 / 真实回环下载 / 续传 / 多连接 / 迁移
cargo build --locked --release
./tools/check-exe.ps1 -Path target/release/xshell.exe   # 需要比版本时加 -ExpectedVersion <Cargo.toml 的 version>
```

| 步骤 | 预期 |
|---|---|
| 用 v0.2 的 `shell.db` 启动 | 迁移到 user_version=3，生成 `shell.db.bak-v1`；App/权限/目录/浮层/快捷键不变 |
| 用 v0.3 早期（v2）的库启动 | 生成 `shell.db.bak-v2`，`downloads` 自动补续传列，旧下载记录保留 |
| `apps` 表 | 多出 `declared_hosts` 列（旧行默认 `[]`） |
| `net_types` 表 | 存在；`sys.info.net_types` 初始为空 |
### 12.5 大文件 / 续传 / 类型申请 / 进度（v0.3 扩展）

先重新运行 `..\xshell-test\tools\serve-dl.py`（新路由：`/dl/big`、`/dl/no-range`、`/dl/bin`、`/dl/svg` 与 Range 支持）。

| 步骤 | 预期 |
|---|---|
| v03 点「下载压缩包 ZIP」且未申请类型 | `EPERM`（`data.reason="type"`），无 `.part`、无目标 |
| 点「申请压缩包类型」→ 确认框 → 再下载 ZIP | 成功；面板「网络主机与下载类型」出现「压缩包（已批准）」，可撤销 |
| 点「申请任意非可执行类型」→ 再下载 `.bin` | 成功（`kind=other`） |
| 下载 `.exe` / `.js` / `.svg`（v03 的「危险扩展名」按钮） | `EBADTYPE`，即使已批准 `*` |
| 下载「大文件 80MB（4 连接）」 | 进度条连续；完成后 sha256 正确；抓包可见多条 `Range` 请求 |
| 下载「可暂停音频」→ 500ms 后点暂停 | `net.download.pause` 返回 `paused:true`；`.part` 保留；下载区显示「已暂停（可续传）」 |
| 点「续传上次暂停」 | 从 `.part` 末尾继续（进度不从 0 开始）；完成后 sha256 与整包一致 |
| 点「进度快照」 | `net.download.status` 返回 `state/received/total/speed_bps/resumable`；`net.download.list` 只列本 App |
| 暂停后把服务端文件改大/改小再续传 | `EBADHASH`（`data.restart=true`），`resume:false` 重下成功 |
| 服务器忽略 Range（用 `/dl/no-range`）续传 | `EIO`（`data.restart=true`），不产生半截目标文件 |
| 下载中强杀壳 → 重启 | 下载区显示「已中断（可续传）」；`resume:true` 能继续（`.part` 未删） |
| 等 7 天（或手动改 `created_at`） | 启动时清理过期 `.part`，审计 `dl.expire` |

> 多连接只在 `total ≥ 64MB` 且服务端返回 `206` 时启用；小于阈值或服务端不支持 Range 会
> 自动回退单连接，属于预期行为。

## 13. v0.4：应用扩展（`svc.*`）

### 13.1 准备

- 新壳（bridge 0.4，schema v4）；
- 测试应用 manifest 声明 `svc.local` 并批准；
- 准备一个本地可执行文件当扩展：接受 `-p <port>` 监听 loopback，`GET /health` 返回 200。

### 13.2 正向

| 步骤 | 预期 |
|---|---|
| 点「安装」→ 系统文件框选 exe → 确认框 | 确认框显示**完整命令行**；`svc.status.installed=true`；`svc_approvals` 只有 hash，无路径/参数 |
| 点「启动」 | 返回 `baseUrl=https://svc.localhost/<id>`；配置/截图里**没有端口** |
| `net.fetch("https://svc.localhost/<id>/health")` | 200；审计 `host=svc.localhost`，不记端口 |
| 点「停止」 | 进程消失；`svc.status.running=false` |
| 关闭应用窗口 | 扩展进程一起消失（Job `KILL_ON_JOB_CLOSE` 兜底） |
| 点「更新/重新选择」换 exe | 确认框再现；旧进程先停；启动用新 exe |
| 删除插件 | `svc.forget`：记录删除；再 `svc.start` 报 `EPERM`（未确认） |
| 同一 App 两个插件各带一个服务 | 两个随机端口互不影响；停一个另一个仍 `running`（自动化：`service::tests::runs_multiple_services_and_isolates_stop`） |
| 两个 App 用同一个 service_id | 各自独立实例；A 的 `svc.stop` 不影响 B |

### 13.3 反例（全绿才算过）

| 步骤 | 预期 |
|---|---|
| 未批准 `svc.local` 时调用 `svc.install` | `EPERM`，不弹文件框 |
| 改 `args` 后不重新安装直接 `svc.start` | `EPERM`（hash 不一致），提示重新确认 |
| 端口被抢 | 子进程提前退出 → 自动换端口重试（≤3 次）；仍失败给 `EIO` |
| 扩展运行中崩掉 | `svc.status.running=false`（回收运行态，不假装在跑） |
| 页面请求 `svc.localhost` 但扩展未启动 | `ENOENT`，提示先 `svc.start` |
| 审计回包 | 无端口、无 args、无 query |

### 13.4 工程门禁

```powershell
cargo test              # service::tests::* + db::tests::svc_approvals_*
cargo build --release
```

| 步骤 | 预期 |
|---|---|
| 用 v3 的 `shell.db` 启动 | 迁移到 `user_version=4`，生成 `shell.db.bak-v3`；旧数据不变 |
| `svc_approvals` 表 | 存在；卸载应用时级联删除 |

## 14. 发布链路（tag → GitHub Release）

### 14.1 门禁顺序（`.github/workflows/release.yml`）

| 步骤 | 预期 | 拦的是什么 |
|---|---|---|
| tag 与 `Cargo.toml` 版本一致 | `v0.4.1` ↔ `0.4.1` | 版本没改就打 tag |
| `cargo fmt --check` / clippy / test | 全绿 | 发布物比 main 上的检查更松 |
| 资源门禁 `check-exe.ps1 -ExpectedVersion` | 0 项失败 | 白窗图标 / 属性页空白 |
| `--version` 自检 | 版本 + commit（7 位 hex）+ bridge + repo 四项都在 | 构建元数据退化成 `unknown`、repo 指错组织 |
| `SHA256SUMS.txt` | LF + 无 BOM；`sha256sum -c` 在 Linux/macOS 可用 | CRLF 让文件名带 `\r`，校验必失败 |
| `THIRD-PARTY-NOTICES.txt` | 组件许可原文一个都不能缺 | MIT / Apache-2.0 的分发义务 |
| 发布后复核 | 把资产拉回来比对 SHA256 | 上传损坏 / 资产缺失 |

### 14.2 站点同步（Release → xshell.xiaochengxu.dev）

两条路，都是幂等的；脚本与 systemd 单元在私有仓 `ops/servers/hk/xshell/`：

| 触发 | 路径 | 延迟 |
|---|---|---|
| webhook release 事件 | GitHub → `webhook.xiaochengxu.dev` → mf01 worker（`projects/xshell-release.sh`）→ ssh 香港 `systemctl start xshell-sync.service` | 秒级 |
| 兜底 timer | 香港 `xshell-sync.timer` 每 15 分钟自己跑同一脚本 | ≤15 分钟 |

同步脚本做的事（顺序不能换）：

| 步骤 | 预期 |
|---|---|
| 1. 拉 `releases/latest` | tag 与 `live/.state.json` 相同 → 直接退出（例行只花 1 次 API） |
| 2. 校验资产 | 下载 `xshell.exe` + `SHA256SUMS.txt`，哈希/size 对不上就**不动线上文件** |
| 3. 落不可变文件 | `dl/xshell-<version>.exe`，已存在且哈希一致则复用 |
| 4. 切 302 | 版本变了才重写 `live/redirect.conf`（`/xshell.exe` → 302 → `/dl/xshell-<version>.exe`）并 reload 静态容器 |
| 5. 写 `latest.json` | `version / sha256 / size / versionedUrl / notes（Release body 截断 4000 字）/ notesUrl` |

站点侧断言：`/xshell.exe` 必须 302 到 `/dl/xshell-<当前版本>.exe`；`/latest.json` 由 nginx 的
`location = /latest.json` 指向 `live/`（站点部署不会把它回滚成仓库里的旧值）；页面「本次更新内容」块
渲染 `notes`。`/dl/` 带 `public, max-age=31536000, immutable`。

### 14.3 手动场景

- **`workflow_dispatch`（分支上）**：只构建 + 上传 artifact，不建 Release（`github.ref_type != 'tag'` 跳过发布步骤）。
- **预发布 tag**（如 `v0.4.2-rc.1`）：Release 自动标 `prerelease`，不会占据「最新正式版」；
  webhook 侧也会忽略 prerelease（不入队）。
- **发布资产**：`xshell.exe`、`SHA256SUMS.txt`、`THIRD-PARTY-NOTICES.txt`、`LICENSE`；缺一个即失败
  （`fail_on_unmatched_files`）。
- **手动补一次同步**：`ssh hk 'systemctl start xshell-sync.service'`，或跑 `xshell-web/tools/publish-xshell.ps1`
  （触发 + 跟随 302 校验，不本地发布）。
---

## 15. v0.4.1：定时更新检查 + 面板「插件」

> 目标：站点发了新权限/新 manifest，用户不点也能被发现；插件（svc.*）在面板里看得见、停得掉。

### 15.1 自动化（`cargo test`）

| 断言 | 覆盖点 |
|---|---|
| `db::tests::meta_roundtrip_used_by_update_state` | 更新节流/待确认标记用的 KV 读写、upsert、删除幂等 |
| `db::tests::svc_approvals_list_for_panel` | 面板列表只返回本应用、按 service_id 排序、跨应用不串 |

### 15.2 手动场景

| # | 步骤 | 期望 |
|---|---|---|
| 1 | 启动壳，等 5 分钟 | 每个已安装应用各拉一次 manifest（`update.check by=tick`），**无任何弹窗** |
| 2 | 站点 manifest 新增一个权限并发布，等下一轮 | 面板该应用图标出现强调色点；右键「检查更新」进入重审批页 |
| 3 | 只改名称/描述 | 面板名称静默更新，没有点 |
| 3b | manifest 换了 `icon`（并发布），等下一轮 / 点「检查更新」 | 面板与新建窗口的图标跟着换：`apps/<app_id>/icon.*` 被替换，旧扩展名的 `icon.*` 被删；**不需要卸载重装**。换图标同时改了 `icons[].src`（或带 `?v=`）才会被当成 manifest 变更 |
| 4 | 24h 内重启 3 次 | 每个应用仍只检查 1 次（`meta.update.checked.<app>` 节流） |
| 5 | 断网启动 | 无报错、无点；24h 后再试 |
| 6 | 应用确认更新完成 | 待确认点消失（`install.commit` 成功即清） |
| 7 | 面板 → 应用详情 → 「插件」 | 显示 `id` + 运行中/已确认未启动；「停止」后进程消失；「忘记」弹确认框并删除确认记录（不删程序） |
| 8 | 面板「停止」后，应用再次 `svc.start` | 能正常拉起（面板不夺取启动权） |

---

## 16. v0.5：插件直连（`svc.localhost` 页面可达 + 声明式安装）

> 目标：页面能像普通 https origin 一样直连插件（带本机进程）（fetch / `<video>` / Range / 上传）；
> 服务由 manifest 声明，壳负责下载、校验、确认、启动、停止。

### 16.1 自动化（`cargo test`）

| 断言 | 覆盖点 |
|---|---|
| `svcproxy::tests::parse_url_maps_svc_origin` | `https://svc.localhost/<id>/…` 的解析与非法输入 |
| `svcproxy::tests::forwards_method_headers_range_and_body` | 方法/头/Range/Authorization/请求体透传，逐跳头被丢弃 |
| `svcproxy::tests::decodes_chunked_response` | `transfer-encoding: chunked` 正确解码（ZIP 流） |
| `svcproxy_webview::tests::pipe_streams_bytes_with_backpressure` | 自定义 IStream 的顺序读与写端背压 |
| `svcinstall::tests::*` | artifact 下载后 sha256/大小校验；失败不留 `.part`、不留目标文件 |
| `manifest::tests::svc_declarations_*` | `x_shell.svc` 校验：同 origin、sha256、占位符、health、重复 id |
| `service::tests::hash_changes_with_args` | spec hash 覆盖 artifact sha256（换插件版本必须重新确认） |

### 16.2 手动场景（真壳）

前置：`xshell-test` 已更新到含验收控制台的版本（或直接用网盘产品页做 §16.3）。

| # | 步骤 | 期望 |
|---|---|---|
| 1 | 装 `https://xshell-test.xiaochengxu.dev/`，批准 `svc.local` | 权限页出现「插件（本机进程）」一行；拒绝时 `svc.*` 一律 `EPERM` |
| 2 | 打开测试台 → 侧栏「插件（本机进程）」→ 跑 `svc.list` | `{ services: [] }`（测试台 manifest 没声明服务） |
| 3 | 跑「svc.install 带 exe」/「svc.start 带 args」 | `EINVAL`（bridge 0.5 不再接受页面传 exe/args/health） |
| 4 | 跑「svc.start 未声明 id」 | `ENOENT`（manifest 里没有这个声明） |
| 5 | 面板 → 应用详情 → 「插件」 | 没有插件时不显示条目；有插件时显示运行状态（沿用 §15 第 7 条） |

### 16.3 端到端（网盘产品页，必须真壳）

前置：`netdisk` 发布流水线已构建插件（`/plugin/xdrive-server.exe`）并把 sha256 写进 manifest。

| # | 步骤 | 期望 |
|---|---|---|
| 1 | XShell 里装 `https://netdisk.xiaochengxu.dev/`，批准「插件（本机进程）」 | 登录页显示「启用插件」 |
| 2 | 点「启用插件」 | 壳下载插件（有进度/不卡 UI）→ 校验 sha256 → 原生确认框显示完整命令行 → 启动 |
| 3 | 首次进入 | 显示「设置访问密码」；设置后自动登录，`<state>/auth.json` 出现（0600） |
| 4 | 关闭应用窗口再打开 | 插件随窗口自动拉起（`startOnOpen`），无需再点安装；直接登录 |
| 5 | 打开 100 MB+ 视频预览并拖动进度条 | `<video>` 走 `Range` 206；壳内存不随文件大小增长 |
| 6 | 上传一个 > 8 MiB 文件 | 分片 PUT 正常（请求体上限 8 MiB），落盘一致 |
| 7 | 批量下载多个文件 | `net.download` 逐个落盘（短签名 URL），不触发页面下载拦截 |
| 8 | 断网/服务未启动时打开页面 | 明示「连不上插件」/「启用插件」，**不出现**「存储服务出错」 |
| 9 | 改 manifest 的 artifact sha256 但保留旧 approval | `svc.start` → `EPERM`；页面引导重新 `svc.install` |
| 10 | 浏览器（非壳）打开站点 | 明示「网盘后端由 XShell 托管的本机插件提供；请在 XShell 里打开」 |

## 17. 深链与一键在线安装（`xshell://`）

> 目标：站点上点「在 XShell 中安装」→ 壳弹面板、切到安装页并预填 → 用户逐项批准。
> 契约与取舍见 [xshell-深链与在线安装.md](xshell-深链与在线安装.md)。

### 17.1 自动化（`cargo test`）

| 断言 | 覆盖点 |
|---|---|
| `protocol::tests::parses_install_link` | `xshell://install?url=<encoded manifest>` 解析 |
| `protocol::tests::rejects_http_and_file_and_local` | `http` / `file` / 空主机 / 缺参 / 非法 action 全部拒绝 |
| `protocol::tests::rejects_overlong_url` | 超长输入拒绝 |
| `protocol::tests::command_line_quotes_exe_and_param` | 注册表命令行 `"<exe>" --url "%1"` 的引号 |
| `protocol::tests::ours_detection` | 自己的旧值可覆盖；别人的 `xshell` 协议不覆盖 |
| `protocol::tests::registers_and_unregisters_test_key` | 首次写入 / 幂等 / 换目录自愈 / 跳过他人 / 删除 |
| `ipc::tests::round_trip_delivers_url` | 命名管道往返（真的建管道、真的写读） |
| `ipc::tests::pipe_name_is_stable_and_scoped` | 管道名按用户配置目录哈希，稳定且带前缀 |

### 17.2 手动场景（真壳 + 真浏览器）

前置：壳已启动过一次（`HKCU\Software\Classes\xshell` 被写入），站点已发布含深链按钮的版本。

> **已验证（2026-12-03，v0.5.3 真机）**：#1（注册表写入 + 浏览器唤起 + 面板预填）、
> #2（已在运行时不重开进程）、#10（预填后拉取失败走安装页错误）。依据：审计里
> `install.deeplink` 与 `install.fetch` 同毫秒记录；`reg query` 输出与 `--version` 的 0.5.3 一致。
> 其余条目待逐条走。

| # | 步骤 | 期望 |
|---|---|---|
| 1 | 打开 `https://www.xiaochengxu.dev/apps/music-player/`，点「在 XShell 中安装」 | 浏览器询问是否打开 XShell；允许后壳弹出面板、切到安装页、地址已预填并自动拉 manifest |
| 2 | 壳已在运行时再点一次 | 不重开进程、不弹「已在运行」；面板切到安装页 |
| 3 | 同一次点击后 10 秒内连点 3 次 | 只处理一次（审计里出现 `install.deeplink` + `deduped`） |
| 4 | 首页卡片点「安装」 | 唤起壳的同时地址已复制到剪贴板（协议异常时的后路） |
| 5 | 删掉 `HKCU\Software\Classes\xshell` 后重启壳 | 注册表键被自动写回 |
| 5b | **壳已在运行时**再双击一次 `xshell.exe`（第二实例） | 键同样被写回（注册在取锁之前）；随后弹「已在运行」并退出，这是有意为之 |
| 6 | 手动把该键的 `shell\open\command` 改成别的 exe 后重启壳 | 启动日志提示「跳过 xshell:// 注册」；键值保持不变（不劫持） |
| 7 | 命令 `xshell.exe --url "xshell://install?url=http%3A%2F%2Fevil.example%2F"` | 不弹安装页；审计记 `install.deeplink` + `rejected` |
| 8 | 未装壳的机器上点按钮 | 浏览器无反应/提示；点「复制安装地址」仍可手填安装 |
| 9 | 在壳内打开 `https://www.xiaochengxu.dev/apps/ui/` 再点按钮 | 提示「已在 XShell 里」而不是递归唤起 |
| 10 | 点 `xshell://install?url=<不在线的地址>` | 面板正常打开并预填；拉取失败的错误显示在安装页（与手输地址一致） |

### 17.3 注册表核对

```powershell
reg query "HKCU\Software\Classes\xshell" /s
# 期望：默认值 "URL:XShell 安装链接"、URL Protocol = 空、shell\open\command = "<exe>" --url "%1"
```

---

## 18. 应用更新交互（单应用进度环 / 批量「更新」页）

> 目标：更新反馈只落在**被选中的那个应用**上。单个检查在磁贴图标上转圈，不插全宽横幅、
> 不推布局、不切视图；多个应用走独立的「更新」页（Apple App Store 更新页：顶部「全部更新」+
> 每行独立进度）。契约不变：manifest 新增权限仍然必须逐项审批（§15-3）。

### 18.1 自动化（`cargo test`）

| 断言 | 覆盖点 |
|---|---|
| `panel::tests::panel_update_feedback_does_not_shift_layout` | 提示走 `#toasts` 浮层、不再 `main.insertBefore(banner)`；进度环 / 结果徽标 / 页头「更新 N」入口 / `onUpdateQueued` 都在模板里 |
| `panel::tests::panel_html_has_brand_logo_inlined` | 面板模板仍能被替换品牌标（回归） |

### 18.2 手动场景（真壳）

| # | 步骤 | 期望 |
|---|---|---|
| 1 | 右键一个应用 →「检查更新」 | 只有该应用的图标变暗 + 转圈；网格位置、其他磁贴、滚动位置不动；**不出现整条横幅** |
| 2 | 等回包（权限没变） | 该磁贴短暂显示 ✓ 后复原；底栏上方浮出「「X」已是最新」，列表不跳 |
| 3 | 回包里新增权限 | 直接进「更新应用」审批页（单应用仍然显式审批）；返回 / Esc 等价「暂不更新」 |
| 4 | 站点改权限后由后台 24h 检查发现 | 列表不切页；该磁贴出现强调色点、页头出现「更新 N」入口，底部浮层提示 |
| 5 | 点页头「更新 N」/ 更多 →「全部更新…」 | 进「更新」页：顶栏「全部更新」+ 进度条，每行一个应用（图标 / 名称 / 状态 / 右侧固定槽位） |
| 6 | 点「全部更新」 | 逐行检查：当前行图标变暗、右侧转圈；顶栏变「停止」并显示 已检查 n / N；行高与按钮槽位不变，页面不上下跳 |
| 7 | 批量中某应用新增权限 | 该行出现「审阅」，整批停在这里（不抢视图）；其余行保持各自结果；顶栏「N 个应用待确认」 |
| 8 | 点「审阅」→ 应用更新 | 回「更新」页继续；该行变「已更新 ✓」，顶栏进度继续 |
| 9 | 点「审阅」→ 暂不更新 | 回「更新」页；该行「暂未更新 / 重试」，批量继续 |
| 10 | 批量跑完后再点「全部更新」 | 结果重置后重新检查，不会叠出两批 |
| 11 | 断网时检查 | 该行「检查失败 / 重试」，底部浮层给原因；不阻断其他行；批量照常往下走 |
| 12 | 有待确认更新时右键另一个应用 →「检查更新」 | 壳只放一份待审批：新的一次回 `onUpdateQueued`（排队，不替换正在确认的那份）；同一应用则从缓存直接进审阅 |
| 13 | 面板宽度 340 / 400 / 520（紧凑 / 标准 / 宽敞） | 页头入口与更新页行不溢出；正文单行省略，不换行把行撑高 |


---

## 19. v0.7：插件会话（app → 自己的插件免密，壳签发 Ed25519 票据）

> 契约：[xshell-v0.7-插件会话.md](xshell-v0.7-插件会话.md)。目标：声明 `auth:"shell"` 的服务由壳
> 代应用认证，用户不再给**自己的插件**设访问密码；老壳/未声明时一律回落密码流程。

### 19.1 自动化（`cargo test`）

| 断言 | 覆盖点 |
|---|---|
| `svcsession::tests::roundtrip_signature_and_fields` | 票据格式、签名字段、`iat/exp/nonce` |
| `svcsession::tests::tampered_payload_fails` / `another_key_cannot_forge` | 改载荷、换公钥都必须验签失败 |
| `svcsession::tests::public_key_is_32_bytes_base64url` | 公钥编码与子进程侧约定一致 |
| `svcsession::tests::cross_language_vector` | 固定 seed/时间戳/nonce 的**跨语言测试向量**（云匣 Go 侧断言同一串） |
| `manifest::tests::svc_auth_shell_is_parsed_and_unknown_is_rejected` | `auth` 只认 `none`/`shell`，拼错 `EINVAL` |
| `service::tests::hash_changes_with_args` | 切片覆盖：改成 `auth:"shell"` 必须改变 spec hash（要重新确认） |

### 19.2 手动场景（真壳 + 云匣插件 0.3.0）

| # | 步骤 | 期望 |
|---|---|---|
| 1 | 装 XShell ≥ 0.7.0，装/更新云匣（manifest 声明 `auth:"shell"`） | 批准对话框里能看到启动参数；装完 `svc.start` 成功 |
| 2 | 打开云匣（插件数据目录为空） | **不出现登录/设密码页**，直接进「我的云盘」；状态栏 `驱动：local · XShell <版本>` |
| 3 | 看审计 | 有一条 `svc.session {"mode":"shell","ok":true,"pubkey":"…","svc":"xdrive"}`；**没有**逐请求刷屏 |
| 4 | 关掉壳再开（新密钥）→ 重开云匣 | 仍然免密（插件拿到的是新公钥） |
| 5 | 把 manifest 的 `auth` 去掉（或换回 0.5.x 壳） | 回到「首次使用：设置一个访问密码」；老行为不变 |
| 6 | 在页面里手动带一个假的 `X-Shell-Session`（DevTools 不可用时代码审查） | 壳转发前删掉页面带来的同名头，伪造无效 |
| 7 | 用 `curl` 直连插件 loopback 端口 | 没有票据 → `401 EAUTH`（壳会话只对壳转发的请求生效） |