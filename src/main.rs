//! XShell v0 —— Windows 桌面端「远程 PWA 应用壳」。
//!
//! 定位（§1.2）：专注远程 PWA 的宿主 + 跨源可信能力桥 + 托盘启动器。
//! 本文件负责：托盘与弹出面板、单 App 窗口托管、桥 IPC 分发、以及 §7.3 校验链中依赖
//! 运行态的三项（token 合法 / origin 匹配 / 窗口实例匹配）。

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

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

use serde_json::{Value, json};
use tao::dpi::{LogicalSize, PhysicalPosition, PhysicalSize};
use tao::event::{Event, WindowEvent};
use tao::event_loop::{ControlFlow, EventLoopBuilder, EventLoopProxy, EventLoopWindowTarget};
use tao::platform::windows::WindowBuilderExtWindows;
use tao::window::{Window, WindowBuilder, WindowId};
use tray_icon::menu::{Menu, MenuEvent, MenuItem, PredefinedMenuItem};
use tray_icon::{MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent};
use wry::{WebContext, WebView, WebViewBuilder};

use crate::capability::CapError;
use crate::core::Core;
use crate::model::{REQUESTABLE_PERMS, WindowPref};
use crate::paths::DataRoot;

const PANEL_W: f64 = 384.0;
const PANEL_H: f64 = 540.0;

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
    /// manifest（含图标）异步拉取完成。
    InstallFetched {
        result: Box<Result<PendingInstall, String>>,
    },
}

/// 待审批的安装信息。
struct PendingInstall {
    manifest: manifest::FetchedManifest,
    icon: Option<(Vec<u8>, String)>,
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
    last_tray_rect: Option<tray_icon::Rect>,
}

