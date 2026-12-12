use crate::app::{Engine, Component, Focus};
use crate::layout::{WindowRect, BorderStyle, LayoutNode};
use std::collections::HashSet;

fn collect_visible_leaf_names(node: &LayoutNode, names: &mut HashSet<String>) {
    match node {
        LayoutNode::Window { name, .. } => {
            names.insert(name.clone());
        }
        LayoutNode::Container { children, .. } => {
            for child in children {
                collect_visible_leaf_names(child, names);
            }
        }
    }
}

impl Engine {
    pub fn set_focus(&mut self, name: &str) {
        // 【防线1】绝不允许聚焦到 StatusBar 或 nofocus 组件
        if self.is_unfocusable(name) { return; }

        let old_focus = self.focus.current.clone();

        if let Focus::Component(old) = &old_focus {
            if old != name {
                self.focus_history.retain(|n| n != old);
                self.focus_history.push(old.clone());
                if self.focus_history.len() > 10 {
                    self.focus_history.remove(0);
                }
                // 【新增】将旧焦点推入 blur 挂起队列，等待渲染前统一消费
                self.pending_blur = Some(old.clone());
            }
        }
        self.focus.current = Focus::Component(name.to_string());
        // 【P7】operator 覆盖生效（@focus / 图层显隐自动聚焦 / 焦点恢复）：清所有投影的
        // 本地焦点覆盖，全端回到 operator 焦点。本地覆盖只由"本端自己的点击/导航"写入。
        for p in self.sink_view_states.values_mut() {
            p.focused = None;
        }
        self.mark_dirty(name);

        // 【防线】如果聚焦的是 Tree，挂起一次选中变化广播，刷新 View
        if let Some(Component::Tree(_)) = self.components.get(name) {
            self.pending_selection_changed = Some(name.to_string());
        }

        for (n, c) in &self.components {
            if matches!(c, Component::StatusBar(_)) {
                self.dirty_components.insert(n.clone());
            }
        }
    }

    /// 【P7】本端生效焦点 = 投影本地覆盖 || 全局焦点（operator 层）。
    /// 渲染高亮（ui::render_all）与键鼠导航（tab/方向/图层循环/水平滚动）读这里；
    /// operator 命令与数据面（选中→加载、@metrics 树定位）仍读全局 focus.current，
    /// 两层互不污染。等价旧语义：无本地覆盖时逐位回到全局焦点。
    pub fn effective_focused_view(&self) -> Option<String> {
        if let Some(p) = self.sink_view_states.get(&self.active_sink) {
            if let Some(n) = &p.focused {
                return Some(n.clone());
            }
        }
        match &self.focus.current {
            Focus::Component(n) => Some(n.clone()),
            Focus::None => None,
        }
    }

    /// 【P7】本端焦点写入（本端的 Tab/方向键/图层循环）：只动本投影的覆盖层，
    /// 全局层与其它投影不动 —— 双端各自聚焦各自窗格，互不抢焦点框。
    /// 保留 set_focus 的可见副作用（脏标记/状态栏/树选广播），跳过全局历史与 blur。
    pub fn set_focus_for_active_sink(&mut self, name: &str) {
        // 与 set_focus 同款防线：绝不聚焦 StatusBar / nofocus
        if self.is_unfocusable(name) { return; }

        self.pvs_mut().focused = Some(name.to_string());
        self.mark_dirty(name);

        // 与 set_focus 同款：聚焦 Tree 时挂起选中变化广播，刷新关联 View
        if let Some(Component::Tree(_)) = self.components.get(name) {
            self.pending_selection_changed = Some(name.to_string());
        }

        for (n, c) in &self.components {
            if matches!(c, Component::StatusBar(_)) {
                self.dirty_components.insert(n.clone());
            }
        }
    }

