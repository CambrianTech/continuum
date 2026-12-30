//! One mapped block of frame slots shared by two processes (NATIVE-FRAME-TRANSPORT.md, "Host planes").
//!
//! The producer ([`Writer`]) copies a decoder's planes once into a slot of one file-backed block and sends the
//! fixed header of [`header`]. The consumer ([`Reader`]) maps the same file and reads the planes where they were
//! written, under a [`Lease`]: cloned by handle to every holder, and when the last one drops, the exact frame is
//! given back ([`Release`]) so its slot may be written again. Nothing is converted, encoded or repacked, and a
//! held slot is never overwritten: when every slot is held the new frame is skipped and counted.
//!
//! [`luma`] is the source's second, much smaller block: a ring of recent low-resolution Y planes. [`voice`] is a voice's: a
//! ring of recent samples. Both are [`slots`], held by a count in the block itself.
//!
//! This crate owns the header, the slot table and the lease. It has no decoder and no socket: the bridge hands it
//! planes and carries its two messages.
//!
//! # What a holder may assume
//!
//! For as long as any clone of a [`Lease`] lives, of the one range of the block it holds ([`Lease::binding`]):
//! - its bytes are the frame as the producer wrote it. No frame is written into a slot that is out (written and
//!   not yet given back), so a consumer behind its producer costs only new frames, skipped and counted
//!   ([`Counts::skipped_held`]). A frame is whole because its header exists: the producer makes the header after
//!   the last byte and sends nothing for a frame it did not finish. The reader cannot tell a finished slot from
//!   an unfinished one, so nothing else may make a header.
//! - it stays mapped: past the track's close, the producer's death and the removal of the file's name.
//! - no second producer writes the file. A block's file is new ([`Writer::create`] is refused a name that
//!   exists), so a producer restarted after a crash cannot take over a block whose frames are still held:
//!   whoever names blocks gives each one a name no file has.
//!
//! Nothing may be assumed of the rest of the block: the producer may be writing it, or may have died in it. A
//! device binds the held range only.

#[cfg(any(test, feature = "test-fixtures"))]
pub mod fixture;
pub mod carried;
pub mod delivery;
pub mod header;
mod hold;
pub mod luma;
mod opening;
mod reader;
mod slots;
mod source;
pub mod voice;
mod writer;

pub use source::{Acquired, CameraViews, FrameSource, Unacquired};

pub use header::{BlockError, BlockFrame, Release, Slot};
pub use hold::Unheld;
pub use opening::{Close, Opening};
pub use slots::{Held, RingError, SlotBinding};
pub use reader::{Admission, Announced, Binding, Lease, Reader, Refused};
pub use writer::{slot_bytes, Counts, NewBlock, Plane, Shot, Skipped, Writer};

#[cfg(test)]
mod tests {
    use super::*;
    use continuum_frame::{
        ArrivalTime, CaptureSeq, CaptureTime, Generation, Matrix, Pixels, PlaneSpan, PlanesError, Range, Rotation,
        Siting, SourceId, Stated, Yuv,
    };
    use continuum_host::mapped_region::MappedRegion;
    use std::collections::HashSet;
    use std::io;
    use std::num::NonZeroU32;
    use std::path::Path;
    use std::sync::{Arc, Mutex};

    const SIZE: (u32, u32) = (6, 4);
    // a decoder's strides, wider than the rows: 6 luma bytes in 8, 3 chroma bytes in 4
    const STRIDES: [u32; 3] = [8, 4, 4];

    fn pixels() -> Pixels {
        Pixels::I420(Yuv { matrix: Matrix::Bt709, range: Range::Limited, siting: Siting::Left, stated: Stated::Reported })
    }

    fn size() -> (NonZeroU32, NonZeroU32) {
        NonZeroU32::new(SIZE.0).zip(NonZeroU32::new(SIZE.1)).unwrap()
    }

    /// Three planes whose every byte says which frame and plane it belongs to.
    fn planes(seq: u8) -> [Vec<u8>; 3] {
        [vec![seq; 8 * 4], vec![seq | 0x40; 4 * 2], vec![seq | 0x80; 4 * 2]]
    }

