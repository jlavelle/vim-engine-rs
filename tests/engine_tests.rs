mod common;

use common::{editor, editor_with, keys, text_after};
use vim_engine_rs::doc::Doc;
use vim_engine_rs::engine::{
    EngineConfig, EngineCore, GlobalMark, Host, MapOptions, Mode, VimEngine, VimResult,
};
use vim_engine_rs::guicursor::{CursorMode, CursorShape};
use vim_engine_rs::keys::parse_keys;
use vim_engine_rs::options::OptionValue;
use vim_engine_rs::pos::Pos;

const COMMANDS: &[&str] = &["nohlsearch", "set", "substitute", "upper", "echo"];

#[derive(Default)]
struct RecordingHost {
    ran: Vec<String>,
}

impl Host for RecordingHost {
    fn run_command_line(&mut self, core: &mut EngineCore, text: &str) -> VimResult {
        self.ran.push(text.to_owned());
        if text != "upper" {
            return Ok(());
        }
        let row = core.cursor().row;
        if let Some(col) = core.lines()[row].find('b') {
            core.buffer_mut()
                .doc
                .replace(Pos::new(row, col), Pos::new(row, col + 1), "B");
            core.buffer_mut().changedtick += 1;
        }
        core.set_cursor(Pos::new(row, 0));
        Ok(())
    }

    fn complete_command_line(&mut self, _core: &EngineCore, text: &str) -> (usize, Vec<String>) {
        let items = COMMANDS
            .iter()
            .filter(|name| name.starts_with(text))
            .map(|&s| s.to_owned())
            .collect();
        (0, items)
    }
}

fn hosted(text: &str) -> VimEngine<RecordingHost> {
    let mut e = VimEngine::with_host(EngineConfig::with_text(text), RecordingHost::default());
    e.set_size(80, 10);
    e
}

