//! A table of key mappings with Vim's `:map` semantics.

use std::collections::HashMap;
use std::fmt;
use std::ops::{Index, IndexMut};
use std::rc::Rc;

use crate::keys::{Key, keys_to_text};

/// A mode a mapping applies in, by the letter of its `:map` command: Normal, Visual, Select, Operator-pending, Insert,
/// Command-line, language (`:lmap`) and Terminal.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum MapMode {
    Normal,
    Visual,
    Select,
    OperatorPending,
    Insert,
    Command,
    Language,
    Terminal,
}

impl MapMode {
    pub const ALL: [Self; 8] = [
        Self::Normal,
        Self::Visual,
        Self::Select,
        Self::OperatorPending,
        Self::Insert,
        Self::Command,
        Self::Language,
        Self::Terminal,
    ];

    /// The letter of the mode's `:map` command.
    pub const fn letter(self) -> char {
        match self {
            Self::Normal => 'n',
            Self::Visual => 'x',
            Self::Select => 's',
            Self::OperatorPending => 'o',
            Self::Insert => 'i',
            Self::Command => 'c',
            Self::Language => 'l',
            Self::Terminal => 't',
        }
    }

    pub fn from_letter(letter: char) -> Option<Self> {
        Self::ALL.into_iter().find(|mode| mode.letter() == letter)
    }

    const fn bit(self) -> u8 {
        1 << self as u8
    }
}

/// A set of modes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct MapModes(u8);

impl MapModes {
    pub const NONE: Self = Self(0);
    /// What `:map` covers: Normal, Visual, Select and Operator-pending.
    pub const NVO: Self = Self(
        MapMode::Normal.bit()
            | MapMode::Visual.bit()
            | MapMode::Select.bit()
            | MapMode::OperatorPending.bit(),
    );

    pub const fn only(mode: MapMode) -> Self {
        Self(mode.bit())
    }

    pub const fn contains(self, mode: MapMode) -> bool {
        self.0 & mode.bit() != 0
    }

    pub const fn overlaps(self, other: Self) -> bool {
        self.0 & other.0 != 0
    }

    pub const fn is_empty(self) -> bool {
        self.0 == 0
    }

    #[must_use]
    pub const fn union(self, other: Self) -> Self {
        Self(self.0 | other.0)
    }

    #[must_use]
    pub const fn without(self, other: Self) -> Self {
        Self(self.0 & !other.0)
    }

    pub fn insert(&mut self, mode: MapMode) {
        self.0 |= mode.bit();
    }

    pub fn iter(self) -> impl Iterator<Item = MapMode> {
        MapMode::ALL
            .into_iter()
            .filter(move |&mode| self.contains(mode))
    }

    const fn contains_all(self, other: Self) -> bool {
        self.0 & other.0 == other.0
    }
}

impl From<MapMode> for MapModes {
    fn from(mode: MapMode) -> Self {
        Self::only(mode)
    }
}

impl FromIterator<MapMode> for MapModes {
    fn from_iter<I: IntoIterator<Item = MapMode>>(iter: I) -> Self {
        iter.into_iter()
            .fold(Self::NONE, |modes, mode| modes.union(mode.into()))
    }
}

/// The error for a letter that names no mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct UnknownMapMode(pub char);

impl fmt::Display for UnknownMapMode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Unknown map mode: {}", self.0)
    }
}

impl std::error::Error for UnknownMapMode {}

/// The modes a mode string names, in the letters of the `:map` commands: `v` is Visual and Select, `!` is Insert and
/// Command-line, and an empty string is what `:map` covers, Normal, Visual, Select and Operator-pending.
pub fn parse_map_modes(spec: &str) -> Result<MapModes, UnknownMapMode> {
    if spec.is_empty() {
        return Ok(MapModes::NVO);
    }
    let mut modes = MapModes::NONE;
    for letter in spec.chars() {
        match letter {
            'v' => {
                modes.insert(MapMode::Visual);
                modes.insert(MapMode::Select);
            }
            '!' => {
                modes.insert(MapMode::Insert);
                modes.insert(MapMode::Command);
            }
            _ => modes.insert(MapMode::from_letter(letter).ok_or(UnknownMapMode(letter))?),
        }
    }
    Ok(modes)
}

/// A value for each mode.
#[derive(Debug, Clone, Default)]
pub struct PerMode<T>([T; 8]);

impl<T> Index<MapMode> for PerMode<T> {
    type Output = T;

    fn index(&self, mode: MapMode) -> &T {
        &self.0[mode as usize]
    }
}

impl<T> IndexMut<MapMode> for PerMode<T> {
    fn index_mut(&mut self, mode: MapMode) -> &mut T {
        &mut self.0[mode as usize]
    }
}

