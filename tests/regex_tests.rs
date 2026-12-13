use std::collections::BTreeMap;

use proptest::prelude::*;
use vim_engine_rs::regex::{
    EditorPositions, PatternContext, PatternOptions, PatternPosition, RegexMatch, VimRegex,
    VisualArea, compile_vim_pattern, compile_vim_pattern_ecma, compile_vim_pattern_with,
    expand_replacement, next_char_index, pattern_matches_newline, resolve_tilde, split_delimited,
};

const CASE_SENSITIVE: PatternOptions = PatternOptions {
    ignorecase: false,
    smartcase: false,
};
const SMARTCASE: PatternOptions = PatternOptions {
    ignorecase: true,
    smartcase: true,
};
const IGNORECASE: PatternOptions = PatternOptions {
    ignorecase: true,
    smartcase: false,
};

fn compile(pattern: &str, options: PatternOptions) -> VimRegex {
    compile_vim_pattern(pattern, options).unwrap()
}

fn all_matches(regex: &VimRegex, text: &str) -> Vec<RegexMatch> {
    let mut found = Vec::new();
    let mut from = 0;
    while let Some(m) = regex.captures_at(text, from) {
        from = if m.range.is_empty() {
            next_char_index(text, m.range.end)
        } else {
            m.range.end
        };
        found.push(m);
    }
    found
}

fn matches(pattern: &str, text: &str, options: PatternOptions) -> Vec<String> {
    all_matches(&compile(pattern, options), text)
        .into_iter()
        .map(|m| text[m.range].to_owned())
        .collect()
}

fn indices_with(regex: &VimRegex, text: &str) -> Vec<usize> {
    all_matches(regex, text)
        .into_iter()
        .map(|m| text[..m.range.start].chars().count())
        .collect()
}

fn match_indices(pattern: &str, text: &str) -> Vec<usize> {
    indices_with(&compile(pattern, CASE_SENSITIVE), text)
}

fn error_for(pattern: &str) -> String {
    compile_vim_pattern(pattern, CASE_SENSITIVE)
        .expect_err("the pattern is rejected")
        .to_string()
}

fn substitute(pattern: &str, template: &str, text: &str) -> String {
    let regex = compile(pattern, CASE_SENSITIVE);
    let mut out = String::new();
    let mut copied = 0;
    for m in all_matches(&regex, text) {
        out.push_str(&text[copied..m.range.start]);
        out.push_str(&expand_replacement(template, text, &m));
        copied = m.range.end;
    }
    out.push_str(&text[copied..]);
    out
}

fn strings(items: &[&str]) -> Vec<String> {
    items.iter().map(|item| (*item).to_owned()).collect()
}

#[test]
fn magic_mode_specials_and_multis() {
    assert_eq!(
        matches("f(x)|y+z?{2}", "f(x)|y+z?{2} fxy", CASE_SENSITIVE),
        ["f(x)|y+z?{2}"]
    );
    assert_eq!(
        matches(r"\(ab\|cd\)\+x\=", "ababx cd abcdy", CASE_SENSITIVE),
        ["ababx", "cd", "abcd"]
    );
    assert_eq!(matches(r"a.*b", "axbxb", CASE_SENSITIVE), ["axbxb"]);
    assert_eq!(matches(r"a.\{-}b", "axbxb", CASE_SENSITIVE), ["axb"]);
    assert_eq!(matches(r"a.\{-1,}b", "abxb", CASE_SENSITIVE), ["abxb"]);
    assert_eq!(matches(r"x\{2}", "xxxxx", CASE_SENSITIVE), ["xx", "xx"]);
    assert_eq!(matches(r"x\{,2}y", "xxxy", CASE_SENSITIVE), ["xxy"]);
    assert_eq!(matches(r"x\{3,1\}", "xxxx", CASE_SENSITIVE), ["xxx", "x"]);
}

#[test]
fn capture_groups_feed_backreferences() {
    assert_eq!(
        matches(r"\%(a\|b\)\(c\)\1", "acc bcd bcc", CASE_SENSITIVE),
        ["acc", "bcc"]
    );
    assert_eq!(
        matches(r"\(\w\+\) \1", "the the cat cat dog", CASE_SENSITIVE),
        ["the the", "cat cat"]
    );
    assert_eq!(matches(r"\(a\)\10", "aa0 aa1", CASE_SENSITIVE), ["aa0"]);
}

