use std::collections::{HashSet, VecDeque};
use std::sync::LazyLock;

use crate::chars::{char_class, char_width, chars as line_clusters};
use crate::pos::Pos;
use crate::regex::VimRegex;
use crate::utf8::{byte_to_char, char_len, slice_from_char, slice_to_char};

fn is_blank(line: &str) -> bool {
    line.chars().all(char::is_whitespace)
}

pub fn leading_whitespace(line: &str) -> &str {
    let end = line
        .char_indices()
        .find(|&(_, ch)| !ch.is_whitespace())
        .map_or(line.len(), |(idx, _)| idx);
    &line[..end]
}

fn indent_width(indent: &str, tab_width: usize) -> usize {
    let tw = tab_width.max(1);
    let mut width = 0;
    for ch in indent.chars() {
        width = if ch == '\t' {
            (width / tw + 1) * tw
        } else {
            width + 1
        };
    }
    width
}

/// Comments or uncomments a block of lines the way Neovim's built-in `gc` does.
pub fn toggle_comment(lines: &[String], comment_string: &str) -> Result<Vec<String>, String> {
    let Some(marker_index) = comment_string.find("%s") else {
        return Err(format!(
            "\"{comment_string}\" is not a valid 'commentstring'"
        ));
    };
    let left = &comment_string[..marker_index];
    let right = &comment_string[marker_index + 2..];
    let trimmed_left = regex::escape(left.trim());
    let trimmed_right = regex::escape(right.trim());

    let non_blank: Vec<&String> = lines.iter().filter(|l| !is_blank(l)).collect();
    let commented_re = regex::Regex::new(&format!(r"^\s*{trimmed_left}.*{trimmed_right}\s*$"))
        .map_err(|e| e.to_string())?;

    if non_blank.iter().all(|line| commented_re.is_match(line)) {
        let exact_re = regex::Regex::new(&format!(
            r"^(\s*){}(.*){}(\s*)$",
            regex::escape(left),
            regex::escape(right)
        ))
        .map_err(|e| e.to_string())?;
        let trimmed_re =
            regex::Regex::new(&format!(r"^(\s*){trimmed_left}(.*){trimmed_right}(\s*)$"))
                .map_err(|e| e.to_string())?;
        return Ok(lines
            .iter()
            .map(|line| {
                let caps = exact_re
                    .captures(line)
                    .or_else(|| trimmed_re.captures(line));
                let Some(caps) = caps else {
                    return line.clone();
                };
                let indent = caps.get(1).map_or("", |m| m.as_str());
                let body = caps.get(2).map_or("", |m| m.as_str());
                let trail = caps.get(3).map_or("", |m| m.as_str());
                if is_blank(body) {
                    String::new()
                } else {
                    format!("{indent}{body}{trail}")
                }
            })
            .collect());
    }

    let indent = non_blank
        .iter()
        .map(|l| leading_whitespace(l))
        .min_by_key(|ws| ws.len())
        .unwrap_or("");
    Ok(lines
        .iter()
        .map(|line| {
            if is_blank(line) {
                line.clone()
            } else {
                format!("{indent}{left}{}{right}", &line[indent.len()..])
            }
        })
        .collect())
}

fn comment_leader_prefix_len(line: &str) -> Option<usize> {
    let bytes = line.as_bytes();
    let mut i = 0;
    while i < bytes.len() && line[i..].chars().next().is_some_and(char::is_whitespace) {
        i += line[i..].chars().next().unwrap().len_utf8();
    }
    let rest = &line[i..];
    let marker_len = if rest.starts_with('>') {
        let mut p = i;
        while p < bytes.len() && bytes[p] == b'>' {
            p += 1;
            while p < bytes.len() && line[p..].chars().next().is_some_and(char::is_whitespace) {
                p += line[p..].chars().next().unwrap().len_utf8();
            }
        }
        p - i
    } else if rest.starts_with("//") || rest.starts_with("/*") || rest.starts_with("*/") {
        2
    } else if rest.starts_with('%') {
        1
    } else if rest.starts_with("XCOMM") {
        5
    } else if rest.starts_with(['#', '-', '*'])
        && rest[1..].chars().next().is_none_or(char::is_whitespace)
    {
        1
    } else {
        return None;
    };
    let mut end = i + marker_len;
    if bytes.get(end) == Some(&b' ') {
        end += 1;
    }
    Some(end)
}

#[derive(Debug, Clone, Copy)]
pub struct FormatOptions {
    pub tabstop: usize,
    pub expandtab: bool,
    pub autoindent: bool,
    pub joinspaces: bool,
}

impl Default for FormatOptions {
    fn default() -> Self {
        Self {
            tabstop: 8,
            expandtab: true,
            autoindent: true,
            joinspaces: false,
        }
    }
}

fn leader_of(line: &str) -> &str {
    let Some(base_end) = comment_leader_prefix_len(line) else {
        return "";
    };
    let extra = leading_whitespace(&line[base_end..]).len();
    &line[..base_end + extra]
}

fn is_first_line_leader(leader: &str) -> bool {
    leader.trim() == "-"
}

