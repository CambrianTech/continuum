//! Memory reserved for one learner command. The guards own the reservation and the
//! measured rows limit which native allocator may spend it.
use std::cell::Cell;

use llama::{BufferType, MemoryRole, MemoryRow, OptimizerLease, ReplyAdmission, Role, Slot};

use crate::inference::llama_server::LeaseKind;
use crate::resources::{LeaseGuard, ResourceKind};

/// Built from the same measured rows and guarded leases used to admit the command.
pub struct LearningMemory {
    rows: Vec<(MemoryRow, Cell<u64>)>,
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
                    // an elastic lease may hold less than measured: the tile was sized to what it holds
                    if view.kind() != resource {
                        return Err("learning grant covers another memory class");
                    }
                }
                _ => return Err("learning rows do not match the guarded reservation"),
            }
            if guards.next().is_some() {
                return Err("multiple learning guards for one memory class");
            }
        }
        Ok(Self {
            rows: rows.into_iter().map(|row| (row, Cell::new(0))).collect(),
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
}

impl ReplyAdmission for LearningMemory {
    /// Compare against the original per-buffer measurement. The current elastic grant
    /// spans the device and is reported with the walk, never inferred from this row.
    fn workspace(&self, buffer: BufferType, required: u64, held: u64) -> bool {
        let measured = self.row(buffer, MemoryRole::SharedComputeGrowth).map(|(growth, _)| growth.bytes);
        let growth = required.saturating_sub(held);
        if measured.is_none_or(|bytes| growth > bytes) {
            continuum_base::probe!(class = "learning.workspace.grew", buffer = ?buffer.name(), required, held, measured = ?measured,
                "workspace growth exceeded its original measurement");
        }
        true
    }
}

fn optimizer_row(role: Role) -> MemoryRole {
    match role {
        Role::Static => MemoryRole::OptimizerStatic,
        Role::Host => MemoryRole::OptimizerHost,
    }
}

impl OptimizerLease for LearningMemory {
    /// Charged, never refused: the device's allocator is the physical bound. What her optimizer takes past what its seat
    /// measured (or of a buffer it measured none of) is said, so the governor sees it and rebalances by priority.
    fn admit(&self, slot: Slot, bytes: u64) -> bool {
        let measured = self.row(slot.device, optimizer_row(slot.role)).map(|(row, charged)| {
            let next = charged.get().saturating_add(bytes);
            charged.set(next);
            (next, row.bytes)
        });
        if measured.is_none_or(|(next, row)| next > row) {
            continuum_base::probe!(class = "learning.optimizer.grew", buffer = ?slot.device.name(), bytes, measured = ?measured,
                "her optimizer took memory past what its seat measured: the governor rebalances");
        }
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
