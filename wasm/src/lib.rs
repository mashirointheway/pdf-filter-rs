//! WASM entrypoint for the browser version: takes the input PDF bytes and
//! the same settings as the CLI, returns the output PDF bytes plus a log
//! and counters. Nothing touches the filesystem here; the JS side reads the
//! dropped file into memory and offers the returned bytes as a download.
//!
//! Build:  wasm-pack build --target web --features wasm --no-default-features
//! or:     cargo build --target wasm32-unknown-unknown --release --features wasm

use wasm_bindgen::prelude::*;

use lopdf::Document;

use pdf_filter_next::engine::{
    default_output, delete_unwanted_pages, kept_numbers, rust_debug_str,
};
use pdf_filter_next::replace::replace_in_document;

#[wasm_bindgen(start)]
pub fn start() {
    #[cfg(target_arch = "wasm32")]
    console_error_panic_hook::set_once();
}

fn load_bytes(data: &[u8]) -> Result<Document, String> {
    let mut doc = if let Ok(d) = Document::load_mem_with_options(data, lopdf::LoadOptions::with_password("")) {
        d
    } else {
        Document::load_mem(data).map_err(|e| format!("{e}"))?
    };
    if doc.is_encrypted() {
        doc.decrypt("").map_err(|_| {
            "this PDF is password-protected; remove the password first, then try again"
                .to_string()
        })?;
    }
    Ok(doc)
}

fn set_prop(out: &js_sys::Object, key: &str, value: &JsValue) {
    let _ = js_sys::Reflect::set(out, &JsValue::from_str(key), value);
}

/// Process one PDF in memory.
///
/// * `replace_only = false` (default): keep pages where `page % mod == residue`
///   (or remove them when `exclude_matched`), optionally replacing `find`
///   with `replace` first — one load, one save.
/// * `replace_only = true`: only replace text, keep all pages.
///
/// Returns an object:
///   { data: Uint8Array, log: string, pagesIn: number, pagesOut: number,
///     kept: number[], replacements: number }
/// Throws a JS Error with the message on failure.
#[wasm_bindgen(js_name = processPdf)]
#[allow(clippy::too_many_arguments)]
pub fn process_pdf(
    input: &[u8],
    mod_: u32,
    remainder: u32,
    exclude_matched: bool,
    find: Option<String>,
    replacement: Option<String>,
    ignore_case: bool,
    all_occurrences: bool,
    replace_only: bool,
) -> Result<JsValue, JsValue> {
    let mut log = String::new();
    let mut say = |s: &str| {
        log.push_str(s);
        log.push('\n');
    };

    if mod_ == 0 {
        return Err(JsValue::from_str("mod must be a positive integer"));
    }
    let remainder = remainder % mod_;
    let find = find.unwrap_or_default();
    let replacement = replacement.unwrap_or_default();
    if replace_only && find.is_empty() {
        return Err(JsValue::from_str("Error: no text to find (Find text is empty)."));
    }
    let do_replace = replace_only || !find.is_empty();
    let last_only = !all_occurrences;

    let mut doc = load_bytes(input).map_err(|e: String| JsValue::from_str(&e))?;
    let pages_in = doc.get_pages().len() as u32;

    let mut replacements = 0usize;
    if do_replace {
        replacements = replace_in_document(&mut doc, &find, &replacement, ignore_case, last_only)
            .map_err(|e: String| JsValue::from_str(&e))?;
        let _ = &mut say;
        say(&format!(
            "replaced {} occurrence(s) of {} with {}",
            replacements,
            rust_debug_str(&find),
            rust_debug_str(&replacement)
        ));
        if replacements == 0 {
            say("  (no matching text found - output is an unchanged copy; \
                 scanned/image-only PDFs have no text layer to replace)");
        }
    }

    let kept: Vec<u32>;
    if replace_only {
        kept = (1..=pages_in).collect();
    } else {
        let total = delete_unwanted_pages(&mut doc, mod_, remainder, exclude_matched)
            .map_err(|e: String| JsValue::from_str(&e))?;
        let _ = &mut say;
        kept = kept_numbers(total, mod_, remainder, exclude_matched);
        if kept.is_empty() {
            return Err(JsValue::from_str(
                "filtering would remove every page of this PDF",
            ));
        }
    }

    let mut bytes: Vec<u8> = Vec::new();
    doc.save_to(&mut bytes)
        .map_err(|e| JsValue::from_str(&format!("could not save output: {e}")))?;
    // Verify page count from the produced bytes, like the native path does.
    let check = Document::load_mem(&bytes).map_err(|e| JsValue::from_str(&format!("{e}")))?;
    let actual = check.get_pages().len();
    if actual != kept.len() {
        return Err(JsValue::from_str(&format!(
            "output has {actual} pages, expected {}",
            kept.len()
        )));
    }
    say(&format!(
        "{} pages -> kept {} (removed {})",
        pages_in,
        kept.len(),
        pages_in as usize - kept.len()
    ));

    let out = js_sys::Object::new();
    let arr = js_sys::Uint8Array::from(&bytes[..]);
    set_prop(&out, "data", &arr);
    set_prop(&out, "log", &JsValue::from_str(&log));
    set_prop(&out, "pagesIn", &JsValue::from_f64(pages_in as f64));
    set_prop(&out, "pagesOut", &JsValue::from_f64(kept.len() as f64));
    set_prop(
        &out,
        "replacements",
        &JsValue::from_f64(replacements as f64),
    );
    let kept_arr = js_sys::Array::new();
    for n in &kept {
        kept_arr.push(&JsValue::from_f64(*n as f64));
    }
    set_prop(&out, "kept", &kept_arr);
    Ok(out.into())
}

/// Default result file name for a given input file name (same naming as
/// the CLI).
///
/// * keep mode: `<stem>_<remainder>mod<mod><suffix>.pdf` — the user's
///   `suffix` is appended after the dynamic `_<residue>mod<mod>` part; an
///   empty string keeps just `_<residue>mod<mod>`.
/// * exclude mode: `<prefix><stem>_<remainder>mod<mod>.pdf` — the filter
///   suffix is NOT used here.
/// * replace-only: `<stem><replaced_label><replaced_suffix>.pdf`.
#[wasm_bindgen(js_name = defaultOutputName)]
#[allow(clippy::too_many_arguments)]
pub fn default_output_name(
    input_name: &str,
    mod_: u32,
    remainder: u32,
    exclude: bool,
    keep_suffix: &str,
    prefix: &str,
    replace_only: bool,
    replaced_label: &str,
    replaced_suffix: &str,
) -> String {
    let name = std::path::Path::new(input_name);
    let m = mod_.max(1);
    let r = remainder % m;
    let path = if replace_only {
        pdf_filter_next::engine::default_replace_output(
            name,
            None,
            replaced_suffix,
            "",
            replaced_label,
        )
    } else if exclude {
        // Exclude mode: `<prefix><stem>.pdf` — the filter suffix is include-only.
        default_output(name, m, r, None, true, "", prefix, "")
    } else {
        // Keep (include) mode: `<stem>_<residue>mod<mod><filter suffix>.pdf`.
        default_output(name, m, r, None, false, keep_suffix, prefix, "")
    };
    path.file_name()
        .unwrap_or_default()
        .to_string_lossy()
        .into_owned()
}
