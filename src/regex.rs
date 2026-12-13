use std::cell::{OnceCell, RefCell};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fmt::{self, Write as _};
use std::ops::Range;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, LazyLock, Mutex, OnceLock, PoisonError};

use crate::chars::{ClassRun, char_class, char_width, class_runs, is_lower_code, is_upper_code};
use crate::equivalence::equivalents;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VimRegexError(pub String);

impl fmt::Display for VimRegexError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for VimRegexError {}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct PatternOptions {
    pub ignorecase: bool,
    pub smartcase: bool,
}

/// A position as pattern items compare it: its line from 1, and its column from 0 in characters, bytes and cells.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PatternPosition {
    pub line: usize,
    pub column: usize,
    pub byte_column: usize,
    pub virtual_column: usize,
}

/// The area that \%V matches in.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum VisualArea {
    Char {
        start: PatternPosition,
        end: PatternPosition,
    },
    Line {
        start: PatternPosition,
        end: PatternPosition,
    },
    /// The screen columns the block covers; `last_column` is `None` after `$`.
    Block {
        start: PatternPosition,
        end: PatternPosition,
        first_column: usize,
        last_column: Option<usize>,
    },
}

/// Where the cursor, the marks and the Visual area are. Without them \%#, \%'m, \%.l and \%V never match.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EditorPositions {
    pub cursor: PatternPosition,
    pub marks: BTreeMap<char, PatternPosition>,
    pub visual: Option<VisualArea>,
}

/// What a pattern can depend on besides its own text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PatternContext {
    /// The last substitute string, which `~` matches. Without one, `~` fails with E33 as in Vim.
    pub previous_replacement: Option<String>,
    /// The text searched ends with a newline after its last line, so \%$ matches before that newline.
    pub final_newline: bool,
    /// 'tabstop', for the screen columns \%23v counts.
    pub tabstop: usize,
    pub editor: Option<EditorPositions>,
}

impl Default for PatternContext {
    fn default() -> Self {
        Self {
            previous_replacement: None,
            final_newline: false,
            tabstop: 8,
            editor: None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Mode {
    VeryMagic,
    Magic,
    Nomagic,
    VeryNomagic,
}

impl Mode {
    fn from_letter(ch: char) -> Option<Self> {
        Some(match ch {
            'v' => Self::VeryMagic,
            'm' => Self::Magic,
            'M' => Self::Nomagic,
            'V' => Self::VeryNomagic,
            _ => return None,
        })
    }

    fn plain_specials(self) -> &'static str {
        match self {
            Self::VeryMagic => "()|+?={@%<>&*.[~^$",
            Self::Magic => "*.[~^$",
            Self::Nomagic => "^$",
            Self::VeryNomagic => "",
        }
    }

    fn escaped_specials(self) -> &'static str {
        match self {
            Self::VeryMagic => "",
            Self::Magic => "()|+?={@%<>&",
            Self::Nomagic => "()|+?={@%<>&*.[~",
            Self::VeryNomagic => "()|+?={@%<>&*.[~^$",
        }
    }
}

const LINE_START: &str = r"(?<![^\n])";
const LINE_END: &str = r"(?![^\n])";
const BUFFER_START: &str = r"(?<![\s\S])";
const BUFFER_END: &str = r"(?![\s\S])";
const BUFFER_END_BEFORE_FINAL_NEWLINE: &str = r"(?=\n(?![\s\S]))";
const ANY_IN_LINE: &str = r"[^\n]";
const ANY: &str = r"[\s\S]";
const NEWLINE: &str = r"\n";
const NEVER: &str = "(?!)";
const ASCII_WORD_START: &str = r"(?-u:\b{start})";
const ASCII_WORD_END: &str = r"(?-u:\b{end})";

const NON_ASCII: &str = r"\u{80}-\u{10ffff}";
const WIDE: &str = r"\u{800}-\u{10ffff}";
const ASTRAL: &str = r"\u{10000}-\u{10ffff}";

const JS_SYNTAX_CHARS: &str = "\\^$.*+?()[]{}|/";
const JS_CLASS_SYNTAX_CHARS: &str = "\\^$.*+?()[]{}|/-";
const FAST_CLASS_SYNTAX_CHARS: &str = "\\^$.*+?()[]{}|/-&~#";

/// The characters a backslash escapes in a collection.
const COLLECTION_ESCAPES: &str = "]^-n\\rtebdoxuU";

const MAX_CODE_POINT: u32 = 0x10_ffff;

#[derive(Debug, Clone, Copy)]
struct CodeRange {
    first: u32,
    last: u32,
}

fn push_range(ranges: &mut Vec<CodeRange>, first: u32, last: u32) {
    match ranges.last_mut() {
        Some(previous) if previous.last + 1 == first => previous.last = last,
        _ => ranges.push(CodeRange { first, last }),
    }
}

/// The characters of each word class: those \< and \> take as one word when they are together.
static WORD_CLASSES: LazyLock<Vec<Vec<CodeRange>>> = LazyLock::new(|| {
    let latin1 = (1..=0xffu32).map(|code| ClassRun {
        first: code,
        last: code,
        class: char_class(char::from_u32(code).unwrap_or('\0')),
    });
    let mut classes: Vec<(u32, Vec<CodeRange>)> = Vec::new();
    for run in latin1.chain(class_runs()) {
        if run.class < 2 {
            continue;
        }
        let at = classes
            .iter()
            .position(|(class, _)| *class == run.class)
            .unwrap_or_else(|| {
                classes.push((run.class, Vec::new()));
                classes.len() - 1
            });
        push_range(&mut classes[at].1, run.first, run.last);
    }
    classes.into_iter().map(|(_, ranges)| ranges).collect()
});

/// \k: every character of a word class.
static KEYWORD: LazyLock<Vec<CodeRange>> = LazyLock::new(|| {
    let mut ranges: Vec<CodeRange> = WORD_CLASSES.iter().flatten().copied().collect();
    ranges.sort_by_key(|range| range.first);
    ranges
});

fn ranges_where(test: impl Fn(u32) -> bool) -> Vec<CodeRange> {
    let mut ranges = Vec::new();
    for code in 1..=MAX_CODE_POINT {
        if test(code) {
            push_range(&mut ranges, code, code);
        }
    }
    ranges
}

fn code_escape(code: u32) -> String {
    format!("\\u{{{code:x}}}")
}

/// The ranges as a class body, left without the surrogates a pattern cannot name.
fn ranges_body(ranges: &[CodeRange]) -> String {
    let mut body = String::new();
    for range in ranges {
        let parts = [
            (range.first, range.last.min(0xd7ff)),
            (range.first.max(0xe000), range.last),
        ];
        for (first, last) in parts {
            if first > last {
                continue;
            }
            body.push_str(&code_escape(first));
            if first != last {
                body.push('-');
                body.push_str(&code_escape(last));
            }
        }
    }
    body
}

fn without_digits(ranges: &[CodeRange]) -> Vec<CodeRange> {
    let mut parts = Vec::new();
    for range in ranges {
        if range.first < 0x30 {
            parts.push(CodeRange {
                first: range.first,
                last: range.last.min(0x2f),
            });
        }
        if range.last > 0x39 {
            parts.push(CodeRange {
                first: range.first.max(0x3a),
                last: range.last,
            });
        }
    }
    parts
}

const PRINTABLE: [CodeRange; 11] = {
    const fn range(first: u32, last: u32) -> CodeRange {
        CodeRange { first, last }
    }
    [
        range(0x20, 0x7e),
        range(0xa0, 0x70e),
        range(0x710, 0x180a),
        range(0x180f, 0x200a),
        range(0x2010, 0x2029),
        range(0x202f, 0x205f),
        range(0x2070, 0xd7ff),
        range(0xe000, 0xfefe),
        range(0xff00, 0xfff8),
        range(0xfffc, 0xfffd),
        range(0x10000, MAX_CODE_POINT),
    ]
};

const IDENT_BODY: &str = r"0-9A-Z_a-z\u{b5}\u{c0}-\u{ff}";
const FNAME_BODY: &str = r"#-%+-9=A-Z_a-z~\u{a0}-\u{10ffff}";
static KEYWORD_BODY: LazyLock<String> = LazyLock::new(|| ranges_body(&KEYWORD));
static PRINTABLE_BODY: LazyLock<String> = LazyLock::new(|| ranges_body(&PRINTABLE));
static LOWER_BODY: LazyLock<String> = LazyLock::new(|| ranges_body(&ranges_where(is_lower_code)));
static UPPER_BODY: LazyLock<String> = LazyLock::new(|| ranges_body(&ranges_where(is_upper_code)));
static KEYWORD_WITHOUT_DIGITS_BODY: LazyLock<String> =
    LazyLock::new(|| ranges_body(&without_digits(&KEYWORD)));
static PRINTABLE_WITHOUT_DIGITS_BODY: LazyLock<String> =
    LazyLock::new(|| ranges_body(&without_digits(&PRINTABLE)));

/// The members of a class, in the syntax of both backends, and whether \c leaves them case-sensitive.
#[derive(Debug, Clone)]
struct ClassBody {
    js: String,
    fast: String,
    case_sensitive: bool,
}

impl ClassBody {
    fn shared(body: &str, case_sensitive: bool) -> Self {
        Self {
            js: body.to_owned(),
            fast: body.to_owned(),
            case_sensitive,
        }
    }
}

fn class_body(letter: char) -> Option<ClassBody> {
    let (body, case_sensitive) = match letter {
        's' => (" \\t", false),
        'd' => ("0-9", false),
        'w' => ("0-9A-Za-z_", false),
        'a' => ("A-Za-z", false),
        'l' => ("a-z", true),
        'u' => ("A-Z", true),
        'x' => ("0-9A-Fa-f", false),
        'o' => ("0-7", false),
        'h' => ("A-Za-z_", false),
        'k' => (KEYWORD_BODY.as_str(), false),
        'i' => (IDENT_BODY, false),
        'f' => (FNAME_BODY, false),
        'p' => (PRINTABLE_BODY.as_str(), false),
        _ => return None,
    };
    Some(ClassBody::shared(body, case_sensitive))
}

fn class_body_without_digits(letter: char) -> Option<&'static str> {
    Some(match letter {
        'K' => KEYWORD_WITHOUT_DIGITS_BODY.as_str(),
        'I' => r"A-Z_a-z\u{b5}\u{c0}-\u{ff}",
        'F' => r"#-%+-/=A-Z_a-z~\u{a0}-\u{10ffff}",
        'P' => PRINTABLE_WITHOUT_DIGITS_BODY.as_str(),
        _ => return None,
    })
}

fn posix_body(name: &str) -> Option<ClassBody> {
    let (body, case_sensitive) = match name {
        "alnum" => ("0-9A-Za-z", false),
        "alpha" => ("A-Za-z", false),
        "blank" => (" \\t", false),
        "cntrl" => (r"\x00-\x09\x0b-\x1f\x7f", false),
        "digit" => ("0-9", false),
        "graph" => ("!-~", false),
        "lower" => (LOWER_BODY.as_str(), true),
        "print" => (PRINTABLE_BODY.as_str(), false),
        "punct" => (r"!-\/:-@\[-`\{-~", false),
        "space" => (r"\t\x0b-\x0d ", false),
        "upper" => (UPPER_BODY.as_str(), true),
        "xdigit" => ("0-9A-Fa-f", false),
        "return" => (r"\r", false),
        "tab" => (r"\t", false),
        "escape" => (r"\x1b", false),
        "backspace" => (r"\x08", false),
        "ident" => (IDENT_BODY, false),
        "keyword" => (KEYWORD_BODY.as_str(), false),
        "fname" => (FNAME_BODY, false),
        _ => return None,
    };
    Some(ClassBody::shared(body, case_sensitive))
}

static WORD_CLASS_BODIES: LazyLock<Vec<String>> = LazyLock::new(|| {
    WORD_CLASSES
        .iter()
        .map(|ranges| ranges_body(ranges))
        .collect()
});

