//! The one thing on top that waits for the user, answered where it stands.

use super::{Hit, Paint, answers, fill, headline, put, put_line, put_right, rect};
use crate::{
    state::{Ask, Choices, Crew, Item},
    text::{Line, clock, fit, width, wrap_plain},
    view::View,
};
use ratatui::{layout::Rect, text::Span};

/// Air above and below.
fn pad(all: Rect) -> u16 {
    (all.height >= 28) as u16
}

/// What stands below the headline.
#[derive(Default)]
struct Below {
    lines: Vec<Line>,
    /// Some of a question had to be left out.
    cut: bool,
    /// For each line of an answer to choose, which one it is.
    picks: Vec<usize>,
}

fn detail(crew: &Crew, view: &View, all: Rect) -> Below {
    let t = &view.theme;
    let w = all.width.saturating_sub(4).min(super::COLUMN + 20) as usize;
    let Some(item) = view.front(crew) else {
        return Below::default();
    };
    // First its beginning; asked for the rest, page by page.
    let most = if view.part > 0 {
        all.height.saturating_sub(12).max(3)
    } else {
        (all.height / 7).clamp(2, 8)
    } as usize;
    let mut out = match &item {
        Item::Question(q) => wrap_plain(&q.detail, w, t.dim()),
        Item::Failed(a) => {
            let last = a.entries.iter().rev().find_map(|e| match &e.what {
                crate::state::What::Said(s) if !s.trim().is_empty() => Some(s),
                _ => None,
            });
            let mut lines = last.map_or(vec![], |s| wrap_plain(s.trim(), w, t.dim()));
            lines.truncate(most.saturating_sub(1).max(1));
            lines.push(vec![Span::styled(
                "The workflow goes on without it.",
                t.dim(),
            )]);
            lines
        }
        Item::Answered(a) => {
            let changed = a.files.len();
            let text = match changed {
                0 => String::new(),
                n => format!(
                    "{} changed in all, on its own branch",
                    crate::text::count(n, "file", "files")
                ),
            };
            wrap_plain(&text, w, t.dim())
        }
        Item::Ended(j) if j.can_go_on() => {
            let done = crew.of(j.id).filter(|a| a.state.good()).count();
            let text = match done {
                0 => "None of its agents was done.".into(),
                n => format!(
                    "{} done and not asked or paid for again.",
                    crate::text::count(n, "agent is", "agents are")
                ),
            };
            wrap_plain(&text, w, t.dim())
        }
        Item::Ended(j) => {
            let files = crew.of(j.id).flat_map(|a| &a.files);
            let mut paths: Vec<_> = files.map(|f| &f.path).collect();
            paths.sort();
            paths.dedup();
            let shared = crew.shared(j.id).count();
            let mut say = vec![];
            if j.kind != crate::Kind::Race && !paths.is_empty() {
                say.push(format!(
                    "{} changed",
                    crate::text::count(paths.len(), "file", "files")
                ));
                if shared > 0 {
                    say.push(format!("{shared} of them by several agents"));
                }
            }
            wrap_plain(&say.join(", "), w, t.dim())
        }
    };
    if view.part > 0 && matches!(item, Item::Question(_)) {
        out.drain(..((view.part - 1) * most).min(out.len().saturating_sub(1)));
    }
    let cut = out.len() > most;
    if cut {
        out.truncate(most);
    }
    let mut picks = vec![];
    if let Item::Question(q) = &item
        && let Ask::Choose(choices) = &q.ask
    {
        // Everything about an answer can be read, unless the screen is too small for that.
        for room in [usize::MAX, 1] {
            let (lines, of) = answers_of(view, choices, w, room);
            if room == 1 || out.len() + lines.len() <= all.height as usize / 3 {
                out.extend(lines);
                picks = of;
                break;
            }
        }
    }
    let cut = cut && matches!(item, Item::Question(_));
    Below {
        lines: out,
        cut,
        picks,
    }
}

/// The answers to choose from, each with its number, on at most `room` lines.
fn answers_of(view: &View, all: &Choices, w: usize, room: usize) -> (Vec<Line>, Vec<usize>) {
    let t = &view.theme;
    let (mut out, mut picks) = (vec![], vec![]);
    for (i, c) in all.list.iter().enumerate().take(9) {
        let on = view.marks.contains(&i);
        let mark = match (all.several, on) {
            (false, _) => "",
            (_, true) => "● ",
            (_, false) => "○ ",
        };
        let from = 3 + width(mark);
        let label = fit(&c.label, w.saturating_sub(from));
        let used = from + width(&label) + 2;
        let mut line = vec![
            Span::styled(format!("{}  ", i + 1), t.strong()),
            Span::styled(mark, if on { t.hot() } else { t.faint() }),
            Span::styled(label, if on { t.strong() } else { t.text() }),
        ];
        if room == 1 || used + width(&c.about) <= w {
            let about = fit(&c.about, w.saturating_sub(used));
            line.push(Span::styled(format!("  {about}"), t.dim()));
            out.push(line);
        } else {
            out.push(line);
            for l in wrap_plain(&c.about, w.saturating_sub(from), t.dim()) {
                let mut line = vec![Span::raw(" ".repeat(from))];
                line.extend(l);
                out.push(line);
            }
        }
        picks.resize(out.len(), i);
    }
    let more = all.list.len().saturating_sub(9);
    if more > 0 {
        let text = format!("{more} more, which only the conversation shows");
        out.push(vec![Span::styled(text, t.warm)]);
    }
    (out, picks)
}

