// src/app/view.rs

#[derive(Debug, Clone, PartialEq)]
pub enum ViewContent {
    Empty,
    Text(String),
    Graphic(Vec<u8>),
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
    pub scroll_offset: usize,
    pub cached_entity_id: Option<String>,
    pub rect_width: u16,
    pub rect_height: u16,
    pub h_scroll: usize,
    pub is_loading: bool,
    pub no_hover: bool,
    pub no_focus: bool,
    pub graphic_dirty: bool,
    pub needs_graphic_clear: bool,

    // 【修改】统一使用 PID (u32) 方案，干净利落
    pub child_pid: std::sync::Arc<std::sync::Mutex<Option<u32>>>,
    pub keymap: String,
}

impl ViewState {
    /// 【S1】总行数按内容现算（Text 按行计，Graphic/Empty 按 1 行）。
    /// 口径与旧 update_view_rects 的行数计算一致。
    pub fn total_lines(&self) -> usize {
        match &self.content {
            ViewContent::Text(text) => text.lines().count(),
            _ => 1,
        }
    }

    /// 【S1】max_offset 不再存储（派生数据存成全局单值，多投影互相污染），
    /// 改为按调用点的尺寸真相现算。max_rows 来源约定：
    /// - 渲染期：renderer.content_height()（裁剪后的窗口内容行数）
    /// - 布局期（update_view_rects / metrics）：all_rects 的 content_size 或存的 rect_height
    /// - 导航期：存的 rect_height（update_view_rects 每帧维护，与旧 max_offset 同源同值）
    pub fn max_offset_for(&self, max_rows: usize) -> usize {
        self.total_lines().saturating_sub(max_rows)
    }
}
