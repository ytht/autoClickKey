#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod hook;
mod icon;
mod keys;
mod script;
mod sys;
mod worker;

use eframe::egui;
use hook::{CompiledRule, Rule, shared};
use std::io::Write;
use std::path::PathBuf;
use std::sync::atomic::Ordering;
use std::sync::mpsc::{Receiver, Sender};
use std::time::Duration;
use sys::{Settings, TrayMsg};
use worker::UiMsg;

#[derive(Clone, Copy, PartialEq)]
enum CaptureTarget {
    Trigger,
    StopKey,
    GlobalStop,
}

/// 检查更新状态
enum UpdateState {
    Idle,
    Checking,
    Done(Result<String, String>),
}

struct App {
    rules: Vec<Rule>,
    selected: usize,
    capture_target: Option<CaptureTarget>,
    status: String,
    ui_rx: Receiver<UiMsg>,
    global_active: bool,
    next_id: u64,
    data_path: PathBuf,
    init_done: bool,
    settings: Settings,
    settings_path: PathBuf,
    show_settings: bool,
    show_about: bool,
    _tray: Option<tray_icon::TrayIcon>,
    tray_rx: Receiver<TrayMsg>,
    update_state: UpdateState,
    update_tx: Sender<Result<String, String>>,
    update_rx: Receiver<Result<String, String>>,
    hidden_to_tray: bool,
    quitting: bool,
}

impl App {
    fn save(&self) {
        if let Ok(json) = serde_json::to_string_pretty(&self.rules) {
            let _ = std::fs::write(&self.data_path, json);
        }
    }

    /// 把当前规则同步给钩子线程/执行线程，并落盘
    fn sync(&mut self) {
        let s = shared();
        *s.rules.lock().unwrap() = self.rules.clone();
        let compiled: Vec<CompiledRule> = self
            .rules
            .iter()
            .filter(|r| r.enabled)
            .filter_map(|r| {
                let trigger = keys::parse_trigger(&r.trigger)?;
                let stop = keys::parse_trigger(&r.stop_key);
                Some(CompiledRule { id: r.id, trigger, stop })
            })
            .collect();
        *s.compiled.lock().unwrap() = compiled;
        self.save();
    }

    fn push_log(&mut self, line: String) {
        log_line(&line);
    }

    fn start_capture(&mut self, target: CaptureTarget) {
        let s = shared();
        *s.captured.lock().unwrap() = None;
        s.capturing.store(true, Ordering::Relaxed);
        self.capture_target = Some(target);
    }

    fn cancel_capture(&mut self) {
        let s = shared();
        s.capturing.store(false, Ordering::Relaxed);
        *s.captured.lock().unwrap() = None;
        self.capture_target = None;
    }

    /// 把全局停止快捷键同步给钩子线程
    fn apply_global_stop(&self) {
        let trigger = keys::parse_trigger(&self.settings.global_stop_key);
        *shared().global_stop.lock().unwrap() = trigger;
    }
}

/// 把颜色调暗一点（用于感应聚焦时的输入框背景）
fn darken(c: egui::Color32) -> egui::Color32 {
    egui::Color32::from_rgba_premultiplied(
        (c.r() as u16 * 80 / 100) as u8,
        (c.g() as u16 * 80 / 100) as u8,
        (c.b() as u16 * 80 / 100) as u8,
        c.a(),
    )
}

/// 感应输入框：点击激活后持续把最新按键/鼠标事件作为内容，点击本窗口其他位置结束；
/// 聚焦（感应中）时不显示文本光标，背景颜色加深
fn capture_field(
    ui: &mut egui::Ui,
    capturing: Option<CaptureTarget>,
    target: CaptureTarget,
    text: &mut String,
    hint: &str,
    changed: &mut bool,
    want_capture: &mut Option<CaptureTarget>,
    want_cancel: &mut bool,
) {
    ui.horizontal(|ui| {
        let focused = capturing == Some(target);
        let bg = if focused {
            // 聚焦状态：隐藏文本光标
            ui.visuals_mut().text_cursor.stroke = egui::Stroke::NONE;
            darken(ui.visuals().extreme_bg_color)
        } else {
            ui.visuals().extreme_bg_color
        };
        let resp = ui.add(
            egui::TextEdit::singleline(text)
                .desired_width(260.0)
                .hint_text(hint)
                .background_color(bg),
        );
        if resp.changed() {
            *changed = true;
        }
        if capturing == Some(target) {
            if !resp.has_focus() {
                *want_cancel = true;
            }
        } else if resp.has_focus() {
            *want_capture = Some(target);
        }
    });
}

