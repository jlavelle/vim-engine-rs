use crate::algebra::folds::RowRange;
use crate::chars::{char_at, char_class, last_col, next_col, prev_col};
use crate::pos::Pos;
use crate::utf8::char_len;

/// The closed fold holding a row, which Vim's word motions treat as one line.
pub type ClosedFold = RowRange;

pub type ClosedFoldAt<'a> = &'a dyn Fn(usize) -> Option<RowRange>;

/// The character cluster at `p`, or `""` at the end of its line.
#[inline]
pub fn gchar_str(lines: &[String], p: Pos) -> &str {
    lines.get(p.row).map_or("", |l| char_at(l, p.col))
}

/// The base character at `p`, or `None` at the end of its line.
#[inline]
pub fn gchar(lines: &[String], p: Pos) -> Option<char> {
    gchar_str(lines, p).chars().next()
}

/// Moves forward one character: 0 within the line, 2 onto its end, 1 onto the next line, -1 at buffer end.
pub fn inc(lines: &[String], p: &mut Pos) -> i32 {
    let line = &lines[p.row];
    let len = char_len(line);
    if p.col < len {
        p.col = next_col(line, p.col);
        return if p.col < len { 0 } else { 2 };
    }
    if p.row + 1 < lines.len() {
        p.row += 1;
        p.col = 0;
        return 1;
    }
    -1
}

/// Moves back one character: 0 within the line, 1 onto the previous line's end, -1 at buffer start.
pub fn dec(lines: &[String], p: &mut Pos) -> i32 {
    if p.col > 0 {
        p.col = prev_col(&lines[p.row], p.col);
        return 0;
    }
    if p.row > 0 {
        p.row -= 1;
        p.col = char_len(&lines[p.row]);
        return 1;
    }
    -1
}

/// `inc`, skipping the end of a non-empty line.
pub fn incl(lines: &[String], p: &mut Pos) -> i32 {
    let mut r = inc(lines, p);
    if r >= 1 && p.col > 0 {
        r = inc(lines, p);
    }
    r
}

/// `dec`, skipping the end of a non-empty line.
pub fn decl(lines: &[String], p: &mut Pos) -> i32 {
    let mut r = dec(lines, p);
    if r == 1 && p.col > 0 {
        r = dec(lines, p);
    }
    r
}

/// Vim's character class for word motions: 0 for blanks and line ends, 1 for punctuation, 2 for word characters.
pub fn cls(lines: &[String], p: Pos, big_word: bool) -> u32 {
    let c = gchar_str(lines, p);
    if is_blank(c) {
        return 0;
    }
    let Some(base) = c.chars().next() else {
        return 0;
    };
    let class = char_class(base);
    if class != 0 && big_word { 1 } else { class }
}

fn is_empty_line(lines: &[String], p: Pos) -> bool {
    lines[p.row].is_empty()
}

fn skip_chars(lines: &[String], p: &mut Pos, c: u32, big: bool, forward: bool) -> bool {
    while cls(lines, *p, big) == c {
        let step = if forward {
            inc(lines, p)
        } else {
            dec(lines, p)
        };
        if step == -1 {
            return true;
        }
    }
    false
}

fn to_fold_end(lines: &[String], p: &mut Pos, closed_fold_at: Option<ClosedFoldAt<'_>>) {
    if let Some(fold) = closed_fold_at.and_then(|f| f(p.row)) {
        p.row = fold.end;
        p.col = last_col(&lines[fold.end]);
    }
}

fn to_fold_start(p: &mut Pos, closed_fold_at: Option<ClosedFoldAt<'_>>) {
    if let Some(fold) = closed_fold_at.and_then(|f| f(p.row)) {
        p.row = fold.start;
        p.col = 0;
    }
}

/// `w` and `W` from `p`, moving it.
pub fn fwd_word(lines: &[String], p: &mut Pos, count: usize, big: bool, eol: bool) -> bool {
    fwd_word_with_folds(lines, p, count, big, eol, None)
}

/// `w` and `W` from `p`, treating closed folds as single lines.
pub fn fwd_word_with_folds(
    lines: &[String],
    p: &mut Pos,
    mut count: usize,
    big: bool,
    eol: bool,
    closed_fold_at: Option<ClosedFoldAt<'_>>,
) -> bool {
    while count > 0 {
        count -= 1;
        to_fold_end(lines, p, closed_fold_at);
        let start = cls(lines, *p, big);
        let last_line = p.row == lines.len() - 1;
        let mut i = inc(lines, p);
        if i == -1 || (i >= 1 && last_line) {
            return false;
        }
        if i >= 1 && eol && count == 0 {
            return true;
        }
        if start != 0 {
            while cls(lines, *p, big) == start {
                i = inc(lines, p);
                if i == -1 || (i >= 1 && eol && count == 0) {
                    return true;
                }
            }
        }
        while cls(lines, *p, big) == 0 {
            if p.col == 0 && is_empty_line(lines, *p) {
                break;
            }
            i = inc(lines, p);
            if i == -1 || (i >= 1 && eol && count == 0) {
                return true;
            }
        }
    }
    true
}

