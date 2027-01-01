#![cfg(test)]

use std::num::{NonZeroU16, NonZeroU32};

use continuum_frame::{LumaEntry, LumaGeometry};
use continuum_frame_block::luma::{AnnouncedLuma, LumaWriter, NewLumaRing};

use super::super::frame_block::{camera, open_luma};
use super::super::rings::OpenedRing;
use super::*;

const PAGES: continuum_blocks::fixtures::Pages = continuum_blocks::fixtures::Pages(continuum_blocks::TierKind::Ram);

/// A camera of 16 by 16 luma, two cells a side, writing into `rings` as the bridge's reader does.
struct Camera {
    of: Publication,
    opening: Opening,
    writer: LumaWriter,
    seq: u64,
    _dir: tempfile::TempDir,
}

impl Camera {
    fn open(rings: &LumaRings, track: &str, source: u32) -> Self {
        let dir = tempfile::tempdir().expect("test: a dir");
        let side = NonZeroU16::new(16).expect("test: 16");
        let geometry = LumaGeometry { width: side, height: side, slots: NonZeroU16::new(8).expect("test: slots") };
        let (path, source, generation) = (dir.path().join("luma"), SourceId(source), Generation(1));
        let writer = LumaWriter::create(NewLumaRing { path: path.clone(), source, generation, geometry }).expect("test: a ring");
        let reader = open_luma(&PAGES, &AnnouncedLuma { path, source, generation, geometry }).expect("test: read");
        let size = NonZeroU32::new(8).zip(NonZeroU32::new(6)).expect("test: a size");
        let opening = camera(source, size, 1).expect("test: a block").opening();
        let of = || Publication { activity: Uuid::from_u128(1), channel: track.into() };
        rings.open(of(), OpenedRing { reader, per_second: 5, opened_by: opening, clock: () });
        Self { of: of(), opening, writer, seq: 0, _dir: dir }
    }

    /// One entry: `level` everywhere, and `corner` in its first cell.
    fn write(&mut self, rings: &LumaRings, level: u8, corner: u8) {
        self.seq += 1;
        let entry = LumaEntry { seq: CaptureSeq(self.seq), captured_at: CaptureTime(self.seq * 200_000), full_frame: self.seq.is_multiple_of(3) };
        let draw = |luma: &mut [u8]| luma.iter_mut().enumerate().for_each(|(at, y)| *y = if at % 16 < 8 && at / 16 < 8 { corner } else { level });
        let note = self.writer.push(entry, draw).expect("test: written, no reader in its way");
        assert!(rings.note(&self.of, self.opening, note));
    }
}

// what this catches (Codex): a busy camera hiding a change on a quiet one, one camera's picture judged by the other's,
// or an event that does not name the exact capture it is about.
#[test]
fn two_cameras_are_watched_apart_and_each_event_names_its_capture() {
    let (rings, mut watch) = (LumaRings::default(), Watch::default());
    let (mut hall, mut line) = (Camera::open(&rings, "hall", 1), Camera::open(&rings, "line", 2));
    let mut said = Vec::new();
    for step in 0..40u32 {
        hall.write(&rings, 50, if step >= 20 && step % 2 == 0 { 200 } else { 50 }); // busy from the twentieth
        line.write(&rings, 90, if step == 30 { 160 } else { 90 });
        if step % 3 == 2 {
            said.extend(watch.look(&rings)); // three entries of each to a wake
        }
    }
    said.extend(watch.look(&rings));
    said.retain(|event| event.change != Change::Frame);
    let first = |track: &str| said.iter().find(|noticed| &*noticed.sample.of.channel == track).expect("test: noticed");
    assert_eq!((first("hall").sample.seq, first("hall").sample.source), (CaptureSeq(21), SourceId(1)));
    assert!(first("hall").sample.full_frame);
    let part = first("line");
    assert!(!part.sample.full_frame);
    assert_eq!((part.sample.seq, part.sample.opening, part.missed), (CaptureSeq(31), line.opening, 0));
    assert_eq!(part.sample.captured_at, CaptureTime(31 * 200_000));
    assert_eq!(part.change, Change::Began(Extent::Part(Region { left: 0.0, top: 0.0, right: 0.5, bottom: 0.5 })));
}

