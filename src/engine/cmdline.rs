use std::collections::{BTreeMap, HashMap};

use crate::algebra::view;
use crate::chars::{char_class, char_start, next_col, prev_col};
use crate::digraphs::digraph;
use crate::doc::Doc;
use crate::engine::Region;
use crate::engine::is_word_char;
use crate::keymap::{MapModes, format_mapping_line};
use crate::keys::{Key, keys_to_text};
use crate::mapcmd::{
    MapCommand, MapCommandError, MapCommandKind, map_keys_from_text, parse_map_arguments,
    parse_map_command, vim_key_bytes,
};
use crate::motions::{MotionContext, MotionName, resolve_motion};
use crate::options::OptionValue;
use crate::parser::{Command, CommandKind, MotionId, Target, char_argument};
use crate::pos::{Pos, order_pos};
use crate::regex::{
    EditorPositions, PatternContext, PatternOptions, PatternPosition, VimRegex, VisualArea,
    compile_vim_pattern_with, split_delimited,
};
use crate::registers::{ReadOnlyName, RegisterKind, RegisterValue};
use crate::searchit::SearchBuffer;
use crate::utf8::{char_at, char_len, char_to_byte, slice_chars, slice_to_char};

use super::SELECT_KEY;
use super::input::LanguageScope;
use super::{
    BufferId, Cmdline, CmdlineOrigin, CmdlinePending, CmdlineType, Host, LastSearch, MapOptions,
    Mode, SearchCache, SearchMatchSpan, SearchOffset, VimEngine, VimError, VimResult, VisualKind,
    WANT_EOL, WildState, parse_search_offset, place_of, push_history,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SearchWhich {
    Search,
    Substitute,
    Both,
}

impl<H: Host> VimEngine<H> {
    pub fn open_cmdline(
        &mut self,
        kind: CmdlineType,
        operator: Option<Command>,
        count: Option<usize>,
    ) {
        self.open_cmdline_ex(kind, "", operator, count, None);
    }

    pub fn open_cmdline_ex(
        &mut self,
        kind: CmdlineType,
        text: &str,
        operator: Option<Command>,
        count: Option<usize>,
        cursor_row: Option<usize>,
    ) {
        let cur = self.core.cursor();
        let visual = self.core.visual.clone().map(|mut v| {
            v.cursor = cur;
            v
        });
        let pos = char_len(text);
        self.core.cmdline = Some(Cmdline {
            kind,
            text: text.to_owned(),
            pos,
            history_index: None,
            history_prefix: String::new(),
            overstrike: false,
            lmap: kind != CmdlineType::Ex
                && kind != CmdlineType::Expr
                && self.core.language_mappings(LanguageScope::Search),
            pending: None,
            digraph_first: None,
            wild: None,
            origin: CmdlineOrigin {
                cursor: cur,
                top: self.core.top(),
                operator,
                visual,
                count,
                resume: None,
                insert: false,
            },
        });
        if let Some(r) = cursor_row {
            self.core.set_cursor(Pos::new(r, cur.col));
        }
    }

    pub(crate) fn cmdline_insert(&mut self, text: &str) {
        if let Some(cmd) = self.core.cmdline.as_mut() {
            let byte_pos = char_to_byte(&cmd.text, cmd.pos);
            let replaced = if cmd.overstrike {
                cmd.text[byte_pos..]
                    .chars()
                    .take(char_len(text))
                    .map(char::len_utf8)
                    .sum()
            } else {
                0
            };
            cmd.text.replace_range(byte_pos..byte_pos + replaced, text);
            cmd.pos += char_len(text);
            cmd.wild = None;
        }
        self.incremental_search();
    }

    pub(crate) fn cmdline_key(&mut self, key: &Key) -> VimResult {
        let pending = self.core.cmdline.as_ref().and_then(|c| c.pending);
        if let Some(p) = pending {
            match p {
                CmdlinePending::CtrlV => {
                    if let Some(cmd) = self.core.cmdline.as_mut() {
                        cmd.pending = None;
                    }
                    let inserted = if key.single_char().is_some() {
                        key.as_str().to_owned()
                    } else {
                        keys_to_text(std::slice::from_ref(key))
                    };
                    self.cmdline_insert(&inserted);
                    return Ok(());
                }
                CmdlinePending::CtrlK => {
                    let ch = char_argument(key).and_then(|s| s.chars().next());
                    let Some(ch) = ch else {
                        if let Some(cmd) = self.core.cmdline.as_mut() {
                            cmd.pending = None;
                            cmd.digraph_first = None;
                        }
                        return Ok(());
                    };
                    let first = self
                        .core
                        .cmdline
                        .as_mut()
                        .and_then(|c| c.digraph_first.take());
                    if let Some(f) = first {
                        if let Some(cmd) = self.core.cmdline.as_mut() {
                            cmd.pending = None;
                        }
                        let text = digraph(f, ch).map_or_else(|| ch.to_string(), |c| c.to_string());
                        self.cmdline_insert(&text);
                        return Ok(());
                    }
                    if let Some(cmd) = self.core.cmdline.as_mut() {
                        cmd.digraph_first = Some(ch);
                    }
                    return Ok(());
                }
                CmdlinePending::CtrlR => {
                    let origin_cursor = {
                        let Some(cmd) = self.core.cmdline.as_mut() else {
                            return Ok(());
                        };
                        cmd.pending = None;
                        cmd.origin.cursor
                    };
                    if matches!(key.as_str(), "<Esc>" | "<C-c>") {
                        return Ok(());
                    }
                    if key == "<C-w>" {
                        let w = self
                            .keyword_at_cursor_from(origin_cursor, false)
                            .unwrap_or_default();
                        self.cmdline_insert(&w);
                        return Ok(());
                    }
                    if key == "<C-a>" {
                        let w = self
                            .keyword_at_cursor_from(origin_cursor, true)
                            .unwrap_or_default();
                        self.cmdline_insert(&w);
                        return Ok(());
                    }
                    if key == "<C-l>" {
                        let line = self
                            .core
                            .lines()
                            .get(origin_cursor.row)
                            .cloned()
                            .unwrap_or_default();
                        self.cmdline_insert(&line);
                        return Ok(());
                    }
                    if let Some(reg_ch) = key.single_char()
                        && let Some(val) = self.read_register(reg_ch)
                    {
                        self.cmdline_insert(&val.text.replace('\n', "\r"));
                    }
                    return Ok(());
                }
            }
        }

        let (text, pos, kind, has_wild) = {
            let Some(cmd) = self.core.cmdline.as_ref() else {
                return Ok(());
            };
            (cmd.text.clone(), cmd.pos, cmd.kind, cmd.wild.is_some())
        };
        let text_len = char_len(&text);

        let set_text = |e: &mut Self, next: String, next_pos: usize| {
            let next_len = char_len(&next);
            if let Some(cmd) = e.core.cmdline.as_mut() {
                cmd.text = next;
                cmd.pos = next_pos.min(next_len);
                cmd.wild = None;
            }
            e.incremental_search();
        };

        match key.as_str() {
            "<Esc>" | "<C-c>" => {
                self.cancel_cmdline();
                return Ok(());
            }
            "<CR>" | "<C-j>" | "<C-m>" => return self.submit_cmdline(),
            "<BS>" | "<C-h>" => {
                if text_len == 0 {
                    self.cancel_cmdline();
                    return Ok(());
                }
                if pos == 0 {
                    return Ok(());
                }
                let start = prev_col(&text, pos);
                let next = format!(
                    "{}{}",
                    slice_chars(&text, 0, start),
                    slice_chars(&text, pos, text_len)
                );
                set_text(self, next, start);
                return Ok(());
            }
            "<Del>" => {
                // cmdline_erase_chars() deletes the character before the end of the one under the cursor, or at the end
                // of the line the one before the cursor.
                let after = char_start(&text, pos + 1);
                let end = if pos >= text_len {
                    pos
                } else if after == pos + 1 {
                    after
                } else {
                    next_col(&text, after)
                };
                if text_len == 0 {
                    self.cancel_cmdline();
                    return Ok(());
                }
                if end == 0 {
                    return Ok(());
                }
                let start = char_start(&text, end - 1);
                let next = format!(
                    "{}{}",
                    slice_chars(&text, 0, start),
                    slice_chars(&text, end, text_len)
                );
                set_text(self, next, start);
                return Ok(());
            }
            "<C-w>" => {
                if pos == 0 {
                    return Ok(());
                }
                let at = |col: usize| char_at(&text, col).unwrap_or('\0');
                let mut start = prev_col(&text, pos);
                while start > 0 && matches!(at(start), '\t'..='\r' | ' ') {
                    start = prev_col(&text, start);
                }
                let kind = char_class(at(start));
                while start > 0 && char_class(at(start)) == kind {
                    start = prev_col(&text, start);
                }
                if char_class(at(start)) != kind {
                    start = next_col(&text, start);
                }
                let next = format!(
                    "{}{}",
                    slice_chars(&text, 0, start),
                    slice_chars(&text, pos, text_len)
                );
                set_text(self, next, start);
                return Ok(());
            }
            "<C-u>" => {
                let next = slice_chars(&text, pos, text_len).to_owned();
                set_text(self, next, 0);
                return Ok(());
            }
            "<Left>" => {
                if let Some(cmd) = self.core.cmdline.as_mut() {
                    cmd.pos = prev_col(&text, pos);
                }
                return Ok(());
            }
            "<Right>" => {
                if let Some(cmd) = self.core.cmdline.as_mut() {
                    cmd.pos = next_col(&text, pos).min(text_len);
                }
                return Ok(());
            }
            "<Home>" | "<C-b>" => {
                if let Some(cmd) = self.core.cmdline.as_mut() {
                    cmd.pos = 0;
                }
                return Ok(());
            }
            "<End>" | "<C-e>" => {
                if let Some(cmd) = self.core.cmdline.as_mut() {
                    cmd.pos = text_len;
                }
                return Ok(());
            }
            "<S-Left>" | "<C-Left>" => {
                let before = slice_chars(&text, 0, pos);
                let mut i = pos;
                let chars: Vec<char> = before.chars().collect();
                while i > 0 && chars[i - 1].is_whitespace() {
                    i -= 1;
                }
                while i > 0 && !chars[i - 1].is_whitespace() {
                    i -= 1;
                }
                if let Some(cmd) = self.core.cmdline.as_mut() {
                    cmd.pos = i;
                }
                return Ok(());
            }
            "<S-Right>" | "<C-Right>" => {
                let after = slice_chars(&text, pos, text_len);
                let chars: Vec<char> = after.chars().collect();
                let mut i = 0;
                while i < chars.len() && chars[i].is_whitespace() {
                    i += 1;
                }
                while i < chars.len() && !chars[i].is_whitespace() {
                    i += 1;
                }
                if let Some(cmd) = self.core.cmdline.as_mut() {
                    cmd.pos = pos + i;
                }
                return Ok(());
            }
            "<Up>" | "<Down>" | "<C-p>" | "<C-n>" => {
                if has_wild && (key == "<C-n>" || key == "<C-p>") {
                    self.cycle_wild(if key == "<C-n>" { 1 } else { -1 });
                    return Ok(());
                }
                self.cmdline_history(
                    if key == "<Up>" || key == "<C-p>" {
                        1
                    } else {
                        -1
                    },
                    key == "<Up>" || key == "<Down>",
                );
                return Ok(());
            }
            "<Tab>" | "<S-Tab>" => {
                if kind == CmdlineType::Expr {
                    self.cmdline_insert("\t");
                    return Ok(());
                }
                self.cycle_wild(if key == "<Tab>" { 1 } else { -1 });
                return Ok(());
            }
            "<C-r>" => {
                if let Some(cmd) = self.core.cmdline.as_mut() {
                    cmd.pending = Some(CmdlinePending::CtrlR);
                }
                return Ok(());
            }
            "<C-v>" | "<C-q>" => {
                if let Some(cmd) = self.core.cmdline.as_mut() {
                    cmd.pending = Some(CmdlinePending::CtrlV);
                }
                return Ok(());
            }
            "<C-k>" => {
                if let Some(cmd) = self.core.cmdline.as_mut() {
                    cmd.pending = Some(CmdlinePending::CtrlK);
                    cmd.digraph_first = None;
                }
                return Ok(());
            }
            "<C-^>" => {
                if !self.core.has_language_mappings() {
                    return Ok(());
                }
                let lmap = {
                    let Some(cmd) = self.core.cmdline.as_mut() else {
                        return Ok(());
                    };
                    cmd.lmap = !cmd.lmap;
                    cmd.lmap
                };
                if kind != CmdlineType::Ex && kind != CmdlineType::Expr {
                    let option = if self.core.options.num("imsearch") == -1 {
                        "iminsert"
                    } else {
                        "imsearch"
                    };
                    self.core
                        .options
                        .set(option, OptionValue::Num(i64::from(lmap)));
                }
                return Ok(());
            }
            "<Insert>" => {
                if let Some(cmd) = self.core.cmdline.as_mut() {
                    cmd.overstrike = !cmd.overstrike;
                }
                return Ok(());
            }
            "<C-f>" => {
                self.cancel_cmdline();
                self.host.open_command_window(&mut self.core, kind, &text);
                return Ok(());
            }
            _ => {}
        }

        let ctrl_key = key
            .as_str()
            .strip_prefix("<C-")
            .and_then(|rest| rest.strip_suffix('>'));
        match ctrl_key {
            Some("o" | "s" | "x" | "z" | "]" | "@") => {
                self.cmdline_insert(&keys_to_text(std::slice::from_ref(key)));
            }
            Some(name) if name.chars().count() == 1 => {}
            _ if *key == SELECT_KEY => {}
            _ => self.cmdline_insert(key.as_str()),
        }
        Ok(())
    }

    fn keyword_at_cursor_from(&mut self, pos: Pos, big: bool) -> Option<String> {
        let saved = self.core.cursor();
        self.core.window_mut().cursor = pos;
        let word = self.keyword_at_cursor(big).map(|w| w.0);
        self.core.window_mut().cursor = saved;
        word
    }

    fn cmdline_history(&mut self, direction: isize, use_prefix: bool) {
        let (kind, cur_index, cur_text, cur_prefix) = {
            let Some(cmd) = self.core.cmdline.as_ref() else {
                return;
            };
            (
                cmd.kind,
                cmd.history_index,
                cmd.text.clone(),
                cmd.history_prefix.clone(),
            )
        };
        let prefix = if cur_index.is_none() {
            if use_prefix { cur_text } else { String::new() }
        } else {
            cur_prefix
        };
        if let Some(cmd) = self.core.cmdline.as_mut() {
            cmd.history_prefix.clone_from(&prefix);
        }
        let history = match kind {
            CmdlineType::Ex => &self.core.command_history,
            CmdlineType::Expr => &self.core.expr_history,
            CmdlineType::SearchForward | CmdlineType::SearchBackward => &self.core.search_history,
        };
        let mut index: isize = cur_index.map_or(-1, |i| i as isize);
        loop {
            index += direction;
            if index < 0 {
                if let Some(cmd) = self.core.cmdline.as_mut() {
                    cmd.history_index = None;
                    cmd.text.clone_from(&prefix);
                    cmd.pos = char_len(&prefix);
                }
                return;
            }
            let idx = index as usize;
            if idx >= history.len() {
                return;
            }
            let entry = history[history.len() - 1 - idx].clone();
            if entry.starts_with(&prefix) {
                if let Some(cmd) = self.core.cmdline.as_mut() {
                    cmd.history_index = Some(idx);
                    cmd.pos = char_len(&entry);
                    cmd.text = entry;
                }
                self.incremental_search();
                return;
            }
        }
    }

    /// What `<Tab>` offers for a search pattern: for each match from `from` on, wrapping round the buffer, the pattern
    /// with the rest of the word the match ends in.
    fn complete_search_pattern(&mut self, pattern: &str, forward: bool, from: Pos) -> Vec<String> {
        const MAX_ITEMS: usize = 300;
        if pattern.is_empty() {
            return Vec::new();
        }
        let Ok(regex) = self.compile_with(pattern, false, true) else {
            return Vec::new();
        };
        let buffer = self.ensure_search_cache();
        let text = buffer.text.as_str();
        let ascii = buffer.is_ascii();
        let mut found: Vec<(usize, usize)> = Vec::new();
        let mut at = 0;
        while at <= text.len() {
            let Some(m) = regex.find_at_hinted(text, at, ascii) else {
                break;
            };
            if m.is_empty() {
                let step = text[m.start..].chars().next().map_or(1, char::len_utf8);
                at = m.start + step;
            } else {
                at = m.end;
                found.push((m.start, m.end));
            }
        }
        let origin =
            buffer.line_start_byte(from.row) + char_to_byte(&self.core.lines()[from.row], from.col);
        let ordered: Vec<(usize, usize)> = if forward {
            found
                .iter()
                .filter(|m| m.0 > origin)
                .chain(found.iter())
                .copied()
                .collect()
        } else {
            found
                .iter()
                .rev()
                .filter(|m| m.0 < origin)
                .chain(found.iter().rev())
                .copied()
                .collect()
        };
        let word_end = |offset: usize| {
            let rest = &text[offset..];
            if rest.chars().next().is_some_and(is_word_char) {
                offset + rest.find(|c| !is_word_char(c)).unwrap_or(rest.len())
            } else {
                offset
            }
        };
        let mut items: Vec<String> = Vec::new();
        for (start, end) in ordered {
            let end_of_word = word_end(end);
            let full = &text[start..end_of_word];
            let word = &text[end..end_of_word];
            let candidates = [
                format!("{pattern}{word}"),
                format!("{pattern}{}", word.to_lowercase()),
            ];
            let item = candidates.into_iter().find(|candidate| {
                candidate == full
                    || self
                        .compile(candidate)
                        .is_ok_and(|re| re.find_at_hinted(full, 0, full.is_ascii()).is_some())
            });
            if let Some(item) = item
                && !items.contains(&item)
            {
                items.push(item);
            }
            if items.len() > MAX_ITEMS {
                break;
            }
        }
        items
    }

    fn cycle_wild(&mut self, delta: isize) {
        let need_init = self.core.cmdline.as_ref().is_some_and(|c| c.wild.is_none());
        if need_init {
            let (before, rest) = {
                let cmd = self.core.cmdline.as_ref().unwrap();
                let len = char_len(&cmd.text);
                (
                    slice_chars(&cmd.text, 0, cmd.pos).to_owned(),
                    slice_chars(&cmd.text, cmd.pos, len).to_owned(),
                )
            };
            let (kind, origin) = {
                let cmd = self.core.cmdline.as_ref().unwrap();
                (cmd.kind, cmd.origin.cursor)
            };
            let (start, items) = if kind == CmdlineType::Ex {
                self.host.complete_command_line(&self.core, &before)
            } else {
                let forward = kind == CmdlineType::SearchForward;
                (0, self.complete_search_pattern(&before, forward, origin))
            };
            if items.is_empty() {
                return;
            }
            let before_len = char_len(&before);
            let original = slice_chars(&before, start.min(before_len), before_len).to_owned();
            if items.len() == 1 {
                let first = &items[0];
                let prefix = slice_chars(&before, 0, start.min(before_len));
                let next_text = format!("{prefix}{first}{rest}");
                let next_pos = start.min(before_len) + char_len(first);
                if let Some(cmd) = self.core.cmdline.as_mut() {
                    cmd.text = next_text;
                    cmd.pos = next_pos;
                    cmd.wild = None;
                }
                return;
            }
            if let Some(cmd) = self.core.cmdline.as_mut() {
                cmd.wild = Some(WildState {
                    items,
                    index: None,
                    start: start.min(before_len),
                    original,
                });
            }
        }

        if let Some(cmd) = self.core.cmdline.as_mut()
            && let Some(wild) = cmd.wild.as_mut()
        {
            let size = (wild.items.len() + 1) as isize;
            let cur = wild.index.map_or(-1isize, |i| i as isize);
            let next_i = ((cur + 1 + delta).rem_euclid(size)) - 1;
            wild.index = if next_i < 0 {
                None
            } else {
                Some(next_i as usize)
            };
            let replacement = wild
                .index
                .map_or(wild.original.as_str(), |i| wild.items[i].as_str())
                .to_owned();
            let text_len = char_len(&cmd.text);
            let head = slice_chars(&cmd.text, 0, wild.start).to_owned();
            let rest = slice_chars(&cmd.text, cmd.pos, text_len).to_owned();
            cmd.pos = wild.start + char_len(&replacement);
            cmd.text = format!("{head}{replacement}{rest}");
        }
    }

    pub(crate) fn cancel_cmdline(&mut self) {
        let Some(cmd) = self.core.cmdline.take() else {
            return;
        };
        if cmd.kind != CmdlineType::Ex {
            self.core.set_cursor(cmd.origin.cursor);
            self.core.set_top(cmd.origin.top);
            if let Some(vis) = cmd.origin.visual {
                self.core.visual = Some(vis);
            }
        }
    }

    fn submit_cmdline(&mut self) -> VimResult {
        let Some(cmd) = self.core.cmdline.take() else {
            return Ok(());
        };
        let text = cmd.text.clone();
        if cmd.kind == CmdlineType::Expr {
            return self.submit_expression(&cmd);
        }
        if cmd.kind == CmdlineType::Ex {
            if !text.trim().is_empty() {
                push_history(&mut self.core.command_history, text.clone());
                self.core
                    .registers
                    .set_read_only(ReadOnlyName::Colon, &text);
                self.core.last_command_line = Some(text.clone());
            }
            if let Some(operator) = cmd.origin.operator {
                return self.ex_motion(operator, &text);
            }
            return self.atomically(|e| e.run_command_line(&text));
        }
        self.core.set_cursor(cmd.origin.cursor);
        self.core.set_top(cmd.origin.top);
        if !text.is_empty() {
            push_history(&mut self.core.search_history, text.clone());
        }
        let motion = if cmd.kind == CmdlineType::SearchForward {
            MotionId::Slash
        } else {
            MotionId::Question
        };
        if let Some(mut op_cmd) = cmd.origin.operator {
            if let CommandKind::Operator {
                target: Target::Motion { arg, .. },
                ..
            } = &mut op_cmd.kind
            {
                *arg = Some(text);
            }
            return self.operator_command(op_cmd);
        }
        let search_cmd = Command {
            keys: Vec::new(),
            count: cmd.origin.count,
            register: None,
            kind: CommandKind::Motion {
                motion,
                arg: Some(text),
            },
        };
        if let Some(vis) = cmd.origin.visual {
            self.core.visual = Some(vis);
            return self.execute_visual(&search_cmd);
        }
        self.move_command(search_cmd)?;
        self.core.search_highlight = true;
        Ok(())
    }

    /// Runs an operator over the text from the cursor to where the Ex command `text` leaves it, as `d:` and `d<Cmd>` do.
    pub(crate) fn ex_motion(&mut self, mut operator: Command, text: &str) -> VimResult {
        if let CommandKind::Operator { target, .. } = &mut operator.kind {
            *target = Target::Motion {
                motion: MotionId::Colon,
                arg: Some(text.to_owned()),
                force: None,
            };
        }
        self.operator_command(operator)
    }

    fn submit_expression(&mut self, cmd: &Cmdline) -> VimResult {
        let expression = if cmd.text.is_empty() {
            self.core.expr_history.last().cloned().unwrap_or_default()
        } else {
            cmd.text.clone()
        };
        if !cmd.text.is_empty() {
            push_history(&mut self.core.expr_history, cmd.text.clone());
        }
        let list = self.host.evaluate_list(&mut self.core, &expression)?;
        let value = if let Some(items) = list {
            RegisterValue::new(items.join("\n"), RegisterKind::Line)
        } else {
            let text = self
                .host
                .evaluate(&mut self.core, &expression)?
                .ok_or_else(|| VimError::msg("E15: Invalid expression"))?;
            RegisterValue::new(text, RegisterKind::Char)
        };
        self.core.expr_register = Some(value.clone());
        if cmd.origin.insert {
            let text = if value.kind == RegisterKind::Line {
                format!("{}\n", value.text)
            } else {
                value.text
            };
            if let Some(ins) = self.core.insert.as_mut() {
                ins.keys
                    .push(Key::from(format!("{}{text}", super::LITERAL)));
            }
            return self.insert_text(&text);
        }
        if let Some(resume) = &cmd.origin.resume {
            self.core.pending_keys.clone_from(resume);
        }
        Ok(())
    }

    fn incremental_search(&mut self) {
        let (kind, text, origin_cursor, origin_top) = {
            let Some(cmd) = self.core.cmdline.as_ref() else {
                return;
            };
            if matches!(cmd.kind, CmdlineType::Ex | CmdlineType::Expr)
                || !self.core.options.bool("incsearch")
            {
                return;
            }
            (
                cmd.kind,
                cmd.text.clone(),
                cmd.origin.cursor,
                cmd.origin.top,
            )
        };
        self.core.set_cursor(origin_cursor);
        self.core.set_top(origin_top);
        let delim = if kind == CmdlineType::SearchForward {
            '/'
        } else {
            '?'
        };
        let (pattern, _) = self.parse_search_input(&text, delim);
        if pattern.is_empty() {
            return;
        }
        let forward = kind == CmdlineType::SearchForward;
        if let Ok(Some(hit)) = self.find_match(
            &pattern,
            forward,
            SearchOffset::default(),
            1,
            origin_cursor,
            true,
        ) {
            self.core.set_cursor(hit.motion.pos);
            self.scroll_to_cursor();
        }
    }

    pub fn incsearch_pattern(&self) -> Option<String> {
        let cmd = self.core.cmdline.as_ref()?;
        if !self.core.options.bool("incsearch") {
            return None;
        }
        if cmd.kind == CmdlineType::Ex {
            if self.core.options.str("inccommand").is_empty() {
                return None;
            }
            let (name, delim, rest) = parse_inccommand_head(&cmd.text)?;
            let live = ["substitute", "global", "vglobal"]
                .iter()
                .any(|full| full.starts_with(name));
            if !live {
                return None;
            }
            let (parts, _) = split_delimited(rest, delim, 1);
            let pat = parts.first().cloned().unwrap_or_default();
            return (!pat.is_empty()).then_some(pat);
        }
        if cmd.kind == CmdlineType::Expr {
            return None;
        }
        let delim = if cmd.kind == CmdlineType::SearchForward {
            '/'
        } else {
            '?'
        };
        let (pat, _) = self.parse_search_input(&cmd.text, delim);
        (!pat.is_empty()).then_some(pat)
    }

    pub fn matching_bracket(&self) -> Option<(Pos, Pos)> {
        if !self.core.options.bool("matchparen") || self.core.cmdline.is_some() {
            return None;
        }
        let lines = self.core.lines();
        let Pos { row, col } = self.core.cursor();
        let line = lines.get(row)?;
        let at = |c: usize| {
            char_at(line, c)
                .and_then(|ch| matches!(ch, '(' | ')' | '[' | ']' | '{' | '}').then_some(c))
        };
        let insertish = self.core.mode != Mode::Normal;
        let bracket = at(col).or_else(|| {
            if insertish && col > 0 {
                at(col - 1)
            } else {
                None
            }
        })?;
        let m = resolve_motion(
            lines,
            Pos::new(row, bracket),
            MotionName::Percent,
            None,
            0,
            self.core.tabstop(),
            MotionContext::default(),
        )?;
        if m.pos.row == row && m.pos.col == bracket {
            return None;
        }
        Some((Pos::new(row, bracket), m.pos))
    }

    pub fn drag_to(&mut self, x: usize, y: usize) {
        let Some((win_id, Some(pos))) = self.position_at(x, y) else {
            return;
        };
        if win_id != self.core.focused_window || self.host.is_prompting(&self.core) {
            return;
        }
        if self.core.visual.is_none() {
            if self.core.mode != Mode::Normal {
                let _ = self.exit_insert(false);
            }
            let _ = self.start_visual(super::VisualKind::Char, None);
        }
        self.core.set_cursor(pos);
        let c = self.core.cursor();
        if let Some(vis) = self.core.visual.as_mut() {
            vis.cursor = c;
        }
        self.bump();
    }

    /// Runs an Ex command line: the host's commands first, then the commands the engine runs itself, which are
    /// `:nohlsearch` and the `:map` family.
    pub(crate) fn run_command_line(&mut self, text: &str) -> VimResult {
        let err = match self.host.run_command_line(&mut self.core, text) {
            Ok(()) => return Ok(()),
            Err(err) if err.message().starts_with("E492: Not an editor command") => err,
            Err(err) => return Err(err),
        };
        if is_nohlsearch(text) {
            self.nohlsearch();
            return Ok(());
        }
        let command = match parse_map_command(text) {
            Ok(Some(command)) => command,
            Ok(None) => return Err(err),
            Err(error) => return Err(VimError::msg(error.to_string())),
        };
        self.map_command(&command)?;
        match command.next.as_deref() {
            Some(next) if !next.trim().is_empty() => self.run_command_line(next),
            _ => Ok(()),
        }
    }

    /// Runs `:map`, `:noremap`, `:unmap`, `:mapclear` and their mode variants.
    pub(crate) fn map_command(&mut self, command: &MapCommand) -> VimResult {
        let leader = self.host.leader().to_owned();
        let modes = command.modes;
        let to_error = |error: MapCommandError| VimError::msg(error.to_string());
        if command.kind == MapCommandKind::Mapclear {
            if !matches!(command.arg.as_str(), "" | "<buffer>") {
                return Err(VimError::msg("E474: Invalid argument"));
            }
            let buffer = command.arg == "<buffer>";
            self.core.with_keymap(buffer, |table| table.clear(modes));
            return Ok(());
        }
        let unmap = command.kind == MapCommandKind::Unmap;
        let args = parse_map_arguments(&command.arg, unmap);
        let lhs = if args.lhs.is_empty() {
            Vec::new()
        } else {
            map_keys_from_text(&args.lhs, &leader, false).map_err(to_error)?
        };
        if unmap {
            if lhs.is_empty() {
                return Err(VimError::msg("E474: Invalid argument"));
            }
            let found = self
                .core
                .with_keymap(args.buffer, |table| table.delete(modes, &lhs, true));
            return if found {
                Ok(())
            } else {
                Err(VimError::msg("E31: No such mapping"))
            };
        }
        if lhs.is_empty() || args.rhs.is_empty() {
            self.show_mappings(modes, &lhs, args.buffer);
            return Ok(());
        }
        if vim_key_bytes(&lhs) > 50 {
            return Err(VimError::msg("E474: Invalid argument"));
        }
        let rhs = map_keys_from_text(&args.rhs, &leader, true).map_err(to_error)?;
        let options = MapOptions {
            noremap: command.kind == MapCommandKind::Noremap,
            expr: args.expr.then(|| keys_to_expression(&rhs)),
            desc: None,
            buffer: args.buffer,
            nowait: args.nowait,
            silent: args.silent,
            script: args.script,
            unique: args.unique,
            literal_first: starts_with_unnamed_control(&args.lhs),
        };
        self.core.set_mapping(modes, &lhs, &rhs, &options)
    }

    /// Lists the mappings in `modes` that `lhs` starts or that start with it, as `:map` with no right-hand side does.
    fn show_mappings(&mut self, modes: MapModes, lhs: &[Key], buffer: bool) {
        let lines: Vec<String> = self
            .core
            .listing(modes, lhs, buffer)
            .iter()
            .map(format_mapping_line)
            .collect();
        if lines.is_empty() {
            self.set_message("No mapping found");
        } else {
            self.show_output(lines);
        }
    }

    /// Whether the last search is of `pattern` and ignores 'smartcase', as `*` and `#` do.
    pub(crate) fn keeps_case_of(&self, pattern: &str) -> bool {
        self.core
            .last_search
            .as_ref()
            .is_some_and(|s| s.no_smartcase && s.pattern == pattern)
    }

    /// `:nohlsearch`: stops highlighting the last search pattern until the next search.
    pub fn nohlsearch(&mut self) {
        self.core.search_highlight = false;
        self.bump();
    }

    /// Shows the search highlight again once 'hlsearch' was set, as setting the option does in Vim.
    pub(crate) fn sync_option_effects(&mut self) {
        if self
            .core
            .options
            .take_set_names()
            .iter()
            .any(|name| name == "hlsearch")
        {
            self.core.search_highlight = true;
        }
    }

    pub fn compile(&mut self, pattern: &str) -> VimResult<VimRegex> {
        self.compile_with(pattern, false, false)
    }

    /// Compiles `pattern` with the editor's cursor, marks and Visual area, the last `:s` replacement and 'tabstop' in
    /// reach. `no_smartcase` leaves 'smartcase' out, as `*` and `#` do, and `final_newline` searches text that ends
    /// with a newline after its last line.
    pub fn compile_with(
        &mut self,
        pattern: &str,
        no_smartcase: bool,
        final_newline: bool,
    ) -> VimResult<VimRegex> {
        let context = PatternContext {
            previous_replacement: self.core.previous_replacement.clone(),
            final_newline,
            tabstop: self.core.tabstop(),
            editor: pattern.contains("\\%").then(|| self.pattern_positions()),
        };
        compile_vim_pattern_with(
            pattern,
            PatternOptions {
                ignorecase: self.core.options.bool("ignorecase"),
                smartcase: self.core.options.bool("smartcase") && !no_smartcase,
            },
            &context,
        )
        .map_err(|e| VimError::msg(e.to_string()))
    }

    /// The cursor, the marks and the Visual area as `\%#`, `\%'m` and `\%V` in a pattern see them.
    pub(crate) fn pattern_positions(&mut self) -> EditorPositions {
        let screen_region = self
            .core
            .visual
            .as_ref()
            .or(self.core.buffer().last_visual.as_ref())
            .filter(|visual| visual.kind == VisualKind::ScreenLine)
            .map(|visual| (visual.anchor, visual.cursor))
            .map(|(anchor, cursor)| self.screen_line_region(anchor, cursor));
        let lines = self.core.lines();
        let tabstop = self.core.tabstop();
        let at = |pos: Pos| {
            let line = lines.get(pos.row).map_or("", String::as_str);
            let before = slice_to_char(line, pos.col);
            PatternPosition {
                line: pos.row + 1,
                column: pos.col,
                byte_column: before.len(),
                virtual_column: view::display_column(line, pos.col.min(char_len(line)), tabstop),
            }
        };
        let mut marks = BTreeMap::new();
        for (&name, &pos) in &self.core.buffer().marks {
            marks.insert(name, at(pos));
        }
        for (&name, mark) in &self.core.global_marks {
            if mark.buffer_id == self.core.buffer_id() {
                marks.insert(name, at(mark.pos));
            }
        }
        let visual = self
            .core
            .visual
            .as_ref()
            .or(self.core.buffer().last_visual.as_ref())
            .map(|visual| {
                let (start, end) = order_pos(visual.anchor, visual.cursor);
                let (start_at, end_at) = (at(start), at(end));
                match visual.kind {
                    VisualKind::Block => {
                        let cells = [visual.anchor, visual.cursor].map(|pos| {
                            let line = &lines[pos.row];
                            let first = self.vcol_in(pos.row, line, pos.col);
                            let last = if pos.col >= char_len(line) {
                                first
                            } else {
                                self.last_vcol_in(pos.row, line, pos.col)
                            };
                            (first, last)
                        });
                        let want_col = if self.core.visual.is_some() {
                            Some(self.core.window().want_col)
                        } else {
                            visual.curswant
                        };
                        let to_end = visual.to_eol || want_col == Some(WANT_EOL);
                        VisualArea::Block {
                            start: start_at,
                            end: end_at,
                            first_column: cells[0].0.min(cells[1].0),
                            last_column: (!to_end).then(|| cells[0].1.max(cells[1].1)),
                        }
                    }
                    VisualKind::Line => VisualArea::Line {
                        start: start_at,
                        end: end_at,
                    },
                    VisualKind::ScreenLine => match screen_region {
                        Some(Region::Char {
                            start: from,
                            end: to,
                            ..
                        }) => {
                            let last = if to.col > 0 {
                                Pos::new(to.row, prev_col(&lines[to.row], to.col))
                            } else {
                                to
                            };
                            VisualArea::Char {
                                start: at(from),
                                end: at(last),
                            }
                        }
                        Some(region) => VisualArea::Line {
                            start: at(region.start()),
                            end: at(region.end()),
                        },
                        None => VisualArea::Line {
                            start: start_at,
                            end: end_at,
                        },
                    },
                    VisualKind::Char => VisualArea::Char {
                        start: start_at,
                        end: end_at,
                    },
                }
            });
        EditorPositions {
            cursor: at(self.core.cursor()),
            marks,
            visual,
        }
    }

    pub(crate) fn search_pattern(
        &mut self,
        pattern: &str,
        no_smartcase: bool,
    ) -> VimResult<VimRegex> {
        let smartcase = self.core.options.bool("smartcase") && !no_smartcase;
        if has_editor_atom(pattern) {
            return self.compile_with(pattern, no_smartcase, true);
        }
        let key = format!(
            "{}{}{}{}\n{pattern}",
            if self.core.options.bool("ignorecase") {
                'i'
            } else {
                '-'
            },
            if smartcase { 's' } else { '-' },
            self.core.tabstop(),
            self.core.previous_replacement.as_deref().unwrap_or(""),
        );
        if let Some(re) = self.core.patterns.get(&key) {
            return Ok(re.clone());
        }
        let re = self.compile_with(pattern, no_smartcase, true)?;
        if self.core.patterns.len() >= 64 {
            self.core.patterns.clear();
        }
        self.core.patterns.insert(key, re.clone());
        Ok(re)
    }

    pub fn parse_search_input(&self, input: &str, kind: char) -> (String, SearchOffset) {
        let (parts, rest) = split_delimited(input, kind, 1);
        let pattern = parts.first().cloned().unwrap_or_default();
        let has_offset = !parts.is_empty() && input.len() > pattern.len();
        let offset = if has_offset {
            parse_search_offset(&rest).0
        } else {
            SearchOffset::default()
        };
        (pattern, offset)
    }

    pub fn set_search(
        &mut self,
        pattern: &str,
        forward: bool,
        offset: SearchOffset,
        which: SearchWhich,
        no_smartcase: bool,
    ) {
        self.core.last_search = Some(LastSearch {
            pattern: pattern.to_owned(),
            forward,
            offset,
            no_smartcase,
        });
        if which != SearchWhich::Substitute {
            self.core.slash_pattern = Some(pattern.to_owned());
        }
        if which != SearchWhich::Search {
            self.core.substitute_pattern = Some(pattern.to_owned());
        }
        self.core.search_forward = forward;
        self.core
            .registers
            .set_read_only(ReadOnlyName::Slash, pattern);
        self.core.search_highlight = true;
    }

    pub(crate) fn set_last_pattern(&mut self, pattern: &str) {
        let forward = self.core.search_forward;
        let offset = self
            .core
            .last_search
            .as_ref()
            .map_or_else(SearchOffset::default, |s| s.offset);
        self.set_search(pattern, forward, offset, SearchWhich::Search, false);
    }

    pub(crate) fn ensure_search_cache(&mut self) -> std::rc::Rc<SearchBuffer> {
        let bid = self.core.buffer_id();
        let tick = self.core.buffer().changedtick;
        let stale = self
            .core
            .search_cache
            .as_ref()
            .is_none_or(|c| c.buffer_id != bid || c.tick != tick);
        if stale {
            let search = std::rc::Rc::new(SearchBuffer::new(self.core.lines()));
            self.core.search_cache = Some(SearchCache {
                buffer_id: bid,
                tick,
                search,
                matches: HashMap::new(),
            });
        }
        std::rc::Rc::clone(&self.core.search_cache.as_ref().unwrap().search)
    }

    pub(crate) fn match_count(&mut self, regex: &VimRegex, char_index: usize) -> Option<String> {
        let sbuf = self.ensure_search_cache();
        let key = regex.id();
        let cached = self
            .core
            .search_cache
            .as_ref()
            .and_then(|c| c.matches.get(&key).cloned());
        let matches = if let Some(entry) = cached {
            entry
        } else {
            let text = sbuf.text.strip_suffix('\n').unwrap_or(&sbuf.text);
            let ascii = text.is_ascii();
            let mut found = Vec::new();
            let mut byte_pos = 0usize;
            let mut last_byte = 0usize;
            let mut last_char = 0usize;
            while byte_pos <= text.len() && found.len() <= 999 {
                let Some(m) = regex.find_at_hinted(text, byte_pos, ascii) else {
                    break;
                };
                let char_off = if ascii {
                    m.start
                } else {
                    last_char += text[last_byte..m.start].chars().count();
                    last_byte = m.start;
                    last_char
                };
                found.push(char_off);
                if m.start == m.end {
                    if m.start >= text.len() {
                        break;
                    }
                    let step = text[m.start..].chars().next().map_or(1, char::len_utf8);
                    byte_pos = m.start + step;
                } else {
                    byte_pos = m.end;
                }
            }
            let entry = if found.len() > 999 { None } else { Some(found) };
            if let Some(cache) = self.core.search_cache.as_mut() {
                cache.matches.insert(key, entry.clone());
            }
            entry
        };
        let list = matches?;
        if list.is_empty() {
            return None;
        }
        Some(format!("[{}/{}]", place_of(&list, char_index), list.len()))
    }

    pub fn search_matches(
        &mut self,
        from_row: usize,
        to_row: usize,
        buffer_id: Option<BufferId>,
    ) -> Vec<SearchMatchSpan> {
        self.sync_option_effects();
        let incsearch = self.incsearch_pattern();
        let highlighted = if self.core.options.bool("hlsearch") && self.core.search_highlight {
            self.core.last_search.clone()
        } else {
            None
        };
        let no_smartcase =
            incsearch.is_none() && highlighted.as_ref().is_some_and(|s| s.no_smartcase);
        let Some(pattern) = incsearch.or_else(|| highlighted.map(|s| s.pattern)) else {
            return Vec::new();
        };
        let Ok(regex) = self.search_pattern(&pattern, no_smartcase) else {
            return Vec::new();
        };
        let current_bid = self.core.buffer_id();
        let bid = buffer_id.unwrap_or(current_bid);
        let sbuf = if bid == current_bid {
            self.ensure_search_cache()
        } else {
            std::rc::Rc::new(SearchBuffer::new(self.core.buffer_by_id(bid).doc.lines()))
        };
        if sbuf.line_count() == 0 {
            return Vec::new();
        }
        let start_row = from_row.min(sbuf.line_count() - 1);
        let last_row = to_row.min(sbuf.line_count() - 1);
        let start_byte = sbuf.line_start_byte(start_row);
        let end_byte = sbuf.line_end_byte(last_row);
        let cursor = self.core.cursor();
        let mut result = Vec::new();
        let mut byte_pos = start_byte;
        let is_current_buf = bid == current_bid && self.core.cmdline.is_some();

        while byte_pos <= end_byte && byte_pos <= sbuf.text.len() {
            let Some(m) = regex.find_at_hinted(&sbuf.text, byte_pos, sbuf.is_ascii()) else {
                break;
            };
            if m.start > end_byte {
                break;
            }
            if m.start == m.end {
                if m.start >= sbuf.text.len() {
                    break;
                }
                let step = sbuf.text[m.start..]
                    .chars()
                    .next()
                    .map_or(1, char::len_utf8);
                byte_pos = m.start + step;
                continue;
            }
            let start = sbuf.pos_at_byte(m.start);
            let end = sbuf.pos_at_byte(m.end);
            for row in start.row..=end.row {
                let s = if row == start.row { start.col } else { 0 };
                let e = if row == end.row {
                    end.col
                } else {
                    char_len(sbuf.row_str(row)) + 1
                };
                if row >= from_row && row <= to_row && e > s {
                    result.push(SearchMatchSpan {
                        row,
                        start: s,
                        end: e,
                        current: is_current_buf && start == cursor,
                    });
                }
            }
            if result.len() > 2000 {
                break;
            }
            byte_pos = m.end;
        }
        result
    }
}

/// Whether `pattern` has a `\%#`, `\%V`, `\%'m` or `\%.l` item, which depends on where the editor's cursor, marks and
/// Visual area are, so the regex it compiles to cannot be reused.
fn has_editor_atom(pattern: &str) -> bool {
    let mut rest = pattern;
    while let Some(at) = rest.find("\\%") {
        let mut after = rest[at + 2..].chars();
        let first = after.next();
        let item = if matches!(first, Some('<' | '>')) {
            after.next()
        } else {
            first
        };
        if matches!(item, Some('#' | 'V' | '\'' | '.')) {
            return true;
        }
        rest = &rest[at + 2..];
    }
    false
}

/// Whether `text` is `:nohlsearch` or an abbreviation of it, with the blanks and colons Vim ignores around it.
fn is_nohlsearch(text: &str) -> bool {
    let name = text.trim_matches(|c: char| c.is_whitespace() || c == ':');
    name.len() >= 3 && "nohlsearch".starts_with(name)
}

fn parse_inccommand_head(text: &str) -> Option<(&str, char, &str)> {
    let mut s = text.trim_start_matches(|c: char| c.is_whitespace() || c == ':');
    if let Some(rest) = s.strip_prefix('%') {
        s = rest;
    } else {
        s = s.trim_start_matches(|c: char| {
            matches!(c, '.' | '$' | ',' | ';' | '\'' | '<' | '>' | '+' | '-') || c.is_ascii_digit()
        });
    }
    s = s.trim_start();
    let name_end = s.find(|c: char| !c.is_ascii_lowercase()).unwrap_or(s.len());
    if name_end == 0 {
        return None;
    }
    let name = &s[..name_end];
    let mut rest = &s[name_end..];
    if let Some(r) = rest.strip_prefix('!') {
        rest = r;
    }
    rest = rest.trim_start();
    let mut chars = rest.chars();
    let delim = chars.next()?;
    if delim.is_ascii_alphanumeric()
        || delim == '_'
        || delim.is_whitespace()
        || matches!(delim, '"' | '|' | '\\')
    {
        return None;
    }
    Some((name, delim, chars.as_str()))
}

fn keys_to_expression(keys: &[Key]) -> String {
    keys.iter()
        .map(|key| {
            if key.single_char().is_some() {
                key.as_str().to_owned()
            } else {
                let text = keys_to_text(std::slice::from_ref(key));
                if text.is_empty() {
                    key.as_str().to_owned()
                } else {
                    text
                }
            }
        })
        .collect()
}

fn starts_with_unnamed_control(lhs: &str) -> bool {
    let unescaped = lhs.strip_prefix('\x16').unwrap_or(lhs);
    lhs.chars().next().is_some_and(|c| c < ' ')
        && !matches!(unescaped.chars().next(), Some('\t' | '\r' | '\x1b'))
}
