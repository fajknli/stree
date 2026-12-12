# STEP P3 — 拍板点定案：auto_overrides 按端尺寸分桶（两项拍板降级/推迟）

> 基线：P2 后树（用户机三闸门过）。P3 改动收敛到 **2 文件 / 11 hunks / 140 行**。

## 1. 三拍板定案

**拍板 1 —— window_rect_overrides / drag 态 per-sink 化：推迟。**
关键事实：`UpMsg = Key / Resize / Sync`，**daemon 无鼠标上行** → overrides 的全部写入点（`handle_drag_motion`、`drag_surgery`）都在前台路径，daemon 里 overrides 恒空，resize 的"全局清"实际是空操作。per-sink 化在鼠标上行落地前是无对象的机制，做了 = 纯风险。**方案已定稿记录**（落地时照抄）：写入即盖 `(cols, rows)` dims 戳 + `calc_all_rects` 按端尺寸门控 + resize 只清同戳项。main.rs:726 注释已更新为拍板结论。

**拍板 2 —— auto_overrides 按端尺寸分桶：本轮实施。**
这是多投影**今天就存在**的真 pollution：冻结魔法（loading 视图高度继承）读全局单桶，异尺寸双端下 B 端继承 A 端钳制值 → loading 期间 B 端窗口高度错（瞬态但可见）。分桶后冻结继承读"本端上一帧"，语义严格更正确；单端场景唯一桶 = 原全局桶，行为逐字节不变（基线已证）。

**拍板 3 —— 同尺寸 dims 去重（脏 tick N 端共享布局）：降级不做。**
P2 指纹缓存已把布局频率压到"变更 tick"——内容流式更新（指纹稳定）全走缓存命中，真正重算只发生在旗标/指纹变更的稀疏 tick，残余 N×布局是 µs 级。为它重构 pass 结构（per-dims 分阶段）风险 > 收益。记录在案，若未来 profiling 打脸再启。

## 2. 手术（app/mod.rs + main.rs）

- 字段：`auto_overrides: HashMap<(u16,u16), HashMap<String, WindowSize>>`（初始化行无需改，空表推断）
- `precalculate_auto_sizes(cols, rows)`：签名加宽；冻结继承改为 `remove`(本端桶) → 继承 → `insert`（借用干净）；scan 逻辑不动
- `calc_all_rects`：本端只消费本端桶（缺桶 = 空 → Auto 回退原值）
- `layout_fingerprint(cols, rows)`：指纹只看本端桶 —— 他端重算不失效本端 P2 缓存（附带收益：缓存命中率更准）
- 调用点：前台 293、daemon 752 传 `(cols, rows)`；指纹 3 处传端尺寸
- `@layout-reset` 的 `auto_overrides.clear()` 语义自动升级为清全表（布局真相重建 → 各端桶全失效）✓ 无需改

## 3. 验证记录（沙箱）+ 一次假通过教训

36/36；基线 7 场景与 P2 后基线**逐字节一致**；补丁 dry-run + 往返 2 文件逐字节一致。
**教训在案**：本轮 registry 二次损坏致构建失败，首轮基线"通过"是假通过（跑的是 P2 旧二进制，两份基线当然相同）——基线闸门必须确认出自**本次构建**的二进制（`ls -la target/debug/stree` 时间戳）。已重修 registry 后重跑，真通过。

## 4. 用户机操作

```bash
cd ~/projects/mine/rust/stree
patch -p1 --dry-run < stree-2a-stepP3-perdims-auto.patch   # 2 文件应全过
patch -p1 < stree-2a-stepP3-perdims-auto.patch
./set.sh && cargo test          # 应 36/36
bash baseline_2a.sh /tmp/postP3 && diff -r docs/2a-baseline /tmp/postP3 && echo "★ 渲染不变"

# P3 冒烟（人工，2 分钟，接 P2 冒烟状态）：
# 1) A(80x24)/B(120x40) 双端异尺寸 attached + 一个异步加载视图（长命令源）：
#    加载中两端各自高度冻结在"自己的上一帧"，互不串 → 加载完成各自收敛
# 2) 单端（前台）：Auto 视图行为与 v1 完全一致（回归确认）
# 3) @layout-reset：两端全部重排（清全表 + 旗标补漏联动）
```

## 5. P4 预告

P4 = **多端鼠标上行**（UpMsg 增 Mouse → drag 态按输入端归属 + 拍板 1 的 dims 戳机制落地 + 拖拽中他端显示上次提交布局）。改动面 attach.rs / main.rs / app/event_handler.rs / app/drag_surgery.rs，是 Phase 2 收口后第一个新能力手术。

## 6. 下次需要的文件

**无需新文件**——P4 改动面沙箱均已是 P3 后当前版（attach.rs / event_handler.rs / drag_surgery.rs 前态已存 /tmp/p3pre）。下次只贴：P3 三闸门输出 + §4 冒烟结果。
