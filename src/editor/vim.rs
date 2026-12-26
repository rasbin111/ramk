//! Vim modes, motions, operators and ":" commands.
use super::{Ask, Editor};
use crate::explorer::Act;
use crate::picker::Kind as Picking;
use crate::{
    buffer::{Buffer, Cursor},
    config,
};
use eframe::egui::{self, Event, Key, Modifiers};
use std::path::PathBuf;

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Mode {
    Normal,
    Insert,
    Visual,
    VisualLine,
}

impl Mode {
    pub fn is_visual(self) -> bool {
        matches!(self, Mode::Visual | Mode::VisualLine)
    }
    pub fn name(self) -> &'static str {
        match self {
            Mode::Normal => "NORMAL",
            Mode::Insert => "INSERT",
            Mode::Visual => "VISUAL",
            Mode::VisualLine => "V-LINE",
        }
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Exclusive,
    Inclusive,
    Line,
}

/// Name of a key press, e.g. "C-r" or "C-Down".
fn chord(key: Key, m: Modifiers) -> String {
    let name = key.name();
    let name = if name.len() == 1 { name.to_lowercase() } else { name.to_string() };
    let ctrl = if m.ctrl { "C-" } else { "" };
    let alt = if m.alt { "M-" } else { "" };
    let shift = if m.shift { "S-" } else { "" };
    // The Command key on macOS, written D- (for "Super").
    let cmd = if m.mac_cmd { "D-" } else { "" };
    format!("{cmd}{ctrl}{alt}{shift}{name}")
}

/// 0 = blank, 1 = word, 2 = punctuation.
fn class(c: char) -> u8 {
    if c.is_whitespace() {
        0
    } else if Buffer::is_word(c) {
        1
    } else {
        2
    }
}

fn first_non_blank(b: &Buffer, line: usize) -> usize {
    let start = b.text.line_to_char(line);
    start
        + b.text
            .line(line)
            .chars()
            .take_while(|c| *c == ' ' || *c == '\t')
            .count()
}

fn next_word(b: &Buffer, mut p: usize) -> usize {
    let n = b.text.len_chars();
    let at = |p| class(b.text.char(p));
    if p < n {
        let k = at(p);
        while k != 0 && p < n && at(p) == k {
            p += 1;
        }
    }
    while p < n && at(p) == 0 {
        p += 1;
    }
    p
}

fn previous_word(b: &Buffer, mut p: usize) -> usize {
    let at = |p| class(b.text.char(p));
    while p > 0 && at(p - 1) == 0 {
        p -= 1;
    }
    if p > 0 {
        let k = at(p - 1);
        while p > 0 && at(p - 1) == k {
            p -= 1;
        }
    }
    p
}

/// The end (exclusive) of the word at or after `p`, for deleting forwards.
fn word_after(b: &Buffer, mut p: usize) -> usize {
    let n = b.text.len_chars();
    while p < n && class(b.text.char(p)) == 0 {
        p += 1;
    }
    if p < n {
        let kind = class(b.text.char(p));
        while p < n && class(b.text.char(p)) == kind {
            p += 1;
        }
    }
    p
}

fn word_end(b: &Buffer, mut p: usize) -> usize {
    let n = b.text.len_chars();
    let at = |p| class(b.text.char(p));
    p += 1;
    while p < n && at(p) == 0 {
        p += 1;
    }
    if p >= n {
        return n.saturating_sub(1);
    }
    while p + 1 < n && at(p + 1) == at(p) {
        p += 1;
    }
    p
}

/// Where a motion from `c` ends up. `count` is None if none was typed.
fn motion(b: &Buffer, c: &Cursor, keys: &[char], count: Option<usize>) -> Option<(usize, Kind)> {
    let n = count.unwrap_or(1);
    let (line, col) = b.line_col(c.pos);
    let start = b.text.line_to_char(line);
    let end = start + b.line_len(line);
    let down = |l: usize| l.min(b.last_line());
    let vertical = |l: usize| (b.pos_at(l, c.goal.unwrap_or(col)), Kind::Line);
    Some(match keys {
        ['h'] => (c.pos.saturating_sub(n).max(start), Kind::Exclusive),
        ['l'] => ((c.pos + n).min(end), Kind::Exclusive),
        ['j'] => vertical(b.step_visible(line, n as isize)),
        ['k'] => vertical(b.step_visible(line, -(n as isize))),
        ['%'] => {
            let from = (c.pos..end).find(|&i| Buffer::is_bracket(b.text.char(i)))?;
            (b.matching_bracket(from)?, Kind::Inclusive)
        }
        ['w'] => ((0..n).fold(c.pos, |p, _| next_word(b, p)), Kind::Exclusive),
        ['b'] => ((0..n).fold(c.pos, |p, _| previous_word(b, p)), Kind::Exclusive),
        ['e'] => ((0..n).fold(c.pos, |p, _| word_end(b, p)), Kind::Inclusive),
        ['0'] => (start, Kind::Exclusive),
        ['^'] => (first_non_blank(b, line), Kind::Exclusive),
        ['$'] => {
            let l = down(line + n - 1);
            let e = b.text.line_to_char(l) + b.line_len(l);
            (e.saturating_sub(1).max(b.text.line_to_char(l)), Kind::Inclusive)
        }
        ['g', 'g'] => (first_non_blank(b, down(n - 1)), Kind::Line),
        ['G'] => (first_non_blank(b, count.map_or(b.last_line(), |n| down(n - 1))), Kind::Line),
        [op @ ('f' | 't' | 'F' | 'T'), target] => {
            let forward = op.is_lowercase();
            let mut p = c.pos;
            for _ in 0..n {
                p = if forward {
                    (p + 1..end).find(|&i| b.text.char(i) == *target)?
                } else {
                    (start..p).rev().find(|&i| b.text.char(i) == *target)?
                };
            }
            match op {
                'f' => (p, Kind::Inclusive),
                't' => (p - 1, Kind::Inclusive),
                'F' => (p, Kind::Exclusive),
                _ => (p + 1, Kind::Exclusive),
            }
        }
        _ => return None,
    })
}

/// Text objects such as iw, a" and i(. Returns a half-open range.
fn object(b: &Buffer, pos: usize, around: bool, what: char) -> Option<(usize, usize)> {
    let (line, col) = b.line_col(pos);
    let start = b.text.line_to_char(line);
    let chars: Vec<char> = b.text.line(line).chars().take(b.line_len(line)).collect();
    if what == 'w' {
        let k = class(*chars.get(col)?);
        let mut a = col;
        let mut z = col + 1;
        while a > 0 && class(chars[a - 1]) == k {
            a -= 1;
        }
        while z < chars.len() && class(chars[z]) == k {
            z += 1;
        }
        while around && z < chars.len() && chars[z].is_whitespace() {
            z += 1;
        }
        return Some((start + a, start + z));
    }
    let (a, z) = match what {
        '"' | '\'' | '`' => {
            let marks: Vec<usize> = (0..chars.len()).filter(|&i| chars[i] == what).collect();
            let pair = marks.chunks_exact(2).find(|p| col <= p[1])?;
            (start + pair[0], start + pair[1])
        }
        _ => {
            let (open, close) = match what {
                '(' | ')' | 'b' => ('(', ')'),
                '{' | '}' | 'B' => ('{', '}'),
                '[' | ']' => ('[', ']'),
                _ => return None,
            };
            // Brackets may span lines: search outwards, counting nesting.
            let mut depth = 0;
            let a = (0..=pos.min(b.text.len_chars().checked_sub(1)?)).rev().find(|&i| {
                let c = b.text.char(i);
                if c == close && i != pos {
                    depth += 1;
                } else if c == open {
                    if depth == 0 {
                        return true;
                    }
                    depth -= 1;
                }
                false
            })?;
            let mut depth = 0;
            let z = (a + 1..b.text.len_chars()).find(|&i| {
                let c = b.text.char(i);
                if c == open {
                    depth += 1;
                } else if c == close {
                    if depth == 0 {
                        return true;
                    }
                    depth -= 1;
                }
                false
            })?;
            (a, z)
        }
    };
    Some(if around { (a, z + 1) } else { (a + 1, z) })
}

