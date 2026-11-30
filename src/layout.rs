//! 托盘面板的几何：贴哪条任务栏、往哪个方向弹、如何在屏幕内收敛。
//!
//! 这里只做纯计算（物理像素），便于对四种任务栏位置、DPI、窄屏做单元测试；
//! 真正的 Win32 读写集中在本文件底部的几个 `windows` 辅助函数里。

/// 面板与托盘图标之间留的空隙。
pub const PANEL_GAP: i32 = 8;
/// 面板与工作区边缘之间至少保留的空隙。
pub const SCREEN_MARGIN: i32 = 8;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Rect {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
}

impl Rect {
    pub const fn new(x: i32, y: i32, w: i32, h: i32) -> Self {
        Self { x, y, w, h }
    }

    pub fn right(self) -> i32 {
        self.x + self.w
    }

    pub fn bottom(self) -> i32 {
        self.y + self.h
    }

    pub fn center_x(self) -> i32 {
        self.x + self.w / 2
    }

    pub fn center_y(self) -> i32 {
        self.y + self.h / 2
    }

    #[cfg(test)]
    pub fn contains_point(self, x: i32, y: i32) -> bool {
        x >= self.x && y >= self.y && x < self.right() && y < self.bottom()
    }

    #[cfg(test)]
    pub fn intersects(self, other: Rect) -> bool {
        self.x < other.right()
            && other.x < self.right()
            && self.y < other.bottom()
            && other.y < self.bottom()
    }
}

/// 任务栏所在边（等价于「面板应该朝哪个方向展开」的反方向）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PanelSide {
    Bottom,
    Top,
    Left,
    Right,
}