/// An `<expr>` mapping's source of keys.
#[derive(Clone)]
pub enum MapExpr {
    /// The expression whose value gives the keys.
    Expression(String),
    /// A host's function that gives the keys in key notation each time the mapping expands.
    Function(Rc<dyn Fn() -> String>),
}

impl fmt::Debug for MapExpr {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Expression(text) => f.debug_tuple("Expression").field(text).finish(),
            Self::Function(_) => f.write_str("Function(..)"),
        }
    }
}

#[derive(Debug, Clone)]
pub struct Mapping {
    pub lhs: Vec<Key>,
    pub rhs: Vec<Key>,
    /// The modes the mapping applies in. Mapping the same keys in some of them again takes those modes away from it.
    pub modes: MapModes,
    pub noremap: bool,
    /// Made with `<script>`, which remaps only script-local mappings, so with no scripts it remaps nothing.
    pub script: bool,
    /// Runs as soon as its keys are typed, rather than waiting to see whether a longer mapping follows.
    pub nowait: bool,
    /// Hides the command line its keys type, and the search pattern they echo.
    pub silent: bool,
    /// For `<expr>` mappings.
    pub expr: Option<MapExpr>,
    /// What `which_key` and listings show for the mapping, in place of its keys.
    pub desc: Option<String>,
    /// The keys start with a control character typed as it is rather than in key notation, which Vim keeps without the
    /// modifier form `<C-o>` gets, and so lists among the control characters.
    pub literal_first: bool,
}

#[derive(Debug, Clone, Default)]
pub struct MappingOptions {
    pub noremap: bool,
    pub script: bool,
    pub nowait: bool,
    pub silent: bool,
    /// Fails with E227 when the keys are already mapped in one of the modes, as `<unique>` does.
    pub unique: bool,
    pub expr: Option<MapExpr>,
    pub desc: Option<String>,
    pub literal_first: bool,
}

/// How `:map` marks whether a mapping's right-hand side is remapped.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RemapMark {
    /// A blank: the right-hand side is remapped.
    Remap,
    /// `*`: the right-hand side is not remapped.
    NoRemap,
    /// `&`: made with `<script>`.
    Script,
}

impl RemapMark {
    pub const fn symbol(self) -> char {
        match self {
            Self::Remap => ' ',
            Self::NoRemap => '*',
            Self::Script => '&',
        }
    }
}

/// One line of a mapping listing, in the columns `:map` shows.
#[derive(Debug, Clone)]
pub struct MappingListing {
    /// The modes, as `:map` abbreviates them: a blank for Normal, Visual, Select and Operator-pending, `!`, `v` and the rest.
    pub modes: String,
    pub lhs: String,
    pub rhs: String,
    pub remap: RemapMark,
    /// True for a buffer-local mapping, which `:map` marks with `@`.
    pub buffer: bool,
    pub desc: Option<String>,
    pub mapping: Mapping,
}

/// Keys that are the same key to a terminal, so a mapping of one is typed with the other.
pub fn canonical_key(key: &str) -> &str {
    match key {
        "<C-i>" => "<Tab>",
        "<C-m>" => "<CR>",
        "<C-[>" => "<Esc>",
        other => other,
    }
}

pub fn same_key(a: Option<&Key>, b: Option<&Key>) -> bool {
    matches!((a, b), (Some(a), Some(b)) if canonical_key(a.as_str()) == canonical_key(b.as_str()))
}

/// How many keys at the start of `a` and `b` are the same key.
pub fn common_prefix(a: &[Key], b: &[Key]) -> usize {
    a.iter()
        .zip(b)
        .take_while(|(a, b)| same_key(Some(a), Some(b)))
        .count()
}

fn prefix_equal(a: &[Key], b: &[Key]) -> bool {
    common_prefix(a, b) == a.len().min(b.len())
}

fn same_keys(a: &[Key], b: &[Key]) -> bool {
    a.len() == b.len() && prefix_equal(a, b)
}

/// Why a mapping could not be made.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum KeymapError {
    /// `<unique>` and the keys are already mapped, with the keys as `:map` shows them.
    MappingExists(String),
}

impl fmt::Display for KeymapError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::MappingExists(lhs) => write!(f, "E227: Mapping already exists for {lhs}"),
        }
    }
}

impl std::error::Error for KeymapError {}

/// A table of mappings, kept the way Vim keeps its mapping blocks: each mapping covers a set of modes, the latest one
/// comes first, and mapping or unmapping keys in some modes takes those modes away from the mappings that had them.
/// Engines can share one table of global mappings; buffer-local mappings live in a table of the buffer's own.
#[derive(Debug, Clone, Default)]
pub struct Keymap {
    entries: Vec<Mapping>,
    version: u64,
    /// The names `name_group` gave to mapping prefixes, by mode and prefix.
    pub group_names: PerMode<HashMap<String, String>>,
    /// The prefixes `reserve_prefix` gave to mappings alone, by mode.
    pub reserved_prefixes: PerMode<Vec<Vec<Key>>>,
}

