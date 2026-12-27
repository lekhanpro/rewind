//! One frame. A single column: the conversation, a line that says what is happening, the composer, the tape and one
//! line of facts. The home screen and the pages take the same space for a while.

mod band;
pub(crate) mod dial;
pub(crate) mod foot;
mod home;
pub mod hunks;
pub mod page;
pub(crate) mod pets;
mod race;
pub mod talk;
pub mod tape;
pub(crate) mod usage;
pub mod verbs;

use crate::{
    anim::{in_out, noise, out_cubic, progress},
    app::{App, At, DISSOLVE, Page, SHUTTER, Selection, ms},
    clean::{char_width, width},
    row::{Act, Join, Row},
    theme::{Theme, mix},
};
pub(crate) use band::hints;
use ratatui::{
    Frame,
    buffer::Buffer,
    layout::{Position, Rect},
    style::{Color, Modifier, Style},
};
pub(crate) use rw_core::{RunId, clock, number};
use std::rc::Rc;

/// Prose is never wider than this.
const COLUMN: u16 = 100;
/// The narrowest the text may get to make room for the companion.
const BESIDE: u16 = 76;

/// Where things were drawn, for the mouse.
#[derive(Default)]
pub struct Hits {
    pub(crate) width: u16,
    pub(crate) height: u16,
    pub(crate) tape: Rect,
    pub(crate) steps: Vec<(Rect, At)>,
    pub(crate) zoom: usize,
    pub(crate) dragging: bool,
    pub(crate) popup: Rect,
    pub(crate) parade: Rect,
    pub(crate) dial: Option<DialAt>,
    /// The composer.
    pub(crate) band: Option<Rect>,
    /// The composer on the home screen.
    pub(crate) prompt: Rect,
    /// The rows of the conversation or page: which one is on top, and how many empty ones are above it.
    pub(crate) text: Rect,
    pub(crate) first_row: usize,
    pub(crate) blank_rows: usize,
    pub(crate) acts: Vec<(Rect, Act)>,
    pub(crate) buddy: Option<Rect>,
    pub(crate) copies: Vec<RunId>,
    /// The line about everybody else at work.
    pub(crate) strip: Rect,
    /// The question has more to read below.
    pub(crate) ask_more: bool,
    /// How many lines of its details are shown at once.
    pub(crate) ask_rows: usize,
}

pub(crate) fn contains(r: Rect, x: u16, y: u16) -> bool {
    r.contains(Position { x, y })
}

/// Write inside `area` only. Returns the column after the text.
pub(crate) fn put(
    buf: &mut Buffer,
    area: Rect,
    x: u16,
    y: u16,
    text: &str,
    style: impl Into<Style>,
) -> u16 {
    let area = area.intersection(buf.area);
    if y < area.y || y >= area.bottom() || x < area.x || x >= area.right() {
        return x;
    }
    buf.set_stringn(x, y, text, (area.right() - x) as usize, style.into())
        .0
}

pub(crate) fn put_right(
    buf: &mut Buffer,
    area: Rect,
    y: u16,
    text: &str,
    style: impl Into<Style>,
) -> u16 {
    let x = area.right().saturating_sub(width(text) as u16).max(area.x);
    put(buf, area, x, y, text, style);
    x
}

pub(crate) fn rect(x: u16, y: u16, w: u16, h: u16) -> Rect {
    Rect {
        x,
        y,
        width: w,
        height: h,
    }
}

fn fill(buf: &mut Buffer, area: Rect, color: Color) {
    buf.set_style(area.intersection(buf.area), Style::new().bg(color));
}

/// Take what stands in `area` off again.
fn wipe(buf: &mut Buffer, area: Rect) {
    let area = area.intersection(buf.area);
    for y in area.y..area.bottom() {
        for x in area.x..area.right() {
            buf[(x, y)].reset();
        }
    }
}

/// The cell behind a wide character is empty, not a space. When the character goes, it then counts as changed and is
/// written again: some terminals leave half of the old character, or its ground, behind.
fn seal(buf: &mut Buffer) {
    let w = buf.area.width as usize;
    for i in 1..buf.content.len() {
        if i % w != 0
            && !buf.content[i - 1].symbol().is_ascii()
            && width(buf.content[i - 1].symbol()) > 1
        {
            buf.content[i].set_symbol("");
        }
    }
}

