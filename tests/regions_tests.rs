use proptest::prelude::*;
use vim_engine_rs::algebra::folds::{Fold, to_folds};
use vim_engine_rs::algebra::patch::{Change, apply_patch};
use vim_engine_rs::algebra::regions::{
    ColumnRegion, LineRegion, check_column_regions, check_regions, column_region_at,
    columns_after_field_edit, columns_after_row_edit, columns_after_rows, field_of,
    protected_start, regions_after, regions_after_rows,
};
use vim_engine_rs::doc::text_in_range;
use vim_engine_rs::engine::{FoldRange, Mode, VimEngine};
use vim_engine_rs::pos::Pos;

const TRANSCRIPT: &str = "t0\nt1\nt2\nprompt";

fn make_editor(text: &str) -> VimEngine {
    let mut e = VimEngine::from_text(text);
    e.set_size(40, 10);
    e
}

fn chat(text: &str, prompt_rows: usize) -> VimEngine {
    let mut e = make_editor(text);
    let rows = e.core.lines().len();
    e.set_regions(&[
        LineRegion::spanning("transcript".to_owned(), 0, rows - prompt_rows - 1, true),
        LineRegion::spanning("prompt".to_owned(), rows - prompt_rows, rows - 1, false),
    ])
    .unwrap();
    e
}

#[test]
fn read_only_regions_refuse_edits_and_roll_back_transactions() {
    for keys in [
        "jdd",
        "jjdj",
        "jx",
        "jcwnew<Esc>",
        "j>>",
        "jgUU",
        "jJ",
        "jjJ",
        "j~",
        "jr!",
        "jVjd",
        "j<C-v>jx",
    ] {
        let mut e = chat(TRANSCRIPT, 1);
        e.feed_notation(keys);
        assert_eq!(e.core.text(), TRANSCRIPT, "keys={keys}");
        assert_eq!(e.core.mode, Mode::Normal);
    }

    let mut e = chat(TRANSCRIPT, 1);
    e.feed_notation("jdd");
    let msg = e.core.message.as_ref().unwrap();
    assert_eq!(msg.text, "E21: Cannot make changes, the text is read-only");
    assert!(msg.error);

    let mut e = chat(TRANSCRIPT, 1);
    e.feed_notation("Gyiwggp");
    assert_eq!(e.core.text(), TRANSCRIPT);
    e.feed_notation("Gyyggp");
    assert_eq!(e.core.text(), TRANSCRIPT);
    e.paste("pasted");
    assert_eq!(e.core.text(), TRANSCRIPT);

    for keys in ["ix", "Ax", "jox", "jOx", "Rx", "gIx", "<C-v>jIx"] {
        let mut e = chat(TRANSCRIPT, 1);
        e.feed_notation(keys);
        assert_eq!(e.core.text(), TRANSCRIPT, "keys={keys}");
        assert_eq!(e.core.mode, Mode::Normal);
    }

    for keys in ["jox", "Ox", "yyP"] {
        let mut e = make_editor("t0\nt1\ntask\nprompt");
        e.set_regions(&[
            LineRegion::spanning("transcript".to_owned(), 0, 1, true),
            LineRegion::spanning("tasks".to_owned(), 2, 2, true),
            LineRegion::spanning("prompt".to_owned(), 3, 3, false),
        ])
        .unwrap();
        e.feed_notation(keys);
        assert_eq!(e.core.text(), "t0\nt1\ntask\nprompt");
    }

    // Undo refusal preserves undo history
    let mut e = chat(TRANSCRIPT, 1);
    e.feed_notation("GAx<Esc>");
    assert_eq!(e.core.text(), "t0\nt1\nt2\npromptx");
    e.set_regions(&[LineRegion::spanning("transcript".to_owned(), 0, 3, true)])
        .unwrap();
    e.feed_notation("u");
    assert_eq!(e.core.text(), "t0\nt1\nt2\npromptx");
    e.set_regions(&[
        LineRegion::spanning("transcript".to_owned(), 0, 2, true),
        LineRegion::spanning("prompt".to_owned(), 3, 3, false),
    ])
    .unwrap();
    e.feed_notation("u");
    assert_eq!(e.core.text(), TRANSCRIPT);

    // Transaction rollback when crossing into read-only region
    let mut e = make_editor("p0\np1\nt0\nt1");
    e.set_regions(&[
        LineRegion::spanning("prompt".to_owned(), 0, 1, false),
        LineRegion::spanning("transcript".to_owned(), 2, 3, true),
    ])
    .unwrap();
    let seq = e.core.buffer().history.seq();
    e.feed_notation(">G");
    assert_eq!(e.core.text(), "p0\np1\nt0\nt1");
    assert_eq!(e.core.buffer().history.seq(), seq);
    let bounds: Vec<(usize, isize)> = e.regions().iter().map(|r| (r.start, r.end())).collect();
    assert_eq!(bounds, vec![(0, 1), (2, 3)]);
    e.feed_notation("u");
    assert_eq!(e.core.text(), "p0\np1\nt0\nt1");

    // Deleting last rows of editable region
    let mut e = chat("t0\nt1\np0\np1", 2);
    e.feed_notation("Gdd");
    assert_eq!(e.core.text(), "t0\nt1\np0");
    assert_eq!(e.region_at(2).map(|r| r.id.as_str()), Some("prompt"));
    e.feed_notation("dd");
    assert_eq!(e.core.text(), "t0\nt1");
    assert_eq!(
        e.regions()
            .iter()
            .map(|r| (r.id.as_str(), r.start, r.end()))
            .collect::<Vec<_>>(),
        vec![("transcript", 0, 1), ("prompt", 2, 1)]
    );

    // Joining prompt first row onto transcript refused
    let mut e = chat(TRANSCRIPT, 1);
    e.feed_notation("GI<BS><Esc>");
    assert_eq!(e.core.text(), TRANSCRIPT);
    e.feed_notation("kJ");
    assert_eq!(e.core.text(), TRANSCRIPT);
}

