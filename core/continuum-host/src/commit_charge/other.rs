//! macOS and Linux: commit is not the binding regime; the host-cache lease's headroom arithmetic
//! is the bound.

pub(super) fn commit_charge_bytes() -> Option<u64> {
    None
}
