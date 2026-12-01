//! The Senses worker: her perception region, owned, woken only by an input.

use std::sync::Arc;

use airc_core::{PeerId, TranscriptEvent};
use continuum_base::time::EpochMs;
use continuum_flow::dataflow::{Event, Publisher};
use continuum_sage::component::{Ctx, Key, Component, Wiring};
use continuum_flow::Qos;
use tokio::sync::{mpsc, oneshot};
use uuid::Uuid;

use crate::cognition::room::feed::{Arrival, Fed};
use crate::cognition::room::thread::{Threaded, THREADED};

/// Her rest's timer key; her continuation's deadline holds `Key::ONE`.
const REST: Key = Key(1);
use crate::cognition::attention::{AttentionDial, Continuation};
use crate::cognition::conversation::persona_identity::PersonaIdentity;
use crate::cognition::conversation::salience::SpeechLine;
use super::Calling;
use crate::cognition::conversation::Wake;
use crate::persona::mind_state::{ActivityCursor, MindStateError};
use crate::persona::perception_region::PerceptionRegion;

/// What wakes her senses: a room event, or one of her own acts.
pub enum Sensed {
    /// A room event of her rooms from the one feed (classified once there), after her thread took it in.
    Heard(Event<Threaded>),
    /// Her memberships: the activities she is in.
    Joined(Vec<(Uuid, String)>),
    /// Where room events go on to her conversation's admission (replaced on every membership
    /// change, with the pump that reads it).
    Admit(mpsc::Sender<Arc<TranscriptEvent>>),
    /// Her standing board when she joins: her cards and the open reviews in her rooms.
    Standing(crate::persona::work_board::board_index::Standing),
    /// Her turn took in `room` through `cursor`.
    Perceived { room: Uuid, cursor: ActivityCursor },
    /// Her act: what she works on next. Saved to her mind state in `dir`; the outcome is answered.
    Continuation { continuation: Option<Continuation>, dir: std::path::PathBuf, saved: oneshot::Sender<Result<(), MindStateError>> },
    /// Her act: how wide her door is.
    Dial(AttentionDial),
    /// She started a turn for this wake: it stops calling.
    Took(Wake),
    /// A turn of hers began, whatever woke her: what her world did until now is in it.
    Turned,
    /// Her turn ended after `ms`; `engaged` = she answered a line or moved her work. Her rest starts.
    TurnEnded { ms: u64, engaged: bool },
    /// Her rest ended: her own time.
    Rested,
    /// Her continuation's time came.
    Due,
}

impl From<Event<Threaded>> for Sensed {
    fn from(event: Event<Threaded>) -> Self {
        Sensed::Heard(event)
    }
}

/// Her senses: a part of her, a SAGE `Component`, so its worker, its subscription to the one feed,
/// its timer and the provenance of what it publishes are the engine's, not written here.
pub(super) struct Senses {
    pub(super) persona: Uuid,
    pub(super) peer: PeerId,
    pub(super) identity: PersonaIdentity,
    pub(super) region: PerceptionRegion,
    pub(super) admission: Option<mpsc::Sender<Arc<TranscriptEvent>>>,
    /// What calls her, on her mind's bus.
    pub(super) calling: Publisher<Calling>,
    pub(super) published: Calling,
    /// Her awareness strip, on her mind's bus.
    pub(super) strip: Publisher<crate::persona::awareness::AwarenessSnapshot>,
    /// The strip last published, without its clock: republished only when what she perceives moved.
    pub(super) strip_published: Option<crate::persona::awareness::AwarenessSnapshot>,
    pub(super) due_at: Option<u64>,
    /// A saved continuation calls her with `Resume` until she takes it.
    pub(super) resume_pending: bool,
    /// The due time of the continuation she already took a wake for: it stops calling until
    /// she sets a new one.
    pub(super) served_due: Option<u64>,
    /// When her rest's timer is armed for, so it is re-armed only when her rest moves.
    pub(super) rest_at: Option<u64>,
    /// Each speaker she has heard and whether the one directory said human, with when it was asked:
    /// asked again only after the directory's own refresh, so a live room's flood is one lookup per
    /// speaker per minute, never a process-wide lock per line (THE-WHOLE-MIND law 10).
    pub(super) speakers: std::collections::HashMap<Uuid, (bool, u64)>,
}

