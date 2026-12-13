use std::collections::BTreeSet;

use serde_json::{Map, Value, json};

use crate::parity::{Case, CaseMapping};

pub struct Random {
    state: u32,
}

impl Random {
    #[must_use]
    pub fn from_seeds(seeds: &[&str]) -> Self {
        let joined = seeds.join("\0");
        let mut h: u32 = 2_166_136_261;
        for ch in joined.chars() {
            h ^= ch as u32;
            h = h.wrapping_mul(16_777_619);
        }
        Self { state: h }
    }

    #[must_use]
    pub fn new(family: &str, seed: u64, index: usize) -> Self {
        let s = seed.to_string();
        let i = index.to_string();
        Self::from_seeds(&[family, &s, &i])
    }

    pub fn next_f64(&mut self) -> f64 {
        self.state = self.state.wrapping_add(0x6d2b_79f5);
        let mut t = self.state;
        t = (t ^ (t >> 15)).wrapping_mul(t | 1);
        t ^= t.wrapping_add((t ^ (t >> 7)).wrapping_mul(t | 0x3d));
        f64::from(t ^ (t >> 14)) / 4_294_967_296.0
    }

    #[allow(clippy::cast_precision_loss)]
    pub fn int(&mut self, min: usize, max: usize) -> usize {
        min + (self.next_f64() * (max - min + 1) as f64).floor() as usize
    }

    #[allow(clippy::cast_precision_loss)]
    pub fn pick<'a, T>(&mut self, items: &'a [T]) -> &'a T {
        let idx = (self.next_f64() * items.len() as f64).floor() as usize;
        &items[idx.min(items.len() - 1)]
    }

    pub fn chance(&mut self, p: f64) -> bool {
        self.next_f64() < p
    }

    pub fn weighted(&mut self, weights: &[f64]) -> usize {
        let total: f64 = weights.iter().sum();
        let mut roll = self.next_f64() * total;
        for (i, &w) in weights.iter().enumerate() {
            roll -= w;
            if roll < 0.0 {
                return i;
            }
        }
        weights.len() - 1
    }
}

const WORDS: &[&str] = &[
    "foo",
    "bar",
    "baz",
    "qux",
    "alpha",
    "beta",
    "x",
    "y1",
    "foo_bar",
    "a.b",
    "1",
    "42",
    "0x1f",
    "-3",
    "if",
    "end",
    "the",
    "Foo",
    "BAR",
    "a,b",
    "x=1;",
    "f(a)",
    "g(b, c)",
    "[i]",
    "{k}",
    "<t>",
    "\"s\"",
    "'q'",
    "\u{60}r\u{60}",
    "(a (b) c)",
    "->",
    "...",
    "a-b",
    "0b101",
    "007",
];
const SENTENCE_ENDS: &[&str] = &[".", "!", "?", ".)", "."];
const SIMPLE_MOTIONS: &[&str] = &[
    "h", "j", "k", "l", "w", "b", "e", "ge", "W", "B", "E", "gE", "0", "^", "$", "g_", "gg", "G",
    "<Bar>", "-", "+", "_", "<CR>", "<BS>", "<Space>", "(", ")", "{", "}", "%", "[(", "[{", "])",
    "]}", "<Left>", "<Right>", "<Up>", "<Down>", "<Home>", "<End>", "<C-n>", "<C-p>", "<C-j>",
    "<C-h>", "g0", "g^", "g$", "gj", "gk", "gm",
];
const SCREEN_MOTIONS: &[&str] = &["H", "M", "L"];
const SCROLLS: &[&str] = &[
    "<C-e>", "<C-y>", "<C-d>", "<C-u>", "<C-f>", "<C-b>", "zz", "zt", "zb", "z<CR>", "z.", "z-",
];
const TEXT_OBJECT_KEYS: &[&str] = &[
    "w", "W", "s", "p", "(", ")", "b", "{", "}", "B", "[", "]", "<lt>", ">", "\"", "'", "\u{60}",
];
const TYPED_WORDS: &[&str] = &["x", "ab", "foo", " ", "q r", "(", ")", "1", "Z", "-", "end"];
const INSERT_KEYS: &[&str] = &[
    "<BS>",
    "<C-h>",
    "<C-w>",
    "<C-u>",
    "<Left>",
    "<Right>",
    "<Up>",
    "<Down>",
    "<Home>",
    "<End>",
    "<Del>",
    "<CR>",
    "<C-j>",
    "<C-m>",
    "<C-t>",
    "<C-d>",
    "<C-a>",
    "<C-e>",
    "<C-y>",
    "<C-v>x",
    "<C-k>a:",
    "<C-r>a",
    "<C-r>\"",
    "<C-r>.",
    "<C-r>-",
    "<C-r>0",
    "<C-o>w",
    "<C-o>dd",
    "<C-o>$",
    "<C-o>0",
    "<C-g>u",
    "<Insert>",
    "<S-Left>",
    "<S-Right>",
];
const OPERATORS: &[&str] = &[
    "d", "c", "y", "<lt>", ">", "g~", "gu", "gU", "g?", "gq", "gw",
];
const EDIT_ACTIONS: &[&str] = &[
    "x", "X", "D", "C", "s", "S", "Y", "p", "P", "gp", "gP", "]p", "[p", "J", "gJ", "~", "<C-a>",
    "<C-x>", "<Del>",
];
const MARK_NAMES: &[&str] = &[
    "a", "b", "c", "A", "B", "'", "\u{60}", "[", "]", "<lt>", ">",
];
const MARK_JUMPS: &[&str] = &[
    "a", "b", "c", "A", "B", "'", "\u{60}", "[", "]", "<lt>", ">", ".", "^", "\"",
];
const VISUAL_OPS: &[&str] = &[
    "d", "x", "X", "D", "y", "Y", "c", "s", "C", "S", "R", "p", "P", "J", "gJ", "u", "U", "~",
    "g~", "gu", "gU", "g?", ">", "<lt>", "<C-a>", "<C-x>", "g<C-a>", "g<C-x>", "I", "A", "gq",
    "<Esc>",
];
const SEARCH_WORDS: &[&str] = &[
    "foo", "bar", "a", "x", "b", "1", "qux", "the", "end", "f", "zzz",
];
const FOLD_COMMANDS: &[&str] = &[
    "zo", "zO", "zc", "zC", "za", "zA", "zv", "zx", "zX", "zM", "zR", "zm", "zr", "zn", "zN", "zi",
    "zd", "zD", "zE", "zj", "zk", "[z", "]z",
];

