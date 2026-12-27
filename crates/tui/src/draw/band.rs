//! The bottom of the screen: what is happening, the composer or a question in its place, the lists that open over it,
//! and the line of facts.

use super::{BOLD, clock, fill, money, number, put, put_right, put_row, rect, shimmer, talk, wipe};
use crate::{
    app::{ASK_ARMS, App, At, Confirm, Page, Question, SILENT, Tone, ms},
    clean::{char_width, fit, fit_end, fit_path, fit_words, one_line, visible_name, whole, width},
    editor::Vim,
    popup::Kind,
    row::{Row, spans, styled, wrap},
    theme::{Theme, mix},
};
use ratatui::{
    buffer::Buffer,
    layout::{Position, Rect},
    style::Style,
    text::Span,
};
use rw_core::*;

/// The soft strip with the composer, or with a question.
pub struct Band {
    pub rows: Vec<Row>,
    /// Column and row in the text.
    pub cursor: Option<(u16, u16)>,
    /// Empty rows above and below.
    pub pad: u16,
    /// Shown as the last line, on the home screen.
    pub under: Option<Row>,
    /// Columns before the mark: none at the edge of the screen, one in a band that floats.
    pub inset: u16,
    more: bool,
    /// How far the details of a question can be scrolled.
    last: usize,
    /// How many lines of them are shown at once.
    shown: usize,
}

impl Band {
    pub fn new(app: &App, w: u16, screen: u16, under: Option<Row>) -> Band {
        let pad = (screen >= 20) as u16;
        let w = w as usize;
        if let Some(q) = app.asks.front() {
            let (rows, more, last, shown) = question(app, q, w, (screen / 2).max(6) as usize);
            return Band {
                rows,
                cursor: None,
                pad,
                under: None,
                inset: 0,
                more,
                last,
                shown,
            };
        }
        if let Some(c) = &app.confirm {
            return Band {
                rows: confirm(app, c, w),
                cursor: None,
                pad,
                under: None,
                inset: 0,
                more: false,
                last: 0,
                shown: 0,
            };
        }
        let t = &app.theme;
        let most = ((screen / 3).clamp(1, 10)) as usize;
        let (lines, (x, y)) = app.editor.layout(w.saturating_sub(1));
        let top = (y + 1).saturating_sub(most);
        let rows = if app.editor.is_empty() {
            vec![Row::text(fit(&placeholder(app), w), t.faint())]
        } else {
            let of = |l: &Vec<(char, bool)>| {
                let l: Vec<_> = l
                    .iter()
                    .map(|&(c, folded)| (c, if folded { t.dim() } else { t.text() }))
                    .collect();
                Row::new(spans(&l))
            };
            lines.iter().skip(top).take(most).map(of).collect()
        };
        let cursor = Some((x as u16, (y - top) as u16));
        Band {
            rows,
            cursor,
            pad,
            under,
            inset: 0,
            more: false,
            last: 0,
            shown: 0,
        }
    }

    pub fn height(&self) -> u16 {
        self.rows.len() as u16 + 2 * self.pad + self.under.is_some() as u16 * (1 + self.pad)
    }

    pub fn draw(&self, app: &mut App, buf: &mut Buffer, area: Rect) -> Option<Position> {
        let t = app.theme;
        wipe(buf, area);
        fill(buf, area, t.fill);
        app.hits.band = Some(area);
        app.hits.ask_more = self.more;
        app.hits.ask_rows = self.shown;
        app.ask_scroll = app.ask_scroll.min(self.last);
        let text = rect(
            area.x + 2 + self.inset,
            area.y,
            area.width.saturating_sub(3 + self.inset),
            area.height,
        );
        let asks = self.cursor.is_none();
        let mark = if app.editor.vim == Vim::Normal {
            "■"
        } else {
            "▸"
        };
        let color = if app.plan() && !asks { t.warm } else { t.hot };
        // The lines of a race are not filtered by what is written here, so the mark is theirs.
        let mark = if racing(app) { " " } else { mark };
        put(
            buf,
            area,
            area.x + self.inset,
            area.y + self.pad,
            if asks { "?" } else { mark },
            Style::new().fg(color),
        );
        for (i, r) in self.rows.iter().enumerate() {
            put_row(buf, area, text, area.y + self.pad + i as u16, r);
        }
        if asks && app.asks.len() > 1 {
            let tally = format!("1 of {}", app.asks.len());
            put_right(buf, text, area.y + self.pad, &tally, app.theme.faint());
        }
        if let Some(u) = &self.under {
            let y = area.bottom().saturating_sub(1 + self.pad);
            if y > area.y + self.pad {
                put_row(buf, area, text, y, u);
            }
        }
        // The hardware cursor belongs to the text only while keys go there.
        self.cursor
            .filter(|_| app.travel.is_none())
            .map(|(x, y)| Position::new(text.x + x, area.y + self.pad + y))
    }
}

/// Without colour a band has lines instead of a ground.
pub fn rules(buf: &mut Buffer, area: Rect) {
    let area = area.intersection(buf.area);
    if area.is_empty() {
        return;
    }
    for y in [area.y, area.bottom().saturating_sub(1)] {
        for x in area.x..area.right() {
            if (area.x..area.right())
                .all(|x| buf[(x, y)].symbol() == " " || buf[(x, y)].symbol() == "─")
            {
                buf[(x, y)].set_symbol("─");
            }
        }
    }
}

