//! Pictures as every server takes them: an upright PNG or JPEG of a sensible size. What already is one goes out byte
//! for byte. WebP and GIF are converted, since some servers take neither, and of an animation the first frame stays.

use jpeg_encoder::{ColorType, Encoder};
use png::{BitDepth, Transformations};
use std::io::Cursor;
use zune_jpeg::{
    JpegDecoder,
    zune_core::{colorspace::ColorSpace, options::DecoderOptions},
};

/// The longest side. Claude looks at no more than this, and refuses larger ones when there are many.
const SIDE: u32 = 2576;
/// The strictest servers take 4 MB, counted after base64 has made it a third larger.
const BYTES: usize = 3_000_000;
/// Unpacked, this many take 400 MB of memory.
const MOST_PIXELS: u64 = 100_000_000;

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Format {
    Png,
    Jpeg,
    Webp,
    Gif,
}

/// By content. Names and declared types are often wrong, and servers refuse a picture whose type does not match.
pub(crate) fn format(bytes: &[u8]) -> Option<Format> {
    Some(match bytes {
        [0x89, b'P', b'N', b'G', ..] => Format::Png,
        [0xff, 0xd8, 0xff, ..] => Format::Jpeg,
        [b'G', b'I', b'F', b'8', ..] => Format::Gif,
        [
            b'R',
            b'I',
            b'F',
            b'F',
            _,
            _,
            _,
            _,
            b'W',
            b'E',
            b'B',
            b'P',
            ..,
        ] => Format::Webp,
        _ => return None,
    })
}

/// RGBA, not multiplied by alpha.
struct Pixels {
    width: u32,
    height: u32,
    data: Vec<u8>,
}

/// The type and bytes to send, or what is wrong with the picture.
pub(crate) fn prepare(bytes: &[u8], format: Format) -> Result<(&'static str, Vec<u8>), String> {
    let damaged = |why: String| format!("the picture is damaged ({why})");
    let (width, height) = size(bytes, format).map_err(damaged)?;
    if width == 0 || height == 0 {
        return Err("the picture is empty".into());
    }
    if u64::from(width) * u64::from(height) > MOST_PIXELS {
        return Err(format!(
            "the picture is too large ({width} x {height} pixels)"
        ));
    }
    let turn = match format {
        Format::Jpeg => orientation(bytes),
        _ => 1,
    };
    let fits = width.max(height) <= SIDE && bytes.len() <= BYTES && turn == 1;
    let same = match format {
        Format::Png => Some("image/png"),
        Format::Jpeg => Some("image/jpeg"),
        Format::Webp | Format::Gif => None,
    }
    .filter(|_| fits);
    let pixels = match (decode(bytes, format), same) {
        (Ok(_), Some(mime)) => return Ok((mime, bytes.to_vec())),
        (Ok(pixels), None) => pixels,
        (Err(why), _) => return Err(damaged(why)),
    };
    let pixels = turned(shrink(pixels, SIDE), turn);
    let opaque = pixels.data.as_chunks::<4>().0.iter().all(|p| p[3] == 255);
    if format != Format::Jpeg {
        let png = as_png(&pixels, opaque)?;
        if png.len() <= BYTES {
            return Ok(("image/png", png));
        }
    }
    // Screenshots and drawings only get here when they are full of detail.
    let mut best = vec![];
    for quality in [90, 75, 50] {
        best = as_jpeg(&pixels, quality)?;
        if best.len() <= BYTES {
            break;
        }
    }
    Ok(("image/jpeg", best))
}

