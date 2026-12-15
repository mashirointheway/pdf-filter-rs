//! Command-line interface, mirroring `filter_pdf.py`'s `main()`
//! (flags, defaults, messages and exit codes: 0 ok, 1 some files
//! failed / none found, 2 usage error).

use std::io::{IsTerminal, Write};
use std::path::{Path, PathBuf};

use clap::Parser;

use crate::engine::{
    default_output, default_replace_output, expand_inputs, expanduser, process_file,
    process_replaced_file, process_replace_file, rust_debug_str,
};
use crate::{
    DEFAULT_MOD, DEFAULT_PREFIX, DEFAULT_REMAINDER, DEFAULT_REPLACED_LABEL,
    DEFAULT_RESULT_FOLDER, RESULT_TRAILING_SUFFIX,
};

#[derive(Parser, Debug)]
#[command(
    name = "pdf-filter-next",
    version,
    about = "Keep only pages where page number % mod == residue (defaults: 1 mod 5, i.e. 1, 6, 11, 16, ...) and remove the rest. With --exclude-matched the matching pages are removed instead. Mod, residue, prefix, suffix and output folder are all configurable."
)]
pub struct Cli {
    /// One or more PDF files, or folder(s) of PDFs. Omit to open the GUI (if compiled in) or a prompt.
    #[arg(value_name = "INPUT")]
    pub input: Vec<String>,

    /// Output PDF path (single-file mode only)
    #[arg(short = 'o', long = "output", value_name = "OUTPUT")]
    pub output: Option<PathBuf>,

    /// Folder for all results (overrides --folder-name)
    #[arg(long = "out-dir", value_name = "DIR")]
    pub out_dir: Option<PathBuf>,

    /// Subfolder next to each source file that receives results (default: "result"; pass '' to save alongside the source)
    #[arg(long = "folder-name", value_name = "NAME", default_value = DEFAULT_RESULT_FOLDER)]
    pub folder_name: String,

    /// Trailing suffix for result filenames (default: "_gelartanggal"; pass '' for no suffix)
    #[arg(long = "suffix", value_name = "SUFFIX", default_value = RESULT_TRAILING_SUFFIX)]
    pub suffix: String,

    /// Do not add the trailing suffix (shortcut for --suffix '')
    #[arg(long = "no-suffix")]
    pub no_suffix: bool,

    /// Filename prefix for exclude-mode results (default: "no-cover_")
    #[arg(long = "prefix", value_name = "PREFIX", default_value = DEFAULT_PREFIX)]
    pub prefix: String,

    /// Filename segment for text-replacement results (default: "_replaced")
    #[arg(long = "replaced-label", value_name = "LABEL", default_value = DEFAULT_REPLACED_LABEL)]
    pub replaced_label: String,

    /// Remove the matching pages (page % mod == residue) and keep all others. Output uses --prefix. (--exclude-1mod5 is kept as an alias.)
    #[arg(long = "exclude-matched", alias = "exclude-1mod5")]
    pub exclude_matched: bool,

    /// Modulo divisor (default: 5)
    #[arg(long = "mod", value_name = "MOD", default_value_t = DEFAULT_MOD as i64)]
    pub modulus: i64,

    /// Residue (remainder) to keep/remove (default: 1)
    #[arg(long = "remainder", value_name = "REMAINDER", default_value_t = DEFAULT_REMAINDER as i64)]
    pub remainder: i64,

    /// Text to search for and replace (applied before the page filter unless --replace-only is given)
    #[arg(long = "find", value_name = "TEXT")]
    pub find: Option<String>,

    /// Replacement text (default: empty, i.e. delete the found text)
    #[arg(long = "replace", value_name = "TEXT")]
    pub replace: Option<String>,

    /// Match --find case-insensitively (default: exact case)
    #[arg(long = "ignore-case")]
    pub ignore_case: bool,

    /// Replace every occurrence. By default only the last match on each page is replaced.
    #[arg(long = "all-occurrences")]
    pub all_occurrences: bool,

    /// Only replace text; do not filter pages. Output: <folder>/<name><replaced-label><suffix>.pdf
    #[arg(long = "replace-only")]
    pub replace_only: bool,

    /// Open the graphical interface (requires a build with --features gui)
    #[arg(long = "gui")]
    pub gui: bool,
}

fn launch_gui() -> i32 {
    #[cfg(feature = "gui")]
    {
        crate::gui::main();
        0
    }
    #[cfg(not(feature = "gui"))]
    {
        eprintln!(
            "Error: --gui needs a build with the GUI included: cargo build --release --features gui"
        );
        2
    }
}

