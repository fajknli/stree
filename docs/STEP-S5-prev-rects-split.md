# STEP S5 — Engine.prev_rects 三重身份拆分（needs_relayout + per-sink 渲染比对）（Phase 2a S 系列第五步）

> 基线：用户 S3+S1 后 5 文件代码包（mod.rs / ui/mod.rs 与沙箱逐字节一致，确认 S1 已应用；attach.rs / main.rs 同）。
> 验收：**渲染输出逐字节不变**——达成（36/36 + 7 场景基线 diff 空，新二进制实跑）。

## 1. 三重身份的去向

普查结论先行：prev_rects 从未被**逐矩形比较**过——全部 25 处引用只有 `is_empty()` / `clear()` / 帧尾回填。内容本身是纯粹的"渲染过没有"标记。三身份拆分：

| 身份 | 旧载体 | 新载体 | 变化点 |
| :-- | :-- | :-- | :-- |
| 布局真相（"布局变过，重算 all_rects"） | `prev_rects.is_empty()` | `Engine.needs_relayout: bool` | main.rs 前台 L429 / daemon L651 两处渲染前重算 |
| 脏标记（"强制全屏重绘"） | 7 处 `prev_rects.clear()` | `needs_relayout = true` | 前台 resize、daemon attach/needs_full/resize、runner 两处（外部命令后）、Engine.apply_layer_visibility |
| 渲染比对（"这个 sink 上次渲染的矩形"） | `prev_rects` 内容 + 帧尾回填 | `RenderSink.prev_rects`（per-sink） | render_all：force_full 判据 + 帧尾 `set_prev_rects` 回填 |

**结构结果**：Engine 只留一个 bool；"上次渲染了什么"随 sink 走（term_size 在 4b 的同一条迁移路）。v1 行为不变，Phase 2 每客户端独立 sink 时渲染比对天然 per-projection。

## 2. 等价性论证（逐语义对齐）

- **首帧**：旧 = prev_rects 空 → 重算布局 + force_full；新 = `needs_relayout` 构造即 `true` → 同。
- **clear 位**：旧 = clear 后 is_empty → 重算 + 全量；新 = 置 true → 同。
- **force_full 判据**（ui/mod.rs）：`needs_relayout || sink.prev_rects_is_empty()`——并集恰好覆盖旧 is_empty 的两种成因（清过 / 从未渲染）。单 sink 下两者重合；Phase 2 多 sink 时后者自然 per-projection。
- **消费时点**：`needs_relayout = false` 放在 render_all 帧尾回填 prev_rects 之后（与旧回填同位置）：渲染中途 Err 早退 → 旗标保持 + sink 基准不更新 → 下一帧仍 force_full，与旧 is_empty 语义逐位一致。
- **daemon 复用 sink**（kick 模型）：新投影 attach 时 sink.prev_rects 仍是旧投影的（非空）——force_full 由 needs_relayout=true 触发（main.rs attach 位），与旧"清 prev_rects"等效；本帧渲染后 per-sink 基准重建。
- **attach.send_frame 的 frame_type**（你问的点）：仍由 attach 自己的 `pending_full` 决定（协议层 FULL/DIFF 标签），**不依赖** prev_rects——S5 没有动它。两层全量语义本来就是解耦的：渲染层 force_full（SGR 复位 + Clear All + 全量 diff 产出整屏字节）由 needs_relayout/per-sink 基准驱动；协议层贴 FULL 标签由 pending_full 驱动。main.rs 的 `if attach.needs_full() { engine.needs_relayout = true }` 保持两层的时序对齐（先整屏字节、再贴 FULL 标签），这正是原 @sync 修复的语义。

## 3. S1/S3 滚动残留：本步不迁，归 S6（设计决策，可否决）

你的 S5 清单里有"每投影视图状态"（v_scroll / scroll_offset 钳制 / rect_height）。我核对代码后**决定不在本步做**，理由是硬的：

