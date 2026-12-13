use std::collections::HashSet;

use crate::algebra::folds;
use crate::algebra::patch::{Change, MarkMotion};
use crate::algebra::view;
use crate::block::BlockOp;
use crate::chars::{char_width, next_col, prev_col};
use crate::digraphs::digraph;
use crate::doc::end_of_inserted;
use crate::keys::{Key, text_to_keys};
use crate::motions::{MotionContext, MotionName, first_non_blank, resolve_motion};
use crate::options::OptionValue;
use crate::parser::{Command, CommandKind, char_argument};
use crate::pos::Pos;
use crate::searchutil::char_class;
use crate::textformat::{
    Continuation, ContinuationOptions, comment_leader_length, continuation, indent_width_of,
    smart_indent_opens,
};
use crate::transforms::{completion_candidates, leading_whitespace, shift_line};
use crate::utf8::{char_at, char_len, slice_chars, slice_from_char};
use crate::vimcursor::fwd_word_with_folds;

use super::input::LanguageScope;
use super::{
    BlockInsert, BlockInsertAt, CmdlineType, CtrlO, Host, InsertCode, InsertKind, InsertPending,
    InsertSession, LITERAL, LastChange, Mode, RepeatKind, TypeaheadEntry, VimEngine, VimResult,
    WANT_EOL, is_word_char, literal_text, typed_text,
};

#[derive(Debug, Clone)]
pub struct StartInsertOptions {
    pub command: Option<Command>,
    pub count: usize,
    pub repeat_kind: RepeatKind,
    pub kind: InsertKind,
    pub block: Option<BlockInsert>,
    pub auto_indent_row: Option<usize>,
    /// The insert counts as starting at the line's start, as Vim's `edit()` takes it for `o` and `O`.
    pub from_line_start: bool,
}

impl Default for StartInsertOptions {
    fn default() -> Self {
        Self {
            command: None,
            count: 1,
            repeat_kind: RepeatKind::Insert,
            kind: InsertKind::Insert,
            block: None,
            auto_indent_row: None,
            from_line_start: false,
        }
    }
}

pub type StartInsertOpts = StartInsertOptions;

impl<H: Host> VimEngine<H> {
    pub(crate) fn start_insert_simple(
        &mut self,
        command: Option<Command>,
        count: usize,
    ) -> VimResult {
        self.start_insert(StartInsertOptions {
            command,
            count,
            ..Default::default()
        })
    }

    pub(crate) fn start_insert_opts(&mut self, options: StartInsertOptions) -> VimResult {
        self.start_insert(options)
    }

    pub(crate) fn start_insert(&mut self, options: StartInsertOptions) -> VimResult {
        if options.block.is_none() {
            let at = self.core.cursor();
            let col = self.nearest_editable(at.row, at.col);
            self.core.set_cursor(Pos::new(at.row, col));
        }
        let cur = self.core.cursor();
        let rows: Vec<usize> = options
            .block
            .as_ref()
            .map_or_else(|| vec![cur.row], |b| b.rows.clone());
        let block_col = options.block.as_ref().map_or(cur.col, |b| b.col);
        for row in rows {
            let col = if row == cur.row {
                cur.col
            } else {
                block_col.min(char_len(&self.core.lines()[row]))
            };
            self.admit(&Change {
                start: Pos::new(row, col),
                old_text: String::new(),
                new_text: "x".to_owned(),
            })?;
        }
        self.core.mode = match options.kind {
            InsertKind::Insert => Mode::Insert,
            InsertKind::Replace => Mode::Replace,
        };
        self.core.ctrl_o = CtrlO::Off;
        self.reveal_cursor("always");
        self.fire("InsertEnter", None, None);
        let cur = self.core.cursor();
        let start = Pos::new(cur.row, if options.from_line_start { 0 } else { cur.col });
        self.core.insert = Some(InsertSession {
            kind: options.kind,
            count: options.count,
            repeat_kind: options.repeat_kind,
            keys: Vec::new(),
            start,
            start_orig: start,
            update_start_orig: true,
            replaced: Vec::new(),
            arrow_used: false,
            block_redo: false,
            need_undo: true,
            dont_sync_undo: false,
            keep_undo: false,
            stale_want: self.core.command_want_col,
            ins_at_eol: false,
            o_lnum: None,
            block: options.block,
            command: options.command,
            visual_repeat: None,
            auto_indent_row: options.auto_indent_row,
            inserted_space: false,
        });
        self.core.last_insert_key = None;
        Ok(())
    }

    pub(crate) fn record_insert(&mut self, keys: &[Key]) {
        let Some(session) = self.core.insert.as_mut() else {
            return;
        };
        if session.block_redo {
            return;
        }
        if !session.arrow_used {
            session.keys.extend(keys.iter().cloned());
        } else if !self.core.repeating
            && let Some(last) = self.core.last_change.as_mut()
        {
            last.after_keys
                .get_or_insert_with(Vec::new)
                .extend(keys.iter().cloned());
        }
    }

    pub(crate) fn stop_insert(&mut self, end: Pos) {
        let Some(session) = self.core.insert.as_mut() else {
            return;
        };
        session.replaced.clear();
        let keys = session.keys.clone();
        let command = session.command.clone();
        let visual_repeat = session.visual_repeat;
        let start = session.start;
        self.core
            .registers
            .set_read_only(crate::registers::ReadOnlyName::Dot, typed_text(&keys));
        if let Some(cmd) = command
            && !self.core.repeating
        {
            self.core.last_change = Some(LastChange {
                command: cmd,
                insert_keys: keys,
                after_keys: None,
                visual: visual_repeat,
            });
        }
        self.set_change_marks(start, end);
    }

    fn start_arrow(&mut self, end: Pos, end_change: bool) {
        let arrow_used = self.core.insert.as_ref().is_none_or(|s| s.arrow_used);
        if arrow_used || !end_change {
            return;
        }
        self.stop_insert(end);
        if let Some(session) = self.core.insert.as_mut() {
            session.inserted_space = false;
            session.arrow_used = true;
        }
    }

    fn save_cursor_line_for_insert(&mut self) -> VimResult {
        self.open_undo_step(None)?;
        let cur_row = self.core.cursor().row;
        let save_full = {
            let cur_node = self.core.buffer().history.current_node();
            cur_node.saves.as_ref().is_some_and(|s| !s.is_empty()) || cur_node.patch.is_empty()
        };
        if save_full {
            self.save_for_undo(cur_row, 1)?;
        } else {
            self.save_line_for_u(cur_row, None);
        }
        Ok(())
    }

    pub(crate) fn stop_arrow(&mut self) -> VimResult {
        let cur = self.core.cursor();
        let (arrow_used, need_undo) = {
            let Some(session) = self.core.insert.as_ref() else {
                return Ok(());
            };
            (session.arrow_used, session.need_undo)
        };
        if arrow_used {
            if let Some(session) = self.core.insert.as_mut() {
                session.start = cur;
                if session.start.col > session.start_orig.col && !session.need_undo {
                    session.update_start_orig = false;
                }
            }
            if let Some(last) = self.core.last_change.as_mut() {
                last.after_keys = None;
            }
            self.save_cursor_line_for_insert()?;
            if let Some(session) = self.core.insert.as_mut() {
                session.need_undo = false;
                session.arrow_used = false;
                session.keys.clear();
                session.count = 1;
                session.repeat_kind = RepeatKind::Insert;
                session.command = Some(Command {
                    keys: vec![Key::new_static("i")],
                    count: None,
                    register: None,
                    kind: CommandKind::Action {
                        action: "i".to_owned(),
                        arg: None,
                        arg2: None,
                    },
                });
                session.visual_repeat = None;
                session.block = None;
                session.auto_indent_row = None;
            }
        } else if need_undo {
            self.save_cursor_line_for_insert()?;
            if let Some(session) = self.core.insert.as_mut() {
                if cur < session.start {
                    session.start = cur;
                }
                session.need_undo = false;
            }
        }
        self.open_folds_at_cursor();
        Ok(())
    }

