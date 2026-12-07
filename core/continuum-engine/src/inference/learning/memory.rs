//! Memory reserved for one learner command. The guards own the reservation and the
//! measured rows limit which native allocator may spend it.
use std::cell::Cell;

use llama::{BufferType, MemoryRole, MemoryRow, OptimizerLease, ReplyAdmission, Role, Slot};

use crate::inference::llama_server::LeaseKind;
use crate::resources::{LeaseGuard, LeaseView, ResourceKind};

/// Built from the same measured rows and guarded leases used to admit the command.
pub struct LearningMemory {
    rows: Vec<(MemoryRow, Cell<u64>)>,
    leases: Vec<(LeaseKind, u64, LeaseView)>,
}

impl LearningMemory {
    /// Refuse incomplete coverage before passing a non-owning view to the native learner.
    pub fn from_rows(
        rows: Vec<MemoryRow>,
        leases: &[(LeaseKind, u64, LeaseGuard)],
    ) -> Result<Self, &'static str> {
        if rows
            .iter()
            .any(|row| row.role == MemoryRole::SharedComputeHeld)
        {
            return Err("already-held workspace is evidence, not a reservation");
        }
        let mut views = Vec::with_capacity(leases.len());
        for (kind, resource, host) in [
            (LeaseKind::Ram, ResourceKind::Ram, true),
            (LeaseKind::Vram, ResourceKind::Vram, false),
        ] {
            let mut guards = leases.iter().filter(|(class, _, _)| *class == kind);
            let needed = rows
                .iter()
                .filter(|row| row.host == host && row.role.leases())
                .try_fold(0u64, |sum, row| sum.checked_add(row.bytes))
                .ok_or("learning memory size overflow")?;
            match (needed, guards.next()) {
                (0, None) => {}
                (bytes, Some((_, reserved, guard))) if *reserved == bytes => {
                    let view = guard.view().ok_or("learning grant retired")?;
                    if view.kind() != resource
                        || view.bytes_at(continuum_base::time::EpochMs::now().millis()) < bytes
                    {
                        return Err(
                            "learning grant has insufficient coverage for this memory class",
                        );
                    }
                    views.push((kind, bytes, view));
                }
                _ => return Err("learning rows do not match the guarded reservation"),
            }
            if guards.next().is_some() {
                return Err("multiple learning guards for one memory class");
            }
        }
        Ok(Self {
            rows: rows.into_iter().map(|row| (row, Cell::new(0))).collect(),
            leases: views,
        })
    }

    fn row(&self, buffer: BufferType, kind: MemoryRole) -> Option<&(MemoryRow, Cell<u64>)> {
        let name = buffer.name().ok()?;
        let device = buffer.device().transpose().ok()?.unwrap_or("host"); // ggml names a device-less host allocator this way in the measurement.
        self.rows.iter().find(|(row, _)| {
            row.role == kind
                && row.host == buffer.is_host()
                && row.buffer_type == name
                && row.device == device
        })
    }

    fn covered(&self, host: bool) -> bool {
        let kind = if host {
            LeaseKind::Ram
        } else {
            LeaseKind::Vram
        };
        self.leases.iter().any(|(class, bytes, guard)| {
            *class == kind
                && guard.bytes_at(continuum_base::time::EpochMs::now().millis()) >= *bytes
        })
    }
}

impl ReplyAdmission for LearningMemory {
    /// `held` is what the shared buffer already holds and `required` what the reply's graph needs in it
    /// (ggml_backend_sched_alloc_graph_admitted: only `required - held` is allocated, and nothing when the
    /// graph fits in what is held). A graph within the buffer is admitted whatever the buffer's size (admitting by
    /// `required.max(held)` refused every lesson smaller than what serving had grown the buffer to, the M5 06:33Z);
    /// past it, the buffer's [`WorkspaceGrant`] decides.
    fn workspace(&self, buffer: BufferType, required: u64, held: u64) -> bool {
        let bound = self.row(buffer, MemoryRole::SharedComputeRequired);
        let growth = self.row(buffer, MemoryRole::SharedComputeGrowth);
        let grant = match (bound, growth) {
            (Some((bound, _)), Some((growth, _))) => Some(WorkspaceGrant { bound: bound.bytes, growth: growth.bytes, covered: self.covered(growth.host) }),
            _ => None,
        };
        let admitted = WorkspaceGrant::admits(grant, required, held);
        if !admitted {
            // a refusal names which bound refused: no grant for this buffer, a graph past its bound, growth past
            // the growth leased, or a lease no longer covering it
            continuum_base::probe!(class = "learning.workspace.refused", buffer = ?buffer.name(), required, held,
                grant = ?grant, "a reply's workspace was refused before it grew"); // grant: None when no row was measured for this buffer
        }
        admitted
    }
}

