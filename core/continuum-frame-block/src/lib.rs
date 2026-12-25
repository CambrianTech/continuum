//! One mapped block of frame slots shared by two processes (NATIVE-FRAME-TRANSPORT.md, "Host planes").
//!
//! The producer ([`Writer`]) copies a decoder's planes once into a slot of one file-backed block and sends the
//! fixed header of [`header`]. The consumer ([`Reader`]) maps the same file and reads the planes where they were
//! written, under a [`Lease`]: cloned by handle to every holder, and when the last one drops, the exact frame is
//! given back ([`Release`]) so its slot may be written again. Nothing is converted, encoded or repacked, and a
//! held slot is never overwritten: when every slot is held the new frame is skipped and counted.
//!
//! [`luma`] is the source's second, much smaller block: a ring of recent low-resolution Y planes, held by a count
//! in the block itself.
//!
//! This crate owns the header, the slot table and the lease. It has no decoder and no socket: the bridge hands it
//! planes and carries its two messages.

#[cfg(any(test, feature = "test-fixtures"))]
pub mod fixture;
pub mod header;
pub mod luma;
mod reader;
mod writer;

pub use header::{BlockError, BlockFrame, Mapped, Release, Slot};
pub use reader::{Admission, Announced, Binding, Lease, Reader, Refused};
pub use writer::{slot_bytes, Counts, NewBlock, Plane, Shot, Skipped, Writer};

#[cfg(test)]
mod tests {
    use super::*;
    use continuum_frame::{
        ArrivalTime, CaptureSeq, CaptureTime, Generation, Matrix, Pixels, PlaneSpan, PlanesError, Range, Rotation,
        Siting, SourceId, Stated, Yuv,
    };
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
            Announced {
                path: writer.path().to_path_buf(),
                len: writer.mapped_len(),
                source: SourceId(3),
                generation: writer.generation(),
            },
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
        let announced = Announced {
            path: writer.path().to_path_buf(),
            len: writer.mapped_len(),
            source: SourceId(3),
            generation: writer.generation(),
        };
        let owned = Owned(announced.map().unwrap());
        let reader_base = owned.0.as_ptr();
        let reader = Reader::over(owned, SourceId(3), writer.generation(), |_| {});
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
}