static WORD_START: LazyLock<String> = LazyLock::new(|| {
    let alternatives: Vec<String> = WORD_CLASS_BODIES
        .iter()
        .map(|body| format!("(?=[{body}])(?<![{body}])"))
        .collect();
    format!(
        "(?-i:(?=[{}])(?:{}))",
        KEYWORD_BODY.as_str(),
        alternatives.join("|")
    )
});

static WORD_END: LazyLock<String> = LazyLock::new(|| {
    let alternatives: Vec<String> = WORD_CLASS_BODIES
        .iter()
        .map(|body| format!("(?<=[{body}])(?![{body}])"))
        .collect();
    format!(
        "(?-i:(?<=[{}])(?:{}))",
        KEYWORD_BODY.as_str(),
        alternatives.join("|")
    )
});

fn named_char(ch: char) -> Option<&'static str> {
    Some(match ch {
        'n' => NEWLINE,
        't' => r"\t",
        'e' => r"\x1b",
        'r' => r"\r",
        'b' => r"\x08",
        _ => return None,
    })
}

fn backslash_char(ch: char) -> char {
    match ch {
        'e' => '\x1b',
        't' => '\t',
        'r' => '\r',
        'b' => '\x08',
        other => other,
    }
}

/// Pattern text in the syntax of the ECMAScript backend, and of the linear-time backend when it has an equivalent.
/// The linear-time text of a word boundary is exact only for ASCII text, where Vim's word characters are the ones the
/// regex crate calls ASCII word characters; `needs_ascii_text` tells such text from the rest.
#[derive(Debug, Clone)]
struct Src {
    js: String,
    fast: Option<String>,
}

impl Src {
    fn both(source: impl Into<String>) -> Self {
        let source = source.into();
        Self {
            js: source.clone(),
            fast: Some(source),
        }
    }

    fn js_only(source: impl Into<String>) -> Self {
        Self {
            js: source.into(),
            fast: None,
        }
    }

    fn never() -> Self {
        Self::js_only(NEVER)
    }

    fn repeated(&self, quantifier: &str) -> Self {
        Self {
            js: format!("(?:{}){quantifier}", self.js),
            fast: self
                .fast
                .as_ref()
                .map(|fast| format!("(?:{fast}){quantifier}")),
        }
    }
}

fn needs_ascii_text(fast: &str) -> bool {
    fast.contains(ASCII_WORD_START) || fast.contains(ASCII_WORD_END)
}

fn is_control(ch: char) -> bool {
    ch < ' ' || ch == '\x7f'
}

fn literal_src(ch: char) -> Src {
    if is_control(ch) {
        return Src::both(code_escape(ch as u32));
    }
    let js = if JS_SYNTAX_CHARS.contains(ch) {
        format!("\\{ch}")
    } else {
        ch.to_string()
    };
    Src {
        js,
        fast: Some(regex::escape(ch.encode_utf8(&mut [0; 4]))),
    }
}

fn literal_string_src(text: &str) -> Src {
    let mut js = String::new();
    let mut fast = Some(String::new());
    for ch in text.chars() {
        let part = literal_src(ch);
        js.push_str(&part.js);
        if let (Some(all), Some(piece)) = (fast.as_mut(), part.fast) {
            all.push_str(&piece);
        } else {
            fast = None;
        }
    }
    Src { js, fast }
}

fn class_char_js(ch: char) -> String {
    if is_control(ch) {
        code_escape(ch as u32)
    } else if JS_CLASS_SYNTAX_CHARS.contains(ch) {
        format!("\\{ch}")
    } else {
        ch.to_string()
    }
}

fn class_char_fast(ch: char) -> String {
    if is_control(ch) {
        code_escape(ch as u32)
    } else if FAST_CLASS_SYNTAX_CHARS.contains(ch) {
        format!("\\{ch}")
    } else {
        ch.to_string()
    }
}

/// The text between the brackets of a class, in the syntax of both backends.
#[derive(Debug, Clone, Default)]
struct ClassText {
    js: String,
    fast: String,
}

impl ClassText {
    fn push_char(&mut self, ch: char) {
        self.js.push_str(&class_char_js(ch));
        self.fast.push_str(&class_char_fast(ch));
    }

    fn push_range(&mut self, first: char, last: char) {
        self.push_char(first);
        self.js.push('-');
        self.fast.push('-');
        self.push_char(last);
    }

    fn push_body(&mut self, body: &ClassBody) {
        self.js.push_str(&body.js);
        self.fast.push_str(&body.fast);
    }

    fn is_empty(&self) -> bool {
        self.js.is_empty()
    }
}

fn collection_src(
    plain: &ClassText,
    sensitive: &ClassText,
    negated: bool,
    includes_newline: bool,
) -> Src {
    let newline = if includes_newline { NEWLINE } else { "" };
    let excluded_newline = if includes_newline { "" } else { NEWLINE };
    if sensitive.is_empty() {
        if negated && plain.is_empty() && includes_newline {
            return Src {
                js: "[^]".to_owned(),
                fast: Some("(?s:.)".to_owned()),
            };
        }
        if !negated && plain.is_empty() && !includes_newline {
            return Src::js_only("[]");
        }
        let (open, tail) = if negated {
            ("[^", excluded_newline)
        } else {
            ("[", newline)
        };
        return Src {
            js: format!("{open}{}{tail}]", plain.js),
            fast: Some(format!("{open}{}{tail}]", plain.fast)),
        };
    }
    let sensitive_js = format!("(?-i:[{}])", sensitive.js);
    let sensitive_fast = format!("(?-i:[{}])", sensitive.fast);
    if negated {
        return Src::js_only(format!(
            "(?:(?!{sensitive_js})[^{}{excluded_newline}])",
            plain.js
        ));
    }
    if plain.is_empty() && !includes_newline {
        return Src {
            js: sensitive_js,
            fast: Some(sensitive_fast),
        };
    }
    Src {
        js: format!("(?:{sensitive_js}|[{}{newline}])", plain.js),
        fast: Some(format!("(?:{sensitive_fast}|[{}{newline}])", plain.fast)),
    }
}

fn is_uppercase(ch: char) -> bool {
    let mut lower = ch.to_lowercase();
    !(lower.next() == Some(ch) && lower.next().is_none())
}

fn single_lowercase(ch: char) -> Option<char> {
    let mut lower = ch.to_lowercase();
    match (lower.next(), lower.next()) {
        (Some(only), None) => Some(only),
        _ => None,
    }
}

fn character_class_src(letter: char, includes_newline: bool) -> Option<Src> {
    if let Some(body) = class_body_without_digits(letter) {
        let text = ClassText {
            js: body.to_owned(),
            fast: body.to_owned(),
        };
        return Some(collection_src(
            &text,
            &ClassText::default(),
            false,
            includes_newline,
        ));
    }
    let body = class_body(single_lowercase(letter)?)?;
    let text = ClassText {
        js: body.js,
        fast: body.fast,
    };
    let src = collection_src(
        &text,
        &ClassText::default(),
        is_uppercase(letter),
        includes_newline,
    );
    if body.case_sensitive {
        Some(Src {
            js: format!("(?-i:{})", src.js),
            fast: src.fast.map(|fast| format!("(?-i:{fast})")),
        })
    } else {
        Some(src)
    }
}

/// \%23l, \%<5l and \%>9l as zero-width assertions over the whole buffer joined with newlines.
fn line_assertion(comparison: &str, n: i64) -> String {
    let before = r"(?<![\s\S])(?:[^\n]*\n)";
    let rest = r"[\s\S]*";
    match comparison {
        ">" => format!("(?<={before}{{{}}}{rest})", n.max(0)),
        "<" if n <= 1 => NEVER.to_owned(),
        "<" => format!("(?<!{before}{{{}}}{rest})", n - 1),
        _ if n < 1 => NEVER.to_owned(),
        _ => format!("(?<={before}{{{}}}[^\\n]*)", n - 1),
    }
}

/// Whether the position is at, before or after `at`.
fn position_compare(comparison: &str, at: &PatternPosition) -> String {
    let column = at.column as i64;
    let at_least = |column: i64| {
        if column <= 0 {
            String::new()
        } else {
            format!("(?<=[^\\n]{{{column}}})")
        }
    };
    let at_most = |column: i64| format!("(?<![^\\n]{{{}}})", column + 1);
    let same_line = line_assertion("", at.line as i64);
    match comparison {
        "<" => format!(
            "(?:{}|{same_line}{})",
            line_assertion("<", at.line as i64),
            at_most(column - 1)
        ),
        ">" => format!(
            "(?:{}|{same_line}{})",
            line_assertion(">", at.line as i64),
            at_least(column + 1)
        ),
        _ => format!("{same_line}{}{}", at_least(column), at_most(column)),
    }
}

fn strip_markers(source: &str) -> String {
    let mut out = String::with_capacity(source.len());
    let mut rest = source;
    while let Some(at) = rest.find("(?<z") {
        let marker = &rest[at..];
        let kind_ok = matches!(marker.as_bytes().get(4), Some(b's' | b'e'));
        let digits = marker.get(5..).map_or(0, |tail| {
            tail.bytes().take_while(u8::is_ascii_digit).count()
        });
        if kind_ok && digits > 0 && marker[5 + digits..].starts_with(">)") {
            out.push_str(&rest[..at]);
            rest = &marker[5 + digits + 2..];
        } else {
            out.push_str(&rest[..at + 4]);
            rest = &rest[at + 4..];
        }
    }
    out.push_str(rest);
    out
}

fn strip_named_groups(source: &str) -> String {
    let mut out = String::with_capacity(source.len());
    let mut rest = source;
    while let Some(at) = rest.find("(?<v") {
        let tail = &rest[at + 4..];
        let digits = tail.bytes().take_while(u8::is_ascii_digit).count();
        if digits > 0 && tail[digits..].starts_with('>') {
            out.push_str(&rest[..at]);
            out.push_str("(?:");
            rest = &tail[digits + 1..];
        } else {
            out.push_str(&rest[..at + 4]);
            rest = tail;
        }
    }
    out.push_str(rest);
    out
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct ByteBounds {
    non_ascii: usize,
    wide: usize,
    astral: usize,
}

fn byte_bounds_of(text: &str) -> ByteBounds {
    if text.is_ascii() {
        return ByteBounds::default();
    }
    let mut bounds = ByteBounds::default();
    for line in text.split('\n') {
        let mut here = ByteBounds::default();
        for ch in line.chars() {
            let code = ch as u32;
            if code < 0x80 {
                continue;
            }
            here.non_ascii += 1;
            if code >= 0x800 {
                here.wide += 1;
            }
            if code >= 0x1_0000 {
                here.astral += 1;
            }
        }
        bounds.non_ascii = bounds.non_ascii.max(here.non_ascii);
        bounds.wide = bounds.wide.max(here.wide);
        bounds.astral = bounds.astral.max(here.astral);
    }
    bounds
}

#[derive(Debug)]
struct SpecialChars {
    narrow: String,
    by_width: BTreeMap<usize, String>,
}

#[derive(Debug, Clone, Copy)]
enum WidthToken {
    Narrow(usize),
    Tab,
    Wide(usize),
}

/// What the translation of some items needs to know about the text it runs over: how many characters of each UTF-8
/// length a line holds, and the line prefixes that hold a tab or a character not one cell wide.
#[derive(Debug)]
struct TextFacts<'t> {
    text: &'t str,
    tabstop: usize,
    bounds: OnceCell<ByteBounds>,
    special: OnceCell<SpecialChars>,
    prefixes: RefCell<HashMap<i64, String>>,
}

impl<'t> TextFacts<'t> {
    fn new(text: &'t str, tabstop: usize) -> Self {
        Self {
            text,
            tabstop,
            bounds: OnceCell::new(),
            special: OnceCell::new(),
            prefixes: RefCell::new(HashMap::new()),
        }
    }

    fn bounds(&self) -> ByteBounds {
        *self.bounds.get_or_init(|| byte_bounds_of(self.text))
    }

