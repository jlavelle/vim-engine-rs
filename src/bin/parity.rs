use std::collections::{BTreeMap, BTreeSet};
use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::thread;
use std::time::Instant;

use serde_json::{Map, Value, json};
use vim_engine_rs::parity::{
    Case, Difference, Regression, State, compare, like_recorded, run_engine, within,
};
use vim_engine_rs::parity_fuzz::{FAMILIES, GeneratedCase, generate_case};
use vim_engine_rs::parity_known::explain;
use vim_engine_rs::parity_vim::run_vim;

/// Runs a case in Vim, pinning the case's file to `PARITY_TRACE` first when that names one.
fn trace(c: &Case) {
    if let Ok(path) = env::var("PARITY_TRACE") {
        let _ = fs::write(path, serde_json::to_string(c).unwrap_or_default());
    }
}

struct Args {
    families: Vec<String>,
    count: usize,
    seed: u64,
    jobs: usize,
    shrink: usize,
    report: PathBuf,
    case: Option<String>,
    show: bool,
    record: Option<String>,
    fields: Option<Vec<String>>,
    focus: Option<Vec<String>>,
    check_regressions: bool,
}

fn list(value: &str) -> Vec<String> {
    value.split(',').map(str::to_owned).collect()
}

fn parse_args(args: &[String]) -> Result<Args, String> {
    let mut parsed = Args {
        families: Vec::new(),
        count: 200,
        seed: 1,
        jobs: thread::available_parallelism().map_or(4, std::num::NonZeroUsize::get),
        shrink: 5,
        report: PathBuf::from("parity/report.json"),
        case: None,
        show: false,
        record: None,
        fields: None,
        focus: None,
        check_regressions: false,
    };
    let mut args = args.iter();
    while let Some(arg) = args.next() {
        let (name, inline) = match arg.split_once('=') {
            Some((name, value)) if arg.starts_with("--") => (name, Some(value.to_owned())),
            _ => (arg.as_str(), None),
        };
        match name {
            "--show" => parsed.show = true,
            "--check-regressions" => parsed.check_regressions = true,
            "-f" | "--family" | "-n" | "--count" | "-s" | "--seed" | "-j" | "--jobs"
            | "--shrink" | "--report" | "--case" | "--record" | "--fields" | "--focus" => {
                let value = inline
                    .or_else(|| args.next().cloned())
                    .ok_or_else(|| format!("{name} needs a value"))?;
                let number = |what: &str| {
                    value
                        .parse::<usize>()
                        .map_err(|_| format!("{what} must be a number, not {value:?}"))
                };
                match name {
                    "-f" | "--family" => {
                        if !FAMILIES.contains(&value.as_str()) {
                            return Err(format!(
                                "unknown family {value}; the families are {}",
                                FAMILIES.join(", ")
                            ));
                        }
                        parsed.families.push(value);
                    }
                    "-n" | "--count" => parsed.count = number("--count")?,
                    "-s" | "--seed" => {
                        parsed.seed = value
                            .parse()
                            .map_err(|_| format!("--seed must be a number, not {value:?}"))?;
                    }
                    "-j" | "--jobs" => parsed.jobs = number("--jobs")?.max(1),
                    "--shrink" => parsed.shrink = number("--shrink")?,
                    "--report" => parsed.report = PathBuf::from(value),
                    "--case" => parsed.case = Some(value),
                    "--record" => parsed.record = Some(value),
                    "--fields" => parsed.fields = Some(list(&value)),
                    "--focus" => parsed.focus = Some(list(&value)),
                    other => return Err(format!("unknown argument {other}")),
                }
            }
            other => return Err(format!("unknown argument {other}")),
        }
    }
    Ok(parsed)
}

/// What running a case on both sides found.
enum Check {
    Same,
    Different(Vec<Difference>),
    Failed(String),
}

fn check(c: &Case, focus: Option<&[String]>, dump_script: &Path) -> Check {
    trace(c);
    let engine = run_engine(c);
    let vim = run_vim(c, &engine.commands, dump_script);
    let vim = match vim {
        Ok(state) => state,
        Err(error) => return Check::Failed(format!("vim: {error}")),
    };
    let engine = match engine.outcome {
        Ok(state) => state,
        Err(error) => return Check::Failed(error),
    };
    let differences = within(compare(&vim, &engine), focus);
    if differences.is_empty() {
        Check::Same
    } else {
        Check::Different(differences)
    }
}

fn fields_of(differences: &[Difference]) -> BTreeSet<&str> {
    differences
        .iter()
        .map(|d| d.path.split('.').next().unwrap_or(""))
        .collect()
}

struct Shrunk {
    case: Case,
    differences: Vec<Difference>,
}

