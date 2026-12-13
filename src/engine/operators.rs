use std::collections::HashSet;

use crate::algebra::folds::{self, RowRange};
use crate::algebra::patch::MarkMotion;
use crate::algebra::view::{self, ViewText};
use crate::block::{BlockOp, BlockPrepOptions, BlockRow, block_prep};
use crate::chars::{char_width, clusters, col_of_byte, next_col, prev_col};
use crate::doc::text_in_range;
use crate::engine::layout::Recheck;
use crate::engine::{
    CmdlineType, EngineCore, EventData, ExchangePending, Flash, Host, LabelJumpResume, Region,
    RowSpan, TrackedPos, Vcols, VimEngine, VimError, VimResult, VisualKind, VisualState, WANT_EOL,
    apply_case_op, is_changing_operator, is_curswant_first, is_jump_motion, surround_pair,
};
use crate::motions::{Motion, MotionName, Shape, first_non_blank, last_col, leading_whitespace};
use crate::parser::{Command, CommandKind, Force, MotionId, OperatorId, Target};
use crate::pos::{Pos, offset_to_pos, order_pos};
use crate::registers::{RegisterKind, RegisterValue};
use crate::textobjects::select_text_object;
use crate::transforms::{
    FormatOptions, Regap, block_shift_change_column, format_paragraphs, reindent_lines,
    rewrap_gaps, shift_block_line, shift_line, toggle_comment,
};
use crate::utf8::{char_at, char_len, slice_chars, slice_from_char, slice_to_char};
use crate::vimcursor::{end_word, off_line_end};
use crate::vimobjects::{is_vim_object_key, vim_object_with_folds};

/// The marks formatting makes for the joins and paragraph changes Vim makes, in the order it makes them.
#[derive(Default)]
struct RewrapChanges {
    joins: Vec<Vec<Pos>>,
    join_paragraph: Vec<usize>,
    paragraphs: Vec<Vec<Pos>>,
    flushed: usize,
}

impl<H: Host> VimEngine<H> {
    pub(crate) fn operator_command(&mut self, command: Command) -> VimResult {
        if let CommandKind::Operator {
            op,
            target: Target::Motion {
                motion, arg: None, ..
            },
            ..
        } = &command.kind
            && matches!(motion, MotionId::Slash | MotionId::Question)
        {
            let _ = op;
            let kind = if *motion == MotionId::Slash {
                CmdlineType::SearchForward
            } else {
                CmdlineType::SearchBackward
            };
            self.open_cmdline(kind, Some(command), None);
            return Ok(());
        }
        if let CommandKind::Operator {
            op: OperatorId::FoldCreate,
            ..
        } = &command.kind
            && self.core.options.str("foldmethod") == "manual"
        {
            self.core.folds_off_before_zf = !self.core.options.bool("foldenable");
            self.core.options.set("foldenable", true);
            let res = self.operator_with_target(command);
            self.core.folds_off_before_zf = false;
            return res;
        }
        self.operator_with_target(command)
    }

    fn operator_with_target(&mut self, command: Command) -> VimResult {
        let CommandKind::Operator { op, ref target, .. } = command.kind else {
            return Ok(());
        };
        if let Target::Motion { motion, arg, .. } = target
            && Self::needs_jump_label(*motion, arg.as_deref())
        {
            let chars = arg.clone().unwrap();
            return self.start_jump(&chars, LabelJumpResume::Operator(command));
        }
        if let Target::Motion {
            motion: MotionId::Gv,
            force,
            ..
        } = target
            && self.has_previous_visual()
        {
            let force = *force;
            self.reselect_visual(false)?;
            return self.force_reselected(&command, force);
        }
        let target_clone = target.clone();
        let region = self.target_region(&target_clone, command.count, op)?;
        let Some(region) = region else {
            if matches!(
                target_clone,
                Target::Motion {
                    motion: MotionId::Simple(MotionName::Dollar),
                    ..
                }
            ) {
                self.set_want_col(WANT_EOL);
            }
            return Err(VimError::silent());
        };
        if let Target::Motion { motion, .. } = target_clone
            && is_jump_motion(motion)
        {
            self.push_jump(None);
        }
        self.operate_on_target(command, region)
    }

    pub(crate) fn operate_on_target(&mut self, command: Command, region: Region) -> VimResult {
        let CommandKind::Operator { op, .. } = command.kind else {
            return Ok(());
        };
        let small = region.kind() != VisualKind::Line && region.start().row == region.end().row;
        self.apply_operator(op, region, &command, small, false)?;
        self.sync_want_col();
        if !matches!(
            op,
            OperatorId::Yank | OperatorId::Filter | OperatorId::FoldCreate
        ) {
            self.record_change(command, None);
        }
        Ok(())
    }

    /// Runs an operator over the Visual area `gv` reselected, forced as `do_pending_operator()` forces it: CTRL-V makes
    /// it blockwise, and `v` toggles the inclusive flag of a characterwise area from the one the last motion left,
    /// which a linewise one leaves exclusive. An exclusive area stops before its last character and is empty on one
    /// character. Otherwise the force changes nothing, as Vim takes the motion type from the Visual mode again.
    fn force_reselected(&mut self, command: &Command, force: Option<Force>) -> VimResult {
        match force {
            Some(Force::Block) => {
                if let Some(visual) = self.core.visual.as_mut() {
                    visual.kind = VisualKind::Block;
                }
                self.execute_visual(command)
            }
            Some(Force::Char) => {
                let Some(visual) = self.core.visual.clone() else {
                    return Err(VimError::silent());
                };
                if visual.kind != VisualKind::Char {
                    return self.execute_visual(command);
                }
                let inclusive = self.core.operator_shape == Shape::Exclusive;
                let result = if inclusive {
                    self.execute_visual(command)
                } else {
                    let (start, end) = order_pos(visual.anchor, visual.cursor);
                    if start == end {
                        self.exit_visual();
                        self.core.set_cursor(start);
                        self.core.operator_shape = Shape::Exclusive;
                        return self.operate_on_target(
                            command.clone(),
                            Region::Char {
                                start,
                                end: start,
                                lines: false,
                            },
                        );
                    }
                    let last = if end.col > 0 {
                        Pos::new(end.row, prev_col(&self.core.lines()[end.row], end.col))
                    } else {
                        end
                    };
                    if let Some(v) = self.core.visual.as_mut() {
                        if end == visual.cursor {
                            v.cursor = last;
                        } else {
                            v.anchor = last;
                        }
                    }
                    if end == visual.cursor {
                        self.core.set_cursor(last);
                    }
                    let result = self.execute_visual(command);
                    if let Some(marked) = self.core.buffer_mut().last_visual.as_mut() {
                        marked.anchor = visual.anchor;
                        marked.cursor = visual.cursor;
                    }
                    result
                };
                self.core.operator_shape = Shape::chars(inclusive);
                result
            }
            _ => self.execute_visual(command),
        }
    }

    pub(crate) fn has_previous_visual(&self) -> bool {
        self.core
            .buffer()
            .last_visual
            .as_ref()
            .is_some_and(|last| last.unset.is_none() && last.anchor.row < self.core.lines().len())
    }

    pub(crate) fn fold_start_of(&mut self, pos: Pos) -> Pos {
        let forest = self.folds_in_effect();
        if let Some(fold) = folds::closed_at(&forest, pos.row) {
            Pos::new(fold.start, 0)
        } else {
            pos
        }
    }

    pub(crate) fn target_region(
        &mut self,
        target: &Target,
        count: Option<usize>,
        op: OperatorId,
    ) -> VimResult<Option<Region>> {
        let region = self.target_region_from(target, count, op)?;
        if let Some(r) = region
            && self.core.op_start.is_none()
        {
            self.core.op_start = Some(r.start());
        }
        Ok(region)
    }

