# stree 源码解剖

> 对象：`/home/fajknli/projects/mine/rust/stree` 的 28 个 Rust 源文件（约 8,400 行）
> 快照时间：2026-12-09 13:55
> 方法：逐文件通读 + 调用链追踪，所有结论都对应到具体文件/函数

---

## 0. 一句话定性

**stree 是一个"数据驱动的终端仪表盘引擎"**：它把 TSV 实体流变成可折叠树，把任意 shell 命令变成异步预览窗，用一套类 Flexbox 的布局 DSL 拼出多图层 TUI，并通过 Unix socket 与外部脚本双向通信。

它不是一个通用 TUI 框架，而是**一个高度定制化的"shell 编排器"**：布局、按键、信号、预览命令全部由命令行参数声明，程序本身只负责状态机和渲染。

---

## 1. 项目画像

| 维度 | 事实 |
|---|---|
| 语言/运行时 | Rust，纯同步主循环 + `std::thread` + `mpsc` |
| 终端层 | `crossterm`（raw mode、alternate screen、鼠标捕获、SGR） |
| CLI | `clap` derive，大量 `Append` 型参数 |
| 其他依赖（从代码推断） | `unicode-width`、`regex`、`libc`、`signal-hook`、`anyhow` |
| 源文件 | 28 个，约 8,442 行 |
| 测试 | 仅 5 个文件带 `#[cfg(test)]`：layout/parser、config、protocol、search、style、app/tree、signal |
| 平台 | Unix only（`libc::kill`、`process_group(0)`、UnixListener、signal-hook） |

### 模块与行数

| 文件 | 行数 | 职责 |
|---|---:|---|
| `src/app/mod.rs` | 1,181 | 引擎核心：组件注册、焦点、脏标记、信号、异步通道、Auto 高度 |
| `src/app/drag_surgery.rs` | 987 | 拖拽边框检测、浮动窗口拉伸、运行时布局树重组 |
| `src/app/event_handler.rs` | 609 | 键盘/鼠标事件分发、内容区点击、双击、拖拽收尾 |
| `src/app/navigation.rs` | 471 | 焦点移动、Tab、图层循环、方向切换、滚动、搜索 |
| `src/app/overlay.rs` | 204 | 输入框浮层栈、按键处理、提交执行 |
| `src/app/tree.rs` | 218 | `TreeState`：可见行重建、展开/折叠、选中 |
| `src/app/data_loader.rs` | 290 | 选中广播、View 异步加载、IPC 更新、系统命令 |
| `src/app/metrics.rs` | 137 | 状态栏指标采集（`{stree_*}`） |
| `src/app/input.rs` | 120 | 输入缓冲区与光标编辑 |
| `src/app/view.rs` | 41 | `ViewContent`（Empty/Text/Graphic）与视图状态 |
| `src/app/statusbar.rs` | 26 | 状态栏状态 |
| `src/layout/mod.rs` | 494 | 布局 AST、Flexbox 三阶段分配、矩形计算 |
| `src/layout/parser.rs` | 447 | 布局 DSL 解析（含单测） |
| `src/config/mod.rs` | 468 | 按键/信号绑定解析与查找 |
| `src/exec/mod.rs` | 251 | 子进程执行、占位符替换、输出截断、图形协议解析 |
| `src/ui/mod.rs` | 389 | 渲染编排、双缓冲 diff、图形绘制 |
| `src/ui/renderer.rs` | 227 | 窗口级渲染器、ANSI SGR 内联解析、宽字符 |
| `src/ui/buffer.rs` | 158 | 字符 Cell 缓冲与 diff 刷新 |
| `src/ui/primitives.rs` | 92 | 边框绘制、矩形裁剪 |
| `src/ui/tree_view.rs` | 99 | 树行绘制 |
| `src/protocol/mod.rs` | 238 | TSV 实体/关联解析、child_index |
| `src/tree/mod.rs` | 154 | 内存树构建（含环检测） |
| `src/style/mod.rs` | 312 | 标签样式引擎 + UI 主题 |
| `src/ipc.rs` | 142 | Unix socket 服务端/客户端 |
| `src/runner.rs` | 114 | 交互式/静默命令执行与 TUI 挂起恢复 |
| `src/main.rs` | 384 | CLI、初始化、主循环、OSC 过滤状态机 |
| `src/search/mod.rs` | 112 | 子串搜索（id/display/path） |
| `src/signal.rs` | 77 | SIGUSR1 重载、SIGINT 退出 |

