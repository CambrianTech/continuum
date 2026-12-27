//! The record's one writer: a part on the node's bus that hears every applied saying in order, joins it to what the
//! request on its stream said it carried, and keeps what [`super::judged`] allows. What it did with each saying is
//! said on [`OUTCOME`], so a saying that was not recorded names its reason to whoever reads the bus.

use std::sync::OnceLock;

use continuum_flow::dataflow::{Emitter, Event, OwnerId, TopicName};
use continuum_flow::Qos;
use continuum_sage::component::{node, Bus, Component, Ctx, Running, Slack, Taken, Wiring};
use uuid::Uuid;

use super::{judged, LastAppliedStore, Row, Unrecorded};
use crate::genome::carried::Carrying;
use crate::inference::applied_basis::{Said, APPLIED_SAID};
use crate::orm::OrmStoreError;

/// What the recorder did with each saying, in order.
pub const OUTCOME: TopicName = TopicName("genome.last_applied");

/// What became of one applied saying.
#[derive(Debug, Clone)]
pub enum Outcome {
    /// Kept as the stream's record, at this revision.
    Recorded { stream: Uuid, revision: u64, genes: usize },
    /// Not hers to record ([`Unrecorded`]): her record stands as it was.
    Unrecorded { stream: Uuid, why: Unrecorded },
    /// No base model is served: a gene is an adapter of one base, so there is no row to write.
    NoBase { stream: Uuid },
    /// The row already held a revision at least as new: a second writer exists, and this one wrote nothing.
    Stale { stream: Uuid },
    /// The store refused the write: her record stands as it was.
    Failed { stream: Uuid, error: std::sync::Arc<OrmStoreError> },
    /// Sayings were displaced from the recorder's window before it took them: `missed` applications are unjudged.
    Missed { missed: u64 },
}

/// The serving base model's id now, or `None` when nothing is served.
type Base = fn() -> Option<String>;

pub struct Recorder {
    store: &'static LastAppliedStore,
    carrying: &'static Carrying,
    bus: &'static Bus,
    says: Emitter<Outcome>,
    base: Base,
    slack: Slack,
}

impl Recorder {
    /// A recorder of `bus`'s applied sayings into `store`. Refused when `bus` already has one: it claims the
    /// outcome topic's one emitter.
    pub fn on(bus: &'static Bus, carrying: &'static Carrying, store: &'static LastAppliedStore, base: Base) -> Result<Self, Taken> {
        Ok(Self { store, carrying, bus, says: bus.emitter::<Outcome>(OUTCOME)?, base, slack: Slack::default() })
    }

    async fn record(&self, said: &Said) -> Outcome {
        let stream = said.stream;
        let carried = self.carrying.of(stream);
        let kept = match judged(&said.held, carried.as_deref()) {
            Ok(kept) => kept,
            Err(Unrecorded::Unsaid) if self.carrying.refused(stream) => return Outcome::Unrecorded { stream, why: Unrecorded::Refused },
            Err(why) => return Outcome::Unrecorded { stream, why },
        };
        let Some(base) = (self.base)() else {
            return Outcome::NoBase { stream };
        };
        let count = kept.genes.len();
        match self.store.keep(Row { stream, base: &base }, kept).await {
            Ok(Some(revision)) => Outcome::Recorded { stream, revision, genes: count },
            Ok(None) => Outcome::Stale { stream },
            Err(error) => Outcome::Failed { stream, error: std::sync::Arc::new(error) },
        }
    }
}

/// An applied saying as heard, with its revision.
pub struct Heard(Event<Said>);

impl From<Event<Said>> for Heard {
    fn from(event: Event<Said>) -> Self {
        Heard(event)
    }
}

impl Component for Recorder {
    type Input = Heard;
    const NAME: &'static str = "genome-last-applied";
    const QOS: Qos = Qos::Background;

    fn wire(&self, wiring: &mut Wiring<'_, Self>) {
        wiring.hear_on::<Said>(self.bus, APPLIED_SAID, self.slack.holds());
    }

    async fn handle(&mut self, Heard(event): Heard, ctx: &mut Ctx<Self>) {
        if let Some(overrun) = self.slack.heard(event.revision.through) {
            ctx.resize(APPLIED_SAID, overrun.holds);
            ctx.emit(&mut self.says, Outcome::Missed { missed: overrun.missed });
        }
        let outcome = self.record(&event.value).await;
        ctx.emit(&mut self.says, outcome);
    }
}

static NODE: OnceLock<Running<Recorder>> = OnceLock::new();
/// The node's store: the recorder writes it, `super::node` reads it.
pub(crate) static NODE_STORE: OnceLock<LastAppliedStore> = OnceLock::new();

/// Start the node's recorder over `store`, which becomes the node's (`super::node`). Returns whether this call
/// started it: a second start starts nothing and the first, with its store, keeps running; a bus whose outcome
/// topic is already claimed is refused.
pub fn start_node(store: LastAppliedStore) -> Result<bool, Taken> {
    if NODE.get().is_some() {
        return Ok(false);
    }
    let store = NODE_STORE.get_or_init(|| store);
    let recorder = Recorder::on(node(), Carrying::node(), store, || crate::inference::llama_server::current_serving().active_model)?;
    let mut started = false;
    NODE.get_or_init(|| {
        started = true;
        continuum_sage::component::start(recorder, node(), OwnerId(Uuid::nil()), 0)
    });
    Ok(started)
}
