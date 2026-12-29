//! What a camera's picture usually looks like, and when it stops looking like that (card 8b4c86eb).
//!
//! The picture is a small luma entry cut into cells. Each cell learns its own level and how far it usually strays from
//! it, and is surprised only by what is far for IT: a flickering screen or a noisy corner is as quiet as a wall once it
//! is known. Nothing here is a tuned threshold. Two choices are made, and said:
//! - [`FALSE_PER_HOUR`]: how often a camera watching nothing may cry wolf. How far a cell must stray follows from it,
//!   from how many cells there are and how many entries come a second;
//! - [`USUAL_SECONDS`]: how far back "usual" reaches.
//!
//! What every cell shares (the median change) is taken out before a cell is judged and is judged by itself: it can be
//! the light, the camera's exposure, the camera moving or something over the lens, and this does not guess which.
//!
//! It says WHEN to look and where. It never says two pictures are the same, and it sees luma alone: a change of colour
//! at one brightness passes it by.

use std::num::NonZeroU8;

/// The cells along a picture's longer edge: one is about a face across a room, whatever the entry's resolution.
const ACROSS: usize = 10;
/// The least pixels a cell is wide: a picture under `ACROSS` of these is cut into fewer cells, never into noisier ones.
const CELL_PIXELS: usize = 8;
/// How often a camera watching nothing may say that something changed.
const FALSE_PER_HOUR: f64 = 1.0;
/// How much of its past a cell calls usual.
const USUAL_SECONDS: f64 = 60.0;
/// One step of 8-bit luma: a cell's mean cannot be known to stray less than its pixels can say.
const STEP: f64 = 1.0;

/// A running level and spread over at most `memory` samples: the plain mean until it holds that many.
#[derive(Debug, Clone, Copy, Default)]
struct Usual {
    samples: f64,
    level: f64,
    variance: f64,
}

impl Usual {
    fn observe(&mut self, value: f64, memory: f64) {
        self.samples = (self.samples + 1.0).min(memory);
        let weight = 1.0 / self.samples;
        let miss = value - self.level;
        self.level += weight * miss;
        self.variance = (1.0 - weight) * (self.variance + weight * miss * miss);
    }

    /// Whether `value` strays from its level by more than `far` of its usual spreads.
    fn strays(&self, value: f64, far: f64) -> bool {
        let miss = value - self.level;
        miss * miss > far * far * self.variance.max(STEP * STEP)
    }
}

/// A part of the picture, each edge as a share of its width or height, upright.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Region {
    pub left: f32,
    pub top: f32,
    pub right: f32,
    pub bottom: f32,
}

/// Where a change is.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Extent {
    /// These cells changed and the rest did not.
    Part(Region),
    /// Every cell changed alike. Light, exposure, the camera moving, the lens covered: not told apart here.
    Shared,
}

/// What an entry was, against what is usual.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Change {
    /// The camera published a full view. No motion or classification is implied.
    Frame,
    Began(Extent),
    /// The picture keeps to one level and spread again, the old or a new one, and that is its usual now.
    Settled,
}

#[derive(Debug)]
enum Phase {
    /// Too little seen to call anything unusual.
    Learning,
    Quiet,
    /// Something began. Each cell over the stretch of entries now passing, and over the stretch before it: two in a row
    /// that agree are a picture that keeps to something, a level it holds or a flicker it repeats.
    Changing { passing: Vec<Usual>, before: Option<Vec<Usual>> },
}

/// One edge of the picture, cut into cells of nearly equal whole pixels.
#[derive(Debug, Clone, Copy)]
struct Cut {
    pixels: usize,
    cells: usize,
}

impl Cut {
    /// `pixels` in the nearest count of cells `side` wide, at least one.
    fn of(pixels: usize, side: f64) -> Self {
        Self { pixels, cells: (pixels as f64 / side).round().max(1.0) as usize }
    }

    /// The pixel cell `index` begins at.
    fn edge(&self, index: usize) -> usize {
        index * self.pixels / self.cells
    }

    /// Where cell `index` begins, as a share of the edge.
    fn share(&self, index: usize) -> f32 {
        index as f32 / self.cells as f32
    }
}

