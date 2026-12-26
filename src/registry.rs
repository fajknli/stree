// src/registry.rs
//
// 进程注册表：JSON Lines + flock（flock 用 libc，Cargo.toml 需加 libc = "0.2"）。
// 一行一个实例，字段按固定顺序写入（sock 路径在受控运行目录下）：
//   {"key":"dev","pid":12345,"sock":"<runtime>/stree_12345.sock","attach_sock":"<runtime>/stree_attach_12345.sock","started_at":1765000000}
//
// 规则：
// - 条目只在 Engine 初始化完成后写入（防"ping 得通但引擎没就绪"的窗口）；
// - 探活 = 真连 sock 发 @ping（引擎真正可达才算 Alive，光看 pid 不够）；
// - pid 已死的条目在读取时顺手清掉（/proc/<pid> 不存在）；
// - 不引 serde：字段固定顺序，手写最小解析，坏行直接跳过。
// - 默认位置 = 运行目录（runtime::path_in_runtime），$STREE_REGISTRY 可覆盖。

use std::fs::{File, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::os::unix::io::AsRawFd;
use std::path::PathBuf;
use std::time::Duration;

#[derive(Debug, Clone)]
pub struct Entry {
    pub key: String,
    pub pid: u32,
    pub sock: String,
    pub attach_sock: String, // v1 已在注册时填入 attach socket 路径（run_daemon_loop 分支），attach 客户端据此连接
    pub started_at: u64,     // unix 秒
}

fn registry_path() -> std::io::Result<PathBuf> {
    if let Ok(p) = std::env::var("STREE_REGISTRY") {
        return Ok(PathBuf::from(p));
    }
    // 【还债】注册表落受控运行目录（0700），不再裸放共享 /tmp 顶层
    crate::runtime::path_in_runtime("stree_registry.jsonl")
}

// ---------- 行编码 / 解析 ----------

fn esc(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 8);
    for c in s.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => {} // 其余控制字符丢弃：key/sock 路径不该有
            c => out.push(c),
        }
    }
    out
}

fn unesc(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut chars = raw.chars();
    while let Some(c) = chars.next() {
        if c == '\\' {
            match chars.next() {
                Some('n') => out.push('\n'),
                Some('r') => out.push('\r'),
                Some('t') => out.push('\t'),
                Some(other) => out.push(other),
                None => {}
            }
        } else {
            out.push(c);
        }
    }
    out
}

fn to_line(e: &Entry) -> String {
    format!(
        "{{\"key\":\"{}\",\"pid\":{},\"sock\":\"{}\",\"attach_sock\":\"{}\",\"started_at\":{}}}\n",
        esc(&e.key),
        e.pid,
        esc(&e.sock),
        esc(&e.attach_sock),
        e.started_at
    )
}

/// 在 s 中找 `"marker"` 之后的字符串字面量，返回 (内容, 闭引号之后的位置)。
fn take_str(s: &str, marker: &str) -> Option<(String, usize)> {
    let start = s.find(marker)? + marker.len();
    let bytes = s.as_bytes();
    let mut i = start;
    // 【加固】必须看到闭引号才算解析成功；转义符出现在末尾/闭引号缺失时
    // 返回 None，而不是返回越界的 pos 让调用方切片 panic（坏行防御）
    let mut closed = false;
    while i < bytes.len() {
        match bytes[i] {
            b'\\' => i += 2,
            b'"' => {
                closed = true;
                break;
            }
            _ => i += 1,
        }
    }
    if !closed || i > bytes.len() {
        return None;
    }
    Some((unesc(&s[start..i]), i + 1))
}

fn parse_line(line: &str) -> Option<Entry> {
    let line = line.trim();
    if !line.starts_with('{') || !line.ends_with('}') {
        return None;
    }
    let (key, pos) = take_str(line, "\"key\":\"")?;
    let rest = &line[pos..];

    let pid_start = rest.find("\"pid\":")? + "\"pid\":".len();
    let pid_end = rest[pid_start..].find(',')? + pid_start;
    let pid: u32 = rest[pid_start..pid_end].trim().parse().ok()?;
    let rest = &rest[pid_end..];

    let (sock, pos) = take_str(rest, "\"sock\":\"")?;
    let rest = &rest[pos..];

    let (attach_sock, pos) = take_str(rest, "\"attach_sock\":\"")?;
    let rest = &rest[pos..];

    let ts_start = rest.find("\"started_at\":")? + "\"started_at\":".len();
    let started_at: u64 = rest[ts_start..].trim_end_matches('}').trim().parse().ok()?;

    Some(Entry {
        key,
        pid,
        sock,
        attach_sock,
        started_at,
    })
}

