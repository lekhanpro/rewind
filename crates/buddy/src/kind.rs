//! Who keeps the user company. Hue came first. The others stand on the same feet, move the same way and hold the same things, but have a
//! shape, colours and a face of their own.

use crate::pet::*;

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Default)]
pub enum Pet {
    #[default]
    Hue,
    Mochi,
    Biscuit,
    Pip,
    Tako,
    Axo,
    Boo,
}

impl Pet {
    pub const ALL: [Pet; 7] = [
        Pet::Hue,
        Pet::Mochi,
        Pet::Biscuit,
        Pet::Pip,
        Pet::Tako,
        Pet::Axo,
        Pet::Boo,
    ];

    pub fn name(self) -> &'static str {
        match self {
            Pet::Hue => "Hue",
            Pet::Mochi => "Mochi",
            Pet::Biscuit => "Biscuit",
            Pet::Pip => "Pip",
            Pet::Tako => "Tako",
            Pet::Axo => "Axo",
            Pet::Boo => "Boo",
        }
    }

    pub fn id(self) -> &'static str {
        match self {
            Pet::Hue => "hue",
            Pet::Mochi => "mochi",
            Pet::Biscuit => "biscuit",
            Pet::Pip => "pip",
            Pet::Tako => "tako",
            Pet::Axo => "axo",
            Pet::Boo => "boo",
        }
    }

    pub fn animal(self) -> &'static str {
        match self {
            Pet::Hue => "chameleon",
            Pet::Mochi => "cat",
            Pet::Biscuit => "dog",
            Pet::Pip => "penguin",
            Pet::Tako => "octopus",
            Pet::Axo => "axolotl",
            Pet::Boo => "ghost",
        }
    }

    /// By its name or by what it is, in any case.
    pub fn find(word: &str) -> Option<Pet> {
        let word = word.trim().to_lowercase();
        Pet::ALL
            .into_iter()
            .find(|p| p.id() == word || p.animal() == word)
    }

    /// Body, its shaded side, its lit side, and one more colour that only this one has.
    pub(crate) fn coat(self, light: bool) -> [[u8; 3]; 4] {
        match (self, light) {
            (Pet::Hue, _) => [HUE[0], HUE[1], HUE[2], [0xff, 0x7f, 0x7a]],
            (Pet::Mochi, _) => [
                [0xf4, 0xb1, 0x66],
                [0xc6, 0x7c, 0x3a],
                [0xff, 0xdc, 0xab],
                [0xff, 0x8f, 0x9c],
            ],
            (Pet::Biscuit, false) => [
                [0xf0, 0xe2, 0xcb],
                [0xc9, 0xb3, 0x93],
                [0xff, 0xf6, 0xe6],
                [0xa8, 0x6b, 0x42],
            ],
            (Pet::Biscuit, true) => [
                [0xe3, 0xcf, 0xb0],
                [0xb8, 0x9d, 0x78],
                [0xf0, 0xe2, 0xcb],
                [0x9c, 0x60, 0x39],
            ],
            (Pet::Pip, _) => [
                [0x55, 0x78, 0xb8],
                [0x3b, 0x57, 0x8c],
                [0x7d, 0x9f, 0xda],
                [0xf6, 0xf3, 0xea],
            ],
            (Pet::Tako, _) => [
                [0xee, 0x6c, 0x86],
                [0xba, 0x45, 0x66],
                [0xff, 0xa4, 0xb2],
                [0xff, 0xc9, 0xd0],
            ],
            (Pet::Axo, _) => [
                [0xff, 0xb7, 0xcb],
                [0xe0, 0x86, 0xa6],
                [0xff, 0xdb, 0xe6],
                [0xd9, 0x4f, 0x7d],
            ],
            (Pet::Boo, false) => [
                [0xe4, 0xe0, 0xfb],
                [0xae, 0xa5, 0xe2],
                [0xff, 0xff, 0xff],
                [0xf7, 0xa8, 0xcb],
            ],
            (Pet::Boo, true) => [
                [0xc3, 0xba, 0xf0],
                [0x91, 0x86, 0xd6],
                [0xdc, 0xd6, 0xfa],
                [0xee, 0x8a, 0xb6],
            ],
        }
    }

    /// Everything behind the body, and what it stands on.
    pub(crate) fn behind(self, p: &mut Pixels, q: &Pose) {
        let (x, under, c) = (q.x, q.y + q.h, q.crest);
        // A swing from side to side, out of the eight places a tail can be in.
        let sway = [0, 1, 1, 0, -1, -1, 0, 0][q.tail % 8];
        match self {
            Pet::Hue => {
                tail(p, q);
                legs(p, q, DARK, DARK);
            }
            Pet::Mochi => {
                // Held high, ringed, with a bright tip.
                for (i, (a, b)) in [(-1, 2), (-2, 2), (-3, 3), (-4, 4), (-4, 5), (-4, 6)]
                    .into_iter()
                    .enumerate()
                {
                    let lean = if i > 2 { sway } else { 0 };
                    let ring = if i % 2 == 1 { DARK } else { BODY };
                    p.rect(x + a + lean, under - b, 2, 1, ring);
                }
                p.rect(x - 4 + 2 * sway, under - 8, 2, 2, LIGHT);
                legs(p, q, DARK, LIGHT);
            }
            Pet::Biscuit => {
                // Short and busy.
                for (i, (a, b)) in [(-1, 2), (-2, 2), (-3, 3), (-4, 4)].into_iter().enumerate() {
                    let lean = if i > 0 { sway } else { 0 };
                    p.rect(
                        x + a + lean,
                        under - b,
                        2,
                        1,
                        if i == 3 { MARK } else { BODY },
                    );
                }
                legs(p, q, DARK, LIGHT);
            }
            Pet::Pip => {
                p.rect(x - 1, under - 2 - sway.max(0), 2, 2, DARK);
                feet(p, q);
            }
            Pet::Tako => tentacles(p, q, sway),
            Pet::Axo => {
                // A broad fin, and three feathers at each side of the head.
                p.rect(x - 3, under - 3 + sway, 3, 2, BODY);
                p.rect(x - 5, under - 4 + sway, 3, 3, DARK);
                p.rect(x - 4, under - 3 + sway, 2, 1, BODY);
                let y = q.y;
                for (side, edge) in [(-1, x), (1, x + 14)] {
                    p.px(edge, y - 1, MARK);
                    p.px(edge + side, y - 2 - c, MARK);
                    p.px(edge + 2 * side, y - 3 - c, MARK);
                    p.px(edge + side, y, MARK);
                    p.px(edge + 2 * side, y - c.max(0), MARK);
                    p.px(edge + 3 * side, y - 1 - c, MARK);
                    p.px(edge + side, y + 2, MARK);
                    p.px(edge + 2 * side, y + 2, MARK);
                    p.px(edge + 3 * side, y + 2 - c, MARK);
                }
                legs(p, q, DARK, DARK);
            }
            Pet::Boo => {
                // No feet: a hem that swings.
                let up = i32::from(q.legs == Legs::Tucked);
                for i in 0..15 {
                    let deep = [2, 2, 1, 0, 1][(i + sway).rem_euclid(5) as usize];
                    let to = (under + deep - up).min(FLOOR - 1);
                    for y in under..to {
                        p.px(x + i, y, if y + 1 == to { DARK } else { BODY });
                    }
                }
            }
        }
    }

    /// The trunk, with whatever is on top of it.
    pub(crate) fn trunk(self, p: &mut Pixels, q: &Pose) {
        let (x, y, h, c) = (q.x, q.y, q.h, q.crest);
        let under = y + h;
        match self {
            Pet::Hue => {
                block(p, q);
                p.rect(x + 4, y - 1 - c, 2, 1 + c, DARK);
                p.rect(x + 7, y - 2 - c, 2, 2 + c, DARK);
                p.rect(x + 10, y - 1 - c, 2, 1 + c, DARK);
            }
            Pet::Mochi => {
                block(p, q);
                for (ex, tip) in [(x + 1, x + 1), (x + 10, x + 12)] {
                    p.rect(ex, y - 1, 4, 2, BODY);
                    p.rect(ex + i32::from(tip != ex), y - 2, 3, 1, BODY);
                    p.rect(tip, y - 3 - c.max(0), 2, 1 + c.max(0), DARK);
                    p.rect(ex + 1, y - 1, 2, 1, MARK);
                }
                // The stripes of a tabby.
                for sx in [5, 7, 9] {
                    p.rect(x + sx, y, 1, if sx == 7 { 2 } else { 1 }, DARK);
                }
                p.rect(x, y + 3, 1, 1, DARK);
                p.rect(x + 14, y + 3, 1, 1, DARK);
            }
            Pet::Biscuit => {
                block(p, q);
                p.rect(x + 9, y + 1, 5, 4, MARK);
                // The ears hang, and fly when it jumps.
                let lift = c;
                for ex in [x - 1, x + 13] {
                    p.rect(ex, y - lift.max(0), 3, 5 - lift.abs(), MARK);
                }
                p.rect(x + 1, under - 1, 13, 1, RED);
                p.px(x + 7, under - 1, YELLOW);
            }
            Pet::Pip => {
                p.rect(x + 3, y - 1, 9, 1, LIGHT);
                block(p, q);
                p.rect(x + 1, y, 13, 1, BODY);
                p.rect(x + 7, y - 3 - c, 1, 2 + c, DARK);
                p.rect(x + 8, y - 2 - c, 1, 1 + c, DARK);
                // Two round cheeks and a belly in one.
                p.rect(x + 2, y + 2, 5, 3, MARK);
                p.rect(x + 8, y + 2, 5, 3, MARK);
                p.rect(x + 3, y + 1, 3, 1, MARK);
                p.rect(x + 9, y + 1, 3, 1, MARK);
                p.rect(x + 2, y + 5, 11, h - 5, MARK);
            }
            Pet::Tako | Pet::Boo => {
                block(p, q);
                p.rect(x + 1, y, 13, 1, BODY);
                p.rect(x + 2, y - 1, 11, 1, BODY);
                p.rect(x + 4, y - 2, 7, 1, LIGHT);
                p.px(x + 3, y - 1, LIGHT);
                p.px(x + 2, y, LIGHT);
                if self == Pet::Tako {
                    p.rect(x + 9, y - 1, 2, 1, MARK);
                    p.px(x + 12, y, MARK);
                } else {
                    // The hem goes on below.
                    p.rect(x, under - 1, 15, 1, BODY);
                }
            }
            Pet::Axo => {
                block(p, q);
                p.rect(x + 3, y - 1, 9, 1, LIGHT);
                p.rect(x + 1, y, 13, 1, BODY);
            }
        }
    }

    /// What is in the face beside the eyes.
    pub(crate) fn face(self, p: &mut Pixels, q: &Pose) {
        let (x, y) = (q.x + q.look, q.y - q.up);
        let glad = q.eyes == Eyes::Happy;
        match self {
            Pet::Hue => {}
            Pet::Mochi => {
                p.rect(x + 5, y + 5, 5, 2, LIGHT);
                p.rect(x + 7, y + 4, 1, 1, MARK);
                p.px(x + 6, y + 5, INK);
                p.px(x + 8, y + 5, INK);
                if glad {
                    p.px(x + 7, y + 6, MARK);
                }
            }
            Pet::Biscuit => {
                p.rect(x + 5, y + 4, 5, 3, LIGHT);
                p.rect(x + 6, y + 4, 3, 1, INK);
                p.px(x + 7, y + 5, INK);
                if glad {
                    p.rect(x + 7, y + 6, 2, 1, RED);
                }
            }
            Pet::Pip => {
                p.rect(x + 6, y + 4, 3, 1, YELLOW);
                p.rect(x + 6, y + 5, 3, 1, if glad { RED } else { WOOD });
            }
            Pet::Tako => {
                p.rect(x + 6, y + 5, 3, 2, DARK);
                p.px(x + 7, y + 5, INK);
                p.rect(q.x + 1, y + 5, 2, 1, LIGHT);
                p.rect(q.x + 12, y + 5, 2, 1, LIGHT);
            }
            Pet::Axo => {
                p.px(x + 6, y + 5, INK);
                p.px(x + 7, y + 6, INK);
                p.px(x + 8, y + 5, INK);
                if glad {
                    p.px(x + 7, y + 5, MARK);
                }
                p.rect(q.x + 1, y + 5, 2, 1, DARK);
                p.rect(q.x + 12, y + 5, 2, 1, DARK);
            }
            Pet::Boo => {
                p.rect(q.x + 1, y + 5, 2, 1, MARK);
                p.rect(q.x + 12, y + 5, 2, 1, MARK);
                p.rect(x + 7, y + 5, 1, if glad { 2 } else { 1 }, INK);
            }
        }
    }
}

