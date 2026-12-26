// src/app/event_handler.rs
use crate::app::data_loader::is_empty_command;
use crate::app::engine::write::{FocusIntent, SearchIntent};
use crate::app::view::ViewContent;
use crate::app::{Component, Engine, InternalCommand};
use crate::exec;
use crate::layout::{BorderStyle, WindowRect};
use crossterm::event::{KeyCode, KeyEvent, MouseButton, MouseEvent, MouseEventKind};

impl Engine {
    /// 处理单个键盘事件，返回 true 表示请求退出程序
    ///
    /// 【R3】sink = 事件 origin（前台为本地 sink，daemon 为上报该按键的投影）。
    /// 选中写入经动词代数落到这个端，不读 sinks.active。
    pub fn handle_key_event(
        &mut self,
        sink: u64,
        key: &KeyEvent,
        all_rects: &[(WindowRect, String, BorderStyle, usize)],
        columns: u16,
        rows: u16,
    ) -> bool {
        if key.kind != crossterm::event::KeyEventKind::Press {
            return false;
        }

        if self.drag.resize_target.is_some() {
            if key.code == KeyCode::Esc {
                self.drag.resize_target = None;
            }
            return false;
        }

        if self.last_error.is_some() {
            self.last_error = None;
        }

        // 1. 构建 Keymap 继承链
        let active_keymaps_owned = self.get_active_keymaps(sink);
        let active_keymaps: Vec<Option<&str>> =
            active_keymaps_owned.iter().map(|s| s.as_deref()).collect();

        // 2. 查找按键绑定
        let mut binding_opt =
            self.prepare_key_binding_args_keymap(sink, &active_keymaps, key, columns, rows);

        // 3. 输入框激活时的防穿透逻辑
        if !self.overlay_stack.is_empty() {
            let has_scoped_binding = self
                .key_bindings
                .get_keymap_strict(&active_keymaps, key)
                .is_some();
            if !has_scoped_binding {
                binding_opt = None; // 丢弃全局绑定，让它掉进 handle_input_key
            }
        }

        if let Some((full_cmd_args, is_silent)) = binding_opt {
            if let Some(internal_cmd) = InternalCommand::from_args(&full_cmd_args) {
                match internal_cmd {
                    // 【语义修正 v2.1】动词不再随进程形态变形：
                    // __EXIT__ 任何形态都是"关闭我的界面" —— 前台退主循环；daemon 断开当前投影（会话继续）。
                    // __DAEMON_EXIT__ 是唯一的键盘终结动词，只对 daemon 生效，且仅当用户显式绑定时存在。
                    InternalCommand::Exit => {
                        if self.is_daemon {
                            self.client_detach_requested = true; // 主循环消费：断开投影，daemon 存活
                        } else {
                            return true; // 通知 main_loop 退出
                        }
                    }
                    InternalCommand::DaemonExit => {
                        if self.is_daemon {
                            return true; // 通知 daemon 主循环退出 → 统一 daemon_shutdown
                        }
                        self.set_status_notice(
                            "__DAEMON_EXIT__ 仅限 daemon 使用；前台退出请用 __EXIT__",
                        );
                    }
                    InternalCommand::Esc => {
                        self.handle_esc_action(sink, all_rects, columns, rows);
                    }
                    InternalCommand::Tab => self.handle_tab(sink, columns, rows),
                    InternalCommand::Expand => self.toggle_expand(sink),
                    InternalCommand::Up => self.move_up(sink),
                    InternalCommand::Down => self.move_down(sink),
                    InternalCommand::Top => self.jump_to_top(sink),
                    InternalCommand::Bottom => self.jump_to_bottom(sink),
                    InternalCommand::Enter => {
                        if let Some(_layer) = self.overlay_stack.last().cloned() {
                            if let Some((input_name, result)) = self.handle_input_key(*key) {
                                // 【重构】调用提取的方法
                                self.handle_input_key_result(
                                    sink,
                                    &input_name,
                                    result,
                                    all_rects,
                                    columns,
                                    rows,
                                );
                            }
                        } else {
                            self.toggle_expand(sink);
                            self.emit(sink, "confirm", columns, rows, false);
                        }
                    }
                    InternalCommand::ActivateInput(name) => {
                        self.activate_input(&name, "");
                    }
                    InternalCommand::ToggleLayout(name) => self.toggle_layout_visible(&name),
                    InternalCommand::ShowLayout(name) => self.set_layout_visible(&name, true),
                    InternalCommand::HideLayout(name) => self.set_layout_visible(&name, false),
                    InternalCommand::ScrollLeft => self.scroll_left(sink),
                    InternalCommand::ScrollRight => self.scroll_right(sink),
                    InternalCommand::ScrollHalfUp => self.scroll_half_page(sink, true, all_rects),
                    InternalCommand::ScrollHalfDown => {
                        self.scroll_half_page(sink, false, all_rects)
                    }
                    InternalCommand::CycleLayer => self.cycle_layer(sink, all_rects),
                    InternalCommand::FocusLeft => self.focus_direction(sink, "left", all_rects),
                    InternalCommand::FocusRight => self.focus_direction(sink, "right", all_rects),
                    InternalCommand::FocusUp => self.focus_direction(sink, "up", all_rects),
                    InternalCommand::FocusDown => self.focus_direction(sink, "down", all_rects),
                    InternalCommand::CloseOverlay(name) => self.close_overlay(&name),
                    InternalCommand::CloseTopOverlay => self.close_top_overlay(),
                    InternalCommand::Noop => { /* 什么都不做，成功吞掉按键！ */ }
                }
                // 【S3】键盘导航可能改变 selected_idx/visible_ids/v_scroll，统一重算焦点 Tree 的 v_scroll。
                // 渲染只读 v_scroll（render_tree_comp 已删回写），所以这里必须调。
                // 只覆盖 internal_cmd 命中的路径；execute_binding/未绑定键由主循环渲染前的
                // recalc_all_tree_scrolls 兜底（幂等，重复调无害）。
                let focused = self.focused_view_of(sink);
                if let Some(name) = focused {
                    if matches!(self.components.get(&name), Some(Component::Tree(_))) {
                        self.recalc_tree_scroll(&name, all_rects);
                    }
                }
            } else {
                crate::runner::execute_binding(
                    self,
                    sink,
                    &full_cmd_args,
                    is_silent,
                    columns,
                    rows,
                );
            }
        } else {
            // 未查到绑定的按键
            if let Some(_layer) = self.overlay_stack.last().cloned() {
                if let Some((input_name, result)) = self.handle_input_key(*key) {
                    // 【重构】调用提取的方法
                    self.handle_input_key_result(
                        sink,
                        &input_name,
                        result,
                        all_rects,
                        columns,
                        rows,
                    );
                }
            }
        }
        false
    }

