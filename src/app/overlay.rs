// src/app/overlay.rs
use crate::app::data_loader::is_empty_command;
use crate::app::input::InputKeyResult;
use crate::app::{Component, Engine, OverlayLayer};
use crossterm::event::KeyModifiers;

impl Engine {
    pub fn has_active_input(&self) -> bool {
        !self.overlay_stack.is_empty()
    }

    /// 【阶段 2-2】sink = 激活输入框的端：提示语模板里的 {stree_idx}/{stree_visible} 等按该端投影展开。
    pub fn activate_input(&mut self, sink: u64, name: &str, initial_text: &str) {
        // 1. 前置处理：如果是配置文件中的静态 prompt，执行变量替换
        if initial_text.is_empty() {
            let computed_prefix = if let Some(Component::Input(input)) = self.components.get(name) {
                let mut p = input.prompt_template.clone();

                // 【新增】支持在输入框提示语中读取外部 @set-var 变量
                for (k, v) in &self.custom_vars {
                    p = p.replace(&format!("{{stree_var_{}}}", k), v);
                }

                // 【P8】生效焦点树 + 本端生效选中（原 get_focused_tree_state 全局焦点 + 组件字段）：
                // 输入框提示语的 {stree_idx}/{stree_targets} 随本端选中走
                if let Some(tree_name) = self.get_active_tree_name(sink) {
                    if let Some(Component::Tree(_)) = self.components.get(&tree_name) {
                        let (sel_id, sel_idx) = self.tree_selection_of(sink, &tree_name);
                        // 计算真实目标数量：引擎不再持有 marked_ids，直接用选中项回退
                        let target_count = if sel_id.is_some() { 1 } else { 0 };
                        p = p.replace("{stree_targets}", &target_count.to_string());
                        p = p.replace("{stree_marked}", "0"); // 引擎无知于标记
                        p = p.replace("{stree_idx}", &(sel_idx + 1).to_string());
                        p = p.replace(
                            "{stree_total}",
                            &self
                                .tree_data_of(sink, &tree_name)
                                .map(|d| d.dataset.entities.len())
                                .unwrap_or(0)
                                .to_string(),
                        );
                        p = p.replace(
                            "{stree_visible}",
                            &self.visible_ids_of(sink, &tree_name).len().to_string(),
                        );
                    } else {
                        p = p.replace("{stree_targets}", "0");
                        p = p.replace("{stree_marked}", "0");
                        p = p.replace("{stree_idx}", "0");
                        p = p.replace("{stree_total}", "0");
                        p = p.replace("{stree_visible}", "0");
                    }
                } else {
                    p = p.replace("{stree_targets}", "0");
                    p = p.replace("{stree_marked}", "0");
                    p = p.replace("{stree_idx}", "0");
                    p = p.replace("{stree_total}", "0");
                    p = p.replace("{stree_visible}", "0");
                }
                Some(p)
            } else {
                None
            };

            if let Some(p) = computed_prefix {
                if let Some(Component::Input(input)) = self.components.get_mut(name) {
                    input.prefix = p;
                }
            }
        }

        // 2. 激活并提取 target_override，避免双重借用
        let target_override_opt =
            if let Some(Component::Input(input)) = self.components.get_mut(name) {
                if !initial_text.is_empty() {
                    input.prefix = initial_text.to_string();
                }
                input.activate();
                input.target_override.clone()
            } else {
                None
            };

        // 3. 标记脏并压栈
        if target_override_opt.is_some() {
            self.mark_all_dirty();
            if let Some(target) = target_override_opt {
                self.overlay_stack.push(OverlayLayer {
                    source: name.to_string(),
                    target: target,
                });
            }
        }
    }

    pub fn cancel_input(&mut self) {
        if let Some(layer) = self.overlay_stack.last() {
            let name = layer.source.clone();
            self.close_overlay(&name);
        }
    }

    // 显式关闭指定覆盖者
    pub fn close_overlay(&mut self, name: &str) {
        self.overlay_stack.retain(|layer| layer.source != name);
        if let Some(comp) = self.components.get_mut(name) {
            if let Component::Input(i) = comp {
                i.deactivate();
                self.mark_all_dirty();
            }
        }
    }

    // 关闭栈顶覆盖者
    pub fn close_top_overlay(&mut self) {
        if let Some(layer) = self.overlay_stack.pop() {
            if let Some(comp) = self.components.get_mut(&layer.source) {
                if let Component::Input(i) = comp {
                    i.deactivate();
                    self.mark_all_dirty();
                }
            }
        }
    }