/// Fade everything in `area` toward the ground.
pub(crate) fn dim(buf: &mut Buffer, area: Rect, t: &Theme, by: f32) {
    if by <= 0.0 {
        return;
    }
    let area = area.intersection(buf.area);
    for y in area.y..area.bottom() {
        for x in area.x..area.right() {
            let c = &mut buf[(x, y)];
            if c.symbol() != " " {
                c.fg = mix(t.solid(c.fg), t.ground, by);
            }
            if c.bg != Color::Reset {
                c.bg = mix(c.bg, t.ground, by);
            }
        }
    }
}

/// Draw a row whose text begins at the left of `area`. Marks stand two columns before it, and what reaches across
/// goes from edge to edge of `whole`.
fn put_row(buf: &mut Buffer, whole: Rect, area: Rect, y: u16, row: &Row) {
    if let Some((color, from)) = row.fill {
        let across = if row.wide {
            whole
        } else {
            rect(area.x + from, y, area.width.saturating_sub(from), 1)
        };
        fill(buf, rect(across.x, y, across.width, 1), color);
    }
    if let Some((c, style)) = row.mark {
        put(
            buf,
            whole,
            area.x.saturating_sub(2),
            y,
            c.encode_utf8(&mut [0; 4]),
            style,
        );
    }
    let mut x = area.x;
    for s in &row.spans {
        x = put(buf, area, x, y, &s.content, s.style);
    }
    if let Some((text, style)) = &row.right {
        put_right(buf, area, y, text, *style);
    }
}

pub fn draw(app: &mut App, frame: &mut Frame) {
    let all = frame.area();
    let t = app.theme;
    let old = std::mem::take(&mut app.hits);
    app.hits = Hits {
        width: all.width,
        height: all.height,
        zoom: old.zoom,
        dragging: old.dragging,
        ..Default::default()
    };
    (app.pictures.home, app.pictures.buddy) = (false, None);
    app.pictures.copies.clear();
    app.pictures.parade = None;
    app.pictures.burst = None;
    let buf = frame.buffer_mut();
    if all.width < 20 || all.height < 6 {
        put(
            buf,
            all,
            all.x,
            all.y,
            "A little more room, please",
            t.dim(),
        );
        return t.reduce(buf);
    }
    let cursor = if app.desk.open {
        crew_view(app, buf, all)
    } else if app.on_shelf() && app.asks.is_empty() && app.confirm.is_none() {
        crate::shelf::draw(app, buf, all)
    } else if app.on_connect() && app.asks.is_empty() && app.confirm.is_none() {
        // A question waits in the conversation, and this comes back after it.
        crate::connect::draw(app, buf, all)
    } else if matches!(app.page, Some(Page::Pets)) && app.asks.is_empty() && app.confirm.is_none() {
        pets::draw(app, buf, all);
        None
    } else if matches!(app.page, Some(Page::Usage)) && app.asks.is_empty() && app.confirm.is_none()
    {
        usage::cost(app, buf, all);
        None
    } else if let Some(Page::Memory(m)) = &app.page
        && app.asks.is_empty()
        && app.confirm.is_none()
    {
        usage::memory(app, m, buf, all);
        None
    } else if app.sits() {
        crate::seat::draw(app, buf, all)
    } else if app.page_shows()
        && !matches!(
            app.page,
            Some(Page::Pets | Page::Usage | Page::Memory(_) | Page::Terminal(_))
        )
        && !app.on_connect()
        && !app.on_shelf()
    {
        page_view(app, buf, all)
    } else if app.home.is_some() {
        home::draw(app, buf, all)
    } else {
        conversation(app, buf, all)
    };
    // Just switched on: the composer lights up.
    if let Some(area) = app
        .hits
        .band
        .filter(|_| app.burst_until.is_some() && app.dial.is_none())
    {
        dial::pixels(app, buf, area, area.width as f64 * 0.82);
    }
    t.reduce(buf);
    seal(buf);
    if let Some(c) = cursor.filter(|c| all.contains(*c)) {
        frame.set_cursor_position(c);
    }
}

