# 2026-12-05 · 卸载改为「只删应用本身」，配置与数据默认保留

- logid: `20261205-uninstall-keep`
- 时间: 2026-12-05（Asia/Shanghai）
- 状态: 本地门禁通过，随 **v0.5.10** 发布（tag 由 CI 构建产物；发布核对见文末「发布核对」）
- 触发: 用户要求「应用 / 配置信息 / 应用数据三者独立；卸载时可选择是否删配置（默认不删）、
  是否删数据（默认不删）；保留下来的配置和数据重装后要能读」。

## 决策

原口径是「卸载 = 零残留」（先清 WebView2 分区、再删 `apps/<app_id>/`）。零残留换来的是
「重装即失忆」：主题、登录态、曲库、文档、插件全没了，而这些东西恰恰是用户自己攒的。

新口径按"谁的资产"分三份：

| 类别 | 在哪 | 归属 | 卸载默认 |
|---|---|---|---|
| 应用（注册信息） | `shell.db` 的 apps/permissions/grants/window/hotkey/overlay + `icon.png` | 壳的记账 | 删 |
| 配置信息 | `webview/<app_id>/`（localStorage / IndexedDB / Cache） | 用户的偏好 | 保留 |
| 应用数据 | `apps/<app_id>/data/` | 用户的文件 | 保留 |

- **为什么不把配置也放进 `apps/<app_id>/config/`**：WebView2 存储分区天然是一等公民（localStorage
  就长在那儿），再造一个 config 目录等于让每个应用自己决定"哪些文件算配置"，壳解释不了；
  而且现有应用（XNote 的 settings.json、music-player 的 prefs）已经把配置写进 data，迁移成本高、收益低。
- **代价写清楚**：应用如果把自己的偏好写进 `data/`（XNote 的 `settings.json` 就是），那份偏好归"数据"，
  勾「删除数据」会一起删。这是口径，不藏。
- 目录授权（`fs.dir.external` / `fs.dir.request`）属于权限，卸载即失效；重装要重新授权一次目录。
  因此应用侧的身份必须落在内容上而不是序号上（music-player 本次同时改成「相对路径哈希」曲目 id，
  重选同一目录后歌单能对上）。

## 改动

- `src/core.rs`
  - `uninstall(app_id, purge_data)`：删注册表（级联权限/授权/浮层/快捷键/媒体句柄）+ 图标 + tmp；
    只有 `purge_data` 才删整个 `apps/<app_id>/`。
  - 安装失败回滚：只删注册行与图标；**安装前已存在**的目录不删（那是上次保留的数据）。
- `src/main.rs`
  - `apps.uninstall` 接受 `purge_config` / `purge_data`（默认 false），回包带 `kept_config` / `kept_data`。
  - `uninstall()`：关窗 → `core.uninstall` → 按 `purge_config` 删 WebView 分区（原先无条件删）。
- `src/panel.rs`
  - 右键「卸载…」不再是一键 `confirm`，改成带两个勾选框的对话框（默认不勾），Esc/点遮罩可取消。
  - 新增 `.modal*` 样式；文案明确「默认保留、重装可继续用」与各自的删除后果。
- 测试（`cargo test` 206 项）：新增 `uninstall_keeps_app_data_by_default`、
  `uninstall_purge_data_removes_app_dir`、`reinstall_after_keep_can_read_preserved_data`、
  `install_rollback_keeps_preserved_data_dir`、`uninstall_dialog_keeps_config_and_data_by_default`；
  原 `uninstall_removes_rows_dirs_and_cascades` 改为只断言注册行与授权表清空。
- 文档：`docs/xshell-v0-设计与实施计划.md` §4.3 / §14 表 / §16 闭环、`docs/verification.md` §5、`README.md`。

## 验证

- `cargo fmt --check` / `cargo clippy --locked --all-targets`（仅既有 unused-import 警告）/
  `cargo test --locked --all-targets`（206 + 6 全绿）。
- 面板对话框：从 `src/panel.rs` 抽取真实 `PANEL_HTML` + 假 host（临时文件，不入库），
  在浏览器里打开核对：标题、两行勾选框默认不勾、取消/卸载按钮、浅色主题、遮罩点击/Esc 关闭。
- 面板内联 JS 单独 `node --check`（抽取后 99 KB 单段脚本）通过。
- 真机（Windows WebView2 面板）仍待逐条走 `docs/verification.md` §5；发版后才到用户机器。

## 注意

- **发版才生效**：这些改动只在 `src/`，用户机器上的壳还是旧版；要打 tag 发新版本才算交付。
- 「保留」不等于「无限堆积」：面板目前没有"残留数据"管理入口，卸载后不重装会留下
  `apps/<app_id>/` 与 `webview/<app_id>/`。后续可加一个「其他数据」页（列出注册表里没有的目录，
  显示体积、可删）。
- 卸载后重装能读数据的前提是 **`app_id` 不变**（`sha256(origin#manifest_id)`）：
  换域名或改 manifest `id` 就等于换了个应用，旧数据留在磁盘但新应用找不到。

## 发布核对（v0.5.10）

| 项 | 值 |
|---|---|
| tag | `v0.5.10`（提交 `4cb5437`），注释标签，一个 tag 只发一次 |
| CI | tests 206 + 6 全绿（含 `check-exe -ExpectedVersion 0.5.10`） |
| Release | `v0.5.10`，非 draft / 非 prerelease；4 个资产（exe 4,531,712 B / SHA256SUMS 77 B / THIRD-PARTY-NOTICES 1,165,737 B / LICENSE 1,072 B） |
| 流水线 | Release run 与 CI run 均 `completed success`，`published_at` 2026-12-05T12:01:26Z |
| 站点 | `latest.json` version=0.5.10、sha256=`59d8e392…07b5`；`/xshell.exe` → 302 `/dl/xshell-0.5.10.exe` |
| 哈希 | GitHub `SHA256SUMS.txt` = 站点 `latest.json.sha256` = 经站点下载后本地复算 `59d8e39277c544e9dec643ccaee9424b6381f775faea93048d5aae3e772307b5` |
| 本机构建 | 运行中的 `target/release/xshell.exe` 先改名（自更新同款手法）再 `cargo build --release`，不打断正在跑的壳进程 |