    fn target_region_from(
        &mut self,
        target: &Target,
        count: Option<usize>,
        op: OperatorId,
    ) -> VimResult<Option<Region>> {
        let mut start = self.core.cursor();
        self.core.op_start = None;
        self.core.end_adjusted = false;
        self.core.forced_block_exclusive = false;
        self.core.forced_block_end_adjust = 0;
        self.core.inclusive_empty = false;

        if matches!(target, Target::Line { force: None }) && self.screen_lines_on() {
            self.core.operator_shape = Shape::ScreenLine;
            let down = count.unwrap_or(1) - 1;
            let Some(end) = self.keeping_want_col(|e| e.screen_lines_away(1, down))? else {
                return Ok(None);
            };
            let segment = self.screen_line_of(end.pos);
            let end_line = self.core.lines()[end.pos.row].clone();
            let blank = segment.start.max(first_non_blank(&end_line));
            let last_col_at = if op == OperatorId::Yank {
                end.pos.col
            } else if blank < segment.end {
                blank
            } else {
                segment.start
            };
            let last = Pos::new(end.pos.row, last_col_at);
            let (low, _) = order_pos(start, last);
            self.core.op_start = Some(self.fold_start_of(low));
            return Ok(Some(self.screen_line_region(start, end.pos)));
        }
        if let Target::Line { force } = *target {
            self.core.operator_shape = match force {
                None | Some(Force::Line) => Shape::Line,
                Some(Force::Char) => Shape::Exclusive,
                Some(Force::Block) => Shape::Inclusive,
            };
            let line_count = self.core.lines().len();
            let has_closed = self.has_closed_folds();
            if count.is_some_and(|c| c > 1) && start.row == line_count - 1 && !has_closed {
                return Ok(None);
            }
            let last_row = (start.row + count.unwrap_or(1) - 1).min(line_count - 1);
            let last_line = self.core.lines()[last_row].clone();
            let end_col = if op == OperatorId::Yank {
                self.want_col_in(last_row, &last_line)
            } else {
                first_non_blank(&last_line)
            };
            let end = Pos::new(last_row, end_col);
            let (low, _) = order_pos(start, end);
            self.core.op_start = Some(self.fold_start_of(low));
            if force == Some(Force::Char) {
                let (from, to) = order_pos(start, end);
                if to.col == 0 && to.row > from.row {
                    self.core.end_adjusted = true;
                    let before_len = char_len(&self.core.lines()[to.row - 1]);
                    let before = Pos::new(to.row - 1, before_len);
                    if slice_to_char(&self.core.lines()[from.row], from.col)
                        .trim()
                        .is_empty()
                    {
                        return Ok(Some(Region::Line {
                            start: Pos::new(from.row, 0),
                            end: Pos::new(before.row, 0),
                        }));
                    }
                    return Ok(Some(Region::Char {
                        start: from,
                        end: before,
                        lines: false,
                    }));
                }
                return Ok(Some(Region::Char {
                    start: from,
                    end: to,
                    lines: false,
                }));
            }
            if force == Some(Force::Block) {
                let to_eol = self.want_col() >= WANT_EOL;
                return Ok(Some(self.forced_block(start, end, true, to_eol)));
            }
            if has_closed {
                let folds = self.folds_in_effect();
                let unit_s = {
                    let vt = ViewText {
                        lines: self.core.lines(),
                        folds: &folds,
                    };
                    view::unit_start(vt, start.row)
                };
                let mut end_row = {
                    let vt = ViewText {
                        lines: self.core.lines(),
                        folds: &folds,
                    };
                    view::unit_end(vt, start.row)
                };
                if count.unwrap_or(1) > 1 {
                    let plain = self.core.folds_off_before_zf;
                    if plain && start.row >= line_count - 1 {
                        return Ok(None);
                    }
                    let target_row = if plain {
                        (start.row + count.unwrap_or(1) - 1).min(line_count - 1)
                    } else {
                        let Some(down) =
                            self.folded_vertical(MotionName::J, count.unwrap_or(1) - 1)
                        else {
                            return Ok(None);
                        };
                        down.pos.row
                    };
                    let vt = ViewText {
                        lines: self.core.lines(),
                        folds: &folds,
                    };
                    end_row = view::unit_end(vt, target_row);
                }
                return Ok(Some(Region::Line {
                    start: Pos::new(unit_s, 0),
                    end: Pos::new(end_row, 0),
                }));
            }
            let last = (start.row + count.unwrap_or(1) - 1).min(line_count - 1);
            return Ok(Some(Region::Line {
                start: Pos::new(start.row, 0),
                end: Pos::new(last, 0),
            }));
        }

        let mut motion: Option<Motion> = None;
        let keep_end;
        let force;

        match target {
            Target::TextObject {
                inner,
                key,
                force: f,
            } if is_vim_object_key(*key) => {
                force = *f;
                let forest = self.has_closed_folds().then(|| self.folds_of());
                let closed_fold_at = |row: usize| {
                    forest
                        .as_ref()
                        .and_then(|forest| folds::closed_at(forest, row))
                };
                let obj = vim_object_with_folds(
                    self.core.lines(),
                    *key,
                    *inner,
                    count.unwrap_or(1),
                    start,
                    None,
                    forest
                        .as_ref()
                        .map(|_| &closed_fold_at as &dyn Fn(usize) -> Option<RowRange>),
                );
                for at in obj.jumps {
                    self.push_jump(Some(at));
                }
                if !obj.ok {
                    self.core.set_cursor(obj.cursor);
                    self.sync_want_col();
                    return Ok(None);
                }
                start = obj.start.unwrap();
                motion = Some(Motion {
                    pos: obj.cursor,
                    shape: if obj.linewise {
                        Shape::Line
                    } else {
                        Shape::chars(obj.inclusive)
                    },
                    failed: false,
                });
                keep_end = obj.keep_end;
            }
            Target::TextObject {
                inner,
                key,
                force: f,
            } => {
                let Some(range) = select_text_object(
                    self.core.lines(),
                    start,
                    *inner,
                    *key,
                    count.unwrap_or(1),
                    None,
                ) else {
                    return Ok(None);
                };
                if *f == Some(Force::Line) || range.linewise {
                    let end_row = if range.linewise
                        && range.end.col == 0
                        && range.end.row > range.start.row
                    {
                        range.end.row - 1
                    } else {
                        range.end.row
                    };
                    let folds = self.folds_in_effect();
                    let vt = ViewText {
                        lines: self.core.lines(),
                        folds: &folds,
                    };
                    return Ok(Some(Region::Line {
                        start: Pos::new(view::unit_start(vt, range.start.row), range.start.col),
                        end: Pos::new(view::unit_end(vt, end_row), 0),
                    }));
                }
                if self.has_closed_folds() && range.start < range.end {
                    let forest = self.folds_of();
                    let start_fold = folds::closed_at(&forest, range.start.row);
                    let last_row = self.char_before(range.end).row;
                    let end_fold = folds::closed_at(&forest, last_row);
                    let from = start_fold.map_or(range.start, |sf| Pos::new(sf.start, 0));
                    let to = end_fold.map_or(range.end, |ef| {
                        Pos::new(ef.end, char_len(&self.core.lines()[ef.end]))
                    });
                    self.core.op_start = Some(from);
                    return Ok(Some(Region::Char {
                        start: from,
                        end: to,
                        lines: false,
                    }));
                }
                return Ok(Some(Region::Char {
                    start: range.start,
                    end: range.end,
                    lines: false,
                }));
            }
            Target::Motion {
                motion: typed_motion,
                arg,
                force: f,
            } => {
                force = *f;
                let effective = self.effective_motion(*typed_motion);
                let motion_id = &effective;
                if matches!(motion_id, MotionId::Gn | MotionId::BigGn) {
                    let Some((anchor, cursor)) =
                        self.current_search(count.unwrap_or(1), *motion_id == MotionId::Gn, None)?
                    else {
                        return Ok(None);
                    };
                    let (first, last) = order_pos(anchor, cursor);
                    let buf = self.core.buffer_mut();
                    buf.last_visual = Some(VisualState {
                        kind: VisualKind::Char,
                        anchor,
                        cursor,
                        to_eol: false,
                        eol_from: None,
                        eval_kind: None,
                        unset: None,
                        curswant: None,
                        select: false,
                    });
                    buf.visual_mode = Some(VisualKind::Char);
                    let line_len = char_len(&self.core.lines()[last.row]);
                    if last.col >= line_len && last.row + 1 < self.core.lines().len() {
                        return Ok(Some(Region::Char {
                            start: first,
                            end: Pos::new(last.row + 1, 0),
                            lines: false,
                        }));
                    }
                    return Ok(Some(Region::Char {
                        start: first,
                        end: Pos::new(last.row, (last.col + 1).min(line_len)),
                        lines: false,
                    }));
                }
                let on_non_blank = char_at(&self.core.lines()[start.row], start.col)
                    .is_some_and(|c| !c.is_whitespace());
                if op == OperatorId::Change
                    && matches!(
                        motion_id,
                        MotionId::Simple(MotionName::W | MotionName::BigW)
                    )
                    && on_non_blank
                {
                    let mut end = start;
                    let lines = self.core.lines();
                    end_word(
                        lines,
                        &mut end,
                        count.unwrap_or(1),
                        *motion_id == MotionId::Simple(MotionName::BigW),
                        true,
                        false,
                    );
                    if start < end {
                        off_line_end(lines, &mut end);
                    }
                    motion = Some(Motion {
                        pos: end,
                        shape: Shape::Inclusive,
                        failed: false,
                    });
                }
                if *motion_id == MotionId::Gv {
                    motion = Some(Motion {
                        pos: start,
                        shape: Shape::Exclusive,
                        failed: false,
                    });
                }
                if motion.is_none() {
                    self.core.motion_operator = Some(op);
                    let mres = self.eval_motion(*motion_id, count, arg.as_deref(), true);
                    self.core.motion_operator = None;
                    motion = mres?;
                }
                if motion.is_none()
                    && matches!(
                        motion_id,
                        MotionId::ScreenDollar
                            | MotionId::Simple(MotionName::Dollar | MotionName::GUnderscore)
                    )
                {
                    self.set_want_col(WANT_EOL);
                }
                if let Some(m) = motion
                    && m.failed
                {
                    self.core.set_cursor(m.pos);
                }
                if motion.is_none_or(|m| m.failed) && is_curswant_first(*motion_id) {
                    self.sync_want_col();
                }
                if motion.is_none()
                    && op == OperatorId::FoldCreate
                    && ((*motion_id == MotionId::Simple(MotionName::H) && start.col == 0)
                        || (*motion_id == MotionId::Simple(MotionName::L)
                            && self.core.lines()[start.row].is_empty()))
                {
                    motion = Some(Motion {
                        pos: start,
                        shape: Shape::Exclusive,
                        failed: false,
                    });
                } else if *motion_id == MotionId::Simple(MotionName::L)
                    && start.col > 0
                    && start.col >= char_len(&self.core.lines()[start.row])
                    && motion.is_none_or(|m| !m.failed)
                {
                    motion = Some(Motion {
                        pos: start,
                        shape: Shape::Inclusive,
                        failed: false,
                    });
                }
                let Some(mut m) = motion else {
                    return Ok(None);
                };
                if m.failed {
                    return Ok(None);
                }
                if op == OperatorId::Yank && *motion_id == MotionId::Simple(MotionName::Underscore)
                {
                    let target_line = self.core.lines()[m.pos.row].clone();
                    m.pos.col = self.want_col_in(m.pos.row, &target_line);
                }
                motion = Some(m);
                keep_end = *motion_id == MotionId::Simple(MotionName::Backspace)
                    && matches!(op, OperatorId::Delete | OperatorId::Change);
            }
            Target::Line { .. } => unreachable!(),
        }

        let m = motion.unwrap();
        let mut end = m.pos;
        self.core.op_start = Some(order_pos(start, end).0);
        if m.shape == Shape::ScreenLine && force.is_none() {
            self.core.operator_shape = Shape::ScreenLine;
            return Ok(Some(self.screen_line_region(start, end)));
        }
        let mut linewise = m.is_linewise();
        let mut inclusive = m.is_inclusive();

        let end_line_len = char_len(&self.core.lines()[end.row]);
        let stuck_at_eol = force.is_some()
            && matches!(
                target,
                Target::Motion {
                    motion: MotionId::Simple(MotionName::L),
                    ..
                }
            )
            && end.row == start.row
            && end.col >= end_line_len
            && end_line_len > 0;
        if stuck_at_eol && force != Some(Force::Line) {
            end = Pos::new(end.row, end_line_len - 1);
            inclusive = true;
        }

        match force {
            Some(Force::Line) => linewise = true,
            Some(Force::Char) => {
                if linewise {
                    linewise = false;
                    inclusive = false;
                } else {
                    inclusive = !inclusive;
                }
            }
            Some(Force::Block) => {
                self.core.operator_shape = Shape::Inclusive;
                let to_eol = matches!(
                    target,
                    Target::Motion {
                        motion: MotionId::Simple(MotionName::Dollar | MotionName::GUnderscore),
                        ..
                    }
                ) || self.core.window().want_col == WANT_EOL;
                self.core.forced_block_end_adjust = usize::from(stuck_at_eol && !to_eol);
                let block = self.forced_block(start, end, inclusive || linewise, to_eol);
                if matches!(op, OperatorId::Delete | OperatorId::Change)
                    && !inclusive
                    && !linewise
                    && start == end
                {
                    return Ok(Some(Region::Char {
                        start,
                        end: start,
                        lines: false,
                    }));
                }
                return Ok(Some(block));
            }
            None => {}
        }
        self.core.operator_shape = if linewise {
            Shape::Line
        } else {
            Shape::chars(inclusive)
        };

        if linewise {
            let (top, bottom) = order_pos(start, end);
            self.core.op_start = Some(self.fold_start_of(top));
            let folds = self.folds_in_effect();
            let vt = ViewText {
                lines: self.core.lines(),
                folds: &folds,
            };
            return Ok(Some(Region::Line {
                start: Pos::new(view::unit_start(vt, top.row), 0),
                end: Pos::new(view::unit_end(vt, bottom.row), 0),
            }));
        }

        let (mut from, mut to) = order_pos(start, end);
        let mut fold_end_inclusive = false;
        let mut end_over_fold = false;
        let end_line_len2 = char_len(&self.core.lines()[end.row]);
        let stops_at_line_end = matches!(
            target,
            Target::Motion {
                motion: MotionId::Simple(MotionName::L),
                ..
            }
        ) && end.col >= end_line_len2
            && end_line_len2 > 0;
        let cursor_end = if stops_at_line_end {
            Pos::new(end.row, end_line_len2 - 1)
        } else {
            end
        };
        if self.has_closed_folds() && start < cursor_end {
            let forest = self.folds_of();
            if let Some(sf) = folds::closed_at(&forest, from.row) {
                from = Pos::new(sf.start, 0);
            }
            if let Some(ef) = folds::closed_at(&forest, to.row)
                && (stops_at_line_end || inclusive || to.col > 0)
            {
                to = Pos::new(ef.end, char_len(&self.core.lines()[ef.end]));
                fold_end_inclusive = inclusive;
                inclusive = false;
                end_over_fold = true;
            }
            self.core.op_start = Some(from);
        }
        let last = to;
        if inclusive {
            to = Pos::new(
                to.row,
                (to.col + 1).min(char_len(&self.core.lines()[to.row])),
            );
        }
        self.core.inclusive_empty = inclusive && from == to;
        self.core.last_on_line_end = ((inclusive && to == last) || end_over_fold).then_some(to);
        if !inclusive && to.col == 0 && to.row > from.row && !keep_end && !fold_end_inclusive {
            self.core.end_adjusted = true;
            to = Pos::new(to.row - 1, char_len(&self.core.lines()[to.row - 1]));
            let from_line = &self.core.lines()[from.row];
            if from.col <= first_non_blank(from_line)
                && slice_to_char(from_line, from.col).trim().is_empty()
            {
                return Ok(Some(Region::Line {
                    start: Pos::new(from.row, 0),
                    end: Pos::new(to.row, 0),
                }));
            }
        }
        if op == OperatorId::Delete
            && force.is_none()
            && from.row != to.row
            && slice_to_char(&self.core.lines()[from.row], from.col)
                .trim()
                .is_empty()
            && slice_from_char(&self.core.lines()[to.row], to.col)
                .trim()
                .is_empty()
        {
            return Ok(Some(Region::Line {
                start: Pos::new(from.row, 0),
                end: Pos::new(to.row, 0),
            }));
        }
        Ok(Some(Region::Char {
            start: from,
            end: to,
            lines: false,
        }))
    }

