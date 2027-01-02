// src/app/mod.rs

pub mod data_loader;
pub mod drag_surgery;
pub mod engine;
pub mod event_handler;
pub mod input;
pub mod metrics;
pub mod navigation;
pub mod overlay;
pub mod sink_states;
pub mod statusbar;
pub mod tree;
pub mod view;

pub use input::InputState;
pub use statusbar::StatusBarState;
pub use tree::TreeState;
pub use view::ViewState;

use crate::app::engine::write::Protected;
use crate::config::BindConfig;
use crate::layout::{self, WindowRect};
use crate::protocol::Dataset;
use std::collections::HashMap;
use std::sync::mpsc::{Receiver, Sender};
use std::time::Instant;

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
    CloseOverlay(String), // 新增
    CloseTopOverlay,      // 新增
    Noop,
    ScrollLeft,
    ScrollRight,
    ScrollHalfUp,
    ScrollHalfDown,
}

impl InternalCommand {
    pub fn from_args(args: &[String]) -> Option<Self> {
        if args.is_empty() {
            return None;
        }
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

    // View 内容拖拽状态
    pub content_drag_view: Option<String>,
    pub content_drag_start_col: u16,
    pub content_drag_start_row: u16,
    pub content_drag_start_v_scroll: usize,
    pub content_drag_start_h_scroll: usize,
}

#[derive(Debug, Clone, Default)]
pub struct FocusState {
    /// 全局焦点 = 焦点的蓝本种子（operator 经 Broadcast(All) 写入，新端就位时据此播种）。
    /// 【I1 编译级】写入只经 engine::write（Protected）。
    pub current: crate::app::engine::write::Protected<Focus>,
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
    pub last_emitted_select_key:
        std::collections::HashMap<u64, Option<(String, Option<String>, String, String)>>,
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
/// 【I1 编译级】交互面的值域（滚动 / 焦点 / 选中 / 树投影）以 Protected 存放：全仓可读，
/// 可写只经动词代数（engine::write）。view_rect（布局派生）与 view_data（R1 单权威直写）不在代数之内。
#[derive(Default, Debug)]
pub struct ProjectionViewState {
    pub tree_v_scroll: Protected<HashMap<String, usize>>, // 原 TreeState.v_scroll
    pub view_scroll: Protected<HashMap<String, usize>>,   // 原 ViewState.scroll_offset
    pub view_rect: HashMap<String, (u16, u16)>, // 原 ViewState.rect_width / rect_height
    pub tree_h_scroll: Protected<HashMap<String, usize>>, // 【P7】原 TreeState.h_scroll：水平滚动随投影
    pub view_h_scroll: Protected<HashMap<String, usize>>, // 【P7】原 ViewState.h_scroll
    /// 【P7】本端焦点。【阶段 2-2】读取零合并：Some = 本端焦点；None = 本端明确没有焦点
    /// （Tab 遍历不到可聚焦组件时的显式空值）。新端就位时由全局焦点播种，不再「跟随全局」。
    pub focused: Protected<Option<String>>,
    /// 【P8】本端选中覆盖（key 存在 = 本端有选中；None = 本端显式空选）。新端就位时由蓝本种子播种。
    pub tree_selected: Protected<HashMap<String, Option<String>>>,
    /// 【P8】覆盖配套 idx（Bug #12 契约：不可见选中时 idx 原地，供后续导航）
    pub tree_selected_idx: Protected<HashMap<String, usize>>,
    pub view_data: HashMap<String, crate::app::view::ViewSlot>, // 【P10】本端视图内容槽：content/cached_id/loading/图形脏标/PID 随端独立
    /// 【阶段 2-1 / D1】每棵树在本端的交互面投影：展开态、搜索词（输入）与可见集（派生缓存）。
    /// key = 树组件名。端创建时播种（Engine::seed_projection），任何输入变化后重建。
    pub trees: Protected<HashMap<String, crate::app::tree::TreeProjection>>,
    /// 【D2】本端的焦点轨迹（最近 10 个「离开的生效焦点」）：Tab / 方向键找不到目标时的恢复、
    /// 图层循环的空间记忆都读本端这份。写入只经 FocusIntent（Write 推本端的，Broadcast 推作用域内
    /// 每个端各自的）。新端播种时复制 sink 0 的轨迹。
    pub focus_history: Protected<Vec<String>>,
}

/// per-sink 演示态容器：每个在线端一份完整的投影态。定义与访问面在 [`sink_states`]。
pub use crate::app::sink_states::SinkStates;
/// 【I8】没有事件来源时使用的端号：本地键盘 / void 投影，也是 operator 触发的信号
/// （全局数据帧、引擎初始化）的来源。它没有 client_key，脚本不会拿到 STREE_CLIENT_KEY。
pub const VOID_SINK: u64 = 0;

/// 【P-episode】交互段落：非静默绑定 spawn 出的子进程及其终端归属。
/// 存在 = 有交互命令在跑。它是 I2 的唯一状态源：前台存在即抑制布局/键盘/渲染。
#[derive(Debug)]
pub struct InteractiveEpisode {
    pub child: std::process::Child,
    /// 独立进程组 id（`.process_group(0)` 后恒等于 child.id()）；
    /// 0 = 降级路径未建组（/dev/tty 不可用），teardown 只杀 child。
    pub pgid: u32,
    /// 事件来源端：收尾刷新按它定位数据面，不读 sinks.active。
    pub origin: u64,
    /// 发起时的端尺寸：收尾 refresh 的 {width}/{height} 与旧版同源。
    pub dims: (u16, u16),
    /// 是否已 tcsetpgrp 交给子进程组（决定要不要夺回）。
    pub tty_handed_over: bool,
}

#[derive(Debug)]
pub struct Engine {
    pub components: HashMap<String, Component>,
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
    // 【S6/Step 2/阶段 2-2】每端演示态（收权进 SinkStates；无活动端游标，读取显式带端）。
    pub sinks: SinkStates,
    pub dirty_components: std::collections::HashSet<String>,
    pub pending_selection_changed: Option<String>,
    pub pending_blur: Option<String>,
    pub async_view_tx: Sender<(u64, String, Option<String>, Vec<u8>, bool)>, // 【P10】载荷带发起端 sid：结果写回该端槽
    pub async_view_rx: Receiver<(u64, String, Option<String>, Vec<u8>, bool)>,
    pub async_reload_tx: Sender<(String, std::io::Result<String>)>,
    pub async_reload_rx: Receiver<(String, std::io::Result<String>)>,
    pub async_exec_tx: Sender<()>,   // 【新增】异步脚本执行完成通知
    pub async_exec_rx: Receiver<()>, // 【新增】异步脚本执行完成接收
    pub attach_run_tx: Option<Sender<(u64, String)>>, // 【P10/E】RUN 帧请求通道（daemon 循环装配；None = 无 attach 场景）
    /// 【P12a】sid → client_key（attach HELLO 登记）。client_key = 客户端首次 attach 生成、
    /// 落盘复用的稳定身份：cwd 等 per-sink 持久分区以它为键，重连换 sid 不失忆。
    /// 无 HELLO 的旧客户端 / 前台 / void → 无条目 → 脚本环境与旧版逐位一致。
    pub sink_client_keys: HashMap<u64, String>,
    pub pending_view_reload: std::collections::HashSet<(u64, String)>, // 【P10】挂起重载按 (端, 视图) 记账
    pub prev_term_size: (u16, u16),
    pub ui_theme: crate::style::UiTheme,
    pub overlay_return_focus: HashMap<u64, String>, // 【focus-fix】各端开浮层前的生效焦点, 关层恢复用
    pub overlay_stack: Vec<OverlayLayer>,           // 【新增】统一覆盖栈
    pub custom_vars: HashMap<String, String>,
    /// 进程形态标志：true = --daemon 无头模式。
    /// 用于动词分派（__EXIT__ / __DAEMON_EXIT__）与 runner 的终端操作门控。
    pub is_daemon: bool,
    /// 【语义修正 v2.1】daemon 收到 __EXIT__（投影按 q）时置位：
    /// 主循环消费后断开当前投影连接，daemon 会话继续运行。
    pub client_detach_requested: bool,
    /// 【Phase 2】布局引擎（AST + 几何覆盖 + 蓝图收权）。
    pub layout: crate::app::engine::layout::LayoutEngine,
    /// 【P-episode I2】当前交互段落。None = 终端归引擎。
    pub interactive: Option<InteractiveEpisode>,
}

fn parse_view_tree_prefixes(
    cfg_str: &str,
) -> (bool, bool, String, String, usize, bool, bool, &str) {
    let mut no_hover = false;
    let mut no_focus = false;
    let mut search_scope = "all".to_string();
    let mut keymap = "default".to_string();
    let mut tab_width = 8usize;
    let mut dragscroll = false;
    let mut is_shell = false;
    let mut rest = cfg_str.trim();

    loop {
        if let Some(stripped) = rest.strip_prefix("nohover:") {
            no_hover = true;
            rest = stripped.trim();
        } else if let Some(stripped) = rest.strip_prefix("nofocus:") {
            no_focus = true;
            rest = stripped.trim();
        } else if let Some(stripped) = rest.strip_prefix("dragscroll:") {
            dragscroll = true;
            rest = stripped.trim();
        } else if let Some(stripped) = rest.strip_prefix("shell:") {
            is_shell = true;
            rest = stripped.trim();
        } else if let Some(stripped) = rest.strip_prefix("search-scope:") {
            if let Some(end_idx) = stripped.find(':') {
                search_scope = stripped[..end_idx].to_string();
                rest = stripped[end_idx + 1..].trim();
            } else {
                break;
            }
        } else if let Some(stripped) = rest.strip_prefix("keymap:") {
            if let Some(end_idx) = stripped.find(':') {
                keymap = stripped[..end_idx].to_string();
                rest = stripped[end_idx + 1..].trim();
            } else {
                break;
            }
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
    (
        no_hover,
        no_focus,
        search_scope,
        keymap,
        tab_width.max(1),
        dragscroll,
        is_shell,
        rest,
    )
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
            let (
                no_hover,
                no_focus,
                search_scope,
                keymap,
                _tab_width,
                _dragscroll,
                shell,
                rest_cfg,
            ) = parse_view_tree_prefixes(&t_cfg);
            let (click_to_fire, focus_to_fire, nomark, rest) = parse_component_prefixes(rest_cfg);
            let markable = !nomark;
            let parts: Vec<&str> = rest.splitn(2, ':').collect();
            let name = parts[0].to_string();
            let source_cmd = parts.get(1).map(|s| s.to_string());

            if first_tree_name.is_none() {
                first_tree_name = Some(name.clone());
            }

            let dataset = if let Some(ref cmd) = source_cmd {
                match crate::exec::execute_reload_hook(Some(cmd), shell) {
                    Ok(stdout) => {
                        if stdout.trim().is_empty() {
                            init_error = Some(format!("数据源返回为空: {}", cmd));
                            initial_dataset.clone()
                        } else {
                            match crate::protocol::parse_entities(std::io::Cursor::new(stdout)) {
                                Ok(mut ds) => {
                                    ds.relations = global_relations.clone();
                                    ds.child_index =
                                        crate::protocol::build_child_index(&ds.relations);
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

            let tree_state = TreeState {
                data: std::rc::Rc::new(crate::app::tree::TreeData::build(dataset)),
                partitions: HashMap::new(),
                // 种子初值（= 规范视图首项，即第一个根节点）由 init_seeds 统一写入（I1）
                selected_id: Default::default(),
                selected_idx: Default::default(),
                source_cmd,
                markable,
                relations_path: relations_path.clone(),
                click_to_fire,
                focus_to_fire,
                h_scroll: 0,
                title_override: None,
                no_hover,
                no_focus,
                search_scope,
                keymap,
                shell,
            };
            components.insert(name, Component::Tree(tree_state));
        }

        for v_cfg in views {
            let (no_hover, no_focus, _search_scope, keymap, tab_width, dragscroll, shell, rest_cfg) =
                parse_view_tree_prefixes(&v_cfg);

            // 【tabwidth】View 专属前缀：剥离 tabwidth:N（Tree 不认，故不塞进共用解析函数）
            let parts: Vec<&str> = rest_cfg.splitn(2, ':').collect();
            let name = parts[0].to_string();
            let cmd = parts.get(1).map(|s| s.to_string()).unwrap_or_default();
            components.insert(
                name,
                Component::View(ViewState {
                    cmd_template: cmd,
                    no_hover,
                    no_focus,
                    keymap,
                    tab_width,
                    dragscroll,
                    shell,
                }),
            );
        }

        for s_cfg in statusbars {
            let parts: Vec<&str> = s_cfg.splitn(2, ':').collect();
            let name = parts[0].to_string();
            let fmt = parts.get(1).map(|s| s.to_string()).unwrap_or_default();
            components.insert(
                name,
                Component::StatusBar(StatusBarState {
                    format_template: fmt,
                    message: None,
                    message_expire: None,
                    current_text: String::new(),
                }),
            );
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
                        let t = name_part[open_bracket + 1..close_bracket].to_string();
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

            let prefix = parts
                .get(1)
                .filter(|s| !s.is_empty())
                .map(|s| s.to_string())
                .unwrap_or_else(|| ":".to_string());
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

        let (tx, rx) = std::sync::mpsc::channel();
        let (rtx, rrx) = std::sync::mpsc::channel();
        let (etx, erx) = std::sync::mpsc::channel(); // 【新增】

        let mut engine = Self {
            components,
            key_bindings,
            last_error: init_error,
            global_relations,
            border_chars: border_chars_map,
            drag: DragState::default(),
            focus: FocusState {
                // 全局焦点种子由 init_seeds 写入（I1：值域只在代数文件里写）
                current: Default::default(),
                main_tree_name: first_tree_name.clone(), // ← 加 clone
            },
            mouse: MouseState {
                enabled: mouse_enabled,
                ..Default::default()
            },
            signals: SignalState::default(),
            is_initialized: false,
            max_lines,
            needs_relayout: true, // 【S5】首帧即"布局真相未渲染"，等价旧 prev_rects 为空
            sinks: SinkStates::default(),
            dirty_components: std::collections::HashSet::new(),
            pending_selection_changed: None,
            pending_blur: None,
            async_view_tx: tx,
            async_view_rx: rx,
            async_reload_tx: rtx,
            async_reload_rx: rrx,
            async_exec_tx: etx, // 【新增】
            async_exec_rx: erx, // 【新增】
            attach_run_tx: None,
            sink_client_keys: HashMap::new(),
            pending_view_reload: std::collections::HashSet::new(),
            prev_term_size: (0, 0),
            ui_theme: crate::style::UiTheme::parse(&ui_colors),
            overlay_return_focus: HashMap::new(),
            overlay_stack: Vec::new(), // 【新增】初始化
            custom_vars: HashMap::new(),
            is_daemon: false, // main.rs 的 daemon 分支会显式置 true
            client_detach_requested: false,
            layout: crate::app::engine::layout::LayoutEngine {
                layout_layers,
                window_rect_overrides: std::collections::HashMap::new(),
                window_rect_overrides_dims: (0, 0),
                auto_overrides: std::collections::HashMap::new(),
                layout_blueprint: layout_strings,
            },
            interactive: None,
        };

        engine.is_initialized = false;

        // ================= 新增修复代码 =================
        // 【修复】初始化默认选中后，挂起一次选中变化广播。
        // 这样在主循环第一帧的 flush_pending_updates 中，会自动触发：
        // 1. broadcast_selection_changed -> 让依赖 selection 的 View 自动加载首帧内容
        // 2. emit_select_if_changed -> 发出初始的 select 信号给外部脚本
        if let Some(first_tree) = first_tree_name.clone() {
            engine.pending_selection_changed = Some(first_tree);
        }
        // ================================================

        // 【I1】蓝本种子的初始化：全局焦点 = 首棵树；每棵树的选中种子 = 第一个根节点
        engine.init_seeds(first_tree_name.as_deref());

        engine
    }
}

// 这条改动同时惠及 argv 模式和 shell 模式——argv 模式下多几个单引号无害（split_args 会剥掉），shell 模式下是必须的。
pub fn quote_if_needed(s: &str) -> String {
    // 只在含 shell 元字符时才加引号；单引号包裹，内部单引号转义
    let needs_quote = s.is_empty()
        || s.chars().any(|c| {
            matches!(
                c,
                ' ' | '\t'
                    | '\n'
                    | '\''
                    | '"'
                    | '$'
                    | '`'
                    | '\\'
                    | ';'
                    | '|'
                    | '&'
                    | '('
                    | ')'
                    | '<'
                    | '>'
                    | '*'
                    | '?'
                    | '['
                    | ']'
                    | '{'
                    | '}'
                    | '!'
                    | '#'
                    | '~'
            )
        });
    if needs_quote {
        format!("'{}'", s.replace('\'', "'\\''"))
    } else {
        s.to_string()
    }
}
