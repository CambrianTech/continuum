//! What a bucket may teach: only what she lived.
//!
//! A turn credited to a card is a lesson when it carries the calls she lived: what she was shown, and what she answered to
//! it. Rows staged before those were kept (card ad107e18) carry the room's line as the prompt and the whole turn after it,
//! act upon act, as one answer. Kimi's oldest pending lesson on the 5090 (2026-09-24, read 2026-12-26 21:46Z) is 211 bytes
//! of prompt and 351,887 of answer: 87,608 of its 87,734 rows were labelled hers, though nothing in it says what any of
//! them answered, and its gradient alone took 11.5 GB. Settlement refuses to stage such a row now; these were staged
//! before it did. A row of nothing else is withdrawn with a receipt as the trainer reads it. One that holds lessons
//! beside it keeps them: the flattened turn is passed over where it stands ([`TrainingTriggerState::next_lived`]).
//!
//! Lessons nobody lived, a course's question and answer or a peer's teaching, are not claimed to be a turn of hers: they
//! stay.

use std::sync::Arc;

use uuid::Uuid;

use super::{BucketKey, Lesson, OnEngineError, Position, RowsSeen, TrainingTriggerState};
use crate::genome::fine_tuning::training_demand::TrainingDemand;
use crate::genome::fine_tuning::types::TrainingExample;
use crate::genome::signature::GeneSignature;
use crate::genome::learner::example::learn_messages;
use crate::cognition::prompt_capture::{Playback, PlaybackError};
use crate::inference::lived::PromptHeld;
use crate::modules::training_trigger::durable::{Counted, DurableStore};

/// The source a turn credited to a settled card is stamped with (`training_producer`'s card credit).
const CARD_CREDIT: &str = "card-credit";

/// Why an example is never taught.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, thiserror::Error)]
pub(super) enum NotTaught {
    #[error("silence written down as an answer (the speech-discipline rows, whose every completion is the text PASS)")]
    Silence,
    #[error("a whole turn flattened into one answer: nothing in it says what any of it answered")]
    Flattened,
    #[error("only what followed her last generation was captured: her answer, without the conversation it answered")]
    Tail,
    #[error("nothing says it holds her whole prompt: it was captured before a call kept its terms")]
    Unproven,
    #[error("nothing says it holds her whole prompt, and retention removed its capture")]
    CaptureGone,
    #[error("nothing says it holds her whole prompt, and what it names as its capture is no capture")]
    NoCapture,
}

/// Why `example` of `persona`'s is not taught, if it is not. One staged before a call said how much of her prompt it holds
/// is asked of its capture; a capture that cannot be read now is an error, never a reason to withdraw her work.
pub(super) async fn not_taught(persona: Uuid, example: &TrainingExample) -> Result<Option<NotTaught>, OnEngineError> {
    let source = example.metadata.as_ref().and_then(|metadata| metadata.get("source")).and_then(|source| source.as_str());
    if source == Some(crate::cognition::training_sources::SPEECH_DISCIPLINE_SOURCE) {
        return Ok(Some(NotTaught::Silence));
    }
    let Some(call) = example.lived.as_ref() else {
        return Ok((source == Some(CARD_CREDIT)).then_some(NotTaught::Flattened));
    };
    match call.prompt_held() {
        PromptHeld::Unsaid => captured(persona, &call.capture).await,
        said => Ok(unless_whole(said)),
    }
}

/// Why a call that holds `held` of her prompt is not taught, if it is not.
fn unless_whole(held: PromptHeld) -> Option<NotTaught> {
    match held {
        PromptHeld::Whole => None,
        PromptHeld::Tail => Some(NotTaught::Tail),
        PromptHeld::Unsaid => Some(NotTaught::Unproven),
    }
}

/// Why the call at `cursor` is not taught, if it is not, by the terms in its capture's head. A lived call exists only
/// because its capture was read back whole, its end included, so one that is not there now was removed by retention:
/// never an append still on its way.
async fn captured(persona: Uuid, cursor: &str) -> Result<Option<NotTaught>, OnEngineError> {
    let cursor = cursor.to_owned();
    let class = crate::cognition::capture::prompt_class().map_err(OnEngineError::CaptureClass)?;
    match Playback::of(&class, persona).reading(move |playback| playback.submitted_head(&cursor)).await? {
        Ok(Some(head)) => Ok(unless_whole(head.prompt_held())),
        Ok(None) | Err(PlaybackError::NotCaptured(_)) => Ok(Some(NotTaught::CaptureGone)),
        Err(PlaybackError::BadCursor(_)) => Ok(Some(NotTaught::NoCapture)),
        Err(unread) => Err(unread.into()),
    }
}

/// A bucket's rows she lived, and the signature of the competence they teach.
pub(super) struct Lived {
    pub(super) rows: Vec<Counted>,
    pub(super) signature: GeneSignature,
}

