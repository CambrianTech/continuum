//! The CPU as a device: a kernel is a function over its bound regions' bytes.
//!
//! Every node has this device, and it is what every other adapter is checked against: a kernel's CPU source
//! is written for clarity, in the integer steps its device sources must reproduce bit for bit. It is the
//! path of a node with no GPU, not a path a node with one falls back to.

use std::time::Instant;

use crate::{Access, Device, Grid, Ran, Refused, Scope, Step};

pub mod fit;

/// The CPU.
pub struct Cpu;

/// What a kernel's function is handed: the regions it reads and those it writes, each in binding order.
pub struct Bound<'a> {
    pub reads: &'a [&'a [u8]],
    pub writes: &'a mut [&'a mut [u8]],
    pub params: &'a [u8],
    pub grid: Grid,
}

impl Device for Cpu {
    type Source = fn(Bound<'_>) -> Result<(), Refused>;
    type Compiled = Self::Source;

    fn compile(&self, _name: &'static str, source: Self::Source) -> Result<Self::Compiled, Refused> {
        Ok(source)
    }

    fn run(&self, scope: &Scope<'_>, steps: &[Step<'_, Self>]) -> Result<Ran, Refused> {
        let began = Instant::now();
        for step in steps {
            let mut reads = Vec::with_capacity(step.slots.len());
            let mut writes = Vec::with_capacity(step.slots.len());
            for (access, slot) in step.binds.iter().zip(step.slots) {
                let region = scope.region(*slot)?;
                match access {
                    Access::Read => reads.push(region.as_slice()),
                    // SAFETY: a step writes only a slot the submission holds alone (`Pass::step` refuses a shared
                    // one) and binds it once (it refuses a second bind), so this is the only view of these bytes
                    // while the kernel runs; the region outlives the scope.
                    Access::Write => writes.push(unsafe { std::slice::from_raw_parts_mut(region.as_ptr().as_ptr(), region.len()) }),
                }
            }
            (step.compiled)(Bound { reads: &reads, writes: &mut writes, params: step.params, grid: step.grid })?;
        }
        Ok(Ran { took: began.elapsed() })
    }
}