    fn special(&self) -> &SpecialChars {
        self.special.get_or_init(|| {
            let mut by_width: BTreeMap<usize, BTreeSet<char>> = BTreeMap::new();
            let distinct: BTreeSet<char> = self
                .text
                .chars()
                .filter(|ch| !matches!(ch, ' '..='~' | '\t' | '\n'))
                .collect();
            for ch in distinct {
                let width = char_width(ch, 0, self.tabstop);
                if width != 1 {
                    by_width.entry(width).or_default().insert(ch);
                }
            }
            let classes: BTreeMap<usize, String> = by_width
                .into_iter()
                .map(|(width, chars)| (width, chars.into_iter().map(class_char_js).collect()))
                .collect();
            let all: String = classes.values().map(String::as_str).collect();
            SpecialChars {
                narrow: format!("[^\\n\\t{all}]"),
                by_width: classes,
            }
        })
    }

    /// A lookbehind body that matches from the start of a line to any position at most `width` cells into it.
    fn prefix_no_wider_than(&self, width: i64) -> String {
        if width < 0 {
            return NEVER.to_owned();
        }
        if let Some(known) = self.prefixes.borrow().get(&width) {
            return known.clone();
        }
        let special = self.special();
        let mut shapes: Vec<String> = Vec::new();
        for line in self.text.split('\n') {
            if line.bytes().all(|byte| (0x20..=0x7e).contains(&byte)) {
                continue;
            }
            let mut tokens: Vec<WidthToken> = Vec::new();
            let mut cells = 0usize;
            let mut has_special = false;
            for ch in line.chars() {
                cells += char_width(ch, cells, self.tabstop);
                if cells as i64 > width {
                    break;
                }
                let char_cells = char_width(ch, 0, self.tabstop);
                if ch == '\t' || char_cells != 1 {
                    tokens.push(if ch == '\t' {
                        WidthToken::Tab
                    } else {
                        WidthToken::Wide(char_cells)
                    });
                    has_special = true;
                } else if let Some(WidthToken::Narrow(count)) = tokens.last_mut() {
                    *count += 1;
                } else {
                    tokens.push(WidthToken::Narrow(1));
                }
            }
            if has_special {
                let shape = render_prefixes(&tokens, special);
                if !shapes.contains(&shape) {
                    shapes.push(shape);
                }
            }
        }
        let mut alternatives = String::new();
        for shape in &shapes {
            alternatives.push('|');
            alternatives.push_str(shape);
        }
        let source = format!(
            "(?<![^\\n])(?:{}{{0,{width}}}{alternatives})",
            special.narrow
        );
        self.prefixes.borrow_mut().insert(width, source.clone());
        source
    }
}