/// The next lesson, and where it is from: how old it is decides what of its context she still holds.
pub(super) struct Found {
    pub(super) at: Position,
    pub(super) lesson: Lesson,
    /// When its submission was accepted.
    pub(super) accepted_at: String,
    /// The served call it was lived in, as its capture names it: `None` for a lesson nobody lived.
    pub(super) capture: Option<String>,
}

impl TrainingTriggerState {
    /// What of `key`'s `counted` rows may be learned, and its signature: the one minted for these same rows if there is
    /// one, otherwise minted now (every example of every row embedded) and kept for the next pass. The rows are read one
    /// at a time and each is dropped once its examples are framed, so the mint holds one row and her framed texts, never
    /// her history: on the 5090 a cold start read Kimi's whole bucket (784 rows, 4.67 GB of batches; 131 MB framed) to
    /// mint and hit the host memory guard at ~42 GiB (Codex, 2026-12-07). A row with
    /// nothing to teach is withdrawn in this same read, under its reason ([`NotTaught`]). `None` when no row is left.
    pub(super) async fn lived(self: &Arc<Self>, key: &BucketKey, counted: &[Counted]) -> Result<Option<Lived>, OnEngineError> {
        let seen = RowsSeen::of(counted);
        if let Some((minted_from, signature)) = self.on_engine.signatures.lock().get(key) {
            if *minted_from == seen {
                return Ok(Some(Lived { rows: counted.to_vec(), signature: signature.clone() }));
            }
        }
        let store = self.durable.require().map_err(OnEngineError::Journal)?;
        let mut mint = crate::modules::training_trigger::competence::SignatureMint::begin(key.persona_id, format!("inline:{}", key.trait_kind));
        let mut rows: Vec<Counted> = Vec::with_capacity(counted.len());
        let mut withdrawn: std::collections::BTreeMap<NotTaught, Vec<Uuid>> = std::collections::BTreeMap::new();
        for row in counted.iter().cloned() {
            let arrival = store.arrival_of(row.id).await?;
            let (mut taught, mut why) = (Vec::with_capacity(arrival.examples.len()), None);
            for example in &arrival.examples {
                match not_taught(key.persona_id, example).await? {
                    None => taught.push(example),
                    Some(reason) => why = Some(reason),
                }
            }
            if let Some(why) = why.filter(|_| taught.is_empty()) {
                withdrawn.entry(why).or_default().push(row.id);
                continue;
            }
            mint.add(taught.into_iter());
            rows.push(row);
        }
        for (why, unlived) in withdrawn {
            Arc::clone(self).retire_in_bucket(key, None, unlived, why.to_string(), None).await.map_err(OnEngineError::Journal)?; // its caller holds the bucket's gate
        }
        if rows.is_empty() {
            return Ok(None);
        }
        let signature = mint.finish().await?;
        self.on_engine.signatures.lock().insert(key.clone(), (RowsSeen::of(&rows), signature.clone()));
        Ok(Some(Lived { rows, signature }))
    }

    /// The next lesson of `rows` that `next` finds and she lived, one row decoded at a time. A flattened turn standing
    /// before it in a row that holds lessons too is passed over in the journal, so it is never found again, and its
    /// siblings keep their place. `next` is asked again after each.
    pub(super) async fn next_lived(store: &DurableStore, rows: &mut [Counted], next: impl Fn(&[Counted]) -> Option<Position>) -> Result<Option<Found>, OnEngineError> {
        while let Some(position) = next(rows) {
            let row = store.arrival_of(position.submission).await?;
            let persona = rows.iter().find(|counted| counted.id == position.submission).ok_or(OnEngineError::Unanswered("a found lesson is of no counted row"))?.key.persona_id;
            let example = usize::try_from(position.learned).ok().and_then(|index| row.examples.into_iter().nth(index)).ok_or(OnEngineError::Unanswered("a counted lesson is not in its row"))?; // the one example: the rest of the row goes here
            let Some(why) = not_taught(persona, &example).await? else {
                let lesson = Lesson::Told(learn_messages(&example));
                return Ok(Some(Found { at: position, lesson, accepted_at: row.accepted_at, capture: example.lived.map(|call| call.capture) }));
            };
            let (past, owed) = (position.learned.saturating_add(1), TrainingDemand::key_of(&example));
            drop(example); // its submission is read again below: never held twice
            continuum_base::probe!(class = "training.on_engine.unlived_passed", submission = %position.submission, at = position.learned, why = %why,
                "an example that may not be taught is passed over; the lessons beside it stay");
            let counted = rows.iter_mut().find(|counted| counted.id == position.submission).ok_or(OnEngineError::Unanswered("a found lesson is of no counted row"))?;
            // what it was owed goes first: a lesson never taught reserves no window, and once the journal is past it nothing
            // finds it to clear (Codex on #6623). Stopped between the two, it is found and cleared again.
            TrainingDemand::for_persona(counted.key.persona_id).clear(&[owed])?;
            store.record_learned(position.submission, past).await.map_err(OnEngineError::Journal)?;
            counted.learned = past;
        }
        Ok(None)
    }
}
