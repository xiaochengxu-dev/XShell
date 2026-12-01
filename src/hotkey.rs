//! 全局快捷键（R10）：`RegisterHotKey` + `WM_HOTKEY`。
//!
//! 契约见 `docs/xshell-v0.2-能力契约.md` §12，设计见 `docs/xshell-快捷键设计.md`。
//!
//! 为什么不用键盘钩子：`RegisterHotKey` 是系统**合作式**机制，只拿声明过的组合、不吞其它输入、
//! 不需要管理员，也不会被安全软件当成键盘记录器。
//!
//! 约束：
//! - 注册/注销必须发生在**事件循环线程**（`WM_HOTKEY` 只投递给注册它的线程）；
//! - `MOD_NOREPEAT` 必带，否则按住键会按系统重复率刷事件；
//! - 被占用时系统只返回失败（`ERROR_HOTKEY_ALREADY_REGISTERED`），没有抢占手段 → `ECONFLICT`。

use std::collections::HashMap;
use std::sync::OnceLock;

use crate::model::HotkeyBinding;

/// 壳自留的安全快捷键：切换浮层点击穿透（逃生舱，不可被 App 绑走）。
pub const SHELL_SAFETY_ACCELERATOR: &str = "Ctrl+Alt+L";
/// 壳自留热键的固定 id（App 的 id 从 `ID_BASE` 起分配）。
pub const SHELL_SAFETY_ID: i32 = 0x0001;
/// App 热键 id 起点。
const ID_BASE: i32 = 0x1000;

/// `ERROR_HOTKEY_ALREADY_REGISTERED`
const ERR_HOTKEY_TAKEN: i32 = 1409;

/// 一个已注册的绑定（壳内路由信息）。
#[derive(Debug, Clone)]
pub struct Active {
    pub binding_id: String,
    pub app_id: String,
    pub accelerator: String,
    pub action: String,
}

#[derive(Debug, Clone)]
pub struct HotkeyError {
    pub conflict: bool,
    pub msg: String,
}

impl HotkeyError {
    fn invalid(msg: impl Into<String>) -> Self {
        Self {
            conflict: false,
            msg: msg.into(),
        }
    }
    fn conflict(acc: &str) -> Self {
        Self {
            conflict: true,
            msg: format!("快捷键已被占用: {acc}"),
        }
    }
    fn io(e: std::io::Error) -> Self {
        Self {
            conflict: false,
            msg: format!("注册快捷键失败: {e}"),
        }
    }
}

/// 解析后的组合。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Accelerator {
    pub ctrl: bool,
    pub alt: bool,
    pub shift: bool,
    /// Win32 虚拟键码（`VIRTUAL_KEY`）。
    pub vk: u16,
}

impl Accelerator {
    /// 归一化写法：`Ctrl→Alt→Shift` 固定顺序，键名用规范大小写。
    pub fn canonical(&self) -> String {
        let mut parts: Vec<String> = Vec::new();
        if self.ctrl {
            parts.push("Ctrl".to_string());
        }
        if self.alt {
            parts.push("Alt".to_string());
        }
        if self.shift {
            parts.push("Shift".to_string());
        }
        parts.push(vk_name(self.vk));
        parts.join("+")
    }

    fn modifiers(&self) -> u32 {
        use windows_sys::Win32::UI::Input::KeyboardAndMouse::{MOD_ALT, MOD_CONTROL, MOD_SHIFT};
        let mut m = 0u32;
        if self.ctrl {
            m |= MOD_CONTROL;
        }
        if self.alt {
            m |= MOD_ALT;
        }
        if self.shift {
            m |= MOD_SHIFT;
        }
        m
    }
}

