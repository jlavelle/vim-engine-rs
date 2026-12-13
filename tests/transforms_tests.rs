use proptest::prelude::*;
use vim_engine_rs::pos::Pos;
use vim_engine_rs::regex::{PatternOptions, compile_vim_pattern};
use vim_engine_rs::textformat::{
    CommentLeader, Continuation, ContinuationOptions, comment_leader, comment_leader_length,
    continuation, indent_width_of, smart_indent_opens,
};
use vim_engine_rs::transforms::{
    FormatOptions, NumberFormats, SortOptions, block_shift_change_column, block_text_column,
    completion_candidates, display_width, format_lines, format_paragraphs, increment_at,
    indent_string, join_space_count, reindent_lines, rewrap_gaps, shift_block_line, shift_line,
    sort_lines, toggle_comment,
};

fn strs(s: &[&str]) -> Vec<String> {
    s.iter().map(|&x| x.to_owned()).collect()
}

#[test]
fn toggle_comment_format_increment_sort_reindent_shift_completion() {
    // toggle_comment
    assert_eq!(
        toggle_comment(&strs(&["  a", "", "    b", "  // c", "  "]), "// %s").unwrap(),
        strs(&["  // a", "", "  //   b", "  // // c", "  "])
    );
    assert_eq!(
        toggle_comment(&strs(&["  // a", "", "  //b", "    //", "// x  "]), "// %s").unwrap(),
        strs(&["  a", "", "  b", "", "x  "])
    );
    let html = strs(&["<p>", "  <b>"]);
    let commented = toggle_comment(&html, "<!-- %s -->").unwrap();
    assert_eq!(commented, strs(&["<!-- <p> -->", "<!--   <b> -->"]));
    assert_eq!(toggle_comment(&commented, "<!-- %s -->").unwrap(), html);
    assert_eq!(
        toggle_comment(&strs(&["<!--x-->", "  <!-- y -->"]), "<!-- %s -->").unwrap(),
        strs(&["x", "  y"])
    );
    assert_eq!(toggle_comment(&strs(&["a"]), "#%s").unwrap(), strs(&["#a"]));
    assert_eq!(
        toggle_comment(&strs(&["# a"]), "#%s").unwrap(),
        strs(&[" a"])
    );
    assert!(toggle_comment(&strs(&["a"]), "//").is_err());

    // format_lines
    assert_eq!(
        format_lines(
            &strs(&["  aaa bbb", "ccc   ddd eee", "", "x"]),
            10,
            FormatOptions::default()
        ),
        strs(&["  aaa bbb", "  ccc", "  ddd eee", "", "x"])
    );
    assert_eq!(
        format_lines(
            &strs(&["  aaa bbb", "ccc   ddd eee"]),
            14,
            FormatOptions {
                autoindent: false,
                ..FormatOptions::default()
            }
        ),
        strs(&["  aaa bbb ccc", "ddd eee"])
    );
    assert_eq!(
        format_lines(
            &strs(&["        aaa", "        bbb"]),
            79,
            FormatOptions {
                expandtab: false,
                ..FormatOptions::default()
            }
        ),
        strs(&["\taaa bbb"])
    );
    assert_eq!(
        format_lines(
            &strs(&["  // one two", "  // three four five"]),
            14,
            FormatOptions::default()
        ),
        strs(&["  // one two", "  // three", "  // four five"])
    );
    assert_eq!(
        format_lines(
            &strs(&["# a", "#", "# b", "# c"]),
            79,
            FormatOptions::default()
        ),
        strs(&["# a", "#", "# b c"])
    );
    assert_eq!(
        format_lines(&strs(&["a verylongword b"]), 5, FormatOptions::default()),
        strs(&["a", "verylongword", "b"])
    );

    // increment_at
    let vim_def = NumberFormats {
        hex: true,
        bin: true,
        octal: false,
        alpha: false,
        ..NumberFormats::default()
    };
    assert_eq!(
        increment_at("x -1", 0, 2, vim_def).map(|r| (r.line, r.col)),
        Some(("x 1".to_owned(), 2))
    );
    assert_eq!(
        increment_at("a-1", 0, 1, vim_def).map(|r| (r.line, r.col)),
        Some(("a0".to_owned(), 1))
    );
    assert_eq!(
        increment_at("5", 0, -6, vim_def).map(|r| (r.line, r.col)),
        Some(("-1".to_owned(), 1))
    );
    assert_eq!(
        increment_at("007", 0, 1, vim_def).map(|r| r.line),
        Some("008".to_owned())
    );
    assert_eq!(
        increment_at("000", 0, -1, vim_def).map(|r| r.line),
        Some("-001".to_owned())
    );
    assert_eq!(
        increment_at(
            "007",
            0,
            1,
            NumberFormats {
                octal: true,
                ..vim_def
            }
        )
        .map(|r| r.line),
        Some("010".to_owned())
    );
    assert_eq!(
        increment_at("0xaF", 0, 1, vim_def).map(|r| r.line),
        Some("0xB0".to_owned())
    );
    assert_eq!(
        increment_at("0x0", 0, -1, vim_def).map(|r| r.line),
        Some("0xffffffffffffffff".to_owned())
    );
    assert_eq!(
        increment_at(
            "0x1f",
            0,
            1,
            NumberFormats {
                hex: false,
                ..vim_def
            }
        )
        .map(|r| r.line),
        Some("1x1f".to_owned())
    );
    let alpha = NumberFormats {
        alpha: true,
        ..vim_def
    };
    assert_eq!(
        increment_at("ab 12", 0, 1, alpha).map(|r| (r.line, r.col)),
        Some(("bb 12".to_owned(), 0))
    );
    assert_eq!(
        increment_at("C", 0, -5, alpha).map(|r| r.line),
        Some("A".to_owned())
    );

    // sort_lines
    let plain = SortOptions::default();
    let nums = strs(&["x10", "none", "x-3", "x2", "zero"]);
    assert_eq!(
        sort_lines(
            &nums,
            &SortOptions {
                numeric: true,
                ..plain
            }
        ),
        strs(&["none", "zero", "x-3", "x2", "x10"])
    );
    assert_eq!(
        sort_lines(
            &nums,
            &SortOptions {
                numeric: true,
                reverse: true,
                ..plain
            }
        ),
        strs(&["x10", "x2", "x-3", "zero", "none"])
    );
    assert_eq!(
        sort_lines(&strs(&["b", "B", "a", "_"]), &plain),
        strs(&["B", "_", "a", "b"])
    );
    assert_eq!(
        sort_lines(
            &strs(&["a", "A", "a", "b", "B"]),
            &SortOptions {
                unique: true,
                ignore_case: true,
                ..plain
            }
        ),
        strs(&["a", "b"])
    );
    let re = compile_vim_pattern(r"\d ", PatternOptions::default()).unwrap();
    assert_eq!(
        sort_lines(
            &strs(&["b 2 z", "nomatch", "a 1 y", "another"]),
            &SortOptions {
                pattern: Some(&re),
                ..plain
            }
        ),
        strs(&["nomatch", "another", "a 1 y", "b 2 z"])
    );
    let re2 = compile_vim_pattern(r"b\d", PatternOptions::default()).unwrap();
    assert_eq!(
        sort_lines(
            &strs(&["2 b1", "1 b9", "3 b5"]),
            &SortOptions {
                numeric: true,
                pattern: Some(&re2),
                sort_on_match: true,
                ..plain
            }
        ),
        strs(&["2 b1", "3 b5", "1 b9"])
    );
    assert_eq!(
        sort_lines(
            &strs(&["abc", "0x10", "zz 0xff", "q 9", "none"]),
            &SortOptions { hex: true, ..plain }
        ),
        strs(&["q 9", "none", "0x10", "zz 0xff", "abc"])
    );

    // reindent_lines
    assert_eq!(
        reindent_lines(
            &strs(&["function f() {", "if (x) {", "y()", "}", "", "      }"]),
            0,
            5,
            "  "
        ),
        strs(&["function f() {", "  if (x) {", "    y()", "  }", "", "}"])
    );
    assert_eq!(
        reindent_lines(&strs(&["if (a) {", "x", "} else {", "y", "}"]), 0, 4, "  "),
        strs(&["if (a) {", "  x", "} else {", "  y", "}"])
    );

    // shift_line
    assert_eq!(shift_line("\tfoo", 1, 4, false, 8), "\t    foo");
    assert_eq!(shift_line("\t    foo", 1, 4, false, 8), "\t\tfoo");
    assert_eq!(shift_line("  \tfoo", -1, 4, false, 8), "    foo");
    assert_eq!(shift_line("\tfoo", 1, 2, true, 8), "          foo");
    assert_eq!(shift_line("  foo", -3, 4, true, 8), "foo");
    assert_eq!(shift_line("", 1, 2, true, 8), "");
    assert_eq!(shift_line("  ", 1, 2, true, 8), "    ");

    // completion_candidates
    let clines = strs(&["alpha beta al", "alpine", "gamma alto", "albert al alpine"]);
    assert_eq!(
        completion_candidates(&clines, Pos::new(0, 13), "al", false),
        strs(&["alpine", "alto", "albert", "alpha"])
    );
    assert_eq!(
        completion_candidates(&clines, Pos::new(0, 13), "al", true),
        strs(&["alpha", "alpine", "albert", "alto"])
    );
    assert_eq!(
        completion_candidates(&strs(&["foo fooBar"]), Pos::new(0, 2), "fo", false),
        strs(&["fooBar"])
    );
    assert_eq!(
        completion_candidates(
            &strs(&["\u{00e4}lter \u{00e4}", "x"]),
            Pos::new(0, 7),
            "\u{00e4}",
            false
        ),
        strs(&["\u{00e4}lter"])
    );
    let many = vec![
        (0..300)
            .map(|i| format!("w{i}"))
            .collect::<Vec<_>>()
            .join(" "),
    ];
    let cands = completion_candidates(&many, Pos::new(0, 0), "", false);
    assert_eq!(cands.len(), 200);
    assert_eq!(cands[0], "w0");
}

