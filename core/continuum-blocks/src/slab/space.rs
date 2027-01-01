//! A slab's free space: first fit over free runs kept in offset order, neighbours merged when a run returns, so a slab
//! whose blocks all die is one free run again.

/// A run of a slab's bytes, `[at, at + len)`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Run {
    pub(crate) at: usize,
    pub(crate) len: usize,
}

pub(crate) struct Space {
    /// The free runs, or `None` once sealed: nothing is given out again and a returned run is not kept.
    free: Option<Vec<Run>>,
    /// Bytes of runs given out and not returned.
    taken: usize,
}

impl Space {
    pub(crate) fn new(len: usize) -> Self {
        Self { free: Some(vec![Run { at: 0, len }]), taken: 0 }
    }

    /// `len` bytes starting at a multiple of `align`, from the first free run that holds them. A length or alignment
    /// no run can hold (a zero alignment, a sum past `usize`) finds none: every sum is checked, so nothing wraps into
    /// a run that looks free.
    pub(crate) fn take(&mut self, len: usize, align: usize) -> Option<Run> {
        let free = self.free.as_mut()?;
        let (i, start, end) = free.iter().enumerate().find_map(|(i, run)| {
            let start = run.at.checked_next_multiple_of(align)?;
            let end = start.checked_add(len)?;
            (end <= run.at + run.len).then_some((i, start, end)) // a free run lies inside the slab: its end cannot wrap
        })?;
        let run = free.remove(i);
        let after = Run { at: end, len: run.at + run.len - end };
        let before = Run { at: run.at, len: start - run.at };
        for left in [after, before] {
            if left.len > 0 {
                free.insert(i, left);
            }
        }
        self.taken += len;
        Some(Run { at: start, len })
    }

    /// Exactly `run`, when all of it is free (a restored slab's forms are taken where its file holds them). `None`
    /// when any byte of it is taken already or lies past the slab; the sum is checked.
    pub(crate) fn take_at(&mut self, run: Run) -> Option<Run> {
        let end = run.at.checked_add(run.len)?;
        let free = self.free.as_mut()?;
        let i = free.iter().position(|free| free.at <= run.at && end <= free.at + free.len)?;
        let from = free.remove(i);
        let after = Run { at: end, len: from.at + from.len - end };
        let before = Run { at: from.at, len: run.at - from.at };
        for left in [after, before] {
            if left.len > 0 {
                free.insert(i, left);
            }
        }
        self.taken += run.len;
        Some(run)
    }

    /// Return `run`, merged with the free runs it touches. Sealed, it is counted back and never given out again.
    pub(crate) fn give(&mut self, run: Run) {
        self.taken = self.taken.saturating_sub(run.len);
        let Some(free) = self.free.as_mut() else { return };
        let i = free.partition_point(|free| free.at < run.at);
        free.insert(i, run);
        if i + 1 < free.len() && free[i].at + free[i].len == free[i + 1].at {
            free[i].len += free.remove(i + 1).len;
        }
        if i > 0 && free[i - 1].at + free[i - 1].len == free[i].at {
            free[i - 1].len += free.remove(i).len;
        }
    }

    /// No run is given out from here on, whatever is returned.
    pub(crate) fn seal(&mut self) {
        self.free = None;
    }

    /// Whether nothing is taken: every extent returned.
    pub(crate) fn empty(&self) -> bool {
        self.taken == 0
    }

    pub(crate) fn free_bytes(&self) -> usize {
        self.free.iter().flatten().map(|run| run.len).sum()
    }
}
