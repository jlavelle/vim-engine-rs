use crate::algebra::folds;
use crate::algebra::view;
use crate::chars::prev_col;
use crate::engine::{Host, Region, VimEngine, VimResult, WANT_EOL};
use crate::motions::{Motion, MotionName, Shape, first_non_blank, last_col};
use crate::parser::MotionId;
use crate::pos::{Pos, order_pos};
use crate::utf8::{char_at, char_len};

/// Which of a row's screen lines shows a position.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ScreenLineOf {
    /// The first character column of the screen line.
    pub start: usize,
    /// The column after its last character.
    pub end: usize,
    /// Which of the row's screen lines it is, counted from 0.
    pub index: usize,
    /// How many screen lines the row shows as.
    pub count: usize,
}

impl<H: Host> VimEngine<H> {
    /// Whether 'screenlines' is in effect: it needs 'wrap', without which screen lines are buffer lines.
    pub(crate) fn screen_lines_on(&self) -> bool {
        self.core.options.bool("screenlines") && self.core.options.bool("wrap")
    }

    /// The motion a key names under 'screenlines', which swaps each motion over buffer lines with its screen-line
    /// counterpart: `j` and `k` move by screen lines and take whole screen lines, `0` and `$` go to the ends of the
    /// screen line, and `gj`, `gk`, `g0` and `g$` act on buffer lines.
    pub(crate) fn effective_motion(&self, id: MotionId) -> MotionId {
        if !self.screen_lines_on() {
            return id;
        }
        match id {
            MotionId::Simple(MotionName::J) => MotionId::ScreenJ,
            MotionId::Simple(MotionName::K) => MotionId::ScreenK,
            MotionId::Gj => MotionId::Simple(MotionName::J),
            MotionId::Gk => MotionId::Simple(MotionName::K),
            MotionId::Simple(MotionName::Zero) => MotionId::G0,
            MotionId::G0 => MotionId::Simple(MotionName::Zero),
            MotionId::Simple(MotionName::Dollar) => MotionId::ScreenDollar,
            MotionId::Simple(MotionName::GDollar) => MotionId::Simple(MotionName::Dollar),
            other => other,
        }
    }

    /// Where `A` appends on the screen line that shows `pos` under 'screenlines': its end, or before the blank a line
    /// broken at a blank leaves at the end of a screen line.
    pub(crate) fn screen_line_end(&mut self, pos: Pos) -> usize {
        let end = self.screen_line_of(pos).end;
        let line = &self.core.lines()[pos.row];
        let before = end.checked_sub(1).and_then(|i| char_at(line, i));
        if end < char_len(line) && matches!(before, Some(' ' | '\t')) {
            end - 1
        } else {
            end
        }
    }

    /// How many screen lines there are from the one that shows `from` to the one that shows `to`, both counted.
    pub(crate) fn screen_lines_from(&mut self, from: Pos, to: Pos) -> usize {
        self.with_view(|text, options| {
            let index_in = |pos: Pos| {
                if folds::closed_at(text.folds, pos.row).is_some() {
                    return 0;
                }
                let segments = view::row_segments(text, pos.row, options);
                segments
                    .iter()
                    .enumerate()
                    .position(|(i, s)| pos.col < s.end || i == segments.len() - 1)
                    .unwrap_or(0)
            };
            if view::unit_start(text, from.row) == view::unit_start(text, to.row) {
                return (index_in(to) + 1).saturating_sub(index_in(from));
            }
            let mut count =
                view::unit_height(text, view::unit_start(text, from.row), options) - index_in(from);
            let mut row = view::unit_end(text, from.row) + 1;
            while row < view::unit_start(text, to.row) {
                count += view::unit_height(text, row, options);
                row = view::unit_end(text, row) + 1;
            }
            count + index_in(to) + 1
        })
    }

    /// The screen line that shows the cursor in the focused window.
    pub fn cursor_screen_line(&mut self) -> ScreenLineOf {
        self.screen_line_of(self.core.cursor())
    }