#[test]
fn join_space_count_and_joinspaces_formatting() {
    assert_eq!(join_space_count(Some('a'), None, false), 1);
    assert_eq!(join_space_count(Some(' '), Some('a'), false), 0);
    assert_eq!(join_space_count(Some('.'), Some('a'), false), 1);
    assert_eq!(join_space_count(Some('.'), Some('a'), true), 2);
    assert_eq!(join_space_count(Some('?'), Some('a'), true), 2);
    assert_eq!(join_space_count(Some('!'), Some('a'), true), 2);
    assert_eq!(join_space_count(Some(' '), Some('.'), true), 1);

    assert_eq!(
        format_lines(
            &strs(&["First.", "Second."]),
            40,
            FormatOptions {
                joinspaces: true,
                ..FormatOptions::default()
            }
        ),
        strs(&["First.  Second."])
    );
    assert_eq!(
        format_lines(
            &strs(&["First.", "Second."]),
            40,
            FormatOptions {
                joinspaces: false,
                ..FormatOptions::default()
            }
        ),
        strs(&["First. Second."])
    );

    let paras = format_paragraphs(
        &strs(&["One.", "Two.", "Three."]),
        40,
        FormatOptions {
            joinspaces: true,
            ..FormatOptions::default()
        },
    );
    assert_eq!(paras.len(), 1);
    assert_eq!(paras[0].after, strs(&["One.  Two.  Three."]));
    assert_eq!(paras[0].join_columns, vec![4, 10]);

    assert_eq!(indent_string(10, 4, false), "\t\t  ");
    assert_eq!(indent_string(6, 4, true), "      ");
    assert_eq!(display_width("\tab", 4), 6);
}

