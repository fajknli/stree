// src/ui/renderer.rs

use super::buffer::Buffer;
use super::TextStyle;
use crate::layout::{BorderStyle, WindowRect};
use crossterm::style::Color;
use unicode_width::UnicodeWidthChar;

pub struct WindowRenderer<'a> {
    buffer: &'a mut Buffer,
    rect: WindowRect,
    offset_x: u16,
    offset_y: u16,
    content_w: u16,
    content_h: u16,
    clear_bg: bool,                         // 【新增】强制清空背景标志
    cursor_pos: &'a mut Option<(u16, u16)>, // 【2a 步骤 4a】写调用方 sink，替代 CURSOR_POS 单例
    tab_width: usize,
}

impl<'a> WindowRenderer<'a> {
    pub fn new(
        buffer: &'a mut Buffer,
        rect: WindowRect,
        border: BorderStyle,
        clear_bg: bool,
        cursor_pos: &'a mut Option<(u16, u16)>,
        tab_width: usize,
    ) -> Self {
        let (offset_x, offset_y, oh_x, oh_y) = match border {
            BorderStyle::Box => (1, 1, 2, 2),
            BorderStyle::Line => (0, 1, 0, 1),
            BorderStyle::None => (0, 0, 0, 0),
        };
        Self {
            buffer,
            rect,
            offset_x,
            offset_y,
            content_w: rect.width.saturating_sub(oh_x),
            content_h: rect.height.saturating_sub(oh_y),
            clear_bg,
            cursor_pos,
            tab_width: tab_width.max(1),
        }
    }

    pub fn content_width(&self) -> u16 {
        self.content_w
    }
    pub fn content_height(&self) -> u16 {
        self.content_h
    }
    /// 【tabwidth】View 分支渲染前按需覆盖 Tab 展开宽度（默认 8）
    pub fn set_tab_width(&mut self, w: usize) {
        self.tab_width = w.max(1);
    }

    pub fn print(
        &mut self,
        x: u16,
        y: u16,
        text: &str,
        style: TextStyle,
        h_offset: usize,
    ) -> std::io::Result<()> {
        if y >= self.content_h {
            return Ok(());
        }
        let real_x = self.rect.start_col + self.offset_x + x;
        let real_y = self.rect.start_row + self.offset_y + y;
        let max_w = self.content_w.saturating_sub(x);
        if max_w == 0 {
            return Ok(());
        }

        // 【修复】如果是浮动窗口（clear_bg=true）或指定了背景色，必须用空格铺满背景，防止底层透出！
        if self.clear_bg || style.bg.is_some() {
            for i in 0..max_w {
                self.buffer.set_cell(
                    (real_x + i) as usize,
                    real_y as usize,
                    ' ',
                    style.fg,
                    style.bg,
                    style.bold,
                );
            }
        }

        self.draw_clipped_text(real_x, real_y, text, max_w, style, h_offset)
    }

    pub fn clear_row(&mut self, y: u16) -> std::io::Result<()> {
        if y >= self.content_h {
            return Ok(());
        }
        let real_x = self.rect.start_col + self.offset_x;
        let real_y = self.rect.start_row + self.offset_y + y;
        for i in 0..self.content_w {
            self.buffer.set_cell(
                (real_x + i) as usize,
                real_y as usize,
                ' ',
                Color::Reset,
                None,
                false,
            );
        }
        Ok(())
    }

    pub fn show_cursor(&mut self, x: u16, y: u16) -> std::io::Result<()> {
        if y >= self.content_h {
            return Ok(());
        }
        let real_x = self.rect.start_col + self.offset_x + x;
        let real_y = self.rect.start_row + self.offset_y + y;
        *self.cursor_pos = Some((real_x, real_y));
        Ok(())
    }

    /// 【Pixels】把 sw×sh 的 RGBA 帧最近邻重采样到本窗格，每格两像素写成 '▀'
    /// （fg=上半，bg=下半）。直写 buffer.set_cell，**绕过 print()** ——
    /// print 在 bg.is_some() 时会对整行铺背景，逐格调用了 800 次就铺 800 遍。
    /// 几何自适应在此发生：producer 分辨率固定，窗格多大都能填满，resize 无感。
    pub fn draw_pixels(&mut self, sw: u16, sh: u16, rgba: &[u8]) {
        let cw = self.content_w;
        let ch = self.content_h;
        if sw == 0 || sh == 0 || cw == 0 || ch == 0 {
            return;
        }
        let need = sw as usize * sh as usize * 4;
        if rgba.len() < need {
            return;
        } // 畸形帧防御：宁可不画，不越界

        let base_x = self.rect.start_col + self.offset_x;
        let base_y = self.rect.start_row + self.offset_y;
        let px_rows = ch as u32 * 2; // 目标像素行数 = 格行数 × 2

        // 采样闭包：最近邻，u32 中间量防溢出
        let sample = |px: u32, py: u32| -> Color {
            let sx = (px * sw as u32 / cw as u32).min(sw as u32 - 1);
            let sy = (py * sh as u32 / px_rows).min(sh as u32 - 1);
            let i = (sy as usize * sw as usize + sx as usize) * 4;
            Color::Rgb {
                r: rgba[i],
                g: rgba[i + 1],
                b: rgba[i + 2],
            }
        };

        for cy in 0..ch {
            for cx in 0..cw {
                let top = sample(cx as u32, (cy as u32) * 2);
                let bot = sample(cx as u32, (cy as u32) * 2 + 1);
                self.buffer.set_cell(
                    (base_x + cx) as usize,
                    (base_y + cy) as usize,
                    '▀',
                    top,
                    Some(bot),
                    false,
                );
            }
        }
    }