fn same_leader(first: &str, next: &str) -> bool {
    if is_first_line_leader(first) {
        next.is_empty()
    } else {
        first.trim() == next.trim()
    }
}

pub fn indent_string(width: usize, tabstop: usize, expandtab: bool) -> String {
    if expandtab {
        return " ".repeat(width);
    }
    let ts = tabstop.max(1);
    format!("{}{}", "\t".repeat(width / ts), " ".repeat(width % ts))
}

pub fn display_width(text: &str, tabstop: usize) -> usize {
    let ts = tabstop.max(1);
    let mut width = 0;
    for ch in text.chars() {
        width = if ch == '\t' {
            (width / ts + 1) * ts
        } else {
            width + 1
        };
    }
    width
}

fn is_white(ch: char) -> bool {
    ch == ' ' || ch == '\t'
}

/// Formats lines as Vim's `gq` does.
pub fn format_lines(lines: &[String], textwidth: usize, options: FormatOptions) -> Vec<String> {
    format_paragraphs(lines, textwidth, options)
        .into_iter()
        .flat_map(|p| p.after)
        .collect()
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FormattedParagraph {
    pub before: Vec<String>,
    pub after: Vec<String>,
    /// For each line joined onto the first, the character length of the line it was joined to.
    pub join_columns: Vec<usize>,
}

pub fn format_paragraphs(
    lines: &[String],
    textwidth: usize,
    options: FormatOptions,
) -> Vec<FormattedParagraph> {
    let width = if textwidth > 0 { textwidth } else { 79 };
    let tabstop = options.tabstop.max(1);
    let mut paragraphs = Vec::new();
    let mut paragraph: Vec<String> = Vec::new();

    let flush = |paragraphs: &mut Vec<FormattedParagraph>, paragraph: &mut Vec<String>| {
        if !paragraph.is_empty() {
            let before = std::mem::take(paragraph);
            let after = format_paragraph(&before, width, tabstop, options);
            let jc = join_columns(&before, options.joinspaces);
            paragraphs.push(FormattedParagraph {
                before,
                after,
                join_columns: jc,
            });
        }
    };

    for line in lines {
        let leader = leader_of(line);
        if is_blank(&line[leader.len()..]) {
            flush(&mut paragraphs, &mut paragraph);
            paragraphs.push(FormattedParagraph {
                before: vec![line.clone()],
                after: vec![line.clone()],
                join_columns: Vec::new(),
            });
            continue;
        }
        if let Some(first) = paragraph.first()
            && !same_leader(leader_of(first), leader)
        {
            flush(&mut paragraphs, &mut paragraph);
        }
        paragraph.push(line.clone());
    }
    flush(&mut paragraphs, &mut paragraph);
    paragraphs
}

fn join_columns(paragraph: &[String], joinspaces: bool) -> Vec<usize> {
    let mut columns = Vec::with_capacity(paragraph.len().saturating_sub(1));
    let mut joined = paragraph[0].clone();
    for line in &paragraph[1..] {
        columns.push(char_len(&joined));
        let rest = line[leader_of(line).len()..].trim_start();
        joined = join_line(&joined, rest, joinspaces);
    }
    columns
}

fn format_paragraph(
    paragraph: &[String],
    width: usize,
    tabstop: usize,
    options: FormatOptions,
) -> Vec<String> {
    let first = &paragraph[0];
    let indent = indent_string(
        display_width(leading_whitespace(first), tabstop),
        tabstop,
        options.expandtab,
    );
    let leader = leader_of(first);
    let mut text = format!("{indent}{}", first.trim_start());
    for line in &paragraph[1..] {
        let rest = line[leader_of(line).len()..].trim_start();
        text = join_line(&text, rest, options.joinspaces);
    }
    let continuation = if is_first_line_leader(leader) {
        " ".repeat(display_width(leader, tabstop))
    } else if !leader.is_empty() {
        format!("{}{} ", leading_whitespace(leader), leader.trim())
    } else if !options.autoindent {
        String::new()
    } else {
        indent.clone()
    };
    let leader_length = if leader.is_empty() {
        0
    } else {
        char_len(&indent) + char_len(leader.trim_start())
    };
    let cont_char_len = char_len(&continuation);
    let mut result = Vec::new();
    loop {
        let min_len = if result.is_empty() {
            leader_length
        } else {
            cont_char_len
        };
        let Some((before, after)) = break_point(&text, width, tabstop, min_len) else {
            break;
        };
        let head = slice_to_char(&text, before).trim_end_matches([' ', '\t']);
        result.push(head.to_owned());
        text = format!("{continuation}{}", slice_from_char(&text, after));
    }
    result.push(text);
    result
}

fn join_line(line: &str, next: &str, joinspaces: bool) -> String {
    if next.is_empty() || next.starts_with(')') || line.is_empty() || line.ends_with('\t') {
        return format!("{line}{next}");
    }
    let mut rev = line.chars().rev();
    let last = rev.next();
    let before_last = rev.next();
    let spaces = join_space_count(last, before_last, joinspaces);
    format!("{line}{}{next}", " ".repeat(spaces))
}

/// How many spaces `do_join()` puts after a line ending in `before_last` and `last`:
/// one, none after a space, and one more after a sentence's end under 'joinspaces'.
pub fn join_space_count(last: Option<char>, before_last: Option<char>, joinspaces: bool) -> usize {
    let end = if last == Some(' ') { before_last } else { last };
    let base = usize::from(last != Some(' '));
    let extra = usize::from(joinspaces && matches!(end, Some('.' | '?' | '!')));
    base + extra
}

fn break_point(
    line: &str,
    width: usize,
    tabstop: usize,
    leader_length: usize,
) -> Option<(usize, usize)> {
    let trimmed = line.trim_end_matches([' ', '\t']);
    if display_width(trimmed, tabstop) <= width {
        return None;
    }
    let chars: Vec<char> = trimmed.chars().collect();
    let ts = tabstop.max(1);
    let mut wantcol = 0;
    let mut col_w = 0;
    for &ch in &chars {
        let next_w = if ch == '\t' {
            (col_w / ts + 1) * ts
        } else {
            col_w + 1
        };
        if next_w > width {
            break;
        }
        col_w = next_w;
        wantcol += 1;
    }
    let mut found = None;
    let mut col = chars.len().saturating_sub(1);
    while col > 0 {
        if is_white(chars[col]) {
            let after = col + 1;
            while col > 0 && is_white(chars[col]) {
                col -= 1;
            }
            if col == 0 && is_white(chars[col]) {
                break;
            }
            if col < leader_length {
                break;
            }
            found = Some((col + 1, after));
            if col < wantcol {
                break;
            }
        }
        col -= 1;
    }
    found
}

/// A span of one text, as character offsets, and what takes its place in another.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Regap {
    pub from: usize,
    pub to: usize,
    pub text: String,
    pub rejoined: bool,
}