/// Teaches one thing at a time, and says what a prompt would do here when that is not the obvious.
fn placeholder(app: &App) -> String {
    if let Some(p) = &app.popup {
        match p.kind {
            Kind::History => return "Which prompt was it?".into(),
            Kind::Model if app.models.is_none() && app.host.is_some() => {
                return "Which model? Asking what there is".into();
            }
            Kind::Model => return "Which model?".into(),
            Kind::Fallback if app.models.is_none() && app.host.is_some() => {
                return "Who goes on after a limit? Asking what there is".into();
            }
            Kind::Fallback => {
                return "Who goes on after a limit? The conversation then goes there".into();
            }
            Kind::Helpers if app.models.is_none() && app.host.is_some() => {
                return "Which model works for helpers? Asking what there is".into();
            }
            Kind::Helpers => return "Which model works for helpers?".into(),
            Kind::Session => return "Which session? ctrl+x deletes one".into(),
            Kind::Jobs if app.jobs.is_none() => return "Asking what runs".into(),
            Kind::Jobs if app.marked_terminal() => {
                return "enter opens its terminal, ctrl+x stops it".into();
            }
            Kind::Jobs => return "enter opens it in your browser, ctrl+x stops it".into(),
            Kind::Effort => return "How hard should it think?".into(),
            Kind::Theme => return "Which theme?".into(),
            Kind::Race => return "What should the lanes try?".into(),
            Kind::Runner => return format!("Who runs lane {}?", app.lane + 1),
            Kind::Find => return "Find in this conversation".into(),
            _ => {}
        }
    }
    if let Some(a) = &app.armed {
        return format!("What should {} lanes try?", a.lanes.len());
    }
    if app.travel.is_some() {
        return "enter continues from here, esc goes back to now".into();
    }
    if app.race_view.is_some() {
        return "Type a follow-up for the winner".into();
    }
    if let At::Live(_) = app.at {
        if let Some((_, name, _)) = app.leads().first().filter(|_| app.queued.is_empty()) {
            return format!("Type a follow-up, or @{name} to speak to one of the leads");
        }
        return if app.queued.is_empty() {
            "Type a follow-up, it will be queued"
        } else {
            "enter again sends it to the running turn"
        }
        .into();
    }
    if app.has_plan() {
        return "enter builds it, or say what to change in the plan".into();
    }
    if app.plan() {
        return "What should the plan be for?".into();
    }
    if app.stash.is_some() {
        return "ctrl+s brings back what you put aside".into();
    }
    if app.blank() {
        return "What should we change?".into();
    }
    if app.forks() {
        return "Try something else from here".into();
    }
    const LESSONS: [&str; 5] = [
        "What next?",
        "What next? @ names a file",
        "What next? ! runs a command of your own",
        "What next? /race tries it several times at once",
        "What next? # and a space keep a note for later sessions",
    ];
    let asked = app
        .tree
        .steps
        .iter()
        .filter(|s| s.kind == StepKind::User)
        .count();
    LESSONS[asked % LESSONS.len()].into()
}

// ---------------------------------------------------------------- questions

/// The answers with their numbers, and the marked one, which enter gives.
fn choices<S: AsRef<str>>(app: &App, list: &[S], w: usize, armed: bool) -> Vec<Row> {
    let t = &app.theme;
    let (key, word) = if armed {
        (t.hot(), t.text())
    } else {
        (t.faint(), t.faint())
    };
    let one = |(i, what): (usize, &S)| {
        let on = app.mark == Some(i);
        let row = Row::new(vec![
            Span::styled(format!("{}  ", i + 1), key),
            Span::styled(
                fit(what.as_ref(), w.saturating_sub(4)),
                if on { t.strong() } else { word },
            ),
        ]);
        if on { row.mark('▸', t.hot()) } else { row }
    };
    list.iter().enumerate().map(one).collect()
}

/// What the user was writing when the question came. The keys stand in the last line of the screen, or here where that
/// belongs to something else.
fn kept(app: &App, w: usize) -> Vec<Row> {
    let t = &app.theme;
    let mut out = vec![];
    if app.desk.open || app.home.is_some() {
        let keys = ask_keys(app).into_iter().map(|(k, v)| format!("{k} {v}"));
        let how = keys.collect::<Vec<_>>().join("   ");
        out.extend([Row::default(), Row::text(fit(&how, w), t.faint())]);
    }
    if !app.editor.is_empty() && app.drafts() {
        let (lines, _) = app.editor.layout(usize::MAX / 2);
        let last: String = lines
            .last()
            .map_or(String::new(), |l| l.iter().map(|c| c.0).collect());
        out.push(Row::default());
        out.push(Row::new(vec![
            Span::styled("Your text is kept  ", t.faint()),
            Span::styled(fit_end(&last, w.saturating_sub(20)), t.dim()),
        ]));
    }
    out
}

/// How the question in place of the composer is answered. The same keys everywhere: arrows choose, space and the page
/// keys read.
fn ask_keys(app: &App) -> Vec<(&'static str, &'static str)> {
    let choose = ("↑ ↓", "choose");
    let q = app.asks.front();
    // Enter only does something once an answer is marked.
    let marked = app.mark.is_some();
    // Beside a draft a space belongs to that.
    let writes = app.drafts() && !app.editor.is_empty();
    let typing = q.is_some_and(|q| q.open.as_ref().is_some_and(|o| o.text.is_some()));
    if q.is_some() && app.hits.ask_more && !typing {
        let on = if writes { "↓" } else { "space" };
        return vec![(on, "read on"), ("esc", "no")];
    }
    let folded = q.is_some_and(|q| !q.unfolded && !q.more.is_empty());
    match q.and_then(|q| q.open.as_ref()) {
        None if folded && !marked => {
            vec![
                ("↑ ↓", "or a number to choose"),
                (if writes { "page down" } else { "space" }, "shows more"),
                ("esc", "no"),
            ]
        }
        None if marked => vec![choose, ("enter", "answer"), ("esc", "no")],
        None => vec![("↑ ↓", "or a number to choose"), ("esc", "no")],
        Some(o) if o.text.is_some() && !o.choices.is_empty() => {
            vec![("enter", "send"), ("esc", "back to the answers")]
        }
        Some(o) if o.text.is_some() || o.choices.is_empty() => {
            vec![("enter", "send"), ("esc", "no answer")]
        }
        Some(o) if o.several => vec![
            choose,
            ("space", "pick"),
            ("enter", "send"),
            ("esc", "no answer"),
        ],
        Some(_) => vec![choose, ("enter", "answer"), ("esc", "no answer")],
    }
}

