# AGENTS.md — pdf-filter-next

Lower-memory rewrite of `pdf-filter-rs` (in `../pdf-filter-rs/`), which is
itself a rewrite of the Python `pdf-1mod5-filter/`. Same behaviour, flags,
defaults, GUI and output naming.

## What is different

- `engine.rs`: filtering saves via `temp_sibling()` + `commit_temp()`
  (same folder as the output, hidden name, removed on failure); the
  first attempt saves pruned, the unpruned fallback only runs after a
  failure. Pages are deleted one at a time, highest first
  (`delete_unwanted_pages`). Combined replace+filter loads once, calls
  `replace::replace_in_document`, filters, saves once — no
  `.replacing.pdf` intermediate.
- `replace.rs`: `replace_in_document(&mut Document, ...) -> Result<usize, String>`
  is the in-place entry point; `replace_text(...)` loads, replaces, saves
  via `engine::save_document_via_temp`. Replacement keeps natural width
  and is never shrunk/horizontally compressed (user requirement). For
  single-line matches it deletes the rest of that line from the match
  onwards and redraws replacement + remainder sequentially at the match
  origin, so following text moves with a longer replacement instead of
  overlapping. Fonts without `/Widths` (standard Base-14) fall back to
  `base14_widths.rs` metrics when scanning; without that, TJ glyph
  positions drift and the overlay lands in the wrong spot.
- `cli.rs` and `gui.rs` are unchanged from `pdf-filter-rs` apart from
  crate/bin names.

## Known pre-existing failing tests

- `engine::tests::looks_like_output_cases` and
  `replace::tests::occurrences_basic` fail in `pdf-filter-rs` too (the test
  expectations disagree with the ported Python behaviour).
- `tests/integration.rs::usage_errors` fails in `pdf-filter-rs` too because
  `copy_fixture` does not create its missing `sub` folder. In this crate
  `copy_fixture` calls `create_dir_all`, so all 10 integration tests pass
  here. Fixing the old repo was left out of scope.

## Browser / WASM version

- `wasm/` is a separate cdylib crate (`pdf-filter-next-wasm`) that calls the
  library's `engine::delete_unwanted_pages`, `engine::kept_numbers`,
  `replace::replace_in_document`, `default_output` and exports
  `processPdf` / `defaultOutputName` via wasm-bindgen. Nothing in the
  library touches JS; the only change to the library for WASM was making
  `delete_unwanted_pages` public.
- `web/` is a static site (no build step): `index.html`, `app.js`,
  generated `pkg/`. See `web/README.md` for rebuild + deploy steps.
- `serve.ps1` starts `python -m http.server 8788` (or `npx serve`) on
  `127.0.0.1` over `web/`.
- Cloudflare Pages: `wrangler.toml` (`pages_build_output_dir = "web"`),
  project `pdf-filter-next`, production URL https://pdf-filter-next.pages.dev/.
  Redeploy: `wrangler pages deploy web --project-name=pdf-filter-next --branch=main`
  from the repo root. `web/_headers` serves the wasm as `application/wasm`.
- WASM rebuild (Rust < 1.89 needs the one-time `cargo update -p aes
  --precise 0.9.0` in `wasm/`):

```bat
cd wasm
cargo build --target wasm32-unknown-unknown --release
wasm-bindgen --target web --no-typescript --out-dir ..\web\pkg target\wasm32-unknown-unknown\release\pdf_filter_next_wasm.wasm
powershell -ExecutionPolicy Bypass -File ..\web\package_wasm.ps1
```

`package_wasm.ps1` content-hashes the wasm/js filenames and rewrites the
`app.js` import; `web/_headers` marks `/pkg/*` immutable, so a new build
must always go through the script (otherwise browsers keep the old wasm).

## Setup / run / verify

```bat
cargo build --release                    :: CLI only
cargo build --release --features gui     :: CLI + GUI
cargo test                               :: unit + integration tests
```
