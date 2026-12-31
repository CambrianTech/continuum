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
use crate::cognition::attention::{AttentionDial, Continuation};
use crate::cognition::conversation::persona_identity::PersonaIdentity;
use crate::cognition::conversation::salience::{Said, SpeechLine};
use super::Calling;
use continuum_live::media::{noticing::CameraSignal, openings::{Openings, OPENED}};
use continuum_flow::dataflow::Snapshot;
use continuum_live::media::openings::CameraOffers;
use crate::cognition::conversation::Wake;
use crate::persona::mind_state::{ActivityCursor, MindStateError};
use crate::persona::perception_region::PerceptionRegion;

/// What wakes her senses: a room event, or one of her own acts.
pub enum Sensed {
    Camera(Event<CameraSignal>),
    Surface(Result<Option<(Arc<CameraSignal>, continuum_live::media::Observation)>, continuum_sage::component::Panicked>),
    /// Her look at one camera offer ended, read or missed.
    Looked { room: Uuid, id: Uuid, looked: super::sight::Looked },
    OpeningsChanged,
    Available(Arc<CameraOffers>),
    /// A room event of her rooms from the one feed (classified once there), after her thread took it in.
    Heard(Event<Threaded>),
    /// Her memberships: the activities she is in.
    Joined(Vec<(Uuid, String)>),
    /// Where room events go on to her conversation's admission (replaced on every membership
    /// change, with the pump that reads it).
    Admit(mpsc::UnboundedSender<Arc<TranscriptEvent>>),
    /// Read her standing board through `citizen` beside her join, off this worker (`Ctx::run`):
    /// a board read must not hold her stream back (Joel 2026-12-01: "routing is to be done quickly").
    ReadStanding(Arc<dyn crate::persona::airc_citizen::AircCitizen>),
    /// What that read ended with.
    StandingRead(Result<Result<crate::persona::work_board::her_boards::Standing, airc_lib::AircError>, continuum_sage::component::Panicked>),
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
    /// Her turn ended, as she ended it: runnable again at once unless she slept.
    TurnEnded(crate::persona::perception_region::TurnEnd),
    /// Her continuation's time came.
    Due,
}

impl From<Event<CameraSignal>> for Sensed {
    fn from(event: Event<CameraSignal>) -> Self {
        Self::Camera(event)
    }
}

impl From<Snapshot<CameraOffers>> for Sensed {
    fn from(snapshot: Snapshot<CameraOffers>) -> Self {
        Self::Available(snapshot.value)
    }
}

impl From<Snapshot<Openings>> for Sensed {
    fn from(_: Snapshot<Openings>) -> Self {
        Self::OpeningsChanged
    }
}

impl From<Event<Threaded>> for Sensed {
    fn from(event: Event<Threaded>) -> Self {
        Sensed::Heard(event)
    }
}

/// Her senses: a part of her, a SAGE `Component`, so its worker, its subscription to the one feed,
/// its timer and the provenance of what it publishes are the engine's, not written here.
pub(super) struct Senses {
    pub(super) cameras: super::sight::Watching,
    pub(super) persona: Uuid,
    pub(super) peer: PeerId,
    pub(super) identity: PersonaIdentity,
    pub(super) region: PerceptionRegion,
    pub(super) admission: Option<mpsc::UnboundedSender<Arc<TranscriptEvent>>>,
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
    /// Each speaker she has heard and whether the one directory said human, at the directory's
    /// revision when asked: asked again only when that set has changed, so a live room's flood is one
    /// lookup per speaker per change, never a process-wide lock per line (THE-WHOLE-MIND law 10).
    pub(super) speakers: std::collections::HashMap<Uuid, (bool, u64)>,
    /// How many of her threads' events she keeps unheard while busy, grown by each overrun it measures.
    pub(super) slack: continuum_sage::component::Slack,
}

impl Component for Senses {
    type Input = Sensed;
    const NAME: &'static str = "senses";
    const QOS: Qos = Qos::Interactive;

