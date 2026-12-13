use std::cell::{OnceCell, RefCell};
use std::collections::HashMap;
use std::fmt;
use std::rc::Rc;

use crate::algebra::folds::{Forest, closed_at};
use crate::chars;
use crate::pos::Pos;
use crate::utf8::char_len;

pub use crate::chars::char_width;

/// What a window shows, as a function of the buffer: the visible rows are the buffer rows with each closed fold
/// collapsed to its first row, and each visible row becomes one or more screen lines when it wraps.
///
/// Collapsing is a Galois connection between buffer rows and visible rows: `unit_of` sends a row to the visible row
/// that shows it, `row_of_unit` sends a visible row back to its first buffer row, and `row_of_unit(unit_of(r)) <= r` with
/// `unit_of(row_of_unit(u)) == u`.
#[derive(Debug, Clone, Copy)]
pub struct ViewText<'a> {
    pub lines: &'a [String],
    /// The folds in effect: empty when folding is disabled.
    pub folds: &'a Forest,
}

/// Text painted beside a row's text. Leads are not text, so motions, yanks and search never see them.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct StyledText {
    pub text: String,
    /// Styles over character indices of `text`, later ones on top.
    pub spans: Vec<crate::paint::TextSpan>,
}

/// How a window wraps one row: `width` is the screen line's width in columns, and every screen line after the first
/// starts with `hang` blank columns, as Vim's 'breakindent' does. The hang counts in the row's screen columns.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct RowLayout {
    pub width: usize,
    pub hang: usize,
    /// What the screen lines after the first show in their hang instead of blanks: the first lead on the second screen
    /// line, the next on the third, and the last on every one after. With leads the hang is as wide as the widest lead,
    /// and a narrower one is padded with blanks.
    pub leads: Vec<StyledText>,
    /// The width of the first screen line when it is narrower than `width`, leaving room for `right`.
    pub first_width: Option<usize>,
    /// A label painted ending at the right edge of the first screen line, in the room `first_width` leaves. Not text.
    pub right: Option<StyledText>,
    /// Overrides the window's 'linebreak' for this row.
    pub linebreak: Option<bool>,
}

type RowLayouts<'a> = &'a dyn Fn(usize, &str) -> RowLayout;

#[derive(Clone, Copy)]
pub struct ViewOptions<'a> {
    pub width: usize,
    pub wrap: bool,
    pub tabstop: usize,
    pub linebreak: bool,
    /// How each row wraps when it differs from the window's `width` with no hang.
    pub layout: Option<RowLayouts<'a>>,
}

impl fmt::Debug for ViewOptions<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ViewOptions")
            .field("width", &self.width)
            .field("wrap", &self.wrap)
            .field("tabstop", &self.tabstop)
            .field("linebreak", &self.linebreak)
            .field("layout", &self.layout.map(|_| "<fn>"))
            .finish()
    }
}

impl ViewOptions<'_> {
    pub const fn new(width: usize, wrap: bool, tabstop: usize, linebreak: bool) -> Self {
        Self {
            width,
            wrap,
            tabstop,
            linebreak,
            layout: None,
        }
    }
}

/// How a window lays out one line. Its first screen line is `first_width` wide, and later ones `width`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LineOptions {
    pub width: usize,
    pub hang: usize,
    pub leads: Vec<StyledText>,
    pub first_width: usize,
    pub right: Option<StyledText>,
    pub wrap: bool,
    pub tabstop: usize,
    pub linebreak: bool,
}

impl LineOptions {
    pub fn new(width: usize, wrap: bool, tabstop: usize, linebreak: bool) -> Self {
        let width = width.max(1);
        Self {
            width,
            hang: 0,
            leads: Vec::new(),
            first_width: width,
            right: None,
            wrap,
            tabstop,
            linebreak,
        }
    }
}

/// The hang Vim's 'breakindent' gives a line wrapped to `width` columns: as wide as its leading blanks, but leaving the
/// text at least `min` columns, as the default 'breakindentopt' "min:20" does.
pub fn break_indent(line: &str, width: usize, tabstop: usize, min: usize) -> usize {
    let blanks = line.len() - line.trim_start_matches([' ', '\t']).len();
    let indent = display_column(&line[..blanks], blanks, tabstop);
    if indent + min > width {
        width.saturating_sub(min)
    } else {
        indent
    }
}

/// The layout of row `row`, showing `line`, in a window laid out with `options`.
pub fn line_options(options: ViewOptions<'_>, row: usize, line: &str) -> LineOptions {
    let Some(layout) = options
        .layout
        .filter(|_| options.wrap)
        .map(|f| f(row, line))
    else {
        return LineOptions::new(
            options.width,
            options.wrap,
            options.tabstop,
            options.linebreak,
        );
    };
    let width = if layout.width == 0 {
        options.width
    } else {
        layout.width
    }
    .max(1);
    let hang = if layout.leads.is_empty() {
        layout.hang
    } else {
        layout
            .leads
            .iter()
            .map(|lead| display_column(&lead.text, char_len(&lead.text), options.tabstop))
            .max()
            .unwrap_or(0)
    };
    LineOptions {
        width,
        hang: hang.min(width - 1),
        leads: layout.leads,
        first_width: layout.first_width.unwrap_or(width).clamp(1, width),
        right: layout.right,
        wrap: options.wrap,
        tabstop: options.tabstop,
        linebreak: layout.linebreak.unwrap_or(options.linebreak),
    }
}

