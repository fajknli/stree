# stree 状态 2（daemon 生命周期收口）变更清单

> 交付日期：2026-12-09（第四版：状态 2.1 退出语义修正 —— q 一律断开投影不杀会话 + `stree kill <key>`；前版：增量补丁、E0308 修复、测试旧账）
> 基线：你贴出的整仓快照（30 文件）→ 修改 13 文件 + 新增 `src/runtime.rs`
> 决策记录：撤销「启动时静态拦截非 `@` 阻塞绑定」（含 warning 方案），改为**执行时门控**；
> 新增**动词拆分**（`__EXIT__` / `__DAEMON_EXIT__`）；统一 `daemon_shutdown()` 退出收口。

---

## 一、还债清单逐项核对（7 项全部落实）

| # | 还债项 | 状态 | 落点 |
|---|--------|------|------|
| 1 | 补 SIGTERM | ✅ | `signal.rs`：SIGINT/SIGTERM → `SHOULD_QUIT`，与 `@exit`、`__DAEMON_EXIT__` 汇聚成统一退出路径，主循环 break 后走 `daemon_shutdown()` |
| 2 | ~~启动时静态拦截~~ → **执行时门控** | ✅（方案已替换） | `runner.rs`：daemon 下非静默绑定跳过终端四连、stdin 断粮、同步阻塞语义保留；前台路径一字未动 |
| 3 | 收紧 panic_hook + registry 注释对齐 | ✅ | `main.rs`：daemon 无 TTY 不做终端恢复四连；`registry.rs`：`attach_sock` 注释改为与实际行为一致（v1 已填入），头注释示例同步更新 |
| 4 | 显式清理 socket_path | ✅ | `main.rs`：`SOCKET_PATH`（`OnceLock`）显式持有，panic hook 与 `daemon_shutdown()` 都用它，不再依赖 `$STREE_SOCK` |
| 5 | 修正布局解析静默吞字 | ✅ | `layout/parser.rs`：三处报错——片段解析失败留痕、尺寸/百分比/auto 解析失败明确报错、窗口名含布局语法字符（嵌套写法错误）明确报错 |
| 6 | 补齐 `@sync` 断号恢复 | ✅ | `attach.rs`：协议双向。客户端跟踪 (epoch, seq)，Full 帧无条件重置对齐，Diff 断号/乱序 → 上行 `UP_TYPE_SYNC(3)` + 丢帧防抖；daemon 收到置 `pending_full`，下一帧（含空转帧）走 Full 通道 |
| 7 | 收紧运行目录权限 | ✅ | 新模块 `runtime.rs`：`${XDG_RUNTIME_DIR:-/tmp/stree-$UID}`，属主校验（非本人 uid 直接拒绝启动），权限一律收紧 0700；ipc/attach/registry 全部迁入 |

另附两笔审查中抓到的小账：

- `registry.rs take_str` 边界加固：闭引号缺失/转义符在末尾时返回 `None`，坏行不再可能让调用方切片越界 panic；
- `attach.rs decode_key`：非法 `kind` 字节直接丢弃，不再兜底成 `Release`。

---

## 二、按文件变更明细（11 文件）

### 新增 `src/runtime.rs`（运行目录地基）
- `runtime_dir()`：解析 XDG/回退路径 → 存在性检查 → 属主校验 → 强制 0700；
- `path_in_runtime(name)`：socket / 注册表 / 日志统一落点；
- `sanitize_key(key)`：daemon key → 安全文件名片段（`../evil` → `___evil`）；
- 自带单测。

### `src/main.rs`
1. `mod runtime;` + `static SOCKET_PATH: OnceLock<String>`；
2. panic_hook：前台才做终端恢复；socket 清理走 `SOCKET_PATH`；daemon 分支照旧清注册表；
3. `spawn_daemon_and_wait`：子进程 stdout/stderr → `<runtime>/stree_daemon_<key>.log`（追加；打开失败保持旧行为），启动与超时报错都会打印日志路径——**同步阻塞命令的输出从此有落盘处可查**；
4. daemon 分支 `engine.is_daemon = true`；键表 `remap_quit_for_daemon()`；
5. `run_daemon_loop` 收尾 → `daemon_shutdown()`（新函数，唯一 shutdown 例程）。

