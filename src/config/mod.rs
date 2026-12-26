// src/config/mod.rs

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use std::collections::HashMap;
use std::hash::{Hash, Hasher};

#[derive(Debug, Clone, Eq, PartialEq)]
struct KeyBindingKey(KeyCode, KeyModifiers);

impl Hash for KeyBindingKey {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.0.hash(state);
        self.1.hash(state);
    }
}

enum ParsedBinding {
    Key(Option<String>, KeyEvent, Vec<String>, bool), // (Where, What, Do, IsSilent)
    Signal(Option<String>, String, Vec<String>, bool),
}

#[derive(Debug, Clone)]
pub struct BindConfig {
    bindings: HashMap<Option<String>, HashMap<KeyBindingKey, (Vec<String>, bool)>>,
    signal_bindings: HashMap<(Option<String>, String), (Vec<String>, bool)>,
}

impl BindConfig {
    pub fn new() -> Self {
        let mut config = Self {
            bindings: HashMap::new(),
            signal_bindings: HashMap::new(),
        };
        let defaults = vec![
            ("q", "__EXIT__"),
            ("esc", "__CLOSE_TOP_OVERLAY__"),
            ("tab", "__CYCLE_LAYER__"),
            ("up", "__UP__"),
            ("k", "__UP__"),
            ("down", "__DOWN__"),
            ("j", "__DOWN__"),
            ("left", "__EXPAND__"),
            ("h", "__EXPAND__"),
            ("right", "__EXPAND__"),
            ("l", "__EXPAND__"),
            ("g", "__TOP__"),
            ("G", "__BOTTOM__"),
            ("H", "__SCROLL_LEFT__"),
            ("L", "__SCROLL_RIGHT__"),
            ("ctrl-d", "__SCROLL_HALF_DOWN__"),
            ("ctrl-u", "__SCROLL_HALF_UP__"),
            ("enter", "__ENTER__"),
            ("ctrl-h", "__FOCUS_LEFT__"),
            ("ctrl-l", "__FOCUS_RIGHT__"),
            ("ctrl-k", "__FOCUS_UP__"),
            ("ctrl-j", "__FOCUS_DOWN__"),
        ];

        let global_map = config.bindings.entry(None).or_default();
        for (key_desc, cmd) in defaults {
            if let Some(key_event) = parse_key_desc(key_desc) {
                let args = split_args(cmd);
                let key = KeyBindingKey(key_event.code, key_event.modifiers);
                global_map.insert(key, (args, false));
            }
        }
        config
    }

    pub fn parse(bind_args: &[String]) -> Self {
        let mut config = BindConfig::new();
        for arg in bind_args {
            if let Some(parsed) = parse_binding(arg) {
                match parsed {
                    ParsedBinding::Key(scope, key_event, args, is_silent) => {
                        let key = KeyBindingKey(key_event.code, key_event.modifiers);
                        let map = config.bindings.entry(scope).or_default();
                        map.insert(key, (args, is_silent));
                    }
                    ParsedBinding::Signal(scope, signal_name, args, is_silent) => {
                        config
                            .signal_bindings
                            .insert((scope, signal_name), (args, is_silent));
                    }
                }
            }
        }
        config
    }

    pub fn get_scoped(&self, scope: Option<&str>, key: &KeyEvent) -> Option<&(Vec<String>, bool)> {
        let mut code = key.code;
        let mut modifiers = key.modifiers;

        if modifiers == KeyModifiers::SHIFT {
            if let KeyCode::Char(c) = code {
                if c.is_ascii_alphabetic() {
                    modifiers = KeyModifiers::NONE;
                    if c.is_ascii_lowercase() {
                        code = KeyCode::Char(c.to_ascii_uppercase());
                    }
                }
            }
        }

        let k = KeyBindingKey(code, modifiers);

        if let Some(s) = scope {
            if let Some(map) = self.bindings.get(&Some(s.to_string())) {
                if let Some(res) = map.get(&k) {
                    return Some(res);
                }
            }
        }

        if let Some(map) = self.bindings.get(&None) {
            if let Some(res) = map.get(&k) {
                return Some(res);
            }
        }

        None
    }

