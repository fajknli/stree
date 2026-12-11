,需要，但不是整个目录——给我**最小相关集**就够，其余先不给，避免淹没有效信息。

## 必须给（决定 Full/Diff 通道能不能验通）

1. **`attach.rs`** —— 核心。我要看：
   - `send_frame` 的空转帧过滤（`!pending_full` 条件）
   - `drain_upstream` 对 `UP_TYPE_SYNC` 的处理
   - 帧头 `version/type/epoch/seq/len` 的编码
   - 客户端 reader 线程 + 主循环断号检测与防抖重同步
   - `kick_client` / `pending_full` 状态

2. **`ui/buffer.rs`** —— `Buffer`、`diff_and_flush`、`prev` 从哪来、`last_fg/last_bg/last_bold` 是否在写线程侧

3. **`ui/mod.rs`** —— `PREV_BUFFER`/`CURR_BUFFER`/`CURSOR_POS` 的 thread_local 定义，`render_all` 签名（`out: &mut W`），确认 diff-emit 在渲染步骤还是写线程

4. **`main.rs`** —— `daemon_main_loop` / `run_daemon_loop`、attach socket accept 怎么加进轮询、`daemon_shutdown()`、`SOCKET_PATH`

5. **`runtime.rs`** —— 运行目录、`path_in_runtime`

6. **`registry.rs`** —— `stree kill` 读注册表、`attach_sock` 字段

## 可选（出问题再要）

- `app/mod.rs` —— `Engine.is_daemon`、`set_status_notice`、`prev_rects`/`dirty_components`
- `runner.rs` —— daemon 门控分支
- `signal.rs` —— SIGTERM 汇聚

## 先别给

`drag_surgery.rs`、`navigation.rs`、`layout/*`、`style/*`、`search/*`、`tree/*`、`protocol/*`、`exec/*` —— 这批与 Full/Diff 通道验收无关，等 2a 或拖拽/布局问题再要。

---

**最省事的方式**：一次给 `attach.rs` + `ui/buffer.rs` + `ui/mod.rs` 三个，我先对账"diff 对谁算、seq 谁分配、空转帧怎么过滤"。这三个看完基本能判断 CHANGELIST4 的 Full/Diff 是"真落在写线程"还是"还挂在渲染步骤"。剩下 `main.rs`/`runtime.rs`/`registry.rs` 第二轮再给。

你把这三个文件贴上来，或告诉我怎么读都行。

----

看完 `attach.rs`、`main.rs`、`registry.rs`、`runner.rs`、`runtime.rs`、`signal.rs`、`ui/buffer.rs`、`ui/mod.rs` 后，对账结论如下。

## 一、你的判断部分成立，但状态比你说的更靠后

**daemon 不只是"起来了、ls 找得到、kill 得掉、q 能 detach"**——代码里已经完整落地了这些：

| 能力 | 证据 | 状态 |
|---|---|---|
| re-exec + setsid | `spawn_daemon_and_wait`（main.rs:477） | ✅ |
| 跳过 stdin | main.rs:181 `if daemon_key.is_some()` | ✅ |
| daemon 专用主循环 | `run_daemon_loop`（main.rs:548） | ✅ |
| 注册表 + flock + ping | registry.rs 全套 | ✅ |
| `@ping` | registry.rs `ping()` 调 `send_frame` | ✅ |
| `stree ls` / `kill` / `attach` | main.rs `cmd_ls`/`cmd_kill`/`run_attach_client` | ✅ |
| 运行目录 0700 + 属主校验 | runtime.rs | ✅ |
| SIGTERM/SIGINT 汇聚 | signal.rs | ✅ |
| `@sync` 断号自愈 | attach.rs `send_sync` + `pending_full` | ✅ |
| q = detach 不杀会话 | main.rs:622 `client_detach_requested` → `kick_client()` | ✅ |
| 非静默绑定 daemon 门控 | runner.rs:26 `is_daemon && !is_silent` | ✅ |
| `daemon_shutdown()` 唯一收口 | main.rs:662 | ✅ |

**所以"执行清单 Step 1（daemon 基础）"实际上已经做完了**，而且做了 Step 2 之前的所有 Phase 1 内容。

## 二、"单 attach" 是**显式的单投影**，不是"没做多投影"

`AttachServer.accept_pending`（attach.rs:174-208）写得非常明确：

```rust
if self.client.is_some() {
    // v1 单投影：拒绝。走正式帧（type=3）
    let payload = b"another projection is already attached (v1 = single); Ctrl-Q it first";
    ...
}
```

也就是说：**第二个 attach 会收到 `FRAME_TYPE_REJECT` 帧，客户端显示原因后干净退出**。这不是"尚未支持多投影"，而是**主动、有消息地拒绝多投影**。所以：

- **是的，是单 attach 状态**——单投影、可 detach/re-attach、第二个连接被礼貌拒绝。
- 这个"单"是 v1 的设计边界，代码里钉死了。

## 三、Full/Diff 通道已经落地，但有一个关键事实要纠正你

你说"daemon 发全量 diff 给 attach"——**代码里已经做了**，但方式与 plan2 的 §5.4 有偏差：

**实际实现（attach.rs）**：
- `send_frame` 在 **daemon 主循环里同步调用**（main.rs:648），不独立写线程。
- diff 的 `prev` = `ui/mod.rs` 的 `PREV_BUFFER` thread_local，即**上次渲染的 buffer**，不是"上次真正发出去的"。
- 因为 daemon 主循环是单线程同步循环、`send_frame` 立即 `write_all + flush`，所以"上次渲染的"和"上次发出去的"在单投影下**恰好相等**——**这是靠"单线程同步写"这个隐形契约成立的，不是靠结构**。
- 空转帧过滤用 `IDLE_PAYLOAD` 字节比较（`\x1b[0m\x1b[?25l`），`!pending_full` 条件已加（attach.rs:291）。

**plan2 §5.4 要的是**：
- 每投影有界队列 + 独立写线程
- diff 对着"上次真正发出去的 buffer"算，diff-emit 在写线程
- 溢出标 `needs-full`

**现状**：v1 单投影下这套"恰好等价"，但**没有队列、没有写线程、没有溢出保护**。慢客户端会阻塞 daemon 主循环（`write_all` 是阻塞的，socket 是非阻塞但 `write_all` 在 WouldBlock 时会……实际上 `set_nonblocking(true)` 后 `write_all` 遇到 WouldBlock 会返回 error，`send_frame` 直接 `drop_client()`——**所以慢投影会被踢，而不是背压**）。

## 四、2a 的真实状态：没做，而且代码里已经能看到为什么必须做

`ui/mod.rs` 的 `PREV_BUFFER` / `CURR_BUFFER` / `CURSOR_POS` 仍是 **thread_local 单例**（L23-27）。daemon 主循环用 `frame_out: Vec<u8>` 接 `render_all` 的输出，**没有任何 per-sink context**。

审查文档 §2 列的那 6 处屏幕状态渗入 CORE **全部仍在**：
- `render_tree_comp` 仍写 `t.v_scroll`（ui/mod.rs:234）
- `update_view_rects` 仍按当前 `columns/rows` 写
- `precalculate_auto_sizes` 仍按 `rows`
- `prev_rects` / `dirty_components` 仍是 `Engine` 全局字段

**单投影下这些都无害**，因为只有一个尺寸。但这也说明：**2a 确实一点没动**。

## 五、回到你的问题："这还是单 attach 状态吗"

**是，而且是"显式单投影 + 已经做到 Phase 2 v1 全部功能"的单 attach 状态。**

准确说，你现在处于：

```
Phase 0 ✅  Phase 1 ✅  Phase 2a ❌  Phase 2 ✅(v1 单投影)  Phase 3 ❌
```

一个反直觉的事实：**Phase 2（attach v1）已经做了，Phase 2a（渲染重构）跳过了**。这正是 `main.rs` 头注释说的"v1 为什么不动渲染结构（2a 手术推迟到 Phase 3 多投影时再做）"——这是一个**有意的顺序调换**，不是遗漏。

这个调换的代价就是上面第三节说的：Full/Diff 靠"单线程同步写"成立，一旦要做多投影或慢投影背压，2a 是硬前置。

## 六、下一步该做什么（修正我之前的说法）

我上一条说"下一步是 2a"，需要修正——**你现在有一条更便宜的路可以先走**：

**选项 A（便宜，推荐先做）：把 v1 单投影的 Full/Diff 通道验收绿**
- 画面一致 diff
- 断号自愈（人为丢帧）
- 重连后 Full 对齐
- 慢投影行为（确认是"踢掉"而不是"花屏"）
- 空转帧过滤正确

这不需要动结构，是验证现有代码。

**选项 B（贵，多投影前必做）：2a**
- `RenderContext` 抽出来，`PREV_BUFFER` 等挪进去
- 剥离 6 处屏幕状态
- 帧 dump 字节级 diff 为空

**如果你现在的目标是"让 daemon 发 Full/Diff 给 attach 稳定可用"——A 就够，而且代码基本齐了。** 如果你要"第二个投影同时在线"——B 是硬前置，且要先把 `accept_pending` 的拒绝逻辑改掉。

要不要我按选项 A 给你写一份验收脚本（tmux + capture-pane + 人为丢帧/慢客户端模拟）？

---

你观察得对，但**结论要反过来**：`q` 和 `Ctrl-Q` 现在是**故意**做两件不同的事，而且都**不**退出 daemon。你看到的现象全是设计如此，不是 bug。

## 先对账你看到的两个字符串

这两个字符串来自 `attach.rs` 两处不同地方：

| 你按的键 | 输出的字符串 | 来源 | 实际发生的事 |
|---|---|---|---|
| `q` | `[stree-attach] detached` | `attach_main_loop` 返回 `Ok("detached")`（attach.rs:416） | `q` 被 `encode_key` 编码上行 → daemon 收到 → `engine.handle_key_event` → `__EXIT__` → `client_detach_requested = true` → 主循环 `attach.kick_client()`（main.rs:622-626） → **daemon 主动断开你** |
| `Ctrl-Q` | `[stree-attach] daemon closed the connection` | 客户端 reader 线程 `read_exact` 失败 → 发 `(0,0,0,None)` → 主循环 `reason = "daemon closed the connection"`（attach.rs:483-486） | `Ctrl-Q` **不**上行（attach.rs:432-434 `break`）→ 客户端本地退出循环 → 客户端关闭 socket → daemon 侧 `drain_upstream` 读到 `Ok(0)` → `drop_client()`（attach.rs:219-221） → daemon 那边把你的连接丢了 |

所以：

- **`q`**：客户端发键 → daemon 解释 → daemon 踢你 → 客户端**被动**收到 EOF → 打印 "daemon closed the connection"。
- **`Ctrl-Q`**：客户端**主动** break → 客户端关 socket → 客户端打印 "detached"。

**你看到的现象是反的**——你贴的第一次 `attach` 后按的应该是 `Ctrl-Q`（得到 "daemon closed the connection"），第二次按 `q`（得到 "detached"）。但按代码逻辑，**`q` 应该得到 "daemon closed the connection"**（因为 daemon 踢你，客户端是被动方），**`Ctrl-Q` 才应该得到 "detached"**。

这里有个**语义错位**值得你注意：

## 真正的设计（CHANGELIST4 §5.6）

CHANGELIST4 写的退出体系是：

```
Ctrl-Q = 本地 detach（原有，不发给 daemon）
q      = detach（经 daemon 解释，效果同上）
stree kill <key> / SIGTERM / 显式 __DAEMON_EXIT__ = 终结会话
```

**`q` 和 `Ctrl-Q` 效果上都是 detach，daemon 都不退。** 但**实现路径不同**，所以客户端打印的字符串不同：

- `Ctrl-Q`：客户端自己 break，打印 `"detached"`（干净本地退出）。
- `q`：daemon 踢你，客户端被动 EOF，打印 `"daemon closed the connection"`（看起来像异常）。

**这就是你现在看到的不一致**——两个都 detach，但一个说 "detached"，一个说 "daemon closed the connection"，后者措辞让人以为 daemon 挂了。

## 你的问题："Ctrl-Q 没退出 daemon，所以两个快捷键做同样的事？"

**对，效果上一样（都是 detach，daemon 存活），但这是设计意图，不是 bug。** CHANGELIST4 §5.6 明确写了：

> q 在任何形态都是 `__EXIT__` = "关闭我的界面"
> daemon 收到 `__EXIT__` → 断开当前投影…daemon 存活、状态保留

**终结会话的入口不是 q，也不是 Ctrl-Q**，而是：

- `stree kill <key>`（SIGTERM）
- 显式绑定 `--on "x=__DAEMON_EXIT__"` 然后按 x
- SIGTERM / SIGINT

所以你现在 `q` 和 `Ctrl-Q` 都杀不掉 daemon 是**正确**的。如果你想让某个键杀 daemon，得显式绑 `__DAEMON_EXIT__`。

## 但有一个真实的小问题

**"daemon closed the connection" 这个措辞在 `q` 路径下是误导的**——daemon 没挂，只是踢了你。attach.rs:484 的 `reason = "daemon closed the connection"` 对"daemon 真挂了"和"daemon 主动踢你"两种情况用了同一句话。

如果你想区分，可以在 daemon 踢你时先发一个"我要踢你了"的帧（比如 `FRAME_TYPE_REJECT` 复用，或新增一个 `FRAME_TYPE_DETACH`），客户端收到后打印 "detached by daemon"，再关 socket。但这是**体验优化，不是 bug**，v1 可以不做。

## 回到你贴的日志

```
stree attach test1
[stree-attach] daemon closed the connection   ← 你按了 q（daemon 踢你）
stree attach test1
[stree-attach] detached                        ← 你按了 Ctrl-Q（本地退）
stree ls                                        ← daemon 仍 Alive，正确
test1 31507 Alive ...
```

**一切都符合设计。** `q` 和 `Ctrl-Q` 都 detach，daemon 都活。区别只是：
- `q` 走 daemon 往返，打印 "daemon closed the connection"（措辞误导）
- `Ctrl-Q` 本地直退，打印 "detached"

**你没有改错任何东西，Ctrl-Q 本来就不该杀 daemon。** 要杀 daemon 用 `stree kill test1`。

---

顺带确认一下：你加的那行 `[frame] ...` eprintln 有没有出现在 `<runtime>/stree_daemon_test1.log` 里？如果日志里有帧序列，贴几条我帮你看 Full/Diff 是否正常。

---

两个办法，选一个。**CHANGELIST4 的设计是"不默认给你一个键杀 daemon"，必须显式绑定。**

## 办法一：显式绑定 `__DAEMON_EXIT__`（纯键盘，attach 里按键杀）

启动 daemon 时加一个绑定，比如用 `x`：

```bash
stree --daemon test1 --tree "..." --layout "..." \
  --on "x=__DAEMON_EXIT__"
```

然后：

