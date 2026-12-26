mod common;

use common::{Image, Terminal};
use ratatui::{buffer::Buffer, layout::Rect, style::Color};
use rw_buddy::{Act, Buddy, Depth, Panel, Pet, gallery};
use std::time::Duration;

const CELL: (u16, u16) = (10, 20);

fn ms(n: u64) -> Duration {
    Duration::from_millis(n)
}

fn spot(size: (u16, u16)) -> Rect {
    Rect::new(4, 2, size.0, size.1)
}

/// The colours of Hue's pixels, black where there is nothing.
fn pixels(b: &Buddy) -> Vec<[u8; 3]> {
    b.dots()
        .1
        .into_iter()
        .map(Option::unwrap_or_default)
        .collect()
}

#[test]
fn without_graphics_hue_is_small_and_whole() {
    let mut b = Buddy::new(Pet::Hue, true, 0);
    let (w, h) = b.size(None);
    assert!(w <= 14 && h <= 6, "{w}x{h}");
    // In its trick it has other colours.
    for act in Act::ALL.into_iter().filter(|a| *a != Act::Trick) {
        b.set(act);
        let mut buf = Buffer::empty(Rect::new(0, 0, w + 4, h + 2));
        b.render(Rect::new(2, 1, w, h), &mut buf, Depth::True);
        let cells = |ink: Color| {
            buf.content()
                .iter()
                .filter(|c| c.fg == ink || c.bg == ink)
                .count()
        };
        assert!(
            cells(Color::Rgb(0x5e, 0xcf, 0xa0)) >= 10,
            "{act:?} has its body"
        );
        // It keeps inside its place, so nothing of it is left behind when it goes.
        assert!(buf.content().iter().enumerate().all(|(i, c)| {
            let (x, y) = (i as u16 % (w + 4), i as u16 / (w + 4));
            c.symbol() == " " || (2..2 + w).contains(&x) && (1..1 + h).contains(&y)
        }));
    }
}

#[test]
fn hue_is_the_design() {
    let colours = "b5ecfa0 d3fa67d l8fe6c0 k17241f rff7f7a yffd166 wffffff g4a5166 G2f3546 s8fd0ff pb9a5f0 oc98d4f 1b9c0cc 2c9f0ff 3c9ced9 4ffe29a";
    let colour = |c: char| {
        let Some(hex) = colours.split(' ').find(|s| s.starts_with(c)) else {
            return [0; 3];
        };
        let n = u32::from_str_radix(&hex[1..], 16).unwrap();
        [(n >> 16) as u8, (n >> 8) as u8, n as u8]
    };
    let lines: Vec<&str> = include_str!("design.txt").lines().collect();
    let mut worst = vec![];
    for (i, page) in lines.chunks(23).enumerate() {
        let act = Act::ALL[i / 3];
        assert_eq!(format!("{act:?}").to_lowercase(), page[0]);
        let want: Vec<_> = page[1..]
            .iter()
            .flat_map(|l| l.chars().map(colour))
            .collect();
        let mut best = usize::MAX;
        for seed in 0..3 {
            let mut b = Buddy::new(Pet::Hue, false, seed);
            b.set(act);
            for _ in 0..30 * 24 {
                best = best.min(pixels(&b).iter().zip(&want).filter(|(a, b)| a != b).count());
                b.tick(Duration::from_secs_f64(1.0 / 24.0));
            }
        }
        worst.push((act, best));
    }
    // Of three moments of each act, one is there to the pixel, and none is far: the motion between them is richer. Only what flies freely,
    // the stride and the drooping tail are never quite the same.
    for of_act in worst.chunks(3) {
        let act = of_act[0].0;
        let near = match act {
            Act::Run | Act::Pass => 16,
            Act::Fail => 9,
            Act::Walk | Act::Rewind => 6,
            _ => 2,
        };
        assert!(
            of_act.iter().any(|w| w.1 <= near) && of_act.iter().all(|w| w.1 <= 50),
            "not the design: {of_act:?}"
        );
    }
}