#[test]
fn editable_regions_and_host_edits_and_folds() {
    let mut e = chat(TRANSCRIPT, 1);
    e.feed_notation("G3A!<Esc>");
    assert_eq!(e.core.text(), "t0\nt1\nt2\nprompt!!!");
    e.feed_notation(".");
    assert_eq!(e.core.text(), "t0\nt1\nt2\nprompt!!!!!!");
    e.feed_notation("2ohi<Esc>");
    assert_eq!(e.core.text(), "t0\nt1\nt2\nprompt!!!!!!\nhi\nhi");
    e.feed_notation("k.");
    assert_eq!(e.core.text(), "t0\nt1\nt2\nprompt!!!!!!\nhi\nhi\nhi\nhi");
    assert_eq!(e.region_at(7).map(|r| r.id.as_str()), Some("prompt"));
    let p = e.regions().iter().find(|r| r.id == "prompt").unwrap();
    assert_eq!((p.start, p.end()), (3, 7));

    let mut e = chat(TRANSCRIPT, 1);
    e.feed_notation("jjonew<Esc>");
    assert_eq!(e.core.text(), "t0\nt1\nt2\nnew\nprompt");
    assert_eq!(
        e.regions()
            .iter()
            .map(|r| (r.id.as_str(), r.start, r.end()))
            .collect::<Vec<_>>(),
        vec![("transcript", 0, 2), ("prompt", 3, 4)]
    );

    let mut e = chat(TRANSCRIPT, 1);
    e.feed_notation("GOabove<Esc>");
    assert_eq!(
        e.regions()
            .iter()
            .find(|r| r.id == "prompt")
            .map(|r| (r.start, r.end())),
        Some((3, 4))
    );
    e.feed_notation("GA<CR>below<Esc>");
    assert_eq!(e.core.text(), "t0\nt1\nt2\nabove\nprompt\nbelow");
    assert_eq!(
        e.regions()
            .iter()
            .find(|r| r.id == "prompt")
            .map(|r| (r.start, r.end())),
        Some((3, 5))
    );
    assert_eq!(e.region_at(2).map(|r| r.id.as_str()), Some("transcript"));

    // scroll_to_end and host edits
    let rows = |n: usize, prefix: &str| -> Vec<String> {
        (0..n).map(|i| format!("{prefix} {i}")).collect()
    };
    let mut e = make_editor(&rows(40, "line").join("\n"));
    e.feed_notation("G");
    assert_eq!(e.core.top(), 30);
    e.set_lines(32, 38, &[]);
    e.scroll_to_cursor();
    assert!(e.core.top() > 24);
    e.scroll_to_end();
    assert_eq!(e.core.top(), 24);
    assert_eq!(e.core.cursor().row, 33);

    let mut e = make_editor(&rows(40, "line").join("\n"));
    e.define_folds(
        &[FoldRange {
            start: 30,
            end: 35,
            open: Some(false),
        }],
        false,
        true,
    );
    e.feed_notation("G");
    e.scroll_to_end();
    assert_eq!(e.core.top(), 25);

    let mut e = make_editor(&rows(5, "line").join("\n"));
    e.feed_notation("G");
    e.scroll_to_end();
    assert_eq!(e.core.top(), 0);

    let mut e = make_editor(&rows(40, "line").join("\n"));
    e.feed_notation("5G");
    e.scroll_to_end();
    assert!(e.core.top() <= 4);

    // Appending 1000 rows preserves view/cursor/marks/selection
    let mut e = make_editor(&rows(40, "line").join("\n"));
    e.feed_notation("10Gllma3<C-e>vjj");
    let before_cursor = e.core.cursor();
    let before_top = e.core.top();
    let before_mark = e.get_mark('a');
    let before_vis = e.core.visual.clone();
    let before_spans = e.selection_spans();
    assert!(before_top > 0);
    e.append_lines(&rows(1000, "new"));
    assert_eq!(e.core.lines().len(), 1040);
    assert_eq!(e.core.cursor(), before_cursor);
    assert_eq!(e.core.top(), before_top);
    assert_eq!(e.get_mark('a'), before_mark);
    assert_eq!(e.core.visual, before_vis);
    assert_eq!(e.selection_spans(), before_spans);

    // Inserting above shifts cursor/view/marks/selection
    let mut e = make_editor(&rows(40, "line").join("\n"));
    e.feed_notation("10Gllmavj");
    let top = e.core.top();
    e.set_lines(0, 0, &rows(5, "new"));
    assert_eq!(e.core.cursor(), Pos::new(15, 2));
    assert_eq!(e.core.top(), top + 5);
    assert_eq!(e.get_mark('a').map(|(_, p)| p), Some(Pos::new(14, 2)));
    assert_eq!(
        e.core.visual.as_ref().map(|v| v.anchor),
        Some(Pos::new(14, 2))
    );
    assert_eq!(e.core.lines()[15], "line 10");

    // Streaming into transcript preserves prompt undo history
    let mut e = chat(TRANSCRIPT, 1);
    e.feed_notation("GAone<Esc>Atwo<Esc>");
    e.set_lines(3, 3, &["t3".to_owned(), "t4".to_owned()]);
    e.set_regions(&[
        LineRegion::spanning("transcript".to_owned(), 0, 4, true),
        LineRegion::spanning("prompt".to_owned(), 5, 5, false),
    ])
    .unwrap();
    e.set_lines(4, 5, &["t4 replaced".to_owned(), "t5".to_owned()]);
    e.feed_notation("u");
    assert_eq!(e.core.text(), "t0\nt1\nt2\nt3\nt4 replaced\nt5\npromptone");
    e.feed_notation("u");
    assert_eq!(e.core.text(), "t0\nt1\nt2\nt3\nt4 replaced\nt5\nprompt");
    e.feed_notation("<C-r><C-r>");
    assert_eq!(
        e.core.text(),
        "t0\nt1\nt2\nt3\nt4 replaced\nt5\npromptonetwo"
    );

    // Host folds
    let mut e = make_editor(&rows(20, "row").join("\n"));
    e.define_folds(
        &[
            FoldRange {
                start: 2,
                end: 4,
                open: None,
            },
            FoldRange {
                start: 6,
                end: 9,
                open: Some(true),
            },
            FoldRange {
                start: 7,
                end: 8,
                open: None,
            },
        ],
        false,
        true,
    );
    assert!(e.fold_at(3).unwrap().closed);
    assert!(!e.fold_at(6).unwrap().closed);
    assert!(e.fold_at(8).unwrap().closed);
    assert!(e.fold_at(5).is_none());
    e.feed_notation("3Gzo");
    e.append_lines(&vec!["more".to_owned(); 500]);
    assert!(!e.fold_at(3).unwrap().closed);
    assert!(e.fold_at(8).unwrap().closed);
    e.define_folds(
        &[
            FoldRange {
                start: 2,
                end: 4,
                open: None,
            },
            FoldRange {
                start: 6,
                end: 9,
                open: Some(true),
            },
            FoldRange {
                start: 7,
                end: 8,
                open: None,
            },
            FoldRange {
                start: 30,
                end: 40,
                open: None,
            },
        ],
        false,
        true,
    );
    assert!(!e.fold_at(3).unwrap().closed);
    assert!(e.fold_at(35).unwrap().closed);
    e.define_folds(
        &[FoldRange {
            start: 2,
            end: 4,
            open: None,
        }],
        false,
        false,
    );
    assert!(e.fold_at(3).unwrap().closed);
}

fn regions_of(rows: usize, cuts: &[usize], read_only: &[bool]) -> Vec<LineRegion> {
    let mut starts: Vec<usize> = vec![0];
    for &c in cuts {
        let r = c % rows;
        if r > 0 && !starts.contains(&r) {
            starts.push(r);
        }
    }
    starts.sort_unstable();
    starts
        .iter()
        .enumerate()
        .map(|(i, &start)| {
            LineRegion::spanning(
                format!("r{i}"),
                start,
                starts.get(i + 1).copied().unwrap_or(rows) - 1,
                read_only.get(i).copied().unwrap_or(false),
            )
        })
        .collect()
}

#[derive(Debug, Clone)]
struct Scenario {
    lines: Vec<String>,
    cuts: Vec<usize>,
    read_only: Vec<bool>,
    change: Change,
}

