use std::collections::HashMap;

use proptest::prelude::*;
use vim_engine_rs::algebra::folds::{
    self, AdjustAmount, Fold, Forest, RangeSpec, TransportOptions, close, closed_at, create,
    create_fold, folds_at, folds_from_indent_levels, follow_level, from_folds, from_ranges,
    indent_folds, indent_levels, keep_state, mark_adjust, mark_tall, marker_folds, move_to, open,
    operate_range, remove, remove_range, set_manual, settle, to_folds, toggle, transport_folds,
    update_indent_folds,
};
use vim_engine_rs::algebra::gap_buffer::GapBuffer;
use vim_engine_rs::algebra::history::{Anchor, History};
use vim_engine_rs::algebra::patch::{
    Change, Edit, TransportResult, apply_patch, edit_of, invert, transport,
};
use vim_engine_rs::algebra::view::{
    LineOptions, ViewOptions, ViewText, row_of_unit, screen_lines, scroll_top, unit_of,
    window_column, wrap_segments,
};
use vim_engine_rs::algebra::zipper::Zipper;
use vim_engine_rs::doc::text_in_range;
use vim_engine_rs::pos::{Pos, offset_to_pos};
use vim_engine_rs::utf8::char_len;

#[derive(Debug, Clone)]
enum FoldOp {
    Create(usize, usize, bool),
    Open(usize),
    Close(usize),
    Toggle(usize),
    Remove(usize),
}

fn fold_op_strategy() -> impl Strategy<Value = FoldOp> {
    prop_oneof![
        3 => (0usize..40, 0usize..40, any::<bool>()).prop_map(|(a, b, c)| FoldOp::Create(a, b, c)),
        1 => (0usize..40).prop_map(FoldOp::Open),
        1 => (0usize..40).prop_map(FoldOp::Close),
        1 => (0usize..40).prop_map(FoldOp::Toggle),
        1 => (0usize..40).prop_map(FoldOp::Remove),
    ]
}

fn build_forest(rows: usize, ops: &[FoldOp]) -> Forest {
    let mut forest = folds::empty_forest();
    for op in ops {
        match *op {
            FoldOp::Create(a, b, closed) => {
                let x = a % rows;
                let y = b % rows;
                let (lo, hi) = if x <= y { (x, y) } else { (y, x) };
                forest = create(&forest, lo, hi, closed);
            }
            FoldOp::Open(r) => forest = open(&forest, r % rows, 1),
            FoldOp::Close(r) => forest = close(&forest, r % rows, 1),
            FoldOp::Toggle(r) => forest = toggle(&forest, r % rows, 1, None),
            FoldOp::Remove(r) => forest = remove(&forest, r % rows, false),
        }
    }
    forest
}

fn assert_well_formed(forest: &[Fold], within: Option<&Fold>) {
    for (i, fold) in forest.iter().enumerate() {
        assert!(fold.start <= fold.end);
        if i > 0 {
            assert!(forest[i - 1].end < fold.start);
        }
        if let Some(parent) = within {
            assert!(fold.start >= parent.start);
            assert!(fold.end <= parent.end);
        }
        assert_well_formed(&fold.children, Some(fold));
    }
}

fn text_strategy() -> impl Strategy<Value = String> {
    proptest::collection::vec(
        prop_oneof![Just('a'), Just('b'), Just(' '), Just('\n')],
        0..=12,
    )
    .prop_map(|v| v.into_iter().collect())
}

fn change_for(text: &str, a: usize, b: usize, new_text: &str) -> Change {
    let lines: Vec<String> = text.split('\n').map(str::to_owned).collect();
    let len = text.chars().count();
    let x = a % (len + 1);
    let y = b % (len + 1);
    let (from, to) = if x <= y { (x, y) } else { (y, x) };
    let start = offset_to_pos(&lines, from);
    let end = offset_to_pos(&lines, to);
    Change {
        start,
        old_text: text_in_range(&lines, start, end),
        new_text: new_text.to_owned(),
    }
}

fn apply_str(text: &str, patch: &[Change]) -> String {
    let mut lines: Vec<String> = text.split('\n').map(str::to_owned).collect();
    apply_patch(&mut lines, patch);
    lines.join("\n")
}

