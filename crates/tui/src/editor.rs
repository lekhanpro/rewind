//! The composer: a small multi-line editor with history, folded pastes, undo and a little vim.

use crate::clean::{char_width, clean};
use std::collections::HashMap;

/// Folded pastes are single characters from a private range, so the cursor and deletion treat them as one.
const FOLD: u32 = 0xF0000;
const FOLD_LINES: usize = 6;
const FOLD_CHARS: usize = 1200;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Vim {
    #[default]
    Off,
    Insert,
    Normal,
}

#[derive(Clone, Debug, Default)]
pub struct Editor {
    text: String,
    /// Byte offset, always on a character boundary.
    at: usize,
    pastes: Vec<String>,
    history: Vec<String>,
    /// How prompts with folded pastes looked, by what they say in full.
    folded: HashMap<String, (String, Vec<String>)>,
    browsing: Option<usize>,
    draft: String,
    undo: Vec<(String, usize)>,
    pub vim: Vim,
    /// The first half of a vim command, such as the first d of dd.
    pending: Option<char>,
    yank: String,
}

/// One screen row: its characters, true where they stand for something folded.
pub type Line = Vec<(char, bool)>;

impl Editor {
    /// With folded pastes in full.
    pub fn text(&self) -> String {
        self.whole(&self.text)
    }
    fn whole(&self, text: &str) -> String {
        let mut out = String::with_capacity(text.len());
        for c in text.chars() {
            match self.fold(c) {
                Some(p) => out.push_str(p),
                None => out.push(c),
            }
        }
        out
    }
    fn fold(&self, c: char) -> Option<&str> {
        let i = (c as u32).checked_sub(FOLD)? as usize;
        self.pastes.get(i).map(String::as_str)
    }
    pub fn is_empty(&self) -> bool {
        self.text.is_empty()
    }
    /// The text before the cursor, folds as they are.
    pub fn before_cursor(&self) -> &str {
        &self.text[..self.at]
    }
    pub fn raw(&self) -> &str {
        &self.text
    }
    pub fn set(&mut self, text: &str) {
        self.remember();
        self.text.clear();
        self.at = 0;
        if let Some((raw, pastes)) = self.folded.get(text).cloned() {
            // As it was: words, a paste, words.
            let new = self.pastes.len() as u32;
            let there = |c: char| {
                (c as u32)
                    .checked_sub(FOLD)
                    .filter(|i| (*i as usize) < pastes.len())
            };
            let moved = raw.chars().map(|c| {
                there(c)
                    .and_then(|i| char::from_u32(FOLD + new + i))
                    .unwrap_or(c)
            });
            self.text = moved.collect();
            self.pastes.extend(pastes);
        } else {
            self.put(text);
        }
        self.at = self.text.len();
        self.browsing = None;
    }
    fn tidy(text: &str) -> String {
        let text = clean(&text.replace("\r\n", "\n").replace('\r', "\n"));
        text.chars().filter(|c| (*c as u32) < FOLD).collect()
    }
    fn put(&mut self, text: &str) {
        let text = Self::tidy(text);
        if text.lines().count() > FOLD_LINES || text.len() > FOLD_CHARS {
            let c = char::from_u32(FOLD + self.pastes.len() as u32).unwrap_or('?');
            self.pastes.push(text);
            self.text.insert(self.at, c);
            self.at += c.len_utf8();
        } else {
            self.text.insert_str(self.at, &text);
            self.at += text.len();
        }
    }
    pub fn insert(&mut self, text: &str) {
        // Typing is undone a word at a time.
        if text.chars().count() != 1 || text == " " || self.undo.is_empty() {
            self.remember();
        }
        self.put(text);
        self.browsing = None;
    }
    /// Replace the last `n` bytes before the cursor, as completion does.
    pub fn replace_before(&mut self, n: usize, text: &str) {
        self.remember();
        // What was cut before stays, to be put back.
        let from = self.at - n;
        self.text.replace_range(from..self.at, "");
        self.at = from;
        self.browsing = None;
        self.put(text);
    }
    /// Empties the composer and remembers what it held.
    pub fn take(&mut self) -> String {
        let text = self.text();
        if text != self.text {
            self.folded.insert(
                text.clone(),
                (
                    std::mem::take(&mut self.text),
                    std::mem::take(&mut self.pastes),
                ),
            );
        }
        self.text.clear();
        self.at = 0;
        self.browsing = None;
        self.pastes.clear();
        self.undo.clear();
        if self.vim == Vim::Normal {
            self.vim = Vim::Insert;
        }
        self.remember_prompt(&text);
        text
    }
    pub fn remember_prompt(&mut self, text: &str) {
        if !text.trim().is_empty() && self.history.last().is_none_or(|l| l != text) {
            self.history.push(text.to_string());
        }
    }
    /// Prompts from before this session go in front of those of this one.
    pub fn remember_older(&mut self, older: &[&String]) {
        let mut all: Vec<String> = older
            .iter()
            .filter(|p| !p.trim().is_empty())
            .map(|p| p.to_string())
            .collect();
        all.dedup();
        if let Some(i) = &mut self.browsing {
            *i += all.len();
        }
        all.append(&mut self.history);
        self.history = all;
    }
    pub fn history(&self) -> &[String] {
        &self.history
    }

