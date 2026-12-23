//! 按键名称映射、触发键解析、替换序列解析与发送
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;
use windows::Win32::Foundation::POINT;
use windows::Win32::Graphics::Gdi::{GetDC, GetPixel, ReleaseDC};
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::WindowsAndMessaging::{GetCursorPos, SetCursorPos};

pub const MOD_CTRL: u32 = 1;
pub const MOD_ALT: u32 = 2;
pub const MOD_SHIFT: u32 = 4;
pub const MOD_WIN: u32 = 8;
pub const ALL_MODS: u32 = MOD_CTRL | MOD_ALT | MOD_SHIFT | MOD_WIN;

const VK_LCONTROL: u16 = 0xA2;
const VK_LMENU: u16 = 0xA4;
const VK_LSHIFT: u16 = 0xA0;

/// 修饰键 -> 修饰位；非修饰键返回 None
pub fn modifier_bit(vk: u16) -> Option<u32> {
    match vk {
        0x11 | 0xA2 | 0xA3 => Some(MOD_CTRL),
        0x12 | 0xA4 | 0xA5 => Some(MOD_ALT),
        0x10 | 0xA0 | 0xA1 => Some(MOD_SHIFT),
        0x5B | 0x5C => Some(MOD_WIN),
        _ => None,
    }
}

const KEY_NAMES: &[(u16, &str)] = &[
    (0x08, "Backspace"),
    (0x09, "Tab"),
    (0x0D, "Enter"),
    (0x13, "Pause"),
    (0x14, "CapsLock"),
    (0x1B, "Esc"),
    (0x20, "Space"),
    (0x21, "PageUp"),
    (0x22, "PageDown"),
    (0x23, "End"),
    (0x24, "Home"),
    (0x25, "Left"),
    (0x26, "Up"),
    (0x27, "Right"),
    (0x28, "Down"),
    (0x2C, "PrintScreen"),
    (0x2D, "Insert"),
    (0x2E, "Delete"),
    (0x5D, "Menu"),
    (0x60, "Num0"),
    (0x61, "Num1"),
    (0x62, "Num2"),
    (0x63, "Num3"),
    (0x64, "Num4"),
    (0x65, "Num5"),
    (0x66, "Num6"),
    (0x67, "Num7"),
    (0x68, "Num8"),
    (0x69, "Num9"),
    (0x6A, "Num*"),
    (0x6B, "Num+"),
    (0x6D, "Num-"),
    (0x6E, "Num."),
    (0x6F, "Num/"),
    (0x90, "NumLock"),
    (0x91, "ScrollLock"),
    (0xBA, ";"),
    (0xBB, "="),
    (0xBC, ","),
    (0xBD, "-"),
    (0xBE, "."),
    (0xBF, "/"),
    (0xC0, "`"),
    (0xDB, "["),
    (0xDC, "\\"),
    (0xDD, "]"),
    (0xDE, "'"),
];

pub fn vk_name(vk: u16) -> Option<String> {
    if (0x41..=0x5A).contains(&vk) {
        return Some(((vk as u8) as char).to_string());
    }
    if (0x30..=0x39).contains(&vk) {
        return Some(((vk as u8) as char).to_string());
    }
    if (0x70..=0x87).contains(&vk) {
        return Some(format!("F{}", vk - 0x70 + 1));
    }
    KEY_NAMES.iter().find(|(k, _)| *k == vk).map(|(_, n)| n.to_string())
}

pub fn name_to_vk(name: &str) -> Option<u16> {
    let n = name.trim();
    if n.is_empty() {
        return None;
    }
    let up = n.to_ascii_uppercase();
    if let Some(hex) = up.strip_prefix("VK_") {
        return u16::from_str_radix(hex, 16).ok();
    }
    if up.len() == 1 {
        let c = up.as_bytes()[0];
        if c.is_ascii_uppercase() || c.is_ascii_digit() {
            return Some(c as u16);
        }
    }
    if let Some(rest) = up.strip_prefix('F') {
        if let Ok(num) = rest.parse::<u16>() {
            if (1..=24).contains(&num) {
                return Some(0x70 + num - 1);
            }
        }
    }
    let alias = match up.as_str() {
        "RETURN" => "ENTER",
        "ESCAPE" => "ESC",
        "DEL" => "DELETE",
        "INS" => "INSERT",
        "PGUP" => "PAGEUP",
        "PGDN" => "PAGEDOWN",
        "CONTROL" => "CTRL",
        "WIN" | "WINDOWS" | "SUPER" => "LWIN",
        "SPACEBAR" => "SPACE",
        _ => up.as_str(),
    };
    KEY_NAMES
        .iter()
        .find(|(_, n)| n.eq_ignore_ascii_case(alias))
        .map(|(k, _)| *k)
}

