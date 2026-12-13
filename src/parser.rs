use std::collections::{HashMap, HashSet};
use std::sync::{Arc, LazyLock};

use crate::digraphs::digraph;
use crate::keys::{Key, keys_to_text, parse_keys};
use crate::motions::MotionName;
use crate::registers::Registers;
use crate::textobjects::text_object_key_in;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum MotionId {
    Simple(MotionName),
    BigH,
    BigM,
    BigL,
    N,
    BigN,
    Star,
    Hash,
    GStar,
    GHash,
    Gd,
    BigGd,
    F,
    BigF,
    T,
    BigT,
    Semicolon,
    Comma,
    Backtick,
    Quote,
    GBacktick,
    GQuote,
    Slash,
    Question,
    Colon,
    Gj,
    Gk,
    Gm,
    G0,
    GCaret,
    ScreenJ,
    ScreenK,
    ScreenDollar,
    Gs,
    BigGs,
    Zj,
    Zk,
    BracketOpenZ,
    BracketCloseZ,
    Gn,
    BigGn,
    Gv,
    BracketCloseQuote,
    BracketOpenQuote,
    BracketCloseBacktick,
    BracketOpenBacktick,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum OperatorId {
    Delete,
    Change,
    Yank,
    ShiftLeft,
    ShiftRight,
    Reindent,
    Filter,
    ToggleCase,
    Lowercase,
    Uppercase,
    Rot13,
    Format,
    FormatKeep,
    Comment,
    SurroundAdd,
    FoldCreate,
    OperatorFunc,
    Exchange,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Force {
    Char,
    Line,
    Block,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Target {
    Motion {
        motion: MotionId,
        arg: Option<String>,
        force: Option<Force>,
    },
    TextObject {
        inner: bool,
        key: char,
        force: Option<Force>,
    },
    Line {
        force: Option<Force>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CommandKind {
    Motion {
        motion: MotionId,
        arg: Option<String>,
    },
    Operator {
        op: OperatorId,
        target: Target,
        surround: Option<String>,
    },
    TextObject {
        inner: bool,
        key: char,
    },
    Action {
        action: String,
        arg: Option<String>,
        arg2: Option<String>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Command {
    pub keys: Vec<Key>,
    pub register: Option<char>,
    pub count: Option<usize>,
    pub kind: CommandKind,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Parsed {
    Pending,
    Invalid,
    Done(Command),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ActionArgument {
    Char,
    Key,
}

#[derive(Debug, Clone)]
enum Spec {
    Motion {
        motion: MotionId,
        arg_length: Option<usize>,
    },
    Operator {
        op: OperatorId,
    },
    Action {
        action: String,
        arg: Option<ActionArgument>,
    },
}

#[derive(Debug, Clone)]
struct Table {
    ascii_single: Box<[Option<Spec>; 128]>,
    exact: HashMap<Vec<Key>, Spec>,
    prefixes: HashSet<Vec<Key>>,
    max_length: usize,
}

impl Table {
    fn insert(&mut self, keys: &[Key], spec: Spec) {
        if keys.len() == 1 {
            let s = keys[0].as_str();
            if s.len() == 1 && s.as_bytes()[0] < 128 {
                self.ascii_single[s.as_bytes()[0] as usize] = Some(spec.clone());
            }
        }
        self.exact.insert(keys.to_vec(), spec);
        self.max_length = self.max_length.max(keys.len());
        for n in 1..keys.len() {
            self.prefixes.insert(keys[..n].to_vec());
        }
    }
}

fn build_table(entries: &[(Vec<Key>, Spec)]) -> Table {
    let mut table = Table {
        ascii_single: Box::new(std::array::from_fn(|_| None)),
        exact: HashMap::with_capacity(entries.len()),
        prefixes: HashSet::new(),
        max_length: 0,
    };
    for (keys, spec) in entries {
        table.insert(keys, spec.clone());
    }
    table
}

fn motion_entries() -> Vec<(Vec<Key>, Spec)> {
    use MotionId::{
        Backtick, BigF, BigGd, BigGn, BigGs, BigH, BigL, BigM, BigN, BigT, BracketCloseBacktick,
        BracketCloseQuote, BracketCloseZ, BracketOpenBacktick, BracketOpenQuote, BracketOpenZ,
        Comma, F, G0, GBacktick, GCaret, GHash, GQuote, GStar, Gd, Gj, Gk, Gm, Gn, Gs, Hash, N,
        Question, Quote, Semicolon, Simple, Slash, Star, T, Zj, Zk,
    };
    let specs: &[(&str, MotionId, Option<usize>)] = &[
        ("h", Simple(MotionName::H), None),
        ("<Left>", Simple(MotionName::H), None),
        ("<BS>", Simple(MotionName::Backspace), None),
        ("<C-h>", Simple(MotionName::Backspace), None),
        ("l", Simple(MotionName::L), None),
        ("<Right>", Simple(MotionName::L), None),
        ("<Space>", Simple(MotionName::Space), None),
        ("j", Simple(MotionName::J), None),
        ("<Down>", Simple(MotionName::J), None),
        ("<C-j>", Simple(MotionName::J), None),
        ("<C-n>", Simple(MotionName::J), None),
        ("k", Simple(MotionName::K), None),
        ("<Up>", Simple(MotionName::K), None),
        ("<C-p>", Simple(MotionName::K), None),
        ("w", Simple(MotionName::W), None),
        ("<S-Right>", Simple(MotionName::W), None),
        ("W", Simple(MotionName::BigW), None),
        ("<C-Right>", Simple(MotionName::BigW), None),
        ("b", Simple(MotionName::B), None),
        ("<S-Left>", Simple(MotionName::B), None),
        ("B", Simple(MotionName::BigB), None),
        ("<C-Left>", Simple(MotionName::BigB), None),
        ("e", Simple(MotionName::E), None),
        ("E", Simple(MotionName::BigE), None),
        ("ge", Simple(MotionName::Ge), None),
        ("gE", Simple(MotionName::BigGe), None),
        ("0", Simple(MotionName::Zero), None),
        ("<Home>", Simple(MotionName::Zero), None),
        ("g0", G0, None),
        ("^", Simple(MotionName::Caret), None),
        ("g^", GCaret, None),
        ("$", Simple(MotionName::Dollar), None),
        ("<End>", Simple(MotionName::Dollar), None),
        ("g$", Simple(MotionName::GDollar), None),
        ("g_", Simple(MotionName::GUnderscore), None),
        ("gm", Gm, None),
        ("|", Simple(MotionName::Bar), None),
        ("gg", Simple(MotionName::Gg), None),
        ("<C-Home>", Simple(MotionName::Gg), None),
        ("G", Simple(MotionName::BigG), None),
        ("<C-End>", Simple(MotionName::BigG), None),
        ("+", Simple(MotionName::Plus), None),
        ("<CR>", Simple(MotionName::Plus), None),
        ("<C-m>", Simple(MotionName::Plus), None),
        ("-", Simple(MotionName::Minus), None),
        ("_", Simple(MotionName::Underscore), None),
        ("{", Simple(MotionName::OpenBrace), None),
        ("}", Simple(MotionName::CloseBrace), None),
        ("(", Simple(MotionName::OpenParen), None),
        (")", Simple(MotionName::CloseParen), None),
        ("%", Simple(MotionName::Percent), None),
        ("[(", Simple(MotionName::BracketOpenParen), None),
        ("[{", Simple(MotionName::BracketOpenBrace), None),
        ("])", Simple(MotionName::BracketCloseParen), None),
        ("]}", Simple(MotionName::BracketCloseBrace), None),
        ("H", BigH, None),
        ("M", BigM, None),
        ("L", BigL, None),
        ("n", N, None),
        ("N", BigN, None),
        ("*", Star, None),
        ("#", Hash, None),
        ("g*", GStar, None),
        ("g#", GHash, None),
        ("gd", Gd, None),
        ("gD", BigGd, None),
        ("gj", Gj, None),
        ("g<Down>", Gj, None),
        ("gk", Gk, None),
        ("g<Up>", Gk, None),
        (";", Semicolon, None),
        (",", Comma, None),
        ("/", Slash, None),
        ("?", Question, None),
        ("f", F, Some(1)),
        ("F", BigF, Some(1)),
        ("t", T, Some(1)),
        ("T", BigT, Some(1)),
        ("`", Backtick, Some(1)),
        ("'", Quote, Some(1)),
        ("g`", GBacktick, Some(1)),
        ("g'", GQuote, Some(1)),
        ("gs", Gs, Some(2)),
        ("gS", BigGs, Some(1)),
        ("zj", Zj, None),
        ("zk", Zk, None),
        ("[z", BracketOpenZ, None),
        ("]z", BracketCloseZ, None),
        ("gn", Gn, None),
        ("gN", BigGn, None),
        ("]'", BracketCloseQuote, None),
        ("['", BracketOpenQuote, None),
        ("]`", BracketCloseBacktick, None),
        ("[`", BracketOpenBacktick, None),
    ];
    specs
        .iter()
        .map(|&(k, motion, arg_length)| (parse_keys(k, "\\"), Spec::Motion { motion, arg_length }))
        .collect()
}

fn operator_entries() -> Vec<(Vec<Key>, Spec)> {
    let specs: &[(&str, OperatorId)] = &[
        ("d", OperatorId::Delete),
        ("c", OperatorId::Change),
        ("y", OperatorId::Yank),
        ("<lt>", OperatorId::ShiftLeft),
        (">", OperatorId::ShiftRight),
        ("=", OperatorId::Reindent),
        ("!", OperatorId::Filter),
        ("g~", OperatorId::ToggleCase),
        ("gu", OperatorId::Lowercase),
        ("gU", OperatorId::Uppercase),
        ("g?", OperatorId::Rot13),
        ("gq", OperatorId::Format),
        ("gw", OperatorId::FormatKeep),
        ("gc", OperatorId::Comment),
        ("zf", OperatorId::FoldCreate),
        ("g@", OperatorId::OperatorFunc),
    ];
    specs
        .iter()
        .map(|&(k, op)| (parse_keys(k, "\\"), Spec::Operator { op }))
        .collect()
}

const NORMAL_ACTIONS: &[&str] = &[
    "x",
    "<Del>",
    "X",
    "D",
    "C",
    "s",
    "S",
    "Y",
    "p",
    "P",
    "gp",
    "gP",
    "]p",
    "[p",
    "]P",
    "[P",
    "J",
    "gJ",
    "i",
    "<Insert>",
    "a",
    "I",
    "gI",
    "A",
    "o",
    "O",
    "gi",
    "R",
    "u",
    "<C-r>",
    "U",
    ".",
    "~",
    "v",
    "V",
    "<C-v>",
    "gv",
    "gV",
    "gh",
    "gH",
    "g<C-h>",
    "g<BS>",
    ":",
    "<C-a>",
    "<C-x>",
    "<C-o>",
    "<C-i>",
    "<Tab>",
    "g;",
    "g,",
    "zz",
    "zt",
    "zb",
    "z<CR>",
    "z.",
    "z-",
    "<C-e>",
    "<C-y>",
    "<C-d>",
    "<C-u>",
    "<C-f>",
    "<C-b>",
    "<PageDown>",
    "<PageUp>",
    "g<C-g>",
    "ga",
    "Q",
    "<C-l>",
    "<Esc>",
    "<C-c>",
    "zo",
    "zO",
    "zc",
    "zC",
    "za",
    "zA",
    "zv",
    "zx",
    "zX",
    "zM",
    "zR",
    "zm",
    "zr",
    "zn",
    "zN",
    "zi",
    "zd",
    "zD",
    "zE",
    "zF",
    "zh",
    "zl",
    "zH",
    "zL",
    "zs",
    "ze",
    "g-",
    "g+",
    "g8",
    "cxc",
    "cxx",
];

const NORMAL_CHAR_ACTIONS: &[&str] = &["r", "m", "@", "q", "Z"];

const VISUAL_ACTIONS: &[&str] = &[
    "o", "O", "gv", "gV", "gh", "gH", "g<C-h>", "g<BS>", "v", "V", "<C-v>", "<Esc>", "<C-c>", ":",
    "x", "<Del>", "X", "D", "Y", "s", "C", "R", "S", "p", "P", "gp", "gP", "]p", "[p", "]P", "[P",
    "J", "gJ", "u", "U", "~", "I", "gI", "A", "<C-a>", "<C-x>", "g<C-a>", "g<C-x>", "<C-e>",
    "<C-y>", "<C-d>", "<C-u>", "<C-f>", "<C-b>", "zz", "zt", "zb", "g<C-g>", "zo", "zO", "zc",
    "zC", "zd", "zD", "g8",
];

const VISUAL_CHAR_ACTIONS: &[&str] = &["r", "@", "q"];

static BASE_MOTION_TABLE: LazyLock<Table> = LazyLock::new(|| build_table(&motion_entries()));

static BASE_NORMAL_ENTRIES: LazyLock<Vec<(Vec<Key>, Spec)>> = LazyLock::new(|| {
    let mut entries = motion_entries();
    entries.extend(operator_entries());
    for &action in NORMAL_ACTIONS {
        entries.push((
            parse_keys(action, "\\"),
            Spec::Action {
                action: action.to_owned(),
                arg: None,
            },
        ));
    }
    for &action in NORMAL_CHAR_ACTIONS {
        entries.push((
            parse_keys(action, "\\"),
            Spec::Action {
                action: action.to_owned(),
                arg: Some(ActionArgument::Char),
            },
        ));
    }
    entries
});

static BASE_VISUAL_ENTRIES: LazyLock<Vec<(Vec<Key>, Spec)>> = LazyLock::new(|| {
    let mut entries = motion_entries();
    entries.extend(operator_entries());
    for &action in VISUAL_ACTIONS {
        entries.push((
            parse_keys(action, "\\"),
            Spec::Action {
                action: action.to_owned(),
                arg: None,
            },
        ));
    }
    for &action in VISUAL_CHAR_ACTIONS {
        entries.push((
            parse_keys(action, "\\"),
            Spec::Action {
                action: action.to_owned(),
                arg: Some(ActionArgument::Char),
            },
        ));
    }
    entries
});

static BASE_NORMAL_TABLE: LazyLock<Arc<Table>> =
    LazyLock::new(|| Arc::new(build_table(&BASE_NORMAL_ENTRIES)));
static BASE_VISUAL_TABLE: LazyLock<Arc<Table>> =
    LazyLock::new(|| Arc::new(build_table(&BASE_VISUAL_ENTRIES)));

/// The commands the parser recognises: Vim's own, and actions a host defines, which win over Vim's.
#[derive(Debug, Clone)]
pub struct Grammar {
    normal_table: Arc<Table>,
    visual_table: Arc<Table>,
}

impl Default for Grammar {
    fn default() -> Self {
        Self::new()
    }
}

impl Grammar {
    pub fn new() -> Self {
        Self {
            normal_table: Arc::clone(&BASE_NORMAL_TABLE),
            visual_table: Arc::clone(&BASE_VISUAL_TABLE),
        }
    }

    pub fn define(
        &mut self,
        keys: &[Key],
        action: &str,
        normal: bool,
        visual: bool,
        argument: Option<ActionArgument>,
    ) {
        let spec = Spec::Action {
            action: action.to_owned(),
            arg: argument,
        };
        if normal {
            Arc::make_mut(&mut self.normal_table).insert(keys, spec.clone());
        }
        if visual {
            Arc::make_mut(&mut self.visual_table).insert(keys, spec);
        }
    }

    fn table(&self, visual: bool) -> &Table {
        if visual {
            &self.visual_table
        } else {
            &self.normal_table
        }
    }
}

enum Lookup<'a> {
    Found { spec: &'a Spec, length: usize },
    Pending,
    Invalid,
}

fn is_two_key_prefix(key: &Key) -> bool {
    matches!(key.as_str(), "g" | "z" | "Z" | "[" | "]" | "<C-w>")
}

fn lookup<'a>(table: &'a Table, keys: &[Key]) -> Lookup<'a> {
    if let Some(first) = keys.first() {
        let s = first.as_str();
        if s.len() == 1 && s.as_bytes()[0] < 128 {
            if let Some(spec) = &table.ascii_single[s.as_bytes()[0] as usize] {
                return Lookup::Found { spec, length: 1 };
            }
        } else if let Some(spec) = table.exact.get(&keys[..1]) {
            return Lookup::Found { spec, length: 1 };
        }
    }
    let limit = table.max_length.min(keys.len());
    for length in 2..=limit {
        if let Some(spec) = table.exact.get(&keys[..length]) {
            return Lookup::Found { spec, length };
        }
    }
    if table.prefixes.contains(keys) {
        return Lookup::Pending;
    }
    if keys.len() == 1 && is_two_key_prefix(&keys[0]) {
        Lookup::Pending
    } else {
        Lookup::Invalid
    }
}

fn is_insert_ctrl_key(s: &str) -> bool {
    let Some(inner) = s.strip_prefix("<C-").and_then(|r| r.strip_suffix('>')) else {
        return false;
    };
    let [b] = inner.as_bytes() else {
        return false;
    };
    matches!(
        b,
        b'a' | b'b'
            | b'd'..=b'h'
            | b'k'
            | b'l'
            | b'n'
            | b'o'
            | b'q'..=b'u'
            | b'w'..=b'z'
            | b'\\'
            | b']'
            | b'^'
            | b'_'
    )
}

/// The character a `f`, `r`, `m` style argument stands for, or `None` if the key cancels.
pub fn char_argument(key: &Key) -> Option<String> {
    if key.single_char().is_some() {
        return Some(key.as_str().to_owned());
    }
    match key.as_str() {
        "<Tab>" => Some("\t".to_owned()),
        "<CR>" | "<C-j>" | "<C-m>" => Some("\n".to_owned()),
        s if is_insert_ctrl_key(s) => Some(keys_to_text(std::slice::from_ref(key))),
        _ => None,
    }
}

fn multiply(a: Option<usize>, b: Option<usize>) -> Option<usize> {
    match (a, b) {
        (None, x) | (x, None) => x,
        (Some(x), Some(y)) => Some(x.saturating_mul(y)),
    }
}

struct Reader<'a> {
    keys: &'a [Key],
    index: usize,
}

impl<'a> Reader<'a> {
    fn new(keys: &'a [Key]) -> Self {
        Self { keys, index: 0 }
    }

    fn done(&self) -> bool {
        self.index >= self.keys.len()
    }

    fn peek(&self, offset: usize) -> Option<&'a Key> {
        self.keys.get(self.index + offset)
    }

    fn count(&mut self) -> Option<usize> {
        let mut value: usize = 0;
        let mut any = false;
        while let Some(k) = self.peek(0) {
            let s = k.as_str();
            if s.len() == 1 {
                let b = s.as_bytes()[0];
                if b.is_ascii_digit() && (any || b != b'0') {
                    value = value.saturating_mul(10).saturating_add((b - b'0') as usize);
                    any = true;
                    self.index += 1;
                    continue;
                }
            }
            break;
        }
        any.then_some(value)
    }

    fn rest(&self) -> &'a [Key] {
        &self.keys[self.index..]
    }
}

#[derive(Debug, Clone, Copy)]
pub struct ParseContext {
    pub visual: bool,
    pub q_takes_no_register: bool,
    pub tildeop: bool,
    pub engine_text_objects: bool,
}

impl Default for ParseContext {
    fn default() -> Self {
        Self {
            visual: false,
            q_takes_no_register: false,
            tildeop: false,
            engine_text_objects: true,
        }
    }
}

pub fn parse_command(keys: &[Key], context: ParseContext, grammar: &Grammar) -> Parsed {
    let mut reader = Reader::new(keys);
    let mut count = reader.count();
    let mut register: Option<char> = None;
    while reader.peek(0).is_some_and(|k| k == "\"") {
        let Some(name) = reader.peek(1) else {
            return Parsed::Pending;
        };
        if !Registers::is_readable(name.as_str()) {
            return Parsed::Invalid;
        }
        register = name.single_char();
        reader.index += 2;
        count = multiply(count, reader.count());
    }
    if reader.done() {
        return Parsed::Pending;
    }

    if context.visual && reader.peek(0).is_some_and(|k| k == "i" || k == "a") {
        let inner = reader.peek(0).unwrap() == "i";
        let Some(key) = reader.peek(1) else {
            return Parsed::Pending;
        };
        if !text_object_key_in(key.as_str(), context.engine_text_objects)
            || reader.index + 2 != keys.len()
        {
            return Parsed::Invalid;
        }
        return Parsed::Done(Command {
            keys: keys.to_vec(),
            register,
            count,
            kind: CommandKind::TextObject {
                inner,
                key: key.single_char().unwrap(),
            },
        });
    }

    let (found_spec, length) = match lookup(grammar.table(context.visual), reader.rest()) {
        Lookup::Found { spec, length } => (spec, length),
        Lookup::Pending => return Parsed::Pending,
        Lookup::Invalid => return Parsed::Invalid,
    };
    let op_start = reader.index;
    reader.index += length;

    let tilde_op = Spec::Operator {
        op: OperatorId::ToggleCase,
    };
    let spec = if context.tildeop
        && !context.visual
        && matches!(found_spec, Spec::Action { action, .. } if action == "~")
    {
        &tilde_op
    } else {
        found_spec
    };

    match spec {
        Spec::Motion { motion, arg_length } => {
            let Some(al) = *arg_length else {
                return finish(
                    &reader,
                    Command {
                        keys: keys.to_vec(),
                        register,
                        count,
                        kind: CommandKind::Motion {
                            motion: *motion,
                            arg: None,
                        },
                    },
                );
            };
            let arg = match read_motion_argument(&mut reader, al) {
                Ok(a) => a,
                Err(p) => return p,
            };
            finish(
                &reader,
                Command {
                    keys: keys.to_vec(),
                    register,
                    count,
                    kind: CommandKind::Motion {
                        motion: *motion,
                        arg: Some(arg),
                    },
                },
            )
        }
        Spec::Action { action, .. } if action == "zF" && !context.visual => finish(
            &reader,
            Command {
                keys: keys.to_vec(),
                register,
                count,
                kind: CommandKind::Operator {
                    op: OperatorId::FoldCreate,
                    target: Target::Line { force: None },
                    surround: None,
                },
            },
        ),
        Spec::Action { action, arg } => {
            if action == "q" && context.q_takes_no_register {
                return finish(
                    &reader,
                    Command {
                        keys: keys.to_vec(),
                        register,
                        count,
                        kind: CommandKind::Action {
                            action: "q".to_owned(),
                            arg: None,
                            arg2: None,
                        },
                    },
                );
            }
            let Some(arg_kind) = *arg else {
                return finish(
                    &reader,
                    Command {
                        keys: keys.to_vec(),
                        register,
                        count,
                        kind: CommandKind::Action {
                            action: action.clone(),
                            arg: None,
                            arg2: None,
                        },
                    },
                );
            };
            if reader.done() {
                return Parsed::Pending;
            }
            let read_arg = match arg_kind {
                ActionArgument::Key => {
                    let k = reader.keys[reader.index].as_str().to_owned();
                    reader.index += 1;
                    k
                }
                ActionArgument::Char => match read_char_argument(&mut reader) {
                    Ok(a) => a,
                    Err(p) => return p,
                },
            };
            finish(
                &reader,
                Command {
                    keys: keys.to_vec(),
                    register,
                    count,
                    kind: CommandKind::Action {
                        action: action.clone(),
                        arg: Some(read_arg),
                        arg2: None,
                    },
                },
            )
        }
        Spec::Operator { op } => {
            if context.visual {
                return finish(
                    &reader,
                    Command {
                        keys: keys.to_vec(),
                        register,
                        count,
                        kind: CommandKind::Operator {
                            op: *op,
                            target: Target::Line { force: None },
                            surround: None,
                        },
                    },
                );
            }
            let meta = OperatorMeta {
                all_keys: keys,
                register,
                count,
                engine_text_objects: context.engine_text_objects,
            };
            parse_operator(&mut reader, *op, &keys[op_start..op_start + length], meta)
        }
    }
}

#[derive(Clone, Copy)]
struct OperatorMeta<'a> {
    all_keys: &'a [Key],
    register: Option<char>,
    count: Option<usize>,
    engine_text_objects: bool,
}

fn parse_operator(
    reader: &mut Reader<'_>,
    op: OperatorId,
    op_keys: &[Key],
    meta: OperatorMeta<'_>,
) -> Parsed {
    if matches!(op, OperatorId::Delete | OperatorId::Change)
        && let Some(parsed) =
            parse_surround_edit(reader, op, meta.all_keys, meta.register, meta.count)
    {
        return parsed;
    }
    if op == OperatorId::Change && reader.peek(0).is_some_and(|k| k == "x") {
        reader.index += 1;
        if let Some(next) = reader.peek(0)
            && (next == "x" || next == "c")
        {
            let action = if next == "x" { "cxx" } else { "cxc" };
            reader.index += 1;
            return finish(
                reader,
                Command {
                    keys: meta.all_keys.to_vec(),
                    register: meta.register,
                    count: meta.count,
                    kind: CommandKind::Action {
                        action: action.to_owned(),
                        arg: None,
                        arg2: None,
                    },
                },
            );
        }
        let x_key = [Key::new_static("x")];
        return parse_target(reader, OperatorId::Exchange, &x_key, meta, false);
    }
    if op == OperatorId::Yank && reader.peek(0).is_some_and(|k| k == "s") {
        reader.index += 1;
        let s_key = [Key::new_static("s")];
        return parse_target(reader, OperatorId::SurroundAdd, &s_key, meta, true);
    }
    parse_target(reader, op, op_keys, meta, false)
}

fn parse_surround_edit(
    reader: &Reader<'_>,
    op: OperatorId,
    all_keys: &[Key],
    register: Option<char>,
    count: Option<usize>,
) -> Option<Parsed> {
    if reader.peek(0).is_none_or(|k| k != "s") {
        return None;
    }
    let Some(first) = reader.peek(1) else {
        return Some(Parsed::Pending);
    };
    let Some(arg) = char_argument(first) else {
        return Some(Parsed::Invalid);
    };
    if op == OperatorId::Delete {
        if reader.index + 2 != reader.keys.len() {
            return Some(Parsed::Invalid);
        }
        return Some(Parsed::Done(Command {
            keys: all_keys.to_vec(),
            register,
            count,
            kind: CommandKind::Action {
                action: "ds".to_owned(),
                arg: Some(arg),
                arg2: None,
            },
        }));
    }
    let Some(second) = reader.peek(2) else {
        return Some(Parsed::Pending);
    };
    let Some(arg2) = char_argument(second) else {
        return Some(Parsed::Invalid);
    };
    if reader.index + 3 != reader.keys.len() {
        return Some(Parsed::Invalid);
    }
    Some(Parsed::Done(Command {
        keys: all_keys.to_vec(),
        register,
        count,
        kind: CommandKind::Action {
            action: "cs".to_owned(),
            arg: Some(arg),
            arg2: Some(arg2),
        },
    }))
}

fn parse_target(
    reader: &mut Reader<'_>,
    op: OperatorId,
    op_keys: &[Key],
    meta: OperatorMeta<'_>,
    needs_surround_char: bool,
) -> Parsed {
    let all_keys = meta.all_keys;
    let register = meta.register;
    let engine_text_objects = meta.engine_text_objects;
    let mut total = multiply(meta.count, reader.count());
    if reader.done() {
        return Parsed::Pending;
    }
    let mut force: Option<Force> = None;
    while let Some((f, consumed)) = force_prefix(reader) {
        force = Some(f);
        reader.index += consumed;
        total = multiply(total, reader.count());
        if reader.done() {
            return Parsed::Pending;
        }
    }

    let with_surround = |reader: &mut Reader<'_>, target: Target| -> Parsed {
        if !needs_surround_char {
            return finish(
                reader,
                Command {
                    keys: all_keys.to_vec(),
                    register,
                    count: total,
                    kind: CommandKind::Operator {
                        op,
                        target,
                        surround: None,
                    },
                },
            );
        }
        let Some(k) = reader.peek(0) else {
            return Parsed::Pending;
        };
        let Some(surround) = char_argument(k) else {
            return Parsed::Invalid;
        };
        reader.index += 1;
        finish(
            reader,
            Command {
                keys: all_keys.to_vec(),
                register,
                count: total,
                kind: CommandKind::Operator {
                    op,
                    target,
                    surround: Some(surround),
                },
            },
        )
    };

    let rest = reader.rest();
    let mut pending = false;
    let last_key_doubles = !matches!(op, OperatorId::FoldCreate | OperatorId::FormatKeep);
    let mut line_forms: Vec<&[Key]> = Vec::new();
    if last_key_doubles && !op_keys.is_empty() {
        line_forms.push(&op_keys[op_keys.len() - 1..]);
    }
    if op_keys.len() > 1 {
        line_forms.push(op_keys);
    }
    for form in line_forms {
        let cmp_len = form.len().min(rest.len());
        if form[..cmp_len] != rest[..cmp_len] {
            continue;
        }
        if rest.len() >= form.len() {
            reader.index += form.len();
            return with_surround(reader, Target::Line { force });
        }
        pending = true;
    }

    if rest[0] == "i" || rest[0] == "a" {
        if rest.len() < 2 {
            return Parsed::Pending;
        }
        if !text_object_key_in(rest[1].as_str(), engine_text_objects) {
            return Parsed::Invalid;
        }
        let inner = rest[0] == "i";
        let key = rest[1].single_char().unwrap();
        reader.index += 2;
        return with_surround(reader, Target::TextObject { inner, key, force });
    }

    if rest.len() >= 2 && rest[0] == "g" && rest[1] == "v" {
        reader.index += 2;
        return with_surround(
            reader,
            Target::Motion {
                motion: MotionId::Gv,
                arg: None,
                force,
            },
        );
    }

    if rest.len() == 1 && rest[0] == "Z" && !pending {
        return Parsed::Invalid;
    }
    match lookup(&BASE_MOTION_TABLE, rest) {
        Lookup::Pending => Parsed::Pending,
        Lookup::Invalid => {
            if pending {
                Parsed::Pending
            } else {
                Parsed::Invalid
            }
        }
        Lookup::Found { spec, length } => {
            reader.index += length;
            let Spec::Motion { motion, arg_length } = spec else {
                unreachable!("motion table holds only motions");
            };
            let Some(al) = *arg_length else {
                return with_surround(
                    reader,
                    Target::Motion {
                        motion: *motion,
                        arg: None,
                        force,
                    },
                );
            };
            let arg = match read_motion_argument(reader, al) {
                Ok(a) => a,
                Err(p) => return p,
            };
            with_surround(
                reader,
                Target::Motion {
                    motion: *motion,
                    arg: Some(arg),
                    force,
                },
            )
        }
    }
}

fn force_prefix(reader: &Reader<'_>) -> Option<(Force, usize)> {
    match reader.peek(0)?.as_str() {
        "v" => Some((Force::Char, 1)),
        "V" => Some((Force::Line, 1)),
        "<C-v>" => Some((Force::Block, 1)),
        "g" => match reader.peek(1)?.as_str() {
            "h" => Some((Force::Char, 2)),
            "H" => Some((Force::Line, 2)),
            "<C-h>" | "<BS>" => Some((Force::Block, 2)),
            _ => None,
        },
        _ => None,
    }
}

fn read_motion_argument(reader: &mut Reader<'_>, length: usize) -> Result<String, Parsed> {
    let mut arg = String::new();
    for _ in 0..length {
        arg.push_str(&read_char_argument(reader)?);
    }
    Ok(arg)
}

fn read_char_argument(reader: &mut Reader<'_>) -> Result<String, Parsed> {
    if reader.done() {
        return Err(Parsed::Pending);
    }
    if reader.peek(0).is_some_and(|k| k == "<C-k>") {
        let Some(first) = reader.peek(1) else {
            return Err(Parsed::Pending);
        };
        let Some(second) = reader.peek(2) else {
            return Err(Parsed::Pending);
        };
        let a = char_argument(first).ok_or(Parsed::Invalid)?;
        let b = char_argument(second).ok_or(Parsed::Invalid)?;
        reader.index += 3;
        let a_ch = a.chars().next().unwrap();
        let b_ch = b.chars().next().unwrap();
        return Ok(digraph(a_ch, b_ch).map_or(b, |c| c.to_string()));
    }
    let ch = char_argument(reader.peek(0).unwrap()).ok_or(Parsed::Invalid)?;
    reader.index += 1;
    Ok(ch)
}

fn finish(reader: &Reader<'_>, command: Command) -> Parsed {
    if reader.done() {
        Parsed::Done(command)
    } else {
        Parsed::Invalid
    }
}
