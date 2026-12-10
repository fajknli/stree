# CODE_MAP.md — stree 渲染管线地图（Phase 2a 步骤 1）

> 基线：2026-12-10 收集包（含 @sync 修复后的 `src/`，31 文件）。
> 所有行号 `文件:行` 均以该基线为准。2a 动手前若代码再变，先重跑本文件的锚点核对。
>
> 本文件回答一件事：**"渲染结果写到哪"的单屏假设到底住在哪**——逐处钉到真实行号，
> 作为 Phase 2a（RenderSink / per-sink context 重构）的施工图。

---

## 0. 一页总览

```
前台主循环  main.rs:249-439          （行为冻结，不改）
daemon 循环 main.rs:548-657          （2a 关心的第二入口，结构须与前台逐行对应）
渲染心脏    ui/mod.rs:55  render_all （唯一渲染入口，sink 是泛型 W: Write）
缓冲区      ui/buffer.rs             Cell 网格 + diff_and_flush
三单例      ui/mod.rs:23-27          PREV_BUFFER / CURR_BUFFER / CURSOR_POS  ← 2a 要搬走的核心
装帧下发    attach.rs:286 send_frame （v1 同步写，无队列）
```

分层：`ui/`、`app/`、`layout/`、`protocol/`、`exec/`、`style/`、`tree/`、`ipc.rs`、`registry.rs`、
`signal.rs`、`runtime.rs`、`runner.rs` = CORE（不知道终端存在，除注明处）；
`main.rs` 的两个循环 + `attach.rs` = 输出侧/边界；`attach.rs` 下半（`run_attach_client` 起）= 客户端。

---

## 1. 帧路径（daemon 侧，每 16ms 一圈）

`run_daemon_loop`（main.rs:548-657），与前台循环逐行对应：

| 步 | 位置 | 做什么 |
| :-- | :-- | :-- |
| 1 | main.rs:579-582 | `attach.accept_pending()` 新投影接入 → `engine.prev_rects.clear()`（借 force_full 出整屏） |
| 2 | main.rs:584-589 | **【@sync 修复】** `attach.needs_full()`（= pending_full 未消费）→ 同样清 `prev_rects`。没有这步，@sync/重连贴的 FULL 标签里装的却是 diff 字节 → 投影花屏 |
| 3 | main.rs:590-600 | 投影 resize：更新 (columns,rows)，清 `window_rect_overrides` + `prev_rects`，`mark_all_dirty` |
| 4 | main.rs:605-617 | 布局：`precalculate_auto_sizes` → `calc_all_rects` → `update_view_rects`（渗漏 1/4 的写入口） |
| 5 | main.rs:620-624 | 上行键盘进 `handle_key_event`（位置与前台的 key_events 处理对应） |
| 6 | main.rs:626-632 | `client_detach_requested`（投影按 q / `__EXIT__`）→ `kick_client()`，daemon 存活 |
| 7 | main.rs:635-637 | `prev_rects.is_empty()` → 重算 `all_rects`（**prev_rects 第三重身份**，见 §4） |
| 8 | main.rs:645-651 | 组 `RenderCtx`（engine + style + TermSize）→ `render_all(&mut ctx, &all_rects, &mut frame_out)` |
| 9 | main.rs:654 | `attach.send_frame(&frame_out)` 装帧下发；无投影时内部直接返回（字节丢弃） |

`send_frame`（attach.rs:286-328）精确语义：

- 帧头 14 字节：`version(1) + type(1) + epoch(4 be) + seq(4 be) + len(4 be)`（attach.rs:308-315）。
- 空转帧过滤（attach.rs:290-293）：payload == `IDLE_PAYLOAD`（只有 SGR Reset + Hide）且上帧无光标 Show 且无 pending_full → 不发。
- `frame_type = pending_full ? FULL : DIFF`；**seq 在真正写出时自增**（attach.rs:316），pending_full 消费即清（attach.rs:317）。
- `write_all` 失败 → `drop_client()` 踢掉（attach.rs:320-323）——v1 的"踢"不是背压。
- `last_sent_show`（attach.rs:326-327）：探测 payload 是否含光标 Show 序列，供空转过滤用——这是"已发送状态"驻留在 attach 侧的唯一一处，2a 挪进 per-sink context。
- epoch 只在新投影接入（accept_pending）时 +1；@sync/resize **不** +1，只置 `pending_full`（PLAN §5.2 的目标语义与此有偏差，见 §6 勘误）。
- attach.rs:295-306：注释状态的丢帧测试钩子（每 5 个 DIFF 丢 1 个制造 seq 空洞），验收 `@sync` 自愈用，保持注释勿开启。

