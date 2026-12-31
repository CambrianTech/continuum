//! Camera changes never queue behind room history, tool execution or speech.
//! Her choice is checked on receipt and again by the holder of CameraSignal.
//! No surface is acquired until a view is requested.
use continuum_flow::dataflow::{Emitter, Event, Reader};
use continuum_flow::Qos;
use continuum_live::media::{
    noticing::{CameraSignal, Change, Noticed, NOTICED},
    openings::{Openings, OPENED},
};
use continuum_sage::component::{node, Bus, Component, Ctx, Key, Slack, Taken, Wiring};
use continuum_sage::mind::{Family, MindPart, Says};
use uuid::Uuid;

pub(super) struct Sight {
    viewer: Uuid,
    opened: Reader<Openings>,
    changes: Emitter<CameraSignal>,
    slack: Slack,
}

impl Sight {
    pub(super) fn new(viewer: Uuid, bus: &Bus) -> Result<Self, Taken> {
        Ok(Self {
            viewer,
            opened: bus.reader(OPENED, Key::ONE),
            changes: bus.emitter(super::CAMERA_CHANGED)?,
            slack: Slack::default(),
        })
    }
}

impl Component for Sight {
    type Input = Event<Noticed>;
    const NAME: &'static str = "sight";
    const QOS: Qos = Qos::Interactive;

    fn wire(&self, wiring: &mut Wiring<'_, Self>) {
        wiring.hear_on::<Noticed>(node(), NOTICED, self.slack.holds());
    }

    async fn handle(&mut self, event: Self::Input, ctx: &mut Ctx<Self>) {
        if let Some(overrun) = self.slack.heard(event.revision.through) {
            ctx.resize(NOTICED, overrun.holds);
        }
        let id = event.value.id;
        if let Some(signal) = CameraSignal::receive(self.viewer, event.value, &self.opened) {
            Stage::Received.trace(Some(self.viewer), signal.channel_grant().room(), id, None);
            ctx.emit(&mut self.changes, signal);
        }
    }
}

impl MindPart for Sight {
    const FAMILY: Family = Family::Sense;
    const SAYS: &'static [Says] = &[Says::her(super::CAMERA_CHANGED)];
}

use continuum_flow::dataflow::{state, Publisher, TopicName};
use continuum_live::media::{openings::ChannelGrant, rings::Publication};
use std::collections::HashMap;

/// Readers change only when a camera enters or leaves her attention. Changes
/// within a channel advance its own revision without copying the directory.
pub const CAMERAS: TopicName = TopicName("mind/camera/views");
const VIEW: TopicName = TopicName("mind/camera/view");

use continuum_live::media::seen::{Landed, Outcome, Seen as View, Stream, Why};
use continuum_live::media::{NoticedViews, Observation};
use std::sync::Arc;

const READY: TopicName = TopicName("mind/camera/ready");

/// Why a look she was offered did not end read.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Missed {
    /// The camera's grant or its surface ended before her glance: the offer is gone.
    Withdrawn,
    /// Her turn had no place for it. The offer stays for a later turn in the room and does not call her again.
    Unplaced,
    /// The walk over it was cut. It calls her once more; cut again, it stays without calling.
    Unfinished,
}

/// How a look at one offer ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Looked {
    Read,
    Missed(Missed),
}

impl Looked {
    /// What her stream's word about a view leaves of its offer. A view that never started and was superseded
    /// settles nothing: the newer one stands in its place.
    fn of(outcome: &Outcome) -> Option<Self> {
        match outcome {
            Outcome::Walked { .. } => Some(Self::Read),
            Outcome::Cut { .. } => Some(Self::Missed(Missed::Unfinished)),
            Outcome::NoGrant => Some(Self::Missed(Missed::Withdrawn)),
            Outcome::Superseded => None,
        }
    }
}

/// Where one offer stands until its camera publishes again: a new publication is a new offer that calls.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Standing {
    Calls,
    /// One walk over it was cut: it still calls, once.
    Retried,
    /// Offered to a turn that comes for another cause; never a wake of its own.
    Kept(Missed),
    /// The picture as it is now, of a scene that did not change: there for a turn that comes for another cause.
    Still,
}

