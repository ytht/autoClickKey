//! 系统集成：设置持久化、开机自启（注册表）、系统托盘、外部工具启动、WinHTTP 检查更新
use serde::{Deserialize, Serialize};
use std::path::Path;
use std::sync::mpsc::Sender;

pub const GITHUB_RELEASES_URL: &str = "https://github.com/ytht/autoClickKey/releases";
const GITHUB_REPO: &str = "ytht/autoClickKey";
const RUN_KEY: &str = "Software\\Microsoft\\Windows\\CurrentVersion\\Run";
const RUN_VALUE: &str = "AutoClickKey";

/// 菜单「系统工具」项：(显示名, 可执行文件名)
pub const TOOLS: [(&str, &str); 6] = [
    ("PS终端", "powershell.exe"),
    ("监视器", "resmon.exe"),
    ("控制面板", "control.exe"),
    ("计算器", "calc.exe"),
    ("画图", "mspaint.exe"),
    ("记事本", "notepad.exe"),
];

#[derive(Clone, Serialize, Deserialize)]
pub struct Settings {
    #[serde(default)]
    pub auto_start: bool,
    #[serde(default)]
    pub minimize_to_tray: bool,
    /// 全局停止快捷键（按下后停止所有正在运行的替换键组或脚本，默认 F12）
    #[serde(default = "default_global_stop")]
    pub global_stop_key: String,
}

fn default_global_stop() -> String {
    "F12".to_string()
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            auto_start: false,
            minimize_to_tray: false,
            global_stop_key: default_global_stop(),
        }
    }
}

impl Settings {
    pub fn load(path: &Path) -> Self {
        std::fs::read_to_string(path)
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default()
    }

    pub fn save(&self, path: &Path) {
        if let Ok(json) = serde_json::to_string_pretty(self) {
            let _ = std::fs::write(path, json);
        }
    }
}

pub fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

/// 设置/取消开机自动启动（HKCU\Software\Microsoft\Windows\CurrentVersion\Run）
pub fn set_auto_start(enable: bool) -> Result<(), String> {
    use windows::Win32::Foundation::{ERROR_FILE_NOT_FOUND, ERROR_SUCCESS};
    use windows::Win32::System::Registry::*;
    use windows::core::PCWSTR;
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let cmd: Vec<u16> = format!("\"{}\"", exe.display())
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();
    let key_path = wide(RUN_KEY);
    let value_name = wide(RUN_VALUE);
    unsafe {
        let mut key = HKEY::default();
        let err = RegOpenKeyExW(
            HKEY_CURRENT_USER,
            PCWSTR(key_path.as_ptr()),
            None,
            KEY_SET_VALUE,
            &mut key,
        );
        if err != ERROR_SUCCESS {
            return Err(format!("打开注册表失败（{}）", err.0));
        }
        let res = if enable {
            let bytes = std::slice::from_raw_parts(cmd.as_ptr() as *const u8, cmd.len() * 2);
            let e = RegSetValueExW(key, PCWSTR(value_name.as_ptr()), None, REG_SZ, Some(bytes));
            if e == ERROR_SUCCESS {
                Ok(())
            } else {
                Err(format!("写入注册表失败（{}）", e.0))
            }
        } else {
            let e = RegDeleteValueW(key, PCWSTR(value_name.as_ptr()));
            if e == ERROR_SUCCESS || e == ERROR_FILE_NOT_FOUND {
                Ok(())
            } else {
                Err(format!("删除注册表值失败（{}）", e.0))
            }
        };
        let _ = RegCloseKey(key);
        res
    }
}

/// 查询当前是否已设置开机自启
pub fn is_auto_start() -> bool {
    use windows::Win32::Foundation::ERROR_SUCCESS;
    use windows::Win32::System::Registry::*;
    use windows::core::PCWSTR;
    let key_path = wide(RUN_KEY);
    let value_name = wide(RUN_VALUE);
    unsafe {
        let mut key = HKEY::default();
        if RegOpenKeyExW(
            HKEY_CURRENT_USER,
            PCWSTR(key_path.as_ptr()),
            None,
            KEY_QUERY_VALUE,
            &mut key,
        ) != ERROR_SUCCESS
        {
            return false;
        }
        let mut size = 0u32;
        let found = RegQueryValueExW(
            key,
            PCWSTR(value_name.as_ptr()),
            None,
            None,
            None,
            Some(&mut size),
        ) == ERROR_SUCCESS
            && size > 0;
        let _ = RegCloseKey(key);
        found
    }
}

/// 启动外部系统工具（独立进程）
pub fn launch_tool(exe: &str) -> Result<(), String> {
    std::process::Command::new(exe)
        .spawn()
        .map(|_| ())
        .map_err(|e| format!("启动 {} 失败：{}", exe, e))
}

