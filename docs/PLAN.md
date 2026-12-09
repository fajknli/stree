# PLAN.md — stree 无头化与投影：实施计划

> 目标形态：一个二进制、三个动词——前台（现状，冻结）→ `--daemon X`（无头权威）→ `attach X`（投影）；之后的中继与聚合全部搭 attach 协议的便车。
>
> 动机一句话：AI agent 时代的任务没有 TTY、活得比调用者久、从任意进程发起。普通 stree 的三个前台假设（有 TTY / `$STREE_SOCK` 私有寻址 / 谁看谁启动）在这个拓扑下全面碰壁。daemon 的不可替代增量收敛为两样：**公共寻址 + 免重推**。

---

## 0. 总 gate（开工判据）

1. 有没有“终端关了还得活，且带着引擎攒的状态”的真实任务？（AI 长跑、cron、agent 子任务）
2. 有没有“查看器不是我启动的”需求？（换终端 attach、多窗口同看）

- 两个都没有 → 全计划冻结。
- 只有 1 → 做 Phase 0/1，到此为止。
- 两个都有 → 进入 attach 的等待期：按 §6 手工模仿，**第三笔失败才开工 2a + Phase 2**。
- Phase 3 尾巴按 §6 逐项计数，不打包。

## 1. 三轴分账（写死，防止再混）

| 轴 | 问题 | 归属 |
| :--- | :--- | :--- |
| 1 生命周期 | 进程死不死于终端会话 | `--daemon`，仅此而已 |
| 2 状态权威 | 谁拥有真相、谁串行化写入 | 实例内已有（单写者事件循环），不新增 |
| 3 视图复制 | 谁把真相镜像给谁 | attach 协议，来自投影，与 daemon 这个 flag 无关 |

## 2. CLI 变更总表

“冻结”的准确含义：**无参启动的 UI 行为与字节输出不变**。注册表写入是新增副作用，`--name` 是新增可选参数，二者都不改既有行为。

| 命令 | 状态 | 说明 |
| :--- | :--- | :--- |
| `stree`（无参） | 冻结 | 无参行为与字节输出不变 |
| `stree --name X` | 新增（前台可选） | 注册表命名；未命名前台在 `ls` 里可见，但不可 `-d` 寻址 |
| `stree --daemon X` | 新增 | 无头权威：留引擎/socket/信号池/`@` 脚本/变量/布局 AST；**不运行**渲染循环、键鼠、TTY、阻塞脚本（渲染代码保留，2a 重构为按投影按需） |
| `stree attach X` | 新增 | 投影：上行键鼠/终端能力/resize/`@sync`；下行收帧写 PTY；无状态、无 socket、无脚本 |
| `stree ls [--json]` | 新增 | 扫描注册表 + ping，列实例（前台 + daemon）；`--json` 供 agent |
| `stree update [-d X]` | 扩展 | 现状 `$STREE_SOCK` 行为不动；`-d X` 查注册表直连 |
| 阻塞模式脚本 | daemon 下禁 | **启动时静态拒绝**：非 `@` 的外部命令绑定 → 不启动，列出违规项；错误写 log，有投影时推 statusbar |

**寻址与注册表：**

- base：`${XDG_RUNTIME_DIR:-/tmp/stree-$UID}`。目录 0700、校验 owner；校验失败 → 警告并回退 `/tmp`（日志写明实际 base，不静默）。
- IPC socket：`$base/X.sock`；attach socket：`$base/X.attach.sock`（独立，见 Phase 2）。
- 注册表：`$base/registry`，JSON Lines，一行一实例，flock 保护读改写。
- 实例名：`[a-zA-Z0-9_-]{1,64}`（sockaddr 108 字节预算）。
- bind 失败 → 先 connect 探活：活着 → 报 name taken；死了 → unlink 重绑。
- **ping 是真相，registry 只是 hint**（PID 会复用）。
- 发现顺序：`-d X` 与 `attach X` 都先查注册表；注册表缺失时回退约定路径（仅 daemon 有约定路径）。

## 3. 阶段

### Phase 0 — 寻址与发现（1-2 天，前置债）

- 注册：前台和 daemon 一律写 `{name, type, pid, sock, attach, started_at, tty, cwd}`；退出清理；崩溃残留由 ping 判定。
- 命名：前台 `--name` 可选；未命名注册为 `<pid>`，`ls` 显示 tty/pid，不可 `-d` 寻址。
- `stree ls`：扫描 + `@ping`（300ms 超时，超时标 `STALE`，不删条目）；表格 + `--json`。
- `@ping`：新增系统指令，处理完返回，不改状态。
- 注册失败策略：前台 → 进屏前 stderr 警告一次并继续；daemon → 致命（可寻址是它的存在理由）。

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

### Phase 1 — `--daemon X`（2-3 天，减法）

