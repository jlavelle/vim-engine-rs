use std::cell::Cell as StdCell;
use std::collections::HashMap;
use std::env;
use std::fmt::Write as _;
use std::fs;
use std::hint::black_box;
use std::path::Path;
use std::process::ExitCode;
use std::rc::Rc;
use std::sync::OnceLock;
use std::time::Instant;

use serde::{Deserialize, Serialize};
use smol_str::SmolStr;
use vim_engine_rs::algebra::regions::LineRegion;
use vim_engine_rs::doc::Doc;
use vim_engine_rs::engine::{ActionOptions, DefaultHost, FoldRange, MapOptions, VimEngine};
use vim_engine_rs::keys::{Key, parse_keys};
use vim_engine_rs::options::OptionValue;
use vim_engine_rs::paint::{Cell, PaintOptions, Style, StyleSpan, Surface, Theme, paint_window};
use vim_engine_rs::parity::{CaseMapping, ENGINE_HEIGHT, ENGINE_WIDTH, case_keys, case_options};
use vim_engine_rs::parity_fuzz::{FAMILIES, Random, generate_case};
use vim_engine_rs::pos::Pos;

const IDENTIFIERS: &[&str] = &[
    "result", "index", "buffer", "cursor", "value", "items", "state", "options", "count", "line",
    "start", "end", "node", "parent", "width", "height", "name", "key", "text", "row",
];

const CALLS: &[&str] = &[
    "compute", "render", "update", "parse", "format", "lookup", "merge", "split", "visit", "apply",
];

const PROSE: &[&str] = &[
    "the",
    "quick",
    "brown",
    "fox",
    "jumps",
    "over",
    "a",
    "lazy",
    "dog",
    "while",
    "editors",
    "wrap",
    "long",
    "lines",
    "and",
    "people",
    "read",
    "them",
    "slowly",
    "because",
    "every",
    "sentence",
    "carries",
    "some",
    "weight",
    "and",
    "none",
    "of",
    "it",
    "matters",
    "to",
    "the",
    "benchmark",
];

fn expression(r: &mut Random) -> String {
    let a = *r.pick(IDENTIFIERS);
    let b = *r.pick(IDENTIFIERS);
    match r.weighted(&[3.0, 2.0, 2.0, 1.0, 1.0]) {
        0 => format!("{}({a}, {b})", r.pick(CALLS)),
        1 => format!("{a} + {b} * {}", r.int(1, 99)),
        2 => format!("{a}.{b}[{}]", r.int(0, 9)),
        3 => format!("\"{a} {b}\""),
        _ => format!("{{ {a}, {b}: {} }}", r.int(100, 999)),
    }
}

fn gen_code(rows: usize, seed: u64) -> String {
    let seed_s = seed.to_string();
    let mut r = Random::from_seeds(&["code", &seed_s]);
    let mut lines: Vec<String> = Vec::with_capacity(rows + 32);
    while lines.len() < rows {
        let len = lines.len();
        lines.push(format!(
            "function {}{len}({}, {}) {{",
            r.pick(CALLS),
            r.pick(IDENTIFIERS),
            r.pick(IDENTIFIERS)
        ));
        let mut depth: usize = 1;
        let body = r.int(4, 30);
        for _ in 0..body {
            let indent = "  ".repeat(depth);
            let roll = r.next_f64();
            if roll < 0.15 && depth < 5 {
                lines.push(format!("{indent}if ({}) {{", expression(&mut r)));
                depth += 1;
            } else if roll < 0.3 && depth > 1 {
                depth -= 1;
                lines.push(format!("{}}}", "  ".repeat(depth)));
            } else if roll < 0.4 {
                lines.push(format!("{indent}return {}", expression(&mut r)));
            } else {
                lines.push(format!(
                    "{indent}const {} = {}",
                    r.pick(IDENTIFIERS),
                    expression(&mut r)
                ));
            }
        }
        while depth > 0 {
            depth -= 1;
            lines.push(format!("{}}}", "  ".repeat(depth)));
        }
        lines.push(String::new());
    }
    lines.truncate(rows);
    lines.join("\n")
}

fn gen_paragraphs(count: usize, seed: u64) -> String {
    let seed_s = seed.to_string();
    let mut r = Random::from_seeds(&["paragraphs", &seed_s]);
    let mut lines: Vec<String> = Vec::with_capacity(count * 2);
    for _ in 0..count {
        let n = r.int(40, 160);
        let mut words: Vec<&str> = Vec::with_capacity(n);
        for _ in 0..n {
            words.push(*r.pick(PROSE));
        }
        lines.push(words.join(" "));
        lines.push(String::new());
    }
    lines.pop();
    lines.join("\n")
}

fn gen_typed_words(count: usize, seed: u64) -> String {
    let seed_s = seed.to_string();
    let mut r = Random::from_seeds(&["typed", &seed_s]);
    let mut text = String::new();
    for i in 0..count {
        text.push_str(r.pick(PROSE));
        text.push(if i % 12 == 11 { '\n' } else { ' ' });
    }
    text
}

struct Message {
    rows: Vec<String>,
    folds: Vec<(usize, usize)>,
}

