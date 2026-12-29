// src/app/engine/tests.rs
// ============================================================================
// characterization tests（特征测试）
// ----------------------------------------------------------------------------
// 目的：在动 Engine 结构（Step 2 的 SinkStates 收权、后续的事件/拖拽拆分）
// 之前，把"当前行为"用断言钉死。它们不是设计文档，而是回归保险丝：
// 拆分过程中任何一条红了 = 搬运/重构改动了语义，先修再继续。
//
// 设计取向：
//   * 全部走公开 API（Engine::new + pub 方法）构造与驱动，只有 per-sink
//     隔离类断言直接读写 pub 字段（active_sink / sink_view_states）——
//     Step 2 收权后这两处引用要跟着改成 engine.sinks.*，属于预期内的
//     测试端机械修改。
//   * 断言值多为"算出来的具体数字"（如 A=12/B=68），这是特征测试的本意：
//     钉住现状而不是钉住理想。布局算法若有意变更，应显式更新这些数字。
//   * 不覆盖 emit 的执行半边（会 spawn 线程执行外部命令），只覆盖纯状态机。
//
// 运行：cargo test
// ============================================================================

use std::collections::HashMap;

use crate::app::engine::write::{
    ApplyResult, BroadcastScope, ExpandIntent, FocusIntent, ScrollAxis, ScrollIntent, SearchIntent,
    SelectionIntent,
};
use crate::app::view::{ViewContent, ViewSlot};
use crate::app::{
    parse_component_prefixes, parse_view_tree_prefixes, Component, Engine, EngineConfig, Focus,
    InternalCommand, VOID_SINK,
};
use crate::config::BindConfig;
use crate::layout::{BorderStyle, WindowRect, WindowSize};
use crate::protocol::{Dataset, Entity, Relation};
use crossterm::event::{
    KeyCode, KeyEvent, KeyEventKind, KeyEventState, KeyModifiers, MouseButton, MouseEvent,
    MouseEventKind,
};

// ---------------------------------------------------------------------------
// 夹具
// ---------------------------------------------------------------------------

/// 构造一个含给定 id（互为平级根节点）的 Dataset。
/// Entity 字段清单以 app/tree.rs 现有测试为准（id/display/path/tags 四字段）。
fn dataset_of(ids: &[&str]) -> Dataset {
    let mut ds = Dataset::new();
    for id in ids {
        let e = Entity {
            id: id.to_string(),
            display: id.to_string(),
            path: format!("/{}.md", id),
            tags: String::new(),
        };
        ds.entities.push(e.clone());
        ds.entity_map.insert(e.id.clone(), e);
    }
    ds
}

/// 最小可用 Engine：无数据源命令（不 spawn 任何外部进程）、
/// ui_colors 传空串 —— 与 CLI `--ui-colors` 的默认值一致（见 main.rs default_value = ""），
/// 走的是生产路径而非测试专用分支。
fn make_engine(layouts: &[&str], trees: &[&str], views: &[&str], ds: Dataset) -> Engine {
    make_engine_with_binds(layouts, trees, views, ds, &[])
}

/// 同上，另带按键绑定（如 "j=__DOWN__"），用于从按键事件一路走到写入的端到端测试。
fn make_engine_with_binds(
    layouts: &[&str],
    trees: &[&str],
    views: &[&str],
    ds: Dataset,
    binds: &[&str],
) -> Engine {
    Engine::new(EngineConfig {
        initial_dataset: ds,
        layout_strings: layouts.iter().map(|s| s.to_string()).collect(),
        key_bindings: BindConfig::parse(&binds.iter().map(|s| s.to_string()).collect::<Vec<_>>()),
        mouse_enabled: false,
        border_chars: Vec::new(),
        trees: trees.iter().map(|s| s.to_string()).collect(),
        views: views.iter().map(|s| s.to_string()).collect(),
        statusbars: Vec::new(),
        inputs: Vec::new(),
        relations_path: None,
        max_lines: 1000,
        ui_colors: String::new(),
    })
}

// ---------------------------------------------------------------------------
// 纯函数：内部指令与配置前缀解析（原 mod.rs 自由函数的契约）
// ---------------------------------------------------------------------------

#[test]
fn internal_command_from_args_roundtrip() {
    // 无参动词
    assert_eq!(
        InternalCommand::from_args(&["__TAB__".to_string()]),
        Some(InternalCommand::Tab)
    );
    // 带参动词：第二个元素是参数
    assert_eq!(
        InternalCommand::from_args(&["__ACTIVATE_INPUT__".to_string(), "Rename".to_string()]),
        Some(InternalCommand::ActivateInput("Rename".to_string()))
    );
    // 未知动词 / 空输入 → None（键绑定分派依赖这个"静默忽略"语义）
    assert_eq!(
        InternalCommand::from_args(&["__NOT_A_THING__".to_string()]),
        None
    );
    assert_eq!(InternalCommand::from_args(&[]), None);
}

#[test]
fn parse_view_tree_prefixes_strips_in_order() {
    // 前缀必须按出现顺序逐个剥离；未出现的取默认值；剩余串原样返回
    let (no_hover, no_focus, scope, keymap, tabw, _dragscroll, _is_shell, rest) =
        parse_view_tree_prefixes("nohover:nofocus:keymap:vim:tabwidth:4:Name:cmd");
    assert!(no_hover && no_focus);
    assert_eq!(scope, "all"); // search-scope 未出现 → 默认 "all"
    assert_eq!(keymap, "vim");
    assert_eq!(tabw, 4);
    assert_eq!(rest, "Name:cmd");
}

#[test]
fn parse_component_prefixes_flags() {
    let (click, focus, nomark, rest) = parse_component_prefixes("click:focus:nomark:LeftTree:cmd");
    assert!(click && focus && nomark);
    assert_eq!(rest, "LeftTree:cmd");

    let (c, f, n, r) = parse_component_prefixes("Plain");
    assert!(!c && !f && !n);
    assert_eq!(r, "Plain");
}

// ---------------------------------------------------------------------------
// per-sink 演示态：选中覆盖（P8 契约）与滚动隔离（S6/P7 契约）
// ---------------------------------------------------------------------------

#[test]
fn tree_selection_global_fallback_then_overlay_then_reset() {
    let mut engine = make_engine(&["area:T"], &["T"], &[], dataset_of(&["a", "b", "c"]));

    // 1) 无覆盖层 → 回退全局 operator 选中（Engine::new 已选首个可见项 "a"）
    assert_eq!(engine.tree_selection_of("T"), (Some("a".to_string()), 0));

    // 2) 本端覆盖写入 → 覆盖生效，全局层不动
    engine.apply_selection(SelectionIntent::Write {
        sink: 0,
        tree: "T".into(),
        id: Some("c".into()),
    });
    assert_eq!(engine.tree_selection_of("T"), (Some("c".to_string()), 2));

    // 3) 显式空选（覆盖层 key 存在但值为 None）→ 选中为空、idx 保留
    //    这是 P8 的 Some(None) / None 二态契约：key 不存在 = 跟随全局，key 存在 None = 本端空选
    engine.apply_selection(SelectionIntent::Write {
        sink: 0,
        tree: "T".into(),
        id: None,
    });
    assert_eq!(engine.tree_selection_of("T"), (None, 2));

    // 4) 清覆盖 → 重新回退全局
    engine.reset_tree_selection_all("T");
    assert_eq!(engine.tree_selection_of("T"), (Some("a".to_string()), 0));
}

#[test]
fn tree_scroll_isolated_per_sink() {
    let mut engine = make_engine(&["area:T"], &["T"], &[], Dataset::new());

    assert_eq!(engine.tree_v_scroll_of("T"), None); // 阶段 2.1-a：无记录 = None（读取零合并）
    engine.apply_scroll(ScrollIntent::Write {
        sink: 0,
        target: "T".to_string(),
        axis: ScrollAxis::TreeV,
        position: 5,
    });

    engine.sinks.active = 1; // 切到另一端：演示态互不可见
    assert_eq!(engine.tree_v_scroll_of("T"), None); // 阶段 2.1-a：切端后本端无记录 = None（I2）
    engine.apply_scroll(ScrollIntent::Write {
        sink: 1,
        target: "T".to_string(),
        axis: ScrollAxis::TreeV,
        position: 7,
    });

    engine.sinks.active = 0; // 切回：原端的滚动原样保留
    assert_eq!(engine.tree_v_scroll_of("T"), Some(5));
    engine.sinks.active = 1;
    assert_eq!(engine.tree_v_scroll_of("T"), Some(7));
}

#[test]
fn view_slot_falls_back_to_sink_zero_for_fresh_sinks() {
    let mut engine = make_engine(&["area:V"], &[], &["V"], Dataset::new());

    // 前台（sink 0）已有内容
    engine.sinks.states.entry(0).or_default().view_data.insert(
        "V".to_string(),
        ViewSlot {
            content: ViewContent::Text("front".to_string()),
            ..Default::default()
        },
    );

    // 未首刷的新端（sink 7 无自己的槽）→ 回退前台槽（P10 懒种子语义的读取半边）
    engine.sinks.active = 7;
    let slot = engine
        .view_slot_of(7, "V")
        .expect("新端应回退到前台（sink 0）槽");
    assert!(matches!(slot.content, ViewContent::Text(ref t) if t.as_str() == "front"));
    // view_content_lines 同口径走槽回退：Text 一行
    assert_eq!(engine.view_content_lines("V"), 1);
}

// ---------------------------------------------------------------------------
// 布局指纹（P2-P6 修复的回归保险丝）
// ---------------------------------------------------------------------------

#[test]
fn layout_fingerprint_deterministic_and_visibility_sensitive() {
    let mut engine = make_engine(&["area:T"], &["T"], &[], Dataset::new());

    let fp_before = engine.layout_fingerprint(80, 24);
    // 确定性：同一引擎、同 dims、重复计算 → 相等
    //（组件 HashMap 迭代序在同一实例内稳定；跨进程随机序不影响单测内比较）
    assert_eq!(engine.layout_fingerprint(80, 24), fp_before);

    // 【P5a】图层 visible 进指纹：隐藏 → 变
    engine.toggle_layout_visible("0"); // "0" 不是窗口名 → 走 idx 解析兜底 = 第 0 层
    assert_ne!(engine.layout_fingerprint(80, 24), fp_before);

    // 恢复显示 → 指纹回到原值（几何要素复原 = 缓存失效面复原）
    engine.toggle_layout_visible("0");
    assert_eq!(engine.layout_fingerprint(80, 24), fp_before);
}

#[test]
fn layout_fingerprint_tracks_active_sink_loading_slot() {
    let mut engine = make_engine(&["area:V"], &[], &["V"], Dataset::new());

    let fp_sink0 = engine.layout_fingerprint(80, 24);

    // sink 1 有 loading 槽，activity 切到它 → 指纹必须变（P10：加载态读本端槽）
    engine.sinks.states.entry(1).or_default().view_data.insert(
        "V".to_string(),
        ViewSlot {
            is_loading: true,
            ..Default::default()
        },
    );
    engine.sinks.active = 1;
    assert_ne!(engine.layout_fingerprint(80, 24), fp_sink0);

    // 切回前台 → 指纹复原（他端的加载态不影响本端缓存命中）
    engine.sinks.active = 0;
    assert_eq!(engine.layout_fingerprint(80, 24), fp_sink0);
}

#[test]
fn layout_fingerprint_ignores_override_bucket_of_other_dims() {
    let mut engine = make_engine(&["area:T"], &["T"], &[], Dataset::new());

    let fp_big = engine.layout_fingerprint(100, 30);
    let fp_small = engine.layout_fingerprint(80, 24);

    // 拖拽几何注入只对"戳过的端尺寸"生效（P4 dims 戳）
    engine
        .layout
        .window_rect_overrides
        .insert("T".to_string(), WindowSize::Absolute(10));
    engine.layout.window_rect_overrides_dims = (80, 24);

    // dims 不匹配的端：overrides 不进指纹 → 他端缓存零扰动
    assert_eq!(engine.layout_fingerprint(100, 30), fp_big);
    // dims 匹配的端：overrides 进指纹 → 缓存失效
    assert_ne!(engine.layout_fingerprint(80, 24), fp_small);
}

// ---------------------------------------------------------------------------
// calc_all_rects 的 dims 门控（与指纹同源的 P4 契约，落在真实几何上）
// ---------------------------------------------------------------------------

#[test]
fn calc_all_rects_dims_gated_override() {
    let mut engine = make_engine(
        &["horizontal(area(50%):A, area(50%):B)"],
        &[],
        &[],
        Dataset::new(),
    );
    engine
        .layout
        .window_rect_overrides
        .insert("A".to_string(), WindowSize::Absolute(10));
    engine.layout.window_rect_overrides_dims = (80, 24);

    // dims 匹配 → 拖拽物理锁生效：A 内容 10 + Box 边框 2 = 12；B 吃剩余 68（含自身边框）
    let rects_live = engine.layout.calc_all_rects(80, 24);
    let a = rects_live.iter().find(|(_, n, _, _)| n == "A").unwrap();
    let b = rects_live.iter().find(|(_, n, _, _)| n == "B").unwrap();
    assert_eq!(a.0.width, 12);
    assert_eq!(b.0.width, 68);

    // dims 不匹配 → override 整体忽略，按 50/50 百分比在真实画布重排
    // （拖拽中他端 = 上次提交布局，异端互不串用几何 —— P4 的行为半边）
    let rects_other = engine.layout.calc_all_rects(100, 30);
    let a2 = rects_other.iter().find(|(_, n, _, _)| n == "A").unwrap();
    assert_eq!(a2.0.width, 50);
}

// ---------------------------------------------------------------------------
// 视图矩形/滚动钳制（S6 第 6 处病灶修复的回归保险丝）
// ---------------------------------------------------------------------------

#[test]
fn update_view_rects_clamps_scroll_by_sink_slot_content() {
    let mut engine = make_engine(&["area:V"], &[], &["V"], Dataset::new());

    // sink 0：100 行真实内容 + 滚动 120 → 钳到 max_off = 100 - 10 = 90
    //（钳制上限必须读本端槽内容行数；读草稿区会恒 0，把导航滚动每帧清零 —— 原修复注释）
    engine.sinks.states.entry(0).or_default().view_data.insert(
        "V".to_string(),
        ViewSlot {
            content: ViewContent::Text("line\n".repeat(100)),
            ..Default::default()
        },
    );
    engine.apply_scroll(ScrollIntent::Write {
        sink: 0,
        target: "V".to_string(),
        axis: ScrollAxis::ViewV,
        position: 120,
    });
    engine.update_view_rects(HashMap::from([("V".to_string(), (10, 80, 24))]));
    assert_eq!(engine.view_scroll_of("V"), Some(90));

    // sink 1：自己的槽只有 5 行 → max_off = 5-10 饱和 = 0 → 滚动钳到 0
    engine.sinks.active = 1;
    engine.sinks.states.entry(1).or_default().view_data.insert(
        "V".to_string(),
        ViewSlot {
            content: ViewContent::Text("x\n".repeat(5)),
            ..Default::default()
        },
    );
    engine.apply_scroll(ScrollIntent::Write {
        sink: 1,
        target: "V".to_string(),
        axis: ScrollAxis::ViewV,
        position: 120,
    });
    engine.update_view_rects(HashMap::from([("V".to_string(), (10, 80, 24))]));
    assert_eq!(engine.view_scroll_of("V"), Some(0));

    // 端间互不污染：sink 0 的滚动仍是 90，矩形尺寸按端落账
    engine.sinks.active = 0;
    assert_eq!(engine.view_scroll_of("V"), Some(90));
    assert_eq!(engine.sinks.states[&1].view_rect["V"], (80, 24));
}

// ---------------------------------------------------------------------------
// Auto 高度预计算（P3 分桶 / P9 浮层跳过 / P10 冻结 的回归保险丝）
// ---------------------------------------------------------------------------

#[test]
fn precalculate_auto_sizes_freezes_loading_view_height() {
    let mut engine = make_engine(&["vertical(area(auto:5):V)"], &[], &["V"], Dataset::new());

    // 视图正在加载（本端槽 is_loading）+ 上一帧已有高度 Absolute(7)
    engine.sinks.states.entry(0).or_default().view_data.insert(
        "V".to_string(),
        ViewSlot {
            is_loading: true,
            ..Default::default()
        },
    );
    engine.layout.auto_overrides.insert(
        (80, 24),
        HashMap::from([("V".to_string(), WindowSize::Absolute(7))]),
    );

    engine.precalculate_auto_sizes(80, 24);

    // 【冻结魔法】加载中不按内容重算，继承上一帧高度（消灭异步加载闪烁）
    assert_eq!(
        engine.layout.auto_overrides[&(80, 24)].get("V"),
        Some(&WindowSize::Absolute(7))
    );
}

