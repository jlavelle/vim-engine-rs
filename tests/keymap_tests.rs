use vim_engine_rs::keymap::{
    Keymap, KeymapError, MapMode, MapModes, MappingListing, MappingOptions, RemapMark,
    canonical_key, common_prefix, format_map_keys, format_mapping_line, map_mode_chars,
    parse_map_modes,
};
use vim_engine_rs::keys::{Key, parse_keys};
use vim_engine_rs::mapcmd::{
    MapCommand, MapCommandKind, map_keys_from_text, parse_map_arguments, parse_map_command,
    vim_key_bytes,
};

fn keys(notation: &str) -> Vec<Key> {
    parse_keys(notation, "\\")
}

fn modes(spec: &str) -> MapModes {
    parse_map_modes(spec).unwrap()
}

fn lhs_in(map: &Keymap, spec: &str) -> Vec<String> {
    map.list(modes(spec), &[])
        .iter()
        .map(|mapping| format_map_keys(&mapping.lhs, true))
        .collect()
}

#[test]
fn a_mode_string_names_the_modes_of_a_map_command() {
    assert_eq!(modes(""), MapModes::NVO);
    assert_eq!(
        modes("v").iter().collect::<Vec<_>>(),
        [MapMode::Visual, MapMode::Select]
    );
    assert_eq!(
        modes("!").iter().collect::<Vec<_>>(),
        [MapMode::Insert, MapMode::Command]
    );
    assert_eq!(parse_map_modes("nq").unwrap_err().0, 'q');
}

#[test]
fn mapping_keys_again_takes_modes_from_the_old_mapping_and_the_latest_comes_first() {
    let mut map = Keymap::new();
    map.set(modes(""), &keys("x"), &keys("l"), MappingOptions::default())
        .unwrap();
    map.set(
        modes("n"),
        &keys("x"),
        &keys("h"),
        MappingOptions::default(),
    )
    .unwrap();
    let [latest, older] = map.mappings() else {
        panic!("expected two mappings, got {:?}", map.mappings());
    };
    assert_eq!((latest.modes, older.modes), (modes("n"), modes("xso")));
    assert_eq!(
        map.find(modes("x"), &keys("x")).map(|m| m.rhs.clone()),
        Some(keys("l"))
    );
    map.set(
        modes("xso"),
        &keys("x"),
        &keys("j"),
        MappingOptions::default(),
    )
    .unwrap();
    assert_eq!(map.mappings().len(), 2);
    assert_eq!(map.mappings()[1].rhs, keys("j"));
}

#[test]
fn mapping_the_same_keys_in_every_mode_of_two_mappings_leaves_one() {
    let mut map = Keymap::new();
    map.set(
        modes("n"),
        &keys("x"),
        &keys("a"),
        MappingOptions::default(),
    )
    .unwrap();
    map.set(
        modes("i"),
        &keys("x"),
        &keys("b"),
        MappingOptions::default(),
    )
    .unwrap();
    map.set(
        modes("ni"),
        &keys("x"),
        &keys("c"),
        MappingOptions::default(),
    )
    .unwrap();
    assert_eq!(map.mappings().len(), 1);
    assert_eq!(map.mappings()[0].modes, modes("ni"));
}

#[test]
fn remapping_a_literal_first_mapping_keeps_it_in_its_place_with_its_flag() {
    let mut map = Keymap::new();
    let literal = MappingOptions {
        literal_first: true,
        ..MappingOptions::default()
    };
    map.set(modes("n"), &keys("<C-o>"), &keys("a"), literal)
        .unwrap();
    map.set(
        modes("n"),
        &keys("b"),
        &keys("a"),
        MappingOptions::default(),
    )
    .unwrap();
    let again = map
        .set(
            modes("n"),
            &keys("<C-o>"),
            &keys("z"),
            MappingOptions::default(),
        )
        .unwrap();
    assert!(again.literal_first);
    assert_eq!(again.rhs, keys("z"));
    assert_eq!(lhs_in(&map, "n"), ["<C-O>", "b"]);
}

#[test]
fn keys_that_only_start_the_same_way_are_different_mappings() {
    let mut map = Keymap::new();
    map.set(
        modes("n"),
        &keys("xy"),
        &keys("a"),
        MappingOptions::default(),
    )
    .unwrap();
    map.set(
        modes("n"),
        &keys("x"),
        &keys("b"),
        MappingOptions::default(),
    )
    .unwrap();
    assert_eq!(map.mappings().len(), 2);
    assert_eq!(map.list(modes("n"), &keys("x")).len(), 2);
}

#[test]
fn unique_refuses_keys_that_are_mapped_in_one_of_the_modes() {
    let mut map = Keymap::new();
    map.set(
        modes("n"),
        &keys("x"),
        &keys("l"),
        MappingOptions::default(),
    )
    .unwrap();
    let unique = MappingOptions {
        unique: true,
        ..MappingOptions::default()
    };
    assert_eq!(
        map.set(modes("nx"), &keys("x"), &keys("h"), unique.clone())
            .unwrap_err(),
        KeymapError::MappingExists("x".to_owned())
    );
    assert!(map.set(modes("i"), &keys("x"), &keys("h"), unique).is_ok());
}