    fn shot<'a>(seq: u8, planes: &'a [Plane<'a>]) -> Shot<'a> {
        Shot {
            seq: CaptureSeq(u64::from(seq)),
            captured_at: CaptureTime(1_000 * u64::from(seq)),
            size: size(),
            rotation: Rotation::R0,
            pixels: pixels(),
            planes,
        }
    }

    fn writer(dir: &Path, generation: u32, slots: u8) -> Writer {
        Writer::create(NewBlock {
            path: dir.join(format!("{generation}.frames")),
            source: SourceId(3),
            generation: Generation(generation),
            slot_len: slot_bytes(pixels(), size(), &STRIDES).unwrap(),
            slots,
        })
        .unwrap()
    }

    fn write(writer: &mut Writer, seq: u8) -> Result<BlockFrame, Skipped> {
        let bytes = planes(seq);
        let given: Vec<Plane<'_>> =
            bytes.iter().zip(STRIDES).map(|(bytes, stride)| Plane { bytes, stride }).collect();
        writer.write(&shot(seq, &given))
    }

    /// A reader of `writer`'s block, and the releases it has emitted.
    fn reader(writer: &Writer) -> (Reader, Arc<Mutex<Vec<Release>>>) {
        let released = Arc::new(Mutex::new(Vec::new()));
        let sink = released.clone();
        let reader = Reader::open(
            writer.announced(),
            move |release| sink.lock().unwrap().push(release),
        )
        .unwrap();
        (reader, released)
    }

    /// What crosses the socket: the header encoded by one side and parsed by the other.
    fn sent(frame: &BlockFrame) -> BlockFrame {
        let mut wire = Vec::new();
        header::encode_frame_into(&mut wire, frame);
        header::parse_frame(3, &wire).unwrap()
    }

    /// Whether a lease reads frame `seq` as `write` placed it: every plane, the last row only its pixels long.
    fn as_written(seq: u8, lease: &Lease) -> bool {
        let wrote = planes(seq);
        [lease.plane(0), lease.plane(1), lease.plane(2)] == [Some(&wrote[0][..30]), Some(&wrote[1][..7]), Some(&wrote[2][..7])]
    }

    // what this catches: using mapping-relative plane offsets in a kernel that sees
    // just one lease works for the first slot and walks past every other slot.
    #[test]
    fn successive_camera_slots_have_the_same_fit_and_distinct_lifetimes() {
        let dir = tempfile::tempdir().unwrap();
        let mut writer = writer(dir.path(), 1, 2);
        let (reader, released) = reader(&writer);
        let mut take = |seq| {
            let frame = write(&mut writer, seq).unwrap();
            let lease = reader.admit(sent(&frame), ArrivalTime(9)).unwrap();
            let offset = lease.binding().unwrap().held.start;
            let (held, fit) = lease.for_fit(continuum_frame::Region::WHOLE).unwrap();
            assert!(as_written(seq, held.keeper()));
            (offset, held, fit)
        };
        let (first, a, shape) = take(1);
        let (second, b, next) = take(2);
        assert_ne!(first, second);
        assert_eq!(shape, next);
        assert!(released.lock().unwrap().is_empty());
        drop(a);
        assert_eq!(released.lock().unwrap().len(), 1);
        assert!(as_written(2, b.keeper()));
        drop(b);
        assert_eq!(released.lock().unwrap().len(), 2);
    }

    // what this catches (Codex and Fable, 2026-12-27): a device wrapping a camera's mapping again for every frame, or
    // once a slot, where the opening keeps one registration for all its slots (`continuum_pass::Registers`); and a kept
    // registration bound at the wrong offset, which reads another slot's frame. Six frames alternate between two slots
    // of one opening, each fitted on Metal and on the CPU reference from the same held view.
    #[cfg(all(target_os = "macos", feature = "metal"))]
    #[test]
    fn a_camera_alternating_two_slots_is_wrapped_once_on_metal_and_fits_as_the_reference() -> Result<(), Box<dyn std::error::Error>> {
        use continuum_blocks::{fixtures::Pages, Regions, TierKind};
        use continuum_pass::fit::{proof::CASES, Fits, Fitting};
        use continuum_pass::{Cpu, Hold, Metal};
        let metal = match Metal::system() {
            Ok(metal) => metal,
            Err(refused) => panic!("test: no Metal device: {refused}"),
        };
        let pages = Pages(TierKind::Unified);
        let Some(size) = NonZeroU32::new(64).zip(NonZeroU32::new(48)) else { panic!("test: a nonzero size") };
        let mut camera = fixture::Camera::new(SourceId(7), size, 2)?;
        let target = CASES[0].target()?;
        let (on_metal, on_cpu) = (metal.fit()?, Cpu.fit()?);
        let mut fittings = None;
        let mut previous = None;
        let mut slots = HashSet::new();
        let before = metal.wraps();
        for seq in 0..6u64 {
            let lease = camera.shoot(seq, 40 + 30 * seq as u8)?; // u64 to u8: six frames
            slots.extend(lease.binding().map(|binding| binding.held.start));
            let (kept, framed) = lease.for_fit(continuum_frame::Region::WHOLE)?;
            let (gpu, cpu) = match &mut fittings {
                Some(pair) => pair,
                empty => empty.insert((Fitting::new(&pages, framed, target)?, Fitting::new(&pages, framed, target)?)),
            };
            let (mut fitted, mut reference) = (pages.region(gpu.fitted_bytes())?, pages.region(cpu.fitted_bytes())?);
            on_metal.run(&metal, kept.view(), gpu, &mut fitted)?;
            on_cpu.run(&Cpu, kept.view(), cpu, &mut reference)?;
            assert!(fitted.as_slice()[..gpu.fitted_bytes()] == reference.as_slice()[..cpu.fitted_bytes()], "frame {seq} fits on Metal as on the reference");
            // the opening, the tables and the scratch once, then only each run's own output
            assert_eq!(metal.wraps() - before, 4 + seq, "after frame {seq}");
            previous = Some(kept); // held through the next shot, so the next frame is written to the other slot
        }
        drop(previous);
        assert_eq!(slots.len(), 2, "the frames alternated between both slots");
        Ok(())
    }

    // what this catches: a queued pass whose frame is given back to the producer while the device still reads it,
    // or which is handed more than the frame's own range. The hold a pass takes IS the lease: the slot comes back
    // only when the hold is let go, and its view is the lease's binding.
    #[test]
    fn a_pass_holds_a_frame_by_its_lease_and_the_slot_comes_back_only_when_it_lets_go() {
        use continuum_pass::Hold;
        let dir = tempfile::tempdir().unwrap();
        let mut writer = writer(dir.path(), 1, 2);
        let (reader, released) = reader(&writer);
        let lease = reader.admit(sent(&write(&mut writer, 5).unwrap()), ArrivalTime(9)).unwrap();
        let held = lease.binding().map(|binding| binding.held.len());
        let Ok(kept) = lease.hold() else { panic!("test: a bound lease is held") };
        assert_eq!(Some(kept.view().len()), held, "exactly the frame's planes");
        assert!(as_written(5, kept.keeper()), "read where the producer wrote it");
        assert!(released.lock().unwrap().is_empty(), "the pass holds the only lease: nothing is given back");
        drop(kept);
        assert_eq!(released.lock().unwrap().len(), 1, "let go once, when the hold is");
    }

    // what this catches: the consumer reading anything but the producer's bytes, or the slot coming back while
    // someone still reads it. The planes read are the planes written, strides and all, through the header as it
    // crosses the socket; a clone shares the hold; only the last drop gives the frame back, once.
    #[test]
    fn a_frame_is_read_where_it_was_written_and_given_back_on_the_last_drop() {
        let dir = tempfile::tempdir().unwrap();
        let mut writer = writer(dir.path(), 1, 2);
        let (reader, released) = reader(&writer);
        let lease = reader.admit(sent(&write(&mut writer, 5).unwrap()), ArrivalTime(9)).unwrap();
        let wrote = planes(5);
        // the last row is only its pixels long: 8 x 3 + 6 luma bytes, 4 x 1 + 3 for each chroma plane
        assert_eq!(lease.plane(0), Some(&wrote[0][..30]));
        assert_eq!(lease.plane(1), Some(&wrote[1][..7]));
        assert_eq!(lease.plane(2), Some(&wrote[2][..7]));
        assert_eq!(lease.plane(3), None);
        assert_eq!((lease.frame().desc.id.seq, lease.frame().arrived_at), (CaptureSeq(5), ArrivalTime(9)));

        let second = lease.clone();
        drop(lease);
        assert!(released.lock().unwrap().is_empty(), "a holder remains");
        drop(second);
        let given_back = std::mem::take(&mut *released.lock().unwrap());
        assert_eq!(given_back.len(), 1);
        assert!(writer.release(given_back[0]));
        assert_eq!(writer.counts(), Counts { written: 1, skipped_held: 0, stale_releases: 0 });
    }

    // what this catches: a device handed byte slices (so it copies), or handed the whole block (so a kernel can
    // reach a slot the producer is writing). A lease over an owner of the mapping (the block layer's region)
    // binds that owner's mapping, once, at exactly the range its frame's planes occupy.
    #[test]
    fn a_lease_binds_its_owners_mapping_at_the_range_it_holds() {
        struct Owned(continuum_host::mapped_region::MappedRegion);
        // SAFETY: the wrapped region's own address and length, which live as long as the wrapper.
        unsafe impl continuum_host::mapped_region::Mapping for Owned {
            fn base(&self) -> std::ptr::NonNull<u8> {
                self.0.as_ptr()
            }

            fn mapped_len(&self) -> usize {
                self.0.len()
            }
        }
        let dir = tempfile::tempdir().unwrap();
        let mut writer = writer(dir.path(), 1, 2);
        let announced = writer.announced();
        let owned = Owned(announced.map().unwrap());
        let reader_base = owned.0.as_ptr();
        let reader = Reader::over(owned, &announced, |_| {});
        let lease = reader.admit(sent(&write(&mut writer, 5).unwrap()), ArrivalTime(9)).unwrap();
        let binding = lease.binding().unwrap();
        assert_eq!((binding.base, binding.mapped_len), (reader_base, writer.mapped_len() as usize), "the owner's own mapping");
        assert_eq!((binding.source, binding.generation), (SourceId(3), writer.generation()));
        // the held range is this frame's planes and nothing else: from its luma to the end of its last chroma
        let spans = lease.frame().planes.spans();
        let luma = spans[0].offset as usize;
        assert_eq!(binding.held.start, luma);
        assert_eq!(binding.held.end, spans[2].offset as usize + 4 + 3, "two rows of chroma: one stride and 3 pixels");
        assert!(binding.held.end <= writer.mapped_len() as usize / 2 + luma, "inside one slot of the two");
        assert_eq!(lease.plane(0).map(|plane| plane.as_ptr()), Some(binding.base.as_ptr().wrapping_add(luma).cast_const()));
    }

    // what this catches: a block a device cannot wrap without a copy (Codex's finding on #6560 with #6559:
    // three tight 1280x720 slots are 4,147,200 bytes, 2,048 past a 16 KiB page, and Metal refuses a partial
    // page). The mapped length is whole pages at a real camera size and at odd ones, it holds every slot, the
    // reader maps exactly the announced length, and a frame in the LAST slot still reads back.
    #[test]
    fn a_block_is_whole_pages_and_still_holds_every_slot() {
        let page = continuum_host::page::size().unwrap() as u64;
        for (width, height) in [(1280u32, 720u32), (1279, 719), (641, 359)] {
            let size = NonZeroU32::new(width).zip(NonZeroU32::new(height)).unwrap();
            let half = width.div_ceil(2);
            let slot_len = slot_bytes(pixels(), size, &[width, half, half]).unwrap();
            let dir = tempfile::tempdir().unwrap();
            let mut writer = Writer::create(NewBlock {
                path: dir.path().join("camera.frames"),
                source: SourceId(3),
                generation: Generation(1),
                slot_len,
                slots: 3,
            })
            .unwrap();
            assert_eq!(writer.mapped_len() % page, 0, "{width}x{height}");
            assert!(writer.mapped_len() >= 3 * slot_len && writer.mapped_len() - 3 * slot_len < page);
            let (reader, _released) = reader(&writer);
            assert_eq!(reader.mapped_len(), writer.mapped_len());

            let (luma, chroma) = (vec![7u8; (width * height) as usize], vec![9u8; (half * height.div_ceil(2)) as usize]);
            let planes = [Plane { bytes: &luma, stride: width }, Plane { bytes: &chroma, stride: half }, Plane { bytes: &chroma, stride: half }];
            let shoot = |seq: u8| Shot { size, ..shot(seq, &planes) };
            // hold the first two slots so the third frame lands in the last one
            let held: Vec<_> = (1..=3).map(|seq| reader.admit(sent(&writer.write(&shoot(seq)).unwrap()), ArrivalTime(0)).unwrap()).collect();
            assert_eq!(held[2].plane(0).map(<[u8]>::len), Some(luma.len()));
            assert_eq!(held[2].plane(2), Some(&chroma[..]));
        }
    }

    // what this catches: one frame admitted twice (Codex's review of #6560): two independent leases on one
    // slot, where the first to drop frees the slot under the other. A repeated header shares the first lease
    // and the frame is given back once, by the last holder; the same header after that is refused and frees
    // nothing; the slot's next frame is admitted as usual.
    #[test]
    fn a_repeated_header_shares_one_lease_and_never_frees_a_slot_twice() {
        let dir = tempfile::tempdir().unwrap();
        let mut writer = writer(dir.path(), 1, 1);
        let (reader, released) = reader(&writer);
        let header = sent(&write(&mut writer, 5).unwrap());
        let first = reader.admit(header, ArrivalTime(1)).unwrap();
        let again = reader.admit(header, ArrivalTime(2)).unwrap();
        assert_eq!(again.frame().arrived_at, ArrivalTime(1), "the same lease, not a second one");
        drop(first);
        assert!(released.lock().unwrap().is_empty(), "the repeat still reads the slot");
        assert_eq!(again.plane(0), Some(&planes(5)[0][..30]));
        drop(again);
        assert_eq!(released.lock().unwrap().len(), 1);

        assert_eq!(reader.admit(header, ArrivalTime(3)).err(), Some(Refused::Repeated(header.desc.id)));
        let given_back = std::mem::take(&mut *released.lock().unwrap());
        assert_eq!(given_back.len(), 1, "a refused repeat releases nothing");
        assert!(writer.release(given_back[0]));
        let next = reader.admit(sent(&write(&mut writer, 6).unwrap()), ArrivalTime(4)).unwrap();
        assert_eq!(next.frame().desc.id.seq, CaptureSeq(6));
        assert_eq!(writer.counts().stale_releases, 0);
    }

    // what this catches: a held frame overwritten, or freed by a release that is not for it. With every slot
    // held the NEW frame is skipped and the held bytes are untouched; a release for another sequence, slot,
    // generation or source, or a repeated one, frees nothing; the exact one frees the slot for the next frame.
    #[test]
    fn a_held_slot_is_never_written_and_only_its_own_release_frees_it() {
        let dir = tempfile::tempdir().unwrap();
        let mut writer = writer(dir.path(), 1, 2);
        let (reader, released) = reader(&writer);
        let first = reader.admit(sent(&write(&mut writer, 1).unwrap()), ArrivalTime(0)).unwrap();
        let second = reader.admit(sent(&write(&mut writer, 2).unwrap()), ArrivalTime(0)).unwrap();
        assert_eq!(write(&mut writer, 3), Err(Skipped::Held));
        assert_eq!(first.plane(0), Some(&planes(1)[0][..30]));
        assert_eq!(second.plane(0), Some(&planes(2)[0][..30]));

        drop(first);
        let exact = released.lock().unwrap()[0];
        let mut other = exact;
        other.frame.seq = CaptureSeq(2);
        assert!(!writer.release(other), "another frame's sequence");
        other = exact;
        other.slot = Slot(1);
        assert!(!writer.release(other), "another slot");
        other = exact;
        other.frame.generation = Generation(0);
        assert!(!writer.release(other), "another binding of the channel");
        other = exact;
        other.frame.source = SourceId(4);
        assert!(!writer.release(other), "another channel");
        other.slot = Slot(9);
        assert!(!writer.release(other), "no such slot");
        assert_eq!(write(&mut writer, 3), Err(Skipped::Held), "nothing was freed");

        assert!(writer.release(exact));
        assert!(!writer.release(exact), "a repeated release");
        let third = reader.admit(sent(&write(&mut writer, 3).unwrap()), ArrivalTime(0)).unwrap();
        assert_eq!(third.plane(0), Some(&planes(3)[0][..30]));
        assert_eq!(second.plane(0), Some(&planes(2)[0][..30]), "the other held frame is as it was");
        assert_eq!(writer.counts(), Counts { written: 3, skipped_held: 2, stale_releases: 6 });
    }

    // what this catches: a reader left over from a closed track freeing a frame of the track that reused its
    // channel. The old lease still reads its own bytes after the track reopened as a new binding, and when it
    // drops, its release names the old binding, so the new block (same slot, same sequence) keeps its frame.
    #[test]
    fn a_lease_held_across_a_reopen_reads_its_own_frame_and_frees_nothing_in_the_new_binding() {
        let dir = tempfile::tempdir().unwrap();
        let mut closed = writer(dir.path(), 1, 1);
        let (old_reader, old_released) = reader(&closed);
        let old = old_reader.admit(sent(&write(&mut closed, 7).unwrap()), ArrivalTime(0)).unwrap();
        drop((closed, old_reader)); // the track closed; the lease keeps the mapping

        let mut reopened = writer(dir.path(), 2, 1);
        let (new_reader, _new_released) = reader(&reopened);
        let new = new_reader.admit(sent(&write(&mut reopened, 7).unwrap()), ArrivalTime(0)).unwrap();
        assert_eq!(old.plane(0), Some(&planes(7)[0][..30]));

        drop(old);
        let late = old_released.lock().unwrap()[0];
        assert!(!reopened.release(late), "the old binding's release");
        assert_eq!(write(&mut reopened, 8), Err(Skipped::Held), "the new binding's frame is still held");
        assert_eq!(new.plane(0), Some(&planes(7)[0][..30]));

        drop((new, new_reader));
        let path = reopened.path().to_path_buf();
        reopened.retire().unwrap();
        assert!(!path.exists(), "a retired block leaves no file");
    }

    // what this catches: a header from another process trusted. Spans outside the block and a frame of another
    // binding are refused before any address is computed, and each refusal still gives its slot back, so a
    // refused frame cannot leak the slot it was written to.
    #[test]
    fn a_header_the_block_does_not_hold_is_refused_and_its_slot_given_back() {
        let dir = tempfile::tempdir().unwrap();
        let mut writer = writer(dir.path(), 1, 2);
        let (reader, released) = reader(&writer);
        let good = write(&mut writer, 1).unwrap();

        let mut spans = [PlaneSpan { offset: 0, stride: 0, rows: 0 }; 3];
        spans.copy_from_slice(good.spans());
        spans[2].offset = writer.mapped_len();
        let outside = BlockFrame::new(good.desc, good.slot, &spans).unwrap();
        assert!(matches!(
            reader.admit(sent(&outside), ArrivalTime(0)),
            Err(Refused::Planes(PlanesError::PastEnd { plane: 2, .. }))
        ));

        let mut foreign = good;
        foreign.desc.id.generation = Generation(8);
        assert!(matches!(reader.admit(sent(&foreign), ArrivalTime(0)), Err(Refused::Binding { .. })));

        let given_back = released.lock().unwrap().clone();
        assert_eq!(given_back.len(), 2);
        assert!(writer.release(given_back[0]), "the refused frame's slot is free again");
        assert!(!writer.release(given_back[1]), "the foreign frame named no slot of this binding");
    }

    // what this catches: a header that cannot be read freeing the slot of a frame a lease still reads (Fable's
    // review of #6560 at 3d478413a6): it names a held frame's id and slot with spans the block refuses, and its
    // release reaches the producer while the lease reads on. The held frame is given back by its lease, once;
    // and a frame given back by a refused header is not admitted by a later header over a slot the producer
    // may have reused.
    #[test]
    fn a_refused_header_for_a_held_frame_frees_nothing_under_its_lease() {
        let dir = tempfile::tempdir().unwrap();
        let mut writer = writer(dir.path(), 1, 2);
        let (reader, released) = reader(&writer);
        let past_the_block = writer.mapped_len();
        let outside = |frame: &BlockFrame| {
            let mut spans = [PlaneSpan { offset: 0, stride: 0, rows: 0 }; 3];
            spans.copy_from_slice(frame.spans());
            spans[2].offset = past_the_block;
            BlockFrame::new(frame.desc, frame.slot, &spans).unwrap()
        };

        let held = write(&mut writer, 1).unwrap();
        let unreadable = outside(&held);
        let lease = reader.admit(sent(&held), ArrivalTime(0)).unwrap();
        assert!(matches!(reader.admit(sent(&unreadable), ArrivalTime(0)), Err(Refused::Planes(_))));
        assert!(released.lock().unwrap().is_empty(), "nothing is given back under the lease");
        assert!(as_written(1, &lease));
        drop(lease);
        assert_eq!(released.lock().unwrap().len(), 1, "the lease gives its frame back, once");
        assert!(matches!(reader.admit(sent(&unreadable), ArrivalTime(0)), Err(Refused::Planes(_))));
        assert_eq!(released.lock().unwrap().len(), 1, "and its unreadable header after that gives back nothing");

        let unheld = write(&mut writer, 2).unwrap();
        let unreadable = outside(&unheld);
        assert!(matches!(reader.admit(sent(&unreadable), ArrivalTime(0)), Err(Refused::Planes(_))));
        assert_eq!(released.lock().unwrap().len(), 2, "a frame nobody holds is given back by its refusal");
        assert_eq!(reader.admit(sent(&unheld), ArrivalTime(0)).err(), Some(Refused::Repeated(unheld.desc.id)));
        assert_eq!(released.lock().unwrap().len(), 2);
    }

    // what this catches (Codex on #6640): a header naming one slot whose planes lie in another, or across two, or a slot the
    // block does not have. All of it is inside the mapping, so it read as sound; the lease then holds the slot it named
    // while the producer writes the bytes it reads. Each is refused by name and given back once.
    #[test]
    fn a_frame_outside_the_slot_it_names_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let mut writer = writer(dir.path(), 1, 2);
        let slot_len = writer.announced().slot_len;
        let (reader, released) = reader(&writer);
        let (first, second) = (write(&mut writer, 1).unwrap(), write(&mut writer, 2).unwrap());
        let moved = |frame: &BlockFrame, slot: u8, by: [u64; 3]| {
            let mut spans = [PlaneSpan { offset: 0, stride: 0, rows: 0 }; 3];
            spans.copy_from_slice(frame.spans());
            spans.iter_mut().zip(by).for_each(|(span, by)| span.offset = span.offset.wrapping_add(by));
            BlockFrame::new(frame.desc, Slot(slot), &spans).unwrap()
        };
        let in_the_next = moved(&first, 0, [slot_len; 3]);
        let straddling = moved(&first, 0, [0, 0, slot_len]);
        let as_it_was = moved(&second, 1, [0; 3]);
        assert!(matches!(reader.admit(sent(&in_the_next), ArrivalTime(0)), Err(Refused::Planes(_))));
        assert!(matches!(reader.admit(sent(&straddling), ArrivalTime(0)), Err(Refused::Planes(_))));
        assert_eq!(released.lock().unwrap().len(), 1, "one frame, however often its header is refused");
        assert!(reader.admit(sent(&as_it_was), ArrivalTime(0)).is_ok(), "fixture: the second frame, as it was written");
        let in_the_one_before = moved(&second, 1, [0u64.wrapping_sub(slot_len); 3]);
        assert_eq!(reader.admit(sent(&in_the_one_before), ArrivalTime(0)).err(), Some(Refused::OutsideSlot(Slot(1))));
        // the mapping is whole pages: a whole frame fits in the padding past the last slot, which no slot is
        assert!(writer.mapped_len() >= 3 * slot_len, "fixture: the padding holds a frame");
        let in_the_padding = moved(&write_after(&mut writer, &released, 3), 2, [2 * slot_len; 3]);
        assert_eq!(reader.admit(sent(&in_the_padding), ArrivalTime(0)).err(), Some(Refused::OutsideSlot(Slot(2))));
        let given_back = |seq: u64| released.lock().unwrap().iter().filter(|release| release.frame.seq.0 == seq).count();
        assert_eq!((given_back(1), given_back(2), given_back(3)), (1, 1, 1), "each once");
    }

