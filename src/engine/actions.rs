use crate::algebra::folds;
use crate::algebra::patch::MarkMotion;
use crate::chars::{char_width, col_after, next_col, toggle_case};
use crate::digraphs::digraph_table;
use crate::doc::end_of_inserted;
use crate::keys::{Key, keys_to_text, text_to_keys};
use crate::motions::{MotionName, first_non_blank, last_col};
use crate::parser::{Command, CommandKind, MotionId, OperatorId, Target};
use crate::pos::{Pos, order_pos, pos_to_offset};
use crate::registers::{ReadOnlyName, RegisterKind, RegisterValue};
use crate::textformat::smart_indent_opens;
use crate::transforms::{
    NumberFormats, display_width, fix_put_indent, increment_at, indent_string, leading_whitespace,
};
use crate::utf8::{char_at, char_len, slice_chars, slice_from_char};

use super::insert::StartInsertOptions;
use super::undo_edit::MarkSlot;
use super::viewport::ScrollWhere;
use super::{
    CmdlineType, CtrlO, Host, InsertKind, JumpEntry, LastChange, Mode, Recording, RepeatKind,
    TypeaheadEntry, VimEngine, VimError, VimResult, VisualKind, VisualRepeat, VisualState,
    VisualUnset, WANT_EOL, is_repeatable_action,
};

#[derive(Debug, Clone, Copy, Default)]
pub struct PutOptions {
    pub cursor_after: bool,
    pub indent: bool,
}

