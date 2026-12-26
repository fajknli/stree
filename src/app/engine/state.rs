// src/app/engine/state.rs
// ============================================================================
// 【Phase 1 解耦】per-sink 演示态存取（自 src/app/mod.rs 原样搬入）
// ----------------------------------------------------------------------------
// 职责边界：凡"滚动 / 视图矩形 / 选中覆盖 / 视图内容槽"的读写都收口在本文件。
// 这些状态随"观看者"（sink）走（S6/P7/P8/P10），与 Engine.components 里的
// 共享逻辑态（数据内容、展开态）严格正交。
//
// 纪律（沿用原 mod.rs 的注释约定）：
//   * 混合借用时先短借用 components 读逻辑态（total_lines 等），
//     再用 &mut self 辅助方法写 per-sink 演示态；
//   * 无记录时的默认值语义是契约的一部分：滚动无记录 = 0、矩形无记录 =
//     (0,0)、选中无覆盖 = 回退全局组件字段 —— 任何"顺手优化"都可能破坏
//     单投影时代的逐位等价，禁止在搬运 commit 里改行为。
//
// 本轮（Step 1）刻意不改字段结构：方法仍读写 self.active_sink /
// self.sink_view_states 两个 pub 字段。把它们收进 SinkStates 类型（收权）
// 安排在测试绿灯之后的 Step 2 —— 届时需要同步改写 data_loader / navigation /
// event_handler / metrics / main.rs 里 ~60 处直接字段访问，必须单独一个
// commit，出问题才能一键回滚。
// ============================================================================

use std::collections::HashMap;

use crate::app::engine::write::{ScrollAxis, ScrollIntent};
use crate::app::{Component, Engine};

impl Engine {
    // ================= 【S6】per-sink 演示态存取 =================
    // 纪律：凡视图矩形 / 选中覆盖 / 内容槽的读写都走下面的入口，按 active_sink 落到对应投影。
    // 滚动值的写入走动词代数（engine/write.rs 的 apply_scroll），本文件只留读取与整批归零。
    // 混合借用时先短借用 components 读逻辑态（total_lines 等），再用 &mut self 辅助方法写 context。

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

    // 阶段 2.1-a：读取零合并——无本端记录即 None，不再用 unwrap_or 伪装成 0（I2）
    pub fn tree_v_scroll_of(&self, name: &str) -> Option<usize> {
        self.sinks
            .get_active()
            .and_then(|p| p.tree_v_scroll.get(name))
            .copied()
    }

    pub fn view_scroll_of(&self, name: &str) -> Option<usize> {
        self.sinks
            .get_active()
            .and_then(|p| p.view_scroll.get(name))
            .copied()
    }

    /// 【修复】导航期读 View 的"真实内容行数"：优先本端槽（ViewSlot，渲染期才换入草稿区的
    /// 那份真内容），无槽才回退 ViewState.content（草稿区，通常是 Empty）。
    /// 为什么需要：view_scroll 是 per-sink 演示态，但 total_lines() 读的是渲染后已被换回
    /// Empty 的草稿字段 → total 恒=1 → clamp(total-rect_h)≤0 → 滚轮/j-k 全滚不动。
    /// 与 precalculate_auto_sizes 的 view_slot_of 读法同口径。
    pub fn view_content_lines(&self, name: &str) -> usize {
        if let Some(slot) = self.view_slot_of(self.sinks.active, name) {
            match &slot.content {
                crate::app::view::ViewContent::Text(t) => return t.lines().count(),
                crate::app::view::ViewContent::Graphic(_) => return 1,
                // 【Pixels】与 total_lines 同口径：填充窗格，不参与滚动
                crate::app::view::ViewContent::Pixels { .. } => return 1,
                crate::app::view::ViewContent::Empty => { /* 落到下方回退 */ }
            }
        }
        // 回退：渲染帧内（草稿区正持真内容）或极端无槽情形
        match self.components.get(name) {
            Some(Component::View(v)) => v.total_lines(),
            _ => 0,
        }
    }

