use std::cell::RefCell;
use std::collections::{HashMap, VecDeque};
use std::fmt;
use std::ops::{Deref, DerefMut};
use std::rc::Rc;
use std::time::{SystemTime, UNIX_EPOCH};

use crate::algebra::folds::Forest;
use crate::algebra::gap_buffer::GapBuffer;
use crate::algebra::history::History;
use crate::algebra::patch::{Change, Edit, MarkMotion, Patch, change_end, invert_change};
use crate::algebra::regions::{ColumnRegion, LineRegion};
use crate::algebra::view::{RowLayout, ScreenLine};
use crate::chars::{to_lower, to_upper, toggle_case};
use crate::doc::{Doc, MemoryDoc, end_of_inserted};
use crate::hints::PREFIX_HINTS;
use crate::jump::JumpTarget;
use crate::keymap::{
    self, Keymap, MapExpr, MapModes, MappingListing, MappingOptions, RemapMark, format_map_keys,
    map_mode_chars, parse_map_modes,
};
use crate::keys::{Key, display_keys, keys_to_text, parse_keys};
use crate::motions::{FindKind, MotionName, Shape};
use crate::options::Options;
use crate::parser::{ActionArgument, Command, CommandKind, Grammar, MotionId, OperatorId, Target};
use crate::pos::Pos;
use crate::regex::VimRegex;
use crate::registers::{Clipboard, MemoryClipboard, RegisterValue, Registers, SharedRegisterStore};
use crate::searchit::{MAXCOL, SearchBuffer};
use crate::utf8::char_len;

mod actions;
mod cmdline;
mod input;
mod insert;
mod layout;
mod motions_search;
mod operators;
mod screenlines;
mod undo_edit;
mod viewport;
mod visual;

pub type BufferId = usize;
pub type WindowId = usize;

/// Screen column standing for "end of line" (after `$` or `g_`), matching Vim's `MAXCOL`.
pub const WANT_EOL: usize = MAXCOL;

pub use screenlines::ScreenLineOf;

pub(crate) const LITERAL: char = '\u{0002}';

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum VisualKind {
    Char,
    Line,
    /// Whole screen lines, which `V` selects under 'screenlines'.
    ScreenLine,
    Block,
}