impl eframe::App for App {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        if !self.init_done {
            self.init_done = true;
            setup_fonts(ctx);
            if let Some(err) = shared().hook_error.lock().unwrap().clone() {
                self.push_log(format!("✘ {}", err));
            }
            self.push_log(format!(
                "已加载 {} 条规则，数据文件：{}",
                self.rules.len(),
                self.data_path.display()
            ));
            self.push_log("提示：点击第一栏或第五栏输入框即可开始感应，随后按键/点击鼠标，最后输入即为内容。".to_string());
            self.apply_global_stop();
            self.status = "就绪".to_string();
        }

        // 关闭窗口：按设置最小化到系统托盘或退出
        if ctx.input(|i| i.viewport().close_requested())
            && self.settings.minimize_to_tray
            && !self.quitting
        {
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            ctx.send_viewport_cmd(egui::ViewportCommand::Visible(false));
            if !self.hidden_to_tray {
                self.hidden_to_tray = true;
                self.push_log("窗口已最小化到系统托盘".to_string());
            }
        }

        // 托盘消息：恢复窗口后同步 UI 状态
        while let Ok(msg) = self.tray_rx.try_recv() {
            match msg {
                TrayMsg::Show => {
                    if self.hidden_to_tray {
                        self.hidden_to_tray = false;
                        self.push_log("已从系统托盘恢复窗口".to_string());
                    }
                    ctx.send_viewport_cmd(egui::ViewportCommand::Visible(true));
                    ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(false));
                    ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
                }
            }
        }

        // 检查更新结果
        while let Ok(res) = self.update_rx.try_recv() {
            self.update_state = UpdateState::Done(res);
        }

        // 捕获结果（感应中持续更新为最新输入）
        if let Some(target) = self.capture_target {
            let cap = shared().captured.lock().unwrap().take();
            if let Some(name) = cap {
                match target {
                    CaptureTarget::GlobalStop => {
                        if self.settings.global_stop_key != name {
                            self.settings.global_stop_key = name.clone();
                            self.settings.save(&self.settings_path);
                            self.apply_global_stop();
                            self.push_log(format!("已感应全局停止键：{}", name));
                        }
                    }
                    CaptureTarget::Trigger | CaptureTarget::StopKey => {
                        let mut changed = false;
                        if let Some(rule) = self.rules.get_mut(self.selected) {
                            match target {
                                CaptureTarget::Trigger => {
                                    if rule.trigger != name {
                                        rule.trigger = name.clone();
                                        changed = true;
                                    }
                                }
                                CaptureTarget::StopKey => {
                                    if rule.stop_key != name {
                                        rule.stop_key = name.clone();
                                        changed = true;
                                    }
                                }
                                CaptureTarget::GlobalStop => {}
                            }
                        }
                        if changed {
                            self.push_log(format!("已感应按键：{}", name));
                            self.sync();
                        }
                    }
                }
            }
            ctx.request_repaint_after(Duration::from_millis(30));
        }

        // worker 消息
        while let Ok(msg) = self.ui_rx.try_recv() {
            match msg {
                UiMsg::Started { desc } => {
                    self.status = format!("运行中：{}", desc);
                    self.push_log(format!("▶ 开始执行：{}", desc));
                }
                UiMsg::Finished { ok, msg } => {
                    if ok {
                        if msg.is_empty() {
                            self.status = "就绪（执行完成）".to_string();
                            self.push_log("✔ 执行完成".to_string());
                        } else {
                            self.status = format!("就绪（{}）", msg);
                            self.push_log(format!("■ {}", msg));
                        }
                    } else {
                        self.status = format!("执行失败：{}", msg);
                        self.push_log(format!("✘ 执行失败：{}", msg));
                    }
                }
            }
        }

        // 顶部栏：菜单栏 + 标题
        egui::TopBottomPanel::top("top").show(ctx, |ui| {
            ui.add_space(2.0);
            egui::menu::bar(ui, |ui| {
                if ui.button("设置").clicked() {
                    self.show_settings = true;
                }
                ui.menu_button("系统工具", |ui| {
                    for (label, exe) in sys::TOOLS {
                        if ui.button(label).clicked() {
                            ui.close_menu();
                            match sys::launch_tool(exe) {
                                Ok(()) => {
                                    self.push_log(format!("启动工具：{}（{}）", label, exe));
                                }
                                Err(e) => {
                                    self.push_log(format!("✘ {}", e));
                                    self.status = e;
                                }
                            }
                        }
                    }
                });
                if ui.button("关于").clicked() {
                    self.show_about = true;
                }
            });
            ui.separator();
            ui.horizontal(|ui| {
                ui.heading("AutoClickKey");
                ui.label(
                    egui::RichText::new(concat!("v", env!("CARGO_PKG_VERSION")))
                        .weak()
                        .small(),
                );
                ui.separator();
                let mut active = self.global_active;
                if ui.checkbox(&mut active, "启用").changed() {
                    self.global_active = active;
                    shared().active.store(active, Ordering::Relaxed);
                }
            });
            ui.add_space(4.0);
        });

        // 底部单行状态栏
        egui::TopBottomPanel::bottom("status_bar").show(ctx, |ui| {
            ui.add_space(3.0);
            ui.horizontal(|ui| {
                ui.label(&self.status);
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.label(
                        egui::RichText::new(format!(
                            "日志：{}",
                            self.data_path.with_file_name("log.txt").display()
                        ))
                        .weak()
                        .small(),
                    );
                });
            });
            ui.add_space(3.0);
        });

        // 左侧规则列表
        let mut new_rule = false;
        let mut delete_rule = false;
        egui::SidePanel::left("list")
            .resizable(false)
            .exact_width(210.0)
            .show(ctx, |ui| {
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    if ui.button("＋ 新建").clicked() {
                        new_rule = true;
                    }
                    if ui.button("删除").clicked() {
                        delete_rule = true;
                    }
                });
                ui.separator();
                let selected = self.selected;
                let mut clicked = None;
                egui::ScrollArea::vertical()
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        for (i, r) in self.rules.iter().enumerate() {
                            let mark = if r.enabled { "●" } else { "○" };
                            let name = if r.trigger.trim().is_empty() {
                                "(未设置)".to_string()
                            } else {
                                r.trigger.trim().to_string()
                            };
                            let label = format!("{} {}", mark, name);
                            if ui.selectable_label(selected == i, label).clicked() {
                                clicked = Some(i);
                            }
                        }
                    });
                if let Some(i) = clicked {
                    self.selected = i;
                }
            });

        if new_rule {
            let id = self.next_id;
            self.next_id += 1;
            self.rules.push(Rule {
                id,
                trigger: String::new(),
                replace: String::new(),
                script: String::new(),
                count: "1".to_string(),
                stop_key: String::new(),
                enabled: true,
            });
            self.selected = self.rules.len() - 1;
            self.sync();
            self.push_log(format!("新建规则 #{}", id));
        }
        if delete_rule && !self.rules.is_empty() {
            self.cancel_capture();
            let removed = self.rules.remove(self.selected);
            if self.selected >= self.rules.len() && self.selected > 0 {
                self.selected = self.rules.len() - 1;
            }
            self.sync();
            self.push_log(format!("删除规则 #{}", removed.id));
        }

        // 中间编辑区（五栏）
        egui::CentralPanel::default().show(ctx, |ui| {
            if self.rules.is_empty() {
                ui.add_space(40.0);
                ui.vertical_centered(|ui| {
                    ui.label("点击左侧「＋ 新建」添加一条规则");
                });
                return;
            }
            let idx = self.selected.min(self.rules.len() - 1);
            let capturing = self.capture_target;
            let mut changed = false;
            let mut want_capture: Option<CaptureTarget> = None;
            let mut want_cancel = false;

            {
                let rule = &mut self.rules[idx];
                egui::ScrollArea::vertical()
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        ui.add_space(6.0);
                        ui.label("① 被替换的键（按键/鼠标自动感应）");
                        capture_field(
                            ui,
                            capturing,
                            CaptureTarget::Trigger,
                            &mut rule.trigger,
                            "点击后按键感应，如 F1 / Ctrl+Q / Mouse Left",
                            &mut changed,
                            &mut want_capture,
                            &mut want_cancel,
                        );
                        ui.add_space(10.0);

                        ui.label("② 替换的键组（^M、^[[A 等；~n 延时；鼠标 {LClick} {RClick} {MoveTo:x,y}）");
                        if ui
                            .add(
                                egui::TextEdit::singleline(&mut rule.replace)
                                    .desired_width(f32::INFINITY)
                                    .hint_text("如 ^M~500^[[A 或 ~100{MoveTo:500,300}{LClick}"),
                            )
                            .changed()
                        {
                            changed = true;
                        }
                        ui.add_space(10.0);

                        ui.label("③ 脚本路径（支持 JS，内置 AutoClickKey 的 sendKey / delay；非空时忽略第二栏）");
                        ui.horizontal(|ui| {
                            let width = (ui.available_width() - 76.0).max(120.0);
                            if ui
                                .add(
                                    egui::TextEdit::singleline(&mut rule.script)
                                        .desired_width(width)
                                        .hint_text("如 C:\\scripts\\demo.js"),
                                )
                                .changed()
                            {
                                changed = true;
                            }
                            if ui.button("浏览…").clicked() {
                                if let Some(path) = rfd::FileDialog::new()
                                    .add_filter("JS 脚本", &["js"])
                                    .pick_file()
                                {
                                    rule.script = path.display().to_string();
                                    changed = true;
                                }
                            }
                        });
                        ui.add_space(10.0);

                        ui.label("④ 执行次数（0 表示无限，直到按终止键）");
                        if ui
                            .add(
                                egui::TextEdit::singleline(&mut rule.count)
                                    .desired_width(80.0)
                                    .hint_text("1"),
                            )
                            .changed()
                        {
                            changed = true;
                        }
                        ui.add_space(10.0);

                        ui.label("⑤ 终止快捷键（自动感应，多条规则可共用同一个）");
                        capture_field(
                            ui,
                            capturing,
                            CaptureTarget::StopKey,
                            &mut rule.stop_key,
                            "点击后按键感应，如 F12 / Ctrl+F12 / Mouse Middle",
                            &mut changed,
                            &mut want_capture,
                            &mut want_cancel,
                        );
                        ui.add_space(10.0);

                        if ui.checkbox(&mut rule.enabled, "启用该规则").changed() {
                            changed = true;
                        }
                        ui.add_space(8.0);
                        ui.label(
                            egui::RichText::new(
                                "脚本示例：const a = new AutoClickKey(); a.sendKey(\"^M\"); a.delay(500);",
                            )
                            .weak()
                            .small(),
                        );
                    });
            }

            if want_cancel {
                self.cancel_capture();
            }
            if let Some(t) = want_capture {
                self.start_capture(t);
            }
            if changed {
                self.sync();
            }
        });

        // 设置窗口
        if self.show_settings {
            let mut open = true;
            egui::Window::new("设置")
                .open(&mut open)
                .collapsible(false)
                .resizable(false)
                .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
                .show(ctx, |ui| {
                    ui.set_min_width(320.0);
                    ui.add_space(4.0);
                    let mut auto = self.settings.auto_start;
                    if ui.checkbox(&mut auto, "开机自动启动").changed() {
                        match sys::set_auto_start(auto) {
                            Ok(()) => {
                                self.settings.auto_start = auto;
                                self.settings.save(&self.settings_path);
                                self.status = if auto {
                                    "已开启开机自启".to_string()
                                } else {
                                    "已关闭开机自启".to_string()
                                };
                                self.push_log(self.status.clone());
                            }
                            Err(e) => {
                                self.status = format!("设置开机自启失败：{}", e);
                                self.push_log(format!("✘ {}", self.status.clone()));
                            }
                        }
                    }
                    let mut tray = self.settings.minimize_to_tray;
                    if ui
                        .checkbox(&mut tray, "点击关闭按钮时最小化到系统托盘")
                        .changed()
                    {
                        self.settings.minimize_to_tray = tray;
                        self.settings.save(&self.settings_path);
                        self.status = if tray {
                            "关闭窗口将最小化到系统托盘".to_string()
                        } else {
                            "关闭窗口将退出程序".to_string()
                        };
                        self.push_log(self.status.clone());
                    }
                    ui.add_space(8.0);
                    ui.label("全局停止快捷键（按下后停止所有正在运行的替换键组或脚本）");
                    let mut stop_changed = false;
                    let mut want_capture: Option<CaptureTarget> = None;
                    let mut want_cancel = false;
                    let capturing = self.capture_target;
                    capture_field(
                        ui,
                        capturing,
                        CaptureTarget::GlobalStop,
                        &mut self.settings.global_stop_key,
                        "点击后按键感应，默认 F12",
                        &mut stop_changed,
                        &mut want_capture,
                        &mut want_cancel,
                    );
                    if stop_changed {
                        self.settings.save(&self.settings_path);
                        self.apply_global_stop();
                        self.push_log(format!(
                            "全局停止键改为：{}",
                            self.settings.global_stop_key
                        ));
                    }
                    if want_cancel {
                        self.cancel_capture();
                    }
                    if let Some(t) = want_capture {
                        self.start_capture(t);
                    }
                    ui.add_space(6.0);
                    ui.label(
                        egui::RichText::new(
                            "托盘图标位于任务栏右下角：左键单击恢复窗口，右键菜单可显示窗口或退出。",
                        )
                        .weak()
                        .small(),
                    );
                });
            if !open {
                self.show_settings = false;
                if self.capture_target == Some(CaptureTarget::GlobalStop) {
                    self.cancel_capture();
                }
            }
        }

        // 关于窗口
        if self.show_about {
            let mut open = true;
            egui::Window::new("关于")
                .open(&mut open)
                .collapsible(false)
                .resizable(false)
                .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
                .show(ctx, |ui| {
                    ui.set_min_width(380.0);
                    ui.add_space(4.0);
                    ui.label(egui::RichText::new("AutoClickKey").heading());
                    ui.label(format!("当前版本：v{}", env!("CARGO_PKG_VERSION")));
                    ui.add_space(6.0);
                    if ui.link(sys::GITHUB_RELEASES_URL).clicked() {
                        sys::open_url(sys::GITHUB_RELEASES_URL);
                    }
                    ui.add_space(8.0);
                    ui.horizontal(|ui| {
                        let checking = matches!(self.update_state, UpdateState::Checking);
                        if ui
                            .add_enabled(!checking, egui::Button::new("检查更新"))
                            .clicked()
                        {
                            self.update_state = UpdateState::Checking;
                            let tx = self.update_tx.clone();
                            let ctx2 = ctx.clone();
                            std::thread::spawn(move || {
                                let res = sys::fetch_latest_release_tag();
                                let _ = tx.send(res);
                                ctx2.request_repaint();
                            });
                        }
                        if checking {
                            ui.spinner();
                            ui.label("正在检查…");
                        }
                    });
                    match &self.update_state {
                        UpdateState::Idle | UpdateState::Checking => {}
                        UpdateState::Done(Ok(tag)) => {
                            let cur = env!("CARGO_PKG_VERSION");
                            match sys::compare_versions(tag, cur) {
                                std::cmp::Ordering::Greater => {
                                    ui.colored_label(
                                        egui::Color32::from_rgb(220, 70, 70),
                                        format!("发现新版本 {}（当前 v{}）", tag, cur),
                                    );
                                }
                                std::cmp::Ordering::Equal => {
                                    ui.label(format!("已是最新版本（{}）", tag));
                                }
                                std::cmp::Ordering::Less => {
                                    ui.label(format!("当前 v{} 高于最新发布 {}", cur, tag));
                                }
                            };
                        }
                        UpdateState::Done(Err(e)) => {
                            ui.colored_label(
                                egui::Color32::from_rgb(220, 70, 70),
                                format!("检查失败：{}", e),
                            );
                        }
                    }
                });
            if !open {
                self.show_about = false;
            }
        }

        if self.capture_target.is_some() {
            ctx.request_repaint_after(Duration::from_millis(30));
        }
    }
}

