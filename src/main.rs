//! XShell v0 —— Windows 桌面端「远程 PWA 应用壳」。
//!
//! 定位（§1.2）：专注远程 PWA 的宿主 + 跨源可信能力桥 + 托盘启动器。
//!
//! 本文件负责：托盘与弹出面板、单 App 窗口托管、桥 IPC 分发、导航劫持守卫，
//! 以及 §7.3 校验链中依赖运行态的三项（token 合法 / origin 匹配 / 窗口实例匹配）。

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod audit;
mod bridge;
mod capability;
mod core;
mod db;
mod manifest;
mod model;
mod panel;
mod paths;
mod util;

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, RwLock};

use serde_json::{Value, json};
use tao::dpi::{LogicalSize, PhysicalPosition, PhysicalSize};
use tao::event::{Event, WindowEvent};
use tao::event_loop::{ControlFlow, EventLoopBuilder, EventLoopProxy, EventLoopWindowTarget};
use tao::platform::windows::WindowBuilderExtWindows;
use tao::window::{Window, WindowBuilder, WindowId};
use tray_icon::menu::{Menu, MenuEvent, MenuItem, PredefinedMenuItem};
use tray_icon::{MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent};
use wry::{PermissionKind, PermissionResponse, WebContext, WebView, WebViewBuilder};

use crate::capability::CapError;
use crate::core::Core;
use crate::model::{DirRequestSpec, REQUESTABLE_PERMS, WindowPref};
use crate::paths::DataRoot;

const PANEL_W: f64 = 384.0;
const PANEL_H: f64 = 540.0;

/// 一次安装 / 更新审批最多允许申请几个共享目录。
const MAX_DIR_REQUESTS: usize = 8;

