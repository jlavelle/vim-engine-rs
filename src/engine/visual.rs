use crate::algebra::folds;
use crate::algebra::patch::MarkMotion;
use crate::algebra::view;
use crate::block::BlockOp;
use crate::chars::{col_after, next_col, prev_col, to_lower, to_upper, toggle_case};
use crate::doc::end_of_inserted;
use crate::keys::Key;
use crate::motions::MotionName;
use crate::motions::{Motion, Shape, first_non_blank, last_col};
use crate::parser::{Command, CommandKind, MotionId, OperatorId, Parsed, Target};
use crate::pos::{Pos, order_pos};
use crate::registers::RegisterKind;
use crate::textobjects::{Selection, select_text_object};
use crate::transforms::{fix_put_indent, increment_at};
use crate::utf8::{char_at, char_len, slice_chars, slice_to_char};
use crate::vimobjects::{ObjectMode, ObjectVisual, is_vim_object_key, vim_object};

use super::insert::StartInsertOptions;
use super::viewport::ScrollWhere;
use super::{
    BlockInsert, BlockInsertAt, CmdlineType, Host, LabelJumpResume, Mode, Region, Reselect,
    SELECT_DELETES, SELECT_LINES_AS_CHARACTERS, TypeaheadEntry, VimEngine, VimError, VimResult,
    Virtcol, VisualKind, VisualRepeat, VisualState, WANT_EOL, command_name, is_count_and_register,
    is_curswant_first, is_jump_motion, is_reselecting_action, is_search_motion,
    kind_after_text_object, motion_fold_open_reason,
};

impl<H: Host> VimEngine<H> {
    pub(crate) fn start_visual(&mut self, kind: VisualKind, count: Option<usize>) -> VimResult {
        self.core.visual_reselect = true;
        let anchor = self.core.cursor();
        if let (Some(c), Some(reselect)) = (count, self.core.reselect)
            && reselect.kind == VisualKind::ScreenLine
        {
            let down = self.keeping_want_col(|e| {
                e.screen_lines_away(1, (reselect.lines * c).saturating_sub(1))
            })?;
            let cursor = down.map_or(anchor, |m| m.pos);
            self.core.visual = Some(VisualState {
                kind: VisualKind::ScreenLine,
                anchor,
                cursor,
                to_eol: false,
                eol_from: None,
                eval_kind: None,
                unset: None,
                curswant: None,
                select: false,
            });
            self.core.set_cursor(cursor);
            return Ok(());
        }
        if let (Some(c), Some(reselect)) = (count, self.core.reselect) {
            self.sync_want_col();
            let base = self.want_col();
            let lines = self.core.lines();
            let row = if reselect.kind != VisualKind::Char || reselect.lines > 1 {
                (lines.len() - 1).min(anchor.row + reselect.lines * c - 1)
            } else {
                anchor.row
            };
            let line = &lines[row];
            let line_len = char_len(line);
            let at = |want: usize| self.col_at_in(row, line, want).min(line_len);
            let mut cursor = Pos::new(row, anchor.col.min(line_len));
            let mut want: Option<usize> = None;
            if reselect.kind == VisualKind::Char {
                let w = if reselect.lines <= 1 {
                    (base + reselect.vcol * c).saturating_sub(1)
                } else {
                    reselect.vcol
                };
                cursor.col = at(w);
            }
            let to_eol = reselect.vcol == WANT_EOL;
            if to_eol {
                want = Some(WANT_EOL);
                cursor.col = line_len;
            } else if reselect.kind == VisualKind::Block {
                let w = (base + reselect.vcol * c).saturating_sub(1);
                want = Some(w);
                cursor.col = at(w);
            }
            self.core.visual = Some(VisualState {
                kind: reselect.kind,
                anchor,
                cursor,
                to_eol,
                eol_from: None,
                eval_kind: None,
                unset: None,
                curswant: None,
                select: false,
            });
            self.core.set_cursor(cursor);
            if let Some(w) = want {
                self.set_want_col(w);
            } else {
                self.sync_want_col();
            }
            return Ok(());
        }
        let to_eol = !self.core.window().curswant_stale && self.core.window().want_col == WANT_EOL;
        self.core.visual = Some(VisualState {
            kind,
            anchor,
            cursor: anchor,
            to_eol,
            eol_from: None,
            eval_kind: None,
            unset: None,
            curswant: None,
            select: false,
        });
        let Some(c) = count.filter(|&c| c > 1) else {
            return Ok(());
        };
        if matches!(kind, VisualKind::Line | VisualKind::ScreenLine) {
            let id = if kind == VisualKind::Line {
                MotionId::Simple(MotionName::J)
            } else {
                MotionId::ScreenJ
            };
            if let Some(down) = self.eval_motion(id, Some(c - 1), None, false)? {
                self.core.set_cursor(down.pos);
                self.clamp_cursor();
                self.keep_want_col();
            }
        } else {
            let line = &self.core.lines()[anchor.row];
            let col = col_after(line, anchor.col, c - 1);
            self.core.set_cursor(Pos::new(anchor.row, col));
            if let Some(visual) = self.core.visual.as_mut() {
                visual.to_eol = false;
            }
        }
        let cursor = self.core.cursor();
        if let Some(visual) = self.core.visual.as_mut() {
            visual.cursor = cursor;
        }
        Ok(())
    }

    pub(crate) fn reselection(
        &mut self,
        visual: &VisualState,
        kind: VisualKind,
        to_eol: bool,
    ) -> Reselect {
        let (top, bottom) = order_pos(visual.anchor, visual.cursor);
        let screen_count =
            (kind == VisualKind::ScreenLine).then(|| self.screen_lines_from(top, bottom));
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
        let count =
            screen_count.unwrap_or_else(|| visual.anchor.row.abs_diff(visual.cursor.row) + 1);
        if to_eol {
            return Reselect {
                kind,
                lines: count,
                vcol: WANT_EOL,
            };
        }
        if kind == VisualKind::Block {
            let left = first(visual.anchor).min(first(visual.cursor));
            let right = last(visual.anchor).max(last(visual.cursor));
            return Reselect {
                kind,
                lines: count,
                vcol: right.saturating_sub(left) + 1,
            };
        }
        let (start, end) = order_pos(visual.anchor, visual.cursor);
        let vcol = if count <= 1 {
            last(end).saturating_sub(first(start)) + 1
        } else {
            last(end)
        };
        Reselect {
            kind,
            lines: count,
            vcol,
        }
    }

    pub(crate) fn reselect_visual(&mut self, select: bool) -> VimResult {
        if !self.has_previous_visual() {
            return Err(VimError::silent());
        }
        let Some(last) = self.core.buffer().last_visual.clone() else {
            return Err(VimError::silent());
        };
        let cur = self.core.cursor();
        let want = self.core.window().want_col;
        let current = self.core.visual.clone().map(|mut v| {
            v.cursor = cur;
            v.select = false;
            v.curswant = Some(want);
            v
        });
        let mut next = last.clone();
        next.eval_kind = None;
        next.select = select;
        self.core.visual = Some(next);
        self.core.visual_reselect = true;
        self.core.set_cursor(last.cursor);
        self.clamp_cursor();
        if let Some(curswant) = last.curswant {
            let window = self.core.window_mut();
            window.want_col = curswant;
            window.curswant_stale = false;
        }
        let lines = self.core.lines();
        let row = last.anchor.row;
        let col = last.anchor.col.min(char_len(&lines[row]));
        if let Some(vis) = self.core.visual.as_mut() {
            vis.anchor = Pos::new(row, col);
        }
        if let Some(prev) = current {
            let buf = self.core.buffer_mut();
            buf.visual_mode = Some(prev.kind);
            buf.last_visual = Some(prev);
        }
        Ok(())
    }

    pub fn exit_visual(&mut self) {
        let Some(vis) = self.core.visual.take() else {
            return;
        };
        if let Some(remembered) = self.core.remembered_visual.clone() {
            let buf = self.core.buffer_mut();
            buf.visual_mode = Some(remembered.kind);
            buf.last_visual = Some(remembered);
        } else if !self.core.repeating {
            let cursor = self.core.cursor();
            let want = self.core.window().want_col;
            let mode = vis.eval_kind.unwrap_or(vis.kind);
            let mut last = vis;
            last.cursor = cursor;
            last.select = false;
            last.curswant = Some(want);
            if let Some(kind) = self.core.restore_visual_mode_on_exit.take() {
                last.kind = kind;
            }
            let buf = self.core.buffer_mut();
            buf.last_visual = Some(last);
            buf.visual_mode = Some(mode);
        }
        let stale = self.core.window().curswant_stale;
        self.clamp_cursor();
        self.core.window_mut().curswant_stale = stale;
    }

