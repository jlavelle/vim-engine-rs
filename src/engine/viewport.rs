use crate::algebra::folds;
use crate::algebra::view::{self, BottomScroll, BottomWindow, TopScroll, ViewOptions, ViewText};
use crate::engine::{Host, Mode, TopValid, VimEngine, VimError, VimResult};
use crate::motions::{first_non_blank, last_col};
use crate::pos::Pos;
use crate::utf8::char_len;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ScrollWhere {
    Top,
    Middle,
    Bottom,
}

/// How far an unbounded screen-row count reaches.
const NO_LIMIT: usize = isize::MAX as usize;

impl<H: Host> VimEngine<H> {
    /// Runs `work` over the focused window's text with its folds in effect, laid out as its options say.
    pub(crate) fn with_view<R>(
        &mut self,
        work: impl FnOnce(ViewText<'_>, ViewOptions<'_>) -> R,
    ) -> R {
        let wid = self.core.focused_window;
        let folds = self.folds_in_effect_window(wid);
        let text = ViewText {
            lines: self.core.lines(),
            folds: &folds,
        };
        self.with_view_options(wid, |options| work(text, options))
    }

    /// Scrolls so the last line sits on the window's bottom row, as a log that follows its output shows it, counting a
    /// closed fold as one row. A wrapped row that fits only in part at the top shows its last screen lines. When that
    /// would leave the cursor off screen, the window scrolls to the cursor instead.
    pub fn scroll_to_end(&mut self) {
        if self.core.mode == Mode::Terminal {
            return;
        }
        let height = self.view_height().max(1);
        let (top, skip) = self.with_view(|text, options| {
            let mut top = view::unit_start(text, text.lines.len().saturating_sub(1));
            let mut used = view::unit_height(text, top, options);
            let mut skip = used.saturating_sub(height);
            let mut row = view::previous_unit(text, top);
            while let Some(r) = row.filter(|_| used < height) {
                let rows = view::unit_height(text, r, options);
                skip = (used + rows).saturating_sub(height);
                used += rows;
                top = r;
                row = view::previous_unit(text, r);
            }
            (top, skip)
        });
        self.core.set_top(top);
        self.core.window_mut().skip = skip;
        if skip > 0 && self.cursor_on_screen() {
            let row = self.core.cursor().row;
            let tick = self.core.buffer().changedtick;
            self.core.window_mut().top_valid = Some(TopValid { row, top, tick });
        }
        self.scroll_to_cursor();
    }

    pub fn scroll_to_cursor(&mut self) {
        if self.core.mode == Mode::Terminal {
            return;
        }
        let height = self.view_height();
        let scrolloff = self.core.options.usize_opt("scrolloff");
        let cursor = self.core.cursor();
        let top = self.core.top();
        let tick = self.core.buffer().changedtick;
        let valid = self.core.window().top_valid;
        let wid = self.core.focused_window;
        let folds = self.folds_in_effect_window(wid);
        let skip = self.core.window().skip;
        let top_kept = valid.is_some_and(|v| v.row == cursor.row && v.top == top && v.tick == tick)
            && {
                let text = ViewText {
                    lines: self.core.lines(),
                    folds: &folds,
                };
                let row = self.with_view_options(wid, |options| {
                    view::screen_row_of(text, top, skip, cursor, options, height.max(1))
                });
                usize::try_from(row).is_ok_and(|r| r < height.max(1))
            };
        if !top_kept {
            self.core.window_mut().top_valid = None;
            let text = ViewText {
                lines: self.core.lines(),
                folds: &folds,
            };
            let next = self.with_view_options(wid, |options| {
                view::scroll_top(text, top, cursor.row, height, scrolloff, options)
            });
            self.core.set_top(next);
        }
        let top = self.core.top();
        if !top_kept || cursor.row == top {
            let skip = self.core.window().skip;
            let text = ViewText {
                lines: self.core.lines(),
                folds: &folds,
            };
            let next = self.with_view_options(wid, |options| {
                view::skip_for(text, top, cursor, height, skip, options)
            });
            self.core.window_mut().skip = next;
        }
        self.scroll_sideways_with_folds(&folds);
    }