---

## 2. 运行时架构

### 2.1 主循环（`main.rs`）

```
检查退出信号
  └─ 获取终端尺寸（0 则睡 100ms 重来）
  └─ 尺寸变化 → 清空拖拽覆盖 + prev_rects + 全量脏
  └─ SIGUSR1 → 清 overlay + trigger_reload
  └─ IPC accept（非阻塞）
  └─ drain_async_channels（重载结果 / 静默脚本完成）
  └─ precalculate_auto_sizes（Auto → Absolute 临时覆盖）
  └─ calc_all_rects（唯一物理真相）
  └─ rebuild_draggable_edges
  └─ process_drag_frame（拖拽中改写 all_rects）
  └─ update_view_rects（View 行数/滚动上限）
  └─ event::poll(16ms) + 批量读事件（≤50，拖拽时只留最后一个）
  └─ handle_key_event / handle_mouse_event
  └─ prev_rects 为空则重算 all_rects（图层显隐后防空白）
  └─ expire_status_messages
  └─ flush_pending_updates（selection 广播、blur 信号）
  └─ update_status_bars
  └─ process_async_view_updates
  └─ initialize_if_needed（首帧 init_views + load 信号）
  └─ render_all（双缓冲 diff + 图形）
```

关键设计：**布局只算一次，事件和拖拽只改 `all_rects`，渲染器不认识业务**。这是整个项目最干净的一条边界。

### 2.2 状态容器

`Engine` 是唯一的上帝对象（`app/mod.rs:191`），持有：

- `components: HashMap<String, Component>`，四种组件 `Tree / View / StatusBar / Input`
- `layout_layers: Vec<LayoutLayer>`（多图层，带 z_index / anchor / visible / 运行时矩形覆盖）
- `window_rect_overrides`（拖拽物理锁）与 `auto_overrides`（Auto 高度）
- `drag`、`focus`、`mouse`、`signals`、`dirty_components`
- 三条 mpsc 通道：`async_view_*`、`async_reload_*`、`async_exec_*`
- `overlay_stack`（输入浮层）、`custom_vars`（`@set-var`）、`focus_history`

组件不是 trait 对象，而是 enum + 每个组件自带状态结构。渲染时按 `Component` 变体分发。**没有插件机制，加组件类型要改 5 处以上**。

---

## 3. 数据契约

### 3.1 实体流（stdin）

```
[\t]id\tdisplay\tpath\ttags
```

- 可选首行前缀 `VERSION:<n>\t`，此时该行共 5 列，解析从第 2 列开始。
- 所有字段强制 `trim()`（防 `\r`）。
- 按 `id` 去重，**后出现者覆盖前者**（`protocol::parse_entities`）。
- 第 4 列 `tags` 是逗号分隔的标签集，只用于样式，不参与搜索。

### 3.2 关联表（`--relations`）

```
parent_id\tchild_id
```

- 启动时读一次；Tree 重载时如果 `relations_path` 存在会重新读文件。
- `build_child_index` 建 `parent -> [children]`，用 `contains` 去重（O(n²)，大子节点列表会慢）。

### 3.3 内存树（`tree::build_tree`）

- 根 = 所有"从未作为 child 出现过"的实体，**保持输入顺序**。
- 递归建子树时维护祖先 `visited` 集合，检测到环就截断并打印 `[WARN]`。
- 代价：每个子节点都 `visited.clone()`，宽度 × 深度的内存开销，深树会明显吃内存。

### 3.4 IPC 帧（`ipc.rs`）