#[test]
fn both_ways_show_the_same_hue() {
    for act in Act::ALL {
        let mut b = Buddy::new(Pet::Hue, false, 5);
        b.set(act);
        b.tick(ms(700));
        let mut term = Terminal::new(CELL);
        let size = b.size(Some(CELL));
        assert!(size.0 <= 10 && size.1 == 4, "{size:?}");
        term.feed(&b.image(spot(size), CELL));
        assert_eq!(term.placed.len(), 1);
        let image = term.images.values().next().unwrap();
        let k = image.w / 30;
        assert_eq!((image.w, image.h), (30 * k, 22 * k));
        // Every pixel is a square of whole screen pixels.
        for (n, want) in pixels(&b).into_iter().enumerate() {
            for (dx, dy) in [(0, 0), (k - 1, k - 1)] {
                assert_eq!(image.get(n % 30 * k + dx, n / 30 * k + dy), want, "{act:?}");
            }
        }
        // It stands on the last row of its cells.
        let p = term.placed.values().next().unwrap();
        assert_eq!(
            (p.x + image.w, p.y + image.h),
            ((4 + size.0 as usize) * 10, (2 + size.1 as usize) * 20)
        );
    }
}

#[test]
fn hue_is_sent_once_and_leaves_nothing() {
    let mut b = Buddy::new(Pet::Hue, false, 1);
    b.set(Act::Walk);
    let area = spot(b.size(Some(CELL)));
    let mut term = Terminal::new(CELL);
    let (mut most, mut second) = (0, vec![]);
    for i in 0..400 {
        let bytes = b.image(area, CELL);
        term.feed(&bytes);
        assert!(
            b.image(area, CELL).is_empty(),
            "nothing changed, so nothing is sent"
        );
        assert_eq!(term.placed.len(), 1);
        most = most.max(bytes.len());
        if i > 300 {
            second.push(bytes.len());
        }
        b.tick(b.next_frame().unwrap());
    }
    assert!(most < 1200, "{most}");
    let few = second.iter().filter(|&&n| n < 170).count();
    assert!(
        few * 10 > second.len() * 9,
        "pictures are sent again: {second:?}"
    );
    // Moved: one placement, no pixels.
    let other = Rect { x: 9, ..area };
    let bytes = b.image(other, CELL);
    assert!(bytes.len() < 1200);
    term.feed(&bytes);
    assert_eq!(term.placed.len(), 1);
    // No room: gone, but not broken.
    term.feed(&b.image(Rect::new(0, 0, 3, 1), CELL));
    assert!(term.placed.is_empty());
    term.feed(&b.image(area, CELL));
    // Another font size.
    term.cell = (16, 34);
    let size = b.size(Some((16, 34)));
    term.feed(&b.image(spot(size), (16, 34)));
    assert_eq!(term.placed.len(), 1);
    term.feed(&b.clear());
    assert!(term.images.is_empty() && term.placed.is_empty());
    assert!(b.clear().is_empty());
}

#[test]
fn hue_lives_and_sleeps() {
    let mut b = Buddy::new(Pet::Hue, false, 2);
    // Idle draws little: about two frames a second, treats included.
    let (mut t, mut frames) = (0.0, 0);
    while let Some(d) = b.next_frame() {
        assert!(d >= ms(1) && d <= Duration::from_secs(10));
        b.tick(d);
        t += d.as_secs_f64();
        frames += 1;
        assert!(t < 140.0, "it never sleeps");
    }
    assert!(t > 120.0 && frames < 600, "{frames} frames in {t} s");
    assert_eq!(b.next_frame(), None);
    b.set(Act::Idle);
    assert!(b.next_frame().is_some(), "it does not wake up");
    // A moment is not cut short by idling, and ends by itself.
    b.set(Act::Pass);
    b.tick(ms(300));
    let jump = pixels(&b);
    b.set(Act::Idle);
    assert!(pixels(&b) == jump);
    b.tick(ms(4000));
    b.set(Act::Pass);
    b.tick(ms(300));
    assert!(pixels(&b) == jump, "it can pass twice");
    b.set(Act::Think);
    let start = pixels(&b);
    b.tick(ms(500));
    b.set(Act::Think);
    assert!(pixels(&b) != start, "setting the same act starts it again");
}

