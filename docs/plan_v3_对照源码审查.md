# plan2.md（v3）对照 stree 源码的审查

> 结论先行：**方向 ok，阶段划分 ok，纪律 ok，可以按这个计划走。**
> 但计划自己承认"没读过源码"（§4.2）。我读过了。下面是逐条对账：猜对的、低估的、没看到的。

---

## 1. 计划猜对的（源码验证）

| 计划假设 | 源码事实 | 判定 |
| :--- | :--- | :--- |
| CURR/PREV_BUFFER 是"进程级单例"，单屏假设 | `ui/mod.rs` 顶部 `thread_local! { PREV_BUFFER, CURR_BUFFER, CURSOR_POS }`，整条渲染链只有一份 | 对，且比想的更干净——只集中在 ui 模块内部 |
| 渲染结果"直写 TTY"在渲染循环尾部 | `ui::render_all(ctx, all_rects, out: &mut W)` 已经是**泛型输出** | 对，而且 **RenderSink 的口子已经半存在**：把 `&mut W` 换成 sink trait，TtySink 抽取比 §4.5 预期轻松 |
| diff 本来要写 TTY 的字节可以改写 socket | `Buffer::diff_and_flush(prev, out)` 逐格 diff + 内部维护 last_fg/last_bg/last_bold | 对。这三个局部变量 + prev buffer 就是计划说的"已发送终端状态"，FrameSink 直接复用此函数对 last_sent 算 diff 即可 |
| `@` 脚本继承 `STREE_SOCK` 指向 daemon 自己 | `main.rs` 启动即 `set_var("STREE_SOCK", socket_path)`，子进程默认继承 | 对，Phase 1 第 4 步是免费的 |
| 渲染代码"挪不删"可行 | 渲染全部收口在 `ui::render_all` 一个函数，业务只通过 `RenderCtx` 进来 | 对，"挪不删"纪律可执行 |
| daemon 下 `{width}/{height}` 无定义 | `ViewState.rect_width/rect_height` 初始为 0，来自终端尺寸 | 对，lazy 拍板项正确 |
| epoch/seq/背压与现有管线兼容 | diff 输入只有 (curr, prev) 两个 buffer，无其他隐藏状态 | 对，§5 协议能直接落在 `Buffer::diff_and_flush` 上 |

---

## 2. 计划低估的：2a 的真实范围

计划把 2a 定义为"CURR/PREV 单例挪进 per-sink context"。**这只对了一半。**
真正的病根是：**屏幕相关状态渗进了 CORE**。单屏假设不止活在 ui 模块，还活在组件状态里：

| 位置 | 问题 | 多投影后果 |
| :--- | :--- | :--- |
| `ViewState.rect_width / rect_height / max_offset` | 存在 CORE 组件里，由 `update_view_rects` 每帧回写 | 80x24 和 200x60 互相覆盖；`{width}/{height}` 占位符取值错乱 |
| `data_loader::broadcast_selection_changed` | 用 `v.rect_width/rect_height` 拼预览命令，**命令执行一次、缓存键只有 entity id**（`cached_entity_id`） | 第二个不同尺寸投影拿不到按自己尺寸生成的预览。要么按 (id, w, h) 缓存，要么 v1 明确"首个 attach 尺寸定全局"，把多尺寸列入 Phase 3 尾巴 |
| `ui::render_tree_comp`：`t.v_scroll = calc_scroll_offset(...)` | **渲染过程回写 CORE**（滚动位置） | 两个投影尺寸不同，A 渲染会改 B 的滚动基准 |
| `Engine::precalculate_auto_sizes` → `auto_overrides` | Auto 高度按"某一屏"算 | 多尺寸 = 每尺寸一份 override，或按尺寸类 |
| `Engine::prev_rects` / `dirty_components` | 全局"这帧谁脏、谁要全量重绘" | 多 sink 时"脏被谁消费"语义崩溃；v1 单投影无感，多投影要按 sink 拆 |
| `render_view_comp` 的 `mem::take(Graphic)` | 渲染时把 4MB 图片**移出** `View.content`，帧尾再放回 | 同一帧渲染第二个 sink 时拿到的是 Empty。单投影没问题，双投影必炸。改 `&bytes` 或逐 sink 渲染（当前结构是逐 sink 顺序渲染，帧尾统一恢复，恰好兼容，但这是个隐形契约，必须写进 CODE_MAP） |

