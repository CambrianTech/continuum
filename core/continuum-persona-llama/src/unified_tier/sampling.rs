//! Which steady steps are timed while the engine part is watched (`sage/observe`, `ENGINE_PART`).
//!
//! The two steps after a bind are always timed (what a switch costs). A node whose minds stay bound takes no bind for
//! minutes (the M5, 2026-12-29 18:50-18:56Z: none in six minutes with the switch at `Kernels`), so a watched engine
//! also times its steady steps: for each width (how many minds one step carries), the steps whose count since the
//! switch came on is a power of two. A width is explained by a handful of steps, and the cost of watching falls as it
//! is watched longer.

/// The steady steps seen at each width since the engine part was last watched.
#[derive(Debug, Default)]
pub(super) struct Sampling {
    /// By width: `seen[k]` counts the steps that carried `k + 1` minds.
    seen: Vec<u64>,
}

impl Sampling {
    /// Whether this step, carrying `minds`, is one to time. Unwatched, nothing is counted and the counts start over,
    /// so the next watch times each width's first step again.
    pub(super) fn times(&mut self, watched: bool, minds: usize) -> bool {
        if !watched {
            self.seen.clear();
            return false;
        }
        let Some(width) = minds.checked_sub(1) else {
            return false; // a step that carries nobody is not a step
        };
        if self.seen.len() <= width {
            self.seen.resize(width + 1, 0); // cold: once per width per watch
        }
        self.seen[width] += 1;
        self.seen[width].is_power_of_two()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // what this catches: a watched engine that never times a steady step (only the two after a bind), so a node whose
    // minds stay bound explains nothing; or one that times every step and runs each a kernel at a time.
    #[test]
    fn each_width_is_timed_at_its_doubling_counts_and_starts_over_when_unwatched() {
        let mut sampling = Sampling::default();
        assert!(!sampling.times(false, 1), "unwatched: nothing is timed");
        let alone: [bool; 8] = std::array::from_fn(|_| sampling.times(true, 1));
        assert_eq!(alone, [true, true, false, true, false, false, false, true], "steps 1, 2, 4 and 8 of a width");
        assert!(sampling.times(true, 3), "another width has its own count: its first step is timed");
        assert!(!sampling.times(true, 1), "the ninth step alone is not");
        assert!(!sampling.times(false, 1));
        assert!(sampling.times(true, 1), "watched again: the count started over");
        assert!(!sampling.times(true, 0), "nobody carried: nothing to time");
    }
}
