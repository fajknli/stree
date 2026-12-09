# PLAN.md — stree 无头化与投影：实施计划（v3）

> 目标形态：一个二进制、三个动词——前台（现状，冻结）→ `--daemon X`（无头权威）→ `attach X`（投影）；之后的中继与聚合全部搭 attach 协议的便车。
>
> 动机一句话：AI agent 时代的任务没有 TTY、活得比调用者久、从任意进程发起。普通 stree 的三个前台假设（有 TTY / `$STREE_SOCK` 私有寻址 / 谁看谁启动）在这个拓扑下全面碰壁。daemon 的不可替代增量收敛为两样：**公共寻址 + 免重推**。

---

## 0. 先回答这一轮的三个问题

**Q1：是 3 个部分吗？**

运行时上是 3 个**角色**，不是 3 个程序，更不是 3 份代码：

| 角色 | 是什么 | 代码来源 |
| :--- | :--- | :--- |
| 前台 stree | 今天的样子，行为冻结 | 现有代码，不动 |
| daemon stree | 同一台引擎，拔掉终端，插上 socket | 约 90% 复用；新增的只是"网络出口 + 投影管理" |
| attach stree | 把 daemon 的画面搬进本地终端的小客户端 | 全新，但很小，不依赖引擎 |

**Q2：要重构、给 daemon 开新分支，而不是删相关代码？**

重构：对。删代码：不对。但"分支"不要开在 daemon 上——daemon 不是前台的 if 分支，**前台和 daemon 是同一个内核的两个前端**。真正要开的口子只有一个："渲染结果写到哪"。渲染代码一条不删：Phase 1 绕过它，Phase 2 复用它。

**Q3：所以要拆成 2 部分？**

对，代码里只切**一刀**：

- **CORE（内核）**：树、数据源、布局、@ 脚本、IPC、信号池。它不知道终端存在。
- **输出侧（front）**：前台 = TtySink（今天直写终端的那段）；daemon = FrameSink（编码成帧）+ 投影管理。attach 客户端是 front 之外的第三小块，不 import CORE。

一句话记住：**运行时 3 个角色，代码 2 层，磁盘上 1 个二进制。** 不拆两个二进制，不拆两个仓库。

## 1. 一张图看懂

今天（前台）：

```text
终端 ←— stdin/stdout —→ stree
                         引擎 + 渲染 + 终端 I/O，一个进程一个循环
```

明天（三个角色）：

```text
┌─ stree --daemon notes ─────────────────────────┐
│ CORE    树 / 数据源 / 布局 / @脚本 / IPC / 信号池 │
│ RENDER  cell buffer → diff → 帧（ANSI 字节流）   │
│ 投影管理 每个投影：一条有界队列 + 一个写线程       │
└──────────────┬─────────────────────────────────┘
               │ notes.attach.sock
               │ 下行：帧      上行：按键 / resize / 能力
    ┌──────────┴──────────┬─────────────────────┐
    │ stree attach 终端A   │ stree attach 终端B   │
    │ 80x24，只搬运字节    │ 200x60，只搬运字节    │
    └─────────────────────┴──────────────────────┘
```

前台在明天也长这样，只是 RENDER 后面接的是 TtySink，投影管理不存在。**同一条渲染管线：前台接 1 个 TtySink、主动渲染；daemon 接 0..N 个 FrameSink、按需渲染。**

### 词汇表（全文只用这 5 个词）

| 词 | 意思 |
| :--- | :--- |
| 权威 authority | 拥有状态真相的那一个进程，串行化一切写入（已有，不新增） |
| 投影 projection | 一个 attach 客户端看到的画面。真相在 daemon，画面只是副本 |
| 帧 frame | daemon 发给投影的一段字节 = 这一次画面变化 |
| epoch | 第几轮"完整真相"。每发一次全量帧 +1；epoch 变了，之前的作废 |
| seq | 这一轮里的第几帧。seq 断了，投影发 `@sync` 要全量 |

## 2. 总 gate（开工判据）

1. 有没有"终端关了还得活，且带着引擎攒的状态"的真实任务？（AI 长跑、cron、agent 子任务）
2. 有没有"查看器不是我启动的"需求？（换终端 attach、多窗口同看）

