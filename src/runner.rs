// src/runner.rs

use crate::app::{Engine, InteractiveEpisode};
use crossterm::{
    cursor,
    event::{DisableMouseCapture, EnableMouseCapture},
    terminal, ExecutableCommand,
};
use std::io::{stdout, Write};
use std::os::unix::io::AsRawFd;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::time::Duration;

/// 【P-episode】panic 收口的显式持有点（与 main.rs SOCKET_PATH 同款）：
/// panic hook 拿不到 Engine，只能靠这两个静态量夺回终端 + 杀组。
static EPISODE_PGID: AtomicU32 = AtomicU32::new(0);
static EPISODE_TTY: AtomicBool = AtomicBool::new(false);

pub fn drain_terminal_events() {
    let mut drain_count = 0;
    while crossterm::event::poll(Duration::ZERO).unwrap_or(false) && drain_count < 100 {
        let _ = crossterm::event::read();
        drain_count += 1;
    }
}

// ================= 终端操作（原四连逐字搬入，顺序不动） =================

fn suspend_tui() {
    let mut out = stdout();
    let _ = terminal::disable_raw_mode();
    let _ = out.execute(DisableMouseCapture);
    let _ = out.execute(terminal::LeaveAlternateScreen);
    let _ = out.execute(cursor::Show);
    let _ = out.flush();
}

/// 【§3.4】必须对真正的控制终端做，不能用 STDIN_FILENO：
/// `find … | stree` 时 stdin 是管道（main.rs:229-238 把它读成了数据集）。
fn open_tty() -> Option<std::fs::File> {
    std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open("/dev/tty")
        .ok()
}

/// 本进程此刻在后台组，tcsetpgrp 会收 SIGTTOU 被停住 → 临时忽略后还原。
/// SIGTTOU 不在 signal_hook 注册集合内（signal.rs:18），无冲突。
fn tcsetpgrp_guarded(fd: std::os::unix::io::RawFd, pgid: libc::pid_t) -> bool {
    unsafe {
        let prev = libc::signal(libc::SIGTTOU, libc::SIG_IGN);
        let rc = libc::tcsetpgrp(fd, pgid);
        libc::signal(libc::SIGTTOU, prev);
        rc == 0
    }
}

fn hand_over_terminal(pgid: u32) -> bool {
    let Some(tty) = open_tty() else { return false };
    if !tcsetpgrp_guarded(tty.as_raw_fd(), pgid as libc::pid_t) {
        return false;
    }
    // 交接窗口内子进程若已尝试读终端会收 SIGTTIN 停住，tcsetpgrp 不负责唤醒。
    // SIGCONT 对运行中进程是空操作、对停住的是恢复 —— 幂等补一发，消掉竞态。
    unsafe {
        libc::kill(-(pgid as libc::pid_t), libc::SIGCONT);
    }
    true
}

/// 夺回终端前台组。失败必须让调用方看见：在后台组做 termios / 读 tty 会收
/// SIGTTOU / SIGTTIN 被停住，表现为整个引擎静默冻死。
fn take_back_terminal() -> bool {
    let Some(tty) = open_tty() else {
        crate::log_error!("夺回终端失败：打不开 /dev/tty");
        return false;
    };
    let ok = tcsetpgrp_guarded(tty.as_raw_fd(), unsafe { libc::getpgrp() });
    if !ok {
        crate::log_error!(
            "tcsetpgrp 夺回失败: {} (pgid={})",
            std::io::Error::last_os_error(),
            unsafe { libc::getpgrp() }
        );
    }
    ok
}

/// 【D11】恢复序列写进调用方的 writer，**不 flush** —— 与随后的 force_full 帧合成一批写入。
/// 旧版用 stdout() 立即 flush，与帧之间隔着 event::poll 的 16ms 等待，那 16ms 是空 alt screen。
/// 返回 false = 终端没夺回，调用方不得再做任何终端 I/O。
pub fn restore_tui_into<W: Write>(out: &mut W) -> bool {
    if !take_back_terminal() {
        crate::log_error!("终端未夺回，跳过 TUI 恢复（引擎仍在后台组）");
        return false;
    }
    let _ = out.execute(terminal::EnterAlternateScreen);
    let _ = out.execute(EnableMouseCapture);
    let _ = out.execute(cursor::Hide);
    let _ = terminal::enable_raw_mode();
    true
}

