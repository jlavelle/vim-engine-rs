use std::collections::{HashMap, HashSet};

use crate::algebra::folds::{self, AdjustAmount, Fold, RangeSpec, RowRange, TransportOptions};
use crate::algebra::history::{Anchor, History, HistoryNode, Hop, Step};
use crate::algebra::patch::{
    Change, DeletedRows, Edit, MarkMotion, Patch, change_end, edit_of, move_mark_past_rows,
    transport_in_place, transport_mark, transport_row,
};
use crate::algebra::regions::{
    ColumnRegion, LineRegion, check_column_regions, check_regions, column_region_at,
    columns_after_field_edit, columns_after_row_edit, columns_after_rows, field_of,
    protected_start, region_at, regions_after, regions_after_rows,
};
use crate::doc::{Doc, text_in_range};
use crate::motions::first_non_blank;
use crate::pos::Pos;
use crate::utf8::char_len;

use super::{
    FoldRange, Host, LineUndo, Mode, Region, TrackedPos, UndoEntry, UndoMarks, VimEngine, VimError,
    VimResult, change_entries, is_forgotten_mark, plural, summarize_patch, time_ago,
};

/// Where in the engine's state a position that follows the text lives.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum MarkSlot {
    Named(char),
    Change(usize),
    LastVisualAnchor,
    LastVisualCursor,
    ReplacedJump,
    Global(char),
    Jump(usize),
}

/// The regions of a buffer after a change.
#[derive(Clone)]
pub(crate) struct Admitted {
    pub(crate) regions: Vec<LineRegion>,
    pub(crate) column_regions: Vec<ColumnRegion>,
}

/// Where the changes the user made on rows a host edit touches start afterwards.
enum UndoAnchor {
    Lost,
    Free,
    At(Anchor),
}

struct AppliedEntry {
    top: usize,
    old_size: usize,
    new_size: usize,
    old: Vec<String>,
    new: Vec<String>,
}

impl<H: Host> VimEngine<H> {
    pub fn buffer_empty(&self) -> bool {
        let buf = self.core.buffer();
        let lines = buf.doc.lines();
        buf.empty && lines.len() == 1 && lines[0].is_empty()
    }

    pub fn replace(&mut self, start: Pos, end: Pos, text: &str) -> VimResult {
        let old_text = text_in_range(self.core.lines(), start, end);
        if old_text == text {
            return Ok(());
        }
        let change = Change {
            start,
            old_text,
            new_text: text.to_owned(),
        };
        let regions = self.admit(&change)?;
        self.core.buffer_mut().empty = false;
        self.core.window_mut().curswant_stale = true;
        self.record_undo(&change)?;
        let position = self.change_position(&change);
        if self.core.mark_motion == MarkMotion::Chars
            && !self.core.one_change
            && position != change.start
        {
            self.mark_change(change.start);
        }
        self.apply_change(&change, Some(regions))?;
        if !self.core.one_change {
            self.mark_change(position);
        }
        Ok(())
    }

    pub fn as_one_change(
        &mut self,
        pos: Pos,
        always: bool,
        work: impl FnOnce(&mut Self) -> VimResult,
    ) -> VimResult {
        self.as_one_change_lazy(|_| pos, always, work)
    }

    pub(crate) fn saving_lines_for_u(
        &mut self,
        region: super::Region,
        work: impl FnOnce(&mut Self) -> VimResult,
    ) -> VimResult {
        let outer = self.core.saves_lines_for_u;
        self.core.saves_lines_for_u = region.start().row == region.end().row;
        let res = work(self);
        self.core.saves_lines_for_u = outer;
        res
    }

    pub(crate) fn as_one_change_lazy(
        &mut self,
        pos_fn: impl FnOnce(&Self) -> Pos,
        always: bool,
        work: impl FnOnce(&mut Self) -> VimResult,
    ) -> VimResult {
        let outer = self.core.one_change;
        let tick = self.core.buffer().changedtick;
        self.core.one_change = true;
        let res = work(self);
        self.core.one_change = outer;
        if res.is_ok() && (always || self.core.buffer().changedtick != tick) {
            let p = pos_fn(self);
            self.mark_change(p);
        }
        res
    }

    pub fn without_change_marks<R>(&mut self, edit: impl FnOnce(&mut Self) -> R) -> R {
        let outer = self.core.one_change;
        self.core.one_change = true;
        let out = edit(self);
        self.core.one_change = outer;
        out
    }

    fn change_position(&self, change: &Change) -> Pos {
        match self.core.mark_motion {
            MarkMotion::DeletedRows(rows) => Pos::new(rows.top, 0),
            MarkMotion::Split
                if self.core.mode == Mode::Normal
                    && !self.core.changes_at_split_start
                    && change.old_text.is_empty()
                    && change.new_text.starts_with('\n') =>
            {
                Pos::new(change.start.row + 1, 0)
            }
            MarkMotion::Chars if change.new_text.is_empty() && change.old_text.contains('\n') => {
                Pos::new(change.start.row + 1, 0)
            }
            _ => change.start,
        }
    }

    /// The buffer's regions after `change`, or a read-only error when the change would alter read-only text.
    pub(crate) fn admit(&self, change: &Change) -> VimResult<Admitted> {
        let bid = self.core.buffer_id();
        self.host.check_modifiable(&self.core, bid)?;
        let buf = self.core.buffer();
        if buf.regions.is_empty() {
            return Ok(Admitted {
                regions: Vec::new(),
                column_regions: Vec::new(),
            });
        }
        if let Some(field) = field_of(&buf.column_regions, change) {
            return Ok(Admitted {
                regions: buf.regions.clone(),
                column_regions: columns_after_field_edit(&buf.column_regions, field, change),
            });
        }
        let regions = regions_after(&buf.regions, self.core.lines(), change)
            .ok_or_else(VimError::read_only)?;
        let column_regions = columns_after_rows(&buf.column_regions, &buf.regions, &regions);
        Ok(Admitted {
            regions,
            column_regions,
        })
    }

    /// The part of a characterwise `region` on one row that lies in a field, when the region also covers read-only
    /// text, so that a kill stays inside the field. The field is the one holding the region's start, or else the only
    /// one the region reaches.
    pub(crate) fn clip_to_field(&self, region: Region) -> Region {
        let Region::Char { start, end, .. } = region else {
            return region;
        };
        if start.row != end.row {
            return region;
        }
        let spans: Vec<(usize, usize)> = self
            .editable_columns(start.row)
            .unwrap_or_default()
            .into_iter()
            .filter(|&(from, to)| from < end.col && start.col < to)
            .collect();
        let span = spans
            .iter()
            .find(|&&(from, _)| from <= start.col)
            .or_else(|| (spans.len() == 1).then(|| &spans[0]));
        let Some(&(from, to)) = span else {
            return region;
        };
        Region::Char {
            start: Pos::new(start.row, start.col.max(from)),
            end: Pos::new(start.row, end.col.min(to)),
            lines: false,
        }
    }