#[test]
fn reduced_motion_is_still() {
    let mut b = Buddy::new(Pet::Hue, true, 1);
    for act in Act::ALL {
        b.set(act);
        assert_eq!(b.next_frame(), None);
        let before = pixels(&b);
        b.tick(Duration::from_secs(3));
        assert!(pixels(&b) == before);
    }
    let mut p = Panel::new("koi", true, true, None);
    assert!(!frame(&mut p, SIZE, Some(CELL)).is_empty());
    assert!(p.next_frame(true).is_none());
    p.tick(Duration::from_secs(1), true);
    assert!(frame(&mut p, SIZE, Some(CELL)).is_empty());
    // It may still be turned by hand.
    p.wheel(true);
    p.tick(ms(100), true);
    assert!(!frame(&mut p, SIZE, Some(CELL)).is_empty());
}

const SIZE: (u16, u16) = (120, 34);

/// What the interface does for every frame. Without a bell the panel finishes it at once.
fn frame(p: &mut Panel, size: (u16, u16), cell: Option<(u16, u16)>) -> Vec<u8> {
    p.arrange(size, cell, Depth::True, 5);
    p.update(true);
    p.image()
}

fn shown(term: &Terminal, size: (u16, u16), cell: (u16, u16)) -> Image {
    let mut i = Image::new(
        size.0 as usize * cell.0 as usize,
        size.1 as usize * cell.1 as usize,
        NOTHING,
    );
    term.show(&mut i);
    i
}

/// A colour that no theme has.
const NOTHING: [u8; 3] = [1, 254, 3];

#[test]
fn only_changes_are_sent_and_the_picture_is_whole() {
    for (id, dark, gallery) in [
        ("koi", true, false),
        ("wave", false, true),
        ("crane", true, false),
    ] {
        let mut p = Panel::new(id, dark, false, None);
        p.set_gallery(gallery);
        let mut term = Terminal::new(CELL);
        term.feed(&frame(&mut p, SIZE, Some(CELL)));
        let tiles = term.placed.len();
        for _ in 0..25 {
            p.tick(p.next_frame(true).unwrap(), true);
            term.feed(&frame(&mut p, SIZE, Some(CELL)));
            assert_eq!((term.placed.len(), term.images.len()), (tiles, tiles));
        }
        assert!(
            frame(&mut p, SIZE, Some(CELL)).is_empty(),
            "nothing changed, so nothing is sent"
        );
        // The changes on top of each other give what a new terminal would get, and that fills the window.
        let patched = shown(&term, SIZE, CELL);
        term.feed(&p.clear());
        assert!(term.images.is_empty() && term.placed.is_empty());
        let mut new = Terminal::new(CELL);
        new.feed(&frame(&mut p, SIZE, Some(CELL)));
        let whole = shown(&new, SIZE, CELL);
        assert!(patched.rgba == whole.rgba, "{id}");
        assert!(
            (0..whole.w * whole.h).all(|i| whole.get(i % whole.w, i / whole.w) != NOTHING),
            "{id}"
        );
    }
}

#[test]
fn a_still_part_is_not_sent_again() {
    let mut p = Panel::new("crane", true, false, None);
    frame(&mut p, SIZE, Some(CELL));
    let mut all = 0;
    let mut sent = 0;
    for _ in 0..60 {
        p.tick(ms(70), true);
        let bytes = frame(&mut p, SIZE, Some(CELL));
        sent += String::from_utf8(bytes).unwrap().matches("a=T").count();
        all += 6 * 4;
    }
    assert!(
        sent < all * 3 / 4,
        "{sent} of {all}: most of the sky is black"
    );
}