/// 解析 `accelerator`（契约 §4.1）。拒绝裸键、Win 键、系统保留组合。
pub fn parse_accelerator(raw: &str) -> Result<Accelerator, HotkeyError> {
    let raw = raw.trim();
    if raw.is_empty() {
        return Err(HotkeyError::invalid("accelerator 不能为空"));
    }
    let mut ctrl = false;
    let mut alt = false;
    let mut shift = false;
    let mut key: Option<&str> = None;

    for part in raw.split('+').map(str::trim) {
        if part.is_empty() {
            return Err(HotkeyError::invalid("accelerator 含空段"));
        }
        match part.to_ascii_lowercase().as_str() {
            "ctrl" | "control" => ctrl = true,
            "alt" => alt = true,
            "shift" => shift = true,
            "win" | "meta" | "super" => {
                return Err(HotkeyError::invalid(
                    "不支持 Win 键（系统保留，RegisterHotKey 不收）",
                ));
            }
            _ => {
                if key.is_some() {
                    return Err(HotkeyError::invalid("一个组合只能有一个非修饰键"));
                }
                key = Some(part);
            }
        }
    }
    let Some(key) = key else {
        return Err(HotkeyError::invalid(
            "缺少按键（Ctrl+Alt 不能单独作为快捷键）",
        ));
    };
    let vk = vk_code(key).ok_or_else(|| HotkeyError::invalid(format!("不支持的按键: {key}")))?;
    if !ctrl && !alt && !shift {
        return Err(HotkeyError::invalid(
            "必须至少带一个修饰键（裸键会吞掉全局输入）",
        ));
    }
    let acc = Accelerator {
        ctrl,
        alt,
        shift,
        vk,
    };
    if is_reserved(&acc) {
        return Err(HotkeyError::invalid(format!(
            "系统保留组合，不能注册: {}",
            acc.canonical()
        )));
    }
    Ok(acc)
}

/// 系统/输入法保留组合（注册前就挡住，给出明确原因）。
fn is_reserved(acc: &Accelerator) -> bool {
    use windows_sys::Win32::UI::Input::KeyboardAndMouse as vk;
    let only = |ctrl: bool, alt: bool, shift: bool, code: u16| {
        acc.ctrl == ctrl && acc.alt == alt && acc.shift == shift && acc.vk == code
    };
    // Alt+Tab / Alt+F4 / Alt+Space
    if acc.alt && !acc.ctrl && !acc.shift && matches!(acc.vk, vk::VK_TAB | vk::VK_F4 | vk::VK_SPACE)
    {
        return true;
    }
    // Ctrl+Esc / Ctrl+Shift+Esc
    if acc.ctrl && !acc.alt && acc.vk == vk::VK_ESCAPE {
        return true;
    }
    // Ctrl+Alt+Del
    if only(true, true, false, vk::VK_DELETE) {
        return true;
    }
    // 输入法：Ctrl+Space / Shift+Space / Ctrl+Shift 类
    if acc.ctrl && !acc.alt && !acc.shift && acc.vk == vk::VK_SPACE {
        return true;
    }
    if acc.shift && !acc.ctrl && !acc.alt && acc.vk == vk::VK_SPACE {
        return true;
    }
    false
}

fn vk_code(key: &str) -> Option<u16> {
    use windows_sys::Win32::UI::Input::KeyboardAndMouse as vk;
    let upper = key.to_ascii_uppercase();
    if upper.len() == 1 {
        let c = upper.as_bytes()[0];
        if c.is_ascii_alphabetic() || c.is_ascii_digit() {
            return Some(c as u16);
        }
        return match c {
            b',' => Some(0xBC), // VK_OEM_COMMA
            b'.' => Some(0xBE), // VK_OEM_PERIOD
            b'/' => Some(0xBF), // VK_OEM_2
            b';' => Some(0xBA), // VK_OEM_1
            b'-' => Some(0xBD), // VK_OEM_MINUS
            b'=' => Some(0xBB), // VK_OEM_PLUS
            _ => None,
        };
    }
    if let Some(num) = upper.strip_prefix('F').and_then(|n| n.parse::<u32>().ok()) {
        if (1..=24).contains(&num) {
            return Some(vk::VK_F1 + (num as u16) - 1);
        }
        return None;
    }
    let code = match upper.as_str() {
        "SPACE" => vk::VK_SPACE,
        "TAB" => vk::VK_TAB,
        "ESCAPE" | "ESC" => vk::VK_ESCAPE,
        "LEFT" => vk::VK_LEFT,
        "RIGHT" => vk::VK_RIGHT,
        "UP" => vk::VK_UP,
        "DOWN" => vk::VK_DOWN,
        "HOME" => vk::VK_HOME,
        "END" => vk::VK_END,
        "PAGEUP" | "PGUP" => vk::VK_PRIOR,
        "PAGEDOWN" | "PGDN" => vk::VK_NEXT,
        "INSERT" | "INS" => vk::VK_INSERT,
        "DELETE" | "DEL" => vk::VK_DELETE,
        "COMMA" => 0xBC,
        "PERIOD" => 0xBE,
        "SLASH" => 0xBF,
        "SEMICOLON" => 0xBA,
        "MINUS" => 0xBD,
        "EQUAL" => 0xBB,
        _ => return None,
    };
    Some(code)
}

