//! What is known about each theme without making it: names, colours, and the glass its prompt box is blown from. Making a theme unpacks a
//! painting; this is there at once, so the first frame already has the right colours. The pictures themselves come from `rw_themes`.

use rw_themes::{Look, Rgb};

/// How the outline of the glass lives.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Wob {
    None,
    /// Around the middle: turns, speed, strength, twice.
    Round([f32; 3], [f32; 3]),
    /// Along the width: the same.
    Along([f32; 3]),
    /// Waves on the upper side only.
    Sea,
}

/// One kind of glass, in pixels of the design (1536 wide): see `GL` in docs/design/home-centre/inject.html.
#[derive(Clone, Copy, Debug)]
pub struct Glass {
    pub corner: f32,
    /// Width of the curved edge, and how much it bends what is behind it.
    pub edge: f32,
    pub bend: f32,
    pub frost: f32,
    pub tint: f32,
    /// How much more of it there is on a light terminal.
    pub day: f32,
    /// Light on the rim.
    pub rim: f32,
    pub shine: Rgb,
    pub wob: Wob,
    pub swirl: f32,
    /// Thick in the middle, like a drop: enlarges what is behind it.
    pub lens: bool,
    pub fibre: bool,
    pub blush: bool,
    pub mist: bool,
    /// Colours of a soap bubble.
    pub film: bool,
}

const PLAIN: Glass = Glass {
    corner: 26.0,
    edge: 24.0,
    bend: 20.0,
    frost: 4.0,
    tint: 0.62,
    day: 1.22,
    rim: 0.8,
    shine: [255; 3],
    wob: Wob::None,
    swirl: 0.0,
    lens: false,
    fibre: false,
    blush: false,
    mist: false,
    film: false,
};

const fn glass(corner: f32, edge: f32, bend: f32, frost: f32, tint: f32, rim: f32) -> Glass {
    Glass {
        corner,
        edge,
        bend,
        frost,
        tint,
        rim,
        ..PLAIN
    }
}

const WARM: Rgb = [255, 226, 165];

pub fn glass_of(id: &str) -> Glass {
    match id {
        "koi" => Glass {
            wob: Wob::Round([3.0, 1.1, 1.7], [5.0, -0.8, 1.1]),
            lens: true,
            ..glass(46.0, 30.0, 30.0, 3.6, 0.6, 0.95)
        },
        "starry" => Glass {
            wob: Wob::Along([0.021, 0.35, 1.8]),
            swirl: 7.0,
            shine: WARM,
            ..glass(26.0, 26.0, 22.0, 3.4, 0.62, 0.75)
        },
        "wave" => Glass {
            wob: Wob::Sea,
            ..glass(20.0, 24.0, 26.0, 3.0, 0.62, 0.9)
        },
        "fuji" => Glass {
            fibre: true,
            ..glass(4.0, 9.0, 9.0, 6.5, 0.7, 0.45)
        },
        "almond" => Glass {
            blush: true,
            ..glass(44.0, 22.0, 18.0, 4.6, 0.64, 0.8)
        },
        "monet" => Glass {
            mist: true,
            shine: [255, 214, 190],
            ..glass(44.0, 46.0, 12.0, 7.5, 0.6, 0.25)
        },
        "glass" => Glass {
            wob: Wob::Round([2.0, 0.9, 2.1], [0.0; 3]),
            lens: true,
            film: true,
            ..glass(55.0, 34.0, 38.0, 3.2, 0.58, 1.1)
        },
        "crane" => glass(2.0, 7.0, 10.0, 4.0, 0.6, 0.9),
        "blackhole" => Glass {
            shine: WARM,
            ..glass(52.0, 40.0, 44.0, 3.4, 0.62, 0.7)
        },
        "collision" => Glass {
            wob: Wob::Round([2.0, 0.4, 1.6], [0.0; 3]),
            swirl: 5.0,
            ..glass(52.0, 30.0, 24.0, 4.0, 0.6, 0.7)
        },
        "nebula" => Glass {
            mist: true,
            // Denser than the approved picture on purpose: small text was hard to read on the brown cliffs.
            day: 1.42,
            ..glass(34.0, 36.0, 18.0, 6.5, 0.6, 0.6)
        },
        "neurons" => glass(8.0, 14.0, 16.0, 4.0, 0.66, 0.75),
        "leonardo" => Glass {
            fibre: true,
            ..glass(5.0, 10.0, 8.0, 6.0, 0.7, 0.4)
        },
        _ => PLAIN,
    }
}