    /// Frame `seq`, written once the first release the reader emitted has freed its slot.
    fn write_after(writer: &mut Writer, released: &Arc<Mutex<Vec<Release>>>, seq: u8) -> BlockFrame {
        let release = released.lock().unwrap()[0];
        assert!(writer.release(release), "the refused frame's slot is free again");
        write(writer, seq).unwrap()
    }

    // what this catches: an opening read off the wire binding, which a reconnect can repeat, and a close that
    // ends whatever the publication shows. Two readers of one announced block (the same file, source and
    // generation, as a second connection maps it) are two openings, a clone is its reader's, and a lease is of
    // the reader that admitted it; the first reader's close, arriving after the second showed a frame, is
    // stale and ends nothing.
    #[test]
    fn a_second_reader_of_one_binding_is_another_opening_and_a_close_ends_only_its_own() {
        let dir = tempfile::tempdir().unwrap();
        let mut writer = writer(dir.path(), 1, 2);
        let (first, _) = reader(&writer);
        let (second, _) = reader(&writer);
        assert_ne!(first.opening(), second.opening());
        assert_eq!(first.clone().opening(), first.opening());
        let lease = second.admit(sent(&write(&mut writer, 5).unwrap()), ArrivalTime(1)).unwrap();
        assert_eq!(lease.opening(), second.opening());
        assert_eq!(first.opening().closes(Some(lease.opening())), Close::Stale);
        assert_eq!(second.opening().closes(Some(lease.opening())), Close::Ended);
        assert_eq!(second.opening().closes(None), Close::Unshown);
        // over several holders, the close was late if it was stale for any of them
        assert_eq!([Close::Ended, Close::Stale, Close::Unshown].into_iter().max(), Some(Close::Stale));
    }

