// src/ui/mod.rs

pub mod buffer;
pub mod primitives;
pub mod renderer;
pub mod tree_view;

use crate::app::view::ViewContent; // 【新增】引入枚举
use crate::app::{Component, Engine};
use crate::layout::{BorderStyle, WindowRect};
use crossterm::style::Color;
use crossterm::{cursor, QueueableCommand};
use std::io::Write;
use unicode_width::UnicodeWidthStr;

use buffer::{Buffer, Cell};
use primitives::clip_rect_to_term;
use renderer::WindowRenderer;
use tree_view::draw_tree_window;

use std::cell::RefCell;

thread_local! {
    // 【2a 步骤 2】STREE_DUMP_FRAMES 帧落盘状态；只在主线程渲染（前台/daemon 循环），无需加锁
    static FRAME_DUMP: RefCell<FrameDump> = RefCell::new(FrameDump::new());
}

/// 【Phase3】`STREE_DISABLE_VIEW_CACHE=1` 关闭视图渲染缓存（回归排障的安全阀）。
static VIEW_CACHE_DISABLED: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
fn view_cache_disabled() -> bool {
    *VIEW_CACHE_DISABLED.get_or_init(|| {
        std::env::var("STREE_DISABLE_VIEW_CACHE")
            .map(|v| v == "1" || v.eq_ignore_ascii_case("true"))
            .unwrap_or(false)
    })
}

/// 【Phase3】视图渲染缓存条目：键指纹 + 内容区 cell 块（相对坐标，窗格移动不失效）。
/// 只缓存 Text 内容（静态预览是热点；流式每帧都变，缓存只徒增回读开销）。
pub struct ViewCacheEntry {
    pub key: u64,
    pub cells: Vec<Cell>,
}

// 【2a 步骤 4b】渲染 sink 接口（CODE_MAP §3-S0 收口）：render_all 只认 trait 不认具体类型。
// v1 唯一实现 BasicSink：前台 stdout 与 daemon 单投影共用一份。
// Phase 2 多投影时由 attach 侧另出实现，diff 基准 / 尺寸 / 发送状态随投影各持一份。
// 【S5】prev_rects（上次渲染矩形集）随 sink：per-sink 渲染比对真相；Engine 只留 needs_relayout。
// 终端能力（256color 等）v1 无对应状态，未迁入 —— Phase 2 StyleEngine 参数化时再议。
pub trait RenderSink {
    /// 本 sink 的输出尺寸（前台 = 终端实时值，每 tick 更新；daemon = 投影上报值）
    fn term_size(&self) -> TermSize;
    fn set_term_size(&mut self, size: TermSize);
    /// 双缓冲工作面（本次帧先画在这里，diff 后换入 last_sent 槽）
    fn take_curr_buffer(&mut self) -> Option<Buffer>;
    fn give_curr_buffer(&mut self, buf: Option<Buffer>);
    /// diff 基准：上次真正发出去的文本层。v1 渲染与发送同步相邻执行，
    /// 更新点暂留渲染尾（与"上次渲染的"恒等）；引入发送队列后改到"发送成功后"更新，
    /// 那才是语义真正分叉的点。
    fn last_sent_mut(&mut self) -> &mut Option<Buffer>;
    /// 光标位置槽：WindowRenderer 写（render_input_comp），帧尾读（MoveTo）
    fn clear_cursor(&mut self);
    fn cursor_slot(&mut self) -> &mut Option<(u16, u16)>;
    fn cursor_pos(&self) -> Option<(u16, u16)>;
    /// 上帧 payload 是否带光标 Show（attach 空转帧过滤用；4b 起随 sink，不再驻留 attach）
    fn last_sent_show(&self) -> bool;
    fn set_last_sent_show(&mut self, show: bool);
    /// 【S5】per-sink 渲染比对：上次渲染用的矩形集。空 = 本 sink 从未渲染过。
    /// 原 Engine.prev_rects 的"渲染比对"身份迁入（"布局真相/脏标记"归 Engine.needs_relayout）。
    fn prev_rects_is_empty(&self) -> bool;
    fn set_prev_rects(&mut self, rects: std::collections::HashMap<String, WindowRect>);
    /// 【S6】sink 稳定标识：per-sink 演示态（Engine.sink_view_states）的 key。
    /// v1 两循环都用 BasicSink::default()，id 恒 0；Phase 2 多投影每客户端起独立 id。
    fn sink_id(&self) -> u64;
    /// 【Phase3】视图渲染缓存存取（缓存归 sink：内容/滚动/焦点都随端，属渲染态）。
    fn view_cache_get(&self, name: &str) -> Option<&ViewCacheEntry>;
    fn view_cache_put(&mut self, name: &str, entry: ViewCacheEntry);
}

