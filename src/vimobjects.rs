use crate::chars::prev_col;
use crate::pos::Pos;
use crate::regex::{PatternOptions, compile_vim_pattern};
use crate::utf8::{byte_to_char, char_at, char_len, char_to_byte, slice_from_char};
use crate::vimcursor::{
    ClosedFoldAt, bck_word_with_folds, bckend_word, cls, dec, decl, end_word_with_folds,
    find_sentence, fwd_word_with_folds, gchar, inc, incl, starts_paragraph,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ObjectMode {
    Char,
    Line,
    Block,
}

#[derive(Debug, Clone)]
pub struct ObjectVisual {
    pub anchor: Pos,
    pub mode: ObjectMode,
}

#[derive(Debug, Clone)]
pub struct ObjectResult {
    pub ok: bool,
    pub cursor: Pos,
    pub anchor: Option<Pos>,
    pub mode: Option<ObjectMode>,
    pub start: Option<Pos>,
    pub linewise: bool,
    pub inclusive: bool,
    pub keep_end: bool,
    pub jumps: Vec<Pos>,
}

pub fn is_vim_object_key(key: char) -> bool {
    matches!(
        key,
        'w' | 'W'
            | 's'
            | 'p'
            | 'b'
            | 'B'
            | '('
            | ')'
            | '{'
            | '}'
            | '['
            | ']'
            | '<'
            | '>'
            | 't'
            | '"'
            | '\''
            | '`'
    )
}

fn is_white(c: Option<char>) -> bool {
    matches!(c, Some(' ' | '\t'))
}

fn bracket_pair(open: char) -> (char, char) {
    match open {
        '(' => ('(', ')'),
        '{' => ('{', '}'),
        '[' => ('[', ']'),
        '<' => ('<', '>'),
        _ => unreachable!(),
    }
}

struct ObjectCursor<'a> {
    lines: &'a [String],
    cursor: Pos,
    visual: Option<ObjectVisual>,
    closed_fold_at: Option<ClosedFoldAt<'a>>,
    start: Option<Pos>,
    linewise: bool,
    inclusive: bool,
    keep_end: bool,
    jumps: Vec<Pos>,
    last: usize,
}

impl<'a> ObjectCursor<'a> {
    fn new(
        lines: &'a [String],
        cursor: Pos,
        visual: Option<ObjectVisual>,
        closed_fold_at: Option<ClosedFoldAt<'a>>,
    ) -> Self {
        Self {
            lines,
            cursor,
            visual,
            closed_fold_at,
            start: None,
            linewise: false,
            inclusive: false,
            keep_end: false,
            jumps: Vec::new(),
            last: lines.len().saturating_sub(1),
        }
    }

    fn line(&self, row: usize) -> &str {
        self.lines.get(row).map_or("", String::as_str)
    }

    fn ch(&self, p: Pos) -> Option<char> {
        gchar(self.lines, p)
    }

    fn cur_ch(&self) -> Option<char> {
        self.ch(self.cursor)
    }

    fn cls(&self, big: bool) -> u32 {
        cls(self.lines, self.cursor, big)
    }

    fn set_jump_mark(&mut self) {
        self.jumps.push(self.cursor);
    }

    fn one_left(&mut self) -> bool {
        if self.cursor.col == 0 {
            return false;
        }
        dec(self.lines, &mut self.cursor);
        true
    }

    fn is_white_line(&self, row: usize) -> bool {
        self.line(row).bytes().all(|b| b == b' ' || b == b'\t')
    }

    fn in_indent(&self, extra: usize) -> bool {
        let col = self
            .line(self.cursor.row)
            .chars()
            .take_while(|&c| c == ' ' || c == '\t')
            .count();
        col >= self.cursor.col + extra
    }

    fn find_sent(&mut self, forward: bool, count: usize) -> bool {
        let mut p = self.cursor;
        if !find_sentence(self.lines, &mut p, forward, count) {
            return false;
        }
        self.set_jump_mark();
        self.cursor = p;
        true
    }

    fn back_in_line(&mut self, big: bool) {
        let start = self.cls(big);
        while self.cursor.col > 0 {
            dec(self.lines, &mut self.cursor);
            if self.cls(big) != start {
                inc(self.lines, &mut self.cursor);
                break;
            }
        }
    }

    fn find_first_blank(&self, p: &mut Pos) {
        while decl(self.lines, p) != -1 {
            if !is_white(self.ch(*p)) {
                incl(self.lines, p);
                break;
            }
        }
    }

