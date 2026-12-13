use std::borrow::Cow;
use std::collections::HashMap;
use std::sync::{LazyLock, RwLock};

use smol_str::SmolStr;

use crate::guicursor::check_guicursor;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OptionValue {
    Bool(bool),
    Num(i64),
    Str(String),
}

impl From<bool> for OptionValue {
    fn from(v: bool) -> Self {
        Self::Bool(v)
    }
}

impl From<i64> for OptionValue {
    fn from(v: i64) -> Self {
        Self::Num(v)
    }
}

impl From<usize> for OptionValue {
    fn from(v: usize) -> Self {
        Self::Num(v as i64)
    }
}

impl From<i32> for OptionValue {
    fn from(v: i32) -> Self {
        Self::Num(i64::from(v))
    }
}

impl From<&str> for OptionValue {
    fn from(v: &str) -> Self {
        Self::Str(v.to_owned())
    }
}

impl From<String> for OptionValue {
    fn from(v: String) -> Self {
        Self::Str(v)
    }
}

/// Gives Vim's message when a value is invalid, so neither `:set` nor `set` takes it.
pub type OptionCheck = fn(&OptionValue) -> Result<(), String>;

#[derive(Debug, Clone)]
pub struct OptionSpec {
    pub name: String,
    pub short: Option<String>,
    pub default: OptionValue,
    /// Accepted so existing vimrc files load, but has no effect.
    pub inert: bool,
    pub check: Option<OptionCheck>,
}

fn check_range(value: &OptionValue, low: i64, high: i64) -> Result<(), String> {
    match value {
        OptionValue::Num(n) if (low..=high).contains(n) => Ok(()),
        _ => Err("E474: Invalid argument".to_owned()),
    }
}

fn check_iminsert(value: &OptionValue) -> Result<(), String> {
    check_range(value, 0, 2)
}

fn check_imsearch(value: &OptionValue) -> Result<(), String> {
    check_range(value, -1, 2)
}

fn check_guicursor_value(value: &OptionValue) -> Result<(), String> {
    let text = match value {
        OptionValue::Str(s) => s.clone(),
        OptionValue::Bool(b) => b.to_string(),
        OptionValue::Num(n) => n.to_string(),
    };
    check_guicursor(&text).map_err(|error| error.to_string())
}

/// The check of a built-in option, by either of its names.
fn builtin_check(name: &str) -> Option<OptionCheck> {
    match name {
        "iminsert" | "imi" => Some(check_iminsert),
        "imsearch" | "ims" => Some(check_imsearch),
        "guicursor" | "gcr" => Some(check_guicursor_value),
        _ => None,
    }
}

struct Registry {
    specs: Vec<OptionSpec>,
    by_name: HashMap<String, usize>,
}

fn spec(name: &str, short: Option<&str>, default: impl Into<OptionValue>) -> OptionSpec {
    OptionSpec {
        name: name.to_owned(),
        short: short.map(str::to_owned),
        default: default.into(),
        inert: false,
        check: builtin_check(name),
    }
}

