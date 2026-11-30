# 提交「应用身份 + 版本 + 发布链路」变更（summary）

- logid: `20261130-app-identity`
- 时间: 2026-11-30 16:30 (Asia/Shanghai)
- 基线: `60de680 test: 托盘菜单 HMENU 对齐用例，补开机自启文档`
- 目标: 用户要求「看一下应用信息 / 应用图标 / 版本信息 / GitHub 构建等各种常规信息的处理，可参考 BatteryHub」

## 结论

三个缺口，全部是**产物层看不见的**：

1. **exe 零资源**：`target/release/xshell.exe` 资源目录 `size=0` —— 无 `RT_ICON` / `RT_VERSION` / `RT_MANIFEST`。
   资源管理器里是通用白窗图标，属性页一片空白，也没有 DPI/OS 声明（高 DPI 下首启对话框被系统虚拟化、发虚）。
2. **版本有三份**：`model.rs` 的 `"0.1"`、`Cargo.toml` 的 `0.1.0`、`panel.rs` 里 JS 的 `'0.1'`；
   没有 commit / 构建时间，没有 `--version`，exe 无法回溯到提交。
3. **没有发布链路**：无 `.github/`、无 `LICENSE`、无 tag↔版本门禁、README 无徽章、产物靠手工拷贝。

本次改动（P0 五件事全落地，行为不变、只补身份与流程）：

1. `build.rs`（新）：构建元数据（commit / dirty / 提交日期 / 构建时刻 / profile / target）写进
   `cargo:rustc-env`；Windows 下生成 `.rc` → SDK 的 `rc.exe` → 把 ICON + 双语言 VERSIONINFO + 应用清单编进 exe。
   找不到 `rc.exe` 只警告不失败（源码构建仍可用），发布由门禁拦截。
2. `assets/xshell.ico`（新）：74,639 B，16–256 共 9 档，**由 `src/icon.rs` 渲染**（`examples/gen_icon.rs`），
   不手画第二份设计稿。
3. 版本单一真源：`model::SHELL_VERSION = env!("CARGO_PKG_VERSION")`；`src/build_info.rs`（新）暴露
   `--version` / `--help` 文本与诊断块；`src/console.rs`（新）在 GUI 子系统下挂父控制台。
4. 「关于」从 `rfd::MessageDialog` 改成**面板内关于页**：图标、版本、commit、构建时间、目标平台、
   Data Root / 配置 / 审计路径、自启、许可证、仓库 + 「复制诊断信息 / 打开数据目录 / 打开仓库」。
5. `tools/check-exe.ps1`（新）+ `.github/workflows/{ci,release}.yml`（新）+ `LICENSE`（MIT）：
   资源门禁进 CI/release，tag 与 `Cargo.toml` 版本不一致即失败。

## 关键事实

| 项 | 值 |
|---|---|
| 改动 | 6 个 .rs / 1 个 build.rs / 1 个 example / 2 个 workflow / 1 个 PS1 门禁 / 1 个二进制资源 / 1 个 LICENSE / 3 篇文档 |
| 资源目录 | `rva=0x0 size=0` → `rva=0x32F000 size=78,184`（GROUP_ICON / ICON / MANIFEST / VERSION） |
| VERSIONINFO | `FileVersion=0.1.0`、`ProductName=XShell`、`CompanyName=xiaozhai-dev`、`LegalCopyright=MIT License`、`Comments=commit=…, built=…` |
| release 体积 | 3,319,296 → 3,411,968 B（+90 KB，其中图标 73 KB） |
| `cargo test --all-targets` | ✅ 78 项全绿（原 70 + 4 个 `build_info` 用例 + 4 个 icon 用例） |
| `cargo fmt --check` / clippy | ✅ 通过 / ✅ 0 warning |
| `tools/check-exe.ps1 -ExpectedVersion 0.1.0` | ✅ 7 项全 PASS；对旧产物 / 换产品名的 exe 复跑 → FAIL + exit 1 |
| `xshell.exe --version` | ✅ 版本 + commit(clean/dirty) + 提交日期 + 构建时刻 + profile + target + repo |
| 关于页 | ✅ 深/浅色 × 400×580 无横向溢出，「复制诊断信息」提示已复制，`Esc` 回列表 |
| workflow YAML | ✅ 两个文件 pyyaml 解析通过 |
| 启动冒烟 | ✅ 新 release 产物启动存活 6 秒无崩溃 |

## 为什么这算「用户明确反馈的质量问题」

用户看到的是「这个 exe 怎么没有图标、属性页是空的、版本也没法查」，背后是发布流水线从不检查产物资源。
只补图标治标；本次把检查写进 `check-exe.ps1` 并接进 CI 与 release，才算堵住复发路径。