    /// 处理单个鼠标事件（S3 拆分：原主体挪入 _inner，所有 return 路径统一经过末尾的 v_scroll 重算）
    ///
    /// 【R3】sink = 事件 origin，同 [`Engine::handle_key_event`]。
    pub fn handle_mouse_event(
        &mut self,
        sink: u64,
        mouse_event: &MouseEvent,
        all_rects: &[(WindowRect, String, BorderStyle, usize)],
        columns: u16,
        rows: u16,
        scroll_step: u8,
        layout_changed: bool,
    ) {
        if !self.mouse.enabled {
            return;
        }

        self.handle_mouse_event_inner(
            sink,
            mouse_event,
            all_rects,
            columns,
            rows,
            scroll_step,
            layout_changed,
        );

        // 【S3】鼠标点击/滚轮可能改变 selected_idx/v_scroll，统一重算焦点 Tree。
        // inner 里有多个 return（悬停拦截/拖拽收尾/边缘命中），入口处兜住所有路径；
        // 幂等，与主循环渲染前的 recalc_all_tree_scrolls 重复调无害。
        // 【P9】读本端生效焦点（原全局 focus.current）：与点击写入面同源。
        let focused = self.focused_view_of(sink);
        if let Some(name) = focused {
            if matches!(self.components.get(&name), Some(Component::Tree(_))) {
                self.recalc_tree_scroll(&name, all_rects);
            }
        }
    }