    fn find_sentence_forward(&mut self, mut count: usize, mut at_start: bool) {
        while count > 0 {
            count -= 1;
            self.find_sent(true, 1);
            if at_start {
                let mut cur = self.cursor;
                self.find_first_blank(&mut cur);
                self.cursor = cur;
            }
            if count == 0 || at_start {
                decl(self.lines, &mut self.cursor);
            }
            at_start = !at_start;
        }
    }

    fn word(&mut self, mut count: usize, include: bool, big: bool) -> bool {
        let mut start_pos = Pos::new(0, 0);
        let mut inclusive = true;
        let mut include_white = false;
        let is_initial = self.visual.as_ref().is_none_or(|v| self.cursor == v.anchor);
        if is_initial {
            self.back_in_line(big);
            start_pos = self.cursor;
            if (self.cls(big) == 0) == include {
                if !end_word_with_folds(
                    self.lines,
                    &mut self.cursor,
                    1,
                    big,
                    true,
                    true,
                    self.closed_fold_at,
                ) {
                    return false;
                }
            } else {
                fwd_word_with_folds(
                    self.lines,
                    &mut self.cursor,
                    1,
                    big,
                    true,
                    self.closed_fold_at,
                );
                if self.cursor.col == 0 {
                    decl(self.lines, &mut self.cursor);
                } else {
                    self.one_left();
                }
                if include {
                    include_white = true;
                }
            }
            if let Some(v) = self.visual.as_mut() {
                v.anchor = start_pos;
            } else {
                self.start = Some(start_pos);
                self.linewise = false;
            }
            count = count.saturating_sub(1);
        }
        while count > 0 {
            inclusive = true;
            if self.visual.as_ref().is_some_and(|v| self.cursor < v.anchor) {
                if decl(self.lines, &mut self.cursor) == -1 {
                    return false;
                }
                if include == (self.cls(big) != 0) {
                    if !bckend_word(self.lines, &mut self.cursor, 1, big, true) {
                        return false;
                    }
                    incl(self.lines, &mut self.cursor);
                } else if !bck_word_with_folds(
                    self.lines,
                    &mut self.cursor,
                    1,
                    big,
                    true,
                    self.closed_fold_at,
                ) {
                    return false;
                }
            } else {
                if incl(self.lines, &mut self.cursor) == -1 {
                    return false;
                }
                if include != (self.cls(big) == 0) {
                    if !fwd_word_with_folds(
                        self.lines,
                        &mut self.cursor,
                        1,
                        big,
                        true,
                        self.closed_fold_at,
                    ) && count > 1
                    {
                        return false;
                    }
                    if !self.one_left() {
                        inclusive = false;
                    }
                } else if !end_word_with_folds(
                    self.lines,
                    &mut self.cursor,
                    1,
                    big,
                    true,
                    true,
                    self.closed_fold_at,
                ) {
                    return false;
                }
            }
            count -= 1;
        }
        if include_white && (self.cls(big) != 0 || (self.cursor.col == 0 && !inclusive)) {
            let end = self.cursor;
            self.cursor = start_pos;
            if self.one_left() {
                self.back_in_line(big);
                if self.cls(big) == 0 && self.cursor.col > 0 {
                    if let Some(v) = self.visual.as_mut() {
                        v.anchor = self.cursor;
                    } else {
                        self.start = Some(self.cursor);
                    }
                }
            }
            self.cursor = end;
        }
        if let Some(v) = self.visual.as_mut() {
            if v.mode == ObjectMode::Line {
                v.mode = ObjectMode::Char;
            }
        } else {
            self.inclusive = inclusive;
        }
        true
    }