#[test]
fn terminals_cannot_tell_ctrl_i_from_tab() {
    assert_eq!(canonical_key("<C-i>"), "<Tab>");
    assert_eq!(common_prefix(&keys("<C-m>a"), &keys("<CR>b")), 1);
    let mut map = Keymap::new();
    map.set(
        modes("n"),
        &keys("<Tab>"),
        &keys("l"),
        MappingOptions::default(),
    )
    .unwrap();
    assert!(map.find(modes("n"), &keys("<C-i>")).is_some());
}

#[test]
fn unmapping_takes_modes_and_drops_a_mapping_with_none_left() {
    let mut map = Keymap::new();
    map.set(
        modes("nx"),
        &keys("x"),
        &keys("l"),
        MappingOptions::default(),
    )
    .unwrap();
    let before = map.version();
    assert!(map.delete(modes("n"), &keys("x"), false));
    assert!(map.version() > before);
    assert_eq!(map.mappings()[0].modes, modes("x"));
    assert!(!map.delete(modes("n"), &keys("x"), false));
    assert!(map.delete(modes("x"), &keys("x"), false));
    assert!(map.mappings().is_empty());
}

#[test]
fn unmapping_a_right_hand_side_finds_the_mappings_that_type_it_when_asked() {
    let mut map = Keymap::new();
    map.set(
        modes("n"),
        &keys("a"),
        &keys("xy"),
        MappingOptions::default(),
    )
    .unwrap();
    assert!(!map.delete(modes("n"), &keys("xy"), false));
    assert!(map.delete(modes("n"), &keys("xy"), true));
    assert!(map.mappings().is_empty());
}

#[test]
fn clearing_modes_empties_the_mappings_that_only_had_them() {
    let mut map = Keymap::new();
    map.set(
        modes("n"),
        &keys("x"),
        &keys("l"),
        MappingOptions::default(),
    )
    .unwrap();
    map.set(
        modes("nx"),
        &keys("y"),
        &keys("h"),
        MappingOptions::default(),
    )
    .unwrap();
    map.clear(modes("n"));
    assert_eq!(lhs_in(&map, ""), ["y"]);
    assert!(!map.covers(modes("n")));
    assert!(map.covers(modes("x")));
}

#[test]
fn a_listing_follows_vims_lists_by_first_byte_and_puts_insert_mappings_after_normal_ones() {
    let mut map = Keymap::new();
    for (spec, lhs) in [
        ("i", "a"),
        ("n", "z"),
        ("n", "b"),
        ("n", "<Esc>x"),
        ("i", "<Tab>"),
    ] {
        map.set(
            modes(spec),
            &keys(lhs),
            &keys("q"),
            MappingOptions::default(),
        )
        .unwrap();
    }
    assert_eq!(lhs_in(&map, "n"), ["<Esc>x", "b", "z"]);
    assert_eq!(lhs_in(&map, "i"), ["<Tab>", "a"]);
    assert_eq!(lhs_in(&map, "ni"), ["<Esc>x", "b", "z", "<Tab>", "a"]);
}

#[test]
fn modes_are_abbreviated_as_map_lists_them() {
    let abbreviated = |spec| map_mode_chars(modes(spec));
    assert_eq!(abbreviated(""), " ");
    assert_eq!(abbreviated("!"), "!");
    assert_eq!(abbreviated("i"), "i");
    assert_eq!(abbreviated("v"), "v");
    assert_eq!(abbreviated("nxt"), "ntx");
    assert_eq!(abbreviated("so"), "os");
    assert_eq!(abbreviated("l"), "l");
}

#[test]
fn keys_are_shown_the_way_map_shows_them() {
    assert_eq!(
        format_map_keys(&keys("<Space>a<Space>"), true),
        "<Space>a<Space>"
    );
    assert_eq!(format_map_keys(&keys("a<Space>b"), false), "a b");
    assert_eq!(
        format_map_keys(&keys("<Space>b<Space>"), false),
        "<Space>b<Space>"
    );
    assert_eq!(
        format_map_keys(&keys("<C-j><C-i><C-m><C-@>"), false),
        "<NL><Tab><CR><Nul>"
    );
    assert_eq!(format_map_keys(&keys("<C-j><C-w>"), true), "<C-J><C-W>");
    assert_eq!(format_map_keys(&[Key::new("\x7f")], true), "^?");
    assert_eq!(format_map_keys(&[], false), "<Nop>");
    assert_eq!(format_map_keys(&[], true), "");
}

#[test]
fn a_listing_line_pads_the_keys_to_twelve_columns_and_marks_buffer_and_remap() {
    let mut map = Keymap::new();
    let mapping = map
        .set(
            modes("n"),
            &keys("x"),
            &keys("$"),
            MappingOptions::default(),
        )
        .unwrap()
        .clone();
    let line = |lhs: &str, remap, buffer| {
        format_mapping_line(&MappingListing {
            modes: "n".to_owned(),
            lhs: lhs.to_owned(),
            rhs: "$".to_owned(),
            remap,
            buffer,
            desc: None,
            mapping: mapping.clone(),
        })
    };
    assert_eq!(line("x", RemapMark::NoRemap, true), "n  x           *@$");
    assert_eq!(
        line("abcdefghijklm", RemapMark::Script, false),
        "n  abcdefghijklm & $"
    );
}