/// From top to bottom, without the conversation: whatever is left over is for that.
struct Plan {
    stage: Rect,
    todo: Rect,
    status: Rect,
    notes: Rect,
    strip: Rect,
    band: Rect,
    tape: Rect,
    foot: Rect,
}

/// Where the sliding bar is, for the mouse and for the companion on it.
pub(crate) struct DialAt {
    pub bar: Rect,
    pub spots: Vec<u16>,
    pub stand: Option<Rect>,
}

/// The size of the companion, and how wide the text may be beside it.
fn room(app: &App, all: Rect) -> (Option<(u16, u16)>, u16) {
    if app.race_view.is_some() && app.columns && all.width >= 120 {
        return (None, all.width - 4);
    }
    let text = all.width.saturating_sub(4).min(COLUMN);
    let Some(b) = &app.buddy else {
        return (None, text);
    };
    let (w, h) = b.size(app.cell);
    let beside = all.width.saturating_sub(w + 6);
    if all.height < h + 14 || beside < BESIDE {
        return (None, text);
    }
    (Some((w, h)), text.min(beside))
}

/// The crew view, with a question of somebody who is not in it below.
fn crew_view(app: &mut App, buf: &mut Buffer, all: Rect) -> Option<Position> {
    app.settle_crew();
    let mut area = all;
    if app.outside_ask() {
        let band = band::Band::new(app, all.width.saturating_sub(4), all.height, None);
        let height = band.height().min(all.height);
        area.height -= height;
        let at = rect(all.x, area.bottom(), all.width, height);
        band.draw(app, buf, at);
        app.theme.flat().then(|| band::rules(buf, at));
    }
    let cursor = app.draw_crew(area, buf);
    if let Some((text, tone, _)) = &app.notice {
        let color = if *tone == crate::app::Tone::Bad {
            app.theme.gone
        } else {
            app.theme.hot
        };
        let text = format!(
            "  {}",
            crate::clean::fit(text, area.width.saturating_sub(6) as usize)
        );
        let foot = rect(
            area.x + 2,
            area.bottom().saturating_sub(1),
            area.width.saturating_sub(4),
            1,
        );
        let x = foot.right().saturating_sub(width(&text) as u16).max(foot.x);
        wipe(buf, rect(x, foot.y, foot.right() - x, 1));
        put_right(buf, foot, foot.y, &text, Style::new().fg(color));
    }
    cursor
}

fn plan(app: &mut App, all: Rect, band: &band::Band, notes: u16, strip: u16, todo: u16) -> Plan {
    let roomy = all.height >= 24;
    let foot = 1;
    let tape = tape::grown(app);
    let tape = tape.min(all.height / 2);
    let height = band.height().min(all.height - foot - tape);
    let band = rect(
        all.x,
        all.bottom() - foot - tape - height,
        all.width,
        height,
    );
    let gap = roomy as u16;
    let strip = strip.min(band.y - all.y);
    let strip = rect(all.x, band.y - strip, all.width, strip);
    let notes = notes.min(strip.y - all.y);
    let notes = rect(all.x, strip.y - notes, all.width, notes);
    let line = (notes.y > all.y) as u16;
    let status = rect(
        all.x,
        notes.y.saturating_sub(line + gap).max(all.y),
        all.width,
        line,
    );
    let todo = todo.min(status.y - all.y);
    let todo = rect(all.x, status.y - todo, all.width, todo);
    let top = (all.height >= 16) as u16;
    let stage = rect(
        all.x,
        all.y + top,
        all.width,
        todo.y.saturating_sub(all.y + top + 1),
    );
    Plan {
        stage,
        todo,
        status,
        notes,
        strip,
        band,
        tape: rect(all.x, band.bottom(), all.width, tape),
        foot: rect(all.x, all.bottom() - foot, all.width, foot),
    }
}