fn pos_in(text: &str, n: usize) -> Pos {
    let lines: Vec<String> = text.split('\n').map(str::to_owned).collect();
    offset_to_pos(&lines, n % (text.chars().count() + 1))
}

#[derive(Debug, Clone)]
enum HistOp {
    Edit(usize, usize, String),
    Undo,
    Redo,
    Goto(isize),
    Limit(usize),
}

fn hist_op_strategy() -> impl Strategy<Value = HistOp> {
    prop_oneof![
        (0usize..30, 0usize..30, text_strategy()).prop_map(|(a, b, t)| HistOp::Edit(a, b, t)),
        Just(HistOp::Undo),
        Just(HistOp::Redo),
        (-3isize..=3).prop_map(HistOp::Goto),
        (0usize..=4).prop_map(HistOp::Limit),
    ]
}

fn sum_around(z: &Zipper<i32>) -> i32 {
    z.before.last().copied().unwrap_or(0) + z.focus + z.after.first().copied().unwrap_or(0)
}

fn focus_index(z: &Zipper<i32>) -> i32 {
    z.position() as i32 * 10 + z.focus
}

proptest! {
    #[test]
    fn prop_fold_forests_well_formed(
        rows in 1usize..=30,
        ops in proptest::collection::vec(fold_op_strategy(), 0..=12),
    ) {
        let forest = build_forest(rows, &ops);
        assert_well_formed(&to_folds(&forest), None);
    }

    #[test]
    fn prop_fold_close_open_identity(
        rows in 1usize..=30,
        ops in proptest::collection::vec(fold_op_strategy(), 0..=12),
        pick in 0usize..100,
    ) {
        let forest = build_forest(rows, &ops);
        let row = pick % rows;
        if folds_at(&forest, row).iter().all(|f| !f.closed) {
            prop_assert_eq!(
                to_folds(&open(&close(&forest, row, 1), row, 1)),
                to_folds(&forest)
            );
        }
    }

    #[test]
    fn prop_view_galois_connection(
        rows in 1usize..=30,
        ops in proptest::collection::vec(fold_op_strategy(), 0..=12),
        cursor_pick in 0usize..100,
    ) {
        let forest = build_forest(rows, &ops);
        let lines: Vec<String> = (0..rows).map(|i| "x".repeat(i % 9)).collect();
        let text = ViewText { lines: &lines, folds: &forest };
        let cursor = cursor_pick % rows;
        let unit = unit_of(text, cursor);
        prop_assert_eq!(unit_of(text, row_of_unit(text, unit)), unit);
        prop_assert!(row_of_unit(text, unit) <= cursor);
        if cursor > 0 {
            prop_assert!(unit_of(text, cursor - 1) <= unit);
        }
    }

    #[test]
    fn prop_scroll_top_keeps_cursor_visible(
        rows in 1usize..=30,
        ops in proptest::collection::vec(fold_op_strategy(), 0..=12),
        top_pick in 0usize..100,
        cursor_pick in 0usize..100,
        height in 1usize..=10,
        scrolloff in 0usize..=4,
        wrap in any::<bool>(),
    ) {
        let forest = build_forest(rows, &ops);
        let lines: Vec<String> = (0..rows).map(|i| "x".repeat(i % 9)).collect();
        let text = ViewText { lines: &lines, folds: &forest };
        let top = top_pick % rows;
        let cursor = cursor_pick % rows;
        let view = ViewOptions::new(6, wrap, 4, false);
        let next = scroll_top(text, top, cursor, height, scrolloff, view);
        let shown: Vec<usize> = screen_lines(text, next, height, view, 0)
            .into_iter()
            .map(vim_engine_rs::algebra::view::ScreenLine::row)
            .collect();
        let target = closed_at(&forest, cursor).map_or(cursor, |f| f.start);
        prop_assert!(shown.contains(&target));
    }

    #[test]
    fn prop_wrap_segments_partition_the_line_into_screen_lines_in_order(
        chars in proptest::collection::vec(prop_oneof![Just('a'), Just(' '), Just('\t'), Just('\u{754C}')], 0..=30),
        linebreak in any::<bool>(),
    ) {
        let line: String = chars.into_iter().collect();
        let options = LineOptions::new(6, true, 4, linebreak);
        let segments = wrap_segments(&line, &options);
        prop_assert_eq!(segments[0].start, 0);
        prop_assert_eq!(segments.last().unwrap().end, char_len(&line));
        let mut previous_row: isize = -1;
        for (i, s) in segments.iter().enumerate() {
            if i > 0 {
                prop_assert_eq!(s.start, segments[i - 1].end);
            }
            if s.end == s.start {
                continue;
            }
            let row = (window_column(&line, s.start, &options) / 6) as isize;
            for at in s.start..s.end {
                prop_assert_eq!((window_column(&line, at, &options) / 6) as isize, row);
            }
            prop_assert!(row > previous_row);
            previous_row = row;
        }
    }

    #[test]
    fn prop_from_ranges_matches_sequential_create(
        items in proptest::collection::vec((0usize..=40, 0usize..=12, any::<bool>()), 0..=12),
        laminar in any::<bool>(),
    ) {
        let mut ranges: Vec<RangeSpec> = items
            .into_iter()
            .filter(|&(_, length, _)| length > 0)
            .map(|(start, length, closed)| RangeSpec { start, end: start + length - 1, closed })
            .collect();
        if laminar {
            let mut kept: Vec<RangeSpec> = Vec::new();
            for r in ranges {
                if kept.iter().all(|o| r.end < o.start || o.end < r.start || (o.start <= r.start && r.end <= o.end)) {
                    kept.push(r);
                }
            }
            ranges = kept;
        }
        let mut sorted = ranges.clone();
        sorted.sort_by(|a, b| a.start.cmp(&b.start).then_with(|| b.end.cmp(&a.end)));
        let mut expected = folds::empty_forest();
        for r in &sorted {
            expected = create(&expected, r.start, r.end, r.closed);
        }
        prop_assert_eq!(to_folds(&from_ranges(&ranges)), to_folds(&expected));
    }

    #[test]
    fn prop_patch_inverse_restores_text(
        text in text_strategy(),
        steps in proptest::collection::vec((0usize..30, 0usize..30, text_strategy()), 0..=6),
    ) {
        let mut current = text.clone();
        let mut patch = Vec::new();
        for (a, b, ins) in steps {
            let change = change_for(&current, a, b, &ins);
            current = apply_str(&current, std::slice::from_ref(&change));
            patch.push(change);
        }
        prop_assert_eq!(apply_str(&current, &invert(&patch)), text);
    }

    #[test]
    fn prop_transport_preserves_order(
        text in text_strategy(),
        a in 0usize..30,
        b in 0usize..30,
        ins in text_strategy(),
        p in 0usize..30,
        q in 0usize..30,
    ) {
        let change = change_for(&text, a, b, &ins);
        let lines: Vec<String> = text.split('\n').map(str::to_owned).collect();
        let edit = edit_of(&change, &lines);
        let mut pts = [pos_in(&text, p), pos_in(&text, q)];
        pts.sort();
        prop_assert!(transport(&edit, pts[0]).pos <= transport(&edit, pts[1]).pos);
    }

    #[test]
    fn prop_insert_delete_transport_roundtrip(
        text in text_strategy(),
        at in 0usize..30,
        ins in text_strategy(),
        p in 0usize..30,
    ) {
        let insertion = change_for(&text, at, at, &ins);
        let after = apply_str(&text, std::slice::from_ref(&insertion));
        let removal = invert(std::slice::from_ref(&insertion)).pop().unwrap();
        let pos = pos_in(&text, p);
        let lines_before: Vec<String> = text.split('\n').map(str::to_owned).collect();
        let lines_after: Vec<String> = after.split('\n').map(str::to_owned).collect();
        let there = transport(&edit_of(&insertion, &lines_before), pos).pos;
        prop_assert_eq!(transport(&edit_of(&removal, &lines_after), there).pos, pos);
    }

    #[test]
    fn prop_history_text_path_independence(
        initial in text_strategy(),
        ops in proptest::collection::vec(hist_op_strategy(), 0..=25),
    ) {
        let mut history: History<()> = History::new();
        let mut text_at = HashMap::new();
        text_at.insert(0usize, initial.clone());
        let mut text = initial;
        for (i, op) in ops.into_iter().enumerate() {
            match op {
                HistOp::Edit(a, b, ins) => {
                    let change = change_for(&text, a, b, &ins);
                    history.commit(Pos::new(0, 0), i as u64, None);
                    history.record(change.clone());
                    text = apply_str(&text, &[change]);
                    text_at.insert(history.seq(), text.clone());
                }
                HistOp::Limit(count) => {
                    let before = history.seq();
                    history.limit(count);
                    prop_assert_eq!(history.seq(), before);
                    let kept = (0..=history.max_seq()).filter(|&s| history.node(s).is_some()).count();
                    prop_assert!(kept <= count + 1);
                }
                HistOp::Undo | HistOp::Redo | HistOp::Goto(_) => {
                    let step = match op {
                        HistOp::Undo => history.undo(),
                        HistOp::Redo => history.redo(),
                        HistOp::Goto(n) => history.step_time(n),
                        _ => unreachable!(),
                    };
                    if let Some(s) = step {
                        text = apply_str(&text, &s.patch);
                    }
                    prop_assert_eq!(&text, &text_at[&history.seq()]);
                }
            }
        }
    }

    #[test]
    fn prop_zipper_comonad_laws(
        items in proptest::collection::vec(-100i32..100, 1..=8),
        pick in 0usize..32,
    ) {
        let z = Zipper::from_list(&items, pick % items.len()).unwrap();
        prop_assert_eq!(*z.extend(sum_around).extract(), sum_around(&z));
        prop_assert_eq!(z.extend(|w| *w.extract()), z.clone());
        prop_assert_eq!(
            z.extend(sum_around).extend(focus_index),
            z.extend(|w| focus_index(&w.extend(sum_around)))
        );
    }

    #[test]
    fn prop_zipper_move_roundtrip(
        items in proptest::collection::vec(-100i32..100, 1..=8),
        pick in 0usize..32,
        delta in -9isize..=9,
    ) {
        let z = Zipper::from_list(&items, pick % items.len()).unwrap();
        match z.move_by(delta) {
            None => {
                let target = z.position() as isize + delta;
                prop_assert!(target < 0 || target >= z.to_list().len() as isize);
            }
            Some(moved) => {
                prop_assert_eq!(moved.to_list(), z.to_list());
                prop_assert_eq!(moved.move_by(-delta), Some(z));
            }
        }
    }
}

