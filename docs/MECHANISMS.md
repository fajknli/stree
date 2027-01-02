# stree 声明机制（MECHANISM.md）

> **事实源**：`SNAPSHOT.md`（2027-01-01 18:52 采集）；**本文每条断言已于 2027-01-01 对照源码快照（2026-12-31）逐条核对**，与源码冲突处以源码为准并标明。快照未证且源码不能给结论的仍标 ❓待核。
> **分工**：`CLI.md` 严格契约 · `ARCHITECTURE.md` 设计哲学 · 本文＝**怎么声明 + 语法为什么长这样 + 声明会撞到哪些实现边界**。
> **标记**：⚠️ 当前实现边界／陷阱（会影响你的声明）· 🔒 勿退化（设计取舍，别「顺手修」）· ❓待核（源码不能给结论）· ✅ 好设计 · ❌ 坏设计（见「设计评价」总表）

## 本次修订摘要（对账用）

### 修订 1：对账快照（原文 → 快照口径）

| # | 原文 | 改为 |
|---|---|---|
| 1 | 窗口名「不加任何限制」 | 含 `( ) [ ] ,` 直接拒；空名拒；无名自动生成 |
| 2 | `area()` 3 种尺寸 | **5 种**；不支持 `WxH`；`auto` 默认 **1** 非 3 |
| 3 | 前缀池 10 个 | **12 个**（共享 7 + Tree 专属 3 + Input 内联 2） |
| 4 | 信号池 8 个 | **9 个**；警告里的 `load` 应为 `reload` |
| 5 | select「保证 200ms 必达」 | 尾沿补发成立，但 `force` 形同虚设；节流桶是**全局单桶** |
| 6 | init「不携带选中载荷」 | 启动 `--select` 先于首帧时 `{id}/{path}` **非空** |
| 7 | blur「适合保存临时状态」 | **当前 blur 脚本跑不了**（只执行内部指令，且内部指令被当程序名） |
| 8 | `--max-lines` 默认 1000／超限杀进程 | 默认 **1000**；超限 break + 追加截断提示，**不杀进程** |
| 9 | `--ui-colors` | 快照口径 `--ui-theme` **与源码冲突**：真名是 `--ui-colors`（clap 无别名） |
| 10 | `--status-col` 「找 `=` 和最后一个逗号」 | `split('=')` 全切 + **段内** `rfind(',')`；多 `=` 静默丢段 |
| 11 | `--border-chars` 恰好 6 字符 | **按位独立 fallback**：四角补空格、竖横补默认 |
| 12 | `search-scope` 逗号可组合 | `contains` 子串判定（`valid` 误启 id）；query 判空 trim 但匹配不 trim |
| 13 | SIGUSR1「relations 也重读」 | 重读失败被吞 → 树静默塌平；两处兜底语义**一致**（都是空 relations） |

### 修订 2：对照源码逐条核对（2027-01-01，504 条断言：413 正确 / 67 部分 / 16 错误 / 21 新增）

| # | 位置 | 原文 | 改为（源码结论） |
|---|---|---|---|
| 1 | §0.2 | `search-scope:foo` 缺冒号 → 组件名叫 `search-scope:foo` | 残留串再按首个冒号切成「名 `search-scope` + 命令 `foo`」，**命令真的会执行** |
| 2 | §1.3 | `-5.5` → `Some(55)` | → `Some(50)`（负号丢弃、小数第二位补 0）；小数分支同样先乘后 clamp |
| 3 | §1.5 | 容器百分比前缀 `50%(area:A,area:B)` | 语法是**括号内第一个逗号段** `horizontal(50%,area:A,area:B)`；前缀包裹写法不被识别 |
| 4 | §1.6 | phase0 把 Percent2D 算绝对 | Percent2D **不算绝对**（计入 `undeclared_count` 却拿不到 phase2 份额）——这正是 §1.9 双重缩放的根源 |
| 5 | §2.1 / §12.2 | `nomark:` 关掉 `__marked__` 渲染 | 只改 `{markable}` 指标；`__marked__` 标签**全仓无生产者**，规则是死规则 |
| 6 | §4 / §5 | 占位符含 `{stree_var_X}` | 视图命令与提交模板里**不展开**，只在状态栏指标与输入提示里替换 |
| 7 | §5 | 非 Tree 焦点时五个提示变量回退 `"0"` | 回退到**主树**的选中（`get_active_tree_name` 对非 Tree 焦点回退 `main_tree_name`）；只有完全没有树时才是 `"0"` |
| 8 | §5.2 | Ctrl-U = 杀到行尾 | Ctrl-U = **清空整行**；Ctrl-K 才是杀到行尾 |
| 9 | §6.3 | 标脏连带 StatusBar 的循环「三处」 | **六处**（mark_dirty / set_focus / set_focus_for_sink / 点击夺焦 / 悬停夺焦 / @set-var） |
| 10 | §8.6 | 「Esc 三级降级」 | 三级降级属于 `__ESC__`，**默认键位没有任何键绑到它**；默认 `esc` 绑的是 `__CLOSE_TOP_OVERLAY__`（栈空时 no-op） |
| 11 | §8.6 | `__TAB__ x` 落未知 → 告警 | 落 `None` 后**被当作外部命令执行**（程序名 `__TAB__`），多数路径无反馈；I9 的「告警 + 吞掉」只覆盖 `@` 指令 |
| 12 | §8.8 | 阻塞脚本同步调 `stree update` → 真死锁 | **不再死锁**（P-episode I1：前台绑定 spawn + 每 tick `try_wait`，交互期间 IPC 照常 apply 并回 `OK`）；同步推反而是推荐做法，检查清单 ③ 已过期 |
| 13 | §9.3 | relations 重读失败两处兜底「可能不同」 | **一致**：都 `unwrap_or_default()` → 空 relations → 树塌平且无日志 |
| 14 | §10.6 | 「编排次序固定：换代 → select → 标题」 | 全局帧如此；**分区帧是换代 → 标题 → select**，两者先后相反 |
| 15 | §12.4 | `\d+` 在正则盲区 | `\d+` 含 `+` 会走正则，不在盲区 |
| 16 | §13 / §15 | `--ui-theme`；`--max-lines` 超限杀进程 | 真名 `--ui-colors`；`--max-lines` 默认 1000、超限 break 不杀进程；`--scroll-step` 默认 1 |

附录 D 的 20 条待核项已**全部**对照源码给出结论（见文末）。

---

## 设计评价：好设计与坏设计（2027-01-01 对照源码逐条核对）

评价口径：**✅ 好设计**＝源码里有证据的优点（防御、幂等、守恒、不阻塞、不对称地保护协议）；**❌ 坏设计**＝源码证实的缺陷、口径不一致、死规则、静默吞错、可达 panic、或违反文档自己声明的行为。只记事实与证据，不替你裁定修法。行号以 2026-12-31 源码快照为准。

### ✅ 好设计

| # | 设计 | 为什么好 | 证据 |
|---|---|---|---|
| 1 | `--on` 的不对称切分：`=` 取首个、`:` 取末个 | 命令含 `=`、作用域含 `:` 两不误切，改任一侧都破坏对应用法 | config/mod.rs:260 / :283 |
| 2 | 组件名与命令 `splitn(2, ':')` 固定刀数 | 命令、模板、格式串里的冒号天然安全 | app/mod.rs:476 |
| 3 | 窗口名含 `( ) [ ] ,` 直接拒绝；`parse_children` 坏片段留 `log_error` | 「不静默降级」的还债成果，嵌套写错不会被吞成名字 | layout/parser.rs:373 / :257 |
| 4 | 重复 ID 用 `id_to_index` 原位替换 | O(1) 去重且顺序与 `entity_map` 恒同步 | protocol/mod.rs:95 |
| 5 | 布局三阶段全程 `saturating` + `pct_base.max(1)` + 阶内 `== 0` 守卫 | 绝对量之和超过容器时 `flex_len` 归 0 而不下溢 | layout/mod.rs:286 |
| 6 | 覆盖合并序显式（auto 克隆后被拖拽 overrides 覆盖）；dims 戳双闸 | 拖拽的物理像素不被 Auto 结果盖掉；两个门控不会分叉 | layout/mod.rs:120；engine/layout.rs:62 |
| 7 | `auto_overrides` 按端尺寸分桶，缺桶回空表 | 异尺寸端互不串用 Auto 值 | engine/layout.rs:60 |
| 8 | 舍入守恒：末位吃 `10000 − sum_pct`，Σ flex 恒 10000，P6 四条不变量有单测 | 拖多少个来回都不漂 | drag_surgery.rs:461 / :1358 |
| 9 | 图层显隐幂等早退位于记返回焦点之前；关层三级恢复统一走 `set_focus` + 尾部 `Revalidate/All` | 重复指令零副作用；不留下「看不见的层里还有焦点」 | engine/layers.rs:35 / :96 |
| 10 | 预览三态管线：Pending 挡重入、kill 先于 spawn 且在借用释放后、过期结果无条件清 `is_loading` | 没有两个线程同写一个槽；切选中后不会永久转圈 | data_loader.rs:104–120；lifecycle.rs:173 |
| 11 | 输入框游标以 char 计、落点按字节换算；`activate`/`deactivate` 对称清空 | 中文、emoji 不被切半；输入不跨次残留 | input.rs:44 / :96 |
| 12 | 浮层期全局绑定整体失效，仅输入框自身作用域可穿透 | 单点防线，按键不漏进浮层 | event_handler.rs:48–56 |
| 13 | 解析侧与查找侧的 SHIFT 归一规则对称 | `g/G`、`h/H` 大小写绑定稳定 | config/mod.rs:95 / :361 |
| 14 | select 去重键按 origin 分桶，窗口内不记键、每帧 flush 尾沿补发 | 双端选中不互相吞并，最终选中必达 | signals.rs:153–176 |
| 15 | IPC：`slice_frame` 半包不消费字节；`parse_meta` 宽松 / `encode_meta` 严格；流帧 latest-wins；非阻塞 fd + 读预算 | 坏帧只能来自 bug，不能来自用户输入；半包、粘包、洪泛都有回归测试 | ipc.rs:85 / :232 / :384 |
| 16 | 终端交接三层防御：`tcsetpgrp` 临时忽略 SIGTTOU 并无条件还原 + SIGCONT 补发 + 失败回滚；suspend 立即 flush / restore 与全量帧合批 | 不留永久忽略态；消 16ms 空屏 | runner.rs:51 / :36 |
| 17 | IPC 轮询位于交互门控之前；ExecDone 在 IPC drain 之前处理 | 交互期间 `stree update` 不死锁且 `OK` 语义不变；脚本帧是最后写者 | main.rs:379 / :814 |
| 18 | 分区水合无条件幂等 + 入口防御 stash | 渲染早退也能自愈，不会串端 | partitions.rs:32 / :60 |
| 19 | attach 反序列化拒绝不兜底；未知上行类型逐字节自愈 | 畸形字节不会被伪装成合法事件 | attach.rs:115 / :197 |
| 20 | 渲染：转义闸门任何分支不触 `set_cell`；SGR Reset 先于 Clear；图形后无条件补 ST；宽字符右半列同步样式 | 转义绝不进画布；染色、DCS 泄漏、终端状态机脱节三类事故都被结构性避免 | ui/renderer.rs:215；ui/mod.rs:243 / :928；ui/buffer.rs:112 |
| 21 | 运行目录属主 fail-fast + 无条件 0700；前台 stderr 双闸 | 防 socket 劫持与注册表注入；raw mode 不糊屏 | runtime.rs:23 / :41；log_setup.rs:31 |
| 22 | 样式后命中覆盖：color 有才覆盖、bold 只累加；环检测只查祖先链 | 无色规则不抹色；DAG 共享子节点不被误截断 | style/mod.rs:88；tree/mod.rs:117 |

### ❌ 坏设计

| # | 设计 | 问题 | 证据 |
|---|---|---|---|
| 1 | 布局百分比 `v * 100` 先乘后 clamp；小数分支 `unwrap_or(0)` 恒返 `Some` | `area(700%)` debug panic / release 回绕成 44.64%；`-5.5` 变 0.5%，非法串静默变合法小值 | layout/parser.rs:12–22 |
| 2 | 容器首段只要以 `%` 结尾就被当百分比前缀切掉；`find('(')`/`rfind(')')` 之外尾段静默丢弃 | 子窗无日志消失 | layout/parser.rs:185–215 |
| 3 | 锚点坐标解析失败静默返 `None`，最终日志打「未知窗口类型」 | 真实原因无痕 | layout/parser.rs:118 / :288 |
| 4 | `search-scope:`/`keymap:` 缺第二个冒号时循环 `break` | 残留串被切成「组件名 + 命令」并**真的执行**那个命令 | app/mod.rs:369 / :476 |
| 5 | Percent2D 计入 `undeclared_count` 却拿不到 phase2 份额；phase3 leftover 不看类型整体塞末位 | 平铺内非末位塌缩、末位留白；全绝对容器的末位窗吃掉全部剩余 | layout/mod.rs:279 / :536 |
| 6 | Auto 钳位上界用整高不扣边框；Auto **输入**不进布局指纹 | daemon 下 `@update`/展开后 Auto 高度陈旧，直到 resize/拖拽/切层才刷新 | engine/layout.rs:123 / :276；main.rs:1027 |
| 7 | 浮窗拖拽几何两份实现（事件路径与布局路径），钳制语义分叉；交叉点容差非对称 | 最后一个 Drag 与 Up 同批到达时对侧边缘跳变 | event_handler.rs:643 |
| 8 | 边缘拖 Up 整表清空 `window_rect_overrides`；`force_recalculate_percentages` 遍历隐藏层 | 抹掉其他浮窗刻意保留的钉死；隐藏层绝对型窗落 `Absolute(0)`；Auto 拖后永久固化 | event_handler.rs:252；drag_surgery.rs:433 |
| 9 | 拖拽中按 Esc 是「就地结束」不是「取消」 | `runtime_rect_override` 无人清理，该层此后按拖拽端尺寸钉住 | event_handler.rs:29 |
| 10 | `nomark:` 只改 `{markable}` 指标；内置 `__marked__` 样式规则全仓无生产者 | 前缀无渲染效果，规则是死规则 | app/mod.rs:475；style/mod.rs:34 |
| 11 | shell 模式模板含 `{ids}`/`{paths}`/`{drag_paths}` 时整条命令被 `split_args` 切碎 | 只执行首词 | exec/mod.rs:38 |
| 12 | `{window}` 三处取值口径不同；`{stree_var_X}` 只在状态栏与输入提示展开 | 视图命令、提交模板里写了原样传给脚本 | data_loader.rs:43；overlay.rs:19 |
| 13 | `ViewSlot.tab_width` 从未同步（恒 8），而渲染读 `ViewState.tab_width` | `tabwidth:N≠8` 时拖拽钳制与渲染宽度不一致 | view.rs:73；lifecycle.rs:240 |
| 14 | `format_command_result`：字节上限 break 不追加截断提示；text 路径单行非 UTF-8 让整段失败而 stderr 静默跳过；graphic 路径 `read_to_end` 无上限 | 截断与完整输出无法区分；两侧不对称；失控 producer 可撑爆内存 | exec/mod.rs:240 / :297 / :329 |
| 15 | 默认 `esc` 绑 `__CLOSE_TOP_OVERLAY__`，三级降级属于无默认键的 `__ESC__` | 默认配置下 Esc 不收图层、不清搜索、不发 `quit_request` | config/mod.rs:36；event_handler.rs:79 / :124 |
| 16 | 未知的 `__XXX__`（如 `__TAB__ x`）落 `None` 后被当作外部命令执行 | 程序名就是 `__TAB__`，多数路径无反馈；I9「warn + 吞掉」只覆盖 `@` 指令 | event_handler.rs:137–146 |
| 17 | `blur` 非内部指令绑定无 `else` 直接丢弃；内部指令名被当程序名 spawn | blur 脚本当前跑不了；PATH 恰有同名可执行文件则被意外执行 | signals.rs:254–262 |
| 18 | select 的 `force` 在去重与 ready 闸之后才生效；节流桶是全局单桶 | `--after-select`「绕过节流」意图未实现；A 端刚发过则 B 端被压到尾沿 | signals.rs:157–172 |
| 19 | `overlay_stack` 全局无端归属；`overlay_return_focus` 按 active 分桶而图层显隐是全局；`pending_blur` 单槽 | B 端按键打进 A 端打开的输入框；A 开 B 关令牌错位；同帧两次失焦只留一次 | app/mod.rs:325；layers.rs:44；navigation.rs:57 |
| 20 | 无 `[Target]` 的 Input 被 `activate()` 却不压栈；同名重复 `activate` 重复压栈；`instant` 忽略修饰键 | 「已激活却收不到按键」；Ctrl+x 提交 `"x"` | overlay.rs:67 / :77 / :124 |
| 21 | 七个导航函数对 `Focus::None` 用 `expect` | 零 Tree 配置下 j/k/Enter/g/G 可达 panic，daemon 整进程崩溃 | navigation.rs:333 等 7 处 |
| 22 | `{stree_key}` 逐键朴素替换且 HashMap 序随机；`containers` 是累计分配数；`view_*` 八键焦点不在 View 时不存在；`idx` 无选中仍显 `1` | 值里含 `{stree_xxx}` 可能被二次替换；指标口径与直觉不符 | metrics.rs:31 / :70 / :135 |
| 23 | 标脏 Tree 连带 StatusBar 的循环在**六处**各手写一份 | 新增联动点极易漏一处 | helpers.rs:48；navigation.rs:75；metrics 等 |
| 24 | `parse_hex_color` 按字节切片；`--status-col` 多 `=` 静默丢段；正则触发是启发式 | `#éa` panic（用户路径可达）；`abc$`/`(a|b)` 被当字面量 | style/mod.rs:61 / :179 |
| 25 | IPC/attach 逐连接 `set_nonblocking` 吞错；`run_ctrl_command` 全程无超时；attach 内层 read 无每 tick 预算 | 「主循环零阻塞」不变量依赖被忽略的返回值；CLI 可挂死 | attach.rs:335；ipc.rs:322 / :456 |
| 26 | 标题为全局单槽，分区帧（`--sink`）也直写；全局帧与分区帧里标题/选中的先后相反 | 一个端推的标题对所有端可见；两条路径编排不一致 | transactions.rs:197 / :219 / :260 |
| 27 | relations 重读失败两处都 `unwrap_or_default()` 静默塌平；`dataset.version` 死字段 | 树塌平无告警；VERSION 语法保留语义被忽略 | transactions.rs:138；app/mod.rs:452 |
| 28 | panic hook 进程全局，无主线程判定；`detached` 单 Option 槽；两张按端分桶的表不回收 | 后台线程 panic 后 socket/注册表已清而主循环仍在跑；同 tick 两端按 q 前者泄漏；长跑泄漏 | main.rs:188–203 / :874；app/mod.rs:189 |
| 29 | `log_setup::init` 在子命令分流前无条件建日志文件；环告警与帧落盘用 `eprintln!` 绕过日志通道 | 高频 CLI 调用让运行目录无界增长；日志初始化失败时糊屏 | main.rs:143；tree/mod.rs:118 |
| 30 | 搜索高亮是空操作（死常量）；Input 光标列口径混用；`show_cursor` 不查 x；空格不降级左邻宽字符；Kitty 全局删图；operator graphic→text 不置 `needs_graphic_clear` | 渲染层六处已知边界 | tree_view.rs:29；ui/mod.rs:694 / :451；renderer.rs:114；buffer.rs:62；transactions.rs:372 |

