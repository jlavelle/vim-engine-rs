use std::fmt;

use smol_str::SmolStr;

/// A key in Vim notation: a printable character as itself (`"a"`, `" "`, `"<"`),
/// or a named key in angle brackets (`"<Esc>"`, `"<CR>"`, `"<C-r>"`, `"<S-Tab>"`).
///
/// Backed by `SmolStr` so every single-char and named key is stored inline with zero heap allocation.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Key(SmolStr);

impl Key {
    pub fn new(s: impl AsRef<str>) -> Self {
        Self(SmolStr::new(s.as_ref()))
    }

    pub const fn new_static(s: &'static str) -> Self {
        Self(SmolStr::new_static(s))
    }

    pub fn from_char(c: char) -> Self {
        let mut buf = [0u8; 4];
        Self(SmolStr::new(c.encode_utf8(&mut buf)))
    }

    pub fn as_str(&self) -> &str {
        self.0.as_str()
    }

    /// Returns the character if this key is a single Unicode scalar value.
    pub fn single_char(&self) -> Option<char> {
        let mut chars = self.0.chars();
        let first = chars.next()?;
        if chars.next().is_none() {
            Some(first)
        } else {
            None
        }
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

impl AsRef<str> for Key {
    fn as_ref(&self) -> &str {
        self.as_str()
    }
}

impl From<&str> for Key {
    fn from(s: &str) -> Self {
        Self::new(s)
    }
}

impl From<String> for Key {
    fn from(s: String) -> Self {
        Self(SmolStr::from(s))
    }
}

impl From<char> for Key {
    fn from(c: char) -> Self {
        Self::from_char(c)
    }
}

impl PartialEq<&str> for Key {
    fn eq(&self, other: &&str) -> bool {
        self.as_str() == *other
    }
}

impl PartialEq<str> for Key {
    fn eq(&self, other: &str) -> bool {
        self.as_str() == other
    }
}

impl fmt::Display for Key {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeyInput {
    pub name: String,
    pub sequence: String,
    pub ctrl: bool,
    pub meta: bool,
    pub shift: bool,
}

fn named_key_for_input(name: &str) -> Option<&'static str> {
    Some(match name {
        "escape" => "<Esc>",
        "return" | "enter" => "<CR>",
        "linefeed" => "<C-j>",
        "backspace" => "<BS>",
        "tab" => "<Tab>",
        "delete" => "<Del>",
        "insert" => "<Insert>",
        "up" => "<Up>",
        "down" => "<Down>",
        "left" => "<Left>",
        "right" => "<Right>",
        "home" => "<Home>",
        "end" => "<End>",
        "pageup" => "<PageUp>",
        "pagedown" => "<PageDown>",
        "f1" => "<F1>",
        "f2" => "<F2>",
        "f3" => "<F3>",
        "f4" => "<F4>",
        "f5" => "<F5>",
        "f6" => "<F6>",
        "f7" => "<F7>",
        "f8" => "<F8>",
        "f9" => "<F9>",
        "f10" => "<F10>",
        "f11" => "<F11>",
        "f12" => "<F12>",
        _ => return None,
    })
}

fn ctrl_symbol(name: &str) -> Option<&'static str> {
    Some(match name {
        "[" => "<Esc>",
        "]" => "<C-]>",
        "\\" => "<C-\\>",
        "^" | "6" => "<C-^>",
        "@" => "<C-@>",
        "_" | "/" => "<C-_>",
        "space" => "<C-Space>",
        _ => return None,
    })
}

fn is_printable(text: &str) -> bool {
    let mut chars = text.chars();
    match (chars.next(), chars.next()) {
        (Some(c), None) => c >= ' ' && c != '\x7f',
        _ => false,
    }
}

pub fn key_from_input(input: &KeyInput) -> Option<Key> {
    if let Some(named) = named_key_for_input(&input.name) {
        if input.name == "tab" && input.shift {
            return Some(Key::new_static("<S-Tab>"));
        }
        let inner = &named[1..named.len() - 1];
        if input.ctrl {
            return Some(Key::new(format!("<C-{inner}>")));
        }
        if input.meta && named != "<Esc>" {
            return Some(Key::new(format!("<M-{inner}>")));
        }
        if input.shift
            && matches!(
                named,
                "<CR>" | "<Up>" | "<Down>" | "<Left>" | "<Right>" | "<Home>" | "<End>"
            )
        {
            return Some(Key::new(format!("<S-{inner}>")));
        }
        return Some(Key::new_static(named));
    }
    if input.ctrl {
        if let Some(symbol) = ctrl_symbol(&input.name) {
            return Some(Key::new_static(symbol));
        }
        if input.name.len() == 1 && input.name.as_bytes()[0].is_ascii_alphabetic() {
            let lower = input.name.to_ascii_lowercase();
            return Some(Key::new(format!("<C-{lower}>")));
        }
        return None;
    }
    if input.name == "space" {
        return Some(Key::new_static(if input.meta { "<M-Space>" } else { " " }));
    }
    let text = if is_printable(&input.sequence) {
        input.sequence.as_str()
    } else if input.name.chars().count() == 1 {
        input.name.as_str()
    } else {
        return None;
    };
    let ch = if input.shift && text.len() == 1 && text.as_bytes()[0].is_ascii_lowercase() {
        text.to_ascii_uppercase()
    } else {
        text.to_owned()
    };
    if input.meta {
        Some(Key::new(format!("<M-{ch}>")))
    } else {
        Some(Key::new(ch))
    }
}

fn notation_alias(lower: &str) -> Option<&'static str> {
    Some(match lower {
        "esc" | "escape" => "<Esc>",
        "cr" | "enter" | "return" => "<CR>",
        "nl" => "<C-j>",
        "bs" | "backspace" => "<BS>",
        "tab" => "<Tab>",
        "s-tab" => "<S-Tab>",
        "del" | "delete" => "<Del>",
        "insert" => "<Insert>",
        "up" => "<Up>",
        "down" => "<Down>",
        "left" => "<Left>",
        "right" => "<Right>",
        "home" => "<Home>",
        "end" => "<End>",
        "pageup" => "<PageUp>",
        "pagedown" => "<PageDown>",
        "space" => " ",
        "lt" => "<",
        "bar" => "|",
        "bslash" => "\\",
        "cmd" => "<Cmd>",
        "plug" => "<Plug>",
        _ => return None,
    })
}

