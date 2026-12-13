use crate::algebra::folds;
use crate::algebra::view::{self, ViewText};
use crate::chars::{next_col, prev_col};
use crate::engine::layout::Recheck;
use crate::engine::{
    Host, LabelJump, LabelJumpResume, SearchOffset, SearchOffsetType, VimEngine, VimError,
    VimResult, WANT_EOL, find_backward_bytes, find_forward_bytes, is_word_char, jump_arg_length,
    parse_search_offset,
};
use crate::jump::{JumpQuery, JumpTarget, jump_targets};
use crate::keys::Key;
use crate::motions::{
    FindKind, Motion, MotionContext, MotionName, Shape, find_in_line, find_paragraph,
    first_non_blank, last_col, resolve_motion,
};
use crate::parser::{Command, CommandKind, MotionId, Target, char_argument};
use crate::pos::{Pos, offset_to_pos};
use crate::regex::{PatternOptions, compile_vim_pattern, split_delimited};
use crate::searchit::{MAXCOL, SearchFlags, SearchPos, searchit};
use crate::searchutil::{
    char_class, dec, decl, find_identifier, has_comment_leader, incl, is_outside_comment_or_string,
    less_than, section_start_above,
};
use crate::utf8::{byte_to_char, char_at, char_len, char_to_byte, slice_chars};
use crate::vimcursor::{fwd_word, off_line_end};

#[derive(Debug, Clone, Copy)]
pub(crate) struct SearchHit {
    pub motion: Motion,
    pub wrapped: bool,
}

fn to_search_pos(pos: Pos) -> SearchPos {
    SearchPos {
        lnum: pos.row + 1,
        col: pos.col,
    }
}

fn from_search_pos(pos: SearchPos) -> Pos {
    Pos::new(pos.lnum.saturating_sub(1), pos.col)
}

impl<H: Host> VimEngine<H> {
    /// `search()`: the 1-based line of the next match from the cursor, moving there unless `flags` has `n`.
    pub fn search_line(&mut self, pattern: &str, flags: &str) -> VimResult<usize> {
        let regex = self.compile(pattern)?;
        let text = self.core.text();
        let cur = self.core.cursor();
        let lines = self.core.lines();
        let mut byte_offset = 0usize;
        for line in lines.iter().take(cur.row) {
            byte_offset += line.len() + 1;
        }
        byte_offset += char_to_byte(&lines[cur.row], cur.col);

        let backward = flags.contains('b');
        let wrap =
            flags.contains('w') || (!flags.contains('W') && self.core.options.bool("wrapscan"));
        let accept = flags.contains('c');
        let mut found = if backward {
            find_backward_bytes(&regex, &text, byte_offset + usize::from(accept))
        } else {
            find_forward_bytes(&regex, &text, byte_offset as isize - isize::from(accept))
        };
        if found.is_none() && wrap {
            found = if backward {
                find_backward_bytes(&regex, &text, text.len() + 1)
            } else {
                find_forward_bytes(&regex, &text, -1)
            };
        }
        let Some((match_byte, _)) = found else {
            return Ok(0);
        };
        let char_off = byte_to_char(&text, match_byte);
        let pos = offset_to_pos(self.core.lines(), char_off);
        if !flags.contains('n') {
            if flags.contains('s') {
                let cur = self.core.cursor();
                self.set_jump_mark(cur);
            }
            self.core.set_cursor(pos);
        }
        Ok(pos.row + 1)
    }

    pub fn has_closed_folds(&mut self) -> bool {
        let forest = self.folds_in_effect();
        folds::any_hidden(&forest)
    }