/// Square, with two clipped corners, one light row and one dark one.
fn block(p: &mut Pixels, q: &Pose) {
    let (x, y, h) = (q.x, q.y, q.h);
    p.rect(x + 1, y, 13, 1, LIGHT);
    p.rect(x, y + 1, 15, h - 2, BODY);
    p.rect(x, y + h - 1, 15, 1, DARK);
}

/// Flat orange feet that waddle.
fn feet(p: &mut Pixels, q: &Pose) {
    let under = q.y + q.h;
    for (i, fx) in [2, 9].into_iter().enumerate() {
        let (dx, lift) = match q.legs {
            Legs::Step(k) => [(1, 0), (0, 0), (-1, 0), (0, 1)][((k + 2 * i as i32) % 4) as usize],
            Legs::Tap if i == 1 => (0, 1),
            _ => (0, 0),
        };
        let len = if q.legs == Legs::Tucked {
            1
        } else {
            (FLOOR - under - lift).max(1)
        };
        p.rect(q.x + fx + 1, under, 2, len, WOOD);
        p.rect(q.x + fx + dx, under + len - 1, 4, 1, YELLOW);
    }
}

/// Five arms to stand on, with curled ends.
fn tentacles(p: &mut Pixels, q: &Pose, sway: i32) {
    let under = q.y + q.h;
    for (i, tx) in [0, 3, 6, 9, 12].into_iter().enumerate() {
        let i = i as i32;
        let lift = match q.legs {
            Legs::Step(k) => i32::from((k + i) % 4 == 3),
            Legs::Tap => i32::from(i == 4),
            _ => 0,
        };
        let len = if q.legs == Legs::Tucked {
            2
        } else {
            (FLOOR - under - lift).max(1)
        };
        let colour = if i % 2 == 0 { DARK } else { BODY };
        p.rect(q.x + tx, under, 3 - i % 2, len, colour);
        // The outer ones curl away from the body.
        let end = under + len - 1;
        match i {
            0 => {
                p.rect(q.x - 2, end, 2, 1, DARK);
                p.px(q.x - 3, end - 1 - sway.max(0), DARK);
            }
            4 => {
                p.rect(q.x + 15, end, 2, 1, DARK);
                p.px(q.x + 17, end - 1 + sway.min(0), DARK);
            }
            _ => {}
        }
    }
}