#[test]
fn rewrap_gaps_preserves_same_break_and_comment_leaders() {
    let before = strs(&["// a", "//   b"]);
    let after = strs(&["// a", "// b"]);
    let gaps = rewrap_gaps(&before, &after);
    let mut text = before.join("\n");
    for gap in gaps.into_iter().rev() {
        text = format!("{}{}{}", &text[..gap.from], gap.text, &text[gap.to..]);
    }
    assert_eq!(text, after.join("\n"));

    let before_paren = strs(&["foo", ") bar"]);
    let after_paren = format_lines(&before_paren, 40, FormatOptions::default());
    assert_eq!(after_paren, strs(&["foo) bar"]));
    let gaps = rewrap_gaps(&before_paren, &after_paren);
    let mut text = before_paren.join("\n");
    for gap in gaps.into_iter().rev() {
        text = format!("{}{}{}", &text[..gap.from], gap.text, &text[gap.to..]);
    }
    assert_eq!(text, after_paren.join("\n"));
}

#[test]
fn block_columns_and_shift_block_line_with_combining_and_wide_chars() {
    // Combining acute on e: "e\u{0301}x" has 3 scalars, 2 display columns
    let combining = "e\u{0301}x";
    assert_eq!(block_text_column(combining, 0, 8), Some(0));
    assert_eq!(block_text_column(combining, 1, 8), Some(2));
    assert_eq!(block_text_column(combining, 2, 8), Some(3));
    assert_eq!(block_text_column(combining, 3, 8), None);

    // Wide CJK char "漢" has width 2; straddling column 1 snaps back to 0
    assert_eq!(block_text_column("漢a", 1, 8), Some(0));
    assert_eq!(block_text_column("漢a", 2, 8), Some(1));

    // block_shift_change_column backs up over preceding blanks on right shift
    assert_eq!(block_shift_change_column("a   b", 4, 8, true), Some(4));
    assert_eq!(block_shift_change_column("a   b", 4, 8, false), Some(1));
    assert_eq!(block_shift_change_column("ab", 5, 8, false), None);

    // shift_block_line right and left
    assert_eq!(
        shift_block_line("ab  cd", 2, 1, false, 2, 8, true),
        "ab    cd"
    );
    assert_eq!(
        shift_block_line("ab    cd", 2, 1, true, 2, 8, true),
        "ab  cd"
    );
    assert_eq!(shift_block_line("ab", 5, 1, false, 2, 8, true), "ab");
    assert_eq!(
        shift_block_line("e\u{0301}  x", 1, 1, false, 2, 8, true),
        "e\u{0301}    x"
    );
}