    /// The runs of columns, from a start up to but not including an end, that the user can type in on `row`, when the
    /// row holds read-only text and some editable text. `None` when the whole row is editable or read-only.
    pub(crate) fn editable_columns(&self, row: usize) -> Option<Vec<(usize, usize)>> {
        let buf = self.core.buffer();
        let region = region_at(&buf.regions, row)?;
        if region.read_only {
            let fields: Vec<(usize, usize)> = buf
                .column_regions
                .iter()
                .filter(|c| c.row == row && !c.read_only)
                .map(|c| (c.start, c.end))
                .collect();
            return (!fields.is_empty()).then_some(fields);
        }
        let width = char_len(protected_start(region, row));
        (width > 0).then(|| vec![(width, char_len(&self.core.lines()[row]))])
    }

    /// The column nearest `col` on `row` where the user can type, or `col` when typing there is up to the regions.
    pub(crate) fn nearest_editable(&self, row: usize, col: usize) -> usize {
        let Some(spans) = self.editable_columns(row) else {
            return col;
        };
        if spans.iter().any(|&(from, to)| from <= col && col <= to) {
            return col;
        }
        let distance = |&(from, to): &(usize, usize)| {
            if col < from { from - col } else { col - to }
        };
        let nearest = spans
            .iter()
            .copied()
            .reduce(|best, span| {
                if distance(&span) < distance(&best) {
                    span
                } else {
                    best
                }
            })
            .unwrap_or((col, col));
        if col < nearest.0 {
            nearest.0
        } else {
            nearest.1
        }
    }

    /// How many columns of read-only text `row` of an editable region starts with.
    pub(crate) fn protected_width(&self, row: usize) -> usize {
        region_at(&self.core.buffer().regions, row)
            .map_or(0, |region| char_len(protected_start(region, row)))
    }

    /// How many columns of prefix a join drops from `row` when it joins the row to the one above in its region.
    pub(crate) fn joined_prefix_width(&self, row: usize) -> usize {
        region_at(&self.core.buffer().regions, row)
            .filter(|region| !region.read_only && row > region.start)
            .map_or(0, |region| region.prefix.as_deref().map_or(0, char_len))
    }

    /// The read-only text a row the user opens in the editable region holding `row` starts with.
    pub(crate) fn opened_row_prefix(&self, row: usize) -> String {
        region_at(&self.core.buffer().regions, row)
            .filter(|region| !region.read_only)
            .and_then(|region| region.prefix.clone())
            .unwrap_or_default()
    }

    pub fn regions(&self) -> &[LineRegion] {
        &self.core.buffer().regions
    }

    pub fn column_regions(&self) -> &[ColumnRegion] {
        &self.core.buffer().column_regions
    }

    pub fn set_regions(&mut self, regions: &[LineRegion]) -> Result<(), String> {
        self.set_regions_and_columns(regions, &[])
    }

    /// Replaces the buffer's regions: blocks of whole rows, and runs of columns within rows of read-only blocks.
    pub fn set_regions_and_columns(
        &mut self,
        regions: &[LineRegion],
        column_regions: &[ColumnRegion],
    ) -> Result<(), String> {
        let mut sorted = regions.to_vec();
        sorted.sort_by_key(|r| (r.start, r.len));
        check_regions(&sorted, self.core.lines())?;
        let mut columns = column_regions.to_vec();
        columns.sort_by_key(|c| (c.row, c.start));
        check_column_regions(&columns, &sorted, self.core.lines())?;
        let buf = self.core.buffer_mut();
        buf.regions = sorted;
        buf.column_regions = columns;
        self.bump();
        Ok(())
    }

    pub fn region_at(&self, row: usize) -> Option<&LineRegion> {
        region_at(&self.core.buffer().regions, row)
    }

    pub fn column_region_at(&self, pos: Pos) -> Option<&ColumnRegion> {
        column_region_at(&self.core.buffer().column_regions, pos.row, pos.col)
    }

