//! A slab's free space: first fit over free runs kept in offset order, neighbours merged when a run returns, so a slab
//! whose blocks all die is one free run again.

/// A run of a slab's bytes, `[at, at + len)`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Run {
    pub(crate) at: usize,
    pub(crate) len: usize,
}

pub(crate) struct Space {
    free: Vec<Run>,
    len: usize,
}

impl Space {
    pub(crate) fn new(len: usize) -> Self {
        Self { free: vec![Run { at: 0, len }], len }
    }

    /// `len` bytes starting at a multiple of `align`, from the first free run that holds them.
    pub(crate) fn take(&mut self, len: usize, align: usize) -> Option<Run> {
        let (i, start) = self.free.iter().enumerate().find_map(|(i, run)| {
            let start = run.at.next_multiple_of(align);
            (start + len <= run.at + run.len).then_some((i, start))
        })?;
        let run = self.free.remove(i);
        let after = Run { at: start + len, len: run.at + run.len - (start + len) };
        let before = Run { at: run.at, len: start - run.at };
        for left in [after, before] {
            if left.len > 0 {
                self.free.insert(i, left);
            }
        }
        Some(Run { at: start, len })
    }

    /// Return `run`, merged with the free runs it touches.
    pub(crate) fn give(&mut self, run: Run) {
        let i = self.free.partition_point(|free| free.at < run.at);
        self.free.insert(i, run);
        if i + 1 < self.free.len() && self.free[i].at + self.free[i].len == self.free[i + 1].at {
            self.free[i].len += self.free.remove(i + 1).len;
        }
        if i > 0 && self.free[i - 1].at + self.free[i - 1].len == self.free[i].at {
            self.free[i - 1].len += self.free.remove(i).len;
        }
    }

    /// Whether nothing is taken: every extent returned.
    pub(crate) fn empty(&self) -> bool {
        self.free == [Run { at: 0, len: self.len }]
    }

    pub(crate) fn free_bytes(&self) -> usize {
        self.free.iter().map(|run| run.len).sum()
    }
}
