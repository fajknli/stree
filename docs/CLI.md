# stree 引擎契约与 CLI 参考手册

本文档定义了 `stree` 引擎与外部业务层的严格边界。引擎采用 **混合保留模式**：内部通过 Rust 严格管理高频 UI 交互状态（焦点、选中、滚动、展开——多端运行时按投影分桶，各 attach 端互不串扰），外部通过 Unix 管道、IPC 与声明式配置驱动一切业务逻辑。

**核心哲学**：引擎持有 UI 交互状态，绝不持有业务状态。业务逻辑 100% 由外部脚本处理。

---

## 1. 数据协议：四列 TSV 契约

引擎从标准输入或 IPC 读取 TSV 流。每一非空行必须严格包含 4 个字段：

```text
ID \t Display \t Path \t Tags
```

| 字段 | 约束条件 | 引擎行为 |
| :--- | :--- | :--- |
| **ID** | 非空，流内全局唯一。 | 树形关联、选中记忆、IPC 定位的主键。O(1) HashMap 去重，重复 ID 保留最后一次出现。 |
| **Display** | 任意 UTF-8 字符串。 | 逐字渲染。支持 ANSI SGR 颜色码透传。 |
| **Path** | 任意 UTF-8 字符串。 | 不透明业务负载。通过 `{path}` 原样传递。展开为 `{paths}` 时自动处理空格引号包裹。 |
| **Tags** | 逗号分隔的标签集。 | 按 `,` 拆分并 trim。仅供样式引擎匹配，**绝对不参与搜索**。 |

**防御性解析规则**：
1. **强制 Trim**：剥离字段首尾空白符和 `\r`。
2. **空 ID 拒绝**：静默跳过。
3. **版本头**：若首行首字段以 `VERSION:` 开头，解析版本号，从第二字段开始处理。
4. **字段不足**：少于 4 列的行静默跳过。

**关联表 (`--relations`)**：2 列 TSV 文件定义父子关系。未在任何关系中作为子节点出现的 ID 自动成为根节点（按字母序排列）。递归构建时维护祖先足迹集合，检测到循环引用时截断渲染。

---

## 2. 组件声明与前缀机制

### 2.0 声明语法总览（先读这个）

每个 flag 都是一条独立的小文法。**引擎对每个 flag 使用不同的冒号切分策略**，这是各组件声明"看起来像但规则不同"的根源：

| Flag | 声明文法 | 冒号切分规则 |
| :--- | :--- | :--- |
| `--tree` | `[前缀]* Name:SourceCmd` | 前缀从左往右循环剥离；**名字 = 剩余串中第一个冒号之前**；命令段冒号安全 |
| `--view` | `[nohover:][nofocus:][keymap:chain][tabwidth:N][dragscroll:] Name:CmdTemplate` | 同 `--tree` |
| `--input` | `[instant:][search:] Name[Target]:Prompt:[@]Template` | 固定切两刀（前三段）；**Prompt 不能含 `:`**；模板段冒号安全 |
| `--statusbar` | `Name:FormatTemplate` | 同 `--tree` |
| `--on` | `Where:What=Do` | 等号左侧按**最后一个**冒号切（所以 Where 里可以含冒号） |
| `--layout` | `[@(x,y)][|] area(size)[border,drag]:Name` | 名字取冒号前 |
| `--border-chars` | `Name:6个边框字符` | 按第一个冒号切，名字段 / 字符段 |

**通用约束**（违反不报错，直接解析错乱）：
1. **组件名 / 窗口名 / Keymap 名不能含 `:`** —— 它们永远处于"第一个冒号之前"的位置。推荐 `a-zA-Z0-9_-`。
2. **`keymap:` 、`tabwidth:` 与 `search-scope:` 的值也不能含 `:`** —— 引擎吞掉"从前缀标记到下一个冒号"之间的一段作为值。
3. **末段冒号安全** —— 命令、模板、格式串处于切分的最后一段，里面的冒号不会再被切。
4. **`--tree` / `--view` 前缀顺序无关**（循环剥离）；`--input` 的 `instant:` 必须写在 `search:` **之前**（引擎按固定顺序剥离，写反会把前缀吞进组件名）。

**一个 `--view` 声明的完整解剖**：

```bash
--view "nohover:dragscroll:nofocus:keymap:float:HelpMenu:cat ${BIN_PATH}/HELP.md"
```

```text
nohover:        → 前缀：免疫鼠标悬停夺焦
nofocus:        → 前缀：完全不可聚焦
keymap:float    → 前缀：Keymap 链名为 float（吞到下一个冒号）
HelpMenu        → 组件名：挂载到 --layout 中名为 HelpMenu 的窗口
cat .../HELP.md → 数据源命令（这一段的冒号不会被切，安全）
```

**设计说明**：为什么不把各组件文法统一？各组件字段数不同（Input 多了 Prompt 和劫持目标），且语法随版本演进而非一次性设计。引擎解析是**确定性**的（位置约定 + 固定刀数 + 特例规则），代价是**人类要背规则**。这属于声明语法的"分隔符过载"债，现阶段通过本文档 + 命名约束管理，**不改语法**（改了即 breaking change）。对应地：给不认识的输入写绑定、给未来组件预声明绑定都是安全的（`--on` 的运行时作用域匹配天然容忍）。

### 2.1 Tree 组件 (`--tree`)
```bash
--tree "[shell:][click:][focus:][nohover:][nofocus:][nomark:][keymap:chain][search-scope:scope]Name:SourceCmd"
```
所有前缀可任意顺序组合、可全部省略。
- **`shell:`**：将命令整串交由 `sh -c` 执行，支持管道 (`|`)、重定向 (`>`) 和 Shell 变量。**必须写在组件名之前**（如 `shell:ProcTree:ps aux | grep stree`）。占位符（如 `{path}`）会在传入 Shell 前完成替换并安全转义，防止注入。
- **`click:`**：单击节点即触发 `click` 信号（默认需双击或 Enter 触发 `confirm`）。
- **`focus:`**：焦点切换到该 Tree 时触发 `focus` 信号。
- **`nohover:`**：免疫鼠标悬停夺焦。鼠标移入该组件不会改变键盘焦点，但滚轮仍可滚动该组件。
- **`nofocus:`**：完全不可聚焦。键盘 `Tab`、方向键切换、鼠标悬停与左键点击均无法使其获得焦点，但滚轮依然生效。适用于纯展示型侧边栏。
- **`nomark:`**：禁用引擎内置的 `__marked__` 标签渲染（标记池完全交由外部脚本时使用）。
- **`keymap:chain`**：声明 Keymap 继承链（如 `keymap:default+bookmarks`），见 §4.6。
- **`search-scope:scope`**：声明该组件的搜索策略。`scope` 可选值为 `all`（默认，搜 ID/Display/Path）、`display`、`id`、`path` 或逗号组合（如 `id,display`）。实现组件级的搜索数据隔离。
- **`SourceCmd`**：启动及 SIGUSR1 重载时执行的命令，stdout 必须为合法 TSV 流。