impl<H: Host> VimEngine<H> {
    pub(crate) fn action(&mut self, command: &Command) -> VimResult {
        let CommandKind::Action { action, arg, arg2 } = &command.kind else {
            return Err(VimError::silent());
        };
        let count = command.count;
        let n = count.unwrap_or(1);
        let cursor = self.core.cursor();
        let row = cursor.row;
        let col = cursor.col;
        let line_len = char_len(&self.core.lines()[row]);

        let repeatable = is_repeatable_action(action);

        if self.has_custom_action(action) {
            let custom_repeatable = self.is_custom_action_repeatable(action);
            self.run_custom_action(action, command)?;
            if custom_repeatable && self.core.mode == Mode::Normal {
                self.record_change(command.clone(), None);
            } else if custom_repeatable && let Some(ins) = self.core.insert.as_mut() {
                ins.command = Some(command.clone());
            }
            return Ok(());
        }

        let mut recorded_command = command.clone();
        match action.as_str() {
            "x" | "<Del>" | "X" => {
                let motion = if action == "X" {
                    MotionId::Simple(MotionName::H)
                } else {
                    MotionId::Simple(MotionName::L)
                };
                self.action_op(
                    command,
                    OperatorId::Delete,
                    &Target::Motion {
                        motion,
                        arg: None,
                        force: None,
                    },
                )?;
            }
            "D" => {
                if !(line_len == 0 && n == 1) {
                    self.action_op(
                        command,
                        OperatorId::Delete,
                        &Target::Motion {
                            motion: MotionId::Simple(MotionName::Dollar),
                            arg: None,
                            force: None,
                        },
                    )?;
                    self.clamp_cursor();
                }
            }
            "C" => {
                if line_len == 0 && n == 1 {
                    self.open_undo_step(None)?;
                    if !self.buffer_empty() {
                        let reg_one = self.uses_register_one(command);
                        let empty = RegisterValue::new("", RegisterKind::Char);
                        self.delete_into("c", command.register, &empty, true, reg_one);
                    }
                    let c = self.core.cursor();
                    self.set_change_marks(c, c);
                    self.start_insert(StartInsertOptions {
                        command: Some(command.clone()),
                        ..Default::default()
                    })?;
                } else {
                    self.action_op(
                        command,
                        OperatorId::Change,
                        &Target::Motion {
                            motion: MotionId::Simple(MotionName::Dollar),
                            arg: None,
                            force: None,
                        },
                    )?;
                }
            }
            "s" => {
                if line_len == 0 {
                    self.open_undo_step(None)?;
                    self.start_insert(StartInsertOptions {
                        command: Some(command.clone()),
                        ..Default::default()
                    })?;
                } else {
                    self.action_op(
                        command,
                        OperatorId::Change,
                        &Target::Motion {
                            motion: MotionId::Simple(MotionName::L),
                            arg: None,
                            force: None,
                        },
                    )?;
                }
            }
            "S" => {
                self.action_op(command, OperatorId::Change, &Target::Line { force: None })?;
            }
            "Y" => {
                self.action_op(command, OperatorId::Yank, &Target::Line { force: None })?;
            }
            "p" | "P" | "gp" | "gP" | "]p" | "[p" | "]P" | "[P" => {
                self.record_change(command.clone(), None);
                self.put(
                    command.register,
                    action.contains('P') || action == "[p",
                    n,
                    PutOptions {
                        cursor_after: action.starts_with('g'),
                        indent: action.starts_with(']') || action.starts_with('['),
                    },
                )?;
            }
            "J" | "gJ" => {
                let total_lines = self.core.lines().len();
                let mut joined = n.max(2);
                if row + joined > total_lines {
                    if joined <= 2 {
                        return Err(VimError::silent());
                    }
                    joined = total_lines - row;
                    recorded_command.count = Some(joined);
                }
                self.save_for_undo(row, joined)?;
                self.join_rows(row, joined, action == "J")?;
            }
            "i" | "<Insert>" => {
                self.start_insert(StartInsertOptions {
                    command: Some(command.clone()),
                    count: n,
                    ..Default::default()
                })?;
            }
            "a" => {
                self.core.set_cursor(Pos::new(row, (col + 1).min(line_len)));
                self.start_insert(StartInsertOptions {
                    command: Some(command.clone()),
                    count: n,
                    ..Default::default()
                })?;
            }
            "I" => {
                let first_nb = {
                    let line = &self.core.lines()[row];
                    line.chars()
                        .position(|c| !c.is_whitespace())
                        .unwrap_or(line_len)
                };
                let col = if self.screen_lines_on() {
                    self.screen_first_non_blank(Pos::new(row, col))
                } else {
                    first_nb
                };
                self.core.set_cursor(Pos::new(row, col));
                self.start_insert(StartInsertOptions {
                    command: Some(command.clone()),
                    count: n,
                    ..Default::default()
                })?;
            }
            "gI" => {
                let col = if self.screen_lines_on() {
                    self.screen_line_of(Pos::new(row, col)).start
                } else {
                    0
                };
                self.core.set_cursor(Pos::new(row, col));
                self.start_insert(StartInsertOptions {
                    command: Some(command.clone()),
                    count: n,
                    ..Default::default()
                })?;
            }
            "A" => {
                let col = if self.screen_lines_on() {
                    self.screen_line_end(Pos::new(row, col))
                } else {
                    line_len
                };
                self.core.set_cursor(Pos::new(row, col));
                self.start_insert(StartInsertOptions {
                    command: Some(command.clone()),
                    count: n,
                    ..Default::default()
                })?;
            }
            "o" | "O" => {
                self.open_line(action == "o")?;
                let auto_indent_row = self.copies_indent().then(|| self.core.cursor().row);
                self.start_insert(StartInsertOptions {
                    command: Some(command.clone()),
                    count: n,
                    repeat_kind: RepeatKind::Open,
                    auto_indent_row,
                    from_line_start: true,
                    ..Default::default()
                })?;
            }
            "gi" => {
                recorded_command = Command {
                    keys: vec![Key::new_static("i")],
                    count: command.count,
                    register: command.register,
                    kind: CommandKind::Action {
                        action: "i".to_owned(),
                        arg: None,
                        arg2: None,
                    },
                };
                if let Some(&mark) = self.core.buffer().marks.get(&'^') {
                    let lines = self.core.lines();
                    let r = mark.row.min(lines.len().saturating_sub(1));
                    let c = mark.col.min(char_len(&lines[r]));
                    self.core.set_cursor(Pos::new(r, c));
                }
                self.start_insert(StartInsertOptions {
                    command: Some(recorded_command.clone()),
                    count: n,
                    ..Default::default()
                })?;
            }
            "R" => {
                self.start_insert(StartInsertOptions {
                    command: Some(command.clone()),
                    count: n,
                    kind: InsertKind::Replace,
                    ..Default::default()
                })?;
            }
            "u" | "<C-r>" => {
                let is_undo = action == "u";
                for _ in 0..n {
                    let ok = if is_undo { self.undo()? } else { self.redo()? };
                    if ok {
                        continue;
                    }
                    self.sync_want_col();
                    return Err(VimError::silent());
                }
                self.sync_want_col();
            }
            "U" => {
                self.sync_want_col();
                self.line_undo()?;
                self.sync_want_col();
            }
            "." => {
                self.dot_repeat(count)?;
            }
            "~" => {
                if line_len == 0 {
                    return Err(VimError::silent());
                }
                let end = col_after(&self.core.lines()[row], col, n);
                self.save_for_undo(row, 1)?;
                let tick = self.core.buffer().changedtick;
                let toggled = toggle_case(slice_chars(&self.core.lines()[row], col, end));
                self.replace(Pos::new(row, col), Pos::new(row, end), &toggled)?;
                let cur_col = end.min(last_col(&self.core.lines()[row]));
                if self.core.buffer().changedtick != tick {
                    self.set_change_marks(
                        Pos::new(row, col),
                        Pos::new(row, cur_col.saturating_sub(1)),
                    );
                }
                self.core.set_cursor(Pos::new(row, cur_col));
                self.sync_want_col();
            }
            "r" => {
                let ch = arg.as_deref().unwrap_or("");
                self.replace_chars(ch, n)?;
            }
            "m" => {
                let mark_ch = arg.as_deref().and_then(|s| s.chars().next());
                match mark_ch {
                    Some(c) => self.set_mark(c)?,
                    None => return Err(VimError::silent()),
                }
            }
            "q" => {
                let reg_ch = arg.as_deref().and_then(|s| s.chars().next());
                self.toggle_recording(reg_ch)?;
            }
            "Z" => match arg.as_deref() {
                Some("Z") => {
                    self.host.run_command_line(&mut self.core, "x")?;
                }
                Some("Q") => {
                    self.host.run_command_line(&mut self.core, "q!")?;
                }
                _ => return Err(VimError::silent()),
            },
            "@" => {
                let reg_ch = arg
                    .as_deref()
                    .and_then(|s| s.chars().next())
                    .ok_or_else(VimError::silent)?;
                self.execute_register(reg_ch, n)?;
            }
            "Q" => {
                let reg = self
                    .core
                    .last_recorded_register
                    .ok_or_else(|| VimError::msg("E748: No previously used register"))?;
                self.execute_register(reg, n)?;
            }
            "v" | "V" | "<C-v>" | "gh" | "gH" | "g<C-h>" | "g<BS>" => {
                let kind = self.visual_kind_of(action);
                self.start_visual(kind, count)?;
                if let Some(visual) = self.core.visual.as_mut() {
                    visual.select = action.starts_with('g');
                }
            }
            "gv" => {
                self.reselect_visual(false)?;
            }
            "gV" => {
                self.core.visual_reselect = false;
            }
            ":" => {
                let initial = match count {
                    Some(1) => ".".to_owned(),
                    Some(c) => format!(".,.+{}", c - 1),
                    None => String::new(),
                };
                self.open_cmdline_ex(CmdlineType::Ex, &initial, None, None, None);
            }
            "<C-a>" | "<C-x>" => {
                self.record_change(command.clone(), None);
                let delta = if action == "<C-a>" {
                    n as i64
                } else {
                    -(n as i64)
                };
                self.increment(row, col, delta)?;
            }
            "<C-o>" => {
                self.jump(-(n as isize))?;
            }
            "<C-i>" | "<Tab>" => {
                self.jump(n as isize)?;
            }
            "g;" | "g," => {
                let delta = if action == "g;" {
                    -(n as isize)
                } else {
                    n as isize
                };
                self.change_jump(delta)?;
            }
            "zz" | "z." => {
                self.scroll_cursor_to(ScrollWhere::Middle, count, action == "z.");
            }
            "zt" | "z<CR>" => {
                self.scroll_cursor_to(ScrollWhere::Top, count, action == "z<CR>");
            }
            "zb" | "z-" => {
                self.scroll_cursor_to(ScrollWhere::Bottom, count, action == "z-");
            }
            "<C-e>" | "<C-y>" => {
                self.scroll_lines(if action == "<C-e>" {
                    n as isize
                } else {
                    -(n as isize)
                });
            }
            "<C-d>" | "<C-u>" => {
                self.page_scroll(if action == "<C-d>" { 1 } else { -1 }, count, true)?;
            }
            "<C-f>" | "<C-b>" | "<PageDown>" | "<PageUp>" => {
                let direction = if action == "<C-f>" || action == "<PageDown>" {
                    1
                } else {
                    -1
                };
                self.page_scroll(direction, Some(n), false)?;
            }
            "g<C-g>" => {
                self.word_count();
            }
            "ga" => {
                let line = &self.core.lines()[row];
                if let Some(ch) = char_at(line, col) {
                    let code = ch as u32;
                    let digr = digraph_table()
                        .into_iter()
                        .find(|&(_, value)| value == ch)
                        .map(|(k, _)| k);
                    let extra = digr.map_or_else(String::new, |d| format!(", Digr {d}"));
                    self.set_message(&format!(
                        "<{ch}> {code}, Hex {code:02x}, Oct {code:03o}{extra}"
                    ));
                } else {
                    self.set_message("NUL");
                }
            }
            "<C-l>" => {
                self.core.message = None;
            }
            "<Esc>" | "<C-c>" => {}
            "ds" => {
                let ch = arg.as_deref().unwrap_or("");
                self.delete_surround(ch, None)?;
            }
            "cs" => {
                let ch = arg.as_deref().unwrap_or("");
                let rep = arg2.as_deref();
                self.delete_surround(ch, rep)?;
            }
            "zo" | "zO" | "zc" | "zC" | "za" | "zA" | "zv" | "zx" | "zX" | "zM" | "zR" | "zm"
            | "zr" | "zn" | "zN" | "zi" | "zd" | "zD" | "zE" | "zF" => {
                self.fold_command(action, count)?;
            }
            "zh" | "zl" | "zH" | "zL" | "zs" | "ze" => {
                self.scroll_horizontally(action, count);
            }
            "g-" | "g+" => {
                self.undo_time(if action == "g-" {
                    -(n as isize)
                } else {
                    n as isize
                })?;
            }
            "g8" => {
                let line = &self.core.lines()[row];
                if let Some(ch) = char_at(line, col) {
                    let mut buf = [0u8; 4];
                    let bytes = ch.encode_utf8(&mut buf).as_bytes();
                    let hex: Vec<String> = bytes.iter().map(|b| format!("{b:02x}")).collect();
                    self.set_message(&hex.join(" "));
                } else {
                    self.set_message("NUL");
                }
            }
            "cxx" => {
                self.action_op(command, OperatorId::Exchange, &Target::Line { force: None })?;
            }
            "cxc" => {
                if let Some(pending) = self.core.exchange_pending.take() {
                    self.untrack_positions(pending.anchor_id);
                }
            }
            _ => return Err(VimError::silent()),
        }

        if repeatable && self.core.mode == Mode::Normal {
            self.record_change(recorded_command, None);
        } else if repeatable && let Some(ins) = self.core.insert.as_mut() {
            ins.command = Some(recorded_command);
        }
        Ok(())
    }

