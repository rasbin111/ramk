use ropey::Rope;
use std::{
    collections::{BTreeSet, HashSet},
    fs, io,
    path::PathBuf,
    sync::atomic::{AtomicU64, Ordering},
};

static NEXT_ID: AtomicU64 = AtomicU64::new(1);

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Cursor {
    /// Position as a char index.
    pub pos: usize,
    /// The Emacs "mark". Text between mark and pos is the region.
    pub mark: Option<usize>,
    /// Column to return to when moving up and down.
    pub goal: Option<usize>,
}

impl Cursor {
    pub fn at(pos: usize) -> Self {
        Cursor { pos, mark: None, goal: None }
    }
}

/// Whether several edits are being collected into one undo step.
#[derive(PartialEq)]
enum Group {
    Off,
    Pending,
    Saved,
}

pub struct Buffer {
    /// Tells buffers apart even when files are renamed or closed.
    pub id: u64,
    /// First lines of the folds that are closed.
    pub folds: BTreeSet<usize>,
    /// Opened in large file mode: the slow extras are off.
    pub large: bool,
    pub text: Rope,
    pub path: Option<PathBuf>,
    pub cursors: Vec<Cursor>,
    pub dirty: bool,
    pub version: i64,
    /// Last version sent to the language server (0 = not opened yet).
    pub synced: i64,
    pub scroll: (usize, usize),
    /// Selections cover whole lines (Vim's V mode).
    pub linewise: bool,
    group: Group,
    undo: Vec<(Rope, Vec<Cursor>)>,
    redo: Vec<(Rope, Vec<Cursor>)>,
}

impl Buffer {
    pub fn new(text: &str, path: Option<PathBuf>) -> Self {
        Buffer {
            id: NEXT_ID.fetch_add(1, Ordering::Relaxed),
            folds: BTreeSet::new(),
            large: false,
            text: Rope::from_str(text),
            path,
            cursors: vec![Cursor::at(0)],
            dirty: false,
            version: 1,
            synced: 0,
            scroll: (0, 0),
            linewise: false,
            group: Group::Off,
            undo: vec![],
            redo: vec![],
        }
    }

    /// `large_bytes` and `max_bytes` come from the settings.
    pub fn open(path: PathBuf, large_bytes: u64, max_bytes: u64) -> io::Result<Self> {
        let path = std::path::absolute(path)?;
        if let Ok(meta) = fs::metadata(&path) {
            if meta.len() > max_bytes {
                return Err(io::Error::other(format!(
                    "{} MB is over the limit of {} MB (setting \"max_file_mb\")",
                    meta.len() / 1_000_000,
                    max_bytes / 1_000_000
                )));
            }
        }
        let text = match fs::read_to_string(&path) {
            Ok(t) => t,
            Err(e) if e.kind() == io::ErrorKind::NotFound => String::new(),
            Err(e) => return Err(e),
        };
        let mut buf = Self::new(&text, Some(path));
        let bytes = text.len() as u64;
        // Minified files are one huge line: that is large however short the file.
        let long_lines = bytes > 100_000 && bytes / buf.text.len_lines() as u64 > 1000;
        buf.large = bytes > large_bytes || long_lines;
        Ok(buf)
    }

    pub fn save(&mut self) -> io::Result<()> {
        let path = self.path.as_ref().ok_or_else(|| io::Error::other("no file name"))?;
        fs::write(path, self.text.to_string())?;
        self.dirty = false;
        Ok(())
    }

    pub fn name(&self) -> String {
        self.path
            .as_ref()
            .and_then(|p| p.file_name())
            .map_or("*scratch*".into(), |n| n.to_string_lossy().into_owned())
    }

