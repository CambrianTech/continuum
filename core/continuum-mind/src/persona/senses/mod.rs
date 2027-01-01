//! Her senses: the worker that owns her perception region (object model 5.7, step 2a).
//!
//! CBAR, not a locked struct: each resident's [`PerceptionRegion`] is owned by one worker, her
//! Senses, which wakes only on an input: a room event from the one [`feed`](crate::cognition::room::feed), handed on by her
//! [`thread`](crate::cognition::room::thread) once it took the event in, or one of her own
//! acts (`Sensed`). Nothing locks the region and nothing polls it. What she perceives is
//! published as state: her awareness strip, and what calls her now ([`Calling`]), which her
//! deliberation reads when it is free. A wake is never queued or dropped; the newest is the
//! truth (it replaced an `mpsc` that dropped wakes when full, `mind.feed.wake_dropped`).
//!
//! The address book ([`of`]) holds only handles (an input and two readers), never state: her
//! verbs reach her senses through it by persona id.
//!
//! [`PerceptionRegion`]: super::perception_region::PerceptionRegion

mod chooser;
/// A camera change that reached this mind through an opening she chose.
pub const CAMERA_CHANGED: continuum_flow::dataflow::TopicName = continuum_flow::dataflow::TopicName("mind/camera/changed");

mod digest;
mod ears;
mod sight;
pub(crate) use sight::TurnSight;
pub use sight::{CameraChanges, Looked, Missed, CAMERAS};
mod worker;

pub use chooser::{Act, Choice};
pub use worker::Sensed;

use std::collections::HashMap;
use std::sync::{Arc, LazyLock};

use continuum_base::time::EpochMs;
use continuum_flow::dataflow::{OwnerId, Reader, TopicName};
use continuum_live::media::openings::{NotTaken, Openings};
use continuum_live::media::hearing::Hearing;
use continuum_sage::component::{Bus, Key, Need, StateReader, Taken, Teller};
use continuum_sage::mind::{AlreadyRunning, Mind, ReachConflict};
use parking_lot::RwLock;

use uuid::Uuid;

use super::awareness::AwarenessSnapshot;
use super::perception_region::PerceptionRegion;

use crate::cognition::conversation::persona_identity::PersonaIdentity;
use worker::Senses;

/// What calls her now, as her senses publish it on her mind's bus: the loudest wake, if any,
/// and every activity still loud and unread. A state, never a queue: only the newest matters,
/// and her deliberation reads it when it is free.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Calling {
    /// Identity of the ready view in the activity chosen by her attention dial.
    /// A replacement must wake a reader even when room and salience are unchanged.
    pub(crate) camera: Option<Uuid>,
    /// A camera needing its own turn, even while a line elsewhere leads the ordinary wake.
    pub(crate) visit: Option<(Uuid, Uuid)>,
    pub wake: Option<crate::cognition::conversation::Wake>,
    pub pending: std::collections::BTreeSet<Uuid>,
}

/// The topic `Calling` is published on.
pub const CALLING: TopicName = TopicName("mind/calling");

/// Her awareness strip, on her mind's bus: every activity's moment and unread, her continuation, her
/// dial. The one copy her readers and her parts read (her digest watches it).
pub const AWARENESS: TopicName = TopicName("mind/awareness");

/// The ordered delivery ports. A membership watcher retains neither its own chooser nor the bus.
#[derive(Clone)]
struct RoomRoute {
    senses: Teller<Senses>,
    /// Her thread of each room: told her memberships before her senses are.
    thread: Teller<crate::cognition::room::thread::Thread>,
}

impl RoomRoute {
    /// Hand her senses one of her acts; false when they have stopped. Her memberships reach her
    /// thread first, so a room she joins is threaded before her senses hear it.
    async fn tell(&self, act: Sensed) -> bool {
        if let Sensed::Joined(rooms) = &act {
            let rooms: Vec<Uuid> = rooms.iter().map(|(room, _)| *room).collect();
            if !self.thread.tell(crate::cognition::room::thread::Threading::Joined(rooms)).await {
                return false;
            }
        }
        self.senses.tell(act).await
    }
}