/// Range covering whole lines. Removing the last line also takes the newline
/// before it, so no empty line is left behind.
fn line_range(b: &Buffer, first: usize, last: usize) -> (usize, usize) {
    let mut start = b.text.line_to_char(first);
    let end = b.text.line_to_char(last + 1);
    let n = b.text.len_chars();
    if end == n && start > 0 && b.text.char(n - 1) != '\n' {
        start -= 1;
    }
    (start, end)
}

fn lines_of(b: &Buffer, a: usize, z: usize) -> (usize, usize) {
    let last = z.saturating_sub(1).max(a);
    (b.text.char_to_line(a), b.text.char_to_line(last.min(b.text.len_chars())))
}

impl Editor {
    pub(super) fn set_mode(&mut self, mode: Mode) {
        if self.buffers.is_empty() {
            return;
        }
        let old = self.mode;
        self.mode = mode;
        self.pending.clear();
        self.completions.clear();
        let buf = &mut self.buffers[self.current];
        buf.linewise = mode == Mode::VisualLine;
        if old == Mode::Insert && mode != Mode::Insert {
            // A line holding only an indent, with the cursor at its end (as left by
            // "o" or Enter), goes back to empty instead of keeping stray spaces.
            let ranges: Vec<(usize, usize)> = buf
                .cursors
                .iter()
                .map(|c| {
                    let (line, col) = buf.line_col(c.pos);
                    let start = buf.text.line_to_char(line);
                    let blank = col > 0 && col == buf.line_len(line) && buf.text.slice(start..c.pos).chars().all(|ch| ch == ' ' || ch == '\t');
                    if blank { (start, c.pos) } else { (c.pos, c.pos) }
                })
                .collect();
            if ranges.iter().any(|(a, z)| a != z) {
                buf.edit(|_, i, _| (ranges[i].0, ranges[i].1, String::new()));
            }
            buf.end_group();
            // Vim steps back one column when leaving insert mode.
            for i in 0..buf.cursors.len() {
                let p = buf.cursors[i].pos;
                if buf.line_col(p).1 > 0 {
                    buf.cursors[i].pos = p - 1;
                }
            }
        }
        if mode.is_visual() {
            buf.cursors.iter_mut().for_each(|c| c.mark = c.mark.or(Some(c.pos)));
        } else {
            buf.cursors.iter_mut().for_each(|c| c.mark = None);
        }
        buf.normalize();
    }

    /// Outside insert mode the cursor sits on a character, not after it.
    pub(super) fn tidy(&mut self) {
        if self.mode == Mode::Insert {
            return;
        }
        let buf = &mut self.buffers[self.current];
        let n = buf.text.len_chars();
        for i in 0..buf.cursors.len() {
            let (line, col) = buf.line_col(buf.cursors[i].pos.min(n));
            let line = line.min(buf.last_line());
            // A jump into a closed fold opens it.
            if !buf.folds.is_empty() {
                buf.reveal(line);
            }
            buf.cursors[i].pos = buf.pos_at(line, col.min(buf.line_len(line).saturating_sub(1)));
        }
        buf.normalize();
    }

    fn insert_mode(&mut self, to: impl Fn(&Buffer, usize) -> usize) {
        let buf = self.buf();
        for i in 0..buf.cursors.len() {
            let p = to(buf, buf.cursors[i].pos);
            buf.cursors[i] = Cursor::at(p);
        }
        buf.begin_group();
        self.set_mode(Mode::Insert);
    }

    /// The o and O commands.
    fn open_line(&mut self, below: bool) {
        let buf = self.buf();
        buf.begin_group();
        buf.edit(|t, _, c| {
            let line = t.char_to_line(c.pos);
            let indent: String = t.line(line).chars().take_while(|c| *c == ' ' || *c == '\t').collect();
            let start = t.line_to_char(line);
            if below {
                let len = t.line(line).chars().take_while(|c| *c != '\n' && *c != '\r').count();
                (start + len, start + len, format!("\n{indent}"))
            } else {
                (start, start, format!("{indent}\n"))
            }
        });
        if !below {
            for c in &mut buf.cursors {
                c.pos -= 1;
            }
        }
        self.set_mode(Mode::Insert);
    }

    /// Apply d, c or y to one range per cursor.
    fn operate(&mut self, ctx: &egui::Context, op: char, mut ranges: Vec<(usize, usize)>, linewise: bool) {
        let buf = &mut self.buffers[self.current];
        let n = buf.text.len_chars();
        let mut text: Vec<String> = ranges.iter().map(|&(a, z)| buf.text.slice(a.min(n)..z.min(n)).to_string()).collect();
        if linewise {
            for t in &mut text {
                // The last line of a file has no newline of its own.
                if !t.ends_with('\n') {
                    *t = format!("{}\n", t.strip_prefix('\n').unwrap_or(t));
                }
            }
        }
        self.register = (text, linewise);
        ctx.copy_text(self.register_text());
        let buf = &mut self.buffers[self.current];
        if op == 'y' {
            // Yanking leaves the cursor at the start of the text.
            for (c, r) in buf.cursors.iter_mut().zip(&ranges) {
                if !linewise || c.mark.is_some() {
                    c.pos = r.0;
                }
            }
        } else {
            // Two cursors on one line share a range: keep one of each.
            ranges.dedup_by_key(|r| r.0);
            buf.cursors = ranges.iter().map(|r| Cursor::at(r.0)).collect();
        }
        self.set_mode(Mode::Normal);
        let buf = &mut self.buffers[self.current];
        match op {
            'd' => {
                buf.edit(|_, i, _| (ranges[i].0, ranges[i].1, String::new()));
                if linewise {
                    for i in 0..buf.cursors.len() {
                        let line = buf.line_col(buf.cursors[i].pos).0.min(buf.last_line());
                        buf.cursors[i] = Cursor::at(first_non_blank(buf, line));
                    }
                }
            }
            'c' => {
                buf.begin_group();
                let changes: Vec<_> = ranges
                    .iter()
                    .map(|&(a, z)| {
                        if !linewise {
                            return (a, z);
                        }
                        // Keep the indentation and the final newline.
                        let (first, last) = lines_of(buf, a, z);
                        let from = first_non_blank(buf, first);
                        (from, buf.text.line_to_char(last) + buf.line_len(last))
                    })
                    .collect();
                for (c, r) in buf.cursors.iter_mut().zip(&changes) {
                    c.pos = r.0;
                }
                buf.edit(|_, i, _| (changes[i].0, changes[i].1, String::new()));
                self.set_mode(Mode::Insert);
            }
            _ => {}
        }
    }

    fn put(&mut self, after: bool, count: usize) {
        let (ring, linewise) = self.register.clone();
        if ring.is_empty() {
            return;
        }
        let visual = self.mode.is_visual();
        let buf = &mut self.buffers[self.current];
        let n = buf.cursors.len();
        let texts: Vec<String> = (0..n)
            .map(|i| if ring.len() == n { ring[i].repeat(count) } else { ring.concat().repeat(count) })
            .collect();
        let selected: Vec<_> = buf.cursors.iter().map(|c| buf.selection(c)).collect();
        let mut inserted = vec![(0, false); n]; // length, starts with an added newline
        buf.edit(|t, i, c| {
            let line = t.char_to_line(c.pos);
            let mut s = texts[i].clone();
            let (a, z) = if visual {
                selected[i]
            } else if linewise {
                let next = line + usize::from(after);
                let at = if next < t.len_lines() {
                    t.line_to_char(next)
                } else {
                    s = format!("\n{}", s.trim_end_matches('\n'));
                    t.len_chars()
                };
                (at, at)
            } else {
                let empty = matches!(t.get_char(c.pos), None | Some('\n'));
                let at = c.pos + usize::from(after && !empty);
                (at, at)
            };
            inserted[i] = (s.chars().count(), s.starts_with('\n'));
            (a, z, s)
        });
        for (c, (len, newline)) in buf.cursors.iter_mut().zip(inserted) {
            c.pos = if linewise {
                c.pos.saturating_sub(len) + usize::from(newline)
            } else {
                c.pos.saturating_sub(1)
            };
        }
        self.set_mode(Mode::Normal);
    }

