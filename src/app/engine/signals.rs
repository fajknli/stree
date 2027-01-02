// src/app/engine/signals.rs
// ============================================================================
// 【Phase 1 解耦】信号发射（自 src/app/mod.rs 原样搬入，未改逻辑）
// ----------------------------------------------------------------------------
// 【Step A 已搬入】flush_pending_updates —— 每帧尾信号总入口：
//   选中广播 → select 发射 → blur 处理。
// 【Step B 已搬入（生成版替你完成，无需手动剪切）】emit / emit_select_if_changed /
//   get_keymaps_for / get_active_keymaps / process_pending_blur /
//   post_interactive_refresh —— 函数体逐字取自原 mod.rs 1472–1742 行区间。
// 不需要搬的（本就不在 mod.rs，定义在其它模块的 impl Engine 里，跨文件直接可用）：
//   broadcast_selection_changed / focused_view_of / trigger_reload /
//   activate_input / init_views。
// 可见性：原 pub 全部保持 pub；process_pending_blur 原私有 fn →
//   pub(in crate::app)（flush_pending_updates 在本文件调它）。
// use 说明：emit 用裸写 Instant::now 与 exec:: → 本文件补 use std::time::Instant;
//   与 use crate::exec;（mod.rs 里对应行闲置后，删不删都只是 warning）。
// ============================================================================
use crate::app::{Component, Engine, InternalCommand};
use crate::exec;
use std::time::Instant;

impl Engine {
    /// origin = 本轮事件来源端（I8）：信号脚本的身份注入按它取，不读共享游标。
    pub fn flush_pending_updates(&mut self, origin: u64, term_width: u16, term_height: u16) {
        if let Some(tree_name) = self.pending_selection_changed.take() {
            self.broadcast_selection_changed(origin, &tree_name, term_width, term_height);
        }
        // 【修复】键盘导航属于常规操作，传 false 保留节流防抖
        self.emit_select_if_changed(origin, term_width, term_height, false);

        // 【重构】处理失去焦点信号
        if let Some(blur_name) = self.pending_blur.take() {
            self.process_pending_blur(origin, blur_name, term_width, term_height);
        }
    }

