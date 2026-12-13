use std::collections::HashMap;

use smol_str::SmolStr;

use crate::algebra::folds::{closed_at, folds_at};
use crate::algebra::view::{
    LineOptions, ScreenLine, StyledText, char_width, column_at, display_column, filler_before,
    first_width_of, window_column,
};
use crate::chars::{char_at, char_start, display_text, is_composing};
use crate::doc::Doc;
use crate::engine::{EngineCore, Host, VimEngine, WindowView};
use crate::utf8::{char_len, char_to_byte, slice_chars, slice_from_char};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Cell {
    pub fg: SmolStr,
    pub bg: SmolStr,
    pub bold: bool,
    pub italic: bool,
    pub underline: bool,
}

impl Cell {
    pub fn new(fg: impl Into<SmolStr>, bg: impl Into<SmolStr>) -> Self {
        Self {
            fg: fg.into(),
            bg: bg.into(),
            bold: false,
            italic: false,
            underline: false,
        }
    }

    #[must_use]
    pub fn apply(&self, style: &Style) -> Self {
        Self {
            fg: style.fg.clone().unwrap_or_else(|| self.fg.clone()),
            bg: style.bg.clone().unwrap_or_else(|| self.bg.clone()),
            bold: style.bold.unwrap_or(self.bold),
            italic: style.italic.unwrap_or(self.italic),
            underline: style.underline.unwrap_or(self.underline),
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Style {
    pub fg: Option<SmolStr>,
    pub bg: Option<SmolStr>,
    pub bold: Option<bool>,
    pub italic: Option<bool>,
    pub underline: Option<bool>,
}

pub trait Surface {
    fn draw_text(&mut self, text: &str, x: usize, y: usize, cell: &Cell);
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StyleSpan {
    pub row: usize,
    pub start: usize,
    pub end: usize,
    pub style: Style,
    pub priority: i32,
}

#[derive(Debug, Clone)]
pub struct Theme {
    pub bg: SmolStr,
    pub text: SmolStr,
    pub gutter: SmolStr,
    pub current_gutter: SmolStr,
    pub current_line: SmolStr,
    pub non_text: SmolStr,
    pub accent: SmolStr,
    pub muted: SmolStr,
    pub fold: SmolStr,
    pub fold_text: SmolStr,
    pub color_column: SmolStr,
    pub search: SmolStr,
    pub incsearch: SmolStr,
    pub match_paren: SmolStr,
    pub yank: SmolStr,
    pub visual: SmolStr,
    /// Highlight groups by name, such as the `JumpLabel` group a pending label jump draws its labels in.
    pub groups: HashMap<String, Style>,
}

#[derive(Debug, Clone)]
pub struct SignText {
    pub text: String,
    pub style: Style,
}

pub type SpansFn<'a> = &'a mut dyn FnMut(usize, usize) -> Vec<StyleSpan>;
pub type SignFn<'a> = &'a mut dyn FnMut(usize) -> Option<SignText>;
pub type NoteFn<'a> = &'a mut dyn FnMut(usize) -> Option<SignText>;
pub type PaintLineFn<'a> =
    &'a mut dyn FnMut(&ScreenLine, usize, usize, usize, Option<&[StyleSpan]>) -> bool;
pub type OverlaysFn<'a> = &'a mut dyn FnMut(usize, usize) -> Vec<Overlay>;
pub type FoldTextFn<'a> = &'a mut dyn FnMut(usize, usize, usize, &str) -> FoldDrawn;

pub struct PaintOptions<'a> {
    pub theme: &'a Theme,
    pub spans: Option<SpansFn<'a>>,
    /// Overlays on rows `first` to `last`, drawn over the buffer's text on text rows and closed folds alike.
    pub overlays: Option<OverlaysFn<'a>>,
    pub sign: Option<SignFn<'a>>,
    pub note: Option<NoteFn<'a>>,
    pub paint_line: Option<PaintLineFn<'a>>,
    pub fold_text: Option<FoldTextFn<'a>>,
}

impl<'a> PaintOptions<'a> {
    pub fn new(theme: &'a Theme) -> Self {
        Self {
            theme,
            spans: None,
            overlays: None,
            sign: None,
            note: None,
            paint_line: None,
            fold_text: None,
        }
    }
}

fn is_printable_ascii(text: &str) -> bool {
    text.bytes().all(|b| (0x20..=0x7e).contains(&b))
}

pub struct Batch<'a, S: Surface + ?Sized> {
    target: &'a mut S,
    text: String,
    x: usize,
    y: usize,
    cell: Option<Cell>,
}

impl<'a, S: Surface + ?Sized> Batch<'a, S> {
    pub fn new(target: &'a mut S) -> Self {
        Self {
            target,
            text: String::new(),
            x: 0,
            y: 0,
            cell: None,
        }
    }

    pub fn flush(&mut self) {
        if !self.text.is_empty()
            && let Some(cell) = self.cell.as_ref()
        {
            self.target.draw_text(&self.text, self.x, self.y, cell);
        }
        self.text.clear();
    }
}

impl<S: Surface + ?Sized> Surface for Batch<'_, S> {
    fn draw_text(&mut self, text: &str, x: usize, y: usize, cell: &Cell) {
        let ascii = is_printable_ascii(text);
        if ascii
            && !self.text.is_empty()
            && y == self.y
            && x == self.x + self.text.len()
            && self.cell.as_ref() == Some(cell)
        {
            self.text.push_str(text);
            return;
        }
        self.flush();
        if !ascii {
            self.target.draw_text(text, x, y, cell);
            return;
        }
        self.text.push_str(text);
        self.x = x;
        self.y = y;
        self.cell = Some(cell.clone());
    }
}

pub fn fill<S: Surface + ?Sized>(
    surface: &mut S,
    x: usize,
    y: usize,
    width: usize,
    cell: &Cell,
    ch: char,
) {
    if width > 0 {
        let mut s = String::with_capacity(width * ch.len_utf8());
        for _ in 0..width {
            s.push(ch);
        }
        surface.draw_text(&s, x, y, cell);
    }
}

pub fn style_at(base: &Cell, spans: Option<&[StyleSpan]>, index: usize) -> Cell {
    let Some(spans) = spans else {
        return base.clone();
    };
    let mut cell = base.clone();
    for span in spans {
        if index < span.start || index >= span.end {
            continue;
        }
        cell = cell.apply(&span.style);
    }
    cell
}

pub struct RowStyles<'a> {
    pub until: usize,
    pub special: Option<usize>,
    spans: Option<&'a [StyleSpan]>,
    from: usize,
    base: Option<Cell>,
    cell: Option<Cell>,
    by_start: Option<Vec<usize>>,
    next: usize,
    covering: Vec<usize>,
    passed: usize,
}

