use proptest::prelude::*;
use vim_engine_rs::keys::parse_keys;
use vim_engine_rs::motions::MotionName;
use vim_engine_rs::parser::{
    CommandKind, Force, Grammar, MotionId, OperatorId, ParseContext, Parsed, Target, char_argument,
    parse_command,
};
use vim_engine_rs::pos::{Pos, pos_to_offset};
use vim_engine_rs::textobjects::{Selection, select_text_object, text_object_key_in};
use vim_engine_rs::utf8::{char_len, slice_chars};
use vim_engine_rs::vimcursor::{
    ClosedFold, bck_word_with_folds, cls, dec, end_word_with_folds, fwd_word_with_folds, inc,
};
use vim_engine_rs::vimobjects::vim_object_with_folds;

fn select_obj(
    text: &str,
    object: &str,
    count: usize,
    selection: Option<Selection>,
) -> Option<String> {
    let pipe = text.find('|').unwrap();
    let without = format!("{}{}", &text[..pipe], &text[pipe + 1..]);
    let lines: Vec<String> = without.split('\n').map(str::to_owned).collect();
    let before: Vec<&str> = text[..pipe].split('\n').collect();
    let cursor = Pos::new(before.len() - 1, char_len(before.last().unwrap()));
    let inner = object.starts_with('i');
    let key = object.chars().nth(1).unwrap();
    let range = select_text_object(&lines, cursor, inner, key, count, selection)?;
    let joined = lines.join("\n");
    let start_off = pos_to_offset(&lines, range.start);
    let end_off = pos_to_offset(&lines, range.end);
    let selected = slice_chars(&joined, start_off, end_off);
    Some(if range.linewise {
        format!("linewise:{selected}")
    } else {
        selected.to_owned()
    })
}