/// A pattern for every prefix of the characters `tokens` stands for.
fn render_prefixes(tokens: &[WidthToken], special: &SpecialChars) -> String {
    let narrow = &special.narrow;
    let mut source = String::new();
    for token in tokens.iter().rev() {
        source = match token {
            WidthToken::Narrow(count) => {
                let shorter = if *count > 1 {
                    format!("|{narrow}{{1,{}}}", count - 1)
                } else {
                    String::new()
                };
                format!("(?:{narrow}{{{count}}}{source}{shorter})?")
            }
            WidthToken::Tab => format!("(?:\\t{source})?"),
            WidthToken::Wide(width) => {
                let class = special.by_width.get(width).map_or("", String::as_str);
                format!("(?:[{class}]{source})?")
            }
        };
    }
    source
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ItemRole {
    Atom,
    ZeroWidth,
    Marker,
    Barrier,
    Multi,
}

#[derive(Debug, Clone)]
struct Item {
    role: ItemRole,
    src: Src,
    /// Whether the text it matches can hold a line break.
    newline: bool,
    /// The capture groups it opens.
    groups: Vec<usize>,
    /// The groups its backreferences name.
    refs: Vec<usize>,
    /// Whether it holds named groups the translation adds for its own use.
    helpers: bool,
    /// How a marker was typed, for messages.
    typed: Option<&'static str>,
}

impl Item {
    fn new(role: ItemRole, src: Src, newline: bool) -> Self {
        Self {
            role,
            src,
            newline,
            groups: Vec::new(),
            refs: Vec::new(),
            helpers: false,
            typed: None,
        }
    }
}

type Concat = Vec<Item>;
type Branch = Vec<Concat>;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FrameKind {
    Root,
    Capture,
    NonCapture,
    Optional,
}

#[derive(Debug)]
struct Frame {
    kind: FrameKind,
    opened_by: String,
    branches: Vec<Branch>,
    group: usize,
}

impl Frame {
    fn new(kind: FrameKind, opened_by: String, group: usize) -> Self {
        Self {
            kind,
            opened_by,
            branches: vec![vec![Vec::new()]],
            group,
        }
    }
}

#[derive(Debug, Clone, Copy)]
struct Token {
    ch: char,
    magic: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CaseOverride {
    Ignore,
    Match,
}

#[derive(Debug)]
struct Translation {
    src: Src,
    has_uppercase: bool,
    case_override: Option<CaseOverride>,
    capture_count: usize,
    helpers: bool,
    text_dependent: bool,
}

enum CollectionElement {
    Char { ch: char, typed: bool, next: usize },
    Body { body: ClassBody, next: usize },
    Newline { next: usize },
    Dash { next: usize },
}

struct ParsedCollection {
    src: Src,
    next: usize,
    has_uppercase: bool,
    includes_newline: bool,
}

fn error(message: impl Into<String>) -> VimRegexError {
    VimRegexError(message.into())
}

fn invalid_search_string(pattern: &str) -> VimRegexError {
    error(format!("E383: Invalid search string: {pattern}"))
}

fn misplaced(ch: char) -> VimRegexError {
    error(format!("E866: (NFA regexp) Misplaced {ch}"))
}

fn one_of(ch: Option<char>, chars: &str) -> bool {
    ch.is_some_and(|ch| chars.contains(ch))
}

/// A number after \%d and the like, and how many digits it took.
fn read_number(kind: char, text: &[char]) -> Option<(u32, usize)> {
    if kind == 'o' {
        let mut code = 0u32;
        let mut length = 0;
        while length < 3 && code < 0o40 {
            let Some(digit) = text.get(length).and_then(|ch| ch.to_digit(8)) else {
                break;
            };
            code = code * 8 + digit;
            length += 1;
        }
        return (length > 0).then_some((code, length));
    }
    let (radix, max) = match kind {
        'd' => (10, usize::MAX),
        'x' => (16, 2),
        'u' => (16, 4),
        _ => (16, 8),
    };
    let digits: String = text
        .iter()
        .take(max)
        .take_while(|ch| ch.is_digit(radix))
        .collect();
    if digits.is_empty() {
        return None;
    }
    let code = u64::from_str_radix(&digits, radix).unwrap_or(u64::MAX);
    Some((u32::try_from(code).unwrap_or(u32::MAX), digits.len()))
}

fn posix_name_at(text: &[char], pos: usize) -> Option<(String, usize)> {
    if text.get(pos) != Some(&'[') || text.get(pos + 1) != Some(&':') {
        return None;
    }
    let name: String = text[pos + 2..]
        .iter()
        .take_while(|ch| ch.is_ascii_lowercase())
        .collect();
    let end = pos + 2 + name.len();
    (!name.is_empty() && text.get(end) == Some(&':') && text.get(end + 1) == Some(&']'))
        .then_some((name, end + 2))
}

/// The `[=x=]` or `[.x.]` at `pos`: its delimiter, its character and the index after it.
fn equivalence_at(text: &[char], pos: usize) -> Option<(char, char, usize)> {
    if text.get(pos) != Some(&'[') {
        return None;
    }
    let delimiter = *text.get(pos + 1).filter(|ch| matches!(ch, '=' | '.'))?;
    let ch = *text.get(pos + 2).filter(|ch| **ch != ']')?;
    (text.get(pos + 3) == Some(&delimiter) && text.get(pos + 4) == Some(&']')).then_some((
        delimiter,
        ch,
        pos + 5,
    ))
}

/// The index after a `[:alpha:]`, `[=a=]` or `[.a.]` at `pos`, or None when there is none.
fn bracket_item_end(text: &[char], pos: usize) -> Option<usize> {
    if let Some((name, end)) = posix_name_at(text, pos)
        && posix_body(&name).is_some()
    {
        return Some(end);
    }
    equivalence_at(text, pos).map(|(_, _, end)| end)
}

fn join_items(items: &[Item]) -> Src {
    let mut js = String::new();
    let mut fast = Some(String::new());
    for item in items {
        js.push_str(&item.src.js);
        if let (Some(all), Some(piece)) = (fast.as_mut(), item.src.fast.as_deref()) {
            all.push_str(piece);
        } else {
            fast = None;
        }
    }
    Src { js, fast }
}

fn concat_lookaheads(concats: &[Concat]) -> String {
    let mut lookaheads = String::new();
    for concat in concats {
        lookaheads.push_str("(?=");
        lookaheads.push_str(&strip_markers(&join_items(concat).js));
        lookaheads.push(')');
    }
    lookaheads
}

fn render_branch(branch: &Branch) -> Src {
    let (last, leading) = branch.split_last().expect("a branch holds a concat");
    let joined = join_items(last);
    Src {
        js: concat_lookaheads(leading) + &joined.js,
        fast: if leading.is_empty() {
            joined.fast
        } else {
            None
        },
    }
}

fn join_branches(branches: &[Src]) -> Src {
    let js = branches
        .iter()
        .map(|branch| branch.js.as_str())
        .collect::<Vec<_>>()
        .join("|");
    let fast = branches
        .iter()
        .map(|branch| branch.fast.as_deref())
        .collect::<Option<Vec<_>>>()
        .map(|parts| parts.join("|"));
    Src { js, fast }
}

fn combine(role: ItemRole, src: Src, items: &[&Item]) -> Item {
    Item {
        role,
        src,
        newline: items.iter().any(|item| item.newline),
        groups: items
            .iter()
            .flat_map(|item| item.groups.iter().copied())
            .collect(),
        refs: items
            .iter()
            .flat_map(|item| item.refs.iter().copied())
            .collect(),
        helpers: items.iter().any(|item| item.helpers),
        typed: None,
    }
}

struct PatternTranslator<'a> {
    text: &'a str,
    pattern: &'a [char],
    context: &'a PatternContext,
    groups_in_pattern: usize,
    facts: &'a TextFacts<'a>,
    pos: usize,
    mode: Mode,
    frames: Vec<Frame>,
    saw_ignore_case: bool,
    saw_match_case: bool,
    has_uppercase: bool,
    capture_count: usize,
    closed_groups: BTreeSet<usize>,
    helper_count: usize,
    starts: Vec<String>,
    ends: Vec<String>,
    text_dependent: bool,
    at_start: bool,
    prev_at_start: bool,
    prev: Option<Token>,
    prev_prev: Option<Token>,
}

impl<'a> PatternTranslator<'a> {
    fn new(
        text: &'a str,
        pattern: &'a [char],
        context: &'a PatternContext,
        groups_in_pattern: usize,
        facts: &'a TextFacts<'a>,
    ) -> Self {
        Self {
            text,
            pattern,
            context,
            groups_in_pattern,
            facts,
            pos: 0,
            mode: Mode::Magic,
            frames: vec![Frame::new(FrameKind::Root, String::new(), 0)],
            saw_ignore_case: false,
            saw_match_case: false,
            has_uppercase: false,
            capture_count: 0,
            closed_groups: BTreeSet::new(),
            helper_count: 0,
            starts: Vec::new(),
            ends: Vec::new(),
            text_dependent: false,
            at_start: true,
            prev_at_start: false,
            prev: None,
            prev_prev: None,
        }
    }

    fn translate(mut self) -> Result<Translation, VimRegexError> {
        while self.pos < self.pattern.len() {
            self.step()?;
        }
        let unclosed = self.frame();
        match unclosed.kind {
            FrameKind::Capture => {
                return Err(error(format!("E54: Unmatched {}", unclosed.opened_by)));
            }
            FrameKind::NonCapture => {
                return Err(error(format!("E53: Unmatched {}", unclosed.opened_by)));
            }
            FrameKind::Optional => {
                return Err(error(format!(
                    "E69: Missing ] after {}",
                    unclosed.opened_by
                )));
            }
            FrameKind::Root => {}
        }
        let rendered: Vec<Src> = unclosed.branches.iter().map(render_branch).collect();
        let src = join_branches(&rendered);
        let case_override = if self.saw_ignore_case {
            Some(CaseOverride::Ignore)
        } else if self.saw_match_case {
            Some(CaseOverride::Match)
        } else {
            None
        };
        Ok(Translation {
            helpers: self.helper_count > 0 || !self.starts.is_empty() || !self.ends.is_empty(),
            has_uppercase: self.has_uppercase,
            case_override,
            capture_count: self.capture_count,
            text_dependent: self.text_dependent,
            src,
        })
    }

    fn at(&self, index: usize) -> Option<char> {
        self.pattern.get(index).copied()
    }

    fn rest(&self, index: usize) -> &'a [char] {
        self.pattern.get(index..).unwrap_or(&[])
    }

    fn frame(&self) -> &Frame {
        self.frames.last().expect("the root frame stays")
    }

    fn frame_mut(&mut self) -> &mut Frame {
        self.frames.last_mut().expect("the root frame stays")
    }

    fn branch_mut(&mut self) -> &mut Branch {
        self.frame_mut()
            .branches
            .last_mut()
            .expect("a frame holds a branch")
    }

    fn concat(&self) -> &Concat {
        self.frame()
            .branches
            .last()
            .and_then(|branch| branch.last())
            .expect("a branch holds a concat")
    }

    fn concat_mut(&mut self) -> &mut Concat {
        self.branch_mut()
            .last_mut()
            .expect("a branch holds a concat")
    }

    fn consume(&mut self, token: Token, escaped: bool) {
        self.prev_at_start = if escaped { false } else { self.at_start };
        self.at_start = false;
        self.prev_prev = self.prev;
        self.prev = Some(token);
    }

    fn prev_is(&self, ch: char) -> bool {
        self.prev.is_some_and(|token| token.magic && token.ch == ch)
    }

    fn step(&mut self) -> Result<(), VimRegexError> {
        let ch = self.pattern[self.pos];
        if self.frame().kind == FrameKind::Optional
            && (ch == ']' || (ch == '\\' && self.at(self.pos + 1) == Some(']')))
        {
            self.pos += if ch == ']' { 1 } else { 2 };
            self.consume(
                Token {
                    ch: ']',
                    magic: false,
                },
                false,
            );
            return self.close_optional();
        }
        if ch != '\\' {
            self.pos += 1;
            if self.mode.plain_specials().contains(ch) {
                return self.special(ch, false);
            }
            if is_uppercase(ch) {
                self.has_uppercase = true;
            }
            self.consume(Token { ch, magic: false }, false);
            self.add_atom(literal_src(ch), false);
            return Ok(());
        }
        if self.pos + 1 >= self.pattern.len() {
            self.pos += 1;
            self.consume(
                Token {
                    ch: '\\',
                    magic: false,
                },
                false,
            );
            self.add_atom(literal_src('\\'), false);
            return Ok(());
        }
        let next = self.pattern[self.pos + 1];
        self.pos += 2;
        if next == '*' {
            return self.star(true);
        }
        if next.is_ascii_alphanumeric() || next == '_' {
            return self.escape(next);
        }
        if self.mode.escaped_specials().contains(next) {
            return self.special(next, true);
        }
        self.consume(
            Token {
                ch: next,
                magic: false,
            },
            true,
        );
        self.add_atom(literal_src(next), false);
        Ok(())
    }

    fn special(&mut self, ch: char, escaped: bool) -> Result<(), VimRegexError> {
        let raw = if escaped {
            format!("\\{ch}")
        } else {
            ch.to_string()
        };
        match ch {
            '*' => return self.star(escaped),
            '^' => {
                self.caret(escaped);
                return Ok(());
            }
            '$' => {
                self.dollar(escaped);
                return Ok(());
            }
            _ => {}
        }
        let at_start_before = if escaped {
            self.at_start
        } else {
            self.prev_at_start
        };
        self.consume(Token { ch, magic: true }, escaped);
        match ch {
            '(' => self.open_group(FrameKind::Capture, raw),
            ')' => self.close_group(&raw),
            '|' => {
                if self.frame().kind == FrameKind::Optional {
                    return Err(misplaced(ch));
                }
                self.frame_mut().branches.push(vec![Vec::new()]);
                Ok(())
            }
            '&' => {
                if self.frame().kind == FrameKind::Optional {
                    return Err(misplaced(ch));
                }
                self.branch_mut().push(Vec::new());
                Ok(())
            }
            '+' => self.quantify(ch, "+", true),
            '=' | '?' => self.quantify(ch, "?", false),
            '{' => self.brace(&raw),
            '@' => self.lookaround(),
            '%' => self.percent(&raw, at_start_before),
            '<' => {
                self.add_zero_width(Src {
                    js: WORD_START.clone(),
                    fast: Some(ASCII_WORD_START.to_owned()),
                });
                Ok(())
            }
            '>' => {
                self.add_zero_width(Src {
                    js: WORD_END.clone(),
                    fast: Some(ASCII_WORD_END.to_owned()),
                });
                Ok(())
            }
            '.' => {
                self.add_atom(Src::both(ANY_IN_LINE), false);
                Ok(())
            }
            '[' => self.collection(false),
            '~' => self.tilde(),
            _ => Err(invalid_search_string(self.text)),
        }
    }

    /// Whether \* repeats, by the rules of Vim's `peekchr()`, or is a literal star.
    fn star(&mut self, escaped: bool) -> Result<(), VimRegexError> {
        let magic_mode = matches!(self.mode, Mode::Magic | Mode::VeryMagic);
        let at_start = if escaped { false } else { self.at_start };
        let prev_at_start = if escaped {
            self.at_start
        } else {
            self.prev_at_start
        };
        let repeats = magic_mode
            && !at_start
            && !(prev_at_start && self.prev_is('^'))
            && (escaped || !(self.prev_is('(') || self.prev_is('&') || self.prev_is('|')));
        let magic = if escaped { !repeats } else { repeats };
        self.consume(Token { ch: '*', magic }, escaped);
        if !magic {
            self.add_atom(literal_src('*'), false);
            return Ok(());
        }
        self.quantify('*', "*", true)
    }

    fn caret(&mut self, escaped: bool) {
        let after_percent_paren = self.prev.is_some_and(|token| token.ch == '(')
            && self
                .prev_prev
                .is_some_and(|token| token.magic && token.ch == '%');
        let anchors = escaped
            || self.mode == Mode::VeryMagic
            || self.at_start
            || self.prev_is('(')
            || self.prev_is('|')
            || self.prev_is('&')
            || self.prev_is('n')
            || after_percent_paren;
        self.consume(
            Token {
                ch: '^',
                magic: anchors,
            },
            escaped,
        );
        if !anchors {
            self.add_atom(literal_src('^'), false);
            return;
        }
        if !escaped {
            self.prev_at_start = true;
        }
        self.add_zero_width(Src {
            js: LINE_START.to_owned(),
            fast: Some("(?m:^)".to_owned()),
        });
    }

    fn dollar(&mut self, escaped: bool) {
        let anchors = escaped || self.mode == Mode::VeryMagic || self.at_end_of_line_position();
        self.consume(
            Token {
                ch: '$',
                magic: anchors,
            },
            escaped,
        );
        if !anchors {
            self.add_atom(literal_src('$'), false);
            return;
        }
        self.add_zero_width(Src {
            js: LINE_END.to_owned(),
            fast: Some("(?m:$)".to_owned()),
        });
    }

    fn escape(&mut self, ch: char) -> Result<(), VimRegexError> {
        if let Some(n) = ch.to_digit(10).filter(|n| *n >= 1) {
            return self.backreference(n as usize, ch);
        }
        if "cCvmMVZ".contains(ch) {
            self.barrier(ch);
            return Ok(());
        }
        self.consume(Token { ch, magic: true }, true);
        if let Some(named) = named_char(ch) {
            self.add_atom(Src::both(named), ch == 'n');
            return Ok(());
        }
        if let Some(class) = character_class_src(ch, false) {
            self.add_atom(class, false);
            return Ok(());
        }
        match ch {
            'z' => self.z_item(),
            '_' => self.underscore_item(),
            _ => {
                self.add_atom(literal_src(ch), false);
                Ok(())
            }
        }
    }

    /// \c, \v and the like, which end the piece before them as Vim's `skipchr_keepstart()` does.
    fn barrier(&mut self, ch: char) {
        if self.frame().kind == FrameKind::Optional {
            self.add_atom(literal_src(ch), false);
            return;
        }
        match ch {
            'c' => self.saw_ignore_case = true,
            'C' => self.saw_match_case = true,
            'Z' => {}
            _ => {
                if let Some(mode) = Mode::from_letter(ch) {
                    self.mode = mode;
                }
            }
        }
        self.prev_at_start = false;
        self.concat_mut()
            .push(Item::new(ItemRole::Barrier, Src::both(""), false));
    }

    fn backreference(&mut self, n: usize, digit: char) -> Result<(), VimRegexError> {
        self.consume(
            Token {
                ch: digit,
                magic: true,
            },
            true,
        );
        let later_lookbehind = self
            .rest(self.pos)
            .windows(3)
            .any(|window| window[0] == '@' && window[1] == '<' && matches!(window[2], '=' | '!'));
        if !(self.closed_groups.contains(&n) || later_lookbehind) {
            return Err(error("E65: Illegal back reference"));
        }
        let js = if n <= self.groups_in_pattern {
            format!("\\k<v{n}>")
        } else {
            "(?:)".to_owned()
        };
        let mut item = Item::new(ItemRole::Atom, Src::js_only(js), true);
        item.refs.push(n);
        self.concat_mut().push(item);
        Ok(())
    }

    fn z_item(&mut self) -> Result<(), VimRegexError> {
        let ch = self.at(self.pos);
        self.pos += 1;
        match ch {
            Some(kind @ ('s' | 'e')) => {
                let names = if kind == 's' {
                    &mut self.starts
                } else {
                    &mut self.ends
                };
                let name = format!("z{kind}{}", names.len() + 1);
                names.push(name.clone());
                let mut item = Item::new(
                    ItemRole::Marker,
                    Src::js_only(format!("(?<{name}>)")),
                    false,
                );
                item.helpers = true;
                item.typed = Some(if kind == 's' { "\\zs" } else { "\\ze" });
                self.concat_mut().push(item);
                Ok(())
            }
            Some('(') => Err(error("E66: \\z( not allowed here")),
            Some('1'..='9') => Err(error("E67: \\z1 - \\z9 not allowed here")),
            other => Err(error(format!(
                "E867: (NFA regexp) Unknown operator '\\z{}",
                other.map_or_else(String::new, |ch| format!("{ch}'"))
            ))),
        }
    }

    fn underscore_item(&mut self) -> Result<(), VimRegexError> {
        let ch = self.at(self.pos);
        self.pos += 1;
        if let Some(ch) = ch {
            self.prev = Some(Token { ch, magic: false });
        }
        match ch {
            Some('^') => self.add_zero_width(Src {
                js: LINE_START.to_owned(),
                fast: Some("(?m:^)".to_owned()),
            }),
            Some('$') => self.add_zero_width(Src {
                js: LINE_END.to_owned(),
                fast: Some("(?m:$)".to_owned()),
            }),
            Some('.') => self.add_atom(Src::both(ANY), true),
            Some('[') => return self.collection(true),
            None => {
                return Err(error("E865: (NFA) Regexp end encountered prematurely"));
            }
            Some(ch) => {
                let Some(class) = character_class_src(ch, true) else {
                    return Err(error(format!(
                        "E877: (NFA regexp) Invalid character class: {}",
                        ch as u32
                    )));
                };
                self.add_atom(class, true);
            }
        }
        Ok(())
    }

    fn tilde(&mut self) -> Result<(), VimRegexError> {
        let Some(replacement) = self.context.previous_replacement.as_deref() else {
            return Err(error("E33: No previous substitute regular expression"));
        };
        let literal = literal_string_src(replacement);
        self.add_atom(
            Src {
                js: format!("(?:{})", literal.js),
                fast: literal.fast.map(|fast| format!("(?:{fast})")),
            },
            replacement.contains('\n'),
        );
        Ok(())
    }

    fn percent(&mut self, raw: &str, at_start_before: bool) -> Result<(), VimRegexError> {
        let backslashed = self.at(self.pos) == Some('\\') && self.pos + 1 < self.pattern.len();
        if backslashed {
            self.pos += 1;
        }
        let ch = self.at(self.pos);
        let rest = self.rest(self.pos + 1);
        if ch == Some('(') {
            self.pos += 1;
            self.prev_prev = Some(Token {
                ch: '%',
                magic: true,
            });
            self.prev = Some(Token {
                ch: '(',
                magic: backslashed,
            });
            return self.open_group(FrameKind::NonCapture, format!("{raw}("));
        }
        if let Some(ch) = ch {
            self.prev = Some(Token { ch, magic: false });
        }
        match ch {
            Some('^') => {
                self.pos += 1;
                self.add_zero_width(Src {
                    js: BUFFER_START.to_owned(),
                    fast: Some(r"\A".to_owned()),
                });
                return Ok(());
            }
            Some('$') => {
                self.pos += 1;
                self.add_zero_width(if self.context.final_newline {
                    Src::js_only(BUFFER_END_BEFORE_FINAL_NEWLINE)
                } else {
                    Src {
                        js: BUFFER_END.to_owned(),
                        fast: Some(r"\z".to_owned()),
                    }
                });
                return Ok(());
            }
            Some('C') => {
                self.pos += 1;
                self.add_zero_width(Src::both(""));
                return Ok(());
            }
            Some('#') if rest.first() == Some(&'=') && one_of(rest.get(1).copied(), "012") => {
                if self.pos != 2 {
                    return Err(error(format!(
                        "E1281: Atom '\\%#={}' must be at the start of the pattern",
                        rest[1]
                    )));
                }
                self.pos += 3;
                self.barrier('Z');
                return Ok(());
            }
            Some(kind @ ('#' | 'V')) => {
                self.pos += 1;
                let context = self.context;
                let Some(editor) = context.editor.as_ref() else {
                    self.add_zero_width(Src::never());
                    return Ok(());
                };
                let source = if kind == '#' {
                    position_compare("", &editor.cursor)
                } else {
                    match editor.visual.as_ref() {
                        Some(area) => self.in_visual_area(area),
                        None => NEVER.to_owned(),
                    }
                };
                self.add_zero_width(Src::js_only(source));
                return Ok(());
            }
            Some('[') => {
                self.pos += 1;
                self.frames
                    .push(Frame::new(FrameKind::Optional, format!("{raw}["), 0));
                return Ok(());
            }
            Some(kind @ ('d' | 'o' | 'x' | 'u' | 'U')) => {
                let Some((code, length)) = read_number(kind, rest) else {
                    return Err(error("E678: Invalid character after \\%[dxouU]"));
                };
                self.pos += 1 + length;
                match char::from_u32(code) {
                    Some(ch) if code <= MAX_CODE_POINT => {
                        self.add_atom(literal_src(ch), ch == '\n');
                    }
                    _ => self.add_atom(Src::never(), false),
                }
                return Ok(());
            }
            _ => {}
        }
        self.position_item(at_start_before)
    }

    /// \%23l, \%<.c, \%>'m and the like, read as Vim's `nfa_regatom()` reads them.
    fn position_item(&mut self, at_start_before: bool) -> Result<(), VimRegexError> {
        let mut at = self.pos;
        let mut comparison = String::new();
        if let Some(ch @ ('<' | '>')) = self.at(at) {
            comparison.push(ch);
            at += 1;
        }
        let at_cursor = self.at(at) == Some('.');
        if at_cursor {
            at += 1;
        }
        let digits: String = self
            .rest(at)
            .iter()
            .take_while(|ch| ch.is_ascii_digit())
            .collect();
        if at_cursor && !digits.is_empty() {
            return Err(error(format!(
                "E1204: No Number allowed after .: '\\%{}'",
                &digits[..1]
            )));
        }
        at += digits.len();
        let kind = self.at(at);
        if let Some(kind @ ('l' | 'c' | 'v')) = kind {
            if !at_cursor && digits.is_empty() {
                return Err(error(format!(
                    "E1273: (NFA regexp) missing value in '\\%{kind}'"
                )));
            }
            let cursor = self.context.editor.as_ref().map(|editor| editor.cursor);
            let mut n =
                digits
                    .parse::<u64>()
                    .unwrap_or(if digits.is_empty() { 0 } else { u64::MAX });
            if at_cursor && let Some(cursor) = cursor {
                n = match kind {
                    'l' => cursor.line as u64,
                    'c' => cursor.byte_column as u64 + 1,
                    _ => cursor.virtual_column as u64 + 1,
                };
            }
            let limit = if kind == 'v' {
                0x2000_0000
            } else {
                0x7fff_ffff
            };
            if n >= limit {
                return Err(error("E951: \\% value too large"));
            }
            self.pos = at + 1;
            if kind == 'l' && at_start_before {
                self.at_start = true;
            }
            if at_cursor && cursor.is_none() {
                self.add_zero_width(Src::never());
                return Ok(());
            }
            let source = self.column_assertion(kind, &comparison, n as i64);
            self.add_zero_width(Src::js_only(source));
            return Ok(());
        }
        if kind == Some('\'') && !at_cursor && digits.is_empty() && at + 1 < self.pattern.len() {
            let name = self.pattern[at + 1];
            self.pos = at + 2;
            let mark = self
                .context
                .editor
                .as_ref()
                .and_then(|editor| editor.marks.get(&name));
            let source = mark.map_or_else(
                || NEVER.to_owned(),
                |mark| position_compare(&comparison, mark),
            );
            self.add_zero_width(Src::js_only(source));
            return Ok(());
        }
        let shown_at = if kind == Some('\\') && at + 1 < self.pattern.len() {
            at + 1
        } else {
            at
        };
        let shown = self
            .at(shown_at)
            .filter(|_| kind.is_some())
            .map_or_else(String::new, |ch| format!("{ch}'"));
        Err(error(format!(
            "E867: (NFA regexp) Unknown operator '\\%{shown}"
        )))
    }

    /// \%23l, \%<23c and \%>23v, where c counts bytes and v screen cells before the position, from 1.
    fn column_assertion(&mut self, kind: char, comparison: &str, n: i64) -> String {
        if kind == 'l' {
            return line_assertion(comparison, n);
        }
        self.text_dependent = true;
        match comparison {
            "<" => self.no_wider_than(kind, n - 2),
            ">" => self.wider_than(kind, n - 1),
            _ => {
                let narrow = self.no_wider_than(kind, n - 1);
                narrow + &self.wider_than(kind, n - 2)
            }
        }
    }

    fn no_wider_than(&mut self, kind: char, width: i64) -> String {
        if width < 0 {
            return NEVER.to_owned();
        }
        if kind == 'v' {
            return format!("(?<={})", self.facts.prefix_no_wider_than(width));
        }
        let line = self.helper();
        let budget = self.byte_budget(width, &format!("\\k<{line}>(?![^\\n])"));
        format!("(?=(?<{line}>[^\\n]*))(?<=(?<![^\\n])(?={budget})[^\\n]*)")
    }

    fn wider_than(&mut self, kind: char, width: i64) -> String {
        if width < 0 {
            String::new()
        } else {
            format!("(?!{})", self.no_wider_than(kind, width))
        }
    }

    /// \%V as Vim's `reg_match_visual()` decides it.
    fn in_visual_area(&mut self, area: &VisualArea) -> String {
        let (VisualArea::Char { start, end }
        | VisualArea::Line { start, end }
        | VisualArea::Block { start, end, .. }) = area;
        let lines =
            line_assertion(">", start.line as i64 - 1) + &line_assertion("<", end.line as i64 + 1);
        match area {
            VisualArea::Line { .. } => lines,
            VisualArea::Char { .. } => format!(
                "{lines}(?:{}|{})(?:{}|{})",
                position_compare(">", start),
                position_compare("", start),
                position_compare("<", end),
                position_compare("", end)
            ),
            VisualArea::Block {
                first_column,
                last_column,
                ..
            } => {
                let from_first = self.column_assertion('v', ">", *first_column as i64);
                let to_last = last_column.map_or_else(String::new, |last| {
                    self.column_assertion('v', "<", last as i64 + 2)
                });
                lines + &from_first + &to_last
            }
        }
    }

    fn close_optional(&mut self) -> Result<(), VimRegexError> {
        let closed = self.frames.pop().expect("an optional frame is open");
        let elements = &closed.branches[0][0];
        if elements.is_empty() {
            return Err(error(format!("E70: Empty {}]", closed.opened_by)));
        }
        let mut js = String::new();
        let mut fast = Some(String::new());
        for element in elements.iter().rev() {
            js = format!("(?:{}{js})?", element.src.js);
            fast = match (element.src.fast.as_deref(), fast) {
                (Some(piece), Some(rest)) => Some(format!("(?:{piece}{rest})?")),
                _ => None,
            };
        }
        let item = combine(
            ItemRole::Atom,
            Src { js, fast },
            &elements.iter().collect::<Vec<_>>(),
        );
        self.concat_mut().push(item);
        Ok(())
    }

    fn lookaround(&mut self) -> Result<(), VimRegexError> {
        self.check_quantifiable('@', false)?;
        let mut item = self.concat().last().expect("checked above").clone();
        let rest = self.rest(self.pos);
        let digits = rest.iter().take_while(|ch| ch.is_ascii_digit()).count();
        let after = &rest[digits..];
        let optional_backslash = |at: usize| usize::from(after.get(at) == Some(&'\\'));
        let behind = {
            let mut at = optional_backslash(0);
            if after.get(at) == Some(&'<') {
                at += 1;
                at += optional_backslash(at);
                matches!(after.get(at), Some('=' | '!')).then_some(at + 1)
            } else {
                None
            }
        };
        let ahead = {
            let at = optional_backslash(0);
            matches!(after.get(at), Some('=' | '!' | '>')).then_some(at + 1)
        };
        let Some(length) = behind.or(ahead) else {
            return Err(error(format!(
                "E869: (NFA regexp) Unknown operator '\\@{}",
                rest.first().map_or_else(String::new, ToString::to_string)
            )));
        };
        let kind: String = after[..length].iter().filter(|ch| **ch != '\\').collect();
        let limit = rest[..digits]
            .iter()
            .collect::<String>()
            .parse::<u64>()
            .unwrap_or(if digits == 0 { 0 } else { u64::MAX });
        self.pos += digits + length;
        self.prev = kind.chars().last().map(|ch| Token { ch, magic: false });
        if kind == ">" {
            let name = self.helper();
            item.src = Src::js_only(format!(
                "(?=(?<{name}>{}))\\k<{name}>",
                strip_markers(&item.src.js)
            ));
            item.helpers = true;
            item.role = ItemRole::Multi;
            *self.concat_mut().last_mut().expect("checked above") = item;
            return Ok(());
        }
        let mut inner = item.clone();
        inner.src.js = strip_markers(&inner.src.js);
        let js = if kind == "=" || kind == "!" {
            format!("(?{kind}{})", inner.src.js)
        } else {
            self.lookbehind(&inner, kind == "<!", limit)
        };
        item.src = Src::js_only(js);
        item.role = ItemRole::Multi;
        item.newline = false;
        item.helpers = true;
        *self.concat_mut().last_mut().expect("checked above") = item;
        Ok(())
    }

    fn helper(&mut self) -> String {
        self.helper_count += 1;
        format!("h{}", self.helper_count)
    }

    /// \@<= and \@<! as Vim's NFA engine runs them: the match before the current position may start no further back
    /// than the start of the line above, or with a limit of N bytes, no further back than the character holding the
    /// byte N before the current position, or the end of the line above when the current line holds fewer bytes.
    fn lookbehind(&mut self, item: &Item, negative: bool, limit: u64) -> String {
        let capturing = !negative && !item.groups.is_empty();
        let source = &item.src.js;
        if !item.newline && limit == 0 && !capturing {
            return if negative {
                format!("(?<!{source})")
            } else {
                format!("(?<={source})")
            };
        }
        if limit > 0 {
            self.text_dependent = true;
        }
        let line = self.helper();
        let line_end = format!("\\k<{line}>(?![^\\n])");
        let mut capture = format!("(?=(?<{line}>[^\\n]*))");
        let mut end = line_end.clone();
        if item.newline {
            let all = self.helper();
            let _ = write!(capture, "(?=(?<{all}>[\\s\\S]*))");
            end = format!("\\k<{all}>(?![\\s\\S])");
        }
        let window = self.lookbehind_window(item.newline, limit, &line_end);
        let check = format!("{capture}(?<=(?={source}{end}){window})");
        let guard = ((item.newline || limit == 0)
            && !item.helpers
            && !item
                .refs
                .iter()
                .any(|reference| item.groups.contains(reference)))
        .then(|| strip_named_groups(source));
        match (negative, guard) {
            (true, None) => format!("(?!{check})"),
            (true, Some(guard)) => format!("(?:(?<!{guard})|(?!{check}))"),
            (false, None) => check,
            (false, Some(guard)) => format!("(?<={guard}){check}"),
        }
    }

    fn lookbehind_window(&mut self, newline: bool, limit: u64, line_end: &str) -> String {
        if limit == 0 {
            return if newline {
                "(?:[^\\n]*\\n)?[^\\n]*".to_owned()
            } else {
                "[^\\n]*".to_owned()
            };
        }
        let budget = i64::try_from(limit - 1).unwrap_or(i64::MAX);
        let starts_within = |this: &mut Self, anchor: &str| {
            format!(
                "(?:(?={anchor})|(?=[^\\n]{}))[^\\n]*",
                this.byte_budget(budget, anchor)
            )
        };
        let same_line = starts_within(self, line_end);
        if !newline {
            return same_line;
        }
        let above = starts_within(self, "\\n");
        format!(
            "(?:{same_line}|{above}\\n(?={})[^\\n]*)",
            self.byte_budget(budget, line_end)
        )
    }

    /// A zero-width check that the characters from here to `anchor`, with no line break among them, take at most
    /// `budget` bytes in UTF-8. It counts the characters of each UTF-8 length up to the most the text has on a line.
    fn byte_budget(&self, budget: i64, anchor: &str) -> String {
        let exact = |count: usize, range: &str| {
            format!("(?=(?:[^\\n{range}]*[{range}]){{{count}}}[^\\n{range}]*{anchor})")
        };
        let bounds = self.facts.bounds();
        let mut by_non_ascii: Vec<String> = Vec::new();
        for a in 0..=bounds.non_ascii {
            if 2 * a as i64 > budget {
                break;
            }
            let mut by_wide: Vec<String> = Vec::new();
            for b in 0..=a.min(bounds.wide) {
                if (2 * a + b) as i64 > budget {
                    break;
                }
                let mut by_astral: Vec<String> = Vec::new();
                for c in 0..=b.min(bounds.astral) {
                    if (2 * a + b + c) as i64 > budget {
                        break;
                    }
                    let length_check =
                        format!("(?=[^\\n]{{0,{}}}{anchor})", budget - (a + b + c) as i64);
                    let exact_astral = if bounds.astral > 0 {
                        exact(c, ASTRAL)
                    } else {
                        String::new()
                    };
                    by_astral.push(exact_astral + &length_check);
                }
                let exact_wide = if bounds.wide > 0 {
                    exact(b, WIDE)
                } else {
                    String::new()
                };
                by_wide.push(format!("{exact_wide}(?:{})", by_astral.join("|")));
            }
            let exact_non_ascii = if bounds.non_ascii > 0 {
                exact(a, NON_ASCII)
            } else {
                String::new()
            };
            by_non_ascii.push(format!("{exact_non_ascii}(?:{})", by_wide.join("|")));
        }
        format!("(?:{})", by_non_ascii.join("|"))
    }

    fn brace(&mut self, raw: &str) -> Result<(), VimRegexError> {
        self.check_quantifiable('{', true)?;
        let quantifier = self.read_brace_quantifier(raw)?;
        let item = self.concat_mut().last_mut().expect("checked above");
        if item.role != ItemRole::Marker {
            item.src = item.src.repeated(&quantifier);
        }
        item.role = if matches!(quantifier.trim_end_matches('?'), "{0}" | "{0,0}") {
            ItemRole::Barrier
        } else {
            ItemRole::Multi
        };
        Ok(())
    }

    fn read_brace_quantifier(&mut self, raw: &str) -> Result<String, VimRegexError> {
        let rest = self.rest(self.pos);
        let mut at = 0;
        let lazy = rest.first() == Some(&'-');
        if lazy {
            at += 1;
        }
        let digits = |at: &mut usize| -> String {
            let text: String = rest[*at..]
                .iter()
                .take_while(|ch| ch.is_ascii_digit())
                .collect();
            *at += text.len();
            text
        };
        let min_text = digits(&mut at);
        let has_comma = rest.get(at) == Some(&',');
        if has_comma {
            at += 1;
        }
        let max_text = digits(&mut at);
        if rest.get(at) == Some(&'\\') {
            at += 1;
        }
        if rest.get(at) != Some(&'}') {
            return Err(error(format!("E554: Syntax error in {raw}...}}")));
        }
        self.pos += at + 1;
        self.prev = Some(Token {
            ch: '}',
            magic: false,
        });
        let lazy_suffix = if lazy { "?" } else { "" };
        let number = |text: &str| text.parse::<u64>().unwrap_or(u64::MAX);
        if !has_comma {
            return Ok(if min_text.is_empty() {
                format!("*{lazy_suffix}")
            } else {
                format!("{{{min_text}}}{lazy_suffix}")
            });
        }
        let min = if min_text.is_empty() {
            0
        } else {
            number(&min_text)
        };
        if max_text.is_empty() {
            return Ok(format!("{{{min},}}{lazy_suffix}"));
        }
        let max = number(&max_text);
        Ok(format!(
            "{{{},{}}}{lazy_suffix}",
            min.min(max),
            min.max(max)
        ))
    }

    fn collection(&mut self, includes_newline: bool) -> Result<(), VimRegexError> {
        let Some(parsed) = self.parse_collection(self.pos, includes_newline)? else {
            self.add_atom(literal_src('['), false);
            return Ok(());
        };
        self.pos = parsed.next;
        if parsed.has_uppercase {
            self.has_uppercase = true;
        }
        self.add_atom(parsed.src, parsed.includes_newline);
        Ok(())
    }

    /// A collection as Vim reads one: `skip_anyof()` finds its end, then the items up to there, where a `-` after a
    /// character starts a range, a run of them continues it, and one before the end is a character.
    fn parse_collection(
        &mut self,
        start: usize,
        prefixed_with_underscore: bool,
    ) -> Result<Option<ParsedCollection>, VimRegexError> {
        let end = self.collection_end(start);
        if end >= self.pattern.len() {
            return Ok(None);
        }
        let mut pos = start;
        let negated = self.at(pos) == Some('^');
        if negated {
            pos += 1;
        }
        let mut plain = ClassText::default();
        let mut sensitive = ClassText::default();
        let mut includes_newline = prefixed_with_underscore;
        let mut has_uppercase = false;
        let mut previous: Option<char> = None;
        if self.at(pos) == Some('-') {
            plain.push_char('-');
            previous = Some('-');
            pos += 1;
        }
        let mut in_range = false;
        while pos < end {
            let range_start = previous.take();
            let element = self.read_collection_element(pos, end, in_range);
            let (ch, typed) = match element {
                CollectionElement::Body { body, next } => {
                    pos = next;
                    if body.case_sensitive {
                        sensitive.push_body(&body);
                    } else {
                        plain.push_body(&body);
                    }
                    continue;
                }
                CollectionElement::Dash { next } => {
                    pos = next;
                    if range_start.is_some() {
                        in_range = true;
                        previous = range_start;
                        continue;
                    }
                    ('-', false)
                }
                CollectionElement::Newline { next } => {
                    pos = next;
                    ('\n', false)
                }
                CollectionElement::Char { ch, typed, next } => {
                    pos = next;
                    (ch, typed)
                }
            };
            let is_newline_element = matches!(element, CollectionElement::Newline { .. });
            if typed && is_uppercase(ch) {
                has_uppercase = true;
            }
            if in_range {
                in_range = false;
                match range_start {
                    None => plain.push_char(ch),
                    Some(first) if ch < first => {
                        return Err(error("E944: Reverse range in character class"));
                    }
                    Some(first) => plain.push_range(first, ch),
                }
                continue;
            }
            if is_newline_element {
                if !negated {
                    includes_newline = true;
                }
                continue;
            }
            plain.push_char(ch);
            previous = Some(ch);
        }
        if self.at(end - 1) == Some('-') && end > start {
            plain.push_char('-');
        }
        Ok(Some(ParsedCollection {
            src: collection_src(&plain, &sensitive, negated, includes_newline),
            next: end + 1,
            has_uppercase,
            includes_newline,
        }))
    }

    /// Where `skip_anyof()` ends the collection that starts at `start`: at its `]`, or the pattern's end.
    fn collection_end(&self, start: usize) -> usize {
        let pattern = self.pattern;
        let mut pos = start;
        if pattern.get(pos) == Some(&'^') {
            pos += 1;
        }
        if one_of(pattern.get(pos).copied(), "]-") {
            pos += 1;
        }
        while pos < pattern.len() && pattern[pos] != ']' {
            let ch = pattern[pos];
            if !ch.is_ascii() {
                pos += 1;
            } else if ch == '-' {
                pos += 1;
                if pos < pattern.len() && pattern[pos] != ']' {
                    pos += 1;
                }
            } else if ch == '\\' && one_of(pattern.get(pos + 1).copied(), COLLECTION_ESCAPES) {
                pos += 2;
            } else if ch == '[' {
                pos = bracket_item_end(pattern, pos).unwrap_or(pos + 1);
            } else {
                pos += 1;
            }
        }
        pos
    }

    fn read_collection_element(
        &mut self,
        pos: usize,
        end: usize,
        in_range: bool,
    ) -> CollectionElement {
        let pattern = self.pattern;
        if let Some((name, next)) = posix_name_at(pattern, pos)
            && let Some(body) = posix_body(&name)
        {
            return CollectionElement::Body { body, next };
        }
        if let Some((delimiter, ch, next)) = equivalence_at(pattern, pos) {
            let mut buffer = [0; 4];
            let family = equivalents(ch);
            if delimiter == '=' && family != *ch.encode_utf8(&mut buffer) {
                if is_uppercase(ch) {
                    self.has_uppercase = true;
                }
                let mut text = ClassText::default();
                for member in family.chars() {
                    text.push_char(member);
                }
                return CollectionElement::Body {
                    body: ClassBody {
                        js: text.js,
                        fast: text.fast,
                        case_sensitive: false,
                    },
                    next,
                };
            }
            return CollectionElement::Char {
                ch,
                typed: true,
                next,
            };
        }
        let ch = pattern[pos];
        if ch == '-' {
            return CollectionElement::Dash { next: pos + 1 };
        }
        let next = pattern.get(pos + 1).copied();
        let Some(escaped) =
            next.filter(|escaped| ch == '\\' && pos < end && COLLECTION_ESCAPES.contains(*escaped))
        else {
            return CollectionElement::Char {
                ch,
                typed: true,
                next: pos + 1,
            };
        };
        if escaped == 'n' {
            return if in_range || self.at(pos + 2) == Some('-') {
                CollectionElement::Char {
                    ch: '\0',
                    typed: false,
                    next: pos + 2,
                }
            } else {
                CollectionElement::Newline { next: pos + 2 }
            };
        }
        if "doxuU".contains(escaped) {
            let Some((code, length)) = read_number(escaped, self.rest(pos + 2)) else {
                return CollectionElement::Char {
                    ch: '\\',
                    typed: false,
                    next: pos + 1,
                };
            };
            let ch = char::from_u32(code)
                .filter(|_| code <= MAX_CODE_POINT)
                .unwrap_or('\u{10ffff}');
            return CollectionElement::Char {
                ch,
                typed: false,
                next: pos + 2 + length,
            };
        }
        CollectionElement::Char {
            ch: backslash_char(escaped),
            typed: false,
            next: pos + 2,
        }
    }

    fn open_group(&mut self, kind: FrameKind, opened_by: String) -> Result<(), VimRegexError> {
        let mut group = 0;
        if kind == FrameKind::Capture {
            if self.capture_count >= 9 {
                return Err(error("E872: (NFA regexp) Too many '('"));
            }
            self.capture_count += 1;
            group = self.capture_count;
        }
        self.frames.push(Frame::new(kind, opened_by, group));
        Ok(())
    }

    fn close_group(&mut self, raw: &str) -> Result<(), VimRegexError> {
        if self.frames.len() == 1 {
            return Err(error(format!("E55: Unmatched {raw}")));
        }
        if self.frame().kind == FrameKind::Optional {
            return Err(misplaced(')'));
        }
        let closed = self.frames.pop().expect("a group frame is open");
        let rendered: Vec<Src> = closed.branches.iter().map(render_branch).collect();
        let inner = join_branches(&rendered);
        let items: Vec<&Item> = closed.branches.iter().flatten().flatten().collect();
        if closed.kind == FrameKind::NonCapture {
            let src = Src {
                js: format!("(?:{})", inner.js),
                fast: inner.fast.map(|fast| format!("(?:{fast})")),
            };
            let item = combine(ItemRole::Atom, src, &items);
            self.concat_mut().push(item);
            return Ok(());
        }
        self.closed_groups.insert(closed.group);
        let src = Src {
            js: format!("(?<v{}>{})", closed.group, inner.js),
            fast: inner.fast.map(|fast| format!("({fast})")),
        };
        let mut item = combine(ItemRole::Atom, src, &items);
        item.groups.push(closed.group);
        self.concat_mut().push(item);
        Ok(())
    }

    fn add_atom(&mut self, src: Src, newline: bool) {
        self.concat_mut()
            .push(Item::new(ItemRole::Atom, src, newline));
    }

    fn add_zero_width(&mut self, src: Src) {
        self.concat_mut()
            .push(Item::new(ItemRole::ZeroWidth, src, false));
    }

    fn quantify(&mut self, ch: char, quantifier: &str, repeats: bool) -> Result<(), VimRegexError> {
        self.check_quantifiable(ch, repeats)?;
        let item = self.concat_mut().last_mut().expect("checked above");
        if item.role != ItemRole::Marker {
            item.src = item.src.repeated(quantifier);
        }
        item.role = ItemRole::Multi;
        Ok(())
    }

    fn check_quantifiable(&self, ch: char, repeats: bool) -> Result<(), VimRegexError> {
        let item = self.concat().last();
        if let Some(item) = item
            && item.role == ItemRole::Marker
            && repeats
        {
            return Err(error(format!(
                "E888: (NFA regexp) cannot repeat {}",
                item.typed.unwrap_or_default()
            )));
        }
        let Some(item) = item else {
            return Err(misplaced(ch));
        };
        if self.frame().kind == FrameKind::Optional || item.role == ItemRole::Barrier {
            return Err(misplaced(ch));
        }
        if item.role == ItemRole::Multi {
            return Err(error(
                "E871: (NFA regexp) Can't have a multi follow a multi",
            ));
        }
        Ok(())
    }

    fn at_end_of_line_position(&self) -> bool {
        let pattern = self.pattern;
        let mut very_magic = self.mode == Mode::VeryMagic;
        let mut pos = self.pos;
        while pattern.get(pos) == Some(&'\\') && one_of(pattern.get(pos + 1).copied(), "cCmMvVZ") {
            match pattern[pos + 1] {
                'v' => very_magic = true,
                'm' | 'M' | 'V' => very_magic = false,
                _ => {}
            }
            pos += 2;
        }
        if pos >= pattern.len() {
            return true;
        }
        if pattern[pos] == '\\' && one_of(pattern.get(pos + 1).copied(), "|&)n") {
            return true;
        }
        very_magic && "|&)".contains(pattern[pos])
    }
}