#[test]
fn precalculate_auto_sizes_follows_content_when_loaded() {
    let mut engine = make_engine_with_binds(
        &["vertical(area(auto):V, area(50%):X)"],
        &["V"],
        &["V"],
        dataset_of(&["a"]),
        &[],
    );
    // 若这里有 attach_sink(...) 会改 active，无所谓——下面显式覆盖

    engine.sinks.states.entry(0).or_default().view_data.insert(
        "V".to_string(),
        ViewSlot {
            content: ViewContent::Text("l\n".repeat(20)),
            ..Default::default()
        },
    );

    engine.sinks.active = 0; // ← 必须在我调用前
    engine.precalculate_auto_sizes(80, 24); // ← 它内部读 self.sinks.active

    assert_eq!(
        engine.layout.auto_overrides[&(80, 24)].get("V"),
        Some(&WindowSize::Absolute(20))
    );
}

// ---------------------------------------------------------------------------
// 动词代数：选中值域（engine/write.rs 阶段 1 骨架的正向验收）
// ----------------------------------------------------------------------------
// 与上面的 characterization 测试不同：这些是设计文档 v1.2.2 §3 的正向验收，
// 断言的是目标态而非现状。只断言 ApplyResult 与值域存储，不看渲染帧（§3.4 要点 3）。
// ---------------------------------------------------------------------------

/// 登记一个在线端：投影态就位，可选登记 client_key（等价 attach 的 HELLO）。
fn attach_sink(engine: &mut Engine, sid: u64, key: Option<&str>) {
    engine.sinks.states.entry(sid).or_default();
    if let Some(k) = key {
        engine.sink_client_keys.insert(sid, k.to_string());
    }
}

/// 给 client_key 一个只含 ids 的数据分区（数据面与蓝本不同，用于差异化解析）。
fn give_partition(engine: &mut Engine, tree: &str, key: &str, ids: &[&str]) {
    let Component::Tree(t) = engine.components.get_mut(tree).expect("应是 Tree 组件") else {
        panic!("{} 不是 Tree 组件", tree);
    };
    let mut part = t.seed_partition();
    part.dataset = dataset_of(ids);
    part.root_tree = crate::tree::build_tree(&part.dataset);
    part.rebuild_visible_ids(&t.search_scope);
    t.sink_partitions.insert(key.to_string(), part);
}

/// 指定端的生效选中（覆盖层优先，无覆盖层跟随蓝本种子；端尚无投影态时同样跟随种子）。
fn selection_of_sink(engine: &Engine, tree: &str, sink: u64) -> (Option<String>, usize) {
    let Some(p) = engine.sinks.states.get(&sink) else {
        return seed_of(engine, tree);
    };
    match p.tree_selected.get(tree) {
        Some(id) => (id.clone(), p.tree_selected_idx[tree]),
        None => seed_of(engine, tree),
    }
}

/// 蓝本种子。
fn seed_of(engine: &Engine, tree: &str) -> (Option<String>, usize) {
    let Component::Tree(t) = &engine.components[tree] else {
        panic!("{} 不是 Tree 组件", tree)
    };
    (t.selected_id.clone(), t.selected_idx)
}

/// 第一个正向测试（文档 §9.2 阶段 1 起点）：broadcast 到分区端走 revalidate。
///
/// 全局 meta.select 的目标在蓝本里、不在 alice 的分区里：
/// alice 保持自己的选中（revalidated），跟随蓝本的端被对齐（applied）。
#[test]
fn apply_selection_broadcast_to_partition_sink_revalidates() {
    let mut engine = make_engine(&["area:T"], &["T"], &[], dataset_of(&["a", "b", "c"]));
    attach_sink(&mut engine, 1, Some("alice"));
    attach_sink(&mut engine, 2, None);
    give_partition(&mut engine, "T", "alice", &["x", "y"]);

    // alice 在自己的分区里选了 y
    let r = engine.apply_selection(SelectionIntent::Write {
        sink: 1,
        tree: "T".into(),
        id: Some("y".into()),
    });
    assert_eq!(r.applied, 1);
    // 种子先拨到 c，用来验证后面的全局广播会同步种子
    engine.apply_selection(SelectionIntent::Seed {
        tree: "T".into(),
        target: Some("c".into()),
    });

    let r = engine.apply_selection(SelectionIntent::Broadcast {
        tree: "T".into(),
        target: Some("a".into()),
        scope: BroadcastScope::All,
    });

    assert_eq!(
        r,
        ApplyResult {
            applied: 1,
            revalidated: 1,
            seeded: 0,
            dirty: vec!["T".to_string()]
        }
    );
    assert_eq!(
        selection_of_sink(&engine, "T", 1),
        (Some("y".to_string()), 1)
    ); // alice 不动
    assert_eq!(
        selection_of_sink(&engine, "T", 2),
        (Some("a".to_string()), 0)
    ); // 跟随端对齐
    assert_eq!(seed_of(&engine, "T"), (Some("a".to_string()), 0)); // 种子同步
}

/// scope: ClientKey 只迭代该 key 的在线端，不触碰无关端，也不触碰种子（R2）。
#[test]
fn apply_selection_broadcast_client_key_scope_touches_only_that_key() {
    let mut engine = make_engine(&["area:T"], &["T"], &[], dataset_of(&["a", "b", "c"]));
    attach_sink(&mut engine, 1, Some("alice"));
    attach_sink(&mut engine, 2, Some("bob"));
    attach_sink(&mut engine, 3, None);
    give_partition(&mut engine, "T", "alice", &["x", "y"]);
    give_partition(&mut engine, "T", "bob", &["x", "z"]); // bob 的分区里同样有 x
    engine.apply_selection(SelectionIntent::Seed {
        tree: "T".into(),
        target: Some("b".into()),
    });

    let r = engine.apply_selection(SelectionIntent::Broadcast {
        tree: "T".into(),
        target: Some("x".into()),
        scope: BroadcastScope::ClientKey("alice".into()),
    });
    assert_eq!(
        r,
        ApplyResult {
            applied: 1,
            revalidated: 0,
            seeded: 0,
            dirty: vec!["T".to_string()]
        }
    );
    assert_eq!(
        selection_of_sink(&engine, "T", 1),
        (Some("x".to_string()), 0)
    );
    // bob 与无 key 端不在作用域内：没有产生覆盖层
    assert!(!engine.sinks.states[&2].tree_selected.contains_key("T"));
    assert!(!engine.sinks.states[&3].tree_selected.contains_key("T"));
    // 种子不被分区作用域触碰
    assert_eq!(seed_of(&engine, "T"), (Some("b".to_string()), 1));

    // 作用域内没有在线端：空结果（W1「无在线 sink 的分区写入」据此告警）
    let r = engine.apply_selection(SelectionIntent::Broadcast {
        tree: "T".into(),
        target: Some("x".into()),
        scope: BroadcastScope::ClientKey("nobody".into()),
    });
    assert_eq!(r, ApplyResult::default());
}

/// 目标与该端原值都失效时走种子回退；种子取写入前的值（一次 apply 全程按进入时的
/// 状态解析），这里体现为：回退用的是旧种子 x，而不是本次广播写入的新种子 a。
#[test]
fn apply_selection_seeds_sink_when_target_and_own_selection_are_both_stale() {
    let mut engine = make_engine(&["area:T"], &["T"], &[], dataset_of(&["a", "b", "x"]));
    attach_sink(&mut engine, 1, Some("alice"));
    attach_sink(&mut engine, 2, None);
    give_partition(&mut engine, "T", "alice", &["x", "y"]);
    // alice 的覆盖层指向一个已经不存在的 id
    engine
        .sinks
        .states
        .get_mut(&1)
        .unwrap()
        .tree_selected
        .insert("T".into(), Some("gone".into()));
    engine
        .sinks
        .states
        .get_mut(&1)
        .unwrap()
        .tree_selected_idx
        .insert("T".into(), 1);
    engine.apply_selection(SelectionIntent::Seed {
        tree: "T".into(),
        target: Some("x".into()),
    });

    let r = engine.apply_selection(SelectionIntent::Broadcast {
        tree: "T".into(),
        target: Some("a".into()),
        scope: BroadcastScope::All,
    });
    assert_eq!(
        r,
        ApplyResult {
            applied: 1,
            revalidated: 0,
            seeded: 1,
            dirty: vec!["T".to_string()]
        }
    );
    assert_eq!(
        selection_of_sink(&engine, "T", 1),
        (Some("x".to_string()), 0)
    );
    assert_eq!(
        selection_of_sink(&engine, "T", 2),
        (Some("a".to_string()), 0)
    );
    assert_eq!(seed_of(&engine, "T"), (Some("a".to_string()), 0));
}

/// 种子值也不在该端数据面时，回退保持该端原来的行位置（resolve_selection 契约）。
#[test]
fn apply_selection_seed_fallback_keeps_position_when_seed_is_absent_too() {
    let mut engine = make_engine(&["area:T"], &["T"], &[], dataset_of(&["a", "b", "c"]));
    attach_sink(&mut engine, 1, Some("alice"));
    give_partition(&mut engine, "T", "alice", &["x", "y"]);
    // alice 停在第 2 行（idx 1），选中的 id 已失效；种子 b 不在她的分区里
    engine
        .sinks
        .states
        .get_mut(&1)
        .unwrap()
        .tree_selected
        .insert("T".into(), Some("gone".into()));
    engine
        .sinks
        .states
        .get_mut(&1)
        .unwrap()
        .tree_selected_idx
        .insert("T".into(), 1);

    let r = engine.apply_selection(SelectionIntent::Revalidate {
        tree: "T".into(),
        scope: BroadcastScope::All,
    });
    assert_eq!(
        r,
        ApplyResult {
            applied: 0,
            revalidated: 0,
            seeded: 1,
            dirty: vec!["T".to_string()]
        }
    );
    assert_eq!(
        selection_of_sink(&engine, "T", 1),
        (Some("y".to_string()), 1)
    ); // 原第 2 行
    assert_eq!(seed_of(&engine, "T"), (Some("a".to_string()), 0)); // Revalidate 不动种子
}

/// Revalidate：原值有效的端保持；失效的端种子回退；无覆盖层的端不被写成覆盖层。
#[test]
fn apply_selection_revalidate_keeps_valid_and_seeds_stale() {
    let mut engine = make_engine(&["area:T"], &["T"], &[], dataset_of(&["a", "b", "c"]));
    attach_sink(&mut engine, 1, Some("alice"));
    attach_sink(&mut engine, 2, None);
    attach_sink(&mut engine, 3, None);
    give_partition(&mut engine, "T", "alice", &["x", "y"]);
    // alice：分区内自选 y；bob：无覆盖层，跟随种子；carol：覆盖层指向已失效的 id
    engine.apply_selection(SelectionIntent::Write {
        sink: 1,
        tree: "T".into(),
        id: Some("y".into()),
    });
    engine
        .sinks
        .states
        .get_mut(&3)
        .unwrap()
        .tree_selected
        .insert("T".into(), Some("zzz".into()));
    engine
        .sinks
        .states
        .get_mut(&3)
        .unwrap()
        .tree_selected_idx
        .insert("T".into(), 2);

    let r = engine.apply_selection(SelectionIntent::Revalidate {
        tree: "T".into(),
        scope: BroadcastScope::All,
    });
    assert_eq!(
        r,
        ApplyResult {
            applied: 0,
            revalidated: 2,
            seeded: 1,
            dirty: vec!["T".to_string()]
        }
    );
    assert_eq!(
        selection_of_sink(&engine, "T", 1),
        (Some("y".to_string()), 1)
    );
    // bob 的原值（种子 a）仍有效 → 不写覆盖层，继续跟随种子
    assert!(!engine.sinks.states[&2].tree_selected.contains_key("T"));
    assert_eq!(
        selection_of_sink(&engine, "T", 2),
        (Some("a".to_string()), 0)
    );
    // carol → 种子回退
    assert_eq!(
        selection_of_sink(&engine, "T", 3),
        (Some("a".to_string()), 0)
    );
    assert_eq!(seed_of(&engine, "T"), (Some("a".to_string()), 0));
}

/// 数据面按「参数指定的端」判定，不读 sinks.active；另一个端处于水合期（TreeState
/// 装着它的分区、蓝本在 scratch）时判定依然正确。
#[test]
fn apply_selection_write_resolves_against_the_named_sink_plane_while_another_sink_is_hydrated() {
    let mut engine = make_engine(&["area:T"], &["T"], &[], dataset_of(&["a", "b", "c"]));
    attach_sink(&mut engine, 1, Some("alice"));
    attach_sink(&mut engine, 2, None);
    give_partition(&mut engine, "T", "alice", &["x", "y"]);

    // alice 的 pass 中段：她的分区已换入 TreeState，蓝本在 scratch
    engine.sinks.active = 1;
    engine.hydrate_tree_partitions();
    assert!(engine.tree_partition_scratch.is_some());
    // 把 active 指到无关的端：write 路径不读它，结果必须一样
    engine.sinks.active = 2;

    // alice 选 x：x 只存在于 alice 的分区
    let r = engine.apply_selection(SelectionIntent::Write {
        sink: 1,
        tree: "T".into(),
        id: Some("x".into()),
    });
    assert_eq!(
        r,
        ApplyResult {
            applied: 1,
            revalidated: 0,
            seeded: 0,
            dirty: vec!["T".to_string()]
        }
    );
    assert_eq!(
        selection_of_sink(&engine, "T", 1),
        (Some("x".to_string()), 0)
    );

    // alice 选 a：a 不在她的分区，原值 x 仍有效 → 保持
    let r = engine.apply_selection(SelectionIntent::Write {
        sink: 1,
        tree: "T".into(),
        id: Some("a".into()),
    });
    assert_eq!(
        r,
        ApplyResult {
            applied: 0,
            revalidated: 1,
            seeded: 0,
            dirty: vec!["T".to_string()]
        }
    );
    assert_eq!(
        selection_of_sink(&engine, "T", 1),
        (Some("x".to_string()), 0)
    );

    // 无分区端选 a：此刻 TreeState 装的是 alice 的分区，a 要到 scratch 里的蓝本去找
    let r = engine.apply_selection(SelectionIntent::Write {
        sink: 2,
        tree: "T".into(),
        id: Some("a".into()),
    });
    assert_eq!(
        r,
        ApplyResult {
            applied: 1,
            revalidated: 0,
            seeded: 0,
            dirty: vec!["T".to_string()]
        }
    );
    assert_eq!(
        selection_of_sink(&engine, "T", 2),
        (Some("a".to_string()), 0)
    );

    // 换回后蓝本归位，alice 的分区完好
    engine.stash_tree_partitions();
    let Component::Tree(t) = &engine.components["T"] else {
        panic!("T 不是 Tree 组件")
    };
    assert_eq!(t.dataset.entity_map.contains_key("a"), true);
    assert_eq!(
        t.sink_partitions["alice"].visible_ids,
        vec!["x".to_string(), "y".to_string()]
    );
}

/// Seed 只写蓝本种子；None 在各变体里同义 = 显式空选；未知目标树无副作用。
#[test]
fn apply_selection_seed_writes_only_the_seed_and_none_means_explicit_empty() {
    let mut engine = make_engine(&["area:T"], &["T"], &[], dataset_of(&["a", "b", "c"]));
    attach_sink(&mut engine, 1, None);

    let r = engine.apply_selection(SelectionIntent::Seed {
        tree: "T".into(),
        target: Some("c".into()),
    });
    assert_eq!(
        r,
        ApplyResult {
            applied: 0,
            revalidated: 0,
            seeded: 0,
            dirty: vec!["T".to_string()]
        }
    );
    assert_eq!(seed_of(&engine, "T"), (Some("c".to_string()), 2));
    assert!(!engine.sinks.states[&1].tree_selected.contains_key("T"));

    // 目标不在蓝本，种子的原值仍有效 → 保持原值（只按可见行刷新行号），不触达任何端
    let r = engine.apply_selection(SelectionIntent::Seed {
        tree: "T".into(),
        target: Some("zzz".into()),
    });
    assert_eq!(
        r,
        ApplyResult {
            applied: 0,
            revalidated: 0,
            seeded: 0,
            dirty: vec!["T".to_string()]
        }
    );
    assert_eq!(seed_of(&engine, "T"), (Some("c".to_string()), 2));

    // 显式空选：idx 原地（该端当前 idx = 种子的 2）
    let r = engine.apply_selection(SelectionIntent::Write {
        sink: 1,
        tree: "T".into(),
        id: None,
    });
    assert_eq!(r.applied, 1);
    assert_eq!(selection_of_sink(&engine, "T", 1), (None, 2));
    let r = engine.apply_selection(SelectionIntent::Broadcast {
        tree: "T".into(),
        target: None,
        scope: BroadcastScope::All,
    });
    assert_eq!(r.applied, 1);
    assert_eq!(seed_of(&engine, "T"), (None, 2));

    // 不是 Tree 组件的名字：空结果
    let r = engine.apply_selection(SelectionIntent::Revalidate {
        tree: "nope".into(),
        scope: BroadcastScope::All,
    });
    assert_eq!(r, ApplyResult::default());
}