fn size(bytes: &[u8], format: Format) -> Result<(u32, u32), String> {
    let at = Cursor::new(bytes);
    Ok(match format {
        Format::Png => {
            let reader = png::Decoder::new(at).read_info().map_err(text)?;
            (reader.info().width, reader.info().height)
        }
        Format::Jpeg => {
            let mut decoder = JpegDecoder::new(at);
            decoder.decode_headers().map_err(text)?;
            let (w, h) = decoder.dimensions().ok_or("no size")?;
            (w as u32, h as u32)
        }
        Format::Webp => image_webp::WebPDecoder::new(at).map_err(text)?.dimensions(),
        Format::Gif => {
            let decoder = gif::DecodeOptions::new().read_info(at).map_err(text)?;
            (decoder.width().into(), decoder.height().into())
        }
    })
}

fn text(e: impl std::fmt::Display) -> String {
    e.to_string()
}

fn decode(bytes: &[u8], format: Format) -> Result<Pixels, String> {
    let at = Cursor::new(bytes);
    let too_large = "too large";
    match format {
        Format::Png => {
            let mut decoder = png::Decoder::new(at);
            decoder.set_transformations(Transformations::normalize_to_color8());
            let mut reader = decoder.read_info().map_err(text)?;
            let mut data = vec![0; reader.output_buffer_size().ok_or(too_large)?];
            let info = reader.next_frame(&mut data).map_err(text)?;
            data.truncate(info.buffer_size());
            Ok(Pixels {
                width: info.width,
                height: info.height,
                data: rgba(data, info.color_type.samples()),
            })
        }
        Format::Jpeg => {
            let options = DecoderOptions::default()
                .set_max_width(usize::from(u16::MAX))
                .set_max_height(usize::from(u16::MAX))
                .jpeg_set_out_colorspace(ColorSpace::RGB);
            let mut decoder = JpegDecoder::new_with_options(at, options);
            let data = decoder.decode().map_err(text)?;
            let (width, height) = decoder.dimensions().ok_or("no size")?;
            Ok(Pixels {
                width: width as u32,
                height: height as u32,
                data: rgba(data, 3),
            })
        }
        Format::Webp => {
            let mut decoder = image_webp::WebPDecoder::new(at).map_err(text)?;
            let (width, height) = decoder.dimensions();
            let mut data = vec![0; decoder.output_buffer_size().ok_or(too_large)?];
            decoder.read_image(&mut data).map_err(text)?;
            let samples = if decoder.has_alpha() { 4 } else { 3 };
            Ok(Pixels {
                width,
                height,
                data: rgba(data, samples),
            })
        }
        Format::Gif => {
            let mut options = gif::DecodeOptions::new();
            options.set_color_output(gif::ColorOutput::RGBA);
            let mut decoder = options.read_info(at).map_err(text)?;
            let (width, height) = (u32::from(decoder.width()), u32::from(decoder.height()));
            let frame = decoder.read_next_frame().map_err(text)?.ok_or("no frame")?;
            // The first frame may cover only part of the canvas.
            let mut data = vec![0; width as usize * height as usize * 4];
            let (left, top) = (usize::from(frame.left), usize::from(frame.top));
            let (row, canvas) = (usize::from(frame.width) * 4, width as usize * 4);
            let room = canvas.saturating_sub(left * 4).min(row);
            if room > 0 {
                let rows = data.chunks_exact_mut(canvas).skip(top);
                for (to, from) in rows.zip(frame.buffer.chunks_exact(row)) {
                    to[left * 4..left * 4 + room].copy_from_slice(&from[..room]);
                }
            }
            Ok(Pixels {
                width,
                height,
                data,
            })
        }
    }
}

fn rgba(data: Vec<u8>, samples: usize) -> Vec<u8> {
    let each = data.chunks_exact(samples);
    match samples {
        1 => each.flat_map(|p| [p[0], p[0], p[0], 255]).collect(),
        2 => each.flat_map(|p| [p[0], p[0], p[0], p[1]]).collect(),
        3 => each.flat_map(|p| [p[0], p[1], p[2], 255]).collect(),
        _ => data,
    }
}

