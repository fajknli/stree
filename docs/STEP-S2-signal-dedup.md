# STEP S2 — select 信号去重修复：载荷级键 + 节流尾沿兜底（Phase 2a S 系列第七步）

> 基线：用户 S6 后树（5 文件包与沙箱逐字节一致，S6 确认已应用）。
> 验收：渲染输出逐字节不变（达成）；**事件流修复**：快速导航下最终选中必达上游（这是行为修复，不是等价变换，见 §3）。

## 1. 旧行为的两个缺陷

`emit_select_if_changed`（去重）+ `emit("select")` 内 200ms 节流，组合起来有两处漏洞：

1. **节流吞掉且永不补发（主缺陷）**：节流命中时 `emit` 返回 false → `last_emitted_select_id` 不更新。但 `emit_select_if_changed` 只在三条事件路径被调（flush 的 pending 分支 / jump_to_top / IPC @select）——如果节流吞掉的正是最后一次选中变更（快速 j/k 停住），之后没有任何路径再调它，**最终选中永远不上报**，上游（外层脚本/客户端）看到的是 200ms 前的旧选中。
2. **去重键不完整**：键只有 `selected_id`。同 id 跨树切换（payload 的 `{window}`/`{display}` 已变）、跨数据集同 id 新实体（`@update` 后重解析）都会被误吞。

（focus 事件已有"焦点变更才发 + focus_to_fire 门控"的天然去重，无冗余，不动。confirm/click/right_click/load/quit_request 是用户动作事件，本就该逐次发，不动。）

## 2. 新机制（3 hunks，全在 app/mod.rs）

- **去重键升级为载荷输入全集**：`(活动树名, 选中 id, {ids}, {paths})` 四元组存 `signals.last_emitted_select_key`（替代旧 `last_emitted_select_id`）。树名/id 取法与 emit 的载荷构建完全同源（`get_active_tree_name` + `get_selected_entity`，同一回退链），键没变就不发。
- **节流尾沿兜底**：`emit_select_if_changed` 先自查 200ms 窗口（读 emit 维护的 `last_emit["select"]`），窗口内**不发也不记键**；窗口到了才发并记键。旧键不更新的"不同步"状态从此变成"待补发"信号。
- **统一出口每帧兜底**：`flush_pending_updates`（两主循环每帧调用）把 select 出口从 pending 分支里挪出来无条件调用——当帧变更立即尝试；被吞的变更由后续帧自动补发，**最迟 200ms 必达**，且去重键保证不重发。事件时的直接调用点（jump_to_top / IPC @select）保留为"尽快发"，与兜底出口天然协同。
- `emit()` 内的 select 节流保留为第二道防线（时间戳维护职责不变）。

每帧成本：两次 HashMap 查找 + 选中实体的小字符串拼接（`get_target_strings` 现只取选中实体，无 marks 展开），可忽略。

## 3. 行为变化声明（唯一一处，且是修复目标）

| 场景 | 旧行为 | 新行为 |
| :-- | :-- | :-- |
| 快速导航（<200ms/次）停住 | 中间的和**最后的**选中都可能被吞，停住后无事件 | 中间的照旧节流，**最后的 ≤200ms 内补发** |
| 同 id 跨树切换 | 误吞 | 正常发出（键含树名） |
| 渲染字节 | —— | **逐位不变**（信号不参与渲染） |

基线闸门照常通过（7 场景 diff 空，新二进制实跑）：基线配置未绑定 select 信号，emit 全程无副作用。

## 4. 验证记录（沙箱）

`cargo build` 无 error；`cargo test` 36/36；基线 diff 空；补丁 3 hunks / 1 文件往返逐字节一致。

## 5. 用户机操作

```bash
cd ~/projects/mine/rust/stree
patch -p1 --dry-run < stree-2a-stepS2-signal-dedup.patch   # 应 1 个文件全过
patch -p1 < stree-2a-stepS2-signal-dedup.patch

./set.sh && cargo test            # 应 36/36
bash baseline_2a.sh /tmp/postS2 && diff -r docs/2a-baseline /tmp/postS2 && echo "★ 渲染不变"

# 冒烟（需要绑定了 select 信号的配置才有体感）：
# - 按住 j 连续导航后停住：外层脚本应收到"停住处"的选中（旧版会丢）
# - 200ms 内快速换选中再换回：最终值恰发一次
# - 同 id 跨树切换：两棵树各发一次
# - 不绑 select 信号：行为与改前一致（无事件、无报错、无性能差）
```

## 6. 下一步 S4 需要的文件（贴这些）

S4 = exec 上下文参数化（`{width}`/`{height}` 与视图 rect 尺寸的来源收口，rect 尺寸接 S6 的 per-sink context）。调用点普查已定位，请贴：

1. **src/app/mod.rs** — `build_exec_context` 定义（L749 附近）+ emit/refresh 两处调用
2. **src/app/data_loader.rs** — broadcast / init_views 两处调用（你刚贴过的版本即可，若有改动重贴）
3. **src/app/event_handler.rs** — 绑定命令路径 L365 调用
4. **src/app/overlay.rs** — **新出现的调用点（L186），之前没进过包，必须贴**
5. **src/exec/mod.rs** — `replace_placeholders_in_args` 签名与实现
6. **src/main.rs** — 两循环（若 per-sink 维度需要穿透则动它）

（runner.rs 已查证不构建上下文，不需要；config/mod.rs 的 split_args 若设计时用到我再单独要。）