    pub(crate) fn insert_key(&mut self, key: &Key) -> VimResult {
        let (should_sync, arrow_used) = {
            let Some(session) = self.core.insert.as_mut() else {
                return Ok(());
            };
            if session.update_start_orig {
                session.start_orig = session.start;
            }
            let sync = !session.arrow_used && session.count <= 1;
            session.keep_undo = session.dont_sync_undo;
            session.dont_sync_undo = false;
            (sync, session.arrow_used)
        };
        if should_sync {
            self.sync_want_col();
        }
        self.core.insert_key_before = self.core.last_insert_key.take();
        self.core.last_insert_key = Some(key.clone());
        if arrow_used {
            self.close_undo_group();
        }
        if self.core.insert_code.is_some() && self.literal_key(key)? {
            return Ok(());
        }
        if let Some(pending) = self.core.insert_pending {
            match pending {
                InsertPending::CtrlK => {
                    let ch = char_argument(key).and_then(|s| s.chars().next());
                    self.core.insert_pending = None;
                    let Some(ch) = ch else {
                        self.core.digraph_first = None;
                        return Ok(());
                    };
                    if let Some(first) = self.core.digraph_first.take() {
                        let text =
                            digraph(first, ch).map_or_else(|| ch.to_string(), |c| c.to_string());
                        self.record_insert(&[Key::new_static("<C-v>")]);
                        return self.insert_normal_char(&text);
                    }
                    self.core.digraph_first = Some(ch);
                    self.core.insert_pending = Some(InsertPending::CtrlK);
                    return Ok(());
                }
                InsertPending::CtrlG => {
                    self.core.insert_pending = None;
                    return self.insert_ctrl_g(key);
                }
                InsertPending::CtrlX => {
                    self.core.insert_pending = None;
                    if self.host.complete_insert(&mut self.core, key)? {
                        return Ok(());
                    }
                    match key.as_str() {
                        "<C-l>" => {
                            self.start_line_completion()?;
                            return Ok(());
                        }
                        "<C-n>" | "<C-p>" => {
                            self.start_completion(key == "<C-p>")?;
                            return Ok(());
                        }
                        "<C-e>" | "<C-y>" => {
                            self.scroll_lines(if key == "<C-e>" { 1 } else { -1 });
                            self.core.insert_pending = Some(InsertPending::CtrlX);
                            return Ok(());
                        }
                        _ => {}
                    }
                }
                InsertPending::CtrlV => {
                    self.core.insert_pending = None;
                    if key.single_char().is_some_and(|c| {
                        c.is_ascii_digit() || matches!(c, 'u' | 'U' | 'x' | 'X' | 'o' | 'O')
                    }) {
                        self.core.insert_code = Some(InsertCode {
                            hex: false,
                            octal: false,
                            unicode: None,
                            value: 0,
                            digits: 0,
                            shown: String::new(),
                        });
                        if self.literal_key(key)? {
                            return Ok(());
                        }
                    }
                    let lit = literal_text(key);
                    return self.insert_literal(&lit);
                }
                InsertPending::CtrlR => {
                    if matches!(key.as_str(), "<C-r>" | "<C-o>" | "<C-p>") {
                        return Ok(());
                    }
                    self.core.insert_pending = None;
                    if matches!(key.as_str(), "<Esc>" | "<C-c>") {
                        return Ok(());
                    }
                    if key == "=" {
                        self.open_cmdline_ex(CmdlineType::Expr, "", None, None, None);
                        if let Some(cmd) = self.core.cmdline.as_mut() {
                            cmd.origin.insert = true;
                        }
                        return Ok(());
                    }
                    if key == "." {
                        return self.retype_inserted();
                    }
                    if let Some(reg_ch) = key.single_char()
                        && let Some(value) = self.read_register(reg_ch)
                    {
                        if reg_ch == '-' && value.kind == crate::registers::RegisterKind::Char {
                            return self.put_small_delete(&value.text);
                        }
                        let text = if value.kind == crate::registers::RegisterKind::Line {
                            format!("{}\n", value.text)
                        } else {
                            value.text
                        };
                        self.type_register(&text);
                    }
                    return Ok(());
                }
            }
        }

        if let Some(rest) = key.as_str().strip_prefix(LITERAL) {
            self.stop_arrow()?;
            self.record_insert(std::slice::from_ref(key));
            return self.insert_text(rest);
        }

        if self.core.completion.is_some() {
            match key.as_str() {
                "<C-n>" | "<Tab>" | "<Down>" => return self.cycle_completion(1),
                "<C-p>" | "<S-Tab>" | "<Up>" => return self.cycle_completion(-1),
                "<C-y>" => {
                    self.accept_completion();
                    return Ok(());
                }
                "<CR>" if self.core.completion.as_ref().is_some_and(|c| c.index >= 0) => {
                    self.accept_completion();
                    return Ok(());
                }
                "<C-e>" => return self.cancel_completion(),
                _ => self.accept_completion(),
            }
        }

        match key.as_str() {
            "<Esc>" | "<C-c>" => return self.exit_insert(key == "<C-c>"),
            "<C-o>" => return self.insert_ctrl_o(),
            "<C-r>" => {
                self.core.insert_pending = Some(InsertPending::CtrlR);
                return Ok(());
            }
            "<C-v>" | "<C-q>" => {
                self.record_insert(&[Key::new_static("<C-v>")]);
                self.core.insert_pending = Some(InsertPending::CtrlV);
                return Ok(());
            }
            "<C-k>" => {
                self.core.insert_pending = Some(InsertPending::CtrlK);
                self.core.digraph_first = None;
                return Ok(());
            }
            "<C-g>" => {
                self.core.insert_pending = Some(InsertPending::CtrlG);
                return Ok(());
            }
            "<C-^>" => {
                if self.core.has_language_mappings() {
                    let on = self.core.language_mappings(LanguageScope::Insert);
                    self.core
                        .options
                        .set("iminsert", OptionValue::Num(i64::from(!on)));
                }
                return Ok(());
            }
            "<C-x>" => {
                self.core.insert_pending = Some(InsertPending::CtrlX);
                return Ok(());
            }
            "<C-n>" | "<C-p>" | "<C-Space>" => return self.start_completion(key == "<C-p>"),
            "<Insert>" => {
                self.record_insert(&[Key::new_static("<Insert>")]);
                if let Some(session) = self.core.insert.as_mut() {
                    session.kind = match session.kind {
                        InsertKind::Insert => InsertKind::Replace,
                        InsertKind::Replace => InsertKind::Insert,
                    };
                    self.core.mode = match session.kind {
                        InsertKind::Insert => Mode::Insert,
                        InsertKind::Replace => Mode::Replace,
                    };
                }
                return Ok(());
            }
            "<Left>" | "<Right>" | "<Up>" | "<Down>" | "<Home>" | "<End>" | "<S-Left>"
            | "<S-Right>" | "<C-Left>" | "<C-Right>" => {
                return self.insert_move(key, None);
            }
            _ => {}
        }

        if key == "<CR>" && self.host.accept_line(&mut self.core)? {
            return Ok(());
        }

        match key.as_str() {
            "<CR>" | "<C-j>" | "<C-m>" => {
                self.stop_arrow()?;
                self.record_insert(&[Key::new_static("<C-j>")]);
                self.insert_newline()?;
                self.open_folds_at_cursor();
                return Ok(());
            }
            "<BS>" | "<C-h>" | "<C-w>" | "<C-u>" => return self.insert_backspace(key),
            "<Del>" => {
                self.stop_arrow()?;
                let Pos { row, col } = self.core.cursor();
                let line_len = char_len(&self.core.lines()[row]);
                if col < line_len {
                    self.replace(Pos::new(row, col), Pos::new(row, col + 1), "")?;
                } else if row + 1 < self.core.lines().len() {
                    self.join_with_next(row, col)?;
                }
                self.record_insert(&[Key::new_static("<Del>")]);
                return Ok(());
            }
            "<Tab>" => return self.insert_tab(),
            "<C-t>" | "<C-d>" => {
                self.stop_arrow()?;
                self.record_insert(std::slice::from_ref(key));
                return self.insert_shift(key == "<C-t>");
            }
            "<C-a>" => return self.retype_inserted(),
            "<C-e>" | "<C-y>" => return self.copy_from_line(if key == "<C-e>" { 1 } else { -1 }),
            _ => {}
        }

        if key.single_char().is_some() {
            return self.insert_normal_char(key.as_str());
        }
        if is_function_key(key.as_str()) {
            return self.insert_key_name(key.as_str());
        }
        Ok(())
    }

