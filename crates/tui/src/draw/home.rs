//! The first screen: a living picture with the name in it, and the composer on glass. Without a picture, the name, the composer and one
//! line worth knowing.

use super::{
    band, conversation, conversation_places, fill, left, put, put_right, put_row, rect, row_at,
    wipe,
};
use crate::{
    app::{App, Tone},
    clean::{fit, fit_path, whole, width},
    popup::Kind,
    row::Row,
    theme::{Mode, Theme, mix},
};
use ratatui::{
    buffer::Buffer,
    layout::{Position, Rect},
    style::{Color, Modifier, Style},
    text::Span,
};
use rw_buddy::gallery;

pub fn draw(app: &mut App, buf: &mut Buffer, all: Rect) -> Option<Position> {
    if app.home.as_ref().is_some_and(|h| h.panel.is_some()) && all.width >= 40 && all.height >= 10 {
        return living(app, buf, all);
    }
    let t = app.theme;
    let gone = left(app);
    let w = (all.width * 68 / 100)
        .clamp(60, 100)
        .min(all.width.saturating_sub(4));
    let band = composer(app, w, all.height, 1);
    let full = (1 + 1 + band.height() + 2).min(all.height);
    // A little above the middle looks like the middle.
    let y = all.y + ((all.height - full) * 2).div_ceil(5);
    let x = all.x + (all.width - w) / 2;
    let height = band.height().min(all.height);
    let place = rect(x, (y + 2).min(all.bottom() - height), w, height);
    if gone > 0.0 {
        leave(app, buf, all, place, band, gone);
        // Nothing is typed anywhere until the composer stands still.
        return None;
    }
    let room = (w as usize).saturating_sub(width(&app.name) + 3);
    put(buf, all, x, y, &app.name, t.strong());
    put_right(
        buf,
        rect(x, y, w, 1),
        y,
        &fit_path(&app.project, room.min(48)),
        t.faint(),
    );
    let cursor = band.draw(app, buf, place);
    if t.flat() {
        band::rules(buf, place);
    }
    let below = rect(x, place.bottom() + 1, w, 1);
    let bottom = rect(all.x + 2, all.bottom() - 1, all.width - 4, 1);
    if below.y < bottom.y {
        facts(app, buf, below);
    }
    if !app.label.is_empty() && place.bottom() <= bottom.y {
        put_right(buf, bottom, bottom.y, &app.label, t.faint());
    }
    band::popup(app, buf, place, all, 0);
    visit(app, buf, all, place);
    cursor
}

/// The companion stands on the composer while it is being chosen or patted.
fn visit(app: &mut App, buf: &mut Buffer, all: Rect, place: Rect) {
    let bar = app.hits.dial.as_ref().and_then(|d| d.stand);
    let Some(b) = app.buddy.as_ref().filter(|_| app.visits() || bar.is_some()) else {
        return;
    };
    let (w, h) = b.size(app.cell);
    let Some(y) = place.y.checked_sub(h).filter(|&y| y >= all.y) else {
        return;
    };
    // Before the end, which is round where the composer is glass.
    let corner = rect((place.right().saturating_sub(w + 5)).max(place.x), y, w, h);
    let at = bar.unwrap_or(corner);
    app.hits.buddy = Some(at);
    if app.cell.is_none() {
        b.render(at, buf, app.depth());
    } else {
        app.pictures.buddy = Some(at);
    }
}

/// The composer as it stands here: with a line about mode and model, and what waits for the next prompt above it.
fn composer(app: &App, w: u16, height: u16, inset: u16) -> band::Band {
    let inner = w.saturating_sub(4 + 2 * inset);
    let under = under(app, inner as usize, &app.theme);
    let mut band = band::Band::new(app, inner, height, Some(under));
    band.inset = inset;
    let notes = band::notes(app, inner as usize);
    if let Some(c) = band.cursor.as_mut().filter(|_| !notes.is_empty()) {
        c.1 += notes.len() as u16;
        band.rows.splice(0..0, notes);
    }
    band
}

