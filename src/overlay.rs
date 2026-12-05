//! 浮层窗口（R4）：桌面歌词这类「第二个窗口」的原语。
//!
//! 契约见 `docs/xshell-v0.2-能力契约.md` §6。要点：
//! - 透明 / 置顶 / 不进任务栏与 Alt+Tab / 可点击穿透 / 建窗不抢焦点；
//! - 与首窗口共享 WebView2 environment（否则同 UserDataFolder 多 environment 有失败面）；
//! - `path` 只能是「注册 origin + start_url 同级前缀」内的相对地址（复用导航守卫口径）；
//! - 点击穿透是**危险状态**：壳必须有面板/托盘/`Ctrl+Alt+L` 三条收回路径（见 main + hotkey）。

use tao::dpi::{LogicalSize, PhysicalPosition};
use tao::event_loop::EventLoopWindowTarget;
use tao::platform::windows::{WindowBuilderExtWindows, WindowExtWindows};
use tao::window::{Window, WindowBuilder};
use wry::{WebContext, WebView, WebViewBuilder, WebViewBuilderExtWindows, WebViewExtWindows};

use crate::model::OverlayPref;

/// `win.create` 的 `opts`（缺省值见 `Default`）。
#[derive(Debug, Clone)]
pub struct OverlayOpts {
    pub width: u32,
    pub height: u32,
    pub x: Option<i32>,
    pub y: Option<i32>,
    pub transparent: bool,
    pub topmost: bool,
    pub frameless: bool,
    pub skip_taskbar: bool,
    pub click_through: bool,
    pub focusable: bool,
    pub resizable: bool,
}

impl Default for OverlayOpts {
    fn default() -> Self {
        Self {
            width: 480,
            height: 160,
            x: None,
            y: None,
            transparent: true,
            topmost: true,
            frameless: true,
            skip_taskbar: true,
            click_through: false,
            focusable: true,
            resizable: false,
        }
    }
}

impl OverlayOpts {
    /// 建窗时套用已保存的偏好（位置 / 尺寸 / 置顶以偏好为准）。
    ///
    /// **不恢复 `click_through`**：穿透是运行期的危险态（窗口收不到任何鼠标与键盘事件），
    /// 一旦按偏好恢复，「锁过一次」的浮层以后每次都天生不可点击 —— 应用自己的「关闭」
    /// 也一并点不到，只能靠壳侧逃生入口。重启 / 重开一律回到可点击，App 需要时再显式
    /// `win.set`（契约 §6.1 的默认值也是 `false`）。
    pub fn from_pref(p: &OverlayPref) -> Self {
        Self {
            width: p.width,
            height: p.height,
            x: p.x,
            y: p.y,
            topmost: p.topmost,
            click_through: false,
            ..Self::default()
        }
    }
}

/// 建浮层窗口 + webview。`shared_env` 为同一 App 的首窗口（共享 environment）。
///
/// 返回 `(window, webview)`；调用方负责保存、设置会话与事件接线。
#[allow(clippy::too_many_arguments)]
pub fn build<T: 'static>(
    elwt: &EventLoopWindowTarget<T>,
    ctx: &mut WebContext,
    shared_env: Option<&WebView>,
    url: &str,
    bootstrap: &str,
    opts: &OverlayOpts,
    on_ipc: impl Fn(String, String) + Send + 'static,
    on_nav: impl Fn(String) -> bool + Send + 'static,
    on_download: impl FnMut(String, &mut std::path::PathBuf) -> bool + 'static,
) -> Result<(Window, WebView), String> {
    let mut wb = WindowBuilder::new()
        .with_title("XShell Overlay")
        .with_inner_size(LogicalSize::new(opts.width as f64, opts.height as f64))
        .with_decorations(!opts.frameless)
        .with_transparent(opts.transparent)
        .with_always_on_top(opts.topmost)
        .with_skip_taskbar(opts.skip_taskbar)
        .with_resizable(opts.resizable)
        // 建窗不抢焦点；`focusable` 只决定能否被点击聚焦。
        .with_focused(false);
    if let (Some(x), Some(y)) = (opts.x, opts.y) {
        wb = wb.with_position(PhysicalPosition::new(x, y));
    }
    let window = wb
        .build(elwt)
        .map_err(|e| format!("创建浮层窗口失败: {e}"))?;

    let mut builder = WebViewBuilder::new_with_web_context(ctx)
        .with_url(url)
        .with_initialization_script(bootstrap)
        .with_clipboard(true)
        .with_browser_accelerator_keys(false)
        .with_navigation_handler(on_nav)
        .with_download_started_handler(on_download)
        .with_ipc_handler(move |req| on_ipc(req.body().clone(), req.uri().to_string()));
    // 透明浮层（桌面歌词）：WebView2 默认会铺一层不透明白底，必须在 controller 上把背景设成
    // alpha=0，否则窗是透明的、内容却是块白板（「没有半透明」就是这么来的）。
    // wry 的约定：alpha 只有 0 才生效（其它值会被抬成 255）。
    if opts.transparent {
        builder = builder.with_background_color((0, 0, 0, 0));
    }
    // 与首窗口共享 environment：同 UserDataFolder 下多 environment 有失败风险。
    if let Some(first) = shared_env {
        builder = builder.with_environment(first.environment());
    }
    let webview = builder
        .build(&window)
        .map_err(|e| format!("创建浮层 webview 失败: {e}"))?;

    apply_styles(&window, opts);
    set_visible(&window, true, opts.skip_taskbar);
    Ok((window, webview))
}

