# 套件开发指南：Daemon 与多端模式 (V5.1)

> **套件 (Suite)** 是构建在 `stree` 之上的应用：一组声明式启动选项（树、视图、状态栏、绑定）以及这些绑定调用的脚本。本文档面向套件开发者。`ARCHITECTURE.md` 解释*引擎如何工作*，`CLI.md` 定义*严格契约*，`MECHANISMS.md` 教授*声明语言*——但它们都没有告诉你如何编写在**多个终端连接时行为正确**的脚本。这正是本文档的使命。
>
> **版本说明**：基于 V5.1 编写（三层 attach 身份，§2；原子更新帧，§3）。在旧版二进制文件上，§2、§3 和 §5 将不匹配——请先升级。

套件开发中最大的陷阱是**全局与 per-sink 的谬误**：假设“我看到的即是所有人看到的”。在单用户模式下，这个假设是无害的。但在 daemon 模式下，它会静默地腐蚀其他用户的状态。下面的每一节都是为了避免它。

---

## 1. 核心心智模型

在单用户模式下只有一个真相。在 daemon 模式下，有**一个全局真相**（引擎的数据面）和**许多本地真相**（每个附加终端一份——每个终端是一个*投影*，内部称为 *sink*）。

| 关注点 | 单用户模式 | Daemon 模式 (多 sink) |
| :--- | :--- | :--- |
| 焦点 | 全局账本 | Per-sink 覆盖层 ‖ 全局账本 (三层合成) |
| 选中、滚动、视图内容 | 全局 | Per-sink |
| 树数据 | 全局 | 全局 **加上 per-sink 数据分区** (§3) |
| 树标题 | 全局 | 全局 (末写者胜 —— 不存在 per-sink 标题) |
| 脚本身份 | 无 | `$STREE_CLIENT_KEY` (§2) |
| 非静默绑定运行位置 | 在引擎的终端上 | 在 **attach 客户端的本地终端** 上 (§4) |

**黄金法则**：永远不要假设你的变更就是每个人的变更。你的脚本执行的每一个状态修改都必须先回答一个问题——*这是谁的状态*？全局的、触发终端的，还是 keyed 外部状态？

## 2. 身份：`$STREE_CLIENT_KEY`

每个 attach 客户端通过向 daemon 注册一个身份字符串——**client key**——来打开其连接（HELLO 帧优先于其他任何内容）。引擎将其暴露给它启动的每个脚本：

```bash
echo "$STREE_CLIENT_KEY"
# 例如：c-0193f4a2b7c81d0e-1a2b   (默认格式：c-<16-hex>-<pid-hex>)
```

它是一个*命名空间键*，不是凭证——它决定你的写入落在哪个数据分区，以及哪些状态文件属于谁。自 V5.1 起，key 通过**三层优先级**解析：

| 优先级 | 来源 | 行为 |
| :--- | :--- | :--- |
| 1 | `stree attach <key> --session <name>` | 显式会话：所有具有相同名称的 attach 共享一个分区 (tmux 式恢复/共享) |
| 2 | attach 时的 `STREE_CLIENT_KEY` 环境变量 | Wrapper 脚本控制；你的脚本将看到相同的值 |
| 3 | *(默认)* | **每次 attach 生成一个全新的随机 key —— 完全独立的终端** |

你必须内化的两个后果：

- **默认 key 不会在重连后幸存。** 每次 attach 都会生成一个新的随机 key；不再有隐藏缓存文件（V5.0 的隐式持久化已消失——这正是修复多终端状态污染的原因）。如果你的套件想要“今天断开，明天恢复 CWD”，*用户*必须使用 `--session work` attach 或在他们的 wrapper 中导出变量。你的脚本不选择这个——它们只是尊重给定的任何身份。
- **身份是端到端的。** 引擎将相同的 `$STREE_CLIENT_KEY` 注入静默脚本（daemon 侧）和 RUN-frame 脚本（客户端侧，§4）。一个变量，一个含义：*谁触发了这个*。

不要验证 key 的含义的任何内容；将其视为不透明字符串（实际上 `a-zA-Z0-9_-`，≤ 64 字节）。永远不要解析其结构。

