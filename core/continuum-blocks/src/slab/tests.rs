use std::sync::Arc;

use super::*;
use crate::link::{Link, Mapping};
use crate::TierKind;

const PAGE: usize = 16 * 1024;

fn host(bytes: usize) -> Region {
    match Region::host(TierKind::Ram, bytes, PAGE) {
        Ok(region) => region,
        Err(refusal) => panic!("test: a host region: {refusal:?}"),
    }
}

// what this catches (Codex on card 6be564b2, slab.rs Extent::drop): a slab over a file a stop published whose dropped
// point lends its run to a new one, so the last good generation's bytes change under a core that then dies.
#[test]
fn a_sealed_slab_gives_no_run_out_again() {
    let slab = Slab::new(1u32, host(PAGE));
    let (Ok(a), Ok(b)) = (slab.put(b"abc", 1), slab.put(b"xyz", 1)) else { panic!("test: two extents fit") };
    slab.seal();
    drop(a);
    assert!(matches!(slab.put(b"new", 1), Err(SlabRefusal::Full { free: 0, .. })), "a returned run is not given out");
    assert!(matches!(slab.adopt(Place { at: 0, len: 3 }, 1), Err(SlabRefusal::Taken(_))), "nor taken back by place");
    assert_eq!(b.read(|bytes| bytes == b"xyz"), true);
    assert!(!slab.empty());
    drop(b);
    assert!(slab.empty(), "every extent returned: its owner may let the region go");
}

// what this catches: forms written over each other, or a slab whose dead blocks never return their space. Extents
// hold what was put, aligned; dropping them returns the space, merged, until the slab is whole again.
#[test]
fn extents_hold_their_bytes_and_return_their_space_when_dropped() {
    let slab = Slab::new(1u32, host(PAGE));
    let tokens: Vec<u8> = [1i32, 2, 3].iter().flat_map(|t| t.to_le_bytes()).collect();
    let (Ok(a), Ok(b), Ok(c)) = (slab.put(b"abc", 1), slab.put(&tokens, 4), slab.put(b"xyz", 1)) else { panic!("test: three extents fit") };
    assert_eq!(a.read(|bytes| bytes.to_vec()), b"abc");
    assert_eq!(b.read(|bytes| bytemuck::cast_slice::<u8, i32>(bytes).to_vec()), vec![1, 2, 3]);
    assert_eq!(c.read(|bytes| bytes.to_vec()), b"xyz");
    assert_eq!(b.run.at % 4, 0);
    drop(b);
    assert!(!slab.empty());
    drop(a);
    drop(c);
    assert!(slab.empty());
}

// what this catches: a full slab that overwrites, or one that never reuses freed space. A put that does not fit is
// refused with what is free; space a dead block returned is taken again.
#[test]
fn a_full_slab_refuses_and_a_freed_run_is_reused() {
    let slab = Slab::new(2u32, host(PAGE));
    let half = vec![7u8; PAGE / 2];
    let Ok(first) = slab.put(&half, 1) else { panic!("test: half fits") };
    let Ok(second) = slab.put(&half, 1) else { panic!("test: the other half fits") };
    assert_eq!(slab.put(b"one more", 1).err(), Some(SlabRefusal::Full { len: 8, free: 0 }));
    drop(first);
    let Ok(again) = slab.put(b"reused", 1) else { panic!("test: freed space is reused") };
    assert_eq!(again.run.at, 0);
    drop(second);
}

// what this catches: a form lost or changed by a move between tiers. A mapped slab is demoted to flash by the OS's
// paging and read back: its extents' bytes are the same and still where they were.
#[test]
fn a_slab_paged_to_flash_reads_back_unchanged() {
    let Ok(dir) = tempfile::tempdir() else { panic!("test: a temp dir") };
    let region = match Region::mapped(TierKind::Ram, &dir.path().join("slab"), PAGE) {
        Ok(region) => region,
        Err(refusal) => panic!("test: a mapped region: {refusal:?}"),
    };
    let slab = Slab::new(3u32, region);
    let Ok(extent) = slab.put(b"her result, kept", 1) else { panic!("test: it fits") };
    let moved = slab.start(&Mapping as &dyn Link<u32>, Placement::Paged).map(|_| ());
    assert!(moved.is_ok());
    assert_eq!(slab.placement(), Placement::Paged);
    assert_eq!(extent.read(|bytes| bytes.to_vec()), b"her result, kept");
    let up = slab.start(&Mapping as &dyn Link<u32>, Placement::Resident(TierKind::Ram)).map(|_| ());
    assert!(up.is_ok());
    assert_eq!(extent.read(|bytes| bytes.to_vec()), b"her result, kept");
    assert!(Arc::ptr_eq(extent.slab(), &slab));
}

