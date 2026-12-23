# stree

> 纯 Unix 管道驱动的声明式终端 TUI 响应引擎。

`stree` 是一个通用的终端树形视图引擎。它不绑定任何特定业务，不硬编码任何业务逻辑。它的职责极其纯粹：接收标准化的 TSV 数据流与关联表，将其渲染为可交互的多面板 TUI，并将用户的交互意图精准路由给外部脚本。

你可以把它理解为 **`fzf` 的树形多维升级版**：`fzf` 让 shell 脚本拥有交互选择能力，`stree` 让 shell 脚本拥有带预览、带层级、带状态样式的交互树能力。它是构建终端知识库、进程树、日志浏览器或任何结构化数据浏览器的通用底座。

**本 README 的目标**：让一个没读过源码的人，在 15 分钟内建立正确的心智模型，并跑通第一个自己的应用。完整的字段级契约在 [CLI.md](./CLI.md)，声明语法教程与设计取舍在 [MECHANISMS.md](./MECHANISMS.md)，内核设计推演在 [ARCHITECTURE.md](./ARCHITECTURE.md)。

---

## 文档地图：该读哪份

| 文档 | 回答的问题 | 什么时候读 |
| :--- | :--- | :--- |
| **README.md**（本文件） | stree 是什么、怎么思考它、怎么跑通第一个应用 | 第一次接触 |
| **CLI.md** | 每个参数的严格契约：完整文法、全量占位符表、内部指令全集、异步防死锁规则 | 写真实应用、查字段时 |
| **MECHANISMS.md** | 声明语法为什么长这样、每个前缀的动机、容易踩的坑 | 声明写了没生效、想理解取舍时 |
| **ARCHITECTURE.md** | 内核的每个技术决策背后的工程推演 | 读源码、做贡献时 |
| **SUITE_DEV.md** | 在 daemon/多端模式下写脚本的正确姿势：端身份三层优先级、`--sink` 分区契约、两层选中模型（覆盖层 ‖ 全局）、状态文件键控、**单帧原子更新 (`--after-select` / `--after-title`) 的时序契约**、排障 | 给 stree 写应用（Suite）、脚本在多端下行为怪异时 |

---

## 1. 30 秒心智模型

stree 的一切设计都源于一条职责边界：

| 引擎负责（Rust，零延迟） | 外部脚本负责（你的业务） |
| :--- | :--- |
| 渲染、双缓冲 Diff、ANSI 透传 | 数据从哪来（`--tree` 的源命令） |
| 焦点、选中、展开、滚动、输入缓冲 | 点了之后干什么（`--on` 绑定的命令） |
| 布局计算、拖拽重组 | 数据什么时候变（脚本算完 IPC 推回来） |
| 事件路由、异步执行框架 | 状态持久化、标记池、一切业务语义 |
| 多端投影（V5.0/V5.1）：daemon + attach，各端焦点/选中/滚动/预览互不串扰 | 多端业务分区（`update --sink`，按端写数据） |

数据流是一个闭环：

```text
                    TSV 数据流（4 列）
   你的脚本 ────────────────────────▶  stree 引擎
      ▲                                  │
      │  用户交互意图（key/鼠标）          │  渲染 TUI
      │                                  ▼
      └────── stree 执行你绑定的命令 ◀── 用户按键/点击
              （或脚本主动 IPC 推数据）
```

引擎**不持有业务状态**：没有"这是文件还是进程"的概念，只有 ID、Display、Path、Tags 四列。重启即重置；持久化是脚本的责任。

---

## 2. 快速上手：三步跑通

### 第 1 步：造数据

任何能输出 4 列 TSV 的命令都是合法数据源（`awk`、`find`、`ps` 都行，这里用 heredoc 演示）：

```bash
mkdir -p /tmp/notes
echo "# Ideas" > /tmp/notes/idea.md
echo "# Rust"  > /tmp/notes/rust.md

cat > /tmp/notes.tsv <<'EOF'
notes   Notes   /tmp/notes      folder
notes/idea.md   Ideas   /tmp/notes/idea.md      note,live
notes/rust.md   Rust Notes      /tmp/notes/rust.md      note,live
archive.md      Archive /tmp/notes/archive.md   archived
EOF
```

四列依次是 **ID / Display / Path / Tags**（制表符分隔）：ID 是树形关联的主键，Display 给人看，Path 给机器用（透传给你的命令），Tags 给样式引擎匹配。

### 第 2 步：造关联表（可选）

没有它就是平铺列表；有了它，平铺列表变成可折叠的树：

```bash
cat > /tmp/notes-rel.tsv <<'EOF'
notes   notes/idea.md
notes   notes/rust.md
EOF
```

两列：`Parent_ID \t Child_ID`。

### 第 3 步：启动