/// 用系统默认浏览器打开网址
pub fn open_url(url: &str) {
    use windows::Win32::UI::Shell::ShellExecuteW;
    use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
    use windows::core::PCWSTR;
    let url_w = wide(url);
    unsafe {
        ShellExecuteW(
            None,
            windows::core::w!("open"),
            PCWSTR(url_w.as_ptr()),
            PCWSTR::null(),
            PCWSTR::null(),
            SW_SHOWNORMAL,
        );
    }
}

/// 通过 WinHTTP 发起 HTTPS GET，返回 (状态码, 响应体, Location 头)
fn http_request(
    host: &str,
    path: &str,
    follow_redirect: bool,
) -> Result<(u32, String, Option<String>), String> {
    use std::ffi::c_void;
    use windows::Win32::Networking::WinHttp::*;
    use windows::core::{PCWSTR, w};

    let host_w = wide(host);
    let path_w = wide(path);
    let headers: Vec<u16> = "Accept: */*\r\nUser-Agent: AutoClickKey\r\n"
        .encode_utf16()
        .collect();
    unsafe {
        let session = WinHttpOpen(
            w!("AutoClickKey"),
            WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY,
            PCWSTR::null(),
            PCWSTR::null(),
            0,
        );
        if session.is_null() {
            return Err("WinHttpOpen 失败".into());
        }
        let _ = WinHttpSetTimeouts(session, 8000, 8000, 8000, 12000);
        let mut conn = std::ptr::null_mut();
        let mut req = std::ptr::null_mut();
        let result = (|| -> Result<(u32, String, Option<String>), String> {
            conn = WinHttpConnect(session, PCWSTR(host_w.as_ptr()), 443, 0);
            if conn.is_null() {
                return Err("WinHttpConnect 失败".into());
            }
            req = WinHttpOpenRequest(
                conn,
                w!("GET"),
                PCWSTR(path_w.as_ptr()),
                PCWSTR::null(),
                PCWSTR::null(),
                std::ptr::null(),
                WINHTTP_FLAG_SECURE,
            );
            if req.is_null() {
                return Err("WinHttpOpenRequest 失败".into());
            }
            if !follow_redirect {
                let policy = WINHTTP_OPTION_REDIRECT_POLICY_NEVER;
                let _ = WinHttpSetOption(
                    Some(req as *const c_void),
                    WINHTTP_OPTION_REDIRECT_POLICY,
                    Some(&policy.to_ne_bytes()),
                );
            }
            WinHttpSendRequest(req, Some(&headers), None, 0, 0, 0)
                .map_err(|e| format!("请求失败：{}", e))?;
            WinHttpReceiveResponse(req, std::ptr::null_mut())
                .map_err(|e| format!("接收响应失败：{}", e))?;
            let mut status = 0u32;
            let mut len = std::mem::size_of::<u32>() as u32;
            let _ = WinHttpQueryHeaders(
                req,
                WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
                PCWSTR::null(),
                Some(&mut status as *mut u32 as *mut c_void),
                &mut len,
                std::ptr::null_mut(),
            );
            // Location 头（仅在未跟随重定向时可能非空）
            let mut location = None;
            let mut llen = 0u32;
            let _ = WinHttpQueryHeaders::<PCWSTR>(
                req,
                WINHTTP_QUERY_LOCATION,
                PCWSTR::null(),
                None,
                &mut llen,
                std::ptr::null_mut(),
            );
            if llen > 0 {
                let mut buf = vec![0u16; (llen as usize).div_ceil(2) + 1];
                let mut llen2 = (buf.len() * 2) as u32;
                if WinHttpQueryHeaders::<PCWSTR>(
                    req,
                    WINHTTP_QUERY_LOCATION,
                    PCWSTR::null(),
                    Some(buf.as_mut_ptr() as *mut c_void),
                    &mut llen2,
                    std::ptr::null_mut(),
                )
                .is_ok()
                {
                    let n = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
                    location = Some(String::from_utf16_lossy(&buf[..n]));
                }
            }
            let mut body = Vec::new();
            loop {
                let mut avail = 0u32;
                WinHttpQueryDataAvailable(req, &mut avail)
                    .map_err(|e| format!("读取响应失败：{}", e))?;
                if avail == 0 {
                    break;
                }
                let mut buf = vec![0u8; avail as usize];
                let mut read = 0u32;
                WinHttpReadData(req, buf.as_mut_ptr() as *mut c_void, avail, &mut read)
                    .map_err(|e| format!("读取响应失败：{}", e))?;
                if read == 0 {
                    break;
                }
                body.extend_from_slice(&buf[..read as usize]);
            }
            let body = String::from_utf8_lossy(&body).to_string();
            Ok((status, body, location))
        })();
        if !req.is_null() {
            let _ = WinHttpCloseHandle(req);
        }
        if !conn.is_null() {
            let _ = WinHttpCloseHandle(conn);
        }
        let _ = WinHttpCloseHandle(session);
        result
    }
}

