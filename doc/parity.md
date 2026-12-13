# Live Vim Parity Harness

This guide explains how the parity harness compares `vim-engine-rs` against a live Vim 9.2 process, shrinks counterexamples, and records regression tests. See [doc/vim-differences.md](vim-differences.md) for intentional differences and [doc/README.md](README.md) for other guides.

## How the harness works

The parity binary (`src/bin/parity.rs`) generates seeded key sequences across 27 command families (`src/parity_fuzz.rs`), feeds each sequence to both `VimEngine` and a headless `vim` process (`src/parity_vim.rs`), and compares the final state produced by `parity/dump.vim`.

Compared fields include buffer lines, cursor position, `curswant`, mode, registers, named and special marks, jump list, change list, folds, Visual selection, keymaps, and undo state.

Vim runs with `-u NONE -N`, `t_kb=0x7f`, `noesckeys`, a 33x80 screen (leaving an 80x23 viewport above a 10-line command line), and keys fed one command at a time whenever the engine is idle. The engine runs with `enginetextobjects` disabled so built-in Vim text objects match Vim directly.

## Common commands

Run seeded fuzzing across all 27 families:

```sh
nix develop -c cargo run --release --bin parity -- -n 200 -s 1
```

Run a single family or show a specific case:

```sh
nix develop -c cargo run --release --bin parity -- --family visual -n 200 -s 1
nix develop -c cargo run --release --bin parity -- --show visual:42 -s 1
```

Shrink a failing case or narrow comparison fields:

```sh
nix develop -c cargo run --release --bin parity -- --shrink --family search -n 100 -s 2
nix develop -c cargo run --release --bin parity -- --fields lines,cursor -n 100 -s 1
```

Record a passing case into `parity/regressions.json`:

```sh
nix develop -c cargo run --release --bin parity -- --record my-case-name --text "hello world" --keys "dw"
```

Verify all recorded regressions against live Vim:

```sh
nix develop -c cargo run --release --bin parity -- --check-regressions
```

## Pinning a Vim binary

Set `PARITY_VIM` to test against a specific Vim executable:

```sh
PARITY_VIM=/path/to/vim nix develop -c cargo run --release --bin parity -- --check-regressions
```

The corpus in `parity/regressions.json` was recorded on Vim 9.2.1164. Vim 9.2.1252 changed four forced-block-exclusive cases, so `--check-regressions` on 9.2.1252 reports those four differences while `cargo test` (which checks the engine against the recorded snapshots) passes every case.