    pub fn handle_input_key(
        &mut self,
        key: crossterm::event::KeyEvent,
    ) -> Option<(String, InputKeyResult)> {
        if let Some(layer) = self.overlay_stack.last().cloned() {
            let input_name = layer.source;

            if let Some(Component::Input(input)) = self.components.get_mut(&input_name) {
                // 瞬时模式：按下任意字符键立即提交，其他键取消
                if input.is_instant {
                    if let crossterm::event::KeyCode::Char(c) = key.code {
                        return Some((input_name, InputKeyResult::Submitted(c.to_string())));
                    } else {
                        return Some((input_name, InputKeyResult::Cancelled));
                    }
                }

                // 普通输入模式逻辑
                match key.code {
                    crossterm::event::KeyCode::Esc => {
                        return Some((input_name, InputKeyResult::Cancelled));
                    }
                    crossterm::event::KeyCode::Enter => {
                        let submitted = input.buffer.clone();
                        return Some((input_name, InputKeyResult::Submitted(submitted)));
                    }
                    crossterm::event::KeyCode::Backspace => {
                        if input.buffer.is_empty() {
                            return Some((input_name, InputKeyResult::Cancelled));
                        } else {
                            input.backspace();
                        }
                    }
                    crossterm::event::KeyCode::Left => input.move_left(),
                    crossterm::event::KeyCode::Right => input.move_right(),
                    crossterm::event::KeyCode::Home => input.move_home(),
                    crossterm::event::KeyCode::End => input.move_end(),
                    crossterm::event::KeyCode::Char(c) => {
                        if key.modifiers.contains(KeyModifiers::CONTROL) && c == 'u' {
                            input.clear();
                        } else if key.modifiers.contains(KeyModifiers::CONTROL) && c == 'a' {
                            input.move_home();
                        } else if key.modifiers.contains(KeyModifiers::CONTROL) && c == 'e' {
                            input.move_end();
                        }
                        // 【新增 Vim/Emacs 风格快捷键】
                        else if key.modifiers.contains(KeyModifiers::CONTROL) && c == 'k' {
                            input.kill_to_end();
                        } else if key.modifiers.contains(KeyModifiers::ALT) && c == 'f' {
                            input.move_word_forward();
                        } else if key.modifiers.contains(KeyModifiers::ALT) && c == 'b' {
                            input.move_word_backward();
                        } else {
                            input.insert_char(c);
                        }
                    }
                    _ => {}
                }
                // 普通按键操作后，标记 dirty 以刷新光标位置
                self.mark_all_dirty();
                return Some((input_name, InputKeyResult::Updated));
            }
        }
        None
    }

    // 统一的输入提交执行器
    /// sink = 事件 origin 端（I8）：提交命令按它路由 RUN 帧、注入脚本身份。
    pub fn submit_input(
        &mut self,
        sink: u64,
        input_name: &str,
        text: &str,
        term_width: u16,
        term_height: u16,
    ) {
        let (template_opt, is_silent) =
            if let Some(Component::Input(input)) = self.components.get(input_name) {
                (input.on_submit.clone(), input.on_submit_is_silent)
            } else {
                return;
            };

        if let Some(template) = template_opt {
            let args = crate::config::split_args(&template);

            // 【P9】生效树名 + 本端生效选中（原全局 focus.current + t.get_selected_entity）：
            // 输入提交载荷 {id}/{path}/{window} 来自本端焦点树的本端选中实体
            let tree_name = self.get_active_tree_name(sink).unwrap_or_default();

            // 【重构后】直接调用提取的方法，干净利落！
            let (selected_entity, ids_str, paths_str) = if !tree_name.is_empty() {
                if let Some(data) = self.tree_data_of(sink, &tree_name) {
                    let (sel_id, _) = self.tree_selection_of(sink, &tree_name);
                    let sel = sel_id
                        .as_deref()
                        .and_then(|id| data.dataset.entity_map.get(id))
                        .cloned();
                    let (ids, paths) = self.get_target_strings(sink, &tree_name);
                    (sel, ids, paths)
                } else {
                    (None, String::new(), String::new())
                }
            } else {
                (None, String::new(), String::new())
            };

            let window_name = self.focused_view_of(sink).unwrap_or_default();

            // 【S4】{width}/{height} 统一走 resolve_exec_dims（事件路径 = 终端尺寸）
            let (w_str, h_str) = self.resolve_exec_dims(sink, None, term_width, term_height);
            let ctx = Self::build_exec_context(
                selected_entity.as_ref(),
                &ids_str,
                &paths_str,
                &window_name,
                &w_str,
                &h_str,
                "",
                Some(&[("input", text)]),
            );

            let full_cmd_args = crate::exec::replace_placeholders_in_args(&args, &ctx);
            if !is_empty_command(&full_cmd_args) {
                crate::runner::execute_binding(
                    self,
                    sink,
                    &full_cmd_args,
                    is_silent,
                    term_width,
                    term_height,
                );
            }
        }
    }
}
