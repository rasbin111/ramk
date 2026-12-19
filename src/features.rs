//! Zoom, font changing and syntax highlighting.
use crate::{buffer::Buffer, config::Config};
use eframe::egui::{self, text::LayoutJob, Color32, FontData, FontDefinitions, FontFamily, FontId, TextFormat};
use std::{
    fs,
    path::PathBuf,
    sync::Arc,
    time::{Duration, Instant},
};
use syntect::{
    highlighting::{HighlightIterator, HighlightState, Highlighter, Theme, ThemeSet},
    parsing::{ParseState, ScopeStack, SyntaxSet},
};

/// Longer lines are drawn plain: colouring them is slow and rarely useful.
const MAX_HIGHLIGHT_LINE: usize = 2000;
/// Jumping further than this below the colours we have starts afresh nearby.
const COLD_GAP: usize = 2000;
const BACKOFF: usize = 200;
/// How long one frame may spend colouring, so typing and scrolling stay quick.
const BUDGET: Duration = Duration::from_millis(12);

/// A highlighted line, plus the parser state needed to continue after it.
struct Line {
    text: String,
    spans: Vec<(Color32, usize)>, // color and length in bytes
    state: (ParseState, HighlightState),
    /// Too long to colour: only its length is kept, to notice edits.
    long: bool,
    len: usize,
}

/// Colours for lines `start..start + lines.len()` of one kind of file.
#[derive(Default)]
struct Cache {
    ext: String,
    start: usize,
    lines: Vec<Line>,
    /// The buffer and version the lines were last checked against.
    checked: (u64, i64),
}

pub struct Features {
    zoom: f32,
    font_from_config: String,
    font_override: Option<String>,
    font_loaded: String,
    font_error: Option<String>,
    syntaxes: SyntaxSet,
    themes: ThemeSet,
    theme_name: String,
    cache: Cache,
    /// Some visible lines are not coloured yet.
    catching_up: bool,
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
            cache: Cache::default(),
            catching_up: false,
        }
    }

    pub fn font_size(&self, base: f32) -> f32 {
        // Zoom is applied to the whole window (see `sync`), not to the font alone.
        base.clamp(6.0, 72.0)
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
        // Zooming scales everything: text, explorer, tabs, status line, windows.
        if (ctx.zoom_factor() - self.zoom).abs() > 0.001 {
            ctx.set_zoom_factor(self.zoom);
        }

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

    /// True if lines are still being coloured: draw again soon.
    pub fn behind(&mut self) -> bool {
        std::mem::take(&mut self.catching_up)
    }

    /// Colour up to and including `line`, reusing lines that did not change.
    fn highlight(&mut self, buf: &Buffer, line: usize) {
        let ext = buf
            .path
            .as_ref()
            .and_then(|p| p.extension())
            .map_or(String::new(), |e| e.to_string_lossy().into_owned());
        let mut cache = std::mem::take(&mut self.cache);
        if ext != cache.ext {
            cache = Cache { ext: ext.clone(), ..Cache::default() };
        }
        let total = buf.text.len_lines();
        // Compare with the text once per change, not once per line drawn.
        if cache.checked != (buf.id, buf.version) {
            let start = cache.start;
            let same = cache
                .lines
                .iter()
                .enumerate()
                .take_while(|(i, l)| {
                    let at = start + i;
                    at < total
                        && if l.long {
                            buf.text.line(at).len_chars() == l.len
                        } else {
                            buf.text.line(at) == l.text.as_str()
                        }
                })
                .count();
            cache.lines.truncate(same);
            cache.checked = (buf.id, buf.version);
        }
        let mut behind = false;
        if let Some(syntax) = self.syntaxes.find_syntax_by_extension(&ext) {
            if line < cache.start || line > cache.start + cache.lines.len() + COLD_GAP {
                cache.start = line.saturating_sub(BACKOFF);
                cache.lines.clear();
            }
            let highlighter = Highlighter::new(self.theme());
            let deadline = Instant::now() + BUDGET;
            while cache.start + cache.lines.len() <= line && cache.start + cache.lines.len() < total {
                if Instant::now() > deadline {
                    behind = true;
                    break;
                }
                let at = cache.start + cache.lines.len();
                let (mut parse, mut high) = match cache.lines.last() {
                    Some(l) => l.state.clone(),
                    None => (ParseState::new(syntax), HighlightState::new(&highlighter, ScopeStack::new())),
                };
                let slice = buf.text.line(at);
                if slice.len_chars() > MAX_HIGHLIGHT_LINE {
                    let len = slice.len_chars();
                    cache.lines.push(Line { text: String::new(), spans: vec![], state: (parse, high), long: true, len });
                    continue;
                }
                let text = slice.to_string();
                let ops = parse.parse_line(&text, &self.syntaxes).unwrap_or_default();
                let spans = HighlightIterator::new(&mut high, &ops, &text, &highlighter)
                    .map(|(style, part)| {
                        let c = style.foreground;
                        (Color32::from_rgb(c.r, c.g, c.b), part.len())
                    })
                    .collect();
                cache.lines.push(Line { text, spans, state: (parse, high), long: false, len: 0 });
            }
        }
        self.catching_up |= behind;
        self.cache = cache;
    }

    /// The text of one line to draw, with tabs expanded, and the screen column
    /// where it starts. Only the part between `from_col` and `from_col + cols`
    /// is built, so a line a megabyte long costs no more than a short one.
    pub fn layout(
        &mut self,
        buf: &Buffer,
        line: usize,
        font: &FontId,
        fg: Color32,
        tab: usize,
        (from_col, cols): (usize, usize),
        colour: bool,
    ) -> (LayoutJob, usize) {
        let mut job = LayoutJob::default();
        let len = buf.line_len(line);
        if colour && len <= MAX_HIGHLIGHT_LINE {
            self.highlight(buf, line);
            let found = line
                .checked_sub(self.cache.start)
                .and_then(|i| self.cache.lines.get(i))
                .filter(|l| !l.long);
            if let Some(l) = found {
                let (mut at, mut column) = (0, 0);
                for &(color, part_len) in &l.spans {
                    let end = (at + part_len).min(l.text.len());
                    let mut part = String::new();
                    for ch in l.text[at..end].chars().filter(|c| *c != '\n' && *c != '\r') {
                        let n = if ch == '\t' { tab - column % tab } else { 1 };
                        part.extend(std::iter::repeat_n(if ch == '\t' { ' ' } else { ch }, n));
                        column += n;
                    }
                    job.append(&part, 0.0, TextFormat::simple(font.clone(), color));
                    at = end;
                }
                return (job, 0);
            }
        }
        // Plain text: walk the line once and keep what is on screen.
        let (mut column, mut first, mut shown) = (0, None, String::new());
        let until = from_col + cols + 2;
        for ch in buf.text.line(line).slice(..len).chars() {
            let n = if ch == '\t' { tab - column % tab } else { 1 };
            if column + n > from_col && column < until {
                first.get_or_insert(column);
                shown.extend(std::iter::repeat_n(if ch == '\t' { ' ' } else { ch }, n));
            }
            column += n;
            if column >= until {
                break;
            }
        }
        job.append(&shown, 0.0, TextFormat::simple(font.clone(), fg));
        (job, first.unwrap_or(0))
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