**已知标签语义边界**（v1 可接受，2a 显式化后顺带修掉）：resize 路径（main.rs:590-600）清了 `prev_rects` → 本帧 payload 是整屏字节，但没有置 `pending_full` → 贴的是 DIFF 标签。视觉效果正确（整屏字节自愈），仅标签名不副实。根因：**"这帧是不是全量"由两处状态拼出来**（attach 的 pending_full 决定标签、engine.prev_rects 是否为空决定 payload），靠 main.rs:587 的查询对齐。2a 的 per-sink `LAST_SENT` 会把这两个状态合并成一个。

---

## 2. render_all 内部（ui/mod.rs:55-210）

```
L59    force_full = engine.prev_rects.is_empty()     ← 全量判定锚在布局缓存上（§4）
L65-74 force_full: SGR Reset + Clear(All) + 所有 Graphic 视图标 graphic_dirty
L77    CURSOR_POS 清空
L79-86 从 thread_local 取 CURR_BUFFER；尺寸不符则重建
L93-94 可见窗口按 z_index 排序
L101-110 overlay 名重定向（渲染 A 层时实际画 B）
L127   primitives::draw_border
L131-146 按 Component 分派：Tree/View/StatusBar/Input
L149-159 last_error 写状态条
L162   clear_pending_graphics（Sixel 残留擦除）
L165-178 【双缓冲心脏】diff_and_flush(prev → out) 后 swap：prev←curr，curr←old_prev
L181-188 draw_pending_graphics 出图，帧尾把 Graphic 字节放回 v.content
L190-199 有 Input 聚焦 → Show + MoveTo(CURSOR_POS)；否则 Hide
L201-205 prev_rects 帧尾重建（布局缓存身份）
L206   dirty_components 清空
L208   out.flush()
```

组件渲染函数：

- `render_tree_comp` ui/mod.rs:226-239 —— **L234：`t.v_scroll = calc_scroll_offset(...)`，渲染期回写滚动状态**（渗漏 3）。
- `render_view_comp` ui/mod.rs:241-302 —— Text 路径 L283 读 `v.max_offset`（P2-2 修复后只读）；Graphic 路径 **L261 `mem::take(&mut v.content)`** 拿走内容出图、L184-188 帧尾放回（渗漏 6 的隐形契约：渲染期间 `v.content` 是 `Empty`）。
- StatusBar/Input：ui/mod.rs:304-331（无状态回写，干净）。

`Buffer::diff_and_flush`（ui/buffer.rs:70-151）：

- L77 帧头强制 SGR Reset（防上一帧尾状态污染）；
- L86-118 宽字符右半列只同步 SGR 不打印；
- **L120-147 逐格 diff：每个变化格独立 `MoveTo` + SGR + 字符，无横向 run 合并** —— 这是 diff 帧偏大（3-4KB/按键）的直接原因之一，2a 不修（行为不变红线），但它是 Phase 2 完整版"合帧/diff 粒度"的既知优化点。
- SGR 状态机（last_fg/last_bg/last_bold，buffer.rs:71-73）是 diff_and_flush 的**局部变量**，每帧从头——好消息：不存在跨帧 SGR 状态要搬，2a 迁移时此项零成本。

---

## 3. 单例与六处渗漏（2a 施工清单）

