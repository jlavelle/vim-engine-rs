use proptest::prelude::*;
use vim_engine_rs::block::{BlockOp, BlockPrepOptions, BlockRow, block_prep};
use vim_engine_rs::chars::{
    char_at, char_class, char_length, char_start, char_width, chars, class_runs, col_after,
    col_before, col_of_byte, display_text, is_composing, last_col, next_col, prev_col, to_lower,
    to_upper, toggle_case,
};
use vim_engine_rs::equivalence::equivalents;
use vim_engine_rs::utf8::{char_len, slice_chars};

fn cells(text: &str) -> usize {
    chars(text)
        .iter()
        .filter_map(|cluster| cluster.chars().next())
        .map(|ch| char_width(ch, 0, 8))
        .sum()
}

#[test]
fn characters_take_the_screen_cells_vim_gives_them() {
    assert_eq!(cells("\u{301}"), 1);
    assert_eq!(cells("e\u{301}"), 1);
    assert_eq!(cells("x\u{fe0f}"), 1);
    assert_eq!(cells("\x7f"), 2);
    assert_eq!(cells("\u{80}"), 4);
    assert_eq!(cells("\u{9f}"), 4);
    assert_eq!(cells("\u{200b}"), 6);
    assert_eq!(cells("a\u{200d}"), 7);
    assert_eq!(cells("\u{feff}"), 6);
    assert_eq!(cells("😀"), 2);
    assert_eq!(cells("\u{2705}"), 2);
    assert_eq!(cells("日"), 2);
    assert_eq!(cells("\u{a0}"), 1);
    assert_eq!(cells("\u{644}\u{627}"), 1);
    assert_eq!(cells("\u{1F468}\u{200d}\u{1F469}"), 10);
}

#[test]
fn tabs_reach_the_next_tab_stop_and_control_characters_show_as_two_cells() {
    assert_eq!(char_width('\t', 0, 8), 8);
    assert_eq!(char_width('\t', 5, 8), 3);
    assert_eq!(char_width('\t', 8, 8), 8);
    assert_eq!(char_width('\t', 3, 0), 1);
    assert_eq!(char_width('\x01', 0, 8), 2);
    assert_eq!(char_width('\0', 0, 8), 2);
    assert_eq!(display_text('\x01'), "^A");
    assert_eq!(display_text('\x1b'), "^[");
    assert_eq!(display_text('\x7f'), "^?");
    assert_eq!(display_text('\u{85}'), "<85>");
    assert_eq!(display_text('\u{200b}'), "<200b>");
    assert_eq!(display_text('a'), "a");
}

#[test]
fn a_character_is_a_code_point_and_the_composing_characters_after_it() {
    assert_eq!(
        chars("\u{301}\u{302}e\u{301}x😀\u{644}\u{627}\u{301}b"),
        [
            "\u{301}\u{302}",
            "e\u{301}",
            "x",
            "😀",
            "\u{644}\u{627}\u{301}",
            "b"
        ]
    );
    assert!(is_composing(0x301));
    assert!(is_composing(0xfe0f));
    assert!(!is_composing(0x41));
    assert!(!is_composing(0x2ff));
}

#[test]
fn composing_helpers_step_over_whole_characters() {
    let line = "ae\u{301}\u{302}b";
    assert_eq!(char_length(line, 0), 1);
    assert_eq!(char_length(line, 1), 3);
    assert_eq!(char_length(line, 4), 1);
    assert_eq!(char_length(line, 5), 0);
    assert_eq!(char_at(line, 1), "e\u{301}\u{302}");
    assert_eq!(char_at(line, 9), "");
    assert_eq!(next_col(line, 1), 4);
    assert_eq!(next_col(line, 5), 6);
    assert_eq!(char_start(line, 3), 1);
    assert_eq!(char_start(line, 2), 1);
    assert_eq!(char_start(line, 4), 4);
    assert_eq!(prev_col(line, 4), 1);
    assert_eq!(prev_col(line, 6), 5);
    assert_eq!(prev_col(line, 0), 0);
    assert_eq!(last_col(line), 4);
    assert_eq!(last_col(""), 0);
    assert_eq!(col_after(line, 0, 2), 4);
    assert_eq!(col_after(line, 0, 99), 5);
    assert_eq!(col_after(line, 7, 3), 7);
    assert_eq!(col_before(line, 4, 1), 1);
    assert_eq!(col_before(line, 4, 5), 0);
}

fn piece() -> impl Strategy<Value = &'static str> {
    prop::sample::select(vec![
        "a",
        " ",
        "\t",
        "é",
        "e\u{301}",
        "😀",
        "日",
        "\u{644}",
        "\u{627}",
        "\u{301}",
        "\u{fe0f}",
        "x\u{200d}",
    ])
}

proptest! {
    #[test]
    fn stepping_forward_and_back_stops_at_the_same_character_starts(
        pieces in prop::collection::vec(piece(), 0..12)
    ) {
        let line: String = pieces.concat();
        let len = char_len(&line);
        let mut starts = Vec::new();
        let mut col = 0;
        while col < len {
            starts.push(col);
            col = next_col(&line, col);
        }
        let stepped: Vec<&str> = starts
            .iter()
            .map(|&col| slice_chars(&line, col, next_col(&line, col)))
            .collect();
        prop_assert_eq!(stepped, chars(&line));
        for (i, &col) in starts.iter().enumerate() {
            prop_assert_eq!(char_start(&line, col), col);
            if i > 0 {
                prop_assert_eq!(prev_col(&line, col), starts[i - 1]);
            }
            let next = starts.get(i + 1).copied().unwrap_or(len);
            for inside in col + 1..next {
                prop_assert_eq!(char_start(&line, inside), col);
            }
        }
    }
}