#[test]
fn anchors_are_literal_away_from_the_pattern_edges() {
    assert_eq!(matches("a^b$c", "a^b$c", CASE_SENSITIVE), ["a^b$c"]);
    assert_eq!(matches("x$y", "x\ny x$y", CASE_SENSITIVE), ["x$y"]);
    assert_eq!(match_indices("^foo$", "foo bar\nfoo\nxfoo"), [8]);
    assert_eq!(matches(r"\(^a\|b$\)", "ab\nba", CASE_SENSITIVE), ["a", "b"]);
    assert_eq!(matches(r"a\n^b", "a\nb", CASE_SENSITIVE), ["a\nb"]);
    assert_eq!(matches(r"x$\|y", "xa\nx\ny", CASE_SENSITIVE), ["x", "y"]);
    assert_eq!(matches("a$", "a\rb", CASE_SENSITIVE), Vec::<String>::new());
}

#[test]
fn star_is_literal_at_the_start_and_after_a_caret() {
    assert_eq!(matches("*ptr", "char *ptr", CASE_SENSITIVE), ["*ptr"]);
    assert_eq!(matches("^*x", "*x\nx", CASE_SENSITIVE), ["*x"]);
}

#[test]
fn backslashed_specials_are_literal() {
    assert_eq!(
        matches(r"\.\*\[\]\/\\\~", "x.*[]/\\~", CASE_SENSITIVE),
        [".*[]/\\~"]
    );
}

#[test]
fn tilde_matches_the_last_substitute_string() {
    let context = PatternContext {
        previous_replacement: Some(".*".to_owned()),
        ..PatternContext::default()
    };
    let regex = compile_vim_pattern_with("a~", CASE_SENSITIVE, &context).unwrap();
    let found: Vec<&str> = ["ab a.* a.b"]
        .iter()
        .flat_map(|text| {
            all_matches(&regex, text)
                .into_iter()
                .map(|m| &text[m.range])
                .collect::<Vec<_>>()
        })
        .collect();
    assert_eq!(found, ["a.*"]);
    assert_eq!(matches(r"\V~", "a~b", CASE_SENSITIVE), ["~"]);
    assert_eq!(
        error_for("~"),
        "E33: No previous substitute regular expression"
    );
}

#[test]
fn a_multi_may_follow_an_item_that_matches_no_text() {
    assert_eq!(matches(r"\<\{2}a", "ba ab", CASE_SENSITIVE), ["a"]);
    assert_eq!(match_indices(r"^\@!", "ab"), [1, 2]);
    assert_eq!(
        matches(r"\%[ab]\{2,}", "abab", CASE_SENSITIVE),
        ["abab", ""]
    );
    assert_eq!(matches(r"^\+a", "ab", CASE_SENSITIVE), ["a"]);
    assert!(compile_vim_pattern(r"a\>\=", CASE_SENSITIVE).is_ok());
}

#[test]
fn atomic_group_and_optional_sequence() {
    assert_eq!(matches(r"\(a*\)\@>b", "aab", CASE_SENSITIVE), ["aab"]);
    assert_eq!(
        matches(r"\(a*\)\@>a", "aaa", CASE_SENSITIVE),
        Vec::<String>::new()
    );
    assert_eq!(
        matches(r"r\%[[eo]ad]", "r re rea read road", CASE_SENSITIVE),
        ["r", "re", "rea", "read", "road"]
    );
    assert_eq!(matches(r"x\%[\(a\)b]\1", "xaba", CASE_SENSITIVE), ["xaba"]);
}

#[test]
fn dot_and_negated_classes_stay_in_the_line_but_underscore_forms_cross_it() {
    assert_eq!(matches("a.*", "ab\ncd", CASE_SENSITIVE), ["ab"]);
    assert_eq!(matches(r"\S\+", "ab\ncd", CASE_SENSITIVE), ["ab", "cd"]);
    assert_eq!(matches(r"a\_.*d", "ab\ncd", CASE_SENSITIVE), ["ab\ncd"]);
    assert_eq!(matches(r"b\_s\+c", "b \n  c", CASE_SENSITIVE), ["b \n  c"]);
    assert_eq!(matches(r"\I\i*", "9abc1", CASE_SENSITIVE), ["abc1"]);
}