### 2.2 View 组件 (`--view`)
```bash
--view "[shell:][nohover:][nofocus:][dragscroll:][keymap:chain][tabwidth:N]Name:RenderCmdTemplate"
```
- **`shell`**:：同 Tree，将命令整串交由 sh -c 执行，支持管道与 Shell 特性。必须写在组件名之前。
- **`nohover:`**：同 Tree，免疫鼠标悬停夺焦，实现"左手键盘控制左侧，右手滚轮预览右侧"的高级交互。
- **`nofocus:`**：同 Tree，完全不可聚焦。适用于纯粹的只读预览面板。
- **`dragscroll:`**：启用鼠标左键拖拽内容区以滚动视图（垂直与水平双向）。**仅对纯文本内容生效**；若 View 正在渲染 Sixel/Kitty 图形或像素流，拖拽将被自动忽略以防视觉撕裂。
- **`keymap:chain`**：同 Tree。View 的前缀解析器与 Tree 共用，写 `search-scope:` 不会报错但会被忽略。
- **`tabwidth:N`**：View 专属（Tree 不消费）。Tab 字符 `\t` 展开为空格时的制表位宽度，默认 `8`（POSIX 终端标准）。预览含 Tab 缩进的源码时，设为 `4` 可对齐常见编辑器缩进。值域 ≥ 1，非法值回落 8。Tree 也接受此前缀但忽略（缩进走空格拼接，不经过 Tab 展开）。
- **异步执行与防抖**：Tree 选中项改变时，引擎在后台线程异步执行命令。快速滚动时，若选中 ID 与缓存一致且缓冲区非空，直接跳过 I/O。
- **竞态保护**：异步结果返回时，校验 `cached_entity_id == target_id`，过期结果丢弃。
- **加载挂起**：若 View 正在加载，新的选中变化挂起到 `pending_view_reload`，待加载完成后重触。
- **尺寸占位符**：`{width}` 和 `{height}` 展开为 View 内部内容区尺寸（减去边框开销）。
- **Tab 展开**：View 渲染文本时，`\t` 展开到下一个制表位（宽度由 `tabwidth:` 决定，默认 8），继承当前 ANSI 颜色。渲染前 `\t` 的 `unicode_width` 为 `None`，早期版本会当 0 宽丢弃导致缩进消失，现已修复。

### 2.3 StatusBar 组件 (`--statusbar`)
```bash
--statusbar "Name:FormatTemplate"
```
引擎渲染前将内部 40 余种状态收集为 HashMap，支持 `{stree_idx}`、`{stree_visible}`、`{stree_scroll_v}` 等占位符自动替换（**全量占位符表见 §5.1**）。当 Input 激活时，StatusBar 物理区域被劫持；全局错误以红底白字覆盖。

### 2.4 Input 组件 (`--input`)
```bash
--input "[instant:][search:]Name[Target]:Prompt:[@]OnSubmitTemplate"
```
- **前缀只有两个**：`instant:` 与 `search:`，且 **`instant:` 必须写在 `search:` 之前**（引擎按固定顺序剥离，写反会把前缀吞进组件名）。Input 目前**不支持** `nohover:`/`nofocus:`/`keymap:` —— 写了会被当成组件名的一部分导致解析错乱（引擎内部 `InputState` 虽有 keymap 字段，恒为 `default`，声明语法尚未接线）。
- **`instant:`**：瞬时模式。按下任意字符键立即提交该字符并退出。专为零延迟单键确认（如 `y/n`）设计。提交后引擎瞬间关闭输入框并恢复原 UI，随后在后台异步执行脚本。为了极致的视觉体验，单键取消（如按 `n`）时脚本应静默退出，不要通过 IPC 推送冗余的状态栏提示，以免产生视觉跳变。
- **`search:`**：实时搜索模式。输入时引擎原生拦截并触发对 `Target` Tree 的纯客户端模糊搜索，不执行 `OnSubmitTemplate`。此模式下模板段可省略。
- **`Name[Target]`**：声明组件名及劫持目标，**名字与 `[Target]` 之间无冒号**。如 `SearchInput[LeftTree]`（搜索）或 `SearchInput[Status]`（劫持状态栏）。
- **`Prompt`**：输入框提示语，**不能含 `:`**（它是 Prompt 与模板的分隔符）。激活时动态替换占位符：`{stree_targets}`（有选中项=1，否则 0）、`{stree_marked}`（恒为 0，引擎无知于标记）、`{stree_idx}`、`{stree_total}`、`{stree_visible}`、`{stree_var_KEY}`。
- **`@` 静默前缀**：模板以 `@` 开头时，提交时静默执行（不挂起 TUI）。输入框交互需要引擎保持前台响应，所以提交脚本几乎总是应该带 `@`。
- **退格退出**：输入框内容已空时，再次按下 `Backspace` 等同于按 `Esc` 退出。

---

## 3. 布局引擎：正交 Flexbox 与运行时重组

### 3.1 节点语法
```text
area(size)[border,drag]:Name
```
- **`size`**：`50%` (万分比精度)、`3` (绝对字符)、`auto:5` (自适应高度，fallback 5 行)、`40,15` (二维绝对，浮动层专用)、`area:Main` (均分剩余)。
- **`border`**：`box` (默认)、`line`、`none`。
- **`drag`**：允许该边框被鼠标拖拽调整大小。

### 3.2 多图层与 Z 轴
多次声明 `--layout` 创建多图层，声明顺序即 Z 轴渲染顺序。
- **全屏层**：无前缀，铺满终端。
- **浮动层**：`@(x,y)` 前缀，屏幕绝对坐标偏移（像素或百分比）。
- **初始隐藏**：`|` 前缀声明的图层初始不可见。

### 3.3 Auto 预处理降级与状态冻结
1. **预计算降级**：每帧渲染前，扫描 AST 中的 `Auto` 节点。Tree 取 `visible_ids.len()`，View 取 `content_buffer.lines().count()`，转换为临时 `Absolute` 存入 `auto_overrides`。
2. **字典优先级**：`拖拽物理锁` > `Auto预处理` > `AST声明`。
3. **加载期冻结**：View 异步加载时跳过重算，继承上一帧高度，并强制 `clamp(term_height)` 防溢出。
4. **拖拽固化**：拖拽 `Auto` 窗口边缘后，AST 重组直接固化为静态 `Absolute`。

### 3.4 鼠标拖拽与拓扑重组
- **Flexbox 边缘拖拽**：拖拽时注入物理覆盖冻结像素，松手时反算 AST 百分比。**需相邻双方均声明 `[drag]`**。
- **浮动窗口拉伸**：支持四边拉伸，递归修改 `Absolute2D` 尺寸与图层锚点。**仅需自身声明 `[drag]`**。

---

## 4. 渲染管线与交互契约

### 4.1 双缓冲 Diff 与 ANSI 透传
- 维护 `CURR_BUFFER` 与 `PREV_BUFFER`，逐 Cell Diff 后仅输出变化字符。终端尺寸变化或图层切换时触发全屏重绘。
- 浮动层渲染前强制用空格擦除背景，防止底层透出。
- 动态检测宽字符右半部分，跳过打印但同步 SGR 状态，防止状态机脱节残影。
- 零分配 ANSI SGR 解析器，全面支持 256 色、RGB 与粗体。