### `src/runner.rs`
- `execute_binding` 顶部：`is_daemon && !is_silent` 分支——跳过挂起/恢复终端四连，子进程 `stdin(null)`、stdout/stderr 继承（即日志流），`status()` 同步等待保留，结束后照旧 `refresh_engine_state + mark_all_dirty + prev_rects.clear()`；跳过 `drain_terminal_events`（无事件源）。**效果：命令照样跑、效果照样发生、主循环不会被终端操作污染。**

### `src/signal.rs`
- `Signals::new(&[SIGUSR1, SIGINT, SIGTERM])`；SIGINT/SIGTERM 均置 `SHOULD_QUIT` 并留日志。

### `src/app/mod.rs`
- `InternalCommand::DaemonExit` 变体 + `from_args` 识别 `__DAEMON_EXIT__`；
- `Engine.is_daemon` 字段（默认 false）；
- `set_status_notice()`：状态栏临时提示（3 秒过期，复用 `@message` 展示通道，`metrics.rs` 现有渲染直接消费）。

### `src/app/event_handler.rs`
- 分派处动词拆分：daemon 收 `__EXIT__` → 提示忽略；前台收 `__DAEMON_EXIT__` → 提示忽略；各回各家后走各自退出路径。

### `src/config/mod.rs`
- `remap_quit_for_daemon()`：全局键位里 `__EXIT__` → `__DAEMON_EXIT__`（默认 q 与用户显式 q=`__EXIT__` 同等对待，语义都是"想用 q 退出"）；
- 新增 4 断言单测 `test_remap_quit_for_daemon`。

### `src/ipc.rs`
- socket 路径 `/tmp/stree_<pid>.sock` → `<runtime>/stree_<pid>.sock`。

### `src/attach.rs`
- AttachServer socket → 运行目录；头注释补协议说明；
- `decode_key` kind 校验；
- daemon 侧 `drain_upstream` 处理 `UP_TYPE_SYNC` → `pending_full = true`；
- `send_frame` 空转帧过滤加 `!pending_full` 条件（@sync 应答/新投影首帧即使空转也放行）；
- 客户端 reader 线程转发 (type, epoch, seq, payload)；主循环实现断号检测与防抖重同步。

### `src/layout/parser.rs`
- `parse_children`：失败片段显式报错（不再无声少块）；
- `parse_window` 尺寸/百分比/auto 五类解析失败全部显式报错（原来 `ok()?` 静默返回 None）；
- 窗口名含 `(` `[` `)` `]` `,` → 明确报错（堵死"吞成窗口名"的静默降级）。

### `src/registry.rs`
- 头注释/字段注释与实际行为对齐（`attach_sock` v1 已填入；示例路径更新）；
- `registry_path()` 默认迁入运行目录（`$STREE_REGISTRY` 覆盖保留）；
- `take_str` 闭引号加固。

---

## 三、协议变更（对外可见的唯一变化）

上行消息新增 `type 3 = Sync`（单字节，无 payload）。旧客户端不发它——行为完全兼容；
旧 daemon 收到会按"未知类型丢一个字节自愈"（现有 `_ => consumed += 1` 路径），也兼容。
即：**新旧版本混跑不会互炸，只是旧版没有自愈能力。**

## 四、运行目录布局变化

```
旧：/tmp/stree_<pid>.sock  /tmp/stree_attach_<pid>.sock  /tmp/stree_registry.jsonl
新：${XDG_RUNTIME_DIR:-/tmp/stree-$UID}/  （0700，属主校验）
      ├── stree_<pid>.sock
      ├── stree_attach_<pid>.sock
      ├── stree_registry.jsonl
      └── stree_daemon_<key>.log
```

