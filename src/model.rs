//! 壳内核的数据模型（对应设计文档 §4 应用模型 / §5 目录数据模型 / §6 权限模型）。
//!
//! v0.2 增补（见 `docs/xshell-v0.2-能力契约.md`）：`BRIDGE_VERSION`、`CAPS` 能力注册表、
//! 外部目录 grant、媒体句柄、浮层窗口偏好、全局快捷键绑定。

use serde::{Deserialize, Serialize};

/// 产品名（窗口标题 / 关于页 / exe 的 VERSIONINFO 共用同一个名字）。
pub const APP_NAME: &str = "XShell";

/// 壳版本 = 发布版本。**单一真源是 `Cargo.toml` 的 `version`**，这里只是编译期抄一次。
///
/// 三个出口必须一致：`--version`、面板「关于」页、`sys.info.shell_version`；
/// manifest 的 `x_shell.min_shell_version` 门槛也按它比较（`version_ge` 是数值比较，
/// 所以应用里写 `"0.1"` 仍能被 `0.1.0` 满足）。
pub const SHELL_VERSION: &str = env!("CARGO_PKG_VERSION");

/// 桥协议版本（与发布版本**解耦**，见 `docs/xshell-v0.2-实施规划.md` ADR-2）。
///
/// 能力探测只看 `sys.info.caps`；`caps[].since` 用这里的语义。
pub const BRIDGE_VERSION: &str = "0.7";

/// 基线权限（§6.1）：免审批，安装即得。
pub const BASELINE_PERMS: &[&str] = &["window.render", "fs.own", "kv"];

/// 期望权限清单（§6.2 + v0.2 R1/R4/R10）：需声明 + 审批。
pub const REQUESTABLE_PERMS: &[(&str, &str)] = &[
    (
        "fs.dir.request",
        "申请创建并访问独立数据目录 shared/<slug>/",
    ),
    (
        "fs.dir.external",
        "访问你在壳里亲自选择的音乐/媒体文件夹（外部目录，不复制文件）",
    ),
    (
        "win.overlay",
        "创建一个始终置顶、可点击穿透的悬浮窗（用于桌面歌词）",
    ),
    (
        "hotkey.global",
        "注册系统级快捷键（仅在你打开应用时生效，可随时在壳里改键）",
    ),
    ("notify", "发送系统通知"),
    ("clipboard", "读写剪贴板"),
    ("window.frameless", "无边框窗口"),
    ("window.topmost", "窗口置顶"),
    (
        "net.fetch",
        "经壳发起文本/JSON 网络请求（仅清单声明的域名，可被壳审计）",
    ),
    (
        "net.download",
        "从网络下载音乐/视频/图片/PDF 到授权目录（来源、类型、大小与完整性均受检查）",
    ),
    (
        "svc.local",
        "运行该应用的专有插件（带本机进程）：清单声明、你确认后下载并校验 sha256；壳负责启动/停止与转发，端口由壳分配",
    ),
    (
        "pkg.read",
        "只读访问壳统一落位的共享插件（<data_root>/plugins/<id>/ 下的清单与代码；写盘与校验只由壳做）",
    ),
    (
        "pkg.install",
        "从 https 链接安装经过签名的插件包（壳负责下载、验签、sha256 与原子落位；默认不启用）",
    ),
    (
        "storage",
        "用壳内置的云存储保存本应用的配置 / 小状态（只访问本应用命名空间；凭据与桶由壳面板绑定）",
    ),
];

/// 一个能力描述：名称、引入的桥版本、所需权限（`None` 表示会话内即可用）。
#[derive(Debug, Clone, Copy)]
pub struct CapDescriptor {
    pub name: &'static str,
    pub since: &'static str,
    pub perm: Option<&'static str>,
}