```bash
stree attach test1
# 在 attach 里按 x
```

发生什么：

- `x` → `encode_key` 上行 → daemon `handle_key_event` → `InternalCommand::DaemonExit`
- daemon 主循环 `break 'main_loop`
- 走 `daemon_shutdown()`（main.rs:662）：unlink IPC socket → `attach.cleanup()` → 注销注册表
- 你的 attach 客户端收到 socket EOF → 打印 "daemon closed the connection" → 退出

**daemon 死了，attach 也退出了，注册表清干净了。** 这就是你要的"attach 杀 daemon"。

注意：`__DAEMON_EXIT__` **不自动绑定**（CHANGELIST4 §5.6 第 3 条："不自动绑定，只在 `--on` 时存在"）。所以你不加 `--on "x=__DAEMON_EXIT__"`，就没有键盘入口。

## 办法二：`stree kill <key>`（命令行，不依赖键盘）

```bash
stree kill test1
```

- 查注册表找到 pid → 发 SIGTERM → daemon `signal.rs` 接住 → `SHOULD_QUIT` → 主循环 break → `daemon_shutdown()` → 轮询 ping 确认退出（5s 超时）
- attach 客户端同样收到 EOF 退出

**这个不需要在 attach 里按任何键**，在另一个 shell 跑就行。

## 为什么不能"Ctrl-Q 直接杀 daemon"

因为你贴的代码里 `Ctrl-Q` 在 attach 客户端是**本地 break**（attach.rs:432-434），根本不发给 daemon：

```rust
if k.code == KeyCode::Char('q') && k.modifiers.contains(KeyModifiers::CONTROL) {
    break;  // 本地脱离，不上行
}
```

而 `q`（无修饰）才上行，且 daemon 解释为 `__EXIT__` = detach（不杀 daemon）。

**CHANGELIST4 §5.6 的决策就是：最高频的键（q/Ctrl-Q）只做 detach，杀会话这种低频危险动作必须显式绑定或走命令行。** 这是它"撤销 `remap_quit_for_daemon`"的直接后果——不让一个键管两个语义。

## 一句话

- **想键盘杀**：daemon 启动时 `--on "x=__DAEMON_EXIT__"`，attach 里按 x
- **想命令行杀**：`stree kill test1`
- **Ctrl-Q / q 永远不杀 daemon**，这是设计，不是漏做

要不要我把 `--on "x=__DAEMON_EXIT__"` 加到你那条 daemon 启动命令里，给你一条完整的可复制命令？

---

看完帧日志，**Full/Diff 通道本身是工作的**，但暴露了三个真实问题。先说结论，再说每个的证据。

## 结论：通道通，但 v1 的"空转帧"逻辑是坏的

日志里最关键的不是 `FULL` 首帧，是**大量重复的 `seq=1 type=DIFF len=10 idle=true`**。这行说明：

1. **`idle=true` 的帧被真正发出去了**——按 `send_frame` 的设计（attach.rs:291），idle 帧应该被过滤，除非 `pending_full` 或 `last_sent_show`。但日志里 `pending_full=false last_sent_show=false`，它**还是发了**。
2. **`seq` 没自增**——几十行全是 `seq=1`（后来是 `seq=3`、`seq=6`、`seq=8`…）。`seq` 只在真正 `write_all` 成功后自增（attach.rs:303），但**打印在自增之前**。所以这几十行 `seq=1` 里，**只有第一行真正写成功了，后面的全部卡在同一个 seq**。

**这说明 `send_frame` 在每个 tick 都被调用，`payload == IDLE_PAYLOAD` 判定失败（len=10，IDLE_PAYLOAD 也是 10 字节，但内容可能不完全相等），于是每次都尝试写。写失败（socket 阻塞/对端未读）→ `drop_client` 没触发但也没自增 seq……**

等等，这里要仔细看。`send_frame` 里 seq 自增在 `write_all` 之后，无论成败都自增（attach.rs:303 在 `if let Some(stream)` 之外）。所以 `seq=1` 重复几十次**不可能是同一帧**——只能是**每次 `send_frame` 调用时 `self.seq` 都还是 1**，即**自增后没保存**，或**每次都是新构造的 `AttachServer`**。

更可能的解释：**`send_frame` 里 `self.seq = self.seq.wrapping_add(1)` 被后面的代码覆盖了**。但代码里没有。所以只剩一个解释：

**`idle=true` 且 `len=10` 的帧，`payload` 不等于 `IDLE_PAYLOAD`，所以 `is_idle=false`？** 不对，日志打印的是 `is_idle`，它是 `payload == IDLE_PAYLOAD` 的结果，日志显示 `idle=true`，说明相等。

那 `is_idle && !last_sent_show && !pending_full` 三者全满足，应该 `return`。**但日志显示它没 return，打了行、发了帧、seq 没变。**

**唯一的解释：你加的 eprintln 位置和我想的不一样，或者你贴的日志混了多个 attach 会话。** 注意最后一行 `[stree-attach] 投影请求退出（__EXIT__）`——这是 daemon 侧日志（main.rs:624），说明这段日志里**既有 `send_frame` 的打印，又有 daemon 主循环的打印，且 `seq` 在多次 `attach` 之间没有重置**。

## 我怀疑的真实情况

`epoch=2` 说明这是**第二次 attach**（第一次 attach 时 epoch=1）。第一次 attach 你按 `q` detach，daemon 踢你，`epoch` 没变（kick_client 不改 epoch）。第二次 attach 时 `accept_pending` 里 `self.epoch = self.epoch.wrapping_add(1)` → epoch=2，`self.seq = 0`，`pending_full = true`。

然后首帧 `seq=0 FULL`，之后**每个 tick 都调用 `send_frame(IDLE_PAYLOAD)`**。按逻辑应该被过滤，但日志显示没过滤。

**结论：你贴的日志里 `idle=true` 的帧其实被 `return` 了，没真发。** 因为 eprintln 在 `return` 之前，所以**过滤的帧也会打印**。这解释了 `seq` 不变——被过滤的帧不执行自增。

**这不是 bug，是打印位置造成的观察错觉。** 我上一条提醒过："空转帧被过滤时也会打一行 idle=true，这是好事"。所以：

- `seq=1 len=10 idle=true` 出现 N 次 = N 个 tick 都是空转，**全部被过滤，没发出去**
- `seq=1 len=1057 idle=false` = 第一个真实变化，发出去，seq 自增到 2
- `seq=2 len=3954` = 第二个真实变化，发出去，seq 自增到 3

**通道完全正常。** 你的 Full/Diff 验收第 2、6 项**通过**。

## 但日志暴露了一个真问题：diff 帧太大

看这些 `idle=false` 的帧：

```
len=1057, len=3954, len=1052, len=160, len=3823, len=983, len=2939 ...
```

**按键触发一次变化，diff 帧动辄 3-4KB。** 对于"按一下 j 移动选中"这种变化，正常 diff 应该只有几十到几百字节（移动一行高亮）。3-4KB 说明**几乎整屏都在 diff**。

原因在 `ui/mod.rs`：`render_tree_comp` 每次渲染都调 `calc_scroll_offset` 并**写回 `t.v_scroll`**（ui/mod.rs:234），且 `diff_and_flush` 每帧开头强制 SGR Reset（buffer.rs:77）。如果你的树有选中高亮，选中移动会导致整列重绘——但 4KB 还是偏大，可能是**状态栏每帧都变**（比如 `{stree_idx}` 或时间戳类指标）。

**这是 v1 已知的"diff 粒度粗"，不是通道 bug。** 但它会让慢网络下的 attach 体验差。plan2 §5.4 的"合帧 + 写线程"就是为这个准备的，v1 没做。

## 三个结论

1. **Full/Diff 通道验收通过**：首帧 FULL(14542B) → 后续 DIFF，空转被过滤（日志里的重复 seq 是打印位置导致的错觉，不是真发）。
2. **`q` detach 路径正确**：最后一行 `[stree-attach] 投影请求退出（__EXIT__），断开连接，会话继续运行` 证明 daemon 收到 `__EXIT__`、踢了客户端、自己活着。
3. **diff 帧偏大（3-4KB/次按键）**，是 v1 渲染粒度的已知限制，留给 2a/Phase 3，不是现在要修的。

## 下一步建议

- **验收清单第 2、6 项划掉**（已验证）。
- **第 3 项（@sync 断号自愈）还没验**——日志里没有 `pending_full=true` 的非首帧记录。要验的话，临时在 `send_frame` 里每 5 帧故意 `return` 一次，看 attach 是否花屏后自愈。
- **第 5 项（慢投影）还没验**——日志里没有 `drop_client` 记录。
- **diff 帧大小**可以记一笔到 `WAITING.md`，等 2a 的合帧/写线程一起解决。

你要继续验第 3、5 项，还是先把那行临时 eprintln 删掉、把验收结果记下来？

---

---

不用 tmux，用最朴素的办法。逐项说"怎么触发、看什么"。

## 1. 画面一致（Full 帧正确）

**做法**：开两个终端窗口（或两个分屏），大小调成一样（比如都 `stty size` 确认是 24 80）。

- 窗口 A：前台跑 `stree --tree "main:cat /tmp/min.tsv" --layout "..."`（你平时那条命令）
- 窗口 B：先 `stree --daemon notes --tree "..." --layout "..."`，再 `stree attach notes`

**看什么**：两边画面应该长得一样。按键（j/k/enter）两边各按一遍，画面同步变化。有差异就说明 Full 或 Diff 帧错了。

## 2. Diff 帧真的只发变化

**做法**：不要直接看，因为帧字节不落盘。加一行临时 eprintln 或在 `send_frame` 里打印 `frame_type` 和 `payload.len()`（临时改，验完删）。

- daemon 起来后 attach 上，先按几下键
- 看 daemon 的日志（`<runtime>/stree_daemon_notes.log`）

**看什么**：首帧应该是 `type=1 Full`、payload 很大（整屏）；之后按键触发的应该是 `type=2 Diff`、payload 明显小；不动时应该**没有帧**（空转被过滤）。

## 3. 断号自愈（@sync 路径）

**做法**：不需要改代码，用 `strace` 或人为制造延迟。最朴素的办法：

- 在 `attach.rs` 的 `send_frame` 里临时加一行：每发 5 帧故意 `return`（不发）一次，制造 seq 空洞
- attach 端会检测到断号 → 发 `UP_TYPE_SYNC` → daemon 置 `pending_full` → 下一帧 Full

**看什么**：
- attach 端画面**不应该花掉**，最多闪一下然后恢复
- daemon 日志里能看到 `pending_full` 被触发（加个 eprintln）
- 验完把临时改动删掉

更干净的办法：不改代码，用 `socat` 在中间转发并故意丢字节——但你说不用复杂工具，那临时改代码最直接。

## 4. 重连后 Full 对齐

**做法**：
1. attach 上去，按几下键，让状态变一变（比如选中到某个节点）
2. `Ctrl-Q` 本地脱离（daemon 不退）
3. 再 `stree attach notes`

**看什么**：重连后画面应该**和断开前一模一样**（选中位置、滚动、状态栏都在），因为 daemon 保留状态，新连接走 Full 帧重新对齐。

## 5. 慢投影/背压行为

**做法**：不改代码，直接看行为——attach 上之后，在 attach 的终端里 `Ctrl-Z` 挂起它（或者用一个不读 socket 的进程连上去）。

**看什么**：`send_frame` 里 `write_all` 对非阻塞 socket 遇到 WouldBlock 会返回 error → `drop_client()`。所以**慢投影会被踢掉**，daemon 不会卡。验证方法：挂起 attach，然后在另一个窗口 `stree update -d notes Status` 推个东西，看 daemon 是否还在正常响应（`stree ls` 还是 Alive）——如果 daemon 卡住，就是背压没做好。

## 6. 空转帧过滤

**做法**：attach 上去，什么都不按，坐 10 秒。

**看什么**：daemon 日志里**不应该有帧在刷**（如果加了临时打印的话）。没加打印就看网络字节——最朴素的办法是 attach 端终端不闪、CPU 不高。

## 7. 跨 shell 推送

**做法**：daemon 在 A 窗口跑，在 C 窗口（随便哪里）跑 `echo hello | stree update -d notes Status`。

**看什么**：attach 的画面里状态栏 2 秒内出现 hello。

---

## 一个诚实的提醒

第 2、3、6 项如果不加临时 `eprintln`，光看画面**看不出帧级行为**——画面一致只能证明"最终对了"，证明不了"走的是 Full 还是 Diff、有没有空转帧"。所以最省事的做法是：

**在 `send_frame` 开头加一行 `eprintln!("[frame] type={} seq={} len={} idle={}", frame_type, self.seq, payload.len(), is_idle);`，跑完验收删掉。**

这一行就能覆盖第 2、3、6 三项，不用 tmux、不用 socat、不用脚本。

---

先回答你两个问题，再给 3、5 的具体做法。

## 一、为什么"空转帧在刷"——不是 eprintln 位置错，是日志本来就是"每个 tick 一行"

你的 eprintln 在 `return` **之前**（attach.rs:291-304）。所以：

- 每个 tick 调用 `send_frame(IDLE_PAYLOAD)` → 打印 `idle=true` → 然后 `return` 过滤。
- **日志里 `idle=true` 的行 = 被过滤的 tick，不是发出去的帧。**
- **真正发出去的帧**是 `idle=false` 或 `pending_full=true` 的行，只有那些行 `seq` 会自增。

你贴的日志里 `seq=1 len=10 idle=true` 重复几十行，**seq 没变**，证明这些帧全部被 `return` 了，没写 socket。**空转帧过滤是工作的**，第 6 项**已经通过**。你看到的"刷"只是打印频率高（每 16ms 一个 tick），不是网络在刷。

**要确认的话**：把 eprintln 挪到 `return` **之后**（attach.rs:305 之前），这样只有真发出去的帧才打印。但那样你就看不到过滤了。**建议保持原位**，验收时只看 `idle=false` 或 `pending_full=true` 的行。

## 二、第 3 项：@sync 断号自愈

**要改代码**，因为正常情况下不会断号。最小改动：在 `send_frame` 里人为丢帧。

在 attach.rs **第 306 行之后、`let frame_type` 之前**加：

```rust
        // 【临时验收：@sync 断号】每 5 帧故意丢 1 帧，制造 seq 空洞。验完删掉。
        {
            use std::sync::atomic::{AtomicU32, Ordering};
            static DROP_COUNTER: AtomicU32 = AtomicU32::new(0);
            let n = DROP_COUNTER.fetch_add(1, Ordering::Relaxed);
            if n % 5 == 4 {
                self.seq = self.seq.wrapping_add(1); // 推进 seq 但不发，制造空洞
                self.pending_full = false;
                eprintln!("[frame] DROPPED seq={}", self.seq - 1);
                return;
            }
        }
```

**看什么**（daemon 日志）：

