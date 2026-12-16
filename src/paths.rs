//! 壳自持配置与 Data Root 布局（§5.1 / §10.1）。
//!
//! - 壳自身配置放在 `%APPDATA%\XShell\config.json`（与 Data Root 解耦，避免鸡生蛋问题）。
//! - Data Root 由用户在首次运行时选择，其内承载 `apps/`、`shared/`、`webview/`、`shell.db`。

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ShellConfig {
    /// 用户选定的 Data Root（绝对路径）。
    pub data_root: Option<PathBuf>,
    /// 托盘的弹出面板外观（尺寸 / 主题）。旧版本配置里没有该字段，按默认值处理。
    #[serde(default)]
    pub panel: PanelPref,
    /// 「开机自动启动」的期望状态：启动时据此同步 `HKCU\...\Run`（见 `autostart` 模块），
    /// 这样 exe 换了路径、或注册表被清理工具删掉，都能在下次启动时自愈。
    /// 旧版本配置里没有该字段，按「未开启」处理。
    #[serde(default)]
    pub autostart: bool,
    /// 自动快照设置；不进入备份/恢复（换机后保持关闭，需重新开启）。
    #[serde(default)]
    pub backup: BackupPref,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
#[serde(default)]
pub struct BackupPref {
    /// 是否开启自动快照。默认关闭。
    pub auto: bool,
    /// 自动快照间隔，单位小时；保存时收敛到 1..168。
    pub interval_hours: u32,
    /// 仅保留最近 N 份自动快照；手动/安全快照不自动删。
    pub keep: u32,
    /// 是否定时检查其他设备的新快照；只提示，不自动覆盖本机。
    pub sync_auto: bool,
}

impl Default for BackupPref {
    fn default() -> Self {
        Self {
            auto: false,
            interval_hours: 24,
            keep: 10,
            sync_auto: false,
        }
    }
}

impl BackupPref {
    pub fn sanitized(mut self) -> Self {
        self.interval_hours = self.interval_hours.clamp(1, 168);
        self.keep = self.keep.clamp(1, 100);
        self
    }
}

/// 面板主题偏好。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ThemePref {
    /// 跟随系统的浅色 / 深色设置。
    #[default]
    Auto,
    Dark,
    Light,
}

impl ThemePref {
    pub fn as_str(self) -> &'static str {
        match self {
            ThemePref::Auto => "auto",
            ThemePref::Dark => "dark",
            ThemePref::Light => "light",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "auto" => Some(ThemePref::Auto),
            "dark" => Some(ThemePref::Dark),
            "light" => Some(ThemePref::Light),
            _ => None,
        }
    }
}

/// 面板的默认 / 最小尺寸（逻辑像素，跨 DPI 漫游）。
pub const PANEL_DEFAULT_W: f64 = 400.0;
pub const PANEL_DEFAULT_H: f64 = 580.0;
pub const PANEL_MIN_W: f64 = 320.0;
pub const PANEL_MIN_H: f64 = 360.0;
pub const PANEL_MAX_W: f64 = 960.0;
pub const PANEL_MAX_H: f64 = 1200.0;

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
pub struct PanelPref {
    #[serde(default = "default_panel_w")]
    pub width: f64,
    #[serde(default = "default_panel_h")]
    pub height: f64,
    #[serde(default)]
    pub theme: ThemePref,
}

fn default_panel_w() -> f64 {
    PANEL_DEFAULT_W
}

fn default_panel_h() -> f64 {
    PANEL_DEFAULT_H
}

impl Default for PanelPref {
    fn default() -> Self {
        Self {
            width: PANEL_DEFAULT_W,
            height: PANEL_DEFAULT_H,
            theme: ThemePref::Auto,
        }
    }
}

impl PanelPref {
    /// 把来自配置 / 页面 / 拖动的尺寸收敛到合法区间（防御 NaN、0、离线手改）。
    pub fn sanitized(mut self) -> Self {
        self.width = sanitize_dim(self.width, PANEL_MIN_W, PANEL_MAX_W, PANEL_DEFAULT_W);
        self.height = sanitize_dim(self.height, PANEL_MIN_H, PANEL_MAX_H, PANEL_DEFAULT_H);
        self
    }
}

fn sanitize_dim(v: f64, min: f64, max: f64, fallback: f64) -> f64 {
    if !v.is_finite() || v <= 0.0 {
        return fallback;
    }
    v.clamp(min, max)
}

/// `%APPDATA%\XShell`。
pub fn config_dir() -> PathBuf {
    let base = std::env::var_os("APPDATA")
        .map(PathBuf::from)
        .or_else(|| {
            std::env::var_os("USERPROFILE").map(|p| PathBuf::from(p).join("AppData/Roaming"))
        })
        .unwrap_or_else(std::env::temp_dir);
    base.join("XShell")
}

pub fn config_path() -> PathBuf {
    config_dir().join("config.json")
}

pub fn load_config() -> ShellConfig {
    let p = config_path();
    match std::fs::read_to_string(&p) {
        Ok(s) => serde_json::from_str(&s).unwrap_or_default(),
        Err(_) => ShellConfig::default(),
    }
}

pub fn save_config(cfg: &ShellConfig) -> std::io::Result<()> {
    let dir = config_dir();
    std::fs::create_dir_all(&dir)?;
    let s = serde_json::to_string_pretty(cfg).unwrap_or_default();
    std::fs::write(dir.join("config.json"), s)
}

