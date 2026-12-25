//! What takes the whole stage: help, the apply review, the empty state and the opening.

use super::{bold, pixels, put, put_right, rect, side};
use crate::{
    anim::{in_out, out_cubic},
    app::{App, Overlay},
    clean::{fit, fit_end, one_line, width},
    md,
    theme::mix,
};
use ratatui::{
    buffer::Buffer,
    layout::Rect,
    style::{Color, Style},
};
use rw_core::{ApplyPlan, StepId};

pub const EXAMPLE: &str = "add a --json flag to the export command and test it";

pub fn draw(app: &mut App, buf: &mut Buffer, area: Rect) {
    let t = app.theme;
    let area = rect(
        area.x + 2,
        area.y,
        area.width.saturating_sub(4),
        area.height,
    );
    match app.overlay.take() {
        Some(Overlay::Help) => {
            help(app, buf, area);
            app.overlay = Some(Overlay::Help);
        }
        Some(Overlay::Unapply { id, step, files }) => {
            let s = if files == 1 { "" } else { "s" };
            put(
                buf,
                area,
                area.x,
                area.y,
                &format!("Take step {step} back out of {}", app.project),
                bold(t.bone),
            );
            let text = format!(
                "{files} file{s} go back to how they were before the copy. If you have edited one of them since, \
                 nothing is touched and you are told which."
            );
            let lines = md::wrap_plain(
                &text,
                (area.width as usize).min(76),
                Style::new().fg(t.soft),
            );
            for (i, l) in lines.iter().enumerate() {
                super::put_line(buf, area, area.y + 2 + i as u16, l);
            }
            app.overlay = Some(Overlay::Unapply { id, step, files });
        }
        Some(Overlay::Apply {
            step,
            plan,
            sent,
            error,
            mut scroll,
        }) => {
            put(
                buf,
                area,
                area.x,
                area.y,
                &format!("Copy step {step} into {}", app.project),
                bold(t.bone),
            );
            match &plan {
                None => {
                    put(
                        buf,
                        area,
                        area.x,
                        area.y + 2,
                        "Comparing with your folder",
                        t.dim,
                    );
                }
                Some(p) => scroll = review(app, buf, area, step, p, scroll),
            }
            let line = match (&error, sent) {
                (Some(e), _) => Some((e.as_str(), t.gone)),
                (None, true) => Some(("Copying", t.hot)),
                _ => None,
            };
            if let Some((text, color)) = line {
                put(
                    buf,
                    area,
                    area.x,
                    area.y + 1,
                    &fit(text, area.width as usize),
                    color,
                );
            }
            app.overlay = Some(Overlay::Apply {
                step,
                plan,
                sent,
                error,
                scroll,
            });
        }
        None => {}
    }
}