/// Where the composer stands once the conversation has begun.
fn conversation_places(app: &mut App, all: Rect) -> Rect {
    let band = band::Band::new(app, all.width.saturating_sub(4), all.height, None);
    plan(app, all, &band, 0, 0, 0).band
}

fn conversation(app: &mut App, buf: &mut Buffer, all: Rect) -> Option<Position> {
    let t = app.theme;
    let (pet, w) = room(app, all);
    let band = band::Band::new(app, all.width.saturating_sub(4), all.height, None);
    let notes = band::notes(app, w as usize);
    let todos = band::todos(app, w as usize, all.height);
    let alone = !app.asks.is_empty() || app.confirm.is_some();
    // The companion keeps its place at the right.
    let across = all.width.min(w + 4);
    let strip = app.strip_rows(across, all.height, alone);
    let p = plan(
        app,
        all,
        &band,
        notes.len() as u16,
        strip,
        todos.len() as u16,
    );
    let text = rect(p.stage.x + 2, p.stage.y, w, p.stage.height);

    talk_view(app, buf, p.stage, text);
    dissolve(app, buf, p.stage);
    let line = rect(text.x, p.status.y, text.width, p.status.height);
    if app.travel.is_none() {
        band::status(app, buf, line);
    } else if line.height > 0 {
        band::when(app, buf, line);
    }
    for (rows, at) in [(&todos, p.todo), (&notes, p.notes)] {
        for (i, r) in rows.iter().enumerate() {
            put_row(
                buf,
                all,
                rect(text.x, at.y, text.width, at.height),
                at.y + i as u16,
                r,
            );
        }
    }
    // The status line may have said it already, with a place of its own to click.
    if p.strip.height > 0 {
        app.hits.strip = rect(p.strip.x, p.strip.y, across, p.strip.height);
        app.draw_strip(app.hits.strip, buf);
    }
    let cursor = band.draw(app, buf, p.band);
    tape::draw(app, buf, rect(all.x, p.tape.y, all.width, p.tape.height));
    band::footer(app, buf, rect(all.x + 2, p.foot.y, all.width - 4, 1));

    // Hue stands on whatever is on top: the composer, or the list that is open over it.
    let ground = band::popup(app, buf, p.band, all, 0).map_or(p.band.y, |l| l.y.min(p.band.y));
    let stand = app.hits.dial.as_ref().and_then(|d| d.stand);
    // On a bar it stands also where a corner would have no room for it.
    let corner = pet
        .filter(|p| app.hits.copies.is_empty() && ground >= all.y + p.1)
        .map(|(pw, ph)| rect(all.right() - pw - 2, ground - ph, pw, ph));
    if let Some(at) = stand.or(corner) {
        app.hits.buddy = Some(at);
        if app.cell.is_some() {
            app.pictures.buddy = Some(at);
        } else if let Some(b) = &app.buddy {
            b.render(at, buf, app.depth());
        }
    }
    t.flat().then(|| band::rules(buf, p.band));
    cursor
}

