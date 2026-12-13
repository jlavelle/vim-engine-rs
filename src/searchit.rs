use std::cell::RefCell;
use std::collections::HashMap;

use crate::chars::{char_length, char_start};
use crate::regex::VimRegex;
use crate::utf8::{byte_to_char, char_len, char_to_byte};

pub const MAXCOL: usize = 0x7fff_ffff;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SearchPos {
    /// 1-based line number; 0 means "before the first line".
    pub lnum: usize,
    /// Character column, or `MAXCOL` for "past the end of the line".
    pub col: usize,
}

#[derive(Debug, Clone, Copy, Default)]
pub struct SearchFlags {
    /// `SEARCH_END`: put the position on the last character of the match.
    pub end: bool,
    /// `SEARCH_START`: accept a match at the position itself.
    pub start: bool,
    /// `SEARCH_NOOF`: with `end`, still report the start of the match.
    pub no_offset: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SearchResult {
    pub wrapped: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MatchAt {
    pub start_lnum: usize,
    pub start_col: usize,
    pub end_lnum: usize,
    pub end_col: usize,
    pub line_count: usize,
}

/// What a scan for a pattern found: no match begins from `from` up to `index`, where one begins whose text, after
/// `\zs` and `\ze`, runs from `start` to `end`, or `usize::MAX` when none follows.
#[derive(Debug, Clone, Copy)]
struct Scan {
    from: usize,
    index: usize,
    start: usize,
    end: usize,
    /// How many lines back a search towards the buffer's start looks next for a line with a match.
    stride: usize,
}

#[derive(Debug, Clone)]
pub struct SearchBuffer {
    pub text: String,
    ascii: bool,
    /// Byte offset of each line's start in `text`.
    starts: Vec<usize>,
    scans: RefCell<HashMap<usize, Scan>>,
}

impl SearchBuffer {
    pub fn new(lines: &[String]) -> Self {
        let total_bytes: usize = lines.iter().map(|l| l.len() + 1).sum();
        let mut text = String::with_capacity(total_bytes);
        let mut starts = Vec::with_capacity(lines.len());
        let mut offset = 0;
        for line in lines {
            starts.push(offset);
            text.push_str(line);
            text.push('\n');
            offset += line.len() + 1;
        }
        Self {
            ascii: text.is_ascii(),
            text,
            starts,
            scans: RefCell::new(HashMap::new()),
        }
    }

    /// Whether the text is all ASCII, which a search of it may rely on.
    pub fn is_ascii(&self) -> bool {
        self.ascii
    }

    pub fn line_count(&self) -> usize {
        self.starts.len()
    }

    #[inline]
    pub fn line_start_byte(&self, row: usize) -> usize {
        self.starts.get(row).copied().unwrap_or(self.text.len())
    }

    #[inline]
    pub fn line_end_byte(&self, row: usize) -> usize {
        if row + 1 < self.starts.len() {
            self.starts[row + 1] - 1
        } else {
            self.text.len().saturating_sub(1)
        }
    }

    #[inline]
    pub fn row_str(&self, row: usize) -> &str {
        if row >= self.starts.len() {
            return "";
        }
        let start = self.starts[row];
        let end = self.line_end_byte(row);
        &self.text[start..end]
    }

    pub fn line(&self, lnum: usize) -> &str {
        if lnum == 0 {
            return "";
        }
        self.row_str(lnum - 1)
    }

    pub fn pos_at_byte(&self, byte_offset: usize) -> crate::pos::Pos {
        let (lnum, col) = self.lnum_at_byte(byte_offset);
        crate::pos::Pos::new(lnum.saturating_sub(1), col)
    }

    /// The position of `byte_offset`, where the end of the newline after the last line is the start of the line below.
    fn lnum_at(&self, byte_offset: usize) -> (usize, usize) {
        if byte_offset >= self.text.len() {
            return (self.starts.len() + 1, 0);
        }
        self.lnum_at_byte(byte_offset)
    }

    fn lnum_at_byte(&self, byte_offset: usize) -> (usize, usize) {
        let idx = self
            .starts
            .partition_point(|&s| s <= byte_offset)
            .saturating_sub(1);
        let line_start = self.starts[idx];
        let rel_byte = byte_offset - line_start;
        let col = byte_to_char(self.row_str(idx), rel_byte);
        (idx + 1, col)
    }

    fn scan_from(&self, regex: &VimRegex, from: usize, stride: usize) -> Scan {
        match regex.find_with_origin_hinted(&self.text, from, self.ascii) {
            Some((index, range)) => Scan {
                from,
                index,
                start: range.start,
                end: range.end,
                stride,
            },
            None => Scan {
                from,
                index: usize::MAX,
                start: usize::MAX,
                end: usize::MAX,
                stride,
            },
        }
    }

    fn match_from(&self, regex: &VimRegex, byte_offset: usize, row: usize, backward: bool) -> Scan {
        let id = regex.id();
        let known = self.scans.borrow().get(&id).copied();
        if let Some(k) = known
            && byte_offset >= k.from
            && byte_offset <= k.index
        {
            return k;
        }
        let scan = if backward
            && let Some(k) = known
            && self.starts.get(row + 1).copied() == Some(k.from)
        {
            let mut stride = k.stride;
            loop {
                let start_row = row.saturating_sub(stride);
                let mut s = self.scan_from(regex, self.starts[start_row], stride);
                if s.index >= k.from {
                    s.index = k.index;
                    s.start = k.start;
                    s.end = k.end;
                    s.stride = stride.saturating_mul(4).saturating_add(3);
                    break s;
                }
                if s.index >= byte_offset {
                    break s;
                }
                stride >>= 1;
            }
        } else {
            self.scan_from(regex, byte_offset, 1)
        };
        self.scans.borrow_mut().insert(id, scan);
        scan
    }

    pub fn exec_at(
        &self,
        regex: &VimRegex,
        lnum: usize,
        col: usize,
        backward: bool,
    ) -> Option<MatchAt> {
        if lnum == 0 || lnum > self.starts.len() {
            return None;
        }
        let row = lnum - 1;
        let line = self.row_str(row);
        let line_start = self.starts[row];
        let line_end = line_start + line.len();
        let col_byte = char_to_byte(line, col);
        let scan = self.match_from(regex, line_start + col_byte, row, backward && col == 0);
        if scan.index > line_end {
            return None;
        }
        let (start_lnum, start_col) = self.lnum_at(scan.start);
        let (end_lnum, end_col) = self.lnum_at(scan.end);
        Some(MatchAt {
            start_lnum,
            start_col,
            end_lnum,
            end_col,
            line_count: end_lnum - lnum + 1,
        })
    }
}

/// Searches `count` times from `pos` in direction `dir` (1 or -1), leaving `pos` at the last match found.
#[allow(clippy::too_many_arguments)]
pub fn searchit(
    buffer: &SearchBuffer,
    regex: &VimRegex,
    pos: &mut SearchPos,
    mut end_pos: Option<&mut SearchPos>,
    dir: i32,
    mut count: usize,
    flags: SearchFlags,
    wrapscan: bool,
) -> Option<SearchResult> {
    let line_count = buffer.line_count();
    let mut wrapped = false;
    let mut first_match = true;
    let mut found;

    loop {
        let start_char_len = if pos.col == MAXCOL {
            0
        } else if pos.lnum >= 1 && pos.lnum <= line_count && pos.col < MAXCOL - 2 {
            let line = buffer.line(pos.lnum);
            if char_len(line) <= pos.col {
                1
            } else {
                char_length(line, pos.col)
            }
        } else {
            1
        };
        let extra_col = if dir == 1 {
            if flags.start { 0 } else { start_char_len }
        } else if flags.start {
            start_char_len
        } else {
            0
        };

        let start_pos = *pos;
        found = false;
        let mut at_first_line = true;
        if pos.lnum == 0 {
            pos.lnum = 1;
            pos.col = 0;
            at_first_line = false;
        }

        let mut lnum: isize = if dir == -1 && start_pos.col == 0 && !flags.start {
            at_first_line = false;
            pos.lnum as isize - 1
        } else {
            pos.lnum as isize
        };

        for loop_idx in 0..=1 {
            while lnum > 0 && (lnum as usize) <= line_count {
                let cur_lnum = lnum as usize;
                if let Some(mut m) = buffer.exec_at(regex, cur_lnum, 0, dir == -1) {
                    let mut ptr_len = char_len(buffer.line(m.start_lnum));
                    let mut match_ok = true;
                    if dir == 1 && at_first_line {
                        while m.start_lnum == cur_lnum
                            && if flags.end && first_match {
                                m.line_count == 1
                                    && (m.end_col as isize - 1)
                                        < (start_pos.col + extra_col) as isize
                            } else {
                                let adj = usize::from(m.start_col >= ptr_len);
                                (m.start_col as isize - adj as isize)
                                    < (start_pos.col + extra_col) as isize
                            }
                        {
                            if m.line_count > 1 {
                                match_ok = false;
                                break;
                            }
                            let mut match_col = m.end_col;
                            if match_col == m.start_col && match_col < ptr_len {
                                match_col += char_length(buffer.line(m.start_lnum), match_col);
                            }
                            if match_col == 0 && flags.start {
                                break;
                            }
                            let rest = if match_col >= ptr_len {
                                None
                            } else {
                                buffer.exec_at(regex, m.start_lnum, match_col, false)
                            };
                            let Some(next_m) = rest else {
                                match_ok = false;
                                break;
                            };
                            m = next_m;
                            ptr_len = char_len(buffer.line(m.start_lnum));
                        }
                        if !match_ok {
                            lnum += dir as isize;
                            at_first_line = false;
                            continue;
                        }
                    }
                    if dir == -1 {
                        let mut accepted: Option<MatchAt> = None;
                        loop {
                            let before = if flags.end {
                                m.end_lnum < start_pos.lnum
                                    || (m.end_lnum == start_pos.lnum
                                        && (m.end_col as isize - 1)
                                            < (start_pos.col + extra_col) as isize)
                            } else {
                                m.start_lnum < start_pos.lnum
                                    || (m.start_lnum == start_pos.lnum
                                        && m.start_col < start_pos.col + extra_col)
                            };
                            if loop_idx != 0 || before {
                                accepted = Some(m);
                            } else {
                                break;
                            }
                            if m.line_count > 1 {
                                break;
                            }
                            let mut match_col = m.end_col;
                            if match_col == m.start_col && match_col < ptr_len {
                                match_col += char_length(buffer.line(m.start_lnum), match_col);
                            }
                            let rest = if match_col >= ptr_len {
                                None
                            } else {
                                buffer.exec_at(regex, m.start_lnum, match_col, false)
                            };
                            let Some(next_m) = rest else {
                                break;
                            };
                            m = next_m;
                            ptr_len = char_len(buffer.line(m.start_lnum));
                        }
                        let Some(acc) = accepted else {
                            lnum += dir as isize;
                            at_first_line = false;
                            continue;
                        };
                        m = acc;
                    }

                    let empty = m.start_lnum == m.end_lnum && m.start_col == m.end_col;
                    if flags.end && !flags.no_offset && !empty {
                        pos.lnum = m.end_lnum;
                        pos.col = m.end_col;
                        if m.end_col == 0 {
                            if pos.lnum > 1 {
                                pos.lnum -= 1;
                                pos.col = char_len(buffer.line(pos.lnum));
                            }
                        } else {
                            pos.col -= 1;
                            if pos.lnum <= line_count {
                                pos.col = char_start(buffer.line(pos.lnum), pos.col);
                            }
                        }
                        if let Some(ep) = end_pos.as_deref_mut() {
                            ep.lnum = m.start_lnum;
                            ep.col = m.start_col;
                        }
                    } else {
                        pos.lnum = m.start_lnum;
                        pos.col = m.start_col;
                        if let Some(ep) = end_pos.as_deref_mut() {
                            ep.lnum = m.end_lnum;
                            ep.col = m.end_col;
                        }
                    }
                    found = true;
                    first_match = false;
                    break;
                }
                if loop_idx != 0 && cur_lnum == start_pos.lnum {
                    break;
                }
                lnum += dir as isize;
                at_first_line = false;
            }
            at_first_line = false;
            if !wrapscan || found || loop_idx != 0 {
                break;
            }
            lnum = if dir == -1 { line_count as isize } else { 1 };
            wrapped = true;
        }

        count = count.saturating_sub(1);
        if count == 0 || !found {
            break;
        }
    }

    if !found {
        return None;
    }
    if pos.lnum > line_count {
        pos.lnum = line_count;
        pos.col = char_len(buffer.line(line_count)).saturating_sub(1);
    }
    Some(SearchResult { wrapped })
}
