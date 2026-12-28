//! Why an answer's decoding is halted, raised by Emit on its worker and read by the engine at its
//! next step with no lock and no wait. One typed flag: the engine never infers the reason from a
//! count or from her text.

use std::sync::atomic::{AtomicU8, Ordering};

/// Why Emit halted an answer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in super::super) enum Why {
    /// A stop sequence ended it, or her caller stopped reading.
    Stopped,
    /// Her answer is an exact cycle repeated past everything she wrote before it
    /// ([`super::repeats::Repeats::runaway`]).
    Repeating,
}

/// An answer's halt flag: unraised, or the first reason raised.
#[derive(Debug, Default)]
pub(in super::super) struct Halt(AtomicU8);

const UNRAISED: u8 = 0;
const STOPPED: u8 = 1;
const REPEATING: u8 = 2;

impl Halt {
    /// Halt her answer for `why`; the first reason raised stands.
    pub(in super::super) fn raise(&self, why: Why) {
        let code = match why {
            Why::Stopped => STOPPED,
            Why::Repeating => REPEATING,
        };
        // A reason already raised stands: the exchange's refusal is that case, nothing to do.
        let _ = self.0.compare_exchange(UNRAISED, code, Ordering::AcqRel, Ordering::Acquire);
    }

    /// Why her answer is halted, if it is.
    pub(in super::super) fn raised(&self) -> Option<Why> {
        match self.0.load(Ordering::Acquire) {
            STOPPED => Some(Why::Stopped),
            REPEATING => Some(Why::Repeating),
            _ => None,
        }
    }
}
