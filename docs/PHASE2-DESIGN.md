# Phase 2 设计 — 多投影（多客户端 attach）· P0 设计定稿

> 输入：IPC 面 6 文件（attach/ipc/protocol/registry/runner/runtime，与沙箱逐字节一致）+ main.rs daemon 循环 + ui 接缝现状。
> 结论：**引擎侧接缝已全部就绪**（S6 + 4b 的远见），Phase 2 主体是 attach.rs 多槽位化 + daemon 循环逐 sink 重排。协议零改动，v1 客户端连 v2 daemon 天然兼容。

## 1. 现状架构（读码实证）

```
                      ┌─ registry.jsonl (flock) ── stree ls / lookup_alive
 stree update ──IPC──▶│
 (ipc.rs, @update/@ping/@exit)              ┌── engine（数据/树/焦点/选中：共享单例）
                      ▼                     │
              main.rs run_daemon_loop ══════╣
                      │   每 tick（16ms）：  │── per-sink 视口态：S6 sink_view_states
                      │ ① ipc accept/处理    │   (active_sink: u64 帧起点声明)
                      │ ② async drain        │
                      │ ③ attach accept ×1   │── 渲染态：RenderSink trait（4b 迁入）
                      │ ④ drain_upstream     │   BasicSink { curr_buffer, last_sent,
                      │ ⑤ 布局@term尺寸      │     last_sent_show, term_size, cursor }
                      │ ⑥ keys → engine      │
                      │ ⑦ render_all(sink)   │── 下行帧：[ver][type][epoch][seq][len]+ANSI
                      │ ⑧ attach.send_frame  │   type 1=Full 2=Diff 3=Reject
                      └──────────────────────┘── 上行：1=Key 2=Resize 3=@sync（断号自愈）
```

**已就绪的接缝（不用再挖）**：
- `Engine.active_sink: u64`（mod.rs:231），`render_all` 入口逐 sink 声明（ui/mod.rs:120）——S6 的 per-sink 滚动/矩形自动落对投影
- `RenderSink` 已内含每 sink 双缓冲与发送态（4b 步骤）——N 个 `BasicSink` 实例即 N 份渲染状态
- attach 客户端按 (epoch, seq) 对齐——epoch 本就是"每次接入"语义，多会话各自独立编号即可
- 帧协议与上行协议完全不用动

**单投影残留（Phase 2 要拆的）**：
1. `AttachServer.client: Option<UnixStream>` 单槽位，多余连接直接 REJECT
2. daemon 循环 `columns/rows` 循环级变量、布局每 tick 只算一次、`BasicSink` 只有一个
3. `drain_upstream` / `send_frame` / `kick_client` 都绑定"那一个"客户端
4. `client_detach_requested`（__EXIT__）全局一充，多会话时无法定位是哪个投影按的 q

## 2. 会话模型拍板：screen -x 共享会话

多投影 = 多个终端**共同观看同一个会话**，与 tmux/screen 的共享会话同型：

| 状态 | 归属 | 理由 |
| :-- | :-- | :-- |
| 数据集/树结构/展开/标记/焦点/选中/overlay/状态栏消息 | **共享**（引擎单例） | 一处输入，处处可见——协作观看的语义 |
| 终端尺寸/布局矩形/双缓冲/滚动/视图 rect/光标 | **独立**（per-sink，S6+4b 已就绪） | 各终端尺寸不同、各自滚动互不打架 |
| focus/选中 per-sink（独立光标） | **Phase 3** | 需要把 focus.current 与 tree.selected 迁 per-sink，是引擎大手术，另立项 |

共享副作用只发生一次（pending 信号 take 语义天然正确）；视口副作用逐 sink（active_sink 声明已保证）。

## 3. P 系列步计划（每步过三闸门：36 测试 + 基线逐字节 + 补丁往返）