static REGISTRY: LazyLock<RwLock<Registry>> = LazyLock::new(|| {
    let mut specs = vec![
        spec("number", Some("nu"), true),
        spec("relativenumber", Some("rnu"), true),
        spec("cursorline", Some("cul"), true),
        spec("wrap", None, false),
        spec("breakindent", Some("bri"), false),
        spec("screenlines", None, false),
        spec("ignorecase", Some("ic"), true),
        spec("smartcase", Some("scs"), true),
        spec("hlsearch", Some("hls"), true),
        spec("incsearch", Some("is"), true),
        spec("wrapscan", Some("ws"), true),
        spec("expandtab", Some("et"), true),
        spec("shiftwidth", Some("sw"), 2_i64),
        spec("tabstop", Some("ts"), 8_i64),
        spec("softtabstop", Some("sts"), -1_i64),
        spec("autoindent", Some("ai"), true),
        spec("smartindent", Some("si"), true),
        spec("scrolloff", Some("so"), 4_i64),
        spec("textwidth", Some("tw"), 0_i64),
        spec("clipboard", Some("cb"), ""),
        spec("timeout", Some("to"), true),
        spec("timeoutlen", Some("tm"), 1000_i64),
        spec("remap", None, true),
        spec("maxmapdepth", Some("mmd"), 1000_i64),
        spec("iminsert", Some("imi"), 0_i64),
        spec("imsearch", Some("ims"), -1_i64),
        spec("tildeop", Some("top"), false),
        spec("gdefault", Some("gd"), false),
        spec("joinspaces", Some("js"), false),
        spec("startofline", Some("sol"), false),
        spec("nrformats", Some("nf"), "bin,hex"),
        spec("showcmd", Some("sc"), true),
        spec("showmode", Some("smd"), true),
        spec("ruler", Some("ru"), true),
        spec("whichkey", None, true),
        spec("enginetextobjects", None, true),
        spec("jumplabels", None, "asdfghjkl"),
        spec("filetype", Some("ft"), ""),
        spec("commentstring", Some("cms"), ""),
        spec("fileformat", Some("ff"), "unix"),
        spec("foldenable", Some("fen"), true),
        spec("foldmethod", Some("fdm"), "manual"),
        spec("foldlevel", Some("fdl"), 0_i64),
        spec("foldmarker", Some("fmr"), "{{{,}}}"),
        spec(
            "foldopen",
            Some("fdo"),
            "block,hor,mark,percent,quickfix,search,tag,undo",
        ),
        spec("foldcolumn", Some("fdc"), 0_i64),
        spec("numberwidth", Some("nuw"), 4_i64),
        spec("sidescrolloff", Some("siso"), 0_i64),
        spec("sidescroll", Some("ss"), 1_i64),
        spec("linebreak", Some("lbr"), false),
        spec("list", None, false),
        spec("listchars", Some("lcs"), "tab:> ,trail:-,nbsp:+"),
        spec("colorcolumn", Some("cc"), ""),
        spec("cursorcolumn", Some("cuc"), false),
        spec(
            "guicursor",
            Some("gcr"),
            "n-v-sm:block-Cursor,i-c-ci-ve:ver25-Cursor,r-cr-o:hor20-Cursor,t:block-Cursor",
        ),
        spec("matchparen", None, true),
        spec("operatorfunc", Some("opfunc"), ""),
        spec("digraph", Some("dg"), false),
        spec("undolevels", Some("ul"), 1000_i64),
    ];
    let inert_entries = [
        "laststatus:2",
        "encoding:utf-8",
        "fileencoding:utf-8",
        "termguicolors",
        "mouse:a",
        "undofile",
        "swapfile",
        "backup",
        "writebackup",
        "hidden",
        "updatetime:4000",
        "background:dark",
        "compatible",
        "belloff:all",
        "wildmenu",
        "wildmode:full",
        "completeopt:menu",
        "smarttab",
        "backspace:indent,eol,start",
        "history:1000",
        "showmatch",
        "title",
        "cmdheight:1",
        "shortmess:filnxtToOF",
        "virtualedit:",
        "syntax:on",
    ];
    for entry in inert_entries {
        let (name, default) = if let Some((k, v)) = entry.split_once(':') {
            let val = if !v.is_empty() && v.bytes().all(|b| b.is_ascii_digit()) {
                OptionValue::Num(v.parse().unwrap())
            } else {
                OptionValue::Str(v.to_owned())
            };
            (k, val)
        } else {
            (entry, OptionValue::Bool(false))
        };
        specs.push(OptionSpec {
            name: name.to_owned(),
            short: None,
            default,
            inert: true,
            check: None,
        });
    }
    let mut by_name = HashMap::new();
    for (idx, s) in specs.iter().enumerate() {
        by_name.insert(s.name.clone(), idx);
        if let Some(short) = &s.short {
            by_name.insert(short.clone(), idx);
        }
    }
    RwLock::new(Registry { specs, by_name })
});

pub fn option_names() -> Vec<String> {
    let reg = REGISTRY.read().expect("options registry poisoned");
    reg.specs.iter().map(|s| s.name.clone()).collect()
}

pub fn define_option(spec: OptionSpec) {
    let mut reg = REGISTRY.write().expect("options registry poisoned");
    let idx = reg.specs.len();
    reg.by_name.insert(spec.name.clone(), idx);
    if let Some(short) = &spec.short {
        reg.by_name.insert(short.clone(), idx);
    }
    reg.specs.push(spec);
}

pub fn find_option(name: &str) -> Option<OptionSpec> {
    let reg = REGISTRY.read().expect("options registry poisoned");
    reg.by_name.get(name).map(|&idx| reg.specs[idx].clone())
}

#[derive(Debug, Clone)]
#[allow(clippy::struct_excessive_bools)]
struct BuiltinOptions {
    number: bool,
    relativenumber: bool,
    cursorline: bool,
    wrap: bool,
    breakindent: bool,
    screenlines: bool,
    ignorecase: bool,
    smartcase: bool,
    hlsearch: bool,
    incsearch: bool,
    wrapscan: bool,
    expandtab: bool,
    shiftwidth: i64,
    tabstop: i64,
    softtabstop: i64,
    autoindent: bool,
    smartindent: bool,
    scrolloff: i64,
    textwidth: i64,
    clipboard: Cow<'static, str>,
    timeout: bool,
    timeoutlen: i64,
    remap: bool,
    maxmapdepth: i64,
    iminsert: i64,
    imsearch: i64,
    tildeop: bool,
    gdefault: bool,
    joinspaces: bool,
    startofline: bool,
    nrformats: Cow<'static, str>,
    showcmd: bool,
    showmode: bool,
    ruler: bool,
    whichkey: bool,
    enginetextobjects: bool,
    jumplabels: Cow<'static, str>,
    filetype: Cow<'static, str>,
    commentstring: Cow<'static, str>,
    fileformat: Cow<'static, str>,
    foldenable: bool,
    foldmethod: Cow<'static, str>,
    foldlevel: i64,
    foldmarker: Cow<'static, str>,
    foldopen: Cow<'static, str>,
    foldcolumn: i64,
    numberwidth: i64,
    sidescrolloff: i64,
    sidescroll: i64,
    linebreak: bool,
    list: bool,
    listchars: Cow<'static, str>,
    colorcolumn: Cow<'static, str>,
    cursorcolumn: bool,
    guicursor: Cow<'static, str>,
    matchparen: bool,
    operatorfunc: Cow<'static, str>,
    digraph: bool,
    undolevels: i64,
}

