use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};

use crate::algebra::folds::RowRange;
use crate::algebra::folds::{self, Forest};
use crate::algebra::gap_buffer::GapBuffer;
use crate::algebra::regions::{protected_start, region_at};
use crate::algebra::view::{self, RowLayout, ViewOptions, ViewText};
use crate::doc::Doc;
use crate::engine::{
    BufferId, CursorShape, EditedRowEntry, EngineCore, FoldState, Host, IndentCacheEntry, MapMode,
    Mode, Rect, Region, RowSpan, TallMarked, VimEngine, Virtcol, WhichKey, WhichKeyEntry, WindowId,
    WindowView, describe_rhs, display_key, group_key,
};
use crate::guicursor::{CursorMode, CursorStyle, cursor_style};
use crate::hints::OPERATOR_HINTS;
use crate::keymap::{Keymap, MapModes, canonical_key, common_prefix};
use crate::keys::{Key, display_keys};
use crate::motions::last_col;
use crate::pos::Pos;
use crate::utf8::{char_at, char_len, slice_chars};

/// The rows whose folds an update built again.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Rebuilt {
    All,
    Rows(RowRange),
}

/// The rows whose one-line folds may not have their tall marks right after new folds are stored.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Recheck {
    All,
    None,
    Rows(RowRange),
}

impl<H: Host> VimEngine<H> {
    /// The screen column vertical motions aim for: where the cursor was last put, except by a vertical motion or a
    /// scroll, and the last column of a tab the cursor is on in Normal mode.
    pub fn want_col(&mut self) -> usize {
        let wid = self.core.focused_window;
        if self.core.window_by_id(wid).curswant_stale {
            let computed = self
                .cached_virtcol(wid, None)
                .unwrap_or_else(|| self.cursor_virtcol(wid, false));
            let w = self.core.window_by_id_mut(wid);
            w.want_col = computed;
            w.curswant_stale = false;
        }
        self.core.window_by_id(wid).want_col
    }

    /// The cursor's screen column as `getvcol()` gives it: at a tab's end, except in Visual mode at or before the start
    /// of the selection. With `in_fold`, as `curs_columns()` gives it when it redraws, which puts the cursor of a closed
    /// fold in the window's first column.
    pub(crate) fn cursor_virtcol(&mut self, wid: WindowId, in_fold: bool) -> usize {
        if in_fold
            && self.core.options.bool("foldenable")
            && folds::closed_at(
                &self.folds_of_window(wid),
                self.core.window_by_id(wid).cursor.row,
            )
            .is_some()
        {
            return self.core.window_by_id(wid).leftcol;
        }
        let Pos { row, col } = self.core.window_by_id(wid).cursor;
        let bid = self.core.window_by_id(wid).buffer_id;
        let line = self
            .core
            .buffer_by_id(bid)
            .doc
            .lines()
            .get(row)
            .map_or("", String::as_str);
        let layout = self.line_layout_in(wid, row, line);
        if self.cursor_at_tab_end(wid) {
            view::window_column_end(line, col, &layout)
        } else {
            view::window_column(line, col, &layout)
        }
    }

    /// Whether `getvcol()` puts the cursor on the last cell of the tab under it rather than the first.
    pub(crate) fn cursor_at_tab_end(&self, wid: WindowId) -> bool {
        let w = self.core.window_by_id(wid);
        let Pos { row, col } = w.cursor;
        let visual = (wid == self.core.focused_window)
            .then_some(self.core.visual.as_ref())
            .flatten();
        char_at(
            self.core
                .buffer_by_id(w.buffer_id)
                .doc
                .lines()
                .get(row)
                .map_or("", String::as_str),
            col,
        ) == Some('\t')
            && self.core.mode == Mode::Normal
            && !self.core.options.bool("list")
            && visual.is_none_or(|v| w.cursor > v.anchor)
    }

    /// `w_virtcol` while it is valid: the cursor has not moved, nor its text or the folds changed, since the last redraw.
    pub(crate) fn cached_virtcol(&mut self, wid: WindowId, at: Option<Pos>) -> Option<usize> {
        let w = self.core.window_by_id(wid);
        let cached = w.virtcol.as_ref()?;
        let at = at.unwrap_or(w.cursor);
        let tick = self.core.buffer_by_id(w.buffer_id).changedtick;
        if cached.pos != at || cached.tick != tick || cached.mode != self.core.mode {
            return None;
        }
        let (value, forest) = (cached.value, cached.forest.clone());
        self.folds_of_window(wid).same_as(&forest).then_some(value)
    }

    /// Works out `w_virtcol` as Vim's redraw after each command does, which keeps it until the cursor moves.
    pub(crate) fn redraw_virtcol(&mut self) {
        let wid = self.core.focused_window;
        if self.cached_virtcol(wid, None).is_some() {
            return;
        }
        let w = self.core.window_by_id(wid);
        let pos = w.cursor;
        let tick = self.core.buffer_by_id(w.buffer_id).changedtick;
        let forest = self.folds_of_window(wid);
        let value = self.cursor_virtcol(wid, true);
        let mode = self.core.mode;
        self.core.window_by_id_mut(wid).virtcol = Some(Virtcol {
            pos,
            tick,
            forest,
            mode,
            value,
        });
    }