fn setup_fonts(ctx: &egui::Context) {
    let mut fonts = egui::FontDefinitions::default();
    for path in [
        "C:/Windows/Fonts/msyh.ttc",
        "C:/Windows/Fonts/simhei.ttf",
        "C:/Windows/Fonts/simsun.ttc",
    ] {
        if let Ok(data) = std::fs::read(path) {
            fonts.font_data.insert(
                "cjk".to_owned(),
                std::sync::Arc::new(egui::FontData::from_owned(data)),
            );
            fonts
                .families
                .entry(egui::FontFamily::Proportional)
                .or_default()
                .insert(0, "cjk".to_owned());
            fonts
                .families
                .entry(egui::FontFamily::Monospace)
                .or_default()
                .push("cjk".to_owned());
            break;
        }
    }
    ctx.set_fonts(fonts);
}

fn exe_dir() -> PathBuf {
    std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(|p| p.to_path_buf()))
        .unwrap_or_else(|| PathBuf::from("."))
}

/// 追加一行日志到 exe 同目录的 log.txt，超过 2MB 轮转为 log.old.txt
fn log_line(line: &str) {
    use windows::Win32::System::SystemInformation::GetLocalTime;
    let t = unsafe { GetLocalTime() };
    let ts = format!(
        "{:04}-{:02}-{:02} {:02}:{:02}:{:02}",
        t.wYear, t.wMonth, t.wDay, t.wHour, t.wMinute, t.wSecond
    );
    let path = exe_dir().join("log.txt");
    if let Ok(meta) = std::fs::metadata(&path) {
        if meta.len() > 2 * 1024 * 1024 {
            let _ = std::fs::rename(&path, exe_dir().join("log.old.txt"));
        }
    }
    if let Ok(mut f) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&path)
    {
        let _ = writeln!(f, "[{}] {}", ts, line);
    }
}

