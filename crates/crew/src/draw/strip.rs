//! What the conversation shows of the crew: one line above the prompt, and a second one when something waits.

use super::{Hits, Paint, answers, headline, put, put_right, rect};
use crate::{
    request::Request,
    state::{Agent, Ask, Crew, Item, Job, Kind, State},
    text::{clock, fit, width},
    view::View,
};
use crossterm::event::{KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use ratatui::{buffer::Buffer, layout::Rect};

/// How many rows the strip needs in a terminal of this width: none while nobody else is at work, one for the crew, and
/// one or two for what waits.
pub fn strip_height(crew: &Crew, width: u16) -> u16 {
    if !crew.active() {
        return 0;
    }
    match crew.waiting().next() {
        None => 1,
        Some(item) => 2 + (fits_strip(crew, &item, width) && !beside(crew, &item, width)) as u16,
    }
}

/// Draws the strip into `area`, whose text begins two columns from its edge like everything else.
pub fn strip(crew: &Crew, view: &View, area: Rect, buf: &mut Buffer, now: u64) {
    let r = rect(
        area.x + 2,
        area.y,
        area.width.saturating_sub(4),
        area.height,
    );
    let Some(job) = crew
        .jobs
        .iter()
        .rev()
        .find(|j| !j.state.over() || crew.of(j.id).any(|a| a.state.active()))
        .or(crew.jobs.last())
    else {
        return;
    };
    if r.width < 20 || r.height == 0 || !crew.active() {
        return;
    }
    let mut p = Paint {
        crew,
        view,
        t: view.theme,
        buf,
        now,
        hits: Hits::default(),
    };
    p.strip_line(r, job);
    let Some(item) = crew.waiting().next().filter(|_| r.height > 1) else {
        return;
    };
    let t = p.t;
    let y = r.y + 1;
    let (who, what) = headline(crew, &item);
    put(p.buf, area, area.x, y, "▸", t.hot());
    let fits = fits_strip(crew, &item, area.width) && r.height >= strip_height(crew, area.width);
    let keys = if fits {
        keys(crew, &item)
    } else {
        "alt+c to read it".into()
    };
    let end = put_right(p.buf, r, y, &keys, t.text());
    let x = put(p.buf, r, r.x, y, &fit(&who, 24), t.strong());
    let detail = detail(&item);
    let below = fits && !beside(crew, &item, area.width);
    let text = if below || detail.is_empty() {
        what
    } else {
        format!("{what}  {detail}")
    };
    put(
        p.buf,
        r,
        x + 2,
        y,
        &fit(&text, end.saturating_sub(x + 4) as usize),
        t.dim(),
    );
    if below {
        put(p.buf, r, r.x, y + 1, &detail, t.dim());
    }
}

fn keys(crew: &Crew, item: &Item) -> String {
    let all = answers(crew, item);
    let ours = all
        .iter()
        .filter(|k| matches!(k.0, KeyCode::Char('y' | 'n')));
    ours.map(|k| format!("alt+{} {}", k.1, k.2))
        .collect::<Vec<_>>()
        .join("   ")
}

fn detail(item: &Item) -> String {
    match item {
        // More than one line has to be read as it was written.
        Item::Question(q) => q.detail.trim().replace('\n', "  "),
        _ => String::new(),
    }
}

/// Whether everything goes on one row.
fn beside(crew: &Crew, item: &Item, w: u16) -> bool {
    let (who, what) = headline(crew, item);
    let detail = detail(item);
    let gap = if detail.is_empty() { 0 } else { 2 };
    width(&who).min(24) + 2 + width(&what) + gap + width(&detail) + 2 + width(&keys(crew, item)) + 4
        <= w as usize
}

/// Whether all of a question can be read in the strip. Only then can it be answered there.
pub(crate) fn fits_strip(crew: &Crew, item: &Item, w: u16) -> bool {
    let Item::Question(q) = item else { return true };
    let (who, what) = headline(crew, item);
    let first =
        width(&who).min(24) + 2 + width(&what) + 2 + width(&keys(crew, item)) + 4 <= w as usize;
    q.ask == Ask::YesNo
        && first
        && !q.detail.trim().contains('\n')
        && width(&detail(item)) + 4 <= w as usize
}

/// What a key meant for the strip asks for.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct StripKey {
    /// Show the crew view now.
    pub open: bool,
    pub requests: Vec<Request>,
}

/// `alt+c` opens the view, `alt+y` and `alt+n` answer what the strip shows. None: the key is not for the strip.
/// `width` is that of the terminal.
pub fn strip_key(
    crew: &Crew,
    view: &mut View,
    key: KeyEvent,
    now: u64,
    width: u16,
) -> Option<StripKey> {
    if key.kind == KeyEventKind::Release
        || !key.modifiers.contains(KeyModifiers::ALT)
        || !crew.active()
    {
        return None;
    }
    let KeyCode::Char(c @ ('c' | 'y' | 'n')) = key.code else {
        return None;
    };
    if c == 'c' {
        return Some(StripKey {
            open: true,
            requests: vec![],
        });
    }
    // Saying yes to a result is wanting to see it.
    let ended = crew.waiting().next().is_some_and(|i| match i {
        Item::Ended(j) => j.kind != Kind::Race && !j.can_go_on(),
        Item::Answered(_) => true,
        _ => false,
    });
    let requests = view.quick(crew, c, now, width)?;
    Some(StripKey {
        open: ended && c == 'y' && !requests.is_empty(),
        requests,
    })
}

impl Paint<'_> {
    fn strip_line(&mut self, r: Rect, job: &Job) {
        let t = self.t;
        let agents: Vec<&Agent> = self.crew.of(job.id).collect();
        let time = clock(self.crew.span(job, self.now).1 - job.began);
        let end = put_right(self.buf, r, r.y, &format!("{time}   alt+c crew"), t.faint());
        let title = fit(&job.title, (r.width / 2) as usize);
        let x = put(self.buf, r, r.x, r.y, &title, t.dim());
        self.dots(
            rect(x + 2, r.y, end.saturating_sub(x + 5).min(60), 1),
            &agents,
        );
        // Everybody knows the leads by their names, so those say more than numbers.
        let leads: Vec<&&Agent> = agents.iter().filter(|a| !a.lead.is_empty()).collect();
        let on = agents.iter().filter(|a| a.state.active()).count();
        let done = agents.iter().filter(|a| a.state.good()).count();
        let failed = agents.iter().filter(|a| a.state == State::Failed).count();
        let failed = if failed > 0 {
            format!(", {failed} failed")
        } else {
            String::new()
        };
        let from = x + 2 + (agents.len() as u16).min(end.saturating_sub(x + 5).min(60)) + 2;
        let who: Vec<&str> = leads
            .iter()
            .filter(|a| a.state.active())
            .map(|a| a.lead.as_str())
            .collect();
        let who = match who.is_empty() {
            true => String::new(),
            false => format!("{}   ", who.join(", ")),
        };
        let text = fit(
            &format!("{who}{on} at work, {done} done{failed}"),
            end.saturating_sub(from + 2) as usize,
        );
        put(self.buf, r, from, r.y, &text, t.dim());
    }
}
