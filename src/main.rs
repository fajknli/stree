// src/main.rs
//
// v1 daemon + attach 增量（对照原文件的改动点）：
// 1. `--daemon <key>`：父进程拉起 setsid 子进程，等注册表出现可 ping 的条目后退出（透传退出码）；
//    子进程跳过 stdin、无 TTY、跑 daemon 专用主循环。
// 2. `stree attach <key>`：投影——把当前终端变成 daemon 的屏幕
//    （键盘/resize 上行，渲染帧下行；Ctrl-Q 本地脱离）。
// 3. `stree ls`：读注册表 + ping 探活。
// 4. `stree update --key <key>`：从注册表解析 sock，跨 shell 操作 daemon。
// 5. 前台路径一行未动。
//
// v1 为什么不动渲染结构（对照源码核实，2a 手术推迟到 Phase 3 多投影时再做）：
// - buffer.rs diff_and_flush 每帧开头强制 SGR 复位 → 帧自带对齐能力；
// - ui/mod.rs render_all 在 needs_relayout 或 sink.prev_rects 为空时 force_full → 新投影 = 置 needs_relayout 即全量帧；
// - CURR/PREV buffer 尺寸不符自动重建 → 投影 resize 后布局/缓冲自愈。

mod app;
mod attach;
mod config;
mod exec;
mod ipc;
mod layout;
mod log_setup;
mod protocol;
mod registry;
mod runner;
mod runtime;
mod search;
mod signal;
mod style;
mod tree;
mod ui;

use clap::{Parser, Subcommand};
use crossterm::event::{self, DisableMouseCapture, EnableMouseCapture, Event};
use crossterm::{terminal, ExecutableCommand};
use std::io::{self, stdout, IsTerminal, Read, Write};
use std::time::Duration;
use ui::RenderSink; // 【2a 步骤 4b】sink 的 trait 方法（set_term_size 等）需要 trait 在作用域

/// 本进程 IPC socket 路径的显式持有点（panic hook 清理用）。
/// 【还债】退出清理不再依赖 $STREE_SOCK 环境变量（可能被外部改动/缺失）。
static SOCKET_PATH: std::sync::OnceLock<String> = std::sync::OnceLock::new();

#[derive(Parser, Debug)]
#[command(author, version, about, long_about = None)]
struct Cli {
    #[command(subcommand)]
    command: Option<Commands>,

    #[arg(long)]
    relations: Option<String>,

    /// 布局字符串，可多次声明。声明顺序即 Z 轴渲染顺序。
    /// 无前缀: 全屏 Flexbox 布局 (Z=0)
    /// @(x,y) 前缀: 屏幕绝对定位浮动布局 (Z=N)
    /// 例: --layout "horizontal(area(30%):Tree, area(70%):Preview)"
    ///     --layout "@(10,5) area(40,15)[box]:Popup"
    #[arg(long = "layout", action = clap::ArgAction::Append)]
    layouts: Vec<String>,

    #[arg(long = "tree", action = clap::ArgAction::Append)]
    trees: Vec<String>,
    #[arg(long = "view", action = clap::ArgAction::Append)]
    views: Vec<String>,
    #[arg(long = "statusbar", action = clap::ArgAction::Append)]
    statusbars: Vec<String>,
    #[arg(long = "input", action = clap::ArgAction::Append)]
    inputs: Vec<String>,

    #[arg(long = "on", action = clap::ArgAction::Append)]
    ons: Vec<String>,

    #[arg(long = "border-chars", action = clap::ArgAction::Append)]
    border_chars: Vec<String>,
    #[arg(long, default_value = "")]
    status_col: String,
    /// 自定义 UI 颜色主题。
    /// 支持的键: border_focused, border_unfocused, view_focused, view_unfocused,
    /// statusbar_fg, input_prefix, input_buffer, selected_bg, error_fg, error_bg, empty_data_fg
    /// 格式: "border_focused=#a9b5d5,border_unfocused=#565d7e"
    #[arg(long = "ui-colors", default_value = "")]
    ui_colors: String,
    #[arg(long)]
    select: Option<String>,
    #[arg(long = "no-mouse", action = clap::ArgAction::SetTrue)]
    no_mouse: bool,
    #[arg(long, default_value_t = 1)]
    scroll_step: u8,
    #[arg(long, default_value_t = 1000)]
    max_lines: usize,

    /// 无头守护模式：以 key 注册到注册表。父进程等 daemon 就绪后退出（退出码透传）。
    /// 数据集必须由 --tree "Name:cmd" 提供（daemon 跳过 stdin）。
    #[arg(long = "daemon")]
    daemon: Option<String>,
}

#[derive(Subcommand, Debug)]
enum Commands {
    Update {
        target: String,
        /// 指定 daemon key（从注册表解析 sock）；不指定则用 $STREE_SOCK
        #[arg(long)]
        key: Option<String>,
        /// 【P12b】定向数据面：写入该 client_key 的分区（缺省 = 全局）。
        /// 脚本从 $STREE_CLIENT_KEY 取值回填。
        #[arg(long)]
        sink: Option<String>,
        /// 【P13 Clean Slate】同帧原子提交的选中 id：数据落地后立即应用，零中间帧
        #[arg(long)]
        after_select: Option<String>,
        /// 【P13 Clean Slate】同帧原子提交的树标题
        #[arg(long)]
        after_title: Option<String>,
        /// 【流式】保持连接持续推帧：stdin 每行一帧，EOF 结束。
        #[arg(long)]
        follow: bool,
        /// 【像素流】WxH：stdin 每 W*H*4 字节一帧 RGBA，引擎重采样填满窗格。隐含 --follow。
        #[arg(long)]
        pixels: Option<String>,
        /// 【Phase2】多行文本帧分隔：以 \0 为帧边界（默认行分隔只适合单行帧）。隐含 --follow。
        #[arg(long)]
        nul: bool,
        /// 【P-fg-exec】仅配合 target=@exec：子进程的工作目录。引擎从不 chdir，
        /// 不指定时继承 stree 的启动目录（不是浏览目录）。
        #[arg(long)]
        cwd: Option<String>,
    },
    /// 列出注册表中的 stree 实例（ping 探活）
    Ls,
    /// 投影：连上 daemon，把当前终端变成它的屏幕
    Attach {
        key: String,
        /// 【P12 可控改造】显式指定会话名。不指定则每次生成全新随机 key（完全独立）。
        /// 指定后，多个 attach 共享同一 client_key，实现 tmux 式的会话恢复/共享。
        #[arg(long)]
        session: Option<String>,
    },
    /// 向运行中的 daemon 发送 SIGTERM，走统一 daemon_shutdown 收口（清 socket + 注册表）
    Kill { key: String },
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let cli = Cli::parse();
    let is_daemon = cli.daemon.is_some() && std::env::var("STREE_DAEMON_CHILD").is_ok();
    let _log_path = log_setup::init(is_daemon);