struct Word {
    text: String,
    index: usize,
    end: usize,
    joins: Vec<Regap>,
}

pub fn rewrap_gaps(before: &[String], after: &[String]) -> Vec<Regap> {
    let old_text = before.join("\n");
    let new_text = after.join("\n");
    let old_chars: Vec<char> = old_text.chars().collect();
    let new_chars: Vec<char> = new_text.chars().collect();
    let new_words = words_after_leaders(after, None);
    let new_word_set: HashSet<&str> = new_words.iter().map(|w| w.text.as_str()).collect();
    let old_words = words_after_leaders(before, Some(&new_word_set));
    let mut gaps = Vec::new();
    let mut old_end = 0usize;
    let mut new_end = 0usize;

    let gap_to =
        |gaps: &mut Vec<Regap>, mut from: usize, to: usize, mut new_from: usize, new_to: usize| {
            while from < to
                && new_from < new_to
                && old_chars[from] == new_chars[new_from]
                && (is_white(old_chars[from])
                    || (old_chars[from] == '\n' && from + 1 < to && new_from + 1 < new_to))
            {
                from += 1;
                new_from += 1;
            }
            let text: String = new_chars[new_from..new_to].iter().collect();
            let line_start = if to > 0 {
                old_chars[..to]
                    .iter()
                    .rposition(|&c| c == '\n')
                    .map_or(0, |idx| idx + 1)
            } else {
                0
            };
            let old_seg_tail: String = if line_start < to {
                old_chars[line_start..to].iter().collect()
            } else {
                String::new()
            };
            let old_seg: String = old_chars[from..to].iter().collect();
            if line_start > from
                && !text.contains('\n')
                && comment_leader_prefix_len(&old_seg_tail).is_some()
            {
                gaps.push(Regap {
                    from,
                    to: line_start,
                    text,
                    rejoined: false,
                });
                gaps.push(Regap {
                    from: line_start,
                    to,
                    text: String::new(),
                    rejoined: false,
                });
            } else if old_seg != text {
                gaps.push(Regap {
                    from,
                    to,
                    text,
                    rejoined: false,
                });
            } else if text == "\n" {
                gaps.push(Regap {
                    from,
                    to,
                    text,
                    rejoined: true,
                });
            }
        };

    let a_strs: Vec<&str> = old_words.iter().map(|w| w.text.as_str()).collect();
    let b_strs: Vec<&str> = new_words.iter().map(|w| w.text.as_str()).collect();
    for (i, j) in common_subsequence(&a_strs, &b_strs) {
        let old_word = &old_words[i];
        let new_word = &new_words[j];
        gap_to(&mut gaps, old_end, old_word.index, new_end, new_word.index);
        gaps.extend(old_word.joins.iter().cloned());
        old_end = old_word.end;
        new_end = new_word.end;
    }
    gap_to(
        &mut gaps,
        old_end,
        old_chars.len(),
        new_end,
        new_chars.len(),
    );
    gaps
}