    fn sentence(&mut self, mut count: usize, include: bool) -> bool {
        let mut start_pos = self.cursor;
        let mut pos = start_pos;
        self.find_sent(true, 1);
        let mut extend = self.visual.as_ref().is_some_and(|v| start_pos != v.anchor);
        loop {
            if extend {
                let anchor = self.visual.as_ref().unwrap().anchor;
                if start_pos < anchor {
                    let mut at_start = true;
                    decl(self.lines, &mut pos);
                    while pos < self.cursor {
                        if !is_white(self.ch(pos)) {
                            at_start = false;
                            break;
                        }
                        incl(self.lines, &mut pos);
                    }
                    if !at_start {
                        self.find_sent(false, 1);
                        if self.cursor == start_pos {
                            at_start = true;
                        } else {
                            self.find_sent(true, 1);
                        }
                    }
                    if include {
                        count *= 2;
                    }
                    while count > 0 {
                        count -= 1;
                        if at_start {
                            let mut cur = self.cursor;
                            self.find_first_blank(&mut cur);
                            self.cursor = cur;
                        }
                        if !at_start || (!include && !is_white(self.cur_ch())) {
                            self.find_sent(false, 1);
                        }
                        at_start = !at_start;
                    }
                } else {
                    incl(self.lines, &mut pos);
                    let mut at_start = true;
                    if pos != self.cursor {
                        at_start = false;
                        while pos < self.cursor {
                            if !is_white(self.ch(pos)) {
                                at_start = true;
                                break;
                            }
                            incl(self.lines, &mut pos);
                        }
                        if at_start {
                            self.find_sent(false, 1);
                        } else {
                            self.cursor = start_pos;
                        }
                    }
                    if include {
                        count *= 2;
                    }
                    self.find_sentence_forward(count, at_start);
                }
                return true;
            }
            while is_white(self.ch(pos)) {
                incl(self.lines, &mut pos);
            }
            let start_blank = if pos == self.cursor {
                self.find_first_blank(&mut start_pos);
                true
            } else {
                self.find_sent(false, 1);
                start_pos = self.cursor;
                false
            };
            let n = if include {
                count * 2
            } else if start_blank {
                count.saturating_sub(1)
            } else {
                count
            };
            if n > 0 {
                self.find_sentence_forward(n, true);
            } else {
                decl(self.lines, &mut self.cursor);
            }
            if include {
                if start_blank {
                    let mut cur = self.cursor;
                    self.find_first_blank(&mut cur);
                    self.cursor = cur;
                    if is_white(self.cur_ch()) {
                        decl(self.lines, &mut self.cursor);
                    }
                } else if !is_white(self.cur_ch()) {
                    self.find_first_blank(&mut start_pos);
                }
            }
            if let Some(v) = self.visual.as_mut() {
                if start_pos == self.cursor {
                    extend = true;
                    continue;
                }
                v.anchor = start_pos;
                v.mode = ObjectMode::Char;
            } else {
                self.inclusive = incl(self.lines, &mut self.cursor) == -1;
                self.start = Some(start_pos);
                self.linewise = false;
            }
            return true;
        }
    }

    fn find_match(&self, open: char, find_open: bool, forward: bool) -> Option<Pos> {
        let (open_ch, close_ch) = bracket_pair(open);
        let (initc, findc) = if find_open {
            (close_ch, open_ch)
        } else {
            (open_ch, close_ch)
        };
        let init_b = initc as u8;
        let find_b = findc as u8;
        let backwards = find_open && !forward;
        let step: isize = if backwards { -1 } else { 1 };

        let mut depth = 0usize;
        let mut row = self.cursor.row as isize;
        while row >= 0 && (row as usize) <= self.last {
            let r = row as usize;
            let line = self.line(r);
            let bytes = line.as_bytes();
            if bytes.is_empty() {
                row += step;
                continue;
            }
            if backwards {
                let mut end_b = if r == self.cursor.row {
                    let start_b = crate::utf8::char_to_byte(line, self.cursor.col);
                    if start_b == 0 {
                        row += step;
                        continue;
                    }
                    start_b
                } else {
                    bytes.len()
                };
                while let Some(i) = bytes[..end_b]
                    .iter()
                    .rposition(|&b| b == init_b || b == find_b)
                {
                    let byte = bytes[i];
                    let mut bs = 0usize;
                    let mut back = i;
                    while back > 0 && bytes[back - 1] == b'\\' {
                        bs += 1;
                        back -= 1;
                    }
                    if bs.is_multiple_of(2) {
                        if byte == init_b {
                            depth += 1;
                        } else if depth == 0 {
                            return Some(Pos::new(r, crate::utf8::byte_to_char(line, i)));
                        } else {
                            depth -= 1;
                        }
                    }
                    end_b = i;
                }
            } else {
                let mut start_b = if r == self.cursor.row {
                    let cur_b = crate::utf8::char_to_byte(line, self.cursor.col);
                    if cur_b >= bytes.len() {
                        row += step;
                        continue;
                    }
                    cur_b + line[cur_b..].chars().next().map_or(1, char::len_utf8)
                } else {
                    0
                };
                while let Some(rel) = bytes[start_b..]
                    .iter()
                    .position(|&b| b == init_b || b == find_b)
                {
                    let i = start_b + rel;
                    let byte = bytes[i];
                    let mut bs = 0usize;
                    let mut back = i;
                    while back > 0 && bytes[back - 1] == b'\\' {
                        bs += 1;
                        back -= 1;
                    }
                    if bs.is_multiple_of(2) {
                        if byte == init_b {
                            depth += 1;
                        } else if depth == 0 {
                            return Some(Pos::new(r, crate::utf8::byte_to_char(line, i)));
                        } else {
                            depth -= 1;
                        }
                    }
                    start_b = i + 1;
                }
            }
            row += step;
        }
        None
    }