#[test]
fn overlapping_fold_grows_to_contain_existing() {
    let forest = to_folds(&create(
        &create(&folds::empty_forest(), 2, 5, true),
        4,
        8,
        true,
    ));
    assert_eq!(forest.len(), 1);
    assert_eq!((forest[0].start, forest[0].end), (2, 8));
    assert_eq!(forest[0].children.len(), 1);
    assert_eq!(
        (forest[0].children[0].start, forest[0].children[0].end),
        (2, 5)
    );
}

#[test]
fn folds_transport_with_insert_and_delete() {
    let lines: Vec<String> = ["a", "b", "c", "d", "e"]
        .iter()
        .map(|s| (*s).to_owned())
        .collect();
    let forest = create(&create(&folds::empty_forest(), 1, 2, true), 3, 4, true);
    let ins_edit = edit_of(
        &Change {
            start: Pos::new(0, 1),
            old_text: String::new(),
            new_text: "\nx".to_owned(),
        },
        &lines,
    );
    let inserted = transport_folds(&forest, &ins_edit, TransportOptions::default());
    let pairs: Vec<(usize, usize)> = to_folds(&inserted)
        .iter()
        .map(|f| (f.start, f.end))
        .collect();
    assert_eq!(pairs, vec![(2, 3), (4, 5)]);
    let del_edit = edit_of(
        &Change {
            start: Pos::new(1, 0),
            old_text: "b\nc\n".to_owned(),
            new_text: String::new(),
        },
        &lines,
    );
    let deleted = transport_folds(&forest, &del_edit, TransportOptions::default());
    let pairs: Vec<(usize, usize)> = to_folds(&deleted)
        .iter()
        .map(|f| (f.start, f.end))
        .collect();
    assert_eq!(pairs, vec![(1, 2)]);
}