fn scenario() -> impl Strategy<Value = Scenario> {
    (
        proptest::collection::vec(
            proptest::collection::vec(prop_oneof![Just('a'), Just('b')], 0..=4)
                .prop_map(|v| v.into_iter().collect::<String>()),
            1..=8,
        ),
        proptest::collection::vec(0usize..8, 0..=4),
        proptest::collection::vec(any::<bool>(), 5..=5),
        (0usize..8, 0usize..8, 0usize..10, 0usize..10),
        proptest::collection::vec(prop_oneof![Just('a'), Just('b'), Just('\n')], 0..=4),
    )
        .prop_map(
            |(lines, cuts, read_only, (from_pick, to_pick, a, b), text_chars)| {
                let f = from_pick % lines.len();
                let t = to_pick % lines.len();
                let (r0, r1) = if f <= t { (f, t) } else { (t, f) };
                let start = Pos::new(r0, a % (lines[r0].len() + 1));
                let mut end = Pos::new(r1, b % (lines[r1].len() + 1));
                if r0 == r1 && end.col < start.col {
                    end.col = start.col;
                }
                let change = Change {
                    start,
                    old_text: text_in_range(&lines, start, end),
                    new_text: text_chars.into_iter().collect(),
                };
                Scenario {
                    lines,
                    cuts,
                    read_only,
                    change,
                }
            },
        )
}

fn labelled_regions(lines: &[String], regions: Vec<LineRegion>) -> Vec<LineRegion> {
    regions
        .into_iter()
        .map(|region| {
            if region.read_only {
                return region;
            }
            let label = lines[region.start]
                .chars()
                .next()
                .map(String::from)
                .unwrap_or_default();
            let others = &lines[region.start + 1..region.start + region.len];
            let prefix = others.first().and_then(|row| row.chars().next());
            let region = region.with_label(label);
            match prefix {
                Some(p) if others.iter().all(|row| row.starts_with(p)) => {
                    region.with_prefix(p.to_string())
                }
                _ => region,
            }
        })
        .collect()
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(500))]

    #[test]
    fn prop_an_allowed_change_keeps_every_read_only_region_in_order_at_the_rows_it_reports(
        s in scenario(),
    ) {
        let regions = regions_of(s.lines.len(), &s.cuts, &s.read_only);
        let Some(after) = regions_after(&regions, &s.lines, &s.change) else {
            return Ok(());
        };
        let mut next = s.lines.clone();
        apply_patch(&mut next, std::slice::from_ref(&s.change));
        let mut prev_end: isize = -1;
        for region in &after {
            prop_assert!(region.start as isize > prev_end);
            prop_assert!(region.end() >= region.start as isize - 1);
            prop_assert!(region.start + region.len <= next.len());
            prev_end = region.end();
            if region.read_only {
                let orig = regions.iter().find(|r| r.id == region.id).unwrap();
                prop_assert_eq!(
                    &next[region.start..region.start + region.len],
                    &s.lines[orig.start..orig.start + orig.len]
                );
            }
        }
        let ids = |rs: &[LineRegion]| rs.iter().map(|r| r.id.clone()).collect::<Vec<_>>();
        prop_assert_eq!(ids(&after), ids(&regions));
    }

    #[test]
    fn prop_an_allowed_change_keeps_each_editable_regions_label_on_its_first_row_and_its_prefix_on_the_others(
        s in scenario(),
    ) {
        let regions = labelled_regions(
            &s.lines,
            regions_of(s.lines.len(), &s.cuts, &s.read_only),
        );
        let Some(after) = regions_after(&regions, &s.lines, &s.change) else {
            return Ok(());
        };
        let mut next = s.lines.clone();
        apply_patch(&mut next, std::slice::from_ref(&s.change));
        for region in &after {
            for (row, line) in next.iter().enumerate().skip(region.start).take(region.len) {
                prop_assert!(line.starts_with(protected_start(region, row)));
            }
        }
        for region in regions.iter().filter(|r| r.label.as_deref().is_some_and(|l| !l.is_empty())) {
            prop_assert!(after.iter().any(|r| r.id == region.id));
        }
    }

    #[test]
    fn prop_with_no_read_only_regions_every_change_is_allowed(s in scenario()) {
        let regions = regions_of(s.lines.len(), &s.cuts, &[false; 5]);
        prop_assert!(regions_after(&regions, &s.lines, &s.change).is_some());
    }
}

fn insert_at(row: usize, col: usize, text: &str) -> Change {
    Change {
        start: Pos::new(row, col),
        old_text: String::new(),
        new_text: text.to_owned(),
    }
}

#[test]
fn rows_added_above_an_editable_region_go_to_it_only_when_its_first_row_can_then_take_its_prefix() {
    let lines = vec![
        String::new(),
        "b".to_owned(),
        String::new(),
        String::new(),
        "b".to_owned(),
        "b".to_owned(),
    ];
    let regions = vec![
        LineRegion::spanning("log", 0, 2, true),
        LineRegion::spanning("field", 3, 5, false).with_prefix("b"),
    ];
    assert_eq!(
        regions_after(&regions, &lines, &insert_at(2, 0, "\n\nb")),
        None
    );
    let fixed = vec![
        String::new(),
        "b".to_owned(),
        String::new(),
        "b".to_owned(),
        "b".to_owned(),
        "b".to_owned(),
    ];
    assert_eq!(
        regions_after(&regions, &fixed, &insert_at(2, 0, "\nb")),
        Some(vec![
            LineRegion::spanning("log", 0, 2, true),
            LineRegion::spanning("field", 3, 6, false).with_prefix("b"),
        ])
    );
}

#[test]
fn rows_added_above_a_labelled_regions_label_are_refused() {
    let lines = vec![
        "a".to_owned(),
        "ab".to_owned(),
        "ba".to_owned(),
        String::new(),
        "ab".to_owned(),
    ];
    let regions = vec![
        LineRegion::spanning("top", 0, 0, false).with_label("a"),
        LineRegion::spanning("log", 1, 2, true),
        LineRegion::spanning("field", 3, 4, false).with_prefix("a"),
    ];
    assert_eq!(
        regions_after(&regions, &lines, &insert_at(2, 1, "a\n\n")),
        None
    );
    let labelled = vec![
        regions[0].clone(),
        regions[1].clone(),
        regions[2].clone().with_label("x"),
    ];
    let labelled_lines = vec![
        "a".to_owned(),
        "ab".to_owned(),
        "ba".to_owned(),
        "x".to_owned(),
        "ab".to_owned(),
    ];
    assert_eq!(
        regions_after(&labelled, &labelled_lines, &insert_at(2, 2, "\nb")),
        None
    );
}

#[test]
fn check_regions_refuses_rows_without_their_label_or_prefix_and_a_read_only_region_with_one() {
    let lines = vec!["Image  a".to_owned(), "b".to_owned()];
    let both = [LineRegion::spanning("f", 0, 1, false)
        .with_label("Image  ")
        .with_prefix(" ")];
    assert!(check_regions(&both, &lines).is_err());
    let read_only = [LineRegion::spanning("f", 0, 0, true).with_label("Image  ")];
    assert!(check_regions(&read_only, &lines).is_err());
    let fine = [LineRegion::spanning("f", 0, 0, false).with_label("Image  ")];
    assert!(check_regions(&fine, &lines).is_ok());
}

