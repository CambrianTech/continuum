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
    /// A reviewer's verdict on one of her submissions, in the reviewer's words.
    Review(ReviewRef),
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