    /// handle_mouse_event 的原主体（S3 拆分，逻辑未动）
    fn handle_mouse_event_inner(
        &mut self,
        sink: u64,
        mouse_event: &MouseEvent,
        all_rects: &[(WindowRect, String, BorderStyle, usize)],
        columns: u16,
        rows: u16,
        scroll_step: u8,
        layout_changed: bool,
    ) {
        let mut sorted_rects: Vec<_> = all_rects.iter().collect();
        sorted_rects.sort_by(|a, b| b.3.cmp(&a.3));

        let mut sorted_edges: Vec<_> = self.drag.cached_edges.clone();
        sorted_edges.sort_by(|a, b| b.z_index.cmp(&a.z_index));

        // 1. 悬停获取焦点
        if matches!(mouse_event.kind, MouseEventKind::Moved) {
            if self.handle_mouse_hover(
                sink,
                mouse_event,
                &sorted_rects,
                layout_changed,
                columns,
                rows,
            ) {
                return;
            }
        }

        // 2. 鼠标释放处理拖拽收尾
        if matches!(mouse_event.kind, MouseEventKind::Up(_)) {
            // 只处理窗口调整
            if self.drag.resize_target.is_some() {
                if let Some(crate::app::DragTarget::ResizeFloating(_, _)) = &self.drag.resize_target
                {
                    // 【P5b】浮窗收尾：最终几何折算画布百分比 + 清锚点/overrides（内含 mark_all_dirty）
                    self.commit_floating_drag(columns, rows);
                } else if let Some(crate::app::DragTarget::ResizeEdge(_, _, _)) =
                    &self.drag.resize_target
                {
                    let has_dragged = self.drag.last_col != self.drag.start_col
                        || self.drag.last_row != self.drag.start_row;
                    if has_dragged {
                        self.force_recalculate_percentages(all_rects);
                    }
                    self.layout.window_rect_overrides.clear();
                    self.mark_all_dirty();
                }
                self.drag.resize_target = None;
                self.drag.owner_sid = None; // 【P4】归属随 drag 终结复位（下一次 Down 重新归属）
                return;
            }
        }

        // 3. 拖拽中实时记录坐标并应用尺寸变更
        if self.drag.resize_target.is_some() {
            if let MouseEventKind::Drag(MouseButton::Left) = mouse_event.kind {
                self.handle_drag_motion(mouse_event, columns, rows);
            }
            return;
        }

        // 4. 碰撞检测
        let mut hit_floating_edge = false;
        let mut hit_floating_inside = false;

        if let MouseEventKind::Down(MouseButton::Left) = mouse_event.kind {
            let (edge_hit, inside) =
                self.layout
                    .check_floating_edge_hit(mouse_event.column, mouse_event.row, all_rects);
            hit_floating_inside = inside;

            if let Some((win_name, edge_mask, init_x, init_y, w, h)) = edge_hit {
                // 【P7 / R3】点击归属本端：焦点写事件 origin 端的覆盖层
                self.apply_focus(FocusIntent::Write {
                    sink,
                    target: Some(win_name.clone()),
                });
                self.mark_dirty(&win_name);

                self.drag.resize_target = Some(crate::app::DragTarget::ResizeFloating(
                    win_name.clone(),
                    edge_mask,
                ));
                self.drag.start_col = mouse_event.column;
                self.drag.start_row = mouse_event.row;
                self.drag.last_col = mouse_event.column;
                self.drag.last_row = mouse_event.row;
                self.drag.initial_width = w;
                self.drag.initial_height = h;
                self.drag.initial_anchor_x = init_x;
                self.drag.initial_anchor_y = init_y;
                hit_floating_edge = true;
            }
        }

        if hit_floating_edge {
            return;
        }

        let mut hit_edge = None;
        if !hit_floating_inside {
            for edge in &sorted_edges {
                let in_x = mouse_event.column >= edge.hit_rect.start_col
                    && mouse_event.column < edge.hit_rect.start_col + edge.hit_rect.width;
                let in_y = mouse_event.row >= edge.hit_rect.start_row
                    && mouse_event.row < edge.hit_rect.start_row + edge.hit_rect.height;

                if in_x && in_y {
                    hit_edge = Some(edge.clone());
                    break;
                }
            }
        }

        let mut in_intersection = false;
        for &(x, y) in &self.drag.cached_intersections {
            if (mouse_event.column == x || mouse_event.column == x - 1)
                && (mouse_event.row == y || mouse_event.row == y - 1)
            {
                in_intersection = true;
                break;
            }
        }

        if !in_intersection {
            if let Some(edge) = hit_edge {
                if let MouseEventKind::Down(MouseButton::Left) = mouse_event.kind {
                    let primary_id = edge.primary_id.clone();
                    let neighbor_id = edge.neighbor_id.clone();
                    let dir = edge.direction;

                    // 【P7 / R3】点击归属本端：焦点写事件 origin 端的覆盖层
                    self.apply_focus(FocusIntent::Write {
                        sink,
                        target: Some(primary_id.clone()),
                    });
                    self.mark_dirty(&primary_id);

                    let r1 = self
                        .layout
                        .get_node_current_bbox(&primary_id, columns, rows)
                        .map(|(r, _)| r)
                        .unwrap_or_default();
                    let r2 = self
                        .layout
                        .get_node_current_bbox(&neighbor_id, columns, rows)
                        .map(|(r, _)| r)
                        .unwrap_or_default();

                    self.drag.is_restructured = false;
                    self.drag.resize_target = Some(crate::app::DragTarget::ResizeEdge(
                        primary_id,
                        neighbor_id,
                        dir,
                    ));
                    self.drag.start_col = mouse_event.column;
                    self.drag.start_row = mouse_event.row;
                    self.drag.last_col = mouse_event.column;
                    self.drag.last_row = mouse_event.row;
                    self.drag.initial_t1_rect = r1;
                    self.drag.initial_t2_rect = r2;
                    return;
                }
            }
        }

        // 5. 窗口内容区命中逻辑
        // 清理越界或已松开的 View 内容拖拽
        if let Some(drag_name) = &self.drag.content_drag_view {
            let mut still_in_content = false;
            if let Some((rect, _, border, _)) = all_rects.iter().find(|(_, n, _, _)| n == drag_name)
            {
                let (inner_w, inner_h) = crate::layout::content_size(rect, *border);
                let left_offset = if *border == BorderStyle::Box { 1 } else { 0 };
                let top_offset = if *border != BorderStyle::None { 1 } else { 0 };
                let content_rect = WindowRect {
                    start_col: rect.start_col + left_offset,
                    start_row: rect.start_row + top_offset,
                    width: inner_w,
                    height: inner_h,
                };
                if mouse_event.column >= content_rect.start_col
                    && mouse_event.column < content_rect.start_col + content_rect.width
                    && mouse_event.row >= content_rect.start_row
                    && mouse_event.row < content_rect.start_row + content_rect.height
                {
                    still_in_content = true;
                }
            }

            // 如果鼠标移出了内容区，或者用户松开了左键 (Up)，则清除拖拽状态
            if !still_in_content || matches!(mouse_event.kind, MouseEventKind::Up(_)) {
                self.drag.content_drag_view = None;
            }
        }
        self.handle_content_click(sink, mouse_event, &sorted_rects, columns, rows, scroll_step);
    }
    // 【新增】判断是否为搜索输入框
    fn is_search_input(&self, name: &str) -> bool {
        self.components
            .get(name)
            .map(|c| matches!(c, Component::Input(i) if i.is_search))
            .unwrap_or(false)
    }

