use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::algebra::folds;
use crate::engine::{EngineConfig, Host, MapOptions, VimEngine};
use crate::keymap::format_mapping_line;
use crate::keys::{Key, parse_keys};
use crate::options::OptionValue;
use crate::pos::Pos;
use crate::registers::RegisterKind;
use crate::searchit::MAXCOL;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum Col {
    Num(usize),
    MaxCol(String),
}

impl Col {
    pub fn from_usize(n: usize) -> Self {
        if n < MAXCOL {
            Self::Num(n)
        } else {
            Self::MaxCol("MAXCOL".to_owned())
        }
    }
}

pub type Position = (usize, Col);

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RegisterState {
    pub text: String,
    pub kind: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VisualDump {
    pub kind: String,
    pub anchor: Position,
    pub cursor: Position,
    #[serde(rename = "toEol")]
    pub to_eol: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CmdlineDump {
    #[serde(rename = "type")]
    pub kind: String,
    pub text: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ListDump {
    pub list: Vec<Position>,
    pub index: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FoldsDump {
    pub levels: Vec<usize>,
    pub closed: Vec<(usize, usize)>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UndoDump {
    #[serde(rename = "seqCur")]
    pub seq_cur: usize,
    #[serde(rename = "seqLast")]
    pub seq_last: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct State {
    pub lines: Vec<String>,
    pub mode: String,
    pub cursor: Position,
    pub curswant: Col,
    pub topline: usize,
    pub leftcol: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub visual: Option<VisualDump>,
    #[serde(rename = "lastVisual", skip_serializing_if = "Option::is_none")]
    pub last_visual: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cmdline: Option<CmdlineDump>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub recording: Option<String>,
    pub registers: BTreeMap<String, RegisterState>,
    /// The lines `:map`, `:map!`, `:lmap` and `:tmap` list, absent from states recorded before listings were compared.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub maps: Option<Vec<String>>,
    #[serde(rename = "searchForward")]
    pub search_forward: usize,
    pub marks: BTreeMap<String, Position>,
    pub jumps: ListDump,
    pub changes: ListDump,
    pub folds: FoldsDump,
    pub undo: UndoDump,
}

/// `state` without the fields `recorded` predates, such as `maps` in a state recorded before listings were compared.
#[must_use]
pub fn like_recorded(recorded: &State, state: State) -> State {
    if recorded.maps.is_some() {
        state
    } else {
        State {
            maps: None,
            ..state
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Difference {
    pub path: String,
    pub vim: Value,
    pub engine: Value,
}

pub fn compare(vim: &State, engine: &State) -> Vec<Difference> {
    let a = serde_json::to_value(vim).unwrap();
    let b = serde_json::to_value(engine).unwrap();
    let mut diffs = Vec::new();
    walk("", &a, &b, &mut diffs);
    diffs
}

fn walk(path: &str, a: &Value, b: &Value, out: &mut Vec<Difference>) {
    if let (Value::Object(ma), Value::Object(mb)) = (a, b) {
        let mut keys: BTreeSet<&str> = BTreeSet::new();
        for k in ma.keys() {
            keys.insert(k.as_str());
        }
        for k in mb.keys() {
            keys.insert(k.as_str());
        }
        for key in keys {
            let next = if path.is_empty() {
                key.to_owned()
            } else {
                format!("{path}.{key}")
            };
            let va = ma.get(key).unwrap_or(&Value::Null);
            let vb = mb.get(key).unwrap_or(&Value::Null);
            walk(&next, va, vb, out);
        }
        return;
    }
    if a != b {
        out.push(Difference {
            path: path.to_owned(),
            vim: a.clone(),
            engine: b.clone(),
        });
    }
}

pub fn within(differences: Vec<Difference>, fields: Option<&[String]>) -> Vec<Difference> {
    let Some(fields) = fields else {
        return differences;
    };
    differences
        .into_iter()
        .filter(|d| {
            fields
                .iter()
                .any(|f| d.path == *f || d.path.starts_with(&format!("{f}.")))
        })
        .collect()
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CaseMapping {
    pub modes: String,
    pub lhs: String,
    pub rhs: String,
    pub noremap: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Case {
    #[serde(default)]
    pub family: String,
    pub text: String,
    pub keys: String,
    #[serde(default)]
    pub options: Option<Map<String, Value>>,
    #[serde(default)]
    pub mappings: Option<Vec<CaseMapping>>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Regression {
    pub name: String,
    pub text: String,
    pub keys: String,
    #[serde(default)]
    pub options: Option<Map<String, Value>>,
    #[serde(default)]
    pub mappings: Option<Vec<CaseMapping>>,
    #[serde(default)]
    pub fields: Option<Vec<String>>,
    pub vim: State,
}

pub const ENGINE_WIDTH: usize = 80;
pub const ENGINE_HEIGHT: usize = 23;

pub fn pinned_options() -> BTreeMap<String, OptionValue> {
    let entries: &[(&str, OptionValue)] = &[
        ("number", OptionValue::Bool(false)),
        ("relativenumber", OptionValue::Bool(false)),
        ("cursorline", OptionValue::Bool(false)),
        ("wrap", OptionValue::Bool(false)),
        ("ignorecase", OptionValue::Bool(false)),
        ("smartcase", OptionValue::Bool(false)),
        ("hlsearch", OptionValue::Bool(false)),
        ("incsearch", OptionValue::Bool(false)),
        ("wrapscan", OptionValue::Bool(true)),
        ("expandtab", OptionValue::Bool(false)),
        ("shiftwidth", OptionValue::Num(8)),
        ("tabstop", OptionValue::Num(8)),
        ("softtabstop", OptionValue::Num(0)),
        ("autoindent", OptionValue::Bool(false)),
        ("smartindent", OptionValue::Bool(false)),
        ("scrolloff", OptionValue::Num(0)),
        ("sidescrolloff", OptionValue::Num(0)),
        ("sidescroll", OptionValue::Num(0)),
        ("textwidth", OptionValue::Num(0)),
        ("clipboard", OptionValue::Str(String::new())),
        ("timeoutlen", OptionValue::Num(100)),
        ("tildeop", OptionValue::Bool(false)),
        ("gdefault", OptionValue::Bool(false)),
        ("joinspaces", OptionValue::Bool(false)),
        ("startofline", OptionValue::Bool(true)),
        ("nrformats", OptionValue::Str("bin,hex".to_owned())),
        ("foldenable", OptionValue::Bool(true)),
        ("foldmethod", OptionValue::Str("manual".to_owned())),
        ("foldlevel", OptionValue::Num(0)),
        (
            "foldopen",
            OptionValue::Str("block,hor,mark,percent,quickfix,search,tag,undo".to_owned()),
        ),
        ("foldcolumn", OptionValue::Num(0)),
        ("linebreak", OptionValue::Bool(false)),
        ("breakindent", OptionValue::Bool(false)),
        ("list", OptionValue::Bool(false)),
        ("digraph", OptionValue::Bool(false)),
        ("undolevels", OptionValue::Num(1000)),
    ];
    entries
        .iter()
        .map(|(k, v)| ((*k).to_owned(), v.clone()))
        .collect()
}

pub fn case_options(c: &Case) -> BTreeMap<String, OptionValue> {
    let mut opts = pinned_options();
    if let Some(extra) = &c.options {
        for (k, v) in extra {
            let val = match v {
                Value::Bool(b) => OptionValue::Bool(*b),
                Value::Number(n) => OptionValue::Num(n.as_i64().unwrap_or(0)),
                Value::String(s) => OptionValue::Str(s.clone()),
                _ => continue,
            };
            opts.insert(k.clone(), val);
        }
    }
    opts
}

pub fn case_keys(c: &Case) -> Vec<Key> {
    parse_keys(&c.keys, "\\")
}

const REGISTER_NAMES: &str = "\"0123456789abcdefghijklmnopqrstuvwxyz-./";
const MARK_NAMES: &str = "abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ'\"^.[]<>";

fn utf16_col(lines: &[String], p: Pos) -> usize {
    if p.col >= MAXCOL {
        return p.col;
    }
    let Some(line) = lines.get(p.row) else {
        return p.col;
    };
    let mut units = 0;
    let mut chars = 0;
    for ch in line.chars().take(p.col) {
        units += ch.len_utf16();
        chars += 1;
    }
    units + (p.col - chars)
}

fn vim_nul(text: &str) -> String {
    text.replace('\0', "\n")
}

pub fn probe<H: Host>(engine: &mut VimEngine<H>) -> State {
    engine.cleanup_jumps();
    let rows = engine.core.lines().to_vec();
    let pos = |p: Pos| -> Position { (p.row, Col::from_usize(utf16_col(&rows, p))) };
    let mut registers = BTreeMap::new();
    for ch in REGISTER_NAMES.chars() {
        if let Some(val) = engine.read_register(ch) {
            if val.text.is_empty() && val.kind == RegisterKind::Char {
                continue;
            }
            let kind = match val.kind {
                RegisterKind::Char => "char",
                RegisterKind::Line => "line",
                RegisterKind::Block => "block",
            };
            registers.insert(
                ch.to_string(),
                RegisterState {
                    text: vim_nul(&val.text),
                    kind: kind.to_owned(),
                },
            );
        }
    }
    let bid = engine.core.buffer_id();
    let mut marks = BTreeMap::new();
    for ch in MARK_NAMES.chars() {
        if let Some((mbid, mpos)) = engine.get_mark(ch)
            && mbid == bid
        {
            marks.insert(ch.to_string(), pos(mpos));
        }
    }
    let forest = engine.folds_of();
    let rows = engine.core.lines().len();
    let foldenable = engine.core.options.bool("foldenable");
    let mut closed = Vec::new();
    if foldenable {
        let mut row = 0;
        while row < rows {
            if let Some(range) = folds::closed_at(&forest, row) {
                closed.push((range.start, range.end));
                row = range.end + 1;
            } else {
                row += 1;
            }
        }
    }
    let levels = (0..rows)
        .map(|r| {
            if foldenable {
                folds::level_at(&forest, r)
            } else {
                0
            }
        })
        .collect();
    let curswant = Col::from_usize(engine.want_col());
    let visual = engine.core.visual.as_ref().map(|v| VisualDump {
        kind: v.kind.as_str().to_owned(),
        anchor: pos(v.anchor),
        cursor: pos(v.cursor),
        to_eol: v.to_eol,
    });
    let last_visual = engine
        .core
        .buffer()
        .visual_mode
        .map(|k| k.as_str().to_owned());
    let cmdline = engine.core.cmdline.as_ref().map(|c| CmdlineDump {
        kind: c.kind.as_str().to_owned(),
        text: c.text.clone(),
    });
    let recording = engine
        .core
        .recording
        .as_ref()
        .map(|r| r.register.to_string());
    let jumps = ListDump {
        list: engine
            .core
            .jumps
            .iter()
            .filter(|j| j.buffer_id == bid)
            .map(|j| pos(j.pos))
            .collect(),
        index: engine.core.jump_index,
    };
    let changes = ListDump {
        list: engine
            .core
            .buffer()
            .changes
            .iter()
            .copied()
            .map(pos)
            .collect(),
        index: engine.core.buffer().change_index,
    };
    let undo = UndoDump {
        seq_cur: engine.core.buffer().history.seq(),
        seq_last: engine.core.buffer().history.max_seq(),
    };
    State {
        lines: engine.core.lines().iter().map(|l| vim_nul(l)).collect(),
        mode: engine.core.vim_mode(),
        cursor: pos(engine.core.cursor()),
        curswant,
        topline: engine.core.top(),
        leftcol: engine.core.window().leftcol,
        visual,
        last_visual,
        cmdline,
        recording,
        registers,
        maps: Some(
            ["", "!", "l", "t"]
                .into_iter()
                .flat_map(|modes| {
                    engine
                        .list_mappings(modes, None, false)
                        .unwrap_or_default()
                        .iter()
                        .map(format_mapping_line)
                        .collect::<Vec<_>>()
                })
                .collect(),
        ),
        search_forward: usize::from(engine.core.search_forward),
        marks,
        jumps,
        changes,
        folds: FoldsDump { levels, closed },
        undo,
    }
}

/// What the engine did with a case: its state, or why it failed, and how many keys each command took.
pub struct EngineRun {
    pub outcome: Result<State, String>,
    pub commands: Vec<usize>,
}

fn panic_message(payload: &(dyn std::any::Any + Send)) -> String {
    payload
        .downcast_ref::<&str>()
        .map(|message| (*message).to_owned())
        .or_else(|| payload.downcast_ref::<String>().cloned())
        .unwrap_or_else(|| "a panic".to_owned())
}

/// Types the case into a fresh engine and reads back its state. A panic is the outcome, not a crash of the caller.
#[must_use]
pub fn run_engine(c: &Case) -> EngineRun {
    let mut engine = VimEngine::new(EngineConfig::with_text(&c.text));
    for (name, val) in case_options(c) {
        engine.core.options.set(&name, val);
    }
    engine
        .core
        .options
        .set("enginetextobjects", OptionValue::Bool(false));
    for m in c.mappings.iter().flatten() {
        for mode in m.modes.chars() {
            engine
                .map(
                    &mode.to_string(),
                    &m.lhs,
                    &m.rhs,
                    &MapOptions {
                        noremap: m.noremap,
                        ..Default::default()
                    },
                )
                .expect("parity mappings are valid");
        }
    }
    engine.set_size(ENGINE_WIDTH, ENGINE_HEIGHT);
    let mut commands = Vec::new();
    let mut typed = 0usize;
    let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        for key in case_keys(c) {
            engine.feed(key);
            typed += 1;
            if engine.core.is_idle() {
                commands.push(typed);
                typed = 0;
            }
        }
        if engine.core.waiting_for_mapping() {
            engine.timeout();
        }
        probe(&mut engine)
    }))
    .map_err(|payload| format!("engine threw: {}", panic_message(&*payload)));
    if typed > 0 {
        commands.push(typed);
    }
    EngineRun { outcome, commands }
}