const DEFAULT_BUILTINS: BuiltinOptions = BuiltinOptions {
    number: true,
    relativenumber: true,
    cursorline: true,
    wrap: false,
    breakindent: false,
    screenlines: false,
    ignorecase: true,
    smartcase: true,
    hlsearch: true,
    incsearch: true,
    wrapscan: true,
    expandtab: true,
    shiftwidth: 2,
    tabstop: 8,
    softtabstop: -1,
    autoindent: true,
    smartindent: true,
    scrolloff: 4,
    textwidth: 0,
    clipboard: Cow::Borrowed(""),
    timeout: true,
    timeoutlen: 1000,
    remap: true,
    maxmapdepth: 1000,
    iminsert: 0,
    imsearch: -1,
    tildeop: false,
    gdefault: false,
    joinspaces: false,
    startofline: false,
    nrformats: Cow::Borrowed("bin,hex"),
    showcmd: true,
    showmode: true,
    ruler: true,
    whichkey: true,
    enginetextobjects: true,
    jumplabels: Cow::Borrowed("asdfghjkl"),
    filetype: Cow::Borrowed(""),
    commentstring: Cow::Borrowed(""),
    fileformat: Cow::Borrowed("unix"),
    foldenable: true,
    foldmethod: Cow::Borrowed("manual"),
    foldlevel: 0,
    foldmarker: Cow::Borrowed("{{{,}}}"),
    foldopen: Cow::Borrowed("block,hor,mark,percent,quickfix,search,tag,undo"),
    foldcolumn: 0,
    numberwidth: 4,
    sidescrolloff: 0,
    sidescroll: 1,
    linebreak: false,
    list: false,
    listchars: Cow::Borrowed("tab:> ,trail:-,nbsp:+"),
    colorcolumn: Cow::Borrowed(""),
    cursorcolumn: false,
    guicursor: Cow::Borrowed(
        "n-v-sm:block-Cursor,i-c-ci-ve:ver25-Cursor,r-cr-o:hor20-Cursor,t:block-Cursor",
    ),
    matchparen: true,
    operatorfunc: Cow::Borrowed(""),
    digraph: false,
    undolevels: 1000,
};

#[derive(Debug, Clone)]
pub struct Options {
    builtins: BuiltinOptions,
    extra: Option<HashMap<String, OptionValue>>,
    /// The names given a value since `take_set_names` last ran, as typed.
    set_names: Vec<SmolStr>,
}

impl Default for Options {
    fn default() -> Self {
        Self::new()
    }
}

impl Options {
    #[must_use]
    pub fn new() -> Self {
        Self {
            builtins: DEFAULT_BUILTINS,
            extra: None,
            set_names: Vec::new(),
        }
    }

    #[inline]
    pub fn bool(&self, name: &str) -> bool {
        match name {
            "number" | "nu" => self.builtins.number,
            "relativenumber" | "rnu" => self.builtins.relativenumber,
            "cursorline" | "cul" => self.builtins.cursorline,
            "wrap" => self.builtins.wrap,
            "breakindent" | "bri" => self.builtins.breakindent,
            "screenlines" => self.builtins.screenlines,
            "ignorecase" | "ic" => self.builtins.ignorecase,
            "smartcase" | "scs" => self.builtins.smartcase,
            "hlsearch" | "hls" => self.builtins.hlsearch,
            "incsearch" | "is" => self.builtins.incsearch,
            "wrapscan" | "ws" => self.builtins.wrapscan,
            "expandtab" | "et" => self.builtins.expandtab,
            "autoindent" | "ai" => self.builtins.autoindent,
            "smartindent" | "si" => self.builtins.smartindent,
            "timeout" | "to" => self.builtins.timeout,
            "remap" => self.builtins.remap,
            "tildeop" | "top" => self.builtins.tildeop,
            "gdefault" | "gd" => self.builtins.gdefault,
            "joinspaces" | "js" => self.builtins.joinspaces,
            "startofline" | "sol" => self.builtins.startofline,
            "showcmd" | "sc" => self.builtins.showcmd,
            "showmode" | "smd" => self.builtins.showmode,
            "ruler" | "ru" => self.builtins.ruler,
            "whichkey" => self.builtins.whichkey,
            "enginetextobjects" => self.builtins.enginetextobjects,
            "foldenable" | "fen" => self.builtins.foldenable,
            "linebreak" | "lbr" => self.builtins.linebreak,
            "list" => self.builtins.list,
            "cursorcolumn" | "cuc" => self.builtins.cursorcolumn,
            "matchparen" => self.builtins.matchparen,
            "digraph" | "dg" => self.builtins.digraph,
            _ => match self.extra.as_ref().and_then(|m| m.get(name)) {
                Some(OptionValue::Bool(b)) => *b,
                Some(_) => false,
                None => matches!(
                    find_option(name).map(|s| s.default),
                    Some(OptionValue::Bool(true))
                ),
            },
        }
    }

