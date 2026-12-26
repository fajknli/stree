// src/app/data_loader.rs

use crate::app::quote_if_needed;
use crate::app::{Component, Engine};
use crate::exec;

impl Engine {
    pub fn broadcast_selection_changed(
        &mut self,
        sid: u64,
        tree_name: &str,
        _term_width: u16,
        _term_height: u16,
    ) {
        // 【P9】焦点与选中都读本端生效层（原全局 focus.current + t.get_selected_entity）：
        // flush/broadcast 在 sink pass 内跑（active_sink 正确）——本端 j/k 后 View 预览
        // 跟随本端选中刷新；P8 后全局层只由 operator 写入，再读它会拿冻结的旧值。
        // 无覆盖端逐位回到旧全局行为。
        let is_focused_tree = self.focused_view_of(sid).as_deref() == Some(tree_name);

        if !is_focused_tree {
            return;
        }

        let selected_entity = if let Some(Component::Tree(t)) = self.components.get(tree_name) {
            let (sel_id, _) = self.tree_selection_of(tree_name);
            sel_id
                .as_deref()
                .and_then(|id| t.dataset.entity_map.get(id))
                .cloned()
        } else {
            return;
        };

        let ids_str = selected_entity
            .as_ref()
            .map(|e| quote_if_needed(&e.id))
            .unwrap_or_default();
        let paths_str = selected_entity
            .as_ref()
            .map(|e| quote_if_needed(&e.path))
            .unwrap_or_default();
        let window_name = tree_name.to_string();
        // 【S6】视图 rect 尺寸是 per-sink 演示态：循环前快照当前活动投影的（循环内不再查）
        // 【S4】视图路径 {width}/{height} = 活动 sink 下各视图 rect（与 Engine::resolve_exec_dims(Some)
        // 同语义；因下方 iter_mut 可变借用，此处预取整表而非逐个调用）。
        let sink_rects = self
            .sinks
            .states
            .get(&sid)
            .map(|p| p.view_rect.clone())
            .unwrap_or_default();

        // 【P10】视图名快照：槽读写（sink_view_states）与组件读取（components）分两段，
        // 规避 self 双可变借用；槽内判定/写入全走本端 ViewSlot。
        let view_names: Vec<String> = self
            .components
            .iter()
            .filter(|(_, c)| matches!(c, Component::View(_)))
            .map(|(n, _)| n.clone())
            .collect();
        let mut scroll_resets: Vec<String> = Vec::new();
        let mut dirty_views = Vec::new();

        for view_name in &view_names {
            let new_cached_id = selected_entity.as_ref().map(|e| e.id.clone());

            let (width_v, height_v) = sink_rects.get(view_name).copied().unwrap_or((0, 0));
            let width_str = width_v.to_string();
            let height_str = height_v.to_string();
            let (cmd_template, shell) = match self.components.get(view_name) {
                Some(Component::View(v)) => (v.cmd_template.clone(), v.shell),
                _ => continue,
            };
            let template_args_vec = if shell {
                vec![cmd_template.clone()]
            } else {
                crate::config::split_args(&cmd_template)
            };
            let depends_on_selection = cmd_depends_on_selection(&template_args_vec);

            enum Action {
                Skip,
                Pending,
                Load,
            }
            let mut kill_pid: Option<u32> = None;
            let mut spawn_pid = None;
            let action = {
                let is_empty;
                let act;
                {
                    let slot = self
                        .sinks
                        .states
                        .entry(sid)
                        .or_default()
                        .view_data
                        .entry(view_name.clone())
                        .or_default();
                    is_empty = matches!(slot.content, crate::app::view::ViewContent::Empty);
                    if slot.cached_entity_id == new_cached_id && !is_empty {
                        act = Action::Skip;
                    } else if slot.is_loading {
                        self.pending_view_reload.insert((sid, view_name.clone()));
                        act = Action::Pending;
                    } else if !depends_on_selection && !is_empty {
                        act = Action::Skip;
                    } else {
                        // 【核心魔法】杀掉上一个还在跑的预览进程树！防止孤儿进程吃 CPU
                        kill_pid = slot.child_pid.lock().unwrap().take();
                        slot.cached_entity_id = new_cached_id.clone();
                        slot.is_loading = true;
                        spawn_pid = Some(slot.child_pid.clone());
                        act = Action::Load;
                    }
                }
                if let Some(pid) = kill_pid {
                    crate::exec::kill_process_group(pid);
                }
                act
            };

            match action {
                Action::Skip | Action::Pending => {
                    continue;
                }
                Action::Load => {
                    scroll_resets.push(view_name.clone()); // 【S6→P10】内容将变 → 仅本端滚动归零（循环尾执行）

                    let ctx = Self::build_exec_context(
                        selected_entity.as_ref(),
                        &ids_str,
                        &paths_str,
                        &window_name,
                        &width_str,
                        &height_str,
                        "",
                        None,
                    );
                    let full_cmd_args =
                        exec::replace_placeholders_in_args(&template_args_vec, &ctx);

                    if is_empty_command(&full_cmd_args) {
                        let slot = self
                            .sinks
                            .states
                            .entry(sid)
                            .or_default()
                            .view_data
                            .entry(view_name.clone())
                            .or_default();
                        slot.content = crate::app::view::ViewContent::Empty;
                        slot.is_loading = false;
                        dirty_views.push(view_name.clone());
                        continue;
                    }

                    let tx = self.async_view_tx.clone();
                    let view_name_clone = view_name.clone();
                    let target_id_clone = new_cached_id.clone();
                    let max_lines = self.max_lines;
                    // 克隆 PID 共享指针传给后台线程（本端槽专属 Arc）
                    let child_pid = spawn_pid.take().unwrap();

                    std::thread::spawn(move || {
                        let result = std::panic::catch_unwind(|| {
                            if shell {
                                crate::exec::execute_command_shell(
                                    &full_cmd_args[0],
                                    max_lines,
                                    child_pid,
                                )
                            } else {
                                crate::exec::execute_command_args(
                                    &full_cmd_args,
                                    max_lines,
                                    child_pid,
                                )
                            }
                        });
                        let (content_bytes, is_graphic) = format_command_result(result);
                        let _ = tx.send((
                            sid,
                            view_name_clone,
                            target_id_clone,
                            content_bytes,
                            is_graphic,
                        ));
                    });
                }
            }
        }
        // 【S6→P10】内容将变 → 仅本端（操作端）滚动归零；他端内容未变不再跟着清
        for n in scroll_resets {
            self.reset_view_scroll_active(&n);
        }
        for name in dirty_views {
            self.mark_dirty(&name);
        }
    }