fn main() {
    // ---- 1. 确定 Data Root（§5.1 首次运行流程）----
    let data_root = resolve_data_root();
    let core = match Core::new(DataRoot::new(data_root.clone())) {
        Ok(c) => c,
        Err(e) => {
            eprintln!("初始化失败: {e:?}");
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

    event_loop.run(move |ev, elwt, cf| {
        *cf = ControlFlow::Wait;

        if shell.is_none() {
            match Shell::new(core_opt.take().expect("core"), proxy.clone(), elwt) {
                Ok(s) => shell = Some(s),
                Err(e) => {
                    eprintln!("创建壳失败: {e:?}");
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

/// 解析 Data Root：已配置且存在则沿用；否则引导用户选择（可取消，回退默认）。
fn resolve_data_root() -> std::path::PathBuf {
    let cfg = paths::load_config();
    if let Some(p) = cfg.data_root.clone() {
        if p.exists() && p.join("apps").exists() {
            return p;
        }
        // 目录被删除或尚未初始化，尝试重新使用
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

        // ---- 托盘（§9.1）----
        let menu = Menu::new();
        let mi_open = MenuItem::with_id("open", "打开面板", true, None);
        let mi_install = MenuItem::with_id("install", "安装应用…", true, None);
        let sep = PredefinedMenuItem::separator();
        let mi_quit = MenuItem::with_id("quit", "退出 XShell", true, None);
        menu.append(&mi_open)?;
        menu.append(&mi_install)?;
        menu.append(&sep)?;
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
        let _ = p.window.set_visible(true);
        p.window.set_focus();
        let _ = p.webview.focus();
        self.push_panel("window.xshellPanel && window.xshellPanel.onShow();");
    }

    fn hide_panel(&mut self) {
        if let Some(p) = self.panel.as_ref() {
            if p.window.is_visible() {
                let _ = p.window.set_visible(false);
            }
        }
    }

    fn push_panel(&self, js: &str) {
        if let Some(p) = self.panel.as_ref() {
            let _ = p.webview.evaluate_script(js);
        }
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
                Ok(json!({ "ok": true }))
            }
            "apps.revoke_all" => {
                let app_id = str_arg(args, "app_id")?;
                self.core.revoke_all(&app_id).map_err(ioe)?;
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
            "install.fetch" => {
                let url = str_arg(args, "url")?;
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
                let pending = self
                    .pending
                    .take()
                    .ok_or_else(|| CapError::new("EINVAL", "没有待审批的安装"))?;
                let manifest_id = pending.manifest.id.as_deref().unwrap_or("");
                let app_id = core::derive_app_id(&pending.manifest.origin, manifest_id);
                self.core
                    .install(&pending.manifest, &app_id, &approved, pending.icon)
                    .map_err(ioe)?;
                self.push_panel(&format!(
                    "window.xshellPanel && window.xshellPanel.onInstalled({});",
                    js_lit(&app_id)
                ));
                Ok(json!({ "app_id": app_id }))
            }
            "install.cancel" => {
                self.pending = None;
                Ok(json!({ "ok": true }))
            }
            "shell.info" => Ok(json!({
                "version": model::SHELL_VERSION,
                "data_root": self.core.data_root.root.to_string_lossy(),
            })),
            "shell.open_data_root" => {
                let _ = std::process::Command::new("explorer")
                    .arg(self.core.data_root.root.as_os_str())
                    .spawn();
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
                let payload = manifest_payload(&p.manifest);
                self.pending = Some(p);
                self.push_panel(&format!(
                    "window.xshellPanel && window.xshellPanel.onManifest({payload});"
                ));
            }
            Err(msg) => {
                self.push_panel(&format!(
                    "window.xshellPanel && window.xshellPanel.onInstallError({});",
                    js_lit(&msg)
                ));
            }
        }
    }

    // -------------------- App 桥调用（§7.3 强制校验链） --------------------

    fn on_app_ipc(&mut self, window_id: WindowId, url: &str, body: &str) {
        let Some(env) = bridge::parse_app(body) else {
            return;
        };

        let result: Result<Value, CapError> = (|| {
            // 1. token 合法且未失效
            let sess = self
                .sessions
                .get(&env.token)
                .ok_or_else(|| CapError::new("EAUTH", "会话无效或已过期"))?;
            // 3. 调用窗口 == token 绑定的窗口实例
            if sess.window_id != window_id {
                return Err(CapError::new("EAUTH", "窗口实例不匹配"));
            }
            // 2. 调用来源 origin == 该 App 注册的 origin
            let from = util::origin_of(url);
            if from.as_deref() != Some(sess.origin.as_str()) {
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

    // -------------------- 窗口生命周期 --------------------

    fn running_set(&self) -> HashSet<String> {
        self.apps.keys().cloned().collect()
    }

    fn open_app(
        &mut self,
        app_id: &str,
        elwt: &EventLoopWindowTarget<UserEvent>,
    ) -> anyhow::Result<()> {
        // 已运行 → 唤起到前台
        if let Some(a) = self.apps.get(app_id) {
            let _ = a.window.set_visible(true);
            a.window.set_focus();
            let _ = a.webview.focus();
            return Ok(());
        }

        let rec = self
            .core
            .db
            .get_app(app_id)?
            .ok_or_else(|| anyhow::anyhow!("应用不存在"))?;
        let pref = self.core.get_pref(app_id)?;

        let mut wb = WindowBuilder::new()
            .with_title(&rec.name)
            .with_inner_size(LogicalSize::new(pref.width as f64, pref.height as f64))
            .with_min_inner_size(LogicalSize::new(400.0, 300.0));
        if pref.frameless {
            wb = wb.with_decorations(false);
        }
        if pref.topmost {
            wb = wb.with_always_on_top(true);
        }
        if let (Some(x), Some(y)) = (pref.x, pref.y) {
            wb = wb.with_position(PhysicalPosition::new(x, y));
        }
        let window = wb.build(elwt)?;
        let window_id = window.id();

        // 每次打开重签 session_token（§7.2）
        let token = util::new_token();
        let mut ctx = WebContext::new(Some(self.core.data_root.app_webview_dir(app_id)));
        let bootstrap = bridge::app_bootstrap_js(&token);
        let ipc_proxy = self.proxy.clone();
        let webview = WebViewBuilder::new_with_web_context(&mut ctx)
            .with_url(&rec.start_url)
            .with_initialization_script(bootstrap)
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
            },
        );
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
            pref.width = a.size.width;
            pref.height = a.size.height;
            pref.x = Some(a.pos.x);
            pref.y = Some(a.pos.y);
            let _ = self.core.save_pref(&pref);

            self.sessions.remove(&a.token);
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

/// 拉取 manifest，并顺带下载图标（后台线程内执行，避免阻塞事件循环）。
fn fetch_pending(url: &str) -> Result<PendingInstall, String> {
    let m = manifest::fetch_manifest(url)?;
    let icon = m.icon_url.as_deref().and_then(manifest::fetch_bytes);
    Ok(PendingInstall { manifest: m, icon })
}

/// 组装面板「安装审批」所需的 manifest 视图。
fn manifest_payload(m: &manifest::FetchedManifest) -> String {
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
