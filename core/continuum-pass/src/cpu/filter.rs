//! The reference device's source for every open filter: the filter's own CPU body, handed planes this entry has
//! proven against the regions it was bound.

use super::Bound;
use crate::filter::{plane, plane_bytes, Body, Filter, Plane, Written, INPUTS_MOST};
use crate::{Cpu, On, Refused};

impl<F: Filter> On<Cpu> for Body<F> {
    const SOURCE: fn(Bound<'_>) -> Result<(), Refused> = body::<F>;
}

fn body<F: Filter>(bound: Bound<'_>) -> Result<(), Refused> {
    let malformed = Refused::Malformed { kernel: F::NAME };
    if bound.reads.len() != F::INPUTS.len() {
        return Err(malformed);
    }
    let mut inputs = [Plane { bytes: &[], grid: bound.grid, channels: 1 }; INPUTS_MOST];
    for (slot, read) in inputs.iter_mut().zip(F::INPUTS.iter().zip(bound.reads)) {
        *slot = plane(bound.grid, read.0, read.1).ok_or(Refused::Malformed { kernel: F::NAME })?;
    }
    let [out] = bound.writes else { return Err(malformed) };
    let len = plane_bytes(bound.grid, F::OUTPUT_CHANNELS).filter(|len| F::OUTPUT_CHANNELS > 0 && *len <= out.len()).ok_or(Refused::Malformed { kernel: F::NAME })?;
    let params: F::Params = bytemuck::try_pod_read_unaligned(bound.params).map_err(|_| Refused::Malformed { kernel: F::NAME })?;
    let mut output = Written { bytes: &mut out[..len], grid: bound.grid, channels: F::OUTPUT_CHANNELS as usize };
    F::cpu(&inputs[..F::INPUTS.len()], &mut output, &params);
    Ok(())
}