/// 能力注册表：`sys.info.caps`、`perm_for_cap`、面板能力区**都从这里派生**（单一真源）。
///
/// 顺序只影响面板展示，不影响语义。新增能力必须同时改这里与契约文档。
pub const CAPS: &[CapDescriptor] = &[
    // ---- bridge 0.1 ----
    CapDescriptor {
        name: "sys.info",
        since: "0.1",
        perm: None,
    },
    CapDescriptor {
        name: "fs.dirs",
        since: "0.1",
        perm: Some("fs.own"),
    },
    CapDescriptor {
        name: "fs.list",
        since: "0.1",
        perm: Some("fs.own"),
    },
    CapDescriptor {
        name: "fs.read",
        since: "0.1",
        perm: Some("fs.own"),
    },
    CapDescriptor {
        name: "fs.write",
        since: "0.1",
        perm: Some("fs.own"),
    },
    CapDescriptor {
        name: "fs.mkdir",
        since: "0.1",
        perm: Some("fs.own"),
    },
    CapDescriptor {
        name: "fs.remove",
        since: "0.1",
        perm: Some("fs.own"),
    },
    CapDescriptor {
        name: "fs.stat",
        since: "0.1",
        perm: Some("fs.own"),
    },
    CapDescriptor {
        name: "fs.dir.request",
        since: "0.1",
        perm: Some("fs.dir.request"),
    },
    // ---- bridge 0.2 ----
    CapDescriptor {
        name: "fs.dir.pick",
        since: "0.2",
        perm: Some("fs.dir.external"),
    },
    CapDescriptor {
        name: "fs.readRange",
        since: "0.2",
        perm: Some("fs.own"),
    },
    CapDescriptor {
        name: "media.open",
        since: "0.2",
        perm: Some("fs.own"),
    },
    CapDescriptor {
        name: "media.openUrl",
        since: "0.7",
        perm: Some("net.fetch"),
    },
    CapDescriptor {
        name: "media.close",
        since: "0.2",
        perm: Some("fs.own"),
    },
    CapDescriptor {
        name: "win.chrome",
        since: "0.2",
        perm: Some("window.frameless"),
    },
    CapDescriptor {
        name: "win.create",
        since: "0.2",
        perm: Some("win.overlay"),
    },
    CapDescriptor {
        name: "win.set",
        since: "0.2",
        perm: Some("win.overlay"),
    },
    CapDescriptor {
        name: "win.close",
        since: "0.2",
        perm: Some("win.overlay"),
    },
    CapDescriptor {
        name: "win.list",
        since: "0.2",
        perm: Some("win.overlay"),
    },
    CapDescriptor {
        name: "ev.publish",
        since: "0.2",
        perm: None,
    },
    CapDescriptor {
        name: "hotkey.bind",
        since: "0.2",
        perm: Some("hotkey.global"),
    },
    CapDescriptor {
        name: "hotkey.list",
        since: "0.2",
        perm: Some("hotkey.global"),
    },
    CapDescriptor {
        name: "hotkey.unbind",
        since: "0.2",
        perm: Some("hotkey.global"),
    },
    // ---- bridge 0.3 ----
    CapDescriptor {
        name: "net.fetch",
        since: "0.3",
        perm: Some("net.fetch"),
    },
    CapDescriptor {
        name: "net.download",
        since: "0.3",
        perm: Some("net.download"),
    },
    CapDescriptor {
        name: "net.download.cancel",
        since: "0.3",
        perm: Some("net.download"),
    },
    CapDescriptor {
        name: "net.download.pause",
        since: "0.3",
        perm: Some("net.download"),
    },
    CapDescriptor {
        name: "net.download.status",
        since: "0.3",
        perm: Some("net.download"),
    },
    CapDescriptor {
        name: "net.download.list",
        since: "0.3",
        perm: Some("net.download"),
    },
    // 任一 net.* 权限即可；具体检查在 main::net_host_request（CAPS 只能描述单一权限）。
    CapDescriptor {
        name: "net.hosts.request",
        since: "0.3",
        perm: None,
    },
    // 下载类型申请：需要 net.download；具体检查在 main::net_type_request。
    CapDescriptor {
        name: "net.types.request",
        since: "0.3",
        perm: None,
    },
    // ---- bridge 0.4：应用自带扩展（本地服务：壳只做开关与转发）----
    CapDescriptor {
        name: "svc.install",
        since: "0.4",
        perm: Some("svc.local"),
    },
    CapDescriptor {
        name: "svc.start",
        since: "0.4",
        perm: Some("svc.local"),
    },
    CapDescriptor {
        name: "svc.stop",
        since: "0.4",
        perm: Some("svc.local"),
    },
    CapDescriptor {
        name: "svc.status",
        since: "0.4",
        perm: Some("svc.local"),
    },
    CapDescriptor {
        name: "svc.forget",
        since: "0.4",
        perm: Some("svc.local"),
    },
    // ---- bridge 0.5：svc.localhost 可被页面直连 + 声明式安装 ----
    CapDescriptor {
        name: "svc.list",
        since: "0.5",
        perm: Some("svc.local"),
    },
    // ---- bridge 0.5：共享插件只读通道（写盘/校验只由壳做）----
    CapDescriptor {
        name: "pkg.list",
        since: "0.5",
        perm: Some("pkg.read"),
    },
    CapDescriptor {
        name: "pkg.read",
        since: "0.5",
        perm: Some("pkg.read"),
    },
    CapDescriptor {
        name: "pkg.install",
        since: "0.5",
        perm: Some("pkg.install"),
    },
    CapDescriptor {
        name: "pkg.catalog",
        since: "0.5",
        perm: Some("pkg.read"),
    },
    // ---- bridge 0.6：壳内置 COS 的对象存储 ----
    CapDescriptor {
        name: "storage.info",
        since: "0.6",
        perm: Some("storage"),
    },
    CapDescriptor {
        name: "storage.list",
        since: "0.6",
        perm: Some("storage"),
    },
    CapDescriptor {
        name: "storage.read",
        since: "0.6",
        perm: Some("storage"),
    },
    CapDescriptor {
        name: "storage.write",
        since: "0.6",
        perm: Some("storage"),
    },
    CapDescriptor {
        name: "storage.remove",
        since: "0.6",
        perm: Some("storage"),
    },
    // ---- bridge 0.6：App 报告随版本发布的 L1 插件清单（只记元数据，不装/不执行） ----
    CapDescriptor {
        name: "plugin.report",
        since: "0.6",
        perm: None,
    },
    // ---- bridge 0.9：页面级用户凭据（值在 Windows 凭据管理器；页面无读取能力）----
    CapDescriptor {
        name: "credential.save",
        since: "0.7",
        perm: None,
    },
    CapDescriptor {
        name: "credential.list",
        since: "0.7",
        perm: None,
    },
    CapDescriptor {
        name: "credential.patch",
        since: "0.7",
        perm: None,
    },
    CapDescriptor {
        name: "credential.delete",
        since: "0.7",
        perm: None,
    },
    CapDescriptor {
        name: "credential.request",
        since: "0.7",
        perm: Some("net.fetch"),
    },
    CapDescriptor {
        name: "credential.encrypt",
        since: "0.7",
        perm: None,
    },
    CapDescriptor {
        name: "credential.decrypt",
        since: "0.7",
        perm: None,
    },
];