    pub fn visual_region(&mut self) -> Option<Region> {
        let (kind, anchor, cursor) = {
            let vis = self.core.visual.as_ref()?;
            (vis.kind, vis.anchor, self.core.cursor())
        };
        if kind == VisualKind::ScreenLine {
            return Some(self.screen_line_region(anchor, cursor));
        }
        let vis = self.core.visual.as_ref()?;
        let lines = self.core.lines();
        let cur = self.core.cursor();
        let (start, end) = order_pos(vis.anchor, cur);
        match vis.kind {
            VisualKind::Line | VisualKind::ScreenLine => Some(Region::Line {
                start: Pos::new(start.row, 0),
                end: Pos::new(end.row, 0),
            }),
            VisualKind::Block => Some(self.block_region(
                vis.anchor,
                cur,
                vis.to_eol || self.core.window().want_col == WANT_EOL,
            )),
            VisualKind::Char => {
                let end_len = char_len(&lines[end.row]);
                let stop = if end.col >= end_len && end.row + 1 < lines.len() {
                    Pos::new(end.row + 1, 0)
                } else {
                    Pos::new(end.row, col_after(&lines[end.row], end.col, 1).min(end_len))
                };
                Some(Region::Char {
                    start,
                    end: stop,
                    lines: false,
                })
            }
        }
    }

    pub(crate) fn execute_visual(&mut self, command: &Command) -> VimResult {
        let name = command_name(command);
        let select_lines = name.is_some_and(|n| SELECT_LINES_AS_CHARACTERS.contains(&n));
        if let Some(vis) = self.core.visual.as_ref()
            && vis.select
            && vis.kind == VisualKind::Line
            && select_lines
        {
            self.select_lines_as_characters();
            let res = self.execute_visual(command);
            self.core.remembered_visual = None;
            return res;
        }
        let mut selected;
        let mut command = command;
        if self.core.visual.as_ref().is_some_and(|v| v.select)
            && name.is_some_and(|n| SELECT_DELETES.contains(&n))
        {
            selected = command.clone();
            selected.register = self.core.select_register;
            command = &selected;
        }
        let operates = matches!(command.kind, CommandKind::Operator { .. })
            || matches!(&command.kind, CommandKind::Action { action, .. } if is_reselecting_action(action));
        let res = self.execute_visual_command(command);
        if operates && self.core.visual.is_none() {
            self.sync_want_col();
        }
        res
    }

