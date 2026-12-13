mod common;

use std::cell::RefCell;
use std::rc::Rc;

use common::{GridSurface, editor, editor_with, keys, test_theme};
use smol_str::SmolStr;
use vim_engine_rs::algebra::folds::to_folds;
use vim_engine_rs::engine::{
    ActionOptions, BufferId, EngineConfig, EngineCore, FoldRange, Host, MapOptions, RowSpan,
    VimEngine, VimError, VimResult,
};
use vim_engine_rs::options::OptionValue;
use vim_engine_rs::paint::{
    FoldDrawn, FoldLine, Overlay, PaintOptions, Painted, Style, StyleSpan, TextSpan, Theme,
    paint_window,
};
use vim_engine_rs::parser::{ActionArgument, CommandKind};
use vim_engine_rs::pos::Pos;

#[test]
fn custom_actions_and_subscribers() {
    let mut e = editor("abc");
    let seen = Rc::new(RefCell::new(Vec::new()));
    let s = Rc::clone(&seen);
    e.define_action(
        "]x",
        move |eng, cmd| {
            s.borrow_mut().push((cmd.count, cmd.register));
            let cur = eng.core.cursor();
            eng.replace(cur, cur, "!")
        },
        &ActionOptions {
            repeatable: true,
            ..Default::default()
        },
    );
    keys(&mut e, "\"a3]x");
    assert_eq!(*seen.borrow(), vec![(Some(3), Some('a'))]);
    keys(&mut e, "l.");
    assert_eq!(e.core.text(), "!!abc");
    assert_eq!(seen.borrow().len(), 2);

    let mut e = editor("abc");
    let args = Rc::new(RefCell::new(Vec::new()));
    let a1 = Rc::clone(&args);
    e.define_action(
        "<C-w>",
        move |_, cmd| {
            if let CommandKind::Action { arg, .. } = &cmd.kind {
                a1.borrow_mut().push(arg.clone());
            }
            Ok(())
        },
        &ActionOptions {
            argument: Some(ActionArgument::Key),
            ..Default::default()
        },
    );
    let a2 = Rc::clone(&args);
    e.define_action(
        "x",
        move |_, _| {
            a2.borrow_mut().push(Some("not a delete".to_owned()));
            Ok(())
        },
        &ActionOptions::default(),
    );
    keys(&mut e, "<C-w><C-l>x");
    assert_eq!(
        *args.borrow(),
        vec![Some("<C-l>".to_owned()), Some("not a delete".to_owned())]
    );
    assert_eq!(e.core.text(), "abc");

    // <Plug> behind leader mapping
    let mut e = editor("one\ntwo");
    let answered = Rc::new(RefCell::new(0usize));
    let ans = Rc::clone(&answered);
    e.define_action(
        "<Plug>(answer)",
        move |_, _| {
            *ans.borrow_mut() += 1;
            Ok(())
        },
        &ActionOptions::default(),
    );
    e.map("n", "<Space>y", "<Plug>(answer)", &MapOptions::default())
        .unwrap();
    e.feed(" ");
    assert!(e.core.waiting_for_mapping());
    e.feed("y");
    assert_eq!(*answered.borrow(), 1);
    e.feed(" ");
    e.timeout();
    assert_eq!(e.core.cursor(), Pos::new(0, 1));

    // Visual action & normal-only action
    let mut e = editor("abc def");
    let spans = Rc::new(RefCell::new(Vec::<Vec<RowSpan>>::new()));
    let sp = Rc::clone(&spans);
    e.define_action(
        "<Plug>(show)",
        move |eng, _| {
            sp.borrow_mut().push(eng.selection_spans());
            Ok(())
        },
        &ActionOptions {
            normal: true,
            visual: true,
            ..Default::default()
        },
    );
    e.map("x", "S", "<Plug>(show)", &MapOptions::default())
        .unwrap();
    let sp2 = Rc::clone(&spans);
    e.define_action(
        "Q",
        move |_, _| {
            sp2.borrow_mut().push(Vec::new());
            Ok(())
        },
        &ActionOptions::default(),
    );
    keys(&mut e, "veS");
    assert_eq!(
        *spans.borrow(),
        vec![vec![RowSpan {
            row: 0,
            start: 0,
            end: 3
        }]]
    );
    keys(&mut e, "Q");
    assert_eq!(spans.borrow().len(), 1);

    // Subscribers
    let mut e = editor("abc");
    let calls = Rc::new(RefCell::new(0usize));
    let c = Rc::clone(&calls);
    let id = e.subscribe(move |_, _| *c.borrow_mut() += 1);
    keys(&mut e, "ll");
    assert_eq!(*calls.borrow(), 2);
    e.unsubscribe(id);
    keys(&mut e, "h");
    assert_eq!(*calls.borrow(), 2);
}