/// The answers to choose from, or what is being typed.
fn answers(app: &App, open: &crate::crew::Open, w: usize, room: usize, armed: bool) -> Vec<Row> {
    let t = &app.theme;
    let (key, word) = if armed {
        (t.hot(), t.text())
    } else {
        (t.faint(), t.faint())
    };
    let mut out = vec![];
    let list: Vec<_> = open.choices.iter().take(9).collect();
    let label = |c: &Choice| match open.several {
        true => format!("○ {}", visible_name(&c.label)),
        false => visible_name(&c.label),
    };
    // What they mean stands in a column of its own, and whole when there is room for all of it.
    let told = list.iter().filter(|c| !c.about.trim().is_empty());
    let col = told.map(|c| width(&label(c))).max().unwrap_or(0);
    let col = col.min(w * 2 / 5);
    let beside = w.saturating_sub(col + 6);
    let abouts = list.iter().map(|c| {
        wrap(
            &styled(c.about.trim(), t.faint()),
            beside,
            "",
            "",
            t.faint(),
        )
    });
    let mut abouts: Vec<Vec<Row>> = abouts.collect();
    let high: usize = abouts.iter().map(|a| a.len().max(1)).sum();
    if high + open.typed as usize > room {
        for (a, c) in abouts.iter_mut().zip(&list) {
            *a = vec![Row::text(fit(c.about.trim(), beside), t.faint())];
        }
    }
    for (n, (c, about)) in list.into_iter().zip(abouts).enumerate() {
        let mut label = label(c);
        if open.picked.contains(&n) {
            label = label.replacen('○', "●", 1);
        }
        // Without a word about it the label may use the whole line.
        let most = match c.about.trim().is_empty() {
            true => w.saturating_sub(4),
            false => col,
        };
        let label = fit(&label, most);
        let on = app.mark == Some(n) && open.text.is_none();
        let gap = " ".repeat((col + 2).saturating_sub(width(&label)));
        let mut row = Row::new(vec![
            Span::styled(format!("{}  ", n + 1), key),
            Span::styled(label, if on { t.strong() } else { word }),
        ]);
        let mut rest = about.into_iter();
        if let Some(first) = rest.next().filter(|_| !c.about.trim().is_empty()) {
            row.spans.push(Span::raw(gap));
            row.spans.extend(first.spans);
        }
        out.push(if on { row.mark('▸', t.hot()) } else { row });
        out.extend(rest.map(|r| r.indent(col as u16 + 5)));
    }
    match (&open.text, open.choices.is_empty()) {
        (None, false) if open.typed => {
            let n = open.choices.len();
            let on = app.mark == Some(n);
            let row = Row::new(vec![
                Span::styled(format!("{}  ", n + 1), key),
                Span::styled("Something else", if on { t.strong() } else { word }),
            ]);
            out.push(if on { row.mark('▸', t.hot()) } else { row });
        }
        (None, false) => {}
        (text, _) => {
            let text = text.as_deref().unwrap_or("");
            out.push(Row::new(vec![
                Span::styled("▸ ", t.hot()),
                Span::styled(fit_end(&visible_name(text), w.saturating_sub(4)), t.text()),
                Span::styled("▏", t.hot()),
            ]));
        }
    }
    out
}

/// The question, its details as far as they fit, and whether there is more of them below.
fn question(app: &App, q: &Question, w: usize, most: usize) -> (Vec<Row>, bool, usize, usize) {
    let t = &app.theme;
    let armed = q.shown.is_some_and(|s| app.now >= s + ASK_ARMS);
    let run = app.runs.get(&q.run);
    let who = match run {
        Some(r) if r.race.is_some() => format!("Lane {}: ", r.lane + 1),
        Some(r) if r.parent.is_some() => format!("The helper for \"{}\": ", fit(&r.title, 40)),
        _ => String::new(),
    };
    let w = w.min(110);
    let mut out = wrap(
        &styled(&format!("{who}{}", q.text), t.strong()),
        w,
        "",
        "",
        t.strong(),
    );
    let text = match q.unfolded {
        true => format!("{}\n\n{}", q.detail, q.more),
        false => q.detail.clone(),
    };
    let mut detail: Vec<Row> = text
        .split('\n')
        .filter(|_| !text.trim().is_empty())
        .flat_map(|l| wrap(&styled(l, t.dim()), w, "", "", t.dim()))
        .collect();
    let given = match &q.open {
        Some(open) => {
            let room = most.saturating_sub(out.len() + detail.len() + 1);
            answers(app, open, w, room, armed)
        }
        None => {
            // Both ways to agree stand together, and the last answer is always the no.
            let list: Vec<String> = ["Yes".to_string()]
                .into_iter()
                .chain(q.always.as_ref().map(|a| always(a)))
                .chain(["No".into()])
                .collect();
            choices(app, &list, w, armed)
        }
    };
    let kept = kept(app, w);
    let others = 1 + given.len() + kept.len() + q.unfolded as usize;
    // A question that is too long itself goes on among its details, so that the answers keep their place.
    if out.len() + others + detail.len().min(2) > most {
        let head = most.saturating_sub(others + 2).clamp(1, (most / 3).max(1));
        let rest = out.split_off(head.min(out.len()));
        detail.splice(0..0, rest);
    }
    let room = most.saturating_sub(out.len() + others).max(2);
    let last = detail.len().saturating_sub(room);
    let from = app.ask_scroll.min(last);
    let left = detail.len().saturating_sub(from + room);
    out.extend(detail.into_iter().skip(from).take(room));
    if q.unfolded {
        // Nobody has to read this, so the answers stay. The line stays as well, or they would move at the end.
        let s = if left == 1 { "" } else { "s" };
        let key = match app.drafts() && !app.editor.is_empty() {
            true => "page down",
            false => "space",
        };
        let how = format!("{left} more line{s}, {key} reads on");
        out.push(Row::text(if left > 0 { &how } else { "" }, t.faint()));
    }
    if left > 0 && q.open.is_some() {
        // In place of the empty line, so that the answers stay.
        let s = if left == 1 { "" } else { "s" };
        out.push(Row::text(
            format!("{left} more line{s}, page down reads on"),
            t.hot(),
        ));
        out.extend(given);
        out.extend(kept);
        return (out, true, last, room);
    }
    out.push(Row::default());
    if left > 0 && !q.unfolded {
        let s = if left == 1 { "" } else { "s" };
        out.push(Row::text(
            format!("{left} more line{s} to read before you can agree"),
            t.hot(),
        ));
    } else {
        out.extend(given);
    }
    out.extend(kept);
    (out, left > 0 && !q.unfolded, last, room)
}

/// A yes that holds for longer, and how long.
fn always(about: &str) -> String {
    match about.strip_suffix(" until you quit") {
        Some(what) => format!("Yes, until I quit: {what}"),
        None if about.starts_with("Yes") => about.into(),
        None => format!("Yes, and do not ask again: {about}"),
    }
}

fn confirm(app: &App, c: &Confirm, w: usize) -> Vec<Row> {
    let t = &app.theme;
    let files = |n: u32| {
        if n == 1 {
            "1 file".to_string()
        } else {
            format!("{n} files")
        }
    };
    let (what, detail, yes, no) = match c {
        Confirm::Unapply { step, files: n, .. } => (
            format!("Undo that apply? {} goes back to what it was", app.folder()),
            format!(
                "It put {} of step {step} there. The step itself stays.",
                files(*n)
            ),
            "Yes, put the old files back",
            "No, leave them",
        ),
        Confirm::Restore { files: n, .. } => (
            format!("An apply to {} was cut off halfway last time", app.folder()),
            format!(
                "About {} may be a mix of old and new now. Put the old ones back?",
                files(*n)
            ),
            "Yes, put the old files back",
            "No, I will look at it myself",
        ),
        Confirm::Delete { title, .. } => (
            format!("Delete the session \"{title}\" for good?"),
            "What was applied stays in your folder. Its conversation and all other files are lost."
                .into(),
            "Yes, delete it",
            "No, keep it",
        ),
    };
    let mut out = wrap(&styled(&what, t.strong()), w, "", "", t.strong());
    out.extend(wrap(&styled(&detail, t.dim()), w, "", "", t.dim()));
    out.push(Row::default());
    out.extend(choices(
        app,
        &[yes, no],
        w,
        app.now >= app.asked_at + ASK_ARMS,
    ));
    out.extend(kept(app, w));
    out
}