    pub(crate) fn eval_motion(
        &mut self,
        id: MotionId,
        count: Option<usize>,
        arg: Option<&str>,
        for_operator: bool,
    ) -> VimResult<Option<Motion>> {
        let from = self.core.cursor();
        let n = count.unwrap_or(1);
        let deletes = matches!(
            self.core.motion_operator,
            Some(crate::parser::OperatorId::Delete | crate::parser::OperatorId::Change)
        );
        let context = MotionContext {
            operator: for_operator,
            visual: self.core.visual.is_some(),
            deletes: for_operator && deletes,
        };
        let tabstop = self.core.tabstop();

        match id {
            MotionId::Simple(
                m @ (MotionName::J
                | MotionName::K
                | MotionName::Plus
                | MotionName::Minus
                | MotionName::Underscore),
            ) => {
                if self.has_closed_folds() {
                    return Ok(self.folded_vertical(m, n));
                }
                let want = self.want_col();
                Ok(resolve_motion(
                    self.core.lines(),
                    from,
                    m,
                    count,
                    want,
                    tabstop,
                    context,
                ))
            }
            MotionId::Simple(
                m @ (MotionName::Dollar | MotionName::GDollar | MotionName::GUnderscore),
            ) => {
                let wrap = self.core.options.bool("wrap");
                let visual = self.core.visual.is_some();
                if m == MotionName::GDollar && wrap && n == 1 {
                    let line = self.core.lines()[from.row].clone();
                    let len = char_len(&line);
                    let start = self.screen_line_start();
                    let end = start + self.screen_line_width(from.row, &line, start) - 1;
                    let limit = if visual { len } else { last_col(&line) };
                    let mut col = self.col_at_in(from.row, &line, end).min(limit);
                    self.core.screen_end_want =
                        Some(if char_at(&line, col) == Some('\t') && !visual {
                            self.last_vcol_in(from.row, &line, col)
                        } else {
                            self.vcol_in(from.row, &line, col)
                        });
                    if col > 0 && col < len && self.vcol_in(from.row, &line, col) > end {
                        col = prev_col(&line, col);
                    }
                    return Ok(Some(Motion::new(Pos::new(from.row, col), Shape::Inclusive)));
                }
                if m == MotionName::GDollar && wrap {
                    self.set_want_col(WANT_EOL);
                    self.core.screen_end_want = Some(WANT_EOL);
                    return Ok(self.screen_line_motion(1, n - 1)?.map(|motion| Motion {
                        shape: Shape::Inclusive,
                        ..motion
                    }));
                }
                if m == MotionName::GDollar {
                    let last = self.core.lines().len() - 1;
                    let row = if n > 1 && self.has_closed_folds() {
                        self.folded_vertical(MotionName::J, n - 1)
                            .map_or(from.row, |down| down.pos.row)
                    } else {
                        (from.row + n - 1).min(last)
                    };
                    let screen_end = self.core.window().leftcol
                        + self.window_text_width(self.core.focused_window)
                        - 1;
                    let line = &self.core.lines()[row];
                    let limit = if visual {
                        char_len(line)
                    } else {
                        last_col(line)
                    };
                    let col = view::column_at(line, screen_end, tabstop).min(limit);
                    return Ok(Some(Motion::new(Pos::new(row, col), Shape::Inclusive)));
                }
                if n == 1 || !self.has_closed_folds() {
                    let want = self.want_col();
                    return Ok(resolve_motion(
                        self.core.lines(),
                        from,
                        m,
                        count,
                        want,
                        tabstop,
                        context,
                    ));
                }
                let Some(down) = self.folded_vertical(MotionName::J, n - 1) else {
                    return Ok(None);
                };
                let row = down.pos.row;
                let text = &self.core.lines()[row];
                let col = if m == MotionName::GUnderscore {
                    char_len(text.trim_end()).saturating_sub(1)
                } else {
                    last_col(text)
                };
                Ok(Some(Motion::new(Pos::new(row, col), Shape::Inclusive)))
            }
            MotionId::Simple(
                m @ (MotionName::W
                | MotionName::BigW
                | MotionName::E
                | MotionName::BigE
                | MotionName::B
                | MotionName::BigB),
            ) => {
                if !self.has_closed_folds() {
                    let want = self.want_col();
                    return Ok(resolve_motion(
                        self.core.lines(),
                        from,
                        m,
                        count,
                        want,
                        tabstop,
                        context,
                    ));
                }
                let forest = self.folds_of();
                let want = self.want_col();
                let lines = self.core.lines();
                let backward = matches!(m, MotionName::B | MotionName::BigB);
                let mut pos = from;
                if matches!(m, MotionName::W | MotionName::BigW) {
                    let mut ok = true;
                    for i in 0..n {
                        if !ok {
                            break;
                        }
                        if let Some(fold) = folds::closed_at(&forest, pos.row) {
                            pos = Pos::new(fold.end, last_col(&lines[fold.end]));
                        }
                        ok = fwd_word(
                            lines,
                            &mut pos,
                            1,
                            m == MotionName::BigW,
                            for_operator && i == n - 1,
                        );
                    }
                    let off_line =
                        self.core.visual.is_none() && from < pos && off_line_end(lines, &mut pos);
                    return Ok(Some(Motion {
                        pos,
                        shape: Shape::chars(off_line),
                        failed: !ok && !for_operator,
                    }));
                }
                let mut off_end = false;
                for _ in 0..n {
                    if let Some(fold) = folds::closed_at(&forest, pos.row) {
                        pos = if backward {
                            Pos::new(fold.start, 0)
                        } else {
                            Pos::new(fold.end, last_col(&lines[fold.end]))
                        };
                    }
                    let Some(next) = resolve_motion(lines, pos, m, Some(1), want, tabstop, context)
                    else {
                        return Ok(None);
                    };
                    let clamped_next = Pos::new(
                        next.pos.row,
                        next.pos.col.min(last_col(&lines[next.pos.row])),
                    );
                    let stuck = !for_operator && !backward && clamped_next == pos;
                    pos = next.pos;
                    off_end = next.is_inclusive();
                    if next.failed || stuck {
                        return Ok(Some(Motion {
                            pos,
                            shape: Shape::chars(matches!(m, MotionName::E | MotionName::BigE)),
                            failed: true,
                        }));
                    }
                }
                Ok(Some(Motion {
                    pos,
                    shape: Shape::chars(off_end),
                    failed: false,
                }))
            }
            MotionId::Simple(m @ (MotionName::CloseBrace | MotionName::OpenBrace)) => {
                let forest = self.folds_in_effect();
                let mut closed_fn = |row: usize| folds::closed_at(&forest, row);
                Ok(find_paragraph(
                    self.core.lines(),
                    from,
                    if m == MotionName::CloseBrace { 1 } else { -1 },
                    n,
                    Some(&mut closed_fn),
                ))
            }
            MotionId::Gj | MotionId::Gk => {
                self.screen_line_motion(if id == MotionId::Gj { 1 } else { -1 }, n)
            }
            MotionId::ScreenDollar => {
                self.set_want_col(WANT_EOL);
                let motion = if n == 1 {
                    self.eval_motion(
                        MotionId::Simple(MotionName::GDollar),
                        Some(1),
                        None,
                        for_operator,
                    )?
                } else {
                    self.screen_lines_away(1, n - 1)?
                };
                Ok(motion.map(|m| Motion {
                    shape: Shape::Inclusive,
                    ..m
                }))
            }
            MotionId::ScreenJ | MotionId::ScreenK => {
                let direction = if id == MotionId::ScreenJ { 1 } else { -1 };
                Ok(self.screen_lines_away(direction, n)?.map(|m| Motion {
                    shape: Shape::ScreenLine,
                    ..m
                }))
            }
            MotionId::Zj | MotionId::Zk | MotionId::BracketOpenZ | MotionId::BracketCloseZ => {
                let forest = self.folds_of();
                let siblings = matches!(id, MotionId::Zj | MotionId::Zk);
                let forward = matches!(id, MotionId::Zj | MotionId::BracketCloseZ);
                Ok(
                    folds::move_to(&forest, from.row, siblings, forward, n).map(|row| Motion {
                        pos: Pos::new(row, 0),
                        shape: Shape::Exclusive,
                        failed: false,
                    }),
                )
            }
            MotionId::BracketCloseQuote
            | MotionId::BracketOpenQuote
            | MotionId::BracketCloseBacktick
            | MotionId::BracketOpenBacktick => {
                let forward = matches!(
                    id,
                    MotionId::BracketCloseQuote | MotionId::BracketCloseBacktick
                );
                let linewise =
                    matches!(id, MotionId::BracketCloseQuote | MotionId::BracketOpenQuote);
                let mut candidates: Vec<Pos> = self
                    .core
                    .buffer()
                    .marks
                    .iter()
                    .filter(|&(&name, _)| name.is_ascii_lowercase())
                    .map(|(_, &pos)| pos)
                    .filter(|&pos| {
                        if linewise {
                            if forward {
                                pos.row > from.row
                            } else {
                                pos.row < from.row
                            }
                        } else if forward {
                            pos > from
                        } else {
                            pos < from
                        }
                    })
                    .collect();
                if forward {
                    candidates.sort();
                } else {
                    candidates.sort_by(|a, b| b.cmp(a));
                }
                let unique: Vec<Pos> = if linewise {
                    let mut u = Vec::new();
                    for pos in candidates {
                        if u.last().is_none_or(|p: &Pos| p.row != pos.row) {
                            u.push(pos);
                        }
                    }
                    u
                } else {
                    candidates
                };
                let pos = if unique.is_empty() {
                    from
                } else {
                    unique[n.min(unique.len()) - 1]
                };
                if linewise {
                    let col = first_non_blank(&self.core.lines()[pos.row]);
                    Ok(Some(Motion {
                        pos: Pos::new(pos.row, col),
                        shape: Shape::Line,
                        failed: false,
                    }))
                } else {
                    Ok(Some(Motion {
                        pos,
                        shape: Shape::Exclusive,
                        failed: false,
                    }))
                }
            }
            MotionId::Gn | MotionId::BigGn => {
                let Some((_, cursor)) = self.current_search(n, id == MotionId::Gn, None)? else {
                    return Ok(None);
                };
                Ok(Some(Motion {
                    pos: cursor,
                    shape: Shape::Inclusive,
                    failed: false,
                }))
            }
            MotionId::Gm => {
                let line = self.core.lines()[from.row].clone();
                let start = self.screen_line_start();
                let width = self.screen_line_width(from.row, &line, start);
                let last = if self.core.visual.is_some() {
                    char_len(&line)
                } else {
                    last_col(&line)
                };
                let col = self.col_at_in(from.row, &line, start + width / 2).min(last);
                Ok(Some(Motion::new(Pos::new(from.row, col), Shape::Exclusive)))
            }
            MotionId::BigH | MotionId::BigM | MotionId::BigL => {
                let key = match id {
                    MotionId::BigH => 'H',
                    MotionId::BigM => 'M',
                    _ => 'L',
                };
                Ok(Some(self.screen_motion(key, count, for_operator)))
            }
            MotionId::Gs | MotionId::BigGs => {
                let arg_str = arg.unwrap_or("");
                let len = jump_arg_length(id);
                let prefix: String = arg_str.chars().take(len).collect();
                let label: String = arg_str.chars().skip(len).collect();
                let target = self
                    .jump_targets_for(&prefix)
                    .into_iter()
                    .find(|t| t.label == label);
                Ok(target.map(|t| Motion {
                    pos: t.pos,
                    shape: Shape::chars(t.pos > from),
                    failed: false,
                }))
            }
            MotionId::F | MotionId::BigF | MotionId::T | MotionId::BigT => {
                let ch = arg.and_then(|s| s.chars().next()).unwrap_or('\0');
                let kind = match id {
                    MotionId::F => FindKind::F,
                    MotionId::BigF => FindKind::BigF,
                    MotionId::T => FindKind::T,
                    MotionId::BigT => FindKind::BigT,
                    _ => unreachable!(),
                };
                if !self.core.repeating || self.core.last_find.is_none() {
                    self.core.last_find = Some((kind, ch));
                }
                Ok(self.find_motion(kind, ch, n, false))
            }
            MotionId::Semicolon | MotionId::Comma => {
                let Some((kind, ch)) = self.core.last_find else {
                    return Ok(None);
                };
                let eff_kind = if id == MotionId::Semicolon {
                    kind
                } else {
                    match kind {
                        FindKind::F => FindKind::BigF,
                        FindKind::BigF => FindKind::F,
                        FindKind::T => FindKind::BigT,
                        FindKind::BigT => FindKind::T,
                    }
                };
                Ok(self.find_motion(eff_kind, ch, n, true))
            }
            MotionId::Backtick | MotionId::Quote | MotionId::GBacktick | MotionId::GQuote => {
                let mark_ch = arg.and_then(|s| s.chars().next()).unwrap_or('\0');
                let mark = self.get_mark(mark_ch);
                let invalid_line = mark
                    .as_ref()
                    .is_some_and(|(_, pos)| pos.row >= self.core.lines().len());
                if for_operator && id == MotionId::Backtick && (mark.is_none() || invalid_line) {
                    self.core.keeps_register_one = true;
                }
                if mark.is_none() || invalid_line {
                    self.sync_want_col();
                }
                let Some((mark_bid, mark_pos)) = mark else {
                    return Err(VimError::msg("E20: Mark not set"));
                };
                if mark_bid != self.core.buffer_id() {
                    if for_operator {
                        return Err(VimError::msg("E20: Mark not set"));
                    }
                    self.push_jump(None);
                    if !self.host.show_buffer(&mut self.core, mark_bid) {
                        return Err(VimError::msg("E20: Mark not set"));
                    }
                }
                if mark_pos.row >= self.core.lines().len() {
                    return Err(VimError::msg("E19: Mark has invalid line number"));
                }
                let row = mark_pos.row;
                let line = &self.core.lines()[row];
                if matches!(id, MotionId::Quote | MotionId::GQuote) {
                    return Ok(Some(Motion {
                        pos: Pos::new(row, first_non_blank(line)),
                        shape: Shape::Line,
                        failed: false,
                    }));
                }
                let reach = if self.core.visual.is_some()
                    || self.core.ctrl_o != crate::engine::CtrlO::Off
                {
                    char_len(line)
                } else {
                    last_col(line)
                };
                Ok(Some(Motion {
                    pos: Pos::new(row, mark_pos.col.min(reach)),
                    shape: Shape::Exclusive,
                    failed: false,
                }))
            }
            MotionId::N | MotionId::BigN => Ok(Some(self.repeat_search(id == MotionId::BigN, n)?)),
            MotionId::Star | MotionId::Hash | MotionId::GStar | MotionId::GHash => {
                Ok(Some(self.word_search(id, n)?))
            }
            MotionId::Gd | MotionId::BigGd => {
                Ok(Some(self.declaration_search(id == MotionId::Gd)?))
            }
            MotionId::Slash | MotionId::Question => Ok(Some(self.typed_search(
                id == MotionId::Slash,
                arg.unwrap_or(""),
                n,
            )?)),
            MotionId::Colon => {
                self.run_command_line(arg.unwrap_or(""))?;
                let pos = self.core.cursor();
                self.core.set_cursor(from);
                let kept = self
                    .core
                    .lines()
                    .get(from.row)
                    .is_some_and(|line| from.col <= char_len(line));
                if kept {
                    Ok(Some(Motion::new(pos, Shape::Exclusive)))
                } else {
                    Err(VimError::silent())
                }
            }
            // Wired in the engine follow-up wave.
            MotionId::Gv => Ok(None),
            MotionId::G0 | MotionId::GCaret => {
                let line = self.core.lines()[from.row].clone();
                let last = if self.core.visual.is_some() {
                    char_len(&line)
                } else {
                    last_col(&line)
                };
                let start = self.screen_line_start();
                let mut col = self.col_at_in(from.row, &line, start).min(last);
                while id == MotionId::GCaret
                    && matches!(char_at(&line, col), Some(' ' | '\t'))
                    && col < last_col(&line)
                {
                    col = next_col(&line, col);
                }
                Ok(Some(Motion::new(Pos::new(from.row, col), Shape::Exclusive)))
            }
            MotionId::Simple(m) => {
                let want = self.want_col();
                Ok(resolve_motion(
                    self.core.lines(),
                    from,
                    m,
                    count,
                    want,
                    tabstop,
                    context,
                ))
            }
        }
    }

