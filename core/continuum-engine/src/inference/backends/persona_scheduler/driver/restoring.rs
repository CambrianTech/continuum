//! Preserved minds not yet back (UNIFIED-PAGING.md, "Restore is on demand for every stream").
//!
//! A start restores nobody. Every stream the last stop published waits here as its manifest entries, and comes back
//! at her first touch: her record quoted on this thread, her files taken over, mapped and read by a worker
//! ([`Restorer`]), and her blocks attached and published here, the one publisher. A turn that arrives for her before
//! she is back waits on her entry, and is admitted, in order, once she is parked; so nothing reads her as absent
//! while an entry of hers remains, and no other mind's step waits on her storage.
//!
//! [`Waiting`] is the whole state and has one writer, this thread. The worker is given owned jobs and answers with
//! one submission each; an answer is published only while its ticket is still her entry's, so a stop, or a restore
//! that moved to her next entry meanwhile, drops it and her file stays where the manifest names it.

use std::collections::VecDeque;
use std::path::PathBuf;
use std::time::Duration;

use continuum_flow::dataflow::OwnerId;
use continuum_flow::Qos;
use continuum_persona_llama::{Prepared, Preparer, Quote};
use continuum_sage::component::{node, start, Component, Ctx, Running, Wiring};
use tokio::sync::mpsc::WeakUnboundedSender;

use super::preserve::{FilesRead, MindFiles, PreservedMind, RestoreRefusal, Restored};
use super::*;

/// Where a mind is, asked before anything is built for her.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Whereabouts {
    /// Bound or parked: her unit is in this engine's hands.
    Here,
    /// An entry of hers waits or is on its way back: nothing may be built for her until it settles.
    Coming,
    /// Nothing of hers is held or preserved: she starts cold.
    Absent,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Stage {
    /// Untouched, or touched and waiting its turn for the worker.
    Deferred,
    /// Her files are with the worker under this ticket.
    Mapping { ticket: u64 },
}

/// One stream's entries, and the turns that came for her before she was back. `R` is a turn's request.
struct Entry<R> {
    /// Her manifest entries, the latest publication first: the first that verifies is hers.
    candidates: VecDeque<PreservedMind>,
    stage: Stage,
    turns: Vec<R>,
}

/// What a settled restore leaves for her.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum Next {
    /// Another entry of hers is tried.
    Candidate,
    /// None is left: she is absent from here on.
    Absent,
}

/// The restore with the worker: when she was first reached for it, and what quoting her record took.
#[derive(Debug, Clone, Copy)]
pub(super) struct Flight {
    since: Instant,
    quote: Duration,
}

/// Every preserved stream not yet back.
pub(super) struct Waiting<R> {
    entries: HashMap<PersonaId, Entry<R>>,
    /// Touched and not yet with the worker, in order: one restore is in flight at a time.
    touched: VecDeque<PersonaId>,
    in_flight: Option<(PersonaId, Flight)>,
    tickets: u64,
    /// Turns whose mind has settled (back, or absent): admitted at the next intake.
    ready: Vec<R>,
}

impl<R> Waiting<R> {
    /// The streams `minds` name, each with her entries in the manifest's order.
    pub(super) fn of(minds: impl IntoIterator<Item = PreservedMind>) -> Self {
        let mut entries: HashMap<PersonaId, Entry<R>> = HashMap::new();
        for mind in minds {
            let entry = entries.entry(PersonaId(mind.persona)).or_insert_with(|| Entry { candidates: VecDeque::new(), stage: Stage::Deferred, turns: Vec::new() });
            entry.candidates.push_back(mind);
        }
        Self { entries, touched: VecDeque::new(), in_flight: None, tickets: 0, ready: Vec::new() }
    }

    pub(super) fn holds(&self, id: PersonaId) -> bool {
        self.entries.contains_key(&id)
    }

