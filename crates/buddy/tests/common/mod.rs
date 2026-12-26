//! A small terminal that only understands pictures: it follows the kitty graphics protocol strictly and panics about anything else. Used by the
//! tests, and by the `sheet` example to turn the real bytes into images.
#![allow(dead_code)]

use ratatui::{buffer::Buffer, style::Color};
use std::{
    collections::{BTreeMap, HashMap},
    io::{Read, Write},
    path::Path,
};

pub struct Image {
    pub w: usize,
    pub h: usize,
    pub rgba: Vec<u8>,
}

impl Image {
    pub fn new(w: usize, h: usize, c: [u8; 3]) -> Self {
        Self {
            w,
            h,
            rgba: [c[0], c[1], c[2], 255].repeat(w * h),
        }
    }

    pub fn set(&mut self, x: usize, y: usize, c: [u8; 3]) {
        if x < self.w && y < self.h {
            self.rgba[(y * self.w + x) * 4..][..3].copy_from_slice(&c);
        }
    }

    pub fn get(&self, x: usize, y: usize) -> [u8; 3] {
        self.rgba[(y * self.w + x) * 4..][..3].try_into().unwrap()
    }

    /// Pastes with transparency, `k` times as large.
    pub fn paste(&mut self, o: &Image, x0: usize, y0: usize, k: usize) {
        for y in 0..o.h * k {
            for x in 0..o.w * k {
                let p = &o.rgba[((y / k) * o.w + x / k) * 4..][..4];
                if p[3] > 0 {
                    self.set(x0 + x, y0 + y, [p[0], p[1], p[2]]);
                }
            }
        }
    }