## 五、验证情况（沙箱实测）

- **本版已在沙箱内装 Rust stable 工具链实测：`cargo check` 通过；`cargo test` 36/36 全绿**
  （含新增单测 `runtime::test_sanitize_key`、`config::test_remap_quit_for_daemon`）。
- 第一版在你本机抓到的 2 处 E0308（`layout/parser.rs`：`parse::<u16>()` 返回 `Result`，
  误用 `Option` 风格 `None` 臂）→ 已修复为 `Err(_)`，并全量核对了本次新增 match 臂与被匹配类型。
- 沙箱 cargo 使用的临时 Cargo.toml 为按代码引用重建（clap/crossterm 0.27/signal-hook/libc/regex/
  unicode-width/anyhow）；你仓库的版本可能与沙箱略有差异，本机再跑一次 `cargo check && cargo test` 确认即可。
- **第二版增量**：你输出里的 4 条 unused variable 警告（`event_handler.rs` L481/L531/L547）
  已清理（未用标识符加 `_` 前缀，零行为变化），沙箱复测 unused variable 警告为 0；
  `thiserror` 未使用依赖因你的 Cargo.toml 不在快照内，给出命令由你执行（见下方使用说明）。

## 五点四、两份补丁的适用场景（重要）

| 文件 | diff 基准 | 适用场景 |
| --- | --- | --- |
| `patch/stree-daemon-fixes-incremental.patch` | **应用了上一版增量补丁后的树（v3）= 你当前的树** | 你现在这棵树，直接打 |
| `patch/stree-daemon-fixes.patch` | 干净基线快照（30 文件原始状态） | 只适用于 `git checkout` 回原始快照的干净树 |

第一版只发过 full 补丁，而你的树已经打完 v1 —— 这就是 `--forward` 全部报
"previously applied" 却仍然编译失败的原因（你喂的还是本地缓存的旧 v1 文件，
同时 full 补丁本来也不适用于已打补丁的树）。此后每轮增量补丁的基准都与
你当时的树逐字节对齐后重新生成：上一轮基准 = v1 后状态，本轮基准 = v3 状态
（含全部前序修复），每轮都做了 dry-run + 逐字节往返验证。

**本轮（状态 2.1）操作序列**（在 `~/projects/mine/rust/stree` 下）：

```bash
patch -p1 < stree-daemon-fixes-incremental.patch    # 基准 = 你当前树（含此前全部增量）
cargo check && cargo test
```

预期：`cargo check` 0 error、0 新增警告；`cargo test` 36/36（测试名有变：
`test_remap_quit_for_daemon` → `test_quit_verb_binding_contract`，沙箱已实测）。

## 五点五、顺手清掉的测试旧账（原仓库自带，非本批引入）

`cargo test` 首次跑起来后暴露的原仓库陈旧测试（签名漂移后一直没更新，此前从未被编译执行过）：

1. `layout/parser.rs` 测试 3 处：`calc_window_rects` 调用补上 `overrides` / `auto_overrides`
   两个空 `HashMap` 实参（对齐 `layout/mod.rs:104` 现签名；测试语义不变）；
2. `search/mod.rs` 测试 4 处：`match_entities` 调用补第三参 `"all"`（对齐现签名与
   "tags 不参与搜索"的核心契约，断言全部原样通过）；
3. `app/tree.rs::test_select_id_fallback_when_invisible`：**改名为
   `test_select_id_invisible_keeps_logical_selection` 并更新断言** —— 原断言期待
   不可见时回退到可见项（`Some("U-02")`），但生产代码已是 Bug #12 修复后的契约
   （逻辑选中保持在不可见节点本身、idx 不动防视图跳动）。如果你认为旧回退行为才是对的，
   那要改的是 `select_id` 生产代码而不是测试——请拍板。

## 五点六、状态 2.1 退出语义修正（撤销"动词随形态变形"）

