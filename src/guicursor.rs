//! The 'guicursor' option: which cursor each mode gets.

use std::cell::RefCell;
use std::collections::HashMap;
use std::fmt;
use std::sync::Arc;

/// The modes 'guicursor' gives a cursor to, by Vim's names for them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum CursorMode {
    Normal,
    Visual,
    VisualExclusive,
    OperatorPending,
    Insert,
    Replace,
    Command,
    CommandInsert,
    CommandReplace,
    ShowMatch,
    Terminal,
}

impl CursorMode {
    pub const ALL: [Self; 11] = [
        Self::Normal,
        Self::Visual,
        Self::VisualExclusive,
        Self::OperatorPending,
        Self::Insert,
        Self::Replace,
        Self::Command,
        Self::CommandInsert,
        Self::CommandReplace,
        Self::ShowMatch,
        Self::Terminal,
    ];

    /// Vim's name for the mode in 'guicursor'.
    pub const fn name(self) -> &'static str {
        match self {
            Self::Normal => "n",
            Self::Visual => "v",
            Self::VisualExclusive => "ve",
            Self::OperatorPending => "o",
            Self::Insert => "i",
            Self::Replace => "r",
            Self::Command => "c",
            Self::CommandInsert => "ci",
            Self::CommandReplace => "cr",
            Self::ShowMatch => "sm",
            Self::Terminal => "t",
        }
    }

    pub fn from_name(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|mode| mode.name() == name)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CursorShape {
    Block,
    Line,
    Underline,
}

/// Blink times in milliseconds: the wait before blinking starts, and how long the cursor shows and hides.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CursorBlink {
    pub wait: u64,
    pub on: u64,
    pub off: u64,
}

/// How the cursor looks in one mode. `percentage` is the share of the cell a `Line` or `Underline` cursor covers.
/// `group` names the highlight group whose background colours the cursor, which a host looks up in its theme.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CursorStyle {
    pub shape: CursorShape,
    pub percentage: u64,
    pub blink: Option<CursorBlink>,
    pub group: Option<Arc<str>>,
}

/// Why a 'guicursor' value is invalid, with Vim's message.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GuicursorError {
    MissingColon,
    IllegalMode,
    DigitExpected,
    IllegalPercentage,
}

impl fmt::Display for GuicursorError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::MissingColon => "E545: Missing colon",
            Self::IllegalMode => "E546: Illegal mode",
            Self::DigitExpected => "E548: Digit expected",
            Self::IllegalPercentage => "E549: Illegal percentage",
        })
    }
}

impl std::error::Error for GuicursorError {}

/// What the entries of a 'guicursor' value set for one mode.
#[derive(Debug, Clone, Default)]
struct Parts {
    shape: Option<CursorShape>,
    percentage: Option<u64>,
    wait: Option<u64>,
    on: Option<u64>,
    off: Option<u64>,
    group: Option<Arc<str>>,
}

impl Parts {
    fn merge(&mut self, later: &Self) {
        self.shape = later.shape.or(self.shape);
        self.percentage = later.percentage.or(self.percentage);
        self.wait = later.wait.or(self.wait);
        self.on = later.on.or(self.on);
        self.off = later.off.or(self.off);
        if later.group.is_some() {
            self.group.clone_from(&later.group);
        }
    }
}

type ByMode = HashMap<CursorMode, Parts>;

fn parse_digits(digits: &str) -> Result<u64, GuicursorError> {
    if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return Err(GuicursorError::DigitExpected);
    }
    Ok(digits.parse().unwrap_or(u64::MAX))
}

fn parse_arg(arg: &str, parts: &mut Parts) -> Result<(), GuicursorError> {
    if arg == "block" {
        parts.shape = Some(CursorShape::Block);
    } else if let Some((shape, digits)) = arg
        .strip_prefix("ver")
        .map(|digits| (CursorShape::Line, digits))
        .or_else(|| {
            arg.strip_prefix("hor")
                .map(|digits| (CursorShape::Underline, digits))
        })
    {
        let percentage = parse_digits(digits)?;
        if !(1..=100).contains(&percentage) {
            return Err(GuicursorError::IllegalPercentage);
        }
        parts.shape = Some(shape);
        parts.percentage = Some(percentage);
    } else if let Some(timed) = arg.strip_prefix("blink") {
        let (slot, digits) = if let Some(digits) = timed.strip_prefix("wait") {
            (&mut parts.wait, digits)
        } else if let Some(digits) = timed.strip_prefix("on") {
            (&mut parts.on, digits)
        } else if let Some(digits) = timed.strip_prefix("off") {
            (&mut parts.off, digits)
        } else {
            parts.group = arg.split('/').next().map(Arc::from);
            return Ok(());
        };
        *slot = Some(parse_digits(digits)?);
    } else if !arg.is_empty() {
        parts.group = arg.split('/').next().map(Arc::from);
    }
    Ok(())
}

/// Parses a 'guicursor' value into the parts each mode sets.
fn parse(value: &str) -> Result<ByMode, GuicursorError> {
    let mut by_mode = ByMode::new();
    for entry in value.split(',').filter(|entry| !entry.is_empty()) {
        let (names, args) = entry.split_once(':').ok_or(GuicursorError::MissingColon)?;
        let names: Vec<&str> = names.split('-').collect();
        let mut targets = Vec::new();
        for name in &names {
            if *name == "a" {
                continue;
            }
            targets.push(CursorMode::from_name(name).ok_or(GuicursorError::IllegalMode)?);
        }
        if names.contains(&"a") {
            targets = CursorMode::ALL.to_vec();
        }
        let mut parts = Parts::default();
        for arg in args.split('-') {
            parse_arg(arg, &mut parts)?;
        }
        for mode in targets {
            by_mode.entry(mode).or_default().merge(&parts);
        }
    }
    Ok(by_mode)
}

/// Whether `value` is a valid 'guicursor', or the error Vim gives for it.
pub fn check_guicursor(value: &str) -> Result<(), GuicursorError> {
    parse(value).map(drop)
}

thread_local! {
    static CACHED: RefCell<Option<(String, ByMode)>> = const { RefCell::new(None) };
}

/// The cursor 'guicursor' gives `mode`. A mode it leaves out gets a block, and the cursor blinks only when all three
/// blink times are set and none is zero, as in Vim. An invalid value gives every mode a block.
pub fn cursor_style(guicursor: &str, mode: CursorMode) -> CursorStyle {
    let parts = CACHED.with_borrow_mut(|cached| {
        if cached.as_ref().is_none_or(|(value, _)| value != guicursor) {
            *cached = Some((guicursor.to_owned(), parse(guicursor).unwrap_or_default()));
        }
        cached
            .as_ref()
            .and_then(|(_, by_mode)| by_mode.get(&mode).cloned())
            .unwrap_or_default()
    });
    let shape = parts.shape.unwrap_or(CursorShape::Block);
    let (wait, on, off) = (
        parts.wait.unwrap_or(0),
        parts.on.unwrap_or(0),
        parts.off.unwrap_or(0),
    );
    CursorStyle {
        shape,
        percentage: if shape == CursorShape::Block {
            100
        } else {
            parts.percentage.unwrap_or(100)
        },
        blink: (wait > 0 && on > 0 && off > 0).then_some(CursorBlink { wait, on, off }),
        group: parts.group,
    }
}