    pub fn save(&self, path: impl AsRef<Path>) {
        let mut e = png::Encoder::new(
            std::fs::File::create(path).unwrap(),
            self.w as u32,
            self.h as u32,
        );
        e.set_color(png::ColorType::Rgba);
        e.write_header()
            .unwrap()
            .write_image_data(&self.rgba)
            .unwrap();
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Placed {
    pub x: usize,
    pub y: usize,
    pub crop: Option<(usize, usize)>,
    /// Columns and rows it is stretched to.
    pub fill: Option<(usize, usize)>,
    pub z: i64,
    order: usize,
}

pub struct Terminal {
    pub cell: (usize, usize),
    pub images: HashMap<u32, Image>,
    pub placed: BTreeMap<(u32, u32), Placed>,
    cursor: (usize, usize),
    saved: Option<(usize, usize)>,
    /// A picture that is still coming in, in pieces.
    coming: Option<(HashMap<char, String>, String)>,
    pub commands: usize,
    pub longest: usize,
    order: usize,
    in_sync: bool,
}

impl Terminal {
    pub fn new(cell: (u16, u16)) -> Self {
        Self {
            cell: (cell.0 as usize, cell.1 as usize),
            images: HashMap::new(),
            placed: BTreeMap::new(),
            cursor: (0, 0),
            saved: None,
            coming: None,
            commands: 0,
            longest: 0,
            order: 0,
            in_sync: false,
        }
    }

    pub fn feed(&mut self, bytes: &[u8]) {
        let before = self.cursor;
        let mut s = std::str::from_utf8(bytes).expect("not text");
        while !s.is_empty() {
            s = if let Some(r) = s.strip_prefix("\x1b7") {
                assert!(
                    self.saved.replace(self.cursor).is_none(),
                    "the cursor is saved twice"
                );
                r
            } else if let Some(r) = s.strip_prefix("\x1b8") {
                self.cursor = self.saved.take().expect("nothing to restore");
                r
            } else if let Some(r) = s.strip_prefix("\x1b[?2026h") {
                assert!(!self.in_sync);
                self.in_sync = true;
                r
            } else if let Some(r) = s.strip_prefix("\x1b[?2026l") {
                assert!(self.in_sync);
                self.in_sync = false;
                r
            } else if let Some(r) = s.strip_prefix("\x1b_G") {
                let (body, r) = r.split_once("\x1b\\").expect("a command without an end");
                self.command(body);
                r
            } else if let Some(r) = s.strip_prefix("\x1b[") {
                let (at, r) = r.split_once('H').expect("only cursor moves belong here");
                let (row, col) = at.split_once(';').unwrap();
                self.cursor = (
                    col.parse::<usize>().unwrap() - 1,
                    row.parse::<usize>().unwrap() - 1,
                );
                r
            } else {
                panic!("unknown: {:?}", s.chars().take(30).collect::<String>());
            };
        }
        assert!(self.coming.is_none(), "a picture was not finished");
        assert!(!self.in_sync && self.saved.is_none());
        assert_eq!(self.cursor, before, "the cursor moved");
    }

    fn command(&mut self, body: &str) {
        self.commands += 1;
        let (keys, payload) = body.split_once(';').unwrap_or((body, ""));
        self.longest = self.longest.max(payload.len());
        assert!(payload.len() <= 4096, "a piece of {} bytes", payload.len());
        let keys: HashMap<char, String> = keys
            .split(',')
            .map(|k| {
                let (k, v) = k.split_once('=').expect("key=value");
                assert_eq!(k.len(), 1);
                (k.chars().next().unwrap(), v.to_string())
            })
            .collect();
        assert_eq!(
            keys.get(&'q').map(|s| &**s),
            Some("2"),
            "not quiet: {keys:?}"
        );
        let more = keys.get(&'m').is_some_and(|m| m == "1");
        if let Some((first, mut data)) = self.coming.take() {
            assert!(
                keys.keys().all(|k| "qm".contains(*k)),
                "a later piece only has q and m: {keys:?}"
            );
            data += payload;
            assert!(!more || payload.len() % 4 == 0);
            if more {
                self.coming = Some((first, data));
            } else {
                self.arrived(&first, &data);
            }
            return;
        }
        match &*keys[&'a'] {
            "T" if more => {
                assert_eq!(payload.len() % 4, 0);
                self.coming = Some((keys, payload.into()));
            }
            "T" => self.arrived(&keys, payload),
            "p" => self.place(&keys),
            "d" => {
                let id: u32 = keys[&'i'].parse().unwrap();
                self.placed.retain(|k, _| k.0 != id);
                match &*keys[&'d'] {
                    "I" => assert!(
                        self.images.remove(&id).is_some(),
                        "deleted {id}, which is not there"
                    ),
                    "i" => {}
                    d => panic!("d={d}"),
                }
            }
            a => panic!("a={a}"),
        }
    }

    fn arrived(&mut self, keys: &HashMap<char, String>, payload: &str) {
        let num = |k: char| keys.get(&k).map(|v| v.parse::<usize>().unwrap());
        let mut data = unbase64(payload);
        if keys.get(&'t').is_some_and(|t| t == "s") {
            let name = String::from_utf8(data).unwrap();
            let path = format!("/dev/shm{name}");
            data = std::fs::read(&path).expect("shared memory");
            std::fs::remove_file(path).unwrap();
            assert_eq!(Some(data.len()), num('S'));
        }
        if keys.get(&'o').is_some_and(|o| o == "z") {
            let mut raw = vec![];
            flate2::read::ZlibDecoder::new(&data[..])
                .read_to_end(&mut raw)
                .unwrap();
            data = raw;
        }
        let image = match num('f') {
            Some(100) => decode_png(&data),
            Some(24) => {
                let (w, h) = (num('s').unwrap(), num('v').unwrap());
                assert_eq!(data.len(), w * h * 3);
                Image {
                    w,
                    h,
                    rgba: data
                        .chunks(3)
                        .flat_map(|c| [c[0], c[1], c[2], 255])
                        .collect(),
                }
            }
            f => panic!("f={f:?}"),
        };
        self.images.insert(keys[&'i'].parse().unwrap(), image);
        self.place(keys);
    }

    fn place(&mut self, keys: &HashMap<char, String>) {
        let num = |k: char| keys.get(&k).map_or(0, |v| v.parse::<usize>().unwrap());
        let id = num('i') as u32;
        assert!(
            self.images.contains_key(&id),
            "placed {id}, which is not there"
        );
        assert_eq!(num('C'), 1, "the cursor would move");
        assert!(num('X') < self.cell.0 && num('Y') < self.cell.1);
        self.order += 1;
        let p = Placed {
            x: self.cursor.0 * self.cell.0 + num('X'),
            y: self.cursor.1 * self.cell.1 + num('Y'),
            crop: keys.contains_key(&'w').then(|| (num('w'), num('h'))),
            fill: keys.contains_key(&'c').then(|| (num('c'), num('r'))),
            z: keys[&'z'].parse().unwrap(),
            order: self.order,
        };
        self.placed.insert((id, num('p') as u32), p);
    }

    /// Draws what one would see onto `to`.
    pub fn show(&self, to: &mut Image) {
        let mut all: Vec<_> = self.placed.iter().collect();
        all.sort_by_key(|(_, p)| (p.z, p.order));
        for ((id, _), p) in all {
            let i = &self.images[id];
            let (w, h) = p.crop.unwrap_or((i.w, i.h));
            assert!(w <= i.w && h <= i.h);
            let mut part = Image { w, h, rgba: vec![] };
            for y in 0..h {
                part.rgba.extend(&i.rgba[y * i.w * 4..][..w * 4]);
            }
            if let Some((c, r)) = p.fill {
                let (fw, fh) = (c * self.cell.0, r * self.cell.1);
                let mut large = Image::new(fw, fh, [0; 3]);
                for y in 0..fh {
                    for x in 0..fw {
                        large.set(x, y, part.get(x * w / fw, y * h / fh));
                    }
                }
                part = large;
            }
            to.paste(&part, p.x, p.y, 1);
        }
    }
}

fn decode_png(data: &[u8]) -> Image {
    let mut d = png::Decoder::new(std::io::Cursor::new(data));
    d.set_transformations(png::Transformations::EXPAND | png::Transformations::ALPHA);
    let mut r = d.read_info().unwrap();
    let mut rgba = vec![0; r.output_buffer_size().unwrap()];
    let info = r.next_frame(&mut rgba).unwrap();
    assert_eq!(info.color_type, png::ColorType::Rgba);
    Image {
        w: info.width as usize,
        h: info.height as usize,
        rgba,
    }
}

pub fn unbase64(s: &str) -> Vec<u8> {
    assert_eq!(s.len() % 4, 0);
    let value = |c: u8| match c {
        b'A'..=b'Z' => c - b'A',
        b'a'..=b'z' => c - b'a' + 26,
        b'0'..=b'9' => c - b'0' + 52,
        b'+' => 62,
        b'/' => 63,
        _ => panic!("not base64: {c}"),
    } as u32;
    let mut out = vec![];
    for c in s.as_bytes().chunks(4) {
        let pad = c.iter().filter(|&&b| b == b'=').count();
        let n = c
            .iter()
            .fold(0, |n, &b| n << 6 | if b == b'=' { 0 } else { value(b) });
        out.extend(&n.to_be_bytes()[1..4 - pad]);
    }
    out
}

/// The cells as a terminal with drawn block and braille characters shows them. Other characters are left out.
pub fn cells(buf: &Buffer, cell: (usize, usize), fg: [u8; 3], bg: [u8; 3]) -> Image {
    let (cw, ch) = cell;
    let mut out = Image::new(
        buf.area.width as usize * cw,
        buf.area.height as usize * ch,
        bg,
    );
    let colour = |c: Color, other| match c {
        Color::Rgb(r, g, b) => [r, g, b],
        Color::Indexed(i @ 16..=231) => {
            let step = |v: u8| if v == 0 { 0 } else { 55 + 40 * v };
            [
                step((i - 16) / 36),
                step((i - 16) / 6 % 6),
                step((i - 16) % 6),
            ]
        }
        Color::Indexed(i @ 232..) => [8 + 10 * (i - 232); 3],
        _ => other,
    };
    for y in 0..buf.area.height {
        for x in 0..buf.area.width {
            let c = &buf[(buf.area.x + x, buf.area.y + y)];
            let (f, b) = (colour(c.fg, fg), colour(c.bg, bg));
            let s = c.symbol().chars().next().unwrap_or(' ');
            for j in 0..ch {
                for i in 0..cw {
                    let on = match s {
                        '█' => true,
                        '▀' => j < ch / 2,
                        '▄' => j >= ch / 2,
                        '\u{2800}'..='\u{28ff}' => {
                            const BIT: [[u32; 2]; 4] =
                                [[0x01, 0x08], [0x02, 0x10], [0x04, 0x20], [0x40, 0x80]];
                            let (px, py) = (cw as f32 / 2.0, ch as f32 / 4.0);
                            let (dx, dy) = (
                                (i as f32 + 0.5) % px - px / 2.0,
                                (j as f32 + 0.5) % py - py / 2.0,
                            );
                            let bit = BIT[(j * 4 / ch).min(3)][(i * 2 / cw).min(1)];
                            (s as u32 - 0x2800) & bit != 0 && dx.hypot(dy) < px * 0.34
                        }
                        _ => false,
                    };
                    out.set(
                        x as usize * cw + i,
                        y as usize * ch + j,
                        if on { f } else { b },
                    );
                }
            }
        }
    }
    out
}

/// Writes a video with ffmpeg, if it is installed.
pub fn video(path: &Path, fps: u32, frames: impl IntoIterator<Item = Image>) {
    let mut frames = frames.into_iter().peekable();
    let Some(first) = frames.peek() else { return };
    let size = format!("{}x{}", first.w, first.h);
    let started = std::process::Command::new("ffmpeg")
        .args([
            "-v",
            "error",
            "-y",
            "-f",
            "rawvideo",
            "-pix_fmt",
            "rgba",
            "-s",
            &size,
            "-r",
            &fps.to_string(),
            "-i",
            "-",
        ])
        .args([
            "-vf",
            "pad=ceil(iw/2)*2:ceil(ih/2)*2",
            "-pix_fmt",
            "yuv420p",
            "-crf",
            "16",
            "-movflags",
            "+faststart",
        ])
        .arg(path)
        .stdin(std::process::Stdio::piped())
        .spawn();
    let Ok(mut child) = started else {
        return eprintln!("no ffmpeg, so no {}", path.display());
    };
    let mut pipe = child.stdin.take().unwrap();
    for f in frames {
        pipe.write_all(&f.rgba).unwrap();
    }
    drop(pipe);
    assert!(child.wait().unwrap().success());
}