/// 建议的默认 Data Root：`%USERPROFILE%\XShellData`。
pub fn default_data_root() -> PathBuf {
    std::env::var_os("USERPROFILE")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir)
        .join("XShellData")
}

/// Data Root 的目录布局辅助。
#[derive(Debug, Clone)]
pub struct DataRoot {
    pub root: PathBuf,
}

impl DataRoot {
    pub fn new(root: PathBuf) -> Self {
        Self { root }
    }

    pub fn apps_dir(&self) -> PathBuf {
        self.root.join("apps")
    }

    pub fn shared_dir(&self) -> PathBuf {
        self.root.join("shared")
    }

    /// 每个 App 独立的 WebView2 数据目录（本机绑定，不可漫游，见 §5.4 / §10.2）。
    pub fn webview_dir(&self) -> PathBuf {
        self.root.join("webview")
    }

    pub fn shell_webview_dir(&self) -> PathBuf {
        self.webview_dir().join("_shell")
    }

    pub fn app_webview_dir(&self, app_id: &str) -> PathBuf {
        self.webview_dir().join(app_id)
    }

    pub fn app_dir(&self, app_id: &str) -> PathBuf {
        self.apps_dir().join(app_id)
    }

    /// App 私域数据目录（可漫游）。
    pub fn app_data_dir(&self, app_id: &str) -> PathBuf {
        self.app_dir(app_id).join("data")
    }

    pub fn app_tmp_dir(&self, app_id: &str) -> PathBuf {
        self.app_dir(app_id).join("tmp")
    }

    pub fn app_icon_path(&self, app_id: &str, ext: &str) -> PathBuf {
        self.app_dir(app_id).join(format!("icon.{ext}"))
    }

    pub fn shared_app_dir(&self, slug: &str) -> PathBuf {
        self.shared_dir().join(slug)
    }

    pub fn db_path(&self) -> PathBuf {
        self.root.join("shell.db")
    }

    /// 创建首次运行所需的骨架目录。
    pub fn init_layout(&self) -> std::io::Result<()> {
        std::fs::create_dir_all(self.apps_dir())?;
        std::fs::create_dir_all(self.shared_dir())?;
        std::fs::create_dir_all(self.webview_dir())?;
        std::fs::create_dir_all(self.plugins_dir())?;
        Ok(())
    }

    /// 共享插件目录：`<data_root>/plugins/<id>/`（bridge 0.5 起由壳校验落位，多个 App 只读共用）。
    pub fn plugins_dir(&self) -> PathBuf {
        self.root.join("plugins")
    }
}

/// 判断给定路径是否位于 root 之内（按组件前缀比较，避免前缀字符串误判）。
pub fn is_within(root: &Path, candidate: &Path) -> bool {
    candidate.starts_with(root)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn old_config_without_panel_section_still_loads() {
        let cfg: ShellConfig =
            serde_json::from_str(r#"{"data_root":"C:\\Users\\demo\\XShellData"}"#).unwrap();
        assert_eq!(cfg.panel.width, PANEL_DEFAULT_W);
        assert_eq!(cfg.panel.height, PANEL_DEFAULT_H);
        assert_eq!(cfg.panel.theme, ThemePref::Auto);
        // 引入开机自启之前的配置：默认不开启，不能因为加了字段就给自己写注册表。
        assert!(!cfg.autostart);
        // 自动快照默认关闭；旧配置没有该节时也一样。
        assert!(!cfg.backup.auto);
        assert_eq!(cfg.backup.interval_hours, 24);
        assert_eq!(cfg.backup.keep, 10);
    }

    #[test]
    fn autostart_pref_roundtrips() {
        let cfg = ShellConfig {
            data_root: None,
            panel: PanelPref::default(),
            autostart: true,
            backup: BackupPref::default(),
        };
        let s = serde_json::to_string(&cfg).unwrap();
        let back: ShellConfig = serde_json::from_str(&s).unwrap();
        assert!(back.autostart);
    }

    #[test]
    fn panel_pref_is_sanitized() {
        let p = PanelPref {
            width: f64::NAN,
            height: 99999.0,
            theme: ThemePref::Light,
        }
        .sanitized();
        assert_eq!(p.width, PANEL_DEFAULT_W);
        assert_eq!(p.height, PANEL_MAX_H);
        assert_eq!(p.theme, ThemePref::Light);

        let p = PanelPref {
            width: 10.0,
            height: 0.0,
            theme: ThemePref::Dark,
        }
        .sanitized();
        assert_eq!(p.width, PANEL_MIN_W);
        assert_eq!(p.height, PANEL_DEFAULT_H);
    }

    #[test]
    fn theme_pref_roundtrips() {
        for t in [ThemePref::Auto, ThemePref::Dark, ThemePref::Light] {
            assert_eq!(ThemePref::parse(t.as_str()), Some(t));
        }
        assert_eq!(ThemePref::parse("sepia"), None);
    }

    #[test]
    fn backup_pref_is_sanitized() {
        let p = BackupPref {
            auto: true,
            interval_hours: 0,
            keep: 999,
            sync_auto: true,
        }
        .sanitized();
        assert!(p.auto);
        assert!(p.sync_auto);
        assert_eq!(p.interval_hours, 1);
        assert_eq!(p.keep, 100);
    }
}