---

## 0. 声明语法速览

### 0.1 每个 flag 的冒号切分策略

| Flag | 语法 | 冒号规则 |
|---|---|---|
| `--tree` | `[前缀]* Name:SourceCmd` | 前缀循环剥离；**名字 = 剩余串第一个冒号之前**；source 冒号安全 |
| `--view` | `[前缀]* Name:CmdTemplate` | 同上 |
| `--input` | `[instant:][search:] Name[Target]:Prompt:[@]Template` | 恰好 2 刀；**Prompt 不得含 `:`**；template 冒号安全 |
| `--statusbar` | `Name:FormatTemplate` | 同 `--tree` |
| `--on` | `Where:What=Do` | `:` 按**最后一个** `rfind`；`=` 按**第一个** `find` |
| `--layout` | `[|]@(x,y) area(size)[border,drag]:Name` | 名字在冒号之后（`|` 必须在 `@(x,y)` 之前） |
| `--border-chars` | `Name:6 个边框字符` | 第一个冒号 |
| `--status-col` | `pat=style[,pat=style]…` | `split('=')` 全切 + 段内 `rfind(',')` |
| `--ui-colors` | `key=value[,key=value]…` | 每对 `splitn(2,'=')`；值里的 `=` 不破坏切分，但必然过不了色值校验 |

🔒 **`--on` 的切分方向刻意不对称**：`=` 用 `find`（首个）保住含等号的命令（`do=x`）；`:` 用 `rfind`（末个）保住多冒号 scope。改任一侧都会破坏对应用法。

⚠️ **组合结论**（两条快照事实相乘）：多冒号 scope 语法合法，但**永远匹配不到任何作用域**——查找候选只有「组件名 + keymap 名 + 全局域」，而组件名与 keymap 名都不得含 `:`。所以 `--on "A:B:enter=…"` 是死语法，不是嵌套。

### 0.2 通用约束（违反不报错，只静默搅乱）

1. 组件名／窗口名／keymap 名**不得含 `:`**。用 `a-zA-Z0-9_-`，永远不用再想这件事。
2. `keymap:` / `search-scope:` / `tabwidth:` 的值同样不得含 `:`（引擎一路吃到下一个冒号）。
3. **最后一段**（命令、模板、格式串）冒号安全——刀数固定。
4. ⚠️ `search-scope:` / `keymap:` **缺第二个 `:`** 时解析循环 `break`，整串残留后再按首个冒号切分（`"search-scope:foo"` → 组件名叫 `search-scope`，`foo` 被当成数据源命令/模板去执行：Tree 启动即跑 `foo`，失败时 `init_error` 记「执行数据源失败: foo」；窗格因名字对不上布局而空白）。
5. ⚠️ `--on` 的 `What` 含空格或非 `字母数字_` 字符 → **整条绑定静默忽略，无警告**（`where`/`what` 任一为空、`Do` 为空同样静默丢弃）。⚠️ 信号名**没有白名单**：任意 `字母数字_` 串都会被当信号名存入，拼错的 `selct` 不报错、只是永远不触发。绑定「不生效」时先查这里。

⚠️ `--on` 还有三种静默丢弃：`"=cmd"`（`Where:What` 为空）、`"enter="`（`Do` 为空）、`":enter=x"` / `"A:=x"`（冒号一侧为空）——全部 `return None`，无日志。

### 0.3 前缀解析的真实机制

三个解析器，不是一个：

| 解析器 | 处理前缀 | 适用 |
|---|---|---|
| `parse_view_tree_prefixes`（共享循环，7 种） | `shell` `nohover` `nofocus` `dragscroll` `search-scope` `keymap` `tabwidth` | Tree / View |
| `parse_component_prefixes`（3 种） | `click` `focus` `nomark` | Tree |
| `Engine::new` 内联（2 种） | `instant` `search` | Input |

- 共享循环**遇到第一个不认识的 token 就 break**，剩余串再按首个冒号切成「组件名 + 命令」（见 §0.2 第 4 条）。所以「认识的前缀」之间顺序无关，「不认识的」会截断后面全部。
- 🔒 `tabwidth` 被折进共享循环就是为了消除顺序依赖。代价：Tree 也**接受但丢弃** `tabwidth`（`TreeState` 无此字段，缩进是空格）。同理 View 接受但丢弃 `search-scope`。这是「每种组件只兑现自己的前缀」的既有规则，**不是潜伏 bug**。
- `tabwidth` 有 `.max(1)` 兜底。
- ⚠️ Input 只认 `instant:` / `search:`，且 `instant:` 须在前（内联顺序剥离）。写 `nohover:`/`nofocus:`/`keymap:` 会被当成组件名的一部分——Input 内部有 keymap 字段（默认 `"default"`），但**声明前缀未接线**。

⚠️ `tabwidth:N` 作为**末段**（后面没有冒号）时走另一条分支：`rest = ""` → 组件名为空串。`--tree "tabwidth:4"` 不报错，只会得到一棵叫 `""` 的树（吃 `initial_dataset`），并成为 `main_tree_name`。

### 0.4 实例拆解

```bash
--view "shell:nohover:nofocus:keymap:none:tabwidth:4:dragscroll:Preview:$VIEW_BIN/fm-preview.sh {path} {width} {height}"
```

```text
shell:        → 整条命令交 sh -c（管道 / $VAR / 重定向）
nohover:      → 悬停不夺焦（滚轮仍滚）
nofocus:      → 完全不可聚焦
keymap:none   → keymap 链 "none"（吃到下一个冒号）
tabwidth:4    → Tab 展开宽度 4（仅 View 消费）
dragscroll:   → 文本内容拖动滚动
Preview       → 组件名（挂到 --layout 的 Preview 窗口）
$VIEW_BIN/…   → 数据源（冒号安全）
```

```bash
--input "TagSearchInput[Status]:Tag #:@${BIN_PATH}/brain-grep-tags {input}"
```

```text
TagSearchInput  → 组件名
[Status]        → 劫持目标，紧跟名字，中间无冒号
Tag #           → 提示文本（不得含 ':'）
@…              → 提交模板，@ = 静默/异步
```

### 0.5 为什么 View 和 Input 长得不一样

- View：一个数据字段 → 一刀。
- Input：三个数据字段（劫持目标、提示、提交模板）→ 两刀 + `[Target]` 方括号约定。

这是**声明语法债，不是程序 bug**：解析确定性（固定切点 + 特判前缀），但人得背规则。引擎刻意做薄——解法是文档与命名纪律，不是重写语法（破坏性变更）。

---

## 1. `--layout`

### 1.1 窗口与图层

```bash
--layout "horizontal(area(50%)[line,drag]:A,area(50%):B)"
--layout "|@(10%,10%) area(90%,90%)[box,drag]:Float1"   # 启动即隐藏
--layout "@(10%,10%) area(90%,90%)[box,drag]:Float2"    # 启动即可见
```

- 只提供两种窗口：**基础窗口**（FullScreen 层，flex 份额）与**浮动窗口**（ScreenAbsolute 层，`@(x,y)` 是左上角屏幕位置，`area(w,h)` 是宽×高）。
- `|` 前缀声明初始隐藏（只去第一个 `|`），要绑键才能显示。
- **`z_index` = 参数声明序，且不压缩**：`--layout "" --layout "area:A"` → 空串跳过但 `i` 已递增 → `area:A` 的 `z_index=1` 而非 0。🔒 改压缩逻辑会打乱 Z 序契约。
- 单条非法只跳过 + `log_warn`，不炸整个布局；**全部为空串或全部非法** → 内置 `default_layout()`（单 FullScreen 层、唯一窗口 `Main`、Box 边框、`size=None` 占满父容器）。无 `--layout` 时 `main.rs` 改喂占位串 `"area:Main"` 走正常解析，结果等价但**不是**同一条路径。
- 锚点坐标 `%` 值 **clamp 到 100**；`@(10,5,20)` 多逗号也被拒，但**不是** `splitn(2,',')` 拒的（切出来仍是 2 段，`y="5,20"` 在 `parse_coord_value` 的 `parse::<u16>` 失败 → 静默 None）；`parts.len() != 2` 的 `log_warn` 只在**完全没有逗号**（`@(10)`）时触发；多余右括号落进名字时被「窗口名含语法字符」拦住。
- ⚠️ 坐标解析失败**静默返 None**，最终日志打「未知窗口类型，期望 area」——**真实原因（坐标非法）无痕**。

### 1.2 `area()` 的五种尺寸

| 写法 | 变体 | 语义 |
|---|---|---|
| `30` | Absolute | 绝对格数 |
| `30%` | Percent | 主轴份额（万分比精度） |
| `40,15` | Absolute2D | 绝对宽,高 |
| `40%,15%` | Percent2D | 宽%,高%（**两侧都须带 %**） |
| `auto` / `auto:3` | Auto(n) | 自适应，n = 内容未知时 fallback；**`auto` 默认 n=1** |

- ⚠️ **不支持 `WxH`**：`area(40x15)` 被拒（只 `find(',')`，全仓无 `x→,` 预处理）。而诊断串 `layout_ast_to_string` 输出 Absolute2D 用 `{}x{}` —— **输入输出不对称，诊断串不可回灌 parser**。
- ⚠️ 混用被拒：`area(30%,10)` / `area(30%,auto:3)` / `area(50%x20)` 全非法。混 `%` 与非 `%` 会落 Absolute2D 分支再 `parse::<u16>` 失败 → `log_error` + 该窗口消失。
- `auto:n` 的 n 解析失败 → `log_error`。
- ⚠️ **`[foo]` 未知修饰符静默忽略**，走 Box 默认（`[box]` 是合法空操作，与无修饰等价）。
- ⚠️ **u16 先乘后 clamp**：`700%` → debug panic / release 回绕成 `4464` = **44.64%**。百分比请写 ≤100。（快照定性缺陷）

### 1.3 百分比精度

`parse_percent_to_mille`：`"33.33"` → `3333`（万分比）；**只取前两位小数，第三位截断不四舍五入**（`"10.999"` → `1099` = 10.99%）；无小数点则 ×100；clamp 到 10000。

⚠️ 两条分支失败语义不一致：无小数点分支负数 `parse::<u16>` 失败 → `None`；**带小数点分支恒返 Some**（`int_part` 用 `unwrap_or(0)`）→ `-5.5` → `Some(50)`（负号被丢弃，小数部分只有一位、第二位补 0）、`abc.def` → `Some(0)`。该分支的 `int_part * 100` 同样先乘后 clamp，`700.5` 触发与 §1.2 相同的溢出。

### 1.4 窗口名的真实规则

- ⚠️ 含 `( ) [ ] ,` **直接 `log_error` + 拒绝**（防嵌套写错被吞成名字）。
- ⚠️ 冒号后为空 → `log_warn`「窗口名称为空」+ 拒绝。
- 无名窗口按尺寸**自动生成**名字（`area_Npct` 之类）。
- ⚠️ `area` 前缀是宽松匹配（只 `starts_with("area")`）：`areaxx:A` / `areafOO:A` 都被接受。
- `{window}` 把名字**原样**（不经 `quote_if_needed`）塞进模板，空格/特殊字符在 shell 模式或与 `{ids}`/`{paths}` 同处一个 argv 时会破坏参数解析（三处取值口径不同，见 §2.3）。建议 `a-zA-Z0-9_-`，别逞英雄。

### 1.5 容器与逗号

- 逗号分隔的无头串**隐式成 Horizontal 容器**；`children.len() > 1` 才真建 Container，否则退回单窗口解析。
- 逗号切分是**括号/方括号深度感知**的（`has_top_level_comma`），嵌套安全。
- 容器可带百分比份额，但语法是**括号内第一个逗号段**：`horizontal(50%,area:A,area:B)`；只有作为**嵌套子节点**（如 `horizontal(area(30%):A, vertical(50%,area:B,area:C))`）才真正参与父容器分配，根容器的 percent 无消费点。⚠️ `50%(area:A,area:B)` 这种「前缀包裹」写法**不被识别**，整串判「未知窗口类型」。
- ⚠️ **首个子窗名以 `%` 结尾会被误切当容器百分比前缀**：`horizontal(area:Data%,area:B)` 的 `area:Data%` 整段被切掉，**子窗口无日志消失**。触发条件比「percent 解析失败」更宽——只要 `%` 结尾就触发。
- ⚠️ 容器用 `find('(')` + `rfind(')')`，**尾段垃圾静默丢弃**：`horizontal(area:A,area:B),area:C` 的 `area:C` **整窗无日志丢失**。
- `parse_children` 片段失败写 `log_error`（🔒 这是「不静默降级」的还债成果，勿退回静默）；但**空段不触发该日志**（`a, , b` 中间的空段作为子节点被跳过）；不过 `parse_window` 仍会对空段打一条「未知窗口类型」的 `log_error`——非空坏段则两条日志都打。
- 匿名容器 id 形如 `__c{n}`（全局 AtomicUsize 自增）。⚠️ 「稳定键」只在单次解析内成立——`@layout-reset` 重 parse 会生成新 id，而所有 overrides 实际都按**窗口名**写入，零处按容器 id 写。

- 🆕 隐式容器（无 `horizontal(` 前缀的逗号串）**不走百分比前缀逻辑**：顶层写 `area:Data%,area:B` 反而正常得到两个窗口；同一个串一旦包进 `horizontal(...)` 就触发 §1.5 的 `%` 误切。

### 1.6 三阶段分配与空间守恒

```
phase0  扣掉绝对量子（Absolute / Absolute2D / Auto 算绝对；Percent2D 不算绝对，计入 undeclared_count）
phase1  整数分配：绝对量直取；百分比按 flex_len * p / pct_base 截断取整
phase2  未声明尺寸（is_none）均分 flex_len - declared_allocated（分母 undeclared_count 含 Percent2D，但只发给 is_none），余数逐个 +1
phase3  最大余数法：按 exact_x10000 小数部分降序补 1
```

🔒 **守恒硬契约**：phase3 后**非绝对节点**的 `content_sizes` 之和 = `flex_len`（前提：末位子节点是非绝对节点，或 remainder ≤ 非绝对节点数）。phase3 尾部 leftover 兜底塞 `content_sizes.last_mut()` 就是为守住这条。

⚠️ 该兜底**不看节点类型**——只要 remainder 超过非绝对节点数（典型：容器内子窗全是 Absolute/Absolute2D/Auto 且有剩余空间，此时 leftover = flex_len 整体；或容器含 Percent2D），末位子节点若恰是绝对型会吃掉全部剩余，破坏「绝对量直取」语义。
⚠️ remainder 超额时还有二次分配分支（先给 fractional_parts 内每个非绝对节点 +1，再塞末位）。触发面 = remainder > 非绝对节点数：①容器含 Percent2D（无论有无 None 节点，其 phase2 份额从未发出，全部变成 remainder）；②容器没有任何非绝对子节点（fractional_parts 为空，leftover = flex_len 整体塞末位）。
🔒 全程 saturating 运算 + `pct_base.max(1)` + 阶段内 `== 0` 守卫构成双保险，改一处须核两阶段。

- 🆕 ⚠️ **绝对量总和超过容器可用长度时无告警**：`flex_len` 饱和为 0，各绝对子窗仍按声明取整尺寸，物理尺寸总和超出容器，末尾子窗溢出（越出终端的部分由 `clip_rect_to_term` / `set_cell` 丢弃）。

### 1.7 三种几何覆盖（以及合并顺序）