fn load_rules(path: &PathBuf) -> Vec<Rule> {
    std::fs::read_to_string(path)
        .ok()
        .and_then(|s| serde_json::from_str::<Vec<Rule>>(&s).ok())
        .unwrap_or_default()
}

/// 单实例检查：已有实例时弹窗提示并返回 false
fn ensure_single_instance() -> bool {
    use windows::Win32::Foundation::{ERROR_ALREADY_EXISTS, GetLastError};
    use windows::Win32::System::Threading::CreateMutexW;
    use windows::Win32::UI::WindowsAndMessaging::{MB_ICONINFORMATION, MB_OK, MessageBoxW};
    use windows::core::w;
    unsafe {
        match CreateMutexW(None, false, w!("Local\\AutoClickKey_SingleInstance")) {
            Ok(handle) => {
                if GetLastError() == ERROR_ALREADY_EXISTS {
                    MessageBoxW(
                        None,
                        w!("AutoClickKey 已在运行，请勿重复启动。"),
                        w!("AutoClickKey"),
                        MB_OK | MB_ICONINFORMATION,
                    );
                    return false;
                }
                // 句柄随进程存活，进程退出时由系统自动释放（HANDLE 无 Drop，不会提前关闭）
                let _ = handle;
                true
            }
            Err(_) => true,
        }
    }
}