/// The rows of the conversation that are in view, standing on the bottom of the stage.
fn talk_view(app: &mut App, buf: &mut Buffer, stage: Rect, text: Rect) {
    let t = app.theme;
    let w = text.width as usize;
    if stage.height == 0 {
        return;
    }
    talk::lay_out(app, w);
    let mut live = talk::live_rows(app, w);
    if app.talk.total > 0 && !live.is_empty() {
        live.insert(0, Row::default());
    }
    let height = text.height as usize;
    let gap = app.talk.slack(height, live.len());
    live.extend(std::iter::repeat_n(Row::default(), gap));
    let still = app.reduced;
    let first = app.talk.view(height, live.len(), still);
    talk::wanted(app, first, first + height);
    let all = app.talk.total + live.len();
    // A short conversation begins at the top and stays there, so that nothing creeps and no list covers it.
    let blank = 0;
    let height = height.min(all);
    app.hits.text = text;
    (app.hits.first_row, app.hits.blank_rows) = (first, blank);
    let here = app.travel.is_some().then(|| app.anchor());
    let mut acts = vec![];
    let mut pets = vec![];
    for i in blank..height {
        let n = first + i - blank;
        let y = text.y + i as u16;
        let row = match n.checked_sub(app.talk.total) {
            Some(k) => live.get(k),
            None => app.talk.row(n),
        };
        let Some(row) = row else { continue };
        put_row(buf, stage, text, y, row);
        if let Some(act) = row.act {
            acts.push((rect(text.x, y, text.width, 1), act));
        }
        if let Some(run) = row.pet {
            pets.push((run, y));
        }
        // On the way through time only the step under the playhead is lit.
        if here.is_some() && n < app.talk.total && app.talk.step(n) != here {
            // Light grounds take away more with the same share.
            let far = if t.light { 0.32 } else { 0.5 };
            dim(buf, rect(stage.x, y, stage.width, 1), &t, far);
        }
    }
    app.hits.acts = acts;
    if let Some((pw, ph)) = app.copy_size(pets.len()) {
        for (run, y) in pets {
            let at = rect(text.x, y, pw, ph);
            if at.bottom() > stage.bottom() {
                continue;
            }
            app.hits.copies.push(run);
            if app.cell.is_some() {
                app.pictures.copies.push((run, at));
            } else if let Some(b) = app.runs.get(&run).and_then(|r| r.buddy.as_ref()) {
                b.render(at, buf, app.depth());
            }
        }
    }
    app.live_rows = live;
    highlight(app, buf);
}

fn page_view(app: &mut App, buf: &mut Buffer, all: Rect) -> Option<Position> {
    let t = app.theme;
    let w = all.width.saturating_sub(4).min(match app.page {
        // Code may use what there is.
        Some(Page::Help) => 156,
        _ => 120,
    });
    let ask = band::page_question(app, w as usize);
    // The answers matter more than the air around them.
    let air = (all.height as usize >= ask.len() + 6) as u16;
    let ask_rows = match ask.len() as u16 {
        0 => 0,
        n => (n + 2 * air).min(all.height - 1),
    };
    let gap = if ask.is_empty() { 1 } else { air };
    let top = (all.height >= 16) as u16;
    let text = rect(
        all.x + 2,
        all.y + top,
        w,
        all.height.saturating_sub(top + 1 + gap + ask_rows),
    );
    app.bring_comments();
    let key = talk::key((
        app.version,
        w,
        format!("{:?}", app.page.as_ref().map(Page::stage)),
        // Two reports can have the same name, such as the notes before and after another one.
        match &app.page {
            Some(Page::Report { text, .. }) => Some(text.as_str()),
            Some(Page::Aside(a)) => Some(a.text.as_str()),
            _ => None,
        },
        app.theme.light,
    ));
    let rows = match &app.page_rows {
        Some((k, rows)) if *k == key => rows.clone(),
        _ => {
            let rows = Rc::new(page::rows(app, w as usize));
            app.page_rows = Some((key, rows.clone()));
            rows
        }
    };
    let height = text.height as usize;
    let last = rows.len().saturating_sub(height);
    app.hits.text = text;
    app.follow_mark(&rows);
    app.page_scroll = app.page_scroll.min(last);
    app.hits.first_row = app.page_scroll;
    let spot = |i: usize| rows.get(i).and_then(|r| r.spot);
    for (i, r) in rows.iter().enumerate().skip(app.page_scroll).take(height) {
        let r = &app.dress(r, i == 0 || spot(i - 1) != r.spot);
        let i = i - app.page_scroll;
        put_row(
            buf,
            rect(all.x, text.y, all.width, text.height),
            text,
            text.y + i as u16,
            r,
        );
    }
    highlight(app, buf);
    let p = app.since(Some(app.page_opened), ms(160));
    dim(buf, text, &t, (1.0 - out_cubic(p)) * 0.8);
    if !ask.is_empty() {
        let band = rect(all.x, text.bottom() + gap, all.width, ask_rows);
        fill(buf, band, t.fill);
        for (i, r) in ask.iter().enumerate() {
            put_row(
                buf,
                band,
                rect(text.x, band.y, text.width, band.height),
                band.y + air + i as u16,
                r,
            );
        }
        t.flat().then(|| band::rules(buf, band));
    }
    let foot = rect(all.x + 2, all.bottom() - 1, all.width - 4, 1);
    let below = last - app.page_scroll;
    let cursor = app.draw_field(buf, foot);
    if !app.foot_taken() && !band::notice(app, buf, foot) {
        band::page_keys(app, buf, foot, below);
    }
    cursor
}