    // 【新增】提取输入结果处理逻辑
    fn handle_input_key_result(
        &mut self,
        sink: u64,
        input_name: &str,
        result: crate::app::input::InputKeyResult,
        all_rects: &[(WindowRect, String, BorderStyle, usize)],
        columns: u16,
        rows: u16,
    ) {
        match result {
            crate::app::input::InputKeyResult::Submitted(text) => {
                // 移除多余的 & 符号
                if self.is_search_input(input_name) {
                    self.search_focused_tree(sink, &text, columns, rows);
                } else {
                    self.submit_input(sink, input_name, &text, columns, rows);
                }
                self.close_overlay(input_name);
                // 【S3】搜索提交改变 visible_ids/selected_idx，重算焦点 Tree 的 v_scroll（幂等）
                let focused = self.focused_view_of(sink);
                if let Some(name) = focused {
                    if matches!(self.components.get(&name), Some(Component::Tree(_))) {
                        self.recalc_tree_scroll(&name, all_rects);
                    }
                }
            }
            crate::app::input::InputKeyResult::Cancelled => {
                self.close_overlay(input_name);
                if self.is_search_input(input_name) {
                    // 【P8】生效焦点（P7c 双层）。清搜索写事件 origin 端的数据面
                    // （SearchIntent::Write），「选中跳到首项」是它的派生步骤（S13）；
                    // 本来就没有搜索时什么都不动。
                    if let Some(focused_name) = self.focused_view_of(sink) {
                        let result = self.apply_search(SearchIntent::Write {
                            sink,
                            tree: focused_name.clone(),
                            query: String::new(),
                        });
                        if result.applied > 0 {
                            self.pending_selection_changed = Some(focused_name);
                        }
                    }
                    self.mark_all_dirty();
                }
                // 【S3】搜索取消（直接改 selected_idx/visible_ids），重算焦点 Tree 的 v_scroll（幂等）
                let focused = self.focused_view_of(sink);
                if let Some(name) = focused {
                    if matches!(self.components.get(&name), Some(Component::Tree(_))) {
                        self.recalc_tree_scroll(&name, all_rects);
                    }
                }
            }
            crate::app::input::InputKeyResult::Updated => {
                if self.is_search_input(input_name) {
                    // 移除多余的 & 符号
                    if let Some(buffer) = self.components.get(input_name).map(|c| {
                        if let Component::Input(i) = c {
                            i.buffer.clone()
                        } else {
                            String::new()
                        }
                    }) {
                        self.search_focused_tree(sink, &buffer, columns, rows);
                    }
                }
                // 【S3】搜索实时过滤改变 visible_ids/selected_idx，重算焦点 Tree 的 v_scroll（幂等）
                let focused = self.focused_view_of(self.sinks.active);
                if let Some(name) = focused {
                    if matches!(self.components.get(&name), Some(Component::Tree(_))) {
                        self.recalc_tree_scroll(&name, all_rects);
                    }
                }
            }
        }
    }
    pub fn prepare_key_binding_args_keymap(
        &self,
        sink: u64,
        keymaps: &[Option<&str>],
        key: &crossterm::event::KeyEvent,
        term_width: u16,
        term_height: u16,
    ) -> Option<(Vec<String>, bool)> {
        let (cmd_template_args, is_silent) = self.key_bindings.get_keymap(keymaps, key)?;

        // 【P1-1】绑定查找与占位符上下文解耦：无 Tree 的布局也能触发内部命令。
        // 只有真正包含 {id}/{path} 的脚本命令才会拿到空字符串。
        let tree_name = self.get_active_tree_name();
        let tree_comp = tree_name.as_deref().and_then(|n| self.components.get(n));
        let (selected_entity, ids_str, paths_str) = if let Some(Component::Tree(t)) = tree_comp {
            // 【P9】选中读本端生效选中（原 t.get_selected_entity 全局字段）：P8 后全局层
            // 只由 operator 写入，键绑定命令载荷 {id}/{path} 再读它会永远命中初始化首项
            // ——"j/k 高亮在动、命令永远打第一项"的病根。
            let tn = tree_name.as_deref().unwrap();
            let (sel_id, _) = self.tree_selection_of(tn);
            let sel = sel_id
                .as_deref()
                .and_then(|id| t.dataset.entity_map.get(id));
            let (ids, paths) = self.get_target_strings(tn);
            (sel, ids, paths)
        } else {
            (None, String::new(), String::new())
        };

        // 【P9】{window} 占位符读本端生效焦点（原全局 focus.current，与选中同源）
        let window_name = self.focused_view_of(sink).unwrap_or_default();

        // 【S4】{width}/{height} 统一走 resolve_exec_dims（事件路径 = 终端尺寸）
        let (w_str, h_str) = self.resolve_exec_dims(None, term_width, term_height);
        let ctx = Self::build_exec_context(
            selected_entity,
            &ids_str,
            &paths_str,
            &window_name,
            &w_str,
            &h_str,
            "",
            None,
        );
        let full_cmd_args = exec::replace_placeholders_in_args(cmd_template_args, &ctx);
        if is_empty_command(&full_cmd_args) {
            None
        } else {
            Some((full_cmd_args, *is_silent))
        }
    }
    /// 提取 Esc 键的处理逻辑，降低 handle_key_event 圈复杂度
    fn handle_esc_action(
        &mut self,
        sink: u64,
        all_rects: &[(WindowRect, String, BorderStyle, usize)],
        columns: u16,
        rows: u16,
    ) {
        if !self.overlay_stack.is_empty() {
            self.close_top_overlay();
        } else {
            let mut hid_layer = false;
            // 【P9】读本端生效焦点（原全局 focus.current）：Esc 收起的是用户正看着的那层
            if let Some(name) = self.focused_view_of(sink) {
                if let Some((_, _, _, z)) = all_rects.iter().find(|(_, n, _, _)| n == &name) {
                    if *z > 0 {
                        self.set_layout_visible(&name, false);
                        hid_layer = true;
                    }
                }
            }
            if !hid_layer {
                let mut cleared_search = false;
                let tree_names: Vec<String> = self
                    .components
                    .iter()
                    .filter(|(_, c)| matches!(c, Component::Tree(_)))
                    .map(|(name, _)| name.clone())
                    .collect();
                for name in tree_names {
                    // Esc 清搜索：写事件 origin 端的数据面（SearchIntent::Write），
                    // 「选中跳到首项」是它的派生步骤（S14）；没有搜索可清的树什么都不动。
                    let result = self.apply_search(SearchIntent::Write {
                        sink,
                        tree: name.clone(),
                        query: String::new(),
                    });
                    if result.applied > 0 {
                        self.pending_selection_changed = Some(name);
                        cleared_search = true;
                    }
                }
                if cleared_search {
                    self.mark_all_dirty();
                    // 【S3】Esc 清搜索改变 visible_ids/selected_idx，重算焦点 Tree 的 v_scroll；
                    // 非焦点 Tree 的清搜索由主循环 recalc_all_tree_scrolls 兜底（幂等）
                    let focused = self.focused_view_of(self.sinks.active);
                    if let Some(name) = focused {
                        if matches!(self.components.get(&name), Some(Component::Tree(_))) {
                            self.recalc_tree_scroll(&name, all_rects);
                        }
                    }
                } else {
                    self.emit(sink, "quit_request", columns, rows, false);
                }
            }
        }
    }
    /// 提取拖拽中实时尺寸计算的逻辑，降低 handle_mouse_event 圈复杂度
    fn handle_drag_motion(&mut self, mouse_event: &MouseEvent, columns: u16, rows: u16) {
        // 【P4】dims 戳先置位：本函数写入的 overrides / runtime 画布锚点按本端尺寸生效
        self.layout.window_rect_overrides_dims = (columns, rows);
        self.drag.last_col = mouse_event.column;
        self.drag.last_row = mouse_event.row;

        // 【新增】如果是浮动窗口拖拽，直接在此处计算并应用尺寸
        if let Some(crate::app::DragTarget::ResizeFloating(name, mask)) =
            &self.drag.resize_target.clone()
        {
            // 必须使用 i32 计算 delta，因为可以向左/向上拖动
            let delta_x = self.drag.last_col as i32 - self.drag.start_col as i32;
            let delta_y = self.drag.last_row as i32 - self.drag.start_row as i32;

            let mut new_x = self.drag.initial_anchor_x as i32;
            let mut new_y = self.drag.initial_anchor_y as i32;
            let mut new_w = self.drag.initial_width as i32;
            let mut new_h = self.drag.initial_height as i32;

            if mask & 1 != 0 {
                // Left
                new_x += delta_x;
                new_w -= delta_x;
            }
            if mask & 2 != 0 {
                // Right
                new_w += delta_x;
            }
            if mask & 4 != 0 {
                // Top
                new_y += delta_y;
                new_h -= delta_y;
            }
            if mask & 8 != 0 {
                // Bottom
                new_h += delta_y;
            }

            // 碰撞检测与最小尺寸限制
            let term_w = columns as i32;
            let term_h = rows as i32;
            const MIN_W: i32 = 2;
            const MIN_H: i32 = 2;

            if new_w < MIN_W {
                new_w = MIN_W;
            }
            if new_h < MIN_H {
                new_h = MIN_H;
            }
            if new_x < 0 {
                new_x = 0;
            }
            if new_y < 0 {
                new_y = 0;
            }
            if new_x + new_w > term_w {
                new_w = term_w - new_x;
            }
            if new_y + new_h > term_h {
                new_h = term_h - new_y;
            }

            let final_x = new_x as u16;
            let final_y = new_y as u16;
            let final_w = new_w as u16;
            let final_h = new_h as u16;

            // 覆盖窗口本身的尺寸声明
            self.layout.window_rect_overrides.insert(
                name.clone(),
                crate::layout::WindowSize::Absolute2D(final_w, final_h),
            );

            // 覆盖画布尺寸（维持锚点）
            let name_clone = name.clone();
            for layer in &mut self.layout.layout_layers {
                if crate::app::engine::layout::LayoutEngine::layout_contains_window(
                    layer,
                    &name_clone,
                ) {
                    layer.runtime_rect_override = Some(crate::layout::WindowRect {
                        start_col: final_x,
                        start_row: final_y,
                        width: final_w,
                        height: final_h,
                    });
                }
            }
        }
    }