/// The width of the first screen line of a line laid out with `options`.
pub fn first_width_of(options: &LineOptions) -> usize {
    options.first_width.clamp(1, options.width.max(1))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScreenLine {
    Text {
        row: usize,
        /// Start character column (inclusive).
        start: usize,
        /// End character column (exclusive).
        end: usize,
        first: bool,
        /// Which screen line of the row this is, counted from 0. With 'wrap' it shows the columns from `line * width` on.
        line: usize,
    },
    Fold {
        row: usize,
        end: usize,
    },
}

impl ScreenLine {
    pub const fn row(self) -> usize {
        match self {
            Self::Text { row, .. } | Self::Fold { row, .. } => row,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Segment {
    pub start: usize,
    pub end: usize,
}

/// A line's code points with the length of the character each one starts, as Vim counts a code point with the
/// composing characters after it.
struct Text {
    chars: Vec<char>,
    lens: Vec<usize>,
}

impl Text {
    fn new(line: &str) -> Self {
        let mut text = Self {
            chars: Vec::with_capacity(line.len()),
            lens: Vec::with_capacity(line.len()),
        };
        for cluster in chars::chars(line) {
            let before = text.chars.len();
            text.chars.extend(cluster.chars());
            let length = text.chars.len() - before;
            text.lens.push(length);
            text.lens
                .extend(std::iter::repeat_n(0, length.saturating_sub(1)));
        }
        text
    }

    fn len(&self) -> usize {
        self.chars.len()
    }

    /// The length of the character starting at `at`.
    fn length(&self, at: usize) -> usize {
        self.lens[at].max(1)
    }

    fn width(&self, at: usize, column: usize, tabstop: usize) -> usize {
        match self.chars[at] {
            '\t' => {
                let tabstop = tabstop.max(1);
                tabstop - (column % tabstop)
            }
            ' '..='~' => 1,
            ch => char_width(ch, column, tabstop),
        }
    }
}

fn is_plain(line: &str) -> bool {
    line.bytes().all(|b| (0x20..=0x7e).contains(&b))
}

/// The screen column where character index `col` of `line` starts.
pub fn display_column(line: &str, col: usize, tabstop: usize) -> usize {
    if line.is_ascii() {
        let bytes = line.as_bytes();
        let mut width = 0;
        for &b in &bytes[..col.min(bytes.len())] {
            width += if (0x20..=0x7e).contains(&b) {
                1
            } else {
                char_width(char::from(b), width, tabstop)
            };
        }
        return width + col.saturating_sub(bytes.len());
    }
    let text = Text::new(line);
    let end = col.min(text.len());
    let mut width = 0;
    let mut at = 0;
    while at < end {
        width += text.width(at, width, tabstop);
        at += text.length(at);
    }
    width + col.saturating_sub(text.len())
}

/// The character index shown at screen column `target`, clamped to the line.
pub fn column_at(line: &str, target: usize, tabstop: usize) -> usize {
    if line.is_ascii() {
        let mut width = 0;
        for (at, &b) in line.as_bytes().iter().enumerate() {
            let w = if (0x20..=0x7e).contains(&b) {
                1
            } else {
                char_width(char::from(b), width, tabstop)
            };
            if width + w > target {
                return at;
            }
            width += w;
        }
        return line.len();
    }
    let text = Text::new(line);
    let mut width = 0;
    let mut at = 0;
    while at < text.len() {
        let w = text.width(at, width, tabstop);
        if width + w > target {
            return at;
        }
        width += w;
        at += text.length(at);
    }
    text.len()
}

/// A line laid out in a window with 'wrap', as Vim's `win_lbr_chartabsize()` sizes its characters: `glyph[i]` is the
/// screen column where the character starting at index `i` shows, and `glyph[len]` the line's width.
/// A double-width character that would start in the last column of a screen line shows on the next one after a
/// filler column, and with 'linebreak' a 'breakat' character before a word that would reach the edge takes the rest
/// of the screen line. A tab or other character wider than one column may run on to the next screen line.
struct Layout {
    glyph: Vec<usize>,
    /// Whether the character starting at that index has a filler column before it.
    filler: Vec<bool>,
    /// The blank columns before the character starting at that index that show nothing else: its filler and hang.
    lead: Vec<usize>,
    /// The line's wrapped segments, once a caller asked for them.
    segments: OnceCell<Vec<Segment>>,
}

/// Whether a window can move a line's columns: only a character outside ASCII, 'linebreak', a hang or a narrower first
/// screen line can.
fn padded(line: &str, options: &LineOptions) -> bool {
    options.wrap
        && (options.linebreak
            || options.hang > 0
            || first_width_of(options) < options.width
            || !line.is_ascii())
}

type LayoutKey = (usize, usize, usize, usize, bool);

thread_local! {
    static LAYOUT_CACHES: RefCell<HashMap<LayoutKey, HashMap<String, Rc<Layout>>>> =
        RefCell::new(HashMap::new());
}

fn layout_of(line: &str, options: &LineOptions) -> Rc<Layout> {
    let key = (
        options.width,
        first_width_of(options),
        options.hang,
        options.tabstop,
        options.linebreak,
    );
    LAYOUT_CACHES.with_borrow_mut(|caches| {
        if caches.len() >= 8 && !caches.contains_key(&key) {
            caches.clear();
        }
        let cache = caches.entry(key).or_default();
        if let Some(known) = cache.get(line) {
            return Rc::clone(known);
        }
        let layout = Rc::new(compute_layout(line, options));
        if cache.len() >= 2048 {
            cache.clear();
        }
        cache.insert(line.to_owned(), Rc::clone(&layout));
        layout
    })
}

/// Whether `ch` is in Vim's default 'breakat', " ^I!@*-+;:,./?": the characters after which 'linebreak' may wrap.
fn is_breakat(ch: char) -> bool {
    matches!(
        ch,
        ' ' | '\t' | '!' | '@' | '*' | '-' | '+' | ';' | ':' | ',' | '.' | '/' | '?'
    )
}

fn compute_layout_ascii(bytes: &[u8], options: &LineOptions) -> Layout {
    let width = options.width.max(1);
    let hang = options.hang.min(width - 1);
    let (tabstop, linebreak) = (options.tabstop.max(1), options.linebreak);
    let first = first_width_of(options);
    let count = bytes.len();
    let mut glyph = vec![0; count + 1];
    let filler = vec![false; count + 1];
    let mut lead = vec![0; count + 1];
    let is_break = |i: usize| i < count && is_breakat(char::from(bytes[i]));
    let byte_width = |b: u8, col: usize| match b {
        b'\t' => tabstop - (col % tabstop),
        0x20..=0x7e => 1,
        _ => 2,
    };
    let next_start = |column: usize| (column / width + 1) * width;
    let line_end = |column: usize| {
        if column < first {
            first
        } else if column < width {
            2 * width
        } else {
            next_start(column)
        }
    };
    let span_from = |column: usize, size: usize| {
        let mut end = column;
        let mut left = size;
        while left > 0 {
            let room = line_end(end) - end;
            if left <= room {
                end += left;
                left = 0;
            } else {
                end = next_start(end) + hang;
                left -= room;
            }
        }
        end - column
    };
    let mut leading = 0;
    while linebreak && is_break(leading) {
        leading += 1;
    }
    let mut vcol = 0;
    for at in 0..count {
        let next = at + 1;
        let lead_in = if vcol > 0 && vcol >= first && vcol < width {
            width - vcol + hang
        } else if vcol > 0 && vcol % width == 0 {
            hang
        } else {
            0
        };
        vcol += lead_in;
        let mut size = byte_width(bytes[at], vcol);
        if linebreak && at >= leading && next < count && is_break(at) && !is_break(next) {
            let adjust = size.saturating_sub(1);
            let colmax = line_end(vcol + adjust) - adjust;
            let mut vcol2 = vcol;
            let mut previous = at;
            for (j, &b) in bytes.iter().enumerate().skip(next) {
                if !(is_break(j) || vcol2 == vcol || !is_break(previous)) {
                    break;
                }
                vcol2 += byte_width(b, vcol2);
                if vcol2 >= colmax {
                    size = colmax - vcol + adjust;
                    break;
                }
                previous = j;
            }
        }
        glyph[at] = vcol;
        lead[at] = lead_in;
        vcol += span_from(vcol, size);
    }
    glyph[count] = vcol;
    Layout {
        glyph,
        filler,
        lead,
        segments: OnceCell::new(),
    }
}

fn compute_layout(line: &str, options: &LineOptions) -> Layout {
    if line.is_ascii() {
        return compute_layout_ascii(line.as_bytes(), options);
    }
    let width = options.width.max(1);
    let hang = options.hang.min(width - 1);
    let (tabstop, linebreak) = (options.tabstop.max(1), options.linebreak);
    let first = first_width_of(options);
    let text = Text::new(line);
    let count = text.len();
    let mut glyph = vec![0; count + 1];
    let mut filler = vec![false; count + 1];
    let mut lead = vec![0; count + 1];
    let is_break = |i: usize| i < count && is_breakat(text.chars[i]);
    // Screen line n covers columns n * width on, and the first leaves its columns from `first` on unused.
    let next_start = |column: usize| (column / width + 1) * width;
    // Where the screen line showing `column` stops taking text: a column past the first's room is on the second.
    let line_end = |column: usize| {
        if column < first {
            first
        } else if column < width {
            2 * width
        } else {
            next_start(column)
        }
    };
    // in_win_border(): whether a column is the last of its screen line.
    let at_border = |column: usize| column + 1 == line_end(column);
    // The columns a character of `size` starting at `column` covers, with the hang of each screen line it runs on to.
    let span_from = |column: usize, size: usize| {
        let mut end = column;
        let mut left = size;
        while left > 0 {
            let room = line_end(end) - end;
            if left <= room {
                end += left;
                left = 0;
            } else {
                end = next_start(end) + hang;
                left -= room;
            }
        }
        end - column
    };
    let mut leading = 0;
    while linebreak && is_break(leading) {
        leading += 1;
    }
    let mut vcol = 0;
    let mut at = 0;
    while at < count {
        let next = at + text.length(at);
        let lead_in = if vcol > 0 && vcol >= first && vcol < width {
            width - vcol + hang
        } else if vcol > 0 && vcol % width == 0 {
            hang
        } else {
            0
        };
        vcol += lead_in;
        let mut size = text.width(at, vcol, tabstop);
        let mut head = 0;
        let room = if vcol < first { first } else { width };
        if size == 2 && u32::from(text.chars[at]) >= 0x80 && at_border(vcol) && room > 1 {
            // The filler column ends the screen line, and the next one starts with the hang.
            head = 1 + next_start(vcol) - line_end(vcol) + hang;
        }
        if linebreak && at >= leading && next < count && is_break(at) && !is_break(next) {
            let adjust = size.saturating_sub(1);
            let colmax = line_end(vcol + adjust) - adjust;
            let mut vcol2 = vcol;
            let mut previous = at;
            let mut j = next;
            while j < count {
                if !(is_break(j) || vcol2 == vcol || !is_break(previous)) {
                    break;
                }
                vcol2 += text.width(j, vcol2, tabstop);
                if vcol2 >= colmax {
                    size = colmax - vcol + adjust;
                    break;
                }
                previous = j;
                j += text.length(j);
            }
        }
        glyph[at..next].fill(vcol + head);
        filler[at] = head > 0;
        lead[at] = lead_in + head;
        vcol += head + span_from(vcol + head, size);
        at = next;
    }
    glyph[count] = vcol;
    Layout {
        glyph,
        filler,
        lead,
        segments: OnceCell::new(),
    }
}

/// The screen column where character index `col` of `line` shows in a window laid out with `options`, as Vim's `getvcol()`
/// gives it: `display_column` with the columns a wrapping window adds before a double-width character at the edge of
/// a screen line and after a 'linebreak' break.
pub fn window_column(line: &str, col: usize, options: &LineOptions) -> usize {
    if !padded(line, options) {
        return display_column(line, col, options.tabstop);
    }
    let layout = layout_of(line, options);
    let len = layout.glyph.len() - 1;
    if col >= len {
        layout.glyph[len] + col - len
    } else {
        layout.glyph[col]
    }
}

/// The last screen column the character at index `col` of `line` covers, as `getvcol()`'s end: not the filler or
/// hang that starts the next screen line before the character after it. Past the line's end, its column.
pub fn window_column_end(line: &str, col: usize, options: &LineOptions) -> usize {
    let len = char_len(line);
    if col >= len {
        return window_column(line, col, options);
    }
    let next = col + chars::char_length(line, col);
    if !padded(line, options) {
        return display_column(line, next, options.tabstop).saturating_sub(1);
    }
    let layout = layout_of(line, options);
    let lead = if next < len { layout.lead[next] } else { 0 };
    layout.glyph[next].saturating_sub(lead).saturating_sub(1)
}

/// Whether the character at index `at` shows after a filler column, having not fitted at a screen line's end.
pub fn filler_before(line: &str, at: usize, options: &LineOptions) -> bool {
    at < char_len(line) && padded(line, options) && layout_of(line, options).filler[at]
}

/// The character index shown at screen column `target` of a window laid out with `options`, clamped to the line.
pub fn window_column_at(line: &str, target: usize, options: &LineOptions) -> usize {
    if !padded(line, options) {
        return column_at(line, target, options.tabstop);
    }
    let layout = layout_of(line, options);
    if line.is_ascii() {
        let len = line.len();
        for at in 0..len {
            if layout.glyph[at + 1].saturating_sub(layout.lead[at + 1]) > target {
                return at;
            }
        }
        return len;
    }
    let text = Text::new(line);
    let mut at = 0;
    while at < text.len() {
        let next = at + text.length(at);
        if layout.glyph[next].saturating_sub(layout.lead[next]) > target {
            return at;
        }
        at = next;
    }
    text.len()
}

fn layout_segments<'a>(
    layout: &'a Layout,
    line: &str,
    total: usize,
    width: usize,
) -> &'a [Segment] {
    layout.segments.get_or_init(|| {
        let mut segments = Vec::new();
        let mut start = 0;
        let mut row_end = width;
        if line.is_ascii() {
            for at in 0..line.len() {
                let shown = layout.glyph[at];
                if shown >= row_end {
                    if at > start {
                        segments.push(Segment { start, end: at });
                        start = at;
                    }
                    row_end += width;
                    while shown >= row_end {
                        segments.push(Segment { start: at, end: at });
                        row_end += width;
                    }
                }
            }
        } else {
            let text = Text::new(line);
            let mut at = 0;
            while at < text.len() {
                let shown = layout.glyph[at];
                if shown >= row_end {
                    if at > start {
                        segments.push(Segment { start, end: at });
                        start = at;
                    }
                    row_end += width;
                    while shown >= row_end {
                        segments.push(Segment { start: at, end: at });
                        row_end += width;
                    }
                }
                at += text.length(at);
            }
        }
        segments.push(Segment { start, end: total });
        segments
    })
}

/// Where a line breaks when wrapped to `options.width` columns: half-open character index ranges, at least one. Each
/// character is on the screen line where it starts showing, and one wider than the room left runs on to the next.
pub fn wrap_segments(line: &str, options: &LineOptions) -> Vec<Segment> {
    let width = options.width.max(1);
    let total = char_len(line);
    if !options.wrap || total == 0 {
        return vec![Segment {
            start: 0,
            end: total,
        }];
    }
    if !padded(line, options) {
        return plain_segments(line, width, options.tabstop);
    }
    let layout = layout_of(line, options);
    layout_segments(&layout, line, total, width).to_vec()
}

/// The wrapped segments of row `row` of a window laid out with `options`.
pub fn row_segments(text: ViewText<'_>, row: usize, options: ViewOptions<'_>) -> Vec<Segment> {
    let line = text.lines.get(row).map_or("", String::as_str);
    wrap_segments(line, &line_options(options, row, line))
}

/// `wrap_segments()` for a line no window moves.
fn plain_segments(line: &str, width: usize, tabstop: usize) -> Vec<Segment> {
    let total = char_len(line);
    if is_plain(line) {
        return (0..total.div_ceil(width))
            .map(|i| Segment {
                start: i * width,
                end: ((i + 1) * width).min(total),
            })
            .collect();
    }
    let text = Text::new(line);
    let mut segments = Vec::new();
    let mut start = 0;
    let mut row_end = width;
    let mut column = 0;
    let mut at = 0;
    while at < text.len() {
        if column >= row_end {
            if at > start {
                segments.push(Segment { start, end: at });
                start = at;
            }
            // Screen lines a wide character fills to the end before this one starts hold no character of their own.
            row_end += width;
            while column >= row_end {
                segments.push(Segment { start: at, end: at });
                row_end += width;
            }
        }
        column += text.width(at, column, tabstop);
        at += text.length(at);
    }
    segments.push(Segment { start, end: total });
    segments
}

pub fn unit_start(text: ViewText<'_>, row: usize) -> usize {
    closed_at(text.folds, row).map_or(row, |r| r.start)
}

pub fn unit_end(text: ViewText<'_>, row: usize) -> usize {
    closed_at(text.folds, row).map_or(row, |r| r.end)
}

pub fn next_unit(text: ViewText<'_>, row: usize) -> Option<usize> {
    let next = unit_end(text, row) + 1;
    (next < text.lines.len()).then_some(next)
}

pub fn previous_unit(text: ViewText<'_>, row: usize) -> Option<usize> {
    let start = unit_start(text, row);
    (start > 0).then(|| unit_start(text, start - 1))
}

pub fn unit_of(text: ViewText<'_>, row: usize) -> usize {
    let mut unit = 0;
    let mut r = 0;
    while r < row {
        let end = unit_end(text, r);
        if end < row {
            unit += 1;
        }
        r = end + 1;
    }
    unit
}

pub fn row_of_unit(text: ViewText<'_>, unit: usize) -> usize {
    let mut row = 0;
    for _ in 0..unit {
        let Some(next) = next_unit(text, row) else {
            return row;
        };
        row = next;
    }
    row
}

/// How many screen lines the visible row starting at `row` takes.
pub fn unit_height(text: ViewText<'_>, row: usize, options: ViewOptions<'_>) -> usize {
    if !options.wrap || closed_at(text.folds, row).is_some() {
        return 1;
    }
    let line = text.lines.get(row).map_or("", String::as_str);
    let line_opts = line_options(options, row, line);
    let width = line_opts.width.max(1);
    let total = char_len(line);
    if !line_opts.wrap || total == 0 {
        return 1;
    }
    if !padded(line, &line_opts) {
        if is_plain(line) {
            return total.div_ceil(width);
        }
        return plain_segments(line, width, line_opts.tabstop).len();
    }
    let layout = layout_of(line, &line_opts);
    layout_segments(&layout, line, total, width).len()
}

/// The screen lines of a window whose first visible row is `top`, leaving out the first `skip` screen lines of that
/// row when it wraps.
pub fn screen_lines(
    text: ViewText<'_>,
    top: usize,
    height: usize,
    options: ViewOptions<'_>,
    skip: usize,
) -> Vec<ScreenLine> {
    let mut result = Vec::with_capacity(height);
    let first = unit_start(text, top);
    let mut row = first;
    while row < text.lines.len() && result.len() < height {
        if let Some(fold) = closed_at(text.folds, row) {
            result.push(ScreenLine::Fold {
                row: fold.start,
                end: fold.end,
            });
            row = fold.end + 1;
            continue;
        }
        let segments = row_segments(text, row, options);
        let from = if row == first {
            skip.min(segments.len().saturating_sub(1))
        } else {
            0
        };
        for (i, seg) in segments.iter().enumerate().skip(from) {
            if result.len() >= height {
                break;
            }
            result.push(ScreenLine::Text {
                row,
                start: seg.start,
                end: seg.end,
                first: i == 0,
                line: i,
            });
        }
        row += 1;
    }
    result
}

/// How many screen lines of the cursor's row to leave out above the window so that the cursor shows, when that row
/// is the top one and is taller than the window. Starts from `skip` and moves it as little as possible.
pub fn skip_for(
    text: ViewText<'_>,
    top: usize,
    cursor: Pos,
    height: usize,
    skip: usize,
    options: ViewOptions<'_>,
) -> usize {
    if !options.wrap || cursor.row != top || closed_at(text.folds, top).is_some() {
        return 0;
    }
    let rows = height.max(1);
    let segments = row_segments(text, top, options);
    if segments.len() <= rows {
        return 0;
    }
    let at = segments
        .iter()
        .enumerate()
        .position(|(i, seg)| cursor.col < seg.end || i == segments.len() - 1)
        .unwrap_or(segments.len() - 1);
    let kept = skip.min(segments.len() - rows);
    if at < kept {
        at
    } else if at >= kept + rows {
        at - rows + 1
    } else {
        kept
    }
}

/// The top row after Vim's `update_topline()`: the window stays while the cursor is on it with `scrolloff` screen lines
/// of context, scrolls as little as it can when the cursor left it by a little, and puts the cursor halfway down when
/// it went far.
pub fn scroll_top(
    text: ViewText<'_>,
    top: usize,
    cursor_row: usize,
    height: usize,
    scrolloff: usize,
    options: ViewOptions<'_>,
) -> usize {
    let rows = height.max(1);
    let lines = text.lines.len();
    let so = scrolloff;
    let cursor = unit_start(text, cursor_row);
    let folded = !text.folds.is_empty();
    let first = unit_start(text, top.min(lines.saturating_sub(1)));
    let height_of = |row: usize| unit_height(text, row, options);
    let halfway = |at_end: bool, prefer_above: bool| {
        scroll_cursor_halfway(text, cursor, rows, options, at_end, prefer_above)
    };

    // check_top_offset(): fewer than 'scrolloff' screen lines of the window above the cursor.
    let lacks_context_above = || {
        if !(cursor < top + so || folded) {
            return false;
        }
        let mut n = 0;
        let mut row = cursor;
        while n < so && row > 0 {
            row = unit_start(text, row - 1);
            if row < top {
                break;
            }
            n += rows.min(height_of(row));
        }
        n < so
    };

    let mut result = first;
    let mut check_bottom = false;
    if top > 0 && (cursor < top || lacks_context_above()) {
        let half_height = (rows / 2).saturating_sub(1).max(2);
        let n = if folded {
            let mut n = 0;
            let mut row = cursor;
            while row < top + so {
                n += 1;
                if row + 1 >= lines || n >= half_height {
                    break;
                }
                row = unit_end(text, row) + 1;
            }
            n
        } else {
            (top + so).saturating_sub(cursor)
        };
        if n >= half_height && half_height > 1 {
            result = halfway(false, false);
        } else {
            let scroll = TopScroll {
                top,
                height: rows,
                so,
                min_scroll: 1,
                always: false,
            };
            result = scroll_cursor_top(text, cursor, &scroll, options);
            check_bottom = true;
        }
    } else {
        check_bottom = true;
    }

    if check_bottom {
        let (botline, empty_rows) = bottom_of(text, result, 0, rows, options);
        if botline < lines {
            let mut scroll = true;
            if cursor < botline {
                if cursor + so >= botline || folded {
                    // Whether there are 'scrolloff' screen lines of the window below the cursor.
                    let mut n = empty_rows;
                    let mut row = unit_end(text, cursor);
                    let mut h = 0usize;
                    while row < botline {
                        n = n.saturating_add(h);
                        if n >= so {
                            break;
                        }
                        row += 1;
                        if row >= lines {
                            h = usize::MAX / 2;
                        } else {
                            h = height_of(row);
                            row = unit_end(text, row);
                        }
                    }
                    if n >= so {
                        scroll = false;
                    }
                } else {
                    scroll = false;
                }
            }
            if scroll {
                let line_count = if folded {
                    let mut count = 0usize;
                    let mut row = cursor as isize;
                    while row >= botline as isize - so as isize {
                        count += 1;
                        if row <= 0 || count > rows + 1 {
                            break;
                        }
                        row = unit_start(text, row as usize) as isize - 1;
                    }
                    count
                } else {
                    (cursor + 1 + so).saturating_sub(botline)
                };
                result = if line_count <= rows + 1 {
                    let window = BottomWindow {
                        top: result,
                        botline,
                        empty_rows,
                    };
                    let scroll = BottomScroll {
                        height: rows,
                        so,
                        min_scroll: 1,
                    };
                    scroll_cursor_bot(text, cursor, window, &scroll, options)
                } else {
                    halfway(false, false)
                };
            }
        }
    }
    let shown = if !options.wrap && !folded {
        cursor >= result && cursor < (result + rows).min(lines)
    } else {
        row_is_shown(text, result, rows, cursor, options)
    };
    if shown {
        result
    } else {
        scroll_top_minimal(text, top, cursor_row, height, scrolloff, options)
    }
}

/// The top row that puts the visible row holding `cursor_row` halfway down the window, as Vim's
/// `scroll_cursor_halfway()`: the rows above and below it are added in turn, below first unless `prefer_above`, and with
/// `at_end` the lines past the end of the buffer count too.
pub fn scroll_cursor_halfway(
    text: ViewText<'_>,
    cursor_row: usize,
    height: usize,
    options: ViewOptions<'_>,
    at_end: bool,
    prefer_above: bool,
) -> usize {
    let rows = height.max(1);
    let lines = text.lines.len();
    let cursor = unit_start(text, cursor_row);
    let height_of = |row: usize| unit_height(text, row, options);
    let mut above = 0;
    let mut below = 0;
    let mut loff = unit_start(text, cursor);
    let mut boff = unit_end(text, cursor);
    let mut top_row = loff;
    let mut total = height_of(loff);
    while top_row > 0 {
        let mut done = false;
        for round in 1..=2 {
            let adds_below = if prefer_above {
                round == 2 && below < above
            } else {
                round == 1 && below <= above
            };
            if adds_below {
                if boff + 1 < lines {
                    let next = boff + 1;
                    boff = unit_end(text, next);
                    total += height_of(next);
                    if total > rows {
                        done = true;
                        break;
                    }
                    below += height_of(next);
                } else {
                    below += 1;
                    if at_end {
                        total += 1;
                    }
                }
            }
            let adds_above = round == 1
                && if prefer_above {
                    below >= above
                } else {
                    below > above
                };
            if adds_above {
                let Some(previous) = previous_unit(text, loff) else {
                    done = true;
                    break;
                };
                loff = previous;
                total += height_of(previous);
                if total > rows {
                    done = true;
                    break;
                }
                above += height_of(previous);
                top_row = loff;
            }
        }
        if done {
            break;
        }
    }
    top_row
}

/// How a window scrolls to put the cursor near its top, for `scroll_cursor_top`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TopScroll {
    pub top: usize,
    pub height: usize,
    /// The screen lines of context to leave above the cursor.
    pub so: usize,
    /// The fewest lines to scroll when it scrolls.
    pub min_scroll: usize,
    /// Whether it may move the window down, not only up.
    pub always: bool,
}

/// The top row after Vim's `scroll_cursor_top()`: the cursor's row at the top below `so` screen lines of context, the
/// rows above it added a whole row at a time while they fit, scrolling at least `min_scroll` lines when it scrolls. It
/// only moves the window up unless `always`, and puts the cursor halfway down when the rows do not fit.
pub fn scroll_cursor_top(
    text: ViewText<'_>,
    cursor_row: usize,
    scroll: &TopScroll,
    options: ViewOptions<'_>,
) -> usize {
    let TopScroll {
        top,
        height,
        so,
        min_scroll,
        always,
    } = *scroll;
    let rows = height.max(1);
    let line_count = text.lines.len();
    let height_of = |row: usize| unit_height(text, row, options);
    let cursor_fold = closed_at(text.folds, cursor_row);
    let mut used = if cursor_fold.is_some() {
        1
    } else {
        height_of(cursor_row)
    };
    let mut scrolled = if cursor_row < top { used } else { 0 };
    let mut above = cursor_fold.map_or(cursor_row, |f| f.start);
    let mut below = cursor_fold.map_or(cursor_row, |f| f.end) + 1;
    let mut new_top = above;
    let mut extra = 0;
    while above > 0 {
        above -= 1;
        let i = if let Some(fold) = closed_at(text.folds, above) {
            above = fold.start;
            1
        } else {
            height_of(above)
        };
        if above < top {
            scrolled += i;
        }
        if (new_top >= top || scrolled > min_scroll) && extra >= so {
            break;
        }
        used += i;
        if extra + i <= so && below < line_count {
            if let Some(fold) = closed_at(text.folds, below) {
                below = fold.end;
                used += 1;
            } else {
                used += height_of(below);
            }
        }
        if used > rows {
            break;
        }
        extra += i;
        new_top = above;
        below += 1;
    }
    if used > rows {
        return scroll_cursor_halfway(text, cursor_row, rows, options, false, false);
    }
    let result = if new_top < top || always {
        new_top
    } else {
        top
    };
    result.min(unit_start(text, cursor_row))
}

/// A window's top row, `w_botline` and `w_empty_rows`, as `bottom_of` finds them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BottomWindow {
    pub top: usize,
    pub botline: usize,
    pub empty_rows: usize,
}

