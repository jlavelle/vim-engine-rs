use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RegisterKind {
    Char,
    Line,
    Block,
}

impl RegisterKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Char => "char",
            Self::Line => "line",
            Self::Block => "block",
        }
    }
}

/// Linewise and blockwise text is stored without a trailing newline.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RegisterValue {
    pub text: String,
    pub kind: RegisterKind,
    /// For a block, the screen columns it covered, which a put pads each row out to.
    pub width: Option<usize>,
}

impl RegisterValue {
    pub fn new(text: impl Into<String>, kind: RegisterKind) -> Self {
        Self {
            text: text.into(),
            kind,
            width: None,
        }
    }

    #[must_use]
    pub const fn with_width(mut self, width: usize) -> Self {
        self.width = Some(width);
        self
    }

    /// The text a clipboard holds for the value: linewise text ends its last line.
    fn clipboard_text(&self) -> String {
        if self.kind == RegisterKind::Line {
            format!("{}\n", self.text)
        } else {
            self.text.clone()
        }
    }
}

pub trait Clipboard {
    fn read(&self) -> Option<String>;
    fn write(&mut self, text: &str);
}

/// A clipboard held in memory, for hosts without a system clipboard.
#[derive(Debug, Default, Clone)]
pub struct MemoryClipboard {
    text: Option<String>,
}

impl MemoryClipboard {
    pub fn new() -> Self {
        Self { text: None }
    }
}

impl Clipboard for MemoryClipboard {
    fn read(&self) -> Option<String> {
        self.text.clone()
    }

    fn write(&mut self, text: &str) {
        self.text = Some(text.to_owned());
    }
}

/// The registers a store keeps, by lowercase name, and the one `""` stands for, as Vim's `y_previous` points at it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RegisterSnapshot {
    pub values: HashMap<char, RegisterValue>,
    pub previous: Option<char>,
}

/// Where an engine keeps its writable registers, so engines given the same store share them, as one Vim's windows do.
/// The read-only registers `.`, `:`, `/`, `%` and `#` stay with each engine, because they describe its own editing.
pub trait RegisterStore {
    fn read(&self) -> RegisterSnapshot;
    fn write(&self, snapshot: RegisterSnapshot);

    /// Lends the registers to `read`, which a store that can borrow them does without copying.
    fn with_snapshot(&self, read: &mut dyn FnMut(&RegisterSnapshot)) {
        read(&self.read());
    }
}

/// A register store that engines share by cloning the handle.
pub type SharedRegisterStore = Rc<dyn RegisterStore>;

#[derive(Debug, Default)]
struct MemoryRegisterStore {
    snapshot: RefCell<RegisterSnapshot>,
}

impl RegisterStore for MemoryRegisterStore {
    fn read(&self) -> RegisterSnapshot {
        self.snapshot.borrow().clone()
    }

    fn write(&self, snapshot: RegisterSnapshot) {
        *self.snapshot.borrow_mut() = snapshot;
    }

    fn with_snapshot(&self, read: &mut dyn FnMut(&RegisterSnapshot)) {
        read(&self.snapshot.borrow());
    }
}

/// A register store held in memory.
pub fn memory_register_store() -> SharedRegisterStore {
    Rc::new(MemoryRegisterStore::default())
}

/// The registers that describe an engine's own editing, which it sets and a store never keeps.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ReadOnlyName {
    /// `:`, the last command line.
    Colon,
    /// `.`, the last inserted text.
    Dot,
    /// `/`, the last search pattern.
    Slash,
    /// `%`, the file name.
    Percent,
    /// `#`, the alternate file name.
    Hash,
}

impl ReadOnlyName {
    pub const fn from_char(name: char) -> Option<Self> {
        match name {
            ':' => Some(Self::Colon),
            '.' => Some(Self::Dot),
            '/' => Some(Self::Slash),
            '%' => Some(Self::Percent),
            '#' => Some(Self::Hash),
            _ => None,
        }
    }
}

enum Backing {
    /// Registers only this engine sees, which an edit changes in place.
    Local(RegisterSnapshot),
    /// A store engines share, which an edit reads, changes and writes back.
    Shared(SharedRegisterStore),
}

