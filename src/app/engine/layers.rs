// src/app/engine/layers.rs
// ============================================================================
// 【Phase 1 解耦】图层显隐与焦点恢复（自 src/app/mod.rs 原样搬入）
// ----------------------------------------------------------------------------
// 职责边界：toggle/set_layout_visible 是 @layout-show / @layout-hide / 内部指令
// 的唯一入口；apply_layer_visibility 是它们共用的"应用半边"，内含三层焦点
// 恢复策略（overlay_return_focus → focus_history → 主树）。
//
// 焦点恢复的历史包袱（focus-fix / P9 注释是 bug 考古，勿删勿改）：
//   * 开层前记本端生效焦点，关层时优先恢复它 —— 否则走全局 history 会回到
//     TAB 之前的陈旧窗口（"书签弹窗关掉后焦点自动跳回 A 窗格"的根因）；
//   * 恢复一律走 set_focus（operator 级结构变更），直写全局字段会留下各端
//     覆盖层（恢复后本端还盯着旧窗）。
//
// 借用注意（E0502 注释保留）：effective_focused_view 借整个 self，必须先于
// &mut layout_layers 的借用计算，否则撞借用冲突 —— 这是原文件的修复痕迹，
// 搬运时保持先后顺序。
// ============================================================================

use crate::app::{Engine, Focus};
use crate::layout;

impl Engine {
    // 【新增】提取的统一图层应用逻辑
    /// 【可见性说明】原私有 fn；标 `pub(in crate::app)` 保守兼容 app 树内调用。
    pub(in crate::app) fn apply_layer_visibility(&mut self, layer_idx: usize, visible: bool) {
        // 【focus-fix】先取本端生效焦点再借 layout_layers: 方法调用借的是整个 self,
        // 压在 &mut layer 借用期间会撞 E0502, 故提前到借用前计算
        let prev_focus = self.effective_focused_view();
        let layer = &mut self.layout_layers[layer_idx];
        if layer.visible == visible { return; }
        layer.visible = visible;

        if visible {
            // 【focus-fix】开层前记下本端生效焦点, 关层时回到它 —— 否则走全局历史,
            // 恢复到 TAB 之前的陈旧窗口 ("书签弹窗关掉后焦点自动跳回 A 窗格"的根因)
            if let Some(f) = prev_focus {
                self.overlay_return_focus.insert(self.sinks.active, f);
            }
            if let Some(win_name) = Self::get_first_window_name(&layer.root) {
                self.set_focus(&win_name);
            }
        } else {
            if let Focus::Component(curr_name) = &self.focus.current.clone() {
                let layer_contains_curr = Self::layout_contains_window(&self.layout_layers[layer_idx], curr_name);
                if layer_contains_curr {
                    let mut restored = false;
                    // 【focus-fix】优先恢复本端开层前的生效焦点 (仍可见才恢复);
                    // 全局 focus_history 是 operator 层的, TAB 只写本端覆盖层,
                    // 从它弹出来的是 TAB 之前的旧窗口。
                    if let Some(prev) = self.overlay_return_focus.remove(&self.sinks.active) {
                        let still_visible = self.layout_layers.iter().any(|l| l.visible && Self::layout_contains_window(l, &prev));
                        if still_visible {
                            // 与下方同款走 set_focus: operator 级恢复, 清本端覆盖层
                            self.set_focus(&prev);
                            restored = true;
                        }
                    }
                    if !restored {
                        while let Some(prev_name) = self.focus_history.pop() {
                            let is_visible = self.layout_layers.iter().any(|l| l.visible && Self::layout_contains_window(l, &prev_name));
                            if is_visible {
                                // 【P9】走 set_focus（与 783/801 同款）：恢复属 operator 级结构变更，
                                // 直写全局字段会留下各端覆盖层（恢复后本端还盯着旧窗）
                                self.set_focus(&prev_name);
                                restored = true;
                                break;
                            }
                        }
                        if !restored {
                            if let Some(main_tree) = self.focus.main_tree_name.clone() {
                                self.set_focus(&main_tree);
                            }
                        }
                    }
                }
            }
        }

        self.mark_all_dirty();
        self.needs_relayout = true;
    }

    pub fn toggle_layout_visible(&mut self, name: &str) {
        let mut found_idx = None;
        for (i, layer) in self.layout_layers.iter().enumerate() {
            if Self::layout_contains_window(layer, name) {
                found_idx = Some(i);
                break;
            }
        }
        if found_idx.is_none() {
            if let Ok(idx) = name.parse::<usize>() {
                if idx < self.layout_layers.len() { found_idx = Some(idx); }
            }
        }
        if let Some(idx) = found_idx {
            let visible = !self.layout_layers[idx].visible;
            self.apply_layer_visibility(idx, visible);
        }
    }

    pub fn set_layout_visible(&mut self, name: &str, visible: bool) {
        let mut found_idx = None;
        for (i, layer) in self.layout_layers.iter().enumerate() {
            if Self::layout_contains_window(layer, name) {
                found_idx = Some(i);
                break;
            }
        }
        if found_idx.is_none() {
            if let Ok(idx) = name.parse::<usize>() {
                if idx < self.layout_layers.len() { found_idx = Some(idx); }
            }
        }
        if let Some(idx) = found_idx {
            self.apply_layer_visibility(idx, visible);
        }
    }

    pub fn layout_contains_window(layer: &layout::LayoutLayer, name: &str) -> bool {
        fn check_node(node: &layout::LayoutNode, name: &str) -> bool {
            match node {
                layout::LayoutNode::Window { name: n, .. } => n == name,
                layout::LayoutNode::Container { children, .. } => {
                    children.iter().any(|c| check_node(c, name))
                }
            }
        }
        check_node(&layer.root, name)
    }

    // 【新增】获取图层中的第一个窗口名称，用于自动获取焦点
    /// 【可见性说明】原私有 fn；标 `pub(in crate::app)` 保守兼容 app 树内调用。
    pub(in crate::app) fn get_first_window_name(node: &layout::LayoutNode) -> Option<String> {
        match node {
            layout::LayoutNode::Window { name, .. } => Some(name.clone()),
            layout::LayoutNode::Container { children, .. } => {
                for c in children {
                    if let Some(n) = Self::get_first_window_name(c) {
                        return Some(n);
                    }
                }
                None
            }
        }
    }
}
