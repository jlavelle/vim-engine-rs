mod common;

use common::{editor_with, keys, test_theme};
use proptest::prelude::*;
use vim_engine_rs::options::OptionValue;
use vim_engine_rs::paint::{
    Cell, PaintOptions, RowStyles, Style, StyleSpan, Surface, paint_window, style_at,
};

fn styles() -> impl Strategy<Value = Style> {
    prop_oneof![
        Just(Style {
            fg: Some("a".into()),
            ..Style::default()
        }),
        Just(Style {
            bg: Some("b".into()),
            ..Style::default()
        }),
        Just(Style {
            bold: Some(true),
            ..Style::default()
        }),
        Just(Style {
            fg: Some("c".into()),
            underline: Some(true),
            ..Style::default()
        }),
        Just(Style::default()),
    ]
}

fn spans() -> impl Strategy<Value = Vec<StyleSpan>> {
    prop::collection::vec((0usize..40, 0usize..12, styles(), 0i32..3), 0..40).prop_map(|list| {
        let mut spans: Vec<StyleSpan> = list
            .into_iter()
            .map(|(start, length, style, priority)| StyleSpan {
                row: 0,
                start,
                end: start + length,
                style,
                priority,
            })
            .collect();
        spans.sort_by_key(|span| span.priority);
        spans
    })
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(500))]

    #[test]
    fn a_rows_styles_are_what_style_at_gives_at_every_index_of_each_stretch(
        spans in spans(),
        mut indices in prop::collection::vec(0usize..60, 0..30),
    ) {
        let base = Cell::new("text", "bg");
        let mut row = RowStyles::new(Some(&spans));
        indices.sort_unstable();
        for index in indices {
            let cell = row.at(&base, index);
            prop_assert!(row.until > index);
            for i in index..row.until.min(70) {
                prop_assert_eq!(&cell, &style_at(&base, Some(&spans), i));
            }
        }
    }
}

struct FirstRow(Vec<Option<(char, Cell)>>);

impl Surface for FirstRow {
    fn draw_text(&mut self, text: &str, x: usize, y: usize, cell: &Cell) {
        if y == 0 {
            for (i, ch) in text.chars().enumerate() {
                if let Some(slot) = self.0.get_mut(x + i) {
                    *slot = Some((ch, cell.clone()));
                }
            }
        }
    }
}

#[test]
fn paint_window_draws_each_jump_label_over_its_match_while_the_engine_waits_for_a_label() {
    let mut e = editor_with(
        "foo bar foo baz foo",
        &[
            ("number", OptionValue::Bool(false)),
            ("relativenumber", OptionValue::Bool(false)),
        ],
    );
    let mut theme = test_theme();
    theme.groups.insert(
        "JumpLabel".to_owned(),
        Style {
            fg: Some("label-fg".into()),
            bg: Some("label-bg".into()),
            bold: Some(true),
            ..Style::default()
        },
    );
    let paint = |e: &mut vim_engine_rs::engine::VimEngine| {
        let view = e.window_views().pop().unwrap();
        let mut surface = FirstRow(vec![None; 19]);
        paint_window(&mut surface, e, &view, &mut PaintOptions::new(&theme));
        surface.0
    };
    keys(&mut e, "gSf");
    let waiting = paint(&mut e);
    let text: String = waiting
        .iter()
        .map(|c| c.as_ref().map_or('?', |(ch, _)| *ch))
        .collect();
    assert_eq!(text, "foo bar aoo baz soo");
    let (_, label) = waiting[8].clone().unwrap();
    assert_eq!(
        (label.fg.as_str(), label.bg.as_str(), label.bold),
        ("label-fg", "label-bg", true)
    );
    keys(&mut e, "s");
    let text: String = paint(&mut e)
        .iter()
        .map(|c| c.as_ref().map_or('?', |(ch, _)| *ch))
        .collect();
    assert_eq!(text, "foo bar foo baz foo");
}