#[test]
fn classes_follow_the_tables_beyond_ascii() {
    assert_eq!(matches(r"\i\+", "aµ×", CASE_SENSITIVE), ["aµ×"]);
    assert_eq!(matches(r"\k\+", "aé\u{3000}b", CASE_SENSITIVE), ["aé", "b"]);
    assert_eq!(
        matches(r"\f\+", "a\u{a0}\u{100} b", CASE_SENSITIVE),
        ["a\u{a0}\u{100}", "b"]
    );
    assert_eq!(matches(r"\p", "\u{a0}", CASE_SENSITIVE), ["\u{a0}"]);
    assert_eq!(
        matches(r"\p", "\u{200b}", CASE_SENSITIVE),
        Vec::<String>::new()
    );
    assert_eq!(matches(r"\f", "a中", CASE_SENSITIVE), ["a", "中"]);
    assert_eq!(matches(r"\k", "a\u{2000}b", CASE_SENSITIVE), ["a", "b"]);
}

#[test]
fn characters_outside_the_basic_plane_match_whole() {
    assert_eq!(matches(".", "😀", CASE_SENSITIVE), ["😀"]);
    assert_eq!(matches(r"[^a]\{2}", "😀😀", CASE_SENSITIVE), ["😀😀"]);
    assert_eq!(matches("[😀]", "x😀", CASE_SENSITIVE), ["😀"]);
    assert_eq!(matches("[^a]", "😀", CASE_SENSITIVE), ["😀"]);
}

#[test]
fn word_boundaries_follow_the_word_classes() {
    assert_eq!(match_indices(r"\<is\>", "this is island is"), [5, 15]);
    assert_eq!(match_indices(r"\<a", "éa a"), [3]);
    assert_eq!(matches(r"a\>", "aé a", CASE_SENSITIVE), ["a"]);
    assert_eq!(match_indices(r"\<中", "a中"), [1]);
}

#[test]
fn control_and_numeric_character_items() {
    assert_eq!(
        matches(r"\t\e\n", "x\t\x1b\ny", CASE_SENSITIVE),
        ["\t\x1b\n"]
    );
    assert_eq!(matches(r"\%d65\%x42", "xAB", CASE_SENSITIVE), ["AB"]);
}

#[test]
fn collections() {
    assert_eq!(matches(r"[^x]\+", "ab\ncd", CASE_SENSITIVE), ["ab", "cd"]);
    assert_eq!(matches(r"\_[^x]\+", "ab\ncd", CASE_SENSITIVE), ["ab\ncd"]);
    assert_eq!(matches("[]a]\\+", "x]a]x", CASE_SENSITIVE), ["]a]"]);
    assert_eq!(matches(r"[a\-z]\+", "b-az", CASE_SENSITIVE), ["-az"]);
    assert_eq!(matches(r"[\]\\]\+", "a]\\b", CASE_SENSITIVE), ["]\\"]);
    assert_eq!(matches("a[b", "a[b ab", CASE_SENSITIVE), ["a[b"]);
    assert_eq!(matches(r"\_[a", "x[a", CASE_SENSITIVE), ["[a"]);
    assert_eq!(error_for("[z-a]"), "E944: Reverse range in character class");
}

#[test]
fn posix_classes_and_equivalence_classes() {
    assert_eq!(
        matches("[[:upper:]][[:digit:]]\\+", "a1 B23 c4", CASE_SENSITIVE),
        ["B23"]
    );
    assert_eq!(
        matches("[^[:alpha:][:space:]]\\+", "ab 12;\ncd", CASE_SENSITIVE),
        ["12;"]
    );
    assert_eq!(matches("[[:punct:]]\\+", "a.,!b", CASE_SENSITIVE), [".,!"]);
    assert_eq!(
        matches("[[:lower:]]\\+", "aéßÿµ B", CASE_SENSITIVE),
        ["aéßÿµ"]
    );
    assert_eq!(matches(r"\c[[:upper:]]", "aÀ", CASE_SENSITIVE), ["À"]);
    assert_eq!(matches("[[:lower:]]", "aB", IGNORECASE), ["a"]);
    assert_eq!(matches("[[:cntrl:]]", "a\nb\x01", CASE_SENSITIVE), ["\x01"]);
    assert_eq!(matches("[[:print:]]", "é", CASE_SENSITIVE), ["é"]);
    assert_eq!(
        matches("[[=a=]]\\+", "xaàáâãäåy", CASE_SENSITIVE),
        ["aàáâãäå"]
    );
}

