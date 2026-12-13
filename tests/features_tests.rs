mod common;

use common::{editor, editor_with, keys, text_after};
use proptest::prelude::*;
use vim_engine_rs::algebra::folds::{Fold, Forest, to_folds};
use vim_engine_rs::algebra::view::ScreenLine;
use vim_engine_rs::engine::FoldRange;
use vim_engine_rs::options::OptionValue;

#[test]
fn folds_motions_undo_tree_search_exchange_insert_and_large_text() {
    // Folds
    let mut e = editor("a\nb\nc\nd\ne");
    keys(&mut e, "jzfjk");
    assert_eq!(e.core.cursor().row, 0);
    keys(&mut e, "jj");
    assert_eq!(e.core.cursor().row, 3);
    keys(&mut e, "kdd");
    assert_eq!(e.core.text(), "a\nd\ne");

    let mut e = editor("a\nb\nc\nd");
    keys(&mut e, "jzfjgg");
    assert!(e.has_closed_folds());
    keys(&mut e, "/c<CR>");
    assert!(!e.has_closed_folds());
    keys(&mut e, "zc");
    assert!(e.has_closed_folds());

    let mut e = editor_with(
        "def f():\n  if x:\n    y\n  z\nw",
        &[
            ("foldmethod", OptionValue::Str("indent".to_owned())),
            ("shiftwidth", OptionValue::Num(2)),
        ],
    );
    let kinds: Vec<&str> = e.window_views()[0]
        .lines
        .iter()
        .map(|l| match l {
            ScreenLine::Text { .. } => "text",
            ScreenLine::Fold { .. } => "fold",
        })
        .collect();
    assert_eq!(kinds, vec!["text", "fold", "text"]);
    keys(&mut e, "zR");
    assert!(!e.has_closed_folds());

    let mut e = editor("a\nb\nc");
    keys(&mut e, "jzfjggOnew<Esc>");
    let v = e.window_views();
    assert_eq!(
        v[0].lines
            .iter()
            .copied()
            .map(ScreenLine::row)
            .collect::<Vec<_>>(),
        vec![0, 1, 2]
    );
    assert!(matches!(v[0].lines[2], ScreenLine::Fold { row: 2, end: 3 }));

    // Fold motions ]z and [z
    let one = ("a\n  b\n  c\n  d\ne", "jzf2jzRgg");
    let nested = ("a\n b\n  c\n  d\n e\nf", "jzf3jzojzfjzRgg");
    for ((text, setup), seq, expected) in [
        (one, "jj]zi|<Esc>", "a\n  b\n  c\n|  d\ne"),
        (one, "jjd]z", "a\n  b\n  d\ne"),
        (one, "jjwd]z", "a\n  b\n  d\ne"),
        (one, "jjwdv]z", "a\n  b\n   d\ne"),
        (one, "jjwdV]z", "a\n  b\ne"),
        (one, "jjjd]z", "a\n  b\n  c\n  d\ne"),
        (one, "jj]z\u{60}\u{60}i|<Esc>", "a\n  b\n|  c\n  d\ne"),
        (nested, "jj]zi|<Esc>", "a\n b\n  c\n|  d\n e\nf"),
        (nested, "jj2]zi|<Esc>", "a\n b\n  c\n  d\n| e\nf"),
        (nested, "jj5]zi|<Esc>", "a\n b\n  c\n  d\n| e\nf"),
        (one, "jj[zi|<Esc>", "a\n|  b\n  c\n  d\ne"),
        (one, "jjd[z", "a\n  c\n  d\ne"),
        (one, "jjwd[z", "a\nc\n  d\ne"),
        (one, "jjlldv[z", "a\n\n  d\ne"),
        (one, "jjwdV[z", "a\n  d\ne"),
        (one, "jd[z", "a\n  b\n  c\n  d\ne"),
        (one, "jj[z\u{60}\u{60}i|<Esc>", "a\n  b\n|  c\n  d\ne"),
        (nested, "jjj[zi|<Esc>", "a\n b\n|  c\n  d\n e\nf"),
        (nested, "jjj2[zi|<Esc>", "a\n| b\n  c\n  d\n e\nf"),
        (nested, "jjj5[zi|<Esc>", "a\n| b\n  c\n  d\n e\nf"),
    ] {
        assert_eq!(text_after(text, seq, setup), expected, "seq={seq}");
    }

    // Undo tree
    let mut e = editor("");
    keys(&mut e, "ione<Esc>uitwo<Esc>u");
    assert_eq!(e.core.text(), "");
    keys(&mut e, "<C-r>g-");
    assert_eq!(e.core.text(), "one");
    keys(&mut e, "g+");
    assert_eq!(e.core.text(), "two");

    let mut e = editor("start");
    keys(&mut e, "Aa<Esc>");
    e.mark_saved();
    keys(&mut e, "Ab<Esc>Ac<Esc>");
    e.time_travel(-1, "1f").unwrap();
    assert_eq!(e.core.text(), "starta");
    assert!(!e.core.modified());
    e.undo_to(0).unwrap();
    assert_eq!(e.core.text(), "start");

    let mut e = editor_with("", &[("undolevels", OptionValue::Num(2))]);
    keys(&mut e, "Aa<Esc>Ab<Esc>Ac<Esc>uuu");
    assert_eq!(e.core.text(), "a");
    e.core.options.set("undolevels", -1i64);
    keys(&mut e, "Ad<Esc>u");
    assert_eq!(e.core.text(), "ad");

    let mut e = editor_with("", &[("undolevels", OptionValue::Num(0))]);
    keys(&mut e, "Aa<Esc>Ab<Esc>u");
    assert_eq!(e.core.text(), "a");
    keys(&mut e, "u");
    assert_eq!(e.core.text(), "ab");

    // cgn
    let mut e = editor("foo x foo y foo");
    keys(&mut e, "/foo<CR>cgnbar<Esc>.");
    assert_eq!(e.core.text(), "foo x bar y bar");

    // exchange
    let mut e = editor("alpha beta gamma");
    keys(&mut e, "cxiw$cxiw");
    assert_eq!(e.core.text(), "gamma beta alpha");

    let mut e = editor("one\ntwo\nthree");
    keys(&mut e, "cxxcxcjcxxjcxx");
    assert_eq!(e.core.text(), "one\nthree\ntwo");

    // insert mode extras
    let mut e = editor("");
    keys(&mut e, "i<C-k>e:<C-v>u20ac<C-v>x41<Esc>");
    assert_eq!(e.core.text(), "\u{00eb}\u{20ac}A");

    let mut e = editor("");
    keys(&mut e, "i<C-v>65z<Esc>");
    assert_eq!(e.core.text(), "Az");

    let mut e = editor("-3 `r`");
    keys(&mut e, "gi<C-v>xx<Esc>");
    assert_eq!(e.core.text(), "\u{001b}-3 `r`");
    assert_eq!(e.core.mode, vim_engine_rs::engine::Mode::Insert);

    let mut e = editor("  return value + 1\nother");
    keys(&mut e, "Gore<C-x><C-l><Esc>");
    assert_eq!(e.core.text(), "  return value + 1\nother\nreturn value + 1");

    let mut e = editor("x");
    keys(&mut e, "r<C-k>a*");
    assert_eq!(e.core.text(), "\u{03b1}");

    // large wrapped line & 100k line paste
    let long = format!("{}\nnext", "abcdefghij".repeat(200));
    let mut e = editor_with(&long, &[("wrap", OptionValue::Bool(true))]);
    for seq in ["$", "0", "1000|", "$", "100h", "100h"] {
        keys(&mut e, seq);
        let cur = e.core.cursor();
        assert!(e.screen_position(cur).is_some());
    }
    keys(&mut e, "$");
    assert!(matches!(
        e.window_views()[0].lines[0],
        ScreenLine::Text {
            row: 0,
            first: false,
            ..
        }
    ));

    let mut e = editor("start");
    let big = (0..100_000)
        .map(|i| format!("line {i}"))
        .collect::<Vec<_>>()
        .join("\n");
    e.paste(&big);
    assert_eq!(e.core.lines().len(), 100_000);
    keys(&mut e, "u");
    assert_eq!(e.core.text(), "start");
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct FoldShape(usize, usize, bool, Vec<FoldShape>);

fn shape(forest: &Forest) -> Vec<FoldShape> {
    shape_of(&to_folds(forest))
}

fn shape_of(folds: &[Fold]) -> Vec<FoldShape> {
    folds
        .iter()
        .map(|f| FoldShape(f.start, f.end, f.tall, shape_of(&f.children)))
        .collect()
}

#[derive(Debug, Clone)]
enum EditStep {
    Keys(&'static str),
    SetLines(usize, usize, Vec<String>),
    Width(usize),
}

fn line_strat() -> impl Strategy<Value = String> {
    prop::sample::select(vec![
        "a".to_owned(),
        "  b".to_owned(),
        "    c".to_owned(),
        format!("  {}", "wide ".repeat(8)),
        String::new(),
        "      d".to_owned(),
    ])
}

fn step_strat() -> impl Strategy<Value = EditStep> {
    prop_oneof![
        prop::sample::select(vec![
            "dd",
            "x",
            "ox<Esc>",
            "O    y<Esc>",
            ">>",
            "<lt><lt>",
            "J",
            "j",
            "k",
            "u",
            "<C-r>",
            "p"
        ])
        .prop_map(EditStep::Keys),
        (
            0usize..30,
            0usize..=2,
            proptest::collection::vec(line_strat(), 0..=2)
        )
            .prop_map(|(from, rem, rows)| EditStep::SetLines(from, rem, rows)),
        prop::sample::select(vec![20usize, 80]).prop_map(EditStep::Width),
    ]
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(50))]

    #[test]
    fn prop_indent_folds_incremental_matches_fresh(
        lines in proptest::collection::vec(line_strat(), 1..=30),
        steps in proptest::collection::vec(step_strat(), 0..=40),
    ) {
        let opts = [
            ("foldmethod", OptionValue::Str("indent".to_owned())),
            ("shiftwidth", OptionValue::Num(2)),
            ("foldlevel", OptionValue::Num(1)),
        ];
        let mut e = editor_with(&lines.join("\n"), &opts);
        for s in steps {
            match s {
                EditStep::Keys(k) => keys(&mut e, k),
                EditStep::Width(w) => e.set_size(w, 10),
                EditStep::SetLines(from, rem, rows) => e.set_lines(from, from + rem, &rows),
            }
            let text = e.core.text();
            let mut fresh = editor_with(&text, &opts);
            fresh.set_size(e.core.size.width, 10);
            prop_assert_eq!(shape(&e.folds_of()), shape(&fresh.folds_of()));
        }
    }
}

