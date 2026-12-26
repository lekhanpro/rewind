//! The living picture of the home screen as the interface sees it: which theme, where, its clock, and the mouse. The drawing happens on a
//! thread of its own, so a key never waits for it; `image` and `render` hand over the newest finished frame.

use crate::{
    Depth,
    gallery::{exists, look_of, name_scale, opens_at},
    kitty,
    print::{GRAIN, Grid, build, settle},
    scene::{Places, Scene, Shot, TILE, places},
};
use ratatui::{buffer::Buffer, layout::Rect};
use rustix::time::{ClockId, clock_gettime};
use rw_themes::{Look, Rgb};
use std::{
    sync::{
        Arc,
        mpsc::{Receiver, Sender, channel},
    },
    time::{Duration, Instant},
};

/// Pictures a second, and what it falls back to when the terminal or the processor cannot follow. 0 is a still.
const PACE: [f64; 5] = [20.0, 15.0, 10.0, 6.0, 0.0];
/// The slowest that still moves.
const SLOWEST: usize = PACE.len() - 2;
/// This much of one processor core at most.
const BUDGET: f64 = 0.2;
/// This much of the time between two pictures may pass until one is there. Beyond that, a busy machine would make them come unevenly.
const HASTE: f64 = 0.75;
/// Seconds until a faster pace is tried again. Twice as many every time that did not last.
const PATIENCE: (f64, f64) = (4.0, 64.0);
/// Seconds that only pass between two looks at the clock when everything stood still, such as a terminal that did not read.
const STUCK: f64 = 0.25;
/// The picture comes out of the page colour.
const DAWN: f64 = 0.35;
const MOVE: f64 = 0.75;
/// Pixels of the design to a column, and how many of them a second of the picture is when it is dragged.
const COLUMN: f64 = 9.6;
const SECOND: f64 = 110.0;

/// Called from the drawing thread when a frame is ready.
///
/// Without one, a frame is finished when `update` returns.
pub type Bell = Arc<dyn Fn() + Send + Sync>;

enum How {
    /// Real pixels, by shared memory or through the terminal line at half the size.
    Pixels {
        area: Rect,
        cell: (u16, u16),
        scaled: bool,
    },
    Letters(Depth),
}

enum Deed {
    Poke(f32, f32),
    Wake(f32, f32),
}

struct Job {
    shot: Shot,
    how: How,
    deeds: Vec<Deed>,
    /// Goes up when everything sent before is gone from the terminal.
    round: u64,
}

struct Done {
    round: u64,
    id: &'static str,
    shown: (Rect, f32),
    bytes: Vec<u8>,
    /// The pictures in the terminal once `bytes` are written.
    live: Vec<u32>,
    grid: Option<Grid>,
    /// Seconds of processor time, and by the clock.
    cost: f64,
    took: f64,
    /// Something the mouse did is still going on.
    alive: bool,
}

struct Drag {
    x: f32,
    at: Instant,
    moved: bool,
}

pub struct Panel {
    id: &'static str,
    dark: bool,
    still: bool,
    /// The time in the picture, how fast it goes, and when the theme appeared.
    t: f64,
    speed: f64,
    age: f64,
    now: f64,
    since: f64,
    pace: usize,
    /// When the pace last changed, and how long it stays.
    paced: f64,
    patience: f64,
    /// The last change made it faster.
    rose: bool,
    late: u32,
    /// What a picture takes lately: seconds of processor time, and by the clock.
    cost: f64,
    took: f64,
    /// The same by the clock while everything moves or fades, which is more work, and whether that is so in the picture asked for.
    took_moving: f64,
    moving: bool,
    gallery: bool,
    /// On the way between the layouts: from 0, the centre, to 1.
    shift: f64,
    term: (u16, u16),
    cell: Option<(u16, u16)>,
    prompt: Rect,
    glass: Rect,
    leaving: Option<(Rgb, Rgb, f32)>,
    /// Where the prompt is in the newest frame, and how far that is on its way out.
    shown: (Rect, f32),
    light: (f32, f32, f32),
    pointer: bool,
    wake: Option<(f32, f32)>,
    drag: Option<Drag>,
    deeds: Vec<Deed>,
    alive: bool,
    depth: Depth,
    asked: Option<Shot>,
    pending: bool,
    /// A frame came that the interface has to make room for.
    fresh: bool,
    round: u64,
    live: Vec<u32>,
    ready: Option<Vec<u8>>,
    grid: Option<(&'static str, Grid)>,
    jobs: Sender<Job>,
    done: Receiver<Done>,
    bell: Option<Bell>,
}

fn known(id: &str) -> &'static str {
    rw_themes::THEMES
        .iter()
        .find(|t| t.0 == id)
        .map_or("koi", |t| t.0)
}

