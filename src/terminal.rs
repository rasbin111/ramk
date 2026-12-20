//! A terminal panel: a shell on a pseudo-terminal, parsed by `vt100`.
use eframe::egui::{
    self, pos2, text::LayoutJob, vec2, Color32, Event, FontId, Key, Modifiers, Rect, TextFormat,
};
use portable_pty::{native_pty_system, Child, CommandBuilder, MasterPty, PtySize};
use std::{
    io::{Read, Write},
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex,
    },
};

type Writer = Arc<Mutex<Box<dyn Write + Send>>>;

pub struct Terminal {
    parser: Arc<Mutex<vt100::Parser>>,
    writer: Writer,
    master: Box<dyn MasterPty + Send>,
    child: Box<dyn Child + Send + Sync>,
    exited: Arc<AtomicBool>,
    size: (u16, u16),
    /// Mouse selection as (row, column) of its two ends.
    selection: Option<((u16, u16), (u16, u16))>,
    wheel: f32,
}

fn pty_size(rows: u16, cols: u16) -> PtySize {
    PtySize { rows, cols, pixel_width: 0, pixel_height: 0 }
}

/// The 16 basic colors, then the 6x6x6 cube, then 24 grays.
fn indexed(i: u8) -> Color32 {
    const BASE: [u32; 16] = [
        0x3b4252, 0xbf616a, 0xa3be8c, 0xebcb8b, 0x81a1c1, 0xb48ead, 0x88c0d0, 0xe5e9f0,
        0x4c566a, 0xbf616a, 0xa3be8c, 0xebcb8b, 0x81a1c1, 0xb48ead, 0x8fbcbb, 0xeceff4,
    ];
    match i {
        0..=15 => {
            let [_, r, g, b] = BASE[i as usize].to_be_bytes();
            Color32::from_rgb(r, g, b)
        }
        16..=231 => {
            let n = i - 16;
            let level = |v: u8| if v == 0 { 0 } else { 55 + v * 40 };
            Color32::from_rgb(level(n / 36), level(n / 6 % 6), level(n % 6))
        }
        _ => Color32::from_gray(8 + (i - 232) * 10),
    }
}

fn color(c: vt100::Color, default: Color32) -> Color32 {
    match c {
        vt100::Color::Default => default,
        vt100::Color::Idx(i) => indexed(i),
        vt100::Color::Rgb(r, g, b) => Color32::from_rgb(r, g, b),
    }
}

/// The bytes a terminal program expects for a key that produces no text.
fn key_bytes(key: Key, m: Modifiers, app_cursor: bool) -> Option<Vec<u8>> {
    let arrow = |letter: char| format!("\x1b{}{letter}", if app_cursor { 'O' } else { '[' });
    let name = key.name();
    let letter = (name.len() == 1 && name.as_bytes()[0].is_ascii_uppercase()).then(|| name.as_bytes()[0]);
    if m.ctrl && !m.alt {
        if let Some(l) = letter {
            return Some(vec![l - b'A' + 1]);
        }
        match key {
            Key::Space => return Some(vec![0]),
            Key::OpenBracket => return Some(vec![27]),
            Key::Backslash => return Some(vec![28]),
            Key::CloseBracket => return Some(vec![29]),
            _ => {}
        }
    }
    if m.alt && !m.ctrl {
        if let Some(l) = letter {
            let l = if m.shift { l } else { l.to_ascii_lowercase() };
            return Some(vec![27, l]);
        }
    }
    let s = match key {
        Key::Enter => "\r".into(),
        Key::Backspace => "\x7f".into(),
        Key::Tab if m.shift => "\x1b[Z".into(),
        Key::Tab => "\t".into(),
        Key::Escape => "\x1b".into(),
        Key::ArrowUp => arrow('A'),
        Key::ArrowDown => arrow('B'),
        Key::ArrowRight => arrow('C'),
        Key::ArrowLeft => arrow('D'),
        Key::Home => arrow('H'),
        Key::End => arrow('F'),
        Key::Insert => "\x1b[2~".into(),
        Key::Delete => "\x1b[3~".into(),
        Key::PageUp => "\x1b[5~".into(),
        Key::PageDown => "\x1b[6~".into(),
        Key::F1 => "\x1bOP".into(),
        Key::F2 => "\x1bOQ".into(),
        Key::F3 => "\x1bOR".into(),
        Key::F4 => "\x1bOS".into(),
        Key::F5 => "\x1b[15~".into(),
        Key::F6 => "\x1b[17~".into(),
        Key::F7 => "\x1b[18~".into(),
        Key::F8 => "\x1b[19~".into(),
        Key::F9 => "\x1b[20~".into(),
        Key::F10 => "\x1b[21~".into(),
        Key::F11 => "\x1b[23~".into(),
        Key::F12 => "\x1b[24~".into(),
        _ => return None,
    };
    Some(s.into_bytes())
}

