//! A host-independent Vim editing engine in safe Rust.
//!
//! Pair [`engine::VimEngine`] with [`engine::DefaultHost`] for standalone editing or implement
//! [`engine::Host`] to integrate with a terminal, GUI, or custom surface.
//!
//! ```
//! use vim_engine_rs::engine::VimEngine;
//!
//! let mut engine = VimEngine::from_text("hello world");
//! engine.feed_notation("wciwrust<Esc>");
//! assert_eq!(engine.core.text(), "hello rust");
//! ```

pub mod algebra;
pub mod block;
pub mod chars;
pub mod digraphs;
pub mod doc;
pub mod engine;
pub mod equivalence;
pub mod grid;
pub mod guicursor;
pub mod hints;
pub mod jump;
pub mod keymap;
pub mod keys;
pub mod mapcmd;
pub mod motions;
pub mod options;
pub mod paint;
pub mod parity;
pub mod parity_fuzz;
pub mod parity_known;
pub mod parity_vim;
pub mod parser;
pub mod pos;
pub mod regex;
pub mod registers;
pub mod searchit;
pub mod searchutil;
pub mod textformat;
pub mod textobjects;
pub mod transforms;
pub mod utf8;
pub mod vimcursor;
pub mod vimobjects;
