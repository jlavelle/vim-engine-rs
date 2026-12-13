# vim-engine-rs

A host-independent Vim editing engine in safe Rust, verified against live Vim 9.2.

## Commands

- Run Cargo and Vim commands through `nix develop -c <command>`, because the toolchain and `vim` come from the flake.
- Check formatting, clippy, and tests: `nix develop -c ./scripts/check`
- Format Rust files: `nix develop -c cargo fmt`
- Format Nix files: `nix fmt`
- Build and test in the Nix sandbox: `nix flake check`
- Run live Vim parity fuzzing: `nix develop -c cargo run --release --bin parity -- -n 200 -s 1`
- Verify recorded regressions against Vim: `nix develop -c cargo run --release --bin parity -- --check-regressions`
- Run quick benchmarks: `nix develop -c cargo run --release --bin bench -- --quick`

## Read before working

- Documentation index: [doc/README.md](doc/README.md)
- Host hooks, regions, folds, and surface painting: [doc/host-integration.md](doc/host-integration.md)
- Live Vim parity harness and recording regressions: [doc/parity.md](doc/parity.md)
- Intentional differences from Vim 9.2: [doc/vim-differences.md](doc/vim-differences.md)

## Gotchas

- Store column coordinates (`Pos.col`) as Unicode scalar indices rather than byte offsets, and route ASCII fast paths through `src/utf8.rs`.
- Keep `#[rustfmt::skip]` out of the crate so `cargo fmt` formats every file, including lookup tables.
- Set `PARITY_VIM` when verifying regressions on Vim 9.2.1164, because Vim 9.2.1252 changed four forced-block-exclusive cases.
- Return `true` from `Host::has_custom_row_layout` whenever a host overrides `Host::row_layout`, because the engine skips row layout callbacks when `false`.
- Avoid full-buffer scans, full-buffer clones, or per-key heap allocations on input, viewport, `set_lines`, undo, and search paths, and verify with `bench`.
- Keep public docs, tests, fixtures, and commits free of personal paths, email addresses, and external private project references.

Update this file when the layout changes.