#[derive(Default)]
pub struct BasicSink {
    last_sent: Option<Buffer>, // diff 基准（原 PREV_BUFFER 槽位，语义见 trait 文档）
    curr_buffer: Option<Buffer>, // 工作缓冲（原 CURR_BUFFER）
    cursor_pos: Option<(u16, u16)>, // 原 CURSOR_POS
    term_size: TermSize,       // 原 RenderCtx.term_size（4b 迁入；默认 0x0，两循环首帧前必 set）
    last_sent_show: bool,      // 原 AttachServer.last_sent_show（4b 迁入）
    prev_rects: std::collections::HashMap<String, WindowRect>, // 【S5】上次渲染矩形集（原 Engine.prev_rects 渲染比对身份迁入）
    sink_id: u64, // 【S6】per-sink 演示态 key（Default = 0）
    view_cache: std::collections::HashMap<String, ViewCacheEntry>, // 【Phase3】视图渲染缓存（Default 空 map）
}

impl RenderSink for BasicSink {
    fn term_size(&self) -> TermSize {
        self.term_size
    }
    fn set_term_size(&mut self, size: TermSize) {
        self.term_size = size;
    }
    fn take_curr_buffer(&mut self) -> Option<Buffer> {
        self.curr_buffer.take()
    }
    fn give_curr_buffer(&mut self, buf: Option<Buffer>) {
        self.curr_buffer = buf;
    }
    fn last_sent_mut(&mut self) -> &mut Option<Buffer> {
        &mut self.last_sent
    }
    fn clear_cursor(&mut self) {
        self.cursor_pos = None;
    }
    fn cursor_slot(&mut self) -> &mut Option<(u16, u16)> {
        &mut self.cursor_pos
    }
    fn cursor_pos(&self) -> Option<(u16, u16)> {
        self.cursor_pos
    }
    fn last_sent_show(&self) -> bool {
        self.last_sent_show
    }
    fn set_last_sent_show(&mut self, show: bool) {
        self.last_sent_show = show;
    }
    fn prev_rects_is_empty(&self) -> bool {
        self.prev_rects.is_empty()
    }
    fn set_prev_rects(&mut self, rects: std::collections::HashMap<String, WindowRect>) {
        self.prev_rects = rects;
    }
    fn sink_id(&self) -> u64 {
        self.sink_id
    }
    fn view_cache_get(&self, name: &str) -> Option<&ViewCacheEntry> {
        self.view_cache.get(name)
    }
    fn view_cache_put(&mut self, name: &str, entry: ViewCacheEntry) {
        self.view_cache.insert(name.to_string(), entry);
    }
}

impl BasicSink {
    /// 【P1】多投影构造：前台与首投影仍可用 `default()`（id=0，兼容 v1 单投影字节流）；
    /// 其余 attach 会话用 with_sink_id(id) 起独立 id —— per-sink 演示态/渲染基准互不污染。
    pub fn with_sink_id(id: u64) -> Self {
        Self {
            sink_id: id,
            ..Default::default()
        }
    }
}

#[derive(Debug, Clone, Copy, Default)]
pub struct TermSize {
    pub columns: u16,
    pub rows: u16,
}

#[derive(Debug)]
pub struct RenderCtx<'a> {
    pub engine: &'a mut Engine,
    pub style_engine: &'a crate::style::StyleEngine,
    // 【2a 步骤 4b】term_size 迁入 RenderSink（尺寸是每投影状态，不再挂在全局 ctx 上）
}

#[derive(Debug, Clone, Copy)]
pub struct TextStyle {
    pub fg: Color,
    pub bg: Option<Color>,
    pub bold: bool,
}

impl Default for TextStyle {
    fn default() -> Self {
        Self {
            fg: Color::Reset,
            bg: None,
            bold: false,
        }
    }
}

pub fn render_all<W: Write>(
    ctx: &mut RenderCtx,
    sink: &mut dyn RenderSink,
    all_rects: &[(WindowRect, String, BorderStyle, usize)],
    out: &mut W,
) -> std::io::Result<()> {
    // 【S6】声明本帧活动投影（原 impl 内逻辑前置：【P10】水合必须在 active_sink 就位后进行）
    ctx.engine.sinks.active = sink.sink_id();

    // 【P10】per-sink 视图内容水合：本端槽 ↔ 共享草稿字段零拷贝 swap —— 渲染管线照旧
    // 读写 ViewState.content/graphic_dirty/needs_graphic_clear，帧尾换回本端槽。
    // 本端缺槽时 hydrate 已懒种子（复制前台槽）。渲染体带 ? 提前返回也必须换回 →
    // 拆 render_all_impl 包裹，换回无条件执行。
    let mut view_scratch = ctx.engine.hydrate_view_scratch();
    for (name, comp) in ctx.engine.components.iter_mut() {
        if let Component::View(v) = comp {
            if let Some(s) = view_scratch.get_mut(name) {
                std::mem::swap(&mut v.content, &mut s.content);
                std::mem::swap(&mut v.graphic_dirty, &mut s.graphic_dirty);
                std::mem::swap(&mut v.needs_graphic_clear, &mut s.needs_graphic_clear);
                std::mem::swap(&mut v.last_graphic_proto, &mut s.last_graphic_proto);
            }
        }
    }
    let r = render_all_impl(ctx, sink, all_rects, out);
    for (name, comp) in ctx.engine.components.iter_mut() {
        if let Component::View(v) = comp {
            if let Some(s) = view_scratch.get_mut(name) {
                std::mem::swap(&mut v.content, &mut s.content);
                std::mem::swap(&mut v.graphic_dirty, &mut s.graphic_dirty);
                std::mem::swap(&mut v.needs_graphic_clear, &mut s.needs_graphic_clear);
                std::mem::swap(&mut v.last_graphic_proto, &mut s.last_graphic_proto);
            }
        }
    }
    ctx.engine.stash_view_scratch(view_scratch);
    r
}

