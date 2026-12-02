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
    let moved = slab.moving(|block| <Mapping as Link<u32>>::start(&Mapping, block, Placement::Paged).map(|_| ()));
    assert!(moved.is_ok());
    assert_eq!(slab.placement(), Placement::Paged);
    assert_eq!(extent.read(|bytes| bytes.to_vec()), b"her result, kept");
    let up = slab.moving(|block| <Mapping as Link<u32>>::start(&Mapping, block, Placement::Resident(TierKind::Ram)).map(|_| ()));
    assert!(up.is_ok());
    assert_eq!(extent.read(|bytes| bytes.to_vec()), b"her result, kept");
    assert!(Arc::ptr_eq(extent.slab(), &slab));
}
