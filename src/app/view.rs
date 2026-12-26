// src/app/view.rs

#[derive(Debug, Clone, PartialEq)]
pub enum ViewContent {
    Empty,
    Text(String),
    Graphic(Vec<u8>),
    /// 【Pixels】原始 RGBA 像素帧：producer 只吐字节，引擎按本端窗格重采样成半块 cell。
    /// producer 不需要知道终端尺寸/光标/escape —— 光栅化归合成器。
    /// resize 时引擎自动重采样，producer 无感（这是本变体存在的核心理由）。
    Pixels {
        w: u16,
        h: u16,
        rgba: Vec<u8>,
    },
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum GraphicProto {
    Kitty,
    Sixel,
}

impl Default for ViewContent {
    fn default() -> Self {
        ViewContent::Empty
    }
}

#[derive(Debug)]
pub struct ViewState {
    pub content: ViewContent,
    pub cmd_template: String,
    pub cached_entity_id: Option<String>,
    pub h_scroll: usize,
    pub is_loading: bool,
    pub no_hover: bool,
    pub no_focus: bool,
    pub graphic_dirty: bool,
    pub needs_graphic_clear: bool,
    pub keymap: String,
    pub tab_width: usize,
    pub dragscroll: bool,
    pub shell: bool,
    pub last_graphic_proto: Option<GraphicProto>,
}

/// 【P10】per-sink 视图内容槽：内容/加载态/图形脏标/子进程 PID 按 (sink, view) 独立，
/// 随 ProjectionViewState.view_data 存储。ViewState.content 等同名共享字段退化为
/// "渲染期换入换出的草稿区"（ui::render_all 每帧与活动端槽零拷贝 swap，见水合注释）。
#[derive(Debug)]
pub struct ViewSlot {
    pub content: ViewContent,
    pub cached_entity_id: Option<String>,
    pub is_loading: bool,
    pub graphic_dirty: bool,
    pub needs_graphic_clear: bool,
    pub last_graphic_proto: Option<GraphicProto>,
    pub child_pid: std::sync::Arc<std::sync::Mutex<Option<u32>>>,
    pub tab_width: usize,
    pub max_line_width: usize,
}

impl Default for ViewSlot {
    fn default() -> Self {
        Self {
            content: ViewContent::Empty,
            cached_entity_id: None,
            is_loading: false,
            graphic_dirty: false,
            needs_graphic_clear: false,
            child_pid: std::sync::Arc::new(std::sync::Mutex::new(None)),
            tab_width: 8,
            max_line_width: 0,
            last_graphic_proto: None,
        }
    }
}

impl ViewSlot {
    /// 种子克隆：新端懒初始化复制前台槽内容（内容 clone 一次可接受），
    /// child_pid 换新 Arc —— 子进程归属绝不跨端共享，杀进程互不波及。
    pub fn seed_clone(&self) -> Self {
        Self {
            content: self.content.clone(),
            cached_entity_id: self.cached_entity_id.clone(),
            is_loading: self.is_loading,
            graphic_dirty: self.graphic_dirty,
            needs_graphic_clear: self.needs_graphic_clear,
            child_pid: std::sync::Arc::new(std::sync::Mutex::new(None)),
            tab_width: self.tab_width,
            max_line_width: self.max_line_width,
            last_graphic_proto: self.last_graphic_proto,
        }
    }
}

impl ViewState {
    /// 【S1】总行数按内容现算（Text 按行计，Graphic/Empty 按 1 行）。
    /// 口径与旧 update_view_rects 的行数计算一致。
    pub fn total_lines(&self) -> usize {
        match &self.content {
            ViewContent::Text(text) => text.lines().count(),
            // 【Pixels】填充窗格语义，非"按内容撑高"：恒 1 行 → max_off=0 → 滚动天然 no-op。
            // 约束：Pixels 视图用固定/百分比布局，别用 auto（会塌成一行）。
            ViewContent::Pixels { .. } => 1,
            _ => 1,
        }
    }

    /// 【S1】max_offset 不再存储（派生数据存成全局单值，多投影互相污染），
    /// 改为按调用点的尺寸真相现算。max_rows 来源约定：
    /// - 渲染期：renderer.content_height()（裁剪后的窗口内容行数）
    /// - 布局期（update_view_rects / metrics）：all_rects 的 content_size 或存的 rect_height
    /// - 导航期：per-sink view_rect 的 height（update_view_rects 每帧维护，与旧存储同源同值）
    ///   【S6】原 ViewState.rect_height 存储字段已迁 Engine.sink_view_states（每投影视图状态）。
    pub fn max_offset_for(&self, max_rows: usize) -> usize {
        self.total_lines().saturating_sub(max_rows)
    }
}