fn gen_text(r: &mut Random, min_lines: usize, max_lines: usize) -> String {
    let count = r.int(min_lines, max_lines);
    let mut lines = Vec::with_capacity(count);
    for i in 0..count {
        if i > 0 && r.chance(0.12) {
            lines.push(if r.chance(0.8) {
                String::new()
            } else {
                (*r.pick(&[" ", "  "])).to_owned()
            });
            continue;
        }
        let indent = if r.chance(0.25) {
            " ".repeat(*r.pick(&[1usize, 2, 4, 8]))
        } else {
            String::new()
        };
        let n = r.int(1, 7);
        let parts: Vec<&str> = (0..n).map(|_| *r.pick(WORDS)).collect();
        let sep = if r.chance(0.85) {
            " "
        } else {
            *r.pick(&["  ", ", ", "."])
        };
        let mut line = format!("{indent}{}", parts.join(sep));
        if r.chance(0.2) {
            line.push_str(r.pick(SENTENCE_ENDS));
            if r.chance(0.5) {
                line.push(' ');
                line.push_str(r.pick(WORDS));
            }
        }
        if r.chance(0.08) {
            line.push(' ');
        }
        lines.push(line);
    }
    lines.join("\n")
}

fn key_of(ch: char) -> String {
    match ch {
        '<' => "<lt>".to_owned(),
        ' ' => "<Space>".to_owned(),
        '|' => "<Bar>".to_owned(),
        '\\' => "<Bslash>".to_owned(),
        _ => ch.to_string(),
    }
}

fn char_of(r: &mut Random, text: &str) -> String {
    let mut chars = Vec::new();
    let mut seen = BTreeSet::new();
    for ch in text.chars() {
        if !ch.is_whitespace() && seen.insert(ch) {
            chars.push(ch);
        }
    }
    let ch = if !chars.is_empty() && r.chance(0.9) {
        *r.pick(&chars)
    } else {
        *r.pick(&['z', ' ', '(', ')'])
    };
    key_of(ch)
}

fn rand_count(r: &mut Random, p: f64, max: usize) -> String {
    if r.chance(p) {
        r.int(1, max).to_string()
    } else {
        String::new()
    }
}

fn with_count(r: &mut Random, cmd: &str, p: f64, max: usize) -> String {
    if cmd.starts_with('0') {
        cmd.to_owned()
    } else {
        format!("{}{cmd}", rand_count(r, p, max))
    }
}

fn find_motion(r: &mut Random, text: &str) -> String {
    format!("{}{}", r.pick(&["f", "F", "t", "T"]), char_of(r, text))
}

fn gen_motion(r: &mut Random, text: &str, screen: bool) -> String {
    let weights = [10.0, 3.0, 1.0, if screen { 1.0 } else { 0.0 }, 0.5];
    match r.weighted(&weights) {
        0 => {
            let m = *r.pick(SIMPLE_MOTIONS);
            with_count(r, m, 0.3, 5)
        }
        1 => format!("{}{}", rand_count(r, 0.2, 3), find_motion(r, text)),
        2 => format!("{}{}", rand_count(r, 0.2, 3), r.pick(&[";", ","])),
        3 => format!("{}{}", rand_count(r, 0.2, 5), r.pick(SCREEN_MOTIONS)),
        _ => format!("{}{}", r.int(1, 12), r.pick(&["G", "<Bar>", "gg", "%"])),
    }
}

fn gen_text_object(r: &mut Random) -> String {
    format!(
        "{}{}{}",
        rand_count(r, 0.15, 3),
        r.pick(&["i", "a"]),
        r.pick(TEXT_OBJECT_KEYS)
    )
}

fn gen_typed(r: &mut Random, rich: bool) -> String {
    let n = r.int(0, 3);
    let mut out = String::new();
    for _ in 0..n {
        if !rich || r.chance(0.6) {
            out.push_str(&r.pick(TYPED_WORDS).replace(' ', "<Space>"));
        } else {
            out.push_str(r.pick(INSERT_KEYS));
        }
    }
    out.push_str("<Esc>");
    out
}

fn operator_cmd(r: &mut Random, target: impl FnOnce(&mut Random) -> String) -> String {
    let op = *r.pick(OPERATORS);
    let reg = if r.chance(0.1) {
        format!("\"{}", r.pick(&["a", "b", "A", "_"]))
    } else {
        String::new()
    };
    let t = if r.chance(0.25) {
        if op.len() == 2 {
            (*r.pick(&[&op[1..], op])).to_owned()
        } else {
            op.to_owned()
        }
    } else {
        target(r)
    };
    let force = if r.chance(0.08) {
        *r.pick(&["v", "V", "<C-v>"])
    } else {
        ""
    };
    let body = format!("{reg}{}{op}{force}{t}", rand_count(r, 0.2, 3));
    if op == "c" {
        format!("{body}{}", gen_typed(r, false))
    } else {
        body
    }
}

fn edit_action(r: &mut Random, text: &str) -> String {
    let kind = r.weighted(&[10.0, 2.0, 2.0]);
    let action = match kind {
        0 => (*r.pick(EDIT_ACTIONS)).to_owned(),
        1 => format!("r{}", char_of(r, text)),
        _ => format!("{}INSERT", r.pick(&["i", "a", "I", "A", "o", "O", "gI"])),
    };
    let prefix = rand_count(r, 0.25, 4);
    let insert = gen_typed(r, false);
    let full = format!("{prefix}{action}").replace("INSERT", &insert);
    if matches!(action.as_str(), "C" | "s" | "S") {
        format!("{full}{insert}")
    } else {
        full
    }
}

fn any_change(r: &mut Random, text: &str) -> String {
    match r.weighted(&[3.0, 3.0, 1.0]) {
        0 => operator_cmd(r, |r| gen_motion(r, text, false)),
        1 => edit_action(r, text),
        _ => operator_cmd(r, gen_text_object),
    }
}

fn normal_step(r: &mut Random, text: &str) -> String {
    if r.chance(0.5) {
        gen_motion(r, text, false)
    } else {
        any_change(r, text)
    }
}

fn visual_or_normal_step(r: &mut Random, text: &str) -> String {
    if r.chance(0.7) {
        visual_cmd(r, text)
    } else {
        normal_step(r, text)
    }
}

fn visual_cmd(r: &mut Random, text: &str) -> String {
    let start = format!("{}{}", rand_count(r, 0.05, 2), r.pick(&["v", "V", "<C-v>"]));
    let n = r.int(0, 4);
    let mut moves = String::new();
    for _ in 0..n {
        match r.weighted(&[6.0, 2.0, 2.0]) {
            0 => moves.push_str(&gen_motion(r, text, false)),
            1 => moves.push_str(&gen_text_object(r)),
            _ => moves.push_str(r.pick(&["o", "O", "$", "gv", "v", "V", "<C-v>"])),
        }
    }
    let op = if r.chance(0.85) {
        (*r.pick(VISUAL_OPS)).to_owned()
    } else if r.chance(0.5) {
        format!("r{}", char_of(r, text))
    } else {
        String::new()
    };
    let insert = if matches!(op.as_str(), "c" | "s" | "C" | "S" | "R" | "I" | "A") {
        gen_typed(r, false)
    } else {
        String::new()
    };
    format!("{start}{moves}{}{op}{insert}", rand_count(r, 0.1, 3))
}

