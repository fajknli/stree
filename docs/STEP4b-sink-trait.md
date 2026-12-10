# STEP 4b — RenderSink trait 化 + LAST_SENT/尺寸/发送状态归位（Phase 2a）

> 基线：用户机 4a 验收通过后的 8 文件代码包（upload/粘贴了内容_1796899527877.txt）。
> 拆包核对：与沙箱 4a 状态逐字节一致（唯一差异 = 重建时的行尾空行），基线复现一致后才动手。

## 1. 4b 改了什么（22 hunks，3 文件）

CODE_MAP §3-S0 的收口步：**render_all 只认 trait 不认具体类型**，diff 基准/尺寸/发送光标状态全部归位到 sink。

```rust
pub trait RenderSink {          // ui/mod.rs，对象安全（&mut dyn 可用）
    fn term_size(&self) -> TermSize;            // 尺寸随 sink（原 RenderCtx.term_size）
    fn set_term_size(&mut self, size: TermSize);
    fn take_curr_buffer(&mut self) -> Option<Buffer>;   // 双缓冲工作面
    fn give_curr_buffer(&mut self, buf: Option<Buffer>);
    fn last_sent_mut(&mut self) -> &mut Option<Buffer>; // diff 基准（原 prev_buffer 槽位）
    fn clear_cursor(&mut self);  fn cursor_slot(...);   fn cursor_pos(&self) -> ...;
    fn last_sent_show(&self) -> bool;                   // 原 AttachServer.last_sent_show
    fn set_last_sent_show(&mut self, show: bool);
}

#[derive(Default)]
pub struct BasicSink { ... }    // v1 唯一实现，前台 stdout 与 daemon 单投影共用
```

| 文件 | 改动 |
| :-- | :-- |
| `ui/mod.rs` | RenderSink 结构体 → **trait + BasicSink**；`prev_buffer` 更名 `last_sent`（语义：上次真正发出的）；`render_all` 收 `&mut dyn RenderSink`，尺寸从 sink 读（ctx 不再带 term_size） |
| `main.rs` | 两循环 `BasicSink::default()`；前台每 tick、daemon 初始化+resize 时 `sink.set_term_size(...)`；`accept_pending(&mut sink)` / `send_frame(&frame_out, &mut sink)` |
| `attach.rs` | `last_sent_show` 字段删除（迁入 sink）；`send_frame`/`accept_pending` 增 sink 参数——attach 不再驻留该状态，只在探查 payload 后读写 sink |

**语义要点（行为不变的原理）**：diff 基准名义上从"上次渲染的"切到"上次真正发出去的"。v1 渲染与发送同步相邻执行、空转帧过滤只滤内容为零变化的帧，两者恒等 → 输出不变。`last_sent` 的更新点暂留渲染尾；引入发送队列后移到"发送成功后"，那才是语义真正分叉的点（Phase 2 完整版）。

**终端能力**：grep 全树无 256color/truecolor/能力标志状态——v1 无此状态可迁。记入 Phase 2 待办（StyleEngine 参数化时一并处理）。

## 2. 验证记录（沙箱，全部通过）

1. `cargo test --offline`：36/36；改动文件（ui/mod.rs / main.rs / attach.rs）零告警。
2. 7 场景基线双跑一致 ✓。
3. **4a（用户树）vs 4b 基线逐字节 diff = 空** ← 行为冻结硬证据。
4. 补丁往返：4a 快照 → `patch -p1` → 与 4b 全 src 树逐字节一致。

## 3. 用户机操作

```bash
cd ~/projects/mine/rust/stree

# 目标状态：4a 已应用的树（当前 HEAD）
patch -p1 --dry-run < stree-2a-step4b-sink-trait.patch
patch -p1 < stree-2a-step4b-sink-trait.patch

./set.sh && cargo test            # 应 36/36

# 回归闸门：基线 diff 必须为空
bash baseline_2a.sh /tmp/post4b && diff -r docs/2a-baseline /tmp/post4b && echo "★ 4b 行为冻结确认"

# 冒烟（可选但建议）：daemon + 投影各跑一次，attach 后按几下键、拖一下分割条、resize 终端，
# 确认空转过滤没有退化（静止时投影不再刷屏）+ @sync 正常。
```

diff 为空后 commit。此后 `docs/2a-baseline/` 是 2a 每一步的固定回归闸门。

## 4. 4b 之后（下一步排队）

1. **S0 残余**：`pending_full` 仍驻留 attach（v1 单投影正确）；多投影动工时与"per-client sink"一起收口——每个投影一个 sink，attach 变纯传输层。
2. **CODE_MAP §3 渗漏表**（按依赖序）：
   - S3（渲染期回写 `t.v_scroll` → 移到导航侧，渲染只读）
   - S1（`max_offset/rect_*` 回写 → 现算/只读化）
   - S5（`prev_rects` 三重身份拆分：`needs_relayout` bool + per-sink 发送状态）
   - S6（Graphic 字节借道 `v.content` → 显式渲染期暂存）
   - S2/S4（缓存键尺寸维、auto_overrides 参数化——多尺寸投影触发时做）
3. 每步验收不变：36 测试 + 基线 diff 为空 + 你机器冒烟。
