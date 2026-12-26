// src/app/engine/helpers.rs
// ============================================================================
// 【Phase 1 解耦】杂项辅助（自 src/app/mod.rs 原样搬入）
// ----------------------------------------------------------------------------
// 收录标准：不归属 state / layout / layers / signals / lifecycle 单一职责的
// 小方法。它们要么是组件查询谓词（is_unfocusable / is_hover_immune）、
// 要么是 emit 与事件路径共用的载荷构造（build_exec_context / get_target_strings /
// get_active_tree_name / get_focused_tree_state / get_selected_entity），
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
use crate::app::tree::TreeState;
use crate::app::{Component, Engine, Focus, InternalCommand};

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

    /// 【R3】水平滚动写事件 origin 端；焦点读本端生效焦点（本地覆盖 || 全局）。
    pub fn scroll_left(&mut self, sink: u64) {
        let Some(focused_name) = self.focused_view_of(sink) else {
            return;
        };
        if matches!(self.components.get(&focused_name), Some(Component::View(_))) {
            let v = self
                .view_h_scroll_of(&focused_name)
                .unwrap_or(0)
                .saturating_sub(5);
            self.apply_scroll(ScrollIntent::Write {
                sink,
                target: focused_name.clone(),
                axis: ScrollAxis::ViewH,
                position: v,
            });
        } else if matches!(self.components.get(&focused_name), Some(Component::Tree(_))) {
            let v = self
                .tree_h_scroll_of(&focused_name)
                .unwrap_or(0)
                .saturating_sub(5);
            self.apply_scroll(ScrollIntent::Write {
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
            let v = self
                .view_h_scroll_of(&focused_name)
                .unwrap_or(0)
                .saturating_add(5);
            self.apply_scroll(ScrollIntent::Write {
                sink,
                target: focused_name.clone(),
                axis: ScrollAxis::ViewH,
                position: v,
            });
        } else if matches!(self.components.get(&focused_name), Some(Component::Tree(_))) {
            let v = self
                .tree_h_scroll_of(&focused_name)
                .unwrap_or(0)
                .saturating_add(5);
            self.apply_scroll(ScrollIntent::Write {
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

    pub fn get_main_tree_state(&self) -> Option<&TreeState> {
        let name = self.focus.main_tree_name.as_ref()?;
        if let Some(Component::Tree(t)) = self.components.get(name) {
            Some(t)
        } else {
            None
        }
    }

    pub fn get_focused_tree_state(&self) -> Option<&TreeState> {
        let name = match &self.focus.current {
            Focus::Component(n) => n,
            Focus::None => return self.get_main_tree_state(),
        };
        if let Some(Component::Tree(t)) = self.components.get(name) {
            return Some(t);
        }
        self.get_main_tree_state()
    }

    pub fn get_selected_entity(&self) -> Option<&crate::protocol::Entity> {
        // 【P8】生效焦点树 + 本端生效选中：无覆盖端逐位回到旧全局行为；
        // 语义同构保持 —— 非 Tree 焦点端不回退主树（原样），无焦点端回退主树（原样）。
        let name = match self.focused_view_of(self.sinks.active) {
            Some(n) => n,
            None => self.focus.main_tree_name.as_ref()?.clone(),
        };
        if let Some(Component::Tree(t)) = self.components.get(&name) {
            let (sel_id, _) = self.tree_selection_of(&name);
            return sel_id
                .as_deref()
                .and_then(|id| t.dataset.entity_map.get(id));
        }
        None
    }

    // 【新增】提取：获取当前活动的 Tree 名称
    // 【P8】读本端生效焦点（本地覆盖 || 全局）；非 Tree 焦点端回退主树 —— 与旧全局语义同构，
    // 双端各自聚焦不同树时各取各树（flush/emit 均在 sink pass 内跑，active_sink 正确）。
    /// 【可见性说明】原私有 fn（emit / emit_select_if_changed 在用）；搬到子模块后
    /// 标 `pub(in crate::app)` 保持"app 模块树内可见"。
    pub(in crate::app) fn get_active_tree_name(&self) -> Option<String> {
        match self.focused_view_of(self.sinks.active) {
            Some(n) if matches!(self.components.get(&n), Some(Component::Tree(_))) => Some(n),
            _ => self.focus.main_tree_name.clone(),
        }
    }

    // 【新增】提取：获取目标的 ids 和 paths 字符串
    // 【P8】选中读本端生效选中（原读 t.get_selected_entity 全局字段）：
    // 本端回车/确认/emit 载荷里的 {ids}/{paths} 来自本端自己选中的实体。
    /// 【可见性说明】原私有 fn；标 `pub(in crate::app)` 保持旧可见范围。
    pub(in crate::app) fn get_target_strings(&self, tree_name: &str) -> (String, String) {
        if let Some(Component::Tree(t)) = self.components.get(tree_name) {
            let (sel_id, _) = self.tree_selection_of(tree_name);
            let sel = sel_id
                .as_deref()
                .and_then(|id| t.dataset.entity_map.get(id));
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
    pub(in crate::app) fn apply_internal_command(&mut self, cmd: InternalCommand) {
        match cmd {
            InternalCommand::ToggleLayout(name) => self.toggle_layout_visible(&name),
            InternalCommand::ShowLayout(name) => self.set_layout_visible(&name, true),
            InternalCommand::HideLayout(name) => self.set_layout_visible(&name, false),
            InternalCommand::ActivateInput(name) => self.activate_input(&name, ""),
            _ => {}
        }
    }
}