fn gen_pattern(r: &mut Random) -> String {
    let word = *r.pick(SEARCH_WORDS);
    let weights = [
        6.0, 2.0, 1.0, 1.0, 1.0, 1.0, 1.0, 1.0, 1.0, 1.0, 1.0, 1.0, 1.0, 1.0, 1.0, 1.0,
    ];
    match r.weighted(&weights) {
        0 => word.to_owned(),
        1 => format!("\\<{word}\\>"),
        2 => format!("{word}."),
        3 => format!("^{word}"),
        4 => format!("{word}$"),
        5 => "[abc]".to_owned(),
        6 => "\\d\\+".to_owned(),
        7 => format!("\\({word}\\|{}\\)", r.pick(SEARCH_WORDS)),
        8 => format!("{word}\\zs."),
        9 => format!(".\\ze{word}"),
        10 => "\\w\\+".to_owned(),
        11 => "\\s".to_owned(),
        12 => format!("\\c{}", word.to_uppercase()),
        13 => "o\\{2}".to_owned(),
        14 => "a.*b".to_owned(),
        _ => String::new(),
    }
}

fn search_cmd(r: &mut Random) -> String {
    let dir = *r.pick(&["/", "?"]);
    let offset = if r.chance(0.25) {
        format!(
            "{dir}{}",
            r.pick(&["e", "e+1", "e-1", "s", "s+1", "b-1", "+1", "-1", "1"])
        )
    } else {
        String::new()
    };
    format!(
        "{}{dir}{}{offset}<CR>",
        rand_count(r, 0.15, 3),
        gen_pattern(r).replace(' ', "<Space>")
    )
}

fn search_step(r: &mut Random, text: &str) -> String {
    let raw = match r.weighted(&[4.0, 4.0, 1.0, 2.0, 2.0, 2.0, 1.0]) {
        0 => search_cmd(r),
        1 => format!(
            "{}{}",
            rand_count(r, 0.2, 3),
            r.pick(&["n", "N", "*", "#", "g*", "g#"])
        ),
        2 => (*r.pick(&["gd", "gD"])).to_owned(),
        3 => format!("{}{}", r.pick(&["d", "c", "y", "gU"]), search_cmd(r)),
        4 => (*r.pick(&["gn", "gN", "dgn", "cgn", "ygn", "gUgn"])).to_owned(),
        5 => gen_motion(r, text, false),
        _ => ".".to_owned(),
    };
    let trimmed = raw.trim_start_matches(|c: char| c.is_ascii_digit());
    if trimmed.starts_with('c') {
        format!("{raw}{}", gen_typed(r, false))
    } else {
        raw
    }
}

fn fold_step(r: &mut Random, text: &str) -> String {
    match r.weighted(&[4.0, 2.0, 2.0, 6.0, 4.0, 3.0]) {
        0 => {
            let target = if r.weighted(&[3.0, 1.0]) == 0 {
                gen_motion(r, text, false)
            } else {
                gen_text_object(r)
            };
            format!("zf{target}")
        }
        1 => format!("{}zF", rand_count(r, 0.3, 4)),
        2 => format!("{}{}zf", r.pick(&["v", "V"]), gen_motion(r, text, false)),
        3 => format!("{}{}", rand_count(r, 0.2, 3), r.pick(FOLD_COMMANDS)),
        4 => format!(
            "{}{}",
            rand_count(r, 0.3, 3),
            r.pick(&["j", "k", "G", "gg", "w", "b", "}", "{"])
        ),
        _ => {
            let open = format!("o{}", gen_typed(r, false));
            let change = format!("cc{}", gen_typed(r, false));
            r.pick(&[
                "dd", "yy", "p", "P", "dj", ">>", "J", &open, "x", "u", "<C-r>", &change,
            ])
            .to_string()
        }
    }
}

fn insert_step(r: &mut Random, text: &str) -> String {
    match r.weighted(&[5.0, 2.0, 1.0]) {
        0 => format!(
            "{}{}{}",
            rand_count(r, 0.15, 3),
            r.pick(&[
                "i", "a", "I", "A", "o", "O", "gi", "gI", "R", "s", "S", "C", "cc"
            ]),
            gen_typed(r, true)
        ),
        1 => gen_motion(r, text, false),
        _ => (*r.pick(&["u", ".", "x", "dd", "\"ayiw", "yy"])).to_owned(),
    }
}

fn undo_step(r: &mut Random, text: &str) -> String {
    match r.weighted(&[5.0, 2.0, 5.0, 2.0, 1.0, 1.0]) {
        0 => any_change(r, text),
        1 => {
            let start = *r.pick(&["i", "a", "o", "A"]);
            let rich = r.chance(0.3);
            format!("{start}{}", gen_typed(r, rich))
        }
        2 => format!(
            "{}{}",
            rand_count(r, 0.2, 3),
            r.pick(&["u", "<C-r>", "U", "g-", "g+"])
        ),
        3 => gen_motion(r, text, false),
        4 => format!("m{}", r.pick(&["a", "b"])),
        _ => (*r.pick(&["g;", "g,", "\u{60}[", "\u{60}]", "\u{60}.", "'a"])).to_owned(),
    }
}

fn mark_step(r: &mut Random, text: &str) -> String {
    match r.weighted(&[3.0, 4.0, 2.0, 1.0, 3.0, 3.0, 2.0, 1.0]) {
        0 => format!("m{}", r.pick(MARK_NAMES)),
        1 => format!(
            "{}{}",
            r.pick(&["'", "\u{60}", "g'", "g\u{60}"]),
            r.pick(MARK_JUMPS)
        ),
        2 => format!(
            "{}{}{}",
            r.pick(&["d", "y", "c", "gU"]),
            r.pick(&["'", "\u{60}"]),
            r.pick(MARK_JUMPS)
        ),
        3 => format!(
            "{}{}",
            rand_count(r, 0.2, 2),
            r.pick(&["]'", "['", "]\u{60}", "[\u{60}"])
        ),
        4 => any_change(r, text),
        5 => gen_motion(r, text, false),
        6 => format!(
            "{}{}",
            rand_count(r, 0.2, 2),
            r.pick(&["<C-o>", "<Tab>", "g;", "g,"])
        ),
        _ => (*r.pick(&[
            "G", "gg", "50%", "3G", "/foo<CR>", "n", "*", "(", "}", "%", "L",
        ]))
        .to_owned(),
    }
}

