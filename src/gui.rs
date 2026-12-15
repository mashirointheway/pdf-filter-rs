//! GUI, ported from `gui_filter.py` (Tkinter) to egui.
//!
//! Same layout and behaviour: file list (Add Files / Add Folder /
//! remove / clear, drag-and-drop, double-click a row to remove it),
//! Keep-only/Exclude radios with live page examples, editable
//! Mod/Residue/Folder/Prefix/Suffix/Replaced-label, Find/Replace with
//! Ignore-case and "Only last match per page" (ticked by default),
//! Filter Pages / Replace Text Only buttons running on a worker
//! thread that only posts log/done messages back (polled every
//! 100 ms, like the Tk `_poll_queue`), and the same warning/info/
//! error dialogs (including "0 replacements" warnings driven by the
//! replacements count, with -1 meaning "no replacement requested").

use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::mpsc::{channel, Receiver, Sender};
use std::thread;

use crate::engine::{
    is_pdf_path, looks_like_output, process_files_sync, process_replace_sync, rust_debug_str,
};
use crate::{DEFAULT_MOD, DEFAULT_REMAINDER};

enum GuiMsg {
    Log(String),
    Done {
        error: Option<String>,
        ok: usize,
        total: usize,
        replacements: i64,
    },
}

#[derive(Clone)]
enum DialogKind {
    Info,
    Warning,
    Error,
}

struct Dialog {
    kind: DialogKind,
    title: String,
    message: String,
}

pub struct FilterApp {
    files: Vec<PathBuf>,
    selected: HashSet<usize>,
    mode_exclude: bool,
    mod_text: String,
    residue_text: String,
    folder: String,
    header: String,
    keep_label: String,
    exclude_label: String,
    title: String,
    last_title_sent: String,
    prefix: String,
    suffix: String,
    replaced_label: String,
    find: String,
    replace: String,
    ignore_case: bool,
    last_only: bool,
    log_text: String,
    busy: bool,
    tx: Option<Sender<GuiMsg>>,
    rx: Option<Receiver<GuiMsg>>,
    dialog: Option<Dialog>,
}

impl Default for FilterApp {
    fn default() -> Self {
        let mut app = FilterApp {
            files: Vec::new(),
            selected: HashSet::new(),
            mode_exclude: false,
            mod_text: DEFAULT_MOD.to_string(),
            residue_text: DEFAULT_REMAINDER.to_string(),
            folder: crate::DEFAULT_RESULT_FOLDER.to_string(),
            header: String::new(),
            keep_label: String::new(),
            exclude_label: String::new(),
            title: String::new(),
            last_title_sent: String::new(),
            prefix: crate::DEFAULT_PREFIX.to_string(),
            suffix: crate::RESULT_TRAILING_SUFFIX.to_string(),
            replaced_label: crate::DEFAULT_REPLACED_LABEL.to_string(),
            find: String::new(),
            replace: String::new(),
            ignore_case: false,
            last_only: true,
            log_text: String::new(),
            busy: false,
            tx: None,
            rx: None,
            dialog: None,
        };
        app.update_mode_labels();
        app
    }
}

impl FilterApp {
    fn log(&mut self, message: &str) {
        self.log_text.push_str(message);
        self.log_text.push('\n');
    }

    fn warn(&mut self, title: &str, message: String) {
        self.dialog = Some(Dialog {
            kind: DialogKind::Warning,
            title: title.to_string(),
            message,
        });
    }