pub fn mouse_name(btn: u8) -> &'static str {
    match btn {
        1 => "Mouse Left",
        2 => "Mouse Right",
        3 => "Mouse Middle",
        4 => "Mouse X1",
        5 => "Mouse X2",
        _ => "Mouse",
    }
}

/// 触发键：键盘组合键 / 鼠标按键 / 滚轮
#[derive(Clone, Debug, PartialEq)]
pub enum Trigger {
    Key { vk: u16, mods: u32 },
    Mouse(u8),
    Wheel(i8),
}

impl Trigger {
    pub fn matches_key(&self, vk: u16, mods: u32) -> bool {
        match self {
            Trigger::Key { vk: tvk, mods: tmods } => *tvk == vk && (mods & ALL_MODS) == *tmods,
            _ => false,
        }
    }
    pub fn matches_mouse(&self, btn: u8) -> bool {
        matches!(self, Trigger::Mouse(b) if *b == btn)
    }
    pub fn matches_wheel(&self, dir: i8) -> bool {
        matches!(self, Trigger::Wheel(d) if *d == dir)
    }
}

/// 把用户输入的触发键文本解析为 Trigger
pub fn parse_trigger(s: &str) -> Option<Trigger> {
    let t = s.trim();
    if t.is_empty() {
        return None;
    }
    match t.to_ascii_lowercase().as_str() {
        "mouse left" | "mouseleft" | "lbutton" => return Some(Trigger::Mouse(1)),
        "mouse right" | "mouseright" | "rbutton" => return Some(Trigger::Mouse(2)),
        "mouse middle" | "mousemiddle" | "mbutton" => return Some(Trigger::Mouse(3)),
        "mouse x1" | "mousex1" | "xbutton1" => return Some(Trigger::Mouse(4)),
        "mouse x2" | "mousex2" | "xbutton2" => return Some(Trigger::Mouse(5)),
        "wheel up" | "wheelup" => return Some(Trigger::Wheel(1)),
        "wheel down" | "wheeldown" => return Some(Trigger::Wheel(-1)),
        _ => {}
    }
    let parts: Vec<&str> = t.split('+').map(|p| p.trim()).collect();
    let mut mods = 0u32;
    for p in &parts[..parts.len() - 1] {
        match p.to_ascii_lowercase().as_str() {
            "ctrl" | "control" => mods |= MOD_CTRL,
            "alt" => mods |= MOD_ALT,
            "shift" => mods |= MOD_SHIFT,
            "win" => mods |= MOD_WIN,
            _ => return None,
        }
    }
    let vk = name_to_vk(parts[parts.len() - 1])?;
    if modifier_bit(vk).is_some() {
        return None; // 不支持单个修饰键作为触发键
    }
    Some(Trigger::Key { vk, mods })
}

/// 捕获到的键盘按键 -> 规范文本（如 Ctrl+Q）
pub fn capture_key_name(vk: u16, mods: u32) -> String {
    let mut s = String::new();
    if mods & MOD_CTRL != 0 {
        s.push_str("Ctrl+");
    }
    if mods & MOD_ALT != 0 {
        s.push_str("Alt+");
    }
    if mods & MOD_SHIFT != 0 {
        s.push_str("Shift+");
    }
    if mods & MOD_WIN != 0 {
        s.push_str("Win+");
    }
    match vk_name(vk) {
        Some(n) => s.push_str(&n),
        None => s.push_str(&format!("VK_{:02X}", vk)),
    }
    s
}