```
[4B target_len BE][8B data_len BE][target bytes][data bytes] → "OK"
```

- target ≤ 128 字节，data ≤ 512KB，读写各 2 秒超时。
- 客户端：`stree update <target>`，从 stdin 读数据。
- target 既可以是组件名，也可以是系统命令（见 §9）。

---

## 4. 布局引擎

### 4.1 DSL 语法（`layout/parser.rs`）

```
布局     := ["|"] ["@(" coord "," coord ")"] 节点
节点     := "horizontal(" 子列表 ")" | "vertical(" 子列表 ")" | 窗口 ["," 窗口]...
子列表   := [百分比 ","] 节点 ["," 节点]...
窗口     := "area" ["(" 尺寸 ")"] ["[" 选项 "]"] [":" 名称]
尺寸     := 百分比 | 整数 | 宽"x"高 | 宽%"x"高% | "auto" | "auto:"整数
选项     := "line" | "none" | "drag"（逗号分隔）
坐标     := 整数 | 整数"%"
```

语义：

| 语法 | 含义 |
|---|---|
| `area(30%):Tree` | 主轴占 30%（内部万分比 3000） |
| `area(12):Status` | 主轴固定 12 行/列 |
| `area(40,15)[box]:Popup` | 二维绝对尺寸 40×15 |
| `area(50%x30%):X` | 二维百分比 |
| `area(auto:5):Preview` | 按内容行数自适应，空内容回退 5 行 |
| `[line]` / `[none]` | 仅上边线 / 无边框（默认 `box`） |
| `[drag]` | 允许拖边框/浮动窗口拉伸 |
| `@(10,5) ...` | 屏幕绝对锚点，成为独立浮动图层 |
| `@(10%,5%) ...` | 锚点按终端百分比 |
| 前导 `\|` | 图层初始隐藏，可由 `__SHOW_LAYOUT__` 唤出 |

多个 `--layout` 参数 = 多图层，**声明顺序即 z_index**。无 `@()` 的图层是全屏 Flexbox，`@()` 图层是浮动画布。

### 4.2 尺寸模型

```rust
enum WindowSize {
    Percent(u16),      // 万分比，0..=10000
    Absolute(u16),     // 主轴格数
    Absolute2D(u16,u16),
    Percent2D(u16,u16),
    Auto(u16),         // fallback 行数
}
```

边框开销：`Box = (2,2)`，`Line = (0,1)`，`None = (0,0)`。内容区 = 矩形减开销。

### 4.3 分配算法（`compute_rects`）

不是浏览器 Flexbox，而是"三阶段整数分配"：

1. **Phase 0 统计**：累加边框开销、绝对尺寸总和、已声明百分比总和、未声明节点数。
2. **可用长度** `available = total - border_overhead`；`flex = available - absolute_sum`。
3. **基准**：有未声明节点且声明总和 ≤ 100% 时 `pct_base = 10000`，否则 `pct_base = max(declared_sum, 1)`。
4. **Phase 1**：按 `flex * pct / pct_base` 取整分配；未声明先记 0。
5. **Phase 2**：未声明节点平分 `flex - 已分配百分比`，余数逐个 +1。
6. **Phase 3**：最大余数法。用 `exact × 10000 % 10000` 比较小数部分，排序后给前 `remainder` 个节点各 +1；仍有剩余就塞给最后一个节点。

特点：**总能填满主轴**，但代价是百分比只是"目标值"，实际像素被取整和余数改写。单测 `test_flexbox_remainder_handling` 固化了 33/33/33 → 34/33/33 的行为。

### 4.4 Auto 高度

`Engine::precalculate_auto_sizes` 在布局前扫描所有 `Auto` 节点：

- View：Text 内容按行数；Graphic/Empty 用 fallback。
- Tree：可见行数；空则 fallback。
- 结果 clamp 到 `[1, term_height]`，写入 `auto_overrides`，被 `calc_window_rects` 优先采用。
- **加载中冻结**：`is_loading` 的 View 跳过计算，继承上一帧高度，避免异步加载时窗口跳动（`app/mod.rs:789` 附近）。