- 两个都没有 → 全计划冻结。
- 只有 1 → 做 Phase 0/1，到此为止。
- 两个都有 → 进入 attach 的等待期：按 §10 手工模仿，**第三笔失败才开工 2a + Phase 2**。
- Phase 3 尾巴按 §10 逐项计数，不打包。

## 3. 三轴分账（写死，防止再混）

| 轴 | 问题 | 归属 |
| :--- | :--- | :--- |
| 1 生命周期 | 进程死不死于终端会话 | `--daemon`，仅此而已 |
| 2 状态权威 | 谁拥有真相、谁串行化写入 | 实例内已有（单写者事件循环），不新增 |
| 3 视图复制 | 谁把真相镜像给谁 | attach 协议，来自投影，与 daemon 这个 flag 无关 |

## 4. 代码怎么分（重构蓝图）

### 4.1 只切一刀

```text
┌──────────────────────────────────────────────┐
│ CORE  引擎 —— 今天已有，几乎不动                │
│   树 / 数据源 / 布局 / @脚本 / IPC / 信号池      │
│   （它不知道终端存在）                          │
├──────────────────────────────────────────────┤
│ RENDER —— 今天已有                              │
│   cell buffer、双缓冲 diff                      │
│ ══════ RenderSink 接口（新增的那一刀）══════    │
├─────────────────────┬────────────────────────┤
│ TtySink  前台        │ FrameSink  daemon       │
│ 直写 TTY（今天的输出）│ 编码成帧（新增）         │
└─────────────────────┴────────────────────────┘

之外：attach 客户端（全新，很小，不 import CORE）
```

### 4.2 职责归属表

> 诚实声明：下表"现在在哪"按**职责**描述，不是真实文件名——这份计划至今只基于 CLI.md 的描述，没读过源码。所以 Phase 2a 的第一步就是读代码，把这张表钉到真实文件，产出 CODE_MAP.md。这一步不可跳过。

| 职责 | 现在在哪 | 去哪 | 动作 |
| :--- | :--- | :--- | :--- |
| 树模型 / 数据源 / @ 脚本 / IPC / 信号池 / 配置 | 引擎 | CORE | 不动 |
| cell buffer + 双缓冲 diff | 进程级单例（CURR/PREV_BUFFER） | RENDER，被 sink 持有 | 挪（2a 的核心） |
| 渲染结果直写 TTY | 渲染循环尾部 | TtySink | 挪进接口，行为不变 |
| 键鼠解析 / PTY 子进程管理 | 前台事件循环 | 前台 front 专用 | 不动（daemon 不用） |
| ANSI 帧编码 | 不存在 | FrameSink | 新增 |
| 投影队列 / 写线程 / 注册表 / re-exec 生命周期 | 不存在 | daemon front | 新增 |
| attach 客户端 | 不存在 | attach front | 新增 |

### 4.3 三条重构纪律

1. **挪，不删。** 前台路径一个字节都不该变。渲染代码在 daemon 下先绕过（Phase 1），再被投影复用（Phase 2）。删了就等于重写渲染，白扔多年打磨。
2. **开接口，不开 if。** daemon 与前台的差异不在代码分支里，在 RenderSink 的实现里。到处写 `if daemon` 会让渲染单例继续扩散，2a 等于白做。
3. **二进制不拆。** 一个 stree，三个动词。拆两个二进制 = 多一份发布、多一套版本对齐，收益为负。attach 客户端在代码上不 import CORE，保证它永远小。

### 4.4 git 策略：唯一值得开分支的地方是 2a

- Phase 0 / 1：纯增量，直接主干。
- Phase 2a：动共享管线，是唯一值得开分支的重构；**合入判据 = 帧 dump diff 为空**，不是"做完了就合"。
- Phase 2：在合入后的主干上加法。
- 永远不存在长期挂着的 "daemon 分支"——daemon 不是分支，是一个 front。

### 4.5 唯一的真重构：渲染上下文

CURR_BUFFER / PREV_BUFFER 现在是进程级单例——前提是"同一时刻只有一个屏"。投影打破这个前提：80x24 和 200x60 同时在线。所以它们要变成每个 sink 一份的 context，里面放：cell buffer 对、尺寸、终端能力、`LAST_SENT`，以及"已发送"的终端状态（光标位置、SGR）——这些跟 `LAST_SENT` 走，不能留在全局。

这就是 Phase 2a 的全部内容，也是整个计划里唯一伤筋动骨的地方。

