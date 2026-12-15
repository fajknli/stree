# BUG: attach 端显示图片（sixel）时 daemon closed the connection

**日期**：2026-12-15
**版本**：P12a/P12b/focus-fix 后（commit 5a94451 + 工作区 P12 改动）
**严重度**：高 —— attach 模式下任何产生大帧（sixel 图片）的操作都会断开连接

## 症状

- attach 模式下，`l` 按在含 `.jpg` 的目录（如 `~/Videos/`，第一项 `cat.jpg`）→
  Preview 自动跑 `fm-preview.sh` 出 sixel → `stree attach f` 被 daemon 关闭，
  报 `[stree-attach] daemon closed the connection`
- `e` 键开 nvim 时"闪一下"（退出后全量帧重铺含图片 → 同样触发）
- `stree ls` 仍显示 daemon `Alive`（IPC socket ping 正常，daemon 进程没死）
- 普通文本操作不崩（帧小，不触发 WouldBlock）
- mp3 等走 `mpv &` 后台的路径不崩（不产生大帧）

## 根因

`src/attach.rs`：

1. `accept_pending` 第 289 行 `stream.set_nonblocking(true)` —— 客户端 socket 设为非阻塞
   （`drain_upstream` 的 `read` 依赖 nonblocking + `WouldBlock` 判断"读完就停"）。
2. `send_frame` 第 517 行 `sess.stream.write_all(&frame)` —— 在 nonblocking socket 上写
   大帧（sixel 几 MB > 内核 socket buffer）→ `write_all` 返回 `WouldBlock` Err。
3. `if sess.stream.write_all(&frame).is_err() { return; }` —— 把 `WouldBlock` 误判为
   "该端已死" → 不回插 `clients` → 移除该 sid → 客户端 socket 收到 EOF →
   主循环 `reason = "daemon closed the connection"`。

即：**`WouldBlock` 被当成"对端已死"，实际只是"内核缓冲区满"**。

## 修复

`send_frame`（和 `send_run_frame`）的 `write_all` 前后临时切换 socket 模式：

```rust
let _ = sess.stream.set_nonblocking(false);   // 阻塞写
let write_ok = sess.stream.write_all(&frame).is_ok();
let _ = sess.stream.set_nonblocking(true);    // 恢复非阻塞（drain_upstream 需要）
if !write_ok { return; }                       // 真失败（EPIPE/ECONNRESET）才移除

---



已为你记录本次调试的关键结论与修复方案。这将作为 `stree` 项目关于 **RUN 帧交互执行** 的核心技术文档。

### 📝 调试记录：RUN 帧环境变量传递与参数转义

#### 1. 问题根因 (Root Cause)
*   **环境缺失**：`fm-edit.sh` 等 Suite 脚本依赖 `STATE_DIR`、`STREE_COMMON_LIB` 等环境变量。这些变量由 `stree-fm` 入口定义并传给 Daemon，但 **Attach 客户端**（`stree attach`）独立启动，未继承这些环境，导致脚本在客户端执行时因 `FATAL: STATE_DIR not set` 瞬间退出，表现为 TUI “闪一下”。
*   **参数边界丢失**：原代码使用 `full_cmd_args.join(" ")` 拼接命令。当文件路径含空格（如 `/home/user/my file.txt`）时，客户端 `sh -c` 会重新按空格切词，导致脚本接收到错误的参数路径而报错退出。

#### 2. 修复方案 (Fix Implementation)
在 `src/runner.rs` 的 RUN 帧发送逻辑中实施两项深度修复：
*   **环境变量注入**：Daemon 侧读取自身环境变量，以 `VAR='value'` 形式拼接到命令前缀。
*   **Shell 安全转义**：引入 `shell_quote` 函数，对所有参数和环境变量值进行单引号包裹及内部单引号转义（`'\\''`），确保 `sh -c` 能正确还原参数边界。

#### 3. 核心代码片段 (`src/runner.rs`)
```rust
if !is_silent && engine.attach_run_tx.is_some() {
    if let Some(tx) = &engine.attach_run_tx {
        fn shell_quote(s: &str) -> String {
            format!("'{}'", s.replace('\'', "'\\''"))
        }

        // 注入关键环境变量
        let env_vars = ["STATE_DIR", "STREE_COMMON_LIB", "VIEW_BIN"];
        let mut env_prefix = String::new();
        for var in &env_vars {
            if let Ok(val) = std::env::var(var) {
                env_prefix.push_str(&format!("{}={} ", var, shell_quote(&val)));
            }
        }

        // 安全拼接命令参数
        let cmd_body = full_cmd_args.iter()
            .map(|a| shell_quote(a))
            .collect::<Vec<_>>()
            .join(" ");

        let final_cmd = if env_prefix.is_empty() {
            cmd_body
        } else {
            format!("{}{}", env_prefix, cmd_body)
        };

        let _ = tx.send((engine.active_key_source, final_cmd));
        return;
    }
}
```

#### 4. 验证要点
*   **基础功能**：按 `e` 能正常打开 `nvim`，无“闪退”现象。
*   **特殊路径**：测试包含空格、单引号的文件路径（如 `my 'file'.txt`），确保脚本能正确识别路径。
*   **日志检查**：确认 `/tmp/stree-e-debug.log` 能正确生成且 `$@` 参数完整。

---
**备注**：此修复解决了 P10/E 阶段遗留的 RUN 帧协议缺陷，确保了交互式命令在分布式架构下的稳定性。