    pub(crate) fn forced_block(&mut self, a: Pos, b: Pos, inclusive: bool, to_eol: bool) -> Region {
        self.core.forced_block_exclusive = !inclusive;
        let buf = self.core.buffer_mut();
        buf.last_visual = Some(VisualState {
            kind: VisualKind::Block,
            anchor: a,
            cursor: b,
            to_eol: false,
            eol_from: None,
            eval_kind: None,
            unset: None,
            curswant: None,
            select: false,
        });
        buf.visual_mode = Some(VisualKind::Block);
        if !self.core.repeating {
            let visual = VisualState {
                kind: VisualKind::Block,
                anchor: a,
                cursor: b,
                to_eol,
                eol_from: None,
                eval_kind: None,
                unset: None,
                curswant: None,
                select: false,
            };
            self.core.reselect = Some(self.reselection(&visual, VisualKind::Block, to_eol));
        }
        let region = self.block_region(a, b, to_eol);
        self.core.op_start = Some(region.start());
        region
    }

    /// The block with corners `a` and `b`: the screen columns from the left edge of the leftmost corner to the right
    /// edge of the rightmost, or to the end of the longest row for `$`, and the character columns those fall on in its
    /// first and last rows.
    pub(crate) fn block_region(&self, a: Pos, b: Pos, to_eol: bool) -> Region {
        let lines = self.core.lines();
        let first = |p: Pos| self.vcol_in(p.row, &lines[p.row], p.col);
        let last = |p: Pos| {
            let line = &lines[p.row];
            if p.col >= char_len(line) {
                first(p)
            } else {
                self.last_vcol_in(p.row, line, p.col)
            }
        };
        let top = a.row.min(b.row);
        let bottom = a.row.max(b.row);
        let start = first(a).min(first(b));
        let mut end = last(a).max(last(b));
        if let Some(repeated) = self.core.repeated_visual
            && repeated.kind == VisualKind::Block
            && !to_eol
        {
            end = (first(a) + repeated.cols).saturating_sub(1);
        }
        if to_eol {
            end = (top..=bottom)
                .map(|row| last(Pos::new(row, char_len(&lines[row]))))
                .max()
                .unwrap_or(0);
        }
        let at = |row: usize, vcol: usize| self.col_at_in(row, &lines[row], vcol);
        Region::Block {
            start: Pos::new(top, at(top, start)),
            end: Pos::new(bottom, next_col(&lines[bottom], at(bottom, end))),
            to_eol,
            vcols: Some(Vcols { start, end }),
        }
    }

    /// The screen columns a block covers, from its own or from its corners when it was made without them.
    pub(crate) fn block_vcols(&self, region: Region) -> Vcols {
        let Region::Block {
            start,
            end,
            to_eol,
            vcols,
        } = region
        else {
            return Vcols { start: 0, end: 0 };
        };
        let own = vcols.unwrap_or_else(|| {
            let line = &self.core.lines()[end.row];
            let corner = Pos::new(end.row, start.col.max(prev_col(line, end.col)));
            match self.block_region(start, corner, false) {
                Region::Block { vcols: Some(v), .. } => v,
                _ => Vcols { start: 0, end: 0 },
            }
        });
        if !to_eol {
            return own;
        }
        let lines = self.core.lines();
        let longest = (start.row..=end.row)
            .map(|row| self.vcol_in(row, &lines[row], char_len(&lines[row])))
            .max()
            .unwrap_or(0);
        Vcols {
            start: own.start,
            end: longest,
        }
    }

    /// How `block_prep()` splits row `row` of a block using precomputed screen columns.
    pub(crate) fn block_row_with_vcols(
        &self,
        vcols: Vcols,
        row: usize,
        is_del: bool,
        op: BlockOp,
    ) -> BlockRow {
        block_prep(
            &self.core.lines()[row],
            vcols.start,
            vcols.end,
            BlockPrepOptions {
                is_del,
                op,
                tabstop: self.core.tabstop(),
            },
        )
    }

    /// How `block_prep()` splits row `row` of a block.
    pub(crate) fn block_row(
        &self,
        region: Region,
        row: usize,
        is_del: bool,
        op: BlockOp,
    ) -> BlockRow {
        let vcols = self.block_vcols(region);
        self.block_row_with_vcols(vcols, row, is_del, op)
    }

    pub fn region_text(&self, region: Region) -> RegisterValue {
        let lines = self.core.lines();
        match region {
            Region::Line { start, end } => {
                RegisterValue::new(lines[start.row..=end.row].join("\n"), RegisterKind::Line)
            }
            Region::Char {
                start,
                end,
                lines: as_lines,
            } => RegisterValue::new(
                text_in_range(lines, start, end),
                if as_lines {
                    RegisterKind::Line
                } else {
                    RegisterKind::Char
                },
            ),
            Region::Block {
                start, end, to_eol, ..
            } => {
                let vcols = self.block_vcols(region);
                let rows: Vec<String> = (start.row..=end.row)
                    .map(|row| {
                        let b = self.block_row_with_vcols(vcols, row, false, BlockOp::Other);
                        let text = slice_chars(&lines[row], b.textcol, b.textcol + b.textlen);
                        format!(
                            "{}{text}{}",
                            " ".repeat(b.startspaces),
                            " ".repeat(b.endspaces)
                        )
                    })
                    .collect();
                let width = (vcols.end + usize::from(!to_eol)).saturating_sub(vcols.start);
                RegisterValue::new(rows.join("\n"), RegisterKind::Block).with_width(width)
            }
        }
    }

    pub(crate) fn block_segments(&self, region: Region) -> Vec<RowSpan> {
        let lines = self.core.lines();
        let start = region.start();
        let end = region.end();
        let vcols = matches!(region, Region::Block { .. }).then(|| self.block_vcols(region));
        let mut segments = Vec::with_capacity(end.row.saturating_sub(start.row) + 1);
        for (row, line) in lines.iter().enumerate().take(end.row + 1).skip(start.row) {
            let len = char_len(line);
            match region {
                Region::Line { .. } => segments.push(RowSpan {
                    row,
                    start: 0,
                    end: len,
                }),
                Region::Block { .. } => {
                    let b = self.block_row_with_vcols(
                        vcols.expect("block vcols"),
                        row,
                        false,
                        BlockOp::Other,
                    );
                    segments.push(RowSpan {
                        row,
                        start: b.textcol,
                        end: b.textcol + b.textlen,
                    });
                }
                Region::Char { .. } => {
                    let s = if row == start.row { start.col } else { 0 };
                    let e = if row == end.row { end.col } else { len };
                    segments.push(RowSpan {
                        row,
                        start: s,
                        end: e,
                    });
                }
            }
        }
        segments
    }

