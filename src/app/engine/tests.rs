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

use crate::app::view::{ViewContent, ViewSlot};
use crate::app::{Engine, EngineConfig, InternalCommand, parse_component_prefixes, parse_view_tree_prefixes};
use crate::config::BindConfig;
use crate::layout::WindowSize;
use crate::protocol::{Dataset, Entity};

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
    Engine::new(EngineConfig {
        initial_dataset: ds,
        layout_strings: layouts.iter().map(|s| s.to_string()).collect(),
        key_bindings: BindConfig::parse(&[]),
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
    assert_eq!(InternalCommand::from_args(&["__TAB__".to_string()]), Some(InternalCommand::Tab));
    // 带参动词：第二个元素是参数
    assert_eq!(
        InternalCommand::from_args(&["__ACTIVATE_INPUT__".to_string(), "Rename".to_string()]),
        Some(InternalCommand::ActivateInput("Rename".to_string()))
    );
    // 未知动词 / 空输入 → None（键绑定分派依赖这个"静默忽略"语义）
    assert_eq!(InternalCommand::from_args(&["__NOT_A_THING__".to_string()]), None);
    assert_eq!(InternalCommand::from_args(&[]), None);
}

#[test]
fn parse_view_tree_prefixes_strips_in_order() {
    // 前缀必须按出现顺序逐个剥离；未出现的取默认值；剩余串原样返回
    let (no_hover, no_focus, scope, keymap, tabw, rest) =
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
    engine.set_tree_selection("T", Some("c".to_string()), 2);
    assert_eq!(engine.tree_selection_of("T"), (Some("c".to_string()), 2));

    // 3) 显式空选（覆盖层 key 存在但值为 None）→ 选中为空、idx 保留
    //    这是 P8 的 Some(None) / None 二态契约：key 不存在 = 跟随全局，key 存在 None = 本端空选
    engine.set_tree_selection("T", None, 2);
    assert_eq!(engine.tree_selection_of("T"), (None, 2));

    // 4) 清覆盖 → 重新回退全局
    engine.reset_tree_selection_all("T");
    assert_eq!(engine.tree_selection_of("T"), (Some("a".to_string()), 0));
}

#[test]
fn tree_scroll_isolated_per_sink() {
    let mut engine = make_engine(&["area:T"], &["T"], &[], Dataset::new());

    assert_eq!(engine.tree_v_scroll_of("T"), 0); // 无记录 = 0（等价旧字段初值）
    engine.set_tree_v_scroll("T", 5);

    engine.active_sink = 1; // 切到另一端：演示态互不可见
    assert_eq!(engine.tree_v_scroll_of("T"), 0);
    engine.set_tree_v_scroll("T", 7);

    engine.active_sink = 0; // 切回：原端的滚动原样保留
    assert_eq!(engine.tree_v_scroll_of("T"), 5);
    engine.active_sink = 1;
    assert_eq!(engine.tree_v_scroll_of("T"), 7);
}

#[test]
fn view_slot_falls_back_to_sink_zero_for_fresh_sinks() {
    let mut engine = make_engine(&["area:V"], &[], &["V"], Dataset::new());

    // 前台（sink 0）已有内容
    engine.sink_view_states.entry(0).or_default().view_data.insert(
        "V".to_string(),
        ViewSlot { content: ViewContent::Text("front".to_string()), ..Default::default() },
    );

    // 未首刷的新端（sink 7 无自己的槽）→ 回退前台槽（P10 懒种子语义的读取半边）
    engine.active_sink = 7;
    let slot = engine.view_slot_of(7, "V").expect("新端应回退到前台（sink 0）槽");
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
    engine.sink_view_states.entry(1).or_default().view_data.insert(
        "V".to_string(),
        ViewSlot { is_loading: true, ..Default::default() },
    );
    engine.active_sink = 1;
    assert_ne!(engine.layout_fingerprint(80, 24), fp_sink0);

    // 切回前台 → 指纹复原（他端的加载态不影响本端缓存命中）
    engine.active_sink = 0;
    assert_eq!(engine.layout_fingerprint(80, 24), fp_sink0);
}

#[test]
fn layout_fingerprint_ignores_override_bucket_of_other_dims() {
    let mut engine = make_engine(&["area:T"], &["T"], &[], Dataset::new());

    let fp_big = engine.layout_fingerprint(100, 30);
    let fp_small = engine.layout_fingerprint(80, 24);

    // 拖拽几何注入只对"戳过的端尺寸"生效（P4 dims 戳）
    engine.window_rect_overrides.insert("T".to_string(), WindowSize::Absolute(10));
    engine.window_rect_overrides_dims = (80, 24);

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
    let mut engine = make_engine(&["horizontal(area(50%):A, area(50%):B)"], &[], &[], Dataset::new());
    engine.window_rect_overrides.insert("A".to_string(), WindowSize::Absolute(10));
    engine.window_rect_overrides_dims = (80, 24);

    // dims 匹配 → 拖拽物理锁生效：A 内容 10 + Box 边框 2 = 12；B 吃剩余 68（含自身边框）
    let rects_live = engine.calc_all_rects(80, 24);
    let a = rects_live.iter().find(|(_, n, _, _)| n == "A").unwrap();
    let b = rects_live.iter().find(|(_, n, _, _)| n == "B").unwrap();
    assert_eq!(a.0.width, 12);
    assert_eq!(b.0.width, 68);

    // dims 不匹配 → override 整体忽略，按 50/50 百分比在真实画布重排
    // （拖拽中他端 = 上次提交布局，异端互不串用几何 —— P4 的行为半边）
    let rects_other = engine.calc_all_rects(100, 30);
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
    engine.sink_view_states.entry(0).or_default().view_data.insert(
        "V".to_string(),
        ViewSlot { content: ViewContent::Text("line\n".repeat(100)), ..Default::default() },
    );
    engine.set_view_scroll("V", 120);
    engine.update_view_rects(HashMap::from([("V".to_string(), (10, 80, 24))]));
    assert_eq!(engine.view_scroll_of("V"), 90);

    // sink 1：自己的槽只有 5 行 → max_off = 5-10 饱和 = 0 → 滚动钳到 0
    engine.active_sink = 1;
    engine.sink_view_states.entry(1).or_default().view_data.insert(
        "V".to_string(),
        ViewSlot { content: ViewContent::Text("x\n".repeat(5)), ..Default::default() },
    );
    engine.set_view_scroll("V", 120);
    engine.update_view_rects(HashMap::from([("V".to_string(), (10, 80, 24))]));
    assert_eq!(engine.view_scroll_of("V"), 0);

    // 端间互不污染：sink 0 的滚动仍是 90，矩形尺寸按端落账
    engine.active_sink = 0;
    assert_eq!(engine.view_scroll_of("V"), 90);
    assert_eq!(engine.sink_view_states[&1].view_rect["V"], (80, 24));
}

// ---------------------------------------------------------------------------
// Auto 高度预计算（P3 分桶 / P9 浮层跳过 / P10 冻结 的回归保险丝）
// ---------------------------------------------------------------------------

#[test]
fn precalculate_auto_sizes_freezes_loading_view_height() {
    let mut engine = make_engine(&["vertical(area(auto:5):V)"], &[], &["V"], Dataset::new());

    // 视图正在加载（本端槽 is_loading）+ 上一帧已有高度 Absolute(7)
    engine.sink_view_states.entry(0).or_default().view_data.insert(
        "V".to_string(),
        ViewSlot { is_loading: true, ..Default::default() },
    );
    engine.auto_overrides.insert(
        (80, 24),
        HashMap::from([("V".to_string(), WindowSize::Absolute(7))]),
    );

    engine.precalculate_auto_sizes(80, 24);

    // 【冻结魔法】加载中不按内容重算，继承上一帧高度（消灭异步加载闪烁）
    assert_eq!(
        engine.auto_overrides[&(80, 24)].get("V"),
        Some(&WindowSize::Absolute(7))
    );
}

#[test]
fn precalculate_auto_sizes_follows_content_when_loaded() {
    let mut engine = make_engine(&["vertical(area(auto:5):V)"], &[], &["V"], Dataset::new());

    // 加载完成：槽内 20 行文本 → Auto 解析为 Absolute(20)（min(内容, 端高).max(1)）
    engine.sink_view_states.entry(0).or_default().view_data.insert(
        "V".to_string(),
        ViewSlot { content: ViewContent::Text("l\n".repeat(20)), ..Default::default() },
    );

    engine.precalculate_auto_sizes(80, 24);

    assert_eq!(
        engine.auto_overrides[&(80, 24)].get("V"),
        Some(&WindowSize::Absolute(20))
    );
}