/// The moment of its loop a theme opens with.
pub fn opens_at(id: &str) -> f64 {
    match id {
        "starry" | "wave" | "almond" | "glass" | "blackhole" | "leonardo" => 3.0,
        "fuji" => 4.0,
        "monet" => 5.0,
        "nebula" => 2.0,
        "neurons" => 12.0,
        _ => 0.0,
    }
}

const fn hex(c: u32) -> Rgb {
    [(c >> 16) as u8, (c >> 8) as u8, c as u8]
}

/// Page, field, text, dim, accent, cursor.
const fn look(c: [u32; 6]) -> Look {
    Look {
        page: hex(c[0]),
        field: hex(c[1]),
        text: hex(c[2]),
        dim: hex(c[3]),
        accent: hex(c[4]),
        cursor: hex(c[5]),
    }
}

struct Known {
    id: &'static str,
    name: &'static str,
    by: &'static str,
    credit: &'static str,
    dark: Look,
    light: Look,
}

/// The colours are those of the themes; a test compares them. Where a painting comes from is said in short here, and in full in NOTICE.
const KNOWN: &[Known] = &[
    Known {
        id: "koi",
        name: "Koi pond",
        by: "our own",
        credit: "Our own drawing. Lettering after Gwendolyn by Robert Leuschke (OFL).",
        dark: look([0x081214, 0x0e1d20, 0xe6efe6, 0x7b908d, 0xff7a4d, 0xff6a3c]),
        light: look([0xeef2e8, 0xe0e8dc, 0x12363a, 0x53665f, 0xb0381a, 0xd9482a]),
    },
    Known {
        id: "starry",
        name: "The Starry Night",
        by: "Vincent van Gogh, 1889",
        credit: "Vincent van Gogh, The Starry Night, 1889. Public domain, from Wikimedia Commons.",
        dark: look([0x070a16, 0x10152a, 0xece6cf, 0x8088a3, 0xf0c93f, 0xf0c93f]),
        light: look([0xf3ecda, 0xe8dfc8, 0x1a2350, 0x5f6060, 0x24449c, 0x24449c]),
    },
    Known {
        id: "wave",
        name: "The Wave",
        by: "our own, in the manner of Hokusai",
        credit: "Our own drawing, in the manner of Hokusai. Lettering after Kaushan Script (OFL).",
        dark: look([0x0a0f1a, 0x111827, 0xf1e8d2, 0x8790a0, 0x8fb6cc, 0xf1e8d2]),
        light: look([0xf5f0e4, 0xeae3d2, 0x13233f, 0x666150, 0x1f5c94, 0x13233f]),
    },
    Known {
        id: "fuji",
        name: "Red Fuji",
        by: "Katsushika Hokusai, about 1831",
        credit: "Katsushika Hokusai, Fine Wind, Clear Morning, about 1831. Public domain, from Wikimedia Commons. Lettering after Shippori Mincho B1 (OFL).",
        dark: look([0x0a0f1f, 0x121930, 0xf1e6cd, 0x8791ab, 0xe9694a, 0xe2563a]),
        light: look([0xf4ecda, 0xeadfc8, 0x17264f, 0x5d5c5e, 0xab2f19, 0xc8432a]),
    },
    Known {
        id: "almond",
        name: "Almond Blossom",
        by: "Vincent van Gogh, 1890",
        credit: "Vincent van Gogh, Almond Blossom, 1890. Public domain, from Wikimedia Commons. Lettering after Petit Formal Script (OFL).",
        dark: look([0x08141c, 0x0f212b, 0xe8ecd9, 0x7f98a0, 0x8fd0cc, 0x8fd0cc]),
        light: look([0xf3f2e6, 0xe6e8da, 0x173f49, 0x536662, 0x17626d, 0x17626d]),
    },
    Known {
        id: "monet",
        name: "Impression, Sunrise",
        by: "Claude Monet, 1872",
        credit: "Claude Monet, Impression, Sunrise, 1872. Public domain, from Wikimedia Commons. Lettering after IM Fell by Igino Marini (OFL).",
        dark: look([0x0d1520, 0x152130, 0xdfe6ea, 0x8495a3, 0xff7440, 0xff7440]),
        light: look([0xeceded, 0xdfe3e5, 0x1b2f3c, 0x4f616c, 0xab330b, 0xee5526]),
    },
    Known {
        id: "glass",
        name: "Glass",
        by: "our own",
        credit: "Our own drawing. Lettering after Montserrat Alternates by Julieta Ulanovsky (OFL).",
        dark: look([0x071418, 0x0d2026, 0xe6f3f1, 0x7f9a9d, 0xff7a8c, 0xff7a8c]),
        light: look([0xf3f8f5, 0xe2eeea, 0x0d3238, 0x50696b, 0xb3123f, 0xb3123f]),
    },
    Known {
        id: "crane",
        name: "The Crane",
        by: "our own, after E.-J. Marey",
        credit: "Our own drawing, after the chronophotographs of E.-J. Marey. Lettering after Noto Serif Display (OFL).",
        dark: look([0x0a0a0c, 0x141417, 0xefeae0, 0x8d8a90, 0xff482c, 0xff482c]),
        light: look([0xece6da, 0xe2dbcd, 0x1b1a1c, 0x5f5a51, 0xd0301a, 0xd0301a]),
    },
    Known {
        id: "blackhole",
        name: "Black hole",
        by: "our own, computed",
        credit: "Our own picture, computed, after studies by J.-P. Luminet and J. Schnittman (NASA). Lettering after Julius Sans One (OFL).",
        dark: look([0x050507, 0x100f12, 0xf2e8d5, 0x857c70, 0xf0b45a, 0xf0b45a]),
        light: look([0xf1e9d8, 0xe7dcc5, 0x2a2018, 0x7a6a55, 0xa3531a, 0xa3531a]),
    },
    Known {
        id: "collision",
        name: "Milky Way and Andromeda",
        by: "our own, a simulation",
        credit: "Our own simulation of the two galaxies. Lettering drawn for it.",
        dark: look([0x070812, 0x10132a, 0xebeaf4, 0x7f819c, 0xffb765, 0xffb45e]),
        light: look([0xf3eee1, 0xe7dfcc, 0x1b2140, 0x6c6878, 0xa8341f, 0xc04a26]),
    },
    Known {
        id: "nebula",
        name: "Cosmic Cliffs",
        by: "James Webb Space Telescope, 2022",
        credit: "NASA, ESA, CSA, and STScI, esawebb.org/images/weic2205a, CC BY 4.0, changed. Lettering after Marcellus (OFL).",
        dark: look([0x070a18, 0x10152b, 0xf0e8dc, 0x8289a4, 0xf39a3c, 0xf39a3c]),
        light: look([0xf5eee3, 0xe9dfd0, 0x2a2037, 0x6c6670, 0xb8480f, 0xb8480f]),
    },
    Known {
        id: "neurons",
        name: "The First Neural Network",
        by: "Santiago Ramon y Cajal, about 1899",
        credit: "Santiago Ramon y Cajal, a Purkinje neuron. Public domain, from Wikimedia Commons. Lettering after Homemade Apple (Apache 2.0).",
        dark: look([0x090b12, 0x131724, 0xf0e6d2, 0x838799, 0xf2a65a, 0xf2a65a]),
        light: look([0xf4ecdb, 0xe9dec6, 0x2b241e, 0x75674f, 0xa5331f, 0xa5331f]),
    },
    Known {
        id: "leonardo",
        name: "Leonardo's machines",
        by: "Leonardo da Vinci, about 1490",
        credit: "Leonardo da Vinci, Codex Atlanticus f. 858 r and Paris Ms. B f. 83 v. Public domain. Lettering after Fondamento (OFL).",
        dark: look([0x0a0e19, 0x141c2c, 0xf3e6c8, 0x8b8a86, 0xeeb05c, 0xe8803f]),
        light: look([0xefe4cb, 0xe4d6b6, 0x38220f, 0x79664a, 0xa2401f, 0xa2401f]),
    },
];

