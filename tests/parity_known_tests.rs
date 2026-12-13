use serde_json::{Value, json};
use vim_engine_rs::parity::{Case, Difference};
use vim_engine_rs::parity_known::explain;

fn case(family: &str, text: &str, keys: &str) -> Case {
    Case {
        family: family.to_owned(),
        text: text.to_owned(),
        keys: keys.to_owned(),
        options: None,
        mappings: None,
    }
}

fn difference(path: &str, vim: Value, engine: Value) -> Difference {
    Difference {
        path: path.to_owned(),
        vim,
        engine,
    }
}

#[test]
fn a_mark_that_differs_only_in_its_byte_column_is_known() {
    let c = case("marks", "caf\u{e9} x", "ma");
    let same_row = [difference("marks.a", json!([0, 5]), json!([0, 4]))];
    let other_row = [difference("marks.a", json!([0, 5]), json!([1, 4]))];
    assert_eq!(explain(&c, &same_row), Some("Byte columns"));
    assert_eq!(explain(&c, &other_row), None);
}

#[test]
fn special_keys_in_a_register_are_known_when_only_they_set_the_lines_apart() {
    let c = case("macros", "a", "qa<BS>q@a");
    let vim = json!(["a\u{fffd}kb"]);
    let engine_same = json!(["a\u{e000}"]);
    let engine_other = json!(["b\u{e000}"]);
    let known = [difference("lines", vim.clone(), engine_same)];
    let unknown = [difference("lines", vim, engine_other)];
    assert_eq!(explain(&c, &known), Some("Special keys in registers"));
    assert_eq!(explain(&c, &unknown), None);
}

#[test]
fn a_difference_in_plain_text_is_not_known() {
    let c = case("operators", "abc", "dw");
    let d = [difference("lines", json!(["bc"]), json!(["abc"]))];
    assert_eq!(explain(&c, &d), None);
}

#[test]
fn a_case_operator_after_a_change_is_a_command_the_engine_adds() {
    let d = [difference("lines", json!(["a"]), json!(["b"]))];
    assert_eq!(
        explain(&case("operators", "ab", "csw"), &d),
        Some("Commands the engine adds")
    );
    assert_eq!(explain(&case("operators", "ab", "fcsw"), &d), None);
}

#[test]
fn completion_explains_only_a_difference_in_the_text_it_inserts() {
    let c = case("insert", "ab", "i<C-n><Esc>");
    let lines = difference("lines", json!(["a"]), json!(["b"]));
    let mode = difference("mode", json!("n"), json!("i"));
    assert_eq!(
        explain(&c, std::slice::from_ref(&lines)),
        Some("Insert mode completion")
    );
    assert_eq!(explain(&c, &[lines, mode]), None);
}