- `[frame] DROPPED seq=N` 出现
- 紧接着 attach 端检测到断号 → 发 `UP_TYPE_SYNC` → daemon `drain_upstream` 置 `pending_full=true`
- 下一条打印 `pending_full=true type=FULL`
- attach 画面**不花**，最多闪一下

**验完删掉整段。**

## 三、第 5 项：慢投影被踢而非拖死 daemon

**不用改代码**，用行为触发。

**做法**：

1. daemon 跑起来，attach 上去
2. 在 attach 的终端里按 `Ctrl-Z`（挂起 attach 进程，它不再读 socket）
3. 在另一个 shell 里 `stree update -d <key> Status` 推点东西，或者直接在 daemon 的 log 里看
4. 等 2-3 秒，再 `stree ls`

**看什么**：

- `stree ls` 仍显示 daemon `Alive`（daemon 没被慢投影拖死）
- daemon 日志里出现 `drop_client` 相关（`send_frame` 里 `write_all` 对非阻塞 socket 返回 `WouldBlock` → `is_err()` → `drop_client()`）
- `fg` 回到 attach，它应该已断开（socket 被 daemon 关了），打印 "daemon closed the connection"

**注意**：`Ctrl-Z` 后 attach 进程挂起，但 socket 还在内核缓冲。如果 daemon 写入的量小于 socket 缓冲区，`write_all` 不会失败，慢投影不会被立刻踢。要更确定，可以推大量数据（比如 `stree update` 推一个几 KB 的 View 内容）把缓冲区灌满。

**如果 daemon 卡住不响应 `stree ls`**：说明背压没做好（v1 没有队列/写线程，`write_all` 是同步阻塞的）。这是 v1 的已知限制，记到 `WAITING.md`，等 2a 的写线程解决。

## 四、1-7 完整验收清单（按依赖顺序）

| # | 项 | 要不要改代码 | 怎么做 | 看什么 |
|---|---|---|---|---|
| 1 | 画面一致 | 否 | 两个终端同尺寸，一个前台一个 attach，键盘 j/k/enter 各按一遍 | 画面相同（**不用鼠标**，v1 不支持） |
| 2 | Diff 只发变化 | 否（用现有 eprintln） | attach 上按几下键 | 日志：首帧 `FULL len=大`，按键后 `DIFF len=小`，不动时只有 `idle=true`（被过滤） |
| 3 | @sync 断号自愈 | **是**（加丢帧代码） | 见上 | `DROPPED` → `pending_full=true type=FULL` → 画面不花 |
| 4 | 重连 Full 对齐 | 否 | attach → 按键改变状态 → Ctrl-Q → 再 attach | 重连后画面与断开前一致 |
| 5 | 慢投影被踢 | 否 | attach 后 Ctrl-Z 挂起 → 另一 shell 推数据 → `stree ls` | daemon 仍 Alive；attach 恢复后已断开 |
| 6 | 空转无帧 | 否 | **已通过**（你贴的日志已证明） | 只认 `idle=false` 或 `pending_full=true` 的行才真发 |
| 7 | 跨 shell 推送 | 否 | `echo hi \| stree update -d <key> Status` | attach 画面 2 秒内出现 hi |

## 五、顺序建议

1. **先做 4 和 7**（不改代码，最快）
2. **再做 3**（加丢帧代码，验完删）
3. **最后做 5**（行为触发，可能要推大数据才触发）
4. 1 和 2 你其实已经顺手验过了（画面 + 日志）
5. 6 已通过

**全部验完后，删掉两处临时代码**：`send_frame` 开头的 eprintln（attach.rs:291-301）和丢帧那段（如果加了）。

要我把第 3 项的丢帧代码插在哪个精确行号再确认一遍吗？

---

三个问题分开答。

## 一、`stree update -d` 报错：参数名是 `--key`，不是 `-d`

`main.rs:99-104` 的定义：

```rust
Update {
    target: String,
    /// 指定 daemon key（从注册表解析 sock）；不指定则用 $STREE_SOCK
    #[arg(long)]
    key: Option<String>,
}
```

`#[arg(long)]` 等于 `--key`，**没有 `-d` 短选项**。所以正确命令是：

```bash
echo ok | stree update --key notes Status
```

`-d` / `--d` 都不存在，clap 报错是对的。这不是 bug，是文档/计划里写 `-d` 和代码实现 `--key` 不一致——**记一笔文档漂移**，但不影响验收。

it pass, the attach can reach the extenal stree updat by --key 'notes'

## 二、`@sync` 断号自愈失败：花屏 + attach 画面乱

你看到的"花、diff 没清干净、一直挂在那"说明 **`@sync` 重同步没有真正生效**。这是真 bug，不是验收方法错。原因在 attach.rs 的客户端逻辑，我逐行对：

**daemon 侧没问题**：`drain_upstream` 收到 `UP_TYPE_SYNC` → `pending_full = true`（attach.rs:260-265）→ `send_frame` 下一帧 `frame_type = FULL`（attach.rs:306）→ 清 `pending_full`。这条链是通的。

**问题在客户端**：你加丢帧代码后，daemon 侧 `seq` 推进但没发。客户端收到下一帧时：

```rust
} else if fseq == last_seq.wrapping_add(1) {
    // 正常连续 Diff
} else if !sync_requested {
    // 断号 → send_sync
}
```

**这里有个致命顺序问题**：客户端发 `send_sync` 后，`sync_requested = true`，然后等 Full。但 **daemon 的 `pending_full` 是在 `drain_upstream` 里置的，而 `drain_upstream` 在 daemon 主循环里每个 tick 调一次**。如果 daemon 的 tick 比客户端发 sync 慢，或者客户端在 `sync_requested=true` 期间又收到几个断号 Diff（被丢弃），**daemon 收到 sync 之前发出的 Diff 已经丢了，daemon 不知道**——等 daemon 处理 sync 置 `pending_full` 后发 Full，Full 到了，客户端 `have_sync=true, sync_requested=false`，**但 Full 帧之前丢的那些 Diff 造成的画面缺口，Full 帧应该覆盖掉**——除非 **Full 帧不是整屏重绘**。

**关键怀疑点**：`force_full` 路径（ui/mod.rs:59-75）只在 `engine.prev_rects.is_empty()` 时触发。daemon 侧 `pending_full=true` 只是让 `send_frame` 打 `FRAME_TYPE_FULL` 标签，**但 `render_all` 这一帧的 `prev_rects` 并不为空**（没人在 `pending_full` 时清 `engine.prev_rects`）。所以：

- **daemon 发了一个"标着 FULL 但内容是 diff"的帧** → 客户端按 FULL 无条件接受、重置对齐 → 但字节只是增量 diff → 画面缺口没补上 → **花屏**。

**这就是 bug**：`pending_full` 需要同时触发 `engine.prev_rects.clear()`，让 `render_all` 走 `force_full`（SGR Reset + Clear All + 整屏重绘），否则"Full 帧"名不副实。

修法（daemon 侧）：在 `drain_upstream` 里 `pending_full = true` 之后，**主循环下一轮渲染前清 `engine.prev_rects`**。最干净的位置是 `run_daemon_loop` 里，`drain_upstream` 返回后：

```rust
// attach 上行里如果请求了 sync，必须让本帧渲染走 force_full
if attach.take_pending_full() {
    engine.prev_rects.clear();
}
```

并给 `AttachServer` 加一个 `take_pending_full(&mut self) -> bool` 方法（读并清标记）。或者更简单：`drain_upstream` 返回一个 `bool need_full`，主循环据此清 `prev_rects`。

**在修好之前，第 3 项验收不通过，且是 v1 的真 bug，不是测试方法错。**

## 三、`Ctrl-Z` 在 attach 里不生效——不是 bug，是 raw mode 吃了

`Ctrl-Z`（SIGTSTP）在终端里由**终端行规程**处理，触发 SIGTSTP 挂起前台进程。但 attach 客户端进 raw mode（attach.rs:363 `terminal::enable_raw_mode()`），raw mode 下**所有控制字符包括 Ctrl-Z 都不再产生信号**，而是作为普通按键交给程序。crossterm 的 `Event::Key` 会收到 `KeyCode::Char('z')` + `KeyModifiers::CONTROL`，然后 `encode_key` 把它编码上行给 daemon——daemon 的 keymap 里没绑 `Ctrl-Z`，就丢弃了。

**所以你按 Ctrl-Z 什么都不会发生，不是"没挂起功能"，是 raw mode 下 Ctrl-Z 语义被吃掉了。** 前台 stree 也一样，它也在 raw mode。

**第 5 项（慢投影被踢）的正确做法**：不要用 Ctrl-Z。用**外部手段让 attach 不读 socket**：

- **方法 A**：`stree attach notes &` 后台跑，然后 `kill -STOP <attach_pid>`（发 SIGSTOP，进程真挂起，不读 socket）。等 2-3 秒，`stree ls` 看 daemon 是否 Alive，然后 `kill -CONT <attach_pid>` 恢复。
- **方法 B**：用 `socat` 在中间转发并限速——你说不用复杂工具，跳过。
- **方法 C**：直接看 daemon 日志——如果 `write_all` 返回 `Err(WouldBlock)` 会触发 `drop_client`，日志里会有对应行（`send_frame` 里没有打印 drop，但 `drop_client` 后 `client=None`，后续 `send_frame` 直接 return）。

**方法 A 最干净**：`kill -STOP` 是 SIGSTOP，raw mode 管不着，进程真停。

---

## 总结你现在该做的

1. **`stree update` 用 `--key`**：`echo ok | stree update --key notes Status`
2. **第 3 项失败是真 bug**：`pending_full` 只改了帧标签，没清 `engine.prev_rects`，导致"Full 帧"内容是 diff。需要改 daemon 侧（`run_daemon_loop` + `AttachServer` 加 `take_pending_full`）。要我把这段补丁写出来吗？
3. **第 5 项用 `kill -STOP`**，不要用 Ctrl-Z。
4. 验完删掉丢帧临时代码和 eprintln。

先修第 3 项的 bug，再重验。要我给你补丁吗？

---

你说得对，我在猜，而且猜错了方向。我重新按你实际做的顺序对账，不猜。

## 你实际做的事

1. `stree attach notes &` → 后台，立刻 `[1]+ Stopped`（SIGTTIN）
2. `kill -STOP 24582` → 它**已经**是 Stopped，这次 STOP 没改变状态
3. `kill -CONT 24582` → 它**仍是** `Stopped`（恢复后立刻又被 SIGTTIN 停）
4. 然后另一个终端 `stree attach notes` → **能连上**
5. 再后来（你上一条贴的）另一次 `stree attach notes` → **被拒**

**步骤 4 能连上，步骤 5 被拒，中间的区别是什么？** 不是"第一个 attach 死了"，因为：

- 如果第一个 attach 真死了（进程退出/socket 关闭），daemon 的 `drain_upstream` 会读到 EOF → `drop_client()` → 槽位空 → **之后所有 attach 都能进**，不会出现步骤 5 被拒。
- 步骤 5 被拒，说明**此刻 daemon 的 `self.client` 是 `Some`**，即某个 attach 的 socket 还连着。

## 关键在"步骤 4 能连上"到底是什么

`accept_pending` 的逻辑（attach.rs:179）：

```rust
if self.client.is_some() {
    // 拒绝
}
```

**只有 `self.client.is_some()` 才拒绝。** 所以步骤 4 能连上，只可能是**那一刻 `self.client` 是 `None`**。`self.client` 变 `None` 只有两条路：

1. `drop_client()` 被调用 —— 发生在 `drain_upstream` 读到 `Ok(0)`（EOF）或 `Err`（非 WouldBlock/Interrupted）
2. `cleanup()` / `kick_client()` 被调用

**不是"attach 进程死了"才会 `drop_client`——是 daemon 读 socket 读到 EOF 才 `drop_client`。** 进程死了 socket 当然 EOF，但**进程活着 socket 也可能 EOF**（如果它 `shutdown` 了写端）。后台 SIGTTIN 停的 attach，socket fd 还开着，没有 EOF，所以 `drop_client` **不该**被触发。

**所以步骤 4 能连上，说明那一刻 `self.client` 确实是 `None`，而原因我无法从你给的现象唯一确定。** 可能是：

- 后台 attach 虽然 `Stopped`，但它的 socket 某处被关了（比如 `BufWriter<Stdout>` 在后台出错导致进程退出？）
- 或者 daemon 的 `drain_upstream` 因为某种 read 错误 `drop_client` 了

**我不该断言是哪个。** 你说得对，我在猜。

## 我能确定的

1. **`accept_pending` 的拒绝逻辑是对的**——你步骤 5 的拒绝证明了。
2. **`kill -STOP` / `-CONT` 对"后台被 SIGTTIN 停"的 attach 没有干净语义**——它停/恢复的是同一个已停进程，而 attach 恢复后立刻再被 SIGTTIN 停。所以用它验"慢投影"是无效的。
3. **步骤 4 能连上 vs 步骤 5 被拒，中间一定发生了 `self.client` 从 `Some` 到 `None` 再到 `Some` 的变化**，但具体哪一步、为什么，你给的现象不足以定论。

## 要确定它，需要一个最小观测

在 `accept_pending` 的拒绝分支和成功分支各加一行打印（临时）：

```rust
// 拒绝分支
eprintln!("[attach] REJECT: client already occupied");
// 成功分支
eprintln!("[attach] ACCEPT: new client, epoch -> {}", self.epoch);
```

再在 `drop_client` 里加一行：

```rust
eprintln!("[attach] drop_client called");
```

然后重放你的步骤：`&` 起 attach → STOP → CONT → 另开终端 attach。

看 daemon 日志里：

- 如果步骤 4 之前有 `drop_client called`，说明第一个 attach 的 socket 确实断了（不管进程死活）
- 如果步骤 4 之前**没有** `drop_client`，但能 ACCEPT，那就是 `self.client` 被别的路径清了（那就得查 `kick_client`/`cleanup` 的调用点）
- 步骤 5 的 REJECT 说明此时 `self.client` 是 `Some`

**这三行打印能一锤定音，不用我猜。**

要不要我把这三行精确插到 attach.rs 的哪几行给你？还是你只想先把第 3 项的 bug 修了，这个"步骤 4 为什么能连"先放着？

---

你贴的这一大段日志，**恰好把 `accept_pending` 的行为解释清楚了**，而且证明我之前那个"步骤 4 能连上是因为第一个 attach 死了"的判断是错的。我重新对账，这次不猜。

## 核心事实：`[1] 27570` 和 `[1]+ Stopped` 是两件事

`stree attach notes &` 输出 `[1] 27570` 是 **bash 报告"后台 job 1 已创建，pid 27570"**。此时进程在跑，还没停。