    if let Some(Commands::Update {
        target,
        key,
        sink,
        after_select,
        after_title,
        follow,
        pixels,
        nul,
        cwd,
    }) = cli.command
    {
        return ipc::run_ctrl_command(
            &target,
            key.as_deref(),
            sink.as_deref(),
            after_select.as_deref(),
            after_title.as_deref(),
            follow,
            pixels.as_deref(),
            nul,
            cwd.as_deref(),
        );
    }
    if let Some(Commands::Ls) = cli.command {
        return cmd_ls();
    }
    if let Some(Commands::Attach { key, session }) = cli.command {
        return attach::run_attach_client(&key, session.as_deref());
    }
    if let Some(Commands::Kill { key }) = cli.command {
        return cmd_kill(&key);
    }

    // ---- daemon 拆分：父进程只负责拉起 + 等就绪 + 透传退出码；子进程真正当 daemon ----
    if let Some(key) = cli.daemon.clone() {
        if std::env::var("STREE_DAEMON_CHILD").is_err() {
            return spawn_daemon_and_wait(&key);
        }
    }
    let daemon_key: Option<String> = cli.daemon.clone();

    let original_hook = std::panic::take_hook();
    let hook_key = daemon_key.clone();
    let hook_is_daemon = daemon_key.is_some();
    std::panic::set_hook(Box::new(move |panic_info| {
        let tty_ok = crate::runner::panic_teardown(); // 【P-episode】先夺回终端 + 杀组
                                                      // 只有终端夺回了才做终端恢复——否则 disable_raw_mode 会在后台组收 SIGTTOU 停住，panic 都退不出去
        if !hook_is_daemon && tty_ok {
            let _ = terminal::disable_raw_mode();
            let _ = stdout().execute(DisableMouseCapture);
            let _ = stdout().execute(terminal::LeaveAlternateScreen);
            let _ = stdout().execute(crossterm::cursor::Show);
        }
        // socket 清理走显式持有路径，不再依赖 $STREE_SOCK 环境变量
        if let Some(p) = SOCKET_PATH.get() {
            let _ = std::fs::remove_file(p);
        }
        if let Some(k) = &hook_key {
            let _ = registry::remove(k, std::process::id());
        }
        original_hook(panic_info);
    }));

    let mut ipc_server = ipc::IpcServer::new()?;
    let _ = SOCKET_PATH.set(ipc_server.socket_path.clone());
    std::env::set_var("STREE_SOCK", ipc_server.socket_path.clone());

    if let Err(e) = signal::init_signal_handler() {
        log_warn!("信号监听初始化失败: {}", e); // 不再碰终端
    }

    // 解析多图层布局
    let layout_strings = if cli.layouts.is_empty() {
        vec!["area:Main".to_string()]
    } else {
        cli.layouts.clone()
    };

    let key_bindings = config::BindConfig::parse(&cli.ons);
    // 【语义修正 v2.1】撤销 remap_quit_for_daemon：q 一律保持 __EXIT__（"关闭我的界面"）。
    // daemon 下由 event_handler 分派处解释为断开当前投影（会话继续）；终结会话的键盘入口
    // 只剩用户显式绑定的 __DAEMON_EXIT__，命令行入口是 stree kill <key>。

    // 【daemon 修复】无头模式跳过 stdin：nohup / ssh 无终端 / 管道未关闭的父进程
    // 会让 read_to_string 永久阻塞。数据集一律由 --tree "Name:cmd" 提供（照旧同步执行，与前台一致）。
    let full_dataset = if daemon_key.is_some() {
        protocol::Dataset::new()
    } else if std::io::stdin().is_terminal() {
        protocol::Dataset::new()
    } else {
        let mut input = String::new();
        io::stdin().read_to_string(&mut input)?;
        let cursor = std::io::Cursor::new(input);
        protocol::parse_entities(cursor)?
    };

    let style_engine = style::StyleEngine::parse(&cli.status_col);

    let engine_config = app::EngineConfig {
        initial_dataset: full_dataset,
        layout_strings,
        key_bindings,
        mouse_enabled: !cli.no_mouse,
        border_chars: cli.border_chars,
        trees: cli.trees,
        views: cli.views,
        statusbars: cli.statusbars,
        inputs: cli.inputs,
        relations_path: cli.relations.clone(),
        max_lines: cli.max_lines,
        ui_colors: cli.ui_colors,
    };

    let mut engine = app::Engine::new(engine_config);

    if let Some(ref id) = cli.select {
        let focused_name = if let app::Focus::Component(name) = &*engine.focus.current {
            name.clone()
        } else {
            String::new()
        };
        if !focused_name.is_empty() {
            // operator 的启动选中意图：写蓝本种子（此刻还没有在线端），之后附着的端据此播种
            engine.operator_select(
                &focused_name,
                id,
                app::engine::write::BroadcastScope::All,
                0,
                0,
            );
        }
    }

    // ---- daemon 分支：无 TTY；注册表条目在 Engine 就绪后才写入 ----
    if let Some(key) = &daemon_key {
        engine.is_daemon = true;
        let attach_server = attach::AttachServer::new()?;
        registry::register(&registry::Entry {
            key: key.clone(),
            pid: std::process::id(),
            sock: ipc_server.socket_path.clone(),
            attach_sock: attach_server.socket_path.clone(),
            started_at: std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_secs(),
        })?;
        return run_daemon_loop(
            engine,
            ipc_server,
            style_engine,
            attach_server,
            key,
            cli.scroll_step,
        );
    }

    stdout().execute(terminal::EnterAlternateScreen)?;
    stdout().execute(EnableMouseCapture)?;
    stdout().execute(crossterm::cursor::Hide)?;
    terminal::enable_raw_mode()?;

    let scroll_step = cli.scroll_step;

    // 前台也把 libc 层的 stderr/stdout 定向到日志文件：
    // 任何第三方/未来遗漏的 eprintln 都不会糊到 raw mode 屏幕上
    if let Some(p) = &_log_path {
        if let Ok(f) = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(p)
        {
            use std::os::unix::io::AsRawFd;
            unsafe {
                libc::dup2(f.as_raw_fd(), libc::STDERR_FILENO);
            }
            // stdout 保留：main.rs:530 退出时 println! 打印选中 id 是设计行为
        }
    }