/// What a publication is to her when its surface is ready. A frame of an unchanged scene is a state; a change
/// is an event (Joel, 12-01: "We wake them when we have something").
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Arrival {
    /// Something began or settled.
    Change,
    /// The first full view of an opening she has not seen: new to her.
    FirstView,
    /// A later full frame of the same scene.
    Frame,
}

/// What an opening has shown her so far.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Seen {
    /// No full view yet.
    Nothing,
    /// A change was published whose surface was not ready: the next ready surface is that change, whatever
    /// notice carries it. A later frame replaces the change's own notice before its surface lands, and must
    /// not turn the change into a still picture.
    ChangeOwed,
    /// She has been offered this scene as it is.
    Scene,
}

impl Arrival {
    /// What the view is to her, in the words her stream's holder reads.
    fn why(self) -> Why {
        match self {
            Self::Change => Why::Change,
            Self::FirstView => Why::FirstView,
            Self::Frame => Why::Frame,
        }
    }
}

impl Seen {
    /// A publication was noticed, before its surface is ready.
    fn noticed(self, change: Change) -> Self {
        match (self, change) {
            (Self::Scene | Self::ChangeOwed, Change::Began(_) | Change::Settled) => Self::ChangeOwed,
            (seen, _) => seen,
        }
    }

    /// What the publication whose surface became ready is to her.
    fn arrival(self, change: Change) -> Arrival {
        match (self, change) {
            (_, Change::Began(_) | Change::Settled) | (Self::ChangeOwed, Change::Frame) => Arrival::Change,
            (Self::Nothing, Change::Frame) => Arrival::FirstView,
            (Self::Scene, Change::Frame) => Arrival::Frame,
        }
    }
}

impl Standing {
    fn calls(self) -> bool {
        !matches!(self, Self::Kept(_) | Self::Still)
    }

    /// Where the offer for publication `id` stands once its surface is ready, given the offer that stands for
    /// its camera. `None`: the standing offer stays as it is. A look leases the camera's newest frame, so a
    /// later frame of the same scene has nothing to add to an offer and never makes it call again.
    fn arriving(prior: Option<(Uuid, Self)>, id: Uuid, arrival: Arrival) -> Option<Self> {
        match (prior, arrival) {
            (Some((held, standing)), _) if held == id => Some(standing),
            (_, Arrival::Change | Arrival::FirstView) => Some(Self::Calls),
            (None, Arrival::Frame) => Some(Self::Still),
            (Some(_), Arrival::Frame) => None,
        }
    }

    /// Which comes first among a room's offers: one that calls before any kept one, then the oldest.
    fn order(self, since: u64, id: Uuid) -> (bool, u64, Uuid) {
        (!self.calls(), since, id)
    }

    /// What a word about publication `about` leaves of the offer for publication `held`. A late word about an
    /// older publication changes nothing.
    fn settled(self, held: Uuid, about: Uuid, looked: Looked) -> Option<Self> {
        if held == about { self.after(looked) } else { Some(self) }
    }

    fn after(self, looked: Looked) -> Option<Self> {
        match (looked, self) {
            (Looked::Read | Looked::Missed(Missed::Withdrawn), _) => None,
            (Looked::Missed(Missed::Unplaced), _) => Some(Self::Kept(Missed::Unplaced)),
            (Looked::Missed(Missed::Unfinished), Self::Calls) => Some(Self::Retried),
            (Looked::Missed(Missed::Unfinished), Self::Retried | Self::Kept(_)) => Some(Self::Kept(Missed::Unfinished)),
            (Looked::Missed(Missed::Unfinished), Self::Still) => Some(Self::Still),
        }
    }
}

/// One camera offer's life, one probe class: joined across parts by her id, the room (her stream) and the offer's
/// id (the publication's revision); the request that carried it joins on the same id in `mind.sight.fitted`.
#[derive(Clone, Copy, Debug)]
pub(super) enum Stage {
    Received,
    Ready,
    Joined,
    Bound,
    Settled(Looked),
    /// Her senses had stopped before the look was settled.
    Unclaimed,
}

impl Stage {
    pub(super) fn trace(self, persona: Option<Uuid>, room: Uuid, id: Uuid, why: Option<&(dyn std::fmt::Display + Sync)>) {
        continuum_base::probe!(class = "mind.sight", stage = ?self, looked = self.looked().map(tracing::field::debug), persona = persona.map(tracing::field::display), %room, %id,
            why = why.map(tracing::field::display), "a camera offer moved");
    }