    pub fn handle_tab(&mut self, term_width: u16, term_height: u16) {
        self.last_error = None;

        let mut visible_names = HashSet::new();
        for layer in &self.layout_layers {
            if layer.visible {
                collect_visible_leaf_names(&layer.root, &mut visible_names);
            }
        }

        let mut names: Vec<String> = self.components.iter()
            .filter(|(k, _)| !self.is_unfocusable(k) && visible_names.contains(k.as_str()))
            .map(|(k, _)| k.clone())
            .collect();

        names.sort();

        if names.is_empty() { self.pvs_mut().focused = None; return; }
        // 【P7】Tab 是本端导航：从本端生效焦点起循环，写入本投影覆盖层
        let current_idx = match self.effective_focused_view() {
            Some(name) => names.iter().position(|n| n == &name).unwrap_or(0),
            None => 0,
        };
        let next_idx = (current_idx + 1) % names.len();
        let next_name = names[next_idx].clone();
        self.set_focus_for_active_sink(&next_name);

        let should_emit_focus = if let Some(Component::Tree(t)) = self.components.get(&next_name) {
            t.focus_to_fire
        } else {
            false
        };

        if should_emit_focus {
            self.emit("focus", term_width, term_height);
        }
    }

    // Z 轴图层切换
    pub fn cycle_layer(&mut self, all_rects: &[(WindowRect, String, BorderStyle, usize)]) {
        let visible_layers: Vec<usize> = self.layout_layers.iter()
            .filter(|l| l.visible)
            .map(|l| l.z_index)
            .collect();

        if visible_layers.is_empty() { return; }

        // 【P7】图层循环是本端导航：读本端生效焦点，写入本投影覆盖层（历史层仍全局）
        let current_name = self.effective_focused_view().unwrap_or_default();

        let current_z = all_rects.iter().find(|(_, n, _, _)| n == &current_name)
            .map(|(_, _, _, z)| *z)
            .unwrap_or(visible_layers[0]);

        let current_idx = visible_layers.iter().position(|&z| z == current_z).unwrap_or(0);
        let next_idx = (current_idx + 1) % visible_layers.len();
        let target_z = visible_layers[next_idx];

        let mut next_name = all_rects.iter()
            .find(|(_, _, _, z)| *z == target_z)
            .map(|(_, n, _, _)| n.clone());

        if target_z != current_z {
            for hist_name in self.focus_history.iter().rev() {
                if let Some((_, n, _, z)) = all_rects.iter().find(|(_, n, _, _)| n == hist_name) {
                    if *z == target_z {
                        next_name = Some(n.clone());
                        break;
                    }
                }
            }
        }

        if let Some(name) = next_name {
            self.set_focus_for_active_sink(&name); // set_focus_for_active_sink 内部会拦截 StatusBar
        }
    }

    // 带空间记忆的方向切换
    pub fn focus_direction(&mut self, dir: &str, all_rects: &[(WindowRect, String, BorderStyle, usize)]) {
        // 【P7】方向切换是本端导航：读本端生效焦点；无焦点时 recover 走全局历史（operator 层恢复）
        let current_name = match self.effective_focused_view() {
            Some(n) => n,
            None => {
                self.recover_focus(all_rects);
                return;
            }
        };

        let current_rect_opt = all_rects.iter().find(|(_, n, _, _)| n == &current_name)
            .map(|(r, _, _, _)| *r);

        let current_rect = match current_rect_opt {
            Some(r) => r,
            None => {
                self.recover_focus(all_rects);
                return;
            }
        };

        let tolerance: i32 = 2;
        let mut candidates: Vec<(String, u32, usize)> = Vec::new();

        for (i, (rect, name, _, z)) in all_rects.iter().enumerate() {
            if name == &current_name { continue; }

            // 【防线3】方向切换时，绝对过滤掉 StatusBar 和 nofocus！
            if self.is_unfocusable(name) { continue; }

            let layer = self.layout_layers.get(*z);
            if let Some(layer) = layer {
                if !layer.visible { continue; }
            } else { continue; }

            let cur_x2 = current_rect.start_col + current_rect.width;
            let cur_y2 = current_rect.start_row + current_rect.height;
            let tgt_x2 = rect.start_col + rect.width;
            let tgt_y2 = rect.start_row + rect.height;

            let is_valid = match dir {
                "left" => (tgt_x2 as i32 - current_rect.start_col as i32) <= tolerance,
                "right" => (rect.start_col as i32 - cur_x2 as i32) >= -tolerance,
                "up" => (tgt_y2 as i32 - current_rect.start_row as i32) <= tolerance,
                "down" => (rect.start_row as i32 - cur_y2 as i32) >= -tolerance,
                _ => false,
            };

            if is_valid {
                let cur_cx = current_rect.start_col + current_rect.width / 2;
                let cur_cy = current_rect.start_row + current_rect.height / 2;
                let tgt_cx = rect.start_col + rect.width / 2;
                let tgt_cy = rect.start_row + rect.height / 2;

                let dx = cur_cx.abs_diff(tgt_cx);
                let dy = cur_cy.abs_diff(tgt_cy);
                let dist_sq = (dx as u32).pow(2) + (dy as u32).pow(2);

                candidates.push((name.clone(), dist_sq, i));
            }
        }

        if candidates.is_empty() { return; }

        candidates.sort_by(|a, b| {
            if a.1 != b.1 {
                return a.1.cmp(&b.1);
            }
            a.2.cmp(&b.2)
        });

        let next_name = candidates[0].0.clone();
        self.set_focus_for_active_sink(&next_name);
    }

