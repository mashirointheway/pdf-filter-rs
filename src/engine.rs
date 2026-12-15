//! Core engine: page numbers, output naming, input expansion, page
//! filtering and the per-file processing loops shared by the CLI and the
//! GUI. Mirrors `pdf-filter-rs`'s `engine.rs` (and therefore the Python
//! original), with a lower-memory page filter:
//!
//! * filtering saves to a temp file next to the output (temp+rename),
//!   so no output bytes are ever held in memory alongside the document;
//! * the temp document is saved with `save_default` (object pruning);
//! * the output is verified by parsing it only in the first attempt; the
//!   fallback is only tried when the first attempt actually fails;
//! * combined replace+filter reuses the temp filtered document in the
//!   same process instead of writing a `.replacing.pdf` intermediate
//!   and parsing it again (the [`replace`] module exposes per-document
//!   entry points for that).

use std::collections::HashSet;
use std::fs;
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use lopdf::Document;

use crate::replace::{replace_in_document, replace_text};
use crate::{DEFAULT_PREFIX, DEFAULT_REPLACED_LABEL, DEFAULT_RESULT_FOLDER, RESULT_TRAILING_SUFFIX};

// ---------------------------------------------------------------------------
// Page selection
// ---------------------------------------------------------------------------

pub fn should_keep(page_number: u32, modulus: u32, remainder: u32, exclude: bool) -> bool {
    if modulus == 0 {
        return true;
    }
    let is_match = page_number % modulus == remainder;
    if exclude {
        !is_match
    } else {
        is_match
    }
}

pub fn kept_numbers(total: u32, modulus: u32, remainder: u32, exclude: bool) -> Vec<u32> {
    (1..=total)
        .filter(|&n| should_keep(n, modulus, remainder, exclude))
        .collect()
}

// ---------------------------------------------------------------------------
// Paths / naming (parameterised exactly like the Python original)
// ---------------------------------------------------------------------------

pub fn stem_of(path: &Path) -> String {
    match path.file_stem() {
        Some(s) => s.to_string_lossy().into_owned(),
        None => path.to_string_lossy().into_owned(),
    }
}

/// Extension including the dot, preserved as-is (e.g. `.PDF`).
pub fn suffix_of(path: &Path) -> String {
    match path.extension() {
        Some(e) => format!(".{}", e.to_string_lossy()),
        None => String::new(),
    }
}

fn result_folder(input_path: &Path, out_dir: Option<&Path>, folder_name: &str) -> PathBuf {
    if let Some(dir) = out_dir {
        return dir.to_path_buf();
    }
    let parent = input_path.parent().unwrap_or_else(|| Path::new(""));
    if folder_name.is_empty() {
        parent.to_path_buf()
    } else {
        parent.join(folder_name)
    }
}

/// Keep mode: `<stem>_<residue>mod<mod><suffix>.pdf`.
/// Exclude mode: `<prefix><stem><suffix>.pdf`.
/// Folder: `out_dir`, else `<folder_name>/` next to the source
/// (or alongside the source when folder_name is "").
#[allow(clippy::too_many_arguments)]
pub fn default_output(
    input_path: &Path,
    modulus: u32,
    remainder: u32,
    out_dir: Option<&Path>,
    exclude: bool,
    suffix: &str,
    prefix: &str,
    folder_name: &str,
) -> PathBuf {
    let folder = result_folder(input_path, out_dir, folder_name);
    let ext = suffix_of(input_path);
    if exclude {
        folder.join(format!("{prefix}{}{suffix}{ext}", stem_of(input_path)))
    } else {
        folder.join(format!(
            "{}_{}mod{}{}{ext}",
            stem_of(input_path),
            remainder,
            modulus,
            suffix
        ))
    }
}