```bash
stree \
  --layout "vertical(horizontal(area(30%)[box,drag]:MainTree, area(70%)[box]:Preview), area(1)[none]:Status)" \
  --relations /tmp/notes-rel.tsv \
  --tree "MainTree:cat /tmp/notes.tsv" \
  --view "nohover:Preview:cat {path}" \
  --statusbar "Status:[{stree_idx}/{stree_visible}] {stree_display}" \
  --on "enter=vim {path}"
```

逐行拆解：

| 片段 | 含义 |
| :--- | :--- |
| `--layout "vertical(horizontal(...), area(1)[none]:Status)"` | 上方左右两个窗口（30% / 70%，左边框可拖拽），下方 1 行高的无边框状态栏 |
| `--relations /tmp/notes-rel.tsv` | 父子关系表；删掉这行，树就退化成平铺列表 |
| `--tree "MainTree:cat /tmp/notes.tsv"` | Tree 组件挂到 `MainTree` 窗口；`cat ...` 是数据源命令（启动与 SIGUSR1 热重载时执行） |
| `--view "nohover:Preview:cat {path}"` | View 组件挂到 `Preview` 窗口；`nohover:` = 鼠标划过不抢焦点；`{path}` 每次选中变化替换为选中节点的 Path，异步执行 |
| `--statusbar "Status:..."` | 状态栏挂到 `Status` 窗口；`{stree_idx}` / `{stree_visible}` 每帧替换 |
| `--on "enter=vim {path}"` | 按回车用 vim 打开：stree 让出终端，vim 退出后自动恢复并重载数据（阻塞模式，§7） |

> `area(1)[none]:Status` 的意义：布局语法把**几何尺寸 `()`** 与**视觉边框 `[]`** 解耦——1 行高的窗口不需要边框，带边框的窗口不该被边框吃掉内容高度，引擎自动扣除。这就是"正交声明"。

按 `q` 退出，最终选中的 ID 会输出到 stdout——所以你可以写 `selected=$(stree ...)` 直接接住它，这就是 stree 与 shell 之间的最后一截管道。

**新手第一个坑**：组件声明里的挂载名（`MainTree`、`Preview`、`Status`）必须与 `--layout` 里的窗口名**完全一致**。写错了不报错——组件对象存在，但找不到渲染位置，静默不显示。这是声明式的代价：错误不会崩，只会"没效果"。排查顺序永远是：先对名字，再查冒号切分（§5 的语法总览表）。

---

## 3. 数据协议

### 3.1 实体数据流：4 列 TSV

```text
ID \t Display \t Path \t Tags
```

| 字段 | 约束 | 引擎行为 |
| :--- | :--- | :--- |
| **ID** | 非空，流内全局唯一 | 树形关联、选中记忆、IPC 定位的主键；重复 ID 保留最后一次出现 |
| **Display** | 任意 UTF-8 | 逐字渲染，ANSI 颜色码原样透传（引擎解析 ANSI 是为了正确截断，不理解颜色含义） |
| **Path** | 任意 UTF-8 | **不透明业务负载**：引擎不打开不解释，只在触发命令时通过 `{path}` 原样传递 |
| **Tags** | 逗号分隔标签集 | 仅供样式引擎匹配，**绝对不参与搜索**（防止元数据匹配出"幽灵结果"） |

**为什么是 TSV、为什么恰好 4 列**：制表符在自然文本中几乎不出现，无需转义，`awk`/`cut` 零成本处理；少于 4 列表达不了"树形交互"的完整语义，多于 4 列意味着引擎开始理解业务——违背零业务侵入。这是协议的"最小完备"边界。

**防御性规则**：字段首尾空白强制 trim；空 ID 静默跳过；少于 4 列的行静默跳过；首行若为 `VERSION:x` 版本头则跳过。

### 3.2 关联表：从平铺到树

```text
Parent_ID \t Child_ID
```

- 未在任何关系中作为**子节点**出现的 ID 自动成为根节点（按字母序排列）。
- 环引用会被截断并记录警告（这是渲染安全防御，不是业务校验）。

---

## 4. 布局声明

### 4.1 基本语法

```text
horizontal(子节点, 子节点, ...)   垂直/水平容器，递归嵌套
area(size)[border,drag]:Name      叶子窗口
```

| 部分 | 取值 | 说明 |
| :--- | :--- | :--- |
| `size` | `50%` / `3` / `auto:5` / `40,15` / 留空 | 百分比 / 绝对行列数 / 自适应高度（fallback 5 行）/ 二维绝对（浮动层专用）/ 留空则均分剩余空间 |
| `border` | `box`（默认）/ `line` / `none` | `line` 只有顶线（适合状态栏），`none` 完全无边框 |
| `drag` | 可选 | 允许该边框被鼠标拖拽。**相邻两个窗口都要声明**才能拖它们之间的分割线 |
| `Name` | 任意字符串 | 窗口名，组件挂载的锚点。**不能含 `:`**，建议 `a-zA-Z0-9_-` |