#[test]
fn grammar_registers_motions_brackets_operators() {
    let mut e = editor("a b c d e f g h");
    keys(&mut e, "2d3w");
    assert_eq!(e.core.text(), "g h");

    let mut e = editor("abc");
    keys(&mut e, "2d<Esc>x");
    assert_eq!(e.core.text(), "bc");

    let mut e = editor("one\ntwo\nthree word");
    keys(&mut e, "yyjddddx");
    assert_eq!(e.read_register('0').map(|r| r.text), Some("one".to_owned()));
    assert_eq!(
        e.read_register('1').map(|r| r.text),
        Some("three word".to_owned())
    );
    assert_eq!(e.read_register('2').map(|r| r.text), Some("two".to_owned()));
    assert_eq!(e.read_register('-').map(|r| r.text), Some("o".to_owned()));

    let mut e = editor("x\ny");
    keys(&mut e, "\"ayyj\"Ayy\"_ddP");
    assert_eq!(e.core.text(), "x\ny\nx");

    let mut e = editor("ab\nline");
    keys(&mut e, "xp");
    assert_eq!(e.core.text(), "ba\nline");
    keys(&mut e, "jyykP");
    assert_eq!(e.core.text(), "line\nba\nline");
    assert_eq!(e.core.cursor(), Pos::new(0, 0));

    // Motions & operators
    let mut e = editor("a.b.c.d");
    keys(&mut e, "t.;");
    assert_eq!(e.core.cursor().col, 2);
    keys(&mut e, ",");
    assert_eq!(e.core.cursor().col, 2);
    keys(&mut e, "$F.,");
    assert_eq!(e.core.cursor().col, 5);

    let mut e = editor("one two\nthree\n\nfour");
    keys(&mut e, "wd}");
    assert_eq!(e.core.text(), "one \n\nfour");
    keys(&mut e, "0d}");
    assert_eq!(e.core.text(), "\nfour");

    let mut e = editor("one two\n  three");
    keys(&mut e, "wdw");
    assert_eq!(e.core.text(), "one \n  three");

    let mut e = editor("abc def");
    keys(&mut e, "cwX<Esc>");
    assert_eq!(e.core.text(), "X def");
    let mut f = editor("ab cd");
    keys(&mut f, "lcwZ<Esc>");
    assert_eq!(f.core.text(), "aZ cd");

    let mut e = editor("abcdef\nab\nabcdef");
    keys(&mut e, "4ljj");
    assert_eq!(e.core.cursor(), Pos::new(2, 4));
    keys(&mut e, "gg$jj");
    assert_eq!(e.core.cursor(), Pos::new(2, 5));

    let mut e = editor("a\nb\nc");
    keys(&mut e, "qqA!<Esc>jq10@q");
    assert_eq!(e.core.text(), "a!\nb!\nc!");

    let mut e = editor("f(a, g(b, c))");
    keys(&mut e, "fbd2i(");
    assert_eq!(e.core.text(), "f()");

    let mut e = editor("one two three two");
    keys(&mut e, "d/two<CR>");
    assert_eq!(e.core.text(), "two three two");

    let mut e = editor("abc\ndef");
    keys(&mut e, "ldvj");
    assert_eq!(e.core.text(), "aef");

    // Bracket motions
    for (text, seq, expected) in [
        ("f(a, g(b, c)) x", "fbd])", "f(a, g()) x"),
        ("f(a, g(b, c)) x", "fbd2])", "f(a, g() x"),
        ("f(a, g(b, c)) x", "fbd5])", "f(a, g() x"),
        ("f(a, g(b, c)) x", "fbdv])", "f(a, g() x"),
        (
            "f(a, g(b, c)) x",
            "fb])\u{60}\u{60}i|<Esc>",
            "f(a, g(|b, c)) x",
        ),
        ("f(\n  a,\n)\nx", "jd])", "f(\n)\nx"),
        ("f(\n  a,\n)\nx", "jdv])", "f(\n\nx"),
        ("f(\n  a,\n)\nx", "jdV])", "f(\nx"),
        ("f{a, g{b, c}} x", "fbd]}", "f{a, g{}} x"),
        ("f{a, g{b, c}} x", "fbd2]}", "f{a, g{} x"),
        ("f(a, g(b, c)) x", "fcd[(", "f(a, gc)) x"),
        ("f(a, g(b, c)) x", "fcd2[(", "fc)) x"),
        ("f(\n  a)\nx", "jwd[(", "fa)\nx"),
        ("f(\n  a)\nx", "jwdV[(", "x"),
        ("f{a, g{b, c}} x", "fcd[{", "f{a, gc}} x"),
        ("f {\n  a}\nx", "jwd[{", "f a}\nx"),
        ("f {\n  a}\nx", "jwdV[{", "x"),
    ] {
        assert_eq!(text_after(text, seq, ""), expected, "seq={seq}");
    }

    // Operators
    let mut e = editor("hello world\nagain");
    keys(&mut e, "gUiwjg~~");
    assert_eq!(e.core.text(), "HELLO world\nAGAIN");

    let mut e = editor("a\nb\nc");
    keys(&mut e, "2>>");
    assert_eq!(e.core.text(), "  a\n  b\nc");
    keys(&mut e, "GV3>");
    assert_eq!(e.core.text(), "  a\n  b\n      c");

    let mut e = editor_with(
        "  let a = 1\n\n  let b = 2",
        &[("commentstring", OptionValue::Str("// %s".to_owned()))],
    );
    keys(&mut e, "gcG");
    assert_eq!(e.core.text(), "  // let a = 1\n\n  // let b = 2");
    keys(&mut e, "gcG");
    assert_eq!(e.core.text(), "  let a = 1\n\n  let b = 2");

    let mut e = editor("say hi now");
    keys(&mut e, "wysiw\"");
    assert_eq!(e.core.text(), "say \"hi\" now");
    keys(&mut e, "cs\"(");
    assert_eq!(e.core.text(), "say ( hi ) now");
    keys(&mut e, "ds(");
    assert_eq!(e.core.text(), "say hi now");
    keys(&mut e, "yss]");
    assert_eq!(e.core.text(), "[say hi now]");

    let mut e = editor("call(a\n    )\nx\n   y");
    keys(&mut e, "Jj0J");
    assert_eq!(e.core.text(), "call(a)\nx y");

    let mut e = editor("x = -3 + 7");
    keys(&mut e, "5<C-a>");
    assert_eq!(e.core.text(), "x = 2 + 7");
    assert_eq!(e.core.cursor().col, 4);
}