    fn literal_key(&mut self, key: &Key) -> VimResult<bool> {
        let Some(mut code) = self.core.insert_code.take() else {
            return Ok(false);
        };
        let ch = key.single_char();
        if matches!(ch, Some('x' | 'X')) {
            code.hex = true;
        } else if matches!(ch, Some('o' | 'O')) {
            code.octal = true;
        } else if matches!(ch, Some('u' | 'U')) {
            code.unicode = ch;
        } else {
            let valid = ch.is_some_and(|c| {
                if code.hex || code.unicode.is_some() {
                    c.is_ascii_hexdigit()
                } else if code.octal {
                    ('0'..='7').contains(&c)
                } else {
                    c.is_ascii_digit()
                }
            });
            if !valid {
                if code.digits == 0 {
                    let lit = literal_text(key);
                    self.insert_literal(&lit)?;
                    return Ok(true);
                }
                self.insert_code_point(code.value)?;
                return Ok(false);
            }
            let c = ch.unwrap();
            let base = if code.hex || code.unicode.is_some() {
                16
            } else if code.octal {
                8
            } else {
                10
            };
            let digit = c.to_digit(base).unwrap_or(0);
            code.value = code.value.saturating_mul(base).saturating_add(digit);
            code.digits += 1;
        }
        if let Some(c) = ch {
            code.shown.push(c);
        }
        if code.value > 255 && code.unicode.is_none() {
            code.value = 255;
        }
        let limit = if code.hex {
            2
        } else if code.unicode == Some('u') {
            4
        } else if code.unicode == Some('U') {
            8
        } else {
            3
        };
        if code.digits >= limit {
            self.insert_code_point(code.value)?;
        } else {
            self.core.insert_code = Some(code);
        }
        Ok(true)
    }

    fn insert_key_name(&mut self, name: &str) -> VimResult {
        self.stop_arrow()?;
        let keys: Vec<Key> = name.chars().map(Key::from_char).collect();
        self.record_insert(&keys);
        if name.len() > 1 {
            self.insert_text(&name[..name.len() - 1])?;
        }
        self.insert_typed_text(">")
    }

    fn insert_code_point(&mut self, value: u32) -> VimResult {
        let ch = char::from_u32(value.min(0x10_ffff)).unwrap_or('\u{FFFD}');
        let s = ch.to_string();
        self.insert_literal(&s)
    }

    fn insert_literal(&mut self, text: &str) -> VimResult {
        if text.len() > 1 && text.starts_with('<') && text.ends_with('>') {
            return self.insert_key_name(text);
        }
        self.stop_arrow()?;
        let rec: Vec<Key> = if text.len() == 1 && text.as_bytes()[0].is_ascii_digit() {
            format!("{:03}", text.as_bytes()[0])
                .chars()
                .map(Key::from_char)
                .collect()
        } else {
            vec![Key::from(text)]
        };
        self.record_insert(&rec);
        self.insert_typed_text(text)
    }

    fn insert_ctrl_g(&mut self, key: &Key) -> VimResult {
        match key.as_str() {
            "u" => {
                self.close_undo_group();
                let cur = self.core.cursor();
                if let Some(session) = self.core.insert.as_mut() {
                    session.need_undo = true;
                    session.update_start_orig = false;
                    session.start = cur;
                }
            }
            "U" => {
                if let Some(session) = self.core.insert.as_mut() {
                    session.dont_sync_undo = true;
                }
            }
            "k" | "<C-k>" | "<Up>" => {
                let start = self.core.insert.as_ref().map(|s| s.start);
                self.insert_move(&Key::new_static("<Up>"), start)?;
            }
            "j" | "<C-j>" | "<Down>" => {
                let start = self.core.insert.as_ref().map(|s| s.start);
                self.insert_move(&Key::new_static("<Down>"), start)?;
            }
            _ => {}
        }
        Ok(())
    }