    /// 指定 View 在当前活动投影下的最近布局矩形 (width, height)（无记录 = (0,0)）
    pub fn view_rect_of(&self, name: &str) -> Option<(u16, u16)> {
        self.sinks
            .get_active()
            .and_then(|p| p.view_rect.get(name))
            .copied()
    }

    /// 【P10】指定端的视图内容槽读取。本端无槽时回退前台（sink 0）槽 ——
    /// 新接入端立即看到前台已加载内容；本端首刷（写入自己的槽）后完全独立。
    pub fn view_slot_of(&self, sink: u64, view: &str) -> Option<&crate::app::view::ViewSlot> {
        if let Some(p) = self.sinks.states.get(&sink) {
            if let Some(s) = p.view_data.get(view) {
                return Some(s);
            }
        }
        if sink != 0 {
            if let Some(p) = self.sinks.states.get(&0) {
                return p.view_data.get(view);
            }
        }
        None
    }

    /// 【P10】渲染期水合：把本端各视图槽整体换出成草稿表（槽位清为默认，内容零拷贝移动），
    /// 交 ui::render_all 与共享草稿字段 swap —— 渲染管线照旧读写共享字段，帧尾 stash 回槽。
    /// 本端缺槽时懒种子：复制前台槽（一次性内容 clone，child_pid 换新 Arc）。
    pub fn hydrate_view_scratch(&mut self) -> HashMap<String, crate::app::view::ViewSlot> {
        let sid = self.sinks.active;
        let names: Vec<String> = self
            .components
            .iter()
            .filter(|(_, c)| matches!(c, Component::View(_)))
            .map(|(n, _)| n.clone())
            .collect();
        let mut out = HashMap::new();
        for name in names {
            let need_seed = sid != 0
                && self
                    .sinks
                    .states
                    .get(&sid)
                    .map(|p| !p.view_data.contains_key(&name))
                    .unwrap_or(true);
            if need_seed {
                if let Some(src) = self
                    .sinks
                    .states
                    .get(&0)
                    .and_then(|p| p.view_data.get(&name))
                {
                    let seeded = src.seed_clone();
                    self.sinks
                        .states
                        .entry(sid)
                        .or_default()
                        .view_data
                        .insert(name.clone(), seeded);
                }
            }
            let slot = self
                .sinks
                .states
                .entry(sid)
                .or_default()
                .view_data
                .entry(name.clone())
                .or_default();
            let mut s = crate::app::view::ViewSlot::default();
            std::mem::swap(slot, &mut s);
            out.insert(name, s);
        }
        out
    }

    /// 【P10】渲染尾换回：草稿表写回本端槽（与 hydrate 严格成对，渲染体提前返回也要执行，
    /// 由 ui::render_all 的包裹层保证）。
    pub fn stash_view_scratch(&mut self, mut scratch: HashMap<String, crate::app::view::ViewSlot>) {
        let sid = self.sinks.active;
        for (name, mut s) in scratch.drain() {
            let slot = self
                .sinks
                .states
                .entry(sid)
                .or_default()
                .view_data
                .entry(name)
                .or_default();
            std::mem::swap(slot, &mut s);
        }
    }

    /// 【P10】仅本端滚动归零：per-sink 内容下，内容变更只发生在操作端槽，
    /// 无需像共享内容时代那样全投影清零。
    pub fn reset_view_scroll_active(&mut self, name: &str) {
        let sid = self.sinks.active;
        if let Some(p) = self.sinks.states.get_mut(&sid) {
            p.view_scroll.insert(name.to_string(), 0);
            p.view_h_scroll.insert(name.to_string(), 0);
        }
    }