fn command(text: &str) -> MapCommand {
    parse_map_command(text).unwrap().unwrap()
}

#[test]
fn map_commands_are_recognised_by_their_vim_abbreviations() {
    let kinds = |text| {
        let parsed = command(text);
        (parsed.kind, parsed.modes)
    };
    assert_eq!(kinds("nn x y"), (MapCommandKind::Noremap, modes("n")));
    assert_eq!(kinds("no x y"), (MapCommandKind::Noremap, modes("")));
    assert_eq!(kinds(":nm x y"), (MapCommandKind::Map, modes("n")));
    assert_eq!(kinds("ino x y"), (MapCommandKind::Noremap, modes("i")));
    assert_eq!(kinds("unm x"), (MapCommandKind::Unmap, modes("")));
    assert_eq!(kinds("mapc"), (MapCommandKind::Mapclear, modes("")));
    assert_eq!(kinds("map! x y"), (MapCommandKind::Map, modes("!")));
    assert_eq!(kinds("vm x y"), (MapCommandKind::Map, modes("v")));
    for text in ["ma x y", "nmapx y", "set nu", "", "5"] {
        assert_eq!(parse_map_command(text), Ok(None), "{text}");
    }
}

#[test]
fn map_commands_refuse_ranges_and_bangs_where_vim_does() {
    assert_eq!(
        parse_map_command("1,2nmap x y").unwrap_err().0,
        "E481: No range allowed"
    );
    assert_eq!(
        parse_map_command("nmap! x y").unwrap_err().0,
        "E477: No ! allowed"
    );
    assert!(parse_map_command("1,2set x").unwrap().is_none());
}

#[test]
fn the_argument_ends_at_a_bar_unless_a_backslash_or_ctrl_v_escapes_it() {
    let parsed = command("nnoremap x l | nnoremap y h");
    assert_eq!(
        (parsed.arg.as_str(), parsed.next.as_deref()),
        ("x l ", Some(" nnoremap y h"))
    );
    assert_eq!(command("nnoremap z f\\|").arg, "z f|");
    assert_eq!(command("nnoremap z f\x16|g").arg, "z f\x16|g");
    assert_eq!(command("nnoremap z f\x16|g").next, None);
}

#[test]
fn mapclear_lets_a_quote_start_a_comment_and_other_commands_do_not() {
    let clear = command("mapclear <buffer> \"all");
    assert_eq!((clear.arg.as_str(), clear.next), ("<buffer>", None));
    assert_eq!(command("nmap x \"y").arg, "x \"y");
}

#[test]
fn map_arguments_split_into_flags_keys_and_right_hand_side() {
    let parsed = parse_map_arguments(
        "<buffer> <nowait><silent> <unique> <special> abc  d e",
        false,
    );
    assert!(parsed.buffer && parsed.nowait && parsed.silent && parsed.unique);
    assert!(!parsed.script && !parsed.expr);
    assert_eq!((parsed.lhs.as_str(), parsed.rhs.as_str()), ("abc", "d e"));
    let escaped = parse_map_arguments("a\x16 b c", false);
    assert_eq!(
        (escaped.lhs.as_str(), escaped.rhs.as_str()),
        ("a\x16 b", "c")
    );
    let unmap = parse_map_arguments("<buffer> a b", true);
    assert_eq!((unmap.lhs.as_str(), unmap.rhs.as_str()), ("a b", ""));
}

#[test]
fn keys_of_a_map_argument_read_notation_ctrl_v_and_nop_as_vim_does() {
    let read = |text, rhs| map_keys_from_text(text, "\\", rhs).unwrap();
    assert_eq!(read("<Space>f", false), keys("<Space>f"));
    assert_eq!(read("a\x16\x1bb", false), keys("a<Esc>b"));
    assert_eq!(read("a\x16<Esc>", false), keys("a<lt>Esc>"));
    assert_eq!(read("<Nop>", true), Vec::<Key>::new());
    assert_eq!(read("a<Nop>", true).len(), 6);
    assert_eq!(read("a<Nop>", false), keys("a"));
    assert_eq!(read("\x01", false), keys("<C-a>"));
    assert_eq!(
        map_keys_from_text("<SID>x", "\\", false).unwrap_err().0,
        "E81: Using <SID> not in a script context"
    );
}

#[test]
fn vims_key_bytes_count_each_key_the_way_it_stores_it() {
    assert_eq!(vim_key_bytes(&keys("aé")), 3);
    assert_eq!(vim_key_bytes(&keys("<Esc><CR><Tab><C-a><C-]>")), 5);
    assert_eq!(vim_key_bytes(&keys("<M-a><S-Tab>")), 12);
    assert_eq!(vim_key_bytes(&keys("<Up>")), 3);
}
