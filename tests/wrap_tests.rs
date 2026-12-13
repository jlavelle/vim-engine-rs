mod common;

use common::{editor_with, keys};
use vim_engine_rs::algebra::regions::LineRegion;
use vim_engine_rs::engine::{DefaultHost, VimEngine};
use vim_engine_rs::options::OptionValue;
use vim_engine_rs::pos::Pos;
use vim_engine_rs::registers::RegisterKind;

fn on(name: &'static str) -> (&'static str, OptionValue) {
    (name, OptionValue::Bool(true))
}

fn off(name: &'static str) -> (&'static str, OptionValue) {
    (name, OptionValue::Bool(false))
}

fn field(text: &str, label: &str, width: Option<usize>) -> VimEngine<DefaultHost> {
    let mut e = editor_with(
        text,
        &[
            on("wrap"),
            on("linebreak"),
            off("number"),
            off("relativenumber"),
        ],
    );
    e.set_size(30, 6);
    let rows = e.core.lines().len();
    e.set_regions(&[LineRegion {
        id: "field".to_owned(),
        start: 0,
        len: rows,
        read_only: false,
        label: Some(label.to_owned()),
        prefix: Some(" ".repeat(label.len())),
        width,
    }])
    .unwrap();
    e
}

fn at(row: usize, col: usize) -> Pos {
    Pos::new(row, col)
}

fn screen_lines_of_row0(e: &mut VimEngine<DefaultHost>, cols: &[usize]) -> Vec<(usize, usize)> {
    cols.iter()
        .map(|&col| {
            let s = e.screen_line_of(at(0, col));
            (s.start, s.end)
        })
        .collect()
}

#[test]
fn an_editable_regions_rows_wrap_at_the_regions_width_counting_the_label() {
    let mut e = field(
        "Text  the fold is pure so the editor can check\n      a batch",
        "Text  ",
        Some(20),
    );
    assert_eq!(
        screen_lines_of_row0(&mut e, &[0, 18, 30, 41]),
        [(0, 18), (18, 30), (30, 41), (41, 46)]
    );
}

#[test]
fn the_cursor_of_a_wrapped_field_row_sits_under_the_label() {
    let mut e = field("Text  the fold is pure so the editor", "Text  ", Some(20));
    keys(&mut e, "fp");
    assert_eq!(e.cursor_screen_position(), Some((6, 1)));
    keys(&mut e, "gk");
    assert_eq!(e.core.cursor(), at(0, 6));
    keys(&mut e, "gj");
    assert_eq!(e.core.cursor(), at(0, 18));
}

#[test]
fn a_field_without_a_width_wraps_at_the_windows_width_under_the_label() {
    let mut e = field(&format!("Note  {}", "word ".repeat(8)), "Note  ", None);
    assert_eq!(screen_lines_of_row0(&mut e, &[0, 26]), [(0, 26), (26, 46)]);
    keys(&mut e, "26l");
    assert_eq!(e.cursor_screen_position(), Some((6, 1)));
}

#[test]
fn breakindent_hangs_later_screen_lines_under_the_lines_indent() {
    let mut e = editor_with(
        &format!("    {}", "ab ".repeat(20)),
        &[
            on("wrap"),
            on("breakindent"),
            off("number"),
            off("relativenumber"),
        ],
    );
    e.set_size(40, 4);
    assert_eq!(screen_lines_of_row0(&mut e, &[0, 40]), [(0, 40), (40, 64)]);
    keys(&mut e, "40l");
    assert_eq!(e.cursor_screen_position(), Some((4, 1)));
}

fn wrapped() -> VimEngine<DefaultHost> {
    let mut e = editor_with(
        "aaaa bbbb cccc dddd eeee ffff\ngggg",
        &[
            on("wrap"),
            on("linebreak"),
            on("screenlines"),
            off("number"),
            off("relativenumber"),
        ],
    );
    e.set_size(20, 6);
    e
}

