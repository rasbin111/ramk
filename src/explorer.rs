//! The file explorer: a side panel driven by keys (like nvim-tree) or the mouse.
use eframe::egui::{self, Event, Key, Modifiers, RichText};
use std::{
    collections::HashSet,
    fs,
    path::{Component, Path, PathBuf},
    time::{Duration, Instant},
};

#[derive(Clone, Copy, PartialEq)]
pub enum Act {
    NewFile,
    NewFolder,
    Rename,
    Delete,
}

struct Prompt {
    act: Act,
    /// Where a new item goes, or the item being renamed or deleted.
    target: PathBuf,
    text: String,
}

struct Row {
    path: PathBuf,
    name: String,
    is_dir: bool,
    depth: usize,
}

/// What the editor must do after an explorer action.
pub enum Outcome {
    Open(PathBuf),
    Moved(PathBuf, PathBuf),
    Removed(PathBuf),
    Message(String),
    /// Keys go back to the editor.
    Leave,
    /// The explorer was clicked.
    Focused,
}

pub struct Explorer {
    pub visible: bool,
    pub focus: bool,
    root: PathBuf,
    expanded: HashSet<PathBuf>,
    selected: PathBuf,
    rows: Vec<Row>,
    built: Option<Instant>,
    stale: bool,
    show_hidden: bool,
    /// Copied or cut item: (path, was cut).
    clipboard: Option<(PathBuf, bool)>,
    prompt: Option<Prompt>,
    after_g: bool,
    scroll_to_selected: bool,
}

fn ignored(name: &str) -> bool {
    name.starts_with('.') || name == "target" || name == "node_modules"
}

fn walk(dir: &Path, depth: usize, open: &HashSet<PathBuf>, hidden: bool, rows: &mut Vec<Row>) {
    let mut entries: Vec<_> = fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| (e.path(), e.file_name().to_string_lossy().into_owned()))
        .filter(|(_, name)| hidden || !ignored(name))
        .map(|(path, name)| (path.is_dir(), path, name))
        .collect();
    entries.sort_by_key(|(is_dir, _, name)| (!*is_dir, name.to_lowercase()));
    for (is_dir, path, name) in entries {
        let expand = is_dir && open.contains(&path);
        rows.push(Row { path: path.clone(), name, is_dir, depth });
        if expand {
            walk(&path, depth + 1, open, hidden, rows);
        }
    }
}

/// A name that stays inside the folder it is created in.
fn safe_name(name: &str) -> Result<&str, String> {
    let name = name.trim();
    let bare = name.trim_end_matches('/');
    if bare.is_empty() {
        return Err("Type a name".into());
    }
    if !Path::new(bare).components().all(|c| matches!(c, Component::Normal(_))) {
        return Err("Use a name inside this folder".into());
    }
    Ok(name)
}

/// Create a file, or a folder if `folder` or the name ends in "/".
pub fn create(base: &Path, name: &str, folder: bool) -> Result<PathBuf, String> {
    let name = safe_name(name)?;
    let path = base.join(name.trim_end_matches('/'));
    if path.exists() {
        return Err(format!("{} already exists", path.display()));
    }
    let made = if folder || name.ends_with('/') {
        fs::create_dir_all(&path)
    } else {
        path.parent().map_or(Ok(()), fs::create_dir_all).and_then(|_| fs::File::create(&path).map(|_| ()))
    };
    made.map(|_| path).map_err(|e| e.to_string())
}

fn copy_all(from: &Path, to: &Path) -> std::io::Result<()> {
    if from.is_dir() {
        if to.starts_with(from) {
            return Err(std::io::Error::other("cannot copy a folder into itself"));
        }
        fs::create_dir_all(to)?;
        for entry in fs::read_dir(from)? {
            let entry = entry?;
            copy_all(&entry.path(), &to.join(entry.file_name()))?;
        }
        Ok(())
    } else {
        fs::copy(from, to).map(|_| ())
    }
}

/// `name.txt` becomes `name copy.txt`, then `name copy 2.txt`, if taken.
fn unused(path: PathBuf) -> PathBuf {
    if !path.exists() {
        return path;
    }
    let stem = path.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
    let ext = path.extension().map(|e| format!(".{}", e.to_string_lossy())).unwrap_or_default();
    (1..)
        .map(|n| if n == 1 { " copy".to_string() } else { format!(" copy {n}") })
        .map(|tag| path.with_file_name(format!("{stem}{tag}{ext}")))
        .find(|p| !p.exists())
        .unwrap_or(path)
}