    fn block(&mut self, mut count: usize, include: bool, what: char) -> bool {
        let old_pos = self.cursor;
        let mut old_end = self.cursor;
        let mut old_start = old_end;
        let mut sol = false;

        let visual_state = self.visual.as_ref().map(|v| v.anchor);
        match visual_state {
            None => {
                self.set_jump_mark();
                if what == '{' {
                    while self.in_indent(1) {
                        if inc(self.lines, &mut self.cursor) != 0 {
                            break;
                        }
                    }
                }
                if self.cur_ch() == Some(what) {
                    self.cursor.col += 1;
                }
            }
            Some(anchor) if anchor == self.cursor => {
                self.set_jump_mark();
                if what == '{' {
                    while self.in_indent(1) {
                        if inc(self.lines, &mut self.cursor) != 0 {
                            break;
                        }
                    }
                }
                if self.cur_ch() == Some(what) {
                    self.cursor.col += 1;
                }
            }
            Some(anchor) if anchor < self.cursor => {
                old_start = anchor;
                self.cursor = anchor;
            }
            Some(anchor) => {
                old_end = anchor;
            }
        }

        let mut pos: Option<Pos> = None;
        let mut start_pos = Pos::new(0, 0);
        let first_back = self.find_match(what, true, false);
        let enclosed = first_back.is_some();
        let mut reuse_first = enclosed;
        while count > 0 {
            count -= 1;
            pos = if reuse_first {
                reuse_first = false;
                first_back
            } else {
                self.find_match(what, true, !enclosed)
            };
            let Some(p) = pos else {
                break;
            };
            self.cursor = p;
            start_pos = p;
        }
        let end_pos = pos.and_then(|_| self.find_match(what, false, false));
        let Some(mut end_pos) = end_pos else {
            self.cursor = old_pos;
            return false;
        };
        self.cursor = end_pos;
        if !include {
            loop {
                incl(self.lines, &mut start_pos);
                sol = self.cursor.col == 0;
                decl(self.lines, &mut self.cursor);
                while self.in_indent(1) {
                    sol = true;
                    if decl(self.lines, &mut self.cursor) != 0 {
                        break;
                    }
                }
                if start_pos == end_pos && self.visual.is_some() {
                    self.cursor = old_pos;
                    return false;
                }
                if start_pos >= old_start
                    && old_end >= self.cursor
                    && start_pos != self.cursor
                    && self.visual.is_some()
                {
                    self.cursor = old_start;
                    decl(self.lines, &mut self.cursor);
                    let Some(next_open) = self.find_match(what, true, false) else {
                        self.cursor = old_pos;
                        return false;
                    };
                    start_pos = next_open;
                    self.cursor = next_open;
                    let Some(next_close) = self.find_match(what, false, false) else {
                        self.cursor = old_pos;
                        return false;
                    };
                    end_pos = next_close;
                    self.cursor = end_pos;
                } else {
                    break;
                }
            }
        }
        if self.visual.is_some() {
            if sol && self.cur_ch().is_some() {
                inc(self.lines, &mut self.cursor);
            }
            if let Some(v) = self.visual.as_mut() {
                v.anchor = start_pos;
                v.mode = ObjectMode::Char;
            }
        } else {
            self.start = Some(start_pos);
            self.linewise = false;
            self.inclusive = false;
            if sol {
                incl(self.lines, &mut self.cursor);
            } else if self.cursor >= start_pos {
                self.inclusive = true;
            } else {
                self.cursor = start_pos;
            }
        }
        true
    }

    fn in_tag(&self, end: bool) -> bool {
        let line = self.line(self.cursor.row);
        let chars: Vec<char> = line.chars().collect();
        let mut p = self.cursor.col;
        while p > 0 {
            if chars.get(p).copied() == Some('<') {
                break;
            }
            p -= 1;
            if chars.get(p).copied() == Some('>') {
                break;
            }
        }
        if chars.get(p).copied() != Some('<') {
            return false;
        }
        let mut pos = Pos::new(self.cursor.row, p);
        p += 1;
        if end {
            return chars.get(p).copied() == Some('/');
        }
        if chars.get(p).copied() == Some('/') {
            return false;
        }
        let mut last = None;
        loop {
            if inc(self.lines, &mut pos) < 0 {
                return false;
            }
            let c = self.ch(pos);
            if c == Some('>') {
                break;
            }
            last = c;
        }
        last != Some('/')
    }