    /// 【S4】exec 上下文 {width}/{height} 解析唯一入口。
    /// v1 契约（保持不变）：
    /// - `Some(view)`：活动 sink 下该视图的 rect 尺寸（走 view_rect_of）——视图命令模板路径
    ///   （init_views/broadcast 因 iter_mut 可变借用预取整表，同语义，见 data_loader 注释）；
    /// - `None`：终端尺寸——事件/键绑定路径（emit / blur / 键绑定 / overlay 提交）。
    /// Phase 2 多投影：把 None 分支换成"事件所属 sink 的可视尺寸"，只改此函数，6 个调用点不动。
    pub fn resolve_exec_dims(
        &self,
        view: Option<&str>,
        term_width: u16,
        term_height: u16,
    ) -> (String, String) {
        match view {
            Some(name) => {
                let (w, h) = self.view_rect_of(name).unwrap_or((0, 0));
                (w.to_string(), h.to_string())
            }
            None => (term_width.to_string(), term_height.to_string()),
        }
    }

    // 滚动值的写入已收归动词代数（engine/write.rs 的 apply_scroll）：事件路径按事件
    // origin 端写，渲染前的滚动重算按当前活动端写（recalc_tree_scroll）。这里不再
    // 提供按「当前活动端」写滚动的 setter。
    //
    // 仍在本文件直接写滚动槽的只有两类，都不是「某个端的意图」：
    //   * 内容变更后的整批归零（reset_view_scroll_active / _all、reset_view_h_scroll_all）；
    //   * 派生修正（update_view_rects 按本端槽内容钳制）。

    // 阶段 2.1-a：同 tree_v_scroll_of，读取零合并——无本端记录即 None（I2）
    pub fn tree_h_scroll_of(&self, name: &str) -> Option<usize> {
        self.sinks
            .get_active()
            .and_then(|p| p.tree_h_scroll.get(name))
            .copied()
    }

    pub fn view_h_scroll_of(&self, name: &str) -> Option<usize> {
        self.sinks
            .get_active()
            .and_then(|p| p.view_h_scroll.get(name))
            .copied()
    }

    /// 【P8】内容变更 → 所有投影该 View 的 h_scroll 归零（与 reset_view_scroll_all 同语义）。
    /// 组件字段同步清零保持旧全局层语义（@metrics 兼容），投影态以本函数为准。
    pub fn reset_view_h_scroll_all(&mut self, name: &str) {
        for p in self.sinks.states.values_mut() {
            p.view_h_scroll.insert(name.to_string(), 0);
        }
    }

    /// 【P8】指定 Tree 在当前活动投影下的生效选中 = 本端覆盖 || 全局组件字段。
    /// 返回 (选中 id, idx) 双值：Bug #12 契约下 idx 与 id 同存（不可见选中时 idx 原地不动，
    /// 供后续 move_up/down 从原地继续走）。渲染高亮、导航与数据操作统一读这里。
    pub fn tree_selection_of(&self, name: &str) -> (Option<String>, usize) {
        if let Some(p) = self.sinks.states.get(&self.sinks.active) {
            if let Some(ov) = p.tree_selected.get(name) {
                let idx = p.tree_selected_idx.get(name).copied().unwrap_or(0);
                return (ov.clone(), idx);
            }
        }
        match self.components.get(name) {
            Some(Component::Tree(t)) => (t.selected_id.clone(), t.selected_idx),
            _ => (None, 0),
        }
    }

    /// 选中覆盖层的写入已收归动词代数（engine/write.rs 的 apply_selection）；
    /// 这里不再提供按「当前活动端」写选中的 setter。
    ///
    /// 【P8】清该 Tree 的全端选中覆盖，使其重新跟随全局字段。
    /// 动词代数里没有对应的原语（目标态里每端都有自己的一份选中，不存在「跟随」），
    /// 目前只供特征测试使用。
    pub fn reset_tree_selection_all(&mut self, name: &str) {
        for p in self.sinks.states.values_mut() {
            p.tree_selected.remove(name);
            p.tree_selected_idx.remove(name);
        }
    }

    // 数据更新后的全端选中重校验已收归动词代数：SelectionIntent::Revalidate，
    // 由事务 apply_data_update 编排（engine/transactions.rs）。

