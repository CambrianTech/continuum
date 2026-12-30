//! What she has open: the part of her that holds which voices and cameras of her activities she chose to hear and see
//! (`continuum_live::media::openings`), and says it as a state on her bus, `mind/opened`.
//!
//! It wakes when her memberships change, when she opens or closes something, and when an activity offers another channel or
//! one ends. Live calls start with cameras open. Her choices override the default. Other channels start closed.

use std::sync::Arc;

use continuum_flow::dataflow::{Publisher, Snapshot};
use continuum_flow::Qos;
use continuum_live::media::channels::{Channels, RosterChanged, Speaks};
use continuum_live::media::openings::{NotTaken, Openings, Wanted, Wants, OPENED};
use continuum_live::media::perception_registry;
use continuum_live::media::rings::Mark;
use continuum_sage::component::{Bus, Component, Ctx, Key, Taken, Wiring};
use continuum_sage::mind::{Family, MindPart, Says};
use tokio::sync::oneshot;
use uuid::Uuid;

/// Open it, or close it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Act {
    Open,
    Close,
}

/// Her act on what one activity offers.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Choice {
    pub activity: Uuid,
    pub act: Act,
    pub wanted: Wanted,
}

/// Follow the durable subscription edge even while a turn owns the inbox.
/// The chooser owns the wait. Dropping her cancels it without keeping her citizen alive.
pub(super) struct Membership {
    pub route: super::RoomRoute,
    pub delivery: Option<Vec<(Uuid, String)>>,
    pub citizen: std::sync::Weak<dyn crate::persona::airc_citizen::AircCitizen>,
    pub epoch: tokio::sync::watch::Receiver<u64>,
}

impl Membership {
    async fn next(mut self, mut stopped: oneshot::Receiver<()>) -> Option<(Self, Vec<Uuid>)> {
        tokio::select! {
            _ = &mut stopped => None,
            next = self.follow() => next.map(|rooms| (self, rooms)),
        }
    }

    async fn follow(&mut self) -> Option<Vec<Uuid>> {
        // The chooser has applied this snapshot. Hand it to the thread and
        // senses beside the watch. A newer epoch cancels a blocked delivery
        // before reading its replacement, so revocation never waits on it.
        if let Some(rooms) = self.delivery.take().filter(|rooms| !rooms.is_empty()) {
            tokio::select! {
                biased;
                changed = self.epoch.changed() => changed.ok()?,
                accepted = self.route.tell(super::Sensed::Joined(rooms)) => {
                    if !accepted { return None; }
                    self.epoch.changed().await.ok()?;
                }
            }
        } else {
            self.epoch.changed().await.ok()?;
        }
        loop {
            let citizen = self.citizen.upgrade()?;
            // An unread membership grants nothing: her media grants are withdrawn until it reads again.
            let rooms = match citizen.subscribed_activities().await {
                Ok(rooms) => rooms,
                Err(why) => {
                    continuum_base::probe!(class="mind.channels.membership_unread", persona=%citizen.peer_id(), %why,
                        "subscription read failed, withdrawing media grants");
                    Vec::new()
                }
            };
            if matches!(self.epoch.has_changed(), Ok(true)) {
                self.epoch.borrow_and_update();
                continue;
            }
            let activities = rooms.iter().map(|(id, _)| *id).collect();
            self.delivery = Some(rooms);
            return Some(activities);
        }
    }
}

pub(super) enum Choosing {
    /// The activities she is in, all of them.
    Joined(Membership, Vec<Uuid>),
    Ended(Result<(), continuum_sage::component::Panicked>),
    Chose(Choice, oneshot::Sender<Result<Arc<Openings>, NotTaken>>),
    /// An activity offers another channel, or one ended.
    Offered,
}

impl From<Snapshot<RosterChanged>> for Choosing {
    fn from(_: Snapshot<RosterChanged>) -> Self {
        Self::Offered
    }
}

impl From<Snapshot<Mark>> for Choosing {
    fn from(_: Snapshot<Mark>) -> Self {
        Self::Offered
    }
}

use continuum_live::media::openings::CameraOffers;
pub(super) const AVAILABLE: continuum_flow::dataflow::TopicName = continuum_flow::dataflow::TopicName("mind/camera/available");