    pub(super) fn ids(&self) -> impl Iterator<Item = PersonaId> + '_ {
        self.entries.keys().copied()
    }

    /// The entry of each stream that would be tried first.
    pub(super) fn heads(&self) -> impl Iterator<Item = &PreservedMind> + '_ {
        self.entries.values().filter_map(|entry| entry.candidates.front())
    }

    /// `turn` waits for her, if she is one of these; handed back when she is not.
    pub(super) fn wait(&mut self, id: PersonaId, turn: R) -> Option<R> {
        match self.entries.get_mut(&id) {
            Some(entry) => {
                entry.turns.push(turn);
                None
            }
            None => Some(turn),
        }
    }

    /// She is wanted: her restore takes its place in line. Touched again while in line or with the worker, she has
    /// the one restore already.
    pub(super) fn touch(&mut self, id: PersonaId) {
        let deferred = self.entries.get(&id).is_some_and(|entry| entry.stage == Stage::Deferred);
        if deferred && !self.touched.contains(&id) {
            self.touched.push_back(id);
        }
    }

    /// The next touched stream to restore and the entry to try, when no restore is in flight.
    pub(super) fn next(&mut self) -> Option<(PersonaId, &PreservedMind)> {
        if self.in_flight.is_some() {
            return None;
        }
        let id = self.touched.pop_front()?;
        self.entries.get(&id).and_then(|entry| entry.candidates.front()).map(|mind| (id, mind))
    }

    /// Her files go to the worker, her restore begun at `since`: the ticket its answer must carry.
    pub(super) fn sent(&mut self, id: PersonaId, since: Instant) -> Option<u64> {
        let entry = self.entries.get_mut(&id)?;
        self.tickets += 1;
        entry.stage = Stage::Mapping { ticket: self.tickets };
        self.in_flight = Some((id, Flight { since, quote: since.elapsed() }));
        Some(self.tickets)
    }

    /// Her restore could not go on through no fault of her entry: she is first in line again, as she was.
    pub(super) fn requeue(&mut self, id: PersonaId) {
        if let Some(entry) = self.entries.get_mut(&id) {
            entry.stage = Stage::Deferred;
            self.in_flight = self.in_flight.filter(|(flying, _)| *flying != id);
            self.touched.retain(|waiting| *waiting != id);
            self.touched.push_front(id);
        }
    }

    /// The worker answered under `ticket`: the entry it was prepared for, while that is still what she waits on.
    /// The worker is free for the next either way it was hers.
    pub(super) fn answered(&mut self, id: PersonaId, ticket: u64) -> Option<(&PreservedMind, Flight)> {
        let entry = self.entries.get(&id).filter(|entry| entry.stage == Stage::Mapping { ticket })?;
        let (_, flight) = self.in_flight.filter(|(flying, _)| *flying == id)?;
        self.in_flight = None;
        entry.candidates.front().map(|mind| (mind, flight))
    }

    /// She is back: her entry is gone, and her waiting turns are ready.
    pub(super) fn back(&mut self, id: PersonaId) {
        if let Some(entry) = self.entries.remove(&id) {
            self.ready.extend(entry.turns);
        }
    }

    /// The entry tried for her did not verify and is out of line: her next is tried at once when turns wait for
    /// her, and with none left she is absent and her turns are ready (she starts cold, as a refused resume does).
    pub(super) fn refused(&mut self, id: PersonaId) -> Next {
        let Some(entry) = self.entries.get_mut(&id) else { return Next::Absent };
        entry.candidates.pop_front();
        entry.stage = Stage::Deferred;
        self.in_flight = self.in_flight.filter(|(flying, _)| *flying != id);
        if entry.candidates.is_empty() {
            self.back(id);
            return Next::Absent;
        }
        if !entry.turns.is_empty() {
            self.touched.push_back(id);
        }
        Next::Candidate
    }

    /// Turns whose mind has settled since the last call.
    pub(super) fn ready(&mut self) -> Vec<R> {
        std::mem::take(&mut self.ready)
    }

    /// A stop: every waiting turn is handed back to be ended, and every entry is as the manifest left it. An answer
    /// still on its way carries a ticket no entry holds, so it is dropped unpublished.
    pub(super) fn stop(&mut self) -> Vec<R> {
        let mut ended = std::mem::take(&mut self.ready);
        for entry in self.entries.values_mut() {
            entry.stage = Stage::Deferred;
            ended.append(&mut entry.turns);
        }
        self.touched.clear();
        self.in_flight = None;
        ended
    }
}