    fn search_next(&mut self, forward: bool) {
        let needle = self.search.clone();
        let visual = self.mode.is_visual();
        let buf = self.buf();
        let Some(c) = buf.cursors.last().copied() else { return };
        let found = if forward { buf.find(&needle, c.pos + 1) } else { buf.rfind(&needle, c.pos) };
        match found {
            Some(at) => buf.cursors = vec![Cursor { pos: at, mark: c.mark.filter(|_| visual), goal: None }],
            None => self.message = format!("Not found: {needle}"),
        }
    }

    /// Run the keys typed so far in normal or visual mode, if complete.
    fn command_key(&mut self, ctx: &egui::Context, key: char) {
        self.pending.push(key);
        let keys: Vec<char> = self.pending.chars().collect();
        let digits = |k: &[char]| {
            let len = if k.first() == Some(&'0') { 0 } else { k.iter().take_while(|c| c.is_ascii_digit()).count() };
            let n: Option<usize> = k[..len].iter().collect::<String>().parse().ok();
            (n.map(|n| n.min(10_000)), len)
        };
        let (count, len) = digits(&keys);
        let mut rest = &keys[len..];
        let Some(&first) = rest.first() else { return };
        let visual = self.mode.is_visual();

        // Operators: d, c, y.
        if matches!(first, 'd' | 'c' | 'y') && !visual {
            let (second, len) = digits(&rest[1..]);
            rest = &rest[1 + len..];
            let count = match (count, second) {
                (None, None) => None,
                (a, b) => Some(a.unwrap_or(1).saturating_mul(b.unwrap_or(1)).min(10_000)),
            };
            match rest {
                [] | ['g'] | ['i' | 'a' | 'f' | 't' | 'F' | 'T'] => return,
                _ => {}
            }
            self.pending.clear();
            let buf = &self.buffers[self.current];
            let mut linewise = false;
            let ranges: Option<Vec<_>> = buf
                .cursors
                .iter()
                .map(|c| {
                    if rest == [first] {
                        linewise = true;
                        let line = buf.line_col(c.pos).0;
                        let last = (line + count.unwrap_or(1) - 1).min(buf.last_line());
                        // A closed fold counts as one line.
                        let last = match buf.fold_end(line).filter(|_| buf.folds.contains(&line)) {
                            Some(end) => last.max(end),
                            None => last,
                        };
                        return Some(line_range(buf, line, last));
                    }
                    if let [kind @ ('i' | 'a'), what] = rest {
                        return object(buf, c.pos, *kind == 'a', *what);
                    }
                    // As in Vim, cw on a word behaves like ce.
                    let on_word = buf.text.get_char(c.pos).is_some_and(|ch| class(ch) != 0);
                    let keys: &[char] = if first == 'c' && rest == ['w'] && on_word { &['e'] } else { rest };
                    let (to, kind) = motion(buf, c, keys, count)?;
                    let (a, mut z) = (c.pos.min(to), c.pos.max(to));
                    match kind {
                        Kind::Line => {
                            linewise = true;
                            let (l1, l2) = (buf.text.char_to_line(a), buf.text.char_to_line(z));
                            return Some(line_range(buf, l1, l2));
                        }
                        Kind::Inclusive => z += 1,
                        Kind::Exclusive => {
                            // dw on the last word of a line stops at the line end.
                            let line = buf.line_col(c.pos).0;
                            let end = buf.text.line_to_char(line) + buf.line_len(line);
                            if rest == ['w'] && z > end && c.pos < end {
                                z = end;
                            }
                        }
                    }
                    Some((a, z.min(buf.text.len_chars())))
                })
                .collect();
            if let Some(ranges) = ranges {
                self.operate(ctx, first, ranges, linewise);
            }
            return;
        }
        if let ['g', key @ ('d' | 't' | 'T')] = rest {
            let command = match key {
                'd' => "definition",
                't' => "bn",
                _ => "bp",
            };
            self.pending.clear();
            return self.run(command, ctx);
        }
        if matches!(rest, ['g'] | ['z'] | [']'] | ['['] | ['f' | 't' | 'F' | 'T' | 'r']) || (visual && matches!(rest, ['i' | 'a'])) {
            return;
        }
        self.pending.clear();
        let n = count.unwrap_or(1);

        // Motions move every cursor. In visual mode they stretch the selection.
        let buf = &mut self.buffers[self.current];
        let moves: Option<Vec<_>> = buf.cursors.iter().map(|c| motion(buf, c, rest, count)).collect();
        if let Some(moves) = moves {
            for (i, (to, _)) in moves.into_iter().enumerate() {
                let col = buf.line_col(buf.cursors[i].pos).1;
                let goal = matches!(rest, ['j' | 'k']).then(|| buf.cursors[i].goal.unwrap_or(col));
                buf.cursors[i].goal = goal;
                buf.cursors[i].pos = to;
            }
            buf.normalize();
            return;
        }

        if visual {
            let ranges: Vec<_> = buf.cursors.iter().map(|c| buf.selection(c)).collect();
            let linewise = buf.linewise;
            match rest {
                ['d' | 'x'] => self.operate(ctx, 'd', ranges, linewise),
                ['c' | 's'] => self.operate(ctx, 'c', ranges, linewise),
                ['y'] => self.operate(ctx, 'y', ranges, linewise),
                ['I' | 'A'] => {
                    // One cursor per selected line, like Vim's block insert.
                    let start = rest == ['I'];
                    let linewise = buf.linewise;
                    let mut cursors = vec![];
                    for c in buf.cursors.clone() {
                        let (a, z) = buf.selection(&c);
                        let (first, last) = lines_of(buf, a, z);
                        let col = if start { buf.line_col(a).1 } else { buf.line_col(z.saturating_sub(1)).1 + 1 };
                        for l in first..=last {
                            let at = match (linewise, start) {
                                (true, true) => buf.pos_at(l, 0),
                                (true, false) => buf.pos_at(l, usize::MAX),
                                _ => buf.pos_at(l, col),
                            };
                            cursors.push(Cursor::at(at));
                        }
                    }
                    buf.cursors = cursors;
                    buf.normalize();
                    buf.begin_group();
                    self.set_mode(Mode::Insert);
                }
                ['p' | 'P'] => self.put(true, n),
                ['v'] if self.mode == Mode::Visual => self.set_mode(Mode::Normal),
                ['V'] if self.mode == Mode::VisualLine => self.set_mode(Mode::Normal),
                ['v'] => self.set_mode(Mode::Visual),
                ['V'] => self.set_mode(Mode::VisualLine),
                ['o'] => {
                    for c in &mut buf.cursors {
                        if let Some(mark) = c.mark {
                            c.mark = Some(std::mem::replace(&mut c.pos, mark));
                        }
                    }
                }
                [kind @ ('i' | 'a'), what] => {
                    for i in 0..buf.cursors.len() {
                        if let Some((a, z)) = object(buf, buf.cursors[i].pos, *kind == 'a', *what) {
                            if z > a {
                                buf.cursors[i] = Cursor { pos: z - 1, mark: Some(a), goal: None };
                            }
                        }
                    }
                }
                _ => self.message = "Unknown command".into(),
            }
            return;
        }

        // Ranges used by the short forms x, D and C.
        let to_end = |b: &Buffer, p: usize| {
            let line = b.line_col(p).0;
            b.text.line_to_char(line) + b.line_len(line)
        };
        let chars: Vec<_> = buf.cursors.iter().map(|c| (c.pos, (c.pos + n).min(to_end(buf, c.pos)))).collect();
        let backs: Vec<_> = buf
            .cursors
            .iter()
            .map(|c| (c.pos.saturating_sub(n).max(buf.text.line_to_char(buf.line_col(c.pos).0)), c.pos))
            .collect();
        let tails: Vec<_> = buf.cursors.iter().map(|c| (c.pos, to_end(buf, c.pos))).collect();
        match rest {
            ['i'] => self.insert_mode(|_, p| p),
            ['a'] => self.insert_mode(move |b, p| (p + 1).min(to_end(b, p))),
            ['I'] => self.insert_mode(|b, p| first_non_blank(b, b.line_col(p).0)),
            ['A'] => self.insert_mode(to_end),
            ['o'] => self.open_line(true),
            ['O'] => self.open_line(false),
            ['x'] => self.operate(ctx, 'd', chars, false),
            ['X'] => self.operate(ctx, 'd', backs, false),
            ['s'] => self.operate(ctx, 'c', chars, false),
            ['D'] => self.operate(ctx, 'd', tails, false),
            ['C'] => self.operate(ctx, 'c', tails, false),
            ['r', with] => {
                buf.edit(|_, i, _| {
                    let (a, z) = chars[i];
                    (a, z, with.to_string().repeat(z - a))
                });
                buf.cursors.iter_mut().for_each(|c| c.pos = c.pos.saturating_sub(1));
            }
            [']', 'd'] => self.jump_diagnostic(true, false),
            ['[', 'd'] => self.jump_diagnostic(false, false),
            [']', 'e'] => self.jump_diagnostic(true, true),
            ['[', 'e'] => self.jump_diagnostic(false, true),
            ['z', 'c'] => buf.fold_cursors(false),
            ['z', 'a'] => buf.fold_cursors(true),
            ['z', 'o'] => buf.open_folds_at_cursors(),
            ['z', 'R'] => buf.folds.clear(),
            ['z', 'M'] => buf.close_all_folds(),
            ['p'] => self.put(true, n),
            ['P'] => self.put(false, n),
            ['u'] => self.run("undo", ctx),
            ['v'] => self.set_mode(Mode::Visual),
            ['V'] => self.set_mode(Mode::VisualLine),
            ['/'] => self.prompt = Some((Ask::Search, String::new())),
            [':'] => self.prompt = Some((Ask::Command, String::new())),
            ['n'] => self.search_next(true),
            ['N'] => self.search_next(false),
            ['*'] => {
                let Some(c) = buf.cursors.last() else { return };
                if let Some((a, z)) = object(buf, c.pos, false, 'w') {
                    self.search = buf.text.slice(a..z).to_string();
                    self.search_next(true);
                }
            }
            _ => self.message = "Unknown command".into(),
        }
    }