#[test]
fn magic_level_switches() {
    assert_eq!(
        matches(r"\v<(foo|bar)+>", "foobar xfoo bar", CASE_SENSITIVE),
        ["foobar", "bar"]
    );
    assert_eq!(matches(r"\vab=c", "ac abc", CASE_SENSITIVE), ["ac", "abc"]);
    assert_eq!(matches(r"\v(\$)@<=\d+", "a1 $2", CASE_SENSITIVE), ["2"]);
    assert_eq!(
        matches(r"\v(a)\m(b)\1", "a(b)a ab", CASE_SENSITIVE),
        ["a(b)a"]
    );
    assert_eq!(
        matches(r"\Ma.b*", "axb a.b* a.bb", CASE_SENSITIVE),
        ["a.b*"]
    );
    assert_eq!(matches(r"\Ma\.b\*", "axbbb", CASE_SENSITIVE), ["axbbb"]);
    assert_eq!(
        matches(r"\Va.*[b]$", "a.*[b]$ axb", CASE_SENSITIVE),
        ["a.*[b]$"]
    );
    assert_eq!(matches(r"\V\^a\.\*", "abc\nx", CASE_SENSITIVE), ["abc"]);
}

#[test]
fn zs_and_ze_move_the_ends_of_the_match() {
    assert_eq!(matches(r"foo\zsbar", "bar foobar", CASE_SENSITIVE), ["bar"]);
    assert_eq!(match_indices(r"foo\zsbar", "bar foobar"), [7]);
    assert_eq!(match_indices(r"foo\zebar", "foo foobar"), [4]);
    assert_eq!(matches(r"a\zsb\zec", "abc abd", CASE_SENSITIVE), ["b"]);
    assert_eq!(
        matches(r"x\zsa\|b\zey", "a xa b by", CASE_SENSITIVE),
        ["a", "b"]
    );
}

#[test]
fn zs_after_a_prefix_of_any_length_starts_where_the_prefix_ends() {
    assert_eq!(matches(r"\w*\zs\w", "abc", CASE_SENSITIVE), ["c"]);
    assert_eq!(matches(r".*\zsfoo", "xxfoo", CASE_SENSITIVE), ["foo"]);
    assert_eq!(match_indices(r"a\=\zsa", "aa"), [1]);
}

#[test]
fn zs_and_ze_work_inside_groups_and_the_last_one_passed_counts() {
    assert_eq!(matches(r"\(a\zsb\)", "ab", CASE_SENSITIVE), ["b"]);
    assert_eq!(matches(r"\(a\zs\)*b", "aab", CASE_SENSITIVE), ["b"]);
    assert_eq!(matches(r"a\zeb\zec", "abc", CASE_SENSITIVE), ["ab"]);
    assert_eq!(matches(r"\(a\ze\)b", "abc", CASE_SENSITIVE), ["a"]);
}

#[test]
fn zs_and_ze_in_a_lookahead_or_a_leading_branch_are_ignored() {
    assert_eq!(matches(r"a\zs\@=b", "ab", CASE_SENSITIVE), ["ab"]);
    assert_eq!(matches(r"a\zsb\&ab", "ab", CASE_SENSITIVE), ["ab"]);
}

#[test]
fn a_match_remembers_where_it_began_before_zs() {
    let regex = compile(r"foo\zsbar", CASE_SENSITIVE);
    let found = regex.captures_at("xfoobar", 0).unwrap();
    assert_eq!((found.origin, found.range), (1, 4..7));
}