impl<'a> RowStyles<'a> {
    pub fn new(spans: Option<&'a [StyleSpan]>) -> Self {
        let by_start = spans.and_then(|list| {
            if list.len() <= 16 {
                return None;
            }
            let mut order: Vec<usize> = (0..list.len()).collect();
            order.sort_by_key(|&i| list[i].start);
            Some(order)
        });
        Self {
            until: 0,
            special: None,
            spans,
            from: 0,
            base: None,
            cell: None,
            by_start,
            next: 0,
            covering: Vec::new(),
            passed: 0,
        }
    }

    pub fn at(&mut self, base: &Cell, index: usize) -> Cell {
        if let Some(cell) = &self.cell
            && self.base.as_ref() == Some(base)
            && index >= self.from
            && index < self.until
        {
            return cell.clone();
        }
        self.base = Some(base.clone());
        let computed = if self.by_start.is_some() {
            self.swept(base, index)
        } else {
            self.scanned(base, index)
        };
        self.cell = Some(computed.clone());
        computed
    }

    fn scanned(&mut self, base: &Cell, index: usize) -> Cell {
        self.from = 0;
        self.until = usize::MAX;
        if let Some(spans) = self.spans {
            for span in spans {
                if index < span.start {
                    self.until = self.until.min(span.start);
                } else if index >= span.end {
                    self.from = self.from.max(span.end);
                } else {
                    self.from = self.from.max(span.start);
                    self.until = self.until.min(span.end);
                }
            }
        }
        style_at(base, self.spans, index)
    }

    fn swept(&mut self, base: &Cell, index: usize) -> Cell {
        let spans = self.spans.unwrap();
        let by_start = self.by_start.as_ref().unwrap();
        if index < self.from {
            self.next = 0;
            self.covering.clear();
            self.passed = 0;
        }
        while self.next < by_start.len() && spans[by_start[self.next]].start <= index {
            self.covering.push(by_start[self.next]);
            self.next += 1;
        }
        let mut ended = false;
        for &idx in &self.covering {
            let span = &spans[idx];
            if span.end > index {
                continue;
            }
            self.passed = self.passed.max(span.end);
            ended = true;
        }
        if ended {
            self.covering.retain(|&idx| spans[idx].end > index);
        }
        self.from = self.passed;
        self.until = by_start
            .get(self.next)
            .map_or(usize::MAX, |&idx| spans[idx].start);
        for &idx in &self.covering {
            let span = &spans[idx];
            self.from = self.from.max(span.start);
            self.until = self.until.min(span.end);
        }
        if self.covering.len() > 1 {
            self.covering.sort_unstable();
        }
        let mut cell = base.clone();
        for &idx in &self.covering {
            let span = &spans[idx];
            if index >= span.start && index < span.end {
                cell = cell.apply(&span.style);
            }
        }
        cell
    }
}

