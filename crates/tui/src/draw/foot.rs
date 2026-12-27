//! Below a list: a picture of what is marked in it, of another kind for every command. It moves when the mark does.

use super::{fill, put, put_right, rect};
use crate::{
    anim::out_cubic,
    app::{App, ms},
    clean::{fit, one_line, width},
    popup::{Kind, Pick},
    theme::{Theme, mix},
};
use ratatui::{buffer::Buffer, layout::Rect, style::Style};
use rw_core::now_ms;

/// Rows it takes, the empty one before it counted.
pub(crate) fn rows(kind: Kind) -> usize {
    match kind {
        Kind::Model => 4,
        Kind::Command => 3,
        Kind::Fallback | Kind::Helpers | Kind::Session | Kind::History | Kind::Jobs => 3,
        _ => 0,
    }
}

/// It moves by itself for as long as it is open.
pub(crate) fn lives(kind: Kind) -> bool {
    matches!(
        kind,
        Kind::Fallback | Kind::Helpers | Kind::Jobs | Kind::Race | Kind::Model | Kind::Command
    )
}

/// "$4 in, $20 out  1m context" in dollars and tokens. A word that is not there is None.
pub(crate) fn numbers(about: &str) -> [Option<f32>; 3] {
    let words: Vec<&str> = about.split_whitespace().collect();
    let before = |name: &str| {
        let value = |w: &str| {
            let w = w.trim_start_matches('$');
            let (n, times) = match w.char_indices().last()? {
                (i, 'm') => (&w[..i], 1e6),
                (i, 'k') => (&w[..i], 1e3),
                _ => (w, 1.0),
            };
            n.parse::<f32>().ok().map(|n| n * times)
        };
        // "in use" is no price.
        let pairs = words.windows(2).filter(|p| p[1].trim_matches(',') == name);
        pairs.filter_map(|p| value(p[0])).next()
    };
    [before("in"), before("out"), before("context")]
}

/// Large and small numbers have to fit the same bar, so every step to the right multiplies.
fn share(n: f32, least: f32, most: f32) -> f32 {
    ((n / least).max(1.0).ln() / (most / least).ln()).clamp(0.04, 1.0)
}

struct Draw<'a> {
    buf: &'a mut Buffer,
    t: Theme,
    r: Rect,
    secs: f32,
    /// Since another line was marked, 0 to 1.
    turned: f32,
    still: bool,
}