#[test]
fn lookaround_applies_to_the_preceding_group() {
    assert_eq!(
        matches(r"foo\(bar\)\@=", "foobar foobaz", CASE_SENSITIVE),
        ["foo"]
    );
    assert_eq!(match_indices(r"foo\(bar\)\@!", "foobar foobaz"), [7]);
    assert_eq!(matches(r"\(\$\)\@<=\d\+", "1 $23", CASE_SENSITIVE), ["23"]);
    assert_eq!(match_indices(r"\(\$\)\@<!\<\d\+", "$1 2"), [3]);
}

#[test]
fn lookbehind_with_a_byte_limit_looks_back_no_more_than_n_bytes() {
    assert_eq!(
        matches(r"\(ab\)\@1<=c", "abc", CASE_SENSITIVE),
        Vec::<String>::new()
    );
    assert_eq!(matches(r"\(ab\)\@2<=c", "abc", CASE_SENSITIVE), ["c"]);
    assert_eq!(matches(r"\(ab\)\@1<!c", "abc", CASE_SENSITIVE), ["c"]);
    assert_eq!(
        matches(r"\(aé\)\@2<=c", "aéc", CASE_SENSITIVE),
        Vec::<String>::new()
    );
    assert_eq!(matches(r"\(aé\)\@3<=c", "aéc", CASE_SENSITIVE), ["c"]);
    assert_eq!(
        matches(r"\(中文\)\@3<=c", "中文c", CASE_SENSITIVE),
        Vec::<String>::new()
    );
    assert_eq!(matches(r"\(中文\)\@4<=c", "中文c", CASE_SENSITIVE), ["c"]);
}

#[test]
fn lookbehind_reaches_back_no_further_than_the_line_above() {
    assert_eq!(matches(r"\(a\n\)\@<=b", "a\nb", CASE_SENSITIVE), ["b"]);
    assert_eq!(
        matches(r"\(a\n\n\)\@<=b", "a\n\nb", CASE_SENSITIVE),
        Vec::<String>::new()
    );
}

#[test]
fn column_items_count_bytes_and_screen_cells_before_the_position() {
    assert_eq!(match_indices(r"\%3c", "éab"), [1]);
    assert_eq!(match_indices(r"\%10v", "\tab"), [2]);
    assert_eq!(match_indices(r"\%3v", "中ab"), [1]);
    assert_eq!(match_indices(r"\%>9v\w", "\ta\tb"), [3]);
}

fn at(line: usize, column: usize) -> PatternPosition {
    PatternPosition {
        line,
        column,
        byte_column: column,
        virtual_column: column,
    }
}

#[test]
fn editor_positions_compare_and_never_match_without_them() {
    let editor = EditorPositions {
        cursor: at(2, 1),
        marks: BTreeMap::from([('a', at(1, 2))]),
        visual: Some(VisualArea::Char {
            start: at(1, 1),
            end: at(2, 0),
        }),
    };
    let context = PatternContext {
        editor: Some(editor),
        ..PatternContext::default()
    };
    let indices = |pattern: &str| {
        let regex = compile_vim_pattern_with(pattern, CASE_SENSITIVE, &context).unwrap();
        indices_with(&regex, "abc\nabc")
    };
    assert_eq!(indices(r"\%#."), [5]);
    assert_eq!(indices(r"\%'a."), [2]);
    assert_eq!(indices(r"\%<'a."), [0, 1]);
    assert_eq!(indices(r"\%'b."), Vec::<usize>::new());
    assert_eq!(indices(r"\%.l."), [4, 5, 6]);
    assert_eq!(indices(r"\%V."), [1, 2, 4]);
    assert_eq!(match_indices(r"\%#", "ab"), Vec::<usize>::new());
}

#[test]
fn buffer_end_matches_before_a_final_newline_the_text_may_have() {
    assert_eq!(match_indices(r"\%$", "ab\ncd"), [5]);
    let context = PatternContext {
        final_newline: true,
        ..PatternContext::default()
    };
    let end = compile_vim_pattern_with(r"\%$", CASE_SENSITIVE, &context).unwrap();
    assert_eq!(indices_with(&end, "ab\ncd\n"), [5]);
    let newline_end = compile_vim_pattern_with(r"\n\%$", CASE_SENSITIVE, &context).unwrap();
    assert!(all_matches(&newline_end, "ab\ncd\n").is_empty());
}