// ================= 段落生命周期 =================

/// 【P-fg-exec】`cwd`：子进程工作目录（`@exec --cwd`）。None = 继承 stree 的启动目录
/// （引擎从不 chdir）。路径不存在 → `spawn` 返 Err → 走既有的失败分支（interactive 保持 None、
/// last_error 有值），调用方据此 Reject，不需要额外校验。
#[allow(clippy::too_many_arguments)]
pub(crate) fn spawn_episode(
    engine: &mut Engine,
    origin: u64,
    args: &[String],
    columns: u16,
    rows: u16,
    want_tty: bool,
    cwd: Option<&std::path::Path>,
) {
    use std::os::unix::process::CommandExt;

    // 降级探测必须先于 spawn：拿不到 /dev/tty 就不建独立组，退回旧 spawn 形状
    // （失败时保持旧行为，不猜）。daemon 门控无 TTY，恒建组。
    let own_group = if want_tty { open_tty().is_some() } else { true };

    let mut cmd = Command::new(&args[0]);
    cmd.args(&args[1..]);
    if let Some(dir) = cwd {
        cmd.current_dir(dir);
    }
    if own_group {
        cmd.process_group(0);
    }
    if !want_tty {
        // daemon 门控：stdin 断粮 + 注入来源端身份（与旧版逐位一致）。
        // 前台分支旧版不注入，此处保持不注入。
        cmd.stdin(Stdio::null());
        for (k, v) in engine.client_key_env_of(origin) {
            cmd.env(k, v);
        }
    }

    // 【A21 收口】前台管道输入（`find … | stree`）时继承的 stdin 是已 EOF 的管道，
    // 编辑器一读就退。既然已为 tcsetpgrp 判定打开过 /dev/tty，dup 一份给 stdin：
    // 交互命令永远拿到真终端。降级路径（open_tty 失败）不动 stdin，保持旧行为。
    let tty_stdin = if want_tty && own_group {
        open_tty()
    } else {
        None
    };
    if let Some(f) = &tty_stdin {
        cmd.stdin(Stdio::from(f.try_clone().expect("/dev/tty 可 dup")));
    }

    if want_tty {
        suspend_tui();
    }

    match cmd.spawn() {
        Ok(mut child) => {
            let pgid = if own_group { child.id() } else { 0 };
            let handed = want_tty && own_group && hand_over_terminal(pgid);
            if want_tty && own_group && !handed {
                let mut o = stdout();
                restore_tui_into(&mut o);
                let _ = o.flush();
                kill_episode(&mut child, pgid);
                engine.last_error = Some("无法把终端交给交互命令（tcsetpgrp 失败）".into());
                return;
            }
            EPISODE_PGID.store(pgid, Ordering::SeqCst);
            EPISODE_TTY.store(handed, Ordering::SeqCst);
            engine.interactive = Some(InteractiveEpisode {
                child,
                pgid,
                origin,
                dims: (columns, rows),
                tty_handed_over: handed,
            });
        }
        Err(e) => {
            if want_tty {
                let mut o = stdout();
                restore_tui_into(&mut o);
                let _ = o.flush();
            }
            engine.last_error = Some(format!("Failed to execute: {}", e));
        }
    }
}

pub fn note_episode_ended() {
    EPISODE_PGID.store(0, Ordering::SeqCst);
    EPISODE_TTY.store(false, Ordering::SeqCst);
}

/// 杀掉段落的整组（或降级路径的单个 child）。teardown 与 spawn 回滚共用同一份，
/// 避免两处各抄一遍、漏掉 pgid==0 判断。幂等：对已退出的组是 no-op。
fn kill_episode(child: &mut std::process::Child, pgid: u32) {
    if pgid != 0 {
        crate::exec::kill_process_group(pgid);
    }
    // 降级路径（pgid==0，/dev/tty 不可用）只杀 child；对 pgid!=0 也是幂等补刀
    let _ = child.kill();
    let _ = child.wait();
}