    /// Whether the window shows the cursor's row.
    pub(crate) fn cursor_on_screen(&mut self) -> bool {
        let height = self.view_height().max(1);
        let (top, skip, cursor) = {
            let w = self.core.window();
            (w.top, w.skip, w.cursor)
        };
        let row = self.with_view(|text, options| {
            view::screen_row_of(text, top, skip, cursor, options, height)
        });
        usize::try_from(row).is_ok_and(|r| r < height)
    }

    fn scroll_sideways_with_folds(&mut self, folds: &folds::Forest) {
        let wid = self.core.focused_window;
        if self.core.options.bool("wrap") {
            self.core.window_mut().leftcol = 0;
            return;
        }
        let cursor = self.core.cursor();
        if folds::closed_at(folds, cursor.row).is_some() {
            return;
        }
        let width = self.window_text_width(wid);
        let tabstop = self.core.tabstop();
        let line = self.core.lines().get(cursor.row).map_or("", String::as_str);
        let start = view::display_column(line, cursor.col, tabstop);
        let end = start.max(view::display_column(line, cursor.col + 1, tabstop).saturating_sub(1))
            as isize;
        let start = start as isize;
        let side = self
            .core
            .options
            .usize_opt("sidescrolloff")
            .min(width.saturating_sub(1) / 2) as isize;
        let leftcol = self.core.window().leftcol as isize;
        let off_left = start - leftcol - side;
        let off_right = end - leftcol - (width as isize - side) + 1;
        if off_left >= 0 && off_right <= 0 {
            return;
        }
        let step = self.core.options.usize_opt("sidescroll") as isize;
        let diff = if off_left < 0 { -off_left } else { off_right };
        let half = (width / 2) as isize;
        let next = if step == 0 || diff >= half || off_right >= off_left {
            self.cursor_virtcol(wid, false) as isize - half
        } else if off_left < 0 {
            leftcol - diff.max(step)
        } else {
            leftcol + diff.max(step)
        };
        self.core.window_mut().leftcol = next.max(0) as usize;
    }

    /// `zt`, `zz` and `zb` and their forms that go to the first non-blank, as Vim's `scroll_cursor_top()`,
    /// `scroll_cursor_halfway()` and `scroll_cursor_bot()`: a count first moves the cursor to that line.
    pub(crate) fn scroll_cursor_to(
        &mut self,
        where_to: ScrollWhere,
        count: Option<usize>,
        to_first_non_blank: bool,
    ) {
        if let Some(c) = count.filter(|&c| c > 0)
            && c - 1 != self.core.cursor().row
        {
            self.push_jump(None);
            let _ = self.want_col();
            let target = (c - 1).min(self.core.lines().len() - 1);
            let col = self
                .core
                .cursor()
                .col
                .min(last_col(&self.core.lines()[target]));
            self.core.set_cursor(Pos::new(target, col));
            self.keep_want_col();
        }
        let height = self.view_height().max(1);
        let so = self.core.options.usize_opt("scrolloff");
        let row = self.core.cursor().row;
        if to_first_non_blank {
            let col = first_non_blank(&self.core.lines()[row]);
            self.core.set_cursor(Pos::new(row, col));
            self.sync_want_col();
        }
        let top = self.core.top();
        let next = match where_to {
            ScrollWhere::Middle => self.with_view(|text, options| {
                view::scroll_cursor_halfway(text, row, height, options, true, false)
            }),
            ScrollWhere::Top => self.with_view(|text, options| {
                let scroll = TopScroll {
                    top,
                    height,
                    so,
                    min_scroll: 0,
                    always: true,
                };
                view::scroll_cursor_top(text, row, &scroll, options)
            }),
            ScrollWhere::Bottom => {
                let window = self.bottom_at(row);
                self.with_view(|text, options| {
                    let scroll = BottomScroll {
                        height,
                        so,
                        min_scroll: 0,
                    };
                    view::scroll_cursor_bot(text, row, window, &scroll, options)
                })
            }
        };
        self.core.set_top(next);
        self.core.window_mut().skip = 0;
        self.clamp_cursor();
        self.keep_top();
    }