// ---------- flock 原语 ----------

fn with_flock<T>(
    exclusive: bool,
    f: impl FnOnce(&mut File) -> std::io::Result<T>,
) -> std::io::Result<T> {
    let mut file = OpenOptions::new()
        .create(true)
        .read(true)
        .write(true)
        .truncate(false)
        .open(registry_path()?)?;
    let op = if exclusive {
        libc::LOCK_EX
    } else {
        libc::LOCK_SH
    };
    // 【fix】EINTR 重试；其他错误上抛 —— 绝不无锁重写注册表
    loop {
        if unsafe { libc::flock(file.as_raw_fd(), op) } == 0 {
            break;
        }
        let e = std::io::Error::last_os_error();
        if e.kind() != std::io::ErrorKind::Interrupted {
            return Err(e);
        }
    }
    let res = f(&mut file);
    unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_UN) };
    res
}

fn pid_alive(pid: u32) -> bool {
    std::path::Path::new(&format!("/proc/{}", pid)).exists()
}

// ---------- 对外接口 ----------

/// 写入一条注册（调用方保证在 Engine::new 完成之后调用）。
pub fn register(e: &Entry) -> std::io::Result<()> {
    with_flock(true, |file| {
        file.seek(SeekFrom::End(0))?;
        file.write_all(to_line(e).as_bytes())?;
        file.flush()
    })
}

/// 移除自己（key + pid 双匹配）。__DAEMON_EXIT__ / @exit / SIGINT / SIGTERM / panic hook 都走这里。
pub fn remove(key: &str, pid: u32) -> std::io::Result<()> {
    with_flock(true, |file| {
        file.seek(SeekFrom::Start(0))?;
        let mut buf = String::new();
        file.read_to_string(&mut buf)?;
        let keep: Vec<&str> = buf
            .lines()
            .filter(|l| match parse_line(l) {
                Some(e) => !(e.key == key && e.pid == pid),
                None => !l.trim().is_empty(), // 坏行也顺手清掉
            })
            .collect();
        file.seek(SeekFrom::Start(0))?;
        file.set_len(0)?;
        for l in &keep {
            file.write_all(l.as_bytes())?;
            file.write_all(b"\n")?;
        }
        file.flush()
    })
}

/// 读取 + 顺手清尸（pid 已死的条目重写掉）。
pub fn prune_and_read() -> std::io::Result<Vec<Entry>> {
    with_flock(true, |file| {
        file.seek(SeekFrom::Start(0))?;
        let mut buf = String::new();
        file.read_to_string(&mut buf)?;
        let raw_count = buf.lines().filter(|l| !l.trim().is_empty()).count();
        let alive: Vec<Entry> = buf
            .lines()
            .filter_map(parse_line)
            .filter(|e| pid_alive(e.pid))
            .collect();
        if alive.len() != raw_count {
            file.seek(SeekFrom::Start(0))?;
            file.set_len(0)?;
            for e in &alive {
                file.write_all(to_line(e).as_bytes())?;
            }
            file.flush()?;
        }
        Ok(alive)
    })
}

/// 探活：真发一帧 @ping，回 "OK" 才算活。
pub fn ping(sock_path: &str, timeout: Duration) -> bool {
    crate::ipc::send_frame(sock_path, "@ping", "", None, timeout)
        .map(|r| r == "OK")
        .unwrap_or(false)
}

/// 按 key 找活实例（第一个 ping 通的）。找不到返回 None。
pub fn lookup_alive(key: &str) -> std::io::Result<Option<Entry>> {
    let entries = prune_and_read()?;
    for e in entries.iter().filter(|e| e.key == key) {
        if ping(&e.sock, Duration::from_millis(500)) {
            return Ok(Some(e.clone()));
        }
    }
    Ok(None)
}

/// 全量列表，供 `stree ls`。第二项 = ping 探活结果。
pub fn list() -> std::io::Result<Vec<(Entry, bool)>> {
    let entries = prune_and_read()?;
    Ok(entries
        .into_iter()
        .map(|e| {
            let alive = ping(&e.sock, Duration::from_millis(500));
            (e, alive)
        })
        .collect())
}
