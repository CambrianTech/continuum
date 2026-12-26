//! The GPU of a node that has Metal.

use continuum_blocks::{Region, Regions};

use super::{bits, fitted, Case, Fit, Fitted, Fitting, Lends, Unproven};
use crate::Device;
use crate::Metal;

pub fn proven(regions: &dyn Regions, case: &Case, runs: usize) -> Option<(&'static str, Result<Fitted, Unproven>)> {
    Some(("metal", Metal::system().map_err(Unproven::from).and_then(|metal| fitted(&metal, regions, case, runs))))
}

impl Lends for Metal {
    fn lent(&self, fit: &Fit<Self>, frame: &Region, fitting: &mut Fitting) -> Result<Vec<u32>, Unproven> {
        let (at, len) = (super::lent_at(fitting), fitting.fitted_bytes());
        let owner = self.owned(at + len);
        // SAFETY: `owner` is this device's and nothing else holds it; the range is read only after the run returned
        let range = unsafe { <Metal as Device>::Lent::new(&owner, at as u64, len) }?; // usize to u64: lossless on every target Metal runs on
        fit.run_into(self, frame, fitting, range)?;
        // SAFETY: a shared-storage buffer's contents are `length` bytes of host memory, and the device's work has completed
        let made = unsafe { std::slice::from_raw_parts(owner.contents().cast::<u8>().add(at), len) };
        Ok(bits(made))
    }
}

pub fn lent(regions: &dyn Regions, case: &Case) -> Option<(&'static str, Result<Vec<u32>, Unproven>)> {
    Some(("metal", Metal::system().map_err(Unproven::from).and_then(|metal| super::lent(&metal, regions, case))))
}