- **不运行**：渲染循环、双缓冲输出、键鼠解析、TTY 管理、阻塞模式。代码不删——渲染管线在 2a 重构为按投影按需运行。
- 留：引擎、socket、8 信号池、`--on`、`@` 调度、变量池、布局 AST（不求值——没有终端尺寸）。
- 生命周期：**re-exec + setsid**。`stree --daemon X` 用 `current_exe()` 拉起 `--daemon-child X`；`pre_exec` 里 `setsid`，stdio 指向 log 或 `/dev/null`；父进程等 socket 就绪再 `exit 0`，就绪前捕获子进程 stderr，失败时打印并非零退出。**不 fork**（Rust 带线程 fork 是隐患），**不 chdir**（`@` 脚本依赖启动 cwd），保留环境变量。
- `@` 脚本继承指向 daemon 自己的 `STREE_SOCK`，否则 daemon 下所有 `stree update` 打到别处或失败。
- 阻塞绑定：启动时扫描所有 `--on`，非 `@` 的外部命令绑定 → 拒绝启动并列出。daemon 无屏可借，不能等触发时才报。
- 数据源失败：首次加载失败 → 非零退出；运行期 reload 失败 → 活着，log + statusbar（有投影时）。
- 日志：`--log FILE` 可选；默认丢弃 stderr；长跑进程要有大小上限或轮转。
- 退出：`@exit` / SIGINT / SIGTERM → 清理 socket + registry；SIGKILL 残留由 ping 判定。

**契约措辞（改文档不改行为）：**

§10 的“阻塞脚本严禁调 IPC”**不能删除，只能限定在前台模式**。前台仍有阻塞脚本，死锁场景仍在。改写口径：“daemon 模式下阻塞脚本被拒绝，因此 §10.1 仅适用于前台。”

**v1 拍板项：**

| 决定 | 选择 | 理由 |
| :--- | :--- | :--- |
| daemon 下 `--view` 预览 | lazy：首个投影 attach 后按它的尺寸触发；之前不跑 | 无投影时 `{width}/{height}` 无定义 |
| 阻塞脚本 | 启动即拒 | 无屏可借，静默降级是撒谎 |
| 布局 AST 求值 | 投影上报尺寸时 | daemon 无终端尺寸 |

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

### Phase 2 — attach v1（约 1 周 + 2a，单投影起步）

**先定死的四件事：**

| 决定 | 选择 | 理由 |
| :--- | :--- | :--- |
| 帧编码 | **ANSI 字节流**。全量帧 = 清屏起手的整屏重绘字节；diff 帧 = 现有双缓冲 diff 本来要写 TTY 的字节 | 渲染管线只换输出 sink，复用最大；Sixel 天然透传 |
| attach socket | 独立 `$base/X.attach.sock` | IPC 路径一个字节不动；attach 有自己的帧头、限额（建议 8MB）、无 2 秒超时 |
| 终端模式 | 投影拥有 alternate screen / 鼠标 / 光标 | daemon 帧只含内容字节，不含终端模式切换 |
| 帧头 | `version, type(full\|diff), epoch, seq, len` | 版本不匹配大声报错；epoch/seq 见下 |

**按需渲染：** 无投影时零渲染；状态变化只置脏，不渲染。首个投影 attach 时按它的 viewport 全量渲染。

**恢复语义：**

- 全量帧 + `(epoch, seq)`，per-projection context 各自计数。
- `epoch` 在每次全量帧时自增（attach / resize / `@sync` / 队列溢出）。
- `seq` 由写线程在真正发出时分配——合帧、丢帧都不会产生 seq 空洞。
- 投影检测断层/断线 → 发 `@sync` → daemon 回全量帧。

**背压（红线 4）：**

- 每投影有界队列 + 独立写线程 + 合帧。
- 溢出时不丢 diff 了事：标记 context `needs-full`，下一帧发全量。
- diff 对着“上次真正发出去的 buffer”算，不是“上次渲染的 buffer”；diff-emit 从渲染步骤挪到写线程。

**hello 与输入：**

- hello 上行：协议版本、`TERM`、`COLORTERM`、图形能力（Sixel/Kitty）、viewport `(w,h)`。
- 输入带 `projection_id`，坐标按该投影的布局翻译（80x24 和 200x60 上 (10,5) 打中的不是同一个组件）。v1 单投影也把字段留好。
- 多投影键盘：所有 attach 的键进 daemon 事件队列按到达序排队，单写者裁定；v1 不做焦点仲裁。

**v1 限制：** 单投影；无焦点仲裁；resize 全量重发不求增量；无 detach；多投影 Sixel 路由留尾巴（单投影字节透传已可用）；daemon 退出 → 投影显示退出并非零退出。

#### Phase 2a — 渲染上下文重构（Phase 2 前置，单列）

- 抽 `RenderSink`：前台 `TtySink`，投影 `FrameSink`（每投影一个 context）。
- context 持有：cell buffer 对、尺寸、终端能力、`LAST_SENT`，以及“已发送”的终端状态（光标位置、SGR）——这些跟 `LAST_SENT` 走，不能留在全局。
- 这是 Phase 1“不运行渲染”与 Phase 2“按投影渲染”之间隐藏的真重构；不单列会低估 Phase 2。