    pub fn sync_want_col(&mut self) {
        self.core.window_mut().curswant_stale = true;
    }

    pub fn set_want_col(&mut self, col: usize) {
        let w = self.core.window_mut();
        w.want_col = col;
        w.curswant_stale = false;
    }

    pub fn coladvance_to_want(&mut self, want: Option<usize>) {
        let want = want.unwrap_or_else(|| self.want_col());
        let row = self.core.cursor().row;
        self.set_want_col(want);
        let col = self.want_col_at(row);
        self.core.set_cursor(Pos::new(row, col));
        self.set_want_col(want);
    }

    /// How the window `wid` lays out row `row` when it shows `line`.
    pub(crate) fn line_layout_in(
        &self,
        wid: WindowId,
        row: usize,
        line: &str,
    ) -> view::LineOptions {
        self.with_view_options(wid, |options| view::line_options(options, row, line))
    }

    /// How the focused window lays out row `row` when it shows `line`.
    pub(crate) fn line_layout(&self, row: usize, line: &str) -> view::LineOptions {
        self.line_layout_in(self.core.focused_window, row, line)
    }

    /// The screen column where character `col` of `line`, shown in row `row`, starts, as Vim's `getvcol()`: with
    /// 'wrap' it counts the columns the window adds before a double-width character at a screen line's end and after
    /// a 'linebreak' break.
    pub(crate) fn vcol_in(&self, row: usize, line: &str, col: usize) -> usize {
        view::window_column(line, col, &self.line_layout(row, line))
    }

    /// The last screen column the character at `col` of `line`, shown in row `row`, covers.
    pub(crate) fn last_vcol_in(&self, row: usize, line: &str, col: usize) -> usize {
        view::window_column_end(line, col, &self.line_layout(row, line))
    }

    /// The character column of `line`, shown in row `row`, at screen column `target`.
    pub(crate) fn col_at_in(&self, row: usize, line: &str, target: usize) -> usize {
        view::window_column_at(line, target, &self.line_layout(row, line))
    }

    /// The column on `line`, shown in row `row`, that vertical motions land on: the character covering the wanted
    /// screen column, or the last one.
    pub(crate) fn want_col_in(&mut self, row: usize, line: &str) -> usize {
        let want = self.want_col();
        self.col_at_in(row, line, want).min(last_col(line))
    }

    pub(crate) fn want_col_at(&mut self, row: usize) -> usize {
        let want = self.want_col();
        let line = &self.core.lines()[row];
        self.col_at_in(row, line, want).min(last_col(line))
    }

    /// Runs `work`, then puts back the column vertical motions aim for, as Ex commands that move the cursor do.
    pub fn keeping_want_col<R>(&mut self, work: impl FnOnce(&mut Self) -> R) -> R {
        let w = self.core.window();
        let want = w.want_col;
        let stale = w.curswant_stale;
        let res = work(self);
        let w = self.core.window_mut();
        w.want_col = want;
        w.curswant_stale = stale;
        res
    }

    /// Keeps the column vertical motions aim for after a move that, like `j` or a scroll, does not change it.
    pub(crate) fn keep_want_col(&mut self) {
        self.core.window_mut().curswant_stale = false;
    }

    /// Which rows changed since the buffer's `changedtick` was `tick`: every row but the first `first` and the last
    /// `below`, which are as they were then. `None` after more changes than the engine remembers, when the host reads
    /// the whole text again.
    pub fn rows_changed_since(&self, tick: u64) -> Option<(usize, usize)> {
        let bid = self.core.buffer_id();
        let (first, below) = self.core.rows_edited_since(bid, tick)?;
        let count = self.core.lines().len();
        let first = first.min(count);
        Some((first, below.min(count - first)))
    }

    pub fn set_size(&mut self, width: usize, height: usize) {
        if width == 0 || height == 0 {
            return;
        }
        if self.core.size.width == width && self.core.size.height == height {
            return;
        }
        self.core.size.width = width;
        self.core.size.height = height;
        self.core.window_mut().top_valid = None;
        self.scroll_to_cursor();
        self.bump();
    }

    pub fn sync_cursor(&mut self, pos: Pos) {
        if pos == self.core.cursor() {
            return;
        }
        self.core.set_cursor(pos);
        self.clamp_cursor();
        self.sync_want_col();
        self.bump();
    }

    pub fn window_rect(&self, window_id: WindowId) -> Rect {
        self.host.window_rect(&self.core, window_id)
    }

    pub fn gutter_width(&self, buffer_id: BufferId) -> usize {
        self.host.gutter_width(&self.core, buffer_id)
    }

    pub fn sign_width(&self, buffer_id: BufferId) -> usize {
        self.host.sign_width(&self.core, buffer_id)
    }

    pub fn fold_column_width(&self, buffer_id: BufferId) -> usize {
        self.host.fold_column_width(&self.core, buffer_id)
    }

    pub fn window_text_height(&self, window_id: WindowId) -> usize {
        self.host.window_text_height(&self.core, window_id)
    }

    pub fn window_text_width(&self, window_id: WindowId) -> usize {
        let bid = self.core.window_by_id(window_id).buffer_id;
        let rect = self.window_rect(window_id);
        rect.width
            .saturating_sub(self.gutter_width(bid))
            .saturating_sub(self.fold_column_width(bid))
            .max(1)
    }

