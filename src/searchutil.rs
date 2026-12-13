use crate::chars::{char_length, char_start, chars};
use crate::searchit::{MAXCOL, SearchBuffer, SearchPos};
use crate::utf8::char_len;

pub use crate::chars::char_class;

/// `inc()` from `misc2.c`: moves onto the next character, the NUL after the last one, or the next line.
pub fn inc(buffer: &SearchBuffer, pos: &mut SearchPos) -> i32 {
    if pos.col != MAXCOL {
        let line = buffer.line(pos.lnum);
        let len = char_len(line);
        if pos.col < len {
            pos.col += char_length(line, pos.col);
            return if pos.col < len { 0 } else { 2 };
        }
    }
    if pos.lnum != buffer.line_count() {
        pos.col = 0;
        pos.lnum += 1;
        return 1;
    }
    -1
}

/// `incl()`: like `inc()`, but skips the NUL at the end of a non-empty line.
pub fn incl(buffer: &SearchBuffer, pos: &mut SearchPos) -> i32 {
    let mut result = inc(buffer, pos);
    if result >= 1 && pos.col > 0 {
        result = inc(buffer, pos);
    }
    result
}

/// `dec()` from `misc2.c`.
pub fn dec(buffer: &SearchBuffer, pos: &mut SearchPos) -> i32 {
    if pos.col == MAXCOL {
        pos.col = char_len(buffer.line(pos.lnum));
        return 0;
    }
    if pos.col > 0 {
        pos.col = char_start(buffer.line(pos.lnum), pos.col - 1);
        return 0;
    }
    if pos.lnum > 1 {
        pos.lnum -= 1;
        pos.col = char_len(buffer.line(pos.lnum));
        return 1;
    }
    -1
}

/// `decl()`: like `dec()`, but skips the NUL at the end of a non-empty line.
pub fn decl(buffer: &SearchBuffer, pos: &mut SearchPos) -> i32 {
    let mut result = dec(buffer, pos);
    if result == 1 && pos.col > 0 {
        result = dec(buffer, pos);
    }
    result
}

pub fn less_than(a: SearchPos, b: SearchPos) -> bool {
    a.lnum < b.lnum || (a.lnum == b.lnum && a.col < b.col)
}

fn in_macro(macros: &str, line: &str) -> bool {
    let m_bytes = macros.as_bytes();
    let mut chars = line.chars();
    let l0 = chars.next();
    let l1 = chars.next();
    let mut i = 0;
    while i < m_bytes.len() {
        let first = m_bytes[i] as char;
        let second = m_bytes.get(i + 1).map(|&b| b as char);
        let first_matches =
            l0 == Some(first) || (first == ' ' && (l0.is_none() || l0 == Some(' ')));
        let second_matches = (second.is_some() && l1 == second)
            || (matches!(second, None | Some(' '))
                && (l0.is_none() || l1.is_none() || l1 == Some(' ')));
        if first_matches && second_matches {
            return true;
        }
        i += 2;
    }
    false
}

const DEFAULT_SECTIONS: &str = "SHNHH HUnhsh";

fn starts_section(line: &str) -> bool {
    if line.starts_with('{') || line.starts_with('\x0c') {
        return true;
    }
    line.strip_prefix('.')
        .is_some_and(|rest| in_macro(DEFAULT_SECTIONS, rest))
}

/// Where `findpar(BACKWARD, 1, '{')` puts the cursor.
pub fn section_start_above(buffer: &SearchBuffer, lnum: usize) -> usize {
    let mut current = lnum;
    let mut skipped = false;
    let mut first = true;
    loop {
        if !buffer.line(current).is_empty() {
            skipped = true;
        }
        if !first && skipped && starts_section(buffer.line(current)) {
            return current;
        }
        if current <= 1 {
            return 1;
        }
        current -= 1;
        first = false;
    }
}

/// Whether `get_leader_len()` finds a comment leader in a line with the default 'comments'.
pub fn has_comment_leader(line: &str) -> bool {
    let trimmed = line.trim_start_matches([' ', '\t']);
    trimmed.starts_with("/*")
        || trimmed.starts_with('*')
        || trimmed.starts_with("//")
        || trimmed.starts_with('%')
        || trimmed.starts_with("XCOMM")
        || trimmed.starts_with('>')
        || trimmed
            .strip_prefix('#')
            .is_some_and(|r| r.is_empty() || r.starts_with([' ', '\t']))
        || trimmed
            .strip_prefix('-')
            .is_some_and(|r| r.is_empty() || r.starts_with([' ', '\t']))
}

/// `is_ident()` from `normal.c`: whether character `offset` of `line` is outside a C comment or string.
pub fn is_outside_comment_or_string(line: &str, offset: usize) -> bool {
    let mut in_comment = false;
    let mut in_string: Option<char> = None;
    let mut previous: Option<char> = None;
    for (i, ch) in line.chars().enumerate() {
        if i >= offset {
            break;
        }
        if let Some(q) = in_string {
            if previous != Some('\\') && ch == q {
                in_string = None;
            }
        } else if (ch == '"' || ch == '\'') && !in_comment {
            in_string = Some(ch);
        } else if in_comment {
            if previous == Some('*') && ch == '/' {
                in_comment = false;
            }
        } else if previous == Some('/') && ch == '*' {
            in_comment = true;
        } else if previous == Some('/') && ch == '/' {
            return false;
        }
        previous = Some(ch);
    }
    !in_comment && in_string.is_none()
}

/// `find_ident_at_pos()` from `normal.c`: the identifier at or after `start_col`, or with `string` the non-blank text when the
/// rest of the line has no identifier.
pub fn find_identifier(line: &str, start_col: usize, string: bool) -> Option<(usize, String)> {
    find_identifier_with(line, start_col, string, true)
}

/// Like `find_identifier`, but without `ident` it finds only the non-blank text.
pub fn find_identifier_with(
    line: &str,
    start_col: usize,
    string: bool,
    ident: bool,
) -> Option<(usize, String)> {
    let clusters = chars(line);
    let mut offsets = Vec::with_capacity(clusters.len() + 1);
    let mut offset = 0;
    for cluster in &clusters {
        offsets.push(offset);
        offset += char_len(cluster);
    }
    offsets.push(offset);
    let classes: Vec<u32> = clusters
        .iter()
        .map(|cluster| cluster.chars().next().map_or(0, char_class))
        .collect();
    let class_at = |at: usize| classes.get(at).copied().unwrap_or(0);
    let start_index = offsets
        .iter()
        .position(|&value| value >= start_col)
        .unwrap_or(clusters.len());
    let mut col = start_index;
    let mut pass = usize::from(!ident);
    let passes = if string { 2 } else { 1 };
    while pass < passes {
        col = start_index;
        while col < clusters.len() {
            let class = class_at(col);
            if class != 0 && (pass == 1 || class != 1) {
                break;
            }
            col += 1;
        }
        let this_class = class_at(col);
        while col > 0 && this_class != 0 {
            let previous_class = class_at(col - 1);
            if this_class != previous_class && (pass == 0 || previous_class == 0 || ident) {
                break;
            }
            col -= 1;
        }
        if !string || this_class >= 2 {
            break;
        }
        pass += 1;
    }
    if col >= clusters.len() {
        return None;
    }
    let this_class = class_at(col);
    let mut end = col;
    while end < clusters.len()
        && if pass == 0 {
            class_at(end) == this_class
        } else {
            class_at(end) != 0
        }
    {
        end += 1;
    }
    Some((offsets[col], clusters[col..end].concat()))
}
