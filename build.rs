//! 构建脚本，干两件事：
//!
//! 1. **构建元数据**（跨平台）：git 提交 / 提交日期 / 工作树是否脏 / 构建时刻 / profile /
//!    目标三元组，用 `cargo:rustc-env` 交给 `src/build_info.rs` 的 `env!()`。这样 `--version`
//!    和面板「关于」页报的是**这个 exe 被构建时**的事实，而不是运行期再猜一次。
//! 2. **Windows 资源**（仅 Windows + MSVC）：生成 `.rc`（图标 + 版本信息 + 应用清单）→ 调
//!    Windows SDK 的 `rc.exe` 编成 `.res` → 交给链接器。
//!
//! 刻意不引第三方构建依赖。找不到 `rc.exe`（没装 Windows SDK）或图标缺失时**只警告不失败**：
//! 源码构建仍然可用，只是 exe 不带资源；发布流程由 `tools/check-exe.ps1` 兜底拦截。

use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{SystemTime, UNIX_EPOCH};

/// exe 内图标资源的 ID（资源管理器 / 快捷方式 / 任务栏都按它取）。
const ICON_ID: &str = "1";

/// 图标资产：由 `cargo run --example gen_icon` 从 `src/icon.rs` 生成。
const ICO_PATH: &str = "assets/xshell.ico";

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed={ICO_PATH}");
    println!("cargo:rerun-if-env-changed=SOURCE_DATE_EPOCH");
    watch_git();
    emit_build_metadata();
    reproducible_link();
    embed_windows_resources();
}

/// msvc 链接器默认把时间戳写进 PE；`/Brepro` 改成按输入哈希生成。
///
/// 配合 `SOURCE_DATE_EPOCH`，同一个 tag 重构建得到同一份字节——发布门禁据此判断
/// 「重复事件」是幂等重跑还是真的换了一份产物。
fn reproducible_link() {
    if env_or("TARGET", "").contains("msvc") {
        println!("cargo:rustc-link-arg=/Brepro");
    }
}

/// 每次提交 / 切分支都让 build.rs 重跑：否则源码没变时 Cargo 认为无需重建，
/// exe 里会留着上一次构建的 commit。
fn watch_git() {
    for rel in [".git/logs/HEAD", ".git/HEAD"] {
        let p = root().join(rel);
        if p.is_file() {
            println!("cargo:rerun-if-changed={}", p.display());
        }
    }
}

fn emit_build_metadata() {
    let (commit, dirty, date) = git_facts();
    let profile = env_or("PROFILE", "unknown");
    let target = env_or("TARGET", "unknown");
    println!("cargo:rustc-env=XSHELL_GIT_COMMIT={commit}");
    println!("cargo:rustc-env=XSHELL_GIT_DIRTY={}", u8::from(dirty));
    println!("cargo:rustc-env=XSHELL_GIT_DATE={date}");
    println!("cargo:rustc-env=XSHELL_BUILD_TIME={}", build_time_iso8601());
    println!("cargo:rustc-env=XSHELL_BUILD_PROFILE={profile}");
    println!("cargo:rustc-env=XSHELL_BUILD_TARGET={target}");
}

// -------------------- git --------------------

/// (短提交号, 工作树是否脏, 提交日期)。
///
/// 任何一步取不到都退化成 `unknown` / `false`：源码 zip 解包、`cargo install`、
/// 机器上没装 git 的情况下构建也必须成功。
fn git_facts() -> (String, bool, String) {
    let commit = git(&["rev-parse", "--short", "HEAD"]).unwrap_or_else(|| "unknown".into());
    let dirty = git(&["status", "--porcelain"]).is_some_and(|s| !s.is_empty());
    let date = git(&["log", "-1", "--format=%cs"]).unwrap_or_else(|| "unknown".into());
    (commit, dirty, date)
}

fn git(args: &[&str]) -> Option<String> {
    let out = Command::new("git")
        .arg("-C")
        .arg(root())
        .args(args)
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let text = String::from_utf8(out.stdout).ok()?.trim().to_string();
    (!text.is_empty()).then_some(text)
}

/// 构建时刻（UTC，秒级），优先取 `SOURCE_DATE_EPOCH`。
///
/// 可复现构建：发布流水线把该变量设成 tag 提交的时间，同一提交重跑就得到同一份字节；
/// 本地 / 源码包构建没设这个变量时退回当前时间。
fn build_time_iso8601() -> String {
    let secs = std::env::var("SOURCE_DATE_EPOCH")
        .ok()
        .and_then(|s| s.trim().parse::<u64>().ok())
        .unwrap_or_else(|| {
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|d| d.as_secs())
                .unwrap_or(0)
        });
    iso8601_utc(secs)
}

/// Unix 秒 → `YYYY-MM-DDTHH:MM:SSZ`。不引时间库：只用到「天数 → 年月日」这一小段换算。
fn iso8601_utc(secs: u64) -> String {
    let days = (secs / 86_400) as i64;
    let rem = secs % 86_400;
    let (y, m, d) = civil_from_days(days);
    format!(
        "{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}Z",
        rem / 3600,
        (rem % 3600) / 60,
        rem % 60
    )
}