fn render_all_impl<W: Write>(
    ctx: &mut RenderCtx,
    sink: &mut dyn RenderSink,
    all_rects: &[(WindowRect, String, BorderStyle, usize)],
    out: &mut W,
) -> std::io::Result<()> {
    let sink_size = sink.term_size();
    let term_width = sink_size.columns as usize;
    let term_height = sink_size.rows as usize;

    // 【S6】声明本帧活动投影：per-sink 演示态（滚动/矩形）随 sink.sink_id 走。
    // v1 单 sink id=0；Phase 2 多投影逐 sink 调 render_all 时天然 per-projection。
    // 【P10】已在包裹层赋值（水合依赖），此处保留为幂等声明。
    ctx.engine.sinks.active = sink.sink_id();

    // 【S5】force_full 两个来源：Engine.needs_relayout（布局真相/脏标记，原 prev_rects.clear() 语义）
    // 或本 sink 从未渲染过（per-sink prev_rects 为空，原"首帧 prev_rects.is_empty"语义）。
    let force_full = ctx.engine.needs_relayout || sink.prev_rects_is_empty();
    if force_full {
        // ED2 按"当前 SGR 背景"填充整屏 (BCE)。上一帧 diff 的最后一格可能停在
        // selected_bg / error_bg 上，直接 Clear 会把整屏染成那个颜色，
        // 而下方 diff 会跳过"空格+默认色"的格子，染色永远无法自愈。
        // 必须先把 SGR 全复位，再清屏。
        out.queue(crossterm::style::SetAttribute(
            crossterm::style::Attribute::Reset,
        ))?;
        out.queue(crossterm::terminal::Clear(
            crossterm::terminal::ClearType::All,
        ))?;
        for comp in ctx.engine.components.values_mut() {
            if let Component::View(v) = comp {
                // 【修改】如果是 Graphic 且非空，则标记 dirty
                if matches!(v.content, ViewContent::Graphic(_)) {
                    v.graphic_dirty = true;
                }
            }
        }
    }

    sink.clear_cursor();

    let mut curr_buffer_opt = sink.take_curr_buffer();
    let mut curr_buffer = if curr_buffer_opt
        .as_ref()
        .map_or(true, |p| p.width != term_width || p.height != term_height)
    {
        Buffer::empty(term_width, term_height)
    } else {
        let mut buf = curr_buffer_opt.take().unwrap();
        buf.clear();
        buf
    };

    // 【修改】pending_graphics 的 content 字段改为 Vec<u8>
    let mut pending_graphics: Vec<(u16, u16, u16, u16, String, Vec<u8>)> = Vec::new();
    let mut pending_clears: Vec<(u16, u16, u16, u16, bool)> = Vec::new();

    let mut visible_rects: Vec<&(WindowRect, String, BorderStyle, usize)> = all_rects
        .iter()
        .filter(|r| ctx.engine.components.contains_key(&r.1))
        .collect();
    visible_rects.sort_by_key(|e| e.3);

    for (rect, name, border, _z_index) in visible_rects {
        let safe_rect = match clip_rect_to_term(rect, term_width as u16, term_height as u16) {
            Some(r) => r,
            None => continue,
        };

        let rendering_name = {
            let mut target_name = name.clone();
            for layer in ctx.engine.overlay_stack.iter().rev() {
                if layer.target == *name {
                    target_name = layer.source.clone();
                    break;
                }
            }
            target_name
        };

        // 【S6】per-sink 演示态在 components 可变借用前取好（滚动随投影，不随组件走）
        let sink_tree_v = ctx.engine.tree_v_scroll_of(&rendering_name);
        let sink_view_v = ctx.engine.view_scroll_of(&rendering_name);
        // 【P7】h_scroll 与焦点同样随投影（本地覆盖 || 全局）
        let sink_tree_h = ctx.engine.tree_h_scroll_of(&rendering_name);
        let sink_view_h = ctx.engine.view_h_scroll_of(&rendering_name);
        // 【P8】选中随投影（本端覆盖 || 全局组件字段）：渲染高亮行读本端生效选中
        let (sink_tree_sel, _) = ctx.engine.tree_selection_of(&rendering_name);

        // 【P7】焦点高亮读本端生效焦点（本地覆盖 || 全局）：双端各自聚焦互不抢框。
        // 必须在 components 可变借用之前取值 —— focused_view_of 是 &self 全引擎
        // 方法，与下方 get_mut 字段借用互斥（旧代码读 focus.current 字段可拆借，方法不行）。
        // 渲染期无事件上下文：本帧渲染的即前台端，sinks.active 就是本帧渲染端 sid。
        let is_focused = ctx
            .engine
            .focused_view_of(ctx.engine.sinks.active)
            .as_deref()
            == Some(name.as_str());

        let comp_opt = ctx.engine.components.get_mut(&rendering_name);

        let title_string = comp_opt.as_ref().map(|c| {
            if let Component::Tree(t) = c {
                t.title_override.clone().unwrap_or_else(|| name.clone())
            } else {
                name.clone()
            }
        });
        let title = title_string.as_deref();

        let border_chars = ctx.engine.border_chars.get(name).map(|s| s.as_str());
        let border_color = if is_focused {
            ctx.engine.ui_theme.border_focused
        } else {
            ctx.engine.ui_theme.border_unfocused
        };

        primitives::draw_border(
            &mut curr_buffer,
            &safe_rect,
            title,
            *border,
            border_color,
            border_chars,
        )?;
        let is_floating = *_z_index > 0;

        // 【Phase3】renderer 改按分支创建：View 走缓存路径，需要独占 sink 做缓存存取，
        // 不能与 renderer 对 sink.cursor_slot() 的借用共存；其余组件照旧。
        if let Some(comp) = comp_opt {
            match comp {
                Component::Tree(t) => {
                    let mut renderer = WindowRenderer::new(
                        &mut curr_buffer,
                        safe_rect,
                        *border,
                        is_floating,
                        sink.cursor_slot(),
                        8,
                    );
                    render_tree_comp(
                        &mut renderer,
                        t,
                        ctx.style_engine,
                        sink_tree_v.unwrap_or(0),
                        sink_tree_h.unwrap_or(0),
                        sink_tree_sel.as_deref(),
                        is_focused,
                        &ctx.engine.ui_theme,
                    )?;
                }
                Component::View(v) => {
                    render_view_cached(
                        sink,
                        &mut curr_buffer,
                        v,
                        safe_rect,
                        *border,
                        is_floating,
                        is_focused,
                        &rendering_name,
                        sink_view_v.unwrap_or(0),
                        sink_view_h.unwrap_or(0),
                        &mut pending_graphics,
                        &mut pending_clears,
                        &ctx.engine.ui_theme,
                    )?;
                }
                Component::StatusBar(s) => {
                    let mut renderer = WindowRenderer::new(
                        &mut curr_buffer,
                        safe_rect,
                        *border,
                        is_floating,
                        sink.cursor_slot(),
                        8,
                    );
                    render_statusbar_comp(&mut renderer, s, &ctx.engine.ui_theme)?;
                }
                Component::Input(i) => {
                    let mut renderer = WindowRenderer::new(
                        &mut curr_buffer,
                        safe_rect,
                        *border,
                        is_floating,
                        sink.cursor_slot(),
                        8,
                    );
                    render_input_comp(&mut renderer, i, &ctx.engine.ui_theme)?;
                }
            }
        }
    }

    if let Some(err) = &ctx.engine.last_error {
        let status_rect_opt = all_rects
            .iter()
            .find(|(_, n, _, _)| {
                matches!(ctx.engine.components.get(n), Some(Component::StatusBar(_)))
            })
            .map(|(r, _, _, _)| *r);
        if let Some(rect) = status_rect_opt {
            let safe_rect =
                clip_rect_to_term(&rect, term_width as u16, term_height as u16).unwrap_or(rect);
            let mut err_renderer = WindowRenderer::new(
                &mut curr_buffer,
                safe_rect,
                BorderStyle::None,
                true,
                sink.cursor_slot(),
                8,
            );
            err_renderer.clear_row(0)?;
            let err_text = format!(" ERR: {} ", err);
            let style = TextStyle {
                fg: ctx.engine.ui_theme.error_fg,
                bg: Some(ctx.engine.ui_theme.error_bg),
                ..Default::default()
            };
            err_renderer.print(0, 0, &err_text, style, 0)?;
        }
    }

    // 1. 先强制物理清除旧图片残留区域
    //clear_pending_graphics(out, &pending_clears)?;

    if pending_clears.iter().any(|c| c.4) {
        // kitty GTP 图像在独立图形层，空格擦不掉；在擦除前发删除信号。
        // 单窗格场景下 d=A（删全部）够用；多窗格时需改为按 ID 删。
        // BAD SMELL ! HERE is POLICY
        let _ = out.write_all(b"\x1b_Ga=d,d=A\x1b\\");
    }
    clear_pending_graphics(out, &pending_clears)?;

    // 2. 执行文本 Diff 刷新（【2a 步骤 4b】diff 基准 = sink.last_sent，即"上次真正发出去的"）
    if force_full
        || sink
            .last_sent_mut()
            .as_ref()
            .map_or(true, |p| p.width != term_width || p.height != term_height)
    {
        *sink.last_sent_mut() = Some(Buffer::empty(term_width, term_height));
    }

    let prev = sink.last_sent_mut().as_ref().unwrap();
    curr_buffer.diff_and_flush(prev, out)?;

    // 换入双缓冲：last_sent ← 本次帧，curr ← 旧 last_sent（下一帧 diff 的工作面）
    let old_sent = sink.last_sent_mut().replace(curr_buffer);
    sink.give_curr_buffer(old_sent);

    // 【2a 步骤 2】帧落盘：last_sent 此刻持有本次渲染的完整文本层（含 force_full 帧）。
    // 回归验收（PLAN Phase 2a）：重构前后各录一份，diff 必须为空。
    // 【P2 去交织】多投影下 N 端逐帧渲染会交织写入同一文件，回归 diff 无法对齐
    // → 只记录 sink 0（void 空转 / 首投影）的帧流；其余端渲染照常下发，只是不进落盘。
    if sink.sink_id() == 0 {
        FRAME_DUMP.with(|d| {
            d.borrow_mut()
                .record(sink.last_sent_mut().as_ref().unwrap())
        });
    }

    // 3. 统一绘制新图片（消费 pending_graphics，避免 clone）
    let recovered_content = draw_pending_graphics(out, &mut pending_graphics)?;

    // 4. 将内容放回视图，供下次全屏重绘使用
    for (view_name, content) in recovered_content {
        if let Some(Component::View(v)) = ctx.engine.components.get_mut(&view_name) {
            v.content = ViewContent::Graphic(content);
        }
    }

    if ctx.engine.has_active_input() {
        out.queue(cursor::Show)?;
        if let Some((x, y)) = sink.cursor_pos() {
            let _ = out.queue(cursor::MoveTo(x, y));
        }
    } else {
        out.queue(cursor::Hide)?;
    }

    // 【S5】渲染成功 → 回填 per-sink prev_rects（原 Engine.prev_rects 回填），并消费 relayout 旗标。
    // 位置在所有渲染输出之后：中途 Err 早退则旗标保持、sink 基准不更新，下一帧仍 force_full（与旧行为一致）。
    let mut rendered_rects = std::collections::HashMap::with_capacity(all_rects.len());
    for (r, n, _, _) in all_rects {
        rendered_rects.insert(n.clone(), *r);
    }
    sink.set_prev_rects(rendered_rects);
    ctx.engine.needs_relayout = false;
    ctx.engine.dirty_components.clear();

    out.flush()?;
    Ok(())
}