pub struct Registers {
    backing: Backing,
    read_only: HashMap<ReadOnlyName, RegisterValue>,
    clipboard: Box<dyn Clipboard>,
}

impl std::fmt::Debug for Registers {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let mut debug = f.debug_struct("Registers");
        match &self.backing {
            Backing::Local(snapshot) => debug.field("snapshot", snapshot),
            Backing::Shared(store) => debug.field("snapshot", &store.read()),
        };
        debug
            .field("read_only", &self.read_only)
            .finish_non_exhaustive()
    }
}

impl Default for Registers {
    fn default() -> Self {
        Self::new(Box::new(MemoryClipboard::new()))
    }
}

/// The register `""` stands for.
fn unnamed(working: &RegisterSnapshot, clipboard: &dyn Clipboard) -> Option<RegisterValue> {
    match working.previous {
        Some('+') => read_clipboard(working, clipboard),
        Some(name) => working.values.get(&name).cloned(),
        None => None,
    }
}

fn read_clipboard(working: &RegisterSnapshot, clipboard: &dyn Clipboard) -> Option<RegisterValue> {
    let cached = working.values.get(&'+');
    let Some(text) = clipboard.read() else {
        return cached.cloned();
    };
    if let Some(cached) = cached
        && cached.clipboard_text() == text
    {
        return Some(cached.clone());
    }
    Some(match text.strip_suffix('\n') {
        Some(stripped) => RegisterValue::new(stripped, RegisterKind::Line),
        None => RegisterValue::new(text, RegisterKind::Char),
    })
}

/// Appends yanked or deleted text as Vim does: linewise text makes the register linewise, other text keeps its type,
/// and a characterwise register joins its last line with the first appended one.
fn append_yank(existing: Option<&RegisterValue>, value: RegisterValue) -> RegisterValue {
    let Some(existing) = existing else {
        return value;
    };
    if value.kind == RegisterKind::Line {
        return RegisterValue::new(
            format!("{}\n{}", existing.text, value.text),
            RegisterKind::Line,
        );
    }
    if existing.kind == RegisterKind::Char {
        return RegisterValue::new(
            format!("{}{}", existing.text, value.text),
            RegisterKind::Char,
        );
    }
    RegisterValue {
        text: format!("{}\n{}", existing.text, value.text),
        ..existing.clone()
    }
}

/// Appends text set by `:let` or `setreg()` as Vim does: the register takes the new text's type, and a characterwise
/// register joins its last line with the first appended one unless the new text is blockwise.
fn append_set(existing: Option<&RegisterValue>, value: RegisterValue) -> RegisterValue {
    let Some(existing) = existing else {
        return value;
    };
    let joined = existing.kind == RegisterKind::Char && value.kind != RegisterKind::Block;
    RegisterValue {
        text: format!(
            "{}{}{}",
            existing.text,
            if joined { "" } else { "\n" },
            value.text
        ),
        ..value
    }
}

/// A store's registers while one operation changes them, and what it needs to write the clipboard.
struct Working<'a> {
    snapshot: &'a mut RegisterSnapshot,
    clipboard: &'a mut dyn Clipboard,
    unnamed_is_clipboard: bool,
}

impl Working<'_> {
    /// Writes register `name` and makes `""` stand for it, resolving to the name it went to.
    fn write_named(
        &mut self,
        name: char,
        value: RegisterValue,
        append: fn(Option<&RegisterValue>, RegisterValue) -> RegisterValue,
    ) -> char {
        if name == '+' || name == '*' {
            self.clipboard.write(&value.clipboard_text());
            self.snapshot.values.insert('+', value);
            self.snapshot.previous = Some('+');
            return '+';
        }
        let lower = name.to_ascii_lowercase();
        let next = if name == lower {
            value
        } else {
            append(self.snapshot.values.get(&lower), value)
        };
        self.snapshot.values.insert(lower, next);
        self.snapshot.previous = Some(lower);
        lower
    }

    /// Makes `""` stand for register `name`. Text that went to no register in particular also goes to the clipboard
    /// when 'clipboard' has unnamed, as Vim uses a register given explicitly alone, and becomes the `"+` value kept for
    /// a clipboard that cannot be read back or loses the text's type.
    fn point(&mut self, name: char, unnamed: bool) {
        self.snapshot.previous = Some(name);
        if unnamed
            && name != '+'
            && self.unnamed_is_clipboard
            && let Some(value) = self.snapshot.values.get(&name).cloned()
        {
            self.clipboard.write(&value.clipboard_text());
            self.snapshot.values.insert('+', value);
        }
    }
}