/// A link held inside its start until the test lets it go: the OS paging a region in or out.
struct Gated {
    inside: std::sync::mpsc::Sender<()>,
    go: std::sync::Mutex<std::sync::mpsc::Receiver<()>>,
}

impl Link<u32> for Gated {
    fn name(&self) -> &'static str {
        "gated"
    }
    fn start(&self, block: &crate::Block<u32>, to: Placement) -> Result<crate::link::Transfer, crate::link::LinkRefusal> {
        assert!(self.inside.send(()).is_ok(), "the test hears the move begin");
        let Ok(go) = self.go.lock() else { panic!("test: the gate") };
        assert!(go.recv().is_ok(), "the test lets the move finish");
        Ok(crate::link::Transfer::in_place(block.region().len(), std::time::Instant::now(), to, Box::new(crate::link::Landed)))
    }
}

// what this catches (Codex, review of 125f916bd1): a move that stalls everything on its slab while the OS pages it.
// While a link is held inside its start, another thread reads a form, drops one (its space returns) and takes a free
// run, all without waiting for the move; only writing new bytes waits, since a write between a demote's flush and
// its release would be dropped with the page.
#[test]
fn a_move_in_progress_stalls_no_reader_and_no_free_space() {
    let slab = Slab::new(3u32, host(PAGE));
    const ALIGN: usize = 8;
    let run = b"gone".len().next_multiple_of(ALIGN); // the run its drop gives back
    let (kept, gone) = match (slab.put(b"kept", ALIGN), slab.put(b"gone", ALIGN)) {
        (Ok(kept), Ok(gone)) => (kept, gone),
        _ => panic!("test: two extents"),
    };
    let (inside, entered) = std::sync::mpsc::channel();
    let (go, gate) = std::sync::mpsc::channel();
    let link = Arc::new(Gated { inside, go: std::sync::Mutex::new(gate) });
    // Scoped threads: the move and the reader borrow the slab and are joined before the scope ends.
    std::thread::scope(|scope| {
        let mover = scope.spawn(|| slab.start(link.as_ref() as &dyn Link<u32>, Placement::Resident(TierKind::Unified)).is_ok());
        assert!(entered.recv().is_ok(), "the move is inside its link");
        let beside = scope.spawn(|| {
            let read = kept.read(<[u8]>::to_vec);
            drop(gone);
            let free = slab.space.lock().take(run, ALIGN).is_some();
            (read, free)
        });
        let (read, free) = match beside.join() {
            Ok(done) => done,
            Err(_) => panic!("test: the reader beside the move"),
        };
        assert_eq!((read, free), (b"kept".to_vec(), true), "read, given back and taken while the move was held");
        assert!(go.send(()).is_ok());
        assert!(matches!(mover.join(), Ok(true)));
    });
    assert_eq!(slab.placement(), Placement::Resident(TierKind::Unified));
}

// what this catches: a form written in place that reads back wrong, or a reservation given up that leaks its space
// (a refused checkpoint take would shrink her slab at every attempt). Committed, the extent holds what was written
// at its alignment; dropped uncommitted, the slab is whole again; a base not aligned to the form is refused.
#[test]
fn a_reserved_run_is_written_in_place_and_returns_its_space_when_given_up() {
    let slab = Slab::new(5u32, host(PAGE));
    let Ok(_lead) = slab.put(b"x", 1) else { panic!("test: one byte fits") };
    let Ok(mut reserved) = slab.reserve(12, 4) else { panic!("test: twelve bytes fit") };
    reserved.bytes_mut().copy_from_slice(bytemuck::cast_slice(&[7i32, 8, 9]));
    let kept = reserved.commit();
    assert_eq!(kept.run.at % 4, 0);
    assert_eq!(kept.read(|bytes| bytemuck::cast_slice::<u8, i32>(bytes).to_vec()), vec![7, 8, 9]);
    let free = slab.space.lock().free_bytes();
    let Ok(given_up) = slab.reserve(64, 8) else { panic!("test: sixty-four bytes fit") };
    drop(given_up);
    assert_eq!(slab.space.lock().free_bytes(), free);
    assert_eq!(slab.reserve(0, 1).err(), Some(SlabRefusal::Empty));
    assert_eq!(slab.reserve(8, 1 << 62).err(), Some(SlabRefusal::Misaligned { align: 1 << 62 })); // no base is a multiple of 2^62
}