    pub(crate) fn delete_region(&mut self, region: Region) -> VimResult<usize> {
        match region {
            Region::Char { start, end, .. } => {
                self.with_mark_motion(MarkMotion::Chars, |e| e.replace(start, end, ""))?;
                Ok(start.col)
            }
            Region::Block { start, end, .. } => {
                let row = start.row;
                let first = self.block_row(region, row, true, BlockOp::Other);
                let col = if first.textlen > 0 {
                    first.textcol + first.startspaces
                } else {
                    start.col
                };
                self.as_one_change_lazy(
                    |e| Pos::new(row, col.min(last_col(&e.core.lines()[row]))),
                    true,
                    |e| {
                        for cut in start.row..=end.row {
                            let b = e.block_row(region, cut, true, BlockOp::Other);
                            let spaces = " ".repeat(b.startspaces + b.endspaces);
                            if b.textlen > 0 || !spaces.is_empty() {
                                e.replace(
                                    Pos::new(cut, b.textcol),
                                    Pos::new(cut, b.textcol + b.textlen),
                                    &spaces,
                                )?;
                            }
                        }
                        Ok(())
                    },
                )?;
                Ok(col.min(last_col(&self.core.lines()[row])))
            }
            Region::Line { start, end } => {
                self.delete_lines(start.row, end.row)?;
                Ok(0)
            }
        }
    }

    fn map_segments_with(
        &mut self,
        region: Region,
        mut transform: impl FnMut(&str) -> String,
        mut before_segment: impl FnMut(&mut Self, usize, usize, &str),
    ) -> VimResult {
        let segments = self.block_segments(region);
        for s in segments {
            let text = slice_chars(&self.core.lines()[s.row], s.start, s.end).to_owned();
            before_segment(self, s.row, s.start, &text);
            let next = transform(&text);
            if next != text {
                self.replace(Pos::new(s.row, s.start), Pos::new(s.row, s.end), &next)?;
            }
        }
        Ok(())
    }

    pub(crate) fn map_segments_marked(
        &mut self,
        region: Region,
        transform: impl FnMut(&str) -> String,
        replacing: bool,
    ) -> VimResult {
        self.map_segments_marked_with(region, transform, replacing, |_, _, _, _| {})
    }

    pub(crate) fn map_segments_marked_with(
        &mut self,
        region: Region,
        transform: impl FnMut(&str) -> String,
        replacing: bool,
        before_segment: impl FnMut(&mut Self, usize, usize, &str),
    ) -> VimResult {
        let start = region.start();
        self.open_undo_step(Some(start))?;
        self.save_for_undo(start.row, region.end().row - start.row + 1)?;
        let pos = if region.kind() == VisualKind::Char
            || (replacing && region.kind() == VisualKind::Block)
        {
            start
        } else {
            Pos::new(start.row, 0)
        };
        self.as_one_change_lazy(
            |_| pos,
            replacing,
            |e| e.map_segments_with(region, transform, before_segment),
        )
    }

    /// Fires `TextYankPost` for text an operator put into `register`.
    pub(crate) fn fire_yank(
        &mut self,
        operator: &str,
        register: Option<char>,
        value: &RegisterValue,
    ) {
        if !self.host.has_event_listener() {
            return;
        }
        let regtype = match value.kind {
            RegisterKind::Line => "V",
            RegisterKind::Block => "\x16",
            RegisterKind::Char => "v",
        };
        let mut fields = std::collections::HashMap::new();
        fields.insert("operator".to_owned(), operator.to_owned());
        fields.insert(
            "regname".to_owned(),
            register.map_or(String::new(), |c| c.to_string()),
        );
        fields.insert("regcontents".to_owned(), value.text.clone());
        fields.insert("regtype".to_owned(), regtype.to_owned());
        self.fire("TextYankPost", Some(&EventData { fields }), None);
    }

    /// Stores deleted or changed text, and fires `TextYankPost` unless it went to the black hole register.
    pub(crate) fn delete_into(
        &mut self,
        operator: &str,
        register: Option<char>,
        value: &RegisterValue,
        small: bool,
        register_one: bool,
    ) {
        let unnamed_clip = self.core.unnamed_is_clipboard();
        self.core
            .registers
            .delete(register, value.clone(), small, register_one, unnamed_clip);
        if register != Some('_') {
            self.fire_yank(operator, register, value);
        }
    }

    pub fn set_change_marks(&mut self, start: Pos, end: Pos) {
        let marks = &mut self.core.buffer_mut().marks;
        marks.insert('[', start);
        marks.insert(']', end);
    }

    pub(crate) fn char_before(&self, pos: Pos) -> Pos {
        if pos.col > 0 {
            return Pos::new(pos.row, pos.col - 1);
        }
        if pos.row == 0 {
            return pos;
        }
        Pos::new(pos.row - 1, last_col(&self.core.lines()[pos.row - 1]))
    }

    /// Visual `r`: every character of the area becomes `ch`, a line break splits each row of a block, and a block takes
    /// as many of `ch` as fit its screen columns, with spaces for what a tab or wide character at its edges leaves
    /// over. Returns where `']` goes.
    pub(crate) fn replace_region(&mut self, region: Region, ch: &str) -> VimResult<Pos> {
        if region.kind() != VisualKind::Block {
            let replacement = if ch == "\n" { "\r" } else { ch };
            let last_pos = self.region_last(region, true);
            let last_row = if region.kind() == VisualKind::Line {
                region.end().row
            } else {
                last_pos.row
            };
            let last_line = self.core.lines()[last_row].clone();
            let last = if region.kind() == VisualKind::Line {
                last_col(&last_line)
            } else {
                last_pos.col.min(char_len(&last_line))
            };
            let replaced =
                |text: &str| -> String { clusters(text).iter().map(|_| replacement).collect() };
            let replacement_wide = replacement.len() > 1;
            self.map_segments_marked_with(
                region,
                |t| t.split('\n').map(replaced).collect::<Vec<_>>().join("\n"),
                true,
                |e, row, start, text| {
                    let mut at = Pos::new(row, start);
                    for old in clusters(text) {
                        if old == "\n" {
                            at = Pos::new(at.row + 1, 0);
                        } else {
                            if old.len() > 1 || replacement_wide {
                                e.mark_change(at);
                            }
                            at = Pos::new(at.row, at.col + char_len(replacement));
                        }
                    }
                },
            )?;
            let last_end = next_col(&last_line, last).min(char_len(&last_line));
            let from = if last_row == region.start().row {
                region.start().col
            } else {
                0
            };
            let old_part = slice_chars(&last_line, from, last_end);
            let grown = replaced(old_part).len() as isize - old_part.len() as isize;
            let end = slice_to_char(&last_line, last).len()
                + if region.kind() == VisualKind::Line && !last_line.is_empty() {
                    char_at(&last_line, last).map_or(0, |c| c.len_utf8() - 1)
                } else {
                    0
                };
            let now = &self.core.lines()[last_row];
            let byte = (end as isize + grown).max(0) as usize;
            return Ok(Pos::new(last_row, col_of_byte(now, byte)));
        }
        let vcols = self.block_vcols(region);
        let (start, end) = (vcols.start, vcols.end);
        let tabstop = self.core.tabstop().max(1);
        let wide = ch
            .chars()
            .next()
            .is_some_and(|c| char_width(c, 0, tabstop) > 1);
        let mut row = region.start().row;
        let mut last_row = region.end().row;
        let end_line = self.core.lines()[region.end().row].clone();
        let end_col = self.region_last(region, true).col;
        let end_byte = slice_to_char(&end_line, end_col).len()
            + (end_col.saturating_sub(char_len(&end_line)))
                .max(char_at(&end_line, end_col).map_or(0, |c| c.len_utf8() - 1));
        self.open_undo_step(Some(region.start()))?;
        self.save_for_undo(
            region.start().row,
            region.end().row - region.start().row + 1,
        )?;
        self.as_one_change(region.start(), true, |e| {
            while row <= last_row {
                let line = e.core.lines()[row].clone();
                let b = block_prep(
                    &line,
                    start,
                    end,
                    BlockPrepOptions {
                        is_del: true,
                        op: BlockOp::Replace,
                        tabstop,
                    },
                );
                if b.textlen == 0 {
                    row += 1;
                    continue;
                }
                let mut numc = end - start + 1;
                if b.is_short {
                    numc -= end - b.end_vcol + 1;
                }
                let mut endspaces = b.endspaces;
                if wide {
                    if numc % 2 == 1 && !b.is_short {
                        endspaces += 1;
                    }
                    numc /= 2;
                }
                let after = slice_from_char(&line, b.textcol + b.textlen).to_owned();
                let before = " ".repeat(b.startspaces);
                if ch == "\n" {
                    e.with_mark_motion(MarkMotion::None, |e| {
                        e.replace(
                            Pos::new(row, b.textcol),
                            Pos::new(row, char_len(&line)),
                            &format!("{before}\n{after}"),
                        )
                    })?;
                    e.mark_adjust(row + 2, isize::MAX, Some(1), 0);
                    row += 1;
                    last_row += 1;
                } else {
                    let text = format!(
                        "{before}{}{}",
                        ch.repeat(numc),
                        if b.is_short {
                            String::new()
                        } else {
                            " ".repeat(endspaces)
                        }
                    );
                    e.replace(
                        Pos::new(row, b.textcol),
                        Pos::new(row, b.textcol + b.textlen),
                        &text,
                    )?;
                }
                row += 1;
            }
            Ok(())
        })?;
        let now = &self.core.lines()[last_row];
        Ok(Pos::new(last_row, col_of_byte(now, end_byte)))
    }

    pub(crate) fn region_last(&self, region: Region, end_on_line_end: bool) -> Pos {
        let lines = self.core.lines();
        match region {
            Region::Char { start, end, .. } => {
                if self.core.last_on_line_end == Some(end) {
                    return end;
                }
                if end_on_line_end && end.col == 0 && end.row > start.row {
                    return Pos::new(end.row - 1, char_len(&lines[end.row - 1]));
                }
                self.char_before(end)
            }
            Region::Block {
                start,
                end,
                to_eol,
                vcols,
            } => {
                let line = &lines[end.row];
                let len = char_len(line);
                let before = prev_col(line, end.col);
                let target = if to_eol {
                    len
                } else if vcols.is_some() {
                    before
                } else {
                    start.col.max(before)
                };
                Pos::new(end.row, target.min(len))
            }
            Region::Line { end, .. } => Pos::new(end.row, last_col(&lines[end.row])),
        }
    }

    pub(crate) fn apply_operator(
        &mut self,
        op: OperatorId,
        region: Region,
        command: &Command,
        small: bool,
        from_visual: bool,
    ) -> VimResult {
        let target = if matches!(op, OperatorId::Delete | OperatorId::Change) {
            self.clip_to_field(region)
        } else {
            region
        };
        let outer = self.core.saves_lines_for_u;
        self.core.saves_lines_for_u = target.start().row == target.end().row;
        let res = self.operate_on(op, target, command, small, from_visual);
        self.core.saves_lines_for_u = outer;
        self.core.last_on_line_end = None;
        res
    }