## 3. 编写正确的 IPC：全局 vs. `--sink`

数据平面命令是 `stree update <target> [--key <key>] [--sink <client_key>]`，数据在 stdin 上。

### ❌ 全局写入 —— 适合共享数据，不适合个人状态

```bash
./generate-data.sh | stree update MainTree
```

这会替换**全局**树。每个附加的终端都会立即看到变化。对于真正共享的内容（全局日志、共享数据集）是正确的；但对于导航状态如 CWD 或个人过滤器则是错误的——它会踩踏其他每个终端。

### ✅ 定向写入 —— daemon 安全的个人状态默认值

```bash
./scan.sh | stree update --key fm --sink "$STREE_CLIENT_KEY" MainTree
```

这会落入触发身份的**数据分区**中。其他终端不受影响。

分区契约（值得了解，因为它解释了引擎的行为）：

- **首次 keyed 写入从全局状态播种分区**（数据集 + 展开集克隆）；之后每次 keyed 写入都会 wholesale 替换分区的数据平面。
- 没有分区的 sink 看到全局树——与分区前行为逐位一致。
- 分区写入**从不触碰全局平面**，也**从不触发重载**。引擎拥有全局数据平面并重载；分区是*套件维护的私有缓存* (§7)。
- 在每次 keyed 写入时，共享该 key 的每个活动 sink 都会根据新分区数据重新验证其选中：仍然存在的 id 将光标保留在其上；消失的 id 使光标**保持其行**（钳制到新数据）而不是跳到顶部。同一帧上的显式 `--after-select` 在此重新验证*之后*应用，并覆盖每个此类 sink 的结果 (§3, 原子更新)。

### 🔀 混合 —— 一个脚本，两种模式

```bash
# ${VAR:-default} 用一行完成了 if/fi 五行做的事
./generate-data.sh | stree update $KEY_ARGS MainTree
# 其中，在脚本早期：
KEY_ARGS=""
[ -n "$STREE_CLIENT_KEY" ] && KEY_ARGS="--sink $STREE_CLIENT_KEY"
```

### ✅ 原子更新：数据 + 选中 + 标题 (推荐)

当更改目录或重新生成数据时，你通常希望更新树*并*将光标移动到特定项目。使用两个单独的 `stree update` 命令执行此操作会导致中间帧闪烁（光标跳转到安全回退位置，然后到目标）——并且在 daemon 模式下，帧之间的间隙是另一个终端交错写入获胜的窗口。

使用原子标志在单个 IPC 帧中应用数据、选中和标题：

```bash
# 示例：cd up，推送新数据，并选择我们刚刚离开的目录
SELECT_TARGET="$(basename "$PWD")_${PANE}"   # id 格式是你的 scan 作为 TSV 第 1 列发出的任何内容
NEW_CWD="$(dirname "$PWD")"

# $KEY_ARGS 在 daemon 模式下是 "--sink $STREE_CLIENT_KEY"，在单用户模式下为空
./scan.sh "$NEW_CWD" | stree update $KEY_ARGS MainTree \
    --after-select "$SELECT_TARGET" \
    --after-title "$(basename "$NEW_CWD")"
```

空/未设置的 `$STREE_CLIENT_KEY`（前端模式，旧客户端）降级到全局平面——同一个脚本在两种模式下都是正确的。按位置构建参数列表，并**完全省略标志而不是传递空值**：空的 `--after-select ""` 是选择不请求任何内容，而不是无操作。

**帧如何应用**（你的脚本可以依赖的契约）：

