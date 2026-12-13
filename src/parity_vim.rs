//! Runs a parity case in a fresh Vim and reads back the state `parity/dump.vim` writes.

use std::env;
use std::fmt::Write as _;
use std::fs;
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::thread;
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use crate::keys::{Key, keys_to_text};
use crate::options::OptionValue;
use crate::parity::{Case, State, case_keys, case_options};

const VIM_ONLY_OPTIONS: &[&str] = &[
    "lines=33",
    "columns=80",
    "laststatus=1",
    "cmdheight=10",
    "nomore",
    "shortmess+=I",
    "timeout",
    "ttimeout",
    "ttimeoutlen=0",
    "noesckeys",
    "backspace=indent,eol,start",
    "belloff=all",
];

fn vim_option_commands(c: &Case) -> Vec<String> {
    let mut out: Vec<String> = VIM_ONLY_OPTIONS.iter().map(|&s| s.to_owned()).collect();
    for (name, val) in case_options(c) {
        let entry = match val {
            OptionValue::Bool(true) => name,
            OptionValue::Bool(false) => format!("no{name}"),
            OptionValue::Num(n) => format!("{name}={n}"),
            OptionValue::Str(s) => {
                let mut esc = String::with_capacity(s.len());
                for ch in s.chars() {
                    if matches!(ch, ' ' | '\\' | '|' | '"') {
                        esc.push('\\');
                    }
                    esc.push(ch);
                }
                format!("{name}={esc}")
            }
        };
        out.push(entry);
    }
    out
}

fn vim_mapping_commands(c: &Case) -> Vec<String> {
    let mut out = Vec::new();
    if let Some(maps) = &c.mappings {
        for m in maps {
            for mode in m.modes.chars() {
                let kind = if m.noremap { "noremap" } else { "map" };
                out.push(format!("{mode}{kind} {} {}", m.lhs, m.rhs));
            }
        }
    }
    out
}

fn vim_key_chunks(keys: &[Key], commands: &[usize]) -> Vec<String> {
    let escaped: Vec<String> = keys
        .iter()
        .map(|k| {
            if k.single_char().is_some() {
                match k.as_str() {
                    "\\" => "\\\\".to_owned(),
                    "\"" => "\\\"".to_owned(),
                    s => s.to_owned(),
                }
            } else {
                format!("\\{}", k.as_str())
            }
        })
        .collect();
    let mut chunks = Vec::new();
    let mut i = 0;
    for &n in commands {
        let end = (i + n).min(escaped.len());
        chunks.push(escaped[i..end].concat());
        i = end;
    }
    while i < escaped.len() {
        chunks.push(escaped[i].clone());
        i += 1;
    }
    if chunks.is_empty() {
        chunks.push(String::new());
    }
    chunks
}

/// Vim's names for the special keys it stores in registers as `K_SPECIAL` and two bytes.
fn special_key_name(code: (u8, u8)) -> Option<&'static str> {
    match code {
        (b'k', b'b') => Some("<BS>"),
        (b'k', b'D') => Some("<Del>"),
        (b'k', b'I') => Some("<Insert>"),
        (b'k', b'u') => Some("<Up>"),
        (b'k', b'd') => Some("<Down>"),
        (b'k', b'l') => Some("<Left>"),
        (b'k', b'r') => Some("<Right>"),
        (b'k', b'h') => Some("<Home>"),
        (b'@', b'7') => Some("<End>"),
        (b'k', b'P') => Some("<PageUp>"),
        (b'k', b'N') => Some("<PageDown>"),
        (b'#', b'4') => Some("<S-Left>"),
        (b'%', b'i') => Some("<S-Right>"),
        (b'k', b'B') => Some("<S-Tab>"),
        _ => None,
    }
}

/// How many continuation bytes follow a UTF-8 lead byte.
fn utf8_continuations(lead: u8) -> usize {
    if lead >= 0xf0 {
        3
    } else if lead >= 0xe0 {
        2
    } else {
        1
    }
}