/// `b` and `B` from `p`, moving it.
pub fn bck_word(lines: &[String], p: &mut Pos, count: usize, big: bool, stop: bool) -> bool {
    bck_word_with_folds(lines, p, count, big, stop, None)
}

/// `b` and `B` from `p`, treating closed folds as single lines.
pub fn bck_word_with_folds(
    lines: &[String],
    p: &mut Pos,
    mut count: usize,
    big: bool,
    mut stop: bool,
    closed_fold_at: Option<ClosedFoldAt<'_>>,
) -> bool {
    while count > 0 {
        count -= 1;
        to_fold_start(p, closed_fold_at);
        let start = cls(lines, *p, big);
        if dec(lines, p) == -1 {
            return false;
        }
        let mut finished = false;
        if !stop || start == cls(lines, *p, big) || start == 0 {
            while cls(lines, *p, big) == 0 {
                if p.col == 0 && is_empty_line(lines, *p) {
                    finished = true;
                    break;
                }
                if dec(lines, p) == -1 {
                    return true;
                }
            }
            if !finished && skip_chars(lines, p, cls(lines, *p, big), big, false) {
                return true;
            }
        }
        if !finished {
            inc(lines, p);
        }
        stop = false;
    }
    true
}

/// `e` and `E` from `p`, moving it.
pub fn end_word(
    lines: &[String],
    p: &mut Pos,
    count: usize,
    big: bool,
    stop: bool,
    empty: bool,
) -> bool {
    end_word_with_folds(lines, p, count, big, stop, empty, None)
}

/// `e` and `E` from `p`, treating closed folds as single lines.
pub fn end_word_with_folds(
    lines: &[String],
    p: &mut Pos,
    mut count: usize,
    big: bool,
    mut stop: bool,
    empty: bool,
    closed_fold_at: Option<ClosedFoldAt<'_>>,
) -> bool {
    while count > 0 {
        count -= 1;
        to_fold_end(lines, p, closed_fold_at);
        let start = cls(lines, *p, big);
        if inc(lines, p) == -1 {
            return false;
        }
        let mut finished = false;
        if cls(lines, *p, big) == start && start != 0 {
            if skip_chars(lines, p, start, big, true) {
                return false;
            }
        } else if !stop || start == 0 {
            while cls(lines, *p, big) == 0 {
                if empty && p.col == 0 && is_empty_line(lines, *p) {
                    finished = true;
                    break;
                }
                if inc(lines, p) == -1 {
                    return false;
                }
            }
            if !finished && skip_chars(lines, p, cls(lines, *p, big), big, true) {
                return false;
            }
        }
        if !finished {
            dec(lines, p);
        }
        stop = false;
    }
    true
}

/// `ge` and `gE` from `p`, moving it.
pub fn bckend_word(lines: &[String], p: &mut Pos, mut count: usize, big: bool, eol: bool) -> bool {
    while count > 0 {
        count -= 1;
        let start = cls(lines, *p, big);
        let mut i = dec(lines, p);
        if i == -1 {
            return false;
        }
        if eol && i == 1 {
            return true;
        }
        if start != 0 {
            while cls(lines, *p, big) == start {
                i = dec(lines, p);
                if i == -1 || (eol && i == 1) {
                    return true;
                }
            }
        }
        while cls(lines, *p, big) == 0 {
            if p.col == 0 && is_empty_line(lines, *p) {
                break;
            }
            i = dec(lines, p);
            if i == -1 || (eol && i == 1) {
                return true;
            }
        }
    }
    true
}

fn is_blank(c: &str) -> bool {
    c == " " || c == "\t"
}

fn is_sentence_punct(c: &str) -> bool {
    matches!(c, "." | "!" | "?")
}

fn is_sentence_closer(c: &str) -> bool {
    matches!(c, ")" | "]" | "\"" | "'")
}

fn is_sentence_end_char(c: &str) -> bool {
    is_sentence_punct(c) || is_sentence_closer(c)
}