#[test]
fn visual_dot_undo_insert_search_marks_macros_mappings_cmdline_and_jumps() {
    // Visual
    let mut e = editor("abcdef");
    keys(&mut e, "lvlohd");
    assert_eq!(e.core.text(), "def");

    let mut e = editor("one\ntwo\nthree");
    keys(&mut e, "yyjVpjp");
    assert_eq!(e.core.text(), "one\none\nthree\ntwo");

    let mut e = editor("ab\nabcd\nab");
    keys(&mut e, "l<C-v>jjI-<Esc>gg<C-v>jj$A;<Esc>");
    assert_eq!(e.core.text(), "a-b;\na-bcd;\na-b;");

    let mut e = editor("abcd\na\nabcd");
    keys(&mut e, "l<C-v>jjld");
    assert_eq!(e.core.text(), "ad\na\nad");

    let mut e = editor("(a (b c) d)");
    keys(&mut e, "fbvi(i(d");
    assert_eq!(e.core.text(), "()");

    // Dot repeat
    let mut e = editor("a b c d e f");
    keys(&mut e, "cwX<Esc>w.w2.");
    assert_eq!(e.core.text(), "X X X e f");

    let mut e = editor("abcdef\nabcdef");
    keys(&mut e, "vlldj0.");
    assert_eq!(e.core.text(), "def\ndef");

    let mut e = editor("x");
    keys(&mut e, "2oy<Esc>.");
    assert_eq!(e.core.text(), "x\ny\ny\ny\ny");

    // Undo & modified
    let mut e = editor("abc def");
    keys(&mut e, "wiX<CR>Y<Esc>u");
    assert_eq!(e.core.text(), "abc def");
    assert_eq!(e.core.cursor(), Pos::new(0, 4));
    keys(&mut e, "<C-r>");
    assert_eq!(e.core.text(), "abc X\nYdef");

    let mut e = editor("abc");
    keys(&mut e, "x");
    e.mark_saved();
    keys(&mut e, "x");
    assert!(e.core.modified());
    keys(&mut e, "u");
    assert!(!e.core.modified());
    keys(&mut e, "u");
    assert!(e.core.modified());

    // Insert mode
    let mut e = editor("x");
    keys(&mut e, "3ia-<Esc>");
    assert_eq!(e.core.text(), "a-a-a-x");

    let mut e = editor("  f() {}");
    keys(&mut e, "f}i<CR>body<Esc>");
    assert_eq!(e.core.text(), "  f() {\n    body}");

    let mut e = editor("  a");
    keys(&mut e, "o<Esc>");
    assert_eq!(e.core.text(), "  a\n");

    let mut e = editor("ab\n    cd");
    keys(&mut e, "j^i<BS><BS><BS><Esc>");
    assert_eq!(e.core.text(), "abcd");

    let mut e = editor("word end");
    keys(&mut e, "yiwA <C-r>0<C-o>0!<Esc>");
    assert_eq!(e.core.text(), "!word end word");

    let mut e = editor("alpha alps\n");
    keys(&mut e, "Goal<C-n><C-n><Esc>");
    assert_eq!(e.core.text(), "alpha alps\n\nalps");
    keys(&mut e, "oal<C-n><C-e><Esc>");
    assert_eq!(e.core.text(), "alpha alps\n\nalps\nal");

    let mut e = editor("abcd");
    keys(&mut e, "Rxyz<BS><BS><Esc>");
    assert_eq!(e.core.text(), "xbcd");

    // Search
    let mut e = editor("foo\nbar\nfoo");
    keys(&mut e, "G/foo<CR>");
    assert_eq!(e.core.cursor().row, 0);
    assert_eq!(
        e.core.message.as_ref().map(|m| m.text.as_str()),
        Some("search hit BOTTOM, continuing at TOP")
    );
    keys(&mut e, "?bar<CR>n");
    assert_eq!(e.core.cursor().row, 1);

    let mut e = editor("one\ntwo\nthree");
    keys(&mut e, "/thr");
    assert_eq!(e.core.cursor().row, 2);
    keys(&mut e, "<Esc>");
    assert_eq!(e.core.cursor().row, 0);

    // Marks & gq mark tracking
    for (text, seq, expected) in [
        (
            "aaa bbb ccc ddd eee fff ggg hhh",
            "20lmagqq",
            Pos::new(1, 0),
        ),
        (
            "aaa bbb ccc ddd eee fff ggg hhh",
            "19lmagqq",
            Pos::new(0, 19),
        ),
        ("aaa bbb\nccc ddd", "jlmagggqj", Pos::new(0, 9)),
        ("# aaa\n# bbb", "jlmagggqj", Pos::new(0, 6)),
        ("  // aaa\n  //   bbb", "j4lmagggqj", Pos::new(0, 9)),
    ] {
        let mut e = editor_with(text, &[("textwidth", OptionValue::Num(20))]);
        keys(&mut e, seq);
        assert_eq!(e.get_mark('a').map(|(_, p)| p), Some(expected), "seq={seq}");
    }

    let mut e = editor("abc\ndef\nghi");
    let bid = e.core.buffer_id();
    e.core.global_marks.insert(
        '0',
        GlobalMark {
            buffer_id: bid,
            pos: Pos::new(1, 1),
        },
    );
    keys(&mut e, "jdd");
    assert_eq!(e.get_mark('0').map(|(_, p)| p), Some(Pos::new(1, 1)));

    // Mappings + notimeout
    let mut e = editor("abc");
    e.core.options.set("timeout", false);
    e.map(
        "n",
        "<Space>x",
        "rA",
        &MapOptions {
            noremap: true,
            ..Default::default()
        },
    )
    .unwrap();
    e.feed("2");
    e.feed(" ");
    assert!(e.core.waiting_for_mapping());
    e.feed("<Esc>");
    assert!(!e.core.waiting_for_mapping());
    assert!(e.which_key().is_none());
    keys(&mut e, "x");
    assert_eq!(e.core.text(), "bc");

    // Cmdline + RecordingHost
    let mut e = hosted("abc");
    keys(&mut e, ":noh<Tab>");
    assert_eq!(
        e.core.cmdline.as_ref().map(|c| c.text.as_str()),
        Some("nohlsearch")
    );
    keys(&mut e, "<C-u>s<Tab>");
    assert_eq!(
        e.core.cmdline.as_ref().map(|c| c.text.as_str()),
        Some("set")
    );
    keys(&mut e, "<Tab>");
    assert_eq!(
        e.core.cmdline.as_ref().map(|c| c.text.as_str()),
        Some("substitute")
    );

    let mut e = hosted("hello world");
    keys(&mut e, "w:echo <C-r><C-w><CR>");
    assert_eq!(e.host.ran, vec!["echo world"]);

    let mut e = hosted("abc");
    keys(&mut e, "ix<C-o>:upper<CR>");
    assert_eq!(e.core.mode, Mode::Insert);
    keys(&mut e, "y<C-o>gZz<Esc>");
    assert_eq!(e.core.text(), "yzxaBc");

    // Regressions
    let mut e = editor("a,b\nnone\nc,d");
    e.normal_on_rows(0, 2, &parse_keys("f,x", "\\"), true);
    assert_eq!(e.core.text(), "ab\nnone\ncd");

    let mut e = editor(
        &(0..1100)
            .map(|i| i.to_string())
            .collect::<Vec<_>>()
            .join("\n"),
    );
    keys(&mut e, "qaYjq1050@a");
    assert_eq!(e.core.cursor().row, 1051);

    // Label jumps
    let mut e = editor("foo bar foo baz foo");
    keys(&mut e, "gSf");
    assert_eq!(
        e.jump_hints()
            .into_iter()
            .map(|h| (h.pos.col, h.label))
            .collect::<Vec<_>>(),
        vec![(8, "a".to_owned()), (16, "s".to_owned())]
    );
    keys(&mut e, "s");
    assert_eq!(e.core.cursor(), Pos::new(0, 16));
    keys(&mut e, "\u{60}\u{60}");
    assert_eq!(e.core.cursor(), Pos::new(0, 0));

    let mut e = editor("abc xyz abc xyz end");
    keys(&mut e, "dgSxa");
    assert_eq!(e.core.text(), "yz abc xyz end");
    keys(&mut e, ".");
    assert_eq!(e.core.text(), "yz end");

    let mut e = editor("hello world wide");
    keys(&mut e, "vgSwsd");
    assert_eq!(e.core.text(), "ide");
}

