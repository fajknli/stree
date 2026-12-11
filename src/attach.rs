// src/attach.rs
//
// 投影管线 v1（单投影）：
// - daemon 侧 AttachServer：bind <runtime>/stree_attach_<pid>.sock，单客户端槽位。
//   新客户端 → 调用方置 engine.needs_relayout → 下一次渲染重算布局 + force_full（【S5】原"清 prev_rects"）；
//   每个 tick 把渲染字节装帧下发；上行有 键盘 + resize + @sync 重同步请求（鼠标/拖拽 = Phase 3）。
// - 客户端 run_attach_client：自己的 TTY 进 raw mode + alternate screen，
//   帧字节直写 stdout，键盘/resize 编码上行，Ctrl-Q 本地脱离。
//
// 下行帧（对齐计划拍板的帧头）：[ver u8][type u8][epoch u32 BE][seq u32 BE][len u32 BE] + payload
//   type: 1=Full 2=Diff。payload = 本 tick 渲染出的 ANSI 字节（render_all 的输出原样）。
// 上行消息：[type u8] + payload
//   type 1 = Key:    [kind u8][modifiers u8][code_tag u8](+ Char: [u32 LE utf-32])
//   type 2 = Resize: [cols u16 LE][rows u16 LE]
//   type 3 = Sync:   无 payload。客户端检测到 epoch/seq 断号/乱序时发送；
//            daemon 收到后置 pending_full，下一帧（含空转帧）走 Full 通道对齐状态。
//
// 为什么 v1 不需要动 buffer 结构（对照源码核实）：
// - buffer.rs diff_and_flush 每次调用开头强制 SetAttribute(Reset)：帧自带 SGR 复位，
//   投影终端状态永远能对齐；
// - ui/mod.rs render_all 在 needs_relayout 或 sink.prev_rects 为空时走 force_full（SGR 复位 + Clear All + 全量 diff）；
// - CURR/PREV buffer 尺寸不符时自动重建（ui/mod.rs L81/L168）：投影 resize 后布局/缓冲自愈。

use crossterm::event::{self, Event, KeyCode, KeyEvent, KeyEventKind, KeyEventState, KeyModifiers};
use crossterm::{cursor, terminal, ExecutableCommand};
use std::io::{Read, Write};
use std::os::unix::net::{UnixListener, UnixStream};
use std::time::Duration;

use crate::ui::RenderSink; // 【2a 步骤 4b】发送侧光标状态随 sink（last_sent_show）

pub const FRAME_VERSION: u8 = 1;
pub const FRAME_TYPE_FULL: u8 = 1;
pub const FRAME_TYPE_DIFF: u8 = 2;
pub const FRAME_TYPE_REJECT: u8 = 3; // 拒绝新投影：payload = 原因文本，客户端显示后干净退出

const UP_TYPE_KEY: u8 = 1;
const UP_TYPE_RESIZE: u8 = 2;
const UP_TYPE_SYNC: u8 = 3; // 客户端检测到断号/换 epoch 时请求全量重同步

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
    Some(KeyEvent { code, modifiers, kind, state: KeyEventState::NONE })
}

fn encode_resize(cols: u16, rows: u16) -> Vec<u8> {
    let mut buf = Vec::with_capacity(5);
    buf.push(UP_TYPE_RESIZE);
    buf.extend_from_slice(&cols.to_le_bytes());
    buf.extend_from_slice(&rows.to_le_bytes());
    buf
}

// ============================================================
// daemon 侧
// ============================================================

