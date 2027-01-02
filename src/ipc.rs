// src/ipc.rs
//
// 【P13 Clean Slate】单一帧格式 —— 无版本位、无协商、无降级。
// CLI 与引擎同仓同编译，不存在混版本窗口；一切为兼容旧版而存在的
// 逻辑（版本判定 / v1-v2 兼容读 / 降级重发）已整体移除。
//
// 线格式（全部大端）：
//   16 字节定长头: [target_len u32][data_len u64][meta_len u32]
//   payload:       target + data + meta
//   应答:          引擎处理完写 "OK"；帧被拒写 "ERROR: Invalid header"。
//
// meta = 极简键值对串 "k=v|k=v"：
//   sink=ck        client_key（分区路由；缺省 = 全局）
//   select=id      数据落地后立即应用的选中项（同帧原子）
//   title=xxx      同帧应用的树标题
//   cwd=path       【P-fg-exec】@exec 子进程的工作目录（CLI --cwd；值不得含 '|'）
//   规则：未知键忽略；重复键后者生效；值可含 '='（按第一个 '=' 切分）；
//   值不得含 '|' —— 唯一生产者是本文件的 encode_meta，出口处拒绝。
//   meta_len = 0 即无 meta。
//
// 【P-fg-exec】应答三态（IpcReply）：Ack = 已应用（写 OK 后断开）；Reject = 引擎侧拒绝
// （写 "ERROR: …" 后断开）；Park = 已受理、回执延后到 episode 结束（连接保留并标记
// parked，停止切帧；请求方死亡 = 该连接 EOF ⇒ 撤销 episode，I2 三一）。

use crate::{log_error, log_warn};
use std::io::{BufRead, IsTerminal, Read, Write};
use std::os::unix::net::{UnixListener, UnixStream};
use std::time::Duration;

const MAX_DATA_SIZE: usize = 512 * 1024; // 512KB 硬上限
const TARGET_MAX_SIZE: usize = 128;
const META_MAX_SIZE: usize = 1024;
// 【B-fix】非阻塞 fd 上 SO_RCVTIMEO/SO_SNDTIMEO 是空操作（O_NONBLOCK 优先，read 立即
// EAGAIN），原 IPC_READ_TIMEOUT / IPC_WRITE_TIMEOUT 删除。"主循环不阻塞"改由
// 非阻塞读 + 每 tick 读预算保证，不再靠超时兜。
const IPC_MAX_CONNS: usize = 32; // 活连接上限（防 FD 耗尽）
const IPC_READ_BUDGET: usize = 4 * 1024 * 1024; // 单连接单 tick 读上限（防洪泛饿死主循环）
const IPC_ACC_MAX: usize = 2 * MAX_DATA_SIZE; // 单连接累积上限（超 = 洪泛/畸形 → 断开）

/// 同帧原子提交的 meta（由 meta 键值对串解析而来）。
#[derive(Debug, Clone, Default, PartialEq)]
pub struct FrameMeta {
    pub sink: Option<String>,
    pub select: Option<String>,
    pub title: Option<String>,
    pub stream: Option<String>, // 【B方案新增】若为 "1"，表示流式持续推送，引擎不清零滚动且保持连接
    /// 【Pixels】"WxH"：data 是 base64(RGBA)，引擎解码后光栅化。缺省 = 纯文本。
    pub pixels: Option<String>,
    /// 【P-fg-exec】@exec 子进程的工作目录（CLI `--cwd`）。只对 `@exec` 有意义。
    pub cwd: Option<String>,
}

/// 【P-fg-exec】帧处理方（handler）的应答。见文件头「应答三态」。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum IpcReply {
    /// 已应用：写 `OK` 后断开（stree update / @ping 等一次性帧的既有契约）
    Ack,
    /// 引擎侧拒绝：写 `ERROR: <msg>` 后断开，CLI 退出码 4
    Reject(String),
    /// 已受理、回执延后：连接保留并标记 parked，episode 结束时由 `finish_parked` 写 `OK`
    Park,
}

/// 【P-fg-exec】`@exec` 的 data 解析：NUL 分隔 argv，execvp 口径零 quoting。
/// 只弹掉**末尾那一个**空串（`printf '%s\0'` 的尾随 NUL），中间的空参数原样保留
/// （空参数是合法 argv）；不以 NUL 结尾也接受。
/// 返回 None = 没有可执行的东西：切完为空，或程序名（argv[0]）为空串。
pub fn parse_exec_argv(data: &str) -> Option<Vec<String>> {
    let mut argv: Vec<String> = data.split('\0').map(str::to_string).collect();
    if argv.last().map(String::is_empty) == Some(true) {
        argv.pop();
    }
    match argv.first() {
        Some(prog) if !prog.is_empty() => Some(argv),
        _ => None,
    }
}

impl FrameMeta {
    /// 分区路由用的 sink 视图：None/空串统一归约为 ""（引擎全局路径判据与旧版一致）
    pub fn sink_or_empty(&self) -> &str {
        self.sink.as_deref().unwrap_or("")
    }

    /// 【Pixels】"WxH" → (w, h)；非法/缺省 → None（调用方回退纯文本，不静默画烂）
    pub fn pixels_dims(&self) -> Option<(u16, u16)> {
        let s = self.pixels.as_deref()?;
        let (a, b) = s.split_once('x')?;
        let w: u16 = a.trim().parse().ok()?;
        let h: u16 = b.trim().parse().ok()?;
        if w == 0 || h == 0 {
            return None;
        }
        Some((w, h))
    }
}

/// 一帧 IPC 的完整载荷。
#[derive(Debug, Clone)]
pub struct IpcFrame {
    pub target: String,
    pub data: String,
    pub meta: FrameMeta,
}

