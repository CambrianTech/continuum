//! A block's own record of how its forms are used: how often each was read, the frame it was last read in, and the
//! frame something expects to read it in. The cache reads this state to decide what to make ahead and what to let go.

use std::sync::atomic::{AtomicU64, Ordering};

use super::Form;

/// No expected frame: nothing expects a read.
const NONE: u64 = u64::MAX;

#[derive(Debug)]
struct Use {
    reads: AtomicU64,
    last: AtomicU64,
    expected: AtomicU64,
}

impl Use {
    const fn new() -> Self {
        Self { reads: AtomicU64::new(0), last: AtomicU64::new(0), expected: AtomicU64::new(NONE) }
    }
}

/// How one form of a block has been used.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Usage {
    pub reads: u64,
    /// The frame it was last read in.
    pub last: Option<u64>,
    /// The earliest frame something expects to read it in.
    pub expected: Option<u64>,
}

/// Each form's use, by its slot.
#[derive(Debug)]
pub struct Reads<F: Form> {
    forms: Box<[Use]>,
    kind: std::marker::PhantomData<F>,
}

impl<F: Form> Default for Reads<F> {
    fn default() -> Self {
        Self { forms: F::ALL.iter().map(|_| Use::new()).collect(), kind: std::marker::PhantomData }
    }
}

impl<F: Form> Reads<F> {
    pub fn read(&self, form: F, frame: u64) {
        let used = &self.forms[form.slot()];
        used.reads.fetch_add(1, Ordering::Relaxed);
        used.last.fetch_max(frame, Ordering::Relaxed);
        // An expectation at or before this read is met, so it is spent; none, or a later one, stands.
        let mut expected = used.expected.load(Ordering::Acquire);
        while expected <= frame {
            match used.expected.compare_exchange(expected, NONE, Ordering::AcqRel, Ordering::Acquire) {
                Ok(_spent) => break,
                Err(moved) => expected = moved, // an earlier expectation landed meanwhile: judge it against this read
            }
        }
    }

    /// Something expects to read `form` in `frame`: the earliest expectation is kept.
    pub fn foresee(&self, form: F, frame: u64) {
        self.forms[form.slot()].expected.fetch_min(frame, Ordering::AcqRel);
    }

    pub fn usage(&self, form: F) -> Usage {
        let used = &self.forms[form.slot()];
        let reads = used.reads.load(Ordering::Relaxed);
        let expected = used.expected.load(Ordering::Acquire);
        Usage { reads, last: (reads > 0).then(|| used.last.load(Ordering::Relaxed)), expected: (expected != NONE).then_some(expected) }
    }
}
