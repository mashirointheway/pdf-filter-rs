# PDF Page Filter + Text Replacement (next)

![Rust](https://img.shields.io/badge/Rust-2021-orange)
![License](https://img.shields.io/badge/License-MIT-green)
[![Live web app](https://img.shields.io/badge/Live%20web%20app-pdf--filter--next.pages.dev-blue)](https://pdf-filter-next.pages.dev/)

**▶ Try it in the browser:** [**pdf-filter-next.pages.dev**](https://pdf-filter-next.pages.dev/) — runs the
Rust engine via WebAssembly entirely on the visitor's machine (no upload).

A lower-memory rewrite of `pdf-filter-rs`. Same CLI flags, GUI, defaults,
messages, exit codes and result naming; the changes are in how the work
is done, aimed at cutting peak memory and avoiding intermediate files.
It also ships a browser build (`web/` static site + `wasm/` cdylib crate).

## What changed vs `pdf-filter-rs`

- **Single-pass combined replace+filter.** When `--find` is given with
  page filtering, the file is loaded once, text is replaced in the loaded
  document, unwanted pages are deleted, and the result is saved once. No
  `.replacing.pdf` intermediate is written or parsed back.
- **Temp-file + rename saves.** Every output (filtered, replaced) is saved
  to a hidden temp sibling and renamed into place only after the save
  succeeds. No output bytes are ever held in memory next to the document,
  and a failed save never leaves a partial result at the destination.
- **Pruned saves.** The main save path uses lopdf's object pruning, so
  removed pages' objects/streams are dropped before writing.
- **No per-page deletion vector.** Pages are removed one at a time
  (highest page number first) instead of building a `Vec<u32>` of every
  removed page.
- **Explicit fallback.** The unpruned fallback only runs when the first
  attempt actually fails, and it also saves via a temp file.

## Setup / run / verify

```bat
cargo build --release                    :: CLI only  -> target\release\pdf-filter-next.exe
cargo build --release --features gui     :: CLI + GUI -> also pdf-filter-next-gui.exe
cargo test --test integration            :: end-to-end suite (10 passed)
```

Two unit tests (`looks_like_output_cases`, `occurrences_basic`) fail
exactly as they do in `pdf-filter-rs` because their expectations predate
the ported behaviour; they were carried over unchanged.

Same usage as the original Rust version: `pdf-filter-next input.pdf`,
`--find/--replace`, `--replace-only`, `--mod/--remainder`,
`--exclude-matched`, and the naming flags.

## Limitations

Same as `pdf-filter-rs`: replacement uses Base-14 fonts at the original
size and natural width (never shrunk or horizontally compressed). For a
single-line match, the rest of that line is redrawn after the
replacement, so following text moves right with a longer replacement
instead of overlapping it. Does not resize underline
graphics/annotations, cannot match CID fonts without ToUnicode, and
replacement text is WinAnsi-only.

## Browser version (WASM) — live at https://pdf-filter-next.pages.dev/

- Try locally: `powershell -ExecutionPolicy Bypass -File serve.ps1` →
  http://localhost:8788
- Cloudflare Pages project `pdf-filter-next` (`wrangler.toml`,
  `pages_build_output_dir = "web"`); deploy from this repo root with
  `wrangler pages deploy web --project-name=pdf-filter-next --branch=main`
- Result naming: keep mode is `<name>_<residue>mod<mod><filter-suffix>.pdf`
  (dynamic residue/mod part, include-only suffix); exclude mode is
  `<prefix><name>.pdf`; replace-only is `<name>_replaced<replace-suffix>.pdf`.
  Filter suffix and replace suffix are separate fields.
- **Download all (N)** bundles every result into one `pdf-filter-next.zip`
  download; results otherwise go to the browser's normal download folder.
- Details, rebuild steps and verified checks: `web/README.md`.

## Project structure

```
pdf-filter-next/
├── src/
│   ├── lib.rs         Constants + module wiring
│   ├── engine.rs      Naming, filtering, per-file loops, temp-file saves
│   ├── replace.rs     Content-stream text scanner + in-place replacement
│   ├── cli.rs         CLI
│   ├── gui.rs         egui GUI (feature "gui")
│   └── bin/pdf-filter-gui.rs
├── tests/
│   ├── fixtures/book.pdf
│   └── integration.rs
├── wasm/              cdylib crate: processPdf/defaultOutputName for JS
├── web/               static browser app (index.html, app.js, pkg/, _headers)
├── serve.ps1          local static server (127.0.0.1:8788)
├── wrangler.toml      Cloudflare Pages config
└── Cargo.toml
```

## License

MIT.