#[test]
fn words_sentences_paragraphs_brackets_quotes_tags_indent_entire_line_arg_number() {
    // Words
    assert_eq!(
        select_obj("foo |  bar", "iw", 1, None).as_deref(),
        Some("   ")
    );
    assert_eq!(
        select_obj("|foo bar baz", "iw", 3, None).as_deref(),
        Some("foo bar")
    );
    assert_eq!(
        select_obj("  foo b|ar  baz", "aw", 1, None).as_deref(),
        Some("bar  ")
    );
    assert_eq!(
        select_obj("foo  b|ar", "aw", 1, None).as_deref(),
        Some("  bar")
    );
    assert_eq!(
        select_obj("say  he|llo.", "aw", 1, None).as_deref(),
        Some("  hello")
    );
    assert_eq!(
        select_obj("    fo|o", "aw", 1, None).as_deref(),
        Some("foo")
    );
    assert_eq!(
        select_obj("foo | bar baz", "aw", 1, None).as_deref(),
        Some("  bar")
    );
    assert_eq!(
        select_obj("one tw|o three", "aw", 2, None).as_deref(),
        Some(" two three")
    );
    assert_eq!(
        select_obj("|one two three", "aw", 2, None).as_deref(),
        Some("one two ")
    );
    assert_eq!(
        select_obj("a foo.b|ar c", "iw", 1, None).as_deref(),
        Some("bar")
    );
    assert_eq!(
        select_obj("a foo.b|ar c", "iW", 1, None).as_deref(),
        Some("foo.bar")
    );
    assert_eq!(select_obj("|foo bar", "iw", 4, None), None);

    // Sentences
    assert_eq!(
        select_obj("One. Tw|o here!  Three?", "is", 1, None).as_deref(),
        Some("Two here!")
    );
    assert_eq!(
        select_obj("One. Tw|o here!  Three?", "as", 1, None).as_deref(),
        Some("Two here!  ")
    );
    assert_eq!(
        select_obj("One. Tw|o.", "as", 1, None).as_deref(),
        Some(" Two.")
    );
    assert_eq!(
        select_obj("Fir|st line\ncontinues. Next.\n\nOther.", "is", 1, None).as_deref(),
        Some("First line\ncontinues.")
    );
    assert_eq!(
        select_obj("He said \"h|i.\" Then left.", "is", 1, None).as_deref(),
        Some("He said \"hi.\"")
    );

    // Paragraphs
    assert_eq!(
        select_obj("|a1\na2\n\n\nb1\nb2\n\nc1", "ip", 1, None).as_deref(),
        Some("linewise:a1\na2")
    );
    assert_eq!(
        select_obj("a1\n|a2\n\n\nb1\nb2\n\nc1", "ap", 1, None).as_deref(),
        Some("linewise:a1\na2\n\n")
    );
    assert_eq!(
        select_obj("a1\na2\n\n\nb1\nb2\n\n|c1", "ap", 1, None).as_deref(),
        Some("linewise:\nc1")
    );
    assert_eq!(
        select_obj("|a\n  \nb", "ip", 1, None).as_deref(),
        Some("linewise:a")
    );

    // Brackets
    assert_eq!(
        select_obj("f(a, g(b|), c)", "i(", 1, None).as_deref(),
        Some("b")
    );
    assert_eq!(
        select_obj("f(a, g(b|), c)", "a)", 1, None).as_deref(),
        Some("(b)")
    );
    assert_eq!(
        select_obj("(a (b) c|)", "ib", 1, None).as_deref(),
        Some("a (b) c")
    );
    assert_eq!(
        select_obj("[a [b [|c]]]", "i[", 2, None).as_deref(),
        Some("b [c]")
    );
    assert_eq!(
        select_obj("[a [b [|c]]]", "a]", 3, None).as_deref(),
        Some("[a [b [c]]]")
    );
    assert_eq!(select_obj("[a [b [|c]]]", "a[", 4, None), None);
    assert_eq!(select_obj("f|oo (bar)", "i(", 1, None), None);
    assert_eq!(
        select_obj("Map<string, List<|T>>", "i<", 1, None).as_deref(),
        Some("T")
    );
    assert_eq!(
        select_obj("Map<string, Li|st<T>>", "i>", 1, None).as_deref(),
        Some("string, List<T>")
    );

    // Quotes
    assert_eq!(
        select_obj("x = \"he|llo\" + \"b\"", "i\"", 1, None).as_deref(),
        Some("hello")
    );
    assert_eq!(
        select_obj("\"a\" + \"b|\"", "i\"", 1, None).as_deref(),
        Some("b")
    );
    assert_eq!(
        select_obj("\"a\" + |\"b\"", "i\"", 1, None).as_deref(),
        Some("b")
    );
    assert_eq!(
        select_obj("|call('x', 'y')", "i'", 1, None).as_deref(),
        Some("x")
    );
    assert_eq!(
        select_obj("\"a\" |+ \"b\"", "i\"", 1, None).as_deref(),
        Some("b")
    );
    assert_eq!(
        select_obj("s = \"a \\\"q|\\\" b\"", "i\"", 1, None).as_deref(),
        Some("a \\\"q\\\" b")
    );
    assert_eq!(
        select_obj("f(\"|a\"  , x)", "a\"", 1, None).as_deref(),
        Some("\"a\"  ")
    );
    assert_eq!(
        select_obj("f( \"|a\" )", "i\"", 2, None).as_deref(),
        Some("\"a\"")
    );
    assert_eq!(select_obj("\"a\" |\"b", "i\"", 1, None), None);

    // Tags
    assert_eq!(
        select_obj("<div><b>b|old</b> x</div>", "it", 1, None).as_deref(),
        Some("bold")
    );
    assert_eq!(
        select_obj("<div><b>b|old</b> x</div>", "at", 1, None).as_deref(),
        Some("<b>bold</b>")
    );
    assert_eq!(
        select_obj("<div>a <div>b</div> |c</div>", "it", 1, None).as_deref(),
        Some("a <div>b</div> c")
    );
    assert_eq!(
        select_obj("<p class=\"x\">a<br/>|b</p>", "it", 1, None).as_deref(),
        Some("a<br/>b")
    );
    assert_eq!(
        select_obj("<ul><li>a</l|i></ul>", "at", 1, None).as_deref(),
        Some("<li>a</li>")
    );
    assert_eq!(
        select_obj("<ul>\n  <li>|a</li>\n</ul>", "it", 2, None).as_deref(),
        Some("\n  <li>a</li>\n")
    );

    // Indent / Entire / Line / Argument / Number
    let ind = "def f():\n\n    a|\n\n    b\n\nx = 1\ny";
    assert_eq!(
        select_obj(ind, "ai", 1, None).as_deref(),
        Some("linewise:def f():\n\n    a\n\n    b")
    );
    assert_eq!(
        select_obj(ind, "aI", 1, None).as_deref(),
        Some("linewise:def f():\n\n    a\n\n    b\n\nx = 1")
    );
    assert_eq!(
        select_obj("if a:\n  if b:\n    |c\nd", "aI", 1, None).as_deref(),
        Some("linewise:  if b:\n    c")
    );
    assert_eq!(
        select_obj("x\n    |a\n  y", "ai", 1, None).as_deref(),
        Some("linewise:    a")
    );
    assert_eq!(
        select_obj("a\n  b\n|\n    c\n  d", "ii", 1, None).as_deref(),
        Some("linewise:\n    c")
    );
    assert_eq!(
        select_obj("a\n  b\n    |c\n  d\ne", "ii", 2, None).as_deref(),
        Some("linewise:  b\n    c\n  d")
    );
    assert_eq!(select_obj("a\n  b\n    |c\n  d\ne", "ii", 4, None), None);
    assert_eq!(
        select_obj("\n  \na\n\nb|\n \n", "ie", 1, None).as_deref(),
        Some("linewise:a\n\nb")
    );
    assert_eq!(
        select_obj("\n  \na\n\nb|\n \n", "ae", 1, None).as_deref(),
        Some("linewise:\n  \na\n\nb\n \n")
    );
    assert_eq!(select_obj("|\n   \n", "ie", 1, None), None);
    assert_eq!(
        select_obj("x\n\t  fo|o bar  \ny", "il", 1, None).as_deref(),
        Some("foo bar")
    );
    assert_eq!(
        select_obj("x\n\t  fo|o bar  \ny", "al", 1, None).as_deref(),
        Some("\t  foo bar  ")
    );
    assert_eq!(
        select_obj("f(a, g(b|, c), d)", "ia", 2, None).as_deref(),
        Some("g(b, c)")
    );
    assert_eq!(
        select_obj("// it's\nf(a, |b)", "ia", 1, None).as_deref(),
        Some("b")
    );
    assert_eq!(
        select_obj("x)\nf(a, |b)", "ia", 1, None).as_deref(),
        Some("b")
    );
    assert_eq!(select_obj("f(a[, |b)", "ia", 1, None).as_deref(), Some("b"));
    assert_eq!(select_obj("x = |1 + f(a)", "ia", 1, None), None);
    assert_eq!(
        select_obj("x = -0|x1F;", "in", 1, None).as_deref(),
        Some("-0x1F")
    );
    assert_eq!(
        select_obj("t = 1|.25s", "in", 1, None).as_deref(),
        Some("1.25")
    );
    assert_eq!(select_obj("n|-1", "in", 1, None).as_deref(), Some("1"));
    assert_eq!(select_obj("|abc 42", "in", 1, None).as_deref(), Some("42"));
    assert_eq!(select_obj("42 a|bc\n7", "in", 1, None), None);
    assert_eq!(
        select_obj("x = |10  + 2", "an", 1, None).as_deref(),
        Some("10  ")
    );
    assert_eq!(
        select_obj("x =  4|2", "an", 1, None).as_deref(),
        Some("  42")
    );
}