    fn update_mode_labels(&mut self) {
        let (Ok(modulus), Ok(residue)) = (
            self.mod_text.trim().parse::<i64>(),
            self.residue_text.trim().parse::<i64>(),
        ) else {
            return;
        };
        if modulus <= 0 {
            return;
        }
        let first = {
            let r = residue.rem_euclid(modulus);
            if r == 0 {
                modulus
            } else {
                r
            }
        };
        let examples: Vec<String> = (0..4).map(|i| (first + i * modulus).to_string()).collect();
        let examples = examples.join(", ");
        self.keep_label = format!("Keep only {residue} mod {modulus} ({examples}...)");
        self.exclude_label = format!("Exclude {residue} mod {modulus} ({examples}...)");
        let folder = self.folder.trim();
        self.header = if !folder.is_empty() {
            format!(
                "Pages where page % {modulus} == {residue}  \u{2022}  Results go to a '{folder}' folder next to each file"
            )
        } else {
            format!(
                "Pages where page % {modulus} == {residue}  \u{2022}  Results go next to each original file"
            )
        };
        self.title = format!("PDF Filter \u{2014} {residue} mod {modulus} pages ({examples}...)");
    }

    fn page_params(&mut self) -> Option<(u32, u32)> {
        let modulus = self.mod_text.trim().parse::<i64>();
        let residue = self.residue_text.trim().parse::<i64>();
        let (Ok(modulus), Ok(residue)) = (modulus, residue) else {
            self.warn(
                "Invalid mod/residue",
                "Mod and Residue must be whole numbers.".to_string(),
            );
            return None;
        };
        if modulus < 1 || residue < 0 || residue >= modulus {
            self.warn(
                "Invalid mod/residue",
                format!(
                    "Mod must be at least 1 and Residue must be between 0 and {} (for mod {modulus}).",
                    modulus - 1
                ),
            );
            return None;
        }
        Some((modulus as u32, residue as u32))
    }

    fn status_text(&self) -> String {
        if self.files.is_empty() {
            "No files selected".to_string()
        } else {
            format!("{} file(s) selected", self.files.len())
        }
    }

    fn add_paths(&mut self, paths: Vec<PathBuf>) {
        let mut added = 0usize;
        for p in paths {
            let candidates: Vec<PathBuf> = if p.is_dir() {
                let mut v: Vec<PathBuf> = Vec::new();
                if let Ok(entries) = std::fs::read_dir(&p) {
                    for entry in entries.flatten() {
                        let f = entry.path();
                        if f.is_file()
                            && is_pdf_path(&f)
                            && !looks_like_output(
                                &f.file_name().unwrap_or_default().to_string_lossy(),
                                &self.prefix,
                                &self.suffix,
                            )
                        {
                            v.push(f);
                        }
                    }
                }
                v.sort();
                v
            } else if is_pdf_path(&p) && p.is_file() {
                vec![p]
            } else {
                continue;
            };
            for f in candidates {
                if !self.files.contains(&f) {
                    self.files.push(f);
                    added += 1;
                }
            }
        }
        if added > 0 {
            self.log(&format!("Added {added} file(s)."));
        }
    }

    fn remove_selected(&mut self) {
        let mut idxs: Vec<usize> = self.selected.iter().copied().collect();
        idxs.sort_unstable_by(|a, b| b.cmp(a));
        for idx in idxs {
            if idx < self.files.len() {
                self.files.remove(idx);
            }
        }
        self.selected.clear();
    }

    fn ensure_channel(&mut self) -> Sender<GuiMsg> {
        if self.rx.is_none() {
            let (tx, rx) = channel::<GuiMsg>();
            self.tx = Some(tx);
            self.rx = Some(rx);
        }
        self.tx.clone().expect("channel just created")
    }