    pub fn get_signal_binding(
        &self,
        window_name: Option<&str>,
        signal: &str,
    ) -> Option<&(Vec<String>, bool)> {
        if let Some(win) = window_name {
            let local_key = (Some(win.to_string()), signal.to_string());
            if let Some(binding) = self.signal_bindings.get(&local_key) {
                return Some(binding);
            }
        }
        let global_key = (None, signal.to_string());
        self.signal_bindings.get(&global_key)
    }

    pub fn get_scoped_strict(
        &self,
        scope: Option<&str>,
        key: &KeyEvent,
    ) -> Option<&(Vec<String>, bool)> {
        let mut code = key.code;
        let mut modifiers = key.modifiers;

        if modifiers == KeyModifiers::SHIFT {
            if let KeyCode::Char(c) = code {
                if c.is_ascii_alphabetic() {
                    modifiers = KeyModifiers::NONE;
                    if c.is_ascii_lowercase() {
                        code = KeyCode::Char(c.to_ascii_uppercase());
                    }
                }
            }
        }

        let k = KeyBindingKey(code, modifiers);

        if let Some(s) = scope {
            if let Some(map) = self.bindings.get(&Some(s.to_string())) {
                return map.get(&k);
            }
        }

        None
    }

    pub fn get_keymap(
        &self,
        keymaps: &[Option<&str>],
        key: &KeyEvent,
    ) -> Option<&(Vec<String>, bool)> {
        let mut code = key.code;
        let mut modifiers = key.modifiers;

        if modifiers == KeyModifiers::SHIFT {
            if let KeyCode::Char(c) = code {
                if c.is_ascii_alphabetic() {
                    modifiers = KeyModifiers::NONE;
                    if c.is_ascii_lowercase() {
                        code = KeyCode::Char(c.to_ascii_uppercase());
                    }
                }
            }
        }
        let k = KeyBindingKey(code, modifiers);

        for &map_name in keymaps {
            let map_key = map_name.map(|s| s.to_string());
            if let Some(map) = self.bindings.get(&map_key) {
                if let Some(res) = map.get(&k) {
                    return Some(res);
                }
            }
        }
        None
    }

    pub fn get_keymap_strict(
        &self,
        keymaps: &[Option<&str>],
        key: &KeyEvent,
    ) -> Option<&(Vec<String>, bool)> {
        let mut code = key.code;
        let mut modifiers = key.modifiers;

        if modifiers == KeyModifiers::SHIFT {
            if let KeyCode::Char(c) = code {
                if c.is_ascii_alphabetic() {
                    modifiers = KeyModifiers::NONE;
                    if c.is_ascii_lowercase() {
                        code = KeyCode::Char(c.to_ascii_uppercase());
                    }
                }
            }
        }
        let k = KeyBindingKey(code, modifiers);

        for &map_name in keymaps {
            if map_name.is_some() {
                let map_key = map_name.map(|s| s.to_string());
                if let Some(map) = self.bindings.get(&map_key) {
                    if let Some(res) = map.get(&k) {
                        return Some(res);
                    }
                }
            }
        }
        None
    }

    pub fn get_signal_binding_keymap(
        &self,
        keymaps: &[Option<&str>],
        signal: &str,
    ) -> Option<&(Vec<String>, bool)> {
        for &map_name in keymaps {
            let map_key = map_name.map(|s| s.to_string());
            let key = (map_key, signal.to_string());
            if let Some(b) = self.signal_bindings.get(&key) {
                return Some(b);
            }
        }
        None
    }

    // 【语义修正 v2.1】remap_quit_for_daemon 已撤销：q 一律保持 __EXIT__（"关闭我的界面"），
    // daemon 下由 event_handler 分派处解释为断开当前投影；终结会话的键盘入口只剩
    // 用户显式绑定的 __DAEMON_EXIT__（--on "x=__DAEMON_EXIT__"），不再自动挂到 q 上。
}

