// src/exec/mod.rs

use std::collections::HashMap;
use std::io::{BufRead, BufReader, Read};
use std::os::unix::process::CommandExt;
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex};

const MAX_LINE_CHARS: usize = 500;
const MAX_TOTAL_BYTES: usize = 1024 * 1024 * 4;

// 杀掉整个进程树的标准 POSIX 函数
pub fn kill_process_group(pid: u32) {
    #[cfg(unix)]
    {
        unsafe {
            libc::kill(-(pid as i32), libc::SIGKILL);
        }
    }
}

pub fn replace_placeholders_in_args(
    template_args: &[String],
    context: &HashMap<String, String>,
) -> Vec<String> {
    let mut keys: Vec<&String> = context.keys().collect();
    keys.sort();

    let mut full_args = Vec::new();
    for arg in template_args {
        let mut res = arg.clone();
        for key in &keys {
            if let Some(val) = context.get(*key) {
                res = res.replace(&format!("{{{}}}", key), val);
            }
        }

        if res.contains(' ')
            && (arg.contains("{ids}") || arg.contains("{paths}") || arg.contains("{drag_paths}"))
        {
            full_args.extend(crate::config::split_args(&res));
        } else {
            full_args.push(res);
        }
    }
    full_args
}

/// shell 模式：整串交给 `sh -c`，不做 argv 切分。
/// 占位符已由调用方在进入本函数前替换完毕。
pub fn execute_command_shell(
    cmd: &str,
    max_lines: usize,
    child_pid: Arc<Mutex<Option<u32>>>,
) -> std::io::Result<(i32, Vec<u8>, bool)> {
    let args = vec!["sh".to_string(), "-c".to_string(), cmd.to_string()];
    execute_command_args(&args, max_lines, child_pid)
}

pub fn execute_command_args(
    cmd_args: &[String],
    max_lines: usize,
    child_pid: Arc<Mutex<Option<u32>>>,
) -> std::io::Result<(i32, Vec<u8>, bool)> {
    if cmd_args.is_empty() {
        return Ok((0, Vec::new(), false));
    }

    let mut command = Command::new(&cmd_args[0]);
    command
        .args(&cmd_args[1..])
        .env("FORCE_COLOR", "1")
        .env("CLICOLOR_FORCE", "1")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .process_group(0); // 放入独立进程组

    let mut child = command.spawn()?;

    // 记录 PID 供主线程取消使用
    *child_pid.lock().unwrap() = Some(child.id());

    let child_stdout = child.stdout.take();
    let child_stderr = child.stderr.take();

    let stderr_thread = std::thread::spawn(move || {
        let mut stderr_buf = String::new();
        if let Some(err) = child_stderr {
            let reader = BufReader::new(err);
            for line in reader.lines().flatten() {
                stderr_buf.push_str(&line);
                stderr_buf.push('\n');
                if stderr_buf.len() > 8192 {
                    break;
                }
            }
        }
        stderr_buf
    });

    let mut stdout_buf: Vec<u8> = Vec::new();
    let mut is_graphic = false;

    if let Some(out) = child_stdout {
        let mut reader = BufReader::new(out);

        let mut peek_buf = [0u8; 15];
        let n = reader.read(&mut peek_buf)?;
        let peek_str = String::from_utf8_lossy(&peek_buf[..n]);

        if peek_str.starts_with("STREE_GRAPHIC\n") {
            stdout_buf = parse_graphic_output(&mut reader, &peek_buf, n)?;
            is_graphic = true;
        } else {
            let cursor = std::io::Cursor::new(peek_buf[..n].to_vec());
            let mut chained = cursor.chain(reader);
            stdout_buf = parse_text_output(&mut chained, max_lines)?;
        }
    }

    let stderr_buf = stderr_thread.join().unwrap_or_default();

    // 清理 PID 记录并 wait 子进程
    child_pid.lock().unwrap().take();
    let status = child.wait()?;
    let code = status.code().unwrap_or(-1);

    if code != 0 && stdout_buf.is_empty() && !stderr_buf.trim().is_empty() {
        return Ok((
            code,
            format!("[ERR] {}\n", stderr_buf.trim()).into_bytes(),
            false,
        ));
    }

    Ok((code, stdout_buf, is_graphic))
}

