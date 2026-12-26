//! The node's cameras are watched by one part (`media::noticing`): every entry a luma ring names wakes it, it looks at
//! every camera, and what it notices goes on [`NOTICED`] for whoever is in the call to attend to.

use crate::media::luma_ring::rings;
use crate::media::rings::Mark;
use crate::media::noticing::{Noticed, Watch};
use continuum_flow::dataflow::{Emitter, Snapshot, TopicName};
use continuum_flow::Qos;
use continuum_sage::component::{Component, Ctx, Owner, Wiring};

/// What changed in front of a camera, in order, each once ([`Noticed`]). A subscriber tells it to a mind only when
/// [`Noticed::is_for`] says she is in its call.
pub const NOTICED: TopicName = TopicName("live/camera/noticed");

pub fn start_on(owner: &mut Owner) {
    match owner.bus().emitter(NOTICED) {
        Ok(noticed) => {
            owner.start(Noticing { watch: Watch::default(), noticed });
        }
        Err(taken) => continuum_base::probe!(class = "live.noticing.conflict", topic = taken.0 .0, "what the cameras notice already has an owner"),
    }
}

struct Noticing {
    watch: Watch,
    noticed: Emitter<Noticed>,
}

struct Input;

/// An entry was named, on some camera. Latest wins: a look reads every camera from where it left off.
impl From<Snapshot<Mark>> for Input {
    fn from(_: Snapshot<Mark>) -> Self {
        Self
    }
}

impl Component for Noticing {
    type Input = Input;
    const NAME: &'static str = "live-noticing";
    const QOS: Qos = Qos::Interactive;

    fn wire(&self, wiring: &mut Wiring<'_, Self>) {
        wiring.watch_reader(rings().any());
    }

    async fn handle(&mut self, Input: Input, ctx: &mut Ctx<Self>) {
        for noticed in self.watch.look(rings()) {
            continuum_base::probe!(class = "live.camera.noticed", call = %noticed.sample.of.activity, track = %noticed.sample.of.channel, seq = noticed.sample.seq.0,
                happening = %noticed.happening, change = ?noticed.change, missed = noticed.missed, "a camera's picture changed from its usual, or came to rest");
            ctx.emit(&mut self.noticed, noticed);
        }
    }
}