impl Keymap {
    pub fn new() -> Self {
        Self::default()
    }

    /// Bumped by every change, so a cache of the table can tell it is stale.
    pub const fn version(&self) -> u64 {
        self.version
    }

    /// Every mapping, the latest first, which is the order Vim tries them in.
    pub fn mappings(&self) -> &[Mapping] {
        &self.entries
    }

    /// Whether any mapping applies in one of `modes`.
    pub fn covers(&self, modes: MapModes) -> bool {
        self.entries
            .iter()
            .any(|mapping| mapping.modes.overlaps(modes))
    }

    /// The mapping of exactly `lhs` in one of `modes`, if any.
    pub fn find(&self, modes: MapModes, lhs: &[Key]) -> Option<&Mapping> {
        self.entries
            .iter()
            .find(|mapping| mapping.modes.overlaps(modes) && same_keys(&mapping.lhs, lhs))
    }

    /// Maps `lhs` to `rhs` in `modes`, as `:map` does. A mapping of the same keys loses those modes, and is reused when it
    /// has none left. Mappings whose keys only start the same way stay. Fails with E227 for `unique` when the keys are mapped.
    pub fn set(
        &mut self,
        modes: MapModes,
        lhs: &[Key],
        rhs: &[Key],
        options: MappingOptions,
    ) -> Result<&Mapping, KeymapError> {
        if options.unique
            && let Some(existing) = self.find(modes, lhs)
        {
            return Err(KeymapError::MappingExists(format_map_keys(
                &existing.lhs,
                true,
            )));
        }
        let mut fresh = Some(Mapping {
            lhs: lhs.to_vec(),
            rhs: rhs.to_vec(),
            modes,
            noremap: options.noremap || options.script,
            script: options.script,
            nowait: options.nowait,
            silent: options.silent,
            expr: options.expr,
            desc: options.desc,
            literal_first: options.literal_first,
        });
        let mut reused: Option<usize> = None;
        let mut i = 0;
        while i < self.entries.len() {
            let mapping = &mut self.entries[i];
            if !mapping.modes.overlaps(modes) || !same_keys(&mapping.lhs, lhs) {
                i += 1;
                continue;
            }
            mapping.modes = mapping.modes.without(modes);
            if !mapping.modes.is_empty() {
                i += 1;
                continue;
            }
            if let Some(replacement) = fresh.take_if(|_| reused.is_none()) {
                // Vim reuses the block with its keys as they were stored, so it keeps its place in the listing.
                *mapping = Mapping {
                    lhs: std::mem::take(&mut mapping.lhs),
                    literal_first: mapping.literal_first,
                    ..replacement
                };
                reused = Some(i);
                i += 1;
                continue;
            }
            self.entries.remove(i);
        }
        self.version += 1;
        let index = reused.unwrap_or_else(|| {
            self.entries.extend(fresh);
            self.entries.rotate_right(1);
            0
        });
        Ok(&self.entries[index])
    }

    /// Takes `modes` away from the mapping of exactly `lhs`, as `:unmap` does, and drops it when no mode is left. With
    /// `or_rhs`, when no mapping has those keys, takes them from the mappings whose right-hand side they are. Says
    /// whether there was a mapping to take.
    pub fn delete(&mut self, modes: MapModes, lhs: &[Key], or_rhs: bool) -> bool {
        let sides: &[bool] = if or_rhs { &[true, false] } else { &[true] };
        for &by_lhs in sides {
            let mut found = false;
            self.entries.retain_mut(|mapping| {
                let keys = if by_lhs { &mapping.lhs } else { &mapping.rhs };
                if !mapping.modes.overlaps(modes) || !same_keys(keys, lhs) {
                    return true;
                }
                found = true;
                mapping.modes = mapping.modes.without(modes);
                !mapping.modes.is_empty()
            });
            if found {
                self.version += 1;
                return true;
            }
        }
        false
    }

    /// Takes `modes` away from every mapping, as `:mapclear` does.
    pub fn clear(&mut self, modes: MapModes) {
        self.entries.retain_mut(|mapping| {
            mapping.modes = mapping.modes.without(modes);
            !mapping.modes.is_empty()
        });
        self.version += 1;
    }

