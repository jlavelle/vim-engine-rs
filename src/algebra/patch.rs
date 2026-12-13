use std::cmp::Ordering;

use crate::doc::{end_of_inserted, splice_lines};
use crate::pos::Pos;
use crate::utf8::char_len;

/// One replacement of `old_text` at `start` by `new_text`.
///
/// Changes are the arrows of a groupoid whose objects are document states: a change goes from
/// a state where `old_text` sits at `start` to the state where `new_text` does, `invert` gives
/// the arrow back, and a `Patch` is a composite path.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Change {
    pub start: Pos,
    pub old_text: String,
    pub new_text: String,
}

pub type Patch = Vec<Change>;

pub fn empty_patch() -> Patch {
    Vec::new()
}

pub fn compose(first: &[Change], second: &[Change]) -> Patch {
    let mut out = Vec::with_capacity(first.len() + second.len());
    out.extend_from_slice(first);
    out.extend_from_slice(second);
    out
}

pub fn invert_change(change: &Change) -> Change {
    Change {
        start: change.start,
        old_text: change.new_text.clone(),
        new_text: change.old_text.clone(),
    }
}

pub fn invert(patch: &[Change]) -> Patch {
    patch.iter().rev().map(invert_change).collect()
}

pub fn change_end(change: &Change) -> Pos {
    end_of_inserted(change.start, &change.old_text)
}

/// Applies `patch` to `lines` in place.
pub fn apply_patch(lines: &mut Vec<String>, patch: &[Change]) {
    for change in patch {
        splice_lines(lines, change.start, change_end(change), &change.new_text);
    }
}

/// The span a change replaced, in the coordinates before and after it, which is what positions are moved by.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Edit {
    pub start: Pos,
    pub end: Pos,
    pub new_end: Pos,
    /// The replaced text started at the end of its first line.
    pub starts_at_line_end: bool,
    /// The replaced text ran to the end of its last line, so a position on that line loses its line when deleted.
    pub ends_at_line_end: bool,
}

