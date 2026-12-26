use crate::{
    buffer::{Buffer, Cursor},
    config::{self, Config},
    explorer::{Act, Explorer, Outcome as Exp},
    features::Features,
    lsp::{Diagnostic, Item, Location, Lsp, Reply},
    picker::{self, Choice, Kind, Picker},
    recent::Recent,
    terminal::Terminal,
};
use eframe::egui::{self, pos2, vec2, Align2, Color32, FontId, Rect};
use ropey::RopeSlice;
use std::{
    collections::HashMap,
    path::PathBuf,
    time::{Duration, Instant},
};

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
    /// Problems reported by language servers, by file.
    diagnostics: HashMap<PathBuf, Vec<Diagnostic>>,
    /// The window with the full text of the problems on one line.
    detail: Option<Vec<Diagnostic>>,
    last_sync: Instant,
    /// RAMK_TRACE=1 prints how long slow frames took, and where.
    trace: bool,
    phases: Vec<(&'static str, Duration)>,
    phase_clock: Instant,
    explorer: Explorer,
    recent: Recent,
    title: String,
    /// Words found in each buffer, by buffer id and version.
    word_cache: HashMap<u64, (i64, Option<Instant>, Vec<String>)>,
    /// The completion list was moved with the arrow keys, so Enter picks from it.
    navigated: bool,
    /// Kept while hidden, so the shell keeps running.
    terminal: Option<Terminal>,
    term_visible: bool,
    term_focus: bool,
}

/// Changes reach the language server at most this often.
const SYNC_EVERY: Duration = Duration::from_millis(250);

/// Screen column of a char column, counting tab stops.
fn visual_col(line: RopeSlice, col: usize, tab: usize) -> usize {
    line.chars()
        .take(col)
        .fold(0, |v, c| if c == '\t' { v + tab - v % tab } else { v + 1 })
}

/// Character column for a language server column, which counts UTF-16 units.
fn units_to_col(line: RopeSlice, units: usize) -> usize {
    let mut seen = 0;
    line.chars()
        .take_while(|c| {
            seen += c.len_utf16();
            seen <= units
        })
        .count()
}

/// A wavy underline from `x0` to `x1`.
fn squiggle(painter: &egui::Painter, x0: f32, x1: f32, y: f32, colour: Color32) {
    let mut points = vec![];
    let (mut x, mut up) = (x0, false);
    while x < x1 {
        points.push(pos2(x, if up { y - 1.5 } else { y + 1.0 }));
        x += 3.0;
        up = !up;
    }
    points.push(pos2(x1, y));
    if points.len() >= 2 {
        painter.add(egui::Shape::line(points, egui::Stroke::new(1.2_f32, colour)));
    }
}

/// The character column that is drawn at screen column `want`.
fn col_at(line: RopeSlice, want: usize, tab: usize) -> usize {
    let mut screen = 0;
    for (col, c) in line.chars().enumerate() {
        screen += if c == '\t' { tab - screen % tab } else { 1 };
        if screen > want {
            return col;
        }
    }
    line.len_chars()
}

impl Editor {
    pub fn new(ctx: &egui::Context, files: Vec<PathBuf>) -> Self {
        let (config, error) = config::load();
        Self::with_config(ctx, config, error, files)
    }