/// 从重定向 Location（如 .../releases/tag/v0.1.5）中提取 tag
fn tag_from_location(loc: &str) -> Option<String> {
    let path = loc.trim_end_matches('/');
    let tag = path.rsplit('/').next()?;
    if path.contains("/releases/tag/") && !tag.is_empty() {
        Some(tag.to_string())
    } else {
        None
    }
}

/// 提取 GitHub API 错误响应中的 message 字段
fn api_error_message(body: &str) -> String {
    serde_json::from_str::<serde_json::Value>(body)
        .ok()
        .and_then(|v| {
            v.get("message")
                .and_then(|m| m.as_str())
                .map(|s| s.chars().take(120).collect())
        })
        .unwrap_or_default()
}

/// 获取 GitHub 最新 release 的 tag 名（如 "v0.1.5"）
pub fn fetch_latest_release_tag() -> Result<String, String> {
    // 优先：请求网页 releases/latest 读取 302 的 Location（不经过 API，避免匿名限流）
    let web_err = match http_request(
        "github.com",
        &format!("/{}/releases/latest", GITHUB_REPO),
        false,
    ) {
        Ok((_, _, Some(loc))) => match tag_from_location(&loc) {
            Some(tag) => return Ok(tag),
            None => "重定向地址无法解析".to_string(),
        },
        Ok((status, _, _)) => format!("HTTP {}", status),
        Err(e) => e,
    };
    // 回退：GitHub API
    let (status, body, _) = http_request(
        "api.github.com",
        &format!("/repos/{}/releases/latest", GITHUB_REPO),
        true,
    )
    .map_err(|e| format!("{}（网页接口：{}）", e, web_err))?;
    if status != 200 {
        let msg = api_error_message(&body);
        return Err(if msg.is_empty() {
            format!("HTTP {}（网页接口：{}）", status, web_err)
        } else {
            format!("HTTP {}：{}", status, msg)
        });
    }
    let v: serde_json::Value =
        serde_json::from_str(&body).map_err(|e| format!("解析响应失败：{}", e))?;
    v.get("tag_name")
        .and_then(|t| t.as_str())
        .map(|s| s.to_string())
        .ok_or_else(|| "响应中没有 tag_name".to_string())
}

/// 版本号字符串 -> 数字段（去掉前缀 v）
pub fn version_tuple(s: &str) -> Vec<u64> {
    s.trim()
        .trim_start_matches(['v', 'V'])
        .split('.')
        .map(|p| p.trim().parse::<u64>().unwrap_or(0))
        .collect()
}

/// 比较两个版本号（a 大于 b 返回 Greater）
pub fn compare_versions(a: &str, b: &str) -> std::cmp::Ordering {
    let (x, y) = (version_tuple(a), version_tuple(b));
    for i in 0..x.len().max(y.len()) {
        let c = x
            .get(i)
            .unwrap_or(&0)
            .cmp(y.get(i).unwrap_or(&0));
        if c != std::cmp::Ordering::Equal {
            return c;
        }
    }
    std::cmp::Ordering::Equal
}

/// 计算窗口在主屏幕居中时的左上角位置（逻辑点，供 ViewportBuilder::with_position 使用）
pub fn centered_position(inner_w: f32, inner_h: f32) -> eframe::egui::Pos2 {
    use windows::Win32::Graphics::Gdi::{GetDC, GetDeviceCaps, LOGPIXELSX, ReleaseDC};
    use windows::Win32::UI::WindowsAndMessaging::{GetSystemMetrics, SM_CXSCREEN, SM_CYSCREEN};
    unsafe {
        let sw = GetSystemMetrics(SM_CXSCREEN) as f32;
        let sh = GetSystemMetrics(SM_CYSCREEN) as f32;
        let hdc = GetDC(None);
        let mut dpi = 96.0f32;
        if !hdc.is_invalid() {
            let d = GetDeviceCaps(Some(hdc), LOGPIXELSX) as f32;
            if d > 0.0 {
                dpi = d;
            }
            let _ = ReleaseDC(None, hdc);
        }
        let scale = dpi / 96.0;
        eframe::egui::Pos2::new(
            ((sw / scale - inner_w) / 2.0).max(0.0),
            ((sh / scale - inner_h) / 2.0).max(0.0),
        )
    }
}

