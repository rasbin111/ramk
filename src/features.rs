//! Zoom, font changing and syntax highlighting.
use crate::{
    buffer::Buffer,
    colour::{ensure_visible, mix},
    config::Config,
};
use eframe::egui::{self, text::LayoutJob, Color32, FontData, FontDefinitions, FontFamily, FontId, TextFormat};
use std::{
    collections::BTreeMap,
    fs,
    path::PathBuf,
    str::FromStr,
    sync::Arc,
    time::{Duration, Instant},
};
use syntect::{
    highlighting::{
        Color as SyntectColor, HighlightIterator, HighlightState, Highlighter, ScopeSelectors, StyleModifier, Theme,
        ThemeItem,
    },
    parsing::{ParseState, Scope, ScopeStack, SyntaxSet},
};
use two_face::theme::{EmbeddedLazyThemeSet, EmbeddedThemeName};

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

/// The colour syntax files give a number is often only part of the literal: the
/// C grammar colours the `0` of `0b111` and the `1` and `5e3` of `1.5e3`, and
/// leaves the rest plain. Where a number starts in the number colour, colour the
/// whole literal (digits, letters, `_`, a single `.`, and the sign after an exponent).
fn fix_numbers(text: &str, spans: Vec<(Color32, usize)>, number: Color32) -> Vec<(Color32, usize)> {
    let bytes = text.as_bytes();
    let mut colours: Vec<Color32> = spans.iter().flat_map(|&(c, n)| std::iter::repeat_n(c, n)).collect();
    if colours.len() != bytes.len() || number == Color32::TRANSPARENT {
        return spans;
    }
    let word = |b: u8| b.is_ascii_alphanumeric() || b == b'_';
    let mut i = 0;
    while i < bytes.len() {
        // A literal starts with a digit that does not belong to a name or a longer number.
        if !(bytes[i].is_ascii_digit() && (i == 0 || !word(bytes[i - 1]))) {
            i += 1;
            continue;
        }
        let hex = bytes[i] == b'0' && matches!(bytes.get(i + 1), Some(b'x' | b'X'));
        let mut end = i + 1;
        while let Some(&c) = bytes.get(end) {
            let prev = bytes[end - 1];
            let next = bytes.get(end + 1).copied().unwrap_or(0);
            let exponent = if hex { matches!(prev, b'p' | b'P') } else { matches!(prev, b'e' | b'E') };
            let goes_on = word(c)
                || (c == b'.' && next.is_ascii_digit() && prev.is_ascii_digit())
                || (c == b'\'' && word(prev) && word(next))
                || (matches!(c, b'+' | b'-') && exponent && next.is_ascii_digit());
            if !goes_on {
                break;
            }
            end += 1;
        }
        if colours[i] == number {
            colours[i..end].fill(number);
        }
        i = end;
    }
    let mut out: Vec<(Color32, usize)> = vec![];
    for c in colours {
        match out.last_mut() {
            Some((last, n)) if *last == c => *n += 1,
            _ => out.push((c, 1)),
        }
    }
    out
}

