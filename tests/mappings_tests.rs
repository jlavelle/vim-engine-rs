mod common;

use std::cell::RefCell;
use std::rc::Rc;

use common::{editor, keys};
use vim_engine_rs::engine::{ActionOptions, MapOptions, Mode, WhichKey, WhichKeyEntry};
use vim_engine_rs::keys::parse_keys;
use vim_engine_rs::pos::Pos;

fn mapped(
    text: &str,
    modes: &str,
    lhs: &str,
) -> (vim_engine_rs::engine::VimEngine, Rc<RefCell<Vec<String>>>) {
    let mut e = editor(text);
    let fired = Rc::new(RefCell::new(Vec::new()));
    let f = Rc::clone(&fired);
    let name = lhs.to_owned();
    let plug = format!("<Plug>({lhs})");
    e.define_action(
        &plug,
        move |_, _| {
            f.borrow_mut().push(name.clone());
            Ok(())
        },
        &ActionOptions {
            normal: true,
            visual: true,
            ..Default::default()
        },
    );
    e.map(modes, lhs, &plug, &MapOptions::default()).unwrap();
    (e, fired)
}

#[test]
fn normal_mode_argument_keys_skip_mappings() {
    let (mut e, fired) = mapped("a\nb\nc", "n", "a");
    e.create_fold(0, 2).unwrap();
    keys(&mut e, "za");
    assert!(fired.borrow().is_empty());
    assert!(!e.has_closed_folds());
    keys(&mut e, "za");
    assert!(e.has_closed_folds());

    let (mut e, fired) = mapped("one\ntwo", "n", "i");
    keys(&mut e, "Ax<Esc>0gi");
    assert!(fired.borrow().is_empty());
    assert_eq!(e.core.mode, Mode::Insert);

    let (mut f, fired) = mapped("one\ntwo", "n", "J");
    keys(&mut f, "gJ");
    assert!(fired.borrow().is_empty());
    assert_eq!(f.core.text(), "onetwo");

    let (mut e, fired) = mapped("f(a, (b), c)", "n", ")");
    keys(&mut e, "3l])");
    assert!(fired.borrow().is_empty());
    assert_eq!(e.core.cursor().col, 11);

    let (mut f, fired) = mapped("f(a, (b), c)", "n", "(");
    keys(&mut f, "$h[(");
    assert!(fired.borrow().is_empty());
    assert_eq!(f.core.cursor().col, 1);

    let (mut e, fired) = mapped("one\ntwo three", "n", "a");
    keys(&mut e, "jwmagg'a");
    assert!(fired.borrow().is_empty());
    assert_eq!(e.core.cursor(), Pos::new(1, 0));
    keys(&mut e, "gg\u{60}a");
    assert!(fired.borrow().is_empty());
    assert_eq!(e.core.cursor(), Pos::new(1, 4));

    for (seq, col) in [("fa", 4), ("ta", 3), ("$Fa", 4), ("$Ta", 5)] {
        let (mut e, fired) = mapped("xyz a b", "n", "a");
        keys(&mut e, seq);
        assert!(fired.borrow().is_empty(), "seq={seq}");
        assert_eq!(e.core.cursor().col, col, "seq={seq}");
    }

    let (mut e, fired) = mapped("abc", "n", "a");
    keys(&mut e, "ma");
    assert_eq!(e.get_mark('a').map(|(_, p)| p), Some(Pos::new(0, 0)));
    keys(&mut e, "rq");
    assert_eq!(e.core.text(), "qbc");
    let (mut r, _) = mapped("abc", "n", "x");
    keys(&mut r, "lrx");
    assert_eq!(r.core.text(), "axc");
    keys(&mut e, "\"ayl$\"ap");
    assert_eq!(e.core.text(), "qbcq");
    keys(&mut e, "qa~q");
    assert_eq!(e.read_register('a').map(|v| v.text), Some("~".to_owned()));
    keys(&mut e, "0@a");
    assert!(fired.borrow().is_empty());
    assert_eq!(e.core.text(), "QbcQ");
}