    fn recover_focus(&mut self, all_rects: &[(WindowRect, String, BorderStyle, usize)]) {
        let mut next_name = None;
        for hist_name in self.focus_history.iter().rev() {
            // 恢复焦点时也要排除 StatusBar 和 nofocus
            if all_rects.iter().any(|(_, n, _, _)| n == hist_name) {
                if !self.is_unfocusable(hist_name) {
                    next_name = Some(hist_name.clone());
                    break;
                }
            }
        }
        if next_name.is_none() {
            // 找第一个不是 StatusBar 和 nofocus 的组件
            for (_, n, _, _) in all_rects {
                if !self.is_unfocusable(n) {
                    next_name = Some(n.clone());
                    break;
                }
            }
        }
        if let Some(name) = next_name {
            self.set_focus(&name);
        }
    }

    pub fn toggle_expand(&mut self) {
        self.last_error = None;
        if let Focus::Component(focused_name) = self.focus.current.clone() {
            if let Some(Component::Tree(t)) = self.components.get_mut(&focused_name) {
                t.toggle_expand();
                self.mark_dirty(&focused_name);
            }
        }
    }

    pub fn move_up(&mut self) {
        self.last_error = None;
        if let Focus::Component(focused_name) = self.focus.current.clone() {
            if let Some(Component::Tree(t)) = self.components.get_mut(&focused_name) {
                t.move_up();
                self.mark_dirty(&focused_name);
                // move 转移所有权，消灭第二次 clone
                self.pending_selection_changed = Some(focused_name);
            } else if matches!(self.components.get(&focused_name), Some(Component::View(_))) {
                // 【S6】视图滚动随投影（per-sink 演示态，原 ViewState.scroll_offset）
                let cur = self.view_scroll_of(&focused_name);
                self.set_view_scroll(&focused_name, cur.saturating_sub(1));
                self.mark_dirty(&focused_name);
            }
        }
    }

    pub fn move_down(&mut self) {
        self.last_error = None;
        if let Focus::Component(focused_name) = self.focus.current.clone() {
            if let Some(Component::Tree(t)) = self.components.get_mut(&focused_name) {
                t.move_down();
                self.mark_dirty(&focused_name);
                self.pending_selection_changed = Some(focused_name);
            } else if matches!(self.components.get(&focused_name), Some(Component::View(_))) {
                // 【S6】钳制 = 内容总行数（组件逻辑态）- per-sink rect_height，与旧 max_offset_for 同值
                let total = match self.components.get(&focused_name) {
                    Some(Component::View(v)) => v.total_lines(), _ => 0
                };
                let (_, rect_h) = self.view_rect_of(&focused_name);
                let cur = self.view_scroll_of(&focused_name);
                self.set_view_scroll(&focused_name, (cur + 1).min(total.saturating_sub(rect_h as usize)));
                self.mark_dirty(&focused_name);
            }
        }
    }

    pub fn jump_to_top(&mut self) {
        self.last_error = None;
        if let Focus::Component(focused_name) = self.focus.current.clone() {
            if let Some(Component::Tree(t)) = self.components.get_mut(&focused_name) {
                t.jump_to_top();
                self.mark_dirty(&focused_name);
                self.pending_selection_changed = Some(focused_name);
            } else if matches!(self.components.get(&focused_name), Some(Component::View(_))) {
                // 【S6】per-sink 演示态
                self.set_view_scroll(&focused_name, 0);
                self.mark_dirty(&focused_name);
            }
        }
    }