/// Which code the colour kinds of "syntax_colors" apply to. Each kind lists the
/// scope names (most general first) that syntax files use for it.
fn selectors_for(kind: &str) -> Option<&'static str> {
    Some(match kind {
        "comment" => "comment, comment.line, comment.block, comment.block.documentation, punctuation.definition.comment",
        "string" => "string, string.quoted, string.quoted.double, string.quoted.single, string.quoted.other, string.unquoted, punctuation.definition.string",
        "escape" => "constant.character.escape, constant.character.escape.c",
        "number" => "constant.numeric, constant.numeric.integer, constant.numeric.float, constant.numeric.hex, constant.numeric.binary, constant.numeric.octal",
        "constant" => "constant, constant.language, constant.other, constant.character, support.constant, variable.other.constant",
        "keyword" => "keyword, keyword.control, keyword.control.flow, keyword.control.conditional, keyword.control.loop, keyword.other, keyword.declaration",
        "modifier" => "storage, storage.modifier, storage.type.function, storage.type.struct, storage.type.class, storage.type.enum",
        "type" => "storage.type, support.type, support.class, entity.name.type, entity.name.class, entity.name.struct, entity.name.enum, entity.other.inherited-class",
        "function" => "entity.name.function, support.function, variable.function, meta.function-call",
        "macro" => "entity.name.function.preprocessor, support.function.macro, meta.preprocessor.macro",
        "preprocessor" => "meta.preprocessor, keyword.control.import, keyword.control.directive, punctuation.definition.directive, meta.preprocessor.include, string.quoted.other.lt-gt.include",
        "operator" => "keyword.operator, keyword.operator.assignment, keyword.operator.arithmetic, keyword.operator.logical, keyword.operator.comparison, keyword.operator.word",
        "punctuation" => "punctuation, punctuation.separator, punctuation.terminator, punctuation.section, punctuation.accessor",
        "variable" => "variable, variable.other, variable.parameter, variable.language",
        "field" => "variable.other.member, variable.other.property, meta.property",
        "tag" => "entity.name.tag, punctuation.definition.tag",
        "attribute" => "entity.other.attribute-name",
        "invalid" => "invalid, invalid.illegal, invalid.deprecated",
        _ => return None,
    })
}

pub struct Features {
    zoom: f32,
    font_from_config: String,
    font_override: Option<String>,
    font_loaded: String,
    font_error: Option<String>,
    syntaxes: SyntaxSet,
    themes: EmbeddedLazyThemeSet,
    /// Background and text colours that the egui widgets were last set up with.
    applied: [Color32; 4],
    /// The editor background: code colours are lifted until they read on it.
    background: Color32,
    /// What `built` was made from: scheme name, text colour and the colour overrides.
    theme_key: String,
    built: Theme,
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
        let themes = two_face::theme::extra();
        let nord = themes.get(EmbeddedThemeName::Nord).clone();
        Features {
            zoom: 1.0,
            font_from_config: String::new(),
            font_override: None,
            font_loaded: String::new(),
            font_error: None,
            syntaxes: two_face::syntax::extra_newlines(),
            themes,
            applied: [Color32::TRANSPARENT; 4],
            background: Color32::from_rgb(0x2e, 0x34, 0x40),
            theme_key: String::new(),
            built: nord,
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

        self.background = config.color("background");
        self.apply_visuals(ctx, config);
        let fg = config.color("foreground");
        let key = format!("{}|{fg:?}|{:?}", config.syntax_theme, config.syntax_colors);
        if key != self.theme_key {
            self.theme_key = key;
            self.use_theme(&config.syntax_theme, fg, &config.syntax_colors);
        }
        self.font_error.take()
    }

    /// A scheme by name, or Nord if there is no such scheme.
    fn named_theme(&self, name: &str) -> &Theme {
        let wanted = name.trim().to_lowercase();
        let found = EmbeddedLazyThemeSet::theme_names()
            .iter()
            .find(|n| n.as_name().to_lowercase() == wanted)
            .copied()
            .unwrap_or(EmbeddedThemeName::Nord);
        self.themes.get(found)
    }

    /// Choose the colour scheme: the named one (or "plain", which has no colours of
    /// its own), with plain text in `fg` and the kinds of code in `colours` on top.
    fn use_theme(&mut self, name: &str, fg: Color32, colours: &BTreeMap<String, String>) {
        let plain = name.trim().eq_ignore_ascii_case("plain");
        let mut theme = self.named_theme(name).clone();
        if plain {
            theme.scopes.clear();
        }
        theme.settings.foreground = Some(SyntectColor { r: fg.r(), g: fg.g(), b: fg.b(), a: 255 });
        for (kind, hex) in colours {
            let (Some(selectors), Ok(c)) = (selectors_for(kind), Color32::from_hex(hex)) else { continue };
            let Ok(scope) = ScopeSelectors::from_str(selectors) else { continue };
            let style = StyleModifier {
                foreground: Some(SyntectColor { r: c.r(), g: c.g(), b: c.b(), a: 255 }),
                background: None,
                font_style: None,
            };
            theme.scopes.push(ThemeItem { scope, style });
        }
        self.built = theme;
        self.cache = Cache::default();
    }