fn short(text: &str) -> VimEngine<DefaultHost> {
    let mut e = editor_with(
        text,
        &[
            on("wrap"),
            on("screenlines"),
            off("number"),
            off("relativenumber"),
        ],
    );
    e.set_size(40, 6);
    e
}

fn unnamed(e: &VimEngine<DefaultHost>) -> (String, RegisterKind) {
    let value = e.read_register('"').unwrap();
    (value.text, value.kind)
}

#[test]
fn j_and_k_move_by_screen_lines_and_gj_and_gk_by_buffer_lines() {
    let mut e = wrapped();
    keys(&mut e, "wj");
    assert_eq!(e.core.cursor(), at(0, 25));
    keys(&mut e, "j");
    assert_eq!(e.core.cursor(), at(1, 3));
    keys(&mut e, "k");
    assert_eq!(e.core.cursor(), at(0, 25));
    keys(&mut e, "gj");
    assert_eq!(e.core.cursor(), at(1, 3));
    keys(&mut e, "gk");
    assert_eq!(e.core.cursor(), at(0, 25));
}

#[test]
fn zero_and_dollar_go_to_the_ends_of_the_screen_line_and_g_zero_and_g_dollar_to_the_buffer_lines() {
    let mut e = wrapped();
    keys(&mut e, "jl0");
    assert_eq!(e.core.cursor(), at(0, 20));
    keys(&mut e, "$");
    assert_eq!(e.core.cursor(), at(0, 28));
    keys(&mut e, "g0");
    assert_eq!(e.core.cursor(), at(0, 0));
    keys(&mut e, "$");
    assert_eq!(e.core.cursor(), at(0, 19));
    keys(&mut e, "j");
    assert_eq!(e.core.cursor(), at(0, 28));
    keys(&mut e, "g$");
    assert_eq!(e.core.cursor(), at(0, 28));
}

#[test]
fn dd_on_a_later_screen_line_deletes_its_text_and_keeps_the_line_break() {
    let mut e = wrapped();
    keys(&mut e, "jdd");
    assert_eq!(e.core.text(), "aaaa bbbb cccc dddd \ngggg");
    assert_eq!(unnamed(&e), ("eeee ffff".to_owned(), RegisterKind::Line));
}

#[test]
fn dd_on_the_first_screen_line_deletes_only_that_screen_line() {
    let mut e = wrapped();
    keys(&mut e, "dd");
    assert_eq!(e.core.text(), "eeee ffff\ngggg");
}

#[test]
fn dd_over_every_screen_line_of_a_buffer_line_deletes_the_line() {
    let mut e = wrapped();
    keys(&mut e, "2dd");
    assert_eq!(e.core.text(), "gggg");
    assert_eq!(
        unnamed(&e),
        (
            "aaaa bbbb cccc dddd eeee ffff".to_owned(),
            RegisterKind::Line
        )
    );
    let mut f = wrapped();
    keys(&mut f, "dj");
    assert_eq!(f.core.text(), "gggg");
}

#[test]
fn dj_from_a_later_screen_line_deletes_to_the_end_of_the_next_one() {
    let mut e = wrapped();
    keys(&mut e, "jdj");
    assert_eq!(e.core.text(), "aaaa bbbb cccc dddd ");
    assert_eq!(
        unnamed(&e),
        ("eeee ffff\ngggg".to_owned(), RegisterKind::Line)
    );
}

#[test]
fn yy_yanks_a_screen_line_as_a_line_that_p_puts_below() {
    let mut e = wrapped();
    keys(&mut e, "jyyp");
    assert_eq!(
        e.core.text(),
        "aaaa bbbb cccc dddd eeee ffff\neeee ffff\ngggg"
    );
}

#[test]
fn cc_changes_a_screen_lines_text_without_splitting_its_buffer_line() {
    let mut e = wrapped();
    keys(&mut e, "jccX<Esc>");
    assert_eq!(e.core.text(), "aaaa bbbb cccc dddd X\ngggg");
}