    pub(crate) fn folded_vertical(&mut self, id: MotionName, count: usize) -> Option<Motion> {
        let forest = self.folds_of();
        let last = self.core.lines().len().saturating_sub(1);
        let mut n = if id == MotionName::Underscore {
            count.saturating_sub(1)
        } else {
            count
        };
        let mut row = self.core.cursor().row;
        if matches!(id, MotionName::K | MotionName::Minus) {
            if n > 0 && row == 0 {
                return None;
            }
            if n > row {
                row = 0;
            } else {
                row = folds::closed_at(&forest, row).map_or(row, |f| f.start);
                while n > 0 {
                    n -= 1;
                    if row == 0 {
                        break;
                    }
                    row -= 1;
                    if row == 0 {
                        break;
                    }
                    row = folds::closed_at(&forest, row).map_or(row, |f| f.start);
                }
            }
        } else {
            let cur_end = folds::closed_at(&forest, row).map_or(row, |f| f.end);
            if n > 0 && cur_end >= last {
                return None;
            }
            if row + n >= last {
                row = last;
            } else {
                while n > 0 {
                    n -= 1;
                    row = folds::closed_at(&forest, row).map_or(row, |f| f.end) + 1;
                    if row >= last {
                        break;
                    }
                }
                row = row.min(last);
            }
        }
        let line = self.core.lines()[row].clone();
        let col = if matches!(id, MotionName::J | MotionName::K) {
            self.want_col_in(row, &line)
        } else {
            first_non_blank(&line)
        };
        Some(Motion {
            pos: Pos::new(row, col),
            shape: Shape::Line,
            failed: false,
        })
    }