### 4.5 矩形合成顺序

`calc_window_rects` 先克隆 `auto_overrides`，再用 `window_rect_overrides` 覆盖，最后每个图层：

- 有 `runtime_rect_override`（浮动拖拽）→ 直接用它当画布；
- 否则 `FullScreen` 用整屏，`ScreenAbsolute` 按锚点算画布（宽高 = 终端减起点）。

---

## 5. 拖拽手术（`drag_surgery.rs`）

这是全项目最复杂、也最"手艺活"的部分。

### 5.1 边框可拖拽的判定

- 只处理 `FullScreen` 图层。
- 收集所有叶子矩形，两两配对。
- **双方都必须显式 `[drag]`**，否则这条边不可拖（`extract_edges_from_node`）。
- 水平相邻：同起点行、同高、左右边缘相接；垂直相邻同理。
- 命中区是 2 格宽的缝，交点处禁止拖（`cached_intersections`），避免拖到十字交叉时二义。

### 5.2 浮动窗口拉伸

- 只对 `Anchor::ScreenAbsolute` 图层生效，且窗口必须 `[drag]`。
- 鼠标按在 1 格边框上生成掩码：`1=左, 2=右, 4=上, 8=下`（`check_node_edge_recursive`）。
- 按 z 倒序遍历，**高层窗口覆盖的点不交给低层**（`covered_rects` 遮挡剔除）。
- 拖动时直接改 `layer.runtime_rect_override` + `window_rect_overrides`，让布局引擎自然重算，**不改 AST**。

### 5.3 相邻窗格拖拽（AST 重组）

首次真正移动时（`process_drag_frame`）：

1. `restructure_tree_after_drag` 找到 primary/neighbor 所在的最近公共容器。
2. 若两者是"直接兄弟"且方向匹配 → 不重组。
3. 否则把两个子树各自拆成 `before / middle / after`，把 middle 拉平成新容器（方向 = 拖拽方向），再把 before/after 按索引配对打包回原容器。
4. `force_recalculate_percentages` 用**旧物理矩形**反算新 AST 的百分比，保证重组瞬间视觉不跳。
5. 之后每帧注入 `Absolute` 覆盖到两个叶子，鼠标松开再反算一次百分比并清空覆盖。

这套"先重组拓扑、再冻结像素、最后覆盖"的三段式，是本项目能做出"任意相邻窗格拖拽"的关键。副作用：`Auto` 尺寸在反算时会被写成 `Absolute`，**自适应高度在拖拽后永久丢失**，直到 reload/reset。

---

## 6. 异步 View 管线

```
选中变化（Tree）
  → broadcast_selection_changed（仅焦点 Tree）
      → 遍历所有 View：
          · cached_entity_id 相同且非空 → 跳过
          · 正在加载 → 记入 pending_view_reload
          · 命令不依赖 {id}/{path} 且非空 → 跳过
          · kill 旧子进程组（SIGKILL -pgid）
          · 置 is_loading，清滚动
          · 线程执行命令（带 child_pid 共享指针）
          → 结果经 mpsc 回主线程
  → process_async_view_updates：
      · target_id 匹配才应用（防止过期结果覆盖新选中）
      · Graphic 字节相同则不重绘
      · Graphic → Text 时标记 needs_graphic_clear，下一帧物理擦除
```

细节：

- 命令模板支持 `{id} {path} {display} {tags} {ids} {paths} {window} {width} {height} {event}`。
- `exec::execute_command_args` 给子进程设 `process_group(0)`，所以能整组击杀，避免 `sh -c` 留孤儿。
- 输出上限：单行 500 字符（超长截断加 `...`）、总计 4MB、最多 `--max-lines` 行（默认 1000，超限追加提示）。
- 图片协议：子进程输出以 `STREE_GRAPHIC\n` 开头即进入图形模式，后续字节原样交给终端（过滤内嵌 OSC），上限 4MB。
- 启动时 `init_views` **同步**执行所有不依赖选中项的 View 命令；Tree 的 `source_cmd` 也在 `Engine::new` 里同步执行。**慢命令会直接卡住启动**，没有超时。

