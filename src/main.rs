//! XShell v0 —— Windows 桌面端「远程 PWA 应用壳」。
//!
//! 定位（§1.2）：专注远程 PWA 的宿主 + 跨源可信能力桥 + 托盘启动器。
//!
//! 本文件负责：托盘与弹出面板、单 App 窗口托管、桥 IPC 分发、导航劫持守卫，
//! 以及 §7.3 校验链中依赖运行态的三项（token 合法 / origin 匹配 / 窗口实例匹配）。

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]
#![recursion_limit = "256"]

mod audit;
mod autostart;
mod backup;
mod bridge;
mod build_info;
mod capability;
mod console;
mod core;
mod cos;
mod cos_gateway;
mod credstore;
mod db;
mod hotkey;
mod icon;
mod ipc;
mod layout;
mod manifest;
mod media;
mod model;
mod net;
mod overlay;
mod page_crypto;
mod page_secrets;
mod panel;
mod paths;
mod pkg;
mod protocol;
mod secrets;
mod service;
mod sign;
mod svcinstall;
mod svcproxy;
#[cfg(windows)]
mod svcproxy_webview;
mod svcsession;
mod update;
mod util;

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::atomic::{AtomicIsize, AtomicU8, Ordering};
use std::sync::{Arc, RwLock};
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use tao::dpi::{LogicalSize, PhysicalPosition, PhysicalSize};
use tao::event::{Event, WindowEvent};
use tao::event_loop::{ControlFlow, EventLoopBuilder, EventLoopProxy, EventLoopWindowTarget};
use tao::platform::windows::{
    EventLoopBuilderExtWindows, WindowBuilderExtWindows, WindowExtWindows,
};
use tao::window::{ResizeDirection, Window, WindowBuilder, WindowId};
use tray_icon::menu::{CheckMenuItem, ContextMenu, Menu, MenuEvent, MenuItem, PredefinedMenuItem};
use tray_icon::{MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent};
use wry::{
    PermissionKind, PermissionResponse, Theme as WebTheme, WebContext, WebView, WebViewBuilder,
    WebViewBuilderExtWindows, WebViewExtWindows,
};

use crate::capability::CapError;
use crate::core::Core;
use crate::hotkey::HotkeyManager;
use crate::media::MediaCtx;
use crate::model::{
    DirRequestSpec, DownloadRecord, FAMILY_OTHER, HotkeyBinding, OverlayPref, PERM_FAMILIES,
    REQUESTABLE_PERMS, WindowPref, family_label,
};
use crate::net::{DownloadSpec, Expected, NetPolicy, Overwrite};
use crate::paths::{DataRoot, PANEL_MIN_H, PANEL_MIN_W, PanelPref, ThemePref};

/// 面板隐藏原因：`Focus` 用来识别「点托盘图标时窗口先失焦」的时序。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum HideReason {
    Focus,
    Close,
    Programmatic,
}

/// 一次拖拽改变尺寸的会话（物理像素坐标）。
#[derive(Clone, Copy)]
struct ResizeSession {
    dir: layout::ResizeDir,
    start: layout::Rect,
}

/// 一次安装 / 更新审批最多允许申请几个共享目录。
const MAX_DIR_REQUESTS: usize = 8;

/// `pkg.read` 单文件上限：插件只有 plugin.json / main.js，512 KiB 足够且挡住误用。
const PKG_FILE_MAX_BYTES: u64 = 512 * 1024;

/// 同一 App 的浮层窗口上限（契约 R4）。
const MAX_OVERLAYS_PER_APP: usize = 2;

/// `win.set` / `win.chrome set_size` 运行期改尺寸的边界（逻辑像素，与 `win.create` 的
/// `apply_overlay_opts` 同口径；防止 App 把窗口缩成 0 或撑爆屏幕）。
const MIN_OVERLAY_W: i64 = 80;
const MIN_OVERLAY_H: i64 = 40;
const MAX_OVERLAY_SIDE: i64 = 4000;

/// 主窗口改尺寸的边界：音匣的迷你播放器就是主窗，最窄 360×560，留一点余量不再用
/// `with_min_inner_size` 卡住它。
const MIN_MAIN_W: i64 = 320;
const MIN_MAIN_H: i64 = 240;
const MAX_MAIN_SIDE: i64 = 10000;
/// 同一 App 的全局快捷键上限（契约 R10）。
const MAX_HOTKEYS_PER_APP: i64 = 8;

/// `ev.publish` 单次 payload 上限（64KB，契约 R5）。
const MAX_EVENT_BYTES: usize = 64 * 1024;

/// `ev.publish` 的节流窗口（≈30 次/秒；超出按 topic 合并为最后一次）。
const EVENT_THROTTLE_MS: u128 = 33;

/// 启动后多久做第一次 manifest 更新检查（留给用户开应用的时间，别在启动瞬间打网络）。
const UPDATE_FIRST_DELAY: std::time::Duration = std::time::Duration::from_secs(5 * 60);
/// 自更新首次检查延迟（比应用清单检查更保守：先让启动稳定）。
const SELF_UPDATE_FIRST_DELAY: std::time::Duration = std::time::Duration::from_secs(3 * 60);
/// 之后的检查间隔。
const UPDATE_INTERVAL: std::time::Duration = std::time::Duration::from_secs(24 * 3600);
/// 自动快照调度首次检查延迟（启动后）。
const BACKUP_TICK_FIRST_DELAY: std::time::Duration = std::time::Duration::from_secs(60);
/// 自动快照调度检查间隔；真正的“是否到点”由设置里的 interval_hours 决定。
const BACKUP_TICK_INTERVAL: std::time::Duration = std::time::Duration::from_secs(30 * 60);
/// 同一 App 两次检查的最小间隔（与 `UPDATE_INTERVAL` 对应，单位毫秒）。
const UPDATE_CHECK_INTERVAL_MS: i64 = 24 * 3600 * 1000;

/// 跨线程投递到事件循环的用户事件。
enum UserEvent {
    Tray(TrayIconEvent),
    Menu(MenuEvent),
    /// App 窗口的桥调用（携带发送方文档 URL 以便 origin 校验）。
    ///
    /// 用 `(app_id, window_key)` 标识来源窗口，而不是 tao 的 `WindowId`：
    /// webview 的 ipc 闭包在窗口建好之前就要创建，拿不到 id（也没有 IPC 线程安全的 WindowId）。
    AppIpc {
        app_id: String,
        window_key: String,
        url: String,
        body: String,
    },
    /// 壳本地页的命令。
    PanelIpc {
        body: String,
    },
    /// 安装用的 manifest（含图标）异步拉取完成。
    InstallFetched {
        /// 发起时的请求号，用于丢弃重叠/已取消请求的迟到回包。
        req: String,
        result: Box<Result<PendingInstall, String>>,
    },
    /// 更新检测：既有 App 的 manifest 拉取完成。
    UpdateFetched {
        app_id: String,
        result: Box<Result<PendingInstall, String>>,
    },
    /// 定时器：该做一次 manifest 更新检查了（启动 5 分钟后 + 每 24h）。
    UpdateTick,
    /// 导航守卫拦截到跨源跳转（§8.3）。
    NavBlocked {
        app_id: String,
        url: String,
    },
    /// 用户选完外部目录（R1 `fs.dir.pick` 的异步回包）。
    DirPicked {
        app_id: String,
        call_id: String,
        /// `None` = 用户取消。
        path: Option<String>,
    },
    /// 插件下载 + 确认结果（v0.5 `svc.install` 的异步回包）。
    SvcPicked {
        app_id: String,
        call_id: String,
        /// `Err` = 下载/校验失败；`Ok(exe)` = 已确认。
        picked: Result<String, String>,
    },
    /// 扩展启动完成（v0.4 `svc.start` 的异步回包）。
    SvcStarted {
        app_id: String,
        window_key: String,
        call_id: String,
        result: Box<Result<Value, CapError>>,
    },
    /// 插件包安装完成（P2 `pkg.install` 的异步回包）。
    PkgInstalled {
        app_id: String,
        window_key: String,
        call_id: String,
        result: Box<Result<Value, CapError>>,
    },
    /// 插件目录拉取 + 验签完成（P2 `pkg.catalog` 的异步回包）。
    PkgCatalog {
        app_id: String,
        window_key: String,
        call_id: String,
        result: Box<Result<Value, CapError>>,
    },
    /// 壳内置 COS 的 App 存储操作完成（v0.9 `storage.*` 的异步回包）。
    StorageDone {
        app_id: String,
        window_key: String,
        call_id: String,
        cap: String,
        profile_id: String,
        /// 审计摘要（key / prefix / 大小），不含对象内容。
        args: Value,
        result: Box<Result<Value, CapError>>,
    },
    /// 外部拉起：浏览器 / 脚本通过 `xshell://` 或 `--url` 送进来的安装链接。
    ExternalUrl {
        raw: String,
    },
    /// 自更新定时检查（启动后一次 + 每 24h）。
    SelfUpdateTick,
    /// 自动快照调度（启动后一次 + 每 30 分钟检查）。
    BackupTick,
    /// 自更新清单检查结果（`manual` = 用户主动点的「检查更新」）。
    SelfUpdateChecked {
        manual: bool,
        result: Box<Result<Option<update::Manifest>, String>>,
    },
    /// 自更新下载 + 校验结果。
    SelfUpdateDownloaded {
        result: Box<Result<std::path::PathBuf, String>>,
    },
    /// 全局快捷键触发（R10）：`id` 是 `RegisterHotKey` 的 id。
    Hotkey(i32),
    /// `net.fetch` 完成（v0.3）。
    NetFetched {
        app_id: String,
        window_key: String,
        call_id: String,
        host: String,
        path: String,
        result: Box<Result<Value, CapError>>,
    },
    /// `credential.request` 完成（v0.9 / bridge 0.7）。
    CredentialFetched {
        app_id: String,
        window_key: String,
        call_id: String,
        credential_id: String,
        host: String,
        path: String,
        result: Box<Result<Value, CapError>>,
    },
    /// 下载进度（壳侧合并 200ms 后转发给页面）。
    DownloadProgress {
        app_id: String,
        window_key: String,
        download_id: String,
        received: u64,
        total: u64,
    },
    /// 下载完成（成功 / 失败）。
    DownloadDone {
        app_id: String,
        window_key: String,
        call_id: String,
        download_id: String,
        result: Box<Result<net::DownloadOutcome, CapError>>,
    },
    /// 用户对 `net.hosts.request` 的确认结果。
    HostApproved {
        app_id: String,
        window_key: String,
        call_id: String,
        host: String,
        port: u16,
        scheme: String,
        approved: bool,
    },
    /// 用户对 `net.types.request` 的确认结果。
    TypeApproved {
        app_id: String,
        window_key: String,
        call_id: String,
        kind: String,
        approved: bool,
    },
    /// 页面自己发起的下载被壳拦截（wry `DownloadStarting`）。
    PageDownloadDenied {
        app_id: String,
        url: String,
    },
}

/// 待审批的安装 / 更新。
struct PendingInstall {
    manifest: manifest::FetchedManifest,
    icon: Option<(Vec<u8>, String)>,
    mode: PendingMode,
}

enum PendingMode {
    Install,
    /// 已安装 App 的 manifest 变更，需要再次审批（§15-3）。
    Update {
        app_id: String,
    },
}

/// 一个受壳托管的 App 窗口。
///
/// 字段顺序即析构顺序：先释放 WebView，再释放窗口与 WebContext。
struct AppWindow {
    webview: WebView,
    window: Window,
    #[allow(dead_code)]
    ctx: WebContext,
    token: String,
    size: PhysicalSize<u32>,
    pos: PhysicalPosition<i32>,
    /// 供 WebView2 权限处理器实时查询的授权集合（撤销即时生效）。
    perms: Arc<RwLock<HashSet<String>>>,
    /// 是否已就导航拦截提示过用户。
    nav_alerted: bool,
    /// 最近一次已知的最大化状态；`Resized` 里发现变化就推 `win.state`，
    /// 让无边框页面能把「最大化」图标换成「还原」。
    maximized: bool,
}

/// 一个浮层窗口（R4）：桌面歌词这类「第二个窗口」。
struct OverlayWindow {
    app_id: String,
    name: String,
    webview: WebView,
    window: Window,
    token: String,
    click_through: bool,
    topmost: bool,
    visible: bool,
    /// 建窗时的 `skip_taskbar`（决定运行期改样式后要不要补回 `WS_EX_TOOLWINDOW`）。
    skip_taskbar: bool,
}

/// 一次进行中的 `fs.dir.pick`（同一 App 同时只允许一个）。
struct PendingPick {
    app_id: String,
    window_key: String,
    call_id: String,
    mode: String,
    label: String,
}

/// 一次进行中的 `svc.install`（下载 + 确认；同一 App 同时只允许一个）。
struct PendingSvc {
    app_id: String,
    window_key: String,
    call_id: String,
    /// bridge 0.5：启动参数、artifact 与健康检查都来自这份声明。
    decl: manifest::SvcDecl,
}

/// 一次进行中的下载（v0.3）：只保留取消句柄与占用键。
struct DownloadHandle {
    app_id: String,
    grant_id: String,
    rel: String,
    stop: Arc<AtomicU8>,
}

/// 一次待确认的 `net.hosts.request`（同一 App 同时只允许一个）。
struct PendingHostReq {
    app_id: String,
    window_key: String,
    call_id: String,
    host: String,
    port: u16,
    scheme: String,
}

/// 一次待确认的 `net.types.request`。
struct PendingTypeReq {
    app_id: String,
    window_key: String,
    call_id: String,
    kind: String,
}

/// 壳本地页（面板）窗口。
struct Panel {
    webview: WebView,
    window: Window,
    #[allow(dead_code)]
    ctx: WebContext,
}

/// 会话（§7.1）：身份层，绑定 (app_id, origin, window_id)，**不携带权限内容**。
struct Session {
    app_id: String,
    origin: String,
    /// 绑定时的窗口快照（诊断用；运行期校验用 `(app_id, window_key)`，见 `on_app_ipc`）。
    #[allow(dead_code)]
    window_id: WindowId,
    /// `"main"` 或 `"overlay:<name>"`：用于 `win.*` / `ev.publish` 的归属校验。
    window_key: String,
}

/// 壳运行态。
/// 解析一个 App 当前的 COS 目标：覆盖优先，否则默认继承。
fn resolve_storage_target(
    cfg: &cos::Config,
    override_row: Option<&model::StorageOverride>,
) -> Result<(String, String, String, bool), String> {
    if !cfg.enabled {
        return Err("壳内置 COS 未启用".into());
    }
    if let Some(o) = override_row {
        if !o.enabled {
            return Err("此应用的存储覆盖已停用".into());
        }
        let c = cfg
            .connections
            .iter()
            .find(|c| c.id == o.connection_id)
            .ok_or_else(|| "存储覆盖引用的壳 COS 连接不存在".to_string())?;
        if !cos::valid_bucket(&c.bucket) || !cos::valid_region(&c.region) {
            return Err("这条壳 COS 连接的桶名或地域不合法".into());
        }
        return Ok((c.id.clone(), c.bucket.clone(), c.region.clone(), false));
    }
    let c = cfg
        .default_connection()
        .ok_or_else(|| "壳 COS 连接尚未配置完整".to_string())?;
    if !cos::valid_bucket(&c.bucket) || !cos::valid_region(&c.region) {
        return Err("壳 COS 默认连接的桶名或地域不合法".into());
    }
    Ok((c.id.clone(), c.bucket.clone(), c.region.clone(), true))
}

/// v0.10 清理：把旧 `storage_bindings` 迁成覆盖并清空；相同默认组合折叠成继承。
///
/// DB 表保留为恢复旧备份的迁移入口（恢复后本函数会再跑一次），但运行时不再读它。
fn migrate_legacy_storage_bindings(core: &Core) -> Result<Option<Value>, String> {
    let bindings = core.db.list_storage_bindings().map_err(|e| e.to_string())?;
    if bindings.is_empty() {
        return Ok(None);
    }
    let store = cos::ConfigStore::new(&core.data_root.root);
    let mut cfg = store.load();
    let profiles = secrets::Profiles::new(&core.data_root.root).load();
    let mut cfg_changed = false;
    let mut folded = 0usize;
    let mut overrides = 0usize;
    let mut dropped = 0usize;
    let mut connections_added = 0usize;
    for b in bindings {
        if core
            .db
            .get_storage_override(&b.app_id)
            .map_err(|e| e.to_string())?
            .is_some()
        {
            let _ = core.db.delete_storage_binding(&b.app_id);
            continue;
        }
        let target = cfg
            .connections
            .iter()
            .find(|c| c.id == b.profile_id && c.bucket == b.bucket && c.region == b.region)
            .map(|c| c.id.clone())
            .or_else(|| {
                cfg.connections
                    .iter()
                    .find(|c| c.bucket == b.bucket && c.region == b.region)
                    .map(|c| c.id.clone())
            })
            .or_else(|| {
                cfg.connections
                    .iter()
                    .find(|c| c.id == b.profile_id)
                    .map(|c| c.id.clone())
            });
        let target = match target {
            Some(id) => Some(id),
            None if profiles
                .iter()
                .any(|p| p.id == b.profile_id && p.allows(&b.app_id)) =>
            {
                cfg.connections.push(cos::Connection {
                    id: b.profile_id.clone(),
                    bucket: b.bucket.clone(),
                    region: b.region.clone(),
                });
                cfg_changed = true;
                connections_added += 1;
                Some(b.profile_id.clone())
            }
            None => None,
        };
        let allowed = target
            .as_ref()
            .and_then(|id| profiles.iter().find(|p| p.id == *id))
            .is_some_and(|p| p.allows(&b.app_id));
        if target.is_none() || !allowed {
            dropped += 1;
            // 旧绑定原本（档案缺失/未授权/停用）会拒绝访问；不能让它悄悄回落成默认继承。
            if !cfg.default_connection.is_empty() {
                let _ = core.db.upsert_storage_override(&model::StorageOverride {
                    app_id: b.app_id.clone(),
                    connection_id: cfg.default_connection.clone(),
                    enabled: false,
                    updated_at: util::now_ms(),
                });
            }
            let _ = core.db.delete_storage_binding(&b.app_id);
            continue;
        }
        let connection_id = target.unwrap_or_default();
        if b.enabled && cfg.default_connection == connection_id {
            folded += 1;
            let _ = core.db.delete_storage_binding(&b.app_id);
            continue;
        }
        let row = model::StorageOverride {
            app_id: b.app_id.clone(),
            connection_id,
            enabled: b.enabled,
            updated_at: util::now_ms(),
        };
        core.db
            .upsert_storage_override(&row)
            .map_err(|e| e.to_string())?;
        overrides += 1;
        let _ = core.db.delete_storage_binding(&b.app_id);
    }
    if cfg_changed {
        cfg.normalize();
        store.save(&cfg)?;
    }
    Ok(Some(json!({
        "folded": folded,
        "overrides": overrides,
        "dropped": dropped,
        "connectionsAdded": connections_added,
    })))
}

/// v0.9.1 迁移：把上一版的临时共享档案 `cos-xshell` 并回 `cos-main`。
///
/// 只在两个档案指向同一组 Windows 凭据目标、且没有任何引用时才做；否则原样保留，
/// 避免把别人的显式绑定改坏。
fn migrate_legacy_cos_duplicate(core: &Core) -> Result<Option<Value>, String> {
    let root = &core.data_root.root;
    let profiles = secrets::Profiles::new(root);
    let all = profiles.load();
    let Some(main) = all.iter().find(|p| p.id == "cos-main") else {
        return Ok(None);
    };
    let Some(dup) = all.iter().find(|p| p.id == "cos-xshell") else {
        return Ok(None);
    };
    if main.access_target.trim() != dup.access_target.trim()
        || main.secret_target.trim() != dup.secret_target.trim()
    {
        return Ok(None);
    }
    let mut refs = false;
    for (_, _, profile_id) in core.db.list_all_svc_secrets().map_err(|e| e.to_string())? {
        if profile_id == "cos-xshell" {
            refs = true;
        }
    }
    for b in core.db.list_storage_bindings().map_err(|e| e.to_string())? {
        if b.profile_id == "cos-xshell" {
            refs = true;
        }
    }
    for o in core
        .db
        .list_storage_overrides()
        .map_err(|e| e.to_string())?
    {
        if o.connection_id == "cos-xshell" {
            refs = true;
        }
    }
    if refs {
        return Ok(None);
    }

    let store = cos::ConfigStore::new(root);
    let mut cfg = store.load();
    let dup_conn = cfg
        .connections
        .iter()
        .find(|c| c.id == "cos-xshell")
        .cloned();
    let mut connection_rewritten = false;
    if let Some(dup_conn) = dup_conn {
        if let Some(main_conn) = cfg.connections.iter().find(|c| c.id == "cos-main") {
            if main_conn.bucket != dup_conn.bucket || main_conn.region != dup_conn.region {
                return Ok(None);
            }
            cfg.connections.retain(|c| c.id != "cos-xshell");
        } else {
            for c in &mut cfg.connections {
                if c.id == "cos-xshell" {
                    c.id = "cos-main".to_string();
                }
            }
        }
        if cfg.default_connection == "cos-xshell" {
            cfg.default_connection = "cos-main".to_string();
        }
        cfg.normalize();
        store.save(&cfg)?;
        connection_rewritten = true;
    }
    profiles.remove("cos-xshell")?;
    Ok(Some(json!({
        "merged": "cos-xshell -> cos-main",
        "connectionRewritten": connection_rewritten,
        "profileRemoved": true,
    })))
}

fn valid_header_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 64
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

fn url_replacement(value: &str) -> String {
    util::url_encode_component(value)
}

fn resolve_credential_replacements(
    root: &std::path::Path,
    app_id: &str,
    value: Option<&Value>,
) -> Result<Vec<(String, String)>, CapError> {
    let Some(spec) = value.and_then(|v| v.as_object()) else {
        return Ok(Vec::new());
    };
    if spec.len() > 32 {
        return Err(CapError::new("EINVAL", "replace 最多 32 项"));
    }
    let mut pairs: Vec<(String, String)> = Vec::with_capacity(spec.len());
    for (token, target) in spec {
        if token.is_empty() || token.len() > 200 || token.chars().any(|c| c.is_control()) {
            return Err(CapError::new("EINVAL", "replace token 不合法"));
        }
        let id = target
            .get("id")
            .and_then(|v| v.as_str())
            .ok_or_else(|| CapError::new("EINVAL", "replace 缺少 id"))?;
        let field = target
            .get("field")
            .and_then(|v| v.as_str())
            .ok_or_else(|| CapError::new("EINVAL", "replace 缺少 field"))?;
        let fields =
            page_secrets::read_fields(root, app_id, id).map_err(|e| CapError::new("EINVAL", e))?;
        let value = fields
            .get(field)
            .cloned()
            .ok_or_else(|| CapError::new("EINVAL", format!("凭据 {id} 缺少字段 {field}")))?;
        pairs.push((token.clone(), value));
    }
    pairs.sort_by(|a, b| b.0.len().cmp(&a.0.len()));
    Ok(pairs)
}

fn replace_all_bytes(haystack: &[u8], needle: &[u8], replacement: &[u8]) -> Vec<u8> {
    if needle.is_empty() || haystack.len() < needle.len() {
        return haystack.to_vec();
    }
    let mut out = Vec::with_capacity(haystack.len());
    let mut i = 0;
    while i < haystack.len() {
        if haystack[i..].starts_with(needle) {
            out.extend_from_slice(replacement);
            i += needle.len();
        } else {
            out.push(haystack[i]);
            i += 1;
        }
    }
    out
}

fn cos_region_from_host(host: &str) -> Option<String> {
    let rest = host.strip_suffix(".myqcloud.com")?;
    let idx = rest.find(".cos.")?;
    let region = &rest[idx + 5..];
    if region.is_empty() {
        None
    } else {
        Some(region.to_string())
    }
}

struct Shell {
    core: Core,
    proxy: EventLoopProxy<UserEvent>,
    panel: Option<Panel>,
    tray: Option<TrayIcon>,
    /// 托盘右键菜单（与托盘持有的那份共享同一个 HMENU，由壳控制弹出位置）。
    menu: Menu,
    /// 托盘菜单里的「开机自动启动」勾选项（状态同时也写给 `config.json`）。
    mi_autostart: CheckMenuItem,
    /// 开机自启当前是否生效（以 `HKCU\...\Run` 为准，而不是配置里的期望值）。
    autostart: bool,
    /// tray-icon 的隐藏消息窗口：作为原生菜单 owner，保证点击外部能收起。
    tray_window: Option<isize>,
    apps: HashMap<String, AppWindow>,
    /// 浮层窗口（按 tao 的 WindowId 索引；同一 App 上限见 `MAX_OVERLAYS_PER_APP`）。
    overlays: HashMap<WindowId, OverlayWindow>,
    sessions: HashMap<String, Session>,
    /// 全局快捷键注册表（R10，事件循环线程内独占）。
    hotkeys: HotkeyManager,
    /// 进行中的外部目录选择（R1）。
    pending_pick: Option<PendingPick>,
    /// 进行中的扩展安装确认（v0.4）。
    pending_svc: Option<PendingSvc>,
    /// 应用自带扩展的进程监管（v0.4：只做开关 + 转发）。
    svc: Arc<service::Supervisor>,
    /// 进行中的下载（v0.3）：download_id -> 取消句柄。
    downloads: HashMap<String, DownloadHandle>,
    /// 下载进度合并：download_id -> 上次投递时刻。
    progress_seen: HashMap<String, Instant>,
    /// 下载已收到的字节数（取消审计 / 进度快照用）。
    progress_bytes: HashMap<String, u64>,
    /// 下载总大小（进度快照用）。
    progress_total: HashMap<String, u64>,
    /// 最近一次进度计算出的平均速度（B/s）。
    progress_speed: HashMap<String, u64>,
    /// 下载开始时刻（算平均速度）。
    download_started: HashMap<String, Instant>,
    /// 待确认的私有主机（v0.3）：app_id -> 请求。
    pending_hosts: HashMap<String, PendingHostReq>,
    /// 待确认的下载类型（v0.3）：app_id -> 请求。
    pending_types: HashMap<String, PendingTypeReq>,
    /// `net.fetch` 限速：app_id -> (窗口起点, 次数)。
    net_rate: HashMap<String, (Instant, u32)>,
    /// 用户刚拒绝过的主机：`app|host|port|scheme` -> 时间（5 分钟内不再弹框）。
    host_denied: HashMap<String, Instant>,
    /// `ev.publish` 的节流时间戳：`"<app_id>|<topic>" -> 上次投递时刻`。
    event_seen: HashMap<String, Instant>,
    pending: Option<PendingInstall>,
    /// 当前这次 manifest 拉取的请求号（面板生成）：只有它的回包才认，
    /// 否则重叠的两次拉取会串台，UI 显示 A、提交的却是 B。
    pending_req: String,
    /// 待面板展示的一次性安全提示。
    alert: Option<String>,
    last_tray_rect: Option<tray_icon::Rect>,
    /// 当前 DPI 下托盘图标的实际边长，用于按需重绘出清晰的 HICON。
    tray_icon_size: u32,
    /// 面板尺寸 / 主题偏好。
    panel_pref: PanelPref,
    /// 面板当前贴的任务栏边。
    panel_side: layout::PanelSide,
    /// 面板所在的显示器工作区（物理像素，用于拖拽改尺寸时收敛）。
    panel_work: layout::Rect,
    /// 面板当前 DPI 缩放。
    panel_scale: f64,
    /// 面板当前是否最大化（窗口按钮在「最大化 / 还原」之间切换）。
    panel_maximized: bool,
    /// 正在进行的拖拽改尺寸。
    resize: Option<ResizeSession>,
    /// 最近一次因为失焦而隐藏的时刻。
    hidden_at: Option<Instant>,
    /// 面板最近一次显示的时刻（过滤排队中的失焦事件）。
    shown_at: Option<Instant>,
    /// 面板是否已经报告过「加载完成」（`panel.ready`）。
    ///
    /// 深链事件可能比面板首次加载更早到：这时只记 [`Self::pending_external`]，
    /// 等面板 ready 时主动取走，避免 `push_panel` 打在一个还不存在的 JS 环境上。
    panel_ready: bool,
    /// 等待面板取走的安装链接（见 `panel_ready`）。
    pending_external: Option<String>,
    /// 最近一次处理的外部链接（去重 + 限流用）：(原始参数, 时刻)。
    last_external: Option<(String, Instant)>,
}

fn main() {
    // ---- 命令行优先 ----
    // 上次升级残留：先自愈（从 .old 跑就改回正式名；目标缺失就回滚），再处理 CLI——
    // 否则「用 .old 启动 + --version」这类场合永远走不到回滚。
    update::recover();

    // 外部拉起（浏览器点 `xshell://`、或脚本 `--url`）：先取出来，锁之后再决定是
    // 「自己处理」还是「交给已在运行的实例」。绝不能进 `handle_cli()`——那会直接退出。
    let external = extract_external_arg();

    // `--version` / `--help` 必须在单实例锁与 Data Root 选择之前返回：
    // 否则「只想看一眼版本」会抢锁、甚至弹出「XShell 已在运行」。
    if handle_cli() {
        return;
    }

    // 深链协议：**在取单实例锁之前**登记。
    //
    // 放在这里而不是 `Shell::new`：第二实例（浏览器点深链时总会先拉起一个新进程）在拿到
    // 锁之后就直接退出，永远走不到建壳——那样用户第一次点站点按钮时协议还是没登记，
    // 浏览器只会把 `xshell://…` 当搜索词。缺键 / exe 换目录 / 值被清理工具删掉，都在这里自愈。
    // 失败不致命：站点按钮会退化成「复制安装地址」。
    if let Ok(exe) = std::env::current_exe() {
        match protocol::register(&exe) {
            protocol::Outcome::Written => {
                eprintln!("已登记 xshell:// 协议 → {}", exe.display());
            }
            protocol::Outcome::Skipped(why) => {
                eprintln!("跳过 xshell:// 注册：{why}");
            }
            protocol::Outcome::Failed(why) => {
                eprintln!("xshell:// 注册失败：{why}（站点按钮将退化为复制安装地址）");
            }
            protocol::Outcome::Unchanged => {}
        }
    }

    // 开机拉起（自启项命令行为 `"exe" --autostart`）：全程不弹模态框，
    // 出问题就安静退出，避免登录瞬间被一个「XShell 已在运行」对话框挡住。
    let at_login = is_login_launch(&std::env::args().skip(1).collect::<Vec<_>>());

    // ---- 0. 单实例（§17.2-3）----
    let _instance_lock = match acquire_single_instance() {
        Some(lock) => lock,
        None => {
            // 已有实例在跑：带链接就交给它（深链的常态路径），成功则静默退出，
            // 不再弹「已在运行」——用户点的是「安装」，不是想再看一次提示。
            if let Some(raw) = external.as_deref()
                && ipc::send(raw)
            {
                return;
            }
            if !at_login {
                let text = if external.is_some() {
                    "XShell 已在运行，但没能把安装链接交给它（可能还在启动）。\n\
                     请从任务栏托盘图标打开面板，再手动「安装应用」。"
                } else {
                    "XShell 已在运行。请从任务栏托盘图标打开面板。"
                };
                rfd::MessageDialog::new()
                    .set_title("XShell")
                    .set_description(text)
                    .set_level(rfd::MessageLevel::Info)
                    .show();
            }
            return;
        }
    };

    // ---- 1. 确定 Data Root（§5.1 首次运行流程）----
    let Some(data_root) = resolve_data_root(at_login) else {
        return;
    };
    let core = match Core::new(DataRoot::new(data_root.clone())) {
        Ok(c) => c,
        Err(e) => {
            eprintln!("初始化失败: {e:?}");
            if !at_login {
                rfd::MessageDialog::new()
                    .set_title("XShell 启动失败")
                    .set_description(format!("初始化 Data Root 失败：\n{data_root:?}\n\n{e:?}"))
                    .set_level(rfd::MessageLevel::Error)
                    .show();
            }
            return;
        }
    };
    println!("XShell 已启动，Data Root = {}", data_root.display());

    // ---- 2. 事件循环与托盘事件转发 ----
    let mut el_builder = EventLoopBuilder::<UserEvent>::with_user_event();
    // WM_HOTKEY 在消息泵里截获（RegisterHotKey 的投递线程 = 事件循环线程）。
    el_builder.with_msg_hook(hotkey::msg_hook);
    let event_loop = el_builder.build();
    let proxy = event_loop.create_proxy();

    // 单实例之间的链接转交：管道监听线程。第二个实例由 `ipc::send` 把 URL 写进来，
    // 这里再投递给事件循环（面板 / 安装在事件循环线程上做，不能跨线程碰 UI）。
    let ipc_proxy = proxy.clone();
    ipc::spawn_server(move |raw| {
        let _ = ipc_proxy.send_event(UserEvent::ExternalUrl { raw });
    });

    // 钩子是无捕获函数指针，用一次性全局转发接到事件循环。
    let hotkey_proxy = proxy.clone();
    hotkey::set_fire_handler(move |id| {
        let _ = hotkey_proxy.send_event(UserEvent::Hotkey(id));
    });
    // 壳自留的穿透逃生快捷键：注册失败不致命（面板/托盘还有两条收回路径）。
    if !hotkey::register_safety() {
        eprintln!("警告：Ctrl+Alt+L（浮层穿透逃生键）注册失败，可能被其它程序占用");
    }

    let tray_proxy = proxy.clone();
    TrayIconEvent::set_event_handler(Some(move |e| {
        let _ = tray_proxy.send_event(UserEvent::Tray(e));
    }));
    let menu_proxy = proxy.clone();
    MenuEvent::set_event_handler(Some(move |e| {
        let _ = menu_proxy.send_event(UserEvent::Menu(e));
    }));

    let mut core_opt = Some(core);
    let mut shell: Option<Shell> = None;
    let mut init_failed = false;

    // 首实例自己带链接（浏览器直接拉起了壳）：投给自己，等 Shell 建好后由事件循环处理。
    if let Some(raw) = external {
        let _ = proxy.send_event(UserEvent::ExternalUrl { raw });
    }

    event_loop.run(move |ev, elwt, cf| {
        *cf = ControlFlow::Wait;

        if shell.is_none() {
            if init_failed {
                *cf = ControlFlow::Exit;
                return;
            }
            let Some(core) = core_opt.take() else {
                *cf = ControlFlow::Exit;
                return;
            };
            match Shell::new(core, proxy.clone(), elwt) {
                Ok(s) => shell = Some(s),
                Err(e) => {
                    eprintln!("创建壳失败: {e:?}");
                    init_failed = true;
                    *cf = ControlFlow::Exit;
                    return;
                }
            }
        }
        let s = shell.as_mut().expect("shell");

        match ev {
            Event::UserEvent(ue) => s.on_user_event(ue, elwt, cf),
            Event::WindowEvent {
                window_id, event, ..
            } => s.on_window_event(window_id, event, elwt),
            _ => {}
        }
    });
}

// -------------------- 命令行 --------------------

/// 处理 `--version` / `--help`。返回 true 表示已经处理完，`main` 应直接退出。
fn handle_cli() -> bool {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let wants = |flag: &str| args.iter().any(|a| a == flag);
    // updater 侧：必须在单实例锁与 Data Root 之前处理（与 --version 同级）。
    if wants("--apply-update") {
        let target = args
            .iter()
            .position(|a| a == "--target")
            .and_then(|i| args.get(i + 1))
            .cloned()
            .unwrap_or_default();
        if target.is_empty() {
            emit_cli("--apply-update 需要 --target <exe 路径>");
            std::process::exit(2);
        }
        match update::run_apply_update(std::path::Path::new(&target)) {
            Ok(msg) => emit_cli(&msg),
            Err(e) => {
                emit_cli(&format!("升级失败：{e}"));
                std::process::exit(1);
            }
        }
        return true;
    }
    if wants("--version") || wants("-V") {
        emit_cli(&build_info::version_text());
        return true;
    }
    if wants("--help") || wants("-h") {
        emit_cli(&build_info::help_text());
        return true;
    }
    // 手动检查更新（脚本可用）：有新版打印清单，无新版打印一行。
    if wants("--check-update") {
        match update::check(model::SHELL_VERSION) {
            Ok(Some(m)) => emit_cli(&format!(
                "有新版本：v{}（当前 v{}）\n下载：{}\n说明：{}",
                m.version,
                model::SHELL_VERSION,
                m.versioned_url,
                m.notes_url.clone().unwrap_or_default()
            )),
            Ok(None) => emit_cli(&format!("已是最新（v{}）", model::SHELL_VERSION)),
            Err(e) => {
                emit_cli(&format!("检查更新失败：{e}"));
                std::process::exit(1);
            }
        }
        return true;
    }
    // `xshell plugin <verify|install|list|remove> ...`：包安装的脚本入口（与 GUI 共用同一实现）
    if args.first().map(|s| s.as_str()) == Some("plugin") {
        let root = cli_data_root();
        match pkg::cli(&args[1..], &root) {
            Ok(msg) => emit_cli(&msg),
            Err(e) => {
                emit_cli(&format!("失败：{e}"));
                std::process::exit(1);
            }
        }
        return true;
    }
    false
}

/// 从命令行取出外部安装链接。
///
/// 两种写法都认：
/// - 协议注册写进去的 `--url "xshell://install?url=..."`；
/// - 用户/脚本手填的裸链接 `xshell.exe xshell://install?url=...`（有人会照着手动登记协议）。
///
/// 返回值保持**原始文本**，校验留给 [`protocol::parse_arg`]（审计里要记原始输入）。
fn extract_external_arg() -> Option<String> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if let Some(i) = args.iter().position(|a| a == protocol::URL_FLAG) {
        return args.get(i + 1).cloned();
    }
    args.into_iter()
        .find(|a| a.to_ascii_lowercase().starts_with("xshell://"))
}

/// CLI 用的 Data Root：`XSHELL_DATA_ROOT` 优先（测试/脚本用），否则读
/// `%APPDATA%\XShell\config.json`，绝不弹选择框。
fn cli_data_root() -> std::path::PathBuf {
    if let Some(p) = std::env::var_os("XSHELL_DATA_ROOT") {
        return std::path::PathBuf::from(p);
    }
    let cfg = paths::load_config();
    cfg.data_root.unwrap_or_else(paths::default_data_root)
}

/// 打印 CLI 输出。
///
/// release 是 GUI 子系统，没有 stdout：先尝试挂到父控制台；挂不上（双击、计划任务）
/// 就退化成对话框，而不是「双击带参数的 exe 什么都没发生」。
/// `XSHELL_CLI_NO_DIALOG=1` 时只打印不弹框——CI 里没人能点那个对话框。
fn emit_cli(text: &str) {
    if console::attach_parent_console() {
        println!("{text}");
        return;
    }
    if std::env::var_os("XSHELL_CLI_NO_DIALOG").is_some() {
        return;
    }
    rfd::MessageDialog::new()
        .set_title(model::APP_NAME)
        .set_description(text)
        .set_level(rfd::MessageLevel::Info)
        .show();
}

/// 用系统默认程序打开链接。走 `ShellExecuteW` 而不是 `cmd /c start`，不会闪一下控制台。
fn open_url(url: &str) {
    use windows_sys::Win32::UI::Shell::ShellExecuteW;
    use windows_sys::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

    let operation = to_wide("open");
    let target = to_wide(url);
    unsafe {
        ShellExecuteW(
            std::ptr::null_mut(),
            operation.as_ptr(),
            target.as_ptr(),
            std::ptr::null(),
            std::ptr::null(),
            SW_SHOWNORMAL,
        );
    }
}

/// Windows API 要的以 NUL 结尾的 UTF-16。
fn to_wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

/// 构建托盘右键菜单，返回（菜单, 「开机自动启动」勾选项）。
///
/// 与 `Shell::show_tray_menu` 的「按位置回查命令 id」强相关：**不要往里面塞子菜单**——
/// 子菜单在 HMENU 里没有命令 id，位置映射会整体错位（`tray_menu_layout_matches_hmenu` 会拦下）。
fn build_tray_menu(autostart: bool) -> anyhow::Result<(Menu, CheckMenuItem)> {
    let menu = Menu::new();
    let mi_open = MenuItem::with_id("open", "打开面板", true, None);
    let mi_install = MenuItem::with_id("install", "安装应用…", true, None);
    // 穿透逃生舱之一：用户不记得 Ctrl+Alt+L 时，从托盘一次把全部浮层切回可点击。
    let mi_retract = MenuItem::with_id("retract_click_through", "收回浮层穿透", true, None);
    // 勾选式开关：勾选状态就是 HKCU Run 里有没有这一项。
    let mi_autostart = CheckMenuItem::with_id("autostart", "开机自动启动", true, autostart, None);
    let mi_data = MenuItem::with_id("data_root", "打开数据目录", true, None);
    let mi_update = MenuItem::with_id("check_update", "检查更新…", true, None);
    let mi_about = MenuItem::with_id("about", "关于 XShell", true, None);
    let mi_quit = MenuItem::with_id("quit", "退出 XShell", true, None);
    menu.append(&mi_open)?;
    menu.append(&mi_install)?;
    menu.append(&mi_retract)?;
    menu.append(&PredefinedMenuItem::separator())?;
    menu.append(&mi_autostart)?;
    menu.append(&mi_data)?;
    menu.append(&mi_update)?;
    menu.append(&mi_about)?;
    menu.append(&PredefinedMenuItem::separator())?;
    menu.append(&mi_quit)?;
    Ok((menu, mi_autostart))
}

/// 按期望状态同步开机自启，返回同步后的实际状态（以注册表为准）。
fn sync_autostart(wanted: bool) -> bool {
    match std::env::current_exe() {
        Ok(exe) => {
            if !autostart::sync(&exe, wanted) {
                eprintln!("开机自启同步失败（期望 = {wanted}）：HKCU 注册表可能被策略锁定");
            }
        }
        Err(e) => eprintln!("无法定位自身路径，跳过自启同步: {e}"),
    }
    autostart::is_enabled()
}

/// 单实例锁：以「不共享」模式独占打开锁文件。
///
/// 第二个实例会得到 `ERROR_SHARING_VIOLATION(32)`；进程退出（含崩溃）时锁由系统自动释放，
/// 不会留下需要人工清理的陈旧锁。
fn acquire_single_instance() -> Option<std::fs::File> {
    use std::os::windows::fs::OpenOptionsExt;

    let dir = paths::config_dir();
    let _ = std::fs::create_dir_all(&dir);
    let path = dir.join("xshell.lock");

    match std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .share_mode(0)
        .open(&path)
    {
        Ok(f) => Some(f),
        // 已有实例持有锁。
        Err(e) if e.raw_os_error() == Some(32) => None,
        // 锁机制异常（如配置目录不可写）时不应阻断启动，退化为临时目录锁。
        Err(_) => std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .share_mode(0)
            .open(std::env::temp_dir().join("xshell.lock"))
            .ok(),
    }
}

/// 是否由「开机自动启动」拉起（自启命令行带 `--autostart`）。
fn is_login_launch(args: &[String]) -> bool {
    args.iter().any(|a| a == autostart::AUTOSTART_FLAG)
}

/// 轮询等待目录出现（登录瞬间外置盘 / 网络盘可能还没挂载完成）。
fn wait_for_dir(path: &std::path::Path, timeout: Duration) -> bool {
    let deadline = Instant::now() + timeout;
    loop {
        if path.is_dir() {
            return true;
        }
        if Instant::now() >= deadline {
            return false;
        }
        std::thread::sleep(Duration::from_millis(250));
    }
}

/// 解析 Data Root：已配置且存在则沿用；否则引导用户选择（可取消，回退默认）。
///
/// 开机拉起时（`--autostart`）不弹任何对话框：先给可能的慢盘一点时间，仍不可用就返回
/// `None` 安静退出——用户手动启动时会重新走交互流程，不至于在登录瞬间弹一个目录选择框。
fn resolve_data_root(at_login: bool) -> Option<std::path::PathBuf> {
    let mut cfg = paths::load_config();
    if let Some(p) = cfg.data_root.clone() {
        if p.exists() {
            return Some(p);
        }
        if at_login {
            if wait_for_dir(&p, Duration::from_secs(10)) {
                return Some(p);
            }
            eprintln!(
                "开机自启：Data Root 不可用（{}），本次跳过启动",
                p.display()
            );
            return None;
        }
    } else if at_login {
        // 从没选过 Data Root 却被开机拉起：没有可用的数据目录，交给用户手动启动。
        eprintln!("开机自启：尚未选择 Data Root，本次跳过启动");
        return None;
    }

    let default = paths::default_data_root();
    let picked = rfd::FileDialog::new()
        .set_title("选择 XShell 数据目录（Data Root）")
        .set_directory(default.parent().unwrap_or(&default))
        .pick_folder();

    let chosen = picked.unwrap_or(default);
    // 保留 config.json 里已有的面板尺寸 / 主题 / 自启期望，只覆盖 data_root。
    cfg.data_root = Some(chosen.clone());
    let _ = paths::save_config(&cfg);
    Some(chosen)
}

/// 打开 App 窗口前读固定 `config.json`，作为文档开始时的只读初始值注入页面。
/// 不读取/不注入 `secrets.json`；`config.json` 按规范不含凭据，原样注入。文件缺失、越界、
/// 过大或非法 JSON 时让 App 自己走空配置。
fn app_config_for_bootstrap(core: &Core, app_id: &str) -> Option<Value> {
    let root = core.data_root.app_data_dir(app_id);
    let path = root.join("config.json");
    let meta = std::fs::symlink_metadata(&path).ok()?;
    if !meta.is_file() || meta.len() > backup::MAX_APP_CONFIG_BYTES {
        return None;
    }
    let root_real = root.canonicalize().ok()?;
    let real = path.canonicalize().ok()?;
    if !real.starts_with(&root_real) {
        return None;
    }
    let bytes = std::fs::read(&path).ok()?;
    if bytes.len() as u64 > backup::MAX_APP_CONFIG_BYTES {
        return None;
    }
    serde_json::from_slice(&bytes).ok()
}

impl Shell {
    fn new(
        core: Core,
        proxy: EventLoopProxy<UserEvent>,
        elwt: &EventLoopWindowTarget<UserEvent>,
    ) -> anyhow::Result<Self> {
        if let Ok(Some(detail)) = migrate_legacy_cos_duplicate(&core) {
            core.audit.record("cos.migrate_duplicate", None, detail);
        }
        if let Ok(Some(detail)) = migrate_legacy_storage_bindings(&core) {
            core.audit.record("storage.migrate", None, detail);
        }
        let cfg = paths::load_config();
        let panel_pref = cfg.panel.sanitized();
        // v0.4.1：定时检查 manifest 更新（启动 5 分钟后、之后每 24h）。
        // 只拉 manifest，不打扰用户；需要重新审批时在面板上打「待确认」点。
        {
            let proxy = proxy.clone();
            std::thread::spawn(move || {
                std::thread::sleep(UPDATE_FIRST_DELAY);
                loop {
                    if proxy.send_event(UserEvent::UpdateTick).is_err() {
                        break; // 事件循环已退出
                    }
                    std::thread::sleep(UPDATE_INTERVAL);
                }
            });
        }
        // 自更新：启动 3 分钟后查一次清单，之后每 24h（只查清单，不下载）。
        {
            let proxy = proxy.clone();
            std::thread::spawn(move || {
                std::thread::sleep(SELF_UPDATE_FIRST_DELAY);
                loop {
                    if proxy.send_event(UserEvent::SelfUpdateTick).is_err() {
                        break;
                    }
                    std::thread::sleep(UPDATE_INTERVAL);
                }
            });
        }
        // 自动快照调度：每隔半小时检查一次设置与上次自动快照时间。
        {
            let proxy = proxy.clone();
            std::thread::spawn(move || {
                std::thread::sleep(BACKUP_TICK_FIRST_DELAY);
                loop {
                    if proxy.send_event(UserEvent::BackupTick).is_err() {
                        break;
                    }
                    std::thread::sleep(BACKUP_TICK_INTERVAL);
                }
            });
        }
        // 过期媒体句柄（TTL 12h）在启动时清一次；运行期靠每次请求的现查。
        let _ = core.db.prune_expired_media(util::now_ms());
        let _ = core.db.prune_expired_remote_media(util::now_ms());
        // v0.3：上次异常退出残留的下载 → 标记 interrupted + 删 .part；顺手清 30 天前记录。
        let now = util::now_ms();
        let _ = core.db.prune_downloads(now - 30 * 24 * 3600 * 1000);
        // v0.4：已完成的记录只留 24h（文件在授权目录里，应用自己索引）。
        let _ = core.db.prune_done_downloads(now - 24 * 3600 * 1000);
        for mut d in core.db.list_running_downloads().unwrap_or_default() {
            // 保留 .part：下次 App 可用 net.download { resume: true } 续传。
            let mut kept = false;
            if let Some(tmp) = d.tmp_rel.clone()
                && let Ok(Some(g)) = core.db.get_dir_grant(&d.grant_id)
            {
                let args = json!({ "dir": g.grant_id, "rel": tmp });
                if let Ok(t) =
                    capability::resolve(std::slice::from_ref(&g), &core.data_root.root, &args)
                {
                    if let Ok(meta) = t.dir.metadata(&tmp) {
                        d.resume_from = meta.len() as i64;
                        kept = true;
                    }
                }
            }
            if !kept {
                d.tmp_rel = None;
                d.resume_from = 0;
            }
            d.status = "interrupted".into();
            d.finished_at = Some(now);
            let _ = core.db.update_download(&d);
            core.audit.record(
                "dl.interrupted",
                Some(&d.app_id),
                json!({
                    "download_id": truncate_chars(&d.download_id, 8),
                    "reason": "restart",
                    "resumable": kept,
                }),
            );
        }
        // 超过 7 天的 .part 清理掉（避免永久占盘）；对应记录保留为不可续传。
        let stale_before = now - 7 * 24 * 3600 * 1000;
        for mut d in core
            .db
            .list_downloads_before(stale_before)
            .unwrap_or_default()
        {
            if let Some(tmp) = d.tmp_rel.clone()
                && let Ok(Some(g)) = core.db.get_dir_grant(&d.grant_id)
            {
                let args = json!({ "dir": g.grant_id, "rel": tmp });
                if let Ok(t) =
                    capability::resolve(std::slice::from_ref(&g), &core.data_root.root, &args)
                {
                    let _ = t.dir.remove_file(&tmp);
                }
            }
            d.tmp_rel = None;
            d.resume_from = 0;
            let _ = core.db.update_download(&d);
            core.audit.record(
                "dl.expire",
                Some(&d.app_id),
                json!({ "download_id": truncate_chars(&d.download_id, 8) }),
            );
        }
        // 按 config.json 的期望同步一次注册表：exe 换过路径、值被清理工具删掉都能自愈。
        let autostart = sync_autostart(cfg.autostart);
        let panel_work = layout::primary_work_area()
            .map(|(_, work)| work)
            .unwrap_or_else(|| layout::Rect::new(0, 0, 1920, 1040));

        // ---- 面板窗口（§9.1）：无边框、置顶、不进任务栏；尺寸由用户拖拽并持久化 ----
        let window = WindowBuilder::new()
            .with_title("XShell")
            .with_inner_size(LogicalSize::new(panel_pref.width, panel_pref.height))
            .with_min_inner_size(LogicalSize::new(PANEL_MIN_W, PANEL_MIN_H))
            .with_decorations(false)
            .with_resizable(false)
            .with_visible(false)
            .with_skip_taskbar(true)
            .with_always_on_top(true)
            .build(elwt)?;
        // 无边框窗口的客户区修正（见 layout::install_borderless_client）与 DWM 圆角。
        layout::install_borderless_client(window.hwnd());
        layout::apply_round_corners(window.hwnd());

        std::fs::create_dir_all(core.data_root.shell_webview_dir())?;
        let mut ctx = WebContext::new(Some(core.data_root.shell_webview_dir()));
        let ipc_proxy = proxy.clone();
        let webview = WebViewBuilder::new_with_web_context(&mut ctx)
            .with_html(panel::panel_html())
            .with_initialization_script(bridge::shell_host_js())
            .with_theme(theme_to_web(panel_pref.theme))
            .with_browser_accelerator_keys(false)
            // 面板的「复制诊断信息」要用 navigator.clipboard：wry 默认关掉 JS 剪贴板访问
            // （`WebViewAttributes.clipboard = false`），这里显式打开，与应用窗口保持一致。
            .with_clipboard(true)
            .with_ipc_handler(move |req| {
                let _ = ipc_proxy.send_event(UserEvent::PanelIpc {
                    body: req.body().clone(),
                });
            })
            .build(&window)?;

        // ---- 托盘（§9.1 / §17.2-3）----
        let (menu, mi_autostart) = build_tray_menu(autostart)?;

        // 右键菜单由壳自己按任务栏位置弹出（禁用 tray-icon 默认的「贴着光标」弹出）。
        let tray = TrayIconBuilder::new()
            .with_tooltip("XShell")
            .with_icon(icon::tray_icon(32))
            .with_menu(Box::new(menu.clone()))
            .with_menu_on_left_click(false)
            .with_menu_on_right_click(false)
            .build()?;
        let tray_window = find_tray_window();

        Ok(Self {
            core,
            proxy,
            panel: Some(Panel {
                webview,
                window,
                ctx,
            }),
            tray: Some(tray),
            menu,
            mi_autostart,
            autostart,
            tray_window,
            apps: HashMap::new(),
            overlays: HashMap::new(),
            sessions: HashMap::new(),
            hotkeys: HotkeyManager::new(),
            pending_pick: None,
            pending_svc: None,
            svc: Arc::new(service::Supervisor::new()),
            downloads: HashMap::new(),
            progress_seen: HashMap::new(),
            progress_bytes: HashMap::new(),
            progress_total: HashMap::new(),
            progress_speed: HashMap::new(),
            download_started: HashMap::new(),
            pending_hosts: HashMap::new(),
            pending_types: HashMap::new(),
            net_rate: HashMap::new(),
            host_denied: HashMap::new(),
            event_seen: HashMap::new(),
            pending: None,
            pending_req: String::new(),
            alert: None,
            last_tray_rect: None,
            tray_icon_size: 32,
            panel_pref,
            panel_side: layout::PanelSide::Bottom,
            panel_work,
            panel_scale: elwt
                .primary_monitor()
                .map(|m| m.scale_factor())
                .unwrap_or(1.0),
            panel_maximized: false,
            resize: None,
            hidden_at: None,
            shown_at: None,
            panel_ready: false,
            pending_external: None,
            last_external: None,
        })
    }

    // -------------------- 事件分发 --------------------

    fn on_user_event(
        &mut self,
        ev: UserEvent,
        elwt: &EventLoopWindowTarget<UserEvent>,
        cf: &mut ControlFlow,
    ) {
        match ev {
            UserEvent::Tray(e) => self.on_tray(e, elwt, cf),
            UserEvent::Menu(e) => self.on_menu(&e, elwt, cf),
            UserEvent::AppIpc {
                app_id,
                window_key,
                url,
                body,
            } => self.on_app_ipc(&app_id, &window_key, &url, &body, elwt),
            UserEvent::PanelIpc { body } => self.on_panel_ipc(&body, elwt, cf),
            UserEvent::InstallFetched { req, result } => self.on_install_fetched(req, *result),
            UserEvent::ExternalUrl { raw } => self.on_external_url(raw, elwt),
            UserEvent::UpdateFetched { app_id, result } => self.on_update_fetched(&app_id, *result),
            UserEvent::UpdateTick => self.run_update_tick(),
            UserEvent::BackupTick => {
                self.run_backup_tick();
                self.run_sync_tick();
            }
            UserEvent::NavBlocked { app_id, url } => self.on_nav_blocked(&app_id, &url),
            UserEvent::DirPicked {
                app_id,
                call_id,
                path,
            } => self.on_dir_picked(&app_id, &call_id, path),
            UserEvent::SvcPicked {
                app_id,
                call_id,
                picked,
            } => self.on_svc_picked(&app_id, &call_id, picked),
            UserEvent::SvcStarted {
                app_id,
                window_key,
                call_id,
                result,
            } => self.on_svc_started(&app_id, &window_key, &call_id, *result),
            UserEvent::PkgInstalled {
                app_id,
                window_key,
                call_id,
                result,
            } => self.on_pkg_installed(&app_id, &window_key, &call_id, *result),
            UserEvent::PkgCatalog {
                app_id,
                window_key,
                call_id,
                result,
            } => self.on_pkg_catalog(&app_id, &window_key, &call_id, *result),
            UserEvent::StorageDone {
                app_id,
                window_key,
                call_id,
                cap,
                profile_id,
                args,
                result,
            } => self.on_storage_done(
                &app_id,
                &window_key,
                &call_id,
                &cap,
                &profile_id,
                &args,
                *result,
            ),
            UserEvent::SelfUpdateTick => self.run_self_update_tick(),
            UserEvent::SelfUpdateChecked { manual, result } => {
                self.on_self_update_checked(manual, *result)
            }
            UserEvent::SelfUpdateDownloaded { result } => self.on_self_update_downloaded(*result),
            UserEvent::Hotkey(id) => self.on_hotkey(id),
            UserEvent::NetFetched {
                app_id,
                window_key,
                call_id,
                host,
                path,
                result,
            } => self.on_net_fetched(&app_id, &window_key, &call_id, &host, &path, *result),
            UserEvent::CredentialFetched {
                app_id,
                window_key,
                call_id,
                credential_id,
                host,
                path,
                result,
            } => self.on_credential_fetched(
                &app_id,
                &window_key,
                &call_id,
                &credential_id,
                &host,
                &path,
                *result,
            ),
            UserEvent::DownloadProgress {
                app_id,
                window_key,
                download_id,
                received,
                total,
            } => self.on_download_progress(&app_id, &window_key, &download_id, received, total),
            UserEvent::DownloadDone {
                app_id,
                window_key,
                call_id,
                download_id,
                result,
            } => self.on_download_done(&app_id, &window_key, &call_id, &download_id, *result),
            UserEvent::HostApproved {
                app_id,
                window_key,
                call_id,
                host,
                port,
                scheme,
                approved,
            } => self.on_host_approved(
                &app_id,
                &window_key,
                &call_id,
                &host,
                port,
                &scheme,
                approved,
            ),
            UserEvent::TypeApproved {
                app_id,
                window_key,
                call_id,
                kind,
                approved,
            } => self.on_type_approved(&app_id, &window_key, &call_id, &kind, approved),
            UserEvent::PageDownloadDenied { app_id, url } => {
                self.on_page_download_denied(&app_id, &url)
            }
        }
    }

    fn on_window_event(
        &mut self,
        window_id: WindowId,
        event: WindowEvent<'_>,
        _elwt: &EventLoopWindowTarget<UserEvent>,
    ) {
        // 面板窗口
        if self.panel.as_ref().map(|p| p.window.id()) == Some(window_id) {
            match event {
                WindowEvent::CloseRequested => self.hide_panel(HideReason::Close),
                WindowEvent::Focused(false) => {
                    // 「可见即抢焦点」与「失焦即收起」之间存在消息时序：
                    // 刚打开时可能收到上一轮排队的失焦事件，短暂忽略一次。
                    let just_shown = self
                        .shown_at
                        .map(|t| t.elapsed() < Duration::from_millis(180))
                        .unwrap_or(false);
                    if !just_shown {
                        self.hide_panel(HideReason::Focus);
                    }
                }
                WindowEvent::Resized(_) => {
                    let maximized = self
                        .panel
                        .as_ref()
                        .map(|p| p.window.is_maximized())
                        .unwrap_or(false);
                    self.set_panel_maximized(maximized);
                }
                WindowEvent::ScaleFactorChanged { scale_factor, .. } => {
                    self.panel_scale = scale_factor;
                }
                _ => {}
            }
            return;
        }

        // 浮层窗口（R4）
        if self.overlays.contains_key(&window_id) {
            match event {
                WindowEvent::CloseRequested => self.close_overlay(window_id, "user"),
                WindowEvent::Moved(_) | WindowEvent::Resized(_) => self.persist_overlay(window_id),
                _ => {}
            }
            return;
        }

        // App 窗口
        let app_id = match self
            .apps
            .iter()
            .find(|(_, w)| w.window.id() == window_id)
            .map(|(id, _)| id.clone())
        {
            Some(id) => id,
            None => return,
        };
        match event {
            WindowEvent::Resized(size) => {
                let mut flipped = None;
                if let Some(a) = self.apps.get_mut(&app_id) {
                    a.size = size;
                    // 最大化状态也可能被系统改（Win+↑ / 拖到屏幕边缘 / 双击原生标题栏），
                    // 页面靠自己点按钮是跟不上的：状态变了就把当前值推过去。
                    let maximized = a.window.is_maximized();
                    if maximized != a.maximized {
                        a.maximized = maximized;
                        flipped = Some(maximized);
                    }
                }
                if let Some(maximized) = flipped {
                    if let Some(a) = self.apps.get(&app_id) {
                        let js = bridge::event_js(
                            "win.state",
                            &json!({ "maximized": maximized }),
                            &json!({ "from": "shell" }),
                        );
                        let _ = a.webview.evaluate_script(&js);
                    }
                }
            }
            WindowEvent::Moved(pos) => {
                if let Some(a) = self.apps.get_mut(&app_id) {
                    a.pos = pos;
                }
            }
            WindowEvent::CloseRequested => self.close_app(&app_id),
            _ => {}
        }
    }

    // -------------------- 托盘 --------------------

    fn on_tray(
        &mut self,
        e: TrayIconEvent,
        elwt: &EventLoopWindowTarget<UserEvent>,
        cf: &mut ControlFlow,
    ) {
        match e {
            TrayIconEvent::Click {
                rect,
                button: MouseButton::Left,
                button_state: MouseButtonState::Up,
                ..
            } => {
                self.last_tray_rect = Some(rect);
                // 通知区域在高 DPI 下取 20 / 24px 图标：按实际尺寸重绘一次，避免系统缩放发糊。
                self.refresh_tray_icon(rect.size.width);

                // 点托盘图标时，面板通常先收到 Focused(false) 再收到这次点击。
                // 若刚因失焦而收起，就把本次点击当成「关掉面板」，而不是又弹出来。
                if self
                    .hidden_at
                    .map(|t| t.elapsed() < Duration::from_millis(250))
                    .unwrap_or(false)
                {
                    self.hidden_at = None;
                    return;
                }
                self.hidden_at = None;
                self.toggle_panel(elwt);
            }
            TrayIconEvent::Click {
                rect,
                button: MouseButton::Right,
                button_state: MouseButtonState::Up,
                ..
            } => {
                self.last_tray_rect = Some(rect);
                self.refresh_tray_icon(rect.size.width);
                // 面板是置顶窗口，先收起，避免右键菜单被它盖住。
                if self.panel_visible() {
                    self.hide_panel(HideReason::Programmatic);
                }
                self.show_tray_menu(rect, elwt, cf);
            }
            _ => {}
        }
    }

    fn refresh_tray_icon(&mut self, size: u32) {
        if size < 8 || size == self.tray_icon_size {
            return;
        }
        let Some(tray) = self.tray.as_ref() else {
            return;
        };
        if tray.set_icon(Some(icon::tray_icon(size))).is_ok() {
            self.tray_icon_size = size;
        }
    }

    /// 按任务栏所在边弹出原生右键菜单。
    ///
    /// tray-icon 默认用 `TPM_BOTTOMALIGN` 把菜单底边贴到光标/托盘矩形上；任务栏在底部时，
    /// 光标本身就在任务栏里，菜单底边也就落在任务栏内部。这里直接调用 `TrackPopupMenu`：
    /// 对齐边放在工作区内侧，菜单朝工作区展开，四个方向都不会压住任务栏。
    fn show_tray_menu(
        &mut self,
        rect: tray_icon::Rect,
        elwt: &EventLoopWindowTarget<UserEvent>,
        cf: &mut ControlFlow,
    ) {
        use windows_sys::Win32::UI::WindowsAndMessaging::{
            GetMenuItemCount, GetMenuItemID, PostMessageW, SetForegroundWindow, TPM_BOTTOMALIGN,
            TPM_LEFTALIGN, TPM_RETURNCMD, TPM_RIGHTALIGN, TPM_TOPALIGN, TrackPopupMenu, WM_NULL,
        };

        let tray = layout::Rect::new(
            rect.position.x.round() as i32,
            rect.position.y.round() as i32,
            rect.size.width as i32,
            rect.size.height as i32,
        );
        let (monitor, work) = layout::work_area_at(tray.center_x(), tray.center_y())
            .or_else(layout::primary_work_area)
            .unwrap_or_else(|| {
                (
                    layout::Rect::new(0, 0, 1920, 1080),
                    layout::Rect::new(0, 0, 1920, 1040),
                )
            });
        let side = layout::taskbar_side(monitor, work, Some(tray));
        let scale = scale_factor_at(elwt, tray.center_x(), tray.center_y());
        let margin = (layout::SCREEN_MARGIN as f64 * scale).round() as i32;

        let mut flags = TPM_RETURNCMD;
        let (x, y);
        match side {
            layout::PanelSide::Bottom => {
                flags |= TPM_BOTTOMALIGN;
                y = work.bottom() - margin;
                if tray.center_x() > work.center_x() {
                    flags |= TPM_RIGHTALIGN;
                    x = tray.center_x();
                } else {
                    flags |= TPM_LEFTALIGN;
                    x = tray.center_x();
                }
            }
            layout::PanelSide::Top => {
                flags |= TPM_TOPALIGN;
                y = work.y + margin;
                if tray.center_x() > work.center_x() {
                    flags |= TPM_RIGHTALIGN;
                } else {
                    flags |= TPM_LEFTALIGN;
                }
                x = tray.center_x();
            }
            layout::PanelSide::Right => {
                flags |= TPM_RIGHTALIGN;
                x = work.right() - margin;
                if tray.center_y() > work.center_y() {
                    flags |= TPM_BOTTOMALIGN;
                } else {
                    flags |= TPM_TOPALIGN;
                }
                y = tray.center_y();
            }
            layout::PanelSide::Left => {
                flags |= TPM_LEFTALIGN;
                x = work.x + margin;
                if tray.center_y() > work.center_y() {
                    flags |= TPM_BOTTOMALIGN;
                } else {
                    flags |= TPM_TOPALIGN;
                }
                y = tray.center_y();
            }
        }

        let owner = self
            .tray_window
            .or_else(|| self.panel.as_ref().map(|p| p.window.hwnd()))
            .unwrap_or(0);
        if owner == 0 {
            return;
        }
        let hmenu = self.menu.hpopupmenu() as *mut std::ffi::c_void;
        let command = unsafe {
            SetForegroundWindow(owner as *mut std::ffi::c_void);
            let command = TrackPopupMenu(
                hmenu,
                flags,
                x,
                y,
                0,
                owner as *mut std::ffi::c_void,
                std::ptr::null(),
            );
            PostMessageW(owner as *mut std::ffi::c_void, WM_NULL, 0, 0);
            command
        };
        if command <= 0 {
            return;
        }

        // TrackPopupMenu + TPM_RETURNCMD 只返回数字命令 ID，这里按位置映射回字符串 id。
        let items = self.menu.items();
        let mut selected: Option<String> = None;
        unsafe {
            let count = GetMenuItemCount(hmenu);
            for position in 0..count {
                if GetMenuItemID(hmenu, position) as i32 == command {
                    if let Some(item) = items.get(position as usize) {
                        selected = Some(item.id().0.clone());
                    }
                    break;
                }
            }
        }
        if let Some(id) = selected {
            self.handle_menu_id(&id, elwt, cf);
        }
    }

    fn on_menu(
        &mut self,
        e: &MenuEvent,
        elwt: &EventLoopWindowTarget<UserEvent>,
        cf: &mut ControlFlow,
    ) {
        self.handle_menu_id(e.id.0.as_str(), elwt, cf);
    }

    fn handle_menu_id(
        &mut self,
        id: &str,
        elwt: &EventLoopWindowTarget<UserEvent>,
        cf: &mut ControlFlow,
    ) {
        if id == "open" {
            self.toggle_panel(elwt);
        } else if id == "install" {
            self.show_panel(elwt);
            self.push_panel("window.xshellPanel && window.xshellPanel.startInstall();");
        } else if id == "retract_click_through" {
            self.retract_overlay_click_through();
        } else if id == "autostart" {
            self.toggle_autostart();
        } else if id == "data_root" {
            self.open_data_root();
        } else if id == "check_update" {
            self.start_self_update_check(true);
        } else if id == "about" {
            self.show_about(elwt);
        } else if id == "quit" {
            self.capture_panel_size();
            self.save_panel_pref();
            // 退出前把壳自留热键注销掉（进程退出系统也会回收，这里显式收尾）。
            hotkey::unregister_safety();
            *cf = ControlFlow::Exit;
        }
    }

    fn toggle_panel(&mut self, elwt: &EventLoopWindowTarget<UserEvent>) {
        if self.panel_visible() {
            self.hide_panel(HideReason::Programmatic);
        } else {
            self.show_panel(elwt);
        }
    }

    fn panel_visible(&self) -> bool {
        self.panel
            .as_ref()
            .map(|p| p.window.is_visible())
            .unwrap_or(false)
    }

    fn show_panel(&mut self, elwt: &EventLoopWindowTarget<UserEvent>) {
        // 最大化时保持最大化：不能再按托盘重排（重排会改掉「还原」后的矩形/尺寸）。
        let maximized = self
            .panel
            .as_ref()
            .map(|p| p.window.is_maximized())
            .unwrap_or(false);
        if !maximized {
            self.relayout_panel(elwt);
        }
        self.set_panel_maximized(maximized);
        let Some(p) = self.panel.as_ref() else { return };
        p.window.set_visible(true);
        p.window.set_focus();
        let _ = p.webview.focus();
        self.shown_at = Some(Instant::now());

        let payload = json!({
            "side": self.panel_side.as_str(),
            "grips": layout::ResizeDir::grips_for(self.panel_side),
            "theme": self.panel_pref.theme.as_str(),
            "version": model::SHELL_VERSION,
            "autostart": self.autostart,
            "maximized": maximized,
        });
        self.push_panel(&format!(
            "window.xshellPanel && window.xshellPanel.onShow({payload});"
        ));
        if let Some(msg) = self.alert.take() {
            self.push_alert(&msg);
        }
    }

    fn hide_panel(&mut self, reason: HideReason) {
        let restored = if let Some(p) = self.panel.as_ref() {
            let maximized = p.window.is_maximized();
            if maximized {
                // 托盘面板每次打开都从贴边的小面板开始：收进托盘前先退出最大化。
                p.window.set_maximized(false);
            }
            if p.window.is_visible() {
                p.window.set_visible(false);
            }
            maximized
        } else {
            false
        };
        if restored {
            self.set_panel_maximized(false);
        }
        self.resize = None;
        if reason == HideReason::Focus {
            self.hidden_at = Some(Instant::now());
        }
    }

    /// 重新按「托盘所在边 + 显示器工作区」摆放面板，并把尺寸收敛到可用空间。
    fn relayout_panel(&mut self, elwt: &EventLoopWindowTarget<UserEvent>) {
        let (point, tray) = match self.last_tray_rect {
            Some(r) => {
                let x = r.position.x.round() as i32;
                let y = r.position.y.round() as i32;
                let w = r.size.width as i32;
                let h = r.size.height as i32;
                (
                    Some((x + w / 2, y + h / 2)),
                    Some(layout::Rect::new(x, y, w, h)),
                )
            }
            None => (None, None),
        };

        let (monitor, work) = point
            .and_then(|(x, y)| layout::work_area_at(x, y))
            .or_else(layout::primary_work_area)
            .unwrap_or_else(|| {
                (
                    layout::Rect::new(0, 0, 1920, 1080),
                    layout::Rect::new(0, 0, 1920, 1040),
                )
            });

        let scale = point
            .map(|(x, y)| scale_factor_at(elwt, x, y))
            .unwrap_or(self.panel_scale);

        let desired = (
            (self.panel_pref.width * scale).round() as i32,
            (self.panel_pref.height * scale).round() as i32,
        );
        let min = (
            (PANEL_MIN_W * scale).round() as i32,
            (PANEL_MIN_H * scale).round() as i32,
        );
        let gap = (layout::PANEL_GAP as f64 * scale).round() as i32;
        let margin = (layout::SCREEN_MARGIN as f64 * scale).round() as i32;
        let placement = layout::place_panel(&layout::PlacementRequest {
            tray,
            monitor,
            work,
            desired,
            min,
            gap,
            margin,
        });

        if let Some(p) = self.panel.as_ref() {
            layout::set_window_rect(
                p.window.hwnd(),
                layout::Rect::new(
                    placement.position.0,
                    placement.position.1,
                    placement.size.0,
                    placement.size.1,
                ),
            );
        }

        self.panel_side = placement.side;
        self.panel_work = work;
        self.panel_scale = scale;
    }

    /// 把窗口当前尺寸换算成逻辑像素并记入偏好（仅在用户主动改尺寸后调用）。
    fn capture_panel_size(&mut self) {
        let Some(p) = self.panel.as_ref() else { return };
        // 与摆放 / 拖拽一致，统一记外框尺寸，避免每轮显示被内框差值吃掉一点点。
        let size = p.window.outer_size();
        let scale = p.window.scale_factor().max(0.1);
        self.panel_pref.width = size.width as f64 / scale;
        self.panel_pref.height = size.height as f64 / scale;
        self.panel_pref = self.panel_pref.sanitized();
    }

    fn save_panel_pref(&self) {
        // 保留自动快照设置等其它字段，不能因为拖动面板把备份策略重置。
        let mut cfg = paths::load_config();
        cfg.data_root = Some(self.core.data_root.root.clone());
        cfg.panel = self.panel_pref;
        cfg.autostart = self.autostart;
        let _ = paths::save_config(&cfg);
    }

    /// 切换开机自启（托盘菜单项）；失败时用原生对话框告知——托盘里没有面板内的 toast。
    fn toggle_autostart(&mut self) {
        let want = !self.autostart;
        if let Err(msg) = self.apply_autostart(want) {
            rfd::MessageDialog::new()
                .set_title("XShell")
                .set_description(msg)
                .set_level(rfd::MessageLevel::Error)
                .show();
        }
    }

    /// 写入 / 删除 HKCU 自启项，并把**实际状态**回写到内存、托盘勾选、`config.json` 与审计。
    ///
    /// 以注册表复核结果为准（而不是 `sync` 的返回值）：写失败时不能让界面显示成「已开启」。
    fn apply_autostart(&mut self, wanted: bool) -> Result<bool, String> {
        let exe = std::env::current_exe().map_err(|e| format!("无法定位自身路径：{e}"))?;
        let _ = autostart::sync(&exe, wanted);
        self.autostart = autostart::is_enabled();
        self.mi_autostart.set_checked(self.autostart);
        self.save_panel_pref();
        self.core.audit.record(
            "shell.autostart",
            None,
            json!({ "enabled": self.autostart, "wanted": wanted }),
        );
        if self.autostart == wanted {
            return Ok(self.autostart);
        }
        Err(if wanted {
            "写入开机自启项失败（HKCU 注册表可能被策略锁定）。"
        } else {
            "删除开机自启项失败（HKCU 注册表可能被策略锁定）。"
        }
        .to_string())
    }

    fn push_panel(&self, js: &str) {
        if let Some(p) = self.panel.as_ref() {
            let _ = p.webview.evaluate_script(js);
        }
    }

    /// 同步面板最大化状态；变化时推给页面换「最大化 / 还原」图标。
    fn set_panel_maximized(&mut self, maximized: bool) {
        if self.panel_maximized == maximized {
            return;
        }
        self.panel_maximized = maximized;
        self.push_panel(&format!(
            "window.xshellPanel && window.xshellPanel.onWindowState({{ \"maximized\": {maximized} }});"
        ));
    }

    /// 在面板顶部展示一条一次性安全提示（同时缓存，待面板下次打开时再显示一次）。
    fn push_alert(&mut self, msg: &str) {
        self.alert = Some(msg.to_string());
        self.push_panel(&format!(
            "window.xshellPanel && window.xshellPanel.onAlert({});",
            js_lit(msg)
        ));
    }

    /// v0.8：面板里「启动插件」——同步校验、异步拉起（面板随后轮询 svc_state 看结果）。
    fn panel_start_service(&mut self, app_id: &str, id: &str) -> Result<(), CapError> {
        let decl = self.svc_decl(app_id, id)?;
        let dest = self.svc_exe_path(app_id, &decl);
        if !dest.is_file() {
            let msg = "插件未安装：请在应用窗口里点「启用插件」".to_string();
            self.svc.set_last_error(app_id, id, Some(msg.clone()));
            return Err(CapError::new("ENOENT", msg));
        }
        let exe = dest.to_string_lossy().to_string();
        if !self.svc_approval_matches(app_id, &decl, exe.clone())? {
            let msg = "manifest 与已确认的插件版本不一致：请在应用里重新启用".to_string();
            self.svc.set_last_error(app_id, id, Some(msg.clone()));
            return Err(CapError::new("EPERM", msg));
        }
        let appdata = self.core.data_root.app_data_dir(app_id);
        let origin = self.app_origin(app_id);
        let spawn_secrets = match self.resolve_spawn_secrets(app_id, &decl) {
            Ok(s) => s,
            Err(e) => {
                self.svc.set_last_error(app_id, id, Some(e.clone()));
                return Err(CapError::new("EPERM", e));
            }
        };
        let mut spec = self.svc_spec(&decl, exe);
        spec.args = spec
            .args
            .iter()
            .map(|a| {
                a.replace("{appdata}", &appdata.to_string_lossy())
                    .replace("{origin}", &origin)
            })
            .collect();
        spec.cwd = Some(appdata.join("svc").join(&decl.id));
        let svc = self.svc.clone();
        let app = app_id.to_string();
        let sid = decl.id.clone();
        std::thread::spawn(move || {
            let r = match spawn_secrets {
                Some(sec) => svc.start_with_secrets(&app, &spec, Some(&sec)),
                None => svc.start(&app, &spec),
            };
            match r {
                Ok(_) => svc.set_last_error(&app, &sid, None),
                Err(e) => svc.set_last_error(&app, &sid, Some(e)),
            }
        });
        Ok(())
    }

    fn open_data_root(&self) {
        let _ = std::process::Command::new("explorer")
            .arg(self.core.data_root.root.as_os_str())
            .spawn();
    }

    /// 「关于」：打开面板并切到关于页。
    ///
    /// 壳 UI 一律本地渲染（§2），所以不再用系统 MessageBox：面板里能放图标、能滚动、
    /// 能一键复制诊断信息，深色/浅色也跟着面板走。
    fn show_about(&mut self, elwt: &EventLoopWindowTarget<UserEvent>) {
        self.show_panel(elwt);
        self.push_panel(&format!(
            "window.xshellPanel && window.xshellPanel.showAbout({});",
            self.sys_info()
        ));
    }

    /// 关于页与 `shell.info` 共用的同一份信息：构建事实 + 这台机器上的运行位置。
    fn sys_info(&self) -> Value {
        let data_root = self.core.data_root.root.to_string_lossy().to_string();
        let config_path = paths::config_path().to_string_lossy().to_string();
        let audit_dir = self.core.audit.dir().to_string_lossy().to_string();
        let autostart = if self.autostart { "on" } else { "off" };
        json!({
            "name": model::APP_NAME,
            "version": model::SHELL_VERSION,
            "bridge_version": model::BRIDGE_VERSION,
            "caps": model::CAPS.iter().map(|c| json!({ "name": c.name, "since": c.since })).collect::<Vec<_>>(),
            "build": {
                "commit": build_info::COMMIT,
                "dirty": build_info::dirty(),
                "dirty_text": build_info::dirtiness(),
                "commit_date": build_info::COMMIT_DATE,
                "time": build_info::BUILD_TIME,
                "profile": build_info::PROFILE,
                "target": build_info::TARGET,
            },
            "summary": build_info::summary(),
            "data_root": data_root,
            "config_path": config_path,
            "audit_dir": audit_dir,
            "autostart": self.autostart,
            "license": build_info::LICENSE,
            "repo": build_info::REPO,
            // 复制到剪贴板的整块文本由 Rust 侧拼装：字段口径只在这一个地方维护。
            "diagnostics": build_info::diagnostics(&[
                ("data_root", data_root),
                ("config", config_path),
                ("audit", audit_dir),
                ("autostart", autostart.to_string()),
            ]),
        })
    }

    // -------------------- 壳页面命令分发 --------------------

    fn on_panel_ipc(
        &mut self,
        body: &str,
        elwt: &EventLoopWindowTarget<UserEvent>,
        cf: &mut ControlFlow,
    ) {
        let Some(env) = bridge::parse_shell(body) else {
            return;
        };
        let result = self.dispatch_panel(&env.cmd, &env.args, elwt, cf);
        let js = bridge::shell_result_js(&env.id, &result);
        self.push_panel(&js);
    }

    fn dispatch_panel(
        &mut self,
        cmd: &str,
        args: &Value,
        elwt: &EventLoopWindowTarget<UserEvent>,
        cf: &mut ControlFlow,
    ) -> Result<Value, CapError> {
        let ioe = |e: anyhow::Error| CapError::new("EIO", e.to_string());

        match cmd {
            "apps.list" => {
                let running = self.running_set();
                let views = self.core.list_views(&running).map_err(ioe)?;
                // 每个应用多带一个「有更新待确认」标记（定时检查写进 meta），面板据此显示小红点。
                let apps: Vec<Value> = views
                    .iter()
                    .map(|v| {
                        let mut val = serde_json::to_value(v).unwrap_or_else(|_| json!({}));
                        val["pending_update"] = json!(self.update_pending(&v.app_id));
                        // v0.8.2：面板「插件…」菜单要知道哪些应用声明了本机插件。
                        val["svc_count"] = json!(
                            self.svc_decls_owned(&v.app_id)
                                .map(|d| d.len())
                                .unwrap_or(0)
                        );
                        val
                    })
                    .collect();
                Ok(json!({ "apps": apps }))
            }
            "apps.open" => {
                let app_id = str_arg(args, "app_id")?;
                self.open_app(&app_id, elwt).map_err(ioe)?;
                Ok(json!({ "ok": true }))
            }
            "apps.stop" => {
                let app_id = str_arg(args, "app_id")?;
                self.close_app(&app_id);
                Ok(json!({ "ok": true }))
            }
            // ---------- v0.8：插件管理面（面板「插件…」） ----------
            "apps.svc_state" => {
                let app_id = str_arg(args, "app_id")?;
                let decls = self.svc_decls_owned(&app_id)?;
                let bindings: std::collections::HashMap<String, String> = self
                    .core
                    .db
                    .list_svc_secrets_of_app(&app_id)
                    .unwrap_or_default()
                    .into_iter()
                    .collect();
                let mut services = Vec::new();
                for d in &decls {
                    let exe_path = self.svc_exe_path(&app_id, d);
                    let exe = exe_path.to_string_lossy().to_string();
                    let approved = self.svc_approval_matches(&app_id, d, exe).unwrap_or(false);
                    let purposes: Vec<Value> = d
                        .effective_secrets()
                        .iter()
                        .map(|(s, gateway)| {
                            json!({
                                "purpose": s.purpose,
                                "profile": bindings.get(&s.purpose),
                                "env": s.env,
                                "gateway": gateway,
                            })
                        })
                        .collect();
                    services.push(json!({
                        "id": d.id,
                        "name": d.name,
                        "installed": exe_path.is_file(),
                        "running": self.svc.status(&app_id, &d.id).is_some(),
                        "approved": approved,
                        "auth": match d.auth {
                            service::SvcAuth::Shell => "shell",
                            service::SvcAuth::None => "none",
                        },
                        "purposes": purposes,
                        "last_error": self.svc.last_error(&app_id, &d.id).map(|(m, ts)| {
                            json!({ "message": m, "at": ts })
                        }),
                    }));
                }
                Ok(json!({
                    "services": services,
                    "data_dir": self.core.data_root.app_data_dir(&app_id).to_string_lossy(),
                }))
            }
            // v0.8.4：面板「插件」页——一次列出所有应用的本机插件（含凭据绑定与状态）。
            "apps.svc_all" => {
                let views = self.core.list_views(&self.running_set()).map_err(ioe)?;
                let mut plugins = Vec::new();
                for v in &views {
                    let decls = match self.svc_decls_owned(&v.app_id) {
                        Ok(d) => d,
                        Err(_) => continue,
                    };
                    if decls.is_empty() {
                        continue;
                    }
                    let bindings: std::collections::HashMap<String, String> = self
                        .core
                        .db
                        .list_svc_secrets_of_app(&v.app_id)
                        .unwrap_or_default()
                        .into_iter()
                        .collect();
                    for d in &decls {
                        let exe_path = self.svc_exe_path(&v.app_id, d);
                        let exe = exe_path.to_string_lossy().to_string();
                        let approved = self
                            .svc_approval_matches(&v.app_id, d, exe)
                            .unwrap_or(false);
                        let purposes: Vec<Value> = d
                            .effective_secrets()
                            .iter()
                            .map(|(s, gateway)| {
                                json!({
                                    "purpose": s.purpose,
                                    "profile": bindings.get(&s.purpose),
                                    "env": s.env,
                                    "gateway": gateway,
                                })
                            })
                            .collect();
                        plugins.push(json!({
                            "app_id": v.app_id,
                            "app_name": v.name,
                            "id": d.id,
                            "name": d.name,
                            "installed": exe_path.is_file(),
                            "running": self.svc.status(&v.app_id, &d.id).is_some(),
                            "approved": approved,
                            "auth": match d.auth {
                                service::SvcAuth::Shell => "shell",
                                service::SvcAuth::None => "none",
                            },
                            "purposes": purposes,
                            "last_error": self.svc.last_error(&v.app_id, &d.id).map(|(m, ts)| {
                                json!({ "message": m, "at": ts })
                            }),
                            "data_dir": self
                                .core
                                .data_root
                                .app_data_dir(&v.app_id)
                                .to_string_lossy(),
                        }));
                    }
                }
                Ok(json!({
                    "plugins": plugins,
                    "shared_plugins": self.shared_plugin_list(),
                }))
            }
            "apps.svc_start" => {
                let app_id = str_arg(args, "app_id")?;
                let id = str_arg(args, "id")?;
                self.panel_start_service(&app_id, &id)?;
                Ok(json!({ "ok": true, "async": true }))
            }
            "apps.svc_restart" => {
                let app_id = str_arg(args, "app_id")?;
                let id = str_arg(args, "id")?;
                self.svc.stop(&app_id, &id);
                self.panel_start_service(&app_id, &id)?;
                Ok(json!({ "ok": true, "async": true }))
            }
            "apps.svc_stop" => {
                let app_id = str_arg(args, "app_id")?;
                let id = str_arg(args, "id")?;
                let stopped = self.svc.stop(&app_id, &id);
                self.svc.set_last_error(&app_id, &id, None);
                Ok(json!({ "ok": true, "stopped": stopped }))
            }
            "apps.svc_forget" => {
                let app_id = str_arg(args, "app_id")?;
                let id = str_arg(args, "id")?;
                self.svc.stop(&app_id, &id);
                self.svc.set_last_error(&app_id, &id, None);
                self.core
                    .db
                    .delete_svc_approval(&app_id, &id)
                    .map_err(ioe)?;
                Ok(json!({ "ok": true }))
            }
            "apps.svc_open_data" => {
                let app_id = str_arg(args, "app_id")?;
                let dir = self.core.data_root.app_data_dir(&app_id);
                let _ = std::process::Command::new("explorer")
                    .arg(dir.as_os_str())
                    .spawn();
                Ok(json!({ "ok": true }))
            }
            // ---------- v0.9：壳内置插件（凭据管理 / 腾讯云 COS） ----------
            "builtins.list" => {
                let cfg = cos::ConfigStore::new(&self.core.data_root.root).load();
                let profile_count = secrets::Profiles::new(&self.core.data_root.root)
                    .load()
                    .len();
                let enabled_bindings = self
                    .core
                    .db
                    .list_storage_bindings()
                    .map_err(ioe)?
                    .into_iter()
                    .filter(|b| b.enabled)
                    .count();
                Ok(json!({
                    "builtins": [
                        {
                            "id": "credentials",
                            "name": "凭据管理",
                            "enabled": true,
                            "configured": true,
                            "detail": format!("{profile_count} 个凭据档案"),
                        },
                        {
                            "id": "cos",
                            "name": "腾讯云 COS",
                            "enabled": cfg.enabled,
                            "configured": cfg.is_ready(),
                            "detail": if cfg.enabled {
                                format!("已启用 · {enabled_bindings} 个应用已绑定")
                            } else {
                                "未启用".to_string()
                            },
                        },
                    ]
                }))
            }
            "cos.state" => {
                let cfg = cos::ConfigStore::new(&self.core.data_root.root).load();
                let profiles: Vec<Value> = secrets::Profiles::new(&self.core.data_root.root)
                    .load()
                    .into_iter()
                    .map(|p| {
                        json!({
                            "id": p.id,
                            "kind": p.kind,
                            "note": p.note,
                            "app_id": p.app_id,
                            "allowed_apps": p.allowed_apps,
                        })
                    })
                    .collect();
                Ok(json!({
                    "config": cfg,
                    "profiles": profiles,
                    "backup": crate::paths::load_config().backup.sanitized(),
                    "backupLastError": self
                        .core
                        .db
                        .get_meta("backup.last_error")
                        .ok()
                        .flatten()
                        .filter(|s| !s.trim().is_empty()),
                    "backupSyncError": self
                        .core
                        .db
                        .get_meta(backup::META_SYNC_ERROR)
                        .ok()
                        .flatten()
                        .filter(|s| !s.trim().is_empty()),
                }))
            }
            "cos.save" => {
                let enabled = args
                    .get("enabled")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false);
                let connection_id = args
                    .get("connection_id")
                    .or_else(|| args.get("profile_id"))
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .trim()
                    .to_string();
                let bucket = args
                    .get("bucket")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .trim()
                    .to_string();
                let region = args
                    .get("region")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .trim()
                    .to_string();
                if !bucket.is_empty() && !cos::valid_bucket(&bucket) {
                    return Err(CapError::new("EINVAL", "桶名不合法"));
                }
                if !region.is_empty() && !cos::valid_region(&region) {
                    return Err(CapError::new("EINVAL", "地域不合法"));
                }
                let secret_id = args
                    .get("secret_id")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .trim()
                    .to_string();
                let secret_key = args
                    .get("secret_key")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .trim()
                    .to_string();
                if !connection_id.is_empty() && !secrets::valid_id(&connection_id) {
                    return Err(CapError::new(
                        "EINVAL",
                        "连接 id 只能是小写字母/数字/-/_，长度 1..40",
                    ));
                }
                if secret_id.is_empty() != secret_key.is_empty() {
                    return Err(CapError::new(
                        "EINVAL",
                        "SecretId 和 SecretKey 必须一起填写",
                    ));
                }
                if !secret_id.is_empty() && connection_id.is_empty() {
                    return Err(CapError::new(
                        "EINVAL",
                        "填写 SecretId/SecretKey 前先填写连接 id",
                    ));
                }
                let key_target = format!("xshell/cos/{connection_id}");
                let mut credentials_saved = false;
                if !secret_id.is_empty() {
                    crate::credstore::write_generic(&key_target, &secret_id, &secret_key)
                        .map_err(|e| CapError::new("EIO", e))?;
                    let profiles = secrets::Profiles::new(&self.core.data_root.root);
                    let mut p = profiles.get(&connection_id).unwrap_or_default();
                    p.id = connection_id.clone();
                    if p.kind.is_empty() {
                        p.kind = "cos".into();
                    }
                    p.access_target = key_target.clone();
                    p.secret_target.clear();
                    if p.note.trim().is_empty() {
                        p.note = "壳 COS 连接".into();
                    }
                    profiles.upsert(p).map_err(|e| CapError::new("EIO", e))?;
                    credentials_saved = true;
                }
                let make_default = args
                    .get("make_default")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false);
                let store = cos::ConfigStore::new(&self.core.data_root.root);
                let mut cfg = store.load();
                if !connection_id.is_empty() {
                    let conn = cos::Connection {
                        id: connection_id.clone(),
                        bucket: bucket.clone(),
                        region: region.clone(),
                    };
                    if let Some(old) = cfg.connections.iter_mut().find(|c| c.id == connection_id) {
                        *old = conn;
                    } else {
                        cfg.connections.push(conn);
                    }
                    let default_missing = cfg.default_connection.trim().is_empty()
                        || !cfg
                            .connections
                            .iter()
                            .any(|c| c.id == cfg.default_connection);
                    if make_default || default_missing {
                        cfg.default_connection = connection_id.clone();
                    }
                }
                cfg.enabled = enabled;
                cfg.normalize();
                if enabled {
                    if cfg.profile_id.is_empty() {
                        return Err(CapError::new("EINVAL", "启用 COS 需要先保存默认连接"));
                    }
                    let profiles = secrets::Profiles::new(&self.core.data_root.root);
                    profiles.get(&cfg.profile_id).ok_or_else(|| {
                        CapError::new(
                            "EINVAL",
                            "默认连接不存在；新连接需要填写 SecretId/SecretKey",
                        )
                    })?;
                    if !cos::valid_bucket(&cfg.bucket) {
                        return Err(CapError::new("EINVAL", "启用 COS 需要填写合法的桶名"));
                    }
                    if !cos::valid_region(&cfg.region) {
                        return Err(CapError::new("EINVAL", "启用 COS 需要填写合法的地域"));
                    }
                }
                store.save(&cfg).map_err(|e| CapError::new("EIO", e))?;
                self.core.audit.record(
                    "cos.config",
                    None,
                    json!({
                        "enabled": cfg.enabled,
                        "connection": cfg.profile_id,
                        "defaultConnection": cfg.default_connection,
                        "connections": cfg.connections.len(),
                        "bucket": cfg.bucket,
                        "region": cfg.region,
                        "credentialsSaved": credentials_saved,
                    }),
                );
                Ok(json!({ "ok": true, "config": cfg, "credentialsSaved": credentials_saved }))
            }
            "cos.list_buckets" => {
                let profile_id = str_arg(args, "profile_id")?;
                let region = args
                    .get("region")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .trim()
                    .to_string();
                if !cos::valid_region(&region) {
                    return Err(CapError::new("EINVAL", "先填写合法的地域再列桶"));
                }
                let profile = secrets::Profiles::new(&self.core.data_root.root)
                    .get(&profile_id)
                    .ok_or_else(|| CapError::new("EINVAL", "凭据档案不存在"))?;
                let (access_key, secret_key) = match profile.read_values() {
                    Ok(v) => {
                        self.core.audit.record(
                            "secret.read",
                            None,
                            json!({ "profile": profile_id, "caller": "cos.list_buckets", "ok": true }),
                        );
                        v
                    }
                    Err(e) => {
                        self.core.audit.record(
                            "secret.read",
                            None,
                            json!({ "profile": profile_id, "caller": "cos.list_buckets", "ok": false }),
                        );
                        return Err(CapError::new("EIO", e));
                    }
                };
                let creds = cos::Creds {
                    access_key,
                    secret_key,
                };
                let buckets = cos::Client::new()
                    .list_buckets(&creds, &region)
                    .map_err(|e| CapError::new("EIO", e))?;
                Ok(json!({ "buckets": buckets }))
            }
            "cos.create_bucket" => {
                let profile_id = str_arg(args, "profile_id")?;
                let bucket = args
                    .get("bucket")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .trim()
                    .to_string();
                let region = args
                    .get("region")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .trim()
                    .to_string();
                if !cos::valid_bucket(&bucket) || !cos::valid_region(&region) {
                    return Err(CapError::new("EINVAL", "桶名或地域不合法"));
                }
                let profile = secrets::Profiles::new(&self.core.data_root.root)
                    .get(&profile_id)
                    .ok_or_else(|| CapError::new("EINVAL", "连接不存在，请先保存连接"))?;
                let (access_key, secret_key) = match profile.read_values() {
                    Ok(v) => {
                        self.core.audit.record(
                            "secret.read",
                            None,
                            json!({ "profile": profile_id, "caller": "cos.create_bucket", "ok": true }),
                        );
                        v
                    }
                    Err(e) => {
                        self.core.audit.record(
                            "secret.read",
                            None,
                            json!({ "profile": profile_id, "caller": "cos.create_bucket", "ok": false }),
                        );
                        return Err(CapError::new("EIO", e));
                    }
                };
                let creds = cos::Creds {
                    access_key,
                    secret_key,
                };
                cos::Client::new()
                    .create_bucket(&creds, &bucket, &region)
                    .map_err(|e| CapError::new("EIO", e))?;
                self.core.audit.record(
                    "cos.create_bucket",
                    None,
                    json!({ "connection": profile_id, "bucket": bucket, "region": region }),
                );
                Ok(json!({ "ok": true, "bucket": bucket, "region": region }))
            }
            "storage.override.get" => {
                let app_id = str_arg(args, "app_id")?;
                let cfg = cos::ConfigStore::new(&self.core.data_root.root).load();
                let override_row = self.core.db.get_storage_override(&app_id).map_err(ioe)?;
                let connections: Vec<Value> = cfg
                    .connections
                    .iter()
                    .map(|c| {
                        json!({
                            "id": c.id,
                            "bucket": c.bucket,
                            "region": c.region,
                            "isDefault": c.id == cfg.default_connection,
                        })
                    })
                    .collect();
                Ok(json!({
                    "defaultConnection": cfg.default_connection,
                    "override": override_row.map(|o| json!({
                        "connection_id": o.connection_id,
                        "enabled": o.enabled,
                    })),
                    "connections": connections,
                }))
            }
            "storage.override.save" => {
                let app_id = str_arg(args, "app_id")?;
                let connection_id = args
                    .get("connection_id")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .trim()
                    .to_string();
                let enabled = args
                    .get("enabled")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(true);
                let _ = self.core.db.get_app(&app_id).map_err(ioe)?;
                if connection_id.is_empty() {
                    let removed_override =
                        self.core.db.delete_storage_override(&app_id).map_err(ioe)?;
                    self.core.audit.record(
                        "storage.override.save",
                        Some(&app_id),
                        json!({
                            "cleared": true,
                            "removedOverride": removed_override,
                        }),
                    );
                    return Ok(json!({ "ok": true, "cleared": true }));
                }
                let cfg = cos::ConfigStore::new(&self.core.data_root.root).load();
                let connection = cfg
                    .connections
                    .iter()
                    .find(|c| c.id == connection_id)
                    .ok_or_else(|| CapError::new("EINVAL", "壳 COS 连接不存在"))?;
                if !cos::valid_bucket(&connection.bucket) || !cos::valid_region(&connection.region)
                {
                    return Err(CapError::new("EINVAL", "壳 COS 连接的桶或地域不合法"));
                }
                let row = model::StorageOverride {
                    app_id: app_id.clone(),
                    connection_id: connection.id.clone(),
                    enabled,
                    updated_at: util::now_ms(),
                };
                self.core.db.upsert_storage_override(&row).map_err(ioe)?;
                self.core.audit.record(
                    "storage.override.save",
                    Some(&app_id),
                    json!({
                        "connection": row.connection_id,
                        "enabled": row.enabled,
                    }),
                );
                Ok(json!({
                    "ok": true,
                    "override": {
                        "connection_id": row.connection_id,
                        "enabled": row.enabled,
                    }
                }))
            }
            "backup.create" => {
                let (cfg, creds) = self.cos_shell_ctx("backup.create")?;
                let result =
                    backup::create(&self.core, &cos::Client::new(), &creds, &cfg, "manual")
                        .map_err(|e| CapError::new("EIO", e))?;
                self.core.audit.record(
                    "backup.create",
                    None,
                    json!({ "id": result.get("id"), "files": result.get("files") }),
                );
                Ok(result)
            }
            "backup.list" => {
                let (cfg, creds) = self.cos_shell_ctx("backup.list")?;
                let mut v = backup::list(&cos::Client::new(), &creds, &cfg)
                    .map_err(|e| CapError::new("EIO", e))?;
                if let Some(obj) = v.as_object_mut() {
                    let pending = self
                        .core
                        .db
                        .get_meta(backup::META_PENDING_SYNC)
                        .ok()
                        .flatten()
                        .and_then(|s| serde_json::from_str::<Value>(&s).ok());
                    let err = self
                        .core
                        .db
                        .get_meta(backup::META_SYNC_ERROR)
                        .ok()
                        .flatten()
                        .filter(|s| !s.trim().is_empty());
                    obj.insert("pendingSync".into(), pending.unwrap_or(Value::Null));
                    obj.insert("syncError".into(), json!(err));
                }
                Ok(v)
            }
            "backup.delete" => {
                let id = str_arg(args, "id")?;
                if !backup::valid_backup_id(&id) {
                    return Err(CapError::new("EINVAL", "备份 id 不合法"));
                }
                let (cfg, creds) = self.cos_shell_ctx("backup.delete")?;
                let result = backup::delete(&cos::Client::new(), &creds, &cfg, &id)
                    .map_err(|e| CapError::new("EIO", e))?;
                // 只清理“当前最后一份 auto”的去重依据；删旧快照不应让下一轮重复上传。
                // 同时清 last_auto_at，下一次调度无需等满间隔即可重建。
                if id.ends_with("-auto") {
                    let last_id = self
                        .core
                        .db
                        .get_meta(backup::META_LAST_AUTO_ID)
                        .ok()
                        .flatten();
                    if last_id.as_deref() == Some(id.as_str()) {
                        let _ = self.core.db.delete_meta(backup::META_LAST_AUTO_ID);
                        let _ = self.core.db.delete_meta(backup::META_LAST_AUTO_HASH);
                        let _ = self.core.db.delete_meta(backup::META_LAST_AUTO_AT);
                    }
                }
                self.core
                    .audit
                    .record("backup.delete", None, json!({ "id": id }));
                Ok(result)
            }
            "backup.sync.ack" => {
                let id = str_arg(args, "id")?;
                backup::ack_pending_sync(&self.core, &id).map_err(|e| CapError::new("EIO", e))?;
                self.core
                    .audit
                    .record("backup.sync.ack", None, json!({ "id": id }));
                Ok(json!({ "ok": true }))
            }
            "backup.settings.save" => {
                let mut shell = crate::paths::load_config();
                let mut prefs = shell.backup;
                if let Some(v) = args.get("auto").and_then(|v| v.as_bool()) {
                    prefs.auto = v;
                }
                if let Some(v) = args.get("interval_hours").and_then(|v| v.as_u64()) {
                    prefs.interval_hours = v.min(u32::MAX as u64) as u32;
                }
                if let Some(v) = args.get("keep").and_then(|v| v.as_u64()) {
                    prefs.keep = v.min(u32::MAX as u64) as u32;
                }
                if let Some(v) = args.get("sync_auto").and_then(|v| v.as_bool()) {
                    prefs.sync_auto = v;
                }
                let prefs = prefs.sanitized();
                if prefs.auto || prefs.sync_auto {
                    let cos_cfg = cos::ConfigStore::new(&self.core.data_root.root).load();
                    if !cos_cfg.is_ready() {
                        return Err(CapError::new(
                            "EINVAL",
                            "开启自动快照/自动同步检查前先配置并启用壳内置 COS",
                        ));
                    }
                }
                shell.backup = prefs;
                crate::paths::save_config(&shell)
                    .map_err(|e| CapError::new("EIO", format!("保存自动快照设置失败：{e}")))?;
                if !prefs.auto {
                    let _ = self.core.db.delete_meta("backup.last_error");
                }
                if !prefs.sync_auto {
                    let _ = self.core.db.delete_meta(backup::META_PENDING_SYNC);
                    let _ = self.core.db.delete_meta(backup::META_SYNC_ERROR);
                }
                self.core.audit.record(
                    "backup.settings",
                    None,
                    json!({
                        "auto": prefs.auto,
                        "intervalHours": prefs.interval_hours,
                        "keep": prefs.keep,
                        "syncAuto": prefs.sync_auto,
                    }),
                );
                Ok(json!({ "ok": true, "backup": prefs }))
            }
            "backup.preview" => {
                let id = str_arg(args, "id")?;
                let (cfg, creds) = self.cos_shell_ctx("backup.preview")?;
                backup::preview(
                    &self.core,
                    &cos::Client::new(),
                    &creds,
                    &cfg,
                    &id,
                    &self.running_set(),
                )
                .map_err(|e| CapError::new("EIO", e))
            }
            "backup.restore" => {
                let id = str_arg(args, "id")?;
                let acknowledge_privileges = args
                    .get("acknowledgePrivileges")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false);
                let state_hash = args
                    .get("stateHash")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string();
                let allow_unsigned = args
                    .get("allowUnsigned")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false);
                if !backup::valid_backup_id(&id) {
                    return Err(CapError::new("EINVAL", "备份 id 不合法"));
                }
                if state_hash.is_empty() {
                    return Err(CapError::new("EINVAL", "缺少预览哈希，请先查看备份预览"));
                }
                let (cfg, creds) = self.cos_shell_ctx("backup.restore")?;
                backup::preflight_restore(
                    &cos::Client::new(),
                    &creds,
                    &cfg,
                    &id,
                    &self.running_set(),
                    &state_hash,
                    acknowledge_privileges,
                    allow_unsigned,
                )
                .map_err(|e| CapError::new("EIO", e))?;
                // 恢复前先把当前状态打一份快照，失败可回退（设计稿 §7.4）。
                let safety =
                    backup::create(&self.core, &cos::Client::new(), &creds, &cfg, "safety")
                        .map_err(|e| {
                            CapError::new("EIO", format!("恢复前备份当前状态失败：{e}"))
                        })?;
                let safety_id = safety.get("id").cloned().unwrap_or(Value::Null);
                let mut result = match backup::restore(
                    &self.core,
                    &cos::Client::new(),
                    &creds,
                    &cfg,
                    &id,
                    &self.running_set(),
                    &state_hash,
                    acknowledge_privileges,
                    allow_unsigned,
                ) {
                    Ok(v) => v,
                    Err(e) => {
                        self.core.audit.record(
                            "backup.restore",
                            None,
                            json!({
                                "id": id,
                                "safety": safety_id,
                                "ok": false,
                                "error": e,
                            }),
                        );
                        return Err(CapError::new(
                            "EIO",
                            format!(
                                "{e}（恢复前快照：{}）",
                                safety_id.as_str().unwrap_or("unknown")
                            ),
                        ));
                    }
                };
                match migrate_legacy_storage_bindings(&self.core) {
                    Ok(Some(detail)) => {
                        self.core.audit.record("storage.migrate", None, detail);
                    }
                    Ok(None) => {}
                    Err(e) => {
                        if let Some(obj) = result.as_object_mut() {
                            obj.insert("storageMigrationError".into(), Value::String(e));
                        }
                    }
                }
                let _ = backup::ack_pending_sync(&self.core, &id);
                if let Some(obj) = result.as_object_mut() {
                    obj.insert("safetySnapshotId".into(), safety_id.clone());
                }
                self.panel_pref = crate::paths::load_config().panel.sanitized();
                self.core.audit.record(
                    "backup.restore",
                    None,
                    json!({
                        "id": id,
                        "safety": safety_id,
                        "permissions": result.get("permissions"),
                        "configFiles": result.get("configFiles"),
                    }),
                );
                Ok(result)
            }
            // ---------- v0.8：机器级凭据档案（面板「凭据档案」） ----------
            "secrets.list" => {
                let profiles = secrets::Profiles::new(&self.core.data_root.root);
                let mut out = Vec::new();
                for p in profiles.load() {
                    let refs: Vec<Value> = self
                        .core
                        .db
                        .list_svc_secrets_for_profile(&p.id)
                        .unwrap_or_default()
                        .into_iter()
                        .map(|(a, purpose)| json!({ "app_id": a, "purpose": purpose }))
                        .collect();
                    out.push(json!({
                        "id": p.id,
                        "kind": p.kind,
                        "access_target": p.access_target,
                        "secret_target": p.secret_target,
                        "app_id": p.app_id,
                        "note": p.note,
                        "allowed_apps": p.allowed_apps,
                        "refs": refs,
                    }));
                }
                Ok(json!({ "profiles": out }))
            }
            "secrets.upsert" => {
                let pv = args.get("profile").cloned().unwrap_or(Value::Null);
                let profile: secrets::Profile = serde_json::from_value(pv)
                    .map_err(|e| CapError::new("EINVAL", format!("档案字段不合法：{e}")))?;
                let profiles = secrets::Profiles::new(&self.core.data_root.root);
                profiles
                    .upsert(profile)
                    .map_err(|e| CapError::new("EINVAL", e))?;
                Ok(json!({ "ok": true }))
            }
            "secrets.test" => {
                let id = str_arg(args, "id")?;
                let profiles = secrets::Profiles::new(&self.core.data_root.root);
                let Some(p) = profiles.get(&id) else {
                    return Ok(json!({ "ok": false, "error": "档案不存在" }));
                };
                match p.check_readable() {
                    Ok(()) => Ok(json!({ "ok": true })),
                    Err(e) => Ok(json!({ "ok": false, "error": e })),
                }
            }
            "secrets.remove" => {
                let id = str_arg(args, "id")?;
                let refs = self
                    .core
                    .db
                    .list_svc_secrets_for_profile(&id)
                    .unwrap_or_default();
                let force = args.get("force").and_then(|v| v.as_bool()).unwrap_or(false);
                if !refs.is_empty() && !force {
                    return Err(CapError::new(
                        "EINVAL",
                        format!("还有 {} 处引用（先解除引用，或确认强制删除）", refs.len()),
                    ));
                }
                let profiles = secrets::Profiles::new(&self.core.data_root.root);
                let removed = profiles.remove(&id).map_err(|e| CapError::new("EIO", e))?;
                Ok(json!({ "removed": removed, "refs": refs.len() }))
            }
            "secrets.bind" => {
                let app_id = str_arg(args, "app_id")?;
                let purpose = str_arg(args, "purpose")?;
                let profile_id = str_arg(args, "profile")?;
                let profiles = secrets::Profiles::new(&self.core.data_root.root);
                let Some(profile) = profiles.get(&profile_id) else {
                    return Err(CapError::new("ENOENT", "凭据档案不存在"));
                };
                if !profile.allows(&app_id) {
                    return Err(CapError::new(
                        "EPERM",
                        "该档案没有授权给这个应用（先在面板「凭据档案」里勾选）",
                    ));
                }
                self.core
                    .db
                    .upsert_svc_secret(&app_id, &purpose, &profile_id)
                    .map_err(ioe)?;
                Ok(json!({ "ok": true }))
            }
            "secrets.unbind" => {
                let app_id = str_arg(args, "app_id")?;
                let purpose = str_arg(args, "purpose")?;
                self.core
                    .db
                    .remove_svc_secret(&app_id, &purpose)
                    .map_err(ioe)?;
                Ok(json!({ "ok": true }))
            }
            "apps.uninstall" => {
                let app_id = str_arg(args, "app_id")?;
                // 默认都保留：卸载只删"应用本身"，配置与应用数据要用户显式勾选才删（§4.3）
                let purge_config = args
                    .get("purge_config")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false);
                let purge_data = args
                    .get("purge_data")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false);
                self.uninstall(&app_id, purge_config, purge_data)
                    .map_err(ioe)?;
                Ok(json!({ "ok": true, "kept_config": !purge_config, "kept_data": !purge_data }))
            }
            // 残留数据（卸载时保留、但没重装的应用）：面板「其他数据」页用。
            // 与卸载同一条安全线：只认目录名，不认路径；还装着的应用拒绝。
            "data.orphans" => {
                let orphans = self.core.list_orphans().map_err(ioe)?;
                Ok(json!({ "orphans": orphans }))
            }
            "data.orphans.remove" => {
                let app_id = str_arg(args, "app_id")?;
                let remove_data = args
                    .get("remove_data")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(true);
                let remove_config = args
                    .get("remove_config")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(true);
                let freed = self
                    .core
                    .remove_orphan(&app_id, remove_data, remove_config)
                    .map_err(ioe)?;
                Ok(json!({ "ok": true, "freed": freed }))
            }
            "apps.perms" => {
                let app_id = str_arg(args, "app_id")?;
                let app = self
                    .core
                    .db
                    .get_app(&app_id)
                    .map_err(ioe)?
                    .ok_or_else(|| CapError::new("ENOENT", "应用不存在"))?;
                let (perms, _dirs) = self.core.perm_views(&app_id).map_err(ioe)?;
                // 目录视图带绝对路径 / stale 标记，**只**能出现在壳本地页。
                let dirs = self.core.dir_views(&app_id).map_err(ioe)?;
                // 权限族表：面板据此按域分组（顺序即展示顺序，单一真源在 model）。
                let mut families: Vec<Value> = PERM_FAMILIES
                    .iter()
                    .map(|f| json!({ "id": f.id, "label": f.label }))
                    .collect();
                // 有权限忘了登记族时，把「其他」也发给面板，保证它不会从页面上消失。
                if perms.iter().any(|p| p.family == FAMILY_OTHER) {
                    families.push(json!({
                        "id": FAMILY_OTHER,
                        "label": family_label(FAMILY_OTHER),
                    }));
                }
                Ok(json!({
                    "app": {
                        "app_id": app.app_id,
                        "name": app.name,
                        "origin": app.origin,
                        "start_url": app.start_url,
                        "declared_perms": app.declared_perms,
                        "declared_hosts": app.declared_hosts,
                    },
                    "perms": perms,
                    "perm_families": families,
                    "dirs": dirs,
                    "hotkeys": self.hotkeys_view(&app_id),
                    "windows": self.win_list(&app_id),
                    "net_hosts": self.core.db.list_net_hosts(&app_id).map_err(ioe)?.iter().map(|h| json!({
                        "host": h.host,
                        "port": h.port,
                        "scheme": h.scheme,
                        "approved_at": h.approved_at,
                    })).collect::<Vec<_>>(),
                    "net_types": self.core.db.list_net_types(&app_id).map_err(ioe)?.iter().map(|t| json!({
                        "kind": t.kind,
                        "approved_at": t.approved_at,
                    })).collect::<Vec<_>>(),
                    "downloads": self.downloads_view(&app_id),
                    "cache_bytes": self.cache_usage(&app_id),
                    "running": self.apps.contains_key(&app_id),
                    // 面板「插件（本机进程）」：只给 id / 是否确认过 / 是否在跑，**不给端口**
                    "services": self.core.db.list_svc_approvals(&app_id).map_err(ioe)?.iter()
                        .map(|(id, _hash, at)| json!({
                            "id": id,
                            "installed": true,
                            "running": self.svc.status(&app_id, id).is_some(),
                            "approved_at": at,
                        })).collect::<Vec<_>>(),
                }))
            }
            // 面板侧停止/忘记扩展：启动权仍只在应用手里（参数 hash 才可比对）
            "svc.panel_stop" => {
                let app_id = str_arg(args, "app_id")?;
                let id = str_arg(args, "id")?;
                let stopped = self.svc.stop(&app_id, &id);
                self.core.audit.record(
                    "svc.stop",
                    Some(&app_id),
                    json!({
                        "id": id, "by": "panel", "stopped": stopped,
                    }),
                );
                Ok(json!({ "stopped": stopped }))
            }
            "svc.panel_forget" => {
                let app_id = str_arg(args, "app_id")?;
                let id = str_arg(args, "id")?;
                let stopped = self.svc.stop(&app_id, &id);
                self.core
                    .db
                    .delete_svc_approval(&app_id, &id)
                    .map_err(ioe)?;
                self.core.audit.record(
                    "svc.forget",
                    Some(&app_id),
                    json!({
                        "id": id, "by": "panel", "stopped": stopped,
                    }),
                );
                Ok(json!({ "forgotten": true, "stopped": stopped }))
            }
            "apps.check_dir" => {
                let grant_id = str_arg(args, "grant_id")?;
                let grant = self
                    .core
                    .db
                    .get_dir_grant(&grant_id)
                    .map_err(ioe)?
                    .ok_or_else(|| CapError::new("ENOENT", "目录授权不存在"))?;
                if grant.is_external() {
                    let ok = grant
                        .host_root
                        .as_deref()
                        .map(|p| std::path::Path::new(p).is_dir())
                        .unwrap_or(false);
                    Ok(json!({ "ok": ok, "stale": !ok, "root_kind": "external" }))
                } else {
                    let ok = self.core.data_root.root.join(&grant.rel_path).is_dir();
                    Ok(json!({ "ok": ok, "stale": !ok, "root_kind": "data_root" }))
                }
            }
            "win.list" => {
                let app_id = str_arg(args, "app_id")?;
                Ok(json!({ "windows": self.win_list(&app_id) }))
            }
            "win.control" => {
                let app_id = str_arg(args, "app_id")?;
                let window_id = str_arg(args, "window_id")?;
                let action = str_arg(args, "action")?;
                let name = window_id
                    .strip_prefix("overlay:")
                    .ok_or_else(|| CapError::new("EINVAL", "只能控制浮层窗口"))?;
                let target = self
                    .find_overlay(&app_id, name)
                    .ok_or_else(|| CapError::new("ENOENT", "浮层不存在"))?;
                let wid = target.window.id();
                match action.as_str() {
                    "close" => self.close_overlay(wid, "panel"),
                    "toggle_click_through" => {
                        let next = !target.click_through;
                        overlay::set_click_through(&target.window, next, target.skip_taskbar)
                            .map_err(|m| CapError::new("EIO", m))?;
                        if let Some(o) = self.overlays.get_mut(&wid) {
                            o.click_through = next;
                        }
                        // 穿透不落库（见 `overlay::from_pref` 的说明）。
                        self.core.audit.record(
                            "win.set",
                            Some(&app_id),
                            json!({ "name": name, "click_through": next, "by": "panel" }),
                        );
                    }
                    "toggle_topmost" => {
                        let next = !target.topmost;
                        overlay::set_topmost(&target.window, next, target.skip_taskbar);
                        if let Some(o) = self.overlays.get_mut(&wid) {
                            o.topmost = next;
                        }
                        if let Ok(Some(mut p)) = self.core.db.get_overlay_pref(&app_id, name) {
                            p.topmost = next;
                            let _ = self.core.db.save_overlay_pref(&p);
                        }
                    }
                    other => {
                        return Err(CapError::new("EINVAL", format!("未知 action: {other}")));
                    }
                }
                Ok(json!({ "ok": true }))
            }
            "apps.hotkeys" => {
                let app_id = str_arg(args, "app_id")?;
                Ok(json!({ "bindings": self.hotkeys_view(&app_id) }))
            }
            "apps.bind_hotkey" => {
                let app_id = str_arg(args, "app_id")?;
                // 面板是受信页，但仍要求该 App 已获批 hotkey.global（否则注册了也不会投递）。
                if !self
                    .core
                    .db
                    .has_grant(&app_id, "hotkey.global")
                    .map_err(ioe)?
                {
                    return Err(CapError::new("EPERM", "该应用未获得 hotkey.global 权限"));
                }
                let accelerator = str_arg(args, "accelerator")?;
                let action = str_arg(args, "action")?;
                let title = args
                    .get("title")
                    .and_then(|v| v.as_str())
                    .map(|s| s.to_string());
                let mut bind_args = json!({ "accelerator": accelerator, "action": action });
                if let Some(t) = title {
                    bind_args["title"] = json!(t);
                }
                self.hotkey_bind(&app_id, &bind_args)
            }
            "apps.unbind_hotkey" => {
                let app_id = str_arg(args, "app_id")?;
                let binding_id = str_arg(args, "binding_id")?;
                self.hotkey_unbind(&app_id, &json!({ "binding_id": binding_id }))
            }
            "apps.set_hotkey_enabled" => {
                let _app_id = str_arg(args, "app_id")?;
                let binding_id = str_arg(args, "binding_id")?;
                let enabled = args
                    .get("enabled")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false);
                self.core
                    .db
                    .set_hotkey_enabled(&binding_id, enabled)
                    .map_err(ioe)?;
                if !enabled {
                    self.hotkeys.unregister_binding(&binding_id);
                } else if let Some(b) = self.core.db.get_hotkey(&binding_id).map_err(ioe)? {
                    if self.apps.contains_key(&b.app_id) {
                        let _ = self.hotkeys.register(&b);
                    }
                }
                Ok(json!({ "ok": true }))
            }
            "apps.set_perm" => {
                let app_id = str_arg(args, "app_id")?;
                let perm = str_arg(args, "perm")?;
                let granted = args
                    .get("granted")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false);
                self.core.set_perm(&app_id, &perm, granted).map_err(ioe)?;
                self.sync_running_perms(&app_id);
                self.apply_perm_side_effects(&app_id, &perm, granted);
                Ok(json!({ "ok": true }))
            }
            "apps.revoke_all" => {
                let app_id = str_arg(args, "app_id")?;
                self.core.revoke_all(&app_id).map_err(ioe)?;
                self.sync_running_perms(&app_id);
                self.close_app_overlays(&app_id, "perm-revoked");
                self.hotkeys.unregister_app(&app_id);
                self.cancel_app_downloads(&app_id);
                Ok(json!({ "ok": true }))
            }
            "apps.add_dir" => {
                let app_id = str_arg(args, "app_id")?;
                let slug = str_arg(args, "slug")?;
                let mode = args.get("mode").and_then(|v| v.as_str()).unwrap_or("rw");
                let g = self.core.add_dir_grant(&app_id, &slug, mode).map_err(ioe)?;
                Ok(json!({ "grant_id": g.grant_id }))
            }
            "apps.remove_dir" => {
                let grant_id = str_arg(args, "grant_id")?;
                self.core.remove_dir_grant(&grant_id).map_err(ioe)?;
                for h in self.downloads.values() {
                    if h.grant_id == grant_id {
                        h.stop.store(1, Ordering::Relaxed);
                    }
                }
                Ok(json!({ "ok": true }))
            }
            "apps.net_revoke" => {
                let app_id = str_arg(args, "app_id")?;
                let host = str_arg(args, "host")?;
                let port = args
                    .get("port")
                    .and_then(|v| v.as_u64())
                    .ok_or_else(|| CapError::new("EINVAL", "缺少 port"))?
                    as u16;
                let scheme = str_arg(args, "scheme")?;
                self.core
                    .db
                    .remove_net_host(&app_id, &host, port, &scheme)
                    .map_err(ioe)?;
                self.core.audit.record(
                    "net.host.revoke",
                    Some(&app_id),
                    json!({ "host": host, "port": port, "scheme": scheme }),
                );
                Ok(json!({ "ok": true }))
            }
            "apps.net_type_revoke" => {
                let app_id = str_arg(args, "app_id")?;
                let kind = str_arg(args, "kind")?;
                self.core.db.remove_net_type(&app_id, &kind).map_err(ioe)?;
                self.core
                    .audit
                    .record("net.type.revoke", Some(&app_id), json!({ "kind": kind }));
                Ok(json!({ "ok": true }))
            }
            "apps.downloads" => {
                let app_id = str_arg(args, "app_id")?;
                Ok(json!({ "downloads": self.downloads_view(&app_id) }))
            }
            "apps.cache_usage" => {
                let app_id = str_arg(args, "app_id")?;
                Ok(json!({ "bytes": self.cache_usage(&app_id) }))
            }
            "apps.cache_clear" => {
                let app_id = str_arg(args, "app_id")?;
                let dir = self.app_cache_dir(&app_id);
                if self.apps.contains_key(&app_id) {
                    // 运行中：让 App 自己清，避免删掉正在读的文件。
                    let meta = json!({ "from": "panel", "ts": util::now_ms() });
                    let js = bridge::event_js("cache.clear", &json!({}), &meta);
                    if let Some(a) = self.apps.get(&app_id) {
                        let _ = a.webview.evaluate_script(&js);
                    }
                    for o in self.overlays.values().filter(|o| o.app_id == app_id) {
                        let _ = o.webview.evaluate_script(&js);
                    }
                    return Ok(json!({ "ok": true, "deferred": true }));
                }
                match std::fs::remove_dir_all(&dir) {
                    Ok(()) => {}
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                    Err(e) => return Err(CapError::new("EIO", format!("清理缓存失败：{e}"))),
                }
                self.core
                    .audit
                    .record("cache.clear", Some(&app_id), json!({ "by": "panel" }));
                Ok(json!({ "ok": true, "deferred": false }))
            }
            "dl.reveal" => {
                let app_id = str_arg(args, "app_id")?;
                let download_id = str_arg(args, "download_id")?;
                let d = self
                    .core
                    .db
                    .get_download(&download_id)
                    .map_err(ioe)?
                    .ok_or_else(|| CapError::new("ENOENT", "下载记录不存在"))?;
                if d.app_id != app_id {
                    return Err(CapError::new("EPERM", "下载记录不属于该应用"));
                }
                let path = self
                    .download_path(&d)
                    .ok_or_else(|| CapError::new("ENOENT", "文件路径不可用"))?;
                if !path.exists() {
                    return Err(CapError::new("ENOENT", "文件已被删除"));
                }
                std::process::Command::new("explorer")
                    .arg(format!("/select,{}", path.display()))
                    .spawn()
                    .map_err(|e| CapError::new("EIO", format!("打开资源管理器失败：{e}")))?;
                Ok(json!({ "ok": true }))
            }
            "dl.delete" => {
                let app_id = str_arg(args, "app_id")?;
                let download_id = str_arg(args, "download_id")?;
                let d = self
                    .core
                    .db
                    .get_download(&download_id)
                    .map_err(ioe)?
                    .ok_or_else(|| CapError::new("ENOENT", "下载记录不存在"))?;
                if d.app_id != app_id {
                    return Err(CapError::new("EPERM", "下载记录不属于该应用"));
                }
                if self.downloads.contains_key(&download_id) {
                    self.downloads[&download_id]
                        .stop
                        .store(1, Ordering::Relaxed);
                    return Ok(json!({ "ok": true, "cancelled": true }));
                }
                if let Some(path) = self.download_path(&d) {
                    match std::fs::remove_file(&path) {
                        Ok(()) => {}
                        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                        Err(e) => {
                            return Err(CapError::new("EIO", format!("删除文件失败：{e}")));
                        }
                    }
                }
                // 暂停 / 中断的下载：连同 `.part` 一起删掉。
                if let Some(tmp) = d.tmp_rel.as_deref()
                    && let Ok(Some(g)) = self.core.db.get_dir_grant(&d.grant_id)
                {
                    let args = json!({ "dir": g.grant_id, "rel": tmp });
                    if let Ok(t) = capability::resolve(
                        std::slice::from_ref(&g),
                        &self.core.data_root.root,
                        &args,
                    ) {
                        let _ = t.dir.remove_file(tmp);
                    }
                }
                self.core.db.delete_download(&download_id).map_err(ioe)?;
                self.core.audit.record(
                    "dl.delete",
                    Some(&app_id),
                    json!({ "download_id": truncate_chars(&download_id, 8), "by": "panel" }),
                );
                Ok(json!({ "ok": true }))
            }
            "apps.check_update" => {
                let app_id = str_arg(args, "app_id")?;
                if self.core.db.get_app(&app_id).map_err(ioe)?.is_none() {
                    return Err(CapError::new("ENOENT", "应用不存在"));
                }
                self.core
                    .audit
                    .record("update.check", Some(&app_id), json!({}));
                self.spawn_update_fetch(&app_id);
                Ok(json!({ "status": "fetching" }))
            }
            "install.fetch" => {
                let url = str_arg(args, "url")?;
                // 先做一次同步校验，让明显的输入错误立即返回。
                manifest::normalize_input_url(&url).map_err(|e| CapError::new("EINVAL", e))?;
                self.core
                    .audit
                    .record("install.fetch", None, json!({ "url": url }));
                // 新拉取一开始就作废上一份待审批：拉取失败时不能再留着旧 manifest 让人「安装」。
                self.pending = None;
                let req = args
                    .get("req")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string();
                self.pending_req = req.clone();
                let proxy = self.proxy.clone();
                std::thread::spawn(move || {
                    let r = fetch_pending(&url);
                    let _ = proxy.send_event(UserEvent::InstallFetched {
                        req,
                        result: Box::new(r),
                    });
                });
                Ok(json!({ "status": "fetching" }))
            }
            "install.commit" => {
                let approved = approved_perms(args);
                let dirs = dir_requests(args)?;
                // 更新页会带上 app_id：壳里只放得下一份待审批，若中途被换成了另一个应用，
                // 这次提交必须拒绝，否则会把权限批到别人头上。
                if let Some(want) = args.get("app_id").and_then(|v| v.as_str())
                    && let Some(p) = self.pending.as_ref()
                    && let PendingMode::Update { app_id } = &p.mode
                    && app_id != want
                {
                    return Err(CapError::new(
                        "EINVAL",
                        "待确认的更新已换成了另一个应用，请重新检查",
                    ));
                }
                let pending = self
                    .pending
                    .take()
                    .ok_or_else(|| CapError::new("EINVAL", "没有待审批的安装"))?;
                let outcome = match &pending.mode {
                    PendingMode::Install => {
                        let manifest_id = pending.manifest.id.as_deref().unwrap_or("");
                        let app_id = core::derive_app_id(&pending.manifest.origin, manifest_id);
                        self.core
                            .install(
                                &pending.manifest,
                                &app_id,
                                &approved,
                                &dirs,
                                pending.icon.clone(),
                            )
                            .map(|()| app_id)
                    }
                    PendingMode::Update { app_id } => self
                        .core
                        .update_manifest(
                            app_id,
                            &pending.manifest,
                            Some(&approved),
                            pending.icon.clone(),
                        )
                        .map(|()| app_id.clone()),
                };
                match outcome {
                    Ok(app_id) => {
                        self.sync_running_perms(&app_id);
                        // 更新已落地：清掉「待确认」标记（面板小红点随之消失）。
                        self.set_update_pending(&app_id, false);
                        self.push_panel(&format!(
                            "window.xshellPanel && window.xshellPanel.onInstalled({});",
                            js_lit(&app_id)
                        ));
                        Ok(json!({ "app_id": app_id }))
                    }
                    Err(e) => {
                        // 失败时保留 pending，允许用户修正后重试。
                        self.pending = Some(pending);
                        Err(CapError::new("EIO", e.to_string()))
                    }
                }
            }
            "install.cancel" => {
                self.pending = None;
                self.pending_req.clear();
                self.core.audit.record("install.cancel", None, json!({}));
                Ok(json!({ "ok": true }))
            }
            // ---- 面板自身的窗口行为（拖动 / 改尺寸 / 主题 / 收起）----
            "panel.drag_start" => {
                let Some(p) = self.panel.as_ref() else {
                    return Err(CapError::new("ENOENT", "面板未就绪"));
                };
                let _ = p.window.drag_window();
                Ok(json!({ "ok": true }))
            }
            "panel.resize_start" => {
                let dir = layout::ResizeDir::parse(&str_arg(args, "dir")?)
                    .ok_or_else(|| CapError::new("EINVAL", "无效的拖拽方向"))?;
                let Some(p) = self.panel.as_ref() else {
                    return Err(CapError::new("ENOENT", "面板未就绪"));
                };
                let pos = p
                    .window
                    .outer_position()
                    .unwrap_or(PhysicalPosition::new(0, 0));
                // `set_window_rect` 调整的是外框尺寸，这里也必须用 outer_size 记账。
                let size = p.window.outer_size();
                let start = layout::Rect::new(pos.x, pos.y, size.width as i32, size.height as i32);
                self.panel_scale = p.window.scale_factor().max(0.1);
                if let Some((_, work)) = layout::work_area_at(start.center_x(), start.center_y()) {
                    self.panel_work = work;
                }
                self.resize = Some(ResizeSession { dir, start });
                Ok(json!({ "ok": true }))
            }
            "panel.resize_move" => {
                let Some(session) = self.resize else {
                    return Ok(json!({ "ok": true }));
                };
                let scale = self.panel_scale.max(0.1);
                let dx =
                    (args.get("dx").and_then(|v| v.as_f64()).unwrap_or(0.0) * scale).round() as i32;
                let dy =
                    (args.get("dy").and_then(|v| v.as_f64()).unwrap_or(0.0) * scale).round() as i32;
                let min = (
                    (PANEL_MIN_W * scale).round() as i32,
                    (PANEL_MIN_H * scale).round() as i32,
                );
                let margin = (layout::SCREEN_MARGIN as f64 * scale).round() as i32;
                let rect = layout::resize_rect(
                    session.start,
                    session.dir,
                    dx,
                    dy,
                    self.panel_work,
                    min,
                    margin,
                );
                if let Some(p) = self.panel.as_ref() {
                    layout::set_window_rect(p.window.hwnd(), rect);
                }
                Ok(json!({ "ok": true }))
            }
            "panel.resize_end" => {
                self.resize = None;
                self.capture_panel_size();
                self.save_panel_pref();
                Ok(json!({
                    "width": self.panel_pref.width,
                    "height": self.panel_pref.height,
                }))
            }
            "panel.set_size" => {
                let preset = str_arg(args, "preset")?;
                let (w, h) = match preset.as_str() {
                    "compact" => (340.0, 460.0),
                    "standard" => (paths::PANEL_DEFAULT_W, paths::PANEL_DEFAULT_H),
                    "wide" => (520.0, 720.0),
                    _ => return Err(CapError::new("EINVAL", "未知的面板尺寸")),
                };
                // 选尺寸就是想让面板立刻按新尺寸贴边：若当前最大化，先退出最大化。
                let was_max = self
                    .panel
                    .as_ref()
                    .map(|p| p.window.is_maximized())
                    .unwrap_or(false);
                if was_max {
                    if let Some(p) = self.panel.as_ref() {
                        p.window.set_maximized(false);
                    }
                    self.set_panel_maximized(false);
                }
                self.panel_pref.width = w;
                self.panel_pref.height = h;
                self.panel_pref = self.panel_pref.sanitized();
                self.save_panel_pref();
                self.relayout_panel(elwt);
                Ok(json!({ "ok": true }))
            }
            "panel.set_theme" => {
                let theme = ThemePref::parse(&str_arg(args, "theme")?)
                    .ok_or_else(|| CapError::new("EINVAL", "未知的主题"))?;
                self.panel_pref.theme = theme;
                self.save_panel_pref();
                if let Some(p) = self.panel.as_ref() {
                    let _ = p.webview.set_theme(theme_to_web(theme));
                }
                self.push_panel(&format!(
                    "window.xshellPanel && window.xshellPanel.onTheme({});",
                    js_lit(theme.as_str())
                ));
                Ok(json!({ "ok": true }))
            }
            "panel.hide" => {
                self.hide_panel(HideReason::Programmatic);
                Ok(json!({ "ok": true }))
            }
            "panel.toggle_maximize" => {
                let next = {
                    let Some(p) = self.panel.as_ref() else {
                        return Err(CapError::new("ENOENT", "面板未就绪"));
                    };
                    let cur = p.window.is_maximized();
                    p.window.set_maximized(!cur);
                    !cur
                };
                self.set_panel_maximized(next);
                Ok(json!({ "maximized": next }))
            }
            "shell.about" => {
                self.show_about(elwt);
                Ok(json!({ "ok": true }))
            }
            // 关于页「打开仓库」：只允许打开编译期写死的仓库地址，
            // 不做通用 `open_url(args.url)`，否则等于给面板开一个任意 URL 的口子。
            "shell.open_repo" => {
                open_url(build_info::REPO);
                Ok(json!({ "ok": true }))
            }
            // 开机自启开关：托盘菜单与面板「更多」菜单共用这一个入口。
            "shell.set_autostart" => {
                let enabled = args
                    .get("enabled")
                    .and_then(|v| v.as_bool())
                    .ok_or_else(|| CapError::new("EINVAL", "缺少参数: enabled"))?;
                let now = self
                    .apply_autostart(enabled)
                    .map_err(|m| CapError::new("EIO", m))?;
                Ok(json!({ "enabled": now }))
            }
            "shell.info" => Ok(self.sys_info()),
            "shell.open_data_root" => {
                self.open_data_root();
                Ok(json!({ "ok": true }))
            }
            "shell.quit" => {
                self.capture_panel_size();
                self.save_panel_pref();
                *cf = ControlFlow::Exit;
                Ok(json!({ "ok": true }))
            }
            "panel.ready" => {
                // 面板首次加载完成：壳在这里把「早到的外部链接」交给它。
                // 用面板主动拉、而不是壳硬推，是因为推送可能打在还不存在的 JS 环境上。
                self.panel_ready = true;
                Ok(json!({ "external": self.pending_external.take() }))
            }
            _ => Err(CapError::new("EUNSUPPORTED", format!("未知命令: {cmd}"))),
        }
    }

    /// 外部拉起（`xshell://install?...` / `--url`）：校验 → 去重限流 → 打开面板的安装页并预填。
    ///
    /// 这里**只预填**，不安装：权限审批一步都不能省，深链不是授权通道。
    fn on_external_url(&mut self, raw: String, elwt: &EventLoopWindowTarget<UserEvent>) {
        let now = Instant::now();
        if let Some((last, at)) = &self.last_external {
            let since = now.duration_since(*at);
            // 同一链接 10s 内只处理一次：站点按钮被连点 / 脚本循环都不该刷出一串安装页。
            if *last == raw && since < Duration::from_secs(10) {
                self.core
                    .audit
                    .record("install.deeplink", None, json!({ "deduped": true }));
                return;
            }
            // 任何页面都能唤起面板，所以再加一道全局限流（1 次/秒），避免被刷成弹窗炸弹。
            if since < Duration::from_millis(1000) {
                self.core
                    .audit
                    .record("install.deeplink", None, json!({ "throttled": true }));
                return;
            }
        }
        self.last_external = Some((raw.clone(), now));

        let url = match protocol::parse_arg(&raw) {
            Ok(u) => u,
            Err(e) => {
                self.core
                    .audit
                    .record("install.deeplink", None, json!({ "rejected": e }));
                eprintln!("外部安装链接被拒绝：{e}");
                return;
            }
        };
        self.core
            .audit
            .record("install.deeplink", None, json!({ "url": url }));

        self.show_panel(elwt);
        if self.panel_ready {
            self.push_panel(&format!(
                "window.xshellPanel && window.xshellPanel.onExternalInstall({});",
                js_lit(&url)
            ));
        } else {
            // 面板还没加载完：先存着，`panel.ready` 时由面板自己取走。
            self.pending_external = Some(url);
        }
    }

    fn on_install_fetched(&mut self, req: String, result: Result<PendingInstall, String>) {
        // 只有「当前这次」拉取的回包能改状态：取消后迟到的、或重叠请求里被后一次顶掉的，一律丢掉。
        if req != self.pending_req {
            return;
        }
        self.pending_req.clear();
        match result {
            Ok(p) => {
                // 已安装过同一 app_id 时，安装入口自动转为「更新审批」（§15-3）。
                let manifest_id = p.manifest.id.as_deref().unwrap_or("");
                let app_id = core::derive_app_id(&p.manifest.origin, manifest_id);
                if self.core.db.get_app(&app_id).ok().flatten().is_some() {
                    self.apply_update(&app_id, p);
                    return;
                }
                // 预览图标用壳已经下载好的字节（data URL）：
                // 不让带 xshellHost 特权的面板再去应用自报的 origin 发第二次请求，
                // 也不会因为面板侧网络/证书差异而「壳里有图、预览裂图」。
                let icon_src = preview_icon_src(&p.icon);
                let payload =
                    manifest_payload(&p.manifest, icon_src.as_deref(), &req, &[], &[], &[], &[]);
                self.pending = Some(PendingInstall {
                    manifest: p.manifest,
                    icon: p.icon,
                    mode: PendingMode::Install,
                });
                self.push_panel(&format!(
                    "window.xshellPanel && window.xshellPanel.onManifest({payload});"
                ));
            }
            Err(msg) => {
                // 失败的这次没有任何可安装的东西：旧 pending 在 install.fetch 时已清，
                // 这里再兜一次，避免任何路径把它留下。
                self.pending = None;
                self.core
                    .audit
                    .record("install.error", None, json!({ "message": msg }));
                let info = json!({ "req": req, "message": msg });
                self.push_panel(&format!(
                    "window.xshellPanel && window.xshellPanel.onInstallError({info});"
                ));
            }
        }
    }

    fn on_update_fetched(&mut self, app_id: &str, result: Result<PendingInstall, String>) {
        match result {
            Ok(p) => self.apply_update(app_id, p),
            Err(msg) => {
                self.push_panel(&format!(
                    "window.xshellPanel && window.xshellPanel.onUpdateError({}, {});",
                    js_lit(app_id),
                    js_lit(&msg)
                ));
            }
        }
    }

    /// 后台拉取某个 App 的最新 manifest（手点「检查更新」与定时检查共用的入口）。
    fn spawn_update_fetch(&self, app_id: &str) {
        let Some(rec) = self.core.db.get_app(app_id).ok().flatten() else {
            return;
        };
        let proxy = self.proxy.clone();
        let url = rec.start_url.clone();
        let app_id = app_id.to_string();
        std::thread::spawn(move || {
            let r = fetch_pending(&url);
            let _ = proxy.send_event(UserEvent::UpdateFetched {
                app_id,
                result: Box::new(r),
            });
        });
    }

    /// 定时更新检查（启动后 5 分钟 + 每 24h）：只拉 manifest，不弹窗；
    /// 需要重新审批时由 `apply_update` 打「待确认」标记，面板上给个点。
    fn run_backup_tick(&mut self) {
        let prefs = crate::paths::load_config().backup.sanitized();
        if !prefs.auto {
            return;
        }
        let now = util::now_ms();
        let last = self
            .core
            .db
            .get_meta(backup::META_LAST_AUTO_AT)
            .ok()
            .flatten()
            .and_then(|s| s.parse::<i64>().ok())
            .unwrap_or(0);
        let interval_ms = prefs.interval_hours as i64 * 3600 * 1000;
        if last > 0 && now.saturating_sub(last) < interval_ms {
            return;
        }
        let cos_cfg = cos::ConfigStore::new(&self.core.data_root.root).load();
        if !cos_cfg.is_ready() {
            return;
        }
        let (cfg, creds) = match self.cos_shell_ctx("backup.auto") {
            Ok(v) => v,
            Err(e) => {
                let _ = self
                    .core
                    .db
                    .set_meta("backup.last_error", &format!("{now}: {}", e.msg));
                return;
            }
        };
        match backup::create(&self.core, &cos::Client::new(), &creds, &cfg, "auto") {
            Ok(v) => {
                let id = v.get("id").and_then(|x| x.as_str()).unwrap_or("");
                let skipped = v.get("skipped").and_then(|x| x.as_bool()).unwrap_or(false);
                self.core.audit.record(
                    "backup.auto",
                    None,
                    json!({
                        "id": if id.is_empty() { Value::Null } else { json!(id) },
                        "skipped": skipped,
                        "contentHash": v.get("contentHash"),
                    }),
                );
                let _ = self.core.db.delete_meta("backup.last_error");
                if let Err(e) = backup::prune_auto(&cos::Client::new(), &creds, &cfg, prefs.keep) {
                    let _ = self.core.db.set_meta(
                        "backup.last_error",
                        &format!("{now}: 清理旧自动快照失败：{e}"),
                    );
                }
                let _ = backup::gc_orphans(&cos::Client::new(), &creds, &cfg);
            }
            Err(e) => {
                let _ = self
                    .core
                    .db
                    .set_meta("backup.last_error", &format!("{now}: {e}"));
                self.core
                    .audit
                    .record("backup.auto", None, json!({ "error": e }));
            }
        }
    }

    /// 定时检查其他设备是否已有更新快照；只写 pending，不覆盖本机。
    fn run_sync_tick(&mut self) {
        let prefs = crate::paths::load_config().backup.sanitized();
        if !prefs.sync_auto {
            return;
        }
        let cos_cfg = cos::ConfigStore::new(&self.core.data_root.root).load();
        if !cos_cfg.is_ready() {
            return;
        }
        let now = util::now_ms();
        let (cfg, creds) = match self.cos_shell_ctx("backup.sync") {
            Ok(v) => v,
            Err(e) => {
                let _ = self
                    .core
                    .db
                    .set_meta(backup::META_SYNC_ERROR, &format!("{now}: {}", e.msg));
                return;
            }
        };
        match backup::sync_check(&self.core, &cos::Client::new(), &creds, &cfg) {
            Ok(v) => {
                let _ = self.core.db.delete_meta(backup::META_SYNC_ERROR);
                if v.get("available").and_then(|x| x.as_bool()) == Some(true) {
                    self.core.audit.record(
                        "backup.sync",
                        None,
                        json!({ "id": v.get("pending").and_then(|p| p.get("id")) }),
                    );
                }
            }
            Err(e) => {
                let _ = self
                    .core
                    .db
                    .set_meta(backup::META_SYNC_ERROR, &format!("{now}: {e}"));
                self.core
                    .audit
                    .record("backup.sync", None, json!({ "error": e }));
            }
        }
    }

    fn run_update_tick(&self) {
        let now = util::now_ms();
        for app in self.core.db.list_apps().unwrap_or_default() {
            let key = format!("update.checked.{}", app.app_id);
            let last = self
                .core
                .db
                .get_meta(&key)
                .ok()
                .flatten()
                .and_then(|v| v.parse::<i64>().ok())
                .unwrap_or(0);
            if now - last < UPDATE_CHECK_INTERVAL_MS {
                continue;
            }
            let _ = self.core.db.set_meta(&key, &now.to_string());
            self.core
                .audit
                .record("update.check", Some(&app.app_id), json!({ "by": "tick" }));
            self.spawn_update_fetch(&app.app_id);
        }
    }

    /* ---------------- 壳自更新（方案 B：检查 → 下载校验 → 确认重启） ---------------- */

    /// 定时器入口：24h 节流（meta 里记上次检查时间）。
    fn run_self_update_tick(&mut self) {
        let now = util::now_ms();
        let last = self
            .core
            .db
            .get_meta("update.self.checked")
            .ok()
            .flatten()
            .and_then(|v| v.parse::<i64>().ok())
            .unwrap_or(0);
        if now - last < 24 * 3600 * 1000 {
            return;
        }
        self.start_self_update_check(false);
    }

    /// 拉清单（后台线程）。`manual` = 用户主动点的「检查更新」。
    fn start_self_update_check(&mut self, manual: bool) {
        let proxy = self.proxy.clone();
        let cur = model::SHELL_VERSION.to_string();
        std::thread::spawn(move || {
            let result = update::check(&cur);
            let _ = proxy.send_event(UserEvent::SelfUpdateChecked {
                manual,
                result: Box::new(result),
            });
        });
    }

    fn on_self_update_checked(
        &mut self,
        manual: bool,
        result: Result<Option<update::Manifest>, String>,
    ) {
        let _ = self
            .core
            .db
            .set_meta("update.self.checked", &util::now_ms().to_string());
        match result {
            Err(e) => {
                self.core.audit.record(
                    "update.self.check",
                    None,
                    json!({ "ok": false, "error": e }),
                );
                if manual {
                    rfd::MessageDialog::new()
                        .set_title("检查更新")
                        .set_description(format!("检查失败：{e}"))
                        .set_level(rfd::MessageLevel::Warning)
                        .show();
                }
            }
            Ok(None) => {
                self.core.audit.record(
                    "update.self.check",
                    None,
                    json!({ "ok": true, "new": false }),
                );
                if manual {
                    rfd::MessageDialog::new()
                        .set_title("检查更新")
                        .set_description(format!("已是最新版本（v{}）", model::SHELL_VERSION))
                        .show();
                }
            }
            Ok(Some(m)) => {
                self.core.audit.record(
                    "update.self.check",
                    None,
                    json!({ "ok": true, "new": true, "version": m.version }),
                );
                let mut notes = m.notes.clone().unwrap_or_default();
                if notes.chars().count() > 600 {
                    notes = notes.chars().take(600).collect::<String>() + "…";
                }
                let text = format!(
                    "发现新版本 v{}（当前 v{}）\n\n{}\n\n现在下载并升级吗？下载后会校验 sha256，再问你一次是否重启。",
                    m.version,
                    model::SHELL_VERSION,
                    notes
                );
                let yes = rfd::MessageDialog::new()
                    .set_title("发现新版本")
                    .set_description(text)
                    .set_buttons(rfd::MessageButtons::YesNo)
                    .show()
                    == rfd::MessageDialogResult::Yes;
                if yes {
                    let proxy = self.proxy.clone();
                    std::thread::spawn(move || {
                        let result = update::download(&m);
                        let _ = proxy.send_event(UserEvent::SelfUpdateDownloaded {
                            result: Box::new(result),
                        });
                    });
                }
            }
        }
    }

    fn on_self_update_downloaded(&mut self, result: Result<std::path::PathBuf, String>) {
        match result {
            Err(e) => {
                self.core.audit.record(
                    "update.self.download",
                    None,
                    json!({ "ok": false, "error": e }),
                );
                rfd::MessageDialog::new()
                    .set_title("下载更新")
                    .set_description(format!("下载失败：{e}"))
                    .set_level(rfd::MessageLevel::Error)
                    .show();
            }
            Ok(path) => {
                self.core.audit.record(
                    "update.self.download",
                    None,
                    json!({ "ok": true, "path": path.to_string_lossy() }),
                );
                let yes = rfd::MessageDialog::new()
                    .set_title("升级 XShell")
                    .set_description(
                        "已下载并通过 sha256 校验。\n\n立即重启升级吗？\n（只替换 exe；Data Root、已装应用与权限都不变）",
                    )
                    .set_buttons(rfd::MessageButtons::YesNo)
                    .show()
                    == rfd::MessageDialogResult::Yes;
                if !yes {
                    return;
                }
                match update::spawn_apply(&path) {
                    Ok(()) => {
                        self.core
                            .audit
                            .record("update.self.apply", None, json!({ "ok": true }));
                        hotkey::unregister_safety();
                        std::process::exit(0);
                    }
                    Err(e) => {
                        self.core.audit.record(
                            "update.self.apply",
                            None,
                            json!({ "ok": false, "error": e }),
                        );
                        rfd::MessageDialog::new()
                            .set_title("升级失败")
                            .set_description(format!("{e}\n\n可以到站点手动下载覆盖。"))
                            .set_level(rfd::MessageLevel::Error)
                            .show();
                    }
                }
            }
        }
    }

    /// 记录「有更新待确认」（面板据此显示小红点）；状态变化时才写审计，避免每小时刷日志。
    fn set_update_pending(&self, app_id: &str, pending: bool) {
        let key = format!("update.pending.{app_id}");
        if pending {
            let was = self
                .core
                .db
                .get_meta(&key)
                .ok()
                .flatten()
                .map(|v| v == "1")
                .unwrap_or(false);
            let _ = self.core.db.set_meta(&key, "1");
            if !was {
                self.core
                    .audit
                    .record("update.notify", Some(app_id), json!({}));
            }
        } else {
            let _ = self.core.db.delete_meta(&key);
        }
    }

    fn update_pending(&self, app_id: &str) -> bool {
        self.core
            .db
            .get_meta(&format!("update.pending.{app_id}"))
            .ok()
            .flatten()
            .map(|v| v == "1")
            .unwrap_or(false)
    }

    /// 比对拉取到的 manifest 与既有快照，决定「静默更新」还是「重新审批」（§15-3）。
    fn apply_update(&mut self, app_id: &str, p: PendingInstall) {
        let Some(rec) = self.core.db.get_app(app_id).ok().flatten() else {
            return;
        };

        if p.manifest.origin != rec.origin {
            self.push_panel(&format!(
                "window.xshellPanel && window.xshellPanel.onUpdateError({}, 'manifest 的 origin 已变化，需卸载后重新安装');",
                js_lit(app_id)
            ));
            return;
        }

        let added: Vec<String> = p
            .manifest
            .declared_perms
            .iter()
            .filter(|d| !rec.declared_perms.contains(*d))
            .cloned()
            .collect();
        let removed: Vec<String> = rec
            .declared_perms
            .iter()
            .filter(|d| !p.manifest.declared_perms.contains(*d))
            .cloned()
            .collect();
        // hosts 也属于权限面：新增/变更必须重新审批，否则一次静默更新就能扩大出网范围。
        let hosts_added: Vec<String> = p
            .manifest
            .net_hosts
            .iter()
            .filter(|h| !rec.declared_hosts.contains(*h))
            .cloned()
            .collect();
        let hosts_removed: Vec<String> = rec
            .declared_hosts
            .iter()
            .filter(|h| !p.manifest.net_hosts.contains(*h))
            .cloned()
            .collect();
        let hosts_changed = !hosts_added.is_empty() || !hosts_removed.is_empty();

        // hash 相同但声明集合变多：通常是旧壳不认识新能力而把它过滤掉了（例如 v0.4 的 svc.local）。
        // 这时不能回「已是最新」，否则新权限永远没机会被批准。
        if p.manifest.hash == rec.manifest_hash && added.is_empty() && !hosts_changed {
            self.set_update_pending(app_id, false);
            self.push_panel(&format!(
                "window.xshellPanel && window.xshellPanel.onUpdateNone({});",
                js_lit(app_id)
            ));
            return;
        }

        if added.is_empty() && !hosts_changed {
            // 只是内容/权限收缩：按上限收敛即可，无需再审批。
            match self
                .core
                .update_manifest(app_id, &p.manifest, None, p.icon.clone())
            {
                Ok(()) => {
                    self.sync_running_perms(app_id);
                    self.set_update_pending(app_id, false);
                    self.push_panel(&format!(
                        "window.xshellPanel && window.xshellPanel.onUpdated({});",
                        js_lit(app_id)
                    ));
                }
                Err(e) => {
                    self.push_panel(&format!(
                        "window.xshellPanel && window.xshellPanel.onUpdateError({}, {});",
                        js_lit(app_id),
                        js_lit(&e.to_string())
                    ));
                }
            }
            return;
        }

        // 新增权限类型或 hosts 变更 → 必须重新审批（§15-3）。
        self.set_update_pending(app_id, true);
        // 已经有待审批的另一件事在手上（正在装新应用 / 正在审批别的更新）：
        // 只打徽标，不抢占 `pending`，否则会把用户手里的那份换成这一个。
        // 但必须回一个事件，否则批量检查的那一行会一直停在「检查中」。
        if self.pending.is_some() {
            self.push_panel(&format!(
                "window.xshellPanel && window.xshellPanel.onUpdateQueued({});",
                js_lit(app_id)
            ));
            return;
        }
        let granted = self.core.db.list_grants(app_id).unwrap_or_default();
        let payload = manifest_payload(
            &p.manifest,
            None,
            "",
            &added,
            &removed,
            &hosts_added,
            &hosts_removed,
        );
        self.pending = Some(PendingInstall {
            manifest: p.manifest,
            icon: p.icon,
            mode: PendingMode::Update {
                app_id: app_id.to_string(),
            },
        });
        self.push_panel(&format!(
            "window.xshellPanel && window.xshellPanel.onUpdateAvailable({}, {}, {});",
            payload,
            js_lit(app_id),
            serde_json::to_string(&granted).unwrap_or_else(|_| "[]".into())
        ));
    }

    // -------------------- App 桥调用（§7.3 强制校验链） --------------------

    fn on_app_ipc(
        &mut self,
        app_id: &str,
        window_key: &str,
        url: &str,
        body: &str,
        elwt: &EventLoopWindowTarget<UserEvent>,
    ) {
        let Some(env) = bridge::parse_app(body) else {
            return;
        };

        // 返回 `None` 表示「异步回包」（目前只有 fs.dir.pick：等用户在系统目录框里选完）。
        let outcome: Result<Option<Value>, CapError> = (|| {
            // 1. token 合法且未失效
            let sess = match self.sessions.get(&env.token) {
                Some(s) => s,
                None => {
                    self.core.audit.record(
                        "bridge.reject",
                        None,
                        json!({ "cap": env.cap, "code": "EAUTH", "reason": "token" }),
                    );
                    return Err(CapError::new("EAUTH", "会话无效或已过期"));
                }
            };
            // 3. 调用窗口 == token 绑定的窗口实例（用 app_id + window_key 比对）
            if sess.app_id != app_id || sess.window_key != window_key {
                let owner = sess.app_id.clone();
                self.core.audit.record(
                    "bridge.reject",
                    Some(&owner),
                    json!({ "cap": env.cap, "code": "EAUTH", "reason": "window" }),
                );
                return Err(CapError::new("EAUTH", "窗口实例不匹配"));
            }
            let origin = sess.origin.clone();
            // 2. 调用来源 origin == 该 App 注册的 origin
            let from = util::origin_of(url);
            if from.as_deref() != Some(origin.as_str()) {
                self.core.audit.record(
                    "bridge.reject",
                    Some(app_id),
                    json!({
                        "cap": env.cap,
                        "code": "EPERM",
                        "reason": "origin",
                        "from": from.clone(),
                        "expected": &origin,
                    }),
                );
                return Err(CapError::new(
                    "EPERM",
                    format!("来源 origin 不匹配：{}", from.unwrap_or_else(|| "?".into())),
                ));
            }
            // 4/5：需要壳运行态的能力在这里处理，其余走 core（含权限与路径门禁）。
            if is_shell_cap(&env.cap) {
                self.app_ext_call(
                    app_id, &origin, window_key, &env.cap, &env.args, &env.id, elwt,
                )
            } else {
                self.core
                    .app_call(app_id, &origin, &env.cap, &env.args)
                    .map(Some)
            }
        })();

        match outcome {
            Ok(Some(v)) => self.resolve_window(app_id, window_key, &env.id, &Ok(v)),
            // 异步：稍后由 DirPicked 用同一个 call_id 回包。
            Ok(None) => {}
            Err(e) => self.resolve_window(app_id, window_key, &env.id, &Err(e)),
        }
    }

    /// 把一个桥调用的结果回传给指定窗口（主窗口或浮层）。
    fn resolve_window(
        &self,
        app_id: &str,
        window_key: &str,
        call_id: &str,
        result: &Result<Value, CapError>,
    ) {
        let js = bridge::app_result_js(call_id, result);
        if let Some(wv) = self.window_webview(app_id, window_key) {
            let _ = wv.evaluate_script(&js);
        }
    }

    fn window_webview(&self, app_id: &str, window_key: &str) -> Option<&WebView> {
        if window_key == "main" {
            return self.apps.get(app_id).map(|a| &a.webview);
        }
        let name = window_key.strip_prefix("overlay:")?;
        self.overlays
            .values()
            .find(|o| o.app_id == app_id && o.name == name)
            .map(|o| &o.webview)
    }

    // -------------------- 需要壳运行态的能力（R1/R3/R4/R5/R10） --------------------

    #[allow(clippy::too_many_arguments)]
    fn app_ext_call(
        &mut self,
        app_id: &str,
        origin: &str,
        window_key: &str,
        cap: &str,
        args: &Value,
        call_id: &str,
        elwt: &EventLoopWindowTarget<UserEvent>,
    ) -> Result<Option<Value>, CapError> {
        // §7.3-4：权限门禁（每次现查）。与 core 的能力共用同一条。
        self.core.check_perm(app_id, cap)?;

        let result: Result<Option<Value>, CapError> = match cap {
            "fs.dir.pick" => self.dir_pick(app_id, window_key, args, call_id),
            "media.open" => {
                let eio = |e: anyhow::Error| CapError::new("EIO", e.to_string());
                let grants = self.core.db.list_dir_grants(app_id).map_err(eio)?;
                media::open(
                    &self.core.db,
                    &self.core.data_root.root,
                    app_id,
                    origin,
                    &grants,
                    args,
                )
                .map(Some)
            }
            "media.close" => media::close(&self.core.db, app_id, args).map(Some),
            "media.openUrl" => self.media_open_url(app_id, args).map(Some),
            "ev.publish" => self.ev_publish(app_id, window_key, args).map(Some),
            "win.chrome" => self.win_chrome(app_id, window_key, args).map(Some),
            "win.create" => self.win_create(app_id, window_key, args, elwt).map(Some),
            "win.set" => self.win_set(app_id, args).map(Some),
            "win.close" => self.win_close(app_id, args).map(Some),
            "win.list" => Ok(Some(self.win_list(app_id))),
            "hotkey.bind" => self.hotkey_bind(app_id, args).map(Some),
            "hotkey.list" => self.hotkey_list(app_id).map(Some),
            "hotkey.unbind" => self.hotkey_unbind(app_id, args).map(Some),
            "net.fetch" => self.net_fetch(app_id, window_key, args, call_id),
            "net.download" => self.net_download(app_id, window_key, args, call_id),
            "net.download.cancel" => self.net_download_cancel(app_id, args).map(Some),
            "net.download.pause" => self.net_download_pause(app_id, args).map(Some),
            "net.download.status" => self.net_download_status(app_id, args).map(Some),
            "net.download.list" => self.net_download_list(app_id).map(Some),
            "net.hosts.request" => self.net_host_request(app_id, window_key, args, call_id),
            "net.types.request" => self.net_type_request(app_id, window_key, args, call_id),
            "svc.list" => self.svc_list(app_id).map(Some),
            "svc.install" => self.svc_install(app_id, window_key, args, call_id),
            "svc.start" => self.svc_start(app_id, window_key, args, call_id),
            "svc.stop" => self.svc_stop(app_id, args).map(Some),
            "svc.status" => self.svc_status(app_id, args).map(Some),
            "svc.forget" => self.svc_forget(app_id, args).map(Some),
            "pkg.list" => self.pkg_list(app_id).map(Some),
            "pkg.read" => self.pkg_read(app_id, args).map(Some),
            "pkg.install" => self.pkg_install(app_id, window_key, args, call_id),
            "pkg.catalog" => self.pkg_catalog(app_id, window_key, args, call_id),
            "storage.info" | "storage.list" | "storage.read" | "storage.write"
            | "storage.remove" => self.storage_call(app_id, window_key, cap, args, call_id),
            "credential.save" => {
                let id = str_arg(args, "id")?;
                let kind = args
                    .get("kind")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .trim()
                    .to_string();
                let label = args
                    .get("label")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string();
                let fields = args
                    .get("fields")
                    .and_then(|v| v.as_object())
                    .ok_or_else(|| CapError::new("EINVAL", "缺少 fields 对象"))?;
                let meta = page_secrets::save(
                    &self.core.data_root.root,
                    app_id,
                    &id,
                    &kind,
                    &label,
                    fields,
                )
                .map_err(|e| CapError::new("EIO", e))?;
                page_crypto::forget(app_id, &id);
                self.core.audit.record(
                    "credential.save",
                    Some(app_id),
                    json!({
                        "id": meta.id,
                        "kind": meta.kind,
                        "label": meta.label,
                        "fields": meta.fields,
                    }),
                );
                Ok(Some(json!({ "ok": true, "credential": meta })))
            }
            "credential.list" => {
                let list = page_secrets::list(&self.core.data_root.root, app_id)
                    .map_err(|e| CapError::new("EIO", e))?;
                Ok(Some(json!({ "credentials": list })))
            }
            "credential.patch" => {
                let id = str_arg(args, "id")?;
                let fields = args
                    .get("fields")
                    .and_then(|v| v.as_object())
                    .ok_or_else(|| CapError::new("EINVAL", "缺少 fields 对象"))?;
                let meta = page_secrets::patch(&self.core.data_root.root, app_id, &id, fields)
                    .map_err(|e| CapError::new("EIO", e))?;
                page_crypto::forget(app_id, &id);
                self.core.audit.record(
                    "credential.patch",
                    Some(app_id),
                    json!({
                        "id": meta.id,
                        "kind": meta.kind,
                        "label": meta.label,
                        "fields": meta.fields,
                    }),
                );
                Ok(Some(json!({ "ok": true, "credential": meta })))
            }
            "credential.delete" => {
                let id = str_arg(args, "id")?;
                let removed = page_secrets::delete(&self.core.data_root.root, app_id, &id)
                    .map_err(|e| CapError::new("EIO", e))?;
                page_crypto::forget(app_id, &id);
                self.core.audit.record(
                    "credential.delete",
                    Some(app_id),
                    json!({ "id": id, "removed": removed }),
                );
                Ok(Some(json!({ "ok": true, "removed": removed })))
            }
            "credential.request" => self.credential_request(app_id, window_key, args, call_id),
            "credential.encrypt" => {
                let id = str_arg(args, "id")?;
                let field = args
                    .get("field")
                    .and_then(|v| v.as_str())
                    .unwrap_or("passphrase");
                let salt = str_arg(args, "salt")?;
                let text = str_arg(args, "text")?;
                let prefix = str_arg(args, "prefix")?;
                let payload = page_crypto::encrypt(
                    &self.core.data_root.root,
                    app_id,
                    &id,
                    field,
                    &salt,
                    &text,
                    &prefix,
                )
                .map_err(|e| CapError::new("EINVAL", e))?;
                self.core.audit.record(
                    "credential.encrypt",
                    Some(app_id),
                    json!({
                        "id": id,
                        "field": field,
                        "bytes": text.len(),
                        "prefix": prefix,
                    }),
                );
                Ok(Some(json!({ "payload": payload })))
            }
            "credential.decrypt" => {
                let id = str_arg(args, "id")?;
                let field = args
                    .get("field")
                    .and_then(|v| v.as_str())
                    .unwrap_or("passphrase");
                let salt = str_arg(args, "salt")?;
                let payload = str_arg(args, "payload")?;
                let prefix = str_arg(args, "prefix")?;
                let text = page_crypto::decrypt(
                    &self.core.data_root.root,
                    app_id,
                    &id,
                    field,
                    &salt,
                    &payload,
                    &prefix,
                )
                .map_err(|e| CapError::new("EINVAL", e))?;
                self.core.audit.record(
                    "credential.decrypt",
                    Some(app_id),
                    json!({
                        "id": id,
                        "field": field,
                        "bytes": payload.len(),
                        "prefix": prefix,
                    }),
                );
                Ok(Some(json!({ "text": text })))
            }
            other => Err(CapError::new("EUNSUPPORTED", format!("未知能力: {other}"))),
        };

        match &result {
            Ok(Some(v)) => self.core.audit_bridge(app_id, cap, args, &Ok(v.clone())),
            Ok(None) => {
                // storage.* 的完成回包由 on_storage_done 记审计，这里不重复记 pending。
                if !cap.starts_with("storage.") {
                    let mut detail = json!({ "cap": cap, "ok": true, "pending": true });
                    for key in ["dir", "rel", "slug", "mode", "host", "port", "scheme"] {
                        if let Some(val) = args.get(key) {
                            detail[key] = val.clone();
                        }
                    }
                    self.core.audit.record("bridge.call", Some(app_id), detail);
                }
            }
            Err(e) => self.core.audit_bridge(app_id, cap, args, &Err(e.clone())),
        }
        result
    }

    /// 窗口原生控制（R11）。
    ///
    /// 主窗口：最小化 / 最大化切换 / 恢复 / 收进托盘 / 关闭 / 拖动 / 边缘 resize / 按档位改尺寸。
    /// 浮层：只能 `start_drag` / `start_resize`（桌面歌词要能原生拖动、原生改大小），
    /// 且只允许操作自己（主窗可以操作自己名下的浮层）。
    /// 权限：`window.frameless`。
    fn win_chrome(
        &mut self,
        app_id: &str,
        window_key: &str,
        args: &Value,
    ) -> Result<Value, CapError> {
        let action = args
            .get("action")
            .and_then(|v| v.as_str())
            .ok_or_else(|| CapError::new("EINVAL", "缺少 action"))?;
        let target = args
            .get("window_id")
            .and_then(|v| v.as_str())
            .unwrap_or(window_key);

        if target != "main" {
            if window_key != "main" && window_key != target {
                return Err(CapError::new("EPERM", "浮层只能操作自己的窗口"));
            }
            let name = target
                .strip_prefix("overlay:")
                .ok_or_else(|| CapError::new("EINVAL", "未知 window_id"))?;
            let wid = self
                .find_overlay(app_id, name)
                .ok_or_else(|| CapError::new("ENOENT", "浮层不存在"))?
                .window
                .id();
            let Some(o) = self.overlays.get(&wid) else {
                return Err(CapError::new("ENOENT", "浮层不存在"));
            };
            match action {
                "start_drag" => {
                    let _ = o.window.drag_window();
                }
                "start_resize" => {
                    let direction = resize_direction(args)?;
                    let _ = o.window.drag_resize_window(direction);
                }
                other => {
                    return Err(CapError::new(
                        "EINVAL",
                        format!("浮层不支持该窗口动作: {other}"),
                    ));
                }
            }
            return Ok(json!({ "ok": true }));
        }

        if window_key != "main" {
            return Err(CapError::new("EPERM", "浮层不能控制主窗口"));
        }

        if action == "close" {
            self.close_app(app_id);
            return Ok(json!({ "ok": true }));
        }

        let Some(app) = self.apps.get(app_id) else {
            return Err(CapError::new("ENOENT", "主窗口未打开"));
        };
        match action {
            "minimize" => app.window.set_minimized(true),
            "toggle_maximize" => {
                let maximized = app.window.is_maximized();
                app.window.set_maximized(!maximized);
            }
            "start_drag" => {
                let _ = app.window.drag_window();
            }
            // 只读：无边框页面初始化时问一次，决定画「最大化」还是「还原」图标。
            "state" => {}
            // 「迷你播放器 = 应用窗口本身」：页面按档位改整窗尺寸（列表展开/收起、迷你 ↔ 完整界面）。
            // anchor:"east" 保持右边缘不动（迷你窗贴屏幕右边时不能往右长出去）。
            "set_size" => {
                let w = args
                    .get("width")
                    .and_then(|v| v.as_i64())
                    .ok_or_else(|| CapError::new("EINVAL", "缺少 width"))?;
                let h = args
                    .get("height")
                    .and_then(|v| v.as_i64())
                    .ok_or_else(|| CapError::new("EINVAL", "缺少 height"))?;
                let w = w.clamp(MIN_MAIN_W, MAX_MAIN_SIDE) as u32;
                let h = h.clamp(MIN_MAIN_H, MAX_MAIN_SIDE) as u32;
                let anchor = args.get("anchor").and_then(|v| v.as_str());
                let before = app.window.outer_position().ok().map(|p| (p.x, p.y));
                let old_inner = app.window.inner_size();
                app.window
                    .set_inner_size(LogicalSize::new(w as f64, h as f64));
                if let Some((ox, oy)) = before {
                    let scale = app.window.scale_factor();
                    let new_w = (w as f64 * scale).round() as i32;
                    let new_h = (h as f64 * scale).round() as i32;
                    let nx = if anchor == Some("east") {
                        ox + old_inner.width as i32 - new_w
                    } else {
                        ox
                    };
                    let (cx, cy) = clamp_into_monitor(&app.window, nx, oy, new_w, new_h);
                    app.window.set_outer_position(PhysicalPosition::new(cx, cy));
                }
                // 记住尺寸与位置：下次开窗直接按上次的样子来（迷你档位也一并记住）
                if let Ok(mut pref) = self.core.get_pref(app_id) {
                    pref.width = w;
                    pref.height = h;
                    if let Ok(p) = app.window.outer_position() {
                        pref.x = Some(p.x);
                        pref.y = Some(p.y);
                    }
                    let _ = self.core.save_pref(&pref);
                }
            }
            "hide_to_tray" => {
                // 隐藏窗口（任务栏按钮一起消失）；面板里点应用会 set_visible(true) 恢复
                app.window.set_visible(false);
            }
            // 迷你窗「完整界面」：把隐藏/最小化的主窗捞回来（浮层没有还原能力，由主窗发指令）
            "restore" => {
                app.window.set_minimized(false);
                app.window.set_visible(true);
                app.window.set_focus();
                let _ = app.webview.focus();
            }
            "start_resize" => {
                let direction = resize_direction(args)?;
                let _ = app.window.drag_resize_window(direction);
            }
            other => {
                return Err(CapError::new("EINVAL", format!("未知 action: {other}")));
            }
        }
        // 最大化相关动作把结果带回去：无边框页面据此画「最大化」还是「还原」。
        let mut out = json!({ "ok": true });
        if matches!(action, "toggle_maximize" | "state") {
            out["maximized"] = json!(app.window.is_maximized());
        }
        Ok(out)
    }

    // ---------- R1：外部目录 ----------

    fn dir_pick(
        &mut self,
        app_id: &str,
        window_key: &str,
        args: &Value,
        call_id: &str,
    ) -> Result<Option<Value>, CapError> {
        if let Some(p) = &self.pending_pick {
            if p.app_id == app_id {
                return Err(CapError::new(
                    "EBUSY",
                    "已有进行中的目录选择，请先完成或取消",
                ));
            }
        }
        let mode = match args.get("mode").and_then(|v| v.as_str()).unwrap_or("ro") {
            "ro" => "ro",
            "rw" => "rw",
            other => {
                return Err(CapError::new(
                    "EINVAL",
                    format!("mode 只能是 ro / rw: {other}"),
                ));
            }
        };
        let label = args
            .get("label")
            .and_then(|v| v.as_str())
            .unwrap_or("外部目录")
            .to_string();
        let th_app = app_id.to_string();
        let th_call = call_id.to_string();
        let proxy = self.proxy.clone();
        // rfd 的同步 API 会阻塞调用线程：绝不能在事件循环线程上弹（会假死整个壳）。
        std::thread::spawn(move || {
            let picked = rfd::FileDialog::new()
                .set_title("选择要授权给应用的文件夹")
                .pick_folder()
                .map(|p| p.to_string_lossy().to_string());
            let _ = proxy.send_event(UserEvent::DirPicked {
                app_id: th_app,
                call_id: th_call,
                path: picked,
            });
        });
        self.pending_pick = Some(PendingPick {
            app_id: app_id.to_string(),
            window_key: window_key.to_string(),
            call_id: call_id.to_string(),
            mode: mode.to_string(),
            label,
        });
        Ok(None)
    }

    fn on_dir_picked(&mut self, app_id: &str, call_id: &str, path: Option<String>) {
        let Some(p) = self.pending_pick.take() else {
            return;
        };
        if p.app_id != app_id || p.call_id != call_id {
            self.pending_pick = Some(p);
            return;
        }
        // 用户可能在目录框开着的时候关掉了窗口 / 撤销了权限：都不能再建 grant。
        let alive = self
            .sessions
            .values()
            .any(|s| s.app_id == app_id && s.window_key == p.window_key);
        let result: Result<Value, CapError> = match path {
            None => {
                self.core.audit.record(
                    "dir.pick.cancel",
                    Some(app_id),
                    json!({ "reason": "user-cancel" }),
                );
                Ok(json!({ "cancelled": true }))
            }
            Some(_) if !alive => {
                self.core.audit.record(
                    "dir.pick.cancel",
                    Some(app_id),
                    json!({ "reason": "session-gone" }),
                );
                Err(CapError::new("EAUTH", "窗口已关闭，目录授权未生效"))
            }
            Some(path) => match self.core.add_external_grant(app_id, &path, &p.mode) {
                Ok(g) => {
                    let display = g.host_root.clone().unwrap_or_default();
                    self.sync_running_perms(app_id);
                    Ok(json!({
                        "cancelled": false,
                        "grant_id": g.grant_id,
                        "label": if p.label.is_empty() { g.label.clone() } else { p.label.clone() },
                        "mode": g.mode,
                        "root_kind": "external",
                        "display_path": display,
                    }))
                }
                Err(e) => Err(e),
            },
        };
        self.resolve_window(app_id, &p.window_key, call_id, &result);
        self.push_panel("window.xshellPanel && window.xshellPanel.refresh();");
    }

    // ---------- v0.4：应用自带扩展（壳只做开关 + 转发） ----------

    // ---------- v0.5：manifest 声明的本机服务（下载/校验/声明式启停） ----------

    /// 读「属于该 App」的 service 声明：manifest `x_shell.svc` + 该 App 私有插件包内
    /// `plugin.json.service`。共享插件的 service 不算入归属口径（面板 / svc_count 用这个）。
    fn svc_decls_owned(&self, app_id: &str) -> Result<Vec<manifest::SvcDecl>, CapError> {
        let eio = |e: anyhow::Error| CapError::new("EIO", e.to_string());
        let rec = self
            .core
            .db
            .get_app(app_id)
            .map_err(eio)?
            .ok_or_else(|| CapError::new("ENOENT", "应用不存在"))?;
        let mut out = manifest::parse_declarations(&rec.manifest_snapshot, &rec.origin)
            .map_err(|e| CapError::new("EINVAL", format!("manifest 的 x_shell.svc 非法：{e}")))?;
        for d in self.app_plugin_services(app_id) {
            if !out.iter().any(|x| x.id == d.id) {
                out.push(d);
            }
        }
        Ok(out)
    }

    /// 读「可用于该 App」的 service 声明（App 侧 `svc.*` 用这个）：归属口径 +
    /// 该 App 能读到的共享插件自声明服务。共享 service 仍按 `(app_id, service_id)`
    /// 单独批准，这里只负责「能看见 / 能申请」。
    fn svc_decls(&self, app_id: &str) -> Result<Vec<manifest::SvcDecl>, CapError> {
        let mut out = self.svc_decls_owned(app_id)?;
        if self.core.check_perm(app_id, "pkg.read").is_err() {
            return Ok(out);
        }
        for d in self.shared_plugin_services() {
            if !out.iter().any(|x| x.id == d.id) {
                out.push(d);
            }
        }
        Ok(out)
    }

    /// 扫描 `<app data>/plugins/*/plugin.json` 里声明的本机服务（专有插件带进程）。
    fn app_plugin_services(&self, app_id: &str) -> Vec<manifest::SvcDecl> {
        let mut out = Vec::new();
        let dir = self.core.data_root.app_data_dir(app_id).join("plugins");
        let Ok(rd) = std::fs::read_dir(&dir) else {
            return out;
        };
        for e in rd.flatten() {
            let pkg = e.file_name().to_string_lossy().to_string();
            if !valid_pkg_id(&pkg) || !e.path().is_dir() {
                continue;
            }
            let Ok(text) = std::fs::read_to_string(e.path().join("plugin.json")) else {
                continue;
            };
            let Ok(meta) = serde_json::from_str::<Value>(&text) else {
                continue;
            };
            if meta.get("id").and_then(|v| v.as_str()) != Some(pkg.as_str()) {
                continue; // 目录名必须等于 id
            }
            let Some(art) = meta
                .get("service")
                .and_then(|s| s.get("artifact"))
                .and_then(|a| a.as_str())
            else {
                continue;
            };
            let Ok(sha) = svcinstall::file_sha256(&e.path().join(art)) else {
                continue; // 程序没落位（包不完整）→ 不声明
            };
            if let Ok(Some(mut d)) = manifest::parse_plugin_service(&text, &pkg, &sha) {
                d.artifact_app_private = true;
                out.push(d);
            }
        }
        out
    }

    /// 扫描 `<data_root>/plugins/*/plugin.json` 里声明的本机服务（artifact 为包内 `svc/*.exe`）。
    /// 读文件时算一次 sha256 写进声明：文件一变，approval 就不匹配，必须重新确认。
    fn shared_plugin_services(&self) -> Vec<manifest::SvcDecl> {
        let mut out = Vec::new();
        let Ok(rd) = std::fs::read_dir(self.core.data_root.plugins_dir()) else {
            return out;
        };
        for e in rd.flatten() {
            let pkg = e.file_name().to_string_lossy().to_string();
            if !valid_pkg_id(&pkg) || !e.path().is_dir() {
                continue;
            }
            let Ok(text) = std::fs::read_to_string(e.path().join("plugin.json")) else {
                continue;
            };
            let Ok(meta) = serde_json::from_str::<Value>(&text) else {
                continue;
            };
            if meta.get("id").and_then(|v| v.as_str()) != Some(pkg.as_str()) {
                continue; // 目录名必须等于 id
            }
            let Some(art) = meta
                .get("service")
                .and_then(|s| s.get("artifact"))
                .and_then(|a| a.as_str())
            else {
                continue;
            };
            let Ok(sha) = svcinstall::file_sha256(&e.path().join(art)) else {
                continue; // 程序没落位（包不完整）→ 不声明
            };
            if let Ok(Some(d)) = manifest::parse_plugin_service(&text, &pkg, &sha) {
                out.push(d);
            }
        }
        out
    }

    /// 面板「共享插件」区：只读列出 `<DataRoot>/plugins/*`，不把它们算到任何 App 名下。
    fn shared_plugin_list(&self) -> Vec<Value> {
        let mut out = Vec::new();
        let Ok(rd) = std::fs::read_dir(self.core.data_root.plugins_dir()) else {
            return out;
        };
        for e in rd.flatten() {
            let pkg = e.file_name().to_string_lossy().to_string();
            if !valid_pkg_id(&pkg) || !e.path().is_dir() {
                continue;
            }
            let Ok(text) = std::fs::read_to_string(e.path().join("plugin.json")) else {
                continue;
            };
            let Ok(meta) = serde_json::from_str::<Value>(&text) else {
                continue;
            };
            if meta.get("id").and_then(|v| v.as_str()) != Some(pkg.as_str()) {
                continue;
            }
            out.push(json!({
                "id": pkg,
                "name": meta.get("name").cloned().unwrap_or(Value::Null),
                "version": meta.get("version").cloned().unwrap_or(Value::Null),
                "unofficial": meta.get("unofficial").and_then(|v| v.as_bool()).unwrap_or(false),
                "service_id": meta
                    .get("service")
                    .and_then(|s| s.get("id"))
                    .and_then(|id| id.as_str()),
            }));
        }
        out.sort_by(|a, b| {
            a["id"]
                .as_str()
                .unwrap_or("")
                .cmp(b["id"].as_str().unwrap_or(""))
        });
        out
    }

    fn svc_decl(&self, app_id: &str, id: &str) -> Result<manifest::SvcDecl, CapError> {
        self.svc_decls(app_id)?
            .into_iter()
            .find(|d| d.id == id)
            .ok_or_else(|| CapError::new("ENOENT", format!("manifest 没有声明服务 {id}")))
    }

    /// App origin（`{origin}` 占位符用；例如网盘页面的 https://netdisk.xiaochengxu.dev）。
    fn app_origin(&self, app_id: &str) -> String {
        self.core
            .db
            .get_app(app_id)
            .ok()
            .flatten()
            .map(|r| r.origin)
            .unwrap_or_default()
    }

    /// 插件落点固定为 `<app_dir>/svc/<id>/<id>.exe`（不看 URL 文件名，避免路径花样）。
    fn svc_exe_path(&self, app_id: &str, decl: &manifest::SvcDecl) -> std::path::PathBuf {
        // 随包程序：直接指向共享插件目录里那份（由 `xshell plugin install` 校验落位）
        if let (Some(pkg), Some(path)) = (&decl.artifact_package, &decl.artifact_path) {
            return if decl.artifact_app_private {
                self.core
                    .data_root
                    .app_data_dir(app_id)
                    .join("plugins")
                    .join(pkg)
                    .join(path)
            } else {
                self.core.data_root.plugins_dir().join(pkg).join(path)
            };
        }
        self.core
            .data_root
            .app_dir(app_id)
            .join("svc")
            .join(&decl.id)
            .join(format!("{}.exe", decl.id))
    }

    fn svc_spec(&self, decl: &manifest::SvcDecl, exe: String) -> service::Spec {
        service::Spec {
            id: decl.id.clone(),
            exe,
            args: decl.args.clone(),
            health: decl.health.clone(),
            auth: decl.auth,
            secrets: decl.secrets.clone(),
            cos_gateway: decl.cos_gateway.clone(),
            artifact_sha256: Some(decl.artifact_sha256.clone()),
            cwd: None,
        }
    }

    /// v0.8：把 manifest 声明的凭据用途解析成「启动时要注入的 stdin 行」。
    ///
    /// 规则（fail-closed）：声明了用途但没选档案 / 档案不存在 / 档案没允许这个应用 /
    /// 值读不出来 —— 一律 `Err`，调用方**不启动**插件。
    /// 审计只记档案 id 与结果，**永不记值**。
    fn resolve_spawn_secrets(
        &mut self,
        app_id: &str,
        decl: &manifest::SvcDecl,
    ) -> Result<Option<service::SpawnSecrets>, String> {
        if decl.secrets.is_empty() && decl.cos_gateway.is_none() {
            return Ok(None);
        }
        let profiles = secrets::Profiles::new(&self.core.data_root.root);
        let mut purposes = Vec::with_capacity(decl.secrets.len());
        let mut lines = Vec::with_capacity(decl.secrets.len());
        for want in &decl.secrets {
            if decl
                .cos_gateway
                .as_ref()
                .is_some_and(|g| g.purpose == want.purpose)
            {
                // 新壳优先用网关；同名的旧 secrets 声明留给旧壳兼容，不再向档案取值。
                continue;
            }
            let profile_id = self
                .core
                .db
                .svc_secret(app_id, &want.purpose)
                .map_err(|e| format!("读取凭据引用失败：{e}"))?
                .ok_or_else(|| {
                    format!(
                        "这个应用的插件需要凭据档案（用途 {}），但还没有指定；\
                         请在应用设置里选择，或到 XShell 面板的「凭据档案」里先登记一个",
                        want.purpose
                    )
                })?;
            let profile = profiles.get(&profile_id).ok_or_else(|| {
                format!("凭据档案 {profile_id:?} 不存在（可能已被删除）；请重新指定")
            })?;
            if !profile.allows(app_id) {
                return Err(format!(
                    "凭据档案 {profile_id:?} 没有授权给这个应用；请在 XShell 面板里勾选"
                ));
            }
            match profile.read_values() {
                Ok((ak, sk)) => {
                    // 环境量名 → 值：按声明里给的顺序取。约定 access_key/secret_key 两个角色，
                    // 其余角色按声明顺序依次拿 AK、SK（够用且明确）。
                    let mut values = serde_json::Map::new();
                    for (role, name) in &want.env {
                        let v = if role == "access_key" { &ak } else { &sk };
                        values.insert(name.clone(), Value::String(v.clone()));
                    }
                    lines.push(
                        serde_json::json!({ "purpose": want.purpose, "values": values })
                            .to_string(),
                    );
                    purposes.push(want.purpose.clone());
                    self.core.audit.record(
                        "secret.read",
                        Some(app_id),
                        json!({ "profile": profile_id, "purpose": want.purpose, "ok": true }),
                    );
                }
                Err(e) => {
                    self.core.audit.record(
                        "secret.read",
                        Some(app_id),
                        json!({ "profile": profile_id, "purpose": want.purpose, "ok": false }),
                    );
                    return Err(format!(
                        "凭据档案 {profile_id:?} 不可读：{e}（在 XShell 面板重填目标名或轮换）"
                    ));
                }
            }
        }
        if let Some(gw) = &decl.cos_gateway {
            let cfg = cos::ConfigStore::new(&self.core.data_root.root).load();
            if !cfg.is_ready() {
                return Err(
                    "这个应用的插件需要壳 COS，但壳内置 COS 未启用或默认连接不完整".to_string(),
                );
            }
            let profile = profiles.get(&cfg.profile_id).ok_or_else(|| {
                format!(
                    "壳 COS 默认连接 {:?} 的凭据档案不存在；请先在壳面板重新保存连接",
                    cfg.profile_id
                )
            })?;
            profile.check_readable().map_err(|e| {
                format!(
                    "壳 COS 默认连接 {:?} 的凭据不可读：{e}；请在壳面板重新填写",
                    cfg.profile_id
                )
            })?;
            let endpoint =
                crate::cos_gateway::endpoint_for(&self.core.data_root.root, app_id, gw.prefix)?;
            let mut values = serde_json::Map::new();
            for (role, name) in &gw.env {
                let value = match role.as_str() {
                    "access_key" => "xshell-gateway".to_string(),
                    "secret_key" => "xshell-gateway".to_string(),
                    "endpoint" => endpoint.clone(),
                    "bucket" => cfg.bucket.clone(),
                    "region" => cfg.region.clone(),
                    "path_style" => "true".to_string(),
                    "driver" => "cos".to_string(),
                    other => {
                        return Err(format!(
                            "cos_gateway 用途 {} 的角色 {other:?} 不支持",
                            gw.purpose
                        ));
                    }
                };
                values.insert(name.clone(), Value::String(value));
            }
            lines.push(serde_json::json!({ "purpose": gw.purpose, "values": values }).to_string());
            purposes.push(gw.purpose.clone());
            self.core.audit.record(
                "cos.gateway.grant",
                Some(app_id),
                json!({
                    "connection": cfg.profile_id,
                    "bucket": cfg.bucket,
                    "region": cfg.region,
                    "prefix": gw.prefix,
                }),
            );
        }
        Ok(Some(service::SpawnSecrets { purposes, lines }))
    }

    fn svc_approval_matches(
        &self,
        app_id: &str,
        decl: &manifest::SvcDecl,
        exe: String,
    ) -> Result<bool, CapError> {
        let spec = self.svc_spec(decl, exe);
        let approved = self
            .core
            .db
            .get_svc_approval(app_id, &decl.id)
            .map_err(|e| CapError::new("EIO", e.to_string()))?;
        Ok(approved.as_deref() == Some(spec.hash().as_str()))
    }

    /// `svc.list`：页面据此显示「安装 / 启动 / 运行中」。
    fn svc_list(&mut self, app_id: &str) -> Result<Value, CapError> {
        let mut services = Vec::new();
        for decl in self.svc_decls(app_id)? {
            let exe = self.svc_exe_path(app_id, &decl);
            let exe_s = exe.to_string_lossy().to_string();
            let installed = exe.is_file() && self.svc_approval_matches(app_id, &decl, exe_s)?;
            let running = self.svc.status(app_id, &decl.id).is_some();
            services.push(json!({
                "id": decl.id,
                "name": decl.name,
                "installed": installed,
                "running": running,
                "sha256": decl.artifact_sha256,
            }));
        }
        Ok(json!({ "services": services }))
    }

    /// `svc.install`：按 manifest 声明下载 artifact → 校验 → 原生确认 → 记 spec hash。
    fn svc_install(
        &mut self,
        app_id: &str,
        window_key: &str,
        args: &Value,
        call_id: &str,
    ) -> Result<Option<Value>, CapError> {
        if args.get("exe").is_some() || args.get("args").is_some() || args.get("health").is_some() {
            return Err(CapError::new(
                "EINVAL",
                "bridge 0.5 起由 manifest 的 x_shell.svc 声明服务；页面只传 { id }",
            ));
        }
        let id = svc_id(args)?;
        let decl = self.svc_decl(app_id, &id)?;
        let dest = self.svc_exe_path(app_id, &decl);
        let exe = dest.to_string_lossy().to_string();
        if dest.is_file() && self.svc_approval_matches(app_id, &decl, exe)? {
            return Ok(Some(json!({
                "cancelled": false,
                "id": id,
                "installed": true,
                "sha256": decl.artifact_sha256,
            })));
        }
        if let Some(p) = &self.pending_svc
            && p.app_id == app_id
        {
            return Err(CapError::new("EBUSY", "已有进行中的插件安装"));
        }
        let is_package = decl.artifact_package.is_some();
        let sha_want = decl.artifact_sha256.clone();
        let th_app = app_id.to_string();
        let th_call = call_id.to_string();
        let proxy = self.proxy.clone();
        let decl_for_thread = decl.clone();
        let dest_for_thread = dest.clone();
        std::thread::spawn(move || {
            // 随包程序不下载：直接校验共享插件目录里那份文件的 sha256
            let staged: Result<(), String> = if is_package {
                match svcinstall::file_sha256(&dest_for_thread) {
                    Ok(got) if got.eq_ignore_ascii_case(&sha_want) => Ok(()),
                    Ok(_) => Err("共享插件包里的程序与 manifest 声明的 sha256 不一致".to_string()),
                    Err(e) => Err(e),
                }
            } else {
                svcinstall::download(
                    &decl_for_thread.artifact_url,
                    &dest_for_thread,
                    &decl_for_thread.artifact_sha256,
                    decl_for_thread.artifact_size,
                )
            };
            let picked = match staged {
                Err(e) => Err(e),
                Ok(()) => {
                    // v0.7：声明了 auth:"shell" 时把「壳代认证」写进确认框——用户得知道自己不会被要密码，
                    // 也得知道壳会为此给插件发公钥、转发时注入 60 秒票据。
                    let auth_note = if decl_for_thread.auth == crate::service::SvcAuth::Shell {
                        "\n\n壳会话：XShell 会代这个应用向插件认证（每次启动生成临时密钥、转发时注入 60 秒票据），\
                         你不需要再给插件设访问密码。"
                    } else {
                        ""
                    };
                    let line = format!(
                        "{}\n\n位置：{}\nSHA256：{}\n\n插件：{}（{}）\n启动参数：{}\n\n程序来自应用 manifest 的声明；只有你在这里确认后才会运行。{}",
                        if is_package {
                            if decl_for_thread.artifact_app_private {
                                "将运行本应用私有插件包内的程序（带本机进程）"
                            } else {
                                "将运行共享插件包内的程序（带本机进程）"
                            }
                        } else {
                            "将下载并运行专有插件（带本机进程）"
                        },
                        dest_for_thread.display(),
                        sha_want,
                        decl_for_thread.name,
                        decl_for_thread.id,
                        decl_for_thread.args.join(" "),
                        auth_note,
                    );
                    let ok = rfd::MessageDialog::new()
                        .set_title("确认安装插件")
                        .set_description(line)
                        .set_buttons(rfd::MessageButtons::YesNo)
                        .show()
                        == rfd::MessageDialogResult::Yes;
                    if ok {
                        Ok(dest_for_thread.to_string_lossy().to_string())
                    } else {
                        Err(String::new()) // 空串 = 用户取消
                    }
                }
            };
            let _ = proxy.send_event(UserEvent::SvcPicked {
                app_id: th_app,
                call_id: th_call,
                picked,
            });
        });
        self.pending_svc = Some(PendingSvc {
            app_id: app_id.to_string(),
            window_key: window_key.to_string(),
            call_id: call_id.to_string(),
            decl,
        });
        Ok(None)
    }

    fn on_svc_picked(&mut self, app_id: &str, call_id: &str, picked: Result<String, String>) {
        let Some(p) = self.pending_svc.take() else {
            return;
        };
        if p.app_id != app_id || p.call_id != call_id {
            self.pending_svc = Some(p);
            return;
        }
        let alive = self
            .sessions
            .values()
            .any(|s| s.app_id == app_id && s.window_key == p.window_key);
        let result: Result<Value, CapError> = match picked {
            Err(msg) if msg.is_empty() => Ok(json!({ "cancelled": true })),
            Err(msg) => Err(CapError::new("EIO", msg)),
            Ok(_) if !alive => Ok(json!({ "cancelled": true })),
            Ok(exe) => {
                let spec = self.svc_spec(&p.decl, exe);
                match self
                    .core
                    .db
                    .upsert_svc_approval(app_id, &p.decl.id, &spec.hash())
                {
                    Ok(()) => {
                        self.svc.stop(app_id, &p.decl.id);
                        self.core.audit.record(
                            "svc.install",
                            Some(app_id),
                            json!({
                                "id": p.decl.id,
                                "artifact": p.decl.artifact_url,
                                "sha256": p.decl.artifact_sha256,
                                "ok": true,
                            }),
                        );
                        Ok(json!({
                            "cancelled": false,
                            "id": p.decl.id,
                            "installed": true,
                            "sha256": p.decl.artifact_sha256,
                        }))
                    }
                    Err(e) => Err(CapError::new("EIO", e.to_string())),
                }
            }
        };
        self.resolve_window(app_id, &p.window_key, call_id, &result);
    }

    /// `svc.start`：校验 hash → 解析 `{appdata}` → 起进程并等健康检查。
    fn svc_start(
        &mut self,
        app_id: &str,
        window_key: &str,
        args: &Value,
        call_id: &str,
    ) -> Result<Option<Value>, CapError> {
        if args.get("exe").is_some() || args.get("args").is_some() || args.get("health").is_some() {
            return Err(CapError::new(
                "EINVAL",
                "bridge 0.5 起由 manifest 的 x_shell.svc 声明服务；页面只传 { id }",
            ));
        }
        let id = svc_id(args)?;
        let decl = self.svc_decl(app_id, &id)?;
        let dest = self.svc_exe_path(app_id, &decl);
        if !dest.is_file() {
            return Err(CapError::new("ENOENT", "插件未安装，请先 svc.install"));
        }
        let exe = dest.to_string_lossy().to_string();
        if !self.svc_approval_matches(app_id, &decl, exe.clone())? {
            return Err(CapError::new(
                "EPERM",
                "manifest 与已确认的插件版本不一致，请重新 svc.install",
            ));
        }
        let appdata = self.core.data_root.app_data_dir(app_id);
        let origin = self.app_origin(app_id);
        self.audit_svc_session(app_id, &decl);
        let spawn_secrets = match self.resolve_spawn_secrets(app_id, &decl) {
            Ok(s) => s,
            Err(e) => {
                self.core.audit.record(
                    "svc.start",
                    Some(app_id),
                    json!({ "svc": decl.id, "ok": false, "reason": "secret" }),
                );
                return Err(CapError::new("EPERM", e));
            }
        };
        let mut spec = self.svc_spec(&decl, exe);
        // `{appdata}` / `{origin}` 在启动时展开；hash 用的是未展开的原始 args。
        spec.args = spec
            .args
            .iter()
            .map(|a| {
                a.replace("{appdata}", &appdata.to_string_lossy())
                    .replace("{origin}", &origin)
            })
            .collect();
        // 子进程从可写的 appdata 目录启动；壳自启时 cwd 是 System32，服务写 data/ 会失败。
        spec.cwd = Some(appdata.join("svc").join(&decl.id));
        let svc = self.svc.clone();
        let proxy = self.proxy.clone();
        let app = app_id.to_string();
        let key = window_key.to_string();
        let call = call_id.to_string();
        let id_for_result = id.clone();
        std::thread::spawn(move || {
            let result = match spawn_secrets {
                Some(sec) => svc.start_with_secrets(&app, &spec, Some(&sec)),
                None => svc.start(&app, &spec),
            }
            .map(|_| {
                json!({
                    "running": true,
                    "baseUrl": format!("https://{}/{}", service::HOST, id_for_result),
                })
            })
            .map_err(|e| CapError::new("EIO", e));
            let _ = proxy.send_event(UserEvent::SvcStarted {
                app_id: app,
                window_key: key,
                call_id: call,
                result: Box::new(result),
            });
        });
        Ok(None)
    }

    /// 应用窗口打开时，拉起 manifest 声明且已批准的 `start_on_open` 服务。
    fn autostart_services(&mut self, app_id: &str) {
        let Ok(decls) = self.svc_decls(app_id) else {
            return;
        };
        let appdata = self.core.data_root.app_data_dir(app_id);
        let origin = self.app_origin(app_id);
        for decl in decls.into_iter().filter(|d| d.start_on_open) {
            if self.svc.status(app_id, &decl.id).is_some() {
                continue;
            }
            let dest = self.svc_exe_path(app_id, &decl);
            if !dest.is_file() {
                continue;
            }
            let exe = dest.to_string_lossy().to_string();
            if !matches!(
                self.svc_approval_matches(app_id, &decl, exe.clone()),
                Ok(true)
            ) {
                continue;
            }
            self.audit_svc_session(app_id, &decl);
            let spawn_secrets = match self.resolve_spawn_secrets(app_id, &decl) {
                Ok(s) => s,
                Err(_) => {
                    self.core.audit.record(
                        "svc.start",
                        Some(app_id),
                        json!({ "svc": decl.id, "ok": false, "reason": "secret" }),
                    );
                    continue;
                }
            };
            let mut spec = self.svc_spec(&decl, exe);
            spec.args = spec
                .args
                .iter()
                .map(|a| {
                    a.replace("{appdata}", &appdata.to_string_lossy())
                        .replace("{origin}", &origin)
                })
                .collect();
            // autostart 与 svc.start 用同一个可写 cwd，避免登录自启时落到 System32。
            spec.cwd = Some(appdata.join("svc").join(&decl.id));
            let svc = self.svc.clone();
            let app = app_id.to_string();
            std::thread::spawn(move || match spawn_secrets {
                Some(sec) => {
                    let _ = svc.start_with_secrets(&app, &spec, Some(&sec));
                }
                None => {
                    let _ = svc.start(&app, &spec);
                }
            });
        }
    }

    /// v0.7：服务以「壳会话」模式启动时记一条审计。
    /// 只在启动时记（不逐请求记）：一次进目录就是几十个请求，逐条记会把审计刷爆。
    fn audit_svc_session(&mut self, app_id: &str, decl: &manifest::SvcDecl) {
        if decl.auth != crate::service::SvcAuth::Shell {
            return;
        }
        let pubkey = self.svc.pubkey_b64().unwrap_or_default();
        let prefix: String = pubkey.chars().take(8).collect();
        self.core.audit.record(
            "svc.session",
            Some(app_id),
            json!({
                "svc": decl.id,
                "mode": "shell",
                "pubkey": prefix,
                "ok": !pubkey.is_empty(),
            }),
        );
    }

    fn on_svc_started(
        &mut self,
        app_id: &str,
        window_key: &str,
        call_id: &str,
        result: Result<Value, CapError>,
    ) {
        match &result {
            Ok(_) => self
                .core
                .audit
                .record("svc.start", Some(app_id), json!({ "ok": true })),
            Err(e) => self.core.audit.record(
                "svc.start",
                Some(app_id),
                json!({ "ok": false, "code": e.code, "message": e.msg }),
            ),
        }
        self.resolve_window(app_id, window_key, call_id, &result);
    }

    /// `pkg.install`：从 https 链接下载插件包 → 验签/校验 → 原子落位（默认不启用）。
    fn pkg_install(
        &mut self,
        app_id: &str,
        window_key: &str,
        args: &Value,
        call_id: &str,
    ) -> Result<Option<Value>, CapError> {
        self.core.check_perm(app_id, "pkg.install")?;
        let url = str_arg(args, "url")?;
        if !url.starts_with("https://") {
            return Err(CapError::new("EINVAL", "只接受 https 的包地址"));
        }
        let data_root = self.core.data_root.root.clone();
        let app_data = self.core.data_root.app_data_dir(app_id);
        let proxy = self.proxy.clone();
        let th_app = app_id.to_string();
        let th_key = window_key.to_string();
        let th_call = call_id.to_string();
        std::thread::spawn(move || {
            let tmp = data_root
                .join("tmp")
                .join(format!("pkg-fetch-{}.xplugin", std::process::id()));
            let result = pkg::fetch_to(&url, &tmp)
                .and_then(|()| pkg::install(&tmp, &data_root, Some(&app_data), false, false))
                .map(|msg| json!({ "installed": true, "message": msg }))
                .map_err(|e| CapError::new("EIO", e));
            let _ = std::fs::remove_file(&tmp);
            let _ = proxy.send_event(UserEvent::PkgInstalled {
                app_id: th_app,
                window_key: th_key,
                call_id: th_call,
                result: Box::new(result),
            });
        });
        Ok(None)
    }

    fn on_pkg_installed(
        &mut self,
        app_id: &str,
        window_key: &str,
        call_id: &str,
        result: Result<Value, CapError>,
    ) {
        match &result {
            Ok(v) => self.core.audit.record(
                "pkg.install",
                Some(app_id),
                json!({ "ok": true, "message": v.get("message") }),
            ),
            Err(e) => self.core.audit.record(
                "pkg.install",
                Some(app_id),
                json!({ "ok": false, "code": e.code, "message": e.msg }),
            ),
        }
        self.resolve_window(app_id, window_key, call_id, &result);
    }

    /// `pkg.catalog`：拉取插件目录并验证 detached 签名（`<url>.sig`）。
    fn pkg_catalog(
        &mut self,
        app_id: &str,
        window_key: &str,
        args: &Value,
        call_id: &str,
    ) -> Result<Option<Value>, CapError> {
        self.core.check_perm(app_id, "pkg.catalog")?;
        let url = str_arg(args, "url")?;
        if !url.starts_with("https://") {
            return Err(CapError::new("EINVAL", "目录地址必须是 https"));
        }
        let data_root = self.core.data_root.root.clone();
        let proxy = self.proxy.clone();
        let th_app = app_id.to_string();
        let th_key = window_key.to_string();
        let th_call = call_id.to_string();
        std::thread::spawn(move || {
            let result = (|| -> Result<Value, CapError> {
                let body =
                    pkg::fetch_bytes(&url, 2 * 1024 * 1024).map_err(|e| CapError::new("EIO", e))?;
                let sig = pkg::fetch_bytes(&format!("{url}.sig"), 4096)
                    .map_err(|e| CapError::new("EIO", format!("目录签名取不到：{e}")))?;
                let sig_text = String::from_utf8(sig)
                    .map_err(|_| CapError::new("EINVAL", "目录签名不是文本"))?;
                let key_id = sign::verify_catalog(&body, &sig_text, &data_root)
                    .map_err(|e| CapError::new("EPERM", e))?;
                let catalog: Value = serde_json::from_slice(&body)
                    .map_err(|e| CapError::new("EINVAL", format!("目录不是合法 JSON：{e}")))?;
                Ok(json!({ "keyId": key_id, "catalog": catalog }))
            })();
            let _ = proxy.send_event(UserEvent::PkgCatalog {
                app_id: th_app,
                window_key: th_key,
                call_id: th_call,
                result: Box::new(result),
            });
        });
        Ok(None)
    }

    fn on_pkg_catalog(
        &mut self,
        app_id: &str,
        window_key: &str,
        call_id: &str,
        result: Result<Value, CapError>,
    ) {
        match &result {
            Ok(v) => self.core.audit.record(
                "pkg.catalog",
                Some(app_id),
                json!({ "ok": true, "keyId": v.get("keyId") }),
            ),
            Err(e) => self.core.audit.record(
                "pkg.catalog",
                Some(app_id),
                json!({ "ok": false, "code": e.code, "message": e.msg }),
            ),
        }
        self.resolve_window(app_id, window_key, call_id, &result);
    }

    // ---------- v0.9：壳内置 COS / App 存储 ----------

    fn storage_call(
        &mut self,
        app_id: &str,
        window_key: &str,
        cap: &str,
        args: &Value,
        call_id: &str,
    ) -> Result<Option<Value>, CapError> {
        if cap == "storage.info" {
            let cfg = cos::ConfigStore::new(&self.core.data_root.root).load();
            let override_row = self
                .core
                .db
                .get_storage_override(app_id)
                .map_err(|e| CapError::new("EIO", e.to_string()))?;
            let enabled = resolve_storage_target(&cfg, override_row.as_ref()).is_ok();
            return Ok(Some(json!({
                "enabled": enabled,
                "prefix": cos::app_prefix(app_id),
                "maxBytes": cos::MAX_OBJECT_BYTES,
            })));
        }

        let cos_cfg = cos::ConfigStore::new(&self.core.data_root.root).load();
        let override_row = self
            .core
            .db
            .get_storage_override(app_id)
            .map_err(|e| CapError::new("EIO", e.to_string()))?;
        let (profile_id, bucket, region, _) =
            resolve_storage_target(&cos_cfg, override_row.as_ref())
                .map_err(|e| CapError::new("EPERM", e))?;
        let profile = secrets::Profiles::new(&self.core.data_root.root)
            .get(&profile_id)
            .ok_or_else(|| CapError::new("EPERM", "COS 连接引用的凭据不存在"))?;

        let (op, audit_args) = match cap {
            "storage.list" => {
                let prefix = match args.get("prefix").and_then(|v| v.as_str()) {
                    Some(p) if !p.is_empty() => normalize_storage_prefix(p)?,
                    _ => String::new(),
                };
                (
                    StorageOp::List {
                        prefix: prefix.clone(),
                    },
                    json!({ "prefix": prefix }),
                )
            }
            "storage.read" => {
                let key = storage_key_arg(args)?;
                (StorageOp::Read { key: key.clone() }, json!({ "key": key }))
            }
            "storage.write" => {
                let key = storage_key_arg(args)?;
                let data = args
                    .get("data")
                    .and_then(|v| v.as_str())
                    .ok_or_else(|| CapError::new("EINVAL", "缺少 data 字符串"))?;
                if data.len() > cos::MAX_OBJECT_BYTES {
                    return Err(CapError::new(
                        "ETOOLARGE",
                        format!("对象超过 {} MiB 上限", cos::MAX_OBJECT_BYTES / 1024 / 1024),
                    ));
                }
                (
                    StorageOp::Write {
                        key: key.clone(),
                        data: data.to_string(),
                    },
                    json!({ "key": key, "bytes": data.len() }),
                )
            }
            "storage.remove" => {
                let key = storage_key_arg(args)?;
                (
                    StorageOp::Remove { key: key.clone() },
                    json!({ "key": key }),
                )
            }
            other => return Err(CapError::new("EUNSUPPORTED", format!("未知能力: {other}"))),
        };

        let proxy = self.proxy.clone();
        let th_app = app_id.to_string();
        let th_key = window_key.to_string();
        let th_call = call_id.to_string();
        let th_cap = cap.to_string();
        let th_profile = profile_id.clone();
        let app_prefix = cos::app_prefix(app_id);
        std::thread::spawn(move || {
            let result = run_storage_op(&op, &profile, &bucket, &region, &app_prefix);
            let _ = proxy.send_event(UserEvent::StorageDone {
                app_id: th_app,
                window_key: th_key,
                call_id: th_call,
                cap: th_cap,
                profile_id: th_profile,
                args: audit_args,
                result: Box::new(result),
            });
        });
        Ok(None)
    }

    fn on_storage_done(
        &mut self,
        app_id: &str,
        window_key: &str,
        call_id: &str,
        cap: &str,
        profile_id: &str,
        args: &Value,
        result: Result<Value, CapError>,
    ) {
        self.core.audit.record(
            "secret.read",
            Some(app_id),
            json!({
                "profile": profile_id,
                "caller": cap,
                "ok": result.is_ok(),
            }),
        );
        self.core.audit_bridge(app_id, cap, args, &result);
        self.resolve_window(app_id, window_key, call_id, &result);
    }

    fn cos_shell_ctx(&self, caller: &str) -> Result<(cos::Config, cos::Creds), CapError> {
        let cfg = cos::ConfigStore::new(&self.core.data_root.root).load();
        if !cfg.is_ready() {
            return Err(CapError::new(
                "EPERM",
                "壳内置 COS 尚未配置（需要启用并填写档案、桶、地域）",
            ));
        }
        let profile = secrets::Profiles::new(&self.core.data_root.root)
            .get(&cfg.profile_id)
            .ok_or_else(|| CapError::new("EPERM", "COS 配置引用的凭据档案不存在"))?;
        let (access_key, secret_key) = match profile.read_values() {
            Ok(v) => {
                self.core.audit.record(
                    "secret.read",
                    None,
                    json!({ "profile": cfg.profile_id, "caller": caller, "ok": true }),
                );
                v
            }
            Err(e) => {
                self.core.audit.record(
                    "secret.read",
                    None,
                    json!({ "profile": cfg.profile_id, "caller": caller, "ok": false }),
                );
                return Err(CapError::new("EIO", e));
            }
        };
        Ok((
            cfg,
            cos::Creds {
                access_key,
                secret_key,
            },
        ))
    }

    fn svc_stop(&mut self, app_id: &str, args: &Value) -> Result<Value, CapError> {
        let id = svc_id(args)?;
        let stopped = self.svc.stop(app_id, &id);
        self.core.audit.record(
            "svc.stop",
            Some(app_id),
            json!({ "id": id, "stopped": stopped }),
        );
        Ok(json!({ "running": false, "stopped": stopped }))
    }

    fn svc_status(&mut self, app_id: &str, args: &Value) -> Result<Value, CapError> {
        let id = svc_id(args)?;
        let installed = self
            .core
            .db
            .get_svc_approval(app_id, &id)
            .map_err(|e| CapError::new("EIO", e.to_string()))?
            .is_some();
        let running = self.svc.status(app_id, &id);
        // 端口是壳的内部实现细节：不返回给页面（页面只用 `svc.localhost/<id>`）。
        Ok(json!({ "installed": installed, "running": running.is_some() }))
    }

    fn svc_forget(&mut self, app_id: &str, args: &Value) -> Result<Value, CapError> {
        let id = svc_id(args)?;
        self.svc.stop(app_id, &id);
        self.core
            .db
            .delete_svc_approval(app_id, &id)
            .map_err(|e| CapError::new("EIO", e.to_string()))?;
        self.core
            .audit
            .record("svc.forget", Some(app_id), json!({ "id": id }));
        Ok(json!({ "forgotten": true }))
    }

    /// `pkg.list`：壳统一落位的共享插件（只读，写盘与校验只由壳做）。
    fn pkg_list(&mut self, app_id: &str) -> Result<Value, CapError> {
        self.core.check_perm(app_id, "pkg.list")?;
        let dir = self.core.data_root.plugins_dir();
        let mut items: Vec<Value> = Vec::new();
        if let Ok(rd) = std::fs::read_dir(&dir) {
            for e in rd.flatten() {
                let id = e.file_name().to_string_lossy().to_string();
                if !valid_pkg_id(&id) || !e.path().is_dir() {
                    continue;
                }
                let Ok(text) = std::fs::read_to_string(e.path().join("plugin.json")) else {
                    continue;
                };
                let Ok(meta) = serde_json::from_str::<Value>(&text) else {
                    continue;
                };
                if meta.get("id").and_then(|v| v.as_str()) != Some(id.as_str()) {
                    continue; // 目录名必须等于 id
                }
                items.push(json!({
                    "id": id,
                    "name": meta.get("name").cloned().unwrap_or(Value::Null),
                    "version": meta.get("version").cloned().unwrap_or(Value::Null),
                    "unofficial": meta.get("unofficial").and_then(|v| v.as_bool()).unwrap_or(false),
                }));
            }
        }
        items.sort_by(|a, b| {
            a["id"]
                .as_str()
                .unwrap_or("")
                .cmp(b["id"].as_str().unwrap_or(""))
        });
        Ok(json!({ "plugins": items }))
    }

    /// `pkg.read`：读共享插件的 `plugin.json` / `main.js`（白名单 + 大小上限 + 只读）。
    fn pkg_read(&mut self, app_id: &str, args: &Value) -> Result<Value, CapError> {
        self.core.check_perm(app_id, "pkg.read")?;
        let id = str_arg(args, "id")?;
        if !valid_pkg_id(&id) {
            return Err(CapError::new("EINVAL", "插件 id 不合法"));
        }
        let file = str_arg(args, "file")?;
        if file != "plugin.json" && file != "main.js" {
            return Err(CapError::new(
                "EINVAL",
                "pkg.read 只允许 plugin.json / main.js",
            ));
        }
        let path = self.core.data_root.plugins_dir().join(&id).join(&file);
        let meta =
            std::fs::metadata(&path).map_err(|_| CapError::new("ENOENT", "共享插件不存在"))?;
        if !meta.is_file() {
            return Err(CapError::new("ENOENT", "共享插件不存在"));
        }
        if meta.len() > PKG_FILE_MAX_BYTES {
            return Err(CapError::new("ELIMIT", "插件文件超过 512 KiB 上限"));
        }
        let text = std::fs::read_to_string(&path)
            .map_err(|_| CapError::new("EIO", "读取失败或不是 UTF-8"))?;
        self.core.audit.record(
            "pkg.read",
            Some(app_id),
            json!({ "id": id, "file": file, "size": meta.len() }),
        );
        Ok(json!({
            "id": id,
            "file": file,
            "encoding": "utf8",
            "data": text,
            "size": meta.len(),
        }))
    }

    /// 把 `svc.localhost` 的转发目标登记成就绪的 loopback 主机（不弹框，审计里记逻辑名）。
    fn allow_loopback(&mut self, app_id: &str, port: u16) -> Result<(), CapError> {
        let eio = |e: anyhow::Error| CapError::new("EIO", e.to_string());
        let hosts = self.core.db.list_net_hosts(app_id).map_err(eio)?;
        for h in hosts.iter().filter(|h| h.host == "127.0.0.1") {
            let _ = self
                .core
                .db
                .remove_net_host(app_id, &h.host, h.port, &h.scheme);
        }
        self.core
            .db
            .upsert_net_host(&model::NetHost {
                app_id: app_id.to_string(),
                host: "127.0.0.1".into(),
                port,
                scheme: "http".into(),
                approved_at: util::now_ms(),
            })
            .map_err(eio)?;
        Ok(())
    }

    // ---------- v0.3：网络出口与下载 ----------

    fn net_policy(&self, app_id: &str) -> Result<NetPolicy, CapError> {
        let eio = |e: anyhow::Error| CapError::new("EIO", e.to_string());
        let rec = self
            .core
            .db
            .get_app(app_id)
            .map_err(eio)?
            .ok_or_else(|| CapError::new("ENOENT", "应用不存在"))?;
        let approved = self.core.db.list_net_hosts(app_id).map_err(eio)?;
        Ok(NetPolicy::new(&rec.origin, &rec.declared_hosts, approved))
    }

    /// `net.fetch` 限速：每 App 20 次/秒（固定窗口）。
    fn allow_net_rate(&mut self, app_id: &str) -> bool {
        let now = Instant::now();
        let slot = self.net_rate.entry(app_id.to_string()).or_insert((now, 0));
        if now.duration_since(slot.0) >= Duration::from_secs(1) {
            *slot = (now, 0);
        }
        slot.1 += 1;
        slot.1 <= 20
    }

    /// v0.7：给走 `net.fetch` / `net.download` 的 `svc.localhost` 请求补一条壳会话票据。
    ///
    /// WebView2 那条转发路径在 `svcproxy_webview` 里注入；这里是把逻辑地址改写成
    /// `http://127.0.0.1:<port>` 的另一条路，**必须注入同一条票据**，否则声明了
    /// `auth:"shell"` 的插件会把这类请求当未登录（401）——批量下载就是这么坏的。
    fn svc_session_header(&self, app_id: &str, svc_id: &str) -> Option<(String, String)> {
        let origin = self.app_origin(app_id);
        self.svc
            .ticket(app_id, svc_id, &origin)
            .ok()
            .map(|t| (crate::svcsession::HEADER.to_string(), t))
    }

    /// v0.9 / bridge 0.7：页面凭据代理。页面传 credential id 与字段名，壳读取值并
    /// 在壳内发请求；字段值从不返回页面。
    fn media_open_url(&mut self, app_id: &str, args: &Value) -> Result<Value, CapError> {
        let url = str_arg(args, "url")?;
        let headers = net::headers_from_value(args.get("headers"), true)?;
        let pairs = resolve_credential_replacements(
            &self.core.data_root.root,
            app_id,
            args.get("replace"),
        )?;
        let used = !pairs.is_empty();
        let policy = self.net_policy(app_id)?;
        let parsed = policy.check(&url, true)?;
        let has_auth = headers
            .iter()
            .any(|(k, _)| k.eq_ignore_ascii_case("authorization"));
        if (used || has_auth) && !policy.is_trusted(&parsed) {
            return Err(CapError::new(
                "EPERM",
                "带凭据的媒体地址只允许发给自身 origin 或用户批准的主机",
            ));
        }
        if !self.allow_net_rate(app_id) {
            return Err(CapError::new("EBUSY", "网络请求超过 20 次/秒"));
        }
        let mime = args
            .get("mime")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        let replace = args.get("replace").cloned().unwrap_or_else(|| json!({}));
        let (media_id, expires_at) =
            media::open_remote(&self.core.db, app_id, url, headers, replace, mime)?;
        let host = if used {
            "<redacted>".to_string()
        } else {
            parsed.host_str().unwrap_or("").to_string()
        };
        let path = if used {
            "<redacted>".to_string()
        } else {
            truncate_chars(parsed.path(), 40)
        };
        self.core.audit.record(
            "media.openUrl",
            Some(app_id),
            json!({
                "media_id": truncate_chars(&media_id, 8),
                "host": host,
                "path": path,
            }),
        );
        Ok(json!({
            "media_id": media_id,
            "url": format!("https://{}.localhost/m/{}", media::PROTOCOL, media_id),
            "expires_at": expires_at,
        }))
    }

    fn credential_request(
        &mut self,
        app_id: &str,
        window_key: &str,
        args: &Value,
        call_id: &str,
    ) -> Result<Option<Value>, CapError> {
        let credential_id = str_arg(args, "id")?;
        let method = args
            .get("method")
            .and_then(|v| v.as_str())
            .unwrap_or("GET")
            .trim()
            .to_ascii_uppercase();
        if !matches!(method.as_str(), "GET" | "HEAD" | "POST" | "PUT" | "DELETE") {
            return Err(CapError::new(
                "EINVAL",
                "method 只支持 GET/HEAD/POST/PUT/DELETE",
            ));
        }
        let mut url = str_arg(args, "url")?;
        let mut headers = net::headers_from_value(args.get("headers"), true)?;
        let has_replace = args.get("replace").and_then(|v| v.as_object()).is_some();
        let auth_none = args
            .get("auth")
            .and_then(|v| v.get("type"))
            .and_then(|v| v.as_str())
            .unwrap_or("none")
            == "none";
        headers.retain(|(k, _)| {
            let auth = k.eq_ignore_ascii_case("authorization");
            if auth {
                return has_replace && auth_none;
            }
            !k.eq_ignore_ascii_case("x-amz-date") && !k.eq_ignore_ascii_case("x-amz-content-sha256")
        });
        let body_text = args.get("body").and_then(|v| v.as_str()).unwrap_or("");
        let mut body = match args
            .get("bodyEncoding")
            .and_then(|v| v.as_str())
            .unwrap_or("utf8")
        {
            "base64" => util::b64_decode(body_text).map_err(|e| CapError::new("EINVAL", e))?,
            _ => body_text.as_bytes().to_vec(),
        };
        if matches!(method.as_str(), "GET" | "HEAD") && !body.is_empty() {
            return Err(CapError::new("EINVAL", "GET/HEAD 不接受 body"));
        }
        if body.len() > net::MAX_CREDENTIAL_BODY {
            return Err(CapError::new("ETOOLARGE", "请求体超过 16MiB"));
        }

        let pairs = resolve_credential_replacements(
            &self.core.data_root.root,
            app_id,
            args.get("replace"),
        )?;
        let used_replacements = !pairs.is_empty();
        for (token, value) in &pairs {
            url = url.replace(token, &url_replacement(value));
            for (_, v) in headers.iter_mut() {
                *v = v.replace(token, value);
            }
            body = replace_all_bytes(&body, token.as_bytes(), value.as_bytes());
        }

        let auth = args.get("auth").and_then(|v| v.as_object());
        let auth_type = auth
            .and_then(|a| a.get("type"))
            .and_then(|v| v.as_str())
            .unwrap_or("none");
        if !matches!(
            auth_type,
            "none" | "basic" | "bearer" | "header" | "query" | "cos-s3"
        ) {
            return Err(CapError::new("EINVAL", "未知的凭据认证类型"));
        }
        if auth_type != "none" {
            let fields =
                page_secrets::read_fields(&self.core.data_root.root, app_id, &credential_id)
                    .map_err(|e| CapError::new("EINVAL", e))?;
            let field = |name: &str| {
                fields
                    .get(name)
                    .cloned()
                    .ok_or_else(|| CapError::new("EINVAL", format!("凭据缺少字段 {name}")))
            };
            let a = auth.ok_or_else(|| CapError::new("EINVAL", "缺少 auth 对象"))?;
            match auth_type {
                "basic" => {
                    let password_field = a
                        .get("password_field")
                        .and_then(|v| v.as_str())
                        .unwrap_or("pass");
                    let password = field(password_field)?;
                    let user = if let Some(name) = a.get("user_field").and_then(|v| v.as_str()) {
                        field(name)?
                    } else {
                        a.get("user")
                            .and_then(|v| v.as_str())
                            .unwrap_or("")
                            .to_string()
                    };
                    headers.push((
                        "authorization".into(),
                        format!(
                            "Basic {}",
                            util::b64(format!("{user}:{password}").as_bytes())
                        ),
                    ));
                }
                "bearer" => {
                    let name = a.get("field").and_then(|v| v.as_str()).unwrap_or("token");
                    headers.push(("authorization".into(), format!("Bearer {}", field(name)?)));
                }
                "header" => {
                    let name = a
                        .get("name")
                        .and_then(|v| v.as_str())
                        .ok_or_else(|| CapError::new("EINVAL", "header 认证缺少 name"))?;
                    if !valid_header_name(name) {
                        return Err(CapError::new("EINVAL", "header 名称不合法"));
                    }
                    let field_name = a
                        .get("field")
                        .and_then(|v| v.as_str())
                        .ok_or_else(|| CapError::new("EINVAL", "header 认证缺少 field"))?;
                    let prefix = a.get("prefix").and_then(|v| v.as_str()).unwrap_or("");
                    headers.push((name.to_string(), format!("{prefix}{}", field(field_name)?)));
                }
                "query" => {
                    let name = a
                        .get("name")
                        .and_then(|v| v.as_str())
                        .ok_or_else(|| CapError::new("EINVAL", "query 认证缺少 name"))?;
                    let field_name = a
                        .get("field")
                        .and_then(|v| v.as_str())
                        .ok_or_else(|| CapError::new("EINVAL", "query 认证缺少 field"))?;
                    let mut u = url::Url::parse(&url)
                        .map_err(|e| CapError::new("EINVAL", format!("URL 非法：{e}")))?;
                    u.query_pairs_mut().append_pair(name, &field(field_name)?);
                    url = u.to_string();
                }
                "cos-s3" => {
                    let field_name = a
                        .get("access_key_field")
                        .and_then(|v| v.as_str())
                        .unwrap_or("secretId");
                    let secret_field = a
                        .get("secret_key_field")
                        .and_then(|v| v.as_str())
                        .unwrap_or("secretKey");
                    let creds = cos::Creds {
                        access_key: field(field_name)?,
                        secret_key: field(secret_field)?,
                    };
                    let u = url::Url::parse(&url)
                        .map_err(|e| CapError::new("EINVAL", format!("URL 非法：{e}")))?;
                    let host = u
                        .host_str()
                        .ok_or_else(|| CapError::new("EINVAL", "URL 缺少主机名"))?;
                    let region = a
                        .get("region")
                        .and_then(|v| v.as_str())
                        .map(str::to_string)
                        .or_else(|| cos_region_from_host(host))
                        .ok_or_else(|| CapError::new("EINVAL", "无法从 URL 推导 COS region"))?;
                    let mut extra: Vec<(&'static str, String)> = Vec::new();
                    if let Some((_, value)) = headers
                        .iter()
                        .find(|(name, _)| name.eq_ignore_ascii_case("content-type"))
                    {
                        extra.push(("content-type", value.clone()));
                    }
                    let signed = cos::gateway_auth_headers(
                        &method,
                        host,
                        u.path(),
                        u.query().unwrap_or(""),
                        &creds,
                        &region,
                        &extra,
                    )
                    .map_err(|e| CapError::new("EINVAL", e))?;
                    headers.extend(signed);
                }
                _ => {}
            }
        }

        let policy = self.net_policy(app_id)?;
        let parsed = policy.check(&url, true)?;
        if auth_type != "none" && !policy.is_trusted(&parsed) {
            return Err(CapError::new(
                "EPERM",
                "凭据只允许发给自身 origin 或已批准的主机",
            ));
        }
        if !self.allow_net_rate(app_id) {
            return Err(CapError::new("EBUSY", "网络请求超过 20 次/秒"));
        }
        let host = if used_replacements {
            "<redacted>".to_string()
        } else {
            parsed.host_str().unwrap_or("").to_string()
        };
        let path = if used_replacements {
            "<redacted>".to_string()
        } else {
            truncate_chars(parsed.path(), 40)
        };
        let timeout_ms = args
            .get("timeoutMs")
            .and_then(|v| v.as_u64())
            .unwrap_or(net::DEFAULT_FETCH_TIMEOUT_MS);
        if !(1000..=net::MAX_FETCH_TIMEOUT_MS).contains(&timeout_ms) {
            return Err(CapError::new("EINVAL", "timeoutMs 超出范围"));
        }
        let spec = net::CredentialRequestSpec {
            url,
            method,
            headers,
            body,
            timeout: Duration::from_millis(timeout_ms),
        };
        let proxy = self.proxy.clone();
        let app = app_id.to_string();
        let key = window_key.to_string();
        let call = call_id.to_string();
        let th_credential = credential_id.clone();
        let th_host = host.clone();
        let th_path = path.clone();
        std::thread::spawn(move || {
            let result = net::request_credential(&policy, &spec).map(|o| {
                let headers: serde_json::Map<String, Value> = o
                    .headers
                    .iter()
                    .map(|(k, v)| (k.clone(), Value::String(v.clone())))
                    .collect();
                json!({
                    "status": o.status,
                    "headers": headers,
                    "body": util::b64(&o.body),
                    "bodyEncoding": "base64",
                    "bytes": o.body.len(),
                })
            });
            let _ = proxy.send_event(UserEvent::CredentialFetched {
                app_id: app,
                window_key: key,
                call_id: call,
                credential_id: th_credential,
                host: th_host,
                path: th_path,
                result: Box::new(result),
            });
        });
        Ok(None)
    }

    fn net_fetch(
        &mut self,
        app_id: &str,
        window_key: &str,
        args: &Value,
        call_id: &str,
    ) -> Result<Option<Value>, CapError> {
        let mut url = str_arg(args, "url")?;
        // v0.4：应用自带扩展的逻辑地址 `https://svc.localhost/<id>/...` → 该扩展的 loopback 端口。
        // 页面与插件只认逻辑名；端口由壳分配，换端口不影响应用配置。
        let mut svc_audit: Option<(String, String)> = None;
        let mut svc_id: Option<String> = None;
        if let Some((id, tail)) = parse_svc_url(&url) {
            // svc.status 的权限映射到 svc.local（CAPS 里同一权限组）。
            self.core.check_perm(app_id, "svc.status")?;
            let port = self
                .svc
                .status(app_id, &id)
                .ok_or_else(|| CapError::new("ENOENT", "扩展未启动：请先调用 svc.start"))?;
            self.allow_loopback(app_id, port)?;
            let audit_path = format!("/{id}{}", tail.split('?').next().unwrap_or(""));
            url = format!("http://127.0.0.1:{port}{tail}");
            svc_id = Some(id.clone());
            svc_audit = Some((service::HOST.to_string(), audit_path));
        }
        let method = args
            .get("method")
            .and_then(|v| v.as_str())
            .unwrap_or("GET")
            .to_ascii_uppercase();
        if method != "GET" && method != "POST" {
            return Err(CapError::new("EINVAL", "method 只支持 GET / POST"));
        }
        let mut headers = net::headers_from_value(args.get("headers"), method == "POST")?;
        // 壳会话：svc.localhost 的目标要带上票据（页面自带的同名头一律丢弃，防伪造）。
        if let Some(id) = svc_id.as_deref() {
            headers.retain(|(k, _)| !k.eq_ignore_ascii_case(crate::svcsession::HEADER));
            if let Some(h) = self.svc_session_header(app_id, id) {
                headers.push(h);
            }
        }
        let body = args
            .get("body")
            .and_then(|v| v.as_str())
            .map(|s| s.to_string());
        if method == "GET" && body.is_some() {
            return Err(CapError::new("EINVAL", "GET 不接受 body"));
        }
        let timeout_ms = args
            .get("timeoutMs")
            .and_then(|v| v.as_u64())
            .unwrap_or(net::DEFAULT_FETCH_TIMEOUT_MS);
        if !(1000..=net::MAX_FETCH_TIMEOUT_MS).contains(&timeout_ms) {
            return Err(CapError::new(
                "EINVAL",
                format!("timeoutMs 须在 1000-{} 之间", net::MAX_FETCH_TIMEOUT_MS),
            ));
        }
        let policy = self.net_policy(app_id)?;
        let parsed = policy.check(&url, false)?;
        if !self.allow_net_rate(app_id) {
            return Err(CapError::new("EBUSY", "net.fetch 超过 20 次/秒"));
        }
        // follow:false = 不跟随重定向，把 302 与 location 原样回给 App。
        // 用途：音源直链这类「跳转即答案」的接口，App 需要自己决定跳过去还是改写协议。
        let follow = args.get("follow").and_then(|v| v.as_bool()).unwrap_or(true);
        let (host, path) = match svc_audit {
            Some((h, p)) => (h, truncate_chars(&p, 40)),
            None => (
                parsed.host_str().unwrap_or("").to_string(),
                truncate_chars(parsed.path(), 40),
            ),
        };
        let spec = net::FetchSpec {
            url,
            method,
            headers,
            body,
            timeout: Duration::from_millis(timeout_ms),
            follow,
        };
        let proxy = self.proxy.clone();
        let app = app_id.to_string();
        let key = window_key.to_string();
        let call = call_id.to_string();
        std::thread::spawn(move || {
            let result = net::fetch_text(&policy, &spec).map(|o| {
                let headers: serde_json::Map<String, Value> = o
                    .headers
                    .iter()
                    .map(|(k, v)| (k.clone(), Value::String(v.clone())))
                    .collect();
                json!({
                    "status": o.status,
                    "headers": headers,
                    "body": o.body,
                    "encoding": "utf8",
                })
            });
            let _ = proxy.send_event(UserEvent::NetFetched {
                app_id: app,
                window_key: key,
                call_id: call,
                host,
                path,
                result: Box::new(result),
            });
        });
        Ok(None)
    }

    fn net_download(
        &mut self,
        app_id: &str,
        window_key: &str,
        args: &Value,
        call_id: &str,
    ) -> Result<Option<Value>, CapError> {
        let eio = |e: anyhow::Error| CapError::new("EIO", e.to_string());
        let mut url = str_arg(args, "url")?;
        let dir = str_arg(args, "dir")?;
        let rel = str_arg(args, "rel")?;
        net::validate_download_rel(&rel)?;
        let mut headers = net::headers_from_value(args.get("headers"), false)?;
        let mut media_audit: Option<String> = None;
        if let Some((resolved, mut resolved_headers, media_id)) =
            media::resolve_remote_download(&self.core.db, app_id, &self.core.data_root.root, &url)?
        {
            url = resolved;
            headers.append(&mut resolved_headers);
            media_audit = Some(media_id);
        }
        // bridge 0.5：`https://svc.localhost/<id>/…` 由壳改写成 loopback（与 net.fetch 同规则）。
        // 网盘的批量下载逐个文件走签名链接，因此这里必须认得这种 URL。
        let mut svc_audit: Option<String> = None;
        let mut svc_id: Option<String> = None;
        if let Some((id, tail)) = parse_svc_url(&url) {
            self.core.check_perm(app_id, "svc.status")?;
            let port = self
                .svc
                .status(app_id, &id)
                .ok_or_else(|| CapError::new("ENOENT", "扩展未启动：请先调用 svc.start"))?;
            self.allow_loopback(app_id, port)?;
            svc_audit = Some(format!("/{id}{}", tail.split('?').next().unwrap_or("")));
            url = format!("http://127.0.0.1:{port}{tail}");
            svc_id = Some(id.clone());
        }
        // 壳会话：下载同样要带票据，否则声明 auth:"shell" 的插件会 401。
        if let Some(id) = svc_id.as_deref() {
            headers.retain(|(k, _)| !k.eq_ignore_ascii_case(crate::svcsession::HEADER));
            if let Some(h) = self.svc_session_header(app_id, id) {
                headers.push(h);
            }
        }
        let overwrite = match args
            .get("overwrite")
            .and_then(|v| v.as_str())
            .unwrap_or("never")
        {
            "never" => Overwrite::Never,
            "replace" => Overwrite::Replace,
            other => {
                return Err(CapError::new(
                    "EINVAL",
                    format!("overwrite 只能是 never / replace：{other}"),
                ));
            }
        };
        let max_bytes = match args.get("maxBytes") {
            Some(v) => Some(
                v.as_u64()
                    .ok_or_else(|| CapError::new("EINVAL", "maxBytes 必须是非负整数"))?,
            ),
            None => None,
        };
        if let Some(m) = max_bytes
            && m == 0
        {
            return Err(CapError::new("EINVAL", "maxBytes 不能为 0"));
        }
        let timeout_ms = args
            .get("timeoutMs")
            .and_then(|v| v.as_u64())
            .unwrap_or(net::DEFAULT_DOWNLOAD_TIMEOUT_MS);
        if !(60_000..=net::MAX_DOWNLOAD_TIMEOUT_MS).contains(&timeout_ms) {
            return Err(CapError::new(
                "EINVAL",
                format!("timeoutMs 须在 60000-{} 之间", net::MAX_DOWNLOAD_TIMEOUT_MS),
            ));
        }
        let expected = match args.get("expected") {
            None => None,
            Some(v) => {
                let obj = v
                    .as_object()
                    .ok_or_else(|| CapError::new("EINVAL", "expected 必须是对象"))?;
                let size = match obj.get("size") {
                    Some(s) => Some(
                        s.as_u64()
                            .ok_or_else(|| CapError::new("EINVAL", "expected.size 非法"))?,
                    ),
                    None => None,
                };
                let sha256 = match obj.get("sha256").and_then(|s| s.as_str()) {
                    Some(s) => Some(normalize_sha256(s)?),
                    None => None,
                };
                let mime = obj
                    .get("mime")
                    .and_then(|s| s.as_str())
                    .map(|s| s.to_string());
                Some(Expected { size, sha256, mime })
            }
        };

        // 目标 grant 现查：必须是本 App 的、rw 的。
        let grant = self
            .core
            .db
            .get_dir_grant(&dir)
            .map_err(eio)?
            .ok_or_else(|| CapError::new("EPERM", "未授权目录"))?;
        if grant.app_id != app_id {
            return Err(CapError::new("EPERM", "目录授权不属于该应用"));
        }
        if grant.mode != "rw" {
            return Err(CapError::new("EROFS", "目标目录是只读授权"));
        }
        if self
            .downloads
            .values()
            .any(|h| h.app_id == app_id && h.grant_id == dir && h.rel == rel)
        {
            return Err(CapError::new("EBUSY", "同一目标已有进行中的下载"));
        }
        if self
            .downloads
            .values()
            .filter(|h| h.app_id == app_id)
            .count()
            >= 2
        {
            return Err(CapError::new("EBUSY", "每个应用最多 2 个并发下载"));
        }
        if self.downloads.len() >= 8 {
            return Err(CapError::new("EBUSY", "全局最多 8 个并发下载"));
        }

        let resume = args
            .get("resume")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        let threads = args
            .get("threads")
            .and_then(|v| v.as_u64())
            .unwrap_or(4)
            .clamp(1, 8) as usize;

        let policy = self.net_policy(app_id)?;
        let parsed = policy.check(&url, false)?;
        let (url_host, url_path) = if let Some(id) = media_audit {
            ("music.localhost".to_string(), format!("/m/{id}"))
        } else {
            match svc_audit {
                Some(p) => (service::HOST.to_string(), truncate_chars(&p, 120)),
                None => (
                    parsed.host_str().unwrap_or("").to_string(),
                    truncate_chars(parsed.path(), 120),
                ),
            }
        };

        // 续传候选：同一 App、同一 grant、同一目标，且 .part 还在。
        let download_id = util::new_token();
        let mut resume_from = 0u64;
        let mut expected_total = None;
        let mut tmp_rel = String::new();
        if resume {
            if let Some(old) = self
                .core
                .db
                .find_resumable_download(app_id, &dir, &rel)
                .map_err(eio)?
            {
                if old.url_host == url_host && old.url_path == url_path {
                    if let Some(old_tmp) = old.tmp_rel.as_deref() {
                        let args = json!({ "dir": dir, "rel": old_tmp });
                        if let Ok(t) = capability::resolve(
                            std::slice::from_ref(&grant),
                            &self.core.data_root.root,
                            &args,
                        ) {
                            if let Ok(meta) = t.dir.metadata(old_tmp)
                                && meta.is_file()
                                && meta.len() > 0
                            {
                                resume_from = meta.len();
                                expected_total = old.total_size.map(|v| v as u64);
                                tmp_rel = old_tmp.to_string();
                            }
                        }
                    }
                }
            }
        }
        if tmp_rel.is_empty() {
            tmp_rel = format!("{rel}.part-{}", &download_id[..16.min(download_id.len())]);
        }
        let now = util::now_ms();

        let row = DownloadRecord {
            download_id: download_id.clone(),
            app_id: app_id.to_string(),
            grant_id: dir.clone(),
            rel_path: rel.clone(),
            tmp_rel: Some(tmp_rel.clone()),
            url_host: url_host.clone(),
            url_path: url_path.clone(),
            status: "running".into(),
            kind: None,
            mime: None,
            size: None,
            sha256: None,
            error: None,
            resume_from: resume_from as i64,
            total_size: expected_total.map(|v| v as i64),
            etag: None,
            last_modified: None,
            created_at: now,
            finished_at: None,
        };
        self.core.db.insert_download(&row).map_err(eio)?;
        self.core.audit.record(
            "dl.start",
            Some(app_id),
            json!({
                "download_id": truncate_chars(&download_id, 8),
                "host": url_host,
                "path": url_path,
                "grant_id": dir,
                "rel": truncate_chars(&rel, 120),
                "declared_size": max_bytes,
                "resume_from": resume_from,
                "threads": if resume_from > 0 { 1 } else { threads },
            }),
        );

        let stop = Arc::new(AtomicU8::new(0));
        self.download_started
            .insert(download_id.clone(), Instant::now());
        self.downloads.insert(
            download_id.clone(),
            DownloadHandle {
                app_id: app_id.to_string(),
                grant_id: dir.clone(),
                rel: rel.clone(),
                stop: stop.clone(),
            },
        );
        let approved_types = self
            .core
            .db
            .list_net_types(app_id)
            .unwrap_or_default()
            .into_iter()
            .map(|t| t.kind)
            .collect::<Vec<_>>();
        let spec = DownloadSpec {
            grant,
            data_root: self.core.data_root.root.clone(),
            rel,
            url,
            headers,
            expected,
            overwrite,
            max_bytes,
            timeout: Duration::from_millis(timeout_ms),
            resume_from,
            expected_total,
            threads: if resume_from > 0 { 1 } else { threads },
            approved_types,
            tmp_rel,
        };
        let proxy = self.proxy.clone();
        let app = app_id.to_string();
        let key = window_key.to_string();
        let call = call_id.to_string();
        let dlid = download_id.clone();
        std::thread::spawn(move || {
            let mut on_progress = {
                let proxy = proxy.clone();
                let app = app.clone();
                let key = key.clone();
                let dlid = dlid.clone();
                move |received: u64, total: u64| {
                    let _ = proxy.send_event(UserEvent::DownloadProgress {
                        app_id: app.clone(),
                        window_key: key.clone(),
                        download_id: dlid.clone(),
                        received,
                        total,
                    });
                }
            };
            let result = net::run_download(&spec, &policy, &stop, &mut on_progress);
            let _ = proxy.send_event(UserEvent::DownloadDone {
                app_id: app,
                window_key: key,
                call_id: call,
                download_id: dlid,
                result: Box::new(result),
            });
        });

        // 告诉页面 download_id（promise 要等下载结束才回包）。
        self.emit_download_event(
            app_id,
            window_key,
            &download_id,
            "start",
            resume_from,
            expected_total.unwrap_or(0),
            None,
        );
        Ok(None)
    }

    fn net_download_cancel(&mut self, app_id: &str, args: &Value) -> Result<Value, CapError> {
        let id = str_arg(args, "download_id")?;
        if let Some(h) = self.downloads.get(&id) {
            if h.app_id != app_id {
                return Ok(json!({ "ok": true, "cancelled": false }));
            }
            h.stop.store(1, Ordering::Relaxed);
            return Ok(json!({ "ok": true, "cancelled": true }));
        }
        Ok(json!({ "ok": true, "cancelled": false }))
    }

    /// 暂停下载：保留 `.part`，App 之后可用 `net.download { resume: true }` 续传。
    fn net_download_pause(&mut self, app_id: &str, args: &Value) -> Result<Value, CapError> {
        let id = str_arg(args, "download_id")?;
        if let Some(h) = self.downloads.get(&id) {
            if h.app_id != app_id {
                return Ok(json!({ "ok": true, "paused": false }));
            }
            h.stop.store(2, Ordering::Relaxed);
            return Ok(json!({ "ok": true, "paused": true }));
        }
        Ok(json!({ "ok": true, "paused": false }))
    }

    /// 单条下载的进度快照（供 App 轮询 / 恢复界面）。
    fn net_download_status(&self, app_id: &str, args: &Value) -> Result<Value, CapError> {
        let eio = |e: anyhow::Error| CapError::new("EIO", e.to_string());
        let id = str_arg(args, "download_id")?;
        let row = self
            .core
            .db
            .get_download(&id)
            .map_err(eio)?
            .ok_or_else(|| CapError::new("ENOENT", "下载不存在"))?;
        if row.app_id != app_id {
            return Err(CapError::new("EPERM", "下载不属于该应用"));
        }
        let running = self.downloads.contains_key(&id);
        let state = if running {
            "running".to_string()
        } else {
            row.status.clone()
        };
        let received = if running {
            self.progress_bytes.get(&id).copied().unwrap_or(0)
        } else {
            row.size.unwrap_or_else(|| row.resume_from.max(0)).max(0) as u64
        };
        let total = self
            .progress_total
            .get(&id)
            .copied()
            .or(row.total_size.map(|v| v as u64))
            .unwrap_or(0);
        let speed_bps = self.progress_speed.get(&id).copied().unwrap_or(0);
        Ok(json!({
            "download_id": id,
            "state": state,
            "received": received,
            "total": total,
            "speed_bps": speed_bps,
            "resumable": matches!(state.as_str(), "paused" | "interrupted") && row.tmp_rel.is_some(),
            "rel": row.rel_path,
            "host": row.url_host,
            "kind": row.kind,
            "mime": row.mime,
            "error": row.error,
            "resume_from": row.resume_from,
            "created_at": row.created_at,
        }))
    }

    /// 当前 App 的下载列表（运行中 + 可续传的暂停/中断记录）。
    fn net_download_list(&self, app_id: &str) -> Result<Value, CapError> {
        let eio = |e: anyhow::Error| CapError::new("EIO", e.to_string());
        let mut out: Vec<Value> = Vec::new();
        let mut active: HashSet<String> = HashSet::new();
        for (id, h) in &self.downloads {
            if h.app_id != app_id {
                continue;
            }
            active.insert(id.clone());
            let total = self.progress_total.get(id).copied().unwrap_or(0);
            out.push(json!({
                "download_id": id,
                "state": "running",
                "rel": h.rel,
                "received": self.progress_bytes.get(id).copied().unwrap_or(0),
                "total": total,
                "speed_bps": self.progress_speed.get(id).copied().unwrap_or(0),
                "resumable": false,
            }));
        }
        for d in self.core.db.list_downloads(app_id, 20).map_err(eio)? {
            if active.contains(&d.download_id) {
                continue;
            }
            if !matches!(d.status.as_str(), "paused" | "interrupted") {
                continue;
            }
            out.push(json!({
                "download_id": d.download_id,
                "state": d.status,
                "rel": d.rel_path,
                "received": d.resume_from.max(0) as u64,
                "total": d.total_size.unwrap_or(0).max(0) as u64,
                "speed_bps": 0,
                "resumable": d.tmp_rel.is_some(),
            }));
        }
        Ok(json!({ "downloads": out }))
    }

    /// 申请下载一个额外类型：`archive` / `other` / `*`（`*` = 任意非可执行文件）。
    fn net_type_request(
        &mut self,
        app_id: &str,
        window_key: &str,
        args: &Value,
        call_id: &str,
    ) -> Result<Option<Value>, CapError> {
        let eio = |e: anyhow::Error| CapError::new("EIO", e.to_string());
        if !self
            .core
            .db
            .has_grant(app_id, "net.download")
            .map_err(eio)?
        {
            return Err(CapError::new("EPERM", "需要先获得 net.download 权限"));
        }
        let kind = str_arg(args, "type")?.to_ascii_lowercase();
        if !matches!(kind.as_str(), "archive" | "other" | "*") {
            return Err(CapError::new(
                "EINVAL",
                "type 只能是 archive / other / *（音频/视频/图片/PDF/文本默认可用）",
            ));
        }
        let kinds = self.core.db.list_net_types(app_id).map_err(eio)?;
        if kinds.iter().any(|t| t.kind == kind || t.kind == "*") {
            return Ok(Some(
                json!({ "approved": true, "kind": kind, "reused": true }),
            ));
        }
        if self.pending_types.contains_key(app_id) {
            return Err(CapError::new("EBUSY", "已有待确认的类型申请"));
        }
        let app_name = self
            .core
            .db
            .get_app(app_id)
            .map_err(eio)?
            .map(|a| a.name)
            .unwrap_or_else(|| app_id.to_string());
        let proxy = self.proxy.clone();
        let app = app_id.to_string();
        let key = window_key.to_string();
        let call = call_id.to_string();
        let th_kind = kind.clone();
        std::thread::spawn(move || {
            let what = match th_kind.as_str() {
                "*" => "任意非可执行文件（压缩包、文档、其它二进制）".to_string(),
                "archive" => "压缩包（zip / rar / 7z / tar / gz…）".to_string(),
                _ => "其它非可执行文件（未知二进制 / 文档 / 数据库等）".to_string(),
            };
            let desc = format!(
                "应用「{app_name}」申请下载：\n\n    {what}\n\n\
                 可执行文件、脚本、HTML/SVG 等活动内容始终被拒绝，即使批准了该类型。\n\
                 批准后可在 XShell 面板中随时撤销。"
            );
            let approved = matches!(
                rfd::MessageDialog::new()
                    .set_title("XShell 下载类型确认")
                    .set_description(desc)
                    .set_buttons(rfd::MessageButtons::YesNo)
                    .set_level(rfd::MessageLevel::Warning)
                    .show(),
                rfd::MessageDialogResult::Yes
            );
            let _ = proxy.send_event(UserEvent::TypeApproved {
                app_id: app,
                window_key: key,
                call_id: call,
                kind: th_kind,
                approved,
            });
        });
        self.pending_types.insert(
            app_id.to_string(),
            PendingTypeReq {
                app_id: app_id.to_string(),
                window_key: window_key.to_string(),
                call_id: call_id.to_string(),
                kind,
            },
        );
        Ok(None)
    }

    fn on_type_approved(
        &mut self,
        app_id: &str,
        window_key: &str,
        call_id: &str,
        kind: &str,
        approved: bool,
    ) {
        let eio = |e: anyhow::Error| CapError::new("EIO", e.to_string());
        let Some(p) = self.pending_types.remove(app_id) else {
            return;
        };
        if p.call_id != call_id
            || p.window_key != window_key
            || p.app_id != app_id
            || p.kind != kind
        {
            self.pending_types.insert(app_id.to_string(), p);
            return;
        }
        let result: Result<Value, CapError> = if approved {
            match self.core.db.upsert_net_type(app_id, kind) {
                Ok(()) => {
                    self.core.audit.record(
                        "net.type.approve",
                        Some(app_id),
                        json!({ "kind": kind }),
                    );
                    Ok(json!({ "approved": true, "kind": kind }))
                }
                Err(e) => Err(eio(e)),
            }
        } else {
            self.core
                .audit
                .record("net.type.deny", Some(app_id), json!({ "kind": kind }));
            Ok(json!({ "approved": false, "kind": kind }))
        };
        self.resolve_window(app_id, window_key, call_id, &result);
    }

    fn net_host_request(
        &mut self,
        app_id: &str,
        window_key: &str,
        args: &Value,
        call_id: &str,
    ) -> Result<Option<Value>, CapError> {
        let eio = |e: anyhow::Error| CapError::new("EIO", e.to_string());
        let granted = self.core.db.list_grants(app_id).map_err(eio)?;
        if !granted
            .iter()
            .any(|p| p == "net.fetch" || p == "net.download")
        {
            return Err(CapError::new(
                "EPERM",
                "需要先获得 net.fetch 或 net.download 权限",
            ));
        }
        let raw_host = str_arg(args, "host")?;
        let host = net::normalize_net_host(&raw_host).map_err(|e| CapError::new("EINVAL", e))?;
        let scheme = args
            .get("scheme")
            .and_then(|v| v.as_str())
            .unwrap_or("https")
            .to_ascii_lowercase();
        if scheme != "https" && scheme != "http" {
            return Err(CapError::new("EINVAL", "scheme 只能是 https / http"));
        }
        let port = match args.get("port").and_then(|v| v.as_u64()) {
            Some(p) if (1..=65535).contains(&p) => p as u16,
            Some(_) => return Err(CapError::new("EINVAL", "port 非法")),
            None => {
                if scheme == "https" {
                    443
                } else {
                    80
                }
            }
        };
        let count = self.core.db.count_net_hosts(app_id).map_err(eio)?;
        // 已批准 → 直接返回，不弹框。
        let exists = self
            .core
            .db
            .list_net_hosts(app_id)
            .map_err(eio)?
            .iter()
            .any(|h| h.host == host && h.port == port && h.scheme == scheme);
        if exists {
            return Ok(Some(json!({
                "approved": true,
                "host": host,
                "port": port,
                "scheme": scheme,
                "reused": true,
            })));
        }
        // 用户刚拒绝过同一主机：5 分钟内不再弹框（避免骚扰）。
        if let Some(at) = self
            .host_denied
            .get(&host_key(app_id, &host, port, &scheme))
            && at.elapsed() < Duration::from_secs(300)
        {
            return Err(CapError::new("EPERM", "该主机刚被拒绝，请 5 分钟后再试")
                .with_data(json!({ "reason": "denied", "host": host })));
        }
        if count >= net::MAX_APPROVED_HOSTS {
            return Err(CapError::new(
                "ETOOLARGE",
                format!("每个应用最多批准 {} 个主机", net::MAX_APPROVED_HOSTS),
            ));
        }
        if self.pending_hosts.contains_key(app_id) {
            return Err(CapError::new("EBUSY", "已有待确认的主机请求"));
        }
        let app_name = self
            .core
            .db
            .get_app(app_id)
            .map_err(eio)?
            .map(|a| a.name)
            .unwrap_or_else(|| app_id.to_string());
        let proxy = self.proxy.clone();
        let app = app_id.to_string();
        let key = window_key.to_string();
        let call = call_id.to_string();
        let th_host = host.clone();
        let th_scheme = scheme.clone();
        std::thread::spawn(move || {
            let mut desc = format!(
                "应用「{app_name}」请求访问网络主机：\n\n    {th_scheme}://{th_host}:{port}\n\n"
            );
            if th_scheme == "http" {
                desc.push_str("⚠ 该连接为明文传输（http），内容可能被链路上的第三方看到。\n\n");
            }
            if th_host.parse::<std::net::IpAddr>().is_ok() {
                desc.push_str("⚠ 这是一个 IP 直连地址（不是域名）。\n\n");
            }
            desc.push_str("仅当你信任该地址时才允许。批准后可在 XShell 面板中随时撤销。");
            let approved = matches!(
                rfd::MessageDialog::new()
                    .set_title("XShell 网络访问确认")
                    .set_description(desc)
                    .set_buttons(rfd::MessageButtons::YesNo)
                    .set_level(rfd::MessageLevel::Warning)
                    .show(),
                rfd::MessageDialogResult::Yes
            );
            let _ = proxy.send_event(UserEvent::HostApproved {
                app_id: app,
                window_key: key,
                call_id: call,
                host: th_host,
                port,
                scheme: th_scheme,
                approved,
            });
        });
        self.pending_hosts.insert(
            app_id.to_string(),
            PendingHostReq {
                app_id: app_id.to_string(),
                window_key: window_key.to_string(),
                call_id: call_id.to_string(),
                host,
                port,
                scheme,
            },
        );
        Ok(None)
    }

    fn on_net_fetched(
        &mut self,
        app_id: &str,
        window_key: &str,
        call_id: &str,
        host: &str,
        path: &str,
        result: Result<Value, CapError>,
    ) {
        let detail = match &result {
            Ok(v) => json!({
                "host": host,
                "path": path,
                "status": v.get("status"),
                "bytes": v.get("body").and_then(|b| b.as_str()).map(|s| s.len()).unwrap_or(0),
            }),
            Err(e) => json!({ "host": host, "path": path, "code": e.code }),
        };
        self.core.audit.record("net.fetch", Some(app_id), detail);
        self.resolve_window(app_id, window_key, call_id, &result);
    }

    #[allow(clippy::too_many_arguments)]
    fn on_credential_fetched(
        &mut self,
        app_id: &str,
        window_key: &str,
        call_id: &str,
        credential_id: &str,
        host: &str,
        path: &str,
        result: Result<Value, CapError>,
    ) {
        let detail = match &result {
            Ok(v) => json!({
                "credential": credential_id,
                "host": host,
                "path": path,
                "status": v.get("status"),
                "bytes": v.get("bytes"),
            }),
            Err(e) => json!({
                "credential": credential_id,
                "host": host,
                "path": path,
                "code": e.code,
            }),
        };
        self.core
            .audit
            .record("credential.request", Some(app_id), detail);
        self.resolve_window(app_id, window_key, call_id, &result);
    }

    #[allow(clippy::too_many_arguments)]
    fn emit_download_event(
        &self,
        app_id: &str,
        window_key: &str,
        download_id: &str,
        phase: &str,
        received: u64,
        total: u64,
        error: Option<&CapError>,
    ) {
        let mut data = json!({
            "id": download_id,
            "phase": phase,
            "received": received,
            "total": total,
            "speed_bps": self.progress_speed.get(download_id).copied().unwrap_or(0),
        });
        if let Some(e) = error {
            data["error"] = json!({ "code": e.code, "message": e.msg, "data": e.data });
        }
        let meta = json!({ "from": window_key, "ts": util::now_ms() });
        let js = bridge::event_js("download", &data, &meta);
        if let Some(wv) = self.window_webview(app_id, window_key) {
            let _ = wv.evaluate_script(&js);
        }
    }

    fn on_download_progress(
        &mut self,
        app_id: &str,
        window_key: &str,
        download_id: &str,
        received: u64,
        total: u64,
    ) {
        self.progress_bytes
            .insert(download_id.to_string(), received);
        let prev_total = self.progress_total.insert(download_id.to_string(), total);
        if let Some(start) = self.download_started.get(download_id) {
            let ms = start.elapsed().as_millis().max(1) as u64;
            self.progress_speed
                .insert(download_id.to_string(), received.saturating_mul(1000) / ms);
        }
        // 总大小第一次拿到时回填到记录（续传校验 + 面板展示）。
        if total > 0 && prev_total != Some(total) {
            if let Ok(Some(mut r)) = self.core.db.get_download(download_id) {
                if r.total_size != Some(total as i64) {
                    r.total_size = Some(total as i64);
                    let _ = self.core.db.update_download(&r);
                }
            }
        }
        let now = Instant::now();
        if let Some(last) = self.progress_seen.get(download_id) {
            if now.duration_since(*last) < Duration::from_millis(200) {
                return;
            }
        }
        self.progress_seen.insert(download_id.to_string(), now);
        self.emit_download_event(
            app_id,
            window_key,
            download_id,
            "progress",
            received,
            total,
            None,
        );
    }

    fn on_download_done(
        &mut self,
        app_id: &str,
        window_key: &str,
        call_id: &str,
        download_id: &str,
        result: Result<net::DownloadOutcome, CapError>,
    ) {
        self.downloads.remove(download_id);
        self.progress_seen.remove(download_id);
        self.progress_speed.remove(download_id);
        self.progress_total.remove(download_id);
        self.download_started.remove(download_id);
        let received = self.progress_bytes.remove(download_id).unwrap_or(0);
        let row = self.core.db.get_download(download_id).ok().flatten();
        let grant_id = row.as_ref().map(|r| r.grant_id.clone());
        let (host, path, rel) = row
            .as_ref()
            .map(|r| (r.url_host.clone(), r.url_path.clone(), r.rel_path.clone()))
            .unwrap_or_default();
        let now = util::now_ms();

        match &result {
            Ok(out) => {
                if let Some(mut r) = row {
                    r.rel_path = out.rel.clone();
                    r.tmp_rel = None;
                    r.status = "done".into();
                    r.kind = Some(out.kind.to_string());
                    r.mime = Some(out.mime.to_string());
                    r.size = Some(out.size as i64);
                    r.sha256 = Some(out.sha256.clone());
                    r.total_size = Some(out.total_size as i64);
                    r.etag = out.etag.clone();
                    r.last_modified = out.last_modified.clone();
                    r.finished_at = Some(now);
                    let _ = self.core.db.update_download(&r);
                }
                self.core.audit.record(
                    "dl.done",
                    Some(app_id),
                    json!({
                        "download_id": truncate_chars(download_id, 8),
                        "host": host,
                        "path": path,
                        "rel": truncate_chars(&out.rel, 120),
                        "size": out.size,
                        "kind": out.kind,
                        "mime": out.mime,
                        "sha256": truncate_chars(&out.sha256, 16),
                        "mime_mismatch": out.mime_mismatch,
                        "resumed": out.resumed,
                        "threads": out.threads,
                        "elapsed_ms": out.elapsed_ms,
                    }),
                );
                let payload = json!({
                    "download_id": download_id,
                    "dir": grant_id,
                    "rel": out.rel,
                    "size": out.size,
                    "total_size": out.total_size,
                    "mime": out.mime,
                    "kind": out.kind,
                    "sha256": out.sha256,
                    "etag": out.etag,
                    "last_modified": out.last_modified,
                    "resumed": out.resumed,
                    "threads": out.threads,
                    "elapsed_ms": out.elapsed_ms,
                });
                self.resolve_window(app_id, window_key, call_id, &Ok(payload));
                self.emit_download_event(
                    app_id,
                    window_key,
                    download_id,
                    "done",
                    received,
                    out.total_size,
                    None,
                );
            }
            Err(err) => {
                let paused = err
                    .data
                    .as_ref()
                    .and_then(|d| d.get("paused"))
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false);
                let resume_from = err
                    .data
                    .as_ref()
                    .and_then(|d| d.get("resume_from"))
                    .and_then(|v| v.as_u64())
                    .unwrap_or(received);
                let cancelled = err.code == "ECANCELED" && !paused;
                if let Some(mut r) = row {
                    r.status = if paused {
                        "paused".to_string()
                    } else if cancelled {
                        "cancelled".to_string()
                    } else {
                        "failed".to_string()
                    };
                    r.error = Some(format!("{}: {}", err.code, err.msg));
                    r.finished_at = Some(now);
                    if paused {
                        // 保留 .part，记录续传起点；App 之后用 resume:true 继续。
                        r.resume_from = resume_from as i64;
                    } else {
                        r.tmp_rel = None;
                    }
                    let _ = self.core.db.update_download(&r);
                }
                if paused {
                    self.core.audit.record(
                        "dl.pause",
                        Some(app_id),
                        json!({
                            "download_id": truncate_chars(download_id, 8),
                            "resume_from": resume_from,
                        }),
                    );
                } else if cancelled {
                    self.core.audit.record(
                        "dl.cancel",
                        Some(app_id),
                        json!({
                            "download_id": truncate_chars(download_id, 8),
                            "reason": "app",
                            "bytes": received,
                        }),
                    );
                } else {
                    self.core.audit.record(
                        "dl.deny",
                        Some(app_id),
                        json!({
                            "download_id": truncate_chars(download_id, 8),
                            "host": host,
                            "path": path,
                            "rel": truncate_chars(&rel, 120),
                            "code": err.code,
                            "reason": err.data.as_ref().and_then(|d| d.get("reason")).cloned(),
                        }),
                    );
                }
                self.emit_download_event(
                    app_id,
                    window_key,
                    download_id,
                    if paused {
                        "pause"
                    } else if cancelled {
                        "cancel"
                    } else {
                        "error"
                    },
                    resume_from,
                    0,
                    Some(err),
                );
                self.resolve_window(app_id, window_key, call_id, &Err(err.clone()));
            }
        }
        self.push_panel("window.xshellPanel && window.xshellPanel.onDownloads && window.xshellPanel.onDownloads();");
    }

    #[allow(clippy::too_many_arguments)]
    fn on_host_approved(
        &mut self,
        app_id: &str,
        window_key: &str,
        call_id: &str,
        host: &str,
        port: u16,
        scheme: &str,
        approved: bool,
    ) {
        let eio = |e: anyhow::Error| CapError::new("EIO", e.to_string());
        let Some(p) = self.pending_hosts.remove(app_id) else {
            return;
        };
        if p.call_id != call_id
            || p.window_key != window_key
            || p.app_id != app_id
            || p.host != host
            || p.port != port
            || p.scheme != scheme
        {
            self.pending_hosts.insert(app_id.to_string(), p);
            return;
        }
        let result: Result<Value, CapError> = if approved {
            let h = crate::model::NetHost {
                app_id: app_id.to_string(),
                host: host.to_string(),
                port,
                scheme: scheme.to_string(),
                approved_at: util::now_ms(),
            };
            match self.core.db.upsert_net_host(&h) {
                Ok(()) => {
                    self.core.audit.record(
                        "net.host.approve",
                        Some(app_id),
                        json!({ "host": host, "port": port, "scheme": scheme }),
                    );
                    Ok(json!({ "approved": true, "host": host, "port": port, "scheme": scheme }))
                }
                Err(e) => Err(eio(e)),
            }
        } else {
            self.core.audit.record(
                "net.host.deny",
                Some(app_id),
                json!({ "host": host, "port": port, "scheme": scheme }),
            );
            self.host_denied
                .insert(host_key(app_id, host, port, scheme), Instant::now());
            Ok(json!({ "approved": false }))
        };
        self.resolve_window(app_id, window_key, call_id, &result);
    }

    fn on_page_download_denied(&mut self, app_id: &str, url: &str) {
        let (host, path) = match url::Url::parse(url) {
            Ok(u) => (
                u.host_str().unwrap_or(u.scheme()).to_string(),
                truncate_chars(u.path(), 40),
            ),
            Err(_) => (String::new(), truncate_chars(url, 40)),
        };
        self.core.audit.record(
            "page.download.denied",
            Some(app_id),
            json!({ "host": host, "path": path }),
        );
    }

    fn cancel_app_downloads(&mut self, app_id: &str) {
        for h in self.downloads.values() {
            if h.app_id == app_id {
                h.stop.store(1, Ordering::Relaxed);
            }
        }
    }

    fn downloads_view(&self, app_id: &str) -> Value {
        let mut out = Vec::new();
        for d in self.core.db.list_downloads(app_id, 50).unwrap_or_default() {
            out.push(json!({
                "download_id": d.download_id,
                "rel_path": d.rel_path,
                "host": d.url_host,
                "path": d.url_path,
                "status": d.status,
                "kind": d.kind,
                "mime": d.mime,
                "size": d.size,
                "total": d.total_size,
                "received": self
                    .progress_bytes
                    .get(&d.download_id)
                    .copied()
                    .or(d.size.map(|v| v as u64))
                    .unwrap_or(d.resume_from.max(0) as u64),
                "resume_from": d.resume_from,
                "resumable": matches!(d.status.as_str(), "paused" | "interrupted")
                    && d.tmp_rel.is_some(),
                "sha8": d.sha256.as_deref().map(|s| truncate_chars(s, 8)),
                "created_at": d.created_at,
                "error": d.error,
            }));
        }
        Value::Array(out)
    }

    fn download_path(&self, d: &DownloadRecord) -> Option<PathBuf> {
        let grant = self.core.db.get_dir_grant(&d.grant_id).ok()??;
        if grant.is_external() {
            grant
                .host_root
                .as_ref()
                .map(|p| PathBuf::from(p).join(&d.rel_path))
        } else {
            Some(
                self.core
                    .data_root
                    .root
                    .join(&grant.rel_path)
                    .join(&d.rel_path),
            )
        }
    }

    fn app_cache_dir(&self, app_id: &str) -> PathBuf {
        self.core.data_root.app_data_dir(app_id).join("cache")
    }

    fn cache_usage(&self, app_id: &str) -> u64 {
        fn walk(dir: &std::path::Path, depth: usize) -> u64 {
            if depth > 12 {
                return 0;
            }
            let Ok(rd) = std::fs::read_dir(dir) else {
                return 0;
            };
            let mut total = 0;
            for e in rd.flatten() {
                let p = e.path();
                match e.file_type() {
                    Ok(t) if t.is_dir() => total += walk(&p, depth + 1),
                    Ok(t) if t.is_file() => total += e.metadata().map(|m| m.len()).unwrap_or(0),
                    _ => {}
                }
            }
            total
        }
        walk(&self.app_cache_dir(app_id), 0)
    }

    // ---------- R5：事件通道 ----------

    fn ev_publish(
        &mut self,
        app_id: &str,
        from_key: &str,
        args: &Value,
    ) -> Result<Value, CapError> {
        let topic = args
            .get("topic")
            .and_then(|v| v.as_str())
            .ok_or_else(|| CapError::new("EINVAL", "缺少 topic"))?;
        if topic.is_empty() || topic.len() > 64 {
            return Err(CapError::new("EINVAL", "topic 长度须在 1-64 之间"));
        }
        if !topic
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
        {
            return Err(CapError::new("EINVAL", "topic 仅允许字母、数字、. _ -"));
        }
        let data = args.get("data").cloned().unwrap_or(Value::Null);
        let payload = serde_json::to_string(&data)
            .map_err(|e| CapError::new("EIO", format!("序列化失败: {e}")))?;
        if payload.len() > MAX_EVENT_BYTES {
            return Err(CapError::new("ETOOLARGE", "事件 payload 超过 64KB"));
        }
        // 节流：同 app + topic 在窗口内合并为最后一次（超出不报错）。
        let key = format!("{app_id}|{topic}");
        let now = Instant::now();
        if let Some(last) = self.event_seen.get(&key) {
            if now.duration_since(*last) < Duration::from_millis(EVENT_THROTTLE_MS as u64) {
                return Ok(json!({ "delivered": 0, "coalesced": true }));
            }
        }
        self.event_seen.insert(key, now);

        let target = args.get("target").and_then(|v| v.as_str()).unwrap_or("all");
        let meta = json!({ "from": from_key, "ts": util::now_ms() });
        let js = bridge::event_js(topic, &data, &meta);

        let mut delivered = 0;
        if let Some(a) = self.apps.get(app_id) {
            let want = match target {
                "main" => true,
                "others" => from_key != "main",
                _ => true,
            };
            if want {
                let _ = a.webview.evaluate_script(&js);
                delivered += 1;
            }
        }
        if target != "main" {
            for o in self.overlays.values().filter(|o| o.app_id == app_id) {
                let key = format!("overlay:{}", o.name);
                if target == "others" && key == from_key {
                    continue;
                }
                let _ = o.webview.evaluate_script(&js);
                delivered += 1;
            }
        }
        Ok(json!({ "delivered": delivered }))
    }

    // ---------- R4：浮层窗口 ----------

    fn win_create(
        &mut self,
        app_id: &str,
        window_key: &str,
        args: &Value,
        elwt: &EventLoopWindowTarget<UserEvent>,
    ) -> Result<Value, CapError> {
        // 浮层不能创建浮层（防递归）。
        if window_key != "main" {
            return Err(CapError::new("EPERM", "只有主窗口可以创建浮层"));
        }
        let name = args
            .get("name")
            .and_then(|v| v.as_str())
            .ok_or_else(|| CapError::new("EINVAL", "缺少 name"))?;
        overlay::validate_name(name).map_err(|m| CapError::new("EINVAL", m))?;
        let path = args
            .get("path")
            .and_then(|v| v.as_str())
            .ok_or_else(|| CapError::new("EINVAL", "缺少 path"))?;
        let count = self
            .overlays
            .values()
            .filter(|o| o.app_id == app_id)
            .count();
        if count >= MAX_OVERLAYS_PER_APP {
            return Err(CapError::new(
                "EPERM",
                format!("浮层窗口最多 {MAX_OVERLAYS_PER_APP} 个"),
            ));
        }
        if self
            .overlays
            .values()
            .any(|o| o.app_id == app_id && o.name == name)
        {
            return Err(CapError::new("EINVAL", format!("浮层已存在: {name}")));
        }
        let rec = self
            .core
            .db
            .get_app(app_id)
            .map_err(|e| CapError::new("EIO", e.to_string()))?
            .ok_or_else(|| CapError::new("ENOENT", "应用不存在"))?;
        let url =
            overlay::overlay_url(&rec.start_url, path).map_err(|m| CapError::new("EINVAL", m))?;

        let mut opts = match self
            .core
            .db
            .get_overlay_pref(app_id, name)
            .map_err(|e| CapError::new("EIO", e.to_string()))?
        {
            Some(p) => overlay::OverlayOpts::from_pref(&p),
            None => overlay::OverlayOpts::default(),
        };
        if let Some(o) = args.get("opts") {
            apply_overlay_opts(&mut opts, o);
        }

        let token = util::new_token();
        let window_key = format!("overlay:{name}");
        let app_config = app_config_for_bootstrap(&self.core, app_id);
        let bootstrap =
            bridge::app_bootstrap_js(&token, opts.frameless, &window_key, app_config.as_ref());
        let ipc_proxy = self.proxy.clone();
        let ipc_app = app_id.to_string();
        let ipc_key = window_key.clone();
        let nav_proxy = self.proxy.clone();
        let nav_app = app_id.to_string();
        let nav_origin = rec.origin.clone();
        let dl_proxy = self.proxy.clone();
        let dl_app = app_id.to_string();

        let Some(a) = self.apps.get_mut(app_id) else {
            return Err(CapError::new("ENOENT", "主窗口未打开"));
        };
        let AppWindow { ctx, webview, .. } = a;
        let (window, webview2) = overlay::build(
            elwt,
            ctx,
            Some(webview),
            &url,
            &bootstrap,
            &opts,
            move |body, url| {
                let _ = ipc_proxy.send_event(UserEvent::AppIpc {
                    app_id: ipc_app.clone(),
                    window_key: ipc_key.clone(),
                    url,
                    body,
                });
            },
            move |u| {
                if is_navigation_allowed(&u, &nav_origin) {
                    true
                } else {
                    let _ = nav_proxy.send_event(UserEvent::NavBlocked {
                        app_id: nav_app.clone(),
                        url: u,
                    });
                    false
                }
            },
            move |url, _path| {
                let _ = dl_proxy.send_event(UserEvent::PageDownloadDenied {
                    app_id: dl_app.clone(),
                    url,
                });
                false
            },
        )
        .map_err(|e| CapError::new("EIO", e))?;
        let wid = window.id();
        // 只记住位置 / 尺寸 / 置顶 / 显隐；`click_through` 是运行期危险态，永不落库
        // （否则下次 `win.create` 会按偏好直接建出一个点不动的浮层，见 overlay::from_pref）。
        let prefs = OverlayPref {
            app_id: app_id.to_string(),
            name: name.to_string(),
            x: opts.x,
            y: opts.y,
            width: opts.width,
            height: opts.height,
            topmost: opts.topmost,
            click_through: false,
            visible: true,
        };
        let _ = self.core.db.save_overlay_pref(&prefs);
        self.sessions.insert(
            token.clone(),
            Session {
                app_id: app_id.to_string(),
                origin: rec.origin.clone(),
                window_id: wid,
                window_key: window_key.clone(),
            },
        );
        self.overlays.insert(
            wid,
            OverlayWindow {
                app_id: app_id.to_string(),
                name: name.to_string(),
                webview: webview2,
                window,
                token,
                click_through: opts.click_through,
                topmost: opts.topmost,
                visible: true,
                skip_taskbar: opts.skip_taskbar,
            },
        );
        self.core.audit.record(
            "win.create",
            Some(app_id),
            json!({ "name": name, "url": url, "click_through": opts.click_through }),
        );
        Ok(json!({ "window_id": window_key, "name": name, "visible": true }))
    }

    fn find_overlay(&self, app_id: &str, name: &str) -> Option<&OverlayWindow> {
        self.overlays
            .values()
            .find(|o| o.app_id == app_id && o.name == name)
    }

    fn win_set(&mut self, app_id: &str, args: &Value) -> Result<Value, CapError> {
        let window_id = args
            .get("window_id")
            .and_then(|v| v.as_str())
            .ok_or_else(|| CapError::new("EINVAL", "缺少 window_id"))?;
        let name = window_id
            .strip_prefix("overlay:")
            .ok_or_else(|| CapError::new("EINVAL", "window_id 不是浮层"))?;
        let opts = args
            .get("opts")
            .ok_or_else(|| CapError::new("EINVAL", "缺少 opts"))?;
        let target_wid = {
            let o = self
                .find_overlay(app_id, name)
                .ok_or_else(|| CapError::new("ENOENT", "浮层不存在"))?;
            o.window.id()
        };
        let mut pref = self
            .core
            .db
            .get_overlay_pref(app_id, name)
            .map_err(|e| CapError::new("EIO", e.to_string()))?
            .unwrap_or_else(|| OverlayPref::new(app_id, name));

        let mut changed = false;
        if let Some(o) = self.overlays.get_mut(&target_wid) {
            if let Some(v) = opts.get("click_through").and_then(|v| v.as_bool()) {
                overlay::set_click_through(&o.window, v, o.skip_taskbar)
                    .map_err(|m| CapError::new("EIO", m))?;
                o.click_through = v;
                // 穿透不落库：它是运行期危险态，重开浮层必须回到可点击。
                changed = true;
            }
            if let Some(v) = opts.get("topmost").and_then(|v| v.as_bool()) {
                overlay::set_topmost(&o.window, v, o.skip_taskbar);
                o.topmost = v;
                pref.topmost = v;
                changed = true;
            }
            if let Some(v) = opts.get("visible").and_then(|v| v.as_bool()) {
                overlay::set_visible(&o.window, v, o.skip_taskbar);
                o.visible = v;
                pref.visible = v;
                changed = true;
            }
            if let Some(v) = opts.get("focusable").and_then(|v| v.as_bool()) {
                overlay::set_focusable(&o.window, v, o.skip_taskbar);
            }
            if opts.get("focus").and_then(|v| v.as_bool()).unwrap_or(false) {
                // 浮层建窗时 with_focused(false)，需要显式抬到前台（迷你播放器窗口）
                overlay::set_visible(&o.window, true, o.skip_taskbar);
                o.window.set_focus();
            }
            if let Some(x) = opts.get("x").and_then(|v| v.as_i64()) {
                if let Some(y) = opts.get("y").and_then(|v| v.as_i64()) {
                    o.window
                        .set_outer_position(PhysicalPosition::new(x as i32, y as i32));
                    pref.x = Some(x as i32);
                    pref.y = Some(y as i32);
                    changed = true;
                }
            }
            // 运行期改尺寸：迷你播放器「展开/收起列表」时整窗变宽，而不是把列表挤进小窗。
            // `anchor` 让壳自己保持某条边不动（页面拿不到窗口边框宽度，算坐标会一点点漂移）：
            //   "east" = 右边缘不动、窗口往左长；不传则左上角不动（tao 默认）。
            if let Some(w) = opts.get("width").and_then(|v| v.as_i64()) {
                if let Some(h) = opts.get("height").and_then(|v| v.as_i64()) {
                    let w = w.clamp(MIN_OVERLAY_W, MAX_OVERLAY_SIDE) as u32;
                    let h = h.clamp(MIN_OVERLAY_H, MAX_OVERLAY_SIDE) as u32;
                    let anchor = opts.get("anchor").and_then(|v| v.as_str());
                    let before = if anchor == Some("east") {
                        Some(overlay::bounds(&o.window))
                    } else {
                        None
                    };
                    overlay::set_size(&o.window, w, h);
                    if let Some((x, y, old_w, _)) = before {
                        if let (Some(x), Some(y)) = (x, y) {
                            let phys_w = (w as f64 * o.window.scale_factor()).round() as i32;
                            let nx = x + old_w as i32 - phys_w;
                            o.window.set_outer_position(PhysicalPosition::new(nx, y));
                            pref.x = Some(nx);
                            pref.y = Some(y);
                        }
                    }
                    pref.width = w;
                    pref.height = h;
                    changed = true;
                }
            }
        }
        let _ = self.core.db.save_overlay_pref(&pref);
        if changed {
            self.core.audit.record(
                "win.set",
                Some(app_id),
                json!({ "name": name, "opts": opts }),
            );
        }
        Ok(json!({ "ok": true }))
    }

    fn win_close(&mut self, app_id: &str, args: &Value) -> Result<Value, CapError> {
        let window_id = args
            .get("window_id")
            .and_then(|v| v.as_str())
            .ok_or_else(|| CapError::new("EINVAL", "缺少 window_id"))?;
        let name = window_id
            .strip_prefix("overlay:")
            .ok_or_else(|| CapError::new("EINVAL", "只能关闭浮层窗口"))?;
        let wid = self
            .find_overlay(app_id, name)
            .ok_or_else(|| CapError::new("ENOENT", "浮层不存在"))?
            .window
            .id();
        self.close_overlay(wid, "app-close");
        Ok(json!({ "ok": true }))
    }

    fn win_list(&self, app_id: &str) -> Value {
        let mut out = Vec::new();
        if let Some(a) = self.apps.get(app_id) {
            out.push(json!({
                "window_id": "main",
                "name": "main",
                "visible": a.window.is_visible(),
                "click_through": false,
                "topmost": false,
            }));
        }
        for o in self.overlays.values().filter(|o| o.app_id == app_id) {
            out.push(json!({
                "window_id": format!("overlay:{}", o.name),
                "name": o.name,
                "visible": o.visible,
                "click_through": o.click_through,
                "topmost": o.topmost,
            }));
        }
        Value::Array(out)
    }

    // ---------- R10：全局快捷键 ----------

    fn hotkey_bind(&mut self, app_id: &str, args: &Value) -> Result<Value, CapError> {
        let accelerator = args
            .get("accelerator")
            .and_then(|v| v.as_str())
            .ok_or_else(|| CapError::new("EINVAL", "缺少 accelerator"))?;
        let action = args
            .get("action")
            .and_then(|v| v.as_str())
            .ok_or_else(|| CapError::new("EINVAL", "缺少 action"))?;
        if action.is_empty() || action.len() > 32 {
            return Err(CapError::new("EINVAL", "action 长度须在 1-32 之间"));
        }
        let title = args
            .get("title")
            .and_then(|v| v.as_str())
            .map(|s| s.to_string());
        // 先解析：非法/保留组合直接 EINVAL，不写库。
        let acc = crate::hotkey::parse_accelerator(accelerator).map_err(map_hotkey_err)?;
        let canonical = acc.canonical();

        // 幂等：同 accelerator + 同 action → 返回既有绑定。
        let bindings = self
            .core
            .db
            .list_hotkeys(app_id)
            .map_err(|e| CapError::new("EIO", e.to_string()))?;
        if let Some(existing) = bindings.into_iter().find(|b| b.accelerator == canonical) {
            if existing.action == action {
                return Ok(json!({
                    "binding_id": existing.binding_id,
                    "accelerator": existing.accelerator,
                    "registered": self.hotkeys.is_registered(&existing.binding_id),
                }));
            }
            return Err(CapError::new(
                "ECONFLICT",
                format!("{canonical} 已绑定到动作 {}", existing.action),
            ));
        }
        if canonical == crate::hotkey::SHELL_SAFETY_ACCELERATOR {
            return Err(CapError::new(
                "EINVAL",
                "Ctrl+Alt+L 是壳保留的穿透逃生快捷键",
            ));
        }
        let count = self
            .core
            .db
            .count_hotkeys(app_id)
            .map_err(|e| CapError::new("EIO", e.to_string()))?;
        if count >= MAX_HOTKEYS_PER_APP {
            return Err(CapError::new(
                "ETOOLARGE",
                format!("每个应用最多 {MAX_HOTKEYS_PER_APP} 个全局快捷键"),
            ));
        }

        // 跨应用冲突：别的 App 已占同一组合 → 直接 ECONFLICT（比让 RegisterHotKey 失败更可读）。
        if let Some(other) = self
            .core
            .db
            .list_all_hotkeys()
            .map_err(|e| CapError::new("EIO", e.to_string()))?
            .into_iter()
            .find(|b| b.accelerator == canonical && b.app_id != app_id)
        {
            let name = self
                .core
                .db
                .get_app(&other.app_id)
                .ok()
                .flatten()
                .map(|a| a.name)
                .unwrap_or_else(|| other.app_id.clone());
            return Err(CapError::new(
                "ECONFLICT",
                format!("{canonical} 已被应用「{name}」占用"),
            ));
        }
        if self
            .hotkeys
            .duplicate_accelerator(app_id, &canonical, None)
            .is_some()
        {
            return Err(CapError::new(
                "ECONFLICT",
                format!("{canonical} 已在运行中的本应用里注册"),
            ));
        }

        let binding = HotkeyBinding::new(app_id, &canonical, action, title);
        // 有窗口才立即注册；没窗口（理论上不会）先落库，开窗时补注册。
        let registered = if self.apps.contains_key(app_id) {
            match self.hotkeys.register(&binding) {
                Ok(()) => true,
                Err(e) => return Err(map_hotkey_err(e)),
            }
        } else {
            false
        };
        self.core
            .db
            .insert_hotkey(&binding)
            .map_err(|e| CapError::new("EIO", e.to_string()))?;
        self.core.audit.record(
            "hotkey.bind",
            Some(app_id),
            json!({ "accelerator": canonical, "action": action }),
        );
        Ok(json!({
            "binding_id": binding.binding_id,
            "accelerator": binding.accelerator,
            "registered": registered,
        }))
    }

    fn hotkey_list(&self, app_id: &str) -> Result<Value, CapError> {
        let bindings = self
            .core
            .db
            .list_hotkeys(app_id)
            .map_err(|e| CapError::new("EIO", e.to_string()))?;
        let list: Vec<Value> = bindings
            .iter()
            .map(|b| {
                json!({
                    "binding_id": b.binding_id,
                    "accelerator": b.accelerator,
                    "action": b.action,
                    "title": b.title,
                    "enabled": b.enabled,
                    "registered": self.hotkeys.is_registered(&b.binding_id),
                })
            })
            .collect();
        Ok(json!({ "bindings": list }))
    }

    fn hotkey_unbind(&mut self, app_id: &str, args: &Value) -> Result<Value, CapError> {
        let binding_id = args
            .get("binding_id")
            .and_then(|v| v.as_str())
            .ok_or_else(|| CapError::new("EINVAL", "缺少 binding_id"))?;
        let owner = self
            .core
            .db
            .get_hotkey(binding_id)
            .map_err(|e| CapError::new("EIO", e.to_string()))?;
        match owner {
            Some(b) if b.app_id == app_id => {
                self.hotkeys.unregister_binding(binding_id);
                self.core
                    .db
                    .delete_hotkey(binding_id)
                    .map_err(|e| CapError::new("EIO", e.to_string()))?;
                self.core.audit.record(
                    "hotkey.unbind",
                    Some(app_id),
                    json!({ "binding_id": binding_id }),
                );
                Ok(json!({ "ok": true }))
            }
            Some(_) => Err(CapError::new("EPERM", "绑定不属于该应用")),
            None => Err(CapError::new("ENOENT", "绑定不存在")),
        }
    }

    /// App 打开时按库里的绑定（重新）注册；失败只记审计，不阻断开窗。
    fn register_app_hotkeys(&mut self, app_id: &str) {
        let bindings = match self.core.db.list_hotkeys(app_id) {
            Ok(v) => v,
            Err(_) => return,
        };
        for b in bindings.into_iter().filter(|b| b.enabled) {
            if let Err(e) = self.hotkeys.register(&b) {
                self.core.audit.record(
                    "hotkey.deny",
                    Some(app_id),
                    json!({
                        "binding_id": b.binding_id,
                        "accelerator": b.accelerator,
                        "reason": if e.conflict { "conflict" } else { "invalid" },
                        "msg": e.msg,
                    }),
                );
            }
        }
    }

    fn on_hotkey(&mut self, id: i32) {
        // 壳自留：切换所有浮层的点击穿透（逃生舱）。
        if id == crate::hotkey::SHELL_SAFETY_ID {
            let mut toggled: Vec<(String, String, bool)> = Vec::new();
            for o in self.overlays.values_mut() {
                let next = !o.click_through;
                if overlay::set_click_through(&o.window, next, o.skip_taskbar).is_ok() {
                    o.click_through = next;
                    toggled.push((o.app_id.clone(), o.name.clone(), next));
                }
            }
            // 逃生操作要留痕：否则「到底按没按过 / 生效没生效」只能靠猜。
            for (app_id, name, next) in toggled {
                self.core.audit.record(
                    "win.set",
                    Some(&app_id),
                    json!({ "name": name, "click_through": next, "by": "hotkey" }),
                );
            }
            self.push_panel("window.xshellPanel && window.xshellPanel.refresh();");
            return;
        }
        let Some(active) = self.hotkeys.fire(id) else {
            return;
        };
        let meta = json!({ "from": "shell", "ts": util::now_ms() });
        let data = json!({
            "action": active.action,
            "accelerator": active.accelerator,
        });
        let js = bridge::event_js("hotkey", &data, &meta);
        if let Some(a) = self.apps.get(&active.app_id) {
            let _ = a.webview.evaluate_script(&js);
        }
        for o in self.overlays.values().filter(|o| o.app_id == active.app_id) {
            let _ = o.webview.evaluate_script(&js);
        }
        self.core.audit.record(
            "hotkey.fire",
            Some(&active.app_id),
            json!({ "accelerator": active.accelerator, "action": active.action }),
        );
    }

    // ---------- 浮层生命周期 ----------

    fn close_overlay(&mut self, window_id: WindowId, reason: &str) {
        let Some(o) = self.overlays.remove(&window_id) else {
            return;
        };
        let (x, y, w, h) = overlay::bounds(&o.window);
        if let Ok(Some(mut p)) = self.core.db.get_overlay_pref(&o.app_id, &o.name) {
            p.x = x;
            p.y = y;
            p.width = w;
            p.height = h;
            // 顺手把历史上落过库的 `click_through` 洗掉：老库里若有 1，下次建窗会天生锁定。
            p.click_through = false;
            p.topmost = o.topmost;
            let _ = self.core.db.save_overlay_pref(&p);
        }
        self.sessions.remove(&o.token);
        self.core.audit.record(
            "win.close",
            Some(&o.app_id),
            json!({ "name": o.name, "reason": reason }),
        );
        drop(o);
        self.push_panel("window.xshellPanel && window.xshellPanel.refresh();");
    }

    fn close_app_overlays(&mut self, app_id: &str, reason: &str) {
        let ids: Vec<WindowId> = self
            .overlays
            .iter()
            .filter(|(_, o)| o.app_id == app_id)
            .map(|(id, _)| *id)
            .collect();
        for id in ids {
            self.close_overlay(id, reason);
        }
    }

    /// 托盘「收回浮层穿透」：把**所有**浮层一次切回可点击。
    ///
    /// 与 `Ctrl+Alt+L` 的区别是**只收不放**：托盘入口不该有「再点一下就锁回去」的二义性，
    /// 它是用户不记得快捷键、面板又不好找时的兜底（契约 §6.5 / 快捷键设计 §6）。
    fn retract_overlay_click_through(&mut self) {
        let mut changed: Vec<(String, String)> = Vec::new();
        for o in self.overlays.values_mut() {
            if !o.click_through {
                continue;
            }
            if overlay::set_click_through(&o.window, false, o.skip_taskbar).is_ok() {
                o.click_through = false;
                changed.push((o.app_id.clone(), o.name.clone()));
            }
        }
        for (app_id, name) in changed {
            self.core.audit.record(
                "win.set",
                Some(&app_id),
                json!({ "name": name, "click_through": false, "by": "tray" }),
            );
        }
        self.push_panel("window.xshellPanel && window.xshellPanel.refresh();");
    }

    fn persist_overlay(&mut self, window_id: WindowId) {
        let Some(o) = self.overlays.get(&window_id) else {
            return;
        };
        let (x, y, w, h) = overlay::bounds(&o.window);
        if let Ok(Some(mut p)) = self.core.db.get_overlay_pref(&o.app_id, &o.name) {
            p.x = x;
            p.y = y;
            p.width = w;
            p.height = h;
            let _ = self.core.db.save_overlay_pref(&p);
        }
    }

    // -------------------- 导航劫持守卫（§8.3） --------------------

    fn on_nav_blocked(&mut self, app_id: &str, url: &str) {
        self.core
            .audit
            .record("nav.blocked", Some(app_id), json!({ "url": url }));
        // 只提示一次，避免页面反复跳转造成刷屏 / 焦点抢占。
        let already = self.apps.get(app_id).map(|w| w.nav_alerted).unwrap_or(true);
        if already {
            return;
        }
        if let Some(w) = self.apps.get_mut(app_id) {
            w.nav_alerted = true;
        }
        self.push_alert(&format!(
            "已拦截「{app_id}」跳转到非注册来源，请在应用内完成导航。"
        ));
    }

    // -------------------- 窗口生命周期 --------------------

    fn hotkeys_view(&self, app_id: &str) -> Value {
        let bindings = self.core.db.list_hotkeys(app_id).unwrap_or_default();
        Value::Array(
            bindings
                .iter()
                .map(|b| {
                    json!({
                        "binding_id": b.binding_id,
                        "accelerator": b.accelerator,
                        "action": b.action,
                        "title": b.title,
                        "enabled": b.enabled,
                        "registered": self.hotkeys.is_registered(&b.binding_id),
                    })
                })
                .collect(),
        )
    }

    /// 撤销某个权限后的连带处理（关浮层 / 注销热键）。
    fn apply_perm_side_effects(&mut self, app_id: &str, perm: &str, granted: bool) {
        if granted {
            return;
        }
        match perm {
            "win.overlay" => self.close_app_overlays(app_id, "perm-revoked"),
            "hotkey.global" => self.hotkeys.unregister_app(app_id),
            "net.fetch" | "net.download" => self.cancel_app_downloads(app_id),
            // 目录授权被撤 → 写向该目录的下载一并取消（保守：取消该 App 全部下载）。
            "fs.dir.request" | "fs.dir.external" => self.cancel_app_downloads(app_id),
            _ => {}
        }
    }

    fn running_set(&self) -> HashSet<String> {
        self.apps.keys().cloned().collect()
    }

    fn sync_running_perms(&mut self, app_id: &str) {
        let Some(w) = self.apps.get(app_id) else {
            return;
        };
        if let Ok(g) = self.core.granted(app_id) {
            if let Ok(mut p) = w.perms.write() {
                *p = g;
            }
        }
        // 权限/目录变化后，目标 grant 已失效的下载立刻取消（实时生效）。
        let mut stale = Vec::new();
        for (id, h) in &self.downloads {
            if h.app_id != app_id {
                continue;
            }
            let alive = matches!(
                self.core.db.get_dir_grant(&h.grant_id),
                Ok(Some(g)) if g.app_id == app_id
            );
            if !alive {
                stale.push(id.clone());
            }
        }
        for id in stale {
            if let Some(h) = self.downloads.get(&id) {
                h.stop.store(1, Ordering::Relaxed);
            }
        }
    }

    fn open_app(
        &mut self,
        app_id: &str,
        elwt: &EventLoopWindowTarget<UserEvent>,
    ) -> anyhow::Result<()> {
        // 已运行 → 唤起到前台
        if let Some(a) = self.apps.get(app_id) {
            // 有可见浮层（默认启动=迷你播放器时主窗是最小化的）→ 先把浮层拉到前台；
            // 否则恢复最小化的主窗，不能只是 set_visible（最小化窗口看不见也唤不起来）。
            let overlay = self
                .overlays
                .values()
                .filter(|o| o.app_id == app_id && o.visible)
                .max_by_key(|o| u8::from(o.name == "mini"));
            if let Some(o) = overlay {
                overlay::set_visible(&o.window, true, o.skip_taskbar);
                o.window.set_focus();
                return Ok(());
            }
            a.window.set_visible(true);
            a.window.set_minimized(false);
            a.window.set_focus();
            let _ = a.webview.focus();
            return Ok(());
        }

        let rec = self
            .core
            .db
            .get_app(app_id)?
            .ok_or_else(|| anyhow::anyhow!("应用不存在"))?;
        let granted = self.core.granted(app_id)?;
        let pref = self.core.get_pref(app_id)?;

        // 声明式窗口能力（§6.2）：置顶 / 无边框随权限走。
        let topmost = pref.topmost || granted.contains("window.topmost");
        let frameless = pref.frameless || granted.contains("window.frameless");

        let mut wb = WindowBuilder::new()
            .with_title(&rec.name)
            .with_inner_size(LogicalSize::new(pref.width as f64, pref.height as f64))
            .with_min_inner_size(LogicalSize::new(320.0, 240.0));
        if frameless {
            wb = wb.with_decorations(false);
        }
        if topmost {
            wb = wb.with_always_on_top(true);
        }
        if let (Some(x), Some(y)) = (pref.x, pref.y) {
            wb = wb.with_position(PhysicalPosition::new(x, y));
        }
        // 窗口图标：优先用安装时缓存的 manifest 图标（PNG），失败则沿用 exe 图标。
        if let Some(icon) = load_window_icon(rec.icon_path.as_deref()) {
            wb = wb.with_window_icon(Some(icon));
        }
        let window = wb.build(elwt)?;
        let window_id = window.id();

        // 每次打开重签 session_token（§7.2）
        let token = util::new_token();
        std::fs::create_dir_all(self.core.data_root.app_webview_dir(app_id))?;
        let mut ctx = WebContext::new(Some(self.core.data_root.app_webview_dir(app_id)));
        let app_config = app_config_for_bootstrap(&self.core, app_id);
        let bootstrap = bridge::app_bootstrap_js(&token, frameless, "main", app_config.as_ref());

        // 权限处理器读取的授权集合：与运行态共享，撤销 / 授权即时生效。
        let perms = Arc::new(RwLock::new(granted.clone()));
        let perms_for_handler = perms.clone();

        // 导航守卫：只允许停留在注册 origin 内（§8.3 / §11）。
        let nav_origin = rec.origin.clone();
        let nav_proxy = self.proxy.clone();
        let nav_app = app_id.to_string();

        let ipc_proxy = self.proxy.clone();
        let ipc_app = app_id.to_string();
        // R3：媒体协议只挂在 App 窗口上（面板不需要，少一个攻击面）。
        // handler 在 webview 线程，读盘必须投到工作线程。
        let media_ctx = MediaCtx {
            app_id: app_id.to_string(),
            origin: rec.origin.clone(),
            db_path: self.core.data_root.db_path(),
            data_root: self.core.data_root.root.clone(),
        };
        let webview = WebViewBuilder::new_with_web_context(&mut ctx)
            .with_url(&rec.start_url)
            .with_initialization_script(bootstrap)
            .with_clipboard(true)
            // R3：媒体 URL 是 https://music.localhost/...（默认改写是 http，会被混合内容拦）。
            .with_https_scheme(true)
            .with_asynchronous_custom_protocol(
                media::PROTOCOL.to_string(),
                move |_id, req, responder| {
                    let ctx = media_ctx.clone();
                    let root = ctx.data_root.clone();
                    std::thread::spawn(move || {
                        let response = media::serve(&ctx, &req, &root);
                        responder.respond(response);
                    });
                },
            )
            .with_navigation_handler(move |url| {
                if is_navigation_allowed(&url, &nav_origin) {
                    true
                } else {
                    let _ = nav_proxy.send_event(UserEvent::NavBlocked {
                        app_id: nav_app.clone(),
                        url,
                    });
                    false
                }
            })
            .with_permission_handler(move |kind| permission_decision(kind, &perms_for_handler))
            .with_download_started_handler({
                let dl_proxy = self.proxy.clone();
                let dl_app = app_id.to_string();
                move |url, _path| {
                    let _ = dl_proxy.send_event(UserEvent::PageDownloadDenied {
                        app_id: dl_app.clone(),
                        url,
                    });
                    // 页面自发下载一律拒绝：只留 net.download 这一条可审计的路。
                    false
                }
            })
            .with_ipc_handler(move |req| {
                let _ = ipc_proxy.send_event(UserEvent::AppIpc {
                    app_id: ipc_app.clone(),
                    window_key: "main".into(),
                    url: req.uri().to_string(),
                    body: req.body().clone(),
                });
            })
            .build(&window)?;

        // bridge 0.5：把 https://svc.localhost/<id>/… 接到该 App 的扩展实例上（页面可直连）。
        #[cfg(windows)]
        if let Err(err) = svcproxy_webview::attach(
            &webview,
            app_id.to_string(),
            rec.origin.clone(),
            self.svc.clone(),
        ) {
            self.core.audit.record(
                "svc.proxy",
                Some(app_id),
                json!({ "ok": false, "error": err }),
            );
        }

        // bridge 0.5：已批准且声明 start_on_open 的服务随窗口打开拉起。
        self.autostart_services(app_id);

        let size = window.inner_size();
        let pos = window
            .outer_position()
            .unwrap_or(PhysicalPosition::new(0, 0));

        self.sessions.insert(
            token.clone(),
            Session {
                app_id: app_id.to_string(),
                origin: rec.origin.clone(),
                window_id,
                window_key: "main".into(),
            },
        );
        self.apps.insert(
            app_id.to_string(),
            AppWindow {
                webview,
                window,
                ctx,
                token,
                size,
                pos,
                perms,
                nav_alerted: false,
                maximized: false,
            },
        );
        self.core
            .audit
            .record("app.open", Some(app_id), json!({ "origin": rec.origin }));
        // R10：App 有窗口时才注册全局快捷键（关窗即注销，不占用户按键）。
        self.register_app_hotkeys(app_id);
        self.push_panel("window.xshellPanel && window.xshellPanel.refresh();");
        Ok(())
    }

    /// 关闭 App 窗口：吊销会话 + 保存窗口偏好。窗口与 WebView 随之析构。
    fn close_app(&mut self, app_id: &str) {
        if let Some(a) = self.apps.remove(app_id) {
            // R4/R10/R3：主窗口关闭 = 该 App 的浮层、热键、媒体句柄一起收掉。
            self.close_app_overlays(app_id, "main-closed");
            self.hotkeys.unregister_app(app_id);
            self.cancel_app_downloads(app_id);
            // v0.4：应用关了，它自带的扩展也一起收掉（壳不留下孤儿进程）。
            self.svc.stop_app(app_id);
            self.net_rate.remove(app_id);
            self.pending_hosts.remove(app_id);
            let prefix = format!("{app_id}|");
            self.host_denied.retain(|k, _| !k.starts_with(&prefix));
            let _ = self.core.db.delete_media_for_app(app_id);
            let _ = self.core.db.delete_remote_media_for_app(app_id);
            let mut pref = self
                .core
                .get_pref(app_id)
                .unwrap_or_else(|_| WindowPref::default_for(app_id));
            // 宽高按逻辑像素保存（可漫游，§5.4），坐标为物理像素（本机绑定）。
            let logical = a.size.to_logical::<f64>(a.window.scale_factor());
            pref.width = logical.width.round().max(1.0) as u32;
            pref.height = logical.height.round().max(1.0) as u32;
            pref.x = Some(a.pos.x);
            pref.y = Some(a.pos.y);
            let _ = self.core.save_pref(&pref);

            self.sessions.remove(&a.token);
            self.core.audit.record("app.close", Some(app_id), json!({}));
            drop(a); // 先 WebView 后 Window
            self.push_panel("window.xshellPanel && window.xshellPanel.refresh();");
        }
    }

    /// 卸载（§4.3）：吊销会话 → 关窗 → 删注册表/权限/图标 →（按需）清 WebView2 分区 →（按需）删数据目录。
    ///
    /// 默认 `purge_config = purge_data = false`：配置（WebView2 分区里的 localStorage/IndexedDB）与
    /// 应用数据（`apps/<app_id>/data`）都留着，重装同一个应用后直接接着用。
    fn uninstall(
        &mut self,
        app_id: &str,
        purge_config: bool,
        purge_data: bool,
    ) -> anyhow::Result<()> {
        // 1. 关窗（同时吊销会话，释放 WebView2 对分区目录的占用）
        self.close_app(app_id);

        // 2. 删注册表 + 权限 + 目录授权 + 图标（数据目录按 purge_data 处理）
        self.core.uninstall(app_id, purge_data)?;

        // 3. 清 WebView2 存储分区（每 App 独立 UserDataFolder，整目录删除即彻底清空）
        if purge_config {
            let webview_dir = self.core.data_root.app_webview_dir(app_id);
            for _ in 0..5 {
                match std::fs::remove_dir_all(&webview_dir) {
                    Ok(()) => break,
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => break,
                    Err(_) => std::thread::sleep(std::time::Duration::from_millis(120)),
                }
            }
        }
        Ok(())
    }
}

// -------------------- 辅助函数 --------------------

/// 解码缓存的 manifest 图标（PNG）为窗口图标。
///
/// 只处理 PNG（manifest 里 192/512 都是 PNG）；SVG/WebP/ICO 直接返回 None，回退 exe 图标。
fn load_window_icon(path: Option<&str>) -> Option<tao::window::Icon> {
    let path = path?;
    let bytes = std::fs::read(path).ok()?;
    let decoder = png::Decoder::new(std::io::Cursor::new(bytes));
    let mut reader = decoder.read_info().ok()?;
    let mut buf = vec![0u8; reader.output_buffer_size()?];
    let info = reader.next_frame(&mut buf).ok()?;
    let data = &buf[..info.buffer_size()];
    let rgba = match info.color_type {
        png::ColorType::Rgba => data.to_vec(),
        png::ColorType::Rgb => data
            .chunks_exact(3)
            .flat_map(|p| [p[0], p[1], p[2], 255])
            .collect(),
        _ => return None,
    };
    tao::window::Icon::from_rgba(rgba, info.width, info.height).ok()
}

/// `win.chrome start_resize` 的 8 方向参数。
fn resize_direction(args: &Value) -> Result<ResizeDirection, CapError> {
    let raw = args
        .get("direction")
        .and_then(|v| v.as_str())
        .unwrap_or("south_east");
    Ok(match raw {
        "east" => ResizeDirection::East,
        "west" => ResizeDirection::West,
        "north" => ResizeDirection::North,
        "south" => ResizeDirection::South,
        "north_east" => ResizeDirection::NorthEast,
        "north_west" => ResizeDirection::NorthWest,
        "south_east" => ResizeDirection::SouthEast,
        "south_west" => ResizeDirection::SouthWest,
        other => {
            return Err(CapError::new("EINVAL", format!("未知方向: {other}")));
        }
    })
}

/// 把窗口位置夹进**整个虚拟桌面**（所有显示器的并集）。
///
/// 只夹到「当前显示器」会把跨屏相邻的窗口硬拉回来——迷你播放器贴着两块屏的分界线时，
/// 往右展开（露出播放列表）就会被推回去，看起来像整页往左跳。
fn clamp_into_monitor(window: &Window, x: i32, y: i32, w_phys: i32, h_phys: i32) -> (i32, i32) {
    let mut left = i32::MAX;
    let mut top = i32::MAX;
    let mut right = i32::MIN;
    let mut bottom = i32::MIN;
    for mon in window.available_monitors() {
        let pos = mon.position();
        let size = mon.size();
        left = left.min(pos.x);
        top = top.min(pos.y);
        right = right.max(pos.x + size.width as i32);
        bottom = bottom.max(pos.y + size.height as i32);
    }
    if left == i32::MAX || right == i32::MIN {
        return (x, y);
    }
    let max_x = (right - w_phys).max(left);
    let max_y = (bottom - h_phys).max(top);
    (x.clamp(left, max_x), y.clamp(top, max_y))
}

/// 需要壳运行态（窗口 / 媒体句柄 / 热键）的能力；其余一律走 `core::app_call`。
fn is_shell_cap(cap: &str) -> bool {
    matches!(
        cap,
        "fs.dir.pick"
            | "media.open"
            | "media.openUrl"
            | "media.close"
            | "win.chrome"
            | "win.create"
            | "win.set"
            | "win.close"
            | "win.list"
            | "ev.publish"
            | "hotkey.bind"
            | "hotkey.list"
            | "hotkey.unbind"
            | "net.fetch"
            | "net.download"
            | "net.download.cancel"
            | "net.download.pause"
            | "net.download.status"
            | "net.download.list"
            | "net.hosts.request"
            | "net.types.request"
            | "svc.install"
            | "svc.start"
            | "svc.stop"
            | "svc.status"
            | "svc.forget"
            | "svc.list"
            | "pkg.list"
            | "pkg.read"
            | "pkg.install"
            | "pkg.catalog"
            | "storage.info"
            | "storage.list"
            | "storage.read"
            | "storage.write"
            | "storage.remove"
            | "credential.save"
            | "credential.list"
            | "credential.patch"
            | "credential.delete"
            | "credential.request"
            | "credential.encrypt"
            | "credential.decrypt"
    )
}

enum StorageOp {
    List { prefix: String },
    Read { key: String },
    Write { key: String, data: String },
    Remove { key: String },
}

fn storage_key_arg(args: &Value) -> Result<String, CapError> {
    let key = args
        .get("key")
        .and_then(|v| v.as_str())
        .ok_or_else(|| CapError::new("EINVAL", "缺少 key"))?;
    if !cos::valid_key(key) {
        return Err(CapError::new("EINVAL", "对象 key 不合法"));
    }
    Ok(key.to_string())
}

fn normalize_storage_prefix(prefix: &str) -> Result<String, CapError> {
    if prefix.len() > 512
        || prefix.starts_with('/')
        || prefix.contains('\\')
        || prefix.chars().any(|c| c.is_control())
    {
        return Err(CapError::new("EINVAL", "prefix 不合法"));
    }
    let segs: Vec<&str> = prefix.split('/').collect();
    for (i, seg) in segs.iter().enumerate() {
        if seg.is_empty() && i + 1 == segs.len() {
            continue;
        }
        if seg.is_empty() || *seg == "." || *seg == ".." {
            return Err(CapError::new("EINVAL", "prefix 不合法"));
        }
    }
    Ok(prefix.to_string())
}

fn run_storage_op(
    op: &StorageOp,
    profile: &secrets::Profile,
    bucket: &str,
    region: &str,
    app_prefix: &str,
) -> Result<Value, CapError> {
    let (access_key, secret_key) = profile
        .read_values()
        .map_err(|e| CapError::new("EIO", format!("读取凭据档案失败：{e}")))?;
    let creds = cos::Creds {
        access_key,
        secret_key,
    };
    let client = cos::Client::new();
    let eio = |e: String| CapError::new("EIO", e);
    match op {
        StorageOp::List { prefix } => {
            let full = format!("{app_prefix}{prefix}");
            let objs = client
                .list_objects(&creds, bucket, region, &full)
                .map_err(eio)?;
            let items: Vec<Value> = objs
                .into_iter()
                .map(|o| {
                    let key = o.key.strip_prefix(app_prefix).unwrap_or(&o.key).to_string();
                    json!({ "key": key, "size": o.size, "lastModified": o.last_modified })
                })
                .collect();
            Ok(json!({ "objects": items }))
        }
        StorageOp::Read { key } => {
            let full = format!("{app_prefix}{key}");
            let got = client
                .get_object(&creds, bucket, region, &full)
                .map_err(eio)?;
            let Some(bytes) = got else {
                return Err(CapError::new("ENOENT", "对象不存在"));
            };
            let len = bytes.len();
            let text = String::from_utf8(bytes)
                .map_err(|_| CapError::new("EINVAL", "对象不是 UTF-8 文本"))?;
            Ok(json!({ "key": key, "data": text, "size": len }))
        }
        StorageOp::Write { key, data } => {
            let full = format!("{app_prefix}{key}");
            client
                .put_object(&creds, bucket, region, &full, data.as_bytes())
                .map_err(eio)?;
            Ok(json!({ "ok": true, "key": key, "size": data.len() }))
        }
        StorageOp::Remove { key } => {
            let full = format!("{app_prefix}{key}");
            client
                .delete_object(&creds, bucket, region, &full)
                .map_err(eio)?;
            Ok(json!({ "ok": true, "key": key }))
        }
    }
}

fn map_hotkey_err(e: hotkey::HotkeyError) -> CapError {
    CapError::new(if e.conflict { "ECONFLICT" } else { "EINVAL" }, e.msg)
}

/// 把 `win.create` 的 `opts` 覆盖到默认值上（只认契约列出的字段，未知字段忽略）。
fn apply_overlay_opts(opts: &mut overlay::OverlayOpts, v: &Value) {
    let u32_of = |k: &str| v.get(k).and_then(|x| x.as_u64()).map(|n| n as u32);
    let i32_of = |k: &str| v.get(k).and_then(|x| x.as_i64()).map(|n| n as i32);
    let bool_of = |k: &str| v.get(k).and_then(|x| x.as_bool());
    if let Some(n) = u32_of("width") {
        opts.width = n.clamp(80, 4000);
    }
    if let Some(n) = u32_of("height") {
        opts.height = n.clamp(40, 4000);
    }
    if let Some(n) = i32_of("x") {
        opts.x = Some(n);
    }
    if let Some(n) = i32_of("y") {
        opts.y = Some(n);
    }
    if let Some(b) = bool_of("transparent") {
        opts.transparent = b;
    }
    if let Some(b) = bool_of("topmost") {
        opts.topmost = b;
    }
    if let Some(b) = bool_of("frameless") {
        opts.frameless = b;
    }
    if let Some(b) = bool_of("skip_taskbar") {
        opts.skip_taskbar = b;
    }
    if let Some(b) = bool_of("click_through") {
        opts.click_through = b;
    }
    if let Some(b) = bool_of("focusable") {
        opts.focusable = b;
    }
    if let Some(b) = bool_of("resizable") {
        opts.resizable = b;
    }
}

/// 导航白名单：仅允许注册 origin 与 `about:blank`（初始空白页）。
fn is_navigation_allowed(url: &str, registered_origin: &str) -> bool {
    url == "about:blank" || util::origin_of(url).as_deref() == Some(registered_origin)
}

/// WebView2 权限请求 → 壳授权判定。
///
/// v0 只映射两个已声明的权限（§6.2）：`notify` 与 `clipboard`；其余一律拒绝
/// （相机 / 麦克风 / 定位 / MIDI / 传感器等留待后续 `sys.*`）。
fn permission_decision(
    kind: PermissionKind,
    perms: &RwLock<HashSet<String>>,
) -> PermissionResponse {
    let set = perms.read().unwrap_or_else(|e| e.into_inner());
    let allowed = match kind {
        PermissionKind::Notifications => set.contains("notify"),
        PermissionKind::ClipboardRead => set.contains("clipboard"),
        _ => false,
    };
    if allowed {
        PermissionResponse::Allow
    } else {
        PermissionResponse::Deny
    }
}

fn str_arg(args: &Value, key: &str) -> Result<String, CapError> {
    args.get(key)
        .and_then(|v| v.as_str())
        .map(|s| s.to_string())
        .ok_or_else(|| CapError::new("EINVAL", format!("缺少参数: {key}")))
}

// ---------- v0.4：应用自带扩展的参数校验 ----------

/// 解析 `https://svc.localhost/<id>/<rest>?<query>`。
/// 返回 `(id, "/<rest>?<query>")`；不是该主机或缺少 id 时返回 `None`。
fn parse_svc_url(raw: &str) -> Option<(String, String)> {
    let u = url::Url::parse(raw).ok()?;
    if u.host_str() != Some(service::HOST) {
        return None;
    }
    let id = u.path_segments()?.next()?.to_string();
    if id.is_empty() {
        return None;
    }
    let full = u.path().trim_start_matches('/');
    let tail = full.strip_prefix(id.as_str()).unwrap_or("");
    let q = u.query().map(|q| format!("?{q}")).unwrap_or_default();
    Some((id, format!("{tail}{q}")))
}

/// 插件 id 形状（与 `svc_id` 同形；shared 目录名必须与 `plugin.json` 的 id 一致）。
fn valid_pkg_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 32
        && id
            .chars()
            .next()
            .map(|c| c.is_ascii_lowercase())
            .unwrap_or(false)
        && id
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-' || c == '_')
}

/// 扩展 id：1-32 位小写字母/数字/-/_，且以字母开头（与 XPlayer 插件 id 同形）。
fn svc_id(args: &Value) -> Result<String, CapError> {
    let id = str_arg(args, "id")?;
    let ok = !id.is_empty()
        && id.len() <= 32
        && id
            .chars()
            .next()
            .map(|c| c.is_ascii_lowercase())
            .unwrap_or(false)
        && id
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-' || c == '_');
    if !ok {
        return Err(CapError::new(
            "EINVAL",
            "id 须为 1-32 位小写字母/数字/-/_，且以字母开头",
        ));
    }
    Ok(id)
}

/// 从命令参数提取用户批准的权限清单。
fn approved_perms(args: &Value) -> Vec<String> {
    args.get("approved")
        .and_then(|v| v.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|v| v.as_str().map(|s| s.to_string()))
                .collect()
        })
        .unwrap_or_default()
}

/// 从命令参数提取安装时申请的共享目录清单（§6.5-3）。
fn dir_requests(args: &Value) -> Result<Vec<DirRequestSpec>, CapError> {
    let Some(arr) = args.get("dirs").and_then(|v| v.as_array()) else {
        return Ok(Vec::new());
    };
    if arr.len() > MAX_DIR_REQUESTS {
        return Err(CapError::new(
            "EINVAL",
            format!("一次最多申请 {MAX_DIR_REQUESTS} 个目录"),
        ));
    }
    let mut out = Vec::with_capacity(arr.len());
    for v in arr {
        let slug = v
            .get("slug")
            .and_then(|s| s.as_str())
            .unwrap_or("")
            .trim()
            .to_string();
        if slug.is_empty() {
            return Err(CapError::new("EINVAL", "共享目录名不能为空"));
        }
        let mode = match v.get("mode").and_then(|m| m.as_str()) {
            Some("ro") => "ro",
            _ => "rw",
        };
        out.push(DirRequestSpec {
            slug,
            mode: mode.to_string(),
        });
    }
    Ok(out)
}

/// 拉取 manifest，并顺带下载图标（后台线程内执行，避免阻塞事件循环）。
fn fetch_pending(url: &str) -> Result<PendingInstall, String> {
    let m = manifest::fetch_manifest(url)?;
    let icon = m.icon_url.as_deref().and_then(manifest::fetch_bytes);
    Ok(PendingInstall {
        manifest: m,
        icon,
        mode: PendingMode::Install,
    })
}

/// 安装预览图标的体积上限：超过就走远程 URL，不把几 MB 的 base64 塞进 evaluate_script。
const MAX_PREVIEW_ICON_BYTES: usize = 512 * 1024;

/// 预览用的图标来源：优先用壳已下载的字节（data URL）。
///
/// 返回 `None` 时由 `manifest_payload` 回退到 manifest 里的 `icon_url`。
fn preview_icon_src(icon: &Option<(Vec<u8>, String)>) -> Option<String> {
    let (bytes, ext) = icon.as_ref()?;
    if bytes.is_empty() || bytes.len() > MAX_PREVIEW_ICON_BYTES {
        return None;
    }
    Some(core::icon_bytes_data_url(bytes, ext))
}

/// 组装面板「安装审批」所需的 manifest 视图。
///
/// `icon_src` 优先用壳已经下载好的图标（data URL），`req` 是发起这次拉取的请求号：
/// 面板靠它把回包认领到当前这次拉取上。
fn manifest_payload(
    m: &manifest::FetchedManifest,
    icon_src: Option<&str>,
    req: &str,
    added: &[String],
    removed: &[String],
    added_hosts: &[String],
    removed_hosts: &[String],
) -> String {
    let descs: serde_json::Map<String, Value> = REQUESTABLE_PERMS
        .iter()
        .map(|(p, d)| ((*p).to_string(), Value::String((*d).to_string())))
        .collect();
    let v = json!({
        "name": m.name,
        "origin": m.origin,
        "start_url": m.start_url,
        "manifest_url": m.manifest_url,
        "min_shell_version": m.min_shell_version,
        "declared_perms": m.declared_perms,
        "net_hosts": m.net_hosts,
        "unknown_perms": m.unknown_perms,
        "icon": icon_src.or(m.icon_url.as_deref()),
        "req": req,
        "descs": descs,
        "added_perms": added,
        "removed_perms": removed,
        "added_hosts": added_hosts,
        "removed_hosts": removed_hosts,
    });
    serde_json::to_string(&v).unwrap_or_else(|_| "null".into())
}

fn js_lit(s: &str) -> String {
    serde_json::to_string(s).unwrap_or_else(|_| "\"\"".into())
}

/// 主机拒绝记忆的键（与 App、端口、scheme 绑定）。
fn host_key(app_id: &str, host: &str, port: u16, scheme: &str) -> String {
    format!("{app_id}|{host}|{port}|{scheme}")
}

/// 按字符截断（不切坏 UTF-8），用于审计字段。
fn truncate_chars(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        s.to_string()
    } else {
        s.chars().take(max).collect()
    }
}

/// 校验 `expected.sha256`：允许 `sha256:` 前缀，必须 64 位十六进制。
fn normalize_sha256(s: &str) -> Result<String, CapError> {
    let t = s.trim();
    let t = t.strip_prefix("sha256:").unwrap_or(t).trim();
    if t.len() == 64 && t.chars().all(|c| c.is_ascii_hexdigit()) {
        Ok(t.to_ascii_lowercase())
    } else {
        Err(CapError::new(
            "EINVAL",
            "expected.sha256 必须是 64 位十六进制",
        ))
    }
}

fn theme_to_web(theme: ThemePref) -> WebTheme {
    match theme {
        ThemePref::Auto => WebTheme::Auto,
        ThemePref::Dark => WebTheme::Dark,
        ThemePref::Light => WebTheme::Light,
    }
}

/// 找到 tray-icon 创建的隐藏消息窗口（class = `tray_icon_app`）。
///
/// 原生菜单需要一个 owner：用它可以让点击外部 / Esc / 前台切换按系统行为工作，
/// 又不会误把一个隐藏的面板窗口带到前台。
fn find_tray_window() -> Option<isize> {
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        EnumWindows, GetClassNameW, GetWindowThreadProcessId,
    };
    use windows_sys::core::BOOL;

    static FOUND: AtomicIsize = AtomicIsize::new(0);
    FOUND.store(0, Ordering::SeqCst);

    unsafe extern "system" fn callback(hwnd: *mut std::ffi::c_void, _: isize) -> BOOL {
        let mut pid = 0u32;
        unsafe { GetWindowThreadProcessId(hwnd, &mut pid) };
        if pid != std::process::id() {
            return 1;
        }
        let mut buffer = [0u16; 64];
        let len = unsafe { GetClassNameW(hwnd, buffer.as_mut_ptr(), buffer.len() as i32) };
        if len > 0 && String::from_utf16_lossy(&buffer[..len as usize]) == "tray_icon_app" {
            FOUND.store(hwnd as isize, Ordering::SeqCst);
            return 0;
        }
        1
    }

    unsafe { EnumWindows(Some(callback), 0) };
    let hwnd = FOUND.load(Ordering::SeqCst);
    (hwnd != 0).then_some(hwnd)
}

/// 找到点所在显示器的 DPI 缩放；找不到时退回主显示器。
fn scale_factor_at(elwt: &EventLoopWindowTarget<UserEvent>, x: i32, y: i32) -> f64 {
    elwt.monitor_from_point(x as f64, y as f64)
        .or_else(|| elwt.primary_monitor())
        .map(|m| m.scale_factor())
        .unwrap_or(1.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn token_replacements_are_url_safe_and_byte_exact() {
        assert_eq!(url_replacement("a b&c=d"), "a%20b%26c%3Dd");
        assert_eq!(
            replace_all_bytes(b"xx__T__yy__T__", b"__T__", b"secret"),
            b"xxsecretyysecret".to_vec()
        );
        assert_eq!(
            replace_all_bytes(b"no token", b"__T__", b"x"),
            b"no token".to_vec()
        );
    }

    #[test]
    fn net_caps_route_to_the_shell_not_the_generic_capability_layer() {
        for cap in [
            "net.fetch",
            "net.download",
            "net.download.cancel",
            "net.download.pause",
            "net.download.status",
            "net.download.list",
            "net.hosts.request",
            "net.types.request",
            "svc.install",
            "svc.start",
            "svc.stop",
            "svc.status",
            "svc.forget",
            "svc.list",
            "pkg.list",
            "pkg.read",
            "pkg.install",
            "pkg.catalog",
            "credential.save",
            "credential.list",
            "credential.patch",
            "credential.delete",
            "credential.request",
            "credential.encrypt",
            "credential.decrypt",
            "media.openUrl",
        ] {
            assert!(is_shell_cap(cap), "{cap} 必须走壳运行态分发");
        }
        assert!(!is_shell_cap("fs.read"));
        assert!(!is_shell_cap("sys.info"));
    }

    #[test]
    fn pkg_ids_reject_traversal_and_uppercase() {
        assert!(valid_pkg_id("gomusicdl"));
        assert!(valid_pkg_id("x-1_a"));
        assert!(!valid_pkg_id(""));
        assert!(!valid_pkg_id("../evil"));
        assert!(!valid_pkg_id("a/b"));
        assert!(!valid_pkg_id("UPPER"));
        assert!(!valid_pkg_id("1abc"));
        assert!(!valid_pkg_id(&"a".repeat(33)));
    }

    #[test]
    fn parses_service_logical_urls() {
        assert_eq!(
            parse_svc_url("https://svc.localhost/s1/music/search?q=a%20b"),
            Some(("s1".to_string(), "/music/search?q=a%20b".to_string()))
        );
        assert_eq!(
            parse_svc_url("https://svc.localhost/s1"),
            Some(("s1".to_string(), String::new()))
        );
        assert_eq!(
            parse_svc_url("https://svc.localhost/s1/health"),
            Some(("s1".to_string(), "/health".to_string()))
        );
        // 不是扩展逻辑主机 / 没有 id：都不改写
        assert_eq!(parse_svc_url("https://svc.localhost/"), None);
        assert_eq!(parse_svc_url("https://example.com/s1/x"), None);
    }

    #[test]
    fn navigation_guard_keeps_registered_origin_only() {
        assert!(is_navigation_allowed(
            "https://example.com/app",
            "https://example.com"
        ));
        assert!(is_navigation_allowed(
            "https://example.com:443/app",
            "https://example.com"
        ));
        assert!(is_navigation_allowed(
            "http://127.0.0.1:8787/a?b=1",
            "http://127.0.0.1:8787"
        ));
        assert!(is_navigation_allowed("about:blank", "https://example.com"));

        // 跨源 / 跨端口 / 跨协议 / 本地文件一律拦截（§8.3）。
        assert!(!is_navigation_allowed(
            "http://localhost:8787/evil.html",
            "http://127.0.0.1:8787"
        ));
        assert!(!is_navigation_allowed(
            "https://evil.example/",
            "https://example.com"
        ));
        assert!(!is_navigation_allowed(
            "https://example.com:8443/",
            "https://example.com"
        ));
        assert!(!is_navigation_allowed(
            "http://example.com/",
            "https://example.com"
        ));
        assert!(!is_navigation_allowed(
            "file:///C:/x.html",
            "https://example.com"
        ));
        assert!(!is_navigation_allowed(
            "about:blank#x",
            "https://example.com"
        ));
    }

    /// 弹出菜单的命令 id 是按「位置」回查的（`show_tray_menu`）：HMENU 里的项顺序必须与
    /// `menu.items()` 一一对应，否则点「开机自动启动」可能触发别的动作。
    #[test]
    fn tray_menu_layout_matches_hmenu() {
        use windows_sys::Win32::UI::WindowsAndMessaging::{GetMenuItemCount, GetMenuItemID};

        let (menu, _mi) = build_tray_menu(true).expect("构建托盘菜单");
        let items = menu.items();
        let hmenu = menu.hpopupmenu() as *mut std::ffi::c_void;
        let count = unsafe { GetMenuItemCount(hmenu) };
        assert_eq!(count as usize, items.len(), "HMENU 与 items() 项数不一致");

        for (idx, item) in items.iter().enumerate() {
            let id = unsafe { GetMenuItemID(hmenu, idx as i32) };
            if item.id().0.is_empty() {
                // 分隔符在 HMENU 里没有命令 id。
                assert_eq!(id, 0, "分隔符不该有命令 id（位置 {idx}）");
            } else {
                assert_ne!(id, 0, "菜单项缺少命令 id（位置 {idx}）");
            }
        }
        // 「开机自动启动」必须排在 open / install / 收回穿透 / 分隔符 之后：
        // `show_tray_menu` 是按位置回查 id 的，插入/移动菜单项时这条会立刻响。
        let autostart_at = items
            .iter()
            .position(|i| i.id().0 == "autostart")
            .expect("托盘菜单里没有 autostart");
        assert_eq!(
            autostart_at, 4,
            "托盘菜单顺序变了：show_tray_menu 按位置回查 id，顺序必须跟着改"
        );
    }

    #[test]
    fn login_launch_flag_is_detected() {
        let args = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert!(is_login_launch(&args(&["--autostart"])));
        assert!(is_login_launch(&args(&["--foo", "--autostart"])));
        assert!(!is_login_launch(&args(&[])));
        // 只认完整开关，前缀相同不算（避免 `--autostart-by-hand` 之类误判）。
        assert!(!is_login_launch(&args(&["--autostart-by-hand"])));
        assert!(!is_login_launch(&args(&["autostart"])));
    }

    #[test]
    fn dir_requests_are_validated() {
        assert!(dir_requests(&json!({})).unwrap().is_empty());
        let ok = dir_requests(&json!({
            "dirs": [{ "slug": "music" }, { "slug": "docs", "mode": "ro" }]
        }))
        .unwrap();
        assert_eq!(ok.len(), 2);
        assert_eq!(ok[0].mode, "rw");
        assert_eq!(ok[1].mode, "ro");

        assert!(dir_requests(&json!({ "dirs": [{ "slug": "  " }] })).is_err());
        let many: Vec<Value> = (0..MAX_DIR_REQUESTS + 1)
            .map(|i| json!({ "slug": format!("d{i}") }))
            .collect();
        assert!(dir_requests(&json!({ "dirs": many })).is_err());
    }

    #[test]
    fn approved_perms_parsing() {
        assert!(
            approved_perms(&json!({ "approved": ["notify", "clipboard"] }))
                == vec!["notify".to_string(), "clipboard".to_string()]
        );
        assert!(approved_perms(&json!({})).is_empty());
        // 非字符串项被忽略，不会把脏数据写进授权表。
        assert_eq!(
            approved_perms(&json!({ "approved": ["notify", 1, null] })),
            vec!["notify".to_string()]
        );
    }

    /// 安装审批回包必须带回请求号：面板靠它丢掉重叠/迟到的拉取结果。
    fn sample_manifest() -> manifest::FetchedManifest {
        manifest::FetchedManifest {
            manifest_url: "https://ui.example/manifest.webmanifest".into(),
            id: None,
            origin: "https://ui.example".into(),
            start_url: "https://ui.example/".into(),
            name: "Xiaochengxu Dev UI".into(),
            short_name: Some("XUI".into()),
            declared_perms: vec![],
            net_hosts: vec![],
            unknown_perms: vec![],
            icon_url: Some("https://ui.example/icon-512.png".into()),
            snapshot: "{}".into(),
            hash: "h".into(),
            min_shell_version: None,
        }
    }

    #[test]
    fn manifest_payload_carries_request_id_and_icon_override() {
        let m = sample_manifest();
        let payload = manifest_payload(
            &m,
            Some("data:image/png;base64,AA=="),
            "f-req-1",
            &[],
            &[],
            &[],
            &[],
        );
        let v: Value = serde_json::from_str(&payload).unwrap();
        assert_eq!(v["req"], "f-req-1");
        // 有壳下载好的字节就用它：预览不再去应用自报的 origin 拉第二次。
        assert_eq!(v["icon"], "data:image/png;base64,AA==");
        assert_eq!(v["origin"], "https://ui.example");
        assert_eq!(v["start_url"], "https://ui.example/");
    }

    #[test]
    fn manifest_payload_falls_back_to_manifest_icon_url() {
        let m = sample_manifest();
        let payload = manifest_payload(&m, None, "", &[], &[], &[], &[]);
        let v: Value = serde_json::from_str(&payload).unwrap();
        assert_eq!(v["icon"], "https://ui.example/icon-512.png");
    }

    #[test]
    fn icon_bytes_data_url_uses_detected_mime() {
        assert!(core::icon_bytes_data_url(b"x", "png").starts_with("data:image/png;base64,"));
        assert!(core::icon_bytes_data_url(b"x", "svg").starts_with("data:image/svg+xml;base64,"));
        assert!(core::icon_bytes_data_url(b"x", "webp").starts_with("data:image/webp;base64,"));
        // 不认识的后缀按 png 兜底，而不是拼出浏览器不认的 mime。
        assert!(core::icon_bytes_data_url(b"x", "bmp").starts_with("data:image/png;base64,"));
    }

    #[test]
    fn preview_icon_prefers_local_bytes_but_skips_oversized() {
        assert!(preview_icon_src(&None).is_none());
        assert!(preview_icon_src(&Some((vec![], "png".into()))).is_none());
        let small = preview_icon_src(&Some((vec![1u8; 16], "png".into()))).unwrap();
        assert!(small.starts_with("data:image/png;base64,"));
        // 超大图标不内联：交给 manifest 的 icon_url 兜底，别让 evaluate_script 吞几 MB。
        let big = preview_icon_src(&Some((vec![1u8; MAX_PREVIEW_ICON_BYTES + 1], "png".into())));
        assert!(big.is_none());
    }

    #[test]
    fn storage_target_prefers_override_then_default() {
        let cfg = cos::Config {
            enabled: true,
            default_connection: "cos-base".into(),
            connections: vec![
                cos::Connection {
                    id: "cos-base".into(),
                    bucket: "base-1250000000".into(),
                    region: "ap-guangzhou".into(),
                },
                cos::Connection {
                    id: "cos-alt".into(),
                    bucket: "alt-1250000000".into(),
                    region: "ap-shanghai".into(),
                },
            ],
            ..Default::default()
        };
        let o = model::StorageOverride {
            app_id: "app".into(),
            connection_id: "cos-alt".into(),
            enabled: true,
            updated_at: 0,
        };
        let (_, bucket, _, _) = resolve_storage_target(&cfg, Some(&o)).unwrap();
        assert_eq!(bucket, "alt-1250000000");
        let (profile, bucket, _, default) = resolve_storage_target(&cfg, None).unwrap();
        assert_eq!(profile, "cos-base");
        assert_eq!(bucket, "base-1250000000");
        assert!(default);
    }

    #[test]
    fn storage_resolution_scales_to_1000_apps_and_prefixes() {
        let cfg = cos::Config {
            enabled: true,
            default_connection: "cos-base".into(),
            connections: vec![
                cos::Connection {
                    id: "cos-base".into(),
                    bucket: "base-1250000000".into(),
                    region: "ap-guangzhou".into(),
                },
                cos::Connection {
                    id: "cos-alt".into(),
                    bucket: "alt-1250000000".into(),
                    region: "ap-shanghai".into(),
                },
            ],
            ..Default::default()
        };
        let mut prefixes = std::collections::HashSet::new();
        for i in 0..1000 {
            let app_id = format!("{i:016x}");
            let override_row = (i % 10 == 0).then(|| model::StorageOverride {
                app_id: app_id.clone(),
                connection_id: "cos-alt".into(),
                enabled: true,
                updated_at: 0,
            });
            let (profile, bucket, _, default) =
                resolve_storage_target(&cfg, override_row.as_ref()).unwrap();
            if i % 10 == 0 {
                assert_eq!(profile, "cos-alt");
                assert_eq!(bucket, "alt-1250000000");
                assert!(!default);
            } else {
                assert_eq!(profile, "cos-base");
                assert_eq!(bucket, "base-1250000000");
                assert!(default);
            }
            assert!(prefixes.insert(cos::app_prefix(&app_id)));
        }
        assert_eq!(prefixes.len(), 1000);
    }

    #[test]
    fn migrates_legacy_storage_bindings_into_overrides() {
        let root = std::env::temp_dir().join(format!(
            "xshell-storage-migrate-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&root).unwrap();
        let core = Core::new(DataRoot::new(root.clone())).unwrap();
        for app_id in [
            "app-fold",
            "app-alt",
            "app-new",
            "app-missing",
            "app-has-override",
        ] {
            core.db
                .insert_app(&crate::model::AppRecord {
                    app_id: app_id.into(),
                    origin: "https://example.test".into(),
                    start_url: "https://example.test/".into(),
                    name: app_id.into(),
                    short_name: None,
                    icon_path: None,
                    manifest_snapshot: "{}".into(),
                    manifest_hash: "h".into(),
                    declared_perms: Vec::new(),
                    declared_hosts: Vec::new(),
                    created_at: 1,
                })
                .unwrap();
        }
        let profiles = crate::secrets::Profiles::new(&root);
        for id in ["cos-base", "cos-alt", "cos-new"] {
            profiles
                .upsert(crate::secrets::Profile {
                    id: id.into(),
                    access_target: format!("test/{id}"),
                    allowed_apps: vec![
                        "app-fold".into(),
                        "app-alt".into(),
                        "app-new".into(),
                        "app-has-override".into(),
                    ],
                    ..Default::default()
                })
                .unwrap();
        }
        let cfg = cos::Config {
            enabled: true,
            default_connection: "cos-base".into(),
            connections: vec![
                cos::Connection {
                    id: "cos-base".into(),
                    bucket: "base-1250000000".into(),
                    region: "ap-guangzhou".into(),
                },
                cos::Connection {
                    id: "cos-alt".into(),
                    bucket: "alt-1250000000".into(),
                    region: "ap-guangzhou".into(),
                },
            ],
            ..Default::default()
        };
        cos::ConfigStore::new(&root).save(&cfg).unwrap();
        let bind = |app_id: &str, profile_id: &str, bucket: &str, enabled: bool| {
            core.db
                .upsert_storage_binding(&crate::model::StorageBinding {
                    app_id: app_id.into(),
                    profile_id: profile_id.into(),
                    bucket: bucket.into(),
                    region: "ap-guangzhou".into(),
                    enabled,
                    updated_at: 0,
                })
                .unwrap();
        };
        bind("app-fold", "cos-base", "base-1250000000", true);
        bind("app-alt", "cos-alt", "alt-1250000000", true);
        bind("app-new", "cos-new", "new-1250000000", true);
        bind("app-missing", "cos-missing", "missing-1250000000", true);
        bind("app-has-override", "cos-base", "base-1250000000", true);
        core.db
            .upsert_storage_override(&crate::model::StorageOverride {
                app_id: "app-has-override".into(),
                connection_id: "cos-alt".into(),
                enabled: true,
                updated_at: 0,
            })
            .unwrap();

        let detail = migrate_legacy_storage_bindings(&core).unwrap().unwrap();
        assert_eq!(detail["folded"], 1);
        assert_eq!(detail["overrides"], 2);
        assert_eq!(detail["dropped"], 1);
        assert_eq!(detail["connectionsAdded"], 1);
        assert!(core.db.list_storage_bindings().unwrap().is_empty());
        assert!(core.db.get_storage_override("app-fold").unwrap().is_none());
        assert_eq!(
            core.db
                .get_storage_override("app-alt")
                .unwrap()
                .unwrap()
                .connection_id,
            "cos-alt"
        );
        assert_eq!(
            core.db
                .get_storage_override("app-new")
                .unwrap()
                .unwrap()
                .connection_id,
            "cos-new"
        );
        let denied = core
            .db
            .get_storage_override("app-missing")
            .unwrap()
            .unwrap();
        assert_eq!(denied.connection_id, "cos-base");
        assert!(!denied.enabled);
        let saved = cos::ConfigStore::new(&root).load();
        assert!(saved.connections.iter().any(|c| c.id == "cos-new"));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn merges_legacy_cos_xshell_duplicate_when_unreferenced() {
        let root = std::env::temp_dir().join(format!(
            "xshell-cos-migrate-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&root).unwrap();
        let core = Core::new(DataRoot::new(root.clone())).unwrap();
        let p = crate::secrets::Profiles::new(&root);
        for id in ["cos-main", "cos-xshell"] {
            p.upsert(crate::secrets::Profile {
                id: id.into(),
                access_target: "test/cos-id".into(),
                secret_target: "test/cos-key".into(),
                ..Default::default()
            })
            .unwrap();
        }
        crate::cos::ConfigStore::new(&root)
            .save(&crate::cos::Config {
                enabled: true,
                profile_id: "cos-xshell".into(),
                bucket: "bucket-1250000000".into(),
                region: "ap-guangzhou".into(),
                ..Default::default()
            })
            .unwrap();

        let changed = migrate_legacy_cos_duplicate(&core).unwrap();
        assert!(changed.is_some());
        let cfg = crate::cos::ConfigStore::new(&root).load();
        assert_eq!(cfg.default_connection, "cos-main");
        assert_eq!(cfg.connections.len(), 1);
        assert_eq!(cfg.connections[0].id, "cos-main");
        assert!(p.get("cos-xshell").is_none());
        assert!(p.get("cos-main").is_some());
        drop(core);
        let _ = std::fs::remove_dir_all(&root);
    }
}