impl Explorer {
    pub fn new(root: PathBuf) -> Self {
        Explorer {
            visible: false,
            focus: false,
            selected: root.clone(),
            root,
            expanded: HashSet::new(),
            rows: vec![],
            built: None,
            stale: true,
            show_hidden: false,
            clipboard: None,
            prompt: None,
            after_g: false,
            scroll_to_selected: true,
        }
    }

    pub fn set_root(&mut self, dir: PathBuf) {
        self.selected = dir.clone();
        self.root = dir;
        self.expanded.clear();
        self.stale = true;
        self.visible = true;
    }

    /// Show a file in the tree: open the folders above it and select it.
    pub fn reveal(&mut self, path: &Path) {
        if !path.starts_with(&self.root) {
            return;
        }
        for ancestor in path.ancestors().skip(1).take_while(|a| *a != self.root) {
            self.expanded.insert(ancestor.to_path_buf());
        }
        self.selected = path.to_path_buf();
        self.stale = true;
        self.scroll_to_selected = true;
    }

    fn refresh(&mut self) {
        let old = self.built.is_none_or(|t| t.elapsed() > Duration::from_secs(2));
        if !(self.stale || old) {
            return;
        }
        self.rows.clear();
        walk(&self.root, 0, &self.expanded, self.show_hidden, &mut self.rows);
        self.built = Some(Instant::now());
        self.stale = false;
        if !self.selected.starts_with(&self.root) || (self.selected != self.root && self.index().is_none()) {
            self.selected = self.rows.first().map_or(self.root.clone(), |r| r.path.clone());
        }
    }

    fn index(&self) -> Option<usize> {
        self.rows.iter().position(|r| r.path == self.selected)
    }

    /// The folder new items go in: the selected folder, or the one holding the selected file.
    fn base_dir(&self) -> PathBuf {
        if self.selected.is_dir() {
            self.selected.clone()
        } else {
            self.selected.parent().unwrap_or(&self.root).to_path_buf()
        }
    }

    fn select(&mut self, index: usize) {
        if let Some(row) = self.rows.get(index) {
            self.selected = row.path.clone();
            self.scroll_to_selected = true;
        }
    }

    fn step(&mut self, delta: isize) {
        let at = self.index().map_or(0, |i| i as isize);
        let last = self.rows.len() as isize - 1;
        self.select((at + delta).clamp(0, last.max(0)) as usize);
    }

    fn collapse(&mut self) {
        if self.expanded.remove(&self.selected) {
            self.stale = true;
        } else if let Some(parent) = self.selected.parent().filter(|p| *p != self.root && p.starts_with(&self.root)) {
            self.selected = parent.to_path_buf();
            self.scroll_to_selected = true;
        }
    }

    /// Open a file, or open or close a folder.
    fn enter(&mut self, toggle: bool) -> Option<Outcome> {
        if self.selected.is_dir() {
            let open = self.expanded.contains(&self.selected);
            match (open, toggle) {
                (true, true) => {
                    self.expanded.remove(&self.selected);
                }
                (false, _) => {
                    self.expanded.insert(self.selected.clone());
                }
                _ => {}
            }
            self.stale = true;
            None
        } else {
            Some(Outcome::Open(self.selected.clone()))
        }
    }

    pub fn start(&mut self, act: Act) -> Option<Outcome> {
        let selected_is_root = self.selected == self.root;
        let (target, text) = match act {
            Act::NewFile | Act::NewFolder => (self.base_dir(), String::new()),
            Act::Rename | Act::Delete if selected_is_root => {
                return Some(Outcome::Message("Pick a file or folder first".into()));
            }
            Act::Rename => {
                let name = self.selected.file_name().map(|n| n.to_string_lossy().into_owned());
                (self.selected.clone(), name.unwrap_or_default())
            }
            Act::Delete => (self.selected.clone(), String::new()),
        };
        if matches!(act, Act::NewFile | Act::NewFolder) {
            self.expanded.insert(target.clone());
            self.stale = true;
        }
        self.prompt = Some(Prompt { act, target, text });
        None
    }