    pub fn init_views(&mut self, sid: u64) {
        self.mark_all_dirty();
        // 【S6】per-sink rect 尺寸快照（循环内不再查）
        // 【S4】视图路径 {width}/{height} = 活动 sink 下各视图 rect（与 Engine::resolve_exec_dims(Some)
        // 同语义；因下方 iter_mut 可变借用，此处预取整表而非逐个调用）。
        let sink_rects = self
            .sinks
            .states
            .get(&sid)
            .map(|p| p.view_rect.clone())
            .unwrap_or_default();
        let view_names: Vec<String> = self
            .components
            .iter()
            .filter(|(_, c)| matches!(c, Component::View(_)))
            .map(|(n, _)| n.clone())
            .collect();
        let mut scroll_resets: Vec<String> = Vec::new();
        for view_name in &view_names {
            let (width_v, height_v) = sink_rects.get(view_name).copied().unwrap_or((0, 0));
            let width_str = width_v.to_string();
            let height_str = height_v.to_string();
            let window_name = view_name.clone();
            let (cmd_template, shell) = match self.components.get(view_name) {
                Some(Component::View(v)) => (v.cmd_template.clone(), v.shell),
                _ => continue,
            };
            let template_args_vec = if shell {
                vec![cmd_template.clone()]
            } else {
                crate::config::split_args(&cmd_template)
            };
            let depends_on_selection = cmd_depends_on_selection(&template_args_vec);
            if depends_on_selection {
                continue;
            }

            let ctx = Self::build_exec_context(
                None,
                "",
                "",
                &window_name,
                &width_str,
                &height_str,
                "",
                None,
            );
            let full_cmd_args = exec::replace_placeholders_in_args(&template_args_vec, &ctx);

            if is_empty_command(&full_cmd_args) {
                continue;
            }

            // 传入 PID 共享指针（本端槽专属）
            let child_pid = self
                .sinks
                .states
                .entry(sid)
                .or_default()
                .view_data
                .entry(view_name.clone())
                .or_default()
                .child_pid
                .clone();
            match if shell {
                exec::execute_command_shell(&full_cmd_args[0], self.max_lines, child_pid)
            } else {
                exec::execute_command_args(&full_cmd_args, self.max_lines, child_pid)
            } {
                Ok(res) => {
                    let (content_bytes, is_graphic) = format_command_result(Ok(Ok(res)));
                    // 【P10】内容写本端槽（原共享字段）
                    let slot = self
                        .sinks
                        .states
                        .entry(sid)
                        .or_default()
                        .view_data
                        .entry(view_name.clone())
                        .or_default();
                    slot.content = if is_graphic {
                        crate::app::view::ViewContent::Graphic(content_bytes)
                    } else {
                        let text = String::from_utf8_lossy(&content_bytes).to_string();
                        crate::app::view::ViewContent::Text(text)
                    };
                    slot.graphic_dirty = true;
                    scroll_resets.push(view_name.clone()); // 【S6】原 v.scroll_offset = 0
                }
                Err(e) => {
                    let (content_bytes, _) = format_command_result(Ok(Err(e)));
                    let slot = self
                        .sinks
                        .states
                        .entry(sid)
                        .or_default()
                        .view_data
                        .entry(view_name.clone())
                        .or_default();
                    slot.content = crate::app::view::ViewContent::Text(
                        String::from_utf8_lossy(&content_bytes).to_string(),
                    );
                }
            }
        }
        // 【S6】内容已加载 → 滚动归零（init 只有活动端存在，_all 与 _active 同效）
        for n in scroll_resets {
            self.reset_view_scroll_all(&n);
        }
    }

