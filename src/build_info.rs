//! 构建信息与「复制诊断信息」文本。
//!
//! 数据来源是 `build.rs` 在**编译期**写入的 `cargo:rustc-env`：全部是 `env!()` 常量，
//! 运行期不读文件、不跑 git —— 所以用户手里那个 exe 报出来的，就是它自己被构建时的事实
//! （哪次提交、什么时候、什么配置、什么目标平台），能直接对上 GitHub 上的 tag。

use crate::model::{APP_NAME, BRIDGE_VERSION, SHELL_VERSION};

macro_rules! env_or {
    ($key:literal, $fallback:literal) => {
        match option_env!($key) {
            Some(v) => v,
            None => $fallback,
        }
    };
}

/// 短提交号（`git rev-parse --short HEAD`）；取不到 git 时为 `unknown`。
pub const COMMIT: &str = env_or!("XSHELL_GIT_COMMIT", "unknown");
/// 最后一次提交的日期（`YYYY-MM-DD`，取自 git，不是构建日期）。
pub const COMMIT_DATE: &str = env_or!("XSHELL_GIT_DATE", "unknown");
/// 构建时刻（UTC，秒级）。
pub const BUILD_TIME: &str = env_or!("XSHELL_BUILD_TIME", "unknown");
/// 构建配置：`debug` / `release`。
pub const PROFILE: &str = env_or!("XSHELL_BUILD_PROFILE", "unknown");
/// 目标三元组，例如 `x86_64-pc-windows-msvc`。
pub const TARGET: &str = env_or!("XSHELL_BUILD_TARGET", "unknown");

/// 许可证（`LICENSE` 文件、exe 的 `LegalCopyright`、关于页三处必须一致）。
pub const LICENSE: &str = "MIT";
/// 仓库地址。关于页的「打开仓库」只允许打开这一个常量 URL。
pub const REPO: &str = "https://github.com/xiaochengxu-dev/XShell";

/// 构建时工作树是否有未提交改动。
///
/// 写成函数而不是 const：edition 2024 下 `matches!` 对 `&str` 的模式匹配不能进常量求值。
pub fn dirty() -> bool {
    matches!(option_env!("XSHELL_GIT_DIRTY"), Some("1"))
}

/// 工作树状态的中文描述（关于页用）。
pub fn dirtiness() -> &'static str {
    if dirty() {
        "有未提交改动"
    } else {
        "干净"
    }
}

/// 一行摘要：`49d47a6 · release · 2026-11-30`。
pub fn summary() -> String {
    format!("{COMMIT} · {PROFILE} · {COMMIT_DATE}")
}

/// `--version` 的输出。
pub fn version_text() -> String {
    format!(
        "{APP_NAME} {SHELL_VERSION}\n  \
         commit    {COMMIT} ({})\n  \
         commit_at {COMMIT_DATE}\n  \
         built     {BUILD_TIME}\n  \
         profile   {PROFILE}\n  \
         target    {TARGET}\n  \
         bridge    {BRIDGE_VERSION}\n  \
         repo      {REPO}",
        if dirty() { "dirty" } else { "clean" }
    )
}

/// `--help` 的输出。
pub fn help_text() -> String {
    format!(
        "{APP_NAME} {SHELL_VERSION} — 远程 PWA 应用壳（Windows 托盘）\n\n\
         用法:\n  xshell.exe [选项]\n\n\
         选项:\n  \
         (无)              启动托盘与面板（已在运行时会提示）\n  \
         --autostart       开机登录拉起：静默启动，失败不弹框\n  \
         --url <链接>      外部拉起 xshell://install?url=…（站点按钮用）；已在运行时会转交给现有实例\n  \
         --version, -V     打印版本与构建信息\n  \
         --help, -h        打印本帮助\n  \
         --check-update    检查是否有新版本（有则打印清单要点）\n  \
         --apply-update --target <exe>  内部用：由更新器调用完成替换\n  \
         plugin <子命令>   插件包管理：pack/verify/sign/install/list/remove/rollback/trust\n\n\
         数据:\n  \
         Data Root 首次启动时选择，默认 %USERPROFILE%\\XShellData\n  \
         壳配置    %APPDATA%\\XShell\\config.json\n  \
         审计日志  <Data Root>\\audit\\shell-YYYYMMDD.jsonl"
    )
}

/// 「复制诊断信息」的文本块：构建事实 + 调用方给的运行期事实（路径、开关等）。
pub fn diagnostics(facts: &[(&str, String)]) -> String {
    let mut out = String::new();
    out.push_str(&format!("{APP_NAME} {SHELL_VERSION}\n"));
    out.push_str(&format!(
        "commit      {COMMIT} ({})\n",
        if dirty() { "dirty" } else { "clean" }
    ));
    out.push_str(&format!("commit_at   {COMMIT_DATE}\n"));
    out.push_str(&format!("built_at    {BUILD_TIME}\n"));
    out.push_str(&format!("profile     {PROFILE}\n"));
    out.push_str(&format!("target      {TARGET}\n"));
    out.push_str(&format!(
        "os          {} {}\n",
        std::env::consts::OS,
        std::env::consts::ARCH
    ));
    for (key, value) in facts {
        out.push_str(&format!("{key:<11} {value}\n"));
    }
    out.push_str(&format!("repo        {REPO}\n"));
    out.push_str(&format!("license     {LICENSE}\n"));
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn build_facts_are_filled() {
        for (name, value) in [
            ("commit", COMMIT),
            ("commit_date", COMMIT_DATE),
            ("build_time", BUILD_TIME),
            ("profile", PROFILE),
            ("target", TARGET),
        ] {
            assert!(!value.is_empty(), "{name} 不应为空");
        }
        assert!(
            matches!(PROFILE, "debug" | "release"),
            "profile 只可能是 debug/release，实际 {PROFILE}"
        );
        assert!(
            TARGET.contains('-'),
            "目标三元组应形如 x86_64-pc-windows-msvc"
        );
        // 构建时刻是 UTC ISO8601，便于和 CI / Release 时间对齐。
        assert!(
            BUILD_TIME.ends_with('Z') && BUILD_TIME.contains('T'),
            "构建时刻格式异常：{BUILD_TIME}"
        );
    }

    #[test]
    fn version_is_semver_like() {
        let parts: Vec<&str> = SHELL_VERSION.split('.').collect();
        assert!(parts.len() >= 2, "版本号至少两段：{SHELL_VERSION}");
        assert!(parts.iter().all(|p| !p.is_empty()));
        // 版本单一真源的守门：常量必须等于 Cargo 包的版本。
        assert_eq!(SHELL_VERSION, env!("CARGO_PKG_VERSION"));
    }

    #[test]
    fn diagnostics_carry_version_and_runtime_facts() {
        let text = diagnostics(&[
            ("data_root", "C:\\XShellData".to_string()),
            ("autostart", "off".to_string()),
        ]);
        assert!(text.starts_with(&format!("{APP_NAME} {SHELL_VERSION}")));
        assert!(text.contains("data_root"));
        assert!(text.contains("C:\\XShellData"));
        assert!(text.contains(LICENSE));
        assert!(text.contains(REPO));
    }

    #[test]
    fn version_and_help_text_mention_name() {
        assert!(version_text().starts_with(APP_NAME));
        let help = help_text();
        for needle in ["--version", "--help", "--autostart"] {
            assert!(help.contains(needle), "帮助里应列出 {needle}");
        }
    }
}