    fn confirm(&mut self) -> Option<Outcome> {
        let prompt = self.prompt.take()?;
        let fail = |e: String| Some(Outcome::Message(e));
        match prompt.act {
            Act::NewFile | Act::NewFolder => {
                match create(&prompt.target, &prompt.text, prompt.act == Act::NewFolder) {
                    Ok(path) => {
                        self.reveal(&path);
                        Some(Outcome::Message(format!("Created {}", path.display())))
                    }
                    Err(e) => fail(e),
                }
            }
            Act::Rename => {
                let name = match safe_name(&prompt.text) {
                    Ok(n) if !n.contains('/') => n.to_string(),
                    Ok(_) => return fail("A new name has no slashes".into()),
                    Err(e) => return fail(e),
                };
                let to = prompt.target.with_file_name(name);
                if to.exists() {
                    return fail(format!("{} already exists", to.display()));
                }
                match fs::rename(&prompt.target, &to) {
                    Ok(()) => {
                        self.expanded = self.expanded.iter().map(|p| match p.strip_prefix(&prompt.target) {
                            Ok(rest) => to.join(rest),
                            Err(_) => p.clone(),
                        }).collect();
                        self.selected = to.clone();
                        self.stale = true;
                        Some(Outcome::Moved(prompt.target, to))
                    }
                    Err(e) => fail(e.to_string()),
                }
            }
            Act::Delete => None,
        }
    }

    fn delete(&mut self, path: PathBuf) -> Option<Outcome> {
        let done = if path.is_dir() { fs::remove_dir_all(&path) } else { fs::remove_file(&path) };
        self.stale = true;
        self.step(-1);
        match done {
            Ok(()) => Some(Outcome::Removed(path)),
            Err(e) => Some(Outcome::Message(e.to_string())),
        }
    }

    fn paste(&mut self) -> Option<Outcome> {
        let (from, cut) = self.clipboard.clone()?;
        let dir = self.base_dir();
        let Some(name) = from.file_name() else { return None };
        let to = if cut { dir.join(name) } else { unused(dir.join(name)) };
        let message = |e: String| Some(Outcome::Message(e));
        if !from.exists() {
            return message("The copied item is gone".into());
        }
        if to == from {
            return None;
        }
        if cut && to.exists() {
            return message(format!("{} already exists", to.display()));
        }
        if dir.starts_with(&from) {
            return message("Cannot put a folder inside itself".into());
        }
        let done = if cut {
            // A rename fails across disks, so fall back to copy and delete.
            fs::rename(&from, &to).or_else(|_| {
                copy_all(&from, &to)?;
                if from.is_dir() { fs::remove_dir_all(&from) } else { fs::remove_file(&from) }
            })
        } else {
            copy_all(&from, &to)
        };
        if let Err(e) = done {
            return message(e.to_string());
        }
        self.stale = true;
        self.expanded.insert(dir);
        self.reveal(&to);
        if cut {
            self.clipboard = None;
            Some(Outcome::Moved(from, to))
        } else {
            message(format!("Pasted {}", to.display()))
        }
    }

    fn relative(&self, path: &Path) -> String {
        path.strip_prefix(&self.root).unwrap_or(path).display().to_string()
    }

    fn character(&mut self, ctx: &egui::Context, c: char) -> Option<Outcome> {
        if let Some(prompt) = &mut self.prompt {
            if prompt.act == Act::Delete {
                let target = prompt.target.clone();
                self.prompt = None;
                return if c == 'y' { self.delete(target) } else { Some(Outcome::Message("Not deleted".into())) };
            }
            prompt.text.push(c);
            return None;
        }
        let after_g = std::mem::take(&mut self.after_g);
        match c {
            'j' => self.step(1),
            'k' => self.step(-1),
            'g' if after_g => self.select(0),
            'g' => self.after_g = true,
            'G' => self.select(self.rows.len().saturating_sub(1)),
            'l' | 'o' => return self.enter(false),
            'h' => self.collapse(),
            'a' => return self.start(Act::NewFile),
            'A' => return self.start(Act::NewFolder),
            'r' => return self.start(Act::Rename),
            'd' => return self.start(Act::Delete).or_else(|| Some(Outcome::Message("Delete? Press y to confirm".into()))),
            'c' | 'x' if self.selected != self.root => {
                self.clipboard = Some((self.selected.clone(), c == 'x'));
                let verb = if c == 'x' { "Cut" } else { "Copied" };
                return Some(Outcome::Message(format!("{verb} {}", self.relative(&self.selected))));
            }
            'p' => return self.paste(),
            'y' => {
                ctx.copy_text(self.relative(&self.selected));
                return Some(Outcome::Message("Path copied".into()));
            }
            'Y' => {
                ctx.copy_text(self.selected.display().to_string());
                return Some(Outcome::Message("Full path copied".into()));
            }
            'R' => self.stale = true,
            'H' => {
                self.show_hidden = !self.show_hidden;
                self.stale = true;
            }
            // Make the selected folder the root, or go up one level.
            'C' if self.selected.is_dir() => self.set_root(self.selected.clone()),
            'u' | '-' => {
                if let Some(parent) = self.root.parent() {
                    let old = self.root.clone();
                    self.set_root(parent.to_path_buf());
                    self.selected = old;
                }
            }
            'q' => return Some(Outcome::Leave),
            _ => {}
        }
        None
    }