    /// The window for Vim's `zb` before it makes room for 'scrolloff': the rows that fit above and including the
    /// visible row holding `row`, `w_botline` just below it, and the screen lines left empty. The top row stays when even
    /// that row does not fit.
    fn bottom_at(&mut self, row: usize) -> BottomWindow {
        let height = self.view_height().max(1);
        let mut top = self.core.top();
        self.with_view(|text, options| {
            let botline = view::unit_end(text, row) + 1;
            let mut used = 0;
            let mut lnum = botline as isize - 1;
            while lnum >= 0 {
                let fold = folds::closed_at(text.folds, lnum as usize);
                let start = fold.map_or(lnum as usize, |f| f.start);
                let h = if fold.is_some() {
                    1
                } else {
                    view::unit_height(text, lnum as usize, options)
                };
                if used + h > height {
                    break;
                }
                top = start;
                used += h;
                lnum = start as isize - 1;
            }
            BottomWindow {
                top,
                botline,
                empty_rows: if used == 0 { 0 } else { height - used },
            }
        })
    }

    /// `CTRL-E` and `CTRL-Y`, as Vim's `scroll_redraw()`.
    pub(crate) fn scroll_lines(&mut self, delta: isize) {
        self.scroll_redraw(delta.signum(), delta.unsigned_abs(), false);
    }

    /// Whether the window has folds, closed or not, as Vim's `hasAnyFolding()`.
    pub(crate) fn has_any_folding(&mut self) -> bool {
        !self.folds_in_effect().is_empty()
    }

    /// The last row of the closed fold holding `row`, or `row`.
    pub(crate) fn fold_end(&mut self, row: usize) -> usize {
        folds::closed_at(&self.folds_in_effect(), row).map_or(row, |f| f.end)
    }

    /// The first row of the closed fold holding `row`, or `row`.
    pub(crate) fn fold_start(&mut self, row: usize) -> usize {
        folds::closed_at(&self.folds_in_effect(), row).map_or(row, |f| f.start)
    }

    /// Moves the cursor to `row` without changing the column vertical motions aim for, as Vim's changes of
    /// `w_cursor`.lnum.
    pub(crate) fn set_cursor_row(&mut self, row: usize, col: Option<usize>) {
        let _ = self.want_col();
        let col = col.unwrap_or_else(|| self.core.cursor().col);
        self.core.set_cursor(Pos::new(row, col));
        self.keep_want_col();
    }

    /// Puts the cursor on `row` at the column vertical motions aim for, as Vim's coladvance(curswant).
    pub(crate) fn cursor_to_row(&mut self, row: usize) {
        let col = self.want_col_at(row);
        self.core.set_cursor(Pos::new(row, col));
        self.keep_want_col();
    }