fn register_step(r: &mut Random, text: &str) -> String {
    let reg_ch = *r.pick(&["a", "b", "A", "B", "_", "0", "1", "2", "-", "\"", "."]);
    let register = format!("\"{reg_ch}");
    match r.weighted(&[4.0, 4.0, 2.0, 1.0, 2.0, 1.0, 1.0]) {
        0 => format!(
            "{register}{}{}",
            rand_count(r, 0.2, 3),
            r.pick(&[
                "yy", "yw", "yiw", "dd", "dw", "x", "D", "diw", "y$", "dj", "X"
            ])
        ),
        1 => format!(
            "{register}{}{}",
            rand_count(r, 0.2, 3),
            r.pick(&["p", "P", "gp", "gP", "]p"])
        ),
        2 => {
            let change = format!("cw{}", gen_typed(r, false));
            (*r.pick(&["dd", "x", "dw", "yy", "D", &change, "J"])).to_owned()
        }
        3 => format!("{}<C-r>{reg_ch}<Esc>", r.pick(&["i", "a", "o"])),
        4 => gen_motion(r, text, false),
        5 => {
            let register = *r.pick(&["1", "2"]);
            let dots = ".".repeat(r.int(0, 2));
            format!("\"{register}p{dots}")
        }
        _ => {
            let reg = if reg_ch == "." { "\"a" } else { &register };
            format!(
                "v{}{reg}{}",
                gen_motion(r, text, false),
                r.pick(&["y", "d", "p", "P"])
            )
        }
    }
}

fn count_step(r: &mut Random, text: &str) -> String {
    let raw = match r.weighted(&[3.0, 3.0, 2.0, 3.0, 1.0, 1.0, 1.0, 1.0]) {
        0 => format!(
            "{}{}{}{}",
            r.int(1, 12),
            r.pick(&["d", "c", "y", ">", "gU"]),
            r.int(1, 12),
            r.pick(&["w", "j", "k", "l", "e", "b", "$", "G", "}"])
        ),
        1 => format!(
            "{}{}",
            r.int(1, 12),
            r.pick(&[
                "x", "X", "p", "P", "J", "gJ", "~", "<C-a>", "<C-x>", "D", "dd", "yy", ">>",
                "<lt><lt>", "cc", "S", "s"
            ])
        ),
        2 => format!(
            "{}{}{}",
            r.int(1, 12),
            r.pick(&["i", "a", "o", "O", "A", "I"]),
            gen_typed(r, false)
        ),
        3 => format!(
            "{}{}",
            r.int(1, 12),
            r.pick(&[
                "w", "b", "j", "k", "h", "l", "G", "<Bar>", "%", "f", "$", "+", "-", "_", "e", "}",
                ")", "H", "L"
            ])
        ),
        4 => format!("{}r{}", r.int(1, 12), char_of(r, text)),
        5 => format!("{}.", r.int(1, 12)),
        6 => format!(
            "{}{}{}",
            r.int(1, 12),
            r.pick(&["v", "V"]),
            r.pick(&["d", "y", "<Esc>", ">"])
        ),
        _ => format!("\"a{}yy{}\"ap", r.int(1, 12), r.int(1, 12)),
    };
    if raw.ends_with('f') && raw[..raw.len() - 1].chars().all(|c| c.is_ascii_digit()) {
        return format!("{raw}{}", char_of(r, text));
    }
    let after_digits = raw.trim_start_matches(|c: char| c.is_ascii_digit());
    let needs_typed = after_digits == "cc"
        || after_digits == "s"
        || after_digits == "S"
        || (after_digits.starts_with('c')
            && !after_digits.ends_with("<Esc>")
            && after_digits[1..]
                .chars()
                .next()
                .is_some_and(|c| c.is_ascii_digit()));
    if needs_typed {
        format!("{raw}{}", gen_typed(r, false))
    } else {
        raw
    }
}

fn dot_step(r: &mut Random, text: &str) -> String {
    match r.weighted(&[4.0, 2.0, 3.0, 5.0, 1.0, 1.0]) {
        0 => any_change(r, text),
        1 => visual_cmd(r, text),
        2 => gen_motion(r, text, false),
        3 => format!("{}.", rand_count(r, 0.25, 3)),
        4 => {
            let n = r.int(1, 3);
            let tail: String = (0..n).map(|_| *r.pick(&["u.", "."])).collect();
            format!("\"1p{tail}")
        }
        _ => format!(
            "{}{}",
            r.pick(&["A", "o", "i", "cw", "ciw"]),
            gen_typed(r, true)
        ),
    }
}

fn macro_step(r: &mut Random, text: &str) -> String {
    let reg = *r.pick(&["a", "b"]);
    match r.weighted(&[4.0, 1.0, 4.0, 2.0, 1.0, 1.0]) {
        0 => {
            let n = r.int(1, 4);
            let body: String = (0..n).map(|_| normal_step(r, text)).collect();
            format!("q{reg}{body}q")
        }
        1 => format!("q{}{}{}", reg.to_uppercase(), normal_step(r, text), "q"),
        2 => format!("{}@{}", rand_count(r, 0.3, 3), r.pick(&[reg, "@"])),
        3 => normal_step(r, text),
        4 => format!("\"{reg}{}", r.pick(&["p", "yy", "yiw"])),
        _ => format!("q{reg}q"),
    }
}

const MAPPING_LHS: &[(&str, &str)] = &[
    ("n", ","),
    ("n", ",a"),
    ("n", ",ab"),
    ("n", "gz"),
    ("n", "gb"),
    ("n", "<F2>"),
    ("nx", "-"),
    ("x", ","),
    ("o", ","),
    ("o", "il"),
    ("i", "jk"),
    ("i", "jj"),
    ("i", "<F2>"),
    ("n", "j"),
    ("n", "dd"),
    ("n", "x"),
];

fn gen_mappings(r: &mut Random, text: &str) -> Vec<CaseMapping> {
    let n = r.int(1, 4);
    let mut specs: Vec<(&str, &str)> = Vec::new();
    for _ in 0..n {
        let &(modes, lhs) = r.pick(MAPPING_LHS);
        match specs.iter_mut().find(|(_, seen)| *seen == lhs) {
            Some(spec) => spec.0 = modes,
            None => specs.push((modes, lhs)),
        }
    }
    let all_lhs: Vec<&str> = specs.iter().map(|&(_, l)| l).collect();
    specs
        .iter()
        .enumerate()
        .map(|(i, &(modes, lhs))| {
            let rhs = if modes == "i" {
                let mut opts = vec!["<Esc>", "<Esc>l", "X", "<Esc>dd", "<C-o>w", "ab<Left>"];
                opts.extend(&all_lhs);
                (*r.pick(&opts)).to_owned()
            } else if modes == "o" {
                (*r.pick(&["iw", "$", "j", "aw", "<Esc>"])).to_owned()
            } else {
                let parts = r.int(1, 3);
                (0..parts)
                    .map(|_| {
                        if r.chance(0.3) && !all_lhs.is_empty() {
                            (*r.pick(&all_lhs)).to_owned()
                        } else {
                            normal_step(r, text)
                        }
                    })
                    .collect()
            };
            let recursive = all_lhs[i..].iter().any(|&later| rhs.contains(later));
            CaseMapping {
                modes: modes.to_owned(),
                lhs: lhs.to_owned(),
                rhs,
                noremap: recursive || r.chance(0.5),
            }
        })
        .collect()
}

