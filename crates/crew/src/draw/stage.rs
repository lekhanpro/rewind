//! The leads of a team side by side: who they are, what each is about, and how far its helpers are. Whoever draws the characters gets
//! their places from [`crate::View::seats`].

use super::{Hit, Paint, mark, put, rect};
use crate::{
    list::Key,
    state::{Agent, State},
    text::{fit, width},
};
use ratatui::layout::Rect;

/// Rows that the list below has to keep.
const BELOW: u16 = 9;
/// Words beside a character need at least this much.
const WORDS: u16 = 20;

impl Paint<'_> {
    /// Draws the team that is in view into the rows from `y`, and returns how many it took: none without a lead, and none
    /// where the list would have too little room.
    pub(super) fn stage(&mut self, all: Rect, y: u16, end: u16) -> u16 {
        let Some(job) = self.view.job(self.crew) else {
            return 0;
        };
        let leads: Vec<&Agent> = self.crew.of(job).filter(|a| !a.lead.is_empty()).collect();
        let n = leads.len() as u16;
        if n == 0 {
            return 0;
        }
        let r = rect(all.x + 2, y, all.width.saturating_sub(4), 0);
        let each = (r.width + 2) / n - 2;
        let (w, h) = self.view.seat.unwrap_or((0, 0));
        let room = end.saturating_sub(y);
        // Beside the words, else above them, else only the words.
        let beside = w > 0 && each >= w + 2 + WORDS;
        let above = w > 0 && !beside && each >= w.max(14) && room >= h + 4 + BELOW;
        let high = match (beside, above) {
            (true, _) => h.max(3),
            (_, true) => h + 3,
            _ => 3,
        };
        if each < 12 || room < high + 1 + BELOW {
            return 0;
        }
        let each = each.min(46);
        for (i, a) in leads.into_iter().enumerate() {
            let x = r.x + i as u16 * (each + 2);
            let card = rect(x, y, each, high);
            self.card(card, a, (w, h), beside, above, i);
        }
        high + 1
    }

    fn card(&mut self, r: Rect, a: &Agent, pet: (u16, u16), beside: bool, above: bool, nth: usize) {
        let t = self.t;
        let words = if beside {
            // In the middle of its height, as if it said them.
            let y = r.y + r.height.saturating_sub(3).div_ceil(2);
            rect(r.x + pet.0 + 2, y, r.width - pet.0 - 2, 3)
        } else {
            rect(r.x, r.bottom() - 3, r.width, 3)
        };
        if beside || above {
            let at = rect(r.x, r.y, pet.0, pet.1);
            self.hits.seats.push((a.id, at));
        }
        self.hits.spots.push((r, Hit::Row(Key::Agent(a.id))));
        let chosen = self.view.chosen == Some(Key::Agent(a.id));
        let beat = super::breath(self.now, nth, self.view.still);
        let (sign, style) = mark(a.state, &t, beat);
        let x = put(self.buf, words, words.x, words.y, sign, style);
        let name = if chosen {
            t.hot().add_modifier(ratatui::style::Modifier::BOLD)
        } else {
            t.strong()
        };
        let x = put(self.buf, words, x + 1, words.y, &a.lead, name);
        let helpers: Vec<&Agent> = self
            .crew
            .of(a.job)
            .filter(|c| c.parent == Some(a.id))
            .collect();
        if !helpers.is_empty() {
            let done = helpers.iter().filter(|c| c.state.finished()).count();
            let tally = format!("{done}/{}", helpers.len());
            let most = words.right().saturating_sub(x + 3 + width(&tally) as u16);
            let dots = (helpers.len() as u16).min(most);
            self.dots(rect(x + 2, words.y, dots, 1), &helpers);
            put(self.buf, words, x + 3 + dots, words.y, &tally, t.faint());
        }
        let line = |text: &str| fit(text, words.width as usize);
        put(
            self.buf,
            words,
            words.x,
            words.y + 1,
            &line(&a.title),
            t.dim(),
        );
        let on = helpers.iter().filter(|c| c.state.active()).count();
        let (text, style) = match a.state {
            State::Asking => ("needs your word".to_string(), t.hot()),
            State::Failed => (a.activity(), t.gone()),
            _ if on > 0 => (
                match on {
                    1 => "waits for one helper".into(),
                    n => format!("waits for {n} helpers"),
                },
                t.faint(),
            ),
            // Between two of its helpers.
            _ => (a.activity(), t.faint()),
        };
        put(self.buf, words, words.x, words.y + 2, &line(&text), style);
    }
}