pub fn calc_scroll_offset(
    selected_idx: usize,
    visible_count: usize,
    max_rows: usize,
    current_offset: usize,
) -> usize {
    if visible_count <= max_rows {
        return 0;
    }
    let max_offset = visible_count - max_rows;
    if selected_idx < current_offset {
        selected_idx
    } else if selected_idx >= current_offset + max_rows {
        selected_idx - max_rows + 1
    } else {
        current_offset
    }
    .min(max_offset)
}

// ================= 组件渲染提取逻辑 =================

fn render_tree_comp(
    renderer: &mut WindowRenderer,
    t: &mut crate::app::TreeState,
    style_engine: &crate::style::StyleEngine,
    scroll_offset: usize,
    h_scroll: usize,
    selected_id: Option<&str>,
    is_focused: bool,
    ui_theme: &crate::style::UiTheme,
) -> std::io::Result<()> {
    let max_rows = renderer.content_height() as usize;
    // 【S3】渲染只读滚动：回写收口在导航期（event_handler 四条事件路径 + navigation 的
    // scroll_half_page）与主循环渲染前（Engine::recalc_all_tree_scrolls）。
    // 【S6】scroll_offset 由 render_all 按 per-sink 演示态传入（原读 t.v_scroll 字段）。
    // 【P7】h_scroll 同样由 render_all 按 per-sink 演示态传入（原读 t.h_scroll 字段）。
    // 【P8】selected_id 由 render_all 按 per-sink 生效选中传入（原读 t.selected_id 字段）。
    let drawn = draw_tree_window(
        renderer,
        t,
        style_engine,
        scroll_offset,
        h_scroll,
        selected_id,
        is_focused,
        ui_theme,
    )?;
    for i in drawn as u16..max_rows as u16 {
        renderer.clear_row(i)?;
    }
    Ok(())
}