/// 替换序列中的单个动作
#[derive(Clone, Debug, PartialEq)]
pub enum Op {
    Delay(u64),
    Key { vk: u16, ctrl: bool, shift: bool, alt: bool },
    Char(char),
    /// 鼠标单击：right=false 左键，true 右键
    MouseClick(bool),
    /// 鼠标移动到指定坐标
    MoveTo(i32, i32),
}

fn plain_key(vk: u16) -> Op {
    Op::Key { vk, ctrl: false, shift: false, alt: false }
}

fn control_op(c: char) -> Op {
    match c {
        'M' | 'm' | 'J' | 'j' => plain_key(0x0D),
        'I' | 'i' => plain_key(0x09),
        '[' => plain_key(0x1B),
        'H' | 'h' => plain_key(0x08),
        '^' => Op::Char('^'),
        _ if c.is_ascii_alphabetic() => Op::Key {
            vk: c.to_ascii_uppercase() as u16,
            ctrl: true,
            shift: false,
            alt: false,
        },
        _ => match name_to_vk(&c.to_string()) {
            Some(vk) => Op::Key { vk, ctrl: true, shift: false, alt: false },
            None => Op::Char(c),
        },
    }
}

/// 解析花括号鼠标动作块：{LClick} / {RClick} / {MoveTo:x,y}
fn parse_brace(inner: &str) -> Option<Op> {
    let t = inner.trim();
    if t.eq_ignore_ascii_case("lclick") {
        return Some(Op::MouseClick(false));
    }
    if t.eq_ignore_ascii_case("rclick") {
        return Some(Op::MouseClick(true));
    }
    let low = t.to_ascii_lowercase();
    if let Some(rest) = low.strip_prefix("moveto:") {
        let (xs, ys) = rest.split_once(',')?;
        let x: i32 = xs.trim().parse().ok()?;
        let y: i32 = ys.trim().parse().ok()?;
        return Some(Op::MoveTo(x, y));
    }
    None
}

/// 解析替换键组：^M、^[[A 等控制写法，~n 表示延时 n 毫秒，{LClick}/{RClick}/{MoveTo:x,y} 为鼠标动作
pub fn parse_sequence(s: &str) -> Vec<Op> {
    let chars: Vec<char> = s.chars().collect();
    let mut ops = Vec::new();
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        if c == '~' {
            let mut j = i + 1;
            while j < chars.len() && chars[j].is_ascii_digit() {
                j += 1;
            }
            if j > i + 1 {
                let num: u64 = chars[i + 1..j].iter().collect::<String>().parse().unwrap_or(0);
                ops.push(Op::Delay(num));
                i = j;
                continue;
            }
            ops.push(Op::Char('~'));
            i += 1;
            continue;
        }
        if c == '^' && i + 1 < chars.len() {
            ops.push(control_op(chars[i + 1]));
            i += 2;
            continue;
        }
        if c == '{' {
            if let Some(rel) = chars[i + 1..].iter().position(|&ch| ch == '}') {
                let end = i + 1 + rel;
                let inner: String = chars[i + 1..end].iter().collect();
                if let Some(op) = parse_brace(&inner) {
                    ops.push(op);
                } else {
                    // 未知块：按字面输出
                    for ch in &chars[i..=end] {
                        ops.push(Op::Char(*ch));
                    }
                }
                i = end + 1;
                continue;
            }
        }
        match c {
            '\t' => ops.push(plain_key(0x09)),
            '\n' | '\r' => ops.push(plain_key(0x0D)),
            '\x1b' => ops.push(plain_key(0x1B)),
            '\x08' => ops.push(plain_key(0x08)),
            _ => ops.push(Op::Char(c)),
        }
        i += 1;
    }
    ops
}

fn key_input(vk: u16, up: bool) -> INPUT {
    INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: VIRTUAL_KEY(vk),
                wScan: 0,
                dwFlags: if up { KEYEVENTF_KEYUP } else { KEYBD_EVENT_FLAGS(0) },
                time: 0,
                dwExtraInfo: 0,
            },
        },
    }
}

fn char_input(unit: u16, up: bool) -> INPUT {
    let mut flags = KEYEVENTF_UNICODE;
    if up {
        flags |= KEYEVENTF_KEYUP;
    }
    INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: VIRTUAL_KEY(0),
                wScan: unit,
                dwFlags: flags,
                time: 0,
                dwExtraInfo: 0,
            },
        },
    }
}

