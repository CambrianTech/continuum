//! The GPU of a node that has Metal.

use continuum_blocks::Regions;

use super::{fitted, Case, Fitted, Unproven};
use crate::Metal;

pub fn proven(regions: &dyn Regions, case: &Case, runs: usize) -> Option<(&'static str, Result<Fitted, Unproven>)> {
    Some(("metal", Metal::system().map_err(Unproven::from).and_then(|metal| fitted(&metal, regions, case, runs))))
}
