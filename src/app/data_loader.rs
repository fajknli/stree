// src/app/data_loader.rs

use crate::app::{Engine, Component};
use crate::exec;
use std::collections::HashSet;
use crate::app::quote_if_needed;

impl Engine {
    pub fn broadcast_selection_changed(&mut self, tree_name: &str, _term_width: u16, _term_height: u16) {
        // 【P9】焦点与选中都读本端生效层（原全局 focus.current + t.get_selected_entity）：
        // flush/broadcast 在 sink pass 内跑（active_sink 正确）——本端 j/k 后 View 预览
        // 跟随本端选中刷新；P8 后全局层只由 operator 写入，再读它会拿冻结的旧值。
        // 无覆盖端逐位回到旧全局行为。
        let is_focused_tree = self.effective_focused_view().as_deref() == Some(tree_name);
        if !is_focused_tree { return; }

        let selected_entity = if let Some(Component::Tree(t)) = self.components.get(tree_name) {
            let (sel_id, _) = self.tree_selection_of(tree_name);
            sel_id.as_deref().and_then(|id| t.dataset.entity_map.get(id)).cloned()
        } else { return; };

        let ids_str = selected_entity.as_ref().map(|e| quote_if_needed(&e.id)).unwrap_or_default();
        let paths_str = selected_entity.as_ref().map(|e| quote_if_needed(&e.path)).unwrap_or_default();
        let window_name = tree_name.to_string();
        // 【S6】视图 rect 尺寸是 per-sink 演示态：循环前快照当前活动投影的（循环内不再查）
        // 【S4】视图路径 {width}/{height} = 活动 sink 下各视图 rect（与 Engine::resolve_exec_dims(Some)
        // 同语义；因下方 iter_mut 可变借用，此处预取整表而非逐个调用）。
        let sink_rects = self.sink_view_states.get(&self.active_sink)
            .map(|p| p.view_rect.clone()).unwrap_or_default();

        let sid = self.active_sink;
        // 【P10】视图名快照：槽读写（sink_view_states）与组件读取（components）分两段，
        // 规避 self 双可变借用；槽内判定/写入全走本端 ViewSlot。
        let view_names: Vec<String> = self.components.iter()
            .filter(|(_, c)| matches!(c, Component::View(_)))
            .map(|(n, _)| n.clone()).collect();
        let mut scroll_resets: Vec<String> = Vec::new();
        let mut dirty_views = Vec::new();

        for view_name in &view_names {
            let new_cached_id = selected_entity.as_ref().map(|e| e.id.clone());

            let (width_v, height_v) = sink_rects.get(view_name).copied().unwrap_or((0, 0));
            let width_str = width_v.to_string();
            let height_str = height_v.to_string();
            let template_args_vec = match self.components.get(view_name) {
                Some(Component::View(v)) => crate::config::split_args(&v.cmd_template),
                _ => continue,
            };
            let depends_on_selection = cmd_depends_on_selection(&template_args_vec);

            enum Action { Skip, Pending, Load }
            let mut kill_pid: Option<u32> = None;
            let mut spawn_pid = None;
            let action = {
                let is_empty;
                let act;
                {
                    let slot = self.sink_view_states.entry(sid).or_default().view_data.entry(view_name.clone()).or_default();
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
                Action::Skip | Action::Pending => { continue; }
                Action::Load => {
                    scroll_resets.push(view_name.clone()); // 【S6→P10】内容将变 → 仅本端滚动归零（循环尾执行）

                    let ctx = Self::build_exec_context(
                        selected_entity.as_ref(), &ids_str, &paths_str, &window_name,
                        &width_str, &height_str, "", None
                    );
                    let full_cmd_args = exec::replace_placeholders_in_args(&template_args_vec, &ctx);

                    if is_empty_command(&full_cmd_args) {
                        let slot = self.sink_view_states.entry(sid).or_default().view_data.entry(view_name.clone()).or_default();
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
                            crate::exec::execute_command_args(&full_cmd_args, max_lines, child_pid)
                        });
                        let (content_bytes, is_graphic) = format_command_result(result);
                        let _ = tx.send((sid, view_name_clone, target_id_clone, content_bytes, is_graphic));
                    });
                }
            }
        }
        // 【S6→P10】内容将变 → 仅本端（操作端）滚动归零；他端内容未变不再跟着清
        for n in scroll_resets { self.reset_view_scroll_active(&n); }
        for name in dirty_views { self.mark_dirty(&name); }
    }

    pub fn init_views(&mut self) {
        self.mark_all_dirty();
        // 【S6】per-sink rect 尺寸快照（循环内不再查）
        // 【S4】视图路径 {width}/{height} = 活动 sink 下各视图 rect（与 Engine::resolve_exec_dims(Some)
        // 同语义；因下方 iter_mut 可变借用，此处预取整表而非逐个调用）。
        let sink_rects = self.sink_view_states.get(&self.active_sink)
            .map(|p| p.view_rect.clone()).unwrap_or_default();
        let sid = self.active_sink;
        let view_names: Vec<String> = self.components.iter()
            .filter(|(_, c)| matches!(c, Component::View(_)))
            .map(|(n, _)| n.clone()).collect();
        let mut scroll_resets: Vec<String> = Vec::new();
        for view_name in &view_names {
            let (width_v, height_v) = sink_rects.get(view_name).copied().unwrap_or((0, 0));
            let width_str = width_v.to_string();
            let height_str = height_v.to_string();
            let window_name = view_name.clone();
            let template_args_vec = match self.components.get(view_name) {
                Some(Component::View(v)) => crate::config::split_args(&v.cmd_template),
                _ => continue,
            };
            let depends_on_selection = cmd_depends_on_selection(&template_args_vec);
            if depends_on_selection {
                continue;
            }

            let ctx = Self::build_exec_context(None, "", "", &window_name, &width_str, &height_str, "", None);
            let full_cmd_args = exec::replace_placeholders_in_args(&template_args_vec, &ctx);

            if is_empty_command(&full_cmd_args) { continue; }

            // 传入 PID 共享指针（本端槽专属）
            let child_pid = self.sink_view_states.entry(sid).or_default()
                .view_data.entry(view_name.clone()).or_default().child_pid.clone();
            match exec::execute_command_args(&full_cmd_args, self.max_lines, child_pid) {
                Ok(res) => {
                    let (content_bytes, is_graphic) = format_command_result(Ok(Ok(res)));
                    // 【P10】内容写本端槽（原共享字段）
                    let slot = self.sink_view_states.entry(sid).or_default()
                        .view_data.entry(view_name.clone()).or_default();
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
                    let slot = self.sink_view_states.entry(sid).or_default()
                        .view_data.entry(view_name.clone()).or_default();
                    slot.content = crate::app::view::ViewContent::Text(String::from_utf8_lossy(&content_bytes).to_string());
                }
            }
        }
        // 【S6】内容已加载 → 滚动归零（init 只有活动端存在，_all 与 _active 同效）
        for n in scroll_resets { self.reset_view_scroll_all(&n); }
    }

    /// 【P13 Clean Slate】IPC 入口：data + select + title 同帧原子提交。
    /// 一个 handler 栈内完成：数据落地 → meta.select 覆盖 → meta.title 落地 →
    /// revalidate/broadcast —— 渲染管线只见到收敛态，h 键三帧三渲染的中间帧闪烁根治。
    /// meta 以极简键值对串随帧携带（sink=…|select=…|title=…，解析在 ipc::read_frame）。
    pub fn handle_ipc_update(&mut self, target: &str, data: &str, meta: &crate::ipc::FrameMeta, term_width: u16, term_height: u16) {
        let sink = meta.sink_or_empty();
        if self.handle_system_command(target, meta, term_width, term_height) {
            return;
        }

        if let Some(comp) = self.components.get_mut(target) {
            match comp {
                Component::Tree(t) => {
                    if !sink.is_empty() {
                        self.handle_tree_partition_update(target, sink, data, meta, term_width, term_height);
                        return;
                    }
                    let cursor = std::io::Cursor::new(data.to_string());
                    if let Ok(mut new_dataset) = crate::protocol::parse_entities(cursor) {
                        new_dataset.relations = if let Some(p) = &t.relations_path {
                            crate::protocol::parse_relations(Some(p)).unwrap_or_default()
                        } else {
                            t.dataset.relations.clone()
                        };
                        new_dataset.child_index = crate::protocol::build_child_index(&new_dataset.relations);

                        // 【修复闪烁】记录旧的选中状态
                        let old_selected_id = t.selected_id.clone();
                        let old_selected_idx = t.selected_idx;

                        t.dataset = new_dataset;
                        t.root_tree = crate::tree::build_tree(&t.dataset);
                        let valid_ids: HashSet<_> = t.dataset.entity_map.keys().cloned().collect();
                        t.expanded_ids.retain(|id| valid_ids.contains(id));
                        t.search_query = None;
                        t.rebuild_visible_ids();

                        if let Some(id) = old_selected_id {
                            if valid_ids.contains(&id) {
                                // 如果旧 ID 依然有效，正常选中
                                t.select_id(&id);
                            } else {
                                // 【核心修复】旧 ID 失效时（如 cd up 后子目录 ID 改变），不立即回退到顶部 (idx=0)。
                                // 保留旧的 idx (限制在新数据集的有效范围内)，等待脚本随后的 @select 命令覆盖。
                                // 这消除了“先跳到顶部，再跳回目标”的中间帧渲染。
                                let safe_idx = old_selected_idx.min(t.visible_ids.len().saturating_sub(1));
                                t.selected_idx = safe_idx;
                                t.selected_id = t.visible_ids.get(safe_idx).cloned();
                            }
                        } else if let Some(first_id) = t.visible_ids.first().cloned() {
                            t.select_id(&first_id);
                        }

                        // 【P13】meta.select 原子覆盖：排在旧选中保持之后 —— 脚本意图最终生效。
                        // 数据与选中同帧收敛，不再依赖后续 @select 帧（先跳顶部再跳目标的中间帧消失）。
                        if let Some(sel) = &meta.select {
                            if valid_ids.contains(sel) {
                                t.select_id(sel);
                            } else {
                                // 失效不静默：debug 日志 + 安全回退（保留旧 idx，钳制到新数据集）
                                eprintln!("[stree-engine] IPC meta select: id '{}' 不在新数据集中，回退安全位置", sel);
                                let safe_idx = t.selected_idx.min(t.visible_ids.len().saturating_sub(1));
                                t.selected_idx = safe_idx;
                                t.selected_id = t.visible_ids.get(safe_idx).cloned();
                            }
                        }

                        // 【P13】meta.title 原子应用（全局 title_override，决策④渲染期回退语义）
                        if let Some(new_title) = &meta.title {
                            t.title_override = Some(new_title.clone());
                        }

                        // 【P8】全局选中已按新数据集解析；各端自己的选中覆盖逐端重解析
                        let target_for_revalidate = target.to_string();
                        self.revalidate_tree_selection_all(&target_for_revalidate);
                        // 【P13b】meta.select 覆盖层同步（修复 cd-up 高亮停在旧行）：
                        // 上面只写了全局层（t.select_id），但渲染读 tree_selection_of =
                        // 本端覆盖 || 全局 —— j/k 导航过的端有覆盖层，全局选中被遮住；
                        // revalidate 又只按覆盖层旧值重解析（旧 id 失效 → resolve_selection
                        // 契约 idx 钳制原行），从不读 meta.select → 高亮留在旧行。
                        // 修法与分区路径 step 2.5 同款：revalidate 之后把全部活动端的该树
                        // 覆盖层强制对齐到 sel（必须排在 revalidate 之后，否则被它按旧
                        // 覆盖值重解析冲掉），随后的 broadcast 只见最终选中。
                        if let Some(sel) = &meta.select {
                            if valid_ids.contains(sel) {
                                let resolved: Vec<(u64, Option<String>, usize)> = {
                                    let Some(Component::Tree(t)) = self.components.get(target) else { return };
                                    self.sink_view_states.iter().map(|(sid, p)| {
                                        let cur_idx = p.tree_selected_idx.get(target).copied().unwrap_or(0);
                                        let (nid, nidx) = t.resolve_selection(sel, cur_idx);
                                        (*sid, nid, nidx)
                                    }).collect()
                                };
                                for (sid, nid, nidx) in resolved {
                                    if let Some(p) = self.sink_view_states.get_mut(&sid) {
                                        p.tree_selected.insert(target.to_string(), nid);
                                        p.tree_selected_idx.insert(target.to_string(), nidx);
                                    }
                                }
                            }
                        }
                        let target_owned = target.to_string();
                        self.broadcast_selection_changed(&target_owned, term_width, term_height);
                        // 【修复】IPC 单帧原子更新是明确意图，必须绕过 200ms 节流强制发出 select 信号
                        self.emit_select_if_changed(term_width, term_height, true);
                        // 【拆分 load】IPC 刷新 Tree 数据后，触发 reload 信号。
                        // 此时带有完整的选中载荷，脚本可据此刷新依赖该树的预览或状态。
                        self.emit("reload", term_width, term_height, false);
                    } else if meta.select.is_some() || meta.title.is_some() {
                        // 事务性：data 解析失败 → meta 不半应用，留痕
                        eprintln!("[stree-engine] IPC: data 载荷解析失败，同帧 meta 未应用");
                    }
                    self.mark_dirty(target);
                }
                Component::View(v) => {
                    let _ = v;
                    // 【Pixels】meta.pixels 存在且 base64 解出足够字节 → 像素帧；否则纯文本。
                    // 解码失败不静默画烂：回退 Text（producer 配错时看得见乱码而不是黑屏）。
                    let decoded = meta.pixels_dims().and_then(|(w, h)| {
                        crate::ipc::b64_decode(data).and_then(|rgba| {
                            if rgba.len() >= w as usize * h as usize * 4 {
                                Some(crate::app::view::ViewContent::Pixels { w, h, rgba })
                            } else { None }
                        })
                    });
                    // 【P10】@update 属 operator 面：写所有端的槽（原共享内容全局生效语义保持）
                    let sids: Vec<u64> = self.sink_view_states.keys().cloned().collect();
                    for sid in sids {
                        let slot = self.sink_view_states.entry(sid).or_default()
                            .view_data.entry(target.to_string()).or_default();
                        slot.content = decoded.clone().unwrap_or_else(|| {
                            crate::app::view::ViewContent::Text(data.to_string())
                        });
                        slot.cached_entity_id = None;
                        slot.is_loading = false;
                    }
                    // 【B方案修复】流式更新 (stream=1) 绝对不清零滚动，否则 30fps 推送会让视图永远锁在顶部。
                    // 一次性更新 (stream=None) 保持旧语义：新内容来了，旧滚动位置无意义，全部归零。
                    if meta.stream.as_deref() != Some("1") {
                        self.reset_view_scroll_all(target);
                    }
                    self.mark_dirty(target);
                }
                Component::StatusBar(s) => {
                    s.message = Some(data.to_string());
                    s.message_expire = Some(std::time::Instant::now() + std::time::Duration::from_secs(3));
                    self.mark_dirty(target);
                }
                _ => {}
            }
        }
    }

    fn handle_system_command(&mut self, target: &str, meta: &crate::ipc::FrameMeta, term_width: u16, term_height: u16) -> bool {
        let sink = meta.sink_or_empty();
        match target {
            "@exit" => {
                crate::signal::request_quit();
                true
            }
            "@ping" => true,
            "@layout-reset" => {
                self.window_rect_overrides.clear();
                self.window_rect_overrides_dims = (0, 0); // 【P4】布局真相重建，拖拽几何 dims 戳一并失效
                self.auto_overrides.clear();
                let parsed_layout = crate::layout::parse_layouts(&self.layout_blueprint);
                self.layout_layers = parsed_layout.layers;
                self.mark_all_dirty();
                // 【P2 修复】布局真相重建此前漏置旗标 —— v1 靠每 tick 无条件预键重算兜底；
                // 多投影时代 render_all 的 force_full 同样依赖旗标，必须显式置位。
                self.needs_relayout = true;
                true
            }
            _ => {
                if let Some(layer_name) = target.strip_prefix("@layout-show ") {
                    self.set_layout_visible(layer_name.trim(), true);
                    true
                } else if let Some(layer_name) = target.strip_prefix("@layout-hide ") {
                    self.set_layout_visible(layer_name.trim(), false);
                    true
                } else if let Some(args) = target.strip_prefix("@select ") {
                    let parts: Vec<&str> = args.splitn(2, ' ').collect();
                    if parts.len() == 2 {
                        if sink.is_empty() {
                            self.select_id(parts[0], parts[1]);
                        } else {
                            // 【P12b】--sink 定向选中：写该 client_key 活动端的覆盖层，解析基准 =
                            // 该端实际渲染的数据面。P10 遗留竞态（IPC 处理时 active_sink 是上一个
                            // pass 的残留值）的显式修复形态 —— 不传 --sink 的旧脚本保持旧路径。
                            self.select_id_for_client_key(parts[0], parts[1], sink, term_width, term_height);
                        }
                    }
                    true
                } else if let Some(args) = target.strip_prefix("@title ") {
                    let parts: Vec<&str> = args.splitn(2, ' ').collect();
                    if parts.len() == 2 {
                        if let Some(Component::Tree(t)) = self.components.get_mut(parts[0]) {
                            t.title_override = Some(parts[1].to_string());
                            self.mark_dirty(parts[0]);
                        }
                    }
                    true
                } else if let Some(args) = target.strip_prefix("@set-var ") {
                    let mut parts = args.splitn(2, ' ');
                    if let (Some(k), Some(v)) = (parts.next(), parts.next()) {
                        self.custom_vars.insert(k.to_string(), v.to_string());
                        for (n, c) in &self.components {
                            if matches!(c, Component::StatusBar(_)) {
                                self.dirty_components.insert(n.clone());
                            }
                        }
                    }
                    true
                } else {
                    false // 【新增】如果以上系统命令都不匹配，说明是普通组件，返回 false
                }
            }
        }
    }

    /// 【P12b】`stree update <Tree> --sink <client_key>`：写该 client_key 的数据分区。
    /// 分层原则（§3.3）：引擎拥有全局数据面与 reload；分区是脚本用 IPC 维护的私有缓存 ——
    /// 本路径绝不写全局 dataset/root_tree/selected_id，也不触发 trigger_reload。
    /// 【P13 Clean Slate】meta.select 在分区播种之后、广播之前原子覆盖（脚本意图最终生效，
    /// 广播只见最终选中）；meta.title 照旧落全局 title_override（决策④渲染期回退语义）。
    fn handle_tree_partition_update(&mut self, tree_name: &str, key: &str, data: &str, meta: &crate::ipc::FrameMeta, term_width: u16, term_height: u16) {
        if self.components.get(tree_name).map(|c| !matches!(c, Component::Tree(_))).unwrap_or(true) {
            return; // target 不是树组件：分区写入无意义（View/StatusBar 走全局 operator 面）
        }

        // 1. 解析载荷（relations 逻辑与全局路径同款）
        let cursor = std::io::Cursor::new(data.to_string());
        if let Ok(new_dataset) = crate::protocol::parse_entities(cursor) {
            {
                let Some(Component::Tree(t)) = self.components.get_mut(tree_name) else { return };
                let new_dataset = {
                    let mut ds = new_dataset;
                    ds.relations = if let Some(p) = &t.relations_path {
                        crate::protocol::parse_relations(Some(p)).unwrap_or_default()
                    } else {
                        t.dataset.relations.clone()
                    };
                    ds.child_index = crate::protocol::build_child_index(&ds.relations);
                    ds
                };
                // 2. 分区写入：首次以当前全局内容播种（数据 + 展开态克隆），此后全量替换数据面
                if !t.sink_partitions.contains_key(key) {
                    let seed = t.seed_partition();
                    t.sink_partitions.insert(key.to_string(), seed);
                }
                let part = t.sink_partitions.get_mut(key).expect("分区条目刚插入");
                part.dataset = new_dataset;
                part.root_tree = crate::tree::build_tree(&part.dataset);
                let valid_ids: HashSet<_> = part.dataset.entity_map.keys().cloned().collect();
                part.expanded_ids.retain(|id| valid_ids.contains(id));
                part.rebuild_visible_ids();
                // 【P13】meta.title 原子应用（全局 title_override）
                if let Some(new_title) = &meta.title {
                    t.title_override = Some(new_title.clone());
                }
            }

            // 3. 该 key 全部活动端的选中重校验/播种（分区契约；全局层不动）
            //    无覆盖端以全局选中为种子按分区解析（P8 语义：无覆盖端跟随全局，
            //    但分区端的全局 id 可能不在分区数据里 —— 播种一次，此后随分区重校验走）。
            let sids: Vec<u64> = self.sink_client_keys.iter()
                .filter(|(_, k)| k.as_str() == key)
                .map(|(s, _)| *s)
                .collect();
            let resolved: Vec<(u64, Option<String>, usize)> = {
                let Some(Component::Tree(t)) = self.components.get(tree_name) else { return };
                let Some(part) = t.sink_partitions.get(key) else { return };
                let global_sel = t.selected_id.clone();
                let global_idx = t.selected_idx;
                let mut out = Vec::new();
                for sid in &sids {
                    let cur_idx = self.sink_view_states.get(sid)
                        .and_then(|p| p.tree_selected_idx.get(tree_name)).copied().unwrap_or(global_idx);
                    let has_overlay = self.sink_view_states.get(sid)
                        .map(|p| p.tree_selected.contains_key(tree_name)).unwrap_or(false);
                    let (nid, nidx) = match has_overlay {
                        true => {
                            let ov = self.sink_view_states.get(sid)
                                .and_then(|p| p.tree_selected.get(tree_name)).cloned().flatten();
                            match ov {
                                Some(id) => part.resolve_selection(&id, cur_idx),
                                None => (None, cur_idx), // 显式空选端保持空选
                            }
                        }
                        false => match &global_sel {
                            Some(id) => part.resolve_selection(id, cur_idx),
                            None => match part.visible_ids.first() {
                                Some(f) => (Some(f.clone()), 0),
                                None => (None, 0),
                            },
                        },
                    };
                    out.push((*sid, nid, nidx));
                }
                out
            };
            for (sid, nid, nidx) in resolved {
                if let Some(p) = self.sink_view_states.get_mut(&sid) {
                    p.tree_selected.insert(tree_name.to_string(), nid);
                    p.tree_selected_idx.insert(tree_name.to_string(), nidx);
                }
            }

            // 2.5 【P13】meta.select 原子覆盖：排在分区播种之后、广播之前 —— 脚本意图
            //     最终生效，step 3 的广播只见最终选中（数据+选中同帧收敛，零中间帧）。
            if let Some(sel) = &meta.select {
                let resolved_meta: Vec<(u64, Option<String>, usize)> = {
                    let Some(Component::Tree(t)) = self.components.get(tree_name) else { return };
                    let Some(part) = t.sink_partitions.get(key) else { return };
                    if !part.dataset.entity_map.contains_key(sel) {
                        // 失效不静默：resolve_selection 契约回退 + debug 日志
                        eprintln!("[stree-engine] IPC meta select: id '{}' 不在 '{}' 分区数据集中，将回退可见项", sel, tree_name);
                    }
                    let mut out = Vec::new();
                    for sid in &sids {
                        let cur_idx = self.sink_view_states.get(sid)
                            .and_then(|p| p.tree_selected_idx.get(tree_name)).copied().unwrap_or(0);
                        let (nid, nidx) = part.resolve_selection(sel, cur_idx);
                        out.push((*sid, nid, nidx));
                    }
                    out
                };
                for (sid, nid, nidx) in resolved_meta {
                    if let Some(p) = self.sink_view_states.get_mut(&sid) {
                        p.tree_selected.insert(tree_name.to_string(), nid);
                        p.tree_selected_idx.insert(tree_name.to_string(), nidx);
                    }
                }
            }

            // 4. 逐端广播：active_sink/active_key_source 指到该端 → 分区换入 → View 刷新
            //    （broadcast/emit 读本端生效焦点与本端生效选中，数据源 = 分区）→ 换回。
            //    残留 active_sink 污染被快照/恢复夹住（@update 在 pass 外处理的老约束保持）。
            let saved_active = self.active_sink;
            let saved_key_source = self.active_key_source;
            for sid in &sids {
                self.active_sink = *sid;
                self.active_key_source = *sid;
                self.hydrate_tree_partitions();
                self.broadcast_selection_changed(tree_name, term_width, term_height);
                // 【修复】分区更新同样是明确意图，强制发出
                self.emit_select_if_changed(term_width, term_height, true);
                // 【拆分 load】分区数据刷新后，逐端触发 reload 信号。
                self.emit("reload", term_width, term_height, false);
                self.stash_tree_partitions();
            }
            self.active_sink = saved_active;
            self.active_key_source = saved_key_source;
        }
        self.mark_dirty(tree_name);
    }

    /// 【P12b】@select 的 --sink 定向路由（P10 竞态修复的显式形态）：选中写入该 client_key
    /// 全部活动端的覆盖层，解析基准 = 该端实际渲染的数据面（有分区按分区，无分区按全局），
    /// 不再读 IPC 处理时的残留 active_sink。key 无活动端 → 无操作（无人观看，选中无处落；
    /// 分区数据不受影响 —— 选中是端状态，分区是数据状态）。
    fn select_id_for_client_key(&mut self, tree_name: &str, id: &str, key: &str, term_width: u16, term_height: u16) {
        self.last_error = None;
        let sids: Vec<u64> = self.sink_client_keys.iter()
            .filter(|(_, k)| k.as_str() == key)
            .map(|(s, _)| *s)
            .collect();
        if sids.is_empty() { return; }

        // 每端按其实际渲染数据面解析（resolve_selection 契约不变），写该端覆盖层
        let resolved: Vec<(u64, Option<String>, usize)> = {
            let Some(Component::Tree(t)) = self.components.get(tree_name) else { return };
            let part = t.sink_partitions.get(key);
            let mut out = Vec::new();
            for sid in &sids {
                let cur_idx = self.sink_view_states.get(sid)
                    .and_then(|p| p.tree_selected_idx.get(tree_name)).copied()
                    .unwrap_or(t.selected_idx);
                let (nid, nidx) = match part {
                    Some(p) => p.resolve_selection(id, cur_idx),
                    None => t.resolve_selection(id, cur_idx),
                };
                out.push((*sid, nid, nidx));
            }
            out
        };
        for (sid, nid, nidx) in resolved {
            if let Some(p) = self.sink_view_states.get_mut(&sid) {
                p.tree_selected.insert(tree_name.to_string(), nid);
                p.tree_selected_idx.insert(tree_name.to_string(), nidx);
            }
        }
        // 选中变化 → 逐端 View 刷新 + select 事件（active_key_source 同步归位该端）
        let saved_active = self.active_sink;
        let saved_key_source = self.active_key_source;
        for sid in &sids {
            self.active_sink = *sid;
            self.active_key_source = *sid;
            self.hydrate_tree_partitions();
            self.broadcast_selection_changed(tree_name, term_width, term_height);
            // 【修复】@select 定向路由刷新，传 false
            self.emit_select_if_changed(term_width, term_height, false);
            self.stash_tree_partitions();
        }
        self.active_sink = saved_active;
        self.active_key_source = saved_key_source;
        self.mark_dirty(tree_name);
        self.pending_selection_changed = Some(tree_name.to_string());
    }

    pub fn trigger_reload(&mut self) {
        self.mark_all_dirty();
        let tree_names: Vec<String> = self.components.iter()
            .filter(|(_, c)| matches!(c, Component::Tree(_)))
            .map(|(k, _)| k.clone())
            .collect();

        for name in tree_names {
            let source_cmd = if let Some(Component::Tree(t)) = self.components.get(&name) {
                t.source_cmd.clone()
            } else {
                None
            };
            if let Some(cmd) = source_cmd {
                let tx = self.async_reload_tx.clone();
                let name_clone = name.clone();
                std::thread::spawn(move || {
                    let result = crate::exec::execute_reload_hook(Some(&cmd));
                    let _ = tx.send((name_clone, result));
                });
            }
        }
    }
}