    fn execute_visual_command(&mut self, command: &Command) -> VimResult {
        let Some(visual_snapshot) = self.core.visual.clone() else {
            return Err(VimError::silent());
        };
        self.core.op_start = None;

        match &command.kind {
            CommandKind::Motion {
                motion: typed_motion,
                arg,
            } => {
                let effective = self.effective_motion(*typed_motion);
                let motion = &effective;
                if matches!(motion, MotionId::Slash | MotionId::Question) && arg.is_none() {
                    let kind = if *motion == MotionId::Slash {
                        CmdlineType::SearchForward
                    } else {
                        CmdlineType::SearchBackward
                    };
                    self.open_cmdline_ex(kind, "", None, command.count, None);
                    return Ok(());
                }
                if matches!(motion, MotionId::Gn | MotionId::BigGn) {
                    let _ = self.want_col();
                    let Some((anchor, cursor)) = self.current_search(
                        command.count.unwrap_or(1),
                        *motion == MotionId::Gn,
                        Some(visual_snapshot.anchor),
                    )?
                    else {
                        return Err(VimError::silent());
                    };
                    self.core.set_cursor(cursor);
                    let cur = self.core.cursor();
                    let to_eol = self.core.window().want_col == WANT_EOL;
                    if let Some(vis) = self.core.visual.as_mut() {
                        vis.kind = VisualKind::Char;
                        vis.anchor = anchor;
                        vis.cursor = cur;
                    }
                    self.keep_want_col();
                    if let Some(vis) = self.core.visual.as_mut() {
                        vis.to_eol = to_eol;
                    }
                    return Ok(());
                }
                if Self::needs_jump_label(*motion, arg.as_deref()) {
                    let prefix = arg.as_deref().unwrap_or("");
                    return self.start_jump(prefix, LabelJumpResume::Visual(command.clone()));
                }
                let m = self.eval_motion(*motion, command.count, arg.as_deref(), false)?;
                self.note_motion_shape(*motion, m.as_ref());
                let Some(m) = m else {
                    if matches!(
                        motion,
                        MotionId::ScreenDollar
                            | MotionId::Simple(
                                crate::motions::MotionName::Dollar
                                    | crate::motions::MotionName::GUnderscore
                            )
                    ) {
                        self.set_want_col(WANT_EOL);
                        let cur = self.core.cursor();
                        if let Some(vis) = self.core.visual.as_mut() {
                            if !vis.to_eol {
                                vis.eol_from = Some(cur);
                            }
                            vis.to_eol = true;
                        }
                    } else if is_curswant_first(*motion) {
                        self.sync_want_col();
                        if let Some(vis) = self.core.visual.as_mut() {
                            vis.to_eol = false;
                        }
                    }
                    return Err(VimError::silent());
                };
                if is_jump_motion(*motion) && !m.failed {
                    self.push_jump(None);
                }
                self.core.set_cursor(m.pos);
                let landed_on_line_break = is_search_motion(*motion)
                    && m.pos.col >= char_len(&self.core.lines()[m.pos.row]);
                self.clamp_cursor();
                self.update_want_col(*motion, command.count);
                self.invalidate_virtcol_after_g_caret(command);
                if landed_on_line_break {
                    let len = char_len(&self.core.lines()[m.pos.row]);
                    self.core.set_cursor(Pos::new(m.pos.row, len));
                }
                let cur = self.core.cursor();
                if let Some(vis) = self.core.visual.as_mut() {
                    vis.cursor = cur;
                }
                if m.failed {
                    return Err(VimError::silent());
                }
                self.reveal_cursor(motion_fold_open_reason(command, *motion));
                return Ok(());
            }
            CommandKind::Action { action, .. } if self.has_custom_action(action) => {
                self.run_custom_action(action, command)?;
                return Ok(());
            }
            CommandKind::TextObject { inner, key } => {
                if is_vim_object_key(*key) {
                    let result = vim_object(
                        self.core.lines(),
                        *key,
                        *inner,
                        command.count.unwrap_or(1),
                        self.core.cursor(),
                        Some(ObjectVisual {
                            anchor: visual_snapshot.anchor,
                            mode: match visual_snapshot.kind {
                                VisualKind::Char => ObjectMode::Char,
                                VisualKind::Line | VisualKind::ScreenLine => ObjectMode::Line,
                                VisualKind::Block => ObjectMode::Block,
                            },
                        }),
                    );
                    for at in result.jumps {
                        self.push_jump(Some(at));
                    }
                    self.core.set_cursor(result.cursor);
                    let cur = self.core.cursor();
                    if let Some(vis) = self.core.visual.as_mut() {
                        if let Some(a) = result.anchor {
                            vis.anchor = a;
                        }
                        if let Some(k) = result.mode {
                            vis.kind = match k {
                                ObjectMode::Char => VisualKind::Char,
                                ObjectMode::Line
                                    if visual_snapshot.kind == VisualKind::ScreenLine =>
                                {
                                    VisualKind::ScreenLine
                                }
                                ObjectMode::Line => VisualKind::Line,
                                ObjectMode::Block => VisualKind::Block,
                            };
                        }
                        vis.cursor = cur;
                        vis.to_eol = false;
                    }
                    self.sync_want_col();
                    if !result.ok {
                        return Err(VimError::silent());
                    }
                    return Ok(());
                }
                let cur = self.core.cursor();
                let selection = if visual_snapshot.anchor == cur {
                    None
                } else {
                    Some(Selection {
                        anchor: visual_snapshot.anchor,
                        cursor: cur,
                    })
                };
                let Some(range) = select_text_object(
                    self.core.lines(),
                    cur,
                    *inner,
                    *key,
                    command.count.unwrap_or(1),
                    selection,
                ) else {
                    return Err(VimError::silent());
                };
                let next_kind = kind_after_text_object(*key, visual_snapshot.kind);
                let backward = selection.is_some_and(|s| s.cursor < s.anchor);
                let mut end = if range.end.col == 0 && range.end.row > range.start.row {
                    Pos::new(
                        range.end.row - 1,
                        char_len(&self.core.lines()[range.end.row - 1]),
                    )
                } else {
                    Pos::new(range.end.row, range.end.col.saturating_sub(1))
                };
                if range.linewise {
                    end = Pos::new(
                        if range.end.col == 0 && range.end.row > range.start.row {
                            range.end.row - 1
                        } else {
                            range.end.row
                        },
                        0,
                    );
                }
                let (new_anchor, new_cursor) = if backward {
                    (end, range.start)
                } else {
                    (range.start, end)
                };
                self.core.set_cursor(new_cursor);
                let cur = self.core.cursor();
                if let Some(vis) = self.core.visual.as_mut() {
                    vis.kind = next_kind;
                    vis.anchor = new_anchor;
                    vis.cursor = cur;
                    vis.to_eol = false;
                }
                return Ok(());
            }
            _ => {}
        }

        let region = self.visual_region().ok_or_else(VimError::silent)?;
        let operates_on_region = matches!(command.kind, CommandKind::Operator { .. })
            || matches!(&command.kind, CommandKind::Action { action, .. } if is_reselecting_action(action));
        if matches!(region, Region::Block { .. }) && operates_on_region {
            self.advance_virtcol_to_block(region);
        }
        let (first_selected, last_selected) =
            order_pos(visual_snapshot.anchor, visual_snapshot.cursor);
        let repeat_rows = if visual_snapshot.kind == VisualKind::ScreenLine {
            self.screen_lines_from(first_selected, last_selected)
        } else {
            last_selected.row - first_selected.row + 1
        };
        let repeat = VisualRepeat {
            kind: visual_snapshot.kind,
            rows: repeat_rows,
            cols: self.repeat_columns(region, first_selected, last_selected),
            to_eol: visual_snapshot.to_eol,
            append_after: false,
        };
        let as_lines = Region::Line {
            start: Pos::new(first_selected.row, 0),
            end: Pos::new(last_selected.row, 0),
        };
        let single_row =
            region.kind() != VisualKind::Line && region.start().row == region.end().row;
        let named = match &command.kind {
            CommandKind::Action { action, .. } => Some(action.as_str()),
            _ => None,
        };
        let screen_lines = visual_snapshot.kind == VisualKind::ScreenLine;
        let made_linewise = named.is_some_and(|a| {
            a == "R"
                || a == "S"
                || (visual_snapshot.kind != VisualKind::Block
                    && !screen_lines
                    && matches!(a, "X" | "D" | "Y" | "C" | "I" | "A"))
        });
        let line_area = if screen_lines { region } else { as_lines };
        if made_linewise && let Some(vis) = self.core.visual.as_mut() {
            vis.eval_kind = Some(VisualKind::Line);
        }
        let pending_operator = matches!(command.kind, CommandKind::Operator { .. })
            || named.is_some_and(is_reselecting_action);
        if pending_operator {
            self.core.operator_shape = if made_linewise || visual_snapshot.kind == VisualKind::Line
            {
                Shape::Line
            } else if screen_lines {
                Shape::ScreenLine
            } else {
                Shape::Inclusive
            };
            let kind = if made_linewise {
                VisualKind::Line
            } else {
                visual_snapshot.kind
            };
            self.record_operator_vcols(region, kind, matches!(named, Some("C" | "D")));
        }
        let repeating = self.core.repeating;
        if repeating
            && matches!(named, Some("A" | "I"))
            && self.core.buffer().visual_mode != Some(VisualKind::Block)
        {
            self.core.stale_visual_mode = self.core.buffer().visual_mode;
        } else if !repeating && pending_operator {
            self.core.restore_visual_mode_on_exit = if made_linewise {
                None
            } else {
                self.core.stale_visual_mode
            };
            self.core.stale_visual_mode = None;
        }
        if !repeating && pending_operator {
            let kind = if made_linewise {
                VisualKind::Line
            } else {
                visual_snapshot.kind
            };
            let to_eol = visual_snapshot.to_eol
                || (visual_snapshot.kind == VisualKind::Block && matches!(named, Some("C" | "D")));
            self.core.reselect = Some(self.reselection(&visual_snapshot, kind, to_eol));
        }

        let linewise_yank_cursor = if screen_lines && region.kind() == VisualKind::Char {
            region.start()
        } else {
            let anchor = Pos::new(
                visual_snapshot.anchor.row,
                if self.core.repeating {
                    visual_snapshot.anchor.col
                } else {
                    0
                },
            );
            if anchor < visual_snapshot.cursor {
                anchor
            } else {
                visual_snapshot.cursor
            }
        };

        if let CommandKind::Operator { op, .. } = &command.kind {
            let cur = self.core.cursor();
            let low = if screen_lines {
                region.start()
            } else {
                order_pos(
                    if visual_snapshot.kind == VisualKind::Line {
                        Pos::new(visual_snapshot.anchor.row, 0)
                    } else {
                        visual_snapshot.anchor
                    },
                    cur,
                )
                .0
            };
            self.core.visual_op_start = if visual_snapshot.kind == VisualKind::Block {
                None
            } else {
                Some(low)
            };
            self.exit_visual();
            let small = region.kind() != VisualKind::Line && region.start().row == region.end().row;
            let is_linewise_op = matches!(
                op,
                OperatorId::Comment
                    | OperatorId::Format
                    | OperatorId::FormatKeep
                    | OperatorId::Reindent
                    | OperatorId::ShiftLeft
                    | OperatorId::ShiftRight
                    | OperatorId::Filter
                    | OperatorId::FoldCreate
            );
            let block_shift = region.kind() == VisualKind::Block
                && matches!(op, OperatorId::ShiftLeft | OperatorId::ShiftRight);
            let linewise = region.kind() == VisualKind::Line || (is_linewise_op && !block_shift);
            self.core.op_start = if !linewise {
                None
            } else if region.kind() == VisualKind::Line {
                Some(linewise_yank_cursor)
            } else {
                Some(region.start())
            };
            let target_reg = if is_linewise_op && !block_shift {
                as_lines
            } else {
                region
            };
            self.apply_operator(*op, target_reg, command, small, true)?;
            if *op == OperatorId::Yank && region.kind() == VisualKind::Line {
                self.core.set_cursor(linewise_yank_cursor);
            }
            if let Some(ins) = self.core.insert.as_mut() {
                ins.visual_repeat = Some(repeat);
            } else if !matches!(
                op,
                OperatorId::Yank | OperatorId::Filter | OperatorId::FoldCreate
            ) {
                self.record_change(command.clone(), Some(repeat));
            }
            return Ok(());
        }

        let CommandKind::Action { action, arg, .. } = &command.kind else {
            return Err(VimError::silent());
        };
        let action = action.as_str();
        match action {
            "zo" | "zO" | "zc" | "zC" | "zd" | "zD" => {
                let cur = self.core.cursor();
                let (low, high) = order_pos(visual_snapshot.anchor, cur);
                let (start, _) = order_pos(
                    if visual_snapshot.kind == VisualKind::Line {
                        Pos::new(visual_snapshot.anchor.row, 0)
                    } else {
                        visual_snapshot.anchor
                    },
                    cur,
                );
                let first = low.row;
                let last = high.row;
                self.exit_visual();
                if action == "zd" || action == "zD" {
                    self.require_manual_folds(
                        "E351: Cannot delete fold with current 'foldmethod'",
                    )?;
                    let level = self.core.options.usize_opt("foldlevel");
                    let forest =
                        folds::remove_range(&self.folds_of(), first, last, action == "zD", level);
                    self.set_folds(forest);
                } else {
                    if action == "zc" || action == "zC" {
                        self.core.options.set("foldenable", true);
                    }
                    let level = self.core.options.usize_opt("foldlevel");
                    let enabled = self.core.options.bool("foldenable");
                    let (forest, found) = folds::operate_range(
                        &self.folds_of(),
                        first,
                        last,
                        action == "zo" || action == "zO",
                        action == "zO" || action == "zC",
                        level,
                        enabled,
                    );
                    if found {
                        self.fold_state_mut(self.core.focused_window).manual = true;
                    }
                    self.set_folds(forest);
                }
                self.core.set_cursor(start);
                self.sync_want_col();
                Ok(())
            }
            "o" | "O" => {
                if let Some(vis) = self.core.visual.as_mut() {
                    vis.to_eol = false;
                }
                if action == "O" && visual_snapshot.kind == VisualKind::Block {
                    let tabstop = self.core.tabstop();
                    let cur = self.core.cursor();
                    let lines = self.core.lines();
                    let first_col = |p: Pos| view::display_column(&lines[p.row], p.col, tabstop);
                    let last_dcol = |p: Pos| {
                        let line = &lines[p.row];
                        if p.col >= char_len(line) {
                            first_col(p)
                        } else {
                            view::display_column(line, p.col + 1, tabstop).saturating_sub(1)
                        }
                    };
                    let left = first_col(visual_snapshot.anchor).min(first_col(cur));
                    let right = last_dcol(visual_snapshot.anchor).max(last_dcol(cur));
                    let at = |r: usize, c: usize| {
                        view::column_at(&lines[r], c, tabstop).min(char_len(&lines[r]))
                    };
                    let cursor_before = cur.col;
                    let mut want = right;
                    let mut new_anchor = Pos::new(
                        visual_snapshot.anchor.row,
                        at(visual_snapshot.anchor.row, left),
                    );
                    let mut new_cursor = Pos::new(cur.row, at(cur.row, right));
                    if new_cursor.col == cursor_before {
                        want = left;
                        new_anchor = Pos::new(
                            visual_snapshot.anchor.row,
                            at(visual_snapshot.anchor.row, right),
                        );
                        new_cursor = Pos::new(cur.row, at(cur.row, left));
                    }
                    self.core.set_cursor(new_cursor);
                    let c = self.core.cursor();
                    if let Some(vis) = self.core.visual.as_mut() {
                        vis.anchor = new_anchor;
                        vis.cursor = c;
                    }
                    self.set_want_col(want);
                    return Ok(());
                }
                let anchor = visual_snapshot.anchor;
                let cur = self.core.cursor();
                self.core.set_cursor(anchor);
                let new_cur = self.core.cursor();
                if let Some(vis) = self.core.visual.as_mut() {
                    vis.anchor = cur;
                    vis.cursor = new_cur;
                }
                self.sync_want_col();
                Ok(())
            }
            "v" | "V" | "<C-v>" | "gh" | "gH" | "g<C-h>" | "g<BS>" => {
                let kind = self.visual_kind_of(action);
                if let Some(vis) = self.core.visual.as_mut() {
                    vis.select = action.starts_with('g');
                }
                if visual_snapshot.kind == kind {
                    self.exit_visual();
                } else if let Some(vis) = self.core.visual.as_mut() {
                    vis.kind = kind;
                }
                Ok(())
            }
            "q" => {
                let register = arg.as_deref().and_then(|s| s.chars().next());
                self.toggle_recording(register)
            }
            "gv" => self.reselect_visual(false),
            "gV" => {
                self.core.visual_reselect = false;
                Ok(())
            }
            "<Esc>" | "<C-c>" => {
                self.exit_visual();
                self.sync_want_col();
                Ok(())
            }
            ":" => {
                self.exit_visual();
                self.core.set_cursor(region.start());
                self.sync_want_col();
                self.open_cmdline_ex(CmdlineType::Ex, "'<,'>", None, None, None);
                Ok(())
            }
            "x" | "<Del>" => {
                if region.kind() == VisualKind::Line {
                    self.core.op_start = Some(linewise_yank_cursor);
                }
                self.exit_visual();
                self.apply_operator(OperatorId::Delete, region, command, single_row, false)?;
                self.finish_visual(command, repeat);
                Ok(())
            }
            "X" | "D" => {
                self.exit_visual();
                if visual_snapshot.kind == VisualKind::Block {
                    let target = if action == "D" {
                        region.reaching_line_ends()
                    } else {
                        region
                    };
                    self.apply_operator(OperatorId::Delete, target, command, single_row, false)?;
                } else {
                    self.core.op_start = Some(linewise_yank_cursor);
                    self.apply_operator(OperatorId::Delete, as_lines, command, false, true)?;
                }
                self.finish_visual(command, repeat);
                Ok(())
            }
            "Y" => {
                self.exit_visual();
                let target = if visual_snapshot.kind == VisualKind::Block {
                    region
                } else {
                    as_lines
                };
                self.apply_operator(OperatorId::Yank, target, command, false, false)?;
                if visual_snapshot.kind != VisualKind::Block {
                    self.core.set_cursor(linewise_yank_cursor);
                }
                Ok(())
            }
            "s" => {
                self.exit_visual();
                self.apply_operator(OperatorId::Change, region, command, single_row, false)?;
                if let Some(ins) = self.core.insert.as_mut() {
                    ins.visual_repeat = Some(repeat);
                }
                Ok(())
            }
            "C" | "R" | "S" => {
                self.exit_visual();
                if visual_snapshot.kind == VisualKind::Block && action == "C" {
                    self.apply_operator(
                        OperatorId::Change,
                        region.reaching_line_ends(),
                        command,
                        single_row,
                        true,
                    )?;
                } else {
                    self.core.op_start = Some(linewise_yank_cursor);
                    let target = if action == "C" { line_area } else { as_lines };
                    self.apply_operator(OperatorId::Change, target, command, false, true)?;
                }
                if let Some(ins) = self.core.insert.as_mut() {
                    ins.visual_repeat = Some(repeat);
                }
                Ok(())
            }
            "J" | "gJ" => {
                self.exit_visual();
                let joined = (as_lines.end().row - as_lines.start().row + 1).max(2);
                self.core.set_cursor(
                    if visual_snapshot.kind == VisualKind::Line || screen_lines {
                        linewise_yank_cursor
                    } else {
                        region.start()
                    },
                );
                if as_lines.start().row + joined <= self.core.lines().len() {
                    self.save_for_undo(as_lines.start().row, joined)?;
                }
                self.record_change(command.clone(), Some(repeat));
                self.join_rows(as_lines.start().row, joined, action == "J")?;
                self.finish_visual(command, repeat);
                Ok(())
            }
            "u" | "U" | "~" => {
                let linewise_cursor =
                    (region.kind() == VisualKind::Line).then_some(linewise_yank_cursor);
                self.exit_visual();
                self.core
                    .set_cursor(linewise_cursor.unwrap_or(region.start()));
                self.saving_lines_for_u(region, |e| {
                    e.map_segments_marked(
                        region,
                        |t| match action {
                            "u" => to_lower(t),
                            "U" => to_upper(t),
                            _ => toggle_case(t),
                        },
                        false,
                    )
                })?;
                self.core
                    .set_cursor(linewise_cursor.unwrap_or(region.start()));
                let mark_start = if linewise_cursor.is_some() {
                    region.start()
                } else {
                    self.core.cursor()
                };
                let mark_end = self.region_last(region, true);
                self.set_change_marks(mark_start, mark_end);
                self.finish_visual(command, repeat);
                Ok(())
            }
            "r" => {
                self.exit_visual();
                if self.buffer_empty()
                    || (region.kind() == VisualKind::Char && region.start() == region.end())
                {
                    self.core.set_cursor(region.start());
                    let start = region.start();
                    if start.col >= char_len(&self.core.lines()[start.row]) {
                        self.core.past_end_at = Some(start);
                    }
                    self.finish_visual(command, repeat);
                    return Ok(());
                }
                let ch = arg.as_deref().unwrap_or("");
                self.core.set_cursor(if region.kind() == VisualKind::Line {
                    linewise_yank_cursor
                } else {
                    region.start()
                });
                let mut last = region.start();
                self.saving_lines_for_u(region, |e| {
                    last = e.replace_region(region, ch)?;
                    Ok(())
                })?;
                self.core.set_cursor(region.start());
                let cur = self.core.cursor();
                self.set_change_marks(cur, last);
                self.finish_visual(command, repeat);
                Ok(())
            }
            "p" | "P" | "gp" | "gP" | "]p" | "[p" | "]P" | "[P" => {
                self.exit_visual();
                let put_res = self.visual_put(
                    region,
                    command.register,
                    VisualPut {
                        keep_register: action == "P",
                        count: command.count.unwrap_or(1),
                        cursor_after: action.starts_with('g'),
                        backward: action.starts_with('[') || action.ends_with('P'),
                        indent: action.starts_with('[') || action.starts_with(']'),
                    },
                );
                self.record_change(
                    Command {
                        keys: command.keys.clone(),
                        count: None,
                        register: if action == "P" { Some('_') } else { None },
                        kind: CommandKind::Operator {
                            op: OperatorId::Delete,
                            target: Target::Line { force: None },
                            surround: None,
                        },
                    },
                    Some(repeat),
                );
                put_res
            }
            "I" | "A" => {
                self.exit_visual();
                if visual_snapshot.kind != VisualKind::Block {
                    return self.insert_around_selection(action, &visual_snapshot, command, repeat);
                }
                let append = action == "A";
                let to_eol = visual_snapshot.to_eol;
                let first_len = char_len(&self.core.lines()[region.start().row]);
                let first = self.block_row(region, region.start().row, true, BlockOp::Append);
                let start_col = if !append {
                    region.start().col
                } else if to_eol {
                    first_len
                } else {
                    first.textcol + first.textlen
                };
                if append && !to_eol && first.is_short && first.endspaces > 0 {
                    for i in 0..first.endspaces {
                        let at = Pos::new(region.start().row, first_len + i);
                        self.replace(at, at, " ")?;
                    }
                }
                let padded = if append && !to_eol && first.is_short {
                    first_len + first.endspaces
                } else {
                    start_col
                };
                self.core.set_cursor(Pos::new(region.start().row, padded));
                let rows = self.rows_reaching(region.start().row, region.end().row, padded);
                self.start_insert(StartInsertOptions {
                    command: Some(command.clone()),
                    count: command.count.unwrap_or(1),
                    block: Some(BlockInsert {
                        top: region.start().row,
                        bottom: region.end().row,
                        col: padded,
                        left: region.start().col,
                        append,
                        to_eol,
                        rows,
                        change: false,
                        at: None,
                        region: Some(region),
                    }),
                    ..Default::default()
                })?;
                if let Some(ins) = self.core.insert.as_mut() {
                    ins.visual_repeat = Some(repeat);
                }
                Ok(())
            }
            "<C-a>" | "<C-x>" | "g<C-a>" | "g<C-x>" => {
                let inc_start = if region.kind() == VisualKind::Line {
                    linewise_yank_cursor
                } else {
                    region.start()
                };
                self.exit_visual();
                self.core.set_cursor(inc_start);
                self.open_undo_step(Some(region.start()))?;
                self.save_for_undo(
                    region.start().row,
                    region.end().row - region.start().row + 1,
                )?;
                let step = if action.contains('a') { 1i64 } else { -1i64 }
                    * command.count.unwrap_or(1) as i64;
                let progressive = action.starts_with('g');
                let mut n = 0i64;
                let mut first_change: Option<Pos> = None;
                let mut last_change: Option<Pos> = None;
                self.saving_lines_for_u(region, |e| {
                    e.without_change_marks(|e| -> VimResult {
                        let segments = e.block_segments(region);
                        let formats = e.nr_formats();
                        for s in segments {
                            let line = e.core.lines()[s.row].clone();
                            let end = if visual_snapshot.to_eol && region.kind() == VisualKind::Char
                            {
                                char_len(&line)
                            } else {
                                s.end
                            };
                            let within = slice_chars(&line, s.start, s.end);
                            let number_like = if formats.alpha {
                                within.chars().any(|c| c.is_ascii_alphanumeric())
                            } else {
                                within.chars().any(|c| c.is_ascii_digit())
                            };
                            if !number_like {
                                continue;
                            }
                            let slice = slice_chars(&line, s.start, end).to_owned();
                            n += 1;
                            let delta = if progressive { step * n } else { step };
                            let Some(res) = increment_at(&slice, 0, delta, formats) else {
                                continue;
                            };
                            e.replace(Pos::new(s.row, s.start), Pos::new(s.row, end), &res.line)?;
                            let keeps_sign = char_at(&slice, res.start) == Some('-')
                                && char_at(&res.line, res.start) == Some('-');
                            let first = res.start + usize::from(keeps_sign);
                            let inserted = (res.col + 1).saturating_sub(first) as isize;
                            let deleted = inserted
                                - (char_len(&res.line) as isize - char_len(&slice) as isize);
                            if first_change.is_none() {
                                first_change = Some(Pos::new(s.row, s.start + first));
                            }
                            last_change = Some(Pos::new(s.row, s.start + res.col));
                            e.mark_change(Pos::new(s.row, s.start + first + 1));
                            e.mark_change(Pos::new(s.row, s.start + first));
                            if deleted > 1 {
                                e.mark_change(Pos::new(
                                    s.row,
                                    (s.start + first) + inserted.max(0) as usize,
                                ));
                            }
                        }
                        Ok(())
                    })
                })?;
                if let (Some(fc), Some(lc)) = (first_change, last_change) {
                    self.mark_change(Pos::new(region.start().row, 0));
                    self.set_change_marks(fc, lc);
                }
                self.core.set_cursor(region.start());
                self.finish_visual(command, repeat);
                Ok(())
            }
            "@" => {
                let name = arg
                    .as_deref()
                    .and_then(|s| s.chars().next())
                    .ok_or_else(VimError::silent)?;
                self.execute_register(name, command.count.unwrap_or(1))
            }
            "<C-e>" | "<C-y>" => {
                let d = command.count.unwrap_or(1) as isize;
                self.scroll_lines(if action == "<C-e>" { d } else { -d });
                let c = self.core.cursor();
                if let Some(vis) = self.core.visual.as_mut() {
                    vis.cursor = c;
                }
                Ok(())
            }
            "<C-d>" | "<C-u>" => {
                self.page_scroll(if action == "<C-d>" { 1 } else { -1 }, command.count, true)?;
                let c = self.core.cursor();
                if let Some(vis) = self.core.visual.as_mut() {
                    vis.cursor = c;
                }
                Ok(())
            }
            "<C-f>" | "<C-b>" => {
                let d = if action == "<C-f>" { 1 } else { -1 };
                self.page_scroll(d, Some(command.count.unwrap_or(1)), false)?;
                let c = self.core.cursor();
                if let Some(vis) = self.core.visual.as_mut() {
                    vis.cursor = c;
                }
                Ok(())
            }
            "zz" | "zt" | "zb" => {
                let w = match action {
                    "zz" => ScrollWhere::Middle,
                    "zt" => ScrollWhere::Top,
                    _ => ScrollWhere::Bottom,
                };
                self.scroll_cursor_to(w, None, false);
                Ok(())
            }
            "g<C-g>" => {
                let text = self.region_text(region).text;
                let words = text.split_whitespace().count();
                let bytes = text.len();
                self.set_message(&format!(
                    "Selected {} Lines; {words} Words; {bytes} Bytes",
                    repeat.rows
                ));
                Ok(())
            }
            "gI" => {
                let r = self.core.cursor().row;
                self.core.set_cursor(Pos::new(r, 0));
                let c = self.core.cursor();
                if let Some(vis) = self.core.visual.as_mut() {
                    vis.cursor = c;
                }
                self.sync_want_col();
                Err(VimError::silent())
            }
            _ => Err(VimError::silent()),
        }
    }