/// How a window scrolls to put the cursor near its bottom, for `scroll_cursor_bot`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BottomScroll {
    pub height: usize,
    /// The screen lines of context to leave below the cursor.
    pub so: usize,
    /// The fewest lines to scroll when it scrolls.
    pub min_scroll: usize,
}

/// The top row after Vim's `scroll_cursor_bot()` for a window with the given top row, `w_botline` and `w_empty_rows`: the
/// least scrolling, and at least `min_scroll` lines, that shows the cursor's row with `so` screen lines below it, or
/// the cursor halfway down the window when that would scroll a window or more.
pub fn scroll_cursor_bot(
    text: ViewText<'_>,
    cursor_row: usize,
    window: BottomWindow,
    scroll: &BottomScroll,
    options: ViewOptions<'_>,
) -> usize {
    let rows = scroll.height.max(1);
    let lines = text.lines.len();
    let cursor = unit_start(text, cursor_row);
    let BottomWindow {
        top: first,
        botline: bottom,
        empty_rows,
    } = window;
    let context = scroll.so;
    let min_scroll = scroll.min_scroll as isize;
    let height_of = |row: usize| unit_height(text, row, options);
    let mut needed = height_of(cursor);
    let mut scrolled: isize = 0;
    let mut extra = 0usize;
    if cursor >= bottom {
        scrolled = needed as isize;
        if cursor == bottom {
            scrolled -= empty_rows as isize;
        }
    }
    let mut loff = cursor;
    let mut boff = unit_end(text, cursor);
    while loff > 0 {
        if (((scrolled <= 0 || scrolled >= min_scroll) && extra >= context) || boff + 1 >= lines)
            && loff <= bottom
        {
            break;
        }
        let loff_before = loff;
        let Some(previous) = previous_unit(text, loff) else {
            break;
        };
        loff = previous;
        let loff_height = rows.min(height_of(loff));
        needed += loff_height;
        if needed > rows {
            break;
        }
        if loff >= bottom {
            scrolled += loff_height as isize;
            if loff == bottom && loff_before > bottom {
                scrolled -= empty_rows as isize;
            }
        }
        if boff + 1 < lines {
            let boff_before = boff;
            boff = unit_end(text, boff + 1);
            let boff_height = height_of(boff);
            needed += boff_height;
            if needed > rows {
                break;
            }
            if extra < context || scrolled < min_scroll {
                extra += boff_height;
                if boff >= bottom {
                    scrolled += boff_height as isize;
                    if boff_before < bottom {
                        scrolled -= empty_rows as isize;
                    }
                }
            }
        }
    }
    let scroll_by = if scrolled <= 0 {
        0
    } else if needed > rows {
        needed
    } else {
        let mut count = 0;
        let mut covered = 0isize;
        let mut row = first;
        while covered < scrolled && row < bottom {
            covered += height_of(row) as isize;
            count += 1;
            let Some(next) = next_unit(text, row) else {
                break;
            };
            row = next;
        }
        if covered < scrolled { 9999 } else { count }
    };
    if scroll_by >= rows && scroll_by as isize > min_scroll {
        return scroll_cursor_halfway(text, cursor, rows, options, false, true);
    }
    let mut next = first;
    for _ in 0..scroll_by {
        let Some(following) = next_unit(text, next) else {
            break;
        };
        next = following;
    }
    next
}