/// Files and problems on the left, everything that would be copied on the right.
fn review(
    app: &mut App,
    buf: &mut Buffer,
    area: Rect,
    step: StepId,
    p: &ApplyPlan,
    scroll: usize,
) -> usize {
    let t = app.theme;
    let two = area.width >= 100;
    let col = rect(
        area.x,
        area.y + 2,
        if two {
            area.width * 46 / 100
        } else {
            area.width
        },
        area.height.saturating_sub(2),
    );
    let w = col.width as usize;
    let (added, removed) = side::sums(&p.changes);
    let mut y = col.y;
    let s = if p.changes.len() == 1 { "" } else { "s" };
    let head = if p.changes.is_empty() {
        "Nothing differs from your folder".to_string()
    } else {
        format!("{} file{s} would change", p.changes.len())
    };
    put(buf, col, col.x, y, &head, t.soft);
    side::totals(app, buf, col, added, removed);
    y += 2;

    // Problems get their room first, the list takes what is left.
    let need = if p.conflicts.is_empty() {
        0
    } else {
        p.conflicts.len() + 3
    } + if p.skipped.is_empty() {
        0
    } else {
        p.skipped.len() + 2
    };
    let room = col.bottom().saturating_sub(y);
    let notes = (need as u16).min(room * 2 / 3);
    let list = rect(
        col.x,
        y,
        col.width,
        (p.changes.len() as u16).min(room - notes),
    );
    let hidden = p.changes.len() - list.height as usize;
    let diff = two.then(|| app.diffs.get(&(step, true)).cloned()).flatten();
    let skip = if diff.is_some() {
        0
    } else {
        scroll.min(hidden)
    };
    side::file_list(app, buf, list, &p.changes, skip, false);
    y += list.height + 1;

    if !p.conflicts.is_empty() {
        put(
            buf,
            col,
            col.x,
            y,
            "You changed these meanwhile",
            bold(t.gone),
        );
        y += 1;
        for path in &p.conflicts {
            put(
                buf,
                col,
                col.x + 2,
                y,
                &fit_end(&one_line(&path.to_string_lossy()), w.saturating_sub(2)),
                t.bone,
            );
            y += 1;
        }
        put(
            buf,
            col,
            col.x,
            y,
            &fit("Nothing is copied while there are any", w),
            t.dim,
        );
        y += 2;
    }
    if !p.skipped.is_empty() {
        put(buf, col, col.x, y, "Left out", bold(t.soft));
        y += 1;
        for (path, why) in &p.skipped {
            let why = fit(&one_line(why), w / 2);
            let room = w.saturating_sub(width(&why) + 4);
            put(
                buf,
                col,
                col.x + 2,
                y,
                &fit_end(&one_line(&path.to_string_lossy()), room),
                t.dim,
            );
            put_right(buf, col, y, &why, t.faint);
            y += 1;
        }
        y += 1;
    }
    if p.conflicts.is_empty() && !p.changes.is_empty() {
        let text =
            "You have not touched any of them since. A backup is kept, and u puts everything back.";
        for l in md::wrap_plain(text, w, Style::new().fg(t.dim)) {
            super::put_line(
                buf,
                rect(col.x, y, col.width, col.bottom().saturating_sub(y)),
                y,
                &l,
            );
            y += 1;
        }
    }
    let Some(lines) = diff else { return skip };
    let right = rect(
        col.right() + 4,
        col.y,
        area.right().saturating_sub(col.right() + 4),
        col.height,
    );
    side::diff(app, buf, right, &lines, scroll)
}

type Keys = (&'static str, &'static [(&'static str, &'static str)]);

const HELP: [Keys; 5] = [
    (
        "Travel",
        &[
            ("← →", "a step back or on"),
            ("↑ ↓", "between tracks"),
            ("home end", "first and last step"),
            ("ctrl or alt + arrows", "the same while typing"),
            ("- =", "zoom the tape out or in"),
        ],
    ),
    (
        "Prompt",
        &[
            ("enter", "send from where the playhead is"),
            ("alt+enter", "new line"),
            ("ctrl+p ctrl+n", "earlier prompts"),
            ("alt+b alt+f", "by word"),
            ("esc", "clear"),
        ],
    ),
    (
        "Race",
        &[
            ("ctrl+r", "next prompt runs in 3 lanes"),
            ("/race 4 make test", "lanes, and a check to pick by"),
            ("ctrl+g", "show or leave the race"),
        ],
    ),
    (
        "Files",
        &[
            ("tab", "next file, or files when narrow"),
            ("ctrl+d", "one step, or all since the start"),
            ("ctrl+o", "open every tool call"),
            ("a", "review and copy into your folder"),
            ("u", "take the last copy back"),
        ],
    ),
    (
        "Session",
        &[
            ("ctrl+c", "stop, twice to quit"),
            ("pgup pgdn", "scroll, with shift the diff"),
        ],
    ),
];

fn help(app: &App, buf: &mut Buffer, area: Rect) {
    let t = &app.theme;
    let cols = if area.width >= 150 {
        3
    } else if area.width >= 92 {
        2
    } else {
        1
    };
    let col_w = (area.width / cols).min(60);
    let keys_w = 22;
    // The legend has the last row to itself.
    let floor = area.bottom().saturating_sub(if cols > 1 { 1 } else { 0 });
    let mut at = (0u16, area.y);
    for (title, keys) in HELP {
        let need = keys.len() as u16 + 2;
        if at.1 > area.y && at.1 + need > floor && at.0 + 1 < cols {
            at = (at.0 + 1, area.y);
        }
        let col = rect(
            area.x + at.0 * col_w,
            area.y,
            col_w.saturating_sub(2),
            floor - area.y,
        );
        put(buf, col, col.x, at.1, title, bold(t.bone));
        for (i, (k, what)) in keys.iter().enumerate() {
            let y = at.1 + 1 + i as u16;
            put(buf, col, col.x, y, k, t.sand);
            put(buf, col, col.x + keys_w, y, what, t.soft);
        }
        at.1 += need;
    }
    if cols > 1 {
        let y = area.bottom().saturating_sub(1);
        let x = put(buf, area, area.x, y, "On the tape  ", t.dim);
        let x = put(buf, area, x, y, "▂▅▇", t.bone);
        let x = put(buf, area, x + 1, y, "edits", t.dim);
        let x = put(buf, area, x + 3, y, "⣤⣶⣿", t.sand);
        let x = put(buf, area, x + 1, y, "made by a shell command", t.dim);
        let x = put(buf, area, x + 3, y, "▆▆", t.gone);
        let x = put(buf, area, x + 1, y, "deleted", t.dim);
        let x = put(buf, area, x + 3, y, "▏", t.soft);
        put(buf, area, x, y, "a prompt", t.dim);
    }
}