/// meta 键值对串解析："sink=ck|select=id|title=xxx"。
/// 极简规则：未知键忽略；重复键后者生效；无 '=' 的段忽略；空串 → 全 None。
pub fn parse_meta(s: &str) -> FrameMeta {
    let mut meta = FrameMeta::default();
    for part in s.split('|') {
        if let Some((k, v)) = part.split_once('=') {
            match k {
                "sink" => meta.sink = Some(v.to_string()),
                "select" => meta.select = Some(v.to_string()),
                "title" => meta.title = Some(v.to_string()),
                "stream" => meta.stream = Some(v.to_string()), // 【B方案新增】
                "pixels" => meta.pixels = Some(v.to_string()), // 【Pixels】"WxH"
                "cwd" => meta.cwd = Some(v.to_string()), // 【P-fg-exec】@exec 工作目录
                _ => {}
            }
        }
    }
    meta
}

/// meta 键值对串编码（CLI 唯一生产者出口）。值含 '|' 无法编码 → 拒绝；
/// select 空 id → 拒绝。返回 Err 带明确原因，CLI 报错退出，不发出残帧。
pub fn encode_meta(
    sink: Option<&str>,
    select: Option<&str>,
    title: Option<&str>,
    stream: Option<&str>,
) -> Result<String, String> {
    let mut pairs: Vec<String> = Vec::new();
    if let Some(s) = sink.filter(|s| !s.is_empty()) {
        if s.contains('|') {
            return Err("--sink 值含 '|'，无法编码".into());
        }
        pairs.push(format!("sink={s}"));
    }
    if let Some(id) = select {
        if id.is_empty() {
            return Err("--after-select 不能为空".into());
        }
        if id.contains('|') {
            return Err("--after-select 值含 '|'，无法编码".into());
        }
        pairs.push(format!("select={id}"));
    }
    if let Some(t) = title {
        if t.contains('|') {
            return Err("--after-title 值含 '|'，无法编码".into());
        }
        pairs.push(format!("title={t}"));
    }
    if let Some(s) = stream.filter(|s| !s.is_empty()) {
        if s.contains('|') {
            return Err("--stream 值含 '|'，无法编码".into());
        }
        pairs.push(format!("stream={s}"));
    }
    let meta = pairs.join("|");
    if meta.len() > META_MAX_SIZE {
        return Err(format!("meta 总长越界（≤{META_MAX_SIZE} 字节）"));
    }
    Ok(meta)
}

/// 【P-fg-exec】把 `--cwd` 追加进 meta 串。照 pixels 先例在 encode_meta 之后追加，
/// 不改 encode_meta 签名（十来处测试调用不必动）。与 pixels 不同的是：cwd 是**用户给的**，
/// 「引擎自造整数不含 '|'」的前提不成立 ⇒ 含 '|' 必须在此拒绝（fail-loud，与 --sink 同款）。
/// 追加后复查总长：越界的帧会被 slice_frame 当坏头整帧拒收，不如在 CLI 侧说清楚。
pub fn append_cwd_meta(meta: &str, cwd: Option<&str>) -> Result<String, String> {
    let Some(cwd) = cwd else {
        return Ok(meta.to_string());
    };
    if cwd.is_empty() {
        return Err("--cwd 不能为空".into());
    }
    if cwd.contains('|') {
        return Err("--cwd 值含 '|'，无法编码".into());
    }
    let joined = if meta.is_empty() {
        format!("cwd={cwd}")
    } else {
        format!("{meta}|cwd={cwd}")
    };
    if joined.len() > META_MAX_SIZE {
        return Err(format!("meta 总长越界（≤{META_MAX_SIZE} 字节）"));
    }
    Ok(joined)
}

/// 帧编码：16 字节头 + target + data + meta（run_ctrl_command / send_frame 共用）。
fn encode_frame(target: &str, data: &str, meta: &str) -> Vec<u8> {
    let t = target.as_bytes();
    let d = data.as_bytes();
    let m = meta.as_bytes();
    let mut out = Vec::with_capacity(16 + t.len() + d.len() + m.len());
    out.extend_from_slice(&(t.len() as u32).to_be_bytes());
    out.extend_from_slice(&(d.len() as u64).to_be_bytes());
    out.extend_from_slice(&(m.len() as u32).to_be_bytes());
    out.extend_from_slice(t);
    out.extend_from_slice(d);
    out.extend_from_slice(m);
    out
}

// ================= 【Pixels】base64（零依赖，手写） =================
// 为什么 base64：IPC 的 data 是 String（from_utf8_lossy），二进制必死。
// base64 让帧格式一个字不改，33% 开销对 40×40 RGBA（6.4KB→8.5KB）完全无感。
const B64: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

pub fn b64_encode(src: &[u8]) -> String {
    let mut out = String::with_capacity((src.len() + 2) / 3 * 4);
    for chunk in src.chunks(3) {
        let b0 = chunk[0] as u32;
        let b1 = chunk.get(1).copied().unwrap_or(0) as u32;
        let b2 = chunk.get(2).copied().unwrap_or(0) as u32;
        let n = (b0 << 16) | (b1 << 8) | b2;
        out.push(B64[(n >> 18) as usize & 63] as char);
        out.push(B64[(n >> 12) as usize & 63] as char);
        out.push(if chunk.len() > 1 {
            B64[(n >> 6) as usize & 63] as char
        } else {
            '='
        });
        out.push(if chunk.len() > 2 {
            B64[n as usize & 63] as char
        } else {
            '='
        });
    }
    out
}