fn render_view_comp(
    renderer: &mut WindowRenderer,
    v: &mut crate::app::ViewState,
    safe_rect: WindowRect,
    is_focused: bool,
    rendering_name: &str,
    scroll_offset: usize,
    h_scroll: usize,
    pending_graphics: &mut Vec<(u16, u16, u16, u16, String, Vec<u8>)>,
    pending_clears: &mut Vec<(u16, u16, u16, u16, bool)>,
    ui_theme: &crate::style::UiTheme,
) -> std::io::Result<()> {
    match &v.content {
        ViewContent::Graphic(_) => {
            if v.graphic_dirty {
                let offset_x = safe_rect.start_col + 1;
                let offset_y = safe_rect.start_row + 1;
                let img_w = renderer.content_width();
                let img_h = renderer.content_height();

                // 【核心优化】用 mem::take 移走内容，避免 4MB clone！
                // 渲染完毕后在函数末尾放回去
                if let ViewContent::Graphic(bytes) = std::mem::take(&mut v.content) {
                    pending_graphics.push((
                        offset_x,
                        offset_y,
                        img_w,
                        img_h,
                        rendering_name.to_string(),
                        bytes,
                    ));
                }
                v.graphic_dirty = false;
            }
        }
        ViewContent::Text(text) => {
            if v.needs_graphic_clear {
                let offset_x = safe_rect.start_col + 1;
                let offset_y = safe_rect.start_row + 1;
                let img_w = renderer.content_width();
                let img_h = renderer.content_height();
                let need_gtp = v.last_graphic_proto == Some(crate::app::view::GraphicProto::Kitty);
                pending_clears.push((offset_x, offset_y, img_w, img_h, need_gtp));
                v.needs_graphic_clear = false;
            }

            // 【S6】scroll_offset / 【P7】h_scroll 均由 render_all 按 per-sink 演示态传入
            // （原读 v.scroll_offset / v.h_scroll 字段）

            let lines: Vec<&str> = text.lines().collect();
            let max_rows = renderer.content_height() as usize;
            // 【S1】max_offset 不再存储，渲染用本窗口尺寸现算（多投影各算各的，互不污染）
            let actual_offset = scroll_offset.min(v.max_offset_for(max_rows));
            let color = if is_focused {
                ui_theme.view_focused
            } else {
                ui_theme.view_unfocused
            };
            let style = TextStyle {
                fg: color,
                ..Default::default()
            };
            for i in 0..max_rows {
                renderer.clear_row(i as u16)?;
                if let Some(line) = lines.get(i + actual_offset) {
                    renderer.print(0, i as u16, line, style, h_scroll)?;
                }
            }
        }
        ViewContent::Pixels { w, h, rgba } => {
            // 【Pixels】引擎光栅化：重采样 + 直写 cell，随后走现成 cell diff（增量白拿）。
            // 不需要 clear_row：像素铺满整个内容区，无残留。
            // 不需要 dirty 标：内容变 → cell 变 → diff 自然只发变化的格子。
            renderer.draw_pixels(*w, *h, rgba);
        }
        ViewContent::Empty => {
            // 空内容，只清理背景
            let max_rows = renderer.content_height() as usize;
            for i in 0..max_rows {
                renderer.clear_row(i as u16)?;
            }
        }
    }
    Ok(())
}