#[test]
fn ds_and_cs_find_other_punctuation_on_the_cursors_line() {
    assert_eq!(text_after("a ,b, c", "fbds,", ""), "a b c");
    assert_eq!(text_after("a *b* c", "fbcs*_", ""), "a _b_ c");
    assert_eq!(text_after("x,y", "ds,", ""), "x,y");
}

#[test]
fn undo_after_a_host_adds_rows_above_a_saved_change_keeps_the_folds_of_the_text() {
    let mut e = editor_with(
        "    c",
        &[
            ("foldmethod", OptionValue::from("indent")),
            ("shiftwidth", OptionValue::from(2_i64)),
            ("foldlevel", OptionValue::from(1_i64)),
        ],
    );
    keys(&mut e, "p");
    e.set_lines(0, 0, &["a".to_owned()]);
    keys(&mut e, "u");
    let folds = to_folds(&e.folds_of());
    assert_eq!(
        folds.iter().map(|f| (f.start, f.end)).collect::<Vec<_>>(),
        [(1, 1)]
    );
}

#[test]
fn ds_with_punctuation_on_an_empty_line_does_nothing() {
    assert_eq!(text_after("", "ds,", ""), "");
}

#[test]
fn the_cursor_on_a_tab_shows_on_its_last_cell_which_stays_on_screen_when_the_window_scrolls_past_its_first()
 {
    let mut e = editor_with(
        "aa\t",
        &[
            ("tabstop", OptionValue::Num(8)),
            ("wrap", OptionValue::Bool(false)),
            ("sidescroll", OptionValue::Num(3)),
            ("number", OptionValue::Bool(false)),
            ("relativenumber", OptionValue::Bool(false)),
        ],
    );
    e.set_size(7, 1);
    keys(&mut e, "$");
    assert_eq!(e.core.window().leftcol, 3);
    assert_eq!(e.cursor_screen_position(), Some((4, 0)));
    keys(&mut e, "i");
    let cursor = e.core.cursor();
    assert_eq!(e.cursor_screen_position(), e.screen_position(cursor));
}

