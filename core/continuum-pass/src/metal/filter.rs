//! The built-in filters' kernels in Metal. Each makes the bytes its CPU body makes (`filter::*`), which a test here
//! holds it to.

use super::Metal;
use crate::filter::convolve::Convolve3;
use crate::filter::Body;
use crate::On;

impl On<Metal> for Body<Convolve3> {
    const SOURCE: &'static str = include_str!("filter.metal");
}
