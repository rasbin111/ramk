use crate::{
    buffer::{Buffer, Cursor},
    config::{self, Config},
    explorer::{Act, Explorer, Outcome as Exp},
    features::Features,
    lsp::{Item, Location, Lsp, Reply},
    picker::{self, Choice, Kind, Picker},
    recent::Recent,
    terminal::Terminal,
};
use eframe::egui::{self, pos2, vec2, Align2, Color32, FontId, Rect};
use std::{collections::HashMap, path::PathBuf, time::Duration};

mod vim;
use vim::Mode;

#[derive(Clone, Copy, PartialEq)]
enum Ask {
    Search,
    Command,
}

pub struct Editor {
    config: Config,
    config_time: Vec<Option<std::time::SystemTime>>,
    buffers: Vec<Buffer>,
    current: usize,
    servers: HashMap<String, Lsp>,
    completions: Vec<Item>,
    selected: usize,
    /// The unnamed register, one entry per cursor, and whether it holds lines.
    register: (Vec<String>, bool),
    mode: Mode,
    /// Keys typed so far towards a [normal] mapping.
    mapping: String,
    search: String,
    prompt: Option<(Ask, String)>,
    /// Unfinished normal mode command, such as "2d".
    pending: String,
    message: String,
    warned_on_close: bool,
    page: usize,
    follow: bool,
    quitting: bool,
    features: Features,
    /// Places to return to after "go to definition": file, line, column.
    jumps: Vec<(PathBuf, usize, usize)>,
    picker: Option<Picker>,
    explorer: Explorer,
    recent: Recent,
    title: String,
    /// Words found in each buffer, by buffer id and version.
    word_cache: HashMap<u64, (i64, Vec<String>)>,
    /// The completion list was moved with the arrow keys, so Enter picks from it.
    navigated: bool,
    /// Kept while hidden, so the shell keeps running.
    terminal: Option<Terminal>,
    term_visible: bool,
    term_focus: bool,
}

/// Screen column of a char column, counting tab stops.
fn visual_col(line: &str, col: usize, tab: usize) -> usize {
    line.chars()
        .take(col)
        .fold(0, |v, c| if c == '\t' { v + tab - v % tab } else { v + 1 })
}

impl Editor {
    pub fn new(cc: &eframe::CreationContext, files: Vec<PathBuf>) -> Self {
        // Ctrl +/- zoom would steal key bindings.
        cc.egui_ctx.options_mut(|o| o.zoom_with_keyboard = false);
        let (config, error) = config::load();
        let mut editor = Editor {
            config,
            config_time: config::modified(),
            buffers: vec![],
            current: 0,
            servers: HashMap::new(),
            completions: vec![],
            selected: 0,
            register: Default::default(),
            mode: Mode::Normal,
            mapping: String::new(),
            search: String::new(),
            prompt: None,
            pending: String::new(),
            message: String::new(),
            warned_on_close: false,
            page: 20,
            follow: true,
            quitting: false,
            features: Features::new(),
            jumps: vec![],
            picker: None,
            explorer: Explorer::new(std::env::current_dir().unwrap_or_else(|_| ".".into())),
            recent: Recent::load(),
            title: String::new(),
            word_cache: HashMap::new(),
            navigated: false,
            terminal: None,
            term_visible: false,
            term_focus: false,
        };
        for file in files {
            if file.is_dir() {
                editor.open_folder(file);
                continue;
            }
            editor.open(file);
        }
        if editor.buffers.is_empty() {
            editor.buffers.push(Buffer::new("", None));
        }
        editor.current = 0;
        if let Some(e) = error {
            editor.message = e;
        }
        editor
    }

    fn buf(&mut self) -> &mut Buffer {
        &mut self.buffers[self.current]
    }

    fn open(&mut self, path: PathBuf) {
        self.set_mode(Mode::Normal);
        match Buffer::open(path) {
            Ok(b) => {
                if let Some(path) = &b.path {
                    self.recent.add_file(path);
                }
                match self.buffers.iter().position(|x| x.path == b.path) {
                    Some(i) => self.current = i,
                    None => {
                        self.buffers.push(b);
                        self.current = self.buffers.len() - 1;
                    }
                }
                self.follow = true;
            }
            Err(e) => self.message = format!("Cannot open: {e}"),
        }
    }

