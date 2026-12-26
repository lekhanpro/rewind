//! Pictures and timings of the themes, laid out like the original pages.
//!
//!   show shot ID dark|light T FILE.png     one page, 1536 by 864
//!   show shots ID DIR T...                 both versions at every time, DIR/dark-T.png and DIR/light-T.png
//!   show sheet FILE.png [T]                every theme, dark on the left and light on the right
//!   show time [ID]                         milliseconds a frame; build with --release

use rw_themes::{Area, H, Image, Plate, Press, THEMES, Theme, W, by_id};
use std::{env, error::Error, fs, hint::black_box, time::Instant};

type Res<T = ()> = Result<T, Box<dyn Error>>;

/// The page at `cell` pixels to a cell; 5 is the size of the originals.
fn page(theme: &mut dyn Theme, press: &mut Press, dark: bool, t: f64, cell: usize) -> Image {
    let (k, look) = (cell as f32 / 5.0, theme.look(dark));
    let at = |v: f32| (v * k).round() as usize;
    let mut img = Image::new(at(1536.0), at(864.0), look.page);
    let mut plate = Plate::default();
    theme.draw(dark, t, &mut plate);
    press.print(
        &plate,
        &mut img,
        Area {
            x: at(268.0),
            y: at(140.0),
            w: W * cell,
            h: H * cell,
        },
    );
    press.letter(
        &theme.logo(dark, t),
        &mut img,
        768.0 * k,
        112.0 * k,
        cell as f32,
    );
    img.fill(at(268.0), at(658.0), at(1268.0), at(746.0), look.field);
    img
}

fn save(img: &Image, path: &str) -> Res {
    let mut e = png::Encoder::new(fs::File::create(path)?, img.w as u32, img.h as u32);
    e.set_color(png::ColorType::Rgb);
    e.set_compression(png::Compression::Fast);
    e.write_header()?.write_image_data(&img.px)?;
    Ok(())
}

fn get(id: &str) -> Res<Box<dyn Theme>> {
    by_id(id).ok_or_else(|| format!("no theme {id}").into())
}

fn sheet(path: &str, t: f64) -> Res {
    let (pw, ph) = (
        (1536.0f32 * 0.4).round() as usize,
        (864.0f32 * 0.4).round() as usize,
    );
    let mut out = Image::new(pw * 2, ph * THEMES.len(), [0; 3]);
    for (row, (id, _)) in THEMES.iter().enumerate() {
        let (mut theme, mut press) = (get(id)?, Press::default());
        for (col, dark) in [true, false].into_iter().enumerate() {
            let img = page(&mut *theme, &mut press, dark, t, 2);
            for y in 0..ph {
                let o = ((row * ph + y) * out.w + col * pw) * 3;
                out.px[o..o + pw * 3].copy_from_slice(&img.px[y * pw * 3..(y + 1) * pw * 3]);
            }
        }
        println!("row {}: {id}", row + 1);
    }
    save(&out, path)
}

fn time(id: &str) -> Res {
    let start = Instant::now();
    let mut theme = get(id)?;
    let made = start.elapsed().as_secs_f64() * 1e3;
    let (mut plate, mut press) = (Plate::default(), Press::default());
    let mut img = Image::new(W * 5, H * 5, [0; 3]);
    let area = Area {
        x: 0,
        y: 0,
        w: img.w,
        h: img.h,
    };
    println!("{id}: made in {made:.1} ms");
    for dark in [true, false] {
        let (mut draw, mut print) = (vec![], vec![]);
        for i in 0..96 {
            let t = i as f64 / 96.0 * theme.length();
            let a = Instant::now();
            theme.draw(dark, t, &mut plate);
            let b = Instant::now();
            press.print(black_box(&plate), &mut img, area);
            black_box(&img);
            draw.push((b - a).as_secs_f64() * 1e3);
            print.push(b.elapsed().as_secs_f64() * 1e3);
        }
        for v in [&mut draw, &mut print] {
            v.sort_by(f64::total_cmp);
        }
        println!(
            "  {:5}  draw: middle {:.2} ms, worst {:.2} ms   print at 1000 x 500: middle {:.2} ms, worst {:.2} ms",
            if dark { "dark" } else { "light" },
            draw[48],
            draw[95],
            print[48],
            print[95]
        );
    }
    Ok(())
}

fn main() -> Res {
    let args: Vec<String> = env::args().skip(1).collect();
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    let mut press = Press::default();
    match args[..] {
        ["shot", id, version @ ("dark" | "light"), t, file] => {
            save(&page(&mut *get(id)?, &mut press, version == "dark", t.parse()?, 5), file)
        }
        ["shots", id, dir, ref times @ ..] => {
            fs::create_dir_all(dir)?;
            let mut theme = get(id)?;
            for t in times {
                for (version, dark) in [("dark", true), ("light", false)] {
                    save(&page(&mut *theme, &mut press, dark, t.parse()?, 5), &format!("{dir}/{version}-{t}.png"))?;
                }
            }
            Ok(())
        }
        ["sheet", file] => sheet(file, 5.0),
        ["sheet", file, t] => sheet(file, t.parse()?),
        ["time"] => THEMES.iter().try_for_each(|(id, _)| time(id)),
        ["time", id] => time(id),
        _ => Err("usage: show shot ID dark|light T FILE | shots ID DIR T... | sheet FILE [T] | time [ID]".into()),
    }
}