#[test]
fn nohlsearch_hides_the_matches_until_n_or_a_new_search() {
    let mut e = editor_with("foo bar foo", &[("hlsearch", OptionValue::Bool(true))]);
    keys(&mut e, "/foo<CR>");
    assert_eq!(e.search_matches(0, 0, None).len(), 2);
    keys(&mut e, ":noh<CR>");
    assert_eq!(e.search_matches(0, 0, None).len(), 0);
    assert!(e.core.message.is_none());
    keys(&mut e, "n");
    assert_eq!(e.search_matches(0, 0, None).len(), 2);
    keys(&mut e, ":nohlsearch<CR>/bar<CR>");
    assert_eq!(e.search_matches(0, 0, None).len(), 1);
}

#[test]
fn setting_hlsearch_shows_the_matches_nohlsearch_hid() {
    let mut e = editor("foo bar foo");
    keys(&mut e, "/foo<CR>:noh<CR>");
    e.core.options.apply("hls").unwrap();
    assert_eq!(e.search_matches(0, 0, None).len(), 2);
}

#[test]
fn star_and_hash_never_apply_smartcase_but_typed_searches_do() {
    let opts = [
        ("ignorecase", OptionValue::Bool(true)),
        ("smartcase", OptionValue::Bool(true)),
    ];
    let mut e = editor_with("Foo foo\nfoo", &opts);
    keys(&mut e, "*");
    assert_eq!(e.core.cursor(), Pos::new(0, 4));
    let mut e = editor_with("Foo foo\nfoo", &opts);
    keys(&mut e, "/Foo<CR>");
    assert_eq!(e.core.cursor(), Pos::new(0, 0));
}