    /// Replace a range at every cursor. `f` returns (start, end, new text)
    /// for the cursor with the given index, in pre-edit positions.
    pub fn edit(&mut self, mut f: impl FnMut(&Rope, usize, &Cursor) -> (usize, usize, String)) {
        let edits: Vec<_> = self
            .cursors
            .iter()
            .enumerate()
            .map(|(i, c)| f(&self.text, i, c))
            .collect();
        if edits.iter().all(|(s, e, t)| s == e && t.is_empty()) {
            return;
        }
        if self.group != Group::Saved {
            self.undo.push((self.text.clone(), self.cursors.clone()));
        }
        if self.group == Group::Pending {
            self.group = Group::Saved;
        }
        self.redo.clear();
        let (mut delta, mut last_end) = (0isize, 0);
        // Where lines were added or removed, so closed folds can follow the text.
        let (mut moves, mut lines_so_far) = (vec![], 0isize);
        for (cursor, (start, end, new)) in self.cursors.iter_mut().zip(edits) {
            // Ranges of neighbouring cursors may overlap: never delete twice.
            let len_before = (self.text.len_chars() as isize - delta) as usize;
            let start = start.max(last_end).min(len_before);
            let end = end.min(len_before).max(start);
            last_end = end;
            let at = (start as isize + delta) as usize;
            if !self.folds.is_empty() {
                let removed = self.text.slice(at..at + (end - start)).chars().filter(|c| *c == '\n').count();
                let change = new.matches('\n').count() as isize - removed as isize;
                moves.push((self.text.char_to_line(at) as isize - lines_so_far, change));
                lines_so_far += change;
            }
            self.text.remove(at..at + (end - start));
            self.text.insert(at, &new);
            let len = new.chars().count();
            *cursor = Cursor::at(at + len);
            delta += len as isize - (end - start) as isize;
        }
        if !moves.is_empty() {
            let folds = std::mem::take(&mut self.folds);
            self.folds = folds
                .into_iter()
                .map(|s| {
                    let shift: isize = moves.iter().filter(|(l, _)| *l < s as isize).map(|(_, d)| d).sum();
                    (s as isize + shift).max(0) as usize
                })
                .filter(|&s| s <= self.last_line() && self.fold_end(s).is_some())
                .collect();
        }
        self.changed();
        self.normalize();
    }

    pub fn insert(&mut self, s: &str) {
        self.edit(|_, _, c| {
            (c.pos, c.pos, s.to_string())
        });
    }

    pub fn begin_group(&mut self) {
        self.group = Group::Pending;
    }

    pub fn end_group(&mut self) {
        self.group = Group::Off;
    }

    /// The selected range. Like Vim, it includes the character under the cursor.
    pub fn selection(&self, c: &Cursor) -> (usize, usize) {
        let Some(mark) = c.mark else { return (c.pos, c.pos) };
        let n = self.text.len_chars();
        let (a, b) = (c.pos.min(mark), (c.pos.max(mark) + 1).min(n));
        if !self.linewise {
            return (a, b);
        }
        let first = self.text.char_to_line(a);
        let last = self.text.char_to_line(b.saturating_sub(1).max(a));
        (self.text.line_to_char(first), self.text.line_to_char(last + 1))
    }

    /// Last line a cursor can visit (a final newline does not count).
    pub fn last_line(&self) -> usize {
        let n = self.text.len_chars();
        let trailing = n > 0 && self.text.char(n - 1) == '\n';
        self.text.len_lines() - 1 - usize::from(trailing)
    }

    /// Indent of a line in characters, or None if the line is blank.
    fn indent_of(&self, line: usize) -> Option<usize> {
        let mut n = 0;
        for c in self.text.line(line).chars() {
            match c {
                ' ' | '\t' => n += 1,
                '\n' | '\r' => return None,
                _ => return Some(n),
            }
        }
        None
    }

    /// The last line that a fold starting at `line` would hide: the lines
    /// below it that are indented more.
    pub fn fold_end(&self, line: usize) -> Option<usize> {
        let base = self.indent_of(line)?;
        let mut end = None;
        for l in line + 1..=self.last_line() {
            match self.indent_of(l) {
                None => {}
                Some(i) if i > base => end = Some(l),
                _ => break,
            }
        }
        end
    }