    fn operate_on(
        &mut self,
        op: OperatorId,
        region: Region,
        command: &Command,
        small: bool,
        from_visual: bool,
    ) -> VimResult {
        self.sync_want_col();
        let register = command.register;
        let top = region.start().row;
        let bottom = region.end().row;
        let op_start = self.core.op_start.take().unwrap_or_else(|| region.start());
        self.sync_want_col();

        if self.buffer_empty() && matches!(op, OperatorId::Delete | OperatorId::Change) {
            if op == OperatorId::Change {
                self.save_for_undo(0, 1)?;
                self.start_insert_simple(Some(command.clone()), 1)?;
            }
            return Ok(());
        }
        let nothing = region.kind() == VisualKind::Char
            && region.start() == region.end()
            && !self.core.inclusive_empty;
        if let Some(reg) = register
            && matches!(reg, '.' | ':' | '%' | '#' | '/')
            && (op == OperatorId::Yank
                || (matches!(op, OperatorId::Delete | OperatorId::Change) && !nothing))
        {
            self.core.set_cursor(op_start);
            if op != OperatorId::Change {
                return Err(VimError::silent());
            }
            self.beep();
            self.start_insert_simple(Some(command.clone()), 1)?;
            return Ok(());
        }
        if op == OperatorId::Delete
            && region.kind() == VisualKind::Char
            && region.start() == region.end()
            && self.core.lines()[top].is_empty()
            && self.core.inclusive_empty
        {
            return Ok(());
        }
        if op == OperatorId::Delete
            && region.kind() == VisualKind::Block
            && top == bottom
            && self.core.lines()[top].is_empty()
        {
            return Ok(());
        }
        if is_changing_operator(op) && top == bottom {
            let formats = matches!(op, OperatorId::Format | OperatorId::FormatKeep);
            let col = if formats {
                if self.core.cursor().row == top {
                    self.core.cursor().col
                } else {
                    0
                }
            } else if region.kind() == VisualKind::Line {
                let keeps_column = (from_visual
                    && matches!(op, OperatorId::ShiftRight | OperatorId::ShiftLeft))
                    || (op != OperatorId::Delete && Self::forces_linewise(command));
                if keeps_column { op_start.col } else { 0 }
            } else {
                region.start().col
            };
            self.save_line_for_u(top, Some(col));
        }
        if is_changing_operator(op) {
            let undo_cursor = if matches!(op, OperatorId::Format | OperatorId::FormatKeep) {
                self.core.cursor()
            } else {
                op_start
            };
            let step_cursor =
                if op == OperatorId::Change && region.kind() == VisualKind::Line && bottom > top {
                    Pos::new(top + 1, op_start.col)
                } else {
                    undo_cursor
                };
            self.open_undo_step(Some(step_cursor))?;
        }
        if op == OperatorId::Delete && nothing {
            self.save_for_undo(top, 1)?;
        }

        let unnamed_clip = self.core.unnamed_is_clipboard();
        match op {
            OperatorId::Yank => {
                let yanked = self.region_text(region);
                if register != Some('_') {
                    self.core
                        .registers
                        .yank(register, yanked.clone(), unnamed_clip);
                    self.fire_yank("y", register, &yanked);

                    if region.kind() == VisualKind::Line {
                        self.set_change_marks(Pos::new(top, 0), Pos::new(bottom, WANT_EOL));
                    } else if nothing || region.start() != region.end() {
                        let mut last = self.region_last(region, false);
                        if region.kind() == VisualKind::Block && self.core.forced_block_exclusive {
                            if last.col > 0 {
                                last.col -= 1;
                            } else if last.row > 0 {
                                last.row -= 1;
                                last.col = last_col(&self.core.lines()[last.row]);
                            }
                        }
                        if region.kind() == VisualKind::Block {
                            last.col += self.core.forced_block_end_adjust;
                        }
                        self.set_change_marks(region.start(), last);
                    } else {
                        self.set_change_marks(region.start(), region.start());
                    }
                    self.core.flash = Some(Flash {
                        region,
                        until_ms: EngineCore::now_ms() + 200,
                    });
                }
                if region.kind() == VisualKind::Line {
                    if from_visual {
                        if top < self.core.cursor().row {
                            let col = self
                                .core
                                .cursor()
                                .col
                                .min(last_col(&self.core.lines()[top]));
                            self.core.set_cursor(Pos::new(top, col));
                        }
                    } else if op_start != self.core.cursor() {
                        let col = op_start.col.min(last_col(&self.core.lines()[op_start.row]));
                        self.core.set_cursor(Pos::new(op_start.row, col));
                    }
                    let c = self.fold_start_of(self.core.cursor());
                    self.core.set_cursor(c);
                } else {
                    let target = if region.kind() == VisualKind::Block {
                        Pos::new(top, region.start().col)
                    } else {
                        region.start()
                    };
                    self.core.set_cursor(target);
                }
                let count = if region.kind() == VisualKind::Line {
                    bottom - top + 1
                } else {
                    0
                };
                self.core.past_end_at = None;
                if count > 2 {
                    self.set_message(&format!("{count} lines yanked"));
                }
                Ok(())
            }
            OperatorId::Delete => {
                if region.kind() == VisualKind::Char && region.start() == region.end() {
                    self.core.set_cursor(region.start());
                    let start = region.start();
                    if start.col > 0 && start.col >= char_len(&self.core.lines()[start.row]) {
                        self.save_for_undo(start.row, 1)?;
                        self.set_change_marks(start, start);
                    }
                    return Ok(());
                }
                if region.kind() == VisualKind::Block
                    || (region.kind() == VisualKind::Char && bottom > top)
                {
                    self.save_for_undo(top, bottom - top + 1)?;
                }
                let deleted = self.region_text(region);
                let deleted_at = self.delete_region(region)?;
                let reg_one = self.uses_register_one(command);
                self.delete_into("d", register, &deleted, small, reg_one);
                if region.kind() == VisualKind::Line {
                    let last = self.core.lines().len().saturating_sub(1);
                    let row = if top > last {
                        self.fold_start_of(Pos::new(last, 0)).row
                    } else {
                        top
                    };
                    let col = first_non_blank(&self.core.lines()[row]);
                    self.core.set_cursor(Pos::new(row, col));
                    let count = bottom - top + 1;
                    if count > 2 {
                        self.set_message(&format!("{count} fewer lines"));
                    }
                    self.set_change_marks(op_start, op_start);
                } else if region.kind() == VisualKind::Block {
                    self.core.set_cursor(Pos::new(top, deleted_at));
                    let col = region.start().col;
                    self.set_change_marks(Pos::new(top, col), Pos::new(bottom, col));
                } else {
                    self.core.set_cursor(region.start());
                    let cursor = self.core.cursor();
                    self.set_change_marks(cursor, cursor);
                }
                Ok(())
            }
            OperatorId::Change => {
                if region.kind() == VisualKind::Block {
                    self.set_change_marks(region.start(), Pos::new(bottom, region.start().col));
                } else if !nothing {
                    self.set_change_marks(op_start, op_start);
                }
                if region.kind() == VisualKind::Char && bottom > top {
                    self.save_for_undo(top, bottom - top + 1)?;
                } else if region.kind() == VisualKind::Line && bottom == top {
                    self.save_for_undo(top, 1)?;
                }
                self.change_region(region, command, small)
            }
            OperatorId::ShiftLeft | OperatorId::ShiftRight => {
                self.save_for_undo(top, bottom - top + 1)?;
                let times = if from_visual {
                    command.count.unwrap_or(1)
                } else {
                    1
                };
                if let Region::Block { start, .. } = region {
                    self.shift_block(region, op == OperatorId::ShiftLeft, times)?;
                    self.mark_change(Pos::new(top, 0));
                    self.core.set_cursor(Pos::new(top, start.col));
                    let last_c = last_col(&self.core.lines()[bottom]);
                    self.set_change_marks(op_start, Pos::new(bottom, last_c));
                    return Ok(());
                }
                let dir: isize = if op == OperatorId::ShiftRight { 1 } else { -1 };
                self.as_one_change_lazy(
                    |_| Pos::new(top, 0),
                    false,
                    |e| e.shift_rows(top, bottom, dir * times as isize),
                )?;
                self.mark_change(Pos::new(top, 0));
                let col = first_non_blank(&self.core.lines()[top]);
                self.core.set_cursor(Pos::new(top, col));
                self.open_folds_at_cursor();
                let last_c = last_col(&self.core.lines()[bottom]);
                self.set_change_marks(op_start, Pos::new(bottom, last_c));
                let count = bottom - top + 1;
                if count > 2 {
                    let sym = if op == OperatorId::ShiftRight {
                        ">"
                    } else {
                        "<"
                    };
                    let plural_s = if times > 1 { "s" } else { "" };
                    self.set_message(&format!("{count} lines {sym}ed {times} time{plural_s}"));
                }
                Ok(())
            }
            OperatorId::Reindent => {
                let unit = if self.core.options.bool("expandtab") {
                    " ".repeat(self.core.shiftwidth())
                } else {
                    "\t".to_owned()
                };
                let replacement = reindent_lines(self.core.lines(), top, bottom, &unit);
                self.replace_lines(top, bottom, &replacement)?;
                let col = first_non_blank(&self.core.lines()[top]);
                self.core.set_cursor(Pos::new(top, col));
                Ok(())
            }
            OperatorId::Filter => {
                let text = if top == bottom {
                    ".!".to_owned()
                } else if bottom == self.core.lines().len() - 1 {
                    ".,$!".to_owned()
                } else {
                    format!(".,.+{}!", bottom - top)
                };
                self.open_cmdline_ex(crate::engine::CmdlineType::Ex, &text, None, None, Some(top));
                Ok(())
            }
            OperatorId::ToggleCase
            | OperatorId::Lowercase
            | OperatorId::Uppercase
            | OperatorId::Rot13 => {
                self.save_for_undo(top, bottom - top + 1)?;
                if region.kind() == VisualKind::Char
                    && region.start() == region.end()
                    && !self.core.inclusive_empty
                {
                    let Pos { row, col } = region.start();
                    self.core.set_cursor(region.start());
                    if col > 0 {
                        self.set_change_marks(region.start(), Pos::new(row, col - 1));
                        return Ok(());
                    }
                    let line_len = char_len(&self.core.lines()[row]);
                    let len = if row == 0 { 1 } else { line_len };
                    self.map_segments_marked(
                        Region::Char {
                            start: region.start(),
                            end: Pos::new(row, len.min(line_len)),
                            lines: false,
                        },
                        |t| apply_case_op(op, t),
                        false,
                    )?;
                    let end_mark = if row == 0 {
                        region.start()
                    } else {
                        Pos::new(row - 1, char_len(&self.core.lines()[row - 1]))
                    };
                    self.set_change_marks(region.start(), end_mark);
                    return Ok(());
                }
                self.map_segments_marked(region, |t| apply_case_op(op, t), false)?;
                if region.kind() == VisualKind::Line {
                    self.core.set_cursor(op_start);
                } else {
                    let target = if region.kind() == VisualKind::Block {
                        Pos::new(top, region.start().col)
                    } else {
                        region.start()
                    };
                    self.core.set_cursor(target);
                }
                let start_mark = if region.kind() == VisualKind::Line {
                    Pos::new(top, 0)
                } else {
                    region.start()
                };
                let end_mark = self.region_last(region, true);
                self.set_change_marks(start_mark, end_mark);
                Ok(())
            }
            OperatorId::Format | OperatorId::FormatKeep => {
                self.save_for_undo(top, bottom - top + 1)?;
                let saved = TrackedPos {
                    pos: self.core.cursor(),
                    deleted: false,
                };
                let before = self.core.lines()[top..=bottom].to_vec();
                let tw = self.core.options.usize_opt("textwidth");
                let paragraphs = format_paragraphs(
                    &before,
                    if tw > 0 { tw } else { 79 },
                    FormatOptions {
                        tabstop: self.core.tabstop(),
                        expandtab: self.core.options.bool("expandtab"),
                        autoindent: self.copies_indent(),
                        joinspaces: self.core.options.bool("joinspaces"),
                    },
                );
                let replacement: Vec<String> = paragraphs
                    .iter()
                    .flat_map(|p| p.after.iter().cloned())
                    .collect();
                let mut changes = RewrapChanges::default();
                let mut row = top;
                for (index, p) in paragraphs.iter().enumerate() {
                    for &column in &p.join_columns {
                        changes.join_paragraph.push(index);
                        changes
                            .joins
                            .push(vec![Pos::new(row, column), Pos::new(row + 1, 0)]);
                    }
                    let mut marks = Vec::new();
                    if leading_whitespace(&p.after[0]) != leading_whitespace(&p.before[0]) {
                        marks.push(Pos::new(row, 0));
                    }
                    if p.after.len() > 1 {
                        let penult = &p.after[p.after.len() - 2];
                        marks.push(Pos::new(row + p.after.len() - 2, char_len(penult)));
                    }
                    changes.paragraphs.push(marks);
                    row += p.after.len();
                }
                let mut joined_rows = HashSet::new();
                let mut first = top;
                for p in &paragraphs {
                    for i in 0..p.before.len().saturating_sub(1) {
                        joined_rows.insert(first + i);
                    }
                    first += p.before.len();
                }
                let anchor_id = self.track_positions(vec![saved]);
                let rewrap_res = self.without_change_marks(|e| {
                    e.rewrap_lines(top, &before, &replacement, &mut changes, &joined_rows)
                });
                let final_saved = self.core.anchor_sets[&anchor_id][0].pos;
                self.untrack_positions(anchor_id);
                rewrap_res?;
                self.flush_rewrap_changes(&mut changes, paragraphs.len());
                let last_formatted = top + replacement.len() - 1;
                let formatted_row =
                    if self.core.end_adjusted && last_formatted + 1 < self.core.lines().len() {
                        last_formatted + 1
                    } else {
                        last_formatted
                    };
                let formatted = Pos::new(
                    formatted_row,
                    first_non_blank(&self.core.lines()[formatted_row]),
                );
                self.set_change_marks(op_start, formatted);
                self.core.set_cursor(if op == OperatorId::FormatKeep {
                    final_saved
                } else {
                    formatted
                });
                Ok(())
            }
            OperatorId::Comment => {
                let cs = self.core.options.str("commentstring");
                let comment_string = if cs.is_empty() { "# %s" } else { cs }.to_owned();
                let slice = self.core.lines()[top..=bottom].to_vec();
                let replacement = toggle_comment(&slice, &comment_string).map_err(VimError::msg)?;
                self.replace_lines(top, bottom, &replacement)?;
                let col = first_non_blank(&self.core.lines()[top]);
                self.core.set_cursor(Pos::new(top, col));
                Ok(())
            }
            OperatorId::SurroundAdd => {
                let ch = match &command.kind {
                    CommandKind::Operator { surround, .. } => surround.as_deref().unwrap_or(""),
                    _ => "",
                }
                .to_owned();
                self.surround_region(region, &ch)
            }
            OperatorId::FoldCreate => {
                self.create_fold(top, bottom)?;
                let target = if from_visual {
                    self.core.visual_op_start.unwrap_or(op_start)
                } else {
                    op_start
                };
                self.core.set_cursor(target);
                let cursor = self.core.cursor();
                self.core.past_end_at =
                    (cursor.col >= char_len(&self.core.lines()[cursor.row])).then_some(cursor);
                Ok(())
            }
            OperatorId::OperatorFunc => {
                let op_type = region.kind().as_str();
                let end_mark = if region.kind() == VisualKind::Char {
                    Pos::new(region.end().row, region.end().col.saturating_sub(1))
                } else {
                    Pos::new(bottom, last_col(&self.core.lines()[bottom]))
                };
                self.set_change_marks(region.start(), end_mark);
                let cur = if region.kind() == VisualKind::Block {
                    Pos::new(top, region.start().col)
                } else {
                    region.start()
                };
                self.core.set_cursor(cur);
                let name = self.core.options.str("operatorfunc").to_owned();
                if name.is_empty() {
                    return Err(VimError::msg("E774: 'operatorfunc' is empty"));
                }
                self.host.call_operator_func(&mut self.core, op_type)
            }
            OperatorId::Exchange => self.exchange(region),
        }
    }