#[test]
fn indent_and_marker_folds() {
    let lines: Vec<String> = ["def f():", "  if x:", "    y", "", "  z", "w"]
        .iter()
        .map(|s| (*s).to_owned())
        .collect();
    let f = to_folds(&indent_folds(&lines, 2, 8, usize::MAX));
    assert_eq!(f.len(), 1);
    assert_eq!((f[0].start, f[0].end), (1, 4));
    assert_eq!(f[0].children.len(), 1);
    assert_eq!((f[0].children[0].start, f[0].children[0].end), (2, 2));

    let mlines: Vec<String> = [
        "a {{{", "b {{{", "c }}}", "d }}}", "e {{{1", "f {{{2", "g {{{1", "h",
    ]
    .iter()
    .map(|s| (*s).to_owned())
    .collect();
    let mf = to_folds(&marker_folds(&mlines, "{{{,}}}", usize::MAX));
    assert_eq!(mf.len(), 3);
    assert_eq!(
        (
            mf[0].start,
            mf[0].end,
            mf[0].children[0].start,
            mf[0].children[0].end
        ),
        (0, 3, 1, 2)
    );
    assert_eq!(
        (
            mf[1].start,
            mf[1].end,
            mf[1].children[0].start,
            mf[1].children[0].end
        ),
        (4, 5, 5, 5)
    );
    assert_eq!((mf[2].start, mf[2].end, mf[2].children.len()), (6, 7, 0));
}