/// 一个权限族：面板「权限详情」按域分组展示用的标签。
///
/// **只影响展示，不参与授权语义**：授权仍是 `perm_grants` 里的逐条记录，
/// 族不是新的授权单位；开关仍然逐项操作，族只负责分组与「已生效 n/m」计数。
#[derive(Debug, Clone, Copy)]
pub struct PermFamily {
    pub id: &'static str,
    pub label: &'static str,
}

/// 族的展示顺序 = 这里的顺序；面板据此渲染分组，不依赖 `CAPS` 或权限表的书写顺序。
pub const PERM_FAMILIES: &[PermFamily] = &[
    PermFamily {
        id: "file",
        label: "文件与目录",
    },
    PermFamily {
        id: "window",
        label: "窗口与浮层",
    },
    PermFamily {
        id: "net",
        label: "网络",
    },
    PermFamily {
        id: "input",
        label: "快捷键",
    },
    PermFamily {
        id: "system",
        label: "系统（通知 / 剪贴板）",
    },
    PermFamily {
        id: "svc",
        label: "插件（本机进程）",
    },
    PermFamily {
        id: "plugin",
        label: "插件包",
    },
    PermFamily {
        id: "storage",
        label: "壳内置存储",
    },
];

/// 未登记族的兜底分组：新增权限忘了登记时仍然出现在面板上，不会静默消失。
pub const FAMILY_OTHER: &str = "other";