### 4.2 搜索防幽灵契约与作用域控制
- **严格契约**：引擎默认绝对不搜索元数据层（`Tags`），仅搜索内容层（`ID`, `Display`, `Path`）。
- **组件级隔离**：通过 `search-scope:` 前缀，可为不同组件赋予不同的搜索策略。例如文件管理器的书签组件可声明 `search-scope:display`，确保搜索时只匹配书签名，不会因长串的绝对路径导致误匹配。
- **安全剥离**：当作用域包含 `path` 时，使用 `Path::with_extension("")` 移除文件扩展名后匹配，完美处理多级目录和带点文件名。
- 匹配子串以 TrueColor 红色高亮，使用 `\x1b[39m` 恢复前景色，不破坏选中行背景色。

### 4.3 焦点系统与异步挂起
- **`set_focus` 统一入口**：自动维护 `focus_history` 栈，绝不允许聚焦到 StatusBar 或 `nofocus:` 组件。
- **异步防挂起**：焦点切换时严禁同步触发跨组件刷新（防借用冲突），状态变更推入 `pending_selection_changed` 或 `pending_blur`，由主循环渲染前统一 `flush`。
- **方向切换**：基于物理矩形计算欧几里得距离排序，选择最近候选。
- **防被动碰撞 (布局变更隔离)**：当终端发生 Resize 或用户拖拽边框导致 Flexbox 物理边界移动时，如果鼠标光标恰好悬停在某处，UI 窗口会"撞"到光标下方。引擎严格隔离了这种物理位移：布局自身的位移绝不允许改变焦点，只有用户的主动鼠标输入才能改变。通过状态周期标志位，在尺寸变更帧强制丢弃鼠标悬停事件，彻底杜绝焦点乱跳。

### 4.4 信号模型与内部指令直连

- **绑定匹配真相源（V5.0）**：按键与信号绑定匹配时，"哪个组件的 Keymap 链被激活"由**本端生效焦点**（投影覆盖层 || 全局焦点）决定，与 `{window}` 占位符同源。多端运行时各端各匹配各的链，TAB/点击/悬停互不串扰。
- **内部指令直连**：若信号绑定的命令解析为内部 UI 指令（如 `__SHOW_LAYER__`），引擎在内存中同步执行，零进程开销。
- **外部降级**：非内部指令则降级为外部 Shell 执行（按 `@` 前缀决定静默或阻塞，见 §5.2）。

#### 信号池（共 8 个，触发条件严格对照源码）

| 信号 | 触发源（什么操作/事件 emit 它） | 前置条件 | 多端行为 | 已知限制 / 陷阱 |
| :--- | :--- | :--- | :--- | :--- |
| **`select`** | 焦点树（`effective_focused_view()` 返回的 Tree）的选中发生变化：j/k/Enter/鼠标左键单击/双击/滚轮/搜索过滤/`@select`/`--after-select`/数据重载后选中重解析 | 当前生效焦点必须是 Tree 组件；选中 id 或 `{ids}`/`{paths}` 聚合串**相对上一次 emit 有变化** | 去重键按 sink 分桶——双端各自选中互不吞并；200ms 节流 + 尾沿兜底：窗口内不发也不记键，`flush_pending_updates` 每帧重试，最终选中 ≤200ms 必达 | 快速连按 j 只发一次（设计如此，不是 bug）；焦点不在 Tree 上时**永不触发**（即便选中 id 在数据里变了） |
| **`click`** | 鼠标左键**单击** Tree 节点（`handle_content_click` 的 Down 分支） | Tree 必须声明 `click:` 前缀；单击同时会切换焦点到该节点 | 仅本端（点击来源端）emit | 不声明 `click:` 则单击只切焦点不发信号；双击会先发 `click` 再发 `confirm`（两个信号都到） |
| **`confirm`** | ① 鼠标左键**双击** Tree 节点（间隔 < 300ms，`last_click_time` 判定）<br>② 按 Enter（`__ENTER__` 内部指令） | ① 双击路径：Tree 节点命中<br>② Enter 路径：焦点在 Tree 上 | 仅本端 | Enter 同时会**展开/折叠**当前节点（`__EXPAND__` 语义）再发 `confirm`——脚本若只想要"确认"不想要"展开"，需自己判断 |
| **`right_click`** | 鼠标右键**单击或拖拽** Tree 节点 | 右键命中 Tree 节点 | 仅本端；**拖拽时连续 emit**（每帧一次，适合"刷漆式"批量标记） | 单击只发一次；拖拽中每帧都发，脚本需自己做去重或节流 |
| **`focus`** | 组件**获得**键盘焦点：TAB / 方向键 / 图层循环 / 鼠标悬停 / 左键点击 / `@focus` / 图层显隐自动聚焦 / 浮层焦点恢复 | Tree 必须声明 `focus:` 前缀；写入本端投影覆盖层（operator 级 `@focus` 写全局账本并清本端覆盖层） | 仅本端（焦点变化来源端）emit | 不声明 `focus:` 则焦点切换静默；多端下 A 端 TAB 不会让 B 端收到 `focus` |
| **`blur`** | 组件**失去**键盘焦点（被另一个组件取代） | 旧焦点组件存在 | 仅本端（失去焦点的那端）emit | 通过 `pending_blur` 挂起，由 `flush_pending_updates` 在渲染前统一消费——脚本在 blur 里推 IPC 是安全的（不会撞借用冲突） |
| **`init`** | 引擎初始化完成后触发（全局仅一次）。 | **不带选中载荷**（`selected_entity` 为 `None`），纯粹通知脚本"引擎已就绪"。适合用于恢复 CWD、加载初始状态。需要选中项信息的脚本应绑定 `select` 信号。 |
| **`reload`** | IPC 刷新 Tree 数据或分区数据后触发。 | 带有完整的选中载荷，脚本可据此刷新依赖该树的预览或状态。 |
| **`quit_request`** | 用户按 `Esc`，且引擎处于**最干净状态**（无激活 Input、无浮动层、无搜索词） | Esc 先级联回退：关 Input → 关浮动层 → 清搜索；只有回到最干净状态再按 Esc 才 emit | 仅本端（按键来源端） | 引擎**绝不**自作主张退出——`quit_request` 是纯上下文钩子，脚本通过 `--on "quit_request=..."` 决定是弹确认框、保存草稿、还是 `@exit`；daemon 模式下 `q` = 断开本端投影（会话继续），`quit_request` 与进程形态无关 |

**信号时序契约**（脚本可依赖）：

1. 所有信号在**主循环的事件处理段或 flush 段** emit，不会在渲染中途触发——脚本在信号里推 IPC 是安全的。
2. `select` 与 `focus` 可能**同帧先后 emit**（j/k 切到另一个 Tree 节点时，先 focus 再 select）——脚本不要假设它们的顺序。
3. `confirm` 之前**必有** `click`（双击路径）或**无** `click`（Enter 路径）——脚本若只想响应"鼠标确认"，应同时监听 `click` + `confirm` 并做时间关联。
4. `load` 之后**必有**一次 `select`（初始化时选中首项触发）——脚本不要在 `load` 里重复推数据，会形成循环。