impl PanelSide {
    pub fn as_str(self) -> &'static str {
        match self {
            PanelSide::Bottom => "bottom",
            PanelSide::Top => "top",
            PanelSide::Left => "left",
            PanelSide::Right => "right",
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub struct PlacementRequest {
    /// 托盘图标的物理矩形；未知时回退到工作区右下角。
    pub tray: Option<Rect>,
    /// 托盘所在显示器的物理边界。
    pub monitor: Rect,
    /// 同一显示器扣除任务栏后的工作区（物理像素）。
    pub work: Rect,
    /// 期望尺寸（物理像素）。
    pub desired: (i32, i32),
    /// 最小尺寸（物理像素）。
    pub min: (i32, i32),
    /// 面板与托盘之间的间距（物理像素，调用方按 DPI 缩放）。
    pub gap: i32,
    /// 面板与工作区边缘的最小间距（物理像素，调用方按 DPI 缩放）。
    pub margin: i32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Placement {
    pub side: PanelSide,
    pub position: (i32, i32),
    pub size: (i32, i32),
}

/// 依据工作区 / 托盘矩形算出面板应出现的位置与最终尺寸。
///
/// 规则：
/// 1. 用「工作区相对显示器收缩的边」判断任务栏位置；自动隐藏时退化为「离托盘最近的边」；
/// 2. 面板永远放在任务栏的**内侧**，与托盘保持 `gap`（调用方按 DPI 缩放）；
/// 3. 尺寸先受工作区限制，再贴边收敛，保证不越界、不压住任务栏。
pub fn place_panel(req: &PlacementRequest) -> Placement {
    let side = taskbar_side(req.monitor, req.work, req.tray);
    let anchor = req.tray.unwrap_or_else(|| synthetic_anchor(req.work, side));
    let margin = req.margin;
    let gap = req.gap;

    let max_w = (req.work.w - margin * 2).max(1);
    let max_h = (req.work.h - margin * 2).max(1);

    let (avail_w, avail_h) = match side {
        PanelSide::Bottom => (max_w, (anchor.y - req.work.y - gap - margin).max(1)),
        PanelSide::Top => (
            max_w,
            (req.work.bottom() - anchor.bottom() - gap - margin).max(1),
        ),
        PanelSide::Right => ((anchor.x - req.work.x - gap - margin).max(1), max_h),
        PanelSide::Left => (
            (req.work.right() - anchor.right() - gap - margin).max(1),
            max_h,
        ),
    };

    let w = fit_size(req.desired.0, req.min.0, avail_w.min(max_w));
    let h = fit_size(req.desired.1, req.min.1, avail_h.min(max_h));

    let mut x = match side {
        PanelSide::Bottom | PanelSide::Top => anchor.center_x() - w / 2,
        PanelSide::Right => anchor.x - gap - w,
        PanelSide::Left => anchor.right() + gap,
    };
    let mut y = match side {
        PanelSide::Bottom => anchor.y - gap - h,
        PanelSide::Top => anchor.bottom() + gap,
        PanelSide::Right | PanelSide::Left => anchor.center_y() - h / 2,
    };

    let min_x = req.work.x + margin;
    let min_y = req.work.y + margin;
    let max_x = (req.work.right() - margin - w).max(min_x);
    let max_y = (req.work.bottom() - margin - h).max(min_y);
    x = x.clamp(min_x, max_x);
    y = y.clamp(min_y, max_y);

    Placement {
        side,
        position: (x, y),
        size: (w, h),
    }
}

fn fit_size(desired: i32, min: i32, max: i32) -> i32 {
    let max = max.max(1);
    let lo = min.min(max).max(1);
    desired.max(lo).min(max)
}

/// 判断任务栏所在边（面板与托盘菜单共用）。
pub fn taskbar_side(monitor: Rect, work: Rect, tray: Option<Rect>) -> PanelSide {
    let m = monitor;
    let w = work;
    let margins = [
        (PanelSide::Bottom, m.bottom() - w.bottom()),
        (PanelSide::Top, w.y - m.y),
        (PanelSide::Right, m.right() - w.right()),
        (PanelSide::Left, w.x - m.x),
    ];

    let mut best = PanelSide::Bottom;
    let mut best_margin = 0;
    for (side, margin) in margins {
        if margin > best_margin {
            best = side;
            best_margin = margin;
        }
    }
    if best_margin >= 2 {
        return best;
    }

    // 自动隐藏任务栏时 rcWork == rcMonitor，只能靠托盘图标离哪条边最近来判断。
    let Some(tray) = tray else {
        return PanelSide::Bottom;
    };
    let cx = tray.center_x();
    let cy = tray.center_y();
    let d = [
        (PanelSide::Bottom, (m.bottom() - cy).max(0)),
        (PanelSide::Top, (cy - m.y).max(0)),
        (PanelSide::Right, (m.right() - cx).max(0)),
        (PanelSide::Left, (cx - m.x).max(0)),
    ];
    let mut side = PanelSide::Bottom;
    let mut nearest = i32::MAX;
    for (candidate, dist) in d {
        if dist < nearest {
            side = candidate;
            nearest = dist;
        }
    }
    side
}

/// 没有托盘矩形时（例如从托盘菜单打开），把锚点放在工作区的右下角。
fn synthetic_anchor(work: Rect, side: PanelSide) -> Rect {
    match side {
        PanelSide::Bottom => Rect::new(work.right() - 60, work.bottom(), 60, 0),
        PanelSide::Top => Rect::new(work.right() - 60, work.y, 60, 0),
        PanelSide::Right => Rect::new(work.right(), work.bottom() - 60, 0, 60),
        PanelSide::Left => Rect::new(work.x, work.bottom() - 60, 0, 60),
    }
}

/// 拖拽的边角方向。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ResizeDir {
    pub north: bool,
    pub south: bool,
    pub east: bool,
    pub west: bool,
}

impl ResizeDir {
    /// 解析 `n / s / e / w / ne / nw / se / sw`。
    pub fn parse(raw: &str) -> Option<Self> {
        let mut dir = Self {
            north: false,
            south: false,
            east: false,
            west: false,
        };
        for ch in raw.chars() {
            match ch {
                'n' => dir.north = true,
                's' => dir.south = true,
                'e' => dir.east = true,
                'w' => dir.west = true,
                _ => return None,
            }
        }
        (dir.north || dir.south || dir.east || dir.west).then_some(dir)
    }

    /// 页面上应提供的拖拽热区（朝任务栏的一侧不提供，避免把面板拖进任务栏）。
    pub fn grips_for(side: PanelSide) -> &'static [&'static str] {
        match side {
            PanelSide::Bottom => &["n", "w", "e", "nw", "ne"],
            PanelSide::Top => &["s", "w", "e", "sw", "se"],
            PanelSide::Left => &["e", "n", "s", "ne", "se"],
            PanelSide::Right => &["w", "n", "s", "nw", "sw"],
        }
    }
}

/// 从起始矩形出发，按拖拽方向 / 位移算新矩形。
///
/// 关键约束：
/// - 拖 `w` 边时右边缘固定，拖 `n` 边时下边缘固定（也就是任务栏那一侧固定）；
/// - 宽高不小于 `min`，且整体不越出 `work`（留 `margin`）；
/// - 越界时只收缩尺寸，不把锚定边挤走。
pub fn resize_rect(
    start: Rect,
    dir: ResizeDir,
    dx: i32,
    dy: i32,
    work: Rect,
    min: (i32, i32),
    margin: i32,
) -> Rect {
    let right = start.right();
    let bottom = start.bottom();
    let mut w = start.w;
    let mut h = start.h;

    if dir.west {
        w = start.w - dx;
    } else if dir.east {
        w = start.w + dx;
    }
    if dir.north {
        h = start.h - dy;
    } else if dir.south {
        h = start.h + dy;
    }

    let max_w = if dir.west {
        (right - (work.x + margin)).max(1)
    } else {
        (work.right() - margin - start.x).max(1)
    };
    let max_h = if dir.north {
        (bottom - (work.y + margin)).max(1)
    } else {
        (work.bottom() - margin - start.y).max(1)
    };

    w = w.max((min.0.min(max_w)).max(1)).min(max_w);
    h = h.max((min.1.min(max_h)).max(1)).min(max_h);

    let x = if dir.west { right - w } else { start.x };
    let y = if dir.north { bottom - h } else { start.y };

    let min_x = work.x + margin;
    let min_y = work.y + margin;
    Rect::new(
        x.clamp(min_x, (work.right() - margin - w).max(min_x)),
        y.clamp(min_y, (work.bottom() - margin - h).max(min_y)),
        w,
        h,
    )
}

// -------------------- Win32 辅助 --------------------

/// 查询点所在显示器与其工作区（物理像素）。
#[cfg(windows)]
pub fn work_area_at(x: i32, y: i32) -> Option<(Rect, Rect)> {
    use windows_sys::Win32::Foundation::POINT;
    use windows_sys::Win32::Graphics::Gdi::{
        GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromPoint,
    };

    let point = POINT { x, y };
    let monitor = unsafe { MonitorFromPoint(point, MONITOR_DEFAULTTONEAREST) };
    if monitor.is_null() {
        return None;
    }
    let mut info: MONITORINFO = unsafe { std::mem::zeroed() };
    info.cbSize = std::mem::size_of::<MONITORINFO>() as u32;
    if unsafe { GetMonitorInfoW(monitor, &mut info) } == 0 {
        return None;
    }
    let to_rect = |r: windows_sys::Win32::Foundation::RECT| {
        Rect::new(r.left, r.top, r.right - r.left, r.bottom - r.top)
    };
    Some((to_rect(info.rcMonitor), to_rect(info.rcWork)))
}

/// 主显示器工作区（托盘菜单首次打开、还没有托盘矩形时的兜底）。
#[cfg(windows)]
pub fn primary_work_area() -> Option<(Rect, Rect)> {
    use windows_sys::Win32::Foundation::RECT;
    use windows_sys::Win32::UI::WindowsAndMessaging::{SPI_GETWORKAREA, SystemParametersInfoW};

    let mut work: RECT = unsafe { std::mem::zeroed() };
    let ok = unsafe { SystemParametersInfoW(SPI_GETWORKAREA, 0, &mut work as *mut _ as *mut _, 0) };
    if ok == 0 {
        return None;
    }
    let work = Rect::new(
        work.left,
        work.top,
        work.right - work.left,
        work.bottom - work.top,
    );
    // 主显示器的 rcMonitor 可以通过工作区反推不了；用 GetMonitorInfo 再查一次。
    work_area_at(work.center_x(), work.center_y()).map(|(monitor, _)| (monitor, work))
}

/// 把无边框窗口的客户区强制扩展到整个窗口。
///
/// tao 0.37 创建 `decorations(false)` 窗口时仍会先带一圈非客户区（WS_CAPTION 的边框度量），
/// 其 `WM_NCCALCSIZE` 在 `wParam == 0` 分支不会改写客户区，导致：
/// 外框 800px、客户区只有 774px，页面上贴边的拖拽热区会落在不可点击的边框里，
/// 并且每次 `SetWindowPos` 用外框尺寸摆放都会让内容再缩一圈。
///
/// 这里用 `SetWindowSubclass` 补一条更明确的规则：客户区 = 窗口矩形。
#[cfg(windows)]
pub fn install_borderless_client(hwnd: isize) {
    use windows_sys::Win32::UI::Shell::SetWindowSubclass;
    /// "XShL" 作为 subclass id，避免与 wry / tao 的内部 id 冲突。
    const SUBCLASS_ID: usize = 0x5853_684C;
    unsafe {
        SetWindowSubclass(
            hwnd as *mut core::ffi::c_void,
            Some(borderless_subclass),
            SUBCLASS_ID,
            0,
        );
    }
}

#[cfg(windows)]
unsafe extern "system" fn borderless_subclass(
    hwnd: *mut core::ffi::c_void,
    msg: u32,
    wparam: usize,
    lparam: isize,
    _id: usize,
    _data: usize,
) -> isize {
    use windows_sys::Win32::UI::Shell::DefSubclassProc;
    use windows_sys::Win32::UI::WindowsAndMessaging::WM_NCCALCSIZE;

    if msg == WM_NCCALCSIZE && wparam != 0 {
        // wParam == TRUE 时 `rgrc[0]` 初值就是窗口矩形；返回 0 即「客户区 = 窗口矩形」。
        // 不能再读 GetWindowRect（此时它可能还是旧尺寸），否则客户区会比窗口还大。
        return 0;
    }

    unsafe { DefSubclassProc(hwnd, msg, wparam, lparam) }
}

/// 一次性设置窗口位置 + 尺寸（避免先 resize 再 move 的闪烁）。
#[cfg(windows)]
pub fn set_window_rect(hwnd: isize, rect: Rect) {
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        SWP_FRAMECHANGED, SWP_NOACTIVATE, SWP_NOZORDER, SetWindowPos,
    };
    unsafe {
        SetWindowPos(
            hwnd as *mut core::ffi::c_void,
            std::ptr::null_mut(),
            rect.x,
            rect.y,
            rect.w,
            rect.h,
            SWP_NOACTIVATE | SWP_NOZORDER | SWP_FRAMECHANGED,
        );
    }
}