fn optimizer_row(role: Role) -> MemoryRole {
    match role {
        Role::Static => MemoryRole::OptimizerStatic,
        Role::Host => MemoryRole::OptimizerHost,
    }
}

impl OptimizerLease for LearningMemory {
    fn admit(&self, slot: Slot, bytes: u64) -> bool {
        let Some((row, charged)) = self.row(slot.device, optimizer_row(slot.role)) else {
            return false;
        };
        let Some(next) = charged.get().checked_add(bytes) else {
            return false;
        };
        if next > row.bytes || !self.covered(row.host) {
            return false;
        }
        charged.set(next);
        true
    }

    fn release(&self, slot: Slot, bytes: u64) {
        if let Some((_, charged)) = self.row(slot.device, optimizer_row(slot.role)) {
            if let Some(left) = charged.get().checked_sub(bytes) {
                charged.set(left);
            }
        }
    }
}

/// Whether a reply's graph may take `required` bytes of a shared buffer already holding `held`, against
/// the row `measured` for her seat (none: no row for this buffer) and whether her lease still covers it.
/// Only growth past `held` spends memory, so a graph within the buffer is admitted whatever its size.
/// What a lesson was granted of one shared compute buffer: the most its graph may need in all (`bound`, measured,
/// never leased), the growth past what the buffer held that was leased (`growth`), and whether that lease still
/// covers it. Absolute requirement and incremental lease stay distinct (Codex on slice 2): a graph past what the
/// buffer holds now is admitted only within both, so a buffer that held less than when it was priced cannot grow
/// past the lease.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct WorkspaceGrant {
    bound: u64,
    growth: u64,
    covered: bool,
}

impl WorkspaceGrant {
    /// Whether a graph needing `required` of a buffer holding `held` may allocate under `grant`.
    fn admits(grant: Option<Self>, required: u64, held: u64) -> bool {
        match (required.checked_sub(held), grant) {
            (None | Some(0), _) => true, // within what the buffer holds: nothing grows
            (Some(_), None) => false,
            (Some(growth), Some(grant)) => grant.covered && required <= grant.bound && growth <= grant.growth,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::WorkspaceGrant;

    // what this catches: a seat refused because serving had grown the shared buffer past her measured row
    // although her graph fit in it (the M5 06:33Z: required 1,795,324,768 within held 4,617,194,784); a tile
    // refused whose growth its lease covers (Codex's case: held 1,000, required 1,064, growth leased 64); and
    // growth past the lease when the buffer holds less than when priced, past the bound, or past a lapsed lease.
    #[test]
    fn only_growth_past_what_the_buffer_holds_is_checked_against_her_grant() {
        let grant = |bound, growth, covered| Some(WorkspaceGrant { bound, growth, covered });
        assert!(WorkspaceGrant::admits(grant(3_911_758_624, 0, true), 1_795_324_768, 4_617_194_784), "a graph within the buffer");
        assert!(WorkspaceGrant::admits(None, 1_795_324_768, 4_617_194_784), "within the buffer, no grant is spent");
        assert!(WorkspaceGrant::admits(grant(1_064, 64, true), 1_064, 1_000), "growth within its lease, covered");
        assert!(!WorkspaceGrant::admits(grant(1_064, 64, true), 1_064, 900), "the buffer holds less than priced: growth past the lease");
        assert!(!WorkspaceGrant::admits(grant(1_064, 64, true), 1_065, 1_001), "a graph past its bound");
        assert!(!WorkspaceGrant::admits(grant(1_064, 64, false), 1_064, 1_000), "growth past a lapsed lease");
        assert!(!WorkspaceGrant::admits(None, 1_064, 1_000), "growth on a buffer it has no grant for");
    }
}