fn render_statusbar_comp(
    renderer: &mut WindowRenderer,
    s: &crate::app::StatusBarState,
    ui_theme: &crate::style::UiTheme,
) -> std::io::Result<()> {
    let max_rows = renderer.content_height() as u16;
    for i in 0..max_rows {
        renderer.clear_row(i)?;
    }
    let style = TextStyle {
        fg: ui_theme.statusbar_fg,
        ..Default::default()
    };
    renderer.print(0, 0, &s.current_text, style, 0)?;
    Ok(())
}

fn render_input_comp(
    renderer: &mut WindowRenderer,
    i: &crate::app::InputState,
    ui_theme: &crate::style::UiTheme,
) -> std::io::Result<()> {
    let max_rows = renderer.content_height() as u16;
    for r in 0..max_rows {
        renderer.clear_row(r)?;
    }

    let prefix_style = TextStyle {
        fg: ui_theme.input_prefix,
        ..Default::default()
    };
    renderer.print(0, 0, &i.prefix, prefix_style, 0)?;
    let prefix_w = UnicodeWidthStr::width(i.prefix.as_str()) as u16;
    let buffer_style = TextStyle {
        fg: ui_theme.input_buffer,
        ..Default::default()
    };
    renderer.print(prefix_w, 0, &i.buffer, buffer_style, 0)?;
    renderer.show_cursor(prefix_w + i.cursor as u16, 0)?;
    Ok(())
}

// ================= 【Phase3】视图渲染缓存 =================

