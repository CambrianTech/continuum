//! How much a component keeps of a topic it has not taken yet, measured: it starts at one and grows by
//! exactly what it missed whenever a revision skips past the last one it heard. A window sized by a
//! constant either holds what no one reads or drops what someone does without saying so; a window that
//! grows on its own overrun is as large as this component's lag has actually been, and says each time.

use std::num::NonZeroUsize;

/// One heard topic's slack: the window it holds and the last revision it heard.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Slack {
    holds: NonZeroUsize,
    heard_through: Option<u64>,
}

/// It fell behind: `missed` revisions never reached it, and its window now `holds` them too.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Overrun {
    pub missed: u64,
    pub holds: NonZeroUsize,
}

impl Default for Slack {
    fn default() -> Self {
        Self { holds: NonZeroUsize::MIN, heard_through: None }
    }
}

impl Slack {
    /// The window to hear the topic with.
    pub fn holds(&self) -> NonZeroUsize {
        self.holds
    }

    /// It heard the revision `through`: an `Overrun` when one before it never arrived, its window grown by
    /// what was missed (its caller resizes the topic's window to `holds`, `Ctx::resize`).
    pub fn heard(&mut self, through: u64) -> Option<Overrun> {
        let previous = self.heard_through.replace(through);
        let missed = through.saturating_sub(previous?.saturating_add(1));
        if missed == 0 {
            return None;
        }
        self.holds = match usize::try_from(missed) {
            Ok(missed) => self.holds.saturating_add(missed),
            Err(_) => NonZeroUsize::MAX,
        };
        Some(Overrun { missed, holds: self.holds })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // what this catches: a window that drops what was not taken without saying so, or that grows by a guess.
    // The first revision heard is no gap; consecutive ones are none; a skip grows the window by exactly
    // what never arrived.
    #[test]
    fn a_window_grows_by_exactly_what_it_missed() {
        let mut slack = Slack::default();
        assert_eq!((slack.heard(41), slack.heard(42)), (None, None));
        assert_eq!(slack.heard(47), Some(Overrun { missed: 4, holds: NonZeroUsize::MIN.saturating_add(4) }));
        assert_eq!(slack.heard(48), None);
        assert_eq!(slack.holds().get(), 5);
    }
}