fn spans_by_row<H: Host>(
    engine: &mut VimEngine<H>,
    v: &WindowView,
    options: &mut PaintOptions<'_>,
    first: usize,
    last: usize,
) -> HashMap<usize, Vec<StyleSpan>> {
    let theme = options.theme;
    let mut result: HashMap<usize, Vec<StyleSpan>> = HashMap::new();
    let mut add = |span: StyleSpan| {
        result.entry(span.row).or_default().push(span);
    };
    if let Some(spans_fn) = options.spans.as_mut() {
        for span in spans_fn(first, last) {
            add(span);
        }
    }
    for m in engine.search_matches(first, last, Some(v.buffer_id)) {
        let style = if m.current {
            Style {
                bg: Some(theme.incsearch.clone()),
                fg: Some(theme.bg.clone()),
                ..Default::default()
            }
        } else {
            Style {
                bg: Some(theme.search.clone()),
                ..Default::default()
            }
        };
        add(StyleSpan {
            row: m.row,
            start: m.start,
            end: m.end,
            style,
            priority: 5,
        });
    }
    if v.current {
        if let Some((p1, p2)) = engine.matching_bracket() {
            for pos in [p1, p2] {
                add(StyleSpan {
                    row: pos.row,
                    start: pos.col,
                    end: pos.col + 1,
                    style: Style {
                        bg: Some(theme.match_paren.clone()),
                        bold: Some(true),
                        ..Default::default()
                    },
                    priority: 6,
                });
            }
        }
        if let Some(flash) = engine.core.flash.as_ref()
            && flash.until_ms > EngineCore::now_ms()
        {
            let region = flash.region;
            for span in engine.region_spans(region) {
                add(StyleSpan {
                    row: span.row,
                    start: span.start,
                    end: span.end,
                    style: Style {
                        bg: Some(theme.yank.clone()),
                        ..Default::default()
                    },
                    priority: 8,
                });
            }
        }
        for span in engine.selection_spans() {
            add(StyleSpan {
                row: span.row,
                start: span.start,
                end: span.end,
                style: Style {
                    bg: Some(theme.visual.clone()),
                    ..Default::default()
                },
                priority: 10,
            });
        }
    }
    for list in result.values_mut() {
        list.sort_by_key(|s| s.priority);
    }
    result
}

fn parse_listchars(listchars: &str) -> HashMap<String, String> {
    let mut result = HashMap::new();
    for part in listchars.split(',') {
        if let Some(colon) = part.find(':')
            && colon > 0
        {
            result.insert(part[..colon].to_owned(), part[colon + 1..].to_owned());
        }
    }
    result
}

fn default_fold_text(start: usize, end: usize, level: usize, first: &str) -> String {
    let stripped = strip_fold_markers(first.trim());
    let dashes = "-".repeat(level.max(1));
    format!(
        "+-{dashes}{:>3} lines: {}",
        end - start + 1,
        stripped.trim()
    )
}

fn strip_fold_markers(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let bytes = s.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i..].starts_with(b"{{{") || bytes[i..].starts_with(b"}}}") {
            i += 3;
            while i < bytes.len() && bytes[i].is_ascii_digit() {
                i += 1;
            }
            continue;
        }
        let ch = s[i..].chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

fn without_trailing_blanks(line: &str) -> usize {
    let mut end = char_len(line);
    for ch in line.chars().rev() {
        if ch == ' ' || ch == '\t' {
            end -= 1;
        } else {
            break;
        }
    }
    end
}

fn next_special_char(source: &str, from_char: usize, include_space: bool) -> usize {
    let start_byte = char_to_byte(source, from_char);
    let min_b = if include_space { 0x21u8 } else { 0x20u8 };
    if source.is_ascii() {
        for (off, &b) in source.as_bytes()[start_byte..].iter().enumerate() {
            if !(min_b..=0x7e).contains(&b) {
                return from_char + off;
            }
        }
        return source.len();
    }
    let mut idx = from_char;
    for ch in source[start_byte..].chars() {
        let code = ch as u32;
        if code < u32::from(min_b) || code > 0x7e {
            return idx;
        }
        idx += 1;
    }
    idx
}

/// The text a character is shown as, other than a tab: `^X`, `<xx>` and `<xxxx>` for unprintable ones. A character
/// with composing characters is shown as it is.
fn display_cluster(ch: &str) -> std::borrow::Cow<'_, str> {
    let mut chars = ch.chars();
    match (chars.next(), chars.next()) {
        (Some(only), None) if only.is_ascii_graphic() || only == ' ' => {
            std::borrow::Cow::Borrowed(ch)
        }
        (Some(only), None) => {
            let shown = display_text(only);
            if shown == ch {
                std::borrow::Cow::Borrowed(ch)
            } else {
                shown
            }
        }
        _ => std::borrow::Cow::Borrowed(ch),
    }
}

/// A style laid over character indices `start` to `end` of a text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TextSpan {
    pub start: usize,
    pub end: usize,
    pub style: Style,
}

/// What a closed fold's line shows: its text, then its fill to the window's edge.
#[derive(Debug, Clone, Default)]
pub struct FoldLine {
    pub text: String,
    /// Laid over the theme's fold colours across the whole line.
    pub style: Style,
    /// Styles over character indices of `text`, laid over `style`, later ones on top.
    pub spans: Vec<TextSpan>,
    /// The one-column character repeated after the text, `·` by default.
    pub fill: Option<char>,
    /// Laid over `style` on the fill.
    pub fill_style: Style,
}

/// What a fold-text callback returns: just the text, or a line with its own styles.
#[derive(Debug, Clone)]
pub enum FoldDrawn {
    Text(String),
    Line(FoldLine),
}