/// 【Phase3】View 渲染的缓存包裹：
/// - 只缓存 Text。静态预览是重解析热点（空闲帧每帧白烧 SGR 解析）；流式内容每帧都变，
///   缓存永不命中还徒增回读，故 Pixels/Graphic/Empty 一律直渲不缓存。
/// - 命中 → 把上次渲染好的内容区 cell 直接 blit 进当前 buffer（零解析）；
///   未命中 → 正常渲染，再回读内容区存入缓存。
/// - 键 = (内容哈希, 内容宽高, v/h 滚动, tab宽, 焦点, 是否浮层)。任一变化即失效。
/// - 缓存存相对坐标：窗格移动（内容/尺寸不变）不失效。
/// - View 不占光标，用本地占位 cursor 槽建 renderer，避免与缓存对 sink 的借用冲突。
fn render_view_cached(
    sink: &mut dyn RenderSink,
    buffer: &mut Buffer,
    v: &mut crate::app::ViewState,
    safe_rect: WindowRect,
    border: BorderStyle,
    is_floating: bool,
    is_focused: bool,
    name: &str,
    scroll_v: usize,
    scroll_h: usize,
    pending_graphics: &mut Vec<(u16, u16, u16, u16, String, Vec<u8>)>,
    pending_clears: &mut Vec<(u16, u16, u16, u16, bool)>,
    ui_theme: &crate::style::UiTheme,
) -> std::io::Result<()> {
    let (offset_x, offset_y, oh_x, oh_y) = match border {
        BorderStyle::Box => (1u16, 1u16, 2u16, 2u16),
        BorderStyle::Line => (0u16, 1u16, 0u16, 1u16),
        BorderStyle::None => (0u16, 0u16, 0u16, 0u16),
    };
    let content_w = safe_rect.width.saturating_sub(oh_x);
    let content_h = safe_rect.height.saturating_sub(oh_y);
    let base_x = safe_rect.start_col + offset_x;
    let base_y = safe_rect.start_row + offset_y;

    let cacheable = !view_cache_disabled()
        && matches!(v.content, ViewContent::Text(_))
        && !v.needs_graphic_clear;

    if cacheable {
        let key = view_cache_key(
            v,
            content_w,
            content_h,
            scroll_v,
            scroll_h,
            is_focused,
            is_floating,
        );
        let expected = content_w as usize * content_h as usize;
        let hit = match sink.view_cache_get(name) {
            Some(entry) if entry.key == key && entry.cells.len() == expected => {
                blit_cells(buffer, base_x, base_y, content_w, content_h, &entry.cells);
                true
            }
            _ => false,
        };
        if hit {
            return Ok(());
        }

        // 未命中：正常渲染，随后回读存缓存
        let mut dummy_cursor: Option<(u16, u16)> = None;
        let mut renderer = WindowRenderer::new(
            &mut *buffer,
            safe_rect,
            border,
            is_floating,
            &mut dummy_cursor,
            v.tab_width,
        );
        render_view_comp(
            &mut renderer,
            v,
            safe_rect,
            is_focused,
            name,
            scroll_v,
            scroll_h,
            pending_graphics,
            pending_clears,
            ui_theme,
        )?;
        drop(renderer);
        let cells = read_cells(buffer, base_x, base_y, content_w, content_h);
        sink.view_cache_put(name, ViewCacheEntry { key, cells });
        return Ok(());
    }

    // 不可缓存（Graphic / Empty / Pixels / 待清图形残留）：直渲
    let mut dummy_cursor: Option<(u16, u16)> = None;
    let mut renderer = WindowRenderer::new(
        &mut *buffer,
        safe_rect,
        border,
        is_floating,
        &mut dummy_cursor,
        v.tab_width,
    );
    render_view_comp(
        &mut renderer,
        v,
        safe_rect,
        is_focused,
        name,
        scroll_v,
        scroll_h,
        pending_graphics,
        pending_clears,
        ui_theme,
    )?;
    Ok(())
}

/// 【Phase3】缓存键：内容 FNV-1a 哈希 + 尺寸/滚动/tab/焦点/浮层 混入。
/// 用哈希不用版本号：哈希自维护，版本号要在每个内容写入点手动 bump，漏一个就串帧。
fn view_cache_key(
    v: &crate::app::ViewState,
    cw: u16,
    ch: u16,
    scroll_v: usize,
    scroll_h: usize,
    focused: bool,
    floating: bool,
) -> u64 {
    let mut h: u64 = 0xcbf29ce484222325;
    if let ViewContent::Text(t) = &v.content {
        for b in t.as_bytes() {
            h ^= *b as u64;
            h = h.wrapping_mul(0x100000001b3);
        }
    }
    for x in [
        cw as u64,
        ch as u64,
        scroll_v as u64,
        scroll_h as u64,
        v.tab_width as u64,
        focused as u64,
        floating as u64,
    ] {
        h ^= x;
        h = h.wrapping_mul(0x100000001b3);
        h ^= 0xff;
        h = h.wrapping_mul(0x100000001b3);
    }
    h
}

/// 【Phase3】把缓存的相对坐标 cell 块写回 buffer（直写；区域本身渲染时已自洽，无需宽字符降级）。
fn blit_cells(buffer: &mut Buffer, base_x: u16, base_y: u16, w: u16, h: u16, cells: &[Cell]) {
    for cy in 0..h as usize {
        for cx in 0..w as usize {
            let idx = cy * w as usize + cx;
            if idx >= cells.len() {
                return;
            }
            let bx = base_x as usize + cx;
            let by = base_y as usize + cy;
            if bx < buffer.width && by < buffer.height {
                buffer.cells[by * buffer.width + bx] = cells[idx];
            }
        }
    }
}

/// 【Phase3】回读内容区 cell（未命中渲染后存缓存用）。
fn read_cells(buffer: &Buffer, base_x: u16, base_y: u16, w: u16, h: u16) -> Vec<Cell> {
    let mut cells = Vec::with_capacity(w as usize * h as usize);
    for cy in 0..h as usize {
        for cx in 0..w as usize {
            let bx = base_x as usize + cx;
            let by = base_y as usize + cy;
            cells.push(if bx < buffer.width && by < buffer.height {
                buffer.cells[by * buffer.width + bx]
            } else {
                Cell::default()
            });
        }
    }
    cells
}