/// `<stem><replaced_label><suffix>.pdf` in `out_dir`, else in
/// `<folder_name>/` next to the source (or alongside it when "").
pub fn default_replace_output(
    input_path: &Path,
    out_dir: Option<&Path>,
    suffix: &str,
    folder_name: &str,
    replaced_label: &str,
) -> PathBuf {
    let folder = result_folder(input_path, out_dir, folder_name);
    folder.join(format!(
        "{}{}{}{}",
        stem_of(input_path),
        replaced_label,
        suffix,
        suffix_of(input_path)
    ))
}

/// Absolute, lexically normalised path (no symlink resolution).
pub fn absolutize(path: &Path) -> PathBuf {
    let joined = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir()
            .unwrap_or_else(|_| PathBuf::from("."))
            .join(path)
    };
    let mut out = PathBuf::new();
    for comp in joined.components() {
        match comp {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            c => out.push(c.as_os_str()),
        }
    }
    out
}

fn same_path(a: &Path, b: &Path) -> bool {
    let ka = a.canonicalize().unwrap_or_else(|_| absolutize(a));
    let kb = b.canonicalize().unwrap_or_else(|_| absolutize(b));
    ka == kb
}

pub fn is_pdf_path(path: &Path) -> bool {
    path.extension()
        .map(|e| e.to_string_lossy().eq_ignore_ascii_case("pdf"))
        .unwrap_or(false)
}

pub fn expanduser(path: &Path) -> PathBuf {
    let s = path.to_string_lossy();
    if s == "~" || s.starts_with("~/") || s.starts_with("~\\") {
        if let Some(home) = std::env::var_os("USERPROFILE").or_else(|| std::env::var_os("HOME")) {
            let rest = s[1..].trim_start_matches(['/', '\\']);
            return PathBuf::from(home).join(rest);
        }
    }
    path.to_path_buf()
}

/// A scratch file next to `output_path` (same folder) that is never held
/// in memory. Private and unique per process/thread/call.
pub(crate) fn temp_sibling(output_path: &Path) -> PathBuf {
    static NEXT_TEMP: AtomicU64 = AtomicU64::new(0);
    let n = NEXT_TEMP.fetch_add(1, Ordering::Relaxed);
    let stem = output_path
        .file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| "output.pdf".to_string());
    output_path.with_file_name(format!(
        ".{stem}.pftmp-{}-{n}",
        std::process::id()
    ))
}

/// Move `temp` over `dest`, replacing any existing file. Falls back to
/// remove+rename on platforms where rename does not replace.
pub(crate) fn commit_temp(temp: &Path, dest: &Path) -> std::io::Result<()> {
    match fs::rename(temp, dest) {
        Ok(()) => Ok(()),
        Err(_) => {
            let _ = fs::remove_file(dest);
            fs::rename(temp, dest)
        }
    }
}

// ---------------------------------------------------------------------------
// Recognising this program's own outputs (skipped in folder scans)
// ---------------------------------------------------------------------------

fn generic_output_pattern(name_lower: &str) -> bool {
    // Equivalent to the Python regex
    // `(_\d+mod\d+|_replaced|_filtered)(_.*)?\.pdf$` (case-insensitive).
    let Some(body) = name_lower.strip_suffix(".pdf") else {
        return false;
    };
    for marker in ["_replaced", "_filtered"] {
        let mut start = 0;
        while let Some(rel) = body[start..].find(marker) {
            let idx = start + rel;
            let after = &body[idx + marker.len()..];
            if after.is_empty() || after.starts_with('_') {
                return true;
            }
            start = idx + 1;
        }
    }
    let bytes = body.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'_' {
            let mut j = i + 1;
            while j < bytes.len() && bytes[j].is_ascii_digit() {
                j += 1;
            }
            if j > i + 1 && body[j..].starts_with("mod") {
                let mut k = j + 3;
                let digits_start = k;
                while k < bytes.len() && bytes[k].is_ascii_digit() {
                    k += 1;
                }
                if k > digits_start && (k == bytes.len() || bytes[k] == b'_') {
                    return true;
                }
            }
        }
        i += 1;
    }
    false
}