| 覆盖 | 来源 | 语义 |
|---|---|---|
| `window_rect_overrides` | 拖拽中注入 | 物理像素篡改（Absolute / Absolute2D） |
| `auto_overrides` | Auto 自适应计算 | 按 `(cols,rows)` **分桶**，缺桶=空，不回退他端 |
| `float_pct` | 浮窗拖拽松手提交 | `[x,y,w,h] ∈ [0,1]` 尺寸无关几何 |
| `runtime_rect_override` | 浮窗拖拽中 | 画布锚点，受 dims 戳门控 |

🔒 **合并顺序**：`effective_overrides = auto_overrides.clone()` 再被 `overrides` 逐项 insert。反过来拖拽的物理像素会被 Auto 结果盖掉（源码标「关键修复」）。

每层画布三选一：`runtime_rect_override`（dims 戳门控）→ `float_pct` 折算 → anchor 默认。
⚠️ `float_pct` 只钳起点与最小尺寸，**未联合钳右/下边缘**——`fx=0.9, fw=0.5` 会超画布，靠下游裁剪兜。
🔒 **dims 戳是双闸**：同时决定「overrides 传实表还是空表」与「`runtime_rect_override` 是否生效」。只改一处会让拖拽几何半生效。默认 `(0,0)` 永不等于真实尺寸，故不拖拽时门控天然关。

### 1.8 Auto 的真实行为（声明前必读）

- 只认 `Auto(fallback)`；`is_loading` 的 View **直接跳过不写表**（交「冻结魔法」继承旧值）。
- 内容行数来源：View 取**本端槽快照**行数，Tree 取 `visible_ids.len()`，其余组件取 fallback。
- ⚠️ 钳到 `[1, term_height]` **不扣边框** → Auto 可占满含边框行（与 `content_size` 扣边框口径不同）。
- ⚠️ **浮层里的 Auto 每帧回落 fallback**：precalculate 跳过 `float_pct`/`runtime_override` 层，冻结只继承「新表缺项 ∧ View ∧ 本端槽 loading」→ 非加载中的浮层 Auto 视图既不重拟合也不继承。**浮层里的 Auto 视图请改用固定/百分比尺寸。**
- ⚠️ **终端 resize 后新桶为空** → 加载中的 Auto 视图当帧回落 fallback。
- ⚠️ **Auto 的输入（View 内容行数 / Tree 可见数）不进布局指纹**，指纹只混 auto_overrides 结果桶 → daemon 缓存命中即跳过 precalculate；源码确认 `@update`（apply_view_frame）与展开（toggle_expand）都**不置** `needs_relayout`，Auto 高度停在上次值直到 resize / 拖拽 / 图层切换 / `@layout-reset` 才被动刷新；前台每帧无条件 precalculate 不受影响（坏味，修法属设计决策）。
- 🔒 **Pixels 与 Graphic 恒 1 行** → `max_offset=0` → 滚动天然 no-op。**这两类视图必须用固定/百分比布局，不能 auto**（会塌成一行）。

### 1.9 Percent2D 的双重缩放

⚠️ 完整链路：phase0 把 Percent2D 计入 `undeclared_count` → phase2 只给 `is_none()` 分配（Percent2D 拿不到份额）→ phase3 `_ => 0`（frac=0 排末尾，仅当 remainder 超过非绝对节点数时才各得 +1，若恰是末位子节点还会吃掉全部 leftover）→ `compute_rects` 又对「分到的槽」按百分比再缩放一次。

**百分比基数是槽不是容器**。浮层单窗（槽=画布）正确；**平铺容器内双重缩放**：非末位子节点的槽只有 1 格，主轴再乘百分比后归 0（整窗塌缩）；恰为末位时先吃掉 leftover 再缩放（实画尺寸与槽不符，留空白）。
👉 **平铺内请用 `Percent`（一维）或 `Absolute2D`；`Percent2D` 只给浮窗用。**

### 1.10 边框开销

| BorderStyle | overhead (x,y) | 绘制 |
|---|---|---|
| `box` | (2,2) | 四边 + 标题 |
| `line` | (0,1) | **只画顶行**，底行不画 |
| `none` | (0,0) | 空操作 |

布局扣减、`content_size`、`WindowRenderer` 三处口径一致（Line 恒扣 1 行）。
⚠️ `width < 2` 守卫对**所有**类型生效——`line` 在 width=1 时本该能画 1 个 `─`，也被拦（已知边界）。
⚠️ Box 标题截断按 **chars 计数非显示宽度** → 中文标题实际列数更大，会触发宽字符降级导致显示错乱。
⚠️ 标题有**静默丢失第三分支**：`width>4` 假 且 `width >= title_len+2` 假（如 width=4 + 3 字符标题）→ 两分支都不进，标题消失，顶行只补横线。

### 1.11 拖拽：两条语义相反的路径

**共同前提**：🔒 边缘拖要求相邻**双方都显式声明 `[drag]`**（任一缺失整条边不提取）；浮窗拖只看本窗 `[drag]`，未声明者 edge_mask 恒 0。

| | 浮窗拖 | 边缘拖 |
|---|---|---|
| AST | **不动** | 首次 `has_moved` 才重组，**只一次** |
| 注入 | `Absolute2D` + `runtime_rect_override` | `Absolute`（扣边框 overhead） |
| 钳制 | 最小 2×2 + 屏幕边界，**反向修正起点保对侧边缘像素级不动**（仅 `process_drag_frame` 版本；`handle_drag_motion` 的同款计算不反向修正，见新增） | `initial_t1/t2_rect` 为基准钳 `[min_split, max_split]` |
| 松手 | 折算 `float_pct` 提交，**保留 Absolute2D 覆盖** | 反算百分比冻结像素 |

- 命中判定：`hit_rect` 厚 2 格；水平邻接=同 start_row + 等高 + 列相邻；垂直邻接=同列 + 等宽 + 行相邻。
- 按 `z_index` 降序模拟遮挡，**被高层盖住的点不触发**。
- **横竖边交叉点**（`cached_intersections`）的左上 2×2 格块（col∈{x-1,x} ∧ row∈{y-1,y}）内**拒绝启动边缘拖**，防十字处抢归属。
- 🔒 **单次闸门 `is_restructured` 由下一次边缘 Down 复位，不是鼠标 Up**。Up 只清 `resize_target`/`owner_sid`。丢了复位逻辑，拖拽退化为纯覆盖注入而失去 AST 拓扑更新。
- 🔒 **松手不清 `window_rect_overrides`**：清掉则重排时 Auto 子窗落 fallback，松手瞬间跳变缩小甚至消失。
- 🔒 **舍入守恒**：前 N−1 个 flex 四舍五入，末位吃 `10000 - sum_pct`。这是 P6 测试 `Σ flex == 10000` 的代码保证。
- **P6 四条数字契约**：同画布往返漂移 ≤1 格；跨画布比例保真 ±1 格 +3%；Σ flex 精确 10000；相邻窗共享边、贴满画布。
- ⚠️ 边缘拖 Up 会 `window_rect_overrides.clear()` **清掉全部覆盖**，抹掉其他浮窗刻意保留的 Absolute2D 钉死（快照定性坏味）。
- ⚠️ 屏幕边界截断后**不复核 MIN_W** → 宽可被截到 <2。
- ⚠️ `force_recalculate_percentages` 遍历**含隐藏层**：隐藏层里绝对型尺寸（Absolute/Absolute2D/Percent2D/Auto）的窗因 rect 缺失被改写成 `Absolute(0)`（Percent/未声明窗因 `total_flex_content == 0` 提前返回，不受影响）；任何一次边缘拖拽后，所有层的 Auto 窗都**永久固化**为 Absolute（直到 `@layout-reset`）。
- ⚠️ 拖拽进行中**只吃 Esc，其余键全吞**（且不清 `last_error`）。

- 🆕 ⚠️ **浮窗拖拽几何有两份实现且钳制语义已分叉**：`handle_drag_motion`（事件路径）与 `process_drag_frame`（布局路径）各算一遍同一段几何，前者最小尺寸钳制不反向修正 x/y，且为全部含该窗的层写 `runtime_rect_override`；二者每帧先后写同一组字段。最后一个 Drag 与 Up 同批到达时，`commit_floating_drag` 读到的是不反向修正的版本，对侧边缘会跳变。
- 🆕 边缘拖只在 `Anchor::FullScreen` 层提取可拖边（`rebuild_draggable_edges` 跳过其他锚点）；鼠标 Down 落在任意 `ScreenAbsolute` 浮窗的窗内时**不再检测平铺边缘**（`!hit_floating_inside`），浮窗盖住的平铺边不可拖。
- 🆕 ⚠️ **拖拽中按 Esc 是「就地结束」不是「取消」**：只清 `resize_target`，已重组的 AST 与已注入的 overrides 全部保留；浮窗拖拽中途 Esc 时 `runtime_rect_override` 悬空（无人折算成 `float_pct`），该层此后按拖拽端尺寸钉住，且 precalculate 因 `runtime_rect_override.is_some()` 持续跳过该层 Auto 重拟合；`owner_sid` 也只在 Up 路径复位。

### 1.12 图层显隐与焦点恢复

- 内部指令 `__TOGGLE_LAYOUT__` / `__SHOW_LAYOUT__` / `__HIDE_LAYOUT__`，IPC 对应 `@layout-show/-hide`。
- 解析：**窗口名优先 → 回退序号 + 上界过滤**；找不到**静默无操作**。⚠️ 名为 `"0"`/`"1"` 的窗口会**遮蔽同号图层序号**。
- 🔒 `visible == 目标值` 时**提前 return**（幂等契约，位置在记返回焦点之前）——重复 `@layout-show` 不覆盖已记录的返回焦点，也不触发重排。
- 开层：记 active 端生效焦点到 `overlay_return_focus` → 聚焦新层**声明序首个窗口**（非 z 序非几何序）。⚠️ 首窗是 `nofocus` 或 StatusBar 时被硬拦，**焦点留在原处**。
- 关层三级恢复：①`overlay_return_focus` 一次性令牌 → ②`focus_history` **消耗式 pop**（不可见条目被永久弹出丢弃，反复关层会侵蚀历史）→ ③主树兜底。
- ⚠️ 门槛判的是**全局焦点**，记录用的是 **active 端**；令牌按 active 分桶而图层显隐是全局的 → daemon 下 A 端开层 B 端关层会**令牌错位**（B 端读不到令牌落历史兜底，A 端令牌滞留到下次 A 端关层才被消费；源码无「有意为之」注释，按边界处理）。
- ⚠️ 主树兜底**不校验可见性**，末尾 F6 Revalidate 只遍历各端覆盖层、不碰全局焦点 → 主树不可见时全局焦点会停在不可见主树。
- 🔒 恢复必须走 `set_focus`（operator 级），直写全局字段会留下各端覆盖层。末尾必跑 `Revalidate/All`，删掉会出现「看不见的层里还有焦点」。
- **一开一关 = 两次 focus_history push（上限 10）+ 两次 blur 挂起**（`pending_blur` 是单槽 Option，每帧 flush 消费一次；开与关落在同一帧时第一次被覆盖只剩一次；且仅当失焦组件绑定了 blur 内部指令才真正执行）。

---

- 🆕 ⚠️ 图层查找逻辑有两份等价实现：`toggle_layout_visible` 内联了「窗口名优先 → 序号 + 上界过滤」，没有调用 `layer_index_of`；当前两份一致，改一处漏一处即分叉。

## 2. 组件与前缀

四种类型：**Tree / View / StatusBar / Input**。
必须同时有 `--layout` **和**至少一个 `--tree`——初始焦点与搜索都锚在 Tree 上。`main_tree_name` = **配置序第一棵树**（不是某种特殊「主树」），它是无焦点时的全局回退点。**每棵**树的首个可见项都在启动时自动选中（不止首树），首树另挂一次 `pending_selection_changed` 供首帧广播。

⚠️ **同名组件静默覆盖**：`components` 是 `HashMap`，`--tree "X:…"` 与 `--view "X:…"`（或两条同名 `--tree`）后声明的覆盖先声明的，无日志；被覆盖的组件若曾是 `first_tree_name`，焦点与 `main_tree_name` 会指向一个已不是 Tree 的组件。

### 2.1 前缀池（12 个）

| 前缀 | 适用 | 用途 |
|---|---|---|
| `shell:` | Tree, View | 整条命令交 `sh -c`（管道/重定向/`$VAR`）。须在组件名之前 |
| `nohover:` | Tree, View | 悬停不夺键盘焦点；滚轮仍滚 |
| `nofocus:` | Tree, View | 完全不可聚焦（Tab/方向/悬停/点击全跳过）；滚轮仍滚 |
| `dragscroll:` | View | 文本内容拖动滚动（垂直+水平）；Pixels/Sixel 忽略 |
| `search-scope:` | Tree | 搜索列（`all` 默认 / `id` / `display` / `path`）。View 接受但忽略 |
| `keymap:` | Tree, View | keymap 继承链（`default+bookmarks`）。Input 未接线 |
| `tabwidth:` | View | Tab 展开宽度（默认 8）。Tree 接受但忽略 |
| `click:` | Tree | 单击发 `click` 信号 |
| `focus:` | Tree | 鼠标单击、悬停、Tab 循环切入该树时发 `focus` 信号；⚠️ 方向键切焦、`set_focus`（operator）等路径**不发** |
| `nomark:` | Tree | 置 `markable=false`；⚠️ 当前**只影响**状态栏指标 `{markable}`（Y/N），**没有任何渲染效果**——内置 `__marked__` 样式规则全仓无生产者（见 §2.2） |
| `instant:` | Input | 任意按键立即提交，无需回车。须在 `search:` 之前 |
| `search:` | Input | 实时搜索输入框 |

### 2.2 前缀语义细节

- **`nofocus`**：`is_unfocusable` 在 `set_focus` 与 `apply_focus` Broadcast 处**硬拦**；但 `FocusIntent::Write` **不校验**（调用方把关）。⚠️ 该谓词对**未注册组件名返 false** → 不存在的名字能被写进全局焦点与各端覆盖层。
- **`nohover`**：⚠️ 布局刚变的那一帧（`layout_changed`）悬停**直接消费且不夺焦**（否则一次重排让鼠标扫过的窗格集体抢焦点）。⚠️ daemon 鼠标路径该旗标**恒 false**（前台传真值）。
- **`dragscroll`**：只有纯文本 View 可拖；映射 = 起始偏移 − 鼠标位移；垂直钳 `total_lines − max_rows`，水平钳缓存 `max_line_width − max_cols`（O(1) 不重扫）。⚠️ 该缓存用 `ViewSlot.tab_width`（**恒 8**）算，渲染用 `ViewState.tab_width` → **`tabwidth:N ≠ 8` 时拖拽钳制与渲染宽度不一致**。
- **`tabwidth`**：`\t` 的 `unicode_width == None`，老版本当零宽导致缩进消失，现按制表位展开。⚠️ Tree/StatusBar/Input 的 renderer **硬编码 8**，只有 View 读配置值。
- **`nomark`**：`markable = !nomark`，唯一消费点是状态栏指标 `{markable}`（Y/N）；内置样式 `__marked__=red,bold` 虽无条件注册，但**全仓没有任何代码把 `__marked__` 标签拼进 tags**——该规则及其用户覆盖目前都是死规则，`nomark:` 不改变任何渲染。
- **`shell`**：占位符在 shell 执行**之前**替换并安全加引号。`quote_if_needed`：空串也加引号；含元字符才包裹；内部单引号转 `'\''`；元字符表硬编码。

外层引号纪律（防外层 shell 提前解释转义）：

```bash
--tree 'shell:ProcTree:ps -eo pid,args | awk "{pid=\$1; \$1=\"\"; print pid \"\t\" \$0}"'
```

### 2.3 占位符引擎

- 替换按 **keys 字典序**（不是长度序）。不同占位符互不影响；⚠️ **真正的风险是值里含另一占位符**（`id = "{foo}"` → 后续会被 `foo` 的替换吃掉）。
- 只有 `{ids}` / `{paths}` / `{drag_paths}` 替换后再走 `split_args` 切成多 argv，其余不切。
- 🔒 `{paths}` 的 quote→split 往返：预加单引号再剥引号，含空格路径不被切碎。
- `split_args` 自写 argv 切分：引号不入结果；**单引号内不转义、双引号内转义**（shell 惯例）；行尾孤立反斜杠不 panic。

- 🆕 ⚠️ **shell 模式 + `{ids}`/`{paths}`/`{drag_paths}` = 命令被截断**：`replace_placeholders_in_args` 不区分 shell 模式，对整条 shell 命令做 `split_args`，而 `broadcast_selection_changed`/`init_views` 的 shell 分支只把 `full_cmd_args[0]` 交给 `sh -c`。shell 模板里只能用 `{id}`/`{path}` 等单值占位符，并自行加引号。
- 🆕 ⚠️ **`split_args` 切的是整个 argv**：`cmd {paths} {path}` 在 `{path}` 含空格时，`{path}` 会被连带切开（只有 `{ids}`/`{paths}` 预加了引号）。同一 argv 里混用多值与单值占位符时，单值占位符要自己写引号。
- 🆕 ⚠️ **`split_args` 丢弃空引号参数**：`''` 不产生任何 argv（`current` 为空就不 push）。后果：`{paths}` 的值为空串时 `quote_if_needed("")` 产生 `''`，`cmd {paths}` 退化成 `cmd`，参数整个消失。
- 🆕 ⚠️ **`{window}` 三处口径不同**：选中驱动的 View 命令里 = 触发树的**树名**；`init_views` 里 = View **自己的名字**；`--on` 绑定与 Input 提交里 = 本端**生效焦点组件名**。同一个 View 在启动帧与选中帧拿到的 `{window}` 可能不是同一个值。
- 🆕 `--on` 绑定命令与 Input 提交命令**没有 shell 模式**：`parse_binding` 与 `submit_input` 都直接 `split_args` 模板后交 `execute_command_silent`/`execute_binding`；`shell:` 只对 `--tree`/`--view` 有效。config 里的 `strip_shell_prefix` 是全仓无调用者的死函数。