/// 解码；任何非法字符/长度 → None（调用方回退纯文本）
pub fn b64_decode(src: &str) -> Option<Vec<u8>> {
    fn val(c: u8) -> Option<u32> {
        match c {
            b'A'..=b'Z' => Some((c - b'A') as u32),
            b'a'..=b'z' => Some((c - b'a' + 26) as u32),
            b'0'..=b'9' => Some((c - b'0' + 52) as u32),
            b'+' => Some(62),
            b'/' => Some(63),
            _ => None,
        }
    }
    let bytes: Vec<u8> = src.bytes().filter(|&b| b != b'\n' && b != b'\r').collect();
    if bytes.len() % 4 != 0 {
        return None;
    }
    let mut out = Vec::with_capacity(bytes.len() / 4 * 3);
    for q in bytes.chunks(4) {
        let pad = q.iter().rev().take_while(|&&c| c == b'=').count();
        if pad > 2 {
            return None;
        }
        let mut n: u32 = 0;
        for (i, &c) in q.iter().enumerate() {
            let v = if c == b'=' {
                if i < 2 {
                    return None;
                } // '=' 只能出现在末两位
                0
            } else {
                val(c)?
            };
            n = (n << 6) | v;
        }
        out.push((n >> 16) as u8);
        if pad < 2 {
            out.push((n >> 8) as u8);
        }
        if pad < 1 {
            out.push(n as u8);
        }
    }
    Some(out)
}

/// 【B-fix】从累积器 at 处增量切一帧（纯字节，不碰 socket）。
/// Ok(Some((frame, next_at))) = 切出完整帧；Ok(None) = 半包，字节留在 acc 等下 tick；
/// Err(()) = 头非法（长度不可信，无法自愈）→ 调用方回 ERROR 并断开。
///
/// 为什么必须这样：非阻塞 socket 上 read_exact 读到一半遇 WouldBlock 会返回 Err，
/// 已读字节随局部 buffer 一起丢弃 —— 下一 tick 从帧中间当 header 读 → 永久失步。
/// 16 字节头通常整块到，但几 KB 的 payload 必然分裂，30fps 真跑必坏。
fn slice_frame(acc: &[u8], at: usize) -> Result<Option<(IpcFrame, usize)>, ()> {
    let rest = &acc[at..];
    if rest.len() < 16 {
        return Ok(None);
    }

    let target_len = u32::from_be_bytes([rest[0], rest[1], rest[2], rest[3]]) as usize;
    let data_len = u64::from_be_bytes([
        rest[4], rest[5], rest[6], rest[7], rest[8], rest[9], rest[10], rest[11],
    ]) as usize;
    let meta_len = u32::from_be_bytes([rest[12], rest[13], rest[14], rest[15]]) as usize;

    if target_len == 0
        || target_len > TARGET_MAX_SIZE
        || data_len > MAX_DATA_SIZE
        || meta_len > META_MAX_SIZE
    {
        return Err(());
    }

    let total = 16 + target_len + data_len + meta_len;
    if rest.len() < total {
        return Ok(None);
    } // 半包：不消费任何字节

    let t_end = 16 + target_len;
    let d_end = t_end + data_len;
    let frame = IpcFrame {
        target: String::from_utf8_lossy(&rest[16..t_end]).into_owned(),
        data: String::from_utf8_lossy(&rest[t_end..d_end]).into_owned(),
        meta: parse_meta(&String::from_utf8_lossy(&rest[d_end..total])),
    };
    Ok(Some((frame, at + total)))
}

/// 【B-fix】单连接状态：非阻塞流 + 字节累积器。
/// acc 让"读多少存多少、按长度切帧、不够留到下 tick"成为可能（与 attach.rs
/// drain_upstream 的 read_acc 同款形状）。
struct IpcConn {
    stream: UnixStream,
    acc: Vec<u8>,
    /// 【P-fg-exec】已受理 @exec、回执延后：停止切帧，只探测连接存活性（EOF = 请求方死亡）
    parked: bool,
}

pub struct IpcServer {
    pub socket_path: String,
    listener: UnixListener,
    conns: Vec<IpcConn>, // 【B-fix】活连接（一次性 + 流式统一存这里）
}

impl IpcServer {
    pub fn new() -> Result<Self, Box<dyn std::error::Error>> {
        let pid = std::process::id();
        // 【修复】强制基于当前 PID 生成路径，防止外部环境变量污染导致 Socket 冲突
        // 【还债】socket 落在受控运行目录（${XDG_RUNTIME_DIR:-/tmp/stree-$UID}，0700），
        // 不再裸放共享 /tmp 顶层
        let socket_path = crate::runtime::path_in_runtime(&format!("stree_{}.sock", pid))?
            .to_string_lossy()
            .to_string();

        // 防线1：启动预删
        let _ = std::fs::remove_file(&socket_path);

        let listener = UnixListener::bind(&socket_path)?;
        listener.set_nonblocking(true)?;

        Ok(Self {
            socket_path,
            listener,
            conns: Vec::new(),
        })
    }

