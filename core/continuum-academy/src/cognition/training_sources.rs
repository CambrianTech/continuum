//! The training buckets and example sources cognition judges by: the speech-discipline
//! trait (its gym lives in `cognition::gym`) and the `source` values an example carries
//! when no card produced it (read by `cognition::held_out`). Persona's training producer
//! writes them; one owner, below both.

/// The bucket that taught her when to say nothing, as `{what she was shown -> the text PASS}`. Nothing is staged into it
/// any more: a yield is a typed outcome, never an answer to learn (Joel, 2026-12-27), and every example it ever held was
/// silence. What is left of it stays judged: its genes run only once its exam, which asks her to answer too, passed them
/// (`genome::may_run`), and rows staged before are withdrawn (`on_engine::lived`).
pub use crate::genome::may_run::SPEECH_DISCIPLINE_TRAIT;

/// The `source` an example carries when no card produced it: a received lesson, or a gated
/// echo staged before 2026-12-27. ONE list, written by persona's training producers and read by the held-out judge
/// (`cognition::held_out::trained`), where it is the explicit record that such an example
/// worked no graded task (goal 8). It is the value already on the wire, so a replayed
/// submission keeps its exact bytes.
pub const RECEIVED_LESSON_SOURCE: &str = "received-lesson";

pub const SPEECH_DISCIPLINE_SOURCE: &str = "speech-discipline";

pub const UNLINKED_SOURCES: [&str; 2] = [RECEIVED_LESSON_SOURCE, SPEECH_DISCIPLINE_SOURCE];