fn highlight(app: &App, buf: &mut Buffer) {
    let Some(s) = app.selection.filter(|s| s.moved) else {
        return;
    };
    let (a, b) = if s.from <= s.to {
        (s.from, s.to)
    } else {
        (s.to, s.from)
    };
    let t = &app.theme;
    let area = app.hits.text;
    let color = mix(t.ground, t.hot, 0.34);
    for i in 0..area.height as usize {
        let Some(n) = (app.hits.first_row + i).checked_sub(app.hits.blank_rows) else {
            continue;
        };
        if n < a.0 || n > b.0 {
            continue;
        }
        let Some(row) = row_at(app, n) else { continue };
        let from = if n == a.0 { a.1 } else { 0 }.max(row.lead);
        let to = if n == b.0 {
            b.1.saturating_add(1)
        } else {
            area.width
        }
        .min(row.width() as u16);
        if from < to {
            fill(
                buf,
                rect(area.x + from, area.y + i as u16, to - from, 1),
                color,
            );
        }
    }
}

fn row_at(app: &App, n: usize) -> Option<&Row> {
    if app.page_shows() {
        return app.page_rows.as_ref()?.1.get(n);
    }
    match n.checked_sub(app.talk.total) {
        Some(k) => app.live_rows.get(k),
        None => app.talk.row(n),
    }
}

/// The columns of the word at a place in the text, for a double click.
pub(crate) fn word_at(app: &App, (n, x): (usize, u16)) -> Option<(u16, u16)> {
    let text = row_at(app, n)?.plain();
    let part = |c: char| c.is_alphanumeric() || matches!(c, '_' | '-' | '.' | '/' | '~' | '@');
    let mut at = 0;
    let mut word: Option<(u16, u16)> = None;
    for c in text.chars() {
        let w = char_width(c) as u16;
        if part(c) {
            word = Some((word.map_or(at, |w| w.0), (at + w).saturating_sub(1)));
        } else {
            if word.is_some_and(|w| w.0 <= x && x <= w.1) {
                break;
            }
            word = None;
        }
        at += w;
    }
    // The full stop after it is no part of it.
    word.filter(|w| w.0 <= x && x <= w.1)
}

/// The chosen stretch as it was written: rows that were only wrapped join up again, and line numbers stay out.
pub(crate) fn selected(app: &App, s: Selection) -> String {
    let (a, b) = if s.from <= s.to {
        (s.from, s.to)
    } else {
        (s.to, s.from)
    };
    let mut out = String::new();
    for n in a.0..=b.0 {
        let Some(row) = row_at(app, n) else { continue };
        let from = if n == a.0 { a.1 } else { 0 }.max(row.lead) as usize;
        let to = if n == b.0 {
            b.1 as usize + 1
        } else {
            usize::MAX
        };
        let (mut x, mut part) = (0, String::new());
        for c in row.plain().chars() {
            if x >= from && x < to {
                part.push(c);
            }
            x += char_width(c);
        }
        if n > a.0 {
            match row.join {
                Join::Line => {
                    out.truncate(out.trim_end_matches(' ').len());
                    out.push('\n');
                }
                Join::Space => out.push(' '),
                Join::Glue => {}
            }
        }
        out += &part;
    }
    out.trim_end().to_string()
}