// ================= 命令解析辅助逻辑 =================

/// 检查命令模板是否依赖选中项
fn cmd_depends_on_selection(template_args: &[String]) -> bool {
    template_args.iter().any(|arg|
        arg.contains("{id}") || arg.contains("{path}") || arg.contains("{display}") ||
        arg.contains("{tags}") || arg.contains("{ids}") || arg.contains("{paths}")
    )
}

/// 检查命令是否为空
pub fn is_empty_command(args: &[String]) -> bool {
    args.is_empty() || (args.len() == 1 && args[0].trim().is_empty())
}

/// 统一处理命令执行结果，收口错误格式化逻辑
fn format_command_result(result: std::thread::Result<std::io::Result<(i32, Vec<u8>, bool)>>) -> (Vec<u8>, bool) {
    match result {
        Ok(Ok((code, stdout, is_graphic))) => {
            let is_blank = stdout.iter().all(|&b| b.is_ascii_whitespace());
            if code != 0 && is_blank {
                (format!("[ERR] Command exited with code {}\n", code).into_bytes(), false)
            } else {
                (stdout, is_graphic)
            }
        },
        Ok(Err(e)) => (format!("[ERR] {}\n", e).into_bytes(), false),
        Err(_) => (b"[ERR] Background thread panicked\n".to_vec(), false),
    }
}