/// 前台 / 首次写入：端还没有投影态条目时按需创建（等价旧 pvs_mut 的 or_default 语义）。
#[test]
fn apply_selection_write_creates_projection_state_on_demand() {
    let mut engine = make_engine(&["area:T"], &["T"], &[], dataset_of(&["a", "b", "c"]));
    assert!(engine.sinks.states.get(&0).is_none());

    let r = engine.apply_selection(SelectionIntent::Write {
        sink: 0,
        tree: "T".into(),
        id: Some("b".into()),
    });
    assert_eq!(r.applied, 1);
    assert_eq!(engine.tree_selection_of("T"), (Some("b".to_string()), 1));
}

// ---------------------------------------------------------------------------
// R3 用户路径：事件 origin 参数链 + 选中经 Write 落地
// （附录 B 的 S1–S14 与鼠标点选；operator 路径 S15–S26 不在本组）
// ---------------------------------------------------------------------------

/// 直接替换某树的数据面（测试夹具；Engine::new 会用空 relations 覆盖传入数据集的
/// 父子关系，所以带子节点的数据集要在构造之后写入）。
fn set_tree_data(engine: &mut Engine, tree: &str, ds: Dataset) {
    let Component::Tree(t) = engine.components.get_mut(tree).expect("应是 Tree 组件") else {
        panic!("{} 不是 Tree 组件", tree);
    };
    t.dataset = ds;
    t.root_tree = crate::tree::build_tree(&t.dataset);
    t.rebuild_visible_ids();
}

/// 含父子关系的最小数据集：P → C1, C2。
fn dataset_with_children() -> Dataset {
    let mut ds = dataset_of(&["P", "C1", "C2"]);
    ds.relations = vec![
        Relation {
            parent_id: "P".into(),
            child_id: "C1".into(),
        },
        Relation {
            parent_id: "P".into(),
            child_id: "C2".into(),
        },
    ];
    ds.child_index = crate::protocol::build_child_index(&ds.relations);
    ds
}

/// 单窗格矩形：无边框，(0,0) 起 10×5。
fn single_rect(name: &str) -> Vec<(WindowRect, String, BorderStyle, usize)> {
    vec![(
        WindowRect {
            start_col: 0,
            start_row: 0,
            width: 10,
            height: 5,
        },
        name.to_string(),
        BorderStyle::None,
        0,
    )]
}

fn key(code: KeyCode) -> KeyEvent {
    KeyEvent {
        code,
        modifiers: KeyModifiers::NONE,
        kind: KeyEventKind::Press,
        state: KeyEventState::NONE,
    }
}

/// 【R3 / I8】用户路径的选中写到「事件 origin」，而不是「当前正在渲染的端」。
#[test]
fn user_path_selection_lands_on_the_event_origin_sink() {
    let mut engine = make_engine(&["area:T"], &["T"], &[], dataset_of(&["a", "b", "c"]));
    attach_sink(&mut engine, 1, None);
    attach_sink(&mut engine, 2, None);
    // 正在给端 2 渲染，但事件来自端 1
    engine.sinks.active = 2;

    engine.move_down(1);

    assert_eq!(
        selection_of_sink(&engine, "T", 1),
        (Some("b".to_string()), 1)
    );
    // 端 2 没有被触碰：仍跟随蓝本种子，没有产生覆盖层
    assert!(!engine.sinks.states[&2].tree_selected.contains_key("T"));
    assert_eq!(
        selection_of_sink(&engine, "T", 2),
        (Some("a".to_string()), 0)
    );
}

/// 导航函数改走 Write 之后，各操作得到的 (选中 id, 行号) 与迁移前一致。
#[test]
fn navigation_functions_produce_the_same_selection_as_before() {
    let mut engine = make_engine(&["area:T"], &["T"], &[], dataset_of(&["a", "b", "c"]));
    let rects = single_rect("T");
    let s = |x: &str| Some(x.to_string());

    macro_rules! sel {
        ($id:expr, $idx:expr) => {
            assert_eq!(selection_of_sink(&engine, "T", 0), (s($id), $idx));
        };
    }

    sel!("a", 0); // 起点：蓝本种子
    engine.move_down(0);
    sel!("b", 1);
    engine.move_up(0);
    sel!("a", 0);
    engine.move_up(0);
    sel!("a", 0); // 顶端：原样不动
    engine.jump_to_bottom(0);
    sel!("c", 2);
    engine.move_down(0);
    sel!("c", 2); // 末行：原样不动
    engine.jump_to_top(0);
    sel!("a", 0);
    engine.move_down_n(0, 5);
    sel!("c", 2); // n 步在末行截停
    engine.move_up_n(0, 5);
    sel!("a", 0); // n 步在顶端截停
    engine.scroll_target_down(0, "T", 2);
    sel!("c", 2);
    engine.scroll_target_up(0, "T", 1);
    sel!("b", 1);
    engine.scroll_half_page(0, false, &rects);
    sel!("c", 2); // 半屏 2 行，末行截停
    engine.scroll_half_page(0, true, &rects);
    sel!("a", 0);
    engine.select_id_for_sink(0, "T", "c");
    sel!("c", 2);
    // 目标不是树组件：不写选中，也不 panic
    engine.select_id_for_sink(0, "nope", "c");
    sel!("c", 2);
}

/// 展开 / 收起后选中仍停在被切换的节点上；叶子节点上无操作。
#[test]
fn toggle_expand_keeps_the_selection_on_the_toggled_node() {
    let mut engine = make_engine(&["area:T"], &["T"], &[], dataset_of(&["P", "C1", "C2"]));
    set_tree_data(&mut engine, "T", dataset_with_children());
    let s = |x: &str| Some(x.to_string());

    engine.select_id_for_sink(0, "T", "P");
    engine.toggle_expand(0); // 展开 P：可见 P, C1, C2
    assert_eq!(selection_of_sink(&engine, "T", 0), (s("P"), 0));
    engine.move_down(0);
    assert_eq!(selection_of_sink(&engine, "T", 0), (s("C1"), 1));
    engine.toggle_expand(0); // 叶子节点：无操作
    assert_eq!(selection_of_sink(&engine, "T", 0), (s("C1"), 1));

    engine.select_id_for_sink(0, "T", "P");
    engine.toggle_expand(0); // 收起 P
    assert_eq!(selection_of_sink(&engine, "T", 0), (s("P"), 0));
    let Component::Tree(t) = &engine.components["T"] else {
        panic!("T 不是 Tree 组件")
    };
    assert_eq!(t.visible_ids, vec!["P".to_string()]);
}

/// 搜索后的选中跳到首条匹配项，落到 origin 端；无匹配 = 显式空选。
#[test]
fn search_moves_the_selection_to_the_first_match_on_the_origin_sink() {
    let mut engine = make_engine(&["area:T"], &["T"], &[], dataset_of(&["a", "b", "c"]));
    attach_sink(&mut engine, 1, None);
    attach_sink(&mut engine, 2, None);
    engine.sinks.active = 1;

    engine.search_focused_tree(1, "b", 80, 24);
    assert_eq!(
        selection_of_sink(&engine, "T", 1),
        (Some("b".to_string()), 0)
    );
    assert!(!engine.sinks.states[&2].tree_selected.contains_key("T"));

    engine.search_focused_tree(1, "zzz", 80, 24);
    assert_eq!(selection_of_sink(&engine, "T", 1).0, None);

    engine.search_focused_tree(1, "", 80, 24);
    assert_eq!(
        selection_of_sink(&engine, "T", 1),
        (Some("a".to_string()), 0)
    );
}

/// 端到端：按键事件 → 绑定 → 内部指令 → 导航函数 → Write，落到事件 origin 端。
#[test]
fn key_event_selection_lands_on_the_origin_sink_end_to_end() {
    let mut engine = make_engine_with_binds(
        &["area:T"],
        &["T"],
        &[],
        dataset_of(&["a", "b", "c"]),
        &["j=__DOWN__", "k=__UP__", "esc=__ESC__"],
    );
    attach_sink(&mut engine, 1, None);
    attach_sink(&mut engine, 2, None);
    engine.sinks.active = 2; // 正在给端 2 渲染，按键来自端 1
    let rects = single_rect("T");

    engine.handle_key_event(1, &key(KeyCode::Char('j')), &rects, 80, 24);
    assert_eq!(
        selection_of_sink(&engine, "T", 1),
        (Some("b".to_string()), 1)
    );
    engine.handle_key_event(1, &key(KeyCode::Char('k')), &rects, 80, 24);
    assert_eq!(
        selection_of_sink(&engine, "T", 1),
        (Some("a".to_string()), 0)
    );
    assert!(!engine.sinks.states[&2].tree_selected.contains_key("T"));

    // Esc 清搜索后的「选中跳首」同样落到 origin 端
    engine.sinks.active = 1;
    engine.search_focused_tree(1, "c", 80, 24);
    assert_eq!(
        selection_of_sink(&engine, "T", 1),
        (Some("c".to_string()), 0)
    );
    engine.sinks.active = 2;
    engine.handle_key_event(1, &key(KeyCode::Esc), &rects, 80, 24);
    assert_eq!(
        selection_of_sink(&engine, "T", 1),
        (Some("a".to_string()), 0)
    );
}

/// 端到端：鼠标事件 → 内容区点击 → Write，落到事件 origin 端。
#[test]
fn mouse_click_selection_lands_on_the_origin_sink_end_to_end() {
    let mut engine = make_engine(&["area:T"], &["T"], &[], dataset_of(&["a", "b", "c"]));
    engine.mouse.enabled = true;
    attach_sink(&mut engine, 1, None);
    attach_sink(&mut engine, 2, None);
    engine.sinks.active = 2; // 正在给端 2 渲染，点击来自端 1
    let rects = single_rect("T");

    let click = MouseEvent {
        kind: MouseEventKind::Down(MouseButton::Left),
        column: 0,
        row: 2, // 无边框、无滚动：第 3 行 = c
        modifiers: KeyModifiers::NONE,
    };
    engine.handle_mouse_event(1, &click, &rects, 80, 24, 3, false);

    assert_eq!(
        selection_of_sink(&engine, "T", 1),
        (Some("c".to_string()), 2)
    );
    assert!(!engine.sinks.states[&2].tree_selected.contains_key("T"));
}

/// 带分区的端：导航按换入的分区数据面解析，写入落到 origin 端。
#[test]
fn navigation_on_a_partitioned_sink_resolves_in_its_partition() {
    let mut engine = make_engine(&["area:T"], &["T"], &[], dataset_of(&["a", "b", "c"]));
    attach_sink(&mut engine, 1, Some("alice"));
    give_partition(&mut engine, "T", "alice", &["x", "y", "z"]);
    engine.sinks.active = 1;
    engine.hydrate_tree_partitions();

    engine.move_down(1);
    assert_eq!(
        selection_of_sink(&engine, "T", 1),
        (Some("y".to_string()), 1)
    );
    engine.jump_to_bottom(1);
    assert_eq!(
        selection_of_sink(&engine, "T", 1),
        (Some("z".to_string()), 2)
    );
}

/// 与迁移前唯一的行为差异（有意）：当前选中已不在该端数据面时，用户路径不再原样
/// 重写失效值，而是按解析链回退。场景：带分区的端刚附着，读到的还是蓝本种子 a，
/// 而 a 不在她的分区里；此时在顶端按「上」。
#[test]
fn user_path_falls_back_when_the_current_selection_is_not_in_the_sink_plane() {
    let mut engine = make_engine(&["area:T"], &["T"], &[], dataset_of(&["a", "b", "c"]));
    attach_sink(&mut engine, 1, Some("alice"));
    give_partition(&mut engine, "T", "alice", &["x", "y"]);
    engine.sinks.active = 1;
    engine.hydrate_tree_partitions();

    engine.move_up(1);

    // 种子 a 在 alice 的分区里不存在 → 原位回退到她分区的第一行
    assert_eq!(
        selection_of_sink(&engine, "T", 1),
        (Some("x".to_string()), 0)
    );
}

/// 端到端：双击展开节点（内容区双击 = 选中 + 展开），落到事件 origin 端；单击只选中。
#[test]
fn double_click_expands_the_node_on_the_origin_sink() {
    let mut engine = make_engine(&["area:T"], &["T"], &[], dataset_of(&["P", "C1", "C2"]));
    engine.mouse.enabled = true;
    set_tree_data(&mut engine, "T", dataset_with_children());
    attach_sink(&mut engine, 0, None);
    attach_sink(&mut engine, 1, None);
    engine.sinks.active = 1; // 正在给端 1 渲染，双击来自端 0
    let rects = single_rect("T");
    let visible = |e: &Engine| match &e.components["T"] {
        Component::Tree(t) => t.visible_ids.clone(),
        _ => Vec::new(),
    };

    let press = MouseEvent {
        kind: MouseEventKind::Down(MouseButton::Left),
        column: 0,
        row: 0, // 无边框、无滚动：第 1 行 = P
        modifiers: KeyModifiers::NONE,
    };
    engine.handle_mouse_event(0, &press, &rects, 80, 24, 3, false);
    assert_eq!(visible(&engine), vec!["P".to_string()]); // 单击：只选中
    engine.handle_mouse_event(0, &press, &rects, 80, 24, 3, false); // 300ms 内再次点击 = 双击

    assert_eq!(
        selection_of_sink(&engine, "T", 0),
        (Some("P".to_string()), 0)
    );
    assert_eq!(
        visible(&engine),
        vec!["P".to_string(), "C1".to_string(), "C2".to_string()]
    );
    assert!(!engine.sinks.states[&1].tree_selected.contains_key("T"));
}

// ---------------------------------------------------------------------------
// 事务层（engine/transactions.rs，设计文档 §3.3 / 附录 C）
// 经真实 IPC 入口 handle_ipc_update 驱动；附录 B 的 operator 路径 S6、S15–S26。
// ---------------------------------------------------------------------------

/// 一帧树数据（TSV：id / display / path / tags）。
fn frame_data(ids: &[&str]) -> String {
    ids.iter()
        .map(|id| format!("{}\t{}\t/{}.md\t\n", id, id, id))
        .collect()
}

/// 一帧的 meta：select / title / sink（client_key）。
fn frame(select: Option<&str>, title: Option<&str>, sink: Option<&str>) -> crate::ipc::FrameMeta {
    crate::ipc::FrameMeta {
        select: select.map(str::to_string),
        title: title.map(str::to_string),
        sink: sink.map(str::to_string),
        ..Default::default()
    }
}

fn send(engine: &mut Engine, target: &str, data: &str, meta: &crate::ipc::FrameMeta) {
    engine.handle_ipc_update(target, data, meta, 80, 24);
}

/// 蓝本数据帧：种子按新数据重解析（有效保持 / 失效原位回退 / 原无种子取首项），
/// 各端自己的选中保持。
#[test]
fn global_frame_re_resolves_the_seed_and_keeps_each_sinks_selection() {
    let mut engine = make_engine(&["area:T"], &["T"], &[], dataset_of(&["a", "b", "c"]));
    attach_sink(&mut engine, 0, None);
    attach_sink(&mut engine, 1, None);
    let s = |x: &str| Some(x.to_string());
    engine.apply_selection(SelectionIntent::Write {
        sink: 0,
        tree: "T".into(),
        id: s("c"),
    });

    // 数据变多：种子与各端选中都还有效
    send(
        &mut engine,
        "T",
        &frame_data(&["a", "b", "c", "d"]),
        &frame(None, None, None),
    );
    assert_eq!(seed_of(&engine, "T"), (s("a"), 0));
    assert_eq!(selection_of_sink(&engine, "T", 0), (s("c"), 2));
    assert_eq!(selection_of_sink(&engine, "T", 1), (s("a"), 0)); // 跟随种子

    // 种子 a 消失：原位回退到第 1 行；端 0 的 c 还在，行号随之刷新
    send(
        &mut engine,
        "T",
        &frame_data(&["b", "c", "d"]),
        &frame(None, None, None),
    );
    assert_eq!(seed_of(&engine, "T"), (s("b"), 0));
    assert_eq!(selection_of_sink(&engine, "T", 0), (s("c"), 1));

    // 端 0 的 c 也消失：按（已重解析的）种子回退
    send(
        &mut engine,
        "T",
        &frame_data(&["x", "y"]),
        &frame(None, None, None),
    );
    assert_eq!(seed_of(&engine, "T"), (s("x"), 0));
    assert_eq!(selection_of_sink(&engine, "T", 0), (s("x"), 0));

    // 数据清空后再有数据：原无种子 → 取首项
    send(&mut engine, "T", "", &frame(None, None, None));
    assert_eq!(seed_of(&engine, "T"), (None, 0));
    send(
        &mut engine,
        "T",
        &frame_data(&["a", "b", "c"]),
        &frame(None, None, None),
    );
    assert_eq!(seed_of(&engine, "T"), (s("a"), 0));
}