    /// 【B-fix】每 tick：收新连接 → 逐连接非阻塞 drain → 增量切帧 → 合并应用。
    /// handler 返回 IpcReply：Ack = 一次性帧（回 OK 后断开）；Park = 【P-fg-exec】已受理、
    /// 回执延后（连接标记 parked 并停止切帧）；流式帧的返回值按既有契约丢弃。
    /// 返回 true = 本 tick 有 parked 连接观察到 EOF（请求方死亡 ⇒ 调用方须撤销 episode，I2）。
    /// 两个原病灶在此根治：
    ///   ① 半包失步：不再对 socket 调 read_exact，改 acc + slice_frame；
    ///   ② 无合并：本 tick 把 socket 读干，流帧按 target 只留最后一帧（latest-wins），
    ///      producer 快于渲染也不再堆积延迟。
    pub fn try_accept_and_poll<F>(&mut self, mut handler: F) -> bool
    where
        F: FnMut(&IpcFrame) -> IpcReply,
    {
        // 1. 收新连接（listener 非阻塞）
        loop {
            match self.listener.accept() {
                Ok((stream, _)) => {
                    if self.conns.len() >= IPC_MAX_CONNS {
                        let mut s = stream;
                        let _ = s.write_all(b"ERROR: too many ipc connections");
                        let _ = s.shutdown(std::net::Shutdown::Both);
                        continue;
                    }
                    let _ = stream.set_nonblocking(true);
                    // 不设读写超时：非阻塞 fd 上是空操作（见常量区注）
                    self.conns.push(IpcConn {
                        stream,
                        acc: Vec::new(),
                        parked: false,
                    });
                }
                Err(ref e) if e.kind() == std::io::ErrorKind::WouldBlock => break,
                Err(e) => {
                    log_error!("IPC Accept 错误: {}", e);
                    break;
                }
            }
        }

        // 2. 逐连接 drain + 切帧 + 应用（不用 retain_mut：要回收「parked 连接死亡」这个事件）
        let mut parked_died = false;
        let mut i = 0;
        while i < self.conns.len() {
            match pump_conn(&mut self.conns[i], &mut handler) {
                ConnOutcome::Keep => i += 1,
                ConnOutcome::Drop => {
                    self.conns.remove(i);
                }
                ConnOutcome::ParkedDied => {
                    self.conns.remove(i);
                    parked_died = true;
                }
            }
        }
        parked_died
    }

    /// 【P-fg-exec】episode 结束时给所有 parked 连接写回执并关闭。
    /// 返回 true = 确有 parked 请求方（它活着、马上会推更聪明的帧 ⇒ 引擎不再刷新，I6）。
    pub fn finish_parked(&mut self) -> bool {
        finish_parked_conns(&mut self.conns)
    }
}

/// 【P-fg-exec】`finish_parked` 的自由函数形态（可单测）。
/// 写 `OK` 后 shutdown 并移除连接；写失败（请求方恰好刚死）同样移除。
fn finish_parked_conns(conns: &mut Vec<IpcConn>) -> bool {
    let mut had = false;
    conns.retain_mut(|conn| {
        if !conn.parked {
            return true;
        }
        had = true;
        let _ = conn.stream.write_all(b"OK");
        let _ = conn.stream.shutdown(std::net::Shutdown::Both);
        false
    });
    had
}

/// 【P-fg-exec】`pump_conn` 的结果：保留 / 移除 / parked 连接观察到 EOF。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConnOutcome {
    Keep,
    Drop,
    ParkedDied,
}