    /// One typed character in normal or visual mode, after user mappings.
    fn normal_key(&mut self, ctx: &egui::Context, key: char) {
        self.message.clear();
        // Do not remap the argument of commands such as f or r.
        if self.pending.chars().all(|c| c.is_ascii_digit() || "dcy".contains(c)) {
            self.mapping.push(key);
            if let Some(to) = self.config.normal.get(&self.mapping).cloned() {
                self.mapping.clear();
                match to.strip_prefix(':') {
                    Some(command) => self.run(command, ctx),
                    None => to.chars().for_each(|c| self.command_key(ctx, c)),
                }
            } else if !self.config.normal.keys().any(|k| k.starts_with(&self.mapping)) {
                for c in std::mem::take(&mut self.mapping).chars() {
                    self.command_key(ctx, c);
                }
            }
        } else {
            self.command_key(ctx, key);
        }
        self.tidy();
    }

    /// ":" commands, also used by Ctrl shortcuts.
    pub(super) fn run(&mut self, command: &str, ctx: &egui::Context) {
        let (name, arg) = command.trim().split_once(' ').unwrap_or((command.trim(), ""));
        let arg = arg.trim();
        match name {
            "" => {}
            "w" | "wq" | "x" => {
                if !arg.is_empty() {
                    match std::path::absolute(arg) {
                        Ok(p) => {
                            self.buf().path = Some(p);
                            self.buf().synced = 0;
                        }
                        Err(e) => return self.message = e.to_string(),
                    }
                }
                match self.write_buffer(self.current) {
                    Ok(note) => {
                        self.message = note;
                        if name != "w" {
                            self.run("q", ctx);
                        }
                    }
                    Err(e) => self.message = e,
                }
            }
            "wa" => {
                for i in 0..self.buffers.len() {
                    if self.buffers[i].dirty {
                        if let Err(e) = self.write_buffer(i) {
                            return self.message = e;
                        }
                    }
                }
                self.message = "All written".into();
            }
            "format" => {
                self.message = match self.format_buffer(self.current) {
                    Ok(true) => "Formatted".into(),
                    Ok(false) => "Nothing changed (already formatted, or no formatter set)".into(),
                    Err(e) => format!("Format failed: {e}"),
                };
            }
            "settings" | "settings-project" => {
                let path = if name == "settings" { config::user_settings() } else { config::project_settings() };
                if !path.exists() {
                    if let Some(dir) = path.parent() {
                        let _ = std::fs::create_dir_all(dir);
                    }
                    let _ = std::fs::write(&path, "{}\n");
                }
                self.open(path);
            }
            "select-all-matches" => {
                if self.mode != Mode::Insert && self.mode != Mode::VisualLine {
                    if self.buf().select_all_matches() {
                        self.mode = Mode::Visual;
                    } else {
                        self.message = "Put the cursor on a word first".into();
                    }
                }
            }
            "q" | "q!" | "qa" | "qa!" => {
                if !name.ends_with('!') && self.buffers.iter().any(|b| b.dirty) {
                    self.message = "Unsaved changes (:wa to save, :q! to discard)".into();
                } else {
                    self.quitting = true;
                    ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                }
            }
            "e" if !arg.is_empty() => {
                let path = match (arg.strip_prefix("~/"), dirs::home_dir()) {
                    (Some(rest), Some(home)) => home.join(rest),
                    _ => PathBuf::from(arg),
                };
                self.open(path);
            }
            "bn" | "bp" | "tabn" | "tabnext" | "tabp" | "tabprevious" => {
                let next = matches!(name, "bn" | "tabn" | "tabnext");
                let step = if next { 1 } else { self.buffers.len() - 1 };
                self.set_mode(Mode::Normal);
                self.current = (self.current + step) % self.buffers.len();
                self.follow = true;
            }
            "tabnew" | "tabe" | "tabedit" => {
                if arg.is_empty() {
                    self.new_tab();
                } else {
                    self.run(&format!("e {arg}"), ctx);
                }
            }
            "bd" | "bd!" | "tabclose" | "tabc" | "tabclose!" => {
                if !name.ends_with('!') && self.buf().dirty {
                    return self.message = "Unsaved changes (:bd! to discard)".into();
                }
                self.set_mode(Mode::Normal);
                if let (Some(path), Some(lsp)) = (self.buf().path.clone(), self.server()) {
                    lsp.close(&path);
                }
                self.buffers.remove(self.current);
                if self.buffers.is_empty() {
                    self.buffers.push(Buffer::new("", None));
                }
                self.current = self.current.min(self.buffers.len() - 1);
                self.follow = true;
            }
            "definition" => self.goto_definition(ctx),
            "open" | "browse" if arg.is_empty() => self.show_picker(Picking::OpenFile),
            "open" => self.run(&format!("e {arg}"), ctx),
            "folder" | "openfolder" if arg.is_empty() => self.show_picker(Picking::OpenFolder),
            "folder" | "openfolder" => self.open_folder(crate::picker::expand(arg)),
            "saveas" => self.show_picker(Picking::SaveAs),
            "recent" => self.show_picker(Picking::Recent),
            "clear-recent" => {
                self.recent.clear();
                self.message = "Recent list cleared".into();
            }
            "jump-back" => self.jump_back(),
            "undo" => {
                if !self.buf().undo() {
                    self.message = "Already at oldest change".into();
                }
            }
            "redo" => {
                if !self.buf().redo() {
                    self.message = "Already at newest change".into();
                }
            }
            "half-page-down" | "half-page-up" | "page-down" | "page-up" => {
                let size = if name.starts_with("half") { self.page / 2 } else { self.page }.max(1);
                let key = if name.ends_with("down") { 'j' } else { 'k' };
                if self.mode != Mode::Insert {
                    for c in size.to_string().chars().chain([key]) {
                        self.command_key(ctx, c);
                    }
                }
            }
            "add-cursor-next-match" => {
                if self.mode == Mode::VisualLine {
                    return;
                }
                if self.buf().add_next_match() {
                    self.mode = Mode::Visual;
                } else {
                    self.message = "No more matches".into();
                }
            }
            "add-cursor-below" => self.add_cursor(1),
            "add-cursor-above" => self.add_cursor(-1),
            "complete" => {
                if self.mode == Mode::Insert {
                    let words = if self.config.word_completion { self.local_completions(0) } else { vec![] };
                    if self.server().is_some() {
                        self.request_completion(ctx);
                    }
                    self.completions = words;
                    self.selected = 0;
                    self.navigated = false;
                }
            }
            "toggle-explorer" | "Ex" | "explorer" if arg.is_empty() => self.toggle_explorer(),
            "explorer-focus" => self.focus_explorer(),
            "diagnostic" | "diag" => self.show_diagnostic_details(),
            "diagnostics" => self.list_diagnostics(),
            "next-diagnostic" => self.jump_diagnostic(true, false),
            "prev-diagnostic" => self.jump_diagnostic(false, false),
            "explorer" => {
                let dir = crate::picker::expand(arg);
                if dir.is_dir() {
                    self.explorer.set_root(dir);
                } else {
                    self.message = "Not a folder".into();
                }
            }
            "find" | "ff" => self.show_finder(arg),
            "newfile" | "touch" | "newfolder" | "mkdir" if !arg.is_empty() => {
                let folder = matches!(name, "newfolder" | "mkdir");
                let base = std::env::current_dir().unwrap_or_default();
                match crate::explorer::create(&base, arg, folder) {
                    Ok(path) => {
                        self.explorer.reveal(&path);
                        self.message = format!("Created {}", path.display());
                        if !folder && !arg.ends_with('/') {
                            self.open(path);
                        }
                    }
                    Err(e) => self.message = e,
                }
            }
            "newfile" => self.explorer_prompt(Act::NewFile),
            "newfolder" | "mkdir" => self.explorer_prompt(Act::NewFolder),
            "rename" => self.explorer_prompt(Act::Rename),
            "term" | "terminal" => self.toggle_terminal(ctx),
            "set" if arg == "rnu" => self.config.relative_numbers = true,
            "set" if arg == "nornu" => self.config.relative_numbers = false,
            _ => {
                if let Ok(line) = name.parse::<usize>() {
                    let buf = self.buf();
                    let line = line.saturating_sub(1).min(buf.last_line());
                    buf.cursors = vec![Cursor::at(first_non_blank(buf, line))];
                } else if command.starts_with("%s/") || command.starts_with("s/") {
                    self.substitute(command);
                } else {
                    self.message = self
                        .features
                        .command(command.trim())
                        .unwrap_or_else(|| format!("Unknown command: {command}"));
                }
            }
        }
    }