    fn start_filtering(&mut self) {
        if self.busy {
            return;
        }
        if self.files.is_empty() {
            self.warn("No files", "Add at least one PDF first.".to_string());
            return;
        }
        // A filled Find box always applies replacement before filtering.
        let find_text: Option<String> = if self.find.is_empty() {
            None
        } else {
            Some(self.find.clone())
        };
        let Some((modulus, residue)) = self.page_params() else {
            return;
        };
        let exclude = self.mode_exclude;
        let mut mode_label = if exclude {
            format!("exclude {residue} mod {modulus}")
        } else {
            format!("keep only {residue} mod {modulus}")
        };
        if let Some(find) = &find_text {
            mode_label.push_str(&format!(
                ", replacing {} with {}",
                rust_debug_str(find),
                rust_debug_str(&self.replace)
            ));
        }
        if self.suffix.is_empty() {
            mode_label.push_str("; no suffix");
        }
        self.log(&format!(
            "\nFiltering {} file(s) [{mode_label}]...",
            self.files.len()
        ));
        let files = self.files.clone();
        let replacement = self.replace.clone();
        let find_for_worker = find_text.clone();
        let ignore_case = self.ignore_case;
        let suffix = self.suffix.clone();
        let prefix = self.prefix.clone();
        let folder = self.folder.clone();
        let last_only = self.last_only;
        let tx = self.ensure_channel();
        self.busy = true;
        thread::spawn(move || {
            let mut log = |msg: &str| {
                let _ = tx.send(GuiMsg::Log(msg.to_string()));
            };
            let (ok, total, replacements) = process_files_sync(
                &files,
                &mut log,
                exclude,
                find_for_worker.as_deref(),
                &replacement,
                ignore_case,
                &suffix,
                &prefix,
                &folder,
                modulus,
                residue,
                last_only,
            );
            let _ = tx.send(GuiMsg::Done {
                error: None,
                ok,
                total,
                replacements: if find_for_worker.is_some() {
                    replacements as i64
                } else {
                    -1
                },
            });
        });
    }

    fn start_replace_only(&mut self) {
        if self.busy {
            return;
        }
        if self.files.is_empty() {
            self.warn("No files", "Add at least one PDF first.".to_string());
            return;
        }
        if self.find.is_empty() {
            self.warn(
                "No text to find",
                "Type the text you want to replace in the Find box first.".to_string(),
            );
            return;
        }
        self.log(&format!(
            "\nReplacing {} with {} in {} file(s)...",
            rust_debug_str(&self.find),
            rust_debug_str(&self.replace),
            self.files.len()
        ));
        let files = self.files.clone();
        let find = self.find.clone();
        let replacement = self.replace.clone();
        let ignore_case = self.ignore_case;
        let suffix = self.suffix.clone();
        let folder = self.folder.clone();
        let replaced_label = self.replaced_label.clone();
        let last_only = self.last_only;
        let tx = self.ensure_channel();
        self.busy = true;
        thread::spawn(move || {
            let mut log = |msg: &str| {
                let _ = tx.send(GuiMsg::Log(msg.to_string()));
            };
            let (ok, total, replacements) = process_replace_sync(
                &files,
                &mut log,
                &find,
                &replacement,
                ignore_case,
                &suffix,
                &folder,
                &replaced_label,
                last_only,
            );
            let _ = tx.send(GuiMsg::Done {
                error: None,
                ok,
                total,
                replacements: replacements as i64,
            });
        });
    }