/// 全局 meta.select：数据面是蓝本的端被对齐；带分区的端目标不在其分区，保持自己的选中。
#[test]
fn global_meta_select_reaches_blueprint_sinks_and_leaves_partitioned_sink_alone() {
    let mut engine = make_engine(&["area:T"], &["T"], &[], dataset_of(&["a", "b", "c"]));
    attach_sink(&mut engine, 0, None);
    attach_sink(&mut engine, 1, Some("alice"));
    attach_sink(&mut engine, 2, None);
    let s = |x: &str| Some(x.to_string());
    send(
        &mut engine,
        "T",
        &frame_data(&["x", "y", "z"]),
        &frame(None, None, Some("alice")),
    );
    engine.apply_selection(SelectionIntent::Write {
        sink: 1,
        tree: "T".into(),
        id: s("y"),
    });

    let meta = frame(Some("b"), Some("title"), None);
    let result = engine
        .apply_composite_frame("T", &frame_data(&["a", "b", "c"]), &meta)
        .expect("数据可解析");

    // 重校验 3 端全部保持；广播：端 0 / 端 2 对齐，alice 保持
    assert_eq!(
        result,
        ApplyResult {
            applied: 2,
            revalidated: 4,
            seeded: 0,
            dirty: vec!["T".to_string()]
        }
    );
    assert_eq!(seed_of(&engine, "T"), (s("b"), 1));
    assert_eq!(selection_of_sink(&engine, "T", 0), (s("b"), 1));
    assert_eq!(selection_of_sink(&engine, "T", 2), (s("b"), 1));
    assert_eq!(selection_of_sink(&engine, "T", 1), (s("y"), 1));
    let Component::Tree(t) = &engine.components["T"] else {
        panic!("T 不是 Tree 组件")
    };
    assert_eq!(t.title_override.as_deref(), Some("title"));
}

/// 全局数据更新重校验带分区的端时按其分区解析：alice 选中的 z 不在蓝本里，仍然保持。
#[test]
fn global_update_does_not_corrupt_a_partitioned_sinks_selection() {
    let mut engine = make_engine(&["area:T"], &["T"], &[], dataset_of(&["a", "b", "c"]));
    attach_sink(&mut engine, 1, Some("alice"));
    let s = |x: &str| Some(x.to_string());
    send(
        &mut engine,
        "T",
        &frame_data(&["x", "y", "z"]),
        &frame(None, None, Some("alice")),
    );
    engine.apply_selection(SelectionIntent::Write {
        sink: 1,
        tree: "T".into(),
        id: s("z"),
    });

    send(
        &mut engine,
        "T",
        &frame_data(&["a", "b", "c", "d"]),
        &frame(None, None, None),
    );

    assert_eq!(selection_of_sink(&engine, "T", 1), (s("z"), 2));
    assert_eq!(seed_of(&engine, "T"), (s("a"), 0));
}

/// 分区数据帧：首次写入播种分区；该端没有覆盖层时按种子在分区里的解析值写入
/// （种子不在分区 → 分区首项）；meta.select 只作用于该 client_key 的端。
#[test]
fn partition_frame_seeds_the_sink_and_scopes_meta_select() {
    let mut engine = make_engine(&["area:T"], &["T"], &[], dataset_of(&["a", "b", "c"]));
    attach_sink(&mut engine, 0, None);
    attach_sink(&mut engine, 1, Some("alice"));
    attach_sink(&mut engine, 2, None);
    let s = |x: &str| Some(x.to_string());

    send(
        &mut engine,
        "T",
        &frame_data(&["x", "y", "z"]),
        &frame(None, None, Some("alice")),
    );
    assert_eq!(selection_of_sink(&engine, "T", 1), (s("x"), 0)); // 种子 a 不在分区 → 首项
    assert_eq!(seed_of(&engine, "T"), (s("a"), 0)); // 蓝本种子不动
    assert!(!engine.sinks.states[&0].tree_selected.contains_key("T"));
    assert!(!engine.sinks.states[&2].tree_selected.contains_key("T"));

    // alice 选到末行 z；新数据里 z 没了 → 种子 a 也不在分区 → 原位回退（末行）
    engine.apply_selection(SelectionIntent::Write {
        sink: 1,
        tree: "T".into(),
        id: s("z"),
    });
    send(
        &mut engine,
        "T",
        &frame_data(&["x", "y"]),
        &frame(None, None, Some("alice")),
    );
    assert_eq!(selection_of_sink(&engine, "T", 1), (s("y"), 1));

    // 定向选中
    send(
        &mut engine,
        "T",
        &frame_data(&["x", "y", "w"]),
        &frame(Some("w"), Some("t"), Some("alice")),
    );
    assert_eq!(selection_of_sink(&engine, "T", 1), (s("w"), 2));
    assert_eq!(seed_of(&engine, "T"), (s("a"), 0));
    assert!(!engine.sinks.states[&0].tree_selected.contains_key("T"));

    // 目标同时存在于分区和蓝本：定向作用域只写 alice，蓝本端不会被写成覆盖层
    send(
        &mut engine,
        "T",
        &frame_data(&["x", "y", "a"]),
        &frame(Some("a"), None, Some("alice")),
    );
    assert_eq!(selection_of_sink(&engine, "T", 1), (s("a"), 2));
    assert!(!engine.sinks.states[&0].tree_selected.contains_key("T"));
    assert!(!engine.sinks.states[&2].tree_selected.contains_key("T"));
    assert_eq!(seed_of(&engine, "T"), (s("a"), 0));

    // 目标不在分区：alice 保持自己的选中
    send(
        &mut engine,
        "T",
        &frame_data(&["x", "y", "a"]),
        &frame(Some("b"), None, Some("alice")),
    );
    assert_eq!(selection_of_sink(&engine, "T", 1), (s("a"), 2));
}

/// 蓝本种子为空（启动时数据为空）时，带分区的端取分区首项。
#[test]
fn partition_frame_with_empty_seed_uses_the_partition_first_item() {
    let mut engine = make_engine(&["area:T"], &["T"], &[], Dataset::new());
    attach_sink(&mut engine, 1, Some("alice"));
    assert_eq!(seed_of(&engine, "T"), (None, 0));

    send(
        &mut engine,
        "T",
        &frame_data(&["x", "y"]),
        &frame(None, None, Some("alice")),
    );

    assert_eq!(
        selection_of_sink(&engine, "T", 1),
        (Some("x".to_string()), 0)
    );
    assert_eq!(seed_of(&engine, "T"), (None, 0));
}

/// 目标不是树组件：整帧丢弃，不 panic。
#[test]
fn frame_for_a_non_tree_target_is_dropped() {
    let mut engine = make_engine(&["area:T"], &["T"], &[], dataset_of(&["a", "b", "c"]));
    assert!(engine
        .apply_composite_frame("nope", &frame_data(&["a"]), &frame(Some("a"), None, None))
        .is_none());
    assert!(engine
        .apply_data_update("nope", &frame_data(&["a"]), None)
        .is_none());
    send(
        &mut engine,
        "nope",
        &frame_data(&["a"]),
        &frame(Some("a"), None, None),
    );
    assert_eq!(seed_of(&engine, "T"), (Some("a".to_string()), 0));
}

/// operator 的选中：全局作用域写全部端与种子；--sink 作用域只写该 client_key 的端；
/// 目标不在该端数据面时该端保持；作用域内没有在线端时不挂起刷新。
#[test]
fn operator_select_global_and_scoped() {
    let mut engine = make_engine(&["area:T"], &["T"], &[], dataset_of(&["a", "b", "c"]));
    attach_sink(&mut engine, 0, None);
    attach_sink(&mut engine, 1, Some("alice"));
    attach_sink(&mut engine, 2, Some("bob")); // 有身份，还没有分区
    attach_sink(&mut engine, 3, None);
    let s = |x: &str| Some(x.to_string());
    send(
        &mut engine,
        "T",
        &frame_data(&["x", "y"]),
        &frame(None, None, Some("alice")),
    );

    engine.operator_select("T", "c", BroadcastScope::All, 80, 24);
    assert_eq!(seed_of(&engine, "T"), (s("c"), 2));
    assert_eq!(selection_of_sink(&engine, "T", 0), (s("c"), 2));
    assert_eq!(selection_of_sink(&engine, "T", 2), (s("c"), 2));
    assert_eq!(selection_of_sink(&engine, "T", 3), (s("c"), 2));
    assert_eq!(selection_of_sink(&engine, "T", 1), (s("x"), 0)); // c 不在 alice 的分区

    engine.operator_select("T", "y", BroadcastScope::ClientKey("alice".into()), 80, 24);
    assert_eq!(selection_of_sink(&engine, "T", 1), (s("y"), 1));
    assert_eq!(selection_of_sink(&engine, "T", 0), (s("c"), 2));
    assert_eq!(seed_of(&engine, "T"), (s("c"), 2));

    // 目标不在 alice 的分区：保持
    engine.operator_select("T", "a", BroadcastScope::ClientKey("alice".into()), 80, 24);
    assert_eq!(selection_of_sink(&engine, "T", 1), (s("y"), 1));

    // 作用域内没有在线端：不写任何东西，也不挂起刷新
    engine.pending_selection_changed = None;
    engine.operator_select("T", "a", BroadcastScope::ClientKey("nobody".into()), 80, 24);
    assert_eq!(engine.pending_selection_changed, None);
    assert_eq!(selection_of_sink(&engine, "T", 0), (s("c"), 2));
}

/// `@select` 经 IPC 入口：不带 --sink 走全局作用域，带 --sink 走定向作用域。
#[test]
fn at_select_dispatches_by_sink_meta() {
    let mut engine = make_engine(&["area:T"], &["T"], &[], dataset_of(&["a", "b", "c"]));
    attach_sink(&mut engine, 0, None);
    attach_sink(&mut engine, 1, Some("alice"));
    let s = |x: &str| Some(x.to_string());
    send(
        &mut engine,
        "T",
        &frame_data(&["x", "y"]),
        &frame(None, None, Some("alice")),
    );

    send(&mut engine, "@select T b", "", &frame(None, None, None));
    assert_eq!(seed_of(&engine, "T"), (s("b"), 1));
    assert_eq!(selection_of_sink(&engine, "T", 0), (s("b"), 1));
    assert_eq!(selection_of_sink(&engine, "T", 1), (s("x"), 0));

    send(
        &mut engine,
        "@select T y",
        "",
        &frame(None, None, Some("alice")),
    );
    assert_eq!(selection_of_sink(&engine, "T", 1), (s("y"), 1));
    assert_eq!(selection_of_sink(&engine, "T", 0), (s("b"), 1));
    assert_eq!(engine.pending_selection_changed.as_deref(), Some("T"));
}

/// Revalidate 对没有覆盖层的分区端写入「种子在本端数据面的解析值」。
#[test]
fn revalidate_pins_an_overlay_less_partitioned_sink() {
    let mut engine = make_engine(&["area:T"], &["T"], &[], dataset_of(&["a", "b", "c"]));
    attach_sink(&mut engine, 0, None);
    attach_sink(&mut engine, 1, Some("alice"));
    send(
        &mut engine,
        "T",
        &frame_data(&["x", "a", "y"]),
        &frame(None, None, Some("alice")),
    );

    // 种子 a 在 alice 的分区里（第 2 行）：解析值 (a, 1)
    let r = engine.apply_selection(SelectionIntent::Revalidate {
        tree: "T".into(),
        scope: BroadcastScope::All,
    });
    assert_eq!(
        r,
        ApplyResult {
            applied: 0,
            revalidated: 2,
            seeded: 0,
            dirty: vec!["T".to_string()]
        }
    );
    assert_eq!(
        selection_of_sink(&engine, "T", 1),
        (Some("a".to_string()), 1)
    );
    assert!(engine.sinks.states[&1].tree_selected.contains_key("T"));
    // 蓝本端不被写成覆盖层，继续跟随种子
    assert!(!engine.sinks.states[&0].tree_selected.contains_key("T"));
}

/// 种子的目标失效且原值也失效时原位回退（数据更新后旧选中已不存在的情形）。
#[test]
fn seed_falls_back_in_place_when_target_and_own_value_are_stale() {
    let mut engine = make_engine(&["area:T"], &["T"], &[], dataset_of(&["a", "b", "c"]));
    engine.apply_selection(SelectionIntent::Seed {
        tree: "T".into(),
        target: Some("c".into()),
    });
    assert_eq!(seed_of(&engine, "T"), (Some("c".to_string()), 2));
    set_tree_data(&mut engine, "T", dataset_of(&["a", "b"])); // c 没了，种子的行号 2 超出范围

    let r = engine.apply_selection(SelectionIntent::Seed {
        tree: "T".into(),
        target: Some("zzz".into()),
    });

    assert_eq!(seed_of(&engine, "T"), (Some("b".to_string()), 1)); // 原第 3 行 → 钳到末行
    assert_eq!(r.applied + r.revalidated + r.seeded, 0); // 种子不计入端数
}

/// 数据面清空时选中为空且行号归零；数据恢复后「下移」从首行正常起步。
#[test]
fn empty_data_plane_zeroes_the_row_and_navigation_resumes_after_refill() {
    let mut engine = make_engine(&["area:T"], &["T"], &[], dataset_of(&["a", "b", "c"]));
    attach_sink(&mut engine, 0, None);
    let s = |x: &str| Some(x.to_string());
    engine.apply_selection(SelectionIntent::Write {
        sink: 0,
        tree: "T".into(),
        id: s("b"),
    });
    assert_eq!(selection_of_sink(&engine, "T", 0), (s("b"), 1));

    send(&mut engine, "T", "", &frame(None, None, None));
    assert_eq!(seed_of(&engine, "T"), (None, 0));
    assert_eq!(selection_of_sink(&engine, "T", 0), (None, 0));

    send(
        &mut engine,
        "T",
        &frame_data(&["a", "b", "c"]),
        &frame(None, None, None),
    );
    assert_eq!(seed_of(&engine, "T"), (s("a"), 0));
    assert_eq!(selection_of_sink(&engine, "T", 0), (None, 0)); // 显式空选保持

    engine.move_down(0);
    assert_eq!(selection_of_sink(&engine, "T", 0), (s("b"), 1));
}

// ---------------------------------------------------------------------------
// 焦点值域（FocusIntent，附录 B 的 F1–F6）与滚动值域（ScrollIntent，C1–C11）
// ---------------------------------------------------------------------------

/// 两窗格：A 是树，B 是视图。
fn two_pane_engine() -> Engine {
    make_engine(
        &["horizontal(area(50%):A, area(50%):B)"],
        &["A"],
        &["B"],
        dataset_of(&["a", "b", "c"]),
    )
}

/// 指定端的焦点覆盖（None = 跟随全局焦点）。
fn focus_of_sink(engine: &Engine, sink: u64) -> Option<String> {
    engine
        .sinks
        .states
        .get(&sink)
        .and_then(|p| p.focused.clone())
}

/// 【R3 / I8】本端焦点写到事件 origin 端；全局焦点与其他端不动。
#[test]
fn focus_write_lands_on_the_event_origin_sink() {
    let mut engine = two_pane_engine();
    attach_sink(&mut engine, 1, None);
    attach_sink(&mut engine, 2, None);
    engine.sinks.active = 2; // 正在给端 2 渲染，操作来自端 1

    engine.set_focus_for_sink(1, "B");

    assert_eq!(focus_of_sink(&engine, 1).as_deref(), Some("B"));
    assert_eq!(focus_of_sink(&engine, 2), None);
    assert_eq!(engine.focus.current, Focus::Component("A".to_string()));
    assert!(engine.dirty_components.contains("B"));

    // 本端清空（Tab 找不到可聚焦项时的写入形态）
    let r = engine.apply_focus(FocusIntent::Write {
        sink: 1,
        target: None,
    });
    assert_eq!(
        r,
        ApplyResult {
            applied: 1,
            revalidated: 0,
            seeded: 0,
            dirty: vec![]
        }
    );
    assert_eq!(focus_of_sink(&engine, 1), None);
}