    /// Vim's `scrollup()` and `scrolldown()`: moves the window `count` lines down or up, a closed fold counting as one
    /// line, or screen lines with `smooth` and 'wrap'. A cursor the window leaves behind moves onto it.
    fn scroll_window(&mut self, direction: isize, count: usize, smooth: bool) {
        let has_folding = self.has_any_folding();
        let sms = smooth && self.core.options.bool("wrap");
        let height = self.view_height().max(1);
        let (current_top, current_skip, cursor) = {
            let w = self.core.window();
            (w.top, w.skip, w.cursor)
        };
        let (top, skip, target) = self.with_view(|text, options| {
            let last = text.lines.len() - 1;
            let height_of = |at: usize| view::unit_height(text, at, options);
            let mut top = view::unit_start(text, current_top.min(last));
            let mut skip = current_skip;
            if direction > 0 {
                if sms || has_folding {
                    for _ in 0..count {
                        let mut row = view::unit_end(text, top);
                        if row == top && sms {
                            skip += 1;
                            if skip >= height_of(top) {
                                if row == last {
                                    skip -= 1;
                                    break;
                                }
                                row += 1;
                            }
                        } else {
                            if row >= last {
                                break;
                            }
                            row += 1;
                        }
                        if row > top {
                            top = row;
                            skip = 0;
                        }
                    }
                } else {
                    top = last.min(top + count);
                }
                top = view::unit_start(text, top);
                return (top, skip, (cursor.row < top).then_some(top));
            }
            for _ in 0..count {
                if top == 0 && (!sms || skip < 1) {
                    break;
                }
                if sms && skip >= 1 {
                    skip -= 1;
                } else {
                    top -= 1;
                    skip = 0;
                    if let Some(fold) = folds::closed_at(text.folds, top) {
                        top = fold.start;
                    } else if sms {
                        skip = height_of(top) - 1;
                    }
                }
            }
            let mut wrow = view::screen_row_of(text, top, skip, cursor, options, NO_LIMIT);
            let mut row = cursor.row;
            let mut moved = false;
            while wrow >= height as isize && row > 0 {
                if let Some(fold) = folds::closed_at(text.folds, row) {
                    wrow -= 1;
                    row = fold.start.saturating_sub(1);
                } else {
                    wrow -= height_of(row) as isize;
                    row -= 1;
                }
                moved = true;
            }
            let mut target = moved.then(|| view::unit_start(text, row));
            if target.unwrap_or(cursor.row) < top {
                target = Some(top);
            }
            (top, skip, target)
        });
        self.core.set_top(top);
        self.core.window_mut().skip = skip;
        if let Some(row) = target {
            self.cursor_to_row(row);
        }
    }

    /// Vim's `cursor_correct()`: moves the cursor onto the rows that leave 'scrolloff' lines of context inside the
    /// window, or as near as the window allows, without scrolling, and then keeps the window's top row.
    fn cursor_correct(&mut self) {
        let Some(row) = self.corrected_row(self.core.cursor().row) else {
            return;
        };
        if row != self.core.cursor().row {
            self.set_cursor_row(row, None);
        }
        self.keep_top();
    }

    /// The row `cursor_correct()` moves a cursor on `cln` to, or `None` when it has the context it needs. A closed fold
    /// counts as one line for the context but moves its end past all its rows, so the ends can cross and leave the
    /// cursor inside 'scrolloff', where Vim leaves it too.
    pub(crate) fn corrected_row(&mut self, cln: usize) -> Option<usize> {
        let height = self.view_height().max(1);
        let so = self.core.options.usize_opt("scrolloff");
        let line_count = self.core.lines().len();
        let (top, skip) = {
            let w = self.core.window();
            (w.top, w.skip)
        };
        let has_folding = self.has_any_folding();
        self.with_view(|text, options| {
            let mut above_wanted = so;
            let mut below_wanted = so;
            if top == 0 {
                above_wanted = 0;
                below_wanted = below_wanted.min(height / 2);
            }
            let (botline, _) = view::bottom_of(text, top, skip, height, options);
            if botline == line_count {
                below_wanted = 0;
                above_wanted = above_wanted.min((height - 1) / 2);
            }
            if cln >= top + above_wanted && cln + below_wanted < botline && !has_folding {
                return None;
            }
            let mut topline = top as isize;
            let mut bottom = botline as isize - 1;
            let mut above = 0;
            let mut below = 0;
            while (above < above_wanted || below < below_wanted) && topline < bottom {
                if below < below_wanted && (below <= above || above >= above_wanted) {
                    if let Some(fold) = folds::closed_at(text.folds, bottom as usize) {
                        bottom = fold.start as isize;
                        below += 1;
                    } else {
                        below += view::unit_height(text, bottom as usize, options);
                    }
                    bottom -= 1;
                }
                if above < above_wanted && (above < below || below >= below_wanted) {
                    if let Some(fold) = folds::closed_at(text.folds, topline as usize) {
                        topline = fold.end as isize;
                        above += 1;
                    } else {
                        above += view::unit_height(text, topline as usize, options);
                    }
                    topline += 1;
                }
            }
            let cln = cln as isize;
            let mut row = cln;
            if topline == bottom || bottom < 0 {
                row = topline;
            } else if topline > bottom {
                row = bottom;
            } else {
                if cln < topline && top > 0 {
                    row = topline;
                }
                if cln > bottom && botline < line_count {
                    row = bottom;
                }
            }
            Some(row.max(0) as usize)
        })
    }