fn wide_line_strat() -> impl Strategy<Value = String> {
    let wide = "wide ".repeat(8);
    prop::sample::select(vec![
        "a".to_owned(),
        wide.clone(),
        wide,
        String::new(),
        "  b".to_owned(),
    ])
}

#[derive(Debug, Clone)]
enum TallStep {
    Keys(&'static str),
    SetLines(usize, usize, Vec<String>),
    Width(usize),
}

fn tall_step_strat() -> impl Strategy<Value = TallStep> {
    prop_oneof![
        4 => prop::sample::select(vec![
            "zfj", "zfjzo", "zF", "zfkzo", "zR", "jdd", "kdd", "dd", "x", "ox<Esc>", "A<CR>c<Esc>", "J",
            "j", "k", "p", "zo", "zc", "zd", "A more<Esc>",
        ])
        .prop_map(TallStep::Keys),
        1 => (
            0usize..30,
            0usize..=2,
            proptest::collection::vec(wide_line_strat(), 0..=2)
        )
            .prop_map(|(from, removed, rows)| TallStep::SetLines(from, removed, rows)),
        1 => prop::sample::select(vec![20usize, 80]).prop_map(TallStep::Width),
    ]
}

fn assert_tall_exactly_when_one_line_is_wider_than_the_window(
    folds: &[Fold],
    rows: &[String],
    width: usize,
) -> Result<(), TestCaseError> {
    for fold in folds {
        let tall = fold.start == fold.end && rows[fold.start].chars().count() > width;
        prop_assert_eq!(
            (fold.start, fold.end, fold.tall),
            (fold.start, fold.end, tall)
        );
        assert_tall_exactly_when_one_line_is_wider_than_the_window(&fold.children, rows, width)?;
    }
    Ok(())
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(300))]

    #[test]
    fn a_fold_made_by_hand_is_tall_exactly_when_it_has_one_line_wider_than_the_window_after_any_run_of_edits(
        lines in proptest::collection::vec(wide_line_strat(), 1..=20),
        steps in proptest::collection::vec(tall_step_strat(), 0..=60),
    ) {
        let mut e = editor(&lines.join("\n"));
        e.set_size(20, 10);
        for step in steps {
            match step {
                TallStep::Keys(k) => keys(&mut e, k),
                TallStep::Width(w) => e.set_size(w, 10),
                TallStep::SetLines(from, removed, rows) => e.set_lines(from, from + removed, &rows),
            }
            let width = e.window_text_width(e.core.focused_window);
            let rows = e.core.lines().to_vec();
            assert_tall_exactly_when_one_line_is_wider_than_the_window(&to_folds(&e.folds_of()), &rows, width)?;
        }
    }
}

#[test]
fn undo_and_redo_that_change_the_width_of_a_one_line_folds_line_move_its_tall_mark() {
    let wide = "wide ".repeat(8);
    let mut e = editor(&format!("\na\n\t\t{wide}\nz"));
    e.set_size(20, 10);
    e.define_folds(
        &[FoldRange {
            start: 2,
            end: 2,
            open: None,
        }],
        false,
        false,
    );
    keys(&mut e, "3G0CX<Esc>");
    assert!(!e.fold_at(2).unwrap().tall);
    keys(&mut e, "u");
    assert!(e.fold_at(2).unwrap().tall);
    keys(&mut e, "<C-r>");
    assert!(!e.fold_at(2).unwrap().tall);
}