/// Drops commands, then lines of text, while the case still differs in a field it first differed in.
fn shrink(
    mut best: GeneratedCase,
    first: Vec<Difference>,
    focus: Option<&[String]>,
    dump_script: &Path,
) -> Shrunk {
    let wanted: BTreeSet<String> = fields_of(&first).into_iter().map(str::to_owned).collect();
    let mut best_diff = first;
    let still = |candidate: &Case| -> Option<Vec<Difference>> {
        match check(candidate, focus, dump_script) {
            Check::Different(differences)
                if fields_of(&differences)
                    .iter()
                    .any(|field| wanted.contains(*field)) =>
            {
                Some(differences)
            }
            _ => None,
        }
    };
    let mut progress = true;
    while progress {
        progress = false;
        for i in (0..best.tokens.len()).rev() {
            let mut tokens = best.tokens.clone();
            tokens.remove(i);
            let mut candidate = best.case.clone();
            candidate.keys = tokens.concat();
            if let Some(differences) = still(&candidate) {
                best = GeneratedCase {
                    case: candidate,
                    tokens,
                };
                best_diff = differences;
                progress = true;
            }
        }
        let mut lines: Vec<String> = best.case.text.split('\n').map(str::to_owned).collect();
        for i in (0..lines.len()).rev() {
            if lines.len() <= 1 {
                break;
            }
            let mut fewer = lines.clone();
            fewer.remove(i);
            let mut candidate = best.case.clone();
            candidate.text = fewer.join("\n");
            if let Some(differences) = still(&candidate) {
                best.case = candidate;
                best_diff = differences;
                lines = fewer;
                progress = true;
            }
        }
    }
    Shrunk {
        case: best.case,
        differences: best_diff,
    }
}

/// Runs `work` on every item, `jobs` at a time.
fn pool<T: Sync>(items: &[T], jobs: usize, work: impl Fn(&T) + Sync) {
    let next = AtomicUsize::new(0);
    thread::scope(|scope| {
        for _ in 0..jobs {
            scope.spawn(|| {
                while let Some(item) = items.get(next.fetch_add(1, Ordering::Relaxed)) {
                    work(item);
                }
            });
        }
    });
}

fn format_difference(d: &Difference) -> String {
    format!("{}: vim {}, engine {}", d.path, d.vim, d.engine)
}

fn difference_json(d: &Difference) -> Value {
    json!({ "path": d.path, "vim": d.vim, "engine": d.engine })
}

/// The case as the keys and settings that make it up, without the options and mappings it leaves unset.
fn case_json(c: &Case, with_family: bool) -> Value {
    let mut fields = Map::new();
    if with_family {
        fields.insert("family".to_owned(), json!(c.family));
    }
    fields.insert("text".to_owned(), json!(c.text));
    fields.insert("keys".to_owned(), json!(c.keys));
    if let Some(options) = &c.options {
        fields.insert("options".to_owned(), Value::Object(options.clone()));
    }
    if let Some(mappings) = &c.mappings {
        fields.insert("mappings".to_owned(), json!(mappings));
    }
    Value::Object(fields)
}

struct Outcome {
    family: &'static str,
    index: usize,
    case: Case,
    differences: Vec<Difference>,
    error: Option<String>,
    shrunk: Option<Shrunk>,
}

impl Outcome {
    fn json(&self) -> Value {
        let mut fields = Map::new();
        fields.insert("family".to_owned(), json!(self.family));
        fields.insert("index".to_owned(), json!(self.index));
        fields.insert("case".to_owned(), case_json(&self.case, true));
        fields.insert(
            "differences".to_owned(),
            self.differences.iter().map(difference_json).collect(),
        );
        if let Some(error) = &self.error {
            fields.insert("error".to_owned(), json!(error));
        }
        if let Some(shrunk) = &self.shrunk {
            fields.insert(
                "shrunk".to_owned(),
                json!({
                    "case": case_json(&shrunk.case, true),
                    "differences": shrunk.differences.iter().map(difference_json).collect::<Vec<_>>(),
                }),
            );
        }
        Value::Object(fields)
    }
}

fn manifest_path(relative: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join(relative)
}