    /// Marks the window's top row as where a scroll left it, as Vim's `VALID_TOPLINE`.
    pub(crate) fn keep_top(&mut self) {
        let row = self.core.cursor().row;
        let top = self.core.top();
        let tick = self.core.buffer().changedtick;
        self.core.window_mut().top_valid = Some(TopValid { row, top, tick });
    }

    /// Vim's `scroll_redraw()`: scrolls `count` lines, then with 'scrolloff' puts the cursor where it leaves that much
    /// context, moving it a line when the window could not scroll.
    fn scroll_redraw(&mut self, direction: isize, count: usize, smooth: bool) {
        let prev_top = self.core.top();
        let prev_skip = self.core.window().skip;
        let prev_row = self.core.cursor().row;
        self.scroll_window(direction, count, smooth);
        if self.core.options.usize_opt("scrolloff") > 0 {
            self.cursor_correct();
            self.keep_top();
            if self.core.top() == prev_top && self.core.window().skip == prev_skip {
                let last = self.core.lines().len() - 1;
                let row = self.core.cursor().row;
                if direction > 0 {
                    let end = self.fold_end(row);
                    if row <= prev_row && end < last {
                        let target = self.fold_start(end + 1);
                        self.cursor_to_row(target);
                    }
                } else if row >= prev_row && prev_top != 0 && self.fold_start(row) > 0 {
                    let above = self.fold_start(row) - 1;
                    let target = self.fold_start(above);
                    self.cursor_to_row(target);
                }
                self.keep_top();
            }
        }
        let row = self.core.cursor().row;
        if row != prev_row {
            self.cursor_to_row(row);
        }
    }

    /// Vim's `scroll_with_sms()`: scrolls `count` screen lines, then on to the start of a line when that left the top
    /// line partly shown. Gives whether the window moved and how many more screen lines it scrolled.
    fn scroll_with_sms(&mut self, direction: isize, count: usize) -> (bool, isize) {
        let prev_top = self.core.top();
        let prev_skip = self.core.window().skip;
        self.scroll_redraw(direction, count, true);
        let mut extra = 0;
        let skip = self.core.window().skip;
        if skip > 0 {
            let mut fix = direction;
            let top = self.core.top();
            if top.abs_diff(prev_top) > usize::from(direction < 0) {
                fix = -direction;
            }
            let height = self.with_view(|text, options| view::unit_height(text, top, options));
            let n = if fix > 0 { height - skip } else { skip };
            self.scroll_redraw(fix, n, true);
            extra = if fix == direction {
                n as isize
            } else {
                -(n as isize)
            };
        }
        (
            self.core.top() != prev_top || self.core.window().skip != prev_skip,
            extra,
        )
    }

    /// Vim's `get_scroll_overlap()`: how many screen lines `CTRL-F` and `CTRL-B` scroll, a window less two lines, or one
    /// when the lines kept would not fit, or a whole window at the first or last line.
    fn scroll_overlap(&mut self, direction: isize) -> usize {
        let height = self.view_height().max(1);
        let (top, skip) = {
            let w = self.core.window();
            (w.top, w.skip)
        };
        self.with_view(|text, options| {
            let min_height = height as isize - 2;
            let line_count = text.lines.len() as isize;
            let (botline, _) = view::bottom_of(text, top, skip, height, options);
            let whole = (min_height + 2) as usize;
            if (direction < 0 && top == 0) || (direction > 0 && botline as isize >= line_count) {
                return whole;
            }
            let height_of = |at: usize| -> isize {
                if folds::closed_at(text.folds, at).is_some() {
                    1
                } else {
                    height.min(view::unit_height(text, at, options)) as isize
                }
            };
            let mut row = if direction > 0 {
                botline as isize
            } else {
                top as isize - 1
            };
            let step = |row: &mut isize| -> isize {
                if direction > 0 {
                    *row -= 1;
                    if *row < 0 {
                        return isize::MAX / 4;
                    }
                    *row = view::unit_start(text, *row as usize) as isize;
                } else {
                    *row += 1;
                    if *row >= line_count {
                        return isize::MAX / 4;
                    }
                    *row = view::unit_end(text, *row as usize) as isize;
                }
                height_of(*row as usize)
            };
            let h1 = height_of(row.max(0) as usize);
            if h1 > min_height {
                return whole;
            }
            let h2 = step(&mut row);
            if h2 + h1 > min_height {
                return whole;
            }
            let h3 = step(&mut row);
            if h3 + h2 > min_height {
                return whole;
            }
            let h4 = step(&mut row);
            if h4 + h3 + h2 > min_height || h3 + h2 + h1 > min_height {
                return whole - 1;
            }
            min_height as usize
        })
    }

