# Differences from Vim

The engine aims to behave as Vim 9.2 does for everything it implements. `nix develop -c cargo run --release --bin parity` checks that by typing seeded key sequences into the engine and into Vim and comparing buffer text, cursor, curswant, mode, registers, marks, jump list, change list, folds, Visual selection, mappings, and undo state. This file lists the differences that remain, each with its reason and the part of Vim's source it concerns. `src/parity_known.rs` recognizes the cases that come from them, so a run reports them as known rather than unexpected.

Citations name files in Vim's `src/` directory at tag `v9.2.1164`. See [doc/parity.md](parity.md) for how the harness runs and [doc/README.md](README.md) for other guides.

## Left out on purpose

The engine is a host-independent editing core, so it leaves these features to its hosts, and the parity harness does not generate them:

- Ex commands and the command line beyond reading it, `:map` commands, and `:nohlsearch`. A host runs its own `:` commands and uses the engine's Ex hooks (`open_undo_step`, `save_for_undo`, `set_change_marks`, `mark_change`, `mark_adjust`, `permute_marks`).
- Vimscript, `'operatorfunc'`, and the expression register beyond what a host evaluates.
- Windows, tabs, buffer lists, files, the shell, terminals, LSP, spell checking, tags, and the quickfix list.
- GUI and terminal rendering, the hit-enter prompt, and messages.
- Commands the engine adds that Vim does not have: surround (`ys`, `ds`, `cs`), exchange (`cx`), comments (`gc`), and label jumps (`gs`, `gS`).
- `<Esc>` after a partial Normal, Visual, or Operator-pending mapping under `notimeout`. Vim runs the typed keys unmapped and then `<Esc>`, so `<Space><Esc>` moves the cursor when `<Space>x` is mapped (`handle_mapping()` in `getchar.c:2844`). The engine drops the typed keys so a host can dismiss a which-key popup cleanly. The parity harness runs with `timeout` set.

## How the comparison runs

Both sides run with the options `src/parity.rs` pins, which match Vim's defaults under `-u NONE -N` where the engine's own defaults differ (such as disabling `enginetextobjects`). Vim gets a 33-line, 80-column screen with a 10-line command line so messages do not trigger hit-enter prompts, and the engine gets the 80x23 viewport that leaves.

Vim receives keys one command at a time whenever the engine is idle, matching interactive typing instead of read-ahead bursts. Under `TERM=dumb`, Vim treats `CTRL-H` as backspace and waits after Escape, so the harness sets `t_kb` to `0x7f` and `noesckeys`. `ZZ` and `ZQ` are mapped to no-ops in the harness's Vim because quitting belongs to the host.

## The differences the engine keeps

Each heading below matches a section named in `src/parity_known.rs`. A parity run shrinks every differing case to the minimal commands that cause the difference and reports it as known when one of these sections accounts for all differences.

### Special keys in registers

A recorded register holds keys as Vim's raw bytes, and putting it as text inserts those bytes into the line. Vim stores `<Del>`, `<Home>`, `<End>`, and other special keys as `K_SPECIAL` plus two bytes, records `<Ignore>` after the character argument of `f`, `F`, `t`, `T`, and `r` (`gotchars_ignore()` in `normal.c:578`), and stores a recorded `<C-j>` as a NUL byte (`do_record()` and `stuff_yank()` in `register.c:424` and `490`). The engine stores register text as Unicode characters, uses private-use code points for special keys (and DEL for `<BS>`), omits `<Ignore>`, and splits lines on line breaks. Replaying the register executes the same keys on both sides. Only putting the register directly (`"ap`) differs.

### Byte columns

Vim stores a mark's column as a byte offset (`pos_T` in `structs.h`), while the engine stores a Unicode scalar character index. The harness converts Vim's byte columns to character indices on the final line text, so a mark set after a multibyte character (such as one inserted with `<C-k>a:`) on a line that later changes can differ by column while remaining on the same row. This affects only marks, jump list entries, and change list entries on such lines.

### A in characterwise or linewise Visual mode on a character of several bytes

In characterwise or linewise Visual mode ending on a multibyte character, Vim's `A` can split raw bytes when replayed through the harness, leaving replacement characters (`U+FFFD`) in Vim's line text. The engine operates on Unicode scalar values and never splits a UTF-8 sequence.

### Patterns the engine's regular expressions cannot follow

A small subset of Vim regex atoms (`\@>`, `\zs`/`\ze` in certain positions, `\|` and `\&` combinations) is not supported identically by the underlying regex engines. Cases whose keys exercise those unsupported atoms are classified under this section.

### Insert mode completion

`CTRL-N` and `CTRL-P` in Insert mode offer words around the cursor in Vim's order, without porting all of `get_next_default_completion()` in `insexpand.c`. For an empty base, Vim can choose a different first match.

### Commands the engine adds

`cx` (exchange), `cs`, `ds`, and `ys` (surround) are engine extensions. In Vim, `cx` and `cs` cancel the operator because `x` and `s` are not motions, so subsequent keys execute as separate commands and diverge from that point on.

### Mappings that are prefixes of others

When one mapping is a prefix of another (such as `,` and `,a`), Vim waits for `'timeoutlen'` to disambiguate them, and undo step grouping depends on which keys Vim had read when the timeout expired. Because the harness feeds Vim one command at a time, undo sequence numbers depend on that timing rather than on an editing rule.

### Folds from the text after a change

Under `foldmethod=indent` or `foldmethod=marker`, certain sequences of edits and manual fold toggles can leave fold open/closed state slightly different from Vim's lazy fold invalidation while leaving text and editing state identical.

### gq that breaks a line before its last join

When joining a paragraph produces a line longer than `'textwidth'`, Vim's `format_lines()` breaks it before joining the next line (`force_format` in `textformat.c:1253`), alternating joins and breaks. The engine records a paragraph's joins before its breaks. The resulting text and marks match, while the change list and `'.` can land on a different line.