fn gen_messages(count: usize, seed: u64) -> Vec<Message> {
    let seed_s = seed.to_string();
    let mut r = Random::from_seeds(&["messages", &seed_s]);
    let mut out = Vec::with_capacity(count);
    for i in 0..count {
        let role = if i % 2 == 0 { "user" } else { "assistant" };
        let mut rows = vec![format!("## {role} {i}")];
        let mut folds = Vec::new();
        for _ in 0..r.int(2, 12) {
            let wn = r.int(4, 16);
            let mut words: Vec<&str> = Vec::with_capacity(wn);
            for _ in 0..wn {
                words.push(*r.pick(PROSE));
            }
            rows.push(words.join(" "));
        }
        if r.chance(0.4) {
            let start = rows.len();
            for _ in 0..r.int(5, 40) {
                rows.push(format!("  {}", expression(&mut r)));
            }
            folds.push((start, rows.len() - 1));
        }
        rows.push(String::new());
        out.push(Message { rows, folds });
    }
    out
}

fn bench_theme() -> &'static Theme {
    static THEME: OnceLock<Theme> = OnceLock::new();
    THEME.get_or_init(|| Theme {
        bg: SmolStr::new_static("#000000"),
        text: SmolStr::new_static("#ffffff"),
        gutter: SmolStr::new_static("#555555"),
        current_gutter: SmolStr::new_static("#aaaaaa"),
        current_line: SmolStr::new_static("#111111"),
        non_text: SmolStr::new_static("#333333"),
        accent: SmolStr::new_static("#00aaff"),
        muted: SmolStr::new_static("#777777"),
        fold: SmolStr::new_static("#222222"),
        fold_text: SmolStr::new_static("#999999"),
        color_column: SmolStr::new_static("#1a1a1a"),
        search: SmolStr::new_static("#665500"),
        incsearch: SmolStr::new_static("#aa7700"),
        match_paren: SmolStr::new_static("#444444"),
        yank: SmolStr::new_static("#335533"),
        visual: SmolStr::new_static("#333366"),
        groups: std::collections::HashMap::new(),
    })
}

struct NullSurface {
    cells: usize,
}

impl Surface for NullSurface {
    fn draw_text(&mut self, text: &str, _x: usize, _y: usize, _cell: &Cell) {
        self.cells += text.len();
    }
}

fn word_spans(lines: &[String], first: usize, last: usize) -> Vec<StyleSpan> {
    let base_style = Style {
        fg: Some(SmolStr::new_static("#cccccc")),
        ..Style::default()
    };
    let word_style = Style {
        fg: Some(SmolStr::new_static("#88ccff")),
        ..Style::default()
    };
    let mut out = Vec::with_capacity((last.saturating_sub(first) + 1) * 6);
    for (row, line) in lines
        .iter()
        .enumerate()
        .skip(first)
        .take(last.saturating_sub(first) + 1)
    {
        out.push(StyleSpan {
            row,
            start: 0,
            end: line.len(),
            style: base_style.clone(),
            priority: 0,
        });
        let bytes = line.as_bytes();
        let mut i = 0;
        while i < bytes.len() {
            if bytes[i].is_ascii_lowercase() {
                let start = i;
                while i < bytes.len() && bytes[i].is_ascii_lowercase() {
                    i += 1;
                }
                if i - start >= 5 {
                    out.push(StyleSpan {
                        row,
                        start,
                        end: i,
                        style: word_style.clone(),
                        priority: 1,
                    });
                }
            } else {
                i += 1;
            }
        }
    }
    out
}

fn draw_frame(engine: &mut VimEngine<DefaultHost>, surface: &mut NullSurface) {
    let theme = bench_theme();
    let views = engine.window_views();
    for view in views {
        let mut opts = PaintOptions::new(theme);
        let first_row = view.lines.first().map_or(0, |l| l.row());
        let last_row = view.lines.last().map_or(first_row, |l| l.row());
        let mut precomputed = Some(word_spans(
            engine.core.buffer_by_id(view.buffer_id).doc.lines(),
            first_row,
            last_row,
        ));
        let mut provider = |first: usize, last: usize| -> Vec<StyleSpan> {
            if first == first_row && last == last_row {
                precomputed.take().unwrap_or_default()
            } else {
                precomputed
                    .as_ref()
                    .map(|v| {
                        v.iter()
                            .filter(|s| s.row >= first && s.row <= last)
                            .cloned()
                            .collect()
                    })
                    .unwrap_or_default()
            }
        };
        opts.spans = Some(&mut provider);
        paint_window(surface, engine, &view, &mut opts);
    }
    let cur = engine.core.cursor();
    black_box(engine.screen_position(cur));
    black_box(engine.which_key());
    black_box(engine.mode_label());
    black_box(engine.pending_display());
    black_box(engine.cursor_shape());
    black_box(surface.cells);
}

fn keys_of(notation: &str) -> Vec<Key> {
    parse_keys(notation, "\\")
}

fn new_engine(
    text: &str,
    options: &[(&str, OptionValue)],
    mappings: usize,
) -> VimEngine<DefaultHost> {
    let mut engine = VimEngine::from_text(text);
    for (name, val) in options {
        engine.core.options.set(name, val.clone());
    }
    let letters = b"abcdefghijklmnopqrstuvwxyz";
    for i in 0..mappings {
        let c1 = letters[(i / 26) % 26] as char;
        let c2 = letters[i % 26] as char;
        let lhs = format!("<Space>{c1}{c2}");
        let action = format!("<Plug>(bench-{i})");
        engine.define_action(&action, |_, _| Ok(()), &ActionOptions::default());
        engine
            .map(
                "nx",
                &lhs,
                &action,
                &MapOptions {
                    desc: Some(format!("action {i}")),
                    ..Default::default()
                },
            )
            .expect("bench mappings are valid");
    }
    engine.set_size(120, 40);
    engine
}

