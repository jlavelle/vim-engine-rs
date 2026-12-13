mod common;

use vim_engine_rs::algebra::folds::{self, Forest};
use vim_engine_rs::algebra::view::{
    BottomScroll, BottomWindow, LineOptions, RowLayout, ScreenLine, Segment, StyledText, TopScroll,
    ViewOptions, ViewText, bottom_of, break_indent, filler_before, line_options, screen_lines,
    screen_row_of, scroll_cursor_bot, scroll_cursor_halfway, scroll_cursor_top, window_column,
    window_column_at, window_column_end, wrap_segments,
};
use vim_engine_rs::options::OptionValue;
use vim_engine_rs::pos::Pos;

fn rows(lines: &[&str]) -> Vec<String> {
    lines.iter().map(|line| (*line).to_owned()).collect()
}

fn plain_rows(count: usize) -> Vec<String> {
    (0..count).map(|_| "x".to_owned()).collect()
}

fn segments(line: &str, options: &LineOptions) -> Vec<(usize, usize)> {
    wrap_segments(line, options)
        .into_iter()
        .map(|Segment { start, end }| (start, end))
        .collect()
}

#[test]
fn breakindent_hangs_under_the_indent_but_leaves_the_text_room() {
    assert_eq!(break_indent("    abc", 30, 8, 20), 4);
    assert_eq!(break_indent("\t\tx", 40, 4, 20), 8);
    assert_eq!(break_indent("    abc", 22, 8, 20), 2);
    assert_eq!(break_indent("        abc", 20, 8, 20), 0);
}

#[test]
fn a_hang_indents_every_screen_line_after_the_first_and_moves_the_columns_with_it() {
    let line = "abcdefghijklmn";
    let hung = LineOptions {
        hang: 2,
        ..LineOptions::new(6, true, 4, false)
    };
    assert_eq!(segments(line, &hung), vec![(0, 6), (6, 10), (10, 14)]);
    assert_eq!(
        segments(line, &LineOptions::new(6, true, 4, false)),
        vec![(0, 6), (6, 12), (12, 14)]
    );
    assert_eq!(window_column(line, 5, &hung), 5);
    assert_eq!(window_column(line, 6, &hung), 8);
    assert_eq!(window_column(line, 10, &hung), 14);
    assert_eq!(window_column_at(line, 8, &hung), 6);
    assert_eq!(window_column_at(line, 14, &hung), 10);
}

#[test]
fn a_narrower_first_screen_line_leaves_room_for_a_label_and_the_rest_wrap_at_the_full_width() {
    let options = LineOptions {
        first_width: 4,
        ..LineOptions::new(6, true, 4, false)
    };
    assert_eq!(segments("abcdefghij", &options), vec![(0, 4), (4, 10)]);
}

#[test]
fn a_double_width_character_that_does_not_fit_at_the_edge_starts_the_next_screen_line_after_a_filler_column()
 {
    let options = LineOptions::new(6, true, 4, false);
    let line = "abcde\u{754c}f";
    assert_eq!(segments(line, &options), vec![(0, 5), (5, 7)]);
    assert_eq!(window_column(line, 5, &options), 6);
    assert_eq!(window_column_end(line, 4, &options), 4);
    assert!(filler_before(line, 5, &options));
    assert!(!filler_before(line, 4, &options));
}

#[test]
fn linebreak_breaks_after_the_last_blank_that_fits_instead_of_in_a_word() {
    let line = "aaaa bbbb cccc";
    assert_eq!(
        segments(line, &LineOptions::new(8, true, 4, true)),
        vec![(0, 5), (5, 10), (10, 14)]
    );
    assert_eq!(
        segments(line, &LineOptions::new(8, true, 4, false)),
        vec![(0, 8), (8, 14)]
    );
}

#[test]
fn a_row_layout_sets_a_rows_width_and_hang_only_while_the_window_wraps() {
    let layout = |_row: usize, _line: &str| RowLayout {
        width: 10,
        leads: vec![
            StyledText {
                text: "ab".to_owned(),
                ..StyledText::default()
            },
            StyledText {
                text: "abcd".to_owned(),
                ..StyledText::default()
            },
        ],
        first_width: Some(20),
        ..RowLayout::default()
    };
    let wrapping = ViewOptions {
        layout: Some(&layout),
        ..ViewOptions::new(80, true, 4, false)
    };
    let options = line_options(wrapping, 0, "text");
    assert_eq!(
        (options.width, options.hang, options.first_width),
        (10, 4, 10)
    );
    let not_wrapping = ViewOptions {
        layout: Some(&layout),
        ..ViewOptions::new(80, false, 4, false)
    };
    let options = line_options(not_wrapping, 0, "text");
    assert_eq!((options.width, options.hang), (80, 0));
}

