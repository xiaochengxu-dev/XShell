# XShell v0 验收清单

> 对应设计文档 §16「验证与验收」。每条都给出**可观察预期**，反例优先。
> 执行环境：Windows 10/11，WebView2 Runtime 已安装。

## 0. 准备

```powershell
pwsh test-pwa/serve.ps1     # 起本地测试台 http://127.0.0.1:8787/
cargo run                   # 起壳（首次会要求选择 Data Root）
```

在面板点「安装应用」→ 输入 `http://127.0.0.1:8787/` → 拉取 manifest → 批准
`fs.dir.request` 与 `notify`（可附加共享目录 `music`）→ 安装。

## 1. P0：托盘与握手

| 步骤 | 预期 |
|---|---|
| 左键点托盘图标 | 面板贴任务栏内侧弹出（上 / 下 / 左 / 右任意任务栏位置都不越界、不被任务栏遮挡）；再次点击 / 失去焦点 / Esc 收起 |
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

> 托盘图标为圆角蓝底 + 白色终端提示符 `>_`，不再是字母 X（避免被误读为关闭 / 错误）。

## 2. P1：安装与 manifest

| 步骤 | 预期 |
|---|---|
| 安装一个无 manifest 的页面 | 报错「该页面未声明 link rel=manifest」 |
| 安装 `https://example.com`（无 x_shell 字段） | 以基线权限安装成功，期望权限列表为空 |
| 查看面板中的图标与名称 | 与 manifest 的 name / icon 一致 |
| 重复安装同一 URL | 转为「更新应用」流程；manifest 未变时提示「已是最新 manifest」 |

## 3. P2：权限门禁（正向 + 反例）

| 用例 | 操作 | 预期 |
|---|---|---|
| 正向 | `fs.write` 写 `notes/hi.txt` 到自有目录 | 返回 `{size:n}`；磁盘上 `<DataRoot>/apps/<app_id>/data/notes/hi.txt` 出现 |
| 正向 | `fs.read` 读回 | 内容一致 |
| 反例：伪造目录 | `fs.list { dir:"not-a-grant" }` | `EPERM` |
| 反例：路径越界 | `fs.read { rel:"../../shell.db" }` | `EINVAL`，且 `shell.db` 未被改动 |
| 反例：盘符路径 | `fs.read { rel:"C:/Windows/win.ini" }` | `EINVAL` |
| 反例：未知能力 | `net.request` | `EUNSUPPORTED` |
| 反例：未授权能力 | 未批准 `fs.dir.request` 时调用它 | `EPERM`，且 `shared/demo` 不被创建 |
| 反例：跨源导航 | 测试台点「跳到另一 origin」 | 导航被取消，页面停留在注册 origin；面板出现安全提示；审计记录 `nav.blocked` |
| 反例：iframe 注入 | 测试台点「iframe 内桥注入」 | 日志显示「iframe 内无桥」 |
| 反例：伪造 origin | 在普通浏览器打开 `http://localhost:8787/evil.html`；或若壳未拦截时跨源调用 | 调用被拒（`EPERM` / `EAUTH`） |

## 4. P4：权限管理实时生效

| 步骤 | 预期 |
|---|---|
| 应用运行中，在面板权限页关闭 `notify` | 下一次 Notification 请求被拒；批准时可用 |
| 运行中关闭 `fs.dir.request` | 该 App 的申请型目录授权立即消失；再次调用 `fs.dir.request` → `EPERM` |
| 「一键全部撤销」 | 期望权限与申请目录清空，基线与自有目录保留；应用仍可读写自有目录 |
| 运行中关闭 `fs.own`（基线） | 不允许（基线不可撤销，调用返回错误） |

## 5. P5：卸载闭环

| 步骤 | 预期 |
|---|---|
| 面板右键 →「卸载删除」并确认 | 窗口关闭、面板列表移除 |
| 检查 `<DataRoot>/apps/<app_id>/` | 不存在 |
| 检查 `<DataRoot>/webview/<app_id>/` | 不存在（WebView2 分区已清） |
| 检查 `shell.db` | `apps` / `perm_grants` / `dir_grants` / `window_prefs` 均无该 app_id 行 |
| 检查 `<DataRoot>/audit/` | 存在 `uninstall` 事件 |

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
托盘图标绘制也有像素级断言（`src/icon.rs`）：四角透明、品牌蓝底、白色提示符、16px 可辨认。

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
| `xshell.exe --version` | 5 行：版本、commit（clean/dirty）、提交日期、构建时间、profile、target、repo；退出码 0；不起面板、不留托盘图标 |
| `xshell.exe --help` | 列出 `--autostart` / `--version` / `--help` |
| 面板「更多 → 关于 XShell」 | 进关于页：图标、版本、提交、构建时间、目标平台、Data Root / 配置 / 审计路径、自启、许可证、仓库 |
| 托盘「关于 XShell」 | 打开面板并停在关于页（与上一条同一页） |
| 关于页「复制诊断信息」 | 剪贴板里是一整块文本，含版本、commit、构建时间、路径；粘贴到记事本核对 |
| 关于页「打开仓库」 | 默认浏览器打开 `https://github.com/xiaozhai-dev/XShell` |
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