**示例**（来自快速上手）：

```text
vertical(
  horizontal(area(30%):MainTree, area(70%):Preview),
  area(1)[none]:Status
)
```

### 4.2 多图层与浮动窗口

每条 `--layout` 是一个图层，声明顺序即 Z 轴渲染顺序：

```bash
--layout "vertical(horizontal(area(50%):A, area(50%):B))"      # 第 0 层：全屏主界面
--layout "|@(10%,15%) area(80%,70%)[box]:HelpMenu"             # 第 1 层：初始隐藏的浮动窗
```

- 浮动窗口用 `@(x,y)` 声明**左上角锚点**，`area(w,h)` 声明**宽×高**——和基础窗口"area 是 flexbox 分配份额"的语义不同，这是刻意的：浮动窗不属于文档流，它需要绝对定位。
- `|` 前缀 = 启动时隐藏，配合 `__SHOW_LAYOUT__` / `__TOGGLE_LAYOUT__` 内部指令显示。
- 浮动窗自己声明 `[drag]` 即可四边拉伸（不需要邻居配合，因为它没有邻居）。

---

## 5. 组件声明

四种组件，都用"挂载名"对齐到布局窗口。**先看语法总览**——这是唯一需要背的规则：

| Flag | 文法 | 冒号切分规则 |
| :--- | :--- | :--- |
| `--tree` | `[前缀]* Name:SourceCmd` | 前缀循环剥离；名字 = 第一个剩余冒号之前；**命令段冒号安全** |
| `--view` | `[前缀]* Name:CmdTemplate` | 同上 |
| `--input` | `[instant:][search:] Name[Target]:Prompt:[@]Template` | 固定切两刀；**Prompt 不能含 `:`**；模板段冒号安全 |
| `--statusbar` | `Name:FormatTemplate` | 同 `--tree` |
| `--on` | `Where:What=Do` | 等号左侧按**最后一个**冒号切（Where 可含冒号） |

**通用约束**：组件名 / 窗口名 / keymap 名不能含 `:`；`keymap:` 与 `search-scope:` 的值也不能含 `:`；末段（命令、模板）冒号安全。违反不报错，直接解析错乱——这是声明语法目前最大的坑，命名守规矩就能完全避开。

### 5.1 前缀池（10 个，各组件只认自己的）

| 前缀 | 适用 | 作用 |
| :--- | :--- | :--- |
| `nohover:` | Tree, View | 鼠标悬停不夺焦（滚轮仍可滚动）。防误触 |
| `nofocus:` | Tree, View | 完全不可聚焦（Tab/方向键/悬停/点击全跳过）。纯展示面板 |
| `dragscroll:` | View | 启用鼠标拖拽内容区以滚动视图（仅限纯文本）。 |
| `click:` | Tree | 单击节点即触发 `click` 信号（默认需双击或 Enter 触发 `confirm`） |
| `focus:` | Tree | 获得键盘焦点时触发 `focus` 信号 |
| `nomark:` | Tree | 关闭引擎内置的 `__marked__` 标签渲染（标记完全交给你自己的脚本时用） |
| `keymap:` | Tree, View | 声明 Keymap 继承链，如 `keymap:default+bookmarks`（见 §6.4） |
| `tabwidth:` | View | Tab 展开的制表位宽度（默认 8）。预览 Tab 缩进的源码时对齐编辑器，如 `tabwidth:4`。Tree 写了会被忽略 |
| `instant:` | Input | 瞬时模式：任意字符键立即提交，专为 y/n 确认设计。**必须写在 `search:` 之前** |
| `search:` | Input | 实时搜索模式：输入时引擎原生模糊过滤目标 Tree，不执行提交模板 |
| `search-scope:` | Tree | 搜索范围：`all`（默认）/ `id` / `display` / `path`，可逗号组合。Tags 永不参与 |

> 注意：`--input` **只支持** `instant:` 和 `search:` 两个前缀。写了 `nofocus:`/`keymap:` 会被当成组件名的一部分，直接解析错乱。

### 5.2 `--tree`：树形数据组件

```bash
--tree "[前缀]* Name:SourceCmd"
```

`SourceCmd` 在**启动时和 SIGUSR1 热重载时**执行，stdout 必须是 4 列 TSV。树的一切交互状态（选中、展开、搜索过滤）由引擎内存管理，零 I/O。

### 5.3 `--view`：预览组件

```bash
--view "[nohover:][nofocus:][keymap:chain][tabwidth:N] Name:CmdTemplate"
```