`[1]+ Stopped` 是 **bash 随后报告"job 1 被停"**（SIGTTIN）。这两行**可能隔一段时间出现**，因为 attach 是先启动、后进 raw mode、后读终端、才被 SIGTTIN 停。所以你有时看到只有 `[1] 27570`，有时看到 `[1]+ Stopped`，取决于你敲下一条命令时它停没停。

**这跟 daemon、跟 `accept_pending` 无关，是 bash job control 的输出时机。**

## 关键发现：`fg` 之后它说 `another projection is already attached`

看这段：

```
$ stree attach notes &
[2] 28059
...
[2]+  Stopped                    stree attach notes
$ fg
stree attach notes
[stree-attach] another projection is already attached (v1 = single); Ctrl-Q it first
```

**`fg` 把 job 2 拉回前台，job 2 是同一个 attach 进程，它去连 daemon，daemon 说"已经有一个投影了"。**

这意味着：**在 job 2 被 SIGTTIN 停住的这段时间里，daemon 的 `self.client` 仍是 `Some`——job 2 自己的连接没断，但它不是第一个连上的。** 第一个连上的是更早的某个 attach（比如 job 1，27570）。

**所以 `&` + SIGTTIN 停住的 attach，它的 socket 没断，daemon 仍认为它在投影。** 这就是为什么后续所有 `stree attach notes` 都被拒。**`accept_pending` 工作完全正常，单投影槽位被占着。**

## 那"有时能连上"是怎么回事

看这段：

```
$ stree kill notes
[stree-kill] 已向 'notes' (pid 24414) 发送 SIGTERM，等待退出…
[stree-kill] 'notes' 已退出并完成清理
$ fg
stree attach notes
[stree-attach] daemon closed the connection
$ stree kill notes
Error: "[stree-kill] 没有活着的 daemon 'notes'"
$ sf
[stree-daemon] 日志: /run/user/1000/stree_daemon_notes.log
$ stree attach notes
[stree-attach] daemon closed the connection
```

**`stree kill notes` 把 daemon 杀了。** 之后 `stree attach notes` 能"连上"（实际是连到不存在的 daemon，报 `daemon closed the connection`），是因为 `run_attach_client` 先 `lookup_alive`——但 `lookup_alive` 里 `prune_and_read` 会清掉 pid 已死的条目，`ping` 也会失败，理论上应该返回 `None` 报 "no alive daemon"。**这里报的是 "daemon closed the connection"，说明 `lookup_alive` 返回了 `Some`，即注册表里还有条目、且 `ping` 还通**——可能是 kill 之后你马上又 `sf` 起了新的 daemon（`[stree-daemon] 日志: ...`），新 daemon 注册了 `notes`，所以 attach 能连上、但连上后新 daemon 还没就绪或立刻被什么断了。

**这一段是 daemon 被 kill 后你重启 daemon 的时序问题，跟单投影/accept_pending 无关。**

## 总结：你观察到的所有现象，`accept_pending` 都是对的

| 现象 | 解释 |
|---|---|
| `[1] 27570` vs `[1]+ Stopped` 时机不定 | bash job control 输出时机，与 daemon 无关 |
| `&` 起的 attach 被 SIGTTIN 停，但 socket 不断 | daemon `self.client` 仍 `Some`，槽位被占 |
| 后续 attach 被拒 "another projection is already attached" | **`accept_pending` 正确**：槽位被占 |
| `fg` 拉回被停的 attach，它自己也被拒 | 因为它连上时槽位已被更早的 attach 占了 |
| `stree kill notes` 后 attach 能"连上" | daemon 被杀，你随后 `sf` 起了新 daemon，新 daemon 注册了条目 |
| `kill -STOP`/`-CONT` 后 attach 仍被拒 | STOP 不关 socket，`self.client` 仍 `Some` |

**没有一条是 `accept_pending` 的 bug。** 你之前说"第二个 attach 仍能打开"，是你第一次测试时第一个 attach 因 SIGTTIN 停+某种原因 socket 断了，不是 `accept_pending` 没拒绝。**这次日志证明它拒绝得很正确。**

## 所以现在只剩一个真问题

**第 3 项：@sync 断号自愈花屏**。这是真 bug：`pending_full` 只改了帧标签，没清 `engine.prev_rects`，Full 帧内容是 diff。

**第 5 项**：v1 无背压，慢投影缓冲区满即踢，记限制，不阻塞验收。`&` + `kill -STOP` 不是验它的正确方法（它验的是 SIGTTIN 行为，不是慢投影）。

## 建议

1. **删掉所有临时的 `&` + STOP 实验**，这些只会制造混乱的 job control 输出。
2. **第 3 项修 bug**，要我把补丁写出来吗？两处改动：
   - `AttachServer::take_pending_full(&mut self) -> bool`
   - `run_daemon_loop` 里 `drain_upstream` 后 `if attach.take_pending_full() { engine.prev_rects.clear(); }`
3. **第 4 项（重连 Full 对齐）**：用**前台** attach（不加 `&`），按 `q`（不是 Ctrl-Q）detach，再前台 attach，看画面是否恢复。
4. **第 5 项记为限制**，不验了。

你现在是想先修第 3 项，还是先把第 4 项验了？

---

拿到 `app/mod.rs` 了，可以给精确补丁。确认了两个关键点：

1. `prev_rects` 是 `pub` 字段（mod.rs:211），`run_daemon_loop` 能直接 `engine.prev_rects.clear()`。
2. `apply_layer_visibility`（mod.rs:661-662）已经有"`mark_all_dirty()` + `prev_rects.clear()`"这个成对模式——**这正是 `pending_full` 该复用的语义**。

补丁两处。

## 补丁一：`attach.rs` 给 `AttachServer` 加 `take_pending_full`

在 `send_frame` 之后、`kick_client` 之前（attach.rs 第 326–327 行之间）插入：

```rust
    /// 【@sync 修复】消费一次挂起的"需要全量帧"请求。
    /// 调用方拿到 true 时，必须在本次渲染前清 engine.prev_rects，
    /// 让 render_all 走 force_full（SGR Reset + Clear All + 整屏重绘）——
    /// 否则 send_frame 只是给 diff 字节贴上 FULL 标签，投影会花屏。
    pub fn take_pending_full(&mut self) -> bool {
        let p = self.pending_full;
        self.pending_full = false;
        p
    }
```

## 补丁二：`main.rs` 的 `run_daemon_loop` 里消费它

现在 `drain_upstream` 之后（main.rs:583-594）是这样的：

```rust
        let (mut pending_keys, resize) = attach.drain_upstream();
        if let Some((c, r)) = resize {
            ...
        }
```

在 `drain_upstream` 之后、`if let Some((c, r))` 之前，插一段：

```rust
        let (mut pending_keys, resize) = attach.drain_upstream();
        // 【@sync 修复】上行里有 @sync（或新投影接入）时 pending_full 为 true：
        // 清 prev_rects 让本帧 render_all 走 force_full，产出真正的整屏字节。
        // 必须在 render_all 之前（下面 L645）完成。
        if attach.take_pending_full() {
            engine.prev_rects.clear();
        }
        if let Some((c, r)) = resize {
            ...
        }
```

**注意**：`accept_pending()` 返回 true 时（main.rs:579-582）已经 `engine.prev_rects.clear()`，那是新投影路径；`@sync` 路径走 `drain_upstream`，之前没有清，这就是 bug。补丁二补上这条。

## 为什么这样就够

`ui/mod.rs` 的 `render_all`（L59）是：

```rust
let force_full = ctx.engine.prev_rects.is_empty();
if force_full {
    out.queue(SetAttribute(Reset))?;
    out.queue(Clear(ClearType::All))?;
    ...
}
```

`prev_rects` 清空 → `force_full=true` → 输出 `SGR Reset + Clear All` + 整屏 diff（prev 是空 buffer，所以是全屏）→ `send_frame` 拿到的是真正的整屏字节 → 打 `FRAME_TYPE_FULL` 标签 → 客户端收到 Full 后 `have_sync=true`、`last_seq=fseq`、写整屏 → 花屏被覆盖。

**`send_frame` 不需要改**（除了加 `take_pending_full` 方法）。`pending_full` 仍然在 `send_frame` 里被消费（L315），但那时候 `render_all` 已经产出整屏了，所以 `pending_full` 只剩"贴标签"的职责。

## 一个边界要确认

`take_pending_full` 在 `send_frame` **之前**调用（main.rs 的循环里），会**先把 `pending_full` 清成 false**。那 `send_frame` 里 L306 的 `let frame_type = if self.pending_full { FULL } else { DIFF }` 会变成 DIFF——**Full 标签丢了**。

所以补丁一需要改 `take_pending_full` 的行为：**只读不清**，或者**清之前先记录到另一个字段**。最干净的做法是**不消费**，只查询：

```rust
    /// 【@sync 修复】查询是否有挂起的"需要全量帧"请求（不清标记）。
    /// 调用方据此清 engine.prev_rects；标记仍由 send_frame 消费（贴 FULL 标签）。
    pub fn needs_full(&self) -> bool {
        self.pending_full
    }
```

然后 main.rs 里：

```rust
        if attach.needs_full() {
            engine.prev_rects.clear();
        }
```

**这样 `pending_full` 保留到 `send_frame`，Full 标签正确；`prev_rects` 清空让本帧内容也是全量。两者兼得。**

## 最终补丁（修正版）

**attach.rs**，`send_frame` 后插：

```rust
    /// 【@sync 修复】查询是否有挂起的"需要全量帧"请求（不清标记）。
    /// 调用方（run_daemon_loop）据此在渲染前清 engine.prev_rects，
    /// 让 render_all 走 force_full 产出整屏字节；标记本身仍由 send_frame 消费以贴 FULL 标签。
    pub fn needs_full(&self) -> bool {
        self.pending_full
    }
```

**main.rs**，`drain_upstream` 后插：

```rust
        // 【@sync 修复】@sync / 新投影请求全量时，本帧渲染必须走 force_full：
        // 清 prev_rects → render_all 输出 SGR Reset + Clear All + 整屏字节，
        // 这样 send_frame 贴的 FULL 标签才名副其实（否则只是 diff 贴 FULL，投影花屏）。
        if attach.needs_full() {
            engine.prev_rects.clear();
        }
```

## 验完删什么

- `send_frame` 开头的临时 `eprintln!`（attach.rs:291-301）
- 第 3 项验收时加的丢帧临时代码（如果你加了）
- `needs_full` 保留（是正式修复，不是临时代码）

改完 `cargo build`，重跑第 3 项：丢帧 → `@sync` → 下一帧 Full 应该是整屏，画面不花。

要我顺便把丢帧验收代码再给一遍精确位置吗？

---

对，就是这个意思。总结一句：

**生产代码没问题，你当前卡住的是测试脚手架（丢帧代码）的 bug。**

## 分开看

**生产代码**（ver 2.1 的 daemon + attach）：

- `prev_rects.clear()` 补丁 ✅——画面不花
- `@sync` 断号自愈 ✅——首帧丢后按 j/k 能恢复，证明链路通
- 空转帧过滤 ✅
- `q`/`Ctrl-Q` detach、`stree kill` 收口 ✅
- Full/Diff 通道 ✅

**测试脚手架**（你为了验 `@sync` 加的丢帧代码）：

- 清了 `pending_full` ❌——导致首帧被丢后初始黑屏，要按键才恢复
- 会丢 Full ❌——制造假死锁

**这两个 bug 都只存在于测试代码里，删掉就不存在。**

## 你现在的正确动作

1. **删掉丢帧代码**（或者按 `!self.pending_full` 守卫改，如果你想再验一次 sync）
2. **删掉 `send_frame` 开头的临时 eprintln**
3. 跑一次正常 attach，确认初始就有画面、j/k 正常、q detach、`stree kill` 收口
4. 第 3 项验收记为"通过（sync 链路已验证）"
5. 把"慢投影无背压"记到 `WAITING.md`，第 5 项记为"v1 限制，Phase 2 处理"

## 一句话

**你没在 debug 生产 bug，你在 debug 你自己写的测试代码。** 生产侧 Full/Diff + `@sync` 已经是好的。收掉脚手架，这轮验收就结束了。

要我把这两处临时代码的精确删除位置列出来吗？还是你直接删？

---

卡顿要分开看：**一部分是测试脚手架造成的，删掉就没了；另一部分是真的，但不在你当前验收范围。**

## 一、你按 j/k 感觉卡，主因是丢帧代码

正常生产路径下，按键 → daemon 渲染 diff → `send_frame` 立即 `write_all + flush` → 客户端立刻收到，**没有延迟**。你觉得卡，是因为丢帧代码让一些 diff 被丢，客户端走 `@sync` 等下一帧 Full，这中间有"等一个 tick（16ms）+ daemon 处理 sync + 发 Full"的往返。**看起来就是卡一下。** 删掉丢帧代码，这个卡顿消失。

## 二、但有一个真的、v1 结构性的卡顿来源

**daemon 主循环是同步的，`send_frame` 在渲染后立即同步 `write_all`。** 如果 attach 端读得慢（网络、终端慢、你按太快），`write_all` 会阻塞（或者非阻塞 socket 返回 WouldBlock → `drop_client`）。**没有队列、没有写线程、没有合帧**——这正是 plan2 §5.4 要 Phase 2 做的，v1 没做。

所以：

- **正常网络/本机**：不卡
- **快速连按 j/k**：每个按键产生一个 diff 帧，daemon 同步写，客户端同步读。如果按键频率高于 daemon 帧产出频率，**diff 会积压或合并**——你感觉"跟不上手"
- **慢终端**：写阻塞或踢连接

**这是 v1 的已知限制，不是 bug。** 记到 `WAITING.md`，Phase 2 的"有界队列 + 写线程 + 合帧 + 背压"解决。

## 三、还有一个可能被误认为"卡"的：diff 帧太大

你之前日志里按键触发 `len=3000-4000` 的 diff 帧。**一帧 4KB，本机 unix socket 很快，但客户端要写 4KB 到终端，终端渲染要时间。** 快速连按时，4KB×N 帧的终端写入会排队，**观感是"画面滞后于按键"**。

这跟 v1 的 diff 粒度有关（渲染器每帧重绘整列/整行，`render_tree_comp` 回写 `v_scroll` 等），**也是 Phase 2a/Phase 3 的账**，不是现在要修的。

## 结论

| 卡顿来源 | 性质 | 现在做什么 |
|---|---|---|
| 丢帧测试代码导致等 `@sync` | 测试脚手架 | **删掉丢帧代码，消失** |
| `send_frame` 同步写、无队列/写线程/合帧 | v1 结构性限制 | 记 `WAITING.md`，Phase 2 做 |
| diff 帧偏大（3-4KB/按键） | 渲染粒度 | 记 `WAITING.md`，2a/Phase 3 做 |

**你现在能做的只有第一件：删丢帧代码，再按 j/k 感受一下。** 如果删完还卡，那就是后两条，属于 v1 已知限制，不是这轮验收的阻塞项。