    pub(crate) fn current_search(
        &mut self,
        count: usize,
        forward: bool,
        visual_anchor: Option<Pos>,
    ) -> VimResult<Option<(Pos, Pos)>> {
        let Some(pattern) = self.core.last_search.as_ref().map(|s| s.pattern.clone()) else {
            return Err(VimError::msg("E35: No previous regular expression"));
        };
        let regex = self.search_pattern(&pattern, false)?;
        let wrapscan = self.core.options.bool("wrapscan");
        let cur = to_search_pos(self.core.cursor());
        let visual = visual_anchor.map(to_search_pos);
        let skip_first_backward = forward && visual.is_some_and(|v| less_than(cur, v));
        let buffer = self.ensure_search_cache();

        let mut pos = cur;
        if visual.is_some() {
            if forward {
                incl(&buffer, &mut pos);
            } else {
                decl(&buffer, &mut pos);
            }
        }

        let mut probe = SearchPos { lnum: 0, col: 0 };
        let mut probe_end = probe;
        if searchit(
            &buffer,
            &regex,
            &mut probe,
            Some(&mut probe_end),
            1,
            1,
            SearchFlags::default(),
            wrapscan,
        )
        .is_none()
        {
            return Ok(None);
        }
        let zero_width = probe == probe_end;

        let mut end_pos = pos;
        for i in 0..2 {
            let dir = if forward {
                if i == 0 && skip_first_backward {
                    continue;
                }
                i == 1
            } else {
                i == 0
            };
            end_pos = pos;
            let found = searchit(
                &buffer,
                &regex,
                &mut pos,
                Some(&mut end_pos),
                if dir { 1 } else { -1 },
                if i != 0 { count } else { 1 },
                SearchFlags {
                    end: !dir && !zero_width,
                    ..SearchFlags::default()
                },
                if i == 0 { false } else { wrapscan },
            );
            if i == 1 && found.is_none() {
                return Ok(None);
            }
            if i == 0 && found.is_none() {
                if forward {
                    pos.lnum = 0;
                    pos.col = 0;
                } else {
                    pos.lnum = buffer.line_count();
                    pos.col = char_len(buffer.line(buffer.line_count()));
                }
            }
        }

        let anchor = visual.unwrap_or(pos);
        let mut end = end_pos;
        if less_than(anchor, end_pos) && forward {
            if skip_first_backward {
                end = pos;
            } else {
                dec(&buffer, &mut end);
            }
        } else if visual.is_some() && less_than(end, anchor) && forward {
            end = pos;
        }
        Ok(Some((from_search_pos(anchor), from_search_pos(end))))
    }

