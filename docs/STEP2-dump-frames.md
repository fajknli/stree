# STEP 2 — STREE_DUMP_FRAMES 帧落盘开关（Phase 2a）

> 状态：已实现并验证（2026-12-10）。基线：2026-12-10 11:44 收集树 + 本补丁。
> 这是 PLAN.md Phase 2a 的步骤 2；步骤 1（CODE_MAP.md）见同目录。

## 1. 用法

```bash
# 任何形态都支持：前台 / daemon（无头）
STREE_DUMP_FRAMES=/tmp/before.dump stree --layout "area:Jobs" --tree "Jobs:cmd" ...
STREE_DUMP_FRAMES=/tmp/after.dump  stree --daemon t1 --layout "area:Jobs" --tree "Jobs:cmd" ...
```

落盘格式：每帧一段

```
=== frame N (WxH) ===
<第 0 行 cell 符号流>
<第 1 行>
...
```

## 2. 设计约定（为什么这样录）

1. **只记录 cell.symbol，忽略 SGR 样式** —— 输出确定，与终端时序无关；重构前后 diff 才可比。
2. **内容与上一帧相同的空转 tick 不重复记录** —— 16ms sleep 的计时抖动会让"每 tick 一帧"的帧数对不齐，diff 全错位；合并后只记"画面状态序列"，对抖动不敏感。
3. **帧号 N 只统计被记录的帧** —— 前后构建画面序列一致则编号逐帧对齐。
4. **打开/写入失败只警告一次并自动停用**（`[stree-dump] ...` 到 stderr）—— 调试开关绝不影响渲染主路径。
5. 实现落点：`ui/mod.rs`（thread_local `FRAME_DUMP` + `render_all` 内 swap 后挂钩 + `FrameDump` 结构），共 3 处、约 60 行，不碰任何现有逻辑。

## 3. 回归验收流程（Phase 2a 的"怎么验"）

```bash
# 1) 旧构建（未重构）录基线——固定场景集：同一布局/数据集/按键序列
STREE_DUMP_FRAMES=/tmp/before.dump ./stree-old --daemon t --layout "area:Jobs" --tree "Jobs:sh data.sh"
#    需要 keyed 变化时用 `stree update t --key ...` 推数据，或 attach 注入按键

# 2) 新构建（重构后）跑同一场景录 after
STREE_DUMP_FRAMES=/tmp/after.dump ./stree-new --daemon t --layout "area:Jobs" --tree "Jobs:sh data.sh"

# 3) 必须为空
diff /tmp/before.dump /tmp/after.dump
```

**推荐用 daemon 模式录基线**：无终端时序干扰、无人值守、可脚本化，且 render_all 路径与前台完全共享。
前台录制用于最终行为等价确认（PLAN 红线：前台无参行为冻结）。

## 4. 边界（记账）

- dump 是**文本层**快照：Sixel/Graphic 字节不经过 cell buffer，不在 dump 里（Graphic 视图区域只看到边框与空白）。
  若 2a 动到图形路径，另加图形通道的验收（PLAN 未要求，先记账）。
- 样式/颜色不在 dump 里：buffer diff 对样式正确性的回归靠既有 36 个单测 + 手动冒烟。
- `stree update --key` 推数据、`@` 脚本触发画面变化都能进 dump（任何走到 render_all 的变化都算帧）。

## 5. 冒烟验证记录（沙箱实测）

- `cargo test`：36/36 通过（用户原版 Cargo.toml 依赖）。
- daemon 无头冒烟：`--daemon t1 --layout "area:Jobs" --tree "Jobs:sh /tmp/stree_smoke_data.sh"`，
  dump 第 1 帧即完整画面（`┌ Jobs ┐` 边框 + Hello/World 节点）；
- 双跑独立进程各录一份：`diff` 逐字节为空 —— dump 确定性达标，可作回归基线。

## 6. 冒烟顺带发现的两个既有行为（与补丁无关，记账待你裁决）

1. **默认布局 `area:Main` 与 `--tree X` 组件名对不上**（main.rs:169 默认窗口名 "Main"，树组件名是 X），
   `render_all:93` 按"窗口名==组件名"过滤 → 不传 `--layout` 时画面全空。前台同样如此。
2. **stree 参数解析会剥掉反斜杠转义**：`--tree "A:printf 'a\tb'"` 收到的是 `atb`。
   数据集命令需要特殊字符时走外部脚本文件最稳。

## 7. 补丁

- `patch/stree-2a-step2-dump-frames.patch`：对 2026-12-10 11:44 收集树的单文件增量（仅 `src/ui/mod.rs`）。
- 应用：仓库根目录 `patch -p1 < stree-2a-step2-dump-frames.patch`。
- 已做严格往返：干净基准 → 打补丁 → 与工作树逐字节一致。