    pub(super) fn new_tab(&mut self) {
        self.set_mode(Mode::Normal);
        self.buffers.push(Buffer::new("", None));
        self.current = self.buffers.len() - 1;
        self.follow = true;
    }

    /// Close any tab while staying on the one in view.
    pub(super) fn close_tab(&mut self, i: usize, ctx: &egui::Context) {
        let (shown, count) = (self.current, self.buffers.len());
        self.set_mode(Mode::Normal);
        self.current = i;
        self.run("bd", ctx);
        // If it has unsaved changes it stays open and in view.
        if self.buffers.len() < count && i != shown {
            self.current = if i < shown { shown - 1 } else { shown };
        }
    }

    /// Format if a formatter is set, then save. Returns the status message.
    fn write_buffer(&mut self, i: usize) -> Result<String, String> {
        let mut note = "Written".to_string();
        if self.config.format_on_save {
            match self.format_buffer(i) {
                Ok(true) => note = "Formatted and written".into(),
                Ok(false) => {}
                Err(e) => note = format!("Written, not formatted: {e}"),
            }
        }
        self.buffers[i].save().map_err(|e| format!("Save failed: {e}"))?;
        Ok(note)
    }

    /// Run the formatter for this file type. Ok(true) means the text changed.
    fn format_buffer(&mut self, i: usize) -> Result<bool, String> {
        let buf = &mut self.buffers[i];
        let Some(path) = buf.path.clone() else { return Ok(false) };
        let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("");
        let Some(formatter) = self.config.format.get(ext).cloned() else { return Ok(false) };
        let old = buf.text.to_string();
        let new = crate::format::run(&formatter, &path, &old)?;
        if new == old {
            return Ok(false);
        }
        let (line, col) = buf.cursors.last().map_or((0, 0), |c| buf.line_col(c.pos));
        buf.cursors = vec![Cursor::at(0)];
        buf.edit(|t, _, _| (0, t.len_chars(), new.clone()));
        buf.cursors = vec![Cursor::at(buf.pos_at(line, col))];
        Ok(true)
    }

    /// :s/old/new/g and :%s/old/new/g with plain text, not patterns.
    fn substitute(&mut self, command: &str) {
        let parts: Vec<&str> = command.split('/').collect();
        let (Some(&old), Some(&new)) = (parts.get(1), parts.get(2)) else { return };
        if old.is_empty() {
            return;
        }
        let global = parts.get(3).is_some_and(|f| f.contains('g'));
        let buf = self.buf();
        let current = buf.cursors.last().map_or(0, |c| buf.line_col(c.pos).0);
        let (first, last) = if command.starts_with('%') { (0, buf.last_line()) } else { (current, current) };
        let (a, z) = (buf.text.line_to_char(first), buf.text.line_to_char(last + 1));
        let before = buf.text.slice(a..z).to_string();
        let limit = if global { usize::MAX } else { 1 };
        let after: String = before.split_inclusive('\n').map(|l| l.replacen(old, new, limit)).collect();
        if before == after {
            return self.message = format!("Not found: {old}");
        }
        buf.cursors = vec![Cursor::at(a)];
        buf.edit(|_, _, _| (a, z, after.clone()));
        buf.cursors = vec![Cursor::at(a)];
    }

    fn add_cursor(&mut self, delta: isize) {
        let buf = self.buf();
        let edge = if delta < 0 { buf.cursors.first() } else { buf.cursors.last() };
        let Some(c) = edge.copied() else { return };
        let (line, col) = buf.line_col(c.pos);
        let goal = c.goal.unwrap_or(col);
        let target = line.saturating_add_signed(delta);
        if target != line && target <= buf.last_line() {
            let pos = buf.pos_at(target, goal);
            buf.cursors.push(Cursor { pos, mark: c.mark.map(|_| pos), goal: Some(goal) });
            buf.normalize();
        }
    }