impl Panel {
    pub fn new(id: &str, dark: bool, reduced_motion: bool, bell: Option<Bell>) -> Self {
        let (jobs, todo) = channel();
        let (tell, done) = channel();
        let ring = bell.clone();
        let run = move || work(&todo, &tell, ring.as_ref());
        // Without a thread there is no picture, and nothing else is missing.
        let _ = std::thread::Builder::new()
            .name("picture".into())
            .spawn(run);
        kitty::tidy();
        let id = known(id);
        Self {
            id,
            dark,
            still: reduced_motion,
            t: opens_at(id),
            speed: 1.0,
            age: 0.0,
            now: 0.0,
            since: 0.0,
            pace: 0,
            paced: 0.0,
            patience: PATIENCE.0,
            rose: false,
            late: 0,
            cost: 0.0,
            took: 0.0,
            took_moving: 0.0,
            moving: false,
            gallery: false,
            shift: 0.0,
            term: (0, 0),
            cell: None,
            prompt: Rect::ZERO,
            glass: Rect::ZERO,
            shown: (Rect::ZERO, 0.0),
            leaving: None,
            light: (0.0, 0.0, 0.0),
            pointer: false,
            wake: None,
            drag: None,
            deeds: vec![],
            alive: false,
            depth: Depth::True,
            asked: None,
            pending: false,
            fresh: false,
            round: 0,
            live: vec![],
            ready: None,
            grid: None,
            jobs,
            done,
            bell,
        }
    }