#[derive(Clone, Default)]
struct SharedClipboard(std::rc::Rc<std::cell::RefCell<Option<String>>>);

impl SharedClipboard {
    fn text(&self) -> Option<String> {
        self.0.borrow().clone()
    }
}

impl vim_engine_rs::registers::Clipboard for SharedClipboard {
    fn read(&self) -> Option<String> {
        self.text()
    }

    fn write(&mut self, text: &str) {
        *self.0.borrow_mut() = Some(text.to_owned());
    }
}

#[derive(Default)]
struct YankEvents {
    fired: Vec<Vec<(String, String)>>,
}

impl Host for YankEvents {
    fn has_event_listener(&self) -> bool {
        true
    }

    fn on_event(
        &mut self,
        _core: &mut EngineCore,
        event: &str,
        _buffer_id: vim_engine_rs::engine::BufferId,
        data: Option<&vim_engine_rs::engine::EventData>,
    ) {
        if let ("TextYankPost", Some(data)) = (event, data) {
            let mut fields: Vec<(String, String)> = data
                .fields
                .iter()
                .map(|(k, v)| (k.clone(), v.clone()))
                .collect();
            fields.sort();
            self.fired.push(fields);
        }
    }
}

fn yank_events(text: &str, notation: &str) -> Vec<Vec<(String, String)>> {
    let mut e = VimEngine::with_host(EngineConfig::with_text(text), YankEvents::default());
    e.set_size(80, 10);
    keys(&mut e, notation);
    e.host.fired.clone()
}

