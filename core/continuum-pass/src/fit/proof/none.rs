//! A node with no GPU adapter yet: the CPU is its only device.

use continuum_blocks::Regions;

use super::{Case, Fitted, Unproven};

pub fn proven(_regions: &dyn Regions, _case: &Case, _runs: usize) -> Option<(&'static str, Result<Fitted, Unproven>)> {
    None
}

pub fn lent(_regions: &dyn Regions, _case: &Case) -> Option<(&'static str, Result<Vec<u32>, Unproven>)> {
    None
}

pub fn queued(_regions: &dyn Regions, _case: &Case, _rounds: usize) -> Option<(&'static str, Result<super::Rounds, Unproven>)> {
    None
}