struct MultiBufHost;

impl Host for MultiBufHost {
    fn show_buffer(&mut self, core: &mut EngineCore, buffer_id: BufferId) -> bool {
        if !core.buffers.contains_key(&buffer_id) {
            return false;
        }
        core.window_mut().buffer_id = buffer_id;
        true
    }
}

struct ReadOnlyHost;

impl Host for ReadOnlyHost {
    fn check_modifiable(&self, _core: &EngineCore, _buffer_id: BufferId) -> VimResult {
        Err(VimError::read_only_msg("E21: Cannot make changes"))
    }
}

#[test]
fn host_multi_buffer_and_read_only() {
    let mut host = VimEngine::with_host(EngineConfig::with_text("a\nb"), MultiBufHost);
    let first = host.core.buffer_id();
    let other = host.core.create_buffer("x\ny\nz");
    host.core.window_mut().buffer_id = other;
    host.feed_all(["j", "m", "A"]);
    host.core.window_mut().buffer_id = first;
    host.feed_all(["'", "A"]);
    assert_eq!(host.core.buffer_id(), other);
    assert_eq!(host.core.cursor(), Pos::new(1, 0));

    let mut ro = VimEngine::with_host(EngineConfig::with_text("abc"), ReadOnlyHost);
    ro.feed("x");
    assert_eq!(ro.core.lines(), &["abc".to_owned()]);
    assert!(
        ro.core
            .message
            .as_ref()
            .is_some_and(|m| m.text.contains("E21"))
    );
}

#[test]
fn painting_numbers_folds_spans_and_visual() {
    let theme = test_theme();
    let mut e = editor_with(
        "one\ntwo\nthree\nfour",
        &[("relativenumber", OptionValue::Bool(false))],
    );
    e.set_size(20, 5);
    keys(&mut e, "jzfj");
    let view = e.window_views().pop().unwrap();
    let mut g = GridSurface::new(20, 5);
    paint_window(&mut g, &mut e, &view, &mut PaintOptions::new(&theme));
    assert_eq!(
        g.rows(),
        vec![
            "  1 one             ",
            "  2 +--  2 lines: tw",
            "  4 four            ",
            "    ~               ",
            "    ~               ",
        ]
    );

    let mut e = editor_with(
        "abc def",
        &[
            ("number", OptionValue::Bool(false)),
            ("relativenumber", OptionValue::Bool(false)),
            ("cursorline", OptionValue::Bool(false)),
        ],
    );
    e.set_size(10, 1);
    keys(&mut e, "wve");
    let view = e.window_views().pop().unwrap();
    let mut g = GridSurface::new(10, 1);
    let mut spans_fn = |_, _| {
        vec![StyleSpan {
            row: 0,
            start: 0,
            end: 3,
            style: Style {
                bg: Some(SmolStr::new_static("keyword")),
                ..Default::default()
            },
            priority: 0,
        }]
    };
    let mut opts = PaintOptions::new(&theme);
    opts.spans = Some(&mut spans_fn);
    paint_window(&mut g, &mut e, &view, &mut opts);
    assert_eq!(
        &g.bgs[0][0..7],
        &[
            "keyword", "keyword", "keyword", "bg", "visual", "visual", "visual"
        ]
    );
}

#[test]
fn set_lines_below_a_closed_fold_leaves_the_fold_in_insert_and_replace_mode() {
    for (start_keys, label) in [("i", "Insert"), ("R", "Replace")] {
        for rows in [vec!["x"], vec!["x", "y"]] {
            let mut e = editor("a\nb\nc\nd");
            e.define_folds(
                &[FoldRange {
                    start: 0,
                    end: 1,
                    open: Some(false),
                }],
                false,
                false,
            );
            e.core.set_cursor(Pos::new(3, 0));
            keys(&mut e, start_keys);
            let rows: Vec<String> = rows.into_iter().map(str::to_owned).collect();
            e.set_lines(2, 2, &rows);
            assert_eq!(
                &e.core.lines()[2..2 + rows.len()],
                rows.as_slice(),
                "{label}"
            );
            let folds = to_folds(&e.folds_of());
            assert_eq!(folds.len(), 1, "{label}");
            assert_eq!(
                (folds[0].start, folds[0].end, folds[0].closed),
                (0, 1, true),
                "{label}"
            );
        }
    }
}