pub fn execute_reload_hook(hook_cmd: Option<&str>, is_shell: bool) -> std::io::Result<String> {
    let Some(cmd) = hook_cmd else {
        return Ok(String::new());
    };
    let cmd = cmd.trim();
    if cmd.is_empty() {
        return Ok(String::new());
    }

    let output = if is_shell {
        Command::new("sh")
            .args(["-c", cmd])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .output()?
    } else {
        let parts = crate::config::split_args(cmd);
        if parts.is_empty() {
            return Ok(String::new());
        }
        Command::new(&parts[0])
            .args(&parts[1..])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .output()?
    };

    if !output.status.success() {
        // 【P11】报错带上命令与 stderr 尾部：之前只有退出码，排障只能靠猜
        // （实测案例：脚本 dot-source _common.sh 时 `: > mark_pool` 落在被删目录上，
        //   dash 特殊内建重定向失败 → 整脚本 exit 2，stderr 第一行就写着病因）。
        // 状态栏空间有限：错误串整体截到 300 字符。
        let mut msg = format!(
            "reload-hook 退出码非零: {:?} (cmd: {})",
            output.status.code(),
            cmd
        );
        let err_tail: String = String::from_utf8_lossy(&output.stderr)
            .lines()
            .filter(|l| !l.trim().is_empty())
            .rev()
            .take(2)
            .collect::<Vec<_>>()
            .into_iter()
            .rev()
            .collect::<Vec<_>>()
            .join(" | ");
        let err_tail = err_tail.trim();
        if !err_tail.is_empty() {
            msg.push_str(&format!(" — stderr: {}", err_tail));
        }
        if msg.len() > 300 {
            // 状态栏一行放不下；按字符边界截，避免多字节中文被切出 panic
            let mut cut = 297;
            while cut > 0 && !msg.is_char_boundary(cut) {
                cut -= 1;
            }
            msg.truncate(cut);
            msg.push_str("...");
        }
        return Err(std::io::Error::new(std::io::ErrorKind::Other, msg));
    }

    Ok(String::from_utf8_lossy(&output.stdout).to_string())
}

/// 【P12a】extra_env：调用方按按键来源端注入的附加环境变量（如 STREE_CLIENT_KEY）。
/// 空切片 = 与旧版逐位一致（不引入任何新环境变量）。
pub fn execute_command_silent(
    cmd_args: &[String],
    extra_env: &[(&str, String)],
) -> std::io::Result<i32> {
    if cmd_args.is_empty() {
        return Ok(0);
    }

    let mut command = Command::new(&cmd_args[0]);
    command
        .args(&cmd_args[1..])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    for (k, v) in extra_env {
        command.env(k, v);
    }
    let status = command.status()?;

    Ok(status.code().unwrap_or(-1))
}

// ================= 输出解析提取逻辑 =================

fn parse_graphic_output(
    reader: &mut impl std::io::Read,
    peek_buf: &[u8],
    n: usize,
) -> std::io::Result<Vec<u8>> {
    let mut rest_buf = Vec::new();
    reader.read_to_end(&mut rest_buf)?;

    let mut full_bytes = peek_buf[..n].to_vec();
    full_bytes.extend_from_slice(&rest_buf);

    if full_bytes.len() > MAX_TOTAL_BYTES {
        full_bytes.truncate(MAX_TOTAL_BYTES);
    }

    if let Some(pos) = full_bytes.iter().position(|&b| b == b'\n') {
        let graphic_bytes = full_bytes[pos + 1..].to_vec();

        let mut filtered_bytes = Vec::with_capacity(graphic_bytes.len());
        let mut i = 0;
        while i < graphic_bytes.len() {
            // 【核心修复】过滤掉 OSC 序列 (\x1b] ... \x07 或 \x1b\\)，防止干扰终端状态 (如 foot 的光标位置)
            if graphic_bytes[i] == 0x1b
                && i + 1 < graphic_bytes.len()
                && graphic_bytes[i + 1] == b']'
            {
                i += 2;
                while i < graphic_bytes.len() {
                    if graphic_bytes[i] == 0x07 {
                        i += 1;
                        break;
                    }
                    if graphic_bytes[i] == 0x1b
                        && i + 1 < graphic_bytes.len()
                        && graphic_bytes[i + 1] == b'\\'
                    {
                        i += 2;
                        break;
                    }
                    i += 1;
                }
            } else {
                // 保留所有其他内容：SGR (\x1b[), Sixel (\x1bP), Kitty (\x1b_G) 等
                filtered_bytes.push(graphic_bytes[i]);
                i += 1;
            }
        }
        Ok(filtered_bytes)
    } else {
        Ok(full_bytes)
    }
}

fn parse_text_output(
    reader: &mut impl std::io::BufRead,
    max_lines: usize,
) -> std::io::Result<Vec<u8>> {
    let mut text_buf = String::new();
    let mut total_bytes = 0;
    let mut line_count = 0;
    let mut truncated_lines = 0;

    for line in reader.lines() {
        let line = line?;

        if total_bytes + line.len() > MAX_TOTAL_BYTES {
            break;
        }

        line_count += 1;

        if line_count > max_lines {
            truncated_lines += 1;
            break;
        }

        let final_line = if line.len() > MAX_LINE_CHARS * 4 {
            let mut s: String = line.chars().take(MAX_LINE_CHARS - 3).collect();
            s.push_str("...");
            s
        } else {
            let mut iter = line.chars();
            let s: String = iter.by_ref().take(MAX_LINE_CHARS - 3).collect();
            if iter.next().is_some() {
                format!("{}...", s)
            } else {
                line
            }
        };

        total_bytes += final_line.len() + 1;
        text_buf.push_str(&final_line);
        text_buf.push('\n');
    }

    if truncated_lines > 0 {
        text_buf.push_str(&format!(
            "\n... [stree: output truncated due to limits] ...\n"
        ));
    }
    Ok(text_buf.into_bytes())
}