    pub fn create_fold(&mut self, top: usize, bottom: usize) -> VimResult {
        self.require_manual_folds("E350: Cannot create fold with current 'foldmethod'")?;
        let forest = self.folds_of();
        let foldlevel = self.core.options.usize_opt("foldlevel");
        let (next, manual) = folds::create_fold(&forest, top, bottom, foldlevel);
        let wid = self.core.focused_window;
        self.set_folds_window(
            wid,
            next,
            Recheck::Rows(RowRange {
                start: top,
                end: bottom,
            }),
        );
        if manual {
            self.fold_state_mut(wid).manual = true;
        }
        self.core.options.set("foldenable", true);
        Ok(())
    }

    pub(crate) fn require_manual_folds(&self, error: &str) -> VimResult {
        let method = self.core.options.str("foldmethod");
        if method != "manual" && method != "marker" {
            return Err(VimError::msg(error));
        }
        Ok(())
    }

    fn exchange(&mut self, region: Region) -> VimResult {
        let text = self.region_text(region);
        let cur_bid = self.core.buffer_id();
        let matches_buf = self
            .core
            .exchange_pending
            .as_ref()
            .is_some_and(|p| p.buffer_id == cur_bid);
        if !matches_buf {
            if let Some(old) = self.core.exchange_pending.take() {
                self.untrack_positions(old.anchor_id);
            }
            let anchors = vec![
                TrackedPos {
                    pos: region.start(),
                    deleted: false,
                },
                TrackedPos {
                    pos: region.end(),
                    deleted: false,
                },
            ];
            let anchor_id = self.track_positions(anchors);
            self.core.exchange_pending = Some(ExchangePending {
                buffer_id: cur_bid,
                kind: region.kind(),
                anchor_id,
            });
            self.core.flash = Some(Flash {
                region,
                until_ms: EngineCore::now_ms() + 400,
            });
            return Ok(());
        }
        let pending = self.core.exchange_pending.take().unwrap();
        let anchors = self.core.anchor_sets[&pending.anchor_id].clone();
        self.untrack_positions(pending.anchor_id);
        let (a, b) = (anchors[0], anchors[1]);
        if a.deleted || b.deleted {
            return Err(VimError::msg(
                "Exchange aborted: the first text was deleted",
            ));
        }
        let first = match pending.kind {
            VisualKind::Block => Region::Block {
                start: a.pos,
                end: b.pos,
                to_eol: false,
                vcols: None,
            },
            VisualKind::Line | VisualKind::ScreenLine => Region::Line {
                start: a.pos,
                end: b.pos,
            },
            VisualKind::Char => Region::Char {
                start: a.pos,
                end: b.pos,
                lines: false,
            },
        };
        let span = |r: Region| -> (Pos, Pos) {
            if r.kind() == VisualKind::Line {
                (
                    Pos::new(r.start().row, 0),
                    Pos::new(r.end().row, char_len(&self.core.lines()[r.end().row])),
                )
            } else {
                (r.start(), r.end())
            }
        };
        let (s1, e1) = span(first);
        let (s2, e2) = span(region);
        if s1 < e2 && s2 < e1 {
            return Err(VimError::msg("Exchange aborted: overlapping text"));
        }
        if first.kind() == VisualKind::Block || region.kind() == VisualKind::Block {
            return Err(VimError::msg("Exchange aborted: blockwise text"));
        }
        let first_text = self.region_text(first).text;
        let second_text = text.text;
        let (later_s, later_e, later_t, earlier_s, earlier_e, earlier_t) = if s1 > s2 {
            (s1, e1, second_text, s2, e2, first_text)
        } else {
            (s2, e2, first_text, s1, e1, second_text)
        };
        self.replace(later_s, later_e, &later_t)?;
        self.replace(earlier_s, earlier_e, &earlier_t)?;
        self.core.set_cursor(if s1 > s2 { earlier_s } else { s2 });
        self.clamp_cursor();
        Ok(())
    }

    /// Runs one `opening` or closing step of a manual fold at `row`, and says whether it acted.
    fn manual_fold(
        &mut self,
        forest: &mut folds::Forest,
        row: usize,
        opening: bool,
        recurse: bool,
        window_changed: &mut bool,
    ) -> bool {
        let level = self.core.options.usize_opt("foldlevel");
        let result = folds::set_manual(forest, row, opening, recurse, level);
        if result.found {
            let wid = self.core.focused_window;
            self.fold_state_mut(wid).manual = true;
        }
        if result.acted {
            *window_changed = true;
        }
        *forest = result.forest;
        result.acted
    }

