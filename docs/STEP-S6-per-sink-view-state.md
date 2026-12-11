# STEP S6 — 每投影视图状态：滚动与矩形尺寸迁 per-sink context（S1/S3 残留收口）（Phase 2a S 系列第六步）

> 决策：按拍板，滚动残留**现在**迁（不拖到 Phase 3）——单投影行为不变有基线闸门兜底，错了当场抓；Phase 3 多投影直接复用。
> 基线：用户 S5 后树（7 文件包与沙箱逐字节一致，S5 确认已应用；tree.rs / view.rs / data_loader.rs 自 S3/S1 后未动）。
> 验收：**渲染输出逐字节不变**——达成（36/36 + 7 场景基线 diff 空，新二进制实跑）。

## 1. 状态模型：逻辑态 vs 演示态

一份数据内容被多个投影各自"观看"。S6 把"看"的属性从"被看的对象"上摘下来：

| | 载体 | 内容 |
| :-- | :-- | :-- |
| **逻辑态**（单一真相，全投影共享） | `Engine.components` | 选中项、展开集、visible_ids、内容文本、搜索词、h_scroll |
| **演示态**（每投影一份，S6 新增） | `Engine.sink_view_states: HashMap<u64, ProjectionViewState>` | `tree_v_scroll`（原 TreeState.v_scroll）、`view_scroll`（原 ViewState.scroll_offset）、`view_rect`（原 rect_width/rect_height） |

```rust
#[derive(Default, Debug)]
pub struct ProjectionViewState {
    pub tree_v_scroll: HashMap<String, usize>,
    pub view_scroll: HashMap<String, usize>,
    pub view_rect: HashMap<String, (u16, u16)>,   // (width, height)
}
```

**active_sink 纪律**：Engine 增 `active_sink: u64`；两主循环帧起点与 `render_all` 入口用 `sink.sink_id()` 置位。此后全部滚动/矩形读写经 `pvs` 辅助方法（`tree_v_scroll_of` / `view_scroll_of` / `view_rect_of` / `set_*`）落到对应投影。v1 两循环都是 `BasicSink::default()` → id 恒 0；Phase 2 每客户端 sink 起独立 id 即天然多投影。

**为什么放 Engine 的 map 而不是 sink 结构体**：滚动读写横跨 navigation / event_handler / data_loader / metrics 四个 `impl Engine` 块，组件借用与演示态借用必须**字段级错开**（先短借用 components 读 total_lines，再 &mut self 写 context）。状态留 Engine 让 data_loader 的 async/IPC 路径（拿不到 sink 对象）也能按 active_sink 读写——`sink_id` 这个 key 才是真正的"每投影"边界，状态物理位置不是。4b/S5 的"状态随 sink"模式用在渲染比对（prev_rects/last_sent），S6 的"状态按 sink 键控"用在引擎演示态，两条线在 Phase 3 汇合。

## 2. 四个存储字段的去向（全量普查收口）

| 旧字段 | 读点 | 写点 | 新归宿 |
| :-- | :-- | :-- | :-- |
| TreeState.v_scroll | render（ui:294）、scroll_half_page 基准（nav:441/443）、鼠标点击映射（eh:549）、metrics scroll_v | recalc_tree_scroll（mod:783）、scroll_half_page（nav:449） | `sink_view_states[..].tree_v_scroll` |
| ViewState.scroll_offset | render（ui:336）、metrics view_v | 导航 9 法（move/jump/scroll_target/half_page）、update_view_rects 钳制、4 处内容变更清零 | `sink_view_states[..].view_scroll` |
| ViewState.rect_width/height | 导航钳制 ×6、metrics ×3、exec 上下文（data_loader ×2） | update_view_rects | `sink_view_states[..].view_rect` |

字段本体已从 TreeState/ViewState **删除**（不是 deprecated）。

**内容变更 → 清零的语义**：reload 成功 / IPC 内容注入 / 异步回填变更，走 `reset_view_scroll_all(name)`——**所有投影**归零。理由：内容是共享逻辑态，旧滚动位置指向不存在的行；旧行为即"唯一存储清零"，单投影下逐位一致。nav 类滚动（move/half_page）只动**活动投影**的演示态。

## 3. 等价性论证（单投影逐位一致）

1. **初值**：旧字段构造 = 0 / 0x0；新读法 `.unwrap_or(0)` / `.unwrap_or((0,0))`——map 无记录即等价初值 ✓。
2. **update_view_rects 每帧同值**：旧每帧写 rect 字段 + 钳制 scroll_offset；新每帧写 context.view_rect + 钳制 context.view_scroll，输入（max_rows/width/height）同源 → 每帧 map 值 = 旧字段值 ✓。不在 all_rects 里的 View 两版都保持旧值（staleness 语义一致）✓。
3. **导航钳制同公式**：`(cur±n).min(total.saturating_sub(rect_h))`，其中 total = `v.total_lines()`（组件逻辑态现算），rect_h = context（= 旧 rect_height）——与 `v.max_offset_for(v.rect_height)` 数值恒等 ✓。half_page 的 View 钳制 `view_total.saturating_sub(content_h)` 同于旧 `max_offset_for(content_h)` ✓。
4. **recalc 幂等流**：`calc_scroll_offset(selected, len, rows, old_v)` 的 old_v 从 context 读、结果写回 context——与旧"读字段→写字段"同一值流，幂等性质不变 ✓。
5. **顺序不变**：所有调用点（update_view_rects → 事件 → recalc → metrics → 渲染）的相对顺序一行未动，只是取数位置换掉 ✓。
6. **渲染期借用纪律**：render_all 在 components 可变借用前先取 `sink_tree_v` / `sink_view_v`（渲染名维度），再传参给 render_tree_comp / render_view_comp（两函数各增一个 `scroll_offset: usize` 形参，原字段读删除）——渲染只读语义不变 ✓。
7. **数据流出口**：metrics 的 `{stree_scroll_v}` / `{stree_view_v}` / `{stree_view_w}` / `{stree_view_h_px}` / `{stree_view_max_v}` 改读 context，值同源 ✓；exec 上下文的 `{width}`/`{height}` 占位符同样从 context 快照取（broadcast 循环前快照、循环内不查）✓。

