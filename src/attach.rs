// src/attach.rs
//
// 投影管线 v2（P1 多投影，会话模型 = screen -x 共享会话：视口独立、逻辑态共享）：
// - daemon 侧 AttachServer：bind <runtime>/stree_attach_<pid>.sock，多客户端槽位（MAX_SINKS）。
//   每端一个 ClientSession（独立 epoch/seq/read_acc/pending_full/上报尺寸）+ 一个 BasicSink；
//   新端 → 调用方建 sink 并置 engine.needs_relayout → 渲染重算布局 + force_full（【S5】原"清 prev_rects"）；
//   每个 tick 逐端渲染装帧下发；上行有 键盘 + resize + @sync 重同步请求 + 鼠标（【P4】拖拽/滚轮上行落地）。
// - 客户端 run_attach_client：自己的 TTY 进 raw mode + alternate screen，
//   帧字节直写 stdout，键盘/resize 编码上行，Ctrl-Q 本地脱离。协议零改动，v1 客户端兼容 v2 daemon。
//
// 下行帧（对齐计划拍板的帧头）：[ver u8][type u8][epoch u32 BE][seq u32 BE][len u32 BE] + payload
//   type: 1=Full 2=Diff。payload = 本 tick 渲染出的 ANSI 字节（render_all 的输出原样）。
// 上行消息：[type u8] + payload
//   type 1 = Key:    [kind u8][modifiers u8][code_tag u8](+ Char: [u32 LE utf-32])
//   type 2 = Resize: [cols u16 LE][rows u16 LE]
//   type 3 = Sync:   无 payload。客户端检测到 epoch/seq 断号/乱序时发送；
//            daemon 收到后置 pending_full，下一帧（含空转帧）走 Full 通道对齐状态。
//   type 4 = Mouse:  [kind u8][btn u8][col u16 LE][row u16 LE]。上行 Down/Drag/Up/垂直滚轮
//            + Moved 悬停（【P11】kind=5：悬停夺焦依赖 Moved；客户端跨格节流防灌爆 socket）。
//            Down/Drag/Up/滚轮 kind=0..4，Moved kind=5，编码仍为 7 字节定长。
//
// 为什么 v1 不需要动 buffer 结构（对照源码核实）：
// - buffer.rs diff_and_flush 每次调用开头强制 SetAttribute(Reset)：帧自带 SGR 复位，
//   投影终端状态永远能对齐；
// - ui/mod.rs render_all 在 needs_relayout 或 sink.prev_rects 为空时走 force_full（SGR 复位 + Clear All + 全量 diff）；
// - CURR/PREV buffer 尺寸不符时自动重建（ui/mod.rs L81/L168）：投影 resize 后布局/缓冲自愈。

use crate::log_warn;
use crossterm::event::{
    self, DisableMouseCapture, EnableMouseCapture, Event, KeyCode, KeyEvent, KeyEventKind,
    KeyEventState, KeyModifiers, MouseButton, MouseEvent, MouseEventKind,
};
use crossterm::{cursor, terminal, ExecutableCommand};
use std::io::{Read, Write};
use std::os::unix::net::{UnixListener, UnixStream};
use std::sync::mpsc;
use std::time::Duration;

use crate::ui::RenderSink; // 【2a 步骤 4b】发送侧光标状态随 sink（last_sent_show）

pub const FRAME_VERSION: u8 = 1;
pub const FRAME_TYPE_FULL: u8 = 1;
pub const FRAME_TYPE_DIFF: u8 = 2;
pub const FRAME_TYPE_REJECT: u8 = 3; // 拒绝新投影：payload = 原因文本，客户端显示后干净退出
pub const FRAME_TYPE_RUN: u8 = 4; // 【P10/E】交互命令下发：payload = 命令串，客户端本地挂起 TUI 执行

const UP_TYPE_KEY: u8 = 1;
const UP_TYPE_RESIZE: u8 = 2;
const UP_TYPE_SYNC: u8 = 3; // 客户端检测到断号/换 epoch 时请求全量重同步
const UP_TYPE_MOUSE: u8 = 4; // 【P4→P11】鼠标上行：Down/Drag/Up/垂直滚轮 + Moved 悬停（跨格节流）
const UP_TYPE_EXECDONE: u8 = 5; // 【P10/E】客户端本地交互命令执行完毕回执（无载荷）
                                // 【P12a】客户端身份上行：[6][len u16 LE][client_key UTF-8]。客户端连接后首条消息发送；
                                // daemon 登记sid ↔ client_key 映射 —— per-sink 持久分区（cwd 等）以 client_key 为键，
                                // 重连换 sid 不失忆。旧客户端不发此消息（daemon 按 None 兜底）；旧 daemon 未知类型
                                // 逐字节自愈丢弃，紧随其后的真实 Resize 会校正任何误解析。
const UP_TYPE_HELLO: u8 = 6;
const MAX_CLIENT_KEY_LEN: usize = 64;

const MAX_PAYLOAD: usize = 16 * 1024 * 1024; // STREE_GRAPHIC 上限 4MB，留余量

/// 空转 tick 的固定字节：SGR 复位("\x1b[0m") + 光标隐藏("\x1b[?25l")。
/// 每帧必然有这两个，任何真实变更都会带来更多字节。
const IDLE_PAYLOAD: &[u8] = b"\x1b[0m\x1b[?25l";
const CURSOR_SHOW_SEQ: &[u8] = b"\x1b[?25h";