    /// Lines hidden by closed folds as sorted, separate (first, last) pairs.
    pub fn hidden(&self) -> Vec<(usize, usize)> {
        let mut ranges: Vec<_> = self.folds.iter().filter_map(|&s| self.fold_end(s).map(|e| (s + 1, e))).collect();
        ranges.sort();
        let mut merged: Vec<(usize, usize)> = vec![];
        for (a, z) in ranges {
            match merged.last_mut() {
                Some(last) if a <= last.1 + 1 => last.1 = last.1.max(z),
                _ => merged.push((a, z)),
            }
        }
        merged
    }

    fn skip_hidden(hidden: &[(usize, usize)], line: usize) -> usize {
        hidden.iter().find(|(a, z)| (*a..=*z).contains(&line)).map_or(line, |(_, z)| z + 1)
    }

    /// Move `n` visible lines down (or up if negative), skipping closed folds.
    pub fn step_visible(&self, line: usize, n: isize) -> usize {
        let (hidden, last) = (self.hidden(), self.last_line());
        let mut l = line.min(last);
        for _ in 0..n.unsigned_abs() {
            if n > 0 {
                let next = Self::skip_hidden(&hidden, l + 1);
                if next > last {
                    break;
                }
                l = next;
            } else if l > 0 {
                l = match hidden.iter().find(|(a, z)| (*a..=*z).contains(&(l - 1))) {
                    Some((a, _)) => a - 1,
                    None => l - 1,
                };
            }
        }
        l
    }

    /// Up to `count` visible lines, starting at the first visible one from `top`.
    pub fn visible_from(&self, top: usize, count: usize) -> Vec<usize> {
        let (hidden, last) = (self.hidden(), self.last_line());
        let mut lines = vec![];
        let mut l = Self::skip_hidden(&hidden, top);
        while lines.len() < count && l <= last {
            lines.push(l);
            l = Self::skip_hidden(&hidden, l + 1);
        }
        lines
    }

    /// How many visible lines there are from `a` up to (not including) `b`.
    pub fn visible_between(&self, a: usize, b: usize) -> usize {
        let hidden: usize = self
            .hidden()
            .iter()
            .map(|&(x, y)| (y + 1).min(b).saturating_sub(x.max(a)))
            .sum();
        b.saturating_sub(a) - hidden
    }

    /// The line where a fold covering `line` starts: the line itself, or the
    /// nearest block above it. Closed folds are passed over if asked.
    fn block_at(&self, line: usize, skip_closed: bool) -> Option<usize> {
        (line.saturating_sub(5000)..=line).rev().find(|&s| {
            !(skip_closed && self.folds.contains(&s)) && self.fold_end(s).is_some_and(|e| e >= line)
        })
    }

    /// Cursors that ended up inside a closed fold go to its first line.
    pub fn pull_cursors_out(&mut self) {
        for i in 0..self.cursors.len() {
            let (line, col) = self.line_col(self.cursors[i].pos);
            let start = self
                .folds
                .iter()
                .find(|&&s| self.fold_end(s).is_some_and(|e| line > s && line <= e))
                .copied();
            if let Some(s) = start {
                self.cursors[i].pos = self.pos_at(s, col);
            }
        }
        self.normalize();
    }

    /// Close (or toggle) the fold at each cursor.
    pub fn fold_cursors(&mut self, toggle: bool) {
        for line in self.cursors.iter().map(|c| self.line_col(c.pos).0).collect::<Vec<_>>() {
            if toggle && self.folds.remove(&line) {
                continue;
            }
            if let Some(s) = self.block_at(line, true) {
                self.folds.insert(s);
            }
        }
        self.pull_cursors_out();
    }

    /// Open the fold that starts at `line`, or close the block it is in.
    pub fn toggle_fold_at(&mut self, line: usize) {
        if !self.folds.remove(&line) {
            if let Some(s) = self.block_at(line, true) {
                self.folds.insert(s);
            }
        }
        self.pull_cursors_out();
    }

    pub fn open_folds_at_cursors(&mut self) {
        for line in self.cursors.iter().map(|c| self.line_col(c.pos).0).collect::<Vec<_>>() {
            self.folds.remove(&line);
        }
    }