#[test]
fn text_object_key_in_gates_engine_objects() {
    for vim_key in ["w", "W", "s", "p", "(", "{", "[", "<", "\"", "'", "`", "t"] {
        assert!(text_object_key_in(vim_key, true));
        assert!(text_object_key_in(vim_key, false));
    }
    for engine_key in ["i", "I", "e", "l", "a", "n"] {
        assert!(text_object_key_in(engine_key, true));
        assert!(!text_object_key_in(engine_key, false));
    }
    assert!(!text_object_key_in("z", true));
    assert!(!text_object_key_in("ww", true));
}

#[test]
fn vimcursor_combining_chars_and_closed_folds() {
    let lines = vec!["e\u{0301}a".to_owned(), "b".to_owned()];
    let mut p = Pos::new(0, 0);
    assert_eq!(inc(&lines, &mut p), 0);
    assert_eq!(p, Pos::new(0, 2));
    assert_eq!(dec(&lines, &mut p), 0);
    assert_eq!(p, Pos::new(0, 0));
    assert_eq!(cls(&lines, Pos::new(0, 0), false), 2);
    assert_eq!(cls(&lines, Pos::new(0, 0), true), 1);

    let fold_lines = vec![
        "one two".to_owned(),
        "three four".to_owned(),
        "five six".to_owned(),
        "seven".to_owned(),
    ];
    let fold_at = |row: usize| {
        if (0..=2).contains(&row) {
            Some(ClosedFold { start: 0, end: 2 })
        } else {
            None
        }
    };
    let mut fwd = Pos::new(0, 0);
    assert!(fwd_word_with_folds(
        &fold_lines,
        &mut fwd,
        1,
        false,
        false,
        Some(&fold_at)
    ));
    assert_eq!(fwd, Pos::new(3, 0));

    let mut bck = Pos::new(2, 5);
    assert!(!bck_word_with_folds(
        &fold_lines,
        &mut bck,
        1,
        false,
        false,
        Some(&fold_at)
    ));
    assert_eq!(bck, Pos::new(0, 0));

    let mut end = Pos::new(0, 0);
    assert!(end_word_with_folds(
        &fold_lines,
        &mut end,
        1,
        false,
        false,
        false,
        Some(&fold_at)
    ));
    assert_eq!(end, Pos::new(3, 4));
}

