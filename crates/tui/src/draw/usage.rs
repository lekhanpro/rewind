//! The page of `/cost` and `/context`: what fills the memory of the model, and where the tokens went. Everything grows into place.

use super::{put, put_right, put_row, rect};
use crate::{
    anim::{out_cubic, progress},
    app::{App, ms},
    clean::fit,
    row::wrap_plain,
    theme::{Theme, mix},
};
use ratatui::{
    buffer::Buffer,
    layout::Rect,
    style::{Color, Style},
};
use rw_core::{Usage, number};

/// What fills the memory of the model, read from the report of the engine.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Memory {
    limit: u64,
    /// The largest first.
    parts: Vec<(u64, String)>,
    /// What the report says after that.
    more: String,
}

impl Memory {
    /// "About 12,000 of 150,000 tokens", then a line for each part with its number in front. None for anything else.
    pub fn read(text: &str) -> Option<Memory> {
        let number = |w: &str| w.replace(',', "").parse::<u64>().ok();
        let mut lines = text.lines();
        let first: Vec<&str> = lines.next()?.split_whitespace().collect();
        let limit = match first[..] {
            ["About", _, "of", limit, "tokens,", ..] => number(limit).filter(|n| *n > 0)?,
            _ => return None,
        };
        let mut out = Memory {
            limit,
            ..Default::default()
        };
        for line in lines.map(str::trim) {
            let part = line.split_once("  ").filter(|_| out.more.is_empty());
            match part.and_then(|(n, what)| Some((number(n)?, what.trim().to_string()))) {
                Some(part) => out.parts.push(part),
                None if line.is_empty() => {}
                None => {
                    if !out.more.is_empty() {
                        out.more.push(' ');
                    }
                    out.more.push_str(line);
                }
            }
        }
        out.parts.sort_by_key(|p| std::cmp::Reverse(p.0));
        (!out.parts.is_empty()).then_some(out)
    }
}

struct Sheet<'a> {
    buf: &'a mut Buffer,
    t: Theme,
    r: Rect,
    y: u16,
}

impl Sheet<'_> {
    fn head(&mut self, left: &str, right: &str) {
        let line = rect(self.r.x, self.y, self.r.width, 1);
        put(self.buf, line, line.x, self.y, left, self.t.strong());
        put_right(self.buf, line, self.y, right, self.t.dim());
        self.y += 1;
    }

    /// Pieces of a whole beside each other. `grown`: how far they are drawn, 0 to 1.
    fn bar(&mut self, whole: u64, pieces: &[(u64, Color)], grown: f32) {
        let w = self.r.width as f32;
        let mut sum = 0u64;
        let mut x = self.r.x;
        let there = pieces.iter().filter(|p| p.0 > 0).count();
        let mut end = 0;
        for (i, (n, color)) in pieces.iter().filter(|p| p.0 > 0).enumerate() {
            sum += n;
            // Whatever is there can be seen, also when it is little.
            let left = (there - i - 1) as u16;
            let to = (sum as f32 / whole.max(1) as f32 * w).round() as u16;
            let to = to.max(end + 1).min(self.r.width.saturating_sub(left));
            end = to;
            let to = self.r.x + ((to as f32) * grown) as u16;
            while x < to.min(self.r.right()) {
                put(self.buf, self.r, x, self.y, "█", *color);
                x += 1;
            }
        }
        while x < self.r.right() {
            put(
                self.buf,
                self.r,
                x,
                self.y,
                "░",
                mix(self.t.ground, self.t.ink, 0.16),
            );
            x += 1;
        }
        self.y += 1;
    }

    fn legend(&mut self, color: Color, name: &str, n: u64, whole: u64, grown: f32) {
        let r = rect(self.r.x, self.y, self.r.width.min(64), 1);
        let x = put(self.buf, r, r.x, r.y, "■ ", Style::new().fg(color));
        put(self.buf, r, x, r.y, name, self.t.dim());
        let shown = number((n as f32 * grown) as u64);
        let share = format!("{:>4.0}%", n as f32 / whole.max(1) as f32 * 100.0 * grown);
        let at = put_right(self.buf, r, r.y, &share, self.t.faint());
        let r = rect(r.x, r.y, at.saturating_sub(r.x + 1), 1);
        put_right(self.buf, r, r.y, &shown, self.t.text());
        self.y += 1;
    }
}

fn growing(app: &App, after: u64) -> f32 {
    match app.reduced {
        true => 1.0,
        false => out_cubic(progress(app.now, app.page_opened + ms(after), ms(650))),
    }
}

