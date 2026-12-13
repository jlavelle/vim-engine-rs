use proptest::prelude::*;
use smol_str::SmolStr;
use vim_engine_rs::chars::{char_width, chars};
use vim_engine_rs::grid::{Grid, GridCell};
use vim_engine_rs::paint::Cell;

fn blank() -> Cell {
    Cell::new(SmolStr::new_static("text"), SmolStr::new_static("bg"))
}

fn cells() -> impl Strategy<Value = Cell> {
    prop_oneof![
        Just(blank()),
        Just(Cell::new(
            SmolStr::new_static("a"),
            SmolStr::new_static("b")
        )),
        Just(Cell {
            bold: true,
            ..Cell::new(SmolStr::new_static("c"), SmolStr::new_static("d"))
        }),
    ]
}

type Draw = (String, isize, isize, Cell);

fn draws(text: impl Strategy<Value = String>, max: usize) -> impl Strategy<Value = Vec<Draw>> {
    prop::collection::vec((text, -4isize..14, -1isize..3, cells()), 0..max)
}

fn ascii() -> impl Strategy<Value = String> {
    "[abc xyz|-]{0,12}"
}

/// Text of narrow, double-width and composing characters.
fn mixed() -> impl Strategy<Value = String> {
    prop::collection::vec(
        prop_oneof!["a", "b", " ", "漢", "字", "🙂", "\u{301}"],
        0..10,
    )
    .prop_map(|parts| parts.concat())
}

fn draw_all(grid: &mut Grid, draws: &[Draw]) {
    for (text, x, y, cell) in draws {
        grid.draw_text_at(text, *x, *y, cell);
    }
}

fn is_wide(text: &str) -> bool {
    text.chars()
        .next()
        .is_some_and(|c| char_width(c, 0, 1) == 2)
}

proptest! {
    #[test]
    fn narrow_text_lands_as_a_string_splice_clipped_to_the_grid(draws in draws(ascii(), 12)) {
        let mut grid = Grid::new(10, 3, &blank());
        let mut model = vec![vec![' '; 10]; 3];
        for (text, x, y, cell) in &draws {
            grid.draw_text_at(text, *x, *y, cell);
            for (i, ch) in text.chars().enumerate() {
                let column = x + i as isize;
                if let (Ok(row), Ok(column)) = (usize::try_from(*y), usize::try_from(column))
                    && row < 3
                    && column < 10
                {
                    model[row][column] = ch;
                }
            }
        }
        let expected: Vec<String> = model.iter().map(|row| row.iter().collect()).collect();
        prop_assert_eq!(grid.lines(), expected);
    }

    #[test]
    fn every_row_fills_the_width_and_each_double_width_glyph_is_followed_by_its_tail_and_nothing_else_is(
        draws in draws(mixed(), 12),
    ) {
        let mut grid = Grid::new(9, 3, &blank());
        draw_all(&mut grid, &draws);
        for row in grid.rows() {
            prop_assert_eq!(row.len(), 9);
            let leads: Vec<bool> = row
                .iter()
                .map(|cell| matches!(cell, GridCell::Glyph { text, .. } if is_wide(text)))
                .collect();
            let tails: Vec<bool> = (0..9)
                .map(|x| matches!(row.get(x + 1), Some(GridCell::Tail { .. })))
                .collect();
            prop_assert_eq!(tails, leads);
            let starts_with_a_glyph = matches!(row[0], GridCell::Glyph { .. });
            prop_assert!(starts_with_a_glyph);
        }
    }

    #[test]
    fn a_draw_changes_only_the_cells_it_covers_and_the_halves_of_double_width_characters_it_cuts(
        before in draws(mixed(), 8),
        (text, x, y, cell) in (mixed(), -4isize..14, -1isize..3, cells()),
    ) {
        let mut grid = Grid::new(9, 3, &blank());
        draw_all(&mut grid, &before);
        let was = grid.rows().to_vec();
        grid.draw_text_at(&text, x, y, &cell);
        let span: isize = chars(&text)
            .iter()
            .map(|ch| if is_wide(ch) { 2 } else { isize::from(!ch.starts_with('\u{301}')) })
            .sum();
        let far = |rows: &[Vec<GridCell>]| -> Vec<GridCell> {
            rows.iter()
                .enumerate()
                .flat_map(|(row, cells)| {
                    cells
                        .iter()
                        .enumerate()
                        .filter(move |(column, _)| {
                            let column = *column as isize;
                            row as isize != y || column < x - 2 || column > x + span
                        })
                        .map(|(_, cell)| cell.clone())
                })
                .collect()
        };
        prop_assert_eq!(far(grid.rows()), far(&was));
    }

    #[test]
    fn drawing_the_same_text_twice_leaves_what_drawing_it_once_does(
        before in draws(mixed(), 8),
        (text, x, y, cell) in (mixed(), -4isize..14, -1isize..3, cells()),
    ) {
        prop_assume!(!text.starts_with('\u{301}'));
        let mut once = Grid::new(9, 3, &blank());
        let mut twice = Grid::new(9, 3, &blank());
        for grid in [&mut once, &mut twice] {
            draw_all(grid, &before);
            grid.draw_text_at(&text, x, y, &cell);
        }
        twice.draw_text_at(&text, x, y, &cell);
        prop_assert_eq!(twice.rows(), once.rows());
    }
}

#[test]
fn a_composing_character_joins_the_character_before_it_double_width_or_not_and_a_double_width_one_at_the_edge_leaves_a_blank()
 {
    let mut grid = Grid::new(4, 1, &blank());
    grid.draw_text_at("e\u{301}漢", 0, 0, &blank());
    grid.draw_text_at("字", 3, 0, &blank());
    assert_eq!(grid.lines(), ["e\u{301}漢 "]);
    grid.draw_text_at("x", 2, 0, &blank());
    assert_eq!(grid.lines(), ["e\u{301} x "]);
    grid.draw_text_at("漢", 0, 0, &blank());
    grid.draw_text_at("\u{301}", 2, 0, &blank());
    assert_eq!(grid.lines(), ["漢\u{301}x "]);
}