fn translate(
    pattern: &str,
    context: &PatternContext,
    facts: &TextFacts<'_>,
) -> Result<Translation, VimRegexError> {
    let chars: Vec<char> = pattern.chars().collect();
    let first = PatternTranslator::new(pattern, &chars, context, 9, facts).translate()?;
    if first.capture_count == 9 {
        return Ok(first);
    }
    PatternTranslator::new(pattern, &chars, context, first.capture_count, facts).translate()
}

#[derive(Debug, Clone)]
pub struct RegexMatch {
    /// Byte range of the match in the searched `&str`, after \zs and \ze moved its ends.
    pub range: Range<usize>,
    /// Where the whole match began, before \zs moved its start.
    pub origin: usize,
    /// Capture groups 1..N as byte ranges.
    pub groups: Vec<Option<Range<usize>>>,
}

/// How the groups of a translated pattern are read out of an ECMAScript match.
#[derive(Debug, Clone)]
struct Layout {
    capture_count: usize,
    /// Whether the pattern holds groups of the translation's own, so that its groups are found by name.
    named: bool,
}

/// A pattern whose translation depends on the text it runs over, with the translations made so far.
#[derive(Debug)]
struct Dependent {
    pattern: String,
    context: PatternContext,
    ignore_case: bool,
    layout: Layout,
    base_source: String,
    base: Arc<regress::Regex>,
    cache: Mutex<VariantCache>,
}

