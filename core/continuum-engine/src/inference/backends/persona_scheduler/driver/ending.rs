//! How an admitted turn leaves the engine. One owner (`Driver::end`) ends every admitted turn, so
//! each ends in exactly one terminal record: its turn row when answered, else
//! `persona.engine.refused` with why (Codex on ce8a894e93: a stop and a closed submission channel
//! ended turns with no record). A stop is acknowledged only once those records are processed.

use continuum_base::probe_writes::Reading;
use continuum_flow::Outbox;
use continuum_persona_llama::SightError;
use continuum_types::ai::inference_error::InferenceError;
use tokio::sync::oneshot;

use super::super::Records;
use super::{emit, record, report, transition, Driver, Suspended, TokenEvent, Turn, TurnError};

/// A stop's suspend, awaiting its acknowledgement.
pub(super) struct Stop {
    pub(super) reply: tokio::sync::oneshot::Sender<Suspended>,
    pub(super) suspension: Suspension,
}

/// What a stop's suspend did natively: minds preserved, and every mind it could not preserve, with
/// why. Its acknowledgement adds whether the records of the turns it ended were written.
pub(super) struct Suspension {
    pub(super) preserved: usize,
    pub(super) retained: Vec<(uuid::Uuid, String)>,
}

/// How an admitted turn left the engine.
pub(super) enum Ending {
    /// She answered: EOG, a stop sequence, or max_tokens.
    Answered { tokens_generated: usize, end: super::super::TurnEnd, held: usize },
    /// A step was refused or failed, or her caller hung up.
    Refused(TurnError),
    /// The engine is stopping: what her blocks computed stays hers.
    Stopping,
    /// Every submission handle was dropped while her turn was still admitted.
    Closed,
}

impl Ending {
    /// Why an unanswered turn ended, as its caller and its record read it.
    fn reason(&self) -> String {
        match self {
            Self::Answered { .. } => "answered".into(),
            Self::Refused(refused) => refused.to_string(), // cold: a refused turn
            Self::Stopping => "the engine is stopping: her state is preserved".into(),
            Self::Closed => "every submission handle was dropped".into(),
        }
    }
}

impl Driver<'_, '_> {
    /// End `turn`: the one place an admitted turn leaves the engine, so each ends in exactly one
    /// terminal record (its turn row when answered, else `persona.engine.refused`), its one-off
    /// mind released, and its caller told.
    pub(super) fn end(&mut self, turn: Turn, ending: Ending) {
        if !self.is_bound(turn.id) {
            self.withdraw(turn.id); // her turn ended before her bind: nothing is held for her arrival
        }
        // Her prefill watch ends with her turn (card 421fa7ee / #6580): every admitted turn leaves through here, so a
        // cancelled or replaced mid-prefill stops being named at once instead of until an unrelated timeout. This is the
        // one request-checked clear — a decode landing calls it too (driver/prefill_rate.rs), and for an answered turn
        // it finds nothing left to remove. Only the row this request marked goes: a replacement's own progress survives.
        crate::inference::prefill_watch::note_ended(turn.id.0, turn.req.request);
        let event = match ending {
            Ending::Answered { tokens_generated, end, held } => {
                self.mark_answered(&turn);
                self.record.send(record::Fact::Turn(Self::row(&turn, tokens_generated)));
                self.say_read_cost();
                TokenEvent::Done(Self::facts(&turn, tokens_generated, end, held))
            }
            unanswered => {
                self.withdraw_view(&turn);
                let reason = unanswered.reason();
                self.transition(&turn, transition::At::Refused { since_admit_ms: record::whole_ms(turn.submitted.elapsed()), reason: reason.clone() }); // cold: a refused turn
                match unanswered {
                    Ending::Refused(TurnError::ContinuationLost(lost)) => TokenEvent::ContinuationLost(lost),
                    Ending::Refused(TurnError::Sight(SightError::Media(llama::MediaError::DeliveryRetired))) => TokenEvent::Error(InferenceError::ViewWithdrawn),
                    _ => TokenEvent::Error(reason.into()),
                }
            }
        };
        self.finish_one_off(&turn);
        if let Some(owner) = turn.owner() {
            self.hosted.ended(owner, turn.answer, std::time::Instant::now(), &self.lane);
        }
        self.emit.send(emit::Out::End { answer: turn.answer, event });
    }

    /// A batch can end a rider while another mind leads. Resolve the same bound unit that
    /// received her tokens, including a rider beside the lead, or her parked unit after a switch.
    fn ending_mind(&mut self, turn: &Turn) -> Option<&mut super::Mind> {
        self.engine.bound_mut(turn.id).or_else(|| self.parked.get_mut(&turn.id))
    }