    pub fn id(&self) -> &'static str {
        self.id
    }

    pub fn look(&self) -> Look {
        look_of(self.id, self.dark)
    }

    /// Another theme, or the other version of this one.
    pub fn choose(&mut self, id: &str, dark: bool) {
        if id != self.id && exists(id) {
            self.id = known(id);
            (self.t, self.age, self.speed) = (opens_at(self.id), 0.0, 1.0);
            (self.pace, self.late, self.cost, self.took) = (0, 0, 0.0, 0.0);
        }
        self.dark = dark;
    }

    pub fn gallery(&self) -> bool {
        self.gallery
    }

    /// The other layout. It moves there, unless it has not been seen yet or nothing is to move.
    pub fn set_gallery(&mut self, on: bool) {
        self.gallery = on;
        if self.still || self.asked.is_none() {
            self.shift = on as u8 as f64;
        }
    }

    fn eased(&self) -> f32 {
        let u = self.shift as f32;
        if u < 0.5 {
            4.0 * u * u * u
        } else {
            1.0 - (2.0 - 2.0 * u).powi(3) / 2.0
        }
    }

    /// Whether the move between the layouts is going on.
    pub fn shifting(&self) -> bool {
        self.shift != self.gallery as u8 as f64
    }

    /// Where everything stands now, with a prompt of so many rows.
    pub fn arrange(
        &mut self,
        term: (u16, u16),
        cell: Option<(u16, u16)>,
        depth: Depth,
        prompt: u16,
    ) -> Rect {
        (self.term, self.cell, self.depth) = (term, cell, depth);
        let p = self.places(prompt);
        (self.prompt, self.glass) = (p.prompt, p.prompt);
        if self.cell.is_some()
            && self.visible()
            && self.shown.0.height == prompt
            && self.leaving.is_none()
        {
            // The text moves together with the glass, which is a frame behind.
            return self.shown.0;
        }
        p.prompt
    }

    /// Something hangs on the prompt, such as a list. The glass reaches around both.
    pub fn stretch(&mut self, with: Rect) {
        self.glass = self.glass.union(with);
    }

    fn places(&self, prompt: u16) -> Places {
        let cell = self.cell.unwrap_or((10, 20));
        let of = |gallery| places(self.term, cell, prompt, gallery);
        let mut middle = of(false);
        middle.name.1 *= name_scale(self.id);
        middle.between(of(true), self.eased())
    }

    /// On the way to the conversation: the prompt is at `prompt`, the rest fades to `ground` and the glass turns into a strip of `fill`.
    /// Returns how far the newest frame is, so that the text can go along.
    pub fn leave(&mut self, prompt: Rect, ground: Rgb, fill: Rgb, k: f32) -> f32 {
        let first = self.leaving.is_none();
        (self.prompt, self.glass) = (prompt, prompt);
        self.leaving = Some((ground, fill, k));
        if self.cell.is_none() || !self.visible() {
            k
        } else if first {
            0.0
        } else {
            self.shown.1
        }
    }

    fn shot(&self) -> Shot {
        let real = self.cell.unwrap_or((10, 20));
        let mut places = self.places(self.prompt.height);
        places.prompt = self.prompt;
        let cell = match self.cell {
            Some(c) if kitty::shared_memory() => c,
            // The line to the terminal is slow, so it gets half the pixels and makes them larger itself.
            Some(c) if c.1 >= 14 => ((c.0 / 2).max(1), (c.1 / 2).max(1)),
            Some(c) => c,
            None => GRAIN,
        };
        let (kx, ky) = (cell.0 as f32 / real.0 as f32, cell.1 as f32 / real.1 as f32);
        if (kx, ky) != (1.0, 1.0) {
            places.view.pitch *= ky;
            // A pixel here is square, or as good as.
            let middle = self.term.0 as f32 * cell.0 as f32 / 2.0;
            places.view.x = middle - places.view.pitch * rw_themes::W as f32 / 2.0;
            places.view.y *= ky;
            places.name = (places.name.0 * ky, places.name.1 * ky);
        }
        let look = self.look();
        let dawn = 1.0 - (self.age / DAWN).min(1.0) as f32;
        let fade = self
            .leaving
            .or((dawn > 0.0 && !self.still && self.cell.is_some())
                .then_some((look.page, look.field, dawn)));
        Shot {
            id: self.id,
            dark: self.dark,
            t: self.t,
            age: if self.still { 60.0 } else { self.age },
            now: self.now,
            term: self.term,
            cell,
            places,
            glass: self.glass,
            gallery: self.eased(),
            pixels: self.cell.is_some(),
            light: self.light,
            fade,
        }
    }

    /// `awake`: somebody is likely to look at it. Otherwise it rests as it is.
    pub fn tick(&mut self, dt: Duration, awake: bool) {
        self.hear();
        let dt = dt.as_secs_f64();
        // After a long sleep nothing jumps, least of all the picture: it goes on with the step it would have made.
        let step = dt.min(STUCK);
        let stride = if dt > STUCK { PACE[0].recip() } else { dt };
        self.age += step;
        if self.shifting() {
            let by = step / MOVE;
            self.shift = if self.gallery {
                (self.shift + by).min(1.0)
            } else {
                (self.shift - by).max(0.0)
            };
        }
        if !awake {
            return;
        }
        self.now += step;
        self.since += dt;
        if self.drag.is_some() {
            self.speed *= 0.02f64.powf(step);
        } else {
            self.speed += (1.0 - self.speed) * (step * 1.6).min(1.0);
            if (self.speed - 1.0).abs() < 0.01 {
                self.speed = 1.0;
            }
            if !self.still || self.speed != 1.0 {
                self.t += (self.speed - self.still as u8 as f64) * stride;
            }
        }
        let to = if self.pointer { 0.75 } else { 0.0 };
        self.light.2 += (to - self.light.2) * (step as f32 * 4.0).min(1.0);
    }

    fn hear(&mut self) {
        while let Ok(d) = self.done.try_recv() {
            self.pending = false;
            if d.round != self.round {
                continue;
            }
            self.alive = d.alive;
            self.fresh |= self.shown.0 != d.shown.0;
            self.shown = d.shown;
            // The first frame of a theme includes making it.
            if self.moving {
                self.took_moving += 0.25 * (d.took.min(0.05) - self.took_moving);
            } else if self.age > 1.0 {
                self.cost += 0.08 * (d.cost - self.cost);
                // One that got stuck says nothing about the next. Many of them add up all the same.
                self.took += 0.08 * (d.took.min(STUCK) - self.took);
            }
            if let Some(g) = d.grid {
                self.grid = Some((d.id, g));
                self.fresh = true;
            }
            if !d.bytes.is_empty() {
                // One that was never written goes first, because the next builds on it.
                self.ready.get_or_insert_default().extend(d.bytes);
            }
            self.fresh |= self.live.is_empty() && !d.live.is_empty();
            self.live = d.live;
        }
    }

    fn moves(&self) -> bool {
        PACE[self.pace] > 0.0 && (!self.still || self.alive || self.speed != 1.0)
    }

    /// Asks for the next frame if it is time for one. Call it after everything has been arranged.
    pub fn update(&mut self, awake: bool) {
        self.hear();
        if self.pending || self.term.0 == 0 || self.depth == Depth::None {
            return;
        }
        let shot = self.shot();
        // What the user does shows at once; the clock alone has its own pace.
        let same = self.asked.as_ref().is_some_and(|a| {
            let (t, age, now, light) = (a.t, a.age, a.now, a.light);
            Shot {
                t,
                age,
                now,
                light,
                ..shot.clone()
            } == *a
        });
        let every = PACE[self.pace].max(1.0).recip();
        let due = awake && self.moves() && self.since >= every - 0.002;
        let scrubbed = self.asked.as_ref().is_some_and(|a| a.t != shot.t)
            && self.drag.is_some()
            && self.since > 0.045;
        if same && !due && !scrubbed && self.deeds.is_empty() {
            return;
        }
        if due {
            // Coming back much too late, again and again, means that writing takes too long.
            self.late = if self.since > 3.0 * every {
                self.late + 2
            } else {
                self.late.saturating_sub(1)
            };
            self.set_pace(match self.cell {
                Some(_) if kitty::shared_memory() => 0,
                Some(_) => SLOWEST,
                None => 2,
            });
            // The next one comes when it would have come, or the steps would add up to a stutter. That also goes for one that was a
            // little early: at 20 a second each stays for three pictures of a usual screen, and not now and then for two.
            self.since = if self.since < 2.0 * every {
                self.since - every
            } else {
                0.0
            };
        } else {
            self.since = 0.0;
        }
        let how = match self.cell {
            Some(cell) => {
                if !kitty::shared_memory() {
                    // Every frame goes through the terminal's line, which may be a network.
                    self.pace = self.pace.max(SLOWEST);
                }
                How::Pixels {
                    area: Rect::new(0, 0, self.term.0, self.term.1),
                    cell,
                    scaled: shot.cell != cell,
                }
            }
            None => {
                self.pace = self.pace.max(2);
                How::Letters(self.depth)
            }
        };
        let deeds = std::mem::take(&mut self.deeds);
        self.asked = Some(shot.clone());
        self.moving = self.moves_all();
        self.pending = self
            .jobs
            .send(Job {
                shot,
                how,
                deeds,
                round: self.round,
            })
            .is_ok();
        if self.bell.is_none() {
            // Nobody will say when it is ready, so it is ready when this returns.
            self.wait();
        }
    }

    /// Everything is on its way somewhere, not only what is alive in the picture.
    fn moves_all(&self) -> bool {
        self.shifting() || self.leaving.is_some() || (self.age < DAWN && !self.still)
    }

    /// Slower when a picture costs too much or the machine is too busy to have them in time: a steady lower rate looks better than one that
    /// stumbles. Faster again when there is room, but not for a moment only, and never faster than `least`.
    fn set_pace(&mut self, least: usize) {
        let fits = |pace: f64, share: f64| {
            self.cost * pace <= BUDGET * share && self.took * pace <= HASTE * share
        };
        // The first pictures include making the theme.
        if self.late > 16 || (!fits(PACE[self.pace], 1.0) && self.age > 2.0 && self.pace < SLOWEST)
        {
            if std::mem::take(&mut self.rose) {
                self.patience = (self.patience * 2.0).min(PATIENCE.1);
            }
            self.pace += 1;
            (self.late, self.paced) = (0, self.now);
            return;
        }
        if self.pace > least
            && self.late == 0
            && self.now > self.paced + self.patience
            && fits(PACE[self.pace - 1], 0.85)
        {
            self.pace -= 1;
            (self.rose, self.paced) = (true, self.now);
        } else if self.rose && self.now > self.paced + PATIENCE.1 {
            // It lasted.
            (self.rose, self.patience) = (false, PATIENCE.0);
        }
    }

    /// When to call `tick` next. None: nothing will change by itself, or the bell will ring.
    pub fn next_frame(&self, awake: bool) -> Option<Duration> {
        if self.pending || self.depth == Depth::None || self.term.0 == 0 {
            return None;
        }
        if self.moves_all() || !self.deeds.is_empty() {
            // As often as they are done in time, with a little to spare.
            return Some(Duration::from_secs_f64(
                (self.took_moving / HASTE).clamp(0.016, 0.05),
            ));
        }
        let every = PACE[self.pace].max(1.0).recip();
        (awake && self.moves()).then(|| Duration::from_secs_f64((every - self.since).max(0.001)))
    }

    fn wait(&mut self) {
        let end = Instant::now() + Duration::from_secs(20);
        while self.pending && Instant::now() < end {
            std::thread::sleep(Duration::from_micros(200));
            self.hear();
        }
    }

    /// The picture is there, so the cells over it can be left bare. Until then they have the colour of the page.
    pub fn visible(&self) -> bool {
        match self.cell {
            Some(_) => !self.live.is_empty(),
            None => self.grid.as_ref().is_some_and(|g| g.0 == self.id),
        }
    }

    /// Whether the text around the picture has to be drawn again for the newest frame. Asking resets it.
    pub fn fresh(&mut self) -> bool {
        self.hear();
        std::mem::take(&mut self.fresh)
    }

    /// Something new for the terminal has been drawn.
    pub fn ready(&mut self) -> bool {
        self.hear();
        self.ready.is_some()
    }

    /// The bytes that bring the terminal up to date. The cells over the picture must have no background; anything with one covers it.
    ///
    /// Only what was known when the text was arranged. A frame that came since would show the glass in another place than its text; the
    /// bell has rung for it, and it goes out with the next update.
    pub fn image(&mut self) -> Vec<u8> {
        self.ready.take().unwrap_or_default()
    }

    /// The picture in characters, behind whatever is drawn after it. Before the first frame, the page alone.
    pub fn render(&mut self, area: Rect, buf: &mut Buffer) {
        self.hear();
        if let Some((_, g)) = self.grid.as_ref().filter(|g| g.0 == self.id) {
            g.draw(area, buf);
        }
    }

    /// The bytes that take it off the screen and out of the terminal's memory. Also needed after the screen was wiped, so that it is sent again.
    pub fn clear(&mut self) -> Vec<u8> {
        self.hear();
        let mut out = kitty::Out::new();
        // Pictures that were drawn but never written are not in the terminal; deleting them does no harm.
        for id in self.live.drain(..) {
            out.delete(id);
        }
        let mut bytes = self.ready.take().unwrap_or_default();
        bytes.extend(out.done());
        self.round += 1;
        (self.asked, self.grid) = (None, None);
        bytes
    }

    // ------------------------------------------------------------ the mouse, in character cells

    /// The button went down on the picture.
    pub fn press(&mut self, x: u16) {
        self.drag = Some(Drag {
            x: x as f32,
            at: Instant::now(),
            moved: false,
        });
    }

    /// The pointer moved, with the button down or without.
    pub fn point(&mut self, x: u16, y: u16) {
        self.pointer = true;
        (self.light.0, self.light.1) = (x as f32 + 0.5, y as f32 + 0.5);
        if let Some(d) = &mut self.drag {
            // Left runs the picture back, right runs it on.
            let by = (x as f32 - d.x) as f64 * COLUMN / SECOND;
            if by == 0.0 {
                return;
            }
            let took = d.at.elapsed().as_secs_f64().max(0.008);
            *d = Drag {
                x: x as f32,
                at: Instant::now(),
                moved: true,
            };
            self.t += by;
            self.speed = (by / took).clamp(-9.0, 9.0);
            return;
        }
        let far = |w: (f32, f32)| ((x as f32 - w.0) * 0.5).hypot(y as f32 - w.1) > 6.0;
        if !self.still && self.wake.is_none_or(far) {
            self.wake = Some((x as f32, y as f32));
            self.deed(Deed::Wake(x as f32 + 0.5, y as f32 + 0.5));
        }
    }

    /// A press that did not move is a click.
    pub fn release(&mut self, x: u16, y: u16) {
        let Some(d) = self.drag.take() else { return };
        if !d.moved {
            self.deed(Deed::Poke(x as f32 + 0.5, y as f32 + 0.5));
        } else if d.at.elapsed() > Duration::from_millis(120) {
            // Held still before letting go.
            self.speed = 0.0;
        }
    }

    /// The pointer went somewhere else.
    pub fn away(&mut self) {
        self.pointer = false;
        self.drag = None;
    }

    pub fn wheel(&mut self, up: bool) {
        self.t += if up { -0.3 } else { 0.3 };
        self.speed = (self.speed + if up { -1.2 } else { 0.8 }).clamp(-9.0, 9.0);
    }

    fn deed(&mut self, d: Deed) {
        // Nobody can see the hundredth ring.
        if self.deeds.len() < 8 {
            self.deeds.push(d);
        }
    }
}