#[test]
fn the_screen_lines_of_a_window_skip_the_top_rows_first_screen_lines_and_say_which_one_each_is() {
    let lines = rows(&["abcdefgh", "ij"]);
    let forest = folds::empty_forest();
    let text = ViewText {
        lines: &lines,
        folds: &forest,
    };
    let shown = screen_lines(text, 0, 3, ViewOptions::new(4, true, 4, false), 1);
    assert_eq!(
        shown,
        vec![
            ScreenLine::Text {
                row: 0,
                start: 4,
                end: 8,
                first: false,
                line: 1
            },
            ScreenLine::Text {
                row: 1,
                start: 0,
                end: 2,
                first: true,
                line: 0
            },
        ]
    );
}

fn wrapped() -> (Vec<String>, Forest) {
    (rows(&["abcdefgh", "ij", "klmnopqrstu"]), Forest::empty())
}

#[test]
fn the_bottom_of_a_window_is_the_first_row_that_does_not_fit_whole_and_the_screen_lines_left() {
    let (lines, forest) = wrapped();
    let text = ViewText {
        lines: &lines,
        folds: &forest,
    };
    let options = ViewOptions::new(4, true, 4, false);
    assert_eq!(bottom_of(text, 0, 0, 4, options), (2, 1));
    assert_eq!(bottom_of(text, 0, 1, 4, options), (2, 2));
    assert_eq!(bottom_of(text, 2, 0, 2, options), (3, 0));

    let short = plain_rows(5);
    let text = ViewText {
        lines: &short,
        folds: &forest,
    };
    let unwrapped = ViewOptions::new(4, false, 4, false);
    assert_eq!(bottom_of(text, 3, 0, 4, unwrapped), (5, 2));
}

#[test]
fn the_screen_line_of_a_position_counts_wrapped_lines_above_it_and_stops_past_the_limit() {
    let (lines, forest) = wrapped();
    let text = ViewText {
        lines: &lines,
        folds: &forest,
    };
    let options = ViewOptions::new(4, true, 4, false);
    let at = |top: usize, skip: usize, pos: Pos, limit: usize| {
        screen_row_of(text, top, skip, pos, options, limit)
    };
    assert_eq!(at(0, 0, Pos::new(2, 5), 99), 4);
    assert_eq!(at(0, 1, Pos::new(2, 5), 99), 3);
    assert_eq!(at(1, 0, Pos::new(0, 0), 99), -1);
    assert!(at(0, 0, Pos::new(2, 5), 1) > 1);
}

#[test]
fn scrolling_the_cursor_halfway_balances_the_rows_around_it_and_prefer_above_gives_the_odd_row_to_the_top()
 {
    let lines = plain_rows(20);
    let forest = Forest::empty();
    let text = ViewText {
        lines: &lines,
        folds: &forest,
    };
    let options = ViewOptions::new(10, false, 4, false);
    assert_eq!(scroll_cursor_halfway(text, 10, 5, options, false, false), 8);
    assert_eq!(scroll_cursor_halfway(text, 10, 4, options, false, false), 9);
    assert_eq!(scroll_cursor_halfway(text, 10, 4, options, false, true), 8);
    assert_eq!(scroll_cursor_halfway(text, 1, 5, options, false, false), 0);
}

#[test]
fn scrolling_the_cursor_to_the_top_keeps_context_above_it_and_moves_down_only_when_asked() {
    let lines = plain_rows(20);
    let forest = Forest::empty();
    let text = ViewText {
        lines: &lines,
        folds: &forest,
    };
    let options = ViewOptions::new(10, false, 4, false);
    let scroll = |top: usize, so: usize, always: bool| TopScroll {
        top,
        height: 5,
        so,
        min_scroll: 1,
        always,
    };
    assert_eq!(
        scroll_cursor_top(text, 10, &scroll(15, 0, false), options),
        10
    );
    assert_eq!(
        scroll_cursor_top(text, 10, &scroll(15, 2, false), options),
        8
    );
    assert_eq!(
        scroll_cursor_top(text, 10, &scroll(5, 0, false), options),
        5
    );
    assert_eq!(
        scroll_cursor_top(text, 10, &scroll(5, 0, true), options),
        10
    );
}