### 2.4 三条命令判据（决定脚本会不会跑）

| 判据 | 口径 |
|---|---|
| `cmd_depends_on_selection` | 只认 `{id}/{path}/{display}/{tags}/{ids}/{paths}`；**不认** `{drag_paths}/{input}/{window}/{width}/{height}`；shell 模式判整串 |
| `is_empty_command` | 空切片或**单元素**全空白才算空；⚠️ `["",""]` **不判空** |
| `format_command_result` | `code!=0` 且 stdout 全 **ASCII** 空白 → 换 `[ERR]`；io::Err/panic 也转 `[ERR]`；三分支强制 `is_graphic=false`。⚠️ 全角空格不算空白 → 原样显示脚本输出 |

---

## 3. `--tree`：TSV 契约

```bash
--tree "[前缀]* Name:SourceCmd"
--tree "main:cat /path/to/test.tsv"
```

第一个未被前缀吃掉的冒号之后全部是数据源，stdout 须为 TSV：

```text
id\tdisplay\tpath\ttags\n
```

源命令在启动时跑一次，SIGUSR1 重载时再跑。

- 🆕 ⚠️ `--tree` 源命令的输出**没有大小上限、也不流式读取**：`execute_reload_hook` 用 `Command::output()` 一次性读入内存再解析，View 的 `--max-lines`/500 字符/4MB 限额对它不生效；启动时该命令同步执行，脚本卡住会卡住整个启动（无超时）。

### 3.1 解析规则

- 空行（trim 后判空，含全 tab 行）跳过。
- 列数判定 **`< start_idx + 4`** 跳过。⚠️ 日志硬写「字段不足4列」，对 VERSION 行（实需 ≥5）是误导文案。
- 四字段强制 trim（顺带剥 `\r` 与首尾空格）。
- ⚠️ **只有 id 判空**；display/path/tags 可为空。
- **重复 ID = 原位替换**（顺序不乱）+ `entity_map` 无条件覆盖。🔒 改去重须同时保「顺序不乱」与 map 同步。
- 行读取 io 错误 `?` 传播 → **整次解析失败**，不跳过。
- ⚠️ `child_index` **不由 `parse_entities` 填**，由外部 `build_child_index` 填。

### 3.2 `VERSION:N` 的真实判定（隐含契约）

⚠️ 判定是 `fields.len() >= 5 && fields[0].starts_with("VERSION:")`，且**每次循环都检测，不是只首行**：

- VERSION 行只写 4 列 → `start_idx=0` 当普通实体解析，**`VERSION:2` 成为 id**。
- 中间某行首列恰为 `VERSION:xxx` → 被误解析为新 VERSION，后续前 4 列当实体列。**数据行第一列带 `VERSION:` 前缀会被吞成版本声明**。
- 判定在 trim **之前**：`" VERSION:2"`（前导空格）不识别，trim 后成为 id。
- VERSION 值非法（`VERSION:abc`）→ **静默保旧值，无告警**；多 VERSION 后者覆盖。
- ⚠️ `dataset.version` 是**死字段**（全仓零消费点）——语法保留，语义被忽略。

### 3.3 启动装载

- 树源命令失败 → 回落 `initial_dataset` + 记 `last_error`。⚠️ `init_error` 是**单 Option**，多树失败只报最后一棵。
- ⚠️ relations 解析失败被 `unwrap_or_default` 吞掉，**不记 last_error**，用户无从得知。
- stdin：**非 daemon 且 stdin 非终端**才 `read_to_string`；daemon 直接 `Dataset::new()`（**不依赖 stdin 是否管道**）。
- `--select <ID>` 走 `operator_select(BroadcastScope::All)` 写**蓝本种子**（此刻无在线端，之后附着端据此播种），启动即选中无闪烁。

---

- 🆕 ⚠️ 源命令**输出为空**（`stdout.trim().is_empty()`）也被当作失败：`init_error` 记「数据源返回为空: <cmd>」并回落 `initial_dataset`。想用空源表达「空树」是不行的，且 stdin 数据会趁这个回落悄悄顶上。

## 4. `--view`：内容展示与预览管线

```bash
--view "[nohover:][nofocus:][keymap:链][tabwidth:N][dragscroll:][shell:] Name:CmdTemplate"
```

占位符：`{id}` `{path}` `{display}` `{tags}` `{ids}` `{paths}` `{window}` `{width}` `{height}`（另有恒空串的 `{event}`）。⚠️ **`{stree_var_X}` 不在视图命令里展开**——`@set-var` 变量只注入状态栏指标（`var_*` 键）与输入框提示语；`build_exec_context` 不读 `custom_vars`，模板里写 `{stree_var_X}` 会原样传给脚本。

- 🆕 ⚠️ **子进程 PID 记录有竞态**：旧线程被 kill 后在 `execute_command_args` 尾部执行 `child_pid.lock().take()`，若它晚于新线程的 `*child_pid.lock() = Some(new_id)` 执行，会把**新**进程的 PID 记录清掉；此后对该视图的下一次 Load 无进程可杀，新进程成为跑到自然结束的孤儿。窗口很小（旧线程只剩 join stderr 与 take），但存在。
- 🆕 ⚠️ `sync_view_state_from_slot` 同步到全局 `ViewState` 的槽是 **`states.values()` 的第一个端**（HashMap 迭代序随机），多端槽内容/loading 不同时，布局期 `v.is_loading` / `v.total_lines()` 的回退值不确定。目前 `precalculate_auto_sizes` 优先读本端槽（`view_slot_of(active)`），只在无槽时读全局字段，影响面有限。
- 🆕 ⚠️ **`reset_view_scroll_all` 只归零纵向滚动**（`view_scroll`），不清 `view_h_scroll`；`reset_view_scroll_active` 则两者都清。因此 `init_views` 与非流式 `@update`（`stream != "1"`）之后横向滚动位置残留。

### 4.1 四种内容变体

| 变体 | 来源 | `total_lines` | 滚动 |
|---|---|---|---|
| `Empty` | 无内容 | 1 | no-op |
| `Text` | 脚本文本 | 行数（⚠️ `Text("")` = **0**） | 正常 |
| `Graphic` | 预编码 Kitty/Sixel 字节 | **恒 1** | no-op |
| `Pixels` | 裸 RGBA | **恒 1** | no-op |

🔒 **Pixels 的存在理由**：producer 不需知道终端尺寸/光标/escape，只吐 RGBA；resize 时引擎按本端窗格重采样，producer 无感。Graphic 则要求 producer 自己编码。
👉 **Pixels/Graphic 视图必须固定或百分比布局，不能 auto。**

`max_offset` **不落盘**，按调用点现算（三个 `max_rows` 来源：渲染期 content_height / 布局期 content_size|rect_height / 导航期 view_rect height）。🔒 改任一处口径都会改变滚动钳制。

### 4.2 预览三态管线（🔒 判定序不可换）

```
① cached == 新选中 && 内容非空 → Skip（优先于 is_loading，此时不记 pending）
② is_loading                  → 只记 pending(端,视图)，不重跑
③ 不依赖选中 && 内容非空       → Skip
④ 否则                        → Load：先杀旧进程组，再 spawn 新线程
```

- 🔒 **没有 Pending 态就会重入**，两个后台线程同时写同一个内容槽。
- 🔒 **kill 先于 spawn**：删掉的表现是切选中越切越卡（孤儿进程吃 CPU）。kill 在槽的可变借用**释放之后**执行（避免持锁调 libc）。
- **空命令也走完整 Load 记账**：kill、归零滚动、写 Empty、清 is_loading、标脏一个不少。
- **空选不跳过加载**：`selected_entity=None` 时各字段空串，脚本照样收到空 `{id}`。
- ⚠️ **内容槽是 `Empty` 时每次广播都重走 Load**（①的短路失效）。
- ⚠️ 焦点判定/槽写入/rect 快照按 **sid**，而选中与滚动归零按 **active** → 正确性依赖调用方先拨 `active = sid`（daemon pass 等都满足，是隐式前置条件）。

### 4.3 异步回填

- 结果写回**发起端**槽；**过期结果丢内容但仍无条件清 `is_loading`**（🔒 少了这行，切选中后 loading 永久卡 true）。
- 图形**同字节不重绘**（防同图反复推送卡顿）；graphic→text 置 `needs_graphic_clear` 触发物理擦除。
- ⚠️ pending 重放统一走 **active 端**上下文（per-sink 化未完成的尾巴）。
- ⚠️ `@update <View>` 推的内容**只活到下一次选中广播——且仅当该 View 依赖选中、其树又是本端焦点树时**才被脚本输出覆盖；不依赖选中的 View 因 ③（`!depends_on_selection && !is_empty`）继续 Skip，推送内容一直保留。`@update` 写**所有端**的槽并把 `cached_entity_id` 置 None、`is_loading` 置 false；在途的旧结果到达后按过期丢弃，但旧子进程不会被杀。——若该 View 依赖选中且其树是本端焦点树，会被脚本输出覆盖。

### 4.4 首帧 `init_views`

⚠️ **同步阻塞首帧**，慢命令直接卡住启动；只跑不依赖选中的 View；**不置** `cached_entity_id`/`is_loading`（靠后续广播的③避免重跑）；Err 分支不置 graphic_dirty、不归零滚动；**不先杀旧进程**。

### 4.5 输出限额与图形分派

| 项 | 值 |
|---|---|
| 单行 | `MAX_LINE_CHARS = 500` **字符**；实际阈值是 **>497 字符即截**：取前 497 字符 + `"..."`（结果 ≤500 字符），498–500 字符的行同样被截 |
| 总量 | `MAX_TOTAL_BYTES = 4MB`，超出 **break 不消费该行**（最终 ≤4MB + 行尾 1 字节 + 提示串）；⚠️ **字节上限触发的 break 不追加截断提示**——提示串只在「行数超 `max_lines`」时写入，按字节截断的输出与完整输出无法区分 |
| stderr | 独立线程排空，>8192 字节 break（可能略超） |
| reload-hook 错误串 | ≤**300 字节**（不是字符） |

- 图形分派靠 stdout **15 字节 peek** 判 `STREE_GRAPHIC\n`（14 字节）。⚠️ **用单次 `read()` 不是 `read_exact()`** → **隐式契约：producer 必须一次 write 输出至少 14 字节**，分两次写会落到 text 路径。
- 协议识别：Kitty 严格前缀 + 前 64 字节扫描；Sixel 允许 SGR 等前缀故扫前 64 字节。
- OSC 过滤**只在 graphic 路径**做（text 路径交 renderer 的转义闸门）。
- ⚠️ graphic 路径 `read_to_end` **无上限**先全量入内存才截 4MB（text 路径是流式带帽）——失控 producer 可撑爆内存。
- ⚠️ text 路径**单行非 UTF-8 让整段输出失败**；stderr 侧却静默跳过——两侧不对称。
- ⚠️ 管道读到 EOF **无超时**：子进程派生的后台进程若继承管道，要等它退出。

---

## 5. `--input`：输入状态机与浮层

```bash
--input "[instant:][search:] Name[Target]:Prompt:[@]OnSubmitTemplate"
```

占位符（OnSubmitTemplate）：`{id}` `{path}` `{display}` `{tags}` `{ids}` `{paths}` `{window}` `{input}`（另有 `{width}` `{height}` 与恒空串的 `{event}`）。⚠️ **`{stree_var_X}` 只在提示段展开，写进 OnSubmitTemplate 不会被替换。**
提示段另支持（激活时替换）：`{stree_targets}`（有选中 1 否则 0）、`{stree_marked}`（**恒 0**，引擎对标记一无所知）、`{stree_idx}` `{stree_total}` `{stree_visible}` `{stree_var_X}`。

⚠️ 提示文本不得含 `:`；`instant:` 须在 `search:` 前。
⚠️ **没有任何 Tree（无主树）时**五个提示变量才全回退 `"0"`；⚠️ **非 Tree 焦点时回退到主树（首棵树）的选中**，五个变量按主树取值而不是 0（`get_active_tree_name` 对非 Tree 焦点一律回退 `main_tree_name`，overlay.rs L35-41 的 `"0"` 分支实际不可达）。`initial_text` 非空则跳过变量替换、直接覆盖 prefix。
⚠️ `activate_input` **无 sink 参数**，多投影下只能按 active 端展开。

```bash
--input "instant:DeleteInput[Status]:Delete {stree_var_EFFECTIVE_COUNT} file(s)? (y/n):@${BIN_PATH}/brain-delete-confirm {input} {path}"
--input "instant:QuitConfirm[Status]:Quit? (y/n):@${BIN_PATH}/brain-quit {input}"
```

- 🆕 ⚠️ **SIGUSR reload 清栈不配对 deactivate**：前台主循环收到 reload 信号时直接 `engine.overlay_stack.clear()`，栈上输入框的 `InputState.is_active` 保持 true、buffer 不清；因 `is_active` 无读取方，当前无可见后果，但任何未来依赖该字段的改动都会踩到。
- 🆕 ⚠️ **输入框光标列按字符数而非显示宽度定位**：渲染时 `show_cursor(prefix_w + cursor)`，`cursor` 是 char 游标；buffer 含中文/emoji 时可视光标会偏左（每个宽字符少算 1 列）。

### 5.1 状态机硬契约

🔒 **光标以 char 为游标、byte 为落点**：`insert_char`/`backspace`/`kill_to_end` 都先 `chars().take(cursor).map(len_utf8).sum()` 换算字节位；`move_right`/`move_end` 上界用 `chars().count()`。任何一处改成字节索引，中文输入就 panic 或乱码。

- 🔒 **`activate` 与 `deactivate` 都清 buffer**：输入框不跨次保留内容（交互契约，不是默认值疏忽）。
- `prompt_template` 存原始模板，`prefix` 存替换后显示文本。
- ⚠️ `move_word_backward` 的 **cursor=1 死角**：`chars[0]` 为空白时 cursor 不动（Alt+b 无法越过前导空白回到 0）。
- 词跳跃空白口径是 `char::is_whitespace`（含全角），与 `format_command_result` 的 ASCII 口径不同。

### 5.2 按键处理

| 键 | 行为 |
|---|---|
| 普通 Char | 插入 buffer（`instant` 模式则**立即 Submitted，不进 buffer**） |
| Backspace | 删前一字符；**空 buffer 时 = Cancelled** |
| Ctrl-U / A / E / K | **清空整行**（`clear()`，buffer 与 cursor 同时归 0）/ Home / End / 杀到行尾（`kill_to_end`） |
| Alt-F / B | 词前进 / 词后退 |
| 其余（F 键/上下方向/PageUp/PageDown/Tab/Delete…） | ⚠️ **`_ => {}` 吞掉**，随后无条件标脏返 Updated；⚠️ **Left/Right/Home/End 不在吞掉之列**——它们分别映射 `move_left`/`move_right`/`move_home`/`move_end`，只有上下方向与功能键才落到兜底臂 |

🔒 这个兜底臂就是**浮层激活时的防穿透**：配合键盘路径「输入框激活且无作用域绑定则丢弃全局绑定」，全局键不会漏进浮层。
⚠️ `instant` 模式**忽略修饰键**（只看 KeyCode）：Ctrl+x / Alt+x 同样提交裸字母 `"x"`；非 Char 键（Esc/Enter）一律 Cancelled。（源码无注释说明是否有意，按边界处理）

### 5.3 浮层栈

- ⚠️ **只有配了 `target_override` 的输入框才进 `overlay_stack`** → 无 target 的输入框「已激活却不在栈上」，`has_active_input` 为假，`handle_input_key` 永远触达不到，防穿透也不生效，关闭须靠其它路径。
- `__CLOSE_OVERLAY__ Name` 按 source 名 `retain`，**一次性移除栈内所有同名层**；`__CLOSE_TOP_OVERLAY__` 只弹栈顶一个。🔒 语义不同，勿混用。
- ⚠️ 同名重复 activate **会重复压栈**（无去重），依赖 `close_overlay` 的批量移除兜底。
- ⚠️ `overlay_stack` 是**全局字段无端归属** → daemon 下任一端打开输入框后，**所有端**的信号/按键 keymap 作用域都读栈顶 `layer.source`（源码无注释；对比 `overlay_return_focus` 已按端分桶，更像未完成而非有意）。
- 提交：`sink` = 事件 origin，但 `{id}/{path}/{window}` **全读 active 端**；`@` 前缀 = 静默；⚠️ `on_submit` 为 None 或空命令**静默不执行不告警**。
- `search:` 输入框走 `search_focused_tree`（⚠️ 该函数读 **origin** 而非 active，是全文件唯一例外）；取消清搜索时 `applied > 0` 才挂选中广播。

---

## 6. `--statusbar`：指标探针

```bash
--statusbar "Name:FormatTemplate"
--statusbar "Status:[{stree_idx}/{stree_visible}] ({stree_var_MARKED_COUNT} marked) Search:'{stree_search}' | {stree_display}"
```

唯一永远拿不到焦点的组件，无前缀，也是 `--input` 最常见的劫持目标。
⚠️ 多行状态栏**只有第 0 行有内容**。

- 🆕 ⚠️ **状态栏第 0 行有第三个写者**：`last_error` 非空时渲染器在**第一个** StatusBar 窗口的第 0 行盖写 ` ERR: ... `（错误配色），覆盖同一帧的模板文本与 notice。按键会清 `last_error`（`handle_key_event` 开头），所以错误与提示互斥但不持久。