    fn finish_visual(&mut self, command: &Command, repeat: VisualRepeat) {
        if self.core.visual.is_some() {
            self.exit_visual();
        }
        self.record_change(command.clone(), Some(repeat));
    }

    fn insert_around_selection(
        &mut self,
        action: &str,
        visual: &VisualState,
        command: &Command,
        selected: VisualRepeat,
    ) -> VimResult {
        let mut repeat = selected;
        if self.core.repeating {
            let row = if action == "I" {
                visual.anchor.row.min(visual.cursor.row)
            } else {
                visual.anchor.row.max(visual.cursor.row)
            };
            let line = &self.core.lines()[row];
            let line_len = char_len(line);
            let after = action == "A"
                && self.core.repeated_visual.is_some_and(|rv| rv.append_after)
                && line_len > 0;
            let limit = if after { line_len } else { last_col(line) };
            let col = (visual.anchor.col + usize::from(after)).min(limit);
            self.core.set_cursor(Pos::new(row, col));
            self.start_insert(StartInsertOptions {
                command: Some(command.clone()),
                count: command.count.unwrap_or(1),
                ..Default::default()
            })?;
            if let Some(ins) = self.core.insert.as_mut() {
                ins.visual_repeat = Some(self.core.repeated_visual.unwrap_or(repeat));
            }
            return Ok(());
        }
        let anchor = Pos::new(visual.anchor.row, 0);
        let (start, end) = if anchor < visual.cursor {
            (anchor, visual.cursor)
        } else {
            (visual.cursor, anchor)
        };
        if visual.kind == VisualKind::ScreenLine {
            return self.insert_around_screen_lines(action, visual, command, repeat);
        }
        if action == "I" {
            self.core.set_cursor(start);
        } else {
            let lines = self.core.lines();
            let line = &lines[end.row];
            let line_len = char_len(line);
            let col = end.col.min(last_col(line));
            let after =
                line_len > 0 && self.core.operator_vcols.start != self.core.operator_vcols.end;
            let target_col = if after {
                line_len.min(next_col(line, col))
            } else {
                col
            };
            self.core.set_cursor(Pos::new(end.row, target_col));
            repeat.append_after = after;
        }
        self.start_insert(StartInsertOptions {
            command: Some(command.clone()),
            count: command.count.unwrap_or(1),
            ..Default::default()
        })?;
        if let Some(ins) = self.core.insert.as_mut() {
            repeat.kind = VisualKind::Line;
            ins.visual_repeat = Some(repeat);
        }
        Ok(())
    }