fn feed_all_keys(engine: &mut VimEngine<DefaultHost>, keys: &[Key], render: bool) {
    let mut surface = NullSurface { cells: 0 };
    let ticks = Rc::new(StdCell::new(0usize));
    let sub_id = if render {
        let t = Rc::clone(&ticks);
        Some(engine.subscribe(move |_, _| {
            t.set(t.get() + 1);
        }))
    } else {
        None
    };
    let mut seen = 0usize;
    for key in keys {
        engine.feed(key.clone());
        if render {
            let now = ticks.get();
            if now != seen {
                seen = now;
                draw_frame(engine, &mut surface);
            }
        }
    }
    if engine.waiting_for_mapping() {
        engine.timeout();
        if render && ticks.get() != seen {
            draw_frame(engine, &mut surface);
        }
    }
    if let Some(id) = sub_id {
        engine.unsubscribe(id);
    }
}

struct Chat {
    engine: VimEngine<DefaultHost>,
    prompt: usize,
    folds: Vec<FoldRange>,
}

fn chat_regions(prompt: usize, line_count: usize) -> Vec<LineRegion> {
    vec![
        LineRegion::spanning("transcript".to_owned(), 0, prompt.saturating_sub(1), true),
        LineRegion::spanning(
            "prompt".to_owned(),
            prompt,
            line_count.saturating_sub(1),
            false,
        ),
    ]
}

fn make_chat(count: usize) -> Chat {
    let mut rows: Vec<String> = Vec::new();
    let mut folds: Vec<FoldRange> = Vec::new();
    for msg in gen_messages(count, 1) {
        let base = rows.len();
        for (start, end) in msg.folds {
            folds.push(FoldRange {
                start: base + start,
                end: base + end,
                open: None,
            });
        }
        rows.extend(msg.rows);
    }
    let prompt = rows.len();
    rows.push(String::new());
    let text = rows.join("\n");
    let opts = [
        ("wrap", OptionValue::Bool(false)),
        ("foldcolumn", OptionValue::Num(1)),
        ("scrolloff", OptionValue::Num(2)),
        ("timeout", OptionValue::Bool(false)),
    ];
    let mut engine = new_engine(&text, &opts, 100);
    let regs = chat_regions(prompt, engine.core.lines().len());
    let _ = engine.set_regions(&regs);
    engine.define_folds(&folds, false, false);
    let g_keys = keys_of("G");
    feed_all_keys(&mut engine, &g_keys, false);
    Chat {
        engine,
        prompt,
        folds,
    }
}