/// Which source pixels make up each target pixel, and how much of each.
fn shares(from: u32, to: u32) -> Vec<Vec<(usize, f32)>> {
    let step = f64::from(from) / f64::from(to);
    let share = |i: u32| {
        let (start, end) = (f64::from(i) * step, f64::from(i + 1) * step);
        let last = (end.ceil() as usize).min(from as usize);
        let part = |at: usize| {
            let covered = end.min(at as f64 + 1.0) - start.max(at as f64);
            (at, (covered.max(0.0) / step) as f32)
        };
        (start as usize..last).map(part).collect()
    };
    (0..to).map(share).collect()
}

/// Averages the area that each new pixel covers, which keeps small text as legible as it can be.
fn shrink(p: Pixels, side: u32) -> Pixels {
    let longest = p.width.max(p.height);
    if longest <= side {
        return p;
    }
    let scaled = |n: u32| {
        let n = u64::from(n) * u64::from(side) + u64::from(longest) / 2;
        ((n / u64::from(longest)) as u32).max(1)
    };
    let (width, height) = (scaled(p.width), scaled(p.height));
    let columns = shares(p.width, width);
    let row_bytes = p.width as usize * 4;
    let mut data = Vec::with_capacity(width as usize * height as usize * 4);
    let mut sums = vec![[0f32; 4]; width as usize];
    for rows in shares(p.height, height) {
        sums.fill([0.0; 4]);
        for (y, down) in rows {
            let row = &p.data[y * row_bytes..][..row_bytes];
            for (sum, column) in sums.iter_mut().zip(&columns) {
                for &(x, across) in column {
                    let pixel = &row[x * 4..x * 4 + 4];
                    // See-through pixels must not lend their colour.
                    let alpha = f32::from(pixel[3]) * across * down;
                    for i in 0..3 {
                        sum[i] += f32::from(pixel[i]) * alpha;
                    }
                    sum[3] += alpha;
                }
            }
        }
        for sum in &sums {
            let colour = |i: usize| match sum[3] {
                a if a > 0.0 => (sum[i] / a).round() as u8,
                _ => 0,
            };
            data.extend([colour(0), colour(1), colour(2), sum[3].round() as u8]);
        }
    }
    Pixels {
        width,
        height,
        data,
    }
}

/// How a camera was held, as 1 to 8. Servers differ in whether they look at this.
fn orientation(bytes: &[u8]) -> u16 {
    let mut decoder = JpegDecoder::new(Cursor::new(bytes));
    let found = decoder
        .decode_headers()
        .ok()
        .and_then(|()| read_orientation(decoder.exif()?));
    found.filter(|o| (1..=8).contains(o)).unwrap_or(1)
}

fn read_orientation(exif: &[u8]) -> Option<u16> {
    let exif = exif.strip_prefix(b"Exif\0\0").unwrap_or(exif);
    let little = exif.starts_with(b"II");
    let short = |at: usize| {
        let b: [u8; 2] = exif.get(at..at.checked_add(2)?)?.try_into().ok()?;
        Some(if little {
            u16::from_le_bytes(b)
        } else {
            u16::from_be_bytes(b)
        })
    };
    let long = |at: usize| {
        let b: [u8; 4] = exif.get(at..at.checked_add(4)?)?.try_into().ok()?;
        Some(if little {
            u32::from_le_bytes(b)
        } else {
            u32::from_be_bytes(b)
        } as usize)
    };
    let table = long(4)?;
    let entries = (0..usize::from(short(table)?)).map(|i| table + 2 + i * 12);
    let mut entries = entries.take_while(|at| *at < exif.len());
    short(entries.find(|at| short(*at) == Some(0x0112))? + 8)
}

