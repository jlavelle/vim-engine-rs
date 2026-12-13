use std::sync::LazyLock;

use crate::pos::{Pos, offset_to_pos, pos_to_offset};
use crate::utf8::{byte_to_char, char_at, char_len, slice_chars};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TextObjectRange {
    pub start: Pos,
    /// exclusive
    pub end: Pos,
    pub linewise: bool,
}

#[derive(Debug, Clone, Copy)]
pub struct Selection {
    pub anchor: Pos,
    pub cursor: Pos,
}

pub fn is_text_object_key(key: &str) -> bool {
    let mut chars = key.chars();
    let (Some(c), None) = (chars.next(), chars.next()) else {
        return false;
    };
    matches!(
        c,
        'w' | 'W'
            | 's'
            | 'p'
            | '('
            | ')'
            | 'b'
            | '{'
            | '}'
            | 'B'
            | '['
            | ']'
            | '<'
            | '>'
            | '"'
            | '\''
            | '`'
            | 't'
            | 'i'
            | 'I'
            | 'e'
            | 'l'
            | 'a'
            | 'n'
    )
}

const fn is_engine_text_object_key(key: char) -> bool {
    matches!(key, 'i' | 'I' | 'e' | 'l' | 'a' | 'n')
}

/// Whether `key` names a text object, leaving out the engine's own unless `engine_objects` lets them in.
pub fn text_object_key_in(key: &str, engine_objects: bool) -> bool {
    if !is_text_object_key(key) {
        return false;
    }
    engine_objects
        || key
            .chars()
            .next()
            .is_none_or(|c| !is_engine_text_object_key(c))
}

pub fn select_text_object(
    lines: &[String],
    cursor: Pos,
    inner: bool,
    key: char,
    count: usize,
    selection: Option<Selection>,
) -> Option<TextObjectRange> {
    match key {
        'w' | 'W' => select_word(lines, cursor, inner, key == 'W', count, selection),
        's' => select_sentence(lines, cursor, inner, count),
        'p' => select_paragraph(lines, cursor, inner, count, selection),
        '"' | '\'' | '`' => select_quote(lines, cursor, inner, key, count, selection),
        't' => select_tag(lines, cursor, inner, count, selection),
        'i' | 'I' => select_indent(lines, cursor, inner, key == 'I', count),
        'e' => select_entire(lines, inner),
        'l' => Some(select_line(lines, cursor, inner)),
        'a' => select_argument(lines, cursor, inner, count),
        'n' => select_number(lines, cursor, inner),
        '(' | ')' | 'b' => select_bracket(lines, cursor, inner, ('(', ')'), count, selection),
        '{' | '}' | 'B' => select_bracket(lines, cursor, inner, ('{', '}'), count, selection),
        '[' | ']' => select_bracket(lines, cursor, inner, ('[', ']'), count, selection),
        '<' | '>' => select_bracket(lines, cursor, inner, ('<', '>'), count, selection),
        _ => None,
    }
}

const fn charwise(start: Pos, end: Pos) -> TextObjectRange {
    TextObjectRange {
        start,
        end,
        linewise: false,
    }
}

const fn in_line(row: usize, start: usize, end: usize) -> TextObjectRange {
    charwise(Pos::new(row, start), Pos::new(row, end))
}

fn after(lines: &[String], pos: Pos) -> Pos {
    let length = char_len(&lines[pos.row]);
    if pos.col < length {
        return Pos::new(pos.row, pos.col + 1);
    }
    if pos.row + 1 < lines.len() {
        return Pos::new(pos.row + 1, 0);
    }
    Pos::new(pos.row, length)
}

fn selection_span(lines: &[String], selection: Selection) -> TextObjectRange {
    let (low, high) = if selection.anchor <= selection.cursor {
        (selection.anchor, selection.cursor)
    } else {
        (selection.cursor, selection.anchor)
    };
    charwise(low, after(lines, high))
}

fn covers(outer: TextObjectRange, range: TextObjectRange) -> bool {
    outer.start <= range.start && range.end <= outer.end
}

