//! What a request of hers carries as genes, and why it carries them: said where her request is built, keyed by the
//! stream it continues, newest wins.
//!
//! The engine applies what a request hands it and cannot know the reason. The reason decides what a kept record of
//! her genes may learn from an application (`last_applied`): a set the composer routed by her measured perception is
//! her choice; the set her blocks already held, a gene exam's set, or a set standing in for a perception that did not
//! embed is not, and none of those may be recorded as what she last chose, least of all an empty one (the 5090,
//! 2026-12-27: Kimi ran the base alone after her embedder was refused its memory, which was not her retiring a gene).

use std::collections::HashMap;
use std::sync::{Arc, OnceLock};

use continuum_flow::dataflow::TopicName;
use continuum_sage::component::{node, Bus, Key, Source, Taken};
use parking_lot::Mutex;
use uuid::Uuid;

use crate::ai::types::ActiveAdapterRequest;
use crate::ai::RequestId;
use crate::genome::composer::Perception;

/// The node topic, one instance per stream (`Key::of(stream)`).
pub const CARRIED: TopicName = TopicName("genome.carried");

/// Why a request carries the genes it does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Why {
    /// The composer's set for this turn, routed or not by what her mind is on.
    Composed(Perception),
    /// What the blocks her turn continues already hold: nothing was chosen.
    Held,
    /// A gene exam or an eval paged in exactly the genome it measures.
    Exam,
}

/// One request's genes and their reason.
#[derive(Debug, Clone, PartialEq)]
pub struct Carried {
    pub request: RequestId,
    pub why: Why,
    pub genes: Arc<Vec<ActiveAdapterRequest>>,
}

/// Every stream's one writer on one bus: the node's for the process, or a test's own.
pub struct Carrying {
    bus: &'static Bus,
    sources: Mutex<HashMap<Uuid, Source<Carried>>>,
    /// Streams whose saying was refused: at most the streams ever said.
    refused: Mutex<std::collections::HashSet<Uuid>>,
}

impl Carrying {
    /// The node's: what every mind's request says and the record's writer reads.
    pub fn node() -> &'static Carrying {
        static NODE: OnceLock<Carrying> = OnceLock::new();
        NODE.get_or_init(|| Carrying::on(node()))
    }

    /// Sayings on `bus`, with no writer claimed yet.
    pub fn on(bus: &'static Bus) -> Self {
        Self { bus, sources: Mutex::default(), refused: Mutex::default() }
    }

    /// Say what the request about to be sent on `stream` carries. Refused when another writer holds the stream's
    /// topic: these sayings are its one writer, so a second is a defect its caller names.
    pub fn say(&self, stream: Uuid, carried: Carried) -> Result<(), Taken> {
        let mut sources = self.sources.lock();
        if let Some(source) = sources.get_mut(&stream) {
            source.say(carried);
            return Ok(());
        }
        let mut source = Source::on(self.bus, CARRIED, Key::of(stream), "genome.carried")?;
        source.say(carried);
        sources.insert(stream, source);
        Ok(())
    }

    /// Whether a request on `stream` could not be said (another writer held its topic): the record's writer names
    /// it in its outcome, so an application left unrecorded for this reason says so.
    pub fn refused(&self, stream: Uuid) -> bool {
        self.refused.lock().contains(&stream)
    }

    /// [`Self::say`], with a refusal kept for [`Self::refused`]: for a caller with nowhere to return it.
    pub fn say_or_note(&self, stream: Uuid, carried: Carried) {
        if self.say(stream, carried).is_err() {
            self.refused.lock().insert(stream);
        }
    }

    /// What the newest request on `stream` carries, or `None` when none was said here.
    pub fn of(&self, stream: Uuid) -> Option<Arc<Carried>> {
        self.bus.reader::<Carried>(CARRIED, Key::of(stream)).latest().map(|snapshot| snapshot.value)
    }
}
