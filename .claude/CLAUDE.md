# Lowspeak

## Code navigation

Use the `LSP` tool (plugin `rust-analyzer-lsp`) for Rust whenever the question is about a symbol rather than about text: definitions, references, implementations, callers, types. Always run `findReferences` before renaming a symbol or changing its signature. If the tool is deferred, load it with `ToolSearch` (`select:LSP`).

Use `rg` for plain text: strings, comments, configuration, Markdown, file names. Also search with `rg` for code behind a `cfg` that is inactive on this machine, which rust-analyzer may leave out.

Right after the start rust-analyzer is still indexing and returns empty or incomplete results. Repeat an empty answer later or check it with `rg` before concluding that something is unused. `cargo` stays authoritative for errors and warnings.