- Tree 选中变化时**异步**执行命令（后台线程 + mpsc 通道），大文件预览不卡 UI。
- **防抖**：选中 ID 未变直接复用内存缓冲，万级节点滚动零 fork。
- **竞态保护**：慢命令返回时校验目标 ID，过期结果丢弃。
- `{width}` / `{height}` 展开为内容区实际尺寸（已扣边框），可用来生成自适应宽度的输出。
- **Tab 缩进**：`\t` 展开到下一个制表位，宽度由 `tabwidth:N` 控制（默认 8）。预览 C/Go 等 Tab 缩进源码时，用 `tabwidth:4` 对齐你的编辑器。

### 5.4 `--statusbar`：状态栏

```bash
--statusbar "Name:FormatTemplate"
```

模板里的 `{stree_*}` 占位符每帧替换（全量占位符表见 §8）。Input 激活时状态栏的物理区域被"视觉劫持"——底层组件照常运转，只是渲染槽位临时让给输入框。

### 5.5 `--input`：输入组件

```bash
--input "[instant:][search:] Name[Target]:Prompt:[@]Template"
```

- `Name[Target]`：组件名 + 劫持目标，**方括号紧跟名字，中间无冒号**。目标是某个窗口名（通常是状态栏）：`SearchInput[Status]`。
- `Prompt`：提示语，**不能含 `:`**。支持占位符：`{stree_targets}`（有选中=1）、`{stree_idx}`、`{stree_total}`、`{stree_visible}`、`{stree_var_KEY}`。
- `[@]Template`：提交时执行的命令。`@` = 静默异步执行（输入交互需要引擎保持前台响应，所以提交脚本几乎总该带 `@`）。
- 两种特殊模式：`instant:`（任意键即提交，y/n 场景）；`search:`（实时过滤 `Target` 窗口的 Tree，此模式可省略模板）。
- 输入框空了再按 Backspace = `Esc` 退出。

```bash
--input "search:SearchInput[Status]:/" \
--input "instant:QuitConfirm[Status]:Quit? (y/n):@${BIN_PATH}/brain-quit {input}" \
```

---

## 6. 事件绑定与交互

### 6.1 `--on`：一切的枢纽

```bash
--on "Where:What=Do"
```

- **Where** 是作用域（可空）。空 = 全局；写组件名 = 只在该组件聚焦时生效；写 keymap 名 = 只在声明了该 keymap 的组件上生效。
- **What** 是按键（`enter`、`ctrl-d`、`?`）或信号（`select`、`confirm`、`quit_request`...）。
- **Do** 是行为：以 `__` 开头 = 引擎内部指令（零进程开销，内存直改状态）；否则 = 外部命令（shell 执行，支持占位符）。

```bash
--on "enter=vim {path}"                        # 全局按键 → 外部命令
--on "q=__EXIT__"                              # 全局按键 → 内部指令（其实已是默认）
--on "MainTree:e=__EXPAND__"                   # 组件作用域：只对 MainTree 生效
--on "quit_request=__ACTIVATE_INPUT__ QuitConfirm"   # 信号 → 弹出 y/n 确认
--on "F1=__TOGGLE_LAYOUT__ HelpMenu"           # 内部指令切换浮动层
```

**解析规则**：`Where:What` 按**最后一个冒号**切。这允许作用域名本身含冒号（`--on "A:B:enter=do"` 的 Where 是整个 `A:B` 字符串），也意味着绑定可以写给"还不存在的组件"而不会报错——运行时找不到这个作用域就自然不触发。

**信号池（8 个）**：

| 信号 | 触发时机 | 备注 |
| :--- | :--- | :--- |
| `select` | Tree 高亮移动 | 防抖 200ms：快速滚 10 项只触发 1 次，保护你的预览脚本 |
| `click` | 单击节点 | 需 Tree 声明 `click:` |
| `confirm` | 双击 或 Enter | 树的"确认"语义 |
| `right_click` | 右键单击/拖拽 | 连续触发，适合"刷漆式"批量标记 |
| `focus` | 获得键盘焦点 | 需 Tree 声明 `focus:` |
| `blur` | 失去键盘焦点 | 适合保存草稿类临时状态 |
| `load` | 引擎启动后 / IPC 刷新 Tree 后 | **小心**：load 绑定的命令若再推 update 给同一棵树，会形成循环 |
| `quit_request` | Esc 在最干净状态下按下 | 引擎拒绝自作主张退出，把决定权交给你的脚本 |

**常用内部指令**（全集见 [CLI.md](./CLI.md) §4.6）：