fn event(operator: &str, regname: &str, contents: &str, regtype: &str) -> Vec<(String, String)> {
    let mut fields = vec![
        ("operator".to_owned(), operator.to_owned()),
        ("regname".to_owned(), regname.to_owned()),
        ("regcontents".to_owned(), contents.to_owned()),
        ("regtype".to_owned(), regtype.to_owned()),
    ];
    fields.sort();
    fields
}

#[test]
fn text_yank_post_fires_after_a_yank_a_delete_and_a_change() {
    assert_eq!(
        yank_events("one two\nthree", "yiw\"adwcwX<Esc>jdd"),
        [
            event("y", "", "one", "v"),
            event("d", "a", "one ", "v"),
            event("c", "", "two", "v"),
            event("d", "", "three", "V"),
        ]
    );
}

#[test]
fn text_yank_post_fires_for_x_and_a_visual_put_but_not_for_the_black_hole_register() {
    assert_eq!(
        yank_events("abc de", "x\"_xyiwwviwp"),
        [
            event("d", "", "a", "v"),
            event("y", "", "c", "v"),
            event("d", "", "de", "v"),
        ]
    );
}

#[test]
fn engines_given_one_register_store_share_registers_and_keep_their_own_read_only_ones() {
    let store = vim_engine_rs::registers::memory_register_store();
    let config = |text: &str| EngineConfig {
        text: text.to_owned(),
        register_store: Some(std::rc::Rc::clone(&store)),
        ..Default::default()
    };
    let mut first = VimEngine::new(config("one\ntwo"));
    let mut second = VimEngine::new(config("x"));
    keys(&mut first, "\"ayyjyy/two<CR>");
    keys(&mut second, "\"app");
    assert_eq!(second.core.text(), "x\none\ntwo");
    assert!(second.read_register('/').is_none());
}

#[test]
fn with_unnamedplus_only_text_going_to_no_register_in_particular_reaches_the_clipboard() {
    let clipboard = SharedClipboard::default();
    let mut e = VimEngine::new(EngineConfig {
        text: "one\ntwo three".to_owned(),
        clipboard: Some(Box::new(clipboard.clone())),
        ..Default::default()
    });
    e.core.options.set("clipboard", "unnamedplus");
    keys(&mut e, "\"ayy");
    assert_eq!(clipboard.text(), None);
    keys(&mut e, "j\"bdw");
    assert_eq!(clipboard.text(), None);
    keys(&mut e, "yy");
    assert_eq!(clipboard.text().as_deref(), Some("three\n"));
    keys(&mut e, "x");
    assert_eq!(clipboard.text().as_deref(), Some("t"));
}

#[test]
fn a_blockwise_yank_keeps_its_shape_when_the_clipboard_gives_the_same_text_back() {
    let mut e = editor_with("ab\ncd", &[("clipboard", OptionValue::from("unnamedplus"))]);
    keys(&mut e, "<C-v>jy$p");
    assert_eq!(e.core.text(), "aba\ncdc");
}

#[test]
fn block_insert_skips_lines_that_end_before_the_block_and_fills_lines_that_end_where_it_starts() {
    let mut e = editor("abc\nd\nefg");
    keys(&mut e, "ll<C-v>jjIX<Esc>");
    assert_eq!(e.core.text(), "abXc\nd\nefXg");
    let mut e = editor("abc\nd\nefg");
    keys(&mut e, "l<C-v>jjIX<Esc>");
    assert_eq!(e.core.text(), "aXbc\ndX\neXfg");
}

