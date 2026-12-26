//! Reading changes on the pages of `/diff` and `/apply`: searching, folding, jumping between files, and comments on
//! lines, which go to the agent all together when the user sends them and not before.

use crate::{
    app::{App, Page, Tone},
    clean::{fit, fit_end, one_line, visible_name, width},
    diff::{DiffFile, DiffLine, Mark},
    draw::{hunks, put},
    row::{Row, styled, wrap},
};
use crossterm::event::KeyCode;
use ratatui::{
    buffer::Buffer,
    layout::{Position, Rect},
    style::{Modifier, Style},
    text::Span,
};
use rw_core::StepId;
use std::collections::BTreeMap;

/// Far more than anyone reads, but no wall: a page this long says so.
const LONGEST: usize = 20_000;
const MAX_COMMENT: usize = 2_000;
/// Of the line that a comment is about, for the agent.
const MAX_CODE: usize = 400;

/// What a row of the page is about.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Spot {
    /// The name of a file, by its place on the page.
    File(usize),
    /// A line, by its file and its place there, both as in the diff.
    Line(usize, usize),
}

#[derive(Default)]
pub struct Reading {
    folded: bool,
    marked: Option<Spot>,
    /// Is to be seen after the rows were made again.
    follow: Option<Spot>,
    query: String,
    field: Option<Field>,
    /// Stands in place of the keys until the next one.
    said: Option<String>,
    /// Not sent yet.
    comments: BTreeMap<StepId, Vec<Comment>>,
}

/// What is being typed at the foot of the page.
struct Field {
    /// The line it is about. None for a search.
    line: Option<Spot>,
    text: String,
}

struct Comment {
    path: String,
    number: u32,
    mark: Mark,
    code: String,
    text: String,
}

impl Comment {
    fn is_on(&self, path: &str, line: &DiffLine) -> bool {
        self.path == path
            && self.number == line.number
            && self.mark == line.mark
            && self.code == line.text
    }
}

/// The lines of a file with their places in the whole diff.
pub fn rows(app: &App, step: StepId, n: usize, f: &DiffFile, w: usize) -> (Vec<Row>, usize) {
    let t = &app.theme;
    let folded = app.reading.folded.then(|| hunks::folded(f));
    let (rows, cut) = match &folded {
        Some((shown, _)) => hunks::rows(shown, LONGEST, w, t),
        None => hunks::rows(f, LONGEST, w, t),
    };
    let place = |line: usize| folded.as_ref().map_or(line, |(_, places)| places[line]);
    let mut comments = app.reading.comments.get(&step).into_iter().flatten();
    if !comments.any(|c| c.path == f.path) {
        let spot = |mut r: Row| {
            r.spot = r.line.take().map(|l| Spot::Line(n, place(l)));
            r
        };
        return (rows.into_iter().map(spot).collect(), cut);
    }
    let mut out: Vec<Row> = vec![];
    let mut rows = rows.into_iter().peekable();
    while let Some(mut row) = rows.next() {
        let line = row.line.take();
        row.spot = line.map(|l| Spot::Line(n, place(l)));
        out.push(row);
        let Some(line) = line.filter(|l| rows.peek().is_none_or(|r| r.line != Some(*l))) else {
            continue;
        };
        if let Some(c) = app.reading.comment(step, f, place(line)) {
            let text = styled(&visible_name(&c.text), t.text());
            let said = wrap(&text, w.saturating_sub(6), "» ", "  ", t.hot());
            out.extend(said.into_iter().map(|r| r.indent(6)));
        }
    }
    (out, cut)
}

/// Whether something can be left out of this file.
fn folds(f: &DiffFile) -> bool {
    hunks::folded(f).1.len() < f.lines.iter().filter(|l| l.mark != Mark::Gap).count()
}

impl Reading {
    fn comment(&self, step: StepId, f: &DiffFile, line: usize) -> Option<&Comment> {
        let line = f.lines.get(line)?;
        self.comments
            .get(&step)?
            .iter()
            .find(|c| c.is_on(&f.path, line))
    }

    fn count(&self, step: StepId) -> usize {
        self.comments.get(&step).map_or(0, Vec::len)
    }