fn send(inputs: &[INPUT]) {
    unsafe {
        SendInput(inputs, std::mem::size_of::<INPUT>() as i32);
    }
}

fn send_combo(vk: u16, ctrl: bool, shift: bool, alt: bool) {
    let mut v = Vec::with_capacity(8);
    if ctrl {
        v.push(key_input(VK_LCONTROL, false));
    }
    if alt {
        v.push(key_input(VK_LMENU, false));
    }
    if shift {
        v.push(key_input(VK_LSHIFT, false));
    }
    v.push(key_input(vk, false));
    v.push(key_input(vk, true));
    if shift {
        v.push(key_input(VK_LSHIFT, true));
    }
    if alt {
        v.push(key_input(VK_LMENU, true));
    }
    if ctrl {
        v.push(key_input(VK_LCONTROL, true));
    }
    send(&v);
}

fn send_char(c: char) {
    let mut buf = [0u16; 2];
    let units = c.encode_utf16(&mut buf);
    let mut v = Vec::with_capacity(units.len() * 2);
    for u in units.iter() {
        v.push(char_input(*u, false));
        v.push(char_input(*u, true));
    }
    send(&v);
}

/// 移动鼠标到指定坐标
pub fn move_to(x: i32, y: i32) {
    unsafe {
        let _ = SetCursorPos(x, y);
    }
}

/// 获取当前鼠标坐标
pub fn get_pos() -> (i32, i32) {
    let mut pt = POINT::default();
    unsafe {
        let _ = GetCursorPos(&mut pt);
    }
    (pt.x, pt.y)
}

fn mouse_input(flags: MOUSE_EVENT_FLAGS) -> INPUT {
    INPUT {
        r#type: INPUT_MOUSE,
        Anonymous: INPUT_0 {
            mi: MOUSEINPUT {
                dx: 0,
                dy: 0,
                mouseData: 0,
                dwFlags: flags,
                time: 0,
                dwExtraInfo: 0,
            },
        },
    }
}

/// 鼠标单击：right=false 左键，true 右键
pub fn mouse_click(right: bool, stop: &AtomicBool) {
    let (down, up) = if right {
        (MOUSEEVENTF_RIGHTDOWN, MOUSEEVENTF_RIGHTUP)
    } else {
        (MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_LEFTUP)
    };
    send(&[mouse_input(down)]);
    sleep_stop(30, stop);
    send(&[mouse_input(up)]);
}

/// 获取当前鼠标位置的像素颜色，返回 "#RRGGBB"
pub fn get_pos_color() -> String {
    unsafe {
        let hdc = GetDC(None);
        if hdc.0.is_null() {
            return String::new();
        }
        let (x, y) = get_pos();
        let c = GetPixel(hdc, x, y);
        ReleaseDC(None, hdc);
        if c.0 == 0xFFFF_FFFF {
            return String::new();
        }
        format!(
            "#{:02X}{:02X}{:02X}",
            c.0 & 0xFF,
            (c.0 >> 8) & 0xFF,
            (c.0 >> 16) & 0xFF
        )
    }
}

/// 可被中止的延时；返回 true 表示完整等待结束，false 表示被终止
pub fn sleep_stop(ms: u64, stop: &AtomicBool) -> bool {    let mut left = ms;
    while left > 0 {
        if stop.load(Ordering::Relaxed) {
            return false;
        }
        let step = left.min(10);
        std::thread::sleep(Duration::from_millis(step));
        left -= step;
    }
    !stop.load(Ordering::Relaxed)
}