// what this catches: what began and its settling not joined; entries the ring wrote over called seen; and a camera that
// reopened compared with the picture it had before.
#[test]
fn a_happening_settles_under_one_name_misses_are_counted_and_a_reopened_camera_is_learned_afresh() {
    let (rings, mut watch) = (LumaRings::default(), Watch::default());
    let mut camera = Camera::open(&rings, "hall", 1);
    let step = |camera: &mut Camera, watch: &mut Watch, corner: u8| {
        camera.write(&rings, 50, corner);
        watch.look(&rings).into_iter().filter(|e| e.change != Change::Frame).collect::<Vec<_>>()
    };
    for _ in 0..20 {
        assert_eq!(step(&mut camera, &mut watch, 50), []);
    }
    let began = step(&mut camera, &mut watch, 200);
    let settled: Vec<Noticed> = (0..20).flat_map(|_| step(&mut camera, &mut watch, 200)).collect();
    let ([began], [settled]) = (&began[..], &settled[..]) else { panic!("test: {began:?} {settled:?}") };
    assert_eq!((settled.change, settled.happening), (Change::Settled, began.happening));
    assert_ne!(settled.id, began.id);

    // twenty entries into a ring of eight before the next look
    for _ in 0..20 {
        camera.write(&rings, 50, 90);
    }
    assert_eq!(watch.look(&rings).first().expect("test: noticed").missed, 12);

    let mut again = Camera::open(&rings, "hall", 1);
    for _ in 0..6 {
        again.write(&rings, 220, 220);
        assert!(watch.look(&rings).iter().all(|e| e.change == Change::Frame), "another opening is another picture");
    }
}

// what this catches (Codex on #6618): one camera's backlog held through the reading of another's, so the bridge finds
// every slot of its ring taken and a camera loses pictures to a slow reader. Both rings are full; while the first is
// read, entry by entry, the second goes on writing round its whole ring.
#[test]
fn reading_one_cameras_backlog_never_stops_another_from_writing() {
    let rings = LumaRings::default();
    let (mut hall, mut line) = (Camera::open(&rings, "hall", 1), Camera::open(&rings, "line", 2));
    for _ in 0..8 {
        hall.write(&rings, 50, 50);
        line.write(&rings, 90, 90);
    }
    let passed = rings.past(|_| None);
    let mut read = 0;
    for camera in passed {
        let other = if camera.of == hall.of { &mut line } else { &mut hall };
        camera.each(|_, _| {
            read += 1;
            (0..8).for_each(|_| other.write(&rings, 70, 70)); // `write` fails the test when a slot is refused
        });
    }
    assert_eq!(read, 8, "the first was read whole, and what the second wrote over is not read as what it was");
}

#[test]
fn still_video_delivers_the_latest_full_frame_per_channel_without_waiting_for_a_change() {
    let (rings, mut watch) = (LumaRings::default(), Watch::default());
    let (mut hall, mut desk) = (Camera::open(&rings, "hall", 1), Camera::open(&rings, "desk", 2));
    for tick in 1..=8 {
        for _ in 0..6 { hall.write(&rings, 88, 88); }
        for _ in 0..3 { desk.write(&rings, 88, 88); }
        let events = watch.look(&rings);
        assert_eq!(events.len(), 2);
        for (name, seq) in [("hall", tick * 6), ("desk", tick * 3)] {
            let event = events.iter().find(|e| &*e.sample.of.channel == name).unwrap();
            assert_eq!(event.change, Change::Frame);
            assert!(event.sample.full_frame);
            assert_eq!(event.sample.seq, CaptureSeq(seq));
        }
        assert!(watch.look(&rings).is_empty());
    }
}