    #[inline]
    pub fn num(&self, name: &str) -> i64 {
        match name {
            "shiftwidth" | "sw" => self.builtins.shiftwidth,
            "tabstop" | "ts" => self.builtins.tabstop,
            "softtabstop" | "sts" => self.builtins.softtabstop,
            "scrolloff" | "so" => self.builtins.scrolloff,
            "textwidth" | "tw" => self.builtins.textwidth,
            "timeoutlen" | "tm" => self.builtins.timeoutlen,
            "maxmapdepth" | "mmd" => self.builtins.maxmapdepth,
            "iminsert" | "imi" => self.builtins.iminsert,
            "imsearch" | "ims" => self.builtins.imsearch,
            "foldlevel" | "fdl" => self.builtins.foldlevel,
            "foldcolumn" | "fdc" => self.builtins.foldcolumn,
            "numberwidth" | "nuw" => self.builtins.numberwidth,
            "sidescrolloff" | "siso" => self.builtins.sidescrolloff,
            "sidescroll" | "ss" => self.builtins.sidescroll,
            "undolevels" | "ul" => self.builtins.undolevels,
            _ => match self.extra.as_ref().and_then(|m| m.get(name)) {
                Some(OptionValue::Num(n)) => *n,
                Some(_) => 0,
                None => match find_option(name).map(|s| s.default) {
                    Some(OptionValue::Num(n)) => n,
                    _ => 0,
                },
            },
        }
    }

    #[inline]
    pub fn usize_opt(&self, name: &str) -> usize {
        self.num(name).max(0) as usize
    }

    #[inline]
    pub fn str(&self, name: &str) -> &str {
        match name {
            "clipboard" | "cb" => &self.builtins.clipboard,
            "nrformats" | "nf" => &self.builtins.nrformats,
            "jumplabels" => &self.builtins.jumplabels,
            "filetype" | "ft" => &self.builtins.filetype,
            "commentstring" | "cms" => &self.builtins.commentstring,
            "fileformat" | "ff" => &self.builtins.fileformat,
            "foldmethod" | "fdm" => &self.builtins.foldmethod,
            "foldmarker" | "fmr" => &self.builtins.foldmarker,
            "foldopen" | "fdo" => &self.builtins.foldopen,
            "listchars" | "lcs" => &self.builtins.listchars,
            "colorcolumn" | "cc" => &self.builtins.colorcolumn,
            "operatorfunc" | "opfunc" => &self.builtins.operatorfunc,
            "guicursor" | "gcr" => &self.builtins.guicursor,
            _ => match self.extra.as_ref().and_then(|m| m.get(name)) {
                Some(OptionValue::Str(s)) => s.as_str(),
                _ => "",
            },
        }
    }

