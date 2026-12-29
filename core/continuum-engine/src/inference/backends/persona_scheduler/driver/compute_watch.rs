//! The step that grows the device's compute is named. A compute buffer is reserved once for the worst case at launch
//! and each mind's kept graph is megabytes (measured offline on the same model, examples/step_memory.rs), yet the M5
//! read 31.7 GB of compute 75 s after a start (08e0e8fbf6, 2026-12-18 01:03Z) with nothing saying which step asked
//! for it. Said only when compute passes the most it has been by a sixteenth, so a compute that doubles ten times is
//! forty lines and a steady one is none.

use super::*;
use crate::inference::engine_time::Work;

/// The most compute this engine has said, in bytes.
#[derive(Debug, Default)]
pub(super) struct ComputeWatch {
    said: u64,
}

/// What the step that just landed was.
pub(super) struct Landed {
    pub mind: PersonaId,
    pub work: Work,
    pub tokens: u64,
    pub at: u64,
    pub switched: bool,
}

impl ComputeWatch {
    /// Whether `compute` is news: past the most said by a sixteenth of it.
    fn grew(&mut self, compute: u64) -> Option<u64> {
        let was = self.said;
        (compute > was.saturating_add(was / 16)).then(|| {
            self.said = compute;
            was
        })
    }
}

impl Driver<'_, '_> {
    pub(super) fn watch_compute(&mut self, landed: &Landed) {
        let Some(account) = self.engine.tier().device_account() else { return };
        let Some(was) = self.compute.grew(account.compute) else { return };
        continuum_base::probe!(class = "persona.engine.compute_grew", persona = %landed.mind.0, work = ?landed.work, tokens = landed.tokens, at = landed.at,
            switched = landed.switched, bound = self.bound() as u64, was = was, compute = account.compute, kept_graphs = self.engine.tier().kept_graph_bytes(),
            allocated = account.allocated, working_set = account.working_set, "the step after which the device's compute passed the most it had been");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // what this catches: a line per step while compute holds or creeps (the probe file filled in minutes on
    // 2026-12-12), or growth past the last said going unsaid
    #[test]
    fn compute_is_said_when_it_passes_the_most_said_by_a_sixteenth() {
        let mut watch = ComputeWatch::default();
        assert_eq!(watch.grew(1_600), Some(0), "the first reading");
        assert_eq!(watch.grew(1_600), None);
        assert_eq!(watch.grew(1_700), None, "a creep within a sixteenth");
        assert_eq!(watch.grew(1_701), Some(1_600));
        assert_eq!(watch.grew(900), None, "a fall is not growth");
    }
}