#[derive(Debug, Default)]
struct VariantCache {
    last: Option<(String, Arc<regress::Regex>)>,
    by_source: Vec<(String, Arc<regress::Regex>)>,
}

const MAX_VARIANTS: usize = 8;

impl Dependent {
    fn regex_for(&self, text: &str) -> Option<Arc<regress::Regex>> {
        let mut cache = self.cache.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some((last, regex)) = &cache.last
            && last == text
        {
            return Some(regex.clone());
        }
        let facts = TextFacts::new(text, self.context.tabstop);
        let source = translate(&self.pattern, &self.context, &facts).ok()?.src.js;
        let regex = if source == self.base_source {
            self.base.clone()
        } else if let Some((_, known)) = cache.by_source.iter().find(|(known, _)| *known == source)
        {
            known.clone()
        } else {
            let made = Arc::new(compile_ecma(&source, self.ignore_case, false).ok()?);
            if cache.by_source.len() >= MAX_VARIANTS {
                cache.by_source.clear();
            }
            cache.by_source.push((source, made.clone()));
            made
        };
        cache.last = Some((text.to_owned(), regex.clone()));
        Some(regex)
    }
}

/// The ECMAScript form of a pattern that runs on the linear-time backend over ASCII text, compiled when text that is
/// not ASCII first comes.
#[derive(Debug)]
struct Deferred {
    source: String,
    ignore_case: bool,
    layout: Layout,
    compiled: OnceLock<Option<regress::Regex>>,
}

