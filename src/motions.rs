use crate::algebra::folds::RowRange;
use crate::algebra::view::column_at;
use crate::chars::{char_at, col_after, col_before, next_col, prev_col};
use crate::pos::Pos;
use crate::utf8::{char_len, char_to_byte};
use crate::vimcursor::{
    bck_word, bckend_word, end_word, find_sentence, fwd_word, off_line_end, starts_paragraph,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum MotionName {
    H,
    L,
    J,
    K,
    W,
    BigW,
    B,
    BigB,
    E,
    BigE,
    Ge,
    BigGe,
    Zero,
    Caret,
    Dollar,
    GDollar,
    GUnderscore,
    Bar,
    Gg,
    BigG,
    Plus,
    Minus,
    Underscore,
    OpenBrace,
    CloseBrace,
    OpenParen,
    CloseParen,
    Percent,
    BracketOpenParen,
    BracketOpenBrace,
    BracketCloseParen,
    BracketCloseBrace,
    Space,
    Backspace,
}

/// How an operator takes the text a motion covers: characters up to the motion's end or through it, whole buffer
/// lines, or whole screen lines of wrapped rows.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Shape {
    Exclusive,
    Inclusive,
    Line,
    ScreenLine,
}

impl Shape {
    /// The characterwise shape that includes its end or not.
    pub const fn chars(inclusive: bool) -> Self {
        if inclusive {
            Self::Inclusive
        } else {
            Self::Exclusive
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Motion {
    pub pos: Pos,
    pub shape: Shape,
    /// Vim moves the cursor to `pos` and then fails the command, as `5b` does when buffer starts first.
    pub failed: bool,
}

impl Motion {
    pub const fn new(pos: Pos, shape: Shape) -> Self {
        Self {
            pos,
            shape,
            failed: false,
        }
    }

    /// Whether the motion takes whole buffer lines.
    pub const fn is_linewise(&self) -> bool {
        matches!(self.shape, Shape::Line | Shape::ScreenLine)
    }

    /// Whether the motion takes the character it ends on.
    pub const fn is_inclusive(&self) -> bool {
        matches!(self.shape, Shape::Inclusive)
    }
}

#[derive(Debug, Clone, Copy, Default)]
pub struct MotionContext {
    pub operator: bool,
    pub visual: bool,
    /// The operator deletes the text, as `d` and `c` do.
    pub deletes: bool,
}

fn char_or_nl(lines: &[String], p: Pos) -> &str {
    match char_at(&lines[p.row], p.col) {
        "" => "\n",
        found => found,
    }
}

fn next_pos(lines: &[String], p: Pos) -> Option<Pos> {
    if p.col < char_len(&lines[p.row]) {
        return Some(Pos::new(p.row, next_col(&lines[p.row], p.col)));
    }
    if p.row + 1 < lines.len() {
        return Some(Pos::new(p.row + 1, 0));
    }
    None
}

fn prev_pos(lines: &[String], p: Pos) -> Option<Pos> {
    if p.col > 0 {
        return Some(Pos::new(p.row, prev_col(&lines[p.row], p.col)));
    }
    if p.row > 0 {
        return Some(Pos::new(p.row - 1, char_len(&lines[p.row - 1])));
    }
    None
}

pub fn first_non_blank(line: &str) -> usize {
    line.chars()
        .position(|ch| ch != ' ' && ch != '\t')
        .unwrap_or_else(|| last_col(line))
}

pub fn leading_whitespace(line: &str) -> &str {
    let end = line
        .char_indices()
        .find(|&(_, ch)| !ch.is_whitespace())
        .map_or(line.len(), |(idx, _)| idx);
    &line[..end]
}

pub use crate::chars::last_col;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FindKind {
    F,
    BigF,
    T,
    BigT,
}

/// Column reached by `f`, `F`, `t` or `T` for the character `target`. `repeat` is true for `;` and `,`, where `t`/`T`
/// skip a target directly next to the cursor so repeating makes progress.
pub fn find_in_line(
    line: &str,
    col: usize,
    target: &str,
    kind: FindKind,
    count: usize,
    repeat: bool,
) -> Option<usize> {
    let forward = matches!(kind, FindKind::F | FindKind::T);
    let till = matches!(kind, FindKind::T | FindKind::BigT);
    let len = char_len(line);
    let mut c = col;
    // searchc() steps over the character next to the cursor when `;` or `,` repeats `t` or `T`.
    let mut stop = !(till && repeat && count == 1);
    let mut found = 0;
    while found < count {
        if forward {
            c = next_col(line, c);
            if c >= len {
                return None;
            }
        } else {
            if c == 0 {
                return None;
            }
            c = prev_col(line, c);
        }
        if stop && line[char_to_byte(line, c)..].starts_with(target) {
            found += 1;
        }
        stop = true;
    }
    if !till {
        return Some(c);
    }
    // `T` lands just after the typed character, even inside a character it starts, which an operator then takes from.
    Some(if forward {
        prev_col(line, c)
    } else {
        c + char_len(target)
    })
}

fn bracket_pair(ch: char) -> Option<(char, char, bool)> {
    Some(match ch {
        '(' => ('(', ')', true),
        ')' => ('(', ')', false),
        '[' => ('[', ']', true),
        ']' => ('[', ']', false),
        '{' => ('{', '}', true),
        '}' => ('{', '}', false),
        _ => return None,
    })
}

pub fn matching_bracket(lines: &[String], from: Pos) -> Option<Pos> {
    let line = &lines[from.row];
    let chars: Vec<char> = line.chars().collect();
    if chars.is_empty() {
        return None;
    }
    let mut col = from.col.min(chars.len() - 1);
    while col < chars.len() && bracket_pair(chars[col]).is_none() {
        col += 1;
    }
    if col >= chars.len() {
        return None;
    }
    let (open, close, forward) = bracket_pair(chars[col])?;
    scan_for_bracket(lines, Pos::new(from.row, col), open, close, forward, 1)
}

pub fn unmatched_bracket(
    lines: &[String],
    from: Pos,
    open: char,
    close: char,
    forward: bool,
    count: usize,
) -> Option<Pos> {
    scan_for_bracket(lines, from, open, close, forward, count)
}

fn scan_for_bracket(
    lines: &[String],
    from: Pos,
    open: char,
    close: char,
    forward: bool,
    count: usize,
) -> Option<Pos> {
    let is = |text: &str, ch: char| text.len() == ch.len_utf8() && text.starts_with(ch);
    let target = if forward { close } else { open };
    let nested = if forward { open } else { close };
    let mut depth = 0usize;
    let mut remaining = count;
    let mut found = None;
    let mut cur = if forward {
        next_pos(lines, from)
    } else {
        prev_pos(lines, from)
    };
    while let Some(p) = cur {
        let ch = char_or_nl(lines, p);
        if is(ch, nested) {
            depth += 1;
        } else if is(ch, target) {
            if depth == 0 {
                found = Some(p);
                remaining -= 1;
                if remaining == 0 {
                    break;
                }
            } else {
                depth -= 1;
            }
        }
        cur = if forward {
            next_pos(lines, p)
        } else {
            prev_pos(lines, p)
        };
    }
    found
}

/// Where `count` paragraphs in direction `dir` (1 or -1) end, as Vim's `findpar()`.
pub fn find_paragraph(
    lines: &[String],
    from: Pos,
    dir: isize,
    count: usize,
    mut closed_fold_at: Option<&mut dyn FnMut(usize) -> Option<RowRange>>,
) -> Option<Motion> {
    let mut row = from.row as isize;
    for left in (0..count).rev() {
        let mut skipped = false;
        let mut first = true;
        loop {
            if lines.get(row as usize).is_some_and(|l| !l.is_empty()) {
                skipped = true;
            }
            if first
                && let Some(ref mut f) = closed_fold_at
                && let Some(fold) = f(row as usize)
            {
                row = if dir > 0 { fold.end } else { fold.start } as isize;
            }
            if !first && skipped && starts_paragraph(lines, row as usize, None, false) {
                break;
            }
            row += dir;
            if row < 0 || (row as usize) >= lines.len() {
                if left > 0 {
                    return None;
                }
                row -= dir;
                break;
            }
            first = false;
        }
    }
    let row = row as usize;
    let len = char_len(&lines[row]);
    if dir > 0 && row == lines.len() - 1 && len > 0 {
        return Some(Motion::new(Pos::new(row, len - 1), Shape::Inclusive));
    }
    Some(Motion::new(Pos::new(row, 0), Shape::Exclusive))
}

fn space_right(
    lines: &[String],
    from: Pos,
    count: usize,
    context: MotionContext,
) -> Option<Motion> {
    let mut pos = from;
    let mut inclusive = false;
    for i in 0..count {
        let len = char_len(&lines[pos.row]);
        let last = if context.visual {
            len
        } else {
            last_col(&lines[pos.row])
        };
        if pos.col < last {
            pos.col = next_col(&lines[pos.row], pos.col);
            continue;
        }
        if pos.row + 1 < lines.len() {
            if context.operator && !inclusive && len > 0 {
                inclusive = true;
            } else {
                pos.row += 1;
                pos.col = 0;
                inclusive = false;
            }
            continue;
        }
        if !context.operator {
            if i == 0 {
                return None;
            }
        } else if len > 0 {
            inclusive = true;
        }
        break;
    }
    Some(Motion::new(pos, Shape::chars(inclusive)))
}

fn backspace_left(
    lines: &[String],
    from: Pos,
    count: usize,
    context: MotionContext,
) -> Option<Motion> {
    let mut pos = from;
    for i in 0..count {
        if pos.col > 0 {
            pos.col = prev_col(&lines[pos.row], pos.col);
            continue;
        }
        if pos.row > 0 {
            pos.row -= 1;
            let len = char_len(&lines[pos.row]);
            pos.col = if context.visual || (context.deletes && len > 0) {
                len
            } else {
                last_col(&lines[pos.row])
            };
            continue;
        }
        if !context.operator && i == 0 {
            return None;
        }
        break;
    }
    Some(Motion::new(pos, Shape::Exclusive))
}

fn clamp_row(lines: &[String], row: isize) -> usize {
    row.clamp(0, lines.len().saturating_sub(1) as isize) as usize
}

/// Resolves a motion that depends only on the text.
pub fn resolve_motion(
    lines: &[String],
    from: Pos,
    name: MotionName,
    count: Option<usize>,
    want_col: usize,
    tabstop: usize,
    context: MotionContext,
) -> Option<Motion> {
    let n = count.unwrap_or(1);
    let ts = tabstop.max(1);
    let end_col = |text: &str| {
        if context.visual {
            char_len(text)
        } else {
            last_col(text)
        }
    };
    let exclusive = |pos: Pos| Motion::new(pos, Shape::Exclusive);
    let inclusive = |pos: Pos| Motion::new(pos, Shape::Inclusive);
    let linewise = |row: usize, col: usize| Motion::new(Pos::new(row, col), Shape::Line);
    let vertical = |row: usize| {
        let l = &lines[row];
        linewise(row, column_at(l, want_col, ts).min(end_col(l)))
    };
    let to_first_non_blank = |row: usize| linewise(row, first_non_blank(&lines[row]));
    let line = &lines[from.row];

    match name {
        MotionName::H => {
            if from.col > 0 {
                Some(exclusive(Pos::new(from.row, col_before(line, from.col, n))))
            } else {
                context.operator.then(|| exclusive(from))
            }
        }
        MotionName::L => {
            let end = if context.operator || context.visual {
                char_len(line)
            } else {
                last_col(line)
            };
            if from.col < end {
                Some(exclusive(Pos::new(
                    from.row,
                    end.min(col_after(line, from.col, n)),
                )))
            } else {
                context.operator.then(|| exclusive(from))
            }
        }
        MotionName::J => {
            if from.row >= lines.len() - 1 {
                None
            } else {
                Some(vertical(clamp_row(lines, (from.row + n) as isize)))
            }
        }
        MotionName::K => {
            if from.row == 0 {
                None
            } else {
                Some(vertical(clamp_row(lines, from.row as isize - n as isize)))
            }
        }
        MotionName::Space => space_right(lines, from, n, context),
        MotionName::Backspace => backspace_left(lines, from, n, context),
        MotionName::W | MotionName::BigW | MotionName::E | MotionName::BigE => {
            let mut p = from;
            let end = matches!(name, MotionName::E | MotionName::BigE);
            let big = matches!(name, MotionName::BigW | MotionName::BigE);
            let ok = if end {
                end_word(lines, &mut p, n, big, false, false)
            } else {
                fwd_word(lines, &mut p, n, big, context.operator)
            };
            let off_end = !context.visual && from < p && off_line_end(lines, &mut p);
            Some(Motion {
                failed: !ok && !context.operator,
                ..Motion::new(p, Shape::chars(end || off_end))
            })
        }
        MotionName::B | MotionName::BigB | MotionName::Ge | MotionName::BigGe => {
            let mut p = from;
            let ok = if matches!(name, MotionName::B | MotionName::BigB) {
                bck_word(lines, &mut p, n, name == MotionName::BigB, false)
            } else {
                bckend_word(lines, &mut p, n, name == MotionName::BigGe, false)
            };
            Some(Motion {
                failed: !ok,
                ..Motion::new(
                    p,
                    Shape::chars(matches!(name, MotionName::Ge | MotionName::BigGe)),
                )
            })
        }
        MotionName::Zero => Some(exclusive(Pos::new(from.row, 0))),
        MotionName::Caret => Some(exclusive(Pos::new(from.row, first_non_blank(line)))),
        MotionName::Dollar | MotionName::GDollar => {
            if n > 1 && from.row >= lines.len() - 1 {
                return None;
            }
            let row = clamp_row(lines, (from.row + n - 1) as isize);
            Some(inclusive(Pos::new(row, end_col(&lines[row]))))
        }
        MotionName::GUnderscore => {
            if n > 1 && from.row >= lines.len() - 1 {
                return None;
            }
            let row = clamp_row(lines, (from.row + n - 1) as isize);
            let trimmed = lines[row].trim_end_matches([' ', '\t']);
            Some(inclusive(Pos::new(row, last_col(trimmed))))
        }
        MotionName::Bar => Some(exclusive(Pos::new(
            from.row,
            column_at(line, n.saturating_sub(1), ts).min(end_col(line)),
        ))),
        MotionName::Gg | MotionName::BigG => {
            let target = match count {
                Some(c) => c.saturating_sub(1) as isize,
                None if name == MotionName::Gg => 0,
                None => (lines.len() - 1) as isize,
            };
            Some(to_first_non_blank(clamp_row(lines, target)))
        }
        MotionName::Plus => {
            if from.row >= lines.len() - 1 {
                None
            } else {
                Some(to_first_non_blank(clamp_row(
                    lines,
                    (from.row + n) as isize,
                )))
            }
        }
        MotionName::Minus => {
            if from.row == 0 {
                None
            } else {
                Some(to_first_non_blank(clamp_row(
                    lines,
                    from.row as isize - n as isize,
                )))
            }
        }
        MotionName::Underscore => {
            if n > 1 && from.row >= lines.len() - 1 {
                return None;
            }
            Some(to_first_non_blank(clamp_row(
                lines,
                (from.row + n - 1) as isize,
            )))
        }
        MotionName::CloseBrace => find_paragraph(lines, from, 1, n, None),
        MotionName::OpenBrace => find_paragraph(lines, from, -1, n, None),
        MotionName::CloseParen | MotionName::OpenParen => {
            let mut p = from;
            if !find_sentence(lines, &mut p, name == MotionName::CloseParen, n) {
                return Some(Motion {
                    failed: true,
                    ..exclusive(from)
                });
            }
            if !context.visual && off_line_end(lines, &mut p) {
                Some(inclusive(p))
            } else {
                Some(exclusive(p))
            }
        }
        MotionName::Percent => {
            if let Some(c) = count {
                if c > 100 {
                    return None;
                }
                let row = ((c * lines.len()).div_ceil(100)).saturating_sub(1);
                return Some(to_first_non_blank(clamp_row(lines, row as isize)));
            }
            matching_bracket(lines, from).map(inclusive)
        }
        MotionName::BracketOpenParen
        | MotionName::BracketOpenBrace
        | MotionName::BracketCloseParen
        | MotionName::BracketCloseBrace => {
            let (open, close) = match name {
                MotionName::BracketOpenParen | MotionName::BracketCloseParen => ('(', ')'),
                _ => ('{', '}'),
            };
            let forward = matches!(
                name,
                MotionName::BracketCloseParen | MotionName::BracketCloseBrace
            );
            unmatched_bracket(lines, from, open, close, forward, n).map(exclusive)
        }
    }
}