    fn get_builtin(&self, name: &str) -> Option<OptionValue> {
        Some(match name {
            "number" | "nu" => OptionValue::Bool(self.builtins.number),
            "relativenumber" | "rnu" => OptionValue::Bool(self.builtins.relativenumber),
            "cursorline" | "cul" => OptionValue::Bool(self.builtins.cursorline),
            "wrap" => OptionValue::Bool(self.builtins.wrap),
            "breakindent" | "bri" => OptionValue::Bool(self.builtins.breakindent),
            "screenlines" => OptionValue::Bool(self.builtins.screenlines),
            "ignorecase" | "ic" => OptionValue::Bool(self.builtins.ignorecase),
            "smartcase" | "scs" => OptionValue::Bool(self.builtins.smartcase),
            "hlsearch" | "hls" => OptionValue::Bool(self.builtins.hlsearch),
            "incsearch" | "is" => OptionValue::Bool(self.builtins.incsearch),
            "wrapscan" | "ws" => OptionValue::Bool(self.builtins.wrapscan),
            "expandtab" | "et" => OptionValue::Bool(self.builtins.expandtab),
            "shiftwidth" | "sw" => OptionValue::Num(self.builtins.shiftwidth),
            "tabstop" | "ts" => OptionValue::Num(self.builtins.tabstop),
            "softtabstop" | "sts" => OptionValue::Num(self.builtins.softtabstop),
            "autoindent" | "ai" => OptionValue::Bool(self.builtins.autoindent),
            "smartindent" | "si" => OptionValue::Bool(self.builtins.smartindent),
            "scrolloff" | "so" => OptionValue::Num(self.builtins.scrolloff),
            "textwidth" | "tw" => OptionValue::Num(self.builtins.textwidth),
            "clipboard" | "cb" => OptionValue::Str(self.builtins.clipboard.to_string()),
            "timeout" | "to" => OptionValue::Bool(self.builtins.timeout),
            "timeoutlen" | "tm" => OptionValue::Num(self.builtins.timeoutlen),
            "remap" => OptionValue::Bool(self.builtins.remap),
            "maxmapdepth" | "mmd" => OptionValue::Num(self.builtins.maxmapdepth),
            "iminsert" | "imi" => OptionValue::Num(self.builtins.iminsert),
            "imsearch" | "ims" => OptionValue::Num(self.builtins.imsearch),
            "tildeop" | "top" => OptionValue::Bool(self.builtins.tildeop),
            "gdefault" | "gd" => OptionValue::Bool(self.builtins.gdefault),
            "joinspaces" | "js" => OptionValue::Bool(self.builtins.joinspaces),
            "startofline" | "sol" => OptionValue::Bool(self.builtins.startofline),
            "nrformats" | "nf" => OptionValue::Str(self.builtins.nrformats.to_string()),
            "showcmd" | "sc" => OptionValue::Bool(self.builtins.showcmd),
            "showmode" | "smd" => OptionValue::Bool(self.builtins.showmode),
            "ruler" | "ru" => OptionValue::Bool(self.builtins.ruler),
            "whichkey" => OptionValue::Bool(self.builtins.whichkey),
            "enginetextobjects" => OptionValue::Bool(self.builtins.enginetextobjects),
            "jumplabels" => OptionValue::Str(self.builtins.jumplabels.to_string()),
            "filetype" | "ft" => OptionValue::Str(self.builtins.filetype.to_string()),
            "commentstring" | "cms" => OptionValue::Str(self.builtins.commentstring.to_string()),
            "fileformat" | "ff" => OptionValue::Str(self.builtins.fileformat.to_string()),
            "foldenable" | "fen" => OptionValue::Bool(self.builtins.foldenable),
            "foldmethod" | "fdm" => OptionValue::Str(self.builtins.foldmethod.to_string()),
            "foldlevel" | "fdl" => OptionValue::Num(self.builtins.foldlevel),
            "foldmarker" | "fmr" => OptionValue::Str(self.builtins.foldmarker.to_string()),
            "foldopen" | "fdo" => OptionValue::Str(self.builtins.foldopen.to_string()),
            "foldcolumn" | "fdc" => OptionValue::Num(self.builtins.foldcolumn),
            "numberwidth" | "nuw" => OptionValue::Num(self.builtins.numberwidth),
            "sidescrolloff" | "siso" => OptionValue::Num(self.builtins.sidescrolloff),
            "sidescroll" | "ss" => OptionValue::Num(self.builtins.sidescroll),
            "linebreak" | "lbr" => OptionValue::Bool(self.builtins.linebreak),
            "list" => OptionValue::Bool(self.builtins.list),
            "listchars" | "lcs" => OptionValue::Str(self.builtins.listchars.to_string()),
            "colorcolumn" | "cc" => OptionValue::Str(self.builtins.colorcolumn.to_string()),
            "cursorcolumn" | "cuc" => OptionValue::Bool(self.builtins.cursorcolumn),
            "guicursor" | "gcr" => OptionValue::Str(self.builtins.guicursor.to_string()),
            "matchparen" => OptionValue::Bool(self.builtins.matchparen),
            "operatorfunc" | "opfunc" => OptionValue::Str(self.builtins.operatorfunc.to_string()),
            "digraph" | "dg" => OptionValue::Bool(self.builtins.digraph),
            "undolevels" | "ul" => OptionValue::Num(self.builtins.undolevels),
            _ => return None,
        })
    }