fn prompt_for_files() -> Vec<String> {
    print!("Type PDF path(s), separated by spaces, then press Enter: ");
    let _ = std::io::stdout().flush();
    let mut answer = String::new();
    if std::io::stdin().read_line(&mut answer).is_err() {
        return Vec::new();
    }
    answer
        .trim()
        .trim_matches('"')
        .split_whitespace()
        .map(|s| s.to_string())
        .collect()
}

pub fn main() -> i32 {
    let args = Cli::parse();
    run(args)
}

pub fn run(args: Cli) -> i32 {
    if args.gui {
        return launch_gui();
    }

    if args.modulus <= 0 {
        eprintln!("Error: --mod must be a positive integer.");
        return 2;
    }
    let modulus = u32::try_from(args.modulus).unwrap_or(u32::MAX);
    let remainder = args.remainder.rem_euclid(args.modulus);
    let remainder = u32::try_from(remainder).unwrap_or(u32::MAX);
    let out_dir = args.out_dir.clone();

    if args.replace_only && args.find.is_none() {
        eprintln!("Error: --replace-only requires --find TEXT.");
        return 2;
    }
    if args.replace.is_some() && args.find.is_none() {
        eprintln!("Error: --replace requires --find TEXT.");
        return 2;
    }
    let replacement = args.replace.clone().unwrap_or_default();
    let result_suffix: &str = if args.no_suffix { "" } else { &args.suffix };
    let last_only = !args.all_occurrences;

    let input_strs: Vec<String> = if !args.input.is_empty() {
        args.input.clone()
    } else {
        #[cfg(feature = "gui")]
        {
            // Like the Python original, running with no arguments
            // opens a graphical picker (here: the full GUI).
            return launch_gui();
        }
        #[cfg(not(feature = "gui"))]
        {
            if std::io::stdin().is_terminal() {
                prompt_for_files()
            } else {
                Vec::new()
            }
        }
    };
    if input_strs.is_empty() {
        println!(
            "No input file selected. Usage: pdf-filter <file.pdf> [more.pdf ...] [-o output.pdf]"
        );
        return 2;
    }

    let paths: Vec<PathBuf> = input_strs
        .iter()
        .map(|s| expanduser(Path::new(s.trim().trim_matches('"'))))
        .collect();
    let files = expand_inputs(&paths, &args.prefix, result_suffix);
    if files.is_empty() {
        println!("No PDF files found in the selected folder(s).");
        return 1;
    }

    if args.output.is_some() && files.len() != 1 {
        eprintln!("Error: -o/--output can only be used with a single input file.");
        return 2;
    }
    if args.output.is_some() && out_dir.is_some() {
        eprintln!("Error: use either -o or --out-dir, not both.");
        return 2;
    }

    if files.len() > 1 {
        println!("Processing {} file(s)...\n", files.len());
    }

    let mut ok = 0usize;
    for pdf in &files {
        let pdf_name = pdf
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned();
        let mut log = |msg: &str| println!("{msg}");

        if args.replace_only {
            let rout: Option<PathBuf> = if let Some(out) = &args.output {
                Some(out.clone())
            } else if let Some(dir) = &out_dir {
                Some(default_replace_output(
                    pdf,
                    Some(dir),
                    result_suffix,
                    &args.folder_name,
                    &args.replaced_label,
                ))
            } else {
                None
            };
            if process_replace_file(
                pdf,
                rout.as_deref(),
                args.find.as_deref().unwrap_or_default(),
                &replacement,
                args.ignore_case,
                result_suffix,
                &args.folder_name,
                &args.replaced_label,
                last_only,
                &mut log,
            ) {
                ok += 1;
            }
            println!();
            continue;
        }

        let out: PathBuf = if let Some(o) = &args.output {
            o.clone()
        } else {
            default_output(
                pdf,
                modulus,
                remainder,
                out_dir.as_deref(),
                args.exclude_matched,
                result_suffix,
                &args.prefix,
                &args.folder_name,
            )
        };

        if let Some(find) = &args.find {
            // Combined replace+filter in one loaded document: no
            // `.replacing.pdf` intermediate is ever written or re-parsed.
            if process_replaced_file(
                pdf,
                Some(&out),
                find,
                &replacement,
                args.ignore_case,
                last_only,
                modulus,
                remainder,
                args.exclude_matched,
                &mut log,
            ) {
                ok += 1;
            }
        } else if process_file(
            pdf,
            Some(&out),
            modulus,
            remainder,
            args.exclude_matched,
            result_suffix,
            &args.prefix,
            &args.folder_name,
            &mut log,
        ) {
            ok += 1;
        }
        println!();
    }

    println!("Done: {ok}/{} file(s) processed.", files.len());
    if ok != files.len() {
        println!("Some files failed - see the errors above for each one.");
    }
    if ok == files.len() {
        0
    } else {
        1
    }
}
