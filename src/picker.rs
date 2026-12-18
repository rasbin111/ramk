//! A small file browser for opening files and folders and for "Save As".
use crate::recent::Recent;
use eframe::egui::{self, Align2, Key};
use std::{
    fs,
    path::{Path, PathBuf},
};

#[derive(Clone, Copy, PartialEq)]
pub enum Kind {
    OpenFile,
    OpenFolder,
    SaveAs,
    Recent,
}

pub enum Choice {
    File(PathBuf),
    Folder(PathBuf),
    SaveAs(PathBuf),
}

pub struct Picker {
    kind: Kind,
    dir: PathBuf,
    /// What you typed: it filters the list, or is a path or file name.
    input: String,
    /// (is a file, name), folders first.
    entries: Vec<(bool, String)>,
    listed: Option<PathBuf>,
    show_hidden: bool,
    error: String,
    focus: bool,
}

pub fn expand(path: &str) -> PathBuf {
    match (path.strip_prefix("~/"), dirs::home_dir()) {
        (Some(rest), Some(home)) => home.join(rest),
        _ => path.into(),
    }
}

/// Resolve ".." and links, except on Windows where that adds a "\\?\" prefix.
fn clean(path: PathBuf) -> PathBuf {
    if cfg!(windows) {
        path
    } else {
        path.canonicalize().unwrap_or(path)
    }
}

impl Picker {
    pub fn new(kind: Kind, dir: PathBuf, name: String) -> Self {
        Picker {
            kind,
            dir: clean(dir),
            input: name,
            entries: vec![],
            listed: None,
            show_hidden: false,
            error: String::new(),
            focus: true,
        }
    }

    fn list(&mut self) {
        if self.listed.as_deref() == Some(self.dir.as_path()) {
            return;
        }
        let mut entries: Vec<_> = fs::read_dir(&self.dir)
            .into_iter()
            .flatten()
            .flatten()
            .map(|e| (!e.path().is_dir(), e.file_name().to_string_lossy().into_owned()))
            .filter(|(is_file, name)| {
                (self.show_hidden || !name.starts_with('.')) && !(self.kind == Kind::OpenFolder && *is_file)
            })
            .collect();
        entries.sort_by_key(|(is_file, name)| (*is_file, name.to_lowercase()));
        self.entries = entries;
        self.listed = Some(self.dir.clone());
    }

    fn go(&mut self, dir: PathBuf) {
        self.dir = clean(dir);
        self.input.clear();
        self.error.clear();
        self.listed = None;
    }

    fn resolve(&self) -> PathBuf {
        let typed = expand(self.input.trim());
        if typed.is_absolute() {
            typed
        } else {
            self.dir.join(typed)
        }
    }

    /// Enter pressed in the text box.
    fn enter(&mut self) -> Option<Choice> {
        let text = self.input.trim().to_string();
        if text.is_empty() {
            return (self.kind == Kind::OpenFolder).then(|| Choice::Folder(self.dir.clone()));
        }
        let path = self.resolve();
        if path.is_dir() {
            self.go(path);
            return None;
        }
        match self.kind {
            Kind::OpenFile => {
                // A part of a name that fits one entry picks that entry.
                if !text.contains(['/', '\\']) && !path.exists() {
                    let hits: Vec<_> = self
                        .entries
                        .iter()
                        .filter(|(_, n)| n.to_lowercase().contains(&text.to_lowercase()))
                        .cloned()
                        .collect();
                    if let [(is_file, name)] = hits.as_slice() {
                        let found = self.dir.join(name);
                        if *is_file {
                            return Some(Choice::File(found));
                        }
                        self.go(found);
                        return None;
                    }
                }
                Some(Choice::File(path))
            }
            Kind::SaveAs => Some(Choice::SaveAs(path)),
            _ => {
                self.error = "That is not a folder".into();
                None
            }
        }
    }