fn words_after_leaders(lines: &[String], glued: Option<&HashSet<&str>>) -> Vec<Word> {
    let mut words: Vec<Word> = Vec::new();
    let mut line_start = 0usize;
    for line in lines {
        let leader_byte = comment_leader_prefix_len(line).unwrap_or(0);
        let leader_char = byte_to_char(line, leader_byte);
        let mut first = true;
        let rest_chars: Vec<char> = line[leader_byte..].chars().collect();
        let mut idx = 0;
        while idx < rest_chars.len() {
            while idx < rest_chars.len() && rest_chars[idx].is_whitespace() {
                idx += 1;
            }
            if idx >= rest_chars.len() {
                break;
            }
            let w_start = idx;
            while idx < rest_chars.len() && !rest_chars[idx].is_whitespace() {
                idx += 1;
            }
            let w_text: String = rest_chars[w_start..idx].iter().collect();
            let index = line_start + leader_char + w_start;
            let end = index + (idx - w_start);
            let can_glue = if first
                && let Some(prev) = words.last()
                && let Some(g) = glued
                && w_text.starts_with(')')
                && prev.end + 1 == line_start
            {
                let combined = format!("{}{w_text}", prev.text);
                g.contains(combined.as_str()).then_some(combined)
            } else {
                None
            };
            if let Some(combined) = can_glue {
                let prev = words.last_mut().unwrap();
                prev.text = combined;
                prev.end = end;
                prev.joins = vec![Regap {
                    from: line_start - 1,
                    to: index,
                    text: String::new(),
                    rejoined: false,
                }];
            } else {
                words.push(Word {
                    text: w_text,
                    index,
                    end,
                    joins: Vec::new(),
                });
            }
            first = false;
        }
        line_start += char_len(line) + 1;
    }
    words
}

#[allow(clippy::many_single_char_names)]
fn common_subsequence(a: &[&str], b: &[&str]) -> Vec<(usize, usize)> {
    let max_d = a.len() + b.len();
    let offset = max_d + 1;
    let mut furthest = vec![0isize; 2 * offset + 1];
    let mut trace: Vec<Vec<isize>> = Vec::new();
    let mut found = false;
    for d in 0..=max_d {
        trace.push(furthest.clone());
        let d_isize = d as isize;
        let mut k = -d_isize;
        while k <= d_isize {
            let ki = (offset as isize + k) as usize;
            let down = k == -d_isize || (k != d_isize && furthest[ki - 1] < furthest[ki + 1]);
            let mut x = if down {
                furthest[ki + 1]
            } else {
                furthest[ki - 1] + 1
            };
            let mut y = x - k;
            while (x as usize) < a.len() && (y as usize) < b.len() && a[x as usize] == b[y as usize]
            {
                x += 1;
                y += 1;
            }
            furthest[ki] = x;
            if (x as usize) >= a.len() && (y as usize) >= b.len() {
                found = true;
                break;
            }
            k += 2;
        }
        if found {
            break;
        }
    }
    let mut pairs = Vec::new();
    let mut x = a.len() as isize;
    let mut y = b.len() as isize;
    for d in (0..trace.len()).rev() {
        let v = &trace[d];
        let d_isize = d as isize;
        let k = x - y;
        let ki = (offset as isize + k) as usize;
        let down = k == -d_isize || (k != d_isize && v[ki - 1] < v[ki + 1]);
        let previous_k = if down { k + 1 } else { k - 1 };
        let previous_x = if d == 0 {
            0
        } else {
            v[(offset as isize + previous_k) as usize]
        };
        let previous_y = previous_x - previous_k;
        while x > previous_x && y > previous_y {
            x -= 1;
            y -= 1;
            pairs.push((x as usize, y as usize));
        }
        if d > 0 {
            x = previous_x;
            y = previous_y;
        }
    }
    pairs.reverse();
    pairs
}

#[derive(Debug, Clone, Copy, Default)]
pub struct NumberFormats {
    pub hex: bool,
    pub bin: bool,
    pub octal: bool,
    pub alpha: bool,
    /// A `-` is never a sign.
    pub unsigned: bool,
    /// A `-` is a sign only after a blank or at the start of the line.
    pub blank: bool,
}

fn is_hex_marker(chars: &[char], col: usize) -> bool {
    col > 0
        && chars.get(col - 1) == Some(&'0')
        && matches!(chars.get(col), Some('x' | 'X'))
        && chars.get(col + 1).is_some_and(char::is_ascii_hexdigit)
}

fn is_bin_marker(chars: &[char], col: usize) -> bool {
    col > 0
        && chars.get(col - 1) == Some(&'0')
        && matches!(chars.get(col), Some('b' | 'B'))
        && matches!(chars.get(col + 1), Some('0' | '1'))
}