/// Where her verbs and readers reach her senses. Cheap to clone.
#[derive(Clone)]
pub struct Handle {
    viewer: Uuid,
    route: RoomRoute,
    /// What she has open of her activities: told her memberships too.
    chooser: Teller<chooser::Chooser>,
    /// Her mind's bus, where her thread of each room is read.
    bus: Arc<Bus>,
    awareness: Reader<AwarenessSnapshot>,
    hearing: StateReader<Hearing>,
    calling: Reader<Calling>,
    /// Where her time goes: her parts' measured numbers, read without holding them.
    profiler: continuum_sage::component::Profiler,
}

impl Handle {
    /// Her awareness strip as of `now_ms`: the newest one her senses published, read without waiting
    /// on them; `None` before her senses have taken anything in.
    pub fn awareness(&self, now_ms: u64) -> Option<AwarenessSnapshot> {
        // Published when something moved; read at the reader's time (never earlier), so a window
        // that closed since is read closed.
        let mut snapshot = (*self.awareness.latest()?.value).clone();
        snapshot.at_ms = snapshot.at_ms.max(now_ms);
        Some(snapshot)
    }

    /// When anything she perceives last moved (the newest timed event across her activities);
    /// `None` before any has.
    pub fn moved_at_ms(&self) -> Option<u64> {
        self.awareness.latest()?.value.lines.iter().filter_map(|line| line.last_activity_ms).max()
    }

    /// Whether she is in `activity`: her strip has a line for each she is in.
    pub fn is_in(&self, activity: Uuid) -> bool {
        self.awareness.latest().is_some_and(|strip| strip.value.lines.iter().any(|line| line.activity == activity))
    }

    /// A reader can follow her open cameras without polling or holding a frame.
    pub fn cameras(&self) -> Reader<CameraChanges> {
        self.bus.reader(CAMERAS, Key::ONE)
    }

    /// What she hears of the voices she has open.
    pub fn hearing(&self) -> Arc<Hearing> {
        self.hearing.now()
    }

    /// What calls her now.
    pub fn calling(&self) -> Reader<Calling> {
        self.calling.clone()
    }

    /// Her thread of `room` as it is now: the revision a turn pins. `None` before she joined it.
    pub fn thread(&self, room: Uuid) -> Option<Arc<continuum_grounding::room_thread::RoomThread>> {
        let reader = self.bus.reader::<continuum_grounding::room_thread::RoomThread>(crate::cognition::room::thread::THREAD, Key::of(room));
        reader.latest().map(|snapshot| snapshot.value)
    }

    /// Start from the priming snapshot. Later inbox refreshes cannot overwrite a newer channel set.
    pub(crate) async fn follow_channels(
        &self, citizen: &Arc<dyn crate::persona::airc_citizen::AircCitizen>,
        epoch: tokio::sync::watch::Receiver<u64>, rooms: &[Uuid],
    ) -> bool {
        let watch = chooser::Membership { citizen: Arc::downgrade(citizen), epoch, route: self.route.clone(), delivery: None };
        self.chooser.tell(chooser::Choosing::Joined(watch, rooms.to_vec())).await
    }

    pub async fn tell(&self, act: Sensed) -> bool {
        self.route.tell(act).await
    }

    /// Her act on what an activity offers, and everything open to her after it. `None` when she has stopped.
    pub async fn choose(&self, choice: Choice) -> Option<Result<Arc<Openings>, NotTaken>> {
        let (answer, chose) = tokio::sync::oneshot::channel();
        if !self.chooser.tell(chooser::Choosing::Chose(choice, answer)).await {
            return None;
        }
        chose.await.ok()
    }
}

/// Why her parts did not start: a topic of hers already has a writer, two of her parts say one topic at
/// different reaches, or another owner of her mind already runs.
#[derive(Debug)]
pub enum Unstarted {
    Taken(Taken),
    Reach(ReachConflict),
    /// Another owner of her mind already runs in this process.
    AlreadyRunning(AlreadyRunning),
    /// She has no persistent home here, so her durable mind state cannot be read.
    NoHome,
}

impl From<Taken> for Unstarted {
    fn from(taken: Taken) -> Self {
        Self::Taken(taken)
    }
}

impl From<AlreadyRunning> for Unstarted {
    fn from(running: AlreadyRunning) -> Self {
        Self::AlreadyRunning(running)
    }
}