    pub fn close_all_folds(&mut self) {
        self.folds = (0..=self.last_line()).filter(|&l| self.fold_end(l).is_some()).collect();
        self.pull_cursors_out();
    }

    /// Open any fold that hides `line`, for example after a search.
    pub fn reveal(&mut self, line: usize) {
        let hiding: Vec<_> = self
            .folds
            .iter()
            .filter(|&&s| self.fold_end(s).is_some_and(|e| line > s && line <= e))
            .copied()
            .collect();
        for s in hiding {
            self.folds.remove(&s);
        }
    }

    pub fn is_bracket(c: char) -> bool {
        "()[]{}".contains(c)
    }

    /// The bracket that pairs with the one at `pos`, if there is one.
    pub fn matching_bracket(&self, pos: usize) -> Option<usize> {
        let c = self.text.get_char(pos)?;
        let (pair, forward) = match c {
            '(' => (')', true),
            '[' => (']', true),
            '{' => ('}', true),
            ')' => ('(', false),
            ']' => ('[', false),
            '}' => ('{', false),
            _ => return None,
        };
        let mut depth = 0;
        let mut chars = self.text.chars_at(if forward { pos + 1 } else { pos });
        if !forward {
            chars.reverse();
        }
        for (i, ch) in chars.enumerate().take(100_000) {
            if ch == c {
                depth += 1;
            } else if ch == pair {
                if depth == 0 {
                    return Some(if forward { pos + 1 + i } else { pos - 1 - i });
                }
                depth -= 1;
            }
        }
        None
    }

    /// Every word of three or more characters, once.
    pub fn words(&self) -> Vec<String> {
        let mut seen = HashSet::new();
        let mut word = String::new();
        for c in self.text.chars().chain(std::iter::once('\n')) {
            if Self::is_word(c) {
                word.push(c);
            } else {
                if word.chars().count() >= 3 && !word.starts_with(|c: char| c.is_ascii_digit()) {
                    seen.insert(word.clone());
                }
                word.clear();
            }
        }
        seen.into_iter().collect()
    }

    /// One cursor on every match of the selected text, or of the word at the cursor.
    pub fn select_all_matches(&mut self) -> bool {
        if self.cursors.iter().all(|c| c.mark.is_none()) && !self.add_next_match() {
            return false;
        }
        let Some(chosen) = self.cursors.iter().find(|c| c.mark.is_some()).copied() else { return false };
        let (a, b) = self.selection(&chosen);
        let needle = self.text.slice(a..b).to_string();
        let len = b - a;
        let hay = self.text.to_string();
        let cursors: Vec<_> = hay
            .match_indices(&needle)
            .map(|(byte, _)| {
                let at = self.text.byte_to_char(byte);
                Cursor { pos: at + len - 1, mark: Some(at), goal: None }
            })
            .collect();
        if cursors.is_empty() {
            return false;
        }
        self.cursors = cursors;
        true
    }

    fn changed(&mut self) {
        self.dirty = true;
        self.version += 1;
    }

    /// Keep cursors sorted and merge any that landed on the same spot.
    pub fn normalize(&mut self) {
        self.cursors.sort_by_key(|c| c.pos);
        self.cursors.dedup_by_key(|c| c.pos);
    }

    pub fn undo(&mut self) -> bool {
        let Some((text, cursors)) = self.undo.pop() else { return false };
        self.redo.push((std::mem::replace(&mut self.text, text), std::mem::replace(&mut self.cursors, cursors)));
        self.folds.clear();
        self.changed();
        true
    }

    pub fn redo(&mut self) -> bool {
        let Some((text, cursors)) = self.redo.pop() else { return false };
        self.undo.push((std::mem::replace(&mut self.text, text), std::mem::replace(&mut self.cursors, cursors)));
        self.folds.clear();
        self.changed();
        true
    }

    /// (line, column) of a char index.
    pub fn line_col(&self, pos: usize) -> (usize, usize) {
        let line = self.text.char_to_line(pos);
        (line, pos - self.text.line_to_char(line))
    }