    fn draw_clipped_text(
        &mut self,
        start_col: u16,
        row: u16,
        text: &str,
        max_width: u16,
        base_style: TextStyle,
        h_offset: usize,
    ) -> std::io::Result<()> {
        if max_width == 0 {
            return Ok(());
        }
        let max_w = max_width as usize;
        let limit = max_w.saturating_sub(1); // 预留 1 列给 '~'

        let mut current_fg = base_style.fg;
        let mut current_bg = base_style.bg;
        let mut current_bold = base_style.bold;

        // 【新增】左侧截断指示符 '<'
        let has_left_trunc = h_offset > 0 && max_w > 2;
        let mut current_w = if has_left_trunc {
            self.buffer.set_cell(
                start_col as usize,
                row as usize,
                '<',
                current_fg,
                current_bg,
                current_bold,
            );
            1 // 文本从第 1 列开始画，跳过第 0 列的 '<'
        } else {
            0
        };

        let mut skipped_w = 0;

        let mut chars = text.char_indices().peekable();
        while let Some((_, c)) = chars.next() {
            if c == '\x1b' {
                // 【Phase2 SGR 白名单】ESC 分流：
                // - CSI `[`：仅终止符 'm'（SGR）应用样式，其余（光标/清屏）整段吞掉
                // - OSC `]` / APC `_` / DCS `P` / PM `^`：吞到 BEL/ST，绝不进画布
                // - 其余两字节/字符集转义：吞掉定长部分
                // 旧实现只认 `[`，非 CSI 转义的尾巴会泄漏成可见字符。
                match chars.peek() {
                    Some(&(_, '[')) => {
                        chars.next(); // consume '['
                        let (final_byte, fg, bg, bold) = Self::parse_csi(
                            &mut chars,
                            base_style,
                            TextStyle {
                                fg: current_fg,
                                bg: current_bg,
                                bold: current_bold,
                            },
                        );
                        if final_byte == 'm' {
                            current_fg = fg;
                            current_bg = bg;
                            current_bold = bold;
                        }
                    }
                    Some(&(_, ']')) | Some(&(_, '_')) | Some(&(_, 'P')) | Some(&(_, '^')) => {
                        chars.next();
                        Self::skip_string_sequence(&mut chars);
                    }
                    _ => {
                        Self::skip_two_byte_escape(&mut chars);
                    }
                }
            } else if c == '\t' {
                let tw = self.tab_width;
                let pad = tw - (current_w % tw);
                for _ in 0..pad {
                    if current_w + 1 > limit {
                        self.buffer.set_cell(
                            (start_col + limit as u16) as usize,
                            row as usize,
                            '~',
                            current_fg,
                            current_bg,
                            current_bold,
                        );
                        break;
                    }
                    self.buffer.set_cell(
                        (start_col + current_w as u16) as usize,
                        row as usize,
                        ' ',
                        current_fg,
                        current_bg,
                        current_bold,
                    );
                    current_w += 1;
                }
            } else {
                let cw = c.width().unwrap_or(0);
                if cw == 0 {
                    continue;
                }

                if skipped_w < h_offset {
                    skipped_w += cw;
                    continue;
                }

                // 截断逻辑：严格预留 1 列给 '~'
                if current_w + cw > limit {
                    if current_w <= limit {
                        self.buffer.set_cell(
                            (start_col + limit as u16) as usize,
                            row as usize,
                            '~',
                            current_fg,
                            current_bg,
                            current_bold,
                        );
                    }
                    break;
                }

                self.buffer.set_cell(
                    (start_col + current_w as u16) as usize,
                    row as usize,
                    c,
                    current_fg,
                    current_bg,
                    current_bold,
                );

                // 处理宽字符（如中文）：如果字符宽度为2，必须在下一列填入空格占位
                if cw == 2 {
                    let next_x = (start_col + current_w as u16 + 1) as usize;
                    self.buffer.set_cell(
                        next_x,
                        row as usize,
                        ' ',
                        current_fg,
                        current_bg,
                        current_bold,
                    );
                }

                current_w += cw;
            }
        }
        Ok(())
    }