    fn search_pair(&mut self, start: &str, end: &str, forward: bool) -> bool {
        let mut offsets = Vec::with_capacity(self.lines.len());
        let mut text = String::new();
        for (i, line) in self.lines.iter().enumerate() {
            if i > 0 {
                text.push('\n');
            }
            offsets.push(text.len());
            text.push_str(line);
        }
        let to_pos = |byte_offset: usize| -> Pos {
            let row = offsets
                .partition_point(|&s| s <= byte_offset)
                .saturating_sub(1);
            let col = byte_to_char(&self.lines[row], byte_offset - offsets[row]);
            Pos::new(row, col)
        };
        let combined = format!("\\m\\({start}\\m\\)\\|\\({end}\\m\\)");
        let Ok(compiled) = compile_vim_pattern(
            &combined,
            PatternOptions {
                ignorecase: false,
                smartcase: false,
            },
        ) else {
            return false;
        };
        let Ok(sticky) = compiled.compile_sticky() else {
            return false;
        };

        // Precompute char boundary byte positions for stepping by 1 character
        let mut char_bytes: Vec<usize> = text.char_indices().map(|(i, _)| i).collect();
        char_bytes.push(text.len());
        let cur_byte =
            offsets[self.cursor.row] + char_to_byte(&self.lines[self.cursor.row], self.cursor.col);
        let mut pos_idx = char_bytes.partition_point(|&b| b < cur_byte) as isize;
        let step: isize = if forward { 1 } else { -1 };
        let max_idx = (char_bytes.len() - 1) as isize;

        let search = |from_idx: isize| -> Option<(isize, bool)> {
            let mut idx = from_idx + step;
            while idx >= 0 && idx < max_idx {
                let byte_pos = char_bytes[idx as usize];
                if let Some(m) = sticky.find_from(&text, byte_pos).next()
                    && m.start() == byte_pos
                {
                    let is_start = m.group(1).is_some();
                    return Some((idx, is_start));
                }
                idx += step;
            }
            None
        };

        let mut nest = 1i32;
        let mut first: Option<isize> = None;
        let mut previous: Option<isize> = None;
        loop {
            let Some((found_idx, is_start)) = search(pos_idx) else {
                return false;
            };
            if first == Some(found_idx) {
                return false;
            }
            pos_idx = found_idx;
            if first.is_none() {
                first = Some(pos_idx);
            }
            if previous == Some(pos_idx) {
                pos_idx += step;
            }
            previous = Some(pos_idx);
            if forward == is_start {
                nest += 1;
            } else {
                nest -= 1;
            }
            if nest == 0 {
                self.cursor = to_pos(char_bytes[pos_idx as usize]);
                return true;
            }
        }
    }

