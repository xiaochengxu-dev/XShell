//! 壳内核的数据模型（对应设计文档 §4 应用模型 / §5 目录数据模型 / §6 权限模型）。

use serde::{Deserialize, Serialize};

/// 产品名（窗口标题 / 关于页 / exe 的 VERSIONINFO 共用同一个名字）。
pub const APP_NAME: &str = "XShell";

/// 壳版本 = 发布版本。**单一真源是 `Cargo.toml` 的 `version`**，这里只是编译期抄一次。
///
/// 三个出口必须一致：`--version`、面板「关于」页、`sys.info.shell_version`；
/// manifest 的 `x_shell.min_shell_version` 门槛也按它比较（`version_ge` 是数值比较，
/// 所以应用里写 `"0.1"` 仍能被 `0.1.0` 满足）。
pub const SHELL_VERSION: &str = env!("CARGO_PKG_VERSION");

/// 基线权限（§6.1）：免审批，安装即得。
pub const BASELINE_PERMS: &[&str] = &["window.render", "fs.own", "kv"];

/// 期望权限清单（§6.2）：需声明 + 审批。
pub const REQUESTABLE_PERMS: &[(&str, &str)] = &[
    (
        "fs.dir.request",
        "申请创建并访问独立数据目录 shared/<slug>/",
    ),
    ("notify", "发送系统通知"),
    ("clipboard", "读写剪贴板"),
    ("window.frameless", "无边框窗口"),
    ("window.topmost", "窗口置顶"),
    ("net.proxy", "经壳代理发起网络请求（v0 占位）"),
];

/// App 注册表一行（§4.3）。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AppRecord {
    pub app_id: String,
    pub origin: String,
    pub start_url: String,
    pub name: String,
    /// 本地缓存的图标绝对路径（不为空则优先用于面板展示）。
    pub icon_path: Option<String>,
    /// 安装时的 manifest 原文快照。
    pub manifest_snapshot: String,
    /// 快照哈希，用于比对权限变更（§15-3）。
    pub manifest_hash: String,
    /// manifest 声明的权限上限。
    pub declared_perms: Vec<String>,
    pub created_at: i64,
}

/// 目录授权（§5.3）：统一原语 Directory Grant。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DirGrant {
    pub grant_id: String,
    pub app_id: String,
    /// 人类可读标签（shared/<slug> 的 slug；自有目录为 app_id）。
    pub label: String,
    /// 相对 Data Root 的路径，例如 `apps/<app_id>/data` 或 `shared/<slug>`。
    pub rel_path: String,
    /// "ro"（只读） | "rw"（读写）。
    pub mode: String,
    /// "own"（安装时自动授予） | "request"（申请并审批）。
    pub source: String,
}

/// 窗口偏好（§9.5 / §5.4）。宽高可漫游，坐标本机绑定。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WindowPref {
    pub app_id: String,
    pub width: u32,
    pub height: u32,
    pub x: Option<i32>,
    pub y: Option<i32>,
    pub topmost: bool,
    pub frameless: bool,
}

impl WindowPref {
    pub fn default_for(app_id: &str) -> Self {
        Self {
            app_id: app_id.to_string(),
            width: 1100,
            height: 760,
            x: None,
            y: None,
            topmost: false,
            frameless: false,
        }
    }
}

/// 安装 / 更新审批时用户指定的共享目录申请（§6.5-3）。
///
/// 只有 `fs.dir.request` 获批时才允许携带；目录由壳创建在 `<DataRoot>/shared/<slug>/`。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DirRequestSpec {
    pub slug: String,
    /// "rw"（默认） | "ro"。
    pub mode: String,
}

/// 面板中展示的 App 视图模型（合并注册表 + 运行态 + 权限计数）。
#[derive(Debug, Clone, Serialize)]
pub struct AppView {
    pub app_id: String,
    pub name: String,
    pub origin: String,
    pub icon: Option<String>,
    pub running: bool,
    pub granted_count: usize,
    pub declared_count: usize,
}

/// 单个权限的声明/批准状态（权限详情页用）。
#[derive(Debug, Clone, Serialize)]
pub struct PermView {
    pub perm: String,
    pub desc: String,
    pub baseline: bool,
    pub declared: bool,
    pub granted: bool,
}