pub fn edit_of(change: &Change, lines_before: &[String]) -> Edit {
    let end = change_end(change);
    Edit {
        start: change.start,
        end,
        new_end: end_of_inserted(change.start, &change.new_text),
        starts_at_line_end: lines_before
            .get(change.start.row)
            .is_some_and(|l| char_len(l) == change.start.col)
            || (lines_before.get(change.start.row).is_none() && change.start.col == 0),
        ends_at_line_end: lines_before
            .get(end.row)
            .is_some_and(|l| char_len(l) == end.col)
            || (lines_before.get(end.row).is_none() && end.col == 0),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TransportResult {
    pub pos: Pos,
    pub line_deleted: bool,
}

/// Where a position ends up after an edit: the action of edits on positions.
pub fn transport(edit: &Edit, pos: Pos) -> TransportResult {
    let Edit {
        start,
        end,
        new_end,
        ..
    } = *edit;
    if pos < start {
        return TransportResult {
            pos,
            line_deleted: false,
        };
    }
    if pos >= end {
        let col = if pos.row == end.row {
            new_end.col + (pos.col - end.col)
        } else {
            pos.col
        };
        let row = (pos.row as isize + new_end.row as isize - end.row as isize).max(0) as usize;
        return TransportResult {
            pos: Pos::new(row, col),
            line_deleted: false,
        };
    }
    let pure_delete = new_end == start && end.row > start.row;
    let mut line_deleted = false;
    if pure_delete {
        if pos.row > start.row {
            line_deleted = pos.row < end.row || (end.col > 0 && edit.ends_at_line_end);
        } else {
            line_deleted = start.col == 0 && end.col == 0;
        }
    }
    if start.row == end.row && new_end.row == start.row {
        return TransportResult {
            pos: Pos::new(pos.row, pos.col.min(new_end.col)),
            line_deleted,
        };
    }
    TransportResult {
        pos: start,
        line_deleted,
    }
}

/// `transport` that updates `pos` itself, returning `line_deleted`.
pub fn transport_in_place(edit: &Edit, pos: &mut Pos) -> bool {
    if pos.row > edit.end.row {
        pos.row =
            (pos.row as isize + edit.new_end.row as isize - edit.end.row as isize).max(0) as usize;
        return false;
    }
    if pos.row < edit.start.row {
        return false;
    }
    let next = transport(edit, *pos);
    *pos = next.pos;
    next.line_deleted
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DeletedRows {
    pub top: usize,
    pub bottom: isize,
    pub added: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MarkMotion {
    Lines,
    Split,
    Text,
    Chars,
    None,
    DeletedRows(DeletedRows),
}

/// `transport_in_place` for a mark, which Vim moves with whole lines and leaves at its column.
pub fn transport_mark(edit: &Edit, pos: &mut Pos, motion: MarkMotion) -> bool {
    match motion {
        MarkMotion::Text => {
            let past_line_end = edit.starts_at_line_end
                && edit.end.row > edit.start.row
                && pos.row == edit.start.row;
            if !past_line_end || pos.col < edit.start.col {
                transport_in_place(edit, pos);
            }
            return false;
        }
        MarkMotion::None => return false,
        MarkMotion::DeletedRows(rows) => return move_mark_past_rows(rows, pos),
        MarkMotion::Lines | MarkMotion::Split | MarkMotion::Chars => {}
    }
    let Edit {
        start,
        end,
        new_end,
        ..
    } = *edit;
    if pos.row < start.row {
        return false;
    }
    let removed = end.row.saturating_sub(start.row);
    let added = new_end.row.saturating_sub(start.row);
    let pure_delete = added == 0 && new_end.col == start.col;
    let read_shape = motion != MarkMotion::Chars;
    let whole_lines = read_shape && start.col == 0 && end.col == 0;
    let trailing_lines = read_shape
        && pure_delete
        && edit.starts_at_line_end
        && edit.ends_at_line_end
        && end.col > 0;
    let mut on_removed_line = false;
    if pos.row > end.row {
        pos.row = pos.row.saturating_sub(removed);
    } else if removed > 0 && trailing_lines && pos.row > start.row {
        on_removed_line = true;
        pos.row = start.row + 1;
    } else if removed > 0 && (whole_lines || pos.row > start.row) {
        on_removed_line = pos.row < end.row;
        if !whole_lines {
            pos.col += start.col;
        }
        pos.row = start.row;
    }
    let opens_above = start.col == 0 && new_end.col == 0 && motion != MarkMotion::Split;
    if added > 0 && (pos.row > start.row || (opens_above && !on_removed_line)) {
        pos.row += added;
    }
    pure_delete && on_removed_line
}

/// Moves a mark as Vim's `mark_adjust()` does for `rows`. True when the mark was on one of the rows.
pub fn move_mark_past_rows(rows: DeletedRows, pos: &mut Pos) -> bool {
    if pos.row < rows.top {
        return false;
    }
    if (pos.row as isize) > rows.bottom {
        let delta = rows.added as isize - (rows.bottom - rows.top as isize + 1);
        pos.row = (pos.row as isize + delta).max(0) as usize;
        return false;
    }
    pos.row = rows.top;
    true
}

/// Moves a buffer row through an edit, for things that live on whole lines such as folds and window tops.
pub fn transport_row(edit: &Edit, row: usize) -> usize {
    if row < edit.start.row {
        return row;
    }
    if row > edit.end.row {
        return (row as isize + edit.new_end.row as isize - edit.end.row as isize).max(0) as usize;
    }
    if row == edit.end.row && edit.end.row != edit.start.row {
        return edit.new_end.row;
    }
    row.min(edit.new_end.row)
}

/// Joins a change onto the previous one when it continues typing at the previous insertion's end.
pub fn coalesce(previous: &Change, next: &Change) -> Option<Change> {
    if !previous.old_text.is_empty() || !next.old_text.is_empty() {
        return None;
    }
    let previous_end = end_of_inserted(previous.start, &previous.new_text);
    if previous_end.cmp(&next.start) != Ordering::Equal {
        return None;
    }
    let mut new_text = String::with_capacity(previous.new_text.len() + next.new_text.len());
    new_text.push_str(&previous.new_text);
    new_text.push_str(&next.new_text);
    Some(Change {
        start: previous.start,
        old_text: String::new(),
        new_text,
    })
}