    // 【性能优化】将事件队列移到循环外，避免每帧分配内存
    let mut key_events: Vec<crossterm::event::KeyEvent> = Vec::with_capacity(16);
    let mut mouse_events: Vec<crossterm::event::MouseEvent> = Vec::with_capacity(16);

    // 【优化1】将 BufWriter 移出主循环，避免每帧重复分配和析构
    let mut out = std::io::BufWriter::new(stdout());

    // 【2a 步骤 4b】渲染 sink：diff 基准 / 双缓冲 / 光标 / 尺寸，跨帧持有（trait RenderSink 的 v1 实现）
    let mut sink = ui::BasicSink::default();

    'main_loop: loop {
        if signal::check_and_clear_quit() {
            break 'main_loop;
        }

        // 【I3】完成事件先于传输帧。终端恢复写进 out，与首帧同批 flush（D11）。
        // 【P-fg-exec I6】先给 parked 的 @exec 请求方写回执：它活着 ⇒ 刷新归它；
        // 没有 parked ⇒ 引擎兜底（键绑定路径与旧版逐位一致）。
        if let Some((origin, dims)) = engine.poll_interactive_episode() {
            if runner::restore_tui_into(&mut out) {
                runner::drain_terminal_events();
            }
            let requestor_alive = ipc_server.finish_parked();
            engine.complete_episode(origin, dims, requestor_alive);
        }

        let owned_by_child = engine.terminal_owned_by_child();

        // 【A9】终端归子进程：不读尺寸、不判 layout_changed（旧版阻塞期间同样不读）。
        // 恢复后下一 tick 自然读到新尺寸 → layout_changed → force_full。
        let (columns, rows) = if owned_by_child {
            engine.prev_term_size
        } else {
            match crossterm::terminal::size() {
                Ok(s) if s.0 > 0 && s.1 > 0 => s,
                _ => {
                    std::thread::sleep(Duration::from_millis(100));
                    continue;
                }
            }
        };
        let layout_changed = !owned_by_child && (columns, rows) != engine.prev_term_size;
        if layout_changed {
            if engine.layout.window_rect_overrides_dims == engine.prev_term_size {
                engine.layout.window_rect_overrides.clear();
                engine.layout.window_rect_overrides_dims = (0, 0);
            }
            engine.prev_term_size = (columns, rows);
            engine.needs_relayout = true;
            engine.mark_all_dirty();
        }
        sink.set_term_size(ui::TermSize { columns, rows });
        // 【阶段 2-1】端就位：帧起点播种交互面（与 daemon_sink_pass 同一处位置；幂等）
        engine.ensure_projection_seeded(sink.sink_id());

        if signal::check_and_clear_reload() {
            engine.overlay_stack.clear();
            engine.trigger_reload();
        }

        // 【P-fg-exec】@exec 在此受理并 spawn（引擎此刻在前台组，tcsetpgrp 合法）。
        // 返回 true = 有 parked 请求方死亡（连接 EOF）⇒ 撤销 episode（I2 三一）。
        let parked_died = ipc_server.try_accept_and_poll(|frame| {
            engine.handle_ipc_update(&frame.target, &frame.data, &frame.meta, columns, rows)
        });

        // 【P-fg-exec I2】撤销序列：请求方死了，episode 必须跟着结束。
        // teardown 只杀组 + 夺回终端，不做 TUI 恢复（它此前只在进程退出路径用过）；
        // 这是第一次在「引擎继续运行」前提下调用 ⇒ 必须补齐到与正常收尾同态：
        // 恢复 TUI + force_full，否则屏幕停在 suspend 态。
        if parked_died && engine.interactive.is_some() {
            if runner::teardown_episode(&mut engine) {
                let _ = runner::restore_tui_into(&mut out);
            }
            engine.needs_relayout = true;
            engine.mark_all_dirty();
        }

        engine.drain_async_channels(sink.sink_id(), columns, rows);

        // 【P-episode I2】终端归子进程：不布局、不读键盘、不渲染。
        // IPC 照常 apply（所以 OK 语义不变，仍是"已应用"），只是画不出去。
        // 【P-fg-exec I3】门控必须读活值：顶部的 owned_by_child 只是快照，供 size/layout 用；
        // 上面的 IPC drain 可能刚 spawn 了 @exec，若放行进 event::poll/read，
        // 后台组读控制终端会收 SIGTTIN 被停住 ⇒ 主循环冻死、收不了尸、还不回终端。
        if engine.terminal_owned_by_child() {
            std::thread::sleep(Duration::from_millis(16));
            continue;
        }

        // ==========================================
        // 1. 布局系统：只计算一次，得到物理真相
        // ==========================================
        // 【新增】在计算布局前，先解析 Auto 高度
        engine.precalculate_auto_sizes(sink.sink_id(), columns, rows);

        let mut all_rects = engine.layout.calc_all_rects(columns, rows);

        engine.rebuild_draggable_edges(columns, rows);

        // 【重构】将拖拽逻辑委托给引擎处理，main.rs 保持清爽
        engine.process_drag_frame(&mut all_rects, columns, rows);

        let mut view_rects_info = std::collections::HashMap::new();

        // View 与 Tree 窗口都记（View：滚动钳制；Tree：选中跟随滚动的视口高度）
        for (rect, name, border, _z) in all_rects.iter() {
            if let Some(app::Component::View(_) | app::Component::Tree(_)) =
                engine.components.get(name)
            {
                let (inner_w, inner_h) = crate::layout::content_size(rect, *border);
                view_rects_info.insert(name.clone(), (inner_h as usize, inner_w, inner_h));
            }
        }
        engine.update_view_rects(sink.sink_id(), view_rects_info);

        // ==========================================
        // 2. 事件处理 (拖拽系统：纯物理拦截)
        // ==========================================
        // 【D11】有已知待提交的全量重绘时不等输入：等 16ms 只是把恢复后的空屏多留一帧。
        let poll_timeout = if engine.needs_relayout {
            Duration::ZERO
        } else {
            Duration::from_millis(16)
        };