/// One restore's file work, owned by the worker while it runs.
pub(in crate::inference::backends::persona_scheduler) struct Job {
    id: PersonaId,
    ticket: u64,
    quote: Quote,
    kv: PathBuf,
    files: MindFiles,
}

/// The worker's answer.
pub(in crate::inference::backends) struct Step {
    id: PersonaId,
    ticket: u64,
    took: Duration,
    result: Result<(Prepared, FilesRead, MindFiles), RestoreRefusal>,
}

impl Job {
    fn run(self, preparer: &Preparer) -> Step {
        let Job { id, ticket, quote, kv, files } = self;
        let began = Instant::now();
        let result = files.read().and_then(|read| match preparer.prepare(quote, &kv) {
            Ok(prepared) => Ok((prepared, read, files)),
            Err(source) => Err(RestoreRefusal::Map { path: kv, source }),
        });
        Step { id, ticket, took: began.elapsed(), result }
    }
}

/// The part that takes a preserved mind's files over and reads them, beside the engine's steps.
pub(super) struct Restorer {
    preparer: Preparer,
    lane: WeakUnboundedSender<Submission>,
}

/// What the restore part hears: a job from the driver, and that job's answer back from off its worker.
pub(super) enum Work {
    Job(Job),
    Done(Step),
}

/// A job's answer is owed from the moment it is taken: dropped unanswered (its file work panicked), it answers that
/// the worker failed, so her entry is judged and her turns go on. A mind never waits on an answer nobody will send.
struct Owed {
    id: PersonaId,
    ticket: u64,
    /// Where the failure is said; `None` once the job has its own answer.
    lane: Option<WeakUnboundedSender<Submission>>,
}

impl Owed {
    /// The job ran to its end: its own answer is the one sent.
    fn settled(mut self) {
        self.lane = None;
    }
}

impl Drop for Owed {
    fn drop(&mut self) {
        if let Some(lane) = &self.lane {
            publish(lane, Step { id: self.id, ticket: self.ticket, took: Duration::ZERO, result: Err(RestoreRefusal::Worker) });
        }
    }
}

/// Hand `step` to the engine's queue. An engine already gone has nobody to publish her: the step drops and her file
/// stays where the manifest names it.
fn publish(lane: &WeakUnboundedSender<Submission>, step: Step) {
    if let Some(lane) = lane.upgrade() {
        drop(lane.send(Submission::Restore(Box::new(step))));
    }
}

impl Component for Restorer {
    type Input = Work;
    const NAME: &'static str = "persona.restore";
    const QOS: Qos = Qos::Work;
    fn wire(&self, _: &mut Wiring<'_, Self>) {}

    async fn handle(&mut self, work: Work, ctx: &mut Ctx<Self>) {
        match work {
            // the file work runs off every worker (`Ctx::off`): this part hears its next job meanwhile
            Work::Job(job) => {
                let preparer = Preparer::clone(&self.preparer); // cold: one path and a static adapter, once per restore
                let owed = Owed { id: job.id, ticket: job.ticket, lane: Some(WeakUnboundedSender::clone(&self.lane)) };
                let run = move || {
                    let step = job.run(&preparer);
                    owed.settled();
                    step
                };
                ctx.off(run, Work::Done);
            }
            Work::Done(step) => publish(&self.lane, step),
        }
    }
}

/// The worker for this engine's restores, on the runtime its stages run on.
pub(super) fn worker(preparer: Preparer, lane: &WeakUnboundedSender<Submission>, stages_on: &tokio::runtime::Handle) -> Running<Restorer> {
    let _on = stages_on.enter();
    start(Restorer { preparer, lane: WeakUnboundedSender::clone(lane) }, node(), OwnerId(Uuid::nil()), 0)
}

/// What one restore took, part by part.
#[derive(Debug, Clone, Copy, Default)]
struct Took {
    quote: Duration,
    worker: Duration,
    commit: Duration,
    /// From her restore's start on this thread to its settling.
    waited: Duration,
}

impl Driver<'_, '_> {
    /// Where `id` is. A cold mind is built only for one that is `Absent`.
    pub(super) fn whereabouts(&self, id: PersonaId) -> Whereabouts {
        if self.waiting.holds(id) {
            Whereabouts::Coming
        } else if self.parked.contains_key(&id) || self.is_bound(id) {
            Whereabouts::Here
        } else {
            Whereabouts::Absent
        }
    }