pub(super) struct Chooser {
    offers: Arc<CameraOffers>,
    available: Publisher<CameraOffers>,
    persona: Uuid,
    channels: Channels,
    wants: Wants,
    watching: Option<oneshot::Sender<()>>,
    open: Arc<Openings>,
    said: Publisher<Openings>,
    /// She can be heard while she is here.
    _speaks: Speaks,
}

impl Chooser {
    /// `name` is what her voice goes by.
    pub(super) fn new((persona, name): (Uuid, &str), bus: &Bus, channels: Channels, activities: &[Uuid]) -> Result<Self, Taken> {
        let mut wants = Wants::of_mind(name.into());
        wants.members(activities);
        let said = bus.publisher::<Openings>(OPENED, Key::ONE)?;
        perception_registry().handle(persona).opens_by(bus.reader(OPENED, Key::ONE));
        Ok(Self { watching: None, offers: Arc::default(), available: bus.publisher(AVAILABLE, Key::ONE)?, persona, channels, wants, open: Arc::default(), said, _speaks: channels.speakers.here(persona, name.into()) })
    }

    fn choose(&mut self, choice: Choice) -> Result<(), NotTaken> {
        match choice.act {
            Act::Open => self.wants.open(choice.activity, choice.wanted),
            Act::Close => self.wants.close(choice.activity, &choice.wanted),
        }
    }
}

impl Component for Chooser {
    type Input = Choosing;
    const NAME: &'static str = "chooser";
    const QOS: Qos = Qos::Interactive;

    fn wire(&self, wiring: &mut Wiring<'_, Self>) {
        wiring.watch_reader(self.channels.asked.roster());
        wiring.watch_reader(self.channels.voices.offered());
        wiring.watch_reader(self.channels.cameras.offered());
    }

    async fn handle(&mut self, input: Choosing, ctx: &mut Ctx<Self>) {
        let mut asked = None;
        let asks = !matches!(input, Choosing::Offered);
        match input {
            Choosing::Joined(membership, activities) => {
                let (stop, stopped) = oneshot::channel();
                self.watching = Some(stop);
                let superseded = matches!(membership.epoch.has_changed(), Ok(true));
                continuum_base::probe!(class="mind.channels.joined", persona=%self.persona, activities=activities.len() as u64, superseded,
                    "her memberships reached her chooser");
                if !superseded {
                    self.wants.members(&activities);
                }
                ctx.run(membership.next(stopped), |result| match result {
                    Ok(Some((watch, rooms))) => Choosing::Joined(watch, rooms),
                    Ok(None) => Choosing::Ended(Ok(())),
                    Err(error) => Choosing::Ended(Err(error)),
                });
            }
            Choosing::Ended(Ok(())) => return,
            Choosing::Ended(Err(_)) => {
                self.wants.members(&[]);
                continuum_base::probe!(class="mind.channels.membership_failed", persona=%self.persona, "membership watcher panicked");
            }
            Choosing::Chose(choice, answer) => asked = Some((self.choose(choice), answer)),
            Choosing::Offered => {}
        }
        if asks {
            self.channels.asked.says(self.persona, &self.wants); // a voice is made only while it is asked for
        }
        let open = self.channels.opened(self.persona, &mut self.wants);
        let offers = self.wants.take_offers();
        if offers != *self.offers {
            self.offers = Arc::new(offers);
            self.available.publish_shared(Arc::clone(&self.offers), ctx.provenance());
        }
        if open != *self.open {
            self.open = Arc::new(open);
            self.said.publish_shared(Arc::clone(&self.open), ctx.provenance());
        }
        if let Some((chose, answer)) = asked {
            // published first: who acts on the answer finds it on her bus. She may have stopped waiting for it.
            drop(answer.send(chose.map(|()| Arc::clone(&self.open))));
        }
    }
}

impl Drop for Chooser {
    /// She stopped: nothing is made for her.
    fn drop(&mut self) {
        self.channels.asked.stopped(self.persona);
    }
}

impl MindPart for Chooser {
    const FAMILY: Family = Family::Sense;
    const SAYS: &'static [Says] = &[Says::her(OPENED), Says::her(AVAILABLE)];
}