**修正建议：** §4.5 的"唯一的真重构"改成两句话——
1. per-sink context（buffer 对、尺寸、能力、LAST_SENT、已发送 SGR/光标）；
2. **把"屏幕相关状态"从组件状态里剥离或改为只读**（上表 6 处）。
工作量估计不变（2-3 天仍够，因为口子现成），但验收清单要加：多尺寸双投影冒烟（哪怕手动）。

---

## 3. 计划没看到的 5 个地雷

1. **daemon 主循环不能复用 `main.rs` 的循环。**
   计划说"保留引擎事件循环"，但那个循环长在 `main.rs` 里，混着 `crossterm::event::poll/read`、终端尺寸获取、alternate screen 管理。无 TTY 时 crossterm 事件源在 EOF/fd 无效下会空转。Phase 1 的真实工作量 = **重写一个 daemon 变体主循环**（signal 检查 + IPC accept + drain 通道 + flush pending + metrics，无 event::poll）。`Engine::handle_key_event` 等本身是纯函数（吃 `KeyEvent`），留给 attach 路径，不用动。

2. **启动读 stdin 会挂死 daemon。**
   `main.rs` 开头：stdin 非 TTY 时 `read_to_string` 读到 EOF。`nohup stree --daemon X` / ssh 无终端 / 管道未关闭的父进程 → 永久阻塞在读 stdin。`--daemon` 分支必须**显式跳过 stdin 读取**（反正 `--tree` source_cmd 会覆盖数据集）。这条要进 Phase 1 步骤清单。

3. **静态拒绝阻塞绑定的实际收益很小。**
   非静默绑定只有两个触发点：键盘（`event_handler` → `runner::execute_binding`）和 Input 提交（`overlay::submit_input` → 同上）。daemon 无键盘、无浮层，**这些路径天然不可达**；信号绑定（select/load/blur）在 `emit` 里永远是后台线程静默执行。所以"启动即拒"是廉价卫生措施（扫 `BindConfig` 里 `!is_silent` 的 key 绑定 + input `on_submit`），照做无妨，但别指望它防真事故——真事故路径是 stdin 挂死和 IPC 死锁，计划已覆盖后者。

4. **文档-代码漂移："8 信号池"。**
   代码里 `signal::init_signal_handler` 只挂了 `SIGUSR1`（重载）+ `SIGINT`（退出）两个。计划的"8 信号池"来自 CLI.md 的描述。不影响架构，但 Phase 1 验收前先把文档对齐，否则做的人会去找不存在的池。

5. **§1 架构图与 v1 承诺矛盾。**
   图里画了 80x24 和 200x60 两个投影同时在线，而 Phase 2 红线是"单投影起步"。多尺寸并发 = 多次渲染 pass + §2 里那 6 处状态拆分，是 Phase 3 的事。图不改，做的人会在 v1 就去趟这摊水。

---

## 4. CODE_MAP（计划欠的那一步，现在补上）

把 §4.2 的职责示意钉到真实文件：

