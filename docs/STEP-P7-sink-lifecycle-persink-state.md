# STEP-P7 — Phase 3：sink 生命周期回收 + h_scroll/焦点 per-sink

> Phase 3 三项中完成两项半：**P7a 生命周期回收**（P6a' 审计项）+ **P7b h_scroll per-sink**（S3 收口）+ **P7c 焦点双层 per-sink**（S2 收口）。**tree.selected per-sink 推迟**（理由见 §5）。

## 0. 沙箱事故记录（与本补丁无关，用户机不受影响）

本次会话中途沙箱重启，损坏三处：cargo registry index（构建报随机 crate "path source" 内部错误）→ 保 cache 清 index/src 在线重建恢复；`target/` 编译产物 → 全量重编；**`src/ui/renderer.rs` 文件丢失**（E0583）→ 从残留副本恢复（222 行）。你的机器上不受影响；若你看到 E0583 才需要检查该文件存在。

## 1. P7a — sink 生命周期回收

daemon 断连两条路径（`UpEvent::Disconnected` 与投影按 q 主动退出）此前只回收 `sinks`/`sink_layouts`，`engine.sink_view_states` 条目永不回收 = 无界增长。补两行 `engine.sink_view_states.remove(&sid)`。语义安全：重连端走新 sid（不读旧键），回收纯清理。

## 2. P7b — h_scroll 迁 per-sink（S6 v_scroll 同款模式）

- `ProjectionViewState` 增 `tree_h_scroll` / `view_h_scroll` 两映射 + 访问器四件（`*_of` / `set_*`）+ `reset_view_h_scroll_all`
- 写点：`scroll_left/scroll_right`（键 ±5）改写 pvs；`data_loader` 内容重置从 `v.h_scroll = 0` 改 `h_scroll_resets` 队列 → 循环尾全投影归零（与 scroll_resets 同款收口）
- 读点：渲染参数注入（`render_tree_comp`/`render_view_comp`/`draw_tree_window` 各增 h 参数，原读组件字段）；`@metrics` 的 `scroll_h`/`view_h` 走访问器（其注释伏笔"本步范围外"就此收口）

## 3. P7c — 焦点双层（S2 收口：双端各自聚焦互不抢框）

**双层语义**：
- **本地层**：`pvs.focused: Option<String>`——本端自己的鼠标点击/Tab/方向键/图层循环写入
- **全局层**：`FocusState.current`（原字段原语义）——operator 命令（@focus、@layout-show 自动聚焦、焦点恢复 recover_focus）写入
- **生效焦点** `effective_focused_view() = 本地覆盖 || 全局`：渲染高亮（ui::render_all `is_focused`）与键鼠导航读这里；无本地覆盖时逐位等价旧全局行为
- **operator 覆盖生效**：全局 `set_focus` 清所有投影的本地覆盖（回 operator 焦点）
- **数据面不动**：`get_focused_tree`/选中→加载/`@metrics` 树定位仍读全局（焦点框是观感态，数据流是逻辑态，两层互不污染）

**实现要点**：
- `set_focus_for_active_sink`：保留 set_focus 的可见副作用（脏标记/状态栏/树选广播），跳过全局历史与 blur 队列
- 鼠标两处直写（浮窗边/瓦片边 Down）改写 pvs 覆盖层；event_handler 三处导航读点改 effective
- **借用陷阱**：`effective_focused_view` 是 `&self` 全引擎方法，与 `components.get_mut` 字段借用互斥——`is_focused` 必须在可变借用前取值（旧代码读字段可拆借，方法调用不行），已修

## 4. 闸门（沙箱实测）

构建净；**38/38**（无新增测试——本步是状态归属迁移，行为不变量由基线锁）；基线 7 场景 × 双跑 **21/21**，与 P3 参考和 P6 后态**逐字节不变**（单端稳态下 effective=全局回退、h_scroll 初始 0，渲染恒等）；补丁 8 文件/32 hunks/441 行，dry-run OK，**反向(-R)得 P6 → 正打还原逐字节一致**（旧侧 0 处 P7 符号）。

补丁：`patch/stree-2a-stepP7-sink-lifecycle-persink-state.patch`（基 = P6 树）。

## 5. tree.selected per-sink —— 推迟（明确决策，非遗忘）

选中态是**视觉+数据双重身份**：selected_id 既驱动选中高亮，又经 `get_selected_entity` 驱动加载/确认等数据操作。若只迁视觉层，会出现"本端高亮 B、回车却打开 A"的错位；若连数据面一起迁，操作语义全面分叉，需要独立设计步（含 @select 等 operator 命令的落层决策）。单端稳态行为零变化、风险收益比不佳，推迟到独立 STEP（届时建议产品语义：**本端按键操作本端选中，@select 走全局**，与焦点双层同构）。

## 6. 用户机冒烟（P7 后）

1. 双端不同窗格各点各的：**两端焦点框各自独立**（此前互相抢框）——本步核心
2. 端 A Tab/方向键导航不影响端 B 高亮；`@focus X` / `@layout-show` 后两端回到 operator 焦点
3. 双端各自水平滚动（ScrollLeft/Right）同一窗格 → 互不串（一端滚，另一端不动）
4. 内容重载/IPC 注入 → 两端 h_scroll 归零（旧行为保持）
5. 断开一投影再重连多次 → daemon 内存平稳（`@metrics` 无残留投影累积；进程 RSS 不随进出增长）
6. `@metrics` 的 `scroll_h`/`view_h` 报当前查询端数值
7. 回归：P6 tile/浮窗拖拽收敛行为不变

## 7. 文件

无需新文件（同源树同步；沙箱丢失的 renderer.rs 已本地恢复）。