#[test]
fn every_window_has_room_for_everything() {
    for size in [
        (40, 10),
        (62, 12),
        (80, 24),
        (100, 30),
        (120, 34),
        (160, 45),
        (240, 70),
        (400, 50),
        (100, 100),
    ] {
        for cell in [
            None,
            Some((7, 14)),
            Some((9, 18)),
            Some(CELL),
            Some((16, 34)),
        ] {
            for gallery in [false, true] {
                for prompt in [3, 5, 9] {
                    let mut p = Panel::new("koi", true, true, None);
                    p.set_gallery(gallery);
                    let at = p.arrange(size, cell, Depth::True, prompt);
                    assert!(
                        at.right() <= size.0 && at.bottom() < size.1,
                        "{at} in {size:?}"
                    );
                    assert!(at.width >= 36 && at.height == prompt);
                    assert_eq!(
                        at.x,
                        size.0 - at.right(),
                        "{at} is not in the middle of {size:?}"
                    );
                }
            }
        }
    }
}

#[test]
fn every_theme_draws_at_any_size() {
    for e in gallery::entries() {
        for (size, cell) in [((40, 10), (7, 14)), ((97, 31), (9, 19)), ((80, 24), CELL)] {
            for (dark, letters) in [(true, false), (false, true), (true, true)] {
                let mut p = Panel::new(e.id, dark, false, None);
                let mut term = Terminal::new(cell);
                for i in 0..6 {
                    if i == 2 {
                        p.set_gallery(true);
                    }
                    let bytes = frame(&mut p, size, (!letters).then_some(cell));
                    if letters {
                        assert!(bytes.is_empty());
                        let mut buf = Buffer::empty(Rect::new(0, 0, size.0, size.1));
                        p.render(buf.area, &mut buf);
                        assert!(
                            buf.content
                                .iter()
                                .all(|c| matches!(c.bg, ratatui::style::Color::Rgb(..)))
                        );
                    } else {
                        term.feed(&bytes);
                    }
                    p.tick(ms(200), true);
                }
                assert!(p.visible());
            }
        }
    }
}

#[test]
fn letters_stay_inside_and_have_the_colours_there_are() {
    let mut p = Panel::new("starry", true, true, None);
    p.arrange((60, 20), None, Depth::Indexed, 5);
    p.update(true);
    let mut buf = Buffer::empty(Rect::new(0, 0, 80, 24));
    p.render(Rect::new(5, 5, 20, 10), &mut buf);
    for q in buf.area.positions() {
        let inside = Rect::new(5, 5, 20, 10).contains(q);
        assert_eq!(
            matches!(buf[q].bg, ratatui::style::Color::Indexed(_)),
            inside
        );
    }
}

#[test]
fn a_slow_terminal_gets_fewer_frames_then_a_still() {
    let mut p = Panel::new("fuji", true, false, None);
    let mut asked = vec![];
    frame(&mut p, (80, 24), Some(CELL));
    while let Some(d) = p.next_frame(true) {
        asked.push(d);
        p.tick(d + ms(700), true);
        frame(&mut p, (80, 24), Some(CELL));
        assert!(asked.len() < 200);
    }
    assert!(asked.last().unwrap() > &ms(120), "{asked:?}");
}

#[test]
fn it_rests_when_nobody_looks() {
    let mut p = Panel::new("koi", true, false, None);
    (0..3).for_each(|_| p.tick(ms(200), true));
    frame(&mut p, SIZE, Some(CELL));
    assert!(p.next_frame(true).is_some());
    assert_eq!(p.next_frame(false), None);
    p.tick(Duration::from_secs(500), false);
    p.update(false);
    assert!(p.image().is_empty());
    // And goes on where it was, without a jump.
    p.tick(ms(170), true);
    assert!(!frame(&mut p, SIZE, Some(CELL)).is_empty());
}