#[test]
fn vim_object_with_folds_and_combining_off_line_end() {
    let fold_lines = vec![
        "one two".to_owned(),
        "three four".to_owned(),
        "five six".to_owned(),
        "seven".to_owned(),
    ];
    let fold_at = |row: usize| {
        if (0..=2).contains(&row) {
            Some(ClosedFold { start: 0, end: 2 })
        } else {
            None
        }
    };
    let res = vim_object_with_folds(
        &fold_lines,
        'w',
        true,
        1,
        Pos::new(0, 0),
        None,
        Some(&fold_at),
    );
    assert!(res.ok);
    assert_eq!(res.start, Some(Pos::new(0, 0)));
    assert_eq!(res.cursor, Pos::new(2, 7));
}

#[test]
fn parser_v081_register_prefixes_engine_objects_tildeop_and_forces() {
    let grammar = Grammar::new();
    let normal = ParseContext::default();
    let visual = ParseContext {
        visual: true,
        ..normal
    };

    // Multiple register prefixes: last wins, counts multiply
    match parse_command(&parse_keys("\"a\"bp", "\\"), normal, &grammar) {
        Parsed::Done(cmd) => {
            assert_eq!(cmd.register, Some('b'));
            assert_eq!(cmd.count, None);
        }
        other => panic!("expected Done, got {other:?}"),
    }
    match parse_command(&parse_keys("2\"a3\"bdw", "\\"), normal, &grammar) {
        Parsed::Done(cmd) => {
            assert_eq!(cmd.register, Some('b'));
            assert_eq!(cmd.count, Some(6));
        }
        other => panic!("expected Done, got {other:?}"),
    }

    // enginetextobjects option gates engine-specific text objects in visual and operator-pending
    let no_engine_normal = ParseContext {
        engine_text_objects: false,
        ..normal
    };
    let no_engine_visual = ParseContext {
        visual: true,
        engine_text_objects: false,
        ..normal
    };
    assert_eq!(
        parse_command(&parse_keys("die", "\\"), no_engine_normal, &grammar),
        Parsed::Invalid
    );
    assert_eq!(
        parse_command(&parse_keys("ie", "\\"), no_engine_visual, &grammar),
        Parsed::Invalid
    );
    assert!(matches!(
        parse_command(&parse_keys("die", "\\"), normal, &grammar),
        Parsed::Done(_)
    ));
    assert!(matches!(
        parse_command(&parse_keys("diw", "\\"), no_engine_normal, &grammar),
        Parsed::Done(_)
    ));

    // tildeop turns ~ into operator g~
    let tildeop = ParseContext {
        tildeop: true,
        ..normal
    };
    assert_eq!(
        parse_command(&parse_keys("~", "\\"), tildeop, &grammar),
        Parsed::Pending
    );
    match parse_command(&parse_keys("~w", "\\"), tildeop, &grammar) {
        Parsed::Done(cmd) => assert_eq!(
            cmd.kind,
            CommandKind::Operator {
                op: OperatorId::ToggleCase,
                target: Target::Motion {
                    motion: MotionId::Simple(MotionName::W),
                    arg: None,
                    force: None,
                },
                surround: None,
            }
        ),
        other => panic!("expected Done, got {other:?}"),
    }

    // q_takes_no_register finishes q immediately
    let q_no_reg = ParseContext {
        q_takes_no_register: true,
        ..normal
    };
    assert!(matches!(
        parse_command(&parse_keys("q", "\\"), q_no_reg, &grammar),
        Parsed::Done(_)
    ));
    assert_eq!(
        parse_command(&parse_keys("q", "\\"), normal, &grammar),
        Parsed::Pending
    );

    // g0 and g^ have distinct MotionIds
    assert!(matches!(
        parse_command(&parse_keys("g0", "\\"), normal, &grammar),
        Parsed::Done(cmd) if cmd.kind == CommandKind::Motion { motion: MotionId::G0, arg: None }
    ));
    assert!(matches!(
        parse_command(&parse_keys("g^", "\\"), normal, &grammar),
        Parsed::Done(cmd) if cmd.kind == CommandKind::Motion { motion: MotionId::GCaret, arg: None }
    ));

    // Select-mode force modifiers and gv after operator
    match parse_command(&parse_keys("dghj", "\\"), normal, &grammar) {
        Parsed::Done(cmd) => assert_eq!(
            cmd.kind,
            CommandKind::Operator {
                op: OperatorId::Delete,
                target: Target::Motion {
                    motion: MotionId::Simple(MotionName::J),
                    arg: None,
                    force: Some(Force::Char),
                },
                surround: None,
            }
        ),
        other => panic!("expected Done, got {other:?}"),
    }
    match parse_command(&parse_keys("dgv", "\\"), normal, &grammar) {
        Parsed::Done(cmd) => assert_eq!(
            cmd.kind,
            CommandKind::Operator {
                op: OperatorId::Delete,
                target: Target::Motion {
                    motion: MotionId::Gv,
                    arg: None,
                    force: None,
                },
                surround: None,
            }
        ),
        other => panic!("expected Done, got {other:?}"),
    }
    assert_eq!(
        parse_command(&parse_keys("dZ", "\\"), normal, &grammar),
        Parsed::Invalid
    );
    assert!(matches!(
        parse_command(&parse_keys("]p", "\\"), visual, &grammar),
        Parsed::Done(_)
    ));

    // char_argument with control keys
    assert_eq!(
        char_argument(&parse_keys("<C-j>", "\\")[0]).as_deref(),
        Some("\n")
    );
    assert_eq!(
        char_argument(&parse_keys("<C-m>", "\\")[0]).as_deref(),
        Some("\n")
    );
    assert_eq!(
        char_argument(&parse_keys("<C-a>", "\\")[0]).as_deref(),
        Some("\x01")
    );
    assert_eq!(char_argument(&parse_keys("<C-c>", "\\")[0]), None);
    assert_eq!(char_argument(&parse_keys("<C-v>", "\\")[0]), None);
}