// ============================================================
// 上行编解码（client 编码 / daemon 解码，两端共用）
// ============================================================

fn encode_key(k: &KeyEvent) -> Option<Vec<u8>> {
    let mut buf = Vec::with_capacity(16);
    buf.push(UP_TYPE_KEY);
    buf.push(match k.kind {
        KeyEventKind::Press => 0u8,
        KeyEventKind::Repeat => 1,
        KeyEventKind::Release => 2,
    });
    buf.push(k.modifiers.bits());
    match k.code {
        KeyCode::Char(c) => {
            buf.push(0);
            buf.extend_from_slice(&(c as u32).to_le_bytes());
        }
        KeyCode::Enter => buf.push(1),
        KeyCode::Esc => buf.push(2),
        KeyCode::Backspace => buf.push(3),
        KeyCode::Left => buf.push(4),
        KeyCode::Right => buf.push(5),
        KeyCode::Up => buf.push(6),
        KeyCode::Down => buf.push(7),
        KeyCode::Home => buf.push(8),
        KeyCode::End => buf.push(9),
        KeyCode::PageUp => buf.push(10),
        KeyCode::PageDown => buf.push(11),
        KeyCode::Tab => buf.push(12),
        KeyCode::BackTab => buf.push(13),
        KeyCode::Delete => buf.push(14),
        KeyCode::Insert => buf.push(15),
        KeyCode::F(n) if (1..=12).contains(&n) => buf.push((15 + n) as u8),
        _ => return None, // 不认识的键直接丢
    }
    Some(buf)
}

fn decode_key(payload: &[u8]) -> Option<KeyEvent> {
    if payload.len() < 3 {
        return None;
    }
    // 【加固】kind 只接受明确定义的编码；非法值丢弃而不是兜底成 Release
    // （畸形上行字节伪装成 Release 会让引擎把"按下"当"抬起"处理）
    let kind = match payload[0] {
        0 => KeyEventKind::Press,
        1 => KeyEventKind::Repeat,
        2 => KeyEventKind::Release,
        _ => return None,
    };
    let modifiers = KeyModifiers::from_bits_truncate(payload[1]);
    let code = match payload[2] {
        0 => {
            if payload.len() < 7 {
                return None;
            }
            let v = u32::from_le_bytes([payload[3], payload[4], payload[5], payload[6]]);
            KeyCode::Char(char::from_u32(v)?)
        }
        1 => KeyCode::Enter,
        2 => KeyCode::Esc,
        3 => KeyCode::Backspace,
        4 => KeyCode::Left,
        5 => KeyCode::Right,
        6 => KeyCode::Up,
        7 => KeyCode::Down,
        8 => KeyCode::Home,
        9 => KeyCode::End,
        10 => KeyCode::PageUp,
        11 => KeyCode::PageDown,
        12 => KeyCode::Tab,
        13 => KeyCode::BackTab,
        14 => KeyCode::Delete,
        15 => KeyCode::Insert,
        n @ 16..=27 => KeyCode::F(n - 15),
        _ => return None,
    };
    Some(KeyEvent {
        code,
        modifiers,
        kind,
        state: KeyEventState::NONE,
    })
}

fn encode_resize(cols: u16, rows: u16) -> Vec<u8> {
    let mut buf = Vec::with_capacity(5);
    buf.push(UP_TYPE_RESIZE);
    buf.extend_from_slice(&cols.to_le_bytes());
    buf.extend_from_slice(&rows.to_le_bytes());
    buf
}

/// 【P4→P11】鼠标上行编码：[UP_TYPE_MOUSE][kind u8][btn u8][col u16 LE][row u16 LE]（7 字节定长）。
/// 转发 Down/Drag/Up/ScrollUp/ScrollDown + Moved 悬停（kind=5）。【P11】悬停夺焦依赖 Moved，
/// 之前 Moved 被过滤导致 attach 端悬停换格不夺焦 / TopBar 悬停数据不更新；客户端侧按
/// "跨格才发" 节流（见 attach_main_loop 的 last_hover_cell），逐像素事件不会灌爆 socket。
/// ScrollLeft/Right 等其余丢弃。
fn encode_mouse(m: &MouseEvent) -> Option<Vec<u8>> {
    let (kind_code, btn) = match m.kind {
        MouseEventKind::Down(b) => (0u8, b),
        MouseEventKind::Drag(b) => (1, b),
        MouseEventKind::Up(b) => (2, b),
        MouseEventKind::ScrollUp => (3, MouseButton::Left),
        MouseEventKind::ScrollDown => (4, MouseButton::Left),
        MouseEventKind::Moved => (5, MouseButton::Left),
        _ => return None,
    };
    let mut buf = Vec::with_capacity(7);
    buf.push(UP_TYPE_MOUSE);
    buf.push(kind_code);
    buf.push(match btn {
        MouseButton::Left => 0u8,
        MouseButton::Right => 1,
        MouseButton::Middle => 2,
    });
    buf.extend_from_slice(&m.column.to_le_bytes());
    buf.extend_from_slice(&m.row.to_le_bytes());
    Some(buf)
}

