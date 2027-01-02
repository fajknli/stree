// src/app/metrics.rs

use crate::app::{Component, Engine};
use crate::layout::{layout_ast_to_string, BorderStyle, WindowRect};
use std::collections::HashMap;

impl Engine {
    /// 预计算状态栏文本，在渲染前调用。
    /// 【阶段 2-2】sink = 这份状态栏为哪个端计算：投影类指标（焦点、选中、滚动、可见数…）读该端投影。
    pub fn update_status_bars(
        &mut self,
        sink: u64,
        term_width: u16,
        term_height: u16,
        all_rects: &[(WindowRect, String, BorderStyle, usize)],
    ) {
        let mut m: HashMap<String, String> = HashMap::new();
        self.collect_metrics_into(sink, term_width, term_height, all_rects, &mut m);

        // 将外部注入的变量以 var_ 前缀合并到指标池
        for (k, v) in &self.custom_vars {
            m.insert(format!("var_{}", k), v.clone());
        }

        for (_, comp) in self.components.iter_mut() {
            if let Component::StatusBar(s) = comp {
                let mut status_text = s.format_template.clone();
                let show_msg = if let Some(expire) = s.message_expire {
                    std::time::Instant::now() < expire
                } else {
                    false
                };
                if show_msg {
                    if let Some(msg) = &s.message {
                        status_text = msg.clone();
                    }
                }

                for (key, val) in m.iter() {
                    status_text = status_text.replace(&format!("{{stree_{}}}", key), val);
                }
                s.current_text = status_text;
            }
        }
    }

