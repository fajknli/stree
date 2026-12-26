// src/app/input.rs

#[derive(Debug, Clone, PartialEq)]
pub enum InputKeyResult {
    Cancelled,
    Submitted(String),
    Updated, // 普通按键，仅更新了 buffer
}

#[derive(Debug)]
pub struct InputState {
    pub buffer: String,
    pub cursor: usize,
    pub is_active: bool,
    pub prompt_template: String,
    pub prefix: String,
    pub on_submit: Option<String>,
    pub on_submit_is_silent: bool,
    pub is_instant: bool,
    pub target_override: Option<String>,
    pub is_search: bool, // 【新增】标记是否为实时搜索框
    pub keymap: String,
}

impl InputState {
    pub fn new(prefix: &str) -> Self {
        Self {
            buffer: String::new(),
            cursor: 0,
            is_active: false,
            prompt_template: prefix.to_string(),
            prefix: prefix.to_string(),
            on_submit: None,
            on_submit_is_silent: false,
            is_instant: false,
            target_override: None,
            is_search: false, // 初始化
            keymap: "default".to_string(),
        }
    }

    pub fn insert_char(&mut self, c: char) {
        let char_pos = self.cursor;
        let byte_pos: usize = self
            .buffer
            .chars()
            .take(char_pos)
            .map(|ch| ch.len_utf8())
            .sum();
        self.buffer.insert(byte_pos, c);
        self.cursor += 1;
    }

    pub fn backspace(&mut self) {
        if self.cursor > 0 {
            self.cursor -= 1;
            let byte_pos: usize = self
                .buffer
                .chars()
                .take(self.cursor)
                .map(|ch| ch.len_utf8())
                .sum();
            let next_byte_pos = byte_pos
                + self.buffer[byte_pos..]
                    .chars()
                    .next()
                    .map(|c| c.len_utf8())
                    .unwrap_or(0);
            self.buffer.replace_range(byte_pos..next_byte_pos, "");
        }
    }

    pub fn move_left(&mut self) {
        if self.cursor > 0 {
            self.cursor -= 1;
        }
    }
    pub fn move_right(&mut self) {
        let char_count = self.buffer.chars().count();
        if self.cursor < char_count {
            self.cursor += 1;
        }
    }
    pub fn move_home(&mut self) {
        self.cursor = 0;
    }
    pub fn move_end(&mut self) {
        self.cursor = self.buffer.chars().count();
    }

    pub fn clear(&mut self) {
        self.buffer.clear();
        self.cursor = 0;
    }

    pub fn activate(&mut self) {
        self.clear();
        self.is_active = true;
    }

    pub fn deactivate(&mut self) {
        self.is_active = false;
        self.clear();
    }

    // 删除从光标到行尾的内容
    pub fn kill_to_end(&mut self) {
        let byte_pos: usize = self
            .buffer
            .chars()
            .take(self.cursor)
            .map(|ch| ch.len_utf8())
            .sum();
        self.buffer.truncate(byte_pos);
    }

    // 向前跳一个单词 (Alt+f)
    pub fn move_word_forward(&mut self) {
        let chars: Vec<char> = self.buffer.chars().collect();
        let mut i = self.cursor;
        // 先跳过当前单词的剩余部分
        while i < chars.len() && !chars[i].is_whitespace() {
            i += 1;
        }
        // 再跳过中间的空格
        while i < chars.len() && chars[i].is_whitespace() {
            i += 1;
        }
        self.cursor = i;
    }

    // 向后跳一个单词 (Alt+b)
    pub fn move_word_backward(&mut self) {
        let chars: Vec<char> = self.buffer.chars().collect();
        if self.cursor == 0 {
            return;
        }
        let mut i = self.cursor - 1;
        // 先跳过光标前面的空格
        while i > 0 && chars[i].is_whitespace() {
            i -= 1;
        }
        // 再跳过当前单词
        while i > 0 && !chars[i - 1].is_whitespace() {
            i -= 1;
        }
        // 如果停在0且chars[0]不是空格，说明到头了
        if i == 0 && !chars[0].is_whitespace() {
            self.cursor = 0;
        } else if i > 0 {
            self.cursor = i;
        }
    }
}