fn find_number_start(chars: &[char], cursor: usize, formats: NumberFormats) -> Option<usize> {
    if formats.hex || formats.bin {
        let mut col = cursor;
        while col > 0
            && chars.get(col).is_some_and(|c| {
                if formats.hex {
                    c.is_ascii_hexdigit()
                } else {
                    matches!(c, '0' | '1')
                }
            })
        {
            col -= 1;
        }
        if formats.hex && formats.bin && !is_hex_marker(chars, col) {
            col = cursor;
            while col > 0 && chars.get(col).is_some_and(char::is_ascii_digit) {
                col -= 1;
            }
        }
        if (formats.hex && is_hex_marker(chars, col)) || (formats.bin && is_bin_marker(chars, col))
        {
            return Some(col - 1);
        }
    }
    let is_alpha_target =
        |c: Option<&char>| formats.alpha && c.is_some_and(char::is_ascii_alphabetic);
    let mut col = cursor;
    while col < chars.len() && !chars[col].is_ascii_digit() && !is_alpha_target(chars.get(col)) {
        col += 1;
    }
    while col > 0 && chars[col - 1].is_ascii_digit() && !is_alpha_target(chars.get(col)) {
        col -= 1;
    }
    (col < chars.len()).then_some(col)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IncrementResult {
    pub line: String,
    pub col: usize,
    pub start: usize,
}

/// Adds `delta` to the number at or after `col`, following Vim's CTRL-A rules.
pub fn increment_at(
    line: &str,
    col: usize,
    delta: i64,
    formats: NumberFormats,
) -> Option<IncrementResult> {
    let chars: Vec<char> = line.chars().collect();
    let start = find_number_start(&chars, col, formats)?;
    if formats.alpha && chars[start].is_ascii_alphabetic() {
        let letter = chars[start];
        let base = if letter.is_ascii_lowercase() {
            b'a'
        } else {
            b'A'
        };
        let offset = (i64::from(letter as u8 - base) + delta).clamp(0, 25) as u8;
        let mut out = String::with_capacity(line.len());
        for &c in &chars[..start] {
            out.push(c);
        }
        out.push(char::from(base + offset));
        for &c in &chars[start + 1..] {
            out.push(c);
        }
        return Some(IncrementResult {
            line: out,
            col: start,
            start,
        });
    }

    let take_run = |from: usize, pred: fn(&char) -> bool| -> String {
        chars[from..].iter().take_while(|c| pred(c)).collect()
    };

    let (radix, prefix, digits): (u32, String, String) =
        if formats.hex && is_hex_marker(&chars, start + 1) {
            (
                16,
                chars[start..start + 2].iter().collect(),
                take_run(start + 2, char::is_ascii_hexdigit),
            )
        } else if formats.bin && is_bin_marker(&chars, start + 1) {
            (
                2,
                chars[start..start + 2].iter().collect(),
                take_run(start + 2, |c| matches!(c, '0' | '1')),
            )
        } else {
            let decimal = take_run(start, char::is_ascii_digit);
            if formats.octal
                && decimal.len() > 1
                && decimal.starts_with('0')
                && decimal.bytes().all(|b| (b'0'..=b'7').contains(&b))
            {
                (8, "0".to_owned(), decimal[1..].to_owned())
            } else {
                (10, String::new(), decimal)
            }
        };

    let end = start + prefix.len() + digits.len();
    let has_minus = radix == 10 && start > 0 && chars[start - 1] == '-' && !formats.unsigned;
    let blank_unsigned =
        has_minus && formats.blank && start >= 2 && !matches!(chars[start - 2], ' ' | '\t');
    let signed = has_minus && !blank_unsigned;
    let replace_from = if signed { start - 1 } else { start };

    let literal = u128::from_str_radix(&digits, radix).unwrap_or(u128::MAX);
    let overflow = literal > u128::from(u64::MAX);
    let mut n = u64::try_from(literal).unwrap_or(u64::MAX);
    let mut negative = signed;
    let count = delta.unsigned_abs();
    let mut subtract = delta < 0;
    if negative {
        subtract = !subtract;
    }
    if radix == 10 {
        let old = n;
        if !overflow {
            n = if subtract {
                n.wrapping_sub(count)
            } else {
                n.wrapping_add(count)
            };
        }
        if if subtract { n > old } else { n < old } {
            n = if subtract {
                1 + (n ^ u64::MAX)
            } else {
                n ^ u64::MAX
            };
            negative = !negative;
        }
        if n == 0 {
            negative = false;
        }
        if (formats.unsigned || blank_unsigned) && negative {
            n = if subtract { 0 } else { u64::MAX };
            negative = false;
        }
    } else if !overflow {
        n = if subtract {
            n.wrapping_sub(count)
        } else {
            n.wrapping_add(count)
        };
    }
    let formatted = match radix {
        16 => format!("{n:x}"),
        8 => format!("{n:o}"),
        2 => format!("{n:b}"),
        _ => n.to_string(),
    };

    let last_letter = chars[start..end]
        .iter()
        .rev()
        .find(|c| c.is_ascii_alphabetic())
        .copied();
    let upper = last_letter.is_some_and(|c| c.is_ascii_uppercase());
    let mut new_digits = if upper {
        formatted.to_ascii_uppercase()
    } else {
        formatted
    };
    let keeps_width = chars[start] == '0' && !(formats.octal && radix == 10);
    if keeps_width && new_digits.len() < digits.len() {
        let pad = "0".repeat(digits.len() - new_digits.len());
        new_digits.insert_str(0, &pad);
    }

    let replacement = format!("{}{prefix}{new_digits}", if negative { "-" } else { "" });
    let mut new_line = String::with_capacity(line.len() + replacement.len());
    for &c in &chars[..replace_from] {
        new_line.push(c);
    }
    new_line.push_str(&replacement);
    for &c in &chars[end..] {
        new_line.push(c);
    }
    Some(IncrementResult {
        line: new_line,
        col: replace_from + replacement.len() - 1,
        start: replace_from,
    })
}

#[derive(Debug, Clone, Default)]
pub struct SortOptions<'a> {
    pub reverse: bool,
    pub ignore_case: bool,
    pub numeric: bool,
    pub unique: bool,
    pub hex: bool,
    pub pattern: Option<&'a VimRegex>,
    pub sort_on_match: bool,
}

