#![allow(dead_code)]
use smol_str::SmolStr;
use vim_engine_rs::engine::{DefaultHost, EngineConfig, Host, MapOptions, VimEngine};
use vim_engine_rs::keys::parse_keys;
use vim_engine_rs::options::OptionValue;
use vim_engine_rs::paint::{Cell, Surface, Theme};

pub fn editor(text: &str) -> VimEngine<DefaultHost> {
    editor_with(text, &[])
}

pub fn editor_with(text: &str, opts: &[(&str, OptionValue)]) -> VimEngine<DefaultHost> {
    let mut engine = VimEngine::new(EngineConfig::with_text(text));
    for (name, value) in opts {
        engine.core.options.set(name, value.clone());
    }
    let noremap = MapOptions {
        noremap: true,
        ..Default::default()
    };
    engine.map("n", "Y", "y$", &noremap).unwrap();
    engine.map("x", "<lt>", "<lt>gv", &noremap).unwrap();
    engine.map("x", ">", ">gv", &noremap).unwrap();
    engine.set_size(80, 10);
    engine
}

pub fn keys<H: Host>(engine: &mut VimEngine<H>, notation: &str) {
    for key in parse_keys(notation, " ") {
        engine.feed(key);
    }
    if engine.core.waiting_for_mapping() {
        engine.timeout();
    }
}

pub fn text_after(text: &str, seq: &str, setup: &str) -> String {
    let mut e = editor(text);
    if !setup.is_empty() {
        keys(&mut e, setup);
    }
    keys(&mut e, seq);
    e.core.text()
}

pub struct GridSurface {
    width: usize,
    height: usize,
    pub chars: Vec<Vec<char>>,
    pub bgs: Vec<Vec<String>>,
    pub fgs: Vec<Vec<String>>,
}

impl GridSurface {
    pub fn new(width: usize, height: usize) -> Self {
        Self {
            width,
            height,
            chars: vec![vec!['?'; width]; height],
            bgs: vec![vec!["?".to_owned(); width]; height],
            fgs: vec![vec!["?".to_owned(); width]; height],
        }
    }

    pub fn rows(&self) -> Vec<String> {
        self.chars.iter().map(|r| r.iter().collect()).collect()
    }
}

impl Surface for GridSurface {
    fn draw_text(&mut self, text: &str, x: usize, y: usize, cell: &Cell) {
        for (i, ch) in text.chars().enumerate() {
            if y < self.height && x + i < self.width {
                self.chars[y][x + i] = ch;
                self.bgs[y][x + i] = cell.bg.to_string();
                self.fgs[y][x + i] = cell.fg.to_string();
            }
        }
    }
}

pub fn test_theme() -> Theme {
    Theme {
        bg: SmolStr::new_static("bg"),
        text: SmolStr::new_static("fg"),
        gutter: SmolStr::new_static("gutter"),
        current_gutter: SmolStr::new_static("cgutter"),
        current_line: SmolStr::new_static("cline"),
        non_text: SmolStr::new_static("nontext"),
        accent: SmolStr::new_static("accent"),
        muted: SmolStr::new_static("muted"),
        fold: SmolStr::new_static("fold"),
        fold_text: SmolStr::new_static("foldtext"),
        color_column: SmolStr::new_static("cc"),
        search: SmolStr::new_static("search"),
        incsearch: SmolStr::new_static("incsearch"),
        match_paren: SmolStr::new_static("paren"),
        yank: SmolStr::new_static("yank"),
        visual: SmolStr::new_static("visual"),
        groups: std::collections::HashMap::new(),
    }
}