#[test]
fn patch_delete_whole_lines_flags_deleted() {
    let lines: Vec<String> = ["one", "two", "three"]
        .iter()
        .map(|s| (*s).to_owned())
        .collect();
    let edit = edit_of(
        &Change {
            start: Pos::new(1, 0),
            old_text: "two\n".to_owned(),
            new_text: String::new(),
        },
        &lines,
    );
    assert!(transport(&edit, Pos::new(1, 2)).line_deleted);
    assert_eq!(
        transport(&edit, Pos::new(2, 1)),
        TransportResult {
            pos: Pos::new(1, 1),
            line_deleted: false
        }
    );
}

#[test]
fn history_branch_redo_limit_and_time() {
    let mut history: History<()> = History::new();
    let a = history.commit(Pos::new(0, 0), 1, None);
    history.undo();
    history.commit(Pos::new(0, 0), 2, None);
    history.goto(a);
    history.undo();
    assert_eq!(history.redo().map(|s| s.node_seq), Some(a));

    let mut straight: History<()> = History::new();
    for t in 1..=5 {
        straight.commit(Pos::new(0, 0), t, None);
    }
    straight.limit(2);
    assert!(straight.node(2).is_none());
    assert_eq!(straight.root, 3);
    assert_eq!(straight.depth(straight.current), 2);

    let mut branched: History<()> = History::new();
    branched.commit(Pos::new(0, 0), 1, None);
    branched.undo();
    branched.commit(Pos::new(0, 0), 2, None);
    branched.commit(Pos::new(0, 0), 3, None);
    branched.limit(2);
    assert!(branched.node(1).is_none());
    assert_eq!(branched.root, 0);
    assert_eq!(branched.depth(branched.current), 2);

    let mut timed: History<()> = History::new();
    timed.commit(Pos::new(0, 0), 10, None);
    timed.commit(Pos::new(0, 0), 20, None);
    assert_eq!(
        [
            timed.seq_at_time(5),
            timed.seq_at_time(10),
            timed.seq_at_time(19),
            timed.seq_at_time(25)
        ],
        [0, 1, 1, 2]
    );
}

#[test]
fn zipper_duplicate_focuses_each_position() {
    let z = Zipper::from_list(&[1, 2, 3], 1).unwrap();
    assert_eq!(z.duplicate().map(Zipper::position).to_list(), vec![0, 1, 2]);
}

fn row_edit(top: usize, bottom: usize, added: usize) -> Edit {
    Edit {
        start: Pos::new(top, 0),
        end: Pos::new(bottom, 0),
        new_end: Pos::new(top + added, 0),
        starts_at_line_end: false,
        ends_at_line_end: false,
    }
}

fn moved_forest() -> impl Strategy<Value = (usize, Forest)> {
    (
        1usize..=30,
        proptest::collection::vec(fold_op_strategy(), 0..=12),
        proptest::collection::vec((0usize..30, 0usize..3, 0usize..3), 0..=6),
    )
        .prop_map(|(rows, ops, edits)| {
            let mut forest = build_forest(rows, &ops);
            let mut count = rows;
            for (row, removed, added) in edits {
                let top = row % count;
                let bottom = count.min(top + removed);
                if count - (bottom - top) + added < 1 {
                    continue;
                }
                forest = transport_folds(
                    &forest,
                    &row_edit(top, bottom, added),
                    TransportOptions::default(),
                );
                count = count - (bottom - top) + added;
            }
            (count, forest)
        })
}