// ================= 图形渲染提取逻辑 =================

fn clear_pending_graphics<W: Write>(
    out: &mut W,
    pending_clears: &[(u16, u16, u16, u16, bool)],
) -> std::io::Result<()> {
    let mut space_buf: Vec<u8> = Vec::new();
    for (offset_x, offset_y, img_w, img_h, _need_gtp) in pending_clears {
        let _ = out.write_all(b"\x1b[0m");
        if space_buf.len() < *img_w as usize {
            space_buf.resize(*img_w as usize, b' ');
        }
        let spaces = &space_buf[..*img_w as usize];
        for i in 0..*img_h {
            let _ = out.queue(crossterm::cursor::MoveTo(*offset_x, *offset_y + i as u16));
            let _ = out.write_all(spaces);
        }
    }
    Ok(())
}

fn draw_pending_graphics<W: Write>(
    out: &mut W,
    pending_graphics: &mut Vec<(u16, u16, u16, u16, String, Vec<u8>)>,
) -> std::io::Result<Vec<(String, Vec<u8>)>> {
    let mut space_buf: Vec<u8> = Vec::new();
    let mut recovered_content: Vec<(String, Vec<u8>)> = Vec::new();

    for (offset_x, offset_y, img_w, img_h, view_name, content) in pending_graphics.drain(..) {
        let _ = out.write_all(b"\x1b[0m");

        // 【恢复擦除逻辑】画图前必须用空格擦除背景，防止旧图片残影！
        if space_buf.len() < img_w as usize {
            space_buf.resize(img_w as usize, b' ');
        }
        let spaces = &space_buf[..img_w as usize];
        for i in 0..img_h {
            let _ = out.queue(crossterm::cursor::MoveTo(offset_x, offset_y + i as u16));
            let _ = out.write_all(spaces);
        }

        let _ = out.queue(crossterm::cursor::MoveTo(offset_x, offset_y));

        let _ = out.write_all(&content);
        // 【修复】无条件追加 ST + SGR reset。
        // 条件判断在 4MB 截断场景下可能漏掉终止符 → DCS 泄漏污染终端。
        // 多余的 ST 终端会忽略，缺失的 ST 会导致串屏。
        let _ = out.write_all(b"\x1b\\\x1b[0m");

        recovered_content.push((view_name, content));
    }

    Ok(recovered_content)
}

// ================= 2a 步骤 2：STREE_DUMP_FRAMES 帧落盘 =================

/// `STREE_DUMP_FRAMES=<file>`：把每帧渲染后的文本层（cell 符号流）落盘，供重构回归用。
/// 设计约定（PLAN Phase 2a / CODE_MAP §3-S0）：
/// - 只记录 cell.symbol，忽略 SGR 样式 —— 输出确定，与终端时序无关；
/// - 内容与上一帧相同的空转 tick 不重复记录（对 16ms sleep 的计时抖动不敏感，diff 才可比）；
/// - 打开/写入失败只警告一次并自动停用，绝不影响渲染主路径；
/// - 帧号只统计被记录（内容有变化）的帧，前后构建逐帧对齐。
struct FrameDump {
    writer: Option<std::io::BufWriter<std::fs::File>>,
    last_frame: String,
    frame_no: u64,
}

impl FrameDump {
    fn new() -> Self {
        let writer = std::env::var("STREE_DUMP_FRAMES")
            .ok()
            .filter(|p| !p.trim().is_empty())
            .and_then(|p| match std::fs::File::create(p.trim()) {
                Ok(f) => Some(std::io::BufWriter::new(f)),
                Err(e) => {
                    eprintln!(
                        "[stree-dump] STREE_DUMP_FRAMES='{}' 打开失败：{}（帧落盘停用）",
                        p.trim(),
                        e
                    );
                    None
                }
            });
        Self {
            writer,
            last_frame: String::new(),
            frame_no: 0,
        }
    }

    fn record(&mut self, buf: &Buffer) {
        let Some(w) = self.writer.as_mut() else {
            return;
        };

        // 只拼正文（不含帧号）用于与上一帧比较：相同 = 空转 tick，跳过
        let mut body = String::with_capacity(buf.height * (buf.width + 1));
        for y in 0..buf.height {
            let row = &buf.cells[y * buf.width..(y + 1) * buf.width];
            for c in row {
                body.push(c.symbol);
            }
            body.push('\n');
        }
        if body == self.last_frame {
            return;
        }
        self.last_frame = body;

        self.frame_no += 1;
        let header = format!(
            "=== frame {} ({}x{}) ===\n",
            self.frame_no, buf.width, buf.height
        );
        let result = w
            .write_all(header.as_bytes())
            .and_then(|()| w.write_all(self.last_frame.as_bytes()))
            .and_then(|()| w.flush());
        if let Err(e) = result {
            eprintln!("[stree-dump] 帧落盘写入失败：{}（停用）", e);
            self.writer = None;
        }
    }
}
