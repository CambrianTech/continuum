use std::num::NonZeroUsize;
use std::time::Duration;

use continuum_flow::dataflow::{Event, OwnerId};
use tokio::sync::mpsc;

use super::*;
use crate::component::start;

const FAKE: TopicName = TopicName("test/call");

/// A call that says one word, then ends as `ends` says, at once: its quiet stretches are as short as the runtime makes
/// them, and the verb's history the test measures against is seeded, so only SAGE's timers decide a stall.
struct Fake {
    verb: &'static str,
    ends: Ends,
}

#[derive(Clone, Copy)]
enum Ends {
    Lands,
    Fails,
    Panics,
    Never,
}

#[derive(Debug, Clone, PartialEq)]
struct Refused;

impl Call for Fake {
    type Progress = u32;
    type Landed = u32;
    type Error = Refused;
    const TOPIC: TopicName = FAKE;

    fn verb(&self) -> Verb {
        Verb(self.verb.into())
    }

    fn run(self, progress: Progress<Self>) -> impl Future<Output = Result<u32, Refused>> + Send + 'static {
        async move {
            progress.say(1).await;
            match self.ends {
                Ends::Lands => Ok(2),
                Ends::Fails => Err(Refused),
                Ends::Panics => panic!("the call's own fault"), // the test's fault, contained by Hands
                Ends::Never => std::future::pending().await,
            }
        }
    }

    fn panicked(_: &Verb) -> Refused {
        Refused
    }
}

/// What the listener heard, by kind.
#[derive(Debug, Clone, PartialEq)]
enum Heard {
    Started,
    Progress(u32),
    Landed(u32),
    Failed,
    Stalled,
    PastDeadline,
    Joined(Handle),
}

/// Hears every call event on the topic, as any part of her would.
struct Listener(mpsc::UnboundedSender<(Handle, Heard)>);

struct Got(Event<Called<Fake>>);

impl From<Event<Called<Fake>>> for Got {
    fn from(event: Event<Called<Fake>>) -> Self {
        Got(event)
    }
}

impl Component for Listener {
    type Input = Got;
    const NAME: &'static str = "listener";
    const QOS: Qos = Qos::Work;
    fn wire(&self, wiring: &mut Wiring<'_, Self>) {
        wiring.hear::<Called<Fake>>(FAKE, NonZeroUsize::MIN.saturating_add(31));
    }
    async fn handle(&mut self, Got(event): Got, _: &mut Ctx<Self>) {
        let heard = match &event.value.event {
            CallEvent::Queued { .. } => return,
            CallEvent::Started => Heard::Started,
            CallEvent::Progress(word) => Heard::Progress(*word),
            CallEvent::Landed(landed) => Heard::Landed(*landed),
            CallEvent::Failed(Refused) => Heard::Failed,
            CallEvent::Stalled { .. } => Heard::Stalled,
            CallEvent::PastDeadline => Heard::PastDeadline,
            CallEvent::Joined { to } => Heard::Joined(*to),
        };
        assert!(self.0.send((event.value.handle, heard)).is_ok(), "the test reads every event until it ends");
    }
}

/// Every call's events as heard, kept by handle, so waiting on one call never loses another's.
struct Ledger {
    heard: mpsc::UnboundedReceiver<(Handle, Heard)>,
    by_call: HashMap<Handle, Vec<Heard>>,
}

impl Ledger {
    /// `handle`'s events through the first `wanted`.
    async fn until(&mut self, handle: Handle, wanted: Heard) -> Vec<Heard> {
        loop {
            if let Some(seen) = self.by_call.get(&handle) {
                if let Some(at) = seen.iter().position(|event| *event == wanted) {
                    return seen[..=at].to_vec();
                }
            }
            match self.heard.recv().await {
                Some((of, event)) => self.by_call.entry(of).or_default().push(event),
                // the listener stopped: what was heard of this call, which the assertion then reads as short
                None => {
                    return match self.by_call.remove(&handle) {
                        Some(seen) => seen,
                        None => Vec::new(),
                    }
                }
            }
        }
    }
}