    fn tag(&mut self, count_arg: usize, include: bool) -> bool {
        let mut count = count_arg;
        let old_pos = self.cursor;
        let mut old_end = self.cursor;
        let mut old_start = old_end;
        let mut do_include = include;
        if self.visual.is_none() {
            decl(self.lines, &mut old_end);
        }
        let v_anchor = self.visual.as_ref().map(|v| v.anchor);
        match v_anchor {
            None => {
                self.set_jump_mark();
                while self.in_indent(1) {
                    if inc(self.lines, &mut self.cursor) != 0 {
                        break;
                    }
                }
                if self.in_tag(false) {
                    while self.cur_ch() != Some('>') {
                        if inc(self.lines, &mut self.cursor) < 0 {
                            break;
                        }
                    }
                } else if self.in_tag(true) {
                    while self.cur_ch() != Some('<') {
                        if dec(self.lines, &mut self.cursor) < 0 {
                            break;
                        }
                    }
                    dec(self.lines, &mut self.cursor);
                    old_end = self.cursor;
                }
            }
            Some(anchor) if anchor == self.cursor => {
                self.set_jump_mark();
                while self.in_indent(1) {
                    if inc(self.lines, &mut self.cursor) != 0 {
                        break;
                    }
                }
                if self.in_tag(false) {
                    while self.cur_ch() != Some('>') {
                        if inc(self.lines, &mut self.cursor) < 0 {
                            break;
                        }
                    }
                } else if self.in_tag(true) {
                    while self.cur_ch() != Some('<') {
                        if dec(self.lines, &mut self.cursor) < 0 {
                            break;
                        }
                    }
                    dec(self.lines, &mut self.cursor);
                    old_end = self.cursor;
                }
            }
            Some(anchor) if anchor < self.cursor => {
                old_start = anchor;
                self.cursor = anchor;
            }
            Some(anchor) => {
                old_end = anchor;
            }
        }
        loop {
            for _ in 0..count {
                if !self.search_pair(
                    "<[^ \t>/!]\\+\\%(\\_s\\_[^>]\\{-}[^/]>\\|$\\|\\_s\\=>\\)",
                    "</[^>]*>",
                    false,
                ) {
                    self.cursor = old_pos;
                    return false;
                }
            }
            let mut start_pos = self.cursor;
            inc(self.lines, &mut self.cursor);
            let rest = slice_from_char(self.line(self.cursor.row), self.cursor.col);
            let name_end = rest
                .char_indices()
                .find(|&(_, c)| c == '>' || c == ' ' || c == '\t')
                .map_or(rest.len(), |(i, _)| i);
            if name_end == 0 {
                self.cursor = old_pos;
                return false;
            }
            let name = rest[..name_end].to_owned();
            let start_tag = format!("<{name}\\>\\%(\\_s\\_[^>]\\{{-}}\\_[^/]>\\|\\_s\\?>\\)\\c");
            let end_tag = format!("</{name}>\\c");
            if !self.search_pair(&start_tag, &end_tag, true) || self.cursor < old_end {
                count = 1;
                self.cursor = start_pos;
                continue;
            }
            let mut inclusive = true;
            if do_include {
                while self.cur_ch() != Some('>') {
                    if inc(self.lines, &mut self.cursor) < 0 {
                        break;
                    }
                }
            } else {
                let c = self.cur_ch();
                if c == Some('<') && self.visual.is_none() && self.cursor.col == 0 {
                    inclusive = false;
                } else if c == Some('<') {
                    dec(self.lines, &mut self.cursor);
                }
            }
            let end_pos = self.cursor;
            if !do_include {
                let mut in_quotes = false;
                self.cursor = start_pos;
                while inc(self.lines, &mut self.cursor) >= 0 {
                    let c = self.cur_ch();
                    if c == Some('>') && !in_quotes {
                        inc(self.lines, &mut self.cursor);
                        start_pos = self.cursor;
                        break;
                    } else if matches!(c, Some('"' | '\'')) {
                        in_quotes = !in_quotes;
                    }
                }
                self.cursor = end_pos;
                if self.visual.is_some() && start_pos == old_start && end_pos == old_end {
                    do_include = true;
                    self.cursor = old_start;
                    count = count_arg;
                    continue;
                }
            }
            if let Some(v) = self.visual.as_mut() {
                if end_pos < start_pos {
                    self.cursor = start_pos;
                }
                v.anchor = start_pos;
                v.mode = ObjectMode::Char;
            } else {
                self.start = Some(start_pos);
                self.linewise = false;
                if end_pos < start_pos {
                    self.cursor = start_pos;
                    self.inclusive = false;
                } else {
                    self.inclusive = inclusive;
                }
            }
            self.keep_end = true;
            return true;
        }
    }

    fn paragraph(&mut self, count: usize, include: bool) -> bool {
        let mut start_row = self.cursor.row;
        let mut extend = self
            .visual
            .as_ref()
            .is_some_and(|v| start_row != v.anchor.row);
        loop {
            if extend {
                let anchor_row = self.visual.as_ref().unwrap().anchor.row;
                let mut ok = true;
                let dir: isize = if start_row < anchor_row { -1 } else { 1 };
                let edge = if dir < 0 { 0 } else { self.last };
                for _ in 0..count {
                    if start_row == edge {
                        ok = false;
                        break;
                    }
                    let mut previous_white: Option<bool> = None;
                    for _ in 0..2 {
                        start_row = (start_row as isize + dir) as usize;
                        let white = self.is_white_line(start_row);
                        if previous_white == Some(white) {
                            start_row = (start_row as isize - dir) as usize;
                            break;
                        }
                        loop {
                            if start_row == edge {
                                break;
                            }
                            let next_row = (start_row as isize + dir) as usize;
                            let para_row = if dir > 0 { start_row + 1 } else { start_row };
                            if white != self.is_white_line(next_row)
                                || (!white && starts_paragraph(self.lines, para_row, None, false))
                            {
                                break;
                            }
                            start_row = next_row;
                        }
                        if !include || start_row == edge {
                            break;
                        }
                        previous_white = Some(white);
                    }
                }
                self.cursor = Pos::new(start_row, 0);
                return ok;
            }
            let white_in_front = self.is_white_line(start_row);
            while start_row > 0 {
                if white_in_front {
                    if !self.is_white_line(start_row - 1) {
                        break;
                    }
                } else if self.is_white_line(start_row - 1)
                    || starts_paragraph(self.lines, start_row, None, false)
                {
                    break;
                }
                start_row -= 1;
            }
            let mut end_row = start_row as isize;
            while (end_row as usize) <= self.last && self.is_white_line(end_row as usize) {
                end_row += 1;
            }
            end_row -= 1;
            let mut i = count as isize;
            if !include && white_in_front {
                i -= 1;
            }
            while i > 0 {
                i -= 1;
                if end_row == self.last as isize {
                    return false;
                }
                let do_white = !include && self.is_white_line((end_row + 1) as usize);
                if include || !do_white {
                    end_row += 1;
                    while (end_row as usize) < self.last
                        && !self.is_white_line((end_row + 1) as usize)
                        && !starts_paragraph(self.lines, (end_row + 1) as usize, None, false)
                    {
                        end_row += 1;
                    }
                }
                if i == 0 && white_in_front && include {
                    break;
                }
                if include || do_white {
                    while (end_row as usize) < self.last
                        && self.is_white_line((end_row + 1) as usize)
                    {
                        end_row += 1;
                    }
                }
            }
            let end_row = end_row as usize;
            if !white_in_front && !self.is_white_line(end_row) && include {
                while start_row > 0 && self.is_white_line(start_row - 1) {
                    start_row -= 1;
                }
            }
            if let Some(v) = self.visual.as_mut() {
                if v.mode == ObjectMode::Line && start_row == self.cursor.row {
                    extend = true;
                    continue;
                }
                if v.anchor.row != start_row {
                    v.anchor = Pos::new(start_row, 0);
                }
                v.mode = ObjectMode::Line;
            } else {
                self.start = Some(Pos::new(start_row, 0));
                self.linewise = true;
            }
            self.cursor = Pos::new(end_row, 0);
            return true;
        }
    }