/// 权限 → 族。**显式 match**，不按 `.` 前缀猜：`window.*` 与 `win.*` 是同一域、
/// `notify`/`clipboard` 没有前缀，前缀推断会随命名漂移而悄悄错组。
pub fn family_of(perm: &str) -> &'static str {
    match perm {
        // 基线 fs.own 与两个申请型目录权限同属「文件」。
        "fs.own" | "fs.dir.request" | "fs.dir.external" => "file",
        // window.render / window.frameless / window.topmost（文档 §6.2 命名）
        // 与 win.overlay（能力名前缀）同域，必须同组。
        "window.render" | "win.overlay" | "window.frameless" | "window.topmost" => "window",
        "net.fetch" | "net.download" => "net",
        "hotkey.global" => "input",
        "kv" | "notify" | "clipboard" => "system",
        "svc.local" => "svc",
        "pkg.read" | "pkg.install" => "plugin",
        "storage" => "storage",
        _ => FAMILY_OTHER,
    }
}

/// 族 id → 展示名；未知族一律给「其他」。
pub fn family_label(id: &str) -> &'static str {
    PERM_FAMILIES
        .iter()
        .find(|f| f.id == id)
        .map(|f| f.label)
        .unwrap_or("其他")
}

/// 能力 → 所需权限（None = 会话内即可）。
pub fn perm_for_cap(cap: &str) -> Option<&'static str> {
    CAPS.iter().find(|c| c.name == cap).and_then(|c| c.perm)
}

/// 能力是否被本版壳实现（`sys.info.caps` 的白名单来源）。
pub fn cap_known(cap: &str) -> bool {
    CAPS.iter().any(|c| c.name == cap)
}

/// App 注册表一行（§4.3）。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AppRecord {
    pub app_id: String,
    pub origin: String,
    pub start_url: String,
    pub name: String,
    /// manifest 的 `short_name`（PWA 里给主屏图标用的短名）。磁贴优先用它，
    /// 窗口标题仍用 `name`；没声明时为空。
    pub short_name: Option<String>,
    /// 本地缓存的图标绝对路径（不为空则优先用于面板展示）。
    pub icon_path: Option<String>,
    /// 安装时的 manifest 原文快照。
    pub manifest_snapshot: String,
    /// 快照哈希，用于比对权限变更（§15-3）。
    pub manifest_hash: String,
    /// manifest 声明的权限上限。
    pub declared_perms: Vec<String>,
    /// manifest `x_shell.net.hosts` 声明的出网白名单（静态）。
    pub declared_hosts: Vec<String>,
    pub created_at: i64,
}

/// 目录授权（§5.3）：统一原语 Directory Grant。
///
/// v0.2 起支持外部目录：`root_kind = "external"` 时以 `host_root` 为根，
/// `rel_path` 固定为空串；`host_root` **绝不**经 App 桥回传（只有壳本地页可见）。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DirGrant {
    pub grant_id: String,
    pub app_id: String,
    /// 人类可读标签（shared/<slug> 的 slug；自有目录为 app_id；外部目录默认目录名）。
    pub label: String,
    /// 相对 Data Root 的路径，如 `apps/<app_id>/data` / `shared/<slug>`；外部目录为空串。
    pub rel_path: String,
    /// "ro"（只读） | "rw"（读写）。
    pub mode: String,
    /// "own"（安装时自动） | "request"（申请并审批） | "external"（用户亲自选择）。
    pub source: String,
    /// "data_root" | "external"。
    pub root_kind: String,
    /// 外部目录的绝对路径（仅壳内可见）。
    pub host_root: Option<String>,
}

impl DirGrant {
    /// 自有目录：`apps/<app_id>/data`（rw，安装时自动）。
    pub fn own(app_id: &str) -> Self {
        Self {
            grant_id: crate::util::new_token(),
            app_id: app_id.to_string(),
            label: app_id.to_string(),
            rel_path: format!("apps/{app_id}/data"),
            mode: "rw".into(),
            source: "own".into(),
            root_kind: "data_root".into(),
            host_root: None,
        }
    }

    /// 申请型共享目录：`shared/<slug>`。
    pub fn shared(app_id: &str, slug: &str, mode: &str) -> Self {
        Self {
            grant_id: crate::util::new_token(),
            app_id: app_id.to_string(),
            label: slug.to_string(),
            rel_path: format!("shared/{slug}"),
            mode: mode.to_string(),
            source: "request".into(),
            root_kind: "data_root".into(),
            host_root: None,
        }
    }

