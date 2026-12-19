// src/app/mod.rs

pub mod view;
pub mod statusbar;
pub mod input;
pub mod tree;
pub mod navigation;
pub mod data_loader;
pub mod drag_surgery;
pub mod metrics;
pub mod overlay;
pub mod event_handler;

pub use view::ViewState;
pub use statusbar::StatusBarState;
pub use input::InputState;
pub use tree::TreeState;

use crate::config::BindConfig;
use crate::exec;
use crate::layout::{self, WindowRect, BorderStyle};
use crate::protocol::Dataset;
use std::collections::{HashMap, HashSet};
use std::time::Instant;
use std::sync::mpsc::{Sender, Receiver};

#[derive(Debug, Clone, PartialEq)]
pub enum Focus {
    None,
    Component(String),
}

impl Default for Focus {
    fn default() -> Self {
        Focus::None
    }
}

#[derive(Debug, Clone)]
pub struct DragEdge {
    pub primary_id: String,
    pub neighbor_id: String,
    pub direction: layout::Direction,
    pub hit_rect: layout::WindowRect,
    pub z_index: usize,
}

#[derive(Debug)]
pub enum Component {
    Tree(TreeState),
    View(ViewState),
    StatusBar(StatusBarState),
    Input(InputState),
}

#[derive(Debug, Clone)]
pub struct OverlayLayer {
    pub source: String,
    pub target: String,
}

#[derive(Debug, Clone, PartialEq)]
pub enum InternalCommand {
    Exit,
    /// daemon 会话终结动词（__DAEMON_EXIT__）。
    /// 【语义修正 v2.1】__EXIT__ 与进程形态无关：前台退主循环，daemon 断开当前投影（会话继续）。
    /// __DAEMON_EXIT__ 不自动绑定 —— 只在用户显式 `--on "x=__DAEMON_EXIT__"` 时存在。
    DaemonExit,
    Esc,
    Tab,
    Up,
    Down,
    Expand,
    Top,
    Bottom,
    Enter,
    ActivateInput(String),
    ToggleLayout(String),
    ShowLayout(String),
    HideLayout(String),
    FocusLeft,
    FocusRight,
    FocusUp,
    FocusDown,
    CycleLayer,
    CloseOverlay(String),  // 新增
    CloseTopOverlay,       // 新增
    Noop,
    ScrollLeft,
    ScrollRight,
    ScrollHalfUp,
    ScrollHalfDown,
}

impl InternalCommand {
    pub fn from_args(args: &[String]) -> Option<Self> {
        if args.is_empty() { return None; }
        let cmd = args[0].as_str();
        let val = args.get(1).cloned();
        match (cmd, val) {
            ("__EXIT__", None) => Some(Self::Exit),
            ("__DAEMON_EXIT__", None) => Some(Self::DaemonExit),
            ("__ESC__", None) => Some(Self::Esc),
            ("__TAB__", None) => Some(Self::Tab),
            ("__UP__", None) => Some(Self::Up),
            ("__DOWN__", None) => Some(Self::Down),
            ("__EXPAND__", None) => Some(Self::Expand),
            ("__TOP__", None) => Some(Self::Top),
            ("__BOTTOM__", None) => Some(Self::Bottom),
            ("__ENTER__", None) => Some(Self::Enter),
            ("__NOOP__", None) => Some(Self::Noop),
            ("__ACTIVATE_INPUT__", Some(name)) => Some(Self::ActivateInput(name)),
            ("__TOGGLE_LAYOUT__", Some(name)) => Some(Self::ToggleLayout(name)),
            ("__SHOW_LAYOUT__", Some(name)) => Some(Self::ShowLayout(name)),
            ("__HIDE_LAYOUT__", Some(name)) => Some(Self::HideLayout(name)),
            ("__SCROLL_LEFT__", None) => Some(Self::ScrollLeft),
            ("__SCROLL_RIGHT__", None) => Some(Self::ScrollRight),
            ("__SCROLL_HALF_UP__", None) => Some(Self::ScrollHalfUp),
            ("__SCROLL_HALF_DOWN__", None) => Some(Self::ScrollHalfDown),
            ("__FOCUS_LEFT__", None) => Some(Self::FocusLeft),
            ("__FOCUS_RIGHT__", None) => Some(Self::FocusRight),
            ("__FOCUS_UP__", None) => Some(Self::FocusUp),
            ("__FOCUS_DOWN__", None) => Some(Self::FocusDown),
            ("__CYCLE_LAYER__", None) => Some(Self::CycleLayer),
            ("__CLOSE_OVERLAY__", Some(name)) => Some(Self::CloseOverlay(name)),
            ("__CLOSE_TOP_OVERLAY__", None) => Some(Self::CloseTopOverlay),
            _ => None,
        }
    }
}

#[derive(Debug, Clone)]
pub enum DragTarget {
    ResizeEdge(String, String, layout::Direction),
    // 【新增】拖拽浮动窗口边缘 (图层名称, 位掩码: 1=Left, 2=Right, 4=Top, 8=Bottom)
    ResizeFloating(String, u8),
}

#[derive(Debug, Default)]
pub struct DragState {
    pub cached_edges: Vec<DragEdge>,
    pub cached_intersections: Vec<(u16, u16)>,
    pub resize_target: Option<DragTarget>,
    pub start_col: u16,
    pub start_row: u16,
    pub last_col: u16,
    pub last_row: u16,
    pub initial_t1_rect: WindowRect,
    pub initial_t2_rect: WindowRect,
    pub is_restructured: bool,
    pub owner_sid: Option<u64>, // 【P4】drag 归属端（首个 Down 落地的 sink；前台不设，恒 None）
    pub initial_width: u16,
    pub initial_height: u16,
    pub initial_anchor_x: u16,
    pub initial_anchor_y: u16,
}

#[derive(Debug, Clone, Default)]
pub struct FocusState {
    pub current: Focus,
    pub main_tree_name: Option<String>,
}

#[derive(Debug, Default)]
pub struct MouseState {
    pub enabled: bool,
    pub last_click_time: Option<Instant>,
    pub last_clicked_id: Option<String>,
    pub last_clicked_pane: Option<String>,
}

#[derive(Debug, Default)]
pub struct SignalState {
    pub last_emit: std::collections::HashMap<&'static str, Instant>,
    // 【S2】select 事件去重键 = 实际载荷的输入全集（活动树名 + 选中 id + {ids}/{paths} 聚合串）。
    // 旧键只有 selected_id：同 id 跨树切换（payload 的 {window}/{display} 已变）会被误吞。
    // None 表示"从未发过"；节流窗口内不发也不记键 → flush 每帧尾沿兜底重试，最终值必达。
    // 【P8】键随投影分桶（active_sink）：双端各自选中互不吞并 —— 共享单键时两端选中不同
    // 会让去重键逐帧翻转，select 事件洪泛（去重彻底失效）。
    pub last_emitted_select_key: std::collections::HashMap<u64, Option<(String, Option<String>, String, String)>>,
}

#[derive(Debug, Clone)]
pub struct EngineConfig {
    pub initial_dataset: Dataset,
    pub layout_strings: Vec<String>,
    pub key_bindings: BindConfig,
    pub mouse_enabled: bool,
    pub border_chars: Vec<String>,
    pub trees: Vec<String>,
    pub views: Vec<String>,
    pub statusbars: Vec<String>,
    pub inputs: Vec<String>,
    pub relations_path: Option<String>,
    pub max_lines: usize,
    pub ui_colors: String,
}


/// 【S6】每投影演示态：滚动位置与最近一次布局矩形随"观看者"（sink）走，不再存进组件。
/// 数据内容（逻辑态）在 Engine.components 里被所有投影共享；而"滚到哪了 / 上次多大多大"
/// 是观看者的属性。v1 单投影：key = 0（前台与 daemon 各自进程内唯一 BasicSink::default()）。
/// Phase 2 多投影：每客户端 sink 一个 key，互不污染 —— S1/S3 的尺寸污染残留在此收口。
#[derive(Default, Debug)]
pub struct ProjectionViewState {
    pub tree_v_scroll: HashMap<String, usize>,          // 原 TreeState.v_scroll
    pub view_scroll: HashMap<String, usize>,            // 原 ViewState.scroll_offset
    pub view_rect: HashMap<String, (u16, u16)>,         // 原 ViewState.rect_width / rect_height
    pub tree_h_scroll: HashMap<String, usize>,          // 【P7】原 TreeState.h_scroll：水平滚动随投影
    pub view_h_scroll: HashMap<String, usize>,          // 【P7】原 ViewState.h_scroll
    pub focused: Option<String>,                        // 【P7】本端焦点覆盖：Some = 本端自己点/导航的焦点；None = 跟随全局 operator 焦点
    pub tree_selected: HashMap<String, Option<String>>, // 【P8】本端选中覆盖（key 存在 = 本端已自主选中；None = 本端显式空选）；无 key = 跟随全局组件字段
    pub tree_selected_idx: HashMap<String, usize>,      // 【P8】覆盖配套 idx（Bug #12 契约：不可见选中时 idx 原地，供后续导航）
    pub view_data: HashMap<String, crate::app::view::ViewSlot>, // 【P10】本端视图内容槽：content/cached_id/loading/图形脏标/PID 随端独立
}