**`quit_request` 钩子哲学**：`Esc` 键在引擎内部遵循"级联回退"——关输入框 → 关浮动窗 → 清搜索。当处于最干净的基础状态再按 `Esc` 时，引擎广播 `quit_request`。引擎本身不知道"退出"意味着什么，外部脚本通过 `--on "quit_request=..."` 捕获它决定行为。这是"提供机制，不提供策略"红线的直接体现。

### 4.5 默认鼠标与快捷键
| 操作 | 行为 |
| :--- | :--- |
| 悬停 | 切换焦点（StatusBar、`nohover:` 和 `nofocus:` 组件免疫） |
| 左键单击 | 选中节点 / 切换焦点。`nofocus:` 组件免疫不夺焦。`click:` 前缀触发信号 |
| 左键双击 (< 300ms) | 展开/折叠 + 触发 `confirm` |
| 右键拖拽 | 连续触发 `right_click` 信号（需通过 `--on` 绑定该信号以实现框选标记等业务） |
| 滚轮 | **直接作用于鼠标当前悬停的组件**（即使它没有键盘焦点），批量移动 `scroll_step` 行 |

| 按键 | 内部命令 | 行为 |
| :--- | :--- | :--- |
| `j`/`Down`, `k`/`Up` | `__DOWN__`, `__UP__` | 垂直移动 |
| `Ctrl-D`, `Ctrl-U` | `__SCROLL_HALF_DOWN__`, `__SCROLL_HALF_UP__` | 半屏滚动（vim 风格，步长 = 可见行数的一半，至少 1 行） |
| `h`/`Left`, `l`/`Right` | `__EXPAND__` | 展开/折叠切换 |
| `Enter` | `__ENTER__` | 展开/折叠 + 触发 `confirm` |
| `g`, `G` | `__TOP__`, `__BOTTOM__` | 跳转顶/底 |
| `Tab` | `__TAB__` | 在当前可见图层的主要组件间循环切换焦点（过滤 `nofocus:`） |
| `Ctrl-T` | `__CYCLE_LAYER__` | Z 轴跨图层循环切换焦点 |
| `Ctrl-H/J/K/L` | `__FOCUS_*__` | 方向焦点切换（空间距离排序，过滤 `nofocus:`） |
| `H`, `L` | `__SCROLL_*__` | 水平左/右滚 5 字符 |
| `Esc` | `__ESC__` | 取消输入 / 退出搜索 / 取消拖拽 |
| `q` | `__EXIT__` | 退出引擎 |

### 4.6 事件绑定机制 (核心)

通过 `--on "Where:What=Do"` 绑定事件。引擎在接收到按键或内部信号时，优先匹配内部指令直连，不匹配则降级为 Shell 执行。

#### 解析规则：基于最后一个冒号 (`rfind(':')`)
为了支持复杂的作用域命名（甚至带冒号的作用域），引擎对 `--on` 左侧的解析采用**最后冒号拆分法**：
- 等号 `=` 左侧的部分，以**最后一个 `:`** 为界。
- 最后一个冒号之前的所有内容统称为 **`Where`**（作用域/来源，可为空）。
- 最后一个冒号之后的内容称为 **`What`**（按键或信号名）。

```bash
# 1. 无作用域 (全局绑定)
--on "enter=do"              # Where=空, What=enter

# 2. 普通作用域
--on "RenameInput:enter=do"  # Where=RenameInput, What=enter

# 3. 带冒号的复杂作用域 (整个 'MainTree:Bookmarks' 被视为一个 Where 字符串)
--on "MainTree:Bookmarks:select=do" # Where=MainTree:Bookmarks, What=select
```

#### 防御性忽略契约 (信号池机制)
- **严格校验 `What`**：如果 `What` 既不是合法的按键描述符，也不是纯字母数字/下划线组成的信号名，该绑定将被**静默忽略**。
- **运行时作用域匹配**：`Where` 可以是任意字符串。如果运行时当前焦点的组件名或 Keymap 链中找不到这个 `Where`，该绑定自然不会触发。这允许外部为未来可能出现的组件提前声明绑定，而不会引发解析错误。

#### 按键描述规则 (`What` 为按键时)
- **修饰键**：支持 `ctrl-`, `alt-`, `shift-` 前缀（或 `+` 连接）。不区分大小写。如 `ctrl-h`, `Alt+Enter`。
- **普通字符**：直接书写。如 `a`, `1`, `/`。注意：`shift-a` 会被引擎规范化为 `A`。
- **特殊键**：`enter`, `esc`, `tab`, `backspace`, `delete`, `space`, `up`, `down`, `left`, `right`, `home`, `end`, `pageup`, `pagedown`, `f1`-`f12`。

#### Keymap 继承链
引擎支持强大的 **Keymap 继承链机制**（类似 CSS 的 class 优先级或 Vim 的 mode 映射），通过组件声明时的 `keymap:` 前缀定义：
1. **声明继承链**：组件通过 `keymap:default+bookmarks` 的形式声明多层映射表（用 `+` 连接）。引擎在解析时，会从右向左将其压入查找栈。
2. **组件名作用域永远最优先**：以组件名为 Where 的绑定（如 `--on "MainTree:e=..."`）存放在以组件名命名的映射表中，该表**永远位于查找链头部**——无论组件声明了哪种 keymap，组件自身的显式绑定都最优先，不会被 keymap 切换清空。keymap 换的是"全局覆盖层"，不动组件的显式声明。
3. **链式回退查找**：按键事件发生时，引擎按栈顺序依次在这些 Keymap 中查找绑定。如果都没找到，最后才穿透回退到全局（`None`）默认绑定。这保证了 DRY 原则：基础导航键绑在 `default`，特定业务键绑在专属 Keymap。
4. **严格防穿透 (模态隔离)**：当 `Input` 组件激活或焦点处于浮动层（Z-index > 0）时，引擎切换为严格查找模式。此时按键事件**只允许在当前组件声明的 Keymap 链中查找，绝对阻断向全局 (`None`) 的回退穿透**。这天然消灭了"在搜索框里按 `h` 却触发了底层文件树 `cd-up`"的灾难性 Bug。无需为每个按键写 `__NOOP__`，未声明的按键在模态下自动失效。
5. **NOOP 防火墙**：在任意 Keymap 层级，都可通过 `--on "Bookmarks:h=__NOOP__"` 建立精准拦截，吞噬按键事件，防止特定上下文引起业务 Bug。
6. **生效焦点决定激活的链（V5.0 多端）**：多端运行时（daemon + attach），"哪个组件的链被激活"读本端**生效焦点**（本端投影覆盖层 || 全局焦点），而非全局焦点。否则 TAB 从 A 切到 B 后，带窗口前缀的信号绑定（如 `LeftTree:focus=`）仍会匹配到 A——用户刚离开的窗口，而非用户所在的窗口。Input 覆盖激活时，覆盖源组件的链优先（模态语义不变）。

#### 内部指令全集 (零延迟同步执行)
绑定以下指令时，引擎在 Rust 内存中直接完成状态变更，不产生任何进程开销。