    /// 【P5b】浮窗拖拽收尾：把最终几何（画布锚点，拖拽端 cells）折算为画布百分比写入层，
    /// 清掉画布锚点与该窗口的 overrides —— 全端（含拖拽端）改按百分比渲染，尺寸无关收敛。
    /// 只动当前拖拽目标所在的层（他层不碰）；无运动收尾（点边不拖）时无锚点可折，自然空转。
    pub fn commit_floating_drag(&mut self, columns: u16, rows: u16) {
        let target = match self.drag.resize_target {
            Some(crate::app::DragTarget::ResizeFloating(ref name, _)) => name.clone(),
            _ => return,
        };
        if columns == 0 || rows == 0 {
            return;
        }
        for layer in &mut self.layout.layout_layers {
            if crate::app::engine::layout::LayoutEngine::layout_contains_window(layer, &target) {
                if let Some(r) = layer.runtime_rect_override {
                    layer.float_pct = Some((
                        r.start_col as f64 / columns as f64,
                        r.start_row as f64 / rows as f64,
                        r.width as f64 / columns as f64,
                        r.height as f64 / rows as f64,
                    ));
                    layer.runtime_rect_override = None;
                }
            }
        }
        // 【P10】保留该窗口的 Absolute2D 物理钉死（拖拽中写入的拖后尺寸）：float_pct 只驱动
        // "层"画布矩形，窗内 Auto 子窗尺寸仍靠 overrides —— 若清掉，重排时 Auto 落 fallback
        // （P9 后）或内容钳高（P9 前）→ 释放/点击边框即跳变缩小甚至消失。
        // 钉死几何优先于自适应；@layout-reset 仍整体清除回规格。
        self.needs_relayout = true;
        self.mark_all_dirty();
    }