/// Text shown in place of character indices `start` to `end` of a buffer row without changing the buffer, such as a
/// spinner's current frame or a running clock. The text is cut or padded with spaces to the length of the text it
/// covers, and each of its characters takes the styles of the character it covers. It is left out when it would then
/// take a different number of columns than the text it covers, or when either holds a tab.
#[derive(Debug, Clone)]
pub struct Overlay {
    pub row: usize,
    pub start: usize,
    pub end: usize,
    pub text: String,
    /// When the text next changes, on the host's clock, so the host knows when to paint again. NaN counts as never.
    pub until: Option<f64>,
}

/// What a paint drew that the host may act on.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Painted {
    /// The earliest `until` of the overlays it drew, or none when nothing it drew changes on its own.
    pub until: Option<f64>,
}

#[derive(Debug, Clone, Copy)]
struct Area {
    x: usize,
    y: usize,
    width: usize,
}

/// `style_at` over the spans of a text.
fn style_at_text(base: &Cell, spans: &[TextSpan], index: usize) -> Cell {
    let mut cell = base.clone();
    for span in spans {
        if index >= span.start && index < span.end {
            cell = cell.apply(&span.style);
        }
    }
    cell
}

fn cuts_of(len: usize, spans: &[TextSpan]) -> Vec<usize> {
    let mut cuts: Vec<usize> = std::iter::once(0)
        .chain(std::iter::once(len))
        .chain(spans.iter().flat_map(|span| [span.start, span.end]))
        .filter(|cut| *cut <= len)
        .collect();
    cuts.sort_unstable();
    cuts.dedup();
    cuts
}

/// Paints `line` over `area`, its styles laid over `base`.
fn paint_fold_line<S: Surface + ?Sized>(surface: &mut S, area: Area, line: &FoldLine, base: &Cell) {
    let shown_len = char_len(&line.text).min(area.width);
    let shown = slice_chars(&line.text, 0, shown_len);
    let cell = base.apply(&line.style);
    let cuts = cuts_of(shown_len, &line.spans);
    for pair in cuts.windows(2) {
        surface.draw_text(
            slice_chars(shown, pair[0], pair[1]),
            area.x + pair[0],
            area.y,
            &style_at_text(&cell, &line.spans, pair[0]),
        );
    }
    fill(
        surface,
        area.x + shown_len,
        area.y,
        area.width - shown_len,
        &cell.apply(&line.fill_style),
        line.fill.unwrap_or('\u{00b7}'),
    );
}

/// Paints `styled` over `area`, its spans laid over `base`, cut to the cells or padded with blanks in `base`.
fn paint_styled<S: Surface + ?Sized>(
    surface: &mut S,
    area: Area,
    styled: &StyledText,
    base: &Cell,
    tabstop: usize,
) {
    let shown_len = column_at(&styled.text, area.width, tabstop).min(char_len(&styled.text));
    let shown = slice_chars(&styled.text, 0, shown_len);
    let cuts = cuts_of(shown_len, &styled.spans);
    for pair in cuts.windows(2) {
        surface.draw_text(
            slice_chars(shown, pair[0], pair[1]),
            area.x + display_column(shown, pair[0], tabstop),
            area.y,
            &style_at_text(base, &styled.spans, pair[0]),
        );
    }
    let used = display_column(shown, shown_len, tabstop);
    fill(
        surface,
        area.x + used,
        area.y,
        area.width.saturating_sub(used),
        base,
        ' ',
    );
}

/// Paints a row's right label ending at the right edge of its first screen line, cut to the room its text leaves.
fn paint_right<S: Surface + ?Sized>(
    surface: &mut S,
    area: Area,
    layout: &LineOptions,
    base: &Cell,
    tabstop: usize,
) {
    let Some(label) = layout.right.as_ref() else {
        return;
    };
    let room = area.width.saturating_sub(first_width_of(layout));
    if room == 0 {
        return;
    }
    let shown = room.min(display_column(&label.text, char_len(&label.text), tabstop));
    paint_styled(
        surface,
        Area {
            x: area.x + area.width - shown,
            width: shown,
            ..area
        },
        label,
        base,
        tabstop,
    );
}

fn overlays_by_row(
    options: &mut PaintOptions<'_>,
    first: usize,
    last: usize,
) -> HashMap<usize, Vec<Overlay>> {
    let mut result: HashMap<usize, Vec<Overlay>> = HashMap::new();
    if let Some(overlays) = options.overlays.as_mut() {
        for overlay in overlays(first, last) {
            result.entry(overlay.row).or_default().push(overlay);
        }
    }
    result
}

/// `line` with `overlay`'s text in place of the text it covers, or none when the overlay does not fit there.
fn overlaid(line: &str, overlay: &Overlay, tabstop: usize) -> Option<String> {
    let (start, end) = (overlay.start, overlay.end);
    if start >= end || end > char_len(line) {
        return None;
    }
    let covered = slice_chars(line, start, end);
    let len = end - start;
    let text: String = overlay
        .text
        .chars()
        .chain(std::iter::repeat(' '))
        .take(len)
        .collect();
    if covered.contains('\t') || text.contains('\t') {
        return None;
    }
    if display_column(&text, len, tabstop) != display_column(covered, len, tabstop) {
        return None;
    }
    Some(format!(
        "{}{text}{}",
        slice_chars(line, 0, start),
        slice_from_char(line, end)
    ))
}

