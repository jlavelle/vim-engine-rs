use std::fmt::Write;
use vim_engine_rs::parity::{Case, Regression, compare, like_recorded, run_engine, within};

#[test]
fn parity_regressions() {
    let raw = std::fs::read_to_string(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/parity/regressions.json"
    ))
    .expect("read parity/regressions.json");
    let regressions: Vec<Regression> =
        serde_json::from_str(&raw).expect("parse parity/regressions.json");
    assert_eq!(regressions.len(), 717);

    let mut failures = Vec::new();
    for (idx, r) in regressions.iter().enumerate() {
        let c = Case {
            family: "regression".to_owned(),
            text: r.text.clone(),
            keys: r.keys.clone(),
            options: r.options.clone(),
            mappings: r.mappings.clone(),
        };
        let found: Vec<String> = match run_engine(&c).outcome {
            Err(error) => vec![error],
            Ok(state) => within(
                compare(&r.vim, &like_recorded(&r.vim, state)),
                r.fields.as_deref(),
            )
            .iter()
            .take(3)
            .map(|d| format!("{}: vim={} engine={}", d.path, d.vim, d.engine))
            .collect(),
        };
        if !found.is_empty() {
            failures.push((idx, r.name.clone(), r.keys.clone(), found));
        }
    }
    if !failures.is_empty() {
        let mut report = format!(
            "{} / {} parity regressions failed:\n",
            failures.len(),
            regressions.len()
        );
        for (idx, name, keys, found) in failures.iter().take(1000) {
            let _ = writeln!(report, "\n#{idx} {name} (keys={keys:?}):");
            for line in found {
                let _ = writeln!(report, "  {line}");
            }
        }
        panic!("{report}");
    }
}
