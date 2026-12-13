use std::sync::LazyLock;

use regex::Regex;
use serde_json::Value;

use crate::parity::{Case, Difference};

fn pattern(source: &str) -> Regex {
    Regex::new(source).expect("a valid pattern")
}

static CASE_OPERATOR_AFTER_CHANGE: LazyLock<Regex> =
    LazyLock::new(|| pattern(r#"(?:^|[^fFtTrm"'`@q\\])(?:c[xs]|ds|ys)"#));
static COMPLETION_KEY: LazyLock<Regex> = LazyLock::new(|| pattern(r"<C-[np]>"));
static FORMAT_OPERATOR: LazyLock<Regex> = LazyLock::new(|| pattern(r"g[qw]"));
static NON_ASCII: LazyLock<Regex> = LazyLock::new(|| pattern(r"\P{ASCII}"));
static UNSUPPORTED_REGEX_ITEM: LazyLock<Regex> =
    LazyLock::new(|| pattern(r"\\@>|\\z[se]|\\\||\\&"));
static VISUAL_APPEND: LazyLock<Regex> = LazyLock::new(|| pattern(r"(?s)[vV].*A"));
static ANGLE_KEY: LazyLock<Regex> = LazyLock::new(|| pattern(r"<[^>]*>"));
static SPECIAL_BYTES: LazyLock<Regex> = LazyLock::new(|| pattern(r"(?s)\x{FFFD}.{2}"));

/// A difference the engine keeps on purpose, named by the section of its list of differences that describes it.
struct Known {
    section: &'static str,
    explains: fn(&Case, &[Difference]) -> bool,
}

/// Whether every difference is in one of `fields`, a field or anything inside it.
fn only_in(differences: &[Difference], fields: &[&str]) -> bool {
    differences.iter().all(|d| {
        fields.iter().any(|field| {
            d.path == *field
                || d.path
                    .strip_prefix(field)
                    .is_some_and(|rest| rest.starts_with('.'))
        })
    })
}

/// The rows of a position, or of a list of them, which are the same whatever their columns.
fn rows(value: &Value) -> Value {
    match value {
        Value::Array(items) if matches!(items.first(), Some(Value::Number(_))) => items[0].clone(),
        Value::Array(items) => Value::Array(items.iter().map(rows).collect()),
        other => other.clone(),
    }
}

fn same_rows(vim: &Value, engine: &Value) -> bool {
    !vim.is_null() && !engine.is_null() && rows(vim) == rows(engine)
}

fn lines(differences: &[Difference], engine: bool) -> Vec<String> {
    differences
        .iter()
        .find(|d| d.path == "lines")
        .and_then(|d| if engine { &d.engine } else { &d.vim }.as_array())
        .map(|lines| {
            lines
                .iter()
                .filter_map(|line| line.as_str().map(str::to_owned))
                .collect()
        })
        .unwrap_or_default()
}

/// Vim's three-byte special key codes, as they read once put in a line, are the replacement character and two more.
fn without_special_keys(vim_lines: &[String]) -> Vec<String> {
    vim_lines
        .iter()
        .map(|line| SPECIAL_BYTES.replace_all(line, "").into_owned())
        .flat_map(|line| line.split('\n').map(str::to_owned).collect::<Vec<_>>())
        .collect()
}

/// The engine keeps <BS> as the DEL character a terminal sends for it, and other special keys as private-use ones.
fn without_private_use_keys(engine_lines: &[String]) -> Vec<String> {
    engine_lines
        .iter()
        .map(|line| {
            line.chars()
                .filter(|ch| !('\u{E000}'..='\u{F8FF}').contains(ch) && *ch != '\x7f')
                .collect()
        })
        .collect()
}

fn special_keys_in_registers(c: &Case, d: &[Difference]) -> bool {
    if c.family != "macros" && c.family != "case" {
        return false;
    }
    let fields = [
        "lines",
        "cursor",
        "curswant",
        "marks.]",
        "marks.[",
        "marks..",
        "marks.'",
        "jumps.list",
        "changes",
        "folds.levels",
    ];
    if !only_in(d, &fields) {
        return false;
    }
    let vim = lines(d, false);
    vim.iter()
        .any(|line| line.contains('\u{FFFD}') || line.contains('\n'))
        && without_special_keys(&vim) == without_private_use_keys(&lines(d, true))
}

fn byte_columns(c: &Case, d: &[Difference]) -> bool {
    (c.keys.contains("<C-k>") || NON_ASCII.is_match(&format!("{}{}", c.text, c.keys)))
        && only_in(d, &["marks", "jumps.list", "changes.list"])
        && d.iter().all(|x| same_rows(&x.vim, &x.engine))
}

fn visual_append_on_several_bytes(c: &Case, d: &[Difference]) -> bool {
    VISUAL_APPEND.is_match(&c.keys)
        && lines(d, false).iter().any(|line| line.contains('\u{FFFD}'))
        && only_in(d, &["lines", "cursor", "curswant", "marks", "changes"])
}

fn unsupported_patterns(c: &Case, d: &[Difference]) -> bool {
    UNSUPPORTED_REGEX_ITEM.is_match(&c.keys)
        && only_in(
            d,
            &["cursor", "curswant", "jumps", "marks", "lines", "registers"],
        )
}

fn insert_completion(c: &Case, d: &[Difference]) -> bool {
    COMPLETION_KEY.is_match(&c.keys)
        && d.iter().any(|x| x.path == "lines")
        && only_in(
            d,
            &[
                "lines",
                "cursor",
                "curswant",
                "marks",
                "changes",
                "registers..",
            ],
        )
}

fn commands_the_engine_adds(c: &Case, _: &[Difference]) -> bool {
    CASE_OPERATOR_AFTER_CHANGE.is_match(&ANGLE_KEY.replace_all(&c.keys, "\0"))
}

fn mappings_that_are_prefixes(c: &Case, d: &[Difference]) -> bool {
    let lhs: Vec<&str> = c
        .mappings
        .iter()
        .flatten()
        .map(|m| m.lhs.as_str())
        .collect();
    lhs.iter()
        .any(|a| lhs.iter().any(|b| b != a && b.starts_with(a)))
        && only_in(d, &["undo"])
}

fn folds_from_text(c: &Case, d: &[Difference]) -> bool {
    let method = c
        .options
        .as_ref()
        .and_then(|options| options.get("foldmethod"))
        .and_then(Value::as_str);
    matches!(method, Some("indent" | "marker")) && only_in(d, &["folds"])
}

fn gq_breaking_before_last_join(c: &Case, d: &[Difference]) -> bool {
    FORMAT_OPERATOR.is_match(&c.keys) && only_in(d, &["changes", "marks.."])
}

const KNOWN: &[Known] = &[
    Known {
        section: "Special keys in registers",
        explains: special_keys_in_registers,
    },
    Known {
        section: "Byte columns",
        explains: byte_columns,
    },
    Known {
        section: "A in characterwise or linewise Visual mode on a character of several bytes",
        explains: visual_append_on_several_bytes,
    },
    Known {
        section: "Patterns the engine's regular expressions cannot follow",
        explains: unsupported_patterns,
    },
    Known {
        section: "Insert mode completion",
        explains: insert_completion,
    },
    Known {
        section: "Commands the engine adds",
        explains: commands_the_engine_adds,
    },
    Known {
        section: "Mappings that are prefixes of others",
        explains: mappings_that_are_prefixes,
    },
    Known {
        section: "Folds from the text after a change",
        explains: folds_from_text,
    },
    Known {
        section: "gq that breaks a line before its last join",
        explains: gq_breaking_before_last_join,
    },
];

/// The section of the list of known differences that accounts for every difference in the case, if one does.
#[must_use]
pub fn explain(c: &Case, differences: &[Difference]) -> Option<&'static str> {
    KNOWN
        .iter()
        .find(|known| (known.explains)(c, differences))
        .map(|known| known.section)
}