    pub fn jump_to_bottom(&mut self) {
        self.last_error = None;
        if let Focus::Component(focused_name) = self.focus.current.clone() {
            if let Some(Component::Tree(t)) = self.components.get_mut(&focused_name) {
                t.jump_to_bottom();
                self.mark_dirty(&focused_name);
                self.pending_selection_changed = Some(focused_name);
            } else if matches!(self.components.get(&focused_name), Some(Component::View(_))) {
                // 【S6】per-sink rect_height + 内容总行数现算钳制
                let total = match self.components.get(&focused_name) {
                    Some(Component::View(v)) => v.total_lines(), _ => 0
                };
                let (_, rect_h) = self.view_rect_of(&focused_name);
                self.set_view_scroll(&focused_name, total.saturating_sub(rect_h as usize));
                self.mark_dirty(&focused_name);
            }
        }
    }

    pub fn select_id(&mut self, tree_name: &str, id: &str) {
        self.last_error = None;
        if let Some(Component::Tree(t)) = self.components.get_mut(tree_name) {
            t.select_id(id);
        }
        self.pending_selection_changed = Some(tree_name.to_string());
        self.mark_dirty(tree_name);
    }

    pub fn move_up_n(&mut self, n: usize) {
        self.last_error = None;
        if let Focus::Component(focused_name) = self.focus.current.clone() {
            if let Some(Component::Tree(t)) = self.components.get_mut(&focused_name) {
                for _ in 0..n {
                    if t.selected_idx > 0 {
                        t.selected_idx -= 1;
                        t.selected_id = Some(t.visible_ids[t.selected_idx].clone());
                    } else { break; }
                }
                self.mark_dirty(&focused_name);
                self.pending_selection_changed = Some(focused_name);
            } else if matches!(self.components.get(&focused_name), Some(Component::View(_))) {
                // 【S6】per-sink 演示态
                let cur = self.view_scroll_of(&focused_name);
                self.set_view_scroll(&focused_name, cur.saturating_sub(n));
                self.mark_dirty(&focused_name);
            }
        }
    }

    pub fn move_down_n(&mut self, n: usize) {
        self.last_error = None;
        if let Focus::Component(focused_name) = self.focus.current.clone() {
            if let Some(Component::Tree(t)) = self.components.get_mut(&focused_name) {
                for _ in 0..n {
                    if t.selected_idx < t.visible_ids.len().saturating_sub(1) {
                        t.selected_idx += 1;
                        t.selected_id = Some(t.visible_ids[t.selected_idx].clone());
                    } else { break; }
                }
                self.mark_dirty(&focused_name);
                self.pending_selection_changed = Some(focused_name);
            } else if matches!(self.components.get(&focused_name), Some(Component::View(_))) {
                // 【S6】per-sink rect_height + 内容总行数现算钳制
                let total = match self.components.get(&focused_name) {
                    Some(Component::View(v)) => v.total_lines(), _ => 0
                };
                let (_, rect_h) = self.view_rect_of(&focused_name);
                let cur = self.view_scroll_of(&focused_name);
                self.set_view_scroll(&focused_name, (cur + n).min(total.saturating_sub(rect_h as usize)));
                self.mark_dirty(&focused_name);
            }
        }
    }

    pub fn apply_search(&mut self, query: &str, term_width: u16, term_height: u16) {
        if let Focus::Component(focused_name) = self.focus.current.clone() {
            if let Some(Component::Tree(t)) = self.components.get_mut(&focused_name) {
                if query.is_empty() {
                    t.search_query = None;
                } else {
                    t.search_query = Some(query.to_string());
                }
                t.rebuild_visible_ids();

                if !t.visible_ids.is_empty() {
                    t.selected_idx = 0;
                    t.selected_id = Some(t.visible_ids[0].clone());
                } else {
                    t.selected_idx = 0;
                    t.selected_id = None;
                }

                // NLL 会在 t 不再使用后自动释放 &mut self.components 的借用
                self.broadcast_selection_changed(&focused_name, term_width, term_height);
                self.emit_select_if_changed(term_width, term_height);
                self.mark_dirty(&focused_name);
            }
        }
    }
    // 【新增】针对指定组件进行滚动，而非当前焦点组件
    pub fn scroll_target_up(&mut self, name: &str, n: usize) {
        self.last_error = None;
        if let Some(Component::Tree(t)) = self.components.get_mut(name) {
            for _ in 0..n {
                if t.selected_idx > 0 {
                    t.selected_idx -= 1;
                    t.selected_id = Some(t.visible_ids[t.selected_idx].clone());
                } else { break; }
            }
            self.mark_dirty(name);
            self.pending_selection_changed = Some(name.to_string());
        } else if matches!(self.components.get(name), Some(Component::View(_))) {
            // 【S6】per-sink 演示态
            let cur = self.view_scroll_of(name);
            self.set_view_scroll(name, cur.saturating_sub(n));
            self.mark_dirty(name);
        }
    }

