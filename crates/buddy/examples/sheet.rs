//! Writes everything this crate draws as contact sheets and videos, through the real bytes and cells.
//!
//! cargo run --release -p rw-buddy --example sheet -- target/buddy/shots [acts|pets|speed|video|bytes|ask]...

#[path = "../tests/common/mod.rs"]
mod common;

use common::{Image, Terminal, cells, video};
use ratatui::{buffer::Buffer, layout::Rect};
use rw_buddy::{Act, Buddy, Depth, Panel, Pet};
use std::{
    path::PathBuf,
    time::{Duration, Instant},
};

const NIGHT: [u8; 3] = [0x12, 0x13, 0x18];
const PAPER: [u8; 3] = [0xfa, 0xf8, 0xf2];

fn main() {
    let mut args = std::env::args().skip(1);
    let out = PathBuf::from(args.next().unwrap_or("target/buddy/shots".into()));
    std::fs::create_dir_all(&out).unwrap();
    let only: Vec<String> = args.collect();
    let want = |s: &str| only.is_empty() || only.iter().any(|o| o == s);
    if want("acts") {
        acts(&out);
    }
    if want("speed") {
        speed();
    }
    if only.iter().any(|o| o == "ask") {
        // For `tests/ask.py`, which plays the terminal.
        let start = Instant::now();
        let answer = rw_buddy::kitty::ask(Duration::from_millis(150));
        println!(
            "{answer:?} shared={} {} ms",
            rw_buddy::kitty::shared_memory(),
            start.elapsed().as_millis()
        );
        return;
    }
    if only.iter().any(|o| o == "bytes") {
        bytes(&out);
    }
    if want("pets") {
        pets(&out);
        tricks(&out);
    }
    if want("video") {
        videos(&out);
    }
}

/// One picture of Hue as the terminal shows it.
fn hue(b: &mut Buddy, term: &mut Terminal, cell: (u16, u16), ground: [u8; 3]) -> Image {
    let (w, h) = b.size(Some(cell));
    let mut i = Image::new(
        w as usize * cell.0 as usize,
        h as usize * cell.1 as usize,
        ground,
    );
    term.feed(&b.image(Rect::new(0, 0, w, h), cell));
    term.show(&mut i);
    i
}

/// The trick of each, sixteen moments of it.
fn tricks(out: &std::path::Path) {
    let (w, h) = (30 * 4 + 8, 22 * 4 + 8);
    let mut sheet = Image::new(16 * w, Pet::ALL.len() * h, NIGHT);
    for (row, who) in Pet::ALL.into_iter().enumerate() {
        let mut b = Buddy::new(who, false, 1);
        b.set(Act::Trick);
        let mut term = Terminal::new((30 * 4, 22));
        for col in 0..16 {
            let i = hue(&mut b, &mut term, (30 * 4, 22), NIGHT);
            sheet.paste(&i, col * w, row * h, 1);
            b.tick(Duration::from_millis(312));
        }
    }
    sheet.save(out.join("tricks.png"));
}

/// Everybody in every act, on dark and light, and without graphics.
fn pets(out: &std::path::Path) {
    let (w, h) = (30 * 5, 22 * 5 + 12);
    for (name, ground, light) in [("pets.png", NIGHT, false), ("pets-light.png", PAPER, true)] {
        let mut sheet = Image::new(Act::ALL.len() * w, Pet::ALL.len() * h, ground);
        for (row, who) in Pet::ALL.into_iter().enumerate() {
            for (col, act) in Act::ALL.into_iter().enumerate() {
                let mut b = Buddy::new(who, true, 1);
                b.on_light(light);
                b.set(act);
                let mut term = Terminal::new((30 * 5, 28));
                let i = hue(&mut b, &mut term, (30 * 5, 28), ground);
                sheet.paste(&i, col * w, row * h + 6, 1);
            }
        }
        sheet.save(out.join(name));
    }
    let mut buf = Buffer::empty(Rect::new(0, 0, 7 * 18, 3 * 8));
    for (col, who) in Pet::ALL.into_iter().enumerate() {
        for (row, act) in [Act::Idle, Act::Type, Act::Love].into_iter().enumerate() {
            let mut b = Buddy::new(who, true, 1);
            b.set(act);
            b.render(
                Rect::new(col as u16 * 18 + 2, row as u16 * 8 + 1, 14, 6),
                &mut buf,
                Depth::True,
            );
        }
    }
    cells(&buf, (10, 20), [220; 3], NIGHT).save(out.join("pets-cells.png"));
}

