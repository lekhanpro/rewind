# Porting a theme

The owner has seen the eight pages in `docs/design/themes` and called them perfect. A port shows the same thing, dot for
dot. Nothing visible is redesigned, simplified or improved, and no page is edited.

## Who ports what (2026-12-26)

`neurons`, `leonardo` and `collision` belong to the agents whose work folders are `target/ahead-neurons`, `target/ahead-leonardo` and `target/ahead-collision`. They alone edit those files and assets.

If another task gives you one of these three, do not port it again and do not wait for it:
- If `src/ID.rs` has not changed for 20 minutes, run its tests and `tools/compare.py` once. Report the numbers if it is within the limits; finish only what is missing if it is not.
- If it is still being edited, report "ported by target/ahead-ID" with what you have measured so far, and end.

## Rules

- Work only in `src/ID.rs` and `assets/ID*`. `src/lib.rs`, `src/kit.rs`, `examples` and `tools` are shared and fixed. If the
  contract cannot express something, say so; do not change it.
- `draw` depends on `dark` and `t` alone. Same `t`, same plate, whatever was drawn before.
- No new dependencies, no fonts and no image decoder at run time: take finished values out of the page (see `dump.py`).
- `id`, `name`, `credit`, `length`, `prefers_dark` and `look` are already filled in from the page.
- Both versions count, dark and light, and so does the writing of the name during the first second.

## The contract

`src/lib.rs` is the reference. In short:

- `Plate`: `clear(ground)` first, then change single cells in `ground` if the page does (starry, glass), then `mark(...)` in
  the order in which the page paints. Later marks cover earlier ones and reach over cell borders, so the order between
  overlapping dots matters: koi, fuji, wave and almond print whole layers one after the other.
- Radii are in cells: the page's `r * P` pixels is `r` here.
- `Shape::Round` for canvas `arc` and for supersampled stamps (fuji, monet, glass, crane, the larger plates and the contour
  of wave). `Shape::Soft` where the page computes `r + .5 - distance` (koi, starry, almond, the fine dots of wave).
  `Shape::Square` for the filled cells of wave: half side 0.54.
- `Logo` is in page pixels, measured from the middle of the picture (x = 768) and the baseline (y = 112): a dot the page
  draws at `768 + a, 112 + b` is `x: a, y: b`. Colour and opacity belong to each dot, so fades and gradients go there. Take the
  finished `LOGO` list from the page and keep it as an asset or a table.
- Text, prompt and blinking cursor below the picture are drawn by the app, not by the theme.

## Commands

From `crates/themes`, with `CARGO_TARGET_DIR=../../target/themes-tool` and `CARGO_BUILD_JOBS=2`:

```sh
# how close it is: a table, side-by-side images and differences
uv run -q --with selenium --with pillow --with numpy python tools/compare.py ID
uv run -q --with selenium --with pillow --with numpy python tools/compare.py ID 6.5 --version dark

# values out of the page, drawn at time T: JSON, raw bytes, or raw deflate for kit::unpack
uv run -q --with selenium python tools/dump.py koi dark 6.5 'LOGO' /path/logo.json
uv run -q --with selenium python tools/dump.py fuji dark 0 'mt' assets/fuji-mount.z

# pictures and milliseconds
python3 tools/show.py shot ID dark 6.5 /path/out.png
python3 tools/show.py time ID
python3 tools/show.py sheet /path/all.png
```

These build your theme alone, in a copy made of links under `target/themes-tool/port/ID`, so somebody else's half-written file
does not stop you. Do not run plain `cargo build` in the workspace. Originals are already rendered for the default times; new
times start Firefox, at most two at once on this machine.

`dump.py` reaches every top level name in the page's script, so when a frame differs, compare the page's intermediate arrays with
yours (`OUT` in koi and glass, `RGB` in monet, `SIZE` and `TONE` in fuji, `AC` in almond) before guessing.

## What the numbers mean

Aim for the "cell" and "soft" columns; they average the pixels of a cell and so do not see how an edge is smoothed. To find out what
is left when every dot is right, the dots of three pages were read out at t = 6.5 and printed with `Press`:

| page | picture mean | worst | cell mean | worst | cells off | logo mean | worst | soft mean | worst |
|---|---|---|---|---|---|---|---|---|---|
| koi dark | 0.34 | 2 | 0.29 | 0.6 | 0 | 8.8 | 48 | 2.3 | 10.4 |
| koi light | 0.06 | 2 | 0.05 | 0.6 | 0 | 8.1 | 45 | 2.0 | 9.0 |
| fuji dark | 5.72 | 32 | 0.58 | 1.0 | 0 | 11.3 | 51 | 3.3 | 19.6 |
| fuji light | 2.98 | 23 | 0.39 | 3.3 | 0 | 10.5 | 48 | 3.4 | 16.6 |
| wave dark | 0.66 | 58 | 0.61 | 8.7 | 26 | 10.1 | 59 | 2.9 | 12.0 |
| wave light | 0.57 | 43 | 0.44 | 6.2 | 3 | 9.9 | 58 | 2.9 | 12.4 |
| crane dark | | | | | | 11.3 | 86 | 2.6 | 14.5 |
| crane light | | | | | | 10.4 | 68 | 2.5 | 13.8 |

That is the floor for these three; a port cannot be expected to get below it. "Cells off" well above these rows means dots are wrong.
Fuji's page sets each dot a sixteenth of a pixel aside, which is why its pixel mean is higher. The other five were not measured
this way, and for crane only the logo was.

## Traps

- `Math.round(x)` is `(x + 0.5).floor()`; Rust's `round` differs for negative halves. `x|0` and `>>0` cut towards zero, `Math.imul` is
  `wrapping_mul`, `>>>` is a shift of `u32`.
- JavaScript counts in `f64` and rounds when it stores into a `Float32Array`. Do the same where a threshold follows. Bytes stored
  into image data are rounded and clamped, into a `Uint8Array` cut and wrapped.
- `sin(b * huge)` and the hash are sensitive: keep the page's order of operations there.
- almond and wave look up inks through a `Map` whose answer depends on the first colour that fell into a slot. `compare.py` opens the page
  afresh for every time, so starting each `draw` with an empty map, in the page's scan order, gives the same picture and keeps
  `draw` free of history.
- monet and glass write their name in by the running clock, not in `shot(t)`; `page.py` takes care of that. In Rust it is simply `t`:
  `intro = min(1, t / 0.95)` for monet, `intro = t` for glass.
- crane's `fat` is 1 at the size of the originals; leave it out.
- The dots are drawn some 20 to 25 times a second in a terminal: precompute in `new`, reuse buffers, and look at `show.py time`.