    fn set_builtin(&mut self, name: &str, value: &OptionValue) -> bool {
        match (name, value) {
            ("number" | "nu", OptionValue::Bool(v)) => self.builtins.number = *v,
            ("relativenumber" | "rnu", OptionValue::Bool(v)) => self.builtins.relativenumber = *v,
            ("cursorline" | "cul", OptionValue::Bool(v)) => self.builtins.cursorline = *v,
            ("wrap", OptionValue::Bool(v)) => self.builtins.wrap = *v,
            ("breakindent" | "bri", OptionValue::Bool(v)) => self.builtins.breakindent = *v,
            ("screenlines", OptionValue::Bool(v)) => self.builtins.screenlines = *v,
            ("ignorecase" | "ic", OptionValue::Bool(v)) => self.builtins.ignorecase = *v,
            ("smartcase" | "scs", OptionValue::Bool(v)) => self.builtins.smartcase = *v,
            ("hlsearch" | "hls", OptionValue::Bool(v)) => self.builtins.hlsearch = *v,
            ("incsearch" | "is", OptionValue::Bool(v)) => self.builtins.incsearch = *v,
            ("wrapscan" | "ws", OptionValue::Bool(v)) => self.builtins.wrapscan = *v,
            ("expandtab" | "et", OptionValue::Bool(v)) => self.builtins.expandtab = *v,
            ("shiftwidth" | "sw", OptionValue::Num(v)) => self.builtins.shiftwidth = *v,
            ("tabstop" | "ts", OptionValue::Num(v)) => self.builtins.tabstop = *v,
            ("softtabstop" | "sts", OptionValue::Num(v)) => self.builtins.softtabstop = *v,
            ("autoindent" | "ai", OptionValue::Bool(v)) => self.builtins.autoindent = *v,
            ("smartindent" | "si", OptionValue::Bool(v)) => self.builtins.smartindent = *v,
            ("scrolloff" | "so", OptionValue::Num(v)) => self.builtins.scrolloff = *v,
            ("textwidth" | "tw", OptionValue::Num(v)) => self.builtins.textwidth = *v,
            ("clipboard" | "cb", OptionValue::Str(v)) => {
                self.builtins.clipboard = Cow::Owned(v.clone());
            }
            ("timeout" | "to", OptionValue::Bool(v)) => self.builtins.timeout = *v,
            ("timeoutlen" | "tm", OptionValue::Num(v)) => self.builtins.timeoutlen = *v,
            ("remap", OptionValue::Bool(v)) => self.builtins.remap = *v,
            ("maxmapdepth" | "mmd", OptionValue::Num(v)) => self.builtins.maxmapdepth = *v,
            ("iminsert" | "imi", OptionValue::Num(v)) => self.builtins.iminsert = *v,
            ("imsearch" | "ims", OptionValue::Num(v)) => self.builtins.imsearch = *v,
            ("tildeop" | "top", OptionValue::Bool(v)) => self.builtins.tildeop = *v,
            ("gdefault" | "gd", OptionValue::Bool(v)) => self.builtins.gdefault = *v,
            ("joinspaces" | "js", OptionValue::Bool(v)) => self.builtins.joinspaces = *v,
            ("startofline" | "sol", OptionValue::Bool(v)) => self.builtins.startofline = *v,
            ("nrformats" | "nf", OptionValue::Str(v)) => {
                self.builtins.nrformats = Cow::Owned(v.clone());
            }
            ("showcmd" | "sc", OptionValue::Bool(v)) => self.builtins.showcmd = *v,
            ("showmode" | "smd", OptionValue::Bool(v)) => self.builtins.showmode = *v,
            ("ruler" | "ru", OptionValue::Bool(v)) => self.builtins.ruler = *v,
            ("whichkey", OptionValue::Bool(v)) => self.builtins.whichkey = *v,
            ("enginetextobjects", OptionValue::Bool(v)) => self.builtins.enginetextobjects = *v,
            ("jumplabels", OptionValue::Str(v)) => self.builtins.jumplabels = Cow::Owned(v.clone()),
            ("filetype" | "ft", OptionValue::Str(v)) => {
                self.builtins.filetype = Cow::Owned(v.clone());
            }
            ("commentstring" | "cms", OptionValue::Str(v)) => {
                self.builtins.commentstring = Cow::Owned(v.clone());
            }
            ("fileformat" | "ff", OptionValue::Str(v)) => {
                self.builtins.fileformat = Cow::Owned(v.clone());
            }
            ("foldenable" | "fen", OptionValue::Bool(v)) => self.builtins.foldenable = *v,
            ("foldmethod" | "fdm", OptionValue::Str(v)) => {
                self.builtins.foldmethod = Cow::Owned(v.clone());
            }
            ("foldlevel" | "fdl", OptionValue::Num(v)) => self.builtins.foldlevel = *v,
            ("foldmarker" | "fmr", OptionValue::Str(v)) => {
                self.builtins.foldmarker = Cow::Owned(v.clone());
            }
            ("foldopen" | "fdo", OptionValue::Str(v)) => {
                self.builtins.foldopen = Cow::Owned(v.clone());
            }
            ("foldcolumn" | "fdc", OptionValue::Num(v)) => self.builtins.foldcolumn = *v,
            ("numberwidth" | "nuw", OptionValue::Num(v)) => self.builtins.numberwidth = *v,
            ("sidescrolloff" | "siso", OptionValue::Num(v)) => self.builtins.sidescrolloff = *v,
            ("sidescroll" | "ss", OptionValue::Num(v)) => self.builtins.sidescroll = *v,
            ("linebreak" | "lbr", OptionValue::Bool(v)) => self.builtins.linebreak = *v,
            ("list", OptionValue::Bool(v)) => self.builtins.list = *v,
            ("listchars" | "lcs", OptionValue::Str(v)) => {
                self.builtins.listchars = Cow::Owned(v.clone());
            }
            ("colorcolumn" | "cc", OptionValue::Str(v)) => {
                self.builtins.colorcolumn = Cow::Owned(v.clone());
            }
            ("cursorcolumn" | "cuc", OptionValue::Bool(v)) => self.builtins.cursorcolumn = *v,
            ("guicursor" | "gcr", OptionValue::Str(v)) => {
                self.builtins.guicursor = Cow::Owned(v.clone());
            }
            ("matchparen", OptionValue::Bool(v)) => self.builtins.matchparen = *v,
            ("operatorfunc" | "opfunc", OptionValue::Str(v)) => {
                self.builtins.operatorfunc = Cow::Owned(v.clone());
            }
            ("digraph" | "dg", OptionValue::Bool(v)) => self.builtins.digraph = *v,
            ("undolevels" | "ul", OptionValue::Num(v)) => self.builtins.undolevels = *v,
            _ => return false,
        }
        true
    }