## 4. S6 之后，Phase 3（多投影）的复用路径

- **渲染**：每客户端独立 BasicSink（各自 sink_id）→ 逐 sink 调 render_all → active_sink 置位 → 各投影用自己的 view_rect/scroll 渲染，互不可见对方的钳制与滚动 ✓（S1/S3 残留的污染路径在物理上不存在了）。
- **事件路由**：daemon 收到某客户端按键 → `engine.active_sink = 该客户端 sink_id` → handle_key_event。滚动意图只落来源投影。
- **新投影初值**：map 无记录 = 滚动 0 + rect (0,0)，首帧 update_view_rects 即填真值；内容变更时 `reset_view_scroll_all` 已保证全投影对齐。
- **待办（Phase 3 本体，S6 不做）**：sink 生命周期管理（id 分配/回收时清 map 条目）、事件上行带 sink_id、h_scroll 同类迁移。

## 5. 手术清单（46 hunks，9 文件）

- **app/mod.rs**：ProjectionViewState + Engine 双字段 + 构造 + 7 个 pvs 辅助方法；recalc_tree_scroll / update_view_rects 重写；async 回填清零；组件字面量清字段。
- **app/navigation.rs**：move_up/down、jump_to_top/bottom、move_up_n/down_n、scroll_target_up/down、scroll_half_page —— 视图滚动全走 context；树滚动 half_page 基准/回写走 context（选择项仍是组件逻辑态）。
- **app/event_handler.rs**：鼠标点击映射的 v_scroll 基准改 context 读（不可变借用下 &self 读安全）。
- **app/data_loader.rs**：broadcast / init_views 的 rect 尺寸快照读 + scroll_resets 收集循环尾统一 `reset_view_scroll_all`；IPC 内容注入清零。
- **app/metrics.rs**：scroll_v / view_v / view_w / view_h_px / view_max_v 改 context 读。
- **app/view.rs + app/tree.rs**：四个字段本体删除 + max_offset_for 文档对齐。
- **ui/mod.rs**：trait 增 `fn sink_id(&self) -> u64`（BasicSink 字段 Default=0）；render_all 置 active_sink + 预取演示态；两个 render_* 增 scroll_offset 形参。
- **main.rs**：两循环帧起点 `engine.active_sink = sink.sink_id()`。
- **attach.rs 零改动**（它从不碰滚动）。

**范围外（明示）**：`h_scroll`（横向）仍是逻辑态存储——同类跨投影污染存在，但不在你划的 S6 范围（v_scroll/scroll_offset/rect_height），Phase 2 sink 化时一并处理。

## 6. 验证记录（沙箱）

1. `cargo build` 无 error（两条警告为存量：global_relations / move_up_n 族未使用，与 S6 无关）；`cargo test` 36/36（二进制 mtime 核对晚于源码）。
2. 7 场景基线：**diff 空**。
3. 残留普查：`.v_scroll` / `.scroll_offset` / `rect_height` / `rect_width` 字段访问为零，仅剩注释。
4. 补丁往返：9 文件 dry-run + apply 后与沙箱逐字节一致（包外 3 文件的 pre-state 由整读原文 + 两处精确反转重建，反转脚本 `scripts/reverse_tree_s6.py` 带计数断言）。

**沙箱插曲**：本轮 registry src 又被回收两次，同一方子自愈（清 `registry/src/*` → cargo 从 cache 重解压），与你机器无关。

## 7. 用户机操作

```bash
cd ~/projects/mine/rust/stree
patch -p1 --dry-run < stree-2a-stepS6-per-sink-view-state.patch   # 应 9 个文件全过
patch -p1 < stree-2a-stepS6-per-sink-view-state.patch

./set.sh && cargo test            # 应 36/36

# 回归闸门（目标：空）
bash baseline_2a.sh /tmp/postS6 && diff -r docs/2a-baseline /tmp/postS6 && echo "★ S6 渲染输出不变"

# 冒烟（滚动路径语义与改前逐位一致）：
# - 树：j/k、Ctrl-d/u 半屏（vim 光标跳 + 视口同步）、gg/G
# - 视图：绑定滚轮/滚动键、move_down 到底钳制、内容变短后当帧收敛（S1 语义保留）
# - 搜索过滤 → 选中重置 → 滚动重算；Esc 清搜索同
# - IPC：@select / @update → 预览重载 + 滚动归零；全息面板 {stree_scroll_v}/{stree_view_v}/{stree_view_max_v} 数值同改前
# - 外部命令执行后（runner 路径）→ 预览重载 + 滚动归零
# - 前台/投影 resize → 布局重算 + 视图钳制收敛
```

过了就 commit。S 系列收尾后剩 **S2**（emit/select 事件去重）与 **S4**（exec 上下文参数化，rect 尺寸来源届时接 per-sink）。老规矩：开工前贴当前树。