    pub fn set_lines(&mut self, from: usize, to: usize, rows: &[String]) {
        let n = self.core.lines().len();
        let from = from.min(n);
        let to = to.clamp(from, n);
        let mut replacement: Vec<String> = rows.to_vec();
        if replacement.is_empty() && from == 0 && to == n {
            replacement.push(String::new());
        }
        if replacement.is_empty() && from == to {
            return;
        }
        let change = {
            let lines = self.core.lines();
            if to < n || (from == to && from < n) {
                let new_text = if replacement.is_empty() {
                    String::new()
                } else {
                    format!("{}\n", replacement.join("\n"))
                };
                Change {
                    start: Pos::new(from, 0),
                    old_text: text_in_range(lines, Pos::new(from, 0), Pos::new(to, 0)),
                    new_text,
                }
            } else if from == 0 {
                let end = Pos::new(n - 1, char_len(&lines[n - 1]));
                Change {
                    start: Pos::new(0, 0),
                    old_text: text_in_range(lines, Pos::new(0, 0), end),
                    new_text: replacement.join("\n"),
                }
            } else {
                let start = Pos::new(from - 1, char_len(&lines[from - 1]));
                let end = if from == to {
                    start
                } else {
                    Pos::new(n - 1, char_len(&lines[n - 1]))
                };
                let new_text = if replacement.is_empty() {
                    String::new()
                } else {
                    format!("\n{}", replacement.join("\n"))
                };
                Change {
                    start,
                    old_text: text_in_range(lines, start, end),
                    new_text,
                }
            }
        };
        let row_edit = Edit {
            start: Pos::new(from, 0),
            end: Pos::new(to, 0),
            new_end: Pos::new(from + replacement.len(), 0),
            starts_at_line_end: false,
            ends_at_line_end: false,
        };
        let bid = self.core.buffer_id();
        let anchor = self.undo_anchor(from, to, &replacement);
        let keep_undo = self.outside_user_edits(from, to) && !matches!(anchor, UndoAnchor::Lost);
        let end_pos = change_end(&change);
        {
            let buf = self.core.buffer_mut();
            buf.doc.replace(change.start, end_pos, &change.new_text);
            buf.changedtick += 1;
        }
        self.core.flash = None;
        self.note_edited_rows(bid, from, to as isize - 1, n);
        self.core.version += 1;
        self.host.changed(&mut self.core, &change);
        {
            let buf = self.core.buffer_mut();
            buf.regions = regions_after_rows(&buf.regions, from, to, replacement.len());
            buf.column_regions =
                columns_after_row_edit(&buf.column_regions, from, to, replacement.len());
        }
        if keep_undo {
            let mut move_marks = |marks: &mut UndoMarks| {
                for pos in marks.named.values_mut() {
                    transport_in_place(&row_edit, pos);
                }
                if let Some(vis) = marks.visual.as_mut() {
                    transport_in_place(&row_edit, &mut vis.anchor);
                    transport_in_place(&row_edit, &mut vis.cursor);
                }
            };
            self.core.buffer_mut().history.transport(
                &row_edit,
                Some(&mut move_marks),
                match anchor {
                    UndoAnchor::At(anchor) => Some(anchor),
                    UndoAnchor::Lost | UndoAnchor::Free => None,
                },
            );
        } else {
            self.close_undo_group();
            let buf = self.core.buffer_mut();
            buf.history = History::new();
            buf.saved_seq = 0;
            buf.writes.clear();
        }
        self.adjust_positions(&row_edit, true);
        let last_row = self.core.lines().len() - 1;
        let moved = |lines: &[String], pos: &mut Pos| {
            transport_in_place(&row_edit, pos);
            pos.row = pos.row.min(last_row);
            pos.col = pos.col.min(char_len(&lines[pos.row]));
        };
        {
            let mut cursor = self.core.window().cursor;
            let top = transport_row(&row_edit, self.core.window().top).min(last_row);
            moved(self.core.lines(), &mut cursor);
            let w = self.core.window_mut();
            w.cursor = cursor;
            w.top = top;
        }
        if let Some(mut vis) = self.core.visual.clone() {
            moved(self.core.lines(), &mut vis.anchor);
            moved(self.core.lines(), &mut vis.cursor);
            self.core.visual = Some(vis);
        }
        if let Some(mut start) = self.core.insert.as_ref().map(|i| i.start) {
            moved(self.core.lines(), &mut start);
            if let Some(ins) = self.core.insert.as_mut() {
                ins.start = start;
            }
        }
        if let Some(mut start) = self.core.completion.as_ref().map(|c| c.start) {
            moved(self.core.lines(), &mut start);
            if let Some(comp) = self.core.completion.as_mut() {
                comp.start = start;
            }
        }
        if let Some((mut cursor, top)) = self
            .core
            .cmdline
            .as_ref()
            .map(|c| (c.origin.cursor, c.origin.top))
        {
            moved(self.core.lines(), &mut cursor);
            let top = transport_row(&row_edit, top).min(last_row);
            if let Some(cmd) = self.core.cmdline.as_mut() {
                cmd.origin.cursor = cursor;
                cmd.origin.top = top;
            }
        }
        if self.core.cursor().row >= self.core.lines().len() {
            self.clamp_cursor();
        }
        self.bump();
    }

    pub fn append_lines(&mut self, rows: &[String]) {
        let n = self.core.lines().len();
        self.set_lines(n, n, rows);
    }

    /// Where the user's changes that start on the rows `set_lines(from, to, rows)` touches start afterwards, or
    /// `Lost` when the undo history cannot follow them. A line put below a row starts at that row's end, so when the
    /// host replaces that row or inserts rows below it, the change starts at the end of the last row the host puts in.
    /// Any other change that reaches into the replaced rows, or across the place rows go in, has no place after the
    /// edit. Only a row that cannot be edited is sure to end where such a change starts.
    fn undo_anchor(&self, from: usize, to: usize, rows: &[String]) -> UndoAnchor {
        let at = rows
            .last()
            .map(|last| Pos::new(from + rows.len() - 1, char_len(last)));
        let row = if from < to {
            to - 1
        } else {
            from.saturating_sub(1)
        };
        let fixed_end =
            from < to || region_at(&self.core.buffer().regions, row).is_some_and(|r| r.read_only);
        let mut anchored = false;
        let breaks = |text: &str| text.bytes().filter(|&b| b == b'\n').count();
        let at_line_end = |text: &str| text.is_empty() || text.starts_with('\n');
        let crosses = |change: &Change| {
            let first = change.start.row;
            let last = first + breaks(&change.old_text).max(breaks(&change.new_text));
            let outside = if from < to {
                first >= to || last < from
            } else {
                first >= from || last < from
            };
            if outside {
                return false;
            }
            if first == row
                && fixed_end
                && at.is_some()
                && at_line_end(&change.old_text)
                && at_line_end(&change.new_text)
            {
                anchored = true;
                return false;
            }
            true
        };
        if self.core.buffer().history.some_change(crosses) {
            return UndoAnchor::Lost;
        }
        match (anchored, at) {
            (true, Some(at)) => UndoAnchor::At(Anchor {
                from: row,
                to: row + 1,
                at,
            }),
            _ => UndoAnchor::Free,
        }
    }

    /// Whether the user can change neither rows `from` to `to - 1` nor rows the host inserts at `from`.
    fn outside_user_edits(&self, from: usize, to: usize) -> bool {
        let buf = self.core.buffer();
        if buf
            .column_regions
            .iter()
            .any(|c| !c.read_only && c.row >= from && c.row < to)
        {
            return false;
        }
        let mut row = from;
        while row < to {
            match region_at(&buf.regions, row) {
                Some(region) if region.read_only => row = region.start + region.len,
                _ => return false,
            }
        }
        if from < to {
            return true;
        }
        from == 0
            || region_at(&buf.regions, from - 1)
                .is_none_or(|around| around.read_only || around.end() < from as isize)
    }

    pub fn define_folds(&mut self, ranges: &[FoldRange], open: bool, keep_state: bool) {
        let last = self.core.lines().len() - 1;
        let items: Vec<RangeSpec> = ranges
            .iter()
            .filter(|r| r.start <= last)
            .map(|r| RangeSpec {
                start: r.start,
                end: r.end.min(last),
                closed: !r.open.unwrap_or(open),
            })
            .collect();
        let forest = folds::from_ranges(&items);
        let next = if keep_state {
            let current = self.folds_of();
            folds::keep_state(&forest, &current, None, None)
        } else {
            forest
        };
        self.set_folds(next);
        self.fold_state_mut(self.core.focused_window).manual = true;
        self.bump();
    }

    pub fn fold_at(&mut self, row: usize) -> Option<Fold> {
        let forest = self.folds_of();
        folds::fold_at(&forest, row)
    }