/// 【P4】鼠标上行解码：6 字节 payload [kind][btn][col LE][row LE]；非法 kind/btn 丢弃（同 decode_key 加固思路）
fn decode_mouse(payload: &[u8]) -> Option<MouseEvent> {
    if payload.len() < 6 {
        return None;
    }
    let btn = match payload[1] {
        0 => MouseButton::Left,
        1 => MouseButton::Right,
        2 => MouseButton::Middle,
        _ => return None,
    };
    let kind = match payload[0] {
        0 => MouseEventKind::Down(btn),
        1 => MouseEventKind::Drag(btn),
        2 => MouseEventKind::Up(btn),
        3 => MouseEventKind::ScrollUp,
        4 => MouseEventKind::ScrollDown,
        5 => MouseEventKind::Moved, // 【P11】悬停上行（客户端跨格节流，见 encode_mouse 注）
        _ => return None,
    };
    let column = u16::from_le_bytes([payload[2], payload[3]]);
    let row = u16::from_le_bytes([payload[4], payload[5]]);
    Some(MouseEvent {
        kind,
        column,
        row,
        modifiers: KeyModifiers::NONE,
    })
}

// ============================================================
// daemon 侧
// ============================================================

/// 【P1】单会话状态：流 + 帧序 + 该端上报尺寸（v1 的 AttachServer 单例字段逐会话下沉）。
pub struct ClientSession {
    pub sink_id: u64,
    stream: UnixStream,
    read_acc: Vec<u8>,  // 上行字节累积器（非阻塞读 → 按消息切）
    epoch: u32,         // 沿用 v1：每次新投影接入 +1（首个接入 = 1）
    seq: u32,           // 本 epoch 内帧序号
    pending_full: bool, // 新投影 / @sync → 下一帧标 Full
    pub cols: u16,      // 该端上报尺寸（首帧 Resize 上报前默认 80x24）
    pub rows: u16,
    pub client_key: Option<String>, // 【P12a】该端稳定身份（HELLO 上行登记；旧客户端 = None）

    // 【Phase 2 Complete】 Async write fields
    tx: mpsc::SyncSender<Vec<u8>>, // 显式声明为 Vec<u8>
    write_thread: Option<std::thread::JoinHandle<()>>,
}

/// 上行消息（P1：带来源 sink_id 归集，调用方按端分发）
pub enum UpMsg {
    Key(KeyEvent),
    Resize(u16, u16),
    Sync,
    Mouse(MouseEvent), // 【P4】拖拽/滚轮上行（daemon 侧重建为 crossterm 事件，走前台同款分发）
    ExecDone,          // 【P10/E】客户端本地交互命令（RUN 帧）退出回执 → daemon 统一刷新
    Hello(String),     // 【P12a】客户端身份：client_key（engine.sink_client_keys 据此登记）
}

/// 上行事件：消息或断开（调用方据 Disconnected 删除对应 sink）
pub enum UpEvent {
    Upstream(u64, UpMsg),
    Disconnected(u64),
}

pub struct AttachServer {
    pub socket_path: String,
    listener: UnixListener,
    clients: std::collections::BTreeMap<u64, ClientSession>, // 按 sink_id 稳定序
    next_sink_id: u64, // 单调递增，断开不回收（陈旧 per-sink 演示态不串会话）
    next_epoch: u32,   // 沿用 v1 计数语义：首个接入 = 1，其后递增
    client_keys: std::collections::HashMap<u64, String>, // 【P12a】sid → client_key（HELLO 登记 / 断开移除）
}

/// 【Phase 2 Complete】安全的非阻塞全量写入。
/// 遇到 WouldBlock 时短暂休眠重试，绝不修改 Socket 的阻塞状态，
/// 从而 100% 保证主线程的 drain_upstream(read) 永远不会被意外阻塞。
fn write_all_nonblocking(stream: &mut UnixStream, mut data: &[u8]) -> std::io::Result<()> {
    while !data.is_empty() {
        match stream.write(data) {
            Ok(0) => {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::WriteZero,
                    "failed to write whole buffer",
                ))
            }
            Ok(n) => data = &data[n..],
            Err(ref e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                // 内核缓冲区满，让出 CPU，1ms 后重试。
                // 因为在独立线程，这绝不会影响 Daemon 主循环！
                std::thread::sleep(std::time::Duration::from_millis(1));
            }
            Err(e) => return Err(e),
        }
    }
    Ok(())
}

impl AttachServer {
    pub fn new() -> Result<Self, Box<dyn std::error::Error>> {
        let pid = std::process::id();
        // 【还债】attach socket 落受控运行目录（0700），不再裸放共享 /tmp 顶层
        let socket_path = crate::runtime::path_in_runtime(&format!("stree_attach_{}.sock", pid))?
            .to_string_lossy()
            .to_string();
        let _ = std::fs::remove_file(&socket_path); // 清陈旧残留
        let listener = UnixListener::bind(&socket_path)?;
        listener.set_nonblocking(true)?;
        Ok(Self {
            socket_path,
            listener,
            clients: std::collections::BTreeMap::new(),
            next_sink_id: 0,
            next_epoch: 1,
            client_keys: std::collections::HashMap::new(),
        })
    }

    /// 收新连接。P1 多投影：MAX_SINKS 内全部接受（每端一个独立会话），超限走 REJECT 帧
    /// （客户端显示原因后干净退出，协议不变）。返回新接入的 sink_id 列表
    /// （调用方为每端建 BasicSink 并置 engine.needs_relayout 强制全量帧）。
    pub const MAX_SINKS: usize = 8;

