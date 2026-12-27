//! What she has open: the part of her that holds which voices and cameras of her activities she chose to hear and see
//! (`continuum_live::media::openings`), and says it as a state on her bus, `mind/opened`.
//!
//! It wakes when her memberships change, when she opens or closes something, and when an activity offers another channel or
//! one ends. Nothing opens a channel for her: with nothing asked, nothing is open, and nothing is voiced for her sake.

use std::sync::Arc;

use continuum_flow::dataflow::{Publisher, Snapshot};
use continuum_flow::Qos;
use continuum_live::media::channels::Channels;
use continuum_live::media::openings::{NotAMember, Openings, Wanted, Wants, OPENED};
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

impl From<Snapshot<Mark>> for Choosing {
    fn from(_: Snapshot<Mark>) -> Self {
        Self::Offered
    }
}

pub(super) struct Chooser {
    channels: &'static Channels,
    wants: Wants,
    open: Arc<Openings>,
    said: Publisher<Openings>,
}

impl Chooser {
    pub(super) fn new(bus: &Bus, channels: &'static Channels, activities: &[Uuid]) -> Result<Self, Taken> {
        let mut wants = Wants::default();
        wants.members(activities);
        Ok(Self { channels, wants, open: Arc::default(), said: bus.publisher::<Openings>(OPENED, Key::ONE)? })
    }

    fn choose(&mut self, choice: &Choice) -> Result<(), NotAMember> {
        match choice.act {
            Act::Open => self.wants.open(choice.activity, choice.wanted.clone()),
            Act::Close => self.wants.close(choice.activity, &choice.wanted),
        }
    }
}

impl Component for Chooser {
    type Input = Choosing;
    const NAME: &'static str = "chooser";
    const QOS: Qos = Qos::Interactive;

    fn wire(&self, wiring: &mut Wiring<'_, Self>) {
        wiring.watch_reader(self.channels.voices.offered());
        wiring.watch_reader(self.channels.cameras.offered());
    }

    async fn handle(&mut self, input: Choosing, ctx: &mut Ctx<Self>) {
        let mut asked = None;
        match input {
            Choosing::Joined(activities) => self.wants.members(&activities),
            Choosing::Chose(choice, answer) => asked = Some((self.choose(&choice), answer)),
            Choosing::Offered => {}
        }
        let open = self.wants.of(&self.channels.offered());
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

impl MindPart for Chooser {
    const FAMILY: Family = Family::Sense;
    const SAYS: &'static [Says] = &[Says::her(OPENED)];
}