/// The question under a review: only once there is something to agree to.
pub fn page_question(app: &App, w: usize) -> Vec<Row> {
    let t = &app.theme;
    if let Some(Page::Review { sent: true, .. }) = &app.page {
        return vec![Row::text("Applying", t.dim())];
    }
    let list: Vec<String> = app.rulings().into_iter().map(|v| v.1).collect();
    if list.is_empty() {
        return vec![];
    }
    let although = match app.page {
        Some(Page::Review { step, .. }) => match app.result_for(step) {
            Some(l) if !l.verdict.ok && l.stale => " although the last test failed",
            Some(l) if !l.verdict.ok => " although the test failed",
            _ => "",
        },
        _ => "",
    };
    let what = match app.wanted_files().len() {
        0 => "No file is chosen".into(),
        1 => format!("Apply 1 file to {}{although}?", app.folder()),
        n => format!("Apply {n} files to {}{although}?", app.folder()),
    };
    let what = app
        .commit_question(app.wanted_files().len())
        .unwrap_or(what);
    let mut out = vec![Row::text(fit_end(&what, w), t.strong()).mark('?', t.hot())];
    out.extend(choices(app, &list, w, app.now >= app.asked_at + ASK_ARMS));
    out
}

/// What was just said, in the last line of a page. False when there is nothing.
pub fn notice(app: &App, buf: &mut Buffer, foot: Rect) -> bool {
    let Some((text, tone, _)) = &app.notice else {
        return false;
    };
    let t = &app.theme;
    let color = match tone {
        crate::app::Tone::Bad => t.gone,
        _ => t.hot,
    };
    let text = fit(text, foot.width as usize);
    put(buf, foot, foot.x, foot.y, &text, Style::new().fg(color));
    true
}

pub fn page_keys(app: &App, buf: &mut Buffer, area: Rect, below: usize) {
    let more = app.reading_hints();
    let mut keys: Vec<(&str, &str)> = vec![];
    if more.is_empty() || app.rulings().is_empty() {
        keys.extend(more.iter().map(|(k, what)| (*k, what.as_str())));
    }
    match app.page {
        Some(Page::Diff { .. }) => keys.extend([("a", "apply"), ("esc", "back")]),
        Some(Page::Review {
            picking: Some(_), ..
        }) => {
            keys.extend([
                ("space", "take or leave"),
                ("a", "all or none"),
                ("enter", "done"),
            ]);
        }
        Some(Page::Review { .. }) if !app.rulings().is_empty() => {
            keys.extend([("↑ ↓", "choose"), ("enter", "answer"), ("esc", "no")]);
            keys.extend(more.iter().map(|(k, what)| (*k, what.as_str())));
        }
        Some(Page::Aside(ref a)) if !a.over => keys.push(("esc", "stop and go back")),
        _ => keys.push(("esc", "back")),
    }
    // Beside what stands at the right.
    let room = area.width.saturating_sub(if below > 0 { 36 } else { 0 });
    hints(
        &app.theme,
        buf,
        Rect {
            width: room,
            ..area
        },
        &keys,
    );
    if below > 0 {
        let s = if below == 1 { "" } else { "s" };
        let x = put_right(
            buf,
            area,
            area.y,
            &format!("read on, {} more line{s}", number(below as u64)),
            app.theme.faint(),
        );
        put(
            buf,
            area,
            x.saturating_sub(6),
            area.y,
            "space",
            app.theme.dim(),
        );
    }
}

pub(crate) fn hints(t: &Theme, buf: &mut Buffer, area: Rect, keys: &[(&str, &str)]) -> u16 {
    let mut x = area.x;
    for (k, what) in keys {
        if x as usize + width(k) + width(what) + 1 > area.right() as usize {
            break;
        }
        x = put(buf, area, x, area.y, k, t.dim());
        x = put(buf, area, x + 1, area.y, what, t.faint()) + 3;
    }
    x
}

// ---------------------------------------------------------------- above the composer

/// The lanes of a race are being chosen.
fn racing(app: &App) -> bool {
    app.popup.as_ref().is_some_and(|p| p.kind == Kind::Race)
}

/// What the keys do with the lines of a race.
fn race_keys(app: &App) -> Vec<(&'static str, &'static str)> {
    let first = app.popup.as_ref().is_some_and(|p| p.at == 0);
    let enter = if first { "write the prompt" } else { "change" };
    vec![("← →", "number"), ("enter", enter), ("esc", "cancel")]
}

/// What will happen to the next prompt, and prompts that wait.
pub fn notes(app: &App, w: usize) -> Vec<Row> {
    let t = &app.theme;
    let mut out = vec![];
    // The list says all of it.
    if let Some(a) = app.armed.as_ref().filter(|_| !racing(app)) {
        let check = a
            .check
            .as_ref()
            .map_or(String::new(), |c| format!(", checked with {}", one_line(c)));
        let who: Vec<String> = a.lanes.iter().map(|l| app.runner(l)).collect();
        let who = if a.lanes.iter().any(Option::is_some) {
            format!(": {}", who.join(", "))
        } else {
            String::new()
        };
        let off = if app.popup.is_some() {
            ""
        } else {
            "esc cancels it"
        };
        let what = fit(
            &format!("Race of {} lanes{who}{check}", a.lanes.len()),
            w.saturating_sub(off.len() + 3),
        );
        out.push(Row::new(vec![
            Span::styled(what, t.hot()),
            Span::styled(format!("   {off}"), t.faint()),
        ]));
    }
    let said = |head: &'static str, text: &str, tail: &'static str| {
        let room = w.saturating_sub(width(head) + width(tail));
        Row::new(vec![
            Span::styled(head, t.faint()),
            Span::styled(fit(&one_line(text), room), t.dim()),
            Span::styled(tail, t.faint()),
        ])
    };
    // Until the model has it, it is not in the conversation.
    let here = |run: RunId| app.at == At::Live(run) || app.run_at() == Some(run);
    let passed: Vec<_> = app.passed.iter().filter(|p| here(p.0)).collect();
    for (_, text) in passed.iter().rev().take(2).rev() {
        out.push(said("sent  ", text, "   read at its next step"));
    }
    let waits = app.queued.len();
    for (i, q) in app.queued.iter().enumerate() {
        let last = i + 1 == waits;
        if waits > 3 && i == 1 {
            out.push(Row::text(
                format!("      and {} more", waits - 2),
                t.faint(),
            ));
        }
        if waits <= 3 || i == 0 || last {
            let now = last
                && app.race_view.is_none()
                && matches!(app.at, At::Live(_))
                && app.editor.is_empty();
            let tail = if now {
                "   enter send now   ↑ edit"
            } else {
                ""
            };
            out.push(said(if i == 0 { "next  " } else { "then  " }, q, tail));
        }
    }
    out
}

