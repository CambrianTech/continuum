//! The CPU as a device: a kernel is a function over its bound regions' bytes.
//!
//! Every node has this device, and it is what every other adapter is checked against: a kernel's CPU source
//! makes, in integer steps, the bits its device sources must reproduce. It is the path of a node with no GPU,
//! so it is written to be fast there, and not a path a node with one falls back to.

use std::time::Instant;

use crate::{Access, Device, Grid, On, Ran, Refused, Scope, Slot, Step};

pub mod filter;
pub mod fit;

/// The CPU.
pub struct Cpu;

/// What a kernel's function is handed: the regions it reads and those it writes, each in binding order. A
/// function cannot write a bind its kernel says it reads: it is handed that one shared.
pub struct Bound<'a> {
    pub reads: &'a [&'a [u8]],
    pub writes: &'a mut [&'a mut [u8]],
    pub params: &'a [u8],
    pub grid: Grid,
}

/// One held region as a step uses it: written, its bytes handed to the kernel once, or only read.
enum Held<'a> {
    Written(Option<&'a mut [u8]>),
    Read(&'a [u8]),
}

impl Device for Cpu {
    type Source = fn(Bound<'_>) -> Result<(), Refused>;
    type Compiled = Self::Source;
    type Lent<'a> = &'a mut [u8];

    fn lent_len(lent: &Self::Lent<'_>) -> usize {
        lent.len()
    }

    fn compile<K: On<Self>>(&self) -> Result<Self::Compiled, Refused> {
        Ok(K::SOURCE)
    }

    fn run(&self, scope: &mut Scope<'_, '_, Self>, steps: &[Step<'_, Self>]) -> Result<Ran, Refused> {
        let began = Instant::now();
        for step in steps {
            let binds = || step.binds.iter().zip(step.slots).enumerate();
            let aliased = |bind| Refused::Aliased { kernel: step.kernel, bind };
            // each held region as this step uses it: its bytes alone where the step writes it, shared where it reads
            let mut held: Vec<Held<'_>> = (scope.held.iter_mut().enumerate())
                .map(|(at, region)| match binds().any(|(_, (access, slot))| *access == Access::Write && *slot == Slot::Held(at)) {
                    true => Held::Written(Some(region.as_mut_slice())),
                    false => Held::Read(region.as_slice()),
                })
                .collect();
            // each lent range, handed to the one bind that writes it
            let mut lent: Vec<Option<&mut [u8]>> = scope.lent.iter_mut().map(|bytes| Some(&mut **bytes)).collect();
            let mut reads = Vec::with_capacity(step.slots.len());
            let mut writes = Vec::with_capacity(step.slots.len());
            // `Pass::step` already refused every shape refused here; these keep the adapter total without trusting it
            for (bind, (access, slot)) in binds() {
                let missing = Refused::NoSuchSlot { slot: *slot };
                match (access, slot) {
                    (Access::Read, Slot::Shared(at)) => reads.push(scope.shared.get(*at).ok_or(missing)?.bytes()),
                    (Access::Read, Slot::Held(at)) => match held.get(*at).ok_or(missing)? {
                        Held::Read(bytes) => reads.push(*bytes),
                        Held::Written(_) => return Err(aliased(bind)),
                    },
                    (Access::Write, Slot::Held(at)) => match held.get_mut(*at).ok_or(missing)? {
                        Held::Written(bytes) => writes.push(bytes.take().ok_or(aliased(bind))?),
                        Held::Read(_) => return Err(aliased(bind)),
                    },
                    (Access::Write, Slot::Lent(at)) => writes.push(lent.get_mut(*at).ok_or(missing)?.take().ok_or(aliased(bind))?),
                    (Access::Read, Slot::Lent(_)) => return Err(Refused::ReadsLent { kernel: step.kernel, bind }),
                    (Access::Write, Slot::Shared(_)) => return Err(Refused::WritesShared { kernel: step.kernel, bind }),
                }
            }
            (step.compiled)(Bound { reads: &reads, writes: &mut writes, params: step.params, grid: step.grid })?;
        }
        Ok(Ran { took: began.elapsed() })
    }
}

impl crate::Queues for Cpu {
    /// A region of its owner's, lent whole.
    type Permit = continuum_blocks::Region;
    /// The CPU's work is the calling worker's: begun is done.
    type Begun = Result<Ran, Refused>;

    fn lend(permit: &mut Self::Permit) -> Self::Lent<'_> {
        permit.as_mut_slice()
    }

    unsafe fn begin(&self, scope: &mut Scope<'_, '_, Self>, steps: &[Step<'_, Self>]) -> Result<Self::Begun, Refused> {
        Ok(self.run(scope, steps)) // a kernel's refusal may follow another's writes: it is the work's status, told at landing
    }

    fn finish<L: crate::Lands>(&self, begun: Self::Begun, landed: L) {
        landed.land(begun);
    }
}
