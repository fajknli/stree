// src/app/engine/state.rs
// ============================================================================
// 【Phase 1 解耦】per-sink 演示态存取（自 src/app/mod.rs 原样搬入）
// ----------------------------------------------------------------------------
// 职责边界：凡"滚动 / 视图矩形 / 选中覆盖 / 视图内容槽"的读写都收口在本文件。
// 这些状态随"观看者"（sink）走（S6/P7/P8/P10），与 Engine.components 里的
// 共享逻辑态（数据内容、展开态）严格正交。
//
// 纪律：
//   * 混合借用时先短借用 components 读逻辑态（total_lines 等），
//     再用 &mut self 辅助方法写 per-sink 演示态；
//   * 【阶段 2-2 / I2】读取一律带端参数、零合并：本端无记录就是零值（滚动 0、
//     矩形 (0,0)、空选），不回退全局字段、蓝本种子或别的端 —— 那些值由 seed_projection
//     在端创建时一次性播入本端。共享逻辑态里的"展开态"也已成历史（2-1 迁入每端投影）。
//
// 历史：Step 1 搬运时方法仍读写 self.active_sink / self.sink_view_states 两个 pub 字段，
// Step 2 把它们收进 SinkStates 类型；阶段 2-2 把全部读取改成显式带端。
// ============================================================================

use crate::app::{Component, Engine};
use std::collections::HashMap;

impl Engine {
    // ================= per-sink 演示态存取 =================
    // 【阶段 2-2 / I2】读取一律显式带端（sink = 这次读取为谁而读：事件路径 = 事件 origin，
    // 渲染路径 = 正在渲染的端），不再读共享游标 sinks.active；也不再合并别的来源
    // （原回退：焦点 → 全局 focus.current、选中 → 蓝本种子、视图槽 → sink 0 的槽）。
    // 端在创建时播种完整（write.rs 的 seed_projection），所以「本端无记录」只可能是
    // 未播种的端（写路径兜底播种之前的瞬间 / 测试夹具）—— 读取器对此给零值而不建条目：
    // 读取无副作用。

    /// 【P12a / I8】事件 origin 端的 client_key（attach HELLO 登记；前台/void/旧客户端 → None）。
    /// 静默绑定脚本与信号绑定据此决定持久状态与 IPC 推送落在哪个 per-sink 分区。
    /// 来源端由调用方以参数传入（事件 origin 参数链），不读任何共享游标。
    /// 不能以端号 == 0 短路返回 None：daemon 的首个 attach 客户端恰好继承 void 的
    /// sink_id=0（P1 设计，演示态无缝续用）——判据是 sink_client_keys 有没有该端条目
    /// （前台引擎恒空表），而非端号是否为 0。
    pub fn client_key_of_sink(&self, sink: u64) -> Option<&str> {
        self.sink_client_keys.get(&sink).map(|s| s.as_str())
    }

    /// 【P12a】client_key_of_sink 的环境变量形态：[("STREE_CLIENT_KEY", key)] 或空。
    /// 空 = 不注入任何新变量，Command 环境（含子进程继承面）与 P11 及之前逐位一致。
    pub fn client_key_env_of(&self, sink: u64) -> Vec<(&'static str, String)> {
        self.client_key_of_sink(sink)
            .map(|k| vec![("STREE_CLIENT_KEY", k.to_string())])
            .unwrap_or_default()
    }

    /// 本端 Tree 的竖向滚动位置（无记录 = 0）。
    pub fn tree_v_scroll_of(&self, sink: u64, name: &str) -> usize {
        self.sinks
            .get(sink)
            .and_then(|p| p.tree_v_scroll.get(name))
            .copied()
            .unwrap_or(0)
    }

    /// 本端 View 的竖向滚动位置（无记录 = 0）。
    pub fn view_scroll_of(&self, sink: u64, name: &str) -> usize {
        self.sinks
            .get(sink)
            .and_then(|p| p.view_scroll.get(name))
            .copied()
            .unwrap_or(0)
    }

    /// 导航期读 View 的"真实内容行数"：本端槽（ViewSlot）里内容的行数。
    /// 为什么需要槽：view_scroll 是 per-sink 演示态，行数必须按该端自己的内容算，
    /// 否则 clamp 上限与真实内容脱节（滚轮/j-k 滚不动）。
    pub fn view_content_lines(&self, sink: u64, name: &str) -> usize {
        self.view_slot_of(sink, name)
            .map(|s| s.total_lines())
            .unwrap_or(0)
    }

    /// 本端指定 View 的最近布局矩形 (width, height)（无记录 = (0,0)）
    pub fn view_rect_of(&self, sink: u64, name: &str) -> (u16, u16) {
        self.sinks
            .get(sink)
            .and_then(|p| p.view_rect.get(name))
            .copied()
            .unwrap_or((0, 0))
    }