    // what this catches: a frame written past its slot or read past its decoder's buffer. A frame larger than
    // the block was made for, a plane shorter than its layout and the wrong number of planes are each refused
    // by name with nothing written.
    #[test]
    fn a_frame_that_does_not_fit_is_skipped_by_name() {
        let dir = tempfile::tempdir().unwrap();
        let mut writer = writer(dir.path(), 1, 1);
        let bytes = planes(1);
        let given: Vec<Plane<'_>> = bytes.iter().zip(STRIDES).map(|(bytes, stride)| Plane { bytes, stride }).collect();

        let mut wider = given.clone();
        wider[0] = Plane { bytes: &[0; 128], stride: 32 };
        assert!(matches!(writer.write(&shot(1, &wider)), Err(Skipped::Larger { .. })));

        let mut cut = given.clone();
        cut[1] = Plane { bytes: &bytes[1][..6], stride: 4 };
        assert_eq!(writer.write(&shot(1, &cut)), Err(Skipped::Short { plane: 1, given: 6, needs: 7 }));

        assert!(matches!(
            writer.write(&shot(1, &given[..2])),
            Err(Skipped::Layout(PlanesError::Count { expected: 3, given: 2 }))
        ));
        assert_eq!(writer.counts(), Counts::default());
        assert!(writer.write(&shot(1, &given)).is_ok());
    }