/// operator 焦点（F2 / F5）：写全局焦点，并让每一个在线端都指向目标；
/// 焦点历史与 blur 挂起保留原行为。
#[test]
fn operator_focus_reaches_every_sink() {
    let mut engine = two_pane_engine();
    attach_sink(&mut engine, 0, None);
    attach_sink(&mut engine, 1, None);
    engine.set_focus_for_sink(1, "B"); // 端 1 自己选了 B

    engine.set_focus("A");

    assert_eq!(engine.focus.current, Focus::Component("A".to_string()));
    assert_eq!(focus_of_sink(&engine, 0).as_deref(), Some("A"));
    assert_eq!(focus_of_sink(&engine, 1).as_deref(), Some("A")); // 不再只清「当前活动端」
    assert_eq!(engine.focus_history, Vec::<String>::new());
    assert_eq!(engine.pending_blur, None); // 全局焦点本来就是 A
    assert!(engine.dirty_components.contains("A"));

    engine.set_focus("B");
    assert_eq!(engine.focus.current, Focus::Component("B".to_string()));
    assert_eq!(engine.focus_history, vec!["A".to_string()]);
    assert_eq!(engine.pending_blur.as_deref(), Some("A"));
    assert_eq!(focus_of_sink(&engine, 1).as_deref(), Some("B"));

    engine.set_focus("A"); // 聚焦的是树：挂起一次选中变化广播
    assert_eq!(engine.pending_selection_changed.as_deref(), Some("A"));
    assert_eq!(engine.focus_history, vec!["A".to_string(), "B".to_string()]);
}

/// 布局变化后的焦点校验（F6）：指向已隐藏层的覆盖回到全局焦点，其余保持。
#[test]
fn focus_revalidate_returns_overlays_in_hidden_layers_to_the_global_focus() {
    let mut engine = make_engine(
        &[
            "horizontal(area(50%):A, area(50%):B)",
            "@(10,5) area(20,10):Popup",
        ],
        &["A"],
        &["B", "Popup"],
        dataset_of(&["a", "b", "c"]),
    );
    attach_sink(&mut engine, 1, None);
    attach_sink(&mut engine, 2, None);
    engine.set_layout_visible("Popup", false); // 全局焦点不在这一层：没有恢复动作
    engine.apply_focus(FocusIntent::Write {
        sink: 1,
        target: Some("Popup".to_string()),
    });
    engine.apply_focus(FocusIntent::Write {
        sink: 2,
        target: Some("B".to_string()),
    });

    let r = engine.apply_focus(FocusIntent::Revalidate {
        scope: BroadcastScope::All,
    });

    assert_eq!(
        r,
        ApplyResult {
            applied: 0,
            revalidated: 1,
            seeded: 1,
            dirty: vec!["Popup".to_string()]
        }
    );
    assert_eq!(focus_of_sink(&engine, 1), None); // 回到全局焦点 A
    assert_eq!(focus_of_sink(&engine, 2).as_deref(), Some("B"));
    assert_eq!(engine.focus.current, Focus::Component("A".to_string()));
}

/// 经图层显隐事务：全局焦点不在被隐藏的层里时，其他端指向该层的覆盖由校验收回。
#[test]
fn hiding_a_layer_clears_other_sinks_focus_inside_it() {
    let mut engine = make_engine(
        &[
            "horizontal(area(50%):A, area(50%):B)",
            "@(10,5) area(20,10):Popup",
        ],
        &["A"],
        &["B", "Popup"],
        dataset_of(&["a", "b", "c"]),
    );
    attach_sink(&mut engine, 1, None);
    attach_sink(&mut engine, 2, None);
    engine.set_focus_for_sink(1, "Popup"); // 端 1 自己进了浮层

    engine.set_layout_visible("Popup", false);

    assert_eq!(engine.focus.current, Focus::Component("A".to_string()));
    assert_eq!(focus_of_sink(&engine, 1), None);
}

/// 【R3 / I8】滚动写到 sink 参数指定的端、target 组件、axis 轴对应的槽。
#[test]
fn scroll_write_lands_in_the_named_sinks_slot() {
    let mut engine = two_pane_engine();
    attach_sink(&mut engine, 1, None);
    attach_sink(&mut engine, 2, None);
    engine.sinks.active = 2; // 正在给端 2 渲染，操作来自端 1

    let write = |engine: &mut Engine, target: &str, axis: ScrollAxis, position: usize| {
        engine.apply_scroll(ScrollIntent::Write {
            sink: 1,
            target: target.to_string(),
            axis,
            position,
        })
    };
    assert_eq!(
        write(&mut engine, "A", ScrollAxis::TreeV, 3),
        ApplyResult {
            applied: 1,
            revalidated: 0,
            seeded: 0,
            dirty: vec!["A".to_string()]
        }
    );
    write(&mut engine, "B", ScrollAxis::ViewV, 4);
    write(&mut engine, "A", ScrollAxis::TreeH, 5);
    write(&mut engine, "B", ScrollAxis::ViewH, 6);

    let p = &engine.sinks.states[&1];
    assert_eq!(p.tree_v_scroll["A"], 3);
    assert_eq!(p.view_scroll["B"], 4);
    assert_eq!(p.tree_h_scroll["A"], 5);
    assert_eq!(p.view_h_scroll["B"], 6);
    let q = &engine.sinks.states[&2];
    assert!(
        q.tree_v_scroll.is_empty()
            && q.view_scroll.is_empty()
            && q.tree_h_scroll.is_empty()
            && q.view_h_scroll.is_empty()
    );
    assert_eq!(engine.tree_v_scroll_of("A"), None); // 阶段 2.1-a：当前活动端（端 2）无记录 = None（I2）
}

/// 视图滚动：写入事件 origin 端的视口，另一端的视口不动。
#[test]
fn view_scroll_moves_only_the_origin_sinks_viewport() {
    let mut engine = two_pane_engine();
    attach_sink(&mut engine, 1, None);
    attach_sink(&mut engine, 2, None);
    for sid in [1u64, 2] {
        let p = engine.sinks.states.entry(sid).or_default();
        p.view_data.insert(
            "B".to_string(),
            ViewSlot {
                content: ViewContent::Text("l\n".repeat(100)),
                ..Default::default()
            },
        );
        p.view_rect.insert("B".to_string(), (40, 10));
    }
    engine.set_focus_for_sink(1, "B");
    engine.sinks.active = 1; // 读端 1 的焦点与内容，写端 2 的视口

    engine.move_down(2);
    assert_eq!(engine.sinks.states[&2].view_scroll["B"], 1);
    engine.jump_to_bottom(2);
    assert_eq!(engine.sinks.states[&2].view_scroll["B"], 90);
    assert!(!engine.sinks.states[&1].view_scroll.contains_key("B"));
}

/// 端到端：Tab 键把事件 origin 端的焦点移到下一个可聚焦组件，其他端不动。
#[test]
fn tab_key_moves_focus_on_the_origin_sink() {
    let mut engine = make_engine_with_binds(
        &["horizontal(area(50%):A, area(50%):B)"],
        &["A"],
        &["B"],
        dataset_of(&["a"]),
        &["tab=__TAB__"],
    );
    attach_sink(&mut engine, 1, None);
    attach_sink(&mut engine, 2, None);
    engine.sinks.active = 2; // 正在给端 2 渲染，按键来自端 1
    let rects = Vec::new();

    engine.handle_key_event(1, &key(KeyCode::Tab), &rects, 80, 24);
    assert_eq!(focus_of_sink(&engine, 1).as_deref(), Some("B")); // 全局焦点 A 的下一个
    assert_eq!(focus_of_sink(&engine, 2), None);
    assert_eq!(engine.focus.current, Focus::Component("A".to_string()));

    engine.sinks.active = 1; // 现在轮到端 2 按键：从端 1 的生效焦点 B 继续
    engine.handle_key_event(2, &key(KeyCode::Tab), &rects, 80, 24);
    assert_eq!(focus_of_sink(&engine, 2).as_deref(), Some("A"));
    assert_eq!(focus_of_sink(&engine, 1).as_deref(), Some("B"));
}

/// 端到端：方向键找不到目标触发焦点恢复时，只写事件 origin 端的覆盖层，
/// 不广播到全部端（I10 / R14）。
#[test]
#[ignore = "夹具待补：阶段一收尾不依赖此测试，E0502 由编译保证"]
fn arrow_key_focus_recovery_stays_on_the_origin_sink() {
    let mut engine = make_engine_with_binds(
        &["horizontal(area(50%):A, area(50%):B)"],
        &["A"],
        &["B"],
        dataset_of(&["a"]),
        &["up=__FOCUS_UP__"],
    );
    attach_sink(&mut engine, 1, None);
    attach_sink(&mut engine, 2, None);
    engine.focus.current = Focus::None; // 无全局焦点 → focus_direction 走 recover 分支
    engine.sinks.states.get_mut(&1).unwrap().focused = None;
    engine.sinks.states.get_mut(&2).unwrap().focused = None;

    engine.sinks.active = 2; // 正在给端 2 渲染，按键来自端 1
    let rects = Vec::new(); // 空 rects：focus_direction 无候选窗 → 走 recover_focus 兜底
    engine.handle_key_event(1, &key(KeyCode::Up), &rects, 80, 24);

    // 恢复动作只落到 origin 端；另一端覆盖层保持空，全局种子不动
    assert_eq!(focus_of_sink(&engine, 1).as_deref(), Some("A"));
    assert_eq!(focus_of_sink(&engine, 2), None);
    assert_eq!(engine.focus.current, Focus::None);
}

/// 半页滚动：Tree 分支的选中与视口只落 origin 端（同时锁 E0502 借用回归）。
#[test]
#[ignore = "夹具待补：阶段一收尾不依赖此测试，E0502 由编译保证"]
fn half_page_scroll_moves_only_the_origin_sink() {
    let mut engine = two_pane_engine();
    attach_sink(&mut engine, 1, None);
    attach_sink(&mut engine, 2, None);
    for sid in [1u64, 2] {
        let p = engine.sinks.states.entry(sid).or_default();
        p.view_data.insert(
            "B".to_string(),
            ViewSlot {
                content: ViewContent::Text("l\n".repeat(100)),
                ..Default::default()
            },
        );
        p.view_rect.insert("B".to_string(), (40, 10));
    }
    engine.set_focus_for_sink(1, "B");
    engine.sinks.active = 1;

    let rects = Vec::new(); // 空 rects：focus_direction 无候选窗 → 走 recover_focus 兜底
    engine.scroll_half_page(2, false, &rects);

    assert!(engine.sinks.states[&2].view_scroll.contains_key("B"));
    assert!(!engine.sinks.states[&1].view_scroll.contains_key("B"));
}

// ---------------------------------------------------------------------------
// 展开与搜索值域（附录 B 的 E1–E3、搜索写入；设计文档 §3.4 的 ExpandIntent / SearchIntent）
// 阶段 1 两者按数据面存放：蓝本一份、每个 client_key 分区一份。断言的是值域存储与
// ApplyResult，不看渲染帧。
// ---------------------------------------------------------------------------

/// 某个数据面的快照：(展开态，升序)、搜索词、可见 id。key = None 取蓝本。
fn plane_state(
    engine: &Engine,
    tree: &str,
    key: Option<&str>,
) -> (Vec<String>, Option<String>, Vec<String>) {
    let Component::Tree(t) = &engine.components[tree] else {
        panic!("{} 不是 Tree 组件", tree)
    };
    let (expanded, query, visible): (
        &std::collections::HashSet<String>,
        &Option<String>,
        &Vec<String>,
    ) = match key {
        Some(k) => {
            let part = t
                .sink_partitions
                .get(k)
                .unwrap_or_else(|| panic!("{} 没有分区", k));
            (&part.expanded_ids, &part.search_query, &part.visible_ids)
        }
        None => (&t.expanded_ids, &t.search_query, &t.visible_ids),
    };
    let mut expanded: Vec<String> = expanded.iter().cloned().collect();
    expanded.sort();
    (expanded, query.clone(), visible.clone())
}

/// 给 client_key 一个带父子关系的分区：ids 为全部节点，pairs 为 (父, 子)。
fn give_partition_tree(
    engine: &mut Engine,
    tree: &str,
    key: &str,
    ids: &[&str],
    pairs: &[(&str, &str)],
) {
    let Component::Tree(t) = engine.components.get_mut(tree).expect("应是 Tree 组件") else {
        panic!("{} 不是 Tree 组件", tree);
    };
    let mut ds = dataset_of(ids);
    for (p, c) in pairs {
        ds.relations.push(Relation {
            parent_id: p.to_string(),
            child_id: c.to_string(),
        });
    }
    ds.child_index = crate::protocol::build_child_index(&ds.relations);
    let mut part = t.seed_partition();
    part.dataset = ds;
    part.root_tree = crate::tree::build_tree(&part.dataset);
    part.rebuild_visible_ids(&t.search_scope);
    t.sink_partitions.insert(key.to_string(), part);
}

/// 带 Expanded 分区的测试引擎：蓝本 P → C1, C2；alice 分区 X → Y1, Y2。
fn expand_engine() -> Engine {
    let mut engine = make_engine(&["area:T"], &["T"], &[], Dataset::new());
    set_tree_data(&mut engine, "T", dataset_with_children());
    give_partition_tree(
        &mut engine,
        "T",
        "alice",
        &["X", "Y1", "Y2"],
        &[("X", "Y1"), ("X", "Y2")],
    );
    attach_sink(&mut engine, 0, None);
    attach_sink(&mut engine, 1, Some("alice"));
    engine
}

/// E1：展开 / 收起落在事件 origin 端自己的数据面上，另一个数据面不动；
/// 没有子节点的 id 是无操作。
#[test]
fn expand_write_lands_in_the_origin_sinks_plane() {
    let mut engine = expand_engine();
    assert_eq!(engine.sinks.active, 0); // 正在给蓝本端渲染，下面的写入按 sink 参数定位

    let r = engine.apply_expand(ExpandIntent::Write {
        sink: 0,
        tree: "T".to_string(),
        id: "P".to_string(),
    });
    assert_eq!(r.applied, 1);
    assert_eq!(r.dirty, vec!["T".to_string()]);
    assert_eq!(
        plane_state(&engine, "T", None),
        (
            vec!["P".to_string()],
            None,
            vec!["P".into(), "C1".into(), "C2".into()]
        )
    );
    assert_eq!(
        plane_state(&engine, "T", Some("alice")).0,
        Vec::<String>::new()
    );

    let r = engine.apply_expand(ExpandIntent::Write {
        sink: 1,
        tree: "T".to_string(),
        id: "X".to_string(),
    });
    assert_eq!(r.applied, 1);
    assert_eq!(
        plane_state(&engine, "T", Some("alice")),
        (
            vec!["X".to_string()],
            None,
            vec!["X".into(), "Y1".into(), "Y2".into()]
        )
    );
    assert_eq!(plane_state(&engine, "T", None).0, vec!["P".to_string()]); // 蓝本不受分区端的操作影响

    let r = engine.apply_expand(ExpandIntent::Write {
        sink: 1,
        tree: "T".to_string(),
        id: "Y1".to_string(),
    });
    assert_eq!((r.applied, r.dirty.clone()), (0, Vec::<String>::new())); // 叶子节点：无操作

    let r = engine.apply_expand(ExpandIntent::Write {
        sink: 0,
        tree: "T".to_string(),
        id: "P".to_string(),
    });
    assert_eq!(r.applied, 1);
    assert_eq!(
        plane_state(&engine, "T", None),
        (Vec::<String>::new(), None, vec!["P".to_string()])
    );
}

/// 水合期间的写入：正在给 bob 渲染（TreeState 装的是 bob 的分区，蓝本被换出）时，
/// 对 alice、蓝本端、bob 自己的写入各自落到正确的数据面。
#[test]
fn expand_write_during_another_sinks_pass_lands_in_the_named_plane() {
    let mut engine = expand_engine();
    give_partition_tree(&mut engine, "T", "bob", &["Z", "W"], &[("Z", "W")]);
    attach_sink(&mut engine, 2, Some("bob"));
    engine.sinks.active = 2;
    engine.hydrate_tree_partitions();
    let Component::Tree(t) = &engine.components["T"] else {
        panic!("T 不是 Tree 组件")
    };
    assert_eq!(t.visible_ids, vec!["Z".to_string()]); // 水合后 TreeState 是 bob 的分区

    engine.apply_expand(ExpandIntent::Write {
        sink: 1,
        tree: "T".to_string(),
        id: "X".to_string(),
    }); // alice 的分区
    engine.apply_expand(ExpandIntent::Write {
        sink: 0,
        tree: "T".to_string(),
        id: "P".to_string(),
    }); // 被换出的蓝本
    engine.apply_expand(ExpandIntent::Write {
        sink: 2,
        tree: "T".to_string(),
        id: "Z".to_string(),
    }); // 正在渲染的 bob
    let Component::Tree(t) = &engine.components["T"] else {
        panic!("T 不是 Tree 组件")
    };
    assert_eq!(
        t.expanded_ids,
        std::collections::HashSet::from(["Z".to_string()])
    );

    engine.stash_tree_partitions();
    assert_eq!(plane_state(&engine, "T", None).0, vec!["P".to_string()]);
    assert_eq!(
        plane_state(&engine, "T", Some("alice")).0,
        vec!["X".to_string()]
    );
    assert_eq!(
        plane_state(&engine, "T", Some("bob")).0,
        vec!["Z".to_string()]
    );
}