    fn remember(&mut self) {
        if self.undo.last().is_none_or(|u| u.0 != self.text) {
            self.undo.push((self.text.clone(), self.at));
            if self.undo.len() > 200 {
                self.undo.remove(0);
            }
        }
    }
    pub fn undo(&mut self) {
        while let Some((text, at)) = self.undo.pop() {
            if text != self.text {
                (self.text, self.at) = (text, at);
                return;
            }
        }
    }

    fn before(&self, from: usize) -> usize {
        let mut i = from;
        while let Some(c) = self.text[..i].chars().next_back() {
            i -= c.len_utf8();
            // Step over combining marks together with their base.
            if char_width(c) > 0 || c == '\n' || self.fold(c).is_some() {
                break;
            }
        }
        i
    }
    fn after(&self, from: usize) -> usize {
        let mut chars = self.text[from..].char_indices().skip(1);
        chars
            .find(|(_, c)| char_width(*c) > 0 || *c == '\n' || self.fold(*c).is_some())
            .map_or(self.text.len(), |(i, _)| from + i)
    }
    fn word_before(&self) -> usize {
        let s = self.text[..self.at].trim_end();
        s.rfind(char::is_whitespace)
            .map_or(0, |i| i + s[i..].chars().next().map_or(1, char::len_utf8))
    }
    fn word_after(&self) -> usize {
        let rest = &self.text[self.at..];
        let lead = rest.len() - rest.trim_start().len();
        rest[lead..]
            .find(char::is_whitespace)
            .map_or(self.text.len(), |i| self.at + lead + i)
    }
    /// The start of the next word, as `w` moves.
    fn word_next(&self) -> usize {
        let rest = &self.text[self.at..];
        let word = rest.find(char::is_whitespace).unwrap_or(rest.len());
        let gap = rest[word..].len() - rest[word..].trim_start().len();
        self.at + word + gap
    }
    fn line_start(&self) -> usize {
        self.text[..self.at].rfind('\n').map_or(0, |i| i + 1)
    }
    fn line_end(&self) -> usize {
        self.text[self.at..]
            .find('\n')
            .map_or(self.text.len(), |i| self.at + i)
    }