    fn action_op(&mut self, command: &Command, op: OperatorId, target: &Target) -> VimResult {
        let synthetic = Command {
            keys: command.keys.clone(),
            count: command.count,
            register: command.register,
            kind: CommandKind::Operator {
                op,
                target: target.clone(),
                surround: None,
            },
        };
        let Some(region) = self.target_region(target, command.count, op)? else {
            if matches!(
                target,
                Target::Motion {
                    motion: MotionId::Simple(MotionName::Dollar),
                    ..
                }
            ) {
                self.set_want_col(WANT_EOL);
            }
            return Err(VimError::silent());
        };
        let small = region.kind() == VisualKind::Char && region.start().row == region.end().row;
        self.apply_operator(op, region, &synthetic, small, false)?;
        self.sync_want_col();
        Ok(())
    }

    pub(crate) fn record_change(&mut self, command: Command, visual: Option<VisualRepeat>) {
        if self.core.repeating {
            if let Some(last) = self.core.last_change.as_mut() {
                last.command = command;
                self.core.repeat_recorded = true;
            }
            return;
        }
        self.core.last_change = Some(LastChange {
            command,
            insert_keys: Vec::new(),
            after_keys: None,
            visual,
        });
    }

    pub(crate) fn dot_repeat(&mut self, count: Option<usize>) -> VimResult {
        let Some(change) = self.core.last_change.clone() else {
            return Err(VimError::silent());
        };
        let mut command = change.command.clone();
        if let Some(c) = count
            && change.visual.is_none()
        {
            command.count = Some(c);
        }
        if let Some(reg) = command.register
            && ('1'..='8').contains(&reg)
        {
            command.register = Some(char::from(reg as u8 + 1));
        }
        let repeated = command.clone();
        self.core.repeating = true;
        self.core.repeat_recorded = false;
        let result = (|| -> VimResult {
            if let Some(vis) = change.visual {
                let start = self.core.cursor();
                let last_row = self.core.lines().len().saturating_sub(1);
                let end_row = last_row.min(start.row + vis.rows.saturating_sub(1));
                let end_line = self.core.lines()[end_row].clone();
                let end_len = char_len(&end_line);
                let start_vcol = self.vcol_in(start.row, &self.core.lines()[start.row], start.col);
                let target_vcol = if vis.kind == VisualKind::Char && vis.rows > 1 {
                    vis.cols.saturating_sub(1)
                } else {
                    (start_vcol + vis.cols).saturating_sub(1)
                };
                let mut end_col = self.col_at_in(end_row, &end_line, target_vcol).min(end_len);
                let mut to_eol = vis.to_eol;
                if vis.kind == VisualKind::Char
                    && vis.rows <= 1
                    && to_eol
                    && self.cursor_virtcol(self.core.focused_window, false) > 1
                {
                    end_col = 0;
                    to_eol = false;
                }
                if vis.kind == VisualKind::Char && to_eol {
                    end_col = end_len;
                }
                let end = if vis.kind == VisualKind::ScreenLine {
                    self.keeping_want_col(|e| e.screen_lines_away(1, vis.rows.saturating_sub(1)))?
                        .map_or(start, |m| m.pos)
                } else {
                    Pos::new(
                        end_row,
                        if vis.kind == VisualKind::Line {
                            start.col
                        } else {
                            end_col
                        },
                    )
                };
                let saved_last_visual = self.core.buffer().last_visual.clone();
                let saved_visual_mode = self.core.buffer().visual_mode;
                self.core.visual = Some(VisualState {
                    kind: vis.kind,
                    anchor: start,
                    cursor: end,
                    to_eol,
                    eol_from: None,
                    eval_kind: None,
                    unset: None,
                    curswant: None,
                    select: false,
                });
                self.core.set_cursor(end);
                self.core.repeated_visual = Some(vis);
                let mut vis_cmd = repeated.clone();
                vis_cmd.count = change.command.count;
                let vis_res = self.execute_visual(&vis_cmd);
                let buf = self.core.buffer_mut();
                buf.last_visual = saved_last_visual;
                buf.visual_mode = saved_visual_mode;
                vis_res?;
            } else {
                self.execute(repeated.clone())?;
            }
            if matches!(self.core.mode, Mode::Insert | Mode::Replace) {
                let mut keys = change.insert_keys.clone();
                keys.push(Key::new_static("<Esc>"));
                self.exec_keys(&keys, false)?;
            }
            if let Some(after) = &change.after_keys
                && !after.is_empty()
            {
                self.exec_keys(after, false)?;
            }
            if !self.core.repeat_recorded {
                self.core.last_change = Some(LastChange {
                    command: repeated,
                    ..change
                });
            }
            Ok(())
        })();
        self.core.repeating = false;
        self.core.repeated_visual = None;
        result
    }