| 指令 | 行为 |
| :--- | :--- |
| `__EXIT__` / `__ESC__` | 退出 / 级联回退（关输入→关浮动层→清搜索→quit_request） |
| `__UP__` / `__DOWN__` / `__TOP__` / `__BOTTOM__` | 移动选中项 |
| `__EXPAND__` / `__ENTER__` | 展开/折叠 / 展开并触发 confirm |
| `__SCROLL_HALF_UP__` / `__SCROLL_HALF_DOWN__` | 半屏滚动（vim 风格，步长 = 可见行数一半） |
| `__SCROLL_LEFT__` / `__SCROLL_RIGHT__` | 水平滚 5 字符 |
| `__ACTIVATE_INPUT__ Name` | 激活输入框（劫持目标窗口） |
| `__SHOW_LAYOUT__` / `__HIDE_LAYOUT__` / `__TOGGLE_LAYOUT__ Name` | 控制图层显隐 |
| `__CYCLE_LAYER__` / `__TAB__` / `__FOCUS_*__` | 焦点切换 |
| `__NOOP__` | 吞噬按键：精准屏蔽全局绑定在某些组件上的穿透 |

### 6.2 默认键位

| 按键 | 行为 |
| :--- | :--- |
| `j`/`k`（或方向键） | 上下移动（Tree 移光标，View 滚内容） |
| `Ctrl-D` / `Ctrl-U` | 半屏滚动（vim 风格） |
| `h`/`l`（或左右方向键） | 展开/折叠 |
| `g` / `G` | 跳顶 / 跳底 |
| `H` / `L` | 水平滚动 |
| `Enter` | 展开/折叠 + confirm |
| `Tab` / `Ctrl-T` | 组件间切换焦点 / 跨图层切换 |
| `Ctrl-H/J/K/L` | 方向焦点切换（空间距离最近） |
| `Esc` | 智能级联回退，最干净状态时广播 `quit_request` |
| `q` | 退出（最终选中 ID 输出到 stdout）；daemon 投影下 = 断开本端屏幕，会话继续 |

注意两点历史变更：**多选标记已外置**（V4.0 起引擎不持有标记状态，`Space` 不再内置——用 `--on` 绑定你自己的标记脚本管理标记池）；**搜索不是内置键**（声明一个 `search:` Input，再把某个键绑到 `__ACTIVATE_INPUT__` 才有 `/` 体验）。

### 6.3 鼠标

| 操作 | 行为 |
| :--- | :--- |
| 悬停 | 切换焦点（`nohover:` / `nofocus:` 组件免疫） |
| 左键单击 | 选中 / 切换焦点 |
| 左键双击 | 展开/折叠 + confirm |
| 右键拖拽 | 连续触发 `right_click` 信号 |
| 滚轮 | **直接作用于悬停的窗口**（即使它没有键盘焦点），每次 `--scroll-step` 行 |

### 6.4 Keymap 继承链

同一个键在不同组件里应该干不同的事——`h` 在文件树里是"折叠"，在帮助窗里可能是"翻页"。Keymap 机制就是为此而生：

```bash
--view "keymap:float:HelpMenu:cat HELP.md"          # HelpMenu 窗口用名为 float 的键位表
--on "float:j=__SCROLL_HALF_DOWN__"                 # 给 float 表绑定按键
```

查找顺序（从高到低）：**组件名作用域绑定**（`--on "HelpMenu:e=..."`，永远最优先——它是你显式声明的，切 keymap 不会清掉）→ 组件声明的 keymap 链（从右往左）→ 全局默认表。

模态隔离：Input 激活或焦点在浮动层时，引擎切换为**严格查找**——只查当前 keymap 链，阻断向全局默认的回退穿透。这就是"在搜索框按 `h` 不会误触底层文件树"的保证，不需要手写 `__NOOP__` 防火墙（当然，精准拦截仍可用 `__NOOP__`）。

---

## 7. 双轨制执行模型

终端只有一个，引擎和外部命令都想拥有它。stree 的解法是两条轨道：

| 模式 | 写法 | 终端控制权 | 适用 |
| :--- | :--- | :--- | :--- |
| **默认（阻塞）** | `--on "enter=vim {path}"` | 交给子进程 | 全屏交互工具：vim、less、fzf |
| **静默（`@`）** | `--on "ctrl-t=@switch.sh"` | 引擎保留，命令进后台线程 | 状态变更：归档、标记、推送消息 |

**为什么 `@` 模式必须重定向 /dev/null**：如果后台子进程继承了管道写端，引擎主线程会永远等不到 EOF——这是经典的 fd 继承死锁。stree 静默模式下切断 stdin/stdout/stderr 继承并用 `.status()` 收尸，从机制上杜绝。

**铁律**：阻塞模式脚本里**严禁调用 `stree update`**——引擎主线程在等你退出，你推的 IPC 没人处理，双向等待，终端卡死。阻塞脚本只改底层数据文件，退出后引擎自动重载。静默脚本则相反：它就该用 IPC 实时推送 UI 反馈。完整契约见 [CLI.md](./CLI.md) §10（**写真实业务前必读**）。

---

## 8. IPC 与状态注入