    fn type_register(&mut self, text: &str) {
        if let Some(session) = self.core.insert.as_mut() {
            session.inserted_space = false;
        }
        let mut keys: Vec<Key> = Vec::new();
        for key in text_to_keys(text) {
            if key.as_str().len() > 1 && !matches!(key.as_str(), "<CR>" | "<Tab>" | "<C-j>") {
                keys.push(Key::new_static("<C-v>"));
                keys.push(key);
            } else if key == "<C-j>" {
                keys.push(Key::new_static("<CR>"));
            } else {
                keys.push(key);
            }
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

    fn put_small_delete(&mut self, text: &str) -> VimResult {
        let is_replace = self
            .core
            .insert
            .as_ref()
            .is_some_and(|s| s.kind == InsertKind::Replace);
        self.record_insert(&[Key::new_static("<C-r>"), Key::new_static("-")]);
        self.open_undo_step(None)?;
        let Pos { row, col } = self.core.cursor();
        if is_replace {
            let line_len = char_len(&self.core.lines()[row]);
            let width = char_len(text);
            let end = line_len.min(col + width);
            if end > col {
                self.replace(Pos::new(row, col), Pos::new(row, end), "")?;
            }
        }
        let mut start = self.core.cursor();
        if is_replace {
            let rest = char_len(&self.core.lines()[row]);
            if col < rest && col + 1 >= rest {
                start.col = col + 1;
            }
        }
        self.replace(start, start, text)?;
        let end = end_of_inserted(start, text);
        let mark_end = if text.is_empty() {
            start
        } else {
            self.char_before(end)
        };
        self.set_change_marks(start, mark_end);
        self.core.set_cursor(end);
        Ok(())
    }

    fn copy_from_line(&mut self, delta: isize) -> VimResult {
        let cur = self.core.cursor();
        let target_row = cur.row as isize + delta;
        let lines = self.core.lines();
        if target_row < 0 || target_row as usize >= lines.len() {
            return Ok(());
        }
        let tabstop = self.core.tabstop();
        let column = view::display_column(&lines[cur.row], cur.col, tabstop);
        let source = &lines[target_row as usize];
        let index = view::column_at(source, column, tabstop);
        let Some(ch) = char_at(source, index) else {
            return Ok(());
        };
        if (ch as u32) < 0x100 && !ch.is_ascii_alphanumeric() {
            self.record_insert(&[Key::new_static("<C-v>")]);
        }
        let s = ch.to_string();
        self.insert_typed(&s)
    }

    /// A character inserted as Vim's `edit()` inserts one at its `normalchar` label, which then opens folds at the
    /// cursor.
    fn insert_normal_char(&mut self, ch: &str) -> VimResult {
        self.insert_typed(ch)?;
        self.open_folds_at_cursor();
        Ok(())
    }

    fn insert_typed(&mut self, ch: &str) -> VimResult {
        self.stop_arrow()?;
        if ch == " "
            && let Some(session) = self.core.insert.as_mut()
        {
            session.inserted_space = true;
        }
        self.record_insert(&[Key::from(ch)]);
        self.insert_typed_text(ch)
    }

    fn insert_typed_text(&mut self, ch: &str) -> VimResult {
        let Pos { row, col } = self.core.cursor();
        let line = self.core.lines()[row].clone();
        let line_len = char_len(&line);
        let is_replace = self
            .core
            .insert
            .as_ref()
            .is_some_and(|s| s.kind == InsertKind::Replace);
        if is_replace && col < line_len {
            let cur_ch = char_at(&line, col).map(|c| c.to_string());
            if let Some(session) = self.core.insert.as_mut() {
                session.replaced.push(cur_ch.clone());
            }
            if cur_ch.as_deref() == Some(ch) {
                self.mark_change(Pos::new(row, col));
            } else {
                self.replace(Pos::new(row, col), Pos::new(row, col + 1), ch)?;
            }
            self.core.set_cursor(Pos::new(row, col + 1));
            return Ok(());
        }
        if is_replace && let Some(session) = self.core.insert.as_mut() {
            session.replaced.push(None);
        }
        if ch == "}"
            && self.core.options.bool("smartindent")
            && col > 0
            && slice_chars(&line, 0, col).trim().is_empty()
        {
            let dedented = shift_line(
                slice_chars(&line, 0, col),
                -1,
                self.core.shiftwidth(),
                self.core.options.bool("expandtab"),
                self.core.tabstop(),
            );
            let dedented_len = char_len(&dedented);
            self.replace(Pos::new(row, 0), Pos::new(row, col), &dedented)?;
            self.core.set_cursor(Pos::new(row, dedented_len));
        }
        self.format_before_inserting(ch)?;
        self.insert_text(ch)?;
        if let Some(session) = self.core.insert.as_mut()
            && session.auto_indent_row == Some(row)
        {
            session.auto_indent_row = None;
        }
        Ok(())
    }

    /// Marks from `from` on the broken row follow their text to the next row, as `mark_col_adjust()` has them.
    fn move_marks_to_broken_line(&mut self, row: usize, from: usize, fewer_cols: isize) {
        let visit = |pos: &mut Pos| {
            if pos.row == row && pos.col >= from {
                pos.row = row + 1;
                pos.col = if pos.col as isize <= fewer_cols {
                    0
                } else {
                    (pos.col as isize - fewer_cols) as usize
                };
            }
            false
        };
        self.move_marks(visit);
        for set in self.core.anchor_sets.values_mut() {
            for tracked in set {
                visit(&mut tracked.pos);
            }
        }
    }

    /// The indent of the line where the C comment that ends at `column` of `row` starts, as `findmatch()` finds it.
    fn comment_start_indent(&self, row: usize, column: usize) -> Option<usize> {
        let lines = self.core.lines();
        let tabstop = self.core.tabstop();
        (0..=row).rev().find_map(|r| {
            let chars: Vec<char> = lines[r].chars().collect();
            let last_start = if r == row {
                column.saturating_sub(1)
            } else {
                usize::MAX
            };
            chars
                .windows(2)
                .take(last_start.saturating_add(1))
                .any(|w| w == ['/', '*'])
                .then(|| indent_width_of(&lines[r], tabstop))
        })
    }

    /// `internal_format()` for the default 'formatoptions' ("tcq"), run by `insertchar()` before a non-blank character
    /// goes in: while the line would end past 'textwidth', it is broken at the last blank within the margin, or at the
    /// first one after it, and the cursor stays with its text.
    fn format_before_inserting(&mut self, ch: &str) -> VimResult {
        let textwidth = self.core.options.num("textwidth");
        let typed = ch.chars().next().unwrap_or(' ');
        if textwidth <= 0
            || typed == ' '
            || typed == '\t'
            || self.region_at(self.core.cursor().row).is_some()
        {
            return Ok(());
        }
        let textwidth = textwidth as usize;
        let tabstop = self.core.tabstop();
        let autoindent = self.core.options.bool("autoindent");
        let smartindent = self.core.options.bool("smartindent");
        let expandtab = self.core.options.bool("expandtab");
        let shiftwidth = self.core.shiftwidth();
        let is_blank = |c: Option<&char>| matches!(c, Some(' ' | '\t'));
        let cells = char_width(typed, 0, tabstop).max(1);
        let start = self.core.cursor();
        let pinned =
            !autoindent && is_blank(self.core.lines()[start.row].chars().nth(start.col).as_ref());
        let mut no_leader = false;
        for _ in 0..10_000 {
            let Pos {
                row,
                col: start_col,
            } = self.core.cursor();
            let real = self.core.lines()[row].clone();
            let text: Vec<char> = if pinned {
                real.chars()
                    .enumerate()
                    .map(|(i, c)| if i == start_col { 'x' } else { c })
                    .collect()
            } else {
                real.chars().collect()
            };
            let text_str: String = text.iter().collect();
            if self.vcol_in(row, &text_str, start_col) + cells <= textwidth {
                break;
            }
            let do_comments = !no_leader;
            let leader_length = if do_comments {
                comment_leader_length(&text_str)
            } else {
                0
            };
            if leader_length == 0 {
                no_leader = true;
            }
            if start_col == 0 {
                break;
            }
            let want_col = self.col_at_in(row, &text_str, textwidth);
            let mut at = start_col;
            let mut found_col = 0;
            let mut first = true;
            loop {
                let here = if first {
                    Some(typed)
                } else {
                    text.get(at).copied()
                };
                first = false;
                if is_blank(here.as_ref()) {
                    let mut c = here;
                    while at > 0 && is_blank(c.as_ref()) {
                        at -= 1;
                        c = text.get(at).copied();
                    }
                    if at == 0 && is_blank(c.as_ref()) {
                        break;
                    }
                    if at < leader_length {
                        break;
                    }
                    at += 1;
                    found_col = at;
                    if at <= want_col {
                        break;
                    }
                }
                if at == 0 {
                    break;
                }
                at -= 1;
            }
            if found_col == 0 {
                break;
            }
            let mut text_start = found_col;
            while is_blank(text.get(text_start)) {
                text_start += 1;
            }
            let carried = start_col.saturating_sub(text_start);
            let prefix = slice_chars(&real, 0, found_col).to_owned();
            let rest: String = text[found_col..].iter().collect();
            let comment_indent = |column: usize| self.comment_start_indent(row, column);
            let Continuation { indent, leader } = continuation(
                &prefix,
                &rest,
                &ContinuationOptions {
                    autoindent,
                    smartindent,
                    tabstop,
                    expandtab,
                    shiftwidth,
                    do_comments,
                    comment_start_indent: &comment_indent,
                },
            );
            if let Some(session) = self.core.insert.as_mut()
                && session.kind == InsertKind::Replace
            {
                session.replaced.push(None);
            }
            let lead = format!("\n{indent}{leader}");
            self.replace(Pos::new(row, found_col), Pos::new(row, text_start), &lead)?;
            let lead_len = char_len(&indent) + char_len(&leader);
            self.move_marks_to_broken_line(
                row,
                text_start,
                text_start as isize - lead_len as isize,
            );
            let new_len = char_len(&self.core.lines()[row + 1]);
            self.core
                .set_cursor(Pos::new(row + 1, new_len.min(lead_len + carried)));
            if let Some(session) = self.core.insert.as_mut() {
                session.auto_indent_row = None;
            }
        }
        Ok(())
    }

    pub fn insert_text(&mut self, text: &str) -> VimResult {
        let start = self.core.cursor();
        self.replace(start, start, text)?;
        self.core.set_cursor(end_of_inserted(start, text));
        Ok(())
    }

    fn insert_newline(&mut self) -> VimResult {
        if let Some(session) = self.core.insert.as_mut() {
            session.inserted_space = false;
        }
        self.core.buffer_mut().line_undo = None;
        let Pos { row, col } = self.core.cursor();
        let line = self.core.lines()[row].clone();
        let line_len = char_len(&line);
        let auto_row = self.core.insert.as_ref().and_then(|s| s.auto_indent_row);
        let width = self.protected_width(row);
        let prefix = self.opened_row_prefix(row);
        let tail = slice_from_char(&line, width);
        if auto_row == Some(row) && tail.trim().is_empty() && line_len > width {
            self.as_one_change(Pos::new(row, col), false, |e| {
                e.replace(Pos::new(row, width), Pos::new(row, line_len), "")?;
                e.core.set_cursor(Pos::new(row, width));
                if let Some(session) = e.core.insert.as_mut() {
                    session.auto_indent_row = None;
                }
                e.insert_text(&format!("\n{prefix}{tail}"))
            })?;
            self.mark_change(Pos::new(row + 1, 0));
            let new_row = self.core.cursor().row;
            if let Some(session) = self.core.insert.as_mut() {
                session.auto_indent_row = Some(new_row);
            }
            return Ok(());
        }
        if let Some(session) = self.core.insert.as_mut()
            && session.kind == InsertKind::Replace
        {
            session.replaced.push(None);
        }
        let before = slice_chars(&line, 0, col);
        let after = slice_chars(&line, col, line_len);
        let mut indent = if self.copies_indent() {
            self.copied_indent(slice_chars(&line, width.min(col), col))
        } else {
            String::new()
        };
        if self.core.options.bool("smartindent") && smart_indent_opens(before) {
            indent = self.deeper(&indent);
        }
        let stripped_space = if self.core.options.bool("autoindent") {
            char_len(after) - char_len(after.trim_start())
        } else {
            0
        };
        let inserted = format!("\n{prefix}{indent}");
        self.replace(
            Pos::new(row, col),
            Pos::new(row, col + stripped_space),
            &inserted,
        )?;
        self.core
            .set_cursor(Pos::new(row + 1, char_len(&prefix) + char_len(&indent)));
        if let Some(session) = self.core.insert.as_mut() {
            session.auto_indent_row = if indent.is_empty() {
                None
            } else {
                Some(row + 1)
            };
        }
        Ok(())
    }

    fn insert_backspace(&mut self, key: &Key) -> VimResult {
        let Pos { row, col } = self.core.cursor();
        if row == 0 && col == 0 {
            return Ok(());
        }
        let spans = self.editable_columns(row);
        let joins_above = spans.as_ref().is_some_and(|spans| {
            self.region_at(row)
                .is_some_and(|region| !region.read_only && row > region.start)
                && spans.first().is_some_and(|&(from, _)| from == col)
        });
        let floor = match &spans {
            Some(spans) => spans
                .iter()
                .find(|&&(from, to)| from < col && col <= to)
                .map(|&(from, _)| from),
            None => Some(0),
        };
        if floor.is_none() && !joins_above {
            return Ok(());
        }
        let floor = floor.unwrap_or(0);
        self.stop_arrow()?;
        let line = self.core.lines()[row].clone();
        let line_len = char_len(&line);
        let replacing = self
            .core
            .insert
            .as_ref()
            .is_some_and(|s| s.kind == InsertKind::Replace);
        if col == 0 || joins_above {
            let prev_len = char_len(&self.core.lines()[row - 1]);
            let start_row = self.core.insert.as_ref().map_or(0, |s| s.start.row);
            if row == start_row
                && let Some(session) = self.core.insert.as_mut()
            {
                session.start = Pos::new(row - 1, prev_len);
            }
            if replacing && let Some(session) = self.core.insert.as_mut() {
                session.replaced.pop();
            }
            if !replacing || row > start_row {
                self.join_with_next(row - 1, prev_len)?;
            }
            self.core.set_cursor(Pos::new(row - 1, prev_len));
        } else {
            let mode = match key.as_str() {
                "<C-w>" => BsMode::Word,
                "<C-u>" => BsMode::Line,
                _ => BsMode::Char,
            };
            let sts = self.core.options.num("softtabstop");
            let sts_width = if sts < 0 {
                self.core.shiftwidth()
            } else {
                sts as usize
            };
            let inserted_space = self.core.insert.as_ref().is_some_and(|s| s.inserted_space);
            let before = char_at(&line, col - 1);
            let space_before = before == Some(' ') && !inserted_space;
            if mode == BsMode::Char
                && !replacing
                && sts_width != 0
                && (before == Some('\t') || space_before)
            {
                if let Some(session) = self.core.insert.as_mut() {
                    session.inserted_space = false;
                }
                self.backspace_soft_tab(row, col, floor, sts_width)?;
            } else {
                let mut at = col;
                let mut inside_word = false;
                let word_mode = mode == BsMode::Word;
                let mut word_char = false;
                let mut current_class = if col < line_len {
                    char_class(char_at(&line, col).unwrap())
                } else {
                    0
                };
                let indent = first_non_blank(&line);
                let stop = floor.max(
                    if mode == BsMode::Line && self.core.options.bool("autoindent") && indent < col
                    {
                        indent
                    } else {
                        0
                    },
                );
                let start_orig = self
                    .core
                    .insert
                    .as_ref()
                    .map_or(Pos::new(0, 0), |s| s.start_orig);
                loop {
                    at = prev_col(&line, at);
                    let ch = char_at(&line, at).unwrap();
                    let previous_class = current_class;
                    current_class = char_class(ch);
                    if word_mode && !inside_word && !ch.is_whitespace() {
                        inside_word = true;
                        word_char = is_word_char(ch);
                    } else if word_mode
                        && inside_word
                        && (ch.is_whitespace()
                            || is_word_char(ch) != word_char
                            || previous_class != current_class)
                    {
                        at = next_col(&line, at);
                        break;
                    }
                    if replacing {
                        self.restore_replaced(row, at)?;
                    }
                    if mode == BsMode::Char {
                        break;
                    }
                    if at <= stop || (row == start_orig.row && at == start_orig.col) {
                        break;
                    }
                }
                if !replacing {
                    self.replace(Pos::new(row, at), Pos::new(row, col), "")?;
                }
                self.core.set_cursor(Pos::new(row, at));
            }
            let new_col = self.core.cursor().col;
            if let Some(session) = self.core.insert.as_mut()
                && row == session.start_orig.row
                && new_col < session.start_orig.col
            {
                session.start_orig = Pos::new(row, new_col);
            }
        }
        if (self.core.cursor().col <= 1 || col == 0 || joins_above)
            && let Some(session) = self.core.insert.as_mut()
        {
            session.auto_indent_row = None;
        }
        self.record_insert(std::slice::from_ref(key));
        self.open_folds_at_cursor();
        Ok(())
    }

    /// Vim's `ins_bs()` for 'softtabstop': back to the previous stop, replacing the whitespace before it with spaces.
    fn backspace_soft_tab(
        &mut self,
        row: usize,
        col: usize,
        floor: usize,
        width: usize,
    ) -> VimResult {
        let line = self.core.lines()[row].clone();
        let tabstop = self.core.tabstop();
        let chars: Vec<char> = line.chars().collect();
        let size_at =
            |index: usize, start_vcol: usize| char_width(chars[index], start_vcol, tabstop);
        let mut vcol = 0;
        let mut space_index = 0;
        let mut space_vcol = 0;
        let mut previous_white = false;
        for (i, &ch) in chars.iter().enumerate().take(col) {
            let white = ch == ' ' || ch == '\t';
            if !previous_white && white {
                space_index = i;
                space_vcol = vcol;
            }
            vcol += size_at(i, vcol);
            previous_white = white;
        }
        let mut want = vcol.saturating_sub(1);
        want -= want % width;
        while space_index < chars.len() && space_vcol + size_at(space_index, space_vcol) <= want {
            space_vcol += size_at(space_index, space_vcol);
            space_index += 1;
        }
        let from = floor.max(space_index);
        let fill = want.saturating_sub(space_vcol);
        self.replace(Pos::new(row, from), Pos::new(row, col), &" ".repeat(fill))?;
        self.core.set_cursor(Pos::new(row, from + fill));
        Ok(())
    }

    fn join_with_next(&mut self, row: usize, col: usize) -> VimResult {
        let next = Pos::new(row + 1, self.joined_prefix_width(row + 1));
        self.save_rows_for_undo(row, 2)?;
        self.with_mark_motion(MarkMotion::Text, |e| {
            e.replace(Pos::new(row, col), next, "")
        })?;
        self.mark_change(Pos::new(row + 1, 0));
        Ok(())
    }

    fn restore_replaced(&mut self, row: usize, col: usize) -> VimResult {
        let original = {
            let Some(session) = self.core.insert.as_mut() else {
                return Ok(());
            };
            if session.replaced.is_empty() {
                return Ok(());
            }
            session.replaced.pop().flatten()
        };
        let end = next_col(&self.core.lines()[row], col);
        self.replace(
            Pos::new(row, col),
            Pos::new(row, end),
            original.as_deref().unwrap_or(""),
        )
    }

    fn insert_shift(&mut self, increase: bool) -> VimResult {
        if let Some(session) = self.core.insert.as_mut() {
            session.inserted_space = false;
        }
        let Pos { row, col } = self.core.cursor();
        let line = self.core.lines()[row].clone();
        let tabstop = self.core.tabstop();
        let before_is_zero_or_caret = self
            .core
            .insert_key_before
            .as_ref()
            .is_some_and(|k| k == "0" || k == "^");
        if !increase && before_is_zero_or_caret && col > 0 {
            self.replace(Pos::new(row, col - 1), Pos::new(row, col), "")?;
            self.core.set_cursor(Pos::new(row, col - 1));
            let original = self.core.insert.as_mut().and_then(|s| {
                if s.kind == InsertKind::Replace {
                    s.replaced.pop().flatten()
                } else {
                    None
                }
            });
            if let Some(orig) = original {
                self.replace(Pos::new(row, col - 1), Pos::new(row, col - 1), &orig)?;
            }
            return self.set_indent(0);
        }
        let indent = leading_whitespace(&line);
        let width = view::display_column(indent, char_len(indent), tabstop);
        let step = self.core.shiftwidth();
        let mut steps = width / step;
        if increase {
            steps += 1;
        } else {
            steps = steps.saturating_sub(usize::from(width.is_multiple_of(step)));
        }
        self.set_indent(steps * step)
    }

    fn set_indent(&mut self, width: usize) -> VimResult {
        let Pos { row, col } = self.core.cursor();
        let line = self.core.lines()[row].clone();
        let tabstop = self.core.tabstop();
        let old = leading_whitespace(&line);
        let old_len = char_len(old);
        let old_width = view::display_column(old, old_len, tabstop);
        let next = if self.core.options.bool("expandtab") {
            " ".repeat(width)
        } else {
            format!(
                "{}{}",
                "\t".repeat(width / tabstop),
                " ".repeat(width % tabstop)
            )
        };
        let next_len = char_len(&next);
        let offset = col as isize - old_len as isize;
        if next != old {
            self.replace(Pos::new(row, 0), Pos::new(row, old_len), &next)?;
        }
        let mut new_col: usize;
        let insstart_less: Option<isize>;
        if offset >= 0 {
            new_col = next_len + offset as usize;
            insstart_less = if offset == 0 {
                None
            } else {
                Some(old_len as isize - next_len as isize)
            };
        } else {
            let cursor_width = view::display_column(&line, col, tabstop);
            let target = width.saturating_sub(old_width.saturating_sub(cursor_width));
            new_col = next_len.min(view::column_at(&next, target, tabstop));
            let padding = target.saturating_sub(view::display_column(&next, new_col, tabstop));
            if padding > 0 && new_col < next_len {
                let pad = " ".repeat(padding);
                self.replace(Pos::new(row, new_col), Pos::new(row, new_col), &pad)?;
                new_col += padding;
            }
            insstart_less = None;
        }
        self.core.set_cursor(Pos::new(row, new_col));
        let final_col = self.core.cursor().col;
        if let Some(session) = self.core.insert.as_mut() {
            if session.kind == InsertKind::Replace && offset <= 0 {
                if col > final_col {
                    for _ in final_col..col {
                        session.replaced.pop();
                    }
                } else {
                    for _ in col..final_col {
                        session.replaced.push(None);
                    }
                }
            }
            if row == session.start.row && session.start.col != 0 {
                let new_start_col = match insstart_less {
                    None => 0,
                    Some(less) => (session.start.col as isize - less).max(0) as usize,
                };
                session.start = Pos::new(row, new_start_col);
            }
        }
        Ok(())
    }

    fn insert_tab(&mut self) -> VimResult {
        if let Some(session) = self.core.insert.as_mut() {
            session.inserted_space = false;
        }
        let expandtab = self.core.options.bool("expandtab");
        let sts = self.core.options.num("softtabstop");
        if !expandtab && sts == 0 {
            return self.insert_normal_char("\t");
        }
        self.stop_arrow()?;
        let tabstop = self.core.tabstop();
        let width = match sts.cmp(&0) {
            std::cmp::Ordering::Greater => sts as usize,
            std::cmp::Ordering::Less => self.core.shiftwidth(),
            std::cmp::Ordering::Equal => tabstop,
        };
        let Pos { row, col } = self.core.cursor();
        self.record_insert(&[Key::new_static("<Tab>")]);
        let virtcol = self.vcol_in(row, &self.core.lines()[row], col);
        let spaces = " ".repeat(width - (virtcol % width));
        self.insert_text(&spaces)?;
        if !expandtab {
            self.tabify_before_cursor(tabstop)?;
        }
        self.open_folds_at_cursor();
        Ok(())
    }

    /// The end of `ins_tab()`: the blanks before the cursor become as many tabs as fit, then spaces.
    fn tabify_before_cursor(&mut self, tabstop: usize) -> VimResult {
        let Pos { row, col } = self.core.cursor();
        let line = self.core.lines()[row].clone();
        let mut chars: Vec<char> = line.chars().collect();
        let is_blank = |c: Option<&char>| matches!(c, Some(' ' | '\t'));
        let mut first = col;
        while first > 0 && is_blank(chars.get(first - 1)) {
            first -= 1;
        }
        let mut vcol = self.vcol_in(row, &line, first);
        let want = self.vcol_in(row, &line, col);
        let mut at = first;
        let mut change_col = None;
        while is_blank(chars.get(at)) {
            let size = tabstop - (vcol % tabstop);
            if vcol + size > want {
                break;
            }
            if chars[at] != '\t' {
                chars[at] = '\t';
                change_col.get_or_insert(first);
            }
            first += 1;
            at += 1;
            vcol += size;
        }
        let Some(change_col) = change_col else {
            return Ok(());
        };
        let mut kept = 0;
        while vcol < want && chars.get(at) == Some(&' ') {
            vcol += 1;
            at += 1;
            kept += 1;
        }
        first += kept;
        let removed = col - first;
        if removed > 0 {
            chars.drain(at..at + removed);
        }
        let end = col - removed;
        let replacement: String = chars[change_col..end].iter().collect();
        self.replace(Pos::new(row, change_col), Pos::new(row, col), &replacement)?;
        self.core.set_cursor(Pos::new(row, end));
        if let Some(session) = self.core.insert.as_mut()
            && row == session.start.row
            && change_col < session.start.col
        {
            session.start = Pos::new(row, change_col);
        }
        Ok(())
    }

    /// The column on row `target` that the cursor keys aim for: where `from` is shown when it is given, otherwise
    /// `stale`.
    fn insert_row_column(&self, target: usize, from: Option<Pos>, stale: usize) -> usize {
        let lines = self.core.lines();
        let want = from.map_or(stale, |f| {
            view::display_column(&lines[f.row], f.col, self.core.tabstop())
        });
        self.col_at_in(target, &lines[target], want)
    }

    fn insert_move(&mut self, key: &Key, from: Option<Pos>) -> VimResult {
        let cur = self.core.cursor();
        let tabstop = self.core.tabstop();
        let aims_for = self.want_col();
        let (stale_col, keep_undo) = {
            let Some(session) = self.core.insert.as_ref() else {
                return Ok(());
            };
            let sc = if session.count > 1 && !session.arrow_used {
                session.stale_want
            } else {
                aims_for
            };
            (sc, session.keep_undo)
        };
        let vertical = matches!(key.as_str(), "<Up>" | "<Down>");
        let screen_step = if vertical && from.is_none() && self.screen_lines_on() {
            Some(self.screen_line_step(if key == "<Up>" { -1 } else { 1 }))
        } else {
            None
        };
        let forest =
            matches!(key.as_str(), "<S-Right>" | "<C-Right>").then(|| self.folds_in_effect());
        let lines = self.core.lines();
        let line_len = char_len(&lines[cur.row]);

        let mut want_mode = WantMode::Sync;
        let pos: Option<Pos> = match key.as_str() {
            "<Left>" => (cur.col > 0).then(|| Pos::new(cur.row, cur.col - 1)),
            "<Right>" => (cur.col < line_len).then(|| Pos::new(cur.row, cur.col + 1)),
            "<Up>" => {
                want_mode = WantMode::Keep;
                screen_step.unwrap_or_else(|| {
                    (cur.row > 0).then(|| {
                        Pos::new(
                            cur.row - 1,
                            self.insert_row_column(cur.row - 1, from, stale_col),
                        )
                    })
                })
            }
            "<Down>" => {
                want_mode = WantMode::Keep;
                screen_step.unwrap_or_else(|| {
                    (cur.row + 1 < lines.len()).then(|| {
                        Pos::new(
                            cur.row + 1,
                            self.insert_row_column(cur.row + 1, from, stale_col),
                        )
                    })
                })
            }
            "<Home>" => {
                want_mode = WantMode::Set(0);
                Some(Pos::new(cur.row, 0))
            }
            "<End>" => {
                want_mode = WantMode::Set(WANT_EOL);
                Some(Pos::new(cur.row, line_len))
            }
            "<S-Left>" | "<C-Left>" => {
                if cur.row > 0 || cur.col > 0 {
                    resolve_motion(
                        lines,
                        cur,
                        MotionName::B,
                        Some(1),
                        0,
                        tabstop,
                        MotionContext::default(),
                    )
                    .map(|r| r.pos)
                } else {
                    None
                }
            }
            "<S-Right>" | "<C-Right>" => {
                if cur.row + 1 < lines.len() || cur.col < line_len {
                    let forest = forest.unwrap_or_else(folds::empty_forest);
                    let closed = |row: usize| folds::closed_at(&forest, row);
                    let mut at = cur;
                    fwd_word_with_folds(lines, &mut at, 1, false, false, Some(&closed));
                    Some(at)
                } else {
                    None
                }
            }
            _ => None,
        };
        let Some(target) = pos else {
            return Ok(());
        };
        let preserve_undo =
            keep_undo && (key == "<Left>" || key == "<Right>" || key.as_str().starts_with("<S-"));
        if preserve_undo {
            self.record_insert(&[Key::new_static("<C-g>"), Key::new_static("U"), key.clone()]);
        } else {
            let stops_before_moving =
                key.as_str().starts_with("<S-") || key.as_str().starts_with("<C-");
            let (arrow_used, auto_row) = self
                .core
                .insert
                .as_ref()
                .map_or((true, None), |s| (s.arrow_used, s.auto_indent_row));
            if stops_before_moving {
                if let Some(session) = self.core.insert.as_mut() {
                    session.auto_indent_row = None;
                }
            } else if !arrow_used && auto_row == Some(cur.row) && target.row != cur.row {
                self.drop_auto_indent(cur.row)?;
            }
            self.start_arrow(cur, true);
        }
        self.core.set_cursor(target);
        match want_mode {
            WantMode::Sync => self.sync_want_col(),
            WantMode::Keep => self.keep_want_col(),
            WantMode::Set(v) => self.set_want_col(v),
        }
        Ok(())
    }

    /// Removes the indent `open_line()` wrote when the cursor leaves the line unused, as Vim's `stop_insert()` does.
    fn drop_auto_indent(&mut self, row: usize) -> VimResult {
        let width = self.protected_width(row);
        let line = self.core.lines()[row].clone();
        let len = char_len(&line);
        if slice_from_char(&line, width).trim().is_empty() && len > width {
            self.replace(Pos::new(row, width), Pos::new(row, len), "")?;
            if let Some(session) = self.core.insert.as_mut() {
                session.auto_indent_row = None;
            }
        }
        Ok(())
    }

    fn insert_ctrl_o(&mut self) -> VimResult {
        let Pos { row, col } = self.core.cursor();
        let line_len = char_len(&self.core.lines()[row]);
        let keeps_want = {
            let Some(session) = self.core.insert.as_mut() else {
                return Ok(());
            };
            session.ins_at_eol = col >= line_len;
            session.o_lnum = Some(row);
            let kw = session.count <= 1 || session.arrow_used;
            session.count = 1;
            kw
        };
        let want_col = self.want_col();
        let _ = self.leave_insert(true)?;
        self.close_undo_group();
        if keeps_want {
            self.set_want_col(want_col);
        } else {
            self.sync_want_col();
        }
        self.core.ctrl_o = CtrlO::Waiting;
        self.core.mode = Mode::Normal;
        Ok(())
    }

    pub(crate) fn resume_insert(&mut self) {
        let Pos { row, col } = self.core.cursor();
        let tabstop = self.core.tabstop();
        let want_col = self.want_col();
        let line_len = char_len(&self.core.lines()[row]);
        let dcol = view::display_column(&self.core.lines()[row], col, tabstop);
        let (ins_at_eol, o_lnum) = self
            .core
            .insert
            .as_ref()
            .map_or((false, None), |s| (s.ins_at_eol, s.o_lnum));
        let wants_end = (ins_at_eol && o_lnum == Some(row)) || want_col > dcol;
        if wants_end && col < line_len && col + 1 >= line_len {
            self.core.set_cursor(Pos::new(row, line_len));
        }
        let start = Pos::new(row, col);
        if let Some(session) = self.core.insert.as_mut() {
            session.start = start;
            session.start_orig = start;
            session.update_start_orig = true;
            session.ins_at_eol = false;
            session.arrow_used = true;
            session.need_undo = true;
        }
    }

    pub(crate) fn exit_insert(&mut self, interrupted: bool) -> VimResult {
        self.close_completion();
        let repeat_more = self
            .core
            .insert
            .as_ref()
            .is_some_and(|s| !s.arrow_used && !interrupted && s.count > 1);
        if repeat_more {
            let typed = {
                let session = self.core.insert.as_mut().unwrap();
                session.count -= 1;
                session.block_redo = true;
                let mut t = Vec::with_capacity(session.keys.len() + 1);
                if session.repeat_kind == RepeatKind::Open {
                    t.push(Key::new_static("<CR>"));
                }
                t.extend(session.keys.iter().cloned());
                t
            };
            let res = self.type_insert(&typed);
            if let Some(session) = self.core.insert.as_mut() {
                session.block_redo = false;
            }
            res?;
            return self.exit_insert(false);
        }
        if let Some(session) = self.core.insert.as_mut() {
            session.count = 1;
        }
        let removed_indent = self.leave_insert(false)?;
        self.core.insert = None;
        self.core.mode = Mode::Normal;
        self.core.ctrl_o = CtrlO::Off;
        self.clamp_cursor();
        if !removed_indent {
            self.sync_want_col();
        }
        self.fire("InsertLeave", None, None);
        Ok(())
    }

    fn type_insert(&mut self, keys: &[Key]) -> VimResult {
        let saved = std::mem::take(&mut self.core.typeahead);
        self.core.typeahead = keys
            .iter()
            .map(|k| TypeaheadEntry {
                key: k.clone(),
                remap: false,
                typed: false,
                recorded_with: None,
                silent: false,
            })
            .collect();
        self.core.last_insert_key = Some(Key::new_static("<Esc>"));
        let res = (|| -> VimResult {
            while let Some(entry) = self.core.typeahead.pop_front() {
                if self.core.insert.is_none() {
                    break;
                }
                if self.core.insert.as_ref().is_some_and(|s| s.count <= 1) {
                    self.scroll_to_cursor();
                }
                self.insert_key(&entry.key)?;
            }
            if self.core.insert.as_ref().is_some_and(|s| s.count <= 1) {
                self.scroll_to_cursor();
            }
            Ok(())
        })();
        self.core.typeahead = saved;
        res
    }

    /// Ends the insert, and says whether it removed an unused autoindent, which leaves the wanted column after the indent.
    fn leave_insert(&mut self, for_one_command: bool) -> VimResult<bool> {
        let (block, arrow_used, auto_indent_row) = {
            let Some(session) = self.core.insert.as_ref() else {
                return Ok(false);
            };
            (
                session.block.clone(),
                session.arrow_used,
                session.auto_indent_row,
            )
        };
        let cur = self.core.cursor();
        let block_inserted = block.as_ref().is_some_and(|b| {
            !arrow_used
                && !for_one_command
                && cur.row == b.top
                && cur.col > b.col
                && (!b.change || b.bottom > b.top)
        });
        let block_end = if let Some(b) = &block
            && !arrow_used
        {
            self.replicate_block_insert(b)?
        } else {
            None
        };
        let mut removed_indent = false;
        if !arrow_used {
            let cur = self.core.cursor();
            let line = self.core.lines()[cur.row].clone();
            let line_len = char_len(&line);
            let width = self.protected_width(cur.row);
            if auto_indent_row == Some(cur.row)
                && slice_from_char(&line, width).trim().is_empty()
                && line_len > width
            {
                self.sync_want_col();
                let want = self.want_col();
                self.replace(Pos::new(cur.row, width), Pos::new(cur.row, line_len), "")?;
                self.core.set_cursor(Pos::new(cur.row, width));
                let w = self.core.window_mut();
                w.want_col = want;
                w.curswant_stale = false;
                removed_indent = true;
            }
            let stop_end = if block.as_ref().is_some_and(|b| b.change) {
                self.core.cursor()
            } else {
                block_end.unwrap_or_else(|| self.core.cursor())
            };
            self.stop_insert(stop_end);
        }
        let cur = self.core.cursor();
        self.core.buffer_mut().marks.insert('^', cur);
        let at_end = cur.col >= char_len(&self.core.lines()[cur.row]);
        let starts_screen_line =
            self.screen_lines_on() && cur.col == self.screen_line_of(cur).start;
        if cur.col > 0 && (!for_one_command || at_end) && !starts_screen_line {
            self.core.set_cursor(Pos::new(cur.row, cur.col - 1));
        }
        if block_inserted && let Some(b) = block {
            self.mark_change(Pos::new(b.top + 1, 0));
            if !b.change {
                self.core.set_cursor(Pos::new(b.top, b.left));
            }
        }
        Ok(removed_indent)
    }

    pub(crate) fn rows_reaching(&self, top: usize, bottom: usize, col: usize) -> Vec<usize> {
        let lines = self.core.lines();
        let mut rows = Vec::new();
        for (row, line) in lines.iter().enumerate().take(bottom + 1).skip(top) {
            if char_len(line) >= col {
                rows.push(row);
            }
        }
        rows
    }

    fn replicate_block_insert(&mut self, block: &BlockInsert) -> VimResult<Option<Pos>> {
        let cur = self.core.cursor();
        if cur.row != block.top {
            return Ok(None);
        }
        let text = slice_chars(&self.core.lines()[block.top], block.col, cur.col).to_owned();
        if text.is_empty() {
            return Ok(None);
        }
        let text_len = char_len(&text);
        if block.region.is_some() && !block.change && block.bottom > block.top {
            self.save_for_undo(block.top + 1, block.bottom - block.top)?;
        }
        let mut end = None;
        let vcols = block.region.map(|region| self.block_vcols(region));
        for row in (block.top + 1)..=block.bottom {
            let line = self.core.lines()[row].clone();
            let line_len = char_len(&line);
            let Some(vcols) = vcols else {
                if !block.rows.contains(&row) {
                    continue;
                }
                let col = match block.at {
                    Some(BlockInsertAt::End) => line_len,
                    Some(BlockInsertAt::FirstNonBlank) => first_non_blank(&line),
                    None => block.col.min(line_len),
                };
                self.replace(Pos::new(row, col), Pos::new(row, col), &text)?;
                end = Some(Pos::new(row, col + text_len));
                continue;
            };
            if block.change {
                let b = self.block_row_with_vcols(vcols, row, true, BlockOp::Other);
                if b.is_short {
                    continue;
                }
                self.replace(Pos::new(row, b.textcol), Pos::new(row, b.textcol), &text)?;
                end = Some(Pos::new(row, b.textcol + text_len));
                continue;
            }
            let op = if block.append {
                BlockOp::Append
            } else {
                BlockOp::Insert
            };
            let b = self.block_row_with_vcols(vcols, row, true, op);
            if b.is_short && !block.append {
                continue;
            }
            let (spaces, offset, tab_width) = if block.append {
                if b.is_short {
                    let spaces = if block.to_eol {
                        0
                    } else {
                        (vcols.end + 1).saturating_sub(b.end_vcol)
                    };
                    (spaces, b.textcol + b.textlen, b.end_char_vcols)
                } else {
                    let spaces = if b.endspaces > 0 {
                        b.end_char_vcols.saturating_sub(b.endspaces)
                    } else {
                        0
                    };
                    (
                        spaces,
                        b.textcol + b.textlen - usize::from(spaces > 0),
                        b.end_char_vcols,
                    )
                }
            } else {
                (b.startspaces, b.textcol, b.start_char_vcols)
            };
            let split_tab = spaces > 0 && !b.is_short && char_at(&line, offset) == Some('\t');
            let inserted = format!(
                "{}{text}{}",
                " ".repeat(spaces),
                if split_tab {
                    " ".repeat(tab_width.saturating_sub(spaces))
                } else {
                    String::new()
                }
            );
            self.replace(
                Pos::new(row, offset),
                Pos::new(row, offset + usize::from(split_tab)),
                &inserted,
            )?;
            end = Some(Pos::new(row, offset + spaces + text_len));
        }
        Ok(end)
    }

    fn start_completion(&mut self, backward: bool) -> VimResult {
        let Pos { row, col } = self.core.cursor();
        let line = self.core.lines()[row].clone();
        let mut start = col;
        while start > 0 && char_at(&line, start - 1).is_some_and(is_word_char) {
            start -= 1;
        }
        let prefix = slice_chars(&line, start, col).to_owned();
        let items = completion_candidates(self.core.lines(), Pos::new(row, col), &prefix, backward);
        if items.is_empty() {
            self.set_error("-- Keyword completion: Pattern not found");
            return Ok(());
        }
        self.core.completion = Some(super::Completion {
            start: Pos::new(row, start),
            prefix,
            items,
            index: -1,
        });
        self.cycle_completion(1)
    }

    fn start_line_completion(&mut self) -> VimResult {
        let Pos { row, col } = self.core.cursor();
        let lines = self.core.lines();
        let start = first_non_blank(&lines[row]);
        let prefix = if start <= col {
            slice_chars(&lines[row], start, col).to_owned()
        } else {
            String::new()
        };
        let mut order: Vec<usize> = (0..lines.len()).filter(|&r| r != row).collect();
        order.sort_by_key(|&r| r.abs_diff(row));
        let mut seen = HashSet::new();
        let mut items = Vec::new();
        for r in order {
            let text = lines[r].trim();
            if text.is_empty()
                || !text.starts_with(&prefix)
                || text == prefix
                || !seen.insert(text.to_owned())
            {
                continue;
            }
            items.push(text.to_owned());
        }
        if items.is_empty() {
            self.set_error("-- Whole line completion: Pattern not found");
            return Ok(());
        }
        self.core.completion = Some(super::Completion {
            start: Pos::new(row, start.min(col)),
            prefix,
            items,
            index: -1,
        });
        self.cycle_completion(1)
    }

    pub(crate) fn cycle_completion(&mut self, delta: isize) -> VimResult {
        let (start, word) = {
            let Some(comp) = self.core.completion.as_mut() else {
                return Ok(());
            };
            let size = (comp.items.len() + 1) as isize;
            comp.index = ((comp.index + 1 + delta).rem_euclid(size)) - 1;
            let word = if comp.index == -1 {
                comp.prefix.clone()
            } else {
                comp.items[comp.index as usize].clone()
            };
            (comp.start, word)
        };
        let end = self.core.cursor();
        self.replace(start, end, &word)?;
        self.core
            .set_cursor(Pos::new(start.row, start.col + char_len(&word)));
        Ok(())
    }

    fn accept_completion(&mut self) {
        let Some(comp) = self.core.completion.take() else {
            return;
        };
        if comp.index >= 0 {
            let word = &comp.items[comp.index as usize];
            let suffix = word.strip_prefix(&comp.prefix).unwrap_or(word);
            if let Some(ins) = self.core.insert.as_mut() {
                ins.keys.push(Key::from(format!("{LITERAL}{suffix}")));
            }
        }
    }

    fn cancel_completion(&mut self) -> VimResult {
        if let Some(comp) = self.core.completion.as_mut() {
            comp.index = 0;
        }
        self.cycle_completion(-1)?;
        self.core.completion = None;
        Ok(())
    }

    pub(crate) fn close_completion(&mut self) {
        if self.core.completion.is_some() {
            self.accept_completion();
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum BsMode {
    Char,
    Word,
    Line,
}

#[derive(Debug, Clone, Copy)]
enum WantMode {
    Sync,
    Keep,
    Set(usize),
}

fn is_function_key(s: &str) -> bool {
    let Some(inner) = s.strip_prefix('<').and_then(|r| r.strip_suffix('>')) else {
        return false;
    };
    let mut rest = inner;
    while rest.len() >= 2 && rest.as_bytes()[1] == b'-' {
        if !matches!(rest.as_bytes()[0], b'S' | b'C' | b'M' | b'A') {
            return false;
        }
        rest = &rest[2..];
    }
    let Some(digits) = rest.strip_prefix('F') else {
        return false;
    };
    (1..=2).contains(&digits.len()) && digits.bytes().all(|b| b.is_ascii_digit())
}