/// 【B-fix】单连接一 tick 的处理：非阻塞 drain → 增量切帧 → 应用。
/// 返回值决定该连接去留：Drop = 移除（EOF / 错误 / 坏头 / 一次性完成 / 洪泛）；
/// ParkedDied = 【P-fg-exec】parked 连接观察到 EOF（请求方死亡）。
/// 抽成自由函数是为了可单测（UnixStream::pair 直接喂字节，不用起真 server）。
fn pump_conn<F>(conn: &mut IpcConn, handler: &mut F) -> ConnOutcome
where
    F: FnMut(&IpcFrame) -> IpcReply,
{
    // 0. 【P-fg-exec】parked 连接：只探测存活性。请求方（CLI）在 read_to_end 上等待，
    //    不会再发字节；意外到达的字节丢弃（协议上不存在后续帧）。
    //    Ok(0) = EOF = 请求方死亡 ⇒ 调用方撤销 episode（I2：请求存活 == 连接存活 == episode 存活）。
    if conn.parked {
        let mut scratch = [0u8; 512];
        let mut budget = 0usize;
        loop {
            match conn.stream.read(&mut scratch) {
                Ok(0) => return ConnOutcome::ParkedDied,
                Ok(n) => {
                    budget += n; // 意外字节：丢弃，继续探测（同样受每 tick 读预算约束）
                    if budget >= IPC_READ_BUDGET {
                        return ConnOutcome::Keep;
                    }
                }
                Err(ref e) if e.kind() == std::io::ErrorKind::WouldBlock => return ConnOutcome::Keep,
                Err(ref e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                Err(_) => return ConnOutcome::ParkedDied,
            }
        }
    }

    // 1. 非阻塞读干（带预算）：字节只进 acc，绝不丢
    let mut died = false;
    let mut budget = 0usize;
    let mut tmp = [0u8; 8192];
    loop {
        if budget >= IPC_READ_BUDGET {
            break;
        }
        match conn.stream.read(&mut tmp) {
            Ok(0) => {
                died = true;
                break;
            } // EOF：仍处理 acc 里的完整帧再断
            Ok(n) => {
                conn.acc.extend_from_slice(&tmp[..n]);
                budget += n;
            }
            Err(ref e) if e.kind() == std::io::ErrorKind::WouldBlock => break,
            Err(ref e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(_) => {
                died = true;
                break;
            }
        }
    }

    // 2. 增量切帧：流帧按 target 合并（latest-wins），非流帧按序立即应用（命令不可吞）
    let mut consumed = 0usize;
    let mut close = false;
    let mut parked = false;
    let mut bad = false;
    let mut latest: std::collections::HashMap<String, IpcFrame> = std::collections::HashMap::new();
    loop {
        match slice_frame(&conn.acc, consumed) {
            Ok(Some((frame, next))) => {
                consumed = next;
                if frame.meta.stream.as_deref() == Some("1") {
                    latest.insert(frame.target.clone(), frame);
                } else {
                    match handler(&frame) {
                        IpcReply::Ack => {
                            // 一次性契约不变：回 OK 后断开（stree update / @ping 逐位照旧）
                            let _ = conn.stream.write_all(b"OK");
                            close = true;
                        }
                        IpcReply::Reject(msg) => {
                            // 【P-fg-exec】引擎侧拒绝：带原因回 ERROR 后断开（CLI 退出码 4）
                            let _ = conn.stream.write_all(format!("ERROR: {msg}").as_bytes());
                            close = true;
                        }
                        IpcReply::Park => {
                            // 【P-fg-exec】回执延后：停止切帧（后续帧不得越过 Park 被应用），
                            // 连接保留；本 tick 已读到的多余字节留在 acc 也不再解释。
                            conn.parked = true;
                            parked = true;
                            break;
                        }
                    }
                }
            }
            Ok(None) => break, // 半包：留 acc 等下 tick
            Err(()) => {
                bad = true;
                break;
            } // 坏头：长度不可信，无法自愈
        }
    }
    conn.acc.drain(..consumed);
    // 【调优】只量未消费的半包尾巴：完整帧已合并释放，爆发型合法 producer 不再被误杀
    if conn.acc.len() > IPC_ACC_MAX {
        log_warn!("IPC 累积超限（畸形半包），断开该连接");
        return ConnOutcome::Drop;
    }
    for (_, frame) in latest {
        let _ = handler(&frame); // 流式帧：返回值按既有契约丢弃（@exec 对 stream=1 只 Reject 不 Park）
    }

    if bad {
        let _ = conn.stream.write_all(b"ERROR: Invalid header");
        return ConnOutcome::Drop;
    }
    if parked {
        return ConnOutcome::Keep;
    }
    if died || close {
        ConnOutcome::Drop
    } else {
        ConnOutcome::Keep
    }
}

pub fn run_ctrl_command(
    target: &str,
    key: Option<&str>,
    sink: Option<&str>,
    after_select: Option<&str>,
    after_title: Option<&str>,
    follow: bool,
    pixels: Option<&str>,
    nul: bool,
    cwd: Option<&str>,
) -> Result<(), Box<dyn std::error::Error>> {
    if target.is_empty() {
        eprintln!("[stree-ctl] Usage: stree update <target_window> [--sink <client_key>] [--after-select <id>] [--after-title <title>]");
        std::process::exit(1);
    }

    // 解析 sock：--key 走注册表；否则维持 $STREE_SOCK 原行为
    let socket_path = match key {
        Some(k) => match crate::registry::lookup_alive(k) {
            Ok(Some(e)) => e.sock,
            Ok(None) => {
                eprintln!(
                    "[stree-ctl] Error: no alive daemon with key '{}'. Run 'stree ls'.",
                    k
                );
                std::process::exit(2);
            }
            Err(e) => {
                eprintln!("[stree-ctl] Error: registry read failed: {}", e);
                std::process::exit(2);
            }
        },
        None => match std::env::var("STREE_SOCK") {
            Ok(path) => path,
            Err(_) => {
                eprintln!("[stree-ctl] Error: $STREE_SOCK not set. Are you running inside stree? (or pass --key)");
                std::process::exit(2);
            }
        },
    };

    let mut stream = match UnixStream::connect(&socket_path) {
        Ok(s) => s,
        Err(e) => {
            eprintln!(
                "[stree-ctl] Error: Connection refused. Is stree running? ({})",
                e
            );
            std::process::exit(3);
        }
    };

    // 【Pixels/follow】流式分支：连一次 → 循环读 stdin → 封帧带 stream=1 → EOF 关闭。
    // --pixels WxH 隐含 follow：每帧恰好 W*H*4 字节，长度隐含，不需要任何分隔符。
    // --nul 隐含 follow：多行文本帧以 \0 分隔（默认行分隔只适合单行帧）。
    if follow || pixels.is_some() || nul {
        let dims = match pixels {
            Some(s) => {
                let (a, b) = s
                    .split_once('x')
                    .ok_or("--pixels 格式应为 WxH，例如 40x40")?;
                let w: u16 = a.trim().parse().map_err(|_| "--pixels 宽非法")?;
                let h: u16 = b.trim().parse().map_err(|_| "--pixels 高非法")?;
                if w == 0 || h == 0 {
                    return Err("--pixels 宽高必须 > 0".into());
                }
                Some((w, h))
            }
            None => None,
        };
        // meta 由引擎自造的整数拼接，值不含 '|'，追加安全（基础串远小于 META_MAX_SIZE）
        let mut meta = encode_meta(sink, None, None, Some("1"))
            .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidInput, e))?;
        if let Some((w, h)) = dims {
            meta.push_str(&format!("|pixels={w}x{h}"));
        }

        let mut stdin = std::io::stdin().lock();
        if let Some((w, h)) = dims {
            let n = w as usize * h as usize * 4;
            if n > MAX_DATA_SIZE / 2 {
                return Err(format!(
                    "--pixels {w}x{h} 过大（base64 后超 {MAX_DATA_SIZE} 字节上限）"
                )
                .into());
            }
            let mut buf = vec![0u8; n];
            loop {
                if stdin.read_exact(&mut buf).is_err() {
                    break;
                } // EOF/半帧 → 干净退出
                let data = b64_encode(&buf);
                if stream
                    .write_all(&encode_frame(target, &data, &meta))
                    .is_err()
                {
                    break;
                }
            }
        } else if nul {
            // 【Phase2 --nul】多行文本帧：以 \0 为帧边界（对齐 find -print0 / xargs -0 惯例）。
            // 一帧 = 一段可含换行的完整内容，引擎按整段替换视图。
            let mut buf: Vec<u8> = Vec::new();
            loop {
                buf.clear();
                match stdin.read_until(b'\0', &mut buf) {
                    Ok(0) => break,
                    Ok(_) => {}
                    Err(_) => break,
                }
                if buf.last() == Some(&b'\0') {
                    buf.pop();
                }
                if buf.is_empty() {
                    continue;
                } // 连续分隔符 = 空帧，跳过
                let data = String::from_utf8_lossy(&buf);
                if stream
                    .write_all(&encode_frame(target, &data, &meta))
                    .is_err()
                {
                    break;
                }
            }
        } else {
            // 文本流默认行分隔：一行一帧（适合单行状态/计数/进度）
            let mut line = String::new();
            loop {
                line.clear();
                match stdin.read_line(&mut line) {
                    Ok(0) => break,
                    Ok(_) => {}
                    Err(_) => break,
                }
                let data = line.trim_end_matches('\n');
                if stream
                    .write_all(&encode_frame(target, data, &meta))
                    .is_err()
                {
                    break;
                }
            }
        }
        let _ = stream.shutdown(std::net::Shutdown::Write);
        return Ok(());
    }

    // 【小修】交互终端直接跑 update 时不再挂死等 EOF：无管道输入就发空数据
    let mut data = String::new();
    if !std::io::stdin().is_terminal() {
        std::io::stdin()
            .take(MAX_DATA_SIZE as u64)
            .read_to_string(&mut data)?;
    }

    // meta 编码：任一参数非法 → 报错退出（不发出残帧）
    let meta = match encode_meta(sink, after_select, after_title, None)
        .and_then(|m| append_cwd_meta(&m, cwd))
    {
        Ok(m) => m,
        Err(e) => {
            eprintln!("[stree-ctl] Error: {e}");
            std::process::exit(1);
        }
    };

    stream.write_all(&encode_frame(target, &data, &meta))?;

    // 服务端写完应答即关连接，读到 EOF（OK=2 字节，ERROR 更长，不再截断诊断）
    let mut response = Vec::new();
    stream.read_to_end(&mut response)?;
    if response.as_slice() != b"OK" {
        eprintln!(
            "[stree-ctl] Error from engine: {}",
            String::from_utf8_lossy(&response)
        );
        std::process::exit(4);
    }

    Ok(())
}

