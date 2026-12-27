//! The page of `/cost` and `/context`: what fills the memory of the model, and where the tokens went. Everything grows into place.

use super::{BOLD, put, put_right, rect};
use crate::{
    anim::{out_cubic, progress},
    app::{App, ms},
    clean::{fit, width},
    theme::{Theme, mix},
};
use ratatui::{
    buffer::Buffer,
    layout::Rect,
    style::{Color, Style},
};
use rw_core::{Message, Usage, number};

struct Part {
    name: &'static str,
    tokens: u64,
    color: Color,
}

/// Roughly what everything takes up that is in the memory of the model now, the largest first. Empty when that cannot be said, as after a
/// summary took the place of what the tree still has.
fn parts(app: &App, used: u64) -> Vec<Part> {
    let mut chars = [0usize; 4];
    for m in app.tree.conversation(app.anchor()) {
        match m {
            Message::User { text } => chars[0] += text.len(),
            Message::Assistant { text, calls, .. } => {
                chars[1] += text.len();
                chars[2] += calls
                    .iter()
                    .map(|c| c.args.to_string().len())
                    .sum::<usize>();
            }
            Message::Tool { output, .. } => chars[3] += output.len(),
            _ => {}
        }
    }
    let of = chars.map(|c| c as u64 / 4);
    let sum: u64 = of.iter().sum();
    if used == 0 || sum > used + used / 5 {
        return vec![];
    }
    let t = &app.theme;
    let color = |i: usize| super::dial::spectrum(i as f32 / 6.0, t.light);
    let mut all = vec![
        Part {
            name: "your words",
            tokens: of[0],
            color: t.hot,
        },
        Part {
            name: "its answers",
            tokens: of[1],
            color: color(0),
        },
        Part {
            name: "what it did",
            tokens: of[2],
            color: color(5),
        },
        Part {
            name: "what came back",
            tokens: of[3],
            color: color(4),
        },
        Part {
            name: "instructions, tools and thoughts",
            tokens: used.saturating_sub(sum),
            color: t.trace,
        },
    ];
    all.retain(|p| p.tokens > 0);
    all.sort_by_key(|p| std::cmp::Reverse(p.tokens));
    all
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
        for (n, color) in pieces {
            sum += n;
            // Whatever is there can be seen, also when it is little.
            let to = (sum as f32 / whole.max(1) as f32 * w).ceil() as u16;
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

pub(crate) fn draw(app: &mut App, buf: &mut Buffer, all: Rect) {
    let t = app.theme;
    let grow = |after: u64| match app.reduced {
        true => 1.0,
        false => out_cubic(progress(app.now, app.page_opened + ms(after), ms(650))),
    };
    let r = rect(
        all.x + 2,
        all.y + 1,
        all.width.saturating_sub(4).min(100),
        all.height.saturating_sub(3),
    );
    let mut s = Sheet { buf, t, r, y: r.y };
    let end = r.bottom();
    let (used, limit) = app.context.unwrap_or((0, 0));
    let roomy = all.height >= 26;
    if limit > 0 {
        let of = format!(
            "{} of {} tokens",
            number((used as f32 * grow(0)) as u64),
            number(limit)
        );
        s.head("Memory", &of);
        let parts = parts(app, used);
        let mut pieces: Vec<(u64, Color)> = parts.iter().map(|p| (p.tokens, p.color)).collect();
        if pieces.is_empty() {
            pieces.push((used, t.hot));
        }
        s.bar(limit, &pieces, grow(0));
        if roomy {
            s.y += 1;
            for (i, p) in parts.iter().enumerate() {
                s.legend(p.color, p.name, p.tokens, limit, grow(120 + 70 * i as u64));
            }
            let free = limit.saturating_sub(used);
            s.legend(
                t.rule,
                "free",
                free,
                limit,
                grow(120 + 70 * parts.len() as u64),
            );
            if !parts.is_empty() {
                let about = "About, counted from the letters. /compact makes room";
                put(s.buf, r, r.x, s.y, about, t.faint());
                s.y += 1;
            }
        }
        s.y += 1;
    }
    let mut sum = Usage::default();
    app.tree.steps.iter().for_each(|x| sum += x.usage);
    sum += app.asides.1;
    let whole = sum.input + sum.output;
    if whole > 0 && s.y + 8 < end {
        let price = match app.spent.0 > 0.0 {
            true => format!("about {}", super::money(app.spent.0 * f64::from(grow(200)))),
            false => String::new(),
        };
        s.head("Tokens so far", &price);
        let cached = super::dial::spectrum(4.0 / 6.0, t.light);
        let fresh = sum.input.saturating_sub(sum.cached);
        let pieces = [
            ("from the cache, almost free", sum.cached, cached),
            ("sent anew", fresh, t.hot),
            ("received", sum.output, super::dial::spectrum(0.0, t.light)),
        ];
        s.bar(whole, &pieces.map(|p| (p.1, p.2)), grow(200));
        if roomy {
            s.y += 1;
            for (i, (name, n, color)) in pieces.into_iter().enumerate() {
                s.legend(color, name, n, whole, grow(320 + 70 * i as u64));
            }
        }
        s.y += 1;
    }
    // The same in words, exact and complete.
    for line in app.about_cost().lines() {
        if s.y >= end {
            break;
        }
        let (name, rest) = line.split_at(line.find("  ").unwrap_or(0));
        let x = put(s.buf, r, r.x, s.y, name, t.dim());
        let rest = fit(rest.trim_start(), r.width as usize);
        put(s.buf, r, r.x.max(x.min(r.x)) + 10, s.y, &rest, t.text());
        s.y += 1;
    }
    let foot = rect(all.x + 2, all.bottom() - 1, all.width.saturating_sub(4), 1);
    if !super::band::notice(app, buf, foot) {
        let title = "Cost";
        let x = put(buf, foot, foot.x, foot.y, "esc", t.text());
        put(buf, foot, x + 1, foot.y, "back", t.faint());
        let x = foot.right().saturating_sub(width(title) as u16);
        put(buf, foot, x, foot.y, title, t.faint().add_modifier(BOLD));
    }
}
