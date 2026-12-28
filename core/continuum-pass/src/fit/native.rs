//! A native graph can take the validated fit directly, without allocating a
//! second set of working rows on the host. The device owns the submission.
//! The same plan supplies every tap, stride, matrix and normalization table.
use super::{FitParams, FitRefused, Framed, Plan, PlaneParams, Steps, Target};
use bytemuck::{Pod, Zeroable};

/// Kernel arguments copied by value. No address survives a device submission.
/// The first count entries are horizontal passes. For a packed surface the
/// first entry also describes the vertical pass.
#[repr(C)]
#[derive(Clone, Copy, Pod, Zeroable)]
pub struct Passes {
    across: [FitParams; 3],
    count: u32,
    planar: PlaneParams,
}

/// The sizes of the three distinct ranges the placement owner lends a native fit, named so no two can be swapped.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Ranges {
    pub source: usize,
    pub working: usize,
    pub destination: usize,
}

impl Plan {
    /// The cache can share tables across frames and streams. Include the
    /// rebased strides and offsets, crop, turn, filter, norm and dimensions.
    pub fn matches(&self, frame: Framed, target: Target) -> bool {
        self.framed == frame && self.target == target
    }

    /// Immutable table bytes only. Region padding is never sent to a device.
    pub fn coefficients(&self) -> &[u8] {
        self.tables.coefficients()
    }

    pub fn on<D: crate::Registers>(&self, device: &D) -> Result<&D::Tables, crate::Refused> {
        self.tables.on(device)
    }

    /// The placement owner lends three distinct ranges to this plan. Reject
    /// undersized leases before the first pass. The tables belong to this plan.
    pub fn passes(&self, lent: Ranges) -> Result<Passes, FitRefused> {
        let Ranges { source, working, destination } = lent;
        self.holds(source, destination)?;
        if working < self.working_bytes {
            return Err(FitRefused::WorkingShort { holds: working, writes: self.working_bytes });
        }
        let zero = FitParams::zeroed();
        Ok(match &self.steps {
            Steps::Packed(p) => Passes { across: [*p, zero, zero], count: 1, planar: PlaneParams::zeroed() },
            Steps::Planar(p) => {
                let (last, count) = match p.v {
                    Some(v) => (v, 3),
                    None => (zero, 2),
                };
                Passes { across: [p.luma, p.u, last], count, planar: p.down }
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fit::proof::CASES;
    use continuum_blocks::{fixtures::Pages, TierKind};

    // what this catches: a native graph handed a range shorter than the plan reads, works in or writes, which the
    // device would run past; and a plan reused for a target that differs only in its normalization.
    #[test]
    fn a_native_fit_checks_every_range_and_the_exact_layout() -> Result<(), Box<dyn std::error::Error>> {
        assert_eq!(std::mem::size_of::<Passes>(), 292);
        for case in &CASES {
            let (frame, target) = case.layout()?;
            let plan = Plan::new(&Pages(TierKind::Unified), frame, target)?;
            assert!(plan.matches(frame, target));
            let mut other = target;
            other.norm.mean[0] += 0.125;
            assert!(!plan.matches(frame, other));
            let lent = Ranges { source: plan.reads, working: plan.working_bytes(), destination: plan.fitted_bytes() };
            let actual = plan.passes(lent)?;
            assert_eq!(actual.count as usize, case.pixels.planes());
            assert!(matches!(plan.passes(Ranges { source: lent.source - 1, ..lent }), Err(FitRefused::FrameShort { .. })));
            assert!(matches!(plan.passes(Ranges { working: lent.working - 1, ..lent }), Err(FitRefused::WorkingShort { .. })));
            assert!(matches!(plan.passes(Ranges { destination: lent.destination - 1, ..lent }), Err(FitRefused::FittedShort { .. })));
        }
        Ok(())
    }
}