    pub fn set_buffer_text(&mut self, text: &str) -> VimResult {
        let last = self.core.lines().len() - 1;
        let last_len = char_len(&self.core.lines()[last]);
        self.replace(Pos::new(0, 0), Pos::new(last, last_len), text)?;
        self.clamp_cursor();
        Ok(())
    }

    pub fn mark_saved(&mut self) {
        let buf = self.core.buffer_mut();
        let seq = buf.history.seq();
        buf.saved_seq = seq;
        buf.writes.push(seq);
    }

    pub(crate) fn apply_change(&mut self, change: &Change, regions: Option<Admitted>) -> VimResult {
        let admitted = match regions {
            Some(r) => r,
            None => self.admit(change)?,
        };
        let edit = edit_of(change, self.core.lines());
        let count = self.core.lines().len();
        let bid = self.core.buffer_id();
        {
            let buf = self.core.buffer_mut();
            buf.doc.replace(change.start, edit.end, &change.new_text);
            buf.regions = admitted.regions;
            buf.column_regions = admitted.column_regions;
            buf.changedtick += 1;
        }
        self.core.flash = None;
        if let Some(tx) = self.core.transaction.as_mut() {
            tx.push(change.clone());
        }
        let whole_lines = edit.start.col == 0 && edit.end.col == 0 && edit.new_end.col == 0;
        let last_edited = edit.end.row as isize - isize::from(whole_lines);
        self.note_edited_rows(bid, edit.start.row, last_edited, count);
        self.core.version += 1;
        self.host.changed(&mut self.core, change);
        self.adjust_positions(&edit, false);
        Ok(())
    }

    fn apply_patch(&mut self, patch: &Patch) -> VimResult {
        for change in patch {
            self.apply_change(change, None)?;
        }
        Ok(())
    }

    fn record_undo(&mut self, change: &Change) -> VimResult {
        let one_line = !change.old_text.contains('\n') && !change.new_text.contains('\n');
        if one_line
            && !matches!(self.core.mode, Mode::Insert | Mode::Replace)
            && self.core.saves_lines_for_u
        {
            self.save_line_for_u(change.start.row, None);
        }
        self.open_undo_step(None)?;
        self.core.buffer_mut().history.record(change.clone());
        Ok(())
    }

    pub fn open_undo_step(&mut self, cursor: Option<Pos>) -> VimResult {
        if self.core.undo_group_open {
            return Ok(());
        }
        let bid = self.core.buffer_id();
        self.host.check_modifiable(&self.core, bid)?;
        let cur = cursor.unwrap_or_else(|| self.core.cursor());
        let marks = self.undo_marks();
        let levels = self.core.options.num("undolevels");
        let max_levels = if levels == 0 {
            1
        } else {
            levels.max(0) as usize
        };
        let now = super::EngineCore::now_ms();
        let buf = self.core.buffer_mut();
        buf.new_change = true;
        buf.history.commit(cur, now, Some(marks));
        buf.history.limit(max_levels);
        self.core.undo_group_open = true;
        Ok(())
    }

    pub fn save_for_undo(&mut self, top: usize, size: usize) -> VimResult {
        self.open_undo_step(None)?;
        if size == 1 {
            self.save_line_for_u(top, None);
        }
        let line_count = self.core.lines().len();
        self.core.buffer_mut().history.save(top, size, line_count);
        Ok(())
    }

    /// Saves `size` rows from `top` for undo, as Vim's `u_savecommon()` does without saving a line for `U`, unless the
    /// step has changes no save covers, whose entries a save would hide.
    pub(crate) fn save_rows_for_undo(&mut self, top: usize, size: usize) -> VimResult {
        self.open_undo_step(None)?;
        let covers = {
            let node = self.core.buffer().history.current_node();
            node.saves.as_ref().is_some_and(|s| !s.is_empty()) || node.patch.is_empty()
        };
        if covers {
            let line_count = self.core.lines().len();
            self.core.buffer_mut().history.save(top, size, line_count);
        }
        Ok(())
    }

    fn adds_change_entry(&self, pos: Pos, last: Option<Pos>) -> bool {
        let Some(last) = last else {
            return true;
        };
        if !self.core.buffer().new_change {
            return false;
        }
        let tw = self.core.options.usize_opt("textwidth");
        let cols = if tw > 0 { tw } else { 79 };
        last.row != pos.row || last.col + cols < pos.col || pos.col + cols < last.col
    }

    pub fn mark_change(&mut self, pos: Pos) {
        let last = self.core.buffer().changes.last().copied();
        let adds = self.adds_change_entry(pos, last);
        let buf = self.core.buffer_mut();
        buf.marks.insert('.', pos);
        if (last.is_none() || buf.new_change) && adds {
            buf.new_change = false;
            if buf.changes.len() == 100 {
                buf.changes.remove(0);
            }
            buf.changes.push(pos);
        }
        if let Some(slot) = buf.changes.last_mut() {
            *slot = pos;
        }
        buf.change_index = buf.changes.len();
    }

    pub fn close_undo_group(&mut self) {
        self.core.undo_group_open = false;
    }

    /// Undoes one change. `false` when there is none, where Vim beeps.
    pub fn undo(&mut self) -> VimResult<bool> {
        self.atomically(Self::undo_now)
    }

    fn undo_now(&mut self) -> VimResult<bool> {
        self.close_undo_group();
        let step = self.core.buffer_mut().history.undo();
        if step.is_none()
            && self.core.options.num("undolevels") == 0
            && self
                .core
                .buffer()
                .history
                .current_node()
                .redo_child
                .is_some()
        {
            return self.redo_now();
        }
        let Some(step) = step else {
            self.set_message("Already at oldest change");
            return Ok(false);
        };
        let (patch_len, seq, time) = {
            let node = self.core.buffer().history.node(step.node_seq).unwrap();
            (node.patch.len(), node.seq, node.time)
        };
        self.cross_changes(&step.hops)?;
        self.after_time_travel();
        self.set_message(&format!(
            "{}; before #{seq}  {}",
            plural(patch_len, "change"),
            time_ago(time)
        ));
        Ok(true)
    }

    /// Redoes one change. `false` when there is none, where Vim beeps.
    pub fn redo(&mut self) -> VimResult<bool> {
        self.atomically(Self::redo_now)
    }