/// A theme as the picker shows it.
#[derive(Clone, Debug, PartialEq)]
pub struct Entry {
    pub id: &'static str,
    pub name: String,
    pub by: String,
    pub credit: String,
}

/// Drawn earlier and since replaced by others.
const RETIRED: [&str; 2] = ["fuji", "crane"];

/// Every theme on offer, in the order of `rw_themes::THEMES`. One that this file does not know yet is made once, to ask it.
pub fn entries() -> Vec<Entry> {
    rw_themes::THEMES
        .iter()
        .filter(|t| !RETIRED.contains(&t.0))
        .map(|&(id, make)| match KNOWN.iter().find(|k| k.id == id) {
            Some(k) => Entry {
                id,
                name: k.name.into(),
                by: k.by.into(),
                credit: k.credit.into(),
            },
            None => {
                let t = make();
                Entry {
                    id,
                    name: t.name().into(),
                    by: t.credit().split(". ").next().unwrap_or_default().into(),
                    credit: t.credit().into(),
                }
            }
        })
        .collect()
}

pub fn ids() -> impl Iterator<Item = &'static str> {
    rw_themes::THEMES
        .iter()
        .map(|t| t.0)
        .filter(|id| !RETIRED.contains(id))
}

/// The size of the name, where a design asks for another one than usual.
pub fn name_scale(id: &str) -> f32 {
    if id == "blackhole" { 1.14 / 1.7 } else { 1.0 }
}