fn parse_binding(input: &str) -> Option<ParsedBinding> {
    let trimmed = input.trim();
    if trimmed.is_empty() {
        return None;
    }

    let eq_pos = trimmed.find('=')?;
    let left_side = trimmed[..eq_pos].trim();
    let mut cmd_template = trimmed[eq_pos + 1..].trim().to_string();

    if left_side.is_empty() || cmd_template.is_empty() {
        return None;
    }

    let is_silent = if cmd_template.starts_with('@') {
        cmd_template = cmd_template[1..].trim().to_string();
        true
    } else {
        false
    };

    if cmd_template.starts_with("activate_input ") {
        let input_name = cmd_template.trim_start_matches("activate_input ").trim();
        cmd_template = format!("__ACTIVATE_INPUT__ {}", input_name);
    }

    let args = split_args(&cmd_template);

    // Split by the LAST colon. Everything before it is `where`, after it is `what`.
    let (scope_opt, what_str) = if let Some(last_colon) = left_side.rfind(':') {
        let where_str = left_side[..last_colon].trim();
        let what = left_side[last_colon + 1..].trim();
        if where_str.is_empty() || what.is_empty() {
            return None; // Ignore invalid format
        }
        (Some(where_str.to_string()), what.to_string())
    } else {
        (None, left_side.to_string())
    };

    // Try to parse `what` as a key
    if let Some(key_event) = parse_key_desc(&what_str) {
        return Some(ParsedBinding::Key(scope_opt, key_event, args, is_silent));
    }

    // Try to parse `what` as a signal (must be alphanumeric/underscore)
    if what_str.chars().all(|c| c.is_alphanumeric() || c == '_') && !what_str.is_empty() {
        return Some(ParsedBinding::Signal(scope_opt, what_str, args, is_silent));
    }

    // If it's neither a valid key nor a valid signal name, ignore the binding
    None
}

fn parse_key_desc(desc: &str) -> Option<KeyEvent> {
    let lower = desc.to_lowercase();

    let (modifier, key_part_original) = if lower.starts_with("ctrl-") || lower.starts_with("ctrl+")
    {
        (KeyModifiers::CONTROL, &desc[5..])
    } else if lower.starts_with("alt-") || lower.starts_with("alt+") {
        (KeyModifiers::ALT, &desc[4..])
    } else if lower.starts_with("shift-") || lower.starts_with("shift+") {
        (KeyModifiers::SHIFT, &desc[6..])
    } else {
        (KeyModifiers::NONE, desc)
    };

    let key_part = key_part_original.to_lowercase();

    let code = match key_part.as_str() {
        "f1" => KeyCode::F(1),
        "f2" => KeyCode::F(2),
        "f3" => KeyCode::F(3),
        "f4" => KeyCode::F(4),
        "f5" => KeyCode::F(5),
        "f6" => KeyCode::F(6),
        "f7" => KeyCode::F(7),
        "f8" => KeyCode::F(8),
        "f9" => KeyCode::F(9),
        "f10" => KeyCode::F(10),
        "f11" => KeyCode::F(11),
        "f12" => KeyCode::F(12),
        "enter" => KeyCode::Enter,
        "esc" => KeyCode::Esc,
        "tab" => KeyCode::Tab,
        "backspace" => KeyCode::Backspace,
        "delete" => KeyCode::Delete,
        "space" => KeyCode::Char(' '),
        "up" => KeyCode::Up,
        "down" => KeyCode::Down,
        "left" => KeyCode::Left,
        "right" => KeyCode::Right,
        "home" => KeyCode::Home,
        "end" => KeyCode::End,
        "pageup" => KeyCode::PageUp,
        "pagedown" => KeyCode::PageDown,
        "quote" => KeyCode::Char('\''),
        s if s.chars().count() == 1 => {
            let c = key_part_original.chars().next().unwrap();
            KeyCode::Char(c)
        }
        _ => {
            return None;
        }
    };

    let final_modifiers = if modifier == KeyModifiers::SHIFT {
        if let KeyCode::Char(c) = code {
            if c.is_ascii_alphabetic() {
                KeyModifiers::NONE
            } else {
                modifier
            }
        } else {
            modifier
        }
    } else {
        modifier
    };

    let final_code = if let (KeyCode::Char(c), KeyModifiers::NONE) = (code, final_modifiers) {
        if c.is_ascii_lowercase() && modifier == KeyModifiers::SHIFT {
            KeyCode::Char(c.to_ascii_uppercase())
        } else {
            code
        }
    } else {
        code
    };

    Some(KeyEvent {
        code: final_code,
        modifiers: final_modifiers,
        kind: crossterm::event::KeyEventKind::Press,
        state: crossterm::event::KeyEventState::NONE,
    })
}