fn mapping_step(r: &mut Random, text: &str, maps: &[CaseMapping]) -> String {
    let m = r.pick(maps).clone();
    match r.weighted(&[5.0, 2.0, 2.0, 2.0, 2.0, 3.0]) {
        0 if m.modes.contains('n') => format!("{}{}", rand_count(r, 0.2, 3), m.lhs),
        1 if m.modes.contains('x') => format!("v{}{}<Esc>", gen_motion(r, text, false), m.lhs),
        2 if m.modes.contains('o') => format!(
            "{}{}{}",
            r.pick(&["d", "y", "c"]),
            m.lhs,
            if r.chance(0.5) { "x<Esc>" } else { "" }
        ),
        3 if m.modes == "i" => format!("i{}{}<Esc>", r.pick(&["a", "j", "jj", "jk", "x"]), m.lhs),
        4 if m.lhs.len() > 1 => {
            let first = &m.lhs[..1];
            format!("{first}{}", r.pick(&["<Esc>", "l", "w"]))
        }
        5 => normal_step(r, text),
        _ => String::new(),
    }
}

const VISUAL_START: &[&str] = &["v", "V", "<C-v>"];

fn select_command(r: &mut Random, text: &str) -> String {
    let start = if r.chance(0.8) {
        (*r.pick(&["gh", "gH", "g<C-h>"])).to_owned()
    } else {
        let start = *r.pick(VISUAL_START);
        format!("{start}{}<C-g>", gen_motion(r, text, false))
    };
    let moves: String = (0..r.int(0, 3))
        .map(|_| match r.weighted(&[5.0, 2.0, 1.0]) {
            0 => (*r.pick(&["<Right>", "<Left>", "<Up>", "<Down>", "<End>", "<Home>"])).to_owned(),
            1 => {
                let motion = gen_motion(r, text, false);
                let object = gen_text_object(r);
                format!(
                    "<C-o>{}",
                    r.pick(&[&motion, &object, "o", "<C-g>", "v", "V", "<C-v>"])
                )
            }
            _ => format!("<C-g>{}<C-g>", gen_motion(r, text, false)),
        })
        .collect();
    let end = match r.weighted(&[5.0, 2.0, 2.0, 1.0, 1.0, 1.0]) {
        0 => {
            let typed = gen_typed(r, false);
            if typed == "<Esc>" {
                "x<Esc>".to_owned()
            } else {
                typed
            }
        }
        1 => (*r.pick(&["<BS>", "<C-h>", "<Del>"])).to_owned(),
        2 => {
            let register = *r.pick(&["a", "b", "\"", "_", "-"]);
            let typed = *r.pick(&["x", "<BS>", "ab"]);
            format!("<C-r>{register}{typed}<Esc>")
        }
        3 => format!("{}<Esc>", r.pick(&["<CR>", "<C-j>"])),
        4 => "<Esc>".to_owned(),
        _ => {
            let op = *r.pick(VISUAL_OPS);
            let typed = if matches!(op, "c" | "s" | "C" | "S" | "R" | "I" | "A") {
                gen_typed(r, false)
            } else {
                String::new()
            };
            format!("<C-g>{op}{typed}")
        }
    };
    format!("{start}{moves}{end}")
}

struct MapCommandSpec {
    modes: &'static str,
    lhs: &'static str,
    remaps: Option<String>,
}

fn reaches(defined: &[MapCommandSpec], rhs: &str, lhs: &str) -> bool {
    let mut seen: BTreeSet<&str> = BTreeSet::new();
    let mut pending = vec![rhs];
    while let Some(keys) = pending.pop() {
        if keys.contains(lhs) {
            return true;
        }
        for d in defined {
            if let Some(remaps) = &d.remaps
                && keys.contains(d.lhs)
                && seen.insert(d.lhs)
            {
                pending.push(remaps);
            }
        }
    }
    false
}

const MAP_COMMAND_LHS: &[&str] = &[
    ",",
    ",a",
    ",ab",
    "-",
    "gz",
    "<F2>",
    "<Space>",
    "x",
    "dd",
    "j",
    "jk",
    "jj",
    "\u{e9}",
    "<Tab>",
    "<Leader>a",
];

fn on_command_line(text: &str) -> String {
    text.replace('<', "<lt>")
}

fn map_rhs(r: &mut Random, modes: &str, text: &str, others: &[&str]) -> String {
    if modes == "c" || modes == "!" {
        return (*r.pick(&["<Esc>", "Q", "<C-o>w", "<C-u>", "<C-h>", "<Nop>"])).to_owned();
    }
    if modes == "i" || modes == "l" {
        let mut choices = vec![
            "<Esc>", "X", "<C-o>w", "ab<Left>", "<C-u>", "<C-h>", "<Nop>",
        ];
        choices.extend(others);
        return (*r.pick(&choices)).to_owned();
    }
    if modes == "o" {
        return (*r.pick(&["iw", "$", "j", "aw", "<Esc>", "<Nop>"])).to_owned();
    }
    let parts: String = (0..r.int(1, 3))
        .map(|_| {
            if r.chance(0.3) && !others.is_empty() {
                (*r.pick(others)).to_owned()
            } else {
                normal_step(r, text)
            }
        })
        .collect();
    if parts.is_empty() {
        "<Nop>".to_owned()
    } else {
        parts
    }
}

fn is_listing_map_command(command: &str) -> bool {
    let mut rest = command;
    if rest.starts_with(|c| "nvxsoilc".contains(c)) {
        rest = &rest[1..];
    }
    let Some(rest) = rest.strip_prefix("map") else {
        return false;
    };
    let rest = rest.strip_prefix('!').unwrap_or(rest);
    rest.strip_prefix(' ')
        .is_some_and(|arg| !arg.chars().any(char::is_whitespace))
}

