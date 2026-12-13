use vim_engine_rs::motions::{FindKind, find_in_line};

#[test]
fn repeating_till_steps_over_the_character_beside_the_cursor_so_it_makes_progress() {
    assert_eq!(
        find_in_line("a-b-c", 0, "-", FindKind::T, 1, false),
        Some(0)
    );
    assert_eq!(find_in_line("a-b-c", 0, "-", FindKind::T, 1, true), Some(2));
}

#[test]
fn a_count_finds_that_many_occurrences_and_fails_when_the_line_has_fewer() {
    assert_eq!(
        find_in_line("a-b-c", 0, "-", FindKind::F, 2, false),
        Some(3)
    );
    assert_eq!(find_in_line("a-b-c", 0, "-", FindKind::F, 3, false), None);
    assert_eq!(
        find_in_line("a-b-c", 4, "-", FindKind::BigF, 2, false),
        Some(1)
    );
}