    /// Comments from before the last changes come along, if their lines are still there.
    fn carry(&mut self, step: StepId, files: &[DiffFile]) {
        let mut found = vec![];
        for (_, old) in self.comments.iter_mut().filter(|(s, _)| **s != step) {
            old.retain_mut(|c| {
                let file = files.iter().find(|f| f.path == c.path);
                let lines = file.into_iter().flat_map(|f| &f.lines);
                let same = lines.filter(|l| l.mark == c.mark && l.text == c.code);
                let Some(line) = same.min_by_key(|l| l.number.abs_diff(c.number)) else {
                    return true;
                };
                c.number = line.number;
                let text = std::mem::take(&mut c.text);
                let (path, code) = (c.path.clone(), c.code.clone());
                found.push(Comment {
                    path,
                    code,
                    text,
                    ..*c
                });
                false
            });
        }
        if !found.is_empty() {
            self.comments.entry(step).or_default().extend(found);
        }
        self.comments.retain(|_, all| !all.is_empty());
    }
}

/// The first row of every file and line.
fn stops(rows: &[Row]) -> Vec<(usize, Spot)> {
    let mut out: Vec<(usize, Spot)> = vec![];
    for (n, row) in rows.iter().enumerate() {
        if let Some(spot) = row.spot.filter(|s| out.last().is_none_or(|(_, o)| o != s)) {
            out.push((n, spot));
        }
    }
    out
}

fn has(text: &str, query: &str) -> bool {
    // As in most editors: a capital letter means that it matters.
    match query.chars().any(char::is_uppercase) {
        true => text.contains(query),
        false => text.to_lowercase().contains(query),
    }
}

impl App {
    /// The step whose changes are on the page.
    fn page_step(&self) -> Option<StepId> {
        match &self.page {
            Some(Page::Diff { step }) => Some(*step),
            Some(Page::Review {
                step,
                picking: None,
                sent: false,
                ..
            }) => Some(*step),
            _ => None,
        }
    }

    pub(crate) fn start_reading(&mut self) {
        self.reading.marked = None;
        self.reading.follow = None;
        self.reading.field = None;
        self.reading.query.clear();
        self.reading.said = None;
    }

    /// Before the rows of the page are made.
    pub(crate) fn bring_comments(&mut self) {
        if let Some(step) = self.page_step()
            && self.reading.comments.keys().any(|s| *s != step)
            && let Some(files) = self.diffs.get(&(step, true)).cloned()
        {
            self.reading.carry(step, &files);
        }
    }

    /// After that: what was in view before stays there.
    pub(crate) fn follow_mark(&mut self, rows: &[Row]) {
        let Some(want) = self.reading.follow.take() else {
            return;
        };
        let stops = stops(rows);
        // When it was folded away, whatever is left after it.
        let found = stops.iter().find(|(_, s)| match (want, s) {
            (Spot::Line(f, l), Spot::Line(g, m)) => (f, l) <= (*g, *m),
            (want, s) => want == *s,
        });
        if let Some(&(row, spot)) = found {
            if self.reading.marked.is_some() {
                self.reading.marked = Some(spot);
            }
            self.show_row(row);
        }
    }

    fn show_row(&mut self, row: usize) {
        let room = (self.hits.text.height as usize).max(3);
        let (first, last) = (row.saturating_sub(1), (row + 3).saturating_sub(room));
        self.page_scroll = self.page_scroll.clamp(last.min(first), first);
    }

    fn page_stops(&self) -> Vec<(usize, Spot)> {
        self.page_rows.as_ref().map_or(vec![], |r| stops(&r.1))
    }

    fn in_view(&self, row: usize) -> bool {
        let from = self.page_scroll;
        (from..from + self.hits.text.height as usize).contains(&row)
    }

    /// The row of the mark, if it can be seen.
    fn marked_row(&self, stops: &[(usize, Spot)]) -> Option<usize> {
        let marked = self.reading.marked?;
        let row = stops.iter().find(|(_, s)| *s == marked)?.0;
        self.in_view(row).then_some(row)
    }

    /// The marked line of code with its file.
    fn line_at(&self, spot: Spot) -> Option<(&DiffFile, &DiffLine)> {
        let Spot::Line(f, l) = spot else { return None };
        let file = self.diffs.get(&(self.page_step()?, true))?.get(f)?;
        Some((file, file.lines.get(l)?))
    }

    /// Where a comment could go now.
    fn can_comment(&self) -> Option<Spot> {
        let marked = self
            .reading
            .marked
            .filter(|_| self.marked_row(&self.page_stops()).is_some())?;
        let (_, line) = self.line_at(marked)?;
        (!matches!(line.mark, Mark::Gap | Mark::Note)).then_some(marked)
    }