    /// 外部目录（用户在壳里用系统目录框亲自选择）。
    pub fn external(app_id: &str, label: &str, host_root: &str, mode: &str) -> Self {
        Self {
            grant_id: crate::util::new_token(),
            app_id: app_id.to_string(),
            label: label.to_string(),
            rel_path: String::new(),
            mode: mode.to_string(),
            source: "external".into(),
            root_kind: "external".into(),
            host_root: Some(host_root.to_string()),
        }
    }

    pub fn is_external(&self) -> bool {
        self.root_kind == "external"
    }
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

/// 浮层窗口偏好（R4）：按 `(app_id, name)` 记忆位置与样式开关。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OverlayPref {
    pub app_id: String,
    pub name: String,
    pub x: Option<i32>,
    pub y: Option<i32>,
    pub width: u32,
    pub height: u32,
    pub topmost: bool,
    pub click_through: bool,
    pub visible: bool,
}

impl OverlayPref {
    pub fn new(app_id: &str, name: &str) -> Self {
        Self {
            app_id: app_id.to_string(),
            name: name.to_string(),
            x: None,
            y: None,
            width: 480,
            height: 160,
            topmost: false,
            click_through: false,
            visible: true,
        }
    }
}

/// 媒体句柄（R3）：`media.open` 换来的可播放 URL 的生命周期记录。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MediaHandle {
    pub media_id: String,
    pub app_id: String,
    pub grant_id: String,
    pub rel_path: String,
    pub mime: String,
    pub size: i64,
    pub created_at: i64,
    pub expires_at: i64,
}

/// 远程媒体句柄：存 URL/headers 模板与 token→凭据字段的引用，不存凭据值。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RemoteMedia {
    pub media_id: String,
    pub app_id: String,
    pub url: String,
    pub headers: String,
    pub replace: String,
    pub mime: String,
    pub created_at: i64,
    pub expires_at: i64,
}

/// 全局快捷键绑定（R10）。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HotkeyBinding {
    pub binding_id: String,
    pub app_id: String,
    /// 归一化后的组合，如 `Ctrl+Alt+Space`。
    pub accelerator: String,
    /// 动作词（`play_pause` 等），壳不理解语义，只搬运。
    pub action: String,
    pub title: Option<String>,
    pub enabled: bool,
}

impl HotkeyBinding {
    pub fn new(app_id: &str, accelerator: &str, action: &str, title: Option<String>) -> Self {
        Self {
            binding_id: crate::util::new_token(),
            app_id: app_id.to_string(),
            accelerator: accelerator.to_string(),
            action: action.to_string(),
            title,
            enabled: true,
        }
    }
}

/// 用户运行时批准的主机（`net.hosts.request`，R-N1）。
///
/// 与 manifest 的静态 hosts 分表存放：私有实例地址不能进公开清单，
/// 只能由用户在看到确认框后逐条批准。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NetHost {
    pub app_id: String,
    /// 小写、IDN 归一后的主机名；IP 字面量允许（IPv6 不带方括号）。
    pub host: String,
    pub port: u16,
    /// `"https"` | `"http"`。
    pub scheme: String,
    pub approved_at: i64,
}

/// 一次下载的记录（面板历史 + 重启清理 + 卸载级联）。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DownloadRecord {
    pub download_id: String,
    pub app_id: String,
    pub grant_id: String,
    /// 最终相对路径。
    pub rel_path: String,
    /// `.part` 临时文件的相对路径（重启清理用）。
    pub tmp_rel: Option<String>,
    pub url_host: String,
    /// 截断 120 字符、不含 query。
    pub url_path: String,
    /// `running` | `done` | `failed` | `cancelled` | `interrupted`
    pub status: String,
    pub kind: Option<String>,
    pub mime: Option<String>,
    pub size: Option<i64>,
    pub sha256: Option<String>,
    pub error: Option<String>,
    /// 续传起点（本次从第几个字节开始写）。
    pub resume_from: i64,
    /// 服务端声明的总大小（首次进度/完成时回填，续传校验用）。
    pub total_size: Option<i64>,
    pub etag: Option<String>,
    pub last_modified: Option<String>,
    pub created_at: i64,
    pub finished_at: Option<i64>,
}