/// 退出路径：段落还在跑就杀整组（编辑器可能 fork 插件/`:!cmd`，只杀 child 会留孤儿）。
/// 正常收尾不调这里 —— 脚本自己留的后台任务是它的选择，引擎不替用户杀。
pub fn teardown_episode(engine: &mut Engine) -> bool {
    let Some(mut ep) = engine.interactive.take() else {
        return true; // 没有段落 = 终端归引擎，正常
    };
    let mut tty_ok = true;
    if ep.tty_handed_over && !take_back_terminal() {
        crate::log_error!("终端未夺回（teardown），引擎可能停在后台组");
        tty_ok = false;
    }
    kill_episode(&mut ep.child, ep.pgid);
    note_episode_ended();
    tty_ok
}

/// panic hook 专用：拿不到 Engine，按静态量兜底（无法 reap，进程随即退出，无害）。
pub fn panic_teardown() -> bool {
    let pgid = EPISODE_PGID.swap(0, Ordering::SeqCst);
    let tty = EPISODE_TTY.swap(false, Ordering::SeqCst);
    let mut tty_ok = true;
    if tty && !take_back_terminal() {
        crate::log_error!("panic: 终端未夺回，跳过后续终端恢复");
        tty_ok = false;
    }
    if pgid != 0 {
        crate::exec::kill_process_group(pgid);
    }
    tty_ok
}

// ================= 绑定分派 =================

/// origin = 触发这次绑定的事件来源端（I8）。
pub fn execute_binding(
    engine: &mut Engine,
    origin: u64,
    full_cmd_args: &[String],
    is_silent: bool,
    columns: u16,
    rows: u16,
) {
    // 【P10/E】RUN 帧分支 —— 逐字不动（attach 端本地执行，不占本地段落槽）
    if !is_silent && engine.attach_run_tx.is_some() {
        if let Some(tx) = &engine.attach_run_tx {
            fn shell_quote(s: &str) -> String {
                format!("'{}'", s.replace('\'', "'\\''"))
            }
            let env_vars = ["STATE_DIR", "STREE_COMMON_LIB", "VIEW_BIN"];
            let mut env_prefix = String::new();
            for var in &env_vars {
                if let Ok(val) = std::env::var(var) {
                    env_prefix.push_str(&format!("{}={} ", var, shell_quote(&val)));
                }
            }
            let cmd_body = full_cmd_args
                .iter()
                .map(|a| shell_quote(a))
                .collect::<Vec<_>>()
                .join(" ");
            let final_cmd = if env_prefix.is_empty() {
                cmd_body
            } else {
                format!("{}{}", env_prefix, cmd_body)
            };
            let _ = tx.send((origin, final_cmd));
            return;
        }
    }

    // 【P-episode A5】单槽：旧版靠主线程阻塞天然串行化，改异步后必须显式拒绝，
    // 否则并发子进程 = 语义扩张。
    if !is_silent && engine.interactive.is_some() {
        engine.warn_operator("已有交互命令在运行，本次绑定忽略");
        return;
    }

    if engine.is_daemon && !is_silent {
        // 【P-episode I1】原 status() 阻塞 → spawn + 登记；收尾在主循环 ingest 阶段。
        spawn_episode(engine, origin, full_cmd_args, columns, rows, false, None);
        return;
    }

    if is_silent {
        // 【防死锁修复 / P11 / P12a】静默线程分支 —— 逐字不动
        let args: Vec<String> = full_cmd_args.to_vec();
        let sink_env = engine.client_key_env_of(origin);
        std::thread::spawn(move || {
            let mut cmd = Command::new(&args[0]);
            cmd.args(&args[1..])
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null());
            for (k, v) in &sink_env {
                cmd.env(k, v);
            }
            let _ = cmd.status();
        });
        drain_terminal_events();
    } else {
        // 【P-episode I1/I2】前台：挂起 TUI + 建组 + 移交终端 + 登记，立即返回。
        spawn_episode(engine, origin, full_cmd_args, columns, rows, true, None);
    }
}
