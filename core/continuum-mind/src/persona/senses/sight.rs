//! Camera changes never queue behind room history, tool execution or speech.
//! Her choice is checked on receipt and again by the holder of CameraSignal.
//! No surface is acquired until a view is requested.
use continuum_flow::dataflow::{Emitter, Event, Reader};
use continuum_flow::Qos;
use continuum_live::media::{
    noticing::{CameraSignal, Noticed, NOTICED},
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
            continuum_base::probe!(class="mind.sight.received", persona=%self.viewer, room=%signal.channel_grant().room(), %id, "a camera change reached its current viewer");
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

use continuum_live::media::{NoticedViews, Observation};
use std::sync::Arc;

const READY: TopicName = TopicName("mind/camera/ready");

struct Offer {
    signal: Arc<CameraSignal>,
    observation: Observation,
    id: Uuid,
    since: u64,
}

#[derive(Clone)]
struct Channel {
    grant: ChannelGrant,
    changes: Reader<CameraSignal>,
    ready: Reader<Option<Arc<Offer>>>,
}

impl Channel {
    // Wake and dispatch must agree about which publication comes next.
    fn next<'a>(channels: impl Iterator<Item = &'a Self>, room: Uuid) -> Option<Arc<Offer>> {
        channels
            .filter(|channel| channel.grant.room() == room)
            .filter_map(Self::offer)
            .min_by_key(|o| (o.since, o.id))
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
}

/// Only a receipt survives rendering. The scheduler owns all surface leases.
pub(crate) struct TurnSight {
    mind: super::Handle,
    room: Uuid,
    id: Uuid,
    receipt: continuum_engine::inference::llamacpp_adapter::frames::delivery::Consumption,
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
            continuum_base::probe!(class="mind.sight.binding_failed", %persona, %room, %id, %error, "could not place a camera observation");
            mind.missed_camera(room, id).await;
            return None;
        }
        continuum_base::probe!(class="mind.sight.bound", %persona, %room, %id, event=?speaker.map(|s| s.event), "a view joined her turn");
        Some(Self { mind, room, id, receipt })
    }

    pub(crate) async fn finish(self) {
        let Self { mind, room, id, receipt } = self;
        if receipt.observed() {
            mind.considered_camera(room, id).await;
        } else {
            continuum_base::probe!(class="mind.sight.unconsumed", %room, %id, "the visual walk did not finish");
            mind.missed_camera(room, id).await;
        }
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
                continuum_base::probe!(class="mind.sight.withdrawn", %room, %id, %error, "the selected view retired");
                self.missed_camera(room, id).await;
                None
            }
        }
    }

    pub(crate) async fn missed_camera(&self, room: Uuid, id: Uuid) {
        if !self.tell(super::Sensed::CameraMissed { room, id }).await {
            continuum_base::probe!(class="mind.sight.unclaimed", %room, %id, "her senses stopped before retiring the missed look");
        }
    }

    pub(crate) async fn considered_camera(&self, room: Uuid, id: Uuid) {
        if !self.tell(super::Sensed::Considered { room, id }).await {
            continuum_base::probe!(class="mind.sight.unclaimed", %room, %id, "her senses stopped before settling the look");
        }
    }
}

struct View {
    channel: Channel,
    change: Publisher<CameraSignal>,
    ready: Publisher<Option<Arc<Offer>>>,
}

impl View {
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
        }
    }
}

type Owner = super::worker::Senses;

/// Senses owns one offer per publication. Neither the directory nor its
/// readers pin decoder slots. Readiness follows delivery, even for a notice
/// that outruns the full surface on the separate luminance channel.
pub(super) struct Watching {
    pub(super) slack: Slack,
    views: HashMap<Publication, View>,
    directory: Publisher<CameraChanges>,
}

impl Watching {
    pub(super) fn selected(&self, room: Uuid) -> Option<Uuid> {
        Channel::next(self.views.values().map(|view| &view.channel), room).map(|offer| offer.id)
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
            self.views.insert(key.clone(), View::new(grant));
            self.publish(ctx);
        }
        let Some(view) = self.views.get_mut(key) else {
            return;
        };
        view.change.publish_shared(signal.clone(), ctx.provenance());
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
        ctx: &Ctx<Owner>,
    ) -> Option<(Uuid, Uuid)> {
        let notice = signal.current()?;
        let view = self.views.get_mut(&notice.sample.of)?;
        if !Arc::ptr_eq(&view.channel.changes.while_open()?.value, &signal) {
            return None;
        }
        let id = notice.id;
        let since = view
            .channel
            .offer()
            .map(|o| o.since)
            .unwrap_or_else(|| continuum_base::time::EpochMs::now().millis());
        view.ready.publish(
            Some(Arc::new(Offer {
                signal,
                observation,
                id,
                since,
            })),
            ctx.provenance(),
        );
        Some((view.channel.grant.room(), id))
    }

    pub(super) fn retire(&mut self, room: Uuid, id: Uuid, ctx: &Ctx<Owner>) -> bool {
        let mut pending = false;
        for view in self
            .views
            .values_mut()
            .filter(|v| v.channel.grant.room() == room)
        {
            if let Some(slot) = view.channel.offer() {
                if slot.id == id {
                    view.ready.publish(None, ctx.provenance());
                } else {
                    pending = true;
                }
            }
        }
        pending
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
                    .any(|v| v.channel.grant.room() == *room && v.channel.offer().is_some())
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