引擎启动时创建 Unix Socket，路径暴露在 `$STREE_SOCK`。外部脚本据此反向操控 UI：

```bash
# 1. 局部刷新：重建 MainTree 内存结构 + 广播选中 + 触发 load
./generate-data.sh | stree update MainTree

# 2. 直接推送纯文本到 View 缓冲区
echo "Loading..." | stree update Preview

# 3. 状态栏临时消息（3 秒过期）
echo "[ERR] file locked" | stree update Status

# 4. 系统指令（@ 开头，必须整体加双引号）
stree update "@select MainTree file_001"     # 强制选中（恢复空间记忆）
stree update "@title LeftTree $PWD"          # 动态改边框标题（仅 Tree）
stree update "@set-var MARKED_COUNT 5"       # 注入变量 → {stree_var_MARKED_COUNT}
stree update "@layout-show HelpMenu"         # 显示浮动层
stree update "@exit"                         # 请求优雅退出
```

### 原子更新：data + select + title 同帧（P13）

`stree update` 支持在数据帧上直接附带选中与标题，一次 IPC 完成数据落地、选中切换、标题更新——渲染管线只见收敛态，**彻底消除中间帧闪烁**：


```bash
./generate-data.sh | stree update MainTree --after-select file_001 --after-title "~/projects"
```

- `--after-select <id>`：数据落地后立即应用的选中项（同帧原子，优先级高于旧选中保持）。P13b 起，有效 id 会重锚**所有活动端**的本地选中——与 `@select` 语义对齐；id 失效则光标钳制原行，不跳第 0 行。
- `--after-title <str>`：同帧应用的树标题（等价 `@title`，但零中间帧）。
- `--sink <client_key>`：仍可叠加使用，走分区路径。

引擎在一个 handler 栈内严格按 `data → select → title` 顺序落地，随后广播。`@select` / `@title` 等单独命令仍可用（向后兼容），但**强烈建议脚本侧使用单帧形式**以避免多帧竞态。

**两层选中模型（P13b）**：daemon 模式下选中分两层——每端一份的**本地覆盖层**（j/k 导航、鼠标点击、`@select --sink`、分区 `--after-select` 写入）与**全局选中**（无 `--sink` 的 `@select` / `--after-select` 写入），渲染时覆盖层优先、全局兜底。P13b 之前，无 `--sink` 的 `--after-select` 只写全局层，会被各端 j/k 残留的覆盖层旧 id 遮住——典型症状：cd-up 推了 `--after-select`，某端高亮却停在旧行。修复后与 `@select` 语义对齐：有效 id 会写入每个受影响端的本地选中态（后续普通刷新保持的是新位置而非旧位置），本地移动选中不再"挡住"全局帧；想让某端保有自己的光标，帧必须走 `--sink` 分区路径。

这是"双向异步闭环"：引擎通过**信号**向外广播状态，脚本通过 **IPC** 向内操控 UI，二者在代码层完全解耦——相当于终端里的无头浏览器。

**View 图形透传**：`printf "STREE_GRAPHIC\n" | cat - <(chafa -f sixel img.jpg) | stree update Preview` 可向 View 推送 Sixel/Kitty 图形字节流。有严格的体积契约（≤200KB，防止 PTY 背压卡死主线程），详见 [CLI.md](./CLI.md) §6.1。

### 流式推送：动画、日志、实时指标（Phase 1-2）

`stree update` 默认是一次性模式。流式场景（动画、日志尾随）用 `--follow` 保持连接持续推帧：

```bash
# 文本流：一行一帧（单行状态、日志尾随）
tail -f /var/log/syslog | stree update LogView --follow

# 文本流：多行帧（整块日志、ASCII 动画）
while :; do render_wave; printf '\0'; sleep 0.033; done | stree update Wave --follow --nul

# 像素流：动画、图形（引擎按窗格重采样）
./triangle 40 40 | stree update Tri --follow --pixels 40x40
```

--pixels WxH：producer 吐裸 RGBA 字节（每帧 W×H×4 字节），引擎按本端窗格重采样成半块 cell（▀，fg=上半，bg=下半）。拖窗格改大小时画面自动跟着缩放，producer 完全不知道 resize 发生过。这是"引擎拥有光栅化"的设计——producer 只吐字节，不管终端。