/// Windows 11 的 DWM 圆角；Windows 10 上该调用返回错误，忽略即可。
#[cfg(windows)]
pub fn apply_round_corners(hwnd: isize) {
    use windows_sys::Win32::Graphics::Dwm::{
        DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_ROUND, DwmSetWindowAttribute,
    };
    let preference: i32 = DWMWCP_ROUND;
    unsafe {
        DwmSetWindowAttribute(
            hwnd as *mut core::ffi::c_void,
            DWMWA_WINDOW_CORNER_PREFERENCE as u32,
            &preference as *const _ as *const core::ffi::c_void,
            std::mem::size_of::<i32>() as u32,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn monitor() -> Rect {
        Rect::new(0, 0, 1920, 1080)
    }

    fn req(tray: Option<Rect>, work: Rect, desired: (i32, i32)) -> PlacementRequest {
        PlacementRequest {
            tray,
            monitor: monitor(),
            work,
            desired,
            min: (320, 360),
            gap: PANEL_GAP,
            margin: SCREEN_MARGIN,
        }
    }

    #[test]
    fn bottom_taskbar_opens_above_tray_inside_work_area() {
        let work = Rect::new(0, 0, 1920, 1032);
        let tray = Rect::new(1840, 1044, 24, 24);
        let p = place_panel(&req(Some(tray), work, (400, 580)));
        assert_eq!(p.side, PanelSide::Bottom);
        assert_eq!(p.size, (400, 580));
        let panel = Rect::new(p.position.0, p.position.1, p.size.0, p.size.1);
        assert!(panel.bottom() <= tray.y, "面板不能压住任务栏");
        assert!(panel.y >= work.y);
        assert!(panel.right() <= work.right());
        assert!(panel.x >= work.x);
        assert!(!panel.intersects(tray));
    }

    #[test]
    fn right_taskbar_opens_left_of_tray() {
        let work = Rect::new(0, 0, 1872, 1080);
        let tray = Rect::new(1884, 980, 24, 24);
        let p = place_panel(&req(Some(tray), work, (400, 580)));
        assert_eq!(p.side, PanelSide::Right);
        let panel = Rect::new(p.position.0, p.position.1, p.size.0, p.size.1);
        assert!(
            panel.right() <= tray.x,
            "面板必须完全在托盘左侧，不能被任务栏遮挡"
        );
        assert!(panel.right() <= work.right());
        assert!(panel.y >= work.y && panel.bottom() <= work.bottom());
    }

    #[test]
    fn top_taskbar_opens_below_tray() {
        let work = Rect::new(0, 48, 1920, 1032);
        let tray = Rect::new(1840, 56, 24, 24);
        let p = place_panel(&req(Some(tray), work, (400, 580)));
        assert_eq!(p.side, PanelSide::Top);
        let panel = Rect::new(p.position.0, p.position.1, p.size.0, p.size.1);
        assert!(panel.y >= tray.bottom(), "面板必须完全在托盘下方");
        assert!(panel.bottom() <= work.bottom());
    }

    #[test]
    fn left_taskbar_opens_right_of_tray() {
        let work = Rect::new(48, 0, 1872, 1080);
        let tray = Rect::new(56, 980, 24, 24);
        let p = place_panel(&req(Some(tray), work, (400, 580)));
        assert_eq!(p.side, PanelSide::Left);
        let panel = Rect::new(p.position.0, p.position.1, p.size.0, p.size.1);
        assert!(panel.x >= tray.right(), "面板必须完全在托盘右侧");
        assert!(panel.right() <= work.right());
    }

    #[test]
    fn oversized_panel_is_clamped_to_work_area() {
        let work = Rect::new(0, 0, 800, 552);
        let tray = Rect::new(760, 564, 24, 24);
        let p = place_panel(&PlacementRequest {
            tray: Some(tray),
            monitor: Rect::new(0, 0, 800, 600),
            work,
            desired: (1600, 1600),
            min: (320, 360),
            gap: PANEL_GAP,
            margin: SCREEN_MARGIN,
        });
        assert_eq!(p.side, PanelSide::Bottom);
        assert_eq!(p.size.0, work.w - SCREEN_MARGIN * 2);
        assert_eq!(p.size.1, work.h - SCREEN_MARGIN * 2);
        let panel = Rect::new(p.position.0, p.position.1, p.size.0, p.size.1);
        assert!(panel.x >= SCREEN_MARGIN);
        assert!(panel.y >= SCREEN_MARGIN);
        assert!(panel.right() <= work.right() - SCREEN_MARGIN);
        assert!(panel.bottom() <= work.bottom() - SCREEN_MARGIN);
    }

    #[test]
    fn autohide_taskbar_uses_nearest_screen_edge() {
        // 自动隐藏：rcWork 与 rcMonitor 相同，只能看托盘图标离哪边近。
        let work = monitor();
        let tray = Rect::new(1872, 700, 24, 24); // 贴着右边缘
        let p = place_panel(&req(Some(tray), work, (400, 580)));
        assert_eq!(p.side, PanelSide::Right);
        assert!(p.position.0 + p.size.0 <= tray.x);
    }

    #[test]
    fn missing_tray_falls_back_to_work_area_corner() {
        let work = Rect::new(0, 0, 1920, 1032);
        let p = place_panel(&req(None, work, (400, 580)));
        assert_eq!(p.side, PanelSide::Bottom);
        assert!(p.position.1 + p.size.1 <= work.bottom() - SCREEN_MARGIN);
        assert!(p.position.0 + p.size.0 <= work.right() - SCREEN_MARGIN);
    }

    #[test]
    fn hi_dpi_coordinates_stay_inside() {
        // 150% 缩放：物理工作区 2880×1572，托盘图标物理尺寸 36px。
        let work = Rect::new(0, 0, 2880, 1572);
        let tray = Rect::new(2800, 1580, 36, 36);
        let p = place_panel(&PlacementRequest {
            tray: Some(tray),
            monitor: Rect::new(0, 0, 2880, 1620),
            work,
            desired: (600, 870),
            min: (480, 540),
            gap: 12,
            margin: 12,
        });
        let panel = Rect::new(p.position.0, p.position.1, p.size.0, p.size.1);
        assert_eq!(p.size, (600, 870));
        assert!(panel.y >= 0 && panel.bottom() <= work.bottom());
    }

    #[test]
    fn resize_from_west_keeps_right_edge() {
        let start = Rect::new(500, 100, 400, 580);
        let work = Rect::new(0, 0, 1920, 1032);
        let dir = ResizeDir::parse("w").unwrap();
        let out = resize_rect(start, dir, 60, 0, work, (320, 360), SCREEN_MARGIN);
        assert_eq!(out.right(), start.right());
        assert_eq!(out.w, 340);
        assert_eq!(out.x, 560);

        // 反向拖动则变宽，右边缘仍然固定。
        let out = resize_rect(start, dir, -60, 0, work, (320, 360), SCREEN_MARGIN);
        assert_eq!(out.right(), start.right());
        assert_eq!(out.w, 460);
        assert_eq!(out.x, 440);
    }

    #[test]
    fn resize_from_north_keeps_bottom_edge() {
        let start = Rect::new(500, 400, 400, 580);
        let work = Rect::new(0, 0, 1920, 1032);
        let dir = ResizeDir::parse("n").unwrap();
        let out = resize_rect(start, dir, 0, -40, work, (320, 360), SCREEN_MARGIN);
        assert_eq!(out.bottom(), start.bottom());
        assert_eq!(out.h, 620);
    }

    #[test]
    fn resize_respects_min_size_and_work_area() {
        let start = Rect::new(8, 8, 400, 580);
        let work = Rect::new(0, 0, 800, 600);
        let dir = ResizeDir::parse("se").unwrap();
        let out = resize_rect(start, dir, -9999, -9999, work, (320, 360), SCREEN_MARGIN);
        assert_eq!((out.w, out.h), (320, 360));

        let dir = ResizeDir::parse("e").unwrap();
        let out = resize_rect(start, dir, 9999, 0, work, (320, 360), SCREEN_MARGIN);
        assert_eq!(out.right(), work.right() - SCREEN_MARGIN);
    }

    #[test]
    fn resize_dir_parsing_is_strict() {
        for raw in ["n", "s", "e", "w", "ne", "nw", "se", "sw"] {
            let d = ResizeDir::parse(raw).expect(raw);
            assert!(d.north || d.south || d.east || d.west);
        }
        assert!(ResizeDir::parse("").is_none());
        assert!(ResizeDir::parse("x").is_none());
    }

    #[test]
    fn grips_exclude_the_taskbar_side() {
        assert!(!ResizeDir::grips_for(PanelSide::Bottom).contains(&"s"));
        assert!(!ResizeDir::grips_for(PanelSide::Top).contains(&"n"));
        assert!(!ResizeDir::grips_for(PanelSide::Left).contains(&"w"));
        assert!(!ResizeDir::grips_for(PanelSide::Right).contains(&"e"));
        for side in [
            PanelSide::Bottom,
            PanelSide::Top,
            PanelSide::Left,
            PanelSide::Right,
        ] {
            for grip in ResizeDir::grips_for(side) {
                assert!(ResizeDir::parse(grip).is_some(), "{side:?} {grip}");
            }
        }
    }

    #[test]
    fn rect_contains_and_intersects() {
        let r = Rect::new(10, 10, 100, 100);
        assert!(r.contains_point(10, 10));
        assert!(r.contains_point(109, 109));
        assert!(!r.contains_point(110, 110));
        assert!(r.intersects(Rect::new(50, 50, 100, 100)));
        assert!(!r.intersects(Rect::new(110, 10, 10, 10)));
    }
}