    /// 【P10】本端的视图内容槽（content/cached_id/loading/图形脏标/PID 随端独立）。
    /// 【阶段 2-2】只读本端槽：新端的槽在创建时从 sink 0 复制（seed_projection），
    /// 读取不再回退 sink 0。
    pub fn view_slot_of(&self, sink: u64, view: &str) -> Option<&crate::app::view::ViewSlot> {
        self.sinks
            .get(sink)
            .and_then(|p| p.view_data.get(view))
    }

    /// 【S4】exec 上下文 {width}/{height} 解析唯一入口。
    /// v1 契约（保持不变）：
    /// - `Some(view)`：sink 端下该视图的 rect 尺寸（走 view_rect_of）——视图命令模板路径
    ///   （init_views/broadcast 因 iter_mut 可变借用预取整表，同语义，见 data_loader 注释）；
    /// - `None`：终端尺寸——事件/键绑定路径（emit / blur / 键绑定 / overlay 提交）。
    pub fn resolve_exec_dims(
        &self,
        sink: u64,
        view: Option<&str>,
        term_width: u16,
        term_height: u16,
    ) -> (String, String) {
        match view {
            Some(name) => {
                let (w, h) = self.view_rect_of(sink, name);
                (w.to_string(), h.to_string())
            }
            None => (term_width.to_string(), term_height.to_string()),
        }
    }

    /// 本端 Tree 的横向滚动位置（无记录 = 0）。
    pub fn tree_h_scroll_of(&self, sink: u64, name: &str) -> usize {
        self.sinks
            .get(sink)
            .and_then(|p| p.tree_h_scroll.get(name))
            .copied()
            .unwrap_or(0)
    }

    /// 本端 View 的横向滚动位置（无记录 = 0）。
    pub fn view_h_scroll_of(&self, sink: u64, name: &str) -> usize {
        self.sinks
            .get(sink)
            .and_then(|p| p.view_h_scroll.get(name))
            .copied()
            .unwrap_or(0)
    }

    /// 【P8】sink 端指定 Tree 的生效选中 = 本端选中覆盖层 (选中 id, idx)。
    /// 【阶段 2-2】只读本端覆盖层：新端的覆盖层在创建时由蓝本种子播入（seed_projection），
    /// 此后只经动词代数改写；读取不再回退蓝本种子。
    /// Bug #12 契约下 idx 与 id 同存（不可见选中时 idx 原地不动，供后续 move_up/down 从原地继续走）。
    /// 渲染高亮、导航与数据操作统一读这里。端无记录 = (None, 0)。
    pub fn tree_selection_of(&self, sink: u64, name: &str) -> (Option<String>, usize) {
        match self.sinks.get(sink) {
            Some(p) if p.tree_selected.contains_key(name) => (
                p.tree_selected.get(name).cloned().flatten(),
                p.tree_selected_idx.get(name).copied().unwrap_or(0),
            ),
            _ => (None, 0),
        }
    }

    /// 布局结果写入 sink 端的矩形表（View 与 Tree 窗口都记：View 用于滚动钳制与 {width}/{height}，
    /// Tree 用于选中跟随滚动），并把该端 View 的滚动钳到新的内容上限内。
    /// 【I3 / C14】Tree 的视口高度变化（首次布局 / resize）时补做一次选中跟随 —— 这是布局
    /// 步骤，不再是渲染前的全体重算。
    pub fn update_view_rects(&mut self, sink: u64, view_rects: HashMap<String, (usize, u16, u16)>) {
        // 【阶段 3-4】未播种的端不在这里凭空得到一份投影：端的投影只能由 seed_projection 构造
        // （否则 ensure_projection_seeded 的 contains_key 判断会把它当作「已播种」而跳过）。
        if !self.sinks.contains_key(sink) {
            return;
        }
        // 【S6】矩形尺寸与滚动钳制都是 per-sink 演示态。
        // 【修复】钳制上限改用本端槽真实行数：原 v.max_offset_for 读草稿区，帧外恒 Empty
        // → max_off=0 → 每帧把导航刚设的滚动清零（与导航 clamp 同源的第 6 处病灶）。
        // 借用注意：view_content_lines 是 &self 全引擎方法，须在 pvs 可变借用前调用。
        let mut follow: Vec<String> = Vec::new();
        for (name, (max_rows, width, height)) in view_rects {
            match self.components.get(&name) {
                Some(Component::View(_)) => {
                    let max_off = self.view_content_lines(sink, &name).saturating_sub(max_rows);
                    self.clamp_view_scroll(sink, &name, max_off);
                }
                Some(Component::Tree(_)) => {
                    let old = self
                        .sinks
                        .get(sink)
                        .and_then(|p| p.view_rect.get(&name))
                        .map(|(_, h)| *h);
                    if old != Some(height) {
                        follow.push(name.clone());
                    }
                }
                _ => continue,
            }
            self.sinks
                .rects_mut(sink)
                .expect("上方已确认本端已播种")
                .insert(name, (width, height));
        }
        for name in follow {
            self.follow_selection_after_layout(sink, &name);
        }
    }
}
