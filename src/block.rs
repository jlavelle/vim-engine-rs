use crate::chars::{char_width, chars};
use crate::utf8::char_len;

/// The operators `block_prep()` treats apart from the rest when it splits a tab at either edge.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BlockOp {
    Insert,
    Append,
    Replace,
    Other,
}

/// How `block_prep()` is asked to measure a row.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BlockPrepOptions {
    /// True for the operators that change the text and false for those that only read it, as Vim's `is_del`.
    pub is_del: bool,
    pub op: BlockOp,
    pub tabstop: usize,
}

/// One row of a Visual block that covers screen columns `start` to `end`, both included, as Vim's `block_prep()`
/// (ops.c) measures it: the whole characters inside, from character column `textcol` for `textlen` characters, and
/// the spaces that stand for the part of a tab or wide character the block cuts at its left (`startspaces`) and right
/// (`endspaces`) edge.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct BlockRow {
    pub textcol: usize,
    pub textlen: usize,
    pub startspaces: usize,
    pub endspaces: usize,
    /// The row ends before the block's right edge, or before its left edge when `textlen` is 0.
    pub is_short: bool,
    /// The block lies inside one character.
    pub is_one_char: bool,
    /// The screen column `textcol` starts at once the cut character is left out, and the widths of the cut characters.
    pub start_vcol: usize,
    pub end_vcol: usize,
    pub start_char_vcols: usize,
    pub end_char_vcols: usize,
}

pub fn block_prep(line: &str, start: usize, end: usize, options: BlockPrepOptions) -> BlockRow {
    let BlockPrepOptions {
        is_del,
        op,
        tabstop,
    } = options;
    let clusters = chars(line);
    let mut offsets = Vec::with_capacity(clusters.len() + 1);
    let mut offset = 0;
    for cluster in &clusters {
        offsets.push(offset);
        offset += char_len(cluster);
    }
    offsets.push(offset);
    let width_at = |index: usize, vcol: usize| {
        clusters[index]
            .chars()
            .next()
            .map_or(0, |ch| char_width(ch, vcol, tabstop))
    };
    let span = (end + 1).saturating_sub(start);
    let mut row = BlockRow::default();
    let mut vcol = 0;
    let mut i = 0;
    let mut prev_start = 0;
    let mut incr = 0;
    while vcol < start && i < clusters.len() {
        incr = width_at(i, vcol);
        vcol += incr;
        prev_start = i;
        i += 1;
    }
    row.start_vcol = vcol;
    row.start_char_vcols = incr;
    let mut pstart = i;
    if vcol < start {
        row.end_vcol = vcol;
        row.is_short = true;
        if !is_del || op == BlockOp::Append {
            row.endspaces = span;
        }
    } else {
        row.startspaces = vcol - start;
        if is_del && row.startspaces != 0 {
            row.startspaces = row.start_char_vcols.saturating_sub(row.startspaces);
        }
        let mut pend = pstart;
        row.end_vcol = vcol;
        if row.end_vcol > end {
            row.is_one_char = true;
            match op {
                BlockOp::Insert => {
                    row.endspaces = row.start_char_vcols.saturating_sub(row.startspaces);
                }
                BlockOp::Append => {
                    row.startspaces += span;
                    row.endspaces = row.start_char_vcols.saturating_sub(row.startspaces);
                }
                BlockOp::Replace | BlockOp::Other => {
                    row.startspaces = span;
                    if is_del {
                        row.startspaces = row
                            .start_char_vcols
                            .saturating_sub(row.start_vcol.saturating_sub(start));
                        row.endspaces = row.end_vcol - end - 1;
                    }
                }
            }
        } else {
            let mut prev_end = pend;
            let mut v = row.end_vcol;
            while v <= end && pend < clusters.len() {
                prev_end = pend;
                incr = width_at(pend, v);
                v += incr;
                pend += 1;
            }
            row.end_vcol = v;
            if v <= end && (!is_del || matches!(op, BlockOp::Append | BlockOp::Replace)) {
                row.is_short = true;
                row.endspaces = if op == BlockOp::Append {
                    end - v + 1
                } else {
                    0
                };
            } else if v > end {
                row.endspaces = v - end - 1;
                if !is_del && row.endspaces != 0 {
                    row.endspaces = incr.saturating_sub(row.endspaces);
                    if pend != pstart {
                        pend = prev_end;
                    }
                }
            }
        }
        row.end_char_vcols = incr;
        if is_del && row.startspaces != 0 {
            pstart = prev_start;
        }
        row.textlen = offsets[pend] - offsets[pstart];
    }
    row.textcol = offsets[pstart];
    row
}
