//! Characters as Vim counts them in a line: a code point together with the composing characters after it, so
//! `e` with a combining acute is one character that the cursor steps over and an operator takes whole. Columns are
//! Unicode scalar indices into the line, as everywhere in this crate.

mod tables;

use std::borrow::Cow;

use tables::{
    COMBINING, DOUBLE_WIDTH, EMOJI_ALL, EMOJI_WIDE, NON_PRINTABLE, TO_LOWER, TO_UPPER, WORD_CLASSES,
};

use crate::utf8::{char_len, char_to_byte};

fn in_table(table: &[(u32, u32)], code: u32) -> bool {
    table
        .binary_search_by(|&(low, high)| {
            if code < low {
                std::cmp::Ordering::Greater
            } else if code > high {
                std::cmp::Ordering::Less
            } else {
                std::cmp::Ordering::Equal
            }
        })
        .is_ok()
}

/// Whether `code` is a composing character, which `utf_iscomposing()` lists.
pub fn is_composing(code: u32) -> bool {
    code >= 0x300 && in_table(COMBINING, code)
}

const LAM: u32 = 0x644;

const fn is_alef(code: u32) -> bool {
    matches!(code, 0x622 | 0x623 | 0x625 | 0x627)
}

/// Whether `code` joins the character before it, whose first code point is `base`, as `utfc_ptr2len()` decides.
fn joins(base: u32, code: u32) -> bool {
    is_composing(code) || (base == LAM && is_alef(code))
}

/// The byte where the character that starts at byte `start` of `line` ends; `start` itself at the end of the line.
fn cluster_end(line: &str, start: usize) -> usize {
    let bytes = line.as_bytes();
    if let Some(&lead) = bytes.get(start)
        && lead < 0x80
        && bytes.get(start + 1).is_none_or(|&next| next < 0x80)
    {
        return start + 1;
    }
    let mut rest = line[start..].char_indices();
    let Some((_, base)) = rest.next() else {
        return start;
    };
    let base = base as u32;
    let mut end = start + line[start..].chars().next().map_or(0, char::len_utf8);
    let mut first = true;
    for (offset, ch) in rest {
        let code = ch as u32;
        let joined = if first {
            joins(base, code)
        } else {
            is_composing(code)
        };
        if !joined {
            break;
        }
        first = false;
        end = start + offset + ch.len_utf8();
    }
    end
}

/// The characters of `text`, each with the composing characters that follow it.
pub fn clusters(text: &str) -> Vec<&str> {
    let mut result = Vec::new();
    let mut start = 0;
    while start < text.len() {
        let end = cluster_end(text, start).max(start + 1);
        result.push(&text[start..end]);
        start = end;
    }
    result
}

/// The number of code points of the character at `col`, 0 at or past the end of the line.
pub fn char_length(line: &str, col: usize) -> usize {
    let start = char_to_byte(line, col);
    if start >= line.len() {
        return 0;
    }
    let end = cluster_end(line, start);
    if end - start == 1 {
        1
    } else {
        char_len(&line[start..end])
    }
}

/// The column where the character that covers `col` starts, as `mb_head_off()` finds it; `col` itself past the end.
pub fn char_start(line: &str, col: usize) -> usize {
    if col == 0 || line.is_ascii() || col >= char_len(line) {
        return col;
    }
    let mut start = col;
    let mut byte = char_to_byte(line, col);
    loop {
        if start == 0 {
            return 0;
        }
        let Some(ch) = line[byte..].chars().next() else {
            return start;
        };
        let Some(before) = line[..byte].chars().next_back() else {
            return 0;
        };
        let code = ch as u32;
        if is_composing(code) {
            start -= 1;
            byte -= before.len_utf8();
        } else if is_alef(code) && before as u32 == LAM {
            return start - 1;
        } else {
            return start;
        }
    }
}

/// The column of the character after the one at `col`.
pub fn next_col(line: &str, col: usize) -> usize {
    col + char_length(line, col).max(1)
}

/// The column of the character before `col`, or 0; one less than `col` past the end of the line.
pub fn prev_col(line: &str, col: usize) -> usize {
    if col == 0 {
        0
    } else if col > char_len(line) {
        col - 1
    } else {
        char_start(line, col - 1)
    }
}

/// The column of the last character of `line`, 0 when it is empty.
pub fn last_col(line: &str) -> usize {
    match char_len(line) {
        0 => 0,
        len => char_start(line, len - 1),
    }
}