    /// origin = 触发这个信号的端（I8）：信号脚本按它拿到 STREE_CLIENT_KEY。
    /// 没有事件来源的信号（operator 触发）传 VOID_SINK。
    pub fn emit(
        &mut self,
        origin: u64,
        signal: &'static str,
        term_width: u16,
        term_height: u16,
        force: bool,
    ) -> bool {
        // 【修复】只有 "select" 且非强制(force=false)时才走节流
        if signal == "select" && !force {
            let now = Instant::now();
            if let Some(last) = self.signals.last_emit.get(signal) {
                if now.duration_since(*last).as_millis() < 200 {
                    return false;
                }
            }
            self.signals.last_emit.insert(signal, now);
        } else if signal == "select" && force {
            // 强制发出时，更新时间戳以防后续正常节流误判
            self.signals.last_emit.insert(signal, Instant::now());
        }

        let active_keymaps_owned = self.get_active_keymaps(origin);
        let active_keymaps: Vec<Option<&str>> =
            active_keymaps_owned.iter().map(|s| s.as_deref()).collect();

        if let Some((cmd_template_args, _is_silent)) = self
            .key_bindings
            .get_signal_binding_keymap(&active_keymaps, signal)
        {
            let tree_name = self.get_active_tree_name(origin).unwrap_or_default();

            let (selected_entity, ids_str, paths_str) = if !tree_name.is_empty() {
                if let Some(data) = self.tree_data_of(origin, &tree_name) {
                    // 【P8】选中读本端生效选中（原读 t.get_selected_entity 全局字段）
                    let (sel_id, _) = self.tree_selection_of(origin, &tree_name);
                    let sel = sel_id
                        .as_deref()
                        .and_then(|id| data.dataset.entity_map.get(id))
                        .cloned();
                    let (ids, paths) = self.get_target_strings(origin, &tree_name);
                    (sel, ids, paths)
                } else {
                    (None, String::new(), String::new())
                }
            } else {
                (None, String::new(), String::new())
            };

            // 【P11】{window} 读本端生效焦点（原读全局 focus.current）：P7/P9 之后 TAB/悬停/
            // 点击把焦点写进投影覆盖层，全局层还停在旧窗 —— attach 端的信号绑定
            // （focus / click / right_click / confirm）会拿错 {window}。
            // 无覆盖端回退全局 = 前台语义逐位不变。
            let window_name = self.focused_view_of(origin).unwrap_or_default();
            // 【S4】{width}/{height} 统一走 resolve_exec_dims（事件路径 = 终端尺寸）
            let (w_str, h_str) = self.resolve_exec_dims(origin, None, term_width, term_height);
            let ctx = Self::build_exec_context(
                selected_entity.as_ref(),
                &ids_str,
                &paths_str,
                &window_name,
                &w_str,
                &h_str,
                signal,
                None,
            );

            let full_cmd_args = exec::replace_placeholders_in_args(cmd_template_args, &ctx);

            if full_cmd_args.is_empty()
                || (full_cmd_args.len() == 1 && full_cmd_args[0].trim().is_empty())
            {
                return true;
            }

            if let Some(internal_cmd) = InternalCommand::from_args(&full_cmd_args) {
                self.apply_internal_command(origin, internal_cmd);
                return true;
            }

            // 【P11】静默脚本完成不再发完成通知（原 tx.send(()) → 主循环 trigger_reload）。
            // 【P12a】按按键来源端注入 STREE_CLIENT_KEY（信号绑定同键绑定路由）；
            // 无身份 → 空 Vec，与旧版逐位一致。
            let sink_env = self.client_key_env_of(origin);
            std::thread::spawn(move || {
                let _ = exec::execute_command_silent(&full_cmd_args, &sink_env);
            });
        }
        true
    }

    /// 【S2】select 事件：载荷级去重 + 200ms 节流尾沿兜底。
    /// - 去重键与 emit 载荷同源（活动树名 + 选中 id + {ids}/{paths} 聚合串），键没变就不发；
    /// - 节流窗口内不发也不记键：flush_pending_updates 每帧调用本方法，窗口过后自动补发，
    ///   最终选中最迟 200ms 必达上游。
    /// - `force` 参数：IPC 明确意图（如 --after-select）时传 true，绕过节流；键盘导航传 false。
    /// origin = 事件来源端（I8），只用于信号脚本的身份注入。
    pub fn emit_select_if_changed(
        &mut self,
        origin: u64,
        term_width: u16,
        term_height: u16,
        force: bool,
    ) {
        let tree_name = self.get_active_tree_name(origin).unwrap_or_default();
        // 【P8 修正】用本端生效选中替代已废弃的 get_selected_entity
        let current_id = self.tree_selection_of(origin, &tree_name).0;
        let (ids_str, paths_str) = if tree_name.is_empty() {
            (String::new(), String::new())
        } else {
            self.get_target_strings(origin, &tree_name)
        };
        let key = (tree_name, current_id, ids_str, paths_str);
        // 【P8】去重键随投影分桶：双端各自选中互不吞并（共享单键会逐帧翻转 → select 洪泛）
        let dup = match self.signals.last_emitted_select_key.get(&origin) {
            Some(Some(prev)) => prev == &key,
            _ => false,
        };
        if dup {
            return;
        }

        let now = Instant::now();
        let ready = self
            .signals
            .last_emit
            .get("select")
            .map(|t| now.duration_since(*t).as_millis() >= 200)
            .unwrap_or(true);
        if !ready {
            return;
        } // 尾沿：不记键，下一帧 flush 重试

        if self.emit(origin, "select", term_width, term_height, force) {
            self.signals
                .last_emitted_select_key
                .insert(origin, Some(key));
        }
    }