fn send(writer: &Writer, bytes: &[u8]) {
    if let Ok(mut w) = writer.lock() {
        let _ = w.write_all(bytes);
        let _ = w.flush();
    }
}

impl Terminal {
    /// Start `shell`, or the system's default shell if it is empty.
    pub fn start(shell: &str, ctx: egui::Context) -> Result<Self, String> {
        let text = |e: &dyn std::fmt::Display| e.to_string();
        let (rows, cols) = (12, 80);
        let pair = native_pty_system().openpty(pty_size(rows, cols)).map_err(|e| text(&e))?;
        let mut command = if shell.is_empty() {
            CommandBuilder::new_default_prog()
        } else {
            CommandBuilder::new(shell)
        };
        if let Ok(dir) = std::env::current_dir() {
            command.cwd(dir);
        }
        command.env("TERM", "xterm-256color");
        let child = pair.slave.spawn_command(command).map_err(|e| text(&e))?;
        drop(pair.slave);
        let mut reader = pair.master.try_clone_reader().map_err(|e| text(&e))?;
        let writer: Writer = Arc::new(Mutex::new(pair.master.take_writer().map_err(|e| text(&e))?));
        let parser = Arc::new(Mutex::new(vt100::Parser::new(rows, cols, 2000)));
        let exited = Arc::new(AtomicBool::new(false));

        let (p, w, done) = (parser.clone(), writer.clone(), exited.clone());
        std::thread::spawn(move || {
            let mut buf = [0; 4096];
            while let Ok(n @ 1..) = reader.read(&mut buf) {
                let Ok(mut parser) = p.lock() else { break };
                parser.process(&buf[..n]);
                // Some programs (and Windows itself) ask where the cursor is.
                if buf[..n].windows(4).any(|s| s == b"\x1b[6n") {
                    let (r, c) = parser.screen().cursor_position();
                    send(&w, format!("\x1b[{};{}R", r + 1, c + 1).as_bytes());
                }
                drop(parser);
                ctx.request_repaint();
            }
            done.store(true, Ordering::Relaxed);
            ctx.request_repaint();
        });
        Ok(Terminal {
            parser,
            writer,
            master: pair.master,
            child,
            exited,
            size: (rows, cols),
            selection: None,
            wheel: 0.0,
        })
    }

    pub fn exited(&mut self) -> bool {
        self.exited.load(Ordering::Relaxed) || matches!(self.child.try_wait(), Ok(Some(_)))
    }

    /// Typing jumps back to the newest output.
    fn type_bytes(&mut self, bytes: &[u8]) {
        self.selection = None;
        if let Ok(mut p) = self.parser.lock() {
            p.screen_mut().set_scrollback(0);
        }
        send(&self.writer, bytes);
    }

    fn paste(&mut self, text: &str) {
        let bracketed = self.parser.lock().is_ok_and(|p| p.screen().bracketed_paste());
        let text = text.replace("\r\n", "\r").replace('\n', "\r");
        if bracketed {
            // Strip escapes so pasted text cannot end the bracket early.
            let text = text.replace('\x1b', "");
            self.type_bytes(format!("\x1b[200~{text}\x1b[201~").as_bytes());
        } else {
            self.type_bytes(text.as_bytes());
        }
    }

    fn selected_text(&self) -> Option<String> {
        let (a, b) = self.selection?;
        let (start, end) = (a.min(b), a.max(b));
        let p = self.parser.lock().ok()?;
        Some(p.screen().contents_between(start.0, start.1, end.0, end.1 + 1))
    }

    /// Handle keyboard input while the terminal has focus.
    pub fn event(&mut self, ctx: &egui::Context, event: &Event, held: Modifiers) {
        let ctrl = held.ctrl && !held.mac_cmd;
        match event {
            Event::Text(t) if held.ctrl == held.alt => self.type_bytes(t.as_bytes()),
            Event::Key { key, pressed: true, modifiers, .. } => {
                let app_cursor = self.parser.lock().is_ok_and(|p| p.screen().application_cursor());
                if let Some(bytes) = key_bytes(*key, *modifiers, app_cursor) {
                    self.type_bytes(&bytes);
                }
            }
            // egui reports Ctrl+C/X/V as clipboard events. With Shift they
            // copy and paste; without it they belong to the shell.
            Event::Copy if ctrl && !held.shift => self.type_bytes(&[3]),
            Event::Cut if ctrl && !held.shift => self.type_bytes(&[24]),
            Event::Paste(_) if ctrl && !held.shift => self.type_bytes(&[22]),
            Event::Copy => {
                if let Some(text) = self.selected_text() {
                    ctx.copy_text(text);
                }
            }
            Event::Paste(s) => self.paste(s),
            _ => {}
        }
    }

