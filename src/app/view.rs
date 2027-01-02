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

/// View 组件的配置面（全局，随配置更新）。内容、加载态、图形脏标等随端走的状态
/// 全部在每端的 ViewSlot 里（【阶段 3-2】原「草稿区」字段与渲染期 swap 已删除）。
#[derive(Debug)]
pub struct ViewState {
    pub cmd_template: String,
    pub no_hover: bool,
    pub no_focus: bool,
    pub keymap: String,
    pub tab_width: usize,
    pub dragscroll: bool,
    pub shell: bool,
}

/// 【P10】per-sink 视图内容槽：内容/加载态/图形脏标/子进程 PID 按 (sink, view) 独立，
/// 随 ProjectionViewState.view_data 存储。端就位时播种（sink 0 空槽；其他端复制 sink 0 的槽），
/// 渲染器直接读本端的槽。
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
    /// 【S1】总行数按内容现算（Text 按行计，Graphic/Pixels/Empty 按 1 行）。
    pub fn total_lines(&self) -> usize {
        match &self.content {
            ViewContent::Text(text) => text.lines().count(),
            // 【Pixels】填充窗格语义，非"按内容撑高"：恒 1 行 → max_off=0 → 滚动天然 no-op。
            ViewContent::Pixels { .. } => 1,
            _ => 1,
        }
    }

    /// 【S1】按调用点的尺寸真相现算最大偏移（不存储：派生数据存成全局单值会被多投影互相污染）。
    pub fn max_offset_for(&self, max_rows: usize) -> usize {
        self.total_lines().saturating_sub(max_rows)
    }

    /// 种子克隆：新端就位时复制 sink 0 的槽（内容 clone 一次可接受），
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