/// The top row that keeps `cursor_row` on screen with `scrolloff` screen lines of context, moving as little as
/// possible from `top`.
fn scroll_top_minimal(
    text: ViewText<'_>,
    top: usize,
    cursor_row: usize,
    height: usize,
    scrolloff: usize,
    options: ViewOptions<'_>,
) -> usize {
    let rows = height.max(1);
    let context = scrolloff.min(rows.saturating_sub(1) / 2);
    let cursor = unit_start(text, cursor_row);
    let mut next = unit_start(text, top.min(text.lines.len().saturating_sub(1)));

    let mut above = context as isize;
    let mut candidate = cursor;
    while above > 0 {
        let Some(previous) = previous_unit(text, candidate) else {
            break;
        };
        above -= unit_height(text, previous, options) as isize;
        if above < 0 {
            break;
        }
        candidate = previous;
    }
    if next > candidate {
        next = candidate;
    }

    let mut below = 0usize;
    let mut row_opt = next_unit(text, cursor);
    while let Some(row) = row_opt {
        if below >= context {
            break;
        }
        below += unit_height(text, row, options);
        row_opt = next_unit(text, row);
    }
    below = below.min(context);
    let mut lowest = cursor;
    let mut used = unit_height(text, cursor, options) + below;
    while let Some(previous) = previous_unit(text, lowest) {
        let h = unit_height(text, previous, options);
        if used + h > rows {
            break;
        }
        used += h;
        lowest = previous;
    }
    if next < lowest {
        next = lowest;
    }

    next.min(text.lines.len().saturating_sub(1))
}