fn stream_chat(chat: &mut Chat, ticks: usize, mut after_each: impl FnMut(&mut Chat)) {
    let mut row = "assistant:".to_owned();
    chat.engine
        .set_lines(chat.prompt, chat.prompt, std::slice::from_ref(&row));
    chat.prompt += 1;
    for tick in 0..ticks {
        if tick % 10 == 9 {
            row.clear();
            chat.engine
                .set_lines(chat.prompt, chat.prompt, std::slice::from_ref(&row));
            chat.prompt += 1;
        }
        row.push_str(" token");
        chat.engine
            .set_lines(chat.prompt - 1, chat.prompt, std::slice::from_ref(&row));
        after_each(chat);
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct Measurement {
    name: String,
    ops: usize,
    samples: usize,
    median: f64,
    min: f64,
    spread: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct Report {
    label: String,
    date: String,
    results: Vec<Measurement>,
}

struct MeasureOptions {
    min_samples: usize,
    max_samples: usize,
    budget_ms: f64,
}

struct Scenario {
    name: String,
    ops: usize,
    run_once: Box<dyn Fn() -> f64>,
}

fn make_scenario<S>(
    name: impl Into<String>,
    ops: usize,
    setup: impl Fn() -> S + 'static,
    run: impl Fn(&mut S) + 'static,
) -> Scenario {
    Scenario {
        name: name.into(),
        ops,
        run_once: Box::new(move || {
            let mut state = setup();
            let start = Instant::now();
            run(&mut state);
            let elapsed = start.elapsed().as_secs_f64() * 1000.0;
            drop(state);
            elapsed
        }),
    }
}

struct TypingSpec {
    text: String,
    options: Vec<(&'static str, OptionValue)>,
    before: Vec<Key>,
    keys: Vec<Key>,
    mappings: usize,
    render: bool,
}

fn typing_scenario(name: &str, spec: TypingSpec) -> Scenario {
    let ops = spec.keys.len();
    Scenario {
        name: name.to_owned(),
        ops,
        run_once: Box::new(move || {
            let mut engine = new_engine(&spec.text, &spec.options, spec.mappings);
            feed_all_keys(&mut engine, &spec.before, false);
            let start = Instant::now();
            feed_all_keys(&mut engine, &spec.keys, spec.render);
            let elapsed = start.elapsed().as_secs_f64() * 1000.0;
            black_box(engine.core.content_version());
            elapsed
        }),
    }
}

#[allow(
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss
)]
fn quantile(sorted: &[f64], q: f64) -> f64 {
    let at = (sorted.len() - 1) as f64 * q;
    let low = at.floor() as usize;
    let high = at.ceil() as usize;
    sorted[low] + (sorted[high] - sorted[low]) * (at - low as f64)
}

fn measure(s: &Scenario, options: &MeasureOptions) -> Measurement {
    let first = (s.run_once)();
    let slow = first > 500.0;
    let mut warm = first;
    let mut i = 1;
    while !slow && (i < 3 || (warm < 100.0 && i < 20)) {
        warm += (s.run_once)();
        i += 1;
    }
    let min_samples = if slow {
        options.min_samples.min(3)
    } else {
        options.min_samples
    };
    let mut times = if slow { vec![first] } else { Vec::new() };
    let mut spent = if slow { first } else { 0.0 };
    while times.len() < min_samples
        || (times.len() < options.max_samples && spent < options.budget_ms)
    {
        let t = (s.run_once)();
        times.push(t);
        spent += t;
    }
    times.sort_by(f64::total_cmp);
    let median = quantile(&times, 0.5);
    let spread = if median == 0.0 {
        0.0
    } else {
        (quantile(&times, 0.75) - quantile(&times, 0.25)) / 2.0 / median
    };
    Measurement {
        name: s.name.clone(),
        ops: s.ops,
        samples: times.len(),
        median,
        min: times[0],
        spread,
    }
}

fn format_ms(ms: f64) -> String {
    if ms >= 100.0 {
        format!("{ms:.0} ms")
    } else if ms >= 1.0 {
        format!("{ms:.2} ms")
    } else {
        format!("{:.1} \u{00b5}s", ms * 1000.0)
    }
}

fn format_per_op(ms: f64) -> String {
    let us = ms * 1000.0;
    if us >= 1000.0 {
        format!("{:.2} ms", us / 1000.0)
    } else if us >= 10.0 {
        format!("{us:.1} \u{00b5}s")
    } else {
        format!("{us:.2} \u{00b5}s")
    }
}

#[allow(clippy::cast_precision_loss)]
fn format_row(m: &Measurement, baseline: Option<&Measurement>) -> String {
    let mut line = format!(
        "{:<40} {:>10} {:>6} {:>14}",
        m.name,
        format_ms(m.median),
        format!("\u{00b1}{:.0}%", m.spread * 100.0),
        format!("{}/op", format_per_op(m.median / m.ops.max(1) as f64)),
    );
    if let Some(base) = baseline {
        let ratio = base.median / m.median.max(1e-9);
        let noise = 0.05_f64.max(2.0 * (m.spread + base.spread));
        let verdict = if ratio > 1.0 + noise {
            "faster"
        } else if ratio < 1.0 - noise {
            "SLOWER"
        } else {
            ""
        };
        let _ = write!(line, " {:>8} {verdict}", format!("{ratio:.2}x"));
    }
    line
}

const CHAT_SIZE: usize = 1500;

struct PreparedCase {
    text: String,
    options: Vec<(String, OptionValue)>,
    mappings: Vec<CaseMapping>,
    keys: Vec<Key>,
}

#[allow(clippy::too_many_lines)]
fn build_scenarios() -> Vec<Scenario> {
    let big = gen_code(100_000, 1);
    let medium = gen_code(10_000, 1);
    let para_2000 = gen_paragraphs(2000, 1);
    let para_500 = gen_paragraphs(500, 1);
    let typed_text = gen_typed_words(400, 1).replace('\n', "<CR>");
    let typed_line = gen_typed_words(200, 1).replace('\n', " ");
    let middle = "50000G";
    let wrapped = vec![
        ("wrap", OptionValue::Bool(true)),
        ("linebreak", OptionValue::Bool(true)),
    ];
    let fold_opts = vec![
        ("foldmethod", OptionValue::Str("indent".to_owned())),
        ("foldlevel", OptionValue::Num(1)),
    ];

    let mut out = Vec::with_capacity(100);
    let mut add_typing = |name: &str,
                          text: &str,
                          options: Vec<(&'static str, OptionValue)>,
                          before: &str,
                          keys: &str,
                          mappings: usize,
                          render: bool| {
        out.push(typing_scenario(
            name,
            TypingSpec {
                text: text.to_owned(),
                options,
                before: keys_of(before),
                keys: keys_of(keys),
                mappings,
                render,
            },
        ));
    };

    // Motions
    add_typing(
        "motion/j k",
        &big,
        vec![],
        middle,
        &format!("{}{}", "j".repeat(2000), "k".repeat(2000)),
        0,
        false,
    );
    add_typing(
        "motion/w b",
        &big,
        vec![],
        middle,
        &format!("{}{}", "w".repeat(2000), "b".repeat(2000)),
        0,
        false,
    );
    add_typing(
        "motion/e ge",
        &big,
        vec![],
        middle,
        &format!("{}{}", "e".repeat(1000), "ge".repeat(1000)),
        0,
        false,
    );
    add_typing(
        "motion/} {",
        &big,
        vec![],
        middle,
        &format!("{}{}", "}".repeat(500), "{".repeat(500)),
        0,
        false,
    );
    add_typing(
        "motion/f ; $ 0",
        &big,
        vec![],
        middle,
        &"f(;$0j".repeat(500),
        0,
        false,
    );
    add_typing(
        "motion/%",
        &big,
        vec![],
        middle,
        &"$%j".repeat(500),
        0,
        false,
    );
    add_typing(
        "motion/G gg",
        &big,
        vec![],
        "",
        &"Ggg".repeat(500),
        0,
        false,
    );
    add_typing(
        "motion/<C-d> <C-u>",
        &big,
        vec![],
        middle,
        &format!("{}{}", "<C-d>".repeat(500), "<C-u>".repeat(500)),
        0,
        false,
    );
    add_typing(
        "motion/<C-f> <C-b>",
        &big,
        vec![],
        middle,
        &format!("{}{}", "<C-f>".repeat(300), "<C-b>".repeat(300)),
        0,
        false,
    );
    add_typing(
        "motion/H M L zz",
        &big,
        vec![],
        middle,
        &"HMLzzj".repeat(300),
        0,
        false,
    );
    add_typing(
        "motion/counts",
        &big,
        vec![],
        middle,
        &"50j30k".repeat(500),
        0,
        false,
    );
    add_typing(
        "motion/j gj wrapped",
        &para_2000,
        wrapped.clone(),
        "1000G",
        &format!(
            "{}{}{}",
            "j".repeat(500),
            "gj".repeat(1000),
            "gk".repeat(1000)
        ),
        0,
        false,
    );
    add_typing(
        "motion/w wrapped",
        &para_2000,
        wrapped.clone(),
        "1000G",
        &"w".repeat(3000),
        0,
        false,
    );
    add_typing(
        "motion/j with 150 mappings",
        &big,
        vec![],
        middle,
        &"j".repeat(3000),
        150,
        false,
    );

    // Inserts
    add_typing(
        "insert/type",
        &big,
        vec![],
        middle,
        &format!("o{typed_text}<Esc>"),
        0,
        false,
    );
    add_typing(
        "insert/type at top",
        &big,
        vec![],
        "",
        &format!("O{typed_text}<Esc>"),
        0,
        false,
    );
    add_typing(
        "insert/type wrapped",
        &para_2000,
        wrapped.clone(),
        "1001G",
        &format!("A {typed_line}<Esc>"),
        0,
        false,
    );
    add_typing(
        "insert/backspace",
        &big,
        vec![],
        &format!("{middle}o{typed_line}"),
        &"<BS>".repeat(1000),
        0,
        false,
    );
    add_typing(
        "insert/<C-w>",
        &big,
        vec![],
        &format!("{middle}o{typed_line}"),
        &"<C-w>".repeat(150),
        0,
        false,
    );
    add_typing(
        "insert/o Esc",
        &big,
        vec![],
        middle,
        &"oconst x = 1<Esc>".repeat(300),
        0,
        false,
    );
    add_typing(
        "insert/arrows",
        &big,
        vec![],
        &format!("{middle}i"),
        &"<Down><Right><Right>x".repeat(500),
        0,
        false,
    );

    // Edits
    add_typing(
        "edit/dd",
        &big,
        vec![],
        middle,
        &"dd".repeat(1000),
        0,
        false,
    );
    add_typing(
        "edit/dd at top",
        &big,
        vec![],
        "",
        &"dd".repeat(1000),
        0,
        false,
    );
    add_typing(
        "edit/x w",
        &big,
        vec![],
        middle,
        &"xw".repeat(1000),
        0,
        false,
    );
    add_typing(
        "edit/dw .",
        &big,
        vec![],
        middle,
        &format!("dw{}", ".".repeat(1000)),
        0,
        false,
    );
    add_typing("edit/J", &big, vec![], middle, &"J".repeat(500), 0, false);
    add_typing(
        "edit/>> j",
        &big,
        vec![],
        middle,
        &">>j".repeat(1000),
        0,
        false,
    );
    add_typing(
        "edit/yy p",
        &big,
        vec![],
        middle,
        &"yyp".repeat(1000),
        0,
        false,
    );
    add_typing(
        "edit/p 1000 rows",
        &big,
        vec![],
        &format!("{middle}y999j"),
        &"p".repeat(30),
        0,
        false,
    );
    add_typing(
        "edit/ciw",
        &big,
        vec![],
        middle,
        &"ciwname<Esc>w".repeat(500),
        0,
        false,
    );
    add_typing(
        "edit/ci( da{",
        &big,
        vec![],
        middle,
        &format!("{}{}", "f(ci(a, b<Esc>j".repeat(300), "da{".repeat(50)),
        0,
        false,
    );
    add_typing(
        "edit/dap",
        &big,
        vec![],
        middle,
        &"dap".repeat(300),
        0,
        false,
    );
    add_typing(
        "edit/g~~ j",
        &big,
        vec![],
        middle,
        &"g~~j".repeat(1000),
        0,
        false,
    );
    add_typing(
        "edit/r ~",
        &big,
        vec![],
        middle,
        &"rx~~w".repeat(600),
        0,
        false,
    );
    add_typing(
        "edit/<C-a>",
        &big,
        vec![],
        middle,
        &"<C-a>j".repeat(1000),
        0,
        false,
    );
    add_typing(
        "edit/gqap",
        &para_500,
        vec![("textwidth", OptionValue::Num(78))],
        "",
        &"gqap}j".repeat(100),
        0,
        false,
    );
    add_typing(
        "edit/== 2000 rows",
        &big,
        vec![],
        middle,
        "=1999j",
        0,
        false,
    );
    add_typing(
        "edit/V 20000j d",
        &big,
        vec![],
        middle,
        "V20000jd",
        0,
        false,
    );
    add_typing(
        "edit/V 20000j >",
        &big,
        vec![],
        middle,
        "V20000j>",
        0,
        false,
    );
    add_typing(
        "edit/v 20000j y",
        &big,
        vec![],
        middle,
        "v20000jy",
        0,
        false,
    );
    add_typing(
        "edit/<C-v> 2000j I",
        &big,
        vec![],
        middle,
        "<C-v>2000jI// <Esc>",
        0,
        false,
    );
    add_typing(
        "edit/<C-v> 2000j $ A",
        &big,
        vec![],
        middle,
        "<C-v>2000j$A;<Esc>",
        0,
        false,
    );
    add_typing("edit/ggdG", &big, vec![], "", "ggdG", 0, false);

    // Undo
    add_typing(
        "undo/u <C-r> small",
        &big,
        vec![],
        &format!("{middle}{}", "xw".repeat(500)),
        &format!("{}{}", "u".repeat(500), "<C-r>".repeat(500)),
        0,
        false,
    );
    add_typing(
        "undo/u <C-r> rows",
        &big,
        vec![],
        &format!("{middle}{}", "ddj".repeat(300)),
        &format!("{}{}", "u".repeat(300), "<C-r>".repeat(300)),
        0,
        false,
    );
    add_typing(
        "undo/u <C-r> 20000 rows",
        &big,
        vec![],
        &format!("{middle}V20000jd"),
        &"u<C-r>".repeat(3),
        0,
        false,
    );
    add_typing(
        "undo/g- g+",
        &big,
        vec![],
        &format!("{middle}{}", "xw".repeat(300)),
        &format!("{}{}", "g-".repeat(300), "g+".repeat(300)),
        0,
        false,
    );

    // Searches
    add_typing(
        "search/n common",
        &big,
        vec![],
        &format!("{middle}/return<CR>"),
        &"n".repeat(200),
        0,
        false,
    );
    add_typing(
        "search/N common",
        &big,
        vec![],
        &format!("{middle}/return<CR>"),
        &"N".repeat(200),
        0,
        false,
    );
    add_typing(
        "search/rare wraps 10k",
        &format!("{medium}\nconst needle = 1"),
        vec![],
        "5000G",
        &"/needle<CR>gg".repeat(3),
        0,
        false,
    );
    add_typing(
        "search/regex",
        &big,
        vec![("incsearch", OptionValue::Bool(false))],
        &format!("{middle}/\\<re\\w\\+ \\w\\+(<CR>"),
        &"n".repeat(200),
        0,
        false,
    );
    add_typing(
        "search/* #",
        &big,
        vec![],
        &format!("{middle}w"),
        &format!("{}{}", "*".repeat(50), "#".repeat(50)),
        0,
        false,
    );
    add_typing(
        "search/incsearch typing",
        &big,
        vec![("incsearch", OptionValue::Bool(true))],
        middle,
        &"/return lookup(<Esc>".repeat(10),
        0,
        false,
    );
    add_typing(
        "search/missing 10k",
        &medium,
        vec![],
        "5000G",
        "/nowhere<CR>?nowhere<CR>",
        0,
        false,
    );
    add_typing(
        "search/gd",
        &big,
        vec![],
        &format!("{middle}w"),
        &"gd``j".repeat(100),
        0,
        false,
    );

    // Repeats
    add_typing(
        "repeat/1000@a",
        &big,
        vec![],
        &format!("{middle}qaA;<Esc>jq"),
        "1000@a",
        0,
        false,
    );
    add_typing(
        "repeat/@@",
        &big,
        vec![],
        &format!("{middle}qaciwname<Esc>wq@a"),
        &"@@".repeat(500),
        0,
        false,
    );
    add_typing(
        "repeat/. after A",
        &big,
        vec![],
        &format!("{middle}A;<Esc>"),
        &"j.".repeat(1000),
        0,
        false,
    );

    // Folding
    add_typing(
        "fold/indent j k",
        &medium,
        fold_opts.clone(),
        "",
        &format!("{}{}", "j".repeat(1000), "k".repeat(1000)),
        0,
        false,
    );
    add_typing(
        "fold/indent type",
        &medium,
        fold_opts.clone(),
        "5000Gzv",
        &format!("o{typed_line}<Esc>"),
        0,
        false,
    );
    add_typing(
        "fold/indent dd",
        &medium,
        fold_opts.clone(),
        "5000Gzv",
        &"dd".repeat(200),
        0,
        false,
    );
    add_typing(
        "fold/indent zM zR",
        &medium,
        fold_opts.clone(),
        "",
        &"zMzR".repeat(20),
        0,
        false,
    );
    add_typing(
        "fold/indent za zj",
        &medium,
        fold_opts.clone(),
        "",
        &"zazj".repeat(300),
        0,
        false,
    );
    add_typing(
        "fold/indent j k 100k",
        &big,
        fold_opts.clone(),
        middle,
        &"jjk".repeat(300),
        0,
        false,
    );
    add_typing(
        "fold/zf zo zc",
        &big,
        vec![],
        middle,
        &"zf5jzozcj".repeat(300),
        0,
        false,
    );

    // Frames
    add_typing("frame/j", &big, vec![], middle, &"j".repeat(500), 0, true);
    add_typing(
        "frame/type",
        &big,
        vec![],
        middle,
        &format!("o{}<Esc>", &typed_line[..400.min(typed_line.len())]),
        0,
        true,
    );
    add_typing(
        "frame/j wrapped",
        &para_2000,
        wrapped,
        "1000G",
        &"j".repeat(500),
        0,
        true,
    );
    add_typing(
        "frame/j hlsearch",
        &big,
        vec![("hlsearch", OptionValue::Bool(true))],
        &format!("{middle}/const<CR>"),
        &"j".repeat(500),
        0,
        true,
    );
    add_typing(
        "frame/visual j",
        &big,
        vec![],
        &format!("{middle}V"),
        &"j".repeat(500),
        0,
        true,
    );
    let mut nf_opts = fold_opts;
    nf_opts.extend([
        ("number", OptionValue::Bool(true)),
        ("relativenumber", OptionValue::Bool(true)),
        ("foldcolumn", OptionValue::Num(2)),
        ("cursorline", OptionValue::Bool(true)),
    ]);
    add_typing(
        "frame/j numbers folds",
        &medium,
        nf_opts,
        "",
        &"j".repeat(500),
        0,
        true,
    );
    add_typing(
        "frame/leader which-key",
        &big,
        vec![("timeout", OptionValue::Bool(false))],
        middle,
        &"<Space>a<Esc>".repeat(300),
        150,
        true,
    );

    // Hosting
    let big_for_new = big.clone();
    out.push(make_scenario(
        "host/new engine",
        1,
        move || big_for_new.clone(),
        |text| {
            black_box(new_engine(text, &[], 0));
        },
    ));
    let med_for_set = medium.clone();
    let big_for_set = big.clone();
    out.push(make_scenario(
        "host/setBufferText",
        1,
        move || (new_engine(&med_for_set, &[], 0), big_for_set.clone()),
        |(eng, text)| {
            let _ = eng.set_buffer_text(text);
        },
    ));
    let big_for_text = big.clone();
    out.push(make_scenario(
        "host/text() after edits",
        300,
        move || new_engine(&big_for_text, &[], 0),
        |eng| {
            let x = Key::new_static("x");
            for _ in 0..300 {
                eng.feed(x.clone());
                black_box(eng.core.text_str());
            }
        },
    ));
    let big_for_paste = big.clone();
    let paste_5k = gen_code(5000, 2);
    out.push(make_scenario(
        "host/paste 5000 rows",
        1,
        move || (new_engine(&big_for_paste, &[], 0), paste_5k.clone()),
        |(eng, text)| {
            eng.paste(text);
        },
    ));
    let med_for_append = medium.clone();
    out.push(make_scenario(
        "host/appendLines",
        2000,
        move || new_engine(&med_for_append, &[], 0),
        |eng| {
            for i in 0..2000 {
                eng.append_lines(&[format!("row {i}")]);
            }
        },
    ));

    out.push(make_scenario(
        "host/chat load",
        1,
        || (),
        |()| {
            black_box(make_chat(CHAT_SIZE).prompt);
        },
    ));
    out.push(make_scenario(
        "host/chat stream setLines",
        2000,
        || make_chat(CHAT_SIZE),
        |c| {
            stream_chat(c, 2000, |_| {});
        },
    ));
    out.push(make_scenario(
        "host/chat stream refresh",
        500,
        || make_chat(CHAT_SIZE),
        |c| {
            stream_chat(c, 500, |c| {
                let _ = c.engine.set_regions(&[]);
                let regs = chat_regions(c.prompt, c.engine.core.lines().len());
                let _ = c.engine.set_regions(&regs);
                c.engine.define_folds(&c.folds, false, false);
            });
        },
    ));
    out.push(make_scenario(
        "host/chat stream frames",
        500,
        || make_chat(CHAT_SIZE),
        |c| {
            let mut surface = NullSurface { cells: 0 };
            let mut last_ver = c.engine.core.content_version();
            stream_chat(c, 500, |c| {
                if c.engine.core.content_version() != last_ver {
                    last_ver = c.engine.core.content_version();
                    draw_frame(&mut c.engine, &mut surface);
                }
                c.engine.scroll_to_end();
                if c.engine.core.content_version() != last_ver {
                    last_ver = c.engine.core.content_version();
                    draw_frame(&mut c.engine, &mut surface);
                }
            });
        },
    ));
    let chat_type_keys = keys_of(&format!(
        "i{}<Esc>",
        &typed_line[..398.min(typed_line.len())]
    ));
    out.push(make_scenario(
        "host/chat type in prompt",
        400,
        || make_chat(CHAT_SIZE).engine,
        move |eng| {
            feed_all_keys(eng, &chat_type_keys, false);
        },
    ));
    let chat_jk_keys = keys_of(&format!("{}{}", "k".repeat(1000), "j".repeat(1000)));
    out.push(make_scenario(
        "host/chat j k over folds",
        2000,
        || make_chat(CHAT_SIZE).engine,
        move |eng| {
            feed_all_keys(eng, &chat_jk_keys, false);
        },
    ));
    let chat_fold_keys = keys_of(&format!("{}{}", "ggGzRzM".repeat(50), "gg".repeat(25)));
    out.push(make_scenario(
        "host/chat gg G zR zM",
        400,
        || make_chat(CHAT_SIZE).engine,
        move |eng| {
            feed_all_keys(eng, &chat_fold_keys, false);
        },
    ));
    let big_for_sp = big.clone();
    out.push(make_scenario(
        "host/screenPosition",
        4000,
        move || new_engine(&big_for_sp, &[], 0),
        |eng| {
            for i in 0..4000 {
                black_box(eng.screen_position(Pos::new(i % 40, i % 7)));
            }
        },
    ));

    // Parity families
    for &fam in FAMILIES {
        let prepared: Vec<PreparedCase> = (0..300)
            .map(|idx| {
                let c = generate_case(fam, 1, idx).case;
                let opts: Vec<(String, OptionValue)> = case_options(&c).into_iter().collect();
                let keys = case_keys(&c);
                PreparedCase {
                    text: c.text,
                    options: opts,
                    mappings: c.mappings.unwrap_or_default(),
                    keys,
                }
            })
            .collect();
        out.push(Scenario {
            name: format!("parity/{fam}"),
            ops: 300,
            run_once: Box::new(move || {
                let start = Instant::now();
                for c in &prepared {
                    let mut engine = VimEngine::from_text(&c.text);
                    for (name, val) in &c.options {
                        engine.core.options.set(name, val.clone());
                    }
                    for m in &c.mappings {
                        engine
                            .map(
                                &m.modes,
                                &m.lhs,
                                &m.rhs,
                                &MapOptions {
                                    noremap: m.noremap,
                                    ..Default::default()
                                },
                            )
                            .expect("bench mappings are valid");
                    }
                    engine.set_size(ENGINE_WIDTH, ENGINE_HEIGHT);
                    feed_all_keys(&mut engine, &c.keys, false);
                    black_box(engine.core.cursor());
                }
                start.elapsed().as_secs_f64() * 1000.0
            }),
        });
    }

    out
}

#[allow(clippy::cast_precision_loss)]
fn main() -> ExitCode {
    let args: Vec<String> = env::args().skip(1).collect();
    let mut quick = false;
    let mut list = false;
    let mut save_path: Option<String> = None;
    let mut compare_path: Option<String> = None;
    let mut filters: Vec<String> = Vec::new();

    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--quick" => quick = true,
            "--list" => list = true,
            "--save" => {
                i += 1;
                save_path = args.get(i).cloned();
            }
            "--compare" => {
                i += 1;
                compare_path = args.get(i).cloned();
            }
            "-h" | "--help" => {
                println!(
                    "usage: bench [--quick] [--list] [--save PATH] [--compare PATH] [filter ...]"
                );
                return ExitCode::SUCCESS;
            }
            other => filters.push(other.to_owned()),
        }
        i += 1;
    }

    let scenarios = build_scenarios();
    let selected: Vec<&Scenario> = scenarios
        .iter()
        .filter(|s| filters.is_empty() || filters.iter().any(|f| s.name.contains(f.as_str())))
        .collect();

    if selected.is_empty() {
        eprintln!("No scenario matches {filters:?}");
        return ExitCode::FAILURE;
    }

    if list {
        for s in &selected {
            println!("{}", s.name);
        }
        return ExitCode::SUCCESS;
    }

    let baseline: Option<HashMap<String, Measurement>> = compare_path.as_ref().map(|p| {
        let raw = fs::read_to_string(p).expect("read baseline report");
        let rep: Report = serde_json::from_str(&raw).expect("parse baseline report");
        rep.results
            .into_iter()
            .map(|m| (m.name.clone(), m))
            .collect()
    });

    let opts = if quick {
        MeasureOptions {
            min_samples: 3,
            max_samples: 3,
            budget_ms: 0.0,
        }
    } else {
        MeasureOptions {
            min_samples: 7,
            max_samples: 25,
            budget_ms: 1500.0,
        }
    };

    let header = if baseline.is_some() {
        format!(
            "{:<40} {:>10} {:>6} {:>14} {:>8}",
            "scenario", "median", "spread", "per op", "speedup"
        )
    } else {
        format!(
            "{:<40} {:>10} {:>6} {:>14}",
            "scenario", "median", "spread", "per op"
        )
    };
    println!("{header}");

    let mut results = Vec::with_capacity(selected.len());
    for s in selected {
        let m = measure(s, &opts);
        let base = baseline.as_ref().and_then(|b| b.get(&m.name));
        println!("{}", format_row(&m, base));
        results.push(m);
    }

    if let Some(base) = &baseline {
        let ratios: Vec<f64> = results
            .iter()
            .filter_map(|m| {
                base.get(&m.name)
                    .map(|b| (b.median / m.median.max(1e-9)).ln())
            })
            .collect();
        if !ratios.is_empty() {
            let mean = (ratios.iter().sum::<f64>() / ratios.len() as f64).exp();
            println!(
                "\ngeometric mean speedup over {}: {mean:.2}x ({} scenarios)",
                compare_path.as_deref().unwrap_or("baseline"),
                ratios.len()
            );
        }
    }

    if let Some(path) = save_path {
        if let Some(parent) = Path::new(&path).parent()
            && !parent.as_os_str().is_empty()
        {
            let _ = fs::create_dir_all(parent);
        }
        let report = Report {
            label: path.clone(),
            date: String::new(),
            results,
        };
        let json = serde_json::to_string_pretty(&report).expect("serialize report");
        fs::write(&path, format!("{json}\n")).expect("write report");
        println!("\nsaved {path}");
    }

    ExitCode::SUCCESS
}