    fn insert_around_screen_lines(
        &mut self,
        action: &str,
        visual: &VisualState,
        command: &Command,
        repeat: VisualRepeat,
    ) -> VimResult {
        let (first, last) = order_pos(visual.anchor, visual.cursor);
        let (top, bottom) = (first.row, last.row);
        let append = action == "A";
        let col = if !append {
            self.screen_first_non_blank(first)
        } else if top == bottom {
            self.screen_line_end(last)
        } else {
            char_len(&self.core.lines()[top])
        };
        self.core.set_cursor(Pos::new(top, col));
        let block = (bottom > top).then(|| BlockInsert {
            top,
            bottom,
            col,
            left: col,
            append,
            to_eol: append,
            rows: (top..=bottom).collect(),
            change: false,
            at: Some(if append {
                BlockInsertAt::End
            } else {
                BlockInsertAt::FirstNonBlank
            }),
            region: None,
        });
        self.start_insert(StartInsertOptions {
            command: Some(command.clone()),
            count: command.count.unwrap_or(1),
            block,
            ..Default::default()
        })?;
        if let Some(ins) = self.core.insert.as_mut() {
            ins.visual_repeat = Some(repeat);
        }
        Ok(())
    }

    fn visual_put(
        &mut self,
        region: Region,
        register_name: Option<char>,
        options: VisualPut,
    ) -> VimResult {
        let VisualPut {
            keep_register,
            count,
            cursor_after,
            backward,
            indent,
        } = options;
        self.open_undo_step(Some(region.start()))?;
        let reg = register_name.unwrap_or('"');
        let value = self.read_register(reg);
        let deleted = self.region_text(region);
        let line_count_before = self.core.lines().len();
        let nothing_to_delete = self.buffer_empty()
            || (region.kind() != VisualKind::Line
                && region.start().row == region.end().row
                && self.core.lines()[region.start().row].is_empty());
        let puts_in_line = value
            .as_ref()
            .is_none_or(|v| v.kind != RegisterKind::Block && region.kind() != VisualKind::Block);
        if puts_in_line && !nothing_to_delete {
            self.save_for_undo(
                region.start().row,
                region.end().row - region.start().row + 1,
            )?;
        }
        let was_empty = self.buffer_empty();
        let previous_change_start = self.core.buffer().marks.get(&'[').copied();
        let deleted_col = if was_empty || nothing_to_delete {
            region.start().col
        } else {
            self.delete_region(region)?
        };
        if puts_in_line {
            let row = region.start().row;
            self.save_for_undo(row + 1, 0)?;
            match &value {
                Some(v) if v.kind == RegisterKind::Line => {
                    self.save_for_undo(row, 1)?;
                    let total = self.core.lines().len() + 1;
                    self.core.buffer_mut().history.save(row + 1, 0, total);
                }
                Some(v) if v.kind == RegisterKind::Char && region.kind() == VisualKind::Char => {
                    self.save_for_undo(row, 1)?;
                }
                _ if region.kind() == VisualKind::Line => {
                    let cursor_row = region.start().row.min(self.core.lines().len() - 1);
                    let top = if cursor_row < region.start().row {
                        cursor_row + 1
                    } else {
                        cursor_row
                    };
                    self.save_for_undo(top, 0)?;
                }
                _ => {}
            }
        }
        let emptied = self.buffer_empty();
        if !(keep_register || nothing_to_delete) {
            let small = region.kind() != VisualKind::Line && region.start().row == region.end().row;
            self.delete_into("d", None, &deleted, small, false);
        }
        let Some(value) = value else {
            if region.kind() == VisualKind::Line {
                let row = region.start().row.min(self.core.lines().len() - 1);
                let nb = first_non_blank(&self.core.lines()[row]);
                self.core.set_cursor(Pos::new(row, nb));
            } else if region.kind() == VisualKind::Block {
                self.core
                    .set_cursor(Pos::new(region.start().row, deleted_col));
            } else {
                self.core.set_cursor(region.start());
            }
            self.clamp_cursor();
            self.sync_want_col();
            let cur = self.core.cursor();
            self.set_change_marks(cur, cur);
            self.select_put_text();
            if emptied {
                self.mark_change(Pos::new(1, 0));
            }
            return Err(VimError::msg(format!("E353: Nothing in register {reg}")));
        };

        let sep = if value.kind == RegisterKind::Line || region.kind() == VisualKind::Line {
            "\n"
        } else {
            ""
        };
        let joined = std::iter::repeat_n(value.text.as_str(), count)
            .collect::<Vec<_>>()
            .join(sep);
        let reindents = indent
            && value.kind != RegisterKind::Block
            && (value.kind == RegisterKind::Line || region.kind() == VisualKind::Line);
        let reindent = |engine: &Self, target: &str| -> String {
            if reindents {
                let block: Vec<String> = joined.split('\n').map(str::to_owned).collect();
                fix_put_indent(
                    &block,
                    target,
                    engine.core.tabstop(),
                    engine.core.options.bool("expandtab"),
                )
                .join("\n")
            } else {
                joined.clone()
            }
        };
        let last_length = |text: &str| {
            text.split('\n')
                .next_back()
                .map_or(0, char_len)
                .saturating_sub(1)
        };

        if region.kind() == VisualKind::Line {
            let top = region.start().row;
            let replaces_all = line_count_before == region.end().row - top + 1;
            let text = {
                let lines = self.core.lines();
                let target = if replaces_all {
                    ""
                } else {
                    lines[top.min(lines.len() - 1)].as_str()
                };
                reindent(self, target)
            };
            let put_lines = text.matches('\n').count() + 1;
            if replaces_all {
                let first_len = char_len(&self.core.lines()[0]);
                self.replace(Pos::new(0, 0), Pos::new(0, first_len), &text)?;
                self.core.buffer_mut().empty = false;
                self.shift_jumps(put_lines);
                let buffer = self.core.buffer_mut();
                for pos in &mut buffer.changes {
                    pos.row += put_lines;
                }
                for (name, pos) in &mut buffer.marks {
                    if *name != '[' && *name != ']' {
                        pos.row += put_lines;
                    }
                }
                self.mark_change(Pos::new(0, 0));
                self.mark_change(Pos::new(put_lines, 0));
            } else if top >= self.core.lines().len() {
                let last = self.core.lines().len() - 1;
                let last_len = char_len(&self.core.lines()[last]);
                let inserted = format!("\n{text}");
                self.replace(
                    Pos::new(last, last_len),
                    Pos::new(last, last_len),
                    &inserted,
                )?;
                self.mark_change(Pos::new(top, 0));
            } else {
                let inserted = format!("{text}\n");
                self.replace(Pos::new(top, 0), Pos::new(top, 0), &inserted)?;
                self.mark_change(Pos::new(top, 0));
            }
            self.set_change_marks(
                Pos::new(top, 0),
                Pos::new(top + put_lines - 1, last_length(&text)),
            );
            if cursor_after {
                let r = (top + put_lines).min(self.core.lines().len() - 1);
                self.core.set_cursor(Pos::new(r, 0));
            } else {
                let nb = first_non_blank(&self.core.lines()[top]);
                self.core.set_cursor(Pos::new(top, nb));
            }
            self.select_put_text();
            return Ok(());
        }

        let start = region.start();
        if value.kind == RegisterKind::Block {
            let row = start.row.min(self.core.lines().len() - 1);
            let col = start.col.min(last_col(&self.core.lines()[row]));
            self.core.set_cursor(Pos::new(row, col));
            self.put_block(
                &value.text,
                col >= start.col,
                count,
                cursor_after,
                value.width,
            )?;
            self.drop_empty_tail(emptied && was_empty)?;
            self.select_put_text();
            return Ok(());
        }
        if value.kind == RegisterKind::Line && region.kind() == VisualKind::Block {
            let put_lines = joined.matches('\n').count() + 1;
            let short_line = if was_empty {
                previous_change_start.is_some_and(|p| p.col > 0)
            } else {
                start.col > 0 && char_len(&self.core.lines()[start.row]) <= start.col
            };
            let below = if backward {
                short_line.then_some(start.row + 1)
            } else {
                let last_cur_row = self
                    .core
                    .buffer()
                    .last_visual
                    .as_ref()
                    .map_or(start.row, |lv| lv.cursor.row);
                Some((last_cur_row + 1).min(self.core.lines().len()))
            };
            let first = below.unwrap_or(start.row);
            let text = {
                let target_row = below.map_or(start.row, |b| b - 1);
                let target = self
                    .core
                    .lines()
                    .get(target_row)
                    .cloned()
                    .unwrap_or_default();
                reindent(self, &target)
            };
            if below.is_none() {
                let inserted = format!("{text}\n");
                self.replace(Pos::new(first, 0), Pos::new(first, 0), &inserted)?;
            } else {
                let last = first - 1;
                let end = Pos::new(last, char_len(&self.core.lines()[last]));
                let inserted = format!("\n{text}");
                self.with_mark_motion(MarkMotion::Split, |e| e.replace(end, end, &inserted))?;
            }
            self.mark_change(Pos::new(first, 0));
            self.drop_empty_tail(emptied)?;
            self.set_change_marks(
                Pos::new(first, 0),
                Pos::new(first + put_lines - 1, last_length(&text)),
            );
            let last_row = self.core.lines().len() - 1;
            if cursor_after {
                self.core
                    .set_cursor(Pos::new((first + put_lines).min(last_row), 0));
            } else {
                let row = first.min(last_row);
                let nb = first_non_blank(&self.core.lines()[row]);
                self.core.set_cursor(Pos::new(row, nb));
            }
            self.select_put_text();
            return Ok(());
        }
        if value.kind == RegisterKind::Line {
            let text = {
                let target = slice_to_char(&self.core.lines()[start.row], start.col).to_owned();
                reindent(self, &target)
            };
            let inserted = format!("\n{text}\n");
            self.with_mark_motion(MarkMotion::Split, |e| e.replace(start, start, &inserted))?;
            self.mark_change(Pos::new(start.row + 1, 0));
            self.drop_empty_tail(emptied)?;
            let put_lines = text.matches('\n').count() + 1;
            self.set_change_marks(
                Pos::new(start.row + 1, 0),
                Pos::new(start.row + put_lines, last_length(&text)),
            );
            let after = (start.row + put_lines + 1).min(self.core.lines().len() - 1);
            if cursor_after {
                self.core.set_cursor(Pos::new(after, 0));
            } else {
                let row = start.row + 1;
                let nb = first_non_blank(&self.core.lines()[row]);
                self.core.set_cursor(Pos::new(row, nb));
            }
            self.select_put_text();
            return Ok(());
        }
        let text = joined.clone();
        let original = self.core.lines()[start.row].clone();
        let mut end = end_of_inserted(start, &text);
        if region.kind() == VisualKind::Block
            && value.kind == RegisterKind::Char
            && !text.contains('\n')
        {
            self.put_in_each_row(region, start, &text)?;
        } else if indent && end.row > start.row {
            self.as_one_change(start, false, |e| {
                e.put_chars_over_selection(start, &text)?;
                end = e.fix_put_indent_of_lines(start.row + 1, end, &original)?;
                Ok(())
            })?;
        } else {
            self.put_chars_over_selection(start, &text)?;
        }
        self.drop_empty_tail(emptied && was_empty)?;
        let original_len = char_len(&original);
        let after_cursor = start.col > 0 && start.col >= original_len;
        let mark_start = if after_cursor && text.starts_with('\n') {
            Pos::new(start.row, prev_col(&original, start.col))
        } else {
            start
        };
        let last = self.last_put_char(&text, end, cursor_after);
        self.set_change_marks(mark_start, last);
        if cursor_after {
            self.core.set_cursor(end);
        } else if text.contains('\n') {
            self.core.set_cursor(start);
        } else {
            self.core
                .set_cursor(Pos::new(end.row, end.col.saturating_sub(1)));
        }
        self.select_put_text();
        Ok(())
    }

