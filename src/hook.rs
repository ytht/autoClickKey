//! 全局共享状态 + 低级键鼠钩子线程
use crate::keys::{self, Trigger};
use crate::worker::UiMsg;
use serde::{Deserialize, Serialize};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::mpsc::Sender;
use std::sync::{Mutex, OnceLock};
use windows::Win32::Foundation::{LRESULT, LPARAM, POINT, WPARAM};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::GetCurrentProcessId;
use windows::Win32::UI::WindowsAndMessaging::*;

pub const WM_KEYDOWN_U: u32 = 0x0100;
pub const WM_KEYUP_U: u32 = 0x0101;
pub const WM_SYSKEYDOWN_U: u32 = 0x0104;
pub const WM_SYSKEYUP_U: u32 = 0x0105;

/// 一条用户规则（界面五栏）
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Rule {
    pub id: u64,
    #[serde(default)]
    pub trigger: String,
    #[serde(default)]
    pub replace: String,
    #[serde(default)]
    pub script: String,
    #[serde(default)]
    pub count: String,
    #[serde(default)]
    pub stop_key: String,
    #[serde(default = "default_true")]
    pub enabled: bool,
}

fn default_true() -> bool {
    true
}

/// 编译后的规则（供钩子快速匹配）
#[derive(Clone, Debug)]
pub struct CompiledRule {
    pub id: u64,
    pub trigger: Trigger,
    pub stop: Option<Trigger>,
}

pub struct Shared {
    /// 全局启用开关
    pub active: AtomicBool,
    /// 正在等待捕获按键/鼠标
    pub capturing: AtomicBool,
    /// 捕获结果
    pub captured: Mutex<Option<String>>,
    /// 启用规则的触发键/终止键
    pub compiled: Mutex<Vec<CompiledRule>>,
    /// 全部规则内容（worker 执行时读取）
    pub rules: Mutex<Vec<Rule>>,
    /// 是否有规则正在执行
    pub running: AtomicBool,
    /// 终止信号
    pub stop: AtomicBool,
    /// 触发规则 id -> worker
    pub job_tx: Mutex<Option<Sender<u64>>>,
    /// worker 状态 -> 界面
    pub ui_tx: Mutex<Option<Sender<UiMsg>>>,
    /// 全局停止快捷键（编译后的触发键，独立于各规则终止键）
    pub global_stop: Mutex<Option<Trigger>>,
    /// 当前按下的修饰键状态
    pub mods: AtomicU32,
    /// 钩子安装失败信息
    pub hook_error: Mutex<Option<String>>,
}

static SHARED: OnceLock<Shared> = OnceLock::new();

pub fn shared() -> &'static Shared {
    SHARED.get_or_init(|| Shared {
        active: AtomicBool::new(true),
        capturing: AtomicBool::new(false),
        captured: Mutex::new(None),
        compiled: Mutex::new(Vec::new()),
        rules: Mutex::new(Vec::new()),
        running: AtomicBool::new(false),
        stop: AtomicBool::new(false),
        job_tx: Mutex::new(None),
        ui_tx: Mutex::new(None),
        global_stop: Mutex::new(None),
        mods: AtomicU32::new(0),
        hook_error: Mutex::new(None),
    })
}

/// 启动低级键盘、鼠标钩子线程
pub fn start_hooks() {
    let _ = shared(); // 提前初始化，避免在钩子回调里首次初始化
    std::thread::spawn(|| unsafe {
        let hmod = GetModuleHandleW(None).ok().map(|h| windows::Win32::Foundation::HINSTANCE(h.0));
        let kb = SetWindowsHookExW(WH_KEYBOARD_LL, Some(keyboard_proc), hmod, 0);
        let ms = SetWindowsHookExW(WH_MOUSE_LL, Some(mouse_proc), hmod, 0);
        if kb.is_err() || ms.is_err() {
            *shared().hook_error.lock().unwrap() =
                Some("安装全局钩子失败，请尝试以管理员身份运行".to_string());
            return;
        }
        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).0 > 0 {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    });
}

unsafe extern "system" fn keyboard_proc(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if code == HC_ACTION as i32 {
        let kb = unsafe { &*(lparam.0 as *const KBDLLHOOKSTRUCT) };
        let injected = (kb.flags.0 & LLKHF_INJECTED.0) != 0;
        if !injected {
            let msg = wparam.0 as u32;
            let vk = kb.vkCode as u16;
            if msg == WM_KEYDOWN_U || msg == WM_SYSKEYDOWN_U {
                if handle_key(vk, true) {
                    return LRESULT(1);
                }
            } else if msg == WM_KEYUP_U || msg == WM_SYSKEYUP_U {
                if handle_key(vk, false) {
                    return LRESULT(1);
                }
            }
        }
    }
    unsafe { CallNextHookEx(None, code, wparam, lparam) }
}

unsafe extern "system" fn mouse_proc(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if code == HC_ACTION as i32 {
        let ms = unsafe { &*(lparam.0 as *const MSLLHOOKSTRUCT) };
        let injected = (ms.flags & 0x01) != 0; // LLMHF_INJECTED
        if !injected {
            let msg = wparam.0 as u32;
            if handle_mouse(msg, ms) {
                return LRESULT(1);
            }
        }
    }
    unsafe { CallNextHookEx(None, code, wparam, lparam) }
}