fn vk_name(vk: u16) -> String {
    if (0x41..=0x5A).contains(&vk) {
        return ((vk as u8) as char).to_string();
    }
    if (0x30..=0x39).contains(&vk) {
        return ((vk as u8) as char).to_string();
    }
    if (0x70..=0x87).contains(&vk) {
        return format!("F{}", vk - 0x70 + 1);
    }
    match vk {
        0x20 => "Space".into(),
        0x09 => "Tab".into(),
        0x1B => "Escape".into(),
        0x25 => "Left".into(),
        0x26 => "Up".into(),
        0x27 => "Right".into(),
        0x28 => "Down".into(),
        0x24 => "Home".into(),
        0x23 => "End".into(),
        0x21 => "PageUp".into(),
        0x22 => "PageDown".into(),
        0x2D => "Insert".into(),
        0x2E => "Delete".into(),
        0xBC => "Comma".into(),
        0xBE => "Period".into(),
        0xBF => "Slash".into(),
        0xBA => "Semicolon".into(),
        0xBD => "Minus".into(),
        0xBB => "Equal".into(),
        other => format!("VK{other:#04X}"),
    }
}

// ---------------------------------------------------------------- 注册表

pub struct HotkeyManager {
    next_id: i32,
    active: HashMap<i32, Active>,
}

impl Default for HotkeyManager {
    fn default() -> Self {
        Self::new()
    }
}

impl HotkeyManager {
    pub fn new() -> Self {
        Self {
            next_id: ID_BASE,
            active: HashMap::new(),
        }
    }

    /// 注册一条 App 绑定。失败返回 `ECONFLICT` / `EINVAL` 语义的错误。
    pub fn register(&mut self, b: &HotkeyBinding) -> Result<(), HotkeyError> {
        let acc = parse_accelerator(&b.accelerator)?;
        if acc.canonical() == SHELL_SAFETY_ACCELERATOR {
            return Err(HotkeyError::invalid(format!(
                "{SHELL_SAFETY_ACCELERATOR} 是壳保留的穿透逃生快捷键，不能绑定"
            )));
        }
        let id = self.next_id;
        self.next_id += 1;
        register_hotkey(id, &acc).map_err(|e| {
            if e.conflict {
                HotkeyError::conflict(&acc.canonical())
            } else {
                e
            }
        })?;
        self.active.insert(
            id,
            Active {
                binding_id: b.binding_id.clone(),
                app_id: b.app_id.clone(),
                accelerator: acc.canonical(),
                action: b.action.clone(),
            },
        );
        Ok(())
    }

    /// 注销某个 App 的全部热键（App 全部窗口关闭 / 权限被撤销时调用）。
    pub fn unregister_app(&mut self, app_id: &str) {
        let ids: Vec<i32> = self
            .active
            .iter()
            .filter(|(_, a)| a.app_id == app_id)
            .map(|(id, _)| *id)
            .collect();
        for id in ids {
            unregister_hotkey(id);
            self.active.remove(&id);
        }
    }

    pub fn unregister_binding(&mut self, binding_id: &str) {
        let ids: Vec<i32> = self
            .active
            .iter()
            .filter(|(_, a)| a.binding_id == binding_id)
            .map(|(id, _)| *id)
            .collect();
        for id in ids {
            unregister_hotkey(id);
            self.active.remove(&id);
        }
    }

    /// `WM_HOTKEY` → 路由信息。壳自留键（`SHELL_SAFETY_ID`）不在这里。
    pub fn fire(&self, id: i32) -> Option<Active> {
        self.active.get(&id).cloned()
    }

    pub fn is_registered(&self, binding_id: &str) -> bool {
        self.active.values().any(|a| a.binding_id == binding_id)
    }

    /// 冲突检测：同 app 同 accelerator 是否已由**另一条**绑定占着。
    pub fn duplicate_accelerator(
        &self,
        app_id: &str,
        accelerator: &str,
        except_binding: Option<&str>,
    ) -> Option<String> {
        self.active
            .values()
            .find(|a| {
                a.app_id == app_id
                    && a.accelerator.eq_ignore_ascii_case(accelerator)
                    && Some(a.binding_id.as_str()) != except_binding
            })
            .map(|a| a.binding_id.clone())
    }
}

// ---------------------------------------------------------------- Win32