    fn extension(&self) -> Option<String> {
        let path = self.buffers[self.current].path.as_ref()?;
        Some(path.extension()?.to_str()?.to_string())
    }

    /// Start the language server if needed and send it the latest text.
    fn sync_lsp(&mut self, ctx: &egui::Context) {
        let Some(ext) = self.extension() else { return };
        let Some(server) = self.config.lsp.get(&ext).cloned() else { return };
        let buf = &mut self.buffers[self.current];
        let Some(path) = buf.path.clone() else { return };
        // One process per server command, shared by the extensions it handles.
        let key = server.command.clone();
        if !self.servers.contains_key(&key) {
            if buf.synced != 0 {
                return; // It failed to start earlier.
            }
            match Lsp::start(&server, &path, ctx.clone()) {
                Ok(l) => {
                    self.servers.insert(key.clone(), l);
                }
                Err(e) => {
                    buf.synced = -1;
                    self.message = format!("No completion: {}: {e}", server.command);
                    return;
                }
            }
        }
        let Some(lsp) = self.servers.get_mut(&key) else { return };
        if !lsp.ready || buf.synced == buf.version {
            return;
        }
        if buf.synced <= 0 {
            lsp.open(&path, &server.language, buf.version, buf.text.to_string());
        } else {
            lsp.change(&path, buf.version, buf.text.to_string());
        }
        buf.synced = buf.version;
    }

    fn server(&mut self) -> Option<&mut Lsp> {
        let command = &self.config.lsp.get(&self.extension()?)?.command;
        self.servers.get_mut(command)
    }

    fn request_completion(&mut self, ctx: &egui::Context) {
        self.sync_lsp(ctx);
        let buf = &self.buffers[self.current];
        let (Some(path), Some(c)) = (buf.path.clone(), buf.cursors.last()) else { return };
        let (line, col) = buf.line_col(c.pos);
        let utf16 = buf.text.line(line).chars().take(col).map(char::len_utf16).sum();
        match self.server() {
            Some(lsp) if lsp.ready => lsp.complete(&path, line, utf16),
            _ => self.message = "Language server is not ready".into(),
        }
    }

    /// Completions that match what has been typed so far.
    fn matches(&self) -> Vec<&Item> {
        let buf = &self.buffers[self.current];
        let Some(c) = buf.cursors.last() else { return vec![] };
        let prefix = buf.text.slice(buf.prefix_start(c.pos)..c.pos).to_string();
        let lower = prefix.to_lowercase();
        self.completions
            .iter()
            // Hide a word that is already typed in full, so Enter stays Enter.
            .filter(|i| i.insert != prefix && i.filter.to_lowercase().starts_with(&lower))
            .take(10)
            .collect()
    }

    /// Words from every open buffer that start like the word being typed.
    fn local_completions(&mut self, min: usize) -> Vec<Item> {
        let buf = &self.buffers[self.current];
        let Some(c) = buf.cursors.last() else { return vec![] };
        let prefix = buf.text.slice(buf.prefix_start(c.pos)..c.pos).to_string();
        if prefix.chars().count() < min {
            return vec![];
        }
        let lower = prefix.to_lowercase();
        let mut found: Vec<String> = vec![];
        for b in &self.buffers {
            if b.text.len_chars() > 2_000_000 {
                continue;
            }
            let entry = self.word_cache.entry(b.id).or_insert((0, vec![]));
            if entry.0 != b.version {
                *entry = (b.version, b.words());
            }
            found.extend(entry.1.iter().filter(|w| **w != prefix && w.to_lowercase().starts_with(&lower)).cloned());
        }
        found.sort_by(|a, b| a.len().cmp(&b.len()).then(a.cmp(b)));
        found.dedup();
        found
            .into_iter()
            .take(30)
            .map(|w| Item { label: w.clone(), insert: w.clone(), filter: w })
            .collect()
    }

    fn accept_completion(&mut self) {
        let Some(text) = self.matches().get(self.selected).map(|i| i.insert.clone()) else { return };
        let buf = self.buf();
        let starts: Vec<_> = buf.cursors.iter().map(|c| buf.prefix_start(c.pos)).collect();
        buf.edit(|_, i, c| (starts[i], c.pos, text.clone()));
        self.completions.clear();
    }