| # | 位置 | 现状 | 2a 动作 |
| :-- | :-- | :-- | :-- |
| S0 | ui/mod.rs:23-27 | `PREV_BUFFER` / `CURR_BUFFER` / `CURSOR_POS` 三个 thread_local 单例 | 挪进 sink 持有的 `RenderContext`（buffer 对、尺寸、`LAST_SENT`、光标）；`render_all` 改收 `&mut dyn RenderSink` |
| S0b | ui/renderer.rs:72 | `WindowRenderer::show_cursor` 写 `CURSOR_POS` 单例 | 随 S0 改为写 context |
| 1 | app/mod.rs:768-785 `update_view_rects`（写 L777-782）+ 调用点 main.rs:303/617 | 每帧把 `v.max_offset / rect_width / rect_height` 按"当前屏"写回 `ViewState`（view.rs:22-24） | `max_offset` 改为渲染/输入时由 `(总行数, content_h)` 现算；`rect_*` 只读化或按 sink 拆 |
| 2 | app/data_loader.rs:30,47,163（缓存键）；L34-35（模板参量取 `v.rect_width/height`） | 预览命令缓存键只有 `cached_entity_id`（view.rs:21），无尺寸维 | 加尺寸维到缓存键（多尺寸投影触发时做；先记账） |
| 3 | ui/mod.rs:234 | `render_tree_comp` 渲染期回写 `t.v_scroll`（字段在 app/tree.rs:23） | 回写移到导航/事件侧（app/navigation.rs:441-449 本来就是写侧）；渲染只读 |
| 4 | app/mod.rs:793-823 `precalculate_auto_sizes` + 字段 app/mod.rs:199 | `auto_overrides` 按"某一屏"的 term_height 每帧重算 | per-sink 或参数化（渲染目标尺寸进 ctx） |
| 5 | app/mod.rs:211-212 `prev_rects` / `dirty_components`；mark_dirty L571-580、mark_all_dirty L582-586、清空点 main.rs:265/581/588/597、app/mod.rs:662、帧尾重建 ui/mod.rs:201-206 | 全局脏标记 + 布局缓存（见 §4 三重身份） | 拆成：布局重算信号（bool）+ per-sink 发送状态 + 脏标记按 sink |
| 6 | ui/mod.rs:261（take）+ L184-188（放回） | Graphic 字节渲染期借道 `v.content`，帧尾放回，隐形契约 | 显式"渲染期暂存"参数传递，不借组件字段 |

---

## 4. prev_rects 的三重身份（本图新发现，PLAN 未记载）

`prev_rects: HashMap<String, WindowRect>`（app/mod.rs:211）目前同时承担：

1. **布局缓存**：帧尾重建（ui/mod.rs:201-205），记录上次各窗口矩形；
2. **force_full 触发器**：`render_all` 以 `prev_rects.is_empty()` 判定全量（ui/mod.rs:59）——@sync 修复（main.rs:587-589）、新投影接入（main.rs:581）、resize（main.rs:597）、图层显隐（app/mod.rs:662）全部借道于此；
3. **"布局需重算"信号**：主循环渲染前 `if engine.prev_rects.is_empty() { all_rects = calc_all_rects(...) }`（main.rs:424 前台 / main.rs:635 daemon）——事件处理器清 prev_rects 就等于请求重算布局。

三重身份互为副作用：任何一处清空都会同时触发另外两重行为。单投影下恰好都正确；
多投影下"哪个投影需要全量"与"全局布局要不要重算"必须分开——这就是 2a 拆它的理由。
**2a 的最小拆法**：`needs_relayout: bool`（第 3 重）+ per-sink `last_sent: Option<Buffer>`（第 1/2 重随 S0 进 context），prev_rects 本名可退役。

---

## 5. 对账确认（截至本基线）

- CLI（main.rs:98 起）：`stree` / `--daemon <key>` / `attach <key>` / `ls` / `kill <key>` / `update <target> --key <key>`。**无 `--json`、无 `--name`**——PLAN §6 标记正确。
- 退出语义 v2.1 全部在位：`__EXIT__`→kick（main.rs:626-632）；`daemon_shutdown` 统一收口（main.rs:668-673，unlink IPC socket + attach cleanup + 注册表注销）。
- PLAN §8 七条已知限制逐条核实**全部仍成立**（背压踢连接 attach.rs:320-323；diff 单格 MoveTo buffer.rs:120-147；上行仅 Key/Resize/Sync；单 client；无 hello；ls --json；--key）。
- @sync 修复（attach.rs:333-335 `needs_full` + main.rs:584-589）与 PLAN §5.1 边界注记（"diff 底图必须是上次真正发出的 buffer"）自洽，是 v1 正确补丁，保留。
- 代码小瑕疵（无害，顺手时可清）：app/mod.rs:802-804 注释整段重复两遍。

## 6. PLAN.md 勘误（3 处，改文档不改代码）

1. §5 标题重复：`## 5. 协议设计（目标 vs v1 实际）` 下紧跟又一个 `## 5. 协议设计`，删一行。
2. 修订记录"新增 §5.6 thin vs thick 评估"——实际是 **§5.8**（§5.6 现在是"终端模式归投影"）。
3. §2 词汇表 epoch："每次发全量帧 +1" 与 v1 实际不符——**v1 只在新投影 attach 时 +1**；@sync/resize 只置 pending_full、同 epoch 发 Full（attach.rs accept_pending / send_frame）。§5.2 目标语义（resize/sync/溢出也 +1）是 Phase 2 完整版的账。