/// 把 R4 的窗口样式一次打全（可见性由调用方设置）。
pub fn apply_styles(window: &Window, opts: &OverlayOpts) {
    // 点击穿透（tao 运行时接口 → WS_EX_TRANSPARENT）。
    let _ = window.set_ignore_cursor_events(opts.click_through);
    window.set_always_on_top(opts.topmost);
    window.set_focusable(opts.focusable);
    unsafe {
        apply_ext_style(window.hwnd(), opts.skip_taskbar, opts.focusable);
    }
}

/// 直接改扩展样式：`WS_EX_TOOLWINDOW`（不进 Alt+Tab）+ `WS_EX_NOACTIVATE`（不抢焦点）。
///
/// tao 的 `with_skip_taskbar` 只做 `ITaskbarList::DeleteTab`（去任务栏按钮），
/// **不设** `WS_EX_TOOLWINDOW`，所以必须在这里补一刀，否则 Alt+Tab 里还能看到浮层。
unsafe fn apply_ext_style(hwnd: isize, skip_taskbar: bool, focusable: bool) {
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        GWL_EXSTYLE, GetWindowLongPtrW, SetWindowLongPtrW, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW,
    };
    let hwnd = hwnd as *mut core::ffi::c_void;
    let cur = unsafe { GetWindowLongPtrW(hwnd, GWL_EXSTYLE) } as u32;
    let mut ex = cur;
    if skip_taskbar {
        ex |= WS_EX_TOOLWINDOW;
    }
    if !focusable {
        ex |= WS_EX_NOACTIVATE;
    }
    if ex != cur {
        unsafe { SetWindowLongPtrW(hwnd, GWL_EXSTYLE, ex as isize) };
    }
}

/// 把 `WS_EX_TOOLWINDOW`（不进 Alt+Tab）补回去。
///
/// 这一位**不在 tao 的 `WindowFlags` 模型里**：tao 每次改样式都用 `to_window_styles()`
/// 从自己的模型**整体重写** EX 样式，于是 `set_ignore_cursor_events` / `set_always_on_top`
/// 会顺手把建窗时手补的 `WS_EX_TOOLWINDOW` 抹掉 —— 现象就是「按一次逃生键收回穿透，
/// 浮层又回到 Alt+Tab 里」。所以每个改样式的入口都要在改完之后补一次。
unsafe fn ensure_toolwindow(hwnd: isize, skip_taskbar: bool) {
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        GWL_EXSTYLE, GetWindowLongPtrW, SetWindowLongPtrW, WS_EX_TOOLWINDOW,
    };
    if !skip_taskbar {
        return;
    }
    let hwnd = hwnd as *mut core::ffi::c_void;
    let cur = unsafe { GetWindowLongPtrW(hwnd, GWL_EXSTYLE) } as u32;
    let want = cur | WS_EX_TOOLWINDOW;
    if want != cur {
        unsafe { SetWindowLongPtrW(hwnd, GWL_EXSTYLE, want as isize) };
    }
}

/// 运行期切换点击穿透（`win.set` / 面板 / 托盘 / `Ctrl+Alt+L` 共用）。
pub fn set_click_through(window: &Window, on: bool, skip_taskbar: bool) -> Result<(), String> {
    let r = window
        .set_ignore_cursor_events(on)
        .map_err(|e| format!("切换点击穿透失败: {e}"));
    unsafe { ensure_toolwindow(window.hwnd(), skip_taskbar) };
    r
}

pub fn set_topmost(window: &Window, on: bool, skip_taskbar: bool) {
    window.set_always_on_top(on);
    unsafe { ensure_toolwindow(window.hwnd(), skip_taskbar) };
}

/// 运行期显隐：tao 的 `set_visible` 也会整体重写样式，所以同样要补 TOOLWINDOW。
pub fn set_visible(window: &Window, on: bool, skip_taskbar: bool) {
    window.set_visible(on);
    unsafe { ensure_toolwindow(window.hwnd(), skip_taskbar) };
}

