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
        Ok(())
    }
}

/// 判断给定路径是否位于 root 之内（按组件前缀比较，避免前缀字符串误判）。
pub fn is_within(root: &Path, candidate: &Path) -> bool {
    candidate.starts_with(root)
}
