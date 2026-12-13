mod common;

use common::{GridSurface, keys, test_theme};
use smol_str::SmolStr;
use vim_engine_rs::algebra::view::{RowLayout, StyledText};
use vim_engine_rs::engine::{EngineConfig, EngineCore, Host, VimEngine, WindowId};
use vim_engine_rs::options::OptionValue;
use vim_engine_rs::paint::{PaintOptions, Style, TextSpan, paint_window};

type Geometry = Box<dyn Fn(usize, RowLayout) -> RowLayout>;

struct LeadHost(Geometry);

impl Host for LeadHost {
    fn has_custom_row_layout(&self) -> bool {
        true
    }

    fn row_layout(
        &self,
        core: &EngineCore,
        window_id: WindowId,
        row: usize,
        line: &str,
        width: usize,
    ) -> RowLayout {
        (self.0)(row, core.default_row_layout(window_id, row, line, width))
    }
}

fn editor(
    text: &str,
    width: usize,
    options: &[(&str, bool)],
    geometry: impl Fn(usize, RowLayout) -> RowLayout + 'static,
) -> VimEngine<LeadHost> {
    let mut e = VimEngine::with_host(EngineConfig::with_text(text), LeadHost(Box::new(geometry)));
    for (name, value) in [
        ("wrap", true),
        ("linebreak", true),
        ("number", false),
        ("relativenumber", false),
        ("cursorline", true),
    ]
    .iter()
    .chain(options)
    {
        e.core.options.set(name, OptionValue::Bool(*value));
    }
    e.set_size(width, 8);
    e
}

fn painted(e: &mut VimEngine<LeadHost>, width: usize) -> GridSurface {
    let theme = test_theme();
    let view = e.window_views().pop().unwrap();
    let mut surface = GridSurface::new(width, 8);
    paint_window(&mut surface, e, &view, &mut PaintOptions::new(&theme));
    surface
}

fn lines(surface: &GridSurface, count: usize) -> Vec<String> {
    surface
        .rows()
        .iter()
        .take(count)
        .map(|row| row.trim_end().to_owned())
        .collect()
}

fn lead(text: &str) -> StyledText {
    StyledText {
        text: text.to_owned(),
        ..StyledText::default()
    }
}

#[test]
fn leads_show_at_the_start_of_each_later_screen_line_in_their_styles_and_the_first_screen_line_shows_the_text()
 {
    let bar = Style {
        fg: Some(SmolStr::new_static("bar")),
        ..Style::default()
    };
    let mut e = editor(
        "▌ aaaa bbbb cccc dddd eeee ffff",
        12,
        &[],
        move |_, layout| RowLayout {
            leads: vec![StyledText {
                text: "▌ ".to_owned(),
                spans: vec![TextSpan {
                    start: 0,
                    end: 1,
                    style: bar.clone(),
                }],
            }],
            ..layout
        },
    );
    let surface = painted(&mut e, 12);
    assert_eq!(
        lines(&surface, 4),
        ["▌ aaaa bbbb", "▌ cccc dddd", "▌ eeee ffff", "~"]
    );
    assert_eq!(
        (&surface.fgs[1][0][..], &surface.bgs[1][0][..]),
        ("bar", "cline")
    );
    assert_eq!(&surface.fgs[2][0][..], "bar");
    assert_eq!(&surface.fgs[0][0][..], "fg");
}

#[test]
fn leads_go_one_to_a_screen_line_and_the_last_repeats() {
    let mut e = editor(
        "a  one two three four five six seven",
        12,
        &[],
        |_, layout| RowLayout {
            leads: vec![lead("a  "), lead("b  "), lead("   ")],
            ..layout
        },
    );
    assert_eq!(
        lines(&painted(&mut e, 12), 5),
        [
            "a  one two",
            "a  three",
            "b  four",
            "   five six",
            "   seven"
        ]
    );
}

#[test]
fn leads_show_the_cursor_lines_background_only_on_the_cursor_row() {
    let mut e = editor("one two three four\nfive", 10, &[], |_, layout| RowLayout {
        leads: vec![lead("> ")],
        ..layout
    });
    assert_eq!(painted(&mut e, 10).bgs[1][0], "cline");
    keys(&mut e, "j");
    assert_eq!(painted(&mut e, 10).bgs[1][0], "bg");
}