#[test]
fn completion_candidates_with_combining_chars() {
    let lines = strs(&["cafe\u{0301}s cafe\u{0301}"]);
    assert_eq!(
        completion_candidates(&lines, Pos::new(0, 12), "cafe\u{0301}", false),
        strs(&["cafe\u{0301}s"])
    );
}

#[test]
fn textformat_comment_leader_smart_indent_and_continuation() {
    assert_eq!(
        comment_leader("  /* hello"),
        Some(CommentLeader {
            length: 5,
            index: 0
        })
    );
    assert_eq!(
        comment_leader("   * middle"),
        Some(CommentLeader {
            length: 5,
            index: 1
        })
    );
    assert_eq!(
        comment_leader("  */"),
        Some(CommentLeader {
            length: 4,
            index: 2
        })
    );
    assert_eq!(
        comment_leader("  // note"),
        Some(CommentLeader {
            length: 5,
            index: 3
        })
    );
    assert_eq!(comment_leader("#tag"), None);
    assert_eq!(comment_leader_length("# tag"), 2);
    assert_eq!(comment_leader_length("  > > quote"), 6);
    assert_eq!(comment_leader("-item"), None);
    assert_eq!(comment_leader_length("  - item"), 4);

    assert!(smart_indent_opens("if (x) {"));
    assert!(smart_indent_opens("  if (x)"));
    assert!(!smart_indent_opens("  if (x);"));
    assert!(!smart_indent_opens("  }"));
    assert_eq!(indent_width_of("\t  x", 4), 6);

    let no_start = |_: usize| None;
    let opts = ContinuationOptions {
        autoindent: true,
        smartindent: false,
        tabstop: 8,
        expandtab: true,
        shiftwidth: 2,
        do_comments: true,
        comment_start_indent: &no_start,
    };
    assert_eq!(
        continuation("  /* hello", "world", &opts),
        Continuation {
            indent: "   ".to_owned(),
            leader: "* ".to_owned(),
        }
    );
    assert_eq!(
        continuation("  // hello", "world", &opts),
        Continuation {
            indent: "  ".to_owned(),
            leader: "// ".to_owned(),
        }
    );
    assert_eq!(
        continuation("  - item", "more", &opts),
        Continuation {
            indent: "    ".to_owned(),
            leader: String::new(),
        }
    );

    let comment_start = |_: usize| Some(2);
    let end_opts = ContinuationOptions {
        comment_start_indent: &comment_start,
        ..opts
    };
    assert_eq!(
        continuation("   */", "after", &end_opts),
        Continuation {
            indent: "  ".to_owned(),
            leader: String::new(),
        }
    );
    let seen_end_col = std::cell::Cell::new(None);
    let track_comment_start = |col: usize| {
        seen_end_col.set(Some(col));
        Some(1)
    };
    let single_line_end_opts = ContinuationOptions {
        comment_start_indent: &track_comment_start,
        ..opts
    };
    assert_eq!(
        continuation("  /* caf\u{00e9} */", "after", &single_line_end_opts),
        Continuation {
            indent: " ".to_owned(),
            leader: String::new(),
        }
    );
    assert_eq!(seen_end_col.get(), Some(10));

    let si_opts = ContinuationOptions {
        smartindent: true,
        ..opts
    };
    assert_eq!(
        continuation("  if (x) {", "body", &si_opts),
        Continuation {
            indent: "    ".to_owned(),
            leader: String::new(),
        }
    );
    assert_eq!(
        continuation("  if (x)", "{", &si_opts),
        Continuation {
            indent: "  ".to_owned(),
            leader: String::new(),
        }
    );
}

proptest! {
    #[test]
    fn prop_rewrap_gaps_turns_before_into_after(
        rows in proptest::collection::vec(
            (
                prop::sample::select(vec!["", "  ", "# ", "  // "]),
                proptest::collection::vec(prop::sample::select(vec!["aa", "b", "#", "//", "cccc"]), 0..=6)
            ),
            1..=6
        ),
        width in 1usize..=20,
    ) {
        let before: Vec<String> = rows.into_iter().map(|(p, ws)| format!("{p}{}", ws.join(" "))).collect();
        let after = format_lines(&before, width, FormatOptions::default());
        let mut text = before.join("\n");
        let gaps = rewrap_gaps(&before, &after);
        for gap in gaps.into_iter().rev() {
            text = format!("{}{}{}", &text[..gap.from], gap.text, &text[gap.to..]);
        }
        prop_assert_eq!(text, after.join("\n"));
    }
}