### 6.1 指标键全集（五层池）

```
树拓扑   visible total expanded roots relations idx depth search id display path tags
         trees markable scroll_v scroll_h
预览IO   view_v view_h view_w view_h_px buffer_kb view_max_v view_cmd cached_id loading views
布局渲染 layers windows containers overrides dirty edges intersections cols rows
         prev_cols prev_rows ast
交互焦点 focus history drag input pending mouse
系统     ipc_sock pid init
注入     var_*（@set-var）
```

### 6.2 取值口径与陷阱

- ⚠️ **`view_*` 八键仅在生效焦点是该 View 时写入** → 焦点在 Tree/Input 时这些键**不存在**，模板里的 `{stree_view_*}` **原样残留**（不替换为 0/空串）。`loading` 是唯一每个 View 都累加的键。
- ⚠️ **`idx` 是 1 基，但无选中仍显示 `"1"`** → 模板无法据 idx 判断「无选中」。
- ⚠️ **`containers` 是进程生命周期内累计分配数**（每次 parse/`@layout-reset` 以及**拖拽重排**（drag_surgery）都递增），不是当前 AST 容器数。
- ⚠️ **`view_h_px` 带 px 后缀但实为终端行数**（cells），不是物理像素。
- `ast` 只取**第一个 visible 层**，截 ≤60 字符（按 chars 非 bytes，中文安全）。
- ⚠️ **`{stree_key}` 是朴素字符串 replace 不是模板引擎**：逐 key 替换，且 HashMap 迭代序**每次进程启动随机** → 若某指标值恰好拼成 `{stree_xxx}` 格式，可能被意外二次替换。
- ⚠️ **notice 文本也会被 `{stree_key}` 展开**（源码无注释；是否想要属产品裁定 ❓）。
- `message` 在 `message_expire` 内覆盖 `format_template`；过期后由 `expire_status_messages`（两个主循环每帧调用）**清掉 `message` 与 `message_expire` 并全量标脏**。

### 6.3 临时消息

- `warn_operator` = 日志 + 状态栏 **3 秒**提示；无 StatusBar 组件时只剩日志。
- ⚠️ **消息是全局单槽非 per-sink**：daemon 下任一端触发的提示**同时出现在所有端**、3 秒后同时消失。
- 🔒 **标脏 Tree 必连带标脏全部 StatusBar**（状态栏模板引用 `{id}`/`{display}`，隐式数据依赖不是事件订阅）。该循环在**六处**各手写一份（`mark_dirty`、`set_focus`、`set_focus_for_sink`、鼠标点击夺焦、悬停夺焦、`@set-var`），新增联动点前先搜这六处。

---

## 7. 注入 `[Target]`

```bash
--input "Input[Status]:Input your..."
--on "ctrl-a=__ACTIVATE_INPUT__ SearchInput"
```

`Name[Target]` —— 名字与方括号之间**没有冒号**。⚠️ `[Target]` 实际是**必填**：无 `[Target]` 的 Input 虽会被 `activate()`，但不压入 `overlay_stack`，而键盘路径只读栈顶——它永远收不到按键。有 `[Target]` 时可劫持任何布局窗口（含本不可聚焦的 StatusBar），Input → Statusbar 最出彩（vim 风格）。
`--on` 里写 `activate_input Name`（**含尾随空格**的前缀）会被改写成 `__ACTIVATE_INPUT__`。

---

## 8. `--on`：绑定

```bash
--on "Where:What=Do"
```

`Where` 是**单一一个作用域**（见 §0.1 的组合结论）。`What` 是键或信号。

### 8.1 默认 22 条键位（全落全局域，用户 `--on` 同键覆盖）

| 键 | 动作 | 键 | 动作 |
|---|---|---|---|
| `q` | `__EXIT__` | `g` / `G` | `__TOP__` / `__BOTTOM__` |
| `esc` | `__CLOSE_TOP_OVERLAY__` | `H` / `L` | `__SCROLL_LEFT__` / `__SCROLL_RIGHT__` |
| `tab` | `__CYCLE_LAYER__` | `ctrl-u` / `ctrl-d` | `__SCROLL_HALF_UP__` / `__SCROLL_HALF_DOWN__` |
| `up` / `k` | `__UP__` | `enter` | `__ENTER__` |
| `down` / `j` | `__DOWN__` | `ctrl-h`/`j`/`k`/`l` | `__FOCUS_LEFT__`/`DOWN`/`UP`/`RIGHT` |
| `left`/`h`/`right`/`l` | **全 `__EXPAND__`** | | |

🔒 **`h`/`l`/`left`/`right` 都是展开/折叠，不是 vim 左右移动**。真正的水平导航是大写 `H`/`L`。
🔒 **大小写敏感是硬契约**：`g/G`、`h/H`、`l/L` 分别绑不同动作，靠解析侧保留原始大小写 + 查找侧归一**双侧对称**实现。任一侧改动让大写绑定**静默失效**。

### 8.2 键名池与归一

- 单字符：`a` `1` `/` `?` `space` `quote`（表示 `'`）。
- 修饰：`ctrl-h` `alt-enter` `shift-a`（归一为 `A`）。**只支持单修饰键前缀**——`ctrl-alt-x` 非法。
- 导航：`up` `down` `left` `right` `home` `end` `pageup` `pagedown`。
- 动作：`enter` `esc` `tab` `backspace` `delete`。功能键 `f1`–`f12`。
- 🔒 **SHIFT 归一只对「纯 SHIFT + ASCII 字母」**：`shift-1` 保留 SHIFT；`SHIFT|ALT` 组合不归一（查不到绑定）。
- ⚠️ `What` 含空格或不匹配 → **整条静默忽略，无警告**。
- ⚠️ **单字符 `What` 永远被解析为键**，永不到信号分支 → 信号名必须非单字符（且全 unicode alnum 或 `_`，中文名合法）。

### 8.3 其它解析细节

- `@` **只去一个**：`@ @echo hi` → 去首个 `@` 与空格 → `@echo hi`（第二个保留）。
- `q=@` 是**合法绑定**（silent=true, args=[]），靠下游 `is_empty_command` 兜底。
- `BindConfig::parse` 先填默认再逐条覆盖；解析失败整条忽略。

### 8.4 信号池（9 个）

| 信号 | 触发 | 机制要点 |
|---|---|---|
| `select` | Tree 高亮光标移动 | 载荷级去重 + **200ms 节流 + 尾沿补发**（详见下） |
| `click` | 节点左键单击 | 需 Tree 带 `click:` |
| `confirm` | 鼠标双击 或 `__ENTER__` | 双击判据 = **300ms 内 ∧ 同面板 ∧ 同 id**；右键拖会清双击计时防幽灵双击 |
| `right_click` | 节点右键**按下**，以及**右键拖拽经过节点的每一个 Drag 事件**（无需 `click:`） | 用于框选标记类业务；⚠️ 一次拖选会按鼠标事件数连续触发多次脚本 |
| `focus` | 组件获焦点，**仅三条路径会发**：鼠标点击、鼠标悬停、`__TAB__` | 需 Tree 带 `focus:`；点击/悬停判「焦点真变化」才发，`__TAB__` 只看目标树是否带 `focus:`（单候选时不判变化）。⚠️ `__CYCLE_LAYER__`、`__FOCUS_*`、operator `set_focus` 切焦点**都不发** `focus` |
| `blur` | 组件失焦 | ⚠️ **当前跑不了脚本**，见下 |
| `init` | 引擎初始化后一次 | ⚠️ 启动 `--select` 先于首帧时 `{id}/{path}` **非空** |
| `reload` | IPC `stree update` 成功刷新 Tree 数据/分区后 | 携带完整选中载荷；**不是** `trigger_reload` |
| `quit_request` | **`__ESC__`**（需显式绑定 `esc=__ESC__`）且引擎处于最干净状态 | 引擎拒绝自行退出，交脚本决策。⚠️ 默认 `esc` 绑的是 `__CLOSE_TOP_OVERLAY__`，不会走到这里 |

**select 的真实节流语义**：

```
去重（键 = 树名+id+ids+paths，按 origin 分桶）
  → 200ms ready 闸
    → emit（内层还有一次节流）
```

- 🔒 **窗口内不发也不记键**，靠每帧 flush 重试补发——这是「最迟 200ms 必达」的实现方式，不是漏记。
- ⚠️ **`force` 形同虚设**：去重先于 force，200ms ready 闸**也不看 force** → `--after-select` 的「绕过节流」意图**未实现**。
- ⚠️ **去重键按 origin 分桶，但节流桶 `last_emit["select"]` 是全局单桶** → A 端刚发过，B 端 200ms 内的 select 被压到尾沿重试。
- ⚠️ **`emit` 返回 true ≠ 已执行脚本**：无绑定、空命令、内部指令命中、真发脚本四种都返 true；且线程内执行结果被吞（spawn 失败与退出码不可见）。**无绑定也会记去重键**。
- ⚠️ 载荷树名/选中读 **active**，`{window}` 读 **origin**；operator 路径传 `VOID_SINK=0`，而首个 attach 端 sid 也是 0 → operator 信号的 `{window}` 可能取到 sid 0 端的覆盖焦点。

**⚠️ blur 当前跑不了脚本（原文误导已改）**：

- 非内部指令的 blur 绑定**没有 else 分支**——解析完占位符后什么都不做。
- 内部指令命中后，以**内部指令名**（如 `__TOGGLE_LAYOUT__`）为**程序名**调 `execute_command_silent` → 正常环境必 NotFound 被吞；**若 PATH 恰有同名可执行文件则被意外执行**（快照定性坏味）。
- 👉 **别把「保存临时状态」绑到 blur 上**，当前不会执行。

**⚠️ `reload` 循环警告**：往同一个 Tree 再推 `stree update` 的 `reload` 绑定会形成循环，请在脚本里加守卫。（原文写的 `load` 不在信号池，应为 `reload`。）

🔒 **信号绑定一律静默执行**——配置的 silent 标记被丢弃，无论 `@` 与否都走静默（stdin/out/err 全 null）。

- 🆕 ⚠️ **`blur` 只由 operator 焦点路径挂起**：`pending_blur` 的唯一写入点是 `set_focus`；TAB/方向键/图层循环/鼠标点击/悬停都走 `set_focus_for_sink`，从不挂起 blur。因此即使用户把 blur 绑到内部指令，日常键盘导航也不会触发它，只有 `@layout-show/hide`、`__TOGGLE_LAYOUT__` 等 operator 级焦点变化才会。

### 8.5 keymap 作用域解析

```
候选序 = [组件名] + keymap 链（按 '+' 拆分，从右向左）
```

- 组件名**恒首位**。
- 未设置 keymap → 回退 `default`（大小写不敏感）→ 含全局包。
- 🔒 **显式命名不含 `default` 就没有全局兜底**：`keymap:foo` → `[组件名, foo]`，**全局绑定失效**；`keymap:default+foo` 才带全局。这是配置面可见行为，不是遗漏。
- 浮层优先读**栈顶 `layer.source`**（输入框自身作用域）而非 target。
- 无焦点 → `[None]`，此时**组件名作用域整体缺席**。
- 🔒 绑定匹配读**本端生效焦点**（曾读全局导致「书签跳转永远进 A 窗格」），与 `{window}` 同源。

### 8.6 内部指令词表（`__` 开头，零进程开销）

| 指令 | 参数 | 行为 |
|---|---|---|
| `__EXIT__` | — | **关闭我的界面**：前台退主循环；daemon **只断该投影** |
| `__DAEMON_EXIT__` | — | **唯一键盘终结会话动词**，仅 daemon 生效；前台误用给状态栏提示 |
| `__ESC__` | — | 三级降级（见下）。⚠️ 默认键位表里**没有任何键绑到它**，需显式 `--on "esc=__ESC__"` |
| `__TAB__` | — | 可见层主组件间轮转焦点 |
| `__CYCLE_LAYER__` | — | 跨 Z 层轮转（优先取该层在焦点历史里的组件＝空间记忆） |
| `__UP__` / `__DOWN__` | — | Tree 移动选中 / View 滚动 |
| `__SCROLL_HALF_UP__` / `__DOWN__` | — | 半页；步长 = `(content_h/2).max(1)`；Tree 用 `calc_scroll_offset` 保选中屏幕行尽量不变 |
| `__TOP__` / `__BOTTOM__` | — | 跳顶/底；空可见集原样不动 |
| `__EXPAND__` | — | 展开/折叠当前节点 |
| `__ENTER__` | — | 切换展开 + 发 `confirm` |
| `__SCROLL_LEFT__` / `__RIGHT__` | — | 水平滚 **5** 字符 |
| `__FOCUS_LEFT__`/`RIGHT`/`UP`/`DOWN` | — | 方向焦点切换（中心距平方排序，tolerance 2 格，平局取先声明者） |
| `__ACTIVATE_INPUT__` | Name | 激活 Input（劫持其 target） |
| `__TOGGLE_LAYOUT__` / `__SHOW_LAYOUT__` / `__HIDE_LAYOUT__` | Name（图层内任一窗口名、图层名，或**图层序号**） | 图层显隐 |
| `__CLOSE_OVERLAY__` | Name | 关指定 Input 浮层（批量同名） |
| `__CLOSE_TOP_OVERLAY__` | — | 关栈顶浮层 |
| `__NOOP__` | — | **吞键**。防全局绑定泄漏进特定组件的精确防火墙 |

🔒 **词表封闭（I9）**：`from_args` 只认 `args[0]` + 一个可选参数；**无参动词多带参数**（`__TAB__ x`）落 `_ => None`，⚠️ **随后被当作普通外部命令执行**（程序名就是 `__TAB__`）：前台非静默路径 spawn 失败写 `last_error`（「Failed to execute」），daemon 非静默路径打包成 RUN 帧交给 attach 端，静默路径与信号路径完全无声。没有专门的「未知内部指令」告警。新增动词必须同时改词表与键盘分派。新增动词必须同时改词表与键盘分派。

**`__ESC__` 三级降级**（⚠️ 默认键位不触发，需显式 `esc=__ESC__`）：关浮层 → 收 z>0 图层 → 清各树搜索 → 都没得清才发 `quit_request`。顺序反了就会「本想关图层却退出了」。清搜索遍历全部 Tree 但只有 `applied > 0` 的才挂选中广播。⚠️ **默认 `esc` 绑的是 `__CLOSE_TOP_OVERLAY__`**：栈空时是 no-op（不收图层、不清搜索、不发 `quit_request`）；栈非空时全局绑定被防穿透规则丢弃，Esc 以 Cancelled 身份进入输入框，效果等同 `__CLOSE_OVERLAY__ <栈顶 source>`（批量）而非 `__CLOSE_TOP_OVERLAY__`（弹一个）。顺序反了就会「本想关图层却退出了」。清搜索遍历全部 Tree 但只有 `applied > 0` 的才挂选中广播。
⚠️ 默认 `esc` 绑 `__CLOSE_TOP_OVERLAY__`（键盘分派点 `handle_key_event` → `close_top_overlay()`），三级降级是 `__ESC__` 的行为（`handle_key_event` → `handle_esc_action`），默认键位没有任何键绑到 `__ESC__`。26 个内部指令的键盘分派点全部在 `handle_key_event` 的单个 `match internal_cmd` 内（见本条结论 #7）；信号路径的 `apply_internal_command` 只认 ToggleLayout/ShowLayout/HideLayout/ActivateInput 四种。

**导航边界**：移动/跳转在首末行**截停不回环**；水平左移钳 0，⚠️ **右移无内容上界**；渲染侧按跳过量整行跳过，超出行长时只剩行首 `<`（不 panic，指示符误导；仅内容变更时归零自愈）。

**焦点两条路径**（🔒 硬边界）：`set_focus` = operator（广播全端 + 焦点历史 + blur）；`set_focus_for_sink` = 本端交互（只写 origin 覆盖层）。混用会出现「TAB 视觉切了数据面不切」的双源倒挂。
🔒 **`set_focus_for_sink` 刻意不挂选中广播**——实测踩坑：TAB 切树会重跑视图脚本，脚本重入时误杀运行中进程（表现为 TAB 切树即弹 reload-hook Err）。选中驱动的刷新只由 j/k、点击、搜索、加载承担。
⚠️ `handle_tab` 起点为 None **或当前焦点不在可见候选集里**时 `current_idx` 取 0，于是落到**第二个候选**（跳过首候选；行为已证实，源码无注释说明是否有意）。⚠️ `cycle_layer` 在**目标层没有焦点历史命中时**（不限于单可见层）都取该层首个 rect，若为 StatusBar/nofocus 则被 `set_focus_for_sink` 拦下**不顺延**。

- 🆕 ⚠️ **七个导航函数在无树布局下可达 panic**：`toggle_expand` / `move_up` / `move_down` / `jump_to_top` / `jump_to_bottom` / `move_up_n` / `move_down_n` 都以 `focused_view_of(active).expect("no focused view on this sink and no global focus")` 取焦点；`--tree` 不是必填项，没有任何 Tree 时全局焦点为 `Focus::None`，首次按 `k`/`up`/`g`/`G`/`h`/`l`/`enter` 即 panic（panic hook 会夺回终端，但会话终止）。

### 8.7 执行模式与终端交接

**两种模式**：

- **阻塞**（无 `@`）：引擎把 TTY 交给命令，主循环**不阻塞**（spawn 后每 tick `try_wait` 探测退出，P-episode I1），退出后才恢复 TUI。适合 `vim` 类。
- **静默**（`@`）：后台线程异步执行，stdio 全 null，引擎继续渲染。不适合需要 TTY 的程序。