    fn draw(&mut self, ui: &mut egui::Ui) {
        let font = FontId::monospace(self.features.font_size(self.config.font_size));
        let (cw, lh) = ui.fonts(|f| (f.glyph_width(&font, 'm'), f.row_height(&font)));
        let (area, response) = ui.allocate_exact_size(ui.available_size(), egui::Sense::click_and_drag());
        let painter = ui.painter_at(area);
        let color = |name| self.config.color(name);
        let bracket = color("bracket");
        let (fg, dim, cursor_color, selection, bg) =
            (color("foreground"), color("dim"), color("cursor"), color("selection"), color("background"));
        let tab = self.config.tab_width.max(1);
        let rows = ((area.height() / lh) as usize).saturating_sub(1).max(1);
        self.page = rows;

        let buf = &mut self.buffers[self.current];
        let gutter = if self.config.line_numbers {
            (buf.text.len_lines().to_string().len() + 2) as f32 * cw
        } else {
            cw / 2.0
        };
        let left = area.left() + gutter;
        let columns = (((area.right() - left) / cw) as usize).max(1);

        let wheel = ui.input(|i| i.smooth_scroll_delta.y);
        if wheel != 0.0 && response.hovered() {
            let step = (wheel.abs() / lh).ceil() as isize;
            buf.scroll.0 = buf.step_visible(buf.scroll.0, if wheel > 0.0 { -step } else { step });
        }
        // Click moves the cursor, Ctrl+click adds one, dragging selects.
        let char_at = |buf: &Buffer, p: egui::Pos2| {
            let row = ((p.y - area.top()).max(0.0) / lh) as usize;
            let line = buf.visible_from(buf.scroll.0, row + 1).last().copied().unwrap_or(0);
            let want = buf.scroll.1 + ((p.x - left) / cw).max(0.0) as usize;
            let text = buf.text.line(line).to_string();
            let col = (0..=buf.line_len(line))
                .take_while(|&c| visual_col(&text, c, tab) <= want)
                .last()
                .unwrap_or(0);
            buf.pos_at(line, col)
        };
        if response.clicked() || response.drag_started() {
            self.term_focus = false;
            self.explorer.focus = false;
        }
        if response.dragged() {
            let start = ui.input(|i| i.pointer.press_origin());
            if let (Some(a), Some(b)) = (start, response.interact_pointer_pos()) {
                let (mark, pos) = (char_at(buf, a), char_at(buf, b));
                if mark != pos {
                    buf.end_group();
                    buf.linewise = false;
                    self.mode = Mode::Visual;
                    self.pending.clear();
                    self.completions.clear();
                    buf.cursors = vec![Cursor { pos, mark: Some(mark), goal: None }];
                }
            }
        } else if let Some(p) = response.interact_pointer_pos().filter(|p| response.clicked() && p.x >= left) {
            let c = Cursor::at(char_at(buf, p));
            if ui.input(|i| i.modifiers.ctrl || i.modifiers.command) {
                buf.cursors.push(c);
                buf.normalize();
            } else {
                buf.cursors = vec![c];
            }
            self.completions.clear();
            if self.mode.is_visual() {
                self.mode = Mode::Normal;
                buf.linewise = false;
                buf.cursors.iter_mut().for_each(|c| c.mark = None);
            }
        }
        if self.follow {
            if let Some(c) = buf.cursors.last() {
                let (line, col) = buf.line_col(c.pos);
                let v = visual_col(&buf.text.line(line).to_string(), col, tab);
                if line < buf.scroll.0 {
                    buf.scroll.0 = line;
                } else if buf.visible_between(buf.scroll.0, line) >= rows {
                    buf.scroll.0 = buf.step_visible(line, -(rows as isize - 1));
                }
                buf.scroll.1 = buf.scroll.1.clamp(v.saturating_sub(columns - 1), v);
            }
            self.follow = false;
        }

        let (top, hscroll) = buf.scroll;
        // Clicking next to a line number opens or closes its fold.
        if let Some(p) = response.interact_pointer_pos().filter(|p| response.clicked() && p.x < left) {
            let row = ((p.y - area.top()).max(0.0) / lh) as usize;
            if let Some(&l) = buf.visible_from(top, rows).get(row) {
                buf.toggle_fold_at(l);
            }
        }
        let lines = buf.visible_from(top, rows);
        // Brackets next to the cursors, and the ones they pair with.
        let mut brackets: Vec<(usize, bool)> = vec![];
        for c in buf.cursors.iter().take(8) {
            let candidates = if self.mode == Mode::Insert { [c.pos.checked_sub(1), Some(c.pos)] } else { [Some(c.pos), None] };
            let found = candidates.into_iter().flatten().find(|&p| buf.text.get_char(p).is_some_and(Buffer::is_bracket));
            match found.map(|p| (p, buf.matching_bracket(p))) {
                Some((p, Some(m))) => brackets.extend([(p, true), (m, true)]),
                Some((p, None)) => brackets.push((p, false)),
                None => {}
            }
        }
        let at = |col: usize, row: usize| {
            pos2(left + (col as f32 - hscroll as f32) * cw, area.top() + row as f32 * lh)
        };
        let text_clip = painter.with_clip_rect(Rect::from_min_max(pos2(left, area.top()), area.max));
        let mut popup_at = at(0, 0);
        let cursor_line = buf.cursors.last().map_or(0, |c| buf.line_col(c.pos).0);
        for (row, line) in lines.iter().copied().enumerate() {
            let start = buf.text.line_to_char(line);
            let len = buf.line_len(line);
            let text = buf.text.line(line).slice(..len).to_string();
            if self.config.line_numbers {
                let p = pos2(left - cw, area.top() + row as f32 * lh);
                let (number, shade) = if !self.config.relative_numbers {
                    (line + 1, dim)
                } else if line == cursor_line {
                    (line + 1, fg)
                } else {
                    (buf.visible_between(line.min(cursor_line), line.max(cursor_line)), dim)
                };
                painter.text(p, Align2::RIGHT_TOP, number, font.clone(), shade);
            }
            for c in &buf.cursors {
                let (a, b) = buf.selection(c);
                if a < b && a <= start + len && b > start {
                    let from = visual_col(&text, a.saturating_sub(start), tab);
                    // Draw one extra cell when the newline is selected.
                    let to = visual_col(&text, b - start, tab) + usize::from(b > start + len);
                    let size = vec2((to - from) as f32 * cw, lh);
                    text_clip.rect_filled(Rect::from_min_size(at(from, row), size), 0.0, selection);
                }
            }
            for &(p, paired) in &brackets {
                if p >= start && p < start + len {
                    let cell = Rect::from_min_size(at(visual_col(&text, p - start, tab), row), vec2(cw, lh));
                    let shade = if paired { bracket } else { Color32::from_rgb(0xe0, 0x6c, 0x75).gamma_multiply(0.6) };
                    text_clip.rect_filled(cell, 2.0, shade);
                }
            }
            let job = self.features.layout(buf, line, &font, fg, tab);
            let galley = ui.fonts(|f| f.layout_job(job));
            text_clip.galley(at(0, row), galley, fg);
            if let (true, Some(end)) = (buf.folds.contains(&line), buf.fold_end(line)) {
                let tail = at(visual_col(&text, len, tab) + 2, row);
                text_clip.text(tail, Align2::LEFT_TOP, format!("... {} lines", end - line), font.clone(), dim);
                painter.text(pos2(area.left(), area.top() + row as f32 * lh), Align2::LEFT_TOP, "+", font.clone(), cursor_color);
            }
            for c in &buf.cursors {
                if (start..=start + len).contains(&c.pos) {
                    let p = at(visual_col(&text, c.pos - start, tab), row);
                    // Thin bar while inserting, block otherwise.
                    let (width, shade) = if self.mode == Mode::Insert { (2.0, 1.0) } else { (cw, 0.45) };
                    let block = Rect::from_min_size(p, vec2(width, lh));
                    text_clip.rect_filled(block, 0.0, cursor_color.gamma_multiply(shade));
                    popup_at = p + vec2(0.0, lh);
                }
            }
        }

        if buf.path.is_none() && buf.text.len_chars() == 0 {
            let hints = [
                "ramk",
                "",
                "Open a file       Space o      or  File > Open File",
                "Open a folder     Space O      or  File > Open Folder",
                "Recent files      Space r      or  File > Open Recent",
                "Run a command     :            for example  :e notes.txt",
                "Start typing      i",
            ];
            let top = area.center().y - hints.len() as f32 * lh / 2.0;
            let widest = hints.iter().map(|h| h.chars().count()).max().unwrap_or(0) as f32;
            let left_edge = (area.center().x - widest * cw / 2.0).max(left);
            for (i, hint) in hints.iter().enumerate() {
                let p = pos2(left_edge, top + i as f32 * lh);
                text_clip.text(p, Align2::LEFT_TOP, hint, font.clone(), dim);
            }
        }

        // Status line, which doubles as the command line.
        let status = match &self.prompt {
            Some((ask, input)) => {
                let sign = if *ask == Ask::Search { '/' } else { ':' };
                format!("{sign}{input}_")
            }
            None => {
                let (l, c) = buf.cursors.last().map_or((0, 0), |c| buf.line_col(c.pos));
                let many = match buf.cursors.len() {
                    1 => String::new(),
                    n => format!("  {n} cursors"),
                };
                let changed = if buf.dirty { " [+]" } else { "" };
                format!(
                    "{}  {}{changed}  {}:{}{many}  {}  {}",
                    self.mode.name(),
                    buf.name(),
                    l + 1,
                    c + 1,
                    format!("{}{}", self.mapping, self.pending),
                    self.message
                )
            }
        };
        let bar = Rect::from_min_max(pos2(area.left(), area.bottom() - lh), area.max);
        painter.rect_filled(bar, 0.0, selection);
        painter.text(bar.min + vec2(cw, 0.0), Align2::LEFT_TOP, status, font.clone(), fg);

        let items = self.matches();
        if !items.is_empty() {
            let widest = items.iter().map(|i| i.label.chars().count()).max().unwrap_or(0).min(60);
            let size = vec2((widest + 2) as f32 * cw, items.len() as f32 * lh);
            // Flip above the cursor when there is no room below.
            if popup_at.y + size.y > bar.top() {
                popup_at.y -= size.y + lh;
            }
            popup_at.x = popup_at.x.min(area.right() - size.x).max(area.left());
            let rect = Rect::from_min_size(popup_at, size);
            painter.rect(rect, 2.0, bg, egui::Stroke::new(1.0_f32, dim), egui::StrokeKind::Outside);
            let clip = painter.with_clip_rect(rect);
            for (i, item) in items.iter().enumerate() {
                let p = rect.min + vec2(0.0, i as f32 * lh);
                if i == self.selected {
                    clip.rect_filled(Rect::from_min_size(p, vec2(size.x, lh)), 0.0, selection);
                }
                clip.text(p + vec2(cw, 0.0), Align2::LEFT_TOP, &item.label, font.clone(), fg);
            }
        }
    }
}

