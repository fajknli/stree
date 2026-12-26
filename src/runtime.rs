// src/runtime.rs
//
// 运行时基础目录：所有 socket / 注册表 / 日志的统一存放地。
//
// 规则（还债清单"收紧运行目录权限"）：
// - 目录 = ${XDG_RUNTIME_DIR:-/tmp/stree-$UID}：XDG 标准位优先，无 XDG 时退回
//   按用户隔离的 /tmp 子目录，不再共享 /tmp 顶层；
// - 目录属主必须是当前用户（防共享目录下的 socket 劫持 / 注册表注入）；
// - 权限一律收紧到 0700。

/// 返回（并保证存在）运行时基础目录。失败即 fail-fast：调用方直接退出。
pub fn runtime_dir() -> std::io::Result<std::path::PathBuf> {
    let uid = unsafe { libc::getuid() };

    let dir = match std::env::var("XDG_RUNTIME_DIR") {
        Ok(v) if !v.trim().is_empty() => std::path::PathBuf::from(v.trim()),
        _ => std::path::PathBuf::from(format!("/tmp/stree-{}", uid)),
    };

    match std::fs::metadata(&dir) {
        Ok(md) => {
            use std::os::unix::fs::MetadataExt;
            if md.uid() != uid {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::PermissionDenied,
                    format!(
                        "[stree] 运行目录 {} 属主不是当前用户(uid {})，拒绝使用（安全检查失败）",
                        dir.display(),
                        uid
                    ),
                ));
            }
        }
        Err(_) => {
            std::fs::create_dir_all(&dir)?;
        }
    }

    // 一律收紧到 0700（已存在但权限放宽过的目录也被收紧）
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700))?;

    Ok(dir)
}

/// 运行目录下的固定名文件路径（socket / 注册表 / 日志等）。
pub fn path_in_runtime(name: &str) -> std::io::Result<std::path::PathBuf> {
    Ok(runtime_dir()?.join(name))
}

/// daemon key → 安全文件名片段：只保留字母数字与 -_. ，其余替换为 '_'。
pub fn sanitize_key(key: &str) -> String {
    key.chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' || c == '.' {
                c
            } else {
                '_'
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_sanitize_key() {
        assert_eq!(sanitize_key("dev"), "dev");
        assert_eq!(sanitize_key("my.key_1"), "my.key_1");
        // '.' 保留在白名单内是安全的：清理结果只会嵌入 "stree_daemon_<key>.log" 这个
        // 固定包裹的文件名里，点不可能单独成路径段（'/' 已被替换，穿越无从谈起）
        assert_eq!(sanitize_key("../evil"), ".._evil");
        assert_eq!(sanitize_key("a b/c"), "a_b_c");
    }
}