/// 通用客户端：连 sock、发一帧、读回应答（服务端回 "OK" 或 "ERROR: ..."）。
/// sink 参数编码为 meta 的 sink= 键。与 run_ctrl_command 同一种帧，同一套读写。
pub fn send_frame(
    socket_path: &str,
    target: &str,
    data: &str,
    sink: Option<&str>,
    timeout: Duration,
) -> std::io::Result<String> {
    let mut stream = UnixStream::connect(socket_path)?;
    stream.set_read_timeout(Some(timeout))?;
    stream.set_write_timeout(Some(timeout))?;

    let meta = encode_meta(sink, None, None, None)
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidInput, e))?;
    stream.write_all(&encode_frame(target, data, &meta))?;

    // 服务端写完应答即关连接，读到 EOF 为止
    let mut response = Vec::new();
    stream.read_to_end(&mut response)?;
    Ok(String::from_utf8_lossy(&response).to_string())
}

// ================= 测试：round-trip / meta 解析 / 帧拒绝 =================

#[cfg(test)]
mod tests {
    use super::*;

    /// 纯字节切帧（不再需要 socket）：完整帧 → Some，且恰好消费整帧
    fn feed(bytes: &[u8]) -> IpcFrame {
        match slice_frame(bytes, 0) {
            Ok(Some((f, n))) => {
                assert_eq!(n, bytes.len(), "应恰好消费整帧");
                f
            }
            _ => panic!("slice_frame 应切出完整帧"),
        }
    }

    #[test]
    fn roundtrip_no_meta() {
        let bytes = encode_frame("Tree", "hello", "");
        let f = feed(&bytes);
        assert_eq!(f.target, "Tree");
        assert_eq!(f.data, "hello");
        assert_eq!(f.meta.sink, None);
        assert_eq!(f.meta.select, None);
        assert_eq!(f.meta.title, None);
        assert_eq!(f.meta.stream, None);
    }

    #[test]
    fn roundtrip_with_all_meta_fields() {
        let meta = encode_meta(Some("ck_1"), Some("/a/b/c"), Some("~/proj"), Some("1")).unwrap();
        let f = feed(&encode_frame("fmTree", "scan-output", &meta));
        assert_eq!(f.meta.sink.as_deref(), Some("ck_1"));
        assert_eq!(f.meta.select.as_deref(), Some("/a/b/c"));
        assert_eq!(f.meta.title.as_deref(), Some("~/proj"));
        assert_eq!(f.meta.stream.as_deref(), Some("1"));
        assert_eq!(f.meta.sink_or_empty(), "ck_1");
    }

    #[test]
    fn roundtrip_values_with_equals_and_pipe_in_data() {
        let meta = encode_meta(None, Some("id=with=equals"), Some("a=b=c"), None).unwrap();
        let f = feed(&encode_frame("T", "x|y|z", &meta));
        assert_eq!(f.data, "x|y|z");
        assert_eq!(f.meta.select.as_deref(), Some("id=with=equals"));
        assert_eq!(f.meta.title.as_deref(), Some("a=b=c"));
    }

    #[test]
    fn meta_parse_rules() {
        assert_eq!(parse_meta(""), FrameMeta::default());
        let m = parse_meta("unknown=1|garbage|select=id9");
        assert_eq!(m.select.as_deref(), Some("id9"));
        assert_eq!(m.sink, None);
        let m = parse_meta("select=first|select=second");
        assert_eq!(m.select.as_deref(), Some("second"));
        let m = parse_meta("title=");
        assert_eq!(m.title.as_deref(), Some(""));
    }

