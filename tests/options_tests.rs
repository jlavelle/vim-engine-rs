use std::sync::Arc;

use vim_engine_rs::guicursor::{
    CursorBlink, CursorMode, CursorShape, GuicursorError, check_guicursor, cursor_style,
};
use vim_engine_rs::options::{OptionValue, Options};

#[test]
fn the_default_guicursor_gives_each_mode_its_shape_in_group_cursor() {
    let default = Options::new().str("guicursor").to_owned();
    let seen = |mode| {
        let style = cursor_style(&default, mode);
        (style.shape, style.percentage, style.group)
    };
    let cursor = Some(Arc::from("Cursor"));
    assert_eq!(
        seen(CursorMode::Normal),
        (CursorShape::Block, 100, cursor.clone())
    );
    assert_eq!(
        seen(CursorMode::Insert),
        (CursorShape::Line, 25, cursor.clone())
    );
    assert_eq!(
        seen(CursorMode::OperatorPending),
        (CursorShape::Underline, 20, cursor.clone())
    );
    assert_eq!(
        seen(CursorMode::Replace),
        (CursorShape::Underline, 20, cursor.clone())
    );
    assert_eq!(seen(CursorMode::Command), (CursorShape::Line, 25, cursor));
}

#[test]
fn later_entries_add_to_what_earlier_ones_set_for_a_mode_and_a_reaches_every_mode() {
    let value = "n-i:block-Normal,i:ver30-Insert,a:blinkwait700-blinkon400-blinkoff250";
    let insert = cursor_style(value, CursorMode::Insert);
    assert_eq!(insert.shape, CursorShape::Line);
    assert_eq!(insert.percentage, 30);
    assert_eq!(insert.group.as_deref(), Some("Insert"));
    assert_eq!(
        insert.blink,
        Some(CursorBlink {
            wait: 700,
            on: 400,
            off: 250
        })
    );
    assert_eq!(
        cursor_style(value, CursorMode::Normal).group.as_deref(),
        Some("Normal")
    );
    let replace = cursor_style(value, CursorMode::Replace);
    assert_eq!((replace.shape, replace.group), (CursorShape::Block, None));
    let stopped = format!("{value},n:blinkon0");
    assert_eq!(cursor_style(&stopped, CursorMode::Normal).blink, None);
}

#[test]
fn an_invalid_guicursor_is_refused_with_vims_error() {
    for (value, error) in [
        ("n", GuicursorError::MissingColon),
        ("x:block", GuicursorError::IllegalMode),
        ("i:verx", GuicursorError::DigitExpected),
        ("i:blinkon", GuicursorError::DigitExpected),
        ("i:ver0", GuicursorError::IllegalPercentage),
        ("i:hor101", GuicursorError::IllegalPercentage),
    ] {
        assert_eq!(check_guicursor(value), Err(error), "{value}");
    }
    assert_eq!(check_guicursor("i:ver50-Cursor/lCursor,"), Ok(()));
}

#[test]
fn set_refuses_a_value_the_options_check_rejects_and_names_the_argument() {
    let mut options = Options::new();
    for (arg, error) in [
        ("gcr=n", "E545: Missing colon: gcr=n"),
        ("gcr=x:block", "E546: Illegal mode: gcr=x:block"),
        ("gcr=i:verx", "E548: Digit expected: gcr=i:verx"),
        ("gcr=i:ver0", "E549: Illegal percentage: gcr=i:ver0"),
        ("iminsert=3", "E474: Invalid argument: iminsert=3"),
        ("imi+=3", "E474: Invalid argument: imi+=3"),
        ("imsearch=-2", "E474: Invalid argument: imsearch=-2"),
    ] {
        assert_eq!(options.apply(arg), Err(error.to_owned()), "{arg}");
    }
    assert_eq!(options.num("iminsert"), 0);
    assert_eq!(options.num("imsearch"), -1);
    assert_eq!(options.apply("imsearch=2"), Ok(None));
    assert_eq!(options.apply("gcr=i:hor10-Insert"), Ok(None));
    let style = cursor_style(options.str("guicursor"), CursorMode::Insert);
    assert_eq!(
        (style.shape, style.percentage),
        (CursorShape::Underline, 10)
    );
}

#[test]
fn the_programmatic_set_gives_the_bare_error_and_set_leaves_the_value_alone() {
    let mut options = Options::new();
    assert_eq!(
        options.try_set("guicursor", "n"),
        Err("E545: Missing colon".to_owned())
    );
    options.set("guicursor", "n");
    options.set("imi", 5);
    assert_eq!(options.num("iminsert"), 0);
    assert_eq!(
        options.try_set("imi", OptionValue::Bool(true)),
        Err("E474: Invalid argument".to_owned())
    );
    assert_eq!(options.try_set("imi", 2), Ok(()));
    assert_eq!(options.num("iminsert"), 2);
}

#[test]
fn the_options_added_since_the_first_port_exist_with_their_defaults_and_short_names() {
    let mut options = Options::new();
    assert!(!options.bool("breakindent"));
    assert!(!options.bool("screenlines"));
    assert!(options.bool("remap"));
    assert!(options.bool("enginetextobjects"));
    assert_eq!(options.num("maxmapdepth"), 1000);
    assert_eq!(options.apply("bri"), Ok(None));
    assert!(options.bool("breakindent"));
    assert_eq!(
        options.apply("mmd?"),
        Ok(Some("  maxmapdepth=1000".to_owned()))
    );
    assert_eq!(options.apply("noremap"), Ok(None));
    assert!(!options.bool("remap"));
    assert!(options.changed().contains(&"noremap".to_owned()));
}

#[test]
fn a_number_option_takes_only_an_optional_minus_and_digits() {
    let mut options = Options::new();
    assert_eq!(
        options.apply("sw=+4"),
        Err("E521: Number required after =: sw=+4".to_owned())
    );
    assert_eq!(options.apply("sw=-4"), Ok(None));
    assert_eq!(options.num("shiftwidth"), -4);
}

#[test]
fn the_names_given_a_value_are_reported_once_by_their_full_names() {
    let mut options = Options::new();
    options.set("hls", false);
    options.apply("hlsearch").unwrap();
    options.apply("nohls").unwrap();
    options.set("foldenable", true);
    assert_eq!(options.take_set_names(), ["hlsearch", "foldenable"]);
    assert_eq!(options.take_set_names(), Vec::<String>::new());
}