---

## 7. 渲染管线

### 7.1 双缓冲

- `Buffer` = `Vec<Cell>`，Cell 含 `symbol/fg/bg/bold`。
- `PREV_BUFFER` / `CURR_BUFFER` 是 thread_local，避免每帧分配。
- `diff_and_flush` 逐格比较，只输出变化的格子，并维护 `last_fg/last_bg/last_bold` 减少重复 SGR。
- 每帧开头强制 `SGR Reset`，防止上一帧末尾的颜色状态污染 diff 判断。

### 7.2 宽字符

- 写入宽度 2 的字符时，右侧格子补空格占位。
- diff 时如果当前格是"宽字符右半"，**不打印字符但同步样式**，避免终端吞掉左半字符。
- 覆盖写入时如果左边是宽字符，先把左边降级为空格，防止边框被吞。

### 7.3 窗口渲染器

`WindowRenderer` 只认"内容区坐标"：

- `print(x, y, text, style, h_offset)` 先按需铺背景（浮动窗口或指定 bg），再调 `draw_clipped_text`。
- `draw_clipped_text` 内联解析 ANSI SGR：支持 0/1/22/39/49、30-37、90-97、40-47、100-107、38;5;n、38;2;r;g;b。
- 截断：右侧留 1 列写 `~`；横向滚动时左侧写 `<`。
- 边框由 `primitives::draw_border` 画，支持 `--border-chars Name:┌┐└┘│─` 六字符自定义。

### 7.4 图形

- 全量重绘时（`prev_rects` 为空）先 `SGR Reset + Clear All`，并把所有 Graphic 标脏。
- 文本 diff 完成后，先用空格擦除旧图片区域，再写图片字节，最后补 `\x1b\\`。
- 图片内容渲染时用 `mem::take` 移出，避免 4MB clone，渲染完再放回 `View.content`。

---

## 8. 输入与绑定系统

### 8.1 Keymap 继承链

`get_keymaps_for(comp)` 生成：

```
[组件名, 命名 keymap（从右向左）..., 全局]
```

- `default` → 全局（`None`）。
- `foo` → `[comp, foo]`。
- `foo+bar` → `[comp, bar, foo]`（右边优先）。

查找顺序：组件名作用域 → 命名包 → 全局。`get_keymap_strict` 只查前两类，用于"浮层打开时丢弃全局绑定"。

### 8.2 绑定语法（`--on`）

```
[scope:]key=command          # key: q / ctrl-d / enter / f1 / alt+f ...
[scope:]signal=command       # signal: select / load / focus / blur / confirm ...
@command                     # 前缀 @ 表示静默执行
```

- scope 用**最后一个冒号**切分，所以 `a:b:c:enter=...` 的 scope 是 `a:b:c`。
- `what` 先尝试解析为按键；失败且只含字母数字下划线时当作信号名。
- Shift 被归一化：`Shift+a` 等价于 `A`。

默认全局绑定（`config::BindConfig::new`）：

```
q→__EXIT__          esc→__CLOSE_TOP_OVERLAY__   tab→__CYCLE_LAYER__
up/k→__UP__         down/j→__DOWN__             left/h/right/l→__EXPAND__
g→__TOP__           G→__BOTTOM__                H→__SCROLL_LEFT__
L→__SCROLL_RIGHT__  ctrl-d→__SCROLL_HALF_DOWN__ ctrl-u→__SCROLL_HALF_UP__
enter→__ENTER__     ctrl-h/l/k/j→方向焦点
```

### 8.3 内部命令

`InternalCommand::from_args` 识别：