#[test]
fn check_regions_takes_an_empty_editable_region_but_not_an_empty_read_only_or_labelled_one() {
    let lines = vec!["a".to_owned(), "b".to_owned()];
    let sorted = [
        LineRegion::spanning("ro", 0, 0, true),
        LineRegion::empty("ed", 1),
        LineRegion::spanning("b", 1, 1, false),
        LineRegion::empty("tail", 2),
    ];
    assert!(check_regions(&sorted, &lines).is_ok());
    let empty_read_only = LineRegion {
        read_only: true,
        ..LineRegion::empty("x", 1)
    };
    let empty_labelled = LineRegion::empty("x", 1).with_label("L");
    let past_the_rows = LineRegion::empty("x", 3);
    for bad in [empty_read_only, empty_labelled, past_the_rows] {
        assert!(check_regions(&[bad], &lines).is_err());
    }
}

fn form_columns() -> Vec<ColumnRegion> {
    let column = |id: &str, start: usize, end: usize, read_only: bool| ColumnRegion {
        id: id.to_owned(),
        row: 1,
        start,
        end,
        read_only,
    };
    vec![
        column("width", 7, 9, false),
        column("height", 20, 22, false),
        column("ok", 25, 29, true),
    ]
}

fn spans(columns: &[ColumnRegion]) -> Vec<(&str, usize, usize, usize)> {
    columns
        .iter()
        .map(|c| (c.id.as_str(), c.row, c.start, c.end))
        .collect()
}

fn replace_at(row: usize, col: usize, old: &str, new: &str) -> Change {
    Change {
        start: Pos::new(row, col),
        old_text: old.to_owned(),
        new_text: new.to_owned(),
    }
}

#[test]
fn typing_in_a_field_grows_it_and_moves_the_column_regions_after_it() {
    let columns = form_columns();
    let change = insert_at(1, 8, "1");
    let field = field_of(&columns, &change).unwrap();
    let grown = columns_after_field_edit(&columns, field, &change);
    assert_eq!(
        spans(&grown),
        vec![
            ("width", 1, 7, 10),
            ("height", 1, 21, 23),
            ("ok", 1, 26, 30)
        ]
    );
    assert_eq!(
        column_region_at(&grown, 1, 27).map(|c| c.id.as_str()),
        Some("ok")
    );

    let emptied = columns_after_field_edit(&columns, 1, &replace_at(1, 20, "24", ""));
    assert_eq!(
        spans(&emptied),
        vec![("width", 1, 7, 9), ("height", 1, 20, 20), ("ok", 1, 23, 27)]
    );
    assert_eq!(
        column_region_at(&emptied, 1, 20).map(|c| c.id.as_str()),
        Some("height")
    );
    assert_eq!(column_region_at(&emptied, 1, 21), None);
    assert_eq!(
        column_region_at(&emptied, 1, 24).map(|c| c.id.as_str()),
        Some("ok")
    );
}

#[test]
fn only_a_single_row_change_inside_an_editable_column_region_is_a_field_edit() {
    let columns = form_columns();
    assert_eq!(field_of(&columns, &replace_at(1, 7, "80", "9")), Some(0));
    assert_eq!(field_of(&columns, &replace_at(1, 9, "", "0")), Some(0));
    assert_eq!(field_of(&columns, &insert_at(1, 0, "x")), None);
    assert_eq!(field_of(&columns, &replace_at(1, 26, "OK", "")), None);
    assert_eq!(field_of(&columns, &replace_at(1, 8, "0]  ", "")), None);
    assert_eq!(field_of(&columns, &insert_at(1, 8, "1\n2")), None);
    assert_eq!(field_of(&columns, &replace_at(1, 8, "0\nH", "")), None);
}

#[test]
fn check_column_regions_refuses_regions_off_read_only_rows_past_their_row_or_overlapping() {
    let lines = vec!["ro".to_owned(), "rw".to_owned()];
    let rows = [
        LineRegion::spanning("ro", 0, 0, true),
        LineRegion::spanning("rw", 1, 1, false),
    ];
    let column = |id: &str, row: usize, start: usize, end: usize, read_only: bool| ColumnRegion {
        id: id.to_owned(),
        row,
        start,
        end,
        read_only,
    };
    assert!(check_column_regions(&[column("a", 0, 0, 2, false)], &rows, &lines).is_ok());
    assert!(check_column_regions(&[column("a", 1, 0, 1, false)], &rows, &lines).is_err());
    assert!(check_column_regions(&[column("a", 0, 0, 3, false)], &rows, &lines).is_err());
    assert!(
        check_column_regions(
            &[column("a", 0, 0, 2, false), column("b", 0, 1, 2, true)],
            &rows,
            &lines
        )
        .is_err()
    );
}

#[test]
fn column_regions_move_with_the_rows_of_their_read_only_region_and_go_with_rows_replaced_under_them()
 {
    let width = ColumnRegion {
        id: "width".to_owned(),
        row: 2,
        start: 7,
        end: 9,
        read_only: false,
    };
    let before = [
        LineRegion::spanning("prompt", 0, 0, false),
        LineRegion::spanning("form", 1, 2, true),
    ];
    let after_open = [
        LineRegion::spanning("prompt", 0, 1, false),
        LineRegion::spanning("form", 2, 3, true),
    ];
    let moved = columns_after_rows(std::slice::from_ref(&width), &before, &after_open);
    assert_eq!(spans(&moved), vec![("width", 3, 7, 9)]);

    let host_row_above = columns_after_row_edit(&moved, 0, 0, 1);
    assert_eq!(spans(&host_row_above), vec![("width", 4, 7, 9)]);
    let replaced = columns_after_row_edit(&moved, 3, 4, 1);
    assert_eq!(spans(&replaced), vec![]);
    let rows_between = columns_after_row_edit(&moved, 1, 3, 5);
    assert_eq!(spans(&rows_between), vec![("width", 3 + 3, 7, 9)]);
}

#[test]
fn an_emptied_editable_region_stays_below_rows_a_host_inserts_where_it_sits() {
    let regions = [
        LineRegion::spanning("top", 0, 0, true),
        LineRegion::empty("ed", 1),
        LineRegion::spanning("bottom", 1, 1, true),
    ];
    assert_eq!(
        regions_after_rows(&regions, 1, 1, 1),
        vec![
            LineRegion::spanning("top", 0, 0, true),
            LineRegion::empty("ed", 2),
            LineRegion::spanning("bottom", 2, 2, true),
        ]
    );
}

fn region(id: &str, start: usize, last: usize, read_only: bool) -> LineRegion {
    LineRegion::spanning(id.to_owned(), start, last, read_only)
}

fn bounds(e: &VimEngine) -> Vec<(String, usize, isize)> {
    e.regions()
        .iter()
        .map(|r| (r.id.clone(), r.start, r.end()))
        .collect()
}

fn bounds_of(e: &VimEngine, id: &str) -> (usize, isize) {
    let r = e.regions().iter().find(|r| r.id == id).unwrap();
    (r.start, r.end())
}

fn lines_of(e: &VimEngine) -> Vec<String> {
    e.core.lines().to_vec()
}

fn rows_of(rows: &[&str]) -> Vec<String> {
    rows.iter().map(|r| (*r).to_owned()).collect()
}

