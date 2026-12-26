//! The node's cameras are watched by one part (`media::noticing`): every entry a luma ring names wakes it, it looks at
//! every camera, and what it notices goes on [`NOTICED`] for whoever is in the call to attend to.

use crate::media::luma_ring::rings;
use crate::media::rings::HearerTaken;
use crate::media::noticing::{Noticed, Watch};
use continuum_flow::dataflow::{Emitter, Snapshot, TopicName};
use continuum_flow::Qos;
use continuum_sage::component::{node, Component, Ctx, Key, Owner, Source, Wiring};
use parking_lot::Mutex;

/// An entry was named, on some camera. Latest wins: a look reads every camera from where it left off.
const NAMED: TopicName = TopicName("live/camera/named");

/// What changed in front of a camera, in order, each once ([`Noticed`]). A subscriber tells it to a mind only when
/// [`Noticed::is_for`] says she is in its call.
pub const NOTICED: TopicName = TopicName("live/camera/noticed");

/// Something was named. It carries nothing: what was is read where it lies.
struct Named;

#[derive(Debug, thiserror::Error)]
pub(super) enum ConnectError {
    #[error("the cameras' entries already have a writer on the node's bus")]
    WriterTaken,
    #[error(transparent)]
    Hearer(#[from] HearerTaken),
}

impl From<ConnectError> for String {
    fn from(error: ConnectError) -> Self {
        error.to_string()
    }
}

/// Say on the node's bus that a luma ring named an entry.
pub(super) fn connect() -> Result<(), ConnectError> {
    let named = Mutex::new(Source::<Named>::on(node(), NAMED, Key::ONE, "live-luma-rings").map_err(|_| ConnectError::WriterTaken)?);
    rings().hear(move || {
        named.lock().say(Named);
    })?;
    Ok(())
}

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

impl From<Snapshot<Named>> for Input {
    fn from(_: Snapshot<Named>) -> Self {
        Self
    }
}

impl Component for Noticing {
    type Input = Input;
    const NAME: &'static str = "live-noticing";
    const QOS: Qos = Qos::Interactive;

    fn wire(&self, wiring: &mut Wiring<'_, Self>) {
        wiring.watch::<Named>(NAMED, Key::ONE);
    }

    async fn handle(&mut self, Input: Input, ctx: &mut Ctx<Self>) {
        for noticed in self.watch.look(rings()) {
            continuum_base::probe!(class = "live.camera.noticed", call = %noticed.sample.of.activity, track = %noticed.sample.of.channel, seq = noticed.sample.seq.0,
                happening = %noticed.happening, change = ?noticed.change, missed = noticed.missed, "a camera's picture changed from its usual, or came to rest");
            ctx.emit(&mut self.noticed, noticed);
        }
    }
}