**分派序**（`execute_binding`）：

```
RUN 帧（非静默 ∧ 有 attach 通道）
  → 单槽拒绝（已有交互命令在跑 → warn_operator）
    → daemon 非静默 spawn（不夺 TTY）
      → 静默独立线程
        → 前台 spawn（挂起 TUI）
```

- ⚠️ **只有一个交互槽**：并发交互命令被拒绝并告警（并发子进程＝语义扩张）。
- 🔒 **终端交接三层防御**：`tcsetpgrp` 临时忽略 SIGTTOU（失败也还原 prev）+ 成功后补发 SIGCONT（消「已停子进程不唤醒」竞态）+ 失败回滚。
- 🔒 **必须开 `/dev/tty` 而非 STDIN**（`find | stree` 时 stdin 是管道，编辑器一读就退）。
- 🔒 **suspend 立即 flush，restore 正常路径不 flush**（D11：与 force_full 帧合成一批，消 16ms 空屏）；**回滚路径 restore 后立即 flush**（不产渲染帧，是另一回事）。
- **交互期间**：引擎抑制布局/键盘/渲染（I2 唯一状态源＝episode 存在），但 **IPC 照常 apply，故 `OK` 语义不变**。daemon 无屏恒不抑制。
- ⚠️ **收尾不再 `trigger_reload`（D10a）**：编辑器返回后**树数据不自动刷新**，由绑定脚本自己推。🔒 这是为消灭引擎侧竞争写者（reload 派生的 select 信号会冲掉段落脚本刚推的状态栏消息）——**别「顺手」把 reload 加回来**。
- 🔒 收尾必须按 origin 裹 hydrate/stash（A2），否则分区独有 id 解析成 None，`{path}` 变空。
- ⚠️ 静默线程与 attach RUN 的 `.status()` **都被吞**：命令不存在/spawn 失败/非零退出全不可见。
- **注入子进程的环境**：`STREE_SOCK`、`STREE_CLIENT_KEY`（按端）；`execute_command_args` 另设 `FORCE_COLOR`/`CLICOLOR_FORCE=1`；**RUN 帧 env 是硬编码三变量白名单** `STATE_DIR` / `STREE_COMMON_LIB` / `VIEW_BIN`（非全环境继承）。

⚠️ **RUN 帧下发的命令拿不到 `STREE_SOCK`**：白名单只有三变量，且 attach 客户端进程从不设置 `STREE_SOCK`（只有引擎进程 main.rs:209 设）。RUN 脚本里裸 `stree update <Target>` 会报 "$STREE_SOCK not set" 退出 2，必须带 `--key <daemon_key>`。

### 8.8 阻塞脚本调 `stree update`：同步已安全，后台推会晚到

- **同步调用**（不带 `&`）→ **不再死锁**（P-episode I1 已把前台执行改为 spawn + 每 tick `try_wait`，主线程不阻塞；交互期间 IPC 照常 apply 并回 `OK`，见 §8.7）。🔒 同步推反而是推荐做法——数据保证在编辑器退出、`refresh_after_episode` 之前落地（lifecycle.rs:92 注「同步推已安全」）。⚠️ 旧版 `status()` 阻塞主线程时代的"真死锁"已随 I1 消失。
- **异步调用**（后台 `&`）→ 不死锁，但 IPC 可能晚于段落收尾抵达：主脚本 `exit 0` → 引擎 `poll_interactive_episode` 收尾刷新 → 后台帧随后 apply，多一次状态栏/树重绘（晚到更新，非交错闪烁）。
- 加 `sleep` 只是拉开"后台帧抵达"与"段落收尾"的时间差，让晚到更新更容易观察——**这是诊断信号，不是修复手段**。

👉 阻塞脚本里**同步调 `stree update` 是安全的**（P-episode I1 之后），且同步优于后台 `&`：同步保证数据先于收尾刷新落地。旧建议"不要调 `ipc_*`"针对的是 I1 之前的阻塞主线程实现，已作废。需要阻塞 TTY 的编辑器类命令仍走阻塞模式（不带 `@`）。

---

## 9. `--relations`

2 列 TSV，把平铺列表变成可折叠树：

```text
ParentID\tChildID
```

### 9.1 建树规则

- **根判定 = 从未作为 ChildID 出现过的 id**（从 entities 按**输入顺序**过滤，roots 保序）。
- **孤立实体 = 叶子根节点**。
- 兄弟顺序 = `build_child_index` 的 Vec 顺序 = **relations 文件输入顺序**。改文件顺序会改树的兄弟顺序。
- 深度：根=0，child=parent+1，供缩进（`2 * depth`）。
- 关系表引用不存在的 child → **静默跳过**，不报错不 log。
- `parse_relations` **不去重**；去重只在 `build_child_index`（同父内 `Vec::contains`）。
- 文件打开失败 → `parse_relations` 返回 Err，⚠️ **但两处调用点都 `unwrap_or_default()` 吞成空 relations**（树静默塌平，无日志）；行内字段问题却是 `log_warn` 跳过——三层口径不一。

### 9.2 环与 DAG

- 🔒 **环检测只查祖先链**（visited 每 child 克隆向下传，**不含兄弟**）——这样共享子节点不被误截断。勿改成全局 visited。
- ⚠️ **纯环实体整棵消失**：A→B→A 且无任何非环父节点 → A、B 都在 child 位 → 都不是根 → 从根不可达 → **完全不出现**（不是截断）。只有**从非环根可达的环**才被截断并告警。
- ⚠️ 环告警用 `eprintln!` **绕过日志通道**（正常前台已被 dup2 兜住不糊屏，仅日志初始化失败时才糊）。
- ⚠️ **多父 DAG 允许**（去重只在同父内）→ 共享子树按父逐份深拷贝，深度大时**指数膨胀**（结构允许，数据未证）。
- ⚠️ 整树 entity 深拷贝 → 大库内存翻倍。
- ⚠️ `depth` **字段**（相对根深度）与 `depth()` **方法**（子树最大深度）同名异义。

### 9.3 与渲染的关系

- `is_flat` 依赖 `child_index` **不依赖 `visible_ids`** → 展开/折叠不改 `is_flat`（🔒 故根行不会左右跳动，勿改成依赖 visible_depths）。
- ⚠️ `has_children` 用 `contains_key` 而 `is_flat` 用 `!kids.is_empty()`，谓词不一致；但 `build_child_index` 只在 push 前建条目，**永不产生空 Vec**，`id -> []` 在当前源码不可达，属理论口径不一。→ `id -> []` 时**画 `>` 箭头却按平铺渲染**（口径不一）。
- ⚠️ **relations 重读失败被吞 → 树静默塌平无告警**。⚠️ 两处调用点（`Engine::new` 与 `parse_tree_data`）兜底语义**一致**：都是 `parse_relations(..).unwrap_or_default()` → 空 relations。⚠️ "保留旧 relations" 只发生在**未配置** `--relations` 的 `else` 分支（`t.dataset.relations.clone()`），不是失败兜底。
- 有搜索词时**只列匹配项，不看展开态**。

---

## 10. IPC 机制

引擎启动创建 Unix socket，路径以 `$STREE_SOCK` 暴露给每个子进程。

### 10.1 线格式（P13 单一格式）

```
[4B target_len u32][8B data_len u64][4B meta_len u32][target][data][meta]
```

16 字节定长大端头。**无版本字段、无协商、无降级**——CLI 与引擎同仓同编译，不存在混版窗口。🔒 线格式变更必须两端同发。

| 上限 | 值 |
|---|---|
| `target_len` | 1..=128 字节 |
| `data_len` | ≤512KB |
| `meta_len` | ≤1024 字节 |

`data` 是 String（`from_utf8_lossy`）→ **二进制必须 base64**。
应答：处理后写 `OK`；头校验失败写 `ERROR: Invalid header`。

### 10.2 meta 段（原子提交）

`"k=v|k=v"`，随数据帧携带以便帧内原子应用：

| 键 | CLI 注入 | 语义 |
|---|---|---|
| `sink` | `--sink <client_key>` | 分区路由；缺省 = 全局 |
| `select` | `--after-select <id>` | 数据落地后立即应用的选中 id |
| `title` | `--after-title <text>` | 同帧应用的 Tree 标题 |
| `stream` | `--follow` 隐含 | `"1"` = 流式：保持连接、不重置滚动、latest-wins 合并 |
| `pixels` | `--pixels WxH` 隐含 | data 是 base64(RGBA)，引擎解码光栅化 |

🔒 **解析宽松、生产严格**：`parse_meta` 什么都吃（未知键忽略、无 `=` 段忽略、重复键后者生效、值可含 `=` 按首个切）；`encode_meta` 什么都不让过（含 `|` 就拒、总长 >1024 拒、Err 带原因 CLI 报错退出**不发残帧**）。这个不对称是协议不腐败的关键——坏帧只能来自 bug，不能来自用户输入。

⚠️ 三处不对称：
- `sink` 空串被**静默过滤**不报错；`select` 空串**直接 Err**。
- `title=` 空值是**有效值**（`Some("")`）。
- `encode_meta` **无 pixels 参位**，pixels 由 CLI 在编码后追加 `|pixels=WxH`，**绕过 `|` 校验**（靠「引擎自造整数拼接」这个前提）。

### 10.3 流式与像素

| 模式 | 分帧 |
|---|---|
| `--follow` | 按行（一行 = 一帧） |
| `--follow --nul` | 按 `\0`（一块 = 一帧，可含换行） |
| `--follow --pixels WxH` | 按长度（每帧恰好 W×H×4 字节裸 RGBA） |

- `--pixels` 与 `--nul` **均隐含 `--follow`**。
- 所有流式帧自动带 `stream=1`。引擎保持连接、**不重置滚动**（否则 30fps 把视图钉在顶部）、把一个 16ms tick 内抵达的多帧**按 target latest-wins 合并**（防 producer 快于渲染时延迟累积）。
- ⚠️ **流式模式静默丢弃 `--after-select` / `--after-title`**，无告警。
- ⚠️ 行模式只剥 `\n` **不剥 `\r`**（空行发空数据帧）；`--nul` 模式**跳过空帧**——两模式不对称。
- ⚠️ 流式写失败**静默 break**，不报错不改退出码。
- **像素帧**：CLI base64 编码（33% 开销）→ 引擎解码 → `ViewContent::Pixels` → `draw_pixels` 最近邻重采样，写半块字符 `▀`（fg=上半像素，bg=下半像素）直写 cell。
- ⚠️ **构造期上限**：`W*H*4 > 256KB` 直接拒绝（base64 后 ≈341KB ≤ 512KB）。
- 🔒 **解码失败/字节不足回退纯文本**（显示 base64 原文，不静默画黑帧）。
- ⚠️ base64 允许 MIME 换行；pad 校验不完整（`AB=D` 被接受）。
- ⚠️ 非流式 stdin **硬截断 512KB**，超出静默丢弃；截断点落在多字节字符中间时返 InvalidData（退出码 1）。stdin 是 TTY 时发空数据不挂死。

### 10.4 服务端预算（不阻塞的代价）

| 常量 | 值 |
|---|---|
| 活连接上限 | 32（超限写 `ERROR: too many ipc connections` 后 shutdown） |
| 单连接单 tick 读预算 | 4MB |
| 单连接累积上限 | 1MB |

- 非阻塞 fd + 字节累积器 + `slice_frame` 增量切帧。🔒 **半包不消费字节**（`rest.len() < 16` 先返 None，头满后才判长度合法性）；粘包按偏移逐帧切净。
- **两种帧两种生命周期**：一次性帧（`update`/`@ping`）handler 返 true → 回 `OK` 即断；流式帧 handler 返回值**被丢弃** → 不回 OK 不断。
- ⚠️ 非流帧 handler 若返 false 是**协议违反**：conn 保持但客户端等不到应答。
- ⚠️ **坏头检查在流帧 apply 之后** → 坏头不阻止已收集的 latest 流帧应用；累积超限是**静默断**（只 log），与坏头的「回 ERROR 再断」不同。
- ⚠️ 同连接「合法帧 + 坏头」会让客户端读到 `OK` 与 `ERROR` **拼接串**，判为失败并原样打印。
- 🔒 服务端超时常量已删（非阻塞 fd 上 `SO_RCVTIMEO` 是空操作），防洪泛靠非阻塞读 + 读预算。客户端侧阻塞 socket 的 timeout 才有效。

⚠️ IPC 侧逐连接 `set_nonblocking(true)` 同样**吞错**（ipc.rs:322），与 attach 侧（§11.2）同款：失败则该连接保持阻塞 fd，`pump_conn` 的 `read` 会阻塞主循环。

### 10.5 `@` 系统指令（I9 封闭词表）

```bash
stree update "@exit"                      # 整进程退出（≠ 断投影）
stree update "@ping"                      # 空操作（探活）
stree update "@layout-reset"              # 回规格
stree update "@layout-show <Layer>"
stree update "@layout-hide <Layer>"
stree update "@select <TreeName> <ID>"
stree update "@title <TreeName> <Text>"
stree update "@set-var <Key> <Value>"
```

**整个 target 必须用双引号包起来。**

- 🔒 以 `@` 开头的 target **一律在此吞掉**，不再按组件解释；未知指令/参数非法 → 状态栏 + 日志告警，**零副作用**。
- ⚠️ **无参指令带参数 = 意图落空**：`@exit foo` / `@ping x` / `@layout-reset y` **只告警不执行**；⚠️ 连 `@exit `（尾随空格）都落这条分支。告警是唯一线索。
- ⚠️ `@select` 的 id **不 trim**（`@select t  abc` 会以 `" abc"` 为目标而落到保持逻辑）；`@title` 不 trim 应属有意（标题原文保留）。
- `@set-var` 值可空串。
- `@layout-reset` 的**完整覆盖面**：清 `window_rect_overrides` + dims 戳归 (0,0) + **清 auto_overrides** + 重 parse 蓝本（浮窗几何一并归零）+ **显式置 `needs_relayout`**。🔒 漏最后一项就不重排（重 parse 生成新 `__c{n}` 而指纹不含 container id，这是必须显式置旗标的另一半理由）。
- ⚠️ **`@exit` 与 `__EXIT__` 语义相反**：前者 `request_quit()` → **整进程退出**；后者在 daemon **只断该投影**。同名不同义。
- ⚠️ **标题当前实现 = 全局单槽** `TreeState.title_override`（不进分区六字段 swap、不进 per-sink 覆盖层）；分区帧（`--sink`）与 `@title` 都直写它，一个端推的标题对所有端可见。🔒 设计归属尚未裁定（transactions.rs:31-32 注），裁定前不引入 `TitleIntent`。🔒 裁定前不引入 `TitleIntent`——这是故意留的空位。

### 10.6 原子提交与选中语义

**编排次序**：全局帧 = `换代 → (meta.select) Broadcast(select, All) → (meta.title) 标题`；⚠️ 分区帧 = `换代 → W1 告警 → (meta.title) 标题 → (meta.select) Broadcast(select, ClientKey)`——**标题与选中的先后在两种帧里相反**。
返回 None = **整帧丢弃且 meta 不半应用**。⚠️ 但入口 stash 在 parse 之前已执行（幂等无害，别读成「完全无副作用」）。

**四条与迁移前的行为差异（都是设计目标态）**：

1. 全局 `meta.select` **不再强制写进带分区的端**——目标不在其分区时该端保持自己的选中。
2. 全局数据更新重校验带分区的端时**按其分区解析**（原按蓝本会把选中改成其分区里不存在的 id）。
3. `meta.select` 目标失效时各端**保持自己选中**（原会把光标移到原行位置）。
4. 不带 `--sink` 的 `@select` 写**全部端与蓝本种子**（原只写当前活动端）。

**刷新强度三档**（⚠️ 改任一档都会改变「operator 推数据后脚本是否被唤醒」）：

| 路径 | force_select | reload |
|---|---|---|
| 分区数据帧 | true | true |
| `@select --sink` | false | false |
| `@select` 无 sink | **完全不调 refresh**，只置 pending 等帧尾 flush |

**Bug#12 选中解析契约**（🔒 有测试锁定：tree.rs:323/336 两条 + tests.rs:1600 空可见集一条）。⚠️ 第三行「空可见集 → (None, 0)」的事实源不在 `resolve_selection`（它对空集保留原 idx），而在动词代数 `apply_selection_to` 的 `Plane::empty()` 覆盖。：

```
id 在数据集 → 可见则跟行；不可见则 idx 原地不动（保持逻辑选中）
id 不在   → cur_idx 超界钳末项，否则原地，取该行可见项
空可见集  → (None, 0)，idx 必须归零
```

⚠️ **W1 告警的时序盲区**：「无在线端」在数据落盘**之后**判定。写入瞬间该端恰好断连 → 报告警但分区已持久化，重连后照常恢复。**此告警只说明「当前无人观看」，不是写入失败信号。**

### 10.7 CLI 退出码与超时

| 码 | 含义 |
|---|---|
| 1 | target 空 / `encode_meta` 失败 / `--pixels` 参数非法 / 任何 socket I/O `Err`（`?` 传播，main 返回 Err）|
| 2 | 注册表无此 key / `$STREE_SOCK` 未设 |
| 3 | 连接被拒 |
| 4 | 应答非 `OK` |

- `--key` 走注册表 `lookup_alive`（内部 **500ms** ping）；缺省读 `$STREE_SOCK`。
- ⚠️ **`run_ctrl_command` 全程不设任何超时** → daemon 停摆时 `write_all`/`read_to_end` 可无限阻塞，**CLI 挂死**。

### 10.8 SIGUSR1 全量重载