- **P1 多投影最小可用**：AttachServer 多槽位（`HashMap<u64, ClientSession>`）+ daemon 循环"共享段 + 逐 sink 段"重排 + per-sink 尺寸/布局/渲染/下发。单客户端行为与 v1 逐字节一致，第二客户端起可用。
- **P2 布局缓存与性能**：per-sink `all_rects` 缓存（dirty/resize 才重算），view_rects_info 同步缓存；N 客户端 tick 成本从 N×布局降到惰性。
- **P3 会话语义打磨**：`stree ls` 显示 attach 数；REJECT 文案与上限策略（MAX_SINKS）；__EXIT__ 只断当前投影（`pending_detach_sink: Option<u64>`）；window_rect_overrides 的 resize 清理语义复核（v1 全局清，多投影下是否改 per-sink——拍板点）。
- **P4 冒烟与文档**：双客户端冒烟脚本（隔离性：一端滚动/resize，另一端不受扰；@sync 逐会话验证）。

## 4. P1 详细规格

**数据结构（attach.rs）**：
```rust
pub struct ClientSession {
    pub sink_id: u64,
    stream: UnixStream,
    read_acc: Vec<u8>,
    epoch: u32, seq: u32, pending_full: bool,
    pub cols: u16, pub rows: u16,   // 首帧 Resize 上报前 = (80, 24)
}
// AttachServer { listener, clients: HashMap<u64, ClientSession>, next_sink_id: u64, ... }
```
- **sink_id 分配**：单调递增，从 0 起（首投影 = 0，兼容 v1 前台 BasicSink 的 id；断开不复用，防陈旧 per-sink 态串会话）
- **上限**：`MAX_SINKS: usize = 8`，超限走既有 REJECT 帧（文案更新），客户端零改动
- `accept_pending` 返回新接入的 sink_id 列表（调用方为每个新 id 建 BasicSink + needs_relayout）
- `drain_upstream` → `Vec<(u64, UpMsg)>`，UpMsg = Key(KeyEvent) | Resize(u16,u16) | Sync
- `send_frame(payload, sink_id)` / `kick(sink_id)` / `cleanup` 全部带 id

**daemon 循环重排（main.rs）**：
```
每 tick:
  共享段：signal / ipc / async drain / accept 新 sink（建 session+sink, needs_relayout=true）
  逐 sink 段（BTreeMap<u64, …> 按 id 序）:
    ① drain 该 sink 上行（resize → session 尺寸 + sink.set_term_size + needs_relayout）
       @sync → 该 session pending_full + needs_relayout
    ② active_sink = sink_id（帧起点声明）
    ③ 布局 @ 该 sink 尺寸 → keys → handle_key_event（置 pending 信号走全局 take）
    ④ flush_pending_updates（共享副作用只发生一次；后续 sink take 到空 = 跳过）
       recalc_all_tree_scrolls（per-sink，S6 已按 active_sink）
    ⑤ render_all → send_frame(该 session)
  共享段尾：detach 处理（pending_detach_sink → kick 该 sink）、sleep 16ms
```

**边缘情况表**：
| 情况 | 处理 |
| :-- | :-- |
| 某客户端断开 | 就地删 session + sink；其余不受扰；不回收 id |
| 某客户端 resize | 只影响该 sink 的布局与缓冲；needs_relayout 全局（布局真相重算，各 sink 各自尺寸） |
| 无任何客户端 | 逐 sink 段空转；共享段照跑（IPC/异步照收，状态照更）——恢复 attach 时 Full 帧对齐 |
| @sync 只来自一个端 | 只有该 session 置 pending_full；needs_relayout 全局置（force_full 渲染整屏，各端各自发送） |
| __EXIT__（q） | engine 置 `pending_detach_sink = Some(active_sink)`，共享段尾踢该端（P1 就做对，不留到 P3） |
| 前台模式 | 无 AttachServer，BasicSink 单例 id=0，零改动 |

## 5. 下一步需要的文件（P1 实施）

我这边有 main.rs / attach.rs / app/mod.rs / app/event_handler.rs 的 S4 后当前版，**ui/ 两个文件从未在近期包里核过版**，P1 要动/核对它们（BasicSink 构造、sink_id 字段、Buffer 可克隆性）：

1. **src/ui/mod.rs** —— RenderSink trait + BasicSink 定义（sink_id 怎么置、Default 之外还需什么构造）
2. **src/ui/buffer.rs** —— Buffer 结构（per-sink 双缓冲的克隆/重建成本）

（若你手头这两文件在 S 系列补丁后没改过，与沙箱应逐字节一致——重贴只为核版，防补丁打不上。）