    /// A turn for a mind not yet back waits on her entry and starts her restore; any other is handed back to be
    /// admitted. Nothing of admission (her prefix reuse, her basis, her place with the lane) runs before she is back.
    pub(super) fn held_for_restore(&mut self, req: GenerationRequest<llama::ProjectedVisual>) -> Option<GenerationRequest<llama::ProjectedVisual>> {
        let id = match req.turn.stream {
            super::super::TurnStream::Resident(stream) => PersonaId(stream.id()),
            super::super::TurnStream::External(session) => PersonaId(session.id()),
            super::super::TurnStream::OneOff => return Some(req),
        };
        let waits = self.waiting.wait(id, req);
        if waits.is_none() {
            self.wanted(id);
        }
        waits
    }

    /// `id` is wanted here: her restore starts if it has not.
    pub(super) fn wanted(&mut self, id: PersonaId) {
        self.waiting.touch(id);
        self.restore_next();
    }

    /// Start the next touched restore while the worker is free. One with nothing for a worker to take over (her
    /// record carries her rows, or this node maps no files) comes back here and the next is looked at.
    fn restore_next(&mut self) {
        while let Some((id, mind)) = self.waiting.next() {
            let mind = PreservedMind::clone(mind); // cold: one manifest entry, once per restore
            let began = Instant::now();
            let teller = self.restorer.as_ref().map(Running::teller);
            let Some(store) = self.store.as_mut() else {
                // a stop holds the store: no restore starts, and she keeps her place in line
                self.waiting.requeue(id);
                return;
            };
            let files = match store.files(&mind) {
                Ok(files) => files,
                Err(refused) => {
                    self.restore_settled(id, mind, Err(refused), Took::default());
                    continue;
                }
            };
            let her = MindId { persona: id, epoch: Epoch(mind.epoch) };
            let kv = files.kv.clone(); // cold: one path, once per restore
            match (kv, teller) {
                (Some(kv), Some(teller)) => {
                    let quote = match self.engine.storage().quote(her, &files.record, mind.generation) {
                        Ok(quote) => quote,
                        Err(refused) => {
                            self.restore_settled(id, mind, Err(refused.into()), Took::default());
                            continue;
                        }
                    };
                    let Some(ticket) = self.waiting.sent(id, began) else { continue };
                    if teller.try_tell(Work::Job(Job { id, ticket, quote, kv, files })).is_err() {
                        // one restore is in flight at a time, so its slot is never full: the worker has ended, which
                        // is this runtime going down. Her entry is as the manifest left it and every waiting turn is
                        // told so, as at a stop.
                        self.end_waiting();
                        return;
                    }
                }
                _ => {
                    let restored = store.restore(self.engine.storage(), &mind);
                    self.restore_settled(id, mind, restored, Took { commit: began.elapsed(), waited: began.elapsed(), ..Took::default() });
                }
            }
        }
    }

    /// End every turn waiting on a mind not yet back, as a stop ends a turn in flight; every entry stands as loaded.
    pub(super) fn end_waiting(&mut self) {
        for req in self.waiting.stop() {
            tell(&req.turn.response_tx, TokenEvent::Error("the engine is stopping: her minds are preserved, and her turn starts after it restarts".into()));
        }
    }

    /// The worker's answer: published if it is still the restore she waits on, then the next restore starts.
    pub(super) fn restored(&mut self, step: Step) {
        let Step { id, ticket, took, result } = step;
        let Some((mind, flight)) = self.waiting.answered(id, ticket).map(|(mind, flight)| (PreservedMind::clone(mind), flight)) else {
            // a stop, or her next entry, came between: what was prepared drops here and her file stays where it was
            return;
        };
        let Some(store) = self.store.as_ref() else {
            self.waiting.requeue(id); // a stop holds the store: what was prepared drops, and she keeps her place
            return;
        };
        let began = Instant::now();
        // the one publisher: her record is quoted again in the attach and must be what her memory was prepared for
        let outcome = result.and_then(|(prepared, read, files)| {
            let blocks = self.engine.storage().attach(prepared, &files.record)?;
            Ok(store.checkpoints_back(blocks, &mind, read))
        });
        let took = Took { quote: flight.quote, worker: took, commit: began.elapsed(), waited: flight.since.elapsed() };
        self.restore_settled(id, mind, outcome, took);
        self.restore_next();
    }

