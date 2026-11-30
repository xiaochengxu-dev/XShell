# 决策链（20261130-app-identity）

每条都记「选了什么 / 为什么不选另一条 / 后悔了怎么退」。

## ADR-1 版本只保留一个轴：`Cargo.toml` 的 `version`

- **背景**：`SHELL_VERSION` 同时承担「发布版本」与「壳桥协议版本」两个语义。
- **决策**：`SHELL_VERSION = env!("CARGO_PKG_VERSION")`，不拆协议版本常量。
- **理由**：v0 协议还没定型，两个版本轴只会增加解释成本；`min_shell_version` 是应用声明的
  「最低壳版本」，用发布版本表达最自然（类似浏览器最低版本）。
- **回退**：真出现「协议不变、功能升级」需求时，再加 `SHELL_PROTOCOL` 常量与 manifest 的
  `x_shell.protocol` 字段，`SHELL_VERSION` 保持不动。

## ADR-2 `.ico` 由 `src/icon.rs` 渲染，不手画

- **决策**：`examples/gen_icon.rs` 复用 `src/icon.rs` 的几何参数生成 9 档尺寸，产物入库；
  `png` 仅作 dev-dependency（只用于 128/256 两个 PNG 段）。
- **理由**：图标已有像素级单测（四角透明 / 品牌蓝 / 白色 `>_` / 不像字母 X），手画等于复制设计稿，
  改一次设计要改两处、必然漂移。
- **代价**：`Cargo.lock` 多出 `png`/`flate2`/`miniz_oxide`/`fdeflate` 等（仅 examples 使用，不进 exe）；
  需要 `cargo run --example gen_icon` 重新生成并提交。
- **回退**：若不想引 dev-dep，改成全 BMP 段（16–128），代价 +66 KB 且没有 256 档。

## ADR-3 「关于」做成面板内页面，不再用 `rfd::MessageDialog`

- **决策**：`shell.about` 语义从「弹框」改为「打开面板 + 切到关于页」。
- **理由**：壳 UI 其余部分都是本地 HTML；MessageBox 放不下图标、不能选中复制、没有按钮区，
  也不跟主题/DPI 走。面板页还能放「复制诊断信息」把支持成本压到一次点击。
- **风险**：面板被卸载/不可用时没有兜底 —— 现状面板是壳常驻组件，`shell.about` 一定会先 `show_panel`。
- **回退**：`show_about` 里保留 `emit_cli` 式的 `rfd` 兜底即可（现成代码路径）。

## ADR-4 构建戳写进 VERSIONINFO 的 `Comments`

- **决策**：`VALUE "Comments", "commit=…, built=…"`。
- **理由**：用户在属性页就能报出是哪次构建；比让他开命令行跑 `--version` 的成本低。
- **注意**：`Comments` 是字符串资源，不参与版本比较，不影响签名/升级判定。

## ADR-5 「打开仓库」是常量白名单命令，不做通用 `open_url`

- **决策**：新增 `shell.open_repo`，内部只打开 `build_info::REPO`。
- **理由**：面板虽是壳本地页，但通用 `open_url(args.url)` 等于给页面开一个任意 URL 的出口，
  一旦面板 XSS 就能借系统默认程序打开任意链接。常量白名单把攻击面压到一个值。
- **回退**：将来真需要开外链（如文档），按「白名单 + 域名校验」扩，不放开为任意串。

## ADR-6 `dirty` 是函数，不是常量

- **背景**：`matches!(option_env!("XSHELL_GIT_DIRTY"), Some("1"))` 在 const 上下文直接 `E0015`
  （edition 2024 常量求值不支持对 `&str` 做模式匹配）。
- **决策**：`pub fn dirty() -> bool`；`SHELL_VERSION` 等字符串常量保持 const。
- **影响**：JSON 里用 `build_info::dirty()`，无性能问题（`env!` 是编译期替换，函数只是比较一次）。

## ADR-7 资源门禁解析 PE 资源目录，而不是读 `VersionInfo`

- **决策**：`tools/check-exe.ps1` 自己走 `PE → 数据目录[2] → 资源目录 → 类型表`。
- **理由**：`(Get-Item exe).VersionInfo` 对「没有资源」的 exe 返回空串，很容易被
  「非空判断写错 / 没写」漏过去；直接看资源类型表才能区分「有图标」和「图标是白的」。
- **代价**：脚本 120 行左右，且必须存 **UTF-8 with BOM**（本机只有 PS 5.1，无 BOM 会按 ANSI 解析，
  中文字符串会把后面的代码吞掉）。