    /// The keys of these pages that others do not have. False when it is none of them.
    pub(crate) fn reading_key(&mut self, code: KeyCode, ctrl: bool) -> bool {
        self.reading.said = None;
        if self.reading.field.is_some() {
            self.field_key(code, ctrl);
            return true;
        }
        let Some(step) = self.page_step() else {
            return false;
        };
        let stops = self.page_stops();
        if ctrl || stops.is_empty() {
            return false;
        }
        let list = matches!(self.page, Some(Page::Diff { .. }));
        match code {
            KeyCode::Char('j') => self.mark_next(&stops, true),
            KeyCode::Char('k') => self.mark_next(&stops, false),
            // On the other page they choose an answer.
            KeyCode::Down if list => self.mark_next(&stops, true),
            KeyCode::Up if list => self.mark_next(&stops, false),
            KeyCode::Char(']') => self.next_file(&stops, true),
            KeyCode::Char('[') => self.next_file(&stops, false),
            KeyCode::Char('/') => {
                self.reading.field = Some(Field {
                    line: None,
                    text: String::new(),
                });
            }
            KeyCode::Char('n') if !self.reading.query.is_empty() => self.next_match(true),
            KeyCode::Char('N') if !self.reading.query.is_empty() => self.next_match(false),
            KeyCode::Char('f') if self.can_fold() => self.fold(!self.reading.folded, &stops),
            KeyCode::Char('c') => match self.can_comment() {
                Some(spot) => {
                    let (file, _) = self.line_at(spot).unzip();
                    let Spot::Line(_, line) = spot else {
                        return true;
                    };
                    let old = file.and_then(|f| self.reading.comment(step, f, line));
                    let text = old.map_or(String::new(), |c| c.text.clone());
                    let line = Some(spot);
                    self.reading.field = Some(Field { line, text });
                }
                None => self.reading.said = Some("j and k mark the line to comment on".into()),
            },
            KeyCode::Char('s') if self.reading.count(step) > 0 => self.send_comments(step),
            _ => return false,
        }
        self.touch();
        true
    }

    fn mark_next(&mut self, stops: &[(usize, Spot)], down: bool) {
        let lines = || stops.iter().filter(|(_, s)| matches!(s, Spot::Line(..)));
        let at = self.marked_row(stops);
        let next = match (at, down) {
            (Some(at), true) => lines().find(|(r, _)| *r > at),
            (Some(at), false) => lines().rev().find(|(r, _)| *r < at),
            (None, true) => lines().find(|(r, _)| self.in_view(*r)),
            (None, false) => lines().rev().find(|(r, _)| self.in_view(*r)),
        };
        match next {
            // What lies between, such as a warning, is not jumped over.
            Some(&(row, spot))
                if at.is_none_or(|at| at.abs_diff(row) < self.hits.text.height as usize) =>
            {
                self.reading.marked = Some(spot);
                self.show_row(row);
            }
            _ => {
                self.reading.marked = None;
                self.page_scroll = match down {
                    true => self.page_scroll + 1,
                    false => self.page_scroll.saturating_sub(1),
                };
            }
        }
    }

    fn next_file(&mut self, stops: &[(usize, Spot)], down: bool) {
        let files = || stops.iter().filter(|(_, s)| matches!(s, Spot::File(_)));
        let at = self.marked_row(stops);
        let next = match (at, down) {
            (Some(at), true) => files().find(|(r, _)| *r > at),
            (Some(at), false) => files().rev().find(|(r, _)| *r < at),
            (None, true) => files().find(|(r, _)| *r > self.page_scroll),
            (None, false) => files().rev().find(|(r, _)| *r < self.page_scroll),
        };
        if let Some(&(row, spot)) = next {
            self.reading.marked = Some(spot);
            self.page_scroll = row;
        }
    }

    fn matches(&self) -> Vec<(usize, Spot)> {
        let query = &self.reading.query;
        let Some((_, rows)) = self.page_rows.as_ref().filter(|_| !query.is_empty()) else {
            return vec![];
        };
        let mut out = stops(rows);
        out.retain(|(row, spot)| match self.line_at(*spot) {
            Some((_, line)) => has(&line.text, query),
            None => has(&rows[*row].plain(), query),
        });
        out
    }

    fn next_match(&mut self, down: bool) {
        let all = self.matches();
        let at = self.marked_row(&self.page_stops());
        let next = match (at, down) {
            (Some(at), true) => all.iter().find(|(r, _)| *r > at),
            (Some(at), false) => all.iter().rev().find(|(r, _)| *r < at),
            (None, true) => all.iter().find(|(r, _)| *r >= self.page_scroll),
            (None, false) => all.iter().rev().find(|(r, _)| *r < self.page_scroll),
        };
        let around = if down { all.first() } else { all.last() };
        match next.or(around) {
            Some(&(row, spot)) => {
                self.reading.marked = Some(spot);
                self.show_row(row);
            }
            None => {
                let query = one_line(&self.reading.query);
                let more = match self.reading.folded {
                    true => ". f unfolds the rest",
                    false => "",
                };
                self.reading.said = Some(format!("Nothing here has \"{query}\"{more}"));
            }
        }
    }