- **一帧，一次渲染。** 数据落地，然后选中，然后标题，然后单次重绘。没有光标坐在回退位置的中间帧——这就是重点。
- **`--after-select` 是脚本意图，并且它获胜。** 它在数据落地后以及上述 per-sink 选中重新验证*之后*应用，并覆盖任何受影响终端拥有的任何光标位置——包括触发终端自己的本地光标移动。这使得 cd-up 能够将光标落在刚刚离开的目录上，即使用户事先在其中移动了光标。
- **范围跟随帧。** Keyed 帧在共享该 key 的每个活动终端上移动光标；全局帧在每个渲染树的终端上移动光标。要仅移动你自己终端的光标而不发送数据，请使用独立命令：`stree update "@select MainTree <id>" $KEY_ARGS`（以及 `@title MainTree <text>` 用于仅标题更改）。
- **无效 id 从不静默。** 帧仍然应用——数据和标题不受影响——并且光标在每个受影响的终端上保持其行（钳制到新数据），并在引擎侧记录调试行。它从不跳到第 0 行。
- **事务性。** 如果数据载荷解析失败，选中和标题根本不会应用。没有半应用帧。
- **标题平面是全局的。** `--after-title`（如 `@title`）为每个终端设置树的标题；末写者胜。Per-sink 标题尚不存在——不要基于它们构建套件。

**何时*不*传递 `--after-select`：** 仅当脚本真正知道光标属于哪里时（cd-up、书签跳转、搜索打开）才传递它。普通刷新必须省略它——没有它，引擎会在数据更改期间保留每个终端的选中。 stamped 到每次刷新上，它将光标固定在脚本对世界的想法上，并与用户的箭头键作斗争。

### Socket 解析 —— 实际存在的标志

| 上下文 | 如何到达 daemon |
| :--- | :--- |
| **由引擎启动**的脚本 (静默/RUN) | 不需要任何内容：它从 daemon 进程继承 `$STREE_SOCK`，所以裸 `stree update MainTree` 已经落在正确的 daemon 上 |
| **从外部 shell 运行**的脚本 | `stree update --key <daemon-name> ...`（通过实例注册表解析） |
| 独立/单用户脚本 | `$STREE_SOCK` 从引擎进程继承 |

没有 `--sock` 标志。如果脚本硬编码 socket 路径，它将在 daemon 重启时中断（路径嵌入 pid）；始终通过 `--key` 或 `$STREE_SOCK` 进行。

## 4. 交互式 vs. 静默脚本

| | 非静默绑定 | 静默绑定 (`@` 前缀) |
| :--- | :--- | :--- |
| 执行 | 前台；用户观看 | **后台线程**在 **daemon 主机**上 |
| 执行期间的引擎 | 单用户：阻塞等待子进程。Daemon：保持运行 | 完全响应 |
| stdin/stdout/stderr | 用户的终端 | 重定向到 `/dev/null` |
| 在 daemon 模式下运行位置 | **attach 客户端的本地终端** —— 作为 RUN 帧发送给客户端 (P10/E)；它在用户的机器上运行，而不是 daemon 主机 | 在 daemon 主机上 |
| 退出后 | `ExecDone` 接收 → 引擎刷新触发 sink 的有效焦点树 | 成功 → 刷新范围限定为触发 sink；失败 → 通过 IPC 报告错误，永不崩溃 TUI |

三条硬性规则：

1. 交互式脚本现在可以安全地同步调用 stree update。
由于引擎采用了 spawn + 每 tick try_wait 的非阻塞探测模型（P-episode I1），主线程不再等待子进程退出。这意味着你在编辑器或交互脚本中同步推送状态栏消息或刷新数据是完全安全且推荐的。
优势：同步调用能保证数据在脚本退出前落地，确保你的状态栏消息能准确出现在收尾帧中，而不是被后续的自动刷新冲掉。
Daemon 模式：在 daemon 模式下，RUN-frame 脚本运行在客户端本地，它可以通过 --key 访问 daemon。虽然退出后的自动刷新会同步树，但同步 IPC 能让你实现更精细的原子更新（如 §3 所述的 --after-select）。
2. **静默模式故意切断 fd 继承链。** 如果后台子进程保持引擎的管道写端打开，引擎将永远等待 EOF——经典的 fd 继承死锁。这就是为什么 `@` 将所有三个 std 流重定向到 `/dev/null` 并通过 `.status()` 回收。镜像义务是你的：如果你的静默脚本生成自己的长期守护进程，也要分离其 std 流（`nohup ... >/dev/null 2>&1 &` 或 `setsid`）。
3. **静默失败按设计是静默的。** 非零退出不会在 UI 中显示。推送你自己的错误：`echo "[ERR] scan failed" | stree update Status`（Status 通道在 3 秒后过期）。