#[test]
fn visual_and_operator_pending_and_replay_and_which_key() {
    let (mut e, fired) = mapped("one two three", "x", "w");
    keys(&mut e, "wviwd");
    assert!(fired.borrow().is_empty());
    assert_eq!(e.core.text(), "one  three");

    let (mut f, fired) = mapped("one (two) three", "x", "(");
    keys(&mut f, "fwva(d");
    assert!(fired.borrow().is_empty());
    assert_eq!(f.core.text(), "one  three");

    let (mut e, fired) = mapped("xyz a b", "x", "a");
    keys(&mut e, "vfard");
    assert!(fired.borrow().is_empty());
    assert_eq!(e.core.text(), "ddddd b");

    let noremap = MapOptions {
        noremap: true,
        ..Default::default()
    };
    let mut e = editor("one two");
    e.map("o", "w", "e", &noremap).unwrap();
    keys(&mut e, "dw");
    assert_eq!(e.core.text(), " two");

    let mut e = editor("one two three");
    e.map("o", "w", "<Esc>", &noremap).unwrap();
    keys(&mut e, "wdiw");
    assert_eq!(e.core.text(), "one  three");

    let mut f = editor("one two three");
    f.map("o", "w", "<Esc>", &noremap).unwrap();
    keys(&mut f, "wdaw");
    assert_eq!(f.core.text(), "one three");

    for (seq, expected) in [
        ("dfa", " b"),
        ("dta", "a b"),
        ("$dFa", "xyz b"),
        ("$dTa", "xyz ab"),
    ] {
        let mut e = editor("xyz a b");
        e.map("o", "a", "<Esc>", &noremap).unwrap();
        keys(&mut e, seq);
        assert_eq!(e.core.text(), expected, "seq={seq}");
    }

    let mut e = editor("one\ntwo\nthree");
    e.map("o", "a", "<Esc>", &noremap).unwrap();
    keys(&mut e, "jjmaggd'a");
    assert_eq!(e.core.text(), "");

    let mut f = editor("one two");
    f.map("o", "a", "<Esc>", &noremap).unwrap();
    keys(&mut f, "wma0d\u{60}a");
    assert_eq!(f.core.text(), "two");

    let mut e = editor("one two");
    e.map("o", "w", "e", &noremap).unwrap();
    e.map("o", ")", "<Esc>", &noremap).unwrap();
    keys(&mut e, "ysw)");
    assert_eq!(e.core.text(), "(one) two");

    // Replay
    let mut e = editor("xa ya za");
    e.map("o", "a", "<Esc>", &noremap).unwrap();
    e.map("n", "a", "<Esc>", &noremap).unwrap();
    keys(&mut e, "dfa.");
    assert_eq!(e.core.text(), " za");

    let mut e = editor("xa\nya\nza");
    e.map("o", "a", "<Esc>", &noremap).unwrap();
    e.map("n", "a", "<Esc>", &noremap).unwrap();
    keys(&mut e, "qqdfajq2@q");
    assert_eq!(e.core.text(), "\n\n");

    // which_key
    let mut e = editor("a");
    e.map(
        "n",
        "<Space>oi",
        "<Cmd>inbox<CR>",
        &MapOptions {
            desc: Some("Open the inbox".to_owned()),
            ..Default::default()
        },
    )
    .unwrap();
    e.map(
        "n",
        "<Space>os",
        "<Cmd>sessions<CR>",
        &MapOptions::default(),
    )
    .unwrap();
    e.map(
        "n",
        "<Space>y",
        "<Cmd>yes<CR>",
        &MapOptions {
            desc: Some("Allow".to_owned()),
            ..Default::default()
        },
    )
    .unwrap();
    e.map("n", "<Space>mm", "<Cmd>model<CR>", &MapOptions::default())
        .unwrap();
    e.name_group("n", "<Space>o", "open").unwrap();
    e.feed(" ");
    assert_eq!(
        e.which_key(),
        Some(WhichKey {
            prefix: vec!["<Space>".to_owned()],
            entries: vec![
                WhichKeyEntry {
                    key: "m".to_owned(),
                    label: "1 mapping".to_owned(),
                    group: true
                },
                WhichKeyEntry {
                    key: "o".to_owned(),
                    label: "open".to_owned(),
                    group: true
                },
                WhichKeyEntry {
                    key: "y".to_owned(),
                    label: "Allow".to_owned(),
                    group: false
                },
            ],
        })
    );
    e.feed("o");
    assert_eq!(
        e.which_key(),
        Some(WhichKey {
            prefix: vec!["<Space>".to_owned(), "o".to_owned()],
            entries: vec![
                WhichKeyEntry {
                    key: "i".to_owned(),
                    label: "Open the inbox".to_owned(),
                    group: false
                },
                WhichKeyEntry {
                    key: "s".to_owned(),
                    label: ":sessions".to_owned(),
                    group: false
                },
            ],
        })
    );

    let mut e = editor("a");
    e.map(
        "n",
        "gg",
        "<Cmd>top<CR>",
        &MapOptions {
            desc: Some("Top of the transcript".to_owned()),
            ..Default::default()
        },
    )
    .unwrap();
    e.feed("g");
    let wk = e.which_key().unwrap();
    assert_eq!(
        wk.entries
            .iter()
            .filter(|x| x.key == "g")
            .cloned()
            .collect::<Vec<_>>(),
        vec![WhichKeyEntry {
            key: "g".to_owned(),
            label: "Top of the transcript".to_owned(),
            group: false
        }]
    );
    assert!(wk.entries.iter().any(|x| x.key == "e"));
}

