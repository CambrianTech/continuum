//! The fit's kernels in Metal.

use super::Metal;
use crate::fit::planes::{DownLuma, DownPlanes};
use crate::fit::{Across, Down};
use crate::On;

const SOURCE: &str = include_str!("fit.metal");

impl On<Metal> for Across {
    const SOURCE: &'static str = SOURCE;
}

impl On<Metal> for Down {
    const SOURCE: &'static str = SOURCE;
}

impl On<Metal> for DownPlanes {
    const SOURCE: &'static str = SOURCE;
}

impl On<Metal> for DownLuma {
    const SOURCE: &'static str = SOURCE;
}
