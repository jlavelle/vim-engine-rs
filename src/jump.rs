use std::collections::HashSet;

use crate::pos::Pos;
use crate::utf8::byte_to_char;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JumpTarget {
    pub pos: Pos,
    pub label: String,
}

#[allow(clippy::cast_precision_loss)]
fn subdivide(n: usize, keys: usize) -> Vec<usize> {
    let power = ((n as f64).ln() / (keys as f64).ln() + 1e-6).floor() as u32 - 1;
    let small = keys.pow(power);
    let large = small * keys;
    let large_count = (n - large) / (large - small);
    let small_count = keys - large_count - 1;
    let middle = n - small_count * small - large_count * large;
    let mut out = Vec::with_capacity(keys);
    out.resize(small_count, small);
    out.push(middle);
    out.resize(keys, large);
    out
}

/// Prefix-free labels for `n` targets: as many single keys as possible, longer labels for the rest.
pub fn jump_labels(n: usize, keys: &str) -> Vec<String> {
    let mut seen = HashSet::new();
    let alphabet: Vec<char> = keys.chars().filter(|&c| seen.insert(c)).collect();
    if n == 0 || alphabet.is_empty() {
        return Vec::new();
    }
    if alphabet.len() == 1 {
        return if n == 1 {
            vec![alphabet[0].to_string()]
        } else {
            Vec::new()
        };
    }
    if n <= alphabet.len() {
        return alphabet[..n].iter().map(char::to_string).collect();
    }
    let mut out = Vec::with_capacity(n);
    for (i, size) in subdivide(n, alphabet.len()).into_iter().enumerate() {
        if size == 1 {
            out.push(alphabet[i].to_string());
        } else {
            for label in jump_labels(size, keys) {
                let mut s = String::with_capacity(alphabet[i].len_utf8() + label.len());
                s.push(alphabet[i]);
                s.push_str(&label);
                out.push(s);
            }
        }
    }
    out
}

/// What to jump to, and with which labels.
#[derive(Debug, Clone, Copy)]
pub struct JumpQuery<'a> {
    pub chars: &'a str,
    pub cursor: Pos,
    /// The keys the labels are made of.
    pub keys: &'a str,
    /// Lowercase `chars` match either case.
    pub ignore_case: bool,
}

/// Every occurrence of `query.chars` in rows `top..=bottom` except at the cursor, labelled nearest first.
pub fn jump_targets(
    lines: &[String],
    top: usize,
    bottom: usize,
    query: JumpQuery<'_>,
    mut row_visible: impl FnMut(usize) -> bool,
) -> Vec<JumpTarget> {
    let JumpQuery {
        chars,
        cursor,
        keys,
        ignore_case,
    } = query;
    if chars.is_empty() || lines.is_empty() {
        return Vec::new();
    }
    let lower_chars = chars.to_lowercase();
    let fold = ignore_case && chars == lower_chars;
    let needle = if fold { lower_chars.as_str() } else { chars };
    let mut found = Vec::new();
    let last = bottom.min(lines.len() - 1);
    for (row, raw_line) in lines.iter().enumerate().take(last + 1).skip(top) {
        if !row_visible(row) {
            continue;
        }
        let folded;
        let line: &str = if fold {
            folded = raw_line.to_lowercase();
            &folded
        } else {
            raw_line
        };
        let mut search_from = 0usize;
        while search_from < line.len() {
            let Some(rel) = line[search_from..].find(needle) else {
                break;
            };
            let byte_idx = search_from + rel;
            let col = byte_to_char(line, byte_idx);
            if row != cursor.row || col != cursor.col {
                found.push(Pos::new(row, col));
            }
            let step = line[byte_idx..].chars().next().map_or(1, char::len_utf8);
            search_from = byte_idx + step;
        }
    }
    found.sort_by_key(|pos| (pos.row.abs_diff(cursor.row), pos.col.abs_diff(cursor.col)));
    let labels = jump_labels(found.len(), keys);
    found
        .into_iter()
        .zip(labels)
        .map(|(pos, label)| JumpTarget { pos, label })
        .collect()
}