    fn can_fold(&self) -> bool {
        let step = self.page_step();
        let files = step.and_then(|s| self.diffs.get(&(s, true)));
        files.is_some_and(|f| f.iter().any(folds))
    }

    fn fold(&mut self, folded: bool, stops: &[(usize, Spot)]) {
        self.reading.folded = folded;
        let first = stops.iter().find(|(r, _)| self.in_view(*r));
        let marked = self
            .reading
            .marked
            .filter(|_| self.marked_row(stops).is_some());
        self.reading.marked = marked;
        self.reading.follow = marked.or(first.map(|(_, s)| *s));
        self.changed();
    }

    fn field_key(&mut self, code: KeyCode, ctrl: bool) {
        let Some(field) = &mut self.reading.field else {
            return;
        };
        match code {
            KeyCode::Char('u') if ctrl => field.text.clear(),
            KeyCode::Char(c) if !ctrl && field.text.len() < MAX_COMMENT => field.text.push(c),
            KeyCode::Backspace => drop(field.text.pop()),
            KeyCode::Esc => self.reading.field = None,
            KeyCode::Enter => {
                let Some(Field { line, text }) = self.reading.field.take() else {
                    return;
                };
                match line {
                    Some(spot) => self.keep_comment(spot, text.trim()),
                    None => {
                        self.reading.query = text;
                        if !self.reading.query.is_empty() {
                            self.next_match(true);
                        }
                    }
                }
            }
            _ => {}
        }
        self.touch();
    }

    /// Into what is being typed at the foot. False when nothing is.
    pub(crate) fn field_paste(&mut self, text: &str) -> bool {
        let Some(field) = &mut self.reading.field else {
            return false;
        };
        let words: Vec<_> = text.split_whitespace().collect();
        let words = words
            .join(" ")
            .chars()
            .take(MAX_COMMENT)
            .collect::<String>();
        field.text.push_str(&words);
        self.touch();
        true
    }

    /// Without words the one that was there goes.
    fn keep_comment(&mut self, spot: Spot, text: &str) {
        let (Some(step), Some((file, line))) = (self.page_step(), self.line_at(spot)) else {
            return;
        };
        let new = Comment {
            path: file.path.clone(),
            number: line.number,
            mark: line.mark,
            code: line.text.clone(),
            text: text.into(),
        };
        let same = |c: &Comment| {
            (&c.path, c.number, c.mark, &c.code) == (&new.path, new.number, new.mark, &new.code)
        };
        let mut all = self.reading.comments.remove(&step).unwrap_or_default();
        all.retain(|c| !same(c));
        if !text.is_empty() {
            all.push(new);
        }
        if !all.is_empty() {
            self.reading.comments.insert(step, all);
        }
        self.reading.follow = Some(spot);
        self.changed();
    }

    /// All comments as one prompt, in the order of the page.
    fn send_comments(&mut self, step: StepId) {
        let mut all = self.reading.comments.remove(&step).unwrap_or_default();
        let files = self.diffs.get(&(step, true)).cloned();
        let place = |c: &Comment| {
            let files = files.iter().flat_map(|f| f.iter()).enumerate();
            let mut same = files.filter(|(_, f)| f.path == c.path);
            same.next()
                .map(|(n, f)| (n, f.lines.iter().position(|l| c.is_on(&f.path, l))))
        };
        all.sort_by_key(place);
        let mut out = String::from("My comments on your changes:");
        for c in &all {
            let (sign, which) = match c.mark {
                Mark::Added => ("+", ""),
                Mark::Removed => ("-", " before your changes"),
                _ => (" ", ""),
            };
            let code = fit(&c.code, MAX_CODE);
            out.push_str(&format!(
                "\n\n{}, line {}{which}:\n    {sign} {code}\n{}",
                c.path, c.number, c.text
            ));
        }
        self.close_page();
        self.end_travel(true);
        // What is being written stays.
        let draft = self.editor.take();
        self.editor.set(&out);
        self.submit();
        if self.editor.is_empty() {
            self.editor.set(&draft);
        }
    }