    /// Draw the window. `Some(None)` means it was closed without a choice.
    pub fn show(&mut self, ctx: &egui::Context, recent: &Recent) -> Option<Option<Choice>> {
        let mut result = None;
        let mut open = true;
        let title = match self.kind {
            Kind::OpenFile => "Open File",
            Kind::OpenFolder => "Open Folder",
            Kind::SaveAs => "Save As",
            Kind::Recent => "Open Recent",
        };
        if ctx.input(|i| i.key_pressed(Key::Escape)) {
            return Some(None);
        }
        let mut clicked = None;
        let mut entered = false;
        egui::Window::new(title)
            .open(&mut open)
            .collapsible(false)
            .anchor(Align2::CENTER_CENTER, [0.0, 0.0])
            .default_width(520.0)
            .show(ctx, |ui| {
                if self.kind == Kind::Recent {
                    let (folders, files) = (Recent::existing(&recent.folders), Recent::existing(&recent.files));
                    if folders.is_empty() && files.is_empty() {
                        ui.label("Nothing here yet.");
                    }
                    egui::ScrollArea::vertical().max_height(320.0).show(ui, |ui| {
                        for p in folders {
                            if ui.selectable_label(false, format!("{}/", p.display())).clicked() {
                                result = Some(Some(Choice::Folder(p.clone())));
                            }
                        }
                        if !recent.folders.is_empty() {
                            ui.separator();
                        }
                        for p in files {
                            if ui.selectable_label(false, p.display().to_string()).clicked() {
                                result = Some(Some(Choice::File(p.clone())));
                            }
                        }
                    });
                    return;
                }
                ui.horizontal(|ui| {
                    if ui.button("Up").clicked() {
                        if let Some(parent) = self.dir.parent() {
                            self.go(parent.to_path_buf());
                        }
                    }
                    if ui.button("Home").clicked() {
                        if let Some(home) = dirs::home_dir() {
                            self.go(home);
                        }
                    }
                    if ui.checkbox(&mut self.show_hidden, "Hidden").changed() {
                        self.listed = None;
                    }
                });
                ui.monospace(self.dir.display().to_string());
                self.list();
                let filter = if self.input.contains(['/', '\\']) { String::new() } else { self.input.to_lowercase() };
                egui::ScrollArea::vertical().max_height(300.0).auto_shrink([false, true]).show(ui, |ui| {
                    for (is_file, name) in &self.entries {
                        if !filter.is_empty() && !name.to_lowercase().contains(&filter) {
                            continue;
                        }
                        let label = if *is_file { name.clone() } else { format!("{name}/") };
                        if ui.selectable_label(false, label).clicked() {
                            clicked = Some((*is_file, name.clone()));
                        }
                    }
                });
                let hint = match self.kind {
                    Kind::SaveAs => "file name, then Enter",
                    Kind::OpenFolder => "type to filter, or a folder path",
                    _ => "type to filter, or a path, then Enter",
                };
                let edit = ui.add(egui::TextEdit::singleline(&mut self.input).hint_text(hint).desired_width(f32::INFINITY));
                if self.focus {
                    edit.request_focus();
                    self.focus = false;
                }
                if edit.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter)) {
                    entered = true;
                    edit.request_focus();
                }
                if !self.error.is_empty() {
                    ui.colored_label(egui::Color32::LIGHT_RED, &self.error);
                }
                ui.horizontal(|ui| {
                    if ui.button("Cancel").clicked() {
                        result = Some(None);
                    }
                    match self.kind {
                        Kind::OpenFolder if ui.button("Open this folder").clicked() => {
                            result = Some(Some(Choice::Folder(self.dir.clone())));
                        }
                        Kind::SaveAs if ui.button("Save").clicked() => {
                            let name = self.input.trim();
                            if name.is_empty() {
                                self.error = "Type a file name".into();
                            } else {
                                result = Some(Some(Choice::SaveAs(self.resolve())));
                            }
                        }
                        _ => {}
                    }
                });
            });
        if let Some((is_file, name)) = clicked {
            let path = self.dir.join(&name);
            match (is_file, self.kind) {
                (false, _) => self.go(path),
                (true, Kind::OpenFile) => result = Some(Some(Choice::File(path))),
                (true, Kind::SaveAs) => self.input = name,
                _ => {}
            }
        }
        if entered {
            if let Some(choice) = self.enter() {
                result = Some(Some(choice));
            }
        }
        if !open {
            return Some(None);
        }
        result
    }
}

/// The folder a picker should start in: next to the current file, else here.
pub fn start_dir(file: Option<&Path>) -> PathBuf {
    file.and_then(|f| f.parent())
        .map(Path::to_path_buf)
        .or_else(|| std::env::current_dir().ok())
        .unwrap_or_else(|| ".".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn typing_picks_entries() {
        let dir = std::env::temp_dir().join("ramk-picker-test");
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("sub")).unwrap();
        fs::write(dir.join("alpha.txt"), "").unwrap();
        fs::write(dir.join("beta.txt"), "").unwrap();
        let mut p = Picker::new(Kind::OpenFile, dir.clone(), String::new());
        p.list();
        assert_eq!(p.entries[0], (false, "sub".to_string())); // folders first
        let name = |c: Option<Choice>| match c {
            Some(Choice::File(f)) => f.file_name().unwrap().to_string_lossy().into_owned(),
            _ => "none".into(),
        };
        p.input = "alp".into();
        assert_eq!(name(p.enter()), "alpha.txt");
        p.input = "txt".into(); // two matches: treated as a new file name
        assert_eq!(name(p.enter()), "txt");
        p.input = "new.rs".into();
        assert_eq!(name(p.enter()), "new.rs");
        p.input = "sub".into();
        assert!(p.enter().is_none()); // goes into the folder
        assert!(p.dir.ends_with("sub"));
        let _ = fs::remove_dir_all(&dir);
    }
}