    pub(crate) fn replace_chars(&mut self, ch: &str, count: usize) -> VimResult {
        let Pos { row, col } = self.core.cursor();
        let line = self.core.lines()[row].clone();
        let mut end = col;
        for _ in 0..count {
            if end >= char_len(&line) {
                return Err(VimError::silent());
            }
            end = next_col(&line, end);
        }
        self.save_for_undo(row, 1)?;
        if ch == "\n" {
            self.with_mark_motion(MarkMotion::Split, |e| {
                e.replace(Pos::new(row, col), Pos::new(row, end), "\n")
            })?;
            self.core.buffer_mut().line_undo = None;
            let start_of_next = Pos::new(row + 1, 0);
            self.core.set_cursor(start_of_next);
            self.core.registers.set_read_only(ReadOnlyName::Dot, "\n");
            self.set_change_marks(Pos::new(row, col), start_of_next);
            self.core.buffer_mut().marks.insert('^', start_of_next);
            return Ok(());
        }
        let repeated = ch.repeat(count);
        self.replace(Pos::new(row, col), Pos::new(row, end), &repeated)?;
        let end_col = col + char_len(ch) * (count - 1);
        self.mark_change(Pos::new(row, end_col));
        let dot = if ch < " " || ch == "\x7f" {
            format!("\x16{ch}")
        } else {
            ch.to_owned()
        };
        self.core.registers.set_read_only(ReadOnlyName::Dot, &dot);
        self.set_change_marks(Pos::new(row, col), Pos::new(row, end_col));
        self.core.set_cursor(Pos::new(row, end_col));
        self.sync_want_col();
        Ok(())
    }

    pub(crate) fn open_line(&mut self, below: bool) -> VimResult {
        self.core.buffer_mut().line_undo = None;
        let cur = self.core.cursor();
        let fold = folds::closed_at(&self.folds_in_effect(), cur.row);
        let row = fold.map_or(cur.row, |f| if below { f.end } else { f.start });
        if fold.is_some() {
            self.open_undo_step(Some(Pos::new(row, cur.col)))?;
        }
        self.save_for_undo(if below { row + 1 } else { row }, 0)?;
        let line = self.core.lines()[row].clone();
        let line_len = char_len(&line);
        let prefix = self.opened_row_prefix(row);
        let indent = format!(
            "{prefix}{}",
            if self.copies_indent() {
                let width = self.protected_width(row);
                self.indent_after(slice_from_char(&line, width), below)
            } else {
                String::new()
            }
        );
        let indent_len = char_len(&indent);
        if below {
            let text = format!("\n{indent}");
            self.with_mark_motion(MarkMotion::Split, |e| {
                e.replace(Pos::new(row, line_len), Pos::new(row, line_len), &text)
            })?;
            self.core.set_cursor(Pos::new(row + 1, indent_len));
        } else {
            let text = format!("{indent}\n");
            self.replace(Pos::new(row, 0), Pos::new(row, 0), &text)?;
            self.core.set_cursor(Pos::new(row, indent_len));
        }
        Ok(())
    }

    /// Whether `open_line()` copies the indent: 'autoindent' or, through `may_do_si()`, 'smartindent'.
    pub(crate) fn copies_indent(&self) -> bool {
        self.core.options.bool("autoindent") || self.core.options.bool("smartindent")
    }

    /// The indent of `text` rewritten for 'expandtab' and 'tabstop', as `set_indent()` writes the copy.
    pub(crate) fn copied_indent(&self, text: &str) -> String {
        let tabstop = self.core.tabstop();
        indent_string(
            display_width(leading_whitespace(text), tabstop),
            tabstop,
            self.core.options.bool("expandtab"),
        )
    }

    /// `indent` one 'shiftwidth' deeper, rewritten for 'expandtab' and 'tabstop' as `set_indent()` writes it.
    pub(crate) fn deeper(&self, indent: &str) -> String {
        let tabstop = self.core.tabstop();
        indent_string(
            display_width(indent, tabstop) + self.core.shiftwidth(),
            tabstop,
            self.core.options.bool("expandtab"),
        )
    }

    pub(crate) fn indent_after(&self, line: &str, opens_below: bool) -> String {
        let indent = self.copied_indent(line);
        if opens_below && self.core.options.bool("smartindent") && smart_indent_opens(line) {
            return self.deeper(&indent);
        }
        indent
    }

    pub fn join_rows(&mut self, row: usize, count: usize, insert_space: bool) -> VimResult {
        self.with_mark_motion(MarkMotion::Text, |e| {
            e.join_rows_now(row, count, insert_space)
        })
    }

    fn join_rows_now(&mut self, row: usize, count: usize, insert_space: bool) -> VimResult {
        let total = self.core.lines().len();
        if count == 1 {
            let len = char_len(&self.core.lines()[row]);
            self.open_undo_step(None)?;
            self.set_change_marks(Pos::new(row, len), Pos::new(row, len));
            self.mark_change(Pos::new(row, len));
            self.core.set_cursor(Pos::new(row, 0));
            self.sync_want_col();
            return Ok(());
        }
        if row >= total.saturating_sub(1) {
            return Err(VimError::silent());
        }
        let joins = (count - 1).min(total - 1 - row);
        self.forget_anchors(row + 1, row + joins);
        let first_length = char_len(&self.core.lines()[row]);
        let mut col = 0usize;
        let last_two = |text: &str| -> (Option<char>, Option<char>) {
            let mut it = text.chars().rev();
            (it.next(), it.next())
        };
        let (mut end1, mut end2) = last_two(&self.core.lines()[row]);
        self.without_change_marks(|e| -> VimResult {
            for _ in 0..joins {
                let length = char_len(&e.core.lines()[row]);
                let next_line = e.core.lines()[row + 1].clone();
                let prefix = e.joined_prefix_width(row + 1);
                col = length;
                if !insert_space {
                    e.with_joined_indent_marks(row, length, prefix, 0, |e| {
                        e.replace(Pos::new(row, length), Pos::new(row + 1, prefix), "")
                    })?;
                    continue;
                }
                let after_prefix = slice_from_char(&next_line, prefix);
                let indent_str = leading_whitespace(after_prefix);
                let indent = prefix + char_len(indent_str);
                let rest = &after_prefix[indent_str.len()..];
                let mut spaces = 0usize;
                if !rest.is_empty() && !rest.starts_with(')') && length > 0 && end1 != Some('\t') {
                    if end1 == Some(' ') {
                        end1 = end2;
                    } else {
                        spaces += 1;
                    }
                    if e.core.options.bool("joinspaces") && matches!(end1, Some('.' | '?' | '!')) {
                        spaces += 1;
                    }
                }
                let pad = " ".repeat(spaces);
                e.with_joined_indent_marks(row, length, indent, spaces, |e| {
                    e.replace(Pos::new(row, length), Pos::new(row + 1, indent), &pad)
                })?;
                (end1, end2) = last_two(rest);
            }
            Ok(())
        })?;
        let new_line_len = char_len(&self.core.lines()[row]);
        let lc = last_col(&self.core.lines()[row]);
        self.core.set_cursor(Pos::new(row, col.min(lc)));
        self.sync_want_col();
        self.set_change_marks(Pos::new(row, first_length), Pos::new(row, new_line_len));
        if joins == 0 {
            return Ok(());
        }
        self.mark_change(Pos::new(row, first_length));
        self.mark_change(Pos::new(row + 1, 0));
        Ok(())
    }

