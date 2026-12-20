//! Where an occurrence in her view came from, when its source can name it: the feedback it shows (a review today;
//! a course's answer key or a teacher's correction are further variants, never a second field). Carried by the item,
//! kept on the event the view appends for it, and placed in the prompt that holds it ([`crate::view::Attributed`]),
//! so whatever learns from that prompt names what it learned from by identity, never by reading the words (goal 8,
//! IN-PROCESS-LEARNING.md "Does she improve").
//!
//! What it is never: a grade of her, a credit, or an example. A failed verdict is the reviewer's judgement of her
//! submission, not the corrected answer; whether a lesson may use it is the learner's decision, from the facts the
//! placement reports.
//!
//! Plain typed ids: this crate depends on no board. Only the source that renders the feedback builds one.

/// Where an occurrence came from.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub enum Attribution {
    /// A reviewer's verdict on one of her submissions. `evidence`: the exact bytes of the item's whole text that are
    /// the reviewer's own words, set by the producer that wrote them there; `None` when the verdict carried none, so
    /// the block is a templated header only and can teach no correction.
    Review { review: ReviewRef, evidence: Option<Bytes> },
}

/// A byte range within an item's whole text, as its producer wrote it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub struct Bytes {
    pub start: u32,
    pub end: u32,
}

/// What two blocks must share to show the same feedback: its immutable identity, whatever else they say of it (two
/// blocks of one review disagreeing on its outcome are still one review).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Identity {
    Review(ReviewId),
}

impl Attribution {
    pub fn identity(&self) -> Identity {
        match self {
            Self::Review { review, .. } => Identity::Review(review.review),
        }
    }
}

/// What a block of `visibility` may name: nothing when it is private. The one owner of that rule, applied where an
/// attribution enters anything she keeps (`Epoch::observe`, a tail item).
pub(crate) fn named(visibility: crate::perceived::Visibility, attribution: Option<Box<Attribution>>) -> Option<Box<Attribution>> {
    match visibility {
        crate::perceived::Visibility::Private => None,
        crate::perceived::Visibility::Shared => attribution,
    }
}

/// Reads a saved attribution, failing closed: one this build cannot read (written by another build, or malformed) is
/// read as none named, so the view it rides in still restores and no feedback is claimed from it. A missing field is
/// none as well (`#[serde(default)]`): a view saved before attributions were kept names none. Never a guess.
pub(crate) fn read<'de, D: serde::Deserializer<'de>>(saved: D) -> Result<Option<Box<Attribution>>, D::Error> {
    #[derive(serde::Deserialize)]
    #[serde(untagged)]
    enum Saved {
        Known(Option<Box<Attribution>>),
        Unreadable(serde::de::IgnoredAny),
    }
    Ok(match <Saved as serde::Deserialize>::deserialize(saved)? {
        Saved::Known(attribution) => attribution,
        Saved::Unreadable(_) => None,
    })
}

/// A review's identity on the board (airc-work's `WorkReviewId`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub struct ReviewId(u128);

/// The submission a review judged (airc-work's `SubmissionId`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub struct SubmissionId(u128);

impl ReviewId {
    pub fn from_u128(id: u128) -> Self {
        Self(id)
    }

    pub fn as_u128(self) -> u128 {
        self.0
    }
}

impl SubmissionId {
    pub fn from_u128(id: u128) -> Self {
        Self(id)
    }

    pub fn as_u128(self) -> u128 {
        self.0
    }
}

/// What the reviewer decided. `Unknown`: an outcome the producing build cannot name, said as such.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub enum ReviewOutcome {
    Passed,
    Failed,
    Unknown,
}

/// One review as a block of her view shows it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub struct ReviewRef {
    pub review: ReviewId,
    pub submission: SubmissionId,
    pub outcome: ReviewOutcome,
}
