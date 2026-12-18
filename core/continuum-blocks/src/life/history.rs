//! A short history of a block's own states with what each cost, and what the block has cost over its life (Joel,
//! 2026-12-02: "Can even keep a small history of its states. You'd find the expensive objects and optimize them").

use std::collections::VecDeque;
use std::num::NonZeroUsize;
use std::time::Duration;

use parking_lot::Mutex;

use super::{Change, Form};

/// One state the block passed through.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Entry<F> {
    /// The frame it happened in (its birth frame for `Born`, its last for `Died`).
    pub frame: u64,
    pub change: Change<F>,
    /// How long making a form took, for `Made`.
    pub took: Option<Duration>,
    /// The bytes the form holds, for `Made`.
    pub bytes: usize,
}

/// What a block has cost over its life.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Cost {
    /// Forms made, and the time making them took.
    pub makes: u64,
    pub making: Duration,
    /// Bytes its made forms hold.
    pub bytes: usize,
}

impl Cost {
    fn add(&mut self, took: Duration, bytes: usize) {
        self.makes += 1;
        self.making += took;
        self.bytes += bytes;
    }
}

/// The recent states, the lifetime cost, each form's own cost, and the last frame anything happened in.
struct Kept<F> {
    entries: VecDeque<Entry<F>>,
    cost: Cost,
    forms: Box<[Cost]>,
    last: u64,
}

pub struct History<F: Form> {
    keep: NonZeroUsize,
    born: u64,
    kept: Mutex<Kept<F>>,
}

impl<F: Form> History<F> {
    pub fn new(keep: NonZeroUsize, born: u64) -> Self {
        let forms = F::ALL.iter().map(|_| Cost::default()).collect();
        Self { keep, born, kept: Mutex::new(Kept { entries: VecDeque::with_capacity(keep.get()), cost: Cost::default(), forms, last: born }) }
    }

    /// Record `entry`: the newest `keep` are held, the lifetime cost sums every one.
    pub fn record(&self, entry: Entry<F>) {
        let mut kept = self.kept.lock();
        if let (Some(took), Change::Made(form)) = (entry.took, entry.change) {
            let Kept { cost, forms, .. } = &mut *kept;
            cost.add(took, entry.bytes);
            forms[form.slot()].add(took, entry.bytes);
        }
        kept.last = kept.last.max(entry.frame);
        if kept.entries.len() == self.keep.get() {
            kept.entries.pop_front();
        }
        kept.entries.push_back(entry);
    }

    /// The last frame anything happened in.
    pub fn last_frame(&self) -> u64 {
        self.kept.lock().last
    }

    /// The frame it was born in.
    pub fn born(&self) -> u64 {
        self.born
    }

    /// What making `form` has cost it.
    pub fn form_cost(&self, form: F) -> Cost {
        self.kept.lock().forms[form.slot()]
    }

    pub fn entries(&self) -> Vec<Entry<F>> {
        self.kept.lock().entries.iter().copied().collect()
    }

    pub fn cost(&self) -> Cost {
        self.kept.lock().cost
    }
}