    fn prompt_key(&mut self, chord: &str, ctx: &egui::Context) {
        let Some((ask, mut input)) = self.prompt.take() else { return };
        match chord {
            "Escape" | "C-OpenBracket" => return,
            "Enter" if ask == Ask::Command => return self.run(&input, ctx),
            "Enter" => {
                if !input.is_empty() {
                    self.search = input;
                }
                return self.search_next(true);
            }
            "Backspace" => {
                if input.pop().is_none() {
                    return;
                }
            }
            _ => {}
        }
        self.prompt = Some((ask, input));
    }

    /// Keys that do not produce text: Ctrl shortcuts, Escape, arrows and so on.
    fn press(&mut self, chord: &str, ctx: &egui::Context) {
        self.follow = true;
        if self.prompt.is_some() {
            return self.prompt_key(chord, ctx);
        }
        let insert = self.mode == Mode::Insert;
        let count = self.matches().len();
        if insert && count > 0 {
            // What each key does comes from the "completion_keys" setting.
            match self.config.completion_keys.get(chord).map(String::as_str) {
                Some("next") => {
                    self.navigated = true;
                    return self.selected = (self.selected + 1) % count;
                }
                Some("previous") => {
                    self.navigated = true;
                    return self.selected = (self.selected + count - 1) % count;
                }
                // Enter only picks if "enter_accepts_completion" is on, or you moved in the list.
                Some("accept") if chord != "Enter" || self.navigated || self.config.enter_accepts_completion => {
                    return self.accept_completion();
                }
                _ => {}
            }
        }
        if matches!(chord, "Escape" | "C-OpenBracket") {
            if self.mode == Mode::Normal && self.pending.is_empty() {
                self.buf().cursors.truncate(1);
            }
            self.mapping.clear();
            return self.set_mode(Mode::Normal);
        }
        if insert {
            let tab = self.config.tab_width.max(1);
            match chord {
                "Enter" | "S-Enter" => self.buf().edit(|t, _, c| {
                    let indent: String = t
                        .line(t.char_to_line(c.pos))
                        .chars()
                        .take_while(|c| *c == ' ' || *c == '\t')
                        .collect();
                    (c.pos, c.pos, format!("\n{indent}"))
                }),
                "Tab" => self.buf().insert(&" ".repeat(tab)),
                "Backspace" | "C-h" => {
                    // In the indentation, Backspace goes back one level (as Tab goes forward one).
                    let buf = self.buf();
                    let ranges: Vec<(usize, usize)> = buf
                        .cursors
                        .iter()
                        .map(|c| {
                            let start = buf.text.line_to_char(buf.line_col(c.pos).0);
                            let col = c.pos - start;
                            let indent = col > 0 && buf.text.slice(start..c.pos).chars().all(|ch| ch == ' ');
                            let n = if indent { if col % tab == 0 { tab } else { col % tab } } else { 1 };
                            (c.pos.saturating_sub(n), c.pos)
                        })
                        .collect();
                    buf.edit(|_, i, _| (ranges[i].0, ranges[i].1, String::new()));
                }
                // Delete the word before the cursor (Ctrl+w, Option+Backspace) ...
                "C-w" | "M-Backspace" => {
                    let buf = self.buf();
                    let ranges: Vec<(usize, usize)> = buf
                        .cursors
                        .iter()
                        .map(|c| {
                            let start = buf.text.line_to_char(buf.line_col(c.pos).0);
                            if c.pos == start { (c.pos.saturating_sub(1), c.pos) } else { (previous_word(buf, c.pos).max(start), c.pos) }
                        })
                        .collect();
                    buf.edit(|_, i, _| (ranges[i].0, ranges[i].1, String::new()));
                }
                // ... or everything before it on the line (Ctrl+u, Command+Backspace).
                "C-u" | "D-Backspace" => {
                    let buf = self.buf();
                    let ranges: Vec<(usize, usize)> = buf
                        .cursors
                        .iter()
                        .map(|c| {
                            let start = buf.text.line_to_char(buf.line_col(c.pos).0);
                            if c.pos == start { (c.pos.saturating_sub(1), c.pos) } else { (start, c.pos) }
                        })
                        .collect();
                    buf.edit(|_, i, _| (ranges[i].0, ranges[i].1, String::new()));
                }
                "Delete" => self.buf().edit(|t, _, c| (c.pos, (c.pos + 1).min(t.len_chars()), String::new())),
                // The word after the cursor (Option+Delete).
                "M-Delete" => {
                    let buf = self.buf();
                    let ranges: Vec<(usize, usize)> = buf
                        .cursors
                        .iter()
                        .map(|c| {
                            let line = buf.line_col(c.pos).0;
                            let end = buf.text.line_to_char(line) + buf.line_len(line);
                            if c.pos >= end { (c.pos, (c.pos + 1).min(buf.text.len_chars())) } else { (c.pos, word_after(buf, c.pos).min(end)) }
                        })
                        .collect();
                    buf.edit(|_, i, _| (ranges[i].0, ranges[i].1, String::new()));
                }
                "Left" | "Right" | "Up" | "Down" | "Home" | "End" => {
                    let buf = self.buf();
                    for i in 0..buf.cursors.len() {
                        let p = buf.cursors[i].pos;
                        let (line, col) = buf.line_col(p);
                        let goal = buf.cursors[i].goal.unwrap_or(col);
                        buf.cursors[i].goal = None;
                        buf.cursors[i].pos = match chord {
                            "Left" => p.saturating_sub(1),
                            "Right" => (p + 1).min(buf.text.len_chars()),
                            "Up" | "Down" => {
                                buf.cursors[i].goal = Some(goal);
                                buf.pos_at(if chord == "Up" { line.saturating_sub(1) } else { line + 1 }, goal)
                            }
                            "Home" => buf.pos_at(line, 0),
                            _ => buf.pos_at(line, usize::MAX),
                        };
                    }
                    buf.normalize();
                }
                "C-n" => return self.request_completion(ctx),
                _ => return self.shortcut(chord, ctx),
            }
            // Keep the list only while deleting.
            if chord != "Backspace" {
                self.completions.clear();
            }
            return;
        }
        if chord == "Backspace" {
            // Like Vim, Backspace also steps back over the start of a line.
            let buf = self.buf();
            for i in 0..buf.cursors.len() {
                let (line, col) = buf.line_col(buf.cursors[i].pos);
                if col > 0 {
                    buf.cursors[i].pos -= 1;
                } else if line > 0 {
                    let before = buf.text.line_to_char(line - 1);
                    buf.cursors[i].pos = before + buf.line_len(line - 1).saturating_sub(1);
                }
                buf.cursors[i].goal = None;
            }
            buf.normalize();
            return;
        }
        let key = match chord {
            "Left" => 'h',
            "Down" | "Enter" => 'j',
            "Up" => 'k',
            "Right" => 'l',
            "Home" => '0',
            "End" => '$',
            "Delete" => 'x',
            _ => return self.shortcut(chord, ctx),
        };
        self.command_key(ctx, key);
    }

    fn shortcut(&mut self, chord: &str, ctx: &egui::Context) {
        if let Some(command) = self.config.keys.get(chord).cloned() {
            if command != "none" {
                self.run(&command, ctx);
            }
        }
    }

    fn type_text(&mut self, text: &str, ctx: &egui::Context) {
        self.follow = true;
        self.warned_on_close = false;
        if let Some((_, input)) = &mut self.prompt {
            input.push_str(text);
            return;
        }
        if self.mode != Mode::Insert {
            for c in text.chars() {
                // A command may switch modes part way through the text.
                if self.mode == Mode::Insert || self.prompt.is_some() {
                    self.type_text(&c.to_string(), ctx);
                } else {
                    self.normal_key(ctx, c);
                }
            }
            return;
        }
        self.message.clear();
        self.buf().insert(text);
        self.selected = 0;
        let buf = &self.buffers[self.current];
        let trigger = text.chars().last().is_some_and(|c| Buffer::is_word(c) || c == '.')
            || buf.cursors.last().is_some_and(|c| c.pos >= 2 && buf.text.slice(c.pos - 2..c.pos) == "::");
        if !trigger {
            self.completions.clear();
            return;
        }
        self.navigated = false;
        let words = if self.config.word_completion { self.local_completions(2) } else { vec![] };
        if self.config.auto_complete && self.server().is_some_and(|l| l.ready) {
            self.request_completion(ctx);
        }
        self.completions = words;
    }