/// Puts a picture upright.
fn turned(p: Pixels, orientation: u16) -> Pixels {
    if orientation == 1 {
        return p;
    }
    let (w, h) = (p.width as usize, p.height as usize);
    let sideways = orientation >= 5;
    let (width, height) = if sideways { (h, w) } else { (w, h) };
    let mut data = Vec::with_capacity(p.data.len());
    for y in 0..height {
        for x in 0..width {
            let (from_x, from_y) = match orientation {
                2 => (w - 1 - x, y),
                3 => (w - 1 - x, h - 1 - y),
                4 => (x, h - 1 - y),
                5 => (y, x),
                6 => (y, h - 1 - x),
                7 => (w - 1 - y, h - 1 - x),
                _ => (w - 1 - y, x),
            };
            let at = (from_y * w + from_x) * 4;
            data.extend_from_slice(&p.data[at..at + 4]);
        }
    }
    Pixels {
        width: width as u32,
        height: height as u32,
        data,
    }
}

fn as_png(p: &Pixels, opaque: bool) -> Result<Vec<u8>, String> {
    let mut out = vec![];
    let mut encoder = png::Encoder::new(&mut out, p.width, p.height);
    encoder.set_depth(BitDepth::Eight);
    let rgb: Vec<u8>;
    let data = if opaque {
        encoder.set_color(png::ColorType::Rgb);
        rgb = p
            .data
            .as_chunks::<4>()
            .0
            .iter()
            .flat_map(|p| [p[0], p[1], p[2]])
            .collect();
        &rgb
    } else {
        encoder.set_color(png::ColorType::Rgba);
        &p.data
    };
    let mut writer = encoder.write_header().map_err(text)?;
    writer.write_image_data(data).map_err(text)?;
    writer.finish().map_err(text)?;
    Ok(out)
}

/// What is see-through becomes white, as on a page.
fn as_jpeg(p: &Pixels, quality: u8) -> Result<Vec<u8>, String> {
    let over_white = |c: u8, a: u8| {
        let (c, a) = (u32::from(c), u32::from(a));
        ((c * a + 255 * (255 - a) + 127) / 255) as u8
    };
    let pixels = p.data.as_chunks::<4>().0.iter();
    let rgb: Vec<u8> = pixels
        .flat_map(|p| [p[0], p[1], p[2]].map(|c| over_white(c, p[3])))
        .collect();
    let mut out = vec![];
    // Never larger than SIDE, so this fits.
    let (width, height) = (p.width as u16, p.height as u16);
    let encoder = Encoder::new(&mut out, quality);
    encoder
        .encode(&rgb, width, height, ColorType::Rgb)
        .map_err(text)?;
    Ok(out)
}

