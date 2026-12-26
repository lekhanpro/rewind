//! The home screen's picture through the real bytes and cells, without the interface around it.
//!
//! cargo run --release -p rw-buddy --example home -- shot FILE.png ID [light] [gallery] [direct|letters] [160x45] [10:20] [t=SECONDS] [poke]
//! cargo run --release -p rw-buddy --example home -- time [SECONDS]     what a second of pictures costs, for every theme

#[path = "../tests/common/mod.rs"]
mod common;

use common::{Image, Terminal, cells};
use ratatui::{buffer::Buffer, layout::Rect};
use rustix::time::{ClockId, clock_gettime};
use rw_buddy::{Depth, Panel, gallery, kitty};
use std::time::{Duration, Instant};

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let all: Vec<&str> = args.iter().map(|s| &**s).collect();
    match &all[..] {
        ["shot", file, id, how @ ..] => shot(file, id, how),
        ["time", rest @ ..] => time(rest.first().map_or(4.0, |s| s.parse().unwrap())),
        _ => println!("shot or time, see the top of the file"),
    }
}

fn pair(s: &str, by: char) -> Option<(u16, u16)> {
    let (a, b) = s.split_once(by)?;
    Some((a.parse().ok()?, b.parse().ok()?))
}

fn shot(file: &str, id: &str, how: &[&str]) {
    let has = |s: &str| how.contains(&s);
    let size = how.iter().find_map(|s| pair(s, 'x')).unwrap_or((160, 45));
    let cell = how.iter().find_map(|s| pair(s, ':')).unwrap_or((10, 20));
    let t: f64 = how
        .iter()
        .find_map(|s| s.strip_prefix("t="))
        .map_or(2.0, |s| s.parse().unwrap());
    let letters = has("letters");
    kitty::set(!has("direct"), false);
    let mut p = Panel::new(id, !has("light"), false, None);
    p.set_gallery(has("gallery"));
    let real = (!letters).then_some(cell);
    let mut term = Terminal::new(cell);
    let step = Duration::from_millis(100);
    for i in 0..(t * 10.0) as usize + 2 {
        p.arrange(size, real, Depth::True, 5);
        if has("poke") && i == (t * 10.0) as usize - 8 {
            p.press(size.0 * 3 / 4);
            p.release(size.0 * 3 / 4, size.1 / 4);
        }
        p.update(true);
        term.feed(&p.image());
        p.tick(step, true);
    }
    if letters {
        let mut buf = Buffer::empty(Rect::new(0, 0, size.0, size.1));
        p.render(buf.area, &mut buf);
        let at = p.arrange(size, None, Depth::True, 5);
        let [r, g, b] = p.look().field;
        let color = ratatui::style::Color::Rgb(r, g, b);
        buf.set_style(at, ratatui::style::Style::new().bg(color));
        for q in at.positions() {
            buf[q].set_symbol(" ");
        }
        return cells(&buf, (cell.0 as usize, cell.1 as usize), [220; 3], [0; 3]).save(file);
    }
    let mut i = Image::new(
        size.0 as usize * cell.0 as usize,
        size.1 as usize * cell.1 as usize,
        [255, 0, 255],
    );
    term.show(&mut i);
    i.save(file);
}

fn worked() -> f64 {
    let t = clock_gettime(ClockId::ProcessCPUTime);
    t.tv_sec as f64 + t.tv_nsec as f64 / 1e9
}

fn time(seconds: f64) {
    if cfg!(debug_assertions) {
        println!("this is a debug build; the times mean nothing");
    }
    for (size, cell) in [((160, 45), (10, 20)), ((192, 54), (10, 20))] {
        for how in ["shared", "direct", "characters"] {
            kitty::set(how == "shared", false);
            for e in gallery::entries() {
                let mut p = Panel::new(e.id, true, false, None);
                let mut term = Terminal::new(cell);
                let cell = (how != "characters").then_some(cell);
                let (mut frames, mut drawn, mut bytes, mut slow) = (0, 0, 0, 0.0f64);
                let mut begin = (worked(), Instant::now());
                let every = Duration::from_secs_f64(1.0 / 20.0);
                for i in 0.. {
                    if i == 32 {
                        // The name is written and the theme made.
                        (frames, drawn, bytes, slow) = (0, 0, 0, 0.0);
                        begin = (worked(), Instant::now());
                    }
                    if frames as f64 >= seconds * 20.0 {
                        break;
                    }
                    let a = worked();
                    p.arrange(size, cell, Depth::True, 5);
                    p.update(true);
                    drawn += (p.ready() || p.fresh()) as usize;
                    let out = p.image();
                    slow = slow.max(worked() - a);
                    bytes += out.len();
                    frames += 1;
                    // Reading it is the terminal's work; here it only makes room again.
                    let c = worked();
                    if cell.is_some() && how == "shared" {
                        term.feed(&out);
                    }
                    begin.0 += worked() - c;
                    p.tick(every, true);
                }
                let spent = worked() - begin.0;
                println!(
                    "{}x{} {how:10} {:10} {:5.1} ms a frame, slowest {:5.1}, {:4.1} frames a second, {:4.1} % of a core, {:4} KB a frame",
                    size.0,
                    size.1,
                    e.id,
                    spent * 1000.0 / drawn as f64,
                    slow * 1000.0,
                    drawn as f64 / (frames as f64 / 20.0),
                    spent * 2000.0 / frames as f64,
                    bytes / drawn / 1024,
                );
            }
        }
    }
}