    /// The screen line that shows `pos` in the current window: its character range on the row, which of the row's
    /// screen lines it is, and how many the row shows as. A row that does not wrap is one screen line.
    pub fn screen_line_of(&mut self, pos: Pos) -> ScreenLineOf {
        self.with_view(|text, options| {
            let segments = view::row_segments(text, pos.row, options);
            let index = segments
                .iter()
                .enumerate()
                .position(|(i, s)| pos.col < s.end || i == segments.len() - 1)
                .unwrap_or(0);
            ScreenLineOf {
                start: segments[index].start,
                end: segments[index].end,
                index,
                count: segments.len(),
            }
        })
    }

    /// One screen line up or down from the cursor, keeping the wanted column, or `None` on the first or last.
    pub(crate) fn screen_line_step(&mut self, direction: isize) -> Option<Pos> {
        let (want, stale) = {
            let w = self.core.window();
            (w.want_col, w.curswant_stale)
        };
        let motion = self.screen_line_motion(direction, 1).ok().flatten();
        match motion {
            Some(m) if !m.failed => Some(m.pos),
            _ => {
                let w = self.core.window_mut();
                w.want_col = want;
                w.curswant_stale = stale;
                None
            }
        }
    }

    /// The text whole screen lines from the one holding `a` to the one holding `b` cover. When they make up whole
    /// buffer lines that is a linewise region; otherwise it is their characters without the line break after them,
    /// which registers take as lines.
    pub(crate) fn screen_line_region(&mut self, a: Pos, b: Pos) -> Region {
        let (from, to) = order_pos(a, b);
        let folded = {
            let forest = self.folds_in_effect();
            folds::closed_at(&forest, from.row).is_some()
                || folds::closed_at(&forest, to.row).is_some()
        };
        if folded {
            let (start, end) = self.with_view(|text, _| {
                (
                    view::unit_start(text, from.row),
                    view::unit_end(text, to.row),
                )
            });
            return Region::Line {
                start: Pos::new(start, 0),
                end: Pos::new(end, 0),
            };
        }
        let start = Pos::new(from.row, self.screen_line_of(from).start);
        let end = Pos::new(to.row, self.screen_line_of(to).end);
        if start.col == 0 && end.col == char_len(&self.core.lines()[to.row]) {
            return Region::Line {
                start,
                end: Pos::new(to.row, 0),
            };
        }
        Region::Char {
            start,
            end,
            lines: true,
        }
    }

    /// `count` screen lines up or down, as far as the buffer goes, as `cursor_down()` and `cursor_up()` go buffer lines:
    /// it fails only when the cursor is on the first or last screen line already.
    pub(crate) fn screen_lines_away(
        &mut self,
        direction: isize,
        count: usize,
    ) -> VimResult<Option<Motion>> {
        let at_end = self.want_col() == WANT_EOL;
        let stuck = self
            .keeping_want_col(|e| e.screen_line_motion(direction, 1))?
            .is_some_and(|m| m.failed);
        let Some(motion) = self.screen_line_motion(direction, count)? else {
            return Ok(None);
        };
        if stuck && count > 0 {
            return Ok(None);
        }
        let Pos { row, col } = motion.pos;
        let line = self.core.lines()[row].clone();
        let visual = self.core.visual.is_some();
        let want = self.want_col();
        let past = visual
            && !line.is_empty()
            && col == last_col(&line)
            && (at_end || self.col_at_in(row, &line, want) >= char_len(&line));
        Ok(Some(Motion {
            pos: if past {
                Pos::new(row, char_len(&line))
            } else {
                motion.pos
            },
            shape: motion.shape,
            failed: false,
        }))
    }

    /// The screen column where the cursor's screen line starts: with 'wrap' the multiple of its row's width at or
    /// before the cursor's column, as Vim's `nv_g_home_m_cmd()` works it out from `w_virtcol`, and otherwise the window's
    /// left column.
    pub(crate) fn screen_line_start(&mut self) -> usize {
        if !self.core.options.bool("wrap") {
            return self.core.window().leftcol;
        }
        let wid = self.core.focused_window;
        let row = self.core.cursor().row;
        let width = self.line_layout(row, &self.core.lines()[row]).width;
        self.cursor_virtcol(wid, false) / width * width
    }

