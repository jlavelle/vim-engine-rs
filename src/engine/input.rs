use std::collections::VecDeque;
use std::rc::Rc;

use crate::algebra::folds;
use crate::algebra::patch::{MarkMotion, invert_change};
use crate::algebra::view;
use crate::chars::char_start;
use crate::doc::end_of_inserted;
use crate::engine::undo_edit::Admitted;
use crate::engine::{
    CmdlineType, CtrlO, DROPS_RESELECT, EngineCore, Host, LITERAL, LastObserved, MapMode, Mode,
    NORMAL_DROPS_RESELECT, SELECT_KEY, TrackedPos, TypeaheadEntry, VimEngine, VimError, VimResult,
    WANT_EOL, command_name, display_key, is_count_and_register, is_curswant_first, is_failing_move,
    is_jump_motion, is_keeping_action, motion_fold_open_reason, motion_uses_register_one,
};
use crate::keymap::{self, Keymap, MapModes, canonical_key, common_prefix};
use crate::keys::{Key, parse_keys, text_to_keys};
use crate::motions::{MotionName, last_col};
use crate::parser::{Command, CommandKind, MotionId, Parsed, Target, parse_command};
use crate::pos::Pos;
use crate::utf8::char_len;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ExpandResult {
    Expanded,
    Wait,
    None,
}

impl EngineCore {
    pub(crate) fn parse(&self, keys: &[Key]) -> Parsed {
        parse_command(
            keys,
            crate::parser::ParseContext {
                visual: self.visual.is_some(),
                q_takes_no_register: self.recording.is_some() || self.executing_register,
                tildeop: self.options.bool("tildeop"),
                engine_text_objects: self.options.bool("enginetextobjects"),
            },
            &self.grammar,
        )
    }

    pub(crate) fn operator_pending(&self) -> bool {
        let mut probe = self.pending_keys.clone();
        probe.push(Key::new_static("l"));
        matches!(
            self.parse(&probe),
            Parsed::Done(Command {
                kind: CommandKind::Operator { .. },
                ..
            })
        )
    }

    /// The operator command waiting for its motion, if the keys typed so far are one.
    pub(crate) fn pending_operator(&self) -> Option<Command> {
        if self.pending_keys.is_empty() || !self.awaiting_motion() {
            return None;
        }
        let mut keys = self.pending_keys.clone();
        keys.push(Key::new_static("l"));
        match self.parse(&keys) {
            Parsed::Done(command) if matches!(command.kind, CommandKind::Operator { .. }) => {
                Some(command)
            }
            _ => None,
        }
    }

    pub(crate) fn awaiting_motion(&self) -> bool {
        let probes: [&[Key]; 2] = [
            &[Key::new_static("l")],
            &[Key::new_static("l"), Key::new_static(")")],
        ];
        for probe in probes {
            let mut keys = self.pending_keys.clone();
            keys.extend_from_slice(probe);
            if let Parsed::Done(Command {
                kind:
                    CommandKind::Operator {
                        target:
                            Target::Motion {
                                motion: MotionId::Simple(crate::motions::MotionName::L),
                                arg: None,
                                ..
                            },
                        ..
                    },
                ..
            }) = self.parse(&keys)
            {
                return true;
            }
        }
        false
    }

    /// Whether the next key is the character `f`, `F`, `t`, `T` or `r` reads, which language mappings apply to.
    pub(crate) fn awaiting_language_argument(&self) -> bool {
        const PROBE: &str = "\0";
        let mut keys = self.pending_keys.clone();
        keys.push(Key::new(PROBE));
        let Parsed::Done(command) = self.parse(&keys) else {
            return false;
        };
        let finds = |motion: MotionId, arg: Option<&String>| {
            matches!(
                motion,
                MotionId::F | MotionId::BigF | MotionId::T | MotionId::BigT
            ) && arg.is_some_and(|a| a == PROBE)
        };
        match &command.kind {
            CommandKind::Motion { motion, arg }
            | CommandKind::Operator {
                target: Target::Motion { motion, arg, .. },
                ..
            } => finds(*motion, arg.as_ref()),
            CommandKind::Action { action, arg, .. } => {
                action == "r" && arg.as_ref().is_some_and(|a| a == PROBE)
            }
            _ => false,
        }
    }

    /// Whether `:lmap` mappings apply to text typed in Insert mode and to the character after `f`, `t` or `r`
    /// ('iminsert' is 1), or to a search pattern ('imsearch' is 1, or -1 to follow 'iminsert').
    pub(crate) fn language_mappings(&self, scope: LanguageScope) -> bool {
        let imsearch = self.options.num("imsearch");
        let value = if scope == LanguageScope::Search && imsearch != -1 {
            imsearch
        } else {
            self.options.num("iminsert")
        };
        value == 1
    }