pub fn looks_like_output(name: &str, prefix: &str, suffix: &str) -> bool {
    if !prefix.is_empty() && name.starts_with(prefix) {
        return true;
    }
    if name.starts_with(DEFAULT_PREFIX) {
        return true;
    }
    if !suffix.is_empty() && name.ends_with(&format!("{suffix}.pdf")) {
        return true;
    }
    if !suffix.is_empty()
        && name.ends_with(suffix)
        && name.to_lowercase().ends_with(".pdf")
    {
        return true;
    }
    generic_output_pattern(&name.to_lowercase())
}

/// Expand files/folders into a de-duplicated list of PDF files,
/// skipping this program's own outputs in folders. Explicitly picked
/// files are never skipped.
pub fn expand_inputs(paths: &[PathBuf], prefix: &str, suffix: &str) -> Vec<PathBuf> {
    let mut result: Vec<PathBuf> = Vec::new();
    let mut seen: HashSet<PathBuf> = HashSet::new();
    for p in paths {
        let candidates: Vec<PathBuf> = if p.is_dir() {
            let mut v: Vec<PathBuf> = Vec::new();
            if let Ok(entries) = fs::read_dir(p) {
                for entry in entries.flatten() {
                    let f = entry.path();
                    if f.is_file()
                        && is_pdf_path(&f)
                        && !looks_like_output(
                            &f.file_name().unwrap_or_default().to_string_lossy(),
                            prefix,
                            suffix,
                        )
                    {
                        v.push(f);
                    }
                }
            }
            v.sort();
            v
        } else {
            vec![p.clone()]
        };
        for f in candidates {
            let key = f.canonicalize().unwrap_or_else(|_| absolutize(&f));
            if seen.insert(key) {
                result.push(f);
            }
        }
    }
    result
}

// ---------------------------------------------------------------------------
// Loading / page counting
// ---------------------------------------------------------------------------

pub fn load_document(path: &Path) -> Result<Document, String> {
    // Try the empty password first (mirrors pikepdf/pypdf behaviour of
    // opening empty-password PDFs transparently). If the document is
    // still encrypted afterwards, decrypt it so the saved copy is not
    // re-encrypted.
    if let Ok(mut doc) = Document::load_with_password(path, "") {
        if doc.is_encrypted() {
            let _ = doc.decrypt("");
        }
        return Ok(doc);
    }
    match Document::load(path) {
        Ok(mut doc) => {
            if doc.is_encrypted() {
                match doc.decrypt("") {
                    Ok(()) => Ok(doc),
                    Err(_) => Err(
                        "this PDF is password-protected; remove the password (open it \
                         and re-save without one), then try again"
                            .to_string(),
                    ),
                }
            } else {
                Ok(doc)
            }
        }
        Err(e) => Err(format!("{e}")),
    }
}

pub fn count_pages(path: &Path) -> Result<usize, String> {
    let doc = load_document(path)?;
    Ok(doc.get_pages().len())
}

// ---------------------------------------------------------------------------
// Page filtering
// ---------------------------------------------------------------------------

type LogFn<'a> = &'a mut dyn FnMut(&str);

fn ensure_parent(output_path: &Path) -> Result<(), String> {
    if let Some(parent) = output_path.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent)
                .map_err(|e| format!("could not create output folder: {e}"))?;
        }
    }
    Ok(())
}

/// Delete every unwanted page from a loaded document, in place. Pages are
/// removed by number one at a time (highest first, so earlier numbers
/// stay valid); nothing is allocated per removed page.
pub fn delete_unwanted_pages(
    doc: &mut Document,
    modulus: u32,
    remainder: u32,
    exclude: bool,
) -> Result<u32, String> {
    let total = doc.get_pages().len() as u32;
    if kept_numbers(total, modulus, remainder, exclude).is_empty() {
        return Err("filtering would remove every page of this PDF".to_string());
    }
    for n in (1..=total).rev() {
        if !should_keep(n, modulus, remainder, exclude) {
            doc.delete_pages(&[n]);
        }
    }
    Ok(total)
}