static HEX_NUM_RE: LazyLock<regex::Regex> =
    LazyLock::new(|| regex::Regex::new(r"(-?)(?:0[xX])?([0-9a-fA-F]+)").unwrap());
static DEC_NUM_RE: LazyLock<regex::Regex> =
    LazyLock::new(|| regex::Regex::new(r"(-?)([0-9]+)").unwrap());

fn sort_key<'a>(line: &'a str, pattern: Option<&VimRegex>, sort_on_match: bool) -> &'a str {
    let Some(pat) = pattern else {
        return line;
    };
    let Some(range) = pat.find_at(line, 0) else {
        return "";
    };
    if sort_on_match {
        &line[range]
    } else {
        &line[range.end..]
    }
}

fn first_number(key: &str, hex: bool) -> Option<i128> {
    let caps = if hex {
        HEX_NUM_RE.captures(key)?
    } else {
        DEC_NUM_RE.captures(key)?
    };
    let sign = caps.get(1).map_or("", |m| m.as_str());
    let digits = caps.get(2)?.as_str();
    let mag = i128::from_str_radix(digits, if hex { 16 } else { 10 }).ok()?;
    Some(if sign == "-" { -mag } else { mag })
}

pub fn sort_lines(lines: &[String], options: &SortOptions<'_>) -> Vec<String> {
    sort_lines_with_order(lines, options).0
}

pub fn sort_lines_with_order(
    lines: &[String],
    options: &SortOptions<'_>,
) -> (Vec<String>, Vec<usize>) {
    struct Entry {
        line: String,
        index: usize,
        key: String,
        number: Option<i128>,
    }
    let by_number = options.numeric || options.hex;
    let mut entries: Vec<Entry> = lines
        .iter()
        .enumerate()
        .map(|(index, line)| {
            let raw_key = sort_key(line, options.pattern, options.sort_on_match);
            let key = if options.ignore_case {
                raw_key.to_lowercase()
            } else {
                raw_key.to_owned()
            };
            let number = if by_number {
                first_number(&key, options.hex)
            } else {
                None
            };
            Entry {
                line: line.clone(),
                index,
                key,
                number,
            }
        })
        .collect();
    entries.sort_by(|a, b| {
        if by_number {
            a.number.cmp(&b.number)
        } else {
            a.key.cmp(&b.key)
        }
    });
    if options.reverse {
        entries.reverse();
    }
    let order: Vec<usize> = entries.iter().map(|e| e.index).collect();
    let mut sorted: Vec<String> = Vec::with_capacity(entries.len());
    for entry in entries {
        if options.unique
            && let Some(prev) = sorted.last()
        {
            let same = if options.ignore_case {
                prev.to_lowercase() == entry.line.to_lowercase()
            } else {
                prev == &entry.line
            };
            if same {
                continue;
            }
        }
        sorted.push(entry.line);
    }
    (sorted, order)
}

fn opens_block(content: &str) -> bool {
    // Strip trailing // comment at start or after whitespace
    let mut cut = content.len();
    for (idx, _) in content.match_indices("//") {
        if idx == 0
            || content[..idx]
                .chars()
                .next_back()
                .is_some_and(char::is_whitespace)
        {
            cut = idx;
            break;
        }
    }
    let code = content[..cut].trim_end();
    code.ends_with(['{', '(', '['])
}

/// Re-indents rows `start_row..=end_row` of a brace language and returns just those rows.
pub fn reindent_lines(
    lines: &[String],
    start_row: usize,
    end_row: usize,
    indent_unit: &str,
) -> Vec<String> {
    let tab_width = if !indent_unit.is_empty() && indent_unit.bytes().all(|b| b == b' ') {
        indent_unit.len()
    } else {
        8
    };
    let unit_width = indent_width(indent_unit, tab_width);
    let render_indent = |width: usize| -> String {
        if let Some(reps) = width.checked_div(unit_width) {
            format!(
                "{}{}",
                indent_unit.repeat(reps),
                " ".repeat(width % unit_width)
            )
        } else {
            " ".repeat(width)
        }
    };

    let mut previous: Option<(usize, bool)> = None;
    let search_from = start_row.min(lines.len());
    for row in (0..search_from).rev() {
        let line = &lines[row];
        if is_blank(line) {
            continue;
        }
        previous = Some((
            indent_width(leading_whitespace(line), tab_width),
            opens_block(line),
        ));
        break;
    }

    let mut reindented = Vec::new();
    let last = end_row.min(lines.len().saturating_sub(1));
    for line in lines.iter().take(last + 1).skip(start_row) {
        if is_blank(line) {
            reindented.push(String::new());
            continue;
        }
        let ws_len = leading_whitespace(line).len();
        let content = &line[ws_len..];
        let mut width = match previous {
            None => 0,
            Some((pw, opens)) => pw + if opens { unit_width } else { 0 },
        };
        if content.starts_with(['}', ')', ']']) {
            width = width.saturating_sub(unit_width);
        }
        reindented.push(format!("{}{content}", render_indent(width)));
        previous = Some((width, opens_block(content)));
    }
    reindented
}