    fn redo_now(&mut self) -> VimResult<bool> {
        self.close_undo_group();
        let Some(step) = self.core.buffer_mut().history.redo() else {
            self.set_message("Already at newest change");
            return Ok(false);
        };
        let (patch_len, seq, time) = {
            let node = self.core.buffer().history.node(step.node_seq).unwrap();
            (node.patch.len(), node.seq, node.time)
        };
        self.cross_changes(&step.hops)?;
        self.after_time_travel();
        self.set_message(&format!(
            "{}; after #{seq}  {}",
            plural(patch_len, "change"),
            time_ago(time)
        ));
        Ok(true)
    }

    pub fn undo_to(&mut self, seq: usize) -> VimResult {
        self.close_undo_group();
        if self.core.buffer().history.node(seq).is_none() {
            return Err(VimError::msg(format!("E830: Undo number {seq} not found")));
        }
        self.atomically(|e| {
            let step = e.core.buffer_mut().history.goto(seq);
            e.travel(step)
        })
    }

    pub fn undo_time(&mut self, delta: isize) -> VimResult {
        self.close_undo_group();
        self.atomically(|e| {
            let step = e.core.buffer_mut().history.step_time(delta);
            if step.is_none() {
                e.set_message(if delta < 0 {
                    "Already at oldest change"
                } else {
                    "Already at newest change"
                });
                return Ok(());
            }
            e.travel(step)
        })
    }

    pub fn time_travel(&mut self, direction: isize, amount: &str) -> VimResult {
        self.close_undo_group();
        let trimmed = amount.trim();
        let (digits, unit) = match trimmed.chars().next_back() {
            Some(u @ ('s' | 'm' | 'h' | 'd' | 'f')) => (&trimmed[..trimmed.len() - 1], Some(u)),
            _ => (trimmed, None),
        };
        if !digits.bytes().all(|b| b.is_ascii_digit()) {
            return Err(VimError::msg(format!("E475: Invalid argument: {amount}")));
        }
        let n: usize = if digits.is_empty() {
            1
        } else {
            digits
                .parse()
                .map_err(|_| VimError::msg(format!("E475: Invalid argument: {amount}")))?
        };
        let Some(unit) = unit else {
            return self.undo_time(direction * n as isize);
        };
        if unit == 'f' {
            let target = {
                let buf = self.core.buffer();
                let mut writes: Vec<usize> = buf
                    .writes
                    .iter()
                    .copied()
                    .collect::<HashSet<_>>()
                    .into_iter()
                    .filter(|&seq| buf.history.node(seq).is_some())
                    .collect();
                writes.sort_unstable();
                let current = buf.history.seq();
                if direction < 0 {
                    let before: Vec<usize> = writes.into_iter().filter(|&s| s < current).collect();
                    before
                        .len()
                        .checked_sub(n)
                        .and_then(|i| before.get(i).copied())
                        .unwrap_or(buf.history.root)
                } else {
                    let after: Vec<usize> = writes.into_iter().filter(|&s| s > current).collect();
                    after
                        .get(n.saturating_sub(1))
                        .copied()
                        .unwrap_or_else(|| buf.history.max_seq())
                }
            };
            return self.atomically(|e| {
                let step = e.core.buffer_mut().history.goto(target);
                e.travel(step)
            });
        }
        let mult: u64 = match unit {
            'm' => 60,
            'h' => 3600,
            'd' => 86400,
            _ => 1,
        };
        let delta_ms = (n as u64).saturating_mul(mult).saturating_mul(1000);
        let target = {
            let history = &self.core.buffer().history;
            let reference = {
                let t = history.current_node().time;
                if t > 0 {
                    t
                } else {
                    super::EngineCore::now_ms()
                }
            };
            let target_time = if direction < 0 {
                reference.saturating_sub(delta_ms)
            } else {
                reference.saturating_add(delta_ms)
            };
            history.seq_at_time(target_time)
        };
        self.atomically(|e| {
            let step = e.core.buffer_mut().history.goto(target);
            e.travel(step)
        })
    }

    fn travel(&mut self, step: Option<Step>) -> VimResult {
        let Some(step) = step else {
            return Ok(());
        };
        self.core.undo_began_line = false;
        self.cross_changes(&step.hops)?;
        if !self.core.undo_began_line {
            self.keep_want_col();
        }
        self.after_time_travel();
        let (seq, is_root, time) = {
            let h = &self.core.buffer().history;
            (h.seq(), h.seq() == h.root, h.current_node().time)
        };
        let label = if is_root {
            format!("before #{}", seq + 1)
        } else {
            format!("at #{seq}")
        };
        self.set_message(&format!(
            "{}; {label}  {}",
            plural(step.patch.len(), "change"),
            time_ago(time)
        ));
        Ok(())
    }

    fn undo_marks(&self) -> UndoMarks {
        let mut named = HashMap::new();
        for (&name, &pos) in &self.core.buffer().marks {
            if name.is_ascii_lowercase() {
                named.insert(name, pos);
            }
        }
        let visual = self.core.buffer().last_visual.clone();
        UndoMarks { named, visual }
    }

    fn cross_changes(&mut self, hops: &[Hop]) -> VimResult {
        let mut crossed: Vec<(usize, Option<UndoMarks>)> = Vec::new();
        let res = self.cross_hops(hops, &mut crossed);
        if res.is_err() {
            for (seq, saved) in crossed.into_iter().rev() {
                if let Some(node) = self.core.buffer_mut().history.node_mut(seq) {
                    node.marks = saved;
                }
            }
        }
        res
    }

    fn cross_hops(
        &mut self,
        hops: &[Hop],
        crossed: &mut Vec<(usize, Option<UndoMarks>)>,
    ) -> VimResult {
        for hop in hops {
            let current = self.undo_marks();
            self.push_jump(None);
            let (node_cursor, saved_entries) = {
                let line_count = self.core.lines().len();
                let node = self
                    .core
                    .buffer_mut()
                    .history
                    .node_mut(hop.node_seq)
                    .unwrap();
                let cur = node.cursor;
                let entries = compute_saved_entries(node, hop.undo, line_count);
                (cur, entries)
            };
            self.apply_undo_patch(&hop.patch, node_cursor, hop.undo, saved_entries.as_deref())?;
            let saved = self
                .core
                .buffer_mut()
                .history
                .node_mut(hop.node_seq)
                .and_then(|n| n.marks.take());
            crossed.push((hop.node_seq, saved.clone()));
            let had_visual = saved.as_ref().is_some_and(|s| s.visual.is_some());
            if let Some(saved) = saved {
                let buf = self.core.buffer_mut();
                for (name, pos) in saved.named {
                    buf.marks.insert(name, pos);
                }
                if let Some(vis) = saved.visual {
                    buf.last_visual = Some(vis);
                }
            }
            if let Some(node) = self.core.buffer_mut().history.node_mut(hop.node_seq) {
                node.marks = Some(UndoMarks {
                    named: current.named,
                    visual: if had_visual { current.visual } else { None },
                });
            }
        }
        Ok(())
    }