/// With a picture: it fills the window, or stands whole in the middle, and everything has its colours.
fn living(app: &mut App, buf: &mut Buffer, all: Rect) -> Option<Position> {
    let own = app.theme;
    let gone = left(app);
    let (term, cell, depth) = ((all.width, all.height), app.cell, app.depth());
    let dark = app.home_dark();
    let look = app.panel()?.look();
    app.theme = own.home(&look, !dark);
    let t = app.theme;
    // How wide the composer is does not depend on how high it is.
    let w = app
        .panel()
        .map_or(0, |p| p.arrange(term, cell, depth, 5).width);
    // Away from the round ends of the glass.
    let band = composer(app, w, all.height, 2);
    let height = band.height().min(all.height - 1);
    let panel = app.panel()?;
    let place = panel.arrange(term, cell, depth, height);
    let visible = panel.visible();
    let whole = panel.gallery() && !panel.shifting();
    if !visible {
        fill(buf, all, t.ground);
    } else if cell.is_none() {
        panel.render(all, buf);
    }
    app.pictures.home = cell.is_some();
    // With real pixels the glass is part of the picture, and its cells stay bare.
    let glass = visible && cell.is_some();
    if gone > 0.0 {
        app.theme = own;
        if cell.is_none() {
            super::dim(buf, all, &own, gone);
        }
        leave(app, buf, all, place, band, gone);
        return None;
    }
    let mut cursor = band.draw(app, buf, place);
    app.hits.prompt = place;
    if whole {
        let foot = rect(
            place.x + 1,
            all.bottom() - 1,
            place.width.saturating_sub(2),
            1,
        );
        let dim = Color::Rgb(look.dim[0], look.dim[1], look.dim[2]);
        put(
            buf,
            foot,
            foot.x,
            foot.y,
            &fit_path(&app.project, foot.width as usize / 2),
            dim,
        );
        put_right(buf, foot, foot.y, &app.label, dim);
    }
    let list = band::popup(app, buf, place, all, 0);
    visit(app, buf, all, place);
    if let Some(p) = app.panel().filter(|_| glass) {
        if let Some(l) = list {
            p.stretch(l);
        }
        for q in list
            .unwrap_or(place)
            .union(place)
            .intersection(all)
            .positions()
        {
            buf[q].bg = Color::Reset;
        }
    }
    // The page has its own colours, so the terminal's own text colour might not show on it.
    for c in &mut buf.content {
        if c.fg == Color::Reset {
            c.fg = t.ink;
        }
    }
    app.theme = own;
    cursor.take_if(|c| all.contains(*c))
}