#[test]
fn the_hang_is_the_widest_lead_and_a_narrower_one_is_padded_with_blanks() {
    let mut e = editor("aaa bbb ccc ddd eee fff", 10, &[], |_, layout| RowLayout {
        hang: 1,
        leads: vec![lead("-"), lead("+++")],
        ..layout
    });
    assert_eq!(
        lines(&painted(&mut e, 10), 4),
        ["aaa bbb", "-  ccc", "+++ddd", "+++eee fff"]
    );
}

#[test]
fn leads_are_not_text_for_yanks_and_for_motions_on_a_later_screen_line() {
    let text = "> one two three four five six";
    let leads = |_, layout: RowLayout| RowLayout {
        leads: vec![lead("> ")],
        ..layout
    };
    let mut y = editor(text, 12, &[], leads);
    keys(&mut y, "yy");
    assert_eq!(y.read_register('"').unwrap().text, text);

    let mut s = editor(text, 12, &[("screenlines", true)], leads);
    assert_eq!(
        lines(&painted(&mut s, 12), 3),
        ["> one two", "> three", "> four five"]
    );
    keys(&mut s, "jl0");
    assert_eq!(s.core.cursor().col, 10);
    assert_eq!(s.cursor_screen_position().map(|(x, _)| x), Some(2));
    keys(&mut s, "$");
    assert_eq!(s.core.cursor().col, 15);
    keys(&mut s, "yy");
    assert_eq!(s.read_register('"').unwrap().text, "three ");
}

fn first_row_label(_: usize, layout: RowLayout) -> RowLayout {
    RowLayout {
        first_width: Some(20),
        right: Some(lead("3:41 PM")),
        ..layout
    }
}

fn long_text() -> String {
    format!("Hello {}end", "word ".repeat(12))
}

#[test]
fn a_first_width_breaks_the_first_screen_line_early_and_its_right_label_ends_at_the_right_edge_while_later_lines_wrap_at_the_full_width()
 {
    let mut e = editor(&format!("{}\nnext", long_text()), 40, &[], |row, layout| {
        if row == 0 {
            first_row_label(row, layout)
        } else {
            layout
        }
    });
    let surface = painted(&mut e, 40);
    assert_eq!(
        lines(&surface, 4),
        [
            "Hello word word                  3:41 PM",
            "word word word word word word word word",
            "word word end",
            "next",
        ]
    );
    assert_eq!(&surface.fgs[0][39][..], "fg");
}

#[test]
fn the_first_screen_line_ends_with_a_greater_than_sign_where_a_double_width_character_does_not_fit_in_its_width()
 {
    let mut e = editor("abc界 def", 10, &[], |_, layout| RowLayout {
        first_width: Some(4),
        right: Some(lead("now")),
        ..layout
    });
    assert_eq!(lines(&painted(&mut e, 10), 2), ["abc>   now", "界? def"]);
}

#[test]
fn a_right_label_is_not_text_and_the_cursor_stays_on_the_text_of_the_first_screen_line() {
    let text = long_text();
    let mut e = editor(&text, 40, &[], first_row_label);
    keys(&mut e, "yy");
    assert_eq!(e.read_register('"').unwrap().text, text);
    keys(&mut e, "$");
    assert_eq!(e.core.cursor().col, text.len() - 1);
    keys(&mut e, "0g$");
    assert_eq!(e.core.cursor().col, 15);
    assert_eq!(e.cursor_screen_position(), Some((15, 0)));
    keys(&mut e, "gj");
    assert_eq!(e.cursor_screen_position().map(|(_, y)| y), Some(1));
}

#[test]
fn a_rows_linebreak_off_wraps_that_row_between_characters_while_its_neighbour_breaks_at_a_word() {
    let line = "aaaa bbbb cccc dddd";
    let mut e = editor(&format!("{line}\n{line}"), 12, &[], |row, layout| {
        RowLayout {
            linebreak: (row == 0).then_some(false),
            ..layout
        }
    });
    assert_eq!(
        lines(&painted(&mut e, 12), 4),
        ["aaaa bbbb cc", "cc dddd", "aaaa bbbb", "cccc dddd"]
    );
}