const ALL_KEYS: &[char] = &[
    'w', 'W', 's', 'p', '(', ')', 'b', '{', '}', 'B', '[', ']', '<', '>', '"', '\'', '\u{60}', 't',
    'i', 'I', 'e', 'l', 'a', 'n',
];

proptest! {
    #![proptest_config(ProptestConfig::with_cases(300))]

    #[test]
    fn prop_text_objects_always_ordered_and_in_bounds(
        lines in proptest::collection::vec(
            (0usize..=6, proptest::collection::vec(
                prop::sample::select(vec!['a', '1', '0', 'x', '-', '.', ',', ' ', '(', ')', '[', ']', '{', '}', '"', '\'', '<', '>', '/']),
                0..=10
            )).prop_map(|(ind, chs)| format!("{}{}", " ".repeat(ind), chs.into_iter().collect::<String>())),
            1..=8
        ),
        row_pick in 0usize..8,
        col_pick in 0usize..20,
        inner in any::<bool>(),
        count in 1usize..=3,
        key_pick in 0usize..ALL_KEYS.len(),
    ) {
        let row = row_pick % lines.len();
        let col = if lines[row].is_empty() { 0 } else { col_pick % char_len(&lines[row]) };
        let key = ALL_KEYS[key_pick];
        if let Some(r) = select_text_object(&lines, Pos::new(row, col), inner, key, count, None) {
            prop_assert!(r.start.row < lines.len() && r.end.row < lines.len());
            prop_assert!(r.start.col <= char_len(&lines[r.start.row]));
            prop_assert!(r.end.col <= char_len(&lines[r.end.row]));
            prop_assert!(r.start <= r.end);
            if r.linewise {
                prop_assert_eq!(r.start.col, 0);
                prop_assert_eq!(r.end.col, char_len(&lines[r.end.row]));
            }
        }
    }

    #[test]
    fn prop_inner_argument_and_number_contained_in_outer(
        lines in proptest::collection::vec(
            (0usize..=4, proptest::collection::vec(
                prop::sample::select(vec!['a', '1', '-', '.', ',', ' ', '(', ')', '[', ']', '"']),
                0..=12
            )).prop_map(|(ind, chs)| format!("{}{}", " ".repeat(ind), chs.into_iter().collect::<String>())),
            1..=6
        ),
        row_pick in 0usize..6,
        col_pick in 0usize..20,
        count in 1usize..=3,
        use_arg in any::<bool>(),
    ) {
        let row = row_pick % lines.len();
        let col = if lines[row].is_empty() { 0 } else { col_pick % char_len(&lines[row]) };
        let key = if use_arg { 'a' } else { 'n' };
        let inner = select_text_object(&lines, Pos::new(row, col), true, key, count, None);
        let outer = select_text_object(&lines, Pos::new(row, col), false, key, count, None);
        prop_assert_eq!(inner.is_none(), outer.is_none());
        if let (Some(i), Some(o)) = (inner, outer) {
            prop_assert!(o.start <= i.start && i.end <= o.end);
        }
    }
}