fn map_command(r: &mut Random, text: &str, defined: &mut Vec<MapCommandSpec>) -> String {
    let modes = *r.pick(&["", "n", "v", "x", "s", "o", "i", "c", "l", "!"]);
    let prefix = if modes == "!" { "" } else { modes };
    let bang = if modes == "!" { "!" } else { "" };
    let buffer = if r.chance(0.2) { "<buffer> " } else { "" };
    let lhs = *r.pick(if modes == "c" || modes == "!" {
        &["<F2>", "<F3>"][..]
    } else {
        MAP_COMMAND_LHS
    });
    let command = match r.weighted(&[6.0, 2.0, 0.5, 1.0]) {
        0 => {
            let mut args = buffer.to_owned();
            for (p, flag) in [
                (0.15, "<nowait> "),
                (0.15, "<silent> "),
                (0.1, "<unique> "),
                (0.05, "<script> "),
            ] {
                if r.chance(p) {
                    args.push_str(flag);
                }
            }
            let others: Vec<&str> = defined.iter().map(|d| d.lhs).collect();
            let remap = !r.chance(0.5);
            let rhs = map_rhs(r, modes, text, &others);
            let remaps = (remap && !reaches(defined, &rhs, lhs)).then(|| rhs.clone());
            let kind = if remaps.is_some() { "map" } else { "noremap" };
            defined.push(MapCommandSpec {
                modes: match modes {
                    "" => "nvo",
                    "!" => "ic",
                    other => other,
                },
                lhs,
                remaps,
            });
            format!("{prefix}{kind}{bang} {args}{lhs} {rhs}")
        }
        1 => {
            let target = if !defined.is_empty() && r.chance(0.8) {
                r.pick(defined).lhs
            } else {
                lhs
            };
            format!("{prefix}unmap{bang} {buffer}{target}")
        }
        2 => format!(
            "{prefix}mapclear{bang}{}",
            if buffer.is_empty() { "" } else { " <buffer>" }
        ),
        _ => {
            let shown = if r.chance(0.5) { lhs } else { "" };
            format!("{prefix}map{bang} {shown}")
        }
    };
    let escape = if is_listing_map_command(&command) {
        "<Esc>"
    } else {
        ""
    };
    format!(":{}<CR>{escape}", on_command_line(&command))
}

fn map_use(r: &mut Random, text: &str, defined: &[MapCommandSpec]) -> String {
    let (modes, lhs) = if !defined.is_empty() && r.chance(0.85) {
        let spec = r.pick(defined);
        (spec.modes, spec.lhs)
    } else {
        ("n", *r.pick(MAP_COMMAND_LHS))
    };
    let modes = if modes.contains("nvo") {
        modes.replacen("nvo", "nxso", 1)
    } else {
        modes.to_owned()
    };
    let modes = if modes.contains('v') {
        modes.replacen('v', "xs", 1)
    } else {
        modes
    };
    let choices: Vec<char> = modes.chars().collect();
    match *r.pick(&choices) {
        'n' => format!("{}{lhs}", rand_count(r, 0.2, 3)),
        'x' => {
            let start = *r.pick(VISUAL_START);
            format!("{start}{}{lhs}<Esc>", gen_motion(r, text, false))
        }
        's' => {
            let start = *r.pick(&["gh", "gH"]);
            format!("{start}{}{lhs}<Esc>", r.pick(&["", "<Right>", "<Down>"]))
        }
        'o' => {
            let op = *r.pick(&["d", "y", "c"]);
            let end = if r.chance(0.5) { "x<Esc>" } else { "<Esc>" };
            format!("{op}{lhs}{end}")
        }
        'i' => {
            let start = *r.pick(&["i", "a", "o"]);
            format!("{start}{}{lhs}<Esc>", r.pick(&["", "a", "j"]))
        }
        'l' => {
            let typed = format!("i{lhs}<C-^>{lhs}<Esc>");
            let find = format!("f{lhs}");
            let replace = format!("r{lhs}");
            let search = format!("/{lhs}<CR>");
            (*r.pick(&[&typed, &find, &replace, &search])).clone()
        }
        'c' => {
            let start = *r.pick(&[":", "/"]);
            format!("{start}{lhs}{}", r.pick(&["<Esc>", "<CR>"]))
        }
        _ => lhs.to_owned(),
    }
}

const SHAPE_LINES: &[&str] = &[
    "",
    "",
    " ",
    "\t",
    "x",
    "a",
    "a b",
    "foo bar  ",
    "\tfoo\tbar",
    "\t\tindented  text\t",
    "  \tmixed indent",
    "caf\u{e9} na\u{ef}ve",
    "\u{65e5}\u{672c}\u{8a9e} \u{30c6}\u{30b9}\u{30c8}",
    "a\u{65e5}b\u{672c}c",
    "(a) [b] {c}",
    "if (x) { y; }",
    "  - item 1",
    "1. 2. 3.",
    "x=0x0F+007-9",
    "tab\there\tthere",
    "end.",
    "...",
    "   ",
];

fn gen_shape_text(r: &mut Random) -> String {
    let lines: Vec<&str> = match r.weighted(&[1.0, 2.0, 6.0, 2.0]) {
        0 => Vec::new(),
        1 => vec![*r.pick(SHAPE_LINES)],
        2 => (0..r.int(2, 6)).map(|_| *r.pick(SHAPE_LINES)).collect(),
        _ => {
            let mut lines: Vec<&str> = (0..r.int(1, 4)).map(|_| *r.pick(SHAPE_LINES)).collect();
            lines.extend(["", ""]);
            lines
        }
    };
    lines.join("\n")
}

const UNICODE_LINES: &[&str] = &[
    "e\u{301} combining",
    "\u{1F600} emoji \u{1F600}x",
    "a\u{1F600}b",
    "n\u{303}o",
    "\u{1F600}",
];

fn gen_unicode_text(r: &mut Random) -> String {
    (0..r.int(1, 3))
        .map(|_| *r.pick(UNICODE_LINES))
        .collect::<Vec<_>>()
        .join("\n")
}

const END_OF_BUFFER: &[&str] = &[
    "G", "G$", "Gk", "GA", "Go", "Gdd", "G$x", "gg", "ggO", "GkJ", "G<C-a>",
];

fn shape_step(r: &mut Random, text: &str) -> String {
    match r.weighted(&[3.0, 4.0, 2.0, 1.0, 2.0, 1.0]) {
        0 => gen_motion(r, text, false),
        1 => any_change(r, text),
        2 => visual_cmd(r, text),
        3 => (*r.pick(END_OF_BUFFER)).to_owned(),
        4 => {
            let count = rand_count(r, 0.3, 3);
            format!(
                "{count}{}",
                r.pick(&["u", "<C-r>", ".", "p", "P", "J", "x", "dd", "yy", "~", ">>"])
            )
        }
        _ => register_step(r, text),
    }
}

fn block_step(r: &mut Random, text: &str) -> String {
    let register = if r.chance(0.5) {
        format!("\"{}", r.pick(&["a", "b", "A", "B"]))
    } else {
        String::new()
    };
    match r.weighted(&[4.0, 3.0, 2.0, 2.0, 2.0, 1.0, 1.0, 1.0]) {
        0 => {
            let motions: String = (0..r.int(1, 3))
                .map(|_| gen_motion(r, text, false))
                .collect();
            let change = format!("c{}", gen_typed(r, false));
            format!(
                "<C-v>{motions}{register}{}",
                r.pick(&["y", "d", "x", &change])
            )
        }
        1 => {
            let count = rand_count(r, 0.3, 3);
            format!(
                "{register}{count}{}",
                r.pick(&["p", "P", "gp", "gP", "]p", "[p"])
            )
        }
        2 => format!(
            "{register}{}",
            r.pick(&["yy", "yiw", "yw", "dd", "dw", "y$"])
        ),
        3 => {
            let motion = gen_motion(r, text, false);
            let action = *r.pick(&["I", "A", "$A", "r", "o", "O"]);
            format!("<C-v>{motion}{action}{}", gen_typed(r, false))
        }
        4 => gen_motion(r, text, false),
        5 => format!("\"{}p", r.pick(&["a", "b"])),
        6 => (*r.pick(&["u", "<C-r>", "."])).to_owned(),
        _ => {
            let motion = gen_motion(r, text, false);
            format!(
                "<C-v>{motion}{}",
                r.pick(&["~", "U", "u", "J", ">", "<lt>"])
            )
        }
    }
}

