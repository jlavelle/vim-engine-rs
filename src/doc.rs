use std::cell::RefCell;

use crate::pos::Pos;
use crate::utf8::{char_len, char_to_byte, slice_chars, slice_from_char, slice_to_char};

/// The text being edited. The editor makes every change through `replace` or `set_text`.
pub trait Doc {
    fn lines(&self) -> &[String];
    /// The lines joined with newlines.
    fn text(&self) -> String {
        join_lines(self.lines())
    }
    fn replace(&mut self, start: Pos, end: Pos, text: &str);
    fn set_text(&mut self, text: &str);
}

#[inline]
fn count_newlines(text: &str) -> usize {
    text.as_bytes()
        .iter()
        .fold(0usize, |acc, &b| acc + usize::from(b == b'\n'))
}

fn split_lines_prealloc(text: &str) -> Vec<String> {
    let count = count_newlines(text) + 1;
    let mut out = Vec::with_capacity(count);
    for line in text.split('\n') {
        out.push(line.to_owned());
    }
    out
}

pub fn join_lines(lines: &[String]) -> String {
    if lines.is_empty() {
        return String::new();
    }
    let total: usize = lines.iter().map(String::len).sum::<usize>() + lines.len() - 1;
    let mut out = String::with_capacity(total);
    for (i, line) in lines.iter().enumerate() {
        if i > 0 {
            out.push('\n');
        }
        out.push_str(line);
    }
    out
}

pub fn splice_lines(lines: &mut Vec<String>, start: Pos, end: Pos, text: &str) {
    if start.row == end.row && !text.contains('\n') {
        let line = &mut lines[start.row];
        let start_b = char_to_byte(line, start.col);
        let end_b = char_to_byte(line, end.col);
        line.replace_range(start_b..end_b, text);
        return;
    }
    if start.col == 0 && end.col == 0 && text.is_empty() && end.row > start.row {
        lines.drain(start.row..end.row);
        return;
    }
    if start == end && start.col == 0 && text.ends_with('\n') {
        let body = &text[..text.len() - 1];
        lines.splice(start.row..start.row, body.split('\n').map(str::to_owned));
        return;
    }
    let before = slice_to_char(&lines[start.row], start.col).to_owned();
    let after = slice_from_char(&lines[end.row], end.col).to_owned();
    let mut inserted = split_lines_prealloc(text);
    if let Some(first) = inserted.first_mut() {
        first.insert_str(0, &before);
    }
    if let Some(last) = inserted.last_mut() {
        last.push_str(&after);
    }
    lines.splice(start.row..=end.row, inserted);
}

/// How many rows a piece of the joined text starts with, and the fewest a piece keeps before it joins its neighbour.
const PIECE_ROWS: usize = 512;
const FEWEST_PIECE_ROWS: usize = PIECE_ROWS / 4;

/// A run of consecutive rows and, once joined, their text.
#[derive(Debug, Clone)]
struct Piece {
    rows: usize,
    text: Option<String>,
}

/// Pieces for `rows` rows, none of them joined.
fn pieces_of(rows: usize) -> Vec<Piece> {
    let count = ((rows + PIECE_ROWS / 2) / PIECE_ROWS).max(1);
    (0..count)
        .map(|i| Piece {
            rows: rows * (i + 1) / count - rows * i / count,
            text: None,
        })
        .collect()
}

/// Marks the pieces holding rows `first` to `last` as changed, after an edit that added `added` rows to them.
fn repiece(pieces: &mut Vec<Piece>, first: usize, last: usize, added: isize) {
    let mut from = 0;
    let mut row = 0;
    while from + 1 < pieces.len() && row + pieces[from].rows <= first {
        row += pieces[from].rows;
        from += 1;
    }
    let mut to = from;
    let mut rows = pieces[from].rows;
    while to + 1 < pieces.len() && row + rows <= last {
        to += 1;
        rows += pieces[to].rows;
    }
    rows = rows.saturating_add_signed(added);
    if rows < FEWEST_PIECE_ROWS && to + 1 < pieces.len() {
        to += 1;
        rows += pieces[to].rows;
    }
    if rows < FEWEST_PIECE_ROWS && from > 0 {
        from -= 1;
        rows += pieces[from].rows;
    }
    pieces.splice(from..=to, pieces_of(rows));
}

/// Lines in a vector. The joined text is kept in pieces of rows, so after an edit `text()` joins again only the rows of
/// the pieces the edit touched and concatenates the pieces.
#[derive(Debug, Clone)]
pub struct MemoryDoc {
    current: Vec<String>,
    head: usize,
    /// The joined text by pieces of rows, built when `text()` first needs it and kept up to date by each edit.
    pieces: RefCell<Option<Vec<Piece>>>,
    /// Cached character offsets of the start of each row, grown on demand and invalidated from edited rows.
    line_starts: RefCell<Vec<usize>>,
}

impl MemoryDoc {
    pub fn new(text: &str) -> Self {
        let current = split_lines_prealloc(text);
        Self {
            current,
            head: 0,
            pieces: RefCell::new(None),
            line_starts: RefCell::new(vec![0]),
        }
    }