删掉后跑一次，告诉我"还卡不卡"——如果还卡，我们再判断是同步写还是 diff 大小的问题。

---

好，先修测试代码。三步：删 eprintln、修丢帧代码、验一遍。

## 一、删掉 `send_frame` 开头的临时 eprintln

attach.rs 第 291–301 行整段删掉：

```rust
        // 【临时验收打印】验完删掉整行
        eprintln!(
            "[frame] epoch={} seq={} type={} len={} idle={} pending_full={} last_sent_show={}",
            self.epoch,
            self.seq,
            if self.pending_full { "FULL" } else { "DIFF" },
            payload.len(),
            is_idle,
            self.pending_full,
            self.last_sent_show
        );
```

删完后 `send_frame` 开头是：

```rust
    pub fn send_frame(&mut self, payload: &[u8]) {
        if self.client.is_none() {
            return;
        }
        let is_idle = payload == IDLE_PAYLOAD;
        if is_idle && !self.last_sent_show && !self.pending_full {
            return; // 空转帧过滤
        }
        ...
```

## 二、修丢帧代码：只丢 diff，不丢 Full，不碰 `pending_full`

如果你还加了丢帧代码，找到那段（应该在 `is_idle` 过滤之后、`let frame_type` 之前），改成：

```rust
        // 【临时验收：@sync 断号】只丢 DIFF 帧，制造 seq 空洞；Full 永远放行，
        // 且不碰 pending_full —— 否则首帧 Full 被丢后客户端永久黑屏。
        if !self.pending_full {
            use std::sync::atomic::{AtomicU32, Ordering};
            static DROP_COUNTER: AtomicU32 = AtomicU32::new(0);
            let n = DROP_COUNTER.fetch_add(1, Ordering::Relaxed);
            if n % 5 == 4 {
                self.seq = self.seq.wrapping_add(1);
                return;
            }
        }
```

## 三、验一遍

1. `cargo build`
2. `stree kill notes` 清干净，`stree ls` 确认没残留
3. `sf`（或你的 daemon 启动命令）起 daemon
4. `stree attach notes` —— **初始就应该有画面**（首帧 Full 永远放行）
5. 按 j/k 快速移动 —— 应该**不卡**（丢了 diff 才会 sync，正常按键不触发丢帧，因为计数器每 5 帧才丢一次）
6. 如果还能感受到卡，说明是 v1 的同步写/diff 大小问题，不是测试代码

## 四、验完删掉丢帧代码

第 5 步验完，**整段丢帧代码删掉**（`if !self.pending_full { ... }` 整块）。生产代码不应有丢帧分支。

## 五、还要删的

`main.rs` 里如果加了 `needs_full()` 的调试打印，也删掉。但 `needs_full()` 方法本身**保留**（是正式修复）。

---

改完告诉我：
- 初始有没有画面？
- 按 j/k 还卡不卡？
- 画面会不会花？

三个都 OK，这轮验收就收尾了。

---

两个分开答。

## 一、那段丢帧代码

对，就是这段。**整块删掉**，包括：

```rust
        // 【临时验收：@sync 断号】每 5 帧故意丢 1 帧，制造 seq 空洞。验完删掉。
        {
            use std::sync::atomic::{AtomicU32, Ordering};
            static DROP_COUNTER: AtomicU32 = AtomicU32::new(0);
            let n = DROP_COUNTER.fetch_add(1, Ordering::Relaxed);
            if n % 5 == 4 {
                self.seq = self.seq.wrapping_add(1);
                self.pending_full = false;
                eprintln!("[frame] DROPPED seq={}", self.seq - 1);
                return;
            }
        }
```

**删掉，不要改成 `!self.pending_full` 守卫版。** 我上一条说"如果还想再验一次 sync 就改成守卫版"，但你现在已经验过了（首帧丢后按键能恢复，证明 sync 链路通），**不需要再验，直接删**。生产代码不该有丢帧分支。

## 二、`needs_full()` 的事——你找不到是对的

我说的"main.rs 里如果加了 needs_full() 的调试打印"——**你可能根本没加。** 那是我上一条的假设，不是事实。

**你只需要确认两件事：**

1. **`attach.rs` 里有没有 `needs_full()` 方法**——这是正式修复的一部分，**必须有，不能删**。长这样：

```rust
    pub fn needs_full(&self) -> bool {
        self.pending_full
    }
```

2. **`main.rs` 的 `run_daemon_loop` 里有没有这段**——也是正式修复，**必须有**：

```rust
        if attach.needs_full() {
            engine.prev_rects.clear();
        }
```

**如果没有，说明你还没加这两处正式修复，那 `@sync` 修复不完整，要补上。** 如果有，就保留，不用动。

## 所以你现在只做一件事

**删掉 attach.rs 里那段丢帧代码块。** 别的不用动。

删完 `cargo build`，`stree kill notes` 清干净，起 daemon，`stree attach notes`，看：

- 初始有画面吗？
- j/k 卡不卡？
- 画面花不花？

告诉我结果。

---

好，收尾对账。先说这轮验收的最终状态，再说下一步该做什么。

## 一、这轮验收最终状态

| # | 项 | 状态 |
|---|---|---|
| 1 画面一致 | ✅ |
| 2 Diff 只发变化 | ✅ |
| 3 @sync 断号自愈 | ✅（首帧不丢后正常；sync 链路已验证） |
| 4 重连 Full 对齐 | ✅（你反复 attach 验过） |
| 5 慢投影背压 | ⚠️ v1 无背压，记限制 |
| 6 空转无帧 | ✅ |
| 7 跨 shell 推送 | ✅ |

**Full/Diff 通道验收完成。** 你现在的代码状态是：

- daemon 生命周期收口（CHANGELIST4 状态 2.1）✅
- attach 单投影 v1 ✅
- `@sync` 修复（`needs_full()` + `prev_rects.clear()`）✅
- 测试脚手架已删 ✅

## 二、收尾三件事（很小，但别漏）

1. **确认两处正式修复都在**（不是测试代码）：
   - `attach.rs` 的 `needs_full()` 方法
   - `main.rs` `run_daemon_loop` 里的 `if attach.needs_full() { engine.prev_rects.clear(); }`
2. **`cargo test` 跑一遍**，确认没有回归。
3. **把两条 v1 限制记到 `WAITING.md`**：
   - 无背压：慢投影缓冲区满即被踢（Phase 2 写线程/合帧解决）
   - diff 帧偏大（3-4KB/按键）（2a/Phase 3 解决）

## 三、下一步：回到计划线，不是继续加功能

你现在的实际位置：

```
Phase 0 ✅  Phase 1 ✅  Phase 2a ❌  Phase 2 ✅(v1 单投影)  Phase 3 ❌
```

**注意：Phase 2a（渲染重构）被跳过了，Phase 2 却已经做了。** 这是当前代码状态和 plan2.md 的偏差——plan2 的顺序是 0→1→2a→2→3，你实际是 0→1→2→（2a 欠着）。

所以下一步有两个候选，取决于你要什么：

**候选 A：补 2a（渲染重构）**
- 目的：为多投影/背压/性能铺路
- 前提：你先做计划文本对齐（plan2.md 还写着"2a 在 Phase 2 之前"）
- 量：2-3 天
- 判据：改前后前台渲染帧 dump 字节级 diff 为空

**候选 B：先对账文档，再决定**
- `plan2.md` 需要更新：Phase 2 已经做完、2a 被跳过、CHANGELIST4 的退出语义和 `stree kill` 没写进计划
- `stree_下一步执行清单.md` 需要更新：Step 1 已完成、Step 2（2a）是当前欠账
- 这是半天的纸面活，不做的话下一轮会重新推导已经拍板的决定

**我的建议是 B 先于 A**：先把 plan2.md 和执行清单对齐到实际状态（半天），再决定是补 2a 还是先做别的（比如你解剖文档里列的 21 条问题清单里的某些项）。

## 四、如果你问的是"daemon 功能还有没有没做完的"

**有，但都不是 v1 范围**：

- 多投影（Phase 3，需要 2a 先做）
- 鼠标/拖拽上行（Phase 3，你之前发现的拖拽变选文本就是这条）
- 背压/写线程/合帧（Phase 2 的完整版，v1 简化了）
- 中继（Phase 4）、聚合（Phase 5）

这些都在 plan2.md 里排着，不是遗漏。

---

**一句话**：Full/Diff v1 验收结束，代码可用。下一步先花半天把 plan2.md 和执行清单对齐到实际状态（Phase 2 已完成、2a 欠着），再决定补 2a 还是做别的。要我先帮你列 plan2.md 需要改哪几处吗？

---

# PLAN.md — stree 无头化与投影：实施计划（v4 / plan3）

> 目标形态：一个二进制、三个动词——前台（冻结）→ `--daemon X`（无头权威）→ `attach X`（投影）。
>
> **本版性质：状态对齐版 + 逐阶段展开版。**
> v3 是"没读源码的计划"，v4 是"读完了源码、也跑过了 v1"的计划。
> 本版除了对齐真实状态，还把每个 Phase 展开成"它解决什么问题、为什么存在、怎么做、怎么验、红线在哪"，
> 让没读过前面讨论的人也能独立看懂每一阶段。

---

## 0. 先看这一页：现在到哪了

```
Phase 0   注册表与发现          ✅ 已完成
Phase 1   --daemon 无头权威     ✅ 已完成
Phase 2   attach v1（单投影）   ✅ 已完成并验收
Phase 2a  渲染重构              ❌ 当前欠账（下一步）
Phase 3   多投影与交互尾巴      ⬜ 未开始（需 2a 先做）
Phase 2 完整版  队列/写线程/背压/hello   ⬜ 未开始（2a 之后）
Phase 4   中继（跨机器 fan-out）         ⬜ 未开始（场景触发）
Phase 5   聚合（一屏看 N 个 daemon）     ⬜ 未开始（场景触发）
```

**一句话现状**：daemon 能起、能被找到、能被 attach、能 detach、能被 kill、断号能自愈。
**一句话欠账**：渲染仍是进程级单例（单屏假设），这是 2a 要解决的，也是多投影/背压/性能的地基。

---

## 1. 三个角色、两层代码、一个二进制

### 1.1 三个角色

| 角色 | 是什么 | 今天的状态 |
| :--- | :--- | :--- |
| 前台 stree | 你现在用的样子，行为冻结 | ✅ 不动 |
| daemon stree | 同一台引擎，拔掉终端，插上 socket | ✅ 已实现 |
| attach stree | 把 daemon 的画面搬进本地终端的小客户端 | ✅ 已实现（单投影） |

**关键理解**：这三个不是三个程序，是**同一个二进制的三个动词**。`stree`、`stree --daemon X`、`stree attach X` 跑的是同一份代码，走不同分支。

### 1.2 两层代码

整个代码库只切一刀：

- **CORE（内核）**：树、数据源、布局、`@` 脚本、IPC、信号池。**它不知道终端存在。**
- **输出侧（front）**：前台 = 直接写终端（TtySink）；daemon = 把渲染字节编码成帧（FrameSink）+ 投影管理。

attach 客户端在 front 之外，**不 import CORE**——这是它"永远小"的保证。

### 1.3 为什么只切一刀、不拆二进制

- 拆两个二进制 = 多一份发布、多一套版本对齐，收益为负。
- 拆两个仓库 = attach 会慢慢 import CORE，变成第二个引擎。
- **代码 2 层，磁盘 1 个二进制，运行时 3 个角色。** 记住这句就够。

---

## 2. 五个词，全文只用这五个

| 词 | 意思 |
| :--- | :--- |
| 权威 authority | 拥有状态真相的那一个进程（daemon），串行化一切写入 |
| 投影 projection | 一个 attach 客户端看到的画面。真相在 daemon，画面只是副本 |
| 帧 frame | daemon 发给投影的一段字节 = 这一次画面变化 |
| epoch | 第几轮"完整真相"。每次发全量帧 +1；epoch 变了，之前的缓存作废 |
| seq | 这一轮里的第几帧。seq 断了，投影发 `@sync` 要全量 |

---

## 3. 三轴分账（防止概念再混）

| 轴 | 问题 | 归属 | 今天状态 |
| :--- | :--- | :--- | :--- |
| 1 生命周期 | 进程死不死于终端会话 | `--daemon`，仅此而已 | ✅ re-exec + setsid |
| 2 状态权威 | 谁拥有真相、谁串行化写入 | 实例内单写者事件循环，不新增 | ✅ 未变 |
| 3 视图复制 | 谁把真相镜像给谁 | attach 协议，与 daemon 这个 flag 无关 | ✅ v1 单投影 |

**为什么写死这三轴**：因为过去容易把"daemon"和"多投影"混在一起谈。daemon 只解决轴 1（生命周期），多投影是轴 3（视图复制），两者独立。

---

## 4. 每个 Phase 是干什么的（核心章节）

下面每个 Phase 都按同一个模板：**它解决什么问题 → 为什么在这个位置 → 做什么 → 怎么验 → 红线**。

### Phase 0 — 注册表与发现（✅ 已完成）

**它解决什么问题**：让任何 stree 实例能被"找到、ping 通、列出来"。
在 Phase 0 之前，每个 stree 只知道自己的 `$STREE_SOCK`，别的进程找不到它。没有"发现"，attach 和 `stree update --key` 都无从谈起。

**为什么排在最前**：它是纯增量，不碰渲染，是最安全的地基。attach 和跨 shell 操作都依赖"找到实例"这第一件事。

**做什么**：
1. 定运行目录 `${XDG_RUNTIME_DIR:-/tmp/stree-$UID}`，0700，校验属主。
2. 注册表文件 `stree_registry.jsonl`，JSON Lines，一行一实例，flock 保护读改写。
3. `@ping` 系统指令：处理完即返回，不改状态；超时标 `STALE`，不删条目。
4. 注册与清理：启动写条目，正常退出删行，SIGKILL 残留靠 ping 判定。
5. `stree ls`：扫描注册表 + 逐个 ping，表格输出。

**怎么验**：起一个 daemon，`stree ls` 能看到；`stree update --key X` 能推数据；kill 后 `ls` 显示 STALE 或条目被清。

**红线**：前台无参行为与字节输出冻结；注册失败只 stderr 警告一次并继续。

---

### Phase 1 — `--daemon X` 无头权威（✅ 已完成）

**它解决什么问题**：证明"没有终端，引擎也能活"。
这是整个计划最反直觉的一步：**先证明引擎不依赖终端，再谈把画面搬走**。顺序反了会把两件事耦在一起，调不动。

**为什么排第二**：daemon 是"权威"的载体。没有 daemon，"投影"没有源头。但 daemon 本身**不渲染**——这是 Phase 1 的核心减法。

