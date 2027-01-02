//! Injected faults for tests of code that fences through [`super::fence`] or copies a file's written ranges
//! ([`crate::mapped_region::MappedRegion::copy_written`]).
//! Compiled only for tests and the `test-fixtures` feature, never into a release binary.

use std::cell::Cell;

thread_local! {
    static FAIL_FENCE: Cell<bool> = const { Cell::new(false) };
    static COPY_ROOM: Cell<Option<u64>> = const { Cell::new(None) };
}

/// How many of `wanted` bytes a copy on this thread may still write: all of them unless a test gave the drive a
/// size ([`with_copy_room`]), and then what is left of it, taken here.
pub(crate) fn copy_allowance(wanted: u64) -> u64 {
    COPY_ROOM.with(|room| match room.get() {
        None => wanted,
        Some(left) => {
            let allowed = wanted.min(left);
            room.set(Some(left - allowed));
            allowed
        }
    })
}

/// Runs `f` with the drive holding room for exactly `bytes` more of a copy on this thread: the copy writes them and
/// then fails as a full drive does, at the same byte every run. Restores after.
pub fn with_copy_room(bytes: u64, f: impl FnOnce()) {
    struct Reset;
    impl Drop for Reset {
        fn drop(&mut self) {
            COPY_ROOM.with(|room| room.set(None));
        }
    }
    COPY_ROOM.with(|room| room.set(Some(bytes)));
    let _reset = Reset;
    f();
}

pub(super) fn fence_fails() -> bool {
    FAIL_FENCE.with(Cell::get)
}

/// Runs `f` with every durability fence on this thread failing, then restores.
pub fn with_failed_fence(f: impl FnOnce()) {
    struct Reset;
    impl Drop for Reset {
        fn drop(&mut self) {
            FAIL_FENCE.with(|fail| fail.set(false));
        }
    }
    FAIL_FENCE.with(|fail| fail.set(true));
    let _reset = Reset;
    f();
}