/// 用户运行时批准的下载类型（`net.types.request`）。
///
/// `kind` 取值：`archive` / `other` / `*`（`*` = 任意非可执行文件）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NetType {
    pub app_id: String,
    pub kind: String,
    pub approved_at: i64,
}

/// 壳内置 COS 给某个 App 的存储绑定（v0.9）。
///
/// 只存凭据档案 id 与桶/地域，**不存密钥值**；值仍只在 Windows 凭据管理器里。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StorageBinding {
    pub app_id: String,
    pub profile_id: String,
    pub bucket: String,
    pub region: String,
    pub enabled: bool,
    pub updated_at: i64,
}

/// v0.9.1：App 对壳 COS 默认连接的覆盖，只存连接 id。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct StorageOverride {
    pub app_id: String,
    pub connection_id: String,
    pub enabled: bool,
    pub updated_at: i64,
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
    /// 磁贴显示名：`short_name` 优先（同上），没声明则退回 `name`。
    pub label: String,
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
    /// 所属权限族 id（`family_of` 派生，只用于面板分组）。
    pub family: String,
    pub baseline: bool,
    pub declared: bool,
    pub granted: bool,
}

/// 面板里的目录授权视图（含绝对路径；**只在壳本地页出现**）。
#[derive(Debug, Clone, Serialize)]
pub struct DirGrantView {
    pub grant_id: String,
    pub label: String,
    pub mode: String,
    pub source: String,
    pub root_kind: String,
    pub display_path: String,
    pub stale: bool,
}

impl DirGrantView {
    pub fn from_grant(g: &DirGrant, data_root: &std::path::Path) -> Self {
        let (display_path, stale) = if g.is_external() {
            match g.host_root.as_deref() {
                Some(p) => {
                    let stale = !std::path::Path::new(p).is_dir();
                    (p.to_string(), stale)
                }
                None => (String::new(), true),
            }
        } else {
            (
                data_root.join(&g.rel_path).to_string_lossy().to_string(),
                false,
            )
        };
        Self {
            grant_id: g.grant_id.clone(),
            label: g.label.clone(),
            mode: g.mode.clone(),
            source: g.source.clone(),
            root_kind: g.root_kind.clone(),
            display_path,
            stale,
        }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use super::*;

    /// 任何已知权限都必须能归族，否则面板上会出现一个没名字的「其他」组。
    #[test]
    fn every_known_perm_has_a_declared_family() {
        let ids: HashSet<&str> = PERM_FAMILIES.iter().map(|f| f.id).collect();
        for p in BASELINE_PERMS {
            let fam = family_of(p);
            assert_ne!(fam, FAMILY_OTHER, "基线权限缺族: {p}");
            assert!(ids.contains(fam), "族未登记: {p} -> {fam}");
        }
        for (p, _) in REQUESTABLE_PERMS {
            let fam = family_of(p);
            assert_ne!(fam, FAMILY_OTHER, "期望权限缺族: {p}");
            assert!(ids.contains(fam), "族未登记: {p} -> {fam}");
        }
    }

    #[test]
    fn family_table_ids_are_unique_and_labelled() {
        let mut seen = HashSet::new();
        for f in PERM_FAMILIES {
            assert!(seen.insert(f.id), "族 id 重复: {}", f.id);
            assert!(!f.label.is_empty(), "族缺展示名: {}", f.id);
            assert_eq!(
                family_label(f.id),
                f.label,
                "family_label 与表不一致: {}",
                f.id
            );
        }
    }

    /// 同一域的两套前缀（`win.*` 与 `window.*`）必须落在同一组。
    #[test]
    fn win_and_window_prefixes_share_a_family() {
        assert_eq!(family_of("win.overlay"), family_of("window.frameless"));
        assert_eq!(family_of("win.overlay"), family_of("window.topmost"));
    }

    #[test]
    fn family_label_falls_back_to_other() {
        assert_eq!(family_of("future.cap"), FAMILY_OTHER);
        assert_eq!(family_label(FAMILY_OTHER), "其他");
    }
}
