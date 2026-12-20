// src/app/engine/layout.rs
// ============================================================================
// 【Phase 1 解耦】布局计算（自 src/app/mod.rs 原样搬入）
// ----------------------------------------------------------------------------
// 职责边界：把 layout_layers（布局 AST）+ 三类几何覆盖（window_rect_overrides
// 拖拽物理锁 / auto_overrides 内容自适应 / float_pct 浮窗提交百分比）解析成
// 每窗口的 WindowRect，以及为 per-sink 布局缓存提供指纹判定。
//
// 三个热点的历史包袱（为什么代码长这样 —— 搬运时逐字保留，勿"顺手重构"）：
//   * layout_fingerprint 的失效面经过 P2→P3→P4→P5a/P5b/P6 五轮修复，
//     每一轮都是真实 bug 的考古记录（他端缓存永命中吃旧布局一族症状）。
//     characterization 测试（engine/tests.rs）已钉住：确定性、可见敏感、
//     per-sink 加载态敏感、异 dims 桶不敏感 四条契约。
//   * precalculate_auto_sizes 的"冻结魔法"消灭异步加载闪烁（P3 分桶 / P9
//     浮层跳过 / P10 本端槽快照）。
//   * calc_all_rects 的 dims 戳门控（P4）决定拖拽中他端是否消费几何注入。
// ============================================================================

use crate::app::{Component, Engine};
use crate::layout::{self, WindowRect, BorderStyle};

impl Engine {
    pub fn calc_all_rects(&self, term_width: u16, term_height: u16) -> Vec<(WindowRect, String, BorderStyle, usize)> {
        // 【P3】auto_overrides 按端尺寸分桶：本端只消费本端桶（异尺寸端互不串用）
        // 【P4】拖拽几何 dims 戳门控：overrides 与 runtime 画布锚点只对"戳过的端尺寸"生效，
        // 异端走已提交百分比在自身真实画布重排（拖拽中他端 = 上次提交布局）
        let empty: std::collections::HashMap<String, layout::WindowSize> = std::collections::HashMap::new();
        let auto = self.auto_overrides.get(&(term_width, term_height)).unwrap_or(&empty);
        let drag_geom_live = self.window_rect_overrides_dims == (term_width, term_height);
        layout::calc_window_rects(
            &self.layout_layers,
            term_width,
            term_height,
            if drag_geom_live { &self.window_rect_overrides } else { &empty },
            auto,
            drag_geom_live
        )
    }