| 职责 | 真实位置 | 动作 |
| :--- | :--- | :--- |
| 树模型 / 数据源 / 布局 / @脚本 / IPC / 信号 | `app/`、`tree/`、`protocol/`、`layout/`、`ipc.rs`、`signal.rs`、`config/`、`style/`、`search/`、`exec/`、`runner.rs` | CORE，不动 |
| cell buffer + 双缓冲 diff | `ui/buffer.rs`（`Buffer`、`diff_and_flush`）；单例在 `ui/mod.rs:24-28`（thread_local） | 挪进 sink context |
| 渲染编排（唯一的出口） | `ui/mod.rs::render_all`（签名已泛型 `out: &mut W`） | 抽 RenderSink trait 的落点 |
| 窗口级渲染 / SGR 内联解析 | `ui/renderer.rs`（`WindowRenderer`） | 随 context 走 |
| 边框 / 裁剪 / 树行绘制 | `ui/primitives.rs`、`ui/tree_view.rs` | 不动 |
| TTY 管理（进退 alternate screen、鼠标捕获、raw mode） | `main.rs:145-148` + `runner.rs::execute_binding` 的挂起恢复 | TtySink / 前台 front |
| 键鼠事件源 + OSC 过滤状态机 | `main.rs:224-326` | 前台 front 专用；daemon 循环不含 |
| 帧编码 / 投影队列 / 注册表 / attach | 不存在 | daemon front + attach front，新增 |
| 渲染期回写 CORE 的点（2a 必须处理） | `ui/mod.rs::render_tree_comp`（v_scroll）、`app/mod.rs::update_view_rects`、`app/mod.rs::precalculate_auto_sizes` | 改只读或按 sink 拆 |
| 图片移出契约（2a 必须文档化） | `ui/mod.rs::render_view_comp` 的 `mem::take` + 帧尾恢复 | 保序渲染或改借用 |

主循环分工：前台 = 现有 `main.rs` 循环冻结；daemon = 新循环（约 100-150 行，全部调用现有 Engine 方法）。

---

## 5. 验收脚本的小修

1. **Phase 0/1 的 `echo ping | stree update -d notes Status`**：该实例没声明 statusbar，`handle_ipc_update` 找不到组件直接忽略（仍回 OK）。探活目的达到了，但建议验收注释写明"这里只验 socket 活着，不验 statusbar"，否则做的人会以为推送失败了。
2. **Phase 1 存活验收**：`tmux kill-session` 发 SIGHUP——re-exec + setsid 正是为此设计的，链路成立。但补一条 `kill -9` 后 `stree ls` 显示 STALE 的验收（ping 判定路径目前无任何覆盖）。
3. **Phase 2 diff 验收**：`capture-pane -p` 不比颜色。两边状态栏若用了 `{stree_ipc_sock}`（含 PID）必然不等。计划的"状态栏不要放 pid/socket 占位符"已经预见了，建议升格为验收前置检查（grep 一下 `--statusbar` 参数）。
4. **`--daemon bad --on "enter=cat"`**：经 re-exec 后父进程要透传子进程退出码；计划写了"父进程失败时非零退出"，补一句"退出码 = 子进程退出码"，验收 `echo $?` 才有明确语义。

---

## 6. 建议对计划做的 6 处修改（最小 diff）

1. §4.5：真重构 = per-sink context + **剥离组件里的屏幕相关状态**（6 处清单见上），"唯一伤筋动骨"的定性保留。
2. Phase 1 步骤加一条："`--daemon` 跳过 stdin 数据集读取"。
3. Phase 1 步骤改一条："主循环为 daemon 专用变体（不含 crossterm 事件源），复用 Engine 全部公开方法"。
4. Phase 2 前置加一条："v1 明确首个 attach 的 viewport 尺寸决定 `{width}/{height}` 与 View 命令缓存；不同尺寸第二投影 = Phase 3 尾巴项（现表已有 resize 增量，加 'view 命令按尺寸缓存' 一行）"。
5. §1 图注加一行："图示为终态；v1 单投影，多尺寸见 Phase 3"。
6. 术语对齐：全文"8 信号池"改"信号池（SIGUSR1/SIGINT，可扩）"。

---

## 7. 总评

这份 v3 在没读源码的情况下，把架构猜到了 9 成准：单例 buffer 的位置、"挪不删"的可行性、diff 字节可复用、STREE_SOCK 继承、lazy 预览，全部与代码吻合。协议层（epoch/seq/背压/终端模式归投影）与现有 `Buffer::diff_and_flush` 的状态跟踪模型严丝合缝。

真正的偏差只有一个方向：**它以为单屏假设只住在 ui 模块，实际上也住在组件状态里**。把 §4.5 扩成上面 6 处清单，2a 就没有暗礁了。其余是措辞和验收脚本的精度问题。

按 §2 的 gate 走：两个真实需求都有 → 先 Phase 0/1（纯增量、低风险、直接主干），attach 解锁纪律照旧。计划本身不需要推翻。