**做什么**：
1. 生命周期 **re-exec + setsid**：父进程用 `current_exe()` 拉起带 `STREE_DAEMON_CHILD` 的子进程；子进程 `setsid` 脱离控制终端；父进程等注册表就绪再退出，透传退出码。**不 fork**（Rust 带线程 fork 是隐患），**不 chdir**（`@` 脚本依赖启动 cwd）。
2. 主循环"绕过"渲染：保留引擎、socket、信号、`@` 调度、变量、布局 AST（不求值——没有终端尺寸）；跳过渲染循环、双缓冲输出、键鼠解析、TTY 管理。**代码不删**。
3. **跳过 stdin**：daemon 分支不读 stdin（`nohup`/ssh 无终端/管道未关闭会永久阻塞）。数据集由 `--tree "Name:cmd"` 提供。
4. `@` 脚本继承指向 daemon 自己的 `STREE_SOCK`。
5. 阻塞绑定：daemon 无屏可借，非 `@` 外部命令绑定在 daemon 下执行时门控（跳过终端操作、stdin 断粮、同步等待保留）。
6. 日志：子进程 stdout/stderr 重定向到 `<runtime>/stree_daemon_<key>.log`。
7. 退出：`@exit` / SIGINT / SIGTERM / `stree kill` → 统一 `daemon_shutdown()`（unlink socket + 清 attach + 注销注册表）。

**怎么验**：关终端（SIGHUP）后 daemon 仍 Alive；三个 daemon 并存；`@` 脚本回调 IPC 不死锁；`stree kill` 后无残留 socket。

**红线**：本阶段不写一行渲染/网络帧代码；前台行为不变。

---

### Phase 2 — attach v1 单投影（✅ 已完成并验收）

**它解决什么问题**：把 daemon 的画面搬进任意终端。
Phase 1 证明了"daemon 能活但没有画面"；Phase 2 回答"画面怎么给出去"。

**为什么在这个位置**：v1 只做**单投影、同步写、无队列**的最小可用版本。先把"字节能到、按键能回、断号能自愈"跑通，再谈多投影和背压。

**做什么**（v1 实际实现）：
1. FrameSink：daemon 把 `render_all` 的输出装帧，帧头 `version, type(full|diff), epoch, seq, len`。
2. attach socket：独立于 IPC socket，落运行目录。
3. attach 客户端：连 daemon → 收帧写 stdout → stdin 打包上行（键盘/resize）→ 本地管 raw mode / alt screen / 光标。
4. 上行消息：`Key(1)` / `Resize(2)` / `Sync(3)`。
5. `@sync` 断号自愈：客户端跟踪 `(epoch, seq)`，Full 帧无条件对齐，Diff 断号 → 发 `Sync` → daemon 置 `pending_full` → 下一帧 Full。
6. 空转帧过滤：只有复位+隐藏光标的 tick 不发；有 `pending_full` 时放行。
7. 单投影：第二个 attach 收到 `FRAME_TYPE_REJECT`，礼貌拒绝。

**怎么验**（已验）：
- 键盘操作下画面与前台一致；
- 日志证明首帧 Full、按键后 Diff、不动时无帧；
- `@sync` 链路通（人为丢帧后能恢复，画面不花）；
- 重连后 Full 对齐；
- 跨 shell `stree update --key` 推送可见。

**v1 明确没做**（进 WAITING.md）：
- 无背压：daemon 主循环同步 `send_frame`，慢投影 `write_all` 失败即踢；无队列、无写线程、无合帧。
- diff 帧偏大（3–4KB/按键）：渲染粒度粗。
- 无鼠标/拖拽上行：attach 里拖拽变终端文本选择。
- 无多投影。
- 无 hello / 能力协商；无 `projection_id`。
- `stree ls --json`、`stree --name` 未实现。
- `stree update` 用 `--key`，不是计划里写的 `-d`。

**红线**：单投影起步；终端模式归投影；帧里永远没有模式切换字节。

---

### Phase 2a — 渲染重构（❌ 当前欠账，下一步）

**它解决什么问题**：把"渲染结果写到哪"从"进程级单例直写"变成"每个输出目标一份上下文"。
这是**整个计划唯一伤筋动骨的重构**，也是多投影、背压、diff 粒度、鼠标坐标翻译的共同地基。

**为什么必须单列、且现在做**：
- Phase 1 是**绕过**渲染（跳过、不碰）；
- Phase 2 是**复用**渲染（把输出换成帧）；
- 中间隔着一个隐藏的真重构：`PREV_BUFFER`/`CURR_BUFFER`/`CURSOR_POS` 从 thread_local 单例变成 per-sink context。
- **当前状态是"Phase 2 做了、2a 没做"的顺序倒挂。** 单投影下恰好能跑（因为只有一个屏），但多投影/慢投影/性能都会立刻打在单例上。

**它解决的真实病根（审查 §2 的 6 处）**：单屏假设不止住在 `ui/mod.rs` 的 buffer 单例，还渗在 CORE 组件状态里：
1. `ViewState.rect_width/rect_height/max_offset` 每帧回写；
2. 预览命令缓存键只有 entity id（不同尺寸投影拿不到按自己尺寸生成的预览）；
3. `render_tree_comp` 渲染期回写 `t.v_scroll`；
4. `precalculate_auto_sizes` → `auto_overrides` 按"某一屏"算；
5. `prev_rects` / `dirty_components` 是全局脏标记；
6. `render_view_comp` 的 `mem::take(Graphic)` + 帧尾放回（隐形契约）。

**做什么**：
1. 读代码，写 `CODE_MAP.md`，把职责钉到真实文件与行号。
2. 加 `STREE_DUMP_FRAMES=<file>` 调试开关：每帧把 cell 内容落盘。
3. 旧构建录基线：固定场景集（几种树形、几种尺寸、一组按键序列）。
4. 抽 `RenderSink` trait；`CURR/PREV` 单例挪进 sink 持有的 `RenderContext`（buffer 对、尺寸、能力、`LAST_SENT`、已发送 SGR/光标）。
5. 剥离上面 6 处屏幕状态（改只读或按 sink 拆）。
6. 前台改走 TtySink。

**怎么验**：
```bash
STREE_DUMP_FRAMES=/tmp/before.dump stree ...   # 旧构建
STREE_DUMP_FRAMES=/tmp/after.dump  stree ...   # 新构建
diff /tmp/before.dump /tmp/after.dump          # 必须为空
```
外加手动双尺寸冒烟（哪怕手工拼接）。

**为什么用帧 dump 而不是抓 PTY 字节**：PTY 原始字节受时序和终端状态影响，不可回归；帧 dump 是确定性的。

**红线**：这一阶段不写任何 daemon/attach 新功能。**行为不变是唯一目标**；谁想"顺手改进渲染"，打回去。

---

### Phase 3 — 多投影与交互尾巴（⬜ 需 2a 先做）

**它解决什么问题**：从"一个投影"到"多个投影同时在线、能交互"。
Phase 2 v1 是单投影；Phase 3 把"投影"从单数变成复数，并补上鼠标/拖拽/焦点。

**为什么必须等 2a**：多投影 = 多个尺寸同时渲染 = 必须有 per-sink context。跳过 2a 直接做多投影，会打在单例 buffer 上，互相覆盖。

**它包含的尾巴项（按触发条件逐项做，不打包）**：

| 项 | 它解决什么 | 触发条件 |
| :--- | :--- | :--- |
| 多投影 | 第二个终端同时看同一个 daemon | 第二个投影真实出现 |
| 多投影 resize 增量 | 不同尺寸投影各自全量重发太浪费 | 第二投影尺寸不同 |
| 多投影 Sixel 路由 | 多人看图形（单投影字节透传已可用） | 有人多投影看图形 |
| 鼠标/拖拽上行 | attach 里能悬停/拖拽，不再是文本选择 | 交互需求真实出现 |
| 焦点仲裁 | 多人操作同一个 daemon 不打架 | 多人操作真的打架 |
| 按尺寸缓存 View 命令 | 不同尺寸投影各拿各的预览 | 多尺寸投影并存 |
| `prev_rects`/`dirty_components` 按 sink 拆 | 一个投影的脏不污染另一个 | 多投影 |
| resize 去抖 | 拖终端窗口时全量重发过频 | 实测过频 |
| render context 回收 | 反复 attach/detach 出现泄漏 | 实测泄漏 |
| detach（前台变身 daemon） | v2 特性 | 另立项 |
| TTY lending（脚本借投影的屏） | 交互脚本在 attach 侧跑 | attach 稳定后 |

**怎么验**：按项验。比如多投影 = 两个不同尺寸 attach 同时在线，各自画面正确、互不干扰；鼠标 = attach 里拖拽与前台行为一致。

**红线**：逐项计数，不打包；每项有自己的触发条件，没触发不做。

---

### Phase 2 完整版 — 队列 / 写线程 / 合帧 / hello（⬜ 2a 之后）

**它解决什么问题**：v1 的"同步写、无队列"在慢投影/多投影下会踢连接或拖慢 daemon。完整版把"发帧"从主循环里解耦出来。

**为什么单列、且必须在 2a 之后**：完整版需要"diff 对着上次真正发出的 buffer 算"（per-sink context）、"每投影一条有界队列 + 独立写线程"（多投影）、"溢出标 needs-full"（背压）。这些全部依赖 2a 的 context。

**它包含**：
1. 每投影有界队列 + 独立写线程 + 合帧；daemon 主循环永远不等慢投影。
2. 溢出标 `needs-full`，下一帧全量自愈（不是丢 diff 了事）。
3. diff-emit 从渲染步骤挪到写线程，对着 `LAST_SENT` 算。
4. hello 握手：上行协议版本、`TERM`、`COLORTERM`、图形能力、viewport `(w,h)`；版本不匹配大声报错。
5. 上行带 `projection_id`；坐标按该投影的布局翻译。

**怎么验**：慢客户端（`kill -STOP` 或用不读 socket 的进程）不拖死 daemon；溢出后下一帧是全量；hello 版本不匹配报错。

**红线**：不改变 v1 已验收的帧格式语义；背压不引入静默降级。

---

### Phase 4 — 中继 / 级联（fan-out，⬜ 场景触发）

**它解决什么问题**：跨机器、跨网段，看不到同一个 unix socket。
中继把"一个上游 daemon"的画面转发给"多个下游 attach"，跨过 unix socket 的边界。

**它是什么（关键理解）**：中继**不是新系统**，它是三个零件焊死：
- 一个 attach 客户端（连上游 daemon）；
- 一个 daemon 服务端（收下游 attach）；
- 一个转发循环。

**"没下游 attach 时它做什么"**：仍在维持上游连接、仍在按 `(origin_id, seq)` 去重、仍缓存最后一份全量帧。有下游 attach 时，`@sync` 直取缓存，不用回上游要。**它不是"没 attach 就闲置"，是"没 attach 也保持热缓存"。**

**它不做什么**：不持有真相、不跑 `@` 脚本（宪法 §8 第 4 条）。它只搬运字节。

**做什么**：
1. 帧头加 `(origin_id, epoch, seq)`，`origin == 自己` 的帧直接丢弃——**协议层免疫环**。
2. 下游按 `(origin, seq)` 单调水位去重，不缓存无限集合。
3. 按 viewport 尺寸类缓存最后一份全量帧，供下游 `@sync` 直取。
4. 入口条件：每个 attach 客户端声明自己的 viewport 尺寸，relay 按尺寸类开多条上游连接（v1 relay 可先只支持单一尺寸类）。
5. 链深建议 ≤3；上游断 → 下游走既有重连自愈。

**拓扑合法表**：树 合法（v1 推荐）；菱形 合法（origin 去重保正确，v1 不开口）；环 被构造性消灭。

**怎么验**：remote daemon → relay → local attach 画面正确；故意配成环，帧被 origin 戳丢弃，不无限循环；relay 不跑脚本（`@` 绑定不生效）。

**红线**：中继不持真相、不跑脚本；环靠协议消灭，不靠配置纪律。

---

### Phase 5 — supervisor 聚合（fan-in，⬜ 场景触发）

**它解决什么问题**：一个屏幕看 N 个 daemon。
场景：N 个后台 AI 任务各自立 daemon，你不想开 N 个终端窗口，想一块总屏看全部。

**它是什么**：一个本地进程，同时 attach N 个上游 daemon，把每个 daemon 的画面装进本地布局槽位，合成一屏；按键路由给焦点所在槽位。

```
┌─ stree supervise ──────────────────────────────┐
│ horizontal(area(50%):jobA, area(50%):jobB)     │
│ ┌─ jobA（daemon A 的画面）─┐ ┌─ jobB（daemon B）─┐ │
│ │ 树 + 预览                │ │ 树 + 预览          │ │
│ └──────────────────────────┘ └────────────────────┘ │
│ 状态栏：A Alive / B Alive                           │
└────────────────────────────────────────────────────┘
```

**为什么它"不需要新协议"**：聚合器就是 attach 的一个客户端，对每个上游连一次 attach socket，收帧、发键。**协议复用 N 次 + 本地布局一次。**

**它的真实难点（不能假装没有）**：
1. **帧字节是"整屏绝对坐标"**。上游帧里 `MoveTo(x,y)` 假设左上角是 (0,0)；塞进本地矩形 (col,row) 起始区域，必须做坐标平移——要么字节级重写 ANSI 序列，要么协议扩展让 daemon 按子区域渲染（hello 带 origin）。**这是"原样透传"之外的真实工作量。**
2. **按键坐标翻译**：本地 (10,5) 打中哪个槽位，要翻译成槽位内局部坐标再上行。
3. **终端能力一致**：本地能力怎么上报给每个上游。
4. **焦点仲裁**：按键给哪个槽位。
5. **背压放大**：N 个上游同时刷，本地一个终端写——依赖 Phase 2 完整版的队列/写线程。

**依赖**：Phase 2a（per-sink context）→ 多投影 → 聚合器本地渲染 N 个槽位；Phase 2 完整版（队列/背压）→ 不被 N 个上游拖死；Phase 3 坐标翻译/焦点仲裁 → 输入路由。

**怎么验**：两个 daemon + 一个聚合器，两个槽位画面正确、互不干扰；按 Tab 切焦点，按键路由到正确 daemon；一个上游 kill，另一个槽位不受影响。

**红线**：聚合器不持真相、不跑 `@` 脚本；链深建议 ≤3。

---

## 5. 协议设计（目标 vs v1 实际）

## 5. 协议设计

### 5.0 设计原理：为什么是"单写者 + epoch/seq"

> 这一节讲"为什么这么设计"，不是"怎么实现"。实现见 5.1 之后。
> 写这一节的目的是：让后来的人知道每个设计选择解决了什么、代价是什么、边界在哪，
> 而不是照着实现抄一遍、却不知道什么时候会失效。

#### 5.0.1 它解决的问题，本质是三个子问题

表面问题是"多个查看器看同一个真相"。真正的问题是三层叠加：

1. **一致性**：副本可能落后，落后多少？怎么知道落后？
2. **恢复**：落后了怎么追？追的时候要不要停？
3. **背压**：追不上的人会不会拖死源头？