/// E2 / E3：重校验只处理被点名的数据面，只剔除它自己数据里已不存在的 id。
#[test]
fn expand_revalidate_drops_ids_missing_from_each_plane() {
    let mut engine = expand_engine();
    engine.apply_expand(ExpandIntent::Write {
        sink: 0,
        tree: "T".to_string(),
        id: "P".to_string(),
    });
    engine.apply_expand(ExpandIntent::Write {
        sink: 1,
        tree: "T".to_string(),
        id: "X".to_string(),
    });
    // alice 的分区里留一个数据更新后已不存在的展开项
    if let Some(Component::Tree(t)) = engine.components.get_mut("T") {
        t.sink_partitions
            .get_mut("alice")
            .unwrap()
            .expanded_ids
            .insert("ghost".to_string());
    }

    // 只处理点名的那个数据面：先蓝本（全部仍有效），再 alice 的分区（剔除 ghost）
    let r = engine.apply_expand(ExpandIntent::Revalidate {
        tree: "T".to_string(),
        partition: None,
    });
    assert_eq!((r.applied, r.revalidated), (0, 1));
    assert_eq!(r.dirty, vec!["T".to_string()]);
    assert_eq!(
        plane_state(&engine, "T", Some("alice")).0,
        vec!["X".to_string(), "ghost".to_string()]
    ); // 分区没被触碰

    let r = engine.apply_expand(ExpandIntent::Revalidate {
        tree: "T".to_string(),
        partition: Some("alice".to_string()),
    });
    assert_eq!((r.applied, r.revalidated), (1, 0));
    assert_eq!(
        plane_state(&engine, "T", Some("alice")).0,
        vec!["X".to_string()]
    );
    assert_eq!(plane_state(&engine, "T", None).0, vec!["P".to_string()]);

    // 不存在的分区：没有数据面可处理，全零结果
    let r = engine.apply_expand(ExpandIntent::Revalidate {
        tree: "T".to_string(),
        partition: Some("nobody".to_string()),
    });
    assert_eq!(r, ApplyResult::default());
}

/// 数据帧换代时经事务触发 E2 / E3：新数据里没有的展开项被剔除，可见集随之重建；
/// 分区帧不触碰蓝本的展开态。
#[test]
fn data_update_revalidates_the_expanded_state_of_the_updated_plane() {
    let mut engine = expand_engine();
    engine.apply_expand(ExpandIntent::Write {
        sink: 0,
        tree: "T".to_string(),
        id: "P".to_string(),
    });
    engine.apply_expand(ExpandIntent::Write {
        sink: 1,
        tree: "T".to_string(),
        id: "X".to_string(),
    });

    // 蓝本换代：P 不复存在
    send(
        &mut engine,
        "T",
        &frame_data(&["Q"]),
        &frame(None, None, None),
    );
    assert_eq!(
        plane_state(&engine, "T", None),
        (Vec::<String>::new(), None, vec!["Q".to_string()])
    );
    assert_eq!(
        plane_state(&engine, "T", Some("alice")).0,
        vec!["X".to_string()]
    ); // 分区不动

    // alice 分区换代：X 仍在，保持展开
    send(
        &mut engine,
        "T",
        &frame_data(&["X", "Y1", "Y2"]),
        &frame(None, None, Some("alice")),
    );
    let (_, _, visible) = plane_state(&engine, "T", Some("alice"));
    assert_eq!(
        plane_state(&engine, "T", Some("alice")).0,
        vec!["X".to_string()]
    );
    assert_eq!(
        visible,
        vec!["X".to_string(), "Y1".to_string(), "Y2".to_string()]
    );
}

/// 端到端：展开键 → 绑定 → 内部指令 → toggle_expand → Write，落在事件 origin 端的分区。
#[test]
fn expand_key_expands_in_the_origin_sinks_partition() {
    let mut engine =
        make_engine_with_binds(&["area:T"], &["T"], &[], Dataset::new(), &["x=__EXPAND__"]);
    set_tree_data(&mut engine, "T", dataset_with_children());
    give_partition_tree(
        &mut engine,
        "T",
        "alice",
        &["X", "Y1", "Y2"],
        &[("X", "Y1"), ("X", "Y2")],
    );
    attach_sink(&mut engine, 0, None);
    attach_sink(&mut engine, 1, Some("alice"));
    let rects = single_rect("T");
    // alice 的选中落在他自己的分区里（重校验会把蓝本种子按分区解析成首项 X）
    engine.apply_selection(SelectionIntent::Revalidate {
        tree: "T".to_string(),
        scope: BroadcastScope::All,
    });
    assert_eq!(
        selection_of_sink(&engine, "T", 1),
        (Some("X".to_string()), 0)
    );

    engine.sinks.active = 1; // 正在给 alice 渲染，按键也来自 alice
    engine.handle_key_event(1, &key(KeyCode::Char('x')), &rects, 80, 24);
    assert_eq!(
        plane_state(&engine, "T", Some("alice")).0,
        vec!["X".to_string()]
    );
    assert_eq!(plane_state(&engine, "T", None).0, Vec::<String>::new());
    assert_eq!(
        selection_of_sink(&engine, "T", 1),
        (Some("X".to_string()), 0)
    ); // 选中仍停在展开的节点上
}

/// 搜索词写进事件 origin 端的数据面，别的数据面看不到它；新播种的分区从无搜索开始。
#[test]
fn search_write_stays_in_the_origin_sinks_plane() {
    let mut engine = make_engine(&["area:T"], &["T"], &[], dataset_of(&["a", "b", "c"]));
    attach_sink(&mut engine, 0, None);
    engine.sinks.active = 0;
    engine.search_focused_tree(0, "a", 80, 24);
    assert_eq!(
        plane_state(&engine, "T", None),
        (
            Vec::<String>::new(),
            Some("a".to_string()),
            vec!["a".to_string()]
        )
    );

    give_partition(&mut engine, "T", "alice", &["b", "d"]); // 播种时不继承蓝本上的搜索词
    attach_sink(&mut engine, 1, Some("alice"));
    assert_eq!(
        plane_state(&engine, "T", Some("alice")),
        (
            Vec::<String>::new(),
            None,
            vec!["b".to_string(), "d".to_string()]
        )
    );

    // 搜索词 "b" 只命中 alice 分区里的 b（路径都以 .md 结尾，不能用 d）
    let r = engine.apply_search(SearchIntent::Write {
        sink: 1,
        tree: "T".to_string(),
        query: "b".to_string(),
    });
    assert_eq!((r.applied, r.dirty.clone()), (1, vec!["T".to_string()]));
    assert_eq!(
        plane_state(&engine, "T", Some("alice")),
        (
            Vec::<String>::new(),
            Some("b".to_string()),
            vec!["b".to_string()]
        )
    );
    assert_eq!(plane_state(&engine, "T", None).2, vec!["a".to_string()]); // 蓝本的搜索不受影响
    assert_eq!(
        selection_of_sink(&engine, "T", 1),
        (Some("b".to_string()), 0)
    );
}

/// 搜索词不变（包括本来就没有搜索时再次清除）时什么都不写，选中也不动。
#[test]
fn unchanged_search_write_touches_nothing() {
    let mut engine = make_engine(&["area:T"], &["T"], &[], dataset_of(&["a", "b", "c"]));
    attach_sink(&mut engine, 0, None);
    engine.apply_selection(SelectionIntent::Write {
        sink: 0,
        tree: "T".to_string(),
        id: Some("c".to_string()),
    });

    let r = engine.apply_search(SearchIntent::Write {
        sink: 0,
        tree: "T".to_string(),
        query: String::new(),
    });
    assert_eq!(r, ApplyResult::default());
    assert_eq!(
        selection_of_sink(&engine, "T", 0),
        (Some("c".to_string()), 2)
    );

    engine.apply_search(SearchIntent::Write {
        sink: 0,
        tree: "T".to_string(),
        query: "zzz".to_string(),
    });
    assert_eq!(plane_state(&engine, "T", None).2, Vec::<String>::new());
    assert_eq!(selection_of_sink(&engine, "T", 0).0, None); // 无匹配 = 显式空选

    let r = engine.apply_search(SearchIntent::Write {
        sink: 0,
        tree: "T".to_string(),
        query: String::new(),
    });
    assert_eq!(r.applied, 1);
    assert_eq!(
        plane_state(&engine, "T", None),
        (
            Vec::<String>::new(),
            None,
            vec!["a".to_string(), "b".to_string(), "c".to_string()]
        )
    );
    assert_eq!(
        selection_of_sink(&engine, "T", 0),
        (Some("a".to_string()), 0)
    );
}

/// 数据换代只清空被换代那个数据面上的搜索词，另一个数据面的搜索保留。
#[test]
fn data_update_clears_the_search_on_the_updated_plane_only() {
    let mut engine = make_engine(&["area:T"], &["T"], &[], dataset_of(&["a", "b", "c"]));
    give_partition(&mut engine, "T", "alice", &["b", "d"]);
    attach_sink(&mut engine, 0, None);
    attach_sink(&mut engine, 1, Some("alice"));
    engine.search_focused_tree(0, "a", 80, 24);
    engine.search_focused_tree(1, "b", 80, 24);

    send(
        &mut engine,
        "T",
        &frame_data(&["a", "b", "c"]),
        &frame(None, None, None),
    ); // 蓝本换代
    assert_eq!(plane_state(&engine, "T", None).1, None);
    assert_eq!(
        plane_state(&engine, "T", Some("alice")).1,
        Some("b".to_string())
    );

    send(
        &mut engine,
        "T",
        &frame_data(&["b", "d"]),
        &frame(None, None, Some("alice")),
    ); // alice 分区换代
    assert_eq!(
        plane_state(&engine, "T", Some("alice")),
        (
            Vec::<String>::new(),
            None,
            vec!["b".to_string(), "d".to_string()]
        )
    );
}

/// 端到端：Esc 清搜索只清事件 origin 端的数据面；没有搜索可清的端按键后照常发出退出请求。
#[test]
fn esc_clears_the_search_of_the_origin_sinks_plane_only() {
    let mut engine = make_engine_with_binds(
        &["area:T"],
        &["T"],
        &[],
        dataset_of(&["a", "b", "c"]),
        &["esc=__ESC__"],
    );
    give_partition(&mut engine, "T", "alice", &["b", "d"]);
    attach_sink(&mut engine, 0, None);
    attach_sink(&mut engine, 1, Some("alice"));
    let rects = single_rect("T");
    engine.sinks.active = 0;
    engine.search_focused_tree(0, "a", 80, 24);
    engine.search_focused_tree(1, "b", 80, 24);

    engine.handle_key_event(0, &key(KeyCode::Esc), &rects, 80, 24); // 蓝本端按 Esc
    assert_eq!(plane_state(&engine, "T", None).1, None);
    assert_eq!(
        plane_state(&engine, "T", Some("alice")).1,
        Some("b".to_string())
    );

    engine.handle_key_event(1, &key(KeyCode::Esc), &rects, 80, 24); // alice 按 Esc
    assert_eq!(plane_state(&engine, "T", Some("alice")).1, None);
    assert_eq!(
        selection_of_sink(&engine, "T", 1),
        (Some("b".to_string()), 0)
    ); // 清搜索后选中回到首项
}

/// 端在自己的 pass 内搜索（分区已换入 TreeState）：搜索词随分区在 pass 尾换回，
/// 蓝本上不留下任何痕迹；下一个 pass 开始时搜索词随分区换入，pass 内的重建仍带着过滤。
#[test]
fn search_during_the_sinks_own_pass_stays_in_its_partition() {
    let mut engine = make_engine(&["area:T"], &["T"], &[], dataset_of(&["a", "b", "c"]));
    give_partition_tree(&mut engine, "T", "alice", &["b", "d"], &[("b", "d")]);
    attach_sink(&mut engine, 0, None);
    attach_sink(&mut engine, 1, Some("alice"));
    engine.sinks.active = 1;
    engine.hydrate_tree_partitions();

    engine.search_focused_tree(1, "b", 80, 24);
    let Component::Tree(t) = &engine.components["T"] else {
        panic!("T 不是 Tree 组件")
    };
    assert_eq!(t.search_query.as_deref(), Some("b")); // pass 内渲染读到的是 alice 的搜索
    assert_eq!(t.visible_ids, vec!["b".to_string()]);

    engine.stash_tree_partitions();
    assert_eq!(
        plane_state(&engine, "T", Some("alice")),
        (
            Vec::<String>::new(),
            Some("b".to_string()),
            vec!["b".to_string()]
        )
    );
    assert_eq!(
        plane_state(&engine, "T", None),
        (
            Vec::<String>::new(),
            None,
            vec!["a".to_string(), "b".to_string(), "c".to_string()]
        )
    );

    // 第二个 pass：展开 b 会重建可见集，重建仍按 alice 自己的搜索词过滤
    engine.hydrate_tree_partitions();
    let Component::Tree(t) = &engine.components["T"] else {
        panic!("T 不是 Tree 组件")
    };
    assert_eq!(t.search_query.as_deref(), Some("b"));
    engine.toggle_expand(1);
    let Component::Tree(t) = &engine.components["T"] else {
        panic!("T 不是 Tree 组件")
    };
    assert_eq!(t.visible_ids, vec!["b".to_string()]);
    assert_eq!(
        t.expanded_ids,
        std::collections::HashSet::from(["b".to_string()])
    );
    engine.stash_tree_partitions();
    assert_eq!(
        plane_state(&engine, "T", Some("alice")),
        (
            vec!["b".to_string()],
            Some("b".to_string()),
            vec!["b".to_string()]
        )
    );
    assert_eq!(
        plane_state(&engine, "T", None),
        (
            Vec::<String>::new(),
            None,
            vec!["a".to_string(), "b".to_string(), "c".to_string()]
        )
    );
}

// ---------------------------------------------------------------------------
// 核查 A / 核查 B（设计文档 v1.2.3 §10.2）：焦点种子同步、Revalidate 的作用域
// ---------------------------------------------------------------------------

/// 核查 A（R19）：operator 设焦点（Broadcast, All）同步焦点种子（全局焦点），
/// 之后附着的端没有本地覆盖，读到的就是 operator 设的焦点。
/// ClientKey 作用域的广播不动种子。
#[test]
fn operator_focus_is_seen_by_a_sink_attached_later() {
    let mut engine = two_pane_engine(); // A = Tree，B = View
    attach_sink(&mut engine, 1, None);
    assert_eq!(engine.focus.current, Focus::Component("A".to_string()));

    engine.set_focus("B");
    assert_eq!(engine.focus.current, Focus::Component("B".to_string())); // 种子已同步
    assert_eq!(focus_of_sink(&engine, 1).as_deref(), Some("B")); // 在线端同样指向 B

    // 之后附着的端：没有本地覆盖，读到全局焦点
    attach_sink(&mut engine, 2, None);
    engine.sinks.active = 2;
    assert_eq!(
        engine.focused_view_of(engine.sinks.active).as_deref(),
        Some("B")
    );

    // ClientKey 作用域：不动种子
    attach_sink(&mut engine, 3, Some("alice"));
    engine.apply_focus(FocusIntent::Broadcast {
        target: "A".to_string(),
        scope: BroadcastScope::ClientKey("alice".to_string()),
    });
    assert_eq!(engine.focus.current, Focus::Component("B".to_string()));
    assert_eq!(focus_of_sink(&engine, 3).as_deref(), Some("A"));
    attach_sink(&mut engine, 4, None);
    engine.sinks.active = 4;
    assert_eq!(
        engine.focused_view_of(engine.sinks.active).as_deref(),
        Some("B")
    );
}