    fn key(&mut self, key: Key) -> Option<Outcome> {
        if let Some(prompt) = &mut self.prompt {
            match key {
                Key::Escape => self.prompt = None,
                Key::Backspace => {
                    prompt.text.pop();
                }
                Key::Enter if prompt.act != Act::Delete => return self.confirm(),
                _ => {}
            }
            return None;
        }
        match key {
            Key::ArrowDown => self.step(1),
            Key::ArrowUp => self.step(-1),
            Key::ArrowRight => return self.enter(false),
            Key::ArrowLeft => self.collapse(),
            Key::Enter => return self.enter(true),
            Key::Home => self.select(0),
            Key::End => self.select(self.rows.len().saturating_sub(1)),
            Key::F2 => return self.start(Act::Rename),
            Key::Delete => return self.start(Act::Delete),
            Key::Escape | Key::Tab => return Some(Outcome::Leave),
            _ => {}
        }
        None
    }

    /// Handle one keyboard event while the explorer has focus.
    pub fn event(&mut self, ctx: &egui::Context, event: &Event, held: Modifiers) -> Option<Outcome> {
        self.refresh();
        match event {
            Event::Key { key, pressed: true, modifiers, .. } if !modifiers.ctrl && !modifiers.alt => self.key(*key),
            Event::Text(text) if !held.ctrl && !held.alt => {
                text.chars().fold(None, |out, c| self.character(ctx, c).or(out))
            }
            _ => None,
        }
    }

