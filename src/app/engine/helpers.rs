// src/app/engine/helpers.rs
// ============================================================================
// 【Phase 1 解耦】杂项辅助（自 src/app/mod.rs 原样搬入）
// ----------------------------------------------------------------------------
// 收录标准：不归属 state / layout / layers / signals / lifecycle 单一职责的
// 小方法。它们要么是组件查询谓词（is_unfocusable / is_hover_immune）、
// 要么是 emit 与事件路径共用的载荷构造（build_exec_context / get_target_strings /
// get_active_tree_name），
// 要么是横切的脏标记与内部指令分派。
//
// mark_dirty 的隐藏契约（保留原注释语义）：
//   标脏一个 Tree 时必须连带标脏全部 StatusBar —— 状态栏模板引用树选中态
//   （{id}/{display} 等），树选中变了状态栏必须重渲染。这是隐式数据依赖，
//   Step 2 收权时也不宜改成事件订阅，成本大于收益。
// ============================================================================

use std::collections::HashMap;

use crate::app::engine::write::{ScrollAxis, ScrollIntent};
use crate::app::quote_if_needed;
use crate::app::{Component, Engine, InternalCommand};

impl Engine {
    /// 【新增】判断组件是否绝对不可获取焦点（StatusBar 和 声明了 nofocus: 的组件）
    pub fn is_unfocusable(&self, name: &str) -> bool {
        match self.components.get(name) {
            Some(Component::StatusBar(_)) => true,
            Some(Component::View(v)) => v.no_focus,
            Some(Component::Tree(t)) => t.no_focus,
            _ => false,
        }
    }

    /// 【新增】判断组件是否免疫鼠标悬停
    pub fn is_hover_immune(&self, name: &str) -> bool {
        match self.components.get(name) {
            Some(Component::StatusBar(_)) => true,
            Some(Component::View(v)) => v.no_hover,
            Some(Component::Tree(t)) => t.no_hover,
            _ => false,
        }
    }

    pub fn mark_dirty(&mut self, name: &str) {
        self.dirty_components.insert(name.to_string());
        if matches!(self.components.get(name), Some(Component::Tree(_))) {
            for (n, c) in &self.components {
                if matches!(c, Component::StatusBar(_)) {
                    self.dirty_components.insert(n.clone());
                }
            }
        }
    }

    pub fn mark_all_dirty(&mut self) {
        for name in self.components.keys() {
            self.dirty_components.insert(name.clone());
        }
    }

    /// 【R3】水平滚动的读写都走事件 origin 端（焦点与滚动值读该端投影）。
    pub fn scroll_left(&mut self, sink: u64) {
        let Some(focused_name) = self.focused_view_of(sink) else {
            return;
        };
        if matches!(self.components.get(&focused_name), Some(Component::View(_))) {
            let v = self.view_h_scroll_of(sink, &focused_name).saturating_sub(5);
            let _ = self.apply_scroll(ScrollIntent::Write {
                sink,
                target: focused_name.clone(),
                axis: ScrollAxis::ViewH,
                position: v,
            });
        } else if matches!(self.components.get(&focused_name), Some(Component::Tree(_))) {
            let v = self.tree_h_scroll_of(sink, &focused_name).saturating_sub(5);
            let _ = self.apply_scroll(ScrollIntent::Write {
                sink,
                target: focused_name.clone(),
                axis: ScrollAxis::TreeH,
                position: v,
            });
        }
    }

    pub fn scroll_right(&mut self, sink: u64) {
        let Some(focused_name) = self.focused_view_of(sink) else {
            return;
        };
        if matches!(self.components.get(&focused_name), Some(Component::View(_))) {
            let v = self.view_h_scroll_of(sink, &focused_name).saturating_add(5);
            let _ = self.apply_scroll(ScrollIntent::Write {
                sink,
                target: focused_name.clone(),
                axis: ScrollAxis::ViewH,
                position: v,
            });
        } else if matches!(self.components.get(&focused_name), Some(Component::Tree(_))) {
            let v = self.tree_h_scroll_of(sink, &focused_name).saturating_add(5);
            let _ = self.apply_scroll(ScrollIntent::Write {
                sink,
                target: focused_name.clone(),
                axis: ScrollAxis::TreeH,
                position: v,
            });
        }
    }