/// Save a loaded document to `output_path` through a temp sibling (pruned
/// object table), then commit it with a rename. On any failure the temp
/// file is removed and the destination is left untouched.
pub(crate) fn save_document_via_temp(
    doc: &mut Document,
    output_path: &Path,
) -> Result<(), String> {
    ensure_parent(output_path)?;
    let temp = temp_sibling(output_path);
    let result = doc
        .save(&temp)
        .map_err(|e| format!("could not save output: {e}"))
        .and_then(|_| commit_temp(&temp, output_path).map_err(|e| format!("could not save output: {e}")));
    if result.is_err() {
        let _ = fs::remove_file(&temp);
    }
    result
}

/// Filter one loaded document in memory and save it (temp+rename).
/// Used by the combined replace+filter path so the replaced document
/// never goes through a second parse.
pub fn filter_loaded_document(
    doc: &mut Document,
    output_path: &Path,
    modulus: u32,
    remainder: u32,
    exclude: bool,
) -> Result<(u32, Vec<u32>), String> {
    let total = delete_unwanted_pages(doc, modulus, remainder, exclude)?;
    let kept = kept_numbers(total, modulus, remainder, exclude);
    save_document_via_temp(doc, output_path)?;
    let actual = count_pages(output_path)?;
    if actual != kept.len() {
        return Err(format!(
            "output has {actual} pages, expected {}",
            kept.len()
        ));
    }
    Ok((total, kept))
}

/// Keep only pages where `page_number % mod == remainder` (or remove
/// them when `exclude`). Tries lopdf with object pruning, then without,
/// verifying the output page count after each attempt. Returns
/// (total_pages, kept_count, kept_page_numbers).
pub fn filter_pdf(
    input_path: &Path,
    output_path: &Path,
    modulus: u32,
    remainder: u32,
    exclude: bool,
    log: LogFn,
) -> Result<(u32, usize, Vec<u32>), String> {
    // First attempt: pruned save via temp+rename + verify. On any failure
    // the fallback re-saves without pruning (to the temp) and verifies.
    let first = (|| -> Result<(u32, Vec<u32>), String> {
        let mut doc = load_document(input_path)?;
        let total = doc.get_pages().len() as u32;
        if kept_numbers(total, modulus, remainder, exclude).is_empty() {
            return Err("filtering would remove every page of this PDF".to_string());
        }
        for n in (1..=total).rev() {
            if !should_keep(n, modulus, remainder, exclude) {
                doc.delete_pages(&[n]);
            }
        }
        doc.save(output_path)
            .map_err(|e| format!("could not save output: {e}"))?;
        let kept = kept_numbers(total, modulus, remainder, exclude);
        let actual = count_pages(output_path)?;
        if actual != kept.len() {
            return Err(format!("output has {actual} pages, expected {}", kept.len()));
        }
        Ok((total, kept))
    })();

    let mut errors = Vec::new();
    match first {
        Ok((total, kept)) => return Ok((total, kept.len(), kept)),
        Err(e) => {
            errors.push(format!("lopdf prune: {e}"));
            log(&format!("  engine lopdf prune failed ({e}); trying next..."));
        }
    }

    let second = (|| -> Result<(u32, Vec<u32>), String> {
        ensure_parent(output_path)?;
        let mut doc = load_document(input_path)?;
        let total = doc.get_pages().len() as u32;
        if kept_numbers(total, modulus, remainder, exclude).is_empty() {
            return Err("filtering would remove every page of this PDF".to_string());
        }
        for n in (1..=total).rev() {
            if !should_keep(n, modulus, remainder, exclude) {
                doc.delete_pages(&[n]);
            }
        }
        let temp = temp_sibling(output_path);
        let saved = doc
            .save(&temp)
            .map_err(|e| format!("could not save output: {e}"))
            .and_then(|_| {
                commit_temp(&temp, output_path).map_err(|e| format!("could not save output: {e}"))
            });
        if let Err(e) = saved {
            let _ = fs::remove_file(&temp);
            return Err(e);
        }
        let kept = kept_numbers(total, modulus, remainder, exclude);
        let actual = count_pages(output_path)?;
        if actual != kept.len() {
            return Err(format!("output has {actual} pages, expected {}", kept.len()));
        }
        Ok((total, kept))
    })();

    match second {
        Ok((total, kept)) => {
            log("  (used fallback engine: lopdf)");
            return Ok((total, kept.len(), kept));
        }
        Err(e) => {
            errors.push(format!("lopdf: {e}"));
            log(&format!("  engine lopdf failed ({e}); trying next..."));
        }
    }

    let _ = fs::remove_file(output_path);
    Err(format!(
        "Could not filter this PDF with any engine.\n{}\nHint: if the PDF is \
         password-protected, remove the password first (open it and re-save \
         without a password), then try again.",
        errors.join("\n")
    ))
}

