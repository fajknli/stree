# STEP-P6 — tile 松手跨端收敛：指纹补 AST + 收敛不变量探针

> 前置：P5 已上。用户担忧：tile border 拖拽松手后各端按百分比收敛，"百分比反算可能因端尺寸不同而视觉跳变"。
> 结论先行：**算法链数学健全**（数值推演证实），真 bug 是 **布局 AST 不进指纹** —— recalc/重组只改 AST，"先跑端"缓存永命中吃旧布局，松手收敛因此**端序不对称**（P5a 显隐同类病的根因面）。P6 = 指纹补 AST + 探针测试锁死收敛不变量。

## 1. 精度链全审计（结论：两侧算法健全）

**提交侧**（`recalc_node_percentages_recursive`，drag_surgery.rs:331）：
- 子内容尺寸 = 物理矩形 − `border.overhead()`（Box(2,2)/Line(0,1)，与 calc 的 `border_extra` 同轴同值 ✓）
- flex 子：`pct = (content×10000 + total/2) / total`（**万分比**，0.01% 精度）
- **末位吃余量**：`last = 10000 − Σ`，和恒等满额
- Absolute 声明子冻结保持（--layout 定尺寸语义，设计如此）

**反演侧**（calc 三阶段，layout/mod.rs:230+）：
- Phase1 基础分配（`flex_len × p / 10000` 取整）→ Phase2 undeclared 均摊 → **Phase3 最大余数法**（`exact_x10000 % 10000` 取小数部、余数格给最大者）
- Σ content = flex_len **精确**，累计坐标构造性保证**无缝无叠**；每窗比例误差 <1 格（整格分配的数学下界）

**数值推演（双列 120×40，拖到 col 45）**：override 渲染 A=45/B=75 → recalc 提交 3707/6293bps → 清 override 重渲染：同画布最大余数法**零漂移**还原 45/75；80×24 画布 28+2/48+2 格，比例 0.375 = 拖拽意图精确。四象限嵌套同理成立。

** Absolute2D 语义**：tiled 拖拽写的是 `Absolute(内容宽)`（减 overhead），与 calc 一致；浮窗路径独立（P5b float_pct 已收敛）。

## 2. 真根因 —— AST 不进指纹（端序不对称的陈旧）

`layout_fingerprint` 此前只哈希 components + overrides（dims 戳门控）+ auto 桶 + P5a 显隐/float_pct。而 `force_recalculate_percentages`（重组时 + 松手时）**只改 AST 的尺寸声明**，`@layout-reset`/新 `--layout` 换层也如此 —— components 不变 → **他端 fp 不变** → 依赖链与 P5a 显隐完全同构：

- 同 tick 后跑端：靠 relayout 折算续供 → 看到新布局 ✓
- **先跑端**：下 tick `relayout_tick` 已被 render_all 消费、fp 未变 → 缓存命中 → **永久陈旧**，直到某个改 fp 的事件（点击/拖拽写 overrides）

用户机观察"松手后各端按百分比收敛"只发生在后跑端；先跑端要么不动（若未被别的 fp 变化碰巧救过），要么跳变时机随机 —— 与"视觉跳变"观感吻合。

## 3. 修法（2 hunks / 2 文件 / 211 行，其中 ~150 行是测试）

**P6a 指纹补 AST（app/mod.rs）**：`layout_fingerprint` 增加纯几何哈希（无分配）——
- 层：`len / visible / z_index / anchor(FullScreen|ScreenAbsolute{Coord})` / `float_pct`（P5a 已有，归并同循环）
- 节点递归：Window{name, border 种类, size 标签（复用 size_tag 万分比编码）}；Container{direction, percent, 子数, 递归}
- **容器 id 不进哈希**：`__c{N}` 是解析计数器生成，与几何无关（哈希它只会让 fp 随解析次数抖动）

任何 AST/层几何变化 → 全端 fp 变 → 缓存全失效，**与端序无关**。覆盖：recalc（重组+松手）、@layout-reset、@layout 换布局。

**P6b 收敛不变量探针（drag_surgery.rs 测试 mod，无需 Engine 实例）**——helper 三件套本就是无 self 关联函数，`parse_layouts + calc_window_rects + Engine::recalc_node_percentages_recursive` 纯函数驱动，锁死四个不变量：

| 不变量 | 断言 |
| --- | --- |
| ① 同画布往返 | 松手前后逐窗物理矩形漂移 ≤1 格（双列 + 四象限） |
| ② 跨画布比例保真 | 80×24 vs 120×40 拖拽意图比例差 <3% |
| ③ 满额 | 装 flex 窗的容器 Σ Percent == 10000（末位吃余量） |
| ④ 精确 tiling | 相邻窗共享边、右/下缘贴边（无缝无叠） |

## 4. 闸门（沙箱实测）

构建净；**38/38**（36 存量 + 2 探针，中途修了一处测试 helper 计数 bug：外层容器子为容器 sum=0，过滤后断言）；基线 7 场景 × 双跑一致（21 OK/DET）、与 P3 参考逐字节不变（fp 值变但只作自比戳，稳态命中行为不变）；patch dry-run + 往返逐字节一致。

补丁：`patch/stree-2a-stepP6-ast-fingerprint-convergence.patch`（基 = P5 树；dry-run 应报 2 文件 2 hunks）。

## 5. 设计保留（非 bug，勿"修"）

- **松手时他端的一次性比例迁移**：不同尺寸端拖拽中显示上次提交布局（P4 拍板，防不同宽高比抖动），松手收敛必然有一次过渡 —— 现在它是**精确比例**且**端序无关**的一次性迁移，不是抖动/跳变。
- **同尺寸端**：拖拽中实时跟随（戳匹配）+ 松手零/近零漂移（探针已锁 ≤1 格）。
- Absolute 声明子冻结：--layout 定尺寸语义。

## 6. 用户机冒烟（P6 后）

1. 双端不同尺寸，端 2 拖 tile 分隔条松手 → **端 1 下一帧内**按自身画布比例收敛（无需在端 1 按键/点击）；端 1 拖 → 端 2/3 立即（原有行为）。
2. 连续多次拖拽同一分隔线 → 两端布局始终等比例（目测无错位/缝隙/重叠）。
3. `@layout-reset` → 两端同步回 --layout 默认。
4. 浮窗回归：P5 行为不变（显隐端序无关 + 收尾两端收敛）。
5. tile 拖拽中他端行为不变（不同尺寸端拖拽中不动、松手收敛；同尺寸端实时跟随）。

## 7. 文件

无需新文件（用户贴的 baseline 与同源树逐行对齐确认过）。