    pub fn left(&mut self) {
        self.at = self.before(self.at);
    }
    pub fn right(&mut self) {
        if self.at < self.text.len() {
            self.at = self.after(self.at);
        }
    }
    pub fn at_end(&self) -> bool {
        self.at == self.text.len()
    }
    pub fn word_left(&mut self) {
        self.at = self.word_before();
    }
    pub fn word_right(&mut self) {
        self.at = self.word_after();
    }
    pub fn home(&mut self) {
        self.at = self.line_start();
    }
    pub fn end(&mut self) {
        self.at = self.line_end();
    }
    fn cut(&mut self, from: usize, to: usize) {
        if from < to {
            self.yank = self.whole(&self.text[from..to]);
            self.text.replace_range(from..to, "");
        }
        self.at = from;
        self.browsing = None;
    }
    fn delete_range(&mut self, from: usize, to: usize) {
        self.remember();
        self.cut(from, to);
    }
    pub fn backspace(&mut self) {
        self.delete_range(self.before(self.at), self.at);
    }
    pub fn delete(&mut self) {
        if self.at < self.text.len() {
            self.delete_range(self.at, self.after(self.at));
        }
    }
    pub fn delete_word_left(&mut self) {
        self.delete_range(self.word_before(), self.at);
    }
    pub fn delete_word_right(&mut self) {
        self.delete_range(self.at, self.word_after());
    }
    pub fn delete_to_start(&mut self) {
        self.delete_range(self.line_start(), self.at);
    }
    pub fn delete_to_end(&mut self) {
        self.delete_range(self.at, self.line_end());
    }
    pub fn paste_yank(&mut self) {
        self.remember();
        self.put(&self.yank.clone());
    }

    /// Up a line, or into history from the first one.
    pub fn up(&mut self) {
        let start = self.line_start();
        if start == 0 {
            return self.older();
        }
        let col = self.text[start..self.at].chars().count();
        self.at = start - 1;
        self.move_to_column(col);
    }
    pub fn down(&mut self) {
        let end = self.line_end();
        if end == self.text.len() {
            return self.newer();
        }
        let col = self.text[self.line_start()..self.at].chars().count();
        self.at = end + 1;
        self.move_to_column(col);
    }
    fn move_to_column(&mut self, col: usize) {
        let (a, b) = (self.line_start(), self.line_end());
        self.at = self.text[a..b]
            .char_indices()
            .nth(col)
            .map_or(b, |(i, _)| a + i);
    }

    /// Going through what was said before, and nothing typed since.
    pub fn browses(&self) -> bool {
        self.browsing.is_some()
    }
    pub fn older(&mut self) {
        let i = match self.browsing {
            None => {
                self.draft = self.text();
                self.history.len()
            }
            Some(i) => i,
        };
        if i > 0 {
            self.set(&self.history[i - 1].clone());
            self.browsing = Some(i - 1);
        }
    }
    pub fn newer(&mut self) {
        let Some(i) = self.browsing else { return };
        match self.history.get(i + 1).cloned() {
            Some(t) => {
                self.set(&t);
                self.browsing = Some(i + 1);
            }
            None => self.set(&self.draft.clone()),
        }
    }