pub struct AttachServer {
    pub socket_path: String,
    listener: UnixListener,
    client: Option<UnixStream>,
    read_acc: Vec<u8>,   // 上行字节累积器（非阻塞读 → 按消息切）
    epoch: u32,          // 每次新投影接入 +1
    seq: u32,            // 本 epoch 内帧序号
    pending_full: bool,  // 新客户端 → 下一帧标 Full
    // 【2a 步骤 4b】last_sent_show 迁入 RenderSink（随投影各持一份；
    // attach 只在 send_frame 里探查 payload 并读写它，不再自己驻留该状态）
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
            client: None,
            read_acc: Vec::new(),
            epoch: 0,
            seq: 0,
            pending_full: false,
        })
    }

    /// 收新连接。v1 单投影：槽位被占时直接拒绝多余连接。
    /// 返回 true = 有新投影接入（调用方须置 engine.needs_relayout 强制全量帧）。
    pub fn accept_pending(&mut self, sink: &mut dyn RenderSink) -> bool {
        let mut new_client = false;
        loop {
            match self.listener.accept() {
                Ok((mut stream, _)) => {
                    if self.client.is_some() {
                        // v1 单投影：拒绝。走正式帧（type=3），客户端能显示原因而不是莫名的"连接被关"
                        let payload = b"another projection is already attached (v1 = single); Ctrl-Q it first";
                        let mut frame = Vec::with_capacity(14 + payload.len());
                        frame.push(FRAME_VERSION);
                        frame.push(FRAME_TYPE_REJECT);
                        frame.extend_from_slice(&0u32.to_be_bytes()); // epoch 0
                        frame.extend_from_slice(&0u32.to_be_bytes()); // seq 0
                        frame.extend_from_slice(&(payload.len() as u32).to_be_bytes());
                        frame.extend_from_slice(payload);
                        let _ = stream.write_all(&frame);
                        let _ = stream.flush();
                        let _ = stream.shutdown(std::net::Shutdown::Both);
                        continue;
                    }
                    let _ = stream.set_nonblocking(true);
                    self.client = Some(stream);
                    self.read_acc.clear();
                    self.epoch = self.epoch.wrapping_add(1);
                    self.seq = 0;
                    self.pending_full = true;
                    sink.set_last_sent_show(false); // 【4b】新终端光标状态未知，随 sink 复位
                    new_client = true;
                }
                Err(ref e) if e.kind() == std::io::ErrorKind::WouldBlock => break,
                Err(_) => break,
            }
        }
        new_client
    }

    /// 上行：键盘 + resize。客户端断开（EOF/错误）就地丢弃。
    pub fn drain_upstream(&mut self) -> (Vec<KeyEvent>, Option<(u16, u16)>) {
        let mut keys = Vec::new();
        let mut resize = None;
        let Some(stream) = self.client.as_mut() else { return (keys, resize) };

        let mut tmp = [0u8; 4096];
        loop {
            match stream.read(&mut tmp) {
                Ok(0) => {
                    self.drop_client();
                    return (keys, resize);
                }
                Ok(n) => self.read_acc.extend_from_slice(&tmp[..n]),
                Err(ref e) if e.kind() == std::io::ErrorKind::WouldBlock => break,
                Err(ref e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                Err(_) => {
                    self.drop_client();
                    return (keys, resize);
                }
            }
        }

        let mut consumed = 0usize;
        while self.read_acc.len() - consumed >= 1 {
            let t = self.read_acc[consumed];
            match t {
                UP_TYPE_KEY => {
                    if self.read_acc.len() - consumed < 4 {
                        break;
                    }
                    let tag = self.read_acc[consumed + 3];
                    let msg_len = if tag == 0 { 8usize } else { 4usize };
                    if self.read_acc.len() - consumed < msg_len {
                        break;
                    }
                    if let Some(k) = decode_key(&self.read_acc[consumed + 1..consumed + msg_len]) {
                        keys.push(k);
                    }
                    consumed += msg_len;
                }
                UP_TYPE_RESIZE => {
                    if self.read_acc.len() - consumed < 5 {
                        break;
                    }
                    let cols = u16::from_le_bytes([self.read_acc[consumed + 1], self.read_acc[consumed + 2]]);
                    let rows = u16::from_le_bytes([self.read_acc[consumed + 3], self.read_acc[consumed + 4]]);
                    resize = Some((cols, rows));
                    consumed += 5;
                }
                UP_TYPE_SYNC => {
                    // 【@sync 断号自愈】客户端发现 epoch/seq 失步 → 请求全量。
                    // 置 pending_full：下一帧走 Full 通道（空转帧也放行，见 send_frame）。
                    self.pending_full = true;
                    consumed += 1;
                }
                _ => {
                    consumed += 1; // 未知类型：丢一个字节自愈
                }
            }
        }
        self.read_acc.drain(..consumed);
        (keys, resize)
    }

    /// 客户端断开就地丢弃。
    fn drop_client(&mut self) {
        if let Some(s) = self.client.take() {
            let _ = s.shutdown(std::net::Shutdown::Both);
        }
        self.read_acc.clear();
    }

    /// 把渲染字节装帧下发。空转帧（只有复位+隐藏光标）不下发，
    /// 但如果上一帧带光标 Show，则空转帧也要发（投影需要收到 Hide）；
    /// 如果有挂起的 @sync/新投影全量请求，空转帧也放行 —— 客户端在等对齐帧。
    pub fn send_frame(&mut self, payload: &[u8], sink: &mut dyn RenderSink) {
        if self.client.is_none() {
            return;
        }
        let is_idle = payload == IDLE_PAYLOAD;
        if is_idle && !sink.last_sent_show() && !self.pending_full {
            return; // 空转帧过滤
        }

        // just for test, don't open it in real tool
        // 【临时验收：@sync 断号】只丢 DIFF 帧，制造 seq 空洞；Full 永远放行，
        // 且不碰 pending_full —— 否则首帧 Full 被丢后客户端永久黑屏。
        //if !self.pending_full {
        //    use std::sync::atomic::{AtomicU32, Ordering};
        //    static DROP_COUNTER: AtomicU32 = AtomicU32::new(0);
        //    let n = DROP_COUNTER.fetch_add(1, Ordering::Relaxed);
        //    if n % 5 == 4 {
        //        self.seq = self.seq.wrapping_add(1);
        //        return;
        //    }
        //}

        let frame_type = if self.pending_full { FRAME_TYPE_FULL } else { FRAME_TYPE_DIFF };
        let mut frame = Vec::with_capacity(payload.len() + 14);
        frame.push(FRAME_VERSION);
        frame.push(frame_type);
        frame.extend_from_slice(&self.epoch.to_be_bytes());
        frame.extend_from_slice(&self.seq.to_be_bytes());
        frame.extend_from_slice(&(payload.len() as u32).to_be_bytes());
        frame.extend_from_slice(payload);
        self.seq = self.seq.wrapping_add(1);
        self.pending_full = false;

        if let Some(stream) = self.client.as_mut() {
            if stream.write_all(&frame).is_err() {
                self.drop_client();
                return;
            }
            let _ = stream.flush();
        }
        sink.set_last_sent_show(payload.len() >= CURSOR_SHOW_SEQ.len()
            && payload.windows(CURSOR_SHOW_SEQ.len()).any(|w| w == CURSOR_SHOW_SEQ));
    }

    /// 【@sync 修复】查询是否有挂起的"需要全量帧"请求（不清标记）。
    /// 调用方（run_daemon_loop）据此在渲染前置 engine.needs_relayout，
    /// 让 render_all 走 force_full 产出整屏字节；标记本身仍由 send_frame 消费以贴 FULL 标签。
    pub fn needs_full(&self) -> bool {
        self.pending_full
    }

    /// 【语义修正 v2.1】投影请求退出（__EXIT__）：断开当前客户端，保留监听与会话；
    /// daemon 继续运行，下一个 attach 接入时走 Full 帧重新对齐。
    pub fn kick_client(&mut self) {
        self.drop_client();
    }

    pub fn cleanup(&mut self) {
        self.drop_client();
        let _ = std::fs::remove_file(&self.socket_path);
    }
}

// ============================================================
// 投影客户端（stree attach <key>）
// ============================================================

pub fn run_attach_client(key: &str) -> Result<(), Box<dyn std::error::Error>> {
    let entry = crate::registry::lookup_alive(key)?.ok_or_else(|| {
        format!("[stree-attach] no alive daemon with key '{}'. Run 'stree ls'.", key)
    })?;
    if entry.attach_sock.is_empty() {
        return Err("[stree-attach] daemon 未开放 attach socket（旧版 daemon？请重启 daemon）".into());
    }

    let stream = UnixStream::connect(&entry.attach_sock)?;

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
    stdout.flush()?;

    let result = attach_main_loop(&stream, &mut stdout);

    // 无条件恢复终端
    let _ = terminal::disable_raw_mode();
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
                    let len = u32::from_be_bytes([
                        header[10], header[11], header[12], header[13],
                    ]) as usize;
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
                _ => {}
            }
        }

        // 2. 帧下行
        while let Ok((ftype, fepoch, fseq, msg)) = rx.try_recv() {
            match msg {
                Some(bytes) => {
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