    pub fn accept_pending(&mut self) -> Vec<u64> {
        let mut new_ids = Vec::new();
        loop {
            match self.listener.accept() {
                Ok((mut stream, _)) => {
                    if self.clients.len() >= Self::MAX_SINKS {
                        let payload = format!(
                            "too many attached projections (max {}); detach one first",
                            Self::MAX_SINKS
                        );
                        let mut frame = Vec::with_capacity(14 + payload.len());
                        frame.push(FRAME_VERSION);
                        frame.push(FRAME_TYPE_REJECT);
                        frame.extend_from_slice(&0u32.to_be_bytes()); // epoch 0
                        frame.extend_from_slice(&0u32.to_be_bytes()); // seq 0
                        frame.extend_from_slice(&(payload.len() as u32).to_be_bytes());
                        frame.extend_from_slice(payload.as_bytes());
                        let _ = stream.write_all(&frame);
                        let _ = stream.flush();
                        let _ = stream.shutdown(std::net::Shutdown::Both);
                        continue;
                    }
                    let _ = stream.set_nonblocking(true);
                    let id = self.next_sink_id;
                    self.next_sink_id += 1;
                    let epoch = self.next_epoch;
                    self.next_epoch = self.next_epoch.wrapping_add(1);

                    // In AttachServer::accept_pending

                    // In src/attach.rs, inside accept_pending

                    let (tx, rx): (mpsc::SyncSender<Vec<u8>>, mpsc::Receiver<Vec<u8>>) =
                        mpsc::sync_channel(10);
                    let stream_clone = stream
                        .try_clone()
                        .expect("Failed to clone stream for writer");

                    // Spawn dedicated write thread
                    let handle = std::thread::spawn(move || {
                        let mut stream = stream_clone; // 在线程内获取可变所有权
                        for frame in rx.iter() {
                            if write_all_nonblocking(&mut stream, &frame).is_err() {
                                // 写入失败（如客户端已断开 EPIPE），安全退出线程，释放资源
                                break;
                            }
                            let _ = stream.flush();
                        }
                    });

                    self.clients.insert(
                        id,
                        ClientSession {
                            sink_id: id,
                            stream,
                            read_acc: Vec::new(),
                            epoch,
                            seq: 0,
                            pending_full: true,
                            cols: 80,
                            rows: 24,
                            client_key: None,
                            tx, // 这里现在会匹配 SyncSender<Vec<u8>>
                            write_thread: Some(handle),
                        },
                    );
                    // 【4b】新终端光标状态未知，随 sink 复位 —— BasicSink::default() 的
                    // last_sent_show 本就是 false（调用方建 sink 时天然满足）
                    new_ids.push(id);
                }
                Err(ref e) if e.kind() == std::io::ErrorKind::WouldBlock => break,
                Err(_) => break,
            }
        }
        new_ids
    }