    #[test]
    fn encode_meta_rejects_pipe_and_empty_select() {
        assert!(encode_meta(None, Some(""), None, None).is_err());
        assert!(encode_meta(None, Some("a|b"), None, None).is_err());
        assert!(encode_meta(Some("c|k"), None, None, None).is_err());
        assert!(encode_meta(None, None, Some("t|t"), None).is_err());
        assert!(encode_meta(None, None, None, Some("1|2")).is_err());
        assert!(encode_meta(None, None, Some(""), None).is_ok());
        assert!(encode_meta(None, None, None, None).unwrap().is_empty());
        assert!(encode_meta(None, Some("a=b"), Some("x=y"), None).is_ok());
    }

    #[test]
    fn oversized_fields_rejected() {
        assert!(slice_frame(&encode_frame(&"x".repeat(129), "", ""), 0).is_err());
        assert!(slice_frame(&encode_frame("T", "", &"k=v|".repeat(300)), 0).is_err());
    }

    /// 【B-fix 回归①】半包：任意切点都判 None 且不消费字节，补齐后切出原帧。
    /// 旧实现在这些切点上会丢字节 → 永久失步。
    #[test]
    fn half_packet_waits_without_consuming() {
        let bytes = encode_frame("Wave", &"~".repeat(5000), "stream=1");
        for cut in [1usize, 8, 15, 16, 17, 100, 4096, bytes.len() - 1] {
            assert!(
                matches!(slice_frame(&bytes[..cut], 0), Ok(None)),
                "cut={cut} 应判半包"
            );
        }
        let f = feed(&bytes);
        assert_eq!(f.target, "Wave");
        assert_eq!(f.data.len(), 5000);
        assert_eq!(f.meta.stream.as_deref(), Some("1"));
    }

    /// 【B-fix 回归②】粘包：一次读入多帧，按偏移逐帧切净（旧实现每 tick 只读一帧）
    #[test]
    fn glued_frames_sliced_by_offset() {
        let mut buf = encode_frame("A", "1", "");
        buf.extend_from_slice(&encode_frame("B", "22", "stream=1"));
        buf.extend_from_slice(&encode_frame("C", "333", ""));
        let mut at = 0usize;
        let mut got: Vec<(String, String)> = Vec::new();
        while let Ok(Some((f, next))) = slice_frame(&buf, at) {
            got.push((f.target, f.data));
            at = next;
        }
        assert_eq!(at, buf.len());
        assert_eq!(
            got,
            vec![
                ("A".to_string(), "1".to_string()),
                ("B".to_string(), "22".to_string()),
                ("C".to_string(), "333".to_string()),
            ]
        );
    }

    /// 【B-fix 回归③】连接级：流帧 latest-wins 合并；一次性帧回 OK 并断开。
    #[test]
    fn pump_conn_coalesces_stream_and_replies_oneshot() {
        let (mut w, r) = UnixStream::pair().unwrap();
        r.set_nonblocking(true).unwrap();
        let mut conn = IpcConn {
            stream: r,
            acc: Vec::new(),
            parked: false,
        };

        // 同 target 三帧 + 另一 target 一帧 → 只应用 2 帧（各 target 最后一帧）
        for d in ["f1", "f2", "f3"] {
            w.write_all(&encode_frame("Wave", d, "stream=1")).unwrap();
        }
        w.write_all(&encode_frame("Other", "o1", "stream=1"))
            .unwrap();
        let mut seen: Vec<String> = Vec::new();
        {
            let mut h = |f: &IpcFrame| {
                seen.push(format!("{}={}", f.target, f.data));
                IpcReply::Ack
            };
            assert_eq!(pump_conn(&mut conn, &mut h), ConnOutcome::Keep, "流连接应保持");
        }
        seen.sort();
        assert_eq!(seen, vec!["Other=o1".to_string(), "Wave=f3".to_string()]);
        assert!(conn.acc.is_empty(), "完整帧应被消费干净");

        // 一次性帧 → 回 OK + 移除连接（stree update / @ping 契约）
        w.write_all(&encode_frame("T", "d", "")).unwrap();
        let mut seen2: Vec<String> = Vec::new();
        {
            let mut h2 = |f: &IpcFrame| {
                seen2.push(f.data.clone());
                IpcReply::Ack
            };
            assert_eq!(pump_conn(&mut conn, &mut h2), ConnOutcome::Drop, "一次性连接应移除");
        }
        assert_eq!(seen2, vec!["d".to_string()]);
        let mut resp = [0u8; 2];
        w.read_exact(&mut resp).unwrap();
        assert_eq!(&resp, b"OK");
    }

    fn conn_pair() -> (UnixStream, IpcConn) {
        let (w, r) = UnixStream::pair().unwrap();
        r.set_nonblocking(true).unwrap();
        (
            w,
            IpcConn {
                stream: r,
                acc: Vec::new(),
                parked: false,
            },
        )
    }

    /// 【P-fg-exec】Park：连接保留、停止切帧、不写任何回执；finish_parked 写 OK 并移除。
    #[test]
    fn park_keeps_conn_silently_and_finish_writes_ok() {
        let (mut w, mut conn) = conn_pair();
        // 同一 acc 里塞两帧：第二帧不得越过 Park 被应用
        w.write_all(&encode_frame("@exec", "nvim\0", ""))
            .unwrap();
        w.write_all(&encode_frame("T", "later", "")).unwrap();
        let mut calls = 0;
        {
            let mut h = |_f: &IpcFrame| {
                calls += 1;
                IpcReply::Park
            };
            assert_eq!(pump_conn(&mut conn, &mut h), ConnOutcome::Keep);
        }
        assert_eq!(calls, 1, "Park 后必须停止切帧");
        assert!(conn.parked, "连接应标记 parked");
        w.set_read_timeout(Some(Duration::from_millis(50))).unwrap();
        let mut probe = [0u8; 4];
        assert!(w.read(&mut probe).is_err(), "Park 时不得写任何回执");
        w.set_read_timeout(None).unwrap();

        // parked 期间的空转 tick：无数据 → Keep，不调 handler
        {
            let mut h = |_f: &IpcFrame| IpcReply::Ack;
            assert_eq!(pump_conn(&mut conn, &mut h), ConnOutcome::Keep);
        }

        let mut conns = vec![conn];
        assert!(finish_parked_conns(&mut conns), "确有 parked 请求方");
        assert!(conns.is_empty(), "写完回执即移除");
        let mut resp = Vec::new();
        w.read_to_end(&mut resp).unwrap();
        assert_eq!(resp, b"OK");
        let mut none: Vec<IpcConn> = Vec::new();
        assert!(!finish_parked_conns(&mut none), "无 parked ⇒ 引擎兜底刷新");
    }