1. **现在没有消费者**。daemon 是 kick 模型：全局只有一个 `BasicSink`（main.rs daemon 循环外 `BasicSink::default()` 一次，accept_pending 复用），任意时刻最多一个活动投影在渲染。"每投影的滚动状态"在此模型下没有第二个读取者——迁了是死状态。
2. **迁移需要 navigation sink-aware**。v_scroll/scroll_offset 的写手在 Engine（scroll_half_page / move_down / update_view_rects），签名里没有 sink；要 per-projection 化就得把事件处理链路接到 sink 上下文——这正是多 sink 架构步骤（S6）本身的工程量。提前做 = Engine 基准 + sink 副本双真相，同步点处处是坑，收益为零。
3. **污染场景在 kick 模型下不成立**。A（10 行）钳制 scroll_offset 25→5 后断开，B（30 行）接入——B 是新投影，"它自己的"滚动位置本就未定义（0 还是继承 5？继承 5 反而是更合理的 UX）。真正的跨投影污染要等 ≥2 个 sink **同时**渲染才成立。

**S6 机制草案**（届时照此实施）：多 sink 渲染循环就位后——(a) `RenderSink` 增 per-view 演示态：`view_scroll: HashMap<String, usize>`、`tree_v_scroll: HashMap<String, usize>`；(b) Engine 侧保留逻辑态（选中项、内容、滚动意图）为单一真相；(c) 渲染期每 sink 用自己的 rect 算钳制并读写自己的演示态（S1 的 `max_offset_for(max_rows)` / S3 的 content_h 现算通路直接复用）；(d) update_view_rects 的持久钳制移除，归入 per-sink 渲染钳制；(e) navigation 收到事件的来源 sink 记入 Engine（事件处理进 `handle_key_event(key, sink_id)`），滚动意图写逻辑态 + 来源 sink 演示态。届时 S1/S3 残留一并清账。

## 4. 手术清单（21 hunks，5 文件）

- **ui/mod.rs**：trait `RenderSink` + `prev_rects_is_empty` / `set_prev_rects`；BasicSink 加 `prev_rects` 字段；render_all force_full 判据改并集；帧尾回填改 `set_prev_rects` + `needs_relayout = false`。
- **app/mod.rs**：字段 `prev_rects: HashMap` → `needs_relayout: bool`（注释写明三身份去向）；构造器 `true`；`apply_layer_visibility` 尾部 clear → 置位。
- **main.rs**：7 处（前台 resize、两处渲染前重算判据、daemon attach / needs_full / resize）+ 头注释。
- **runner.rs**：2 处（外部命令后刷新，daemon/前台分支各一）。
- **attach.rs**：4 条注释对齐新语义（accept_pending 契约、needs_full 说明、头部机制描述）。**代码零改动**——它从不碰 prev_rects 本体。

## 5. 验证记录（沙箱）

1. `cargo build` 无错；`cargo test` 36/36（新二进制，mtime 已核对晚于源码修改）。
2. 7 场景基线：**diff 空**。
3. 补丁往返：col_s5 快照 → `patch -p1` → 5 文件逐字节一致（首版补丁 label 写了 `app/../` 路径 hack 导致 attach/runner 落位错，已用真实路径 label 重出）。
4. 全树普查：`prev_rects` 仅存于 sink 字段与 trait 方法（Engine 侧零残留）。

**沙箱插曲**：本轮 registry src 再次被沙箱回收清掉（同 S1 时），同方子自愈（清 `registry/src/*` → cargo 从 cache 重解压）。与你机器无关。

## 6. 用户机操作

```bash
cd ~/projects/mine/rust/stree
patch -p1 --dry-run < stree-2a-stepS5-prev-rects-split.patch
patch -p1 < stree-2a-stepS5-prev-rects-split.patch

./set.sh && cargo test            # 应 36/36

# 回归闸门（目标：空）
bash baseline_2a.sh /tmp/postS5 && diff -r docs/2a-baseline /tmp/postS5 && echo "★ S5 渲染输出不变"

# 冒烟（S5 特有的全量帧路径，行为应与改前逐位一致）：
# - 前台 resize（拉终端窗口）→ 整屏重绘、布局重算
# - daemon：新投影 attach → 首帧整屏；投影 q 退出后重连 → Full 帧对齐
# - 投影终端 resize → 整屏；Ctrl-C 断连重连 → 客户端发 Sync → daemon 全量帧
# - 外部命令执行后（runner 位）→ 整屏刷新
# - 图层显隐切换 / 布局操作 → 整屏
# - 日常 j/k、选择、滚动 → diff 渲染不退化（needs_relayout 稳态 false）
```

过了就 commit。下一项：**S6**（多 sink 渲染循环 + per-projection 演示态，按 §3 草案收 S1/S3 滚动残留）→ S2/S4。老规矩：开工前贴当前树。