fn register_hotkey(id: i32, acc: &Accelerator) -> Result<(), HotkeyError> {
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::{MOD_NOREPEAT, RegisterHotKey};

    // MOD_NOREPEAT：按住不重复触发（否则 ev 通道会被刷满）。
    let mods = acc.modifiers() | MOD_NOREPEAT;
    let ok = unsafe { RegisterHotKey(std::ptr::null_mut(), id, mods, acc.vk as u32) };
    if ok == 0 {
        let err = std::io::Error::last_os_error();
        return Err(match err.raw_os_error() {
            Some(ERR_HOTKEY_TAKEN) => HotkeyError {
                conflict: true,
                msg: err.to_string(),
            },
            _ => HotkeyError::io(err),
        });
    }
    Ok(())
}

fn unregister_hotkey(id: i32) {
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::UnregisterHotKey;
    unsafe {
        UnregisterHotKey(std::ptr::null_mut(), id);
    }
}

/// 注册壳自留的安全快捷键（`Ctrl+Alt+L`）。失败只告警——面板/托盘还有两条收回路径。
pub fn register_safety() -> bool {
    match parse_accelerator(SHELL_SAFETY_ACCELERATOR) {
        Ok(acc) => register_hotkey(SHELL_SAFETY_ID, &acc).is_ok(),
        Err(_) => false,
    }
}

pub fn unregister_safety() {
    unregister_hotkey(SHELL_SAFETY_ID);
}

// ---------------------------------------------------------------- 消息钩子

type FireFn = Box<dyn Fn(i32) + Send + Sync>;

static FIRE: OnceLock<FireFn> = OnceLock::new();

/// 安装「热键 id → 事件循环」的转发函数（在 `create_proxy()` 之后调用一次）。
pub fn set_fire_handler(f: impl Fn(i32) + Send + Sync + 'static) {
    let _ = FIRE.set(Box::new(f));
}

/// tao 的 `with_msg_hook` 回调：只识别 `WM_HOTKEY`，转成 `UserEvent` 后吞掉消息。
pub fn msg_hook(msg: *const core::ffi::c_void) -> bool {
    use windows_sys::Win32::UI::WindowsAndMessaging::{MSG, WM_HOTKEY};
    if msg.is_null() {
        return false;
    }
    let msg = unsafe { &*(msg as *const MSG) };
    if msg.message != WM_HOTKEY {
        return false;
    }
    let id = msg.wParam as i32;
    if let Some(fire) = FIRE.get() {
        fire(id);
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_and_normalizes_ordering() {
        assert_eq!(
            parse_accelerator("alt+ctrl+space").unwrap().canonical(),
            "Ctrl+Alt+Space"
        );
        assert_eq!(
            parse_accelerator("Shift+Ctrl+N").unwrap().canonical(),
            "Ctrl+Shift+N"
        );
        assert_eq!(
            parse_accelerator("Ctrl+-").unwrap().canonical(),
            "Ctrl+Minus"
        );
    }

    #[test]
    fn rejects_naked_win_and_reserved() {
        assert!(parse_accelerator("Space").is_err());
        assert!(parse_accelerator("Shift").is_err());
        assert!(parse_accelerator("Win+X").is_err());
        assert!(parse_accelerator("Alt+Tab").is_err());
        assert!(parse_accelerator("Alt+F4").is_err());
        assert!(parse_accelerator("Ctrl+Alt+Delete").is_err());
        assert!(parse_accelerator("Ctrl+Space").is_err());
        assert!(parse_accelerator("Ctrl+").is_err());
        assert!(parse_accelerator("Ctrl+Alt+N+O").is_err());
        assert!(parse_accelerator("Ctrl+Alt+NotAKey").is_err());
    }

    #[test]
    fn f_keys_and_arrows() {
        assert_eq!(parse_accelerator("Ctrl+F1").unwrap().vk, 0x70);
        assert_eq!(parse_accelerator("Ctrl+F24").unwrap().vk, 0x87);
        assert!(parse_accelerator("Ctrl+F25").is_err());
        assert_eq!(parse_accelerator("Ctrl+Alt+Left").unwrap().vk, 0x25);
        assert!(parse_accelerator("Ctrl+Alt+PageUp").is_ok());
        assert!(parse_accelerator("Ctrl+Alt+PageDown").is_ok());
        assert!(parse_accelerator("Ctrl+Alt+Space").is_ok());
    }

    #[test]
    fn shell_safety_combo_parses() {
        assert_eq!(
            parse_accelerator(SHELL_SAFETY_ACCELERATOR)
                .unwrap()
                .canonical(),
            SHELL_SAFETY_ACCELERATOR
        );
    }
}