    pub fn with_config(ctx: &egui::Context, config: Config, error: Option<String>, files: Vec<PathBuf>) -> Self {
        // Ctrl +/- zoom would steal key bindings.
        ctx.options_mut(|o| o.zoom_with_keyboard = false);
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
            diagnostics: HashMap::new(),
            detail: None,
            last_sync: Instant::now(),
            trace: std::env::var_os("RAMK_TRACE").is_some(),
            phases: vec![],
            phase_clock: Instant::now(),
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
        let started = Instant::now();
        let loaded = Buffer::open(
            path,
            self.config.large_file_mb as u64 * 1_000_000,
            self.config.max_file_mb as u64 * 1_000_000,
        );
        if self.trace {
            eprintln!("loaded the file in {}ms", started.elapsed().as_millis());
        }
        match loaded {
            Ok(b) => {
                if b.large {
                    self.message = "Large file: colours, word suggestions and the language server are off".into();
                }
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
    fn sync_lsp(&mut self, ctx: &egui::Context, force: bool) {
        let Some(ext) = self.extension() else { return };
        let Some(server) = self.config.lsp.get(&ext).cloned() else { return };
        let buf = &mut self.buffers[self.current];
        let Some(path) = buf.path.clone() else { return };
        if buf.large {
            return;
        }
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
        // Sending the whole text on every key is slow for big files.
        if !force && buf.synced > 0 && self.last_sync.elapsed() < SYNC_EVERY {
            ctx.request_repaint_after(SYNC_EVERY);
            return;
        }
        self.last_sync = Instant::now();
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
        self.sync_lsp(ctx, true);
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
            if b.large {
                continue;
            }
            // Re-reading every word of the file on each key would be slow, so
            // new words are picked up about once a second.
            let entry = self.word_cache.entry(b.id).or_insert((0, None, vec![]));
            if entry.1.is_none_or(|t| entry.0 != b.version && t.elapsed() > Duration::from_millis(800)) {
                *entry = (b.version, Some(Instant::now()), b.words());
            }
            found.extend(entry.2.iter().filter(|w| **w != prefix && w.to_lowercase().starts_with(&lower)).cloned());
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
        let (fg, cursor_color, selection, bg) =
            (color("foreground"), color("cursor"), color("selection"), color("background"));
        let dim = crate::colour::ensure_visible(color("dim"), bg, 3.0);
        let severity_colour = |s: u8| {
            let name = match s { 1 => "error", 2 => "warning", 3 => "info", _ => "hint" };
            crate::colour::ensure_visible(color(name), bg, 3.5)
        };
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
            let col = col_at(buf.text.line(line).slice(..buf.line_len(line)), want, tab);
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
                let v = visual_col(buf.text.line(line), col, tab);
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
        let diags: &[Diagnostic] = match (&buf.path, self.config.diagnostics) {
            (Some(path), true) => self.diagnostics.get(path).map_or(&[], |v| v.as_slice()),
            _ => &[],
        };
        // Brackets next to the cursors, and the ones they pair with.
        let mut brackets: Vec<(usize, bool)> = vec![];
        // Bracket matching walks the text, so it stays off in large files.
        for c in buf.cursors.iter().take(if buf.large { 0 } else { 8 }) {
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
            let text = buf.text.line(line).slice(..len);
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
                    let from = visual_col(text, a.saturating_sub(start), tab);
                    // Draw one extra cell when the newline is selected.
                    let to = visual_col(text, b - start, tab) + usize::from(b > start + len);
                    let size = vec2((to - from) as f32 * cw, lh);
                    text_clip.rect_filled(Rect::from_min_size(at(from, row), size), 0.0, selection);
                }
            }
            for &(p, paired) in &brackets {
                if p >= start && p < start + len {
                    let cell = Rect::from_min_size(at(visual_col(text, p - start, tab), row), vec2(cw, lh));
                    let shade = if paired { bracket } else { Color32::from_rgb(0xe0, 0x6c, 0x75).gamma_multiply(0.6) };
                    text_clip.rect_filled(cell, 2.0, shade);
                }
            }
            let (job, first_col) = self.features.layout(buf, line, &font, fg, tab, (hscroll, columns), !buf.large);
            let galley = ui.fonts(|f| f.layout_job(job));
            text_clip.galley(at(first_col, row), galley, fg);
            let mut worst = None::<u8>;
            for d in diags.iter().filter(|d| d.line <= line && line <= d.end_line) {
                worst = Some(worst.map_or(d.severity, |w| w.min(d.severity)));
                let from = if d.line == line { units_to_col(text, d.col) } else { 0 };
                let to = if d.end_line == line { units_to_col(text, d.end_col) } else { len };
                let to = if to <= from { (from + 1).min(len.max(from + 1)) } else { to };
                let (x0, x1) = (at(visual_col(text, from, tab), row).x, at(visual_col(text, to, tab), row).x);
                let y = area.top() + row as f32 * lh + lh - 2.0;
                squiggle(&text_clip, x0, x1.max(x0 + cw), y, severity_colour(d.severity));
            }
            if let Some(w) = worst {
                let centre = pos2(left - cw / 2.0, area.top() + row as f32 * lh + lh / 2.0);
                painter.circle_filled(centre, 3.0, severity_colour(w));
            }
            if let (true, Some(end)) = (buf.folds.contains(&line), buf.fold_end(line)) {
                let tail = at(visual_col(text, len, tab) + 2, row);
                text_clip.text(tail, Align2::LEFT_TOP, format!("... {} lines", end - line), font.clone(), dim);
                painter.text(pos2(area.left(), area.top() + row as f32 * lh), Align2::LEFT_TOP, "+", font.clone(), cursor_color);
            }
            for c in &buf.cursors {
                if (start..=start + len).contains(&c.pos) {
                    let p = at(visual_col(text, c.pos - start, tab), row);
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
                "Find a file       Space f f",
                "Open a file       Space o",
                "Open a folder     Space O",
                "Recent files      Space r",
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
                let errors = diags.iter().filter(|d| d.severity == 1).count();
                let warnings = diags.iter().filter(|d| d.severity == 2).count();
                let counts = if errors + warnings > 0 { format!("  E{errors} W{warnings}") } else { String::new() };
                // With nothing else to say, show the problem on this line.
                let shown = if self.message.is_empty() {
                    diags
                        .iter()
                        .filter(|d| d.line <= l && l <= d.end_line)
                        .min_by_key(|d| d.severity)
                        .map(|d| format!("{}: {}", d.label(), d.first_line()))
                        .unwrap_or_default()
                } else {
                    self.message.clone()
                };
                format!(
                    "{}  {}{changed}  {}:{}{many}{counts}  {}  {}",
                    self.mode.name(),
                    buf.name(),
                    l + 1,
                    c + 1,
                    format!("{}{}", self.mapping, self.pending),
                    shown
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

    /// Show the explorer, or hide it if it is showing.
    fn toggle_explorer(&mut self) {
        if self.explorer.visible {
            self.explorer.visible = false;
            self.explorer.focus = false;
        } else {
            self.focus_explorer();
        }
    }

    /// The problems of the current file, with where they start as (line, column).
    fn file_diagnostics(&self) -> Vec<(usize, usize, Diagnostic)> {
        let buf = &self.buffers[self.current];
        let Some(list) = buf.path.as_ref().and_then(|p| self.diagnostics.get(p)) else { return vec![] };
        let mut spots: Vec<_> = list
            .iter()
            .map(|d| {
                let line = d.line.min(buf.last_line());
                (line, units_to_col(buf.text.line(line), d.col), d.clone())
            })
            .collect();
        spots.sort_by_key(|(line, col, d)| (*line, *col, d.severity));
        spots
    }

    /// Move to the next or previous problem.
    fn jump_diagnostic(&mut self, forward: bool, errors_only: bool) {
        let spots: Vec<_> = self.file_diagnostics().into_iter().filter(|s| !errors_only || s.2.severity == 1).collect();
        let buf = &self.buffers[self.current];
        let here = buf.cursors.last().map_or((0, 0), |c| buf.line_col(c.pos));
        let target = if forward {
            spots.iter().find(|s| (s.0, s.1) > here).or(spots.first())
        } else {
            spots.iter().rev().find(|s| (s.0, s.1) < here).or(spots.last())
        };
        let Some((line, col, d)) = target else {
            return self.message = if errors_only { "No errors".into() } else { "No problems".into() };
        };
        let (pos, note) = (buf.pos_at(*line, *col), format!("{}: {}", d.label(), d.first_line()));
        let buf = self.buf();
        buf.cursors = vec![Cursor::at(pos)];
        self.message = note;
        self.follow = true;
    }

    /// Open the window with everything the server says about this line.
    fn show_diagnostic_details(&mut self) {
        let buf = &self.buffers[self.current];
        let (line, col) = buf.cursors.last().map_or((0, 0), |c| buf.line_col(c.pos));
        let mut here: Vec<Diagnostic> =
            self.file_diagnostics().into_iter().map(|s| s.2).filter(|d| d.line <= line && line <= d.end_line).collect();
        if here.is_empty() {
            return self.message = "No problems on this line".into();
        }
        // The one under the cursor first.
        here.sort_by_key(|d| !(d.line == line && d.col <= col && col <= d.end_col));
        self.detail = Some(here);
    }

    fn list_diagnostics(&mut self) {
        let items: Vec<_> = self
            .file_diagnostics()
            .into_iter()
            .map(|(line, col, d)| (format!("{:<7} {}:{}  {}", d.label(), line + 1, col + 1, d.first_line()), (line, col)))
            .collect();
        if items.is_empty() {
            return self.message = "No problems in this file".into();
        }
        self.picker = Some(Picker::of_items(items));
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
            Exp::Hide => {
                self.explorer.visible = false;
                self.explorer.focus = false;
            }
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

    /// The open-file window, files dropped on the window, and the window title.
    fn dialogs(&mut self, ctx: &egui::Context) {
        if let Some(picker) = self.picker.as_mut() {
            if let Some(outcome) = picker.show(ctx, &self.recent) {
                self.picker = None;
                match outcome {
                    Some(Choice::File(path)) => self.open(path),
                    Some(Choice::Folder(path)) => self.open_folder(path),
                    Some(Choice::SaveAs(path)) => self.run(&format!("w {}", path.display()), ctx),
                    Some(Choice::Goto(line, col)) => {
                        let buf = self.buf();
                        let pos = buf.pos_at(line, col);
                        buf.cursors = vec![Cursor::at(pos)];
                        self.follow = true;
                    }
                    None => {}
                }
            }
        }
        let mut closed = false;
        if let Some(items) = &self.detail {
            let mut open = true;
            let colour = |s: u8| self.config.color(match s { 1 => "error", 2 => "warning", 3 => "info", _ => "hint" });
            egui::Window::new("Problems on this line")
                .open(&mut open)
                .anchor(egui::Align2::CENTER_BOTTOM, [0.0, -40.0])
                .default_width(580.0)
                .show(ctx, |ui| {
                    for d in items {
                        ui.horizontal_wrapped(|ui| {
                            ui.label(egui::RichText::new(d.label().to_uppercase()).strong().color(colour(d.severity)));
                            let origin = format!("{} {}", d.source, d.code);
                            if !origin.trim().is_empty() {
                                ui.weak(origin.trim());
                            }
                            ui.weak(format!("line {}, column {}", d.line + 1, d.col + 1));
                        });
                        ui.add(egui::Label::new(egui::RichText::new(&d.message).monospace()).wrap());
                        for related in &d.related {
                            ui.small(format!("see {related}"));
                        }
                        ui.separator();
                    }
                    ui.weak("y copy    Esc close    ]d [d next, previous    Space D list all");
                });
            closed = !open;
        }
        if closed {
            self.detail = None;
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
        self.sync_lsp(ctx, true);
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

impl Editor {
    /// Note how long the last part of the frame took (only with RAMK_TRACE).
    fn mark(&mut self, name: &'static str) {
        if self.trace {
            let now = Instant::now();
            self.phases.push((name, now - self.phase_clock));
            self.phase_clock = now;
        }
    }
}

impl eframe::App for Editor {
    fn update(&mut self, ctx: &egui::Context, _: &mut eframe::Frame) {
        let started = Instant::now();
        self.phase_clock = started;
        self.phases.clear();
        self.frame(ctx);
        if self.trace && started.elapsed() > Duration::from_millis(40) {
            let parts: Vec<_> = self.phases.iter().map(|(n, d)| format!("{n} {}ms", d.as_millis())).collect();
            eprintln!("slow frame {}ms: {}", started.elapsed().as_millis(), parts.join(", "));
        }
    }
}

impl Editor {
    fn frame(&mut self, ctx: &egui::Context) {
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
                Reply::Diagnostics(path, items) if items.is_empty() => {
                    self.diagnostics.remove(&path);
                }
                Reply::Diagnostics(path, items) => {
                    self.diagnostics.insert(path, items);
                }
                Reply::Definition(Some(to)) => self.jump_to(to),
                Reply::Definition(None) => self.message = "No definition found".into(),
            }
        }
        self.mark("lsp-replies");
        self.input(ctx);
        self.mark("input");
        self.sync_lsp(ctx, false);
        self.mark("lsp-sync");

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
        // Side panels must be added before the central panel.
        let font = FontId::monospace(self.features.font_size(self.config.font_size));
        if let Some(outcome) = self.explorer.show(ctx, &font) {
            self.explorer_outcome(outcome);
        }
        self.tab_bar(ctx);
        self.terminal_panel(ctx);
        self.tidy();
        self.mark("panels");
        let background: Color32 = self.config.color("background");
        egui::CentralPanel::default()
            .frame(egui::Frame::NONE.fill(background))
            .show(ctx, |ui| self.draw(ui));
        self.mark("draw");
        if self.features.behind() {
            ctx.request_repaint();
        }
        // Clicks on tabs and the explorer must not leave keys going to a button.
        if self.picker.is_none() {
            ctx.memory_mut(|m| {
                if let Some(id) = m.focused() {
                    m.surrender_focus(id);
                }
            });
        }
        self.dialogs(ctx);
        self.mark("dialogs");
    }
}