    /// Whether any `:lmap` mapping exists, which `CTRL-^` needs to switch them on and off.
    pub(crate) fn has_language_mappings(&self) -> bool {
        let language = MapModes::only(keymap::MapMode::Language);
        self.keymap.borrow().covers(language) || self.buffer().keymap.covers(language)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum LanguageScope {
    Insert,
    Search,
}

impl<H: Host> VimEngine<H> {
    /// Handles a key typed by the user.
    pub fn feed(&mut self, key: impl Into<Key>) {
        let key = key.into();
        if key == "<Esc>" && self.core.mapping_wait && !self.core.options.bool("timeout") {
            self.drop_waiting_mapping();
        }
        if let Some(rec) = self.core.recording.as_mut() {
            rec.keys.push(key.clone());
        }
        self.core.typeahead.push_back(TypeaheadEntry {
            key,
            remap: true,
            typed: true,
            recorded_with: None,
            silent: false,
        });
        self.process(false);
    }

    pub fn feed_notation(&mut self, notation: &str) {
        let leader = self.host.leader().to_owned();
        for key in parse_keys(notation, &leader) {
            self.feed(key);
        }
    }

    pub fn feed_all<K: Into<Key>>(&mut self, keys: impl IntoIterator<Item = K>) {
        for key in keys {
            self.feed(key);
        }
    }

    /// Adds keys after the ones already waiting, as `feedkeys()` does; `now` runs them at once.
    pub fn feed_keys(&mut self, keys: &[Key], remap: bool, now: bool) -> VimResult {
        if now {
            return self.exec_keys(keys, remap);
        }
        for key in keys {
            self.core.typeahead.push_back(TypeaheadEntry {
                key: key.clone(),
                remap,
                typed: true,
                recorded_with: None,
                silent: false,
            });
        }
        if !self.core.processing {
            self.process(false);
        }
        Ok(())
    }

    pub fn paste(&mut self, text: &str) {
        let res = self.atomically(|e| e.paste_now(text));
        if let Err(err) = res
            && !err.message().is_empty()
        {
            self.set_error(err.message());
        }
        self.scroll_to_cursor();
        self.bump();
    }

    fn paste_now(&mut self, text: &str) -> VimResult {
        let prefix = if self.core.cmdline.is_some() {
            String::new()
        } else {
            self.opened_row_prefix(self.core.cursor().row)
        };
        let clean = text
            .replace("\r\n", "\n")
            .replace('\r', "\n")
            .replace('\n', &format!("\n{prefix}"));
        if self.core.cmdline.is_some() {
            self.cmdline_insert(&clean.replace('\n', " "));
            return Ok(());
        }
        if matches!(self.core.mode, Mode::Insert | Mode::Replace) {
            self.close_completion();
            self.with_mark_motion(MarkMotion::Split, |e| e.insert_text(&clean))?;
            if let Some(ins) = self.core.insert.as_mut() {
                ins.keys.push(Key::new(format!("{LITERAL}{clean}")));
            }
            return Ok(());
        }
        if self.core.visual.is_some() {
            self.exit_visual();
        }
        let start = self.core.cursor();
        self.with_mark_motion(MarkMotion::Split, |e| e.replace(start, start, &clean))?;
        let end = end_of_inserted(start, &clean);
        self.core
            .set_cursor(Pos::new(end.row, end.col.saturating_sub(1)));
        self.close_undo_group();
        Ok(())
    }

    fn drop_waiting_mapping(&mut self) {
        let mode = self.map_mode();
        if !matches!(
            mode,
            Some(MapMode::Normal | MapMode::Visual | MapMode::OperatorPending)
        ) {
            return;
        }
        let ta_len = self.core.typeahead.len();
        if let Some(rec) = self.core.recording.as_mut() {
            let keep = rec.keys.len().saturating_sub(ta_len);
            rec.keys.truncate(keep);
        }
        self.core.typeahead.clear();
        self.core.mapping_wait = false;
    }

    pub fn timeout(&mut self) {
        if !self.core.mapping_wait {
            return;
        }
        self.core.mapping_wait = false;
        self.process(true);
    }

    fn process(&mut self, timed_out: bool) {
        if self.core.processing {
            return;
        }
        self.core.processing = true;
        self.core.mapping_wait = false;
        self.drain(timed_out);
        self.after_input();
        self.core.processing = false;
        self.bump();
    }

    fn drain(&mut self, timed_out: bool) {
        self.core.mapping_depth = 0;
        self.core.retypes = 0;
        while !self.core.typeahead.is_empty() {
            match self.expand_mapping(timed_out) {
                ExpandResult::Wait => {
                    self.core.mapping_wait = true;
                    return;
                }
                ExpandResult::Expanded => continue,
                ExpandResult::None => {}
            }
            let entry = self.core.typeahead.pop_front().unwrap();
            if self.core.window().virtcol.is_none() {
                self.redraw_virtcol();
            }
            self.core.mapping_depth = 0;
            if entry.typed {
                self.core.executing_register = false;
            }
            self.core.current_key = Some((entry.typed, entry.recorded_with, entry.remap));
            self.core.silent_key = entry.silent;
            self.handle_key_safely(&entry.key);
            if !self.core.typeahead.is_empty() && self.core.pending_keys.is_empty() {
                self.scroll_to_cursor();
            }
        }
        self.core.executing_register = false;
    }

    /// Whether the cursor sits where a command left it past the end of its line.
    pub(crate) fn cursor_may_stay_past_end(&mut self) -> bool {
        if self.core.past_end_at == Some(self.core.cursor()) {
            return true;
        }
        self.core.past_end_at = None;
        false
    }

    fn after_input(&mut self) {
        self.redraw_virtcol();
        let _ = self.want_col();
        if self.core.mode == Mode::Normal
            && self.core.ctrl_o == CtrlO::Off
            && !self.host.is_modal(&self.core)
        {
            self.close_undo_group();
        }
        if self.core.mode == Mode::Normal
            && self.core.visual.is_none()
            && self.core.ctrl_o == CtrlO::Off
            && self.core.cmdline.is_none()
            && !self.cursor_may_stay_past_end()
        {
            self.clamp_cursor();
        }
        self.scroll_to_cursor();
        if self.host.has_event_listener()
            && self.core.cmdline.is_none()
            && self.core.pending_keys.is_empty()
        {
            let bid = self.core.buffer_id();
            let tick = self.core.buffer().changedtick;
            let cursor = self.core.cursor();
            let insertish = self.core.mode != Mode::Normal;
            if let Some(last) = self.core.last_observed.clone()
                && last.buffer_id == bid
            {
                if last.tick != tick {
                    self.fire(
                        if insertish {
                            "TextChangedI"
                        } else {
                            "TextChanged"
                        },
                        None,
                        None,
                    );
                }
                if last.cursor != cursor {
                    self.fire(
                        if insertish {
                            "CursorMovedI"
                        } else {
                            "CursorMoved"
                        },
                        None,
                        None,
                    );
                }
            }
            self.core.last_observed = Some(LastObserved {
                buffer_id: bid,
                tick,
                cursor,
            });
        }
    }

    pub fn exec_keys(&mut self, keys: &[Key], remap: bool) -> VimResult {
        let saved_ta = std::mem::take(&mut self.core.typeahead);
        let saved_depth = self.core.mapping_depth;
        let saved_executing = self.core.executing_register;
        self.core.typeahead = keys
            .iter()
            .map(|k| TypeaheadEntry {
                key: k.clone(),
                remap,
                typed: false,
                recorded_with: None,
                silent: false,
            })
            .collect();
        let mut result = Ok(());
        while !self.core.typeahead.is_empty() {
            if self.expand_mapping(true) == ExpandResult::Expanded {
                continue;
            }
            self.core.mapping_depth = 0;
            let entry = self.core.typeahead.pop_front().unwrap();
            self.core.current_key = Some((entry.typed, entry.recorded_with, entry.remap));
            self.core.silent_key = entry.silent;
            if let Err(err) = self.handle_key(&entry.key) {
                result = Err(err);
                break;
            }
        }
        self.core.typeahead = saved_ta;
        self.core.mapping_depth = saved_depth;
        self.core.executing_register = saved_executing;
        result
    }

    fn handle_key_safely(&mut self, key: &Key) {
        if let Err(err) = self.handle_key(key) {
            self.abort_command();
            if !err.message().is_empty() {
                self.set_error(err.message());
            }
        }
    }

    pub(crate) fn beep(&mut self) {
        self.core.typeahead.retain(|e| e.typed);
    }

    pub(crate) fn abort_command(&mut self) {
        self.core.typeahead.retain(|e| e.typed);
        self.core.pending_keys.clear();
        self.core.insert_pending = None;
        self.core.insert_code = None;
        self.core.label_jump = None;
        if self
            .core
            .cmdline
            .as_ref()
            .is_some_and(|c| c.origin.operator.is_some())
        {
            self.core.cmdline = None;
        }
    }

    pub(crate) fn map_mode(&self) -> Option<MapMode> {
        if let Some(over) = self.host.map_mode_override(&self.core) {
            return over;
        }
        if self.core.output.is_some()
            || self.host.is_modal(&self.core)
            || self.core.label_jump.is_some()
        {
            return None;
        }
        if let Some(cmd) = &self.core.cmdline {
            return cmd.pending.is_none().then_some(MapMode::Cmdline);
        }
        if matches!(self.core.mode, Mode::Insert | Mode::Replace) {
            return (self.core.insert_pending.is_none() && self.core.insert_code.is_none())
                .then_some(MapMode::Insert);
        }
        if self.core.select_register_pending {
            return None;
        }
        if is_count_and_register(&self.core.pending_keys) {
            return Some(match &self.core.visual {
                Some(visual) if visual.select => MapMode::Select,
                Some(_) => MapMode::Visual,
                None => MapMode::Normal,
            });
        }
        if self.core.awaiting_motion() {
            return Some(MapMode::OperatorPending);
        }
        (self.core.language_mappings(LanguageScope::Insert)
            && self.core.awaiting_language_argument())
        .then_some(MapMode::Language)
    }

    fn map_modes(&self) -> Option<MapModes> {
        let mode = self.map_mode()?;
        let mut modes = MapModes::only(mode.to_keymap());
        let language = match mode {
            MapMode::Insert => self.core.language_mappings(LanguageScope::Insert),
            MapMode::Cmdline => self.core.cmdline.as_ref().is_some_and(|c| c.lmap),
            _ => false,
        };
        if language {
            modes.insert(keymap::MapMode::Language);
        }
        Some(modes)
    }

    /// Replaces the keys at the start of the typeahead with the right-hand side of the mapping they type: the buffer's
    /// mappings are tried before the global ones and the latest first, a longer mapping that the keys could still
    /// become is waited for unless a `<nowait>` one already matched, and otherwise the longest that matches wins.
    fn expand_mapping(&mut self, timed_out: bool) -> ExpandResult {
        if self.core.output.is_some()
            && self.core.typeahead.front().is_some_and(|entry| {
                !matches!(entry.key.as_str(), "<CR>" | "<Esc>" | " " | "<C-c>")
            })
        {
            self.core.output = None;
        }
        let Some(modes) = self.map_modes() else {
            return ExpandResult::None;
        };
        let global = Rc::clone(&self.core.keymap);
        let global = global.borrow();
        let has_reserved = modes
            .iter()
            .any(|mode| !global.reserved_prefixes[mode].is_empty());
        let local = &self.core.buffer().keymap;
        let local_covers = local.covers(modes);
        let global_covers = global.covers(modes);
        if !global_covers && !local_covers && !has_reserved {
            return ExpandResult::None;
        }
        let Some(first_entry) = self.core.typeahead.front() else {
            return ExpandResult::None;
        };
        let ta = &self.core.typeahead;
        let ta_len = ta.len();
        let first_canon = canonical_key(first_entry.key.as_str());
        let plug = first_entry.key == "<Plug>";
        let typed = first_entry.typed;
        let available = if plug || typed || self.core.options.bool("remap") {
            ta.iter().take_while(|e| plug || e.remap).count()
        } else {
            0
        };
        let tables: &[&Keymap] = match (local_covers, global_covers) {
            (true, true) => &[local, &global],
            (true, false) => &[local],
            (false, true) => &[&global],
            (false, false) => &[],
        };

        let mut best: Option<&keymap::Mapping> = None;
        let mut partial = false;
        let mut known = 0;
        'search: for table in tables {
            for mapping in table.mappings() {
                let lhs = &mapping.lhs;
                if !mapping.modes.overlaps(modes)
                    || (mapping.modes.contains(keymap::MapMode::Language) && !typed)
                {
                    continue;
                }
                if lhs
                    .first()
                    .is_some_and(|k| canonical_key(k.as_str()) != first_canon)
                {
                    continue;
                }
                let matched = lhs
                    .iter()
                    .zip(ta.iter())
                    .take_while(|(a, b)| canonical_key(a.as_str()) == canonical_key(b.key.as_str()))
                    .count();
                known = known.max(matched.min(available));
                let full = matched == lhs.len();
                if !(full || (matched == ta_len && ta_len < lhs.len())) || matched > available {
                    continue;
                }
                if full {
                    if best.is_none_or(|b| lhs.len() > b.lhs.len()) {
                        best = Some(mapping);
                    }
                } else if !(timed_out || best.is_some_and(|b| b.nowait)) {
                    partial = true;
                    break 'search;
                }
            }
        }
        if !partial && has_reserved && !timed_out && available == ta_len {
            partial = modes.iter().any(|mode| {
                global.reserved_prefixes[mode].iter().any(|prefix| {
                    available <= prefix.len()
                        && ta.iter().zip(prefix).all(|(a, b)| {
                            canonical_key(a.key.as_str()) == canonical_key(b.as_str())
                        })
                })
            });
        }
        if partial {
            return ExpandResult::Wait;
        }
        let Some(best) = best.cloned() else {
            if !has_reserved {
                return ExpandResult::None;
            }
            let reserved: Vec<Vec<Key>> = modes
                .iter()
                .flat_map(|mode| global.reserved_prefixes[mode].iter().cloned())
                .collect();
            let keys: Vec<Key> = ta.iter().take(available).map(|e| e.key.clone()).collect();
            drop(global);
            let dropped = self.drop_under_reserved_prefix(&reserved, &keys, known);
            return if dropped {
                ExpandResult::Expanded
            } else {
                ExpandResult::None
            };
        };
        drop(global);
        self.core.mapping_depth += 1;
        if self.core.mapping_depth
            >= usize::try_from(self.core.options.num("maxmapdepth")).unwrap_or(1000)
        {
            while self.core.typeahead.front().is_some_and(|e| !e.typed) {
                self.core.typeahead.pop_front();
            }
            self.core.mapping_depth = 0;
            self.set_error("E223: Recursive mapping");
            return ExpandResult::Expanded;
        }
        let silent = self.core.typeahead.front().is_some_and(|e| e.silent) || best.silent;
        let recorded_with = self
            .core
            .typeahead
            .iter()
            .take(best.lhs.len())
            .filter(|e| e.typed)
            .count();
        for _ in 0..best.lhs.len() {
            self.core.typeahead.pop_front();
        }
        if best.modes.contains(keymap::MapMode::Visual)
            && let Some(visual) = self.core.visual.as_mut()
            && visual.select
        {
            visual.select = false;
            self.core.typeahead.push_front(TypeaheadEntry {
                key: SELECT_KEY,
                remap: false,
                typed: false,
                recorded_with: None,
                silent: false,
            });
        }
        let rhs = match &best.expr {
            Some(keymap::MapExpr::Function(run)) => parse_keys(&run(), self.host.leader()),
            Some(keymap::MapExpr::Expression(expr)) => self.expand_expression(expr),
            None => best.rhs.clone(),
        };
        let remap = !best.noremap;
        let starts_with_lhs = remap && common_prefix(&rhs, &best.lhs) == best.lhs.len();
        let mut expansion: VecDeque<TypeaheadEntry> = rhs
            .into_iter()
            .enumerate()
            .map(|(i, key)| TypeaheadEntry {
                key,
                remap: remap && !(starts_with_lhs && i == 0),
                typed: false,
                recorded_with: (i == 0).then_some(recorded_with),
                silent,
            })
            .collect();
        while let Some(item) = expansion.pop_back() {
            self.core.typeahead.push_front(item);
        }
        ExpandResult::Expanded
    }

    /// Drops the typed keys up to the first one no mapping continues, or the keys typed towards a mapping when it timed
    /// out, if they start with a reserved prefix. Backspace takes back the key before it instead.
    fn drop_under_reserved_prefix(
        &mut self,
        prefixes: &[Vec<Key>],
        available: &[Key],
        mapped: usize,
    ) -> bool {
        let Some(reserved) = prefixes.iter().find(|prefix| {
            prefix.len() <= available.len()
                && prefix
                    .iter()
                    .zip(available)
                    .all(|(a, b)| canonical_key(a.as_str()) == canonical_key(b.as_str()))
        }) else {
            return false;
        };
        let known = mapped.max(reserved.len());
        let count = (known + 1).min(available.len());
        let entries: Vec<TypeaheadEntry> = self.core.typeahead.drain(..count).collect();
        if entries.last().is_some_and(|e| e.key == "<BS>") {
            let kept = entries.len().saturating_sub(2);
            if kept > 0 {
                for entry in entries.into_iter().take(kept).rev() {
                    self.core.typeahead.push_front(entry);
                }
                return true;
            }
        }
        let dropped: Vec<Key> = entries.into_iter().map(|e| e.key).collect();
        self.beep();
        self.core.pending_keys.clear();
        let last = dropped.last();
        if dropped.len() > known && last.is_some_and(|k| *k != "<Esc>" && *k != "<BS>") {
            let shown: String = dropped.iter().map(display_key).collect();
            self.set_error(&format!("{shown} is undefined"));
        }
        true
    }

    fn expand_expression(&mut self, expression: &str) -> Vec<Key> {
        match self.host.evaluate(&mut self.core, expression) {
            Ok(Some(val)) => text_to_keys(&val),
            Ok(None) => Vec::new(),
            Err(err) => {
                self.set_error(err.message());
                Vec::new()
            }
        }
    }

    pub(crate) fn handle_key(&mut self, key: &Key) -> VimResult {
        if self.core.insert.is_none() && self.core.key_depth == 0 {
            self.core.replaced_jump_mark = None;
        }
        self.core.key_depth += 1;
        let res = self.dispatch_key(key);
        self.core.key_depth -= 1;
        if self.core.insert.is_none() {
            self.check_jump_mark();
        }
        self.adjust_visual_for_folds();
        self.resume_insert_after_ctrl_o();
        self.resume_select();
        let may_stay = self.cursor_may_stay_past_end();
        if self.core.mode == Mode::Normal
            && self.core.visual.is_none()
            && self.core.ctrl_o == CtrlO::Off
            && self.core.cmdline.is_none()
            && self.core.pending_keys.is_empty()
            && !may_stay
        {
            self.clamp_cursor();
        }
        res
    }

    fn adjust_visual_for_folds(&mut self) {
        if self.core.visual.is_none()
            || self.core.mode != Mode::Normal
            || !self.core.options.bool("foldenable")
        {
            return;
        }
        let forest = self.folds_of();
        let cur = self.core.cursor();
        let anchor = self.core.visual.as_ref().unwrap().anchor;
        let anchor_first = anchor <= cur;
        let (mut start, mut end) = if anchor_first {
            (anchor, cur)
        } else {
            (cur, anchor)
        };
        if let Some(first) = folds::closed_at(&forest, start.row) {
            start = Pos::new(first.start, 0);
        }
        if let Some(last) = folds::closed_at(&forest, end.row) {
            let end_len = char_len(&self.core.lines()[last.end]);
            end = Pos::new(last.end, end_len);
        }
        let (new_anchor, new_cursor) = if anchor_first {
            (start, end)
        } else {
            (end, start)
        };
        self.core.window_mut().cursor = new_cursor;
        if let Some(v) = self.core.visual.as_mut() {
            v.anchor = new_anchor;
            v.cursor = new_cursor;
        }
    }

    fn resume_insert_after_ctrl_o(&mut self) {
        if self.core.ctrl_o != CtrlO::Running
            || self.core.mode != Mode::Normal
            || self.core.insert.is_none()
        {
            return;
        }
        if self.core.visual.is_some()
            || self.core.cmdline.is_some()
            || self.host.is_modal(&self.core)
            || self.core.label_jump.is_some()
            || !self.core.pending_keys.is_empty()
            || self.core.insert_pending.is_some()
        {
            return;
        }
        self.core.ctrl_o = CtrlO::Off;
        let kind = self.core.insert.as_ref().unwrap().kind;
        self.core.mode = match kind {
            crate::engine::InsertKind::Insert => Mode::Insert,
            crate::engine::InsertKind::Replace => Mode::Replace,
        };
        self.resume_insert();
    }

    fn dispatch_key(&mut self, key: &Key) -> VimResult {
        if self.host.dispatch_key(&mut self.core, key)? {
            return Ok(());
        }
        if key == "<Cmd>" {
            return self.run_cmd_keys();
        }
        if *key == SELECT_KEY && (self.core.cmdline.is_some() || self.core.mode != Mode::Normal) {
            return Ok(());
        }
        if self.core.output.is_some() {
            self.core.output = None;
            if matches!(key.as_str(), "<CR>" | "<Esc>" | " " | "<C-c>") {
                return Ok(());
            }
        }
        if self.core.label_jump.is_some() {
            return self.jump_key(key);
        }
        if self.core.cmdline.is_some() {
            return self.cmdline_key(key);
        }
        if matches!(self.core.mode, Mode::Insert | Mode::Replace) {
            return self
                .atomically(|e| e.with_mark_motion(MarkMotion::Split, |e| e.insert_key(key)));
        }
        self.normal_key(key)
    }

    pub(crate) fn atomically<R>(
        &mut self,
        work: impl FnOnce(&mut Self) -> VimResult<R>,
    ) -> VimResult<R> {
        let buf = self.core.buffer();
        if self.core.transaction.is_some()
            || (buf.regions.is_empty() && buf.column_regions.is_empty())
        {
            return work(self);
        }
        let bid = self.core.buffer_id();
        let checkpoint = self.core.buffer_mut().history.checkpoint();
        let regions = Admitted {
            regions: self.core.buffer().regions.clone(),
            column_regions: self.core.buffer().column_regions.clone(),
        };
        let marks = self.core.buffer().marks.clone();
        let last_visual = self.core.buffer().last_visual.clone();
        let cursor = self.core.cursor();
        let group_open = self.core.undo_group_open;
        self.core.transaction = Some(Vec::new());
        let res = work(self);
        let changes = self.core.transaction.take().unwrap_or_default();
        let same_buffer = self.core.buffer_id() == bid;
        if let Err(ref err) = res
            && err.is_read_only()
            && same_buffer
        {
            for change in changes.into_iter().rev() {
                let _ = self.apply_change(&invert_change(&change), Some(regions.clone()));
            }
            let buf = self.core.buffer_mut();
            buf.regions = regions.regions;
            buf.column_regions = regions.column_regions;
            buf.marks = marks;
            buf.last_visual = last_visual;
            buf.history.restore(&checkpoint);
            self.core.undo_group_open = group_open;
            self.core.set_cursor(cursor);
        }
        if same_buffer {
            self.core.buffer_mut().history.release();
        }
        res
    }

    fn run_cmd_keys(&mut self) -> VimResult {
        let operator = if self.core.cmdline.is_some() || self.core.mode != Mode::Normal {
            None
        } else {
            self.core.pending_operator()
        };
        self.core.pending_keys.clear();
        let mut keys = Vec::new();
        while let Some(entry) = self.core.typeahead.pop_front() {
            if entry.key == "<CR>" {
                break;
            }
            keys.push(entry.key);
        }
        let text: String = keys
            .iter()
            .map(|k| match k.as_str() {
                "<lt>" => "<",
                other => other,
            })
            .collect();
        match operator {
            Some(operator) => self.ex_motion(operator, &text),
            None => self.atomically(|e| e.run_command_line(&text)),
        }
    }

    fn normal_key(&mut self, key: &Key) -> VimResult {
        if self.host.normal_key(&mut self.core, key)? {
            return Ok(());
        }
        if *key == SELECT_KEY {
            return self.end_select_mapping();
        }
        if self.select_key(key)? {
            return Ok(());
        }
        if key == ":"
            && self.core.visual.is_none()
            && let Some(operator) = self.core.pending_operator()
        {
            self.core.pending_keys.clear();
            self.open_cmdline_ex(CmdlineType::Ex, "", Some(operator), None, None);
            return Ok(());
        }
        if self.core.ctrl_o == CtrlO::Waiting {
            self.core.ctrl_o = CtrlO::Running;
        }
        if self.core.pending_keys.is_empty() {
            self.core.command_want_col = self.want_col();
        }
        if self.core.message.is_some() && self.core.recording.is_none() {
            self.core.message = None;
        }
        if key == "<Del>" && self.delete_count_digit() {
            return Ok(());
        }
        self.core.pending_keys.push(key.clone());
        if key == "="
            && self.core.pending_keys.len() >= 2
            && self.core.pending_keys[self.core.pending_keys.len() - 2] == "\""
            && is_count_and_register(&self.core.pending_keys)
        {
            let resume = std::mem::take(&mut self.core.pending_keys);
            self.open_cmdline(CmdlineType::Expr, None, None);
            if let Some(cmd) = self.core.cmdline.as_mut() {
                cmd.origin.resume = Some(resume);
            }
            return Ok(());
        }
        let parsed = self.core.parse(&self.core.pending_keys);
        if matches!(parsed, Parsed::Pending) {
            return Ok(());
        }
        let keys = std::mem::take(&mut self.core.pending_keys);
        match parsed {
            Parsed::Pending => Ok(()),
            Parsed::Invalid => {
                if keys.len() > 1 && (key == "<Esc>" || key == "<C-c>") {
                    return Ok(());
                }
                if key == "<Esc>" {
                    return Ok(());
                }
                if key == "I" && keys.len() >= 2 && keys[keys.len() - 2] == "g" {
                    let row = self.core.cursor().row;
                    self.core.set_cursor(Pos::new(row, 0));
                    self.sync_want_col();
                }
                Err(VimError::silent())
            }
            Parsed::Done(command) => self.execute(command),
        }
    }

    fn delete_count_digit(&mut self) -> bool {
        let keys = &mut self.core.pending_keys;
        let mut start = keys.len();
        while start > 0 {
            let s = keys[start - 1].as_str();
            if s.len() == 1 && s.as_bytes()[0].is_ascii_digit() {
                start -= 1;
            } else {
                break;
            }
        }
        if start == keys.len() || keys[start] == "0" || (start > 0 && keys[start - 1] == "\"") {
            return false;
        }
        keys.pop();
        true
    }

    pub(crate) fn execute(&mut self, command: Command) -> VimResult {
        let drops = if self.core.visual.is_some() {
            DROPS_RESELECT
        } else {
            NORMAL_DROPS_RESELECT
        };
        if command_name(&command).is_some_and(|name| drops.contains(&name)) {
            self.core.visual_reselect = false;
        }
        let carried = self.core.keeps_register_one;
        self.core.keeps_register_one = false;
        let is_op_or_keeping = match &command.kind {
            CommandKind::Operator { .. } => true,
            CommandKind::Action { action, .. } => is_keeping_action(action),
            _ => false,
        };
        self.core.carries_register_one = carried && self.core.visual.is_none() && is_op_or_keeping;
        let res = self.atomically(|e| e.execute_now(command));
        self.core.carries_register_one = false;
        res
    }

    pub(crate) fn uses_register_one(&self, command: &Command) -> bool {
        self.core.carries_register_one || motion_uses_register_one(command)
    }

    fn execute_now(&mut self, command: Command) -> VimResult {
        if self.core.visual.is_some() {
            return self.execute_visual(&command);
        }
        match &command.kind {
            CommandKind::Motion { .. } => self.move_command(command),
            CommandKind::Operator { .. } => self.operator_command(command),
            CommandKind::TextObject { .. } => Err(VimError::silent()),
            CommandKind::Action { .. } => self.action(&command),
        }
    }

    pub fn normal_on_rows(&mut self, top: usize, bottom: usize, keys: &[Key], remap: bool) {
        let anchors: Vec<TrackedPos> = (top..=bottom).map(|r| TrackedPos::new(r, 0)).collect();
        let anchor_id = self.track_positions(anchors);
        let mut first_error: Option<String> = None;
        let count = bottom - top + 1;
        for i in 0..count {
            let anchor = self.core.anchor_sets[&anchor_id][i];
            if anchor.deleted {
                continue;
            }
            self.core.set_cursor(Pos::new(anchor.pos.row, 0));
            if let Err(err) = self.exec_keys(keys, remap)
                && first_error.is_none()
                && !err.message().is_empty()
            {
                first_error = Some(err.message().to_owned());
            }
            self.finish_normal();
        }
        self.untrack_positions(anchor_id);
        if let Some(msg) = first_error {
            self.set_error(&msg);
        }
    }

    pub fn finish_normal(&mut self) {
        self.core.pending_keys.clear();
        self.core.insert_pending = None;
        self.core.label_jump = None;
        if self.core.cmdline.is_some() {
            self.cancel_cmdline();
        }
        if self.core.mode != Mode::Normal && self.core.insert.is_some() {
            let _ = self.exit_insert(false);
        }
        self.core.mode = Mode::Normal;
        self.core.ctrl_o = CtrlO::Off;
        if self.core.visual.is_some() {
            self.exit_visual();
        }
    }

    pub(crate) fn clamp_cursor(&mut self) {
        let cur = self.core.cursor();
        let lines = self.core.lines();
        let row = cur.row.min(lines.len().saturating_sub(1));
        let line = &lines[row];
        let insert_like = self.core.mode != Mode::Normal;
        let max_col = if insert_like || self.core.visual.is_some() {
            char_len(line)
        } else {
            last_col(line)
        };
        self.core
            .set_cursor(Pos::new(row, char_start(line, cur.col.min(max_col))));
    }

    pub(crate) fn move_command(&mut self, command: Command) -> VimResult {
        let CommandKind::Motion {
            motion: typed_id,
            ref arg,
        } = command.kind
        else {
            return Ok(());
        };
        let m_id = self.effective_motion(typed_id);
        if matches!(m_id, MotionId::Slash | MotionId::Question) && arg.is_none() {
            let kind = if m_id == MotionId::Slash {
                CmdlineType::SearchForward
            } else {
                CmdlineType::SearchBackward
            };
            self.open_cmdline(kind, None, command.count);
            return Ok(());
        }
        if Self::needs_jump_label(m_id, arg.as_deref()) {
            let chars = arg.clone().unwrap();
            return self.start_jump(&chars, crate::engine::LabelJumpResume::Motion(command));
        }
        if matches!(m_id, MotionId::Gn | MotionId::BigGn) {
            let _ = self.want_col();
            let selection =
                self.current_search(command.count.unwrap_or(1), m_id == MotionId::Gn, None)?;
            let Some((anchor, cursor)) = selection else {
                return Err(VimError::silent());
            };
            self.core.set_cursor(anchor);
            self.start_visual(crate::engine::VisualKind::Char, None)?;
            self.core.set_cursor(cursor);
            self.keep_want_col();
            let to_eol = self.core.window().want_col == WANT_EOL;
            let cursor = self.core.cursor();
            if let Some(v) = self.core.visual.as_mut() {
                v.cursor = cursor;
                v.to_eol = to_eol;
            }
            self.reveal_cursor("search");
            return Ok(());
        }
        let before = self.core.cursor();
        let want_before = if self.core.insert.is_some() {
            self.want_col()
        } else {
            0
        };
        if let Some(ins) = self.core.insert.as_mut()
            && matches!(
                m_id,
                MotionId::Simple(
                    crate::motions::MotionName::Zero | crate::motions::MotionName::Caret
                ) | MotionId::G0
                    | MotionId::GCaret
            )
        {
            ins.ins_at_eol = false;
        }
        let motion = self.eval_motion(m_id, command.count, arg.as_deref(), false)?;
        self.note_motion_shape(m_id, motion.as_ref());
        let Some(motion) = motion else {
            if matches!(
                m_id,
                MotionId::ScreenDollar
                    | MotionId::Simple(
                        crate::motions::MotionName::Dollar
                            | crate::motions::MotionName::GUnderscore
                    )
            ) {
                self.set_want_col(WANT_EOL);
            }
            if is_curswant_first(m_id) {
                self.sync_want_col();
            }
            return Err(VimError::silent());
        };
        if motion.failed {
            self.core.set_cursor(motion.pos);
            self.clamp_cursor();
            if is_curswant_first(m_id) {
                self.sync_want_col();
            } else if is_screen_line_move(m_id) {
                self.keep_want_col();
            }
            return Err(VimError::silent());
        }
        if is_jump_motion(m_id) {
            self.push_jump(None);
        }
        self.core.set_cursor(motion.pos);
        self.clamp_cursor();
        self.land_past_end(m_id, command.count, want_before);
        if is_failing_move(m_id) && before == self.core.cursor() && self.core.visual.is_none() {
            return Err(VimError::silent());
        }
        self.update_want_col(m_id, command.count);
        self.invalidate_virtcol_after_g_caret(&command);
        if command.keys.last().is_some_and(|k| k == "<Home>") {
            self.set_want_col(0);
        }
        self.reveal_cursor(motion_fold_open_reason(&command, m_id));
        Ok(())
    }

    fn land_past_end(&mut self, m_id: MotionId, count: Option<usize>, want_before: usize) {
        if self.core.insert.is_none()
            || self.core.ctrl_o != CtrlO::Running
            || self.core.visual.is_some()
        {
            return;
        }
        if !matches!(
            m_id,
            MotionId::Simple(MotionName::Dollar | MotionName::J | MotionName::K | MotionName::Bar)
        ) {
            return;
        }
        let cur = self.core.cursor();
        let line = &self.core.lines()[cur.row];
        let len = char_len(line);
        if len == 0 {
            return;
        }
        let want = match m_id {
            MotionId::Simple(MotionName::Dollar) => WANT_EOL,
            MotionId::Simple(MotionName::Bar) => count.unwrap_or(1).saturating_sub(1),
            _ => want_before,
        };
        if self.col_at_in(cur.row, line, want) >= len {
            self.core.set_cursor(Pos::new(cur.row, len));
        }
    }

    /// `g^` leaves the screen column of the cursor to be worked out again at the next redraw.
    pub(crate) fn invalidate_virtcol_after_g_caret(&mut self, command: &Command) {
        let keys = &command.keys;
        if keys.len() >= 2 && keys[keys.len() - 2] == "g" && keys[keys.len() - 1] == "^" {
            self.core.window_mut().virtcol = None;
        }
    }

    /// A move to the column `want` that falls short of it leaves the screen column of the cursor to be worked out
    /// again at the next redraw.
    fn invalidate_virtcol_if_short(&mut self, want: usize) {
        let cur = self.core.cursor();
        let tabstop = self.core.tabstop();
        let shown = view::display_column(&self.core.lines()[cur.row], cur.col, tabstop);
        if shown < want {
            self.core.window_mut().virtcol = None;
        }
    }

    pub(crate) fn update_want_col(&mut self, m_id: MotionId, count: Option<usize>) {
        use crate::motions::MotionName;
        if m_id == MotionId::Simple(MotionName::Bar) {
            self.set_want_col(count.unwrap_or(1).saturating_sub(1));
            if let Some(n) = count {
                self.invalidate_virtcol_if_short(n.saturating_sub(1));
            }
            if let Some(v) = self.core.visual.as_mut() {
                v.to_eol = false;
            }
        } else if matches!(
            m_id,
            MotionId::Simple(MotionName::Dollar) | MotionId::ScreenDollar
        ) {
            self.core.screen_end_want = None;
            self.set_want_col(WANT_EOL);
            if let Some(v) = self.core.visual.as_mut() {
                v.to_eol = true;
                v.eol_from = None;
            }
        } else if m_id == MotionId::Simple(MotionName::GDollar)
            && self.core.screen_end_want.is_some()
        {
            let want = self.core.screen_end_want.take().unwrap_or(0);
            self.set_want_col(want);
            if let Some(v) = self.core.visual.as_mut() {
                v.to_eol = false;
            }
        } else if !(matches!(
            m_id,
            MotionId::Simple(MotionName::J | MotionName::K)
                | MotionId::Gj
                | MotionId::Gk
                | MotionId::ScreenJ
                | MotionId::ScreenK
                | MotionId::Zj
                | MotionId::Zk
                | MotionId::BracketOpenZ
                | MotionId::BracketCloseZ
        ) || (matches!(m_id, MotionId::BigH | MotionId::BigM | MotionId::BigL)
            && !self.core.options.bool("startofline")))
        {
            self.sync_want_col();
            if let Some(v) = self.core.visual.as_mut() {
                v.to_eol = false;
            }
        } else {
            self.keep_want_col();
        }
    }
}

fn is_screen_line_move(m: MotionId) -> bool {
    matches!(
        m,
        MotionId::Gj
            | MotionId::Gk
            | MotionId::ScreenDollar
            | MotionId::ScreenJ
            | MotionId::ScreenK
    ) || m == MotionId::Simple(MotionName::GDollar)
}