    pub fn build_exec_context(
        selected_entity: Option<&crate::protocol::Entity>,
        ids_str: &str,
        paths_str: &str,
        window_name: &str,
        width: &str,
        height: &str,
        event: &str,
        extra: Option<&[(&str, &str)]>,
    ) -> HashMap<String, String> {
        let mut ctx = HashMap::new();

        if let Some(entity) = selected_entity {
            ctx.insert("id".to_string(), entity.id.clone());
            ctx.insert("path".to_string(), entity.path.clone());
            ctx.insert("display".to_string(), entity.display.clone());
            ctx.insert("tags".to_string(), entity.tags.clone());
        } else {
            ctx.insert("id".to_string(), String::new());
            ctx.insert("path".to_string(), String::new());
            ctx.insert("display".to_string(), String::new());
            ctx.insert("tags".to_string(), String::new());
        }

        ctx.insert("ids".to_string(), ids_str.to_string());
        ctx.insert("paths".to_string(), paths_str.to_string());
        ctx.insert("window".to_string(), window_name.to_string());
        ctx.insert("width".to_string(), width.to_string());
        ctx.insert("height".to_string(), height.to_string());
        ctx.insert("event".to_string(), event.to_string());

        if let Some(extra_pairs) = extra {
            for (k, v) in extra_pairs {
                ctx.insert(k.to_string(), v.to_string());
            }
        }
        ctx
    }

    // 【新增】提取：获取当前活动的 Tree 名称
    // 【P8】读本端生效焦点；非 Tree 焦点端回退主树 —— 与旧全局语义同构，
    // 双端各自聚焦不同树时各取各树。
    /// 【阶段 2-2】sink = 这次读取为谁而读（事件 origin），不再读共享游标。
    /// 【可见性说明】原私有 fn（emit / emit_select_if_changed 在用）；搬到子模块后
    /// 标 `pub(in crate::app)` 保持"app 模块树内可见"。
    pub(in crate::app) fn get_active_tree_name(&self, sink: u64) -> Option<String> {
        match self.focused_view_of(sink) {
            Some(n) if matches!(self.components.get(&n), Some(Component::Tree(_))) => Some(n),
            _ => self.focus.main_tree_name.clone(),
        }
    }

    // 【新增】提取：获取目标的 ids 和 paths 字符串
    // 【P8】选中读本端生效选中（原读 t.get_selected_entity 全局字段）：
    // 本端回车/确认/emit 载荷里的 {ids}/{paths} 来自 sink 端自己选中的实体。
    /// 【可见性说明】原私有 fn；标 `pub(in crate::app)` 保持旧可见范围。
    pub(in crate::app) fn get_target_strings(&self, sink: u64, tree_name: &str) -> (String, String) {
        if let Some(data) = self.tree_data_of(sink, tree_name) {
            let (sel_id, _) = self.tree_selection_of(sink, tree_name);
            let sel = sel_id
                .as_deref()
                .and_then(|id| data.dataset.entity_map.get(id));
            // 【清理】不再检查 marked_ids，直接用 selected
            let entities: Vec<&crate::protocol::Entity> = sel.map(|e| vec![e]).unwrap_or_default();

            let ids_str = entities
                .iter()
                .map(|e| quote_if_needed(&e.id))
                .collect::<Vec<_>>()
                .join(" ");
            let paths_str = entities
                .iter()
                .map(|e| quote_if_needed(&e.path))
                .collect::<Vec<_>>()
                .join(" ");

            (ids_str, paths_str)
        } else {
            (String::new(), String::new())
        }
    }

    /// 统一处理内部指令的执行，避免到处散落的 match
    /// 【可见性说明】原私有 fn（emit / process_pending_blur / event_handler 在用）；
    /// 标 `pub(in crate::app)` 保持旧可见范围。
    /// 【阶段 2-2】sink = 触发指令的端（事件 origin）：图层显隐与输入框激活都按它读写本端投影。
    pub(in crate::app) fn apply_internal_command(&mut self, sink: u64, cmd: InternalCommand) {
        match cmd {
            InternalCommand::ToggleLayout(name) => self.toggle_layout_visible(sink, &name),
            InternalCommand::ShowLayout(name) => self.set_layout_visible(sink, &name, true),
            InternalCommand::HideLayout(name) => self.set_layout_visible(sink, &name, false),
            InternalCommand::ActivateInput(name) => self.activate_input(sink, &name, ""),
            _ => {}
        }
    }
}
