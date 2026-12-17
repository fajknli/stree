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

use std::os::unix::net::{UnixListener, UnixStream};
use std::time::Duration;
use std::io::{Read, Write, IsTerminal};

const MAX_DATA_SIZE: usize = 512 * 1024; // 512KB 硬上限
const TARGET_MAX_SIZE: usize = 128;
const META_MAX_SIZE: usize = 1024;
const IPC_READ_TIMEOUT: Duration = Duration::from_secs(2);
const IPC_WRITE_TIMEOUT: Duration = Duration::from_secs(2);

/// 同帧原子提交的 meta（由 meta 键值对串解析而来）。
#[derive(Debug, Clone, Default, PartialEq)]
pub struct FrameMeta {
    pub sink: Option<String>,
    pub select: Option<String>,
    pub title: Option<String>,
}

impl FrameMeta {
    /// 分区路由用的 sink 视图：None/空串统一归约为 ""（引擎全局路径判据与旧版一致）
    pub fn sink_or_empty(&self) -> &str {
        self.sink.as_deref().unwrap_or("")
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
                _ => {}
            }
        }
    }
    meta
}

/// meta 键值对串编码（CLI 唯一生产者出口）。值含 '|' 无法编码 → 拒绝；
/// select 空 id → 拒绝。返回 Err 带明确原因，CLI 报错退出，不发出残帧。
pub fn encode_meta(sink: Option<&str>, select: Option<&str>, title: Option<&str>) -> Result<String, String> {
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

/// 帧级拒绝：handle_connection 据此回写 "ERROR: Invalid header" 并放弃本帧。
#[derive(Debug)]
pub enum FrameReadError {
    Rejected(&'static str),
    Io(std::io::Error),
}

impl From<std::io::Error> for FrameReadError {
    fn from(e: std::io::Error) -> Self { FrameReadError::Io(e) }
}

/// 帧读取（引擎侧唯一碰字节的地方）：16 字节定长头 → target → data → meta。
/// 校验失败 = Rejected，调用方回写 ERROR；EOF/IO 错误原样上抛。
fn read_frame(stream: &mut UnixStream) -> Result<IpcFrame, FrameReadError> {
    let mut header = [0u8; 16];
    stream.read_exact(&mut header)?;

    let target_len = u32::from_be_bytes([header[0], header[1], header[2], header[3]]) as usize;
    let data_len = u64::from_be_bytes([
        header[4], header[5], header[6], header[7],
        header[8], header[9], header[10], header[11],
    ]) as usize;
    let meta_len = u32::from_be_bytes([header[12], header[13], header[14], header[15]]) as usize;

    if target_len == 0 || target_len > TARGET_MAX_SIZE || data_len > MAX_DATA_SIZE || meta_len > META_MAX_SIZE {
        return Err(FrameReadError::Rejected("Invalid header"));
    }

    let mut target_buf = vec![0u8; target_len];
    stream.read_exact(&mut target_buf)?;
    let mut data_buf = vec![0u8; data_len];
    stream.read_exact(&mut data_buf)?;
    let mut meta_buf = vec![0u8; meta_len];
    if meta_len > 0 {
        stream.read_exact(&mut meta_buf)?;
    }

    Ok(IpcFrame {
        target: String::from_utf8_lossy(&target_buf).into_owned(),
        data: String::from_utf8_lossy(&data_buf).into_owned(),
        meta: parse_meta(&String::from_utf8_lossy(&meta_buf)),
    })
}

pub struct IpcServer {
    pub socket_path: String,
    listener: UnixListener,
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

        Ok(Self { socket_path, listener })
    }

    pub fn try_accept_and_process<F>(&self, mut handler: F)
    where
        F: FnMut(&IpcFrame),
    {
        loop {
            match self.listener.accept() {
                Ok((mut stream, _)) => {
                    // 【防御性优化】为已接受的连接设置读写超时，防止恶意或卡死的客户端阻塞主渲染循环
                    let _ = stream.set_read_timeout(Some(IPC_READ_TIMEOUT));
                    let _ = stream.set_write_timeout(Some(IPC_WRITE_TIMEOUT));

                    if let Err(e) = handle_connection(&mut stream, &mut handler) {
                        eprintln!("[stree-engine] IPC 处理错误: {}", e);
                    }
                }
                Err(ref e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                    break;
                }
                Err(e) => {
                    eprintln!("[stree-engine] IPC Accept 错误: {}", e);
                    break;
                }
            }
        }
    }
}

fn handle_connection<F>(stream: &mut UnixStream, handler: &mut F) -> std::io::Result<()>
where
    F: FnMut(&IpcFrame),
{
    let frame = match read_frame(stream) {
        Ok(f) => f,
        Err(FrameReadError::Rejected(msg)) => {
            stream.write_all(b"ERROR: ")?;
            stream.write_all(msg.as_bytes())?;
            return Ok(());
        }
        Err(FrameReadError::Io(e)) => return Err(e),
    };

    handler(&frame);

    stream.write_all(b"OK")?;
    Ok(())
}

pub fn run_ctrl_command(
    target: &str,
    key: Option<&str>,
    sink: Option<&str>,
    after_select: Option<&str>,
    after_title: Option<&str>,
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
                eprintln!("[stree-ctl] Error: no alive daemon with key '{}'. Run 'stree ls'.", k);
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
            eprintln!("[stree-ctl] Error: Connection refused. Is stree running? ({})", e);
            std::process::exit(3);
        }
    };

    // 【小修】交互终端直接跑 update 时不再挂死等 EOF：无管道输入就发空数据
    let mut data = String::new();
    if !std::io::stdin().is_terminal() {
        std::io::stdin().take(MAX_DATA_SIZE as u64).read_to_string(&mut data)?;
    }

    // meta 编码：任一参数非法 → 报错退出（不发出残帧）
    let meta = match encode_meta(sink, after_select, after_title) {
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
        eprintln!("[stree-ctl] Error from engine: {}", String::from_utf8_lossy(&response));
        std::process::exit(4);
    }

    Ok(())
}