#[derive(Debug)]
pub struct Engine {
    pub components: HashMap<String, Component>,
    pub layout_layers: Vec<layout::LayoutLayer>,
    pub window_rect_overrides: HashMap<String, layout::WindowSize>,
    pub window_rect_overrides_dims: (u16, u16), // 【P4】拖拽几何 dims 戳：overrides + runtime 画布锚点的生效端尺寸
    pub auto_overrides: HashMap<(u16, u16), HashMap<String, layout::WindowSize>>, // 【P3】按端尺寸分桶：Auto 解析值/冻结高度随端尺寸走，异尺寸多投影不串用
    pub key_bindings: BindConfig,
    pub border_chars: HashMap<String, String>,
    pub global_relations: Vec<crate::protocol::Relation>,
    pub last_error: Option<String>,

    pub drag: DragState,
    pub focus: FocusState,
    pub mouse: MouseState,
    pub signals: SignalState,
    pub is_initialized: bool,
    pub max_lines: usize,
    // 【S5】原 prev_rects: HashMap（三重身份：布局真相/脏标记/渲染比对）拆分：
    // 本旗标承接前两者（置 true → 渲染前重算布局 + render_all force_full）；
    // "渲染比对"（上次渲染矩形集）迁入 RenderSink（per-sink，见 ui::BasicSink）。
    pub needs_relayout: bool,
    // 【S6】活动投影声明 + 每投影演示态。active_sink 由两主循环帧起点与 render_all 入口
    // 用 sink.sink_id() 置位；此后全部滚动读写经 pvs 辅助方法落到对应投影，互不串。
    pub active_sink: u64,
    pub sink_view_states: HashMap<u64, ProjectionViewState>,
    pub dirty_components: std::collections::HashSet<String>,
    pub pending_selection_changed: Option<String>,
    pub pending_blur: Option<String>,
    pub async_view_tx: Sender<(u64, String, Option<String>, Vec<u8>, bool)>, // 【P10】载荷带发起端 sid：结果写回该端槽
    pub async_view_rx: Receiver<(u64, String, Option<String>, Vec<u8>, bool)>,
    pub async_reload_tx: Sender<(String, std::io::Result<String>)>,
    pub async_reload_rx: Receiver<(String, std::io::Result<String>)>,
    pub async_exec_tx: Sender<()>,       // 【新增】异步脚本执行完成通知
    pub async_exec_rx: Receiver<()>,     // 【新增】异步脚本执行完成接收
    pub active_key_source: u64, // 【P10/E】当前按键来源端（0 = 本地键盘/void；attach 键 = 其 sink_id）：非静默绑定据此路由 RUN 帧
    pub attach_run_tx: Option<Sender<(u64, String)>>, // 【P10/E】RUN 帧请求通道（daemon 循环装配；None = 无 attach 场景）
    /// 【P12a】sid → client_key（attach HELLO 登记）。client_key = 客户端首次 attach 生成、
    /// 落盘复用的稳定身份：cwd 等 per-sink 持久分区以它为键，重连换 sid 不失忆。
    /// 无 HELLO 的旧客户端 / 前台 / void → 无条目 → 脚本环境与旧版逐位一致。
    pub sink_client_keys: HashMap<u64, String>,
    /// 【P12b】pass 级分区水合暂存：Some((client_key, 树名 → 该树的全局内容))。
    /// hydrate 把分区数据换入 TreeState（分区条目移出 map），全局内容停在这里；
    /// stash 换回（分区演化结果连同 key 入库，全局内容归位 TreeState）。
    /// None = 当前无水合。读取规则唯一收口：有分区读分区，无分区读全局 ——
    /// 渲染/导航/状态栏照旧读 TreeState 字段，零改动（§3.3 结构不动）。
    pub tree_partition_scratch: Option<(String, HashMap<String, crate::app::tree::TreePartition>)>,
    pub pending_view_reload: std::collections::HashSet<(u64, String)>, // 【P10】挂起重载按 (端, 视图) 记账
    pub prev_term_size: (u16, u16),
    pub ui_theme: crate::style::UiTheme,
    pub focus_history: Vec<String>,
    pub overlay_return_focus: HashMap<u64, String>, // 【focus-fix】各端开浮层前的生效焦点, 关层恢复用
    pub layout_blueprint: Vec<String>,
    pub overlay_stack: Vec<OverlayLayer>, // 【新增】统一覆盖栈
    pub custom_vars: HashMap<String, String>,
    /// 进程形态标志：true = --daemon 无头模式。
    /// 用于动词分派（__EXIT__ / __DAEMON_EXIT__）与 runner 的终端操作门控。
    pub is_daemon: bool,
    /// 【语义修正 v2.1】daemon 收到 __EXIT__（投影按 q）时置位：
    /// 主循环消费后断开当前投影连接，daemon 会话继续运行。
    pub client_detach_requested: bool,
}

fn parse_view_tree_prefixes(cfg_str: &str) -> (bool, bool, String, String, usize, &str) {
    let mut no_hover = false;
    let mut no_focus = false;
    let mut search_scope = "all".to_string();
    let mut keymap = "default".to_string();
    let mut tab_width = 8usize;
    let mut rest = cfg_str.trim();

    loop {
        if let Some(stripped) = rest.strip_prefix("nohover:") {
            no_hover = true; rest = stripped.trim();
        } else if let Some(stripped) = rest.strip_prefix("nofocus:") {
            no_focus = true; rest = stripped.trim();
        } else if let Some(stripped) = rest.strip_prefix("search-scope:") {
            if let Some(end_idx) = stripped.find(':') {
                search_scope = stripped[..end_idx].to_string();
                rest = stripped[end_idx + 1..].trim();
            } else { break; }
        } else if let Some(stripped) = rest.strip_prefix("keymap:") {
            if let Some(end_idx) = stripped.find(':') {
                keymap = stripped[..end_idx].to_string();
                rest = stripped[end_idx + 1..].trim();
            } else { break; }
        } else if let Some(stripped) = rest.strip_prefix("tabwidth:") {
            // 【新增】Tree 也会剥掉它但不用（TreeState 无此字段）；View 才消费
            if let Some(end_idx) = stripped.find(':') {
                tab_width = stripped[..end_idx].trim().parse().unwrap_or(8);
                rest = stripped[end_idx + 1..].trim();
            } else {
                tab_width = stripped.trim().parse().unwrap_or(8);
                rest = "";
            }
        } else {
            break;
        }
    }
    (no_hover, no_focus, search_scope, keymap, tab_width.max(1), rest)
}

fn parse_component_prefixes(cfg: &str) -> (bool, bool, bool, &str) {
    let mut click = false;
    let mut focus = false;
    let mut nomark = false;
    let mut rest = cfg.trim();

    loop {
        if let Some(stripped) = rest.strip_prefix("click:") {
            click = true;
            rest = stripped.trim();
        } else if let Some(stripped) = rest.strip_prefix("focus:") {
            focus = true;
            rest = stripped.trim();
        } else if let Some(stripped) = rest.strip_prefix("nomark:") {
            nomark = true;
            rest = stripped.trim();
        } else {
            break;
        }
    }
    (click, focus, nomark, rest)
}