    /// Says that comments wait when the page with them is left.
    pub(crate) fn comments_wait(&mut self) {
        let Some(step) = self.page_step() else { return };
        self.reading.field = None;
        let text = match self.reading.count(step) {
            0 => return,
            1 => "Your comment is not sent yet. /diff has it".to_string(),
            n => format!("Your {n} comments are not sent yet. /diff has them"),
        };
        self.say(text, Tone::Plain);
    }

    /// For the last line: the keys that do something now.
    pub(crate) fn reading_hints(&self) -> Vec<(&'static str, String)> {
        let mut out: Vec<(&'static str, String)> = vec![];
        let stops = self.page_stops();
        let Some(step) = self.page_step().filter(|_| !stops.is_empty()) else {
            return out;
        };
        let sent = self.reading.count(step);
        if sent > 0 {
            let s = if sent == 1 { "" } else { "s" };
            out.push(("s", format!("send {sent} comment{s}")));
        }
        if self.can_comment().is_some() {
            out.push(("c", "comment".into()));
        } else if stops.iter().any(|(_, s)| matches!(s, Spot::Line(..))) {
            out.push(("j k", "mark a line".into()));
        }
        let matches = self.matches();
        match matches.len() {
            0 => out.push(("/", "search".into())),
            n => {
                let marked = self.reading.marked;
                let at = matches.iter().position(|(_, s)| Some(*s) == marked);
                let at = at.map_or("-".into(), |i| (i + 1).to_string());
                out.push(("n N", format!("match {at} of {n}")));
            }
        }
        if self.can_fold() {
            let what = if self.reading.folded {
                "unfold"
            } else {
                "fold"
            };
            out.push(("f", what.into()));
        }
        let files = stops.iter().filter(|(_, s)| matches!(s, Spot::File(_)));
        if files.count() > 1 {
            out.push(("[ ]", "files".into()));
        }
        out
    }

    /// Whether the last line has something else than the keys.
    pub(crate) fn foot_taken(&self) -> bool {
        self.reading.field.is_some() || self.reading.said.is_some()
    }

    /// What is typed at the foot, or was said about it. Gives the cursor.
    pub(crate) fn draw_field(&self, buf: &mut Buffer, area: Rect) -> Option<Position> {
        let t = &self.theme;
        let Some(field) = self.reading.field.as_ref() else {
            let said = self.reading.said.as_deref()?;
            put(buf, area, area.x, area.y, said, t.dim());
            return None;
        };
        let label = match field.line.and_then(|s| self.line_at(s)) {
            Some((f, l)) => {
                let name = visible_name(&f.path);
                format!("{}:{}  ", fit_end(&name, area.width as usize / 3), l.number)
            }
            None => "/".into(),
        };
        let x = put(buf, area, area.x, area.y, &label, t.hot());
        let text = visible_name(&field.text);
        let room = (area.right().saturating_sub(x) as usize).saturating_sub(1);
        let x = put(buf, area, x, area.y, &fit_end(&text, room), t.text());
        let what = match field.line {
            Some(_) => "  enter keeps it, esc leaves it",
            None => "  enter searches, esc leaves it",
        };
        if x as usize + 1 + width(what) <= area.right() as usize {
            put(buf, area, x + 1, area.y, what, t.faint());
        }
        Some(Position::new(x.min(area.right() - 1), area.y))
    }

    /// The mark, and the words that were searched for.
    pub(crate) fn dress(&self, row: &Row, first: bool) -> Row {
        let mut row = row.clone();
        if first && row.spot.is_some() && row.spot == self.reading.marked {
            row = row.mark('▸', self.theme.hot());
        }
        if !self.reading.query.is_empty() && row.spot.is_some() {
            row.spans = lit(&row.spans, &self.reading.query);
        }
        row
    }
}

/// With what matches `query` standing out.
fn lit(spans: &[Span<'static>], query: &str) -> Vec<Span<'static>> {
    let exact = query.chars().any(char::is_uppercase);
    let low = |c: char| match exact {
        true => c,
        false => c.to_lowercase().next().unwrap_or(c),
    };
    let query: Vec<char> = query.chars().collect();
    let mut chars: Vec<(char, Style)> = vec![];
    for s in spans {
        chars.extend(s.content.chars().map(|c| (c, s.style)));
    }
    let mut from = 0;
    while from + query.len() <= chars.len() {
        let here = &mut chars[from..from + query.len()];
        if here.iter().zip(&query).all(|(c, q)| low(c.0) == *q) {
            for c in here {
                c.1 = c.1.add_modifier(Modifier::REVERSED);
            }
            from += query.len();
        } else {
            from += 1;
        }
    }
    crate::row::spans(&chars)
}