    /// How many columns of text the screen line of row `row` starting at screen column `start` holds.
    pub(crate) fn screen_line_width(&self, row: usize, line: &str, start: usize) -> usize {
        let layout = self.line_layout(row, line);
        if start == 0 {
            view::first_width_of(&layout)
        } else {
            layout.width
        }
    }

    /// `gj` and `gk` with 'wrap', as Vim's `nv_screengo()`: moves `count` screen lines by stepping the wanted column a
    /// screen width at a time, a closed fold counting as one line, and leaves the wanted column on the screen line it
    /// reached. Stops where the buffer ends, as a failed motion that still moved.
    pub(crate) fn screen_line_motion(
        &mut self,
        direction: isize,
        count: usize,
    ) -> VimResult<Option<Motion>> {
        if !self.core.options.bool("wrap") {
            let id = MotionId::Simple(if direction > 0 {
                MotionName::J
            } else {
                MotionName::K
            });
            return self.eval_motion(id, Some(count), None, false);
        }
        let wid = self.core.focused_window;
        let last = self.core.lines().len() - 1;
        let forest = self.folds_in_effect();
        let mut row = self.core.cursor().row;
        let mut width = self.row_width(row);
        let mut linelen = self.row_line_width(row);
        let at_end = self.want_col() == WANT_EOL;
        let mut curswant = self.want_col();
        if at_end {
            let virtcol = self.cursor_virtcol(wid, false);
            curswant = width - 1;
            if virtcol > curswant {
                curswant += ((virtcol - curswant - 1) / width + 1) * width;
            }
        } else {
            curswant = curswant.min(wrapped_width(linelen, width) - 1);
        }
        let mut failed = false;
        for _ in 0..count {
            let folded = folds::closed_at(&forest, row).is_some();
            if direction < 0 {
                if curswant >= width && !folded {
                    curswant -= width;
                } else {
                    if row == 0 {
                        failed = true;
                        break;
                    }
                    row = self.rows_away(-1, 1, Some(row));
                    curswant = (curswant % width).min(self.row_width(row) - 1);
                    width = self.row_width(row);
                    linelen = self.row_line_width(row);
                    if linelen > width {
                        curswant += ((linelen - width - 1) / width + 1) * width;
                    }
                }
            } else if curswant + width < wrapped_width(linelen, width) && !folded {
                curswant += width;
            } else {
                if row >= last {
                    failed = true;
                    break;
                }
                row = self.rows_away(1, 1, Some(row));
                curswant = (curswant % width).min(self.row_width(row) - 1);
                width = self.row_width(row);
                linelen = self.row_line_width(row);
            }
        }
        let line = self.core.lines()[row].clone();
        let len = char_len(&line);
        let limit = if self.core.insert.is_some() {
            len
        } else {
            last_col(&line)
        };
        let mut col = self.col_at_in(row, &line, curswant).min(limit);
        if col > 0 && col < len {
            let virtcol = self.vcol_in(row, &line, col);
            if virtcol > curswant && curswant % width > width / 2 {
                col = prev_col(&line, col);
            }
        }
        self.set_want_col(if at_end { WANT_EOL } else { curswant });
        Ok(Some(Motion {
            pos: Pos::new(row, col),
            shape: Shape::chars(at_end),
            failed,
        }))
    }

    /// How wide each screen line of row `row` is, hang included.
    fn row_width(&self, row: usize) -> usize {
        self.line_layout(row, &self.core.lines()[row]).width
    }

    /// How many screen columns row `row` takes in all.
    fn row_line_width(&self, row: usize) -> usize {
        let line = &self.core.lines()[row];
        self.vcol_in(row, line, char_len(line))
    }

    /// The first non-blank of the screen line that shows `pos`, but not before the screen line's start.
    pub(crate) fn screen_first_non_blank(&mut self, pos: Pos) -> usize {
        let start = self.screen_line_of(pos).start;
        first_non_blank(&self.core.lines()[pos.row]).max(start)
    }
}

fn wrapped_width(len: usize, row_width: usize) -> usize {
    if len > row_width {
        ((len - row_width - 1) / row_width + 2) * row_width
    } else {
        row_width
    }
}
