# stree 下一步执行清单

> 回答两个问题：结构要不要先改？下一步具体做什么？
> 依据：`stree_源码解剖.md`（28 文件全读）+ `plan_v3_对照源码审查.md`（计划逐条对账）。

---

## 0. 直接回答

**结构不用先改。** 计划里最容易被误读的就是这一点：

- 第一段活（Phase 0/1：`--daemon X` + 注册表 + `@ping`）是**纯增量**——新增参数、新增循环变体、新增一个注册表文件。渲染管线一行不动，CORE 一行不动。
- 2a 结构手术（RenderSink + per-sink context + 剥离屏幕状态）**只是 attach 的门票，不是 daemon 的门票**。daemon 不渲染到远端，现有 `render_all(&mut ctx, &all_rects, &mut out)` 直写 stdout 完全够用。

所以下一步不是"改结构"，是**开 daemon**。结构手术排在 attach 开工前那一周做，口子已确认现成（`ui::render_all` 的输出参数本来就是泛型 `&mut W`），2-3 天收工。

---

## 1. 执行顺序总表

| 步 | 内容 | 动什么文件 | 性质 | 量 |
| :-- | :--- | :--- | :--- | :-- |
| 0 | 计划文本修正（6 处最小 diff） | plan2.md | 纸面 | 半天 |
| 1 | daemon 基础（Phase 1） | main.rs、app/data_loader.rs、新增 registry | 纯增量 | 2-3 天 |
| 2 | 2a 结构手术（唯一一次） | ui/mod.rs、ui/buffer.rs、app/mod.rs、ui/renderer.rs | 重构 | 2-3 天 |
| 3 | attach + 帧协议（Phase 2） | 新文件为主（daemon front / attach front） | 新增 | 3-5 天 |
| 4 | 多投影尾巴（Phase 3） | 缓存键 / overrides 按尺寸拆 | 增量 | 2-3 天 |
| 5 | 总验收 | 脚本 | — | 1 天 |

**gate：** 步 1 完成即可上线用（`--daemon X` + `stree ls` + `@exit` 远程退出已经是可交付状态）；步 2 不做完不许开步 3。

---

## 2. Step 0：计划文本 6 处修正

照 `plan_v3_对照源码审查.md` §6 原样落笔：

1. §4.5"真重构"定义扩为两句：per-sink context + 剥离组件里的屏幕相关状态（6 处清单）。
2. Phase 1 步骤加：`--daemon` 分支跳过 stdin 数据集读取。
3. Phase 1 步骤改：主循环为 daemon 专用变体（不含 crossterm 事件源），复用 Engine 全部公开方法。
4. Phase 2 前置加：v1 首个 attach 的 viewport 尺寸决定 `{width}/{height}` 与 View 命令缓存；多尺寸第二投影 = Phase 3 尾巴。
5. §1 架构图注：图示为终态，v1 单投影。
6. "8 信号池"改"信号池（SIGUSR1/SIGINT，可扩）"——代码里 `signal.rs` 实际只挂了这两个。

---

## 3. Step 1：daemon 基础（现在就开工这段）

逐点钉到代码位置：

**3.1 `--daemon <key>` + re-exec setsid**
- 位置：`main.rs:23-70`（`Cli` 结构体）+ `main.rs:77`（`main` 入口分流）。
- 父进程 fork → setsid → re-exec 自身带 `--daemon`，父进程透传子进程退出码（`echo $?` 语义要明确）。

**3.2 跳过 stdin**
- 位置：`main.rs:110-117`。`nohup stree --daemon X` / ssh 无终端 / 管道未关闭的父进程，会永久阻塞在 `read_to_string`。
- daemon 分支直接用空 `Dataset`。`--tree "Name:cmd"` 的 source_cmd 照旧同步执行（`app/mod.rs:329` 附近，与前台行为一致），验收脚本用 `timeout` 包住数据命令即可，不做 lazy。

**3.3 daemon 主循环变体（这是 Phase 1 的真实工作量）**
- 抄 `main.rs:159-365` 的骨架，去掉两处，保留其余：
  - **去掉** `main.rs:162` 的 `crossterm::terminal::size()`——无 TTY 时 fd 无效。尺寸改为引擎内默认值（80x24），attach 上来后由投影上报覆盖。
  - **去掉** `main.rs:224` 的 `event::poll`——无键盘源（attach 之前事件只来自 IPC）。
- **保留**：`signal::check_and_clear_quit/reload`、`ipc_server.try_accept_and_process`（main.rs:185）、`drain_async_channels`、`precalculate_auto_sizes` → `calc_all_rects` → `flush_pending_updates` → `process_async_view_updates` → `render_all` → `out.flush()`。
- 约 100-150 行新函数（如 `daemon_main_loop`），前台循环冻结不动。`Engine::handle_key_event` 是纯函数（吃 `KeyEvent`），留给 attach 路径，不用动。