impl Draw<'_> {
    /// A bar whose end shines a little. Returns the column after it.
    fn bar(&mut self, x: u16, y: u16, w: u16, f: f32) -> u16 {
        let t = self.t;
        let full = f * w as f32;
        for i in 0..w {
            let on = full - i as f32;
            let k = (i as f32 + 1.0) / full.max(1.0);
            let (sign, color) = match on {
                o if o >= 0.5 => ("━", mix(t.trace, t.hot, k.min(1.0))),
                o if o > 0.0 => ("╸", t.hot),
                _ => ("─", t.rule),
            };
            put(self.buf, self.r, x + i, y, sign, Style::new().fg(color));
        }
        x + w
    }

    /// A line with a light that runs along it, from `x` to the column before `to`.
    fn wire(&mut self, x: u16, to: u16, y: u16, shift: f32) {
        let t = self.t;
        let w = to.saturating_sub(x).max(1) as f32;
        for i in x..to {
            let at = (i - x) as f32 / w;
            let head = (self.secs * 0.9 + shift).fract() * 1.5 - 0.25;
            let near = (at - head) / 0.16;
            let lit = if self.still {
                0.4
            } else {
                (-near * near).exp()
            };
            let sign = if i + 1 == to { "▸" } else { "─" };
            put(self.buf, self.r, i, y, sign, mix(t.trace, t.hot, lit));
        }
    }

    fn model(&mut self, bars: [f32; 3], about: &str, efforts: &[String], chosen: usize) {
        let t = self.t;
        let n = numbers(about);
        let names = ["in", "out", "context"];
        let y = self.r.y;
        let each = (self.r.width / 3).saturating_sub(2).min(34);
        let mut x = self.r.x;
        if n.iter().all(Option::is_none) {
            put(
                self.buf,
                self.r,
                x,
                y,
                "Nothing is known about its price",
                t.faint(),
            );
        }
        for i in 0..3 {
            let Some(v) = n[i] else { continue };
            let value = match i {
                2 if v >= 1e6 => format!("{}m", v / 1e6),
                2 => format!("{}k", v / 1e3),
                _ => format!("${v}"),
            };
            let words = (names[i].len() + value.len() + 2) as u16;
            if each < words + 6 {
                break;
            }
            let after = put(self.buf, self.r, x, y, names[i], t.faint()) + 1;
            let after = self.bar(after, y, each - words, bars[i]) + 1;
            put(self.buf, self.r, after, y, &value, t.text());
            x += each + 3;
        }
        let y = y + 1;
        let mut x = put(self.buf, self.r, self.r.x, y, "effort", t.faint()) + 2;
        if efforts.is_empty() {
            put(self.buf, self.r, x, y, "it has no levels", t.faint());
            return;
        }
        for (i, name) in std::iter::once("auto")
            .chain(efforts.iter().map(String::as_str))
            .enumerate()
        {
            let on = i == chosen;
            let (sign, style) = match on {
                true => ("◆", t.hot()),
                false if i < chosen => ("●", Style::new().fg(mix(t.trace, t.hot, 0.6))),
                false => ("○", t.faint()),
            };
            if i > 0 {
                let line = mix(t.rule, t.hot, if i <= chosen { 0.6 } else { 0.0 });
                x = put(self.buf, self.r, x, y, " ── ", Style::new().fg(line));
            }
            x = put(self.buf, self.r, x, y, sign, style) + 1;
            let word = if on {
                t.hot().add_modifier(super::BOLD)
            } else {
                t.dim()
            };
            x = put(self.buf, self.r, x, y, name, word);
        }
        if x + 5 <= self.r.right() {
            put_right(self.buf, self.r, y, "← →", t.faint());
        }
    }

    /// The models in the order in which they go on. The marked one is where it would be.
    fn chain(&mut self, first: &str, list: &[String], marked: &str) {
        let t = self.t;
        let short = |m: &str| fit(m.rsplit('/').next().unwrap_or(m), 22);
        let mut all: Vec<(String, bool)> = vec![(short(first), false)];
        all.extend(list.iter().map(|m| (short(m), m == marked)));
        if !marked.is_empty() && !list.iter().any(|m| m == marked) {
            all.push((short(marked), true));
        }
        let y = self.r.y;
        let mut x = self.r.x;
        for (i, (name, on)) in all.iter().enumerate() {
            if i > 0 {
                let to = x + 1 + (7.0 * out_cubic(self.turned.max(0.3))) as u16;
                self.wire(x + 1, to, y, i as f32 * -0.33);
                x = to + 1;
            }
            let style = match (i, on) {
                (0, _) => t.strong(),
                (_, true) => t.hot(),
                _ => t.dim(),
            };
            x = put(self.buf, self.r, x, y, name, style);
        }
        let what = match all.len() {
            1 => "It waits until the limit is over",
            _ => "Each goes on where the one before it has reached a limit",
        };
        put(self.buf, self.r, self.r.x, y + 1, what, t.faint());
    }

    /// The model of the user, and three of those that work for it.
    fn family(&mut self, first: &str, marked: &str) {
        let t = self.t;
        let short = |m: &str| fit(m.rsplit('/').next().unwrap_or(m), 26);
        let helper = if marked.is_empty() { first } else { marked };
        let y = self.r.y;
        let x = put(self.buf, self.r, self.r.x, y, &short(first), t.strong()) + 1;
        let to = x + 9;
        self.wire(x, to, y, 0.0);
        let mut x = to + 1;
        for i in 0..3 {
            let beat = if self.still {
                0.0
            } else {
                (self.secs * 3.0 - i as f32 * 0.8).sin() * 0.5 + 0.5
            };
            x = put(self.buf, self.r, x, y, "●", mix(t.hot, t.fill, beat * 0.6)) + 1;
        }
        put(self.buf, self.r, x + 1, y, &short(helper), t.hot());
        put(
            self.buf,
            self.r,
            self.r.x,
            y + 1,
            "Helpers look things up and do the small parts",
            t.faint(),
        );
    }

    /// The tape of a session, unrolled as far as it was marked long ago.
    fn tape(&mut self, steps: usize, more: &str) {
        let t = self.t;
        let y = self.r.y;
        let room = (self.r.width.saturating_sub(2) / 2) as usize;
        let n = steps.min(room);
        let shown = (n as f32 * out_cubic(self.turned)).ceil() as usize;
        for i in 0..shown {
            let last = i + 1 == shown;
            let (sign, style) = match last {
                true => ("◆", t.hot()),
                // The older, the paler.
                false => {
                    let k = 0.25 + 0.75 * i as f32 / n as f32;
                    ("•", Style::new().fg(mix(t.fill, t.dim, k)))
                }
            };
            put(self.buf, self.r, self.r.x + 2 * i as u16, y, sign, style);
        }
        put(
            self.buf,
            self.r,
            self.r.x,
            y + 1,
            &fit(more, self.r.width as usize),
            t.faint(),
        );
    }

    /// All of a prompt, as if somebody typed it quickly.
    fn typed(&mut self, text: &str, age: f32) {
        let t = self.t;
        let w = self.r.width as usize;
        let all = one_line(text);
        let most = if self.still {
            usize::MAX
        } else {
            (age * 420.0) as usize
        };
        let mut row = String::new();
        let mut y = self.r.y;
        for (i, c) in all.chars().enumerate() {
            if i >= most {
                row.push('▌');
                break;
            }
            if width(&row) + 2 >= w {
                put(self.buf, self.r, self.r.x, y, &row, t.dim());
                row.clear();
                y += 1;
                if y >= self.r.y + 2 {
                    put_right(self.buf, self.r, y - 1, "…", t.faint());
                    return;
                }
            }
            row.push(c);
        }
        put(self.buf, self.r, self.r.x, y, &row, t.dim());
    }

    /// The pulse of a program: it beats for as long as that runs.
    fn pulse(&mut self, runs: bool, facts: &str) {
        let t = self.t;
        let y = self.r.y;
        let w = self.r.width.min(64);
        const BEAT: [&str; 7] = ["▁", "▂", "▇", "▁", "▃", "▂", "▁"];
        for i in 0..w {
            let at = i as f32 - if self.still { 0.0 } else { self.secs * 14.0 };
            let k = at.rem_euclid(21.0) as usize;
            let sign = if runs {
                BEAT.get(k).unwrap_or(&"▁")
            } else {
                &"▁"
            };
            let fade = (i as f32 / w as f32).powf(0.7);
            let color = if runs {
                mix(t.fill, t.hot, fade)
            } else {
                t.rule
            };
            put(self.buf, self.r, self.r.x + i, y, sign, color);
        }
        put(
            self.buf,
            self.r,
            self.r.x,
            y + 1,
            &fit(facts, self.r.width as usize),
            t.faint(),
        );
    }
}