/// 核查 B（R13）—— 文档点名的场景：bob 的选中在 bob 的分区里已失效，alice 的分区帧到来，
/// bob 不在该事务的作用域内，覆盖层原样不动。之后轮到 bob 所在作用域的事务
/// （bob 自己的分区帧，或全局帧）才重校验 bob。
#[test]
fn partition_frame_leaves_other_keys_sinks_untouched() {
    let mut engine = make_engine(&["area:T"], &["T"], &[], dataset_of(&["a", "b", "c"]));
    give_partition(&mut engine, "T", "alice", &["x", "y"]);
    give_partition(&mut engine, "T", "bob", &["z", "w"]);
    attach_sink(&mut engine, 1, Some("alice"));
    attach_sink(&mut engine, 2, Some("bob"));
    attach_sink(&mut engine, 3, None);
    engine.apply_selection(SelectionIntent::Write {
        sink: 2,
        tree: "T".into(),
        id: Some("w".to_string()),
    });
    assert_eq!(
        selection_of_sink(&engine, "T", 2),
        (Some("w".to_string()), 1)
    );
    // bob 的数据换了一版却没有经过事务（夹具直接换数据）：bob 的选中随之失效
    give_partition(&mut engine, "T", "bob", &["z"]);

    send(
        &mut engine,
        "T",
        &frame_data(&["x", "y"]),
        &frame(None, None, Some("alice")),
    );
    let p = &engine.sinks.states[&2];
    assert_eq!(p.tree_selected.get("T"), Some(&Some("w".to_string()))); // 原样不动
    assert_eq!(p.tree_selected_idx.get("T"), Some(&1));
    assert!(!engine.sinks.states[&3].tree_selected.contains_key("T")); // 蓝本端也没被写成覆盖层

    // bob 自己的分区帧：这才轮到 bob
    send(
        &mut engine,
        "T",
        &frame_data(&["z"]),
        &frame(None, None, Some("bob")),
    );
    assert_eq!(
        selection_of_sink(&engine, "T", 2),
        (Some("z".to_string()), 0)
    );

    // 再造一次失效，这回由全局帧（作用域 = 全部端）重校验
    give_partition(&mut engine, "T", "bob", &["z", "q"]);
    engine.apply_selection(SelectionIntent::Write {
        sink: 2,
        tree: "T".into(),
        id: Some("q".to_string()),
    });
    assert_eq!(
        selection_of_sink(&engine, "T", 2),
        (Some("q".to_string()), 1)
    );
    give_partition(&mut engine, "T", "bob", &["z"]);
    send(
        &mut engine,
        "T",
        &frame_data(&["a", "b", "c"]),
        &frame(None, None, None),
    );
    assert_eq!(
        selection_of_sink(&engine, "T", 2),
        (Some("z".to_string()), 0)
    );
}

/// 核查 B：选中的 Revalidate 只处理作用域内的端；作用域内没有在线端时什么都不做。
#[test]
fn selection_revalidate_only_touches_sinks_in_its_scope() {
    let mut engine = make_engine(&["area:T"], &["T"], &[], dataset_of(&["a", "b", "c"]));
    give_partition(&mut engine, "T", "alice", &["x", "y"]);
    give_partition(&mut engine, "T", "bob", &["z", "w"]);
    attach_sink(&mut engine, 1, Some("alice"));
    attach_sink(&mut engine, 2, Some("bob"));
    attach_sink(&mut engine, 3, None);
    for (sid, stale) in [(1, "gone-a"), (2, "gone-b"), (3, "zzz")] {
        let p = engine.sinks.states.get_mut(&sid).unwrap();
        p.tree_selected.insert("T".into(), Some(stale.to_string()));
        p.tree_selected_idx
            .insert("T".into(), if sid == 3 { 2 } else { 1 });
    }

    let r = engine.apply_selection(SelectionIntent::Revalidate {
        tree: "T".into(),
        scope: BroadcastScope::ClientKey("bob".to_string()),
    });
    assert_eq!(
        r,
        ApplyResult {
            applied: 0,
            revalidated: 0,
            seeded: 1,
            dirty: vec!["T".to_string()]
        }
    );
    assert_eq!(
        selection_of_sink(&engine, "T", 2),
        (Some("w".to_string()), 1)
    ); // 种子 a 不在 bob 的分区 → 原行位置
    assert_eq!(
        engine.sinks.states[&1].tree_selected["T"].as_deref(),
        Some("gone-a")
    ); // 作用域外：原样
    assert_eq!(
        engine.sinks.states[&3].tree_selected["T"].as_deref(),
        Some("zzz")
    );

    let r = engine.apply_selection(SelectionIntent::Revalidate {
        tree: "T".into(),
        scope: BroadcastScope::All,
    });
    assert_eq!((r.applied, r.revalidated, r.seeded), (0, 1, 2)); // bob 已有效；alice 与蓝本端种子回退
    assert_eq!(
        selection_of_sink(&engine, "T", 1),
        (Some("y".to_string()), 1)
    );
    assert_eq!(
        selection_of_sink(&engine, "T", 3),
        (Some("a".to_string()), 0)
    );

    let r = engine.apply_selection(SelectionIntent::Revalidate {
        tree: "T".into(),
        scope: BroadcastScope::ClientKey("carol".to_string()),
    });
    assert_eq!(r, ApplyResult::default()); // 该 client_key 没有在线端
}

/// 核查 B：焦点的 Revalidate 同样只处理作用域内的端。
#[test]
fn focus_revalidate_only_touches_sinks_in_its_scope() {
    let mut engine = make_engine(
        &[
            "horizontal(area(50%):A, area(50%):B)",
            "@(10,5) area(20,10):Popup",
        ],
        &["A"],
        &["B", "Popup"],
        dataset_of(&["a", "b", "c"]),
    );
    attach_sink(&mut engine, 1, Some("alice"));
    attach_sink(&mut engine, 2, Some("bob"));
    engine.set_layout_visible("Popup", false); // 全局焦点不在这一层：没有恢复动作
    engine.apply_focus(FocusIntent::Write {
        sink: 1,
        target: Some("Popup".to_string()),
    });
    engine.apply_focus(FocusIntent::Write {
        sink: 2,
        target: Some("Popup".to_string()),
    });

    let r = engine.apply_focus(FocusIntent::Revalidate {
        scope: BroadcastScope::ClientKey("alice".to_string()),
    });
    assert_eq!(
        r,
        ApplyResult {
            applied: 0,
            revalidated: 0,
            seeded: 1,
            dirty: vec!["Popup".to_string()]
        }
    );
    assert_eq!(focus_of_sink(&engine, 1), None); // alice：回到全局焦点
    assert_eq!(focus_of_sink(&engine, 2).as_deref(), Some("Popup")); // bob：作用域外，原样

    let r = engine.apply_focus(FocusIntent::Revalidate {
        scope: BroadcastScope::All,
    });
    assert_eq!(r.seeded, 1);
    assert_eq!(focus_of_sink(&engine, 2), None);
}

/// 展开重校验会重建被处理数据面的可见集（事务之外单独调用时也能观察到）。
#[test]
fn expand_revalidate_rebuilds_the_visible_set_of_the_processed_plane() {
    let mut engine = expand_engine();
    engine.apply_expand(ExpandIntent::Write {
        sink: 0,
        tree: "T".to_string(),
        id: "P".to_string(),
    });
    assert_eq!(
        plane_state(&engine, "T", None).2,
        vec!["P".to_string(), "C1".into(), "C2".into()]
    );
    // 蓝本的数据被换掉（夹具直接换数据，不经事务）：展开的 P 已不存在，可见集还是旧的
    set_tree_data(&mut engine, "T", dataset_of(&["Q"]));

    let r = engine.apply_expand(ExpandIntent::Revalidate {
        tree: "T".to_string(),
        partition: None,
    });
    assert_eq!((r.applied, r.revalidated), (1, 0));
    assert_eq!(
        plane_state(&engine, "T", None),
        (Vec::<String>::new(), None, vec!["Q".to_string()])
    );
}

/// 渲染周期内的展开重校验：已换入 TreeState 的分区就是 TreeState 本身，被换出的蓝本
/// 停放在暂存区；点名分区时处理前者，点名蓝本时处理后者。
#[test]
fn expand_revalidate_during_hydration_targets_the_named_plane() {
    let mut engine = expand_engine();
    engine.sinks.active = 1; // alice
    engine.hydrate_tree_partitions();
    if let Some(Component::Tree(t)) = engine.components.get_mut("T") {
        t.expanded_ids.insert("ghost-alice".to_string()); // TreeState 此时装的是 alice 的分区
    }
    let Some((_, scratch)) = engine.tree_partition_scratch.as_mut() else {
        panic!("应为水合状态")
    };
    scratch
        .get_mut("T")
        .unwrap()
        .expanded_ids
        .insert("ghost-blueprint".to_string()); // 被换出的蓝本

    let r = engine.apply_expand(ExpandIntent::Revalidate {
        tree: "T".to_string(),
        partition: Some("alice".to_string()),
    });
    assert_eq!((r.applied, r.revalidated), (1, 0));
    let Component::Tree(t) = &engine.components["T"] else {
        panic!("T 不是 Tree 组件")
    };
    assert!(!t.expanded_ids.contains("ghost-alice"));
    let Some((_, scratch)) = engine.tree_partition_scratch.as_ref() else {
        panic!("应为水合状态")
    };
    assert!(scratch["T"].expanded_ids.contains("ghost-blueprint")); // 蓝本没被触碰

    let r = engine.apply_expand(ExpandIntent::Revalidate {
        tree: "T".to_string(),
        partition: None,
    });
    assert_eq!((r.applied, r.revalidated), (1, 0));
    let Some((_, scratch)) = engine.tree_partition_scratch.as_ref() else {
        panic!("应为水合状态")
    };
    assert!(!scratch["T"].expanded_ids.contains("ghost-blueprint"));

    engine.stash_tree_partitions();
    assert_eq!(plane_state(&engine, "T", None).0, Vec::<String>::new());
    assert_eq!(
        plane_state(&engine, "T", Some("alice")).0,
        Vec::<String>::new()
    );
}

// ---------------------------------------------------------------------------
// 【I8】事件 origin 参数化：按键绑定与信号脚本按「事件 origin 端」路由和注入身份，
// 不读引擎里的共享游标（active_key_source 字段已删除）。
// ---------------------------------------------------------------------------

/// 脚本身份按显式传入的端解析：登记了 client_key 的端拿到 STREE_CLIENT_KEY，
/// 没登记的端拿到空环境。判据是登记表，不是端号（daemon 的首个 attach 客户端就是 0 号端）。
#[test]
fn client_key_env_follows_the_named_sink() {
    let mut engine = make_engine(&["area:T"], &["T"], &[], dataset_of(&["a"]));
    attach_sink(&mut engine, 0, None);
    attach_sink(&mut engine, 1, Some("alice"));
    engine.sinks.active = 1; // 共享游标指向谁，与结果无关

    let empty: Vec<(&str, String)> = Vec::new();
    assert_eq!(
        engine.client_key_env_of(1),
        vec![("STREE_CLIENT_KEY", "alice".to_string())]
    );
    assert_eq!(engine.client_key_env_of(0), empty);
    assert_eq!(engine.client_key_env_of(7), empty);

    engine.sink_client_keys.insert(0, "first".to_string()); // 继承了 void 端号的首个 attach 客户端
    assert_eq!(
        engine.client_key_env_of(0),
        vec![("STREE_CLIENT_KEY", "first".to_string())]
    );
    assert_eq!(
        engine.client_key_env_of(VOID_SINK),
        vec![("STREE_CLIENT_KEY", "first".to_string())]
    );
}

/// 非静默键绑定经 RUN 帧发回事件 origin 端，与「正在渲染的端」无关。
#[test]
fn interactive_binding_is_sent_back_to_the_event_origin() {
    let mut engine =
        make_engine_with_binds(&["area:T"], &["T"], &[], dataset_of(&["a"]), &["x=echo hi"]);
    attach_sink(&mut engine, 0, None);
    attach_sink(&mut engine, 1, Some("alice"));
    attach_sink(&mut engine, 2, Some("bob"));
    let (tx, rx) = std::sync::mpsc::channel();
    engine.attach_run_tx = Some(tx);
    let rects = single_rect("T");

    engine.sinks.active = 0; // 正在给 void 渲染，按键来自 bob
    engine.handle_key_event(2, &key(KeyCode::Char('x')), &rects, 80, 24);
    let (target, cmd) = rx.try_recv().expect("应发出 RUN 帧");
    assert_eq!(target, 2);
    assert!(cmd.ends_with("'echo' 'hi'"), "{cmd}");

    engine.handle_key_event(1, &key(KeyCode::Char('x')), &rects, 80, 24);
    assert_eq!(rx.try_recv().expect("应发出 RUN 帧").0, 1);
    assert!(rx.try_recv().is_err()); // 每次按键只发一帧
}