    /// `CTRL-D`, `CTRL-U`, `CTRL-F` and `CTRL-B`, as Vim's `pagescroll()`: scrolls by screen lines, a closed fold
    /// counting as one. A half page is 'scroll' lines, or `count`, which then becomes 'scroll', without showing lines
    /// past the end, and the cursor moves as many screen lines. A page is a window less the lines kept, and the cursor
    /// goes to the new top or bottom line. Fails when neither the window nor the cursor moved.
    pub(crate) fn page_scroll(
        &mut self,
        direction: isize,
        count: Option<usize>,
        half: bool,
    ) -> VimResult {
        let height = self.view_height().max(1);
        let line_count = self.core.lines().len();
        let last = line_count - 1;
        let before = self.core.cursor();
        let want_before = self.want_col();
        let wrap = self.core.options.bool("wrap");
        let mut moved = false;
        if half {
            if let Some(c) = count.filter(|&c| c > 0) {
                self.core.scroll_amount = height.min(c);
            }
            let mut amount = height.min(if self.core.scroll_amount > 0 {
                self.core.scroll_amount
            } else {
                height / 2
            }) as isize;
            let mut cursor_by = amount;
            let (top, skip) = {
                let w = self.core.window();
                (w.top, w.skip)
            };
            if direction > 0
                && (top + height + amount as usize > line_count || self.has_any_folding())
            {
                let wanted = amount as usize;
                let n = self.with_view(|text, options| {
                    let mut n = view::unit_height(text, top, options).saturating_sub(skip) as isize;
                    if n - (wanted as isize) < height as isize && top < last {
                        let mut row = top + 1;
                        while row <= last && n < (height + wanted) as isize {
                            if let Some(fold) = folds::closed_at(text.folds, row) {
                                n += 1;
                                row = fold.end;
                            } else {
                                n += view::unit_height(text, row, options) as isize;
                            }
                            row += 1;
                        }
                    }
                    n
                });
                if n < (height + wanted) as isize {
                    amount = n - height as isize;
                }
            }
            if amount > 0 {
                let (did_move, extra) = self.scroll_with_sms(direction, amount as usize);
                moved = did_move;
                cursor_by += extra;
                self.core.set_cursor(before);
                self.set_want_col(want_before);
            }
            let cursor_by = cursor_by.max(0) as usize;
            if wrap {
                if let Some(motion) = self.screen_line_motion(direction, cursor_by)? {
                    self.core.set_cursor(motion.pos);
                }
            } else {
                let row = self.rows_away(direction, cursor_by, None);
                self.set_cursor_row(row, None);
            }
        } else {
            let amount = count.unwrap_or(1) * self.scroll_overlap(direction);
            let (did_move, _) = self.scroll_with_sms(direction, amount);
            moved = did_move;
            if moved {
                let (top, skip) = {
                    let w = self.core.window();
                    (w.top, w.skip)
                };
                let (botline, _) = self
                    .with_view(|text, options| view::bottom_of(text, top, skip, height, options));
                let row = if direction > 0 {
                    top
                } else {
                    botline.saturating_sub(1)
                };
                self.set_cursor_row(row, None);
            }
        }
        if self.core.options.usize_opt("scrolloff") > 0 {
            self.cursor_correct();
        }
        let row = self.fold_start(self.core.cursor().row);
        self.set_cursor_row(row, None);
        moved = moved || self.core.cursor() != before;
        if !moved {
            return Err(VimError::silent());
        }
        let row = self.core.cursor().row;
        if self.core.options.bool("startofline") {
            let col = first_non_blank(&self.core.lines()[row]);
            self.core.set_cursor(Pos::new(row, col));
            self.sync_want_col();
        } else {
            self.cursor_to_row(row);
        }
        Ok(())
    }