pub(crate) fn height(crew: &Crew, view: &View, all: Rect) -> u16 {
    if view.time.is_some() || view.pair.is_some() || view.front(crew).is_none() {
        return 0;
    }
    let b = detail(crew, view, all);
    2 + b.lines.len() as u16 + b.cut as u16 + 2 * pad(all)
}

impl Paint<'_> {
    pub(super) fn inbox(&mut self, all: Rect, y: u16, h: u16) {
        let t = self.t;
        let band = rect(all.x, y, all.width, h);
        fill(self.buf, band, t.fill);
        let Some(item) = self.view.front(self.crew) else {
            return;
        };
        let Below { lines, cut, picks } = detail(self.crew, self.view, all);
        let all = rect(
            band.x,
            band.y,
            band.width,
            band.height.saturating_sub(pad(all)),
        );
        let r = rect(
            all.x + 2,
            y + (h > 2 + lines.len() as u16 + cut as u16) as u16,
            all.width - 4,
            all.height,
        );
        let r = r.intersection(all);
        let waits = clock(self.now.saturating_sub(item.since()));
        let waits = if item.since() == 0 {
            String::new()
        } else {
            format!("waits {waits}")
        };
        let end = put_right(self.buf, r, r.y, &waits, t.dim());
        let (who, what) = headline(self.crew, &item);
        put(self.buf, all, all.x, r.y, "▸", t.hot());
        let x = put(
            self.buf,
            r,
            r.x,
            r.y,
            &fit(&who, r.width as usize / 2),
            t.strong(),
        );
        let failed = matches!(&item, Item::Failed(a) | Item::Answered(a) if !a.state.good());
        put(
            self.buf,
            r,
            x + 2,
            r.y,
            &fit(&what, end.saturating_sub(x + 4) as usize),
            if failed { t.gone() } else { t.text() },
        );
        let mut y = r.y + 1;
        let more = matches!(&item, Item::Question(q) if matches!(&q.ask, Ask::Choose(c) if c.list.len() > 9));
        let first = lines.len() - picks.len() - more as usize;
        for (i, l) in lines.iter().enumerate() {
            put_line(self.buf, r, y, l);
            let pick = i.checked_sub(first).and_then(|i| picks.get(i));
            if let Some(n) = pick.and_then(|n| char::from_digit(*n as u32 + 1, 10)) {
                let hit = Hit::Press(crossterm::event::KeyCode::Char(n));
                self.hits.spots.push((rect(r.x, y, r.width, 1), hit));
            }
            y += 1;
        }
        if cut {
            put(
                self.buf,
                r,
                r.x,
                y,
                "There is more to read first. y goes on.",
                t.warm,
            );
            y += 1;
        }
        self.hits.cut = cut || y >= all.bottom();
        let keys = answers(self.crew, &item);
        let mut keys: Vec<_> = keys
            .iter()
            .map(|k| (k.0, k.1.as_str(), k.2.as_str()))
            .collect();
        let marked = self.view.marks.len();
        let send = format!("send {}", crate::text::count(marked, "answer", "answers"));
        let several =
            matches!(&item, Item::Question(q) if matches!(&q.ask, Ask::Choose(c) if c.several));
        if several && marked > 0 {
            keys.insert(0, (crossterm::event::KeyCode::Enter, "enter", &send));
        } else if several {
            // Not a key by itself: the numbers above are.
            keys.insert(
                0,
                (
                    crossterm::event::KeyCode::Null,
                    "1-9",
                    "mark, more than one if you like",
                ),
            );
        }
        let n = self.crew.waiting().count();
        let place = if n > 1 {
            format!("{} of {n}", self.view.front + 1)
        } else {
            String::new()
        };
        if n > 1 {
            keys.push((crossterm::event::KeyCode::Tab, "tab", "next"));
        }
        let room = r.width.saturating_sub(width(&place) as u16 + 3);
        if self.view.draft.is_some() || self.view.confirm.is_some() || self.view.finding {
            // The keys mean something else just now.
            let all: Vec<String> = keys.iter().map(|k| format!("{} {}", k.1, k.2)).collect();
            put(
                self.buf,
                r,
                r.x,
                y,
                &fit(&all.join("   "), room as usize),
                t.faint(),
            );
        } else {
            self.keys(rect(r.x, y, room, 1), &keys);
        }
        put_right(self.buf, r, y, &place, t.faint());
    }
}