/// 通用客户端：连 sock、发一帧、读回应答（服务端回 "OK" 或 "ERROR: ..."）。
/// sink 参数编码为 meta 的 sink= 键。与 run_ctrl_command 同一种帧，同一套读写。
pub fn send_frame(socket_path: &str, target: &str, data: &str, sink: Option<&str>, timeout: Duration) -> std::io::Result<String> {
    let mut stream = UnixStream::connect(socket_path)?;
    stream.set_read_timeout(Some(timeout))?;
    stream.set_write_timeout(Some(timeout))?;

    let meta = encode_meta(sink, None, None)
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

    /// 写字节进 pair 的写端，读端用 read_frame 消费（单线程顺序，帧长远小于套接字缓冲）
    fn feed(bytes: &[u8]) -> IpcFrame {
        let (mut w, mut r) = UnixStream::pair().expect("pair");
        w.write_all(bytes).unwrap();
        read_frame(&mut r).expect("read_frame 应成功")
    }

    #[test]
    fn roundtrip_no_meta() {
        // 无 meta：meta_len=0，IpcFrame.meta 全 None
        let bytes = encode_frame("Tree", "hello", "");
        let f = feed(&bytes);
        assert_eq!(f.target, "Tree");
        assert_eq!(f.data, "hello");
        assert_eq!(f.meta.sink, None);
        assert_eq!(f.meta.select, None);
        assert_eq!(f.meta.title, None);
    }

    #[test]
    fn roundtrip_with_all_meta_fields() {
        let meta = encode_meta(Some("ck_1"), Some("/a/b/c"), Some("~/proj")).unwrap();
        let bytes = encode_frame("fmTree", "scan-output", &meta);
        let f = feed(&bytes);
        assert_eq!(f.meta.sink.as_deref(), Some("ck_1"));
        assert_eq!(f.meta.select.as_deref(), Some("/a/b/c"));
        assert_eq!(f.meta.title.as_deref(), Some("~/proj"));
        assert_eq!(f.meta.sink_or_empty(), "ck_1");
    }

    #[test]
    fn roundtrip_values_with_equals_and_pipe_in_data() {
        // 值可含 '='（按第一个 '=' 切分）；data 可含 '|'（定长前缀承载，不参与 meta 解析）；
        // 值含 '|' 由 encode_meta 拒绝（见 encode_meta_rejects_pipe_and_empty_select）
        let meta = encode_meta(None, Some("id=with=equals"), Some("a=b=c")).unwrap();
        let bytes = encode_frame("T", "x|y|z", &meta);
        let f = feed(&bytes);
        assert_eq!(f.data, "x|y|z");
        assert_eq!(f.meta.select.as_deref(), Some("id=with=equals"));
        assert_eq!(f.meta.title.as_deref(), Some("a=b=c"));
    }

    #[test]
    fn meta_parse_rules() {
        let m = parse_meta("");
        assert_eq!(m, FrameMeta::default());

        // 未知键忽略、无 '=' 的段忽略
        let m = parse_meta("unknown=1|garbage|select=id9");
        assert_eq!(m.select.as_deref(), Some("id9"));
        assert_eq!(m.sink, None);

        // 重复键后者生效
        let m = parse_meta("select=first|select=second");
        assert_eq!(m.select.as_deref(), Some("second"));

        // 空值键保留（title 允许空串，与旧 @title 语义一致）
        let m = parse_meta("title=");
        assert_eq!(m.title.as_deref(), Some(""));
    }

    #[test]
    fn encode_meta_rejects_pipe_and_empty_select() {
        assert!(encode_meta(None, Some(""), None).is_err());
        assert!(encode_meta(None, Some("a|b"), None).is_err());
        assert!(encode_meta(Some("c|k"), None, None).is_err());
        assert!(encode_meta(None, None, Some("t|t")).is_err());
        assert!(encode_meta(None, None, Some("")).is_ok()); // 空标题允许
        assert!(encode_meta(None, None, None).unwrap().is_empty());
        // '=' 在值中合法
        assert!(encode_meta(None, Some("a=b"), Some("x=y")).is_ok());
    }

    #[test]
    fn oversized_fields_rejected() {
        // target 129 字节
        let mut bytes = encode_frame(&"x".repeat(129), "", "");
        let (mut w, mut r) = UnixStream::pair().unwrap();
        w.write_all(&bytes).unwrap();
        match read_frame(&mut r) {
            Err(FrameReadError::Rejected(msg)) => assert_eq!(msg, "Invalid header"),
            _ => panic!("应拒绝"),
        }

        // meta 超 1024
        bytes = encode_frame("T", "", &"k=v|".repeat(300));
        let (mut w, mut r) = UnixStream::pair().unwrap();
        w.write_all(&bytes).unwrap();
        assert!(matches!(read_frame(&mut r), Err(FrameReadError::Rejected(_))));
    }

    #[test]
    fn handle_connection_ok_and_error_paths() {
        use std::sync::atomic::{AtomicUsize, Ordering};

        let hits = AtomicUsize::new(0);
        let h2 = &hits;
        let mut handler = |_f: &IpcFrame| {
            h2.fetch_add(1, Ordering::SeqCst);
        };

        // 正常帧 → handler 执行 + 回 OK。应答由 handle_connection 写入服务端 socket（r），
        // 到达客户端 socket（w）的接收队列 —— 应答必须从 w 读（与真实 CLI 侧一致）
        let (mut w, mut r) = UnixStream::pair().unwrap();
        w.write_all(&encode_frame("T", "d", "select=x")).unwrap();
        handle_connection(&mut r, &mut handler).unwrap();
        assert_eq!(hits.load(Ordering::SeqCst), 1);
        let mut resp = [0u8; 2];
        w.read_exact(&mut resp).unwrap();
        assert_eq!(&resp, b"OK");

        // 坏头（target_len=0）→ 回 ERROR，handler 不执行
        let (mut w, mut r) = UnixStream::pair().unwrap();
        let mut bad = Vec::new();
        bad.extend_from_slice(&0u32.to_be_bytes());
        bad.extend_from_slice(&0u64.to_be_bytes());
        bad.extend_from_slice(&0u32.to_be_bytes());
        w.write_all(&bad).unwrap();
        handle_connection(&mut r, &mut handler).unwrap();
        assert_eq!(hits.load(Ordering::SeqCst), 1);
        let mut resp = [0u8; 21]; // "ERROR: Invalid header"
        w.read_exact(&mut resp).unwrap();
        assert_eq!(&resp, b"ERROR: Invalid header");
    }
}