    /// Length of a line without its line ending.
    pub fn line_len(&self, line: usize) -> usize {
        let l = self.text.line(line);
        let mut n = l.len_chars();
        while n > 0 && matches!(l.char(n - 1), '\n' | '\r') {
            n -= 1;
        }
        n
    }

    pub fn pos_at(&self, line: usize, col: usize) -> usize {
        let line = line.min(self.text.len_lines() - 1);
        self.text.line_to_char(line) + col.min(self.line_len(line))
    }

    pub fn is_word(c: char) -> bool {
        c.is_alphanumeric() || c == '_'
    }

    /// Start of the identifier that ends at `p` (equals `p` if none).
    pub fn prefix_start(&self, mut p: usize) -> usize {
        while p > 0 && Self::is_word(self.text.char(p - 1)) {
            p -= 1;
        }
        p
    }

    /// First occurrence of `needle` at or after `from`, wrapping around.
    /// Searches line by line, so a huge file is never copied.
    pub fn find(&self, needle: &str, from: usize) -> Option<usize> {
        if needle.is_empty() {
            return None;
        }
        if needle.contains('\n') {
            let hay = self.text.to_string();
            let byte = self.text.char_to_byte(from.min(self.text.len_chars()));
            let found = hay[byte..].find(needle).map(|i| i + byte).or_else(|| hay.find(needle))?;
            return Some(self.text.byte_to_char(found));
        }
        let lines = self.text.len_lines();
        let from = from.min(self.text.len_chars());
        let first = self.text.char_to_line(from);
        // One extra step comes back to the first line, for matches before `from`.
        for step in 0..=lines {
            let line = (first + step) % lines;
            let start = self.text.line_to_char(line);
            let text = self.text.line(line).to_string();
            let skip = if step == 0 { text.char_indices().nth(from - start).map_or(text.len(), |(b, _)| b) } else { 0 };
            if let Some(i) = text[skip..].find(needle) {
                return Some(start + text[..skip + i].chars().count());
            }
        }
        None
    }

    /// Last occurrence of `needle` that starts before `from`, wrapping around.
    pub fn rfind(&self, needle: &str, from: usize) -> Option<usize> {
        if needle.is_empty() {
            return None;
        }
        if needle.contains('\n') {
            let hay = self.text.to_string();
            let byte = self.text.char_to_byte(from.min(self.text.len_chars()));
            let found = hay[..byte].rfind(needle).or_else(|| hay.rfind(needle))?;
            return Some(self.text.byte_to_char(found));
        }
        let lines = self.text.len_lines();
        let from = from.min(self.text.len_chars());
        let first = self.text.char_to_line(from);
        for step in 0..=lines {
            let line = (first + lines - step % lines) % lines;
            let start = self.text.line_to_char(line);
            let text = self.text.line(line).to_string();
            let before = if step == 0 {
                text.char_indices().nth(from - start).map_or(text.len(), |(b, _)| b)
            } else {
                usize::MAX
            };
            if let Some(i) = text.match_indices(needle).map(|(i, _)| i).filter(|&i| i < before).last() {
                return Some(start + text[..i].chars().count());
            }
        }
        None
    }