#[test]
fn capital_d_deletes_to_the_end_of_the_screen_line() {
    let mut e = wrapped();
    keys(&mut e, "wD");
    assert_eq!(e.core.text(), "aaaa eeee ffff\ngggg");
}

#[test]
fn u_after_dd_puts_back_the_screen_lines_text() {
    let mut e = wrapped();
    keys(&mut e, "jddu");
    assert_eq!(e.core.text(), "aaaa bbbb cccc dddd eeee ffff\ngggg");
}

#[test]
fn capital_i_inserts_on_every_line_of_a_screen_line_selection_and_dot_repeats_it() {
    let mut e = short("  abc\n  def\n  ghi");
    keys(&mut e, "VjIx<Esc>");
    assert_eq!(e.core.text(), "  xabc\n  xdef\n  ghi");
    assert_eq!(e.core.cursor(), at(0, 2));
    keys(&mut e, "jj.");
    assert_eq!(e.core.text(), "  xabc\n  xdef\n  xghi");
    assert_eq!(e.core.cursor(), at(2, 2));
}

#[test]
fn capital_a_appends_on_every_line_of_a_screen_line_selection() {
    let mut e = short("  abc\n  def\n  ghi");
    keys(&mut e, "VjAx<Esc>");
    assert_eq!(e.core.text(), "  abcx\n  defx\n  ghi");
    assert_eq!(e.core.cursor(), at(0, 5));
}

#[test]
fn changing_a_screen_line_selection_keeps_a_line() {
    let mut e = short("  abc\n  def\n  ghi");
    keys(&mut e, "Vjcx<Esc>");
    assert_eq!(e.core.text(), "  x\n  ghi");
    keys(&mut e, "ccy<Esc>");
    assert_eq!(e.core.text(), "  y\n  ghi");
}

#[test]
fn deleting_the_last_screen_line_moves_to_the_new_last_line() {
    let mut e = short("  abc\n  def\n  ghi");
    keys(&mut e, "GVd");
    assert_eq!(e.core.text(), "  abc\n  def");
    assert_eq!(e.core.cursor(), at(1, 2));
    keys(&mut e, "dd");
    assert_eq!(e.core.text(), "  abc");
}

#[test]
fn deleting_with_a_line_motion_under_screenlines_removes_whole_lines() {
    let mut e = short("  abc\n  def\n  ghi\n  jkl");
    keys(&mut e, "dj");
    assert_eq!(e.core.text(), "  ghi\n  jkl");
    keys(&mut e, "jdk");
    assert_eq!(e.core.text(), "");
}

#[test]
fn repeating_a_deletion_past_the_end_of_the_buffer_deletes_what_is_left() {
    let mut e = short("  abc\n  def\n  ghi\n  jkl");
    keys(&mut e, "Vjdj.");
    assert_eq!(e.core.text(), "  ghi");
}

#[test]
fn pasting_over_a_screen_line_selection_replaces_its_lines() {
    let mut e = short("  abc\n  def\n  ghi");
    keys(&mut e, "yyjVjp");
    assert_eq!(e.core.text(), "  abc\n  abc");
}

#[test]
fn pasting_charwise_text_over_a_screen_line_selection_puts_it_on_its_own_line() {
    let mut e = short("  abc\n  def\n  ghi");
    keys(&mut e, "wywjVp");
    assert_eq!(e.core.text(), "  abc\nabc\n  ghi");
}

#[test]
fn v_selects_the_screen_line_and_d_deletes_its_text() {
    let mut e = wrapped();
    keys(&mut e, "jVd");
    assert_eq!(e.core.text(), "aaaa bbbb cccc dddd \ngggg");
}

#[test]
fn v_over_every_screen_line_of_a_buffer_line_deletes_the_line() {
    let mut e = wrapped();
    keys(&mut e, "Vjd");
    assert_eq!(e.core.text(), "gggg");
}