/// What `<Nop>` parses to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NopNotation {
    /// No keys, as a mapping to `<Nop>` does nothing.
    Empty,
    /// The five characters it is in the middle of a `:map` command's right-hand side.
    Literal,
}

/// Parses Vim key notation such as `<leader>ff:w<CR>` into keys. `<Nop>` yields nothing.
pub fn parse_keys(notation: &str, leader: &str) -> Vec<Key> {
    parse_keys_with(notation, leader, NopNotation::Empty)
}

/// Parses Vim key notation like `parse_keys`, with `nop` saying what `<Nop>` stands for.
pub fn parse_keys_with(notation: &str, leader: &str, nop: NopNotation) -> Vec<Key> {
    let mut keys = Vec::new();
    let bytes = notation.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'<'
            && let Some(rel_close) = notation[i + 1..].find('>')
        {
            let close = i + 1 + rel_close;
            let inner = &notation[i + 1..close];
            let literal_nop = nop == NopNotation::Literal && inner.eq_ignore_ascii_case("nop");
            if !inner.is_empty()
                && !inner.contains('<')
                && !literal_nop
                && let Some(parsed) = named_key(inner, leader)
            {
                keys.extend(parsed);
                i = close + 1;
                continue;
            }
        }
        let ch = notation[i..].chars().next().unwrap();
        keys.push(Key::from_char(ch));
        i += ch.len_utf8();
    }
    keys
}

