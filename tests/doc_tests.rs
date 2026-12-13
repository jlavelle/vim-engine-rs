use proptest::prelude::*;
use vim_engine_rs::doc::{Doc, MemoryDoc, join_lines};
use vim_engine_rs::pos::{Pos, offset_to_pos, pos_to_offset};
use vim_engine_rs::utf8::char_len;

fn rows_strategy(max: usize) -> impl Strategy<Value = Vec<String>> {
    prop_oneof![
        prop::collection::vec("[ab]{0,3}", 1..=3),
        (1..=max, 0usize..1000)
            .prop_map(|(count, seed)| (0..count).map(|i| "ab".repeat((seed + i) % 3)).collect()),
    ]
}

#[derive(Debug, Clone)]
enum Edit {
    Replace {
        per_mille: usize,
        span: usize,
        rows: Vec<String>,
        read: bool,
    },
    SetText {
        rows: Vec<String>,
        read: bool,
    },
}

fn edit_strategy() -> impl Strategy<Value = Edit> {
    prop_oneof![
        (
            0usize..1000,
            prop_oneof![0usize..=3, 300usize..=600, 0usize..=3000],
            rows_strategy(1500),
            any::<bool>()
        )
            .prop_map(|(per_mille, span, rows, read)| Edit::Replace {
                per_mille,
                span,
                rows,
                read
            }),
        (rows_strategy(3000), any::<bool>()).prop_map(|(rows, read)| Edit::SetText { rows, read }),
    ]
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(100))]

    #[test]
    fn the_text_is_the_lines_joined_after_any_edits_read_between_them_or_not(
        rows in rows_strategy(3000),
        edits in prop::collection::vec(edit_strategy(), 0..30),
    ) {
        let mut doc = MemoryDoc::new(&rows.join("\n"));
        for edit in edits {
            let read = match edit {
                Edit::SetText { rows, read } => {
                    doc.set_text(&rows.join("\n"));
                    read
                }
                Edit::Replace { per_mille, span, rows, read } => {
                    let lines = doc.lines();
                    let row = per_mille * lines.len() / 1000;
                    let end = (lines.len() - 1).min(row + span);
                    let col = 1.min(char_len(&lines[row]));
                    let end_col = if end == row { col } else { 0 };
                    doc.replace(Pos::new(row, col), Pos::new(end, end_col), &rows.join("\n"));
                    read
                }
            };
            if read {
                prop_assert_eq!(doc.text(), join_lines(doc.lines()));
            }
        }
        prop_assert_eq!(doc.text(), join_lines(doc.lines()));
    }
}

#[test]
fn edits_at_and_across_the_seams_between_pieces_keep_the_text_whole() {
    let rows: Vec<String> = (0..2000).map(|i| i.to_string()).collect();
    let text = rows.join("\n");
    let big_insert = rows[..300].join("\n");
    let starts: Vec<usize> = [0usize, 500, 1000, 1500, 1999]
        .iter()
        .flat_map(|&row| (0..9).filter_map(move |i| (row + i).checked_sub(4)))
        .filter(|&row| row < 2000)
        .collect();
    for &start in &starts {
        for span in [0usize, 1, 2, 120, 380, 499, 500, 501, 2000] {
            for inserted in ["x", "x\ny", big_insert.as_str()] {
                let mut doc = MemoryDoc::new(&text);
                doc.replace(Pos::new(0, 0), Pos::new(0, 0), "");
                doc.text();
                let end = 1999.min(start + span);
                let end_col = char_len(&doc.lines()[end]);
                doc.replace(Pos::new(start, 0), Pos::new(end, end_col), inserted);
                assert_eq!(doc.text(), join_lines(doc.lines()));
                let last = doc.lines().len() - 1;
                doc.replace(Pos::new(last, 0), Pos::new(last, 0), "z\n");
                doc.replace(Pos::new(0, 0), Pos::new(0, 0), "a\n");
                assert_eq!(doc.text(), join_lines(doc.lines()));
            }
        }
    }
}

fn line_strategy() -> impl Strategy<Value = String> {
    prop::collection::vec(prop::sample::select(vec!["a", "é", "😀", " ", "日"]), 0..6)
        .prop_map(|pieces| pieces.concat())
}

proptest! {
    #[test]
    fn an_offset_maps_to_a_position_and_back_in_the_slice_and_the_cached_forms(
        lines in prop::collection::vec(line_strategy(), 1..30),
        per_mille in 0usize..1000,
    ) {
        let total = join_lines(&lines).chars().count();
        let offset = per_mille * (total + 1) / 1000;
        let doc = MemoryDoc::new(&join_lines(&lines));
        let pos = offset_to_pos(&lines, offset);
        prop_assert_eq!(pos_to_offset(&lines, pos), offset);
        prop_assert_eq!(doc.offset_to_pos(offset), pos);
        prop_assert_eq!(doc.pos_to_offset(pos), offset);
    }
}