fn sheet<'a>(app: &App, buf: &'a mut Buffer, all: Rect) -> Sheet<'a> {
    let h = all.height.saturating_sub(3);
    let r = rect(
        all.x + 2,
        all.y + 1,
        all.width.saturating_sub(4).min(100),
        h,
    );
    Sheet {
        buf,
        t: app.theme,
        r,
        y: r.y,
    }
}

fn foot(app: &App, buf: &mut Buffer, all: Rect) {
    let foot = rect(all.x + 2, all.bottom() - 1, all.width.saturating_sub(4), 1);
    if !super::band::notice(app, buf, foot) {
        let x = put(buf, foot, foot.x, foot.y, "esc", app.theme.text());
        put(buf, foot, x + 1, foot.y, "back", app.theme.faint());
    }
}

/// `/context`
pub(crate) fn memory(app: &App, m: &Memory, buf: &mut Buffer, all: Rect) {
    let t = app.theme;
    let mut s = sheet(app, buf, all);
    let used: u64 = m.parts.iter().map(|p| p.0).sum();
    let shown = number((used as f32 * growing(app, 0)) as u64);
    s.head(
        "Context",
        &format!("about {shown} of {} tokens", number(m.limit)),
    );
    let color = |i: usize| super::dial::spectrum(i as f32 / 6.0, t.light);
    let pieces = m.parts.iter().enumerate().map(|(i, p)| (p.0, color(i)));
    s.bar(m.limit, &pieces.collect::<Vec<_>>(), growing(app, 0));
    s.y += (all.height >= 20) as u16;
    for (i, (n, name)) in m.parts.iter().enumerate() {
        s.legend(
            color(i),
            name,
            *n,
            m.limit,
            growing(app, 120 + 70 * i as u64),
        );
    }
    let free = m.limit.saturating_sub(used);
    s.legend(
        t.rule,
        "free",
        free,
        m.limit,
        growing(app, 120 + 70 * m.parts.len() as u64),
    );
    s.y += 1;
    let rows = wrap_plain(&m.more, s.r.width as usize, t.faint());
    for row in rows.iter().take(s.r.bottom().saturating_sub(s.y) as usize) {
        put_row(s.buf, s.r, s.r, s.y, row);
        s.y += 1;
    }
    foot(app, buf, all);
}

/// `/cost`
pub(crate) fn cost(app: &App, buf: &mut Buffer, all: Rect) {
    let t = app.theme;
    let mut s = sheet(app, buf, all);
    let mut sum = Usage::default();
    app.tree.steps.iter().for_each(|x| sum += x.usage);
    sum += app.asides.1;
    let whole = sum.input + sum.output;
    let price = match app.spent.0 > 0.0 {
        true => format!(
            "about {}",
            super::money(app.spent.0 * f64::from(growing(app, 0)))
        ),
        false => String::new(),
    };
    s.head("Cost", &price);
    if whole > 0 && all.height >= 14 {
        let color = |i: usize| super::dial::spectrum(i as f32 / 6.0, t.light);
        let pieces = [
            ("from the cache, almost free", sum.cached, color(4)),
            ("sent anew", sum.input.saturating_sub(sum.cached), t.hot),
            ("received", sum.output, color(0)),
        ];
        s.bar(whole, &pieces.map(|p| (p.1, p.2)), growing(app, 0));
        if all.height >= 20 {
            s.y += 1;
            for (i, (name, n, color)) in pieces.into_iter().enumerate() {
                s.legend(color, name, n, whole, growing(app, 120 + 70 * i as u64));
            }
        }
    }
    s.y += 1;
    // The same in words, exact and complete.
    for line in app.about_cost().lines() {
        let (name, rest) = line.split_at(line.find("  ").unwrap_or(0));
        put(s.buf, s.r, s.r.x, s.y, name, t.dim());
        let room = s.r.width.saturating_sub(10) as usize;
        put(
            s.buf,
            s.r,
            s.r.x + 10,
            s.y,
            &fit(rest.trim_start(), room),
            t.text(),
        );
        s.y += 1;
    }
    foot(app, buf, all);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_report_of_the_engine_is_read() {
        let text = "About 12,340 of 150,000 tokens, 8% (estimated).\n\n   2,340  tools\n  10,000  what you said\n\nAt about \
                    120,000 tokens old results are shortened.";
        let m = Memory::read(text).unwrap();
        assert_eq!(m.limit, 150_000);
        assert_eq!(
            m.parts,
            [(10_000, "what you said".into()), (2_340, "tools".into())]
        );
        assert!(m.more.starts_with("At about 120,000"));
        assert_eq!(Memory::read("Nothing is known."), None);
    }
}