impl Editor {
    fn show_finder(&mut self, query: &str) {
        let root = std::env::current_dir().unwrap_or_else(|_| ".".into());
        self.picker = Some(Picker::finder(root, query.to_string()));
    }

    /// Show the explorer with keys going to it; if it already has them, hide it.
    fn toggle_explorer(&mut self) {
        if self.explorer.visible && self.explorer.focus {
            self.explorer.visible = false;
            self.explorer.focus = false;
            return;
        }
        self.focus_explorer();
    }

    fn focus_explorer(&mut self) {
        self.set_mode(Mode::Normal);
        self.explorer.visible = true;
        self.explorer.focus = true;
        self.term_focus = false;
        if let Some(path) = self.buffers[self.current].path.clone() {
            self.explorer.reveal(&path);
        }
    }

    /// Start "new file", "new folder" or "rename" in the explorer, next to the current file.
    fn explorer_prompt(&mut self, act: Act) {
        self.focus_explorer();
        if let Some(outcome) = self.explorer.start(act) {
            self.explorer_outcome(outcome);
        }
    }

    fn explorer_outcome(&mut self, outcome: Exp) {
        match outcome {
            Exp::Open(path) => {
                self.explorer.focus = false;
                self.term_focus = false;
                self.open(path);
            }
            Exp::Moved(from, to) => {
                for buf in &mut self.buffers {
                    let Some(path) = &buf.path else { continue };
                    if let Ok(rest) = path.strip_prefix(&from) {
                        buf.path = Some(if rest.as_os_str().is_empty() { to.clone() } else { to.join(rest) });
                        buf.synced = 0;
                    }
                }
                self.message = format!("Moved to {}", to.display());
            }
            Exp::Removed(path) => {
                let open = self.buffers.iter().filter(|b| b.path.as_ref().is_some_and(|p| p.starts_with(&path))).count();
                let note = if open > 0 { " (its open tab was kept)" } else { "" };
                self.message = format!("Deleted {}{note}", path.display());
            }
            Exp::Message(message) => self.message = message,
            Exp::Leave => self.explorer.focus = false,
            Exp::Focused => self.term_focus = false,
        }
    }