fn main() -> eframe::Result {
    if !ensure_single_instance() {
        return Ok(());
    }
    let s = shared();
    let (job_tx, job_rx) = std::sync::mpsc::channel::<u64>();
    *s.job_tx.lock().unwrap() = Some(job_tx);
    let (ui_tx, ui_rx) = std::sync::mpsc::channel::<UiMsg>();
    *s.ui_tx.lock().unwrap() = Some(ui_tx);

    worker::start(job_rx);
    hook::start_hooks();

    let data_path = exe_dir().join("rules.json");
    let mut rules = load_rules(&data_path);
    if rules.is_empty() {
        rules.push(Rule {
            id: 1,
            trigger: String::new(),
            replace: String::new(),
            script: String::new(),
            count: "1".to_string(),
            stop_key: String::new(),
            enabled: true,
        });
    }
    let next_id = rules.iter().map(|r| r.id).max().unwrap_or(0) + 1;

    let settings_path = exe_dir().join("settings.json");
    let mut settings = Settings::load(&settings_path);
    // 以注册表实际状态为准
    settings.auto_start = sys::is_auto_start();
    let (tray_tx, tray_rx) = std::sync::mpsc::channel::<TrayMsg>();
    let (update_tx, update_rx) = std::sync::mpsc::channel::<Result<String, String>>();

    let mut app = App {
        rules,
        selected: 0,
        capture_target: None,
        status: "就绪".to_string(),
        ui_rx,
        global_active: true,
        next_id,
        data_path,
        init_done: false,
        settings,
        settings_path,
        show_settings: false,
        show_about: false,
        _tray: None,
        tray_rx,
        update_state: UpdateState::Idle,
        update_tx,
        update_rx,
        hidden_to_tray: false,
        quitting: false,
    };
    app.sync();

    let win_w = 780.0f32;
    let win_h = 560.0f32;
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_inner_size([win_w, win_h])
            .with_min_inner_size([600.0, 420.0])
            .with_position(sys::centered_position(win_w, win_h))
            .with_icon(std::sync::Arc::new(icon::make_icon(64))),
        ..Default::default()
    };
    eframe::run_native(
        "AutoClickKey",
        options,
        Box::new(move |cc| {
            match sys::create_tray(cc.egui_ctx.clone(), tray_tx) {
                Ok(t) => app._tray = Some(t),
                Err(e) => log_line(&format!("✘ 创建系统托盘失败：{}", e)),
            }
            Ok(Box::new(app))
        }),
    )
}