    /// One entry's restore is over: she is parked, or the entry is retired or held and her next is tried.
    fn restore_settled(&mut self, id: PersonaId, mind: PreservedMind, outcome: Result<Restored, RestoreRefusal>, took: Took) {
        match outcome {
            Ok(Restored { blocks, held, checkpoints }) => {
                continuum_base::probe!(class = "persona.engine.resumed", persona = %mind.persona, tokens = held.len() as u64, in_place = mind.kv.is_some(), marked = mind.answered.is_some(), basis = %mind.basis,
                    quote_us = took.quote.as_micros() as u64, worker_us = took.worker.as_micros() as u64, commit_us = took.commit.as_micros() as u64, waited_us = took.waited.as_micros() as u64,
                    "a mind came back from her preserved files, under the genes her blocks were computed with");
                // a mind resumed from disk keeps her genes and their files, never the adapters themselves
                let genome = Basis::resumed(mind.basis, mind.genes).applied(basis::Holder::Resident(mind.persona));
                let mut tokens = History::from(held).with_checkpoints(checkpoints, &genome);
                if let Err(past) = tokens.ending_with(mind.answered.map(|answer| (answer.request, answer.end))) {
                    continuum_base::probe!(class = "persona.engine.mark_refused", persona = %mind.persona, why = %past, "her preserved mark names tokens she did not come back with: her next act is sent whole");
                }
                let parts = Parts { blocks, tokens, genome, learning: (), decode: Tenure::Resident };
                self.parked.insert(id, Mind::new(id, Epoch(mind.epoch), parts));
                self.waiting.back(id);
            }
            Err(refused) => {
                let Some(store) = self.store.as_mut() else {
                    self.waiting.requeue(id); // a stop holds the store: her entry is judged at her next restore
                    return;
                };
                // an entry whose history is gone holds nothing of hers: it leaves the manifest at the next publish, so it is
                // not tried again at every start (the M5 2026-12-12: entries naming .tok files deleted at 14:02Z were
                // refused at each of the day's starts)
                if refused.names_nothing() {
                    continuum_base::probe!(class = "persona.engine.entry_retired", persona = %mind.persona, tokens = mind.tokens.count, why = %refused,
                        "a preserved entry names a history that is gone: it is retired, and another of hers, or her context, serves her");
                    store.retire(&mind);
                } else {
                    runtime::logger("persona-scheduler").warn(&format!("preserved mind {} did not verify; her entry is held: {refused}", mind.persona));
                    continuum_base::probe!(class = "persona.engine.resume_refused", persona = %mind.persona, tokens = mind.tokens.count, why = %refused, "a preserved entry did not verify; it is held on disk and in every manifest this core publishes");
                    store.hold(mind);
                }
                self.waiting.refused(id); // her next entry is tried, or she starts cold
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::preserve::Tokens;
    use super::*;

    fn entry(persona: Uuid, generation: u64) -> PreservedMind {
        PreservedMind { persona, epoch: 1, basis: String::new(), genes: Vec::new(), generation, record: format!("{persona}.{generation}.cpb"), kv: None, tokens: Tokens { name: format!("{persona}.{generation}.tok"), count: 0 }, checkpoints: Vec::new(), answered: None }
    }

    // what this catches: two turns for one deferred mind starting two restores, or the second being admitted before she is back
    #[test]
    fn touches_while_she_is_coming_share_one_restore() {
        let her = Uuid::now_v7();
        let mut waiting: Waiting<u8> = Waiting::of([entry(her, 7)]);
        let id = PersonaId(her);
        assert_eq!(waiting.wait(id, 1), None);
        waiting.touch(id);
        assert_eq!(waiting.next().map(|(id, mind)| (id, mind.generation)), Some((id, 7)));
        let ticket = waiting.sent(id, Instant::now()).expect("test: her entry is there"); // expect: the test's own precondition
        assert_eq!(waiting.wait(id, 2), None);
        waiting.touch(id);
        assert!(waiting.next().is_none(), "she is with the worker: a second touch starts nothing");
        assert!(waiting.holds(id) && waiting.ready().is_empty(), "nothing of hers is admitted before she is back");
        assert_eq!(waiting.answered(id, ticket).map(|(mind, _)| mind.generation), Some(7));
        waiting.back(id);
        assert_eq!(waiting.ready(), [1, 2], "her turns are admitted in the order they came");
        assert!(!waiting.holds(id));
    }

    // what this catches: a mind read as absent (and built cold) while an entry of hers could still bring her back
    #[test]
    fn she_is_never_absent_while_an_entry_remains() {
        let her = Uuid::now_v7();
        let id = PersonaId(her);
        let mut waiting: Waiting<u8> = Waiting::of([entry(her, 9), entry(her, 8)]);
        assert_eq!(waiting.wait(id, 1), None);
        waiting.touch(id);
        assert_eq!(waiting.next().map(|(_, mind)| mind.generation), Some(9), "the latest publication is tried first");
        let first = waiting.sent(id, Instant::now()).expect("test: her entry is there"); // expect: the test's own precondition
        assert!(waiting.answered(id, first).is_some());
        assert_eq!(waiting.refused(id), Next::Candidate);
        assert!(waiting.holds(id) && waiting.ready().is_empty(), "her turn still waits: an older entry of hers is tried");
        assert_eq!(waiting.next().map(|(_, mind)| mind.generation), Some(8), "tried at once, because a turn waits for her");
        let second = waiting.sent(id, Instant::now()).expect("test: her entry is there"); // expect: the test's own precondition
        assert!(waiting.answered(id, first).is_none(), "the refused entry's ticket publishes nothing");
        assert!(waiting.answered(id, second).is_some());
        assert_eq!(waiting.refused(id), Next::Absent);
        assert!(!waiting.holds(id), "only with no entry left is she absent");
        assert_eq!(waiting.ready(), [1], "and her turn is admitted to start her cold");
    }

    // what this catches: a stop before her first touch, or while her files are with the worker, changing what the manifest says of her
    #[test]
    fn a_stop_leaves_every_entry_as_loaded_and_ends_her_waiting_turns() {
        let (touched, untouched) = (Uuid::now_v7(), Uuid::now_v7());
        let mut waiting: Waiting<u8> = Waiting::of([entry(touched, 3), entry(untouched, 3)]);
        let id = PersonaId(touched);
        assert_eq!(waiting.wait(id, 5), None);
        waiting.touch(id);
        assert!(waiting.next().is_some());
        let ticket = waiting.sent(id, Instant::now()).expect("test: her entry is there"); // expect: the test's own precondition
        assert_eq!(waiting.stop(), [5], "her waiting turn is ended by the stop");
        assert!(waiting.answered(id, ticket).is_none(), "the worker's late answer is dropped unpublished");
        assert_eq!(waiting.heads().count(), 2, "both entries stand for the next start");
        assert!(waiting.holds(id) && waiting.holds(PersonaId(untouched)));
    }

    // what this catches: a restore for one mind holding up another's, or a look at the entries starting a restore
    #[test]
    fn restores_run_one_at_a_time_in_touch_order_and_reads_start_none() {
        let (first, second) = (Uuid::now_v7(), Uuid::now_v7());
        let mut waiting: Waiting<u8> = Waiting::of([entry(first, 1), entry(second, 1)]);
        assert_eq!(waiting.ids().count(), 2);
        assert_eq!(waiting.heads().count(), 2);
        assert!(waiting.next().is_none(), "reading the entries touched nobody");
        waiting.touch(PersonaId(first));
        waiting.touch(PersonaId(second));
        assert_eq!(waiting.next().map(|(id, _)| id), Some(PersonaId(first)));
        let ticket = waiting.sent(PersonaId(first), Instant::now()).expect("test: her entry is there"); // expect: the test's own precondition
        assert!(waiting.next().is_none(), "the second waits for the worker, not on this thread");
        assert!(waiting.answered(PersonaId(first), ticket).is_some());
        waiting.back(PersonaId(first));
        assert_eq!(waiting.next().map(|(id, _)| id), Some(PersonaId(second)));
    }
}