    fn show_picker(&mut self, kind: Kind) {
        let buf = &self.buffers[self.current];
        let name = if kind == Kind::SaveAs { buf.path.as_ref().map(|_| buf.name()).unwrap_or_default() } else { String::new() };
        self.picker = Some(Picker::new(kind, picker::start_dir(buf.path.as_deref()), name));
    }

    /// Make a folder the project: the explorer shows it and new terminals start in it.
    fn open_folder(&mut self, dir: PathBuf) {
        let Ok(dir) = std::path::absolute(&dir) else { return };
        if std::env::set_current_dir(&dir).is_err() {
            return self.message = format!("Cannot open folder {}", dir.display());
        }
        self.recent.add_folder(&dir);
        self.explorer.set_root(dir.clone());
        // The folder may have its own settings.
        self.config_time = vec![];
        self.message = format!("Opened folder {}", dir.display());
    }

    fn menu_bar(&mut self, ctx: &egui::Context) {
        if !self.config.menu_bar {
            return;
        }
        enum Pick {
            Command(&'static str),
            File(PathBuf),
            Folder(PathBuf),
            ClearRecent,
        }
        fn item(ui: &mut egui::Ui, pick: &mut Option<Pick>, label: &str, hint: &str, what: Pick) {
            if ui.add(egui::Button::new(label).shortcut_text(hint)).clicked() {
                *pick = Some(what);
                ui.close();
            }
        }
        let mut pick = None;
        egui::TopBottomPanel::top("menu").show(ctx, |ui| {
            egui::MenuBar::new().ui(ui, |ui| {
                ui.menu_button("File", |ui| {
                    item(ui, &mut pick, "New Tab", ":tabnew", Pick::Command("tabnew"));
                    item(ui, &mut pick, "Open File...", "Space o", Pick::Command("open"));
                    item(ui, &mut pick, "Open Folder...", "Space O", Pick::Command("folder"));
                    ui.menu_button("Open Recent", |ui| {
                        let folders = Recent::existing(&self.recent.folders);
                        let files = Recent::existing(&self.recent.files);
                        if folders.is_empty() && files.is_empty() {
                            ui.label("Nothing here yet");
                        }
                        for p in folders {
                            item(ui, &mut pick, &format!("{}/", p.display()), "", Pick::Folder(p.clone()));
                        }
                        if !self.recent.folders.is_empty() {
                            ui.separator();
                        }
                        for p in files {
                            item(ui, &mut pick, &p.display().to_string(), "", Pick::File(p.clone()));
                        }
                        ui.separator();
                        item(ui, &mut pick, "Clear Recent", "", Pick::ClearRecent);
                    });
                    ui.separator();
                    item(ui, &mut pick, "Save", "Ctrl+s", Pick::Command("w"));
                    item(ui, &mut pick, "Save As...", "", Pick::Command("saveas"));
                    item(ui, &mut pick, "Close Tab", ":tabclose", Pick::Command("tabclose"));
                    ui.separator();
                    item(ui, &mut pick, "Settings", "Space ,", Pick::Command("settings"));
                    item(ui, &mut pick, "Quit", ":q", Pick::Command("q"));
                });
                ui.menu_button("View", |ui| {
                    item(ui, &mut pick, "File Explorer", "Space e", Pick::Command("toggle-explorer"));
                    item(ui, &mut pick, "Terminal", "Ctrl+`", Pick::Command("term"));
                    ui.separator();
                    item(ui, &mut pick, "Zoom In", "Ctrl +", Pick::Command("zoom-in"));
                    item(ui, &mut pick, "Zoom Out", "Ctrl -", Pick::Command("zoom-out"));
                    item(ui, &mut pick, "Reset Zoom", "Ctrl 0", Pick::Command("zoom-reset"));
                });
            });
        });
        match pick {
            Some(Pick::Command(command)) => {
                self.term_focus = false;
                self.run(command, ctx);
            }
            Some(Pick::File(path)) => self.open(path),
            Some(Pick::Folder(path)) => self.open_folder(path),
            Some(Pick::ClearRecent) => self.recent.clear(),
            None => {}
        }
    }

    /// The open-file window, files dropped on the window, and the window title.
    fn dialogs(&mut self, ctx: &egui::Context) {
        if let Some(picker) = self.picker.as_mut() {
            if let Some(outcome) = picker.show(ctx, &self.recent) {
                self.picker = None;
                match outcome {
                    Some(Choice::File(path)) => self.open(path),
                    Some(Choice::Folder(path)) => self.open_folder(path),
                    Some(Choice::SaveAs(path)) => self.run(&format!("w {}", path.display()), ctx),
                    None => {}
                }
            }
        }
        for dropped in ctx.input(|i| i.raw.dropped_files.clone()) {
            match dropped.path {
                Some(path) if path.is_dir() => self.open_folder(path),
                Some(path) => self.open(path),
                None => {}
            }
        }
        let buf = &self.buffers[self.current];
        let title = format!("{}{} - ramk", buf.name(), if buf.dirty { " [+]" } else { "" });
        if title != self.title {
            ctx.send_viewport_cmd(egui::ViewportCommand::Title(title.clone()));
            self.title = title;
        }
    }

    fn toggle_terminal(&mut self, ctx: &egui::Context) {
        if self.term_focus {
            self.term_visible = false;
            self.term_focus = false;
            return;
        }
        if self.terminal.is_none() {
            match Terminal::start(&self.config.shell, ctx.clone()) {
                Ok(t) => self.terminal = Some(t),
                Err(e) => return self.message = format!("Terminal: {e}"),
            }
        }
        self.term_visible = true;
        self.term_focus = true;
            self.explorer.focus = false;
        self.completions.clear();
    }

    fn terminal_panel(&mut self, ctx: &egui::Context) {
        if self.terminal.as_mut().is_some_and(|t| t.exited()) {
            self.terminal = None;
            self.term_visible = false;
            self.term_focus = false;
        }
        let Some(terminal) = self.terminal.as_mut().filter(|_| self.term_visible) else { return };
        let font = FontId::monospace(self.features.font_size(self.config.font_size));
        let (fg, bg) = (self.config.color("foreground"), self.config.color("background"));
        let focused = self.term_focus;
        let clicked = egui::TopBottomPanel::bottom("terminal")
            .resizable(true)
            .default_height(220.0)
            .min_height(60.0)
            .frame(egui::Frame::NONE.fill(bg))
            .show(ctx, |ui| terminal.show(ui, &font, fg, bg, focused))
            .inner;
        if clicked {
            self.term_focus = true;
            self.explorer.focus = false;
            self.completions.clear();
        }
    }
}

impl Editor {
    fn goto_definition(&mut self, ctx: &egui::Context) {
        self.sync_lsp(ctx);
        let buf = &self.buffers[self.current];
        let (Some(path), Some(c)) = (buf.path.clone(), buf.cursors.last()) else {
            return self.message = "Save the file first".into();
        };
        let (line, col) = buf.line_col(c.pos);
        let utf16 = buf.text.line(line).chars().take(col).map(char::len_utf16).sum();
        match self.server() {
            Some(lsp) if lsp.ready => {
                lsp.definition(&path, line, utf16);
                self.message = "Looking for definition".into();
            }
            _ => self.message = "Language server is not ready".into(),
        }
    }