/// Vim's `w_botline` and `w_empty_rows` (`comp_botline()`) for a window whose top row is `top` with its first `skip`
/// screen lines hidden: the first row below the rows the window shows whole, and the screen lines left below them.
/// A row taller than the window counts as the window's height.
fn row_is_shown(
    text: ViewText<'_>,
    top: usize,
    rows: usize,
    cursor: usize,
    options: ViewOptions<'_>,
) -> bool {
    let mut row = unit_start(text, top);
    let mut used = 0;
    while row < text.lines.len() && used < rows {
        if let Some(fold) = closed_at(text.folds, row) {
            if fold.start == cursor {
                return true;
            }
            used += 1;
            row = fold.end + 1;
            continue;
        }
        if row == cursor {
            return true;
        }
        used += unit_height(text, row, options);
        row += 1;
    }
    false
}

pub fn bottom_of(
    text: ViewText<'_>,
    top: usize,
    skip: usize,
    height: usize,
    options: ViewOptions<'_>,
) -> (usize, usize) {
    let rows = height.max(1);
    if !options.wrap && text.folds.is_empty() && skip == 0 {
        let len = text.lines.len();
        if top >= len {
            return (top, 0);
        }
        let end = (top + rows).min(len);
        let done = end - top;
        return (end, rows - done);
    }
    let mut done = 0usize;
    let mut row = unit_start(text, top);
    while row < text.lines.len() {
        let hidden = if row == top { skip } else { 0 };
        let n = rows.min(unit_height(text, row, options).saturating_sub(hidden));
        if done + n > rows {
            break;
        }
        done += n;
        row = unit_end(text, row) + 1;
    }
    (row, if done == 0 { 0 } else { rows - done })
}