/// The character at `col`, "" past the end.
pub fn char_at(line: &str, col: usize) -> &str {
    let start = char_to_byte(line, col);
    &line[start..cluster_end(line, start)]
}

/// The characters of `text`, in order.
pub fn chars(text: &str) -> Vec<&str> {
    let mut result = Vec::with_capacity(text.len());
    let mut start = 0;
    while start < text.len() {
        let end = cluster_end(text, start);
        result.push(&text[start..end]);
        start = end;
    }
    result
}

/// The column `count` characters after `col`, or the line's length when it ends first.
pub fn col_after(line: &str, col: usize, count: usize) -> usize {
    let len = char_len(line);
    if col >= len {
        return col;
    }
    let mut byte = char_to_byte(line, col);
    let mut at = col;
    for _ in 0..count {
        if byte >= line.len() {
            break;
        }
        let end = cluster_end(line, byte);
        at += char_len(&line[byte..end]);
        byte = end;
    }
    at.min(len)
}

/// The column `count` characters before `col`, or 0.
pub fn col_before(line: &str, col: usize, count: usize) -> usize {
    let mut at = col;
    for _ in 0..count {
        if at == 0 {
            break;
        }
        at = prev_col(line, at);
    }
    at
}

/// The screen cells the character `ch` takes at screen column `column`, as Vim's `ptr2cells()` and
/// `win_lbr_chartabsize()` count them with 'ambiwidth' single and 'emoji' on: a tab reaches the next tab stop, a
/// control character shows as `^X`, other unprintable characters as `<xx>` or `<xxxx>`, and composing characters
/// take no cells of their own.
pub fn char_width(ch: char, column: usize, tabstop: usize) -> usize {
    let code = ch as u32;
    if code < 0x80 {
        return match code {
            0x09 => {
                let tabstop = tabstop.max(1);
                tabstop - (column % tabstop)
            }
            0x00..=0x1f | 0x7f => 2,
            _ => 1,
        };
    }
    if code < 0xa0 {
        return 4;
    }
    if code < 0x100 {
        return 1;
    }
    if in_table(NON_PRINTABLE, code) {
        return 6;
    }
    if in_table(DOUBLE_WIDTH, code) || in_table(EMOJI_WIDE, code) {
        2
    } else {
        1
    }
}

/// How Vim shows the character `ch` on screen, other than a tab: `^X`, `<xx>` and `<xxxx>` for unprintable ones.
pub fn display_text(ch: char) -> Cow<'static, str> {
    let code = ch as u32;
    match code {
        0x00..=0x1f => Cow::Owned(format!("^{}", char::from(code as u8 + 0x40))),
        0x7f => Cow::Borrowed("^?"),
        0x80..=0x9f => Cow::Owned(format!("<{code:x}>")),
        _ if code >= 0x100 && in_table(NON_PRINTABLE, code) => Cow::Owned(format!("<{code:04x}>")),
        _ => Cow::Owned(ch.to_string()),
    }
}

/// The column of the code point that holds byte `byte` of the line's UTF-8 encoding, where a Vim column kept in bytes
/// lands; past the end, as many columns past it as bytes.
pub fn col_of_byte(line: &str, byte: usize) -> usize {
    let mut bytes = 0;
    for (col, ch) in line.chars().enumerate() {
        bytes += ch.len_utf8();
        if bytes > byte {
            return col;
        }
    }
    char_len(line) + byte.saturating_sub(bytes)
}

/// The number of bytes of `text` in UTF-8, the unit Vim keeps columns in.
pub const fn byte_length(text: &str) -> usize {
    text.len()
}

fn case_convert(table: &[(u32, u32, i32, i32)], code: u32) -> u32 {
    let at = table.partition_point(|&(_, last, _, _)| last < code);
    if let Some(&(first, last, step, delta)) = table.get(at)
        && first <= code
        && code <= last
        && (i64::from(code) - i64::from(first)) % i64::from(step) == 0
    {
        return code.saturating_add_signed(delta);
    }
    code
}

fn upper_code(code: u32) -> u32 {
    if code < 0x80 {
        return if (0x61..=0x7a).contains(&code) {
            code - 0x20
        } else {
            code
        };
    }
    case_convert(TO_UPPER, code)
}