    fn jump_to(&mut self, to: Location) {
        let buf = &self.buffers[self.current];
        let from = buf.path.clone().zip(buf.cursors.last().map(|c| buf.line_col(c.pos)));
        self.open(to.path.clone());
        let buf = &mut self.buffers[self.current];
        if buf.path.as_deref() != Some(to.path.as_path()) {
            return; // It could not be opened.
        }
        if let Some((path, (line, col))) = from {
            self.jumps.push((path, line, col));
        }
        // Turn the protocol's UTF-16 offset back into a column.
        let line = to.line.min(buf.last_line());
        let mut units = 0;
        let col = buf
            .text
            .line(line)
            .chars()
            .take_while(|c| {
                units += c.len_utf16();
                units <= to.character
            })
            .count();
        buf.cursors = vec![Cursor::at(buf.pos_at(line, col))];
        self.message.clear();
    }

    fn jump_back(&mut self) {
        let Some((path, line, col)) = self.jumps.pop() else {
            return self.message = "Nowhere to go back to".into();
        };
        self.open(path);
        let buf = self.buf();
        buf.cursors = vec![Cursor::at(buf.pos_at(line, col))];
    }

    /// One tab for each open file.
    fn tab_bar(&mut self, ctx: &egui::Context) {
        let (mut select, mut close, mut new) = (None, None, false);
        egui::TopBottomPanel::top("tabs").show(ctx, |ui| {
            egui::ScrollArea::horizontal().show(ui, |ui| {
                ui.horizontal(|ui| {
                    for (i, b) in self.buffers.iter().enumerate() {
                        let changed = if b.dirty { " [+]" } else { "" };
                        let label = format!("{}{changed}", b.name());
                        let tab = ui.selectable_label(i == self.current, label);
                        if tab.clicked() {
                            select = Some(i);
                        }
                        if tab.middle_clicked() || ui.small_button("×").clicked() {
                            close = Some(i);
                        }
                        ui.separator();
                    }
                    new = ui.small_button("+").clicked();
                });
            });
        });
        if let Some(i) = select {
            self.set_mode(Mode::Normal);
            self.current = i;
            self.follow = true;
        }
        if let Some(i) = close {
            self.close_tab(i, ctx);
        }
        if new {
            self.new_tab();
        }
        if select.is_some() || close.is_some() || new {
            self.term_focus = false;
        }
    }
}

impl eframe::App for Editor {
    fn update(&mut self, ctx: &egui::Context, _: &mut eframe::Frame) {
        // Reload the config when the file changes.
        let time = config::modified();
        if time != self.config_time {
            self.config_time = time;
            let (config, error) = config::load();
            self.config = config;
            self.message = error.unwrap_or_else(|| "Config reloaded".into());
        }
        ctx.request_repaint_after(Duration::from_secs(1));

        let replies: Vec<_> = self.servers.values_mut().flat_map(Lsp::poll).collect();
        for reply in replies {
            match reply {
                Reply::Completion(mut items) if self.mode == Mode::Insert => {
                    if self.config.word_completion {
                        let words: Vec<_> = self
                            .local_completions(2)
                            .into_iter()
                            .filter(|w| !items.iter().any(|i| i.label == w.label))
                            .collect();
                        items.extend(words);
                    }
                    self.completions = items;
                    self.selected = 0;
                    self.navigated = false;
                }
                Reply::Completion(_) => {}
                Reply::Definition(Some(to)) => self.jump_to(to),
                Reply::Definition(None) => self.message = "No definition found".into(),
            }
        }
        self.input(ctx);
        self.sync_lsp(ctx);

        if ctx.input(|i| i.viewport().close_requested()) && !self.quitting {
            let dirty = self.buffers.iter().any(|b| b.dirty);
            if dirty && !self.warned_on_close {
                self.warned_on_close = true;
                self.message = "Unsaved changes: use :wa, or close again to discard".into();
                ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            }
        }
        if let Some(error) = self.features.sync(ctx, &self.config) {
            self.message = error;
        }
        self.menu_bar(ctx);
        // Side panels must be added before the central panel.
        if let Some(outcome) = self.explorer.show(ctx) {
            self.explorer_outcome(outcome);
        }
        self.tab_bar(ctx);
        self.terminal_panel(ctx);
        self.tidy();
        let background: Color32 = self.config.color("background");
        egui::CentralPanel::default()
            .frame(egui::Frame::NONE.fill(background))
            .show(ctx, |ui| self.draw(ui));
        // Clicks on menus and tabs must not leave keys going to a button.
        if self.picker.is_none() {
            ctx.memory_mut(|m| {
                if let Some(id) = m.focused() {
                    m.surrender_focus(id);
                }
            });
        }
        self.dialogs(ctx);
    }
}