    /// 【P2】布局输入指纹（per-sink 布局缓存的命中判定）：O(components+overrides) 廉价内容哈希。
    /// 覆盖 calc_all_rects 的全部内容型输入（window_rect_overrides / auto_overrides）
    /// 与 view_rects_info 的成员面（组件键集 / 变体 / is_loading 冻结位）。
    /// 【P3】auto_overrides 按端尺寸分桶：指纹只看本端桶（他端重算不失效本端缓存）。
    /// layout_layers 的结构变更不在指纹内 —— 赋值点稀少且一律置 needs_relayout：
    /// 【P2 修复】@layout-reset 此前漏置旗标（v1 靠每 tick 无条件预键重算兜底；
    /// 多投影时代 render_all 的 force_full 同样依赖旗标，必须显式置位）。
    /// 失效方向安全：指纹只用于跳过确定性重算，误差只能是多余重算，不会假命中。
    ///
    /// 【测试契约】engine/tests.rs 钉住四条：
    ///   1) 同一引擎同 dims 两次计算结果相等（组件 HashMap 的迭代序在同一实例内稳定）；
    ///   2) 图层 visible 翻转 → 指纹变（P5a）；
    ///   3) active_sink 指到有 loading 槽的端 → 指纹变（P10 加载位随投影）；
    ///   4) window_rect_overrides 只在 dims 戳匹配的 dims 上进指纹（P4 门控）。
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
                    let loading = self.view_slot_of(self.sinks.active, k).map(|s| s.is_loading).unwrap_or(false);
                    if loading { 0x11 } else { 0x10 }
                }
                Component::Tree(_) => 0x20,
                Component::StatusBar(_) => 0x30,
                Component::Input(_) => 0x40,
            });
        }
        // 【P4】overrides 只在 dims 戳匹配时进指纹（与 calc_all_rects 门控一致）：
        // 他端拖拽中的几何注入不失效本端缓存（本端保持上次提交布局，零重算）
        if self.window_rect_overrides_dims == (term_width, term_height) {
            for (k, v) in &self.window_rect_overrides {
                h = h.wrapping_mul(31).wrapping_add(fnv1a(k) ^ size_tag(v));
            }
        }
        // 【P5a/P5b/P6】浮窗层显隐 + 提交百分比 + 布局 AST 进指纹：toggle/收尾/recalc/重组/
        // @layout-reset 改的都是层与 AST，不动 components —— 此前他端指纹不变，"先跑端"
        // 缓存永命中吃旧布局（症状族：显隐要按键刷新、浮窗收尾退默认、tile 松手收敛端序不对称）。
        // 全部几何要素变 → 全端 fp 变 → 缓存全失效，与端序无关。纯几何哈希，无分配；
        // 容器 id 不进哈希（解析计数器生成，与几何无关）。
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
                layout::LayoutNode::Window { name, size, border, .. } => {
                    *h = h.wrapping_mul(31).wrapping_add(0x5700 ^ fnv1a(name));
                    *h = h.wrapping_mul(31).wrapping_add(match border {
                        layout::BorderStyle::Box => 1,
                        layout::BorderStyle::Line => 2,
                        layout::BorderStyle::None => 3,
                    });
                    *h = h.wrapping_mul(31).wrapping_add(size.as_ref().map(size_tag).unwrap_or(0));
                }
                layout::LayoutNode::Container { direction, percent, children, .. } => {
                    *h = h.wrapping_mul(31).wrapping_add(match direction {
                        layout::Direction::Horizontal => 0xD1,
                        layout::Direction::Vertical => 0xD2,
                    });
                    *h = h.wrapping_mul(31).wrapping_add(percent.unwrap_or(0) as u64 + 0xE000);
                    *h = h.wrapping_mul(31).wrapping_add(children.len() as u64);
                    for c in children {
                        hash_node_fp(h, c);
                    }
                }
            }
        }
        h = h.wrapping_mul(31).wrapping_add(self.layout_layers.len() as u64);
        for l in &self.layout_layers {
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
        if let Some(bucket) = self.auto_overrides.get(&(term_width, term_height)) {
            for (k, v) in bucket {
                h = h.wrapping_mul(31).wrapping_add(fnv1a(k) ^ size_tag(v));
            }
        }
        h
    }

    // 预计算自适应高度，将 Auto 转化为临时的 Absolute 覆盖
    // 【P3】按端尺寸 (cols, rows) 分桶：冻结继承读"本端上一帧"，异尺寸多投影
    // 不再串用他端钳制值；单端语义不变（唯一桶 = 原全局桶）。
    pub fn precalculate_auto_sizes(&mut self, term_width: u16, term_height: u16) {
        let mut next_overrides = std::collections::HashMap::new();

        // 【P10】视图加载态/内容行数快照 = 本端槽（内容已 per-sink），一次预取供 scan/冻结用
        let view_snap: std::collections::HashMap<String, (bool, usize)> = self.components.iter().filter_map(|(n, c)| {
            if let Component::View(v) = c {
                let (loading, lines) = match self.view_slot_of(self.sinks.active, n) {
                    Some(s) => (s.is_loading, match &s.content {
                        crate::app::view::ViewContent::Text(t) => t.lines().count(),
                        _ => 1,
                    }),
                    None => (v.is_loading, v.total_lines()),
                };
                Some((n.clone(), (loading, lines)))
            } else { None }
        }).collect();

        // 1. 扫描布局树，为非加载中的节点计算最新高度
        // 【P9】浮层跳过 Auto 重拟合：拖拽收尾（float_pct/runtime_rect_override 已设）=
        // 几何被用户钉死，重排时再按内容钳高会把拖好的窗口弹回（单端浮窗拖拽释放跳变病根）。
        // 浮层几何改由 float_pct 四元组全权驱动（x/y/w/h），attach 异尺寸按比例收敛；
        // 未拖过的层不受影响（Auto 自适应语义保持）。
        for layer in &self.layout_layers {
            if layer.float_pct.is_some() || layer.runtime_rect_override.is_some() {
                continue;
            }
            Self::scan_auto_nodes(&layer.root, &self.components, term_height, &mut next_overrides, &view_snap);
        }

        // 2. 【冻结魔法】对于正在加载中的视图，如果上一帧有高度，直接继承过来！
        // 这样在异步加载的零点几秒内，窗口尺寸纹丝不动，消灭闪烁。
        let prev = self.auto_overrides.remove(&(term_width, term_height)).unwrap_or_default();
        for (name, size) in &prev {
            if !next_overrides.contains_key(name) {
                if let Some(Component::View(_)) = self.components.get(name) {
                    // 【P10】冻结判定读本端槽快照（原共享 v.is_loading）
                    if view_snap.get(name).map(|s| s.0).unwrap_or(false) {
                        // 【修复】恢复正确的 match 语法，不要用 if let Some(h) = size
                        let clamped_size = match size {
                            layout::WindowSize::Absolute(h) => {
                                layout::WindowSize::Absolute((*h).min(term_height).max(1))
                            }
                            _ => *size,
                        };
                        next_overrides.insert(name.clone(), clamped_size);
                    }
                }
            }
        }

        self.auto_overrides.insert((term_width, term_height), next_overrides);
    }

    /// Auto 节点扫描（precalculate_auto_sizes 的递归半边）。
    /// 【可见性说明】原私有 fn；标 `pub(in crate::app)` 保守兼容 —— 万一 app 树内
    /// 其他模块有引用（理论上没有），不至于编译失败。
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
                    // 【P10】加载态/内容行数读预取的本端槽快照（原共享 v.is_loading / v.content）
                    let is_loading = view_snap.get(name).map(|s| s.0).unwrap_or(false);

                    if !is_loading {
                        let content_lines = match components.get(name) {
                            Some(Component::View(_)) => {
                                view_snap.get(name).map(|s| s.1).unwrap_or(*fallback as usize)
                            }
                            Some(Component::Tree(t)) => {
                                if t.visible_ids.is_empty() {
                                    *fallback as usize
                                } else {
                                    t.visible_ids.len()
                                }
                            }
                            _ => *fallback as usize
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
}