    fn theme(&self) -> &Theme {
        &self.built
    }

    /// Give the explorer, tabs, pop-ups and the rest the editor's colours.
    fn apply_visuals(&mut self, ctx: &egui::Context, config: &Config) {
        let (bg, fg) = (config.color("background"), config.color("foreground"));
        let (selection, dim) = (config.color("selection"), config.color("dim"));
        if self.applied == [bg, fg, selection, dim] {
            return;
        }
        self.applied = [bg, fg, selection, dim];
        let dark = crate::colour::luminance(bg) < 0.5;
        let mut v = if dark { egui::Visuals::dark() } else { egui::Visuals::light() };
        v.panel_fill = bg;
        v.window_fill = mix(bg, fg, 0.06);
        v.extreme_bg_color = mix(bg, fg, 0.03);
        v.faint_bg_color = mix(bg, fg, 0.04);
        v.code_bg_color = mix(bg, fg, 0.08);
        v.window_stroke = egui::Stroke::new(1.0_f32, mix(bg, fg, 0.25));
        v.selection.bg_fill = selection;
        v.selection.stroke = egui::Stroke::new(1.0_f32, fg);
        v.weak_text_color = Some(ensure_visible(dim, bg, 3.0));
        v.hyperlink_color = ensure_visible(config.color("info"), bg, 4.0);
        v.error_fg_color = ensure_visible(config.color("error"), bg, 4.0);
        v.warn_fg_color = ensure_visible(config.color("warning"), bg, 4.0);
        let w = &mut v.widgets;
        w.noninteractive.bg_stroke = egui::Stroke::new(1.0_f32, mix(bg, fg, 0.15));
        for (state, amount) in [(&mut w.inactive, 0.08), (&mut w.hovered, 0.16), (&mut w.active, 0.24), (&mut w.open, 0.16)] {
            state.bg_fill = mix(bg, fg, amount);
            state.weak_bg_fill = mix(bg, fg, amount);
            state.bg_stroke = egui::Stroke::new(1.0_f32, mix(bg, fg, amount + 0.1));
        }
        for state in [&mut w.noninteractive, &mut w.inactive, &mut w.hovered, &mut w.active, &mut w.open] {
            state.fg_stroke.color = fg;
        }
        ctx.set_visuals(v);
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
            // The colour this theme gives numbers, used to complete literals below.
            let number = Scope::new("constant.numeric")
                .map(|s| highlighter.style_for_stack(&[s]).foreground)
                .map_or(Color32::TRANSPARENT, |c| Color32::from_rgb(c.r, c.g, c.b));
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
                let spans: Vec<(Color32, usize)> = HighlightIterator::new(&mut high, &ops, &text, &highlighter)
                    .map(|(style, part)| {
                        let c = style.foreground;
                        (Color32::from_rgb(c.r, c.g, c.b), part.len())
                    })
                    .collect();
                let spans = fix_numbers(&text, spans, number);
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
                    let color = ensure_visible(color, self.background, 4.0);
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

    /// The colour of each piece of `source` as highlighted for file type `ext`.
    fn colours(ext: &str, source: &str) -> Vec<(String, Color32)> {
        let mut f = Features::new();
        f.use_theme("Nord", Color32::from_rgb(0xd8, 0xde, 0xe9), &BTreeMap::new());
        let buf = Buffer::new(&format!("{source}\n"), Some(format!("x.{ext}").into()));
        f.highlight(&buf, 0);
        let line = &f.cache.lines[0];
        let mut at = 0;
        line.spans
            .iter()
            .map(|&(c, len)| {
                let end = (at + len).min(line.text.len());
                let piece = (line.text[at..end].to_string(), c);
                at = end;
                piece
            })
            .collect()
    }

    /// The colour used for the first character of `word` in the highlighted text.
    fn colour_of(parts: &[(String, Color32)], word: &str) -> Vec<Color32> {
        let text: String = parts.iter().map(|p| p.0.as_str()).collect();
        let start = text.find(word).expect("word is in the text");
        let mut at = 0;
        let mut found = vec![];
        for (piece, colour) in parts {
            for (i, _) in piece.char_indices() {
                if (start..start + word.len()).contains(&(at + i)) {
                    found.push(*colour);
                }
            }
            at += piece.len();
        }
        found
    }

    #[test]
    fn whole_number_literals_get_one_colour() {
        let parts = colours("c", "int a = 0b111, b = 0x1F, c = 0777, d = 1.5e3, e = 0x1e+1;");
        let number = Color32::from_rgb(0xb4, 0x8e, 0xad);
        for literal in ["0b111", "0x1F", "0777", "1.5e3"] {
            assert!(colour_of(&parts, literal).iter().all(|c| *c == number), "{literal}");
        }
        // 0x1e+1 is a sum: the "+" is not part of the number.
        assert_ne!(colour_of(&parts, "+")[0], number);
        // Names with digits in them, and ranges, are left alone.
        let rust = colours("rs", "let x1 = a0b11; for i in 0..10 {}");
        assert_ne!(colour_of(&rust, "x1")[0], number);
        assert_ne!(colour_of(&rust, "a0b11")[0], number);
        assert_ne!(colour_of(&rust, "..")[0], number);
    }

    #[test]
    fn unknown_scheme_names_fall_back_to_nord() {
        let mut f = Features::new();
        let nord = f.named_theme("nord").name.clone();
        assert_eq!(nord.as_deref(), Some("Nord"));
        f.use_theme("no such theme", Color32::WHITE, &BTreeMap::new());
        assert_eq!(f.theme().name, nord);
    }

    #[test]
    fn syntax_colors_colour_the_kinds_of_code() {
        let mut f = Features::new();
        let hex = |h: &str| Color32::from_hex(h).unwrap();
        let kinds: BTreeMap<String, String> = [
            ("keyword", "#ffdd33"),
            ("modifier", "#ffdd33"),
            ("string", "#73c936"),
            ("comment", "#cc8c3c"),
            ("number", "#95a99f"),
            ("type", "#95a99f"),
            ("operator", "#e4e4ef"),
        ]
        .into_iter()
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect();
        f.use_theme("plain", hex("#e4e4ef"), &kinds);
        let buf = Buffer::new("static int n = 0b111 + 2; // note \"x\"\n", Some("x.c".into()));
        f.highlight(&buf, 0);
        let line = &f.cache.lines[0];
        let mut at = 0;
        let parts: Vec<(String, Color32)> = line
            .spans
            .iter()
            .map(|&(c, len)| {
                let end = (at + len).min(line.text.len());
                let part = (line.text[at..end].to_string(), c);
                at = end;
                part
            })
            .collect();
        let of = |text: &str| parts.iter().find(|p| p.0.contains(text)).map(|p| p.1).unwrap();
        assert_eq!(of("static"), hex("#ffdd33"));
        assert_eq!(of("int"), hex("#95a99f"));
        assert_eq!(of("0"), hex("#95a99f"));
        assert_eq!(of("+"), hex("#e4e4ef"));
        assert_eq!(of("note"), hex("#cc8c3c"));
        // Everything else is the plain text colour.
        assert_eq!(of(" n "), hex("#e4e4ef"));
    }
}