```
__EXIT__ __ESC__ __TAB__ __UP__ __DOWN__ __EXPAND__ __TOP__ __BOTTOM__
__ENTER__ __NOOP__ __ACTIVATE_INPUT__ <name>
__TOGGLE_LAYOUT__ <name> __SHOW_LAYOUT__ <name> __HIDE_LAYOUT__ <name>
__SCROLL_LEFT__ __SCROLL_RIGHT__ __SCROLL_HALF_UP__ __SCROLL_HALF_DOWN__
__FOCUS_LEFT__ __FOCUS_RIGHT__ __FOCUS_UP__ __FOCUS_DOWN__
__CYCLE_LAYER__ __CLOSE_OVERLAY__ <name> __CLOSE_TOP_OVERLAY__
```

内部命令同步执行 UI 状态变更；外部命令走 `runner::execute_binding`。

### 8.4 信号

| 信号 | 触发点 |
|---|---|
| `select` | 选中项变化，200ms 节流，仅 id 变化时发 |
| `load` | Tree 数据重载完成后 / 启动首帧 |
| `focus` | Tree 获得 `focus:` 声明的焦点 |
| `blur` | 焦点离开组件，渲染前统一消费 |
| `confirm` | Enter 或双击 |
| `click` | 单击（需 `click:` 前缀） |
| `right_click` | 右键单击/拖拽 |
| `quit_request` | Esc 且无浮层/无搜索/无高层图层 |

信号命令同样支持占位符，`{event}` 即信号名。

### 8.5 鼠标

- 悬停夺焦：`StatusBar`、`nohover:`、`nofocus:` 免疫。
- 单击选中；300ms 内同面板同 ID 双击 = 展开 + `confirm`。
- 右键 = `right_click`；右键拖拽会持续触发。
- 滚轮滚动悬停组件（不是焦点组件），步长 `--scroll-step`。
- 拖拽期间只保留最后一个鼠标事件，防止事件堆积。

---

## 9. IPC 与系统命令

`handle_ipc_update(target, data)`：

- 组件名 → 更新对应组件：
  - Tree：解析 TSV → 重建树 → 保留选中 → 广播 → `emit("load")`
  - View：直接把 data 设为文本内容，`cached_entity_id = None`
  - StatusBar：设 3 秒临时消息
- 系统命令（`@` 前缀）：

| target | 作用 |
|---|---|
| `@exit` | 请求退出 |
| `@layout-reset` | 清空拖拽覆盖，按 blueprint 重建布局 |
| `@layout-show <layer>` / `@layout-hide <layer>` | 显隐图层（按窗口名或序号） |
| `@select <tree> <id>` | 选中指定节点 |
| `@title <tree> <text>` | 动态改边框标题 |
| `@set-var <k> <v>` | 注入 `{stree_var_k}` 变量 |

---

## 10. 状态栏指标

`update_status_bars` 每帧把指标塞进 `{stree_<key>}`：

**树**：`visible total expanded roots relations idx depth search id display path tags trees markable scroll_v scroll_h`
**View**：`view_v view_h view_w view_h_px buffer_kb view_max_v view_cmd cached_id loading views`
**布局/渲染**：`layers windows containers overrides dirty edges intersections cols rows prev_cols prev_rows ast`
**交互**：`focus history drag input pending mouse`
**系统**：`ipc_sock pid init`
**外部**：`var_<k>`（来自 `@set-var`）

注意 `containers` 是全局 `AtomicUsize` 计数器，不是当前布局的容器数，会随每次解析递增。

---

## 11. 样式与主题

### 11.1 标签样式（`--status-col`）

```
--status-col "live=white,archived=gray,prio=red,bold"
```

- 按 `=` 切分，支持逗号分隔的"标签=样式"序列。
- 规则按声明顺序匹配，**后命中覆盖先命中**；`bold` 是累加的。
- 标签支持正则（含 `^ * . + ? [` 时自动编译，失败降级为精确匹配）。
- 颜色支持名字（black/gray/…）和 `#rgb` / `#rrggbb`。

### 11.2 UI 主题（`--ui-colors`）

```
--ui-colors "border_focused=#a9b5d5,border_unfocused=#565d7e,selected_bg=#242838"
```