/// 托盘消息（通知 UI 线程窗口已从托盘恢复）
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum TrayMsg {
    Show,
}

/// 直接恢复主窗口（供托盘线程调用，不依赖 UI 重绘）
fn restore_window() {
    use windows::Win32::UI::WindowsAndMessaging::{
        FindWindowW, SW_SHOW, SetForegroundWindow, ShowWindow,
    };
    use windows::core::w;
    unsafe {
        if let Ok(hwnd) = FindWindowW(None, w!("AutoClickKey")) {
            let _ = ShowWindow(hwnd, SW_SHOW);
            let _ = SetForegroundWindow(hwnd);
        }
    }
}

/// 创建系统托盘图标（左键单击显示主窗口，右键菜单：显示主窗口/退出）
pub fn create_tray(
    ctx: eframe::egui::Context,
    tx: Sender<TrayMsg>,
) -> Result<tray_icon::TrayIcon, String> {
    use std::sync::Arc;
    use tray_icon::menu::{Menu, MenuEvent, MenuItem, PredefinedMenuItem};
    use tray_icon::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};

    let menu = Menu::new();
    let show = MenuItem::with_id("show", "显示主窗口", true, None);
    let quit = MenuItem::with_id("quit", "退出", true, None);
    menu.append_items(&[&show, &PredefinedMenuItem::separator(), &quit])
        .map_err(|e| e.to_string())?;

    let ic = crate::icon::make_icon(32);
    let icon = tray_icon::Icon::from_rgba(ic.rgba, ic.width, ic.height)
        .map_err(|e| e.to_string())?;

    let tray = TrayIconBuilder::new()
        .with_menu(Box::new(menu))
        .with_tooltip("AutoClickKey")
        .with_icon(icon)
        .with_menu_on_left_click(false)
        .build()
        .map_err(|e| e.to_string())?;

    // 左键单击托盘图标 -> 显示主窗口
    let ctx_icon = ctx.clone();
    let tx_icon = tx.clone();
    TrayIconEvent::set_event_handler(Some(move |ev: TrayIconEvent| {
        if let TrayIconEvent::Click {
            button: MouseButton::Left,
            button_state: MouseButtonState::Up,
            ..
        } = ev
        {
            restore_window();
            let _ = tx_icon.send(TrayMsg::Show);
            ctx_icon.request_repaint();
        }
    }));

    // 右键菜单项
    let ctx_menu = ctx;
    MenuEvent::set_event_handler(Some(Arc::new(move |ev: MenuEvent| {
        if ev.id == "show" {
            restore_window();
            let _ = tx.send(TrayMsg::Show);
            ctx_menu.request_repaint();
        } else if ev.id == "quit" {
            // 规则与设置均已即时落盘，直接退出进程（系统自动清理托盘图标）
            std::process::exit(0);
        }
    })));

    Ok(tray)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cmp::Ordering;

    #[test]
    fn test_compare_versions() {
        assert_eq!(compare_versions("v0.1.5", "0.1.5"), Ordering::Equal);
        assert_eq!(compare_versions("v0.1.6", "0.1.5"), Ordering::Greater);
        assert_eq!(compare_versions("v0.1.4", "0.1.5"), Ordering::Less);
        assert_eq!(compare_versions("0.2.0", "0.1.9"), Ordering::Greater);
        assert_eq!(compare_versions("0.1.5", "0.1.5.1"), Ordering::Less);
        assert_eq!(compare_versions("V0.10.0", "0.9.9"), Ordering::Greater);
    }

    #[test]
    #[ignore]
    fn test_auto_start_registry() {
        set_auto_start(true).expect("写入注册表失败");
        assert!(is_auto_start());
        set_auto_start(false).expect("删除注册表值失败");
        assert!(!is_auto_start());
    }

    #[test]
    #[ignore]
    fn test_fetch_latest_release_tag() {
        let tag = fetch_latest_release_tag().expect("获取最新 tag 失败");
        println!("latest tag = {}", tag);
        assert!(tag.starts_with('v'));
    }

    #[test]
    fn test_settings_roundtrip() {
        let s = Settings {
            auto_start: true,
            minimize_to_tray: true,
            global_stop_key: "Ctrl+F12".to_string(),
        };
        let json = serde_json::to_string(&s).unwrap();
        let back: Settings = serde_json::from_str(&json).unwrap();
        assert!(back.auto_start && back.minimize_to_tray);
        assert_eq!(back.global_stop_key, "Ctrl+F12");
        let def: Settings = serde_json::from_str("{}").unwrap();
        assert!(!def.auto_start && !def.minimize_to_tray);
        assert_eq!(def.global_stop_key, "F12");
    }
}