    /// 处理窗口内容区的点击、滚动与标记逻辑
    /// 【R3】sink = 事件 origin：点选与滚轮驱动的选中写落到这个端。
    fn handle_content_click(
        &mut self,
        sink: u64,
        mouse_event: &MouseEvent,
        sorted_rects: &[&(WindowRect, String, BorderStyle, usize)],
        columns: u16,
        rows: u16,
        scroll_step: u8,
    ) {
        for (rect, name, border, _z) in sorted_rects.iter() {
            let in_x = mouse_event.column >= rect.start_col
                && mouse_event.column < rect.start_col + rect.width;
            let in_y =
                mouse_event.row >= rect.start_row && mouse_event.row < rect.start_row + rect.height;
            if !in_x || !in_y {
                continue;
            }

            if let Some(Component::StatusBar(_)) = self.components.get(name) {
                continue;
            }

            let is_press = matches!(
                mouse_event.kind,
                MouseEventKind::Down(MouseButton::Left) | MouseEventKind::Down(MouseButton::Right)
            );

            if is_press {
                // 【防线】如果点击的是 nofocus 组件，不夺焦
                if !self.is_unfocusable(name) {
                    // 【P9】鼠标点击是本端操作：焦点写走 set_focus_for_active_sink（P7 双层写入）。
                    // 原直写全局 focus.current 绕过覆盖层 —— TAB（写覆盖层）与点击（写全局）
                    // 各写一层，出现"TAB 视觉切了数据面不切 / 点击数据面切了视觉不切"的双源倒挂。
                    // 变化判定改读本端生效焦点（覆盖层存在时旧的全局比较会漏判变化）。
                    let old_eff = self.focused_view_of(self.sinks.active);
                    self.set_focus_for_sink(sink, name);

                    if old_eff.as_deref() != Some(name.as_str()) {
                        if let Some(old_name) = &old_eff {
                            self.mark_dirty(old_name);
                        }
                        self.mark_dirty(name);
                        for (n, c) in &self.components {
                            if matches!(c, Component::StatusBar(_)) {
                                self.dirty_components.insert(n.clone());
                            }
                        }
                        if let Some(Component::Tree(t)) = self.components.get(name) {
                            if t.focus_to_fire {
                                self.emit(sink, "focus", columns, rows, false);
                            }
                        }
                    }
                }

                if self.has_active_input() {
                    self.cancel_input();
                }
            }

            match self.components.get(name) {
                Some(Component::Tree(_)) => {
                    let click_to_fire = if let Some(Component::Tree(t)) = self.components.get(name)
                    {
                        t.click_to_fire
                    } else {
                        false
                    };
                    let (_target_idx, clicked_id, _visible_len, tree_name) =
                        if let Some(Component::Tree(t)) = self.components.get(name) {
                            // 【P1-4】点击映射跟边框走，不再硬编码 Box 的 overhead
                            let (_inner_w, inner_h) = crate::layout::content_size(rect, *border);
                            let max_rows = inner_h as usize;
                            let top_offset = match border {
                                BorderStyle::None => 0,
                                _ => 1,
                            };
                            // 【S6】v_scroll 用 per-sink 演示态（components 为不可变借用，&self 读安全）
                            let old_v = self.tree_v_scroll_of(name).unwrap_or(0);
                            // 【P8】基准行取本端生效选中（原读 t.selected_idx 全局字段）
                            let (_, sel_idx_eff) = self.tree_selection_of(name);
                            let scroll_offset = crate::ui::calc_scroll_offset(
                                sel_idx_eff,
                                t.visible_ids.len(),
                                max_rows,
                                old_v,
                            );
                            let target_idx = scroll_offset
                                + mouse_event
                                    .row
                                    .saturating_sub(rect.start_row.saturating_add(top_offset))
                                    as usize;
                            let is_valid_click = target_idx < t.visible_ids.len();
                            let clicked_id = if is_valid_click {
                                Some(t.visible_ids[target_idx].clone())
                            } else {
                                None
                            };
                            (
                                target_idx,
                                clicked_id,
                                t.visible_ids.len(),
                                name.to_string(),
                            )
                        } else {
                            (0, None, 0, String::new())
                        };

                    match mouse_event.kind {
                        MouseEventKind::Down(MouseButton::Left) => {
                            if let Some(ref cid) = clicked_id {
                                let now = std::time::Instant::now();

                                // 【修复】增加面板校验，name 是 &String，要转成 &str 比较
                                let same_pane =
                                    self.mouse.last_clicked_pane.as_deref() == Some(name.as_str());
                                let is_double_click = self
                                    .mouse
                                    .last_click_time
                                    .map_or(false, |t| now.duration_since(t).as_millis() < 300)
                                    && same_pane
                                    && self.mouse.last_clicked_id.as_deref() == Some(cid.as_str());

                                // 必须更新面板记录和ID记录
                                self.mouse.last_clicked_pane = Some(name.to_string());
                                self.mouse.last_clicked_id = Some(cid.clone());
                                self.mouse.last_click_time = Some(now);

                                if is_double_click {
                                    self.select_id_for_sink(sink, &tree_name, cid);
                                    self.toggle_expand(sink);
                                    self.emit(sink, "confirm", columns, rows, false);
                                    self.mouse.last_click_time = None;
                                } else {
                                    self.select_id_for_sink(sink, &tree_name, cid);
                                    self.mouse.last_click_time = Some(now);
                                    self.mouse.last_clicked_id = Some(cid.clone());
                                    if click_to_fire {
                                        self.emit(sink, "click", columns, rows, false);
                                    }
                                }
                            }
                        }
                        MouseEventKind::Down(MouseButton::Right) => {
                            if let Some(ref cid) = clicked_id {
                                if let Some(Component::Tree(t)) = self.components.get(&tree_name) {
                                    if let Some(_e) = t.dataset.entity_map.get(cid) {
                                        self.select_id_for_sink(sink, &tree_name, cid);
                                        self.emit(sink, "right_click", columns, rows, false);
                                    }
                                }
                            }
                        }
                        MouseEventKind::ScrollUp => {
                            self.scroll_target_up(sink, name, scroll_step as usize);
                        }
                        MouseEventKind::ScrollDown => {
                            self.scroll_target_down(sink, name, scroll_step as usize);
                        }
                        MouseEventKind::Up(_) => {
                            self.drag.resize_target = None;
                            self.mark_dirty(&tree_name);
                        }
                        MouseEventKind::Drag(MouseButton::Right) => {
                            if let Some(ref cid) = clicked_id {
                                if let Some(Component::Tree(t)) = self.components.get(&tree_name) {
                                    if let Some(_e) = t.dataset.entity_map.get(cid) {
                                        self.select_id_for_sink(sink, &tree_name, cid);
                                        self.emit(sink, "right_click", columns, rows, false);
                                    }
                                }
                            }
                            // 【终极防御】拖拽期间，随时打断左键的双击计时器，彻底防止幽灵双击 cd！
                            self.mouse.last_click_time = None;
                        }
                        _ => {}
                    }
                }
                Some(Component::View(v)) => {
                    // ↓ 新增：计算内容区矩形 (排除边框)
                    let (inner_w, inner_h) = crate::layout::content_size(rect, *border);
                    let left_offset = if *border == BorderStyle::Box { 1 } else { 0 };
                    let top_offset = if *border != BorderStyle::None { 1 } else { 0 };
                    let content_rect = WindowRect {
                        start_col: rect.start_col + left_offset,
                        start_row: rect.start_row + top_offset,
                        width: inner_w,
                        height: inner_h,
                    };
                    let in_content = mouse_event.column >= content_rect.start_col
                        && mouse_event.column < content_rect.start_col + content_rect.width
                        && mouse_event.row >= content_rect.start_row
                        && mouse_event.row < content_rect.start_row + content_rect.height;

                    // 检查 per-sink 内容是否为纯文本 (Sixel/Pixels 不允许拖拽)
                    let is_text = self
                        .sinks
                        .get_active()
                        .and_then(|pvs| pvs.view_data.get(name))
                        .map(|slot| matches!(slot.content, ViewContent::Text(_)))
                        .unwrap_or(false);

                    // 如果声明了 dragscroll，且在内容区内，且是文本
                    if v.dragscroll && in_content && is_text {
                        match mouse_event.kind {
                            MouseEventKind::Down(MouseButton::Left) => {
                                // 直接通过 sinks 获取当前投影的滚动偏移
                                let pvs = self.sinks.get_active();
                                let current_v = pvs
                                    .and_then(|p| p.view_scroll.get(name).copied())
                                    .unwrap_or(0);
                                let current_h = pvs
                                    .and_then(|p| p.view_h_scroll.get(name).copied())
                                    .unwrap_or(0);

                                self.drag.content_drag_view = Some(name.clone());
                                self.drag.content_drag_start_col = mouse_event.column;
                                self.drag.content_drag_start_row = mouse_event.row;
                                self.drag.content_drag_start_v_scroll = current_v;
                                self.drag.content_drag_start_h_scroll = current_h;
                                return;
                            }
                            MouseEventKind::Drag(MouseButton::Left) => {
                                if self.drag.content_drag_view.as_deref() == Some(name) {
                                    // 1. 计算鼠标移动的 Delta (行和列)
                                    let delta_row = mouse_event.row as i32
                                        - self.drag.content_drag_start_row as i32;
                                    let delta_col = mouse_event.column as i32
                                        - self.drag.content_drag_start_col as i32;

                                    // 2. 映射到滚动偏移 (向上/向左拖拽 = 增加 scroll offset)
                                    let new_v = (self.drag.content_drag_start_v_scroll as i32
                                        - delta_row)
                                        .max(0)
                                        as usize;
                                    let new_h = (self.drag.content_drag_start_h_scroll as i32
                                        - delta_col)
                                        .max(0)
                                        as usize;

                                    // 3. 获取当前投影状态和尺寸
                                    let pvs = self.sinks.get_active().unwrap();
                                    let max_rows = pvs
                                        .view_rect
                                        .get(name)
                                        .map(|(_, h)| *h as usize)
                                        .unwrap_or(0);
                                    let max_cols = pvs
                                        .view_rect
                                        .get(name)
                                        .map(|(w, _)| *w as usize)
                                        .unwrap_or(0);

                                    // 4. 垂直边界钳制 (按总行数计算)
                                    let total_lines = pvs
                                        .view_data
                                        .get(name)
                                        .map(|slot| match &slot.content {
                                            crate::app::view::ViewContent::Text(text) => {
                                                text.lines().count()
                                            }
                                            _ => 1,
                                        })
                                        .unwrap_or(1);
                                    let max_v = total_lines.saturating_sub(max_rows);

                                    // 5. 水平边界钳制 (按缓存的最宽行计算，O(1) 零开销！)
                                    let max_content_width = pvs
                                        .view_data
                                        .get(name)
                                        .map(|slot| slot.max_line_width)
                                        .unwrap_or(0);
                                    let max_h = max_content_width.saturating_sub(max_cols);

                                    // 6. 应用钳制后的值
                                    let clamped_v = new_v.min(max_v);
                                    let clamped_h = new_h.min(max_h);

                                    // 7. 写入 per-sink 演示态并标记脏区
                                    self.sinks
                                        .active_pvs_mut()
                                        .view_scroll
                                        .insert(name.clone(), clamped_v);
                                    self.sinks
                                        .active_pvs_mut()
                                        .view_h_scroll
                                        .insert(name.clone(), clamped_h);
                                    self.mark_dirty(name);
                                    return; // 拦截事件，阻止传递给其他逻辑
                                }
                            }
                            _ => {}
                        }
                    }

                    // 原有的滚轮逻辑保持不变
                    match mouse_event.kind {
                        MouseEventKind::ScrollUp => {
                            self.scroll_target_up(sink, name, scroll_step as usize);
                        }
                        MouseEventKind::ScrollDown => {
                            self.scroll_target_down(sink, name, scroll_step as usize);
                        }
                        _ => {}
                    }
                }
                _ => {}
            }
            break;
        }
    }