/// The character a `<char-N>` key name stands for: decimal, `0x` hexadecimal or `0`-prefixed octal.
fn char_code(digits: &str) -> Option<char> {
    let radix_value = |digits: &str, radix: u32| {
        (!digits.is_empty() && digits.chars().all(|c| c.is_digit(radix)))
            .then(|| u32::from_str_radix(digits, radix).ok())
            .flatten()
    };
    let value = if let Some(hex) = digits.strip_prefix("0x") {
        radix_value(hex, 16)?
    } else if let Some(octal) = digits.strip_prefix('0') {
        radix_value(octal, 8)?
    } else {
        radix_value(digits, 10)?
    };
    if value == 0 {
        return None;
    }
    char::from_u32(value)
}

fn named_key(inner: &str, leader: &str) -> Option<Vec<Key>> {
    let lower = inner.to_ascii_lowercase();
    if lower == "nop" {
        return Some(Vec::new());
    }
    if lower == "leader" {
        return Some(parse_keys(leader, "\\"));
    }
    if lower == "localleader" {
        return Some(vec![Key::new_static("\\")]);
    }
    if let Some(code) = lower.strip_prefix("char-").and_then(char_code) {
        return Some(text_to_keys(code.encode_utf8(&mut [0; 4])));
    }
    if let Some(alias) = notation_alias(&lower) {
        return Some(vec![Key::new_static(alias)]);
    }
    if let Some(rest) = lower.strip_prefix('f')
        && !rest.is_empty()
        && rest.len() <= 2
        && rest.bytes().all(|b| b.is_ascii_digit())
    {
        return Some(vec![Key::new(format!("<F{rest}>"))]);
    }
    let mut chars = inner.chars();
    let mod_ch = chars.next()?.to_ascii_lowercase();
    if !matches!(mod_ch, 'c' | 's' | 'm' | 'a') {
        return None;
    }
    if chars.next()? != '-' {
        return None;
    }
    let base = chars.as_str();
    if base.is_empty() {
        return None;
    }
    let base_key = if base.chars().count() == 1 {
        base
    } else {
        notation_alias(&base.to_ascii_lowercase())?
    };
    if mod_ch == 'c' {
        if base_key == "[" || base_key == "<Esc>" {
            return Some(vec![Key::new_static("<Esc>")]);
        }
        if base_key == " " {
            return Some(vec![Key::new_static("<C-Space>")]);
        }
        if base_key.chars().count() == 1 {
            if let Some(sym) = ctrl_symbol(base_key) {
                return Some(vec![Key::new_static(sym)]);
            }
            return Some(vec![Key::new(format!("<C-{}>", base_key.to_lowercase()))]);
        }
        let inner_base = &base_key[1..base_key.len() - 1];
        return Some(vec![Key::new(format!("<C-{inner_base}>"))]);
    }
    if mod_ch == 's' {
        if base_key.chars().count() == 1 {
            return Some(vec![Key::new(base_key.to_uppercase())]);
        }
        let inner_base = &base_key[1..base_key.len() - 1];
        return Some(vec![Key::new(format!("<S-{inner_base}>"))]);
    }
    let suffix = if base_key.chars().count() == 1 {
        base_key
    } else {
        &base_key[1..base_key.len() - 1]
    };
    Some(vec![Key::new(format!("<M-{suffix}>"))])
}

pub fn format_keys(keys: &[Key]) -> String {
    let mut out = String::new();
    for key in keys {
        match key.as_str() {
            "<" => out.push_str("<lt>"),
            " " => out.push_str("<Space>"),
            other => out.push_str(other),
        }
    }
    out
}

/// Short display used by the pending-keys indicator.
pub fn display_keys(keys: &[Key]) -> String {
    let mut out = String::new();
    for key in keys {
        let s = key.as_str();
        if s == "<Esc>" {
            out.push_str("^[");
        } else if let Some(inner) = s.strip_prefix("<C-").and_then(|r| r.strip_suffix('>'))
            && inner.chars().count() == 1
        {
            out.push('^');
            for c in inner.chars() {
                for u in c.to_uppercase() {
                    out.push(u);
                }
            }
        } else {
            out.push_str(s);
        }
    }
    out
}