## 5. 协议怎么设计（先讲人话，Phase 2 引用）

### 5.1 帧

一段带头的字节。两种：

- **全量帧（full）**：清屏起手的整屏重绘字节。含义是"从这一刻起，我说的是完整真相"。
- **diff 帧（diff）**：只发变化的字节——现有双缓冲 diff 本来要写 TTY 的那些字节，现在写 socket。

帧头五个字段：`version, type(full|diff), epoch, seq, len`。协议版本不匹配大声报错。

### 5.2 epoch：第几轮完整真相

每次"重新开始"就 +1：新投影 attach、resize、`@sync`、队列溢出后补发。收到 epoch 变了，之前缓存的全作废，不需要任何协商。

### 5.3 seq：这一轮的第几帧

由**写线程在真正发出的那一刻**分配——所以合帧、丢帧都不会产生 seq 空洞。投影收到 seq 不连续 → 发 `@sync` → daemon 回全量帧。

### 5.4 背压：慢投影不能拖死引擎

- 每投影一条**有界**队列 + 一个**独立**写线程 + 合帧。daemon 主循环永远不等慢投影。
- 溢出不能只丢 diff 了事（投影画面会花掉）：标记该投影 `needs-full`，下一帧发全量，自愈。
- diff 必须对着"**上次真正发出去的** buffer"算，不是"上次渲染的"——否则对方拿着错的底图做 diff，永久花屏。所以 diff-emit 从渲染步骤挪到写线程。

### 5.5 输入路径

attach 不理解按键语义，只打包转发：按键 + `projection_id`。所有 attach 的键进 daemon 事件队列按到达序排队，单写者裁定；v1 不做焦点仲裁。坐标按该投影的布局翻译——80x24 和 200x60 上 (10,5) 打中的不是同一个组件。v1 单投影也要把这个字段留好。

### 5.6 终端模式归投影

谁进 alternate screen、开鼠标上报、藏光标——归**投影**自己管。daemon 帧里永远没有模式切换字节，只有内容字节。好处：换投影、重连、多投影，都不用恢复任何终端状态。

### 5.7 已拍板的四个决定

| 决定 | 选择 | 理由 |
| :--- | :--- | :--- |
| 帧编码 | **ANSI 字节流** | 渲染管线只换输出 sink，复用最大；Sixel 天然透传 |
| attach socket | 独立 `$base/X.attach.sock` | IPC 路径一个字节不动；attach 有自己的帧头、限额（建议 8MB）、无 2 秒超时 |
| 终端模式 | 投影拥有 alt screen / 鼠标 / 光标 | daemon 帧只含内容字节 |
| 帧头 | `version, type, epoch, seq, len` | 见 5.1–5.3 |

## 6. CLI 变更总表与寻址

"冻结"的准确含义：**无参启动的 UI 行为与字节输出不变**。注册表写入是新增副作用，`--name` 是新增可选参数，二者都不改既有行为。

| 命令 | 状态 | 说明 |
| :--- | :--- | :--- |
| `stree`（无参） | 冻结 | 无参行为与字节输出不变 |
| `stree --name X` | 新增（前台可选） | 注册表命名；未命名前台在 `ls` 里可见，但不可 `-d` 寻址 |
| `stree --daemon X` | 新增 | 无头权威：留引擎/socket/信号池/`@` 脚本/变量/布局 AST；**不运行**渲染循环、键鼠、TTY、阻塞脚本（渲染代码保留，2a 重构为按投影按需） |
| `stree attach X` | 新增 | 投影：上行键鼠/终端能力/resize/`@sync`；下行收帧写终端；无状态、无 socket、无脚本 |
| `stree ls [--json]` | 新增 | 扫描注册表 + ping，列实例（前台 + daemon）；`--json` 供 agent |
| `stree update [-d X]` | 扩展 | 现状 `$STREE_SOCK` 行为不动；`-d X` 查注册表直连 |
| 阻塞模式脚本 | daemon 下禁 | **启动时静态拒绝**：非 `@` 的外部命令绑定 → 不启动，列出违规项；错误写 log，有投影时推 statusbar |

**寻址与注册表：**