    /// How her look ended, at the stage that settles it.
    fn looked(self) -> Option<Looked> {
        match self {
            Stage::Settled(looked) => Some(looked),
            Stage::Received | Stage::Ready | Stage::Joined | Stage::Bound | Stage::Unclaimed => None,
        }
    }
}

struct Offer {
    signal: Arc<CameraSignal>,
    observation: Observation,
    id: Uuid,
    since: u64,
    standing: Standing,
    why: Why,
}

#[derive(Clone)]
struct Channel {
    grant: ChannelGrant,
    changes: Reader<CameraSignal>,
    ready: Reader<Option<Arc<Offer>>>,
}

impl Channel {
    // Wake and dispatch agree about which publication comes next: an offer that still calls, oldest first, before
    // any kept one. A kept offer is dispatched only when no camera in the room calls.
    fn next<'a>(channels: impl Iterator<Item = &'a Self>, room: Uuid) -> Option<Arc<Offer>> {
        channels
            .filter(|channel| channel.grant.room() == room)
            .filter_map(Self::offer)
            .min_by_key(|o| o.standing.order(o.since, o.id))
    }

    /// The offer that may wake her: never a kept one.
    fn calling<'a>(channels: impl Iterator<Item = &'a Self>, room: Uuid) -> Option<Arc<Offer>> {
        Self::next(channels, room).filter(|offer| offer.standing.calls())
    }

    fn offer(&self) -> Option<Arc<Offer>> {
        let value = self.ready.while_open()?.value.as_ref().clone()?;
        value.signal.current()?;
        Some(value)
    }
}

#[derive(Default)]
pub struct CameraChanges(HashMap<Publication, Channel>);

impl CameraChanges {
    /// A reader ends with its grant. Reopening creates another reader.
    pub fn in_activity(
        &self,
        activity: Uuid,
    ) -> impl Iterator<Item = (&Publication, &Reader<CameraSignal>)> {
        self.0.iter().filter_map(move |(of, channel)| {
            (channel.grant.room() == activity).then_some((of, &channel.changes))
        })
    }

    fn next(&self, room: Uuid) -> Option<Arc<Offer>> {
        Channel::next(self.0.values(), room)
    }

    /// Her newest ready view of each camera she has open in `activity`, as the holder of her stream there reads
    /// it at a settled step: handles only, each camera's one value, nothing queued. A still scene's frame is
    /// among them and says so ([`Why::lands_unasked`]).
    pub fn seen(&self, persona: Uuid, activity: Uuid) -> impl Iterator<Item = View> + '_ {
        self.0.iter().filter(move |(_, channel)| channel.grant.room() == activity).filter_map(move |(of, channel)| {
            let offer = channel.offer()?;
            Some(View {
                stream: Stream { persona, activity },
                of: of.clone(),
                opening: offer.observation.opening(),
                view: offer.id,
                why: offer.why,
                signal: Arc::clone(&offer.signal),
                observation: offer.observation.clone(),
            })
        })
    }
}

/// Only a receipt survives rendering. The scheduler owns all surface leases.
pub(crate) struct TurnSight {
    mind: super::Handle,
    room: Uuid,
    id: Uuid,
    receipt: continuum_frame_block::delivery::Consumption,
}

impl TurnSight {
    pub(crate) async fn bind(
        persona: Uuid,
        room: Uuid,
        burst: &mut crate::cognition::workspace::Burst,
        speaker: Option<crate::cognition::workspace::TurnSource>,
    ) -> Option<Self> {
        if speaker.is_some_and(|source| source.room != room) {
            return None;
        }
        let mind = super::of(persona)?;
        let views = mind.glance(room).await?;
        let (id, receipt) = views.consumption();
        let result = match speaker {
            Some(source) => burst.attach_view(source, views),
            None => burst.attach_notice(views),
        };
        if let Err(error) = result {
            mind.looked(room, id, Looked::Missed(Missed::Unplaced), Some(&error)).await;
            return None;
        }
        Stage::Bound.trace(Some(persona), room, id, None);
        Some(Self { mind, room, id, receipt })
    }