/// 执行替换序列；返回 false 表示被终止
pub fn execute(ops: &[Op], stop: &AtomicBool) -> bool {
    for op in ops {
        if stop.load(Ordering::Relaxed) {
            return false;
        }
        match op {
            Op::Delay(ms) => {
                if !sleep_stop(*ms, stop) {
                    return false;
                }
                continue;
            }
            Op::Key { vk, ctrl, shift, alt } => send_combo(*vk, *ctrl, *shift, *alt),
            Op::Char(c) => send_char(*c),
            Op::MouseClick(right) => mouse_click(*right, stop),
            Op::MoveTo(x, y) => move_to(*x, *y),
        }
        if !sleep_stop(2, stop) {
            return false;
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_parse_sequence() {
        let ops = parse_sequence("^M~500^[[A");
        assert_eq!(ops.len(), 5);
        assert_eq!(ops[0], plain_key(0x0D));
        assert_eq!(ops[1], Op::Delay(500));
        assert_eq!(ops[2], plain_key(0x1B));
        assert_eq!(ops[3], Op::Char('['));
        assert_eq!(ops[4], Op::Char('A'));
    }

    #[test]
    fn test_control_chars() {
        assert_eq!(parse_sequence("^C"), vec![Op::Key { vk: 0x43, ctrl: true, shift: false, alt: false }]);
        assert_eq!(parse_sequence("^I"), vec![plain_key(0x09)]);
        assert_eq!(parse_sequence("~~"), vec![Op::Char('~'), Op::Char('~')]);
        assert_eq!(parse_sequence("~abc"), vec![Op::Char('~'), Op::Char('a'), Op::Char('b'), Op::Char('c')]);
    }

    #[test]
    fn test_mouse_ops() {
        let ops = parse_sequence("{LClick}~50{MoveTo:500,300}{RClick}");
        assert_eq!(
            ops,
            vec![
                Op::MouseClick(false),
                Op::Delay(50),
                Op::MoveTo(500, 300),
                Op::MouseClick(true),
            ]
        );
        // 大小写不敏感与空格容错
        assert_eq!(parse_sequence("{lclick}"), vec![Op::MouseClick(false)]);
        assert_eq!(parse_sequence("{RClick}"), vec![Op::MouseClick(true)]);
        assert_eq!(parse_sequence("{MoveTo: 10 , -20 }"), vec![Op::MoveTo(10, -20)]);
        // 未知块按字面输出，未闭合的 { 当普通字符
        assert_eq!(
            parse_sequence("{foo}"),
            vec![Op::Char('{'), Op::Char('f'), Op::Char('o'), Op::Char('o'), Op::Char('}')]
        );
        assert_eq!(
            parse_sequence("{abc"),
            vec![Op::Char('{'), Op::Char('a'), Op::Char('b'), Op::Char('c')]
        );
        assert_eq!(
            parse_sequence("{MoveTo:abc}"),
            vec![
                Op::Char('{'),
                Op::Char('M'),
                Op::Char('o'),
                Op::Char('v'),
                Op::Char('e'),
                Op::Char('T'),
                Op::Char('o'),
                Op::Char(':'),
                Op::Char('a'),
                Op::Char('b'),
                Op::Char('c'),
                Op::Char('}'),
            ]
        );
    }

    #[test]
    fn test_trigger_roundtrip() {
        let names = ["F1", "Ctrl+Q", "Ctrl+Shift+Esc", "Mouse Left", "Mouse X2", "Wheel Up", "A", "0", "Num5"];
        for n in names {
            let t = parse_trigger(n).unwrap_or_else(|| panic!("解析失败: {n}"));
            let back = match &t {
                Trigger::Key { vk, mods } => capture_key_name(*vk, *mods),
                Trigger::Mouse(b) => mouse_name(*b).to_string(),
                Trigger::Wheel(1) => "Wheel Up".to_string(),
                Trigger::Wheel(_) => "Wheel Down".to_string(),
            };
            assert_eq!(parse_trigger(&back), Some(t), "往返失败: {n} -> {back}");
        }
        assert!(parse_trigger("Ctrl").is_none());
        assert!(parse_trigger("不存在的键").is_none());
    }

    #[test]
    fn test_matching() {
        let t = parse_trigger("Ctrl+Q").unwrap();
        assert!(t.matches_key(0x51, MOD_CTRL));
        assert!(!t.matches_key(0x51, MOD_CTRL | MOD_SHIFT));
        assert!(!t.matches_key(0x51, 0));
        let t = parse_trigger("F1").unwrap();
        assert!(t.matches_key(0x70, 0));
        assert!(!t.matches_key(0x70, MOD_CTRL));
    }
}