impl Component for Senses {
    type Input = Sensed;
    const NAME: &'static str = "senses";
    const QOS: Qos = Qos::Interactive;

    fn wire(&self, wiring: &mut Wiring<'_, Self>) {
        wiring.hear::<Threaded>(THREADED, super::UNHEARD);
    }

    async fn handle(&mut self, input: Sensed, ctx: &mut Ctx<Self>) {
        let now = EpochMs::now().millis();
        match input {
            Sensed::Heard(event) => self.hear(&event.value.0, now),
            Sensed::Joined(rooms) => {
                for (room, name) in rooms {
                    self.region.join(room, name);
                }
                crate::cognition::room::feed::attach_rooms(&self.region.activities());
            }
            Sensed::Admit(admission) => self.admission = Some(admission),
            Sensed::Standing(standing) => {
                self.region.seed_her_cards(standing.her_cards);
                self.region.link_reviews(standing.review_links);
                // What opened while she was away is perceived now, through the one path a live
                // opening takes, so salience judges it the same way.
                // One fold per room, never per review: a room's openings arrive as one delta.
                let mut by_room: std::collections::BTreeMap<Uuid, Vec<_>> = std::collections::BTreeMap::new();
                for (room, opened) in standing.open_reviews {
                    by_room.entry(room).or_default().push(opened);
                }
                for (room, openings) in by_room {
                    if self.region.is_in(room) {
                        self.region.observe_board(room, openings, now);
                    }
                }
            }
            Sensed::Perceived { room, cursor } => self.region.perceived(room, &cursor),
            Sensed::Continuation { continuation, dir, saved } => {
                self.region.set_continuation(continuation);
                self.served_due = None;
                let outcome = self.region.save(&dir, now);
                if saved.send(outcome).is_err() {
                    continuum_base::probe!(class = "mind.senses.unanswered", persona = %self.persona, "her continuation was set; the act that asked is gone");
                }
            }
            Sensed::Dial(dial) => self.region.set_dial(dial),
            Sensed::Took(wake) => match wake {
                Wake::Resume => self.resume_pending = false,
                Wake::Continuation => self.served_due = self.region.continuation_due_ms(),
                // A Perceive stops calling when her turn perceives the activity; her own time when
                // the turn begins (`Turned`).
                Wake::Perceive { .. } | Wake::Own => {}
            },
            Sensed::Turned => self.region.turned(),
            Sensed::TurnEnded { ms, engaged } => self.region.turn_ended(ms, engaged, now),
            Sensed::Rested => {}
            Sensed::Due => {}
        }
        self.schedule_due(now, ctx);
        // Her strip first: a part woken by what calls her reads a strip at least as new.
        self.publish_strip(now, ctx);
        self.publish(now, ctx);
    }
}

impl Senses {
    /// Whether `speaker` is human, from her own memo of the one directory's answer; asked again once
    /// the directory has refreshed (`room_directory::HUMANS_REFRESH`).
    fn is_human(&mut self, speaker: Uuid, now: u64) -> bool {
        let refresh = crate::cognition::room_directory::HUMANS_REFRESH.as_millis() as u64;
        match self.speakers.get(&speaker) {
            Some((human, asked)) if now.saturating_sub(*asked) < refresh => *human,
            _ => {
                let human = crate::cognition::room_directory::is_human_peer(speaker);
                self.speakers.insert(speaker, (human, now));
                human
            }
        }
    }