// what this catches (MIND-PARTS §8b; Joel: "If it hangs her mind moves on fine", "emit errors or hangs"): a call
// that ends without a word (a panic swallowed, a failure as a silence), a hang that is never said, or a stall decided
// by a constant. Calls of one verb run at once on her hands: one lands with its progress, one fails, one panics
// and is read as its typed failure, and one that never ends is said Stalled once it is quiet past the verb's own
// recent history (nothing configured), then PastDeadline at the deadline she gave, and keeps
// running. Hands answers all of them while the hung one runs.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn every_call_says_its_lifecycle_and_a_hang_is_said_never_a_frozen_hand() {
    let bus = Bus::new();
    let hands = match Hands::<Fake>::new(&bus) {
        Ok(hands) => hands,
        Err(taken) => return assert_eq!(Some(taken), None, "the call topic is unclaimed"),
    };
    let (tx, heard) = mpsc::unbounded_channel();
    let mut heard = Ledger { heard, by_call: HashMap::new() };
    let _listener = start(Listener(tx), &bus, OwnerId(uuid::Uuid::from_u128(2)), 1);
    let hands = start(hands, &bus, OwnerId(uuid::Uuid::from_u128(2)), 1);
    // the verb's recent history: its longest quiet stretch 40 ms; these calls speak and end at once, so they stay within it
    let (verb, longest_quiet) = ("test/verb-lifecycle", Duration::from_millis(40));
    history().quiet(&Verb(verb.into()), longest_quiet);
    let ask = |ends| (Handle::next(), Fake { verb, ends });

    let mut asked = Vec::new();
    for ends in [Ends::Lands, Ends::Fails, Ends::Panics] {
        let (handle, call) = ask(ends);
        assert!(hands.tell(HandsInput::Ask(Asked { handle, call, deadline: None, act: None })).await, "her hands are running");
        asked.push(handle);
    }
    assert_eq!(heard.until(asked[0], Heard::Landed(2)).await, [Heard::Started, Heard::Progress(1), Heard::Landed(2)]);
    assert_eq!(heard.until(asked[1], Heard::Failed).await, [Heard::Started, Heard::Progress(1), Heard::Failed]);
    assert_eq!(heard.until(asked[2], Heard::Failed).await, [Heard::Started, Heard::Progress(1), Heard::Failed], "a panic is its typed failure");
    assert!(history().longest_run(&Verb(verb.into())).is_some(), "each call's run is measured into its verb's history");

    let (hung, call) = ask(Ends::Never);
    assert!(hands.tell(HandsInput::Ask(Asked { handle: hung, call, deadline: Some(Duration::from_millis(200)), act: Some(ActKey([7; 32])) })).await);
    let seen = heard.until(hung, Heard::PastDeadline).await;
    assert_eq!(seen, [Heard::Started, Heard::Progress(1), Heard::Stalled, Heard::PastDeadline], "stalled once, then past her deadline, never ended");

    // the same act asked again while it runs (Delia, 2026-12-04: one intent re-issued every turn) joins it: no second run
    let (again, call) = ask(Ends::Lands);
    assert!(hands.tell(HandsInput::Ask(Asked { handle: again, call, deadline: None, act: Some(ActKey([7; 32])) })).await);
    assert_eq!(heard.until(again, Heard::Joined(hung)).await, [Heard::Joined(hung)], "the pending act's handle, nothing started");

    let (after, call) = ask(Ends::Lands);
    assert!(hands.tell(HandsInput::Ask(Asked { handle: after, call, deadline: None, act: None })).await);
    assert_eq!(heard.until(after, Heard::Landed(2)).await.last(), Some(&Heard::Landed(2)), "her hands answer while a call hangs");
}

// what this catches: a restarted node forgetting how long each verb goes quiet, so no call of a verb it ran yesterday
// could stall today (MIND-PARTS §8d slice 1, Codex on e384056a37), and saved bytes it did not write half-loaded.
#[test]
fn a_history_saved_and_loaded_keeps_each_verb_and_the_node_prior() {
    let saved = History::empty();
    let shell = Verb("code/shell".into());
    saved.quiet(&shell, Duration::from_secs(40));
    saved.quiet(&shell, Duration::from_secs(90));
    saved.ran(&shell, Duration::from_secs(120));
    saved.quiet(&Verb("code/read".into()), Duration::from_millis(30));
    let mut bytes = Vec::new();
    saved.save(&mut bytes);

    let restarted = History::empty();
    assert_eq!(restarted.load(&bytes), Ok(()));
    assert_eq!(restarted.longest_quiet(&shell), Some(Duration::from_secs(90)));
    assert_eq!(restarted.longest_run(&shell), Some(Duration::from_secs(120)));
    assert_eq!(restarted.longest_quiet_on_node(), Some(Duration::from_secs(90)), "the node prior is every verb's quiet");
    assert_eq!(restarted.longest_quiet(&Verb("never/run".into())), None, "a verb it never ran has no history of its own");

    let mut more = bytes.clone();
    more.push(0);
    assert_eq!(restarted.load(&more), Err(Unreadable), "trailing bytes it did not write");
    assert_eq!(restarted.load(&bytes[..bytes.len() - 3]), Err(Unreadable), "a cut file");
    assert_eq!(restarted.longest_quiet(&shell), Some(Duration::from_secs(90)), "a refused load changes nothing");
}

// what this catches: a clean node, where nothing has history, never watching a call for quiet at all.
#[test]
fn a_node_that_ran_nothing_has_no_prior() {
    let empty = History::empty();
    assert_eq!(empty.longest_quiet_on_node(), None);
    let mut bytes = Vec::new();
    empty.save(&mut bytes);
    assert_eq!(History::empty().load(&bytes), Ok(()), "an empty history round-trips");
}