**3.4 `@ping`**
- 位置：`app/data_loader.rs:177` `handle_system_command`，match 里已有 `@exit`（L179）/`@layout-reset`（L183）/`@layout-show`/`@select`/`@title`/`@set-var`。加一个 `"@ping" => return true` 分支，3 行。

**3.5 注册表（JSON Lines + flock）**
- **顺序陷阱**：`main.rs:94` `IpcServer::new` 先于 `main.rs:136` `Engine::new`——socket 先存在，引擎后就绪（source_cmd 慢时尤其明显）。注册条目必须在 `Engine::new` 完成**之后**写入，否则会出现"ping 得通但引擎还没初始化"的窗口。
- 注册表条目：key、pid、sock 路径、attach sock 路径（预留）、启动时间。`sock` 字段兼容现有 `/tmp/stree_<pid>.sock` 路径，IPC 帧格式与路径一个字节不动。

**3.6 `stree ls`**
- 位置：`main.rs:73` `Commands` 枚举目前只有 `Update`。加 `Ls`（读注册表 → 逐条 ping → 标 STALE）。

**验收**：计划 Phase 0/1 脚本 + 审查 §5 的 4 处修正——探活注释（没声明 statusbar 时 `echo ping | stree update -d notes Status` 回 OK 只证明 socket 活着）、`kill -9` 后 STALE 显示、statusbar 参数先 grep（不放 `{stree_pid}`/`{stree_ipc_sock}`）、父进程退出码透传。

---

## 4. Step 2：2a 结构手术（唯一一次，attach 开工前做）

口子已确认现成，纪律照计划：挪不删、开接口不开 if、二进制不拆。

1. **RenderSink trait**：落点就是 `ui::render_all` 的 `out: &mut W`——把 `W: Write` 收敛成显式 sink trait。`TtySink = BufWriter<Stdout>`，`FrameSink = Vec<u8>`。
2. **per-sink context**：`ui/mod.rs:24-28` 的 thread_local（`PREV_BUFFER`/`CURR_BUFFER`/`CURSOR_POS`）挪进 `RenderContext` 结构体（buffer 对 + LAST_SENT + 已发送 SGR/光标状态 + 尺寸 + 能力）。前台持一个，未来每个投影各持一个。
3. **剥离屏幕相关状态**（6 处，这是计划没看到的真病根，审查 §2 原表）：
   - `ViewState.rect_width/rect_height/max_offset` —— 改只读或按 sink；
   - `data_loader::broadcast_selection_changed` 预览命令缓存键只有 entity id —— 按 (id, w, h)；
   - `ui::render_tree_comp` 渲染期回写 `t.v_scroll` —— 改只读；
   - `Engine::precalculate_auto_sizes` → `auto_overrides` —— 按尺寸类；
   - `Engine::prev_rects` / `dirty_components` 全局脏标记 —— v1 单投影无感，先文档化语义，多投影时按 sink 拆；
   - `render_view_comp` 的 `mem::take(Graphic)` + 帧尾放回 —— 隐形契约写进代码注释（保序渲染恰好兼容，但必须钉死）。
4. **验收**：改前后前台渲染输出**字节级 diff 为空**；手动起两个不同尺寸投影冒烟（哪怕手工拼接）。

---

## 5. Step 3：attach + 帧（Phase 2）

- 帧协议（`version,type,epoch,seq,len`）直接落在 `Buffer::diff_and_flush` 上：FrameSink 持自己的 LAST_SENT，diff(prev=LAST_SENT, curr) 出 ANSI 字节 → 帧。已发送终端状态 = prev buffer + last_fg/last_bg/last_bold，机制现成。
- 背压：有界队列 + 写线程 + needs-full 全量帧。
- 终端模式归投影：attach 进程管 raw mode / alternate screen / 鼠标捕获 / 键盘解析；键盘 → 上行**新消息类型**（现有 IPC 帧只承载 update/系统命令，attach 用独立 `$base/X.attach.sock`，不污染旧协议）。
- daemon 主循环把 attach socket accept 加进轮询集合。

---

## 6. Step 4：多投影尾巴（Phase 3）

view 命令按 (id, w, h) 缓存、`auto_overrides` 按尺寸类、`prev_rects`/`dirty_components` 按 sink 拆。v1 单投影期间这些全部不做，只留 TODO 注释。

---

## 7. 全程不要做

- 不动 layout/AST 求值、拖拽手术、异步 View 管线、IPC 帧格式与 `/tmp/stree_<pid>.sock` 路径。
- 不拆二进制，前台 front 与 daemon front 同一 `stree`。
- 不在本线修解剖文档 21 条问题清单里的正交项（stderr 8KB 死锁、搜索高亮空实现、无 `[Target]` 的 Input 失效等）——另开线，别让重构 PR 混进功能 PR。

---

## 8. 一句话

下一步 = Step 0 半天改文本 + Step 1 三天开 daemon。结构手术是第 2 步不是第 1 步，而且只此一刀。