/// Row `row` as it shows from character index `from` to `to`, with the overlays that fall there.
fn showing<'a>(
    lines: &'a [String],
    overlays: &HashMap<usize, Vec<Overlay>>,
    row: usize,
    from: usize,
    to: usize,
    tabstop: usize,
    until: &mut Option<f64>,
) -> std::borrow::Cow<'a, str> {
    let mut text = std::borrow::Cow::Borrowed(lines.get(row).map_or("", String::as_str));
    for overlay in overlays.get(&row).into_iter().flatten() {
        if overlay.end <= from || overlay.start >= to {
            continue;
        }
        let Some(replaced) = overlaid(&text, overlay, tabstop) else {
            continue;
        };
        text = std::borrow::Cow::Owned(replaced);
        if let Some(changes) = overlay.until.filter(|at| !at.is_nan()) {
            *until = Some(until.map_or(changes, |earlier| earlier.min(changes)));
        }
    }
    text
}

pub fn paint_window<S: Surface + ?Sized, H: Host>(
    surface: &mut S,
    engine: &mut VimEngine<H>,
    v: &WindowView,
    options: &mut PaintOptions<'_>,
) -> Painted {
    let rect = v.rect;
    let text_rows = engine.window_text_height(v.window_id);
    let tabstop = engine.core.tabstop();
    let wrap = engine.core.options.bool("wrap");
    let win = engine.core.window_by_id(v.window_id);
    let leftcol = if wrap { 0 } else { win.leftcol };
    let cursor = if v.current {
        engine.core.cursor()
    } else {
        win.cursor
    };
    let cursor_unit = closed_at(&v.folds, cursor.row).map_or(cursor.row, |f| f.start);
    let cursorline = engine.core.options.bool("cursorline");
    let relative = engine.core.options.bool("relativenumber");
    let number = engine.core.options.bool("number");
    let first = v.lines.first().map_or(win.top, |l| l.row());
    let last = v.lines.last().map_or(first, |l| l.row());
    let spans = spans_by_row(engine, v, options, first, last);
    let overlays = overlays_by_row(options, first, last);
    let mut until: Option<f64> = None;
    let list_chars = engine
        .core
        .options
        .bool("list")
        .then(|| parse_listchars(engine.core.options.str("listchars")));
    let tw = engine.core.options.num("textwidth");
    let cc_str = engine.core.options.str("colorcolumn");
    let columns: Vec<usize> = if cc_str.is_empty() {
        Vec::new()
    } else {
        cc_str
            .split(',')
            .filter_map(|entry| {
                let trimmed = entry.trim();
                if trimmed.is_empty() {
                    return None;
                }
                let val = if (trimmed.starts_with('+') || trimmed.starts_with('-'))
                    && trimmed[1..].bytes().all(|b| b.is_ascii_digit())
                {
                    tw + trimmed.parse::<i64>().ok()?
                } else {
                    trimmed.parse::<i64>().ok()?
                };
                (val > 0).then_some(val as usize)
            })
            .collect()
    };
    let lines: &[String] = engine.core.buffer_by_id(v.buffer_id).doc.lines();
    let cursor_column: Option<isize> = if v.current && engine.core.options.bool("cursorcolumn") {
        let cur_line = lines.get(cursor.row).map_or("", String::as_str);
        Some(display_column(cur_line, cursor.col, tabstop) as isize - leftcol as isize)
    } else {
        None
    };

    let theme = options.theme;
    let text_x = rect.x + v.gutter + v.fold_column;
    let mut units: Vec<usize> = Vec::new();
    for line in &v.lines {
        let r = line.row();
        if units.last() != Some(&r) {
            units.push(r);
        }
    }
    let cursor_index = units.iter().position(|&r| r == cursor_unit);
    let distance = |row: usize| -> usize {
        if let Some(ci) = cursor_index {
            units
                .iter()
                .position(|&r| r == row)
                .map_or_else(|| row.abs_diff(cursor_unit), |ri| ri.abs_diff(ci))
        } else {
            row.abs_diff(cursor_unit)
        }
    };

    let mut row_styles: HashMap<usize, RowStyles<'_>> = HashMap::new();
    let mut cached_layout: Option<(usize, crate::algebra::view::LineOptions)> = None;
    let mut top_painted = false;

    for i in 0..text_rows {
        let y = rect.y + i;
        let line = v.lines.get(i);
        let on_cursor = line.is_some_and(|l| l.row() == cursor_unit) && cursorline && v.current;
        let bg = if on_cursor {
            &theme.current_line
        } else {
            &theme.bg
        };
        let starts_row = line.is_some_and(|l| match l {
            ScreenLine::Fold { .. } => true,
            ScreenLine::Text { first, .. } => *first,
        });

        if v.signs > 0 {
            let sign = if let (Some(l), true) = (line, starts_row) {
                options.sign.as_mut().and_then(|f| f(l.row()))
            } else {
                None
            };
            let base = Cell::new(theme.gutter.clone(), theme.bg.clone());
            let (raw_text, cell) = match sign {
                Some(s) => (s.text, base.apply(&s.style)),
                None => (String::new(), base),
            };
            let padded = pad_and_trunc(&raw_text, v.signs);
            surface.draw_text(&padded, rect.x, y, &cell);
        }

        if v.gutter > v.signs {
            let mut label = String::new();
            if let (Some(l), true) = (line, starts_row) {
                let row = l.row();
                if relative && row == cursor_unit && !number {
                    "0".clone_into(&mut label);
                } else {
                    let n = if relative {
                        if row == cursor_unit && number {
                            row + 1
                        } else {
                            distance(row)
                        }
                    } else {
                        row + 1
                    };
                    label = n.to_string();
                }
            }
            let width = v.gutter - v.signs - 1;
            let formatted = format!("{label:>width$} ");
            let cell = Cell::new(
                if on_cursor {
                    theme.current_gutter.clone()
                } else {
                    theme.gutter.clone()
                },
                bg.clone(),
            );
            surface.draw_text(&formatted, rect.x + v.signs, y, &cell);
        }

        if v.fold_column > 0 {
            let mut mark = " ";
            if let Some(l) = line {
                let chain = folds_at(&v.folds, l.row());
                if chain.iter().any(|f| f.closed) {
                    mark = "+";
                } else if chain.iter().any(|f| f.start == l.row()) {
                    mark = "-";
                } else if !chain.is_empty() {
                    mark = "\u{2502}";
                }
            }
            let padded = format!("{mark}{}", " ".repeat(v.fold_column.saturating_sub(1)));
            surface.draw_text(
                &padded,
                rect.x + v.gutter,
                y,
                &Cell::new(theme.muted.clone(), theme.bg.clone()),
            );
        }

        let Some(line) = line else {
            surface.draw_text(
                "~",
                text_x,
                y,
                &Cell::new(theme.non_text.clone(), theme.bg.clone()),
            );
            fill(
                surface,
                text_x + 1,
                y,
                v.text_width.saturating_sub(1),
                &Cell::new(theme.text.clone(), theme.bg.clone()),
                ' ',
            );
            continue;
        };

        if let Some(paint_line) = options.paint_line.as_mut()
            && paint_line(
                line,
                text_x,
                y,
                v.text_width,
                spans.get(&line.row()).map(Vec::as_slice),
            )
        {
            if i == 0 {
                top_painted = true;
            }
            continue;
        }

        if let ScreenLine::Fold { row, end, .. } = *line {
            let level = folds_at(&v.folds, row)
                .iter()
                .position(|f| f.start == row && f.end == end)
                .map_or(0, |idx| idx + 1);
            let first_line = showing(lines, &overlays, row, 0, usize::MAX, tabstop, &mut until);
            let drawn = match options.fold_text.as_mut() {
                Some(fold_text) => fold_text(row, end, level, &first_line),
                None => FoldDrawn::Text(default_fold_text(row, end, level, &first_line)),
            };
            let fold_line = match drawn {
                FoldDrawn::Text(text) => FoldLine {
                    text,
                    ..FoldLine::default()
                },
                FoldDrawn::Line(line) => line,
            };
            paint_fold_line(
                surface,
                Area {
                    x: text_x,
                    y,
                    width: v.text_width,
                },
                &fold_line,
                &Cell::new(
                    theme.fold_text.clone(),
                    if on_cursor {
                        theme.current_line.clone()
                    } else {
                        theme.fold.clone()
                    },
                ),
            );
            continue;
        }

        let ScreenLine::Text {
            row,
            start: line_start,
            end: line_end,
            line: screen_line,
            ..
        } = *line
        else {
            unreachable!();
        };

        let source = showing(
            lines, &overlays, row, line_start, line_end, tabstop, &mut until,
        );
        let source: &str = &source;
        let source_len = char_len(source);
        let laid_out = lines[row].as_str();
        let layout = match &cached_layout {
            Some((cached_row, cached)) if *cached_row == row => cached.clone(),
            _ => {
                let computed = engine.line_layout_in(v.window_id, row, laid_out);
                cached_layout = Some((row, computed.clone()));
                computed
            }
        };
        let start_column = if wrap {
            window_column(laid_out, line_start, &layout)
        } else {
            display_column(laid_out, line_start, tabstop)
        };
        let row_start = if wrap { screen_line * layout.width } else { 0 };
        let hang = if wrap && screen_line > 0 {
            layout.hang
        } else {
            0
        };
        let mut index = if wrap {
            line_start
        } else {
            column_at(laid_out, leftcol, tabstop)
        };
        let mut column = if wrap {
            start_column
        } else {
            display_column(laid_out, index, tabstop)
        };
        let mut x_signed =
            text_x as isize + column as isize - (if wrap { row_start } else { leftcol }) as isize;
        let right = text_x + v.text_width;
        let row_spans = spans.get(&row).map(Vec::as_slice);
        if hang > 0 {
            let lead = screen_line
                .min(layout.leads.len())
                .checked_sub(1)
                .and_then(|i| layout.leads.get(i));
            let lead_bg = style_at(
                &Cell::new(theme.text.clone(), bg.clone()),
                row_spans,
                char_len(laid_out),
            )
            .bg;
            let (lead_text, lead_base) = match lead {
                Some(lead) => (lead.clone(), Cell::new(theme.text.clone(), lead_bg)),
                None => (
                    StyledText::default(),
                    Cell::new(theme.text.clone(), bg.clone()),
                ),
            };
            paint_styled(
                surface,
                Area {
                    x: text_x,
                    y,
                    width: hang.min(v.text_width),
                },
                &lead_text,
                &lead_base,
                tabstop,
            );
        }
        if wrap && x_signed > (text_x + hang) as isize && line_start > 0 {
            let before = char_start(source, line_start - 1);
            let ch = char_at(source, before);
            let from = window_column(laid_out, before, &layout);
            let shown = (v.text_width - hang).min((x_signed - (text_x + hang) as isize) as usize);
            let is_tab = ch == "\t";
            let tail: String = if is_tab {
                " ".repeat(shown)
            } else {
                display_cluster(ch)
                    .chars()
                    .skip(row_start.saturating_sub(from))
                    .take(shown)
                    .collect()
            };
            let pad = shown.saturating_sub(char_len(&tail));
            let drawn = format!("{tail}{}", " ".repeat(pad));
            surface.draw_text(
                &drawn,
                text_x + hang,
                y,
                &Cell::new(
                    if is_tab {
                        theme.text.clone()
                    } else {
                        theme.accent.clone()
                    },
                    bg.clone(),
                ),
            );
        }
        let trailing_from = if list_chars.as_ref().is_some_and(|l| l.contains_key("trail")) {
            without_trailing_blanks(source)
        } else {
            source_len
        };
        let plain = Cell::new(theme.text.clone(), bg.clone());
        let styles = row_styles
            .entry(row)
            .or_insert_with(|| RowStyles::new(row_spans));
        let per_column = !columns.is_empty() || cursor_column.is_some();

        while index < line_end {
            if !per_column && x_signed >= text_x as isize {
                let x = x_signed as usize;
                let cell = styles.at(&plain, index);
                if styles.special.is_none_or(|sp| sp < index) {
                    let special = next_special_char(source, index, list_chars.is_some());
                    styles.special = Some(if special >= source_len {
                        source_len
                    } else {
                        index.max(char_start(source, special))
                    });
                }
                let sp = styles.special.unwrap_or(source_len);
                let end = sp
                    .min(line_end)
                    .min(styles.until)
                    .min(index + right.saturating_sub(x));
                if end > index {
                    surface.draw_text(slice_chars(source, index, end), x, y, &cell);
                    let adv = end - index;
                    x_signed += adv as isize;
                    column += adv;
                    index = end;
                    if x_signed >= right as isize {
                        break;
                    }
                    continue;
                }
            }
            let ch = char_at(source, index);
            let first_char = ch.chars().next().unwrap_or(' ');
            if wrap {
                let laid = window_column(laid_out, index, &layout);
                if column != laid {
                    column = laid;
                    x_signed = text_x as isize + column as isize - row_start as isize;
                }
            }
            let width = char_width(first_char, column, tabstop);
            let mut base = plain.clone();
            if !columns.is_empty()
                && columns.contains(&(column - if wrap { start_column } else { 0 } + 1))
            {
                base = Cell::new(theme.text.clone(), theme.color_column.clone());
            }
            if cursor_column == Some(column as isize - leftcol as isize) {
                base = Cell::new(theme.text.clone(), theme.current_line.clone());
            }
            let cell = styles.at(&base, index);
            let mut glyph = ch.to_owned();
            let mut glyph_fg = cell.fg.clone();
            let shown_as = display_cluster(ch);
            if ch == "\t" {
                if let Some(tab) = list_chars.as_ref().and_then(|l| l.get("tab")) {
                    let mut chars = tab.chars();
                    let c0 = chars.next().unwrap_or(' ');
                    let c1 = chars.next().unwrap_or(' ');
                    glyph = format!("{c0}{}", c1.to_string().repeat(width.saturating_sub(1)));
                    glyph_fg = theme.non_text.clone();
                } else {
                    glyph = " ".repeat(width);
                }
            } else if shown_as != ch {
                glyph = shown_as.into_owned();
                glyph_fg = theme.accent.clone();
            } else if is_composing(u32::from(first_char)) {
                glyph = format!(" {ch}");
            } else if ch == " "
                && index >= trailing_from
                && let Some(trail) = list_chars.as_ref().and_then(|l| l.get("trail"))
            {
                glyph.clone_from(trail);
                glyph_fg = theme.non_text.clone();
            } else if ch == " "
                && let Some(nbsp) = list_chars.as_ref().and_then(|l| l.get("nbsp"))
            {
                glyph.clone_from(nbsp);
                glyph_fg = theme.non_text.clone();
            }

            let recoloured;
            let drawn_cell = if glyph_fg == cell.fg {
                &cell
            } else {
                recoloured = Cell {
                    fg: glyph_fg,
                    ..cell.clone()
                };
                &recoloured
            };
            if x_signed >= text_x as isize && (x_signed as usize) + width <= right {
                surface.draw_text(&glyph, x_signed as usize, y, drawn_cell);
            } else if wrap && x_signed >= text_x as isize && (x_signed as usize) < right {
                let room = right - x_signed as usize;
                let clipped: String = glyph.chars().take(room).collect();
                surface.draw_text(&clipped, x_signed as usize, y, drawn_cell);
            } else if x_signed < text_x as isize && x_signed + width as isize > text_x as isize {
                let fill_w = (x_signed + width as isize - text_x as isize) as usize;
                fill(surface, text_x, y, fill_w, &cell, ' ');
            }
            x_signed += width as isize;
            column += width;
            index += char_len(ch);
            if x_signed >= right as isize {
                break;
            }
        }

        let mut x = (x_signed.max(text_x as isize)) as usize;
        let row_right = right.min(
            text_x
                + if wrap && screen_line == 0 {
                    first_width_of(&layout)
                } else {
                    layout.width
                },
        );
        if wrap
            && line_end < source_len
            && x < row_right
            && filler_before(source, line_end, &layout)
        {
            fill(
                surface,
                x,
                y,
                row_right.saturating_sub(1).saturating_sub(x),
                &plain,
                ' ',
            );
            surface.draw_text(
                ">",
                row_right - 1,
                y,
                &Cell::new(theme.non_text.clone(), bg.clone()),
            );
            x = row_right;
        }
        let eol = style_at(&plain, row_spans, source_len);
        if x < right && line_end == source_len && eol.bg != *bg {
            surface.draw_text(" ", x, y, &eol);
            x += 1;
        }
        let note = if line_end == source_len {
            options.note.as_mut().and_then(|f| f(row))
        } else {
            None
        };
        if let Some(n) = note
            && x + 2 < right
        {
            let avail = right - x;
            let len = char_len(&n.text).min(avail);
            let slice = slice_chars(&n.text, 0, len);
            let cell = plain.apply(&n.style);
            surface.draw_text(slice, x, y, &cell);
            x += len;
        }
        if columns.is_empty() && cursor_column.is_none() {
            fill(surface, x, y, right.saturating_sub(x), &plain, ' ');
        } else {
            while x < right {
                let col = x - text_x + if wrap { 0 } else { leftcol };
                let cell_bg = if columns.contains(&(col + 1)) {
                    theme.color_column.clone()
                } else if cursor_column == Some((x - text_x) as isize) {
                    theme.current_line.clone()
                } else {
                    bg.clone()
                };
                surface.draw_text(" ", x, y, &Cell::new(theme.text.clone(), cell_bg));
                x += 1;
            }
        }
        if wrap && screen_line == 0 && layout.right.is_some() {
            paint_right(
                surface,
                Area {
                    x: text_x,
                    y,
                    width: layout.width.min(v.text_width),
                },
                &layout,
                &plain,
                tabstop,
            );
        }
    }

    if let Some(ScreenLine::Text { first: false, .. }) = v.lines.first()
        && !top_painted
    {
        let marker = &"<<<"[..3.min(v.text_width)];
        let mut cell = Cell::new(theme.non_text.clone(), theme.bg.clone());
        cell.bold = true;
        surface.draw_text(marker, text_x, rect.y, &cell);
    }
    if v.current {
        paint_jump_labels(surface, engine, v, theme);
    }
    Painted { until }
}