    /// 全息探测器：收集所有引擎内部状态，返回一个平坦的 HashMap
    fn collect_metrics_into(
        &self,
        sink: u64,
        term_width: u16,
        term_height: u16,
        all_rects: &[(WindowRect, String, BorderStyle, usize)],
        m: &mut HashMap<String, String>,
    ) {
        m.clear();

        // --- 1. 树拓扑与图谱层 ---
        // 【P8】生效焦点树 + 本端生效选中（原 get_focused_tree_state 全局焦点 + 组件字段）
        let tree_state = self
            .get_active_tree_name(sink)
            .and_then(|tn| self.components.get(&tn).map(|c| (tn, c)));
        if let Some((tn, comp)) = tree_state {
            // 【阶段 3-1】数据面按端直取（分区或蓝本的当前代）
            let data = self.tree_data_of(sink, &tn);
            let markable = match comp {
                Component::Tree(t) => t.markable,
                _ => false,
            };
            let (sel_id, sel_idx) = self.tree_selection_of(sink, &tn);
            let sel = sel_id
                .as_deref()
                .and_then(|id| data.and_then(|d| d.dataset.entity_map.get(id)));
            // 【阶段 2-1】可见数 / 展开数 / 深度 / 搜索词随端（本端投影），数据面指标仍读树。
            let proj = self.tree_projection_or_empty(sink, &tn);
            m.insert("visible".into(), proj.visible_ids.len().to_string());
            m.insert("total".into(), data.map(|d| d.dataset.entities.len()).unwrap_or(0).to_string());
            m.insert("expanded".into(), proj.expanded_ids.len().to_string());
            m.insert("roots".into(), data.map(|d| d.root_tree.len()).unwrap_or(0).to_string());
            m.insert(
                "relations".into(),
                data.map(|d| d.dataset.relations.len()).unwrap_or(0).to_string(),
            );
            m.insert("idx".into(), (sel_idx + 1).to_string());
            m.insert(
                "depth".into(),
                proj.visible_depths
                    .get(sel_idx)
                    .map(|d| d.to_string())
                    .unwrap_or_else(|| "0".into()),
            );
            m.insert(
                "search".into(),
                proj.search_query.clone().unwrap_or_default(),
            );
            m.insert("id".into(), sel_id.clone().unwrap_or_default());
            m.insert(
                "display".into(),
                sel.map(|e| e.display.clone()).unwrap_or_default(),
            );
            m.insert(
                "path".into(),
                sel.map(|e| e.path.clone()).unwrap_or_default(),
            );
            m.insert(
                "tags".into(),
                sel.map(|e| e.tags.clone()).unwrap_or_default(),
            );
            m.insert(
                "trees".into(),
                self.components
                    .values()
                    .filter(|c| matches!(c, Component::Tree(_)))
                    .count()
                    .to_string(),
            );
            m.insert("markable".into(), if markable { "Y" } else { "N" }.into());
            // 【S6】scroll_v 随投影（per-sink 演示态）；【P7】scroll_h 同步随投影；
            // 【P8】树定位键统一用生效树名（原 match focus.current）
            m.insert("scroll_v".into(), self.tree_v_scroll_of(sink, &tn).to_string());
            m.insert("scroll_h".into(), self.tree_h_scroll_of(sink, &tn).to_string());
        }

        // --- 2. 预览窗与 I/O 层 ---
        // 【fix】焦点读本端生效焦点（与第 1 节/P9 同口径）：全局 focus.current 在 P7 后
        // 滞后于覆盖层 —— view_* 指标原跟着离开的窗。
        // 采集按端（sink 参数）读该端生效焦点，与本节 scroll_* 同口径。
        let focused_name = self.focused_view_of(sink);
        let sink_pvs = self.sinks.get(sink);
        let mut loading_count = 0u32;
        for (name, comp) in &self.components {
            if let Component::View(v) = comp {
                // 【fix】加载态/内容/cached_id 读本端槽（P10）：组件字段是渲染期草稿区，
                // 帧外恒 Empty/false —— buffer_kb/view_max_v/cached_id/loading 原恒 0/空。
                let slot = self.view_slot_of(sink, name);
                if slot.map(|s| s.is_loading).unwrap_or(false) {
                    loading_count += 1;
                }
                if focused_name.as_deref() == Some(name.as_str()) {
                    let (rw, rh) = sink_pvs
                        .and_then(|p| p.view_rect.get(name))
                        .copied()
                        .unwrap_or((0, 0));
                    let sv = sink_pvs
                        .and_then(|p| p.view_scroll.get(name))
                        .copied()
                        .unwrap_or(0);
                    m.insert("view_v".into(), sv.to_string());
                    m.insert("view_h".into(), self.view_h_scroll_of(sink, name).to_string());
                    m.insert("view_w".into(), rw.to_string());
                    m.insert("view_h_px".into(), rh.to_string());

                    let buffer_len = match slot.map(|s| &s.content) {
                        Some(crate::app::view::ViewContent::Text(s)) => s.len(),
                        Some(crate::app::view::ViewContent::Graphic(b)) => b.len(),
                        Some(crate::app::view::ViewContent::Pixels { rgba, .. }) => rgba.len(),
                        _ => 0,
                    };
                    m.insert("buffer_kb".into(), (buffer_len / 1024).to_string());

                    // 与导航钳制同口径：本端槽真实行数 - rect 高
                    m.insert(
                        "view_max_v".into(),
                        self.view_content_lines(sink, name)
                            .saturating_sub(rh as usize)
                            .to_string(),
                    );
                    m.insert("view_cmd".into(), v.cmd_template.clone());
                    m.insert(
                        "cached_id".into(),
                        slot.and_then(|s| s.cached_entity_id.clone())
                            .unwrap_or_default(),
                    );
                }
            }
        }
        m.insert("loading".into(), loading_count.to_string());
        m.insert(
            "views".into(),
            self.components
                .values()
                .filter(|c| matches!(c, Component::View(_)))
                .count()
                .to_string(),
        );

        // --- 3. 布局与渲染引擎层 ---
        m.insert(
            "layers".into(),
            self.layout
                .layout_layers
                .iter()
                .filter(|l| l.visible)
                .count()
                .to_string(),
        );
        m.insert("windows".into(), all_rects.len().to_string());
        m.insert(
            "containers".into(),
            crate::layout::get_container_count().to_string(),
        );
        m.insert(
            "overrides".into(),
            self.layout.window_rect_overrides.len().to_string(),
        );
        m.insert("dirty".into(), self.dirty_components.len().to_string());
        m.insert("edges".into(), self.drag.cached_edges.len().to_string());
        m.insert(
            "intersections".into(),
            self.drag.cached_intersections.len().to_string(),
        );
        m.insert("cols".into(), term_width.to_string());
        m.insert("rows".into(), term_height.to_string());
        m.insert("prev_cols".into(), self.prev_term_size.0.to_string());
        m.insert("prev_rows".into(), self.prev_term_size.1.to_string());

        let ast_str = self
            .layout
            .layout_layers
            .iter()
            .find(|l| l.visible)
            .map(|l| {
                let s = layout_ast_to_string(&l.root);
                if s.chars().count() > 60 {
                    format!("{}...", s.chars().take(57).collect::<String>())
                } else {
                    s
                }
            })
            .unwrap_or_default();
        m.insert("ast".into(), ast_str);

        // --- 4. 交互与焦点层 ---
        m.insert(
            "focus".into(),
            self.focused_view_of(sink).unwrap_or_else(|| "None".into()),
        );
        // 【D2】焦点轨迹随端
        m.insert(
            "history".into(),
            self.focus_history_of(sink).len().to_string(),
        );
        m.insert(
            "drag".into(),
            if self.drag.resize_target.is_some() {
                "RESIZE"
            } else {
                ""
            }
            .into(),
        );
        m.insert(
            "input".into(),
            if self.has_active_input() { "INPUT" } else { "" }.into(),
        );
        m.insert("pending".into(), self.pending_view_reload.len().to_string());
        m.insert(
            "mouse".into(),
            if self.mouse.enabled { "ON" } else { "OFF" }.into(),
        );

        // --- 5. 系统与通信层 ---
        m.insert(
            "ipc_sock".into(),
            std::env::var("STREE_SOCK").unwrap_or_default(),
        );
        m.insert("pid".into(), std::process::id().to_string());
        m.insert(
            "init".into(),
            if self.is_initialized { "INIT" } else { "" }.into(),
        );
    }
}