## 5. 外部状态文件 (CWD, 历史, 标记)

在 daemon 模式下，终端位于不同的目录中。一个 `cwd` 文件是一个 bug。按身份 key 你的状态文件：

```bash
STATE_DIR="${XDG_STATE_HOME:-$HOME/.local/state}/mysuite"
mkdir -p "$STATE_DIR"

# 保存 —— 每个身份一个文件，"global" 作为回退桶
echo "$PWD" > "$STATE_DIR/cwd_${STREE_CLIENT_KEY:-global}"

# 恢复
cd "$(cat "$STATE_DIR/cwd_${STREE_CLIENT_KEY:-global}")" 2>/dev/null || true
```

两个 V5.1 特定的警告：

- **随机 key 搅动状态文件。** 在默认（第 3 层）下，每次 attach 都会生成一个新 key，因此 per-key 文件会积累且很少被重新访问——这对于短暂状态（滚动偏移）是*正确*的，但对于持久状态（书签）是浪费的。持久 per-user 状态属于**稳定 key**（`--session work` / wrapper 导出变量）；将随机 key 文件视为一次性。
- **按你自己的时间表垃圾收集。** 引擎不会扫描你的套件的文件。每晚 `find "$STATE_DIR" -name 'cwd_c-*' -mtime +30 -delete` 匹配 key 格式并限制杂乱。

标记值得单独注意：自 V4.0 以来，引擎根本没有标记状态。标记池存在于你的文件中；通过在你生成的 TSV 中发出 `__marked__` 标签来渲染标记。在 daemon 模式下，决定池是全局的（共享标记 —— 一个文件）还是 per-identity（keyed 文件，与上面相同的模式）。

## 6. 信号：什么到达，什么去重

引擎向你的绑定广播九个信号：`select`, `click`, `confirm`, `right_click`, `focus`, `blur`, `init`, `reload`, `quit_request`。

- **`select` 是载荷级去重，带有 200 ms 节流和尾沿保证。** 在快速导航期间，中间选中*不*单独交付，但最终选中保证在 ~200 ms 内到达。设计消费者以容忍突发并将最后一个事件视为权威。去重键按 **per sink** 分桶，因此两个附加终端选择不同的行永远不会吞掉彼此的事件。
- **`quit_request` 意味着“用户在最干净的基础状态下按下了 Esc。”** 引擎首先级联（关闭输入框 → 关闭浮动层 → 清除搜索），并且*从不*自行退出。你的 `--on "quit_request=..."` 钩子决定：确认对话框、保存草稿或 `@exit`。在 daemon 模式下，记住语义向下移动一级：`q` 断开投影并使会话继续运行；`quit_request` 关乎*你的*套件的退出逻辑。
- **`init`** —— 引擎初始化后触发一次。**不带选中载荷**（`selected_entity` 为 `None`），纯粹通知脚本引擎已就绪。非常适合恢复 CWD 或加载初始状态。需要选中信息的脚本应绑定到 `select`。
- **`reload`** —— IPC `stree update` 成功刷新 Tree 数据或分区后触发。携带完整的选中载荷，以便脚本可以刷新依赖的预览或状态。
- **`blur`** —— 组件失去焦点。*(注：当前实现中，blur 无法执行外部脚本，仅支持内部指令)*。

## 7. 重载 (`SIGUSR1`) 和分区新鲜度

`SIGUSR1` 重新执行每棵树的 `SourceCmd` 并重新读取 relations 文件 —— **仅在全局数据平面上**。分区是套件维护的缓存；引擎从不刷新它们，所以在重载后，每个附加 sink 继续水合其（现在过时的）分区。

如果你的套件需要 per-sink 数据在重载后幸存，请在重载完成后重新推送：

```bash
# 例如，一个 watcher 脚本，在触发重载后：
kill -USR1 "$(cat /run/mysuite/daemon.pid)"
for key in "$@"; do
  ./generate-data.sh "$key" | stree update --key fm --sink "$key" MainTree
done
```

更便宜的替代方案：仅将 per-sink 分区用于*派生*视图，并让 identity-scoped *状态* 存在于你自己的 keyed 文件中 (§5)，重载无法触及。