/// 返回 true 表示吞掉该事件
fn handle_key(vk: u16, down: bool) -> bool {
    let s = shared();

    // 跟踪修饰键物理状态
    if let Some(bit) = keys::modifier_bit(vk) {
        if down {
            s.mods.fetch_or(bit, Ordering::Relaxed);
        } else {
            s.mods.fetch_and(!bit, Ordering::Relaxed);
        }
    }

    // 捕获模式：吞掉全部键盘事件，持续把最新按键写入捕获结果（直到界面失焦结束）
    if s.capturing.load(Ordering::Relaxed) {
        if down && keys::modifier_bit(vk).is_none() {
            let mods = s.mods.load(Ordering::Relaxed) & keys::ALL_MODS;
            *s.captured.lock().unwrap() = Some(keys::capture_key_name(vk, mods));
        }
        return true;
    }

    // 运行中：只检测终止快捷键
    if s.running.load(Ordering::Relaxed) {
        if down && is_stop_key(s, vk) {
            s.stop.store(true, Ordering::Relaxed);
            return true;
        }
        return false;
    }

    if !s.active.load(Ordering::Relaxed) {
        return false;
    }

    if down {
        if let Some(id) = match_key_rule(s, vk) {
            trigger_rule(s, id);
            return true;
        }
    }
    false
}

fn handle_mouse(msg: u32, ms: &MSLLHOOKSTRUCT) -> bool {
    let s = shared();

    let btn = match msg {
        WM_LBUTTONDOWN => Some(1u8),
        WM_RBUTTONDOWN => Some(2),
        WM_MBUTTONDOWN => Some(3),
        WM_XBUTTONDOWN => Some(if ((ms.mouseData >> 16) & 0xFFFF) == 1 { 4 } else { 5 }),
        _ => None,
    };
    let wheel = if msg == WM_MOUSEWHEEL {
        let delta = (ms.mouseData >> 16) as i16;
        Some(if delta > 0 { 1i8 } else { -1 })
    } else {
        None
    };
    if btn.is_none() && wheel.is_none() {
        return false;
    }

    // 捕获模式：落在本程序窗口上的鼠标事件放行（方便点击其他控件结束感应），
    // 其余鼠标按键/滚轮持续更新为最新捕获结果
    if s.capturing.load(Ordering::Relaxed) {
        if is_own_window(ms.pt) {
            return false;
        }
        if let Some(b) = btn {
            *s.captured.lock().unwrap() = Some(keys::mouse_name(b).to_string());
            return true;
        }
        if let Some(w) = wheel {
            *s.captured.lock().unwrap() = Some(if w > 0 { "Wheel Up" } else { "Wheel Down" }.to_string());
            return true;
        }
        return false;
    }

    if s.running.load(Ordering::Relaxed) {
        if let Some(b) = btn {
            if s
                .global_stop
                .lock()
                .unwrap()
                .as_ref()
                .is_some_and(|t| t.matches_mouse(b))
            {
                s.stop.store(true, Ordering::Relaxed);
                return true;
            }
            let compiled = s.compiled.lock().unwrap();
            if compiled.iter().any(|c| c.stop.as_ref().is_some_and(|t| t.matches_mouse(b))) {
                drop(compiled);
                s.stop.store(true, Ordering::Relaxed);
                return true;
            }
        }
        if let Some(w) = wheel {
            if s
                .global_stop
                .lock()
                .unwrap()
                .as_ref()
                .is_some_and(|t| t.matches_wheel(w))
            {
                s.stop.store(true, Ordering::Relaxed);
                return true;
            }
        }
        return false;
    }

    if !s.active.load(Ordering::Relaxed) {
        return false;
    }

    if let Some(b) = btn {
        let compiled = s.compiled.lock().unwrap();
        if let Some(id) = compiled.iter().find(|c| c.trigger.matches_mouse(b)).map(|c| c.id) {
            drop(compiled);
            trigger_rule(s, id);
            return true;
        }
    }
    if let Some(w) = wheel {
        let compiled = s.compiled.lock().unwrap();
        if let Some(id) = compiled.iter().find(|c| c.trigger.matches_wheel(w)).map(|c| c.id) {
            drop(compiled);
            trigger_rule(s, id);
            return true;
        }
    }
    false
}

fn is_stop_key(s: &Shared, vk: u16) -> bool {
    let mods = s.mods.load(Ordering::Relaxed);
    if s
        .global_stop
        .lock()
        .unwrap()
        .as_ref()
        .is_some_and(|t| t.matches_key(vk, mods))
    {
        return true;
    }
    let compiled = s.compiled.lock().unwrap();
    compiled
        .iter()
        .any(|c| c.stop.as_ref().is_some_and(|t| t.matches_key(vk, mods)))
}

fn match_key_rule(s: &Shared, vk: u16) -> Option<u64> {
    let mods = s.mods.load(Ordering::Relaxed);
    let compiled = s.compiled.lock().unwrap();
    compiled.iter().find(|c| c.trigger.matches_key(vk, mods)).map(|c| c.id)
}

fn trigger_rule(s: &Shared, id: u64) {
    if s.running
        .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
        .is_err()
    {
        return;
    }
    s.stop.store(false, Ordering::Relaxed);
    let tx = s.job_tx.lock().unwrap().clone();
    match tx {
        Some(tx) => {
            if tx.send(id).is_err() {
                s.running.store(false, Ordering::Relaxed);
            }
        }
        None => s.running.store(false, Ordering::Relaxed),
    }
}

fn is_own_window(pt: POINT) -> bool {
    unsafe {
        let hwnd = WindowFromPoint(pt);
        if hwnd.0.is_null() {
            return false;
        }
        let mut pid = 0u32;
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
        pid == GetCurrentProcessId()
    }
}