/// Runs each regression case in Vim again and reports any whose recorded state Vim no longer reaches.
fn check_regressions(jobs: usize, dump_script: &Path) -> ExitCode {
    let raw = fs::read_to_string(manifest_path("parity/regressions.json"))
        .expect("read regressions.json");
    let regressions: Vec<Regression> = serde_json::from_str(&raw).expect("parse regressions");
    let stale = AtomicUsize::new(0);
    pool(&regressions, jobs, |r| {
        let c = Case {
            family: "regression".to_owned(),
            text: r.text.clone(),
            keys: r.keys.clone(),
            options: r.options.clone(),
            mappings: r.mappings.clone(),
        };
        let problem = match run_vim(&c, &run_engine(&c).commands, dump_script) {
            Err(error) => Some(error),
            Ok(vim) => {
                let differences = within(
                    compare(&r.vim, &like_recorded(&r.vim, vim)),
                    r.fields.as_deref(),
                );
                (!differences.is_empty()).then(|| {
                    differences
                        .iter()
                        .map(format_difference)
                        .collect::<Vec<_>>()
                        .join("; ")
                })
            }
        };
        if let Some(problem) = problem {
            stale.fetch_add(1, Ordering::Relaxed);
            println!("{}: {problem}", r.name);
        }
    });
    let stale = stale.load(Ordering::Relaxed);
    println!(
        "{} of {} regression cases still match Vim",
        regressions.len() - stale,
        regressions.len()
    );
    if stale == 0 {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    }
}

/// `text`, a block of JSON, with each line after the first indented by `spaces`.
fn indented(text: &str, spaces: usize) -> String {
    text.replace('\n', &format!("\n{}", " ".repeat(spaces)))
}

/// Adds a case that now matches Vim to the regression cases, with the state Vim reached.
fn record(name: &str, c: &Case, vim: &State, fields: Option<&[String]>) -> Result<(), String> {
    let path = manifest_path("parity/regressions.json");
    let existing =
        fs::read_to_string(&path).map_err(|e| format!("read {}: {e}", path.display()))?;
    let mut entry = vec![
        format!("\"name\": {}", json!(name)),
        format!("\"text\": {}", json!(c.text)),
        format!("\"keys\": {}", json!(c.keys)),
    ];
    if let Some(options) = &c.options {
        let text = serde_json::to_string_pretty(options).map_err(|e| e.to_string())?;
        entry.push(format!("\"options\": {}", indented(&text, 2)));
    }
    if let Some(mappings) = &c.mappings {
        let text = serde_json::to_string_pretty(mappings).map_err(|e| e.to_string())?;
        entry.push(format!("\"mappings\": {}", indented(&text, 2)));
    }
    if let Some(fields) = fields {
        entry.push(format!("\"fields\": {}", json!(fields)));
    }
    let state = serde_json::to_string_pretty(vim).map_err(|e| e.to_string())?;
    entry.push(format!("\"vim\": {}", indented(&state, 2)));
    let body = indented(&entry.join(",\n"), 2);
    let end = existing
        .trim_end()
        .strip_suffix(']')
        .ok_or("regressions.json does not end with a list")?
        .trim_end();
    let separator = if end.ends_with('[') { "" } else { "," };
    let updated = format!("{end}{separator}\n  {{\n    {body}\n  }}\n]\n");
    fs::write(&path, updated).map_err(|e| format!("write {}: {e}", path.display()))?;
    println!("recorded {name}");
    Ok(())
}

/// Runs one case given as JSON on both sides and prints how they differ.
fn run_one_case(raw: &str, args: &Args, dump_script: &Path) -> ExitCode {
    let mut c: Case = match serde_json::from_str(raw) {
        Ok(c) => c,
        Err(error) => {
            eprintln!("--case is not a case: {error}");
            return ExitCode::from(2);
        }
    };
    if c.family.is_empty() {
        "case".clone_into(&mut c.family);
    }
    let engine = run_engine(&c);
    let vim = run_vim(&c, &engine.commands, dump_script);
    if args.show {
        let side = |outcome: &Result<State, String>| match outcome {
            Ok(state) => json!({ "state": state }),
            Err(error) => json!({ "error": error }),
        };
        let shown = json!({ "vim": side(&vim), "engine": side(&engine.outcome) });
        println!(
            "{}",
            serde_json::to_string_pretty(&shown).unwrap_or_default()
        );
    }
    let (vim, engine) = match (vim, engine.outcome) {
        (Ok(vim), Ok(engine)) => (vim, engine),
        (vim, engine) => {
            println!(
                "{} {}",
                vim.err().map_or(String::new(), |e| format!("vim: {e}")),
                engine.err().unwrap_or_default()
            );
            return ExitCode::FAILURE;
        }
    };
    let differences = within(compare(&vim, &engine), args.fields.as_deref());
    if let (Some(name), true) = (&args.record, differences.is_empty()) {
        return match record(name, &c, &vim, args.fields.as_deref()) {
            Ok(()) => ExitCode::SUCCESS,
            Err(error) => {
                eprintln!("{error}");
                ExitCode::FAILURE
            }
        };
    }
    if differences.is_empty() {
        println!("same");
        return ExitCode::SUCCESS;
    }
    for d in &differences {
        println!("{}", format_difference(d));
    }
    ExitCode::FAILURE
}