    /// Draw into the rest of `ui`. Returns true if it was clicked.
    pub fn show(&mut self, ui: &mut egui::Ui, font: &FontId, fg: Color32, bg: Color32, focused: bool) -> bool {
        let (cw, lh) = ui.fonts(|f| (f.glyph_width(font, 'm'), f.row_height(font)));
        let (area, response) = ui.allocate_exact_size(ui.available_size(), egui::Sense::click_and_drag());
        let origin = area.min + vec2(cw / 2.0, 2.0);
        let rows = (((area.height() - 2.0) / lh) as u16).max(2);
        let cols = (((area.width() - cw) / cw) as u16).max(2);
        if self.size != (rows, cols) {
            self.size = (rows, cols);
            self.selection = None;
            let _ = self.master.resize(pty_size(rows, cols));
            if let Ok(mut p) = self.parser.lock() {
                p.screen_mut().set_size(rows, cols);
            }
        }

        let cell_at = |p: egui::Pos2| {
            let row = ((p.y - origin.y) / lh).max(0.0) as u16;
            let col = ((p.x - origin.x) / cw).max(0.0) as u16;
            (row.min(rows - 1), col.min(cols - 1))
        };
        if response.clicked() {
            self.selection = None;
        }
        if response.dragged() {
            let start = ui.input(|i| i.pointer.press_origin());
            if let (Some(a), Some(b)) = (start, response.interact_pointer_pos()) {
                self.selection = Some((cell_at(a), cell_at(b)));
            }
        }

        let Ok(mut parser) = self.parser.lock() else { return false };
        if response.hovered() {
            self.wheel += ui.input(|i| i.smooth_scroll_delta.y) / lh;
            let steps = self.wheel.trunc();
            if steps != 0.0 {
                self.wheel -= steps;
                let now = parser.screen().scrollback() as isize;
                parser.screen_mut().set_scrollback((now + steps as isize).max(0) as usize);
                self.selection = None;
            }
        }

        let painter = ui.painter_at(area);
        let screen = parser.screen();
        let selected = self.selection.map(|(a, b)| (a.min(b), a.max(b)));
        for row in 0..rows {
            let mut job = LayoutJob::default();
            for col in 0..cols {
                let Some(cell) = screen.cell(row, col) else { continue };
                if cell.is_wide_continuation() {
                    continue;
                }
                let mut front = color(cell.fgcolor(), fg);
                let mut back = color(cell.bgcolor(), bg);
                if cell.inverse() {
                    std::mem::swap(&mut front, &mut back);
                }
                if selected.is_some_and(|(a, b)| (row, col) >= a && (row, col) <= b) {
                    back = crate::colour::mix(bg, fg, 0.25);
                }
                // Programs may pick colours that vanish on this background.
                front = crate::colour::ensure_visible(front, back, 3.0);
                let mut format = TextFormat::simple(font.clone(), front);
                if back != bg {
                    format.background = back;
                }
                let text = if cell.contents().is_empty() { " " } else { cell.contents() };
                job.append(text, 0.0, format);
            }
            let galley = ui.fonts(|f| f.layout_job(job));
            painter.galley(origin + vec2(0.0, row as f32 * lh), galley, fg);
        }
        if !screen.hide_cursor() && screen.scrollback() == 0 {
            let (r, c) = screen.cursor_position();
            let p = origin + vec2(c as f32 * cw, r as f32 * lh);
            let shade = if focused { 0.6 } else { 0.2 };
            painter.rect_filled(Rect::from_min_size(p, vec2(cw, lh)), 0.0, fg.gamma_multiply(shade));
        }
        // A bright top edge shows that keys go to the terminal.
        let edge = if focused { Color32::from_rgb(0xff, 0xcc, 0x00) } else { Color32::from_gray(70) };
        painter.line_segment([area.left_top(), pos2(area.right(), area.top())], (2.0_f32, edge));
        response.clicked() || response.drag_started()
    }
}

impl Drop for Terminal {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_become_terminal_bytes() {
        let bytes = |k, m| key_bytes(k, m, false).unwrap();
        assert_eq!(bytes(Key::C, Modifiers::CTRL), [3]);
        assert_eq!(bytes(Key::F, Modifiers::ALT), [27, b'f']);
        assert_eq!(bytes(Key::ArrowUp, Modifiers::NONE), b"\x1b[A");
        assert_eq!(key_bytes(Key::ArrowUp, Modifiers::NONE, true).unwrap(), b"\x1bOA");
        assert!(key_bytes(Key::A, Modifiers::NONE, false).is_none());
    }
}