/// What a list of models keeps for the picture of the marked one.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct Tuning {
    pub bars: [crate::anim::Ease; 3],
    /// 0 for what the model does itself, then its levels.
    pub effort: usize,
    /// The user has chosen the effort.
    pub tuned: bool,
}

/// Price, context and effort of a model. Returns whether something is still on its way.
pub(crate) fn model(
    app: &App,
    buf: &mut Buffer,
    r: Rect,
    (id, about): (&str, &str),
    tuning: &mut Tuning,
) -> bool {
    let (now, still) = (app.now, app.reduced);
    let n = numbers(about);
    let all = [
        n[0].map(|v| share(v, 0.05, 30.0)),
        n[1].map(|v| share(v, 0.2, 120.0)),
        n[2].map(|v| share(v, 8_000.0, 2_000_000.0)),
    ];
    let mut moves = false;
    for (bar, v) in tuning.bars.iter_mut().zip(all) {
        moves |= bar.go(v.unwrap_or(0.0), now, if still { ms(0) } else { ms(320) });
    }
    let host = app.host.as_ref();
    let levels = host.map_or(vec![], |h| h.efforts(Some(id)));
    let mut d = Draw {
        buf,
        t: app.theme,
        r: rect(r.x, r.y, r.width, 2),
        secs: now.as_secs_f32(),
        turned: 1.0,
        still,
    };
    let bars = tuning.bars.map(|b| b.get(now));
    d.model(bars, about, &levels, tuning.effort.min(levels.len()));
    moves
}