    // what this catches: a consumer behind its producer costing anything but the newest frames. Eight fixed
    // schedules offer frames twice as often as a slot can come back: headers are admitted late and out of order,
    // holds drop in any order, releases reach the producer in any order, and a header the producer's own queue
    // dropped is given back by the producer. After every step each held frame reads as it was written; a frame is
    // skipped only when every slot is out and written whenever one is not; no two frames out share a slot; no
    // release is stale; and once the reader catches up the block takes a full set of frames again (a slot lost
    // to the lag ends as a block that skips every frame: video frozen for the track's life).
    #[test]
    fn a_reader_behind_the_writer_costs_only_new_frames() {
        const SLOTS: u8 = 3;
        for seed in 1..=8u64 {
            let dir = tempfile::tempdir().unwrap();
            let mut writer = writer(dir.path(), 1, SLOTS);
            let (reader, released) = reader(&writer);
            // xorshift64: one schedule per seed, the same on every host
            let mut state = seed.wrapping_mul(0x9E37_79B9_7F4A_7C15);
            let mut pick = |below: usize| {
                state ^= state << 13;
                state ^= state >> 7;
                state ^= state << 17;
                (state % below as u64) as usize
            };
            let mut on_the_socket: Vec<BlockFrame> = Vec::new();
            let mut held: Vec<(u8, Lease)> = Vec::new();
            let mut given_back: Vec<Release> = Vec::new();
            // the slots of frames written and not yet given back to the producer
            let mut out: HashSet<u8> = HashSet::new();
            let mut offered = 0u8;
            while offered < 63 {
                match pick(8) {
                    0..=3 => {
                        offered += 1;
                        match write(&mut writer, offered) {
                            Ok(frame) => {
                                assert!(out.insert(frame.slot.0), "seed {seed}: frame {offered} was written into a slot still out");
                                on_the_socket.push(frame);
                            }
                            Err(skipped) => assert_eq!(
                                (skipped, out.len()),
                                (Skipped::Held, usize::from(SLOTS)),
                                "seed {seed}: frame {offered} was skipped with a slot free"
                            ),
                        }
                    }
                    4 if !on_the_socket.is_empty() => {
                        let late = pick(on_the_socket.len());
                        let frame = on_the_socket.swap_remove(late);
                        held.push((frame.desc.id.seq.0 as u8, reader.admit(sent(&frame), ArrivalTime(0)).unwrap()));
                    }
                    5 if !held.is_empty() => {
                        let done = pick(held.len());
                        drop(held.swap_remove(done));
                        given_back.append(&mut released.lock().unwrap());
                    }
                    6 if !given_back.is_empty() => {
                        let arrives = pick(given_back.len());
                        let release = given_back.swap_remove(arrives);
                        assert!(writer.release(release) && out.remove(&release.slot.0), "seed {seed}: {release:?}");
                    }
                    7 if !on_the_socket.is_empty() => {
                        let dropped = pick(on_the_socket.len());
                        let frame = on_the_socket.swap_remove(dropped);
                        let own = Release { frame: frame.desc.id, slot: frame.slot };
                        assert!(writer.release(own) && out.remove(&own.slot.0), "seed {seed}: {own:?}");
                    }
                    _ => {}
                }
                assert!(held.iter().all(|(seq, lease)| as_written(*seq, lease)), "seed {seed}: a held frame changed by offer {offered}");
            }

            // the reader catches up: every header admitted, every hold dropped, every release delivered
            for frame in on_the_socket.drain(..) {
                held.push((frame.desc.id.seq.0 as u8, reader.admit(sent(&frame), ArrivalTime(0)).unwrap()));
            }
            assert!(held.iter().all(|(seq, lease)| as_written(*seq, lease)), "seed {seed}: a header admitted last read another frame");
            held.clear();
            given_back.append(&mut released.lock().unwrap());
            assert!(given_back.drain(..).all(|release| writer.release(release)), "seed {seed}");
            let counts = writer.counts();
            assert_eq!((counts.written + counts.skipped_held, counts.stale_releases), (u64::from(offered), 0), "seed {seed}");
            assert!(counts.skipped_held > 0 && counts.written > u64::from(SLOTS), "seed {seed}: the reader never fell behind: {counts:?}");
            assert!((64..64 + SLOTS).all(|seq| write(&mut writer, seq).is_ok()), "seed {seed}: a slot never came back");
            assert_eq!(write(&mut writer, 70), Err(Skipped::Held), "seed {seed}");
        }
    }