    pub(crate) async fn finish(self) {
        let Self { mind, room, id, receipt } = self;
        let looked = if receipt.observed() { Looked::Read } else { Looked::Missed(Missed::Unfinished) };
        mind.looked(room, id, looked, None).await;
    }
}

impl super::Handle {
    /// Selection borrows the offer. It cannot acknowledge delivery.
    pub(crate) async fn glance(&self, room: Uuid) -> Option<NoticedViews> {
        let offer = self.cameras().while_open()?.value.next(room)?;

        let id = offer.id;
        match offer.signal.glance(offer.observation.clone()) {
            Ok(views) => Some(views),
            Err(error) => {
                self.looked(room, id, Looked::Missed(Missed::Withdrawn), Some(&error)).await;
                None
            }
        }
    }

    /// How a view landed in her stream, from whoever holds it: the offer with that id is settled by its rows,
    /// never by a turn's end.
    pub async fn landed(&self, landed: &Landed) {
        if let Some(looked) = Looked::of(&landed.outcome) {
            self.looked(landed.stream.activity, landed.view, looked, None).await;
        }
    }

    /// How her look at offer `id` ended, told to her senses: the one place an offer is settled.
    async fn looked(&self, room: Uuid, id: Uuid, looked: Looked, why: Option<&(dyn std::fmt::Display + Sync)>) {
        Stage::Settled(looked).trace(None, room, id, why);
        if !self.tell(super::Sensed::Looked { room, id, looked }).await {
            Stage::Unclaimed.trace(None, room, id, None);
        }
    }
}

struct Camera {
    channel: Channel,
    change: Publisher<CameraSignal>,
    ready: Publisher<Option<Arc<Offer>>>,
    seen: Seen,
}

impl Camera {
    fn new(grant: ChannelGrant) -> Self {
        let (change, changes) = state(VIEW);
        let (ready, read) = state(READY);
        Self {
            channel: Channel {
                grant,
                changes,
                ready: read,
            },
            change,
            ready,
            seen: Seen::Nothing,
        }
    }
}

type Owner = super::worker::Senses;

/// Senses owns one offer per publication. Neither the directory nor its
/// readers pin decoder slots. Readiness follows delivery, even for a notice
/// that outruns the full surface on the separate luminance channel.
pub(super) struct Watching {
    pub(super) slack: Slack,
    views: HashMap<Publication, Camera>,
    directory: Publisher<CameraChanges>,
}

impl Watching {
    /// The offer that calls her in `room`, if one does.
    pub(super) fn selected(&self, room: Uuid) -> Option<Uuid> {
        Channel::calling(self.views.values().map(|view| &view.channel), room).map(|offer| offer.id)
    }

    pub(super) fn new(bus: &Bus) -> Result<Self, Taken> {
        Ok(Self {
            slack: Slack::default(),
            views: HashMap::new(),
            directory: bus.publisher(CAMERAS, Key::ONE)?,
        })
    }

    pub(super) fn notice(&mut self, event: Event<CameraSignal>, ctx: &mut Ctx<Owner>) {
        if let Some(overrun) = self.slack.heard(event.revision.through) {
            ctx.resize(super::CAMERA_CHANGED, overrun.holds);
        }
        let signal = event.value;
        let Some(notice) = signal.current() else {
            return;
        };
        let key = &notice.sample.of;
        let grant = signal.channel_grant();
        if !self
            .views
            .get(key)
            .is_some_and(|view| view.channel.grant == grant)
        {
            self.views.insert(key.clone(), Camera::new(grant));
            self.publish(ctx);
        }
        let Some(view) = self.views.get_mut(key) else {
            return;
        };
        view.seen = view.seen.noticed(notice.change);
        // A frame of a scene she has been offered adds nothing to the offer that stands: no waiter, no new
        // publication. While a change is owed, the frame is how that change reaches her.
        if matches!((notice.change, view.seen), (Change::Frame, Seen::Scene)) && view.channel.offer().is_some() {
            return;
        }
        view.change.publish_shared(Arc::clone(&signal), ctx.provenance());
        let mut changes = view.channel.changes.clone();
        // Wait off this component. A newer change or a retired directory
        // entry cancels this waiter without a timer or a poll.
        ctx.run(async move {
            tokio::select! {
                _ = changes.wait_for(|next| next.current().map(|n| n.id) != signal.current().map(|n| n.id)) => None,
                seen = signal.live_view() => seen.map(|observation| (signal.clone(), observation)),
            }
        }, super::Sensed::Surface);
    }