    /// 系统指令（@exit / @layout-* / @select / @title / @set-var）。
    /// 返回 true = 该帧是系统指令，已处理；false = 普通组件帧，由分发器继续。
    /// 【可见性】IPC 薄分发器在 engine/transactions.rs，这里标 `pub(in crate::app)`。
    /// `@` 指令的分发。指令词表是封闭的（I9）：
    ///   * 不以 `@` 开头的 target 是普通组件名：返回 false，由调用方按组件处理；
    ///   * 以 `@` 开头的 target 一律在这里处理完毕并返回 true（这一帧被吞掉，不再按组件解释）；
    ///   * 未知的指令、已知指令但参数不合法：发出警告（状态栏 + 日志），不产生任何副作用。
    /// 拼错指令意味着意图落空，不能无声无息。
    pub(in crate::app) fn handle_system_command(
        &mut self,
        target: &str,
        meta: &crate::ipc::FrameMeta,
        term_width: u16,
        term_height: u16,
    ) -> bool {
        if !target.starts_with('@') {
            return false;
        }
        let sink = meta.sink_or_empty();
        match target {
            "@exit" => {
                crate::signal::request_quit();
            }
            "@ping" => {}
            "@layout-reset" => {
                self.layout.window_rect_overrides.clear();
                self.layout.window_rect_overrides_dims = (0, 0); // 【P4】布局真相重建，拖拽几何 dims 戳一并失效
                self.layout.auto_overrides.clear();
                let parsed_layout = crate::layout::parse_layouts(&self.layout.layout_blueprint);
                self.layout.layout_layers = parsed_layout.layers;
                self.mark_all_dirty();
                // 【P2 修复】布局真相重建此前漏置旗标 —— v1 靠每 tick 无条件预键重算兜底；
                // 多投影时代 render_all 的 force_full 同样依赖旗标，必须显式置位。
                self.needs_relayout = true;
            }
            _ => self.handle_parameterized_command(target, &sink, term_width, term_height),
        }
        true
    }