    /// Vim's `cursor_down_inner()` and `cursor_up_inner()`: the row `count` lines from `from`, a closed fold counting as
    /// one.
    pub(crate) fn rows_away(
        &mut self,
        direction: isize,
        count: usize,
        from: Option<usize>,
    ) -> usize {
        let last = self.core.lines().len() - 1;
        let mut row = from.unwrap_or_else(|| self.core.cursor().row);
        let folded = self.has_any_folding();
        if direction > 0 {
            row = self.fold_end(row);
            if row + count >= last {
                return last;
            }
            if !folded {
                return row + count;
            }
            for _ in 0..count {
                row = self.fold_end(row) + 1;
                if row >= last {
                    break;
                }
            }
            return row.min(last);
        }
        if count >= row {
            return 0;
        }
        if !folded {
            return row - count;
        }
        row = self.fold_start(row);
        for n in (1..=count).rev() {
            if row == 0 {
                break;
            }
            row -= 1;
            if row == 0 {
                break;
            }
            if n > 1 || self.core.insert.is_none() {
                row = self.fold_start(row);
            }
        }
        row
    }

    /// `H`, `M` and `L`, as Vim's `nv_scroll()`: the line `count` lines from the top or the bottom of the window, a
    /// closed fold counting as one, or the line halfway down its screen lines, moved for 'scrolloff' unless an
    /// operator waits.
    pub(crate) fn screen_motion(
        &mut self,
        id: char,
        count: Option<usize>,
        for_operator: bool,
    ) -> crate::motions::Motion {
        let height = self.view_height().max(1);
        let (top, skip) = {
            let w = self.core.window();
            (w.top, w.skip)
        };
        let n1 = count.unwrap_or(1);
        let row = self.with_view(|text, options| {
            let last = text.lines.len() - 1;
            let (botline, empty_rows) = view::bottom_of(text, top, skip, height, options);
            let has_folding = !text.folds.is_empty();
            let fold_end = |row: usize| view::unit_end(text, row);
            let fold_start = |row: usize| view::unit_start(text, row);
            if id == 'L' {
                let mut row = botline.saturating_sub(1);
                if n1 > row {
                    return 0;
                }
                if has_folding {
                    let mut n = n1 - 1;
                    while n > 0 && row > top {
                        row = fold_start(row);
                        if row > top {
                            row -= 1;
                        }
                        n -= 1;
                    }
                } else {
                    row -= n1 - 1;
                }
                return row;
            }
            let n = if id == 'M' {
                let half = (height - empty_rows).div_ceil(2);
                let mut used = 0;
                let mut n = 0;
                while top + n < last {
                    let fold = folds::closed_at(text.folds, top + n);
                    used += if fold.is_some() {
                        1
                    } else {
                        view::unit_height(text, top + n, options)
                    };
                    if used >= half {
                        break;
                    }
                    if let Some(fold) = fold {
                        n = fold.end - top;
                    }
                    n += 1;
                }
                if n > 0 && used > height {
                    n -= 1;
                }
                n
            } else if has_folding {
                let mut lnum = top;
                let mut left = n1 - 1;
                while left > 0 && lnum + 1 < botline {
                    lnum = fold_end(lnum) + 1;
                    left -= 1;
                }
                lnum - top
            } else {
                n1 - 1
            };
            (top + n).min(last)
        });
        let mut row = row;
        if !for_operator && let Some(corrected) = self.corrected_row(row) {
            row = corrected;
            let tick = self.core.buffer().changedtick;
            self.core.window_mut().top_valid = Some(TopValid { row, top, tick });
        }
        let col = if self.core.options.bool("startofline") {
            first_non_blank(&self.core.lines()[row])
        } else {
            self.want_col_at(row)
        };
        crate::motions::Motion {
            pos: Pos::new(row, col),
            shape: crate::motions::Shape::Line,
            failed: false,
        }
    }