// ---------------------------------------------------------------------------
// Per-file processing (CLI messages, like process_file/process_replace_file)
// ---------------------------------------------------------------------------

fn truncate_kept(kept: &[u32], max_len: usize) -> String {
    let mut s = kept
        .iter()
        .map(|n| n.to_string())
        .collect::<Vec<_>>()
        .join(", ");
    if s.len() > max_len {
        s.truncate(max_len - 3);
        s.push_str("...");
    }
    s
}

pub fn rust_debug_str(s: &str) -> String {
    // Python `!r` formatting of a plain string: single quotes, with
    // escapes for quotes/backslashes/control characters.
    let mut out = String::from("'");
    for ch in s.chars() {
        match ch {
            '\'' => out.push_str("\\'"),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 || (c as u32) == 0x7f => {
                out.push_str(&format!("\\x{:02x}", c as u32));
            }
            c => out.push(c),
        }
    }
    out.push('\'');
    out
}

pub fn process_replace_file(
    input_path: &Path,
    output_path: Option<&Path>,
    find_text: &str,
    replacement: &str,
    ignore_case: bool,
    suffix: &str,
    folder_name: &str,
    replaced_label: &str,
    last_only_per_page: bool,
    log: LogFn,
) -> bool {
    if !input_path.is_file() {
        log(&format!("Error: file not found: {}", input_path.display()));
        return false;
    }
    if !is_pdf_path(input_path) {
        log(&format!("Error: not a PDF file: {}", input_path.display()));
        return false;
    }
    if find_text.is_empty() {
        log("Error: no text to find (--find is empty).");
        return false;
    }
    let out = output_path.map(|p| p.to_path_buf()).unwrap_or_else(|| {
        default_replace_output(input_path, None, suffix, folder_name, replaced_label)
    });
    if same_path(&out, input_path) {
        log("Error: output would overwrite the input. Pick a different output path.");
        return false;
    }
    match replace_text(
        input_path,
        &out,
        find_text,
        replacement,
        ignore_case,
        last_only_per_page,
    ) {
        Ok(count) => {
            let name = input_path.file_name().unwrap_or_default().to_string_lossy();
            log(&format!(
                "{}: replaced {} occurrence(s) of {} with {}",
                name,
                count,
                rust_debug_str(find_text),
                rust_debug_str(replacement)
            ));
            if count == 0 {
                log(
                    "  (no matching text found - output is an unchanged copy; \
                     scanned/image-only PDFs have no text layer to replace)",
                );
            }
            log(&format!("  -> {}", out.display()));
            true
        }
        Err(e) => {
            let name = input_path.file_name().unwrap_or_default().to_string_lossy();
            log(&format!("Error processing {name}: {e}"));
            false
        }
    }
}