fn main() -> ExitCode {
    let args: Vec<String> = env::args().skip(1).collect();
    let args = match parse_args(&args) {
        Ok(args) => args,
        Err(error) => {
            eprintln!("parity: {error}");
            return ExitCode::from(2);
        }
    };
    let dump_script = manifest_path("parity/dump.vim");
    if args.check_regressions {
        return check_regressions(args.jobs, &dump_script);
    }
    if let Some(raw) = &args.case {
        return run_one_case(raw, &args, &dump_script);
    }
    run_families(&args, &dump_script)
}

/// Runs the generated cases of each family on both sides and reports the ones that differ in an unknown way.
fn run_families(args: &Args, dump_script: &Path) -> ExitCode {
    let focus = args.focus.as_deref();
    let selected: Vec<&'static str> = FAMILIES
        .iter()
        .copied()
        .filter(|family| args.families.is_empty() || args.families.iter().any(|f| f == family))
        .collect();
    let work: Vec<(&'static str, usize)> = selected
        .iter()
        .flat_map(|&family| (0..args.count).map(move |index| (family, index)))
        .collect();
    let outcomes: Mutex<Vec<Outcome>> = Mutex::new(Vec::new());
    let known: Mutex<BTreeMap<(&str, &str), usize>> = Mutex::new(BTreeMap::new());
    let started = Instant::now();
    pool(&work, args.jobs, |&(family, index)| {
        let generated = generate_case(family, args.seed, index);
        let (differences, error) = match check(&generated.case, focus, dump_script) {
            Check::Same => return,
            Check::Different(differences) => (differences, None),
            Check::Failed(error) => (Vec::new(), Some(error)),
        };
        let mut reason = None;
        let mut small = None;
        if error.is_none() {
            reason = explain(&generated.case, &differences);
            if reason.is_none() {
                let shrunk = shrink(generated.clone(), differences.clone(), focus, dump_script);
                reason = explain(&shrunk.case, &shrunk.differences);
                small = Some(shrunk);
            }
        }
        if let Some(reason) = reason {
            *known.lock().unwrap().entry((family, reason)).or_insert(0) += 1;
            return;
        }
        outcomes.lock().unwrap().push(Outcome {
            family,
            index,
            case: generated.case,
            differences,
            error,
            shrunk: small,
        });
    });
    let mut outcomes = outcomes.into_inner().unwrap();
    let known = known.into_inner().unwrap();
    outcomes.sort_by_key(|o| (o.family, o.index));

    let shrunk: Vec<(&Outcome, &Case, &[Difference])> = selected
        .iter()
        .flat_map(|&family| {
            outcomes
                .iter()
                .filter(move |o| o.family == family)
                .take(args.shrink)
        })
        .map(|o| match &o.shrunk {
            Some(small) => (o, &small.case, small.differences.as_slice()),
            None => (o, &o.case, o.differences.as_slice()),
        })
        .collect();

    println!(
        "vim parity: seed {}, {} cases per family, {:.1}s",
        args.seed,
        args.count,
        started.elapsed().as_secs_f64()
    );
    for &family in &selected {
        let failed = outcomes.iter().filter(|o| o.family == family).count();
        let known_count: usize = known
            .iter()
            .filter(|((known_family, _), _)| *known_family == family)
            .map(|(_, n)| n)
            .sum();
        let same = args.count.saturating_sub(failed + known_count);
        println!("  {family:<12} {same:>5} same  {known_count:>4} known  {failed:>4} different");
    }
    for ((family, reason), n) in &known {
        println!("  known: {family}: {reason} ({n})");
    }
    for &(o, case, differences) in &shrunk {
        println!("\n{} #{}: {}", o.family, o.index, case_json(case, false));
        if let Some(error) = &o.error {
            let head: Vec<&str> = error.lines().take(4).collect();
            println!("  {}", head.join("\n  "));
        }
        for d in differences {
            println!("  {}", format_difference(d));
        }
    }
    let report = json!({
        "seed": args.seed,
        "count": args.count,
        "outcomes": outcomes.iter().map(Outcome::json).collect::<Vec<_>>(),
    });
    if let Some(dir) = args.report.parent() {
        let _ = fs::create_dir_all(dir);
    }
    if let Err(error) = fs::write(
        &args.report,
        serde_json::to_string_pretty(&report).unwrap_or_default(),
    ) {
        eprintln!("parity: could not write {}: {error}", args.report.display());
    }
    if outcomes.is_empty() {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    }
}