#[test]
fn a_refused_delete_or_change_leaves_the_registers_alone() {
    for keys in [
        "dd",
        "Vd",
        "x",
        "D",
        "cwnew<Esc>",
        "cc",
        "S",
        "dj",
        "<C-v>jc",
        "VGd",
    ] {
        let mut e = chat(TRANSCRIPT, 1);
        e.feed_notation("Gyyk");
        e.feed_notation(keys);
        let unnamed = e.read_register('"').map(|r| r.text);
        assert_eq!(unnamed.as_deref(), Some("prompt"), "keys={keys}");
        assert!(e.read_register('1').is_none(), "keys={keys}");
        assert!(e.read_register('-').is_none(), "keys={keys}");
    }
}

#[test]
fn rows_can_be_added_between_a_read_only_region_and_a_row_outside_every_region_and_undone() {
    let mut e = make_editor("A\nB\nC");
    e.set_regions(&[region("label", 1, 1, true), region("field", 2, 2, false)])
        .unwrap();
    e.feed_notation("yyp");
    assert_eq!(e.core.text(), "A\nA\nB\nC");
    e.feed_notation("dd");
    assert_eq!(e.core.text(), "A\nB\nC");
    e.feed_notation("u");
    assert_eq!(e.core.text(), "A\nA\nB\nC");
}

#[test]
fn deleting_every_row_of_an_editable_region_leaves_it_empty_and_the_region_below_its_own_row() {
    let mut e = make_editor("t\np1\np2\nfooter");
    e.set_regions(&[
        region("transcript", 0, 0, true),
        region("prompt", 1, 2, false),
        region("footer", 3, 3, false),
    ])
    .unwrap();
    e.feed_notation("j2dd");
    assert_eq!(
        bounds(&e),
        vec![
            ("transcript".to_owned(), 0, 0),
            ("prompt".to_owned(), 1, 0),
            ("footer".to_owned(), 1, 1),
        ]
    );
}

#[test]
fn a_refused_undo_to_g_minus_or_earlier_leaves_the_text_undo_state_redo_branch_and_marks_as_they_were()
 {
    let mut e = make_editor("t\np\nq");
    let layout = |q_read_only: bool| {
        [
            region("t", 0, 0, true),
            region("p", 1, 1, false),
            region("q", 2, 2, q_read_only),
        ]
    };
    e.set_regions(&layout(false)).unwrap();
    e.feed_notation("3GAa<Esc>u2GAb<Esc>");
    assert_eq!(e.core.text(), "t\npb\nq");
    e.feed_notation("3G0ma");
    e.set_regions(&layout(true)).unwrap();
    let seq = e.core.buffer().history.seq();
    let travels: [fn(&mut VimEngine) -> bool; 3] = [
        |e| e.undo_to(1).is_err(),
        |e| e.undo_time(-1).is_err(),
        |e| e.time_travel(-1, "1").is_err(),
    ];
    for travel in travels {
        assert!(travel(&mut e));
        assert_eq!(e.core.text(), "t\npb\nq");
        assert_eq!(e.core.buffer().history.seq(), seq);
        assert_eq!(e.get_mark('a').map(|(_, p)| p), Some(Pos::new(2, 0)));
    }
    e.feed_notation("u");
    assert_eq!(e.core.text(), "t\np\nq");
    e.feed_notation("<C-r>");
    assert_eq!(e.core.text(), "t\npb\nq");
    e.set_regions(&layout(false)).unwrap();
    e.undo_to(1).unwrap();
    assert_eq!(e.core.text(), "t\np\nqa");
}

#[test]
fn undo_p_and_o_put_rows_back_into_an_editable_region_the_user_emptied() {
    let mut e = make_editor("R0\nab");
    e.set_regions(&[region("ro", 0, 0, true), region("ed", 1, 1, false)])
        .unwrap();
    e.feed_notation("jdd");
    assert_eq!(lines_of(&e), ["R0"]);
    e.feed_notation("u");
    assert_eq!(lines_of(&e), ["R0", "ab"]);
    assert_eq!(bounds_of(&e, "ed"), (1, 1));
    e.feed_notation("<C-r>");
    assert_eq!(bounds_of(&e, "ed"), (1, 0));
    e.feed_notation("p");
    assert_eq!(lines_of(&e), ["R0", "ab"]);
    assert_eq!(bounds_of(&e, "ed"), (1, 1));
    e.feed_notation("ddkox<Esc>");
    assert_eq!(lines_of(&e), ["R0", "x"]);
    assert_eq!(bounds_of(&e, "ed"), (1, 1));
}

#[test]
fn an_emptied_region_in_the_middle_takes_back_its_rows_and_stays_below_rows_the_host_appends_above_it()
 {
    let mut e = make_editor("t0\np\nt1");
    e.set_regions(&[
        region("top", 0, 0, true),
        region("ed", 1, 1, false),
        region("bottom", 2, 2, true),
    ])
    .unwrap();
    e.feed_notation("jdd");
    assert_eq!(
        bounds(&e),
        vec![
            ("top".to_owned(), 0, 0),
            ("ed".to_owned(), 1, 0),
            ("bottom".to_owned(), 1, 1),
        ]
    );
    e.set_lines(1, 1, &rows_of(&["h"]));
    assert_eq!(
        bounds(&e),
        vec![
            ("top".to_owned(), 0, 0),
            ("ed".to_owned(), 2, 1),
            ("bottom".to_owned(), 2, 2),
        ]
    );
    e.set_regions(&[
        region("top", 0, 1, true),
        region("ed", 2, 1, false),
        region("bottom", 2, 2, true),
    ])
    .unwrap();
    e.feed_notation("u");
    assert_eq!(lines_of(&e), ["t0", "h", "p", "t1"]);
    assert_eq!(e.region_at(2).map(|r| r.id.as_str()), Some("ed"));
}

const FORM: &str = "Form\nImage  ghcr.io\n[OK]";

fn labelled(text: &str, autoindent: bool) -> VimEngine {
    let mut e = make_editor(text);
    if autoindent {
        e.core.options.set("autoindent", true);
    }
    let rows = e.core.lines().len();
    e.set_regions(&[
        region("title", 0, 0, true),
        region("image", 1, rows - 2, false)
            .with_label("Image  ")
            .with_prefix("       "),
        region("ok", rows - 1, rows - 1, true),
    ])
    .unwrap();
    e
}

#[test]
fn insert_mode_starts_after_the_label_wherever_the_command_would_start_it() {
    for keys in ["jix<Esc>", "jIx<Esc>", "jgIx<Esc>", "j0ix<Esc>"] {
        let mut e = labelled(FORM, false);
        e.feed_notation(keys);
        assert_eq!(e.core.text(), "Form\nImage  xghcr.io\n[OK]", "keys={keys}");
    }
}

#[test]
fn a_deletion_from_the_label_to_the_end_of_the_row_changes_the_fields_text_and_leaves_the_label() {
    for keys in ["jCnew<Esc>", "jccnew<Esc>", "jSnew<Esc>", "jd$Anew<Esc>"] {
        let mut e = labelled(FORM, false);
        e.feed_notation(keys);
        assert_eq!(e.core.text(), "Form\nImage  new\n[OK]", "keys={keys}");
    }
}