    /// One room event: her region learns it if she is in that room, and her conversation's
    /// admission gets it.
    fn hear(&mut self, arrival: &Arrival, now: u64) {
        let event = arrival.event.event();
        let room = event.room_id.as_uuid();
        if !self.region.is_in(room) {
            return;
        }
        match &arrival.fed {
            Fed::Speech => {
                let line = SpeechLine::from_event_for(event, &self.identity);
                // Who is human is the one directory's fact, asked of a speaker once per its refresh.
                if self.is_human(line.sender, now) {
                    self.region.note_human(line.sender);
                }
                self.region.observe_speech(room, line, now);
            }
            Fed::Board(change) => {
                // Which cards are hers moves with the same facts she hears: hers when she claimed,
                // submitted or moved it, not hers once it settled or she released it.
                self.region.track_her_card(change, self.peer.as_uuid());
                // Her own act's echo is hers, not news (the same rule as her words).
                if change.actor() != Some(self.peer.as_uuid()) {
                    self.region.observe_board(room, vec![change.clone()], now);
                }
            }
            Fed::OtherWork(_) | Fed::NotPerception(_) => {}
        }
        if matches!(arrival.fed, Fed::NotPerception(_)) {
            return;
        }
        if let Some(admission) = &self.admission {
            if let Err(mpsc::error::TrySendError::Full(_)) = admission.try_send(Arc::clone(event)) {
                continuum_base::probe!(
                    class = "mind.feed.event_dropped",
                    persona = %self.persona,
                    "her admission channel is full; the one truth still holds the event for her next page"
                );
            }
        }
    }

    /// Her one timer, her continuation's deadline: armed through the engine, replaced when she
    /// sets a new one, dropped when she clears it.
    fn schedule_due(&mut self, now: u64, ctx: &mut Ctx<Self>) {
        // Her rest's end, on its own key: armed when her rest moves, dropped while she is in a turn.
        let rest = self.region.rests_until_ms().filter(|until| *until > now);
        if rest != self.rest_at {
            self.rest_at = rest;
            match rest {
                Some(until) => ctx.after(REST, std::time::Duration::from_millis(until - now), Sensed::Rested),
                None => ctx.cancel(REST),
            }
        }
        let due = self.region.continuation_due_ms().filter(|due| *due > now);
        if due == self.due_at {
            return;
        }
        self.due_at = due;
        match due {
            Some(due) => ctx.after(Key::ONE, std::time::Duration::from_millis(due - now), Sensed::Due),
            None => ctx.cancel(Key::ONE),
        }
    }

    /// What calls her now, loudest first, from her region's own answer: `Resume` until she
    /// takes it, then an activity loud enough for her dial, then her continuation once due and
    /// until she takes it.
    fn calling(&mut self, now: u64) -> Option<Wake> {
        if self.resume_pending {
            return Some(Wake::Resume);
        }
        match self.region.wake_for(now) {
            Some(Wake::Continuation) if self.served_due.is_some() && self.served_due == self.region.continuation_due_ms() => None,
            other => other,
        }
    }

    /// Every activity loud enough to have woken her that she has not perceived yet.
    fn pending(&self) -> std::collections::BTreeSet<Uuid> {
        self.region.activities().into_iter().filter(|activity| self.region.is_pending(*activity)).collect()
    }

    /// Publish her awareness strip, when what she perceives moved (its clock alone is not a move).
    fn publish_strip(&mut self, now: u64, ctx: &Ctx<Self>) {
        // Built only when something she perceives moved: a flood of inputs that moved nothing she is
        // shown builds no strip (THE-WHOLE-MIND law 10).
        if !self.region.take_moved() {
            return;
        }
        let mut strip = self.region.snapshot(now);
        let at_ms = strip.at_ms;
        strip.at_ms = 0;
        if self.strip_published.as_ref() == Some(&strip) {
            return;
        }
        self.strip_published = Some(strip.clone());
        strip.at_ms = at_ms;
        continuum_base::probe!(
            class = "mind.load",
            persona = %self.persona,
            live = strip.load.live_activities,
            unread = strip.load.unread_total,
            context_share = strip.load.context_share,
            "shown to her, never a cap"
        );
        ctx.publish(&mut self.strip, strip);
    }

    /// Publish what calls her, when it changed.
    fn publish(&mut self, now: u64, ctx: &Ctx<Self>) {
        let calling = Calling { wake: self.calling(now), pending: self.pending() };
        if calling == self.published {
            return;
        }
        self.published = calling.clone();
        ctx.publish(&mut self.calling, calling);
    }
}

/// Her senses are a Sense: what calls her to act and the strip of what she perceives stay hers.
impl continuum_sage::mind::MindPart for Senses {
    const FAMILY: continuum_sage::mind::Family = continuum_sage::mind::Family::Sense;
    const SAYS: &'static [continuum_sage::mind::Says] =
        &[continuum_sage::mind::Says::her(super::CALLING), continuum_sage::mind::Says::her(super::AWARENESS)];
}