/// One camera's picture as it usually is. A new opening or generation of the camera is a new scene.
#[derive(Debug)]
pub struct Scene {
    /// The width and height it was learned at. Every later size is held to this one, never to the last: small steps that
    /// each pass would walk 4:3 into 16:9 (Codex on #6685).
    shape: (f64, f64),
    across: Cut,
    down: Cut,
    cells: Vec<Usual>,
    shared: Usual,
    phase: Phase,
    /// How many of its spreads a cell strays before it is unusual.
    far: f64,
    /// The samples "usual" remembers.
    memory: f64,
    /// The samples of one stretch: how many are seen before anything is judged.
    settles: f64,
    per_second: NonZeroU8,
    now: Vec<f64>,
    moves: Vec<f64>,
}

impl Scene {
    /// A camera whose entries are `width` by `height`, about `per_second` of them, `slots` kept.
    pub fn new(width: u16, height: u16, per_second: NonZeroU8, slots: u16) -> Self {
        let longest = usize::from(width.max(height));
        // a cell is square: as wide as the longer edge's
        let side = longest as f64 / (longest / CELL_PIXELS).clamp(1, ACROSS) as f64;
        let (across, down) = (Cut::of(width.into(), side), Cut::of(height.into(), side));
        let cells = across.cells * down.cells;
        let memory = USUAL_SECONDS * f64::from(per_second.get());
        // Gaussian tail: each cell and the share they have in common judged at every entry of an hour
        let judged = (cells + 1) as f64 * f64::from(per_second.get()) * 3_600.0 / FALSE_PER_HOUR;
        Self {
            shape: (width.into(), height.into()),
            across,
            down,
            cells: vec![Usual::default(); cells],
            shared: Usual::default(),
            phase: Phase::Learning,
            far: (2.0 * judged.ln()).sqrt(),
            memory,
            settles: f64::from(slots).min(memory),
            per_second,
            now: vec![0.0; cells],
            moves: Vec::with_capacity(cells),
        }
    }

    /// About how many entries a second it was made for.
    pub fn per_second(&self) -> NonZeroU8 {
        self.per_second
    }

    /// Whether entries of `width` by `height` are this picture at another resolution, and if so the size `see` takes from
    /// now on: a sender lowers and raises its resolution mid-call (WebRTC judges it every 60 frames), and a cell is a share
    /// of the picture, so what is usual for it holds. The same shape is one whose edges fall within half a cell of these.
    pub fn takes(&mut self, width: u16, height: u16) -> bool {
        let (width, height) = (usize::from(width), usize::from(height));
        let edge = self.shape.1 * width as f64 / self.shape.0;
        let same = width >= self.across.cells && height >= self.down.cells && (edge - height as f64).abs() * self.down.cells as f64 * 2.0 < edge;
        if same {
            (self.across.pixels, self.down.pixels) = (width, height);
        }
        same
    }

    /// The next entry, tight rows of `width` bytes. `None` when it says nothing new, or is not an entry of this size.
    pub fn see(&mut self, luma: &[u8]) -> Option<Change> {
        if luma.len() != self.across.pixels * self.down.pixels || luma.is_empty() {
            return None;
        }
        self.reduce(luma);
        let shared = self.shared_move();
        let (far, memory, settles) = (self.far, self.memory, self.settles);
        match &mut self.phase {
            Phase::Learning => {
                self.learn(shared);
                if self.shared.samples >= settles {
                    self.phase = Phase::Quiet;
                }
                None
            }
            Phase::Quiet => {
                let extent = if self.shared.strays(shared, far) { Some(Extent::Shared) } else { self.strayed(shared).map(Extent::Part) };
                let Some(extent) = extent else {
                    self.learn(shared);
                    return None;
                };
                let mut passing = vec![Usual::default(); self.cells.len()];
                observe_all(&mut passing, &self.now, memory);
                self.phase = Phase::Changing { passing, before: None };
                Some(Change::Began(extent))
            }
            Phase::Changing { passing, before } => {
                observe_all(passing, &self.now, memory);
                if passing.first().is_none_or(|cell| cell.samples < settles) {
                    return None;
                }
                let agrees = before.as_ref().is_some_and(|before| before.iter().zip(passing.iter()).all(|(then, now)| !then.strays(now.level, far)));
                let stretch = std::mem::take(passing);
                if !agrees {
                    *passing = vec![Usual::default(); stretch.len()];
                    *before = Some(stretch);
                    return None;
                }
                self.cells = stretch;
                self.phase = Phase::Quiet;
                Some(Change::Settled)
            }
        }
    }