    /// Puts text over a Visual area that was deleted, splitting its line, with the change recorded where the text goes.
    fn put_chars_over_selection(&mut self, start: Pos, text: &str) -> VimResult {
        self.core.changes_at_split_start = true;
        let res = self.with_mark_motion(MarkMotion::Split, |e| e.replace(start, start, text));
        self.core.changes_at_split_start = false;
        res
    }

    fn drop_empty_tail(&mut self, emptied: bool) -> VimResult {
        let last = self.core.lines().len() - 1;
        if !emptied || !self.core.lines()[last].is_empty() {
            return Ok(());
        }
        if last < 1 {
            self.mark_change(Pos::new(1, 0));
            return Ok(());
        }
        let prev_len = char_len(&self.core.lines()[last - 1]);
        self.with_mark_motion(MarkMotion::None, |e| {
            e.replace(Pos::new(last - 1, prev_len), Pos::new(last, 0), "")
        })?;
        self.mark_change(Pos::new(last, 0));
        Ok(())
    }

    /// `']` after a characterwise put: the last character of the put text, which on a multi-line put never leaves its
    /// line.
    pub(crate) fn last_put_char(&self, text: &str, end: Pos, cursor_after: bool) -> Pos {
        if !text.contains('\n') {
            return self.char_before(end);
        }
        let line = self.core.lines().get(end.row).map_or("", String::as_str);
        let bytes = slice_to_char(line, end.col).len();
        if bytes <= 1 {
            return Pos::new(end.row, if cursor_after { bytes } else { 0 });
        }
        Pos::new(
            end.row,
            if cursor_after {
                end.col.saturating_sub(1)
            } else {
                prev_col(line, end.col)
            },
        )
    }