/// The old view gives way to the new one behind a soft front that moves the way the playhead does.
fn dissolve(app: &mut App, buf: &mut Buffer, stage: Rect) {
    let t = app.theme;
    if let Some(tr) = &app.transition
        && let Some(old) = tr.old.as_ref().filter(|o| o.area == stage)
    {
        let p = in_out(progress(app.now, tr.start, DISSOLVE)) * 1.35;
        for y in stage.y..stage.bottom() {
            let mut keep_pair = None;
            for x in stage.x..stage.right() {
                let along = (x - stage.x) as f32 / stage.width.max(1) as f32;
                let along = if tr.forward { along } else { 1.0 - along };
                let front = p - (along + (noise(x, y) - 0.5) * 0.16 + 0.15);
                let was = &old[(x, y)];
                // Both halves of a wide character must come from the same picture.
                let use_old = keep_pair.take().unwrap_or(front < 0.0);
                if width(was.symbol()) > 1 || width(buf[(x, y)].symbol()) > 1 {
                    keep_pair = Some(use_old);
                }
                if use_old {
                    buf[(x, y)] = was.clone();
                }
                let near = (1.0 - front.abs() / 0.16).max(0.0);
                let c = &mut buf[(x, y)];
                if near > 0.0 && c.symbol() != " " {
                    c.fg = mix(
                        mix(t.solid(c.fg), t.ground, near * 0.55),
                        t.hot,
                        near * 0.25,
                    );
                }
            }
        }
    }
    let mut shot = Buffer::empty(stage);
    for y in stage.y..stage.bottom() {
        for x in stage.x..stage.right() {
            shot[(x, y)] = buf[(x, y)].clone();
        }
    }
    app.shot = Some(shot);
}

impl App {
    /// The size of a lane's own companion, when there is room for one in each.
    pub(crate) fn copy_size(&self, lanes: usize) -> Option<(u16, u16)> {
        // Made of characters they would be the loudest thing on the screen, and the lanes far apart.
        self.cell?;
        let (w, h) = self.buddy.as_ref()?.size(self.cell);
        let fits = lanes > 0
            && !self.columns
            && self.hits.width >= w + 70
            && self.hits.height as usize >= lanes * (h.max(4) as usize + 1) + 12;
        fits.then_some((w, h.max(4)))
    }
}

impl Page {
    /// What decides how it looks, apart from what the app knows.
    fn stage(&self) -> (u8, u32, bool, Option<&str>) {
        match self {
            Page::Help
            | Page::Pets
            | Page::Usage
            | Page::Memory(_)
            | Page::Connect(_)
            | Page::Shelf(_)
            | Page::Terminal(_) => (0, 0, false, None),
            Page::Diff { step } => (1, *step, false, None),
            Page::Report { title, .. } => (3, 0, false, Some(title)),
            Page::Aside(a) => (4, a.id, a.over, a.error.as_deref().or(waits(a))),
            Page::Review {
                step, plan, error, ..
            } => (2, *step, plan.is_some(), error.as_deref()),
        }
    }
}

fn waits(a: &crate::app::Aside) -> Option<&str> {
    a.wait.as_ref().map(|w| w.1.as_str())
}

/// How far the home screen has gone out of the way.
fn left(app: &App) -> f32 {
    match app.home.as_ref().and_then(|h| h.leaving) {
        Some(s) => in_out(app.since(Some(s), SHUTTER)).max(0.001),
        // Right after enter: the prompt lies where it was written, and no empty composer flashes up in between.
        None if app.home.as_ref().is_some_and(|h| !h.preview) && !app.blank() => 0.001,
        None => 0.0,
    }
}

pub(crate) fn money(d: f64) -> String {
    match d {
        d if d < 0.01 => "under $0.01".into(),
        d if d < 100.0 => format!("${d:.2}"),
        d => format!("${d:.0}"),
    }
}

/// `text` with a soft light passing over it.
fn shimmer(app: &App, text: &str) -> Row {
    let t = &app.theme;
    if app.reduced || t.flat() {
        return Row::text(text, t.text());
    }
    let n = text.chars().count() as f32;
    let round = 1.5 + n / 40.0;
    let at = (app.now.as_secs_f32() % round) / round * (n + 24.0) - 12.0;
    let chars: Vec<_> = text
        .chars()
        .enumerate()
        .map(|(i, c)| {
            let light = (-((i as f32 - at) / 4.0).powi(2)).exp();
            (c, Style::new().fg(mix(t.dim, t.ink, light)))
        })
        .collect();
    Row::new(crate::row::spans(&chars))
}

const BOLD: Modifier = Modifier::BOLD;