    pub fn get(&self, name: &str) -> Option<OptionValue> {
        if let Some(val) = self.get_builtin(name) {
            return Some(val);
        }
        let reg = REGISTRY.read().expect("options registry poisoned");
        let &idx = reg.by_name.get(name)?;
        let spec = &reg.specs[idx];
        Some(
            self.extra
                .as_ref()
                .and_then(|m| m.get(&spec.name))
                .cloned()
                .unwrap_or_else(|| spec.default.clone()),
        )
    }

    pub fn changed(&self) -> Vec<String> {
        let reg = REGISTRY.read().expect("options registry poisoned");
        let mut out = Vec::new();
        for s in &reg.specs {
            if s.inert {
                continue;
            }
            let val = self
                .get_builtin(&s.name)
                .or_else(|| self.extra.as_ref().and_then(|m| m.get(&s.name).cloned()))
                .unwrap_or_else(|| s.default.clone());
            if val != s.default {
                out.push(describe(&s.name, &val));
            }
        }
        out
    }

    pub fn all(&self) -> Vec<String> {
        let reg = REGISTRY.read().expect("options registry poisoned");
        let mut out = Vec::new();
        for s in &reg.specs {
            if s.inert {
                continue;
            }
            let val = self
                .get_builtin(&s.name)
                .or_else(|| self.extra.as_ref().and_then(|m| m.get(&s.name).cloned()))
                .unwrap_or_else(|| s.default.clone());
            out.push(describe(&s.name, &val));
        }
        out
    }

    fn set_by_canonical(&mut self, name: String, value: OptionValue) {
        if !self.set_builtin(&name, &value) {
            self.extra
                .get_or_insert_with(HashMap::new)
                .insert(name, value);
        }
    }

    fn note_set(&mut self, name: &str) {
        if !self.set_names.iter().any(|noted| noted == name) {
            self.set_names.push(SmolStr::new(name));
        }
    }

    /// The full names of the options given a value, by `:set` or `set`, since this last ran.
    pub fn take_set_names(&mut self) -> Vec<String> {
        let mut names: Vec<String> = Vec::new();
        for noted in std::mem::take(&mut self.set_names) {
            let name = find_option(&noted).map_or_else(|| noted.to_string(), |spec| spec.name);
            if !names.contains(&name) {
                names.push(name);
            }
        }
        names
    }

    /// Gives option `spec` `value` unless its check refuses it, with `arg`, the `:set` argument, in the message.
    fn assign(
        &mut self,
        spec: &OptionSpec,
        value: OptionValue,
        arg: Option<&str>,
    ) -> Result<Option<String>, String> {
        if let Some(check) = spec.check {
            check(&value).map_err(|message| match arg {
                Some(arg) => format!("{message}: {arg}"),
                None => message,
            })?;
        }
        self.set_by_canonical(spec.name.clone(), value);
        self.note_set(&spec.name);
        Ok(None)
    }

