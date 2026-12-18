//! Hands, an Actor (MIND-PARTS.md §8b): every committed call of hers runs as a SAGE call on her hands, never inline in
//! her act and never in a bare spawn. Each call has a handle and says its lifecycle on `mind/task` (started, landed,
//! failed, stalled), so a slow or hung call is a fact her parts hear, and the same act asked again while it runs joins
//! the running call instead of running twice (Joel, 2026-12-04: "it needs to be sage event and handle driven all her
//! tools so they can't loop").
//!
//! Her Resident starts her hands with her other parts and registers the link here, by her id, the way SAGE registers
//! her bus (`continuum_sage::mind::bus_of`); dropping the link with her Resident unregisters it. A batch of her calls
//! asks her hands and hears each call's end on her bus by its handle.

use std::collections::HashMap;
use std::num::NonZeroUsize;
use std::sync::{Arc, OnceLock};

use continuum_client::Connection;
use continuum_flow::dataflow::{Event, OwnerId, TopicName};
use continuum_flow::Qos;
use continuum_sage::call::{ActKey, Asked, Call, CallEvent, Called, Handle, Hands, HandsInput, Progress, Verb};
use continuum_sage::component::{start, Bus, Component, Ctx, Teller, Wiring};
use dashmap::DashMap;
use parking_lot::Mutex;
use tokio::sync::mpsc;
use uuid::Uuid;

use crate::ai::types::ToolCall;
use crate::cognition::tool_executor::dispatch::{dispatch, Dispatched, Refused};

/// Every call of hers, said by her hands: each one's handle, verb and lifecycle.
pub const MIND_TASK: TopicName = TopicName("mind/task");

/// What a call hands back, moved once to the batch that asked for it: her parts hear the event, the batch takes the
/// payload, and nothing is copied.
pub struct Parcel<T>(Mutex<Option<T>>);

impl<T> Parcel<T> {
    fn of(value: T) -> Self {
        Self(Mutex::new(Some(value)))
    }

    /// The payload; `None` once taken.
    fn take(&self) -> Option<T> {
        self.0.lock().take()
    }
}

/// One committed call of hers: the command it names, through her connection scoped to the room it acts in.
pub struct CommandCall {
    conn: Connection<crate::runtime::InProcessTransport>,
    call: ToolCall,
    persona_name: String,
}

impl Call for CommandCall {
    type Progress = ();
    type Landed = Parcel<Dispatched>;
    type Error = Parcel<Refused>;
    const TOPIC: TopicName = MIND_TASK;

    fn verb(&self) -> Verb {
        Verb(crate::ai::tool_dialect::resolve_wire_name(&self.call.name).into())
    }

    fn run(self, _progress: Progress<Self>) -> impl std::future::Future<Output = Result<Parcel<Dispatched>, Parcel<Refused>>> + Send + 'static {
        async move { dispatch(&self.conn, &self.call, &self.persona_name).await.map(Parcel::of).map_err(Parcel::of) }
    }

    fn panicked(verb: &Verb) -> Parcel<Refused> {
        Parcel::of(Refused::Panicked { verb: verb.0.to_string() })
    }
}

/// Her hands as a batch reaches them: where to ask, and the bus their calls are said on.
#[derive(Clone)]
pub struct HandsLink {
    teller: Teller<Hands<CommandCall>>,
    bus: Arc<Bus>,
    owner: OwnerId,
}

/// Each resident's hands on this node, by her id.
fn linked() -> &'static DashMap<Uuid, HandsLink> {
    static LINKED: OnceLock<DashMap<Uuid, HandsLink>> = OnceLock::new();
    LINKED.get_or_init(DashMap::new)
}

/// Her hands, while her Resident runs; dropping it unregisters them.
pub struct Linked(Uuid);

impl Drop for Linked {
    fn drop(&mut self) {
        linked().remove(&self.0);
    }
}

/// Register `persona`'s hands, started on her `bus` by her Resident.
pub fn link(persona: Uuid, teller: Teller<Hands<CommandCall>>, bus: Arc<Bus>) -> Linked {
    linked().insert(persona, HandsLink { teller, bus, owner: OwnerId(persona) });
    Linked(persona)
}

/// `persona`'s hands; `None` for a mind no Resident runs here (a harness, an eval), whose calls are awaited directly.
pub fn of(persona: Uuid) -> Option<HandsLink> {
    linked().get(&persona).map(|link| link.clone())
}

/// One of her calls ended, or joined another: what the batch hears of its own handles.
enum Ended {
    Ran(Arc<Called<CommandCall>>),
    Joined { to: Handle },
}

/// Hears her calls on her bus and hands the batch its own: the batch's ears, alive while it waits.
struct Ears(mpsc::UnboundedSender<(Handle, Ended)>);

struct HeardCall(Event<Called<CommandCall>>);