impl VisualKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Char => "char",
            Self::Line => "line",
            Self::ScreenLine => "screen-line",
            Self::Block => "block",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VisualUnset {
    Anchor,
    Cursor,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VisualState {
    pub kind: VisualKind,
    pub anchor: Pos,
    pub cursor: Pos,
    pub to_eol: bool,
    pub eol_from: Option<Pos>,
    pub eval_kind: Option<VisualKind>,
    pub unset: Option<VisualUnset>,
    /// The curswant the selection ended with, which `gv` gives back.
    pub curswant: Option<usize>,
    /// Select mode rather than Visual mode.
    pub select: bool,
}

/// The marks that Vim saves with each undo state: the lowercase marks and the last visual selection.
#[derive(Debug, Clone)]
pub struct UndoMarks {
    pub named: HashMap<char, Pos>,
    pub visual: Option<VisualState>,
}

/// The screen columns a block covers, both included.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Vcols {
    pub start: usize,
    pub end: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Region {
    Char {
        start: Pos,
        end: Pos,
        /// Registers take its text as whole lines, as they do a screen-line range that covers parts of lines.
        lines: bool,
    },
    Line {
        start: Pos,
        end: Pos,
    },
    Block {
        start: Pos,
        end: Pos,
        to_eol: bool,
        /// The screen columns the block covers, which a row with a tab or a wide character maps to string indexes its
        /// own way.
        vcols: Option<Vcols>,
    },
}

impl Region {
    pub const fn kind(self) -> VisualKind {
        match self {
            Self::Char { .. } => VisualKind::Char,
            Self::Line { .. } => VisualKind::Line,
            Self::Block { .. } => VisualKind::Block,
        }
    }

    /// The same block taken to the end of every row, as `$`, `D` and `C` take it; other regions stay as they are.
    #[must_use]
    pub const fn reaching_line_ends(self) -> Self {
        match self {
            Self::Block {
                start, end, vcols, ..
            } => Self::Block {
                start,
                end,
                to_eol: true,
                vcols,
            },
            other => other,
        }
    }

    pub const fn start(self) -> Pos {
        match self {
            Self::Char { start, .. } | Self::Line { start, .. } | Self::Block { start, .. } => {
                start
            }
        }
    }

    pub const fn end(self) -> Pos {
        match self {
            Self::Char { end, .. } | Self::Line { end, .. } | Self::Block { end, .. } => end,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TrackedPos {
    pub pos: Pos,
    pub deleted: bool,
}

impl TrackedPos {
    pub const fn new(row: usize, col: usize) -> Self {
        Self {
            pos: Pos::new(row, col),
            deleted: false,
        }
    }
}

#[derive(Debug, Clone)]
pub struct LineUndo {
    pub pos: Pos,
    pub text: String,
}

/// A buffer's text and everything the engine keeps about it.
#[derive(Debug, Clone)]
pub struct BufferState {
    pub id: BufferId,
    pub doc: MemoryDoc,
    pub changedtick: u64,
    pub cursor: Pos,
    pub top: usize,
    pub history: History<UndoMarks>,
    pub saved_seq: usize,
    pub writes: Vec<usize>,
    pub marks: HashMap<char, Pos>,
    pub last_visual: Option<VisualState>,
    pub visual_mode: Option<VisualKind>,
    pub changes: Vec<Pos>,
    pub change_index: usize,
    pub new_change: bool,
    pub empty: bool,
    pub line_undo: Option<LineUndo>,
    pub regions: Vec<LineRegion>,
    /// Runs of columns on rows of read-only regions, sorted and disjoint.
    pub column_regions: Vec<ColumnRegion>,
    pub keymap: Keymap,
}

impl BufferState {
    pub fn new(id: BufferId, text: &str) -> Self {
        let mut marks = HashMap::new();
        marks.insert('\'', Pos::new(0, 0));
        Self {
            id,
            doc: MemoryDoc::new(text),
            changedtick: 0,
            cursor: Pos::new(0, 0),
            top: 0,
            history: History::new(),
            saved_seq: 0,
            writes: Vec::new(),
            marks,
            last_visual: None,
            visual_mode: None,
            changes: Vec::new(),
            change_index: 0,
            new_change: false,
            empty: text.is_empty(),
            line_undo: None,
            regions: Vec::new(),
            column_regions: Vec::new(),
            keymap: Keymap::new(),
        }
    }
}

/// The view and changedtick for which a forest's tall marks are right, except on rows edited since.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct TallMarked {
    pub tick: u64,
    pub tabstop: usize,
    pub width: usize,
}

#[derive(Debug, Clone, Default)]
pub struct FoldState {
    pub forest: Forest,
    pub tick: Option<u64>,
    /// The changedtick up to which the forest has moved with every change to the buffer since `tick`.
    pub moved: Option<u64>,
    /// The last changedtick at which moving the forest with a change moved or dropped folds.
    pub reshaped: Option<u64>,
    /// Folds were opened, closed or created by hand since 'foldlevel' last applied.
    pub manual: bool,
    /// The 'foldlevel' the forest follows, for folds made by hand.
    pub settled_at: Option<usize>,
    /// The 'foldlevel' the states of folds made from the text were worked out for.
    pub derived_at: Option<usize>,
    pub(crate) marked: Option<TallMarked>,
}

/// The cursor's screen column as the last redraw worked it out, and what it depended on.
#[derive(Debug, Clone)]
pub struct Virtcol {
    pub pos: Pos,
    pub tick: u64,
    pub forest: Forest,
    pub mode: Mode,
    pub value: usize,
}

/// Where a scroll left the window's top row, which stays until the cursor leaves its row or the text changes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TopValid {
    pub row: usize,
    pub top: usize,
    pub tick: u64,
}

/// A view of one buffer: its cursor, scroll position and folds.
#[derive(Debug, Clone)]
pub struct WindowState {
    pub id: WindowId,
    pub buffer_id: BufferId,
    pub cursor: Pos,
    pub top: usize,
    pub skip: usize,
    pub leftcol: usize,
    pub want_col: usize,
    pub curswant_stale: bool,
    pub virtcol: Option<Virtcol>,
    pub top_valid: Option<TopValid>,
    pub folds: HashMap<BufferId, FoldState>,
}

impl WindowState {
    pub fn new(id: WindowId, buffer: &BufferState) -> Self {
        Self {
            id,
            buffer_id: buffer.id,
            cursor: buffer.cursor,
            top: buffer.top,
            skip: 0,
            leftcol: 0,
            want_col: 0,
            curswant_stale: true,
            virtcol: None,
            top_valid: None,
            folds: HashMap::new(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Rect {
    pub x: usize,
    pub y: usize,
    pub width: usize,
    pub height: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Size {
    pub width: usize,
    pub height: usize,
}

/// One window as the screen shows it, for drawing.
#[derive(Debug, Clone)]
pub struct WindowView {
    pub window_id: WindowId,
    pub buffer_id: BufferId,
    pub current: bool,
    pub rect: Rect,
    pub gutter: usize,
    pub signs: usize,
    pub fold_column: usize,
    pub text_width: usize,
    pub lines: Vec<ScreenLine>,
    pub folds: Forest,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    Normal,
    Insert,
    Replace,
    Terminal,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum MapMode {
    Normal,
    Visual,
    Select,
    OperatorPending,
    Insert,
    Cmdline,
    Language,
    Terminal,
}

impl MapMode {
    pub const fn to_keymap(self) -> keymap::MapMode {
        match self {
            Self::Normal => keymap::MapMode::Normal,
            Self::Visual => keymap::MapMode::Visual,
            Self::Select => keymap::MapMode::Select,
            Self::OperatorPending => keymap::MapMode::OperatorPending,
            Self::Insert => keymap::MapMode::Insert,
            Self::Cmdline => keymap::MapMode::Command,
            Self::Language => keymap::MapMode::Language,
            Self::Terminal => keymap::MapMode::Terminal,
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct MapOptions {
    pub noremap: bool,
    pub expr: Option<String>,
    pub desc: Option<String>,
    /// Gives the mapping to the current buffer alone.
    pub buffer: bool,
    pub nowait: bool,
    pub silent: bool,
    pub script: bool,
    /// Fails when the keys are already mapped in one of the modes.
    pub unique: bool,
    pub literal_first: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WhichKeyEntry {
    pub key: String,
    pub label: String,
    pub group: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WhichKey {
    pub prefix: Vec<String>,
    pub entries: Vec<WhichKeyEntry>,
}

pub use crate::guicursor::CursorShape;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RowSpan {
    pub row: usize,
    pub start: usize,
    pub end: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CmdlineType {
    Ex,
    SearchForward,
    SearchBackward,
    Expr,
}

impl CmdlineType {
    pub const fn as_char(self) -> char {
        match self {
            Self::Ex => ':',
            Self::SearchForward => '/',
            Self::SearchBackward => '?',
            Self::Expr => '=',
        }
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Ex => ":",
            Self::SearchForward => "/",
            Self::SearchBackward => "?",
            Self::Expr => "=",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CmdlinePending {
    CtrlR,
    CtrlV,
    CtrlK,
}

#[derive(Debug, Clone)]
pub struct WildState {
    pub items: Vec<String>,
    pub index: Option<usize>,
    pub start: usize,
    pub original: String,
}

#[derive(Debug, Clone)]
pub struct CmdlineOrigin {
    pub cursor: Pos,
    pub top: usize,
    pub operator: Option<Command>,
    pub visual: Option<VisualState>,
    pub count: Option<usize>,
    pub resume: Option<Vec<Key>>,
    pub insert: bool,
}

#[derive(Debug, Clone)]
pub struct Cmdline {
    pub kind: CmdlineType,
    pub text: String,
    pub pos: usize,
    pub history_index: Option<usize>,
    pub history_prefix: String,
    /// Whether `:lmap` mappings apply to what is typed, which `CTRL-^` switches.
    pub lmap: bool,
    /// Whether typing replaces the characters it is typed over, which `<Insert>` switches.
    pub overstrike: bool,
    pub pending: Option<CmdlinePending>,
    pub digraph_first: Option<char>,
    pub wild: Option<WildState>,
    pub origin: CmdlineOrigin,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SearchOffsetType {
    None,
    Line,
    End,
    Start,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SearchOffset {
    pub kind: SearchOffsetType,
    pub n: isize,
}

impl Default for SearchOffset {
    fn default() -> Self {
        Self {
            kind: SearchOffsetType::None,
            n: 0,
        }
    }
}

#[derive(Debug, Clone)]
pub struct LastSearch {
    pub pattern: String,
    pub forward: bool,
    pub offset: SearchOffset,
    /// The pattern came from `*` or `#`, which never apply 'smartcase'.
    pub no_smartcase: bool,
}

#[derive(Debug, Clone)]
pub struct SearchMatchSpan {
    pub row: usize,
    pub start: usize,
    pub end: usize,
    pub current: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum VimError {
    Silent,
    Message(String),
    ReadOnly(String),
}

impl VimError {
    pub fn silent() -> Self {
        Self::Silent
    }

    pub fn msg(text: impl Into<String>) -> Self {
        let s = text.into();
        if s.is_empty() {
            Self::Silent
        } else {
            Self::Message(s)
        }
    }

    pub fn read_only() -> Self {
        Self::ReadOnly("E21: Cannot make changes, the text is read-only".to_owned())
    }

    pub fn read_only_msg(text: impl Into<String>) -> Self {
        Self::ReadOnly(text.into())
    }

    pub fn is_read_only(&self) -> bool {
        matches!(self, Self::ReadOnly(_))
    }

    pub fn message(&self) -> &str {
        match self {
            Self::Silent => "",
            Self::Message(s) | Self::ReadOnly(s) => s.as_str(),
        }
    }
}

impl fmt::Display for VimError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.message())
    }
}

impl std::error::Error for VimError {}

pub type VimResult<T = ()> = Result<T, VimError>;

/// A fold a host lays over the text, and whether it starts open.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FoldRange {
    pub start: usize,
    pub end: usize,
    pub open: Option<bool>,
}

#[derive(Debug, Clone)]
pub struct Message {
    pub text: String,
    pub error: bool,
}

#[derive(Debug, Clone)]
pub struct GlobalMark {
    pub buffer_id: BufferId,
    pub pos: Pos,
}

#[derive(Debug, Clone)]
pub struct JumpEntry {
    pub buffer_id: BufferId,
    pub pos: Pos,
}

#[derive(Debug, Clone)]
pub struct Recording {
    pub register: char,
    pub keys: Vec<Key>,
}

#[derive(Debug, Clone)]
pub struct Completion {
    pub start: Pos,
    pub prefix: String,
    pub items: Vec<String>,
    pub index: isize,
}

#[derive(Debug, Clone)]
pub struct Flash {
    pub region: Region,
    pub until_ms: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InsertKind {
    Insert,
    Replace,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RepeatKind {
    Insert,
    Open,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BlockInsertAt {
    End,
    FirstNonBlank,
}

#[derive(Debug, Clone)]
pub struct BlockInsert {
    pub top: usize,
    pub bottom: usize,
    pub col: usize,
    pub left: usize,
    pub append: bool,
    pub to_eol: bool,
    pub rows: Vec<usize>,
    pub change: bool,
    pub at: Option<BlockInsertAt>,
    /// The block a Visual block command works on, when the text typed goes into each of its rows by screen column.
    pub region: Option<Region>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VisualRepeat {
    pub kind: VisualKind,
    pub rows: usize,
    pub cols: usize,
    pub to_eol: bool,
    pub append_after: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Reselect {
    pub kind: VisualKind,
    pub lines: usize,
    pub vcol: usize,
}

#[derive(Debug, Clone)]
pub struct InsertSession {
    pub kind: InsertKind,
    pub count: usize,
    pub repeat_kind: RepeatKind,
    pub keys: Vec<Key>,
    pub start: Pos,
    pub start_orig: Pos,
    pub update_start_orig: bool,
    pub replaced: Vec<Option<String>>,
    pub arrow_used: bool,
    pub block_redo: bool,
    pub need_undo: bool,
    pub dont_sync_undo: bool,
    pub keep_undo: bool,
    pub stale_want: usize,
    pub ins_at_eol: bool,
    pub o_lnum: Option<usize>,
    pub block: Option<BlockInsert>,
    pub command: Option<Command>,
    pub visual_repeat: Option<VisualRepeat>,
    pub auto_indent_row: Option<usize>,
    /// Vim's `inserted_space`: a space was typed and nothing since has ended that, so 'softtabstop' backspaces one.
    pub inserted_space: bool,
}

#[derive(Debug, Clone)]
pub struct LastChange {
    pub command: Command,
    pub insert_keys: Vec<Key>,
    pub after_keys: Option<Vec<Key>>,
    pub visual: Option<VisualRepeat>,
}

#[derive(Debug, Clone)]
pub enum LabelJumpResume {
    Motion(Command),
    Operator(Command),
    Visual(Command),
}

#[derive(Debug, Clone)]
pub struct LabelJump {
    pub targets: Vec<JumpTarget>,
    pub typed: String,
    pub resume: LabelJumpResume,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InsertPending {
    CtrlR,
    CtrlV,
    CtrlK,
    CtrlX,
    CtrlG,
}

impl InsertPending {
    pub const fn key(self) -> Key {
        match self {
            Self::CtrlR => Key::new_static("<C-r>"),
            Self::CtrlV => Key::new_static("<C-v>"),
            Self::CtrlK => Key::new_static("<C-k>"),
            Self::CtrlX => Key::new_static("<C-x>"),
            Self::CtrlG => Key::new_static("<C-g>"),
        }
    }
}

#[derive(Debug, Clone)]
pub struct InsertCode {
    pub hex: bool,
    pub octal: bool,
    pub unicode: Option<char>,
    pub value: u32,
    pub digits: usize,
    pub shown: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CtrlO {
    Off,
    Waiting,
    Running,
}

#[derive(Debug, Clone)]
pub struct ExchangePending {
    pub buffer_id: BufferId,
    pub kind: VisualKind,
    pub anchor_id: u64,
}

#[derive(Debug, Clone)]
pub struct TypeaheadEntry {
    pub key: Key,
    pub remap: bool,
    pub typed: bool,
    /// For the first key of a mapping's expansion, how many typed keys the mapping replaced.
    pub recorded_with: Option<usize>,
    /// Hides the key from the command line, as a `<silent>` mapping does.
    pub silent: bool,
}

#[derive(Debug, Clone)]
pub struct ReplacedJumpMark {
    pub buffer_id: BufferId,
    pub pos: Pos,
    pub jump_mark_deleted: bool,
}

#[derive(Debug, Clone)]
pub struct EventData {
    pub fields: HashMap<String, String>,
}

#[derive(Debug, Clone)]
pub(crate) struct IndentCacheEntry {
    pub levels: GapBuffer,
    pub shiftwidth: usize,
    pub tabstop: usize,
    pub tick: u64,
    pub unchanged_since: u64,
}

#[derive(Debug, Clone, Copy)]
pub(crate) struct EditedRowEntry {
    pub tick: u64,
    pub first: usize,
    pub below: usize,
}

#[derive(Debug, Clone)]
pub(crate) struct SearchCache {
    pub buffer_id: BufferId,
    pub tick: u64,
    pub search: std::rc::Rc<SearchBuffer>,
    pub matches: HashMap<usize, Option<Vec<usize>>>,
}

#[derive(Debug, Clone)]
pub(crate) struct TextCache {
    pub buffer_id: BufferId,
    pub tick: u64,
    pub text: String,
}

#[derive(Debug, Clone)]
pub(crate) struct LastObserved {
    pub buffer_id: BufferId,
    pub tick: u64,
    pub cursor: Pos,
}

#[derive(Debug, Clone, Copy)]
pub(crate) struct UndoEntry {
    pub top: usize,
    pub old_size: usize,
    pub new_size: usize,
}

#[derive(Debug, Clone)]
pub struct ActionOptions {
    pub normal: bool,
    pub visual: bool,
    pub argument: Option<ActionArgument>,
    pub repeatable: bool,
}

impl Default for ActionOptions {
    fn default() -> Self {
        Self {
            normal: true,
            visual: false,
            argument: None,
            repeatable: false,
        }
    }
}

#[derive(Default)]
pub struct EngineConfig {
    pub text: String,
    pub clipboard: Option<Box<dyn Clipboard>>,
    /// The table of global mappings, which engines given the same one share.
    pub keymap: Option<Rc<RefCell<Keymap>>>,
    /// Where the registers live, which engines given the same store share.
    pub register_store: Option<SharedRegisterStore>,
}

impl EngineConfig {
    pub fn with_text(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            clipboard: None,
            keymap: None,
            register_store: None,
        }
    }
}

/// Host extension hooks for `VimEngine`.
///
/// Every method has a default implementation matching single-window, single-buffer `VimEngine`.
pub trait Host {
    fn leader(&self) -> &'static str {
        "\\"
    }

    fn window_rect(&self, core: &EngineCore, _window_id: WindowId) -> Rect {
        Rect {
            x: 0,
            y: 0,
            width: core.size.width,
            height: core.size.height,
        }
    }

    fn gutter_width(&self, core: &EngineCore, buffer_id: BufferId) -> usize {
        if !core.options.bool("number") && !core.options.bool("relativenumber") {
            return 0;
        }
        let line_count = core.buffer_by_id(buffer_id).doc.lines().len();
        let digits = line_count.to_string().len();
        let num_w = core.options.usize_opt("numberwidth").saturating_sub(1);
        num_w.max(digits) + 1
    }

    /// How `window_id`, whose text is `width` columns wide, wraps row `row` when it shows `line`. An editable
    /// region's rows hang under its label or prefix and wrap at its width, and other rows hang under their indent with
    /// 'breakindent'. A host that keeps read-only text at the start of rows itself overrides it to hang them under that
    /// text, and may start from `EngineCore::default_row_layout`.
    /// Whether this host overrides `row_layout`. Hosts that return `false` let the engine skip per-row layout
    /// callbacks when `'breakindent'` is off and the buffer has no line regions.
    fn has_custom_row_layout(&self) -> bool {
        false
    }

    fn row_layout(
        &self,
        core: &EngineCore,
        window_id: WindowId,
        row: usize,
        line: &str,
        width: usize,
    ) -> RowLayout {
        core.default_row_layout(window_id, row, line, width)
    }

    fn sign_width(&self, _core: &EngineCore, _buffer_id: BufferId) -> usize {
        0
    }

    fn fold_column_width(&self, core: &EngineCore, _buffer_id: BufferId) -> usize {
        core.options.usize_opt("foldcolumn")
    }

    fn window_text_height(&self, core: &EngineCore, window_id: WindowId) -> usize {
        self.window_rect(core, window_id).height.max(1)
    }

    fn window_ids(&self, core: &EngineCore) -> Vec<WindowId> {
        vec![core.focused_window]
    }

    fn focus_window(&mut self, core: &mut EngineCore, window_id: WindowId) {
        if core.windows.contains_key(&window_id) {
            core.focused_window = window_id;
        }
    }

    fn run_command_line(&mut self, _core: &mut EngineCore, text: &str) -> VimResult {
        Err(VimError::msg(format!(
            "E492: Not an editor command: {text}"
        )))
    }

    fn complete_command_line(&mut self, _core: &EngineCore, text: &str) -> (usize, Vec<String>) {
        (char_len(text), Vec::new())
    }

    fn evaluate(&mut self, _core: &mut EngineCore, _expression: &str) -> VimResult<Option<String>> {
        Ok(None)
    }

    fn evaluate_list(
        &mut self,
        _core: &mut EngineCore,
        _expression: &str,
    ) -> VimResult<Option<Vec<String>>> {
        Ok(None)
    }

    fn call_operator_func(&mut self, _core: &mut EngineCore, _op_type: &str) -> VimResult {
        Ok(())
    }

    fn show_buffer(&mut self, core: &mut EngineCore, buffer_id: BufferId) -> bool {
        core.buffer().id == buffer_id
    }

    fn buffer_name(&self, core: &EngineCore, buffer_id: BufferId) -> String {
        if buffer_id == core.buffer().id {
            "this buffer".to_owned()
        } else {
            format!("buffer {buffer_id}")
        }
    }

    fn open_command_window(&mut self, _core: &mut EngineCore, _kind: CmdlineType, _initial: &str) {}

    fn changed(&mut self, _core: &mut EngineCore, _change: &Change) {}

    fn transported(&mut self, _core: &mut EngineCore, _edit: &Edit, _buffer_id: BufferId) {}

    fn check_modifiable(&self, _core: &EngineCore, _buffer_id: BufferId) -> VimResult {
        Ok(())
    }

    fn capture_text(&mut self, _lines: &[String]) -> bool {
        false
    }

    fn on_event(
        &mut self,
        _core: &mut EngineCore,
        _event: &str,
        _buffer_id: BufferId,
        _data: Option<&EventData>,
    ) {
    }

    fn has_event_listener(&self) -> bool {
        false
    }

    fn is_modal(&self, _core: &EngineCore) -> bool {
        false
    }

    fn is_prompting(&self, core: &EngineCore) -> bool {
        core.cmdline.is_some()
    }

    fn map_mode_override(&self, _core: &EngineCore) -> Option<Option<MapMode>> {
        None
    }

    fn dispatch_key(&mut self, _core: &mut EngineCore, _key: &Key) -> VimResult<bool> {
        Ok(false)
    }

    fn normal_key(&mut self, _core: &mut EngineCore, _key: &Key) -> VimResult<bool> {
        Ok(false)
    }

    fn complete_insert(&mut self, _core: &mut EngineCore, _key: &Key) -> VimResult<bool> {
        Ok(false)
    }

    fn accept_line(&mut self, _core: &mut EngineCore) -> VimResult<bool> {
        Ok(false)
    }
}

/// Default zero-sized host for single-window, single-buffer editing.
#[derive(Debug, Default, Clone, Copy)]
pub struct DefaultHost;

impl Host for DefaultHost {}

/// All core Vim editing state, separated from `Host` so host hooks receive `(&mut self, &mut EngineCore)`.
pub struct EngineCore {
    pub options: Options,
    pub registers: Registers,
    pub grammar: Grammar,
    pub hints: std::sync::Arc<HashMap<String, Vec<(String, String)>>>,
    pub buffers: HashMap<BufferId, BufferState>,
    pub windows: HashMap<WindowId, WindowState>,
    pub focused_window: WindowId,
    next_buffer_id: BufferId,
    next_window_id: WindowId,
    pub size: Size,
    pub mode: Mode,
    pub visual: Option<VisualState>,
    pub cmdline: Option<Cmdline>,
    pub label_jump: Option<LabelJump>,
    pub output: Option<Vec<String>>,
    pub message: Option<Message>,
    pub global_marks: HashMap<char, GlobalMark>,
    pub jumps: Vec<JumpEntry>,
    pub jump_index: usize,
    pub(crate) replaced_jump_mark: Option<ReplacedJumpMark>,
    pub keymap: Rc<RefCell<Keymap>>,
    pub last_search: Option<LastSearch>,
    pub search_forward: bool,
    pub search_highlight: bool,
    pub search_history: Vec<String>,
    pub command_history: Vec<String>,
    pub recording: Option<Recording>,
    pub insert: Option<InsertSession>,
    pub completion: Option<Completion>,
    pub flash: Option<Flash>,
    pub message_history: Vec<String>,
    pub expr_history: Vec<String>,
    pub last_command_line: Option<String>,
    pub slash_pattern: Option<String>,
    pub substitute_pattern: Option<String>,
    /// The replacement of the last `:s`, which `~` in a pattern matches. A host that runs `:s` sets it.
    pub previous_replacement: Option<String>,

    pub(crate) pending_keys: Vec<Key>,
    pub(crate) typeahead: VecDeque<TypeaheadEntry>,
    pub(crate) processing: bool,
    pub(crate) mapping_wait: bool,
    pub(crate) mapping_depth: usize,
    pub(crate) executing_register: bool,
    /// The key being handled: whether it was typed, and for a mapping's first key how many typed keys it replaced.
    pub(crate) current_key: Option<(bool, Option<usize>, bool)>,
    /// Whether the key being handled came from a `<silent>` mapping, which hides the command line and search echo.
    pub(crate) silent_key: bool,
    pub(crate) last_find: Option<(FindKind, char)>,
    pub(crate) last_change: Option<LastChange>,
    pub(crate) repeating: bool,
    /// A command ran by `.` recorded the change itself, so `.` keeps that rather than the command it repeated.
    pub(crate) repeat_recorded: bool,
    pub(crate) changes_at_split_start: bool,
    pub(crate) repeated_visual: Option<VisualRepeat>,
    pub(crate) last_executed_register: Option<char>,
    pub(crate) last_recorded_register: Option<char>,
    pub(crate) insert_pending: Option<InsertPending>,
    pub(crate) digraph_first: Option<char>,
    pub(crate) insert_code: Option<InsertCode>,
    pub(crate) command_want_col: usize,
    pub(crate) retypes: usize,
    pub(crate) last_insert_key: Option<Key>,
    pub(crate) insert_key_before: Option<Key>,
    pub(crate) ctrl_o: CtrlO,
    pub(crate) undo_group_open: bool,
    pub(crate) exchange_pending: Option<ExchangePending>,
    pub(crate) last_observed: Option<LastObserved>,
    pub(crate) expr_register: Option<RegisterValue>,
    pub(crate) version: u64,
    pub(crate) text_cache: Option<TextCache>,
    pub(crate) search_cache: Option<SearchCache>,
    pub(crate) patterns: HashMap<String, VimRegex>,
    pub(crate) anchor_sets: HashMap<u64, Vec<TrackedPos>>,
    pub(crate) next_anchor_id: u64,
    pub(crate) indent_cache: HashMap<BufferId, IndentCacheEntry>,
    pub(crate) edited_rows: HashMap<BufferId, VecDeque<EditedRowEntry>>,
    pub(crate) scroll_amount: usize,
    pub(crate) transaction: Option<Vec<Change>>,

    pub(crate) key_depth: usize,
    pub(crate) keeps_register_one: bool,
    pub(crate) carries_register_one: bool,
    pub(crate) motion_operator: Option<OperatorId>,
    pub(crate) folds_off_before_zf: bool,
    pub(crate) forced_block_exclusive: bool,
    pub(crate) forced_block_end_adjust: usize,
    pub(crate) saves_lines_for_u: bool,
    pub(crate) undo_began_line: bool,
    pub(crate) op_start: Option<Pos>,
    /// Where a command left the cursor past the end of its line, as Vim does, for as long as the cursor stays there.
    pub(crate) past_end_at: Option<Pos>,
    pub(crate) reselect: Option<Reselect>,
    pub(crate) end_adjusted: bool,
    pub(crate) inclusive_empty: bool,
    pub(crate) last_on_line_end: Option<Pos>,
    /// The shape of the motion the last operator or Visual command took, as Vim's `oap->motion_type` and inclusive flag.
    pub(crate) operator_shape: Shape,
    /// The screen columns the last operator over a Visual area covered, as `oap->start_vcol` and `oap->end_vcol`.
    pub(crate) operator_vcols: Vcols,
    /// The Visual mode a Visual operator started from, kept for the next one that makes it linewise.
    pub(crate) stale_visual_mode: Option<VisualKind>,
    pub(crate) restore_visual_mode_on_exit: Option<VisualKind>,
    pub(crate) remembered_visual: Option<VisualState>,
    /// Whether the end of a Visual mapping run from Select mode selects the last area again, as `VIsual_reselect`.
    pub(crate) visual_reselect: bool,
    /// Counts down to going back to Select mode after `CTRL-O` in Select mode, as `restart_VIsual_select`.
    pub(crate) restart_select: u8,
    /// The register `CTRL-R` in Select mode named for the text typing replaces, and whether its name is being read.
    pub(crate) select_register: Option<char>,
    pub(crate) select_register_pending: bool,
    pub(crate) one_change: bool,
    pub(crate) visual_op_start: Option<Pos>,
    pub(crate) mark_motion: MarkMotion,
    pub(crate) moves_folds_by_entries: bool,
    /// The column vertical motions aim for after a `g$` that wrapping lines put on a screen line.
    pub(crate) screen_end_want: Option<usize>,
}

type HintsMap = HashMap<String, Vec<(String, String)>>;

static DEFAULT_HINTS: std::sync::LazyLock<std::sync::Arc<HintsMap>> =
    std::sync::LazyLock::new(|| {
        let mut map = HashMap::new();
        for &(prefix, items) in PREFIX_HINTS {
            map.insert(
                prefix.to_owned(),
                items
                    .iter()
                    .map(|&(k, l)| (k.to_owned(), l.to_owned()))
                    .collect(),
            );
        }
        std::sync::Arc::new(map)
    });

impl EngineCore {
    pub fn new(config: EngineConfig) -> Self {
        let clipboard = config
            .clipboard
            .unwrap_or_else(|| Box::new(MemoryClipboard::new()));
        let buf = BufferState::new(1, &config.text);
        let win = WindowState::new(1, &buf);
        let mut buffers = HashMap::new();
        buffers.insert(1, buf);
        let mut windows = HashMap::new();
        windows.insert(1, win);
        let hints = std::sync::Arc::clone(&DEFAULT_HINTS);
        Self {
            options: Options::new(),
            registers: match config.register_store {
                Some(store) => Registers::with_store(clipboard, store),
                None => Registers::new(clipboard),
            },
            grammar: Grammar::new(),
            hints,
            buffers,
            windows,
            focused_window: 1,
            next_buffer_id: 2,
            next_window_id: 2,
            size: Size {
                width: 80,
                height: 24,
            },
            mode: Mode::Normal,
            visual: None,
            cmdline: None,
            label_jump: None,
            output: None,
            message: None,
            global_marks: HashMap::new(),
            jumps: Vec::new(),
            jump_index: 0,
            replaced_jump_mark: None,
            keymap: config.keymap.unwrap_or_default(),
            last_search: None,
            search_forward: true,
            search_highlight: true,
            search_history: Vec::new(),
            command_history: Vec::new(),
            recording: None,
            insert: None,
            completion: None,
            flash: None,
            message_history: Vec::new(),
            expr_history: Vec::new(),
            last_command_line: None,
            slash_pattern: None,
            substitute_pattern: None,
            previous_replacement: None,
            pending_keys: Vec::new(),
            typeahead: VecDeque::new(),
            processing: false,
            mapping_wait: false,
            mapping_depth: 0,
            executing_register: false,
            current_key: None,
            silent_key: false,
            last_find: None,
            last_change: None,
            repeating: false,
            repeat_recorded: false,
            changes_at_split_start: false,
            repeated_visual: None,
            last_executed_register: None,
            last_recorded_register: None,
            insert_pending: None,
            digraph_first: None,
            insert_code: None,
            command_want_col: 0,
            retypes: 0,
            last_insert_key: None,
            insert_key_before: None,
            ctrl_o: CtrlO::Off,
            undo_group_open: false,
            exchange_pending: None,
            last_observed: None,
            expr_register: None,
            version: 0,
            text_cache: None,
            search_cache: None,
            patterns: HashMap::new(),
            anchor_sets: HashMap::new(),
            next_anchor_id: 1,
            indent_cache: HashMap::new(),
            edited_rows: HashMap::new(),
            scroll_amount: 0,
            transaction: None,
            key_depth: 0,
            keeps_register_one: false,
            carries_register_one: false,
            motion_operator: None,
            folds_off_before_zf: false,
            forced_block_exclusive: false,
            forced_block_end_adjust: 0,
            saves_lines_for_u: true,
            undo_began_line: false,
            op_start: None,
            past_end_at: None,
            reselect: None,
            end_adjusted: false,
            inclusive_empty: false,
            last_on_line_end: None,
            operator_shape: Shape::Exclusive,
            operator_vcols: Vcols { start: 0, end: 0 },
            stale_visual_mode: None,
            restore_visual_mode_on_exit: None,
            remembered_visual: None,
            visual_reselect: false,
            restart_select: 0,
            select_register: None,
            select_register_pending: false,
            one_change: false,
            visual_op_start: None,
            mark_motion: MarkMotion::Lines,
            moves_folds_by_entries: false,
            screen_end_want: None,
        }
    }

    pub fn create_buffer(&mut self, text: &str) -> BufferId {
        let id = self.next_buffer_id;
        self.next_buffer_id += 1;
        self.buffers.insert(id, BufferState::new(id, text));
        id
    }

    pub fn create_window(&mut self, buffer_id: BufferId) -> WindowId {
        let id = self.next_window_id;
        self.next_window_id += 1;
        let win = WindowState::new(id, &self.buffers[&buffer_id]);
        self.windows.insert(id, win);
        id
    }

    pub fn window(&self) -> &WindowState {
        &self.windows[&self.focused_window]
    }

    pub fn window_mut(&mut self) -> &mut WindowState {
        self.windows
            .get_mut(&self.focused_window)
            .expect("focused window exists")
    }

    pub fn window_by_id(&self, id: WindowId) -> &WindowState {
        &self.windows[&id]
    }

    pub fn window_by_id_mut(&mut self, id: WindowId) -> &mut WindowState {
        self.windows.get_mut(&id).expect("window exists")
    }

    pub fn buffer_id(&self) -> BufferId {
        self.window().buffer_id
    }

    pub fn buffer(&self) -> &BufferState {
        let bid = self.window().buffer_id;
        &self.buffers[&bid]
    }

    pub fn buffer_mut(&mut self) -> &mut BufferState {
        let bid = self.window().buffer_id;
        self.buffers.get_mut(&bid).expect("focused buffer exists")
    }

    pub fn buffer_by_id(&self, id: BufferId) -> &BufferState {
        &self.buffers[&id]
    }

    pub fn buffer_by_id_mut(&mut self, id: BufferId) -> &mut BufferState {
        self.buffers.get_mut(&id).expect("buffer exists")
    }

    pub fn doc(&self) -> &MemoryDoc {
        &self.buffer().doc
    }

    pub fn lines(&self) -> &[String] {
        self.buffer().doc.lines()
    }

    pub fn cursor(&self) -> Pos {
        self.window().cursor
    }

    pub fn set_cursor(&mut self, pos: Pos) {
        let w = self.window_mut();
        if pos != w.cursor {
            w.curswant_stale = true;
        }
        w.cursor = pos;
    }

    pub fn top(&self) -> usize {
        self.window().top
    }

    pub fn set_top(&mut self, row: usize) {
        self.window_mut().top = row;
    }

    pub fn modified(&self) -> bool {
        let b = self.buffer();
        b.history.seq() != b.saved_seq
    }

    pub fn content_version(&self) -> u64 {
        self.version
    }

    pub fn waiting_for_mapping(&self) -> bool {
        self.mapping_wait
    }

    /// True while the command line was typed by a `<silent>` mapping, so a host does not draw it.
    pub fn cmdline_hidden(&self) -> bool {
        self.cmdline.is_some() && self.silent_key
    }

    pub fn is_idle(&self) -> bool {
        !self.mapping_wait
            && self.pending_keys.is_empty()
            && self.insert_pending.is_none()
            && self.insert_code.is_none()
            && self.typeahead.is_empty()
    }

    pub fn vim_mode(&self) -> String {
        if self.cmdline.is_some() {
            return "c".to_owned();
        }
        if let Some(vis) = &self.visual {
            return match (vis.select, vis.kind) {
                (false, VisualKind::Char) => "v",
                (false, VisualKind::Line | VisualKind::ScreenLine) => "V",
                (false, VisualKind::Block) => "\x16",
                (true, VisualKind::Char) => "s",
                (true, VisualKind::Line | VisualKind::ScreenLine) => "S",
                (true, VisualKind::Block) => "\x13",
            }
            .to_owned();
        }
        if self.ctrl_o == CtrlO::Waiting
            && let Some(ins) = &self.insert
        {
            return match ins.kind {
                InsertKind::Replace => "niR".to_owned(),
                InsertKind::Insert => "niI".to_owned(),
            };
        }
        if self.mode == Mode::Insert {
            if self.insert_pending == Some(InsertPending::CtrlX) {
                return "ix".to_owned();
            }
            if self.completion.is_some()
                || self
                    .last_insert_key
                    .as_ref()
                    .is_some_and(|k| k == "<C-n>" || k == "<C-p>")
            {
                return "ic".to_owned();
            }
            return "i".to_owned();
        }
        if self.mode == Mode::Replace {
            if self.insert_pending == Some(InsertPending::CtrlX) {
                return "Rx".to_owned();
            }
            return "R".to_owned();
        }
        pending_vim_mode(&self.pending_keys, self.options.bool("tildeop"))
    }

    pub fn unnamed_is_clipboard(&self) -> bool {
        self.options.str("clipboard").contains("unnamed")
    }

    pub fn shiftwidth(&self) -> usize {
        let sw = self.options.num("shiftwidth");
        let ts = self.options.num("tabstop");
        (if sw > 0 { sw } else { ts }).max(1) as usize
    }

    pub fn tabstop(&self) -> usize {
        self.options.num("tabstop").max(1) as usize
    }

    pub fn text_str(&mut self) -> &str {
        let bid = self.buffer_id();
        let tick = self.buffer().changedtick;
        let fresh = self
            .text_cache
            .as_ref()
            .is_some_and(|c| c.buffer_id == bid && c.tick == tick);
        if !fresh {
            let text = self.buffer().doc.text();
            self.text_cache = Some(TextCache {
                buffer_id: bid,
                tick,
                text,
            });
        }
        &self.text_cache.as_ref().unwrap().text
    }

    pub fn text(&mut self) -> String {
        self.text_str().to_owned()
    }

    pub fn now_ms() -> u64 {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_millis() as u64)
    }

    /// Maps `lhs` to `rhs` in `modes`, which takes the letters of the `:map` commands: `n`, `x`, `s`, `o`, `i`, `c`,
    /// `l` and `t`, `v` for both `x` and `s`, `!` for both `i` and `c`, and an empty string for the modes `:map` covers.
    pub fn map(
        &mut self,
        modes: &str,
        lhs: &str,
        rhs: &str,
        leader: &str,
        options: &MapOptions,
    ) -> VimResult {
        let keys = parse_keys(lhs, leader);
        if keys.is_empty() {
            return Err(VimError::msg("E474: Invalid argument"));
        }
        let modes = parse_modes(modes)?;
        self.set_mapping(modes, &keys, &parse_keys(rhs, leader), options)
    }

    pub(crate) fn set_mapping(
        &mut self,
        modes: MapModes,
        lhs: &[Key],
        rhs: &[Key],
        options: &MapOptions,
    ) -> VimResult {
        if options.unique
            && options.buffer
            && let Some(global) = self.keymap.borrow().find(modes, lhs)
        {
            return Err(VimError::msg(format!(
                "E225: Global mapping already exists for {}",
                format_map_keys(&global.lhs, true)
            )));
        }
        let mapping_options = MappingOptions {
            noremap: options.noremap,
            script: options.script,
            nowait: options.nowait,
            silent: options.silent,
            unique: options.unique,
            expr: options.expr.clone().map(MapExpr::Expression),
            desc: options.desc.clone(),
            literal_first: options.literal_first,
        };
        let result = if options.buffer {
            self.buffer_mut()
                .keymap
                .set(modes, lhs, rhs, mapping_options)
                .map(|_| ())
        } else {
            self.keymap
                .borrow_mut()
                .set(modes, lhs, rhs, mapping_options)
                .map(|_| ())
        };
        result.map_err(|err| VimError::msg(err.to_string()))
    }

    /// Removes the mapping of `lhs` in `modes`, as `:unmap` does, and says whether there was one in any of them.
    pub fn unmap(&mut self, modes: &str, lhs: &str, leader: &str, buffer: bool) -> VimResult<bool> {
        let modes = parse_modes(modes)?;
        let keys = parse_keys(lhs, leader);
        Ok(self.with_keymap(buffer, |table| table.delete(modes, &keys, false)))
    }

    /// Removes every mapping in `modes`, as `:mapclear` does, or the buffer's own with `buffer`.
    pub fn mapclear(&mut self, modes: &str, buffer: bool) -> VimResult {
        let modes = parse_modes(modes)?;
        self.with_keymap(buffer, |table| table.clear(modes));
        Ok(())
    }

    pub(crate) fn with_keymap<R>(&mut self, buffer: bool, run: impl FnOnce(&mut Keymap) -> R) -> R {
        if buffer {
            run(&mut self.buffer_mut().keymap)
        } else {
            run(&mut self.keymap.borrow_mut())
        }
    }

    /// The mappings in `modes`, in the order and the notation `:map` lists them: the buffer's own first, then the
    /// global ones, or with `buffer` the buffer's own alone. With `prefix`, only those whose keys start with it or
    /// start it.
    pub fn list_mappings(
        &self,
        modes: &str,
        prefix: Option<&str>,
        leader: &str,
        buffer: bool,
    ) -> VimResult<Vec<MappingListing>> {
        let modes = parse_modes(modes)?;
        let prefix = prefix
            .map(|text| parse_keys(text, leader))
            .unwrap_or_default();
        Ok(self.listing(modes, &prefix, buffer))
    }

    pub(crate) fn listing(
        &self,
        modes: MapModes,
        prefix: &[Key],
        buffer_only: bool,
    ) -> Vec<MappingListing> {
        let local = self.buffer().keymap.list(modes, prefix).into_iter();
        let mut lines: Vec<MappingListing> = local.map(|m| mapping_listing(m, true)).collect();
        if !buffer_only {
            let global = self.keymap.borrow();
            lines.extend(
                global
                    .list(modes, prefix)
                    .into_iter()
                    .map(|m| mapping_listing(m, false)),
            );
        }
        lines
    }

    /// Names the group of mappings that start with `prefix` in `modes`, for `which_key` to show after the prefix.
    pub fn name_group(&mut self, modes: &str, prefix: &str, name: &str, leader: &str) -> VimResult {
        let key = group_key(&parse_keys(prefix, leader));
        let modes = parse_modes(modes)?;
        let mut table = self.keymap.borrow_mut();
        for mode in modes.iter() {
            table.group_names[mode].insert(key.clone(), name.to_owned());
        }
        Ok(())
    }

    /// Gives the keys that start with `prefix` in `modes` to mappings alone, as an Emacs prefix key. Keys typed after it
    /// that no mapping continues are dropped with an error naming them, and the command typed so far is abandoned.
    pub fn reserve_prefix(&mut self, modes: &str, prefix: &str, leader: &str) -> VimResult {
        let keys = parse_keys(prefix, leader);
        let modes = parse_modes(modes)?;
        let mut table = self.keymap.borrow_mut();
        for mode in modes.iter() {
            table.reserved_prefixes[mode].push(keys.clone());
        }
        Ok(())
    }
}

fn parse_modes(spec: &str) -> VimResult<MapModes> {
    parse_map_modes(spec).map_err(|err| VimError::msg(err.to_string()))
}

pub(crate) fn group_key(keys: &[Key]) -> String {
    keys.iter()
        .map(Key::as_str)
        .collect::<Vec<_>>()
        .join("\u{1}")
}

fn mapping_listing(mapping: &keymap::Mapping, buffer: bool) -> MappingListing {
    MappingListing {
        modes: map_mode_chars(mapping.modes),
        lhs: format_map_keys(&mapping.lhs, true),
        rhs: if mapping.expr.is_some() {
            mapping.desc.clone().unwrap_or_else(|| "<expr>".to_owned())
        } else {
            format_map_keys(&mapping.rhs, false)
        },
        remap: if mapping.script {
            RemapMark::Script
        } else if mapping.noremap {
            RemapMark::NoRemap
        } else {
            RemapMark::Remap
        },
        buffer,
        desc: mapping.desc.clone(),
        mapping: mapping.clone(),
    }
}

type ActionCallback<H> = Box<dyn FnMut(&mut VimEngine<H>, &Command) -> VimResult>;
type ListenerCallback<H> = Box<dyn FnMut(&EngineCore, &H)>;

struct ActionEntry<H: Host> {
    run: Option<ActionCallback<H>>,
    repeatable: bool,
}

/// A Vim editing engine parameterized by a `Host` (defaulting to `DefaultHost`).
pub struct VimEngine<H: Host = DefaultHost> {
    pub core: EngineCore,
    pub host: H,
    action_handlers: HashMap<String, ActionEntry<H>>,
    listeners: Vec<Option<ListenerCallback<H>>>,
}

impl Default for VimEngine<DefaultHost> {
    fn default() -> Self {
        Self::new(EngineConfig::default())
    }
}

impl VimEngine<DefaultHost> {
    pub fn new(config: EngineConfig) -> Self {
        Self::with_host(config, DefaultHost)
    }

    pub fn from_text(text: &str) -> Self {
        Self::new(EngineConfig::with_text(text))
    }
}

impl<H: Host> VimEngine<H> {
    pub fn with_host(config: EngineConfig, host: H) -> Self {
        Self {
            core: EngineCore::new(config),
            host,
            action_handlers: HashMap::new(),
            listeners: Vec::new(),
        }
    }

    pub fn subscribe(&mut self, listener: impl FnMut(&EngineCore, &H) + 'static) -> usize {
        let id = self.listeners.len();
        self.listeners.push(Some(Box::new(listener)));
        id
    }

    pub fn unsubscribe(&mut self, id: usize) {
        if let Some(slot) = self.listeners.get_mut(id) {
            *slot = None;
        }
    }

    pub(crate) fn bump(&mut self) {
        let mut listeners = std::mem::take(&mut self.listeners);
        for slot in &mut listeners {
            if let Some(cb) = slot.as_mut() {
                cb(&self.core, &self.host);
            }
        }
        // Preserve any listeners added during callbacks
        let added = std::mem::replace(&mut self.listeners, listeners);
        self.listeners.extend(added);
    }

    pub fn fire(&mut self, event: &str, data: Option<&EventData>, buffer_id: Option<BufferId>) {
        let bid = buffer_id.unwrap_or_else(|| self.core.buffer_id());
        self.host.on_event(&mut self.core, event, bid, data);
    }

    pub fn define_action(
        &mut self,
        notation: &str,
        run: impl FnMut(&mut VimEngine<H>, &Command) -> VimResult + 'static,
        options: &ActionOptions,
    ) {
        let keys = parse_keys(notation, self.host.leader());
        let action: String = keys.iter().map(Key::as_str).collect();
        self.core.grammar.define(
            &keys,
            &action,
            options.normal,
            options.visual,
            options.argument,
        );
        self.action_handlers.insert(
            action,
            ActionEntry {
                run: Some(Box::new(run)),
                repeatable: options.repeatable,
            },
        );
    }

    pub fn map(&mut self, modes: &str, lhs: &str, rhs: &str, options: &MapOptions) -> VimResult {
        let leader = self.host.leader().to_owned();
        self.core.map(modes, lhs, rhs, &leader, options)
    }

    pub fn unmap(&mut self, modes: &str, lhs: &str, buffer: bool) -> VimResult<bool> {
        let leader = self.host.leader().to_owned();
        self.core.unmap(modes, lhs, &leader, buffer)
    }

    pub fn list_mappings(
        &self,
        modes: &str,
        prefix: Option<&str>,
        buffer: bool,
    ) -> VimResult<Vec<MappingListing>> {
        self.core
            .list_mappings(modes, prefix, self.host.leader(), buffer)
    }

    pub fn name_group(&mut self, modes: &str, prefix: &str, name: &str) -> VimResult {
        let leader = self.host.leader().to_owned();
        self.core.name_group(modes, prefix, name, &leader)
    }

    pub fn reserve_prefix(&mut self, modes: &str, prefix: &str) -> VimResult {
        let leader = self.host.leader().to_owned();
        self.core.reserve_prefix(modes, prefix, &leader)
    }

    pub(crate) fn has_custom_action(&self, name: &str) -> bool {
        self.action_handlers.contains_key(name)
    }

    pub(crate) fn is_custom_action_repeatable(&self, name: &str) -> bool {
        self.action_handlers
            .get(name)
            .is_some_and(|entry| entry.repeatable)
    }

    pub(crate) fn run_custom_action(&mut self, name: &str, command: &Command) -> VimResult<bool> {
        let Some(mut cb) = self
            .action_handlers
            .get_mut(name)
            .and_then(|entry| entry.run.take())
        else {
            return Ok(false);
        };
        let res = cb(self, command);
        if let Some(entry) = self.action_handlers.get_mut(name) {
            entry.run = Some(cb);
        }
        res?;
        Ok(true)
    }

    pub fn set_message(&mut self, text: &str) {
        if !text.is_empty() && self.host.capture_text(&[text.to_owned()]) {
            return;
        }
        self.core.message = if text.is_empty() {
            None
        } else {
            Some(Message {
                text: text.to_owned(),
                error: false,
            })
        };
    }

    pub fn set_error(&mut self, text: &str) {
        if !text.is_empty() {
            self.core.message_history.push(text.to_owned());
            if self.host.capture_text(&[text.to_owned()]) {
                return;
            }
        }
        self.core.message = if text.is_empty() {
            None
        } else {
            Some(Message {
                text: text.to_owned(),
                error: true,
            })
        };
    }

    pub fn show_output(&mut self, lines: Vec<String>) {
        if self.host.capture_text(&lines) {
            return;
        }
        if lines.len() <= 1 {
            let msg = lines.first().map_or("", String::as_str);
            self.set_message(msg);
            return;
        }
        self.core.output = Some(lines);
    }

    pub fn after_async(&mut self, work: impl FnOnce(&mut Self) -> VimResult) {
        if let Err(err) = work(self)
            && !err.message().is_empty()
        {
            self.set_error(err.message());
        }
        self.scroll_to_cursor();
        self.bump();
    }
}

impl<H: Host> Deref for VimEngine<H> {
    type Target = EngineCore;

    fn deref(&self) -> &Self::Target {
        &self.core
    }
}

impl<H: Host> DerefMut for VimEngine<H> {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.core
    }
}

// ============================================================================
// Shared pure helper functions used across engine submodules
// ============================================================================

pub(crate) fn is_special_delete_motion(m: MotionId) -> bool {
    matches!(
        m,
        MotionId::Simple(
            MotionName::Percent
                | MotionName::OpenParen
                | MotionName::CloseParen
                | MotionName::OpenBrace
                | MotionName::CloseBrace
        ) | MotionId::Backtick
            | MotionId::Slash
            | MotionId::Question
            | MotionId::N
            | MotionId::BigN
            | MotionId::Star
            | MotionId::Hash
            | MotionId::GStar
            | MotionId::GHash
    )
}

pub(crate) fn motion_uses_register_one(command: &Command) -> bool {
    matches!(
        &command.kind,
        CommandKind::Operator {
            target: Target::Motion { motion, .. },
            ..
        } if is_special_delete_motion(*motion)
            && !(*motion == MotionId::Simple(MotionName::Percent) && command.count.is_some())
    )
}

pub(crate) fn is_keeping_action(action: &str) -> bool {
    matches!(action, "x" | "X" | "D" | "C" | "s" | "S" | "Y")
}

pub(crate) fn is_changing_operator(op: OperatorId) -> bool {
    matches!(
        op,
        OperatorId::Delete
            | OperatorId::Change
            | OperatorId::ShiftLeft
            | OperatorId::ShiftRight
            | OperatorId::Reindent
            | OperatorId::ToggleCase
            | OperatorId::Lowercase
            | OperatorId::Uppercase
            | OperatorId::Rot13
            | OperatorId::Format
            | OperatorId::FormatKeep
    )
}

pub(crate) fn is_forgotten_mark(name: char) -> bool {
    name.is_ascii_lowercase() || matches!(name, '\'' | '^' | '.' | '"')
}

pub(crate) fn is_jump_motion(m: MotionId) -> bool {
    matches!(
        m,
        MotionId::Simple(
            MotionName::BigG
                | MotionName::Gg
                | MotionName::Percent
                | MotionName::OpenParen
                | MotionName::CloseParen
                | MotionName::OpenBrace
                | MotionName::CloseBrace
                | MotionName::BracketOpenParen
                | MotionName::BracketOpenBrace
                | MotionName::BracketCloseParen
                | MotionName::BracketCloseBrace
        ) | MotionId::Slash
            | MotionId::Question
            | MotionId::N
            | MotionId::BigN
            | MotionId::Star
            | MotionId::Hash
            | MotionId::GStar
            | MotionId::GHash
            | MotionId::BigH
            | MotionId::BigM
            | MotionId::BigL
            | MotionId::Backtick
            | MotionId::Quote
            | MotionId::Gs
            | MotionId::BigGs
            | MotionId::Zj
            | MotionId::Zk
            | MotionId::BracketOpenZ
            | MotionId::BracketCloseZ
            | MotionId::BracketOpenQuote
            | MotionId::BracketCloseQuote
            | MotionId::BracketOpenBacktick
            | MotionId::BracketCloseBacktick
    )
}

pub(crate) fn is_search_motion(m: MotionId) -> bool {
    matches!(
        m,
        MotionId::Slash
            | MotionId::Question
            | MotionId::N
            | MotionId::BigN
            | MotionId::Star
            | MotionId::Hash
            | MotionId::GStar
            | MotionId::GHash
    )
}

pub(crate) fn is_curswant_first(m: MotionId) -> bool {
    matches!(
        m,
        MotionId::Simple(
            MotionName::W
                | MotionName::BigW
                | MotionName::B
                | MotionName::BigB
                | MotionName::E
                | MotionName::BigE
                | MotionName::Ge
                | MotionName::BigGe
                | MotionName::OpenBrace
                | MotionName::CloseBrace
                | MotionName::OpenParen
                | MotionName::CloseParen
        ) | MotionId::Quote
            | MotionId::Backtick
            | MotionId::GQuote
            | MotionId::GBacktick
    )
}

pub(crate) fn is_failing_move(m: MotionId) -> bool {
    matches!(
        m,
        MotionId::Simple(
            MotionName::H
                | MotionName::L
                | MotionName::J
                | MotionName::K
                | MotionName::Plus
                | MotionName::Minus
                | MotionName::Space
                | MotionName::Backspace
        )
    )
}

pub(crate) fn is_repeatable_action(action: &str) -> bool {
    matches!(
        action,
        "x" | "<Del>"
            | "X"
            | "D"
            | "C"
            | "s"
            | "S"
            | "p"
            | "P"
            | "gp"
            | "gP"
            | "]p"
            | "[p"
            | "]P"
            | "[P"
            | "J"
            | "gJ"
            | "i"
            | "<Insert>"
            | "a"
            | "I"
            | "gI"
            | "A"
            | "o"
            | "O"
            | "R"
            | "~"
            | "<C-a>"
            | "<C-x>"
            | "r"
            | "ds"
            | "cs"
    )
}

pub(crate) fn kind_after_text_object(key: char, kind: VisualKind) -> VisualKind {
    if key == 'p' {
        return VisualKind::Line;
    }
    if matches!(key, 'w' | 'W' | '"' | '\'' | '`') {
        return if kind == VisualKind::Line {
            VisualKind::Char
        } else {
            kind
        };
    }
    VisualKind::Char
}

/// The name of an operator in the keys that type it.
pub(crate) const fn operator_name(op: OperatorId) -> &'static str {
    match op {
        OperatorId::Delete => "d",
        OperatorId::Change => "c",
        OperatorId::Yank => "y",
        OperatorId::ShiftLeft => "<",
        OperatorId::ShiftRight => ">",
        OperatorId::Reindent => "=",
        OperatorId::Filter => "!",
        OperatorId::ToggleCase => "g~",
        OperatorId::Lowercase => "gu",
        OperatorId::Uppercase => "gU",
        OperatorId::Rot13 => "g?",
        OperatorId::Format => "gq",
        OperatorId::FormatKeep => "gw",
        OperatorId::Comment => "gc",
        OperatorId::SurroundAdd => "ys",
        OperatorId::FoldCreate => "zf",
        OperatorId::OperatorFunc => "g@",
        OperatorId::Exchange => "cx",
    }
}

/// The operator or action a command runs, by the keys that type it.
pub(crate) fn command_name(command: &Command) -> Option<&str> {
    match &command.kind {
        CommandKind::Operator { op, .. } => Some(operator_name(*op)),
        CommandKind::Action { action, .. } => Some(action.as_str()),
        _ => None,
    }
}

/// Ends a Visual mode mapping run from Select mode, to return to Select mode.
pub(crate) const SELECT_KEY: Key = Key::new_static("<SelectMode>");

/// The Visual commands after which a Visual mapping run from Select mode does not select the area again.
pub(crate) const DROPS_RESELECT: &[&str] = &[
    "d", "c", "x", "X", "<Del>", "D", "s", "S", "C", "R", "I", "A", "gI", "r", "p", "P", "gp",
    "gP", "]p", "[p", "]P", "[P", "zf", "zo", "zO", "zc", "zC", "zd", "zD",
];

/// The Normal mode commands that drop it too.
pub(crate) const NORMAL_DROPS_RESELECT: &[&str] = &["d", "c", "zf", "x", "X", "D", "s", "S", "C"];

/// The Visual mode operators other than a delete, which work on a linewise Select mode area as characters.
pub(crate) const SELECT_LINES_AS_CHARACTERS: &[&str] = &[
    "c", "s", "y", "<", ">", "=", "!", "~", "u", "U", "g~", "gu", "gU", "g?", "gq", "gw", "zf",
    "J", "gJ", "r", "<C-a>", "<C-x>", "g<C-a>", "g<C-x>",
];

/// The Visual commands that delete the area through `op_delete()`, which uses the Select mode register.
pub(crate) const SELECT_DELETES: &[&str] = &["d", "c", "x", "X", "<Del>", "D", "s", "S", "C", "R"];

pub(crate) fn is_reselecting_action(action: &str) -> bool {
    matches!(
        action,
        "gp" | "gP"
            | "x"
            | "<Del>"
            | "X"
            | "D"
            | "Y"
            | "s"
            | "C"
            | "R"
            | "S"
            | "p"
            | "P"
            | "]p"
            | "[p"
            | "]P"
            | "[P"
            | "J"
            | "gJ"
            | "u"
            | "U"
            | "~"
            | "r"
            | "I"
            | "A"
            | "<C-a>"
            | "<C-x>"
            | "g<C-a>"
            | "g<C-x>"
            | ":"
    )
}

pub(crate) fn surround_pair(ch: &str) -> (&str, &str) {
    match ch {
        "(" => ("( ", " )"),
        ")" | "b" => ("(", ")"),
        "{" => ("{ ", " }"),
        "}" | "B" => ("{", "}"),
        "[" => ("[ ", " ]"),
        "]" | "r" => ("[", "]"),
        "<" | ">" | "a" => ("<", ">"),
        other => (other, other),
    }
}

/// Vim's `<Home>`, `g0` and `g^` move as `0` and `^` do but, unlike them, leave closed folds closed.
pub(crate) fn motion_fold_open_reason(command: &Command, motion: MotionId) -> &'static str {
    let keys = if command.register.is_some() {
        command.keys.get(2..).unwrap_or_default()
    } else {
        &command.keys[..]
    };
    let [.., before, last] = keys else {
        return if keys.last().is_some_and(|k| k == "<Home>") {
            "none"
        } else {
            fold_open_reason(motion)
        };
    };
    if last == "<Home>" || (before == "g" && (last == "0" || last == "^")) {
        "none"
    } else {
        fold_open_reason(motion)
    }
}

fn fold_open_reason(motion: MotionId) -> &'static str {
    match motion {
        MotionId::Simple(MotionName::BigG | MotionName::Gg) => "jump",
        MotionId::Simple(
            MotionName::J
            | MotionName::K
            | MotionName::Plus
            | MotionName::Minus
            | MotionName::Underscore,
        )
        | MotionId::Gj
        | MotionId::Gk
        | MotionId::ScreenJ
        | MotionId::ScreenK
        | MotionId::BigH
        | MotionId::BigM
        | MotionId::BigL
        | MotionId::Zj
        | MotionId::Zk => "vertical",
        MotionId::Slash
        | MotionId::Question
        | MotionId::N
        | MotionId::BigN
        | MotionId::Star
        | MotionId::Hash
        | MotionId::GStar
        | MotionId::GHash
        | MotionId::Gd
        | MotionId::BigGd => "search",
        MotionId::Quote
        | MotionId::Backtick
        | MotionId::GQuote
        | MotionId::GBacktick
        | MotionId::BracketOpenQuote
        | MotionId::BracketCloseQuote
        | MotionId::BracketOpenBacktick
        | MotionId::BracketCloseBacktick => "mark",
        MotionId::Simple(MotionName::Percent) => "percent",
        MotionId::Simple(
            MotionName::OpenParen
            | MotionName::CloseParen
            | MotionName::OpenBrace
            | MotionName::CloseBrace
            | MotionName::BracketOpenParen
            | MotionName::BracketOpenBrace
            | MotionName::BracketCloseParen
            | MotionName::BracketCloseBrace,
        ) => "block",
        MotionId::Simple(
            MotionName::H
            | MotionName::L
            | MotionName::Backspace
            | MotionName::Space
            | MotionName::Dollar
            | MotionName::Zero
            | MotionName::Caret
            | MotionName::W
            | MotionName::BigW
            | MotionName::B
            | MotionName::BigB
            | MotionName::E
            | MotionName::BigE,
        )
        | MotionId::G0
        | MotionId::GCaret
        | MotionId::ScreenDollar
        | MotionId::F
        | MotionId::BigF
        | MotionId::T
        | MotionId::BigT
        | MotionId::Semicolon
        | MotionId::Comma => "hor",
        _ => "none",
    }
}

pub(crate) fn plural(n: usize, word: &str) -> String {
    format!("{n} {word}{}", if n == 1 { "" } else { "s" })
}

pub(crate) fn time_ago(time: u64) -> String {
    if time == 0 {
        return "original".to_owned();
    }
    let now = EngineCore::now_ms();
    let seconds = now.saturating_sub(time) / 1000;
    if seconds < 100 {
        return format!("{} ago", plural(seconds as usize, "second"));
    }
    let total_secs = (time / 1000) % 86400;
    let h = total_secs / 3600;
    let m = (total_secs % 3600) / 60;
    let s = total_secs % 60;
    format!("{h:02}:{m:02}:{s:02}")
}

pub(crate) fn place_of(values: &[usize], value: usize) -> usize {
    values.binary_search(&value).map_or(0, |idx| idx + 1)
}

pub(crate) fn summarize_patch(patch: &Patch) -> String {
    let Some(change) = patch.first() else {
        return String::new();
    };
    let describe = |text: &str| {
        let short = if text.chars().count() > 20 {
            let cut: String = text.chars().take(20).collect();
            format!("{cut}\u{2026}")
        } else {
            text.to_owned()
        };
        serde_json::to_string(&short).unwrap_or_else(|_| format!("\"{short}\""))
    };
    let what = if !change.new_text.is_empty() && change.old_text.is_empty() {
        format!("+{}", describe(&change.new_text))
    } else if !change.old_text.is_empty() && change.new_text.is_empty() {
        format!("-{}", describe(&change.old_text))
    } else {
        format!(
            "{}\u{2192}{}",
            describe(&change.old_text),
            describe(&change.new_text)
        )
    };
    let extra = if patch.len() > 1 {
        format!(" (+{})", patch.len() - 1)
    } else {
        String::new()
    };
    format!("line {} {what}{extra}", change.start.row + 1)
}

pub(crate) fn jump_arg_length(id: MotionId) -> usize {
    if id == MotionId::Gs { 2 } else { 1 }
}

pub(crate) fn describe_rhs(rhs: &[Key]) -> String {
    let text: String = rhs.iter().map(Key::as_str).collect();
    if let Some(inner) = text
        .strip_prefix("<Cmd>")
        .and_then(|r| r.strip_suffix("<CR>"))
    {
        return format!(":{inner}");
    }
    text.replace(' ', "<Space>")
}

pub(crate) fn display_key(key: &Key) -> String {
    if key == " " {
        "<Space>".to_owned()
    } else {
        display_keys(std::slice::from_ref(key))
    }
}

pub(crate) fn undo_entries(
    change: &Change,
    line_length: usize,
    line_count: usize,
) -> Vec<UndoEntry> {
    let breaks = |text: &str| text.matches('\n').count();
    let at_end = change.start.col == line_length;
    let only_starts_nl = (change.old_text.is_empty() || change.old_text.starts_with('\n'))
        && (change.new_text.is_empty() || change.new_text.starts_with('\n'));
    if at_end && only_starts_nl {
        let tail = UndoEntry {
            top: change.start.row + 1,
            old_size: breaks(&change.old_text),
            new_size: breaks(&change.new_text),
        };
        if change.start.row + breaks(&change.old_text) != line_count.saturating_sub(1) {
            return vec![tail];
        }
        return vec![
            UndoEntry {
                top: change.start.row,
                old_size: 1,
                new_size: 1,
            },
            tail,
        ];
    }
    let only_ends_nl = (change.old_text.is_empty() || change.old_text.ends_with('\n'))
        && (change.new_text.is_empty() || change.new_text.ends_with('\n'));
    if change.start.col == 0 && only_ends_nl {
        return vec![UndoEntry {
            top: change.start.row,
            old_size: breaks(&change.old_text),
            new_size: breaks(&change.new_text),
        }];
    }
    vec![UndoEntry {
        top: change.start.row,
        old_size: breaks(&change.old_text) + 1,
        new_size: breaks(&change.new_text) + 1,
    }]
}

pub(crate) fn change_entries(change: &Change, lines: &[String], undo: bool) -> Vec<UndoEntry> {
    if !undo {
        return undo_entries(change, char_len(&lines[change.start.row]), lines.len());
    }
    let end = change_end(change);
    let length_after = if let Some(first_break) = change.new_text.find('\n') {
        change.start.col + char_len(&change.new_text[..first_break])
    } else {
        change.start.col
            + char_len(&change.new_text)
            + char_len(&lines[end.row]).saturating_sub(end.col)
    };
    let count_after = lines.len() - (end.row - change.start.row)
        + end_of_inserted(change.start, &change.new_text).row
        - change.start.row;
    undo_entries(&invert_change(change), length_after, count_after)
        .into_iter()
        .map(|entry| UndoEntry {
            top: entry.top,
            old_size: entry.new_size,
            new_size: entry.old_size,
        })
        .collect()
}

pub(crate) fn typed_text(keys: &[Key]) -> String {
    let mut out = String::new();
    for key in keys {
        let s = key.as_str();
        if let Some(rest) = s.strip_prefix(LITERAL) {
            out.push_str(rest);
        } else {
            let text = keys_to_text(std::slice::from_ref(key));
            if text == "\r" && s != "\r" {
                out.push('\n');
            } else {
                out.push_str(&text);
            }
        }
    }
    out
}

pub(crate) fn is_word_char(ch: char) -> bool {
    ch.is_alphanumeric() || ch == '_'
}

pub(crate) fn literal_text(key: &Key) -> String {
    if key.single_char().is_some() {
        return key.as_str().to_owned();
    }
    match key.as_str() {
        "<Tab>" => "\t".to_owned(),
        "<CR>" => "\r".to_owned(),
        "<Esc>" => "\x1b".to_owned(),
        _ => {
            let text = keys_to_text(std::slice::from_ref(key));
            let is_private = text
                .chars()
                .next()
                .is_some_and(|c| text.chars().count() == 1 && (c as u32) >= 0xe000);
            if is_private || key == "<BS>" {
                key.as_str().to_owned()
            } else {
                text
            }
        }
    }
}

pub(crate) fn rot13(text: &str) -> String {
    text.chars()
        .map(|ch| {
            if ch.is_ascii_uppercase() {
                char::from(((ch as u8 - b'A' + 13) % 26) + b'A')
            } else if ch.is_ascii_lowercase() {
                char::from(((ch as u8 - b'a' + 13) % 26) + b'a')
            } else {
                ch
            }
        })
        .collect()
}

pub(crate) fn apply_case_op(op: OperatorId, text: &str) -> String {
    match op {
        OperatorId::Lowercase => to_lower(text),
        OperatorId::Uppercase => to_upper(text),
        OperatorId::ToggleCase => toggle_case(text),
        OperatorId::Rot13 => rot13(text),
        _ => text.to_owned(),
    }
}

pub(crate) fn push_history(history: &mut Vec<String>, entry: String) {
    if let Some(idx) = history.iter().position(|e| e == &entry) {
        history.remove(idx);
    }
    history.push(entry);
    if history.len() > 200 {
        history.remove(0);
    }
}

pub(crate) fn parse_search_offset(text: &str) -> (SearchOffset, &str) {
    let bytes = text.as_bytes();
    let mut at = 0usize;
    let mut line = false;
    let mut end = false;
    if let Some(&b0) = bytes.first() {
        if matches!(b0, b'+' | b'-' | b'0'..=b'9') {
            line = true;
        } else if matches!(b0, b'e' | b's' | b'b') {
            end = b0 == b'e';
            at = 1;
        }
    }
    let mut n: isize = 0;
    if let Some(&first) = bytes.get(at)
        && matches!(first, b'+' | b'-' | b'0'..=b'9')
    {
        if first.is_ascii_digit() || bytes.get(at + 1).is_some_and(u8::is_ascii_digit) {
            let start = at;
            at += 1;
            while bytes.get(at).is_some_and(u8::is_ascii_digit) {
                at += 1;
            }
            n = text[start..at].parse().unwrap_or(0);
        } else {
            n = if first == b'-' { -1 } else { 1 };
            at += 1;
        }
    }
    let offset = if line {
        SearchOffset {
            kind: SearchOffsetType::Line,
            n,
        }
    } else if end {
        SearchOffset {
            kind: SearchOffsetType::End,
            n,
        }
    } else if n != 0 {
        SearchOffset {
            kind: SearchOffsetType::Start,
            n,
        }
    } else {
        SearchOffset::default()
    };
    (offset, &text[at..])
}

pub(crate) fn find_forward_bytes(
    regex: &VimRegex,
    text: &str,
    after_byte: isize,
) -> Option<(usize, usize)> {
    let mut from = (after_byte + 1).max(0) as usize;
    while from <= text.len() {
        let range = regex.find_at(text, from)?;
        if (range.start as isize) > after_byte {
            return Some((range.start, range.end - range.start));
        }
        let step = text[range.start..].chars().next().map_or(1, char::len_utf8);
        from = range.start + step;
    }
    None
}

pub(crate) fn find_backward_bytes(
    regex: &VimRegex,
    text: &str,
    before_byte: usize,
) -> Option<(usize, usize)> {
    let mut from = 0usize;
    let mut found = None;
    while from <= text.len() {
        let Some(range) = regex.find_at(text, from) else {
            break;
        };
        if range.start >= before_byte {
            break;
        }
        found = Some((range.start, range.end - range.start));
        let step = text[range.start..].chars().next().map_or(1, char::len_utf8);
        from = range.start + step;
    }
    found
}

pub(crate) fn is_count_and_register(keys: &[Key]) -> bool {
    let mut i = 0;
    let skip_count = |i: &mut usize| {
        if keys.get(*i).is_some_and(|k| k == "0") {
            return;
        }
        while let Some(k) = keys.get(*i) {
            if k.as_str().len() == 1 && k.as_str().as_bytes()[0].is_ascii_digit() {
                *i += 1;
            } else {
                break;
            }
        }
    };
    skip_count(&mut i);
    if keys.get(i).is_some_and(|k| k == "\"") {
        if i + 1 >= keys.len() {
            return false;
        }
        i += 2;
        skip_count(&mut i);
    }
    i == keys.len()
}

const OPERATOR_KEYS: &[&str] = &[
    "d", "c", "y", "<", ">", "=", "!", "g~", "gu", "gU", "g?", "gq", "gw", "zf", "g@",
];

fn pending_vim_mode(keys: &[Key], tildeop: bool) -> String {
    let mut i = 0usize;
    let skip_count = |i: &mut usize| {
        while let Some(k) = keys.get(*i) {
            let s = k.as_str();
            let is_1_9 = s.len() == 1 && (b'1'..=b'9').contains(&s.as_bytes()[0]);
            let is_mid_0 = *i > 0
                && s == "0"
                && keys.get(*i - 1).is_some_and(|p| {
                    p.as_str().len() == 1 && p.as_str().as_bytes()[0].is_ascii_digit()
                });
            if is_1_9 || is_mid_0 {
                *i += 1;
            } else {
                break;
            }
        }
    };
    skip_count(&mut i);
    if keys.get(i).is_some_and(|k| k == "\"") {
        i += 2;
    }
    skip_count(&mut i);
    let op = OPERATOR_KEYS
        .iter()
        .chain(tildeop.then_some(&"~"))
        .find(|&&o| {
            o.chars()
                .enumerate()
                .all(|(n, ch)| keys.get(i + n).is_some_and(|k| k.single_char() == Some(ch)))
        });
    let Some(&op) = op else {
        return "n".to_owned();
    };
    i += op.len();
    skip_count(&mut i);
    match keys.get(i).map(Key::as_str) {
        Some("v") => "nov".to_owned(),
        Some("V") => "noV".to_owned(),
        Some("<C-v>") => "no\x16".to_owned(),
        _ => "no".to_owned(),
    }
}