    /// A key in normal mode. False when it means nothing there.
    pub fn vim_key(&mut self, c: char) -> bool {
        if let Some(first) = self.pending.take() {
            let from = self.at;
            let to = match c {
                'w' => self.word_next(),
                'e' => self.word_after(),
                'b' => self.word_before(),
                '$' => self.line_end(),
                '0' => self.line_start(),
                c if c == first => {
                    let (a, b) = (self.line_start(), self.line_end());
                    if first == 'y' {
                        self.yank = self.whole(&self.text[a..b]);
                    } else if first == 'd' {
                        let b = if b < self.text.len() { b + 1 } else { b };
                        self.delete_range(a, b);
                    } else if first == 'c' {
                        self.delete_range(a, b);
                        self.vim = Vim::Insert;
                    } else if first == 'g' {
                        self.at = 0;
                    }
                    return true;
                }
                _ => return false,
            };
            let (a, b) = (from.min(to), from.max(to));
            match first {
                'd' => self.delete_range(a, b),
                'c' => {
                    self.delete_range(a, b);
                    self.vim = Vim::Insert;
                }
                'y' => self.yank = self.whole(&self.text[a..b]),
                _ => {}
            }
            return true;
        }
        match c {
            'h' => self.left(),
            'l' => self.right(),
            'j' => self.down(),
            'k' => self.up(),
            'w' => self.at = self.word_next(),
            'e' => self.word_right(),
            'b' => self.word_left(),
            '0' | '^' => self.home(),
            '$' => self.end(),
            'G' => self.at = self.text.len(),
            'x' => self.delete(),
            'D' => self.delete_to_end(),
            'u' => self.undo(),
            'p' => self.paste_yank(),
            'd' | 'c' | 'y' | 'g' => self.pending = Some(c),
            'i' => self.vim = Vim::Insert,
            'a' => {
                self.right();
                self.vim = Vim::Insert;
            }
            'I' => {
                self.home();
                self.vim = Vim::Insert;
            }
            'A' => {
                self.end();
                self.vim = Vim::Insert;
            }
            'C' => {
                self.delete_to_end();
                self.vim = Vim::Insert;
            }
            'o' | 'O' => {
                self.remember();
                if c == 'o' {
                    self.end();
                    self.put("\n");
                } else {
                    self.home();
                    self.put("\n");
                    self.left();
                }
                self.vim = Vim::Insert;
            }
            _ => return false,
        }
        true
    }