/// The lines `]p` and `[p` put, fixing indent relative to `target`.
pub fn fix_put_indent(
    lines: &[String],
    target: &str,
    tabstop: usize,
    expandtab: bool,
) -> Vec<String> {
    let target_ws = target
        .bytes()
        .take_while(|&b| b == b' ' || b == b'\t')
        .count();
    let width = indent_width(&target[..target_ws], tabstop) as isize;
    let mut difference: Option<isize> = None;
    lines
        .iter()
        .map(|line| {
            if line.is_empty() {
                return String::new();
            }
            let ws_len = line
                .bytes()
                .take_while(|&b| b == b' ' || b == b'\t')
                .count();
            let own = indent_width(&line[..ws_len], tabstop) as isize;
            let diff = *difference.get_or_insert(width - own);
            let new_w = (own + diff).max(0) as usize;
            format!(
                "{}{}",
                indent_string(new_w, tabstop, expandtab),
                &line[ws_len..]
            )
        })
        .collect()
}

/// Shifts a line's indentation by `amount` shiftwidths.
pub fn shift_line(
    line: &str,
    amount: isize,
    shiftwidth: usize,
    expandtab: bool,
    tabstop: usize,
) -> String {
    if line.is_empty() {
        return String::new();
    }
    let ws_len = line
        .bytes()
        .take_while(|&b| b == b' ' || b == b'\t')
        .count();
    let step = if shiftwidth > 0 { shiftwidth } else { tabstop } as isize;
    let width = (indent_width(&line[..ws_len], tabstop) as isize + amount * step).max(0) as usize;
    let new_indent = indent_string(width, tabstop, expandtab);
    format!("{new_indent}{}", &line[ws_len..])
}

struct WordOcc {
    text: String,
    start: usize,
    end: usize,
}

fn words_in(line: &str) -> Vec<WordOcc> {
    let mut out = Vec::new();
    let mut start: Option<(usize, usize)> = None;
    let mut col = 0usize;
    let mut byte = 0usize;
    for cl in line_clusters(line) {
        let keyword = cl.chars().next().is_some_and(|ch| char_class(ch) >= 2);
        if keyword {
            if start.is_none() {
                start = Some((col, byte));
            }
        } else if let Some((sc, sb)) = start.take() {
            out.push(WordOcc {
                text: line[sb..byte].to_owned(),
                start: sc,
                end: col,
            });
        }
        col += cl.chars().count();
        byte += cl.len();
    }
    if let Some((sc, sb)) = start {
        out.push(WordOcc {
            text: line[sb..byte].to_owned(),
            start: sc,
            end: col,
        });
    }
    out
}

const COMPLETION_LIMIT: usize = 200;

/// Collects distinct words starting with `prefix` in Vim's CTRL-N / CTRL-P order.
pub fn completion_candidates(
    lines: &[String],
    cursor: Pos,
    prefix: &str,
    backward: bool,
) -> Vec<String> {
    if lines.is_empty() {
        return Vec::new();
    }
    let row = cursor.row.min(lines.len() - 1);
    let cursor_row_words: Vec<WordOcc> = words_in(&lines[row])
        .into_iter()
        .filter(|w| !(w.start < cursor.col && cursor.col <= w.end))
        .collect();
    let mut before_cursor = Vec::new();
    let mut after_cursor = Vec::new();
    for w in cursor_row_words {
        if w.start >= cursor.col {
            after_cursor.push(w.text);
        } else {
            before_cursor.push(w.text);
        }
    }

    let mut seen = HashSet::new();
    let mut result = Vec::new();
    let mut push_word = |text: String| -> bool {
        if result.len() >= COMPLETION_LIMIT {
            return true;
        }
        if text != prefix && text.starts_with(prefix) && seen.insert(text.clone()) {
            result.push(text);
        }
        result.len() >= COMPLETION_LIMIT
    };

    if backward {
        for w in before_cursor.into_iter().rev() {
            if push_word(w) {
                return result;
            }
        }
        for line in lines[..row].iter().rev() {
            for w in words_in(line).into_iter().rev() {
                if push_word(w.text) {
                    return result;
                }
            }
        }
        for line in lines[row + 1..].iter().rev() {
            for w in words_in(line).into_iter().rev() {
                if push_word(w.text) {
                    return result;
                }
            }
        }
        for w in after_cursor.into_iter().rev() {
            if push_word(w) {
                return result;
            }
        }
    } else {
        for w in after_cursor {
            if push_word(w) {
                return result;
            }
        }
        for line in &lines[row + 1..] {
            for w in words_in(line) {
                if push_word(w.text) {
                    return result;
                }
            }
        }
        for line in &lines[..row] {
            for w in words_in(line) {
                if push_word(w.text) {
                    return result;
                }
            }
        }
        for w in before_cursor {
            if push_word(w) {
                return result;
            }
        }
    }
    let _ = VecDeque::<()>::new;
    result
}