#[test]
fn a_byte_column_maps_to_the_code_point_that_holds_it() {
    let line = "aé😀b";
    assert_eq!(col_of_byte(line, 0), 0);
    assert_eq!(col_of_byte(line, 2), 1);
    assert_eq!(col_of_byte(line, 5), 2);
    assert_eq!(col_of_byte(line, 7), 3);
    assert_eq!(col_of_byte(line, 9), 5);
}

#[test]
fn case_changes_map_one_code_point_at_a_time() {
    assert_eq!(to_upper("straße ǆ"), "STRAẞE Ǆ");
    assert_eq!(to_lower("İSTANBUL ǅ"), "istanbul ǅ");
    assert_eq!(toggle_case("aÉ ß ǅ µ"), "Aé ẞ Ǆ Μ");
}

#[test]
fn characters_fall_into_vims_word_classes() {
    let classes: Vec<u32> = [
        '×', '÷', 'é', 'ª', 'µ', 'º', '\u{a0}', '¡', '𝒜', '😀', '日', '\u{301}',
    ]
    .into_iter()
    .map(char_class)
    .collect();
    assert_eq!(classes, [2, 2, 2, 1, 2, 1, 0, 1, 1, 3, 0x4e00, 2]);
    assert_eq!(char_class(' '), 0);
    assert_eq!(char_class('_'), 2);
    assert_eq!(char_class('-'), 1);
    assert_eq!(char_class('7'), 2);
}

#[test]
fn class_runs_cover_everything_from_u0100_and_agree_with_char_class() {
    let runs = class_runs();
    assert_eq!(runs.first().map(|run| run.first), Some(0x100));
    assert_eq!(runs.last().map(|run| run.last), Some(0x10_ffff));
    for pair in runs.windows(2) {
        assert_eq!(pair[0].last + 1, pair[1].first);
        assert_ne!(pair[0].class, pair[1].class);
    }
    for run in &runs {
        for code in [run.first, run.last, run.first + (run.last - run.first) / 2] {
            if let Some(ch) = char::from_u32(code) {
                assert_eq!(char_class(ch), run.class, "U+{code:04X}");
            }
        }
    }
}

#[test]
fn equivalence_classes_list_the_characters_a_bracketed_equals_matches() {
    let a = equivalents('a');
    assert!(a.starts_with('a'));
    assert!(a.contains('à') && a.contains('å') && a.contains('ạ'));
    assert!(!a.contains('A'));
    assert!(equivalents('E').contains('É'));
    assert_eq!(equivalents('é'), equivalents('e'));
    assert_eq!(equivalents('!'), "!");
}

fn prep(line: &str, start: usize, end: usize, is_del: bool, op: BlockOp) -> BlockRow {
    block_prep(
        line,
        start,
        end,
        BlockPrepOptions {
            is_del,
            op,
            tabstop: 8,
        },
    )
}

#[test]
fn a_block_row_inside_the_line_takes_whole_characters() {
    assert_eq!(
        prep("abcdef", 1, 3, false, BlockOp::Other),
        BlockRow {
            textcol: 1,
            textlen: 3,
            startspaces: 0,
            endspaces: 0,
            is_short: false,
            is_one_char: false,
            start_vcol: 1,
            end_vcol: 4,
            start_char_vcols: 1,
            end_char_vcols: 1,
        }
    );
}

#[test]
fn a_row_that_ends_before_the_block_is_short() {
    let row = prep("ab", 3, 5, false, BlockOp::Other);
    assert!(row.is_short);
    assert_eq!((row.textcol, row.textlen, row.endspaces), (2, 0, 3));
    let row = prep("ab", 3, 5, true, BlockOp::Other);
    assert!(row.is_short);
    assert_eq!(row.endspaces, 0);
    let row = prep("ab", 3, 5, true, BlockOp::Append);
    assert_eq!(row.endspaces, 3);
}

#[test]
fn a_block_inside_a_tab_is_made_of_spaces() {
    let row = prep("\tab", 2, 4, true, BlockOp::Other);
    assert!(row.is_one_char);
    assert_eq!(
        (row.textcol, row.textlen, row.startspaces, row.endspaces),
        (0, 1, 2, 3)
    );
    let row = prep("\tab", 2, 4, false, BlockOp::Insert);
    assert!(row.is_one_char);
    assert_eq!((row.startspaces, row.endspaces), (6, 2));
}

#[test]
fn a_block_edge_inside_a_wide_character_cuts_it() {
    let row = prep("日本語", 1, 2, true, BlockOp::Other);
    assert_eq!(
        (row.textcol, row.textlen, row.startspaces, row.endspaces),
        (0, 2, 1, 1)
    );
}

proptest! {
    #[test]
    fn ascii_blocks_take_exactly_the_columns_they_cover(
        line in "[a-z]{0,12}",
        start in 0usize..14,
        width in 1usize..6,
    ) {
        let end = start + width - 1;
        let row = prep(&line, start, end, false, BlockOp::Other);
        let len = line.len();
        prop_assert_eq!(row.textcol, start.min(len));
        prop_assert_eq!(row.textlen, len.min(end + 1).saturating_sub(start));
        prop_assert_eq!(row.is_short, len <= end);
        prop_assert_eq!(row.startspaces, 0);
    }
}