/// The screen line of the window that shows `pos`, counted from the top of a window whose top row is `top` with its
/// first `skip` screen lines hidden. Once the count passes `limit` it stops and gives a number past `limit`. Negative
/// above the window.
pub fn screen_row_of(
    text: ViewText<'_>,
    top: usize,
    skip: usize,
    pos: Pos,
    options: ViewOptions<'_>,
    limit: usize,
) -> isize {
    let target = unit_start(text, pos.row);
    let first = unit_start(text, top);
    if target < first {
        return -1;
    }
    let mut done = -(skip as isize);
    let mut row = first;
    while row < target {
        done += unit_height(text, row, options) as isize;
        if done > limit as isize {
            return done;
        }
        row = unit_end(text, row) + 1;
    }
    if closed_at(text.folds, target).is_some() || !options.wrap {
        return done;
    }
    let segments = row_segments(text, target, options);
    let index = segments
        .iter()
        .enumerate()
        .position(|(i, segment)| pos.col < segment.end || i == segments.len() - 1)
        .unwrap_or(0);
    done + index as isize
}

/// The visible rows on screen, in order, for `H`, `M` and `L`.
pub fn visible_rows(
    text: ViewText<'_>,
    top: usize,
    height: usize,
    options: ViewOptions<'_>,
) -> Vec<usize> {
    let mut rows = Vec::new();
    for line in screen_lines(text, top, height, options, 0) {
        let r = line.row();
        if rows.last().copied() != Some(r) {
            rows.push(r);
        }
    }
    rows
}