    pub(super) fn ready(
        &mut self,
        signal: Arc<CameraSignal>,
        observation: Observation,
        now: u64,
        ctx: &Ctx<Owner>,
    ) -> Option<(Uuid, Uuid)> {
        let notice = signal.current()?;
        let view = self.views.get_mut(&notice.sample.of)?;
        if !Arc::ptr_eq(&view.channel.changes.while_open()?.value, &signal) {
            return None;
        }
        let id = notice.id;
        let arrival = view.seen.arrival(notice.change);
        view.seen = Seen::Scene;
        // A camera keeps its place in her queue across its own publications.
        let prior = view.channel.offer();
        let standing = Standing::arriving(prior.as_ref().map(|offer| (offer.id, offer.standing)), id, arrival)?;
        // The same publication made ready again is what it was to her the first time.
        let (since, why) = match prior {
            Some(prior) if prior.id == id => (prior.since, prior.why),
            Some(prior) => (prior.since, arrival.why()),
            None => (now, arrival.why()),
        };
        view.ready.publish(Some(Arc::new(Offer { signal, observation, id, since, standing, why })), ctx.provenance());
        Some((view.channel.grant.room(), id))
    }

    /// Her look at offer `id` ended. Only that publication moves. Returns whether a camera in the room still
    /// calls her, or `None` when no offer stands for `id`: a late word about a superseded publication settles
    /// nothing, so her region must not count it as a look served.
    pub(super) fn settle(&mut self, room: Uuid, id: Uuid, looked: Looked, ctx: &Ctx<Owner>) -> Option<bool> {
        let mut calls = false;
        let mut matched = false;
        for view in self.views.values_mut().filter(|v| v.channel.grant.room() == room) {
            let Some(slot) = view.channel.offer() else { continue };
            let next = slot.standing.settled(slot.id, id, looked);
            calls |= next.is_some_and(Standing::calls);
            if slot.id != id {
                continue;
            }
            matched = true;
            view.ready.publish(
                next.map(|standing| {
                    Arc::new(Offer { signal: slot.signal.clone(), observation: slot.observation.clone(), id, since: slot.since, standing, why: slot.why })
                }),
                ctx.provenance(),
            );
        }
        matched.then_some(calls)
    }

    pub(super) fn recheck(&mut self, ctx: &Ctx<Owner>) -> Vec<Uuid> {
        let mut removed = Vec::new();
        self.views.retain(|_, view| {
            let keep = view
                .channel
                .changes
                .while_open()
                .is_some_and(|s| s.value.current().is_some());
            if !keep {
                removed.push(view.channel.grant.room());
            }
            keep
        });
        if !removed.is_empty() {
            self.publish(ctx);
            removed.retain(|room| {
                !self
                    .views
                    .values()
                    .any(|v| v.channel.grant.room() == *room && v.channel.offer().is_some_and(|offer| offer.standing.calls()))
            });
        }
        removed
    }