#[test]
fn and_requires_every_branch_to_match_at_one_position_and_returns_the_last() {
    assert_eq!(
        matches(r".*bar\&foo", "foobar foo", CASE_SENSITIVE),
        ["foo"]
    );
}

#[test]
fn case_overrides_in_the_pattern_beat_the_options() {
    assert_eq!(matches(r"foo\c", "FOO", CASE_SENSITIVE), ["FOO"]);
    assert_eq!(matches(r"\Cfoo", "FOO foo", SMARTCASE), ["foo"]);
    assert_eq!(matches(r"Foo\c", "foo", SMARTCASE), ["foo"]);
}

#[test]
fn smartcase_ignores_case_unless_an_uppercase_letter_is_typed() {
    assert_eq!(matches("foo", "FOO", SMARTCASE), ["FOO"]);
    assert_eq!(matches("Foo", "FOO Foo", SMARTCASE), ["Foo"]);
    assert_eq!(matches(r"\S\W\Sa", "x yA", SMARTCASE), ["x yA"]);
    assert_eq!(matches(r"x\S", "XA", SMARTCASE), ["XA"]);
    assert_eq!(matches("[A-Z]x", "ax", SMARTCASE), Vec::<String>::new());
    assert_eq!(matches("Foo", "fOO", IGNORECASE), ["fOO"]);
}

#[test]
fn unbalanced_groups_are_reported() {
    assert_eq!(error_for(r"\(a"), r"E54: Unmatched \(");
    assert_eq!(error_for(r"\v(a"), "E54: Unmatched (");
    assert_eq!(error_for(r"\%(a"), r"E53: Unmatched \%(");
    assert_eq!(error_for(r"a\)"), r"E55: Unmatched \)");
}

#[test]
fn multis_with_nothing_or_another_multi_before_them_are_reported() {
    let nested = "E871: (NFA regexp) Can't have a multi follow a multi";
    assert_eq!(error_for(r"a*\+"), nested);
    assert_eq!(error_for(r"a\+*"), nested);
    assert_eq!(error_for(r"\+"), "E866: (NFA regexp) Misplaced +");
    assert_eq!(error_for(r"a\c*"), "E866: (NFA regexp) Misplaced *");
    assert_eq!(error_for(r"a\zs*"), r"E888: (NFA regexp) cannot repeat \zs");
    assert_eq!(error_for(r"a\{x}"), r"E554: Syntax error in \{...}");
}

#[test]
fn back_references_need_a_closed_group_unless_a_lookbehind_follows() {
    let illegal = "E65: Illegal back reference";
    assert_eq!(error_for(r"\(a\)\2"), illegal);
    assert_eq!(error_for(r"\(\1\)"), illegal);
    assert_eq!(error_for(r"\1\(a\)"), illegal);
    assert_eq!(
        matches(r"\2\@<!", "aa", CASE_SENSITIVE),
        Vec::<String>::new()
    );
}

#[test]
fn more_than_nine_groups_and_odd_operators_are_reported() {
    assert_eq!(
        error_for(&r"\(\)".repeat(10)),
        "E872: (NFA regexp) Too many '('"
    );
    assert_eq!(
        error_for(r"\vuser@host"),
        r"E869: (NFA regexp) Unknown operator '\@h"
    );
    assert_eq!(error_for(r"\z(a\)"), r"E66: \z( not allowed here");
}

#[test]
fn newline_detection_covers_n_and_underscore_forms_only() {
    for pattern in [r"a\nb", r"\_s", r"\v\_.+", r"[\n]", r"\V\_[a]"] {
        assert!(pattern_matches_newline(pattern), "{pattern}");
    }
    for pattern in [r"[^x]\+", r"\S\s", r"a\\n", r"\vn_"] {
        assert!(!pattern_matches_newline(pattern), "{pattern}");
    }
}