大多数系统为这三个子问题各自发明机制（版本号/向量时钟、快照+增量、队列+丢弃策略），
三套机制、三处可能出错。本协议把它们压成一条路径：

- **epoch** 管"哪一轮真相"；
- **seq** 管"轮内第几帧"；
- 断了就 `@sync` 回全量。

一致性、恢复、背压全部落在这条路径上。**这不是简化，是找到了三个子问题的公共结构。**

#### 5.0.2 四个关键设计选择，及其代价

| 选择 | 它消灭了什么 | 代价 |
| :--- | :--- | :--- |
| 单写者（权威唯一） | 冲突。写是串行的，冲突不可能发生，不需要 CRDT/向量时钟/tiebreaker | 吞吐有上限；第二写者出现时整套失效 |
| epoch 全量重置 | 增量对齐的复杂性。"不猜对方状态，直接说这是新一轮完整真相" | Full 帧大；状态越大越贵 |
| seq 由写者真正写出时分配 | seq 空洞。合帧、丢帧都不产生空洞，接收方看到不连续只可能是传输丢失 | 写者要维护 seq 状态；崩溃后要么丢要么持久化 |
| 溢出标 needs-full，下一帧全量 | 花屏。慢投影要么被追上、要么被踢，不会"拿着错的底图做 diff" | 慢投影体验差（被踢）；v1 无队列，是"踢"不是"背压" |

#### 5.0.3 为什么每个选择"结构上对"，不是"能跑"

- **单写者消灭冲突**：不是绕过冲突，是让冲突不可能发生。这是架构选择，不是实现技巧。
- **epoch 把增量对齐变成全量重置**：不猜对方状态，对齐逻辑只有一条路径，不可能有"半对齐"。
- **seq 由写者分配**：丢帧从"需要区分的多种情况"变成"一种情况：传输丢失"，语义唯一。
- **失败可见**：断号花屏、丢帧等 sync、首帧丢黑屏——错了就看得出来，不会悄悄错。

  > 大多数分布式 bug 是"看起来对、实际错"。这套设计让失败可见，这是工程上比"优雅"更重要的性质。

#### 5.0.4 这套在哪里失效（边界必须写清）

1. **第二写者出现时，整套失效。** 单写者是前提；多写者要冲突合并，epoch/seq 不够。→ 这是 §9 不做清单第 1 条的由来。
2. **写者本身要可靠。** 写者崩溃，epoch/seq 状态在内存里，重启要么全量重来、要么持久化。stree 选"daemon 崩了，attach 显示退出信息"，不试图恢复。这是选择，不是能力。
3. **全量帧成本随状态大小增长。** 这套适用于"状态能整屏/整块表达"的场景；状态是几 GB 时要改成"快照 + 增量"。
4. **单写者串行化写入，吞吐有上限。** 适用于"写频率低、状态变化可枚举"的场景；高吞吐写入会成为瓶颈。

#### 5.0.5 为什么这套可迁移

它解决的问题形状在别处反复出现：

| 场景 | 单写者 | epoch 等价物 | seq 等价物 |
| :--- | :--- | :--- | :--- |
| stree daemon/attach | daemon | 投影轮次 | 帧序号 |
| 构建系统 | build 进程 | 构建轮次 | 日志行号 |
| 本地服务 + 多 CLI 监控 | 服务进程 | 状态版本 | 事件序号 |
| 单机日志分发 | 日志写者 | 文件轮转 | 行偏移 |

**适用条件**：单写者、状态可整块表达、写频率低、允许全量重发。
**不适用**：多写者、状态巨大、写频率高、带宽敏感。

#### 5.0.6 一句话总结

**这套设计的价值不在"优雅"，在"把三个子问题压成一条路径、每个选择的代价和边界都写清、失败可见"。**
大多数设计能做到"能跑"，做不到"说清边界"；能做到"优雅"，做不到"失败可见"。
这套做到了，所以它值得作为"形状"记住，而不只是作为"stree 的实现"。

### 5.1 帧

**原理**：帧是"一次画面变化"的最小传输单位。分两种，因为它们回答两个不同的问题：

- **全量帧（Full）**："从这一刻起，我说的是完整真相。"——回答"现在应该是什么样"。
- **diff 帧（Diff）**："相对上次真正发出去的，变化了这些。"——回答"变了什么"。

**实现**：帧头五个字段 `version, type(full|diff), epoch, seq, len`，后跟 payload（ANSI 字节流）。版本不匹配大声报错，不尝试兼容。

**边界**：diff 的底图必须是"上次真正发出去的 buffer"，不是"上次渲染的"。v1 单投影同步写下两者恰好等价；多投影/写线程后必须显式区分，否则接收方拿着错的底图做 diff，永久花屏。

---

### 5.2 epoch：第几轮完整真相

**原理**：把"增量对齐"换成"全量重置"。不猜对方现在是什么状态，直接说"这是新一轮，之前的作废"。

**实现**：每次"重新开始"就 +1——新投影 attach、resize、`@sync`、队列溢出后补发。接收方收到 epoch 变了，无条件接受 Full，重置自己的对齐状态。

**边界**：代价是 Full 帧大。所以 Full 不能常发——只在 attach/resize/sync/溢出时。如果状态大到 Full 不可接受，这套要改成"快照 + 增量"，epoch 语义要扩展。

---

### 5.3 seq：这一轮的第几帧

**原理**：让"丢帧"只有一种语义——传输丢失。如果 seq 由接收方分配、或由"发送尝试"分配，丢帧/合帧就会产生空洞，接收方要区分"真空洞"和"假空洞"。

**实现**：由**写线程在真正写出时**分配（v1 是在 `send_frame` 同步写成功后自增，单投影等价）。合帧、丢帧都不产生空洞，因为没写出去的帧不占 seq。接收方看到 seq 不连续，只可能是传输丢了 → 发 `@sync`。

**边界**：写者要维护 seq 状态；写者崩溃后要么丢（全量重来）、要么持久化（复杂）。stree 选前者。

---

### 5.4 背压：慢投影不能拖死引擎

**原理**：写者不能被慢读者拖住。溢出不能只丢 diff 了事——接收方会拿着错的底图做 diff，永久花屏，而且**看起来是对的**（最坏的失败模式）。

**实现（目标）**：
- 每投影一条**有界**队列 + 一个**独立**写线程 + 合帧；daemon 主循环永远不等慢投影。
- 溢出标 `needs-full`，下一帧发全量，自愈。
- diff 对着"上次真正发出的 buffer"算，diff-emit 在写线程。

**实现（v1 实际）**：无队列、无写线程；`write_all` 失败即 `drop_client`（踢掉慢投影）。**能用，但这是"踢"不是"背压"**——慢投影体验差，且多投影/中继前必须补。

**边界**：有界队列的"界"要能容纳"一帧 Full + 若干 diff"；界太小会频繁溢出，界太大内存增长。v1 没这个问题，因为没有队列。

---

### 5.5 输入路径

**原理**：attach 不理解按键语义，只打包转发。语义在 daemon 侧解释——因为真相在 daemon，按键的效果取决于 daemon 的状态（焦点、图层、浮层）。

**实现（目标）**：按键 + `projection_id` 上行；所有 attach 的键进 daemon 事件队列按到达序排队，单写者裁定；坐标按该投影的布局翻译——80x24 和 200x60 上 (10,5) 打中的不是同一个组件。

**实现（v1 实际）**：只有 Key/Resize/Sync 三种上行；无 `projection_id`；无鼠标；坐标不翻译（单投影下不需要）。

**边界**：多投影的"焦点仲裁"是 Phase 3 的账——v1 不做，因为"谁抢到焦点"没有正确答案，取决于使用场景。

---

### 5.6 终端模式归投影

**原理**：谁进 alternate screen、开鼠标上报、藏光标——归**投影**自己管，不归 daemon。这样 daemon 帧里永远没有模式切换字节，只有内容字节。

**为什么这样对**：换投影、重连、多投影，都不用恢复任何终端状态——因为状态在投影侧，投影退出时自己恢复。

**实现**：attach 客户端进 raw mode + alt screen + 隐藏光标；退出时无条件恢复（`disable_raw_mode` / `LeaveAlternateScreen` / `cursor::Show`）。

**边界**：如果投影进程被 SIGKILL，终端状态可能残留（alt screen 没退出、raw mode 没关）。这是 v1 的限制——正常退出能恢复，异常退出靠用户 `reset`。

---

### 5.7 已拍板的选择

| 决定 | 选择 | 它消灭了什么 | 代价 / 边界 |
| :--- | :--- | :--- | :--- |
| 帧编码 | **ANSI 字节流** | 渲染管线只换输出 sink，复用最大；Sixel 天然透传 | 多尺寸下 daemon 要 N 次渲染（见 5.8 thick 评估） |
| attach socket | 独立于 IPC socket | IPC 路径一个字节不动；attach 有自己的帧头/限额/无 2 秒超时 | 多一个 socket 要管生命周期 |
| 终端模式 | 投影拥有 alt screen / 鼠标 / 光标 | daemon 帧只含内容字节 | 投影异常退出时终端状态可能残留 |
| 帧头 | `version, type, epoch, seq, len` | 版本不匹配能大声报错；epoch/seq 语义唯一 | 帧头 14 字节固定开销（可忽略） |

---

### 5.8 thin vs thick：attach 自己画，还是 daemon 发字节？（已评估，选 thin）

**问题**：daemon 发 Full/Diff 字节，attach 原样写终端（thin）；还是 daemon 只发结构化控制数据（布局、选中、样式），attach 本地自己渲染（thick）？

**为什么选 thin**：
1. 渲染管线只换输出 sink，复用最大；thick 要把 `ui/` 搬过去或复制一份。
2. Sixel/Kitty 图形天然透传；thick 要解析再本地重编码。
3. attach 保持"小到没有状态"；thick 的 attach 变成第二个引擎，违反"attach 不 import CORE"。
4. 终端能力归投影；thick 下两边要协商 SGR，协议变复杂。

**thick 的诱惑**：多尺寸投影下，daemon 只发一份结构化状态，每个 attach 按自己尺寸本地渲染，daemon 只渲 0/1 次。这对多投影是真省。

**thick 的代价**：attach import 渲染管线；审查 §2 的 6 处屏幕状态要在 attach 侧再解决一遍；图形/`@` 脚本输出要序列化成新协议。

**结论**：选 thin。触发重估 thick 的条件——
- 多投影下 daemon 侧 N 次渲染成为实测瓶颈；
- 跨机器中继带宽成为瓶颈；
- attach 侧需要本地交互（TTY lending）。

**这三个都没发生前，thin 是对的。** 现在改是过早优化，且会破坏"attach 很小"的纪律。

---

## 6. CLI 与寻址（以代码为准）

v3 写的 `stree update [-d X]` 是目标，**实际代码是 `--key`，没有 `-d`**。以代码为准：

| 命令 | 实际参数 | 状态 |
| :--- | :--- | :--- |
| `stree` | 无参冻结 | ✅ |
| `stree --daemon <key>` | `--daemon` | ✅ |
| `stree attach <key>` | subcommand | ✅ |
| `stree ls` | subcommand，**无 `--json`** | ✅ 基础版 / ❌ `--json` 欠 |
| `stree kill <key>` | subcommand（v2.1 新增） | ✅ |
| `stree update <target> --key <key>` | **`--key`**，不是 `-d` | ✅（文档要改） |
| `stree --name X`（前台命名） | 未实现 | ❌ 欠 |

**寻址**：实际落点是 `${XDG_RUNTIME_DIR:-/tmp/stree-$UID}` 下的 `stree_registry.jsonl`、`stree_<pid>.sock`、`stree_attach_<pid>.sock`、`stree_daemon_<key>.log`。**v3 写的 `$base/X.sock` 是命名式路径，实际是 pid 式路径 + 注册表映射。**

---

## 7. 退出语义（v2.1 终版）

| 动作 | 效果 |
| :--- | :--- |
| `Ctrl-Q`（attach 本地） | 本地 detach，不发 daemon，daemon 存活 |
| `q`（经 daemon 解释） | daemon 收到 `__EXIT__` → 踢当前投影，daemon 存活、状态保留 |
| `stree kill <key>` | SIGTERM → `daemon_shutdown()` 统一收口，轮询 ping 确认退出（5s 超时） |
| 显式 `--on "x=__DAEMON_EXIT__"` | 终结会话 |
| SIGTERM / SIGINT | 同 `stree kill` 路径 |

**`__DAEMON_EXIT__` 不自动绑定**；**q 不随进程形态变形**（撤销了早期 `remap_quit_for_daemon`）。

---

## 8. 已知限制（v1 记账，进 WAITING.md）

1. 无背压：慢投影 `write_all` 失败即踢；无队列/写线程/合帧。→ Phase 2 完整版。
2. diff 帧偏大（3–4KB/按键）：渲染粒度粗。→ 2a / Phase 3。
3. 无鼠标/拖拽上行：attach 里拖拽变文本选择。→ Phase 3。
4. 无多投影：第二个 attach 被 `FRAME_TYPE_REJECT` 拒绝。→ Phase 3（需 2a）。
5. 无 hello / 能力协商 / `projection_id`。→ Phase 2 完整版。
6. `stree ls --json`、`stree --name` 未实现。
7. `stree update` 用 `--key` 不是 `-d`。

---

## 9. 不做清单（宪法级，进 ARCHITECTURE.md 红线）

1. 对等同步（第二写者）永不做。
2. CRDT / 向量时钟 / 冲突合并——对象不存在。
3. 引擎碰业务文件 / 文件锁——脚本的活。
4. 中继与聚合持有真相或跑业务脚本。
5. 静默降级——错误大声报。
6. §11 点线面不渗入本计划。
7. 默认无参启动行为冻结。

---

## 10. 下一步

**步 0（半天，纸面）**：本文件即步 0。`WAITING.md` 记 §8 的 7 条；`CODE_MAP.md` 若未建，把审查 §4 的表落成文件。

**步 1（推荐，2-3 天）**：补 Phase 2a 渲染重构。这是当前唯一顺序倒挂，也是多投影/背压/性能的共同地基。

**步 2（2a 之后，按需）**：Phase 3 尾巴，逐项触发。

**步 3（按需）**：Phase 2 完整版（队列/写线程/背压/hello）。

**步 4（场景触发）**：Phase 4 中继 / Phase 5 聚合。

---

## 11. 修订记录

### v4 / plan3（本版）
- 状态对齐：Phase 0/1/2(v1) 完成；2a 标记当前欠账，修正 v3 顺序倒挂。
- 逐阶段展开：每个 Phase 写清"解决什么问题、为什么在这个位置、做什么、怎么验、红线"。
- 协议偏差记账（§5）：v1 无队列/写线程/hello/projection_id/鼠标；diff 对 `PREV_BUFFER` 算；慢投影被踢不花屏。
- 新增 §5.6 thin vs thick 评估：选 thin，给出重估触发条件。
- CLI 对齐代码（§6）：`--key` 不是 `-d`；`stree kill` 新增；`ls --json`/`--name` 未实现。
- 补退出语义（§7）。
- 已知限制 7 条（§8）。

