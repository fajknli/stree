# STEP P2 — per-sink 布局缓存 + 帧落盘去交织 + 布局旗标补漏

> 基线：用户 P1 后树（全部闸门通过）。沙箱本轮回收损坏已完整恢复（见 §1）。
> 验收：渲染输出逐字节不变（达成）；缓存命中路径输出恒等由基线证明。

## 1. 本轮事故与完整恢复（必须知晓）

回收把工作树削掉了 **Cargo.toml + 10 个源文件**（layout/、config/、search/、style/、tree/、signal.rs、ui/primitives.rs、ui/tree_view.rs、app/input.rs、app/statusbar.rs）+ scripts/baseline_2a.sh + work 下的三个备份源。
**恢复**：从 upload 里的全量源码包（1796873342002，沙箱创建当天收录）取回 10 文件——这些文件 2a 全程未被任何补丁触碰，包内字节即当前态；Cargo.toml 凭上轮完整读取原样重建；baseline_2a.sh 从 download 副本回归（用户机版：沙箱跑法 = `BIN=<debug/stree> XDG_RUNTIME_DIR=/tmp/stree-xdg bash baseline_2a.sh <out>`）。
**恢复验收**：构建 ✓ + 36/36 ✓ + **基线 7/7 场景与 P1 后基线逐字节一致**（恢复前态被证明与损坏前完全等价）。踩过的两个坑记录在案：工具环境自带 `XDG_RUNTIME_DIR=/run/user/1001` 而 dump 目录不存在时 FrameDump 静默停用（stderr 被脚本吞掉）；首场景冷启动 >1.2s 会误判 MISS（重跑即过）。

## 2. 缓存前提验证推翻初版方案（真 bug 先修）

核对发现 v1 的 `needs_relayout` 覆盖**有缺口**：`mark_all_dirty` 只填 dirty 集不置旗标；IPC `@layout-reset` 重建 layout_layers/清 overrides **不置旗标**；`trigger_reload` 只重跑 tree 命令（异步完成在 runner 置旗标 ✓）；`apply_layer_visibility` 已置旗标 ✓（L682）。
v1 无恙靠的是"每 tick 无条件预键重算"兜底；多投影时代 `render_all` 的 force_full 同样依赖旗标——**@layout-reset 后只能靠 diff 自愈、无 Clear**。故"旗标净→跳布局"的朴素缓存不成立，P2 改为：
1. **旗标补漏（真修复，独立成立）**：`@layout-reset` 显式置 `needs_relayout`；
2. **指纹缓存**：命中判定 = 旗标净 && 尺寸同 && `layout_fingerprint()` 同。指纹 = O(components+overrides) 内容哈希，覆盖 calc_all_rects 的全部内容型输入（overrides/auto_overrides）+ view_rects_info 成员面（组件键集/变体/is_loading 冻结位）；layout_layers 结构变更由补漏后的旗标覆盖（赋值点稀少，已穷举）。失效方向安全：误差只能是多余重算，不会假命中。

## 3. 手术（10 hunks / 4 文件 / 223 行）

- **app/mod.rs**：`Engine::layout_fingerprint()`（FNV-1a + 31 乘混；WindowSize 五变体各带 tag）；calc_all_rects 输入面审计记录在注释（layers/overrides/auto_overrides/dims）
- **app/data_loader.rs**：@layout-reset 置旗标（【P2 修复】）
- **main.rs**：`SinkLayoutCache { dims, fingerprint, rects, view_info }`（空态 dims=(0,0) 首跑必 miss）；`sink_layouts` BTreeMap 随 sink 生灭 + `void_layout` 独立一份；`daemon_sink_pass` 增参；命中→复用矩形集并跳过确定性管线，但 `update_view_rects` 仍每 tick 调用（滚动钳制 v1 语义原样）；指纹在**管线后**取稳态（precalculate 会重写 auto_overrides，否则永远打不中）；post-key 重算后同步缓存 rects+指纹（v1 post-key 只重算 rects 的语义原样）；断开/被踢清理缓存项
- **ui/mod.rs**：帧落盘只记录 sink 0（void/首投影）——多端 N 帧交织致回归 diff 无法对齐；其余端照常下发只是不进落盘。格式不变，与 2a 基线兼容

## 4. 验证记录（沙箱）

36/36；基线 7 场景（21 OK/DET，含双跑确定性）与恢复基线逐字节一致——**缓存命中路径的"跳过=同值"由字节级等价直接证明**；补丁 dry-run 通过且四文件往返逐字节一致。
多端性能路径（N 端脏 tick 仍各算各的，因为尺寸不同；净 tick 全部命中缓存）与 dump sink-0 语义需你机冒烟确认（§5）。

## 5. 用户机操作

```bash
cd ~/projects/mine/rust/stree
patch -p1 --dry-run < stree-2a-stepP2-layout-cache.patch   # 4 文件应全过
patch -p1 < stree-2a-stepP2-layout-cache.patch
./set.sh && cargo test          # 应 36/36
bash baseline_2a.sh /tmp/postP2 && diff -r docs/2a-baseline /tmp/postP2 && echo "★ 渲染不变"

# P2 冒烟（人工，3 分钟，接 P1 冒烟的双端状态）：
# 1) A/B 双端 attached：静置 10s，CPU 应近零（净 tick 全命中缓存 + 空转帧过滤）
# 2) A 里 IPC @layout-reset（stree update 或绑定触发）→ A/B 双端都应整屏重排
#    （旗标补漏生效；v1 在此只靠 diff 自愈）
# 3) 视图异步加载（长命令源）：加载中窗口高度冻结不闪，加载完成高度收敛（指纹捕捉 is_loading）
# 4) 拖拽分隔条（前台）→ 松手后布局正确（overrides 变更 → 指纹变 → 重算）
# 5) 回归记录：多端 attach 时 STREE_DUMP_FRAMES 只记 sink 0 的帧流（去交织语义）
```

## 6. P3 预告

P3 = window_rect_overrides / drag 态的 per-sink 化拍板（P1/P2 注释里三处"全局清语义 = P3 拍板点"）+ 多端同尺寸 dims 去重（脏 tick N 端共享一次布局）。改动面 main.rs / app/drag_surgery.rs / app/mod.rs。

## 7. 下次需要的文件

**无需新文件**——P3 改动面沙箱均已是 P2 后当前版，与你应用 P2 补丁后的树逐字节一致（往返已验证）。下次只贴：P2 三闸门输出 + §5 冒烟结果。