    fn publish(&mut self, ctx: &Ctx<Owner>) {
        let readers = self
            .views
            .iter()
            .map(|(key, view)| (key.clone(), view.channel.clone()))
            .collect();
        ctx.publish(&mut self.directory, CameraChanges(readers));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const OLD: Uuid = Uuid::from_u128(1);
    const NEW: Uuid = Uuid::from_u128(2);
    const CUT: Looked = Looked::Missed(Missed::Unfinished);

    /// A room's cameras as the rule sees them: each camera's one offer, by where it stands.
    struct Room(Vec<Option<(Standing, u64, Uuid)>>);

    impl Room {
        fn next(&self) -> Option<(Standing, Uuid)> {
            self.0.iter().flatten().min_by_key(|(standing, since, id)| standing.order(*since, *id)).map(|(standing, _, id)| (*standing, *id))
        }
        fn calls(&self) -> Option<Uuid> {
            self.next().filter(|(standing, _)| standing.calls()).map(|(_, id)| id)
        }
        /// A publication of camera `at` became ready, as `Watching::ready` places it.
        fn arrive(&mut self, at: usize, id: Uuid, arrival: Arrival) {
            let prior = self.0[at];
            if let Some(standing) = Standing::arriving(prior.map(|(standing, _, held)| (held, standing)), id, arrival) {
                let since = match prior {
                    Some((_, since, _)) => since,
                    None => 50,
                };
                self.0[at] = Some((standing, since, id));
            }
        }
        /// As `Watching::settle`: `None` when the word is about no standing offer.
        fn looked(&mut self, about: Uuid, looked: Looked) -> Option<bool> {
            let matched = self.0.iter().flatten().any(|(_, _, id)| *id == about);
            for slot in &mut self.0 {
                *slot = slot.and_then(|(standing, since, id)| standing.settled(id, about, looked).map(|next| (next, since, id)));
            }
            matched.then(|| self.calls().is_some())
        }
    }

    // what this catches: an offer settled by anything but its own rows. A view walked into her stream is read; a
    // walk cut short calls once more; a grant that failed withdraws it; a view superseded before it started moves
    // nothing, so the newer publication keeps calling.
    #[test]
    fn an_offer_is_settled_by_how_its_view_landed_and_a_superseded_view_moves_nothing() {
        assert_eq!(Looked::of(&Outcome::Walked { rows: 4..68 }), Some(Looked::Read));
        assert_eq!(Looked::of(&Outcome::Cut { rows: 4..9 }), Some(CUT));
        assert_eq!(Looked::of(&Outcome::NoGrant), Some(Looked::Missed(Missed::Withdrawn)));
        assert_eq!(Looked::of(&Outcome::Superseded), None);
        let mut room = Room(vec![None]);
        room.arrive(0, NEW, Arrival::Change);
        // the older publication was superseded before it started: no word reaches the offer that stands
        assert_eq!(Looked::of(&Outcome::Superseded).and_then(|looked| room.looked(OLD, looked)), None);
        assert_eq!(room.calls(), Some(NEW), "the newer view still calls");
        assert_eq!(Looked::of(&Outcome::Walked { rows: 4..68 }).and_then(|looked| room.looked(NEW, looked)), Some(false), "walked: read, nothing calls");
        assert_eq!((Arrival::Change.why(), Arrival::FirstView.why(), Arrival::Frame.why()), (Why::Change, Why::FirstView, Why::Frame));
    }

    // what this catches: a still scene whose first walk was cut and where nothing else happens. She is called
    // again for the same publication once; cut again, it stays for a turn that comes for another cause and no
    // wake of its own follows, however often it is cut after that (no loop).
    #[test]
    fn an_interrupted_look_at_a_still_scene_calls_once_more_and_then_waits() {
        let mut room = Room(vec![Some((Standing::Calls, 10, OLD))]);
        room.looked(OLD, CUT);
        assert_eq!(room.calls(), Some(OLD), "the first cut walk calls her again");
        room.looked(OLD, CUT);
        assert_eq!(room.calls(), None);
        assert_eq!(room.next(), Some((Standing::Kept(Missed::Unfinished), OLD)), "kept for dispatch, with its reason");
        room.looked(OLD, CUT);
        assert_eq!((room.calls(), room.next().map(|(_, id)| id)), (None, Some(OLD)));
    }

    // what this catches: a look her turn had no place for waking her again with nothing new to see, or being
    // dropped so a later turn in the room is never offered it. A read look and a withdrawn camera both end it.
    #[test]
    fn an_unplaced_look_stays_for_a_later_turn_without_calling() {
        let mut room = Room(vec![Some((Standing::Calls, 10, OLD))]);
        room.looked(OLD, Looked::Missed(Missed::Unplaced));
        assert_eq!((room.calls(), room.next()), (None, Some((Standing::Kept(Missed::Unplaced), OLD))));
        room.looked(OLD, Looked::Read);
        assert_eq!(room.next(), None);
        let mut gone = Room(vec![Some((Standing::Retried, 10, OLD))]);
        gone.looked(OLD, Looked::Missed(Missed::Withdrawn));
        assert_eq!(gone.next(), None);
    }

    // what this catches: a kept retry of an older camera standing in front of a second camera that still
    // calls, for the wake or for dispatch; and a late word about an older publication settling a newer one.
    #[test]
    fn a_calling_camera_comes_before_a_kept_one_and_a_late_word_moves_nothing() {
        let mut room = Room(vec![Some((Standing::Kept(Missed::Unplaced), 10, OLD)), Some((Standing::Calls, 20, NEW))]);
        assert_eq!(room.calls(), Some(NEW));
        assert_eq!(room.next(), Some((Standing::Calls, NEW)), "dispatch agrees with the wake");
        let stale = Uuid::from_u128(9);
        for looked in [Looked::Read, CUT, Looked::Missed(Missed::Withdrawn)] {
            assert_eq!(room.looked(stale, looked), None, "a word about no standing offer is not a look served");
        }
        assert_eq!(room.next(), Some((Standing::Calls, NEW)));
        room.looked(NEW, Looked::Read);
        assert_eq!((room.calls(), room.next().map(|(_, id)| id)), (None, Some(OLD)), "the kept look is offered once nothing calls");
    }

    // what this catches: a still scene waking her at frame rate. On this branch every sampled full frame is a
    // notice with a new id; taken as a new publication it called her again a second after she had read the same
    // picture, for as long as the camera was on, and reset a kept offer so the unplaced loop reopened.
    #[test]
    fn a_still_camera_calls_for_its_first_view_and_for_changes_and_never_for_frames() {
        let mut room = Room(vec![None]);
        room.arrive(0, Uuid::from_u128(100), Arrival::FirstView);
        assert_eq!(room.calls(), Some(Uuid::from_u128(100)), "the first view of an opening is new to her");
        room.looked(Uuid::from_u128(100), Looked::Read);
        let mut woken = 0;
        for frame in 101..201u128 {
            room.arrive(0, Uuid::from_u128(frame), Arrival::Frame);
            woken += usize::from(room.calls().is_some());
        }
        assert_eq!(woken, 0);
        assert_eq!(room.next(), Some((Standing::Still, Uuid::from_u128(101))), "a turn that comes for another cause is still offered the picture");
        // an unplaced look stays kept across frames
        room.looked(Uuid::from_u128(101), Looked::Read);
        room.arrive(0, Uuid::from_u128(300), Arrival::Change);
        room.looked(Uuid::from_u128(300), Looked::Missed(Missed::Unplaced));
        room.arrive(0, Uuid::from_u128(301), Arrival::Frame);
        assert_eq!((room.calls(), room.next()), (None, Some((Standing::Kept(Missed::Unplaced), Uuid::from_u128(300)))));
        // and a change after that calls
        room.arrive(0, Uuid::from_u128(302), Arrival::Change);
        assert_eq!(room.calls(), Some(Uuid::from_u128(302)));
    }

    // what this catches: a change lost to the frame behind it. A change's notice is replaced by the next frame's
    // before its surface is ready (5090, 2026-12-29); dropping that frame, or taking it as a still picture,
    // would mean she is never called for what happened.
    #[test]
    fn a_frame_that_overtakes_a_change_carries_the_change() {
        let began = Change::Began(continuum_live::media::noticing::Extent::Shared);
        let owed = Seen::Scene.noticed(began).noticed(Change::Frame);
        assert_eq!((owed, owed.arrival(Change::Frame)), (Seen::ChangeOwed, Arrival::Change));
        assert_eq!(Seen::Scene.noticed(Change::Frame).arrival(Change::Frame), Arrival::Frame, "a still scene stays still");
        assert_eq!(Seen::Nothing.noticed(Change::Frame).arrival(Change::Frame), Arrival::FirstView);
        assert_eq!(Seen::Scene.arrival(Change::Settled), Arrival::Change);
    }

    // what this catches: a camera that closed and was replaced inheriting the suppression of the publication
    // it replaced. `Watching::ready` gives a new publication `Standing::Calls`; only the same one keeps its standing.
    #[test]
    fn a_new_publication_calls_whatever_the_old_one_stood_at() {
        let kept = Standing::Kept(Missed::Unfinished);
        assert_eq!(kept.settled(OLD, NEW, Looked::Read), Some(kept), "a word about the replacement is not about this one");
        assert!(Standing::Calls.calls() && Standing::Retried.calls() && !kept.calls());
        assert!(Standing::Calls.order(20, NEW) < kept.order(10, OLD));
    }
}