/// Turns register bytes holding Vim's special key codes into the engine's encoding of the same keys.
pub fn decode_vim_bytes(bytes: &[u8]) -> String {
    let mut pending: Vec<u8> = Vec::new();
    let mut text = String::new();
    let mut continuations = 0;
    let mut i = 0;
    while i < bytes.len() {
        let byte = bytes[i];
        let code = bytes
            .get(i + 1)
            .zip(bytes.get(i + 2))
            .map(|(&a, &b)| (a, b));
        let escaped = byte == 0x80 && code == Some((0xfe, b'X'));
        if byte != 0x80 || code.is_none() || escaped || continuations > 0 {
            pending.push(byte);
            if escaped {
                i += 2;
            }
            continuations = if byte >= 0xc0 {
                utf8_continuations(byte)
            } else if byte >= 0x80 {
                continuations.saturating_sub(1)
            } else {
                0
            };
            i += 1;
            continue;
        }
        i += 3;
        if code == Some((0xfd, b'5')) {
            continue;
        }
        text.push_str(&String::from_utf8_lossy(&pending));
        pending.clear();
        if let Some(name) = code.and_then(special_key_name) {
            text.push_str(&keys_to_text(&[Key::from(name)]));
        } else {
            let (first, second) = code.unwrap_or_default();
            let _ = write!(
                text,
                "<special {}{}>",
                char::from(first),
                char::from(second)
            );
        }
    }
    text.push_str(&String::from_utf8_lossy(&pending));
    text
}

static TMP_SEQ: AtomicUsize = AtomicUsize::new(0);

pub fn run_vim(c: &Case, commands: &[usize], dump_script: &Path) -> Result<State, String> {
    let id = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let dir = env::temp_dir().join(format!("vim-rs-parity-{}-{id}", std::process::id()));
    fs::create_dir_all(&dir).map_err(|e| format!("mkdir: {e}"))?;
    let res = (|| -> Result<State, String> {
        let text_file = dir.join("text");
        let case_file = dir.join("case.json");
        let out_file = dir.join("state.json");
        let content = if c.text.is_empty() {
            String::new()
        } else {
            format!("{}\n", c.text)
        };
        fs::write(&text_file, content).map_err(|e| format!("write text: {e}"))?;
        let payload = json!({
            "vimOptions": vim_option_commands(c),
            "vimMappings": vim_mapping_commands(c),
            "vimKeys": vim_key_chunks(&case_keys(c), commands),
        });
        fs::write(&case_file, payload.to_string()).map_err(|e| format!("write case: {e}"))?;
        let vim_bin = env::var("PARITY_VIM").unwrap_or_else(|_| "vim".to_owned());
        let cmd_expr = format!(
            "let g:parity_case = '{}' | let g:parity_out = '{}'",
            case_file.display(),
            out_file.display()
        );
        let mut child = Command::new(vim_bin)
            .args(["-u", "NONE", "-N", "-i", "NONE", "-n", "--not-a-term"])
            .args(["--cmd", &cmd_expr])
            .arg("-S")
            .arg(dump_script)
            .arg(&text_file)
            .current_dir(&dir)
            .env("TERM", "dumb")
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|e| format!("spawn vim: {e}"))?;

        let deadline = Instant::now() + Duration::from_secs(10);
        let status = loop {
            match child.try_wait() {
                Ok(Some(s)) => break s,
                Ok(None) => {
                    if Instant::now() >= deadline {
                        let _ = child.kill();
                        let _ = child.wait();
                        return Err("Vim kept waiting for input".to_owned());
                    }
                    thread::sleep(Duration::from_millis(2));
                }
                Err(e) => return Err(format!("wait vim: {e}")),
            }
        };
        let raw = fs::read_to_string(&out_file)
            .map_err(|_| format!("Vim exited with {:?} without output", status.code()))?;
        let mut parsed: Value = serde_json::from_str(&raw).map_err(|e| format!("json: {e}"))?;
        if let Some(obj) = parsed.as_object_mut() {
            obj.remove("stuck");
            if let Some(regs) = obj.get_mut("registers").and_then(Value::as_object_mut) {
                for val in regs.values_mut() {
                    if let Some(reg_obj) = val.as_object_mut()
                        && let Some(bytes_val) = reg_obj.remove("bytes")
                        && let Some(arr) = bytes_val.as_array()
                    {
                        let bytes: Vec<u8> = arr
                            .iter()
                            .filter_map(|v| v.as_u64().map(|n| n as u8))
                            .collect();
                        reg_obj.insert("text".to_owned(), Value::String(decode_vim_bytes(&bytes)));
                    }
                }
            }
        }
        serde_json::from_value::<State>(parsed).map_err(|e| format!("decode State: {e}"))
    })();
    let _ = fs::remove_dir_all(&dir);
    res
}