    fn repeat_search(&mut self, reverse: bool, count: usize) -> VimResult<Motion> {
        self.sync_want_col();
        let Some(ls) = self.core.last_search.clone() else {
            return Err(VimError::msg("E35: No previous regular expression"));
        };
        let forward = self.core.search_forward != reverse;
        let cur = self.core.cursor();
        self.core.search_highlight = true;
        let mut hit = self.run_search(&ls.pattern, forward, ls.offset, count, cur)?;
        if !hit.motion.is_linewise() && !hit.wrapped && hit.motion.pos == cur {
            hit = self.run_search(&ls.pattern, forward, ls.offset, count + 1, cur)?;
        }
        Ok(self.on_cursor_column(hit.motion))
    }

    /// A search's end moved onto a column the cursor can take, as `normal_search()` calls `check_cursor()`: an offset
    /// past a line's last character comes back to it.
    fn on_cursor_column(&self, mut motion: Motion) -> Motion {
        if self.core.mode == crate::engine::Mode::Normal && self.core.visual.is_none() {
            let line = &self.core.lines()[motion.pos.row];
            motion.pos.col = motion.pos.col.min(crate::motions::last_col(line));
        }
        motion
    }

    fn word_search(&mut self, id: MotionId, count: usize) -> VimResult<Motion> {
        let cur = self.core.cursor();
        let found = find_identifier(&self.core.lines()[cur.row], cur.col, true);
        let Some((found_col, found_text)) = found else {
            return Err(VimError::msg("E348: No string under cursor"));
        };
        self.sync_want_col();
        let whole = matches!(id, MotionId::Star | MotionId::Hash);
        let forward = matches!(id, MotionId::Star | MotionId::GStar);
        let special = if forward { "/.*~[^$\\" } else { "/?.*~[^$\\" };
        let chars: Vec<char> = found_text.chars().collect();
        let mut pattern = String::new();
        if whole && char_class(chars[0]) >= 2 {
            pattern.push_str("\\<");
        }
        for &ch in &chars {
            if special.contains(ch) {
                pattern.push('\\');
            }
            pattern.push(ch);
        }
        if whole && char_class(*chars.last().unwrap()) >= 2 {
            pattern.push_str("\\>");
        }
        let offset = SearchOffset::default();
        self.set_search(
            &pattern,
            forward,
            offset,
            crate::engine::cmdline::SearchWhich::Search,
            true,
        );
        match self.run_search(
            &pattern,
            forward,
            offset,
            count,
            Pos::new(cur.row, found_col),
        ) {
            Ok(hit) => Ok(hit.motion),
            Err(err) => {
                self.push_jump(None);
                self.core.set_cursor(Pos::new(cur.row, found_col));
                Err(err)
            }
        }
    }