/// 1970-01-01 起的天数 → (年, 月, 日)。Howard Hinnant 的 `civil_from_days`。
fn civil_from_days(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (if m <= 2 { y + 1 } else { y }, m, d)
}

// -------------------- Windows 资源 --------------------

fn embed_windows_resources() {
    if env_or("CARGO_CFG_TARGET_OS", "") != "windows"
        || env_or("CARGO_CFG_TARGET_ENV", "") != "msvc"
    {
        return;
    }
    let ico = root().join(ICO_PATH);
    if !ico.is_file() {
        println!(
            "cargo:warning={ICO_PATH} 不存在（运行 `cargo run --example gen_icon` 生成），\
             exe 将不带图标/版本信息/清单"
        );
        return;
    }
    let Some(rc) = find_rc() else {
        println!(
            "cargo:warning=找不到 rc.exe（Windows SDK），exe 将不带图标/版本信息/清单；\
             发布前请用 tools/check-exe.ps1 校验"
        );
        return;
    };

    let version = env_or("CARGO_PKG_VERSION", "0.0.0");
    let (a, b, c, d) = version_tuple(&version);
    let (commit, _, _) = git_facts();
    let built = build_time_iso8601();
    let out = PathBuf::from(env_or("OUT_DIR", "."));

    let manifest = out.join("xshell.manifest");
    if std::fs::write(&manifest, manifest_xml(&version)).is_err() {
        println!(
            "cargo:warning=写应用清单失败，exe 将不带清单（对话框会退回经典样式、且缺 DPI/OS 声明）"
        );
        return;
    }

    let rc_file = out.join("xshell.rc");
    let text = rc_text(&ico, &manifest, (a, b, c, d), &version, &commit, &built);
    if std::fs::write(&rc_file, text).is_err() {
        println!("cargo:warning=写 .rc 失败，exe 将不带资源");
        return;
    }

    let res = out.join("xshell.res");
    let ok = Command::new(&rc)
        .arg("/nologo")
        .arg("/fo")
        .arg(&res)
        .arg(&rc_file)
        .status()
        .map(|s| s.success())
        .unwrap_or(false);
    if !ok {
        println!("cargo:warning=rc.exe 编译资源失败，exe 将不带图标/版本信息/清单");
        return;
    }
    println!("cargo:rustc-link-arg={}", res.display());
}

/// `0.1.0` → `(0, 1, 0, 0)`：VERSIONINFO 的 FILEVERSION 必须是 4 段。
fn version_tuple(v: &str) -> (u16, u16, u16, u16) {
    let mut parts = v.split('.').filter_map(|p| p.parse::<u16>().ok());
    (
        parts.next().unwrap_or(0),
        parts.next().unwrap_or(0),
        parts.next().unwrap_or(0),
        0,
    )
}

