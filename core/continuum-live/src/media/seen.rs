//! What a mind's sight says and what her stream answers (SAGE-MEDIA.md, "A look lands at her next step").
//!
//! Two values, two topics, on her mind's bus. Her Sight says the newest ready view of each opening she chose, latest
//! wins, so any number of frames while she is busy are one value and nothing is queued. Whoever holds her stream
//! takes a view at a settled step and says how it landed, once per view it started. Neither side calls the other,
//! and nothing here is a request, a turn or a wake.

use std::ops::Range;
use std::sync::Arc;

use continuum_flow::dataflow::TopicName;
use uuid::Uuid;

use super::frame_block::Opening;
use super::noticing::{CameraSignal, Noticed};
use super::perception_buffer::Observation;
use super::rings::Publication;

/// The newest ready view per opening: `State<Seen>`, keyed by [`Stream`] and opening.
pub const SEEN: TopicName = TopicName("mind/seen");
/// How each started view landed: a stream of [`Landed`], heard by her Sight.
pub const LANDED: TopicName = TopicName("mind/seen/landed");

/// Whose rows a view joins: one mind in one activity. A view never lands in another activity's stream.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Stream {
    pub persona: Uuid,
    pub activity: Uuid,
}

/// What a view is to her when it became ready.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Why {
    /// Something began or settled in front of the camera.
    Change,
    /// The first full view of an opening she had not seen.
    FirstView,
    /// A later frame of a scene that did not change: there if she looks, never appended for its own sake.
    Frame,
    /// She asked for it.
    Looked,
}

impl Why {
    /// Whether the view is appended without her asking: what happened, never a frame of a still scene.
    pub fn lands_unasked(self) -> bool {
        match self {
            Self::Change | Self::FirstView | Self::Looked => true,
            Self::Frame => false,
        }
    }
}

/// One opening's newest ready view: a handle, never pixels or rows.
#[derive(Clone)]
pub struct Seen {
    pub stream: Stream,
    pub of: Publication,
    pub opening: Opening,
    /// The publication's id: what a [`Landed`] names.
    pub view: Uuid,
    pub why: Why,
    /// Her grant and what the cheap eye noticed. Asked again when the view is taken: a camera she closed since
    /// yields nothing.
    pub signal: Arc<CameraSignal>,
    pub observation: Observation,
}

impl Seen {
    /// What drew the look, while her grant stands.
    pub fn noticed(&self) -> Option<&Noticed> {
        self.signal.current()
    }
}

/// How a view ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    /// Its rows are in her stream at `rows` (half-open) and were walked.
    Walked { rows: Range<u32> },
    /// A walk that began ended early; the rows it placed are `rows` (half-open).
    Cut { rows: Range<u32> },
    /// Her authorization failed when the view was taken. Not a look.
    NoGrant,
    /// It never started and a newer view of the opening stood.
    Superseded,
}

impl Outcome {
    /// The rows it placed in her stream; none for a view that never started.
    pub fn rows(&self) -> Option<&Range<u32>> {
        match self {
            Self::Walked { rows } | Self::Cut { rows } => Some(rows),
            Self::NoGrant | Self::Superseded => None,
        }
    }

    /// Whether she saw it whole.
    pub fn read(&self) -> bool {
        matches!(self, Self::Walked { .. })
    }
}

/// One view's end, said by whoever holds her stream.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Landed {
    pub stream: Stream,
    pub of: Publication,
    pub opening: Opening,
    pub view: Uuid,
    pub outcome: Outcome,
}

#[cfg(test)]
mod tests {
    use super::*;

    // what this catches: a still scene's frames appended for their own sake (a room that costs her rows while
    // nothing happens), or a view that never started reported with a position it does not have
    #[test]
    fn only_what_happened_lands_unasked_and_only_a_started_view_has_rows() {
        assert!(Why::Change.lands_unasked() && Why::FirstView.lands_unasked() && Why::Looked.lands_unasked());
        assert!(!Why::Frame.lands_unasked(), "a frame of a still scene waits for her look");
        let walked = Outcome::Walked { rows: 10..74 };
        assert_eq!(walked.rows().map(ExactSizeIterator::len), Some(64), "half-open");
        assert!(walked.read() && !Outcome::Cut { rows: 10..20 }.read());
        assert_eq!((Outcome::NoGrant.rows(), Outcome::Superseded.rows()), (None, None));
    }
}