## 7.5 流式推送：动画、日志、实时指标 (Phase 1-2)

`stree update` 默认是一次性的：stdin 读到 EOF 算一帧，引擎回复 `OK` 并断开连接。流式场景（动画、日志尾随、实时指标）需要保持连接持续推帧。

### 文本流

```bash
# 行分隔：一行 = 一帧（单行状态、日志尾随）
tail -f /var/log/syslog | stree update LogView --follow

# NUL 分隔：一个 \0 分隔块 = 一帧（多行文本块、ASCII 动画）
while :; do render_wave; printf '\0'; sleep 0.033; done | stree update Wave --follow --nul
```

### 像素流（动画、图形）

```bash
# Producer 发射原始 RGBA 字节（每帧 W*H*4），引擎重采样到窗格
./triangle 40 40 | stree update Tri --follow --pixels 40x40
```

**`--pixels WxH` 设计意图**：producer 发射原始像素字节，引擎按本地窗格尺寸重采样为半块 cell（`▀`，fg=上半像素，bg=下半像素）。Producer 不需要知道终端尺寸、光标或 escape 序列 —— **光栅化归合成器**。当窗格调整大小时，图像自动缩放；producer 完全无感。

### 流式契约

- 所有流式帧自动携带 meta 中的 `stream=1`。引擎在每次推送时**不清零滚动**（否则 30fps 会将视图钉在顶部）。
- 同一目标的多个帧在 16ms tick 内到达时**合并 latest-wins**（仅应用最后一帧），防止 producer 快于渲染循环时延迟堆积。
- 连接保持打开直到 producer EOF 或 socket 错误。

### 像素流约束

- 单帧限制：`W*H*4 ≤ MAX_DATA_SIZE/2`（约 256KB 原始 → 约 256×256 像素）。
- Base64 编码开销为 33%（6.4KB → 8.5KB），对于 40×40 RGBA 可忽略不计。
- Pixels 视图**必须使用固定/百分比布局**，不能使用 `auto`（内容行数报告 1，auto 会塌缩为一行）。
- Alpha 通道被忽略（仅 RGB，无透明度合成）。

### `--nul` vs `--pixels`

这是两种互斥的帧定界策略。如果两者都传递，`--pixels` 优先（基于长度的读取），`--nul` 被忽略。

### 最佳实践

1. **防止循环**：推送到同一视图的 `load` 绑定可能会循环。在你的脚本中守卫它（例如，检查 producer 是否已经在运行）。*(注：应为 `reload` 或 `select`)*
2. **EOF 语义**：当 producer EOF 时，连接干净关闭。如果你希望动画停止，只需退出 producer 进程。
3. **帧率**：引擎在 16ms tick 内合并帧，因此你可以以 60fps 推送而无需担心压倒渲染循环。引擎将以渲染速率采样。
4. **Pixel producer**：保持简单 —— 只需写入 RGBA 字节并 `fflush`。没有 escape 序列，没有光标控制，没有终端知识。引擎处理其他所有内容。

## 8. 测试 daemon-ready 套件

一个套件在以下五分钟过程在一台机器上通过之前，不是 daemon-ready 的：

```bash
# 终端 A — daemon + 第一个投影
stree --daemon fm --layout ... --tree "MainTree:cat t.tsv" --on ...
stree attach fm --session work

# 终端 B
stree attach fm --session work   # 相同身份：实时共享 "work" 分区
stree attach fm                  # 新鲜随机身份：完全独立
```

验证每一行：

1. 在 B(random) 中移动选中：A 必须不移动。在 `work` 终端中移动选中：另一个 `work` 终端跟随（实时共享状态 —— 每字段末写者胜）。
2. 从 B 触发静默脚本：其 `--sink` 反馈仅出现在 B 上。
3. 断开 A (`q`)，使用 `--session work` 重新附加：CWD/选中恢复。不使用 `--session` 重新附加：干净石板 —— 这是契约，不是 bug。
4. 从 attach 终端运行交互式绑定：它出现在该终端上（客户端本地），并且树在退出后刷新。
5. 在本地移动光标后触发 cd-up 样式原子帧（数据 + `--after-select`）：光标必须在**一帧**中落在脚本目标上 —— 无回退闪烁 —— 并且（对于 keyed 帧）仅在触发终端的分区中。
6. `stree ls`, `stree kill fm`：干净关闭，无遗留 sockets。

