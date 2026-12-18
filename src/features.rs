//! Zoom, font changing, syntax highlighting and a file explorer.
use crate::{buffer::Buffer, config::Config};
use eframe::egui::{self, text::LayoutJob, Color32, FontData, FontDefinitions, FontFamily, FontId, TextFormat};
use std::{
    collections::HashMap,
    fs,
    path::{Path, PathBuf},
    sync::Arc,
    time::{Duration, Instant},
};
use syntect::{
    highlighting::{HighlightIterator, HighlightState, Highlighter, Theme, ThemeSet},
    parsing::{ParseState, ScopeStack, SyntaxSet},
};

/// A highlighted line, plus the parser state needed to continue after it.
struct Line {
    text: String,
    spans: Vec<(Color32, usize)>, // color and length in bytes
    state: (ParseState, HighlightState),
}

type Listing = Vec<(bool, String, PathBuf)>; // is a file, name, path
type Cache = HashMap<PathBuf, (Instant, Listing)>;

pub struct Features {
    zoom: f32,
    font_from_config: String,
    font_override: Option<String>,
    font_loaded: String,
    font_error: Option<String>,
    syntaxes: SyntaxSet,
    themes: ThemeSet,
    theme_name: String,
    /// File extension and lines highlighted so far.
    cache: (String, Vec<Line>),
    show_explorer: bool,
    root: PathBuf,
    listings: Cache,
}

fn expand(path: &str) -> PathBuf {
    match (path.strip_prefix("~/"), dirs::home_dir()) {
        (Some(rest), Some(home)) => home.join(rest),
        _ => path.into(),
    }
}

/// Use the font at `path` for editor text, or the built-in one if empty.
fn set_font(ctx: &egui::Context, path: &str) -> Result<(), String> {
    let mut fonts = FontDefinitions::default();
    if !path.is_empty() {
        let bytes = fs::read(expand(path)).map_err(|e| format!("Font: {e}"))?;
        // egui panics on bad font data, so check it first.
        ab_glyph::FontRef::try_from_slice(&bytes).map_err(|_| "Font: not a TTF or OTF file".to_string())?;
        fonts.font_data.insert("user".into(), Arc::new(FontData::from_owned(bytes)));
        // First in the list wins; the built-in fonts remain as fallbacks.
        fonts.families.entry(FontFamily::Monospace).or_default().insert(0, "user".into());
    }
    ctx.set_fonts(fonts);
    Ok(())
}

fn list(dir: &Path) -> Listing {
    let mut entries: Listing = fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| (!e.path().is_dir(), e.file_name().to_string_lossy().into_owned(), e.path()))
        .filter(|(_, name, _)| name != ".git" && name != "target")
        .collect();
    entries.sort(); // folders first, then by name
    entries
}

fn tree(ui: &mut egui::Ui, dir: &Path, cache: &mut Cache, open: &mut Option<PathBuf>) {
    let entry = cache.entry(dir.to_path_buf()).or_insert_with(|| (Instant::now(), list(dir)));
    if entry.0.elapsed() > Duration::from_secs(2) {
        *entry = (Instant::now(), list(dir));
    }
    for (is_file, name, path) in entry.1.clone() {
        if is_file {
            if ui.selectable_label(false, name).clicked() {
                *open = Some(path);
            }
        } else {
            egui::CollapsingHeader::new(name)
                .id_salt(&path)
                .show(ui, |ui| tree(ui, &path, cache, open));
        }
    }
}

impl Features {
    pub fn new() -> Self {
        Features {
            zoom: 1.0,
            font_from_config: String::new(),
            font_override: None,
            font_loaded: String::new(),
            font_error: None,
            syntaxes: two_face::syntax::extra_newlines(),
            themes: ThemeSet::load_defaults(),
            theme_name: String::new(),
            cache: Default::default(),
            show_explorer: false,
            root: std::env::current_dir().unwrap_or_else(|_| ".".into()),
            listings: Cache::new(),
        }
    }

    pub fn font_size(&self, base: f32) -> f32 {
        (base * self.zoom).clamp(6.0, 72.0)
    }

    /// Returns a status message if the command belongs to this module.
    pub fn command(&mut self, command: &str) -> Option<String> {
        let (name, arg) = command.split_once(' ').unwrap_or((command, ""));
        let arg = arg.trim();
        match name {
            "zoom-in" => self.zoom = (self.zoom * 1.1).min(4.0),
            "zoom-out" => self.zoom = (self.zoom / 1.1).max(0.4),
            "zoom-reset" => self.zoom = 1.0,
            // "font /path/to/font.ttf", or "font default"
            "font" if !arg.is_empty() => {
                let path = if arg == "default" { "" } else { arg };
                self.font_override = Some(path.to_string());
                return Some("Loading font".into());
            }
            "toggle-explorer" => self.show_explorer = !self.show_explorer,
            "explorer" if !arg.is_empty() => {
                let dir = expand(arg);
                if !dir.is_dir() {
                    return Some("Not a folder".into());
                }
                self.root = dir;
                self.show_explorer = true;
            }
            _ => return None,
        }
        Some(if name.starts_with("zoom") {
            format!("Zoom {:.0}%", self.zoom * 100.0)
        } else {
            String::new()
        })
    }