    fn declaration_search(&mut self, local: bool) -> VimResult<Motion> {
        let cur = self.core.cursor();
        let found = find_identifier(&self.core.lines()[cur.row], cur.col, false);
        let Some((_, found_text)) = found else {
            return Err(VimError::msg("E349: No identifier under cursor"));
        };
        let pattern = format!("\\V\\<{found_text}\\>");
        self.set_last_pattern(&pattern);
        let regex = compile_vim_pattern(
            &pattern,
            PatternOptions {
                ignorecase: self.core.options.bool("ignorecase"),
                smartcase: false,
            },
        )
        .map_err(|e| VimError::msg(e.0))?;
        let buffer = self.ensure_search_cache();
        let origin = to_search_pos(cur);
        let mut cursor = origin;
        self.push_jump(None);
        let par_lnum;
        if local {
            cursor.lnum = section_start_above(&buffer, cursor.lnum);
            par_lnum = cursor.lnum;
            while cursor.lnum > 1
                && !buffer
                    .line(cursor.lnum)
                    .bytes()
                    .all(|b| b == b' ' || b == b'\t')
            {
                cursor.lnum -= 1;
            }
        } else {
            cursor.lnum = 1;
            par_lnum = 1;
        }
        cursor.col = 0;
        let mut found_pos: Option<SearchPos> = None;
        let mut ok: bool;
        let mut flags = SearchFlags {
            start: true,
            ..SearchFlags::default()
        };
        loop {
            ok = searchit(&buffer, &regex, &mut cursor, None, 1, 1, flags, false).is_some();
            if cursor.lnum >= origin.lnum {
                ok = false;
            }
            if !ok {
                if let Some(fp) = found_pos {
                    cursor = fp;
                    ok = true;
                }
                break;
            }
            if has_comment_leader(buffer.line(cursor.lnum)) {
                cursor.lnum += 1;
                cursor.col = 0;
                continue;
            }
            let valid = is_outside_comment_or_string(buffer.line(cursor.lnum), cursor.col);
            if !valid && let Some(fp) = found_pos {
                cursor = fp;
                break;
            }
            if valid && !local {
                break;
            }
            if valid && cursor.lnum >= par_lnum {
                if let Some(fp) = found_pos {
                    cursor = fp;
                }
                break;
            }
            found_pos = valid.then_some(cursor);
            flags.start = false;
        }
        if !ok {
            return Err(VimError::silent());
        }
        self.core.search_forward = true;
        Ok(Motion {
            pos: from_search_pos(cursor),
            shape: Shape::Exclusive,
            failed: false,
        })
    }

    fn typed_search(&mut self, forward: bool, typed: &str, count: usize) -> VimResult<Motion> {
        self.sync_want_col();
        self.core.search_forward = forward;
        let mut delimiter = if forward { '/' } else { '?' };
        let mut from = self.core.cursor();
        let mut input = typed.to_owned();
        loop {
            let mut pattern = self.core.last_search.as_ref().map(|s| s.pattern.clone());
            let mut offset = self
                .core
                .last_search
                .as_ref()
                .map_or(SearchOffset::default(), |s| s.offset);
            let mut no_smartcase = self
                .core
                .last_search
                .as_ref()
                .is_some_and(|s| s.no_smartcase);
            let mut remainder = String::new();
            if !input.is_empty() {
                let (parts, rest) = split_delimited(&input, delimiter, 1);
                let (parsed_off, rem) = parse_search_offset(&rest);
                offset = parsed_off;
                rem.clone_into(&mut remainder);
                if let Some(p0) = parts.first()
                    && !p0.is_empty()
                {
                    pattern = Some(p0.clone());
                    no_smartcase = false;
                }
            }
            let Some(pat) = pattern else {
                return Err(VimError::msg("E35: No previous regular expression"));
            };
            self.set_search(
                &pat,
                forward,
                offset,
                crate::engine::cmdline::SearchWhich::Search,
                no_smartcase,
            );
            let hit = self.run_search(&pat, delimiter == '/', offset, count, from)?;
            if !remainder.starts_with(';') {
                return Ok(self.on_cursor_column(hit.motion));
            }
            let next_ch = remainder[1..].chars().next();
            if !matches!(next_ch, Some('/' | '?')) {
                return Err(VimError::msg("E386: Expected '?' or '/'  after ';'"));
            }
            delimiter = next_ch.unwrap();
            remainder[2..].clone_into(&mut input);
            from = hit.motion.pos;
        }
    }

    pub(crate) fn run_search(
        &mut self,
        pattern: &str,
        forward: bool,
        offset: SearchOffset,
        count: usize,
        from: Pos,
    ) -> VimResult<SearchHit> {
        self.find_match(pattern, forward, offset, count, from, false)?
            .ok_or_else(VimError::silent)
    }

