//! Parsing of the `:map` family of commands.

use std::fmt;

use crate::keymap::{MapModes, UnknownMapMode, parse_map_modes};
use crate::keys::{Key, NopNotation, parse_keys_with, text_to_keys};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MapCommandKind {
    Map,
    Noremap,
    Unmap,
    Mapclear,
}

/// A `:map` family command line, split into the command and its argument, with the command after a `|` left over.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MapCommand {
    pub kind: MapCommandKind,
    pub modes: MapModes,
    pub arg: String,
    /// The command after an unescaped `|`, which the host runs next.
    pub next: Option<String>,
}

/// Each `:map` family command, with the length of its shortest abbreviation in Vim's command table (`ex_cmds.h`).
const COMMANDS: &[(&str, usize)] = &[
    ("map", 3),
    ("noremap", 2),
    ("unmap", 3),
    ("mapclear", 4),
    ("nmap", 2),
    ("nnoremap", 2),
    ("nunmap", 3),
    ("nmapclear", 5),
    ("vmap", 2),
    ("vnoremap", 2),
    ("vunmap", 2),
    ("vmapclear", 5),
    ("xmap", 2),
    ("xnoremap", 2),
    ("xunmap", 2),
    ("xmapclear", 5),
    ("smap", 4),
    ("snoremap", 4),
    ("sunmap", 4),
    ("smapclear", 5),
    ("omap", 2),
    ("onoremap", 3),
    ("ounmap", 2),
    ("omapclear", 5),
    ("imap", 2),
    ("inoremap", 3),
    ("iunmap", 2),
    ("imapclear", 5),
    ("lmap", 2),
    ("lnoremap", 2),
    ("lunmap", 2),
    ("lmapclear", 5),
    ("cmap", 2),
    ("cnoremap", 3),
    ("cunmap", 2),
    ("cmapclear", 5),
    ("tmap", 3),
    ("tnoremap", 3),
    ("tunmap", 5),
    ("tmapclear", 5),
];

const BANG_COMMANDS: &[&str] = &["map", "noremap", "unmap", "mapclear"];

/// An error with Vim's message, which the engine shows as `:map` fails.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MapCommandError(pub String);

impl MapCommandError {
    fn new(message: &str) -> Self {
        Self(message.to_owned())
    }
}

impl fmt::Display for MapCommandError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for MapCommandError {}

impl From<UnknownMapMode> for MapCommandError {
    fn from(error: UnknownMapMode) -> Self {
        Self(error.to_string())
    }
}

/// The length in bytes of the range at the start of `text`: line numbers, `.`, `$`, `%`, marks, offsets, `,`, `;` and white
/// space.
fn range_len(text: &str) -> usize {
    let mut rest = text;
    loop {
        let mut chars = rest.chars();
        let consumed = match chars.next() {
            Some(c) if c.is_ascii_digit() => {
                rest.len() - rest.trim_start_matches(|c: char| c.is_ascii_digit()).len()
            }
            Some('.' | '$' | '%' | ',' | ';') => 1,
            Some('\'') => match chars.next() {
                Some(mark) if mark != '\n' => 1 + mark.len_utf8(),
                _ => break,
            },
            Some('+' | '-') => {
                let digits = &rest[1..];
                1 + digits.len()
                    - digits
                        .trim_start_matches(|c: char| c.is_ascii_digit())
                        .len()
            }
            Some(c) if c.is_whitespace() => c.len_utf8(),
            _ => break,
        };
        rest = &rest[consumed..];
    }
    text.len() - rest.len()
}

/// Recognises a `:map` family command line, as Vim's `do_one_cmd()` does for these commands: a range is refused, `!` is
/// accepted only by the commands without a mode letter, and the argument runs to an unescaped `|`. `None` for any
/// other command.
pub fn parse_map_command(text: &str) -> Result<Option<MapCommand>, MapCommandError> {
    let start = text.len()
        - text
            .trim_start_matches(|c: char| c.is_whitespace() || c == ':')
            .len();
    let range = &text[start..][..range_len(&text[start..])];
    let rest = &text[start + range.len()..];
    let name_len = rest.bytes().take_while(u8::is_ascii_lowercase).count();
    let name = &rest[..name_len];
    if name.is_empty() {
        return Ok(None);
    }
    let Some(&(full, _)) = COMMANDS
        .iter()
        .find(|&&(full, shortest)| name.len() >= shortest && full.starts_with(name))
    else {
        return Ok(None);
    };
    if !range.trim().is_empty() {
        return Err(MapCommandError::new("E481: No range allowed"));
    }
    let mut after = &rest[name.len()..];
    let bang = after.starts_with('!');
    let takes_bang = BANG_COMMANDS.contains(&full);
    if bang {
        if !takes_bang {
            return Err(MapCommandError::new("E477: No ! allowed"));
        }
        after = &after[1..];
    }
    let (letter, base) = if takes_bang {
        ("", full)
    } else {
        full.split_at(1)
    };
    let kind = match base {
        "mapclear" => MapCommandKind::Mapclear,
        "noremap" => MapCommandKind::Noremap,
        "unmap" => MapCommandKind::Unmap,
        _ => MapCommandKind::Map,
    };
    let modes = parse_map_modes(if bang { "!" } else { letter })?;
    let (arg, next) = split_bar(after, kind == MapCommandKind::Mapclear);
    let arg = if kind == MapCommandKind::Mapclear {
        arg.trim().to_owned()
    } else {
        arg.trim_start().to_owned()
    };
    Ok(Some(MapCommand {
        kind,
        modes,
        arg,
        next,
    }))
}

