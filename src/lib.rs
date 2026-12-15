//! PDF page filter + text replacement, rewritten in Rust from the
//! original Python tool (`pdf-1mod5-filter`).
//!
//! Keeps pages where `page % mod == residue` (defaults: 1 mod 5, i.e.
//! pages 1, 6, 11, 16, ...) or, in exclude mode, removes those pages.
//! Optionally find-and-replaces text before/without filtering. Every
//! setting (mod, residue, prefix, suffix, output folder, replaced
//! label) is configurable; the constants below are only the defaults.

pub mod base14_widths;
pub mod cli;
pub mod engine;
#[cfg(feature = "gui")]
pub mod gui;
pub mod replace;

pub use engine::{
    default_output, default_replace_output, expand_inputs, filter_pdf, looks_like_output,
    process_file, process_files_sync, process_replace_file, process_replace_sync,
};
pub use replace::replace_text;

pub const DEFAULT_MOD: u32 = 5;
pub const DEFAULT_REMAINDER: u32 = 1;
/// Default trailing suffix appended to result filenames (before `.pdf`).
pub const RESULT_TRAILING_SUFFIX: &str = "_gelartanggal";
/// Default filename prefix for exclude-mode results.
pub const DEFAULT_PREFIX: &str = "no-cover_";
/// Default subfolder (next to each source file) that receives results.
pub const DEFAULT_RESULT_FOLDER: &str = "result";
/// Default filename segment identifying text-replaced results.
pub const DEFAULT_REPLACED_LABEL: &str = "_replaced";