/// The one movement into the conversation. The picture fades, the composer slides down to where it stays, and the prompt
/// lies down in the place it had in the composer. Everything else fades in around them.
fn leave(
    app: &mut App,
    buf: &mut Buffer,
    all: Rect,
    from: Rect,
    mut band: band::Band,
    mut gone: f32,
) {
    let t = app.theme;
    let mut end = Buffer::empty(all);
    conversation(app, &mut end, all);
    let to = conversation_places(app, all);
    let way = |gone: f32| {
        let go = |a: u16, b: u16| (a as f32 + (b as f32 - a as f32) * gone).round() as u16;
        let (left, right) = (go(from.x, to.x), go(from.right(), to.right()));
        rect(
            left,
            go(from.y, to.y),
            right - left,
            go(from.height, to.height),
        )
    };
    let rgb = |c: Color| match c {
        Color::Rgb(r, g, b) => [r, g, b],
        _ => [0; 3],
    };
    let (ground, strip) = (rgb(t.ground), rgb(t.fill));
    let mut glass = false;
    let cell = app.cell;
    // First the composer goes all the way to its place. Only then the rest comes, so nothing shows through or stands
    // beside a strip that still moves.
    let slide = |gone: f32| crate::anim::in_out(gone / 0.75);
    if let Some(p) = app.panel() {
        gone = p.leave(way(slide(gone)), ground, strip, gone);
        glass = cell.is_some() && p.visible();
    }
    let late = ((gone - 0.75) / 0.25).clamp(0.0, 1.0);
    let gone = slide(gone);
    let go = |a: u16, b: u16| (a as f32 + (b as f32 - a as f32) * gone).round() as u16;
    // The companion comes when everything stands.
    app.pictures.buddy = None;
    app.pictures.copies.clear();
    let said: Vec<Row> = match app.hits.first_row {
        0 => (0..)
            .map_while(|i| row_at(app, i).filter(|r| r.wide).cloned())
            .collect(),
        _ => vec![],
    };
    let lies = app.hits.text.y + app.hits.blank_rows as u16;
    let lying = lies..lies + said.len() as u16;
    for y in (all.y..all.bottom()).filter(|y| !lying.contains(y)) {
        for x in all.x..all.right() {
            let c = &end[(x, y)];
            // What comes shows only on what has gone.
            if late == 0.0
                || to.contains(Position { x, y })
                || c.symbol() == " " && c.bg == Color::Reset
            {
                continue;
            }
            let mut c = c.clone();
            c.fg = mix(t.ground, t.solid(c.fg), late);
            if c.bg != Color::Reset {
                c.bg = mix(t.ground, c.bg, late);
            }
            buf[(x, y)] = c;
        }
    }
    let place = way(gone);
    let (left, right) = (place.x, place.right());
    let inset = band.inset;
    band.under = None;
    band.inset = go(inset, 0);
    band.draw(app, buf, place);
    let place = place.intersection(all);
    for y in place.y..place.bottom() {
        for x in place.x..place.right() {
            let c = &mut buf[(x, y)];
            if late == 0.0 {
                // The empty composer has nothing to say yet, not even in the colour of its ground.
                c.set_symbol(" ");
            } else if x >= place.x + 2 {
                c.fg = mix(t.fill, t.solid(c.fg), late);
            }
            if glass {
                c.bg = Color::Reset;
            }
        }
    }
    if t.flat() {
        band::rules(buf, place);
    }
    let pad = band.pad;
    let text = rect(
        go(from.x + 2 + inset, app.hits.text.x),
        0,
        app.hits.text.width,
        all.height,
    );
    for (i, row) in said.iter().enumerate() {
        let y = go(from.y + pad, lies) + i as u16;
        let mut row = row.clone();
        // The ground is drawn here, since it is still growing to the full width.
        row.fill = None;
        let strip = rect(left, y, right - left, 1);
        wipe(buf, strip);
        if !glass {
            fill(buf, strip, mix(t.fill, t.said, gone));
        } else if late > 0.0 || y < place.y {
            // On glass it has no ground of its own, only where it comes to lie.
            fill(buf, strip, mix(t.ground, t.said, late));
        }
        put_row(buf, all, text, y, &row);
    }
}

/// Mode and model, and at the right three hints, or what there is to say.
fn under(app: &App, w: usize, t: &Theme) -> Row {
    if app.popup.as_ref().is_some_and(|p| p.kind == Kind::Theme) {
        return versions(app, w, t);
    }
    let mode = if app.plan { "Plan" } else { "Build" };
    let effort = app
        .effort
        .as_ref()
        .map_or(String::new(), |e| format!(" {e}"));
    let gap = if app.beside.is_empty() { "" } else { "  " };
    let mut model = format!("{}{effort}{gap}{}", app.model, app.beside);
    let mut said: Vec<(String, Style)> = vec![];
    if let Some((text, tone, _)) = &app.notice {
        let color = match tone {
            Tone::Plain => t.dim(),
            Tone::Good => t.hot(),
            Tone::Bad => Style::new().fg(t.gone),
        };
        // The longest wording beside the model. Something that cannot be shortened has the line for itself.
        let room = w.saturating_sub(width(mode) + 4);
        let beside = room.saturating_sub(width(&model));
        let short = whole(text, beside).or_else(|| {
            model.clear();
            whole(text, room)
        });
        said.push((short.map_or_else(|| fit(text, room), str::to_string), color));
    } else if app.editor.raw().starts_with('!') {
        said.push(("enter runs it as a step of yours".into(), t.faint()));
    } else if app.editor.raw().starts_with("# ") {
        said.push(("enter keeps it as a note for later".into(), t.faint()));
    } else if app.welcome && app.editor.is_empty() {
        let n = gallery::ids().count() - 1;
        let name = app
            .theme_id()
            .and_then(|id| gallery::entries().into_iter().find(|e| e.id == id));
        let name = name.map_or(String::new(), |e| format!("{}, ", e.name));
        let first = format!("{name}one of {}   ", n + 1);
        // The name of the model comes before the name of the picture.
        if width(&first) + 21 + width(mode) + width(&app.model) + effort.len() + 4 <= w {
            said.extend([
                (first, t.faint()),
                ("/theme".into(), t.hot()),
                (" has the others".into(), t.faint()),
            ]);
        } else {
            said.extend([
                ("/theme".into(), t.hot()),
                (" has more pictures".into(), t.faint()),
            ]);
        }
    }
    let least = said.iter().map(|s| width(&s.0)).sum::<usize>();
    let model = fit(&model, w.saturating_sub(width(mode) + 4 + least));
    let mut used = width(mode) + 2 + width(&model);
    let mut spans = vec![
        Span::styled(mode, t.hot().add_modifier(Modifier::BOLD)),
        Span::raw("  "),
        Span::styled(model, t.text()),
    ];
    let hints = [
        ("/", "commands"),
        ("@", "files"),
        ("shift+tab", if app.plan { "build" } else { "plan" }),
    ];
    let need = |n: usize| {
        hints[..n]
            .iter()
            .map(|(k, v)| width(k) + 1 + width(v) + 3)
            .sum::<usize>()
    };
    if said.is_empty()
        && let Some(n) = (1..=hints.len()).rev().find(|&n| used + need(n) + 2 <= w)
    {
        for (i, (k, v)) in hints[..n].iter().enumerate() {
            let sep = if i + 1 < n { "   " } else { "" };
            said.extend([(k.to_string(), t.dim()), (format!(" {v}{sep}"), t.faint())]);
        }
    }
    let wide = said.iter().map(|s| width(&s.0)).sum::<usize>();
    let gap = w.saturating_sub(used + wide).max(2);
    used += gap + wide;
    spans.push(Span::raw(" ".repeat(gap)));
    spans.extend(said.into_iter().map(|(s, style)| Span::styled(s, style)));
    debug_assert!(used <= w + 3);
    Row::new(spans)
}