    pub(crate) fn find_match(
        &mut self,
        pattern: &str,
        forward: bool,
        offset: SearchOffset,
        count: usize,
        from: Pos,
        quiet: bool,
    ) -> VimResult<Option<SearchHit>> {
        let no_smartcase = self.keeps_case_of(pattern);
        let regex = self.search_pattern(pattern, no_smartcase)?;
        let wrapscan = self.core.options.bool("wrapscan");
        let fold = if self.core.options.bool("foldenable") {
            let f = self.folds_of();
            folds::closed_at(&f, from.row)
        } else {
            None
        };
        let buffer = self.ensure_search_cache();
        let mut pos = to_search_pos(from);
        if let Some(f) = fold {
            pos.lnum = if forward { f.end } else { f.start } + 1;
            pos.col = if forward { MAXCOL - 2 } else { 0 };
        }
        if offset.kind != SearchOffsetType::Line && offset.n != 0 && pos.col < MAXCOL - 2 {
            let mut remaining = offset.n;
            if remaining > 0 {
                while remaining > 0 {
                    if decl(&buffer, &mut pos) == -1 {
                        break;
                    }
                    remaining -= 1;
                }
                if remaining != 0 {
                    pos.lnum = 0;
                    pos.col = MAXCOL;
                }
            } else {
                while remaining < 0 {
                    if incl(&buffer, &mut pos) == -1 {
                        break;
                    }
                    remaining += 1;
                }
                if remaining != 0 {
                    pos.lnum = buffer.line_count() + 1;
                    pos.col = 0;
                }
            }
        }
        let mut other = SearchPos { lnum: 0, col: 0 };
        let result = searchit(
            &buffer,
            &regex,
            &mut pos,
            Some(&mut other),
            if forward { 1 } else { -1 },
            count,
            SearchFlags {
                end: offset.kind == SearchOffsetType::End,
                ..SearchFlags::default()
            },
            wrapscan,
        );
        let Some(result) = result else {
            if quiet {
                return Ok(None);
            }
            if wrapscan {
                return Err(VimError::msg(format!("E486: Pattern not found: {pattern}")));
            }
            return Err(VimError::msg(format!(
                "E38{}: Search hit {} without match for: {pattern}",
                if forward { "5" } else { "4" },
                if forward { "BOTTOM" } else { "TOP" }
            )));
        };
        let match_start = from_search_pos(if offset.kind == SearchOffsetType::End {
            other
        } else {
            pos
        });

        let mut linewise = false;
        if offset.kind == SearchOffsetType::Line {
            pos.lnum =
                (pos.lnum as isize + offset.n).clamp(1, buffer.line_count() as isize) as usize;
            pos.col = 0;
            linewise = true;
        } else if pos.col < MAXCOL - 2 {
            let mut remaining = offset.n;
            if remaining > 0 {
                while remaining > 0 {
                    remaining -= 1;
                    if incl(&buffer, &mut pos) == -1 {
                        break;
                    }
                }
            } else {
                while remaining < 0 {
                    remaining += 1;
                    if decl(&buffer, &mut pos) == -1 {
                        break;
                    }
                }
            }
        }

        if !quiet {
            let match_off = self.core.buffer().doc.pos_to_offset(match_start);
            let counts = self.match_count(&regex, match_off);
            let prefix = format!("{}{pattern}", if forward { "/" } else { "?" });
            if result.wrapped {
                self.set_error(if forward {
                    "search hit BOTTOM, continuing at TOP"
                } else {
                    "search hit TOP, continuing at BOTTOM"
                });
            } else if !self.core.silent_key {
                match counts {
                    Some(c) => self.set_message(&format!("{prefix}  {c}")),
                    None => self.set_message(&prefix),
                }
            }
        }
        Ok(Some(SearchHit {
            motion: Motion {
                pos: from_search_pos(pos),
                shape: if linewise {
                    Shape::Line
                } else {
                    Shape::chars(offset.kind == SearchOffsetType::End)
                },
                failed: false,
            },
            wrapped: result.wrapped,
        }))
    }

    /// Opens every closed fold around the cursor, as Vim's `foldOpenCursor()`, even a one-line fold that is not shown
    /// closed.
    pub fn open_folds_at_cursor(&mut self) {
        if !self.core.options.bool("foldenable") {
            return;
        }
        let wid = self.core.focused_window;
        let row = self.core.cursor().row;
        let foldlevel = self.core.options.usize_opt("foldlevel");
        loop {
            let forest = self.folds_of();
            let result = folds::set_manual(&forest, row, true, false, foldlevel);
            if result.found {
                self.fold_state_mut(wid).manual = true;
            }
            if !result.forest.same_as(&forest) {
                self.set_folds_window(wid, result.forest, Recheck::None);
            }
            if !result.acted {
                break;
            }
        }
    }

    pub fn reveal_cursor(&mut self, reason: &str) {
        if !self.core.options.bool("foldenable") {
            return;
        }
        let fdo = self.core.options.str("foldopen");
        if reason != "always" && !fdo.split(',').any(|part| part == reason || part == "all") {
            return;
        }
        self.open_folds_at_cursor();
    }

    fn find_motion(
        &mut self,
        kind: FindKind,
        ch: char,
        count: usize,
        repeat: bool,
    ) -> Option<Motion> {
        let cur = self.core.cursor();
        let segment = self.screen_lines_on().then(|| self.screen_line_of(cur));
        let line = &self.core.lines()[cur.row];
        let limited = segment.map_or(line.as_str(), |s| slice_chars(line, 0, s.end));
        let col = find_in_line(
            limited,
            cur.col,
            ch.encode_utf8(&mut [0; 4]),
            kind,
            count,
            repeat,
        )?;
        let found = if kind == FindKind::BigT {
            prev_col(line, col)
        } else {
            col
        };
        if segment.is_some_and(|s| found < s.start) {
            return None;
        }
        Some(Motion {
            pos: Pos::new(cur.row, col),
            shape: Shape::chars(matches!(kind, FindKind::F | FindKind::T)),
            failed: false,
        })
    }