    fn put_in_each_row(&mut self, region: Region, start: Pos, text: &str) -> VimResult {
        let tabstop = self.core.tabstop();
        let column = view::display_column(&self.core.lines()[start.row], start.col, tabstop);
        for row in start.row..=region.end().row {
            let line = self.core.lines()[row].clone();
            let line_len = char_len(&line);
            if row != start.row && view::display_column(&line, line_len, tabstop) < column {
                continue;
            }
            let col = if row == start.row {
                start.col
            } else {
                view::column_at(&line, column, tabstop)
            };
            self.replace(Pos::new(row, col), Pos::new(row, col), text)?;
        }
        Ok(())
    }

    fn shift_jumps(&mut self, rows: usize) {
        let bid = self.core.buffer_id();
        for jump in &mut self.core.jumps {
            if jump.buffer_id == bid {
                jump.pos.row += rows;
            }
        }
    }

    fn select_put_text(&mut self) {
        let buf = self.core.buffer_mut();
        let start = buf.marks.get(&'[').copied();
        let end = buf.marks.get(&']').copied();
        if let (Some(last), Some(s), Some(e)) = (buf.last_visual.as_mut(), start, end) {
            last.anchor = s;
            last.cursor = e;
        }
    }
}

#[derive(Debug, Clone, Copy)]
struct VisualPut {
    keep_register: bool,
    count: usize,
    cursor_after: bool,
    backward: bool,
    indent: bool,
}

impl<H: Host> VimEngine<H> {
    /// Keeps the shape a motion gives Vim's `oparg`, which its `nv_` function sets before it can fail.
    pub(crate) fn note_motion_shape(&mut self, id: MotionId, motion: Option<&Motion>) {
        self.core.operator_shape = match motion {
            Some(motion) => motion.shape,
            None if is_linewise_motion(id) => Shape::Line,
            None => Shape::Exclusive,
        };
    }
}

fn is_linewise_motion(motion: MotionId) -> bool {
    matches!(
        motion,
        MotionId::BigH
            | MotionId::BigM
            | MotionId::BigL
            | MotionId::Simple(
                MotionName::J
                    | MotionName::K
                    | MotionName::Plus
                    | MotionName::Minus
                    | MotionName::Underscore
                    | MotionName::BigG
                    | MotionName::Gg
            )
    )
}

fn is_register_name(c: char) -> bool {
    c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '*' | '+')
}

impl<H: Host> VimEngine<H> {
    /// The kind of selection a Visual mode key starts: `V` selects screen lines under 'screenlines'.
    pub(crate) fn visual_kind_of(&self, action: &str) -> VisualKind {
        match action {
            "v" | "gh" => VisualKind::Char,
            "V" | "gH" if self.screen_lines_on() => VisualKind::ScreenLine,
            "V" | "gH" => VisualKind::Line,
            _ => VisualKind::Block,
        }
    }

    /// How wide a repeat of a Visual operator makes its area: the screen columns of a block or of a selection within
    /// one row, and the screen column a selection over several rows ends at.
    pub(crate) fn repeat_columns(&self, region: Region, first: Pos, last: Pos) -> usize {
        match region {
            Region::Line { .. } => 0,
            Region::Block { .. } => {
                let vcols = self.block_vcols(region);
                vcols.end - vcols.start + 1
            }
            Region::Char { .. } => {
                let lines = self.core.lines();
                let end = self.last_vcol_in(last.row, &lines[last.row], last.col);
                if first.row == last.row {
                    end + 1 - self.vcol_in(first.row, &lines[first.row], first.col)
                } else {
                    end + 1
                }
            }
        }
    }