    /// 带参数的 `@` 指令：@layout-show / @layout-hide / @select / @title / @set-var。
    /// 不带参数的指令后面跟了内容、词表之外的指令，都在这里告警。
    fn handle_parameterized_command(
        &mut self,
        target: &str,
        sink: &str,
        term_width: u16,
        term_height: u16,
    ) {
        let (word, args) = match target.split_once(' ') {
            Some((word, args)) => (word, args),
            None => (target, ""),
        };
        match word {
            "@layout-show" | "@layout-hide" => {
                let name = args.trim();
                match self.layer_index_of(name) {
                    Some(idx) => self.apply_layer_visibility(idx, word == "@layout-show"),
                    None if name.is_empty() => {
                        self.warn_operator(&format!(
                            "{word}：缺少图层或窗口名（用法：{word} <名称>）"
                        ));
                    }
                    None => {
                        self.warn_operator(&format!("{word}：没有名为「{name}」的图层或窗口"));
                    }
                }
            }
            "@select" | "@title" => {
                // <树> <参数>：第二个参数可以含空格
                let mut parts = args.splitn(2, ' ');
                let tree = parts.next().unwrap_or("");
                let arg = parts.next();
                let usage = if word == "@select" {
                    "@select <树> <id>"
                } else {
                    "@title <树> <标题>"
                };
                if tree.is_empty() || arg.is_none_or(|a| a.trim().is_empty()) {
                    self.warn_operator(&format!("{word}：参数不完整（用法：{usage}）"));
                } else if !matches!(self.components.get(tree), Some(Component::Tree(_))) {
                    self.warn_operator(&format!("{word}：{tree} 不是树组件"));
                } else if word == "@select" {
                    // 【R5】operator 的选中按作用域广播，各端按自身数据面解析：
                    // 带 --sink 只写该 client_key 的在线端；不带则写全部端与蓝本种子。
                    let scope = if sink.is_empty() {
                        crate::app::engine::write::BroadcastScope::All
                    } else {
                        crate::app::engine::write::BroadcastScope::ClientKey(sink.to_string())
                    };
                    self.operator_select(tree, arg.unwrap_or(""), scope, term_width, term_height);
                } else {
                    self.set_tree_title(tree, arg.unwrap_or(""));
                    self.mark_dirty(tree);
                }
            }
            "@set-var" => {
                // <名> <值>：值可以为空串
                let mut parts = args.splitn(2, ' ');
                match (parts.next(), parts.next()) {
                    (Some(k), Some(v)) if !k.is_empty() => {
                        self.custom_vars.insert(k.to_string(), v.to_string());
                        for (n, c) in &self.components {
                            if matches!(c, Component::StatusBar(_)) {
                                self.dirty_components.insert(n.clone());
                            }
                        }
                    }
                    _ => self.warn_operator("@set-var：参数不完整（用法：@set-var <名> <值>）"),
                }
            }
            "@exit" | "@ping" | "@layout-reset" => {
                self.warn_operator(&format!("{word} 不接受参数：「{args}」已忽略"));
            }
            _ => self.warn_operator(&format!("未知的指令 {word}（已忽略）")),
        }
    }

    pub fn trigger_reload(&mut self) {
        self.mark_all_dirty();
        let tree_names: Vec<String> = self
            .components
            .iter()
            .filter(|(_, c)| matches!(c, Component::Tree(_)))
            .map(|(k, _)| k.clone())
            .collect();

        for name in tree_names {
            let (source_cmd, shell) = if let Some(Component::Tree(t)) = self.components.get(&name) {
                (t.source_cmd.clone(), t.shell)
            } else {
                (None, false)
            };
            if let Some(cmd) = source_cmd {
                let tx = self.async_reload_tx.clone();
                let name_clone = name.clone();
                std::thread::spawn(move || {
                    let result = crate::exec::execute_reload_hook(Some(&cmd), shell);
                    let _ = tx.send((name_clone, result));
                });
            }
        }
    }
}

// ================= 命令解析辅助逻辑 =================

/// 检查命令模板是否依赖选中项
fn cmd_depends_on_selection(template_args: &[String]) -> bool {
    template_args.iter().any(|arg| {
        arg.contains("{id}")
            || arg.contains("{path}")
            || arg.contains("{display}")
            || arg.contains("{tags}")
            || arg.contains("{ids}")
            || arg.contains("{paths}")
    })
}

/// 检查命令是否为空
pub fn is_empty_command(args: &[String]) -> bool {
    args.is_empty() || (args.len() == 1 && args[0].trim().is_empty())
}

/// 统一处理命令执行结果，收口错误格式化逻辑
fn format_command_result(
    result: std::thread::Result<std::io::Result<(i32, Vec<u8>, bool)>>,
) -> (Vec<u8>, bool) {
    match result {
        Ok(Ok((code, stdout, is_graphic))) => {
            let is_blank = stdout.iter().all(|&b| b.is_ascii_whitespace());
            if code != 0 && is_blank {
                (
                    format!("[ERR] Command exited with code {}\n", code).into_bytes(),
                    false,
                )
            } else {
                (stdout, is_graphic)
            }
        }
        Ok(Err(e)) => (format!("[ERR] {}\n", e).into_bytes(), false),
        Err(_) => (b"[ERR] Background thread panicked\n".to_vec(), false),
    }
}