fn combo_step(r: &mut Random, text: &str) -> String {
    let register = if r.chance(0.2) {
        format!("\"{}", r.pick(&["a", "A", "b", "_", "0"]))
    } else {
        String::new()
    };
    let op = *r.pick(OPERATORS);
    let force = if r.chance(0.1) {
        *r.pick(&["v", "V", "<C-v>"])
    } else {
        ""
    };
    let first_count = rand_count(r, 0.4, 4);
    let second_count = rand_count(r, 0.3, 4);
    let tail = match r.weighted(&[4.0, 3.0, 1.0]) {
        0 => gen_text_object(r),
        1 => gen_motion(r, text, false),
        _ => op[op.len() - 1..].to_owned(),
    };
    let cmd = format!("{register}{first_count}{op}{force}{second_count}{tail}");
    let full = if op == "c" {
        format!("{cmd}{}", gen_typed(r, false))
    } else {
        cmd
    };
    if r.chance(0.25) {
        format!("{full}{}.", rand_count(r, 0.5, 3))
    } else {
        full
    }
}

fn macro_undo_inner(r: &mut Random, text: &str) -> String {
    match r.weighted(&[4.0, 2.0, 2.0, 1.0, 1.0]) {
        0 => any_change(r, text),
        1 => (*r.pick(&["u", "<C-r>", ".", "U", "g-", "g+"])).to_owned(),
        2 => gen_motion(r, text, false),
        3 => visual_cmd(r, text),
        _ => {
            let start = *r.pick(&["i", "o", "A"]);
            format!("{start}{}", gen_typed(r, false))
        }
    }
}

fn macro_undo_step(r: &mut Random, text: &str) -> String {
    let register = *r.pick(&["a", "b"]);
    match r.weighted(&[4.0, 5.0, 2.0, 1.0]) {
        0 => {
            let body: String = (0..r.int(1, 4))
                .map(|_| macro_undo_inner(r, text))
                .collect();
            format!("q{register}{body}q")
        }
        1 => {
            let count = rand_count(r, 0.4, 4);
            format!("{count}@{}", r.pick(&[register, "@"]))
        }
        2 => macro_undo_inner(r, text),
        _ => format!("q{}{}q", register.to_uppercase(), macro_undo_inner(r, text)),
    }
}

fn dot_visual_step(r: &mut Random, text: &str) -> String {
    match r.weighted(&[4.0, 5.0, 2.0, 2.0, 1.0, 1.0]) {
        0 => visual_cmd(r, text),
        1 => format!("{}.", rand_count(r, 0.3, 3)),
        2 => gen_motion(r, text, false),
        3 => any_change(r, text),
        4 => (*r.pick(&["u", "<C-r>", "gv", "1v", "2v"])).to_owned(),
        _ => {
            let register = *r.pick(&["a", "A"]);
            format!("\"{register}{}", r.pick(&["yy", "dd", "x"]))
        }
    }
}

fn append_step(r: &mut Random, text: &str) -> String {
    let name = *r.pick(&["a", "b"]);
    let upper = name.to_uppercase();
    match r.weighted(&[4.0, 3.0, 2.0, 2.0, 1.0, 2.0, 1.0, 1.0]) {
        0 => {
            let register = (*r.pick(&[name, upper.as_str()])).to_owned();
            let count = rand_count(r, 0.2, 3);
            format!(
                "\"{register}{count}{}",
                r.pick(&["yy", "yw", "yiw", "dd", "dw", "x", "y$", "D", "dj", "yG"])
            )
        }
        1 => {
            let count = rand_count(r, 0.2, 3);
            format!("\"{name}{count}{}", r.pick(&["p", "P", "gp", "gP", "]p"]))
        }
        2 => {
            let motion = gen_motion(r, text, false);
            let register = (*r.pick(&[name, upper.as_str()])).to_owned();
            format!("v{motion}\"{register}{}", r.pick(&["y", "d"]))
        }
        3 => {
            let motion = gen_motion(r, text, false);
            let register = (*r.pick(&[name, upper.as_str()])).to_owned();
            format!("V{motion}\"{register}{}", r.pick(&["y", "d", "p"]))
        }
        4 => {
            let motion = gen_motion(r, text, false);
            format!("<C-v>{motion}\"{}y", r.pick(&[name, upper.as_str()]))
        }
        5 => gen_motion(r, text, false),
        6 => (*r.pick(&["u", "<C-r>", "."])).to_owned(),
        _ => format!("@{name}"),
    }
}

fn gen_options(r: &mut Random) -> Map<String, Value> {
    let mut options = Map::new();
    let mut set = |r: &mut Random, name: &str, p: f64, values: &[Value]| {
        if r.chance(p) {
            options.insert(name.to_owned(), r.pick(values).clone());
        }
    };
    let numbers = |values: &[i64]| -> Vec<Value> { values.iter().map(|&v| json!(v)).collect() };
    let strings = |values: &[&str]| -> Vec<Value> { values.iter().map(|&v| json!(v)).collect() };
    set(r, "tabstop", 0.3, &numbers(&[2, 3, 4]));
    set(r, "shiftwidth", 0.4, &numbers(&[0, 1, 2, 3, 4]));
    set(r, "expandtab", 0.35, &[json!(true)]);
    set(r, "softtabstop", 0.2, &numbers(&[2, 4, -1]));
    set(r, "autoindent", 0.35, &[json!(true)]);
    set(r, "smartindent", 0.15, &[json!(true)]);
    set(r, "textwidth", 0.2, &numbers(&[10, 20, 30]));
    set(r, "tildeop", 0.15, &[json!(true)]);
    set(r, "gdefault", 0.1, &[json!(true)]);
    set(r, "joinspaces", 0.2, &[json!(true)]);
    set(r, "startofline", 0.3, &[json!(true)]);
    set(
        r,
        "nrformats",
        0.3,
        &strings(&["", "octal", "alpha", "bin,hex,octal", "unsigned"]),
    );
    set(r, "ignorecase", 0.3, &[json!(true)]);
    set(r, "smartcase", 0.15, &[json!(true)]);
    set(r, "wrapscan", 0.15, &[json!(false)]);
    set(r, "scrolloff", 0.2, &numbers(&[0, 2, 5, 999]));
    set(r, "foldopen", 0.1, &strings(&["", "all"]));
    options
}

