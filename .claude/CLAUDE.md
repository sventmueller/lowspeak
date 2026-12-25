# Lowspeak

## Working rules

Read the relevant sections of `docs/development.md` before changing code; its Conventions apply. `make check` must pass.

Run `make deploy`, `make release`, `cargo xtask deploy` and `cargo xtask dmg` only when asked: they commit a raised version, and `deploy` replaces the installed app.

## Code navigation

Use the `LSP` tool (plugin `rust-analyzer-lsp`) for Rust whenever the question is about a symbol rather than about text: definitions, references, implementations, callers, types. Always run `findReferences` before renaming a symbol or changing its signature. If the tool is deferred, load it with `ToolSearch` (`select:LSP`).

Use `rg` for plain text: strings, comments, configuration, Markdown, file names.

Right after the start rust-analyzer builds the dependencies' build scripts, whisper.cpp included, which can take several minutes; until then requests time out or return empty or incomplete results. Do not wait for it: use `rg` meanwhile, and never conclude from an empty answer alone that something is unused. `cargo` stays authoritative for errors and warnings.