```c
// cc -O2 tri_rgba.c -lm -o tri_rgba
#define _POSIX_C_SOURCE 199309L
#include <stdio.h>
#include <stdlib.h>
#include <math.h>
#include <time.h>
#ifndef M_PI
#define M_PI 3.14159265358979323846
#endif

/* 每帧输出 W*H*4 字节裸 RGBA。引擎重采样 + 半块渲染。 */
int main(int argc, char **argv)
{
    int width  = argc > 1 ? atoi(argv[1]) : 75;
    int height = argc > 2 ? atoi(argv[2]) : 42;
    int fps    = argc > 3 ? atoi(argv[3]) : 30;
    if (width < 1 || height < 1) return 1;

    unsigned char *frame = malloc((size_t)width * height * 4);
    if (!frame) return 1;

    float angle = 0.0f;
    long ns = 1000000000L / (fps > 0 ? fps : 30);

    for (;;) {
        float step = 2.f * (float)M_PI / 3.f;
        float cx = width * 0.5f, cy = height * 0.5f;
        float R = (width < height ? width : height) * 0.45f;
        float x1 = cx + cosf(angle) * R,            y1 = cy + sinf(angle) * R;
        float x2 = cx + cosf(angle + step) * R,     y2 = cy + sinf(angle + step) * R;
        float x3 = cx + cosf(angle + step * 2) * R, y3 = cy + sinf(angle + step * 2) * R;

        float det = (x1 - x3) * (y2 - y3) - (x2 - x3) * (y1 - y3);
        if (fabsf(det) < 1e-6f) { angle += 0.02f; continue; }
        float inv = 1.0f / det;
        float C0 = (y2 - y3) * inv, C1 = -(x2 - x3) * inv;
        float C2 = -(y1 - y3) * inv, C3 = (x1 - x3) * inv;

        for (int py = 0; py < height; ++py) {
            for (int px = 0; px < width; ++px) {
                int idx = (py * width + px) * 4;
                float dx = px - x3, dy = py - y3;
                float u1 = C0 * dx + C1 * dy;
                float u2 = C2 * dx + C3 * dy;
                float u3 = 1.0f - u1 - u2;
                unsigned char r, g, b;
                if (u1 >= 0 && u1 <= 1 && u2 >= 0 && u2 <= 1 && u3 >= 0 && u3 <= 1) {
                    r = (unsigned char)(u1 * 255 + 0.5f);
                    g = (unsigned char)(u2 * 255 + 0.5f);
                    b = (unsigned char)(u3 * 255 + 0.5f);
                } else {
                    r = g = b = 0;   // 三角形外 = 黑
                }
                frame[idx] = r; frame[idx+1] = g; frame[idx+2] = b; frame[idx+3] = 255;
            }
        }

        fwrite(frame, 1, (size_t)width * height * 4, stdout);
        fflush(stdout);   // 管道块缓冲，不 flush 引擎收不到

        angle += 0.02f;
        if (angle > 2.f * (float)M_PI) angle -= 2.f * (float)M_PI;
        struct timespec ts = { ns / 1000000000L, ns % 1000000000L };
        nanosleep(&ts, NULL);
    }
}
```

```
# 启动 stree，绑定按键触发三角形,按 t 键，三角形开始旋转。拖窗格边框改大小，画面跟着缩放
stree --layout "area:Tri" --view "Tri" --on "t=@sh -c './tri_rgba 40 40 30 | stree update Tri --follow --pixels 40x40'"
```


### 多终端：daemon 与投影（V5.0/V5.1）

一个引擎实例可以变成**无头 daemon**，让多个终端同时投它的屏——各端的焦点、选中、滚动、预览内容互不串扰：

```bash
stree --daemon fm --layout ... --tree "MainTree:cat t.tsv" --on ...   # 起无头 daemon（注册为 fm）
stree attach fm        # 另开终端：把当前终端变成 daemon 的屏幕
stree attach fm --session work   # tmux 式：同 session 的多端共享持久分区，重连恢复
stree ls               # 列出运行中的实例
stree kill fm          # 优雅关闭（清 socket + 注册表）

# 从任意 shell 操控指定实例：
stree update --key fm "@select MainTree file_001"                  # 旧形式（仍可用）
./gen.sh | stree update --key fm MainTree --after-select file_001  # 推荐：单帧原子，无闪烁
```

- 各端各看各的：TAB/悬停/点击只影响本端；`@focus`、图层显隐等 operator 操作是全局的。
- 选中是两层模型：本端覆盖层（j/k、点击、分区写入）优先渲染，全局选中兜底；全局 `@select` / `--after-select` 的有效 id 会重锚所有活动端的覆盖层（P13b），失效则钳制在原行。
- 绑定匹配与 `{window}` 读**本端生效焦点**——`--on "LeftTree:focus=..."` 永远匹配"你所在的窗格"，不是你刚离开的。
- 定向反馈：静默脚本环境自带发起端身份 `$STREE_CLIENT_KEY`，`stree update --key fm --sink "$STREE_CLIENT_KEY" MainTree` 可把数据只写到发起端。
- 身份默认随机（V5.1）：每次 `attach` 都是全新独立会话，多开互不污染；要恢复/共享状态（tmux 式），加 `--session work` 或在 wrapper 里 `export STREE_CLIENT_KEY=...`。
- 投影里按 `q` 只是断开本端屏幕，会话与其他投影继续跑。