    pub fn view_height(&self) -> usize {
        self.window_text_height(self.core.focused_window)
    }

    /// Runs `work` with the view options of `window_id`, which lay out each row as the host says.
    pub fn with_view_options<R>(
        &self,
        window_id: WindowId,
        work: impl FnOnce(ViewOptions<'_>) -> R,
    ) -> R {
        let width = self.window_text_width(window_id);
        let bid = self.core.window_by_id(window_id).buffer_id;
        let needs_layout = self.host.has_custom_row_layout()
            || self.core.options.bool("breakindent")
            || !self.core.buffer_by_id(bid).regions.is_empty();
        let mut options = ViewOptions::new(
            width,
            self.core.options.bool("wrap"),
            self.core.tabstop(),
            self.core.options.bool("linebreak"),
        );
        if needs_layout {
            let layout = |row: usize, line: &str| {
                self.host
                    .row_layout(&self.core, window_id, row, line, width)
            };
            options.layout = Some(&layout);
            work(options)
        } else {
            work(options)
        }
    }

    pub(crate) fn fold_state_mut(&mut self, window_id: WindowId) -> &mut FoldState {
        let bid = self.core.window_by_id(window_id).buffer_id;
        self.core
            .window_by_id_mut(window_id)
            .folds
            .entry(bid)
            .or_default()
    }

    pub fn folds_of(&mut self) -> Forest {
        let wid = self.core.focused_window;
        self.folds_of_window(wid)
    }

    /// The folds of a window as the engine stores them, brought up to date with its buffer.
    pub fn folds_of_window(&mut self, window_id: WindowId) -> Forest {
        let method = self.core.options.str("foldmethod");
        if method != "indent" && method != "marker" {
            let w = self.core.window_by_id(window_id);
            if w.folds
                .get(&w.buffer_id)
                .is_none_or(|s| s.forest.is_empty())
            {
                return folds::empty_forest();
            }
        }
        let rebuilt = self.update_folds(window_id);
        self.mark_tall_folds(window_id, rebuilt)
    }

    pub(crate) fn folds_in_effect(&mut self) -> Forest {
        self.folds_in_effect_window(self.core.focused_window)
    }

    pub(crate) fn folds_in_effect_window(&mut self, window_id: WindowId) -> Forest {
        if self.core.options.bool("foldenable") {
            self.folds_of_window(window_id)
        } else {
            folds::empty_forest()
        }
    }

    /// Stores new folds for the focused window, which lets it scroll to the cursor again, as Vim's
    /// `changed_window_setting()`.
    pub(crate) fn set_folds(&mut self, forest: Forest) {
        let wid = self.core.focused_window;
        self.set_folds_window(wid, forest, Recheck::All);
    }

    /// Stores new folds for a window. `recheck` is the rows whose one-line folds may not have their tall marks right:
    /// all of them, or none when the folds came from the window's own folds and kept their rows.
    pub(crate) fn set_folds_window(
        &mut self,
        window_id: WindowId,
        forest: Forest,
        recheck: Recheck,
    ) {
        let state = self.fold_state_mut(window_id);
        state.forest = forest;
        state.settled_at = None;
        if recheck == Recheck::All {
            state.marked = None;
        }
        self.core.window_by_id_mut(window_id).top_valid = None;
        if let Recheck::Rows(range) = recheck {
            self.mark_fold_rows(window_id, range.start, range.end);
        }
    }

    /// What makes a one-line fold of a window tall.
    fn tall_view(&self, window_id: WindowId) -> (usize, usize) {
        (
            self.core.tabstop(),
            self.window_text_width(window_id)
                .saturating_sub(usize::from(self.core.options.bool("list"))),
        )
    }

    /// Marks again the one-line folds on rows `from` to `to` of a window, after the folds there changed.
    pub(crate) fn mark_fold_rows(&mut self, window_id: WindowId, from: usize, to: usize) {
        let Some(marked) = self.fold_state_mut(window_id).marked else {
            return;
        };
        let forest = self.fold_state_mut(window_id).forest.clone();
        let next = self.mark_wide_rows(window_id, &forest, from, to, marked.width);
        self.fold_state_mut(window_id).forest = next;
    }

    fn mark_wide_rows(
        &self,
        window_id: WindowId,
        forest: &Forest,
        from: usize,
        to: usize,
        width: usize,
    ) -> Forest {
        let bid = self.core.window_by_id(window_id).buffer_id;
        let lines = self.core.buffer_by_id(bid).doc.lines();
        let is_wide = |row: usize| {
            let line = lines.get(row).map_or("", String::as_str);
            !line.is_empty() && {
                let layout = self.line_layout_in(window_id, row, line);
                view::window_column(line, char_len(line), &layout) > width
            }
        };
        folds::mark_tall(forest, from, to, &is_wide)
    }

    /// Marks the one-line folds whose line is wider than the window, wrapped or not, since Vim does not count those as
    /// small (`checkSmall()`). Only the folds on `rebuilt` and on rows edited since the last marking are looked at again
    /// when the view is the same.
    fn mark_tall_folds(&mut self, window_id: WindowId, rebuilt: Option<Rebuilt>) -> Forest {
        let forest = self.fold_state_mut(window_id).forest.clone();
        if forest.is_empty() {
            return forest;
        }
        let bid = self.core.window_by_id(window_id).buffer_id;
        let tick = self.core.buffer_by_id(bid).changedtick;
        let (tabstop, width) = self.tall_view(window_id);
        let marked = self.fold_state_mut(window_id).marked;
        let same_view = marked.filter(|m| m.tabstop == tabstop && m.width == width);
        if same_view.is_some_and(|m| m.tick == tick) && rebuilt.is_none() {
            return forest;
        }
        let line_count = self.core.buffer_by_id(bid).doc.lines().len();
        let mut rows = Some((0, line_count));
        let reshaped = self.fold_state_mut(window_id).reshaped;
        if let Some(seen) = same_view
            && rebuilt != Some(Rebuilt::All)
            && reshaped.is_none_or(|r| r <= seen.tick)
        {
            let edited = if seen.tick == tick {
                Some((usize::MAX, usize::MAX))
            } else {
                self.core.rows_edited_since(bid, seen.tick)
            };
            if let Some((first, below)) = edited {
                rows = (first != usize::MAX)
                    .then(|| (first.saturating_sub(1), line_count.saturating_sub(below)));
                if let Some(Rebuilt::Rows(range)) = rebuilt {
                    rows = Some(rows.map_or((range.start, range.end), |(start, end)| {
                        (start.min(range.start), end.max(range.end))
                    }));
                }
            }
        }
        let marked_forest = match rows {
            Some((start, end)) => self.mark_wide_rows(window_id, &forest, start, end, width),
            None => forest,
        };
        let state = self.fold_state_mut(window_id);
        state.forest = marked_forest.clone();
        state.marked = Some(TallMarked {
            tick,
            tabstop,
            width,
        });
        marked_forest
    }

    /// Brings the folds of a window up to date with its buffer's text and 'foldlevel', and gives the rows whose folds
    /// were built again.
    fn update_folds(&mut self, window_id: WindowId) -> Option<Rebuilt> {
        let is_indent = self.core.options.str("foldmethod") == "indent";
        let is_marker = !is_indent && self.core.options.str("foldmethod") == "marker";
        let level = self.core.options.usize_opt("foldlevel");
        if !is_indent && !is_marker {
            let state = self.fold_state_mut(window_id);
            if state.settled_at != Some(level) {
                state.forest = folds::settle(&state.forest, level);
                state.settled_at = Some(level);
            }
            return None;
        }
        let bid = self.core.window_by_id(window_id).buffer_id;
        let tick = self.core.buffer_by_id(bid).changedtick;
        if self.fold_state_mut(window_id).tick == Some(tick) {
            let state = self.fold_state_mut(window_id);
            if state.derived_at != Some(level) {
                state.forest = folds::settle(&state.forest, level);
                state.derived_at = Some(level);
            }
            return None;
        }
        let mut rebuilt = None;
        if is_indent {
            let unchanged_since = self.core.update_indent_levels(bid);
            let (state_tick, moved, reshaped) = {
                let state = self.fold_state_mut(window_id);
                (state.tick, state.moved, state.reshaped)
            };
            let stale = reshaped.is_some_and(|r| state_tick.is_some_and(|t| r > t));
            if state_tick.is_none_or(|t| t < unchanged_since) || stale {
                let edited = state_tick
                    .filter(|_| moved == Some(tick))
                    .and_then(|t| self.core.rows_edited_since(bid, t));
                let core = &mut self.core;
                let levels = &core.indent_cache[&bid].levels;
                let fold_state = core
                    .windows
                    .get_mut(&window_id)
                    .and_then(|w| w.folds.get_mut(&bid))
                    .expect("fold state exists");
                if let Some((first, below)) = edited {
                    let end = levels.len() - below;
                    let update =
                        folds::update_indent_folds(&fold_state.forest, levels, first, end, level);
                    fold_state.forest = update.forest;
                    rebuilt = update.rebuilt.map(Rebuilt::Rows);
                } else {
                    let computed = folds::folds_from_indent_levels(levels, level);
                    fold_state.forest = if state_tick.is_none() {
                        computed
                    } else {
                        folds::keep_state(&computed, &fold_state.forest, Some(level), None)
                    };
                    rebuilt = Some(Rebuilt::All);
                }
            }
        } else {
            let marker = self.core.options.str("foldmarker").to_owned();
            let state_tick = self.fold_state_mut(window_id).tick;
            let moved = self.fold_state_mut(window_id).moved;
            let edited = state_tick
                .filter(|_| moved == Some(tick))
                .and_then(|t| self.core.rows_edited_since(bid, t));
            let lines = self.core.buffer_by_id(bid).doc.lines();
            let computed = folds::marker_folds(lines, &marker, level);
            let bottom = edited.map(|(_, below)| lines.len().saturating_sub(below + 1));
            let state = self.fold_state_mut(window_id);
            state.forest = if state_tick.is_none() {
                computed
            } else {
                folds::keep_state(&computed, &state.forest, Some(level), bottom)
            };
            rebuilt = Some(Rebuilt::All);
        }
        let state = self.fold_state_mut(window_id);
        state.tick = Some(tick);
        state.moved = Some(tick);
        if state.derived_at.is_some_and(|d| d != level) {
            state.forest = folds::settle(&state.forest, level);
        }
        state.derived_at = Some(level);
        rebuilt
    }

    pub fn window_views(&mut self) -> Vec<WindowView> {
        let ids = self.host.window_ids(&self.core);
        let focused = self.core.focused_window;
        ids.into_iter()
            .map(|wid| self.window_view(wid, wid == focused, None))
            .collect()
    }

    pub fn window_view(
        &mut self,
        window_id: WindowId,
        current: bool,
        rect: Option<Rect>,
    ) -> WindowView {
        let rect = rect.unwrap_or_else(|| self.window_rect(window_id));
        let folds = self.folds_in_effect_window(window_id);
        let height = self.window_text_height(window_id);
        let win = self.core.window_by_id(window_id);
        let bid = win.buffer_id;
        let (top, skip) = (win.top, win.skip);
        let text = ViewText {
            lines: self.core.buffer_by_id(bid).doc.lines(),
            folds: &folds,
        };
        let (screen, text_width) = self.with_view_options(window_id, |options| {
            (
                view::screen_lines(text, top, height, options, skip),
                options.width,
            )
        });
        WindowView {
            window_id,
            buffer_id: bid,
            current,
            rect,
            gutter: self.gutter_width(bid),
            signs: self.sign_width(bid),
            fold_column: self.fold_column_width(bid),
            text_width,
            lines: screen,
            folds,
        }
    }

    /// The screen cell showing buffer position `pos` in the focused window, or `None` when it is off screen.
    pub fn screen_position(&mut self, pos: Pos) -> Option<(usize, usize)> {
        self.screen_position_in(pos, self.core.focused_window)
    }

    pub fn screen_position_in(&mut self, pos: Pos, window_id: WindowId) -> Option<(usize, usize)> {
        self.cell_of(pos, window_id, false)
    }

    /// The screen cell the cursor shows in, or `None` when it is off screen. Outside Insert mode Vim shows the cursor
    /// on the last cell of a tab, which stays on screen when the window has scrolled past the tab's first cell.
    pub fn cursor_screen_position(&mut self) -> Option<(usize, usize)> {
        let wid = self.core.focused_window;
        let last_cell = self.cursor_at_tab_end(wid);
        self.cell_of(self.core.cursor(), wid, last_cell)
    }

    fn cell_of(
        &mut self,
        pos: Pos,
        window_id: WindowId,
        last_cell: bool,
    ) -> Option<(usize, usize)> {
        let rect = self.window_rect(window_id);
        let folds = self.folds_in_effect_window(window_id);
        let height = self.window_text_height(window_id);
        let win = self.core.window_by_id(window_id);
        let bid = win.buffer_id;
        let (top, skip, leftcol) = (win.top, win.skip, win.leftcol);
        let lines_ref = self.core.buffer_by_id(bid).doc.lines();
        let text = ViewText {
            lines: lines_ref,
            folds: &folds,
        };
        let left = rect.x + self.gutter_width(bid) + self.fold_column_width(bid);
        self.with_view_options(window_id, |options| {
            let screen = view::screen_lines(text, top, height, options, skip);
            let unit = view::unit_start(text, pos.row);
            if options.wrap {
                let source = lines_ref.get(unit).map_or("", String::as_str);
                let layout = view::line_options(options, unit, source);
                let width = layout.width;
                let cell = if last_cell {
                    view::window_column_end(source, pos.col, &layout)
                } else {
                    view::window_column(source, pos.col, &layout)
                };
                for (i, line) in screen.iter().enumerate() {
                    if line.row() != unit {
                        continue;
                    }
                    match *line {
                        view::ScreenLine::Fold { .. } => return Some((left, rect.y + i)),
                        view::ScreenLine::Text { line: index, .. } => {
                            let row_start = index * width;
                            let last = screen.get(i + 1).is_none_or(|n| n.row() != unit);
                            if cell >= row_start && (cell < row_start + width || last) {
                                let x = (left + cell - row_start).min(left + width - 1);
                                return Some((x, rect.y + i));
                            }
                        }
                    }
                }
                return None;
            }
            for (i, line) in screen.iter().enumerate() {
                if line.row() != unit {
                    continue;
                }
                match *line {
                    view::ScreenLine::Fold { .. } => return Some((left, rect.y + i)),
                    view::ScreenLine::Text {
                        row, start, end, ..
                    } => {
                        let last = screen.get(i + 1).is_none_or(|n| n.row() != row);
                        if pos.col >= start && (pos.col < end || last) {
                            let source = &lines_ref[row];
                            let cell = if last_cell {
                                (view::display_column(source, pos.col + 1, options.tabstop))
                                    .saturating_sub(1)
                            } else {
                                view::display_column(source, pos.col, options.tabstop)
                            };
                            let column = cell as isize
                                - view::display_column(source, start, options.tabstop) as isize;
                            let x = left as isize + column - leftcol as isize;
                            if x < left as isize || x as usize >= rect.x + rect.width {
                                return None;
                            }
                            return Some((x as usize, rect.y + i));
                        }
                    }
                }
            }
            None
        })
    }

    pub fn position_at(&mut self, x: usize, y: usize) -> Option<(WindowId, Option<Pos>)> {
        let views = self.window_views();
        for v in views {
            let rect = v.rect;
            if x < rect.x || x >= rect.x + rect.width || y < rect.y || y >= rect.y + rect.height {
                continue;
            }
            let Some(&line) = v.lines.get(y - rect.y) else {
                return Some((v.window_id, None));
            };
            match line {
                view::ScreenLine::Fold { row, .. } => {
                    return Some((v.window_id, Some(Pos::new(row, 0))));
                }
                view::ScreenLine::Text {
                    row,
                    start,
                    end,
                    line: index,
                    ..
                } => {
                    let source = &self.core.buffer_by_id(v.buffer_id).doc.lines()[row];
                    let source_len = char_len(source);
                    let leftcol = self.core.window_by_id(v.window_id).leftcol;
                    let col = self.with_view_options(v.window_id, |options| {
                        let layout = view::line_options(options, row, source);
                        let offset = if options.wrap {
                            index * layout.width
                        } else {
                            leftcol
                        };
                        let target = x.saturating_sub(rect.x + v.gutter + v.fold_column);
                        view::window_column_at(source, offset + target, &layout)
                    });
                    let max_col = start.max(end.saturating_sub(usize::from(end == source_len)));
                    return Some((v.window_id, Some(Pos::new(row, col.min(max_col)))));
                }
            }
        }
        None
    }

    pub fn click(&mut self, x: usize, y: usize) {
        let Some((wid, pos)) = self.position_at(x, y) else {
            return;
        };
        if self.host.is_prompting(&self.core) {
            return;
        }
        if wid != self.core.focused_window {
            self.host.focus_window(&mut self.core, wid);
        }
        if let Some(p) = pos {
            self.exit_visual();
            self.sync_cursor(p);
        }
        self.bump();
    }

    pub fn scroll_at(&mut self, x: usize, y: usize, lines: isize) {
        if self.position_at(x, y).is_none() {
            return;
        }
        self.scroll_lines(lines);
        self.bump();
    }

    pub fn focus_window(&mut self, window_id: WindowId) {
        self.host.focus_window(&mut self.core, window_id);
    }

    pub fn show_completion(&mut self, start: Pos, items: Vec<String>) {
        let prefix = slice_chars(
            &self.core.lines()[start.row],
            start.col,
            self.core.cursor().col,
        )
        .to_owned();
        self.core.completion = Some(crate::engine::Completion {
            start,
            prefix,
            items,
            index: -1,
        });
        let _ = self.cycle_completion(1);
    }

    pub fn jump_to(&mut self, pos: Pos) {
        self.push_jump(None);
        let row = pos.row.min(self.core.lines().len().saturating_sub(1));
        let col = pos.col.min(last_col(&self.core.lines()[row]));
        self.core.set_cursor(Pos::new(row, col));
        self.check_jump_mark();
        self.sync_want_col();
        self.reveal_cursor("jump");
    }

    pub fn mode_label(&self) -> &'static str {
        if self.core.cmdline.is_some() {
            return "COMMAND";
        }
        if self.core.ctrl_o != crate::engine::CtrlO::Off {
            return "(INSERT)";
        }
        if let Some(v) = &self.core.visual {
            return match v.kind {
                crate::engine::VisualKind::Char => "VISUAL",
                crate::engine::VisualKind::Line => "V-LINE",
                crate::engine::VisualKind::ScreenLine => "V-SCREEN LINE",
                crate::engine::VisualKind::Block => "V-BLOCK",
            };
        }
        match self.core.mode {
            Mode::Insert => "INSERT",
            Mode::Replace => "REPLACE",
            Mode::Normal | Mode::Terminal => {
                if !self.core.pending_keys.is_empty() && self.core.operator_pending() {
                    "O-PENDING"
                } else {
                    "NORMAL"
                }
            }
        }
    }