```bash
kill -USR1 <stree_pid>
```

每个 Tree 的源命令重新执行（relations 也重读）。
⚠️ 先 `mark_all_dirty`；**每树一线程无并发上限**；不置 is_loading、不清 cached（只换数据）；⚠️ 复用 `execute_reload_hook` 故**报错文案硬写「reload-hook」**——排障时看到它不一定是钩子，也可能是树数据源命令。

---

⚠️ SIGUSR1 重载前主循环**先 `overlay_stack.clear()`**（前台 main.rs:375、daemon main.rs:789），再 `trigger_reload`——重载会顺手关掉所有打开的浮层。

## 11. Daemon 与投影（多终端）

```bash
stree --daemon fm --layout ... --tree "MainTree:cat t.tsv" --on ...
stree attach fm                    # 把任意终端变成该 daemon 的一块屏
stree ls                           # 列注册实例（ping 探活）
stree kill fm                      # SIGTERM，统一收口
./generate.sh | stree update --key fm MainTree
```

### 11.1 启动与注册表

- 父进程 `spawn_daemon_and_wait`：`current_exe` + 原参重拼，`STREE_DAEMON_CHILD=1`，stdin null，stdout/stderr 追加到 `stree_daemon_<key>.log`，**setsid 脱离控制终端**（免受 tmux SIGHUP）。
- **就绪判据 = 注册表 `lookup_alive` 得通**（Engine 已注册且可 ping）；轮询 50ms；超时 `STREE_DAEMON_READY_TIMEOUT`（默认 **15s**，解析失败静默回退）；超时 kill+wait；子进程先死则透传退出码。
- **幂等**：同 key 已有活实例直接成功。
- `stree kill` 的**收口判据不是 pid 存活，而是 socket ping 失败**（200ms ping，100ms 轮询，5s deadline）。⚠️ 分不清干净收口与崩溃，后者仍打印「已退出并完成清理」。
- ⚠️ **daemon 数据集必须靠 `--tree "Name:cmd"`**（直接 `Dataset::new`，不依赖 stdin 管道）。

### 11.2 投影协议

**下行帧头 14B**：`[ver u8][type u8][epoch u32BE][seq u32BE][len u32BE]`

| 类型 | 语义 |
|---|---|
| FULL | 客户端**无条件接受并重置对齐** |
| DIFF | 要求 `(epoch, seq)` 连续，否则丢帧发 SYNC |
| REJECT | 优先消费，显示原因后干净退出（超 **MAX_SINKS=8** 时发） |
| RUN | payload=命令串；**在序号检查前消费，不占 seq** |

**上行**：KEY / RESIZE / SYNC / MOUSE / EXECDONE / HELLO。

- **client_key 三层优先级**：`--session` > `STREE_CLIENT_KEY` > 全新随机（时间戳+pid）。客户端消毒 **仅 `a-zA-Z0-9_-` 且 1–64**（防路径遍历与长度截断）。
- HELLO **连接后首条**（先于 Resize）。⚠️ **daemon 侧只做 UTF-8/trim/非空/长度校验，不消毒字符**（仅客户端做），而该 key 会进 `STREE_CLIENT_KEY`。
- ⚠️ **客户端完全不校验版本字节**（只看 type）；无协商。
- ⚠️ 客户端无 DIFF 显式判定（else 兜底），daemon 侧亦 `FULL else DIFF` → **新增帧类型需双端同步改**。
- 🔒 **反序列化拒绝不兜底**：非法 key kind 不兜底成 Release（畸形字节伪装 Release 会让引擎把按下当抬起）；非法 mouse btn/kind 直接丢。
- 🔒 **未知上行类型逐字节自愈**（丢一字节 + 紧随的真实 Resize 校正）是 v1/v2 互通支点；但**半包不是自愈**——break 等下次读取。
- **背压策略两套**：Diff 队列满 → 丢帧 + 重挂 `pending_full`（下帧全量补齐）；RUN 队列满 → 丢帧只留日志（用户键触发一次性，不可重发）。
- 🔒 **主循环零阻塞是架构级不变量**：写走独立线程 + `try_send`，`write_all_nonblocking` 只 sleep 1ms **绝不改 socket 阻塞态**。
- ⚠️ 逐连接 `set_nonblocking` **吞错**——失败则该端保持阻塞 fd，`drain_upstream` 会**卡死 daemon 主循环**（击穿不变量）。
- ⚠️ 单端内层 read **无每 tick 预算** → 灌数据客户端可饿死其它端与渲染（IPC 侧有 4MB 预算，attach 没有）。
- ⚠️ accept 非 WouldBlock 错误（EMFILE）**静默 break 无日志**。
- `Ctrl-Q` 本地脱离（⚠️ 用 `contains(CONTROL)`，Ctrl+Alt+Q / Ctrl+Shift+Q 也脱离）。
- Moved 悬停**跨格节流**；🔒 **Drag 不重置游标**，Down/Up/Scroll 重置（拖拽期间黏着鼠标应节流，点击后首次 Moved 必须上报）。

### 11.3 状态归属三轴

> **2027-01-02 更新（P23 阶段 2–3 补丁序列落地后）**：本节与 11.4 中「回退 / 水合 / scratch」的描述
> 是序列之前的状态，保留下文作为历史。现行规则：
>
> * **读取一律显式带端**（`tree_selection_of(sink, tree)`、`view_slot_of(sink, view)`、
>   `focused_view_of(sink)`…），**本端没有记录就是零值 / `None`**，不再回退到全局字段或端 0。
>   新端取值的唯一来源是播种（`seed_projection`：选中种子在本端数据面上解析、焦点 = 全局焦点、
>   滚动为 0、视图槽从端 0 复制）。「仍有若干路径读 active 而非 origin」一条已消失：共享游标
>   `sinks.active` 已删除，没有可读的 active。
> * **数据面与交互面分开**：数据面 = `TreeData { dataset, root_tree }`，按代际（`Rc`）共享、只读；
>   交互面 = `TreeProjection`（展开 / 搜索 / 可见集）+ 选中覆盖层 + 焦点覆盖层 + 四条滚动轴，按端存放。
>   分区只有数据面（展开 / 搜索 / 可见集不再进 swap），同蓝本的多个端各自展开、各自搜索。
> * **没有水合**：pass 级的分区换入 / 换出（`partitions.rs`）与渲染期的视图槽 ↔ 草稿区 swap
>   （hydrate / stash）都已删除；渲染器直接读本端的槽，`draw_tree_window` 拿「该端的数据面 + 该端的
>   投影」两份只读引用。11.4 的「两套 scratch 配对纪律」随之作废。
> * **写入只经动词代数，由编译器保证**：交互面的值域装在 `Protected<T>` 里，写许可只在
>   `engine/write.rs` 签发；别处拿 `&mut` 是编译错误。容器 `SinkStates.states` 也是私有字段
>   （`app/sink_states.rs`），取 `&mut ProjectionViewState` 要许可，渲染 / 异步回填 / 布局只能拿到
>   内容槽与矩形表 —— 整份替换在 write.rs 之外不可表达。
> * **焦点轨迹随端**（设计 D2）：`focus_history` 不再是全局字段，每个端有自己的轨迹；Tab 图层循环、
>   方向键恢复读本端的，新端复制 sink 0 的。全局账本只剩 `focus.current`（种子）。
> * **渲染路径不写交互态**：主循环渲染前的 `recalc_all_tree_scrolls` 已删除；「选中项在视口内」
>   是选中写入的派生步骤（`follow_selection`），布局步骤在视口高度变化时补做一次。
>
> 详见 `P23-series-report.md` 与各补丁头注。

| 层 | 内容 | 写入者 |
|---|---|---|
| **全局账本** | `focus.current`、图层显隐、标题、状态栏消息、overlay_stack | operator 路径（Broadcast） |
| **本端覆盖层** | 焦点、选中、滚动、rect、`focus_history`（D2）、展开 / 搜索 / 可见集 | 本端交互（Tab/悬停/点击/导航） |
| **本端内容槽** | View 内容、预览子进程、max_line_width | 异步回填 / IPC |

- 读取规则：**本端覆盖优先，无覆盖回退全局**（🔒 I2 只禁跨端合并，不禁本端→全局这层）。
- 绑定匹配与 `{window}` 读**动作发起终端的生效焦点** → `--on "LeftTree:focus=…"` 命中的是用户真正所在的窗口，不是他刚离开的那个。
- ⚠️ 但仍有若干路径读 active 而非 origin（滚动重算、悬停判定、dragscroll 读写、输入提交载荷）——daemon 调用方先拨 `active = sid` 故实践中安全，是**隐式前置条件**。
- ⚠️ **`VOID_SINK = 0` 与首个 attach 端 `sink_id = 0` 重合**（设计如此，首端继承 void 演示态）。判据须看 `sink_client_keys` **有无条目**，不能以端号 == 0 短路。

### 11.4 数据分区（per-client_key）

```bash
./batch.sh | stree update --key fm --sink "$STREE_CLIENT_KEY" MainTree
```

- **六字段 swap**：`dataset` / `root_tree` / `expanded_ids` / `search_query` / `visible_ids` / `visible_depths`。**选中不进 swap**（与分区正交）。
- 首次 `--sink` 以当前蓝本**播种**（数据集深拷贝 + 重建树 + 展开态克隆），⚠️ **搜索词不克隆**（新分区从无搜索开始——蓝本上生效的搜索是别人的交互态）。
- **每分区可独立搜索**（已落地能力）。
- **reload / 全局 IPC 不碰分区**。
- 无分区的端读全局那份（与旧行为**逐位一致**）。
- 🔒 **水合零侵入**：读取侧照旧读 `TreeState`，pass 起点换入本端分区、pass 尾换回。这对方法必须**无条件幂等**（渲染早退可能跳过 pass 尾 stash，由下次入口防御兜底）——「顺手简化」→ 分区卡在 scratch → 「attach 端数据永远不更新」这类难查症状。
- 🔒 **两套 scratch 的配对纪律刻意相反**：view stash **重读此刻 active**（水合期间禁改 active，靠 `render_all` 保证）；tree stash **key 自带于 scratch**（允许拨游标）。**把谁改成谁都会串端。**
- ⚠️ `--session` 共享 client_key = tmux 式恢复（`sink_client_keys` 重连不失忆）。

### 11.5 RUN（在投影端跑交互命令）

- 引擎下发 RUN 帧 → 客户端**挂起 TUI**（退 raw / 离 alt / 显光标）→ 本地 `sh -c` 执行 → 注入 `STREE_CLIENT_KEY`。
- 🔒 **恢复三步不可少**：①丢缓冲残帧（保 peer_closed 哨兵）②清对齐态并**发 SYNC 请求** ③回执 `ExecDone`。漏第②步 → 客户端等 Full 但 daemon 不知道要推 → **永久残屏**。
- ⚠️ **挂起时未关鼠标捕获** → 子进程运行期间终端仍把鼠标序列送进其 stdin。
- ⚠️ `.status()` 被吞：spawn 失败与非零退出无反馈，仍回执 ExecDone。
- 🔒 **`ExecDone` 必须在 IPC drain 之前处理**：先刷新 → broadcast 置 cached → IPC 置 cached=None → 在途结果被丢弃；反过来脚本内容会被源命令输出覆盖。
- ⚠️ 收尾尺寸来源不对称：本地 episode 用发起时快照 `ep.dims`，attach ExecDone 用**当前** session_size（段落期间 resize 则两者不同）。

### 11.6 退出语义三分叉

| 动作 | 效果 |
|---|---|
| 投影里按 `q`（`__EXIT__`） | **只断该终端**，会话与其它屏继续 |
| `__DAEMON_EXIT__` | **终结会话**（唯一键盘入口），走统一 shutdown |
| IPC `@exit` / SIGINT / SIGTERM | **整进程退出** |
| `Ctrl-Q` | 客户端本地脱离，不上行 daemon |

投影 q 的完整链路：`client_detach_requested` → `kick(sid)` → 该 pass **仍走完**（渲染/send_frame 对已移除 sid no-op / stash 分区）→ 主循环回收四张映射。

### 11.7 回收与已知泄漏

- 断连/detach 回收：`sinks` / `sink_layouts` / `engine.sinks.states` / `engine.sink_client_keys`。
- **拖拽归属**：首个 Down 落 `owner_sid`，Up 复位；拖拽中他端鼠标事件被主循环丢弃；断连时**仅 owner 匹配才清**拖拽几何（`owner_sid` 滞留会锁死他端鼠标通道）。
- ⚠️ **两张按端分桶的表不回收**：`last_emitted_select_key` 与 `overlay_return_focus` → 长跑泄漏。
- ⚠️ **`detached` 是单 Option 槽**：同 tick 两端按 q，后者覆盖前者 → 前者四张映射永久泄漏。
- ⚠️ kick/断连**不 join 写线程**（只有 cleanup join）。
- **布局缓存 per-sink**：命中条件 = `!relayout_tick && !needs_relayout && dims 相同 && 指纹相同`；空态 dims=(0,0) 首跑必 miss。`needs_full` → 置 `needs_relayout` 让渲染真出整屏（否则 diff 贴 FULL 标签 → **投影花屏**）。
- ⚠️ `relayout_tick` 折算只同步 rects/fingerprint **不同步 view_info** → 键驱动布局变更后持续喂旧视图尺寸直到下次 miss。
- 无会话时跑 **void sink**（独立布局）保持每 tick 渲染；daemon 每 tick 末固定 sleep 16ms（非事件驱动）。

**套件开发者检查清单**：
① 每个改变导航状态的 `stree update` 都用了 `--sink "$STREE_CLIENT_KEY"` 吗？
② 状态文件（如 cwd）是否用 client key 命名以防碰撞？
③ 交互式脚本是否避免调用 `stree update`？

---

检查清单 ③「交互式脚本是否避免调用 `stree update`？」已过期：P-episode I1 后交互期间 IPC 照常 apply，阻塞脚本同步调 `stree update` 不再死锁（见 §8.8）。建议改为「交互式脚本是否**同步**调 `stree update`（而非后台 `&`）？」

## 12. `--status-col`

作用于 Tree，消费第 4 列（Tags），按逗号切成**标签集**。

```bash
--status-col "live=white,bold,archived=gray"
```

### 12.1 真实切分（原文描述已改）

```
input.split('=')  全切  →  parts
parts[0].trim()   = 首个 pattern
每个中间段：段内 rfind(',')  →  前半 = styles，后半 = 下一个 pattern
```

🔒 **`rfind(',')` 而非 `find` 是格式能工作的关键**——styles 本身可含逗号：

```
a=bold,red,b=blue
→ parts = ["a", "bold,red,b", "blue"]
→ add_rule("a", "bold,red") + add_rule("b", "blue")
```

⚠️ **多 `=` 静默丢段**：`a=b=c` → 只 `a=b` 生效，**`c` 丢弃无 log**。
⚠️ 缺 `=` → **整个 input 无效**（有 log_warn），返回只含内置 `__marked__` 的 engine；空 input 则静默 return。

### 12.2 匹配语义

- **Exact 是 `==` 精确相等**（`live` 不匹配 `live2`）；**Regex 按单个 tag** `is_match(tag)`，不是对整个 tags 串 → **`^` 锚点是对 tag 的**。
- 任一标签命中即算命中；空标签（`a,,b`）被过滤。
- 🔒 **后命中规则覆盖先命中**：color **仅当新规则有色**才覆盖（不让无色彩规则抹掉颜色）；**bold 只累加不撤销**。
- - 内置 `__marked__=red,bold` 无条件先加，**用户可覆盖**（color 覆盖、bold 只能累加）；⚠️ 但全仓无代码产出 `__marked__` 标签，这条内置规则及其覆盖目前都是死规则。
- ⚠️ **`__selected__` 伪标签无内置规则**：选中行会追加它交给样式引擎，但只有你在 `--status-col` 里手工配 `__selected__=…` 才生效，否则选中态仅靠 `selected_bg` 体现。

### 12.3 颜色与属性

- 12 个命名色：`black red green yellow blue magenta cyan white` + `gray grey darkgray darkgrey`（→ DarkGrey）。⚠️ **无 darkred/darkgreen/darkblue**。
- **只支持 `bold`**，无斜体/下划线。属性名**大小写不敏感**（`BOLD`/`Red` 均生效）；未知属性**每个一条 log_warn**。
- TrueColor：`#RRGGBB` 与 `#RGB` 简写（3 位 ×17 展开）。⚠️ `trim_start_matches('#')` 去开头**所有** `#`（`##ffffff` 也合法）。
- ⚠️ **3 位简写按字节切片**：`#éa` 过长度检查后切到多字节字符中间 → **panic**（经 `--status-col` / `--ui-colors` 用户路径可达，快照定性 P0）。

### 12.4 正则触发是启发式

触发条件：`^` 开头 **或** 含 `*` `.` `+` `?` `[`。