const PRIVATE_KEYS: &[&str] = &[
    "<Up>",
    "<Down>",
    "<Left>",
    "<Right>",
    "<Home>",
    "<End>",
    "<PageUp>",
    "<PageDown>",
    "<Del>",
    "<Insert>",
    "<S-Tab>",
    "<C-Space>",
    "<Cmd>",
    "<S-Up>",
    "<S-Down>",
    "<S-Left>",
    "<S-Right>",
    "<F1>",
    "<F2>",
    "<F3>",
    "<F4>",
    "<F5>",
    "<F6>",
    "<F7>",
    "<F8>",
    "<F9>",
    "<F10>",
    "<F11>",
    "<F12>",
];

const PRIVATE_BASE: u32 = 0xe000;

/// Encodes keys as register text, the way a recorded macro is stored.
pub fn keys_to_text(keys: &[Key]) -> String {
    let mut out = String::new();
    for key in keys {
        let s = key.as_str();
        if let Some(ch) = key.single_char() {
            out.push(ch);
            continue;
        }
        match s {
            "<Esc>" => out.push('\x1b'),
            "<CR>" => out.push('\r'),
            "<BS>" => out.push('\x7f'),
            "<Tab>" => out.push('\t'),
            "<C-]>" => out.push(char::from(b']' & 0x1f)),
            "<C-\\>" => out.push(char::from(b'\\' & 0x1f)),
            "<C-^>" => out.push(char::from(b'^' & 0x1f)),
            "<C-@>" => out.push('\0'),
            "<C-_>" => out.push(char::from(b'_' & 0x1f)),
            _ => {
                if let Some(inner) = s.strip_prefix("<C-").and_then(|r| r.strip_suffix('>'))
                    && inner.len() == 1
                    && inner.as_bytes()[0].is_ascii_lowercase()
                {
                    out.push(char::from(inner.as_bytes()[0] - 96));
                } else if let Some(idx) = PRIVATE_KEYS.iter().position(|&k| k == s)
                    && let Some(ch) = char::from_u32(PRIVATE_BASE + u32::try_from(idx).unwrap_or(0))
                {
                    out.push(ch);
                }
            }
        }
    }
    out
}

/// Decodes register text into keys, the way a register is executed with `@`.
pub fn text_to_keys(text: &str) -> Vec<Key> {
    let mut keys = Vec::new();
    for ch in text.chars() {
        let code = ch as u32;
        match ch {
            '\x1b' => keys.push(Key::new_static("<Esc>")),
            '\r' => keys.push(Key::new_static("<CR>")),
            '\n' => keys.push(Key::new_static("<C-j>")),
            '\x7f' | '\x08' => keys.push(Key::new_static("<BS>")),
            '\t' => keys.push(Key::new_static("<Tab>")),
            '\0' => keys.push(Key::new_static("<C-@>")),
            '\x1c' => keys.push(Key::new_static("<C-\\>")),
            '\x1d' => keys.push(Key::new_static("<C-]>")),
            '\x1e' => keys.push(Key::new_static("<C-^>")),
            '\x1f' => keys.push(Key::new_static("<C-_>")),
            _ if (1..=26).contains(&code) => {
                let letter = char::from(u8::try_from(code + 96).unwrap());
                keys.push(Key::new(format!("<C-{letter}>")));
            }
            _ if code >= PRIVATE_BASE && ((code - PRIVATE_BASE) as usize) < PRIVATE_KEYS.len() => {
                keys.push(Key::new_static(
                    PRIVATE_KEYS[(code - PRIVATE_BASE) as usize],
                ));
            }
            _ => keys.push(Key::from_char(ch)),
        }
    }
    keys
}
