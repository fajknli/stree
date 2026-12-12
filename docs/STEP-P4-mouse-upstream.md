# STEP P4 — 多端鼠标上行：drag 归属 + dims 戳门控落地（Phase 2 收口）

> 基线：P3 后树。改动 **8 文件 / 34 hunks / 448 行**（attach.rs / main.rs / app{mod,event_handler,drag_surgery,data_loader}.rs / layout{mod,parser}.rs）。

## 1. 三机制

**① 协议 type 4 = Mouse**（attach.rs）：`[type][kind u8][btn u8][col u16 LE][row u16 LE]` 7 字节定长；只上行 Down/Drag/Up/垂直滚轮，**Moved 纯悬停不上行**（daemon 无 hover 态，转发只会灌爆 socket）；畸形 kind/btn 丢弃整条自愈（同 decode_key 加固思路）。客户端 EnableMouseCapture（tmux 同款语义：选区让位），所有退出路径无条件 Disable。daemon 收到后重建 crossterm 事件，走前台同款 `handle_mouse_event` 分发。

**② dims 戳门控**（P3 拍板 1 落地，比预告多拦一颗雷）：
- `window_rect_overrides_dims: (u16,u16)`：拖拽几何（overrides **+ layer.runtime_rect_override 画布锚点**）只对"戳过的端尺寸"生效；异端 calc 忽略，按已提交百分比在自身真实画布重排 = 拖拽中他端显示上次提交布局。
- **潜伏雷 1**：runtime_rect_override 是全局层状态，calc 直消 —— P2 时代被"daemon 无鼠标"掩盖。P4 给 `calc_window_rects` 加 `use_runtime_rect: bool` 门控（parser 测试传 true）。
- 戳生命周期：drag 写入即盖戳（process_drag_frame/handle_drag_motion **入口**置位——戳必须先于帧内 3 处 calc_all_rects）；**拖拽收尾保留戳**（浮窗画布锚点仍对本端有效，v1 语义）；resize（只清本端旧尺寸戳项）/@layout-reset/归属端断开才复位 (0,0)。
- 指纹与 calc 同门控：他端拖拽中的几何注入**不失效本端 P2 缓存**（本端零重算）。
- **附带修复**：前台 resize 后浮窗锚点随新尺寸失效按百分比重排（v1 潜伏 bug：旧绝对画布跨 resize 残留）。基线无拖拽 → 不受扰，逐字节不变已证。

**③ drag 归属**：`DragState.owner_sid: Option<u64>`（前台恒 None，零改动）；daemon 首个 Down 落地 = 归属端；拖拽中他端鼠标整帧丢弃（防积压）；**归属端断开 → drag 中止 + 清几何 + 全端重排**（状态滞留会锁死他端鼠标通道）。
- **潜伏雷 2**：`force_recalculate_percentages` 改层百分比但不置 `needs_relayout`，违反 P2 "层变更必置旗标"不变量 → 收尾后他端缓存吃到陈旧布局。补 `self.needs_relayout = true`（收尾一帧 force_full，正确性优先）。

## 2. 验证记录（沙箱）

构建净 + **36/36**；基线 7 场景 **P3后 vs P4后逐字节一致**（新二进制核对时间戳）；补丁 dry-run exit 0 + 往返 **8/8 文件逐字节一致**。
**教训在案**：cargo registry 随沙箱回收损坏（本 session 第 3 次），构建失败后跑旧二进制会让基线"假通过"——闸门三件套必须核对二进制时间戳。修法：`rm -rf cargo/registry && cargo fetch`。

## 3. 用户机操作 + 冒烟

