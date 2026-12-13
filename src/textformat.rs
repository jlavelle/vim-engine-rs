use crate::chars::char_width;
use crate::transforms::{display_width, indent_string};

struct CommentPart {
    flags: &'static str,
    text: &'static str,
}

/// Vim's default `'comments'`.
const DEFAULT_COMMENTS: &[CommentPart] = &[
    CommentPart {
        flags: "s1",
        text: "/*",
    },
    CommentPart {
        flags: "mb",
        text: "*",
    },
    CommentPart {
        flags: "ex",
        text: "*/",
    },
    CommentPart {
        flags: "",
        text: "//",
    },
    CommentPart {
        flags: "b",
        text: "#",
    },
    CommentPart {
        flags: "",
        text: "%",
    },
    CommentPart {
        flags: "",
        text: "XCOMM",
    },
    CommentPart {
        flags: "n",
        text: ">",
    },
    CommentPart {
        flags: "fb",
        text: "-",
    },
];

const fn is_white_byte(b: Option<u8>) -> bool {
    matches!(b, Some(b' ' | b'\t'))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CommentLeader {
    /// Length of the leader and the blanks after it.
    pub length: usize,
    pub index: usize,
}

/// Vim's `get_leader_len()` with `include_space` and without the `'O'` flag, for the default `'comments'`.
pub fn comment_leader(line: &str) -> Option<CommentLeader> {
    let bytes = line.as_bytes();
    let mut i = 0usize;
    let mut result = 0usize;
    let mut found: Option<CommentLeader> = None;
    let mut got_com = false;
    let mut middle_match_len = 0usize;
    let mut middle_index = 0usize;

    while is_white_byte(bytes.get(i).copied()) {
        i += 1;
    }
    while i < bytes.len() {
        let mut found_one = false;
        let mut part_flags = "";
        for (index, part) in DEFAULT_COMMENTS.iter().enumerate() {
            part_flags = part.flags;
            if middle_match_len != 0 && !part.flags.contains('m') && !part.flags.contains('e') {
                break;
            }
            if got_com && !part.flags.contains('n') {
                continue;
            }
            let mut text = part.text;
            if is_white_byte(text.as_bytes().first().copied()) {
                if i == 0 || !is_white_byte(bytes.get(i - 1).copied()) {
                    continue;
                }
                text = text.trim_start();
            }
            if !line[i..].starts_with(text) {
                continue;
            }
            let after = bytes.get(i + text.len()).copied();
            if part.flags.contains('b') && !is_white_byte(after) && after.is_some() {
                continue;
            }
            if part.flags.contains('m') {
                if middle_match_len == 0 {
                    middle_match_len = text.len();
                    middle_index = index;
                }
                continue;
            }
            if middle_match_len != 0 && text.len() > middle_match_len {
                middle_match_len = 0;
            }
            if middle_match_len == 0 {
                i += text.len();
            }
            found_one = true;
            if !got_com {
                found = Some(CommentLeader { length: 0, index });
            }
            break;
        }
        if middle_match_len != 0 {
            i += middle_match_len;
            found_one = true;
            if !got_com {
                found = Some(CommentLeader {
                    length: 0,
                    index: middle_index,
                });
            }
        }
        if !found_one {
            break;
        }
        while is_white_byte(bytes.get(i).copied()) {
            i += 1;
        }
        result = i;
        got_com = true;
        if !part_flags.contains('n') {
            break;
        }
    }
    found.filter(|_| result > 0).map(|f| CommentLeader {
        length: result,
        index: f.index,
    })
}

pub fn comment_leader_length(line: &str) -> usize {
    comment_leader(line).map_or(0, |leader| leader.length)
}

const CINWORDS: &[&str] = &["if", "else", "while", "do", "for", "switch"];

fn is_word_char(ch: Option<char>) -> bool {
    ch.is_some_and(|c| {
        c.is_ascii_alphanumeric() || c == '_' || ('\u{00c0}'..='\u{ffff}').contains(&c)
    })
}

/// Vim's `cin_is_cinword()` for the default `'cinwords'`.
fn starts_with_cinword(line: &str) -> bool {
    let trimmed = line.trim_start();
    let start = line.len() - trimmed.len();
    let before = line[..start].chars().next_back();
    CINWORDS.iter().any(|word| {
        trimmed.starts_with(word)
            && !(is_word_char(trimmed[word.len()..].chars().next()) && is_word_char(before))
    })
}

/// Whether `open_line()` with `'smartindent'` indents the line opened after `line`.
pub fn smart_indent_opens(line: &str) -> bool {
    let last = line.trim_end().chars().next_back();
    if last == Some('{') {
        return true;
    }
    last.is_some_and(|ch| ch != ';' && ch != '}') && starts_with_cinword(line)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Continuation {
    pub indent: String,
    pub leader: String,
}

pub struct ContinuationOptions<'a> {
    pub autoindent: bool,
    pub smartindent: bool,
    pub tabstop: usize,
    pub expandtab: bool,
    pub shiftwidth: usize,
    pub do_comments: bool,
    /// The indent of the line where the C comment that ends at `column` of the line being broken starts.
    pub comment_start_indent: &'a dyn Fn(usize) -> Option<usize>,
}

pub fn indent_width_of(text: &str, tabstop: usize) -> usize {
    let indent_end = text
        .bytes()
        .take_while(|&b| b == b' ' || b == b'\t')
        .count();
    display_width(&text[..indent_end], tabstop)
}

fn parse_last_offset(flags: &str) -> isize {
    let bytes = flags.as_bytes();
    let mut i = 0;
    let mut offset = 0isize;
    while i < bytes.len() {
        let start = i;
        if bytes[i] == b'-' {
            i += 1;
        }
        let digit_start = i;
        while i < bytes.len() && bytes[i].is_ascii_digit() {
            i += 1;
        }
        if i > digit_start {
            if let Ok(parsed) = flags[start..i].parse::<isize>() {
                offset = parsed;
            }
        } else {
            i = start + 1;
        }
    }
    offset
}

/// What `open_line()` puts in front of the text it moves to the new line when `internal_format()` breaks
/// `prefix` (the line up to the break) and `rest` (the text from the break on).
pub fn continuation(prefix: &str, rest: &str, options: &ContinuationOptions<'_>) -> Continuation {
    let tabstop = options.tabstop;
    let expandtab = options.expandtab;
    let copies_indent = options.autoindent || options.smartindent;
    let mut new_indent = if copies_indent {
        indent_width_of(prefix, tabstop)
    } else {
        0
    };
    let mut did_si = false;
    if options.smartindent && !prefix.is_empty() && !rest.trim_start().starts_with('{') {
        let leader_length = if options.do_comments {
            comment_leader_length(prefix)
        } else {
            0
        };
        if leader_length == 0 && smart_indent_opens(prefix) {
            did_si = true;
        }
    }

    let mut leader = String::new();
    let matched = if options.do_comments {
        comment_leader(prefix)
    } else {
        None
    };
    if let Some(m) = matched {
        let mut lead_len = m.length;
        let part = &DEFAULT_COMMENTS[m.index];
        let mut replacement: Option<&str> = None;
        let mut extra_space = false;
        let mut require_blank = false;
        let mut comment_end_byte: Option<usize> = None;

        for flag in part.flags.chars() {
            if flag == 'b' {
                require_blank = true;
                continue;
            }
            if flag == 's' || flag == 'm' {
                let middle = if flag == 's' {
                    &DEFAULT_COMMENTS[m.index + 1]
                } else {
                    part
                };
                let end = if flag == 's' {
                    &DEFAULT_COMMENTS[m.index + 2]
                } else {
                    &DEFAULT_COMMENTS[m.index + 1]
                };
                if flag == 's' {
                    require_blank = false;
                }
                if middle.flags.contains('b') {
                    require_blank = true;
                }
                if let Some(rel) = prefix[lead_len..].find(end.text) {
                    let end_byte = lead_len + rel;
                    lead_len = 0;
                    comment_end_byte = Some(end_byte);
                } else {
                    if flag == 's' {
                        replacement = Some(middle.text);
                    }
                    let prev_byte = lead_len
                        .checked_sub(1)
                        .and_then(|idx| prefix.as_bytes().get(idx).copied());
                    if !is_white_byte(prev_byte) && (prefix.len() == lead_len || require_blank) {
                        extra_space = true;
                    }
                }
                break;
            }
            if flag == 'e' {
                lead_len = 0;
                comment_end_byte = Some(prefix.len() - prefix.trim_start().len());
                break;
            }
            if flag == 'f' {
                replacement = Some("");
                break;
            }
        }

        let mut offset = parse_last_offset(part.flags);
        if let Some(end_byte) = comment_end_byte
            && prefix[end_byte..].starts_with("*/")
            && copies_indent
        {
            let col = prefix[..end_byte].chars().count();
            if let Some(start_indent) = (options.comment_start_indent)(col) {
                new_indent = start_indent;
            }
        }

        if lead_len > 0 {
            prefix[..lead_len].clone_into(&mut leader);
            if let Some(repl) = replacement {
                let start = leader.len() - leader.trim_start().len();
                let mut consumed = 0usize;
                let mut width = 0usize;
                let repl_len = repl.chars().count();
                for ch in leader[start..].chars() {
                    width += char_width(ch, 0, 8).max(1);
                    if width > repl_len {
                        break;
                    }
                    consumed += ch.len_utf8();
                }
                leader = format!("{}{repl}{}", &leader[..start], &leader[start + consumed..]);
                let tail = start + repl.len();
                let mapped_tail: String = leader[tail..]
                    .chars()
                    .map(|ch| {
                        if ch == ' ' || ch == '\t' {
                            ch.to_string()
                        } else {
                            " ".repeat(char_width(ch, 0, 8).max(1))
                        }
                    })
                    .collect::<String>()
                    .replace(" \t", "\t");
                leader = format!("{}{mapped_tail}", &leader[..tail]);
                if copies_indent {
                    new_indent = indent_width_of(&leader, tabstop);
                }
                let adjusted = new_indent as isize + offset;
                if adjusted < 0 {
                    offset = -(new_indent as isize);
                    new_indent = 0;
                } else {
                    new_indent = adjusted as usize;
                }
                while offset > 0 && leader.ends_with(' ') && !leader.trim_start().contains('\t') {
                    leader.pop();
                    offset -= 1;
                }
                if is_white_byte(leader.as_bytes().last().copied()) {
                    extra_space = false;
                }
            }
            if extra_space {
                leader.push(' ');
            }
            if new_indent != 0 || did_si {
                leader = leader.trim_start().to_owned();
            }
        }
    }

    let indent_width = new_indent + if did_si { options.shiftwidth } else { 0 };
    Continuation {
        indent: if new_indent != 0 || did_si {
            indent_string(indent_width, tabstop, expandtab)
        } else {
            String::new()
        },
        leader,
    }
}