    /// Applies one `:set` argument (`nu`, `nonu`, `nu!`, `invnu`, `sw=4`, `sw+=2`, `sw?`, `sw&`).
    pub fn apply(&mut self, arg: &str) -> Result<Option<String>, String> {
        let (prefix, rest) = if let Some(r) = arg.strip_prefix("no") {
            ("no", r)
        } else if let Some(r) = arg.strip_prefix("inv") {
            ("inv", r)
        } else {
            ("", arg)
        };
        let name_end = rest.bytes().take_while(u8::is_ascii_lowercase).count();
        if name_end == 0 {
            return Err(format!("E518: Unknown option: {arg}"));
        }
        let raw_name = &rest[..name_end];
        let tail = &rest[name_end..];

        let (suffix, operator, raw_value) = if tail.is_empty() {
            ("", "", "")
        } else if matches!(tail, "?" | "!" | "&") {
            (tail, "", "")
        } else if let Some(v) = tail.strip_prefix("+=") {
            (tail, "+=", v)
        } else if let Some(v) = tail.strip_prefix("-=") {
            (tail, "-=", v)
        } else if let Some(v) = tail.strip_prefix("^=") {
            (tail, "^=", v)
        } else if let Some(v) = tail.strip_prefix('=') {
            (tail, "=", v)
        } else {
            return Err(format!("E518: Unknown option: {arg}"));
        };

        let Some(spec) = find_option(raw_name) else {
            return Err(format!("E518: Unknown option: {arg}"));
        };
        let current = self
            .get_builtin(&spec.name)
            .or_else(|| self.extra.as_ref().and_then(|m| m.get(&spec.name).cloned()))
            .unwrap_or_else(|| spec.default.clone());
        let is_bool = matches!(spec.default, OptionValue::Bool(_));

        if suffix == "?" {
            return Ok(Some(describe(&spec.name, &current)));
        }
        if suffix == "&" {
            return self.assign(&spec, spec.default.clone(), Some(arg));
        }
        if suffix == "!" || prefix == "inv" {
            if !is_bool {
                return Err(format!("E488: Trailing characters: {arg}"));
            }
            if let OptionValue::Bool(b) = current {
                return self.assign(&spec, OptionValue::Bool(!b), Some(arg));
            }
            return Ok(None);
        }
        if !operator.is_empty() {
            if is_bool {
                return Err(format!("E474: Invalid argument: {arg}"));
            }
            let value = unescape_set_value(raw_value);
            match spec.default {
                OptionValue::Num(_) => {
                    let digits = value.strip_prefix('-').unwrap_or(&value);
                    let n = if !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit()) {
                        value.parse::<i64>().ok()
                    } else {
                        None
                    };
                    let Some(n) = n else {
                        return Err(format!("E521: Number required after =: {arg}"));
                    };
                    let base = match current {
                        OptionValue::Num(b) => b,
                        _ => 0,
                    };
                    let next = match operator {
                        "+=" => base + n,
                        "-=" => base - n,
                        "^=" => base * n,
                        _ => n,
                    };
                    return self.assign(&spec, OptionValue::Num(next), Some(arg));
                }
                OptionValue::Str(_) => {
                    let base = match current {
                        OptionValue::Str(s) => s,
                        _ => String::new(),
                    };
                    let next = match operator {
                        "+=" => {
                            if base.is_empty() {
                                value
                            } else if value.is_empty() {
                                base
                            } else {
                                format!("{base},{value}")
                            }
                        }
                        "-=" => base
                            .split(',')
                            .filter(|&part| part != value)
                            .collect::<Vec<_>>()
                            .join(","),
                        "^=" => {
                            if value.is_empty() {
                                base
                            } else if base.is_empty() {
                                value
                            } else {
                                format!("{value},{base}")
                            }
                        }
                        _ => value,
                    };
                    return self.assign(&spec, OptionValue::Str(next), Some(arg));
                }
                OptionValue::Bool(_) => unreachable!(),
            }
        }
        if is_bool {
            return self.assign(&spec, OptionValue::Bool(prefix != "no"), Some(arg));
        }
        if !prefix.is_empty() {
            return Err(format!("E474: Invalid argument: {arg}"));
        }
        Ok(Some(describe(&spec.name, &current)))
    }

    /// Gives option `name` `value`, or the error Vim gives when the option's check refuses it. An unknown option is
    /// ignored.
    pub fn try_set(&mut self, name: &str, value: impl Into<OptionValue>) -> Result<(), String> {
        let val = value.into();
        if builtin_check(name).is_none() && self.set_builtin(name, &val) {
            self.note_set(name);
            return Ok(());
        }
        match find_option(name) {
            Some(spec) => self.assign(&spec, val, None).map(drop),
            None => Ok(()),
        }
    }

    /// Gives option `name` `value`. A value the option's check refuses is not taken; `try_set` says why.
    pub fn set(&mut self, name: &str, value: impl Into<OptionValue>) {
        let _ = self.try_set(name, value);
    }
}

fn unescape_set_value(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut chars = raw.chars();
    while let Some(ch) = chars.next() {
        if ch == '\\' {
            if let Some(next) = chars.next() {
                out.push(next);
            } else {
                out.push(ch);
            }
        } else {
            out.push(ch);
        }
    }
    out
}

fn describe(name: &str, value: &OptionValue) -> String {
    match value {
        OptionValue::Bool(true) => format!("  {name}"),
        OptionValue::Bool(false) => format!("no{name}"),
        OptionValue::Num(n) => format!("  {name}={n}"),
        OptionValue::Str(s) => format!("  {name}={s}"),
    }
}