    /// Records that rows `first` to `last` of the lines before an edit were replaced, and the edit added `added` rows.
    fn touch_rows(&mut self, first: usize, last: usize, old_len: usize) {
        let added = self.current.len() as isize - self.head as isize - old_len as isize;
        if let Some(pieces) = self.pieces.get_mut() {
            let top = old_len.saturating_sub(1);
            let first = first.min(top);
            repiece(pieces, first, last.clamp(first, top), added);
        }
    }

    fn compact_if_needed(&mut self) {
        if self.head >= 4096 && self.head * 2 >= self.current.len() {
            self.current.drain(..self.head);
            self.head = 0;
        }
    }

    fn compact_now(&mut self) {
        if self.head > 0 {
            self.current.drain(..self.head);
            self.head = 0;
        }
    }

    pub fn lines_mut(&mut self) -> &mut Vec<String> {
        self.compact_now();
        *self.pieces.get_mut() = None;
        self.invalidate_from(0);
        &mut self.current
    }

    /// Replaces whole rows `from..to` with `rows`, invalidating the line-start cache from `from`.
    pub fn replace_rows(&mut self, from: usize, to: usize, rows: Vec<String>) {
        let len = self.current.len() - self.head;
        let old_len = len;
        let removed = to - from;
        let added = rows.len();
        if added < removed && from < len.saturating_sub(to) {
            let delta = removed - added;
            let abs_from = self.head + from;
            // Write replacements right-aligned at abs_from + delta
            for (i, r) in rows.into_iter().enumerate() {
                self.current[abs_from + delta + i] = r;
            }
            // Shift prefix [head .. head + from] right by delta
            for i in (0..from).rev() {
                self.current.swap(self.head + i, self.head + i + delta);
            }
            for s in &mut self.current[self.head..self.head + delta] {
                *s = String::new();
            }
            self.head += delta;
            self.compact_if_needed();
        } else if added > removed && from == 0 && self.head >= added - removed {
            let delta = added - removed;
            let new_head = self.head - delta;
            for (i, r) in rows.into_iter().enumerate() {
                self.current[new_head + i] = r;
            }
            self.head = new_head;
        } else {
            self.current
                .splice((self.head + from)..(self.head + to), rows);
        }
        if self.current.len() == self.head {
            self.current.push(String::new());
        }
        self.touch_rows(from, to.saturating_sub(1), old_len);
        self.invalidate_from(from);
    }

    pub fn append_rows(&mut self, rows: Vec<String>) {
        let from = self.current.len() - self.head;
        self.current.extend(rows);
        self.touch_rows(from, from, from);
        self.invalidate_from(from);
    }

    fn invalidate_from(&self, row: usize) {
        let mut starts = self.line_starts.borrow_mut();
        if starts.len() > row + 1 {
            starts.truncate(row + 1);
        }
    }

    fn ensure_starts(&self, row: usize) {
        let lines = &self.current[self.head..];
        let mut starts = self.line_starts.borrow_mut();
        let target = row.min(lines.len().saturating_sub(1));
        while starts.len() <= target {
            let prev = starts.len() - 1;
            let next = starts[prev] + char_len(&lines[prev]) + 1;
            starts.push(next);
        }
    }

    /// Character offset of `pos` in the buffer, using the cached line-start table.
    pub fn pos_to_offset(&self, pos: Pos) -> usize {
        let lines = &self.current[self.head..];
        if lines.is_empty() {
            return 0;
        }
        let row = pos.row.min(lines.len() - 1);
        self.ensure_starts(row);
        let starts = self.line_starts.borrow();
        starts[row] + pos.col.min(char_len(&lines[row]))
    }

    /// Position of character `offset` in the buffer, binary-searching the cached line-start table.
    pub fn offset_to_pos(&self, offset: usize) -> Pos {
        let lines = &self.current[self.head..];
        if lines.is_empty() {
            return Pos::new(0, 0);
        }
        {
            let mut starts = self.line_starts.borrow_mut();
            while starts.len() < lines.len() {
                let last = starts.len() - 1;
                if starts[last] + char_len(&lines[last]) >= offset {
                    break;
                }
                let next = starts[last] + char_len(&lines[last]) + 1;
                starts.push(next);
            }
        }
        let starts = self.line_starts.borrow();
        let fits = |starts: &[usize], row: usize| {
            let next = if row + 1 < starts.len() {
                starts[row + 1]
            } else {
                starts[row] + char_len(&lines[row]) + 1
            };
            offset < next
        };
        let mut low = 0usize;
        let mut high = starts.len() - 1;
        if !fits(&starts, high) {
            let row = lines.len() - 1;
            return Pos::new(row, char_len(&lines[row]));
        }
        while low < high {
            let mid = usize::midpoint(low, high);
            if fits(&starts, mid) {
                high = mid;
            } else {
                low = mid + 1;
            }
        }
        Pos::new(low, offset - starts[low])
    }
}

impl Default for MemoryDoc {
    fn default() -> Self {
        Self::new("")
    }
}

impl Doc for MemoryDoc {
    #[inline]
    fn lines(&self) -> &[String] {
        &self.current[self.head..]
    }

