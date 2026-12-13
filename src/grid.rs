use crate::chars::{char_width, chars, is_composing};
use crate::paint::{Cell, Surface};

/// One cell of a grid. A glyph shows a character with any composing characters after it. A double-width glyph also
/// takes the cell after it, which is its tail.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GridCell {
    Glyph { text: String, cell: Cell },
    Tail { cell: Cell },
}

impl GridCell {
    fn glyph(text: impl Into<String>, cell: Cell) -> Self {
        Self::Glyph {
            text: text.into(),
            cell,
        }
    }

    fn cell(&self) -> &Cell {
        match self {
            Self::Glyph { cell, .. } | Self::Tail { cell } => cell,
        }
    }
}

/// The columns `ch` takes on screen, for a printable character as painting draws it.
fn columns(ch: &str) -> usize {
    match ch.chars().next() {
        Some(first) if u32::from(first) >= 0x100 && char_width(first, 0, 1) == 2 => 2,
        _ => 1,
    }
}

/// A surface that keeps what is drawn on it as `width` by `height` cells, for a host with no terminal, such as a test
/// that reads back a painted window. Text drawn past an edge is dropped, a double-width character that does not fit
/// before the right edge leaves a blank, and a character drawn over half of a double-width one blanks its other half,
/// as a terminal does.
#[derive(Debug, Clone)]
pub struct Grid {
    width: usize,
    height: usize,
    cells: Vec<Vec<GridCell>>,
}

impl Grid {
    pub fn new(width: usize, height: usize, blank: &Cell) -> Self {
        Self {
            width,
            height,
            cells: vec![vec![GridCell::glyph(" ", blank.clone()); width]; height],
        }
    }

    pub const fn width(&self) -> usize {
        self.width
    }

    pub const fn height(&self) -> usize {
        self.height
    }

    /// Draws `text` with its first character at column `x` of row `y`, either of which may lie outside the grid.
    pub fn draw_text_at(&mut self, text: &str, x: isize, y: isize, cell: &Cell) {
        let Some(row_index) = usize::try_from(y).ok().filter(|row| *row < self.height) else {
            return;
        };
        let width = self.width;
        let row = &mut self.cells[row_index];
        let mut at = x;
        for ch in chars(text) {
            let composing = ch
                .chars()
                .next()
                .is_some_and(|first| is_composing(u32::from(first)));
            if composing {
                Self::compose(row, at - 1, ch);
                continue;
            }
            let columns = columns(ch);
            if let Ok(column) = usize::try_from(at)
                && column < width
            {
                let drawn = if columns == 1 || column + 1 < width {
                    ch
                } else {
                    " "
                };
                Self::put(row, column, drawn, cell);
            }
            at += columns as isize;
        }
    }

    /// The cell at column `x` of row `y`, or none outside the grid.
    pub fn at(&self, x: usize, y: usize) -> Option<&GridCell> {
        self.cells.get(y)?.get(x)
    }

    /// Every row, top first, as its cells.
    pub fn rows(&self) -> &[Vec<GridCell>] {
        &self.cells
    }

    /// Every row's text, top first, with each double-width character once.
    pub fn lines(&self) -> Vec<String> {
        self.cells
            .iter()
            .map(|row| {
                row.iter()
                    .filter_map(|cell| match cell {
                        GridCell::Glyph { text, .. } => Some(text.as_str()),
                        GridCell::Tail { .. } => None,
                    })
                    .collect()
            })
            .collect()
    }

    fn put(row: &mut [GridCell], x: usize, ch: &str, cell: &Cell) {
        Self::unpair(row, x);
        row[x] = GridCell::glyph(ch, cell.clone());
        if columns(ch) == 2 {
            Self::unpair(row, x + 1);
            row[x + 1] = GridCell::Tail { cell: cell.clone() };
        }
    }

    /// Blanks the other half of a double-width character that column `x` is part of, before `x` is drawn over.
    fn unpair(row: &mut [GridCell], x: usize) {
        if matches!(row.get(x), Some(GridCell::Tail { .. })) && x > 0 {
            row[x - 1] = GridCell::glyph(" ", row[x - 1].cell().clone());
        } else if let Some(GridCell::Tail { cell }) = row.get(x + 1) {
            row[x + 1] = GridCell::glyph(" ", cell.clone());
        }
    }

    /// Adds a composing character to the character at column `x`, or to the double-width one whose tail is there.
    fn compose(row: &mut [GridCell], x: isize, ch: &str) {
        let Ok(x) = usize::try_from(x) else {
            return;
        };
        let target = if matches!(row.get(x), Some(GridCell::Tail { .. })) {
            x.saturating_sub(1)
        } else {
            x
        };
        if let Some(GridCell::Glyph { text, cell }) = row.get(target) {
            let composed = GridCell::glyph(format!("{text}{ch}"), cell.clone());
            row[target] = composed;
        }
    }
}

impl Surface for Grid {
    fn draw_text(&mut self, text: &str, x: usize, y: usize, cell: &Cell) {
        self.draw_text_at(
            text,
            isize::try_from(x).unwrap_or(isize::MAX),
            isize::try_from(y).unwrap_or(isize::MAX),
            cell,
        );
    }
}