    /// 【Phase2】CSI 序列解析：消费参数直到终止字节，返回 (终止字节, 样式)。
    /// 终止符 'm' = SGR（调用方应用样式）；其余（'A'..'Z' 光标/清屏类）整段吞掉、
    /// 样式原样返回 —— 旧实现会把 \x1b[1;20H 的参数误当 SGR 设样式。
    /// 样式在 start 上累积；0/39/49 复位仍回 base。
    fn parse_csi(
        chars: &mut std::iter::Peekable<std::str::CharIndices<'_>>,
        base_style: TextStyle,
        start: TextStyle,
    ) -> (char, Color, Option<Color>, bool) {
        let mut current_fg = start.fg;
        let mut current_bg = start.bg;
        let mut current_bold = start.bold;

        let mut params: Vec<u32> = Vec::with_capacity(8);
        let mut current_num: u32 = 0;
        let mut has_num = false;
        let mut final_byte: Option<char> = None;

        while let Some(&(_, c_inner)) = chars.peek() {
            chars.next();
            if c_inner.is_ascii_alphabetic() {
                final_byte = Some(c_inner);
                break;
            }
            if c_inner == ';' {
                if has_num {
                    params.push(current_num);
                    current_num = 0;
                    has_num = false;
                }
            } else if let Some(d) = c_inner.to_digit(10) {
                current_num = current_num * 10 + d;
                has_num = true;
            }
            // 中间字节（':' ' ' '!' 等）合法但无参数意义，忽略
        }

        // 截断序列（到行尾没见到终止符）按 SGR 兜底，保持旧行为不丢样式
        let final_byte = final_byte.unwrap_or('m');
        if final_byte != 'm' {
            return (final_byte, start.fg, start.bg, start.bold); // 非 SGR：吞掉，无样式副作用
        }

        if has_num {
            params.push(current_num);
        }
        if params.is_empty() {
            return (final_byte, base_style.fg, base_style.bg, false);
        }

        let mut i = 0;
        while i < params.len() {
            let p = params[i];
            match p {
                0 => {
                    current_fg = base_style.fg;
                    current_bg = base_style.bg;
                    current_bold = false;
                }
                1 => current_bold = true,
                22 => current_bold = false,
                39 => current_fg = base_style.fg,
                49 => current_bg = base_style.bg,
                30..=37 | 90..=97 => {
                    current_fg = Color::AnsiValue(p as u8 - if p >= 90 { 82 } else { 30 })
                }
                40..=47 | 100..=107 => {
                    current_bg = Some(Color::AnsiValue(p as u8 - if p >= 100 { 92 } else { 40 }))
                }
                38 => {
                    if i + 1 < params.len() && params[i + 1] == 5 && i + 2 < params.len() {
                        current_fg = Color::AnsiValue(params[i + 2] as u8);
                        i += 2;
                    } else if i + 1 < params.len() && params[i + 1] == 2 && i + 4 < params.len() {
                        current_fg = Color::Rgb {
                            r: params[i + 2] as u8,
                            g: params[i + 3] as u8,
                            b: params[i + 4] as u8,
                        };
                        i += 4;
                    }
                }
                48 => {
                    if i + 1 < params.len() && params[i + 1] == 5 && i + 2 < params.len() {
                        current_bg = Some(Color::AnsiValue(params[i + 2] as u8));
                        i += 2;
                    } else if i + 1 < params.len() && params[i + 1] == 2 && i + 4 < params.len() {
                        current_bg = Some(Color::Rgb {
                            r: params[i + 2] as u8,
                            g: params[i + 3] as u8,
                            b: params[i + 4] as u8,
                        });
                        i += 4;
                    }
                }
                _ => {}
            }
            i += 1;
        }
        (final_byte, current_fg, current_bg, current_bold)
    }

    /// 【Phase2】吞掉 OSC/DCS/APC/PM 字符串序列（到 BEL 或 ST=ESC\ 为止），绝不进画布。
    fn skip_string_sequence(chars: &mut std::iter::Peekable<std::str::CharIndices<'_>>) {
        let mut prev_esc = false;
        while let Some(&(_, c)) = chars.peek() {
            chars.next();
            if c == '\x07' {
                return;
            }
            if prev_esc && c == '\\' {
                return;
            }
            prev_esc = c == '\x1b';
        }
    }

    /// 【Phase2】吞掉其余两字节转义（= > 7 8 D M E H N O …）与字符集选择（( ) * + …）。
    /// 目的：不让 ESC 之后的控制字节泄漏成可见字符。
    fn skip_two_byte_escape(chars: &mut std::iter::Peekable<std::str::CharIndices<'_>>) {
        if let Some(&(_, c)) = chars.peek() {
            chars.next(); // ESC 后的第一个字节
                          // 字符集选择序列再吃一个指定字符（ESC ( B / ESC ) 0 …）
            if matches!(c, '(' | ')' | '*' | '+' | '-' | '.' | '/') {
                if chars.peek().is_some() {
                    chars.next();
                }
            }
        }
    }
}