    // what this catches: a held frame changed because its producer died, and a restarted producer taking over the
    // file the dead one left. Its table starts with every slot free while a reader still holds frames in them:
    // before `create_new`, the successor's first frame replaced all 30 luma bytes under a held lease (card
    // 220b863c). The producer dies half way through a frame, in the one slot nobody holds: no header names that
    // frame (a header is made after the last byte), what is held reads as it was, and no successor is made over
    // the file. Its name may be removed while its frames are held; a new file at the freed name shares nothing
    // with them. (Windows may refuse to remove a mapped file: then the name stays, and stays refused.)
    #[test]
    fn a_writer_that_dies_mid_frame_leaves_what_is_held_whole_and_its_file_to_no_successor() {
        let dir = tempfile::tempdir().unwrap();
        let mut dying = writer(dir.path(), 1, 3);
        let (reader, released) = reader(&dying);
        let held = [1u8, 2].map(|seq| (seq, reader.admit(sent(&write(&mut dying, seq).unwrap()), ArrivalTime(0)).unwrap()));
        let whole = || held.iter().all(|(seq, lease)| as_written(*seq, lease));

        let (path, len) = (dying.path().to_path_buf(), dying.mapped_len() as usize);
        let slot_len = slot_bytes(pixels(), size(), &STRIDES).unwrap();
        let mut its_view = MappedRegion::open(&path, len).unwrap();
        its_view.as_mut_slice()[2 * slot_len as usize..][..slot_len as usize / 2].fill(3);
        drop((its_view, dying)); // its mapping goes with its process; nothing retired the block
        assert!(path.exists() && whole(), "the file stays, and what is held is as it was");

        let restarted = || {
            Writer::create(NewBlock { path: path.clone(), source: SourceId(3), generation: Generation(2), slot_len, slots: 3 })
        };
        assert_eq!(restarted().err().map(|refused| refused.kind()), Some(io::ErrorKind::AlreadyExists));
        assert!(whole(), "the refusal wrote nothing");

        match std::fs::remove_file(&path) {
            Ok(()) => {
                assert!(whole(), "the name is gone and the frames are still held");
                let mut successor = restarted().unwrap();
                assert!(write(&mut successor, 9).is_ok() && whole(), "a new file at the freed name is not what the leases read");
                successor.retire().unwrap();
            }
            Err(refused) => assert!(cfg!(windows) && whole(), "only Windows keeps a mapped file's name: {refused}"),
        }
        drop(held);
        assert_eq!(released.lock().unwrap().len(), 2, "each frame is still given back, once");
    }