    /// 上行：键盘 + resize + @sync，逐会话读取归集；断开（EOF/错误）就地移除并上报 Disconnected。
    pub fn drain_upstream(&mut self) -> Vec<UpEvent> {
        let mut events = Vec::new();
        let ids: Vec<u64> = self.clients.keys().copied().collect();
        let mut dead: Vec<u64> = Vec::new();
        for id in ids {
            let mut died = false;
            {
                let Some(sess) = self.clients.get_mut(&id) else {
                    continue;
                };
                let mut tmp = [0u8; 4096];
                loop {
                    match sess.stream.read(&mut tmp) {
                        Ok(0) => {
                            died = true;
                            break;
                        }
                        Ok(n) => sess.read_acc.extend_from_slice(&tmp[..n]),
                        Err(ref e) if e.kind() == std::io::ErrorKind::WouldBlock => break,
                        Err(ref e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                        Err(_) => {
                            died = true;
                            break;
                        }
                    }
                }
            }
            if died {
                dead.push(id);
                continue;
            }
            let Some(sess) = self.clients.get_mut(&id) else {
                continue;
            };
            let mut consumed = 0usize;
            while sess.read_acc.len() - consumed >= 1 {
                let t = sess.read_acc[consumed];
                match t {
                    UP_TYPE_KEY => {
                        if sess.read_acc.len() - consumed < 4 {
                            break;
                        }
                        let tag = sess.read_acc[consumed + 3];
                        let msg_len = if tag == 0 { 8usize } else { 4usize };
                        if sess.read_acc.len() - consumed < msg_len {
                            break;
                        }
                        if let Some(k) =
                            decode_key(&sess.read_acc[consumed + 1..consumed + msg_len])
                        {
                            events.push(UpEvent::Upstream(id, UpMsg::Key(k)));
                        }
                        consumed += msg_len;
                    }
                    UP_TYPE_RESIZE => {
                        if sess.read_acc.len() - consumed < 5 {
                            break;
                        }
                        let cols = u16::from_le_bytes([
                            sess.read_acc[consumed + 1],
                            sess.read_acc[consumed + 2],
                        ]);
                        let rows = u16::from_le_bytes([
                            sess.read_acc[consumed + 3],
                            sess.read_acc[consumed + 4],
                        ]);
                        sess.cols = cols;
                        sess.rows = rows;
                        events.push(UpEvent::Upstream(id, UpMsg::Resize(cols, rows)));
                        consumed += 5;
                    }
                    UP_TYPE_SYNC => {
                        // 【@sync 断号自愈】该端发现 epoch/seq 失步 → 请求全量。
                        // 置 pending_full：该端下一帧走 Full 通道（空转帧也放行，见 send_frame）。
                        sess.pending_full = true;
                        events.push(UpEvent::Upstream(id, UpMsg::Sync));
                        consumed += 1;
                    }
                    UP_TYPE_MOUSE => {
                        // 【P4】7 字节定长：[type][kind][btn][col LE][row LE]；畸形丢弃整条自愈
                        if sess.read_acc.len() - consumed < 7 {
                            break;
                        }
                        if let Some(m) = decode_mouse(&sess.read_acc[consumed + 1..consumed + 7]) {
                            events.push(UpEvent::Upstream(id, UpMsg::Mouse(m)));
                        }
                        consumed += 7;
                    }
                    UP_TYPE_EXECDONE => {
                        // 【P10/E】客户端本地交互命令执行完毕 → daemon 侧统一刷新
                        events.push(UpEvent::Upstream(id, UpMsg::ExecDone));
                        consumed += 1;
                    }
                    UP_TYPE_HELLO => {
                        // 【P12a】[6][len u16 LE][client_key]：登记 sid ↔ client_key。
                        // 畸形（长度 0 / 超上限 / 截断）丢类型字节自愈，不影响后续消息切分。
                        if sess.read_acc.len() - consumed < 3 {
                            break;
                        }
                        let klen = u16::from_le_bytes([
                            sess.read_acc[consumed + 1],
                            sess.read_acc[consumed + 2],
                        ]) as usize;
                        if klen == 0 || klen > MAX_CLIENT_KEY_LEN {
                            consumed += 1;
                            continue;
                        }
                        if sess.read_acc.len() - consumed < 3 + klen {
                            break;
                        }
                        let key_bytes = &sess.read_acc[consumed + 3..consumed + 3 + klen];
                        if let Ok(key) = std::str::from_utf8(key_bytes) {
                            let key = key.trim().to_string();
                            if !key.is_empty() {
                                sess.client_key = Some(key.clone());
                                self.client_keys.insert(id, key.clone());
                                events.push(UpEvent::Upstream(id, UpMsg::Hello(key)));
                            }
                        }
                        consumed += 3 + klen;
                    }
                    _ => {
                        consumed += 1; // 未知类型：丢一个字节自愈
                    }
                }
            }
            sess.read_acc.drain(..consumed);
        }
        for id in dead {
            self.clients.remove(&id);
            self.client_keys.remove(&id); // 【P12a】端身份映射随会话一并移除
            events.push(UpEvent::Disconnected(id));
        }
        events
    }

    /// 【@sync】该端是否有挂起的"需要全量帧"请求（不清标记）。
    /// 调用方（run_daemon_loop 逐 sink 段）据此在渲染前置 engine.needs_relayout，
    /// 让 render_all 走 force_full 产出整屏字节；标记本身仍由 send_frame 消费以贴 FULL 标签。
    pub fn needs_full(&self, sink_id: u64) -> bool {
        self.clients
            .get(&sink_id)
            .map(|s| s.pending_full)
            .unwrap_or(false)
    }

    /// 该端当前上报尺寸（首帧 Resize 上报前为默认 80x24）。
    pub fn session_size(&self, sink_id: u64) -> Option<(u16, u16)> {
        self.clients.get(&sink_id).map(|s| (s.cols, s.rows))
    }

    /// 【P10/E】RUN 帧下发：attach 键触发的非静默绑定 → 来源端本地交互执行。
    /// 控制帧不占 seq（客户端在序号检查前消费）；客户端退出后回执 UP_TYPE_EXECDONE。
    pub fn send_run_frame(&mut self, sink_id: u64, cmd: &str) -> bool {
        let Some(sess) = self.clients.get_mut(&sink_id) else {
            return false;
        };
        let payload = cmd.as_bytes();
        let mut frame = Vec::with_capacity(payload.len() + 14);
        frame.push(FRAME_VERSION);
        frame.push(FRAME_TYPE_RUN);
        frame.extend_from_slice(&sess.epoch.to_be_bytes());
        frame.extend_from_slice(&sess.seq.to_be_bytes());
        frame.extend_from_slice(&(payload.len() as u32).to_be_bytes());
        frame.extend_from_slice(payload);
        // 【fix】与 send_frame 同通道：主循环永不阻塞、不碰 socket 阻塞态（消除与写线程
        // 共享 open file description 的竞态）。RUN 是控制帧不占 seq，客户端在序号检查前
        // 消费；FIFO 序不影响对齐（执行完客户端必发 Sync）。队列满 = 客户端严重背压，
        // 丢 RUN 留痕，好过拖死主循环。
        match sess.tx.try_send(frame) {
            Ok(_) => true,
            Err(mpsc::TrySendError::Full(_)) => {
                log_warn!("Sink {} 队列已满，RUN 帧被丢弃(客户端背压)", sink_id);
                false
            }
            Err(mpsc::TrySendError::Disconnected(_)) => false,
        }
    }

    /// 当前存活会话的 sink_id（升序，BTreeMap 序）。
    pub fn sink_ids(&self) -> Vec<u64> {
        self.clients.keys().copied().collect()
    }

    /// 【P12a】该端登记的 client_key（未发 HELLO 的旧客户端 = None）。
    /// daemon 主循环不直接使用 —— 身份经 UpMsg::Hello 流入 engine.sink_client_keys；
    /// 本查询器留给调试/后续按 key 找端的场景。
    pub fn client_key_of(&self, sink_id: u64) -> Option<&str> {
        self.client_keys.get(&sink_id).map(|s| s.as_str())
    }

    /// 把渲染字节装帧下发（per 会话）。空转帧（只有复位+隐藏光标）不下发，
    /// 但如果上一帧带光标 Show，则空转帧也要发（投影需要收到 Hide）；
    /// 如果有挂起的 @sync/新投影全量请求，空转帧也放行 —— 客户端在等对齐帧。
    // In AttachServer::send_frame

    /// 把渲染字节装帧下发（per 会话）。空转帧（只有复位+隐藏光标）不下发，
    /// 但如果上一帧带光标 Show，则空转帧也要发（投影需要收到 Hide）；
    /// 如果有挂起的 @sync/新投影全量请求，空转帧也放行 —— 客户端在等对齐帧。
    pub fn send_frame(&mut self, sink_id: u64, payload: &[u8], sink: &mut dyn RenderSink) {
        let sess = match self.clients.get_mut(&sink_id) {
            Some(s) => s,
            None => return,
        };

        let is_idle = payload == IDLE_PAYLOAD;
        if is_idle && !sink.last_sent_show() && !sess.pending_full {
            return; // 空转帧过滤
        }

        let frame_type = if sess.pending_full {
            FRAME_TYPE_FULL
        } else {
            FRAME_TYPE_DIFF
        };
        let mut frame = Vec::with_capacity(payload.len() + 14);
        frame.push(FRAME_VERSION);
        frame.push(frame_type);
        frame.extend_from_slice(&sess.epoch.to_be_bytes());
        frame.extend_from_slice(&sess.seq.to_be_bytes());
        frame.extend_from_slice(&(payload.len() as u32).to_be_bytes());
        frame.extend_from_slice(payload);

        sess.seq = sess.seq.wrapping_add(1);
        sess.pending_full = false;

        // 【Phase 2 Complete】非阻塞推入队列。
        match sess.tx.try_send(frame) {
            Ok(_) => {
                // 成功推入队列，主线程瞬间返回，零阻塞！
            }
            Err(mpsc::TrySendError::Full(_)) => {
                // 【背压机制】队列满了（客户端太慢）。
                // 策略：丢弃当前 Diff 帧，并标记下一次发送 Full 帧。
                // 这防止了 Daemon 内存溢出，且主循环绝不阻塞。
                sess.pending_full = true;
                eprintln!("[WARN] Sink {} 队列已满，触发背压丢弃 Diff 帧。", sink_id);
                log_warn!("Sink {} 队列已满，触发背压丢弃 Diff 帧。", sink_id);
            }
            Err(mpsc::TrySendError::Disconnected(_)) => {
                // 客户端已断开，写线程已退出，主循环稍后会通过 drain_upstream 清理
            }
        }

        sink.set_last_sent_show(
            payload.len() >= CURSOR_SHOW_SEQ.len()
                && payload
                    .windows(CURSOR_SHOW_SEQ.len())
                    .any(|w| w == CURSOR_SHOW_SEQ),
        );
    }

    /// 【语义修正 v2.1】指定投影请求退出（__EXIT__）：只断开该端，其余会话与监听不受扰；
    /// daemon 继续运行，该端重连（新 sink_id）时走 Full 帧重新对齐。
    pub fn kick(&mut self, sink_id: u64) {
        self.client_keys.remove(&sink_id); // 【fix】与 drain_upstream 断连路径同款清理
        if let Some(s) = self.clients.remove(&sink_id) {
            let _ = s.stream.shutdown(std::net::Shutdown::Both);
        }
    }

    pub fn cleanup(&mut self) {
        for (_, s) in std::mem::take(&mut self.clients) {
            // 移除了 mut
            let _ = s.stream.shutdown(std::net::Shutdown::Both);
            // Drop the sender to close the channel, then join the thread
            drop(s.tx);
            if let Some(handle) = s.write_thread {
                let _ = handle.join();
            }
        }
        let _ = std::fs::remove_file(&self.socket_path);
    }
}

// ============================================================
// 投影客户端（stree attach <key>）
// ============================================================

/// 【P12a】HELLO 上行编码：[6][len u16 LE][client_key UTF-8]。
fn encode_hello(key: &str) -> Vec<u8> {
    let mut buf = Vec::with_capacity(3 + key.len());
    buf.push(UP_TYPE_HELLO);
    buf.extend_from_slice(&(key.len() as u16).to_le_bytes());
    buf.extend_from_slice(key.as_bytes());
    buf
}

pub fn run_attach_client(
    key: &str,
    session_name: Option<&str>,
) -> Result<(), Box<dyn std::error::Error>> {
    let entry = crate::registry::lookup_alive(key)?.ok_or_else(|| {
        format!(
            "[stree-attach] no alive daemon with key '{}'. Run 'stree ls'.",
            key
        )
    })?;
    if entry.attach_sock.is_empty() {
        return Err(
            "[stree-attach] daemon 未开放 attach socket（旧版 daemon？请重启 daemon）".into(),
        );
    }

    let stream = UnixStream::connect(&entry.attach_sock)?;

    // 【P12 终极可控改造】三层优先级决定 client_key：
    // 1. CLI --session <name> (显式会话恢复/共享)
    // 2. 环境变量 STREE_CLIENT_KEY (wrapper 脚本控制)
    // 3. 默认：每次生成全新随机 key (完全独立，杜绝状态污染)
    let client_key = session_name
        .map(|s| s.to_string())
        .or_else(|| {
            std::env::var("STREE_CLIENT_KEY")
                .ok()
                .filter(|k| !k.trim().is_empty())
        })
        .unwrap_or_else(|| {
            format!(
                "c-{:016x}-{:x}",
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .unwrap_or_default()
                    .as_nanos(),
                std::process::id(),
            )
        });

    // 【P12 可控改造·消毒】身份三层解析后统一校验：
    // 1. 防止路径遍历：client_key 可能会被套件脚本用于拼接文件名 (如 cwd_${key})
    // 2. 防止协议失步：encode_hello 以 u16 存长度，超长会导致截断
    // (注：随机生成的 key 仅含 a-z, 0-9, '-'，天然通过此校验)
    if client_key.is_empty()
        || client_key.len() > 64
        || !client_key
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
    {
        return Err(
            "[stree-attach] --session/STREE_CLIENT_KEY 仅允许 a-zA-Z0-9_-，长度 1-64".into(),
        );
    }

    // 【P12a】身份先行：HELLO 是连接后首条消息（在尺寸上报前）。
    // 旧 daemon 收到未知类型逐字节自愈丢弃；紧随其后的真实 Resize 校正任何误解析。
    {
        let mut s = &stream;
        s.write_all(&encode_hello(&client_key))?;
        s.flush()?;
    }

    // 初始尺寸先行上报（daemon 在第一次渲染前应用，首个全量帧就是投影的真实尺寸）
    let (cols, rows) = terminal::size().unwrap_or((80, 24));
    {
        let mut s = &stream;
        s.write_all(&encode_resize(cols, rows))?;
        s.flush()?;
    }

    // 进投影模式
    terminal::enable_raw_mode()?;
    let mut stdout = std::io::BufWriter::new(std::io::stdout());
    stdout.execute(terminal::EnterAlternateScreen)?;
    stdout.execute(cursor::Hide)?;
    stdout.execute(EnableMouseCapture)?; // 【P4】鼠标上行：拖拽/滚轮转发 daemon（选区让位，同 tmux 语义）
    stdout.flush()?;

    let result = attach_main_loop(&stream, &mut stdout, &client_key);

    // 无条件恢复终端
    let _ = terminal::disable_raw_mode();
    let _ = stdout.execute(DisableMouseCapture); // 【P4】无条件恢复（异常退出也走这里）
    let _ = stdout.execute(terminal::LeaveAlternateScreen);
    let _ = stdout.execute(cursor::Show);
    let _ = stdout.flush();

    match result {
        Ok(reason) => {
            println!("[stree-attach] {}", reason);
            Ok(())
        }
        Err(e) => Err(e),
    }
}

fn attach_main_loop(
    sock: &UnixStream,
    out: &mut std::io::BufWriter<std::io::Stdout>,
    client_key: &str, // 【P12a】RUN 帧本地执行时注入 STREE_CLIENT_KEY（客户端侧脚本同获身份）
) -> Result<String, Box<dyn std::error::Error>> {
    // 下行：独立线程做阻塞式定长读帧，经通道交给主循环
    let reader = sock.try_clone()?;
    let (tx, rx) = std::sync::mpsc::channel::<(u8, u32, u32, Option<Vec<u8>>)>();
    std::thread::spawn(move || {
        let mut reader = reader;
        let mut header = [0u8; 14];
        loop {
            match reader.read_exact(&mut header) {
                Ok(_) => {
                    let ftype = header[1];
                    // 【@sync】把 epoch/seq 一起交给主循环做断号检测
                    let fepoch = u32::from_be_bytes([header[2], header[3], header[4], header[5]]);
                    let fseq = u32::from_be_bytes([header[6], header[7], header[8], header[9]]);
                    let len = u32::from_be_bytes([header[10], header[11], header[12], header[13]])
                        as usize;
                    if len > MAX_PAYLOAD {
                        let _ = tx.send((0, 0, 0, None));
                        break;
                    }
                    let mut payload = vec![0u8; len];
                    if reader.read_exact(&mut payload).is_err() {
                        let _ = tx.send((ftype, fepoch, fseq, None));
                        break;
                    }
                    if tx.send((ftype, fepoch, fseq, Some(payload))).is_err() {
                        break;
                    }
                }
                Err(_) => {
                    let _ = tx.send((0, 0, 0, None));
                    break;
                }
            }
        }
    });

    let mut reason = String::from("detached");
    // 【@sync 断号自愈】下行帧序号跟踪：
    // - Full 帧无条件接受，重置对齐状态；
    // - Diff 帧要求 (epoch, seq) 连续，否则丢弃本帧并发 Sync 请求，
    //   等 daemon 置 pending_full 后的下一帧 Full 对齐（空转帧也会放行，见 send_frame）。
    // - sync_requested 防抖：请求发出后到 Full 到达前不重复请求。
    let mut have_sync = false;
    let mut cur_epoch: u32 = 0;
    let mut last_seq: u32 = 0;
    let mut sync_requested = false;
    // 【P11】悬停节流游标：Moved 只在跨格时上行（悬停夺焦/悬停数据只关心落在哪格，
    // 同格内的逐像素事件无意义 —— 旧行为是整体丢弃，P11 起改为节流转发）
    let mut last_hover_cell: Option<(u16, u16)> = None;
    loop {
        // 1. 键盘 / resize 上行
        if event::poll(Duration::from_millis(20))? {
            match event::read()? {
                Event::Key(k) => {
                    // 本地脱离：Ctrl-Q（不转发给 daemon）
                    if k.code == KeyCode::Char('q') && k.modifiers.contains(KeyModifiers::CONTROL) {
                        break;
                    }
                    if let Some(msg) = encode_key(&k) {
                        let mut s = sock;
                        s.write_all(&msg)?;
                        s.flush()?;
                    }
                }
                Event::Resize(c, r) => {
                    let mut s = sock;
                    s.write_all(&encode_resize(c, r))?;
                    s.flush()?;
                }
                Event::Mouse(m) => {
                    // 【P11】Moved 悬停跨格节流后转发（encode_mouse kind=5）；其余事件照旧。
                    // Down/Drag/Up 重置游标：拖拽/点击后同格的首次 Moved 也要上报，
                    // 避免悬停焦点停在拖拽前记录的旧格判定上。
                    let deliver = if matches!(m.kind, MouseEventKind::Moved) {
                        let cell = (m.column, m.row);
                        let fresh = last_hover_cell != Some(cell);
                        if fresh {
                            last_hover_cell = Some(cell);
                        }
                        fresh
                    } else {
                        if !matches!(m.kind, MouseEventKind::Drag(_)) {
                            last_hover_cell = None;
                        }
                        true
                    };
                    if deliver {
                        if let Some(msg) = encode_mouse(&m) {
                            let mut s = sock;
                            s.write_all(&msg)?;
                            s.flush()?;
                        }
                    }
                }
                _ => {}
            }
        }

        // 2. 帧下行
        while let Ok((ftype, fepoch, fseq, msg)) = rx.try_recv() {
            match msg {
                Some(bytes) => {
                    if ftype == FRAME_TYPE_RUN {
                        // 【P10/E】daemon 下发的交互式命令：本地挂起 TUI 执行（fm/vim 等），
                        // 退出后恢复 TUI、请求全量重同步（下一帧 Full 重铺整屏）并回执 ExecDone
                        let cmd = String::from_utf8_lossy(&bytes).to_string();
                        let _ = terminal::disable_raw_mode();
                        let _ = out.execute(terminal::LeaveAlternateScreen);
                        let _ = out.execute(cursor::Show);
                        let _ = out.flush();
                        let _ = std::process::Command::new("sh")
                            .arg("-c")
                            .arg(&cmd)
                            .env("STREE_CLIENT_KEY", client_key) // 【P12a】本地交互执行同样带端身份
                            .status();
                        let _ = terminal::enable_raw_mode();
                        let _ = out.execute(terminal::EnterAlternateScreen);
                        let _ = out.execute(EnableMouseCapture);
                        let _ = out.execute(cursor::Hide);
                        let _ = out.flush();

                        // 【P-attach-resync】编辑器期间 reader 线程仍在收帧，那些是"恢复前"的
                        // Diff：终端刚进空白 alt screen，Diff 只画变化格 → 半屏残影。
                        // 段落结束后终端状态未知 ≡ 新连接：丢弃缓冲帧 + 清对齐态，只接 Full。
                        let mut peer_closed = false;
                        while let Ok((_, _, _, payload)) = rx.try_recv() {
                            if payload.is_none() {
                                peer_closed = true; // 断连哨兵不能被吞掉
                            }
                        }
                        if peer_closed {
                            return Ok("daemon closed the connection".to_string());
                        }
                        have_sync = false;
                        sync_requested = true; // 下面这一发就是请求，置防抖标记避免重复发

                        send_sync(sock)?;
                        let mut s = sock;
                        s.write_all(&[UP_TYPE_EXECDONE])?;
                        s.flush()?;
                        continue;
                    }
                    if ftype == FRAME_TYPE_REJECT {
                        reason = String::from_utf8_lossy(&bytes).trim().to_string();
                        return Ok(reason);
                    }
                    if ftype == FRAME_TYPE_FULL {
                        // Full 帧无条件接受并重置对齐状态（新投影首帧 / @sync 应答都走这里）
                        cur_epoch = fepoch;
                        last_seq = fseq;
                        have_sync = true;
                        sync_requested = false;
                        out.write_all(&bytes)?;
                        out.flush()?;
                    } else if !have_sync || fepoch != cur_epoch {
                        // 未对齐或换了 epoch：Diff 不可用，丢弃并请求全量
                        if !sync_requested {
                            send_sync(sock)?;
                            sync_requested = true;
                        }
                    } else if fseq == last_seq.wrapping_add(1) {
                        // 正常连续 Diff
                        last_seq = fseq;
                        out.write_all(&bytes)?;
                        out.flush()?;
                    } else if !sync_requested {
                        // 断号 / 重复 / 乱序：丢弃本帧，请求全量重同步
                        send_sync(sock)?;
                        sync_requested = true;
                    }
                }
                None => {
                    reason = String::from("daemon closed the connection");
                    return Ok(reason);
                }
            }
        }
    }
    Ok(reason)
}

/// 【@sync】上行重同步请求：单字节消息（daemon 收到后置 pending_full）。
fn send_sync(sock: &UnixStream) -> std::io::Result<()> {
    let mut s = sock;
    s.write_all(&[UP_TYPE_SYNC])?;
    s.flush()
}