| 内部指令 | 参数 | 行为 |
| :--- | :--- | :--- |
| `__EXIT__` | 无 | 请求引擎退出主循环。 |
| `__ESC__` | 无 | 退出输入 / 取消搜索 / 隐藏浮动层 / 请求退出。 |
| `__TAB__` | 无 | 在当前可见图层的主要组件间循环切换焦点。 |
| `__CYCLE_LAYER__` | 无 | Z 轴跨图层循环切换焦点。 |
| `__UP__` / `__DOWN__` | 无 | 向上/向下移动选中项（Tree）或滚动。 |
| `__SCROLL_HALF_UP__` / `__SCROLL_HALF_DOWN__` | 无 | 半屏滚动。Tree：vim 式语义——选中项跳半屏 + 视口跟随；View：视口直接滚半屏。步长 = 可见行数的一半（至少 1 行）。 |
| `__TOP__` / `__BOTTOM__` | 无 | 跳转到顶/底部。 |
| `__EXPAND__` | 无 | 切换当前节点的展开/折叠状态。 |
| `__ENTER__` | 无 | 切换展开 + 触发 `confirm` 信号。 |
| `__SCROLL_LEFT__` / `__SCROLL_RIGHT__` | 无 | 水平左/右滚 5 字符。 |
| `__FOCUS_LEFT__` / `__FOCUS_RIGHT__` / `__FOCUS_UP__` / `__FOCUS_DOWN__` | 无 | 焦点方向切换（空间距离排序）。 |
| `__ACTIVATE_INPUT__` | Name | 激活指定 Input 组件，接管 StatusBar。 |
| `__TOGGLE_LAYOUT__` / `__SHOW_LAYOUT__` / `__HIDE_LAYOUT__` | Name | 切换/显示/隐藏指定图层。 |
| `__CLOSE_OVERLAY__` | Name | 关闭指定的 Input 覆盖层。 |
| `__CLOSE_TOP_OVERLAY__` | 无 | 关闭栈顶的 Input 覆盖层。 |
| `__NOOP__` | 无 | 吞噬按键，什么都不做。作为精准防火墙，用于屏蔽特定组件中会引起冲突的全局穿透按键。 |

---

## 5. 执行模型与统一上下文

### 5.1 统一执行上下文
| 占位符 | 展开规则 |
| :--- | :--- |
| `{id}` / `{path}` / `{display}` / `{tags}` | 当前光标高亮选中节点的对应字段。无选中则空。 |
| `{ids}` / `{paths}` | **等同于 `{id}` / `{path}`**（含空格时自动引号包裹）。引擎不再维护多选状态，标记池完全由外部脚本管理，因此**不存在"回退到标记项"的行为——它永远跟随当前高亮项**。 |
| `{input}` | Input 提交时用户输入的原始字符串。 |
| `{window}` | 当前**生效焦点**窗口名称（本端投影覆盖层 || 全局焦点；多端运行时各端各取各的）。 |
| `{width}` / `{height}` | `--view` 中：View 内部尺寸。`--on` 中：终端总尺寸。 |
| `{event}` | 触发绑定的信号名称。 |

**StatusBar 全量占位符表**（来自引擎指标池，格式 `{stree_<key>}`）：

| 分类 | 占位符 | 含义 |
| :--- | :--- | :--- |
| 树状态（聚焦 Tree） | `{stree_visible}` / `{stree_total}` / `{stree_expanded}` / `{stree_roots}` / `{stree_relations}` | 可见节点数 / 总节点数 / 已展开数 / 根节点数 / 关系边数 |
| | `{stree_idx}` / `{stree_depth}` | 选中行号（1-based）/ 选中节点深度 |
| | `{stree_search}` | 当前搜索词 |
| | `{stree_id}` / `{stree_display}` / `{stree_path}` / `{stree_tags}` | 选中节点的四字段 |
| | `{stree_trees}` / `{stree_markable}` | Tree 组件数 / 是否可标记 (Y/N) |
| | `{stree_scroll_v}` / `{stree_scroll_h}` | Tree 纵/横滚动偏移 |
| View 状态（聚焦 View） | `{stree_view_v}` / `{stree_view_h}` / `{stree_view_max_v}` | View 纵/横偏移 / 纵向最大偏移 |
| | `{stree_view_w}` / `{stree_view_h_px}` / `{stree_buffer_kb}` | 内容区宽/高 / 缓冲区大小 (KB) |
| | `{stree_view_cmd}` / `{stree_cached_id}` | 预览命令模板 / 防抖缓存的选中 ID |
| | `{stree_loading}` / `{stree_views}` | 加载中 View 数 / View 组件数 |
| 布局与渲染 | `{stree_layers}` / `{stree_windows}` / `{stree_containers}` | 可见图层数 / 窗口数 / 容器数 |
| | `{stree_overrides}` / `{stree_dirty}` | 尺寸覆盖数 / 脏组件数 |
| | `{stree_edges}` / `{stree_intersections}` | 拖拽缓存的边数 / 交点数 |
| | `{stree_cols}` / `{stree_rows}` / `{stree_prev_cols}` / `{stree_prev_rows}` | 当前与上一帧终端尺寸 |
| | `{stree_ast}` | 第一可见图层的 AST 摘要（超 60 字符截断） |
| 交互与焦点 | `{stree_focus}` / `{stree_history}` | 当前焦点组件名 / 焦点历史深度 |
| | `{stree_drag}` / `{stree_input}` | 拖拽中显示 `RESIZE` / 输入激活显示 `INPUT` |
| | `{stree_pending}` / `{stree_mouse}` | 待处理 View 重载数 / 鼠标 ON/OFF |
| 系统与通信 | `{stree_ipc_sock}` / `{stree_pid}` / `{stree_init}` | Socket 路径 / 引擎 PID / 初始化标志 |
| 外部变量 | `{stree_var_KEY}` | 由 `@set-var KEY VALUE` 注入的自定义变量 |

### 5.2 双轨制执行模式
- **默认模式**：挂起 TUI → 释放 TTY → 子进程继承终端 → 恢复 TUI → 触发 `refresh_engine_state`（清空 View 缓存并重载）。
- **静默模式 (`@`)**：保留 TUI。引擎将命令派发至后台线程（`std::thread::spawn`）异步执行，stdin/stdout/stderr 重定向至 `/dev/null`。此举彻底切断了主线程与外部脚本的生命周期绑定，防止脚本内部回调 `stree update` 时导致 IPC 管道死锁。成功退出后通过通道通知主线程触发刷新——刷新落到**发起端生效焦点树**（多端运行时各端互不串刷）。失败不报错，交由脚本 IPC 推送。
- **端身份传递（V5.0）**：静默执行的子进程环境自动携带发起端身份 `$STREE_CLIENT_KEY`。脚本将其回填给 `stree update --sink "$STREE_CLIENT_KEY"` 即可实现"哪个端发起，数据就写到哪个端"的定向反馈；省略 `--sink` 则写全局分区（与旧版逐位一致）。

---

## 6. IPC 协议与系统指令

Socket 路径通过 `$STREE_SOCK` 暴露。帧结构（大端序，P13 起为单一格式；无版本位、无兼容读——CLI 与引擎同仓同编译，不存在混版本窗口）：
`[4B target_len u32][8B data_len u64][4B meta_len u32][target (UTF-8)][data (UTF-8)][meta (UTF-8)]`
（硬限制：`target_len ∈ 1..=128`，`data_len ≤ 512KB`，`meta_len ≤ 1024`；引擎处理完回写 `OK`，头校验失败回 `ERROR: Invalid header`）。

