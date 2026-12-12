# STEP-P5 — 多端一致性两修（浮窗显隐端序不对称 + 浮窗收尾他端退回默认）

> 前置：P4b 已上（tile 边拖拽修复）。本步仍是 Phase 2 收口尾巴，不动 focus/selected（那是 Phase 3 本体）。
> 用户机 P4b 冒烟报告三类现象：① 显隐传播端序不对称；② 浮窗拖拽收尾他端退回默认尺寸；③ tile 拖拽收尾各端按自身画布百分比收敛 ✓（正确行为，P4b 预期）。①② 为真问题，本步修。

## 1. 根因链 A —— 浮窗显隐端序不对称（先跑端永久陈旧）

**机制（main.rs daemon tick）**：

```
L661  relayout_tick = needs_relayout          // 每 tick 快照一次
      sink 循环（BTreeMap 序 sid↑）：
        pass: 布局缓存判定（L771 用 *relayout_tick + live needs_relayout）
              键盘/鼠标 → toggle 置 needs_relayout=true
        L838  *relayout_tick |= needs_relayout   // 本端处理中新置的旗标折算
        L839  needs_relayout = false
        L840  if *relayout_tick { 重算 rects + 同步缓存 }
        L846  needs_relayout = *relayout_tick    // 续供 render_all 的 force_full
        render_all 尾部清零旗标
```

推演（端 2 toggle，端序 1→2→3）：端 1 pass 先跑（其布局判定发生在 toggle 之前）→ 端 2 键盘 toggle → 端 2 pass 尾折算 `relayout_tick=true` → 端 3 同 tick miss 重算 ✓ → 下 tick 快照 `relayout_tick=false`（已被 render_all 消费）→ **端 1 缓存命中（visible 不在指纹里，fp 没变）→ 永久陈旧**，直到某事件改了 fp（点击/拖拽写 overrides）。

这解释了用户的全部观察：端 1 开 → 2/3 立即见（toggle 发生在 1 的 pass 尾，后续端折算命中）；端 2 开 → 3 立即见、1 要按键刷新；点击/拖拽端 2 会"修好"端 1（overrides 进 fp → 端 1 缓存失效）。

**修（P5a）**：`layout_fingerprint` 加入层显隐——`len + 每 layer.visible`（app/mod.rs）。visible 变 → 全端 fp 变 → 缓存全失效 → 下 tick 重算，**与端序无关**。层结构变更仍靠旗标（原注释语义不变，仅显隐/百分比进指纹）。

## 2. 根因链 B —— 浮窗拖拽收尾他端退回默认尺寸

浮窗拖拽的最终几何只存在于两处：`window_rect_overrides`（Absolute2D，dims 戳门控）+ 层上 `runtime_rect_override`（画布锚点，`use_runtime_rect` 门控）。收尾分支（event_handler Up）对 ResizeFloating 只 `mark_all_dirty()` ——几何永远停在"拖拽端 dims 戳"里；他端戳不匹配 → 两门都关 → 按 `--layout` 的 anchor 默认渲染。与 tiled 收尾 `force_recalculate_percentages`（百分比=尺寸无关真相，全端收敛）不对称。

**修（P5b）**：新增 `commit_floating_drag(columns, rows)`——收尾时把最终几何（画布锚点 cells）折算成画布百分比 `(x,y,w,h)/dims` 写入层新字段 `float_pct`，**清掉**锚点与该窗口 overrides；`calc_window_rects` 浮窗分支加 `float_pct` 臂（百分比 → 本端 cells，提交端画布逐 cell 往返精确，他端按比例；小画布钳界保底 1）。与 tiled 百分比同构，全端（含拖拽端）收敛且尺寸无关。

**顺带修掉的 latent bug**：旧实现拖拽收尾**不清** `runtime_rect_override`（"保留戳"）——`use_runtime_rect=true` 时 calc 对**所有**层取锚点，下一次拖拽别的浮窗时，本层遗留锚点会被误消费（渲染在旧拖拽位置而非默认）。P5b 收尾即清锚点，遗留态消失。

## 3. 手术清单（4 文件 9 hunks / 135 行）

| 文件 | 改动 |
| --- | --- |
| `layout/mod.rs` | `LayoutLayer.float_pct` 新字段；calc 浮窗分支加 pct 臂（钳界）；构造点补 `None` |
| `layout/parser.rs` | 三处构造点补 `float_pct: None`（层重建即清零 → `@layout-reset` 自动回默认 ✓） |
| `app/mod.rs` | 指纹加 `len + visible + float_pct.bits`（P5a） |
| `app/event_handler.rs` | Up 分支 ResizeFloating 臂改调 `commit_floating_drag`；新提交函数（只动拖拽目标所在层） |

补丁：`patch/stree-2a-stepP5-multi-sink-consistency.patch`（基 = P4b 树；dry-run 应报 4 文件 9 hunks）。

## 4. 闸门（沙箱实测）

构建净（无警告新增）；36/36；基线 7 场景 × 双跑一致（21 OK/DET）、与 P3 参考逐字节不变（稳态 fp 值变但只作自比戳，命中行为不变）；patch dry-run + 往返四文件逐字节一致。

## 5. 用户机冒烟（P5 后）

1. 端 2 开浮窗 → 端 1 **下一帧内**出现（无需按键/点击刷新）；端 1 开 → 2/3 立即（原有行为保持）。
2. `@layout-hide`/`@layout-show`/toggle 键 → 全端同步显隐。
3. 浮窗拖拽（任一端）→ 松手 → **两端按各自画布比例收敛**（不再退回默认）；拖拽端松手前后视觉连续（逐 cell 往返）。
4. `@layout-reset` → 浮窗回 `--layout` 默认（float_pct 随层重建清零）。
5. tile 拖拽回归：P4b 行为不变（收尾各端按百分比收敛）。

## 6. 下一步 —— Phase 3 启动（拍板）

设计文档既定方向（PHASE2-DESIGN「focus/选中 per-sink → Phase 3」+ S6 待办清单）。拆步：

- **P6a sink 生命周期**：attach 断开回收 per-sink map 条目（S6 待办第一条；per-sink map 不回收必泄漏，是 P6b/c 地基）+ sid 重用语义。
- **P6b focus.current 迁 per-sink**：独立焦点（A 端点 A 窗、B 端点 B 窗互不抢）——多端实际使用的下一个真痛点（现在两端共享焦点）。
- **P6c tree.selected 迁 per-sink + h_scroll 同类迁移**：独立选中/光标，S6 模式直接复用。

Phase 3 可选尾巴（不排期）：hover/Moved 上行、客户端事件批量排水、STREE_GRAPHIC 调色按端主题化。