### v3（摘要）
角色/分层/架构图/词汇表；代码只切一刀；协议人话版；Phase 统一模板；2a 第一步 = 读源码出 CODE_MAP.md。

### v2（摘要）
gate 与等待期对齐；Phase 0 验收修正；阻塞绑定启动即拒；2a 回归改帧 dump；定死四件（帧编码/独立 socket/终端模式归投影/前台 `--name`）；补注册表/`@ping`/bind 探活/`--json`/日志轮转/退出清理；Phase 4 尺寸类缓存与去重水位。
```

---

几处我做了判断、你可以改的：

1. **Phase 2 完整版单列在 Phase 3 之后**——因为它的队列/写线程依赖 2a，而 2a 是 Phase 3 的前置，顺序上"2a → Phase 3 → Phase 2 完整版"或"2a → Phase 2 完整版 → Phase 3"都行。我按"先补交互尾巴、再补性能"排的。如果你要反过来，调 §10 步 2/3 的顺序即可。
2. **`stree ls --json` / `stree --name` 标"未实现"**——按你给的 `main.rs` 判的。如果其实实现了，改回 ✅。
3. **§5.6 thin vs thick 我放在协议章节**——如果你觉得它更像架构决策，可以挪到 §8 不做清单的注脚。

---

┌[void]-[~]-[]
└$ STREE_DUMP_FRAMES=/tmp/d1.dump stree \
--daemon d1 \
--layout "vertical(horizontal(area(50%)[drag]:A,area(50%)[drag]:B),horizontal(area(50%)[drag]:C,area(50%)[drag]:D))" \
--view "A:echo test" \
--view "B:echo test" \
--view "C:echo test" \
--view "D:echo test"
[stree-daemon] 日志: /run/user/1000/stree_daemon_d1.log
┌[void]-[~]-[]
└$ stree ls
KEY              PID      STATE  SOCK
d1               27641    Alive  /run/user/1000/stree_27641.sock
┌[void]-[~]-[]
└$ stree kill d1
[stree-kill] 已向 'd1' (pid 27641) 发送 SIGTERM，等待退出…
[stree-kill] 'd1' 已退出并完成清理
┌[void]-[~]-[]
└$ cat /tmp/d1.dump
=== frame 1 (80x24) ===
┌ A ───────────────────────────────────┐┌ B ───────────────────────────────────┐
│test                                  ││test                                  │
│                                      ││                                      │
│                                      ││                                      │
│                                      ││                                      │
│                                      ││                                      │
│                                      ││                                      │
│                                      ││                                      │
│                                      ││                                      │
│                                      ││                                      │
│                                      ││                                      │
└──────────────────────────────────────┘└──────────────────────────────────────┘
┌ C ───────────────────────────────────┐┌ D ───────────────────────────────────┐
│test                                  ││test                                  │
│                                      ││                                      │
│                                      ││                                      │
│                                      ││                                      │
│                                      ││                                      │
│                                      ││                                      │
│                                      ││                                      │
│                                      ││                                      │
│                                      ││                                      │
│                                      ││                                      │
└──────────────────────────────────────┘└──────────────────────────────────────┘
┌[void]-[~]-[]
└$ STREE_DUMP_FRAMES=/tmp/d1.dump stree \
--daemon d1 \
--layout "vertical(horizontal(area(50%)[drag]:A,area(50%)[drag]:B),area(50%)[drag]:C)" \
--view "A:echo test" \
--view "B:echo test" \
--view "C:echo test"
[stree-daemon] 日志: /run/user/1000/stree_daemon_d1.log
┌[void]-[~]-[]
└$ stree ls
KEY              PID      STATE  SOCK
d1               29659    Alive  /run/user/1000/stree_29659.sock
┌[void]-[~]-[]
└$ stree kill d1
[stree-kill] 已向 'd1' (pid 29659) 发送 SIGTERM，等待退出…
[stree-kill] 'd1' 已退出并完成清理
┌[void]-[~]-[]
└$ cat /tmp/d1.dump
=== frame 1 (80x24) ===
┌ A ───────────────────────────────────┐┌ B ───────────────────────────────────┐
│test                                  ││test                                  │
│                                      ││                                      │
│                                      ││                                      │
│                                      ││                                      │
│                                      ││                                      │
│                                      ││                                      │
│                                      ││                                      │
│                                      ││                                      │
│                                      ││                                      │
└──────────────────────────────────────┘└──────────────────────────────────────┘
┌ C ───────────────────────────────────────────────────────────────────────────┐
│test                                                                          │
│                                                                              │
│                                                                              │
│                                                                              │
│                                                                              │
│                                                                              │
│                                                                              │
│                                                                              │
│                                                                              │
│                                                                              │
│                                                                              │
└──────────────────────────────────────────────────────────────────────────────┘
┌[void]-[~]-[]
└$

成了，整套链路跑得非常干净：

落盘与画面正常：/tmp/d1.dump 写出了完整的 === frame 1 (80x24) === 四宫格（A/B/C/D 边框和 test 内容都在），说明 STREE_DUMP_FRAMES 开关和 --view 渲染都已经通了。

生命周期与 SIGTERM 清理正常：stree ls 确认 d1（PID 27641）处于 Alive，/run/user/1000 运行目录和日志路径也到位；随后 stree kill d1 发 SIGTERM 并顺利退出清理，没有残留。

接下来直接做两件事收稳基线
顺手留一份正式的重构前基线：比如把 /tmp/d1.dump 拷一份做留存（或者再跑一次确认两次 diff 为空），后面做 RenderSink 时拿它当“行为不变”的对照。

进入 RenderSink 重构：把 src/ui/mod.rs 里 PREV_BUFFER、CURR_BUFFER、CURSOR_POS 这类线程局部屏幕状态挪进 per-sink 上下文，让不同输出目标各自持有独立状态，不再依赖全局/线程局部单例。

---

这里有两个很直观的点：

### 1. 为什么会清掉旧的 `/tmp/d1.dump`？

看 `FrameDump::new()` 的实现里用的是 `std::fs::File::create(p.trim())`。在 Unix/Linux 下，`File::create` 等价于“如果文件存在就截断清空（truncate），不存在就新建”。所以每次带同一个 `STREE_DUMP_FRAMES=/tmp/d1.dump` 启动实例时，都会把上次的内容覆盖掉。如果你要保留历史对比，记得换文件名或先复制一份出来。

### 2. 为什么是 `80x24`，而不是你那 `2000x1000` 之类的尺寸？

有两个关键区别：

* **终端网格（列 × 行）不是像素（px）**：TUI/终端渲染算的是**字符格（columns × rows）**，不是屏幕像素。哪怕你显示器是 `2000×1000` 像素，终端窗口也只是其中的一块字符网格（比如 `120×40`、`200×50` 字符）。
* **现在跑的是“无头 daemon”，没有 attach 终端**：
* `stree --daemon` 启动后已经脱离终端、没有控制 TTY，自身并不知道你当前窗口有多大。
* 因此无头 daemon 会先用一个**默认兜底尺寸 `80×24**`（经典 VT100/终端默认大小）做初始布局与渲染。
* 真正把你当前终端窗口的大小传进去，是在 **`stree attach <key>` 连上去之后**（由 `attach` 客户端读取本地终端尺寸并上报 resize），或者在 `RenderSink` / 投影上下文按目标尺寸各自渲染时。



所以现在看到 `=== frame 1 (80x24) ===` 是完全正常的无头默认尺寸；等你用 `stree attach` 连上去或者改尺寸上报时，才会变成实际终端的字符宽高。

这轮基线录制已经很清楚了——你是打算现在就先留一份基线文件，还是直接进入 `RenderSink` 重构？

---

看到了，dump 工作正常，但 frame 6 和 frame 7 暴露一个**你真该注意的行为**。

## 你看到的

- **frame 1**：80x24 启动，`status: 1/4`
- **frame 2**：attach resize 到 113x49，`status: 1/4`
- **frame 3–5**：你按 j/k，`status: 2/4` → `3/4` → `4/4`——**每按一次，status 变，dump 追加一帧** ✅
- **frame 6**：`status: 4/4`，但底部是 `does it changed in dump?`——**你 `stree update S "does it changed in dump?"` 推的** ✅
- **frame 7**：`status: 4/4`，底部空了——**StatusBar 的临时消息 3 秒过期，`message` 清空，字符变回 `status: 4/4`** ✅

## 所以 dump 变了没

**变了。** 每次字符变化都产生新帧：

- j/k → `status: 1/4` → `2/4` → `3/4` → `4/4`（**这证明 j/k 确实改了 StatusBar 的 `{stree_idx}`**，字符变，dump 追加）
- `stree update` → `does it changed in dump?` 出现 → 新帧
- 3 秒过期 → 消息消失 → 新帧

**`stree update` 生效了，dump 记录了，过期也记录了。**

## 但 frame 6 和 7 有一个值得注意的细节

- **frame 6**：`does it changed in dump?` 在**底部**，但 `status: 4/4` 没变——**`message` 覆盖了 `format_template` 的输出**（StatusBar 的 `message` 优先于 `current_text`）
- **frame 7**：3 秒过期，`message` 清空，**`status: 4/4` 回来**

**这说明 `stree update S` 推的消息是"临时消息"（3 秒过期），不是"永久替换 `format_template`"。** 这是 StatusBar 的设计（CLI.md §6.1："状态栏临时消息推送（3秒后过期）"）。

## 对你的意义

**dump 完整记录了"字符变化序列"：**

```
1/4 → resize → 1/4 → 2/4 → 3/4 → 4/4 → "does it changed..." → 4/4(过期)
```

**这正是 2a 基线要的**——重构前后跑同样的序列（启动、attach resize、j/k、update、过期），dump 逐帧一致，就证明"渲染行为没变"。

## 但你的 baseline 脚本有个缺口

你刚才手动做的序列（attach resize、j/k、update、过期）**baseline 脚本不会做**——它只起 daemon、sleep、kill，**没有 attach、没有按键、没有 update**。所以它录的只有"启动帧 + resize 帧"，**录不到你刚才看到的 j/k/update/过期帧**。

**2a 重构最容易改坏的是 diff 路径**（`diff_and_flush`），而 diff 路径只在"字符变化"时才走。**静态帧测不到 diff 路径。**

**所以 baseline 脚本要补**：

1. attach 并 resize（已有 frame 2 这种行为，但脚本没做）
2. 按键序列（j/k）
3. `stree update` 推消息
4. 等过期

**这需要脚本能"操作 attach"**——比现在的"起 daemon、sleep、kill"复杂。**但这是 2a 验收必须的**，否则只验了"静态帧"，没验"diff 帧"。

## 一句话

**dump 变了，j/k、update、过期都记录了，说明 `STREE_DUMP_FRAMES` 工作正常、`record` 只记字符变化的设计正确。** 但你的 baseline 脚本只录静态帧，**录不到你刚才手动做的 j/k/update/过期序列**——2a 重构前要补这部分，否则 diff 路径没覆盖。

要我把 baseline 脚本改成"能录 attach + j/k + update + 过期"的版本吗？

---

你怀疑得对。4b 到底做了什么，为什么"看起来一样"——我拆开说。

## 4b 改了什么（不是没用，是"搬家"）

**4a 之前**：`PREV_BUFFER`/`CURR_BUFFER`/`CURSOR_POS` 是 `thread_local!` 单例。
**4a 之后**：它们是 `RenderSink` 结构体字段，`render_all` 收 `&mut RenderSink`。

**4b 之前**：`RenderSink` 是**具体结构体**，`render_all` 收 `&mut RenderSink`。
**4b 之后**：

- `RenderSink` 变成 **trait**
- `BasicSink` 是唯一实现（`#[derive(Default)] struct BasicSink { ... }`）
- `render_all` 收 `&mut dyn RenderSink`（**不认具体类型，只认 trait**）
- `prev_buffer` 改名 `last_sent`（语义：上次真正发出去的）
- `attach.rs` 的 `last_sent_show` 字段**删掉**，迁进 sink
- `send_frame` / `accept_pending` 加 `sink` 参数

## 为什么"测试结果一样"

**因为 4b 是"行为冻结"的重构，不是"改行为"。** 它把：

- 具体类型 → trait（为多投影、多 sink 实现铺路）
- `prev_buffer` → `last_sent`（语义更准，但单投影下值一样）
- `attach` 的 `last_sent_show` → sink（状态归位）

**这些改动的输出一个字节没变**，所以基线 `diff` 为空。**这正是重构该有的样子**——搬结构，不改行为。

## 但 4b 确实做了事，只是你看不见

**看得见的**：`render_all` 签名从 `&mut RenderSink` 变成 `&mut dyn RenderSink`。
**看不见的**：

- 4b 之后，**可以加第二个 sink 实现**（比如 `FrameSink`、`TtySink` 分开），`render_all` 不用改
- `last_sent` 语义明确——**下一步 4c/Phase 2 完整版**要把"diff 对 `last_sent` 算"落地，4b 是前置
- `attach` 不再持有 `last_sent_show`，**状态归位到 sink**，多投影时每个投影有自己的 sink

**4b 是"为下一步铺路"，本身不改行为。** 所以测试结果一样——**这是对的，不是"没做事"。**

## 你怎么确认 4b 真做了事

**看代码 diff**：

```bash
git diff HEAD~1 --stat
```

应该显示：

```
 src/attach.rs    | ...
 src/main.rs      | ...
 src/ui/mod.rs    | ...
 3 files changed
```

**看 `ui/mod.rs` 的 `RenderSink`**：

```bash
grep -n "pub trait RenderSink" src/ui/mod.rs
grep -n "struct BasicSink" src/ui/mod.rs
```

4a 时是 `pub struct RenderSink`，4b 后是 `pub trait RenderSink` + `pub struct BasicSink`。**结构变了。**

**看 `render_all` 签名**：

```bash
grep -n "pub fn render_all" src/ui/mod.rs
```

4a：`sink: &mut RenderSink`
4b：`sink: &mut dyn RenderSink`

**签名变了。**

## 一句话

**4b 把 `RenderSink` 从具体结构体变成 trait + `BasicSink`，`render_all` 收 `&mut dyn RenderSink`，`prev_buffer` 改名 `last_sent`，`attach` 的 `last_sent_show` 迁进 sink。这些是"结构搬家"，不改行为，所以基线 `diff` 为空——这是对的，不是"没做事"。4b 的价值在"为多 sink 实现铺路"，不在"改输出"。**

要我把 4a → 4b 的具体代码 diff 列出来（`RenderSink` 从 struct 到 trait 的变化），你对照看吗？

---