        if event::poll(poll_timeout)? {
            key_events.clear();
            mouse_events.clear();

            // 防御 crossterm 合并按键的 OSC 过滤状态机
            let mut osc_state = 0; // 0=正常, 1=看到了ESC, 2=确认在OSC序列中, 3=OSC中看到了ESC

            loop {
                match event::read()? {
                    Event::Key(k) => {
                        match osc_state {
                            0 => {
                                // 【关键修复】同时拦截单独的 Esc 和 crossterm 合并的 Alt+]
                                if k.code == crossterm::event::KeyCode::Esc {
                                    osc_state = 1;
                                } else if k.code == crossterm::event::KeyCode::Char(']')
                                    && k.modifiers.contains(crossterm::event::KeyModifiers::ALT)
                                {
                                    osc_state = 2; // 捕获到合并键，直接进入丢弃模式
                                } else {
                                    key_events.push(k);
                                }
                            }
                            1 => {
                                if k.code == crossterm::event::KeyCode::Char(']') {
                                    osc_state = 2;
                                } else {
                                    key_events.push(crossterm::event::KeyEvent {
                                        code: crossterm::event::KeyCode::Esc,
                                        modifiers: crossterm::event::KeyModifiers::NONE,
                                        kind: crossterm::event::KeyEventKind::Press,
                                        state: crossterm::event::KeyEventState::NONE,
                                    });
                                    if k.code != crossterm::event::KeyCode::Esc {
                                        key_events.push(k);
                                        osc_state = 0;
                                    }
                                }
                            }
                            2 => {
                                // 在 OSC 序列内部，丢弃所有字符
                                if k.code == crossterm::event::KeyCode::Char('\u{7}') {
                                    osc_state = 0; // 遇到 BEL，结束
                                } else if k.code == crossterm::event::KeyCode::Esc {
                                    osc_state = 3;
                                }
                            }
                            3 => {
                                if k.code == crossterm::event::KeyCode::Char('\\') {
                                    osc_state = 0;
                                } else {
                                    osc_state = 0;
                                }
                            }
                            _ => {}
                        }
                    }
                    Event::Mouse(m) => {
                        if osc_state == 1 {
                            key_events.push(crossterm::event::KeyEvent {
                                code: crossterm::event::KeyCode::Esc,
                                modifiers: crossterm::event::KeyModifiers::NONE,
                                kind: crossterm::event::KeyEventKind::Press,
                                state: crossterm::event::KeyEventState::NONE,
                            });
                            osc_state = 0;
                        }

                        if matches!(m.kind, crossterm::event::MouseEventKind::Moved) {
                            // 只合并纯粹的悬停移动，绝对不合并 Drag，防止右键拖拽漏选！
                            let should_replace = if let Some(last_m) = mouse_events.last() {
                                matches!(last_m.kind, crossterm::event::MouseEventKind::Moved)
                            } else {
                                false
                            };

                            if should_replace {
                                *mouse_events.last_mut().unwrap() = m;
                            } else {
                                mouse_events.push(m);
                            }
                        } else {
                            mouse_events.push(m);
                        }
                    }
                    _ => {}
                }

                if !event::poll(Duration::ZERO)? {
                    break;
                }
                if key_events.len() + mouse_events.len() > 50 {
                    break;
                }
                if engine.drag.resize_target.is_some() {
                    if let Some(last_m) = mouse_events.last() {
                        if matches!(
                            last_m.kind,
                            crossterm::event::MouseEventKind::Drag(_)
                                | crossterm::event::MouseEventKind::Moved
                        ) {
                            break;
                        }
                    }
                }
            }

            if osc_state == 1 {
                key_events.push(crossterm::event::KeyEvent {
                    code: crossterm::event::KeyCode::Esc,
                    modifiers: crossterm::event::KeyModifiers::NONE,
                    kind: crossterm::event::KeyEventKind::Press,
                    state: crossterm::event::KeyEventState::NONE,
                });
            }

            for key_event in &key_events {
                // 【R3】事件 origin = 本地 sink；选中写入按它落端
                if engine.handle_key_event(sink.sink_id(), key_event, &all_rects, columns, rows) {
                    break 'main_loop;
                }
            }
            for mouse_event in &mouse_events {
                engine.handle_mouse_event(
                    sink.sink_id(),
                    mouse_event,
                    &all_rects,
                    columns,
                    rows,
                    scroll_step,
                    layout_changed,
                );
            }
        }

        // 【I2 修正】所有权可在本 tick 的 apply 阶段翻转（按键 → execute_binding →
        // spawn + 移交终端）。顶部快照只能用于 size/layout 决策，不能作渲染门控 ——
        // 否则移交后同一 tick 仍会把引擎画布写到子进程的屏幕上。门控必须在用点求值。
        if engine.terminal_owned_by_child() {
            std::thread::sleep(Duration::from_millis(16));
            continue;
        }

        // ==========================================
        // 3. 渲染 (渲染器只看 all_rects，不知道谁改了它)
        // ==========================================

        // 【关键修复】事件可能改变了图层显隐状态，如果触发了全屏重绘(needs_relayout 置位)，
        // 必须重算 all_rects，确保渲染的是最新的布局真相，不留空白！
        if engine.needs_relayout {
            all_rects = engine.layout.calc_all_rects(columns, rows);
        }

        // 【重构】清理过期的状态栏临时消息
        engine.expire_status_messages();

        // 【优化】在渲染前统一处理积压的状态变更
        engine.flush_pending_updates(sink.sink_id(), columns, rows);

        // 【新增】预计算状态栏文本
        engine.update_status_bars(sink.sink_id(), columns, rows, &all_rects);

        // 【重构】统一收口异步视图接收逻辑
        engine.process_async_view_updates(columns, rows);

        // 【重构】初始化引擎状态
        engine.initialize_if_needed(sink.sink_id(), columns, rows);

        let mut ctx = ui::RenderCtx {
            engine: &mut engine,
            style_engine: &style_engine,
        };

        // 【优化2】直接使用外部的 out，不再重复创建
        if let Err(e) = ui::render_all(&mut ctx, &mut sink, &all_rects, &mut out) {
            terminal::disable_raw_mode()?;
            stdout().execute(DisableMouseCapture)?;
            stdout().execute(terminal::LeaveAlternateScreen)?;
            return Err(e.into());
        }

        // 【优化3】确保每帧渲染后刷新缓冲区到终端
        out.flush()?;
    }

    let tty_ok = runner::teardown_episode(&mut engine); // 【A8】段落还在跑：杀整组
    if tty_ok {
        terminal::disable_raw_mode()?;
        stdout().execute(DisableMouseCapture)?;
        stdout().execute(crossterm::cursor::Show)?;
        stdout().execute(terminal::LeaveAlternateScreen)?;
    }
    let _ = std::fs::remove_file(std::env::var("STREE_SOCK").unwrap_or_default());

    // 【P9】前台退出打印 = sink 0 生效焦点的生效选中（TAB/点击现走覆盖层，全局字段可能滞后）
    // 退出打印无事件上下文：读活动端生效焦点（同 P9 口径）。
    if let Some(name) = engine.focused_view_of(0) {
        if let Some(app::Component::Tree(_)) = engine.components.get(&name) {
            let (sel_id, _) = engine.tree_selection_of(0, &name);
            if let Some(id) = sel_id {
                println!("{}", id);
            }
        }
    }
    Ok(())
}