#[test]
fn enter_typed_at_the_end_of_a_fold_in_insert_mode_still_joins_the_new_row() {
    let mut e = editor("a\nb\nc");
    e.define_folds(
        &[FoldRange {
            start: 0,
            end: 1,
            open: Some(true),
        }],
        false,
        false,
    );
    keys(&mut e, "jA<CR>x<Esc>");
    assert_eq!(e.core.lines(), ["a", "b", "x", "c"]);
    let folds = to_folds(&e.folds_of());
    assert_eq!((folds[0].start, folds[0].end), (0, 2));
}

proptest::proptest! {
    #[test]
    fn the_windows_top_row_stays_inside_the_buffer_after_the_host_replaces_rows(
        count in 1usize..60,
        a in 0usize..60,
        b in 0usize..60,
        rows in proptest::collection::vec("[a-z]{0,3}", 0..5),
    ) {
        let text = (0..count).map(|i| format!("line {i}")).collect::<Vec<_>>().join("\n");
        let mut e = editor(&text);
        e.set_size(40, 10);
        keys(&mut e, "G");
        e.set_lines(a.min(b), a.max(b), &rows);
        proptest::prop_assert!(e.core.top() < e.core.lines().len());
    }
}

#[derive(Debug, Clone)]
enum HostStep {
    Keys(&'static str),
    SetLines(usize, usize, Vec<String>),
}

fn host_step() -> impl proptest::strategy::Strategy<Value = HostStep> {
    use proptest::prelude::*;
    prop_oneof![
        prop::sample::select(vec![
            "dd",
            "o<CR>new<Esc>",
            "x",
            "p",
            "u",
            "<C-r>",
            "J",
            "ifoo<Esc>",
            "j",
            "k",
            "G",
            "gg",
            "3j",
            "yyP",
        ])
        .prop_map(HostStep::Keys),
        (
            0usize..12,
            0usize..12,
            proptest::collection::vec(
                prop::sample::select(vec!["h".to_owned(), String::new()]),
                0..=3
            )
        )
            .prop_map(|(from, to, rows)| HostStep::SetLines(from, to, rows)),
    ]
}

fn run_host_steps(e: &mut vim_engine_rs::engine::VimEngine, steps: &[HostStep]) {
    for step in steps {
        match step {
            HostStep::Keys(k) => keys(e, k),
            HostStep::SetLines(from, to, rows) => e.set_lines(*from.min(to), *from.max(to), rows),
        }
    }
}

proptest::proptest! {
    #[test]
    fn rows_outside_those_changed_since_a_changedtick_are_as_they_were_then(
        before in proptest::collection::vec(host_step(), 0..=8),
        after in proptest::collection::vec(host_step(), 0..=8),
    ) {
        let text = (0..8).map(|i| format!("row {i}")).collect::<Vec<_>>().join("\n");
        let mut e = editor(&text);
        run_host_steps(&mut e, &before);
        let tick = e.core.buffer().changedtick;
        let old = e.core.lines().to_vec();
        run_host_steps(&mut e, &after);
        let lines = e.core.lines().to_vec();
        let (first, below) = e.rows_changed_since(tick).unwrap();
        proptest::prop_assert!(first + below <= lines.len());
        proptest::prop_assert_eq!(&lines[..first], &old[..first]);
        proptest::prop_assert_eq!(&lines[lines.len() - below..], &old[old.len() - below..]);
    }
}

#[test]
fn no_rows_changed_since_the_current_changedtick_and_the_engine_forgets_changes_long_past() {
    let mut e = editor("a\nb\nc");
    let tick = e.core.buffer().changedtick;
    assert_eq!(e.rows_changed_since(tick), Some((3, 0)));
    keys(&mut e, "jx");
    assert_eq!(e.rows_changed_since(tick), Some((1, 1)));
    for _ in 0..100 {
        keys(&mut e, "ix<Esc>");
    }
    assert_eq!(e.rows_changed_since(tick), None);
}

fn plain_editor(text: &str, width: usize, height: usize) -> vim_engine_rs::engine::VimEngine {
    let mut e = editor_with(
        text,
        &[
            ("number", OptionValue::Bool(false)),
            ("relativenumber", OptionValue::Bool(false)),
            ("cursorline", OptionValue::Bool(false)),
        ],
    );
    e.set_size(width, height);
    e
}

fn paint_with<'a>(
    e: &mut vim_engine_rs::engine::VimEngine,
    (width, height): (usize, usize),
    theme: &'a Theme,
    configure: impl FnOnce(&mut PaintOptions<'a>),
) -> (GridSurface, Painted) {
    let view = e.window_views().pop().unwrap();
    let mut g = GridSurface::new(width, height);
    let mut opts = PaintOptions::new(theme);
    configure(&mut opts);
    let painted = paint_window(&mut g, e, &view, &mut opts);
    (g, painted)
}

fn overlay(row: usize, start: usize, end: usize, text: &str, until: Option<f64>) -> Overlay {
    Overlay {
        row,
        start,
        end,
        text: text.to_owned(),
        until,
    }
}

#[test]
fn a_yanks_highlight_goes_away_when_the_text_changes() {
    let theme = test_theme();
    let mut e = plain_editor("one\ntwo", 10, 2);
    keys(&mut e, "jyy");
    let (yanked, _) = paint_with(&mut e, (10, 2), &theme, |_| {});
    assert_eq!(&yanked.bgs[1][..3], ["yank", "yank", "yank"]);
    keys(&mut e, "dd");
    let (deleted, _) = paint_with(&mut e, (10, 2), &theme, |_| {});
    assert_eq!(&deleted.bgs[0][..3], ["bg", "bg", "bg"]);
}

struct Recorder(String);

impl vim_engine_rs::paint::Surface for Recorder {
    fn draw_text(&mut self, text: &str, _x: usize, _y: usize, _cell: &vim_engine_rs::paint::Cell) {
        self.0.push_str(text);
    }
}

#[test]
fn unprintable_characters_show_as_vim_shows_them_and_a_combining_character_with_its_base() {
    let mut e = plain_editor("a\x7fb\u{85}c\u{200b}de\u{301}f", 20, 1);
    let theme = test_theme();
    let view = e.window_views().pop().unwrap();
    let mut recorder = Recorder(String::new());
    paint_window(&mut recorder, &mut e, &view, &mut PaintOptions::new(&theme));
    assert!(recorder.0.starts_with("a^?b<85>c<200b>de\u{301}f "));
}

#[test]
fn an_overlay_shows_in_place_of_the_text_it_covers_in_its_styles_and_leaves_the_buffer_as_it_was() {
    let theme = test_theme();
    let mut e = plain_editor("- run  9s\nnext", 10, 2);
    keys(&mut e, "wve");
    let mut overlays = |_, _| {
        vec![
            overlay(0, 0, 1, "*", Some(200.0)),
            overlay(1, 0, 1, "n", Some(f64::NAN)),
            overlay(0, 6, 9, "10s", Some(1000.0)),
        ]
    };
    let (g, painted) = paint_with(&mut e, (10, 2), &theme, |opts| {
        opts.overlays = Some(&mut overlays);
    });
    assert_eq!(g.rows(), ["* run 10s ", "next      "]);
    assert_eq!(&g.bgs[0][1..6], ["bg", "visual", "visual", "visual", "bg"]);
    assert_eq!(e.core.lines(), ["- run  9s", "next"]);
    assert_eq!(painted.until, Some(200.0));
}

#[test]
fn an_overlay_on_a_closed_folds_first_row_shows_in_its_fold_text() {
    let theme = test_theme();
    let mut e = editor_with(
        "- one\ntwo\nthree",
        &[
            ("number", OptionValue::Bool(false)),
            ("relativenumber", OptionValue::Bool(false)),
        ],
    );
    e.set_size(20, 2);
    keys(&mut e, "zfj");
    let mut overlays = |_, _| vec![overlay(0, 0, 1, "*", Some(5.0))];
    let mut fold_text = |start: usize, end: usize, _level: usize, text: &str| {
        FoldDrawn::Text(format!("{text} ({})", end - start + 1))
    };
    let (g, painted) = paint_with(&mut e, (20, 2), &theme, |opts| {
        opts.overlays = Some(&mut overlays);
        opts.fold_text = Some(&mut fold_text);
    });
    assert_eq!(g.rows()[0], "* one (2)···········");
    assert_eq!(painted.until, Some(5.0));
}

#[test]
fn a_fold_lines_style_spans_and_fill_colour_the_parts_of_a_closed_fold_they_cover() {
    let theme = test_theme();
    let mut e = plain_editor("one\ntwo\nthree", 10, 2);
    keys(&mut e, "zfj");
    let background = |bg: &str| Style {
        bg: Some(SmolStr::new(bg)),
        ..Style::default()
    };
    let mut fold_text = |_, _, _, _: &str| {
        FoldDrawn::Line(FoldLine {
            text: "head 2".to_owned(),
            style: background("line"),
            spans: vec![TextSpan {
                start: 5,
                end: 6,
                style: background("count"),
            }],
            fill: Some('-'),
            fill_style: background("rest"),
        })
    };
    let (g, _) = paint_with(&mut e, (10, 2), &theme, |opts| {
        opts.fold_text = Some(&mut fold_text);
    });
    assert_eq!(g.rows()[0], "head 2----");
    let mut expected = vec!["line"; 5];
    expected.push("count");
    expected.extend(vec!["rest"; 4]);
    assert_eq!(g.bgs[0], expected);
}

proptest::proptest! {
    #[test]
    fn a_fold_line_shows_its_text_then_its_fill_each_cell_in_the_last_span_over_it(
        text in "[xy ]{0,12}",
        spans in proptest::collection::vec((-2isize..12, -2isize..12, 0usize..3), 0..4),
        line_bg in proptest::option::of(proptest::strategy::Just("line")),
    ) {
        let theme = test_theme();
        let names = ["a", "b", "c"];
        let background = |bg: &str| Style { bg: Some(SmolStr::new(bg)), ..Style::default() };
        let spans: Vec<TextSpan> = spans
            .iter()
            .map(|&(start, end, name)| TextSpan {
                start: start.max(0) as usize,
                end: end.max(0) as usize,
                style: background(names[name]),
            })
            .collect();
        let mut e = plain_editor("one\ntwo", 10, 1);
        keys(&mut e, "zfj");
        let drawn = FoldLine {
            text: text.clone(),
            style: line_bg.map(background).unwrap_or_default(),
            spans: spans.clone(),
            ..FoldLine::default()
        };
        let mut fold_text = move |_, _, _, _: &str| FoldDrawn::Line(drawn.clone());
        let (g, _) = paint_with(&mut e, (10, 1), &theme, |opts| opts.fold_text = Some(&mut fold_text));
        let shown: String = text.chars().take(10).collect();
        let padded = format!("{shown}{}", "·".repeat(10 - shown.chars().count()));
        proptest::prop_assert_eq!(&g.rows()[0], &padded);
        let base = line_bg.unwrap_or("fold");
        let expected: Vec<String> = (0..10)
            .map(|i| {
                if i < shown.chars().count() {
                    spans
                        .iter()
                        .rev()
                        .find(|s| s.start <= i && i < s.end)
                        .and_then(|s| s.style.bg.as_ref().map(ToString::to_string))
                        .unwrap_or_else(|| base.to_owned())
                } else {
                    base.to_owned()
                }
            })
            .collect();
        proptest::prop_assert_eq!(&g.bgs[0], &expected);
    }

    #[test]
    fn an_overlay_on_a_row_linebreak_wraps_shows_in_the_cells_of_the_text_it_covers(
        text in "[a-c-]{1,30}",
        width in 4usize..12,
    ) {
        let theme = test_theme();
        let configured = |text: &str| {
            let mut e = plain_editor(text, width, 10);
            e.core.options.set("wrap", true);
            e.core.options.set("linebreak", true);
            e
        };
        let mut e = configured(&text);
        let (plain, _) = paint_with(&mut e, (width, 10), &theme, |_| {});
        let len = text.chars().count();
        let mask = "•".repeat(len);
        let mut overlays = |_, _| vec![overlay(0, 0, len, &mask, Some(1.0))];
        let (masked, _) = paint_with(&mut e, (width, 10), &theme, |opts| opts.overlays = Some(&mut overlays));
        let bullets = |row: String| -> String {
            row.chars().map(|c| if matches!(c, 'a'..='c' | '-') { '•' } else { c }).collect()
        };
        let expected: Vec<String> = plain.rows().into_iter().map(bullets).collect();
        proptest::prop_assert_eq!(masked.rows(), expected);
    }
}

#[test]
fn an_overlay_that_would_take_more_or_fewer_columns_than_the_text_it_covers_is_left_out() {
    let theme = test_theme();
    let mut e = editor_with(
        "ab\tc",
        &[
            ("number", OptionValue::Bool(false)),
            ("relativenumber", OptionValue::Bool(false)),
        ],
    );
    e.set_size(12, 1);
    let mut overlays = |_, _| {
        vec![
            overlay(0, 0, 1, "界", Some(1.0)),
            overlay(0, 1, 3, "xy", Some(2.0)),
        ]
    };
    let (g, painted) = paint_with(&mut e, (12, 1), &theme, |opts| {
        opts.overlays = Some(&mut overlays);
    });
    assert_eq!(g.rows()[0], "ab      c   ");
    assert_eq!(painted.until, None);
}