#[test]
fn the_default_guicursor_gives_each_mode_its_shape() {
    let mut e = editor("abc def");
    let seen = |e: &VimEngine| {
        let style = e.cursor_style();
        (
            e.cursor_mode(),
            style.shape,
            style.group.as_deref().map(str::to_owned),
        )
    };
    let group = Some("Cursor".to_owned());
    assert_eq!(
        seen(&e),
        (CursorMode::Normal, CursorShape::Block, group.clone())
    );
    keys(&mut e, "d");
    assert_eq!(
        seen(&e),
        (
            CursorMode::OperatorPending,
            CursorShape::Underline,
            group.clone()
        )
    );
    keys(&mut e, "<Esc>v");
    assert_eq!(
        seen(&e),
        (CursorMode::Visual, CursorShape::Block, group.clone())
    );
    keys(&mut e, "<Esc>i");
    assert_eq!(
        seen(&e),
        (CursorMode::Insert, CursorShape::Line, group.clone())
    );
    keys(&mut e, "<C-o>");
    assert_eq!(
        seen(&e),
        (CursorMode::Normal, CursorShape::Block, group.clone())
    );
    keys(&mut e, "<Esc><Esc>R");
    assert_eq!(
        seen(&e),
        (CursorMode::Replace, CursorShape::Underline, group.clone())
    );
    keys(&mut e, "<Esc>:");
    assert_eq!(seen(&e), (CursorMode::Command, CursorShape::Line, group));
}

#[test]
fn an_invalid_guicursor_is_refused_and_a_valid_one_takes_effect() {
    let mut e = editor("abc");
    for (value, error) in [
        ("n", "E545: Missing colon: gcr=n"),
        ("x:block", "E546: Illegal mode: gcr=x:block"),
        ("i:verx", "E548: Digit expected: gcr=i:verx"),
        ("i:ver0", "E549: Illegal percentage: gcr=i:ver0"),
    ] {
        assert_eq!(
            e.core.options.apply(&format!("gcr={value}")).unwrap_err(),
            error
        );
    }
    e.core.options.apply("gcr=i:hor10-Insert").unwrap();
    keys(&mut e, "i");
    let style = e.cursor_style();
    assert_eq!(
        (style.shape, style.percentage, style.group.as_deref()),
        (CursorShape::Underline, 10, Some("Insert"))
    );
}

#[test]
fn a_clipboard_that_cannot_be_read_gives_back_the_latest_yank_not_an_older_plus_one() {
    struct Unreadable;
    impl vim_engine_rs::registers::Clipboard for Unreadable {
        fn read(&self) -> Option<String> {
            None
        }

        fn write(&mut self, _text: &str) {}
    }
    let mut e = VimEngine::new(EngineConfig {
        text: "one two".to_owned(),
        clipboard: Some(Box::new(Unreadable)),
        ..Default::default()
    });
    e.core.options.set("clipboard", "unnamedplus");
    keys(&mut e, "\"+yiwwyiwP");
    assert_eq!(e.core.text(), "one twotwo");
}

#[test]
fn typing_past_textwidth_breaks_the_line_at_a_blank_and_keeps_the_indent() {
    let mut e = editor_with(
        "  aaa bbb",
        &[
            ("textwidth", OptionValue::from(10_i64)),
            ("autoindent", OptionValue::Bool(true)),
        ],
    );
    keys(&mut e, "A ccc ddd<Esc>");
    assert_eq!(e.core.text(), "  aaa bbb\n  ccc ddd");
}

#[test]
fn smartindent_copies_the_indent_of_the_line_a_new_line_opens_from() {
    let mut e = editor_with(
        "    x",
        &[
            ("autoindent", OptionValue::Bool(false)),
            ("smartindent", OptionValue::Bool(true)),
        ],
    );
    keys(&mut e, "Oab<Esc>");
    assert_eq!(e.core.text(), "    ab\n    x");
}

