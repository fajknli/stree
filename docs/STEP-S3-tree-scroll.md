# STEP S3 — v_scroll 渲染只读化：回写收口到导航期（Phase 2a 第一个"改逻辑"步骤）

> 基线：用户机 4b 验收后的 6 文件代码包。拆包核对：与沙箱 4b 状态逐字节一致，基线复现空 diff。
> 验收目标升级：不再满足于"行为冻结"，要求**渲染输出逐字节不变**（等价替换）——达成。

## 1. 手术内容（13 hunks，4 文件）

**核心**：`render_tree_comp` 删掉渲染期回写 `t.v_scroll = calc_scroll_offset(...)`（ui/mod.rs:278），渲染只读。多投影时两个不同尺寸的 sink 渲染同一棵树不再互相污染滚动基准。

**回写收口**：v_scroll 的计算移到"导航期 + 主循环渲染前"，全部走幂等的 `calc_scroll_offset`：

| 位置 | 覆盖路径 |
| :-- | :-- |
| `Engine::recalc_tree_scroll(name, all_rects)`（新增，app/mod.rs） | 按布局矩形算 `content_size(rect, border).1` 为 max_rows，重算指定 Tree |
| `Engine::recalc_all_tree_scrolls(all_rects)`（新增） | 全体可见 Tree 重算——**等价替代老渲染期回写**（老行为对每个可见 Tree 逐个回写，含非焦点树的 resize/数据更新自愈） |
| `handle_key_event` match 尾 | 键盘导航（Up/Down/Top/Bottom/Expand/Enter/ScrollHalf*/Esc…） |
| `handle_mouse_event` 拆成 wrapper + `_inner` | 鼠标点击/滚轮；inner 的多个 return（悬停拦截/拖拽收尾/边缘命中）全部经 wrapper 末尾重算 |
| `handle_input_key_result` 三分支（Submitted/Cancelled/Updated） | 搜索提交/取消/实时过滤（签名加 `all_rects`，两处调用点已同步） |
| `handle_esc_action` 的 `cleared_search` 分支 | Esc 清搜索 |
| 前台 + daemon 主循环 `render_all` 之前 | **兜底**：启动 select_id、IPC @select/@update、异步数据装载、execute_binding 外部命令 |

规格相对项：`scroll_half_page`（navigation.rs:449）保留原样；`handle_ipc_update`（data_loader.rs）未改——@select/@update 只改选中/可见集，主循环兜底同帧生效，无慢一帧问题。

## 2. 与规格的唯一偏差（有意为之，需知悉）

主循环兜底用 `recalc_all_tree_scrolls`（全体可见 Tree）而非规格中的"焦点树单查"。理由：老渲染期回写对**所有**可见 Tree 生效——resize 缩窗、@update 数据重载后，**非焦点树**的选中项自愈靠它。只重算焦点树会在这两条路径上改变渲染输出，违反"渲染输出不变"。事件路径仍按规格做焦点树重算（幂等保险）。calc 每树 O(1)，每帧全量重算无性能顾虑。

**已知语义边界**（与 scroll_half_page 现状一致，非 S3 引入）：导航期 max_rows 用 `content_size`（未裁剪），渲染期裁剪到终端。矩形超出终端时两者有差；v1 布局矩形由 (columns,rows) 分割而来恒贴合，不触发。多投影小终端场景若出现超界矩形，再议裁剪版 recalc。

**写点普查**（S3 后全树 grep）：v_scroll 写点 = 两个 recalc 方法 + navigation.rs:449 + 两处构造器 `v_scroll: 0`。渲染侧零写点 ✓。

## 3. 验证记录（沙箱，全过）

1. `cargo test`：36/36；S3 触碰的 4 文件零新告警（现存 15 条告警均为存量：`layout/parser.rs:394` 测试模块 unused import、`thiserror` 依赖声明未用、若干 dead code——非本次引入，顺手可清）。
2. 7 场景基线双跑一致 ✓。
3. **S3 前后基线逐字节 diff = 空** ← 渲染输出不变硬证据；`docs/2a-baseline/` 闸门未移动，继续沿用。
4. 补丁往返：4b 快照 → `patch -p1` → 4 文件逐字节一致。

## 4. 用户机操作

```bash
cd ~/projects/mine/rust/stree
patch -p1 --dry-run < stree-2a-stepS3-tree-scroll.patch
patch -p1 < stree-2a-stepS3-tree-scroll.patch

./set.sh && cargo test            # 应 36/36

# 回归闸门（目标：空——渲染输出不变）
bash baseline_2a.sh /tmp/postS3 && diff -r docs/2a-baseline /tmp/postS3 && echo "★ S3 渲染输出不变"

# 冒烟（行为应与改前完全一致）：
# - j/k 连按、gg/G、翻半页：滚动跟随选中项
# - /过滤 输入实时过滤、Esc 清搜索：选中项回到可见区
# - 鼠标点击选中、滚轮滚动、双击展开
# - daemon + attach：拖分割条改布局后选中项仍可见（非焦点树自愈走 recalc_all）
```

diff 为空 + 冒烟过了就 commit。这是 2a 第一个改逻辑步骤，基线闸门经受住了第一次非平凡重构。

## 5. 下一步排队（CODE_MAP 渗漏表）

- **S1**：`max_offset/rect_*` 导航期回写 → 现算/只读化（S3 同款手术，模式已定型）
- **S5**：`prev_rects` 三重身份拆分（`needs_relayout` bool + per-sink 发送状态；4b 的 sink 侧已备好地基）
- **S6**：Graphic 字节借道 `v.content` → 显式渲染期暂存
- **S2/S4**：缓存键尺寸维、auto_overrides 参数化——多尺寸投影触发时做
- 每步验收：36 测试 + 基线 diff 空 + 你机器冒烟。老规矩：开工前贴当前树。
