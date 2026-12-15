//! End-to-end CLI tests against a 12-page reportlab fixture where
//! page N contains "Page N UniqueMarkerN Hello Hello Hello".

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

fn fixture() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/book.pdf")
}

fn temp_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "pdf-filter-rs-test-{}-{}",
        std::process::id(),
        tag
    ));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn copy_fixture(dir: &Path) -> PathBuf {
    fs::create_dir_all(dir).unwrap();
    let dst = dir.join("book.pdf");
    fs::copy(fixture(), &dst).unwrap();
    dst
}

fn run(dir: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_pdf-filter-next"))
        .args(args)
        .current_dir(dir)
        .output()
        .expect("run pdf-filter")
}

fn stdout(out: &Output) -> String {
    String::from_utf8_lossy(&out.stdout).into_owned()
}

fn page_count(path: &Path) -> usize {
    pdf_filter_next::engine::count_pages(path).expect("count pages")
}

fn page_text(path: &Path, page: u32) -> String {
    let doc = lopdf::Document::load(path).expect("load output");
    doc.extract_text(&[page]).expect("extract text")
}

fn all_text(path: &Path, pages: u32) -> String {
    let doc = lopdf::Document::load(path).expect("load output");
    let nums: Vec<u32> = (1..=pages).collect();
    doc.extract_text(&nums).expect("extract text")
}

#[test]
fn default_filter_keeps_1mod5() {
    let dir = temp_dir("default");
    let src = copy_fixture(&dir);
    let out = run(&dir, &[src.to_str().unwrap()]);
    assert!(out.status.success(), "stderr: {}", stdout(&out));
    let result = dir.join("result/book_1mod5_gelartanggal.pdf");
    assert!(result.exists(), "missing {result:?}");
    assert_eq!(page_count(&result), 3);
    let text = all_text(&result, 3);
    for marker in ["UniqueMarker1", "UniqueMarker6", "UniqueMarker11"] {
        assert!(text.contains(marker), "expected {marker} in: {text}");
    }
    assert!(!text.contains("UniqueMarker2"));
    assert!(stdout(&out).contains("12 pages -> kept 3 [1, 6, 11] (removed 9)"));
}

#[test]
fn exclude_matched() {
    let dir = temp_dir("exclude");
    let src = copy_fixture(&dir);
    let out = run(&dir, &[src.to_str().unwrap(), "--exclude-matched"]);
    assert!(out.status.success(), "stdout: {}", stdout(&out));
    let result = dir.join("result/no-cover_book_gelartanggal.pdf");
    assert!(result.exists());
    assert_eq!(page_count(&result), 9);
    assert!(page_text(&result, 1).contains("UniqueMarker2"));
}

#[test]
fn explicit_output_and_custom_naming() {
    let dir = temp_dir("naming");
    let src = copy_fixture(&dir);
    let out = run(
        &dir,
        &[
            src.to_str().unwrap(),
            "--mod",
            "3",
            "--remainder",
            "2",
            "--prefix",
            "skip-",
            "--suffix",
            "_v2",
            "--folder-name",
            "out",
            "--exclude-matched",
        ],
    );
    assert!(out.status.success(), "stdout: {}", stdout(&out));
    let result = dir.join("out/skip-book_v2.pdf");
    assert!(result.exists(), "missing {result:?}");
    assert_eq!(page_count(&result), 8); // removed 2,5,8,11

    let explicit = dir.join("mine.pdf");
    let out = run(
        &dir,
        &[src.to_str().unwrap(), "-o", explicit.to_str().unwrap()],
    );
    assert!(out.status.success());
    assert_eq!(page_count(&explicit), 3);
}

#[test]
fn replace_only_last_per_page_default() {
    let dir = temp_dir("replace-last");
    let src = copy_fixture(&dir);
    let out = run(
        &dir,
        &[
            src.to_str().unwrap(),
            "--find",
            "Hello",
            "--replace",
            "Hi",
            "--replace-only",
        ],
    );
    assert!(out.status.success(), "stdout: {}", stdout(&out));
    let result = dir.join("result/book_replaced_gelartanggal.pdf");
    assert!(result.exists());
    assert_eq!(page_count(&result), 12);
    let text = all_text(&result, 12);
    // Each page: last "Hello" -> "Hi", first two stay.
    assert_eq!(text.matches("Hi").count(), 12);
    assert_eq!(text.matches("Hello").count(), 24);
    assert!(stdout(&out).contains("replaced 12 occurrence(s)"));
}

