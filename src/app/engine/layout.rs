// src/app/engine/layout.rs
// ============================================================================
// 【Phase 1 解耦】布局计算（自 src/app/mod.rs 原样搬入）
// 【Phase 2 解耦】LayoutEngine 收权：布局 AST + 三类几何覆盖 + 蓝图
// ----------------------------------------------------------------------------
// 职责边界：把 layout_layers（布局 AST）+ 三类几何覆盖（window_rect_overrides
// 拖拽物理锁 / auto_overrides 内容自适应 / float_pct 浮窗提交百分比）解析成
// 每窗口的 WindowRect，以及为 per-sink 布局缓存提供指纹判定。
//
// 注意：LayoutEngine 的 `impl` 块跨文件分布 —— 本文件是「布局计算」半边，
// 「拖拽 AST 重组」半边在 app/drag_surgery.rs 的 `impl LayoutEngine` 块。
// 这是 Rust 的类型语义（同类型 impl 可跨模块），不是重复定义。
//
// 三个热点的历史包袱（为什么代码长这样 —— 搬运时逐字保留，勿"顺手重构"）：
//   * layout_fingerprint 的失效面经过 P2→P3→P4→P5a/P5b/P6 五轮修复，
//     每一轮都是真实 bug 的考古记录（他端缓存永命中吃旧布局一族症状）。
//   * precalculate_auto_sizes 的"冻结魔法"消灭异步加载闪烁（P3 分桶 / P9
//     浮层跳过 / P10 本端槽快照）。
//   * calc_all_rects 的 dims 戳门控（P4）决定拖拽中他端是否消费几何注入。
// ============================================================================

use crate::app::{Component, Engine};
use crate::layout::{self, BorderStyle, WindowRect};
use std::collections::HashMap;

/// 【Phase 2】布局引擎：布局 AST + 三类几何覆盖 + 蓝图。
///
/// 收权范围（Phase 2 只做归属，不改访问模式 —— 字段保持 pub）：
/// - layout_layers          : 布局 AST（parse_layouts 产出）
/// - window_rect_overrides  : 拖拽物理锁（dims 戳门控）
/// - window_rect_overrides_dims : 拖拽几何的生效端尺寸戳（P4）
/// - auto_overrides         : 按端尺寸分桶的 Auto 高度解析值（P3）
/// - layout_blueprint       : 原始布局字符串（@layout-reset 重新 parse 用）
#[derive(Debug, Default)]
pub struct LayoutEngine {
    pub layout_layers: Vec<crate::layout::LayoutLayer>,
    pub window_rect_overrides: HashMap<String, crate::layout::WindowSize>,
    pub window_rect_overrides_dims: (u16, u16),
    pub auto_overrides: HashMap<(u16, u16), HashMap<String, crate::layout::WindowSize>>,
    pub layout_blueprint: Vec<String>,
}

// ============================================================================
// impl LayoutEngine：布局计算半边（self: &LayoutEngine 或 &mut LayoutEngine）
// 拖拽 AST 手术半边在 app/drag_surgery.rs 的 `impl LayoutEngine` 块
// ============================================================================
impl LayoutEngine {
    pub fn calc_all_rects(
        &self,
        term_width: u16,
        term_height: u16,
    ) -> Vec<(WindowRect, String, BorderStyle, usize)> {
        // 【P3】auto_overrides 按端尺寸分桶：本端只消费本端桶（异尺寸端互不串用）
        // 【P4】拖拽几何 dims 戳门控：overrides 与 runtime 画布锚点只对"戳过的端尺寸"生效，
        // 异端走已提交百分比在自身真实画布重排（拖拽中他端 = 上次提交布局）
        let empty: std::collections::HashMap<String, layout::WindowSize> =
            std::collections::HashMap::new();
        let auto = self
            .auto_overrides
            .get(&(term_width, term_height))
            .unwrap_or(&empty);
        let drag_geom_live = self.window_rect_overrides_dims == (term_width, term_height);
        layout::calc_window_rects(
            &self.layout_layers,
            term_width,
            term_height,
            if drag_geom_live {
                &self.window_rect_overrides
            } else {
                &empty
            },
            auto,
            drag_geom_live,
        )
    }