    /// Joins row `row + 1`, whose first `indent` characters go, onto row `row`, which is `length` long, with `spaces`
    /// spaces between, and moves the marks that were in the indent as `do_join()`'s `mark_col_adjust()` does: to the
    /// start of the joined row when the indent was at least as wide as the text before it, otherwise to where the join
    /// is.
    pub(crate) fn with_joined_indent_marks(
        &mut self,
        row: usize,
        length: usize,
        indent: usize,
        spaces: usize,
        join: impl FnOnce(&mut Self) -> VimResult,
    ) -> VimResult {
        let removed = indent as isize - spaces as isize;
        let col_amount = length as isize - removed;
        let target = move |pos: Pos| -> Option<usize> {
            if pos.row != row + 1 || pos.col >= indent {
                return None;
            }
            let col = pos.col as isize;
            Some(if col_amount < 0 && col <= -col_amount {
                0
            } else if col < removed {
                length
            } else {
                (col + col_amount) as usize
            })
        };
        let mut moved: Vec<(MarkSlot, usize)> = Vec::new();
        self.visit_marks(|slot, pos| {
            if let Some(col) = target(*pos) {
                moved.push((slot, col));
            }
            false
        });
        let mut moved_anchors: Vec<(u64, usize, usize)> = Vec::new();
        for (&id, set) in &self.core.anchor_sets {
            for (index, tp) in set.iter().enumerate() {
                if let Some(col) = target(tp.pos) {
                    moved_anchors.push((id, index, col));
                }
            }
        }
        join(self)?;
        if !moved.is_empty() {
            self.visit_marks(|slot, pos| {
                if let Some(&(_, col)) = moved.iter().find(|(s, _)| *s == slot) {
                    *pos = Pos::new(row, col);
                }
                false
            });
        }
        for (id, index, col) in moved_anchors {
            if let Some(tp) = self
                .core
                .anchor_sets
                .get_mut(&id)
                .and_then(|set| set.get_mut(index))
            {
                tp.pos = Pos::new(row, col);
            }
        }
        Ok(())
    }

    pub(crate) fn nr_formats(&self) -> NumberFormats {
        let s = self.core.options.str("nrformats");
        let mut out = NumberFormats::default();
        for part in s.split(',') {
            match part {
                "hex" => out.hex = true,
                "bin" => out.bin = true,
                "octal" => out.octal = true,
                "alpha" => out.alpha = true,
                "unsigned" => out.unsigned = true,
                "blank" => out.blank = true,
                _ => {}
            }
        }
        out
    }

    pub(crate) fn increment(&mut self, row: usize, col: usize, delta: i64) -> VimResult {
        self.save_for_undo(row, 1)?;
        let formats = self.nr_formats();
        let line = self.core.lines()[row].clone();
        let Some(res) = increment_at(&line, col, delta, formats) else {
            return if line.is_empty() {
                Ok(())
            } else {
                Err(VimError::silent())
            };
        };
        let new_length = res.col - res.start + 1;
        let old_length = char_len(&line) + new_length - char_len(&res.line);
        self.mark_change(Pos::new(row, res.start + 1));
        self.mark_change(Pos::new(
            row,
            if old_length == 1 {
                res.start
            } else {
                res.start + new_length
            },
        ));
        self.replace_lines(row, row, &[res.line])?;
        self.mark_change(Pos::new(row, 0));
        self.set_change_marks(Pos::new(row, res.start), Pos::new(row, res.col));
        self.core.set_cursor(Pos::new(row, res.col));
        Ok(())
    }

    pub fn put(
        &mut self,
        register_name: Option<char>,
        before: bool,
        count: usize,
        options: PutOptions,
    ) -> VimResult {
        self.put_register(register_name, before, count, options)?;
        if register_name != Some('.') {
            self.sync_want_col();
        }
        if self.core.mode == Mode::Normal
            && self.core.ctrl_o == CtrlO::Off
            && register_name != Some('.')
        {
            let cur = self.core.cursor();
            let lc = last_col(&self.core.lines()[cur.row]);
            if cur.col > lc {
                self.core.set_cursor(Pos::new(cur.row, lc));
            }
        }
        Ok(())
    }