    /// 【P-fg-exec】请求方死亡（连接 EOF）必须被观察到：Park 只能由本地 try_wait 完成，
    /// 不存在配对协议，所以存活判据就是这条连接。
    #[test]
    fn parked_conn_eof_is_reported_as_parked_died() {
        let (mut w, mut conn) = conn_pair();
        w.write_all(&encode_frame("@exec", "nvim\0", "")).unwrap();
        {
            let mut h = |_f: &IpcFrame| IpcReply::Park;
            assert_eq!(pump_conn(&mut conn, &mut h), ConnOutcome::Keep);
        }
        drop(w); // CLI 被杀 ⇒ 内核回 EOF
        {
            let mut h = |_f: &IpcFrame| IpcReply::Ack;
            assert_eq!(pump_conn(&mut conn, &mut h), ConnOutcome::ParkedDied);
        }
    }

    /// 【P-fg-exec】Reject：带原因回 ERROR 并断开（CLI 精确比 OK ⇒ 退出码 4）。
    #[test]
    fn reject_writes_error_and_drops_conn() {
        let (mut w, mut conn) = conn_pair();
        w.write_all(&encode_frame("@exec", "x\0", "")).unwrap();
        {
            let mut h = |_f: &IpcFrame| IpcReply::Reject("slot busy".into());
            assert_eq!(pump_conn(&mut conn, &mut h), ConnOutcome::Drop);
        }
        drop(conn); // 服务端连接对象不 drop，客户端读不到 EOF
        let mut resp = Vec::new();
        w.read_to_end(&mut resp).unwrap();
        assert_eq!(resp, b"ERROR: slot busy");
    }

    /// 【P-fg-exec F2】argv 口径 = execvp 零 quoting：空格/单引号/换行/`$`/`;` 全部无损。
    #[test]
    fn exec_argv_is_verbatim() {
        // printf '%s\0' "$@" 的形状：每个参数后面恰好一个 NUL
        let data = "nvim\0/path/a'b c.txt\0line1\nline2\0$(rm -rf /);\0";
        let argv = parse_exec_argv(data).unwrap();
        assert_eq!(
            argv,
            vec![
                "nvim".to_string(),
                "/path/a'b c.txt".to_string(),
                "line1\nline2".to_string(),
                "$(rm -rf /);".to_string(),
            ]
        );
        // 中间空参数保留；不以 NUL 结尾也接受
        assert_eq!(
            parse_exec_argv("prog\0\0arg").unwrap(),
            vec!["prog".to_string(), String::new(), "arg".to_string()]
        );
        // 只弹掉末尾那一个空串：两个尾随 NUL 留下一个空参数（中间空参不丢的同一规则）
        assert_eq!(
            parse_exec_argv("prog\0\0").unwrap(),
            vec!["prog".to_string(), String::new()]
        );
        // 没有可执行的东西 → None
        assert_eq!(parse_exec_argv(""), None);
        assert_eq!(parse_exec_argv("\0"), None);
        assert_eq!(parse_exec_argv("\0\0"), None);
        assert_eq!(parse_exec_argv("\0ls"), None, "程序名为空串不可执行");
    }

    /// 【P-fg-exec F3】argv 走 data，不受 target 128 字节天花板约束。
    #[test]
    fn exec_argv_can_exceed_target_limit() {
        let long_path = "x".repeat(300);
        let data = format!("cat\0{long_path}\0");
        assert!(data.len() > TARGET_MAX_SIZE);
        let argv = parse_exec_argv(&data).unwrap();
        assert_eq!(argv[1].len(), 300);
        // 经帧线格式往返后仍完整
        let f = feed(&encode_frame("@exec", &data, ""));
        assert_eq!(parse_exec_argv(&f.data).unwrap()[1].len(), 300);
    }

    /// 【P-fg-exec F11】--cwd 进 meta：追加、拒 '|'、拒空、经 parse_meta 往返。
    #[test]
    fn cwd_meta_append_reject_pipe_and_roundtrip() {
        assert_eq!(append_cwd_meta("", Some("/tmp/a b")).unwrap(), "cwd=/tmp/a b");
        assert_eq!(
            append_cwd_meta("sink=ck", Some("/x")).unwrap(),
            "sink=ck|cwd=/x"
        );
        assert_eq!(append_cwd_meta("sink=ck", None).unwrap(), "sink=ck");
        assert!(append_cwd_meta("", Some("/a|b")).is_err(), "含 '|' 必须拒绝");
        assert!(append_cwd_meta("", Some("")).is_err(), "空 cwd 必须拒绝");
        let too_long = "/x".repeat(600);
        assert!(append_cwd_meta("", Some(&too_long)).is_err(), "meta 总长越界");
        let meta = parse_meta("sink=ck|cwd=/some/dir");
        assert_eq!(meta.cwd.as_deref(), Some("/some/dir"));
        assert_eq!(meta.sink.as_deref(), Some("ck"));
    }
}