    pub fn pending_display(&self) -> String {
        if let Some(code) = &self.core.insert_code {
            return format!("^V{}", code.shown);
        }
        if let Some(pending) = self.core.insert_pending {
            let mut s = display_keys(&[pending.key()]);
            if let Some(first) = self.core.digraph_first {
                s.push(first);
            }
            return s;
        }
        let mut keys = self.core.pending_keys.clone();
        if self.core.mapping_wait {
            keys.extend(self.core.typeahead.iter().map(|e| e.key.clone()));
        }
        display_keys(&keys)
    }

    /// The mode whose 'guicursor' entry gives the cursor its look.
    pub fn cursor_mode(&self) -> CursorMode {
        let may_insert = self.core.ctrl_o == crate::engine::CtrlO::Off;
        if self.core.cmdline.is_some() {
            CursorMode::Command
        } else if self.host.is_modal(&self.core) {
            CursorMode::Normal
        } else if self.core.mode == Mode::Terminal {
            CursorMode::Terminal
        } else if self.core.mode == Mode::Insert && may_insert {
            CursorMode::Insert
        } else if self.core.mode == Mode::Replace && may_insert {
            CursorMode::Replace
        } else if !self.core.pending_keys.is_empty() && self.core.operator_pending() {
            CursorMode::OperatorPending
        } else if self.core.visual.is_some() {
            CursorMode::Visual
        } else {
            CursorMode::Normal
        }
    }