// what this catches (Codex's review of c1eab39650): `reserve` takes any `usize`, and with byte zero taken a length of
// `usize::MAX` made `start + len` wrap below the free run's end, handing out a "run" the size of the address space
// for a writer to fill. Every sum is checked now: an impossible length or a zero alignment is refused, in debug and
// release alike, and the slab's free space is what it was.
#[test]
fn a_run_no_slab_can_hold_is_refused_and_takes_nothing() {
    let slab = Slab::new(6u32, host(PAGE));
    let Ok(_lead) = slab.put(b"x", 1) else { panic!("test: one byte fits") };
    let free = slab.space.lock().free_bytes();
    for len in [usize::MAX, usize::MAX - 1, PAGE] {
        assert_eq!(slab.reserve(len, 1).err(), Some(SlabRefusal::Full { len, free }));
    }
    assert_eq!(slab.reserve(8, 0).err(), Some(SlabRefusal::Misaligned { align: 0 }));
    assert_eq!(slab.reserve(8, usize::MAX).err(), Some(SlabRefusal::Misaligned { align: usize::MAX })); // no base is its multiple
    assert_eq!(slab.space.lock().free_bytes(), free);
}

// what this catches: a restored slab handing out a byte twice, or a form outside the file. Forms are taken back
// exactly where a stop recorded them; an overlap, a run past the slab, an empty run and a misplaced one are each
// refused and take nothing, and the adopted extents return their space like any other.
#[test]
fn a_restored_slabs_forms_are_taken_back_where_they_lie_and_never_twice() {
    let slab = Slab::new(1u32, host(PAGE));
    let (Ok(a), Ok(b)) = (slab.put(b"first", 1), slab.put(&[7u8; 64], 64)) else { panic!("test: two forms fit") };
    let (a_at, b_at) = (a.place().at, b.place().at);
    std::mem::forget((a, b)); // the stop: the bytes stay, the extents are gone with the core

    let again = Slab::new(2u32, host(PAGE));
    again.block_mut(|block| {
        let from = slab.held.read();
        // SAFETY: test: both regions are PAGE bytes, distinct, and no extent of `again` exists yet.
        unsafe { std::ptr::copy_nonoverlapping(from.region().as_ptr().as_ptr(), block.region().as_ptr().as_ptr(), PAGE) };
    });
    let Ok(first) = again.adopt(Place { at: a_at, len: 5 }, 1) else { panic!("test: the first form is taken back") };
    let Ok(rows) = again.adopt(Place { at: b_at, len: 64 }, 64) else { panic!("test: the second form is taken back") };
    assert_eq!(first.read(|bytes| bytes.to_vec()), b"first");
    assert_eq!(rows.read(|bytes| bytes.to_vec()), vec![7u8; 64]);
    assert_eq!(again.adopt(Place { at: b_at + 32, len: 64 }, 1).err(), Some(SlabRefusal::Taken(Place { at: b_at + 32, len: 64 })));
    assert_eq!(again.adopt(Place { at: PAGE - 8, len: 16 }, 1).err(), Some(SlabRefusal::Taken(Place { at: PAGE - 8, len: 16 })));
    assert_eq!(again.adopt(Place { at: usize::MAX, len: 2 }, 1).err(), Some(SlabRefusal::Taken(Place { at: usize::MAX, len: 2 })));
    assert_eq!(again.adopt(Place { at: PAGE - 64, len: 0 }, 1).err(), Some(SlabRefusal::Empty));
    assert_eq!(again.adopt(Place { at: b_at + 1, len: 8 }, 64).err(), Some(SlabRefusal::Misaligned { align: 64 }));
    assert_eq!(again.adopt(Place { at: PAGE - 64, len: 8 }, 0).err(), Some(SlabRefusal::Misaligned { align: 0 }));
    drop((first, rows));
    assert!(again.empty(), "adopted forms return their space when dropped");
}