- base：`${XDG_RUNTIME_DIR:-/tmp/stree-$UID}`。目录 0700、校验 owner；校验失败 → 警告并回退 `/tmp`（日志写明实际 base，不静默）。
- IPC socket：`$base/X.sock`；attach socket：`$base/X.attach.sock`（独立，见 §5.7）。
- 注册表：`$base/registry`，JSON Lines，一行一实例，flock 保护读改写。
- 实例名：`[a-zA-Z0-9_-]{1,64}`（sockaddr 108 字节预算）。
- bind 失败 → 先 connect 探活：活着 → 报 name taken；死了 → unlink 重绑。
- **ping 是真相，registry 只是 hint**（PID 会复用）。
- 发现顺序：`-d X` 与 `attach X` 都先查注册表；注册表缺失时回退约定路径（仅 daemon 有约定路径）。

## 7. 阶段

每个阶段同一个模板：目标一句话 → 为什么在这一步 → 步骤 → 验收 → 红线。

### Phase 0 — 注册表与发现（1-2 天，纯增量，直接主干）

**目标一句话：** 任何 stree 实例都能被找到、ping 通、列出来。daemon 还没出现。

**为什么先做：** attach 和 `-d X` 都依赖"找到实例"这第一件事。它纯增量、不碰渲染，是最安全的地基。

**步骤：**

1. 定 base 目录 `${XDG_RUNTIME_DIR:-/tmp/stree-$UID}`：0700、校验 owner，失败回退 `/tmp` 并在日志写明实际 base（不静默）。
2. 注册表文件 `$base/registry`：JSON Lines，一行一实例，flock 保护读改写。
3. `@ping` 系统指令：处理完即返回，不改状态；300ms 超时，超时标 `STALE`，不删条目。
4. 注册与清理：启动写 `{name, type, pid, sock, attach, started_at, tty, cwd}`；正常退出删行；SIGKILL 残留靠 ping 判定。
5. 前台 `--name X`（可选）；未命名注册为 `<pid>`，`ls` 显示 tty/pid，不可 `-d` 寻址。
6. `stree ls [--json]`：扫描注册表 + 逐个 ping；表格 + JSON 两种输出。
7. bind 冲突：先 connect 探活 → 活着报 name taken；死了 unlink 重绑。

**验收：**

```bash
# 固定 base，两边一致；env -i 证明不依赖任何 stree 环境变量
BASE=/tmp/stree-test-$$; mkdir -p "$BASE"; chmod 700 "$BASE"
printf 'a\tA\tp\t\n' > /tmp/min.tsv

env -i PATH="$PATH" XDG_RUNTIME_DIR="$BASE" \
  stree --daemon notes --tree "main:cat /tmp/min.tsv"
env -i PATH="$PATH" XDG_RUNTIME_DIR="$BASE" stree ls | grep notes
echo ping | env -i PATH="$PATH" XDG_RUNTIME_DIR="$BASE" \
  stree update -d notes Status

# 前台命名可发现
tmux new-session -d -s fm -x 80 -y 24 \
  "stree --name fm --tree 'main:cat /tmp/min.tsv'"
stree ls | grep fm
```

**红线：** 前台无参行为与字节输出冻结；注册失败只 stderr 警告一次并继续（daemon 出现后注册失败才是致命）。

### Phase 1 — `--daemon X`（2-3 天，减法）

**目标一句话：** 同一台引擎，拔掉终端：还活着、可寻址、@ 脚本照跑、能被 update 推数据。没有任何画面。

**为什么在这个位置：** 先证明"没有终端引擎也能活"，再谈"把画面搬走"。顺序反了会把两件事耦在一起调不动。

**步骤：**

1. 生命周期 **re-exec + setsid**：`stree --daemon X` 用 `current_exe()` 拉起 `--daemon-child X`；`pre_exec` 里 `setsid`，stdio 指向 log 或 `/dev/null`；父进程等 socket 就绪再 `exit 0`，就绪前捕获子进程 stderr，失败时打印并非零退出。**不 fork**（Rust 带线程 fork 是隐患），**不 chdir**（`@` 脚本依赖启动 cwd），保留环境变量。
2. 主循环"绕过"渲染：保留引擎事件循环、socket、8 信号池、`--on`、`@` 调度、变量池、布局 AST（不求值——没有终端尺寸）。跳过渲染循环、双缓冲输出、键鼠解析、TTY 管理、阻塞模式。**代码不删**。
3. 阻塞绑定**启动时静态拒绝**：扫描全部 `--on`，非 `@` 的外部命令绑定 → 拒绝启动并列出违规项。daemon 无屏可借，不能等触发时才报。
4. `@` 脚本继承指向 daemon 自己的 `STREE_SOCK`，否则 daemon 下所有 `stree update` 打到别处或失败。
5. 数据源失败语义：首次加载失败 → 非零退出；运行期 reload 失败 → 活着，log + statusbar（有投影时）。
6. 日志：`--log FILE` 可选；默认丢弃 stderr；长跑进程要有大小上限或轮转。
7. 退出：`@exit` / SIGINT / SIGTERM → 清理 socket + registry；SIGKILL 残留由 ping 判定。