// ============================================================
// daemon 侧（新增，前台代码一行未动）
// ============================================================

/// 父进程：setsid 拉起子进程，等它注册并可 ping，然后退出（透传退出码）。
/// 幂等：同 key 已有活实例时直接成功返回。
fn spawn_daemon_and_wait(key: &str) -> Result<(), Box<dyn std::error::Error>> {
    if registry::lookup_alive(key)?.is_some() {
        println!("[stree-daemon] '{}' already running", key);
        return Ok(());
    }

    let exe = std::env::current_exe()?;
    let mut cmd = std::process::Command::new(&exe);
    for arg in std::env::args_os().skip(1) {
        cmd.arg(arg);
    }
    cmd.env("STREE_DAEMON_CHILD", "1")
        .stdin(std::process::Stdio::null());

    // 【stdio 策略】daemon 无 TTY：stdout/stderr 重定向到运行目录日志（追加），
    // 同步阻塞命令的输出 / panic 信息都有落盘处可查；打开失败则保持继承（旧行为）。
    let log_path =
        runtime::path_in_runtime(&format!("stree_daemon_{}.log", runtime::sanitize_key(key)))?;
    if let Ok(log_file) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&log_path)
    {
        let stderr_file = log_file.try_clone()?;
        cmd.stdout(std::process::Stdio::from(log_file));
        cmd.stderr(std::process::Stdio::from(stderr_file));
    }
    if std::io::stderr().is_terminal() {
        eprintln!("[stree-daemon] 日志: {}", log_path.display());
    }

    // setsid：脱离 controlling terminal。tmux kill-session 的 SIGHUP 传不到子进程。
    {
        use std::os::unix::process::CommandExt;
        unsafe {
            cmd.pre_exec(|| {
                libc::setsid();
                Ok(())
            });
        }
    }

    let mut child = cmd.spawn()?;

    // 就绪判定 = 注册表条目 ping 得通（即 Engine 已就绪）。
    // 慢数据源可放大：STREE_DAEMON_READY_TIMEOUT=120（秒）。
    let ready_timeout: u64 = std::env::var("STREE_DAEMON_READY_TIMEOUT")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(15);
    let started = std::time::Instant::now();

    loop {
        if registry::lookup_alive(key)?.is_some() {
            // daemon 已注册且可达；父进程退出，子进程由 init 接管。
            return Ok(());
        }
        if let Some(status) = child.try_wait()? {
            // 子进程先死（参数错/解析失败/源命令失败）：透传退出码
            std::process::exit(status.code().unwrap_or(1));
        }
        if started.elapsed() > Duration::from_secs(ready_timeout) {
            let _ = child.kill();
            let _ = child.wait();
            return Err(format!(
                "[stree-daemon] '{}' 未在 {}s 内完成注册（数据源太慢可设 STREE_DAEMON_READY_TIMEOUT；日志见 {}）",
                key, ready_timeout, log_path.display()
            ).into());
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// 【P2】per-sink 布局缓存：旗标净 + 指纹/尺寸不变时跳过确定性布局管线
/// （precalculate/calc_all_rects/rebuild_draggable 输出恒等，跳过 = 同值；【P4b】drag 推进
/// 不属此列——tiled 首动只改 drag 坐标不进指纹，已移出缓存门控，见 daemon_sink_pass 内注）。
/// 空态 dims=(0,0)：永不相等 → 首跑必 miss。
struct SinkLayoutCache {
    dims: (u16, u16),
    fingerprint: u64,
    rects: Vec<(
        crate::layout::WindowRect,
        String,
        crate::layout::BorderStyle,
        usize,
    )>,
    view_info: std::collections::HashMap<String, (usize, u16, u16)>,
}

impl SinkLayoutCache {
    fn empty() -> Self {
        Self {
            dims: (0, 0),
            fingerprint: 0,
            rects: Vec::new(),
            view_info: std::collections::HashMap::new(),
        }
    }
}

/// daemon 主循环：前台循环的变体。
/// 与前台的差异只有三处：
/// 1. 无 crossterm::terminal::size() —— 尺寸来自投影上报（v1 默认 80x24）；
/// 2. 无 event::poll —— 键盘来自投影上行，在布局真相算完之后处理（与前台事件位置对应）；
/// 3. 渲染输出装帧下发（attach），无投影时丢弃。
fn run_daemon_loop(
    mut engine: app::Engine,
    mut ipc_server: ipc::IpcServer,
    style_engine: style::StyleEngine,
    mut attach: attach::AttachServer,
    daemon_key: &str,
    scroll_step: u8, // 【P4】鼠标滚轮步长（与前台共用 cli.scroll_step）
) -> Result<(), Box<dyn std::error::Error>> {
    // v1 默认虚拟尺寸；投影 attach 后由其上报的真实尺寸覆盖
    let mut columns: u16 = 80;
    let mut rows: u16 = 24;
    engine.prev_term_size = (columns, rows);
    engine.mark_all_dirty();

    // 帧输出桶：渲染字节先落这里，再由 AttachServer 装帧下发
    let mut frame_out: Vec<u8> = Vec::with_capacity(64 * 1024);

    // 【P1】渲染 sink 集：每个 attach 客户端一个（v1 单投影 = 恰好一个 id=0）。
    // 断开即删，id 单调不回收；会话模型 = screen -x 共享会话（视口独立、逻辑态共享，见 PHASE2-DESIGN）。
    let mut sinks: std::collections::BTreeMap<u64, ui::BasicSink> =
        std::collections::BTreeMap::new();

    // 无会话空转用的虚拟 sink（v1 单 sink 语义的直接继承者：id=0，缓冲跨 tick 持有；
    // 首端接入后其新 sink 恰好同键 id=0，per-sink 演示态无缝续用）
    let mut void_sink = ui::BasicSink::default();

    // 【P2】per-sink 布局缓存（键随 sink 生灭；void 管线独立一份，不与会话串态）
    let mut sink_layouts: std::collections::BTreeMap<u64, SinkLayoutCache> =
        std::collections::BTreeMap::new();
    let mut void_layout = SinkLayoutCache::empty();

    // 【P10/E】RUN 通道：attach 键触发的非静默绑定下发到来源端本地交互执行（客户端 RUN 帧）
    let (run_tx, run_rx) = std::sync::mpsc::channel::<(u64, String)>();
    engine.attach_run_tx = Some(run_tx);

    'main_loop: loop {
        if signal::check_and_clear_quit() {
            break 'main_loop;
        }
        if signal::check_and_clear_reload() {
            engine.overlay_stack.clear();
            engine.trigger_reload();
        }

        // ---- 【P-episode I3】ingest 内序：完成事件 → 段落收尾 → 传输帧 → 异步 ----
        // 【P-fg-exec I6】daemon 同样按「有没有回执要写」分流（phase 1 无 parked，恒走兜底）
        if let Some((origin, dims)) = engine.poll_interactive_episode() {
            let requestor_alive = ipc_server.finish_parked();
            engine.complete_episode(origin, dims, requestor_alive);
        }

        for sid in attach.accept_pending() {
            let mut s = ui::BasicSink::with_sink_id(sid);
            let (c, r) = attach.session_size(sid).unwrap_or((80, 24));
            s.set_term_size(ui::TermSize {
                columns: c,
                rows: r,
            });
            sinks.insert(sid, s);
            engine.needs_relayout = true;
        }
        let mut up_events = attach.drain_upstream();

        // 【P-episode】ExecDone 收尾从 pass 内（原 L942-946）搬到共享段，与 episode
        // 收尾共用 refresh_after_episode。只有排在 IPC drain 之前，脚本帧才是最后写者：
        // 刷新先 → broadcast 置 cached=Some(sel) → IPC 置 cached=None → 在途结果被丢弃；
        // 反过来则脚本内容被源命令输出覆盖（§3 证明）。
        // 注意：此处 retain 摘走**所有** ExecDone（不限本端 eid），daemon_sink_pass 里不再有该分支。
        let mut exec_done_sids: Vec<u64> = Vec::new();
        up_events.retain(|ev| match ev {
            attach::UpEvent::Upstream(eid, attach::UpMsg::ExecDone) => {
                exec_done_sids.push(*eid);
                false
            }
            _ => true,
        });
        for sid in exec_done_sids {
            let (c, r) = attach.session_size(sid).unwrap_or((columns, rows));
            engine.refresh_after_episode(sid, (c, r));
        }

        // 【I3】IPC drain 从原 L772 移到此处（完成事件之后）。
        // 因果：apply → 写 OK → CLI 读到 EOF → 脚本 exit → ExecDone/try_wait 观察到退出
        // ⇒ 观察到退出时帧必已在内核收缓冲 ⇒ 同 tick 必被读到 ⇒ 一帧。
        let _ = ipc_server.try_accept_and_poll(|frame| {
            engine.handle_ipc_update(&frame.target, &frame.data, &frame.meta, columns, rows)
        });

        engine.drain_async_channels(app::VOID_SINK, columns, rows);

        while let Ok((rsid, rcmd)) = run_rx.try_recv() {
            attach.send_run_frame(rsid, &rcmd);
        }
        for ev in &up_events {
            if let attach::UpEvent::Disconnected(id) = ev {
                // 【P4】拖拽归属端断开：中止 drag（状态全局唯一，滞留会锁死他端鼠标通道）
                if engine.drag.resize_target.is_some() && engine.drag.owner_sid == Some(*id) {
                    engine.drag.resize_target = None;
                    engine.drag.owner_sid = None;
                    engine.layout.window_rect_overrides.clear();
                    engine.layout.window_rect_overrides_dims = (0, 0);
                    engine.needs_relayout = true;
                    engine.mark_all_dirty();
                }
                sinks.remove(id);
                sink_layouts.remove(id);
                // 【P7a】断连回收：该投影的演示态（滚动/焦点/h_scroll）一并清除，
                // 防止长会话多端进出导致 sink_view_states 无界增长（P6a' 审计项）
                engine.sinks.disconnect(*id);
                // 【P12a】端身份映射随会话移除（重连 = 新 sid 重新 HELLO 登记）
                engine.sink_client_keys.remove(id);
            }
        }
        // 共享维度同步（v1 = 唯一客户端上报值；无会话时维持上次值，与 v1 断开后尺寸保留一致）
        if let Some(&first) = attach.sink_ids().first() {
            if let Some((c, r)) = attach.session_size(first) {
                columns = c;
                rows = r;
            }
        }

        // 【P1】relayout 快照：render_all 尾部会清 needs_relayout，多投影时后渲染的端
        // 也要吃到本 tick 的布局变更 → 快照累积，逐端渲染前恢复（单投影行为不变）。
        let mut relayout_tick = engine.needs_relayout;

        // ---- 逐 sink 段：尺寸/布局/键盘/渲染/下发按会话独立。
        // 无会话时以 void sink（id=0）跑同一管线 —— v1 每 tick 都渲染（帧落盘/引擎维护不中断），
        // 帧无接收方时 send_frame 内部直接返回。
        let mut detached: Option<u64> = None;
        let ids = attach.sink_ids();
        if ids.is_empty() {
            void_sink.set_term_size(ui::TermSize { columns, rows });
            if daemon_sink_pass(
                &mut engine,
                &style_engine,
                &mut attach,
                &mut void_sink,
                0,
                columns,
                rows,
                scroll_step,
                &mut relayout_tick,
                &mut up_events,
                &mut frame_out,
                &mut void_layout,
                &mut detached,
            )? {
                break 'main_loop;
            }
        } else {
            for sid in ids {
                let Some(sink) = sinks.get_mut(&sid) else {
                    continue;
                };
                let (cols_x, rows_x) = attach.session_size(sid).unwrap_or((80, 24));
                let lc = sink_layouts
                    .entry(sid)
                    .or_insert_with(SinkLayoutCache::empty);
                if daemon_sink_pass(
                    &mut engine,
                    &style_engine,
                    &mut attach,
                    sink,
                    sid,
                    cols_x,
                    rows_x,
                    scroll_step,
                    &mut relayout_tick,
                    &mut up_events,
                    &mut frame_out,
                    lc,
                    &mut detached,
                )? {
                    break 'main_loop;
                }
            }
        }
        if let Some(id) = detached {
            sinks.remove(&id);
            sink_layouts.remove(&id);
            engine.sinks.disconnect(id);
            engine.sink_client_keys.remove(&id); // 【P12a】端身份同款回收（重连 = 新 sid 重新 HELLO）
        }

        std::thread::sleep(Duration::from_millis(16));
    }

    // 统一收口：socket（显式持有路径，不依赖 $STREE_SOCK）+ attach socket + 注册表条目。
    // 触发源：__DAEMON_EXIT__（显式绑定）/ stree kill <key>（SIGTERM）/ SIGINT / SIGTERM
    // —— 全部汇聚到主循环 break 后的这里。投影按 q 只断开投影，不走这里。
    let _ = runner::teardown_episode(&mut engine); // 【A8】段落还在跑：杀整组
                                                   // daemon 无 TTY，tty_ok 恒 true（tty_handed_over 恒 false），返回值可忽略
    daemon_shutdown(&ipc_server, &mut attach, daemon_key);
    Ok(())
}

/// 【P1】单会话管线：该端上行分发 → 布局@端尺寸 → 键盘 → detach → relayout 折算
/// → 状态维护 → 渲染 → 下发。逐 attach 会话各跑一遍；无会话时以 void sink（id=0）跑
/// 同一管线（v1 每 tick 渲染语义）。返回 Ok(true) = 键盘请求退出 daemon（__DAEMON_EXIT__）。
#[allow(clippy::too_many_arguments)]
fn daemon_sink_pass(
    engine: &mut app::Engine,
    style_engine: &style::StyleEngine,
    attach: &mut attach::AttachServer,
    sink: &mut dyn ui::RenderSink,
    sid: u64,
    cols_x: u16,
    rows_x: u16,
    scroll_step: u8, // 【P4】鼠标滚轮步长（与前台共用 cli.scroll_step）
    relayout_tick: &mut bool,
    up_events: &mut Vec<attach::UpEvent>,
    frame_out: &mut Vec<u8>,
    layout_cache: &mut SinkLayoutCache,
    detached: &mut Option<u64>,
) -> Result<bool, Box<dyn std::error::Error>> {
    // 该端上行：键盘 + resize + @sync + 鼠标（从本轮归集事件里取走属于自己的）
    let mut pending_keys = Vec::new();
    let mut pending_mice: Vec<crossterm::event::MouseEvent> = Vec::new();
    let mut my_resize: Option<(u16, u16)> = None;
    up_events.retain(|ev| match ev {
        attach::UpEvent::Upstream(eid, msg) if *eid == sid => {
            match msg {
                attach::UpMsg::Key(k) => pending_keys.push(k.clone()),
                attach::UpMsg::Resize(c, r) => my_resize = Some((*c, *r)),
                attach::UpMsg::Sync => {}
                attach::UpMsg::Mouse(m) => pending_mice.push(*m),
                attach::UpMsg::Hello(key) => {
                    // 【P12a】端身份登记：cwd 等 per-sink 持久分区以 client_key 为键
                    // （重连换 sid 不失忆；HELLO 到达于该端首个 sink pass = 键处理前，时序天然正确）
                    engine.sink_client_keys.insert(sid, key.clone());
                    // 【阶段 2-1】身份可能让该端的数据面从蓝本切到它的分区：树投影就位后
                    // 按新数据面重建可见集（展开态 / 搜索词是本端的，保留）
                    engine.ensure_projection_seeded(sid);
                    engine.rebuild_tree_projections(sid);
                }
                // 【P-episode】ExecDone 在共享段 retain 已被全部摘走（不限 eid），
                // 此处不可达。用通配符而非具名臂：一是穷尽性要求，二是不留“像在生效”的假分支。
                _ => {}
            }
            false
        }
        _ => true,
    });

    // 【@sync 修复】该端失步请求全量时，本帧渲染必须走 force_full：
    // 置 needs_relayout → render_all 输出 SGR Reset + Clear All + 整屏字节，
    // 这样 send_frame 贴的 FULL 标签才名副其实（否则只是 diff 贴 FULL，投影花屏）。
    if attach.needs_full(sid) {
        engine.needs_relayout = true;
    }
    if let Some((c, r)) = my_resize {
        if c > 0 && r > 0 && (sink.term_size().columns, sink.term_size().rows) != (c, r) {
            // 与前台 resize 路径逐行对应（原主循环）
            //（【P4 拍板落地】dims 戳：只清以"本端旧尺寸"为戳的拖拽几何（overrides +
            //  runtime 画布锚点），他端拖拽中的戳不受本端 resize 影响）
            let old_dims = (sink.term_size().columns, sink.term_size().rows);
            if engine.layout.window_rect_overrides_dims == old_dims {
                engine.layout.window_rect_overrides.clear();
                engine.layout.window_rect_overrides_dims = (0, 0);
            }
            sink.set_term_size(ui::TermSize {
                columns: c,
                rows: r,
            });
            engine.prev_term_size = (c, r);
            engine.needs_relayout = true;
            engine.mark_all_dirty();
        }
    }

    // 【S6】帧起点声明活动投影（per-sink 演示态随 sid 落位）
    // 【阶段 2-1】端就位：首个 pass 起点播种交互面（带 HELLO 的端已在上方按身份播种）。
    // 数据面按端直取（Rc<TreeData>，阶段 3-1），pass 不再需要分区水合与换回。
    engine.ensure_projection_seeded(sid);

    // ==========================================
    // 布局系统（【P2】per-sink 缓存）：旗标净 + 指纹/尺寸不变时复用上次矩形集，
    // 跳过确定性管线（precalculate/calc/rebuild 输出恒等，跳过 = 同值；【P4b】drag 推进
    // 已移出本块，见下方注）；update_view_rects 仍每 tick 调用（滚动钳制到最新 max_off，v1 语义原样）。
    // 指纹在管线后取稳态：precalculate 会重写 auto_overrides（冻结魔法），
    // 命中判定必须以收敛后的值为准，否则缓存永远打不中。
    // ==========================================
    let fp = engine.layout_fingerprint(sid, cols_x, rows_x);
    let cache_ok = !*relayout_tick
        && !engine.needs_relayout
        && layout_cache.dims == (cols_x, rows_x)
        && layout_cache.fingerprint == fp;
    if !cache_ok {
        engine.precalculate_auto_sizes(sid, cols_x, rows_x);
        let rects = engine.layout.calc_all_rects(cols_x, rows_x);
        engine.rebuild_draggable_edges(cols_x, rows_x);

        let mut view_rects_info = std::collections::HashMap::new();
        // View 与 Tree 窗口都记（View：滚动钳制；Tree：选中跟随滚动的视口高度）
        for (rect, name, border, _z) in rects.iter() {
            if let Some(app::Component::View(_) | app::Component::Tree(_)) =
                engine.components.get(name)
            {
                let (inner_w, inner_h) = crate::layout::content_size(rect, *border);
                view_rects_info.insert(name.clone(), (inner_h as usize, inner_w, inner_h));
            }
        }
        *layout_cache = SinkLayoutCache {
            dims: (cols_x, rows_x),
            fingerprint: engine.layout_fingerprint(sid, cols_x, rows_x),
            rects,
            view_info: view_rects_info,
        };
    }
    let mut all_rects = layout_cache.rects.clone();
    // 【P4b】drag 推进移出 P2 缓存门控（与前台主循环每帧无条件调用对齐）：
    // tiled 拖拽首动只写 drag.last_col/last_row（handle_drag_motion 的 ResizeEdge 分支不写
    // overrides），坐标不进指纹 → 缓存命中时推进被跳过 → overrides 永不写 → fp 永不变 →
    // 推进永不跑（互为前提死锁，症状 = 边拖拽纹丝不动；浮窗不受困——其 motion 直写 overrides）。
    // 无 drag 时空转（process_drag_frame 入口 resize_target 守卫），稳态缓存不受扰。
    engine.process_drag_frame(&mut all_rects, cols_x, rows_x);
    let cached_view_info = layout_cache.view_info.clone();
    engine.update_view_rects(sid, cached_view_info);

    // 上行键盘：与前台的 key_events 处理同位置（布局真相之后、渲染之前）
    for k in pending_keys.drain(..) {
        // 【R3】事件 origin = 该投影的 sid
        if engine.handle_key_event(sid, &k, &all_rects, cols_x, rows_x) {
            return Ok(true);
        }
    }

    // 【P4】上行鼠标：重建 crossterm 事件，走前台同款分发（Down/Drag/Up/滚轮；Moved 不上行）。
    // drag 归属：全局唯一 drag 状态，owner = 首个 Down 落地的端；拖拽中他端事件丢弃 ——
    // 他端 calc 走 dims 戳门控，看到的是上次提交布局（P3 拍板 1 落地）。
    let drag_busy = engine.drag.resize_target.is_some();
    let owner_ok = engine.drag.owner_sid.map_or(true, |o| o == sid);
    if drag_busy && !owner_ok {
        pending_mice.clear(); // 非归属端：拖拽期间丢弃，防队列积压
    } else {
        for m in pending_mice.drain(..) {
            engine.handle_mouse_event(sid, &m, &all_rects, cols_x, rows_x, scroll_step, false);
            if engine.drag.resize_target.is_some() && engine.drag.owner_sid.is_none() {
                engine.drag.owner_sid = Some(sid); // 【P4】首个 Down 落地 = drag 归属端
            }
        }
    }

    // 【语义修正 v2.1】投影按 q（__EXIT__）→ 只断开该投影（active_sink 即来源端），
    // daemon 存活、状态保留；该端重连（新 sink_id）时走 Full 帧重新对齐。
    if engine.client_detach_requested {
        engine.client_detach_requested = false;
        log_info!("投影 {} 请求退出（__EXIT__），会话继续", sid);

        attach.kick(sid);
        *detached = Some(sid);
    }

    // 【P1】relayout 折算：快照 + 本端处理中（resize/@sync/键）新置的旗标，
    // 全部落到本端 force_full；render_all 尾部清零旗标，下一端由快照续供。
    *relayout_tick = *relayout_tick || engine.needs_relayout;
    engine.needs_relayout = false;
    if *relayout_tick {
        all_rects = engine.layout.calc_all_rects(cols_x, rows_x);
        // v1 post-key 只重算 rects（不重跑 precalculate/drag）；缓存同步矩形与稳态指纹
        layout_cache.rects = all_rects.clone();
        layout_cache.fingerprint = engine.layout_fingerprint(sid, cols_x, rows_x);
    }
    engine.needs_relayout = *relayout_tick;

    engine.expire_status_messages();
    engine.flush_pending_updates(sid, cols_x, rows_x);
    engine.update_status_bars(sid, cols_x, rows_x, &all_rects);
    engine.process_async_view_updates(cols_x, rows_x);
    engine.initialize_if_needed(0, cols_x, rows_x);

    let mut ctx = ui::RenderCtx {
        engine,
        style_engine,
    };
    frame_out.clear();
    ui::render_all(&mut ctx, sink, &all_rects, &mut *frame_out)?;

    // 帧下发（该端无会话/空转帧时内部直接返回）
    attach.send_frame(sid, &frame_out, sink);
    Ok(false)
}

/// daemon 唯一的 shutdown 例程：unlink IPC socket → 清 attach → 注销注册表。
/// 谁调用主循环退出，谁就走这里；panic 路径另有 hook 里的兜底清理（同一批路径）。
fn daemon_shutdown(
    ipc_server: &ipc::IpcServer,
    attach: &mut attach::AttachServer,
    daemon_key: &str,
) {
    let _ = std::fs::remove_file(&ipc_server.socket_path);
    attach.cleanup();
    let _ = registry::remove(daemon_key, std::process::id());
    log_info!("'{}' 已退出并完成清理", daemon_key);
}

/// `stree ls`：注册表全量 + ping 探活。
fn cmd_ls() -> Result<(), Box<dyn std::error::Error>> {
    let entries = registry::list()?;
    println!("{:<16} {:<8} {:<6} {}", "KEY", "PID", "STATE", "SOCK");
    if entries.is_empty() {
        println!("(registry empty)");
        return Ok(());
    }
    for (e, alive) in entries {
        println!(
            "{:<16} {:<8} {:<6} {}",
            e.key,
            e.pid,
            if alive { "Alive" } else { "STALE" },
            e.sock
        );
    }
    Ok(())
}

/// `stree kill <key>`：按 key 找活实例，发 SIGTERM；daemon 收到后走统一 daemon_shutdown 收口
/// （unlink socket + 清 attach + 注销注册表条目）。轮询确认退出，超时报错。
fn cmd_kill(key: &str) -> Result<(), Box<dyn std::error::Error>> {
    let entry = registry::lookup_alive(key)?.ok_or_else(|| {
        format!(
            "[stree-kill] 没有活着的 daemon '{}'（用 stree ls 查看）",
            key
        )
    })?;
    let rc = unsafe { libc::kill(entry.pid as libc::pid_t, libc::SIGTERM) };
    if rc != 0 {
        return Err(std::io::Error::last_os_error().into());
    }
    println!(
        "[stree-kill] 已向 '{}' (pid {}) 发送 SIGTERM，等待退出…",
        key, entry.pid
    );
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while std::time::Instant::now() < deadline {
        // socket 被 daemon_shutdown unlink（或进程已死）→ ping 失败即收口完成
        if !registry::ping(&entry.sock, std::time::Duration::from_millis(200)) {
            println!("[stree-kill] '{}' 已退出并完成清理", key);
            return Ok(());
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    Err(format!(
        "[stree-kill] '{}' (pid {}) 5s 内未完成收口（信号已送达？日志见运行目录）",
        key, entry.pid
    )
    .into())
}
