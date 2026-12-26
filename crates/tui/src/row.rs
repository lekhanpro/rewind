//! Rows of the conversation: styled text that knows how it was wrapped, so that it can be copied as it was written.

use crate::{
    app::At,
    clean::{Seen, char_width, visible, width},
    theme::Theme,
};
use ratatui::{
    style::{Color, Modifier, Style},
    text::Span,
};
use rw_core::RunId;

pub type Styled = Vec<(char, Style)>;

/// How a row continues the one above it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Join {
    #[default]
    Line,
    /// Wrapped at a space.
    Space,
    /// Wrapped inside a word.
    Glue,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Act {
    /// Open or close a part of the conversation.
    Toggle(u64),
    Go(At),
    Lane(RunId),
}

#[derive(Clone, Debug, Default)]
pub struct Row {
    pub spans: Vec<Span<'static>>,
    pub join: Join,
    /// Fills the row behind the text, from this column on.
    pub fill: Option<(Color, u16)>,
    /// What the user said reaches across the whole screen.
    pub wide: bool,
    pub act: Option<Act>,
    /// Stands at the right end of the row, and is not part of the text.
    pub right: Option<(String, Style)>,
    /// Stands left of the text, in the margin.
    pub mark: Option<(char, Style)>,
    /// The copy of the companion that belongs to this lane has its top left corner here.
    pub pet: Option<RunId>,
    /// Columns at the start that are not part of the text when it is copied.
    pub lead: u16,
    /// In a diff: the line that it shows.
    pub line: Option<usize>,
    /// On the pages with changes: what it is about.
    pub spot: Option<crate::review::Spot>,
}

impl Row {
    pub fn new(spans: Vec<Span<'static>>) -> Self {
        Row {
            spans,
            ..Default::default()
        }
    }
    pub fn text(s: impl Into<String>, style: Style) -> Self {
        Row::new(vec![Span::styled(s.into(), style)])
    }
    pub fn act(mut self, act: Act) -> Self {
        self.act = Some(act);
        self
    }
    pub fn mark(mut self, c: char, style: Style) -> Self {
        self.mark = Some((c, style));
        self
    }
    pub fn width(&self) -> usize {
        self.spans.iter().map(|s| width(&s.content)).sum()
    }
    pub fn plain(&self) -> String {
        self.spans.iter().map(|s| s.content.as_ref()).collect()
    }
    /// Shift to the right by `n` columns that are not part of the text.
    pub fn indent(mut self, n: u16) -> Self {
        self.spans.insert(0, Span::raw(" ".repeat(n as usize)));
        self.lead += n;
        if let (Some(f), false) = (&mut self.fill, self.wide) {
            f.1 += n;
        }
        self
    }
}

pub fn styled(s: &str, style: Style) -> Styled {
    s.chars().map(|c| (c, style)).collect()
}

pub fn spans(chars: &[(char, Style)]) -> Vec<Span<'static>> {
    let mut out: Vec<Span<'static>> = vec![];
    for &(c, style) in chars {
        match out.last_mut() {
            Some(s) if s.style == style => s.content.to_mut().push(c),
            _ => out.push(Span::styled(c.to_string(), style)),
        }
    }
    out
}

/// File content with every hidden character spelled out.
pub fn seen(text: &str, style: Style, t: &Theme) -> Styled {
    visible(text)
        .into_iter()
        .map(|(c, how)| {
            let style = match how {
                Seen::Plain => style,
                Seen::Tab => style.fg(t.rule),
                Seen::Control => Style::new()
                    .fg(t.ground)
                    .bg(t.hot)
                    .add_modifier(Modifier::BOLD),
            };
            (c, style)
        })
        .collect()
}

/// Break at spaces, or inside a word that is longer than a whole row. `first` and `rest` go before the rows.
pub fn wrap(text: &[(char, Style)], max: usize, first: &str, rest: &str, lead: Style) -> Vec<Row> {
    let mut out: Vec<Row> = vec![];
    let mut from = 0;
    let mut join = Join::Line;
    while from < text.len() || out.is_empty() {
        let prefix = if out.is_empty() { first } else { rest };
        let room = max.saturating_sub(width(prefix)).max(2);
        let (mut used, mut to, mut space) = (0, from, None);
        while to < text.len() && used + char_width(text[to].0) <= room {
            used += char_width(text[to].0);
            if text[to].0 == ' ' {
                space = Some(to);
            }
            to += 1;
        }
        let mut next = to;
        let mut how = Join::Glue;
        if to < text.len() {
            if text[to].0 == ' ' {
                (next, how) = (to + 1, Join::Space);
            } else if let Some(s) = space.filter(|&s| s > from) {
                (to, next, how) = (s, s + 1, Join::Space);
            }
            next = next.max(from + 1);
        }
        let mut row = styled(prefix, lead);
        row.extend_from_slice(&text[from..to.max(from)]);
        out.push(Row {
            spans: spans(&row),
            join,
            lead: if out.is_empty() {
                0
            } else {
                width(prefix) as u16
            },
            ..Default::default()
        });
        join = how;
        from = next;
    }
    out
}

/// Break exactly at the edge, as code must be.
pub fn chop(text: &[(char, Style)], max: usize) -> Vec<Styled> {
    let max = max.max(2);
    let mut out = vec![vec![]];
    let mut used = 0;
    for &(c, s) in text {
        let w = char_width(c);
        if used + w > max {
            out.push(vec![]);
            used = 0;
        }
        used += w;
        out.last_mut().expect("never empty").push((c, s));
    }
    out
}

/// A line of code or output over as many rows as it needs: broken after a word where that is near, with the rest set in. Copied, it is
/// one line again.
pub fn folded(text: &[(char, Style)], max: usize) -> Vec<Row> {
    let max = max.max(2);
    let before = text.iter().take_while(|c| c.0 == ' ').count();
    let hang = if max >= 24 {
        (before + 2).min(max / 3)
    } else {
        0
    };
    let mut out: Vec<Row> = vec![];
    let mut from = 0;
    while from < text.len() || out.is_empty() {
        let inset = if out.is_empty() { 0 } else { hang };
        let room = max - inset;
        let (mut used, mut to) = (0, from);
        while to < text.len() && used + char_width(text[to].0) <= room {
            used += char_width(text[to].0);
            to += 1;
        }
        if to < text.len() {
            // Only as far back as is not a waste of the row.
            let (mut back, mut at) = (0, to);
            while at > from + 1 && back <= room / 3 {
                let (last, next) = (text[at - 1].0, text[at].0);
                if last == ' ' && next != ' ' || ",;)]}/|&".contains(last) && next != last {
                    to = at;
                    break;
                }
                back += char_width(last);
                at -= 1;
            }
        }
        let to = to.max(from + 1).min(text.len());
        let mut row = Row::new(spans(&text[from..to]));
        if !out.is_empty() {
            row = row.indent(inset as u16);
            row.join = Join::Glue;
        }
        out.push(row);
        from = to;
        if text.is_empty() {
            break;
        }
    }
    out
}

pub fn wrap_plain(s: &str, max: usize, style: Style) -> Vec<Row> {
    s.lines()
        .flat_map(|l| wrap(&styled(l, style), max, "", "", style))
        .collect()
}