#[test]
fn scrolling_the_cursor_to_the_bottom_scrolls_just_enough_unless_that_is_a_window_or_more() {
    let lines = plain_rows(30);
    let forest = Forest::empty();
    let text = ViewText {
        lines: &lines,
        folds: &forest,
    };
    let options = ViewOptions::new(10, false, 4, false);
    let window = BottomWindow {
        top: 0,
        botline: 5,
        empty_rows: 0,
    };
    let scroll = |so: usize| BottomScroll {
        height: 5,
        so,
        min_scroll: 1,
    };
    assert_eq!(scroll_cursor_bot(text, 7, window, &scroll(0), options), 3);
    assert_eq!(scroll_cursor_bot(text, 7, window, &scroll(1), options), 4);
    assert_eq!(scroll_cursor_bot(text, 20, window, &scroll(0), options), 18);
}

fn jump_in_a_three_row_window(text: &str, setup: &str, jump: &str) -> (usize, usize) {
    let mut e = common::editor_with(
        text,
        &[
            ("wrap", OptionValue::Bool(false)),
            ("scrolloff", OptionValue::Num(2)),
            ("tabstop", OptionValue::Num(2)),
        ],
    );
    e.set_size(1, 3);
    common::keys(&mut e, setup);
    common::keys(&mut e, jump);
    (e.core.cursor().row, e.core.top())
}

#[test]
fn h_and_l_leave_the_cursor_where_vim_does_when_a_closed_fold_crosses_the_scrolloff_rows() {
    assert_eq!(
        jump_in_a_three_row_window("\n\n\n\n\n\n", "<C-f>zfk", "L"),
        (2, 2)
    );
    assert_eq!(
        jump_in_a_three_row_window("\n\n\n\n", "jo<Esc>zfj", "H"),
        (1, 1)
    );
}

mod scrolloff_property {
    use super::common::{editor_with, keys};
    use proptest::prelude::*;
    use vim_engine_rs::algebra::folds;
    use vim_engine_rs::algebra::view::ScreenLine;
    use vim_engine_rs::engine::{DefaultHost, Mode, VimEngine};
    use vim_engine_rs::options::OptionValue;

    const KEY_TOKENS: &[&str] = &[
        "j",
        "k",
        "gg",
        "G",
        "h",
        "l",
        "w",
        "b",
        "$",
        "0",
        "e",
        "zt",
        "zz",
        "zb",
        "z<CR>",
        "z.",
        "z-",
        "<C-e>",
        "<C-y>",
        "<C-d>",
        "<C-u>",
        "<C-f>",
        "<C-b>",
        "H",
        "M",
        "L",
        "zfj",
        "zfk",
        "zc",
        "zo",
        "zR",
        "zM",
        "zj",
        "zk",
        "dd",
        "x",
        "ia<Esc>",
        "p",
        "u",
        "yy",
        "3j",
        "3k",
        "2<C-e>",
        "5<C-y>",
        "zl",
        "zh",
        "zs",
        "ze",
        "zL",
        "zH",
        "o<Esc>",
        "J",
        "}",
        "{",
        "%",
        "gj",
        "gk",
        "g$",
        "g0",
        "V",
        "Vjd",
        "<Esc>",
        "resize:2x2",
        "resize:5x3",
        "resize:9x6",
        "resize:14x4",
    ];

    const CHARS: &[&str] = &["a", "b", "c", " ", "\t", "界", "d"];

    #[derive(Debug, Clone)]
    struct Setup {
        text: String,
        width: usize,
        height: usize,
        linebreak: bool,
        number: bool,
        scrolloff: i64,
        tabstop: i64,
        sidescroll: i64,
        sidescrolloff: i64,
        screenlines: bool,
    }

    fn setup() -> impl Strategy<Value = Setup> {
        let line = proptest::collection::vec(prop::sample::select(CHARS), 0..=14)
            .prop_map(|chars| chars.concat());
        (
            proptest::collection::vec(line, 1..=14).prop_map(|lines| lines.join("\n")),
            1usize..=14,
            1usize..=6,
            any::<bool>(),
            any::<bool>(),
            prop::sample::select(vec![0i64, 1, 2, 4]),
            prop::sample::select(vec![2i64, 4, 8]),
            prop::sample::select(vec![0i64, 1, 3]),
            prop::sample::select(vec![0i64, 1]),
            any::<bool>(),
        )
            .prop_map(
                |(
                    text,
                    width,
                    height,
                    linebreak,
                    number,
                    scrolloff,
                    tabstop,
                    sidescroll,
                    sidescrolloff,
                    screenlines,
                )| Setup {
                    text,
                    width,
                    height,
                    linebreak,
                    number,
                    scrolloff,
                    tabstop,
                    sidescroll,
                    sidescrolloff,
                    screenlines,
                },
            )
    }