    pub fn cursor_style(&self) -> CursorStyle {
        cursor_style(self.core.options.str("guicursor"), self.cursor_mode())
    }

    pub fn cursor_shape(&self) -> CursorShape {
        self.cursor_style().shape
    }

    pub fn selection_spans(&mut self) -> Vec<RowSpan> {
        let Some(region) = self.visual_region() else {
            return Vec::new();
        };
        self.region_spans(region)
    }

    pub fn region_spans(&self, region: Region) -> Vec<RowSpan> {
        let lines = self.core.lines();
        if let Region::Char { start, end, .. } = region {
            let mut spans = Vec::new();
            let last_row = end.row.min(lines.len().saturating_sub(1));
            for (row, line) in lines.iter().enumerate().take(last_row + 1).skip(start.row) {
                let s = if row == start.row { start.col } else { 0 };
                let e = if row == end.row {
                    end.col
                } else {
                    char_len(line) + 1
                };
                if e > s {
                    spans.push(RowSpan {
                        row,
                        start: s,
                        end: e,
                    });
                }
            }
            return spans;
        }
        self.block_segments(region)
            .into_iter()
            .map(|s| RowSpan {
                row: s.row,
                start: s.start,
                end: if region.kind() == crate::engine::VisualKind::Line {
                    s.end + 1
                } else {
                    s.end
                },
            })
            .collect()
    }