    /// The text broken into rows of at most `width` columns, at spaces where possible, and the cursor's column and
    /// row.
    pub fn layout(&self, width: usize) -> (Vec<Line>, (usize, usize)) {
        let width = width.max(2);
        let mut rows: Vec<Line> = vec![vec![]];
        let mut col = 0;
        let mut cursor = (0, 0);
        // The cursor as an index into the row being built, so a word that moves down takes it along.
        let mut held: Option<(usize, usize)> = None;
        let wide = |l: &[(char, bool)]| l.iter().map(|c| char_width(c.0)).sum::<usize>();
        for (i, c) in self.text.char_indices() {
            if i == self.at {
                held = Some((rows.len() - 1, rows[rows.len() - 1].len()));
            }
            if c == '\n' {
                rows.push(vec![]);
                col = 0;
                continue;
            }
            let label = self
                .fold(c)
                .map(|p| format!("[pasted {} lines]", p.lines().count()));
            let piece: Line = match &label {
                Some(l) => l.chars().map(|c| (c, true)).collect(),
                None => vec![(c, false)],
            };
            for p in piece {
                let w = char_width(p.0);
                if p.0 == ' '
                    && col + w > width
                    && rows.last().is_some_and(|r| r.last() != Some(&(' ', false)))
                {
                    // It stays at the end of the full row, where nobody sees it, or the next one would begin with it.
                    rows.last_mut().expect("never empty").push(p);
                    col = width;
                    continue;
                }
                if col + w > width {
                    let row = rows.last_mut().expect("never empty");
                    let space = row.iter().rposition(|c| c.0 == ' ');
                    let tail = match space {
                        Some(s) if p.0 != ' ' && wide(&row[s + 1..]) + w <= width / 2 => {
                            row.split_off(s + 1)
                        }
                        _ => vec![],
                    };
                    let (r, kept) = (rows.len() - 1, rows[rows.len() - 1].len());
                    if let Some(h) = held.filter(|h| h.0 == r && h.1 >= kept) {
                        held = Some((r + 1, h.1 - kept));
                    }
                    col = wide(&tail);
                    rows.push(tail);
                }
                rows.last_mut().expect("never empty").push(p);
                col += w;
            }
        }
        if self.at == self.text.len() {
            if col >= width {
                rows.push(vec![]);
            }
            held = Some((rows.len() - 1, rows[rows.len() - 1].len()));
        }
        if let Some((r, i)) = held {
            cursor = (wide(&rows[r][..i]).min(width), r);
        }
        (rows, cursor)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn with(text: &str) -> Editor {
        let mut e = Editor::default();
        e.set(text);
        e
    }
    fn rows(e: &Editor, w: usize) -> (Vec<String>, (usize, usize)) {
        let (r, at) = e.layout(w);
        (
            r.iter().map(|l| l.iter().map(|c| c.0).collect()).collect(),
            at,
        )
    }

    #[test]
    fn moves_and_deletes_by_word() {
        let mut e = with("fix the  parser");
        e.word_left();
        e.delete_word_left();
        assert_eq!(e.text(), "fix parser");
        e.home();
        e.word_right();
        e.delete_word_right();
        assert_eq!(e.text(), "fix");
        e.undo();
        assert_eq!(e.text(), "fix parser");
    }

    #[test]
    fn wide_and_combining_characters_move_as_one() {
        let mut e = with("日本e\u{301}x");
        e.left();
        e.left();
        e.backspace();
        assert_eq!(e.text(), "日e\u{301}x");
        e.right();
        e.backspace();
        assert_eq!(e.text(), "日x");
    }

    #[test]
    fn history_keeps_the_draft() {
        let mut e = with("one");
        e.take();
        e.set("two");
        e.take();
        e.set("half");
        e.up();
        e.up();
        assert_eq!(e.text(), "one");
        e.down();
        e.down();
        assert_eq!(e.text(), "half");
    }

    #[test]
    fn wraps_with_the_cursor_inside() {
        assert_eq!(
            rows(&with("日本語abc\nx"), 5),
            (vec!["日本".into(), "語abc".into(), "x".into()], (1, 2))
        );
        let (r, at) = rows(&with("abcd"), 4);
        assert_eq!((r.len(), at), (2, (0, 1)));
        let mut e = with("one two three");
        assert_eq!(
            rows(&e, 10),
            (vec!["one two ".into(), "three".into()], (5, 1))
        );
        e.word_left();
        assert_eq!(rows(&e, 10).1, (0, 1));
    }

    #[test]
    fn every_place_of_the_cursor_is_on_a_row() {
        let mut e = with("a bb ccc 日本語 dddddddddddddd e\n\nf ");
        for w in 2..20 {
            e.at = 0;
            loop {
                let (r, (x, y)) = e.layout(w);
                assert!(y < r.len() && x <= w, "{w} {x} {y}");
                if e.at_end() {
                    break;
                }
                e.right();
            }
        }
    }

    #[test]
    fn paste_is_cleaned_and_folded() {
        let mut e = Editor::default();
        e.insert("a\x1b[31mb\r\nc\rd\u{f0000}");
        assert_eq!(e.text(), "ab\nc\nd");
        let long = "line\n".repeat(84);
        let mut e = with("see ");
        e.insert(&long);
        e.insert("ok");
        assert_eq!(e.text(), format!("see {long}ok"));
        assert_eq!(rows(&e, 60).0, ["see [pasted 84 lines]ok"]);
        let all = e.take();
        e.up();
        assert_eq!(
            (e.text(), rows(&e, 60).0),
            (all, vec!["see [pasted 84 lines]ok".to_string()])
        );
        e.left();
        e.left();
        e.backspace();
        assert_eq!(e.text(), "see ok");
    }

    #[test]
    fn a_little_vim() {
        let mut e = with("one two three");
        e.vim = Vim::Normal;
        "0dw".chars().for_each(|c| assert!(e.vim_key(c)));
        assert_eq!(e.text(), "two three");
        "$b".chars().for_each(|c| assert!(e.vim_key(c)));
        assert!(e.vim_key('C'));
        assert_eq!((e.text().as_str(), e.vim), ("two ", Vim::Insert));
        e.vim = Vim::Normal;
        "uggddo".chars().for_each(|c| assert!(e.vim_key(c)));
        assert_eq!(e.vim, Vim::Insert);
        assert!(!with("x").vim_key('z'));
    }
}
