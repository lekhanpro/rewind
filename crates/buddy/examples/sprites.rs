//! Writes the companions as sheets of frames for the landing page, from the same code that draws them in the terminal.
//!
//! cargo run -p rw-buddy --example sprites -- site/crew
//!
//! One indexed PNG for each companion, frames side by side in rows of `COLUMNS`, and `crew.json`: which frames an act shows, in order.
//! A frame that was there before is not stored twice.

use rw_buddy::{Act, Buddy, Pet};
use std::{collections::HashMap, fs::File, io::BufWriter, path::PathBuf, time::Duration};

const FPS: u32 = 12;
const COLUMNS: usize = 16;
/// The acts, and how many seconds of each.
const ACTS: [(&str, Act, f64); 8] = [
    ("idle", Act::Idle, 6.0),
    ("walk", Act::Walk, 2.0),
    ("run", Act::Run, 3.0),
    ("type", Act::Type, 3.0),
    ("think", Act::Think, 4.0),
    ("pass", Act::Pass, 3.5),
    ("fail", Act::Fail, 5.9),
    ("trick", Act::Trick, 5.0),
];

fn main() {
    let out = PathBuf::from(std::env::args().nth(1).unwrap_or("site/crew".into()));
    std::fs::create_dir_all(&out).unwrap();
    let mut about = vec![];
    let mut size = (0, 0);
    for pet in Pet::ALL {
        let mut frames: Vec<Vec<Option<[u8; 3]>>> = vec![];
        let mut known: HashMap<Vec<Option<[u8; 3]>>, usize> = HashMap::new();
        let mut acts = vec![];
        for (name, act, seconds) in ACTS {
            let mut b = Buddy::new(pet, false, 1);
            b.set(act);
            let mut list = vec![];
            for _ in 0..(seconds * f64::from(FPS)) as usize {
                let (w, dots) = b.dots();
                size = (w, dots.len() / w);
                let next = frames.len();
                let at = *known.entry(dots.clone()).or_insert(next);
                if at == next {
                    frames.push(dots);
                }
                list.push(at.to_string());
                b.tick(Duration::from_secs(1) / FPS);
            }
            acts.push(format!("\"{name}\":[{}]", list.join(",")));
        }
        write(&out.join(format!("{}.png", pet.id())), &frames, size);
        about.push(format!(
            "\"{}\":{{\"name\":\"{}\",\"animal\":\"{}\",\"does\":\"{}\",{}}}",
            pet.id(),
            pet.name(),
            pet.animal(),
            pet.trick(),
            acts.join(",")
        ));
        println!("{}: {} frames", pet.name(), frames.len());
    }
    let text = format!(
        "{{\"w\":{},\"h\":{},\"columns\":{COLUMNS},\"fps\":{FPS},{}}}\n",
        size.0,
        size.1,
        about.join(",\n")
    );
    std::fs::write(out.join("crew.json"), text).unwrap();
}

fn write(path: &PathBuf, frames: &[Vec<Option<[u8; 3]>>], (w, h): (usize, usize)) {
    let rows = frames.len().div_ceil(COLUMNS);
    let (all_w, all_h) = (w * COLUMNS, h * rows);
    // The first colour is the ground, which is clear.
    let mut colours: Vec<[u8; 3]> = vec![[0; 3]];
    let mut px = vec![0u8; all_w * all_h];
    for (n, f) in frames.iter().enumerate() {
        let (x0, y0) = (n % COLUMNS * w, n / COLUMNS * h);
        for (i, c) in f.iter().enumerate() {
            let Some(c) = c else { continue };
            let at = (1..colours.len()).find(|&k| colours[k] == *c);
            let at = at.unwrap_or_else(|| {
                colours.push(*c);
                colours.len() - 1
            });
            px[(y0 + i / w) * all_w + x0 + i % w] = at as u8;
        }
    }
    let file = BufWriter::new(File::create(path).unwrap());
    let mut e = png::Encoder::new(file, all_w as u32, all_h as u32);
    e.set_color(png::ColorType::Indexed);
    e.set_depth(png::BitDepth::Eight);
    e.set_palette(colours.concat());
    e.set_trns(vec![0]);
    e.set_compression(png::Compression::High);
    let mut w = e.write_header().unwrap();
    w.write_image_data(&px).unwrap();
}