    /// `zl`, `zh`, `zL`, `zH`, `zs` and `ze`, as Vim's `nv_zet()`, which leaves the window alone with 'wrap'.
    pub(crate) fn scroll_horizontally(&mut self, action: &str, count: Option<usize>) {
        if self.core.options.bool("wrap") {
            return;
        }
        let wid = self.core.focused_window;
        let width = self.window_text_width(wid);
        let tabstop = self.core.tabstop();
        let leftcol = self.core.window().leftcol;
        let n = count.unwrap_or(1);
        let siso = self.core.options.usize_opt("sidescrolloff");
        let cursor = self.core.cursor();
        let folded = folds::closed_at(&self.folds_in_effect(), cursor.row).is_some();
        match action {
            "zl" | "<Right>" => self.set_leftcol(leftcol + n),
            "zh" => self.set_leftcol(leftcol.saturating_sub(n)),
            "zL" => self.set_leftcol(leftcol + n * (width / 2)),
            "zH" => self.set_leftcol(leftcol.saturating_sub(n * (width / 2))),
            "zs" => {
                let col = if folded {
                    0
                } else {
                    view::display_column(&self.core.lines()[cursor.row], cursor.col, tabstop)
                };
                self.core.window_mut().leftcol = col.saturating_sub(siso);
            }
            "ze" => {
                let col = if folded {
                    0
                } else {
                    self.cursor_virtcol(wid, false)
                };
                self.core.window_mut().leftcol = if col + siso < width {
                    0
                } else {
                    col + siso - width + 1
                };
            }
            _ => {}
        }
    }

    /// Vim's `set_leftcol()`: scrolls sideways to `leftcol` and moves the cursor onto the columns 'sidescrolloff'
    /// leaves, or the window back to the cursor's character when it cannot move. The window then scrolls to the
    /// cursor again.
    fn set_leftcol(&mut self, leftcol: usize) {
        let wid = self.core.focused_window;
        if self.core.window().leftcol == leftcol {
            return;
        }
        self.core.window_mut().leftcol = leftcol;
        self.core.window_mut().top_valid = None;
        let tabstop = self.core.tabstop();
        let last_visible = (leftcol + self.window_text_width(wid)) as isize - 1;
        let siso = self.core.options.usize_opt("sidescrolloff") as isize;
        let row = self.core.cursor().row;
        let line = self.core.lines()[row].clone();
        let coladvance = |want: isize| {
            view::column_at(&line, want.max(0) as usize, tabstop).min(last_col(&line))
        };
        let mut moved = false;
        let virtcol = self.cursor_virtcol(wid, false) as isize;
        let left = leftcol as isize;
        if virtcol > last_visible - siso {
            moved = true;
            self.core
                .set_cursor(Pos::new(row, coladvance(last_visible - siso)));
        } else if virtcol < left + siso {
            moved = true;
            self.core.set_cursor(Pos::new(row, coladvance(left + siso)));
        }
        let col = self.core.cursor().col;
        let start = view::display_column(&line, col, tabstop) as isize;
        let end = start.max(view::display_column(&line, col + 1, tabstop) as isize - 1);
        if end > last_visible {
            moved = true;
            self.core.set_cursor(Pos::new(row, coladvance(start - 1)));
        } else if start < left {
            moved = true;
            let line_width = view::display_column(&line, char_len(&line), tabstop) as isize;
            if end + 1 < line_width {
                self.core.set_cursor(Pos::new(row, coladvance(end + 1)));
            } else {
                self.core.set_cursor(Pos::new(row, last_col(&line)));
                self.core.window_mut().leftcol = start as usize;
            }
        }
        if moved {
            self.sync_want_col();
        }
    }
}