    pub fn which_key(&self) -> Option<WhichKey> {
        if !self.core.options.bool("whichkey")
            || self.core.cmdline.is_some()
            || self.host.is_modal(&self.core)
            || self.core.label_jump.is_some()
        {
            return None;
        }
        if self.core.mapping_wait {
            if self.core.typeahead.is_empty() {
                return None;
            }
        } else if self.core.pending_keys.is_empty() {
            return None;
        }
        let pending: Vec<Key> = if self.core.mapping_wait {
            self.core.typeahead.iter().map(|e| e.key.clone()).collect()
        } else {
            self.core.pending_keys.clone()
        };
        let mode = if self.core.mapping_wait {
            if self.core.visual.is_some() {
                MapMode::Visual
            } else if self.core.mode == Mode::Normal {
                MapMode::Normal
            } else {
                MapMode::Insert
            }
        } else if self.core.visual.is_some() {
            MapMode::Visual
        } else {
            MapMode::Normal
        };

        let mut entries: BTreeMap<String, WhichKeyEntry> = BTreeMap::new();
        let mut groups: HashMap<Key, usize> = HashMap::new();
        let modes = MapModes::only(mode.to_keymap());
        let global = self.core.keymap.borrow();
        let local = &self.core.buffer().keymap;
        let dedup = local.covers(modes);
        let mut seen: HashSet<Vec<&str>> = HashSet::new();
        let tables: &[&Keymap] = if dedup { &[local, &global] } else { &[&global] };
        let first_pending = canonical_key(pending[0].as_str());
        for mapping in tables.iter().flat_map(|t| t.mappings()) {
            if !mapping.modes.overlaps(modes)
                || mapping.lhs.len() <= pending.len()
                || canonical_key(mapping.lhs[0].as_str()) != first_pending
                || common_prefix(&mapping.lhs, &pending) < pending.len()
                || (dedup
                    && !seen.insert(
                        mapping
                            .lhs
                            .iter()
                            .map(|k| canonical_key(k.as_str()))
                            .collect(),
                    ))
            {
                continue;
            }
            let next = &mapping.lhs[pending.len()];
            if mapping.lhs.len() > pending.len() + 1 {
                *groups.entry(next.clone()).or_insert(0) += 1;
            } else {
                let dk = display_key(next);
                entries.entry(dk.clone()).or_insert_with(|| WhichKeyEntry {
                    key: dk,
                    label: mapping
                        .desc
                        .clone()
                        .unwrap_or_else(|| describe_rhs(&mapping.rhs)),
                    group: false,
                });
            }
        }
        for (next, count) in groups {
            let mut full_prefix = pending.clone();
            full_prefix.push(next.clone());
            let name = global.group_names[mode.to_keymap()].get(&group_key(&full_prefix));
            let dk = display_key(&next);
            let label = name
                .cloned()
                .unwrap_or_else(|| format!("{count} mapping{}", if count == 1 { "" } else { "s" }));
            let entry_key = dk.clone();
            entries.insert(
                entry_key,
                WhichKeyEntry {
                    key: dk,
                    label,
                    group: true,
                },
            );
        }

        let mut add = |key: String, label: String| {
            entries.entry(key.clone()).or_insert(WhichKeyEntry {
                key,
                label,
                group: false,
            });
        };

        let last: String = pending
            .iter()
            .filter(|k| !(k.as_str().len() == 1 && k.as_str().as_bytes()[0].is_ascii_digit()))
            .map(Key::as_str)
            .collect();
        if mode != MapMode::Insert {
            if let Some(hint_list) = self.core.hints.get(&last) {
                for (k, l) in hint_list {
                    add(k.clone(), l.clone());
                }
            } else if self.map_mode() == Some(MapMode::OperatorPending) {
                for &(k, l) in OPERATOR_HINTS {
                    add(k.to_owned(), l.to_owned());
                }
            } else if last == "\""
                || last.ends_with('@')
                || (last == "q" && self.core.recording.is_none())
            {
                for (name, val) in self.core.registers.entries() {
                    let preview: String = val
                        .text
                        .replace('\n', "\u{21b5}")
                        .chars()
                        .take(40)
                        .collect();
                    add(name.to_string(), preview);
                }
            } else if last.ends_with('\'') || last.ends_with('`') {
                let lines = self.core.lines();
                for (&name, &pos) in &self.core.buffer().marks {
                    if name.is_ascii_lowercase() {
                        let snippet: String = lines
                            .get(pos.row)
                            .map_or("", |l| l.trim())
                            .chars()
                            .take(36)
                            .collect();
                        add(name.to_string(), format!("{}: {snippet}", pos.row + 1));
                    }
                }
                for (&name, mark) in &self.core.global_marks {
                    let bname = self.host.buffer_name(&self.core, mark.buffer_id);
                    add(name.to_string(), format!("{} {bname}", mark.pos.row + 1));
                }
            }
        }
        if entries.is_empty() {
            return None;
        }
        Some(WhichKey {
            prefix: pending.iter().map(display_key).collect(),
            entries: entries.into_values().collect(),
        })
    }
}