impl From<ReachConflict> for Unstarted {
    fn from(conflict: ReachConflict) -> Self {
        Self::Reach(conflict)
    }
}


/// A resident: her identity, her handle, and the owner of her parts on her own mind's bus. Dropping
/// her takes her off the feed and stops every part.
pub struct Resident {
    persona: Uuid,
    handle: Handle,
    parts: Mind,
    /// Her hands, linked so a batch of her calls reaches them; unlinked when she stops.
    _hands: crate::cognition::mind_parts::LinkedHands,
}

impl Resident {
    pub fn handle(&self) -> &Handle {
        &self.handle
    }

    /// Her mind's bus: where her parts hear and say.
    pub fn bus(&self) -> &Bus {
        self.parts.bus()
    }

    /// Her need: the loudest of her parts', read now without waiting on any.
    pub fn need(&self) -> Need {
        self.parts.need()
    }

    /// Where her time goes: every part's measured waits and handle times, slowest-waiting first.
    pub fn profile(&self) -> Vec<(&'static str, continuum_sage::component::Telemetry)> {
        self.parts.profile()
    }

    /// Rest her: every part gives back what it holds and wakes on its next input.
    pub async fn rest(&self) -> bool {
        self.parts.rest().await
    }
}

impl Drop for Resident {
    fn drop(&mut self) {
        RESIDENTS.write().remove(&self.persona);
    }
}

static RESIDENTS: LazyLock<RwLock<HashMap<Uuid, Handle>>> = LazyLock::new(Default::default);

/// Her parts, started once by her host: her perception region read from her durable mind state (her
/// private continuation from her sealed store when no open one was saved), then [`start`].
pub fn boot(
    persona: Uuid,
    agent_name: &str,
    reader: Arc<dyn crate::cognition::conversation::transcript_reader::AircTranscriptReader>,
) -> Result<Resident, Unstarted> {
    let dir = mind_dir(persona).ok_or(Unstarted::NoHome)?;
    // Turn budget 0: the awareness strip's context share is unread until her Wake consumer composes it.
    let mut region = PerceptionRegion::boot(airc_core::PeerId::from_uuid(persona), &dir, 0);
    // Her private continuation is never in mind-state.json; it is sealed in her mind store
    // (PRIVACY-OF-THOUGHT.md sink 10).
    if region.continuation().is_none() {
        if let Some(private) = crate::persona::mind_store::sealed_continuation(persona) {
            region.restore_private_continuation(private);
        }
    }
    start(persona, agent_name, region, Some(reader))
}