    /// The screen columns of Visual area kept as the operator's, as `oap->start_vcol` and `oap->end_vcol`: a block's
    /// always, and those of the other kinds unless curswant is at the line end, the start only for a single row.
    pub(crate) fn record_operator_vcols(
        &mut self,
        region: Region,
        kind: VisualKind,
        to_eol_block: bool,
    ) {
        if let Region::Block {
            start, end, vcols, ..
        } = region
        {
            self.core.operator_vcols = self.block_vcols(Region::Block {
                start,
                end,
                to_eol: to_eol_block || matches!(region, Region::Block { to_eol: true, .. }),
                vcols,
            });
            return;
        }
        let Some(visual) = self.core.visual.as_ref() else {
            return;
        };
        if self.core.repeating || visual.to_eol || self.core.window().want_col == WANT_EOL {
            return;
        }
        let anchor = if kind == VisualKind::Line {
            Pos::new(visual.anchor.row, 0)
        } else {
            visual.anchor
        };
        let (start, end) = order_pos(anchor, self.core.cursor());
        self.core.operator_vcols.end = self.char_vcols(end).1;
        if start.row == end.row {
            self.core.operator_vcols.start = self.char_vcols(start).0;
        }
    }

    /// The first and last screen column of the character at `pos`, or of the end of its line.
    fn char_vcols(&self, pos: Pos) -> (usize, usize) {
        let line = &self.core.lines()[pos.row];
        let first = self.vcol_in(pos.row, line, pos.col);
        let last = if pos.col >= char_len(line) {
            first
        } else {
            self.last_vcol_in(pos.row, line, pos.col)
        };
        (first, last)
    }

    /// What `get_op_vcol()` does to `w_virtcol` when it moves the cursor to the block's right and then left edge with
    /// `coladvance()`: each move that lands on anything but a tab makes the column it asked for the valid `w_virtcol`,
    /// and a move that falls short of the column makes it invalid.
    pub(crate) fn advance_virtcol_to_block(&mut self, region: Region) {
        let Some(visual) = self.core.visual.as_ref() else {
            return;
        };
        let repeating = self.core.repeating;
        let (anchor, cursor) = (visual.anchor, visual.cursor);
        let origin = if repeating {
            anchor
        } else {
            self.core.cursor()
        };
        let cursor_before_start = if repeating {
            anchor.row < cursor.row
        } else {
            anchor < origin
        };
        if cursor_before_start && !repeating {
            return;
        }
        let wid = self.core.focused_window;
        let vcols = self.block_vcols(region);
        let mut value = if cursor_before_start {
            None
        } else {
            self.cached_virtcol(wid, Some(origin))
        };
        let (start_pos, end_pos) = (region.start(), region.end());
        for (row, vcol) in [(end_pos.row, vcols.end), (start_pos.row, vcols.start)] {
            let line = &self.core.lines()[row];
            let width = self.vcol_in(row, line, char_len(line));
            let landed = self.col_at_in(row, line, vcol);
            if vcol > width || self.vcol_in(row, line, landed) < vcol {
                value = None;
            } else if vcol == width || char_at(line, landed) != Some('\t') {
                value = Some(vcol);
            }
        }
        if start_pos != origin {
            return;
        }
        let tick = self.core.buffer().changedtick;
        let forest = self.folds_of_window(wid);
        let mode = self.core.mode;
        self.core.window_mut().virtcol = value.map(|value| Virtcol {
            pos: origin,
            tick,
            forest,
            mode,
            value,
        });
    }

    /// Handles the keys Select mode and Visual mode give their own meaning: in Select mode a printable character,
    /// Enter or `CTRL-J` replaces the selection and is typed in its place, Backspace and `CTRL-H` delete it, `CTRL-O`
    /// runs one Visual mode command and `CTRL-R` names the register for the text replaced. `CTRL-G` switches between
    /// the two.
    pub(crate) fn select_key(&mut self, key: &Key) -> VimResult<bool> {
        if self.core.select_register_pending {
            self.core.select_register_pending = false;
            self.core.select_register = key
                .single_char()
                .filter(|c| *c != '"' && is_register_name(*c));
            return Ok(true);
        }
        let Some(select) = self.core.visual.as_ref().map(|v| v.select) else {
            return Ok(false);
        };
        if !is_count_and_register(&self.core.pending_keys) {
            return Ok(false);
        }
        if key == "<C-g>" {
            self.core.pending_keys.clear();
            if let Some(visual) = self.core.visual.as_mut() {
                visual.select = !select;
            }
            return Ok(true);
        }
        if !select || !self.core.pending_keys.is_empty() {
            return Ok(false);
        }
        let printable = key.single_char().is_some_and(|c| c >= ' ' && c != '\x7f');
        if printable || key == "<CR>" || key == "<C-j>" {
            let (typed, recorded_with, remap) =
                self.core.current_key.unwrap_or((false, None, true));
            self.core.typeahead.push_front(TypeaheadEntry {
                key: key.clone(),
                remap,
                typed,
                recorded_with,
                silent: false,
            });
            self.replace_selection("c")?;
            return Ok(true);
        }
        if key == "<BS>" || key == "<C-h>" {
            self.replace_selection("x")?;
            return Ok(true);
        }
        if key == "<C-o>" {
            if let Some(visual) = self.core.visual.as_mut() {
                visual.select = false;
            }
            self.core.restart_select = 2;
            return Ok(true);
        }
        if key == "<C-r>" {
            self.core.select_register_pending = true;
            return Ok(true);
        }
        Ok(false)
    }

    /// Changes or deletes the Select mode area into the register `CTRL-R` named, the unnamed one by default. The
    /// register stays named, as `VIsual_select_reg` does, until Select mode starts again after `CTRL-O` or a Visual
    /// mode mapping.
    fn replace_selection(&mut self, op: &str) -> VimResult {
        match self.core.parse(&[Key::new(op)]) {
            Parsed::Done(command) => self.execute(command),
            _ => Err(VimError::silent()),
        }
    }

    /// Makes a linewise Select mode area characterwise, from the start of its first line to the end of its last, as
    /// `do_pending_operator()` does for every operator but a delete, so typing over lines leaves the line break after
    /// them. `gv` still gives back the lines.
    pub(crate) fn select_lines_as_characters(&mut self) {
        let Some(mut visual) = self.core.visual.clone() else {
            return;
        };
        let cursor = self.core.cursor();
        let forward = visual.anchor <= cursor;
        let (start, end) = if forward {
            (visual.anchor, cursor)
        } else {
            (cursor, visual.anchor)
        };
        let from = Pos::new(start.row, 0);
        let to = Pos::new(end.row, char_len(&self.core.lines()[end.row]));
        let mut remembered = visual.clone();
        remembered.cursor = cursor;
        remembered.select = false;
        self.core.remembered_visual = Some(remembered);
        visual.kind = VisualKind::Char;
        visual.anchor = if forward { from } else { to };
        let new_cursor = if forward { to } else { from };
        self.core.set_cursor(new_cursor);
        visual.cursor = new_cursor;
        self.core.visual = Some(visual);
    }

    /// Goes back to Select mode after a Visual mode mapping ran from it, selecting the area again if the mapping ended
    /// Visual mode.
    pub(crate) fn end_select_mapping(&mut self) -> VimResult {
        let operator = if self.core.visual.is_some() {
            None
        } else {
            self.core.pending_operator()
        };
        let keys = std::mem::take(&mut self.core.pending_keys);
        if let Some(visual) = self.core.visual.as_mut() {
            visual.select = true;
            self.core.select_register = None;
        } else if self.core.visual_reselect {
            self.reselect_visual(true)?;
            if operator.is_none() {
                return Ok(());
            }
            if let Parsed::Done(command) = self.core.parse(&keys) {
                return self.execute(command);
            }
        }
        Ok(())
    }

    /// Goes back to Select mode once the command after `CTRL-O` in Select mode is done.
    pub(crate) fn resume_select(&mut self) {
        if self.core.restart_select == 0
            || self.core.mode != Mode::Normal
            || !self.core.pending_keys.is_empty()
            || self.core.cmdline.is_some()
        {
            return;
        }
        if self.core.restart_select == 2 {
            self.core.restart_select = 1;
            return;
        }
        self.core.restart_select = 0;
        self.core.select_register = None;
        if let Some(visual) = self.core.visual.as_mut() {
            visual.select = true;
        }
    }
}