    fn quote(&mut self, count: usize, include: bool, q: char) -> bool {
        let chars: Vec<char> = self.line(self.cursor.row).chars().collect();
        let at = |i: usize| chars.get(i).copied();
        let next = |mut col: usize, escape: bool| -> Option<usize> {
            loop {
                let c = at(col)?;
                if escape && c == '\\' {
                    col += 1;
                    at(col)?;
                } else if c == q {
                    return Some(col);
                }
                col += 1;
            }
        };
        let previous = |mut col: usize, escape: bool| -> usize {
            while col > 0 {
                col -= 1;
                let mut n = 0;
                if escape {
                    while col > n && at(col - n - 1) == Some('\\') {
                        n += 1;
                    }
                }
                if n % 2 == 1 {
                    col -= n;
                } else if at(col) == Some(q) {
                    break;
                }
            }
            col
        };

        let mut col_end: usize;
        let mut col_start = self.cursor.col;
        let mut inclusive = false;
        let mut vis_empty = true;
        let mut vis_before = false;
        let mut inside_quotes = false;
        let mut selected_quote = false;

        if let Some(v) = self.visual.as_ref() {
            if v.anchor.row != self.cursor.row {
                return false;
            }
            vis_before = v.anchor < self.cursor;
            vis_empty = v.anchor == self.cursor;
        }
        if let Some(v) = self.visual.as_ref()
            && !vis_empty
        {
            let (mut i, scan_end) = if vis_before {
                inside_quotes = v.anchor.col > 0
                    && at(v.anchor.col - 1) == Some(q)
                    && at(self.cursor.col).is_some()
                    && at(self.cursor.col + 1) == Some(q);
                (v.anchor.col, self.cursor.col)
            } else {
                inside_quotes = self.cursor.col > 0
                    && at(self.cursor.col - 1) == Some(q)
                    && at(v.anchor.col).is_some()
                    && at(v.anchor.col + 1) == Some(q);
                (self.cursor.col, v.anchor.col)
            };
            while i <= scan_end {
                let Some(c) = at(i) else {
                    break;
                };
                i += 1;
                if c == q {
                    selected_quote = true;
                    break;
                }
            }
        }
        if !vis_empty && at(col_start) == Some(q) {
            if vis_before {
                let Some(ns) = next(col_start + 1, false) else {
                    return false;
                };
                col_start = ns;
                if let Some(ne) = next(col_start + 1, true) {
                    col_end = ne;
                } else {
                    col_end = col_start;
                    col_start = self.cursor.col;
                }
            } else {
                col_end = previous(col_start, false);
                if at(col_end) != Some(q) {
                    return false;
                }
                col_start = previous(col_end, true);
                if at(col_start) != Some(q) {
                    col_start = col_end;
                    col_end = self.cursor.col;
                }
            }
        } else if at(col_start) == Some(q) || !vis_empty {
            let first = if vis_empty {
                col_start
            } else if vis_before {
                match next(col_start, false) {
                    Some(f) => f,
                    None => return false,
                }
            } else {
                previous(col_start, false)
            };
            col_start = 0;
            loop {
                let Some(ns) = next(col_start, false) else {
                    return false;
                };
                if ns > first {
                    return false;
                }
                col_start = ns;
                let Some(ne) = next(col_start + 1, true) else {
                    return false;
                };
                col_end = ne;
                if col_start <= first && first <= col_end {
                    break;
                }
                col_start = col_end + 1;
            }
        } else {
            col_start = previous(col_start, true);
            if at(col_start) != Some(q) {
                let Some(ns) = next(col_start, false) else {
                    return false;
                };
                col_start = ns;
            }
            let Some(ne) = next(col_start + 1, true) else {
                return false;
            };
            col_end = ne;
        }

        if include {
            if is_white(at(col_end + 1)) {
                while is_white(at(col_end + 1)) {
                    col_end += 1;
                }
            } else {
                while col_start > 0 && is_white(at(col_start - 1)) {
                    col_start -= 1;
                }
            }
        }
        if !include && count < 2 && (vis_empty || !inside_quotes) {
            col_start += 1;
        }
        self.cursor.col = col_start;
        if let Some(v) = self.visual.as_mut() {
            if vis_empty
                || (vis_before
                    && !selected_quote
                    && (inside_quotes
                        || (at(v.anchor.col) != Some(q)
                            && (v.anchor.col == 0 || at(v.anchor.col - 1) != Some(q)))))
            {
                v.anchor = self.cursor;
            }
        } else {
            self.start = Some(self.cursor);
            self.linewise = false;
        }
        self.cursor.col = col_end;
        if (include || count > 1 || (!vis_empty && inside_quotes))
            && inc(self.lines, &mut self.cursor) == 2
        {
            inclusive = true;
        }
        if let Some(v) = self.visual.as_mut() {
            if vis_empty || vis_before {
                dec(self.lines, &mut self.cursor);
            } else {
                if inside_quotes
                    || (!selected_quote
                        && at(v.anchor.col) != Some(q)
                        && (at(v.anchor.col).is_none() || at(v.anchor.col + 1) != Some(q)))
                {
                    dec(self.lines, &mut self.cursor);
                    v.anchor = self.cursor;
                }
                self.cursor.col = col_start;
            }
            if v.mode == ObjectMode::Line {
                v.mode = ObjectMode::Char;
            }
        } else {
            self.inclusive = inclusive;
        }
        true
    }