/// While a theme is being chosen: which version of it, and which layout.
fn versions(app: &App, w: usize, t: &Theme) -> Row {
    let mut spans = vec![Span::styled("← → ", t.dim())];
    let on = Style::new().fg(t.hot).add_modifier(Modifier::BOLD);
    for (v, name) in [
        (Mode::Auto, "automatic"),
        (Mode::Dark, "dark"),
        (Mode::Light, "light"),
    ] {
        let of = if v == app.look.version { on } else { t.faint() };
        spans.push(Span::styled(format!(" {name} "), of));
    }
    let tail = if app.look.gallery {
        "fills the window"
    } else {
        "in a frame"
    };
    let gap = w.saturating_sub(29 + 7 + width(tail));
    if gap >= 2 {
        spans.push(Span::raw(" ".repeat(gap)));
        spans.extend([
            Span::styled("ctrl+g ", t.dim()),
            Span::styled(tail, t.faint()),
        ]);
    }
    Row::new(spans)
}

/// How to go on where the last session stopped, or something to begin with.
fn facts(app: &App, buf: &mut Buffer, area: Rect) {
    let t = &app.theme;
    let w = area.width as usize;
    let (what, how) = if app.tree.steps.len() > 1 {
        let n = app.tree.steps.len() - 1;
        let s = if n == 1 { "" } else { "s" };
        (format!("{n} step{s} on the tape"), "← opens it")
    } else if let Some(s) = app.sessions.first() {
        let n = if s.steps == 1 {
            "1 step".into()
        } else {
            format!("{} steps", s.steps)
        };
        let title = crate::clean::one_line(&s.title);
        let mut tail = format!(", {n}, {}", s.when);
        let mut how = "/sessions opens it";
        let room = |tail: &str, how: &str| w.saturating_sub(width(tail) + how.len() + 18);
        // What it was about matters more than when and how.
        if room(&tail, how) < width(&title).min(24) {
            how = "";
        }
        if room(&tail, how) < width(&title).min(24) {
            tail.clear();
        }
        (
            format!("Last time: {}{tail}", fit(&title, room(&tail, how))),
            how,
        )
    } else if let Some(e) = app.example.as_ref().filter(|_| app.editor.is_empty()) {
        let how = "tab uses it";
        (
            format!("Try: {}", fit(e, w.saturating_sub(how.len() + 9))),
            how,
        )
    } else {
        (
            "Your files stay untouched until you apply a step".into(),
            "",
        )
    };
    put(
        buf,
        area,
        area.x + 3,
        area.y,
        &fit(&what, w.saturating_sub(2)),
        t.dim(),
    );
    if width(&what) + width(how) + 6 <= w {
        put_right(
            buf,
            rect(area.x, area.y, area.width - 3, 1),
            area.y,
            how,
            t.faint(),
        );
    }
}