    fn apply_change_entries(&mut self, patch: &Patch, undo: bool) -> VimResult<Vec<AppliedEntry>> {
        let mut out = Vec::new();
        for change in patch {
            let list: Vec<(UndoEntry, Vec<String>)> = {
                let before = self.core.lines();
                change_entries(change, before, undo)
                    .into_iter()
                    .map(|entry| {
                        let old = rows_at(before, entry.top, entry.old_size);
                        (entry, old)
                    })
                    .collect()
            };
            let resized = list
                .iter()
                .map(|(e, _)| *e)
                .find(|e| e.old_size != e.new_size);
            let motion = resized.map_or(MarkMotion::None, |r| {
                MarkMotion::DeletedRows(DeletedRows {
                    top: r.top,
                    bottom: r.top as isize + r.old_size as isize - 1,
                    added: r.new_size,
                })
            });
            self.core.moves_folds_by_entries = true;
            let res = self.with_mark_motion(motion, |e| e.apply_change(change, None));
            self.core.moves_folds_by_entries = false;
            res?;
            for (entry, _) in &list {
                self.move_folds_for_entry(entry);
            }
            let after = self.core.lines();
            for (entry, old) in list {
                let new = rows_at(after, entry.top, entry.new_size);
                out.push(AppliedEntry {
                    top: entry.top,
                    old_size: entry.old_size,
                    new_size: entry.new_size,
                    old,
                    new,
                });
            }
        }
        Ok(out)
    }

    fn apply_saved_entries(
        &mut self,
        patch: &Patch,
        entries: &[UndoEntry],
    ) -> VimResult<Vec<AppliedEntry>> {
        let old_slices: Vec<Vec<String>> = {
            let before = self.core.lines();
            entries
                .iter()
                .map(|e| rows_at(before, e.top, e.old_size))
                .collect()
        };
        self.core.moves_folds_by_entries = true;
        let res = self.with_mark_motion(MarkMotion::None, |e| e.apply_patch(patch));
        self.core.moves_folds_by_entries = false;
        res?;
        for entry in entries {
            if entry.old_size == entry.new_size {
                continue;
            }
            let rows = DeletedRows {
                top: entry.top,
                bottom: entry.top as isize + entry.old_size as isize - 1,
                added: entry.new_size,
            };
            self.move_marks(|pos| move_mark_past_rows(rows, pos));
            self.move_folds_for_entry(entry);
        }
        let after = self.core.lines();
        Ok(entries
            .iter()
            .zip(old_slices)
            .map(|(entry, old)| AppliedEntry {
                top: entry.top,
                old_size: entry.old_size,
                new_size: entry.new_size,
                old,
                new: rows_at(after, entry.top, entry.new_size),
            })
            .collect())
    }

    /// Moves the window's folds for an undo entry that replaced `old_size` rows from `top` with `new_size` rows. The
    /// folds move on the entry's rows rather than the rows its text changed, so a fold can land on other text, and
    /// every tall mark is checked again.
    fn move_folds_for_entry(&mut self, entry: &UndoEntry) {
        if entry.old_size == entry.new_size {
            return;
        }
        let bid = self.core.buffer_id();
        let tick = self.core.buffer().changedtick;
        let Some(state) = self.core.window_mut().folds.get_mut(&bid) else {
            return;
        };
        if state.forest.is_empty() {
            return;
        }
        let last_row = (entry.old_size > 0).then(|| entry.top + entry.old_size - 1);
        state.forest = folds::mark_adjust(
            &state.forest,
            entry.top,
            last_row,
            AdjustAmount::Delete,
            entry.new_size as isize - entry.old_size as isize,
            false,
        );
        state.reshaped = Some(tick);
        state.marked = None;
    }

    pub fn keeping_want_col_unless_moved(
        &mut self,
        work: impl FnOnce(&mut Self) -> VimResult,
    ) -> VimResult {
        let want_col = self.core.window().want_col;
        let stale = self.core.window().curswant_stale;
        self.core.undo_began_line = false;
        work(self)?;
        if !self.core.undo_began_line {
            let w = self.core.window_mut();
            w.want_col = want_col;
            w.curswant_stale = stale;
        }
        Ok(())
    }

    fn apply_undo_patch(
        &mut self,
        patch: &Patch,
        saved: Pos,
        undo: bool,
        saved_entries: Option<&[UndoEntry]>,
    ) -> VimResult {
        let mut first = self.core.lines().len() as isize - 1;
        let mut last: isize = -1;
        let mut cursor = self.core.cursor();
        let mut found: isize = isize::MAX;
        let entries = if let Some(se) = saved_entries {
            self.apply_saved_entries(patch, se)?
        } else {
            self.apply_change_entries(patch, undo)?
        };
        let entry_len = entries.len();
        for (i, entry) in entries.iter().enumerate() {
            let top_i = entry.top as isize;
            if saved.row as isize >= top_i - 1 && saved.row <= entry.top + entry.new_size {
                cursor = saved;
                found = -1;
            } else if top_i < found {
                let mut same = 0usize;
                while same < entry.new_size
                    && same < entry.old_size
                    && entry.old.get(same) == entry.new.get(same)
                {
                    same += 1;
                }
                if same == entry.new_size && found == isize::MAX && i == entry_len - 1 {
                    found = top_i;
                    cursor.row = entry.top;
                } else if same < entry.new_size {
                    found = (entry.top + same) as isize;
                    cursor.row = entry.top + same;
                }
            }
            if entry.old_size > 0 || entry.new_size > 0 {
                self.mark_change(Pos::new(entry.top, 0));
            }
            let shift = entry.new_size as isize - entry.old_size as isize;
            let bound = top_i + entry.old_size as isize - 1;
            if first > bound {
                first += shift;
            }
            if last > bound {
                last += shift;
            }
            first = first.min(top_i);
            let entry_last = if entry.new_size == 0 {
                top_i
            } else {
                top_i + entry.new_size as isize - 1
            };
            last = last.max(entry_last);
        }
        let last_row = self.core.lines().len().saturating_sub(1);
        if last >= 0 {
            let f = (first.max(0) as usize).min(last_row);
            let l = (last as usize).min(last_row);
            self.set_change_marks(Pos::new(f, 0), Pos::new(l, 0));
        }
        if cursor.row > last_row {
            cursor.row = self.fold_start_of(Pos::new(last_row, 0)).row;
        }
        if saved.row + 1 == cursor.row && cursor.row > 0 {
            cursor.row -= 1;
        }
        self.core.undo_began_line = saved.row != cursor.row;
        if saved.row == cursor.row {
            cursor.col = saved.col;
        } else if self.core.options.bool("startofline") {
            cursor.col = first_non_blank(&self.core.lines()[cursor.row]);
        } else {
            cursor.col = self.want_col_at(cursor.row);
        }
        self.core.set_cursor(cursor);
        self.clamp_cursor();
        Ok(())
    }