    fn off_line_end(&mut self) {
        if self.visual.is_none() && self.cursor.col > 0 && self.cur_ch().is_none() {
            self.cursor.col = prev_col(&self.lines[self.cursor.row], self.cursor.col);
        }
    }
}

/// Runs Vim's text object `key` at `cursor`, as `nv_object()` in Vim's `src/normal.c` does.
pub fn vim_object(
    lines: &[String],
    key: char,
    inner: bool,
    count: usize,
    cursor: Pos,
    visual: Option<ObjectVisual>,
) -> ObjectResult {
    vim_object_with_folds(lines, key, inner, count, cursor, visual, None)
}

/// Runs Vim's text object `key` at `cursor`, treating closed folds as single lines for word objects.
pub fn vim_object_with_folds(
    lines: &[String],
    key: char,
    inner: bool,
    count: usize,
    cursor: Pos,
    visual: Option<ObjectVisual>,
    closed_fold_at: Option<ClosedFoldAt<'_>>,
) -> ObjectResult {
    let mut o = ObjectCursor::new(lines, cursor, visual, closed_fold_at);
    let include = !inner;
    let ok = match key {
        'w' | 'W' => o.word(count, include, key == 'W'),
        'b' | '(' | ')' => o.block(count, include, '('),
        'B' | '{' | '}' => o.block(count, include, '{'),
        '[' | ']' => o.block(count, include, '['),
        '<' | '>' => o.block(count, include, '<'),
        't' => o.tag(count, include),
        'p' => o.paragraph(count, include),
        's' => o.sentence(count, include),
        '"' | '\'' | '`' => o.quote(count, include, key),
        _ => false,
    };
    o.off_line_end();
    let _ = (char_at, char_len);
    let (anchor, mode, start) = if let Some(v) = o.visual {
        (Some(v.anchor), Some(v.mode), None)
    } else if ok {
        (None, None, o.start)
    } else {
        (None, None, None)
    };
    ObjectResult {
        ok,
        cursor: o.cursor,
        anchor,
        mode,
        start,
        linewise: o.linewise,
        inclusive: o.inclusive,
        keep_end: o.keep_end,
        jumps: o.jumps,
    }
}