fn spans_of(spans: &[folds::Span]) -> Vec<(usize, usize, bool)> {
    spans.iter().map(|s| (s.start, s.end, s.closed)).collect()
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(1000))]

    #[test]
    fn prop_an_operation_gives_the_same_folds_however_the_forest_has_moved_them(
        (rows, forest) in moved_forest(),
        pick in 0usize..100,
        foldlevel in 0usize..3,
        a in any::<bool>(),
        b in any::<bool>(),
    ) {
        let row = pick % rows;
        let below = (rows - 1).min(row + 2);
        let plain = from_folds(&to_folds(&forest));
        let same = |operation: &dyn Fn(&Forest) -> Forest| {
            to_folds(&operation(&forest)) == to_folds(&operation(&plain))
        };
        prop_assert!(same(&|f| create(f, row, below, a)));
        prop_assert!(same(&|f| create_fold(f, row, below, foldlevel).0));
        prop_assert!(same(&|f| set_manual(f, row, a, b, foldlevel).forest));
        prop_assert!(same(&|f| remove(f, row, a)));
        prop_assert!(same(&|f| remove_range(f, 0, row, a, foldlevel)));
        prop_assert!(same(&|f| operate_range(f, row, below, a, b, foldlevel, true).0));
        prop_assert!(same(&|f| settle(&follow_level(f), foldlevel)));
        prop_assert!(same(&|f| mark_adjust(
            f,
            row,
            Some(below),
            AdjustAmount::Delete,
            row as isize - below as isize - 1,
            false
        )));
        prop_assert!(same(&|f| mark_adjust(f, row, None, AdjustAmount::Shift(2), 0, a)));
        prop_assert!(same(&|f| mark_tall(f, row, below, &|r| r % 2 == 0)));
        prop_assert_eq!(closed_at(&forest, row), closed_at(&plain, row));
        prop_assert_eq!(
            spans_of(&folds_at(&forest, row)),
            spans_of(&folds_at(&plain, row))
        );
        prop_assert_eq!(
            move_to(&forest, row, a, b, 2),
            move_to(&plain, row, a, b, 2)
        );
    }

    #[test]
    fn prop_indent_folds_brought_up_to_date_from_the_changed_rows_equal_the_folds_built_again(
        before in proptest::collection::vec(
            prop::sample::select(vec!["a", "  b", "    c", "      d", "", "   "]),
            1..=30,
        ),
        from in 0usize..30,
        removed in 0usize..3,
        inserted in proptest::collection::vec(
            prop::sample::select(vec!["a", "  b", "    c", "      d", "", "   "]),
            0..=3,
        ),
        closed_from in 0usize..3,
        toggled in proptest::collection::vec(0usize..30, 0..=6),
    ) {
        let levels_of = |text: &[String]| GapBuffer::new(&indent_levels(text, 2, 8));
        let before: Vec<String> = before.into_iter().map(str::to_owned).collect();
        let rows: Vec<String> = inserted.into_iter().map(str::to_owned).collect();
        let built = folds_from_indent_levels(&levels_of(&before), closed_from);
        let previous = toggled.iter().fold(built, |forest, &row| {
            let opening = closed_at(&forest, row).is_some();
            set_manual(&forest, row, opening, false, closed_from).forest
        });
        let top = from.min(before.len());
        let bottom = (top + removed).min(before.len());
        let mut after = before[..top].to_vec();
        after.extend(rows.iter().cloned());
        after.extend(before[bottom..].iter().cloned());
        prop_assume!(top + rows.len() > 0);
        let moved = transport_folds(
            &previous,
            &row_edit(top, bottom, rows.len()),
            TransportOptions::default(),
        );
        let levels = levels_of(&after);
        let end = top + rows.len();
        let expected = keep_state(
            &folds_from_indent_levels(&levels, closed_from),
            &moved,
            Some(closed_from),
            Some(end - 1),
        );
        let updated = update_indent_folds(&moved, &levels, top, end, closed_from).forest;
        prop_assert_eq!(to_folds(&updated), to_folds(&expected));
    }
}