fn cluster_width(cluster: &str, from_column: usize, tabstop: usize) -> usize {
    cluster
        .chars()
        .next()
        .map_or(0, |ch| char_width(ch, from_column, tabstop))
}

/// The character index where Vim's `block_prep()` says a Visual block's text starts on `line`.
pub fn block_text_column(line: &str, start_column: usize, tabstop: usize) -> Option<usize> {
    let ts = tabstop.max(1);
    let mut column = 0usize;
    let mut index = 0usize;
    let mut previous = 0usize;
    for cl in line_clusters(line) {
        if column >= start_column {
            break;
        }
        column += cluster_width(cl, column, ts);
        previous = index;
        index += cl.chars().count();
    }
    if column < start_column {
        return None;
    }
    Some(if column > start_column {
        previous
    } else {
        index
    })
}

/// The column where Vim's `shift_block()` records its change on `line`.
pub fn block_shift_change_column(
    line: &str,
    start_column: usize,
    tabstop: usize,
    left: bool,
) -> Option<usize> {
    let ts = tabstop.max(1);
    let mut column = 0usize;
    let mut index = 0usize;
    let mut previous = 0usize;
    let mut white_chars = 0usize;
    for cl in line_clusters(line) {
        if column >= start_column {
            break;
        }
        column += cluster_width(cl, column, ts);
        white_chars = if cl == " " || cl == "\t" {
            white_chars + 1
        } else {
            0
        };
        previous = index;
        index += cl.chars().count();
    }
    if column < start_column {
        return None;
    }
    let straddles = column > start_column;
    let textcol = if straddles { previous } else { index };
    if left {
        return Some(textcol);
    }
    Some(textcol.saturating_sub(white_chars.saturating_sub(usize::from(straddles))))
}

/// Shifts one line of a Visual block `amount` shiftwidths from `start_column`.
pub fn shift_block_line(
    line: &str,
    start_column: usize,
    amount: usize,
    left: bool,
    shiftwidth: usize,
    tabstop: usize,
    expandtab: bool,
) -> String {
    let ts = tabstop.max(1);
    let raw_clusters = line_clusters(line);
    let mut clusters: Vec<(&str, usize)> = Vec::with_capacity(raw_clusters.len());
    let mut byte = 0usize;
    for cl in raw_clusters {
        clusters.push((cl, byte));
        byte += cl.len();
    }
    let mut column = 0usize;
    let mut idx = 0usize;
    let mut increment = 0usize;
    let mut white_columns = 0usize;
    let mut white_clusters = 0usize;
    while column < start_column && idx < clusters.len() {
        let cl = clusters[idx].0;
        increment = cluster_width(cl, column, ts);
        column += increment;
        if cl == " " || cl == "\t" {
            white_columns += increment;
            white_clusters += 1;
        } else {
            white_columns = 0;
            white_clusters = 0;
        }
        idx += 1;
    }
    if column < start_column {
        return line.to_owned();
    }
    let straddles = column > start_column;
    let text_idx = if straddles { idx - 1 } else { idx };
    let byte_at = |i: usize| clusters.get(i).map_or(line.len(), |&(_, b)| b);
    let mut total = amount * shiftwidth;

    if !left {
        total += white_columns;
        let ws_column = column - white_columns;
        let mut ptr = if straddles { text_idx + 1 } else { text_idx };
        let mut at = column;
        while ptr < clusters.len() {
            let cl = clusters[ptr].0;
            if cl != " " && cl != "\t" {
                break;
            }
            let w = cluster_width(cl, at, ts);
            total += w;
            at += w;
            ptr += 1;
        }
        let mut tabs = 0usize;
        let mut spaces = total;
        if !expandtab {
            let end = ws_column + total;
            let boundary = ws_column + (ts - (ws_column % ts));
            if boundary <= end {
                tabs = 1 + (end - boundary) / ts;
                spaces = end - (boundary + ((end - boundary) / ts) * ts);
            }
        }
        let keep_idx =
            text_idx.saturating_sub(white_clusters.saturating_sub(usize::from(straddles)));
        let head = &line[..byte_at(keep_idx)];
        let tail = &line[byte_at(ptr)..];
        return format!("{head}{}{}{tail}", "\t".repeat(tabs), " ".repeat(spaces));
    }

    let mut non_white = if straddles { text_idx + 1 } else { text_idx };
    let mut non_white_column = column;
    while non_white < clusters.len() {
        let cl = clusters[non_white].0;
        if cl != " " && cl != "\t" {
            break;
        }
        non_white_column += cluster_width(cl, non_white_column, ts);
        non_white += 1;
    }
    let shift = (non_white_column - start_column).min(total);
    let destination = non_white_column - shift;
    let mut copy_column = if straddles {
        column - increment
    } else {
        column
    };
    let mut copy_idx = text_idx;
    while copy_column < destination && copy_idx < clusters.len() {
        let w = cluster_width(clusters[copy_idx].0, copy_column, ts);
        if copy_column + w > destination {
            break;
        }
        copy_column += w;
        copy_idx += 1;
    }
    let head = &line[..byte_at(copy_idx)];
    let tail = &line[byte_at(non_white)..];
    format!("{head}{}{tail}", " ".repeat(destination - copy_column))
}