fn typed(e: &mut vim_engine_rs::engine::VimEngine, notation: &str) {
    for key in parse_keys(notation, " ") {
        e.feed(key);
    }
}

fn reserved(text: &str) -> vim_engine_rs::engine::VimEngine {
    let mut e = editor(text);
    e.core.options.set("timeout", false);
    let noremap = MapOptions {
        noremap: true,
        ..Default::default()
    };
    e.map("nxo", "<Space>x", "rA", &noremap).unwrap();
    e.map("nxo", "<Space>oi", "rB", &noremap).unwrap();
    e.reserve_prefix("nxo", "<Space>").unwrap();
    e
}

fn message(e: &vim_engine_rs::engine::VimEngine) -> Option<(String, bool)> {
    e.core.message.as_ref().map(|m| (m.text.clone(), m.error))
}

#[test]
fn a_reserved_prefix_drops_a_key_no_mapping_continues_and_names_the_keys_typed() {
    let mut e = reserved("abc");
    typed(&mut e, " d");
    assert!(!e.core.waiting_for_mapping());
    assert!(e.which_key().is_none());
    assert_eq!(e.pending_display(), "");
    assert_eq!(
        message(&e),
        Some(("<Space>d is undefined".to_owned(), true))
    );
    typed(&mut e, "x");
    assert_eq!(e.core.text(), "bc");

    let mut e = reserved("abc");
    typed(&mut e, " oq");
    assert_eq!(
        message(&e).map(|m| m.0),
        Some("<Space>oq is undefined".to_owned())
    );
}

#[test]
fn a_reserved_prefix_abandons_the_count_and_operator_typed_before_it() {
    let mut e = reserved("abc");
    typed(&mut e, "2 d");
    typed(&mut e, "x");
    assert_eq!(e.core.text(), "bc");
    typed(&mut e, "d d");
    assert_eq!(e.core.text(), "bc");
    assert_eq!(e.core.mode, Mode::Normal);
    assert_eq!(e.pending_display(), "");
}

#[test]
fn mappings_under_a_reserved_prefix_still_run() {
    let mut e = reserved("abc");
    typed(&mut e, " oi");
    assert_eq!(e.core.text(), "Bbc");
}

#[test]
fn escape_drops_a_reserved_prefix_and_a_group_under_it_without_a_message() {
    let mut e = reserved("abc");
    typed(&mut e, " <Esc>");
    assert_eq!(message(&e), None);
    typed(&mut e, " o<Esc>");
    assert_eq!(message(&e), None);
    typed(&mut e, "x");
    assert_eq!(e.core.text(), "bc");
}