/// The model's own list, while it works through it.
pub fn todos(app: &App, w: usize, screen: u16) -> Vec<Row> {
    let t = &app.theme;
    let At::Live(id) = app.at else { return vec![] };
    let Some(r) = app
        .runs
        .get(&id)
        .filter(|_| screen >= 20 && app.race_view.is_none())
    else {
        return vec![];
    };
    if r.todos.is_empty() || r.todos.iter().all(|t| t.state == TodoState::Done) {
        return vec![];
    }
    let most = (screen / 5).clamp(3, 7) as usize;
    let n = r.todos.len();
    let at = r
        .todos
        .iter()
        .position(|t| t.state != TodoState::Done)
        .unwrap_or(0);
    let from = at.saturating_sub(1).min(n.saturating_sub(most));
    let mut out: Vec<Row> = r
        .todos
        .iter()
        .skip(from)
        .take(most)
        .map(|i| {
            let (mark, a, b) = match i.state {
                TodoState::Done => ("✓ ", Style::new().fg(t.pass), t.faint()),
                TodoState::Active => ("▸ ", t.hot(), t.text()),
                TodoState::Open => ("· ", t.faint(), t.dim()),
            };
            Row::new(vec![
                Span::styled(mark, a),
                Span::styled(fit(&i.text, w.saturating_sub(2)), b),
            ])
        })
        .collect();
    let left = n.saturating_sub(from + most);
    if left > 0 {
        out.push(Row::text(format!("  {left} more"), t.faint()));
    }
    out.push(Row::default());
    out
}

/// What is truly happening, for how long, and how to stop it.
pub fn status(app: &mut App, buf: &mut Buffer, area: Rect) {
    if let Some(crew) = status_line(app, buf, area) {
        app.hits.strip = crew;
    }
}

/// Returns where the crew can be opened, when the line speaks of it.
fn status_line(app: &App, buf: &mut Buffer, area: Rect) -> Option<Rect> {
    let t = &app.theme;
    // A race or workflow has only this line; there is none about the crew below it then.
    let job = app.crew_in_view();
    let mut crowd = String::new();
    let race = app
        .race_view
        .and_then(|r| app.races.get(&r))
        .filter(|r| r.over.is_none());
    let (phrase, since, tokens) = if let Some(race) = race {
        let runs = race.runs.iter().filter_map(|r| app.runs.get(r));
        let on = runs.clone().filter(|r| r.active()).count();
        let secs = runs.clone().map(|r| r.seconds(app.now)).max().unwrap_or(0);
        let phrase = match on {
            1 => "1 lane still going".into(),
            n => format!("{n} lanes going"),
        };
        (phrase, secs, runs.map(tokens_of).sum::<u64>())
    } else if let At::Live(id) = app.at
        && let Some(r) = app.runs.get(&id).filter(|r| r.active())
    {
        let silent = app.now.saturating_sub(r.heard);
        let quiet = r.state == RunState::Thinking && r.wait.is_none() && silent >= SILENT;
        let flow = job.filter(|_| r.state != RunState::Waiting);
        let phrase = match flow {
            _ if quiet && flow.is_none() => {
                format!("No word from the server for {}", clock(silent.as_secs()))
            }
            Some(j) => j.title.clone(),
            // The line above it says what, as long as it is in view.
            None if talk::says_itself(r) && !app.talk.away() => "Working".into(),
            None => talk::phrase(r),
        };
        let mut tokens = tokens_of(r);
        if let Some(j) = flow {
            let agents = || app.desk.crew.of(j.id);
            let on = agents().filter(|a| a.state.active()).count();
            let done = agents().filter(|a| a.state.good()).count();
            crowd = format!("  {on} at work, {done} done");
            tokens += agents().map(|a| a.usage.output).sum::<u64>();
        }
        if let Some(g) = app.goal.as_ref().filter(|g| g.run == id) {
            crowd += &format!("  goal, round {} of {}", g.round, g.rounds);
        }
        if let Some(l) = app.looping.as_ref().filter(|l| l.next.is_none()) {
            crowd += &format!("  loop, round {} of {}", l.round, l.rounds);
        }
        (phrase, r.seconds(app.now), tokens)
    } else if app.sent.is_some() {
        ("Sending".into(), 0, 0)
    } else if let Some((step, line, since)) = &app.checking {
        let phrase = format!("Checking step {step} with {}", one_line(line));
        (phrase, app.now.saturating_sub(*since).as_secs(), 0)
    } else {
        let text = match app.looping.as_ref().and_then(|l| Some((l, l.next?))) {
            _ if app.talk.away() => "esc goes to the end".into(),
            Some((l, next)) => format!(
                "Round {} of {} at {}: {}  esc ends the loop",
                l.round + 1,
                l.rounds,
                talk::time_of(next),
                fit(&one_line(&l.text), 40)
            ),
            None => return None,
        };
        put(buf, area, area.x, area.y, &text, t.faint());
        return None;
    };
    let waiting = matches!(app.at, At::Live(id) if race.is_none() && app.runs.get(&id).is_some_and(|r| r.wait.is_some()));
    // One time at a time: the one that is left.
    let mut tail = if waiting {
        crowd
    } else {
        format!("{crowd}  {}", clock(since))
    };
    if tokens > 0 {
        tail += &format!("  {} tokens", number(tokens));
    }
    let waits = |r: &crate::app::Run| r.active() && r.wait.is_some();
    let waits = match race {
        Some(race) => race.runs.iter().filter_map(|r| app.runs.get(r)).any(waits),
        None => matches!(app.at, At::Live(id) if app.runs.get(&id).is_some_and(waits)),
    };
    let alone = app.can_switch && app.host.as_ref().is_some_and(|h| h.fallback().is_empty());
    let stop = if waits && app.editor.is_empty() && alone && area.width >= 100 {
        "  enter tries now  /fallback goes on elsewhere  esc to stop"
    } else if waits && app.editor.is_empty() && app.queued.is_empty() {
        "  enter tries now  esc to stop"
    } else if race.is_none() && matches!(app.at, At::Step(_)) {
        ""
    } else if race.is_none()
        && app
            .run_at()
            .and_then(|r| app.runs.get(&r))
            .is_some_and(|r| r.race.is_some())
    {
        "  esc back to the race"
    } else {
        "  esc to stop"
    };
    let mut crew = if job.is_some() && app.asks.is_empty() {
        "alt+c crew"
    } else {
        ""
    };
    let whole = width(&phrase).min(20) + width(&tail) + stop.len() + crew.len() + 2;
    if whole > area.width as usize {
        crew = "";
    }
    let used = width(&tail) + stop.len() + if crew.is_empty() { 0 } else { crew.len() + 2 };
    let room = (area.width as usize).saturating_sub(used);
    let row = shimmer(app, &fit_words(&phrase, room.max(8)));
    let mut x = area.x;
    for s in &row.spans {
        x = put(buf, area, x, area.y, &s.content, s.style);
    }
    x = put(buf, area, x, area.y, &tail, t.faint());
    if !app.asks.is_empty() {
        return None;
    }
    x = put(buf, area, x, area.y, stop, t.faint());
    if crew.is_empty() {
        return None;
    }
    let from = x + 2;
    x = put(buf, area, from, area.y, crew, t.faint());
    Some(rect(from, area.y, x.saturating_sub(from), 1))
}