**决策来源：你质问"谁让你一个键管两个状态"——质问成立。** `remap_quit_for_daemon()`
是我自作主张把 q 的语义焊到进程形态上（前台=退自己，attach=杀整个会话），还把最低频的
动作（杀会话）绑在最高频的键上。已撤销：

1. **`remap_quit_for_daemon()` 删除**（`config/mod.rs` + `main.rs` 调用点）：q 在任何形态
   都是 `__EXIT__` = "关闭我的界面"；
2. **daemon 收到 `__EXIT__` → 断开当前投影**（`event_handler` 置 `client_detach_requested`，
   主循环消费 → `AttachServer::kick_client()`）：客户端退出 TUI、daemon 存活、状态保留，
   重新 attach 走 Full 帧重新对齐 —— 与客户端本地 Ctrl-Q 同义；
3. **`__DAEMON_EXIT__` 降级为纯显式动词**：不自动绑定，只在 `--on "x=__DAEMON_EXIT__"` 时存在；
4. **新增 `stree kill <key>`**（`main.rs` + clap `Kill` 子命令）：registry 查活实例 →
   SIGTERM → daemon_shutdown 统一收口，轮询 ping 确认退出（5s 超时报错）；
5. 测试：`test_remap_quit_for_daemon` → **`test_quit_verb_binding_contract`**（4 断言钉死
   "q 一律 __EXIT__ / 显式 __DAEMON_EXIT__ 原样保留 / 普通绑定不受影响"）。

**退出体系终版**：Ctrl-Q = 本地 detach（原有，不发给 daemon）；q = detach（经 daemon 解释，
效果同上）；`stree kill <key>` / SIGTERM / 显式 `__DAEMON_EXIT__` = 终结会话。

⚠️ 交付过程自曝：本轮增量补丁第一版因快照命令写错（`cp -r stree/src /tmp/v3base` 少了一层
目录，导致基准里没有 `src/` 层级）生成过假基准——把全部 31 个文件当成新建文件，往返验证
为假阳性；已从真实前置状态重建基准（健全性核对：与改后树恰差本轮 5 文件、v3 标记齐全、
v4 特征零残留）并严格复验（dry-run + 逐字节比对）。

## 六、明确没做的事（记账，不动代码）

- **2a 渲染解耦**（`PREV/CURR_BUFFER`、`CURSOR_POS` 的 per-sink 化、`mem::take` 契约）→ 按既定纪律留给 `WAITING.md`/`CODE_MAP.md` 记账，多投影阶段再动刀；
- 中继（Phase 4）、多权威聚合（Phase 5）；
- 把绑定命令挪到 worker 线程让权威端永不停拍（Phase 2 的账）；
- "命令在 attach 端终端接手执行"（Phase 3+ 的协议往返，需回答命令跑在数据侧还是屏幕侧）。

## 七、手工验收清单

1. `cargo test` 通过（含 `test_quit_verb_binding_contract` 等新测试）；
2. `stree --daemon dev --tree "T:cmd" ...` 启动 → `stree ls` 显示 Alive → attach；
3. attach 里按 `q`（状态 2.1）：**只断开投影，daemon 存活**——`stree ls` 仍 Alive；
   再 attach 一次，状态与断开前一致；
4. `stree kill <key>`（状态 2.1）：daemon 退出、`stree ls` 无残留、无孤儿 socket、
   命令行打印"已退出并完成清理"；`kill <pid>`（SIGTERM）效果相同；
5. 带一个非 `@` 绑定（如 `--on "enter=echo hi"`）跑 daemon，attach 触发：命令生效（`echo` 输出落在 daemon 日志）、界面刷新、无终端控制序列污染；
6. 故意写错布局（如 `--layout "horizontal(area(30%):Tree, area(70%)"`）：stderr 出现 `[stree-layout] 错误：…`，而不是无声少一块；
7. `XDG_RUNTIME_DIR` 指向别人的目录时启动：直接报属主校验失败退出。