fn default_text(r: &mut Random) -> String {
    if r.chance(0.15) {
        gen_text(r, 30, 70)
    } else {
        gen_text(r, 1, 10)
    }
}

fn shape_or_default_text(r: &mut Random) -> String {
    if r.chance(0.5) {
        gen_shape_text(r)
    } else {
        gen_text(r, 1, 10)
    }
}

fn shape_or_small_text(r: &mut Random) -> String {
    if r.chance(0.5) {
        gen_shape_text(r)
    } else {
        gen_text(r, 2, 8)
    }
}

pub const FAMILIES: &[&str] = &[
    "motions",
    "operators",
    "textobjects",
    "counts",
    "registers",
    "marks",
    "undo",
    "visual",
    "insert",
    "dot",
    "macros",
    "folds",
    "search",
    "select",
    "shapes",
    "unicode",
    "blocks",
    "combos",
    "macroundo",
    "dotvisual",
    "append",
    "opts-edit",
    "opts-search",
    "opts-insert",
    "opts-visual",
    "mappings",
    "mapcmds",
];

#[derive(Clone)]
pub struct GeneratedCase {
    pub case: Case,
    pub tokens: Vec<String>,
}

fn steps(r: &mut Random, max: usize, mut step: impl FnMut(&mut Random) -> String) -> Vec<String> {
    let count = r.int(1, max);
    (0..count)
        .map(|_| step(r))
        .filter(|token| !token.is_empty())
        .collect()
}

fn generated(family: &str, text: String, tokens: Vec<String>) -> GeneratedCase {
    GeneratedCase {
        case: Case {
            family: family.to_owned(),
            text,
            keys: tokens.concat(),
            options: None,
            mappings: None,
        },
        tokens,
    }
}

fn generate_mappings_case(r: &mut Random) -> GeneratedCase {
    let text = gen_text(r, 1, 10);
    let maps = gen_mappings(r, &text);
    let tokens = steps(r, 5, |r| mapping_step(r, &text, &maps));
    let mut generated = generated("mappings", text, tokens);
    generated.case.mappings = Some(maps);
    generated
}

fn generate_map_commands_case(r: &mut Random) -> GeneratedCase {
    let text = gen_text(r, 1, 10);
    let mut defined = Vec::new();
    let tokens = steps(r, 8, |r| match r.weighted(&[5.0, 4.0, 1.0]) {
        0 => map_command(r, &text, &mut defined),
        1 => map_use(r, &text, &defined),
        _ => normal_step(r, &text),
    });
    let mut generated = generated("mapcmds", text, tokens);
    if r.chance(0.3) {
        generated.case.options = Some(Map::from_iter([("iminsert".to_owned(), json!(1))]));
    }
    generated
}

fn text_object_step(r: &mut Random, text: &str) -> String {
    match r.weighted(&[4.0, 2.0, 2.0]) {
        0 => operator_cmd(r, gen_text_object),
        1 => {
            let start = *r.pick(VISUAL_START);
            let object = gen_text_object(r);
            let change = format!("c{}", gen_typed(r, false));
            let another = gen_text_object(r);
            format!(
                "{start}{object}{}",
                r.pick(&["", "d", "y", &change, &another, "o"])
            )
        }
        _ => gen_motion(r, text, false),
    }
}

fn run_family(
    r: &mut Random,
    name: &str,
    max: usize,
    text: impl FnOnce(&mut Random) -> String,
    step: impl FnMut(&mut Random, &str) -> String,
) -> GeneratedCase {
    let text = text(r);
    let mut step = step;
    let tokens = steps(r, max, |r| step(r, &text));
    generated(name, text, tokens)
}

fn with_options(mut generated: GeneratedCase, r: &mut Random) -> GeneratedCase {
    generated.case.options = Some(gen_options(r));
    generated
}

/// The case `index` of `family` for `seed`, so a family, seed and index always give the same case.
#[must_use]
pub fn generate_case(family: &str, seed: u64, index: usize) -> GeneratedCase {
    let r = &mut Random::new(family, seed, index);
    match family {
        "motions" => run_family(r, family, 8, default_text, |r, text| {
            if r.chance(0.08) {
                let count = rand_count(r, 0.2, 3);
                format!("{count}{}", r.pick(SCROLLS))
            } else {
                gen_motion(r, text, true)
            }
        }),
        "operators" => run_family(r, family, 5, default_text, |r, text| {
            if r.chance(0.6) {
                any_change(r, text)
            } else {
                gen_motion(r, text, false)
            }
        }),
        "textobjects" => run_family(r, family, 4, default_text, text_object_step),
        "counts" => run_family(r, family, 4, default_text, count_step),
        "registers" => run_family(r, family, 7, default_text, register_step),
        "marks" => run_family(r, family, 8, default_text, mark_step),
        "undo" => run_family(r, family, 8, default_text, undo_step),
        "visual" => run_family(r, family, 4, default_text, visual_or_normal_step),
        "insert" => run_family(r, family, 4, default_text, insert_step),
        "dot" => run_family(r, family, 6, default_text, dot_step),
        "macros" => run_family(r, family, 6, default_text, macro_step),
        "folds" => run_family(r, family, 8, |r| gen_text(r, 4, 30), fold_step),
        "search" => run_family(r, family, 6, default_text, search_step),
        "select" => run_family(r, family, 4, default_text, |r, text| {
            if r.chance(0.7) {
                select_command(r, text)
            } else {
                normal_step(r, text)
            }
        }),
        "shapes" => run_family(r, family, 6, gen_shape_text, shape_step),
        "unicode" => run_family(r, family, 4, gen_unicode_text, shape_step),
        "blocks" => run_family(r, family, 6, shape_or_small_text, block_step),
        "combos" => run_family(r, family, 4, default_text, combo_step),
        "macroundo" => run_family(r, family, 6, default_text, macro_undo_step),
        "dotvisual" => run_family(r, family, 7, default_text, dot_visual_step),
        "append" => run_family(r, family, 7, default_text, append_step),
        "opts-edit" => {
            let base = run_family(r, family, 5, shape_or_default_text, |r, text| {
                if r.chance(0.5) {
                    any_change(r, text)
                } else {
                    shape_step(r, text)
                }
            });
            with_options(base, r)
        }
        "opts-search" => {
            let base = run_family(r, family, 6, default_text, search_step);
            with_options(base, r)
        }
        "opts-insert" => {
            let base = run_family(r, family, 4, shape_or_default_text, insert_step);
            with_options(base, r)
        }
        "opts-visual" => {
            let base = run_family(r, family, 4, default_text, visual_or_normal_step);
            with_options(base, r)
        }
        "mappings" => generate_mappings_case(r),
        "mapcmds" => generate_map_commands_case(r),
        _ => generated(family, String::new(), Vec::new()),
    }
}