pub fn exists(id: &str) -> bool {
    ids().any(|t| t == id)
}

/// The colours around the picture.
pub fn look_of(id: &str, dark: bool) -> Look {
    match KNOWN.iter().find(|k| k.id == id) {
        Some(k) => {
            if dark {
                k.dark
            } else {
                k.light
            }
        }
        None => match rw_themes::by_id(id) {
            Some(t) => t.look(dark),
            None => look_of("koi", dark),
        },
    }
}

/// Another one every day: all of them come round before one comes twice.
pub fn of_the_day(day: u64) -> &'static str {
    let all: Vec<_> = ids().collect();
    let n = all.len() as u64;
    // A step that shares no divisor with their number visits every one.
    let step = (n * 3 / 8..n).find(|s| {
        (1..=*s)
            .rev()
            .find(|d| s.is_multiple_of(*d) && n.is_multiple_of(*d))
            == Some(1)
    });
    all[(day % n * step.unwrap_or(1) % n) as usize]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_is_known_is_true() {
        for (id, make) in rw_themes::THEMES {
            let t = make();
            let k = KNOWN.iter().find(|k| k.id == *id);
            k.unwrap_or_else(|| {
                panic!("add {id} to KNOWN in gallery.rs, or every start waits for it to be made")
            });
            for dark in [true, false] {
                assert_eq!(
                    format!("{:?}", look_of(id, dark)),
                    format!("{:?}", t.look(dark)),
                    "{id}"
                );
            }
        }
    }

    #[test]
    fn the_surprise_is_another_one_every_day() {
        let n = ids().count() as u64;
        let mut seen: Vec<_> = (0..n).map(of_the_day).collect();
        assert!((0..400).all(|d| of_the_day(d) != of_the_day(d + 1)));
        seen.sort();
        seen.dedup();
        assert_eq!(seen.len() as u64, n);
    }
}