    fn after_time_travel(&mut self) {
        self.clamp_cursor();
        self.reveal_cursor("undo");
    }

    pub fn undo_list(&self) -> Vec<String> {
        let buf = self.core.buffer();
        let history = &buf.history;
        let mut leaves = history.leaves();
        leaves.sort_by_key(|n| n.seq);
        if leaves.is_empty() {
            return vec!["Nothing to undo".to_owned()];
        }
        let mut out = vec!["number changes  when               saved".to_owned()];
        for node in leaves {
            let saved = buf
                .writes
                .iter()
                .position(|&s| s == node.seq)
                .map_or_else(String::new, |i| (i + 1).to_string());
            out.push(format!(
                "{:>6} {:>7}  {:<18} {saved}",
                node.seq,
                history.depth(node.seq),
                time_ago(node.time)
            ));
        }
        out
    }

    pub fn undo_states(&self) -> Vec<String> {
        let history = &self.core.buffer().history;
        let mut states = Vec::new();
        for seq in (0..=history.max_seq()).rev() {
            let Some(node) = history.node(seq) else {
                continue;
            };
            let marker = if seq == history.seq() {
                "@"
            } else if history.depth(seq) == 0 {
                "o"
            } else {
                "*"
            };
            let branch = "\u{2502} ".repeat(history.branch_depth(seq).saturating_sub(1));
            let summary = if node.patch.is_empty() {
                "original text".to_owned()
            } else {
                summarize_patch(&node.patch)
            };
            let t = if node.time > 0 {
                node.time
            } else {
                super::EngineCore::now_ms()
            };
            states.push(format!(
                "{seq}: {branch}{marker} {}  {summary}",
                time_ago(t)
            ));
        }
        states
    }

    pub(crate) fn line_undo(&mut self) -> VimResult {
        let Some(saved) = self.core.buffer().line_undo.clone() else {
            return Err(VimError::silent());
        };
        let row = saved.pos.row;
        if row >= self.core.lines().len() {
            return Err(VimError::silent());
        }
        let current = self.core.lines()[row].clone();
        let current_len = char_len(&current);
        self.save_for_undo(row, 1)?;
        self.replace(Pos::new(row, 0), Pos::new(row, current_len), &saved.text)?;
        self.mark_change(Pos::new(row, 0));
        let cur = self.core.cursor();
        let col = if cur.row == row {
            cur.col
        } else {
            saved.pos.col
        };
        self.core.buffer_mut().line_undo = Some(LineUndo {
            pos: Pos::new(row, col),
            text: current,
        });
        self.core.set_cursor(Pos::new(row, saved.pos.col));
        self.clamp_cursor();
        Ok(())
    }

    pub(crate) fn save_line_for_u(&mut self, row: usize, col: Option<usize>) {
        if self
            .core
            .buffer()
            .line_undo
            .as_ref()
            .is_some_and(|lu| lu.pos.row == row)
        {
            return;
        }
        let cur = self.core.cursor();
        let saved_col = col.unwrap_or(if cur.row == row { cur.col } else { 0 });
        let text = self.core.lines().get(row).cloned().unwrap_or_default();
        self.core.buffer_mut().line_undo = Some(LineUndo {
            pos: Pos::new(row, saved_col),
            text,
        });
    }

    pub fn track_positions(&mut self, positions: Vec<TrackedPos>) -> u64 {
        let id = self.core.next_anchor_id;
        self.core.next_anchor_id += 1;
        self.core.anchor_sets.insert(id, positions);
        id
    }

    pub fn untrack_positions(&mut self, id: u64) -> Option<Vec<TrackedPos>> {
        self.core.anchor_sets.remove(&id)
    }

    pub fn tracked_positions(&self, id: u64) -> Option<&[TrackedPos]> {
        self.core.anchor_sets.get(&id).map(Vec::as_slice)
    }

    pub fn with_mark_motion<R>(
        &mut self,
        motion: MarkMotion,
        work: impl FnOnce(&mut Self) -> R,
    ) -> R {
        let outer = self.core.mark_motion;
        self.core.mark_motion = motion;
        let out = work(self);
        self.core.mark_motion = outer;
        out
    }

    pub fn mark_adjust(
        &mut self,
        line1: usize,
        line2: isize,
        amount: Option<isize>,
        amount_after: isize,
    ) {
        if line2 < line1 as isize && amount_after == 0 {
            return;
        }
        self.move_marks(|pos| {
            let r = pos.row as isize;
            if r >= line1 as isize && r <= line2 {
                if let Some(a) = amount {
                    pos.row = (r + a).max(0) as usize;
                    false
                } else {
                    pos.row = line1;
                    true
                }
            } else {
                if amount_after != 0 && r > line2 {
                    pos.row = (r + amount_after).max(0) as usize;
                }
                false
            }
        });
    }

    pub fn permute_marks(&mut self, mut row_of: impl FnMut(usize) -> usize) {
        self.move_marks(|pos| {
            pos.row = row_of(pos.row);
            false
        });
    }

    pub fn delete_lines(&mut self, top: usize, bottom: usize) -> VimResult {
        self.core.buffer_mut().line_undo = None;
        let len = self.core.lines().len();
        let whole = top == 0 && bottom + 1 == len;
        self.save_rows_for_undo(top, bottom - top + 1)?;
        self.with_mark_motion(
            MarkMotion::DeletedRows(DeletedRows {
                top,
                bottom: bottom as isize,
                added: 0,
            }),
            |e| -> VimResult {
                if bottom + 1 < len {
                    e.replace(Pos::new(top, 0), Pos::new(bottom + 1, 0), "")?;
                } else if top > 0 {
                    let prev_len = char_len(&e.core.lines()[top - 1]);
                    let bot_len = char_len(&e.core.lines()[bottom]);
                    e.replace(Pos::new(top - 1, prev_len), Pos::new(bottom, bot_len), "")?;
                } else if len == 1 && e.core.lines()[0].is_empty() {
                    e.save_for_undo(0, 1)?;
                    let origin = Pos::new(0, 0);
                    e.adjust_positions(
                        &Edit {
                            start: origin,
                            end: origin,
                            new_end: origin,
                            starts_at_line_end: true,
                            ends_at_line_end: true,
                        },
                        false,
                    );
                    e.mark_change(origin);
                } else {
                    let bot_len = char_len(&e.core.lines()[bottom]);
                    e.replace(Pos::new(0, 0), Pos::new(bottom, bot_len), "")?;
                }
                Ok(())
            },
        )?;
        self.core.buffer_mut().line_undo = None;
        if whole {
            self.core.buffer_mut().empty = true;
        }
        Ok(())
    }