    fn poll_queue(&mut self) {
        // Receiver is not Clone: take it out, put it back when drained.
        let Some(rx) = self.rx.take() else { return };
        loop {
            match rx.try_recv() {
                Ok(GuiMsg::Log(msg)) => self.log(&msg),
                Ok(GuiMsg::Done {
                    error,
                    ok,
                    total,
                    replacements,
                }) => {
                    self.busy = false;
                    if let Some(error) = error {
                        self.log(&error);
                        self.dialog = Some(Dialog {
                            kind: DialogKind::Error,
                            title: "Error".to_string(),
                            message: error,
                        });
                    } else if ok == 0 {
                        self.log("Failed: no files could be processed. See the errors above.");
                        self.dialog = Some(Dialog {
                            kind: DialogKind::Error,
                            title: "Failed".to_string(),
                            message: format!(
                                "No files could be processed (0/{total}).\nSee the error details in the log window above."
                            ),
                        });
                    } else if replacements == 0 {
                        self.log("No text was replaced: the Find text was not found in any file.");
                        self.dialog = Some(Dialog {
                            kind: DialogKind::Warning,
                            title: "No text replaced".to_string(),
                            message: format!(
                                "Processed {ok}/{total} file(s), but 0 replacements were made \u{2014} the Find text {} was not found.\nCheck the exact spelling/case, or the PDF may be scanned images with no text layer.",
                                rust_debug_str(&self.find)
                            ),
                        });
                    } else if ok < total {
                        self.log(&format!(
                            "Partially done: {ok}/{total} file(s) processed. See errors above."
                        ));
                        self.dialog = Some(Dialog {
                            kind: DialogKind::Warning,
                            title: "Partially done".to_string(),
                            message: format!(
                                "Processed {ok}/{total} file(s).\nThe failed file(s) are listed in the log window above."
                            ),
                        });
                    } else {
                        self.log(&format!(
                            "Done: {ok}/{total} file(s) processed. Results are in each file's 'result' folder."
                        ));
                        self.dialog = Some(Dialog {
                            kind: DialogKind::Info,
                            title: "Done".to_string(),
                            message: format!(
                                "Processed {ok}/{total} file(s).\nResults are in the 'result' folder next to each original file."
                            ),
                        });
                    }
                }
                Err(std::sync::mpsc::TryRecvError::Empty) => {
                    self.rx = Some(rx);
                    break;
                }
                Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                    self.tx = None;
                    break;
                }
            }
        }
    }
}

impl eframe::App for FilterApp {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        // Drag-and-drop of files onto the window.
        let dropped: Vec<PathBuf> = ctx.input(|i| {
            i.raw
                .dropped_files
                .iter()
                .filter_map(|f| f.path.clone())
                .collect()
        });
        if !dropped.is_empty() {
            self.add_paths(dropped);
        }

        self.poll_queue();
        if self.busy {
            ctx.request_repaint_after(std::time::Duration::from_millis(100));
        }
        if self.title != self.last_title_sent {
            self.last_title_sent = self.title.clone();
            ctx.send_viewport_cmd(egui::ViewportCommand::Title(self.title.clone()));
        }