/// `r` is what is left for it, two rows high.
pub(crate) fn draw(app: &mut App, buf: &mut Buffer, r: Rect) {
    let (now, still) = (app.now, app.reduced);
    let Some(p) = app.popup.as_mut() else { return };
    let Some(pick) = p.list.get(p.at).cloned() else {
        return;
    };
    let kind = p.kind;
    let age = now.saturating_sub(p.turned).as_secs_f32();
    if kind == Kind::Model {
        let mut tuning = p.tuning;
        model(app, buf, r, (&pick.value, &pick.about), &mut tuning);
        if let Some(p) = &mut app.popup {
            p.tuning = tuning;
        }
        return;
    }
    if kind == Kind::Command {
        return super::spark::preview(app, buf, rect(r.x, r.y, r.width, 2), &pick.value, age);
    }
    let host = app.host.clone();
    let mut d = Draw {
        buf,
        t: app.theme,
        r: rect(r.x, r.y, r.width, 2),
        secs: now.as_secs_f32(),
        turned: if still { 1.0 } else { (age / 0.45).min(1.0) },
        still,
    };
    let list = |f: fn(&dyn crate::Host) -> Vec<String>| host.as_deref().map_or(vec![], f);
    match kind {
        Kind::Fallback => {
            let marked = if pick.value.contains('/') {
                pick.value.as_str()
            } else {
                ""
            };
            d.chain(&app.model, &list(|h| h.fallback()), marked);
        }
        Kind::Helpers => {
            let marked = if pick.value.contains('/') {
                pick.value.as_str()
            } else {
                ""
            };
            d.family(&app.model, marked);
        }
        Kind::Session => {
            let s = app.sessions.iter().find(|s| s.id == pick.value);
            let last = s.and_then(|s| s.prompts.last().or(Some(&s.title)));
            let last = last.map_or(String::new(), |l| one_line(l));
            d.tape(s.map_or(0, |s| s.steps), &last);
        }
        Kind::History => d.typed(&pick.value, age),
        Kind::Jobs => {
            let id = pick.value.parse::<u32>().ok();
            let job = app.jobs.iter().flatten().find(|j| Some(j.id) == id);
            let facts = job.map_or(String::new(), |j| {
                let mins = now_ms().saturating_sub(j.since) / 60_000;
                match &j.ended {
                    Some(why) => one_line(why),
                    None => format!("since {mins} min   {}", one_line(&j.last)),
                }
            });
            d.pulse(job.is_some_and(|j| j.ended.is_none()), &facts);
        }
        _ => {}
    }
}

/// The lanes of a race that is being set up: somebody runs on each, and nobody is always first.
pub(crate) fn track(buf: &mut Buffer, t: &Theme, r: Rect, lane: usize, secs: f32, still: bool) {
    if r.width < 8 {
        return;
    }
    fill(buf, rect(r.x, r.y, 0, 0), t.fill);
    let w = r.width as f32 - 2.0;
    let pace = 0.16 + 0.05 * ((lane * 7 % 5) as f32 / 4.0);
    let sway = 0.05 * (secs * 1.3 + lane as f32 * 1.9).sin();
    let at = if still {
        0.6
    } else {
        (secs * pace + lane as f32 * 0.21 + sway).rem_euclid(1.0)
    };
    let head = (at * w) as u16;
    for i in 0..r.width - 1 {
        let behind = head as f32 - i as f32;
        let lit = if (0.0..12.0).contains(&behind) {
            1.0 - behind / 12.0
        } else {
            0.0
        };
        let sign = if i == head {
            "▸"
        } else if lit > 0.0 {
            "━"
        } else {
            "┄"
        };
        put(buf, r, r.x + i, r.y, sign, mix(t.rule, t.hot, lit));
    }
    put(buf, r, r.right() - 1, r.y, "▕", t.faint());
}

/// The effort that a list of models begins with: the one in use for the model in use, else what the model does itself.
pub(crate) fn effort_of(app: &App, pick: &Pick) -> usize {
    level_of(
        app,
        &pick.value,
        pick.about.starts_with(crate::popup::IN_USE),
    )
}

pub(crate) fn level_of(app: &App, id: &str, used: bool) -> usize {
    let Some(host) = &app.host else { return 0 };
    let now = app.effort.as_deref().filter(|_| used);
    let levels = host.efforts(Some(id));
    now.and_then(|e| levels.iter().position(|l| l == e))
        .map_or(0, |i| i + 1)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prices_are_read_from_the_line_about_a_model() {
        let n = numbers("in use  $4 in, $20 out  1m context");
        assert_eq!(n, [Some(4.0), Some(20.0), Some(1e6)]);
        assert_eq!(numbers("$0.1 in, $0.5 out  131k context")[2], Some(131e3));
        assert_eq!(numbers("on this machine"), [None; 3]);
        assert_eq!(numbers("in out"), [None; 3]);
    }
}
