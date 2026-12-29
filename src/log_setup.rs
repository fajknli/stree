// src/log_setup.rs
//! 极简文件日志：诊断信息只进文件，物理上不可能碰终端。
//! 设计纪律：前台 raw mode 下 stderr 一个字节都不许写。
use std::fs::{File, OpenOptions};
use std::io::Write;
use std::path::PathBuf;
use std::sync::{Mutex, OnceLock};

static LOG: OnceLock<Mutex<File>> = OnceLock::new();

/// 初始化。is_daemon=true 时跳过：daemon 的 stdio 已被父进程重定向到文件
/// （见 main.rs spawn_daemon_and_wait），再开一份是重复。
/// 返回日志路径（前台用，供 dup2 兜底）。
pub fn init(is_daemon: bool) -> Option<PathBuf> {
    if is_daemon {
        return None;
    }
    let p = crate::runtime::path_in_runtime(&format!("stree_{}.log", std::process::id())).ok()?;
    let f = OpenOptions::new().create(true).append(true).open(&p).ok()?;
    let _ = LOG.set(Mutex::new(f));
    Some(p)
}

pub(crate) fn write(level: &str, msg: &str) {
    let ts = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis();
    let line = format!("[{}] {} {}\n", ts, level, msg);
    if let Some(m) = LOG.get() {
        if let Ok(mut f) = m.lock() {
            let _ = f.write_all(line.as_bytes());
            return;
        }
    }
    // 兜底：daemon 的 stderr 已是文件（父进程重定向），写它安全；
    // 前台未 init 时静默丢弃 —— 宁可丢日志，绝不糊屏幕。
    if std::env::var("STREE_DAEMON_CHILD").is_ok() {
        let _ = std::io::stderr().write_all(line.as_bytes());
    }
}

#[macro_export]
macro_rules! log_warn  { ($($t:tt)*) => { $crate::log_setup::write("WARN",  &format!($($t)*)) }; }
#[macro_export]
macro_rules! log_error { ($($t:tt)*) => { $crate::log_setup::write("ERROR", &format!($($t)*)) }; }
#[macro_export]
macro_rules! log_info  { ($($t:tt)*) => { $crate::log_setup::write("INFO",  &format!($($t)*)) }; }