#[test]
fn v_from_a_later_screen_line_to_the_next_line_deletes_their_text() {
    let mut e = wrapped();
    keys(&mut e, "jVjd");
    assert_eq!(e.core.text(), "aaaa bbbb cccc dddd ");
    assert_eq!(
        unnamed(&e),
        ("eeee ffff\ngggg".to_owned(), RegisterKind::Line)
    );
}

#[test]
fn i_and_a_on_one_screen_line_selection_insert_at_its_ends() {
    let mut e = wrapped();
    keys(&mut e, "jVIx<Esc>");
    assert_eq!(e.core.text(), "aaaa bbbb cccc dddd xeeee ffff\ngggg");
    let mut f = wrapped();
    keys(&mut f, "VAx<Esc>");
    assert_eq!(f.core.text(), "aaaa bbbb cccc ddddx eeee ffff\ngggg");
}

#[test]
fn dot_after_a_v_command_selects_as_many_screen_lines_again() {
    let mut e = wrapped();
    keys(&mut e, "jVjU");
    assert_eq!(e.core.text(), "aaaa bbbb cccc dddd EEEE FFFF\nGGGG");
    keys(&mut e, "gg.");
    assert_eq!(e.core.text(), "AAAA BBBB CCCC DDDD EEEE FFFF\nGGGG");
}

#[test]
fn capital_i_starts_at_the_screen_lines_start_when_that_is_past_the_first_non_blank() {
    let mut e = wrapped();
    keys(&mut e, "jIx<Esc>");
    assert_eq!(e.core.text(), "aaaa bbbb cccc dddd xeeee ffff\ngggg");
}

#[test]
fn capital_a_appends_at_the_end_of_the_screen_line_before_the_blank_it_broke_at() {
    let mut e = wrapped();
    keys(&mut e, "Ax<Esc>");
    assert_eq!(e.core.text(), "aaaa bbbb cccc ddddx eeee ffff\ngggg");
    let mut f = wrapped();
    keys(&mut f, "jAx<Esc>");
    assert_eq!(f.core.text(), "aaaa bbbb cccc dddd eeee ffffx\ngggg");
}

#[test]
fn up_and_down_in_insert_mode_move_by_screen_lines_keeping_the_column() {
    let mut e = wrapped();
    keys(&mut e, "wi<Down>");
    assert_eq!(e.core.cursor(), at(0, 25));
    keys(&mut e, "<Down>");
    assert_eq!(e.core.cursor(), at(1, 4));
    keys(&mut e, "<Up>");
    assert_eq!(e.core.cursor(), at(0, 25));
    keys(&mut e, "<Up><Up>");
    assert_eq!(e.core.cursor(), at(0, 5));
    keys(&mut e, "x<Esc>");
    assert_eq!(e.core.text(), "aaaa xbbbb cccc dddd eeee ffff\ngggg");
}

#[test]
fn screen_line_of_says_which_of_its_rows_screen_lines_shows_a_position() {
    let mut e = wrapped();
    let spans: Vec<_> = [at(0, 19), at(0, 29), at(1, 0)]
        .into_iter()
        .map(|p| {
            let s = e.screen_line_of(p);
            (s.start, s.end, s.index, s.count)
        })
        .collect();
    assert_eq!(spans, [(0, 20, 0, 2), (20, 29, 1, 2), (0, 4, 0, 1)]);
}

#[test]
fn esc_at_the_start_of_a_screen_line_leaves_the_cursor_there() {
    let mut e = wrapped();
    keys(&mut e, "jIx<BS><Esc>");
    assert_eq!(e.core.cursor(), at(0, 20));
}

#[test]
fn f_and_t_look_on_the_screen_line_only() {
    let mut e = wrapped();
    keys(&mut e, "fe");
    assert_eq!(e.core.cursor(), at(0, 0));
    keys(&mut e, "jFa");
    assert_eq!(e.core.cursor(), at(0, 20));
    keys(&mut e, "ff");
    assert_eq!(e.core.cursor(), at(0, 25));
}