    /// 【S6】内容变更（reload / IPC 注入 / 异步回填）→ 所有投影的该 View 滚动归零。
    /// 旧行为即"唯一存储清零"；多投影下内容是共享逻辑态，任何投影看到新内容时
    /// 旧滚动位置都不再有意义，故全部归零（单投影下与旧行为逐位一致）。
    pub fn reset_view_scroll_all(&mut self, name: &str) {
        for p in self.sinks.states.values_mut() {
            p.view_scroll.insert(name.to_string(), 0);
        }
    }

    /// 【S3】按当前布局矩形重算指定 Tree 的 v_scroll（保证选中项可见）。
    /// 渲染只读 v_scroll，回写统一收口到这里；calc_scroll_offset 幂等，重复调无害。
    /// 【S6】基准与回写都走当前活动投影的 context（原 t.v_scroll 字段）。
    pub fn recalc_tree_scroll(
        &mut self,
        tree_name: &str,
        all_rects: &[(
            crate::layout::WindowRect,
            String,
            crate::layout::BorderStyle,
            usize,
        )],
    ) {
        let Some((rect, _, border, _)) = all_rects.iter().find(|(_, n, _, _)| n == tree_name)
        else {
            return;
        };
        let (_, content_h) = crate::layout::content_size(rect, *border);
        let max_rows = content_h as usize;
        let old_v = self.tree_v_scroll_of(tree_name);
        // 【P8】基准行取本端生效选中（原读 t.selected_idx 全局字段）
        let (_, sel_idx) = self.tree_selection_of(tree_name);
        let new_v = match self.components.get(tree_name) {
            Some(Component::Tree(t)) => Some(crate::ui::calc_scroll_offset(
                sel_idx,
                t.visible_ids.len(),
                max_rows,
                old_v.unwrap_or(0),
            )),
            _ => None,
        };
        if let Some(nv) = new_v {
            // 基准与回写是同一个端（当前活动投影），经动词代数的 Write 落槽。
            self.apply_scroll(ScrollIntent::Write {
                sink: self.sinks.active,
                target: tree_name.to_string(),
                axis: ScrollAxis::TreeV,
                position: nv,
            });
        }
    }

    /// 【S3】重算 all_rects 里所有可见 Tree 的 v_scroll（主循环渲染前统一调用）。
    /// 老行为是渲染期对每个可见 Tree 逐个回写（含非焦点 Tree 的 resize/数据更新自愈）；
    /// S3 渲染只读后，由这里在渲染前做等价替代。幂等：与事件路径的重算重复调无害。
    pub fn recalc_all_tree_scrolls(
        &mut self,
        all_rects: &[(
            crate::layout::WindowRect,
            String,
            crate::layout::BorderStyle,
            usize,
        )],
    ) {
        let tree_names: Vec<String> = all_rects
            .iter()
            .map(|(_, n, _, _)| n.clone())
            .filter(|n| matches!(self.components.get(n), Some(Component::Tree(_))))
            .collect();
        for name in tree_names {
            self.recalc_tree_scroll(&name, all_rects);
        }
    }

    pub fn update_view_rects(&mut self, view_rects: HashMap<String, (usize, u16, u16)>) {
        // 【S6】矩形尺寸与滚动钳制都是 per-sink 演示态。
        // 【修复】钳制上限改用本端槽真实行数：原 v.max_offset_for 读草稿区，帧外恒 Empty
        // → max_off=0 → 每帧把导航刚设的滚动清零（与导航 clamp 同源的第 6 处病灶）。
        // 借用注意：view_content_lines 是 &self 全引擎方法，须在 pvs 可变借用前调用；
        // 顺手去掉无谓的 get_mut（本函数只读组件变体，不写组件）。
        for (name, (max_rows, width, height)) in view_rects {
            if !matches!(self.components.get(&name), Some(Component::View(_))) {
                continue;
            }
            let max_off = self.view_content_lines(&name).saturating_sub(max_rows);
            let pvs = self.sinks.active_pvs_mut();
            let cur = pvs.view_scroll.get(&name).copied().unwrap_or(0);
            if cur > max_off {
                pvs.view_scroll.insert(name.clone(), max_off);
            }
            pvs.view_rect.insert(name, (width, height));
        }
    }
}
