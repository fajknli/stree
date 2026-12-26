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
//   规则：未知键忽略；重复键后者生效；值可含 '='（按第一个 '=' 切分）；
//   值不得含 '|' —— 唯一生产者是本文件的 encode_meta，出口处拒绝。
//   meta_len = 0 即无 meta。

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
    /// handler 返回 true = 一次性帧（回 OK 后断开）；false = 流式帧（保持连接）。
    /// 两个原病灶在此根治：
    ///   ① 半包失步：不再对 socket 调 read_exact，改 acc + slice_frame；
    ///   ② 无合并：本 tick 把 socket 读干，流帧按 target 只留最后一帧（latest-wins），
    ///      producer 快于渲染也不再堆积延迟。
    pub fn try_accept_and_poll<F>(&mut self, mut handler: F)
    where
        F: FnMut(&IpcFrame) -> bool,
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
                    });
                }
                Err(ref e) if e.kind() == std::io::ErrorKind::WouldBlock => break,
                Err(e) => {
                    log_error!("IPC Accept 错误: {}", e);
                    break;
                }
            }
        }

        // 2. 逐连接 drain + 切帧 + 应用
        self.conns.retain_mut(|conn| pump_conn(conn, &mut handler));
    }
}

/// 【B-fix】单连接一 tick 的处理：非阻塞 drain → 增量切帧 → 应用。
/// 返回 false = 该连接应从池中移除（EOF / 错误 / 坏头 / 一次性完成 / 洪泛）。
/// 抽成自由函数是为了可单测（UnixStream::pair 直接喂字节，不用起真 server）。
fn pump_conn<F>(conn: &mut IpcConn, handler: &mut F) -> bool
where
    F: FnMut(&IpcFrame) -> bool,
{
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
    let mut bad = false;
    let mut latest: std::collections::HashMap<String, IpcFrame> = std::collections::HashMap::new();
    loop {
        match slice_frame(&conn.acc, consumed) {
            Ok(Some((frame, next))) => {
                consumed = next;
                if frame.meta.stream.as_deref() == Some("1") {
                    latest.insert(frame.target.clone(), frame);
                } else if handler(&frame) {
                    // 一次性契约不变：回 OK 后断开（stree update / @ping 逐位照旧）
                    let _ = conn.stream.write_all(b"OK");
                    close = true;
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
        return false;
    }
    for (_, frame) in latest {
        let _ = handler(&frame);
    }

    if bad {
        let _ = conn.stream.write_all(b"ERROR: Invalid header");
        return false;
    }
    !died && !close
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
    let meta = match encode_meta(sink, after_select, after_title, None) {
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
                false
            };
            assert!(pump_conn(&mut conn, &mut h), "流连接应保持");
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
                true
            };
            assert!(!pump_conn(&mut conn, &mut h2), "一次性连接应移除");
        }
        assert_eq!(seen2, vec!["d".to_string()]);
        let mut resp = [0u8; 2];
        w.read_exact(&mut resp).unwrap();
        assert_eq!(&resp, b"OK");
    }
}