fn pick_level(
    levels: impl IntoIterator<Item = TextObjectRange>,
    count: usize,
    span: Option<TextObjectRange>,
) -> Option<TextObjectRange> {
    let mut level = 0;
    for range in levels {
        level += 1;
        if level < count || span.is_some_and(|s| covers(s, range)) {
            continue;
        }
        return Some(range);
    }
    None
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CharClass {
    Space,
    Word,
    Punct,
}

fn classify(ch: char, big_word: bool) -> CharClass {
    if ch.is_whitespace() {
        CharClass::Space
    } else if big_word || ch.is_ascii_alphanumeric() || ch == '_' {
        CharClass::Word
    } else {
        CharClass::Punct
    }
}

struct WordRuns {
    classes: Vec<CharClass>,
}

impl WordRuns {
    fn new(line: &str, big_word: bool) -> Self {
        Self {
            classes: line.chars().map(|c| classify(c, big_word)).collect(),
        }
    }

    fn len(&self) -> usize {
        self.classes.len()
    }

    fn is_space(&self, col: usize) -> bool {
        self.classes.get(col) == Some(&CharClass::Space)
    }

    fn run_end(&self, col: usize) -> usize {
        let cls = self.classes[col];
        let mut end = col + 1;
        while end < self.classes.len() && self.classes[end] == cls {
            end += 1;
        }
        end
    }

    fn run_start(&self, col: usize) -> usize {
        let cls = self.classes[col];
        let mut start = col;
        while start > 0 && self.classes[start - 1] == cls {
            start -= 1;
        }
        start
    }

    fn a_word_end(&self, col: usize) -> usize {
        let end = self.run_end(col);
        if self.is_space(col) {
            if end < self.classes.len() {
                self.run_end(end)
            } else {
                end
            }
        } else if self.is_space(end) {
            self.run_end(end)
        } else {
            end
        }
    }

    fn a_word_start(&self, col: usize) -> usize {
        let start = self.run_start(col);
        if self.is_space(col) {
            if start > 0 {
                self.run_start(start - 1)
            } else {
                start
            }
        } else if start > 0 && self.is_space(start - 1) {
            self.run_start(start - 1)
        } else {
            start
        }
    }
}

fn select_word(
    lines: &[String],
    cursor: Pos,
    inner: bool,
    big_word: bool,
    count: usize,
    selection: Option<Selection>,
) -> Option<TextObjectRange> {
    if let Some(sel) = selection {
        return extend_word_selection(lines, inner, big_word, count, sel);
    }
    let row = cursor.row;
    let line = &lines[row];
    let runs = WordRuns::new(line, big_word);
    if runs.len() == 0 {
        return Some(in_line(row, 0, 0));
    }
    let col = cursor.col.min(runs.len() - 1);
    let mut start = runs.run_start(col);
    let mut end = if inner {
        runs.run_end(col)
    } else {
        runs.a_word_end(col)
    };
    for _ in 1..count {
        if end >= runs.len() {
            return None;
        }
        end = if inner {
            runs.run_end(end)
        } else {
            runs.a_word_end(end)
        };
    }
    if !inner
        && !runs.is_space(col)
        && !runs.is_space(end - 1)
        && start > 0
        && runs.is_space(start - 1)
    {
        let space_start = runs.run_start(start - 1);
        if space_start > 0 {
            start = space_start;
        }
    }
    Some(in_line(row, start, end))
}

fn extend_word_selection(
    lines: &[String],
    inner: bool,
    big_word: bool,
    count: usize,
    selection: Selection,
) -> Option<TextObjectRange> {
    let Pos { row, col } = selection.cursor;
    let runs = WordRuns::new(&lines[row], big_word);
    if selection.anchor <= selection.cursor {
        let mut end = col + 1;
        for _ in 0..count {
            if end >= runs.len() {
                return None;
            }
            end = if inner {
                runs.run_end(end)
            } else {
                runs.a_word_end(end)
            };
        }
        return Some(charwise(selection.anchor, Pos::new(row, end)));
    }
    let mut start = col;
    for _ in 0..count {
        if start == 0 {
            return None;
        }
        start = if inner {
            runs.run_start(start - 1)
        } else {
            runs.a_word_start(start - 1)
        };
    }
    Some(charwise(
        Pos::new(row, start),
        after(lines, selection.anchor),
    ))
}

fn is_blank(line: &str) -> bool {
    line.chars().all(char::is_whitespace)
}

#[derive(Debug, Clone, Copy)]
struct Segment {
    start: usize,
    end: usize,
    space: bool,
}

fn sentence_segments(text: &str) -> Vec<Segment> {
    let chars: Vec<char> = text.chars().collect();
    let mut segments = Vec::new();
    let mut offset = 0usize;
    let push_space = |segments: &mut Vec<Segment>, offset: &mut usize| {
        let start = *offset;
        while *offset < chars.len() && chars[*offset].is_whitespace() {
            *offset += 1;
        }
        if *offset > start {
            segments.push(Segment {
                start,
                end: *offset,
                space: true,
            });
        }
    };
    push_space(&mut segments, &mut offset);
    while offset < chars.len() {
        let start = offset;
        let mut found_end = None;
        let mut i = offset;
        while i < chars.len() {
            if matches!(chars[i], '.' | '!' | '?') {
                let mut j = i + 1;
                while j < chars.len() && matches!(chars[j], ')' | ']' | '"' | '\'') {
                    j += 1;
                }
                if j >= chars.len() || chars[j].is_whitespace() {
                    found_end = Some(j);
                    break;
                }
            }
            i += 1;
        }
        offset = found_end.unwrap_or(chars.len());
        segments.push(Segment {
            start,
            end: offset,
            space: false,
        });
        push_space(&mut segments, &mut offset);
    }
    segments
}

fn select_sentence(
    lines: &[String],
    cursor: Pos,
    inner: bool,
    count: usize,
) -> Option<TextObjectRange> {
    if is_blank(&lines[cursor.row]) {
        return None;
    }
    let mut first = cursor.row;
    while first > 0 && !is_blank(&lines[first - 1]) {
        first -= 1;
    }
    let mut last = cursor.row;
    while last + 1 < lines.len() && !is_blank(&lines[last + 1]) {
        last += 1;
    }
    let paragraph = &lines[first..=last];
    let joined = paragraph.join("\n");
    let segments = sentence_segments(&joined);
    let to_pos = |offset: usize| {
        let pos = offset_to_pos(paragraph, offset);
        Pos::new(pos.row + first, pos.col)
    };
    let col = cursor
        .col
        .min(char_len(&lines[cursor.row]).saturating_sub(1));
    let offset = pos_to_offset(paragraph, Pos::new(cursor.row - first, col));
    let index = segments.iter().position(|s| offset < s.end)?;
    let (start, end) = if inner {
        let last_idx = index + count - 1;
        if last_idx >= segments.len() {
            return None;
        }
        (segments[index].start, segments[last_idx].end)
    } else {
        let started_on_space = segments[index].space;
        let mut next = if started_on_space { index + 1 } else { index };
        for i in 0..count {
            if next >= segments.len() {
                return None;
            }
            next += 1;
            let is_last = i == count - 1;
            if segments.get(next).is_some_and(|s| s.space) && !(is_last && started_on_space) {
                next += 1;
            }
        }
        let mut start = segments[index].start;
        let end = segments[next - 1];
        if !started_on_space
            && !end.space
            && index > 0
            && segments[index - 1].space
            && segments[index - 1].start > 0
        {
            start = segments[index - 1].start;
        }
        (start, end.end)
    };
    Some(charwise(to_pos(start), to_pos(end)))
}

fn select_paragraph(
    lines: &[String],
    cursor: Pos,
    inner: bool,
    count: usize,
    selection: Option<Selection>,
) -> Option<TextObjectRange> {
    let blank = |row: usize| is_blank(&lines[row]);
    let last_row = lines.len() - 1;
    let rows = |first: usize, last: usize| TextObjectRange {
        start: Pos::new(first, 0),
        end: Pos::new(last, char_len(&lines[last])),
        linewise: true,
    };

    if let Some(sel) = selection
        && sel.anchor.row != sel.cursor.row
    {
        let forward = sel.cursor.row > sel.anchor.row;
        let step: isize = if forward { 1 } else { -1 };
        let boundary = if forward { last_row } else { 0 };
        let mut row = sel.cursor.row;
        for _ in 0..count {
            if row == boundary {
                return None;
            }
            let mut previous_blank: Option<bool> = None;
            for _ in 0..2 {
                row = (row as isize + step) as usize;
                let row_blank = blank(row);
                if previous_blank == Some(row_blank) {
                    row = (row as isize - step) as usize;
                    break;
                }
                while row != boundary && blank((row as isize + step) as usize) == row_blank {
                    row = (row as isize + step) as usize;
                }
                if inner || row == boundary {
                    break;
                }
                previous_blank = Some(row_blank);
            }
        }
        return Some(if forward {
            rows(sel.anchor.row, row)
        } else {
            rows(row, sel.anchor.row)
        });
    }

    let mut start = cursor.row;
    let white_in_front = blank(start);
    while start > 0 && blank(start - 1) == white_in_front {
        start -= 1;
    }
    let mut end = start as isize;
    while (end as usize) <= last_row && blank(end as usize) {
        end += 1;
    }
    end -= 1;
    let mut remaining = if inner && white_in_front {
        count.saturating_sub(1)
    } else {
        count
    };
    while remaining > 0 {
        remaining -= 1;
        if end == last_row as isize {
            return None;
        }
        let do_white = inner && blank((end + 1) as usize);
        if !inner || !do_white {
            end += 1;
            while (end as usize) < last_row && !blank((end + 1) as usize) {
                end += 1;
            }
        }
        if remaining == 0 && white_in_front && !inner {
            break;
        }
        if !inner || do_white {
            while (end as usize) < last_row && blank((end + 1) as usize) {
                end += 1;
            }
        }
    }
    let end = end as usize;
    if !inner && !white_in_front && !blank(end) {
        while start > 0 && blank(start - 1) {
            start -= 1;
        }
    }
    Some(rows(start, end))
}

fn unmatched_open_before(lines: &[String], from: Pos, (open, close): (char, char)) -> Option<Pos> {
    let mut depth = 0usize;
    for row in (0..=from.row).rev() {
        let chars: Vec<char> = lines[row].chars().collect();
        let start_col = if row == from.row {
            from.col.min(chars.len())
        } else {
            chars.len()
        };
        for col in (0..start_col).rev() {
            let ch = chars[col];
            if ch == close {
                depth += 1;
            } else if ch == open {
                if depth == 0 {
                    return Some(Pos::new(row, col));
                }
                depth -= 1;
            }
        }
    }
    None
}

fn matching_close(lines: &[String], open_pos: Pos, (open, close): (char, char)) -> Option<Pos> {
    let mut depth = 0usize;
    for (row, line) in lines.iter().enumerate().skip(open_pos.row) {
        let start_col = if row == open_pos.row {
            open_pos.col + 1
        } else {
            0
        };
        for (col, ch) in line.chars().enumerate().skip(start_col) {
            if ch == open {
                depth += 1;
            } else if ch == close {
                if depth == 0 {
                    return Some(Pos::new(row, col));
                }
                depth -= 1;
            }
        }
    }
    None
}

fn inner_bracket_range(lines: &[String], open: Pos, close: Pos) -> TextObjectRange {
    let after_open = Pos::new(open.row, open.col + 1);
    let open_ends_line = close.row > open.row && after_open.col == char_len(&lines[open.row]);
    let close_starts_line =
        close.row > open.row && is_blank(slice_chars(&lines[close.row], 0, close.col));
    if open_ends_line && close_starts_line {
        if close.row - open.row < 2 {
            return charwise(after_open, after_open);
        }
        return TextObjectRange {
            start: Pos::new(open.row + 1, 0),
            end: Pos::new(close.row - 1, char_len(&lines[close.row - 1])),
            linewise: true,
        };
    }
    let start = if open_ends_line {
        Pos::new(open.row + 1, 0)
    } else {
        after_open
    };
    let end = if close_starts_line {
        Pos::new(close.row, 0)
    } else {
        close
    };
    if start < end {
        charwise(start, end)
    } else {
        charwise(after_open, after_open)
    }
}

fn select_bracket(
    lines: &[String],
    cursor: Pos,
    inner: bool,
    pair: (char, char),
    count: usize,
    selection: Option<Selection>,
) -> Option<TextObjectRange> {
    let span = selection.map(|s| selection_span(lines, s));
    let first_open = if let Some(sp) = span {
        unmatched_open_before(lines, sp.start, pair)
    } else {
        let line = &lines[cursor.row];
        let indent = line.chars().position(|c| !c.is_whitespace());
        let col = if pair.0 == '{'
            && let Some(ind) = indent
            && cursor.col < ind
        {
            ind
        } else {
            cursor.col
        };
        let from = Pos::new(cursor.row, col);
        if char_at(line, col) == Some(pair.0) {
            Some(from)
        } else {
            unmatched_open_before(lines, from, pair)
        }
    };

    let mut ranges = Vec::new();
    let mut cur_open = first_open;
    while let Some(open) = cur_open {
        let Some(close) = matching_close(lines, open, pair) else {
            break;
        };
        ranges.push(if inner {
            inner_bracket_range(lines, open, close)
        } else {
            charwise(open, after(lines, close))
        });
        cur_open = unmatched_open_before(lines, open, pair);
    }
    pick_level(ranges, count, span)
}

fn quote_positions(line: &str, quote: char) -> Vec<usize> {
    let chars: Vec<char> = line.chars().collect();
    let mut positions = Vec::new();
    let mut col = 0;
    while col < chars.len() {
        if chars[col] == '\\' {
            col += 2;
        } else {
            if chars[col] == quote {
                positions.push(col);
            }
            col += 1;
        }
    }
    positions
}

fn select_quote(
    lines: &[String],
    cursor: Pos,
    inner: bool,
    quote: char,
    count: usize,
    selection: Option<Selection>,
) -> Option<TextObjectRange> {
    let span = selection.map(|s| selection_span(lines, s));
    let Pos { row, col } = span.map_or(cursor, |s| s.start);
    let line = &lines[row];
    let quotes = quote_positions(line, quote);
    let mut pair_index = 0;
    while pair_index + 1 < quotes.len() && quotes[pair_index + 1] < col {
        pair_index += 2;
    }
    if pair_index + 1 >= quotes.len() {
        return None;
    }
    let open = quotes[pair_index];
    let close = quotes[pair_index + 1];
    let outer_range = in_line(row, open, close + 1);
    if inner {
        return pick_level(
            [in_line(row, open + 1, close), outer_range],
            if count >= 2 { 2 } else { 1 },
            span,
        );
    }
    let chars: Vec<char> = line.chars().collect();
    let mut start = open;
    let mut end = close + 1;
    if chars.get(end).is_some_and(|c| c.is_whitespace()) {
        while chars.get(end).is_some_and(|c| c.is_whitespace()) {
            end += 1;
        }
    } else {
        while start > 0 && chars[start - 1].is_whitespace() {
            start -= 1;
        }
    }
    pick_level([in_line(row, start, end)], 1, span)
}

struct TagPair {
    open_start: usize,
    open_end: usize,
    close_start: usize,
    close_end: usize,
}

static TAG_RE: LazyLock<regex::Regex> =
    LazyLock::new(|| regex::Regex::new(r"<(/?)([A-Za-z][^\s/>]*)[^>]*?(/?)>").unwrap());

fn tag_pairs(text: &str) -> Vec<TagPair> {
    let mut pairs = Vec::new();
    let mut open: Vec<(String, usize, usize)> = Vec::new();
    for cap in TAG_RE.captures_iter(text) {
        let whole = cap.get(0).unwrap();
        let closing = !cap.get(1).unwrap().as_str().is_empty();
        let name = cap.get(2).unwrap().as_str();
        let self_closing = !cap.get(3).unwrap().as_str().is_empty();
        if self_closing {
            continue;
        }
        let start = byte_to_char(text, whole.start());
        let end = byte_to_char(text, whole.end());
        if !closing {
            open.push((name.to_owned(), start, end));
            continue;
        }
        if let Some(index) = open.iter().rposition(|(n, _, _)| n == name) {
            let (_, open_start, open_end) = &open[index];
            pairs.push(TagPair {
                open_start: *open_start,
                open_end: *open_end,
                close_start: start,
                close_end: end,
            });
            open.truncate(index);
        }
    }
    pairs
}

fn select_tag(
    lines: &[String],
    cursor: Pos,
    inner: bool,
    count: usize,
    selection: Option<Selection>,
) -> Option<TextObjectRange> {
    let span = selection.map(|s| selection_span(lines, s));
    let offset = pos_to_offset(lines, span.map_or(cursor, |s| s.start));
    let text = lines.join("\n");
    let mut enclosing: Vec<TagPair> = tag_pairs(&text)
        .into_iter()
        .filter(|pair| pair.open_start <= offset && offset < pair.close_end)
        .collect();
    enclosing.sort_by_key(|a| std::cmp::Reverse(a.open_start));
    let ranges = enclosing.into_iter().map(|pair| {
        if inner {
            charwise(
                offset_to_pos(lines, pair.open_end),
                offset_to_pos(lines, pair.close_start),
            )
        } else {
            charwise(
                offset_to_pos(lines, pair.open_start),
                offset_to_pos(lines, pair.close_end),
            )
        }
    });
    pick_level(ranges, count, span)
}

fn row_range(lines: &[String], first: usize, last: usize) -> TextObjectRange {
    TextObjectRange {
        start: Pos::new(first, 0),
        end: Pos::new(last, char_len(&lines[last])),
        linewise: true,
    }
}

fn indent_of(line: &str) -> Option<usize> {
    line.chars().position(|c| !c.is_whitespace())
}

struct IndentBlock {
    first: usize,
    last: usize,
    header: Option<usize>,
    footer: Option<usize>,
}

fn indent_block(lines: &[String], row: usize) -> Option<IndentBlock> {
    let target = if let Some(t) = indent_of(&lines[row]) {
        t
    } else {
        let mut source = row;
        while source < lines.len() && is_blank(&lines[source]) {
            source += 1;
        }
        if source == lines.len() {
            source = row;
            loop {
                if !is_blank(&lines[source]) {
                    break;
                }
                if source == 0 {
                    return None;
                }
                source -= 1;
            }
        }
        indent_of(&lines[source])?
    };
    let in_block = |r: usize| indent_of(&lines[r]).is_none_or(|ind| ind >= target);
    let mut top = row;
    while top > 0 && in_block(top - 1) {
        top -= 1;
    }
    let mut bottom = row;
    while bottom + 1 < lines.len() && in_block(bottom + 1) {
        bottom += 1;
    }
    let mut first = top;
    while first < row && is_blank(&lines[first]) {
        first += 1;
    }
    let mut last = bottom;
    while last > row && is_blank(&lines[last]) {
        last -= 1;
    }
    Some(IndentBlock {
        first,
        last,
        header: top.checked_sub(1),
        footer: (bottom + 1 < lines.len()).then_some(bottom + 1),
    })
}

fn select_indent(
    lines: &[String],
    cursor: Pos,
    inner: bool,
    with_footer: bool,
    count: usize,
) -> Option<TextObjectRange> {
    let mut block = indent_block(lines, cursor.row)?;
    for _ in 1..count {
        let h = block.header?;
        block = indent_block(lines, h)?;
    }
    if inner {
        return Some(row_range(lines, block.first, block.last));
    }
    let header_indent = block
        .header
        .and_then(|h| indent_of(&lines[h]))
        .map_or(-1, |v| v as isize);
    let footer_indent = block
        .footer
        .and_then(|f| indent_of(&lines[f]))
        .map_or(-1, |v| v as isize);
    let first = match block.header {
        Some(h) if header_indent >= footer_indent => h,
        _ => block.first,
    };
    let last = match block.footer {
        Some(f) if with_footer && footer_indent >= header_indent => f,
        _ => block.last,
    };
    Some(row_range(lines, first, last))
}

fn select_entire(lines: &[String], inner: bool) -> Option<TextObjectRange> {
    if !inner {
        return Some(row_range(lines, 0, lines.len() - 1));
    }
    let first = lines.iter().position(|line| !is_blank(line))?;
    let last = lines.iter().rposition(|line| !is_blank(line))?;
    Some(row_range(lines, first, last))
}

fn select_line(lines: &[String], cursor: Pos, inner: bool) -> TextObjectRange {
    let line = &lines[cursor.row];
    let len = char_len(line);
    if !inner {
        return in_line(cursor.row, 0, len);
    }
    let start = len - char_len(line.trim_start());
    let end = start.max(char_len(line.trim_end()));
    in_line(cursor.row, start, end)
}

struct ArgumentList {
    open: usize,
    close: usize,
    commas: Vec<usize>,
}

fn opener_for(ch: char) -> Option<char> {
    Some(match ch {
        ')' => '(',
        ']' => '[',
        '}' => '{',
        _ => return None,
    })
}

fn argument_lists(chars: &[char]) -> Vec<ArgumentList> {
    let mut lists = Vec::new();
    let mut stack: Vec<(char, usize, Vec<usize>)> = Vec::new();
    let mut quote: Option<char> = None;
    let mut i = 0;
    while i < chars.len() {
        let ch = chars[i];
        if let Some(q) = quote {
            if ch == '\n' {
                quote = None;
            } else if ch == '\\' && chars.get(i + 1) != Some(&'\n') {
                i += 1;
            } else if ch == q {
                quote = None;
            }
        } else if matches!(ch, '"' | '\'' | '`') {
            quote = Some(ch);
        } else if matches!(ch, '(' | '[' | '{') {
            stack.push((ch, i, Vec::new()));
        } else if ch == ',' {
            if let Some((_, _, commas)) = stack.last_mut() {
                commas.push(i);
            }
        } else if let Some(opener) = opener_for(ch)
            && let Some(index) = stack.iter().rposition(|&(b, _, _)| b == opener)
        {
            let unclosed: Vec<_> = stack.drain(index..).collect();
            let open = unclosed[0].1;
            let commas = unclosed.into_iter().flat_map(|(_, _, c)| c).collect();
            lists.push(ArgumentList {
                open,
                close: i,
                commas,
            });
        }
        i += 1;
    }
    lists
}

fn select_argument(
    lines: &[String],
    cursor: Pos,
    inner: bool,
    count: usize,
) -> Option<TextObjectRange> {
    let text = lines.join("\n");
    let chars: Vec<char> = text.chars().collect();
    let offset = pos_to_offset(
        lines,
        Pos::new(cursor.row, cursor.col.min(char_len(&lines[cursor.row]))),
    );
    let mut enclosing: Vec<ArgumentList> = argument_lists(&chars)
        .into_iter()
        .filter(|list| list.open <= offset && offset <= list.close)
        .collect();
    enclosing.sort_by_key(|a| std::cmp::Reverse(a.open));
    let list = enclosing.get(count.saturating_sub(1))?;
    let mut bounds = Vec::with_capacity(list.commas.len() + 2);
    bounds.push(list.open);
    bounds.extend_from_slice(&list.commas);
    bounds.push(list.close);
    let index = bounds
        .iter()
        .enumerate()
        .find(|&(i, &b)| i > 0 && offset <= b)?
        .0
        - 1;
    let segment_start = bounds[index] + 1;
    let segment_end = bounds[index + 1];
    let seg_chars = &chars[segment_start..segment_end];
    let first_non_ws = seg_chars.iter().position(|c| !c.is_whitespace());
    let (mut start, mut end) = if let Some(f) = first_non_ws {
        let l = seg_chars.iter().rposition(|c| !c.is_whitespace()).unwrap();
        (segment_start + f, segment_start + l + 1)
    } else {
        (segment_start, segment_end)
    };
    if inner || bounds.len() == 2 {
        return Some(charwise(
            offset_to_pos(lines, start),
            offset_to_pos(lines, end),
        ));
    }
    if index + 2 < bounds.len() {
        end = segment_end + 1;
        while end < list.close && chars[end].is_whitespace() {
            end += 1;
        }
    } else {
        start = bounds[index];
    }
    Some(charwise(
        offset_to_pos(lines, start),
        offset_to_pos(lines, end),
    ))
}

static NUMBER_RE: LazyLock<regress::Regex> = LazyLock::new(|| {
    regress::Regex::new(r"(?:(?<!\w)-)?(?:0[xX][\da-fA-F]+|\d+(?:\.\d+)?)").unwrap()
});

fn select_number(lines: &[String], cursor: Pos, inner: bool) -> Option<TextObjectRange> {
    let line = &lines[cursor.row];
    let m = NUMBER_RE.find_iter(line).find(|m| {
        let end_col = byte_to_char(line, m.end());
        end_col > cursor.col
    })?;
    let mut start = byte_to_char(line, m.start());
    let mut end = byte_to_char(line, m.end());
    if !inner {
        let chars: Vec<char> = line.chars().collect();
        let mut trailing = 0;
        while end + trailing < chars.len() && chars[end + trailing].is_whitespace() {
            trailing += 1;
        }
        if trailing > 0 {
            end += trailing;
        } else {
            while start > 0 && chars[start - 1].is_whitespace() {
                start -= 1;
            }
        }
    }
    Some(in_line(cursor.row, start, end))
}