/// A PNG of one colour, for tests.
#[cfg(test)]
pub(crate) fn plain_png(width: u32, height: u32) -> Vec<u8> {
    let data = [200, 30, 30, 255].repeat(width as usize * height as usize);
    let pixels = Pixels {
        width,
        height,
        data,
    };
    as_png(&pixels, true).unwrap()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The left half red, the right half blue, the top row green.
    fn picture(width: u32, height: u32) -> Pixels {
        let mut data = vec![];
        for y in 0..height {
            for x in 0..width {
                data.extend(match (y < height / 8, x < width / 2) {
                    (true, _) => [0, 200, 0, 255],
                    (_, true) => [200, 0, 0, 255],
                    _ => [0, 0, 200, 255],
                });
            }
        }
        Pixels {
            width,
            height,
            data,
        }
    }

    fn at(p: &Pixels, x: u32, y: u32) -> [u8; 3] {
        let i = (y * p.width + x) as usize * 4;
        p.data[i..i + 3].try_into().unwrap()
    }

    /// Which of the three colours a point has, however it was compressed.
    fn colour(p: &Pixels, x: u32, y: u32) -> char {
        let [r, g, b] = at(p, x, y);
        match r.max(g).max(b) {
            m if m == g => 'g',
            m if m == r => 'r',
            _ => 'b',
        }
    }

    #[test]
    fn what_fits_is_not_touched() {
        let p = picture(64, 48);
        for (bytes, kind, mime) in [
            (as_png(&p, true).unwrap(), Format::Png, "image/png"),
            (as_jpeg(&p, 80).unwrap(), Format::Jpeg, "image/jpeg"),
        ] {
            assert_eq!(format(&bytes), Some(kind));
            assert_eq!(prepare(&bytes, kind), Ok((mime, bytes)));
        }
    }

    #[test]
    fn large_ones_shrink() {
        let p = picture(3864, 1200);
        for (bytes, kind) in [
            (as_png(&p, true).unwrap(), Format::Png),
            (as_jpeg(&p, 80).unwrap(), Format::Jpeg),
        ] {
            let (_, small) = prepare(&bytes, kind).unwrap();
            let small = decode(&small, kind).unwrap();
            assert_eq!((small.width, small.height), (2576, 800));
            let seen = [(100, 10), (100, 500), (2500, 500)].map(|(x, y)| colour(&small, x, y));
            assert_eq!(seen, ['g', 'r', 'b']);
        }
        // A line stays a line.
        let line = shrink(picture(100_000, 1), SIDE);
        assert_eq!((line.width, line.height), (SIDE, 1));
    }

    #[test]
    #[ignore = "a measurement, for a release build"]
    fn how_long_a_photo_takes() {
        let photo = as_jpeg(&picture(4032, 3024), 90).unwrap();
        let start = std::time::Instant::now();
        prepare(&photo, Format::Jpeg).unwrap();
        println!("12 megapixels: {:?}", start.elapsed());
    }

    #[test]
    fn averages_without_the_colour_of_nothing() {
        let data = [[255, 0, 0, 255], [0, 255, 0, 0]].concat();
        let p = Pixels {
            width: 2,
            height: 1,
            data,
        };
        assert_eq!(shrink(p, 1).data, [255, 0, 0, 128]);
        for (from, to) in [(7, 3), (3000, 2576), (5, 1)] {
            for share in shares(from, to) {
                let whole: f32 = share.iter().map(|s| s.1).sum();
                assert!((whole - 1.0).abs() < 1e-4, "{from} to {to}: {whole}");
            }
        }
    }

    #[test]
    fn noise_becomes_a_jpeg() {
        let mut seed = 1u32;
        let mut noise = || {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            (seed >> 24) as u8
        };
        let data = (0..1100 * 1100 * 4).map(|_| noise()).collect();
        let p = Pixels {
            width: 1100,
            height: 1100,
            data,
        };
        let bytes = as_png(&p, false).unwrap();
        assert!(bytes.len() > BYTES);
        let (mime, small) = prepare(&bytes, Format::Png).unwrap();
        assert!(mime == "image/jpeg" && small.len() <= BYTES);
    }

    #[test]
    fn photos_are_put_upright() {
        // Stored so that a viewer has to turn it by 90 degrees: the green edge is on the left.
        let upright = picture(64, 48);
        let stored = turned(picture(64, 48), 8);
        assert_eq!((stored.width, stored.height), (48, 64));
        let plain = as_jpeg(&stored, 95).unwrap();
        for little in [true, false] {
            let mut exif = vec![];
            let short = |n: u16| {
                if little {
                    n.to_le_bytes()
                } else {
                    n.to_be_bytes()
                }
            };
            let long = |n: u32| {
                if little {
                    n.to_le_bytes()
                } else {
                    n.to_be_bytes()
                }
            };
            exif.extend(b"Exif\0\0");
            exif.extend(if little { b"II" } else { b"MM" });
            exif.extend(short(42));
            exif.extend(long(8));
            exif.extend(short(2));
            for (tag, value) in [(0x0100, 7), (0x0112, 6)] {
                exif.extend([short(tag), short(3)].concat());
                exif.extend(long(1));
                exif.extend([short(value), short(0)].concat());
            }
            let length = (exif.len() as u16 + 2).to_be_bytes();
            let bytes = [&[0xff, 0xd8, 0xff, 0xe1][..], &length, &exif, &plain[2..]].concat();
            assert_eq!(orientation(&bytes), 6);
            let (_, sent) = prepare(&bytes, Format::Jpeg).unwrap();
            let sent = decode(&sent, Format::Jpeg).unwrap();
            assert_eq!((sent.width, sent.height), (64, 48));
            for (x, y) in [(5, 1), (5, 40), (60, 40)] {
                assert_eq!(colour(&sent, x, y), colour(&upright, x, y), "{x}, {y}");
            }
        }
        // Every way back and forth.
        for (o, back) in [(2, 2), (3, 3), (4, 4), (5, 5), (6, 8), (7, 7), (8, 6)] {
            let p = turned(turned(picture(9, 16), o), back);
            assert_eq!(p.data, upright_data(9, 16), "{o}");
        }
        assert_eq!(read_orientation(b"Exif\0\0II*\0\xff\xff\xff\xff"), None);
        assert_eq!(read_orientation(b""), None);
    }

    fn upright_data(width: u32, height: u32) -> Vec<u8> {
        picture(width, height).data
    }

    #[test]
    fn gif_becomes_png() {
        let mut bytes = vec![];
        let mut encoder = gif::Encoder::new(&mut bytes, 4, 4, &[]).unwrap();
        // Two frames, the first of them only in the lower right corner.
        for colour in [[9, 8, 7], [1, 1, 1]] {
            let mut frame = gif::Frame::from_palette_pixels(2, 2, [0; 4], colour, None);
            (frame.left, frame.top) = (2, 2);
            encoder.write_frame(&frame).unwrap();
        }
        drop(encoder);
        assert_eq!(format(&bytes), Some(Format::Gif));
        let (mime, png) = prepare(&bytes, Format::Gif).unwrap();
        assert_eq!(mime, "image/png");
        let p = decode(&png, Format::Png).unwrap();
        assert_eq!((p.width, p.height), (4, 4));
        assert_eq!((at(&p, 3, 3), p.data[3]), ([9, 8, 7], 0));
    }

    #[test]
    fn webp_becomes_png() {
        let mut bytes = vec![];
        let p = picture(16, 16);
        image_webp::WebPEncoder::new(&mut bytes)
            .encode(&p.data, 16, 16, image_webp::ColorType::Rgba8)
            .unwrap();
        assert_eq!(format(&bytes), Some(Format::Webp));
        let (mime, png) = prepare(&bytes, Format::Webp).unwrap();
        assert_eq!(mime, "image/png");
        assert_eq!(decode(&png, Format::Png).unwrap().data, p.data);
    }

    #[test]
    fn says_what_is_wrong() {
        let whole = as_png(&picture(300, 300), true).unwrap();
        let error = prepare(&whole[..whole.len() / 2], Format::Png).unwrap_err();
        assert!(error.contains("damaged"), "{error}");
        for kind in [Format::Png, Format::Jpeg, Format::Webp, Format::Gif] {
            assert!(prepare(b"", kind).is_err());
            assert!(prepare(&whole[..40], kind).is_err());
        }
        // A small file can claim to be huge.
        let mut huge = whole.clone();
        huge[16..24].copy_from_slice(&[0, 1, 0, 0, 0, 1, 0, 0]);
        let crc = crc32(&huge[12..29]);
        huge[29..33].copy_from_slice(&crc.to_be_bytes());
        let error = prepare(&huge, Format::Png).unwrap_err();
        assert!(error.contains("too large (65536 x 65536"), "{error}");
        assert_eq!(format(b"%PDF-1.7"), None);
    }

    fn crc32(bytes: &[u8]) -> u32 {
        !bytes.iter().fold(!0u32, |crc, b| {
            (0..8).fold(crc ^ u32::from(*b), |c, _| {
                (c >> 1) ^ (0xedb8_8320 & (c & 1).wrapping_neg())
            })
        })
    }
}