**meta 段（P13 单帧原子提交）**：极简键值对串 `"k=v|k=v"`，随数据帧携带元指令，与数据在同一 handler 栈内原子落地（`meta_len = 0` 即无 meta，纯数据帧行为与旧版逐位一致）：

| 键 | CLI 注入方式 | 语义 |
| :--- | :--- | :--- |
| `sink` | `--sink <client_key>` | 分区路由（P12b 语义不变）；缺省 = 全局 |
| `select` | `--after-select <id>` | 数据落地后立即应用的选中 id（契约见 §6.1） |
| `title` | `--after-title <text>` | 同帧应用的树标题（全局 title 平面，见 §6.2） |

meta 解析规则：未知键忽略；重复键后者生效；值可含 `=`（按第一个 `=` 切分）；**值不得含 `|`**——唯一生产者 `encode_meta` 出口拒绝，CLI 报错退出、不发残帧；`--after-select` 空 id 拒绝，`--after-title` 允许空串。

通信安全防御：为防恶意或卡死的客户端阻塞主渲染循环，引擎为 IPC 连接强制设置读写超时（2秒），并复用 512KB 硬限制防止 OOM。

双向异步闭环：引擎通过"信号"向外广播状态（如 quit_request），外部脚本通过"IPC"向内操控 UI（如 @exit, @layout-show）。两者在代码层面完全解耦，形成"终端无头浏览器"的双向通信通道。

### 6.1 组件数据更新
```bash
./generate-data.sh | stree update MainTree   # 重建 Tree 内存结构 + 广播选中 + 触发 load
echo "Loading..." | stree update Preview    # 直接替换 View 缓冲区 (纯文本)
echo "[ERR] ..." | stree update Status       # StatusBar 临时消息推送（3秒后过期）

# 多端模式：跨 shell 操作指定 daemon 实例（从注册表解析 sock）
./generate-data.sh | stree update --key mysession MainTree
# 定向数据面：写入指定端身份的持久分区（缺省 = 全局分区，与旧版逐位一致）
./generate-data.sh | stree update --key mysession --sink "$STREE_CLIENT_KEY" MainTree
多端模式下的定向更新：
当多个终端连接到同一个 Daemon 时，使用 --sink 参数可以确保数据只推送到特定的终端分区，避免干扰其他用户的视图。
./scan.sh | stree update --key fm --sink "$STREE_CLIENT_KEY" MainTree
```

**数据面分区（V5.0）**：attach 客户端连接时以端身份（`client_key`）登记；引擎为每个端身份维护 Tree 数据的**持久分区**——`--sink` 定向写入后，该端的渲染、导航、状态栏指标与 emit 载荷全部按分区取数，其余端不受影响。无分区的端读全局分区。典型用法：静默脚本用 `$STREE_CLIENT_KEY` 回填 `--sink`，让批量操作的反馈只出现在发起端的屏幕上（重连换 sid 不失忆，分区以 client_key 为键持久存在）。

#### 流式推送：`--follow` / `--pixels` / `--nul`（Phase 1-2）

`stree update` 默认是一次性模式：stdin 读到 EOF 算一帧，回 `OK` 后断开。流式场景（动画、日志尾随、实时指标）需要保持连接持续推帧：

```
文本流：默认行分隔，一行一帧（适合单行状态/计数/进度）
tail -f /var/log/syslog | stree update LogView --follow

文本流：多行帧，以 NUL 分隔（适合整块日志、ASCII 动画）
while :; do render_wave; printf '\0'; sleep 0.033; done | stree update Wave --follow --nul

像素流：每帧 WH4 字节裸 RGBA，引擎按窗格重采样渲染（适合动画、图形）
./triangle 40 40 | stree update Tri --follow --pixels 40x40
```

**参数语义**：

| 参数 | 帧边界 | 内容类型 | 适用场景 |
|---|---|---|---|
| `--follow` | 行分隔（`\n`） | UTF-8 文本 | 单行状态、日志尾随 |
| `--follow --nul` | NUL 分隔（`\0`） | UTF-8 文本（可含换行） | 多行文本块、ASCII 动画 |
| `--follow --pixels WxH` | 定长（W×H×4 字节） | 裸 RGBA | 动画、图形（引擎重采样） |

**`--pixels` 的设计意图**：producer 吐原始像素字节，引擎按本端窗格尺寸**重采样**成半块 cell（`▀`，fg=上半像素，bg=下半像素）。producer 不需要知道终端尺寸、光标、escape 序列——**光栅化归合成器**。拖窗格改大小时画面自动跟着缩放，producer 完全无感。

**流式契约**：

- 所有流式帧自动带 `stream=1` meta 标记，引擎**不清零滚动**（否则 30fps 推送会让视图永远锁在顶部）。
- 同 target 的多帧在 16ms tick 内到达时，引擎按 **latest-wins** 合并（只保留最后一帧），防延迟堆积。
- 连接保持直到 producer EOF 或 socket 错误。

**像素流约束**：

- 单帧上限：`W*H*4 ≤ MAX_DATA_SIZE/2`（约 256KB 原始 → 约 256×256 像素）。
- base64 编码开销 33%（6.4KB → 8.5KB），对 40×40 RGBA 完全无感。
- Pixels 视图**必须用固定/百分比布局**，别用 `auto`（内容行数报 1，auto 会塌成一行）。
- alpha 通道被忽略（RGB only，无透明合成）。

**`--nul` 与 `--pixels` 互斥**：两者是两种帧定界策略，同时传时 `--pixels` 优先（定长读），`--nul` 被忽略。



#### 单帧原子更新：`--after-select` / `--after-title`（P13）

一次逻辑变更（如文件管理器的 cd-up）常常要同时"换数据 + 重定位选中 + 改标题"。分帧提交时每一帧各自触发重算与重绘，快速连按必然渲染出中间帧（闪烁）；daemon 多端下帧间隙还是其他端交错写入的竞争窗口。P13 把元指令收编为 meta 段，一帧表达完整意图：

```bash
# 数据 + 选中 + 标题，一帧原子提交（单次重绘，渲染只见收敛态）
./scan.sh | stree update --sink "$STREE_CLIENT_KEY" MainTree \
    --after-select "$new_id" \
    --after-title "$(basename "$PWD")"
```

**应用时序**（全局路径在一个 handler 栈内顺序完成，脚本可依赖的契约）：

1. data 载荷落地（数据集重建，旧选中保持）；
2. `select` 覆盖全局选中：id 有效 → 生效；失效 → debug 日志 + 安全回退（idx 钳制到新数据集，不跳行 0）；
3. `title` 落全局 `title_override`；
4. 选中再验证（revalidate）后，有效的 `select` **重锚全部活动端的选中覆盖层**（P13b）——压过各端本地导航留下的演示态（设计推演见 ARCHITECTURE.md §8.8）；
5. broadcast / emit / mark_dirty 各一次——**渲染管线只见收敛态**。

分区路径（带 `--sink`）时序同构：分区写入/播种 → `title` → 分区选中重校验 → `select` 契约覆盖（排在播种之后、广播之前）→ 逐端只广播最终态。

