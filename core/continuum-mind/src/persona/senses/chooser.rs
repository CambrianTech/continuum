//! What she has open: the part of her that holds which voices and cameras of her activities she chose to hear and see
//! (`continuum_live::media::openings`), and says it as a state on her bus, `mind/opened`.
//!
//! It wakes when her memberships change, when she opens or closes something, and when an activity offers another channel or
//! one ends. Live calls start with cameras open. Her choices override the default. Other channels start closed.

use std::sync::Arc;

use continuum_flow::dataflow::{Publisher, Snapshot};
use continuum_flow::Qos;
use continuum_live::media::channels::{Channels, RosterChanged};
use continuum_live::media::openings::{NotAMember, Openings, Wanted, Wants, OPENED};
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

pub(super) enum Choosing {
    /// The activities she is in, all of them.
    Joined(Vec<Uuid>),
    Chose(Choice, oneshot::Sender<Result<Arc<Openings>, NotAMember>>),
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
    open: Arc<Openings>,
    said: Publisher<Openings>,
}

impl Chooser {
    pub(super) fn new(persona: Uuid, bus: &Bus, channels: Channels, activities: &[Uuid]) -> Result<Self, Taken> {
        let mut wants = Wants::default();
        wants.members(activities);
        let said = bus.publisher::<Openings>(OPENED, Key::ONE)?;
        perception_registry().handle(persona).opens_by(bus.reader(OPENED, Key::ONE));
        Ok(Self { offers: Arc::default(), available: bus.publisher(AVAILABLE, Key::ONE)?, persona, channels, wants, open: Arc::default(), said })
    }

    fn choose(&mut self, choice: Choice) -> Result<(), NotAMember> {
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
            Choosing::Joined(activities) => self.wants.members(&activities),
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