    // 【新增】通用的 Keymap 解析方法，供 active 和 blur 复用
    pub fn get_keymaps_for(&self, comp_name: &str) -> Vec<Option<String>> {
        let mut keymaps: Vec<Option<String>> = Vec::new();

        let keymap_str = self
            .components
            .get(comp_name)
            .and_then(|c| match c {
                Component::Tree(t) => Some(t.keymap.as_str()),
                Component::View(v) => Some(v.keymap.as_str()),
                Component::Input(i) => Some(i.keymap.as_str()),
                _ => None,
            })
            .unwrap_or("default");

        // 【P1-2】统一优先级：组件名作用域 > 命名 keymap（从右向左）> 全局默认
        // - 未设置 / "default"  → [组件名, 全局]
        // - "default+foo"       → [组件名, foo, 全局]
        // - "foo"               → [组件名, foo]
        // - "foo+bar"           → [组件名, bar, foo]（右边的优先）
        keymaps.push(Some(comp_name.to_string()));

        let parts: Vec<&str> = keymap_str.split('+').collect();
        for part in parts.iter().rev() {
            if part.is_empty() {
                continue;
            }
            if part.eq_ignore_ascii_case("default") {
                keymaps.push(None); // None 代表全局默认包
            } else {
                keymaps.push(Some(part.to_string()));
            }
        }
        keymaps
    }

    pub fn get_active_keymaps(&self, origin: u64) -> Vec<Option<String>> {
        let active_comp_name = if let Some(layer) = self.overlay_stack.last() {
            Some(layer.source.clone())
        } else {
            // 【focus-fix】原读全局 focus.current —— TAB/点击/悬停只写本端覆盖层(P7/P9),
            // 全局滞留在旧窗口: 窗口前缀绑定 ("LeftTree:focus=" / "RightTree:-=") 会匹配到
            // 你【离开】的窗口而不是你【所在】的窗口 (书签跳转永远进 A 窗格的根因)。
            // 改读本端生效焦点, 与按键路径的 {window} 占位符 (event_handler P9) 同源。
            self.focused_view_of(origin)
        };

        if let Some(comp_name) = active_comp_name {
            self.get_keymaps_for(&comp_name)
        } else {
            vec![None]
        }
    }

    /// 提取失去焦点信号的处理逻辑，集中管理挂起状态
    /// origin = 触发这次失焦的端（I8）；由 flush_pending_updates 按本轮事件来源端传入。
    pub(in crate::app) fn process_pending_blur(
        &mut self,
        origin: u64,
        blur_name: String,
        term_width: u16,
        term_height: u16,
    ) {
        let blur_keymaps_owned = self.get_keymaps_for(&blur_name);
        let blur_keymaps: Vec<Option<&str>> =
            blur_keymaps_owned.iter().map(|s| s.as_deref()).collect();
        let binding = self
            .key_bindings
            .get_signal_binding_keymap(&blur_keymaps, "blur");

        if let Some((cmd_template_args, _is_silent)) = binding {
            // 【S4】{width}/{height} 统一走 resolve_exec_dims（事件路径 = 终端尺寸）
            let (w_str, h_str) = self.resolve_exec_dims(origin, None, term_width, term_height);
            let ctx =
                Self::build_exec_context(None, "", "", &blur_name, &w_str, &h_str, "blur", None);
            let full_cmd_args = crate::exec::replace_placeholders_in_args(cmd_template_args, &ctx);

            // 复用内部指令直连魔法！零延迟同步执行 UI 状态变更
            if let Some(internal_cmd) = InternalCommand::from_args(&full_cmd_args) {
                self.apply_internal_command(origin, internal_cmd);
                // 【P12a】blur 信号的静默执行同样带按键来源端身份（无身份 → 空切片 = 旧版环境）
                let sink_env = self.client_key_env_of(origin);
                let _ = crate::exec::execute_command_silent(&full_cmd_args, &sink_env);
            }
        }
    }
}