impl EngineCore {
    /// How an editable region's rows hang under its label or prefix and wrap at its width, and how other rows hang
    /// under their indent with 'breakindent'.
    pub fn default_row_layout(
        &self,
        window_id: WindowId,
        row: usize,
        line: &str,
        width: usize,
    ) -> RowLayout {
        let tabstop = self.tabstop();
        let buffer = self.buffer_by_id(self.window_by_id(window_id).buffer_id);
        if let Some(region) = region_at(&buffer.regions, row)
            && !region.read_only
        {
            let lead = protected_start(region, row);
            return RowLayout {
                width: width.min(region.width.unwrap_or(width)),
                hang: view::display_column(lead, char_len(lead), tabstop),
                ..RowLayout::default()
            };
        }
        RowLayout {
            width,
            hang: if self.options.bool("breakindent") {
                view::break_indent(line, width, tabstop, 20)
            } else {
                0
            },
            ..RowLayout::default()
        }
    }

    pub(crate) fn note_edited_rows(
        &mut self,
        buffer_id: BufferId,
        first: usize,
        last: isize,
        count: usize,
    ) {
        let tick = self.buffer_by_id(buffer_id).changedtick;
        let edits = self.edited_rows.entry(buffer_id).or_default();
        if edits.len() == 64 {
            edits.pop_front();
        }
        edits.push_back(EditedRowEntry {
            tick,
            first,
            below: (count as isize - 1 - last).max(0) as usize,
        });
    }