#[test]
fn changes_to_the_label_are_refused() {
    for keys in ["jx", "jrX", "jdd", "jdw", "j~", "jOx<Esc>", "jdG", "kJ"] {
        let mut e = labelled(FORM, false);
        e.feed_notation(keys);
        assert_eq!(e.core.text(), FORM, "keys={keys}");
    }
}

#[test]
fn rows_typed_into_the_field_start_with_its_prefix_with_or_without_autoindent() {
    for autoindent in [false, true] {
        let mut e = labelled(FORM, autoindent);
        e.feed_notation("jA<CR>two<CR><CR>four<Esc>");
        assert_eq!(
            e.core.text(),
            "Form\nImage  ghcr.io\n       two\n       \n       four\n[OK]"
        );
        assert_eq!(bounds_of(&e, "image"), (1, 4));
        e.feed_notation("onext<Esc>kkOprev<Esc>");
        assert_eq!(
            e.core.text(),
            "Form\nImage  ghcr.io\n       two\n       prev\n       \n       four\n       next\n[OK]"
        );
        e.feed_notation("ggjo<Esc>");
        assert_eq!(e.core.lines()[2], "       ");
    }
}

#[test]
fn autoindent_beyond_the_prefix_is_kept_on_new_rows_and_dropped_from_rows_left_empty() {
    let mut e = labelled("Form\nImage  a\n         b\n[OK]", true);
    e.feed_notation("jjA<CR>c<CR><Esc>");
    assert_eq!(
        e.core.text(),
        "Form\nImage  a\n         b\n         c\n       \n[OK]"
    );
}

#[test]
fn backspace_at_the_start_of_a_row_after_the_first_joins_it_to_the_row_above_without_its_prefix() {
    let mut e = labelled("Form\nImage  one\n       two\n[OK]", false);
    e.feed_notation("jjI<BS><BS>X<Esc>");
    assert_eq!(e.core.text(), "Form\nImage  onXtwo\n[OK]");
    e.feed_notation("I<BS><BS><C-u><C-w>Y<Esc>");
    assert_eq!(e.core.text(), "Form\nImage  YonXtwo\n[OK]");
}

#[test]
fn rows_of_the_field_can_be_deleted_but_not_its_first_row() {
    let mut e = labelled("Form\nImage  one\n       two\n       three\n[OK]", false);
    e.feed_notation("jjdd");
    assert_eq!(e.core.text(), "Form\nImage  one\n       three\n[OK]");
    e.feed_notation("kdj");
    assert_eq!(e.core.text(), "Form\nImage  one\n       three\n[OK]");
    e.feed_notation("J");
    assert_eq!(e.core.text(), "Form\nImage  one three\n[OK]");
    e.feed_notation("dd");
    assert_eq!(e.core.text(), "Form\nImage  one three\n[OK]");
}

#[test]
fn a_row_opened_above_a_field_with_a_prefix_and_no_label_is_refused() {
    let mut e = make_editor("title\nfirst\n> second");
    e.set_regions(&[
        region("title", 0, 0, true),
        region("quote", 1, 2, false).with_prefix("> "),
    ])
    .unwrap();
    e.feed_notation("onew<Esc>");
    assert_eq!(e.core.text(), "title\nfirst\n> second");
}

#[test]
fn joining_a_row_of_the_field_onto_the_one_above_drops_its_prefix() {
    for (keys, joined) in [
        ("A<Del><Esc>", "Note: onetwo"),
        ("J", "Note: one two"),
        ("gJ", "Note: onetwo"),
    ] {
        let mut e = make_editor("Note: one\n> two");
        e.set_regions(&[region("note", 0, 1, false)
            .with_label("Note: ")
            .with_prefix("> ")])
            .unwrap();
        e.feed_notation(keys);
        assert_eq!(e.core.text(), joined, "keys={keys}");
    }
}

#[test]
fn ctrl_u_and_ctrl_w_stop_at_the_label() {
    let mut e = labelled("Form\nImage  one two\n[OK]", false);
    e.feed_notation("jA<C-w><C-w><C-w>X<Esc>");
    assert_eq!(e.core.text(), "Form\nImage  X\n[OK]");
    e.feed_notation("A<C-u>Y<Esc>");
    assert_eq!(e.core.text(), "Form\nImage  Y\n[OK]");
}

#[test]
fn a_deletion_cut_down_to_the_field_puts_only_the_fields_text_in_the_register() {
    let mut e = labelled(FORM, false);
    e.feed_notation("jd$");
    assert_eq!(
        e.read_register('"').map(|r| r.text).as_deref(),
        Some("ghcr.io")
    );
    assert_eq!(e.core.cursor(), Pos::new(1, 6));
}

#[test]
fn a_host_edit_that_breaks_a_fields_label_does_not_stop_edits_elsewhere() {
    let mut e = make_editor("Title\nImage  a\n       b\nfree");
    e.set_regions(&[
        region("title", 0, 0, true),
        region("image", 1, 2, false)
            .with_label("Image  ")
            .with_prefix("       "),
    ])
    .unwrap();
    e.set_lines(1, 2, &rows_of(&["Image  new"]));
    e.feed_notation("Gix<Esc>");
    assert_eq!(e.core.text(), "Title\nImage  new\n       b\nxfree");
}

#[test]
fn pasted_rows_start_with_the_prefix_even_one_with_a_dollar_in_it() {
    let mut e = make_editor("Cost $$ 1");
    e.set_regions(&[region("cost", 0, 0, false)
        .with_label("Cost ")
        .with_prefix("$$ ")])
        .unwrap();
    e.feed_notation("A");
    e.paste("\n2");
    e.feed_notation("<Esc>");
    assert_eq!(e.core.text(), "Cost $$ 1\n$$ 2");
}

#[test]
fn pasted_rows_and_put_rows_start_with_the_prefix() {
    let mut e = labelled(FORM, false);
    e.feed_notation("jA");
    e.paste("a\nb");
    e.feed_notation("<Esc>");
    assert_eq!(e.core.text(), "Form\nImage  ghcr.ioa\n       b\n[OK]");
    e.feed_notation("yyp");
    assert_eq!(
        e.core.text(),
        "Form\nImage  ghcr.ioa\n       b\n       b\n[OK]"
    );
}

#[test]
fn undo_and_redo_go_through_the_fields_rows() {
    let mut e = labelled(FORM, false);
    e.feed_notation("jA<CR>two<Esc>");
    e.feed_notation("u");
    assert_eq!(e.core.text(), FORM);
    e.feed_notation("<C-r>");
    assert_eq!(e.core.text(), "Form\nImage  ghcr.io\n       two\n[OK]");
}

const DIALOG: &str = "Size\nWidth [80]  Height [24]  <OK>\nprompt";

fn fields() -> VimEngine {
    let mut e = make_editor(DIALOG);
    e.set_regions_and_columns(
        &[region("title", 0, 1, true), region("prompt", 2, 2, false)],
        &form_columns(),
    )
    .unwrap();
    e
}

fn column_spans(e: &VimEngine) -> Vec<(String, usize, usize, usize)> {
    e.column_regions()
        .iter()
        .map(|c| (c.id.clone(), c.row, c.start, c.end))
        .collect()
}