**事务性**：data 载荷解析失败 → 同帧 select/title 整体不应用（留 debug 日志），不存在半应用帧。**失效不静默**：`--after-select` 给出不存在的 id 时，数据与标题照常生效，光标按回退契约停在安全行，引擎侧留 debug 痕。

与 §6.2 独立指令帧的关系：`@select` / `@title` 保留，适合"只动选中/标题、不 ship 数据"的场景；`--after-*` 适合数据变更与选中/标题属于同一意图的场景。套件侧一次刷新通常封装为单帧调用（stree-fm 的 `suite_fm_refresh_sync` 即"数据+选中+标题"三合一的参考实现）。

#### View 图形透传协议 (STREE_GRAPHIC)
若需向 `View` 组件（如预览面板）推送二进制图形数据（如 Sixel、Kitty 图形协议字节流），数据流必须以特定头部声明：
```bash
printf "STREE_GRAPHIC\n" | cat - <(chafa -f sixel image.jpg) | stree update Preview
```
- **识别机制**：引擎读取 `View` stdout 时，若前 15 字节匹配 `STREE_GRAPHIC\n`，则判定后续数据为二进制图形流。
- **内存处理**：引擎将剥离头部，剩余字节作为 `Vec<u8>` 原始保留在内存中，**绝不进行 UTF-8 校验或 `lines()` 扫描**，彻底消灭大图导致的 CPU 阻塞。
- **渲染机制**：渲染时引擎将绕过双缓冲字符 Diff，直接通过 PTY 将字节流 `write_all` 给终端。并在绘制前强制用空格擦除物理背景，防止旧图残影。
- **进程组强杀**：若 View 绑定的外部预览脚本执行过慢（如视频缩略图生成），引擎在收到新的选中项变更时，会通过 `libc::kill(-pgid, SIGKILL)` 强杀上一个还在运行的预览进程树，防止孤儿进程堆积导致系统卡顿。

**图形数据体积防御 (防 PTY 阻塞)**：终端 PTY 管道缓冲区极小（通常 16KB~64KB）。若一次性写入过大的图形数据（如全屏 4MB Sixel），将瞬间撑爆管道触发"背压"，导致引擎主线程被操作系统强制挂起，引发严重卡顿和按键事件丢失。

**强制契约**：外部脚本在生成 Sixel 等图形字节流时，**必须**限制最大输出分辨率（建议宽度不超过 120 字符，高度不超过 40 字符，数据量控制在 200KB 以内）。若需预览超高清原图，建议在外部脚本中先进行 `downscale` 降采样，或通过环境变量检测终端是否支持 Kitty Graphic Protocol (KGP) 等异步图层协议。引擎底层对 Sixel 模式不提供异步分块写入，严格遵守体积约束是保证 TUI 丝滑流畅的唯一途径。

### 6.2 系统控制指令
以 `@` 开头的 target 被视为系统指令，处理完毕后直接返回，不走数据更新逻辑。

| 指令 | 格式 | 行为 |
| :--- | :--- | :--- |
| `@exit` | `stree update @exit` | 请求引擎优雅退出。 |
| `@layout-reset` | `stree update @layout-reset` | 清空拖拽物理锁，从蓝图快照完全重建 AST。 |
| `@layout-show` | `stree update "@layout-show HelpMenu"` | 显示指定图层。 |
| `@layout-hide` | `stree update "@layout-hide HelpMenu"` | 隐藏指定图层。 |
| **`@select`** | `stree update "@select LeftTree docs"` | **强制指定 Tree 的选中 ID（触发焦点跳转与视图滚动，恢复空间记忆）。** 经 `--sink` 路由到分区；随数据帧捎带的等价形式见 §6.1 `--after-select`。 |
| **`@title`** | `stree update "@title LeftTree $PWD"` | **动态修改 Tree 的边框标题（上下文感知，仅对 Tree 生效）。** 标题平面全局（各端共享，末写者胜）；随帧捎带形式见 §6.1 `--after-title`。 |
| **`@set-var`** | `stree update "@set-var KEY VALUE"` | **向引擎注入自定义变量，供 StatusBar 的 `{stree_var_KEY}` 占位符渲染。** |

---

## 7. 样式与主题引擎

支持 TrueColor 十六进制（`#a9b5d5`）和 3 位简写（`#fff`）。

### 7.1 数据状态颜色 (`--status-col`)
```bash
--status-col "live=white,archived=gray,^fail.*=red,bold,__marked__=#c93b3b"
```
- **匹配语义**：按逗号拆分 Tags，任意标签命中规则即生效。
- **优先级**：颜色覆盖（后匹配覆盖先匹配），粗体累加（任意规则命中 `bold` 即生效）。
- **模式**：含 `^`, `*`, `.`, `+`, `?`, `[` 的 pattern 自动编译为正则，失败降级精确匹配。
- **内置规则**：`__marked__` -> `red,bold`。

### 7.2 UI 框架颜色 (`--ui-colors`)
格式 `key=value` 逗号分隔。支持键：`border_focused`, `border_unfocused`, `view_focused`, `view_unfocused`, `statusbar_fg`, `input_prefix`, `input_buffer`, `selected_bg`, `error_fg`, `error_bg`, `empty_data_fg`。

---

## 8. CLI 参数与环境变量

### 8.0 子命令（多端模式，V5.0）

除单机模式外，引擎支持"一个无头 daemon + 多终端投影"的运行形态：

| 子命令 | 格式 | 行为 |
| :--- | :--- | :--- |
| `--daemon` | `stree --daemon <key> [正常声明...]` | 无头守护模式：拉起 setsid 子进程并以 key 注册；父进程等就绪后退出（退出码透传）。daemon 跳过 stdin（无 TTY 可读），数据集必须由 `--tree "Name:cmd"` 提供。 |
| `attach` | `stree attach <key>` | 投影：连上 daemon，把当前终端变成它的屏幕（上行键盘/鼠标/resize，下行渲染帧）。 |
| `ls` | `stree ls` | 列出注册表中的 stree 实例（ping 探活）。 |
| `kill` | `stree kill <key>` | 向运行中的 daemon 发送 SIGTERM，走统一 daemon_shutdown 收口（清 socket + 注册表）。 |
| `update` | `stree update <target> [--key <key>] [--sink <client_key>] [--after-select <id>] [--after-title <text>] [--follow] [--pixels WxH] [--nul]` | 见 §6.1。`--key` 从注册表解析 sock（缺省用 `$STREE_SOCK`）；`--sink` 定向写该端身份的持久分区；`--after-select` / `--after-title` 把选中/标题作为 meta 段与数据同帧原子提交；`--follow` / `--pixels` / `--nul` 启用流式推送（§6.1 流式推送段）。 |

**多端焦点语义**：TAB/悬停/点击只影响本端（投影覆盖层）；`@focus`、图层显隐自动聚焦、浮层焦点恢复等 operator 操作写全局账本。各端合成读数 = 本端覆盖层 || 全局账本。daemon 下 `q` = 断开当前投影（会话继续，其他端不受影响）。