    /// The register as it is placed on the system clipboard.
    fn register_text(&self) -> String {
        let (text, linewise) = &self.register;
        if *linewise {
            text.concat()
        } else {
            text.join("\n")
        }
    }

    /// Ctrl+C and Ctrl+X: the selection, or the whole line if there is none.
    fn clipboard_copy(&mut self, ctx: &egui::Context, cut: bool) {
        if self.prompt.is_some() {
            return;
        }
        self.follow = true;
        let was_insert = self.mode == Mode::Insert;
        let op = if cut { 'd' } else { 'y' };
        let buf = &self.buffers[self.current];
        if self.mode.is_visual() {
            let ranges = buf.cursors.iter().map(|c| buf.selection(c)).collect();
            let linewise = buf.linewise;
            return self.operate(ctx, op, ranges, linewise);
        }
        let mut ranges: Vec<_> = buf
            .cursors
            .iter()
            .map(|c| {
                let line = buf.line_col(c.pos).0;
                line_range(buf, line, line)
            })
            .collect();
        ranges.dedup();
        if cut {
            self.operate(ctx, op, ranges, true);
            if was_insert {
                self.buf().begin_group();
                self.set_mode(Mode::Insert);
            }
        } else {
            // Copy without moving or changing mode.
            let lines = ranges
                .iter()
                .map(|&(a, z)| format!("{}\n", buf.text.slice(a..z).to_string().trim_matches('\n')))
                .collect();
            self.register = (lines, true);
            ctx.copy_text(self.register_text());
            self.message = "Line copied".into();
        }
    }

    /// Ctrl+V: paste the system clipboard.
    fn clipboard_paste(&mut self, ctx: &egui::Context, text: &str) {
        let text = text.replace("\r\n", "\n");
        if self.prompt.is_some() {
            return self.type_text(text.lines().next().unwrap_or(""), ctx);
        }
        self.follow = true;
        let insert = self.mode == Mode::Insert;
        // Text copied here keeps its one-piece-per-cursor layout.
        if text != self.register_text() {
            let linewise = !insert && text.ends_with('\n');
            self.register = (vec![text.clone()], linewise);
        }
        if !insert {
            let visual = self.mode.is_visual();
            return self.put(visual, 1);
        }
        let ring = self.register.0.clone();
        let buf = self.buf();
        let n = buf.cursors.len();
        buf.edit(|_, i, c| {
            let piece = if ring.len() == n { ring[i].clone() } else { text.clone() };
            (c.pos, c.pos, piece)
        });
    }