**拍板项：**

| 决定 | 选择 | 理由 |
| :--- | :--- | :--- |
| daemon 下 `--view` 预览 | lazy：首个投影 attach 后按它的尺寸触发；之前不跑 | 无投影时 `{width}/{height}` 无定义 |
| 阻塞脚本 | 启动即拒 | 无屏可借，静默降级是撒谎 |
| 布局 AST 求值 | 投影上报尺寸时 | daemon 无终端尺寸 |

**契约措辞（改文档不改行为）：** §10 的"阻塞脚本严禁调 IPC"不能删除，只能限定在前台模式——前台仍有阻塞脚本，死锁场景仍在。改写口径："daemon 模式下阻塞脚本被拒绝，因此 §10.1 仅适用于前台。"

**验收：**

```bash
# 存活：关终端（SIGHUP）后仍在
tmux new-session -d -s d "stree --daemon notes --tree 'main:cat /tmp/min.tsv'"
tmux kill-session -t d
stree ls | grep notes
echo ping | stree update -d notes Status

# 三 daemon 并存
for n in X Y Z; do stree --daemon "$n" --tree "main:cat /tmp/min.tsv"; done
stree ls | grep -E '^(X|Y|Z)'

# 阻塞绑定启动即拒
stree --daemon bad --on "enter=cat"; echo $?    # 非零，错误列出 enter=cat

# @ 脚本回调 IPC 不死锁（STREE_SOCK 已继承）
stree --daemon ipc --tree "main:cat /tmp/min.tsv" \
  --on "load=@sh -c 'echo hi | stree update Status'"
sleep 1; stree ls | grep ipc                     # 仍存活
```

**红线：** 本阶段不写一行渲染/网络帧代码；前台行为不变。

### Phase 2a — 渲染重构（2-3 天，真刀，唯一开 git 分支的地方）

**目标一句话：** 把"渲染结果写到哪"变成接口 RenderSink，前台行为一字节不变。

**为什么必须单列：** Phase 1 是绕过渲染（跳过、不碰），Phase 2 是按投影渲染（每投影一份 buffer）。中间隔着 CURR/PREV_BUFFER 从进程单例变成 per-sink 上下文——这是隐藏的真重构，不单列会低估 Phase 2 一半的工作量。

**步骤：**

1. **读代码，写 CODE_MAP.md**：把 §4.2 归属表钉到真实文件与行号。
2. 加 `STREE_DUMP_FRAMES=<file>` 调试开关：每帧把 cell 内容落盘。
3. 旧构建录基线：固定场景集（几种树形、几种尺寸、一组按键序列）。
4. 抽 RenderSink trait；CURR/PREV 单例挪进 sink 持有的 context（cell buffer 对、尺寸、能力、`LAST_SENT`、已发送终端状态——光标位置、SGR）。
5. 前台改走 TtySink。
6. diff 帧 dump：新旧构建同场景、同尺寸、同按键，dump 必须逐字节一致 → 合分支。

**验收：**

```bash
STREE_DUMP_FRAMES=/tmp/before.dump stree ...   # 旧构建
STREE_DUMP_FRAMES=/tmp/after.dump  stree ...   # 新构建
diff /tmp/before.dump /tmp/after.dump          # 应为空
```

抓 PTY 原始字节受时序和终端状态影响，不适合做回归；帧 dump 是确定性的。

**红线：** 这一阶段不写任何 daemon/attach 功能。行为不变是唯一目标；谁想"顺手改进渲染"，打回去。

### Phase 2 — 投影上线（约 1 周，加法）

**目标一句话：** daemon 把画面复制给任意终端；attach 客户端小到没有状态。

**前置：** 2a 已合入；协议细节见 §5，本段不重复。