    /// Auto 节点扫描（precalculate_auto_sizes 的递归半边）。
    pub(in crate::app) fn scan_auto_nodes(
        node: &layout::LayoutNode,
        components: &std::collections::HashMap<String, Component>,
        term_height: u16,
        overrides: &mut std::collections::HashMap<String, layout::WindowSize>,
        view_snap: &std::collections::HashMap<String, (bool, usize)>,
    ) {
        match node {
            layout::LayoutNode::Window { name, size, .. } => {
                if let Some(layout::WindowSize::Auto(fallback)) = size {
                    // 【核心防御】如果视图正在加载，直接跳过，不生成新高度
                    // 让外层逻辑把上一帧的高度继承过来
                    let is_loading = view_snap.get(name).map(|s| s.0).unwrap_or(false);

                    if !is_loading {
                        // 【P10】行数优先取 per-sink 槽快照（view_snap），缺失才回退蓝本 content。
                        // 内容已 per-sink 化，蓝本 ViewState.content 是草稿区、他端/测试里常为空，
                        // 直接数它会把 Auto 压成 fallback（实测：槽 20 行但蓝本空 → Absolute(1)）。
                        let content_lines = match components.get(name) {
                            Some(Component::View(_)) => {
                                // 【P10】per-sink 槽快照优先，蓝本 content 仅作回退
                                view_snap.get(name).map(|(_, l)| *l).unwrap_or_else(|| {
                                    match components.get(name) {
                                        Some(Component::View(v)) => match &v.content {
                                            crate::app::view::ViewContent::Text(t)
                                                if !t.is_empty() =>
                                            {
                                                t.lines().count()
                                            }
                                            _ => *fallback as usize,
                                        },
                                        _ => *fallback as usize,
                                    }
                                })
                            }
                            Some(Component::Tree(t)) => {
                                if t.visible_ids.is_empty() {
                                    *fallback as usize
                                } else {
                                    t.visible_ids.len()
                                }
                            }
                            _ => *fallback as usize,
                        };
                        // 限制不超过终端总高度，且至少为 1
                        let clamped = content_lines.min(term_height as usize).max(1) as u16;
                        overrides.insert(name.clone(), layout::WindowSize::Absolute(clamped));
                    }
                }
            }
            layout::LayoutNode::Container { children, .. } => {
                for child in children {
                    Self::scan_auto_nodes(child, components, term_height, overrides, view_snap);
                }
            }
        }
    }

    pub fn layout_contains_window(layer: &layout::LayoutLayer, name: &str) -> bool {
        fn check_node(node: &layout::LayoutNode, name: &str) -> bool {
            match node {
                layout::LayoutNode::Window { name: n, .. } => n == name,
                layout::LayoutNode::Container { children, .. } => {
                    children.iter().any(|c| check_node(c, name))
                }
            }
        }
        check_node(&layer.root, name)
    }

    // 【新增】获取图层中的第一个窗口名称，用于自动获取焦点
    pub(in crate::app) fn get_first_window_name(node: &layout::LayoutNode) -> Option<String> {
        match node {
            layout::LayoutNode::Window { name, .. } => Some(name.clone()),
            layout::LayoutNode::Container { children, .. } => {
                for c in children {
                    if let Some(n) = Self::get_first_window_name(c) {
                        return Some(n);
                    }
                }
                None
            }
        }
    }
}