fn acts(out: &std::path::Path) {
    // Every act, twelve moments each, a frame or a few apart.
    let cell = (10, 20);
    let (w, h) = Buddy::new(Pet::Hue, false, 1).size(Some(cell));
    let (w, h) = (w as usize * 10 + 6, h as usize * 20 + 10);
    let mut sheet = Image::new(16 * w, 16 * h, NIGHT);
    for (row, act) in Act::ALL.into_iter().enumerate() {
        let mut b = Buddy::new(Pet::Hue, false, 1);
        let mut term = Terminal::new(cell);
        b.set(act);
        for col in 0..16 {
            let i = hue(&mut b, &mut term, cell, NIGHT);
            sheet.paste(&i, col * w, row * h, 1);
            b.tick(Duration::from_millis(if act == Act::Idle {
                700
            } else {
                125
            }));
        }
    }
    sheet.save(out.join("hue-motion.png"));
    // The best moment of each, large, on dark and light.
    for (name, ground) in [("hue.png", NIGHT), ("hue-light.png", PAPER)] {
        let (w, h) = (30 * 8, 22 * 8 + 30);
        let mut sheet = Image::new(8 * w, 2 * h, ground);
        for (i, act) in Act::ALL.into_iter().enumerate() {
            let mut b = Buddy::new(Pet::Hue, true, 1);
            b.set(act);
            let cell = (30 * 8, 44);
            let mut term = Terminal::new(cell);
            sheet.paste(
                &hue(&mut b, &mut term, cell, ground),
                i % 8 * w,
                i / 8 * h + 15,
                1,
            );
        }
        sheet.save(out.join(name));
    }
    for (name, depth, ground) in [
        ("hue-cells.png", Depth::True, NIGHT),
        ("hue-cells-256.png", Depth::Indexed, NIGHT),
        ("hue-cells-mono.png", Depth::None, PAPER),
    ] {
        let mut buf = Buffer::empty(Rect::new(0, 0, 8 * 32, 2 * 12));
        for (i, act) in Act::ALL.into_iter().enumerate() {
            let mut b = Buddy::new(Pet::Hue, true, 1);
            b.set(act);
            let (w, h) = b.size(None);
            b.render(
                Rect::new(i as u16 % 8 * 32, i as u16 / 8 * 12, w, h),
                &mut buf,
                depth,
            );
        }
        cells(
            &buf,
            (7, 14),
            if ground == PAPER { [30; 3] } else { [220; 3] },
            ground,
        )
        .save(out.join(name));
    }
}

fn speed() {
    if cfg!(debug_assertions) {
        println!("this is a debug build; the times mean nothing");
    }
    for act in Act::ALL {
        let mut b = Buddy::new(Pet::Hue, false, 3);
        b.set(act);
        let (cell, mut term) = ((10, 20), Terminal::new((10, 20)));
        let (w, h) = b.size(Some(cell));
        let (mut t, mut frames, mut bytes, mut spent) = (0.0, 0, 0, Duration::ZERO);
        while let Some(d) = b.next_frame().filter(|_| t < 10.0) {
            let a = Instant::now();
            b.tick(d);
            let out = b.image(Rect::new(0, 0, w, h), cell);
            spent += a.elapsed();
            t += d.as_secs_f64();
            frames += 1;
            bytes += out.len();
            term.feed(&out);
        }
        println!(
            "{act:?}: {:.1} frames a second, {:.0} bytes and {:.0} us each",
            frames as f64 / t,
            bytes as f64 / frames as f64,
            spent.as_secs_f64() * 1e6 / frames as f64
        );
    }
}

fn videos(out: &std::path::Path) {
    // All acts side by side, eight seconds.
    let cell = (15, 30);
    let mut all: Vec<_> = Act::ALL
        .into_iter()
        .map(|a| {
            let mut b = Buddy::new(Pet::Hue, false, 1);
            b.set(a);
            (b, Terminal::new(cell))
        })
        .collect();
    let frames = (0..8 * 24).map(|_| {
        let mut sheet = Image::new(4 * 210, 4 * 150, NIGHT);
        for (i, (b, term)) in all.iter_mut().enumerate() {
            sheet.paste(
                &hue(b, term, cell, NIGHT),
                i % 4 * 210 + 30,
                i / 4 * 150 + 18,
                1,
            );
            b.tick(Duration::from_secs_f64(1.0 / 24.0));
        }
        sheet
    });
    video(&out.join("hue.mp4"), 24, frames);
    // A day at the office, in one place, so that the changes between acts can be seen.
    let mut b = Buddy::new(Pet::Hue, false, 1);
    let mut term = Terminal::new(cell);
    let script = [
        (Act::Wave, 3.4),
        (Act::Think, 3.0),
        (Act::Read, 4.0),
        (Act::Type, 4.0),
        (Act::Test, 3.0),
        (Act::Fail, 3.0),
        (Act::Type, 3.0),
        (Act::Run, 3.0),
        (Act::Pass, 4.6),
        (Act::Bug, 3.0),
        (Act::Rewind, 2.0),
        (Act::Ask, 4.0),
        (Act::Block, 4.5),
        (Act::Coffee, 5.0),
        (Act::Sleep, 5.0),
    ];
    let frames = script
        .into_iter()
        .flat_map(|(a, s)| (0..(s * 24.0) as usize).map(move |i| (i == 0).then_some(a)))
        .map(|set| {
            if let Some(a) = set {
                b.set(a);
            }
            let mut i = Image::new(330, 210, NIGHT);
            i.paste(&hue(&mut b, &mut term, cell, NIGHT), 75, 60, 1);
            b.tick(Duration::from_secs_f64(1.0 / 24.0));
            i
        });
    video(&out.join("hue-day.mp4"), 24, frames);
}

/// What a terminal would get, for `tests/kitty.py`, which feeds it to the real kitty.
fn bytes(out: &std::path::Path) {
    let cell = (10, 20);
    for name in ["direct", "shared", "tmux"] {
        rw_buddy::kitty::set(name == "shared", name == "tmux");
        let mut all = vec![];
        if name != "tmux" {
            let mut p = Panel::new("koi", true, false, None);
            for _ in 0..12 {
                p.arrange((160, 45), Some(cell), Depth::True, 5);
                p.update(true);
                all.extend(p.image());
                p.tick(Duration::from_secs_f64(1.0 / 15.0), true);
            }
        }
        let mut b = Buddy::new(Pet::Hue, false, 1);
        b.set(Act::Pass);
        let (bw, bh) = b.size(Some(cell));
        for _ in 0..40 {
            b.tick(Duration::from_millis(50));
            all.extend(b.image(Rect::new(140, 40, bw, bh), cell));
        }
        std::fs::write(out.join(format!("{name}.bin")), &all).unwrap();
        if name == "direct" {
            let mut term = Terminal::new(cell);
            term.feed(&all);
            println!("{} images, {} placed", term.images.len(), term.placed.len());
        }
    }
}
