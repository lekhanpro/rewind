//! The prompt: a small multi-line editor with history.

use crate::clean::{char_width, clean};

#[derive(Clone, Debug, Default)]
pub struct Editor {
    text: String,
    /// Byte offset, always on a character boundary.
    at: usize,
    history: Vec<String>,
    browsing: Option<usize>,
    draft: String,
}

impl Editor {
    pub fn text(&self) -> &str {
        &self.text
    }
    pub fn is_empty(&self) -> bool {
        self.text.is_empty()
    }
    pub fn set(&mut self, text: &str) {
        self.text = clean(text);
        self.at = self.text.len();
        self.browsing = None;
    }
    pub fn insert(&mut self, text: &str) {
        let text = clean(&text.replace("\r\n", "\n").replace('\r', "\n"));
        self.text.insert_str(self.at, &text);
        self.at += text.len();
        self.browsing = None;
    }
    /// Empties the prompt and remembers it.
    pub fn take(&mut self) -> String {
        let text = std::mem::take(&mut self.text);
        self.at = 0;
        self.browsing = None;
        if !text.trim().is_empty() && self.history.last() != Some(&text) {
            self.history.push(text.clone());
        }
        text
    }

    fn before(&self, from: usize) -> usize {
        let mut i = from;
        while let Some(c) = self.text[..i].chars().next_back() {
            i -= c.len_utf8();
            // Step over combining marks together with their base.
            if char_width(c) > 0 || c == '\n' {
                break;
            }
        }
        i
    }
    fn after(&self, from: usize) -> usize {
        let mut chars = self.text[from..].char_indices().skip(1);
        chars
            .find(|(_, c)| char_width(*c) > 0 || *c == '\n')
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
        self.at = if self.at < self.text.len() {
            self.after(self.at)
        } else {
            self.at
        };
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
        self.text.replace_range(from..to, "");
        self.at = from;
        self.browsing = None;
    }
    pub fn backspace(&mut self) {
        self.cut(self.before(self.at), self.at);
    }
    pub fn delete(&mut self) {
        if self.at < self.text.len() {
            self.cut(self.at, self.after(self.at));
        }
    }
    pub fn delete_word_left(&mut self) {
        self.cut(self.word_before(), self.at);
    }
    pub fn delete_word_right(&mut self) {
        self.cut(self.at, self.word_after());
    }
    pub fn delete_to_start(&mut self) {
        self.cut(self.line_start(), self.at);
    }
    pub fn delete_to_end(&mut self) {
        self.cut(self.at, self.line_end());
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

    pub fn older(&mut self) {
        let i = match self.browsing {
            None => {
                self.draft = self.text.clone();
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

    /// The text broken into rows of at most `width` columns, and the cursor's column and row.
    pub fn layout(&self, width: usize) -> (Vec<String>, (usize, usize)) {
        let width = width.max(2);
        let mut rows = vec![String::new()];
        let mut col = 0;
        let mut cursor = (0, 0);
        for (i, c) in self.text.char_indices() {
            let w = char_width(c);
            if c != '\n' && col + w > width {
                rows.push(String::new());
                col = 0;
            }
            if i == self.at {
                cursor = (col, rows.len() - 1);
            }
            if c == '\n' {
                rows.push(String::new());
                col = 0;
            } else {
                rows.last_mut().expect("never empty").push(c);
                col += w;
            }
        }
        if self.at == self.text.len() {
            if col >= width {
                rows.push(String::new());
                col = 0;
            }
            cursor = (col, rows.len() - 1);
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
        let e = with("日本語abc\nx");
        let (rows, at) = e.layout(5);
        assert_eq!(rows, ["日本", "語abc", "x"]);
        assert_eq!(at, (1, 2));
        let (rows, at) = with("abcd").layout(4);
        assert_eq!((rows.len(), at), (2, (0, 1)));
    }

    #[test]
    fn paste_is_cleaned() {
        let mut e = Editor::default();
        e.insert("a\x1b[31mb\r\nc\rd");
        assert_eq!(e.text(), "ab\nc\nd");
    }
}