**步骤：**

1. FrameSink：cell buffer → **全量帧**（清屏起手的整屏重绘字节），带帧头 `version, type, epoch, seq, len`。
2. attach socket `$base/X.attach.sock`：独立于 IPC socket；IPC 路径一个字节不动。
3. hello 握手：上行协议版本、`TERM`、`COLORTERM`、图形能力（Sixel/Kitty）、viewport `(w,h)`。版本不匹配大声报错。
4. 投影管理器：每投影有界队列 + 独立写线程 + 合帧（§5.4）。
5. diff 帧：对着"上次真正发出的 buffer"算；diff-emit 在写线程（§5.4）。
6. 恢复：断层/断线 → `@sync` → 回全量帧；epoch/seq 语义见 §5.2–5.3。
7. 背压：溢出 → 标 `needs-full` → 下一帧全量（§5.4）。
8. attach 客户端：连接 → 收帧 → 写本地 stdout；stdin 打包上行（带 `projection_id`）；本地终端模式归它管（§5.6）。
9. 按需渲染：无投影零渲染，状态变化只置脏；首个 attach 按它的 viewport 全量渲染。
10. daemon 退出 → 投影显示退出信息并非零退出。

**验收：**

```bash
# 画面一致：同尺寸、同按键；状态栏不要放 pid/socket 类占位符
tmux new-session -d -s ref -x 80 -y 24 "stree --tree 'main:cat /tmp/min.tsv'"
tmux new-session -d -s dm "stree --daemon notes --tree 'main:cat /tmp/min.tsv'"
tmux new-session -d -s att -x 80 -y 24 'stree attach notes'
sleep 1
tmux send-keys -t ref j j k Enter; tmux send-keys -t att j j k Enter
sleep 1
diff <(tmux capture-pane -p -t ref) <(tmux capture-pane -p -t att)

# 断线重连：状态在 daemon，重连后应恢复
tmux kill-session -t att
tmux new-session -d -s att2 -x 80 -y 24 'stree attach notes'
sleep 1
diff <(tmux capture-pane -p -t ref) <(tmux capture-pane -p -t att2)

# 推送可见（≤2s 内出现）
echo "probe-$$" | stree update -d notes Status
for i in $(seq 20); do
  tmux capture-pane -p -t att2 | grep -q "probe-$$" && break
  sleep 0.1
done
```

**v1 限制：** 单投影；无焦点仲裁；resize 全量重发不求增量；无 detach；多投影 Sixel 路由留尾巴（单投影字节透传已可用）。

**红线：** 单投影起步；终端模式归投影；帧里永远没有模式切换字节。

### Phase 3 — 尾巴（按场景逐个，2-4 周，不预支）

| 项 | 触发条件 |
| :--- | :--- |
| 多投影 resize 增量 | 第二个投影真实出现 |
| 多投影 Sixel 路由 | 有人多投影看图形（单投影透传已可用） |
| 焦点仲裁 | 多人操作真的打架 |
| detach（前台变身 daemon） | v2；v1 只许有意启动 |
| TTY lending（交互脚本借投影的屏） | attach 稳定后；借屏期间 IPC 合法，比今天阻塞模式更干净 |
| render context 回收 | 多投影反复 attach/detach 出现泄漏 |
| resize 去抖 | 拖终端窗口时全量重发过频 |

### Phase 4 — 中继 / 级联（fan-out，attach 之上 +1 周）

中继解决的问题：跨机器、跨网段看不到同一个 unix socket。中继不发明新东西，它就是三个零件焊死：attach 客户端（连上游）+ daemon 服务端（收下游）+ 转发循环。

- 帧头加 `(origin_id, epoch, seq)`，`origin == 自己` 的帧直接丢弃——协议层免疫环，无环从"配置纪律"降级为"配置建议"。
- 下游按 `(origin, seq)` 单调水位去重，不缓存无限集合。
- 中继不跑 `@` 脚本（权威唯一）；按 viewport 尺寸类缓存最后一份全量帧，供下游 `@sync` 直取。
- **入口条件：每个 attach 客户端声明自己的 viewport 尺寸，relay 按尺寸类开多条上游连接（v1 relay 可先只支持单一尺寸类）。** 不写这条，到时误以为要推翻路线 A。
- 链深建议 ≤3；上游断 → 下游走既有重连自愈。