    fn wire(&self, wiring: &mut Wiring<'_, Self>) {
        wiring.hear::<Threaded>(THREADED, self.slack.holds());
        wiring.hear::<CameraSignal>(super::CAMERA_CHANGED, self.cameras.slack.holds());
        wiring.watch::<CameraOffers>(super::chooser::AVAILABLE, Key::ONE);
        wiring.watch::<Openings>(OPENED, Key::ONE);
    }

    async fn handle(&mut self, input: Sensed, ctx: &mut Ctx<Self>) {
        let now = EpochMs::now().millis();
        let mut ended = None;
        match input {
            Sensed::Camera(event) => return self.cameras.notice(event, ctx),
            Sensed::Surface(Ok(Some((signal, observation)))) => {
                let Some((room, id)) = self.cameras.ready(signal, observation, now, ctx) else { return };
                super::sight::Stage::Ready.trace(Some(self.identity.id), room, id, None);
                // A publication made ready again keeps where it stood: a kept offer does not call her.
                self.region.camera_pending(room, self.cameras.selected(room).is_some(), now);
            }
            Sensed::Surface(Ok(None)) => return,
            Sensed::Surface(Err(_)) => {
                continuum_base::probe!(class="mind.sight.failed", persona=%self.identity.id, "surface readiness failed");
                return;
            }
            // Settle only this revision. A miss cannot acknowledge a newer image.
            // A late word about a superseded publication is no look served: her region is not told, so it cannot
            // rotate a newer pending camera behind her own time or another room.
            Sensed::Looked { room, id, looked } => {
                let Some(calls) = self.cameras.settle(room, id, looked, ctx) else { return };
                self.region.camera_settled(room, calls, now);
            }
            Sensed::Available(offers) => self.region.camera_offers(offers, now),
            Sensed::OpeningsChanged => {
                let closed = self.cameras.recheck(ctx);
                if closed.is_empty() { return; }
                for room in closed { self.region.camera_pending(room, false, now); }
            }
            Sensed::Heard(event) => {
                if let Some(overrun) = self.slack.heard(event.revision.through) {
                    // lines she never heard are missing from her counts until she reads the room; her window grows by them
                    ctx.resize(THREADED, overrun.holds);
                    continuum_base::probe!(class = "mind.senses.gap", persona = %self.identity.id, missed = overrun.missed, holds = overrun.holds.get() as u64,
                        "her senses fell behind her threads: their window grows by what they missed");
                }
                self.hear(&event.value.0, now)
            }
            Sensed::Joined(rooms) => {
                for (room, name) in rooms {
                    let selected = self.cameras.selected(room);
                    // The chooser sees membership before this component does. A still
                    // may already be ready and no later frame need ever arrive.
                    self.region.join_observed(room, name, selected, now);
                    if let Some(id) = selected {
                        super::sight::Stage::Joined.trace(Some(self.identity.id), room, id, None);
                    }
                }
                crate::cognition::room::feed::attach_rooms(&self.region.activities());
            }
            Sensed::Admit(admission) => self.admission = Some(admission),
            Sensed::ReadStanding(citizen) => ctx.run(async move { citizen.standing().await }, Sensed::StandingRead),
            Sensed::StandingRead(Ok(Ok(standing))) => self.take_standing(standing, now),
            Sensed::StandingRead(Ok(Err(error))) => self.standing_unread(error),
            Sensed::StandingRead(Err(continuum_sage::component::Panicked)) => self.standing_unread("board read panicked"),
            Sensed::Perceived { room, cursor } => self.region.perceived(room, &cursor),
            Sensed::Continuation { continuation, dir, saved } => {
                self.region.set_continuation(continuation);
                let outcome = self.region.save(&dir, now);
                if saved.send(outcome).is_err() {
                    continuum_base::probe!(class = "mind.senses.unanswered", persona = %self.persona, "her continuation was set; the act that asked is gone");
                }
            }
            Sensed::Dial(dial) => self.region.set_dial(dial),
            Sensed::Took(wake) => match wake {
                Wake::Resume => self.resume_pending = false,
                Wake::Continuation { plan } => self.region.take_deadline(plan),
                // A Perceive stops calling when her turn perceives the activity; her own time when
                // the turn begins (`Turned`).
                Wake::Perceive { .. } | Wake::Own => {}
            },
            Sensed::Turned => self.region.turned(),
            Sensed::TurnEnded(end) => {
                self.region.turn_ended(end);
                ended = Some(end);
            }
            Sensed::Due => {}
        }
        self.schedule_due(now, ctx);
        // Her strip first: a part woken by what calls her reads a strip at least as new.
        self.publish_strip(now, ctx);
        self.publish(now, ctx);
        if let Some(end) = ended {
            // Read the decision already made. Asking the region again can consume a wake.
            let next = Wake::route(self.published.wake.as_ref());
            continuum_base::probe!(class = "mind.turn.ended", persona = %self.identity.id, end = ?end, next,
                "how the turn ended and what her senses currently offer");
        }
    }
}