    /// Call once per frame. Returns an error message to show, if any.
    pub fn sync(&mut self, ctx: &egui::Context, config: &Config) -> Option<String> {
        // Ctrl + mouse wheel (or pinch) zooms.
        self.zoom = (self.zoom * ctx.input(|i| i.zoom_delta())).clamp(0.4, 4.0);

        if config.font_file != self.font_from_config {
            self.font_from_config = config.font_file.clone();
            self.font_override = None;
        }
        let wanted = self.font_override.as_ref().unwrap_or(&self.font_from_config).clone();
        if wanted != self.font_loaded {
            self.font_error = set_font(ctx, &wanted).err();
            self.font_loaded = wanted;
            ctx.request_repaint();
        }

        if config.syntax_theme != self.theme_name {
            self.theme_name = config.syntax_theme.clone();
            self.cache = Default::default();
        }
        self.font_error.take()
    }

    fn theme(&self) -> &Theme {
        self.themes
            .themes
            .get(&self.theme_name)
            .unwrap_or_else(|| &self.themes.themes["base16-eighties.dark"])
    }

    /// Highlight up to and including `line`, reusing unchanged lines.
    fn highlight(&mut self, buf: &Buffer, line: usize) {
        let ext = buf
            .path
            .as_ref()
            .and_then(|p| p.extension())
            .map_or(String::new(), |e| e.to_string_lossy().into_owned());
        let mut lines = std::mem::take(&mut self.cache.1);
        if ext != self.cache.0 {
            lines.clear();
            self.cache.0 = ext.clone();
        }
        let same = lines
            .iter()
            .enumerate()
            .take_while(|(i, l)| *i < buf.text.len_lines() && buf.text.line(*i) == l.text.as_str())
            .count();
        lines.truncate(same);

        if let Some(syntax) = self.syntaxes.find_syntax_by_extension(&ext) {
            let highlighter = Highlighter::new(self.theme());
            while lines.len() <= line && lines.len() < buf.text.len_lines() {
                let (mut parse, mut high) = match lines.last() {
                    Some(l) => l.state.clone(),
                    None => (ParseState::new(syntax), HighlightState::new(&highlighter, ScopeStack::new())),
                };
                let text = buf.text.line(lines.len()).to_string();
                let ops = parse.parse_line(&text, &self.syntaxes).unwrap_or_default();
                let spans = HighlightIterator::new(&mut high, &ops, &text, &highlighter)
                    .map(|(style, part)| {
                        let c = style.foreground;
                        (Color32::from_rgb(c.r, c.g, c.b), part.len())
                    })
                    .collect();
                lines.push(Line { text, spans, state: (parse, high) });
            }
        }
        self.cache.1 = lines;
    }

    /// The colored text of one line, with tabs expanded.
    pub fn layout(&mut self, buf: &Buffer, line: usize, font: &FontId, fg: Color32, tab: usize) -> LayoutJob {
        self.highlight(buf, line);
        let text = buf.text.line(line).slice(..buf.line_len(line)).to_string();
        let plain = [(fg, text.len())];
        let spans = self.cache.1.get(line).map_or(&plain[..], |l| &l.spans[..]);
        let mut job = LayoutJob::default();
        let (mut at, mut column) = (0, 0);
        for &(color, len) in spans {
            let end = (at + len).min(text.len());
            let mut part = String::new();
            for ch in text[at..end].chars() {
                let n = if ch == '\t' { tab - column % tab } else { 1 };
                part.extend(std::iter::repeat_n(if ch == '\t' { ' ' } else { ch }, n));
                column += n;
            }
            job.append(&part, 0.0, TextFormat::simple(font.clone(), color));
            at = end;
        }
        job
    }

    /// Draw the side panel. Returns a file the user clicked.
    pub fn explorer(&mut self, ctx: &egui::Context) -> Option<PathBuf> {
        if !self.show_explorer {
            return None;
        }
        let mut open = None;
        egui::SidePanel::left("explorer").default_width(220.0).show(ctx, |ui| {
            ui.strong(self.root.file_name().map_or("/".into(), |n| n.to_string_lossy()));
            egui::ScrollArea::vertical()
                .auto_shrink([false, false])
                .show(ui, |ui| tree(ui, &self.root, &mut self.listings, &mut open));
        });
        // Keep Enter, Space and Tab for the editor.
        ctx.memory_mut(|m| {
            if let Some(id) = m.focused() {
                m.surrender_focus(id);
            }
        });
        open
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn common_languages_are_highlighted() {
        let f = Features::new();
        for ext in ["rs", "c", "cpp", "py", "go", "zig", "ts", "toml", "md"] {
            assert!(f.syntaxes.find_syntax_by_extension(ext).is_some(), "{ext}");
        }
    }
}