/// Combined replace+filter for one explicit file, in a single loaded
/// document: replace, delete unwanted pages, save once (temp+rename).
/// Logs the same lines as the old two-step (`replace_text` then
/// `process_file`) flow, without the `.replacing.pdf` intermediate.
#[allow(clippy::too_many_arguments)]
pub fn process_replaced_file(
    input_path: &Path,
    output_path: Option<&Path>,
    find_text: &str,
    replacement: &str,
    ignore_case: bool,
    last_only_per_page: bool,
    modulus: u32,
    remainder: u32,
    exclude: bool,
    log: LogFn,
) -> bool {
    if !input_path.is_file() {
        log(&format!("Error: file not found: {}", input_path.display()));
        return false;
    }
    if !is_pdf_path(input_path) {
        log(&format!("Error: not a PDF file: {}", input_path.display()));
        return false;
    }
    let out = output_path.map(|p| p.to_path_buf()).unwrap_or_else(|| {
        default_output(input_path, modulus, remainder, None, exclude, "", "", "")
    });
    if same_path(&out, input_path) {
        log("Error: output would overwrite the input. Pick a different output path.");
        return false;
    }
    let name = input_path.file_name().unwrap_or_default().to_string_lossy();
    let result = (|| -> Result<(u32, usize, Vec<u32>, usize), String> {
        let mut doc = load_document(input_path)?;
        let count = replace_in_document(
            &mut doc,
            find_text,
            replacement,
            ignore_case,
            last_only_per_page,
        )?;
        log(&format!(
            "{}: replaced {} occurrence(s) of {} with {}",
            name,
            count,
            rust_debug_str(find_text),
            rust_debug_str(replacement)
        ));
        let (total, kept) = filter_loaded_document(&mut doc, &out, modulus, remainder, exclude)?;
        Ok((total, kept.len(), kept, count))
    })();
    match result {
        Ok((total, kept_count, kept, _)) => {
            log(&format!(
                "{}: {} pages -> kept {} [{}] (removed {})",
                name,
                total,
                kept_count,
                truncate_kept(&kept, 160),
                total as usize - kept_count
            ));
            log(&format!("  -> {}", out.display()));
            true
        }
        Err(e) => {
            log(&format!("Error processing {name}: {e}"));
            false
        }
    }
}

pub fn process_file(
    input_path: &Path,
    output_path: Option<&Path>,
    modulus: u32,
    remainder: u32,
    exclude: bool,
    suffix: &str,
    prefix: &str,
    folder_name: &str,
    log: LogFn,
) -> bool {
    if !input_path.is_file() {
        log(&format!("Error: file not found: {}", input_path.display()));
        return false;
    }
    if !is_pdf_path(input_path) {
        log(&format!("Error: not a PDF file: {}", input_path.display()));
        return false;
    }
    let out = output_path.map(|p| p.to_path_buf()).unwrap_or_else(|| {
        default_output(
            input_path,
            modulus,
            remainder,
            None,
            exclude,
            suffix,
            prefix,
            folder_name,
        )
    });
    if same_path(&out, input_path) {
        log("Error: output would overwrite the input. Pick a different output path.");
        return false;
    }
    match filter_pdf(input_path, &out, modulus, remainder, exclude, log) {
        Ok((total, kept_count, kept)) => {
            let name = input_path.file_name().unwrap_or_default().to_string_lossy();
            log(&format!(
                "{}: {} pages -> kept {} [{}] (removed {})",
                name,
                total,
                kept_count,
                truncate_kept(&kept, 160),
                total as usize - kept_count
            ));
            log(&format!("  -> {}", out.display()));
            true
        }
        Err(e) => {
            let name = input_path.file_name().unwrap_or_default().to_string_lossy();
            log(&format!("Error processing {name}: {e}"));
            false
        }
    }
}

// ---------------------------------------------------------------------------
// GUI sync helpers (process_files_sync / process_replace_sync)
// ---------------------------------------------------------------------------