完整契约见 [CLI.md](./CLI.md) §8.0，设计推演见 [ARCHITECTURE.md](./ARCHITECTURE.md) §8。

### 常用状态占位符

状态栏与模板可用的 `{stree_*}` 占位符（40 余个，全表见 [CLI.md](./CLI.md) §5.1）：

| 占位符 | 含义 |
| :--- | :--- |
| `{stree_idx}` / `{stree_visible}` / `{stree_total}` | 选中行号（1-based）/ 可见节点数 / 总节点数 |
| `{stree_id}` / `{stree_display}` / `{stree_path}` / `{stree_tags}` | 选中节点的四字段 |
| `{stree_search}` | 当前搜索词 |
| `{stree_scroll_v}` / `{stree_view_v}` | Tree / View 的纵向滚动偏移 |
| `{stree_focus}` / `{stree_mouse}` / `{stree_drag}` | 焦点窗口名 / 鼠标 ON/OFF / 拖拽状态 |
| `{stree_var_KEY}` | `@set-var` 注入的外部变量 |

命令模板里的业务占位符：`{id}` `{path}` `{display}` `{tags}` `{window}` `{input}` `{width}` `{height}` `{event}`。其中 `{ids}`/`{paths}` 等同于 `{id}`/`{path}`（含空格自动引号包裹）——**永远跟随当前高亮项**，标记池由你的脚本自管。

---

## 9. 样式引擎

### `--status-col`：标签 → 样式

```bash
--status-col "live=white,archived=gray,^fail.*=red,bold,__marked__=#c93b3b"
```

- Tags 按逗号拆分，任一标签命中规则即生效。
- 含 `^` `*` `.` `+` `?` `[` 的模式自动编译为正则，失败降级精确匹配。
- 颜色支持 8 个命名色 + 灰阶变体 + TrueColor（`#a9b5d5` / `#fff`）；`bold` 可叠加。
- **后命中覆盖先命中**——想让它赢，就把它写后面。
- 内置规则：`__marked__` → `red,bold`。

### `--ui-colors`：框架配色

```bash
--ui-colors "border_focused=#a9b5d5,border_unfocused=#565d7e,selected_bg=#242838,..."
```

11 个键一次性声明（边框/视图/状态栏/输入框/选中底色/错误提示/空数据），只支持 TrueColor，见 [CLI.md](./CLI.md) §7.2。

---

## 10. 架构红线

这些原则是 stree 内核的宪法，任何违反的变更都视为架构退化：

1. **不硬编码业务语义**：引擎只理解 ID、Display、Path、Tags。不理解"文件"、"归档"、"进程"。
2. **易失状态**：引擎严格管理 UI 状态但不持久化，重启即重置。持久化是业务层的责任。
3. **提供机制，不提供策略**：提供标签匹配机制但不定义标签含义；提供 `@` 静默机制但不定义命令逻辑。
4. **主循环纯洁性**：主循环只消耗在纯计算上，任何可能阻塞的物理操作剥离到子进程或后台线程。
5. **模态隔离纯视觉化**：弹窗与输入覆盖只是渲染槽位临时替换，后端状态永远运转，不暂停、不快照。
6. **结构防御属于渲染安全**：ID 去重、环截断、饱和运算、尺寸 clamp 是渲染器自保手段，不属于业务校验——业务正确性永远由脚本负责。

---

## 11. 性能特征

| 场景 | 表现 | 机制 |
| :--- | :--- | :--- |
| 万级节点树滚动 | 丝滑（零 I/O） | `cached_entity_id` 防抖，内存缓存命中 |
| 鼠标滚轮连续滚动 | 单次 fork | 批量位移合并，N 次滚动仅触发 1 次广播 |
| 预览大文件 | UI 不卡顿 | View 命令进后台线程，竞态保护丢弃过期结果 |
| `@` 静默切换 | < 5ms | 无 TTY 交接，无 Alternate Screen 切换 |
| 拖拽分割线 | 60fps | 运行时 AST 重组 + 覆盖注入，无重排闪烁 |
| 搜索过滤 | 内存级实时 | 纯内存遍历，无 I/O |

已知限制：SIGUSR1 全局重载会重新执行**所有** Tree 的源命令，超大数据集请用 `stree update <窗口名>` 定向刷新。

---

## 12. 安装与编译

```bash
git clone https://github.com/fajknli/stree.git
cd stree
cargo build --release
# 二进制位于 target/release/stree
```

无第三方 TUI 库依赖——渲染层直接基于 `crossterm` 原语手写，主循环单线程同步，无异步运行时。设计推演见 [ARCHITECTURE.md](./ARCHITECTURE.md)。

---

## License

MIT
