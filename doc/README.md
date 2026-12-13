# Documentation

This directory holds reference material for integrating `vim-engine-rs` into a host application and verifying behavior against Vim 9.2.

- [host-integration.md](host-integration.md): implementing `Host`, configuring shared keymaps and registers, defining regions and folds, and painting viewports onto a `Surface` or `Grid`.
- [parity.md](parity.md): running the live Vim 9.2 parity harness, shrinking diffs, and recording new regression cases.
- [vim-differences.md](vim-differences.md): intentional differences from Vim 9.2 and how `src/parity_known.rs` classifies them.