impl Registers {
    pub fn new(clipboard: Box<dyn Clipboard>) -> Self {
        Self {
            backing: Backing::Local(RegisterSnapshot::default()),
            read_only: HashMap::new(),
            clipboard,
        }
    }

    /// Registers kept in `store`, so engines given the same store share them.
    pub fn with_store(clipboard: Box<dyn Clipboard>, store: SharedRegisterStore) -> Self {
        Self {
            backing: Backing::Shared(store),
            read_only: HashMap::new(),
            clipboard,
        }
    }

    pub fn is_readable(name: &str) -> bool {
        let mut chars = name.chars();
        let (Some(c), None) = (chars.next(), chars.next()) else {
            return false;
        };
        c.is_ascii_alphanumeric()
            || matches!(
                c,
                '"' | '-' | '_' | '+' | '*' | '.' | ':' | '/' | '%' | '#' | '='
            )
    }

    pub fn is_writable(name: &str) -> bool {
        let mut chars = name.chars();
        let (Some(c), None) = (chars.next(), chars.next()) else {
            return false;
        };
        c.is_ascii_alphanumeric() || matches!(c, '"' | '-' | '_' | '+' | '*')
    }

    fn read_working<R>(&self, read: impl FnOnce(&RegisterSnapshot) -> R) -> R {
        match &self.backing {
            Backing::Local(snapshot) => read(snapshot),
            Backing::Shared(store) => {
                let mut read = Some(read);
                let mut result = None;
                store.with_snapshot(&mut |snapshot| {
                    result = read.take().map(|read| read(snapshot));
                });
                result.expect("a register store lends its registers once")
            }
        }
    }