### 8.1 全局选项
| 参数 | 类型 | 默认值 | 说明 |
| :--- | :--- | :--- | :--- |
| `--relations` | String | 无 | 关联表文件路径 |
| `--layout` | 可重复 | `area:Main` | 布局声明（顺序即 Z 轴） |
| `--tree` | 可重复 | 无 | Tree 组件声明 |
| `--view` | 可重复 | 无 | View 组件声明 |
| `--statusbar` | 可重复 | 无 | StatusBar 组件声明 |
| `--input` | 可重复 | 无 | Input 组件声明 |
| `--on` | 可重复 | 内置默认 | 绑定按键/信号到行为，格式 `Where:What=Do` |
| `--border-chars` | 可重复 | 无 | 自定义边框字符，格式 `Name:┌┐└┘│─`（按窗口名作用域；6 个字符依次为左上/右上/左下/右下/竖线/横线，不可有空格分隔） |
| `--status-col` | String | `""` | 数据状态颜色规则 |
| `--ui-colors` | String | `""` | UI 框架颜色主题 |
| `--select` | String | 无 | 启动时预选指定 ID |
| `--no-mouse` | Flag | false | 禁用鼠标 |
| `--scroll-step` | u8 | `1` | 滚轮每次移动行数 |
| `--max-lines` | usize | `1000` | View 输出最大行数（超出截断并 kill） |
| `--daemon <key>` | String | 无 | 无头守护模式（见 §8.0） |

### 8.2 环境变量与信号
| 变量 / 信号 | 作用域 | 描述 |
| :--- | :--- | :--- |
| `$STREE_SOCK` | 引擎 → 子进程 | Unix Domain Socket 路径（daemon 模式下由注册表解析替代） |
| `$STREE_CLIENT_KEY` | 静默脚本/子进程 | 发起端身份（V5.0）：脚本回填给 `stree update --sink` 实现定向写；空串等价缺省（全局分区） |
| `$STREE_DUMP_FRAMES` | 引擎（调试） | 设为文件路径时，把 sink 0 每帧渲染后的文本层落盘，供重构回归逐帧 diff |
| `$STREE_DISABLE_VIEW_CACHE` | 引擎（调试） | 设为 `1` 或 `true` 时关闭视图渲染缓存（Phase 3），用于回归排障。默认开启缓存 |
| `$FORCE_COLOR` | 子进程 | 设为 `1`，强制子进程输出颜色 |
| `$CLICOLOR_FORCE` | 子进程 | 设为 `1`，兼容更多工具 |
| `$TERM` | 子进程 | 设为 `xterm-256color` |
| `SIGUSR1` | 引擎 | 触发全局重载（重新执行 Tree 数据源命令与关联表读取） |
| `SIGINT` | 引擎 | 优雅关闭。清理 socket，恢复终端状态 |

### 8.3 Panic 安全与退出
引擎注册自定义 panic hook：禁用 Raw Mode → 禁用鼠标 → 离开 Alternate Screen → 显示光标 → 清理 `$STREE_SOCK`。
优雅退出时，引擎将最终选中节点的 ID 输出到 stdout。

---

## 9. 架构红线

1. **业务隔离**：引擎绝不硬编码业务语义，只理解 ID、Display、Path、Tags。
2. **状态解耦**：引擎不持久化业务状态，重启后重置。业务状态 100% 由外部脚本管理。
3. **机制优于策略**：提供标签匹配机制但不定义标签含义；提供 IPC 通道但不定义推送格式。
4. **主循环纯洁性**：主循环只消耗在纯计算上。物理 I/O 剥离到子进程或后台线程。
5. **动态语义降级**：底层算法纯粹。高级动态语义（如 `Auto`）必须在渲染前降级为静态类型注入字典，底层 Flexbox 数学算法绝不为特定特性妥协。
6. **异步挂起队列优先**：严禁同步触发跨组件级联广播。状态变更推入挂起队列，由主循环在安全时间点统一 `flush`。
7. **极限防御**：所有物理坐标计算使用饱和运算防 Panic；历史帧状态继承必须经过 `clamp` 边界重校验；遭遇不可恢复错误时通过 panic hook 安全退出。
8. **焦点与交互解耦**：引擎将键盘焦点与鼠标悬停分离。通过 `nohover:` 和 `nofocus:` 前缀，允许组件仅接受滚轮滚动而不夺焦或不可聚焦，保障复杂 TUI 布局的空间多路复用体验。
9. **I/O 绝对异步化**：任何静默执行（@）的外部脚本必须丢入后台线程。切断主线程与子进程生命周期的强绑定，防止脚本反向调用 IPC 时产生死锁。
10. **模态隔离纯视觉化**：所有的弹窗、输入框覆盖只是渲染槽位的临时替换。后端状态机永远保持运转，不暂停、不快照、不干涉。

---

## 10. 异步边界与防死锁契约 (必读)

引擎与外部脚本的混合执行模型极其强大，但若不遵守异步边界契约，极易引发主线程死锁或状态机混乱。以下是必须严格遵守的固定用法：

### 10.1 交互式脚本严禁回调 IPC (绝对红线)
当 `--on` 绑定的脚本**不带 `@` 前缀**时，引擎会挂起 TUI，**阻塞主线程**等待脚本退出。
* **死锁场景**：如果脚本内部调用了 `stree update` (如推送状态栏消息或刷新面板)，引擎主线程正在等待脚本退出，根本无法处理 IPC 请求，导致双方互相等待，终端彻底卡死。
* **正确用法**：交互式脚本（如 `vim` 编辑文件）执行完毕后，**只能修改底层数据文件**（如 TSV、日志）。脚本 `exit 0` 后，引擎会自动恢复 TUI，并因检测到底层数据变化或自动触发 `refresh_engine_state` 来拉取最新数据。
* **禁止指令**：在无 `@` 脚本中严禁出现 `stree update`、`stree @select`、`ipc_ok` 等任何 IPC 调用。

### 10.2 静默脚本 (`@`) 的状态同步策略
当绑定脚本带 `@` 前缀时，引擎将其丢入后台线程异步执行，不阻塞主循环。
* **自动刷新机制**：引擎在静默脚本成功退出（`exit 0`）后，会自动触发 `trigger_reload()` 重新加载数据源。
* **即时反馈**：如果需要在不退出脚本时更新 UI（如批量操作时实时显示红标），可以在脚本内部调用 `stree update MainTree` 和 `stree update "@set-var ..."`。因为主线程没被阻塞，IPC 请求能被正常处理。
* **清理状态**：静默脚本在完成破坏性或批量操作后，应直接清理外部状态文件（如 `: > mark_pool`），并推送一次 UI 刷新，让状态变更即时生效。

### 10.3 状态分层管理 (内部 vs 外部)
* **引擎内部状态**：焦点位置、选中项 ID、滚动偏移、图层显隐。这些状态必须通过引擎的系统指令（如 `@select`、`@layout-show`）或内部指令（`__DOWN__`）来修改，绝不能由外部脚本直接重写引擎内存。
* **业务外部状态**：文件标记池、剪贴板、书签列表、笔记拓扑关系。这些状态必须由外部脚本通过文件系统（如 `~/.config/stree-fm/mark_pool`）管理。在 `SourceCmd` 生成 TSV 流时，读取这些外部状态文件并附加为 `Tags`（如 `__marked__`），从而实现 UI 渲染与业务逻辑的解耦。引擎对此过程完全无感。