impl From<Event<Called<CommandCall>>> for HeardCall {
    fn from(event: Event<Called<CommandCall>>) -> Self {
        Self(event)
    }
}

impl Component for Ears {
    type Input = HeardCall;
    const NAME: &'static str = "hands-ears";
    const QOS: Qos = Qos::Work;

    fn wire(&self, wiring: &mut Wiring<'_, Self>) {
        // a batch's calls end in any order; the window holds every call's events until it reads them
        wiring.hear::<Called<CommandCall>>(MIND_TASK, NonZeroUsize::MIN.saturating_add(63));
    }

    async fn handle(&mut self, HeardCall(event): HeardCall, _: &mut Ctx<Self>) {
        let handle = event.value.handle;
        let ended = match &event.value.event {
            CallEvent::Landed(_) | CallEvent::Failed(_) => Ended::Ran(Arc::clone(&event.value)),
            CallEvent::Joined { to } => Ended::Joined { to: *to },
            CallEvent::Queued { .. } | CallEvent::Started | CallEvent::Progress(()) | CallEvent::Stalled { .. } | CallEvent::PastDeadline => return,
        };
        // the batch stopped listening: it has what it asked for, and later events are its parts' to hear
        let _gone = self.0.send((handle, ended)).is_err();
    }
}

/// Her hands stopped while a call of hers was outstanding: nothing more of it will be said.
#[derive(Debug)]
pub struct HandsStopped;

impl HandsLink {
    /// Ask her hands for every call in `calls` (each with its act's key) and wait for each one's end, heard on her bus
    /// by its handle. A call that joined a running one ends with it. Ends are returned in the order asked.
    pub(crate) async fn run_all(&self, conn: &Connection<crate::runtime::InProcessTransport>, persona_name: &str, calls: Vec<(ToolCall, ActKey)>) -> Result<Vec<Result<Dispatched, Refused>>, HandsStopped> {
        let (tx, mut heard) = mpsc::unbounded_channel();
        // her ears start before she asks, so no end is said before they hear
        let _ears = start(Ears(tx), &self.bus, self.owner, 1);
        // each asked call and what it waits on: itself, until it joined a running one
        let mut asked: Vec<(Handle, Waits)> = Vec::with_capacity(calls.len());
        for (call, act) in calls {
            let handle = Handle::next();
            let verb = Verb(crate::ai::tool_dialect::resolve_wire_name(&call.name).into());
            let call = CommandCall { conn: conn.clone(), call, persona_name: persona_name.to_owned() };
            if !self.teller.tell(HandsInput::Ask(Asked { handle, call, deadline: None, act: Some(act) })).await {
                return Err(HandsStopped);
            }
            asked.push((handle, Waits::Own(verb)));
        }
        let mut ran: HashMap<Handle, Arc<Called<CommandCall>>> = HashMap::new();
        while asked.iter().any(|(handle, waits)| !waits.answered(*handle, &ran)) {
            let Some((handle, ended)) = heard.recv().await else { return Err(HandsStopped) };
            match ended {
                Ended::Ran(called) => {
                    ran.insert(handle, called);
                }
                Ended::Joined { to } => {
                    if let Some((_, waits)) = asked.iter_mut().find(|(asked, _)| *asked == handle) {
                        *waits = Waits::Joined { to };
                    }
                }
            }
        }
        Ok(asked.iter().map(|(handle, waits)| waits.end(*handle, &ran)).collect())
    }
}

/// What one asked call waits on.
enum Waits {
    /// Its own run, of this verb.
    Own(Verb),
    /// The running call it joined: that call's result goes to the act that started it.
    Joined { to: Handle },
}

impl Waits {
    /// Whether this ask has its answer.
    fn answered(&self, handle: Handle, ran: &HashMap<Handle, Arc<Called<CommandCall>>>) -> bool {
        match self {
            Self::Own(_) => ran.contains_key(&handle),
            Self::Joined { .. } => true,
        }
    }

    /// This ask's end: its own run's payload, moved out; a joined ask is told which call holds the act.
    fn end(&self, handle: Handle, ran: &HashMap<Handle, Arc<Called<CommandCall>>>) -> Result<Dispatched, Refused> {
        let verb = match self {
            Self::Joined { to } => return Err(Refused::Joined { to: to.0 }),
            Self::Own(verb) => verb.0.to_string(),
        };
        let taken = match ran.get(&handle).map(|called| &called.event) {
            Some(CallEvent::Landed(parcel)) => parcel.take().map(Ok),
            Some(CallEvent::Failed(parcel)) => parcel.take().map(Err),
            Some(_) | None => None,
        };
        match taken {
            Some(end) => end,
            // the payload moves once, to the one ask that ran it: no other ask of this handle exists
            None => Err(Refused::Taken { verb }),
        }
    }
}