/// 找 Windows SDK 里的 `rc.exe`：先看 `RC` 环境变量，再按 SDK 版本从高到低找。
fn find_rc() -> Option<PathBuf> {
    if let Ok(p) = std::env::var("RC") {
        let p = PathBuf::from(p);
        if p.is_file() {
            return Some(p);
        }
    }
    let arch = match env_or("CARGO_CFG_TARGET_ARCH", "x86_64").as_str() {
        "x86_64" => "x64",
        "aarch64" => "arm64",
        "x86" => "x86",
        _ => return None,
    };
    let mut roots: Vec<PathBuf> = Vec::new();
    for var in ["ProgramFiles(x86)", "ProgramFiles"] {
        if let Ok(pf) = std::env::var(var) {
            roots.push(
                PathBuf::from(pf)
                    .join("Windows Kits")
                    .join("10")
                    .join("bin"),
            );
        }
    }
    for root in roots {
        let Ok(entries) = std::fs::read_dir(&root) else {
            continue;
        };
        let mut versions: Vec<PathBuf> = entries.flatten().map(|e| e.path()).collect();
        versions.sort();
        for v in versions.iter().rev() {
            let candidate = v.join(arch).join("rc.exe");
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }
    None
}

/// `.rc` 里的路径要转义反斜杠，否则 `\b`、`\t` 会被当成转义字符。
fn esc(p: &Path) -> String {
    p.display().to_string().replace('\\', "\\\\")
}

/// 文件说明：资源管理器 / 属性页按**系统语言**挑一份（与界面语言无关，改系统语言后自变）。
///
/// 语言 ID 用 LANGID 十六进制、代码页 1200（Unicode）。v0 界面只有中文，
/// 所以只挂 en-US / zh-CN 两块；将来做多语言再按需扩。
const DESCRIPTIONS: [(&str, &str); 2] = [
    ("0409", "XShell — Windows tray shell for remote PWA apps"),
    ("0804", "XShell — 远程 PWA 应用壳（Windows 托盘）"),
];

fn rc_text(
    ico: &Path,
    manifest: &Path,
    (a, b, c, d): (u16, u16, u16, u16),
    version: &str,
    commit: &str,
    built: &str,
) -> String {
    format!(
        "#pragma code_page(65001)\n\
         {ICON_ID} ICON \"{ico}\"\n\
         {ICON_ID} 24 \"{manifest}\"\n\
         {ICON_ID} VERSIONINFO\n\
         FILEVERSION {a},{b},{c},{d}\n\
         PRODUCTVERSION {a},{b},{c},{d}\n\
         FILEOS 0x40004L\n\
         FILETYPE 0x1L\n\
         BEGIN\n\
         \x20 BLOCK \"StringFileInfo\"\n\
         \x20 BEGIN\n\
         {blocks}\
         \x20 END\n\
         \x20 BLOCK \"VarFileInfo\"\n\
         \x20 BEGIN\n\
         \x20   VALUE \"Translation\", {translations}\n\
         \x20 END\n\
         END\n",
        ico = esc(ico),
        manifest = esc(manifest),
        blocks = string_file_info_blocks(version, commit, built),
        translations = translation_pairs(),
    )
}

fn string_file_info_blocks(version: &str, commit: &str, built: &str) -> String {
    let mut out = String::new();
    for (lang, description) in DESCRIPTIONS {
        out.push_str(&format!(
            "    BLOCK \"{lang}04B0\"\n\
             \x20   BEGIN\n\
             \x20     VALUE \"CompanyName\", \"xiaochengxu-dev\"\n\
             \x20     VALUE \"Comments\", \"commit={commit}, built={built}\"\n\
             \x20     VALUE \"FileDescription\", \"{description}\"\n\
             \x20     VALUE \"FileVersion\", \"{version}\"\n\
             \x20     VALUE \"InternalName\", \"xshell\"\n\
             \x20     VALUE \"LegalCopyright\", \"MIT License\"\n\
             \x20     VALUE \"OriginalFilename\", \"xshell.exe\"\n\
             \x20     VALUE \"ProductName\", \"XShell\"\n\
             \x20     VALUE \"ProductVersion\", \"{version}\"\n\
             \x20   END\n"
        ));
    }
    out
}

fn translation_pairs() -> String {
    DESCRIPTIONS
        .iter()
        .map(|(lang, _)| format!("0x{lang}, 1200"))
        .collect::<Vec<_>>()
        .join(", ")
}

/// 应用清单：视觉样式（comctl32 v6）+ 按显示器 DPI（PerMonitorV2）+ Win10/11 声明 + 不提升。
///
/// DPI 声明比代码里 `SetProcessDpiAwarenessContext` 更早生效：单实例提示框、首启
/// Data Root 选择框都弹在 `tao` 建事件循环之前，没有清单时会被系统 DPI 虚拟化（发虚）。
fn manifest_xml(version: &str) -> String {
    let (a, b, c, _) = version_tuple(version);
    format!(
        r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<assembly xmlns="urn:schemas-microsoft-com:asm.v1" manifestVersion="1.0">
  <assemblyIdentity type="win32" name="XShell.app" version="{a}.{b}.{c}.0" processorArchitecture="*"/>
  <dependency>
    <dependentAssembly>
      <assemblyIdentity type="win32" name="Microsoft.Windows.Common-Controls" version="6.0.0.0" processorArchitecture="*" publicKeyToken="6595b64144ccf1df" language="*"/>
    </dependentAssembly>
  </dependency>
  <trustInfo xmlns="urn:schemas-microsoft-com:asm.v3">
    <security>
      <requestedPrivileges>
        <requestedExecutionLevel level="asInvoker" uiAccess="false"/>
      </requestedPrivileges>
    </security>
  </trustInfo>
  <compatibility xmlns="urn:schemas-microsoft-com:compatibility.v1">
    <application>
      <supportedOS Id="{{1f676c76-80e1-4239-95bb-83d0f6d0da78}}"/>
      <supportedOS Id="{{8e0f7a12-bfb3-4fe8-b9a5-48fd50a15a9a}}"/>
    </application>
  </compatibility>
  <application xmlns="urn:schemas-microsoft-com:asm.v3">
    <windowsSettings>
      <dpiAware xmlns="http://schemas.microsoft.com/SMI/2005/WindowsSettings">true/pm</dpiAware>
      <dpiAwareness xmlns="http://schemas.microsoft.com/SMI/2016/WindowsSettings">PerMonitorV2</dpiAwareness>
      <longPathAware xmlns="http://schemas.microsoft.com/SMI/2016/WindowsSettings">true</longPathAware>
    </windowsSettings>
  </application>
</assembly>
"#
    )
}

fn env_or(key: &str, fallback: &str) -> String {
    std::env::var(key).unwrap_or_else(|_| fallback.to_string())
}

fn root() -> PathBuf {
    PathBuf::from(env_or("CARGO_MANIFEST_DIR", "."))
}