    /// Each cell's mean, into `now`: one pass over the entry where it lies.
    fn reduce(&mut self, luma: &[u8]) {
        for row in 0..self.down.cells {
            let (top, bottom) = (self.down.edge(row), self.down.edge(row + 1));
            for column in 0..self.across.cells {
                let (left, right) = (self.across.edge(column), self.across.edge(column + 1));
                let lines = luma[top * self.across.pixels..bottom * self.across.pixels].chunks_exact(self.across.pixels);
                let sum: u64 = lines.map(|line| u64::from(line[left..right].iter().map(|&p| u32::from(p)).sum::<u32>())).sum();
                self.now[row * self.across.cells + column] = sum as f64 / ((bottom - top) * (right - left)) as f64;
            }
        }
    }

    /// The change every cell shares: the median of how far each is from its level.
    fn shared_move(&mut self) -> f64 {
        self.moves.clear();
        self.moves.extend(self.cells.iter().zip(&self.now).map(|(usual, value)| value - usual.level));
        let middle = self.moves.len() / 2;
        *self.moves.select_nth_unstable_by(middle, f64::total_cmp).1
    }

    /// The box around every cell that strays once `shared` is taken out.
    fn strayed(&self, shared: f64) -> Option<Region> {
        let mut found: Option<(usize, usize, usize, usize)> = None;
        for (at, (usual, value)) in self.cells.iter().zip(&self.now).enumerate() {
            if usual.strays(value - shared, self.far) {
                let (column, row) = (at % self.across.cells, at / self.across.cells);
                found = Some(match found {
                    None => (column, row, column, row),
                    Some((l, t, r, b)) => (l.min(column), t.min(row), r.max(column), b.max(row)),
                });
            }
        }
        found.map(|(l, t, r, b)| Region { left: self.across.share(l), top: self.down.share(t), right: self.across.share(r + 1), bottom: self.down.share(b + 1) })
    }

    fn learn(&mut self, shared: f64) {
        self.shared.observe(shared, self.memory);
        observe_all(&mut self.cells, &self.now, self.memory);
    }
}