    pub(crate) fn rows_edited_since(
        &self,
        buffer_id: BufferId,
        tick: u64,
    ) -> Option<(usize, usize)> {
        let cur_tick = self.buffer_by_id(buffer_id).changedtick;
        let no_edits = VecDeque::new();
        let edits = self.edited_rows.get(&buffer_id).unwrap_or(&no_edits);
        let missed = cur_tick.checked_sub(tick)? as usize;
        if missed > edits.len() {
            return None;
        }
        let mut first = usize::MAX;
        let mut below = usize::MAX;
        let start_idx = edits.len() - missed;
        for i in start_idx..edits.len() {
            let edit = edits[i];
            if edit.tick != cur_tick - (edits.len() - 1 - i) as u64 {
                return None;
            }
            first = first.min(edit.first);
            below = below.min(edit.below);
        }
        Some((first, below))
    }

    /// Brings the indent levels of a buffer up to date by looking again only at the rows that changed, and gives the
    /// earliest changedtick since which no row's level or the number of rows has changed.
    pub(crate) fn update_indent_levels(&mut self, buffer_id: BufferId) -> u64 {
        let shiftwidth = self.shiftwidth();
        let tabstop = self.tabstop();
        let tick = self.buffer_by_id(buffer_id).changedtick;
        let stale = self
            .indent_cache
            .get(&buffer_id)
            .is_none_or(|c| c.shiftwidth != shiftwidth || c.tabstop != tabstop);
        if stale {
            let levels = GapBuffer::new(&folds::indent_levels(
                self.buffers[&buffer_id].doc.lines(),
                shiftwidth,
                tabstop,
            ));
            self.indent_cache.insert(
                buffer_id,
                IndentCacheEntry {
                    levels,
                    shiftwidth,
                    tabstop,
                    tick,
                    unchanged_since: tick,
                },
            );
            return tick;
        }
        let cached_tick = self.indent_cache[&buffer_id].tick;
        if cached_tick == tick {
            return self.indent_cache[&buffer_id].unchanged_since;
        }
        let edited = self
            .rows_edited_since(buffer_id, cached_tick)
            .unwrap_or((0, 0));
        let lines = self.buffers[&buffer_id].doc.lines();
        let cached = self
            .indent_cache
            .get_mut(&buffer_id)
            .expect("indent cache exists");
        let before = cached.levels.len();
        let shortest = before.min(lines.len());
        let first = edited.0.min(shortest);
        let below = edited.1.min(shortest - first);
        let end = lines.len() - below;
        let mut changed = before != lines.len();
        if changed {
            cached
                .levels
                .splice(first, before - below - first, end - first);
        }
        for (row, line) in lines.iter().enumerate().take(end).skip(first) {
            let level = folds::indent_level(line, shiftwidth, tabstop);
            if changed || cached.levels.get(row) != Some(level) {
                cached.levels.set(row, level);
                changed = true;
            }
        }
        if changed {
            cached.unchanged_since = tick;
        }
        cached.tick = tick;
        cached.unchanged_since
    }
}