/// Where in time the view is, right above the line to write in.
pub fn when(app: &App, buf: &mut Buffer, area: Rect) {
    let t = &app.theme;
    let now = app.travel == Some(app.at);
    let where_ = match app.at {
        _ if now => "This is now. Every step you go left takes you one step back.".to_string(),
        At::Live(_) => "This one is still at work.".into(),
        At::Step(ROOT) => "Everything as it was before the first prompt.".into(),
        At::Step(s) => format!("The conversation and the files as they were after step {s}."),
    };
    let x = put(
        buf,
        area,
        area.x,
        area.y,
        "Time travel",
        t.hot().add_modifier(BOLD),
    ) + 3;
    let room = area.right().saturating_sub(x) as usize;
    let short = match app.at {
        _ if now => "This is now.".to_string(),
        At::Step(ROOT) => "Before the first prompt.".into(),
        At::Step(s) => format!("As it was after step {s}."),
        At::Live(_) => String::new(),
    };
    put(
        buf,
        area,
        x,
        area.y,
        &if width(&where_) <= room {
            where_
        } else {
            fit(&short, room)
        },
        t.dim(),
    );
}

/// What the finished steps report, and a guess for the reply that is coming in.
fn tokens_of(r: &crate::app::Run) -> u64 {
    r.tokens + r.chars as u64 / 4
}

// ---------------------------------------------------------------- the line of facts

/// The one hint that is most useful right now.
fn hint(app: &App) -> (&'static str, &'static str) {
    if app.editor.vim == Vim::Normal {
        return ("i", "to write");
    }
    if app.travel.is_some() {
        return ("← →", "step");
    }
    if app.editor.raw().starts_with('!') {
        return ("enter", "run it as a step of yours");
    }
    if app.editor.raw().starts_with("# ") {
        return ("enter", "keep it as a note for later sessions");
    }
    if app.popup.is_some() {
        return ("enter", "select");
    }
    if !app.asks.is_empty() || app.confirm.is_some() {
        return ("esc", "no");
    }
    if app.race_view.is_some() {
        return match app.hits.width {
            120.. if app.columns => ("ctrl+g", "back to the list"),
            120.. => ("ctrl+g", "side by side"),
            _ => ("alt+1", "watch one lane"),
        };
    }
    if !app.editor.is_empty() {
        return match app.at {
            At::Live(_) => ("enter", "queue"),
            _ => ("alt+enter", "new line"),
        };
    }
    if let At::Live(_) = app.at {
        let folded = |a: &(Rect, crate::row::Act)| matches!(a.1, crate::row::Act::Toggle(_));
        return match app.hits.acts.iter().any(folded) {
            true => ("ctrl+o", "show more"),
            false => ("/", "commands"),
        };
    }
    let applied = app.applied.as_ref().map(|a| a.0);
    // Nobody should be talked into copying files whose test has just failed.
    if app.unapplied() > 0 && applied != Some(app.anchor()) && !app.went_wrong() {
        return ("/apply", "review the changes");
    }
    if app.tree.steps.len() > 1 {
        ("←", "back in time")
    } else {
        ("/", "commands")
    }
}

pub fn footer(app: &App, buf: &mut Buffer, area: Rect) {
    let t = &app.theme;
    let mut left = area.x;
    if app.work != crate::Work::Ask {
        left = put(buf, area, left, area.y, app.work.label(), t.hot()) + 2;
    }
    let right = if let Some((text, tone, until)) = &app.notice {
        let age = 5.0 - until.saturating_sub(app.now).as_secs_f32();
        let color = match tone {
            Tone::Plain => t.ink,
            Tone::Good => t.hot,
            Tone::Bad => t.gone,
        };
        let shown = if app.reduced {
            1.0
        } else {
            (age / ms(200).as_secs_f32()).clamp(0.0, 1.0)
        };
        let room = area.right().saturating_sub(left) as usize;
        put_right(
            buf,
            area,
            area.y,
            &whole(text, room).map_or_else(|| fit(text, room), str::to_string),
            mix(t.ground, color, shown),
        )
    } else {
        let asked = !app.asks.is_empty() || app.confirm.is_some();
        let keys = match racing(app) {
            _ if asked => ask_keys(app),
            true => race_keys(app),
            false if app.dial.is_some() => {
                vec![("← →", "slide"), ("enter", "take it"), ("esc", "leave it")]
            }
            false if app.popup.is_some() => {
                vec![("↑ ↓", "choose"), ("enter", "select"), ("esc", "close")]
            }
            false => travel_keys(app),
        };
        if (app.travel.is_some()
            || racing(app)
            || asked
            || app.popup.is_some()
            || app.dial.is_some())
            && keys
                .iter()
                .map(|(k, v)| width(k) + width(v) + 4)
                .sum::<usize>()
                + 12
                <= area.width as usize
        {
            let need = keys
                .iter()
                .map(|(k, v)| width(k) + width(v) + 4)
                .sum::<usize>()
                - 3;
            let from = area.right() - need as u16;
            hints(t, buf, rect(from, area.y, need as u16, 1), &keys);
            return model_line(app, buf, area, left, from);
        }
        let (key, what) = hint(app);
        let mut facts = vec![];
        if app.spent.0 > 0.0 {
            facts.push(Span::styled(money(app.spent.0), t.faint()));
        }
        if let Some((used, limit)) = app.context.filter(|c| c.1 > 0) {
            let left = 100 - (used * 100 / limit).min(100);
            let style = if left < 15 {
                Style::new().fg(t.gone)
            } else {
                t.faint()
            };
            facts.push(Span::styled(format!("{left}% context left"), style));
        }
        let hint = width(key) + 1 + width(what);
        let mut need = hint + facts.iter().map(|f| width(&f.content) + 3).sum::<usize>();
        while need + 24 > area.width as usize && !facts.is_empty() {
            need -= width(&facts.remove(0).content) + 3;
        }
        if hint > area.width as usize {
            return;
        }
        let start = area.right().saturating_sub(need as u16).max(area.x);
        let mut x = start;
        for f in facts {
            x = put(buf, area, x, area.y, &f.content, f.style) + 3;
        }
        x = put(buf, area, x, area.y, key, t.dim());
        put(buf, area, x + 1, area.y, what, t.faint());
        start
    };
    model_line(app, buf, area, left, right);
}