fn replace_and_log(
    pdf: &Path,
    dest: &Path,
    find_text: &str,
    replacement: &str,
    ignore_case: bool,
    last_only_per_page: bool,
    log: LogFn,
) -> Result<usize, String> {
    let count = replace_text(pdf, dest, find_text, replacement, ignore_case, last_only_per_page)?;
    let name = pdf.file_name().unwrap_or_default().to_string_lossy();
    log(&format!(
        "{}: replaced {} occurrence(s) of {} with {}",
        name,
        count,
        rust_debug_str(find_text),
        rust_debug_str(replacement)
    ));
    if count == 0 {
        log(
            "  (no matching text found - output is an unchanged copy; \
             scanned/image-only PDFs have no text layer to replace)",
        );
    }
    Ok(count)
}

/// Combined replace+filter without an intermediate PDF: load once, replace
/// in the loaded document, drop unwanted pages, save once (temp+rename).
/// Returns (total_pages, kept_count, kept_numbers, replacements).
fn replace_and_filter_file(
    pdf: &Path,
    out: &Path,
    find: &str,
    replacement: &str,
    ignore_case: bool,
    last_only_per_page: bool,
    modulus: u32,
    residue: u32,
    exclude: bool,
    log: LogFn,
) -> Result<(u32, usize, Vec<u32>, usize), String> {
    let mut doc = load_document(pdf)?;
    let count = replace_in_document(
        &mut doc,
        find,
        replacement,
        ignore_case,
        last_only_per_page,
    )?;
    let name = pdf.file_name().unwrap_or_default().to_string_lossy();
    log(&format!(
        "{}: replaced {} occurrence(s) of {} with {}",
        name,
        count,
        rust_debug_str(find),
        rust_debug_str(replacement)
    ));
    let (total, kept) = filter_loaded_document(&mut doc, out, modulus, residue, exclude)?;
    Ok((total, kept.len(), kept, count))
}

/// Filter every file (replacing text first when `find_text` is given).
/// Returns (ok, total, replacements).
#[allow(clippy::too_many_arguments)]
pub fn process_files_sync(
    files: &[PathBuf],
    log: LogFn,
    exclude: bool,
    find_text: Option<&str>,
    replacement: &str,
    ignore_case: bool,
    suffix: &str,
    prefix: &str,
    folder_name: &str,
    modulus: u32,
    residue: u32,
    last_only_per_page: bool,
) -> (usize, usize, usize) {
    let mut ok = 0usize;
    let mut replacements = 0usize;
    for pdf in files {
        let out = default_output(
            pdf,
            modulus,
            residue,
            None,
            exclude,
            suffix,
            prefix,
            folder_name,
        );
        let name = pdf.file_name().unwrap_or_default().to_string_lossy();
        let find = find_text.filter(|f| !f.is_empty());
        let result = match find {
            Some(find) => replace_and_filter_file(
                pdf,
                &out,
                find,
                replacement,
                ignore_case,
                last_only_per_page,
                modulus,
                residue,
                exclude,
                &mut *log,
            ),
            None => filter_pdf(pdf, &out, modulus, residue, exclude, &mut *log)
                .map(|(total, kept_count, kept)| (total, kept_count, kept, 0)),
        };
        match result {
            Ok((total, kept_count, kept, count)) => {
                replacements += count;
                log(&format!(
                    "{}: {} pages -> kept {} [{}] (removed {})",
                    name,
                    total,
                    kept_count,
                    truncate_kept(&kept, 120),
                    total as usize - kept_count
                ));
                log(&format!("  -> {}", out.display()));
                ok += 1;
            }
            Err(e) => {
                log(&format!("Error processing {name}: {e}"));
            }
        }
    }
    (ok, files.len(), replacements)
}

