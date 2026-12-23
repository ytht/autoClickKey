//! 执行线程：收到规则 id 后按次数执行替换键组或 JS 脚本
use crate::hook::shared;
use crate::keys;
use crate::script;
use std::sync::atomic::Ordering;
use std::sync::mpsc::Receiver;
use std::time::Duration;

pub enum UiMsg {
    Started { desc: String },
    Finished { ok: bool, msg: String },
}

pub fn send_ui(msg: UiMsg) {
    let tx = shared().ui_tx.lock().unwrap().clone();
    if let Some(tx) = tx {
        let _ = tx.send(msg);
    }
}

pub fn start(rx: Receiver<u64>) {
    std::thread::spawn(move || {
        while let Ok(id) = rx.recv() {
            run_job(id);
        }
    });
}

fn run_job(id: u64) {
    let s = shared();
    let rule = {
        let rules = s.rules.lock().unwrap();
        rules.iter().find(|r| r.id == id).cloned()
    };
    let Some(rule) = rule else {
        s.running.store(false, Ordering::Relaxed);
        return;
    };

    let desc = if rule.trigger.trim().is_empty() {
        format!("规则 #{}", id)
    } else {
        rule.trigger.trim().to_string()
    };
    send_ui(UiMsg::Started { desc: desc.clone() });

    let count = match rule.count.trim() {
        "" => 1u32,
        x => x.parse::<u32>().unwrap_or(1),
    };
    let count = if count == 0 { u32::MAX } else { count };

    let mut ok = true;
    let mut msg = String::new();
    for _ in 0..count {
        if s.stop.load(Ordering::Relaxed) {
            msg = "已终止".to_string();
            break;
        }
        if !rule.script.trim().is_empty() {
            if let Err(e) = script::run_script(rule.script.trim()) {
                ok = false;
                msg = e;
                break;
            }
        } else {
            let ops = keys::parse_sequence(&rule.replace);
            if !keys::execute(&ops, &s.stop) {
                msg = "已终止".to_string();
                break;
            }
        }
        if s.stop.load(Ordering::Relaxed) {
            msg = "已终止".to_string();
            break;
        }
        if count > 1 {
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    s.running.store(false, Ordering::Relaxed);
    send_ui(UiMsg::Finished { ok, msg });
}
