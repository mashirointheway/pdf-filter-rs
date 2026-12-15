# Browser version (WASM)

The `web/` folder is a static, no-build site: open `index.html` through any
local static file server. It runs the same Rust engine compiled to
WebAssembly in the page (no upload, no server-side code, no network calls).
Files never leave the machine.

## Run locally

```powershell
powershell -ExecutionPolicy Bypass -File ..\serve.ps1
# -> http://localhost:8788
```

or directly:

```bat
python -m http.server 8788 --directory web --bind 127.0.0.1
```

`file://` does not work for ES modules/WASM fetch on most browsers — use the
local server (or any static host).

## How it works

| Piece | What it does |
|---|---|
| `wasm/` crate | `pdf-filter-next-wasm`, a `cdylib` that depends on the `pdf-filter-next` library and exports `processPdf(bytes, mod, residue, exclude, find, replace, ignoreCase, allOccurrences, replaceOnly)` and `defaultOutputName(...)` |
| `web/pkg/` | generated bindings: `pdf_filter_next_wasm.js` + `pdf_filter_next_wasm_bg.wasm` (1.28 MB) |
| `web/app.js` | reads dropped/selected files with `file.arrayBuffer()`, calls `processPdf`, builds result `Blob`s and download links (previous run's results are released before the next) |
| `test.html` | smoke test of the WASM export, used by the Playwright script during development |

## Result naming

| Mode | Result name | Example (defaults) |
|---|---|---|
| Keep (include) | `<name>_<residue>mod<mod><filter-suffix>.pdf` | `book_1mod5_gelartanggal.pdf` (no filter suffix → `book_1mod5.pdf`) |
| Exclude | `<prefix><name>.pdf` (no `_<residue>mod<mod>`, no filter suffix) | `no-cover_book.pdf` |
| Replace text only | `<name>_replaced<replace-suffix>.pdf` | `book_replaced_gelartanggal.pdf` |

- **Dynamic part** `_<residue>mod<mod>` is generated from the Mod and
  Residue fields, e.g. mod 3 / residue 2 → `_2mod3`; it is never typed in.
- **Filter suffix (include only)** is appended after that dynamic part;
  leave empty for just `_<residue>mod<mod>`.
- **Replace suffix (replace only)** is separate and appended after
  `_replaced`; leave empty for just `_replaced`.
- **Prefix** is used only by the exclude mode.
- Live previews under the settings card show the three resulting names
  for an example input `book.pdf` and update as you type.

## Where results go

- The page keeps results only in memory for the current tab; nothing is
  stored on the site or on disk until you download.
- **One result**: click the download link → the browser saves it to its
  normal download folder (usually `Downloads`).
- **Several results**: each file has a link, plus **Download all (N) as .zip**
  which bundles every result into a single `pdf-filter-next.zip` download
  (no per-file save prompts; the ZIP is store-only, no recompression).
- **Chromium desktop**: **Save to a folder…** uses the File System Access
  API to write all results directly into a folder you pick.

WASM export: `defaultOutputName(inputName, mod, remainder, exclude, keepSuffix, prefix, replaceOnly, replacedLabel, replacedSuffix)` where `keepSuffix` is the include-only filter suffix.

## Rebuild the WASM after changing the Rust engine

```bat
cd wasm
cargo build --target wasm32-unknown-unknown --release
wasm-bindgen --target web --no-typescript --out-dir ..\web\pkg target\wasm32-unknown-unknown\release\pdf_filter_next_wasm.wasm
powershell -ExecutionPolicy Bypass -File ..\web\package_wasm.ps1
```

`package_wasm.ps1` renames the wasm/js with a content hash and updates
`app.js` so browsers cannot keep an old immutable-cached build.

(Requires the `wasm32-unknown-unknown` target and `wasm-bindgen-cli` 0.2.130,
matching the `wasm-bindgen` dependency. `cargo update -p aes --precise 0.9.0`
is needed once on Rust < 1.89 because lopdf's newest `aes` needs 1.89.)

## Deploy (Cloudflare Pages)

Live at **https://pdf-filter-next.pages.dev/** (project `pdf-filter-next`,
account `895c1b11faedb21bc3d383577784a250`, production branch `main`).

`wrangler.toml` at the repo root points Pages at `web/`. Redeploy from
`D:\OpenChamber\PKL\pdf-filter-next` after rebuilding `web/pkg/`:

```bat
wrangler pages deploy web --project-name=pdf-filter-next --branch=main
```

`web/_headers` sets `Content-Type: application/wasm` (needed so
`WebAssembly.instantiateStreaming` works), immutable caching for `pkg/`,
and basic security headers. `web/_redirects` maps `/` to `/index.html`.

Verify live with a headless browser: page loads, engine ready, process
`tests/fixtures/book.pdf` with Find=Hello Replace=Hi All occurrences →
download → 3 pages, 9 `Hi`, 0 `Hello` (checked on 2026-12-15).

Static hosting only — the folder also works unchanged on Netlify, GitHub
Pages, nginx, `python -m http.server`, etc.

For **"downloads dropped on the machine"** without a browser download each
time, wrap the same `web/` site in Tauri (or Electron) — out of scope here;
the WASM engine is unchanged.

## Limitations (same as CLI)

- The whole input file is read into browser memory for each file; process
  one file at a time. Browsers cap WASM at ~4 GB on desktop Chromium.
- Replacement uses Base-14 fonts at the original size; no underline
  resizing; CID fonts without ToUnicode cannot be matched; WinAnsi only.
- Password-protected PDFs fail loudly (remove the password first).

## Verified

- Headless Chromium (Playwright) against the local server: combined
  replace+filter on `tests/fixtures/book.pdf` → 3 pages, 9 replacements;
  replace-only → 12 pages, 36 replacements; invalid residue rejected;
  no console errors. Downloaded result parsed with pypdf: 3 pages, 9 `Hi`,
  0 `Hello` — identical to the native CLI output.
- WASM benchmark of the exported function: ~11 ms on the 12-page fixture.
