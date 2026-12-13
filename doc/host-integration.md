# Host Integration and Painting

This guide explains how to embed `VimEngine<H>` in an application, wire host callbacks, define read-only regions and folds, and paint windows onto a `Surface`. See [doc/README.md](README.md) for other guides.

## EngineCore and Host composition

`VimEngine<H>` separates pure editor state (`EngineCore`) from host behavior (`Host`). Use `VimEngine::from_text` (which defaults to `DefaultHost`) for standalone editing, or pass a custom host and `EngineConfig` to `VimEngine::with_host`.

Key `Host` hooks:

- **Command execution**: override `run_command_line` and `complete_command_line` to handle Ex commands. Return an `E492` error for commands you want the engine's built-in `:map` family and `:nohlsearch` fallback to handle.
- **Ex command undo hooks**: use `open_undo_step`, `save_for_undo`, `set_change_marks`, `mark_change`, `mark_adjust`, and `permute_marks` when host commands modify buffer text so undo, marks, and folds stay aligned with Vim.
- **Expression evaluation**: override `evaluate` and `evaluate_list` for `<expr>` mappings and the expression register (`=`).
- **Event listeners**: return `true` from `has_event_listener` and override `on_event` to receive events such as `TextChanged`, `TextChangedI`, `TextYankPost`, and `ModeChanged`.
- **Custom row layout**: return `true` from `has_custom_row_layout` and override `row_layout` to customize per-row wrap width, hanging indent, continuation leads, or right labels. Start from `core.default_row_layout(...)` if you want to preserve `'breakindent'` and region label hangs.
- **Change notifications**: override `changed` and `transported` to keep external indices, syntax trees, or anchors synchronized with edits.

## Shared state across engines

Pass a shared `Rc<RefCell<Keymap>>` or `Rc<dyn RegisterStore>` (such as `memory_register_store()`) inside `EngineConfig` so multiple `VimEngine` instances share global mappings and registers while keeping buffer-local mappings separate.

## Host edits, regions, and folds

- **Host edits**: call `set_lines(from, to, rows)` or `append_lines(rows)` to update buffer rows from outside user input. Undo history is preserved when host edits stay outside user-edited rows, and host-inserted rows placed below a closed fold stay outside the fold in every mode.
- **Line and column regions**: call `set_regions` or `set_regions_and_columns` to mark read-only blocks, editable blocks with protected labels or continuation prefixes, and editable column fields within read-only rows. Emptied editable regions remain anchored so undo can restore them.
- **Folds**: call `define_folds` for host-managed folds, or configure `foldmethod` (`manual`, `indent`, or `marker`). Host folds stay clamped within the buffer after row removals.

## Painting a viewport

Call `engine.window_views()` to obtain the visible `ScreenLine` layout for each window, then pass each `WindowView` to `paint_window(surface, &mut engine, &view, &mut options)`.

- Implement `Surface::draw_text` for your terminal or GUI renderer, or use `grid::Grid` for an in-memory cell grid that handles wide characters, composing marks, and clipping.
- Populate `PaintOptions` with syntax `spans`, gutter `sign` and `note` providers, non-destructive `overlays` (whose earliest refresh timestamp is returned in `Painted::until`), and `fold_text` callbacks returning either plain text or styled `FoldLine` spans.
- Call `cursor_cell(&mut engine)` and `engine.cursor_style()` (from `'guicursor'`) to position and style the terminal cursor.