fn span(id: &str, row: usize, start: usize, end: usize) -> (String, usize, usize, usize) {
    (id.to_owned(), row, start, end)
}

#[test]
fn typing_in_a_field_on_a_read_only_row_grows_it_and_moves_the_regions_after_it() {
    let mut e = fields();
    e.feed_notation("jf8i1<Esc>");
    assert_eq!(
        e.core.text(),
        "Size\nWidth [180]  Height [24]  <OK>\nprompt"
    );
    assert_eq!(
        column_spans(&e),
        vec![
            span("width", 1, 7, 10),
            span("height", 1, 21, 23),
            span("ok", 1, 26, 30)
        ]
    );
    assert_eq!(
        e.column_region_at(Pos::new(1, 27)).map(|c| c.id.as_str()),
        Some("ok")
    );
}

#[test]
fn insert_mode_starts_in_the_nearest_field() {
    let mut e = fields();
    e.feed_notation("jix<Esc>");
    assert_eq!(
        e.core.text(),
        "Size\nWidth [x80]  Height [24]  <OK>\nprompt"
    );
    e.feed_notation("fOax<Esc>");
    assert_eq!(
        e.core.text(),
        "Size\nWidth [x80]  Height [24x]  <OK>\nprompt"
    );
}

#[test]
fn a_deletion_that_reaches_past_a_field_is_kept_to_it() {
    let mut e = fields();
    e.feed_notation("jf8C120<Esc>");
    assert_eq!(
        e.core.text(),
        "Size\nWidth [120]  Height [24]  <OK>\nprompt"
    );
    e.feed_notation("f2dw");
    assert_eq!(e.core.text(), "Size\nWidth [120]  Height []  <OK>\nprompt");
    assert_eq!(
        column_spans(&e),
        vec![
            span("width", 1, 7, 10),
            span("height", 1, 21, 21),
            span("ok", 1, 24, 28)
        ]
    );
    e.feed_notation("ia<Esc>");
    assert_eq!(e.core.text(), "Size\nWidth [120]  Height [a]  <OK>\nprompt");
}

#[test]
fn a_deletion_from_read_only_text_reaching_two_fields_is_refused() {
    let mut e = fields();
    e.feed_notation("j0d/OK<CR>");
    assert_eq!(e.core.text(), DIALOG);
}

#[test]
fn text_outside_the_fields_is_read_only_and_a_field_holds_one_line() {
    for keys in [
        "jx",
        "jfOx",
        "jdd",
        "jf8i<CR><Esc>",
        "jf]r)",
        "jf8i<BS><Esc>",
        "jf8gUU",
    ] {
        let mut e = fields();
        e.feed_notation(keys);
        assert_eq!(e.core.text(), DIALOG, "keys={keys}");
    }
}

#[test]
fn undo_and_redo_restore_a_fields_text_and_the_regions_after_it() {
    let mut e = fields();
    e.feed_notation("jf8ciw1234<Esc>");
    e.feed_notation("u");
    assert_eq!(e.core.text(), DIALOG);
    assert_eq!(
        column_spans(&e),
        vec![
            span("width", 1, 7, 9),
            span("height", 1, 20, 22),
            span("ok", 1, 25, 29)
        ]
    );
    e.feed_notation("<C-r>");
    assert_eq!(
        e.core.text(),
        "Size\nWidth [1234]  Height [24]  <OK>\nprompt"
    );
    assert_eq!(
        e.column_region_at(Pos::new(1, 23)).map(|c| c.id.as_str()),
        Some("height")
    );
}

#[test]
fn a_host_edit_over_a_fields_row_starts_the_undo_history_again() {
    let mut e = fields();
    e.feed_notation("jf8i1<Esc>");
    e.set_lines(1, 2, &rows_of(&["Width [180]  Height [24]  <OK>"]));
    e.feed_notation("u");
    assert_eq!(
        e.core.text(),
        "Size\nWidth [180]  Height [24]  <OK>\nprompt"
    );
}

#[test]
fn replacing_the_transcript_row_a_line_was_opened_below_keeps_undo_of_that_line() {
    let mut e = chat(TRANSCRIPT, 1);
    e.feed_notation("3Goprompt0<Esc>");
    e.set_lines(2, 3, &rows_of(&["t2 replaced", "t3"]));
    e.feed_notation("u");
    assert_eq!(e.core.text(), "t0\nt1\nt2 replaced\nt3\nprompt");
    e.feed_notation("<C-r>");
    assert_eq!(e.core.text(), "t0\nt1\nt2 replaced\nt3\nprompt0\nprompt");
}

#[test]
fn streaming_below_the_transcript_row_a_line_was_opened_below_keeps_undo_of_that_line() {
    let mut e = chat(TRANSCRIPT, 1);
    e.feed_notation("3Goprompt0<Esc>");
    e.set_lines(3, 3, &rows_of(&["t3"]));
    e.feed_notation("u");
    assert_eq!(e.core.text(), "t0\nt1\nt2\nt3\nprompt");
}

#[test]
fn adding_rows_below_a_row_the_user_opened_a_line_under_starts_the_undo_history_again() {
    let mut e = make_editor("a\nb");
    e.feed_notation("ofoo<Esc>");
    e.set_lines(1, 1, &rows_of(&["host"]));
    e.feed_notation("u");
    assert_eq!(e.core.text(), "a\nhost\nfoo\nb");
}

#[test]
fn replacing_rows_the_user_changed_before_they_became_read_only_starts_the_undo_history_again() {
    let mut e = make_editor("a\nb\nc\nd");
    e.feed_notation("jrX");
    e.set_regions(&[region("transcript", 0, 1, true)]).unwrap();
    e.set_lines(0, 2, &rows_of(&["host"]));
    e.feed_notation("u");
    assert_eq!(e.core.text(), "host\nc\nd");
}

#[test]
fn adding_rows_between_lines_the_user_put_starts_the_undo_history_again() {
    let mut e = make_editor("a\nb");
    e.feed_notation("yy2p");
    e.set_lines(2, 2, &rows_of(&["host"]));
    e.feed_notation("u");
    assert_eq!(e.core.text(), "a\na\nhost\na\nb");
}

#[test]
fn deleting_the_transcript_row_a_line_was_put_below_starts_the_undo_history_again() {
    let mut e = chat(TRANSCRIPT, 1);
    e.feed_notation("3Gyyp");
    e.set_lines(2, 3, &[]);
    e.feed_notation("u");
    assert_eq!(e.core.text(), "t0\nt1\nt2\nprompt");
}

#[test]
fn replacing_rows_the_user_could_have_edited_starts_the_undo_history_again() {
    let mut e = chat(TRANSCRIPT, 1);
    e.feed_notation("GAx<Esc>");
    e.set_lines(3, 4, &rows_of(&[""]));
    assert_eq!(e.core.text(), "t0\nt1\nt2\n");
    e.feed_notation("u");
    assert_eq!(e.core.text(), "t0\nt1\nt2\n");
}