    /// The mappings in one of `modes`, in the order `:map` lists them, and with `prefix` only those whose keys start with
    /// it or start it.
    pub fn list(&self, modes: MapModes, prefix: &[Key]) -> Vec<&Mapping> {
        let mut shown: Vec<&Mapping> = self
            .entries
            .iter()
            .filter(|mapping| {
                mapping.modes.overlaps(modes)
                    && (prefix.is_empty() || prefix_equal(&mapping.lhs, prefix))
            })
            .collect();
        shown.sort_by_key(|mapping| listing_bucket(mapping));
        shown
    }
}

/// Vim keeps its mappings in 256 lists by the first byte of their keys, flipping the top bit for Insert, Command-line
/// and language mappings (`MAP_HASH` in map.c), and lists them list by list.
fn listing_bucket(mapping: &Mapping) -> u32 {
    let byte = mapping
        .lhs
        .first()
        .map_or(0, |key| first_byte(key, mapping.literal_first));
    let normalish = MapModes::from_iter([
        MapMode::Normal,
        MapMode::Visual,
        MapMode::Select,
        MapMode::OperatorPending,
        MapMode::Terminal,
    ]);
    if mapping.modes.overlaps(normalish) {
        byte
    } else {
        byte ^ 0x80
    }
}

fn first_byte(key: &Key, literal: bool) -> u32 {
    if key.single_char().is_some() {
        return u32::from(key.as_str().as_bytes().first().copied().unwrap_or(0));
    }
    if literal {
        return match keys_to_text(std::slice::from_ref(key))
            .encode_utf16()
            .next()
        {
            Some(unit) if unit != 0 => u32::from(unit),
            _ => 0x80,
        };
    }
    match key.as_str() {
        "<Esc>" => 0x1b,
        "<CR>" => 0x0d,
        "<Tab>" => 0x09,
        _ => 0x80,
    }
}

/// The modes of a mapping as `:map` abbreviates them (`map_mode_to_chars()` in map.c).
pub fn map_mode_chars(modes: MapModes) -> String {
    let has = |mode| modes.contains(mode);
    if has(MapMode::Insert) && has(MapMode::Command) {
        return "!".to_owned();
    }
    for (mode, letter) in [
        (MapMode::Insert, "i"),
        (MapMode::Language, "l"),
        (MapMode::Command, "c"),
    ] {
        if has(mode) {
            return letter.to_owned();
        }
    }
    if modes.contains_all(MapModes::NVO) {
        return " ".to_owned();
    }
    let mut chars = String::new();
    if has(MapMode::Normal) {
        chars.push('n');
    }
    if has(MapMode::OperatorPending) {
        chars.push('o');
    }
    if has(MapMode::Terminal) {
        chars.push('t');
    }
    if has(MapMode::Visual) && has(MapMode::Select) {
        chars.push('v');
    } else {
        if has(MapMode::Visual) {
            chars.push('x');
        }
        if has(MapMode::Select) {
            chars.push('s');
        }
    }
    chars
}

/// Keys as `:map` shows them (`msg_outtrans_special()` in message.c): special keys and control characters in angle
/// brackets, and a space as `<Space>` in a left-hand side or at either end of a right-hand side.
pub fn format_map_keys(keys: &[Key], lhs: bool) -> String {
    if keys.is_empty() {
        return if lhs {
            String::new()
        } else {
            "<Nop>".to_owned()
        };
    }
    let mut out = String::new();
    for (i, key) in keys.iter().enumerate() {
        let text = key.as_str();
        match text {
            " " => out.push_str(if lhs || i == 0 || i == keys.len() - 1 {
                "<Space>"
            } else {
                " "
            }),
            "\x7f" => out.push_str("^?"),
            _ if key.single_char().is_some() => out.push_str(text),
            "<C-j>" if !lhs => out.push_str("<NL>"),
            "<C-i>" if !lhs => out.push_str("<Tab>"),
            "<C-m>" if !lhs => out.push_str("<CR>"),
            "<C-@>" if !lhs => out.push_str("<Nul>"),
            _ => match text
                .strip_prefix("<C-")
                .and_then(|rest| rest.strip_suffix('>'))
            {
                Some(inner) if inner.chars().count() == 1 && inner != "\n" => {
                    out.push_str("<C-");
                    out.extend(inner.chars().flat_map(char::to_uppercase));
                    out.push('>');
                }
                _ => out.push_str(text),
            },
        }
    }
    out
}

/// The line `:map` shows for a mapping (`showmap()` in map.c).
pub fn format_mapping_line(entry: &MappingListing) -> String {
    let width = entry.lhs.chars().count();
    format!(
        "{modes:<3}{lhs}{pad}{remap}{buffer}{rhs}",
        modes = entry.modes,
        lhs = entry.lhs,
        pad = " ".repeat(12usize.saturating_sub(width).max(1)),
        remap = entry.remap.symbol(),
        buffer = if entry.buffer { '@' } else { ' ' },
        rhs = entry.rhs,
    )
}