    fn put_register(
        &mut self,
        register_name: Option<char>,
        before: bool,
        count: usize,
        options: PutOptions,
    ) -> VimResult {
        let name = register_name.unwrap_or('"');
        let cur = self.core.cursor();
        self.set_change_marks(cur, cur);
        if name == '.' {
            self.put_inserted(before, count, options.cursor_after);
            return Ok(());
        }
        self.open_undo_step(None)?;
        self.save_for_undo(cur.row + 1, 0)?;
        let value = if name == '_' {
            RegisterValue::new("", RegisterKind::Char)
        } else {
            self.read_register(name)
                .ok_or_else(|| VimError::msg(format!("E353: Nothing in register {name}")))?
        };
        self.sync_want_col();
        let Pos { row, col } = self.core.cursor();

        if value.kind == RegisterKind::Line {
            let fold = folds::closed_at(&self.folds_in_effect(), row);
            let target_row = fold.map_or(row, |f| if before { f.start } else { f.end });
            if self.core.lines().len() == 1 && self.core.lines()[0].is_empty() {
                self.save_for_undo(0, 1)?;
            } else {
                self.save_for_undo(if before { target_row } else { target_row + 1 }, 0)?;
            }
            let joined = std::iter::repeat_n(value.text.as_str(), count)
                .collect::<Vec<_>>()
                .join("\n");
            let mut block: Vec<String> = joined.split('\n').map(str::to_owned).collect();
            if options.indent {
                let target_line = self.core.lines()[target_row].clone();
                block = fix_put_indent(
                    &block,
                    &target_line,
                    self.core.tabstop(),
                    self.core.options.bool("expandtab"),
                );
            }
            let text = block.join("\n");
            if before {
                let insert_text = format!("{text}\n");
                self.replace(
                    Pos::new(target_row, 0),
                    Pos::new(target_row, 0),
                    &insert_text,
                )?;
            } else {
                let end = Pos::new(target_row, char_len(&self.core.lines()[target_row]));
                let insert_text = format!("\n{text}");
                self.with_mark_motion(MarkMotion::Split, |e| e.replace(end, end, &insert_text))?;
            }
            let first = if before { target_row } else { target_row + 1 };
            let last = first + block.len() - 1;
            let last_put_len = block.last().map_or(0, |s| char_len(s));
            self.set_change_marks(
                Pos::new(first, 0),
                Pos::new(last, last_put_len.saturating_sub(1)),
            );
            if options.cursor_after {
                let r = (last + 1).min(self.core.lines().len() - 1);
                self.core.set_cursor(Pos::new(r, 0));
            } else {
                let nb = first_non_blank(&self.core.lines()[first]);
                self.core.set_cursor(Pos::new(first, nb));
            }
            return Ok(());
        }

        if value.kind == RegisterKind::Block {
            return self.put_block(
                &value.text,
                before,
                count,
                options.cursor_after,
                value.width,
            );
        }

        self.save_for_undo(row, 1)?;
        if value.text.is_empty() {
            return Ok(());
        }
        let original = self.core.lines()[row].clone();
        let orig_len = char_len(&original);
        let insert_col = if before { col } else { (col + 1).min(orig_len) };
        let text = value.text.repeat(count);
        let start = Pos::new(row, insert_col);
        let mut end = end_of_inserted(start, &text);
        self.as_one_change(start, false, |e| -> VimResult {
            e.with_mark_motion(MarkMotion::Split, |e| e.replace(start, start, &text))?;
            if options.indent && end.row > start.row {
                end = e.fix_put_indent_of_lines(start.row + 1, end, &original)?;
            }
            Ok(())
        })?;
        let last_ch = self.last_put_char(&text, end, options.cursor_after);
        self.set_change_marks(start, last_ch);
        if options.cursor_after {
            self.core.set_cursor(end);
        } else if text.contains('\n') {
            self.core.set_cursor(start);
        } else {
            self.core
                .set_cursor(Pos::new(end.row, end.col.saturating_sub(1)));
        }
        Ok(())
    }

    pub(crate) fn fix_put_indent_of_lines(
        &mut self,
        first: usize,
        end: Pos,
        target: &str,
    ) -> VimResult<Pos> {
        let before: Vec<String> = self.core.lines()[first..=end.row].to_vec();
        let after = fix_put_indent(
            &before,
            target,
            self.core.tabstop(),
            self.core.options.bool("expandtab"),
        );
        self.with_mark_motion(MarkMotion::None, |e| -> VimResult {
            for (i, line) in after.iter().enumerate() {
                let old = &before[i];
                if line == old {
                    continue;
                }
                let r = first + i;
                let old_ws_len = char_len(leading_whitespace(old));
                let new_ws = leading_whitespace(line);
                e.replace(Pos::new(r, 0), Pos::new(r, old_ws_len), new_ws)?;
            }
            Ok(())
        })?;
        let before_last = before.last().map_or(0, |s| char_len(s)) as isize;
        let after_last = after.last().map_or(0, |s| char_len(s)) as isize;
        let shift = after_last - before_last;
        Ok(Pos::new(
            end.row,
            (end.col as isize + shift).max(0) as usize,
        ))
    }

    /// Puts a block at the cursor's screen column on each row, as `do_put()` does: a short row is padded with spaces, a
    /// tab the column falls inside is split into spaces, and each row of the block is padded out to its width when text
    /// follows it.
    pub(crate) fn put_block(
        &mut self,
        block_text: &str,
        before: bool,
        count: usize,
        cursor_after: bool,
        width: Option<usize>,
    ) -> VimResult {
        let tabstop = self.core.tabstop().max(1);
        let Pos { row, col } = self.core.cursor();
        let pieces: Vec<&str> = block_text.split('\n').collect();
        let total = self.core.lines().len();
        self.save_for_undo(row, (pieces.len() + 1).min(total - row))?;
        let first = self.core.lines()[row].clone();
        let forward = !before && col < char_len(&first);
        let cursor_col = if forward { next_col(&first, col) } else { col };
        let target = self.vcol_in(row, &first, cursor_col);
        let width_at_zero =
            |text: &str| -> usize { text.chars().map(|c| char_width(c, 0, tabstop)).sum() };
        let block_width =
            width.unwrap_or_else(|| pieces.iter().map(|p| width_at_zero(p)).max().unwrap_or(0));
        let mut first_startspaces = 0;
        let mut last_end = 0;
        self.as_one_change(Pos::new(row, 0), true, |e| -> VimResult {
            for (i, &piece) in pieces.iter().enumerate() {
                let r = row + i;
                if r >= e.core.lines().len() {
                    let last_row = e.core.lines().len() - 1;
                    let end = Pos::new(last_row, char_len(&e.core.lines()[last_row]));
                    e.with_mark_motion(MarkMotion::None, |e| e.replace(end, end, "\n"))?;
                }
                let old = e.core.lines()[r].clone();
                let chars: Vec<char> = old.chars().collect();
                let mut vcol = 0;
                let mut index = 0;
                let mut incr = 0;
                while vcol < target && index < chars.len() {
                    incr = char_width(chars[index], vcol, tabstop);
                    vcol += incr;
                    index += 1;
                }
                let mut textcol = index;
                let mut startspaces = 0;
                let mut endspaces = 0;
                let mut delcount = 0;
                let shortline = vcol < target || (vcol == target && index >= chars.len());
                if vcol < target {
                    startspaces = target - vcol;
                } else if vcol > target {
                    endspaces = vcol - target;
                    startspaces = incr - endspaces;
                    textcol -= 1;
                    delcount = 1;
                    if chars[index - 1] != '\t' {
                        delcount = 0;
                        endspaces = 0;
                    }
                }
                let spaces = block_width.saturating_sub(width_at_zero(piece));
                let mut text = String::new();
                for j in 0..count {
                    text.push_str(piece);
                    if (j + 1 < count || !shortline) && spaces > 0 {
                        text.push_str(&" ".repeat(spaces));
                    }
                }
                let inserted =
                    format!("{}{text}{}", " ".repeat(startspaces), " ".repeat(endspaces));
                e.replace(
                    Pos::new(r, textcol),
                    Pos::new(r, textcol + delcount),
                    &inserted,
                )?;
                if i == 0 {
                    first_startspaces = startspaces;
                }
                last_end = textcol + char_len(&inserted);
            }
            Ok(())
        })?;
        let last_row = row + pieces.len() - 1;
        let start = Pos::new(row, cursor_col + first_startspaces);
        self.set_change_marks(start, Pos::new(last_row, last_end.saturating_sub(1)));
        if cursor_after {
            let last_line_len = char_len(&self.core.lines()[last_row]);
            self.core
                .set_cursor(Pos::new(last_row, last_end.min(last_line_len)));
        } else {
            self.core.set_cursor(start);
        }
        Ok(())
    }