    /// 处理鼠标悬停获取焦点的逻辑
    fn handle_mouse_hover(
        &mut self,
        sink: u64,
        mouse_event: &MouseEvent,
        sorted_rects: &[&(WindowRect, String, BorderStyle, usize)],
        layout_changed: bool,
        columns: u16,
        rows: u16,
    ) -> bool {
        if layout_changed {
            return true;
        }
        for (rect, name, _, _) in sorted_rects.iter() {
            let in_x = mouse_event.column >= rect.start_col
                && mouse_event.column < rect.start_col + rect.width;
            let in_y =
                mouse_event.row >= rect.start_row && mouse_event.row < rect.start_row + rect.height;

            if in_x && in_y {
                // 【修改】扩展免疫防线：StatusBar 和 开启了 no_hover 的组件均不抢夺焦点
                if self.is_hover_immune(name) || self.is_unfocusable(name) {
                    break;
                }

                // 【P9】同点击路径：悬停夺焦是本端操作，写走 set_focus_for_active_sink，
                // 变化判定读本端生效焦点（原直写全局 focus.current 的双源倒挂同款修复）
                if self.focused_view_of(self.sinks.active).as_deref() != Some(name.as_str()) {
                    let old_eff = self.focused_view_of(self.sinks.active);
                    self.set_focus_for_sink(sink, name);

                    if let Some(old_name) = &old_eff {
                        self.mark_dirty(old_name);
                    }
                    self.mark_dirty(name);

                    for (n, c) in &self.components {
                        if matches!(c, Component::StatusBar(_)) {
                            self.dirty_components.insert(n.clone());
                        }
                    }

                    if let Some(Component::Tree(t)) = self.components.get(name) {
                        if t.focus_to_fire {
                            self.emit(sink, "focus", columns, rows, false);
                        }
                    }
                }
                break;
            }
        }
        true
    }
}