/// Splits an argument at the first `|` that is not escaped, as `separate_nextcmd()` does: `CTRL-V` keeps the character
/// after it, and a backslash before `|` is dropped to keep the `|`. `comments` lets `"` start a comment, as it does for
/// `:mapclear` but not for the commands that take keys.
fn split_bar(text: &str, comments: bool) -> (String, Option<String>) {
    let mut arg = String::new();
    let mut chars = text.char_indices();
    while let Some((i, ch)) = chars.next() {
        if ch == '\x16' {
            arg.push(ch);
            if let Some((_, next)) = chars.next() {
                arg.push(next);
            }
        } else if ch == '|' || ch == '\n' || (comments && ch == '"') {
            if ch == '|' && arg.ends_with('\\') {
                arg.pop();
                arg.push('|');
                continue;
            }
            let next = (ch != '"').then(|| text[i + ch.len_utf8()..].to_owned());
            return (arg, next);
        } else {
            arg.push(ch);
        }
    }
    (arg, None)
}

/// The arguments of a `:map` command: its flags, the keys and the right-hand side.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MapArguments {
    pub buffer: bool,
    pub nowait: bool,
    pub silent: bool,
    pub script: bool,
    pub expr: bool,
    pub unique: bool,
    /// The keys as typed, before key notation is read.
    pub lhs: String,
    pub rhs: String,
}

const fn is_blank(c: char) -> bool {
    c == ' ' || c == '\t'
}

/// Reads the special arguments `<buffer>`, `<nowait>`, `<silent>`, `<special>`, `<script>`, `<expr>` and `<unique>` in
/// any order, then the keys, which end at white space unless `CTRL-V` escapes it, and the right-hand side after them, as
/// `do_map()` does. For `:unmap` the keys run to the end, white space and all.
pub fn parse_map_arguments(arg: &str, unmap: bool) -> MapArguments {
    let mut flags = MapArguments::default();
    let mut text = arg;
    'special: loop {
        for name in [
            "buffer", "nowait", "silent", "special", "script", "expr", "unique",
        ] {
            let Some(rest) = text
                .strip_prefix('<')
                .and_then(|rest| rest.strip_prefix(name))
                .and_then(|rest| rest.strip_prefix('>'))
            else {
                continue;
            };
            match name {
                "buffer" => flags.buffer = true,
                "nowait" => flags.nowait = true,
                "silent" => flags.silent = true,
                "script" => flags.script = true,
                "expr" => flags.expr = true,
                "unique" => flags.unique = true,
                _ => {}
            }
            text = rest.trim_start_matches(is_blank);
            continue 'special;
        }
        break;
    }
    let mut end = 0;
    let mut chars = text.chars().peekable();
    while let Some(&ch) = chars.peek() {
        if !unmap && is_blank(ch) {
            break;
        }
        chars.next();
        end += ch.len_utf8();
        if ch == '\x16'
            && let Some(escaped) = chars.next()
        {
            end += escaped.len_utf8();
        }
    }
    text[..end].clone_into(&mut flags.lhs);
    text[end..]
        .trim_start_matches(is_blank)
        .clone_into(&mut flags.rhs);
    flags
}

/// Reads the keys of a `:map` argument, as `replace_termcodes()` does: key notation, the control characters `CTRL-V`
/// typed into the command line, and `CTRL-V` before a character to take it as it is. In a right-hand side, `<Nop>` is
/// only special as the whole of it.
pub fn map_keys_from_text(
    text: &str,
    leader: &str,
    rhs: bool,
) -> Result<Vec<Key>, MapCommandError> {
    if text.to_lowercase().contains("<sid>") {
        return Err(MapCommandError::new(
            "E81: Using <SID> not in a script context",
        ));
    }
    if rhs && text.eq_ignore_ascii_case("<nop>") {
        return Ok(Vec::new());
    }
    let nop = if rhs {
        NopNotation::Literal
    } else {
        NopNotation::Empty
    };
    let mut keys = Vec::new();
    let mut segment = String::new();
    let flush = |segment: &mut String, keys: &mut Vec<Key>| {
        for key in parse_keys_with(segment, leader, nop) {
            if key.single_char().is_some() {
                keys.extend(text_to_keys(key.as_str()));
            } else {
                keys.push(key);
            }
        }
        segment.clear();
    };
    let mut chars = text.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == '\x16'
            && let Some(literal) = chars.next()
        {
            flush(&mut segment, &mut keys);
            keys.extend(text_to_keys(literal.encode_utf8(&mut [0; 4])));
        } else {
            segment.push(ch);
        }
    }
    flush(&mut segment, &mut keys);
    Ok(keys)
}

/// How many bytes Vim keeps for `keys`, whose left-hand side may take at most 50 (`MAXMAPLEN`).
pub fn vim_key_bytes(keys: &[Key]) -> usize {
    keys.iter()
        .map(|key| {
            let text = key.as_str();
            if let Some(ch) = key.single_char() {
                ch.len_utf8()
            } else if is_literal_ctrl_key(text) || matches!(text, "<Esc>" | "<CR>" | "<Tab>") {
                1
            } else if is_modified_key(text) {
                6
            } else {
                3
            }
        })
        .sum()
}

fn is_literal_ctrl_key(text: &str) -> bool {
    text.strip_prefix("<C-")
        .and_then(|rest| rest.strip_suffix('>'))
        .is_some_and(|inner| {
            matches!(
                inner.as_bytes(),
                [b'a'..=b'z' | b'@' | b'\\' | b']' | b'^' | b'_']
            )
        })
}

fn is_modified_key(text: &str) -> bool {
    matches!(text.as_bytes(), [b'<', b'S' | b'C' | b'M' | b'A', b'-', ..])
}
