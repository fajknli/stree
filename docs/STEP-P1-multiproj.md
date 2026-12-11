# STEP P1 — 多投影最小可用（Phase 2 第一步）

> 基线：用户 P0 后树（ui 两文件核版一致，buffer.rs 仅末尾空行伪影）。
> 验收：单投影渲染输出逐字节不变（达成）；第二客户端起可用；协议零改动。

## 1. 本轮抓到并修掉的 bug（按"有 bug 停计划先修"条款记录）

**实现回归**：初版把引擎状态维护（flush_pending/initialize/expire）和渲染整体放进"逐 sink 段"，无客户端时循环体为空——**v1 每 tick 都渲染**（帧落盘、pending 消化、视图命令调度不因无投影而停），基线 7 场景 dump 全部消失，IPC @update 在无投影时也会滞留。
**修复**：管线提取为 `daemon_sink_pass()`，无会话时以 void sink（id=0，`BasicSink::default()`）跑同一管线——v1 单 sink 语义的直接继承者；首端接入恰好同键 id=0，per-sink 演示态无缝续用。修复后基线逐字节恢复。
（另有沙箱事故一笔带过：回收把 cargo/rustc 二进制削掉了，重装 minimal 工具链恢复，构建产物与缓存无损失。）

## 2. 手术（7 hunks / 3 文件）

**attach.rs — AttachServer 多槽位化**：
- `client/read_acc/epoch/seq/pending_full` 单例字段下沉为 `ClientSession`（流+帧序+该端上报尺寸 80x24 起）；`clients: BTreeMap<u64, ClientSession>`，`next_sink_id` 单调不回收（陈旧 per-sink 态不串会话），`next_epoch` 沿用 v1 计数（首个接入 = 1，帧字节不变）
- `accept_pending() -> Vec<u64>`：MAX_SINKS=8 内全收，超限走既有 REJECT 帧（文案更新），**协议零改动，v1 客户端连 v2 daemon 兼容**
- `drain_upstream() -> Vec<UpEvent>`：`Upstream(sink_id, UpMsg)` 归集 + `Disconnected(sink_id)` 上报；resize 落会话尺寸
- `send_frame(sink_id, payload, sink)`：take/回插模式，写失败就地移除会话；空转帧过滤 / FULL 标签 / last_sent_show 逻辑逐行保留
- `kick(sink_id)`（__EXIT__ 只断该端）、`session_size`、`needs_full(sink_id)`、`sink_ids()`、`cleanup`（BTreeMap 无 stable drain → mem::take）

**main.rs — daemon 循环"共享段 + 逐 sink 段"重排**：
- 共享段：signal / IPC / async drain / accept（每端建 `BasicSink::with_sink_id` + needs_relayout）/ 断开清 sink / 共享维度同步（跟随最小 id 会话，v1 = 唯一客户端上报值 ✓）
- **relayout 快照折算**：`render_all` 尾部清 `needs_relayout`，多端时后渲染的端会漏 force_full——快照 `relayout_tick` 累积（含各端 resize/@sync/按键置位），逐端渲染前恢复，单投影逐字节等价
- 逐 sink 段 = `daemon_sink_pass()`：上行分发 → 布局@端尺寸 → 键盘 → detach（只踢来源端）→ 状态维护（take 语义共享副作用只发生一次）→ per-sink 渲染下发
- 无会话 → void sink 跑同一管线（§1 的修复）

**ui/mod.rs**：`BasicSink::with_sink_id(id)` 构造器（前台与首投影仍 `default()`，id=0 兼容 v1 字节流）。

## 3. 验证记录（沙箱）

36/36 测试；基线 7 场景（daemon 无投影空转渲染）与 S4 后基线**逐字节相等**——void 管线保证单投影/无投影行为零变化；补丁 7 hunks / 3 文件（main.rs / attach.rs / ui/mod.rs）dry-run 通过且往返逐字节一致。
多端冒烟（沙箱无 TTY，需你机上手测，见 §4）。

## 4. 用户机操作

```bash
cd ~/projects/mine/rust/stree
patch -p1 --dry-run < stree-2a-stepP1-multiproj.patch   # 3 文件应全过
patch -p1 < stree-2a-stepP1-multiproj.patch
./set.sh && cargo test          # 应 36/36
bash baseline_2a.sh /tmp/postP1 && diff -r docs/2a-baseline /tmp/postP1 && echo "★ 单投影不变"

# P1 冒烟（人工，2 分钟）：
# 1) 起 daemon：stree <key> ...
# 2) 终端 A：stree attach <key>
# 3) 终端 B：stree attach <key>      ← v1 会拒绝，现在应同时显示
# 4) A 里滚动某 Tree → B 不受扰（per-sink 滚动）；B 里滚动另一视图 → A 不受扰
# 5) 把 B 窗口拉小 → 只有 B 重排（自己的布局/尺寸），A 保持原尺寸
# 6) A 按 q → 只 A 断开，B 画面保持；重连 A → Full 帧重新对齐
# 7) 第 9 个连接 → 显示 "too many attached projections (max 8)"
```

## 5. P2 预告

P2 = per-sink 布局缓存（`all_rects`/`view_rects_info` 惰性重算，N 端 tick 成本从 N×布局降为 dirty 才算）+ 多端 tick 帧落盘去交织。改动面预计 main.rs + app/mod.rs，沙箱均有 P1 后版本。

## 6. 下次需要的文件

**无需新文件**——P2 改动面（main.rs / app/mod.rs）沙箱已是 P1 后当前版，且与你应用 P1 补丁后的树逐字节一致（往返已验证）。下次只需：应用 P1 → 三闸门 + §4 冒烟结果贴回来即可。