/// 运行期可否被聚焦：`focusable=false` 由 tao 自己写 `WS_EX_NOACTIVATE`（在模型里），
/// 这里只负责顺手补回不在模型里的 TOOLWINDOW。
pub fn set_focusable(window: &Window, on: bool, skip_taskbar: bool) {
    window.set_focusable(on);
    unsafe { ensure_toolwindow(window.hwnd(), skip_taskbar) };
}

/// 运行期改尺寸（`win.set { width, height }`，逻辑像素）。
///
/// 迷你播放器靠它做「展开 / 收起列表」：窗口整体变宽，而不是把列表挤进小窗。
/// 只能作用于 `resizable: true` 建出来的浮层；非 resizable 的窗口 tao 会忽略。
pub fn set_size(window: &Window, width: u32, height: u32) {
    window.set_inner_size(LogicalSize::new(width as f64, height as f64));
}

/// 读取当前窗口矩形（物理像素）用于持久化。
pub fn bounds(window: &Window) -> (Option<i32>, Option<i32>, u32, u32) {
    let pos = window.outer_position().ok();
    let size = window.inner_size();
    (
        pos.map(|p| p.x),
        pos.map(|p| p.y),
        size.width.max(1),
        size.height.max(1),
    )
}

// ---------------------------------------------------------------- 参数校验

/// 浮层名：`[a-z0-9_-]{1,32}`（App 内唯一）。
pub fn validate_name(name: &str) -> Result<(), String> {
    if name.is_empty() || name.len() > 32 {
        return Err("name 长度须在 1-32 之间".into());
    }
    if !name
        .chars()
        .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-' || c == '_')
    {
        return Err("name 仅允许小写字母、数字、- 和 _".into());
    }
    Ok(())
}

/// 把 App 给的 `path` 解析成浮层真实 URL。
///
/// 规则（契约 §6.1）：只允许相对 `start_url` 的页面路径或 hash；
/// 结果必须同 origin，且落在 `start_url` 的同级目录前缀内（等价于 manifest scope）。
pub fn overlay_url(start_url: &str, path: &str) -> Result<String, String> {
    let base = url::Url::parse(start_url).map_err(|e| format!("start_url 非法: {e}"))?;
    let path = path.trim();
    if path.is_empty() {
        return Err("path 不能为空".into());
    }
    // 绝对 URL / 伪协议一律拒绝（只接受相对片段）。
    if path.contains("://") || path.starts_with("data:") || path.starts_with("javascript:") {
        return Err("path 只允许相对地址（页面路径或 hash）".into());
    }
    let joined = base.join(path).map_err(|e| format!("path 无法解析: {e}"))?;
    if joined.scheme() != base.scheme() || joined.host_str() != base.host_str() {
        return Err("path 不得跳出注册 origin".into());
    }
    if joined.port_or_known_default() != base.port_or_known_default() {
        return Err("path 不得跳出注册 origin".into());
    }
    // start_url 的目录前缀（`https://x/app/index.html` → `/app/`）。
    let dir = base
        .path()
        .rsplit_once('/')
        .map(|(d, _)| format!("{d}/"))
        .unwrap_or_else(|| "/".into());
    if !joined.path().starts_with(&dir) {
        return Err("path 超出应用 start_url 的目录范围".into());
    }
    Ok(joined.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn name_validation() {
        assert!(validate_name("lyric").is_ok());
        assert!(validate_name("lyric-2_x").is_ok());
        assert!(validate_name("").is_err());
        assert!(validate_name("Lyric").is_err());
        assert!(validate_name("a/b").is_err());
        assert!(validate_name(&"a".repeat(33)).is_err());
    }

    #[test]
    fn url_stays_inside_app_scope() {
        let start = "https://music.example.com/app/index.html";
        assert_eq!(
            overlay_url(start, "overlay.html#/main").unwrap(),
            "https://music.example.com/app/overlay.html#/main"
        );
        assert_eq!(
            overlay_url(start, "#/overlay").unwrap(),
            "https://music.example.com/app/index.html#/overlay"
        );
        // 同源但跳出 start_url 目录。
        assert!(overlay_url(start, "../admin/").is_err());
        assert!(overlay_url(start, "/other/page.html").is_err());
        // 跨源 / 伪协议 / 绝对 URL。
        assert!(overlay_url(start, "https://evil.com/x").is_err());
        assert!(overlay_url(start, "javascript:alert(1)").is_err());
        assert!(overlay_url(start, "data:text/html,x").is_err());
    }

    #[test]
    fn root_scope_allows_any_path() {
        let start = "https://example.com/index.html";
        assert_eq!(
            overlay_url(start, "overlay.html").unwrap(),
            "https://example.com/overlay.html"
        );
    }
}