```bash
cd ~/projects/mine/rust/stree
patch -p1 --dry-run < stree-2a-stepP4-mouse-upstream.patch   # 8 文件应全过
patch -p1 < stree-2a-stepP4-mouse-upstream.patch
./set.sh && cargo test          # 应 36/36
bash baseline_2a.sh /tmp/postP4 && diff -r docs/2a-baseline /tmp/postP4 && echo "★ 渲染不变"

# P4 冒烟（人工，5 分钟）：
# 1) 前台回归：拖拽浮窗/分隔条 → v1 行为不变；拖拽后 resize → 按百分比重排（新修复）
# 2) A/B 双端异尺寸 attached：A 拖分隔条 → A 实时变、B 保持提交布局；A 松手 → 两端收敛一致
# 3) A 拖拽中 B 动鼠标 → 无效果；A 拖拽中 Ctrl-Q 断开 → drag 中止、B 恢复正常可拖
# 4) 滚轮：两端各滚各视图（互不串）
# 5) @layout-reset：两端全部重排
```

注记：attach 客户端启用鼠标捕获（选区让位，tmux 同款）；`--no-mouse` 下 daemon 不处理鼠标（引擎门已有）；客户端 20ms 单事件排水 → 拖拽约 50Hz，够顺滑，批量排水留作可选优化。

## 3b. P4b 热修 — tiled 边拖拽死锁（用户机冒烟发现：点击/树选中/浮窗拖拽通，tile 边拖不动）

**根因 = P2 缓存门控吃掉 drag 推进（main.rs:778 把 `process_drag_frame` 关在 `if !cache_ok` 块内）**。链条：tiled 拖拽首动只写 `drag.last_col/last_row`（`handle_drag_motion` 的 ResizeEdge 分支**不写** overrides——直写 overrides 的只有 ResizeFloating 分支）→ 坐标不进指纹 → 缓存命中 → 推进被跳过 → overrides 永不写 → fp 永不变 → 推进永不跑。**互为前提死锁**。三个用户症状全部对上：点击/树选中通（走 all_rects 直查）、浮窗拖拽通（motion 直写 overrides → fp 变 → 缓存 miss → 推进跑）、tile 边拖死（唯一走推进的路径）。前台无缓存（L305 每帧无条件推进）所以不受困——P2 的"跳过确定性管线（…drag 输出恒等）"注释对稳态为真、对拖拽态为假，P4 之前 daemon 无鼠标拖拽，此雷不可见。

**修法（4 hunks / 44 行，全 main.rs）**：`process_drag_frame` 移出缓存块，在 `all_rects` 取出后每 tick 无条件调用（与前台 L305 对齐）；无 drag 时空转（入口 `resize_target` 守卫），稳态缓存不受扰；两处"输出恒等"注释同步纠正。drag 期间 fp 必变（推进写 overrides）→ 每 tick 重算 = 前台同款节奏；收尾 needs_relayout → 全端收敛。

**闸门**：构建净 + 36/36；基线 7/7 双跑一致且与 P3 参考逐字节不变（稳态空转不扰缓存）；补丁 dry-run + 往返逐字节一致。
**环境教训在案**：沙箱回收清 `/tmp` → `baseline_2a.sh` 不自建 `$XDG_RUNTIME_DIR` → 全 MISS 假警报（dump 落不了盘，非代码回归）。脚本已依赖外部建目录，跑前 `mkdir -p ${XDG_RUNTIME_DIR:-/run/user/$(id -u)}`。

## 4. Phase 2 收口

P0 attach 骨架 / P1 多投影 / P2 指纹缓存 / P3 拍板分桶 / P4 鼠标上行——**Phase 2 计划项全部落地**。后续可选清单（不排期）：hover/Moved 上行（需 per-sink hover 态）、客户端事件批量排水、STREE_GRAPHIC 投影端调色按端主题化。

## 5. 下次

**无需新文件**。P4b 补丁打在"已应用 P4"的树上（`patch -p1 --dry-run` 应报 1 文件 4 hunks）。贴：P4b 三闸门输出 + §3 冒烟 5 项（重点 2/3：A 拖 tile 边 A 实时变、B 保持提交布局、松手两端收敛；A 拖拽中 Ctrl-Q → B 恢复可拖）。若 tile 边拖拽仍不动，再附：终端类型、单端还是双端、浮窗拖拽是否正常。