    pub fn scroll_target_down(&mut self, name: &str, n: usize) {
        self.last_error = None;
        if let Some(Component::Tree(t)) = self.components.get_mut(name) {
            for _ in 0..n {
                if t.selected_idx < t.visible_ids.len().saturating_sub(1) {
                    t.selected_idx += 1;
                    t.selected_id = Some(t.visible_ids[t.selected_idx].clone());
                } else { break; }
            }
            self.mark_dirty(name);
            self.pending_selection_changed = Some(name.to_string());
        } else if matches!(self.components.get(name), Some(Component::View(_))) {
            // 【S6】per-sink rect_height + 内容总行数现算钳制
            let total = match self.components.get(name) {
                Some(Component::View(v)) => v.total_lines(), _ => 0
            };
            let (_, rect_h) = self.view_rect_of(name);
            let cur = self.view_scroll_of(name);
            self.set_view_scroll(name, (cur + n).min(total.saturating_sub(rect_h as usize)));
            self.mark_dirty(name);
        }
    }

    /// 半屏滚动：
    /// - Tree：vim 式光标跳 + 视口同步，尽量保持选中项的屏幕行不变
    /// - View：纯视口滚动
    /// 【S6】v_scroll / scroll_offset 均为 per-sink 演示态（走 active_sink 的 context）；
    /// content_h 来自本帧 all_rects（非存储），与旧语义同源。
    pub fn scroll_half_page(
        &mut self,
        up: bool,
        all_rects: &[(WindowRect, String, BorderStyle, usize)],
    ) {
        self.last_error = None;

        let focused_name = match &self.focus.current {
            Focus::Component(n) => n.clone(),
            Focus::None => return,
        };

        // 与 WindowRenderer::content_height() 同源：rect.height - 边框纵向开销
        let content_h = all_rects.iter()
            .find(|(_, n, _, _)| n == &focused_name)
            .map(|(rect, _, border, _)| crate::layout::content_size(rect, *border).1 as usize)
            .unwrap_or(0);
        if content_h == 0 { return; }

        let half = (content_h / 2).max(1);
        let is_tree = matches!(self.components.get(&focused_name), Some(Component::Tree(_)));

        // 【S6】先取 per-sink 基准与内容总行数（在 components 借用之前，避免借用交叉）
        let old_tree_v = self.tree_v_scroll_of(&focused_name);
        let old_view_v = self.view_scroll_of(&focused_name);
        let view_total = match self.components.get(&focused_name) {
            Some(Component::View(v)) => v.total_lines(), _ => 0
        };

        let mut new_tree_v: Option<usize> = None;
        if let Some(Component::Tree(t)) = self.components.get_mut(&focused_name) {
            let len = t.visible_ids.len();
            if len == 0 { return; }

            let max_offset = len.saturating_sub(content_h);
            let base = t.selected_idx.min(len - 1);
            let new_idx = if up {
                base.saturating_sub(half)
            } else {
                (base + half).min(len - 1)
            };
            let candidate = if up {
                old_tree_v.saturating_sub(half)
            } else {
                old_tree_v.saturating_add(half).min(max_offset)
            };

            t.selected_idx = new_idx;
            t.selected_id = Some(t.visible_ids[new_idx].clone());
            // 收口：保证选中项可见，同时尽量保持它原来的屏幕行
            new_tree_v = Some(crate::ui::calc_scroll_offset(new_idx, len, content_h, candidate));
        } else if matches!(self.components.get(&focused_name), Some(Component::View(_))) {
            let new_v = if up {
                old_view_v.saturating_sub(half)
            } else {
                // 与旧 v.max_offset_for(content_h) 同值：总行数 - content_h（饱和）
                old_view_v.saturating_add(half).min(view_total.saturating_sub(content_h))
            };
            self.set_view_scroll(&focused_name, new_v);
        } else {
            return;
        }

        if let Some(nv) = new_tree_v {
            self.set_tree_v_scroll(&focused_name, nv);
        }

        self.mark_dirty(&focused_name);
        if is_tree {
            self.pending_selection_changed = Some(focused_name);
        }
    }
}