/// Draws the labels of a pending label jump over their matches, in the `JumpLabel` group or the current match's look.
fn paint_jump_labels<S: Surface + ?Sized, H: Host>(
    surface: &mut S,
    engine: &mut VimEngine<H>,
    v: &WindowView,
    theme: &Theme,
) {
    let mut style = Cell::new(theme.bg.clone(), theme.incsearch.clone());
    style.bold = true;
    if let Some(group) = theme.groups.get("JumpLabel") {
        style = style.apply(group);
    }
    let right = v.rect.x + v.rect.width;
    for hint in engine.jump_hints() {
        if let Some((x, y)) = engine.screen_position_in(hint.pos, v.window_id)
            && x < right
        {
            let label: String = hint.label.chars().take(right - x).collect();
            surface.draw_text(&label, x, y, &style);
        }
    }
}

pub fn cursor_cell<H: Host>(engine: &mut VimEngine<H>) -> Option<(usize, usize)> {
    if engine.core.output.is_some() {
        return None;
    }
    let cur = engine.core.cursor();
    let (x, y) = engine.screen_position(cur)?;
    Some((y, x))
}

fn pad_and_trunc(s: &str, width: usize) -> String {
    let mut out: String = s.chars().take(width).collect();
    let len = out.chars().count();
    for _ in len..width {
        out.push(' ');
    }
    out
}