/// 剥离 `shell:` 前缀。返回 (是否 shell 模式, 剥离后的命令串)。
/// 只剥一次，且仅当 `shell:` 在开头时生效。
pub(crate) fn strip_shell_prefix(s: &str) -> (bool, &str) {
    if let Some(rest) = s.strip_prefix("shell:") {
        (true, rest)
    } else {
        (false, s)
    }
}

pub(crate) fn split_args(s: &str) -> Vec<String> {
    let mut args = Vec::new();
    let mut current = String::new();
    let mut in_quote: Option<char> = None;
    let mut chars = s.chars().peekable();

    while let Some(c) = chars.next() {
        if c == '\\' && in_quote != Some('\'') {
            if let Some(&next_c) = chars.peek() {
                current.push(next_c);
                chars.next();
            }
            continue;
        }

        match in_quote {
            Some(q) if c == q => {
                in_quote = None;
            }
            None if c == '\'' || c == '"' => {
                in_quote = Some(c);
            }
            None if c.is_whitespace() => {
                if !current.is_empty() {
                    args.push(current.clone());
                    current.clear();
                }
            }
            _ => {
                current.push(c);
            }
        }
    }
    if !current.is_empty() {
        args.push(current);
    }
    args
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_parse_simple_key() {
        if let ParsedBinding::Key(scope, key, args, silent) =
            parse_binding("enter=edit {path}").unwrap()
        {
            assert_eq!(scope, None);
            assert_eq!(key.code, KeyCode::Enter);
            assert_eq!(args, vec!["edit", "{path}"]);
            assert!(!silent);
        } else {
            panic!("Expected Key binding");
        }
    }

    #[test]
    fn test_parse_scoped_key() {
        if let ParsedBinding::Key(scope, key, args, _silent) =
            parse_binding("RenameInput:enter=edit {path}").unwrap()
        {
            assert_eq!(scope, Some("RenameInput".to_string()));
            assert_eq!(key.code, KeyCode::Enter);
            assert_eq!(args, vec!["edit", "{path}"]);
        } else {
            panic!("Expected Scoped Key binding");
        }
    }

    #[test]
    fn test_parse_multi_colon_scope_key() {
        // "where1:where2:where3" is the scope, "enter" is the key
        if let ParsedBinding::Key(scope, key, args, _silent) =
            parse_binding("where1:where2:where3:enter=do").unwrap()
        {
            assert_eq!(scope, Some("where1:where2:where3".to_string()));
            assert_eq!(key.code, KeyCode::Enter);
            assert_eq!(args, vec!["do"]);
        } else {
            panic!("Expected Multi-colon Scoped Key binding");
        }
    }

    #[test]
    fn test_parse_silent_key() {
        if let ParsedBinding::Key(_, key, args, silent) =
            parse_binding("ctrl-t=@switch-view.sh").unwrap()
        {
            assert_eq!(key.code, KeyCode::Char('t'));
            assert_eq!(args, vec!["switch-view.sh"]);
            assert!(silent);
        } else {
            panic!("Expected Key binding");
        }
    }

    #[test]
    fn test_parse_signal_binding_global() {
        let config = BindConfig::parse(&["select=@echo {id}".to_string()]);
        let binding = config.get_signal_binding(None, "select").unwrap();
        assert_eq!(binding.0, vec!["echo", "{id}"]);
        assert!(binding.1);
    }

    #[test]
    fn test_parse_signal_binding_scoped() {
        let config = BindConfig::parse(&["TreeA:select=bat {path}".to_string()]);
        let binding_local = config.get_signal_binding(Some("TreeA"), "select").unwrap();
        assert_eq!(binding_local.0, vec!["bat", "{path}"]);
        let binding_global = config.get_signal_binding(None, "select");
        assert!(binding_global.is_none());
        let binding_other = config.get_signal_binding(Some("TreeB"), "select");
        assert!(binding_other.is_none());
    }

    #[test]
    fn test_parse_multi_colon_scope_signal() {
        // "where1:where2" is the scope, "focus" is the signal
        let config = BindConfig::parse(&["where1:where2:focus=cmd".to_string()]);
        let binding = config
            .get_signal_binding(Some("where1:where2"), "focus")
            .unwrap();
        assert_eq!(binding.0, vec!["cmd"]);
    }

    #[test]
    fn test_parse_invalid_what_ignored() {
        // 'what' contains spaces, not a valid key or signal name -> ignored
        let parsed = parse_binding("scope:invalid what=do");
        assert!(parsed.is_none());
    }

    #[test]
    fn test_split_args_basic() {
        let args = split_args("vi /tmp/note.md");
        assert_eq!(args, vec!["vi", "/tmp/note.md"]);
    }

    #[test]
    fn test_quit_verb_binding_contract() {
        // 【语义修正 v2.1】q 一律 __EXIT__（"关闭我的界面"），不再按进程形态重映射：
        // daemon 收到 __EXIT__ 由分派处解释为断开当前投影；终结会话用显式 __DAEMON_EXIT__。
        let press_q = KeyEvent {
            code: KeyCode::Char('q'),
            modifiers: KeyModifiers::NONE,
            kind: crossterm::event::KeyEventKind::Press,
            state: crossterm::event::KeyEventState::NONE,
        };

        // 默认键位：q = __EXIT__，daemon 下也不翻译
        let config = BindConfig::parse(&[]);
        let binding = config.get_scoped(None, &press_q).unwrap();
        assert_eq!(binding.0, vec!["__EXIT__"]);

        // 用户显式 q=__EXIT__：原样保留
        let config2 = BindConfig::parse(&["q=__EXIT__".to_string()]);
        let binding2 = config2.get_scoped(None, &press_q).unwrap();
        assert_eq!(binding2.0, vec!["__EXIT__"]);

        // 显式 __DAEMON_EXIT__ 绑到别的键：原样保留（终结会话的唯一键盘入口）
        let press_x = KeyEvent {
            code: KeyCode::Char('x'),
            modifiers: KeyModifiers::NONE,
            kind: crossterm::event::KeyEventKind::Press,
            state: crossterm::event::KeyEventState::NONE,
        };
        let config3 = BindConfig::parse(&["x=__DAEMON_EXIT__".to_string()]);
        let binding3 = config3.get_scoped(None, &press_x).unwrap();
        assert_eq!(binding3.0, vec!["__DAEMON_EXIT__"]);

        // q 绑普通命令不受影响
        let config4 = BindConfig::parse(&["q=echo hi".to_string()]);
        let binding4 = config4.get_scoped(None, &press_q).unwrap();
        assert_eq!(binding4.0, vec!["echo", "hi"]);
    }

    #[test]
    fn test_split_args_with_quotes() {
        let args = split_args("vi '/tmp/my note.md'");
        assert_eq!(args, vec!["vi", "/tmp/my note.md"]);

        let args2 = split_args("echo \"hello world\" {path}");
        assert_eq!(args2, vec!["echo", "hello world", "{path}"]);
    }
}