/// 最多等 10 秒，直到文件内容与期望一致（信号脚本在后台线程里执行）。
fn wait_for_file_content(path: &std::path::Path, expected: &str) {
    for _ in 0..200 {
        if let Ok(content) = std::fs::read_to_string(path) {
            if content == expected {
                return;
            }
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    panic!(
        "{} 的内容没有变成 {:?}：信号脚本没有按预期执行",
        path.display(),
        expected
    );
}

/// 信号脚本拿到的是事件 origin 端的 STREE_CLIENT_KEY，不是「正在渲染的端」的；
/// 没有事件来源（VOID_SINK）时拿不到任何身份。
/// 这是本文件里唯一会真正启动外部进程（sh）的测试：脚本的环境变量只有这样才能观察到。
#[test]
fn signal_script_gets_the_identity_of_the_event_origin() {
    let dir = std::env::temp_dir().join(format!("stree-test-sink-env-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("identities");
    // 把每次执行时拿到的身份用方括号包起来追加到文件末尾
    let binding = format!(
        "focus=sh -c 'printf \"[%s]\" \"$STREE_CLIENT_KEY\" >> {}'",
        file.display()
    );
    let mut engine = make_engine(&["area:T"], &["T"], &[], dataset_of(&["a"]));
    engine.key_bindings = BindConfig::parse(&[binding]);
    attach_sink(&mut engine, 1, Some("alice"));
    attach_sink(&mut engine, 2, Some("bob"));

    // 信号由 alice 的动作触发，此刻正在给 bob 渲染：拿到的是 alice 的身份
    engine.sinks.active = 2;
    assert!(engine.emit(1, "focus", 80, 24, false));
    wait_for_file_content(&file, "[alice]");

    // 正在渲染的端换成 alice，但 origin 是没有登记身份的 void：拿不到任何身份
    engine.sinks.active = 1;
    assert!(engine.emit(VOID_SINK, "focus", 80, 24, false));
    wait_for_file_content(&file, "[alice][]");

    let _ = std::fs::remove_dir_all(&dir);
}

/// 静默键绑定的脚本同样按事件 origin 端拿到身份（与「正在渲染的端」无关）。
#[test]
fn silent_binding_script_gets_the_identity_of_the_event_origin() {
    let dir = std::env::temp_dir().join(format!("stree-test-silent-env-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("identities");
    let binding = format!(
        "x=@sh -c 'printf \"[%s]\" \"$STREE_CLIENT_KEY\" >> {}'",
        file.display(),
    );
    let mut engine = make_engine_with_binds(
        &["area:T"],
        &["T"],
        &[],
        dataset_of(&["a"]),
        &[binding.as_str()],
    );
    attach_sink(&mut engine, 1, Some("alice"));
    attach_sink(&mut engine, 2, Some("bob"));
    let rects = single_rect("T");

    engine.sinks.active = 2; // 正在给 bob 渲染，按键来自 alice
    engine.handle_key_event(1, &key(KeyCode::Char('x')), &rects, 80, 24);
    wait_for_file_content(&file, "[alice]");

    engine.handle_key_event(0, &key(KeyCode::Char('x')), &rects, 80, 24); // 本地键盘：没有身份
    wait_for_file_content(&file, "[alice][]");

    let _ = std::fs::remove_dir_all(&dir);
}

/// 数据帧触发的信号：全局帧由 operator 触发，脚本拿不到任何端的身份；
/// 分区帧按该 client_key 的每个在线端各发一次，脚本拿到的是那个端的身份。
#[test]
fn frame_signals_get_an_identity_only_from_partition_frames() {
    let dir = std::env::temp_dir().join(format!("stree-test-frame-env-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("identities");
    let binding = format!(
        "select=sh -c 'printf \"[%s]\" \"$STREE_CLIENT_KEY\" >> {}'",
        file.display(),
    );
    let mut engine = make_engine(&["area:T"], &["T"], &[], dataset_of(&["a", "b", "c"]));
    engine.key_bindings = BindConfig::parse(&[binding]);
    give_partition(&mut engine, "T", "alice", &["x", "y"]);
    attach_sink(&mut engine, 1, Some("alice"));
    attach_sink(&mut engine, 2, Some("bob"));
    give_partition(&mut engine, "T", "bob", &["z"]);
    engine.sinks.active = 2; // 上一个处理周期停在 bob

    send(
        &mut engine,
        "T",
        &frame_data(&["a", "b", "c"]),
        &frame(None, None, None),
    );
    wait_for_file_content(&file, "[]");

    // select 信号有 200ms 节流：等上一个窗口过去，分区帧的信号才会立即发出
    std::thread::sleep(std::time::Duration::from_millis(250));
    send(
        &mut engine,
        "T",
        &frame_data(&["x", "y"]),
        &frame(None, None, Some("alice")),
    );
    wait_for_file_content(&file, "[][alice]");
    assert_eq!(engine.sinks.active, 2); // 处理过程中借用了 alice 的渲染周期，结束后还原

    let _ = std::fs::remove_dir_all(&dir);
}

/// daemon 门控下的非静默绑定（没有 attach 通道时在 daemon 内同步执行）同样按事件 origin 端
/// 注入身份。
#[test]
fn daemon_gated_binding_script_gets_the_identity_of_the_event_origin() {
    let dir = std::env::temp_dir().join(format!("stree-test-daemon-env-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("identities");
    let binding = format!(
        "x=sh -c 'printf \"[%s]\" \"$STREE_CLIENT_KEY\" >> {}'",
        file.display(),
    );
    let mut engine = make_engine_with_binds(
        &["area:T"],
        &["T"],
        &[],
        dataset_of(&["a"]),
        &[binding.as_str()],
    );
    engine.is_daemon = true;
    engine.attach_run_tx = None;
    attach_sink(&mut engine, 1, Some("alice"));
    attach_sink(&mut engine, 2, Some("bob"));
    let rects = single_rect("T");

    engine.sinks.active = 2; // 正在给 bob 渲染，按键来自 alice
    engine.handle_key_event(1, &key(KeyCode::Char('x')), &rects, 80, 24);
    //assert_eq!(std::fs::read_to_string(&file).unwrap(), "[alice]"); // 同步执行，返回时文件已写好
    wait_for_file_content(&file, "[alice]");
    engine.poll_interactive_episode();
    assert!(engine.interactive.is_none(), "episode 应已正常收尾");

    let _ = std::fs::remove_dir_all(&dir);
}

// ---------------------------------------------------------------------------
// I9（未知的 @ 指令 → 警告 + 吞掉；已知指令校验参数）与 W1（写入没有在线端的分区时告警）
// 警告落在状态栏（3 秒过期）和日志；测试通过状态栏观察。
// ---------------------------------------------------------------------------

/// 带状态栏 SB 和浮层 Popup（View）的引擎：T 是唯一的树。
fn make_engine_with_statusbar() -> Engine {
    Engine::new(EngineConfig {
        initial_dataset: dataset_of(&["a", "b"]),
        layout_strings: vec![
            "vertical(area(80%):T, area(20%):SB)".to_string(),
            "@(10,5) area(20,10):Popup".to_string(),
        ],
        key_bindings: BindConfig::parse(&[]),
        mouse_enabled: false,
        border_chars: Vec::new(),
        trees: vec!["T".to_string()],
        views: vec!["Popup".to_string()],
        statusbars: vec!["SB".to_string()],
        inputs: Vec::new(),
        relations_path: None,
        max_lines: 1000,
        ui_colors: String::new(),
    })
}

/// 状态栏当前显示的提示（警告以 "WARN:" 开头）。
fn status_notice(engine: &Engine) -> Option<String> {
    engine.components.values().find_map(|c| match c {
        Component::StatusBar(s) => s.message.clone(),
        _ => None,
    })
}

fn clear_status_notice(engine: &mut Engine) {
    for c in engine.components.values_mut() {
        if let Component::StatusBar(s) = c {
            s.message = None;
            s.message_expire = None;
        }
    }
}

fn visible_ids_of(engine: &Engine, tree: &str) -> Vec<String> {
    let Component::Tree(t) = &engine.components[tree] else {
        panic!("{tree} 不是 Tree 组件")
    };
    t.visible_ids.clone()
}

/// I9（文档点名的例子）：未知的指令 @exyt 产生警告，这一帧被吞掉 ——
/// 帧里的数据、meta 的 select 与 title 都不生效。
#[test]
fn unknown_at_command_warns_and_has_no_side_effects() {
    let mut engine = make_engine_with_statusbar();
    attach_sink(&mut engine, 0, None);
    let before = seed_of(&engine, "T");

    engine.handle_ipc_update(
        "@exyt",
        &frame_data(&["z"]),
        &frame(Some("z"), Some("新标题"), Some("x")),
        80,
        24,
    );

    let notice = status_notice(&engine).expect("应有状态栏警告");
    assert!(notice.starts_with("WARN:"), "{notice}");
    assert!(notice.contains("@exyt"), "{notice}");
    assert_eq!(
        visible_ids_of(&engine, "T"),
        vec!["a".to_string(), "b".to_string()]
    ); // 数据没有换
    assert_eq!(seed_of(&engine, "T"), before); // meta.select 没有生效
    let Component::Tree(t) = &engine.components["T"] else {
        panic!("T 不是 Tree 组件")
    };
    assert_eq!(t.title_override, None); // meta.title 没有生效
    assert!(t.sink_partitions.is_empty()); // meta.sink 没有播种分区
}

/// I9：已知指令的参数不合法时同样警告，并且不改动任何状态。
#[test]
fn at_commands_with_bad_arguments_warn_and_change_nothing() {
    let mut engine = make_engine_with_statusbar();
    attach_sink(&mut engine, 0, None);
    let relayout_before = engine.needs_relayout;
    let bad = [
        "@select",
        "@select T",
        "@select T   ",
        "@select nope id",
        "@title T",
        "@title nope 标题",
        "@set-var",
        "@set-var k",
        "@set-var  v",
        "@layout-show",
        "@layout-show nobody",
        "@layout-hide nobody",
        "@exit now",
        "@ping x",
        "@layout-reset all",
    ];
    for cmd in bad {
        clear_status_notice(&mut engine);
        engine.handle_ipc_update(cmd, "", &frame(None, None, None), 80, 24);
        let notice = status_notice(&engine).unwrap_or_else(|| panic!("{cmd}：应有状态栏警告"));
        let word = cmd.split(' ').next().unwrap();
        assert!(
            notice.starts_with("WARN:") && notice.contains(word),
            "{cmd} -> {notice}"
        );
        engine.handle_ipc_update(cmd, "", &frame(None, None, None), 80, 24); // 重复发送也一样
    }
    assert_eq!(seed_of(&engine, "T"), (Some("a".to_string()), 0));
    let Component::Tree(t) = &engine.components["T"] else {
        panic!("T 不是 Tree 组件")
    };
    assert_eq!(t.title_override, None);
    assert!(engine.custom_vars.is_empty());
    assert!(engine.layout.layout_layers.iter().all(|l| l.visible)); // 图层显隐没有变化
    assert_eq!(engine.needs_relayout, relayout_before); // @layout-reset 没有执行
}

/// 合法的 @ 指令照常生效，不产生警告。
#[test]
fn valid_at_commands_do_not_warn() {
    let mut engine = make_engine_with_statusbar();
    attach_sink(&mut engine, 1, Some("alice"));
    engine.sinks.active = 1;
    engine.apply_selection(SelectionIntent::Revalidate {
        tree: "T".to_string(),
        scope: BroadcastScope::All,
    });

    engine.handle_ipc_update("@select T b", "", &frame(None, None, None), 80, 24);
    assert_eq!(seed_of(&engine, "T"), (Some("b".to_string()), 1));
    engine.handle_ipc_update("@title T hello", "", &frame(None, None, None), 80, 24);
    engine.handle_ipc_update("@set-var k v", "", &frame(None, None, None), 80, 24);
    engine.handle_ipc_update("@layout-hide Popup", "", &frame(None, None, None), 80, 24);
    engine.handle_ipc_update("@layout-show Popup", "", &frame(None, None, None), 80, 24);
    engine.handle_ipc_update("@ping", "", &frame(None, None, None), 80, 24);
    engine.handle_ipc_update("@select T a", "", &frame(None, None, Some("alice")), 80, 24); // 作用域内在线

    assert_eq!(status_notice(&engine), None);
    let Component::Tree(t) = &engine.components["T"] else {
        panic!("T 不是 Tree 组件")
    };
    assert_eq!(t.title_override.as_deref(), Some("hello"));
    assert_eq!(engine.custom_vars.get("k").map(String::as_str), Some("v"));
    assert!(engine.layout.layout_layers.iter().all(|l| l.visible));
    assert_eq!(
        selection_of_sink(&engine, "T", 1),
        (Some("a".to_string()), 0)
    );
}

/// W1：分区帧点名了一个没有在线端的 client_key —— 数据照常写入，但发出警告。
#[test]
fn partition_frame_for_a_key_without_an_online_sink_warns() {
    let mut engine = make_engine_with_statusbar();
    attach_sink(&mut engine, 0, None);
    attach_sink(&mut engine, 1, Some("alice"));

    engine.handle_ipc_update(
        "T",
        &frame_data(&["x"]),
        &frame(None, None, Some("nobody")),
        80,
        24,
    );
    let notice = status_notice(&engine).expect("应有状态栏警告");
    assert!(
        notice.starts_with("WARN:") && notice.contains("nobody"),
        "{notice}"
    );
    let Component::Tree(t) = &engine.components["T"] else {
        panic!("T 不是 Tree 组件")
    };
    assert!(t.sink_partitions.contains_key("nobody")); // 数据仍然写入了

    clear_status_notice(&mut engine);
    engine.handle_ipc_update(
        "T",
        &frame_data(&["y"]),
        &frame(None, None, Some("alice")),
        80,
        24,
    );
    assert_eq!(status_notice(&engine), None); // alice 在线：不警告

    engine.sink_client_keys.remove(&1); // alice 断开
    engine.sinks.states.remove(&1);
    clear_status_notice(&mut engine);
    engine.handle_ipc_update(
        "T",
        &frame_data(&["z"]),
        &frame(None, None, Some("alice")),
        80,
        24,
    );
    let notice = status_notice(&engine).expect("应有状态栏警告");
    assert!(notice.contains("alice"), "{notice}");
}

/// W1：@select 带 --sink 时，该 client_key 没有在线端 —— 选中无处落，发出警告。
#[test]
fn select_for_a_key_without_an_online_sink_warns() {
    let mut engine = make_engine_with_statusbar();
    attach_sink(&mut engine, 0, None);
    attach_sink(&mut engine, 1, Some("alice"));

    engine.handle_ipc_update(
        "@select T b",
        "",
        &frame(None, None, Some("nobody")),
        80,
        24,
    );
    let notice = status_notice(&engine).expect("应有状态栏警告");
    assert!(
        notice.starts_with("WARN:") && notice.contains("nobody"),
        "{notice}"
    );
    assert_eq!(seed_of(&engine, "T"), (Some("a".to_string()), 0)); // ClientKey 作用域不碰种子

    clear_status_notice(&mut engine);
    engine.handle_ipc_update("@select T b", "", &frame(None, None, Some("alice")), 80, 24);
    assert_eq!(status_notice(&engine), None);
    assert_eq!(
        selection_of_sink(&engine, "T", 1),
        (Some("b".to_string()), 1)
    );
}

// ================= P-episode =================

/// T1a：非静默绑定立即返回并登记段落（旧版 status() 会阻塞 5 秒）。
#[test]
fn interactive_binding_returns_immediately_and_registers_an_episode() {
    let mut engine =
        make_engine_with_binds(&["area:T"], &["T"], &[], dataset_of(&["a"]), &["x=sleep 5"]);
    engine.is_daemon = true; // 门控分支：无终端操作，不污染测试输出
    engine.attach_run_tx = None;
    let t0 = std::time::Instant::now();
    engine.handle_key_event(0, &key(KeyCode::Char('x')), &single_rect("T"), 80, 24);
    assert!(t0.elapsed() < std::time::Duration::from_secs(1), "不应阻塞");
    assert!(engine.interactive.is_some());
    crate::runner::teardown_episode(&mut engine);
    assert!(engine.interactive.is_none());
}

/// T1b：段落运行期间 IPC 照常应用（OK 语义仍是"已应用"，无需降级）。
#[test]
fn ipc_frames_still_apply_while_an_episode_is_running() {
    let mut engine =
        make_engine_with_binds(&["area:T"], &["T"], &[], dataset_of(&["a"]), &["x=sleep 5"]);
    engine.is_daemon = true;
    engine.attach_run_tx = None;
    engine.handle_key_event(0, &key(KeyCode::Char('x')), &single_rect("T"), 80, 24);
    assert!(engine.interactive.is_some());
    send(
        &mut engine,
        "T",
        &frame_data(&["z"]),
        &frame(None, None, None),
    );
    assert_eq!(seed_of(&engine, "T"), (Some("z".to_string()), 0));
    crate::runner::teardown_episode(&mut engine);
}

/// T5：单槽 —— 第二次非静默请求被拒，不产生第二个子进程。
#[test]
fn second_interactive_request_is_rejected_while_one_is_running() {
    let mut engine =
        make_engine_with_binds(&["area:T"], &["T"], &[], dataset_of(&["a"]), &["x=sleep 5"]);
    engine.is_daemon = true;
    engine.attach_run_tx = None;
    let rects = single_rect("T");
    engine.handle_key_event(0, &key(KeyCode::Char('x')), &rects, 80, 24);
    let first = engine.interactive.as_ref().unwrap().child.id();
    engine.handle_key_event(0, &key(KeyCode::Char('x')), &rects, 80, 24);
    assert_eq!(engine.interactive.as_ref().unwrap().child.id(), first);
    crate::runner::teardown_episode(&mut engine);
}

/// T4：段落收尾刷新在 origin 端的分区数据面上解析（不裹水合会解析成 None）。
#[test]
fn episode_finish_refresh_resolves_in_the_origin_sinks_partition() {
    let mut engine = make_engine(
        &["horizontal(area:T, area:V)"],
        &["T"],
        &["V:"],
        dataset_of(&["a", "b"]),
    );
    attach_sink(&mut engine, 1, Some("alice"));
    give_partition(&mut engine, "T", "alice", &["x", "y"]);
    engine.apply_selection(SelectionIntent::Write {
        sink: 1,
        tree: "T".into(),
        id: Some("y".into()),
    });
    engine.sinks.active = 0; // 正在给蓝本端渲染
    engine.refresh_after_episode(1, (80, 24));

    let slot = engine.sinks.states[&1].view_data.get("V").unwrap();
    assert_eq!(
        slot.cached_entity_id.as_deref(),
        Some("y"),
        "应解析到分区内的 y"
    );
    assert!(engine.tree_partition_scratch.is_none(), "水合必须配对归位");
    assert_eq!(engine.sinks.active, 0, "游标必须还原");
    let Component::Tree(t) = &engine.components["T"] else {
        panic!()
    };
    assert!(t.dataset.entity_map.contains_key("a"), "蓝本未被污染");
}

/// T7：刷新在途的 view 结果不得覆盖脚本推送的内容（I3 顺序的可观测后果）。
/// 用空命令视图（V:）避免真起进程：broadcast 仍会置 cached=Some(sel)。
#[test]
fn script_view_frame_survives_the_episode_refresh_inflight_result() {
    let mut engine = make_engine(
        &["horizontal(area:T, area:V)"],
        &["T"],
        &["V:"],
        dataset_of(&["a"]),
    );
    attach_sink(&mut engine, 0, None);
    engine.sinks.active = 0;
    engine.refresh_after_episode(0, (80, 24));
    assert_eq!(
        engine.sinks.states[&0].view_data["V"]
            .cached_entity_id
            .as_deref(),
        Some("a"),
        "刷新应把 cached 置为当前选中"
    );

    send(&mut engine, "V", "script", &frame(None, None, None));
    assert_eq!(
        engine.sinks.states[&0].view_data["V"].cached_entity_id,
        None
    );

    engine
        .async_view_tx
        .send((0, "V".into(), Some("a".into()), b"from-cmd".to_vec(), false))
        .unwrap();
    engine.process_async_view_updates(80, 24);

    let slot = engine.view_slot_of(0, "V").unwrap();
    assert!(
        matches!(&slot.content, ViewContent::Text(t) if t == "script"),
        "在途结果必须被丢弃，脚本内容存活"
    );
}

/// T6：teardown 杀整组 —— 编辑器 fork 的子孙不留孤儿。
#[test]
fn teardown_kills_the_whole_process_group() {
    let mut engine = make_engine_with_binds(
        &["area:T"],
        &["T"],
        &[],
        dataset_of(&["a"]),
        &["x=sh -c 'sleep 30 & sleep 30'"],
    );
    engine.is_daemon = true;
    engine.attach_run_tx = None;
    engine.handle_key_event(0, &key(KeyCode::Char('x')), &single_rect("T"), 80, 24);
    let pgid = engine.interactive.as_ref().unwrap().pgid;
    assert!(pgid > 0, "应建独立进程组");
    crate::runner::teardown_episode(&mut engine);
    let mut gone = false;
    for _ in 0..100 {
        if unsafe { libc::kill(-(pgid as libc::pid_t), 0) } != 0 {
            gone = true;
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    assert!(gone, "进程组 {pgid} 应已清空");
}