#[test]
fn backspace_goes_up_a_group_and_then_drops_the_reserved_prefix() {
    let mut e = reserved("abc");
    typed(&mut e, " o<BS>");
    assert!(e.core.waiting_for_mapping());
    assert_eq!(
        e.which_key().map(|w| w.prefix),
        Some(vec!["<Space>".to_owned()])
    );
    typed(&mut e, "<BS>");
    assert!(!e.core.waiting_for_mapping());
    assert_eq!(message(&e), None);
    typed(&mut e, "x");
    assert_eq!(e.core.text(), "bc");
}

#[test]
fn a_reserved_prefix_keeps_the_visual_selection_and_runs_no_operator_on_it() {
    let mut e = reserved("abc");
    typed(&mut e, "v d");
    assert_eq!(e.core.text(), "abc");
    assert!(e.core.visual.is_some());
}

#[test]
fn unmap_takes_a_mapping_away_and_says_whether_there_was_one() {
    let (mut e, fired) = mapped("one\ntwo", "n", "x");
    keys(&mut e, "x");
    assert_eq!(*fired.borrow(), ["x"]);
    assert!(e.unmap("n", "x", false).unwrap());
    assert!(!e.unmap("n", "x", false).unwrap());
    keys(&mut e, "x");
    assert_eq!(*fired.borrow(), ["x"]);
    assert_eq!(e.core.lines(), ["ne", "two"]);
}

#[test]
fn a_buffer_mapping_wins_over_a_global_one_and_is_listed_first() {
    let mut e = editor("abc");
    e.map("n", "q", "rG", &MapOptions::default()).unwrap();
    e.map(
        "n",
        "q",
        "rL",
        &MapOptions {
            buffer: true,
            ..Default::default()
        },
    )
    .unwrap();
    keys(&mut e, "q");
    assert_eq!(e.core.text(), "Lbc");
    let listed = e.list_mappings("n", Some("q"), false).unwrap();
    assert_eq!(
        listed
            .iter()
            .map(|l| (l.buffer, l.rhs.as_str()))
            .collect::<Vec<_>>(),
        [(true, "rL"), (false, "rG")]
    );
    assert_eq!(e.list_mappings("n", Some("q"), true).unwrap().len(), 1);
}

#[test]
fn engines_given_one_global_keymap_share_its_mappings() {
    let shared = Rc::new(RefCell::new(vim_engine_rs::keymap::Keymap::new()));
    let mut first = vim_engine_rs::engine::VimEngine::new(vim_engine_rs::engine::EngineConfig {
        text: "abc".to_owned(),
        keymap: Some(Rc::clone(&shared)),
        ..Default::default()
    });
    let mut second = vim_engine_rs::engine::VimEngine::new(vim_engine_rs::engine::EngineConfig {
        text: "abc".to_owned(),
        keymap: Some(shared),
        ..Default::default()
    });
    first.map("n", "q", "rZ", &MapOptions::default()).unwrap();
    keys(&mut second, "q");
    assert_eq!(second.core.text(), "Zbc");
}

#[test]
fn the_map_commands_map_list_and_unmap_through_the_command_line() {
    let mut e = editor("abc");
    keys(&mut e, ":nnoremap <silent> q rZ<CR>");
    keys(&mut e, "q");
    assert_eq!(e.core.text(), "Zbc");
    keys(&mut e, ":nmap q<CR>");
    assert_eq!(message(&e), Some(("n  q           * rZ".to_owned(), false)));
    keys(&mut e, ":nunmap q<CR>");
    keys(&mut e, ":nunmap q<CR>");
    assert_eq!(message(&e), Some(("E31: No such mapping".to_owned(), true)));
}

#[test]
fn a_host_function_expression_mapping_gives_its_keys_each_time_it_expands() {
    let mut e = editor("one\ntwo\nthree\nfour\nfive");
    e.map(
        "n",
        "dd",
        "",
        &MapOptions {
            noremap: true,
            expr: Some("x".to_owned()),
            ..Default::default()
        },
    )
    .unwrap();
    keys(&mut e, "2dd");
    assert_eq!(e.core.lines().len(), 5);
}
