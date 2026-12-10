# STEP 3+4a — 渲染基线 & RenderSink 显式化（Phase 2a）

## 1. 步骤 3：基线矩阵（已录，7 场景 × 双跑）

录制方式：`STREE_DUMP_FRAMES` 帧落盘（步骤 2 的工具），daemon 默认 80x24，每场景跑两遍、
两份 dump 必须**逐字节一致**才算确定性达标，留一份进基线。

| 场景 | 布局要点 | 覆盖路径 |
| :-- | :-- | :-- |
| s1_1view | 单视窗全屏 | 最小路径 |
| s2_2col | 横向双窗 | 水平分割 |
| s3_2row | 纵向双窗 | 垂直分割 |
| s4_quad | 2x2 四窗 | 嵌套分割（你已手测过） |
| s5_mixed | 上二下一（下半全宽） | 非对称布局（你已手测过） |
| s6_long | A: `seq 1 100` | 长文本 + 滚动状态路径 |
| s7_wide | 中文 + ASCII 混排 | unicode 宽度 / 截断路径 |

沙箱结果：7 场景全部 1 帧/跑、双跑逐字节一致 ✓。基线副本在 `baseline/sandbox/`。

## 2. 步骤 4a：RenderSink 显式化（已实施，行为冻结验证通过）

### 2.1 改了什么

CODE_MAP §3-S0 的第一步：三个 thread_local 单例（`PREV_BUFFER` / `CURR_BUFFER` / `CURSOR_POS`）
搬进显式状态，`render_all` 增收 sink 参数。**行为零变化，纯状态搬家。**

```rust
// ui/mod.rs
pub struct RenderSink {
    prev_buffer: Option<Buffer>,   // 上一帧文本层（diff 基准）
    curr_buffer: Option<Buffer>,   // 本次帧工作缓冲
    cursor_pos: Option<(u16, u16)>,// 渲染期光标位置（原 CURSOR_POS）
}
```

| 文件 | 改动 |
| :-- | :-- |
| `ui/mod.rs` | 7 处：删 3 个 thread_local（FRAME_DUMP 保留）；新增 `RenderSink` + Default；`render_all(ctx, sink, rects, out)`；取/换缓冲与光标读写改走 sink |
| `ui/renderer.rs` | 4 处：`WindowRenderer` 增 `cursor_pos: &'a mut Option<(u16,u16)>` 字段；`new()` 增参；`show_cursor` 写 sink（删 CURSOR_POS 引用） |
| `main.rs` | 4 处：前台/daemon 两循环各在 `'main_loop` 前建 `sink`；两处 `render_all` 调用传 `&mut sink` |

注：光标状态选择随帧进 sink 而非 ctx，与 CODE_MAP S0 的 per-sink 目标一致；窗口渲染器通过
`&mut` 借用写回，借用上与被拿出的 `curr_buffer` 天然不相交。

### 2.2 验证记录（沙箱）

1. `cargo test`：36/36 通过，改动文件零告警（现存 dead-code 告警均为存量、不在改动文件）。
2. 重构后重录 7 场景：全部双跑一致 ✓。
3. **重构前 vs 重构后 7 场景 dump 逐字节 diff = 空** ← 行为冻结的硬证据。
4. 补丁往返：`/tmp` 快照 → `patch -p1` → 与重构后全 src 树逐字节一致。

### 2.3 用户机操作顺序（按序执行，不要颠倒）

```bash
cd ~/projects/mine/rust/stree

# ① 先用"重构前"的二进制录基线（此刻安装的 stree 已含步骤 2，正好是基线状态）
bash baseline_2a.sh docs/2a-baseline        # 脚本在 baseline/baseline_2a.sh

# ② 应用 4a 补丁（目标：已含步骤 2 的树）
patch -p1 --dry-run < stree-2a-step4a-rendersink.patch
patch -p1 < stree-2a-step4a-rendersink.patch

# ③ 清理 + 重建 + 测试
sed -i '/^thiserror = /d' Cargo.toml         # 若尚未做
./set.sh && cargo test                       # 应 36/36

# ④ 重录并 diff——必须为空
bash baseline_2a.sh /tmp/post && diff -r docs/2a-baseline /tmp/post && echo "★ 行为冻结确认"
```

可选加餐（跨机确定性）：把 ① 里录的 `docs/2a-baseline/s4_quad.dump` 与
`baseline/sandbox/s4_quad.dump` diff——同为 80x24、同代码路径，应逐字节一致。

### 2.4 本步之后

- `baseline_2a.sh` 已入库（`docs/2a-baseline/` 建议 commit，作为 2a 后续小步的永久回归资产）。
- CODE_MAP 锚点偏移提示：4a 后 `ui/mod.rs` +17 行（单例→结构体），`render_all` 签名在
  `ui/mod.rs:74`；main.rs 两循环 sink 声明在 `'main_loop` 前。核对锚点时以 4a 后行号为准。
- 下一步（4b，另起一单）：attach 侧 `last_sent_show` 迁入 per-sink context + `render_all`
  收 `&mut dyn RenderSink`；随后按 CODE_MAP §3 渗漏表 S1/S3/S5/S6 逐个显式化。每步都过
  "基线 diff 为空" 这道闸。