## 9. 常见陷阱

**陷阱 1 —— 假设全局焦点。** *"我在文件 A 上按了 Enter，所以每个人都看到 A 的预览。"* 不：你的终端更新；其他人保留他们的。预览子进程也是 per-sink 的。

**陷阱 2 —— 硬编码 socket 路径。** `stree update --sock /tmp/stree.sock` 双重错误：标志不存在，并且 daemon sockets 是 per-pid 的。使用 `--key <name>`（注册表）或继承的 `$STREE_SOCK`。

**陷阱 3 —— 对抗退出模型。** 构建忽略 `quit_request` 的自定义退出逻辑，或假设 `q` 杀死 daemon。`q` 断开一个投影；daemon 和其他屏幕继续；`stree kill <key>` 是唯一的全局关闭。

**陷阱 4 —— 在没有 `--session` 的情况下依赖重连持久化。** V5.1 之前，同一个终端在重新连接后神奇地恢复了其 CWD（隐式 key 缓存）。该缓存按设计已消失。如果用户报告“我的 CWD 在重新连接后重置”，答案是 `--session`，而不是 bug 报告。

**陷阱 5 —— `SIGUSR1` 后的过时分区。** 重载刷新全局数据；per-sink 分区继续提供旧数据，直到你的套件重新推送它们 (§7)。症状：“数据再生后其他终端显示旧行”——它们显示的是它们的分区。

**陷阱 6 —— 将一次逻辑更改作为几个帧发送。** `stree update MainTree < data` 后跟 `stree update "@select MainTree <id>"` 是两个渲染，中间有一个回退位置帧 —— 经典闪烁 —— 并且在 daemon 模式下，间隙是另一个终端交错写入获胜的窗口。改变光标含义的数据必须与 `--after-select` 在同一帧中传输 (§3)。

**陷阱 7 —— 在每次刷新上 stamping `--after-select`。** 标志是*意图*（“光标属于这里”），不是装饰。不知道预期光标的刷新必须省略它，引擎将保留每个终端的选中。 stamped 在每个 tick 上，它在每次本地箭头键移动后将光标拉回。

## 10. Daemon-ready 清单

1. [ ] 每个个人状态 `stree update` 都通过 `--sink "$STREE_CLIENT_KEY"`；只有真正共享的数据全局写入。
2. [ ] 外部状态文件是 keyed 的（`${STREE_CLIENT_KEY:-global}`），具有随机 key 搅动的保留/GC 故事。
3. [ ] 非静默脚本从不调用 `stree update`（单用户模式下的死锁；daemon 模式下的冗余）。*(注：P-episode I1 后同步调用已安全，但仍建议避免以保持简洁)*
4. [ ] 静默脚本生成的长期子进程已分离其 std 流（无 fd 继承死锁）。
5. [ ] 套件在 `$STREE_CLIENT_KEY` 为空时正确降级（全局回退路径）。
6. [ ] Select 事件消费者容忍突发、去重窗口和 200 ms 尾沿。
7. [ ] Per-sink 数据在 `SIGUSR1` 后重新推送，或者没有任何内容依赖跨重载的分区新鲜度。
8. [ ] 属于一起的数据 + 选中 + 标题更改在一个原子帧中传输（`--after-select` / `--after-title`）；没有 `update` → `@select`/`@title` 链。
9. [ ] `--after-select` 仅出现在脚本知道预期光标的帧上；普通刷新省略它。
10. [ ] 使用 §8 过程测试：两个 `--session` 终端，一个随机终端，断开/重新附加，交互式绑定，原子 cd-up 帧，干净杀死。

---

**此文件在文档集中的位置：** `README.md` —— 从这里开始；`CLI.md` —— 严格契约（§8 涵盖 CLI 标志和 env vars）；`MECHANISMS.md` —— 如何*声明*事物；`ARCHITECTURE.md` —— 为什么引擎这样构建；`SUITE_DEV.md`（此文件）—— 如何在其上*表现正确*。