/// Start her parts on her own mind's bus: her thread of each room, hearing the one feed and reading
/// a room's history through `reader` (her airc runtime; `None` where she has none here); her senses
/// on `region`, hearing what her thread took in; and her channel digest watching what her senses
/// publish. `agent_name` is how a line addresses her (`PersonaIdentity::mentions`).
pub fn start(
    persona: Uuid,
    agent_name: &str,
    mut region: PerceptionRegion,
    reader: Option<Arc<dyn crate::cognition::conversation::transcript_reader::AircTranscriptReader>>,
) -> Result<Resident, Unstarted> {
    let now = EpochMs::now().millis();
    // A saved continuation calls her with `Resume` first; asking the region once takes it.
    let resume_pending = matches!(region.wake_for(now), Some(crate::cognition::conversation::Wake::Resume));
    let bus = Arc::new(Bus::new());
    let calling = bus.reader::<Calling>(CALLING, Key::ONE);
    let awareness = bus.reader::<AwarenessSnapshot>(AWARENESS, Key::ONE);
    // Her thread starts with the rooms her saved mind state holds, so no line in them can reach the
    // feed before she threads it.
    let activities = region.activities();
    let thread = crate::cognition::room::thread::Thread::new(Arc::clone(&bus), reader, &activities)?;
    let chooser = chooser::Chooser::new((persona, agent_name), &bus, continuum_live::media::channels::node(), &activities)?;
    let senses = Senses {

        persona,
        peer: airc_core::PeerId::from_uuid(persona),
        identity: PersonaIdentity::new(persona, agent_name.to_string()),
        region,
        admission: None,
        cameras: sight::Watching::new(&bus)?,
        calling: bus.publisher::<Calling>(CALLING, Key::ONE)?,
        published: Calling::default(),
        strip: bus.publisher::<AwarenessSnapshot>(AWARENESS, Key::ONE)?,
        strip_published: None,
        due_at: None,
        resume_pending,
        speakers: std::collections::HashMap::new(),
        slack: continuum_sage::component::Slack::default(),
    };
    let mut parts = Mind::new(Arc::clone(&bus), OwnerId(persona), now)?;
    // Her senses first, so they are listening before her thread hands anything on.
    let senses = parts.start(senses)?;
    let thread = parts.start(thread)?;
    // her ears before what opens a voice to them; the state they write is read by her awareness
    let ears = ears::Ears::new(persona, &bus, continuum_live::media::channels::node().voices)?;
    let hearing = ears.hearing();
    parts.start(ears)?;
    parts.start(sight::Sight::new(persona, &bus)?)?;
    let chooser = parts.start(chooser)?;
    // her Detectors: they hear her acts on mind/acted and say her runs of empty acts and of one repeated act
    parts.start(crate::cognition::mind_parts::EmptyAct::new(&bus)?)?;
    parts.start(crate::cognition::mind_parts::Repetition::new(&bus)?)?;
    // her Appraiser of progress: it hears how her calls went on mind/observed and says where she is getting better
    parts.start(crate::cognition::mind_parts::Curiosity::new(&bus)?)?;
    // her Hands: every committed call of hers runs here as a SAGE call with a handle, said on mind/task
    let hands = parts.start(continuum_sage::call::Hands::<crate::cognition::mind_parts::CommandCall>::new(&bus)?)?;
    let hands = crate::cognition::mind_parts::link_hands(persona, hands, Arc::clone(&bus));
    // Settle, in shadow mode: it decides on each act and says its choice; nothing acts on it yet
    parts.start(crate::cognition::mind_parts::SettlePart::new(&bus, &crate::cognition::mind_parts::settle_log(persona))?)?;
    // Her channel digest; absent where no runtime registry exists to page her room from (a test).
    if let Some(registry) = crate::persona::PersonaAircRuntimeRegistry::try_global() {
        parts.start(digest::Digest {
            persona,
            builder: crate::cognition::channel_substrate::global_channel_digest_builder(),
            personas: Arc::new(registry),
            digests: crate::cognition::channel_substrate::global_channel_digest_buffer(),
            built: continuum_sage::component::LastSeen::default(),
        })?;
    }
    let handle = Handle { viewer: persona, route: RoomRoute { senses, thread }, chooser, bus, awareness, hearing, calling, profiler: parts.profiler() };
    RESIDENTS.write().insert(persona, handle.clone());
    continuum_base::probe!(class = "mind.feed.registered", persona = %persona, "her senses are on the one feed");
    Ok(Resident { persona, handle, parts, _hands: hands })
}

/// Every resident's parts' numbers, the longest-waiting part first in each.
pub fn profiles() -> Vec<(Uuid, Vec<(&'static str, continuum_sage::component::Telemetry)>)> {
    RESIDENTS.read().iter().map(|(persona, handle)| (*persona, handle.profiler.read())).collect()
}

/// Her senses on this core; `None` when she is not resident here.
pub fn of(persona: Uuid) -> Option<Handle> {
    RESIDENTS.read().get(&persona).cloned()
}

/// Where her durable mind state lives: her peer dir beside the rest of what is hers.
pub fn mind_dir(persona: Uuid) -> Option<std::path::PathBuf> {
    crate::paths::continuum_home().ok().map(|home| home.join("personas").join(persona.to_string()))
}

/// She took in `room` up to this line: her view of it drains and her cursor advances. Her
/// verbs call this from synchronous code, so it is handed over without waiting; her senses
/// take it in order with everything else.
pub fn mark_perceived(persona: Uuid, room: Uuid, lamport: u64, event_id: Option<Uuid>, _now_ms: u64) {
    let Some(handle) = of(persona) else { return };
    let cursor = super::mind_state::ActivityCursor { chat_lamport: lamport, chat_event_id: event_id, views: Default::default() };
    tokio::spawn(async move {
        if !handle.tell(Sensed::Perceived { room, cursor }).await {
            continuum_base::probe!(class = "mind.senses.stopped", persona = %persona, "her senses stopped before taking in a room she perceived");
        }
    });
}

#[cfg(test)]
mod tests;