        egui::CentralPanel::default().show(ctx, |ui| {
            ui.label(&self.header);
            ui.add_space(4.0);

            // File list
            let mut remove_idx: Option<usize> = None;
            egui::ScrollArea::vertical()
                .max_height(190.0)
                .show(ui, |ui| {
                    for (idx, f) in self.files.clone().iter().enumerate() {
                        let selected = self.selected.contains(&idx);
                        let resp = ui.selectable_label(selected, f.display().to_string());
                        if resp.clicked() {
                            if ui.input(|i| i.modifiers.ctrl || i.modifiers.mac_cmd()) {
                                if !self.selected.insert(idx) {
                                    self.selected.remove(&idx);
                                }
                            } else {
                                self.selected.clear();
                                self.selected.insert(idx);
                            }
                        }
                        if resp.double_clicked() {
                            remove_idx = Some(idx);
                        }
                    }
                });
            if let Some(idx) = remove_idx {
                if idx < self.files.len() {
                    self.files.remove(idx);
                }
                self.selected.clear();
            }

            // Mode
            ui.horizontal(|ui| {
                ui.label("Mode:");
                ui.radio_value(&mut self.mode_exclude, false, self.keep_label.clone());
                ui.radio_value(&mut self.mode_exclude, true, self.exclude_label.clone());
            });

            // Settings row 1
            let mut labels_dirty = false;
            ui.horizontal(|ui| {
                ui.label("Mod:");
                labels_dirty |= ui
                    .add(egui::TextEdit::singleline(&mut self.mod_text).desired_width(48.0))
                    .changed();
                ui.label("Residue:");
                labels_dirty |= ui
                    .add(egui::TextEdit::singleline(&mut self.residue_text).desired_width(48.0))
                    .changed();
                ui.label("Folder:");
                labels_dirty |= ui
                    .add(egui::TextEdit::singleline(&mut self.folder).desired_width(110.0))
                    .changed();
            });

            // Settings row 2
            ui.horizontal(|ui| {
                ui.label("Prefix:");
                ui.add(egui::TextEdit::singleline(&mut self.prefix).desired_width(100.0));
                ui.label("Suffix:");
                ui.add(egui::TextEdit::singleline(&mut self.suffix).desired_width(120.0));
                ui.label("Replaced label:");
                ui.add(egui::TextEdit::singleline(&mut self.replaced_label).desired_width(90.0));
            });

            // Replace row
            ui.horizontal(|ui| {
                ui.label("Find:");
                ui.add(egui::TextEdit::singleline(&mut self.find).desired_width(130.0));
                ui.label("Replace with:");
                ui.add(egui::TextEdit::singleline(&mut self.replace).desired_width(130.0));
                ui.checkbox(&mut self.ignore_case, "Ignore case");
            });
            ui.horizontal(|ui| {
                ui.colored_label(
                    egui::Color32::from_gray(120),
                    "Tip: if Find is filled, Filter Pages replaces text first.",
                );
                ui.checkbox(&mut self.last_only, "Only last match per page");
            });

            if labels_dirty {
                self.update_mode_labels();
            }

            // Buttons
            let mut act_add_files = false;
            let mut act_add_folder = false;
            let mut act_remove = false;
            let mut act_clear = false;
            let mut act_filter = false;
            let mut act_replace = false;
            ui.horizontal(|ui| {
                act_add_files = ui.button("Add Files...").clicked();
                act_add_folder = ui.button("Add Folder...").clicked();
                act_remove = ui.button("Remove Selected").clicked();
                act_clear = ui.button("Clear").clicked();
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    act_filter = ui
                        .add_enabled(!self.busy, egui::Button::new("Filter Pages"))
                        .clicked();
                    act_replace = ui
                        .add_enabled(!self.busy, egui::Button::new("Replace Text Only"))
                        .clicked();
                });
            });

            ui.label(self.status_text());

            // Log
            egui::ScrollArea::vertical()
                .id_salt("log")
                .stick_to_bottom(true)
                .show(ui, |ui| {
                    ui.label(egui::RichText::new(&self.log_text).monospace());
                });

            if act_add_files {
                if let Some(chosen) = rfd::FileDialog::new()
                    .set_title("Select PDF files")
                    .add_filter("PDF files", &["pdf"])
                    .pick_files()
                {
                    self.add_paths(chosen);
                }
            } else if act_add_folder {
                if let Some(chosen) = rfd::FileDialog::new()
                    .set_title("Select a folder containing PDFs")
                    .pick_folder()
                {
                    self.add_paths(vec![chosen]);
                }
            } else if act_remove {
                self.remove_selected();
            } else if act_clear {
                self.files.clear();
                self.selected.clear();
            } else if act_filter {
                self.start_filtering();
            } else if act_replace {
                self.start_replace_only();
            }

            // Dialogs (messagebox equivalents)
            if let Some(dialog) = &self.dialog {
                let title = dialog.title.clone();
                let message = dialog.message.clone();
                let mut close = false;
                egui::Window::new(title)
                    .collapsible(false)
                    .resizable(false)
                    .show(ctx, |ui| {
                        ui.label(message);
                        ui.add_space(6.0);
                        if ui.button("OK").clicked() {
                            close = true;
                        }
                    });
                if close {
                    self.dialog = None;
                }
            }
        });
    }
}

pub fn main() {
    let native_options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_inner_size([680.0, 640.0])
            .with_min_inner_size([560.0, 520.0])
            .with_title(format!(
                "PDF Filter \u{2014} {DEFAULT_REMAINDER} mod {DEFAULT_MOD} pages"
            )),
        ..Default::default()
    };
    let _ = eframe::run_native(
        "PDF Filter",
        native_options,
        Box::new(|_cc| Ok(Box::new(FilterApp::default()))),
    );
}