⚠️ **盲区**：`$` `(` `\` `{` `|` **不触发** → `abc$`、`(a|b)`、`\d`、`a{3}` 全被当**精确字面量**匹配（`\d+` 含 `+`，会走正则，不在盲区之列）。
⚠️ `Regex::new` 失败 → **日志 log_warn** 后降级 Exact（未闭合 `[` 会在日志文件里留一条 warn，但状态栏无提示，行为上变成精确匹配而非报错）。
⚠️ `contains('.')` 已让几乎所有带点串走正则，误触风险高。

---

## 13. `--ui-colors`（快照口径 `--ui-theme` 与源码冲突，以源码为准：clap 定义无此 flag、无别名）

```bash
--ui-colors "border_focused=#a9b5d5,border_unfocused=#565d7e,view_focused=#a9b5d5,view_unfocused=#565d7e,statusbar_fg=#d4dcf2,input_prefix=#c93b3b,input_buffer=#a9b5d5,selected_bg=#242838,error_fg=#d4dcf2,error_bg=#c93b3b,empty_data_fg=#565d7e"
```

给框架上色：边框、状态栏、输入框、错误覆盖。**恰好 11 个键，各键独立覆盖、缺省保留默认**（允许只给部分键；无叠加层、无预设主题）。

| 键 | 作用 |
|---|---|
| `border_focused` / `border_unfocused` | 窗口边框 |
| `view_focused` / `view_unfocused` | 视图内容（也是 Tree 无样式命中时的 fallback 色） |
| `statusbar_fg` | 状态栏文本 |
| `input_prefix` / `input_buffer` | 被劫持的提示文本 / 输入缓冲 |
| `selected_bg` | 高亮行背景 |
| `error_fg` / `error_bg` | 状态栏错误提示前景 / 背景 |
| `empty_data_fg` | Tree 空数据时「No data available」的颜色 |

- **只认 `#RRGGBB` 与 `#RGB`**，⚠️ **不认命名色**（与 `--status-col` 认 12 命名色**不对称**）。
- - 每对用 `splitn(2,'=')` → 值里的 `=` 不破坏切分，但含 `=` 的值必然过不了色值校验（只认 `#RRGGBB`/`#RGB`），会 `log_warn` 后保留默认。
- ⚠️ 无效键或色值 → log_warn 保留默认；**缺 `=` 静默 continue 无日志**。
- 默认是冷蓝主题。
- ⚠️ **`empty_data_fg` 仅在失焦态使用**——聚焦时用的是 `view_focused`（与命名直觉相反）。

---

## 14. 与声明相关的渲染边界

- 🔒 **转义闸门**：CSI 只认终止符 `m` 应用样式，非 `m` 整吞无副作用；OSC/DCS/APC/PM 吞到 BEL 或 ST；其余两字节定长吞（`ESC(B` 多吃 1 字符）。**未终止也不进画布**。改转义处理须保「绝不进画布」底线。
- **水平滚动指示**：行首 `<`（需 h_offset>0 且宽>2）、行尾预留 1 列 `~`。
- ⚠️ **Tab 分支绕过跳过量累计** → `h_offset>0` 且行内含 Tab 时列错位、右侧可见字符被挤掉（快照已给修法）。
- ⚠️ **搜索高亮当前是空操作**：命中分支原样拼回原文，未插任何样式；`_highlight_start/_end` 是死常量。（原「多字节 query 可 panic」不成立：`idx` 来自 `to_ascii_lowercase` 后的实际匹配，该转换保持字节长度与字符边界，`match_end` 必落在字符边界。）
- ⚠️ **Input 光标列口径混用**：prefix 按显示宽 + cursor 按字符计数 → buffer 含中文/全角时**光标偏左**，每个宽字符偏 1 列。
- ⚠️ **`show_cursor` 只查 y 不查 x** → x 越界仍定位光标（本该隐藏）。
- 🔒 **宽字符状态机**：写实质字符时若左邻是宽字符则强制降级为空格；宽字符右半列**无条件同步样式**（防终端状态机脱节）。⚠️ **空格写入不降级左邻** → `clear_row` 修不掉宽字符终端残留。
- 🔒 **清屏序 ED2**：必须 **SGR Reset 再 Clear**（否则上帧尾的 selected_bg/error_bg 染整屏，而 diff 跳过「空格+默认色」格子，染色永不自愈）。
- **Kitty 图形**：⚠️ 当前发**全局删图** `a=d,d=A`（源码自注 BAD SMELL）——单实例单图够用，**多图共存或 Sixel 并行前必审**。图形绘制后无条件补 ST（4MB 截断时条件判断会漏终止符致 DCS 泄漏串屏）。
- ⚠️ operator 推文本覆盖 Kitty 图像时**不置 `needs_graphic_clear`** → 旧图残留在独立图形层（异步路径同场景会置位；两路径不对称，源码无「有意为之」的说明）。
- **视图缓存**：键 = FNV-1a(内容, 内容区宽高, v/h 滚动, tab 宽, 焦点, 浮层)；**只缓存 Text**（流式每帧都变，永不命中）；命中直接 blit cell 零解析；存相对坐标故窗格移动不失效。⚠️ 无淘汰、键不含主题版本（主题启动期定死故当前安全）。安全阀 `STREE_DISABLE_VIEW_CACHE=1`。

---

- 🆕 ⚠️ 行尾被截断的 CSI（无终止符）按 SGR 兜底解析：被截断的非 SGR 序列参数可能被误套为样式，仍不进画布。
- 🆕 ⚠️ 边框几何表复制两份：`WindowRenderer::new` 与 `render_view_cached` 各写一份 Box/Line/None 的 offset/overhead；当前一致，改一处漏一处缓存就会回读/blit 错位的区域。

## 15. 附录 A：其他 CLI flag

| Flag | 说明 |
|---|---|
| `--select <ID>` | 启动预选（走 operator_select All 写蓝本种子，立即选中无闪烁） |
| `--no-mouse` | 禁用所有鼠标事件（`mouse.enabled=false` 直接返回） |
| `--scroll-step <N>` | 滚轮每次 N 行（默认 **1**，类型 `u8`） |
| `--max-lines <N>` | View 捕获行数上限（默认 **1000**）；超出 **break** 并追加截断提示，⚠️ 无显式 kill——但 `break` 后 stdout 读端随 `parse_text_output` 返回而关闭，子进程下次写 stdout 即收 SIGPIPE（隐性终止）。另有硬限额 500 字符/行 + 4MB 总量 |
| `--border-chars "Name:┌┐└┘│─"` | 按窗口名作用域，可重复。**6 字符序**：左上/右上/左下/右下/竖/横，无分隔符 |
| `--daemon <key>` / `attach <key>` / `ls` / `kill <key>` / `update` | 见 §10、§11 |
| `--session <key>` | attach 时共享 client_key（tmux 式恢复） |

**`--border-chars` 的真实 fallback**（原文「恰好 6 字符」已改）：⚠️ **按位独立 fallback**——index 0–3（四角）缺失补**空格**，index 4–5（竖/横）缺失补 `│`/`─`。所以只给 3 字符 → **右下角变空格消失**，竖横用默认。完全不给 → 六角全套默认 `┌┐└┘│─`。
该字段**不入布局语法**（parser 生成的 Window 恒 None），由 UI 层注入。

---

## 16. 附录 B：环境变量

| 变量 | 方向 | 语义 |
|---|---|---|
| `STREE_SOCK` | 引擎 → 子进程 | IPC socket 路径 |
| `STREE_CLIENT_KEY` | 引擎 → 子进程 | 调用方投影身份（无身份端不注入） |
| `STREE_DAEMON_CHILD` | 父 → 子 | daemon 子进程标记；**也是日志落 stderr 的唯一判据** |
| `STREE_DAEMON_READY_TIMEOUT` | 用户 → 父进程 | 就绪超时，默认 15s（解析失败静默回退） |
| `STREE_DUMP_FRAMES` | 用户 → 引擎 | 帧落盘（只记 symbol 忽略 SGR、只记 sink0、空转帧跳过） |
| `STREE_DISABLE_VIEW_CACHE` | 用户 → 引擎 | `1`/`true` 关视图缓存（回归排障安全阀） |
| `XDG_RUNTIME_DIR` | 用户 → 引擎 | 运行目录优先位（取值经 trim） |
| `STATE_DIR` / `STREE_COMMON_LIB` / `VIEW_BIN` | 引擎 → RUN | **RUN 帧硬编码三变量白名单**（非全环境继承） |
| `FORCE_COLOR` / `CLICOLOR_FORCE` | 引擎 → 命令 | `execute_command_args` 设 `=1` |
| `STREE_GRAPHIC\n` | producer → 引擎 | stdout 首 14 字节标记，切图形路径（**须一次 write**） |

---

## 17. 附录 C：运行目录与文件

**目录**：`${XDG_RUNTIME_DIR:-/tmp/stree-$UID}`

- 🔒 **属主 fail-fast**：已存在目录 `uid != 当前用户` → `PermissionDenied`（防 socket 劫持/注册表注入）；随后**无条件 `0700`** 收紧（权限放宽过的也收）。顺序勿调（先判属主再 chmod）。
- ⚠️ `metadata` **跟随符号链接**：属主校验落在链接目标上，指向他人目录的链接会被 `PermissionDenied` 拦下，不构成提权；真正的暴露面是回退位 `/tmp/stree-$UID` 可被他人抢先创建（之后每次启动都在属主检查处 fail-fast）。`path_in_runtime` 每次调用都重做 metadata+chmod。

| 文件 | 用途 |
|---|---|
| `stree_{pid}.sock` | IPC（按 PID 生成防环境变量污染撞 socket） |
| `stree_attach_{pid}.sock` | 投影接入 |
| `stree_{pid}.log` | 前台日志正主 |
| `stree_daemon_{sanitized_key}.log` | daemon 子进程 stdout/stderr |
| 注册表 | `ls` / `kill` / `--key` 解析 |

- `sanitize_key` 白名单 `[a-zA-Z0-9_.-]`，其余转 `_`（`../evil` → `.._evil`，`/` 已替换故无穿越）。⚠️ **碰撞**：`a/b` 与 `a_b` 同映射 → 共用一个 daemon 日志文件。
- 🔒 **前台 raw mode 下 stderr 一个字节都不许写**：靠双闸——LOG 有值且 lock 成功 → 写文件 return；否则 fall through 到 stderr 分支，而该分支**仅当 `STREE_DAEMON_CHILD` 存在**才写。前台两道都不过 → 静默丢弃。改任一判据都会破坏纪律。
- ⚠️ **`init` 在子命令分流前无条件建日志文件** → 每次 `update/ls/attach/kill` 都留一个空文件且无清理，脚本高频调用让运行目录**无界增长**。
- **信号**：SIGUSR1 重载 / SIGINT+SIGTERM 退出，独立线程 `forever()`；🔒 **SIGTERM 必接**，否则绕过清理留僵尸注册表与 socket 残骸。⚠️ 非 unix 平台不注册任何信号。
- ⚠️ 正常退出与 panic 的 socket 清理口径不一致（panic 用 OnceLock，正常退出读 `$STREE_SOCK`）；panic hook **不清 attach sock**。

---

- 🆕 注册表位置可用 `$STREE_REGISTRY` 覆盖（registry.rs:30-32）；未设时落 `<runtime>/stree_registry.jsonl`。
- 🆕 daemon 正常退出走 `daemon_shutdown` 用显式持有路径清 socket（main.rs:1140）；**只有前台正常退出**仍读 `$STREE_SOCK`（main.rs:623）——前台若 env 被外部改动，socket 文件残留。

---

## 18. 附录 D：原待核清单的核对结论（2027-01-01 全部对源码）

| # | 项 | 结论 | 证据 |
|---|---|---|---|
| 1 | `--ui-theme` vs `--ui-colors` | 真名 **`--ui-colors`**；clap 定义 `long = "ui-colors"`、无别名，`--ui-theme` 不存在 | main.rs:82 |
| 2 | `--max-lines` 默认值 / 超限是否杀进程 | 默认 **1000**；超限 `break` + 追加截断提示，**无杀进程代码**（子进程通常因 stdout 读端关闭收 SIGPIPE 自行退出，是管道副作用） | main.rs:90；exec/mod.rs:305 |
| 3 | `--scroll-step` 默认值 | **1**（`u8`） | main.rs:88 |
| 4 | relations 重读失败兜底 | 两处**一致**：都 `unwrap_or_default()` → 空 relations → 树塌平，无日志；「保留旧 relations」只是**未配置** `--relations` 时的 `else` 分支 | transactions.rs:138；app/mod.rs:452 |
| 5 | Horizontal Line 是否多扣 1 行 | **不多扣，三处一致**。水平容器里 Line 的内联 `border_extra` 只在主轴扣 0，交叉轴沿用容器整高；渲染器对高扣 1 正是顶行那条线。快照「多扣 1 行」是混淆主轴与交叉轴的误读 | layout/mod.rs:252；ui/renderer.rs:32 |
| 6 | `draw_pixels` 溢出轴 | 两条乘积都在（x 轴 `px*sw`、y 轴 `py*sh`），但 u16 输入下 x 轴必不溢出，y 轴需 `ch>32768 ∧ sh>32767`，实际终端不可达 | ui/renderer.rs:144–145 |
| 7 | esc / `__CLOSE_TOP_OVERLAY__` 分派归属 | 两个动词、两个分派点。默认 `esc` → `__CLOSE_TOP_OVERLAY__` → `close_top_overlay()`；三级降级属于 `__ESC__`，默认键位表**无键绑定**。26 个内部指令的键盘分派点全部在 `handle_key_event` 的单个 `match` 内（L59–126）；信号路径的 `apply_internal_command` 只对四个动词有效（激活输入框 / 图层三指令），其余 22 个为 `_ => {}` | config/mod.rs:36；event_handler.rs:59–126；helpers.rs:241 |
| 8 | Auto 高度不进指纹的修法 | 事实已证：指纹只混 `auto_overrides` **结果桶**，不混输入（View 只混 `is_loading`、Tree 恒 0x20）；`@update` 与展开都**不置** `needs_relayout`，daemon 缓存命中即跳过 precalculate；前台每帧无条件重算不受影响。**修法**（补指纹 vs 置旗标）属设计裁定，源码不给结论 → 保留 ❓ | engine/layout.rs:276；main.rs:1027 |
| 9 | 标题存储归属 | 当前实现 = **全局单槽** `TreeState.title_override`（不进分区六字段 swap、不进 per-sink 覆盖层）；`@title`、全局帧、分区帧三条路径写同一个槽。设计归属源码注释自述「尚待裁定」→ 🔒 裁定前不引入 `TitleIntent` 保留 | transactions.rs:31 / :197 / :261；partitions.rs:41 |
| 10 | `overlay_return_focus` 按 active 分桶 vs 图层全局操作 | **证实**：insert/remove 都以 `sinks.active` 为键，而开层/恢复的 `set_focus` 是 `BroadcastScope::All`；A 开 B 关会令牌错位（B 落历史兜底，A 的令牌滞留）。无「有意为之」注释 → 按边界处理 ⚠️ | engine/layers.rs:44 / :47 / :60 |
| 11 | `overlay_stack` 全局无端归属 | **证实**：无 sink 维度；任意端的按键都交给同一栈顶输入框，提交时 `sink` 却记为按键来源端。更像未完成而非有意 → ⚠️ | app/mod.rs:325；overlay.rs:119；signals.rs:216 |
| 12 | `instant` 忽略修饰键 / 无 target 不压栈 / 同名重复压栈 | **三条均证实**：instant 只看 `KeyCode::Char`（Ctrl+x 提交 `"x"`）；无 `[Target]` 时 `activate()` 已执行但不 push，`is_active` 字段全树无读取方；重复 `activate` 直接 push 无去重 → ⚠️ | overlay.rs:67 / :77 / :124 |
| 13 | phase3 remainder 二次分配分支 | 触发条件 `remainder > 非绝对节点数`：①容器含 Percent2D（其 phase2 份额从未发出）；②容器没有任何非绝对子节点（leftover = `flex_len` 整体塞末位） | layout/mod.rs:533–539 |
| 14 | 水平滚动右移无内容上界的渲染侧兜底 | `scroll_right` 用 `saturating_add(5)` 无上界；渲染侧按 `skipped_w < h_offset` 跳过，超出行长时整行只剩行首 `<`，**不 panic**但指示符误导；仅内容变更时归零自愈 | helpers.rs:100 / :111；ui/renderer.rs:272 |
| 15 | operator graphic→text 不擦图 | `apply_view_frame` 直接覆盖内容、**不置** `needs_graphic_clear`；异步路径同场景显式置位并有注释。无有意为之的说明 → 两路径不对称缺口 ⚠️ | transactions.rs:372；lifecycle.rs:196 |
| 16 | 环告警糊屏时机 | 「仅日志初始化失败才糊」**正确**：前台进 raw mode 后 `dup2` stderr 到日志文件；daemon 由父进程重定向。只有日志路径创建失败时 stderr 留在终端才糊 | tree/mod.rs:118；main.rs:318 / :669 |
| 17 | 边缘拖分支是否标脏 | 首次重组帧经 `force_recalculate_percentages` 末尾置 `needs_relayout` 但**不** `mark_all_dirty`；后续帧只注入 overrides 靠指纹失效。浮窗分支相反（每帧 `mark_all_dirty` 不置旗标）。两分支口径不对称，当前都能正确渲染 | drag_surgery.rs:1008 / :1129 |
| 18 | panic hook 线程 panic 触发面 | hook 是**进程全局**的，任意线程 panic 都触发（含被 `catch_unwind` 包裹的视图加载线程）：无条件夺回终端、删 socket、注销注册表，而主循环继续运行 → ⚠️ 半死状态 | main.rs:188–203；data_loader.rs:167 |
| 19 | runtime symlink 是否需 lstat | `metadata` **跟随**符号链接，属主校验落在目标目录上，不构成提权。真正的暴露面是回退位 `/tmp/stree-$UID` 可被他人抢先创建（squatting）形成 DoS；`XDG_RUNTIME_DIR` 下无此问题 | runtime.rs:20 / :23 / :35 |
| 20 | `confirm` / `right_click` 信号名 | **都存在**：`confirm` 在回车与双击两处发射；`right_click` 在右键按下与右键拖动两处发射 | event_handler.rs:103 / :856 / :873 / :893 |