impl Engine {
    pub fn new(config: EngineConfig) -> Self {
        let EngineConfig {
            initial_dataset,
            layout_strings,
            key_bindings,
            mouse_enabled,
            border_chars,
            trees,
            views,
            statusbars,
            inputs,
            relations_path,
            max_lines,
            ui_colors,
        } = config;

        let mut border_chars_map = HashMap::new();
        for bc in &border_chars {
            let parts: Vec<&str> = bc.splitn(2, ':').collect();
            if parts.len() == 2 {
                border_chars_map.insert(parts[0].to_string(), parts[1].to_string());
            }
        }
        let mut components = HashMap::new();
        let global_relations = if let Some(ref p) = relations_path {
            crate::protocol::parse_relations(Some(p)).unwrap_or_default()
        } else {
            Vec::new()
        };

        let parsed_layout = layout::parse_layouts(&layout_strings);
        let layout_layers = parsed_layout.layers;

        let mut init_error = None;
        let mut first_tree_name = None;

        for t_cfg in trees {
            // 【修复】解构出 5 个返回值
            let (no_hover, no_focus, search_scope, keymap, _tab_width, rest_cfg) = parse_view_tree_prefixes(&t_cfg);
            let (click_to_fire, focus_to_fire, nomark, rest) = parse_component_prefixes(rest_cfg);
            let markable = !nomark;
            let parts: Vec<&str> = rest.splitn(2, ':').collect();
            let name = parts[0].to_string();
            let source_cmd = parts.get(1).map(|s| s.to_string());

            if first_tree_name.is_none() {
                first_tree_name = Some(name.clone());
            }

            let dataset = if let Some(ref cmd) = source_cmd {
                match crate::exec::execute_reload_hook(Some(cmd)) {
                    Ok(stdout) => {
                        if stdout.trim().is_empty() {
                            init_error = Some(format!("数据源返回为空: {}", cmd));
                            initial_dataset.clone()
                        } else {
                            match crate::protocol::parse_entities(std::io::Cursor::new(stdout)) {
                                Ok(mut ds) => {
                                    ds.relations = global_relations.clone();
                                    ds.child_index = crate::protocol::build_child_index(&ds.relations);
                                    ds
                                }
                                Err(e) => {
                                    init_error = Some(format!("解析数据失败: {}", e));
                                    initial_dataset.clone()
                                }
                            }
                        }
                    }
                    Err(e) => {
                        init_error = Some(format!("执行数据源失败: {} ({})", cmd, e));
                        initial_dataset.clone()
                    }
                }
            } else {
                let mut ds = initial_dataset.clone();
                ds.relations = global_relations.clone();
                ds.child_index = crate::protocol::build_child_index(&ds.relations);
                ds
            };

            let root_tree = crate::tree::build_tree(&dataset);
            let mut tree_state = TreeState {
                dataset,
                root_tree,
                selected_id: None,
                expanded_ids: HashSet::new(),
                sink_partitions: HashMap::new(),
                visible_ids: Vec::new(),
                visible_depths: Vec::new(),
                selected_idx: 0,
                source_cmd,
                markable,
                relations_path: relations_path.clone(),
                click_to_fire,
                focus_to_fire,
                search_query: None,
                h_scroll: 0,
                title_override: None,
                no_hover,
                no_focus,
                search_scope,
                keymap,
            };
            tree_state.rebuild_visible_ids();
            if let Some(first_id) = tree_state.visible_ids.first().cloned() {
                tree_state.select_id(&first_id);
            }
            components.insert(name, Component::Tree(tree_state));
        }

        for v_cfg in views {
            let (no_hover, no_focus, _search_scope, keymap, tab_width, rest_cfg) = parse_view_tree_prefixes(&v_cfg);
            // 【tabwidth】View 专属前缀：剥离 tabwidth:N（Tree 不认，故不塞进共用解析函数）
            let parts: Vec<&str> = rest_cfg.splitn(2, ':').collect();
            let name = parts[0].to_string();
            let cmd = parts.get(1).map(|s| s.to_string()).unwrap_or_default();
            components.insert(name, Component::View(ViewState {
                cmd_template: cmd,
                content: crate::app::view::ViewContent::Empty,
                cached_entity_id: None,
                h_scroll: 0,
                is_loading: false,
                no_hover,
                no_focus,
                graphic_dirty: false,
                needs_graphic_clear: false,
                keymap,
                tab_width,
            }));
        }

        for s_cfg in statusbars {
            let parts: Vec<&str> = s_cfg.splitn(2, ':').collect();
            let name = parts[0].to_string();
            let fmt = parts.get(1).map(|s| s.to_string()).unwrap_or_default();
            components.insert(name, Component::StatusBar(StatusBarState {
                format_template: fmt,
                message: None,
                message_expire: None,
                current_text: String::new(),
            }));
        }

        for i_cfg in inputs {
            let mut is_instant = false;
            let mut is_search = false; // 新增
            let mut cfg_str = i_cfg.trim();

            if let Some(stripped) = cfg_str.strip_prefix("instant:") {
                is_instant = true;
                cfg_str = stripped.trim();
            }

            // 【新增】解析 search: 前缀
            if let Some(stripped) = cfg_str.strip_prefix("search:") {
                is_search = true;
                cfg_str = stripped.trim();
            }

            let parts: Vec<&str> = cfg_str.splitn(3, ':').collect();
            let name_part = parts[0].to_string();

            // 解析 Name[Target] 语法
            let (name, target_override) = if let Some(open_bracket) = name_part.find('[') {
                if let Some(close_bracket) = name_part.find(']') {
                    if close_bracket > open_bracket {
                        let n = name_part[..open_bracket].to_string();
                        let t = name_part[open_bracket+1..close_bracket].to_string();
                        (n, Some(t))
                    } else {
                        (name_part, None)
                    }
                } else {
                    (name_part, None)
                }
            } else {
                (name_part, None)
            };

            let prefix = parts.get(1).filter(|s| !s.is_empty()).map(|s| s.to_string()).unwrap_or_else(|| ":".to_string());
            let on_submit_raw = parts.get(2).map(|s| s.to_string());

            let (is_silent, on_submit) = if let Some(ref cmd) = on_submit_raw {
                if cmd.starts_with('@') {
                    (true, Some(cmd[1..].to_string()))
                } else {
                    (false, Some(cmd.clone()))
                }
            } else {
                (false, None)
            };

            let mut input_state = InputState::new(&prefix);
            input_state.on_submit = on_submit;
            input_state.on_submit_is_silent = is_silent;
            input_state.is_instant = is_instant;
            input_state.target_override = target_override;
            input_state.is_search = is_search; // 注入标志
            components.insert(name, Component::Input(input_state));
        }

        let focused = first_tree_name.clone()
            .map(|n| Focus::Component(n))
            .unwrap_or(Focus::None);

        let (tx, rx) = std::sync::mpsc::channel();
        let (rtx, rrx) = std::sync::mpsc::channel();
        let (etx, erx) = std::sync::mpsc::channel(); // 【新增】


        let mut engine = Self {
            components,
            layout_layers,
            key_bindings,
            last_error: init_error,
            global_relations,
            border_chars: border_chars_map,
            window_rect_overrides: std::collections::HashMap::new(),
            window_rect_overrides_dims: (0, 0),
            auto_overrides: std::collections::HashMap::new(),
            drag: DragState::default(),
            focus: FocusState {
                current: focused.clone(),
                main_tree_name: first_tree_name.clone(),  // ← 加 clone
            },
            mouse: MouseState {
                enabled: mouse_enabled,
                ..Default::default()
            },
            signals: SignalState::default(),
            is_initialized: false,
            max_lines,
            needs_relayout: true, // 【S5】首帧即"布局真相未渲染"，等价旧 prev_rects 为空
            active_sink: 0,
            sink_view_states: HashMap::new(),
            dirty_components: std::collections::HashSet::new(),
            pending_selection_changed: None,
            pending_blur: None,
            async_view_tx: tx,
            async_view_rx: rx,
            async_reload_tx: rtx,
            async_reload_rx: rrx,
            async_exec_tx: etx,   // 【新增】
            async_exec_rx: erx,   // 【新增】
            active_key_source: 0,
            attach_run_tx: None,
            sink_client_keys: HashMap::new(),
            tree_partition_scratch: None,
            pending_view_reload: std::collections::HashSet::new(),
            prev_term_size: (0, 0),
            ui_theme: crate::style::UiTheme::parse(&ui_colors),
            focus_history: Vec::new(),
            overlay_return_focus: HashMap::new(),
            layout_blueprint: layout_strings,
            overlay_stack: Vec::new(), // 【新增】初始化
            custom_vars: HashMap::new(),
            is_daemon: false, // main.rs 的 daemon 分支会显式置 true
            client_detach_requested: false,
        };

        engine.is_initialized = false;

        // ================= 新增修复代码 =================
        // 【修复】初始化默认选中后，挂起一次选中变化广播。
        // 这样在主循环第一帧的 flush_pending_updates 中，会自动触发：
        // 1. broadcast_selection_changed -> 让依赖 selection 的 View 自动加载首帧内容
        // 2. emit_select_if_changed -> 发出初始的 select 信号给外部脚本
        if let Some(first_tree) = first_tree_name {
            engine.pending_selection_changed = Some(first_tree);
        }
        // ================================================

        engine
    }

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

    pub fn flush_pending_updates(&mut self, term_width: u16, term_height: u16) {
        if let Some(tree_name) = self.pending_selection_changed.take() {
            self.broadcast_selection_changed(&tree_name, term_width, term_height);
        }
        // 【修复】键盘导航属于常规操作，传 false 保留节流防抖
        self.emit_select_if_changed(term_width, term_height, false);

        // 【重构】处理失去焦点信号
        if let Some(blur_name) = self.pending_blur.take() {
            self.process_pending_blur(blur_name, term_width, term_height);
        }
    }