可配键：`border_focused border_unfocused view_focused view_unfocused statusbar_fg input_prefix input_buffer selected_bg error_fg error_bg empty_data_fg`。默认是冷蓝紫配色。

---

## 12. 问题清单（按影响排序）

### 高

1. **搜索高亮是空实现**（`ui/tree_view.rs`）
   `_highlight_start/_highlight_end` 定义了但从未使用；匹配到的子串只是原样拼回 `display`，没有插入任何 SGR。搜索过滤有效，但"高亮"视觉上不存在。

2. **没有 `[Target]` 的 Input 基本不可用**（`app/overlay.rs`）
   `activate_input` 只有在 `target_override.is_some()` 时才压入 `overlay_stack`；而按键路由、光标显示、`has_active_input()` 全部依赖 `overlay_stack`。`InputState::is_active` 从未被渲染或事件路径检查。结果：`--input "foo:>"` 激活后既不显示光标也收不到字符。

3. **启动阶段同步执行外部命令**（`app/mod.rs::Engine::new`、`data_loader::init_views`）
   Tree 的 `source_cmd` 和所有静态 View 命令都在首帧前同步 `wait`，没有超时。一个 `sleep infinity` 或卡住的脚本会让程序永远起不来，且没有错误提示路径。

4. **stderr 读取可能死锁**（`exec/mod.rs`）
   stderr 线程读到 8KB 就 `break` 不再读；如果子进程继续写 stderr，它会阻塞在管道上，而主线程还在等 stdout EOF → 双方互等。正确做法是读完丢弃或持续 drain。

5. **IPC socket 路径可预测且无鉴权**（`ipc.rs`）
   固定 `/tmp/stree_<pid>.sock`，多用户机器上存在符号链接抢占/伪造服务端的风险；协议本身也没有身份校验。

### 中

6. **`Auto` 高度在拖拽后永久退化为 `Absolute`**（`drag_surgery::force_recalculate_percentages`）
   反算百分比时把 `Auto` 当绝对尺寸写回，之后内容变化不再自适应，直到 reload/reset。

7. **`quote_if_needed` 只处理空格**（`app/mod.rs`）
   含引号、反斜杠、`*`、`$` 的路径不会被转义。因为最终用 `Command` 直接 exec（不过 shell），注入风险有限，但下游脚本若再拼 shell 命令就会出问题。

8. **占位符替换顺序依赖字母序**（`exec::replace_placeholders_in_args`）
   先替换 `{id}` 再替换 `{ids}`；由于带右花括号，当前不会误伤，但任何新增的"前缀相同"变量都可能踩雷。`{ids}/{paths}` 替换后如果含空格会被 `split_args` 重新切分，引用语义脆弱。

9. **树构建的环检测成本高**（`tree::build_children`）
   每个子节点克隆一份祖先集合；宽 1000、深 100 的图会产生大量临时 `HashSet`。且 `build_child_index` 用 `Vec::contains` 去重，子节点多时是 O(n²)。

10. **IPC 写入的 View 内容会被下一次广播覆盖**（`data_loader::handle_ipc_update`）
    它把 `cached_entity_id` 置空，选中项一变，View 命令重新执行，外部推送的内容立刻消失。若期望"外部内容驻留"，需要额外标记。

11. **`StyleEngine::parse` 用 `split('=')`**（`style/mod.rs`）
    正则 pattern 里只要含 `=`（如 `^a=b`）就会把 pattern 切坏。标签样式本身很少用到 `=`，但这是明确的语法陷阱。

12. **`process_drag_frame` 只在"首次移动"重组 AST**
    如果两个窗口虽然相邻但不满足重组条件（方向不匹配、容器方向冲突），`is_restructured` 永远为 false，拖拽表现为"完全拖不动"，没有任何提示。

### 低