#[test]
fn the_mouse_reaches_the_picture() {
    let still = |f: &dyn Fn(&mut Panel)| {
        let mut p = Panel::new("koi", true, false, None);
        let mut term = Terminal::new(CELL);
        term.feed(&frame(&mut p, SIZE, Some(CELL)));
        p.tick(ms(1000), true);
        term.feed(&frame(&mut p, SIZE, Some(CELL)));
        f(&mut p);
        for _ in 0..4 {
            p.tick(ms(100), true);
            term.feed(&frame(&mut p, SIZE, Some(CELL)));
        }
        shown(&term, SIZE, CELL).rgba
    };
    let nothing = still(&|_| {});
    assert!(nothing == still(&|_| {}), "the same time, the same picture");
    let click = still(&|p| {
        p.press(90);
        p.release(90, 8);
    });
    assert!(click != nothing);
    let drag = still(&|p| {
        p.press(90);
        (60..90).rev().for_each(|x| p.point(x, 8));
        p.release(60, 8);
    });
    assert!(drag != nothing && drag != click);
    let wheel = still(&|p| p.wheel(true));
    assert!(wheel != nothing);
}

/// Text stands on the glass, whatever swims behind it.
#[test]
fn text_on_the_glass_can_be_read() {
    fn light(c: [f32; 3]) -> f32 {
        let l = c.map(|v| {
            if v / 255.0 <= 0.04045 {
                v / 255.0 / 12.92
            } else {
                ((v / 255.0 + 0.055) / 1.055).powf(2.4)
            }
        });
        0.2126 * l[0] + 0.7152 * l[1] + 0.0722 * l[2]
    }
    let ratio = |a: f32, b: f32| (a.max(b) + 0.05) / (a.min(b) + 0.05);
    for e in gallery::entries() {
        for dark in [true, false] {
            let mut p = Panel::new(e.id, dark, false, None);
            let mut term = Terminal::new(CELL);
            let text = light(p.look().text.map(f32::from));
            let mut worst = f32::MAX;
            for _ in 0..5 {
                term.feed(&frame(&mut p, SIZE, Some(CELL)));
                p.tick(ms(1000), true);
                p.wheel(false);
                let i = shown(&term, SIZE, CELL);
                let at = p.arrange(SIZE, Some(CELL), Depth::True, 5);
                // The two lines of text, cell by cell.
                for y in [at.y + 1, at.y + 3] {
                    for x in at.x + 4..at.right() - 4 {
                        let mut sum = [0.0; 3];
                        for n in 0..200 {
                            let c = i.get(x as usize * 10 + n % 10, y as usize * 20 + n / 10);
                            (0..3).for_each(|k| sum[k] += c[k] as f32 / 200.0);
                        }
                        worst = worst.min(ratio(text, light(sum)));
                    }
                }
            }
            println!(
                "{} {} {worst:.1}",
                e.id,
                if dark { "dark" } else { "light" }
            );
            assert!(worst > 4.5, "{} {dark}: {worst}", e.id);
        }
    }
}

/// A second of pictures is drawn well within that second, however busy the machine. `examples/home.rs time` tells what it costs.
#[test]
fn a_frame_is_cheap() {
    let size = (160, 45);
    let mut p = Panel::new("koi", true, false, None);
    // The fastest of a few rounds: other tests run at the same time.
    let round = |p: &mut Panel| {
        let start = std::time::Instant::now();
        for _ in 0..15 {
            p.tick(ms(170), true);
            assert!(!frame(p, size, Some(CELL)).is_empty());
        }
        start.elapsed()
    };
    let best = (0..8).map(|_| round(&mut p)).min().unwrap();
    println!("a second of pictures at 1600x900 takes {best:?}");
    assert!(cfg!(debug_assertions) || best < ms(700), "{best:?}");
}