#[test]
fn replacement_expands_the_match_groups_and_case_changes() {
    assert_eq!(
        substitute(r"\(a\)\(x\)\=b", r"[&|\0|\1|\2]", "ab"),
        "[ab|ab|a|]"
    );
    assert_eq!(substitute("b", r"\&\\", "abc"), "a&\\c");
    assert_eq!(substitute(r"\w\+", r"\u&", "hello world"), "Hello World");
    assert_eq!(substitute(r"\(\w\)\(\w*\)", r"\l\1\2", "ABC"), "aBC");
    assert_eq!(
        substitute(r"\(\w\+\) \(\w\+\)", r"\U\1\E \2", "foo bar"),
        "FOO bar"
    );
    assert_eq!(substitute(r"\w\+", r"\u\L&", "hELLO"), "Hello");
    assert_eq!(substitute(",", r"\r", "a,b"), "a\nb");
    assert_eq!(substitute(",", r"\n", "a,b"), "a\nb");
    assert_eq!(substitute(",", "\r", "a,b"), "a\nb");
}

#[test]
fn resolved_tilde_keeps_an_escaped_tilde_literal() {
    let resolved = resolve_tilde(r"<~\~>", r"\u&");
    assert_eq!(resolved, r"<\u&\~>");
    assert_eq!(substitute("x", &resolved, "x"), "<X~>");
}

#[test]
fn split_delimited_keeps_escaped_delimiters_for_the_parsers_downstream() {
    let (parts, rest) = split_delimited(r"foo\/bar/baz/g", '/', 2);
    assert_eq!(parts, [r"foo\/bar", "baz"]);
    assert_eq!(rest, "g");
    assert_eq!(matches(&parts[0], "foo/bar", CASE_SENSITIVE), ["foo/bar"]);
    let (parts, _) = split_delimited(r"a\+b+X+", '+', 2);
    assert_eq!(parts, [r"a\+b", "X"]);
    assert_eq!(matches(&parts[0], "aaab a+b", CASE_SENSITIVE), ["aaab"]);
    let (parts, _) = split_delimited(r"why\?? ", '?', 2);
    assert_eq!(parts, ["why?", " "]);
    assert_eq!(matches(&parts[0], "why? whyy", CASE_SENSITIVE), ["why?"]);
}

#[test]
fn split_delimited_trailing_fields_are_optional_and_max_parts_leaves_the_rest() {
    let empty = String::new;
    assert_eq!(
        split_delimited("pat/rep", '/', 2),
        (strings(&["pat", "rep"]), empty())
    );
    assert_eq!(
        split_delimited("pat/", '/', 2),
        (strings(&["pat", ""]), empty())
    );
    assert_eq!(split_delimited("pat", '/', 2), (strings(&["pat"]), empty()));
    assert_eq!(
        split_delimited("foo/s/a/b/", '/', 1),
        (strings(&["foo"]), "s/a/b/".to_owned())
    );
}

#[test]
fn a_delimiter_inside_a_collection_belongs_to_the_collection() {
    let split = |text: &str, delimiter: char| split_delimited(text, delimiter, 2);
    let none = String::new;
    assert_eq!(split("[/]/e", '/'), (strings(&["[/]", "e"]), none()));
    assert_eq!(
        split("a[^]/]b/x/", '/'),
        (strings(&["a[^]/]b", "x"]), none())
    );
    assert_eq!(
        split("[[:alpha:]/]/", '/'),
        (strings(&["[[:alpha:]/]", ""]), none())
    );
    assert_eq!(split("[?]?", '?'), (strings(&["[?]", ""]), none()));
    assert_eq!(split(r"\V[/]/", '/'), (strings(&[r"\V[", "]"]), none()));
    assert_eq!(split(r"\V\[/]/", '/'), (strings(&[r"\V\[/]", ""]), none()));
    assert_eq!(split("[/", '/'), (strings(&["[/"]), none()));
    assert_eq!(split(r"\M[/x/", '/'), (strings(&[r"\M[", "x"]), none()));
    assert_eq!(
        split(r"\V\m[/]/x/", '/'),
        (strings(&[r"\V\m[/]", "x"]), none())
    );
    assert_eq!(
        split("p/[/]/", '/'),
        (strings(&["p", "["]), "]/".to_owned())
    );
}