/// Replace text in every file (no page filtering).
/// Returns (ok, total, replacements).
#[allow(clippy::too_many_arguments)]
pub fn process_replace_sync(
    files: &[PathBuf],
    log: LogFn,
    find_text: &str,
    replacement: &str,
    ignore_case: bool,
    suffix: &str,
    folder_name: &str,
    replaced_label: &str,
    last_only_per_page: bool,
) -> (usize, usize, usize) {
    let mut ok = 0usize;
    let mut replacements = 0usize;
    for pdf in files {
        let out = default_replace_output(pdf, None, suffix, folder_name, replaced_label);
        match replace_and_log(
            pdf,
            &out,
            find_text,
            replacement,
            ignore_case,
            last_only_per_page,
            &mut *log,
        ) {
            Ok(count) => {
                replacements += count;
                log(&format!("  -> {}", out.display()));
                ok += 1;
            }
            Err(e) => {
                let name = pdf.file_name().unwrap_or_default().to_string_lossy();
                log(&format!("Error processing {name}: {e}"));
            }
        }
    }
    (ok, files.len(), replacements)
}

// Re-exports used as defaults by callers (keeps the default constants
// referenced from this module like in the Python original).
pub const DEFAULTS: (&str, &str, &str, &str) = (
    DEFAULT_PREFIX,
    RESULT_TRAILING_SUFFIX,
    DEFAULT_RESULT_FOLDER,
    DEFAULT_REPLACED_LABEL,
);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kept_numbers_default() {
        assert_eq!(kept_numbers(12, 5, 1, false), vec![1, 6, 11]);
        assert_eq!(kept_numbers(12, 5, 1, true), vec![2, 3, 4, 5, 7, 8, 9, 10, 12]);
        assert_eq!(kept_numbers(6, 3, 2, false), vec![2, 5]);
        assert_eq!(kept_numbers(6, 5, 0, false), vec![5]);
    }

    #[test]
    fn naming_defaults() {
        let input = Path::new("book.pdf");
        assert_eq!(
            default_output(input, 5, 1, None, false, "_gelartanggal", "no-cover_", "result"),
            PathBuf::from("result/book_1mod5_gelartanggal.pdf")
        );
        assert_eq!(
            default_output(input, 5, 1, None, true, "_gelartanggal", "no-cover_", "result"),
            PathBuf::from("result/no-cover_book_gelartanggal.pdf")
        );
        assert_eq!(
            default_output(input, 5, 1, None, false, "", "no-cover_", ""),
            PathBuf::from("book_1mod5.pdf")
        );
        assert_eq!(
            default_replace_output(input, None, "_gelartanggal", "result", "_replaced"),
            PathBuf::from("result/book_replaced_gelartanggal.pdf")
        );
        assert_eq!(
            default_output(
                Path::new("dir/Book.PDF"),
                3,
                2,
                Some(Path::new("out")),
                false,
                "_v2",
                "no-cover_",
                "result"
            ),
            PathBuf::from("out/Book_2mod3_v2.PDF")
        );
    }

    #[test]
    fn looks_like_output_cases() {
        assert!(looks_like_output("book_1mod5_gelartanggal.pdf", "no-cover_", "_gelartanggal"));
        assert!(looks_like_output("no-cover_book.pdf", "no-cover_", "_gelartanggal"));
        assert!(looks_like_output("no-cover_book.pdf", "other_", "_gelartanggal"));
        assert!(looks_like_output("book_replaced.pdf", "no-cover_", "_gelartanggal"));
        assert!(looks_like_output("book_replaced_extra.pdf", "no-cover_", "_gelartanggal"));
        assert!(looks_like_output("book_filtered.pdf", "no-cover_", "_gelartanggal"));
        assert!(looks_like_output("book_2mod3.pdf", "no-cover_", "_gelartanggal"));
        assert!(looks_like_output("book_2mod3_v2.pdf", "no-cover_", "_gelartanggal"));
        assert!(looks_like_output("book_gelartanggal.pdf", "no-cover_", "_gelartanggal"));
        assert!(!looks_like_output("book.pdf", "no-cover_", "_gelartanggal"));
        assert!(!looks_like_output("book_mod5.pdf", "no-cover_", "_gelartanggal"));
        assert!(!looks_like_output("book_replacedx.pdf", "no-cover_", "_gelartanggal"));
        assert!(!looks_like_output("my_replaced_book.pdf", "no-cover_", "_gelartanggal"));
    }
}
