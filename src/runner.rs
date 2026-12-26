// src/runner.rs

use crate::app::Engine;
use crossterm::{
    cursor,
    event::{DisableMouseCapture, EnableMouseCapture},
    terminal, ExecutableCommand,
};
use std::io::{stdout, Write};
use std::process::{Command, Stdio};
use std::time::Duration;

pub fn drain_terminal_events() {
    let mut drain_count = 0;
    while crossterm::event::poll(Duration::ZERO).unwrap_or(false) && drain_count < 100 {
        let _ = crossterm::event::read();
        drain_count += 1;
    }
}

/// origin = 触发这次绑定的事件来源端（I8：事件 origin 参数链，不读引擎里的共享游标）。
/// 它决定两件事：非静默绑定经 RUN 帧发回哪个端本地执行；脚本拿到哪个端的 STREE_CLIENT_KEY。
pub fn execute_binding(
    engine: &mut Engine,
    origin: u64,
    full_cmd_args: &[String],
    is_silent: bool,
    _columns: u16,
    _rows: u16,
) {
    // 【P10/E】attach 端按键触发的非静默绑定：交互式命令必须跑在按键来源端的本地终端。
    // 原路径在 daemon 门控下 stdin=null 执行（attach 用户完全看不到），在前台同进程场景
    // 也会误开在操作员终端。经 RUN 帧下发到该端客户端本地交互执行，客户端退出后
    // ExecDone 回执 → daemon 侧 post_interactive_refresh 统一刷新。
    // 【P12a 修正】判据从「来源端号是否为 0」改为 attach_run_tx 是否存在（= daemon 形态）：
    // daemon 的首个 attach 客户端继承 void 的 sink_id=0，旧判据会把它的非静默绑定
    // 误落到 daemon 门控分支（stdin=null 不可见执行）——RUN 帧永远轮不到 0 号端。
    if !is_silent && engine.attach_run_tx.is_some() {
        if let Some(tx) = &engine.attach_run_tx {
            // 【深度修复】Shell 转义辅助函数：处理单引号内的单引号
            fn shell_quote(s: &str) -> String {
                format!("'{}'", s.replace('\'', "'\\''"))
            }

            // 1. 处理环境变量前缀
            let env_vars = ["STATE_DIR", "STREE_COMMON_LIB", "VIEW_BIN"];
            let mut env_prefix = String::new();
            for var in &env_vars {
                if let Ok(val) = std::env::var(var) {
                    env_prefix.push_str(&format!("{}={} ", var, shell_quote(&val)));
                }
            }

            // 2. 处理命令主体：确保每个参数都被正确引用，防止空格导致参数错位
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

    let is_daemon = engine.is_daemon;

    if is_daemon && !is_silent {
        // 【daemon 门控】daemon 无本地 TTY：非静默分支里的"挂起 TUI 让出终端"四连
        // （disable_raw_mode / LeaveAlternateScreen / mouse / cursor）无从谈起，
        // 写给继承 stdout 只会污染日志。终端操作整段跳过，其余语义保留 ——
        // 同步阻塞照旧（status() 等命令跑完），命令照样执行、效果照样发生。
        // stdin 显式断粮：真正交互式的命令（vim/less）读到 EOF 立刻退出，不会挂死；
        // stdout/stderr 继承 daemon 的日志流（spawn_daemon_and_wait 已重定向）。
        // 【P12a】daemon 门控分支同样注入按键来源端身份（attach 端按 l 的静默脚本
        // 也能拿到 STREE_CLIENT_KEY）；无身份（前台/void）→ 空切片，环境与旧版逐位一致。
        let status = {
            let mut cmd = Command::new(&full_cmd_args[0]);
            cmd.args(&full_cmd_args[1..]).stdin(Stdio::null());
            for (k, v) in engine.client_key_env_of(origin) {
                cmd.env(k, v);
            }
            cmd.status()
        };

        match status {
            Ok(s) => {
                if !s.success() {
                    engine.last_error = Some(format!(
                        "Command exited with code {}",
                        s.code().unwrap_or(-1)
                    ));
                }
            }
            Err(e) => {
                engine.last_error = Some(format!("Failed to execute: {}", e));
            }
        }

        // 与前台非静默分支一致：命令结束后同步刷新引擎状态（前台版 L78-83）
        refresh_engine_state(engine, _columns, _rows);
        engine.mark_all_dirty();
        engine.needs_relayout = true;
        // daemon 无 crossterm 事件源，drain_terminal_events 无意义，跳过。
        return;
    }

    if is_silent {
        // 【防死锁修复】静默执行必须放入后台线程，绝不能用 status() 阻塞主线程！
        // 【P11】静默脚本完成不再向主循环发完成通知（原 async_exec_tx.send(()) → 主循环
        // 消费后全局 trigger_reload）。这条链是两个实锤病灶的根：
        //   1) TAB → focus 信号 → 静默脚本完成 → 全部树数据源重跑 → 任一非零退出码
        //      直接变成状态栏 "Err: reload from …: reload-hook 退出码非零: Some(2)"；
        //   2) 每个 @ 绑定按键（space/y/c/p/…）完成后都全量重跑所有树数据源 —— 纯浪费，
        //      且与脚本自己的 `stree update <Tree>` IPC 刷新双重竞速。
        // 刷新协议自此唯一：脚本要改树数据就自己 `stree update <Tree>`（引擎
        // handle_ipc_update 自带 选中重解析/View 广播/脏标记 完整链路）；
        // 显式整树重载仍保留 signal reload 路径（trigger_reload 不受影响）。
        let args: Vec<String> = full_cmd_args.to_vec();
        // 【P12a】按键来源端身份注入：attach 端按的键 → 脚本拿到 STREE_CLIENT_KEY，
        // 由此决定自己的持久状态与 IPC 推送落在哪个 per-sink 分区。
        // 前台/void（origin 没有登记 client_key）→ 空 Vec，Command 环境与旧版逐位一致。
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
        let mut out = stdout();

        // 1. 挂起 TUI，让出终端控制权给交互式程序
        let _ = terminal::disable_raw_mode();
        let _ = out.execute(DisableMouseCapture);
        let _ = out.execute(terminal::LeaveAlternateScreen);
        let _ = out.execute(cursor::Show);
        let _ = out.flush();

        // 2. 继承终端执行 (不捕获任何管道)
        let status = Command::new(&full_cmd_args[0])
            .args(&full_cmd_args[1..])
            .status();

        // 3. 恢复 TUI 接管
        let _ = out.execute(terminal::EnterAlternateScreen);
        let _ = out.execute(EnableMouseCapture);
        let _ = out.execute(cursor::Hide);
        let _ = terminal::enable_raw_mode();
        let _ = out.flush();

        match status {
            Ok(s) => {
                if !s.success() {
                    engine.last_error = Some(format!(
                        "Command exited with code {}",
                        s.code().unwrap_or(-1)
                    ));
                }
            }
            Err(e) => {
                engine.last_error = Some(format!("Failed to execute: {}", e));
            }
        }

        // 交互式命令(如 vim)退出后，直接在主线程同步刷新
        refresh_engine_state(engine, _columns, _rows);

        drain_terminal_events();
        engine.mark_all_dirty();
        engine.needs_relayout = true;
    }
}

// 引擎状态刷新的通用函数（【P10/E】主体迁 Engine::post_interactive_refresh，前台/客户端共用）
fn refresh_engine_state(engine: &mut Engine, columns: u16, rows: u16) {
    engine.post_interactive_refresh(columns, rows);
}