#[test]
fn simple_patterns_run_on_the_linear_backend_and_others_do_not() {
    assert!(compile(r"\(ab\|cd\)\+x", CASE_SENSITIVE).uses_linear_backend());
    assert!(compile(r"\<word\>", CASE_SENSITIVE).uses_linear_backend());
    assert!(!compile(r"a\zsb", CASE_SENSITIVE).uses_linear_backend());
    assert!(!compile(r"\(a\)\1", CASE_SENSITIVE).uses_linear_backend());
}

const ATOMS: &[&str] = &[
    "a",
    "b",
    "é",
    ".",
    r"\w",
    r"\s",
    r"\S",
    r"\u",
    r"\l",
    "[ab]",
    "[^a]",
    r"[[:upper:]]",
    r"\_s",
    r"\k",
    r"\<",
    r"\>",
    r"\n",
    "^",
    "$",
    r"\(a\|b\)",
    r"\%(ab\)",
    r"\%d97",
    r"\%[ab]",
    r"\_[^a]",
    "中",
];
const MULTIS: &[&str] = &[
    "", "", "", r"*", r"\+", r"\=", r"\{1,2}", r"\{-1,}", r"\{2}",
];
const TEXT_CHARS: &[char] = &['a', 'b', 'A', 'B', 'é', ' ', '\n', '\t', '中', '😀'];

fn pattern_strategy() -> impl Strategy<Value = String> {
    let piece = (0..ATOMS.len(), 0..MULTIS.len()).prop_map(|(atom, multi)| {
        let atom = ATOMS[atom];
        let anchored = matches!(atom, "^" | "$" | r"\<" | r"\>");
        let multi = if anchored { "" } else { MULTIS[multi] };
        format!("{atom}{multi}")
    });
    proptest::collection::vec(piece, 1..5).prop_map(|pieces| pieces.concat())
}

fn text_strategy() -> impl Strategy<Value = String> {
    proptest::collection::vec(proptest::sample::select(TEXT_CHARS), 0..14)
        .prop_map(|chars| chars.into_iter().collect())
}

fn summary(regex: &VimRegex, text: &str) -> Vec<String> {
    all_matches(regex, text)
        .into_iter()
        .map(|m| format!("{:?} {:?}", m.range, m.groups))
        .collect()
}

proptest! {
    #[test]
    fn the_linear_and_the_ecmascript_backends_find_the_same_matches(
        pattern in pattern_strategy(),
        text in text_strategy(),
        ignorecase in any::<bool>(),
    ) {
        let options = PatternOptions { ignorecase, smartcase: false };
        let context = PatternContext::default();
        let (Ok(auto), Ok(ecma)) = (
            compile_vim_pattern_with(&pattern, options, &context),
            compile_vim_pattern_ecma(&pattern, options, &context),
        ) else {
            return Ok(());
        };
        prop_assert_eq!(summary(&auto, &text), summary(&ecma, &text), "{:?}", pattern);
    }
}

const NOISE: &[&str] = &[
    "\\", "%", "[", "]", "(", ")", "|", "&", "@", "<", ">", "=", "!", "{", "}", "-", ",", "_", "^",
    "$", "*", "+", "?", ".", "~", "z", "s", "e", "v", "V", "m", "M", "c", "C", "d", "x", "u", "U",
    "o", "l", "k", "#", "'", "0", "1", "2", "3", "9", "a", "b", "n", ":", "é", "中",
];

proptest! {
    #[test]
    fn compiling_and_matching_never_panic(
        pieces in proptest::collection::vec(proptest::sample::select(NOISE), 0..14),
        text in text_strategy(),
    ) {
        let pattern = pieces.concat();
        if let Ok(regex) = compile_vim_pattern(&pattern, CASE_SENSITIVE) {
            let _ = all_matches(&regex, &text);
        }
    }
}

#[test]
fn a_hint_that_matches_the_text_does_not_change_the_result() {
    let regex = compile(r"\<b", CASE_SENSITIVE);
    for text in ["a b", "é b", "éb b"] {
        assert_eq!(
            regex.find_at_hinted(text, 0, text.is_ascii()),
            regex.find_at(text, 0),
            "{text:?}"
        );
    }
    assert_eq!(regex.find_at_hinted("éb b", 0, false), Some(4..5));
}