拓扑合法表：树 合法（v1 推荐）；菱形 合法（origin 去重保正确，v1 不开口）；环 被构造性消灭。

### Phase 5 — supervisor 聚合（fan-in，attach 之上 +1 周）

- 一个进程同时 attach N 个权威，把上游窗口装进本地布局槽位合成一屏；按键路由给焦点所在 daemon。
- 不需要任何新协议——它是 attach 的一个客户端。
- 场景：N 个后台 AI 任务各自立 daemon，一块总屏看全部。

## 8. 不做清单（宪法级，进 ARCHITECTURE.md 红线）

1. **对等同步（第二写者）永不做**——发现单写者架构里需要随机 tiebreaker，即架构味道错误的信号。
2. CRDT / 向量时钟 / 冲突合并——对象不存在。
3. 引擎碰业务文件 / 文件锁——脚本的活（`flock` 一行）。
4. 中继与聚合持有真相或跑业务脚本。
5. 静默降级——错误大声报。
6. §11 点线面（非正交布局）**不渗入本计划**——替代关系，不是演进关系；触发条件：真实需求是斜线/任意多边形。
7. 默认无参启动行为冻结。

## 9. 时间线

```text
Phase 0  注册表/发现       1-2 天   ← 纯增量，直接主干
Phase 1  --daemon          2-3 天   ← 减法，先做
Phase 2a 渲染重构          2-3 天   ← 真刀，唯一开分支的地方
Phase 2  attach v1         ~1 周    ← 三败解锁（§10）
Phase 3  尾巴              按需     ← 逐项三败
Phase 4  中继              +1 周    ← origin 戳防环 + viewport 尺寸类
Phase 5  聚合              +1 周    ← fan-in
```

## 10. 等待与解锁（"放在那等"的纪律）

- Phase 0/1 合入主干即冻结，不留半成品分支。
- attach 协议先写 `PROTOCOL.md` 草案（标 draft），实现后并入 CLI.md；不在 CLI.md 里提前写不存在的行为。
- 建 `WAITING.md`，每次"手工模仿 attach 行为失败"记一笔：日期、场景、模仿了什么、痛不痛。模仿方式例如：第二个前台 stree 读同一数据源、`socat` 转发 socket、`tmux` 分屏共享等替代方案。
- **第三笔解锁 2a + Phase 2**；尾巴功能各自独立计数，不打包。

> **待你拍板的一处取舍：** 现在 §2 的口径是"两问都有 → 先等待、第三笔失败才解锁 2a + Phase 2"。如果你更想"attach 一有真实需求就开工"，只需改 §2 那一行，其余全部不动。

## 11. 修订记录

### v3（本轮）

- 新增 §0/§1：正面回答"三个角色？怎么拆？要不要分支？"；新增架构图与 5 词词汇表。
- 新增 §4 代码怎么分：CORE/输出侧只切一刀；职责归属表；三条纪律（挪不删 / 开接口不开 if / 二进制不拆）；git 策略（唯一分支在 2a，合入判据 = 帧 dump diff 为空）。
- 新增 §5 协议人话版：帧 / epoch / seq / 背压 / 输入路径 / 终端模式归投影。
- 所有 Phase 统一模板：目标一句话 → 为什么在这一步 → 步骤 → 验收 → 红线；步骤粒度拆细。
- 明确 2a 第一步 = 读源码出 CODE_MAP.md：此前计划未读过源码，§4.2 文件映射均为职责级示意。

### v2（上一轮）

- §0 与 §6 对齐：两问都有 → 进入等待期，第三笔失败解锁 2a + Phase 2。
- Phase 0 验收修正：`env -i` 会清掉 `XDG_RUNTIME_DIR`，daemon 落到 `/tmp` 而 `ls` 查 XDG，互相找不到；改为两边显式同一个 base。
- Phase 1 阻塞绑定改为启动时静态拒绝（原验收用 `@select` 触发不了 `enter`）。
- 2a 回归改为帧 dump：PTY 原始字节受时序/终端状态影响，不可回归。
- 定死四件原本悬着的事：帧编码（ANSI 字节流）、attach 独立 socket、终端模式归投影、前台 `--name`。
- 补注册表 schema、`@ping`、bind 探活、注册失败策略、`--json`、日志轮转、daemon 退出清理。
- Phase 4 补尺寸类缓存与去重水位。