#[test]
fn replacing_a_read_only_row_between_editable_regions_keeps_the_undo_history() {
    let mut e = make_editor("a\nb\nc");
    e.set_regions(&[
        region("first", 0, 0, false),
        region("label", 1, 1, true),
        region("second", 2, 2, false),
    ])
    .unwrap();
    e.feed_notation("ggAy<Esc>jjAx<Esc>");
    e.set_lines(1, 2, &rows_of(&["B1", "B2"]));
    e.feed_notation("u");
    assert_eq!(e.core.text(), "ay\nB1\nB2\nc");
    e.feed_notation("u");
    assert_eq!(e.core.text(), "a\nB1\nB2\nc");
    e.feed_notation("<C-r><C-r>");
    assert_eq!(e.core.text(), "ay\nB1\nB2\ncx");
}

#[test]
fn inserting_a_row_between_editable_regions_keeps_the_undo_history() {
    let mut e = make_editor("a\nc");
    e.set_regions(&[region("first", 0, 0, false), region("second", 1, 1, false)])
        .unwrap();
    e.feed_notation("Ay<Esc>jAx<Esc>");
    e.set_lines(1, 1, &rows_of(&["invalid"]));
    assert_eq!(
        bounds(&e),
        vec![("first".to_owned(), 0, 0), ("second".to_owned(), 2, 2)]
    );
    e.feed_notation("uu");
    assert_eq!(e.core.text(), "a\ninvalid\nc");
}

#[test]
fn inserting_rows_inside_an_editable_region_starts_the_undo_history_again() {
    let mut e = make_editor("a\nb");
    e.set_regions(&[region("field", 0, 1, false)]).unwrap();
    e.feed_notation("Ax<Esc>");
    e.set_lines(1, 1, &rows_of(&["new"]));
    e.feed_notation("u");
    assert_eq!(e.core.text(), "ax\nnew\nb");
}

#[test]
fn deleting_the_last_rows_keeps_a_selection_that_reached_them_inside_the_text() {
    let mut e = make_editor("a\nb\nc");
    e.feed_notation("jvj");
    e.set_lines(1, 3, &[]);
    let visual = e.core.visual.clone().unwrap();
    assert_eq!(
        (visual.anchor, visual.cursor),
        (Pos::new(0, 0), Pos::new(0, 0))
    );
    e.feed_notation("d");
    assert_eq!(e.core.text(), "");
}

#[test]
fn set_lines_replaces_inserts_and_deletes_whole_rows_anywhere() {
    let mut e = make_editor("a\nb\nc");
    e.set_lines(1, 2, &rows_of(&["B1", "B2"]));
    assert_eq!(e.core.text(), "a\nB1\nB2\nc");
    e.set_lines(4, 4, &rows_of(&["d"]));
    assert_eq!(e.core.text(), "a\nB1\nB2\nc\nd");
    e.set_lines(3, 5, &[]);
    assert_eq!(e.core.text(), "a\nB1\nB2");
    e.set_lines(0, 1, &[]);
    assert_eq!(e.core.text(), "B1\nB2");
    e.set_lines(0, 2, &[]);
    assert_eq!(e.core.text(), "");
    assert_eq!(e.core.cursor(), Pos::new(0, 0));
}

#[test]
fn host_edits_are_not_undoable_and_bypass_read_only_regions() {
    let mut e = chat(TRANSCRIPT, 1);
    e.set_lines(1, 2, &rows_of(&["T1"]));
    assert_eq!(e.core.text(), "t0\nT1\nt2\nprompt");
    e.feed_notation("u");
    assert_eq!(e.core.text(), "t0\nT1\nt2\nprompt");
}

fn twenty_rows_with_host_folds(e: &mut VimEngine) {
    let fold = |start, end, open| FoldRange { start, end, open };
    e.define_folds(
        &[fold(2, 4, None), fold(6, 9, Some(true)), fold(7, 8, None)],
        false,
        true,
    );
}

#[test]
fn zr_opens_and_zm_closes_every_fold_whichever_way_each_started() {
    let rows: Vec<String> = (0..20).map(|i| format!("row {i}")).collect();
    let mut e = make_editor(&rows.join("\n"));
    let closed = |e: &mut VimEngine| -> Vec<bool> {
        [3, 6, 8]
            .iter()
            .map(|&row| e.fold_at(row).unwrap().closed)
            .collect()
    };
    twenty_rows_with_host_folds(&mut e);
    e.feed_notation("zR");
    assert_eq!(closed(&mut e), [false, false, false]);
    twenty_rows_with_host_folds(&mut e);
    e.feed_notation("zM");
    assert_eq!(closed(&mut e), [true, true, true]);
}

#[test]
fn folds_move_down_when_rows_are_inserted_above_them() {
    let mut e = make_editor("a\nb\nc\nd");
    e.define_folds(
        &[FoldRange {
            start: 1,
            end: 2,
            open: None,
        }],
        true,
        true,
    );
    e.set_lines(0, 0, &rows_of(&["x", "y"]));
    let fold = e.fold_at(3).unwrap();
    assert_eq!((fold.start, fold.end, fold.closed), (3, 4, false));
}

#[test]
fn a_fold_loses_the_rows_set_lines_removes_and_gains_none_of_the_rows_after_them() {
    let fold_spans = |e: &mut VimEngine| -> Vec<(usize, usize)> {
        to_folds(&e.folds_of())
            .iter()
            .map(|f| (f.start, f.end))
            .collect()
    };
    let range = FoldRange {
        start: 2,
        end: 5,
        open: None,
    };
    let mut tail = make_editor("a\nb\nc\nd\ne\nf");
    tail.define_folds(std::slice::from_ref(&range), false, true);
    tail.set_lines(4, 6, &[]);
    assert_eq!(fold_spans(&mut tail), [(2, 3)]);
    tail.feed_notation("Gdd");
    assert_eq!(tail.core.text(), "a\nb");

    let mut middle = make_editor("a\nb\nc\nd\ne\nf\ng");
    middle.define_folds(&[range], false, true);
    middle.set_lines(4, 6, &rows_of(&["x"]));
    assert_eq!(fold_spans(&mut middle), [(2, 4)]);
}

fn fold_stays_within(folds: &[Fold], top: usize, bottom: usize) -> bool {
    folds.iter().all(|f| {
        f.start >= top
            && f.start <= f.end
            && f.end <= bottom
            && fold_stays_within(&f.children, f.start, f.end)
    })
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(300))]

    #[test]
    fn every_fold_stays_within_the_buffer_and_its_parent_through_set_lines(
        defined in proptest::collection::vec((0usize..11, 0usize..5, any::<bool>()), 0..=4),
        steps in proptest::collection::vec((0usize..12, 0usize..4, 0usize..3), 0..=6),
    ) {
        let rows: Vec<String> = (0..12).map(|i| format!("row {i}")).collect();
        let mut e = make_editor(&rows.join("\n"));
        let ranges: Vec<FoldRange> = defined
            .iter()
            .map(|&(start, length, open)| FoldRange { start, end: start + length, open: Some(open) })
            .collect();
        e.define_folds(&ranges, false, true);
        for (from, removed, added) in steps {
            e.set_lines(from, from + removed, &vec!["new".to_owned(); added]);
            let bottom = e.core.lines().len() - 1;
            prop_assert!(fold_stays_within(&to_folds(&e.folds_of()), 0, bottom));
        }
        e.feed_notation("GV<Esc>Gdd");
    }
}