fn observe_all(cells: &mut [Usual], now: &[f64], memory: f64) {
    for (usual, &value) in cells.iter_mut().zip(now) {
        usual.observe(value, memory);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const WIDE: usize = 80;
    const HIGH: usize = 45;

    /// A room: a gradient with pixel noise of about `noise` luma steps, seeded, `draw` painted over it.
    struct Room {
        seed: u64,
        noise: f64,
    }

    impl Room {
        fn roll(&mut self) -> f64 {
            // splitmix64, two draws to one normal value (Box-Muller)
            let mut unit = || {
                self.seed = self.seed.wrapping_add(0x9E37_79B9_7F4A_7C15);
                let mut z = self.seed;
                z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
                z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
                ((z ^ (z >> 31)) >> 11) as f64 / (1u64 << 53) as f64
            };
            let (a, b) = (unit().max(f64::MIN_POSITIVE), unit());
            (-2.0 * a.ln()).sqrt() * (std::f64::consts::TAU * b).cos()
        }

        fn entry(&mut self, draw: impl Fn(usize, usize) -> f64) -> Vec<u8> {
            self.entry_of((WIDE, HIGH), draw)
        }

        /// The same room at `size`: `draw` is asked in the coordinates of the 80 by 45 one.
        fn entry_of(&mut self, (wide, high): (usize, usize), draw: impl Fn(usize, usize) -> f64) -> Vec<u8> {
            (0..wide * high)
                .map(|at| {
                    let (x, y) = (at % wide * WIDE / wide, at / wide * HIGH / high);
                    (60.0 + x as f64 + draw(x, y) + self.noise * self.roll()).clamp(0.0, 255.0) as u8
                })
                .collect()
        }
    }

    fn scene() -> Scene {
        Scene::new(WIDE as u16, HIGH as u16, NonZeroU8::new(5).expect("test: 5"), 32)
    }

    fn still(_: usize, _: usize) -> f64 {
        0.0
    }

    /// `scene` having watched `room` for a minute.
    fn known(room: &mut Room) -> Scene {
        let mut scene = scene();
        for _ in 0..300 {
            assert_eq!(scene.see(&room.entry(still)), None);
        }
        scene
    }

    // what this catches: a camera watching nothing that wakes a mind again and again. An hour of a still, noisy room.
    #[test]
    fn an_hour_of_an_empty_room_says_next_to_nothing() {
        for noise in [0.0, 2.0, 9.0] {
            let mut room = Room { seed: 11, noise };
            let mut scene = scene();
            let said = (0..18_000).filter(|_| scene.see(&room.entry(still)).is_some()).count();
            assert!(said <= 2, "noise {noise}: {said} in an hour"); // one false notice begins and settles
        }
    }

    // what this catches: something entering a still room that goes unnoticed, is said forty times, or is said
    // somewhere else; and a thing left behind called a change for ever.
    #[test]
    fn what_enters_is_noticed_once_where_it_is_and_what_stays_becomes_usual() {
        let mut room = Room { seed: 3, noise: 2.0 };
        let mut scene = known(&mut room);
        // someone 10 wide walks from the left to x = 50 and stands there
        let mut said = Vec::new();
        for step in 0..200usize {
            let at = (step * 2).min(50);
            let entry = room.entry(|x, y| if (at..at + 10).contains(&x) && y > 15 { 40.0 } else { 0.0 });
            said.extend(scene.see(&entry).map(|change| (step, change)));
        }
        let [(first, Change::Began(Extent::Part(place))), (settled, Change::Settled)] = said[..] else { panic!("test: {said:?}") };
        assert_eq!(first, 0, "at once");
        assert!(place.left < 0.05 && place.right < 0.3 && place.top > 0.2, "where it came in: {place:?}");
        assert!((63..=96).contains(&settled), "two stretches that agree: {settled}");
        // it leaves: that is a change too
        let gone = room.entry(still);
        assert!(matches!(scene.see(&gone), Some(Change::Began(Extent::Part(_)))));
    }

    // what this catches: the light, or the camera's exposure, said as something happening in one place; or a slow dusk
    // said at all.
    #[test]
    fn what_every_cell_shares_is_said_as_shared_and_dusk_is_not_said() {
        let mut room = Room { seed: 5, noise: 2.0 };
        let mut scene = known(&mut room);
        assert_eq!(scene.see(&room.entry(|_, _| 45.0)), Some(Change::Began(Extent::Shared)));
        let mut room = Room { seed: 6, noise: 2.0 };
        let mut scene = known(&mut room);
        for step in 0..3_000 {
            // 30 steps darker over ten minutes
            assert_eq!(scene.see(&room.entry(|_, _| -30.0 * f64::from(step) / 3_000.0)), None, "at {step}");
        }
    }

    // what this catches: a television waking a mind all evening. It begins once, is learned, and a person beside it is
    // still noticed.
    #[test]
    fn a_flicker_is_learned_and_does_not_hide_what_happens_beside_it() {
        let mut room = Room { seed: 7, noise: 2.0 };
        let mut scene = known(&mut room);
        let screen = |on: bool| move |x: usize, y: usize| if x < 16 && y < 16 && on { 50.0 } else { 0.0 };
        let mut said = Vec::new();
        for step in 0..600usize {
            said.extend(scene.see(&room.entry(screen(step.is_multiple_of(2)))));
        }
        assert!(matches!(said[..], [Change::Began(_), Change::Settled]), "{said:?}");
        let entry = room.entry(|x, y| if (60..70).contains(&x) && y > 15 { 40.0 } else { screen(true)(x, y) });
        let Some(Change::Began(Extent::Part(place))) = scene.see(&entry) else { panic!("test: unnoticed") };
        assert!(place.left > 0.6, "the person, not the screen: {place:?}");
    }

    // what this catches: a sharper luma ring (Joel, 2026-12-27: under VGA nothing is really seen) cut into cells of the same
    // pixels, which are over a hundred times as many and each a scrap of a face: what is said, and when, would change with the
    // camera's resolution. One person enters and stays, upright and on its side, at three sizes.
    #[test]
    fn what_is_noticed_does_not_depend_on_the_resolution() {
        let told = |size: (usize, usize)| {
            let mut room = Room { seed: 9, noise: 2.0 };
            let mut scene = Scene::new(size.0 as u16, size.1 as u16, NonZeroU8::new(5).expect("test: 5"), 32);
            // eight entries of each picture, round and round: the noise is there and the test stays quick
            let empty: Vec<_> = (0..8).map(|_| room.entry_of(size, still)).collect();
            let someone: Vec<_> = (0..8).map(|_| room.entry_of(size, |x, y| if (40..56).contains(&x) && y >= 15 { 40.0 } else { 0.0 })).collect();
            let pictures = (0..500usize).map(|step| if step < 300 { &empty[step % 8] } else { &someone[step % 8] });
            pictures.enumerate().filter_map(|(step, entry)| scene.see(entry).map(|change| (step, change))).collect::<Vec<_>>()
        };
        let small = told((80, 45));
        let [(300, Change::Began(Extent::Part(place))), (_, Change::Settled)] = small[..] else { panic!("test: {small:?}") };
        assert_eq!((place.left, place.right, place.bottom), (0.5, 0.7, 1.0));
        for size in [(320, 180), (853, 480)] {
            assert_eq!(told(size), small, "{size:?}");
        }
        assert!(matches!(told((480, 853))[..], [(300, Change::Began(Extent::Part(_))), (_, Change::Settled)]), "a portrait camera");
    }

    // what this catches (card 092d95f5): a sender's change of resolution taken for something happening, or for another
    // camera to learn from nothing, blind for the ring's depth. 4:3 is the hard one: its rows fall on a rounding edge.
    #[test]
    fn a_picture_at_another_resolution_is_the_same_picture() {
        for sizes in [[(464, 370), (360, 287), (278, 222)], [(640, 480), (494, 370), (640, 480)], [(853, 480), (640, 360), (496, 278)], [(480, 640), (370, 494), (480, 640)]] {
            let mut room = Room { seed: 13, noise: 2.0 };
            let first = sizes[0];
            let mut scene = Scene::new(first.0 as u16, first.1 as u16, NonZeroU8::new(5).expect("test: 5"), 32);
            for size in sizes {
                assert!(scene.takes(size.0 as u16, size.1 as u16), "{size:?} of {first:?}");
                for _ in 0..40 {
                    assert_eq!(scene.see(&room.entry_of(size, still)), None, "{size:?} of {first:?}: nothing happened");
                }
            }
            let last = sizes[2];
            let Some(Change::Began(Extent::Part(place))) = scene.see(&room.entry_of(last, |x, _| if x >= 56 { 40.0 } else { 0.0 })) else { panic!("test: unnoticed at {last:?}") };
            assert!(place.left > 0.55 && place.right == 1.0, "where they came in: {place:?}");
            assert!(!scene.takes(last.1 as u16, last.0 as u16), "turned on its side it is another picture");
        }
    }

    // what this catches (Codex on #6685): a shape walked to another in steps that each pass, 4:3 to 16:9 on one baseline;
    // and the rounding of many lowerings and raisings adding up until the same picture is refused.
    #[test]
    fn a_shape_is_held_to_the_one_it_was_learned_at() {
        let learned = |(wide, high)| Scene::new(wide, high, NonZeroU8::new(5).expect("test: 5"), 32);
        let mut scene = learned((640, 480));
        let taken: Vec<u16> = [460, 440, 420, 400, 380, 360].into_iter().filter(|&high| scene.takes(640, high)).collect();
        assert_eq!(taken, [460], "within half a cell of 4:3, and no further");
        assert!(scene.takes(640, 480), "a size refused changes nothing");
        for _ in 0..100 {
            assert!([(494, 370), (382, 286), (494, 370), (640, 480)].into_iter().all(|(wide, high)| scene.takes(wide, high)));
        }
    }

    // what this catches: an entry of another size read as this one's, past its end.
    #[test]
    fn an_entry_of_another_size_is_not_read() {
        let mut scene = scene();
        assert_eq!(scene.see(&[0; 12]), None);
        assert_eq!(scene.see(&[]), None);
    }
}