// ============================================================================
// impl Engine：跨 manager 协调方法（读 components / sinks，字段访问走 self.layout.xxx）
// ============================================================================
impl Engine {
    /// 【P2】布局输入指纹（per-sink 布局缓存的命中判定）：O(components+overrides) 廉价内容哈希。
    pub fn layout_fingerprint(&self, term_width: u16, term_height: u16) -> u64 {
        fn fnv1a(s: &str) -> u64 {
            let mut h: u64 = 0xcbf29ce484222325;
            for b in s.as_bytes() {
                h ^= *b as u64;
                h = h.wrapping_mul(0x100000001b3);
            }
            h
        }
        fn size_tag(v: &layout::WindowSize) -> u64 {
            match v {
                layout::WindowSize::Percent(n) => 0x1_0000 + *n as u64,
                layout::WindowSize::Absolute(n) => 0x2_0000 + *n as u64,
                layout::WindowSize::Absolute2D(w, h) => 0x3_0000 + *w as u64 * 65536 + *h as u64,
                layout::WindowSize::Percent2D(w, h) => 0x4_0000 + *w as u64 * 65536 + *h as u64,
                layout::WindowSize::Auto(n) => 0x5_0000 + *n as u64,
            }
        }
        let mut h: u64 = 0x9E37_79B9_7F4A_7C15;
        for (k, c) in &self.components {
            h = h.wrapping_mul(31).wrapping_add(fnv1a(k));
            h = h.wrapping_mul(31).wrapping_add(match c {
                // 【P10】加载态读本端槽（内容已 per-sink；渲染差分按端判定）
                Component::View(_) => {
                    let loading = self
                        .view_slot_of(self.sinks.active, k)
                        .map(|s| s.is_loading)
                        .unwrap_or(false);
                    if loading {
                        0x11
                    } else {
                        0x10
                    }
                }
                Component::Tree(_) => 0x20,
                Component::StatusBar(_) => 0x30,
                Component::Input(_) => 0x40,
            });
        }
        // 【P4】overrides 只在 dims 戳匹配时进指纹（与 calc_all_rects 门控一致）
        if self.layout.window_rect_overrides_dims == (term_width, term_height) {
            for (k, v) in &self.layout.window_rect_overrides {
                h = h.wrapping_mul(31).wrapping_add(fnv1a(k) ^ size_tag(v));
            }
        }
        // 【P5a/P5b/P6】浮窗层显隐 + 提交百分比 + 布局 AST 进指纹
        fn hash_anchor_tag(a: &layout::Anchor) -> u64 {
            match a {
                layout::Anchor::FullScreen => 1,
                layout::Anchor::ScreenAbsolute { x, y } => {
                    let ct = |c: &layout::Coord| match c {
                        layout::Coord::Pixels(p) => 0x1000 + *p as u64,
                        layout::Coord::Percent(p) => 0x2000 + *p as u64,
                    };
                    2 ^ ct(x).rotate_left(16) ^ ct(y).rotate_left(32)
                }
            }
        }
        fn hash_node_fp(h: &mut u64, node: &layout::LayoutNode) {
            match node {
                layout::LayoutNode::Window {
                    name, size, border, ..
                } => {
                    *h = h.wrapping_mul(31).wrapping_add(0x5700 ^ fnv1a(name));
                    *h = h.wrapping_mul(31).wrapping_add(match border {
                        layout::BorderStyle::Box => 1,
                        layout::BorderStyle::Line => 2,
                        layout::BorderStyle::None => 3,
                    });
                    *h = h
                        .wrapping_mul(31)
                        .wrapping_add(size.as_ref().map(size_tag).unwrap_or(0));
                }
                layout::LayoutNode::Container {
                    direction,
                    percent,
                    children,
                    ..
                } => {
                    *h = h.wrapping_mul(31).wrapping_add(match direction {
                        layout::Direction::Horizontal => 0xD1,
                        layout::Direction::Vertical => 0xD2,
                    });
                    *h = h
                        .wrapping_mul(31)
                        .wrapping_add(percent.unwrap_or(0) as u64 + 0xE000);
                    *h = h.wrapping_mul(31).wrapping_add(children.len() as u64);
                    for c in children {
                        hash_node_fp(h, c);
                    }
                }
            }
        }
        h = h
            .wrapping_mul(31)
            .wrapping_add(self.layout.layout_layers.len() as u64);
        for l in &self.layout.layout_layers {
            h = h.wrapping_mul(31).wrapping_add(l.visible as u64);
            h = h.wrapping_mul(31).wrapping_add(l.z_index as u64 + 0xF000);
            h = h.wrapping_mul(31).wrapping_add(hash_anchor_tag(&l.anchor));
            if let Some((a, b, c, d)) = l.float_pct {
                for v in [a, b, c, d] {
                    h = h.wrapping_mul(31).wrapping_add(v.to_bits());
                }
            }
            hash_node_fp(&mut h, &l.root);
        }
        if let Some(bucket) = self.layout.auto_overrides.get(&(term_width, term_height)) {
            for (k, v) in bucket {
                h = h.wrapping_mul(31).wrapping_add(fnv1a(k) ^ size_tag(v));
            }
        }
        h
    }

    // 预计算自适应高度，将 Auto 转化为临时的 Absolute 覆盖
    // 【P3】按端尺寸 (cols, rows) 分桶
    pub fn precalculate_auto_sizes(&mut self, term_width: u16, term_height: u16) {
        let mut next_overrides = std::collections::HashMap::new();

        // 【P10】视图加载态/内容行数快照 = 本端槽（内容已 per-sink），一次预取供 scan/冻结用
        let view_snap: std::collections::HashMap<String, (bool, usize)> = self
            .components
            .iter()
            .filter_map(|(n, c)| {
                if let Component::View(v) = c {
                    let (loading, lines) = match self.view_slot_of(self.sinks.active, n) {
                        Some(s) => (
                            s.is_loading,
                            match &s.content {
                                crate::app::view::ViewContent::Text(t) => t.lines().count(),
                                _ => 1,
                            },
                        ),
                        None => (v.is_loading, v.total_lines()),
                    };
                    Some((n.clone(), (loading, lines)))
                } else {
                    None
                }
            })
            .collect();

        // 1. 扫描布局树，为非加载中的节点计算最新高度
        // 【P9】浮层跳过 Auto 重拟合
        for layer in &self.layout.layout_layers {
            if layer.float_pct.is_some() || layer.runtime_rect_override.is_some() {
                continue;
            }
            LayoutEngine::scan_auto_nodes(
                &layer.root,
                &self.components,
                term_height,
                &mut next_overrides,
                &view_snap,
            );
        }

        // 2. 【冻结魔法】对于正在加载中的视图，如果上一帧有高度，直接继承过来
        let prev = self
            .layout
            .auto_overrides
            .remove(&(term_width, term_height))
            .unwrap_or_default();
        for (name, size) in &prev {
            if !next_overrides.contains_key(name) {
                if let Some(Component::View(_)) = self.components.get(name) {
                    // 【P10】冻结判定读本端槽快照
                    if view_snap.get(name).map(|s| s.0).unwrap_or(false) {
                        let clamped_size = match size {
                            layout::WindowSize::Absolute(h) => {
                                layout::WindowSize::Absolute((*h).min(term_height).max(1))
                            }
                            other => *other,
                        };
                        next_overrides.insert(name.clone(), clamped_size);
                    }
                }
            }
        }

        self.layout
            .auto_overrides
            .insert((term_width, term_height), next_overrides);
    }
}