**验收（帧 dump，不抓 PTY 字节）：**

```bash
# 加调试开关（如 STREE_DUMP_FRAMES=<file>），每帧落盘 cell 内容
# 旧构建与新构建同场景、同尺寸、同按键序列，dump 必须一致
STREE_DUMP_FRAMES=/tmp/before.dump stree ...   # 旧构建
STREE_DUMP_FRAMES=/tmp/after.dump  stree ...   # 新构建
diff /tmp/before.dump /tmp/after.dump          # 应为空
```

抓 PTY 原始字节受时序和终端状态影响，不适合做回归；帧 dump 是确定性的。

**Phase 2 验收：**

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

- 中继 daemon = attach 客户端（连上游）+ daemon 服务端（收下游）+ 转发循环，三件焊死。
- 帧头加 `(origin_id, epoch, seq)`，`origin == 自己` 的帧直接丢弃——协议层免疫环，无环从“配置纪律”降级为“配置建议”。
- 下游按 `(origin, seq)` 单调水位去重，不缓存无限集合。
- 中继不跑 `@` 脚本（权威唯一）；按 viewport 尺寸类缓存最后一份全量帧，供下游 `@sync` 直取。
- **入口条件：每个 attach 客户端声明自己的 viewport 尺寸，relay 按尺寸类开多条上游连接（v1 relay 可先只支持单一尺寸类）。** 不写这条，到时误以为要推翻路线 A。
- 链深建议 ≤3；上游断 → 下游走既有重连自愈。

拓扑合法表：树 合法（v1 推荐）；菱形 合法（origin 去重保正确，v1 不开口）；环 被构造性消灭。

### Phase 5 — supervisor 聚合（fan-in，attach 之上 +1 周）

- 一个进程同时 attach N 个权威，把上游窗口装进本地布局槽位合成一屏；按键路由给焦点所在 daemon。
- 不需要任何新协议——它是 attach 的一个客户端。
- 场景：N 个后台 AI 任务各自立 daemon，一块总屏看全部。

## 4. 不做清单（宪法级，进 ARCHITECTURE.md 红线）

1. **对等同步（第二写者）永不做**——发现单写者架构里需要随机 tiebreaker，即架构味道错误的信号。
2. CRDT / 向量时钟 / 冲突合并——对象不存在。
3. 引擎碰业务文件 / 文件锁——脚本的活（`flock` 一行）。
4. 中继与聚合持有真相或跑业务脚本。
5. 静默降级——错误大声报。
6. §11 点线面（非正交布局）**不渗入本计划**——替代关系，不是演进关系；触发条件：真实需求是斜线/任意多边形。
7. 默认无参启动行为冻结。

## 5. 时间线

```text
Phase 0  寻址/发现        1-2 天
Phase 1  --daemon         2-3 天   ← 减法，先做
Phase 2a 渲染上下文重构   2-3 天   ← Phase 2 前置，单列
Phase 2  attach v1        ~1 周    ← 三败解锁（§6）
Phase 3  尾巴             按需      ← 逐项三败
Phase 4  中继             +1 周    ← origin 戳防环 + viewport 尺寸类
Phase 5  聚合             +1 周    ← fan-in
```

## 6. 等待与解锁（“放在那等”的纪律）

- Phase 0/1 合入主干即冻结，不留半成品分支。
- attach 协议先写 `PROTOCOL.md` 草案（标 draft），实现后并入 CLI.md；不在 CLI.md 里提前写不存在的行为。
- 建 `WAITING.md`，每次“手工模仿 attach 行为失败”记一笔：日期、场景、模仿了什么、痛不痛。模仿方式例如：第二个前台 stree 读同一数据源、`socat` 转发 socket、`tmux` 分屏共享等替代方案。
- **第三笔解锁 2a + Phase 2**；尾巴功能各自独立计数，不打包。

## 7. 修订记录（相对上一版）

- §0 与 §6 对齐：两问都有 → 进入等待期，第三笔失败解锁 2a + Phase 2。
- Phase 0 验收修正：`env -i` 会清掉 `XDG_RUNTIME_DIR`，daemon 落到 `/tmp` 而 `ls` 查 XDG，互相找不到；改为两边显式同一个 base。
- Phase 1 阻塞绑定改为启动时静态拒绝（原验收用 `@select` 触发不了 `enter`）。
- 2a 回归改为帧 dump：PTY 原始字节受时序/终端状态影响，不可回归。
- 定死四件原本悬着的事：帧编码（ANSI 字节流）、attach 独立 socket、终端模式归投影、前台 `--name`。
- 补注册表 schema、`@ping`、bind 探活、注册失败策略、`--json`、日志轮转、daemon 退出清理。
- Phase 4 补尺寸类缓存与去重水位。
