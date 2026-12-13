use std::collections::HashSet;

use proptest::prelude::*;
use smol_str::SmolStr;
use vim_engine_rs::digraphs::{add_digraph, digraph, digraph_table};
use vim_engine_rs::jump::{JumpQuery, jump_labels, jump_targets};
use vim_engine_rs::paint::{Cell, RowStyles, Style, StyleSpan, style_at};
use vim_engine_rs::pos::Pos;
use vim_engine_rs::regex::{PatternOptions, compile_vim_pattern};
use vim_engine_rs::searchit::{SearchBuffer, SearchFlags, SearchPos, searchit};

#[test]
fn digraphs_lookup_fallback_and_user_override() {
    for (code, ch) in digraph_table() {
        let chars: Vec<char> = code.chars().collect();
        assert_eq!(chars.len(), 2);
        assert_eq!(digraph(chars[0], chars[1]), Some(ch));
    }
    assert_eq!(digraph(':', 'a'), Some('\u{00E4}'));
    assert_eq!(digraph('<', '='), Some('\u{21D0}'));
    assert_eq!(digraph('=', '<'), Some('\u{2264}'));
    assert_eq!(digraph('j', 'q'), None);

    add_digraph("zq", "\u{2603}").unwrap();
    add_digraph("a:", "x").unwrap();
    assert_eq!(digraph('q', 'z'), Some('\u{2603}'));
    assert_eq!(digraph('a', ':'), Some('x'));
    let table = digraph_table();
    assert!(table.contains(&("zq".to_owned(), '\u{2603}')));
    assert_eq!(
        table
            .iter()
            .filter(|(c, _)| c == "a:")
            .cloned()
            .collect::<Vec<_>>(),
        vec![("a:".to_owned(), 'x')]
    );
    add_digraph("a:", "\u{00E4}").unwrap();

    assert!(add_digraph("abc", "x").unwrap_err().contains("E1214"));
    assert!(add_digraph("ab", "xy").unwrap_err().contains("E1215"));
}

#[test]
fn jump_labels_distinct_prefix_free_and_minimal() {
    for n in 1..=200 {
        let labels = jump_labels(n, "asdfghjkl");
        assert_eq!(labels.len(), n);
        let uniq: HashSet<&str> = labels.iter().map(String::as_str).collect();
        assert_eq!(uniq.len(), n);
        for a in &labels {
            for b in &labels {
                if a != b {
                    assert!(!b.starts_with(a.as_str()));
                }
            }
        }
        if n <= 9 {
            assert!(labels.iter().all(|l| l.len() == 1));
        }
    }
    assert_eq!(
        jump_labels(10, "asdfghjkl")
            .iter()
            .filter(|l| l.len() == 1)
            .count(),
        8
    );
}

fn style_strategy() -> impl Strategy<Value = Style> {
    prop_oneof![
        Just(Style {
            fg: Some(SmolStr::new_static("a")),
            ..Default::default()
        }),
        Just(Style {
            bg: Some(SmolStr::new_static("b")),
            ..Default::default()
        }),
        Just(Style {
            bold: Some(true),
            ..Default::default()
        }),
        Just(Style {
            fg: Some(SmolStr::new_static("c")),
            underline: Some(true),
            ..Default::default()
        }),
        Just(Style::default()),
    ]
}

fn span_strategy() -> impl Strategy<Value = StyleSpan> {
    (0usize..=40, 0usize..=12, style_strategy(), 0i32..=3).prop_map(
        |(start, len, style, priority)| StyleSpan {
            row: 0,
            start,
            end: start + len,
            style,
            priority,
        },
    )
}

fn search_lines_strategy() -> impl Strategy<Value = Vec<String>> {
    proptest::collection::vec(
        proptest::collection::vec(prop_oneof![Just('a'), Just('b'), Just(' ')], 0..=6)
            .prop_map(|v| v.into_iter().collect::<String>()),
        1..=60,
    )
}