    fn put_inserted(&mut self, before: bool, count: usize, cursor_after: bool) {
        let inserted = self
            .core
            .registers
            .get('.', self.core.unnamed_is_clipboard());
        let mut keys: Vec<Key> = Vec::new();
        if let Some(val) = inserted {
            keys.push(if before {
                Key::new_static("i")
            } else {
                Key::new_static("a")
            });
            let typed = text_to_keys(&val.text);
            for _ in 0..count {
                keys.extend(typed.iter().cloned());
            }
            keys.push(Key::new_static("<Esc>"));
        } else {
            self.beep();
            self.set_error("E29: No inserted text yet");
        }
        let cur = self.core.cursor();
        if cursor_after && cur.col < char_len(&self.core.lines()[cur.row]) {
            keys.push(Key::new_static("l"));
        }
        for key in keys.into_iter().rev() {
            self.core.typeahead.push_front(TypeaheadEntry {
                key,
                remap: false,
                typed: false,
                recorded_with: None,
                silent: false,
            });
        }
    }

    pub(crate) fn retype_inserted(&mut self) -> VimResult {
        self.core.retypes += 1;
        if self.core.retypes > 1000 {
            return Err(VimError::msg("E22: Scripts nested too deep"));
        }
        let mut text = self.last_inserted_text();
        let mut quoted: Vec<Key> = Vec::new();
        if let Some(stripped) = text.strip_suffix('0') {
            text = stripped.to_owned();
            quoted = vec![
                Key::new_static("<C-v>"),
                Key::new_static("0"),
                Key::new_static("4"),
                Key::new_static("8"),
            ];
        } else if let Some(stripped) = text.strip_suffix('^') {
            text = stripped.to_owned();
            quoted = vec![Key::new_static("<C-v>"), Key::new_static("^")];
        }
        let mut keys = text_to_keys(&text);
        keys.extend(quoted);
        for key in keys.into_iter().rev() {
            self.core.typeahead.push_front(TypeaheadEntry {
                key,
                remap: false,
                typed: false,
                recorded_with: None,
                silent: false,
            });
        }
        Ok(())
    }

    pub fn read_register(&self, name: char) -> Option<RegisterValue> {
        if name == '.' {
            return Some(RegisterValue::new(
                self.last_inserted_text(),
                RegisterKind::Char,
            ));
        }
        if name == '=' {
            return self.core.expr_register.clone();
        }
        self.core
            .registers
            .get(name, self.core.unnamed_is_clipboard())
    }

    pub(crate) fn last_inserted_text(&self) -> String {
        self.core
            .registers
            .get('.', self.core.unnamed_is_clipboard())
            .map_or_else(String::new, |v| v.text)
    }

    pub fn set_mark(&mut self, name: char) -> VimResult {
        let cur = self.core.cursor();
        if name == '\'' || name == '`' {
            self.push_jump(None);
            self.core.replaced_jump_mark = None;
        } else if name == '<' || name == '>' {
            let unset = if name == '<' {
                VisualUnset::Cursor
            } else {
                VisualUnset::Anchor
            };
            let buf = self.core.buffer_mut();
            if let Some(last) = buf.last_visual.as_mut() {
                if name == '<' {
                    last.anchor = cur;
                } else {
                    last.cursor = cur;
                }
                if last.unset != Some(unset) {
                    last.unset = None;
                }
            } else {
                buf.last_visual = Some(VisualState {
                    kind: VisualKind::Char,
                    anchor: cur,
                    cursor: cur,
                    to_eol: false,
                    eol_from: None,
                    eval_kind: None,
                    unset: Some(unset),
                    curswant: None,
                    select: false,
                });
            }
        } else if name.is_ascii_lowercase() || matches!(name, '[' | ']' | '"' | '^' | '.') {
            self.core.buffer_mut().marks.insert(name, cur);
        } else if name.is_ascii_uppercase() {
            let bid = self.core.buffer_id();
            self.core.global_marks.insert(
                name,
                super::GlobalMark {
                    buffer_id: bid,
                    pos: cur,
                },
            );
        } else {
            return Err(VimError::silent());
        }
        Ok(())
    }

    pub fn get_mark(&self, name: char) -> Option<(super::BufferId, Pos)> {
        if name.is_ascii_uppercase() || name.is_ascii_digit() {
            return self
                .core
                .global_marks
                .get(&name)
                .map(|m| (m.buffer_id, m.pos));
        }
        let key = if name == '`' { '\'' } else { name };
        let bid = self.core.buffer_id();
        if key == '<' || key == '>' {
            let last = self.core.buffer().last_visual.as_ref()?;
            let (start, end) = order_pos(last.anchor, last.cursor);
            let pos = match last.unset {
                Some(VisualUnset::Anchor) => last.cursor,
                Some(VisualUnset::Cursor) => last.anchor,
                None => {
                    if key == '<' {
                        start
                    } else {
                        end
                    }
                }
            };
            if last.kind == VisualKind::Line {
                return Some((
                    bid,
                    Pos::new(pos.row, if key == '<' { 0 } else { WANT_EOL }),
                ));
            }
            return Some((bid, pos));
        }
        let pos = self
            .core
            .buffer()
            .marks
            .get(&key)
            .copied()
            .or_else(|| (key == '"').then_some(Pos::new(0, 0)))?;
        Some((bid, pos))
    }

    pub fn push_jump(&mut self, at: Option<Pos>) {
        let pos = at.unwrap_or_else(|| self.core.cursor());
        self.set_jump_mark(pos);
        let bid = self.core.buffer_id();
        self.core.jumps.push(JumpEntry {
            buffer_id: bid,
            pos,
        });
        if self.core.jumps.len() > 100 {
            self.core.jumps.remove(0);
        }
        self.core.jump_index = self.core.jumps.len();
    }

    pub fn cleanup_jumps(&mut self) {
        let mut kept: Vec<JumpEntry> = Vec::with_capacity(self.core.jumps.len());
        let mut index = self.core.jump_index;
        let len = self.core.jumps.len();
        for i in 0..len {
            if self.core.jump_index == i {
                index = kept.len();
            }
            let jump = &self.core.jumps[i];
            let dup = self.core.jumps[i + 1..]
                .iter()
                .any(|other| other.buffer_id == jump.buffer_id && other.pos.row == jump.pos.row);
            if !dup {
                kept.push(jump.clone());
            }
        }
        self.core.jump_index = if self.core.jump_index == len {
            kept.len()
        } else {
            index
        };
        self.core.jumps = kept;
    }