    pub fn scroll_left(&mut self) {
        // 【P7】焦点读本端生效焦点（本地覆盖 || 全局）；h_scroll 写 per-sink 演示态
        let Some(focused_name) = self.effective_focused_view() else { return; };
        if matches!(self.components.get(&focused_name), Some(Component::View(_))) {
            let v = self.view_h_scroll_of(&focused_name).saturating_sub(5);
            self.set_view_h_scroll(&focused_name, v);
        } else if matches!(self.components.get(&focused_name), Some(Component::Tree(_))) {
            let v = self.tree_h_scroll_of(&focused_name).saturating_sub(5);
            self.set_tree_h_scroll(&focused_name, v);
        }
    }

    pub fn scroll_right(&mut self) {
        // 【P7】同 scroll_left：生效焦点 + per-sink 写入
        let Some(focused_name) = self.effective_focused_view() else { return; };
        if matches!(self.components.get(&focused_name), Some(Component::View(_))) {
            let v = self.view_h_scroll_of(&focused_name).saturating_add(5);
            self.set_view_h_scroll(&focused_name, v);
        } else if matches!(self.components.get(&focused_name), Some(Component::Tree(_))) {
            let v = self.tree_h_scroll_of(&focused_name).saturating_add(5);
            self.set_tree_h_scroll(&focused_name, v);
        }
    }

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
                    let loading = self.view_slot_of(self.active_sink, k).map(|s| s.is_loading).unwrap_or(false);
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

    // 【新增】提取的统一图层应用逻辑
    fn apply_layer_visibility(&mut self, layer_idx: usize, visible: bool) {
        // 【focus-fix】先取本端生效焦点再借 layout_layers: 方法调用借的是整个 self,
        // 压在 &mut layer 借用期间会撞 E0502, 故提前到借用前计算
        let prev_focus = self.effective_focused_view();
        let layer = &mut self.layout_layers[layer_idx];
        if layer.visible == visible { return; }
        layer.visible = visible;

        if visible {
            // 【focus-fix】开层前记下本端生效焦点, 关层时回到它 —— 否则走全局历史,
            // 恢复到 TAB 之前的陈旧窗口 ("书签弹窗关掉后焦点自动跳回 A 窗格"的根因)
            if let Some(f) = prev_focus {
                self.overlay_return_focus.insert(self.active_sink, f);
            }
            if let Some(win_name) = Self::get_first_window_name(&layer.root) {
                self.set_focus(&win_name);
            }
        } else {
            if let Focus::Component(curr_name) = &self.focus.current.clone() {
                let layer_contains_curr = Self::layout_contains_window(&self.layout_layers[layer_idx], curr_name);
                if layer_contains_curr {
                    let mut restored = false;
                    // 【focus-fix】优先恢复本端开层前的生效焦点 (仍可见才恢复);
                    // 全局 focus_history 是 operator 层的, TAB 只写本端覆盖层,
                    // 从它弹出来的是 TAB 之前的旧窗口。
                    if let Some(prev) = self.overlay_return_focus.remove(&self.active_sink) {
                        let still_visible = self.layout_layers.iter().any(|l| l.visible && Self::layout_contains_window(l, &prev));
                        if still_visible {
                            // 与下方同款走 set_focus: operator 级恢复, 清本端覆盖层
                            self.set_focus(&prev);
                            restored = true;
                        }
                    }
                    if !restored {
                        while let Some(prev_name) = self.focus_history.pop() {
                            let is_visible = self.layout_layers.iter().any(|l| l.visible && Self::layout_contains_window(l, &prev_name));
                            if is_visible {
                                // 【P9】走 set_focus（与 783/801 同款）：恢复属 operator 级结构变更，
                                // 直写全局字段会留下各端覆盖层（恢复后本端还盯着旧窗）
                                self.set_focus(&prev_name);
                                restored = true;
                                break;
                            }
                        }
                        if !restored {
                            if let Some(main_tree) = self.focus.main_tree_name.clone() {
                                self.set_focus(&main_tree);
                            }
                        }
                    }
                }
            }
        }

        self.mark_all_dirty();
        self.needs_relayout = true;
    }

    pub fn toggle_layout_visible(&mut self, name: &str) {
        let mut found_idx = None;
        for (i, layer) in self.layout_layers.iter().enumerate() {
            if Self::layout_contains_window(layer, name) {
                found_idx = Some(i);
                break;
            }
        }
        if found_idx.is_none() {
            if let Ok(idx) = name.parse::<usize>() {
                if idx < self.layout_layers.len() { found_idx = Some(idx); }
            }
        }
        if let Some(idx) = found_idx {
            let visible = !self.layout_layers[idx].visible;
            self.apply_layer_visibility(idx, visible);
        }
    }