    pub(crate) fn fold_command(&mut self, action: &str, count: Option<usize>) -> VimResult {
        let row = self.core.cursor().row;
        let wid = self.core.focused_window;
        let mut forest = self.folds_of();
        let n = count.unwrap_or(1);
        let shown_closed =
            self.core.options.bool("foldenable") && folds::closed_at(&forest, row).is_some();
        let second = action.as_bytes().get(1).copied().unwrap_or(0);
        if b"cCaAMmxXF".contains(&second) {
            self.core.options.set("foldenable", true);
        }
        let mut window_changed = !b"oOcCaAv".contains(&second);
        let result =
            self.run_fold_action(action, n, shown_closed, &mut forest, &mut window_changed);
        let valid = self.core.window().top_valid;
        if !matches!(action, "zd" | "zD" | "zE" | "zF") {
            let level = self.core.options.usize_opt("foldlevel");
            self.set_folds_window(wid, folds::settle(&forest, level), Recheck::None);
        }
        if !window_changed {
            self.core.window_mut().top_valid = valid;
        }
        result
    }

    fn run_fold_action(
        &mut self,
        action: &str,
        n: usize,
        shown_closed: bool,
        forest: &mut folds::Forest,
        window_changed: &mut bool,
    ) -> VimResult {
        let row = self.core.cursor().row;
        let wid = self.core.focused_window;
        let follow_level = |engine: &mut Self, forest: &mut folds::Forest| {
            if engine.fold_state_mut(wid).manual {
                *forest = folds::follow_level(forest);
                engine.fold_state_mut(wid).manual = false;
            }
        };
        match action {
            "zo" | "zc" | "za" => {
                let opening = match action {
                    "zo" => true,
                    "zc" => false,
                    _ => shown_closed,
                };
                for _ in 0..n {
                    if !self.manual_fold(forest, row, opening, false, window_changed) {
                        break;
                    }
                }
            }
            "zO" => {
                self.manual_fold(forest, row, true, true, window_changed);
            }
            "zC" => {
                self.manual_fold(forest, row, false, true, window_changed);
            }
            "zA" => {
                self.manual_fold(forest, row, shown_closed, true, window_changed);
            }
            "zv" | "zx" => {
                if action == "zx" {
                    follow_level(self, forest);
                }
                if self.core.options.bool("foldenable") {
                    while self.manual_fold(forest, row, true, false, window_changed) {}
                }
            }
            "zX" => follow_level(self, forest),
            "zM" => {
                self.core.options.set("foldlevel", 0i64);
                follow_level(self, forest);
            }
            "zR" => {
                let depth = folds::max_depth(forest) as i64;
                self.core.options.set("foldlevel", depth);
                follow_level(self, forest);
            }
            "zm" => {
                let level = self.core.options.usize_opt("foldlevel");
                if level > 0 {
                    self.core
                        .options
                        .set("foldlevel", level.saturating_sub(n) as i64);
                }
                follow_level(self, forest);
            }
            "zr" => {
                let before = self.core.options.usize_opt("foldlevel");
                let next = (before + n).min(folds::max_depth(forest));
                self.core.options.set("foldlevel", next as i64);
                if next != before {
                    follow_level(self, forest);
                }
            }
            "zn" => self.core.options.set("foldenable", false),
            "zN" => self.core.options.set("foldenable", true),
            "zi" => {
                let enabled = self.core.options.bool("foldenable");
                self.core.options.set("foldenable", !enabled);
            }
            "zd" | "zD" => {
                self.require_manual_folds("E351: Cannot delete fold with current 'foldmethod'")?;
                if folds::folds_at(forest, row).is_empty() {
                    return Err(VimError::msg("E490: No fold found"));
                }
                self.set_folds_window(
                    wid,
                    folds::remove(forest, row, action == "zD"),
                    Recheck::None,
                );
            }
            "zE" => {
                self.require_manual_folds("E351: Cannot delete fold with current 'foldmethod'")?;
                self.set_folds(folds::empty_forest());
            }
            "zF" => {
                let bottom = (row + n - 1).min(self.core.lines().len() - 1);
                self.create_fold(row, bottom)?;
            }
            _ => {}
        }
        Ok(())
    }

    pub(crate) fn change_region(
        &mut self,
        region: Region,
        command: &Command,
        small: bool,
    ) -> VimResult {
        if self.buffer_empty() {
            self.core.set_cursor(Pos::new(0, 0));
            self.save_for_undo(0, 1)?;
            self.start_insert_simple(Some(command.clone()), 1)?;
            return Ok(());
        }
        let deleted = (region.kind() != VisualKind::Char
            || region.start() != region.end()
            || self.core.inclusive_empty)
            .then(|| self.region_text(region));
        let reg_one = self.uses_register_one(command);
        let store = |e: &mut Self| {
            if let Some(yanked) = &deleted {
                e.delete_into("c", command.register, yanked, small, reg_one);
            }
        };
        match region {
            Region::Line { start, end } => {
                let top = start.row;
                let width = self.protected_width(top);
                let indent = if self.core.options.bool("autoindent") {
                    leading_whitespace(slice_from_char(&self.core.lines()[top], width)).to_owned()
                } else {
                    String::new()
                };
                if end.row > top {
                    self.delete_lines(top + 1, end.row)?;
                }
                let ins_start = Pos::new(top, width + char_len(&indent));
                let ins_end = Pos::new(top, char_len(&self.core.lines()[top]));
                self.save_for_undo(top, 1)?;
                if ins_start != ins_end {
                    self.replace(ins_start, ins_end, "")?;
                }
                if end.row > top {
                    self.core.buffer_mut().line_undo = None;
                }
                store(self);
                self.mark_change(ins_start);
                self.core.set_cursor(ins_start);
                self.start_insert_opts(crate::engine::insert::StartInsertOpts {
                    command: Some(command.clone()),
                    auto_indent_row: self.core.options.bool("autoindent").then_some(top),
                    ..Default::default()
                })?;
                Ok(())
            }
            Region::Block { start, end, .. } => {
                let rows = self.rows_reaching(start.row, end.row, start.col);
                self.open_undo_step(Some(start))?;
                self.save_for_undo(start.row, end.row - start.row + 1)?;
                let mut col = self.delete_region(region)?;
                store(self);
                let line = &self.core.lines()[start.row];
                if start.col > col && !line.is_empty() {
                    col = next_col(line, col);
                }
                self.set_change_marks(start, start);
                self.core.set_cursor(Pos::new(start.row, col));
                self.start_insert_opts(crate::engine::insert::StartInsertOpts {
                    command: Some(command.clone()),
                    block: Some(crate::engine::BlockInsert {
                        top: start.row,
                        bottom: end.row,
                        col,
                        left: start.col,
                        append: false,
                        to_eol: false,
                        rows,
                        change: true,
                        at: None,
                        region: Some(region),
                    }),
                    ..Default::default()
                })?;
                Ok(())
            }
            Region::Char { start, end, .. } => {
                self.with_mark_motion(MarkMotion::Chars, |e| e.replace(start, end, ""))?;
                store(self);
                if start != end || self.core.inclusive_empty {
                    self.set_change_marks(start, start);
                }
                self.core.set_cursor(start);
                self.start_insert_simple(Some(command.clone()), 1)?;
                Ok(())
            }
        }
    }

    fn surround_region(&mut self, region: Region, ch: &str) -> VimResult {
        let (open, close) = surround_pair(ch);
        let open = open.to_owned();
        let close = close.to_owned();
        match region {
            Region::Line { start, end } => {
                let top_line = self.core.lines()[start.row].clone();
                let indent = char_len(leading_whitespace(&top_line));
                if start.row == end.row {
                    let end_col = char_len(top_line.trim_end());
                    self.replace(
                        Pos::new(start.row, end_col),
                        Pos::new(start.row, end_col),
                        &close,
                    )?;
                    self.replace(
                        Pos::new(start.row, indent),
                        Pos::new(start.row, indent),
                        &open,
                    )?;
                } else {
                    let bottom_len = char_len(&self.core.lines()[end.row]);
                    self.replace(
                        Pos::new(end.row, bottom_len),
                        Pos::new(end.row, bottom_len),
                        &close,
                    )?;
                    self.replace(
                        Pos::new(start.row, indent),
                        Pos::new(start.row, indent),
                        &open,
                    )?;
                }
                self.core.set_cursor(Pos::new(start.row, indent));
                Ok(())
            }
            Region::Block { start, .. } => {
                let segs = self.block_segments(region);
                for s in segs.into_iter().rev() {
                    self.replace(Pos::new(s.row, s.end), Pos::new(s.row, s.end), &close)?;
                    self.replace(Pos::new(s.row, s.start), Pos::new(s.row, s.start), &open)?;
                }
                self.core.set_cursor(start);
                Ok(())
            }
            Region::Char { start, mut end, .. } => {
                let text = text_in_range(self.core.lines(), start, end);
                let trailing = char_len(&text) - char_len(text.trim_end());
                if trailing > 0 && end.col >= trailing {
                    end.col -= trailing;
                }
                self.replace(end, end, &close)?;
                self.replace(start, start, &open)?;
                self.core.set_cursor(start);
                Ok(())
            }
        }
    }