    pub(crate) fn set_jump_mark(&mut self, at: Pos) {
        let bid = self.core.buffer_id();
        let old = self.core.buffer().marks.get(&'\'').copied();
        self.core.replaced_jump_mark = old.map(|pos| super::ReplacedJumpMark {
            buffer_id: bid,
            pos,
            jump_mark_deleted: false,
        });
        self.core.buffer_mut().marks.insert('\'', at);
    }

    pub(crate) fn check_jump_mark(&mut self) {
        let Some(replaced) = self.core.replaced_jump_mark.take() else {
            return;
        };
        if replaced.buffer_id != self.core.buffer_id() {
            return;
        }
        let mark = self.core.buffer().marks.get(&'\'').copied();
        let cur = self.core.cursor();
        let cursor = if self.core.mode == Mode::Normal && self.core.visual.is_none() {
            Pos::new(cur.row, cur.col.min(last_col(&self.core.lines()[cur.row])))
        } else {
            cur
        };
        if replaced.jump_mark_deleted || mark.is_none() || mark == Some(cursor) {
            self.core.buffer_mut().marks.insert('\'', replaced.pos);
        }
    }

    pub(crate) fn jump(&mut self, delta: isize) -> VimResult {
        self.cleanup_jumps();
        let target = self.core.jump_index as isize + delta;
        if target < 0 || target as usize >= self.core.jumps.len() {
            return Err(VimError::silent());
        }
        if self.core.jump_index == self.core.jumps.len() {
            self.push_jump(None);
            self.core.jump_index -= 1;
            if self.core.jump_index as isize + delta < 0 {
                return Err(VimError::silent());
            }
        }
        self.core.jump_index = (self.core.jump_index as isize + delta) as usize;
        let entry = self.core.jumps[self.core.jump_index].clone();
        if entry.buffer_id != self.core.buffer_id()
            && !self.host.show_buffer(&mut self.core, entry.buffer_id)
        {
            return Err(VimError::silent());
        }
        if entry.pos.row >= self.core.lines().len() {
            return Err(VimError::msg("E19: Mark has invalid line number"));
        }
        self.core.set_cursor(entry.pos);
        self.clamp_cursor();
        Ok(())
    }

    pub(crate) fn change_jump(&mut self, delta: isize) -> VimResult {
        let len = self.core.buffer().changes.len();
        if len == 0 {
            return Err(VimError::msg("E664: changelist is empty"));
        }
        let index = self.core.buffer().change_index;
        let raw = index as isize + delta;
        let target = if raw < 0 {
            if index == 0 {
                return Err(VimError::msg("E662: At start of changelist"));
            }
            0
        } else if raw as usize >= len {
            if index == len - 1 {
                return Err(VimError::msg("E663: At end of changelist"));
            }
            len - 1
        } else {
            raw as usize
        };
        self.core.buffer_mut().change_index = target;
        let pos = self.core.buffer().changes[target];
        self.core.set_cursor(pos);
        self.clamp_cursor();
        self.sync_want_col();
        Ok(())
    }

    pub(crate) fn toggle_recording(&mut self, register: Option<char>) -> VimResult {
        if self.core.executing_register {
            return Ok(());
        }
        if self.core.recording.is_none()
            && let Some(kind) = match register {
                Some(':') => Some(CmdlineType::Ex),
                Some('/') => Some(CmdlineType::SearchForward),
                Some('?') => Some(CmdlineType::SearchBackward),
                _ => None,
            }
        {
            self.host.open_command_window(&mut self.core, kind, "");
            return Ok(());
        }
        if let Some(rec) = self.core.recording.take() {
            let dropped = match self.core.current_key {
                Some((false, recorded_with, _)) => recorded_with.unwrap_or(0),
                _ => 1,
            };
            let trimmed = &rec.keys[..rec.keys.len().saturating_sub(dropped)];
            let text = keys_to_text(trimmed);
            self.core.registers.record(rec.register, &text);
            self.core.last_recorded_register = Some(rec.register.to_ascii_lowercase());
            return Ok(());
        }
        let Some(reg) = register else {
            return Err(VimError::silent());
        };
        if !(reg.is_ascii_alphanumeric() || reg == '"') {
            return Err(VimError::silent());
        }
        self.core.recording = Some(Recording {
            register: reg,
            keys: Vec::new(),
        });
        Ok(())
    }

    /// The keys `@` runs for a register. `@:` is typed as a command line, without `'<,'>` when Visual mode adds it.
    fn register_keys(&mut self, register: char) -> VimResult<(Vec<Key>, bool)> {
        if register == ':' {
            let line = self
                .core
                .last_command_line
                .clone()
                .ok_or_else(|| VimError::msg("E30: No previous command line"))?;
            let text = match line.strip_prefix("'<,'>") {
                Some(rest) if self.core.visual.is_some() => rest,
                _ => line.as_str(),
            };
            let mut keys = vec![Key::new_static(":")];
            for key in text_to_keys(text) {
                if key.as_str().chars().count() > 1 {
                    keys.push(Key::new_static("<C-v>"));
                }
                keys.push(key);
            }
            keys.push(Key::new_static("<C-j>"));
            return Ok((keys, false));
        }
        let value = self.read_register(register).ok_or_else(VimError::silent)?;
        let text = if value.kind == RegisterKind::Line {
            format!("{}\n", value.text)
        } else {
            value.text
        };
        Ok((text_to_keys(&text), true))
    }

    pub(crate) fn execute_register(&mut self, name: char, count: usize) -> VimResult {
        let register = if name == '@' {
            self.core
                .last_executed_register
                .ok_or_else(|| VimError::msg("E748: No previously used register"))?
        } else {
            name
        };
        self.core.last_executed_register = Some(register);
        let (keys, remap) = self.register_keys(register)?;
        for _ in 0..count {
            for key in keys.iter().rev() {
                self.core.typeahead.push_front(TypeaheadEntry {
                    key: key.clone(),
                    remap,
                    typed: false,
                    recorded_with: None,
                    silent: false,
                });
            }
        }
        self.core.executing_register = true;
        Ok(())
    }

    pub(crate) fn word_count(&mut self) {
        let text = self.core.text();
        let cur = self.core.cursor();
        let lines = self.core.lines();
        let words = text.split_whitespace().count();
        let before: usize = lines[..cur.row]
            .iter()
            .map(|l| l.split_whitespace().count())
            .sum();
        let bytes = text.len();
        let cur_line_len = char_len(&lines[cur.row]);
        let byte_off = pos_to_offset(lines, cur) + 1;
        let line_count = lines.len();
        self.set_message(&format!(
            "Col {} of {cur_line_len}; Line {} of {line_count}; Word {} of {words}; Byte {byte_off} of {bytes}",
            cur.col + 1,
            cur.row + 1,
            before + 1
        ));
    }
}
