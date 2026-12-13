use proptest::prelude::*;
use vim_engine_rs::keys::{
    Key, KeyInput, NopNotation, display_keys, format_keys, key_from_input, keys_to_text,
    parse_keys, parse_keys_with, text_to_keys,
};

fn input(name: &str, ctrl: bool, meta: bool, shift: bool) -> KeyInput {
    KeyInput {
        name: name.to_owned(),
        sequence: String::new(),
        ctrl,
        meta,
        shift,
    }
}

fn keys_of(notation: &str) -> Vec<String> {
    parse_keys(notation, "\\")
        .iter()
        .map(ToString::to_string)
        .collect()
}

#[test]
fn enter_with_a_modifier_names_the_modifier_as_a_kitty_keyboard_reports_it() {
    let named = |ctrl, meta, shift| key_from_input(&input("return", ctrl, meta, shift));
    assert_eq!(named(false, false, false), Some(Key::new("<CR>")));
    assert_eq!(named(true, false, false), Some(Key::new("<C-CR>")));
    assert_eq!(named(false, true, false), Some(Key::new("<M-CR>")));
    assert_eq!(named(false, false, true), Some(Key::new("<S-CR>")));
}

#[test]
fn alt_names_a_special_key_but_leaves_escape_alone() {
    assert_eq!(
        key_from_input(&input("left", false, true, false)),
        Some(Key::new("<M-Left>"))
    );
    assert_eq!(
        key_from_input(&input("escape", false, true, false)),
        Some(Key::new("<Esc>"))
    );
}

#[test]
fn char_key_names_give_the_character_in_decimal_hexadecimal_or_octal() {
    assert_eq!(keys_of("<char-65><Char-0x42><char-0103>"), ["A", "B", "C"]);
    assert_eq!(keys_of("<char-27>"), ["<Esc>"]);
    for notation in [
        "<char-0>",
        "<char-0x110000>",
        "<char-+5>",
        "<char-089>",
        "<char->",
    ] {
        assert_eq!(keys_of(notation).concat(), notation, "{notation}");
    }
}

#[test]
fn localleader_is_a_backslash_whatever_the_leader() {
    assert_eq!(
        parse_keys("<leader><localleader>", " ")
            .iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>(),
        [" ", "\\"]
    );
}

#[test]
fn nop_is_nothing_or_stays_five_characters_in_the_middle_of_a_right_hand_side() {
    assert_eq!(keys_of("a<Nop>b"), ["a", "b"]);
    let literal: Vec<String> = parse_keys_with("a<Nop>b", "\\", NopNotation::Literal)
        .iter()
        .map(ToString::to_string)
        .collect();
    assert_eq!(literal.concat(), "a<Nop>b");
    assert_eq!(literal.len(), 7);
}

#[test]
fn keys_display_and_format_the_way_the_pending_indicator_and_listings_show_them() {
    let keys = parse_keys("<C-r><Esc> <lt>a", "\\");
    assert_eq!(display_keys(&keys), "^R^[ <a");
    assert_eq!(format_keys(&keys), "<C-r><Esc><Space><lt>a");
}

fn key_strategy() -> impl Strategy<Value = Key> {
    prop::sample::select(vec![
        "a",
        "Z",
        " ",
        "<",
        "é",
        "<Esc>",
        "<CR>",
        "<BS>",
        "<Tab>",
        "<C-a>",
        "<C-z>",
        "<C-]>",
        "<C-\\>",
        "<C-^>",
        "<C-@>",
        "<C-_>",
        "<Up>",
        "<S-Tab>",
        "<C-Space>",
        "<F1>",
        "<F12>",
        "<S-Down>",
        "<Cmd>",
    ])
    .prop_map(Key::new)
}

proptest! {
    #[test]
    fn register_text_decodes_to_the_keys_it_was_made_from(
        keys in prop::collection::vec(key_strategy(), 0..12)
    ) {
        prop_assert_eq!(text_to_keys(&keys_to_text(&keys)), keys);
    }
}