/// 跨线程投递到事件循环的用户事件。
enum UserEvent {
    Tray(TrayIconEvent),
    Menu(MenuEvent),
    /// App 窗口的桥调用（已附带发送方文档 URL 以便 origin 校验）。
    AppIpc {
        window_id: WindowId,
        url: String,
        body: String,
    },
    /// 壳本地页的命令。
    PanelIpc {
        body: String,
    },
    /// 安装用的 manifest（含图标）异步拉取完成。
    InstallFetched {
        result: Box<Result<PendingInstall, String>>,
    },
    /// 更新检测：既有 App 的 manifest 拉取完成。
    UpdateFetched {
        app_id: String,
        result: Box<Result<PendingInstall, String>>,
    },
    /// 导航守卫拦截到跨源跳转（§8.3）。
    NavBlocked {
        window_id: WindowId,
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
    window_id: WindowId,
}

/// 壳运行态。
struct Shell {
    core: Core,
    proxy: EventLoopProxy<UserEvent>,
    panel: Option<Panel>,
    #[allow(dead_code)]
    tray: Option<TrayIcon>,
    apps: HashMap<String, AppWindow>,
    sessions: HashMap<String, Session>,
    pending: Option<PendingInstall>,
    /// 待面板展示的一次性安全提示。
    alert: Option<String>,
    last_tray_rect: Option<tray_icon::Rect>,
}

fn main() {
    // ---- 0. 单实例（§17.2-3）----
    let _instance_lock = match acquire_single_instance() {
        Some(lock) => lock,
        None => {
            rfd::MessageDialog::new()
                .set_title("XShell")
                .set_description("XShell 已在运行。请从任务栏托盘图标打开面板。")
                .set_level(rfd::MessageLevel::Info)
                .show();
            return;
        }
    };

    // ---- 1. 确定 Data Root（§5.1 首次运行流程）----
    let data_root = resolve_data_root();
    let core = match Core::new(DataRoot::new(data_root.clone())) {
        Ok(c) => c,
        Err(e) => {
            eprintln!("初始化失败: {e:?}");
            rfd::MessageDialog::new()
                .set_title("XShell 启动失败")
                .set_description(format!("初始化 Data Root 失败：\n{data_root:?}\n\n{e:?}"))
                .set_level(rfd::MessageLevel::Error)
                .show();
            return;
        }
    };
    println!("XShell 已启动，Data Root = {}", data_root.display());

    // ---- 2. 事件循环与托盘事件转发 ----
    let event_loop = EventLoopBuilder::<UserEvent>::with_user_event().build();
    let proxy = event_loop.create_proxy();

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

/// 解析 Data Root：已配置且存在则沿用；否则引导用户选择（可取消，回退默认）。
fn resolve_data_root() -> std::path::PathBuf {
    let cfg = paths::load_config();
    if let Some(p) = cfg.data_root.clone() {
        if p.exists() {
            return p;
        }
    }

    let default = paths::default_data_root();
    let picked = rfd::FileDialog::new()
        .set_title("选择 XShell 数据目录（Data Root）")
        .set_directory(default.parent().unwrap_or(&default))
        .pick_folder();

    let chosen = picked.unwrap_or(default);
    let _ = paths::save_config(&paths::ShellConfig {
        data_root: Some(chosen.clone()),
    });
    chosen
}

impl Shell {
    fn new(
        core: Core,
        proxy: EventLoopProxy<UserEvent>,
        elwt: &EventLoopWindowTarget<UserEvent>,
    ) -> anyhow::Result<Self> {
        // ---- 面板窗口（§9.1）----
        let window = WindowBuilder::new()
            .with_title("XShell")
            .with_inner_size(LogicalSize::new(PANEL_W, PANEL_H))
            .with_decorations(false)
            .with_resizable(false)
            .with_visible(false)
            .with_skip_taskbar(true)
            .with_always_on_top(true)
            .build(elwt)?;

        std::fs::create_dir_all(core.data_root.shell_webview_dir())?;
        let mut ctx = WebContext::new(Some(core.data_root.shell_webview_dir()));
        let ipc_proxy = proxy.clone();
        let webview = WebViewBuilder::new_with_web_context(&mut ctx)
            .with_html(panel::PANEL_HTML)
            .with_initialization_script(bridge::shell_host_js())
            .with_ipc_handler(move |req| {
                let _ = ipc_proxy.send_event(UserEvent::PanelIpc {
                    body: req.body().clone(),
                });
            })
            .build(&window)?;

        // ---- 托盘（§9.1 / §17.2-3）----
        let menu = Menu::new();
        let mi_open = MenuItem::with_id("open", "打开面板", true, None);
        let mi_install = MenuItem::with_id("install", "安装应用…", true, None);
        let mi_data = MenuItem::with_id("data_root", "打开数据目录", true, None);
        let mi_about = MenuItem::with_id("about", "关于 XShell", true, None);
        let mi_quit = MenuItem::with_id("quit", "退出 XShell", true, None);
        menu.append(&mi_open)?;
        menu.append(&mi_install)?;
        menu.append(&PredefinedMenuItem::separator())?;
        menu.append(&mi_data)?;
        menu.append(&mi_about)?;
        menu.append(&PredefinedMenuItem::separator())?;
        menu.append(&mi_quit)?;

        let tray = TrayIconBuilder::new()
            .with_tooltip("XShell")
            .with_icon(make_tray_icon())
            .with_menu(Box::new(menu))
            .with_menu_on_left_click(false)
            .build()?;

        Ok(Self {
            core,
            proxy,
            panel: Some(Panel {
                webview,
                window,
                ctx,
            }),
            tray: Some(tray),
            apps: HashMap::new(),
            sessions: HashMap::new(),
            pending: None,
            alert: None,
            last_tray_rect: None,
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
            UserEvent::Tray(e) => self.on_tray(e),
            UserEvent::Menu(e) => self.on_menu(&e, cf),
            UserEvent::AppIpc {
                window_id,
                url,
                body,
            } => self.on_app_ipc(window_id, &url, &body),
            UserEvent::PanelIpc { body } => self.on_panel_ipc(&body, elwt, cf),
            UserEvent::InstallFetched { result } => self.on_install_fetched(*result),
            UserEvent::UpdateFetched { app_id, result } => self.on_update_fetched(&app_id, *result),
            UserEvent::NavBlocked { window_id, url } => self.on_nav_blocked(window_id, &url),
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
                WindowEvent::CloseRequested => self.hide_panel(),
                WindowEvent::Focused(false) => self.hide_panel(),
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
                if let Some(a) = self.apps.get_mut(&app_id) {
                    a.size = size;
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

    fn on_tray(&mut self, e: TrayIconEvent) {
        if let TrayIconEvent::Click {
            rect,
            button: MouseButton::Left,
            button_state: MouseButtonState::Up,
            ..
        } = e
        {
            self.last_tray_rect = Some(rect);
            self.toggle_panel();
        }
    }

    fn on_menu(&mut self, e: &MenuEvent, cf: &mut ControlFlow) {
        if e.id == "open" {
            self.toggle_panel();
        } else if e.id == "install" {
            self.show_panel();
            self.push_panel("window.xshellPanel && window.xshellPanel.startInstall();");
        } else if e.id == "data_root" {
            self.open_data_root();
        } else if e.id == "about" {
            self.show_about();
        } else if e.id == "quit" {
            *cf = ControlFlow::Exit;
        }
    }

    fn toggle_panel(&mut self) {
        let visible = self
            .panel
            .as_ref()
            .map(|p| p.window.is_visible())
            .unwrap_or(false);
        if visible {
            self.hide_panel();
        } else {
            self.show_panel();
        }
    }

    fn show_panel(&mut self) {
        let Some(p) = self.panel.as_ref() else { return };
        if let Some(rect) = self.last_tray_rect {
            let x = rect.position.x + rect.size.width as f64 / 2.0 - PANEL_W / 2.0;
            let y = rect.position.y - PANEL_H - 8.0;
            p.window
                .set_outer_position(PhysicalPosition::new(x as i32, y as i32));
        }
        p.window.set_visible(true);
        p.window.set_focus();
        let _ = p.webview.focus();
        self.push_panel("window.xshellPanel && window.xshellPanel.onShow();");
        if let Some(msg) = self.alert.take() {
            self.push_alert(&msg);
        }
    }

    fn hide_panel(&mut self) {
        if let Some(p) = self.panel.as_ref() {
            if p.window.is_visible() {
                p.window.set_visible(false);
            }
        }
    }

    fn push_panel(&self, js: &str) {
        if let Some(p) = self.panel.as_ref() {
            let _ = p.webview.evaluate_script(js);
        }
    }

    /// 在面板顶部展示一条一次性安全提示（同时缓存，待面板下次打开时再显示一次）。
    fn push_alert(&mut self, msg: &str) {
        self.alert = Some(msg.to_string());
        self.push_panel(&format!(
            "window.xshellPanel && window.xshellPanel.onAlert({});",
            js_lit(msg)
        ));
    }

    fn open_data_root(&self) {
        let _ = std::process::Command::new("explorer")
            .arg(self.core.data_root.root.as_os_str())
            .spawn();
    }

    fn show_about(&self) {
        rfd::MessageDialog::new()
            .set_title("关于 XShell")
            .set_description(format!(
                "XShell v{}\n\nData Root：{}\n审计日志：{}",
                model::SHELL_VERSION,
                self.core.data_root.root.display(),
                self.core.audit.dir().display()
            ))
            .set_level(rfd::MessageLevel::Info)
            .show();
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
                Ok(json!({ "apps": views }))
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
            "apps.uninstall" => {
                let app_id = str_arg(args, "app_id")?;
                self.uninstall(&app_id).map_err(ioe)?;
                Ok(json!({ "ok": true }))
            }
            "apps.perms" => {
                let app_id = str_arg(args, "app_id")?;
                let app = self
                    .core
                    .db
                    .get_app(&app_id)
                    .map_err(ioe)?
                    .ok_or_else(|| CapError::new("ENOENT", "应用不存在"))?;
                let (perms, dirs) = self.core.perm_views(&app_id).map_err(ioe)?;
                Ok(json!({
                    "app": {
                        "app_id": app.app_id,
                        "name": app.name,
                        "origin": app.origin,
                        "start_url": app.start_url,
                        "declared_perms": app.declared_perms,
                    },
                    "perms": perms,
                    "dirs": dirs,
                    "running": self.apps.contains_key(&app_id),
                }))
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
                Ok(json!({ "ok": true }))
            }
            "apps.revoke_all" => {
                let app_id = str_arg(args, "app_id")?;
                self.core.revoke_all(&app_id).map_err(ioe)?;
                self.sync_running_perms(&app_id);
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
                Ok(json!({ "ok": true }))
            }
            "apps.check_update" => {
                let app_id = str_arg(args, "app_id")?;
                let rec = self
                    .core
                    .db
                    .get_app(&app_id)
                    .map_err(ioe)?
                    .ok_or_else(|| CapError::new("ENOENT", "应用不存在"))?;
                self.core
                    .audit
                    .record("update.check", Some(&app_id), json!({}));
                let proxy = self.proxy.clone();
                let url = rec.start_url.clone();
                std::thread::spawn(move || {
                    let r = fetch_pending(&url);
                    let _ = proxy.send_event(UserEvent::UpdateFetched {
                        app_id,
                        result: Box::new(r),
                    });
                });
                Ok(json!({ "status": "fetching" }))
            }
            "install.fetch" => {
                let url = str_arg(args, "url")?;
                // 先做一次同步校验，让明显的输入错误立即返回。
                manifest::normalize_input_url(&url).map_err(|e| CapError::new("EINVAL", e))?;
                self.core
                    .audit
                    .record("install.fetch", None, json!({ "url": url }));
                let proxy = self.proxy.clone();
                std::thread::spawn(move || {
                    let r = fetch_pending(&url);
                    let _ = proxy.send_event(UserEvent::InstallFetched {
                        result: Box::new(r),
                    });
                });
                Ok(json!({ "status": "fetching" }))
            }
            "install.commit" => {
                let approved = approved_perms(args);
                let dirs = dir_requests(args)?;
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
                        .update_manifest(app_id, &pending.manifest, Some(&approved))
                        .map(|()| app_id.clone()),
                };
                match outcome {
                    Ok(app_id) => {
                        self.sync_running_perms(&app_id);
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
                self.core.audit.record("install.cancel", None, json!({}));
                Ok(json!({ "ok": true }))
            }
            "shell.info" => Ok(json!({
                "version": model::SHELL_VERSION,
                "data_root": self.core.data_root.root.to_string_lossy(),
                "audit_dir": self.core.audit.dir().to_string_lossy(),
            })),
            "shell.open_data_root" => {
                self.open_data_root();
                Ok(json!({ "ok": true }))
            }
            "shell.quit" => {
                *cf = ControlFlow::Exit;
                Ok(json!({ "ok": true }))
            }
            _ => Err(CapError::new("EUNSUPPORTED", format!("未知命令: {cmd}"))),
        }
    }

    fn on_install_fetched(&mut self, result: Result<PendingInstall, String>) {
        match result {
            Ok(p) => {
                // 已安装过同一 app_id 时，安装入口自动转为「更新审批」（§15-3）。
                let manifest_id = p.manifest.id.as_deref().unwrap_or("");
                let app_id = core::derive_app_id(&p.manifest.origin, manifest_id);
                if self.core.db.get_app(&app_id).ok().flatten().is_some() {
                    self.apply_update(&app_id, p);
                    return;
                }
                let payload = manifest_payload(&p.manifest, &[], &[]);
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
                self.core
                    .audit
                    .record("install.error", None, json!({ "message": msg }));
                self.push_panel(&format!(
                    "window.xshellPanel && window.xshellPanel.onInstallError({});",
                    js_lit(&msg)
                ));
            }
        }
    }

    fn on_update_fetched(&mut self, app_id: &str, result: Result<PendingInstall, String>) {
        match result {
            Ok(p) => self.apply_update(app_id, p),
            Err(msg) => {
                self.push_panel(&format!(
                    "window.xshellPanel && window.xshellPanel.onUpdateError({});",
                    js_lit(&msg)
                ));
            }
        }
    }

    /// 比对拉取到的 manifest 与既有快照，决定「静默更新」还是「重新审批」（§15-3）。
    fn apply_update(&mut self, app_id: &str, p: PendingInstall) {
        let Some(rec) = self.core.db.get_app(app_id).ok().flatten() else {
            return;
        };

        if p.manifest.origin != rec.origin {
            self.push_panel(
                "window.xshellPanel && window.xshellPanel.onUpdateError('manifest 的 origin 已变化，需卸载后重新安装');",
            );
            return;
        }

        if p.manifest.hash == rec.manifest_hash {
            self.push_panel("window.xshellPanel && window.xshellPanel.onUpdateNone();");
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

        if added.is_empty() {
            // 只是内容/权限收缩：按上限收敛即可，无需再审批。
            match self.core.update_manifest(app_id, &p.manifest, None) {
                Ok(()) => {
                    self.sync_running_perms(app_id);
                    self.push_panel("window.xshellPanel && window.xshellPanel.onUpdated();");
                }
                Err(e) => {
                    self.push_panel(&format!(
                        "window.xshellPanel && window.xshellPanel.onUpdateError({});",
                        js_lit(&e.to_string())
                    ));
                }
            }
            return;
        }

        // 新增了 manifest 未声明过的权限类型 → 必须重新审批（§15-3）。
        let granted = self.core.db.list_grants(app_id).unwrap_or_default();
        let payload = manifest_payload(&p.manifest, &added, &removed);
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

    fn on_app_ipc(&mut self, window_id: WindowId, url: &str, body: &str) {
        let Some(env) = bridge::parse_app(body) else {
            return;
        };

        let result: Result<Value, CapError> = (|| {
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
            // 3. 调用窗口 == token 绑定的窗口实例
            if sess.window_id != window_id {
                self.core.audit.record(
                    "bridge.reject",
                    Some(&sess.app_id),
                    json!({ "cap": env.cap, "code": "EAUTH", "reason": "window" }),
                );
                return Err(CapError::new("EAUTH", "窗口实例不匹配"));
            }
            // 2. 调用来源 origin == 该 App 注册的 origin
            let from = util::origin_of(url);
            if from.as_deref() != Some(sess.origin.as_str()) {
                self.core.audit.record(
                    "bridge.reject",
                    Some(&sess.app_id),
                    json!({
                        "cap": env.cap,
                        "code": "EPERM",
                        "reason": "origin",
                        "from": from.clone(),
                        "expected": &sess.origin,
                    }),
                );
                return Err(CapError::new(
                    "EPERM",
                    format!("来源 origin 不匹配：{}", from.unwrap_or_else(|| "?".into())),
                ));
            }
            let app_id = sess.app_id.clone();
            let origin = sess.origin.clone();
            // 4/5 在校心中完成
            self.core.app_call(&app_id, &origin, &env.cap, &env.args)
        })();

        // 回传结果至该 App 的窗口
        let app_id = self
            .sessions
            .get(&env.token)
            .map(|s| s.app_id.clone())
            .or_else(|| {
                self.apps
                    .iter()
                    .find(|(_, w)| w.window.id() == window_id)
                    .map(|(id, _)| id.clone())
            });
        if let Some(id) = app_id {
            if let Some(a) = self.apps.get(&id) {
                let _ = a
                    .webview
                    .evaluate_script(&bridge::app_result_js(&env.id, &result));
            }
        }
    }

    // -------------------- 导航劫持守卫（§8.3） --------------------

    fn on_nav_blocked(&mut self, window_id: WindowId, url: &str) {
        let Some(app_id) = self
            .apps
            .iter()
            .find(|(_, w)| w.window.id() == window_id)
            .map(|(id, _)| id.clone())
        else {
            return;
        };
        self.core
            .audit
            .record("nav.blocked", Some(&app_id), json!({ "url": url }));
        // 只提示一次，避免页面反复跳转造成刷屏 / 焦点抢占。
        let already = self
            .apps
            .get(&app_id)
            .map(|w| w.nav_alerted)
            .unwrap_or(true);
        if already {
            return;
        }
        if let Some(w) = self.apps.get_mut(&app_id) {
            w.nav_alerted = true;
        }
        self.push_alert(&format!(
            "已拦截「{app_id}」跳转到非注册来源，请在应用内完成导航。"
        ));
    }

    // -------------------- 窗口生命周期 --------------------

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
    }

    fn open_app(
        &mut self,
        app_id: &str,
        elwt: &EventLoopWindowTarget<UserEvent>,
    ) -> anyhow::Result<()> {
        // 已运行 → 唤起到前台
        if let Some(a) = self.apps.get(app_id) {
            a.window.set_visible(true);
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
            .with_min_inner_size(LogicalSize::new(420.0, 320.0));
        if frameless {
            wb = wb.with_decorations(false);
        }
        if topmost {
            wb = wb.with_always_on_top(true);
        }
        if let (Some(x), Some(y)) = (pref.x, pref.y) {
            wb = wb.with_position(PhysicalPosition::new(x, y));
        }
        let window = wb.build(elwt)?;
        let window_id = window.id();

        // 每次打开重签 session_token（§7.2）
        let token = util::new_token();
        std::fs::create_dir_all(self.core.data_root.app_webview_dir(app_id))?;
        let mut ctx = WebContext::new(Some(self.core.data_root.app_webview_dir(app_id)));
        let bootstrap = bridge::app_bootstrap_js(&token);

        // 权限处理器读取的授权集合：与运行态共享，撤销 / 授权即时生效。
        let perms = Arc::new(RwLock::new(granted.clone()));
        let perms_for_handler = perms.clone();

        // 导航守卫：只允许停留在注册 origin 内（§8.3 / §11）。
        let nav_origin = rec.origin.clone();
        let nav_proxy = self.proxy.clone();
        let nav_window = window_id;

        let ipc_proxy = self.proxy.clone();
        let webview = WebViewBuilder::new_with_web_context(&mut ctx)
            .with_url(&rec.start_url)
            .with_initialization_script(bootstrap)
            .with_clipboard(true)
            .with_navigation_handler(move |url| {
                if is_navigation_allowed(&url, &nav_origin) {
                    true
                } else {
                    let _ = nav_proxy.send_event(UserEvent::NavBlocked {
                        window_id: nav_window,
                        url,
                    });
                    false
                }
            })
            .with_permission_handler(move |kind| permission_decision(kind, &perms_for_handler))
            .with_ipc_handler(move |req| {
                let _ = ipc_proxy.send_event(UserEvent::AppIpc {
                    window_id,
                    url: req.uri().to_string(),
                    body: req.body().clone(),
                });
            })
            .build(&window)?;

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
            },
        );
        self.core
            .audit
            .record("app.open", Some(app_id), json!({ "origin": rec.origin }));
        self.push_panel("window.xshellPanel && window.xshellPanel.refresh();");
        Ok(())
    }

    /// 关闭 App 窗口：吊销会话 + 保存窗口偏好。窗口与 WebView 随之析构。
    fn close_app(&mut self, app_id: &str) {
        if let Some(a) = self.apps.remove(app_id) {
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

    /// 卸载（§4.3 三件事）：吊销会话 → 关窗 → 删注册表与目录 → 清 WebView2 存储分区。
    fn uninstall(&mut self, app_id: &str) -> anyhow::Result<()> {
        // 1. 关窗（同时吊销会话，释放 WebView2 对分区目录的占用）
        self.close_app(app_id);

        // 2. 删注册表 + 权限 + 目录授权 + App 私有目录
        self.core.uninstall(app_id)?;

        // 3. 清 WebView2 存储分区（每 App 独立 UserDataFolder，整目录删除即彻底清空）
        let webview_dir = self.core.data_root.app_webview_dir(app_id);
        for _ in 0..5 {
            match std::fs::remove_dir_all(&webview_dir) {
                Ok(()) => break,
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => break,
                Err(_) => std::thread::sleep(std::time::Duration::from_millis(120)),
            }
        }
        Ok(())
    }
}

// -------------------- 辅助函数 --------------------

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

/// 组装面板「安装审批」所需的 manifest 视图。
fn manifest_payload(m: &manifest::FetchedManifest, added: &[String], removed: &[String]) -> String {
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
        "unknown_perms": m.unknown_perms,
        "icon": m.icon_url,
        "descs": descs,
        "added_perms": added,
        "removed_perms": removed,
    });
    serde_json::to_string(&v).unwrap_or_else(|_| "null".into())
}

fn js_lit(s: &str) -> String {
    serde_json::to_string(s).unwrap_or_else(|_| "\"\"".into())
}

/// 生成一个内嵌的托盘图标（无需外部资源文件）。
fn make_tray_icon() -> tray_icon::Icon {
    const S: u32 = 32;
    let mut rgba = vec![0u8; (S * S * 4) as usize];
    let cx = (S as f32 - 1.0) / 2.0;
    for y in 0..S {
        for x in 0..S {
            let i = ((y * S + x) * 4) as usize;
            let dx = x as f32 - cx;
            let dy = y as f32 - cx;
            let d = (dx * dx + dy * dy).sqrt();
            if d <= 14.5 {
                // 圆底 #2F6FED
                rgba[i] = 0x2F;
                rgba[i + 1] = 0x6F;
                rgba[i + 2] = 0xED;
                rgba[i + 3] = 255;
                // 白色 “X” 笔画
                let on_x = (dx - dy).abs() < 1.6 || (dx + dy).abs() < 1.6;
                if on_x && d <= 9.5 {
                    rgba[i] = 255;
                    rgba[i + 1] = 255;
                    rgba[i + 2] = 255;
                }
            }
        }
    }
    tray_icon::Icon::from_rgba(rgba, S, S).expect("tray icon")
}

#[cfg(test)]
mod tests {
    use super::*;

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
}
