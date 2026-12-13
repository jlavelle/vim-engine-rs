mod common;

use proptest::prelude::*;
use vim_engine_rs::regex::{PatternOptions, VimRegex, compile_vim_pattern};
use vim_engine_rs::searchit::{SearchBuffer, SearchFlags, SearchPos, searchit};
use vim_engine_rs::searchutil::{dec, find_identifier, find_identifier_with, inc};

fn compile(pattern: &str) -> VimRegex {
    compile_vim_pattern(pattern, PatternOptions::default()).unwrap()
}

fn lines_of(texts: &[&str]) -> Vec<String> {
    texts.iter().map(|text| (*text).to_owned()).collect()
}

fn search_from(
    lines: &[String],
    pattern: &str,
    start: (usize, usize),
    flags: SearchFlags,
) -> Option<(usize, usize)> {
    let buffer = SearchBuffer::new(lines);
    let mut pos = SearchPos {
        lnum: start.0,
        col: start.1,
    };
    searchit(
        &buffer,
        &compile(pattern),
        &mut pos,
        None,
        1,
        1,
        flags,
        false,
    )?;
    Some((pos.lnum, pos.col))
}

const PATTERNS: &[&str] = &["ab", "a", r"bb\+", r"a\nb", "^$", r"b\@<=a", "ba$", "aaa"];

proptest! {
    #[test]
    fn a_buffer_that_remembers_its_scans_finds_what_a_fresh_one_finds(
        lines in prop::collection::vec("[ab ]{0,6}", 1..60),
        pattern in proptest::sample::select(PATTERNS),
        walks in prop::collection::vec((0usize..60, 0usize..60, any::<bool>(), 0usize..3), 0..6),
    ) {
        let regex = compile(pattern);
        let buffer = SearchBuffer::new(&lines);
        for (from, steps, backward, col) in walks {
            let mut lnum = from % lines.len() + 1;
            for step in 0..=steps {
                if lnum < 1 || lnum > lines.len() {
                    break;
                }
                let fresh = SearchBuffer::new(&lines).exec_at(&compile(pattern), lnum, 0, false);
                prop_assert_eq!(buffer.exec_at(&regex, lnum, 0, backward), fresh);
                if fresh.is_some() && step % 3 == 0 {
                    prop_assert_eq!(
                        buffer.exec_at(&regex, lnum, col, false),
                        SearchBuffer::new(&lines).exec_at(&compile(pattern), lnum, col, false)
                    );
                }
                if backward {
                    lnum -= 1;
                    if lnum == 0 {
                        break;
                    }
                } else {
                    lnum += 1;
                }
            }
        }
    }

    #[test]
    fn searches_of_a_long_buffer_with_few_matches_land_where_they_do_without_remembered_scans(
        count in 100usize..400,
        marked in prop::collection::vec(0usize..399, 0..4),
        searches in prop::collection::vec((0usize..399, 0usize..5, any::<bool>(), 1usize..4), 0..8),
        wrapscan in any::<bool>(),
    ) {
        let lines: Vec<String> = (0..count)
            .map(|row| if marked.contains(&row) { "a ab b" } else { "b a" }.to_owned())
            .collect();
        let regex = compile("ab");
        let buffer = SearchBuffer::new(&lines);
        for (lnum, col, backward, repeat) in searches {
            let run = |onto: &SearchBuffer, regex: &VimRegex| {
                let mut pos = SearchPos { lnum: lnum % lines.len() + 1, col };
                let dir = if backward { -1 } else { 1 };
                let found = searchit(onto, regex, &mut pos, None, dir, repeat, SearchFlags::default(), wrapscan);
                (found, pos)
            };
            prop_assert_eq!(
                run(&buffer, &regex),
                run(&SearchBuffer::new(&lines), &compile("ab"))
            );
        }
    }
}

#[test]
fn an_end_offset_search_matches_the_newline_of_an_empty_last_line() {
    let lines = lines_of(&["ab", ""]);
    let flags = SearchFlags {
        end: true,
        ..SearchFlags::default()
    };
    assert_eq!(search_from(&lines, r"\n", (2, 0), flags), Some((2, 0)));
}

#[test]
fn a_match_that_starts_after_zs_is_found_after_the_greedy_prefix() {
    let lines = lines_of(&["abc def"]);
    assert_eq!(
        search_from(&lines, r"\w*\zs\w", (1, 0), SearchFlags::default()),
        Some((1, 2))
    );
}

#[test]
fn a_composing_character_is_stepped_over_with_its_base() {
    let lines = lines_of(&["xa\u{301}b"]);
    assert_eq!(
        search_from(&lines, ".", (1, 1), SearchFlags::default()),
        Some((1, 3))
    );
}

#[test]
fn the_end_of_a_match_lands_on_the_start_of_a_composing_character() {
    let lines = lines_of(&["xa\u{301}b"]);
    let flags = SearchFlags {
        end: true,
        ..SearchFlags::default()
    };
    assert_eq!(search_from(&lines, "xa.", (1, 0), flags), Some((1, 1)));
}

#[test]
fn stepping_over_a_composing_character_moves_by_its_whole_cluster() {
    let buffer = SearchBuffer::new(&lines_of(&["a\u{301}b"]));
    let mut pos = SearchPos { lnum: 1, col: 0 };
    assert_eq!(inc(&buffer, &mut pos), 0);
    assert_eq!(pos, SearchPos { lnum: 1, col: 2 });
    assert_eq!(dec(&buffer, &mut pos), 0);
    assert_eq!(pos, SearchPos { lnum: 1, col: 0 });
}

#[test]
fn an_identifier_search_can_skip_identifiers_and_take_the_non_blank_text() {
    assert_eq!(find_identifier("a.b c", 1, true), Some((2, "b".to_owned())));
    assert_eq!(
        find_identifier_with("a.b c", 1, true, false),
        Some((0, "a.b".to_owned()))
    );
}

#[test]
fn star_on_a_cjk_word_does_not_match_inside_a_longer_run_of_the_same_class() {
    let mut e = common::editor("你好 你好你好 你好");
    common::keys(&mut e, "*");
    assert_eq!(e.core.cursor(), vim_engine_rs::pos::Pos::new(0, 8));
}