/// What can be done with the step under the playhead. The most needed first, as many as fit.
fn travel_keys(app: &App) -> Vec<(&'static str, &'static str)> {
    let mut keys = vec![("← →", "step")];
    if app.lanes.count > 1 {
        keys.push(("↑ ↓", "branch"));
    }
    if app.hits.width >= 76 && app.layer_step().is_some() {
        keys.extend([("d", "changes"), ("a", "apply")]);
    }
    if app.hits.width >= 100 {
        keys.push(("+ -", "zoom"));
    }
    keys
}

fn model_line(app: &App, buf: &mut Buffer, area: Rect, left: u16, right: u16) {
    let t = &app.theme;
    let room = right.saturating_sub(left + 3) as usize;
    let effort = app
        .effort
        .as_ref()
        .map_or(String::new(), |e| format!(" {e}"));
    let gap = if app.beside.is_empty() { "" } else { "  " };
    let model = format!("{}{effort}{gap}{}", app.model, app.beside);
    if room < 8 {
        return;
    }
    let x = put(buf, area, left, area.y, &fit(&model, room), t.dim());
    // The highest effort costs the most, so it is never out of sight.
    if matches!(app.effort.as_deref(), Some("max" | "xhigh")) {
        let from = left + width(&app.model) as u16 + 1;
        for (i, at) in (from..from + width(effort.trim()) as u16).enumerate() {
            if at < x && at < area.right() {
                let color = super::dial::spectrum(i as f32 / 24.0, t.light);
                buf[(at, area.y)].set_style(Style::new().fg(color));
            }
        }
    }
    let room = room.saturating_sub(width(&model) + 3);
    if room >= 8 {
        // As long as the window allows, whatever else comes and goes in this line.
        let place = fit_path(&app.project, (area.width as usize / 3).min(48));
        let place = if width(&place) <= room {
            place
        } else {
            fit_end(app.folder(), room)
        };
        put(buf, area, x + 3, area.y, &place, t.faint());
    }
}

// ---------------------------------------------------------------- lists