    fn change(&mut self, unnamed_is_clipboard: bool, edit: impl FnOnce(&mut Working<'_>)) {
        let clipboard = self.clipboard.as_mut();
        match &mut self.backing {
            Backing::Local(snapshot) => edit(&mut Working {
                snapshot,
                clipboard,
                unnamed_is_clipboard,
            }),
            Backing::Shared(store) => {
                let mut snapshot = store.read();
                edit(&mut Working {
                    snapshot: &mut snapshot,
                    clipboard,
                    unnamed_is_clipboard,
                });
                store.write(snapshot);
            }
        }
    }

    pub fn get(&self, name: char, unnamed_is_clipboard: bool) -> Option<RegisterValue> {
        if name == '_' {
            return None;
        }
        if let Some(read_only) = ReadOnlyName::from_char(name) {
            return self.read_only.get(&read_only).cloned();
        }
        self.read_working(|working| self.get_in(working, name, unnamed_is_clipboard))
    }

    fn get_in(
        &self,
        working: &RegisterSnapshot,
        name: char,
        unnamed_is_clipboard: bool,
    ) -> Option<RegisterValue> {
        let clipboard = self.clipboard.as_ref();
        match name {
            '_' => None,
            '+' | '*' => read_clipboard(working, clipboard),
            '"' if unnamed_is_clipboard => {
                read_clipboard(working, clipboard).or_else(|| unnamed(working, clipboard))
            }
            '"' => unnamed(working, clipboard),
            _ => match ReadOnlyName::from_char(name) {
                Some(read_only) => self.read_only.get(&read_only).cloned(),
                None => working.values.get(&name.to_ascii_lowercase()).cloned(),
            },
        }
    }

    pub fn set_read_only(&mut self, name: ReadOnlyName, text: impl Into<String>) {
        self.read_only
            .insert(name, RegisterValue::new(text, RegisterKind::Char));
    }

    /// Stores yanked text. `name` is the register the user asked for, if any; `""` names register 0.
    pub fn yank(&mut self, name: Option<char>, value: RegisterValue, unnamed_is_clipboard: bool) {
        if name == Some('_') {
            return;
        }
        self.change(unnamed_is_clipboard, |working| {
            let unnamed = name.is_none_or(|n| n == '"');
            let target = match name {
                Some(n) if n != '"' => n,
                _ => '0',
            };
            let written = working.write_named(target, value, append_yank);
            working.point(written, unnamed);
        });
    }

    /// Stores deleted or changed text. `small` deletes (within one line) go to `"-` instead of `"1`, and to both with
    /// `register_one`. A delete into a named register that is not small, or uses `register_one`, also shifts the
    /// numbered registers. Only a delete into no register, or into `""`, reaches the clipboard through 'clipboard'.
    pub fn delete(
        &mut self,
        name: Option<char>,
        value: RegisterValue,
        small: bool,
        register_one: bool,
        unnamed_is_clipboard: bool,
    ) {
        if name == Some('_') {
            return;
        }
        self.change(unnamed_is_clipboard, |working| {
            let named = name.is_some();
            let unnamed = name.is_none_or(|n| n == '"');
            if let Some(n) = name {
                let written =
                    working.write_named(if n == '"' { '0' } else { n }, value.clone(), append_yank);
                working.point(written, unnamed);
            }
            if !small || register_one {
                for n in (2..=9u8).rev() {
                    let previous = working
                        .snapshot
                        .values
                        .get(&char::from(b'0' + n - 1))
                        .cloned();
                    let current = char::from(b'0' + n);
                    match previous {
                        Some(previous) => working.snapshot.values.insert(current, previous),
                        None => working.snapshot.values.remove(&current),
                    };
                }
                working.snapshot.values.insert('1', value.clone());
                if name.is_none_or(|n| n == n.to_ascii_lowercase()) {
                    working.point('1', unnamed);
                }
            }
            if small && !named {
                working.snapshot.values.insert('-', value);
                working.point('-', true);
            }
        });
    }

    /// Sets a register directly, as `:let @a = ...` does. Unlike a yank, it leaves `""` standing for the register it stood
    /// for before, unless it was set by the name `""` itself.
    pub fn set(&mut self, name: char, value: RegisterValue, unnamed_is_clipboard: bool) {
        if name == '_' {
            return;
        }
        self.change(unnamed_is_clipboard, |working| {
            let previous = working.snapshot.previous;
            let unnamed = name == '"';
            let target = if unnamed {
                previous.unwrap_or('0')
            } else {
                name
            };
            let written = working.write_named(target, value, append_set);
            working.point(written, unnamed);
            working.snapshot.previous = previous.or(working.snapshot.previous);
        });
    }

    /// Stores a recorded macro. An uppercase name appends the keys to the register's last line, and `""` stays put.
    pub fn record(&mut self, name: char, text: &str) {
        if name == '_' {
            return;
        }
        self.change(false, |working| {
            let lower = if name == '"' {
                '0'
            } else {
                name.to_ascii_lowercase()
            };
            let next = match working.snapshot.values.get(&lower) {
                Some(existing) if name.is_ascii_uppercase() => {
                    RegisterValue::new(format!("{}{text}", existing.text), existing.kind)
                }
                _ => RegisterValue::new(text, RegisterKind::Char),
            };
            working.snapshot.values.insert(lower, next);
        });
    }

    pub fn entries(&self) -> Vec<(char, RegisterValue)> {
        const ORDER: &str = "\"0123456789abcdefghijklmnopqrstuvwxyz-.:%#/";
        self.read_working(|working| {
            let mut result = Vec::new();
            for name in ORDER.chars() {
                let value = if name == '"' {
                    unnamed(working, self.clipboard.as_ref())
                } else {
                    self.get_in(working, name, false)
                };
                if let Some(value) = value
                    && !value.text.is_empty()
                {
                    result.push((name, value));
                }
            }
            if let Some(clip) = read_clipboard(working, self.clipboard.as_ref())
                && !clip.text.is_empty()
            {
                result.push(('+', clip));
            }
            result
        })
    }
}