#[test]
fn replace_all_occurrences() {
    let dir = temp_dir("replace-all");
    let src = copy_fixture(&dir);
    let out = run(
        &dir,
        &[
            src.to_str().unwrap(),
            "--find",
            "hello",
            "--replace",
            "Hi",
            "--ignore-case",
            "--all-occurrences",
            "--replace-only",
        ],
    );
    assert!(out.status.success(), "stdout: {}", stdout(&out));
    let result = dir.join("result/book_replaced_gelartanggal.pdf");
    let text = all_text(&result, 12);
    assert_eq!(text.matches("Hi").count(), 36);
    assert!(!text.to_lowercase().contains("hello"));
}

#[test]
fn replace_then_filter() {
    let dir = temp_dir("replace-filter");
    let src = copy_fixture(&dir);
    let out = run(
        &dir,
        &[
            src.to_str().unwrap(),
            "--find",
            "Hello",
            "--replace",
            "Hi",
            "--all-occurrences",
        ],
    );
    assert!(out.status.success(), "stdout: {}", stdout(&out));
    let result = dir.join("result/book_1mod5_gelartanggal.pdf");
    assert!(result.exists());
    assert_eq!(page_count(&result), 3);
    let text = all_text(&result, 3);
    assert_eq!(text.matches("Hi").count(), 9);
    assert!(!fs::read_dir(dir.join("result"))
        .unwrap()
        .flatten()
        .any(|e| e.file_name().to_string_lossy().contains(".replacing.")));
}

#[test]
fn zero_replacements_still_produces_copy() {
    let dir = temp_dir("replace-zero");
    let src = copy_fixture(&dir);
    let out = run(
        &dir,
        &[
            src.to_str().unwrap(),
            "--find",
            "NoSuchText",
            "--replace",
            "X",
            "--replace-only",
        ],
    );
    assert!(out.status.success(), "stdout: {}", stdout(&out));
    assert!(stdout(&out).contains("replaced 0 occurrence(s)"));
    let result = dir.join("result/book_replaced_gelartanggal.pdf");
    assert_eq!(page_count(&result), 12);
}

#[test]
fn usage_errors() {
    let dir = temp_dir("errors");
    let src = copy_fixture(&dir);
    let a = src.to_str().unwrap();
    let second = copy_fixture(&dir.join("sub"));
    // -o with two inputs -> exit 2
    let out = run(&dir, &[a, second.to_str().unwrap(), "-o", "x.pdf"]);
    assert_eq!(out.status.code(), Some(2));
    // --mod 0 -> exit 2
    let out = run(&dir, &[a, "--mod", "0"]);
    assert_eq!(out.status.code(), Some(2));
    // --replace without --find -> exit 2
    let out = run(&dir, &[a, "--replace", "x"]);
    assert_eq!(out.status.code(), Some(2));
    // --replace-only without --find -> exit 2
    let out = run(&dir, &[a, "--replace-only"]);
    assert_eq!(out.status.code(), Some(2));
    // missing file -> exit 1, loud error
    let out = run(&dir, &["does-not-exist.pdf"]);
    assert_eq!(out.status.code(), Some(1));
    assert!(stdout(&out).contains("Error: file not found"));
}

#[test]
fn folder_scan_skips_own_outputs() {
    let dir = temp_dir("folder");
    let src = copy_fixture(&dir);
    let out1 = run(&dir, &[dir.to_str().unwrap()]);
    assert!(out1.status.success(), "stdout: {}", stdout(&out1));
    // Copy a fake previous output into the scanned folder, re-run:
    // it must be skipped, so still exactly 1 file processed.
    fs::copy(&src, dir.join("other_1mod5_gelartanggal.pdf")).unwrap();
    let out2 = run(&dir, &[dir.to_str().unwrap()]);
    assert!(out2.status.success(), "stdout: {}", stdout(&out2));
    assert!(
        stdout(&out2).contains("book.pdf: 12 pages"),
        "stdout: {}",
        stdout(&out2)
    );
    assert!(!stdout(&out2).contains("other_1mod5"));
}

#[test]
fn no_suffix_means_no_suffix() {
    let dir = temp_dir("nosuffix");
    let src = copy_fixture(&dir);
    let out = run(&dir, &[src.to_str().unwrap(), "--no-suffix"]);
    assert!(out.status.success());
    assert!(dir.join("result/book_1mod5.pdf").exists());
}