#[test]
fn everybody_is_somebody() {
    use std::collections::HashSet;
    for act in [Act::Idle, Act::Type, Act::Sleep] {
        let looks: HashSet<_> = Pet::ALL
            .into_iter()
            .map(|who| {
                let mut b = Buddy::new(who, true, 0);
                b.set(act);
                // The shape alone, whatever the colours.
                b.dots().1.iter().map(Option::is_some).collect::<Vec<_>>()
            })
            .collect();
        assert_eq!(looks.len(), Pet::ALL.len(), "{act:?}");
    }
    for who in Pet::ALL {
        assert_eq!(Pet::find(who.id()), Some(who));
        assert_eq!(Pet::find(&who.animal().to_uppercase()), Some(who));
        // Left alone, each comes to rest, and then costs nothing.
        let mut b = Buddy::new(who, false, 1);
        let mut left = 200_000;
        while let Some(d) = b.next_frame() {
            b.tick(d);
            left -= 1;
            assert!(left > 0, "{who:?} never rests");
        }
    }
    assert_eq!(Pet::find("dragon"), None);
}

#[test]
fn a_new_companion_takes_the_place_of_the_old_one() {
    let mut b = Buddy::new(Pet::Hue, true, 0);
    let mut term = Terminal::new(CELL);
    let at = spot(b.size(Some(CELL)));
    term.feed(&b.image(at, CELL));
    b.become_pet(Pet::Boo);
    term.feed(&b.image(at, CELL));
    let mut now = Image::new(400, 200, [0; 3]);
    term.show(&mut now);
    let mut fresh = Buddy::new(Pet::Boo, true, 0);
    let mut other = Terminal::new(CELL);
    other.feed(&fresh.image(at, CELL));
    let mut want = Image::new(400, 200, [0; 3]);
    other.show(&mut want);
    for y in 0..200 {
        for x in 0..400 {
            assert_eq!(now.get(x, y), want.get(x, y));
        }
    }
}

#[test]
fn the_slider_shows_the_one_in_the_middle_large() {
    use rw_buddy::Parade;
    let mut p = Parade::new(Pet::Hue, false, false);
    let mut term = Terminal::new(CELL);
    let area = Rect::new(0, 0, 100, 24);
    let look = |p: &mut Parade, term: &mut Terminal| {
        term.feed(&p.image(area, CELL, [16; 3]));
        let mut i = Image::new(1000, 480, [16; 3]);
        term.show(&mut i);
        i
    };
    let some = |i: &Image, x: std::ops::Range<usize>| {
        x.flat_map(|x| (0..480).map(move |y| (x, y)))
            .filter(|&(x, y)| i.get(x, y) != [16; 3])
            .count()
    };
    let first = look(&mut p, &mut term);
    let (left, middle) = (some(&first, 0..250), some(&first, 300..700));
    assert!(
        middle > 30_000 && left > 2_000 && left < middle / 2,
        "{left} {middle}"
    );
    // In a large window it stays a companion, with its neighbours whole beside it.
    assert_eq!(Parade::rows((200, 50), Some(CELL)), 19);
    assert_eq!(Parade::rows((60, 50), Some(CELL)), 11);
    assert_eq!(Parade::rows((200, 50), None), 11);
    // Nothing is sent again while nothing changes.
    assert!(p.image(area, CELL, [16; 3]).is_empty());
    p.go(1, false);
    assert_eq!(p.who(), Pet::Mochi);
    let mut frames = 0;
    while p.next_frame().is_some_and(|d| d <= ms(25)) && frames < 200 {
        p.tick(ms(25));
        look(&mut p, &mut term);
        frames += 1;
    }
    assert!((8..80).contains(&frames), "{frames}");
    // It is there for as long as somebody may look, and then it rests.
    let mut left = 40_000;
    while let Some(d) = p.next_frame() {
        p.tick(d);
        left -= 1;
        assert!(left > 0);
    }
    term.feed(&p.clear());
    let mut i = Image::new(1000, 480, [16; 3]);
    term.show(&mut i);
    assert_eq!(some(&i, 0..1000), 0);
}
