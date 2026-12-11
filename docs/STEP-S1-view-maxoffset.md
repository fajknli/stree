# STEP S1 — ViewState.max_offset 存储删除 → 按尺寸现算（Phase 2a S 系列第二步）

> 基线：用户 S3 后 6 文件代码包。拆包核对：5 文件与沙箱 S3 状态逐字节一致（`app/view.rs` 是唯一 DIFF——沙箱重构副本过期，以你的为准）。
> 验收：**渲染输出逐字节不变**——达成（36/36 + 7 场景基线 diff 空，新二进制实跑）。

## 1. 手术内容（11 hunks，5 文件）

**核心**：`ViewState.max_offset` 字段删除（view.rs:22 + 构造器 app/mod.rs:412），新增 `ViewState::total_lines()` / `ViewState::max_offset_for(max_rows)`。max_offset 是"内容行数 − 窗口行数"的纯派生数据，存成全局单值 = 多投影下 A 尺寸算的会被 B 尺寸覆盖。现算后各投影各算各的。

**消费点改造**（全部等价替换，max_rows 来源 = 各调用点的尺寸真相）：

| 位置 | 旧 | 新 | 尺寸来源 |
| :-- | :-- | :-- | :-- |
| ui/mod.rs render_view_comp | `min(v.max_offset)` | `min(v.max_offset_for(max_rows))` | `renderer.content_height()`（本窗口裁剪真相） |
| navigation.rs move_down / move_down_n / scroll_target_down | `min(v.max_offset)` | `min(v.max_offset_for(v.rect_height as usize))` | 存的 rect_height |
| navigation.rs jump_to_bottom | `= v.max_offset` | `= v.max_offset_for(...)` | 同上 |
| navigation.rs scroll_half_page（View 分支） | `min(v.max_offset)` | `min(v.max_offset_for(content_h))` | all_rects 的 content_size（本帧布局真相） |
| app/metrics.rs view_max_v（规格没列到，普查补出） | `v.max_offset` | `v.max_offset_for(v.rect_height as usize)` | 同导航 |
| app/mod.rs update_view_rects | 存 max_offset + 钳制 | 只钳制 | `max_rows` 参数 |

**等价性论证**：update_view_rects 每帧在事件处理之前跑（前台 L308 / daemon L633，双循环都确认），content 与 rect_height 在同一次调用里成对更新——导航期 `max_offset_for(rect_height)` 与旧存储值逐位同源同值。scroll_half_page 的 content_h 与当帧 rect_height 同源（同一批 all_rects），亦同值。

**保留项（有意不动）**：
- `rect_width/rect_height` 继续存储——data_loader.rs 的 exec 上下文（{width}/{height} 占位符）和 metrics 需要在没有 all_rects 的作用域里拿到它们；它们现在是导航侧的 max_rows 来源。
- update_view_rects 里对 `scroll_offset` 的钳制保留（现算后即时钳制）。它是**状态归一化**（resize/内容变短后当帧收敛），不是派生数据回写；删掉会在"缩窗后再上滚"出现幽灵滚动区，改变单投影行为。
- navigation.rs:433 / ui/mod.rs:258 的 `max_offset` 是 Tree 分支的**局部变量**（`len.saturating_sub(content_h)`），与本字段无关，未触碰。
- scroll_half_page 的 Tree 分支（S3 已收口）未动。

## 2. 设计说明：P2-2 决策翻转

render_view_comp 原注释【P2-2】"信任 update_view_rects 维护的 v.max_offset，渲染器不再重算"——那是单投影时代的正确决策（避免渲染器重算行数）。S1 翻转它：渲染期用 `renderer.content_height()` 现算。代价是每帧每 View 多一次 `lines().count()`（与旧 update_view_rects 的计算等量，不新增开销）；收益是显示钳制按本窗口尺寸走，多投影互不污染。

## 3. 残留（记录在案，归属 S5）

存储的 `scroll_offset` / `rect_height` 仍是全局单值：多投影下 A 尺寸的钳制/覆盖会影响 B 的滚动**基准**（显示层已各算各的，不受污染）。彻底解法 = 每投影独立视图状态（scroll_offset 进 sink/会话态），归 S5。rect_height 作为导航 max_rows 来源在多投影下同样有基准污染——同归 S5。

## 4. 验证记录（沙箱）

1. `cargo test`：36/36（新二进制）。
2. 7 场景基线：**diff 空**（新二进制实跑，非陈旧产物）。
3. 补丁往返：col_s1 快照 → `patch -p1` → 5 文件逐字节一致。
4. 全树 grep 普查：max_offset 残留仅剩注释与方法定义；rect_* 读点 = metrics + data_loader（均保留消费）。

**沙箱插曲（与你无关，仅记录）**：本次中途沙箱回收清掉了 cargo registry 的 src 解压目录和 cargo 代理入口，前两次"基线空 diff"实为旧二进制假阳性，已作废并用 toolchain 直连 + cache 自愈重建后重跑。结论以上面的真实验证为准。

## 5. 用户机操作

```bash
cd ~/projects/mine/rust/stree
patch -p1 --dry-run < stree-2a-stepS1-view-maxoffset.patch
patch -p1 < stree-2a-stepS1-view-maxoffset.patch

./set.sh && cargo test            # 应 36/36

# 回归闸门（目标：空）
bash baseline_2a.sh /tmp/postS1 && diff -r docs/2a-baseline /tmp/postS1 && echo "★ S1 渲染输出不变"

# 冒烟（行为应与改前完全一致）：
# - 焦点切到 View：j/k 单行滚动、Ctrl+d/u 或绑定的半屏滚动、G 到底、g 回顶
# - 鼠标滚轮在 View 上滚动（scroll_target_up/down）
# - 状态栏 {view_max_v} 指标值应与改前一致（若你的模板用到）
# - daemon + attach 小终端：View 滚动显示按投影尺寸钳制
```

过了就 commit。S 系列渗漏表下一项：**S5**（prev_rects 三重身份拆分 + 每投影视图状态——S1/S3 的两条"基准污染"残留都归它）→ S6 → S2/S4。老规矩：开工前贴当前树。

## 6. 顺带提醒（非 S1 范围）

Cargo.toml 仍声明 `thiserror` 但无代码引用（每次构建一条 manifest warning）；layout/parser.rs:394 测试模块有个 unused import。两处都是存量，S 系列哪步顺手可以捎带清掉。