fn lower_code(code: u32) -> u32 {
    if code < 0x80 {
        return if (0x41..=0x5a).contains(&code) {
            code + 0x20
        } else {
            code
        };
    }
    case_convert(TO_LOWER, code)
}

/// Whether `code` is a lower case letter, as Vim's `MB_ISLOWER()` decides.
pub fn is_lower_code(code: u32) -> bool {
    upper_code(code) != code || code == 0xdf
}

/// Whether `code` is an upper case letter, as Vim's `MB_ISUPPER()` decides.
pub fn is_upper_code(code: u32) -> bool {
    lower_code(code) != code
}

/// `text` with each code point mapped by `map`, as Vim's `swapchar()` goes over them.
fn map_codes(text: &str, map: impl Fn(u32) -> u32) -> String {
    text.chars()
        .map(|ch| char::from_u32(map(ch as u32)).unwrap_or(ch))
        .collect()
}

/// `swapchar()` makes `ß` the capital `ẞ`, which `utf_toupper()` does not.
const SHARP_S: u32 = 0xdf;
const CAPITAL_SHARP_S: u32 = 0x1e9e;

/// `text` in upper case, as `gU` makes it: each lower case letter that has an upper case form gets it.
pub fn to_upper(text: &str) -> String {
    map_codes(text, |code| {
        if code == SHARP_S {
            CAPITAL_SHARP_S
        } else if is_lower_code(code) {
            upper_code(code)
        } else {
            code
        }
    })
}

/// `text` in lower case, as `gu` makes it.
pub fn to_lower(text: &str) -> String {
    map_codes(text, |code| {
        if !is_lower_code(code) && is_upper_code(code) {
            lower_code(code)
        } else {
            code
        }
    })
}

/// `text` with the case of each letter swapped, as `~` swaps it.
pub fn toggle_case(text: &str) -> String {
    map_codes(text, |code| {
        if code == SHARP_S {
            CAPITAL_SHARP_S
        } else if is_lower_code(code) {
            upper_code(code)
        } else if is_upper_code(code) {
            lower_code(code)
        } else {
            code
        }
    })
}

/// A run of characters from U+0100 up that `char_class()` puts in one class.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ClassRun {
    pub first: u32,
    pub last: u32,
    pub class: u32,
}

/// The runs of characters from U+0100 up that `char_class()` puts in one class, in order.
pub fn class_runs() -> Vec<ClassRun> {
    let mut starts = vec![0x100];
    for &(first, last, _) in WORD_CLASSES {
        starts.extend([first, last + 1]);
    }
    for &(first, last) in EMOJI_ALL {
        starts.extend([first, last + 1]);
    }
    starts.retain(|&start| (0x100..=0x10_ffff).contains(&start));
    starts.sort_unstable();
    starts.dedup();
    let mut runs: Vec<ClassRun> = Vec::new();
    for (i, &first) in starts.iter().enumerate() {
        let last = starts.get(i + 1).map_or(0x10_ffff, |&next| next - 1);
        let class = class_of_code(first);
        match runs.last_mut() {
            Some(previous) if previous.class == class && previous.last + 1 == first => {
                previous.last = last;
            }
            _ => runs.push(ClassRun { first, last, class }),
        }
    }
    runs
}

fn class_of_code(code: u32) -> u32 {
    if code < 0x100 {
        if matches!(code, 0x20 | 0x09 | 0x00 | 0xa0) {
            return 0;
        }
        let keyword = (0x30..=0x39).contains(&code)
            || code == 0x5f
            || code >= 0xc0
            || is_lower_code(code)
            || is_upper_code(code);
        return if keyword { 2 } else { 1 };
    }
    if in_table(EMOJI_ALL, code) {
        return 3;
    }
    WORD_CLASSES
        .binary_search_by(|&(low, high, _)| {
            if code < low {
                std::cmp::Ordering::Greater
            } else if code > high {
                std::cmp::Ordering::Less
            } else {
                std::cmp::Ordering::Equal
            }
        })
        .map_or(2, |index| WORD_CLASSES[index].2)
}

/// The class Vim's word motions give the character `ch`, as `utf_class()` with the default 'iskeyword': 0 for
/// blanks, 1 for punctuation, 2 for word characters, 3 for emoji, and a class of their own for CJK and other scripts.
pub fn char_class(ch: char) -> u32 {
    class_of_code(ch as u32)
}