#[test]
fn marking_tall_folds_looks_only_at_one_line_folds_on_the_rows_it_is_given() {
    let forest = from_ranges(&[
        RangeSpec {
            start: 1,
            end: 1,
            closed: true,
        },
        RangeSpec {
            start: 3,
            end: 3,
            closed: true,
        },
        RangeSpec {
            start: 5,
            end: 6,
            closed: true,
        },
    ]);
    let marked = mark_tall(&forest, 2, 6, &|_| true);
    let tall: Vec<bool> = to_folds(&marked).iter().map(|f| f.tall).collect();
    assert_eq!(tall, vec![false, true, false]);
    assert!(mark_tall(&marked, 0, 9, &|row| row == 3).same_as(&marked));
}

#[test]
fn undoing_back_to_a_checkpoint_returns_the_redo_branch_of_every_state_it_passed_through() {
    let mut history: History<()> = History::new();
    let first = history.commit(Pos::new(0, 0), 1, None);
    history.undo();
    let second = history.commit(Pos::new(0, 0), 2, None);
    let checkpoint = history.checkpoint();
    history.goto(first);
    let third = history.commit(Pos::new(0, 0), 3, None);
    history.restore(&checkpoint);
    assert_eq!(history.seq(), second);
    assert!(history.node(third).is_none());
    assert_eq!(history.node(0).and_then(|n| n.redo_child), Some(second));
}

#[test]
fn transporting_history_through_a_host_edit_moves_changes_cursors_marks_and_saves_and_anchors_changes_on_chosen_rows()
 {
    let mut history: History<i32> = History::new();
    history.commit(Pos::new(5, 0), 1, Some(1));
    history.record(Change {
        start: Pos::new(5, 2),
        old_text: String::new(),
        new_text: "x".to_owned(),
    });
    history.record(Change {
        start: Pos::new(1, 4),
        old_text: String::new(),
        new_text: "y".to_owned(),
    });
    history.save(1, 1, 10);
    history.save(5, 1, 10);
    history.transport(
        &row_edit(3, 3, 2),
        Some(&mut |marks: &mut i32| *marks += 100),
        Some(Anchor {
            from: 1,
            to: 2,
            at: Pos::new(2, 9),
        }),
    );
    let node = history.current_node();
    assert_eq!(node.cursor, Pos::new(7, 0));
    assert_eq!(node.marks, Some(101));
    let starts: Vec<Pos> = node.patch.iter().map(|c| c.start).collect();
    assert_eq!(starts, vec![Pos::new(7, 2), Pos::new(2, 9)]);
    let saves: Vec<(usize, usize, usize)> = node
        .saves
        .as_deref()
        .unwrap()
        .iter()
        .map(|s| (s.top, s.size, s.line_count))
        .collect();
    assert_eq!(saves, vec![(1, 1, 12), (7, 1, 12)]);
}

#[derive(Debug, Clone)]
struct GapStep {
    at: usize,
    removed: usize,
    inserted: Vec<i32>,
}

fn gap_step() -> impl Strategy<Value = GapStep> {
    (
        0usize..1000,
        0usize..5,
        prop::collection::vec(any::<i32>(), 0..40),
    )
        .prop_map(|(at, removed, inserted)| GapStep {
            at,
            removed,
            inserted,
        })
}

proptest! {
    #[test]
    fn a_gap_buffer_holds_what_a_vec_would_after_the_same_splices_and_writes(
        initial in prop::collection::vec(any::<i32>(), 0..30),
        steps in prop::collection::vec(gap_step(), 0..30),
    ) {
        let mut model = initial.clone();
        let mut buffer = GapBuffer::new(&initial);
        for GapStep { at, removed, inserted } in steps {
            let from = at % (model.len() + 1);
            let taken = removed.min(model.len() - from);
            model.splice(from..from + taken, inserted.iter().copied());
            buffer.splice(from, taken, inserted.len());
            for (i, &value) in inserted.iter().enumerate() {
                prop_assert!(buffer.set(from + i, value));
            }
            prop_assert_eq!(buffer.len(), model.len());
            let read: Vec<i32> = (0..buffer.len()).filter_map(|i| buffer.get(i)).collect();
            prop_assert_eq!(&read, &model);
            prop_assert_eq!(buffer.get(model.len()), None);
        }
    }
}