fn word_area(stage: Rect) -> (Rect, u16) {
    let scale = if stage.width >= 80 && stage.height >= 18 {
        2
    } else {
        1
    };
    let (w, h) = pixels::word_size(scale);
    let block = h + 6;
    let x = stage.x + stage.width.saturating_sub(w.max(56).min(stage.width)) / 2;
    let y = stage.y + stage.height.saturating_sub(block) * 2 / 5;
    (rect(x, y, stage.right().saturating_sub(x), h), scale)
}

pub fn empty(app: &App, buf: &mut Buffer, stage: Rect) {
    let t = &app.theme;
    let (word, scale) = word_area(stage);
    let mut y = stage.y;
    if stage.height >= 11 {
        pixels::word(buf, word, scale, |_| Some(t.bone));
        y = word.bottom() + 2;
    }
    let x = word.x;
    let w = stage.right().saturating_sub(x) as usize;
    put(
        buf,
        stage,
        x,
        y,
        &fit("Every step is kept, with the files it left behind.", w),
        t.soft,
    );
    put(
        buf,
        stage,
        x,
        y + 1,
        &fit("Your folder stays as it is until you say so.", w),
        t.soft,
    );
    put(buf, stage, x, y + 3, "Try", t.faint);
    put(
        buf,
        stage,
        x + 5,
        y + 3,
        &fit(EXAMPLE, w.saturating_sub(5)),
        t.bone,
    );
}

/// The playhead runs back over the name, leaving it behind, and the page comes up around it.
pub fn opening(app: &App, buf: &mut Buffer, all: Rect, stage: Rect, p: f32) {
    let t = &app.theme;
    let up = in_out((p - 0.62) / 0.38);
    let is_empty = app.tree.steps.len() <= 1;
    super::dim(buf, all, t.ground, 1.0 - up);
    let (area, scale) = word_area(stage);
    let (w, h) = pixels::word_size(scale);
    let run = out_cubic(p / 0.62);
    let at = area.x as f32 + w as f32 + 6.0 - run * (w as f32 + 12.0);
    let keep = if is_empty { 1.0 } else { 1.0 - up };
    if keep <= 0.02 {
        return;
    }
    if !is_empty {
        // Clear the way for the name while the page is still dark.
        for y in area.y..area.bottom().min(stage.bottom()) {
            for x in area.x..(area.x + w).min(stage.right()) {
                if up < 0.5 {
                    buf[(x, y)].set_symbol(" ");
                }
            }
        }
    }
    let shade = |x: u16| -> Option<Color> {
        let behind = (area.x + x) as f32 - at;
        if behind < 0.0 || (!is_empty && up >= 0.5) {
            return None;
        }
        Some(mix(t.ground, mix(t.hot, t.bone, behind / 16.0), keep))
    };
    pixels::word(buf, area, scale, shade);
    let gone = in_out((p - 0.5) / 0.2);
    let px = at.round().max(area.x as f32 - 3.0) as u16;
    for y in area.y.saturating_sub(1).max(all.y)..(area.y + h + 1).min(all.bottom()) {
        put(buf, all, px, y, "│", mix(t.hot, t.ground, gone));
        for k in 1..14u16 {
            if px + k < all.right() {
                let c = &mut buf[(px + k, y)];
                c.bg = mix(
                    c.bg,
                    t.hot,
                    (1.0 - k as f32 / 14.0).powi(2) * 0.3 * (1.0 - gone),
                );
            }
        }
    }
}