#[test]
fn tab_with_softtabstop_and_no_expandtab_writes_tabs_where_they_fit() {
    let mut e = editor_with(
        "",
        &[
            ("expandtab", OptionValue::Bool(false)),
            ("softtabstop", OptionValue::from(4_i64)),
            ("tabstop", OptionValue::from(8_i64)),
        ],
    );
    keys(&mut e, "i<Tab><Tab>x<Esc>");
    assert_eq!(e.core.text(), "\tx");
}

#[test]
fn putting_a_line_ending_register_over_a_selection_in_an_emptied_buffer_drops_the_extra_line() {
    for put in ["vp", "vgp"] {
        let mut e = editor("a\nb");
        keys(&mut e, &format!("v$yggVG\"_d{put}"));
        assert_eq!(e.core.text(), "a", "{put}");
        assert_eq!(e.core.cursor(), Pos::new(0, 0), "{put}");
    }
}

#[test]
fn undoing_a_visual_put_that_removed_the_last_line_restores_it() {
    let mut e = editor("\n");
    keys(&mut e, "3jVpu");
    assert_eq!(e.core.lines(), ["", ""]);
    assert_eq!(e.core.cursor(), Pos::new(1, 0));
}

#[test]
fn a_failed_search_after_a_declaration_search_leaves_the_cursor() {
    let mut e = editor("0x1f f(a) a-b");
    keys(&mut e, "gD/zzz/e<CR>");
    assert_eq!(e.core.cursor(), Pos::new(0, 0));
}

#[test]
fn an_operator_covers_the_text_up_to_where_an_ex_command_leaves_the_cursor() {
    let mut e = hosted("ab cd");
    keys(&mut e, "3ld:upper<CR>");
    assert_eq!(e.core.text(), "cd");
}

#[test]
fn a_command_line_in_overstrike_mode_replaces_what_it_types_over() {
    let mut e = editor("x");
    keys(&mut e, "/abc<Home><Insert>zy<CR>");
    assert_eq!(e.read_register('/').map(|r| r.text), Some("zyc".to_owned()));
}

#[test]
fn a_special_key_typed_in_a_search_is_searched_for_by_name() {
    let mut e = editor("x");
    keys(&mut e, "/<F2><CR>");
    assert_eq!(
        e.read_register('/').map(|r| r.text),
        Some("<F2>".to_owned())
    );
}

#[test]
fn replacing_a_visual_line_counts_a_character_with_its_composing_marks_once() {
    let mut e = editor("e\u{301} ab");
    keys(&mut e, "Vrx");
    assert_eq!(e.core.text(), "xxxx");
}

#[test]
fn delete_on_an_empty_command_line_leaves_it() {
    let mut e = editor("abc");
    keys(&mut e, ":<Del>x");
    assert_eq!(e.core.text(), "bc");
}

#[test]
fn inclusive_motions_keep_composing_marks_with_their_base() {
    let name = "Cafe\u{301}\u{327}";
    for op in ["C", "D", "c$", "d$"] {
        let mut e = editor(name);
        keys(&mut e, op);
        assert_eq!(e.core.text(), "", "{op}");
        assert_eq!(e.read_register('"').unwrap().text, name, "{op}");
    }
    let mut e = editor("cafe\u{301}! after");
    keys(&mut e, "yfe");
    assert_eq!(e.read_register('"').unwrap().text, "cafe\u{301}");
    keys(&mut e, "dfe");
    assert_eq!(e.core.text(), "! after");
}

#[test]
fn repeating_a_change_to_end_preserves_exactly_one_composing_mark() {
    let mut e = editor("5");
    keys(&mut e, "0CCafe\u{301}<Esc>0.");
    assert_eq!(e.core.text(), "Cafe\u{301}");
}
