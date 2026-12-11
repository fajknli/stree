# STEP S4 — exec 上下文 {width}/{height} 参数化收口（Phase 2a S 系列收官步）

> 基线：用户 S2 后树（6 文件包，S2 确认已应用；overlay.rs / exec/mod.rs 与沙箱仅差文件末尾空行，零语义）。
> 验收：渲染输出逐字节不变（达成）；v1 全部语义不变；为 Phase 2 多投影砍出唯一接缝。

## 1. 现状盘点（改动前实证）

`build_exec_context` 的 `{width}/{height}` 有 **6 个调用点、两种语义**，全靠各调用点手工 `.to_string()`：

| 路径 | 调用点 | v1 尺寸语义 |
| :-- | :-- | :-- |
| 视图命令模板 | init_views（data_loader:110）、broadcast（data_loader:57） | 活动 sink 下该视图 rect（S6 已迁 per-sink 查表，回退 (0,0)） |
| 事件/键绑定 | emit（mod.rs:1035）、blur（mod.rs:1171）、键绑定（event_handler:365）、overlay 提交（overlay:186） | 终端尺寸（硬编 `term_width.to_string()`） |

两种语义各自正确（视图命令的消费者要视图尺寸；事件命令的消费者要终端尺寸），但解析逻辑散在 6 处——Phase 2 多客户端时"终端尺寸"必须换成"事件所属 sink 的可视尺寸"，散写就意味着 6 处要改、漏一处就语义漂移。

## 2. 手术（7 hunks / 4 文件）

- **唯一入口**：`Engine::resolve_exec_dims(view: Option<&str>, w, h) -> (String, String)`（app/mod.rs，S6 助手区）。`Some(view)` 走已有的 `view_rect_of`（S6 迁移时已存在，本步复用不重复造轮子）；`None` = 终端尺寸。Phase 2 只改 None 分支一行，6 个调用点不动。
- **事件路径 4 处改走统一入口**（emit / blur / 键绑定 / overlay 提交），行为零变化。
- **视图路径 2 处保留预取**（init_views/broadcast 因 `iter_mut` 可变借用必须预取整表），加注释声明与 `resolve_exec_dims(Some)` 同语义——接缝两侧都有文档锚点。
- 顺带查实：`{drag_paths}` 占位符全树**无供给方**（exec/mod.rs:36 的 split 条件引用它，但没有任何 ctx 写入该键）——认定为早期未完成功能的死分支，本次**不动**（零收益、徒增 hunk），仅记录。

## 3. 验证记录（沙箱）

36/36 测试；基线 7 场景 diff 空（对比 S2 后基线）；补丁 7 hunks / 4 文件往返逐字节一致。不加新单测的理由：`resolve_exec_dims` 的 None 分支每帧被基线踩过，Some 分支与视图路径现网同码；Engine 构造需手搓 Dataset/BindConfig（均无 Default），成本不值。

## 4. 用户机操作

```bash
cd ~/projects/mine/rust/stree
patch -p1 --dry-run < stree-2a-stepS4-exec-dims.patch   # 应 4 个文件全过
patch -p1 < stree-2a-stepS4-exec-dims.patch

./set.sh && cargo test          # 应 36/36
bash baseline_2a.sh /tmp/postS4 && diff -r docs/2a-baseline /tmp/postS4 && echo "★ 渲染不变"

# S 系列收官自查（全部应是 ★）：
grep -c "max_offset" src/app/*.rs | grep -v ":0" || echo "★ S1 无 max_offset 残留"
grep -c "last_emitted_select_key" src/app/mod.rs          # ★ S2：3
grep -c "scroll_offset" src/app/*.rs | grep -v ":0" || echo "★ S3 无 scroll_offset 渲染回写"
grep -c "resolve_exec_dims" src/app/mod.rs                # ★ S4：≥3
grep -c "prev_rects" src/app/*.rs || echo "★ S5 无 prev_rects"
grep -c "sink_view_states" src/app/mod.rs                 # ★ S6：≥3
```

## 5. S 系列收官声明

S1（max_offset 存储→现算）、S2（select 信号载荷级去重+尾沿兜底）、S3（v_scroll 渲染回写收口）、S4（exec 尺寸参数化接缝）、S5（prev_rects 三重身份拆分）、S6（每投影视图状态）——六步全部落地，每步都过"36 测试 + 基线逐字节 + 补丁往返"三闸门。Phase 2a 的单投影纪律面已清空，下一步进入 **Phase 2 多投影（多客户端 sink）设计**。