impl Deferred {
    fn regex(&self) -> Option<&regress::Regex> {
        self.compiled
            .get_or_init(|| compile_ecma(&self.source, self.ignore_case, false).ok())
            .as_ref()
    }
}

#[derive(Debug)]
enum Backend {
    Fast(regex::Regex),
    /// Linear-time over ASCII text, ECMAScript over the rest.
    AsciiFast(regex::Regex, Deferred),
    Ecma(regress::Regex, Layout),
    Dependent(Dependent),
}

fn compile_ecma(
    source: &str,
    ignore_case: bool,
    sticky: bool,
) -> Result<regress::Regex, regress::Error> {
    let flags = format!(
        "mu{}{}",
        if ignore_case { "i" } else { "" },
        if sticky { "y" } else { "" }
    );
    regress::Regex::with_flags(source, flags.as_str())
}

fn exec_ecma(
    regex: &regress::Regex,
    layout: &Layout,
    text: &str,
    from: usize,
    with_groups: bool,
) -> Option<RegexMatch> {
    let found = regex.find_from(text, from).next()?;
    let origin = found.start();
    if !layout.named {
        let groups = if with_groups {
            found.captures.clone()
        } else {
            Vec::new()
        };
        return Some(RegexMatch {
            range: found.range(),
            origin,
            groups,
        });
    }
    let mut groups = vec![None; if with_groups { layout.capture_count } else { 0 }];
    let mut start_marker: Option<usize> = None;
    let mut end_marker: Option<usize> = None;
    for (name, range) in found.named_groups() {
        let Some(range) = range else {
            continue;
        };
        if let Some(n) = name.strip_prefix('v').and_then(|n| n.parse::<usize>().ok()) {
            if let Some(slot) = groups.get_mut(n.wrapping_sub(1)) {
                *slot = Some(range);
            }
        } else if name.starts_with("zs") {
            start_marker = start_marker.max(Some(range.start));
        } else if name.starts_with("ze") {
            end_marker = end_marker.max(Some(range.start));
        }
    }
    let start = start_marker.unwrap_or(origin);
    let end = start.max(end_marker.unwrap_or(found.end()));
    Some(RegexMatch {
        range: start..end,
        origin,
        groups,
    })
}

fn exec_fast(
    regex: &regex::Regex,
    text: &str,
    from: usize,
    with_groups: bool,
) -> Option<RegexMatch> {
    if !with_groups {
        let found = regex.find_at(text, from)?;
        return Some(RegexMatch {
            range: found.range(),
            origin: found.start(),
            groups: Vec::new(),
        });
    }
    let caps = regex.captures_at(text, from)?;
    let whole = caps.get(0)?.range();
    let groups = (1..caps.len())
        .map(|i| caps.get(i).map(|m| m.range()))
        .collect();
    Some(RegexMatch {
        origin: whole.start,
        range: whole,
        groups,
    })
}

/// A compiled Vim regular expression.
///
/// Uses Rust's linear-time `regex::Regex` when the pattern needs no lookarounds, backreferences, match boundaries
/// or text-dependent items. Word boundaries stay on it only for ASCII text. Everything else runs on
/// `regress::Regex` for full Vim parity.
#[derive(Debug, Clone)]
pub struct VimRegex {
    id: usize,
    backend: Arc<Backend>,
    pub js_source: String,
    pub ignore_case: bool,
}

fn next_regex_id() -> usize {
    static NEXT: AtomicUsize = AtomicUsize::new(0);
    NEXT.fetch_add(1, Ordering::Relaxed)
}

impl VimRegex {
    /// Tells this compiled pattern from every other one, including those compiled after it is dropped.
    pub fn id(&self) -> usize {
        self.id
    }

    /// Whether matching runs on the linear-time backend, for ASCII text at least.
    pub fn uses_linear_backend(&self) -> bool {
        matches!(
            self.backend.as_ref(),
            Backend::Fast(_) | Backend::AsciiFast(..)
        )
    }

    fn exec(
        &self,
        text: &str,
        from: usize,
        with_groups: bool,
        ascii: Option<bool>,
    ) -> Option<RegexMatch> {
        if from > text.len() || !text.is_char_boundary(from) {
            return None;
        }
        match self.backend.as_ref() {
            Backend::Fast(regex) => exec_fast(regex, text, from, with_groups),
            Backend::AsciiFast(regex, deferred) => {
                if ascii.unwrap_or_else(|| text.is_ascii()) {
                    exec_fast(regex, text, from, with_groups)
                } else {
                    exec_ecma(deferred.regex()?, &deferred.layout, text, from, with_groups)
                }
            }
            Backend::Ecma(regex, layout) => exec_ecma(regex, layout, text, from, with_groups),
            Backend::Dependent(dependent) => {
                let regex = dependent.regex_for(text)?;
                exec_ecma(&regex, &dependent.layout, text, from, with_groups)
            }
        }
    }

    /// Finds the first match whose origin is at or after byte index `from`.
    pub fn find_at(&self, text: &str, from: usize) -> Option<Range<usize>> {
        self.exec(text, from, false, None).map(|found| found.range)
    }

