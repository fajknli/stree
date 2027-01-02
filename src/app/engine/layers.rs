// src/app/engine/layers.rs
// ============================================================================
// 【Phase 1 解耦】图层显隐与焦点恢复（自 src/app/mod.rs 原样搬入）
// 【Phase 2】layout_layers 访问走 self.layout.xxx；layout_contains_window /
//            get_first_window_name 已搬到 engine/layout.rs 的 impl LayoutEngine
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
// 借用注意（E0502 注释保留）：focused_view_of 借整个 self，必须先于
// &mut layout_layers 的借用计算，否则撞借用冲突 —— 这是原文件的修复痕迹，
// 搬运时保持先后顺序。
// ============================================================================

use crate::app::engine::layout::LayoutEngine;
use crate::app::engine::write::{BroadcastScope, FocusIntent};
use crate::app::{Engine, Focus};

impl Engine {
    // 【新增】提取的统一图层应用逻辑
    /// 【阶段 2-2】sink = 触发图层切换的端（事件 origin）：开层前的焦点快照与关层时的
    /// 恢复都记 / 取该端的 overlay_return_focus。
    /// 【可见性说明】原私有 fn；标 `pub(in crate::app)` 保守兼容 app 树内调用。
    pub(in crate::app) fn apply_layer_visibility(&mut self, sink: u64, layer_idx: usize, visible: bool) {
        // 【focus-fix】先取本端生效焦点再借 layout_layers: 方法调用借的是整个 self,
        // 压在 &mut layer 借用期间会撞 E0502, 故提前到借用前计算
        // 切前快照读本端生效焦点（切换后用于比对/恢复）。
        let prev_focus = self.focused_view_of(sink);
        let layer = &mut self.layout.layout_layers[layer_idx];
        if layer.visible == visible {
            return;
        }
        layer.visible = visible;

        if visible {
            // 【focus-fix】开层前记下本端生效焦点, 关层时回到它 —— 否则走全局历史,
            // 恢复到 TAB 之前的陈旧窗口 ("书签弹窗关掉后焦点自动跳回 A 窗格"的根因)
            if let Some(f) = prev_focus {
                self.overlay_return_focus.insert(sink, f);
            }
            if let Some(win_name) = LayoutEngine::get_first_window_name(&layer.root) {
                self.set_focus(&win_name);
            }
        } else {
            if let Focus::Component(curr_name) = &*self.focus.current {
                let layer_contains_curr = LayoutEngine::layout_contains_window(
                    &self.layout.layout_layers[layer_idx],
                    curr_name,
                );
                if layer_contains_curr {
                    let mut restored = false;
                    // 【focus-fix】优先恢复本端开层前的生效焦点 (仍可见才恢复);
                    // 全局 focus_history 是 operator 层的, TAB 只写本端覆盖层,
                    // 从它弹出来的是 TAB 之前的旧窗口。
                    if let Some(prev) = self.overlay_return_focus.remove(&sink) {
                        let still_visible =
                            self.layout.layout_layers.iter().any(|l| {
                                l.visible && LayoutEngine::layout_contains_window(l, &prev)
                            });
                        if still_visible {
                            // 与下方同款走 set_focus: operator 级恢复, 清本端覆盖层
                            self.set_focus(&prev);
                            restored = true;
                        }
                    }
                    if !restored {
                        while let Some(prev_name) = self.pop_focus_history(sink) {
                            let is_visible = self.layout.layout_layers.iter().any(|l| {
                                l.visible && LayoutEngine::layout_contains_window(l, &prev_name)
                            });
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

        // 【附录 B 的 F6】布局变化后的焦点校验：各端覆盖若已不在任何可见层里，回到全局焦点。
        // 上面的恢复逻辑只处理全局焦点；其他端的覆盖可能仍指向刚被隐藏的层。
        let _ = self.apply_focus(FocusIntent::Revalidate {
            scope: BroadcastScope::All,
        });

        self.mark_all_dirty();
        self.needs_relayout = true;
    }

    pub fn toggle_layout_visible(&mut self, sink: u64, name: &str) {
        let mut found_idx = None;
        for (i, layer) in self.layout.layout_layers.iter().enumerate() {
            if LayoutEngine::layout_contains_window(layer, name) {
                found_idx = Some(i);
                break;
            }
        }
        if found_idx.is_none() {
            if let Ok(idx) = name.parse::<usize>() {
                if idx < self.layout.layout_layers.len() {
                    found_idx = Some(idx);
                }
            }
        }
        if let Some(idx) = found_idx {
            let visible = !self.layout.layout_layers[idx].visible;
            self.apply_layer_visibility(sink, idx, visible);
        }
    }

    /// 图层或窗口名（也接受图层序号）对应的图层下标；找不到返回 None。
    pub(in crate::app) fn layer_index_of(&self, name: &str) -> Option<usize> {
        let found = self
            .layout
            .layout_layers
            .iter()
            .position(|layer| LayoutEngine::layout_contains_window(layer, name));
        match found {
            Some(idx) => Some(idx),
            None => name
                .parse::<usize>()
                .ok()
                .filter(|idx| *idx < self.layout.layout_layers.len()),
        }
    }

    pub fn set_layout_visible(&mut self, sink: u64, name: &str, visible: bool) {
        if let Some(idx) = self.layer_index_of(name) {
            self.apply_layer_visibility(sink, idx, visible);
        }
    }
}