    // what this catches (eac427a2): a producer that fills a block its owner made writing outside it, making or stretching
    // its file, or taking one that cannot hold the slots it is said to have. The owner reads each frame from its own mapping.
    #[test]
    fn a_producer_fills_the_block_its_owner_made_and_makes_none() -> Result<(), Box<dyn std::error::Error>> {
        let dir = tempfile::tempdir()?;
        let slot_len = slot_bytes(pixels(), size(), &STRIDES).ok_or("a slot")?;
        let len = usize::try_from(2 * slot_len)?.next_multiple_of(continuum_host::page::size()?);
        let path = dir.path().join("granted");
        let owner = continuum_host::mapped_region::MappedRegion::create_new(&path, len)?;
        let granted = || Announced { path: path.clone(), len: len as u64, slot_len, slots: 2, source: SourceId(3), generation: Generation(9) };
        let released = Arc::new(Mutex::new(Vec::new()));
        let sink = Arc::clone(&released);
        let reader = Reader::over(owner, &granted(), move |release| sink.lock().unwrap().push(release)); // the one lock, in one test's thread

        let mut producer = Writer::fill(granted())?;
        let first = reader.admit(sent(&write(&mut producer, 1)?), ArrivalTime(0))?;
        let second = reader.admit(sent(&write(&mut producer, 2)?), ArrivalTime(0))?;
        assert!(as_written(1, &first) && as_written(2, &second));
        assert_eq!(write(&mut producer, 3).err(), Some(Skipped::Held), "both slots are the reader's");
        drop(first);
        let back = released.lock().unwrap().pop().ok_or("a release")?;
        assert!(producer.release(back) && write(&mut producer, 4).is_ok());

        let refused = |granted: Announced| Writer::fill(granted).err().map(|error| error.kind());
        assert_eq!(refused(Announced { slots: 200, ..granted() }), Some(std::io::ErrorKind::InvalidInput));
        assert_eq!(refused(Announced { slots: 0, ..granted() }), Some(std::io::ErrorKind::InvalidInput));
        assert_eq!(refused(Announced { len: 2 * len as u64, ..granted() }), Some(std::io::ErrorKind::InvalidData), "said longer than it is");
        assert_eq!(std::fs::metadata(&path)?.len(), len as u64, "nothing stretched it");
        let missing = dir.path().join("missing");
        assert_eq!(refused(Announced { path: missing.clone(), ..granted() }), Some(std::io::ErrorKind::NotFound));
        assert!(!missing.exists(), "and nothing made one");
        Ok(())
    }
}