    pub(crate) fn forget_anchors(&mut self, top: usize, bottom: usize) {
        for set in self.core.anchor_sets.values_mut() {
            for tp in set.iter_mut() {
                if tp.pos.row >= top && tp.pos.row <= bottom {
                    tp.deleted = true;
                }
            }
        }
    }

    /// Moves everything that points into the buffer along with `edit`. A host's edit moves folds as text put in rather
    /// than typed, so a row it puts right below a fold stays out of it in any mode.
    pub(crate) fn adjust_positions(&mut self, edit: &Edit, host: bool) {
        let motion = self.core.mark_motion;
        self.move_marks(|pos| transport_mark(edit, pos, motion));
        let rows_move = edit.new_end.row != edit.end.row;
        for set in self.core.anchor_sets.values_mut() {
            let start_idx = set.partition_point(|tp| tp.pos < edit.start);
            for tp in &mut set[start_idx..] {
                if !rows_move && tp.pos.row > edit.end.row {
                    break;
                }
                if transport_in_place(edit, &mut tp.pos) {
                    tp.deleted = true;
                }
            }
        }
        let bid = self.core.buffer_id();
        let insert = !host && matches!(self.core.mode, Mode::Insert | Mode::Replace);
        let tick = self.core.buffer().changedtick;
        if !self.core.moves_folds_by_entries
            && let Some(state) = self.core.window_mut().folds.get_mut(&bid)
        {
            if !state.forest.is_empty() {
                let next = folds::transport_folds(
                    &state.forest,
                    edit,
                    TransportOptions {
                        split: motion == MarkMotion::Split,
                        joining: matches!(motion, MarkMotion::Text | MarkMotion::Chars),
                        deleted_rows: match motion {
                            MarkMotion::DeletedRows(r) if r.bottom >= 0 => Some(RowRange {
                                start: r.top,
                                end: r.bottom as usize,
                            }),
                            _ => None,
                        },
                        insert,
                    },
                );
                if !next.same_as(&state.forest) {
                    state.reshaped = Some(tick);
                    state.forest = next;
                }
            }
            if tick > 0 && state.moved == Some(tick - 1) {
                state.moved = Some(tick);
            }
        }
        self.host.transported(&mut self.core, edit, bid);
    }

    pub(crate) fn move_marks(&mut self, mut move_mark: impl FnMut(&mut Pos) -> bool) {
        self.visit_marks(|_, pos| move_mark(pos));
    }

    /// Calls `visit` with every position that follows the text of the current buffer, and the slot it lives in.
    pub(crate) fn visit_marks(&mut self, mut move_mark: impl FnMut(MarkSlot, &mut Pos) -> bool) {
        let bid = self.core.buffer_id();
        let mut jump_mark_deleted = false;
        let mut to_remove = Vec::new();
        {
            let buf = self.core.buffer_mut();
            for (&name, pos) in &mut buf.marks {
                if name == '[' || name == ']' {
                    continue;
                }
                let deleted = move_mark(MarkSlot::Named(name), pos);
                if deleted && is_forgotten_mark(name) {
                    to_remove.push(name);
                }
                if deleted && name == '\'' {
                    jump_mark_deleted = true;
                }
            }
            for name in to_remove {
                buf.marks.remove(&name);
            }
            for (index, pos) in buf.changes.iter_mut().enumerate() {
                move_mark(MarkSlot::Change(index), pos);
            }
            if let Some(lv) = buf.last_visual.as_mut() {
                move_mark(MarkSlot::LastVisualAnchor, &mut lv.anchor);
                move_mark(MarkSlot::LastVisualCursor, &mut lv.cursor);
            }
        }
        if let Some(replaced) = self.core.replaced_jump_mark.as_mut()
            && replaced.buffer_id == bid
        {
            if jump_mark_deleted {
                replaced.jump_mark_deleted = true;
            }
            if move_mark(MarkSlot::ReplacedJump, &mut replaced.pos) {
                self.core.replaced_jump_mark = None;
            }
        }
        for (&name, mark) in &mut self.core.global_marks {
            if mark.buffer_id == bid {
                move_mark(MarkSlot::Global(name), &mut mark.pos);
            }
        }
        for (index, jump) in self.core.jumps.iter_mut().enumerate() {
            if jump.buffer_id == bid {
                move_mark(MarkSlot::Jump(index), &mut jump.pos);
            }
        }
    }
}

fn compute_saved_entries(
    node: &mut HistoryNode<UndoMarks>,
    undo: bool,
    line_count: usize,
) -> Option<Vec<UndoEntry>> {
    if node.saves.as_ref().is_none_or(Vec::is_empty) {
        return None;
    }
    let saves = node.saves.as_ref()?;
    if undo {
        let sizes: Vec<usize> = (0..saves.len())
            .map(|i| {
                let save = saves[i];
                let next_count = saves.get(i + 1).map_or(line_count, |s| s.line_count);
                (save.size as isize + next_count as isize - save.line_count as isize).max(0)
                    as usize
            })
            .collect();
        node.saved_sizes = Some(sizes);
    }
    let saves = node.saves.as_ref()?;
    let sizes = node.saved_sizes.as_ref()?;
    let mut entries: Vec<UndoEntry> = saves
        .iter()
        .enumerate()
        .map(|(i, save)| {
            if undo {
                UndoEntry {
                    top: save.top,
                    old_size: sizes[i],
                    new_size: save.size,
                }
            } else {
                UndoEntry {
                    top: save.top,
                    old_size: save.size,
                    new_size: sizes[i],
                }
            }
        })
        .collect();
    if undo {
        entries.reverse();
    }
    Some(entries)
}

/// The `size` rows from `top`, fewer when the text ends first and none when it ends before `top`.
fn rows_at(lines: &[String], top: usize, size: usize) -> Vec<String> {
    let start = top.min(lines.len());
    lines[start..(top + size).min(lines.len())].to_vec()
}