    /// Draw the panel. Returns what the mouse did, if anything.
    pub fn show(&mut self, ctx: &egui::Context) -> Option<Outcome> {
        if !self.visible {
            return None;
        }
        self.refresh();
        enum Menu {
            Act(Act),
            Copy,
            Cut,
            Paste,
            Path,
            Refresh,
        }
        let (mut clicked, mut menu) = (None, None);
        egui::SidePanel::left("explorer").default_width(250.0).show(ctx, |ui| {
            let name = self.root.file_name().map_or("/".into(), |n| n.to_string_lossy().into_owned());
            ui.horizontal(|ui| {
                ui.strong(name);
                if self.focus {
                    ui.label(RichText::new("keys active").small().color(egui::Color32::from_rgb(0xff, 0xcc, 0x00)));
                }
            });
            if self.focus && self.prompt.is_none() {
                ui.label(RichText::new("a file  A folder  r rename  d delete  c copy  x cut  p paste  q back").small().weak());
            }
            if let Some(prompt) = &self.prompt {
                let label = match prompt.act {
                    Act::NewFile => format!("New file in {}  (end with / for a folder)", self.relative(&prompt.target)),
                    Act::NewFolder => format!("New folder in {}", self.relative(&prompt.target)),
                    Act::Rename => "Rename to".to_string(),
                    Act::Delete => format!("Delete {} for good? y / n", self.relative(&prompt.target)),
                };
                ui.label(RichText::new(label).small());
                if prompt.act != Act::Delete {
                    ui.monospace(format!("> {}_", prompt.text));
                }
            }
            ui.separator();
            egui::ScrollArea::both().auto_shrink([false, false]).show(ui, |ui| {
                for (i, row) in self.rows.iter().enumerate() {
                    let marker = match (row.is_dir, self.expanded.contains(&row.path)) {
                        (true, true) => "v ",
                        (true, false) => "> ",
                        _ => "  ",
                    };
                    let slash = if row.is_dir { "/" } else { "" };
                    let label = format!("{}{marker}{}{slash}", "  ".repeat(row.depth), row.name);
                    let selected = row.path == self.selected;
                    let response = ui.selectable_label(selected, label);
                    if selected && self.scroll_to_selected {
                        response.scroll_to_me(None);
                    }
                    if response.clicked() {
                        clicked = Some(i);
                    }
                    response.context_menu(|ui| {
                        let items = [
                            ("New File", Menu::Act(Act::NewFile)),
                            ("New Folder", Menu::Act(Act::NewFolder)),
                            ("Rename", Menu::Act(Act::Rename)),
                            ("Delete", Menu::Act(Act::Delete)),
                            ("Copy", Menu::Copy),
                            ("Cut", Menu::Cut),
                            ("Paste", Menu::Paste),
                            ("Copy Path", Menu::Path),
                            ("Refresh", Menu::Refresh),
                        ];
                        for (label, item) in items {
                            if ui.button(label).clicked() {
                                menu = Some((i, item));
                                ui.close();
                            }
                        }
                    });
                }
            });
        });
        self.scroll_to_selected = false;
        let mut outcome = None;
        if let Some(i) = clicked {
            self.focus = true;
            self.select(i);
            outcome = match self.rows.get(i).map(|r| r.is_dir) {
                Some(true) => self.enter(true).or(Some(Outcome::Focused)),
                _ => self.enter(false),
            };
        }
        if let Some((i, item)) = menu {
            self.focus = true;
            self.select(i);
            outcome = match item {
                Menu::Act(act) => self.start(act),
                Menu::Copy | Menu::Cut => {
                    self.clipboard = Some((self.selected.clone(), matches!(item, Menu::Cut)));
                    Some(Outcome::Message(format!("Copied {}", self.relative(&self.selected))))
                }
                Menu::Paste => self.paste(),
                Menu::Path => {
                    ctx.copy_text(self.selected.display().to_string());
                    Some(Outcome::Message("Full path copied".into()))
                }
                Menu::Refresh => {
                    self.stale = true;
                    None
                }
            }
            .or(Some(Outcome::Focused));
        }
        outcome
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("ramk-explorer-{name}"));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn creates_files_and_folders() {
        let dir = temp("create");
        let file = create(&dir, "src/new.rs", false).unwrap();
        assert!(file.is_file());
        assert!(create(&dir, "docs/", false).unwrap().is_dir());
        assert!(create(&dir, "more", true).unwrap().is_dir());
        assert!(create(&dir, "src/new.rs", false).is_err()); // exists
        assert!(create(&dir, "../outside", false).is_err());
        assert!(create(&dir, "/etc/x", false).is_err());
        assert!(create(&dir, "  ", false).is_err());
    }

    #[test]
    fn keys_rename_copy_cut_delete() {
        let dir = temp("keys");
        fs::write(dir.join("a.txt"), "hello").unwrap();
        fs::create_dir(dir.join("sub")).unwrap();
        let ctx = egui::Context::default();
        let mut ex = Explorer::new(dir.clone());
        ex.refresh();
        let press = |ex: &mut Explorer, text: &str| {
            for c in text.chars() {
                ex.character(&ctx, c);
            }
        };
        press(&mut ex, "j"); // rows: sub/, a.txt
        assert_eq!(ex.selected, dir.join("a.txt"));
        press(&mut ex, "c");
        ex.selected = dir.join("sub");
        press(&mut ex, "p");
        assert_eq!(fs::read_to_string(dir.join("sub/a.txt")).unwrap(), "hello");
        ex.selected = dir.join("sub");
        press(&mut ex, "r");
        ex.prompt.as_mut().unwrap().text = "renamed".into();
        assert!(matches!(ex.confirm(), Some(Outcome::Moved(..))));
        assert!(dir.join("renamed").is_dir());
        ex.selected = dir.join("a.txt");
        press(&mut ex, "d");
        press(&mut ex, "n");
        assert!(dir.join("a.txt").exists());
        press(&mut ex, "d");
        press(&mut ex, "y");
        assert!(!dir.join("a.txt").exists());
        assert_eq!(unused(dir.join("renamed")), dir.join("renamed copy"));
    }
}
