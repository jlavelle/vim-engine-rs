use std::cmp::Ordering;

use crate::utf8::char_len;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct Pos {
    pub row: usize,
    pub col: usize,
}

impl Pos {
    pub const fn new(row: usize, col: usize) -> Self {
        Self { row, col }
    }
}

impl Ord for Pos {
    fn cmp(&self, other: &Self) -> Ordering {
        self.row
            .cmp(&other.row)
            .then_with(|| self.col.cmp(&other.col))
    }
}

impl PartialOrd for Pos {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

/// A span of text. `end` is exclusive.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Span {
    pub start: Pos,
    pub end: Pos,
}

pub fn compare_pos(a: Pos, b: Pos) -> Ordering {
    a.cmp(&b)
}

pub fn pos_equal(a: Pos, b: Pos) -> bool {
    a == b
}

pub fn order_pos(a: Pos, b: Pos) -> (Pos, Pos) {
    if a <= b { (a, b) } else { (b, a) }
}

pub fn offset_to_pos(lines: &[String], offset: usize) -> Pos {
    let mut remaining = offset;
    for (row, line) in lines.iter().enumerate() {
        let len = char_len(line);
        if remaining <= len {
            return Pos::new(row, remaining);
        }
        remaining -= len + 1;
    }
    let row = lines.len().saturating_sub(1);
    let col = lines.get(row).map_or(0, |l| char_len(l));
    Pos::new(row, col)
}

pub fn pos_to_offset(lines: &[String], pos: Pos) -> usize {
    let mut offset = 0;
    for line in lines.iter().take(pos.row) {
        offset += char_len(line) + 1;
    }
    offset + pos.col
}