    /// Like `find_at`, for a caller that already knows whether `text` is ASCII, which a search of a large text
    /// over and over would otherwise check each time.
    pub fn find_at_hinted(&self, text: &str, from: usize, ascii: bool) -> Option<Range<usize>> {
        self.exec(text, from, false, Some(ascii))
            .map(|found| found.range)
    }

    /// Finds the first match at or after `from`: where it began before \zs, and its range after \zs and \ze.
    /// `ascii` is what the caller knows of whether `text` is ASCII.
    pub fn find_with_origin_hinted(
        &self,
        text: &str,
        from: usize,
        ascii: bool,
    ) -> Option<(usize, Range<usize>)> {
        self.exec(text, from, false, Some(ascii))
            .map(|found| (found.origin, found.range))
    }

    /// Finds the first match with capture groups starting at or after byte index `from`.
    pub fn captures_at(&self, text: &str, from: usize) -> Option<RegexMatch> {
        self.exec(text, from, true, None)
    }

    /// Sticky match: succeeds only if a match begins at exact byte index `at`.
    pub fn captures_exact(&self, text: &str, at: usize) -> Option<RegexMatch> {
        let found = self.captures_at(text, at)?;
        (found.range.start == at).then_some(found)
    }

    pub fn is_match(&self, text: &str) -> bool {
        self.find_at(text, 0).is_some()
    }

    /// Compiles a sticky ECMAScript regex variant for `search_pair`.
    pub fn compile_sticky(&self) -> Result<regress::Regex, VimRegexError> {
        compile_ecma(&self.js_source, self.ignore_case, true)
            .map_err(|_| invalid_search_string(&self.js_source))
    }
}

/// Translates a Vim search pattern for use over a whole buffer joined with newlines. \c and \C in the pattern take
/// precedence over the options.
pub fn compile_vim_pattern(
    pattern: &str,
    options: PatternOptions,
) -> Result<VimRegex, VimRegexError> {
    compile_vim_pattern_with(pattern, options, &PatternContext::default())
}

/// Like `compile_vim_pattern`, for a pattern that depends on the editor around it.
pub fn compile_vim_pattern_with(
    pattern: &str,
    options: PatternOptions,
    context: &PatternContext,
) -> Result<VimRegex, VimRegexError> {
    compile(pattern, options, context, true)
}

/// Like `compile_vim_pattern_with`, but always on the ECMAScript backend.
pub fn compile_vim_pattern_ecma(
    pattern: &str,
    options: PatternOptions,
    context: &PatternContext,
) -> Result<VimRegex, VimRegexError> {
    compile(pattern, options, context, false)
}

fn compile(
    pattern: &str,
    options: PatternOptions,
    context: &PatternContext,
    allow_linear: bool,
) -> Result<VimRegex, VimRegexError> {
    if pattern.is_empty() {
        return Err(error("E35: No previous regular expression"));
    }
    let translation = translate(pattern, context, &TextFacts::new("", context.tabstop))?;
    let ignore_case = match translation.case_override {
        None => options.ignorecase && !(options.smartcase && translation.has_uppercase),
        Some(CaseOverride::Ignore) => true,
        Some(CaseOverride::Match) => false,
    };
    let js_source = translation.src.js;
    if allow_linear
        && !translation.text_dependent
        && !translation.helpers
        && let Some(fast) = &translation.src.fast
        && let Ok(regex) = regex::RegexBuilder::new(fast)
            .case_insensitive(ignore_case)
            .build()
    {
        let backend = if needs_ascii_text(fast) {
            Backend::AsciiFast(
                regex,
                Deferred {
                    source: js_source.clone(),
                    ignore_case,
                    layout: Layout {
                        capture_count: translation.capture_count,
                        named: false,
                    },
                    compiled: OnceLock::new(),
                },
            )
        } else {
            Backend::Fast(regex)
        };
        return Ok(VimRegex {
            id: next_regex_id(),
            backend: Arc::new(backend),
            js_source,
            ignore_case,
        });
    }
    let regex =
        compile_ecma(&js_source, ignore_case, false).map_err(|_| invalid_search_string(pattern))?;
    let layout = Layout {
        capture_count: translation.capture_count,
        named: translation.helpers,
    };
    let backend = if translation.text_dependent {
        Backend::Dependent(Dependent {
            pattern: pattern.to_owned(),
            context: context.clone(),
            ignore_case,
            layout,
            base_source: js_source.clone(),
            base: Arc::new(regex),
            cache: Mutex::new(VariantCache::default()),
        })
    } else {
        Backend::Ecma(regex, layout)
    };
    Ok(VimRegex {
        id: next_regex_id(),
        backend: Arc::new(backend),
        js_source,
        ignore_case,
    })
}

/// The index after the character at `index`.
pub fn next_char_index(text: &str, index: usize) -> usize {
    index + text[index..].chars().next().map_or(1, char::len_utf8)
}

pub fn pattern_matches_newline(pattern: &str) -> bool {
    let bytes = pattern.as_bytes();
    let mut i = 0;
    while i + 1 < bytes.len() {
        if bytes[i] == b'\\' {
            if bytes[i + 1] == b'n' || bytes[i + 1] == b'_' {
                return true;
            }
            i += 2;
        } else {
            i += 1;
        }
    }
    false
}

/// Substitutes the previous replacement string for each unescaped `~`.
pub fn resolve_tilde(template: &str, previous_replacement: &str) -> String {
    let mut resolved = String::with_capacity(template.len());
    let mut chars = template.chars();
    while let Some(ch) = chars.next() {
        if ch == '\\' {
            resolved.push(ch);
            if let Some(next) = chars.next() {
                resolved.push(next);
            }
        } else if ch == '~' {
            resolved.push_str(previous_replacement);
        } else {
            resolved.push(ch);
        }
    }
    resolved
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CaseChange {
    Upper,
    Lower,
}

fn push_with_case(output: &mut String, ch: char, change: Option<CaseChange>) {
    match change {
        Some(CaseChange::Upper) => {
            for u in ch.to_uppercase() {
                output.push(u);
            }
        }
        Some(CaseChange::Lower) => {
            for l in ch.to_lowercase() {
                output.push(l);
            }
        }
        None => output.push(ch),
    }
}

/// Expands a `:substitute` replacement template whose `~` has already been resolved.
pub fn expand_replacement(template: &str, text: &str, m: &RegexMatch) -> String {
    let mut output = String::new();
    let mut next_char_change: Option<CaseChange> = None;
    let mut ongoing_change: Option<CaseChange> = None;

    let emit = |output: &mut String,
                next_char_change: &mut Option<CaseChange>,
                ongoing_change: Option<CaseChange>,
                piece: &str,
                literal: bool| {
        for ch in piece.chars() {
            if ch == '\n' && !literal {
                output.push(ch);
            } else {
                push_with_case(output, ch, next_char_change.or(ongoing_change));
                *next_char_change = None;
            }
        }
    };

    let mut chars = template.chars();
    while let Some(ch) = chars.next() {
        if ch == '&' {
            emit(
                &mut output,
                &mut next_char_change,
                ongoing_change,
                &text[m.range.clone()],
                false,
            );
            continue;
        }
        if ch == '\r' {
            emit(
                &mut output,
                &mut next_char_change,
                ongoing_change,
                "\n",
                true,
            );
            continue;
        }
        if ch != '\\' {
            let mut buf = [0u8; 4];
            emit(
                &mut output,
                &mut next_char_change,
                ongoing_change,
                ch.encode_utf8(&mut buf),
                true,
            );
            continue;
        }
        let Some(escaped) = chars.next() else {
            emit(
                &mut output,
                &mut next_char_change,
                ongoing_change,
                "\\",
                true,
            );
            break;
        };
        if escaped.is_ascii_digit() {
            let idx = (escaped as u8 - b'0') as usize;
            let piece = if idx == 0 {
                &text[m.range.clone()]
            } else {
                m.groups
                    .get(idx - 1)
                    .and_then(|opt| opt.as_ref())
                    .map_or("", |r| &text[r.clone()])
            };
            emit(
                &mut output,
                &mut next_char_change,
                ongoing_change,
                piece,
                false,
            );
            continue;
        }
        match escaped {
            'n' | 'r' => emit(
                &mut output,
                &mut next_char_change,
                ongoing_change,
                "\n",
                true,
            ),
            't' => emit(
                &mut output,
                &mut next_char_change,
                ongoing_change,
                "\t",
                true,
            ),
            'u' => next_char_change = Some(CaseChange::Upper),
            'l' => next_char_change = Some(CaseChange::Lower),
            'U' => ongoing_change = Some(CaseChange::Upper),
            'L' => ongoing_change = Some(CaseChange::Lower),
            'E' | 'e' => ongoing_change = None,
            other => {
                let mut buf = [0u8; 4];
                emit(
                    &mut output,
                    &mut next_char_change,
                    ongoing_change,
                    other.encode_utf8(&mut buf),
                    true,
                );
            }
        }
    }
    output
}

/// Where the collection whose items start at `from` ends: the index of its closing `]`, or the end of `text` when it
/// has none, as Vim's `skip_anyof()` reads it.
fn delimited_collection_end(text: &[char], from: usize) -> usize {
    let mut i = from;
    if text.get(i) == Some(&'^') {
        i += 1;
    }
    if one_of(text.get(i).copied(), "]-") {
        i += 1;
    }
    while i < text.len() && text[i] != ']' {
        let ch = text[i];
        if ch == '-' {
            i += if text.get(i + 1).is_some_and(|next| *next != ']') {
                2
            } else {
                1
            };
        } else if ch == '\\' && one_of(text.get(i + 1).copied(), COLLECTION_ESCAPES) {
            i += 2;
        } else if ch == '[' {
            i += class_item_length(text, i).unwrap_or(1);
        } else {
            i += 1;
        }
    }
    i
}

/// The length of the `[:alpha:]`, `[=a=]` or `[.a.]` at `at`, whatever the name inside it.
fn class_item_length(text: &[char], at: usize) -> Option<usize> {
    let rest = &text[at..];
    if rest.get(1) == Some(&':') {
        let name = rest[2..]
            .iter()
            .take_while(|ch| ch.is_ascii_lowercase())
            .count();
        return (name > 0 && rest.get(2 + name) == Some(&':') && rest.get(3 + name) == Some(&']'))
            .then_some(name + 4);
    }
    equivalence_at(text, at).map(|(_, _, end)| end - at)
}

/// Splits text that follows an opening delimiter into at most `max_parts` delimited fields plus whatever follows
/// the last delimiter consumed. A missing closing delimiter ends the final field at the end of the text, so fewer
/// fields may be returned. Escaped delimiters are kept escaped, because the pattern and replacement syntaxes already
/// read them as literal or with their Vim meaning; the exception is `?`, whose escape is removed so that a
/// `?`-delimited pattern can contain a literal `?`. A delimiter inside a collection of the pattern belongs to it.
pub fn split_delimited(text: &str, delimiter: char, max_parts: usize) -> (Vec<String>, String) {
    let chars: Vec<char> = text.chars().collect();
    let mut parts = Vec::new();
    let mut current = String::new();
    let mut i = 0;
    let mut magic = true;
    while i < chars.len() {
        let ch = chars[i];
        let opens_collection = if magic {
            ch == '['
        } else {
            ch == '\\' && chars.get(i + 1) == Some(&'[')
        };
        if parts.is_empty() && opens_collection {
            let end = delimited_collection_end(&chars, i + if magic { 1 } else { 2 });
            current.extend(&chars[i..(end + 1).min(chars.len())]);
            i = end + 1;
        } else if ch == '\\' && i + 1 < chars.len() {
            let next = chars[i + 1];
            match next {
                'v' | 'm' => magic = true,
                'V' | 'M' => magic = false,
                _ => {}
            }
            if next == delimiter && delimiter == '?' {
                current.push(next);
            } else {
                current.push(ch);
                current.push(next);
            }
            i += 2;
        } else if ch == delimiter {
            parts.push(std::mem::take(&mut current));
            i += 1;
            if parts.len() == max_parts {
                return (parts, chars[i.min(chars.len())..].iter().collect());
            }
        } else {
            current.push(ch);
            i += 1;
        }
    }
    parts.push(current);
    (parts, String::new())
}