/// The list over the composer. On the home screen it opens below, so as not to cover the picture. Its text leaves the
/// last `beside` columns to the companion, who stands in front of it.
pub fn popup(app: &mut App, buf: &mut Buffer, band: Rect, all: Rect, beside: u16) -> Option<Rect> {
    if app.dial.is_some() {
        return super::dial::draw(app, buf, band, all);
    }
    let (now, still) = (app.now, app.reduced);
    let t = app.theme;
    let home = app.home.is_some();
    let glass = app.home.as_ref().is_some_and(|h| h.panel.is_some());
    // The home screen has no line for the keys.
    let keys = (racing(app) && home).then(|| race_keys(app));
    let unchecked = app.armed.as_ref().is_some_and(|a| a.check.is_none());
    let typed = app.editor.text();
    let asking = app.models.is_none() && app.host.is_some() && typed.trim().is_empty();
    let p = app.popup.as_mut()?;
    let race = p.kind == Kind::Race;
    // At home the list takes the place of the line about mode and model. With the themes that line is about them.
    let from = band.bottom().saturating_sub(match p.kind {
        Kind::Theme => (all.height < 30) as u16,
        _ if band.height >= 5 => 2,
        _ => 0,
    });
    let below = all.bottom().saturating_sub(from);
    let above = band.y.saturating_sub(all.y);
    let down = home && below >= 5;
    let pad = (all.height >= 20) as u16;
    let room = if down { below } else { above }.saturating_sub(pad + 1);
    let most = match p.kind {
        // Whoever looks for a picture wants to see them all, not that there might be more below.
        Kind::Theme => 15,
        k => (if all.height >= 40 { 10 } else { 8 }) + super::foot::rows(k) as u16,
    };
    // A race says above its lines what it is.
    let head = (race && room >= 5) as u16;
    let foot = match room {
        _ if keys.is_none() => 0,
        10.. => 2,
        6.. => 1,
        _ => 0,
    };
    let room = (room - head - foot).min(most) as usize;
    if room == 0 {
        return None;
    }
    // The themes have a last line about where the marked one comes from.
    let w_ok = band.width >= 56 && !p.list.is_empty();
    let below_list = p.kind;
    let credit = match p.kind {
        // Two lines for it, or the end of the longest would be missing.
        Kind::Theme if room >= 9 => 3,
        Kind::Theme if room >= 8 => 2,
        Kind::Theme => 0,
        // What is below the others is a picture of the marked one.
        k if w_ok && room >= super::foot::rows(k) + 4 => super::foot::rows(k),
        _ => 0,
    };
    // Whoever sees a full list has to know that it goes on.
    let more = (credit == 0 && p.list.len() > room && room >= 4) as usize;
    let rows = p.list.len().clamp(1, room - credit - more);
    if p.at < p.top {
        p.top = p.at;
    } else if p.at >= p.top + rows {
        p.top = p.at + 1 - rows;
    }
    p.top = p.top.min(p.list.len().saturating_sub(rows));
    // Marked by something else than an arrow key, so there is no way to glide.
    if p.glide.to != p.at as f32 {
        p.glide = crate::anim::Ease::at(p.at as f32);
    }
    let w = band.width;
    let area = if down {
        rect(band.x, from + head, w, rows as u16)
    } else {
        rect(band.x, band.y - rows as u16, w, rows as u16)
    };
    let last = (credit + more) as u16 + foot;
    let area = if last > 0 && !down {
        rect(area.x, area.y - last, w, area.height)
    } else {
        area
    };
    let sheet = rect(
        area.x,
        area.y - head - if down { 0 } else { pad },
        w,
        area.height + head + pad + last,
    );
    wipe(buf, sheet);
    fill(buf, sheet, t.fill);
    if head > 0 {
        let x = area.x + 2 + home as u16 + glass as u16;
        let line = rect(x, area.y - head, sheet.right().saturating_sub(x + 1), 1);
        let x = put(buf, line, x, line.y, "Race", t.hot().add_modifier(BOLD)) + 3;
        // Of those that pass, the engine keeps the one that changes the least.
        let about = [
            "Several tries at the same prompt. The smallest change that passes the check wins",
            "Several tries, the smallest that passes the check wins",
            "Several tries. The smallest that passes wins",
            "Several tries at one prompt",
        ];
        let room = line.right().saturating_sub(x) as usize;
        let about = about.iter().find(|a| width(a) <= room).unwrap_or(&"");
        put(buf, line, x, line.y, about, t.faint());
    }
    if let Some(keys) = keys.filter(|_| foot > 0) {
        let x = area.x + 2 + home as u16 + glass as u16;
        let y = sheet.bottom() - 1 - if down { pad } else { 0 };
        let line = rect(x, y, sheet.right().saturating_sub(x + 1), 1);
        hints(&t, buf, line, &keys);
    }
    if more > 0 {
        let x = area.x + 2 + home as u16 + glass as u16;
        let how = if p.kind == Kind::Find {
            ""
        } else {
            ", keep typing"
        };
        put(
            buf,
            sheet,
            x,
            area.bottom(),
            &format!("{} more{how}", p.list.len() - rows),
            t.faint(),
        );
    }
    if credit > 0 && p.list.len() > rows {
        let text = format!("{} more", p.list.len() - rows);
        let edge = 2 + 3 * glass as u16;
        let line = rect(area.x, area.bottom(), w.saturating_sub(edge), 1);
        put_right(buf, line, line.y, &text, t.faint());
    }
    if credit > 0 && p.kind == Kind::Theme {
        let about = p.list.get(p.at).map_or("", |i| &i.args);
        let line = rect(
            area.x + 2 + 2 * glass as u16,
            // Air before it, or it would look like one more to choose.
            area.bottom() + 1,
            w.saturating_sub(4 + 4 * glass as u16),
            credit as u16 - 1,
        );
        let rows = wrap(
            &styled(about, t.faint()),
            line.width as usize,
            "",
            "",
            t.faint(),
        );
        for (i, r) in rows.iter().take(credit - 1).enumerate() {
            put_row(buf, line, line, line.y + i as u16, r);
        }
        if let Some(next) = rows.get(credit - 1) {
            let y = line.y + credit as u16 - 2;
            let text = format!("{} {}", rows[credit - 2].plain(), next.plain());
            put(
                buf,
                line,
                line.x,
                y,
                &fit(&text, line.width as usize),
                t.faint(),
            );
        }
    }
    app.hits.popup = area;
    let inset = home as u16 + glass as u16;
    let edge = (2 + inset).max(beside);
    let inner = rect(
        area.x + 2 + inset,
        area.y,
        area.width.saturating_sub(2 + inset + edge),
        area.height,
    );
    let theme = p.kind == Kind::Theme;
    if p.list.is_empty() {
        let what = match p.kind {
            Kind::Find if typed.trim().is_empty() => "Type a word to look for".into(),
            _ if asking => "Asking what there is".into(),
            Kind::Fallback | Kind::Helpers if typed.trim().is_empty() => {
                "There is no other model yet. /connect adds some".into()
            }
            _ => format!("Nothing found for {}", one_line(&typed)),
        };
        let what = &what;
        put(buf, inner, inner.x, inner.y, what, t.faint());
        return Some(sheet);
    }
    let shown = &p.list[p.top..p.top + rows];
    // In a narrow list what a command does matters more than what it takes.
    let narrow = p.kind == Kind::Command && inner.width < 60;
    let names = shown
        .iter()
        .map(|i| {
            width(&i.label)
                + if i.args.is_empty() || theme || narrow {
                    0
                } else {
                    width(&i.args) + 1
                }
        })
        .max()
        .unwrap_or(0)
        + (p.kind == Kind::Command) as usize;
    let has_about = shown.iter().any(|i| !i.about.is_empty());
    let col = if has_about {
        names.min(inner.width as usize * 55 / 100)
    } else {
        inner.width as usize
    };
    for (i, pick) in shown.iter().enumerate() {
        let y = inner.y + i as u16;
        let on = p.top + i == p.at && (p.kind != Kind::Shell || p.moved);
        // The ground of the marked line glides from the last one to this one.
        if p.kind != Kind::Shell || p.moved {
            let away = (p.top as f32 + i as f32
                - if still { p.at as f32 } else { p.glide.get(now) })
            .abs();
            if away < 1.0 {
                let lit = mix(t.fill, t.solid(t.ink), 0.075 * (1.0 - away));
                let whole = rect(
                    area.x + inset.saturating_sub(1),
                    y,
                    area.width.saturating_sub(2 * inset.saturating_sub(1)),
                    1,
                );
                if !glass {
                    fill(buf, whole, lit);
                }
                put(
                    buf,
                    area,
                    area.x + inset,
                    y,
                    "▸",
                    mix(t.fill, t.hot, 1.0 - away),
                );
            }
        }
        let base = if on { t.text() } else { t.dim() };
        let base = if on && t.flat() {
            base.add_modifier(BOLD)
        } else {
            base
        };
        let slash = if p.kind == Kind::Command { "/" } else { "" };
        let mut x = put(buf, inner, inner.x, y, slash, base);
        let mut used = width(slash);
        for (k, c) in pick.label.chars().enumerate() {
            if used + char_width(c) > col {
                put(buf, inner, x.saturating_sub(1), y, "…", t.faint());
                break;
            }
            let style = if pick.hit.contains(&k) {
                t.hot().add_modifier(BOLD)
            } else {
                base
            };
            x = put(buf, inner, x, y, c.encode_utf8(&mut [0; 4]), style);
            used += char_width(c);
        }
        if !pick.args.is_empty() && !theme && !narrow && used + 2 < col {
            put(
                buf,
                inner,
                x + 1,
                y,
                &fit(&pick.args, col - used),
                t.faint(),
            );
        }
        if has_about {
            let x = inner.x + col as u16 + 3;
            let about = fit(
                &visible_name(&pick.about),
                inner.right().saturating_sub(x) as usize,
            );
            put(
                buf,
                inner,
                x,
                y,
                &about,
                // In a race these are the values, and one that is missing decides it.
                match race {
                    true if unchecked && pick.value == "check" => Style::new().fg(t.gone),
                    true if on => t.text(),
                    _ if on || race => t.dim(),
                    _ => t.faint(),
                },
            );
            if race && pick.value.parse::<usize>().is_ok() {
                let from = x + width(&about) as u16 + 3;
                let from = from.max(inner.x + inner.width / 2);
                let to = inner.right().saturating_sub(1).min(from + 60);
                let line = rect(from, y, to.saturating_sub(from), 1);
                super::foot::track(buf, &t, line, i, now.as_secs_f32(), still);
            }
        }
    }
    if credit > 0 && below_list != Kind::Theme {
        // With an empty row before it, or it would look like one more to choose.
        let foot = rect(inner.x, area.bottom() + 1, inner.width, credit as u16 - 1);
        super::foot::draw(app, buf, foot);
    }
    Some(sheet)
}