    fn make(s: &Setup) -> VimEngine<DefaultHost> {
        let mut e = editor_with(
            &s.text,
            &[
                ("wrap", OptionValue::Bool(false)),
                ("linebreak", OptionValue::Bool(s.linebreak)),
                ("number", OptionValue::Bool(s.number && s.width >= 8)),
                ("relativenumber", OptionValue::Bool(false)),
                ("scrolloff", OptionValue::Num(s.scrolloff)),
                ("tabstop", OptionValue::Num(s.tabstop)),
                ("sidescroll", OptionValue::Num(s.sidescroll)),
                ("sidescrolloff", OptionValue::Num(s.sidescrolloff)),
                ("cursorline", OptionValue::Bool(false)),
                ("screenlines", OptionValue::Bool(s.screenlines)),
            ],
        );
        e.set_size(s.width, s.height);
        e
    }

    fn step(e: &mut VimEngine<DefaultHost>, token: &str) {
        let Some(size) = token.strip_prefix("resize:") else {
            keys(e, token);
            return;
        };
        let (width, height) = size.split_once('x').expect("a WxH size");
        let width: usize = width.parse().expect("a width");
        if width < 8 {
            e.core.options.set("number", OptionValue::Bool(false));
        }
        e.set_size(width, height.parse().expect("a height"));
    }

    fn scrolls(token: &str) -> bool {
        ["<C-e>", "<C-y>", "<C-d>", "<C-u>", "<C-f>", "<C-b>"]
            .iter()
            .any(|scroll| token.ends_with(scroll))
    }

    /// Whether the keys jump to a screen row, which Vim's `cursor_correct()` leaves on a row inside 'scrolloff' when
    /// a closed fold on screen makes its two ends cross.
    fn jumps_over_folds(e: &mut VimEngine<DefaultHost>, token: &str) -> bool {
        matches!(token, "H" | "M" | "L")
            && e.window_views()
                .remove(0)
                .lines
                .iter()
                .any(|line| matches!(line, ScreenLine::Fold { .. }))
    }

    /// What is wrong with the 'scrolloff' context around the cursor, if anything.
    fn scrolloff_violation(e: &mut VimEngine<DefaultHost>, scrolloff: usize) -> Option<String> {
        let height = e.view_height();
        let context = scrolloff.min((height - 1) / 2);
        let view = e.window_views().remove(0);
        let cursor_row = e.core.cursor().row;
        let unit = folds::closed_at(&view.folds, cursor_row).map_or(cursor_row, |fold| fold.start);
        let above = view.lines.iter().position(|line| line.row() == unit)?;
        let below = view.lines.len() - 1 - above;
        let top_unit = view.lines[0].row();
        let end_shown = match view.lines.last()? {
            ScreenLine::Fold { end, .. } => *end,
            line @ ScreenLine::Text { .. } => line.row(),
        } + 1
            >= e.core.lines().len();
        let holds = (top_unit == 0 || above >= context) && (end_shown || below >= context);
        (!holds).then(|| {
            format!(
                "top={} cursor={unit} above={above} below={below} h={height}",
                e.core.top()
            )
        })
    }

    proptest! {
        #[test]
        fn scrolloff_holds_where_the_buffer_allows_it_except_on_the_row_a_scroll_left_the_cursor_on(
            s in setup(),
            tokens in proptest::collection::vec(prop::sample::select(KEY_TOKENS), 1..=12),
        ) {
            let mut e = make(&s);
            let mut done: Vec<&str> = Vec::new();
            let mut kept: Option<(usize, u64)> = None;
            for token in tokens {
                done.push(token);
                step(&mut e, token);
                if e.core.mode == Mode::Insert {
                    continue;
                }
                let row = e.core.cursor().row;
                let tick = e.core.buffer().changedtick;
                if scrolls(token) || jumps_over_folds(&mut e, token) {
                    kept = Some((row, tick));
                } else if kept.is_some_and(|(kept_row, kept_tick)| kept_row != row || kept_tick != tick) {
                    kept = None;
                }
                if kept.is_some() {
                    continue;
                }
                if let Some(violation) = scrolloff_violation(&mut e, usize::try_from(s.scrolloff).unwrap()) {
                    prop_assert!(false, "scrolloff {} violated after {}: {violation}", s.scrolloff, done.join(" "));
                }
            }
        }
    }
}
