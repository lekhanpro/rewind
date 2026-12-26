//! Two agents side by side.

use super::{Paint, dollars, mark, pane::diff, put, put_line, put_right, rect};
use crate::{
    state::Agent,
    text::{Line, clock, count, fit, markdown, short},
    view::Pair,
};
use ratatui::{layout::Rect, text::Span};

impl Paint<'_> {
    pub(super) fn pair(&mut self, r: Rect, p: Pair) {
        let (Some(a), Some(b)) = (self.crew.agent(p.a), self.crew.agent(p.b)) else {
            return;
        };
        // Below this neither side can be read.
        let (left, right) = if r.width >= 90 {
            let w = (r.width - 5) / 2;
            (
                rect(r.x, r.y, w, r.height),
                rect(r.x + w + 5, r.y, w, r.height),
            )
        } else {
            let h = r.height.saturating_sub(1) / 2;
            (
                rect(r.x, r.y, r.width, h),
                rect(r.x, r.y + h + 1, r.width, h),
            )
        };
        let scroll =
            [(left, a, !p.right), (right, b, p.right)].map(|(r, a, on)| self.side(r, a, on));
        self.hits.most_scroll = scroll[0].max(scroll[1]);
    }

    fn side(&mut self, r: Rect, a: &Agent, on: bool) -> usize {
        let t = self.t;
        if on {
            super::fill(self.buf, rect(r.x - 2, r.y, r.width + 2, 1), t.fill);
            put(
                self.buf,
                rect(r.x - 2, r.y, 2, 1),
                r.x - 2,
                r.y,
                "▎",
                t.hot(),
            );
        }
        let (m, style) = mark(a.state, &t, 0.0);
        put(self.buf, r, r.x, r.y, m, style);
        let mut facts: Vec<String> = a.took(self.now).map(clock).into_iter().collect();
        facts.push(short(a.tokens()));
        facts.extend(dollars(std::iter::once(a)));
        let end = put_right(self.buf, r, r.y, &facts.join("   "), t.faint());
        put(
            self.buf,
            r,
            r.x + 2,
            r.y,
            &fit(&a.title, end.saturating_sub(r.x + 4) as usize),
            t.strong(),
        );
        let w = r.width as usize;
        let mut out: Vec<Line> = vec![];
        let said = a.entries.iter().rev().find_map(|e| match &e.what {
            crate::state::What::Said(s) if !s.trim().is_empty() => Some(s.as_str()),
            _ => None,
        });
        let text = if a.result.is_empty() {
            said.unwrap_or("Has said nothing yet.")
        } else {
            &a.result
        };
        out.extend(markdown(text, w, &t));
        out.push(vec![]);
        let (add, del) = a
            .files
            .iter()
            .fold((0, 0), |n, f| (n.0 + f.added, n.1 + f.removed));
        if a.files.is_empty() {
            out.push(vec![Span::styled("No files changed", t.dim())]);
        } else {
            out.push(vec![
                Span::styled(
                    format!("{} changed", count(a.files.len(), "file", "files")),
                    t.dim(),
                ),
                Span::styled(format!("  +{add}"), t.pass()),
                Span::styled(format!("  -{del}"), t.gone()),
            ]);
            out.push(vec![]);
            match &a.diff {
                Some(d) => out.extend(diff(d, w, &t).0),
                None => out.push(vec![Span::styled("Looking at the changes", t.faint())]),
            }
        }
        let body = rect(r.x, r.y + 2, r.width, r.height.saturating_sub(2));
        let most = out.len().saturating_sub(body.height as usize);
        for (i, l) in out
            .iter()
            .skip(self.view.scroll.min(most))
            .take(body.height as usize)
            .enumerate()
        {
            put_line(self.buf, body, body.y + i as u16, l);
        }
        most
    }
}