// ---------------------------------------------------------------- the thread

/// Processor time of this thread in seconds. A busy machine makes a frame take longer, not cost more.
fn worked() -> f64 {
    let t = clock_gettime(ClockId::ThreadCPUTime);
    t.tv_sec as f64 + t.tv_nsec as f64 / 1e9
}

fn work(jobs: &Receiver<Job>, tell: &Sender<Done>, bell: Option<&Bell>) {
    let mut scene = Scene::default();
    let mut ids: Vec<u32> = vec![];
    let mut round = 0;
    let mut letters = rw_themes::Image::new(0, 0, [0; 3]);
    let mut of = None;
    while let Ok(job) = jobs.recv() {
        let (begin, started) = (worked(), Instant::now());
        if job.round != round {
            round = job.round;
            ids.clear();
        }
        let s = &job.shot;
        for d in &job.deeds {
            let (cw, ch) = (s.cell.0 as f32, s.cell.1 as f32);
            match *d {
                Deed::Poke(x, y) => {
                    let (x, y) = s.places.view.cell(x * cw, y * ch);
                    scene.poke(s.id, s.dark, x, y, s.now);
                }
                Deed::Wake(x, y) => {
                    let (x, y) = s.places.view.cell(x * cw, y * ch);
                    scene.touch.wake(s.id, x, y, s.now);
                }
            }
        }
        scene.draw(s);
        let mut done = Done {
            round,
            id: s.id,
            shown: (s.places.prompt, s.fade.map_or(0.0, |f| f.2)),
            bytes: vec![],
            live: vec![],
            grid: None,
            cost: 0.0,
            took: 0.0,
            alive: scene.touch.alive(),
        };
        match job.how {
            How::Letters(depth) => {
                if of.replace((s.id, s.dark, s.places)) != Some((s.id, s.dark, s.places)) {
                    letters.px.clear();
                }
                settle(&scene.out, &mut letters);
                done.grid = Some(build(&letters, &scene.braille, s.term.0, depth));
            }
            How::Pixels { area, cell, scaled } => {
                done.bytes = send(&mut scene, &mut ids, area, cell, scaled);
                done.live = ids.iter().copied().filter(|&i| i != 0).collect();
            }
        }
        done.cost = worked() - begin;
        done.took = started.elapsed().as_secs_f64();
        if tell.send(done).is_err() {
            break;
        }
        if let Some(b) = bell {
            b();
        }
    }
}