13. `main.rs` 的 `poll_timeout` 两个分支都是 16ms，是死代码。
14. `runner::execute_binding` 非静默路径离开 alternate screen 前没有重置 SGR，回来后可能带着脚本的样式状态。
15. `InternalCommand::Enter` 在浮层内调用 `handle_input_key`，但 Enter 本身可能已被 scoped 绑定拦截，行为取决于绑定顺序。
16. `emit("select")` 节流 200ms 且只在返回 true 时更新 `last_emitted_select_id`；快速移动时最后一次选中可能不发信号。
17. `metrics` 的 `containers` 是全局累计值，不是当前布局的容器数。
18. `layout` 的 `Percent2D` 在 Phase 0 被当作"未声明"参与平分，但在 Window 分支又按二维百分比缩放，两者语义不一致。
19. `phase3` 的剩余像素全部塞给最后一个子节点，极端情况下最后一个窗口会明显偏大。
20. `ui::render_all` 的图层排序只按 z，不处理同 z 的重叠顺序（声明顺序即稳定排序结果，可接受）。
21. 大量 `【修复】【终极修复】` 注释显示项目是长期补丁式演进，缺少回归测试；核心的拖拽手术、异步加载、宽字符渲染都没有单测。

---

## 13. 二次开发入口

| 想做的事 | 改哪里 |
|---|---|
| 加一种新组件 | `Component` enum、`Engine::new` 解析、`ui::render_all` 分发、`is_unfocusable/is_hover_immune`、鼠标命中 |
| 加布局语法 | `layout/parser.rs::parse_window/parse_container` + `layout/mod.rs::compute_rects` |
| 加占位符 | `Engine::build_exec_context` + `exec::replace_placeholders_in_args` |
| 加信号 | `Engine::emit` 的调用点 + `config::BindConfig::signal_bindings` |
| 加系统命令 | `data_loader::handle_system_command` |
| 加状态栏指标 | `metrics::collect_metrics_into` |
| 改渲染 | `ui/renderer.rs`（窗口） / `ui/buffer.rs`（diff） |
| 改拖拽 | `app/drag_surgery.rs`（检测与重组）/ `event_handler.rs`（命中） |
| 改数据源 | `protocol::parse_entities` + `tree::build_tree` |

### 最小启动示例

```bash
printf 'a\tAlpha\t/tmp/a.md\tlive\nb\tBeta\t/tmp/b.md\tlive\n' \
| stree \
  --layout "horizontal(area(30%):Tree, area(70%):Preview)" \
  --tree "Tree:cat /dev/null" \
  --view "Preview:bat {path}" \
  --statusbar "Status:{stree_idx}/{stree_total} {stree_display}" \
  --on "Tree:select=printf '%s' {id}"
```

（`--tree` 的 source_cmd 会覆盖 stdin 数据集；只想用 stdin 时不要给 `:cmd`。）

---

## 14. 总体评价

**优点**

- 布局、事件、渲染三者边界清晰：`all_rects` 是唯一物理真相，渲染器零业务逻辑。
- 拖拽手术的"重组拓扑 + 冻结像素 + 覆盖注入"三段式设计非常扎实，能处理任意嵌套容器。
- 异步 View 的过期结果校验（`cached_entity_id == target_id`）、进程组击杀、图片脏检查，都是实战踩坑后的正确解法。
- 双缓冲 diff + SGR 状态跟踪 + 宽字符处理，终端渲染细节完成度高。
- 配置面极宽：布局 DSL、按键作用域、信号、IPC、主题、状态栏指标，几乎每个维度都能脚本化。

**短板**

- 没有插件/ trait 抽象，`Engine` 是巨型上帝对象，新增组件类型牵一发动全身。
- 关键路径（启动、拖拽、异步）缺少测试，现有测试集中在解析层。
- 错误处理偏向"打印 + 继续"，很多失败只留在 `last_error` 或 stderr。
- 安全性（IPC 鉴权、路径转义）和资源上限（stderr 死锁、树构建内存）还有明显缺口。

**结论**：这是一个"作者自己用得非常顺手"的终端编排器，设计目标是把 shell 生态粘成一个仪表盘。读它最大的价值不在代码规范，而在**如何用纯 Rust + crossterm 把布局、异步进程、终端状态机这三件麻烦事缝在一起**。