    fn text(&self) -> String {
        let lines = self.lines();
        let mut pieces = self.pieces.borrow_mut();
        let pieces = pieces.get_or_insert_with(|| pieces_of(lines.len()));
        let mut row = 0;
        let mut total = pieces.len().saturating_sub(1);
        for piece in pieces.iter_mut() {
            let text = piece
                .text
                .get_or_insert_with(|| join_lines(&lines[row..row + piece.rows]));
            total += text.len();
            row += piece.rows;
        }
        let mut joined = String::with_capacity(total);
        for (i, piece) in pieces.iter().enumerate() {
            if i > 0 {
                joined.push('\n');
            }
            joined.push_str(piece.text.as_deref().unwrap_or(""));
        }
        joined
    }

    fn replace(&mut self, start: Pos, end: Pos, text: &str) {
        let old_len = self.current.len() - self.head;
        self.replace_lines(start, end, text);
        self.touch_rows(start.row, end.row, old_len);
    }

    fn set_text(&mut self, text: &str) {
        self.current = split_lines_prealloc(text);
        self.head = 0;
        *self.pieces.get_mut() = None;
        let mut starts = self.line_starts.borrow_mut();
        starts.clear();
        starts.push(0);
    }
}

impl MemoryDoc {
    fn replace_lines(&mut self, start: Pos, end: Pos, text: &str) {
        let len = self.current.len() - self.head;
        if start.row == end.row && !text.contains('\n') {
            let line = &mut self.current[self.head + start.row];
            let start_b = char_to_byte(line, start.col);
            let end_b = char_to_byte(line, end.col);
            line.replace_range(start_b..end_b, text);
            self.invalidate_from(start.row);
            return;
        }
        if start.col == 0 && end.col == 0 && text.is_empty() && end.row > start.row {
            let delta = end.row - start.row;
            if start.row < len.saturating_sub(end.row) {
                for i in (0..start.row).rev() {
                    self.current.swap(self.head + i, self.head + i + delta);
                }
                for s in &mut self.current[self.head..self.head + delta] {
                    *s = String::new();
                }
                self.head += delta;
                self.compact_if_needed();
            } else {
                self.current
                    .drain((self.head + start.row)..(self.head + end.row));
            }
            self.invalidate_from(start.row);
            return;
        }
        if start == end && start.col == 0 && text.ends_with('\n') {
            let body = &text[..text.len() - 1];
            let count = count_newlines(body) + 1;
            if start.row == 0 && self.head >= count {
                let new_head = self.head - count;
                for (i, line) in body.split('\n').enumerate() {
                    line.clone_into(&mut self.current[new_head + i]);
                }
                self.head = new_head;
            } else {
                let abs = self.head + start.row;
                self.current
                    .splice(abs..abs, body.split('\n').map(str::to_owned));
            }
            self.invalidate_from(start.row);
            return;
        }
        let abs_start = self.head + start.row;
        let abs_end = self.head + end.row;
        let before = slice_to_char(&self.current[abs_start], start.col).to_owned();
        let after = slice_from_char(&self.current[abs_end], end.col).to_owned();
        let mut inserted = split_lines_prealloc(text);
        if let Some(first) = inserted.first_mut() {
            first.insert_str(0, &before);
        }
        if let Some(last) = inserted.last_mut() {
            last.push_str(&after);
        }
        let removed = end.row - start.row + 1;
        let added = inserted.len();
        if added < removed && start.row < len.saturating_sub(end.row + 1) {
            let delta = removed - added;
            for (i, r) in inserted.into_iter().enumerate() {
                self.current[abs_start + delta + i] = r;
            }
            for i in (0..start.row).rev() {
                self.current.swap(self.head + i, self.head + i + delta);
            }
            for s in &mut self.current[self.head..self.head + delta] {
                *s = String::new();
            }
            self.head += delta;
            self.compact_if_needed();
        } else {
            self.current.splice(abs_start..=abs_end, inserted);
        }
        self.invalidate_from(start.row);
    }
}

pub fn end_of_inserted(start: Pos, text: &str) -> Pos {
    if let Some(last_nl) = text.rfind('\n') {
        let nl_count = count_newlines(text);
        Pos::new(start.row + nl_count, char_len(&text[last_nl + 1..]))
    } else {
        Pos::new(start.row, start.col + char_len(text))
    }
}

pub fn text_in_range(lines: &[String], start: Pos, end: Pos) -> String {
    if start.row == end.row {
        return slice_chars(&lines[start.row], start.col, end.col).to_owned();
    }
    let first = slice_from_char(&lines[start.row], start.col);
    let last = slice_to_char(&lines[end.row], end.col);
    let mid: usize = lines[start.row + 1..end.row]
        .iter()
        .map(|l| l.len() + 1)
        .sum();
    let mut out = String::with_capacity(first.len() + mid + 1 + last.len());
    out.push_str(first);
    for line in &lines[start.row + 1..end.row] {
        out.push('\n');
        out.push_str(line);
    }
    out.push('\n');
    out.push_str(last);
    out
}