/// The tiles that changed, each as a new picture, up before the old one goes.
fn send(
    scene: &mut Scene,
    ids: &mut Vec<u32>,
    area: Rect,
    cell: (u16, u16),
    scaled: bool,
) -> Vec<u8> {
    let mut out = kitty::Out::new();
    let n = scene.tiles.dirty.len();
    if ids.len() != n {
        for id in ids.drain(..).filter(|&i| i != 0) {
            out.delete(id);
        }
        ids.resize(n, 0);
    }
    for (i, id) in ids.iter_mut().enumerate() {
        if !std::mem::take(&mut scene.tiles.dirty[i]) && *id != 0 {
            continue;
        }
        let (tiles, img) = (&scene.tiles, scene.piece(i));
        let (x, y, w, h) = tiles.rect(i, img);
        let (cx, cy) = (
            (i % tiles.across) as u16 * TILE.0,
            (i / tiles.across) as u16 * TILE.1,
        );
        let mut at = kitty::Spot::new(
            area,
            cell,
            cx as u32 * cell.0 as u32,
            cy as u32 * cell.1 as u32,
        );
        if scaled {
            at = at.over(TILE.0.min(area.width - cx), TILE.1.min(area.height - cy));
        }
        let old = std::mem::replace(id, kitty::new_id());
        let part = kitty::Data::Rgb {
            px: &img.px[(y * img.w + x) * 3..],
            line: img.w * 3,
        };
        out.send(*id, part, w as u32, h as u32, at);
        if old != 0 {
            out.delete(old);
        }
    }
    out.done()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Asks for pictures for so many seconds, each of which takes `took` of the clock and `cost` of a processor. Returns the paces there were.
    fn paces(p: &mut Panel, seconds: f64, took: f64, cost: f64) -> Vec<usize> {
        let end = p.now + seconds;
        let mut seen = vec![p.pace];
        (p.took, p.cost, p.age) = (took, cost, 10.0);
        while p.now < end {
            p.now += PACE[p.pace].recip();
            p.set_pace(0);
            if seen.last() != Some(&p.pace) {
                seen.push(p.pace);
            }
        }
        seen
    }

    #[test]
    fn a_busy_machine_gets_a_steady_lower_rate() {
        let mut p = Panel::new("koi", true, false, None);
        assert_eq!(paces(&mut p, 20.0, 0.02, 0.009), [0], "it is quick enough");
        // Too slow by the clock for 20 and 15 a second, though it costs no more.
        assert_eq!(paces(&mut p, 60.0, 0.07, 0.009), [0, 1, 2], "it settles");
        // A slower processor: twice the cost is half the pictures.
        assert_eq!(paces(&mut p, 60.0, 0.02, 0.018), [2]);
        assert_eq!(paces(&mut p, 30.0, 0.02, 0.008), [2, 1, 0], "it recovers");
        // Quick and slow in turns: every try takes longer to come.
        let mut changes = 0;
        for _ in 0..60 {
            changes += paces(&mut p, 5.0, 0.07, 0.009).len() - 1;
            changes += paces(&mut p, 5.0, 0.01, 0.005).len() - 1;
        }
        assert!(changes < 30, "{changes} changes in ten minutes");
    }

    #[test]
    fn after_a_standstill_it_goes_on_as_before() {
        kitty::set(false, false);
        let mut p = Panel::new("koi", true, false, None);
        let t = p.t;
        p.tick(Duration::from_secs(8), true);
        assert!((p.t - t - 0.05).abs() < 1e-9, "{}", p.t - t);
        // The one frame that was on its way took all that time.
        let done = |p: &mut Panel, took| {
            let (tell, done) = channel();
            p.done = done;
            let shown = (Rect::ZERO, 0.0);
            let d = Done {
                round: 0,
                id: "koi",
                shown,
                bytes: vec![],
                live: vec![],
                grid: None,
                cost: 0.008,
                took,
                alive: false,
            };
            tell.send(d).unwrap();
            p.hear();
            p.set_pace(0);
        };
        (p.age, p.now, p.cost, p.took) = (10.0, 10.0, 0.008, 0.01);
        done(&mut p, 8.0);
        assert_eq!(p.pace, 0);
        (0..20).for_each(|_| done(&mut p, 8.0));
        assert!(p.pace > 0, "always late is another thing");
    }

    #[test]
    fn frames_keep_their_time() {
        kitty::set(false, false);
        let mut p = Panel::new("neurons", true, false, None);
        let mut asked = 0;
        for _ in 0..20_000 {
            p.arrange((40, 12), None, Depth::True, 4);
            p.tick(Duration::from_millis(1), true);
            let was = p.asked.as_ref().map(|a| a.t);
            p.update(true);
            (p.pace, p.cost, p.took) = (2, 0.0, 0.0);
            asked += (p.asked.as_ref().map(|a| a.t) != was) as u32;
        }
        // Twenty seconds at ten a second, and the first one.
        assert!((200..=202).contains(&asked), "{asked}");
    }

    #[test]
    fn a_frame_that_comes_while_the_text_is_drawn_waits_for_its_text() {
        kitty::set(false, false);
        let (rung, heard) = channel();
        let mut p = Panel::new(
            "koi",
            true,
            false,
            Some(Arc::new(move || rung.send(()).unwrap_or_default())),
        );
        let wait = || heard.recv_timeout(Duration::from_secs(60)).unwrap();
        let turn = |p: &mut Panel, ms| {
            let at = p.arrange((80, 24), Some((8, 16)), Depth::True, 4);
            p.tick(Duration::from_millis(ms), true);
            p.update(true);
            at
        };
        turn(&mut p, 0);
        wait();
        let before = turn(&mut p, 10);
        assert!(!p.image().is_empty());
        p.set_gallery(true);
        wait();
        // Everything of the move at once, so that the next frame has the prompt somewhere else.
        (0..4).for_each(|_| p.tick(Duration::from_millis(250), true));
        p.arrange((80, 24), Some((8, 16)), Depth::True, 4);
        p.update(true);
        p.image();
        let text = p.arrange((80, 24), Some((8, 16)), Depth::True, 4);
        wait();
        assert_eq!(text, before);
        assert!(p.image().is_empty(), "the glass left without its text");
        assert!(p.fresh(), "the text is told");
        assert_ne!(p.arrange((80, 24), Some((8, 16)), Depth::True, 4), text);
        assert!(!p.image().is_empty(), "and they go together");
    }
}