    pub(crate) fn needs_jump_label(id: MotionId, arg: Option<&str>) -> bool {
        matches!(id, MotionId::Gs | MotionId::BigGs)
            && arg.is_some_and(|a| a.chars().count() == jump_arg_length(id))
    }

    pub(crate) fn jump_targets_for(&mut self, chars: &str) -> Vec<JumpTarget> {
        let ignore_case =
            self.core.options.bool("ignorecase") && self.core.options.bool("smartcase");
        let wid = self.core.focused_window;
        let folds = self.folds_in_effect_window(wid);
        let height = self.view_height().max(1);
        let top_row = self.core.top();
        let cursor = self.core.cursor();
        let labels = self.core.options.str("jumplabels").to_owned();
        let lines = self.core.lines();
        let text = ViewText {
            lines,
            folds: &folds,
        };
        let rows = self.with_view_options(wid, |options| {
            view::visible_rows(text, top_row, height, options)
        });
        let top = rows.first().copied().unwrap_or(top_row);
        let bottom = view::unit_end(text, rows.last().copied().unwrap_or(top_row));
        let query = JumpQuery {
            chars,
            cursor,
            keys: &labels,
            ignore_case,
        };
        jump_targets(lines, top, bottom, query, |row| {
            folds::closed_at(&folds, row).is_none()
        })
    }

    pub(crate) fn start_jump(&mut self, chars: &str, resume: LabelJumpResume) -> VimResult {
        let targets = self.jump_targets_for(chars);
        if targets.is_empty() {
            return Err(VimError::silent());
        }
        if targets.len() == 1 {
            let full_arg = format!("{chars}{}", targets[0].label);
            return self.resume_label_jump(resume, full_arg);
        }
        self.core.label_jump = Some(LabelJump {
            targets,
            typed: String::new(),
            resume,
        });
        Ok(())
    }

    pub(crate) fn jump_key(&mut self, key: &Key) -> VimResult {
        let jump = self.core.label_jump.take().unwrap();
        if key == "<Esc>" || key == "<C-c>" {
            return Ok(());
        }
        let Some(ch) = char_argument(key) else {
            return Err(VimError::silent());
        };
        let typed = format!("{}{ch}", jump.typed);
        if jump.targets.iter().any(|t| t.label == typed) {
            let full_arg = match &jump.resume {
                LabelJumpResume::Motion(Command {
                    kind: CommandKind::Motion { arg, .. },
                    ..
                })
                | LabelJumpResume::Visual(Command {
                    kind: CommandKind::Motion { arg, .. },
                    ..
                })
                | LabelJumpResume::Operator(Command {
                    kind:
                        CommandKind::Operator {
                            target: Target::Motion { arg, .. },
                            ..
                        },
                    ..
                }) => format!("{}{typed}", arg.as_deref().unwrap_or("")),
                _ => typed,
            };
            return self.resume_label_jump(jump.resume, full_arg);
        }
        if !jump.targets.iter().any(|t| t.label.starts_with(&typed)) {
            return Err(VimError::silent());
        }
        self.core.label_jump = Some(LabelJump {
            targets: jump.targets,
            typed,
            resume: jump.resume,
        });
        Ok(())
    }

    fn resume_label_jump(&mut self, resume: LabelJumpResume, full_arg: String) -> VimResult {
        match resume {
            LabelJumpResume::Motion(mut cmd) => {
                if let CommandKind::Motion { ref mut arg, .. } = cmd.kind {
                    *arg = Some(full_arg);
                }
                self.move_command(cmd)
            }
            LabelJumpResume::Operator(mut cmd) => {
                if let CommandKind::Operator {
                    target: Target::Motion { ref mut arg, .. },
                    ..
                } = cmd.kind
                {
                    *arg = Some(full_arg);
                }
                self.operator_command(cmd)
            }
            LabelJumpResume::Visual(mut cmd) => {
                if let CommandKind::Motion { ref mut arg, .. } = cmd.kind {
                    *arg = Some(full_arg);
                }
                self.execute_visual(&cmd)
            }
        }
    }

    pub fn jump_hints(&self) -> Vec<JumpTarget> {
        let Some(jump) = &self.core.label_jump else {
            return Vec::new();
        };
        jump.targets
            .iter()
            .filter(|t| t.label.starts_with(&jump.typed))
            .map(|t| JumpTarget {
                pos: t.pos,
                label: t.label[jump.typed.len()..].to_owned(),
            })
            .collect()
    }

    pub fn keyword_at_cursor(&self, big_word: bool) -> Option<(String, usize)> {
        let cur = self.core.cursor();
        let chars: Vec<char> = self.core.lines()[cur.row].chars().collect();
        let is_w = |ch: char| {
            if big_word {
                !ch.is_whitespace()
            } else {
                is_word_char(ch)
            }
        };
        let mut col = cur.col;
        while col < chars.len() && !is_w(chars[col]) {
            col += 1;
        }
        if col >= chars.len() {
            return None;
        }
        let mut start = col;
        while start > 0 && is_w(chars[start - 1]) {
            start -= 1;
        }
        let mut end = col;
        while end < chars.len() && is_w(chars[end]) {
            end += 1;
        }
        let text: String = chars[start..end].iter().collect();
        Some((text, start))
    }
}