    /// Select the word under the cursor, then add a cursor at each next match.
    pub fn add_next_match(&mut self) -> bool {
        let Some(last) = self.cursors.iter().max_by_key(|c| c.pos).copied() else { return false };
        if last.mark.is_none() {
            let n = self.text.len_chars();
            if last.pos >= n || !Self::is_word(self.text.char(last.pos)) {
                return false;
            }
            let start = self.prefix_start(last.pos);
            let mut end = last.pos;
            while end < n && Self::is_word(self.text.char(end)) {
                end += 1;
            }
            for c in &mut self.cursors {
                if c.pos == last.pos {
                    *c = Cursor { pos: end - 1, mark: Some(start), goal: None };
                }
            }
            return true;
        }
        let (a, b) = self.selection(&last);
        let needle = self.text.slice(a..b).to_string();
        let len = b - a;
        let mut from = b;
        for _ in 0..=self.cursors.len() {
            let Some(at) = self.find(&needle, from) else { return false };
            if self.cursors.iter().all(|c| self.selection(c).0 != at) {
                self.cursors.push(Cursor { pos: at + len - 1, mark: Some(at), goal: None });
                self.normalize();
                return true;
            }
            from = at + len;
        }
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn multi_cursor_insert_and_undo() {
        let mut b = Buffer::new("a\nb\nc", None);
        b.cursors = vec![Cursor::at(0), Cursor::at(2), Cursor::at(4)];
        b.insert("> ");
        assert_eq!(b.text.to_string(), "> a\n> b\n> c");
        assert!(b.undo());
        assert_eq!(b.text.to_string(), "a\nb\nc");
    }

    #[test]
    fn replace_every_match() {
        let mut b = Buffer::new("foo x foo y foo", None);
        for _ in 0..3 {
            assert!(b.add_next_match());
        }
        assert!(!b.add_next_match());
        b.edit(|_, i, _| {
            let at = [0, 6, 12][i];
            (at, at + 3, "quux".into())
        });
        assert_eq!(b.text.to_string(), "quux x quux y quux");
    }

    #[test]
    fn folds_follow_the_text() {
        let mut b = Buffer::new("fn a() {\n    x\n    y\n}\nfn b() {\n    z\n}\n", None);
        assert_eq!(b.fold_end(0), Some(2));
        assert_eq!(b.fold_end(3), None);
        b.folds.insert(4);
        assert_eq!(b.visible_from(0, 10), vec![0, 1, 2, 3, 4, 6]);
        assert_eq!(b.step_visible(4, 1), 6);
        assert_eq!(b.step_visible(6, -1), 4);
        // A new line above moves the fold down with the text.
        b.cursors = vec![Cursor::at(0)];
        b.insert("\n");
        assert_eq!(b.folds.iter().copied().collect::<Vec<_>>(), vec![5]);
        // Folding in the middle of a block pulls the cursor to its first line.
        b.folds.clear();
        b.cursors = vec![Cursor::at(b.pos_at(3, 4))];
        b.fold_cursors(false);
        assert_eq!(b.line_col(b.cursors[0].pos).0, 1);
    }

    #[test]
    fn brackets_and_words() {
        let b = Buffer::new("f(a[1], {x}) call_me", None);
        assert_eq!(b.matching_bracket(1), Some(11));
        assert_eq!(b.matching_bracket(11), Some(1));
        assert_eq!(b.matching_bracket(3), Some(5));
        assert_eq!(b.matching_bracket(0), None);
        let mut words = b.words();
        words.sort();
        assert_eq!(words, vec!["call_me"]);
    }

    #[test]
    fn selects_every_match() {
        let mut b = Buffer::new("foo x foo y foo", None);
        b.cursors = vec![Cursor::at(1)];
        assert!(b.select_all_matches());
        assert_eq!(b.cursors.len(), 3);
        let ranges: Vec<_> = b.cursors.iter().map(|c| b.selection(c)).collect();
        b.edit(|_, i, _| (ranges[i].0, ranges[i].1, "bar".into()));
        assert_eq!(b.text.to_string(), "bar x bar y bar");
    }

    #[test]
    fn searches_forward_and_back_with_wrapping() {
        let b = Buffer::new("one two\nthree one\nfour", None);
        assert_eq!(b.find("one", 0), Some(0));
        assert_eq!(b.find("one", 1), Some(14));
        assert_eq!(b.find("one", 15), Some(0)); // wraps
        assert_eq!(b.find("four", 0), Some(18));
        assert_eq!(b.find("two\nthree", 0), Some(4)); // across lines
        assert_eq!(b.find("zzz", 0), None);
        assert_eq!(b.rfind("one", 14), Some(0));
        assert_eq!(b.rfind("one", 0), Some(14)); // wraps backwards
        assert_eq!(b.rfind("t", 12), Some(8));
        assert_eq!(b.rfind("zzz", 5), None);
    }
}