impl Senses {
    fn standing_unread(&self, error: impl std::fmt::Display) {
        continuum_base::probe!(class = "mind.feed.her_cards_unread", persona = %self.identity.id, error = %error,
            "her board did not read at join: her senses learn her cards from what she hears from now");
    }

    /// Her standing board, taken in: her cards seed, and what opened while she was away is perceived
    /// now through the one path a live opening takes, so salience judges it the same way. One fold
    /// per room, never per review: a room's openings arrive as one delta.
    fn take_standing(&mut self, standing: crate::persona::work_board::her_boards::Standing, now: u64) {
        self.region.seed_her_cards(standing.her_cards);
        self.region.link_reviews(standing.review_links);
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

    /// Whether `speaker` is human, from her own memo of the one directory's answer; asked again once
    /// the directory's human set has changed (`room_directory::humans_revision`).
    fn is_human(&mut self, speaker: Uuid) -> bool {
        let revision = crate::cognition::room_directory::humans_revision();
        match self.speakers.get(&speaker) {
            Some(&(human, asked)) if asked == revision => human,
            _ => {
                let human = crate::cognition::room_directory::is_human_peer(speaker);
                self.speakers.insert(speaker, (human, revision));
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
                // Who is human is the one directory's fact, asked of a speaker once per its change.
                let human = self.is_human(line.sender);
                if human {
                    self.region.note_human(line.sender);
                }
                // What two other parties say to each other she overhears: it is in the transcript she reads
                // (admitted below), and it is not a call on her, so it does not end a sleep she chose. A person's
                // line is always hers to hear, whoever it names.
                if human || line.said != Said::ToAnother {
                    self.region.observe_speech(room, line, now);
                }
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
            // Another citizen's trace of her work is in the room for whoever reads it. It is not said to anyone, so
            // it is not news: it never ends her sleep or counts as a line she has not read. She meets it in the
            // room's transcript when something else brings her there.
            Fed::Receipt | Fed::OtherWork(_) | Fed::NotPerception(_) => {}
        }
        if matches!(arrival.fed, Fed::NotPerception(_)) {
            return;
        }
        // a handle to the feed's own event, held until her loop takes it (it drains every turn); a closed admission
        // is a conversation that ended, which nothing here repairs
        if let Some(admission) = &self.admission {
            if admission.send(Arc::clone(event)).is_err() {
                self.admission = None;
            }
        }
    }

    /// Her one timer, her continuation's deadline: armed through the engine, replaced when she
    /// sets a new one, dropped when she clears it.
    fn schedule_due(&mut self, now: u64, ctx: &mut Ctx<Self>) {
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
        self.region.wake_for(now)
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
        let wake = self.calling(now);
        let camera = match &wake {
            Some(Wake::Perceive { activity, .. }) => self.cameras.selected(*activity),
            _ => None,
        };
        let calling = Calling { wake, camera, pending: self.pending() };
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
        &[continuum_sage::mind::Says::her(super::CALLING), continuum_sage::mind::Says::her(super::AWARENESS), continuum_sage::mind::Says::her(super::CAMERAS)];
}