    /// A resident's answered `turn`: her blocks end with its generation now, so an act that follows it appends after it
    /// (`History::follows`), across a swap and a restart alike.
    fn mark_answered(&mut self, turn: &Turn) {
        if !turn.tenure().resident() {
            return; // only a resident's act is followed (`Prompt::After`): a one-off's blocks end with it, a session resends whole
        }
        let request = turn.req.request;
        match self.ending_mind(turn) {
            Some(her) => her.parts_mut().tokens.answered(request),
            None => continuum_base::probe!(class = "persona.engine.answered_unmarked", persona = %turn.id.0, request = %request, why = "her mind is neither on the Core nor parked", "a resident's answered turn found no mind to mark: her next act is sent whole"),
        }
    }

    /// An unanswered resident `turn` takes back the view end it checkpointed (`History::withdraw_view`), wherever she is:
    /// on the Core or parked. After the M5's 04:08Z restart every mind's first turn re-prefilled whole (Benchy 22,576,
    /// Atlas 48,479 tokens): the stop cut each one's turn in flight, its tail never joined her view, and the view end
    /// handed over was that turn's, past where her next prompt diverged.
    fn withdraw_view(&mut self, turn: &Turn) {
        let Some(end) = turn.boundaries.view else { return };
        if !turn.tenure().resident() || !turn.spent.advanced_view {
            return;
        }
        if let Some(her) = self.ending_mind(turn) {
            her.parts_mut().tokens.withdraw_view(end);
        }
    }

    /// Acknowledge a stop: its native suspend result as it is, with what the records of the turns it
    /// ended can be said to be.
    pub(super) fn acknowledge(&mut self, stop: Stop, stages_on: &tokio::runtime::Handle) {
        let records = self.settle_records(stages_on);
        let Suspension { preserved, retained } = stop.suspension;
        report(stop.reply, Suspended { records, preserved, retained });
    }

    /// Settle what a stop must not lose before it is acknowledged, or the loop ends ([`settle`]).
    pub(super) fn settle_records(&mut self, stages_on: &tokio::runtime::Handle) -> Records {
        stages_on.block_on(settle(&mut self.emit, &mut self.record, record::Fact::Barrier, &mut self.log_failures))
    }

    /// Every submission handle was dropped: every admitted turn ends, its records are settled, and
    /// what Emit still holds (answer ends included) passes to a drain owner on the stage runtime, so
    /// a caller still reading gets her answer's end in order and this thread ends without waiting on
    /// Emit (Codex on #6208 at 162fbe5fa7: a full Emit dropped them with the driver).
    pub(super) fn close(mut self, turns: &mut Vec<Turn>, stages_on: &tokio::runtime::Handle) {
        self.end_learning("the engine closed");
        for turn in turns.drain(..) {
            self.end(turn, Ending::Closed);
        }
        self.settle_records(stages_on);
        hand_off(self.emit, stages_on);
    }
}

/// Give `emit` to a task that hands over everything it holds, in order, then drops it, which ends
/// its stage once that stage has handled the rest.
pub(super) fn hand_off<E: Send + 'static>(mut emit: Outbox<E>, on: &tokio::runtime::Handle) -> tokio::task::JoinHandle<()> {
    on.spawn(async move { emit.drain().await })
}

/// The driver thread's last act: wait for both stages to end, never closing their intake. A stage
/// ends once its last producer is gone and it has handled what it took, so what a closing driver
/// handed to its drain owner still reaches its callers (Codex on 8f386fb4e1: stopping Emit's intake
/// here raced that drain and dropped the ends it had not yet pushed). Every producer is the
/// driver's or the drain owner's, and both end, so this always returns.
pub(in super::super) async fn finish<E, R>(
    emit: continuum_flow::StageWorker<E>,
    record: continuum_flow::StageWorker<R>,
) -> (Result<(), tokio::task::JoinError>, Result<(), tokio::task::JoinError>) {
    tokio::join!(emit.join(), record.join())
}

/// Every record sent so far is processed, confirmed by the record stage answering a barrier it reaches
/// after them (it is FIFO), with the probe-log writes that failed since `seen`. Emit is flushed but
/// never awaited: a caller that stopped reading her answer never holds the stop (Codex on 8e597e1bcd).
/// A record stage that ended first reads `Unconfirmed`.
pub(super) async fn settle<E, R>(
    emit: &mut Outbox<E>,
    record: &mut Outbox<R>,
    barrier: impl FnOnce(oneshot::Sender<()>) -> R,
    seen: &mut Reading,
) -> Records {
    emit.flush();
    let (processed, answered) = oneshot::channel();
    record.send(barrier(processed));
    record.drain().await;
    if answered.await.is_ok() {
        // the ledger's writer runs on its own thread: every line handed to it is written or counted before the count
        // is read (its barrier, awaited)
        continuum_kernel::routing::probe_file_sink::settled().await;
        let now = Reading::now();
        Records::Processed { write_failures: now.since(std::mem::replace(seen, now)) }
    } else {
        continuum_base::probe!(class = "persona.engine.records_unconfirmed", "the record stage ended before confirming a stop's last records");
        Records::Unconfirmed
    }
}

#[cfg(test)]
#[path = "ending_tests.rs"]
mod tests;