    pub fn set_layout_visible(&mut self, name: &str, visible: bool) {
        let mut found_idx = None;
        for (i, layer) in self.layout_layers.iter().enumerate() {
            if Self::layout_contains_window(layer, name) {
                found_idx = Some(i);
                break;
            }
        }
        if found_idx.is_none() {
            if let Ok(idx) = name.parse::<usize>() {
                if idx < self.layout_layers.len() { found_idx = Some(idx); }
            }
        }
        if let Some(idx) = found_idx {
            self.apply_layer_visibility(idx, visible);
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
    fn get_first_window_name(node: &layout::LayoutNode) -> Option<String> {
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

    // ================= 【S6】per-sink 演示态存取 =================
    // 纪律：凡滚动 / 视图矩形读写都走下面几个入口，按 active_sink 落到对应投影。
    // 混合借用时先短借用 components 读逻辑态（total_lines 等），再用 &mut self 辅助方法写 context。

    fn pvs_mut(&mut self) -> &mut ProjectionViewState {
        self.sink_view_states.entry(self.active_sink).or_default()
    }

    /// 【P12a】当前按键来源端的 client_key（attach HELLO 登记；前台/void/旧客户端 → None）。
    /// 静默绑定脚本与信号绑定据此决定持久状态与 IPC 推送落在哪个 per-sink 分区。
    /// 【修正】不能以 active_key_source==0 短路返回 None：daemon 的首个 attach 客户端
    /// 恰好继承 void 的 sink_id=0（P1 设计，演示态无缝续用）——前台/void 判据是
    /// sink_client_keys 无该端条目（前台引擎恒空表），而非端号是否为 0。
    pub fn active_client_key(&self) -> Option<&str> {
        self.sink_client_keys.get(&self.active_key_source).map(|s| s.as_str())
    }

    /// 【P12a】active_client_key 的环境变量形态：[("STREE_CLIENT_KEY", key)] 或空。
    /// 空 = 不注入任何新变量，Command 环境（含子进程继承面）与 P11 及之前逐位一致。
    pub fn active_client_key_env(&self) -> Vec<(&'static str, String)> {
        self.active_client_key()
            .map(|k| vec![("STREE_CLIENT_KEY", k.to_string())])
            .unwrap_or_default()
    }

    // ================= 【P12b】per-client_key 数据分区水合 =================
    // 分区读取规则唯一收口（§3.3：有分区读分区，无分区读全局）。实现 = P10 视图槽同款
    // swap 水合：pass 起点把活动端 client_key 的分区五字段换入 TreeState（全局内容移入
    // scratch），pass 尾换回。渲染/导航/状态栏/emit 载荷照旧读 TreeState 字段 —— 全部
    // 自动按分区取数，代码零改动；无分区端 swap 不发生，逐位走全局旧管线。
    // swap 集合 = 内容可见状态五字段（dataset/root_tree/expanded/visible_ids/depths）；
    // 选中不进 swap（选中是 per-sid overlay + 全局层，P8 结构，与分区正交）。

    /// pass 起点水合：活动端登记了 client_key 且某树存在其分区 → 分区换入 TreeState。
    /// 幂等（入口先 stash 清理论上不可能的残留）；无分区端 = 无操作，逐位等价旧管线。
    /// 前台进程 sink_client_keys 恒空 → 本方法在恒为无操作，前台零调用亦安全。
    pub fn hydrate_tree_partitions(&mut self) {
        self.stash_tree_partitions(); // 防御：任何逃逸路径留下的暂存先归位（配对性自愈）
        let Some(key) = self.sink_client_keys.get(&self.active_sink).cloned() else { return };
        let mut scratch: HashMap<String, crate::app::tree::TreePartition> = HashMap::new();
        for (name, comp) in self.components.iter_mut() {
            if let Component::Tree(t) = comp {
                if let Some(mut part) = t.sink_partitions.remove(&key) {
                    // 五字段对换：TreeState 拿到分区，part 容器暂存全局内容
                    std::mem::swap(&mut t.dataset, &mut part.dataset);
                    std::mem::swap(&mut t.root_tree, &mut part.root_tree);
                    std::mem::swap(&mut t.expanded_ids, &mut part.expanded_ids);
                    std::mem::swap(&mut t.visible_ids, &mut part.visible_ids);
                    std::mem::swap(&mut t.visible_depths, &mut part.visible_depths);
                    scratch.insert(name.clone(), part);
                }
            }
        }
        if !scratch.is_empty() {
            self.tree_partition_scratch = Some((key, scratch));
        }
    }

    /// pass 尾换回：分区演化结果（pass 内 toggle/rebuild/revalidate 的写回都在分区副本上）
    /// 连同 key 入库，全局内容归位 TreeState。无条件幂等；hydrate 入口亦调用（先清残留）。
    /// render_all Err 提前逃逸时由下一次 hydrate 的防御 stash 兜底（配对性不破）。
    pub fn stash_tree_partitions(&mut self) {
        let Some((key, mut scratch)) = self.tree_partition_scratch.take() else { return };
        for (name, mut part) in scratch.drain() {
            if let Some(Component::Tree(t)) = self.components.get_mut(&name) {
                std::mem::swap(&mut t.dataset, &mut part.dataset);
                std::mem::swap(&mut t.root_tree, &mut part.root_tree);
                std::mem::swap(&mut t.expanded_ids, &mut part.expanded_ids);
                std::mem::swap(&mut t.visible_ids, &mut part.visible_ids);
                std::mem::swap(&mut t.visible_depths, &mut part.visible_depths);
                t.sink_partitions.insert(key.clone(), part);
            }
            // 树组件消失（理论不达：components 启动后固定）→ 分区数据丢弃，无害
        }
    }

    /// 指定 Tree 在当前活动投影下的 v_scroll（无记录 = 0，等价旧字段初值）
    pub fn tree_v_scroll_of(&self, name: &str) -> usize {
        self.sink_view_states.get(&self.active_sink)
            .and_then(|p| p.tree_v_scroll.get(name)).copied().unwrap_or(0)
    }

    /// 指定 View 在当前活动投影下的滚动位置（无记录 = 0，等价旧字段初值）
    pub fn view_scroll_of(&self, name: &str) -> usize {
        self.sink_view_states.get(&self.active_sink)
            .and_then(|p| p.view_scroll.get(name)).copied().unwrap_or(0)
    }

    /// 【修复】导航期读 View 的"真实内容行数"：优先本端槽（ViewSlot，渲染期才换入草稿区的
    /// 那份真内容），无槽才回退 ViewState.content（草稿区，通常是 Empty）。
    /// 为什么需要：view_scroll 是 per-sink 演示态，但 total_lines() 读的是渲染后已被换回
    /// Empty 的草稿字段 → total 恒=1 → clamp(total-rect_h)≤0 → 滚轮/j-k 全滚不动。
    /// 与 precalculate_auto_sizes 的 view_slot_of 读法同口径。
    pub fn view_content_lines(&self, name: &str) -> usize {
        if let Some(slot) = self.view_slot_of(self.active_sink, name) {
            match &slot.content {
                crate::app::view::ViewContent::Text(t) => return t.lines().count(),
                crate::app::view::ViewContent::Graphic(_) => return 1,
                // 【Pixels】与 total_lines 同口径：填充窗格，不参与滚动
                crate::app::view::ViewContent::Pixels { .. } => return 1,
                crate::app::view::ViewContent::Empty => { /* 落到下方回退 */ }
            }
        }
        // 回退：渲染帧内（草稿区正持真内容）或极端无槽情形
        match self.components.get(name) {
            Some(Component::View(v)) => v.total_lines(),
            _ => 0,
        }
    }

    /// 指定 View 在当前活动投影下的最近布局矩形 (width, height)（无记录 = (0,0)）
    pub fn view_rect_of(&self, name: &str) -> (u16, u16) {
        self.sink_view_states.get(&self.active_sink)
            .and_then(|p| p.view_rect.get(name)).copied().unwrap_or((0, 0))
    }

    /// 【P10】指定端的视图内容槽读取。本端无槽时回退前台（sink 0）槽 ——
    /// 新接入端立即看到前台已加载内容；本端首刷（写入自己的槽）后完全独立。
    pub fn view_slot_of(&self, sink: u64, view: &str) -> Option<&crate::app::view::ViewSlot> {
        if let Some(p) = self.sink_view_states.get(&sink) {
            if let Some(s) = p.view_data.get(view) { return Some(s); }
        }
        if sink != 0 {
            if let Some(p) = self.sink_view_states.get(&0) {
                return p.view_data.get(view);
            }
        }
        None
    }

    /// 【P10】渲染期水合：把本端各视图槽整体换出成草稿表（槽位清为默认，内容零拷贝移动），
    /// 交 ui::render_all 与共享草稿字段 swap —— 渲染管线照旧读写共享字段，帧尾 stash 回槽。
    /// 本端缺槽时懒种子：复制前台槽（一次性内容 clone，child_pid 换新 Arc）。
    pub fn hydrate_view_scratch(&mut self) -> HashMap<String, crate::app::view::ViewSlot> {
        let sid = self.active_sink;
        let names: Vec<String> = self.components.iter()
            .filter(|(_, c)| matches!(c, Component::View(_)))
            .map(|(n, _)| n.clone()).collect();
        let mut out = HashMap::new();
        for name in names {
            let need_seed = sid != 0 && self.sink_view_states.get(&sid)
                .map(|p| !p.view_data.contains_key(&name)).unwrap_or(true);
            if need_seed {
                if let Some(src) = self.sink_view_states.get(&0).and_then(|p| p.view_data.get(&name)) {
                    let seeded = src.seed_clone();
                    self.sink_view_states.entry(sid).or_default().view_data.insert(name.clone(), seeded);
                }
            }
            let slot = self.sink_view_states.entry(sid).or_default().view_data.entry(name.clone()).or_default();
            let mut s = crate::app::view::ViewSlot::default();
            std::mem::swap(slot, &mut s);
            out.insert(name, s);
        }
        out
    }

    /// 【P10】渲染尾换回：草稿表写回本端槽（与 hydrate 严格成对，渲染体提前返回也要执行，
    /// 由 ui::render_all 的包裹层保证）。
    pub fn stash_view_scratch(&mut self, mut scratch: HashMap<String, crate::app::view::ViewSlot>) {
        let sid = self.active_sink;
        for (name, mut s) in scratch.drain() {
            let slot = self.sink_view_states.entry(sid).or_default().view_data.entry(name).or_default();
            std::mem::swap(slot, &mut s);
        }
    }

    /// 【P10】仅本端滚动归零：per-sink 内容下，内容变更只发生在操作端槽，
    /// 无需像共享内容时代那样全投影清零。
    pub fn reset_view_scroll_active(&mut self, name: &str) {
        let sid = self.active_sink;
        if let Some(p) = self.sink_view_states.get_mut(&sid) {
            p.view_scroll.insert(name.to_string(), 0);
            p.view_h_scroll.insert(name.to_string(), 0);
        }
    }

    /// 【S4】exec 上下文 {width}/{height} 解析唯一入口。
    /// v1 契约（保持不变）：
    /// - `Some(view)`：活动 sink 下该视图的 rect 尺寸（走 view_rect_of）——视图命令模板路径
    ///   （init_views/broadcast 因 iter_mut 可变借用预取整表，同语义，见 data_loader 注释）；
    /// - `None`：终端尺寸——事件/键绑定路径（emit / blur / 键绑定 / overlay 提交）。
    /// Phase 2 多投影：把 None 分支换成"事件所属 sink 的可视尺寸"，只改此函数，6 个调用点不动。
    pub fn resolve_exec_dims(&self, view: Option<&str>, term_width: u16, term_height: u16) -> (String, String) {
        match view {
            Some(name) => { let (w, h) = self.view_rect_of(name); (w.to_string(), h.to_string()) }
            None => (term_width.to_string(), term_height.to_string()),
        }
    }

    pub fn set_tree_v_scroll(&mut self, name: &str, v: usize) {
        self.pvs_mut().tree_v_scroll.insert(name.to_string(), v);
    }

    pub fn set_view_scroll(&mut self, name: &str, v: usize) {
        self.pvs_mut().view_scroll.insert(name.to_string(), v);
    }

    /// 【P7】指定 Tree 在当前活动投影下的 h_scroll（无记录 = 0，等价旧字段初值）
    pub fn tree_h_scroll_of(&self, name: &str) -> usize {
        self.sink_view_states.get(&self.active_sink)
            .and_then(|p| p.tree_h_scroll.get(name)).copied().unwrap_or(0)
    }

    /// 【P7】指定 View 在当前活动投影下的 h_scroll（无记录 = 0，等价旧字段初值）
    pub fn view_h_scroll_of(&self, name: &str) -> usize {
        self.sink_view_states.get(&self.active_sink)
            .and_then(|p| p.view_h_scroll.get(name)).copied().unwrap_or(0)
    }

    pub fn set_tree_h_scroll(&mut self, name: &str, v: usize) {
        self.pvs_mut().tree_h_scroll.insert(name.to_string(), v);
    }

    pub fn set_view_h_scroll(&mut self, name: &str, v: usize) {
        self.pvs_mut().view_h_scroll.insert(name.to_string(), v);
    }

    /// 【P8】内容变更 → 所有投影该 View 的 h_scroll 归零（与 reset_view_scroll_all 同语义）。
    /// 组件字段同步清零保持旧全局层语义（@metrics 兼容），投影态以本函数为准。
    pub fn reset_view_h_scroll_all(&mut self, name: &str) {
        for p in self.sink_view_states.values_mut() {
            p.view_h_scroll.insert(name.to_string(), 0);
        }
    }

    /// 【P8】指定 Tree 在当前活动投影下的生效选中 = 本端覆盖 || 全局组件字段。
    /// 返回 (选中 id, idx) 双值：Bug #12 契约下 idx 与 id 同存（不可见选中时 idx 原地不动，
    /// 供后续 move_up/down 从原地继续走）。渲染高亮、导航与数据操作统一读这里。
    pub fn tree_selection_of(&self, name: &str) -> (Option<String>, usize) {
        if let Some(p) = self.sink_view_states.get(&self.active_sink) {
            if let Some(ov) = p.tree_selected.get(name) {
                let idx = p.tree_selected_idx.get(name).copied().unwrap_or(0);
                return (ov.clone(), idx);
            }
        }
        match self.components.get(name) {
            Some(Component::Tree(t)) => (t.selected_id.clone(), t.selected_idx),
            _ => (None, 0),
        }
    }

    /// 【P8】本端选中写入（本端的键导航/点击/搜索）：只动本投影覆盖层，全局层与其它投影不动。
    pub fn set_tree_selection(&mut self, name: &str, id: Option<String>, idx: usize) {
        let p = self.pvs_mut();
        p.tree_selected.insert(name.to_string(), id);
        p.tree_selected_idx.insert(name.to_string(), idx);
    }

    /// 【P8】清该 Tree 的全端选中覆盖（数据集重建后由 revalidate 调用前的重置入口；
    /// 各端无覆盖即自动跟随全局 operator 选中）。
    pub fn reset_tree_selection_all(&mut self, name: &str) {
        for p in self.sink_view_states.values_mut() {
            p.tree_selected.remove(name);
            p.tree_selected_idx.remove(name);
        }
    }

    /// 【P8】数据集重建后：全端该 Tree 的选中覆盖按新数据集重新解析 —— 每端保留自己的
    /// 选中（id 仍存在 → 原位/原地 idx；失效 → select_id 同款契约回退可见项）。
    /// 无覆盖端不写（自动跟随调用方已解析好的全局选中）。与 reset_*_all 同款直写实现，
    /// 不经 active_sink（@update 在 pass 外处理，改 active_sink 反而污染后续帧前状态）。
    pub fn revalidate_tree_selection_all(&mut self, name: &str) {
        let resolved: Vec<(u64, Option<String>, usize)> = {
            let Some(Component::Tree(t)) = self.components.get(name) else { return };
            let mut out = Vec::new();
            for (sid, p) in &self.sink_view_states {
                let Some(ov) = p.tree_selected.get(name) else { continue };
                let cur_idx = p.tree_selected_idx.get(name).copied().unwrap_or(0);
                let (nid, nidx) = match ov {
                    Some(id) => t.resolve_selection(id, cur_idx),
                    None => (None, cur_idx), // 显式空选端保持空选
                };
                out.push((*sid, nid, nidx));
            }
            out
        };
        for (sid, nid, nidx) in resolved {
            if let Some(p) = self.sink_view_states.get_mut(&sid) {
                p.tree_selected.insert(name.to_string(), nid);
                p.tree_selected_idx.insert(name.to_string(), nidx);
            }
        }
    }

    /// 【S6】内容变更（reload / IPC 注入 / 异步回填）→ 所有投影的该 View 滚动归零。
    /// 旧行为即"唯一存储清零"；多投影下内容是共享逻辑态，任何投影看到新内容时
    /// 旧滚动位置都不再有意义，故全部归零（单投影下与旧行为逐位一致）。
    pub fn reset_view_scroll_all(&mut self, name: &str) {
        for p in self.sink_view_states.values_mut() {
            p.view_scroll.insert(name.to_string(), 0);
        }
    }

    /// 【S3】按当前布局矩形重算指定 Tree 的 v_scroll（保证选中项可见）。
    /// 渲染只读 v_scroll，回写统一收口到这里；calc_scroll_offset 幂等，重复调无害。
    /// 【S6】基准与回写都走当前活动投影的 context（原 t.v_scroll 字段）。
    pub fn recalc_tree_scroll(
        &mut self,
        tree_name: &str,
        all_rects: &[(crate::layout::WindowRect, String, crate::layout::BorderStyle, usize)],
    ) {
        let Some((rect, _, border, _)) = all_rects.iter().find(|(_, n, _, _)| n == tree_name) else {
            return;
        };
        let (_, content_h) = crate::layout::content_size(rect, *border);
        let max_rows = content_h as usize;
        let old_v = self.tree_v_scroll_of(tree_name);
        // 【P8】基准行取本端生效选中（原读 t.selected_idx 全局字段）
        let (_, sel_idx) = self.tree_selection_of(tree_name);
        let new_v = match self.components.get(tree_name) {
            Some(Component::Tree(t)) => Some(crate::ui::calc_scroll_offset(
                sel_idx,
                t.visible_ids.len(),
                max_rows,
                old_v,
            )),
            _ => None,
        };
        if let Some(nv) = new_v {
            self.set_tree_v_scroll(tree_name, nv);
        }
    }

    /// 【S3】重算 all_rects 里所有可见 Tree 的 v_scroll（主循环渲染前统一调用）。
    /// 老行为是渲染期对每个可见 Tree 逐个回写（含非焦点 Tree 的 resize/数据更新自愈）；
    /// S3 渲染只读后，由这里在渲染前做等价替代。幂等：与事件路径的重算重复调无害。
    pub fn recalc_all_tree_scrolls(
        &mut self,
        all_rects: &[(crate::layout::WindowRect, String, crate::layout::BorderStyle, usize)],
    ) {
        let tree_names: Vec<String> = all_rects.iter()
            .map(|(_, n, _, _)| n.clone())
            .filter(|n| matches!(self.components.get(n), Some(Component::Tree(_))))
            .collect();
        for name in tree_names {
            self.recalc_tree_scroll(&name, all_rects);
        }
    }

    pub fn update_view_rects(&mut self, view_rects: HashMap<String, (usize, u16, u16)>) {
        // 【S6】矩形尺寸与滚动钳制都是 per-sink 演示态。
        // 【修复】钳制上限改用本端槽真实行数：原 v.max_offset_for 读草稿区，帧外恒 Empty
        // → max_off=0 → 每帧把导航刚设的滚动清零（与导航 clamp 同源的第 6 处病灶）。
        // 借用注意：view_content_lines 是 &self 全引擎方法，须在 pvs 可变借用前调用；
        // 顺手去掉无谓的 get_mut（本函数只读组件变体，不写组件）。
        for (name, (max_rows, width, height)) in view_rects {
            if !matches!(self.components.get(&name), Some(Component::View(_))) { continue; }
            let max_off = self.view_content_lines(&name).saturating_sub(max_rows);
            let pvs = self.sink_view_states.entry(self.active_sink).or_default();
            let cur = pvs.view_scroll.get(&name).copied().unwrap_or(0);
            if cur > max_off {
                pvs.view_scroll.insert(name.clone(), max_off);
            }
            pvs.view_rect.insert(name, (width, height));
        }
    }

    pub fn get_main_tree_state(&self) -> Option<&TreeState> {
        let name = self.focus.main_tree_name.as_ref()?;
        if let Some(Component::Tree(t)) = self.components.get(name) { Some(t) } else { None }
    }

    // 预计算自适应高度，将 Auto 转化为临时的 Absolute 覆盖
    // 【P3】按端尺寸 (cols, rows) 分桶：冻结继承读"本端上一帧"，异尺寸多投影
    // 不再串用他端钳制值；单端语义不变（唯一桶 = 原全局桶）。
    pub fn precalculate_auto_sizes(&mut self, term_width: u16, term_height: u16) {
        let mut next_overrides = std::collections::HashMap::new();

        // 【P10】视图加载态/内容行数快照 = 本端槽（内容已 per-sink），一次预取供 scan/冻结用
        let view_snap: std::collections::HashMap<String, (bool, usize)> = self.components.iter().filter_map(|(n, c)| {
            if let Component::View(v) = c {
                let (loading, lines) = match self.view_slot_of(self.active_sink, n) {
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

    fn scan_auto_nodes(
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
    // 【新增】提取：获取当前活动的 Tree 名称
    // 【P8】读本端生效焦点（本地覆盖 || 全局）；非 Tree 焦点端回退主树 —— 与旧全局语义同构，
    // 双端各自聚焦不同树时各取各树（flush/emit 均在 sink pass 内跑，active_sink 正确）。
    fn get_active_tree_name(&self) -> Option<String> {
        match self.effective_focused_view() {
            Some(n) if matches!(self.components.get(&n), Some(Component::Tree(_))) => Some(n),
            _ => self.focus.main_tree_name.clone(),
        }
    }

    // 【新增】提取：获取目标的 ids 和 paths 字符串
    // 【P8】选中读本端生效选中（原读 t.get_selected_entity 全局字段）：
    // 本端回车/确认/emit 载荷里的 {ids}/{paths} 来自本端自己选中的实体。
    fn get_target_strings(&self, tree_name: &str) -> (String, String) {
        if let Some(Component::Tree(t)) = self.components.get(tree_name) {
            let (sel_id, _) = self.tree_selection_of(tree_name);
            let sel = sel_id.as_deref().and_then(|id| t.dataset.entity_map.get(id));
            // 【清理】不再检查 marked_ids，直接用 selected
            let entities: Vec<&crate::protocol::Entity> = sel.map(|e| vec![e]).unwrap_or_default();

            let ids_str = entities.iter().map(|e| quote_if_needed(&e.id)).collect::<Vec<_>>().join(" ");
            let paths_str = entities.iter().map(|e| quote_if_needed(&e.path)).collect::<Vec<_>>().join(" ");

            (ids_str, paths_str)
        } else {
            (String::new(), String::new())
        }
    }


    pub fn emit(&mut self, signal: &'static str, term_width: u16, term_height: u16, force: bool) -> bool {
        // 【修复】只有 "select" 且非强制(force=false)时才走节流
        if signal == "select" && !force {
            let now = Instant::now();
            if let Some(last) = self.signals.last_emit.get(signal) {
                if now.duration_since(*last).as_millis() < 200 { return false; }
            }
            self.signals.last_emit.insert(signal, now);
        } else if signal == "select" && force {
            // 强制发出时，更新时间戳以防后续正常节流误判
            self.signals.last_emit.insert(signal, Instant::now());
        }

        let active_keymaps_owned = self.get_active_keymaps();
        let active_keymaps: Vec<Option<&str>> = active_keymaps_owned.iter().map(|s| s.as_deref()).collect();

        if let Some((cmd_template_args, _is_silent)) = self.key_bindings.get_signal_binding_keymap(&active_keymaps, signal) {
            let tree_name = self.get_active_tree_name().unwrap_or_default();

            let (selected_entity, ids_str, paths_str) = if !tree_name.is_empty() {
                if let Some(Component::Tree(t)) = self.components.get(&tree_name) {
                    // 【P8】选中读本端生效选中（原读 t.get_selected_entity 全局字段）
                    let (sel_id, _) = self.tree_selection_of(&tree_name);
                    let sel = sel_id.as_deref().and_then(|id| t.dataset.entity_map.get(id)).cloned();
                    let (ids, paths) = self.get_target_strings(&tree_name);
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
            let window_name = self.effective_focused_view().unwrap_or_default();
            // 【S4】{width}/{height} 统一走 resolve_exec_dims（事件路径 = 终端尺寸）
            let (w_str, h_str) = self.resolve_exec_dims(None, term_width, term_height);
            let ctx = Self::build_exec_context(
                selected_entity.as_ref(), &ids_str, &paths_str, &window_name,
                &w_str, &h_str, signal,
                None,
            );

            let full_cmd_args = exec::replace_placeholders_in_args(cmd_template_args, &ctx);

            if full_cmd_args.is_empty() || (full_cmd_args.len() == 1 && full_cmd_args[0].trim().is_empty()) {
                return true;
            }

            if let Some(internal_cmd) = InternalCommand::from_args(&full_cmd_args) {
                self.apply_internal_command(internal_cmd);
                return true;
            }

            // 【P11】静默脚本完成不再发完成通知（原 tx.send(()) → 主循环 trigger_reload）。
            // 【P12a】按按键来源端注入 STREE_CLIENT_KEY（信号绑定同键绑定路由）；
            // 无身份 → 空 Vec，与旧版逐位一致。
            let sink_env = self.active_client_key_env();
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
    pub fn emit_select_if_changed(&mut self, term_width: u16, term_height: u16, force: bool) {
        let tree_name = self.get_active_tree_name().unwrap_or_default();
        // 【P8 修正】用本端生效选中替代已废弃的 get_selected_entity
        let current_id = self.tree_selection_of(&tree_name).0;
        let (ids_str, paths_str) = if tree_name.is_empty() {
            (String::new(), String::new())
        } else {
            self.get_target_strings(&tree_name)
        };
        let key = (tree_name, current_id, ids_str, paths_str);
        // 【P8】去重键随投影分桶：双端各自选中互不吞并（共享单键会逐帧翻转 → select 洪泛）
        let dup = match self.signals.last_emitted_select_key.get(&self.active_sink) {
            Some(Some(prev)) => prev == &key,
            _ => false,
        };
        if dup { return; }

        let now = Instant::now();
        let ready = self.signals.last_emit.get("select")
            .map(|t| now.duration_since(*t).as_millis() >= 200)
            .unwrap_or(true);
        if !ready { return; } // 尾沿：不记键，下一帧 flush 重试

        if self.emit("select", term_width, term_height, force) {
            self.signals.last_emitted_select_key.insert(self.active_sink, Some(key));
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
        let name = match self.effective_focused_view() {
            Some(n) => n,
            None => self.focus.main_tree_name.as_ref()?.clone(),
        };
        if let Some(Component::Tree(t)) = self.components.get(&name) {
            let (sel_id, _) = self.tree_selection_of(&name);
            return sel_id.as_deref().and_then(|id| t.dataset.entity_map.get(id));
        }
        None
    }
    // 【新增】通用的 Keymap 解析方法，供 active 和 blur 复用
    pub fn get_keymaps_for(&self, comp_name: &str) -> Vec<Option<String>> {
        let mut keymaps: Vec<Option<String>> = Vec::new();

        let keymap_str = self.components.get(comp_name).and_then(|c| match c {
            Component::Tree(t) => Some(t.keymap.as_str()),
            Component::View(v) => Some(v.keymap.as_str()),
            Component::Input(i) => Some(i.keymap.as_str()),
            _ => None,
        }).unwrap_or("default");

        // 【P1-2】统一优先级：组件名作用域 > 命名 keymap（从右向左）> 全局默认
        // - 未设置 / "default"  → [组件名, 全局]
        // - "default+foo"       → [组件名, foo, 全局]
        // - "foo"               → [组件名, foo]
        // - "foo+bar"           → [组件名, bar, foo]（右边的优先）
        keymaps.push(Some(comp_name.to_string()));

        let parts: Vec<&str> = keymap_str.split('+').collect();
        for part in parts.iter().rev() {
            if part.is_empty() { continue; }
            if part.eq_ignore_ascii_case("default") {
                keymaps.push(None); // None 代表全局默认包
            } else {
                keymaps.push(Some(part.to_string()));
            }
        }
        keymaps
    }

    pub fn get_active_keymaps(&self) -> Vec<Option<String>> {
        let active_comp_name = if let Some(layer) = self.overlay_stack.last() {
            Some(layer.source.clone())
        } else {
            // 【focus-fix】原读全局 focus.current —— TAB/点击/悬停只写本端覆盖层(P7/P9),
            // 全局滞留在旧窗口: 窗口前缀绑定 ("LeftTree:focus=" / "RightTree:-=") 会匹配到
            // 你【离开】的窗口而不是你【所在】的窗口 (书签跳转永远进 A 窗格的根因)。
            // 改读本端生效焦点, 与按键路径的 {window} 占位符 (event_handler P9) 同源。
            self.effective_focused_view()
        };

        if let Some(comp_name) = active_comp_name {
            self.get_keymaps_for(&comp_name)
        } else {
            vec![None]
        }
    }
    /// 统一处理内部指令的执行，避免到处散落的 match
    fn apply_internal_command(&mut self, cmd: InternalCommand) {
        match cmd {
            InternalCommand::ToggleLayout(name) => self.toggle_layout_visible(&name),
            InternalCommand::ShowLayout(name) => self.set_layout_visible(&name, true),
            InternalCommand::HideLayout(name) => self.set_layout_visible(&name, false),
            InternalCommand::ActivateInput(name) => self.activate_input(&name, ""),
            _ => {}
        }
    }

    /// 提取失去焦点信号的处理逻辑，集中管理挂起状态
    fn process_pending_blur(&mut self, blur_name: String, term_width: u16, term_height: u16) {
        let blur_keymaps_owned = self.get_keymaps_for(&blur_name);
        let blur_keymaps: Vec<Option<&str>> = blur_keymaps_owned.iter().map(|s| s.as_deref()).collect();
        let binding = self.key_bindings.get_signal_binding_keymap(&blur_keymaps, "blur");

        if let Some((cmd_template_args, _is_silent)) = binding {
            // 【S4】{width}/{height} 统一走 resolve_exec_dims（事件路径 = 终端尺寸）
            let (w_str, h_str) = self.resolve_exec_dims(None, term_width, term_height);
            let ctx = Self::build_exec_context(
                None, "", "", &blur_name,
                &w_str, &h_str, "blur", None
            );
            let full_cmd_args = crate::exec::replace_placeholders_in_args(cmd_template_args, &ctx);

            // 复用内部指令直连魔法！零延迟同步执行 UI 状态变更
            if let Some(internal_cmd) = InternalCommand::from_args(&full_cmd_args) {
                self.apply_internal_command(internal_cmd);
                // 【P12a】blur 信号的静默执行同样带按键来源端身份（无身份 → 空切片 = 旧版环境）
                let sink_env = self.active_client_key_env();
                let _ = crate::exec::execute_command_silent(&full_cmd_args, &sink_env);
            }
        }
    }

    /// 统一消费异步通道，收口 main.rs 的零散逻辑
    pub fn drain_async_channels(&mut self, columns: u16, rows: u16) {
        // 1. 接收异步重载数据
        while let Ok((tree_name, result)) = self.async_reload_rx.try_recv() {
            match result {
                Ok(stdout) => {
                    // 【P12b】reload 结果只落全局数据面（分层原则：reload 不碰分区，
                    // 分区由脚本推送自愈）—— sink 传空串走全局路径
                    self.handle_ipc_update(&tree_name, &stdout, &crate::ipc::FrameMeta::default(), columns, rows);
                }
                Err(e) => {
                    self.last_error = Some(format!("Reload failed for {}: {}", tree_name, e));
                }
            }
        }

        // 2. 接收后台静默脚本执行完毕的信号，触发全局刷新
        while let Ok(()) = self.async_exec_rx.try_recv() {
            // 1. 重新加载 Tree 数据源
            self.trigger_reload();
            // 2. 清空 View 缓存
            // 【P10】缓存清所有端槽（operator 面全局刷新语义保持）
            for p in self.sink_view_states.values_mut() {
                for slot in p.view_data.values_mut() {
                    slot.cached_entity_id = None;
                }
            }
            // 3. 刷新 View 内容
            // 【P10】读本端生效焦点（原全局 focus.current）：静默脚本完成后的刷新落到
            // 操作端聚焦的树（P9 生效层语义同款收口，多端不串刷）
            if let Some(tree_name) = self.effective_focused_view() {
                self.broadcast_selection_changed(&tree_name, columns, rows);
            }
            self.mark_all_dirty();
        }
    }

    /// 状态栏临时提示（3 秒过期，复用 @message 系统命令的展示通道）。
    /// daemon 下被忽略的动词用它告知 attach 端"发生了什么"，而不是无声吞掉按键。
    pub fn set_status_notice(&mut self, msg: &str) {
        let expire = std::time::Instant::now() + std::time::Duration::from_secs(3);
        for comp in self.components.values_mut() {
            if let Component::StatusBar(s) = comp {
                s.message = Some(msg.to_string());
                s.message_expire = Some(expire);
            }
        }
        self.mark_all_dirty();
    }

    /// 【P10/E】交互式命令退出后的统一刷新（前台与 attach 客户端共用）：
    /// 重载数据源 + 清所有端视图槽缓存 + 刷新本端生效焦点树的视图。
    pub fn post_interactive_refresh(&mut self, columns: u16, rows: u16) {
        self.trigger_reload();
        for p in self.sink_view_states.values_mut() {
            for slot in p.view_data.values_mut() {
                slot.cached_entity_id = None;
            }
        }
        if let Some(tree_name) = self.effective_focused_view() {
            self.broadcast_selection_changed(&tree_name, columns, rows);
        }
    }

    /// 清理过期的状态栏临时消息
    pub fn expire_status_messages(&mut self) {
        let mut status_expired = false;
        for comp in self.components.values_mut() {
            if let Component::StatusBar(s) = comp {
                if let Some(expire) = s.message_expire {
                    if std::time::Instant::now() >= expire {
                        s.message = None;
                        s.message_expire = None;
                        status_expired = true;
                    }
                }
            }
        }
        if status_expired {
            self.mark_all_dirty();
        }
    }

    /// 统一接收并处理异步视图更新，收口 main.rs 的零散逻辑
    pub fn process_async_view_updates(&mut self, columns: u16, rows: u16) {
        while let Ok((sid, view_name, target_id, content_bytes, is_graphic)) = self.async_view_rx.try_recv() {
            // 【P10】结果写回"发起端"的槽（内容随端独立）；过期结果由 cached 比对丢弃
            let accepted = {
                let slot = self.sink_view_states.entry(sid).or_default().view_data.entry(view_name.clone()).or_default();
                slot.is_loading = false;
                if slot.cached_entity_id != target_id { false } else {

                    // 【修复】检测内容是否真的改变了，防止相同图片重复渲染导致卡顿！
                    let changed = match &slot.content {
                        crate::app::view::ViewContent::Graphic(old_bytes) => {
                            if is_graphic {
                                // 对比新旧字节流，只有不一样才重绘
                                old_bytes.as_slice() != content_bytes.as_slice()
                            } else {
                                true
                            }
                        }
                        _ => true,
                    };

                    if changed {
                        // 【修复缺失的代码】在这里检测是否从图片切换到了非图片
                        let was_graphic = matches!(slot.content, crate::app::view::ViewContent::Graphic(_));
                        let will_be_graphic = is_graphic;

                        if was_graphic && !will_be_graphic {
                            slot.needs_graphic_clear = true; // 触发物理擦除旧图片像素！
                        }

                        slot.content = if is_graphic {
                            crate::app::view::ViewContent::Graphic(content_bytes)
                        } else {
                            let text = String::from_utf8_lossy(&content_bytes).to_string();
                            crate::app::view::ViewContent::Text(text)
                        };
                        slot.graphic_dirty = true; // 只有真正改变时才标记 dirty
                    }
                    true
                }
            };
            if accepted {
                // 【fix】归零"发起端"(sid) 的滚动，不是 active_sink：本函数在各端 pass 内 drain
                // 所有端的结果，active_sink 是当前 pass 端 —— 旧码清路过端、发起端反不清。
                // 单端（sid == active_sink）行为逐位不变。
                if let Some(p) = self.sink_view_states.get_mut(&sid) {
                    p.view_scroll.insert(view_name.clone(), 0);
                    p.view_h_scroll.insert(view_name.clone(), 0);
                }
                self.mark_dirty(&view_name);
            }
        }

        // 如果之前有因加载中而被挂起的更新，现在重新触发
        // 【P10】挂起项按 (端, 视图) 记账；重触发仍走活动端上下文（与旧单次广播口径一致）
        if !self.pending_view_reload.is_empty() {
            self.pending_view_reload.clear();
            // 【P10】读本端生效焦点（原全局 focus.current）
            if let Some(tree_name) = self.effective_focused_view() {
                self.broadcast_selection_changed(&tree_name, columns, rows);
            }
        }
    }

    /// 初始化引擎状态，触发首次加载
    pub fn initialize_if_needed(&mut self, columns: u16, rows: u16) {
        if !self.is_initialized {
            self.is_initialized = true;
            self.init_views();
            // 【拆分 load】引擎初始化完成，触发 init 信号。
            // 此时不带选中载荷（selected_entity 为 None），纯粹通知脚本"引擎已就绪"，
            // 脚本可借此恢复 CWD、加载初始状态。需要选中项信息的脚本应绑定 select 信号。
            self.emit("init", columns, rows, false);
        }
    }
}

/// 辅助函数：如果字符串包含空格，则用双引号包裹
fn quote_if_needed(s: &str) -> String {
    if s.contains(' ') {
        format!("\"{}\"", s)
    } else {
        s.to_string()
    }
}