    pub(crate) fn delete_surround(&mut self, ch: &str, replacement: Option<&str>) -> VimResult {
        let mut chars = ch.chars();
        let (Some(c), None) = (chars.next(), chars.next()) else {
            return Err(VimError::silent());
        };
        let allowed = matches!(
            c,
            '(' | ')'
                | '['
                | ']'
                | '{'
                | '}'
                | '<'
                | '>'
                | 'b'
                | 'B'
                | 'r'
                | 'a'
                | 't'
                | '"'
                | '\''
                | '`'
        ) || !(c.is_ascii_alphanumeric() || c == '_');
        if !allowed {
            return Err(VimError::silent());
        }
        let key = match c {
            'b' | ')' => '(',
            'B' | '}' => '{',
            'r' | ']' => '[',
            'a' | '>' => '<',
            other => other,
        };
        let is_bracket = matches!(key, '(' | '{' | '[' | '<');
        let outer = if is_bracket || matches!(c, '"' | '\'' | '`' | 't') {
            let obj_key = if is_bracket { key } else { c };
            select_text_object(
                self.core.lines(),
                self.core.cursor(),
                false,
                obj_key,
                1,
                None,
            )
        } else {
            self.surrounding_pair(c)
        };
        let Some(outer) = outer else {
            return Err(VimError::silent());
        };
        let mut start = outer.start;
        let mut end = outer.end;
        if !is_bracket {
            let lines = self.core.lines();
            while end.col > 0 && char_at(&lines[end.row], end.col - 1) != Some(c) {
                end.col -= 1;
            }
            let s_len = char_len(&lines[start.row]);
            while start.col < s_len && char_at(&lines[start.row], start.col) != Some(c) {
                start.col += 1;
            }
        }
        let spaced = matches!(c, '(' | '{' | '[') && replacement.is_none();
        let close_start = Pos::new(end.row, end.col.saturating_sub(1));
        let inner_text = text_in_range(
            self.core.lines(),
            Pos::new(start.row, start.col + 1),
            close_start,
        );
        let (open, close) = match replacement {
            Some(r) => {
                let (o, cl) = surround_pair(r);
                (o.to_owned(), cl.to_owned())
            }
            None => (String::new(), String::new()),
        };
        let mut left_end = Pos::new(start.row, start.col + 1);
        let mut right_start = close_start;
        if spaced && start.row == end.row {
            let total = char_len(&inner_text);
            let leading = total - char_len(inner_text.trim_start());
            let trailing = total - char_len(inner_text.trim_end());
            left_end = Pos::new(start.row, start.col + 1 + leading);
            right_start = Pos::new(end.row, close_start.col.saturating_sub(trailing));
        }
        self.replace(right_start, end, &close)?;
        self.replace(start, left_end, &open)?;
        self.core.set_cursor(start);
        Ok(())
    }

    /// The span from the nearest `ch` before the cursor through the next one after it on the cursor's line, as
    /// vim-surround finds other punctuation with `T` and `dt`.
    fn surrounding_pair(&self, ch: char) -> Option<crate::textobjects::TextObjectRange> {
        let Pos { row, col } = self.core.cursor();
        let chars: Vec<char> = self.core.lines()[row].chars().collect();
        let upto = (col.saturating_sub(1) + 1).min(chars.len());
        let open = chars[..upto].iter().rposition(|&c| c == ch)?;
        let close = chars
            .iter()
            .enumerate()
            .skip(col.max(open + 1))
            .find_map(|(i, &c)| (c == ch).then_some(i))?;
        Some(crate::textobjects::TextObjectRange {
            start: Pos::new(row, open),
            end: Pos::new(row, close + 1),
            linewise: false,
        })
    }

    fn shift_block(&mut self, region: Region, left: bool, amount: usize) -> VimResult {
        let (start, end) = (region.start(), region.end());
        let tabstop = self.core.tabstop();
        let sw = self.core.shiftwidth();
        let expandtab = self.core.options.bool("expandtab");
        let start_column = self.block_vcols(region).start;
        self.without_change_marks(|e| {
            for row in start.row..=end.row {
                let line = e.core.lines()[row].clone();
                if line.is_empty() {
                    continue;
                }
                let Some(textcol) = block_shift_change_column(&line, start_column, tabstop, left)
                else {
                    continue;
                };
                e.mark_change(Pos::new(row, textcol));
                let next =
                    shift_block_line(&line, start_column, amount, left, sw, tabstop, expandtab);
                if next == line {
                    continue;
                }
                let lc: Vec<char> = line.chars().collect();
                let nc: Vec<char> = next.chars().collect();
                let mut prefix = 0;
                while prefix < lc.len() && prefix < nc.len() && lc[prefix] == nc[prefix] {
                    prefix += 1;
                }
                let mut suffix = 0;
                while suffix < lc.len() - prefix
                    && suffix < nc.len() - prefix
                    && lc[lc.len() - 1 - suffix] == nc[nc.len() - 1 - suffix]
                {
                    suffix += 1;
                }
                let mid: String = nc[prefix..nc.len() - suffix].iter().collect();
                e.replace(
                    Pos::new(row, prefix),
                    Pos::new(row, lc.len() - suffix),
                    &mid,
                )?;
            }
            Ok(())
        })
    }

    pub fn shift_rows(&mut self, top: usize, bottom: usize, amount: isize) -> VimResult {
        let sw = self.core.shiftwidth();
        let et = self.core.options.bool("expandtab");
        let ts = self.core.tabstop();
        let next: Vec<String> = self.core.lines()[top..=bottom]
            .iter()
            .map(|line| shift_line(line, amount, sw, et, ts))
            .collect();
        self.replace_lines(top, bottom, &next)
    }

    /// Whether the operator's motion or text object is forced linewise with `V`.
    fn forces_linewise(command: &Command) -> bool {
        let CommandKind::Operator { target, .. } = &command.kind else {
            return false;
        };
        match target {
            Target::Motion { force, .. } | Target::TextObject { force, .. } => {
                *force == Some(Force::Line)
            }
            Target::Line { .. } => false,
        }
    }

    /// Rewrites the rows from `top` that hold `before` as `after`. Formatting saves the lines for undo before it
    /// changes them, so the edits that rewrap them save no line for `U`.
    fn rewrap_lines(
        &mut self,
        top: usize,
        before: &[String],
        after: &[String],
        changes: &mut RewrapChanges,
        joined_rows: &HashSet<usize>,
    ) -> VimResult {
        let outer = self.core.saves_lines_for_u;
        self.core.saves_lines_for_u = false;
        let res = self.apply_rewrap(top, before, after, changes, joined_rows);
        self.core.saves_lines_for_u = outer;
        res
    }

    /// Marks the changes of the paragraphs before `paragraph` that were not marked yet.
    fn flush_rewrap_changes(&mut self, changes: &mut RewrapChanges, paragraph: usize) {
        while changes.flushed < paragraph {
            let marks = changes.paragraphs.get(changes.flushed).cloned();
            for pos in marks.into_iter().flatten() {
                self.mark_change(pos);
            }
            changes.flushed += 1;
        }
    }

    fn after_rewrap_join(&mut self, changes: &mut RewrapChanges, index: usize) {
        let paragraph = changes
            .join_paragraph
            .get(index)
            .copied()
            .unwrap_or(changes.paragraphs.len());
        self.flush_rewrap_changes(changes, paragraph);
        for pos in changes.joins.get(index).cloned().into_iter().flatten() {
            self.mark_change(pos);
        }
    }

    fn apply_rewrap(
        &mut self,
        top: usize,
        before: &[String],
        after: &[String],
        changes: &mut RewrapChanges,
        joined_rows: &HashSet<usize>,
    ) -> VimResult {
        let old_text = before.join("\n");
        let old_chars: Vec<char> = old_text.chars().collect();
        let gaps = rewrap_gaps(before, after);
        let is_indent = |gap: &Regap| {
            !gap.rejoined
                && !gap.text.is_empty()
                && !gap.text.contains('\n')
                && !old_chars[gap.from..gap.to].contains(&'\n')
                && (gap.from == 0 || old_chars[gap.from - 1] == '\n')
        };
        let (indents, others): (Vec<Regap>, Vec<Regap>) =
            gaps.into_iter().partition(|gap| is_indent(gap));
        let mut applied: Vec<(usize, isize)> = Vec::new();
        let mut joins = 0usize;
        for gap in others.iter().chain(indents.iter()) {
            let offset_after_applied = |offset: usize| {
                applied.iter().fold(offset as isize, |sum, &(to, delta)| {
                    if to <= offset { sum + delta } else { sum }
                }) as usize
            };
            let (mut start, mut end) = {
                let current = &self.core.lines()[top..];
                (
                    offset_to_pos(current, offset_after_applied(gap.from)),
                    offset_to_pos(current, offset_after_applied(gap.to)),
                )
            };
            start.row += top;
            end.row += top;
            let line_break = gap.text.find('\n');
            let joined =
                gap.rejoined && joined_rows.contains(&(top + offset_to_pos(before, gap.from).row));
            if joined {
                self.with_mark_motion(MarkMotion::Text, |e| e.replace(start, end, " "))?;
                self.after_rewrap_join(changes, joins);
                joins += 1;
                let kept = self.core.buffer().changes.last().copied();
                self.with_mark_motion(MarkMotion::Text, |e| {
                    e.replace(start, Pos::new(start.row, start.col + 1), "\n")
                })?;
                if let Some(k) = kept
                    && let Some(last) = self.core.buffer_mut().changes.last_mut()
                {
                    *last = k;
                }
            } else if start.row == end.row
                && let Some(lb) = line_break
            {
                let tail = gap.text[lb..].to_owned();
                let head = gap.text[..lb].to_owned();
                self.with_mark_motion(MarkMotion::Text, |e| e.replace(end, end, &tail))?;
                self.replace(start, end, &head)?;
            } else if is_indent(gap) {
                self.with_mark_motion(MarkMotion::None, |e| e.replace(start, end, &gap.text))?;
            } else if line_break.is_none()
                && gap.text.trim().is_empty()
                && start.row + 1 == end.row
                && start.col == char_len(&self.core.lines()[start.row])
            {
                self.with_joined_indent_marks(
                    start.row,
                    start.col,
                    end.col,
                    char_len(&gap.text),
                    |e| e.with_mark_motion(MarkMotion::Text, |e| e.replace(start, end, &gap.text)),
                )?;
            } else {
                self.with_mark_motion(MarkMotion::Text, |e| e.replace(start, end, &gap.text))?;
            }
            if line_break.is_some() && (!gap.rejoined || joined) {
                self.core.buffer_mut().line_undo = None;
            }
            applied.push((
                gap.to,
                char_len(&gap.text) as isize - (gap.to as isize - gap.from as isize),
            ));
            let old_breaks = old_chars[gap.from..gap.to]
                .iter()
                .filter(|&&c| c == '\n')
                .count();
            let new_breaks = gap.text.matches('\n').count();
            for _ in 0..old_breaks.saturating_sub(new_breaks) {
                self.after_rewrap_join(changes, joins);
                joins += 1;
            }
        }
        Ok(())
    }

    pub fn replace_lines(&mut self, top: usize, bottom: usize, next: &[String]) -> VimResult {
        let current = self.core.lines()[top..=bottom].to_vec();
        if current.len() == next.len() {
            for (i, line) in next.iter().enumerate() {
                if &current[i] != line {
                    self.replace(
                        Pos::new(top + i, 0),
                        Pos::new(top + i, char_len(&current[i])),
                        line,
                    )?;
                }
            }
            return Ok(());
        }
        let bottom_len = char_len(&self.core.lines()[bottom]);
        self.replace(
            Pos::new(top, 0),
            Pos::new(bottom, bottom_len),
            &next.join("\n"),
        )
    }
}