const SECTION_MACROS: &str = "SHNHH HUnhsh";
const PARAGRAPH_MACROS: &str = "IPLPPPQPP TPHPLIPpLpItpplpipbp";

fn in_macro(macros: &str, text: &str) -> bool {
    let m_bytes = macros.as_bytes();
    let mut chars = text.chars();
    let t0 = chars.next();
    let t1 = chars.next();
    let mut m = 0;
    while m < m_bytes.len() {
        let m0 = m_bytes[m] as char;
        let m1 = m_bytes.get(m + 1).map(|&b| b as char);
        let first = t0 == Some(m0) || (m0 == ' ' && (t0.is_none() || t0 == Some(' ')));
        let second = (m1.is_some() && t1 == m1)
            || (matches!(m1, None | Some(' '))
                && (t0.is_none() || t1.is_none() || t1 == Some(' ')));
        if first && second {
            return true;
        }
        m += 2;
    }
    false
}

/// Whether a paragraph or section starts at `row`, as Vim's `startPS()`.
pub fn starts_paragraph(lines: &[String], row: usize, para: Option<char>, both: bool) -> bool {
    let line = lines.get(row).map_or("", String::as_str);
    let c = line.chars().next();
    if c == para || c == Some('\x0c') || (both && c == Some('}')) {
        return true;
    }
    if let Some(rest) = line.strip_prefix('.') {
        return in_macro(SECTION_MACROS, rest)
            || (para.is_none() && in_macro(PARAGRAPH_MACROS, rest));
    }
    false
}

/// `)` (forward) and `(` from `p`, moving it to the start of the `count`th sentence.
pub fn find_sentence(lines: &[String], p: &mut Pos, forward: bool, mut count: usize) -> bool {
    let mut pos = *p;
    let step = if forward { incl } else { decl };
    let mut noskip = false;
    while count > 0 {
        count -= 1;
        let prev_pos = pos;
        let mut found = false;
        if gchar_str(lines, pos).is_empty() {
            loop {
                if step(lines, &mut pos) == -1 {
                    break;
                }
                if !gchar_str(lines, pos).is_empty() {
                    break;
                }
            }
            if forward {
                found = true;
            }
        } else if forward && pos.col == 0 && starts_paragraph(lines, pos.row, None, false) {
            if pos.row == lines.len() - 1 {
                return false;
            }
            pos.row += 1;
            found = true;
        } else if !forward {
            decl(lines, &mut pos);
        }

        if !found {
            let mut found_dot = false;
            loop {
                let c = gchar_str(lines, pos);
                if !(is_blank(c) || is_sentence_end_char(c)) {
                    break;
                }
                let mut t = pos;
                if decl(lines, &mut t) == -1 || (is_empty_line(lines, t) && forward) {
                    break;
                }
                if found_dot {
                    break;
                }
                if is_sentence_punct(c) {
                    found_dot = true;
                }
                let before = gchar_str(lines, t);
                if is_sentence_closer(c) && !is_sentence_end_char(before) {
                    break;
                }
                decl(lines, &mut pos);
            }
            let start_row = pos.row;
            loop {
                let c = gchar_str(lines, pos);
                if c.is_empty() || (pos.col == 0 && starts_paragraph(lines, pos.row, None, false)) {
                    if !forward && pos.row != start_row {
                        pos.row += 1;
                    }
                    break;
                }
                if is_sentence_punct(c) {
                    let mut t = pos;
                    let mut r;
                    let mut next;
                    loop {
                        r = inc(lines, &mut t);
                        next = gchar_str(lines, t);
                        if r == -1 || !is_sentence_closer(next) {
                            break;
                        }
                    }
                    if r == -1 || next.is_empty() || is_blank(next) {
                        pos = t;
                        if gchar_str(lines, pos).is_empty() {
                            inc(lines, &mut pos);
                        }
                        break;
                    }
                }
                if step(lines, &mut pos) == -1 {
                    if count > 0 {
                        return false;
                    }
                    noskip = true;
                    break;
                }
            }
        }
        while !noskip && is_blank(gchar_str(lines, pos)) {
            if incl(lines, &mut pos) == -1 {
                break;
            }
        }
        if pos == prev_pos {
            if step(lines, &mut pos) == -1 {
                if count > 0 {
                    return false;
                }
                break;
            }
            count += 1;
        }
    }
    *p = pos;
    true
}

/// Takes a cursor off the end of a line it stopped on, back onto the last character.
pub fn off_line_end(lines: &[String], p: &mut Pos) -> bool {
    if p.col == 0 || p.col < char_len(&lines[p.row]) {
        return false;
    }
    dec(lines, p);
    true
}