fn search_pattern_strategy() -> impl Strategy<Value = &'static str> {
    prop_oneof![
        Just("ab"),
        Just("a"),
        Just("bb\\+"),
        Just("a\\nb"),
        Just("^$"),
        Just("b\\@<=a"),
        Just("ba$"),
        Just("aaa"),
    ]
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(200))]

    #[test]
    fn prop_row_styles_matches_style_at(
        mut spans in proptest::collection::vec(span_strategy(), 0..=40),
        mut indices in proptest::collection::vec(0usize..=60, 0..=30),
    ) {
        spans.sort_by_key(|s| s.priority);
        indices.sort_unstable();
        let base = Cell::new("text", "bg");
        let mut styles = RowStyles::new(Some(&spans));
        for index in indices {
            let cell = styles.at(&base, index);
            prop_assert!(styles.until > index);
            for i in index..styles.until.min(70) {
                prop_assert_eq!(&cell, &style_at(&base, Some(&spans), i));
            }
        }
    }

    #[test]
    fn prop_search_buffer_memo_matches_fresh(
        lines in search_lines_strategy(),
        pattern in search_pattern_strategy(),
        walks in proptest::collection::vec((0usize..60, 0usize..60, any::<bool>(), 0usize..3), 0..=6),
    ) {
        let regex = compile_vim_pattern(pattern, PatternOptions::default()).unwrap();
        let buffer = SearchBuffer::new(&lines);
        for (from, steps, backward, col) in walks {
            let mut lnum = (from % lines.len()) + 1;
            for step in 0..=steps {
                if lnum < 1 || lnum > lines.len() {
                    break;
                }
                let fresh_buf = SearchBuffer::new(&lines);
                let fresh = fresh_buf.exec_at(&regex, lnum, 0, false);
                prop_assert_eq!(buffer.exec_at(&regex, lnum, 0, backward), fresh);
                if fresh.is_some() && step % 3 == 0 {
                    let fresh2 = SearchBuffer::new(&lines);
                    prop_assert_eq!(
                        buffer.exec_at(&regex, lnum, col, false),
                        fresh2.exec_at(&regex, lnum, col, false)
                    );
                }
                if backward {
                    if lnum == 1 { break; }
                    lnum -= 1;
                } else {
                    lnum += 1;
                }
            }
        }
    }

    #[test]
    fn prop_searchit_sparse_buffer_matches_fresh(
        count in 100usize..=400,
        marked in proptest::collection::vec(0usize..400, 0..=4),
        searches in proptest::collection::vec((0usize..400, 0usize..6, any::<bool>(), 1usize..=3), 0..=8),
        wrapscan in any::<bool>(),
    ) {
        let lines: Vec<String> = (0..count)
            .map(|r| if marked.contains(&r) { "a ab b".to_owned() } else { "b a".to_owned() })
            .collect();
        let regex = compile_vim_pattern("ab", PatternOptions::default()).unwrap();
        let buffer = SearchBuffer::new(&lines);
        for (lnum, col, backward, n) in searches {
            let mut p1 = SearchPos { lnum: (lnum % lines.len()) + 1, col };
            let r1 = searchit(&buffer, &regex, &mut p1, None, if backward { -1 } else { 1 }, n, SearchFlags::default(), wrapscan);
            let fresh = SearchBuffer::new(&lines);
            let mut p2 = SearchPos { lnum: (lnum % lines.len()) + 1, col };
            let r2 = searchit(&fresh, &regex, &mut p2, None, if backward { -1 } else { 1 }, n, SearchFlags::default(), wrapscan);
            prop_assert_eq!((r1, p1), (r2, p2));
        }
    }
}

fn targets(lines: &[&str], query: JumpQuery<'_>) -> Vec<(usize, usize, String)> {
    let lines: Vec<String> = lines.iter().map(ToString::to_string).collect();
    jump_targets(&lines, 0, lines.len() - 1, query, |_| true)
        .into_iter()
        .map(|t| (t.pos.row, t.pos.col, t.label))
        .collect()
}

#[test]
fn jump_targets_skip_the_cursor_and_are_labelled_nearest_first() {
    let query = JumpQuery {
        chars: "a",
        cursor: Pos::new(1, 1),
        keys: "jk",
        ignore_case: false,
    };
    let found = targets(&["abca", "xaxa", "a"], query);
    let expected: Vec<(usize, usize, String)> =
        [(1, 3, "jj"), (0, 0, "jk"), (2, 0, "kj"), (0, 3, "kk")]
            .iter()
            .map(|&(row, col, label)| (row, col, label.to_owned()))
            .collect();
    assert_eq!(found, expected);
}

#[test]
fn jump_targets_fold_case_only_for_lowercase_input_and_skip_hidden_rows() {
    let query = |chars| JumpQuery {
        chars,
        cursor: Pos::new(0, 9),
        keys: "asdf",
        ignore_case: true,
    };
    let positions = |found: Vec<(usize, usize, String)>| -> Vec<(usize, usize)> {
        found.into_iter().map(|(row, col, _)| (row, col)).collect()
    };
    assert_eq!(positions(targets(&["Aa"], query("a"))), [(0, 1), (0, 0)]);
    assert_eq!(positions(targets(&["Aa"], query("A"))), [(0, 0)]);
    let lines = vec!["a".to_owned(), "a".to_owned()];
    let hidden_first = jump_targets(&lines, 0, 1, query("a"), |row| row != 0);
    assert_eq!(hidden_first.len(), 1);
    assert_eq!(hidden_first[0].pos, Pos::new(1, 0));
}