    pub(super) fn input(&mut self, ctx: &egui::Context) {
        // While a window with its own text box is open, keys belong to it.
        if self.picker.is_some() {
            return;
        }
        let (events, held) = ctx.input(|i| (i.events.clone(), i.modifiers));
        // The problem details window takes keys while it is open.
        if let Some(items) = &self.detail {
            let mut close = false;
            for event in &events {
                match event {
                    Event::Key { key: Key::Escape | Key::Enter, pressed: true, .. } => close = true,
                    Event::Text(t) if t == "q" || t == " " => close = true,
                    Event::Text(t) if t == "y" => {
                        let all: Vec<String> = items.iter().map(|d| d.message.clone()).collect();
                        ctx.copy_text(all.join("\n\n"));
                        self.message = "Copied".into();
                        close = true;
                    }
                    _ => {}
                }
            }
            if close {
                self.detail = None;
            }
            return;
        }
        for event in events {
            if self.term_focus {
                // Only the terminal toggle and zoom are kept from the shell.
                let ours = match &event {
                    Event::Key { key, pressed: true, modifiers, .. } => self
                        .config
                        .keys
                        .get(&chord(*key, *modifiers))
                        .filter(|c| *c == "term" || c.starts_with("zoom"))
                        .cloned(),
                    _ => None,
                };
                if let Some(command) = ours {
                    self.run(&command, ctx);
                } else if let Some(terminal) = &mut self.terminal {
                    terminal.event(ctx, &event, held);
                }
                continue;
            }
            if self.explorer.focus && self.explorer.visible {
                // Shortcuts that work anywhere are kept; the rest is for the tree.
                let ours = match &event {
                    Event::Key { key, pressed: true, modifiers, .. } => self
                        .config
                        .keys
                        .get(&chord(*key, *modifiers))
                        .filter(|c| *c == "term" || *c == "toggle-explorer" || c.starts_with("zoom"))
                        .cloned(),
                    _ => None,
                };
                if let Some(command) = ours {
                    self.run(&command, ctx);
                } else if let Some(outcome) = self.explorer.event(ctx, &event, held) {
                    self.explorer_outcome(outcome);
                }
                continue;
            }
            match event {
                Event::Key { key, pressed: true, modifiers, .. } => {
                    let name = chord(key, modifiers);
                    // Printable keys are handled as text, so skip them here.
                    let special = modifiers.ctrl
                        || modifiers.alt
                        || modifiers.mac_cmd
                        || matches!(
                            key,
                            Key::Escape | Key::Enter | Key::Tab | Key::Backspace | Key::Delete | Key::Home | Key::End
                                | Key::ArrowLeft | Key::ArrowRight | Key::ArrowUp | Key::ArrowDown
                                | Key::PageUp | Key::PageDown
                        );
                    if special {
                        self.press(&name, ctx);
                    }
                }
                Event::Text(t) if !held.alt && !held.ctrl => self.type_text(&t, ctx),
                Event::Copy => self.clipboard_copy(ctx, false),
                Event::Cut => self.clipboard_copy(ctx, true),
                Event::Paste(s) => self.clipboard_paste(ctx, &s),
                _ => {}
            }
            self.tidy();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn go(text: &str, pos: usize, keys: &str) -> usize {
        let b = Buffer::new(text, None);
        let keys: Vec<char> = keys.chars().collect();
        motion(&b, &Cursor::at(pos), &keys, None).unwrap().0
    }

    #[test]
    fn motions() {
        let text = "let x = foo(bar);\nnext\n";
        assert_eq!(go(text, 0, "w"), 4);
        assert_eq!(go(text, 4, "b"), 0);
        assert_eq!(go(text, 0, "e"), 2);
        assert_eq!(go(text, 0, "$"), 16);
        assert_eq!(go(text, 0, "f("), 11);
        assert_eq!(go(text, 0, "G"), 18);
    }

    #[test]
    fn text_objects() {
        let b = Buffer::new("say(\"hi there\", (x))", None);
        assert_eq!(object(&b, 6, false, '"'), Some((5, 13)));
        assert_eq!(object(&b, 6, false, '('), Some((4, 19)));
        assert_eq!(object(&b, 6, true, 'w'), Some((5, 8)));
    }
}

#[cfg(test)]
mod cursor_tests {
    use super::*;
    use crate::config;

    fn editor(text: &str) -> (Editor, egui::Context) {
        let ctx = egui::Context::default();
        let mut e = Editor::with_config(&ctx, config::builtin(), None, vec![]);
        e.buffers = vec![Buffer::new(text, None)];
        e.current = 0;
        (e, ctx)
    }

    /// Type text, or press a named key such as "Backspace" or "Escape".
    fn send(e: &mut Editor, ctx: &egui::Context, step: &str) {
        let key = matches!(step, "Backspace" | "Delete" | "Escape" | "Enter" | "Left" | "Right" | "Up" | "Down" | "Tab");
        if key || step.starts_with("C-") || step.starts_with("M-") || step.starts_with("D-") {
            e.press(step, ctx);
        } else {
            e.type_text(step, ctx);
        }
        e.tidy();
    }

    fn cursor(e: &Editor) -> (usize, usize) {
        let b = &e.buffers[0];
        b.line_col(b.cursors[0].pos)
    }

    #[test]
    fn insert_mode_backspace_and_delete() {
        let (mut e, ctx) = editor("hello world\nsecond\n");
        for step in ["w", "i", "Backspace", "Backspace"] {
            send(&mut e, &ctx, step);
        }
        assert_eq!(e.buffers[0].text.to_string(), "hellworld\nsecond\n");
        assert_eq!(cursor(&e), (0, 4));
        send(&mut e, &ctx, "Delete");
        assert_eq!(e.buffers[0].text.to_string(), "hellorld\nsecond\n");
        assert_eq!(cursor(&e), (0, 4));
    }

    /// What must always hold for the cursors, whatever was typed.
    fn check(e: &Editor, history: &[&str]) {
        let b = &e.buffers[0];
        let n = b.text.len_chars();
        let mut last = None;
        for c in &b.cursors {
            let why = format!("after {history:?}, mode {:?}, text {:?}, cursors {:?}", e.mode, b.text.to_string(), b.cursors);
            assert!(c.pos <= n, "cursor past the end: {why}");
            assert!(last.is_none_or(|l| l < c.pos), "cursors out of order: {why}");
            last = Some(c.pos);
            let (line, col) = b.line_col(c.pos);
            match e.mode {
                Mode::Insert => assert!(col <= b.line_len(line), "insert cursor beyond its line: {why}"),
                Mode::Normal => {
                    assert!(c.mark.is_none(), "mark left behind: {why}");
                    assert!(line <= b.last_line(), "cursor below the last line: {why}");
                    let len = b.line_len(line);
                    assert!(col < len.max(1), "normal cursor not on a character: {why}");
                }
                _ => {}
            }
        }
    }

    #[test]
    fn cursors_stay_valid_through_random_editing() {
        let texts = ["hello world\nsecond line\n\nlast", "a\n", "", "\ttab\n    four\nx", "one two three four five\n"];
        let steps = [
            "i", "a", "A", "I", "o", "O", "x", "X", "D", "C", "s", "dd", "dw", "db", "d$", "d0", "de", "cw", "cc", "yy", "p", "P", "u", "w", "b",
            "e", "0", "$", "^", "j", "k", "h", "l", "G", "gg", "v", "V", "d", "J", "r", "k", "abc", " ", "z", "Backspace", "Backspace",
            "Delete", "Escape", "Escape", "Enter", "Left", "Right", "Up", "Down", "Tab",
        ];
        let mut seed = 12345u64;
        let mut next = move |n: usize| {
            seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            ((seed >> 33) as usize) % n
        };
        for round in 0..300 {
            let (mut e, ctx) = editor(texts[round % texts.len()]);
            let mut history: Vec<&str> = vec![];
            for _ in 0..60 {
                let step = steps[next(steps.len())];
                history.push(step);
                send(&mut e, &ctx, step);
                check(&e, &history);
            }
        }
    }

    /// Run `steps` on `text`, then expect this text and cursor (line, column).
    fn flow(text: &str, steps: &[&str], want_text: &str, want: (usize, usize)) {
        let (mut e, ctx) = editor(text);
        for step in steps {
            send(&mut e, &ctx, step);
        }
        let got = (e.buffers[0].text.to_string(), cursor(&e));
        assert_eq!(got, (want_text.to_string(), want), "{text:?} then {steps:?}");
    }

    #[test]
    fn deleting_leaves_the_cursor_where_vim_puts_it() {
        flow("hello world", &["$", "x"], "hello worl", (0, 9));
        flow("hello world", &["w", "D"], "hello ", (0, 5));
        flow("abc\ndef", &["j", "dd"], "abc", (0, 0));
        flow("  abc\n  def", &["dd"], "  def", (0, 2));
        flow("foo bar baz", &["w", "dw"], "foo baz", (0, 4));
        flow("foo bar baz", &["$", "db"], "foo bar z", (0, 8));
        flow("foo bar", &["w", "dw"], "foo ", (0, 3));
        flow("foo bar", &["$", "X"], "foo br", (0, 5));
        flow("foo bar", &["X"], "foo bar", (0, 0));
        flow("a\nb\nc", &["dd", "dd", "dd"], "", (0, 0));
        flow("a\nb\nc", &["dd", "dd", "dd", "x", "D", "dd"], "", (0, 0));
        flow("one two three", &["w", "cw", "2", "Escape"], "one 2 three", (0, 4));
        flow("hello", &["l", "l", "3x"], "he", (0, 1));
        flow("a b c d", &["l", "l", "d2w"], "a d", (0, 2));
    }

    #[test]
    fn backspace_in_insert_mode() {
        flow("foo bar", &["A", "Backspace", "Backspace", "Backspace"], "foo ", (0, 4));
        flow("foo bar", &["A", "Backspace", "Backspace", "Backspace", "Escape"], "foo ", (0, 3));
        flow("ab\ncd", &["j", "i", "Backspace"], "abcd", (0, 2));
        flow("ab\ncd", &["j", "i", "Backspace", "Escape"], "abcd", (0, 1));
        flow("abc", &["$", "i", "Backspace"], "ac", (0, 1));
        flow("abc", &["i", "Backspace"], "abc", (0, 0));
        // Typing after deleting continues at the cursor, not where it was before.
        flow("hello world", &["A", "Backspace", "Backspace", "xy"], "hello worxy", (0, 11));
        // Moving up keeps the column you were in, even across a short line.
        flow("abcdef\nxy\nabcdef", &["$", "j", "j", "x"], "abcdef\nxy\nabcde", (2, 4));
    }

    #[test]
    fn auto_indent_is_not_left_behind() {
        // "o" then Escape on an indented line leaves an empty line, with the cursor at its start.
        flow("    foo\nbar", &["o", "Escape"], "    foo\n\nbar", (1, 0));
        // Backspace in the indentation removes one level, like Tab adds one.
        flow("    foo", &["I", "Backspace"], "foo", (0, 0));
        flow("      foo", &["I", "Backspace"], "    foo", (0, 4));
        flow("  foo", &["I", "Backspace"], "foo", (0, 0));
        flow("a    b", &["f", "b", "i", "Backspace"], "a   b", (0, 4));
    }

    #[test]
    fn word_and_line_deletes_in_insert_mode() {
        flow("foo bar baz", &["A", "C-w"], "foo bar ", (0, 8));
        flow("foo bar baz", &["A", "M-Backspace", "M-Backspace"], "foo ", (0, 4));
        flow("foo bar baz", &["A", "C-u"], "", (0, 0));
        flow("foo bar baz", &["w", "i", "D-Backspace"], "bar baz", (0, 0));
        flow("ab\ncd", &["j", "i", "C-w"], "abcd", (0, 2));
        flow("foo bar baz", &["0", "i", "M-Delete"], " bar baz", (0, 0));
        flow("foo.bar", &["A", "C-w"], "foo.", (0, 4));
        flow("hello", &["A", "C-h"], "hell", (0, 4));
    }

    #[test]
    fn insert_arrows_keep_the_column() {
        flow("abcdef\nxy\nabcdef", &["$", "a", "Down", "Down", "z"], "abcdef\nxy\nabcdefz", (2, 7));
        flow("abcdef\nxy\nabcdef", &["jj", "$", "a", "Up", "Up", "z"], "abcdefz\nxy\nabcdef", (0, 7));
    }

    #[test]
    fn backspace_in_normal_mode_wraps_to_the_line_above() {
        flow("abc\ndef", &["j", "Backspace"], "abc\ndef", (0, 2));
        flow("abc\ndef", &["j", "l", "Backspace"], "abc\ndef", (1, 0));
        flow("abc", &["Backspace"], "abc", (0, 0));
    }
}
