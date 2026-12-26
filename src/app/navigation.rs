use crate::app::engine::write::{
    BroadcastScope, ExpandIntent, FocusIntent, ScrollAxis, ScrollIntent, SearchIntent,
    SelectionIntent,
};
use crate::app::{Component, Engine, Focus};
use crate::layout::{BorderStyle, LayoutNode, WindowRect};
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
    /// 阶段 2 第 1 刀：取代旧 focused_view_of（已删除）。本端生效焦点 = 投影覆盖层 || 全局种子。
    /// origin = 本轮事件来源端；读本端投影覆盖层，无覆盖回退全局种子 focus.current。
    /// 与 write.rs 的 selection_of_sink 同形状（覆盖层优先，无则回退蓝本/种子）。
    // 阶段 2.1-a：读取零合并——本端无覆盖即无值，不回退全局种子（I2）
    pub fn focused_view_of(&self, origin: u64) -> Option<String> {
        self.sinks
            .states
            .get(&origin)
            .and_then(|p| p.focused.clone())
            .or_else(|| {
                // mod.rs:220 的 SinkState.focused 语义：None = 跟随全局 operator 焦点。
                // 读取零合并（I2）只禁「跨端演示态合并」，不禁「本端无覆盖 → 全局种子」这一层。
                match &self.focus.current {
                    Focus::Component(n) => Some(n.clone()),
                    Focus::None => None,
                }
            })
    }
    pub fn set_focus(&mut self, name: &str) {
        // 【防线1】绝不允许聚焦到 StatusBar 或 nofocus 组件
        if self.is_unfocusable(name) {
            return;
        }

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
        // 【R5 / 附录 B 的 F2】operator 焦点经动词代数广播：写全局焦点，并让全部在线端
        // 都指向目标。原实现只清「当前活动端」的本地焦点覆盖（P11：避免跨端焦点抢夺），
        // 设计文档将其判为 bug 并要求改为 scope: All —— 其他端的覆盖若不被更新，会继续
        // 指向已被全局焦点变化甩下的组件。
        self.apply_focus(FocusIntent::Broadcast {
            target: name.to_string(),
            scope: BroadcastScope::All,
        });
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

    /// 【P7 / R3】本端焦点写入（本端的 Tab/方向键/图层循环/鼠标）：只动事件 origin 端的
    /// 覆盖层，全局层与其它投影不动 —— 双端各自聚焦各自窗格，互不抢焦点框。
    /// 保留 set_focus 的可见副作用（脏标记/状态栏/树选广播），跳过全局历史与 blur。
    pub fn set_focus_for_sink(&mut self, sink: u64, name: &str) {
        // 与 set_focus 同款防线：绝不聚焦 StatusBar / nofocus
        if self.is_unfocusable(name) {
            return;
        }

        self.apply_focus(FocusIntent::Write {
            sink,
            target: Some(name.to_string()),
        });
        self.mark_dirty(name);

        // 【P10】不再挂起选中变化广播（原与 set_focus 同款）：本端焦点切换（TAB/图层循环）
        // 不改变任何选中项 —— 触发 View 刷新会重跑用户的视图脚本、并在脚本重入时误杀运行中
        // 进程（实测：TAB 切树即弹 reload-hook Err）。选中驱动的刷新仍由 j/k/点击/搜索/加载承担。

        for (n, c) in &self.components {
            if matches!(c, Component::StatusBar(_)) {
                self.dirty_components.insert(n.clone());
            }
        }
    }

    pub fn handle_tab(&mut self, sink: u64, term_width: u16, term_height: u16) {
        self.last_error = None;

        let mut visible_names = HashSet::new();
        for layer in &self.layout.layout_layers {
            if layer.visible {
                collect_visible_leaf_names(&layer.root, &mut visible_names);
            }
        }

        let mut names: Vec<String> = self
            .components
            .iter()
            .filter(|(k, _)| !self.is_unfocusable(k) && visible_names.contains(k.as_str()))
            .map(|(k, _)| k.clone())
            .collect();

        names.sort();

        if names.is_empty() {
            self.apply_focus(FocusIntent::Write { sink, target: None });
            return;
        }
        // 改成（Tab 起点读「正在渲染的那端」的生效焦点 = 用户眼前所见；写入仍落 origin 端）：
        let current_idx = match self.focused_view_of(self.sinks.active) {
            Some(name) => names.iter().position(|n| n == &name).unwrap_or(0),
            None => 0,
        };
        let next_idx = (current_idx + 1) % names.len();
        let next_name = names[next_idx].clone();
        self.set_focus_for_sink(sink, &next_name);

        let should_emit_focus = if let Some(Component::Tree(t)) = self.components.get(&next_name) {
            t.focus_to_fire
        } else {
            false
        };

        if should_emit_focus {
            self.emit(sink, "focus", term_width, term_height, false);
        }
    }

    // Z 轴图层切换
    pub fn cycle_layer(
        &mut self,
        sink: u64,
        all_rects: &[(WindowRect, String, BorderStyle, usize)],
    ) {
        let visible_layers: Vec<usize> = self
            .layout
            .layout_layers
            .iter()
            .filter(|l| l.visible)
            .map(|l| l.z_index)
            .collect();

        if visible_layers.is_empty() {
            return;
        }

        // 【P7】图层循环是本端导航：读本端生效焦点，写入本投影覆盖层（历史层仍全局）
        let current_name = self.focused_view_of(self.sinks.active).unwrap_or_default();

        let current_z = all_rects
            .iter()
            .find(|(_, n, _, _)| n == &current_name)
            .map(|(_, _, _, z)| *z)
            .unwrap_or(visible_layers[0]);

        let current_idx = visible_layers
            .iter()
            .position(|&z| z == current_z)
            .unwrap_or(0);
        let next_idx = (current_idx + 1) % visible_layers.len();
        let target_z = visible_layers[next_idx];

        let mut next_name = all_rects
            .iter()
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
            self.set_focus_for_sink(sink, &name); // set_focus_for_sink 内部会拦截 StatusBar
        }
    }

    // 带空间记忆的方向切换
    pub fn focus_direction(
        &mut self,
        sink: u64,
        dir: &str,
        all_rects: &[(WindowRect, String, BorderStyle, usize)],
    ) {
        // 【P7】方向切换是本端导航：读本端生效焦点；无焦点时 recover 走全局历史（operator 层恢复）
        let current_name = match self.focused_view_of(self.sinks.active) {
            Some(n) => n,
            None => {
                self.recover_focus(sink, all_rects);
                return;
            }
        };

        let current_rect_opt = all_rects
            .iter()
            .find(|(_, n, _, _)| n == &current_name)
            .map(|(r, _, _, _)| *r);

        let current_rect = match current_rect_opt {
            Some(r) => r,
            None => {
                self.recover_focus(sink, all_rects);
                return;
            }
        };

        let tolerance: i32 = 2;
        let mut candidates: Vec<(String, u32, usize)> = Vec::new();

        for (i, (rect, name, _, z)) in all_rects.iter().enumerate() {
            if name == &current_name {
                continue;
            }

            // 【防线3】方向切换时，绝对过滤掉 StatusBar 和 nofocus！
            if self.is_unfocusable(name) {
                continue;
            }

            let layer = self.layout.layout_layers.get(*z);
            if let Some(layer) = layer {
                if !layer.visible {
                    continue;
                }
            } else {
                continue;
            }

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

        if candidates.is_empty() {
            return;
        }

        candidates.sort_by(|a, b| {
            if a.1 != b.1 {
                return a.1.cmp(&b.1);
            }
            a.2.cmp(&b.2)
        });

        let next_name = candidates[0].0.clone();
        self.set_focus_for_sink(sink, &next_name);
    }

    fn recover_focus(&mut self, sink: u64, all_rects: &[(WindowRect, String, BorderStyle, usize)]) {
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
            // 【I10 / R14】方向键找不到目标 = 本端交互，只写本端覆盖层，不广播
            self.set_focus_for_sink(sink, &name);
        }
    }

    /// 【R3】sink = 事件 origin（调用链：handle_key_event / handle_mouse_event → 本函数）。
    /// 展开态与选中都经动词代数写入（Write），按 origin 端定位数据面，不读 sinks.active。
    pub fn toggle_expand(&mut self, sink: u64) {
        self.last_error = None;
        // 【P8】生效焦点 + 本端选中；展开/收起按本端数据面写入（E1），
        // 选中随投影（写本端覆盖层，select_id 契约经 resolve_selection 保持）。
        let focused_name = self
            .focused_view_of(self.sinks.active)
            .or_else(|| match &self.focus.current {
                Focus::Component(n) => Some(n.clone()),
                Focus::None => None,
            })
            .expect("no focused view on this sink and no global focus");
        if !matches!(self.components.get(&focused_name), Some(Component::Tree(_))) {
            return;
        }
        let (sel_id, _) = self.tree_selection_of(&focused_name);
        let Some(target_id) = sel_id else { return }; // 旧语义：无选中 = 无操作
        let result = self.apply_expand(ExpandIntent::Write {
            sink,
            tree: focused_name.clone(),
            id: target_id.clone(),
        });
        if result.applied > 0 {
            // 旧 t.toggle_expand 尾部的 select_id(&id)：展开后选中保持该节点（Bug #12 契约）。
            // Write 按本端数据面解析：id 存在 → 选中它，可见则 idx 跟到所在行。
            self.apply_selection(SelectionIntent::Write {
                sink,
                tree: focused_name.clone(),
                id: Some(target_id),
            });
        }
        self.mark_dirty(&focused_name);
    }

    pub fn move_up(&mut self, sink: u64) {
        self.last_error = None;
        // 【P8】生效焦点 + 选中随投影：Tree 选中写本端覆盖层（无覆盖端读全局字段，
        // 逐位等价旧行为）；View 滚动分支为 P6 已迁的 per-sink 演示态（不动）。
        let focused_name = self
            .focused_view_of(self.sinks.active)
            .or_else(|| match &self.focus.current {
                Focus::Component(n) => Some(n.clone()),
                Focus::None => None,
            })
            .expect("no focused view on this sink and no global focus");
        if matches!(self.components.get(&focused_name), Some(Component::Tree(_))) {
            let (sel_id, sel_idx) = self.tree_selection_of(&focused_name);
            // 旧 t.move_up 契约：idx==0 或空可见集 = 原样不动（id 不重取）。
            // 只换算绝对 id；idx 是派生缓存，由 Write 按可见行维护。
            let new_id = match self.components.get(&focused_name) {
                Some(Component::Tree(t)) if !t.visible_ids.is_empty() && sel_idx > 0 => {
                    t.visible_ids.get(sel_idx - 1).cloned().or(sel_id)
                }
                _ => sel_id,
            };
            self.apply_selection(SelectionIntent::Write {
                sink,
                tree: focused_name.clone(),
                id: new_id,
            });
            self.mark_dirty(&focused_name);
            // move 转移所有权，消灭第二次 clone
            self.pending_selection_changed = Some(focused_name);
        } else if matches!(self.components.get(&focused_name), Some(Component::View(_))) {
            // 【S6】视图滚动随投影（per-sink 演示态，原 ViewState.scroll_offset）
            let cur = self.view_scroll_of(&focused_name).unwrap_or(0);
            self.apply_scroll(ScrollIntent::Write {
                sink,
                target: focused_name.clone(),
                axis: ScrollAxis::ViewV,
                position: cur.saturating_sub(1),
            });
            self.mark_dirty(&focused_name);
        }
    }

    pub fn move_down(&mut self, sink: u64) {
        self.last_error = None;
        // 【P8】同 move_up：生效焦点 + 选中随投影
        let focused_name = self
            .focused_view_of(self.sinks.active)
            .or_else(|| match &self.focus.current {
                Focus::Component(n) => Some(n.clone()),
                Focus::None => None,
            })
            .expect("no focused view on this sink and no global focus");
        if matches!(self.components.get(&focused_name), Some(Component::Tree(_))) {
            let (sel_id, sel_idx) = self.tree_selection_of(&focused_name);
            // 旧 t.move_down 契约：已到末行或空可见集 = 原样不动
            let new_id = match self.components.get(&focused_name) {
                Some(Component::Tree(t)) if sel_idx < t.visible_ids.len().saturating_sub(1) => {
                    t.visible_ids.get(sel_idx + 1).cloned().or(sel_id)
                }
                _ => sel_id,
            };
            self.apply_selection(SelectionIntent::Write {
                sink,
                tree: focused_name.clone(),
                id: new_id,
            });
            self.mark_dirty(&focused_name);
            self.pending_selection_changed = Some(focused_name);
        } else if matches!(self.components.get(&focused_name), Some(Component::View(_))) {
            // 【S6】钳制 = 本端槽真实行数 - per-sink rect_height（草稿区帧外是 Empty，不可读）
            let total = self.view_content_lines(&focused_name);
            let (_, rect_h) = self.view_rect_of(&focused_name).unwrap_or((0, 0));
            let cur = self.view_scroll_of(&focused_name).unwrap_or(0);
            self.apply_scroll(ScrollIntent::Write {
                sink,
                target: focused_name.clone(),
                axis: ScrollAxis::ViewV,
                position: (cur + 1).min(total.saturating_sub(rect_h as usize)),
            });
            self.mark_dirty(&focused_name);
        }
    }

    pub fn jump_to_top(&mut self, sink: u64) {
        self.last_error = None;
        // 【P8】同 move_up：生效焦点 + 选中随投影（空可见集 = 原样不动，旧 t.jump_to_top 契约）
        let focused_name = self
            .focused_view_of(self.sinks.active)
            .or_else(|| match &self.focus.current {
                Focus::Component(n) => Some(n.clone()),
                Focus::None => None,
            })
            .expect("no focused view on this sink and no global focus");
        if matches!(self.components.get(&focused_name), Some(Component::Tree(_))) {
            let (sel_id, _) = self.tree_selection_of(&focused_name);
            let new_id = match self.components.get(&focused_name) {
                Some(Component::Tree(t)) if !t.visible_ids.is_empty() => {
                    Some(t.visible_ids[0].clone())
                }
                _ => sel_id,
            };
            self.apply_selection(SelectionIntent::Write {
                sink,
                tree: focused_name.clone(),
                id: new_id,
            });
            self.mark_dirty(&focused_name);
            self.pending_selection_changed = Some(focused_name);
        } else if matches!(self.components.get(&focused_name), Some(Component::View(_))) {
            // 【S6】per-sink 演示态
            self.apply_scroll(ScrollIntent::Write {
                sink,
                target: focused_name.clone(),
                axis: ScrollAxis::ViewV,
                position: 0,
            });
            self.mark_dirty(&focused_name);
        }
    }

    pub fn jump_to_bottom(&mut self, sink: u64) {
        self.last_error = None;
        // 【P8】同 move_up：生效焦点 + 选中随投影
        let focused_name = self
            .focused_view_of(self.sinks.active)
            .or_else(|| match &self.focus.current {
                Focus::Component(n) => Some(n.clone()),
                Focus::None => None,
            })
            .expect("no focused view on this sink and no global focus");
        if matches!(self.components.get(&focused_name), Some(Component::Tree(_))) {
            let (sel_id, _) = self.tree_selection_of(&focused_name);
            let new_id = match self.components.get(&focused_name) {
                Some(Component::Tree(t)) if !t.visible_ids.is_empty() => {
                    Some(t.visible_ids[t.visible_ids.len() - 1].clone())
                }
                _ => sel_id,
            };
            self.apply_selection(SelectionIntent::Write {
                sink,
                tree: focused_name.clone(),
                id: new_id,
            });
            self.mark_dirty(&focused_name);
            self.pending_selection_changed = Some(focused_name);
        } else if matches!(self.components.get(&focused_name), Some(Component::View(_))) {
            let total = self.view_content_lines(&focused_name);
            let (_, rect_h) = self.view_rect_of(&focused_name).unwrap_or((0, 0));
            self.apply_scroll(ScrollIntent::Write {
                sink,
                target: focused_name.clone(),
                axis: ScrollAxis::ViewV,
                position: total.saturating_sub(rect_h as usize),
            });
            self.mark_dirty(&focused_name);
        }
    }

    /// 【R3】用户路径的选中（鼠标单击 / 双击 / 右键）：写入事件 origin 端，
    /// 经动词代数 Write 按该端自己的数据面解析；树不存在时不写（旧行为）。
    /// operator 路径的选中不在这里，在 transactions.rs 的 operator_select。
    pub fn select_id_for_sink(&mut self, sink: u64, tree_name: &str, id: &str) {
        self.last_error = None;
        self.apply_selection(SelectionIntent::Write {
            sink,
            tree: tree_name.to_string(),
            id: Some(id.to_string()),
        });
        self.pending_selection_changed = Some(tree_name.to_string());
        self.mark_dirty(tree_name);
    }

    pub fn move_up_n(&mut self, sink: u64, n: usize) {
        self.last_error = None;
        // 【P8】同 move_up；n 步循环在 idx==0 处截停 = saturating_sub 同值
        let focused_name = self
            .focused_view_of(self.sinks.active)
            .or_else(|| match &self.focus.current {
                Focus::Component(n) => Some(n.clone()),
                Focus::None => None,
            })
            .expect("no focused view on this sink and no global focus");
        if matches!(self.components.get(&focused_name), Some(Component::Tree(_))) {
            let (sel_id, sel_idx) = self.tree_selection_of(&focused_name);
            let new_id = match self.components.get(&focused_name) {
                Some(Component::Tree(t)) if !t.visible_ids.is_empty() && sel_idx > 0 => t
                    .visible_ids
                    .get(sel_idx.saturating_sub(n))
                    .cloned()
                    .or(sel_id),
                _ => sel_id,
            };
            self.apply_selection(SelectionIntent::Write {
                sink,
                tree: focused_name.clone(),
                id: new_id,
            });
            self.mark_dirty(&focused_name);
            self.pending_selection_changed = Some(focused_name);
        } else if matches!(self.components.get(&focused_name), Some(Component::View(_))) {
            // 【S6】per-sink 演示态
            let cur = self.view_scroll_of(&focused_name).unwrap_or(0);
            self.apply_scroll(ScrollIntent::Write {
                sink,
                target: focused_name.clone(),
                axis: ScrollAxis::ViewV,
                position: cur.saturating_sub(n),
            });
            self.mark_dirty(&focused_name);
        }
    }

    pub fn move_down_n(&mut self, sink: u64, n: usize) {
        self.last_error = None;
        // 【P8】同 move_down；n 步循环在末行截停 = min(len-1) 同值
        let focused_name = self
            .focused_view_of(self.sinks.active)
            .or_else(|| match &self.focus.current {
                Focus::Component(n) => Some(n.clone()),
                Focus::None => None,
            })
            .expect("no focused view on this sink and no global focus");
        if matches!(self.components.get(&focused_name), Some(Component::Tree(_))) {
            let (sel_id, sel_idx) = self.tree_selection_of(&focused_name);
            let new_id = match self.components.get(&focused_name) {
                Some(Component::Tree(t)) if sel_idx < t.visible_ids.len().saturating_sub(1) => {
                    let ni = (sel_idx + n).min(t.visible_ids.len().saturating_sub(1));
                    t.visible_ids.get(ni).cloned().or(sel_id)
                }
                _ => sel_id,
            };
            self.apply_selection(SelectionIntent::Write {
                sink,
                tree: focused_name.clone(),
                id: new_id,
            });
            self.mark_dirty(&focused_name);
            self.pending_selection_changed = Some(focused_name);
        } else if matches!(self.components.get(&focused_name), Some(Component::View(_))) {
            let total = self.view_content_lines(&focused_name);
            let (_, rect_h) = self.view_rect_of(&focused_name).unwrap_or((0, 0));
            let cur = self.view_scroll_of(&focused_name).unwrap_or(0);
            self.apply_scroll(ScrollIntent::Write {
                sink,
                target: focused_name.clone(),
                axis: ScrollAxis::ViewV,
                position: (cur + n).min(total.saturating_sub(rect_h as usize)),
            });
            self.mark_dirty(&focused_name);
        }
    }

    /// 【R3】sink = 事件 origin。搜索词经动词代数写入事件 origin 端的数据面（SearchIntent::Write，
    /// 选中落到首条可见项是它的派生步骤）；这里只负责键入搜索后的可见副作用。
    pub fn search_focused_tree(
        &mut self,
        sink: u64,
        query: &str,
        term_width: u16,
        term_height: u16,
    ) {
        let focused_name = match self.focused_view_of(sink) {
            Some(n) => n,
            None => match &self.focus.current {
                Focus::Component(n) => n.clone(),
                Focus::None => return,
            },
        };
        // 焦点不是 Tree 时写入是空操作，后面的可见副作用与迁移前一样照常执行。
        self.apply_search(SearchIntent::Write {
            sink,
            tree: focused_name.clone(),
            query: query.to_string(),
        });

        self.broadcast_selection_changed(sink, &focused_name, term_width, term_height);
        // 【修复】常规键盘导航，传 false 保留 200ms 节流防抖
        self.emit_select_if_changed(sink, term_width, term_height, false);
        self.mark_dirty(&focused_name);
    }
    // 【新增】针对指定组件进行滚动，而非当前焦点组件
    // 【P8】鼠标滚轮在 pass 内处理（active_sink 正确）：Tree 分支的选中移动随投影落覆盖层
    pub fn scroll_target_up(&mut self, sink: u64, name: &str, n: usize) {
        self.last_error = None;
        if matches!(self.components.get(name), Some(Component::Tree(_))) {
            let (sel_id, sel_idx) = self.tree_selection_of(name);
            let new_id = match self.components.get(name) {
                Some(Component::Tree(t)) if !t.visible_ids.is_empty() && sel_idx > 0 => t
                    .visible_ids
                    .get(sel_idx.saturating_sub(n))
                    .cloned()
                    .or(sel_id),
                _ => sel_id,
            };
            self.apply_selection(SelectionIntent::Write {
                sink,
                tree: name.to_string(),
                id: new_id,
            });
            self.mark_dirty(name);
            self.pending_selection_changed = Some(name.to_string());
        } else if matches!(self.components.get(name), Some(Component::View(_))) {
            // 【S6】per-sink 演示态
            let cur = self.view_scroll_of(name).unwrap_or(0);
            self.apply_scroll(ScrollIntent::Write {
                sink,
                target: name.to_string(),
                axis: ScrollAxis::ViewV,
                position: cur.saturating_sub(n),
            });
            self.mark_dirty(name);
        }
    }

    pub fn scroll_target_down(&mut self, sink: u64, name: &str, n: usize) {
        self.last_error = None;
        if matches!(self.components.get(name), Some(Component::Tree(_))) {
            let (sel_id, sel_idx) = self.tree_selection_of(name);
            let new_id = match self.components.get(name) {
                Some(Component::Tree(t)) if sel_idx < t.visible_ids.len().saturating_sub(1) => {
                    let ni = (sel_idx + n).min(t.visible_ids.len().saturating_sub(1));
                    t.visible_ids.get(ni).cloned().or(sel_id)
                }
                _ => sel_id,
            };
            self.apply_selection(SelectionIntent::Write {
                sink,
                tree: name.to_string(),
                id: new_id,
            });
            self.mark_dirty(name);
            self.pending_selection_changed = Some(name.to_string());
        } else if matches!(self.components.get(name), Some(Component::View(_))) {
            let total = self.view_content_lines(name);
            let (_, rect_h) = self.view_rect_of(name).unwrap_or((0, 0));
            let cur = self.view_scroll_of(name).unwrap_or(0);
            self.apply_scroll(ScrollIntent::Write {
                sink,
                target: name.to_string(),
                axis: ScrollAxis::ViewV,
                position: (cur + n).min(total.saturating_sub(rect_h as usize)),
            });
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
        sink: u64,
        up: bool,
        all_rects: &[(WindowRect, String, BorderStyle, usize)],
    ) {
        self.last_error = None;

        let focused_name = match self.focused_view_of(self.sinks.active) {
            Some(n) => n,
            None => return,
        };

        // 与 WindowRenderer::content_height() 同源：rect.height - 边框纵向开销
        let content_h = all_rects
            .iter()
            .find(|(_, n, _, _)| n == &focused_name)
            .map(|(rect, _, border, _)| crate::layout::content_size(rect, *border).1 as usize)
            .unwrap_or(0);
        if content_h == 0 {
            return;
        }

        let half = (content_h / 2).max(1);
        let is_tree = matches!(self.components.get(&focused_name), Some(Component::Tree(_)));

        // 【S6】先取 per-sink 基准与内容总行数（在 components 借用之前，避免借用交叉）
        let old_tree_v = self.tree_v_scroll_of(&focused_name).unwrap_or(0);
        let old_view_v = self.view_scroll_of(&focused_name).unwrap_or(0);
        let view_total = self.view_content_lines(&focused_name);

        // 【P8】基准行取本端生效选中（components 借用前取，避免借用交叉）；选中随投影写覆盖层
        let (_, eff_sel_idx) = self.tree_selection_of(&focused_name);
        let mut new_sel: Option<Option<String>> = None;
        let mut new_tree_v: Option<usize> = None;
        if let Some(Component::Tree(t)) = self.components.get(&focused_name) {
            let len = t.visible_ids.len();
            if len == 0 {
                return;
            }

            let max_offset = len.saturating_sub(content_h);
            let base = eff_sel_idx.min(len - 1);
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

            new_sel = Some(Some(t.visible_ids[new_idx].clone()));
            // 收口：保证选中项可见，同时尽量保持它原来的屏幕行
            new_tree_v = Some(crate::ui::calc_scroll_offset(
                new_idx, len, content_h, candidate,
            ));
        } else if matches!(self.components.get(&focused_name), Some(Component::View(_))) {
            let new_v = if up {
                old_view_v.saturating_sub(half)
            } else {
                // 与旧 v.max_offset_for(content_h) 同值：总行数 - content_h（饱和）
                old_view_v
                    .saturating_add(half)
                    .min(view_total.saturating_sub(content_h))
            };
            self.apply_scroll(ScrollIntent::Write {
                sink,
                target: focused_name.clone(),
                axis: ScrollAxis::ViewV,
                position: new_v,
            });
        } else {
            return;
        }

        if let Some(nid) = new_sel {
            self.apply_selection(SelectionIntent::Write {
                sink,
                tree: focused_name.clone(),
                id: nid,
            });
        }
        if let Some(nv) = new_tree_v {
            self.apply_scroll(ScrollIntent::Write {
                sink,
                target: focused_name.clone(),
                axis: ScrollAxis::TreeV,
                position: nv,
            });
        }

        self.mark_dirty(&focused_name);
        if is_tree {
            self.pending_selection_changed = Some(focused_name);
        }
    }
}
