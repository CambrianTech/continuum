//! Her senses as a worker: what reaches her, what wakes her, and that a wake she took stops
//! calling. Driven through the worker's own input, so no test shares the core's one feed, except
//! the one proving her thread stands before her senses, which hears it in a room no other test uses.

use std::sync::Arc;

use airc_core::{PeerId, TranscriptEvent};
use continuum_airc_protocol::ConversationEvent;
use continuum_flow::dataflow::{Event, InputRevision, Reader, TopicName};

use tokio::sync::oneshot;
use uuid::Uuid;

use crate::cognition::room::feed::{classify, Arrival, Fed};
use crate::cognition::room::thread::Threaded;
use super::worker::Sensed;
use crate::cognition::attention::{AttentionDial, Continuation};
use crate::cognition::conversation::salience::{BoardChange, Expectation, ObservedVerdict, SalienceLevel, SalienceReason};
use super::Calling;
use crate::cognition::conversation::Wake;
use crate::persona::perception_region::PerceptionRegion;

const ROOM_A: Uuid = Uuid::from_u128(0xa);
const ROOM_B: Uuid = Uuid::from_u128(0xb);
const KIMI: Uuid = Uuid::from_u128(0x1);
const PEER: Uuid = Uuid::from_u128(0x2);
const HUMAN: Uuid = Uuid::from_u128(0x3);
const CARD: Uuid = Uuid::from_u128(0x9);

fn speech(room: Uuid, from: Uuid, text: &str) -> TranscriptEvent {
    TranscriptEvent {
        event_id: airc_core::EventId::new(),
        room_id: airc_core::RoomId::from_uuid(room),
        peer_id: PeerId::from_uuid(from),
        client_id: airc_core::ClientId::new(),
        kind: airc_core::TranscriptKind::Message,
        occurred_at_ms: 5_000,
        lamport: 7,
        target: airc_core::MentionTarget::All,
        headers: Default::default(),
        body: Some(airc_core::Body::text(text)),
        attachment: None,
        receipt: None,
        metadata: serde_json::Value::Null,
    }
}

fn media() -> airc_blobs::MediaRef {
    airc_blobs::MediaRef { hash: airc_blobs::ContentHash::from_hex(&"b".repeat(64)).expect("64 hex digits"), size_bytes: 12, mime: None } // JUSTIFIED: a fixed 64-hex-digit hash always parses
}

fn reviewed(room: Uuid, reviewer: Uuid) -> TranscriptEvent {
    let review = airc_work::WorkSubmissionReview {
        review_id: airc_work::WorkReviewId::new(),
        card_id: airc_work::WorkCardId::from_uuid(CARD),
        submission_id: airc_work::SubmissionId::new(),
        artifact: media(),
        review_card_id: airc_work::WorkCardId::new(),
        review_claim_id: airc_work::ClaimId::new(),
        reviewer: PeerId::from_uuid(reviewer),
        outcome: airc_work::WorkReviewOutcome::Passed,
        evidence: media(),
        evidence_text: None,
        reviewed_at_ms: 6_000,
    };
    let (headers, body) = airc_work::encode_work_event(&airc_work::WorkEvent::WorkSubmissionReviewed(review)).expect("a review encodes"); // JUSTIFIED: a well-formed review always encodes; a failure is the fixture's own bug
    let mut event = speech(room, reviewer, "");
    event.kind = airc_core::TranscriptKind::System;
    event.headers = headers;
    event.body = Some(body);
    event
}

/// A room event as her thread hands it to her senses: classified once by the feed.
fn heard(event: TranscriptEvent, through: u64) -> Sensed {
    let event: ConversationEvent = match continuum_airc_protocol::classify_inbound(Arc::new(event)) {
        continuum_airc_protocol::InboundEvent::Conversation(conversation) => conversation,
        other => panic!("a room line is conversation: {other:?}"),
    };
    let fed = classify(event.event());
    Sensed::Heard(Event { value: Arc::new(Threaded(Arc::new(Arrival { event, fed }))), revision: InputRevision { topic: TopicName("mind/threaded"), through } })
}

struct Kimi {
    resident: super::Resident,
    calling: Reader<Calling>,
    /// Her mind's home, where her acts save.
    home: std::path::PathBuf,
}

impl Kimi {
    fn start(me: Uuid) -> Self {
        let dir = tempfile::tempdir().expect("a temp dir"); // JUSTIFIED: a test without a temp dir has nothing to run on
        let mut region = PerceptionRegion::boot(PeerId::from_uuid(me), dir.path(), 1_000);
        let home = dir.path().to_path_buf();
        std::mem::forget(dir);
        region.note_human(HUMAN);
        region.seed_her_cards(vec![CARD]);
        region.join(ROOM_A, "career-wrangler");
        region.set_dial(AttentionDial::default());
        // She has had her first turn: these tests read what calls her past her own time.
        region.turned();
        let resident = super::start(me, "Kimi", region, None).expect("a fresh mind's calling topic is unclaimed"); // JUSTIFIED: her bus is new here, so nothing has claimed it
        let calling = resident.handle().calling();
        Self { resident, calling, home }
    }

    async fn tell(&self, act: Sensed) {
        assert!(self.resident.handle().tell(act).await, "her senses are running");
    }

    /// Everything told before this has been handled: her act's answer comes back in order.
    async fn settled(&self) {
        let (saved, answer) = oneshot::channel();
        self.tell(Sensed::Continuation { continuation: None, dir: self.home.clone(), saved }).await;
        assert!(answer.await.is_ok(), "her senses answer her act");
    }

    async fn next_wake(&mut self) -> Option<Wake> {
        self.calling.changed().await.map(|snapshot| snapshot.value.wake.clone()).ok().flatten()
    }

    /// What calls her as her senses last published it.
    fn calling_now(&self) -> Option<Wake> {
        self.calling.latest().and_then(|snapshot| snapshot.value.wake.clone())
    }

    fn unread(&self, room: Uuid) -> Option<u32> {
        self.resident.handle().awareness(0)?.lines.iter().find(|line| line.activity == room).map(|line| line.unread)
    }
}

// what this catches: a mind who chose to sleep, woken every few seconds by other citizens' act receipts and
// passing again in the same words (the M5, 2026-12-31 15:04-16:04Z: 49 of 134 engine turns, three streams each at
// one length). A receipt is a trace for whoever reads the room, known by its header: it is not news that ends her
// rest, and not a line she has not read. A line said to the room still reaches her.
#[tokio::test]
async fn another_citizens_act_receipt_does_not_end_her_sleep() {
    // her own id: minds are one per id in a process, and other tests here run beside this one
    let kimi = Kimi::start(Uuid::from_u128(0x51));
    kimi.tell(Sensed::TurnEnded(crate::persona::perception_region::TurnEnd::Slept)).await;
    kimi.settled().await;
    assert_eq!(kimi.calling_now(), None, "she slept: nothing calls her");

    let mut receipt = speech(ROOM_A, PEER, "⚙ code/read src/lib.rs ✓");
    continuum_airc_protocol::LineKind::Receipt.declare(&mut receipt);
    let told = heard(receipt, 1);
    assert!(matches!(&told, Sensed::Heard(event) if event.value.0.fed == Fed::Receipt), "a receipt by its header, never its glyph");
    kimi.tell(told).await;
    kimi.settled().await;
    assert_eq!(kimi.calling_now(), None, "a peer's trace of work is not news to her");
    assert_eq!(kimi.unread(ROOM_A), Some(0), "and not a line she has not read");

    kimi.tell(heard(speech(ROOM_A, PEER, "the parser is done"), 2)).await;
    kimi.settled().await;
    assert!(kimi.calling_now().is_some(), "a line said to the room reaches her");
}

// what this catches: a line two other parties address to each other ending her sleep (the M5 on bbd2633ad7,
// 2026-12-31: 51 of 63 wakes with nothing said to her followed such a line; every addressed line two agents exchanged
// in the main room woke four residents). She overhears it: it is not news. The same sender naming her, addressing
// her, or speaking to the room still reaches her, and so does a person whoever they address.
#[tokio::test]
async fn what_two_others_say_to_each_other_does_not_end_her_sleep() {
    let me = Uuid::from_u128(0x52); // her own id: minds are one per id in a process
    let to = |peer: Uuid, mut line: TranscriptEvent| {
        line.target = airc_core::MentionTarget::Peer(PeerId::from_uuid(peer));
        line
    };
    let kimi = Kimi::start(me);
    let asleep = || Sensed::TurnEnded(crate::persona::perception_region::TurnEnd::Slept);
    kimi.tell(asleep()).await;
    kimi.settled().await;

    kimi.tell(heard(to(CARD, speech(ROOM_A, PEER, "your head is reviewed")), 1)).await;
    kimi.settled().await;
    assert_eq!(kimi.calling_now(), None, "said to another party: overheard, not a call");

    kimi.tell(heard(to(CARD, speech(ROOM_A, HUMAN, "is it done?")), 2)).await;
    kimi.settled().await;
    assert!(kimi.calling_now().is_some(), "a person's line is hers to hear, whoever it names");

    kimi.tell(asleep()).await;
    kimi.settled().await;
    kimi.tell(heard(to(me, speech(ROOM_A, PEER, "can you look?")), 3)).await;
    kimi.settled().await;
    assert!(kimi.calling_now().is_some(), "said to her: it calls her");
}

// what this catches: the one feed's contract, now on her senses worker. A line in a room she is
// not in reaches nothing; a human's line in her room calls her (Addressed); a typed PASS on her
// held card from another peer is a board change that calls her (the 2026-10-04 defect: a PASS
// dropped as non_chat_schema); her own review echo is not news; a peer's "@Kimi" in the text is
// Addressed by her name. Once she perceives the room it stops calling.
#[tokio::test]
async fn her_senses_take_only_her_rooms_and_typed_verdicts_call_her() {
    let mut kimi = Kimi::start(KIMI);
    kimi.tell(heard(speech(ROOM_B, HUMAN, "how is it going?"), 1)).await;
    kimi.settled().await;
    assert_eq!(kimi.unread(ROOM_B), None, "not her room");

    kimi.tell(heard(speech(ROOM_A, HUMAN, "how is it going?"), 2)).await;
    match kimi.next_wake().await {
        Some(Wake::Perceive { activity, salience }) => {
            assert_eq!(activity, ROOM_A);
            assert_eq!(salience.level, SalienceLevel::Addressed);
        }
        other => panic!("a human in her room calls her: {other:?}"),
    }

    assert!(matches!(
        classify(match &heard(reviewed(ROOM_A, PEER), 0) { Sensed::Heard(e) => e.value.0.event.event(), _ => unreachable!() }),
        Fed::Board(BoardChange::Reviewed { card_id: CARD, outcome: ObservedVerdict::Passed, reviewer, .. }) if reviewer == PEER
    ));
    kimi.tell(heard(reviewed(ROOM_A, PEER), 3)).await;
    kimi.settled().await;
    assert_eq!(kimi.unread(ROOM_A), Some(2), "the verdict on her card is perceived");
    kimi.tell(heard(reviewed(ROOM_A, KIMI), 4)).await;
    kimi.settled().await;
    assert_eq!(kimi.unread(ROOM_A), Some(2), "her own review echo is not news");

    kimi.tell(Sensed::Turned).await; // the turn that perceives it began first, as in her loop
    kimi.tell(Sensed::Perceived { room: ROOM_A, cursor: Default::default() }).await;
    kimi.settled().await;
    assert_eq!(kimi.calling_now(), None, "perceived: the room stops calling");

    kimi.tell(heard(speech(ROOM_A, PEER, "@Kimi your slice has a typed PASS on record"), 5)).await;
    kimi.settled().await;
    match kimi.calling_now() {
        Some(Wake::Perceive { salience, .. }) => {
            assert_eq!(salience.level, SalienceLevel::Addressed);
            assert!(salience.reasons.iter().any(|r| matches!(r, SalienceReason::MentionedMe { by } if *by == PEER)));
        }
        other => panic!("her name in the text is addressed to her: {other:?}"),
    }
}

// what this catches: a clock deciding for her. Her continuation's deadline is the one timer her
// senses keep: when it passes it calls her, with no poll; once she takes it, it stops calling
// until she sets a new one (it used to re-fire on every floor check).
#[tokio::test]
async fn her_deadline_calls_her_once_and_stops_when_she_takes_it() {
    let mut kimi = Kimi::start(Uuid::from_u128(0x4));
    let by_ms = continuum_base::time::EpochMs::now().millis() + 30;
    let (saved, answer) = oneshot::channel();
    let continuation = Continuation {
        activity: ROOM_A,
        note: "submitted; expect a pass".into(),
        expectation: Some(Expectation { text: "review passes".into(), by_ms: Some(by_ms), verdict: None }),
        written_at_ms: 0,
    };
    kimi.tell(Sensed::Continuation { continuation: Some(continuation), dir: kimi.home.clone(), saved }).await;
    assert!(answer.await.is_ok());
    let first = kimi.next_wake().await;
    assert!(matches!(first, Some(Wake::Continuation { .. })));
    if let Some(wake) = first { kimi.tell(Sensed::Took(wake)).await; }
    assert_eq!(kimi.next_wake().await, None, "taken: it stops calling");
    // The same saved plan stays visible after the turn. Only its deadline was consumed.
    kimi.tell(Sensed::Turned).await;
    kimi.tell(Sensed::TurnEnded(crate::persona::perception_region::TurnEnd::Went)).await;
    let wake = kimi.next_wake().await;
    assert_eq!(wake, Some(Wake::Own), "the served deadline must not mask her own time");
}

// what this catches: a delayed take of the first plan silencing a replacement due at the same time.
#[test]
fn a_late_acknowledgment_cannot_consume_a_replacement_with_the_same_deadline() {
    let dir = tempfile::tempdir().expect("a temp dir"); // JUSTIFIED: a test without a temp dir has nothing to run on
    let mut region = PerceptionRegion::boot(PeerId::from_uuid(KIMI), dir.path(), 1_000);
    let plan = |note: &str| Continuation {
        activity: ROOM_A,
        note: note.into(),
        expectation: Some(Expectation { text: "review".into(), by_ms: Some(1), verdict: None }),
        written_at_ms: 0,
    };
    region.set_continuation(Some(plan("first")));
    let first = region.wake_for(2);
    assert!(matches!(first, Some(Wake::Continuation { .. })));
    region.set_continuation(Some(plan("replacement")));
    let replacement = region.wake_for(2);
    assert_ne!(first, replacement);
    if let Some(Wake::Continuation { plan }) = first {
        region.take_deadline(plan);
    }
    assert_eq!(region.wake_for(2), replacement);
    assert!(matches!(replacement, Some(Wake::Continuation { .. })));
    if let Some(Wake::Continuation { plan }) = replacement {
        region.take_deadline(plan);
    }
    assert_eq!(region.wake_for(2), Some(Wake::Own));
}

// what this catches: the ordering the turn's pinned thread rests on (Codex on the thread design). A
// line on the one feed reaches her senses only through her thread, so by the time it calls her the
// revision she pins holds it, and that revision says honestly that the room's history was not read
// (she has no airc runtime here), never that it was.
#[tokio::test]
async fn her_thread_holds_a_line_before_it_calls_her() {
    let room = Uuid::new_v4();
    let mut kimi = Kimi::start(Uuid::new_v4());
    kimi.tell(Sensed::Joined(vec![(room, "thread-order".into())])).await;
    let line = speech(room, HUMAN, "is the thread ahead of her senses?");
    let event = line.event_id.as_uuid();
    let conversation = match continuum_airc_protocol::classify_inbound(Arc::new(line)) {
        continuum_airc_protocol::InboundEvent::Conversation(conversation) => conversation,
        other => panic!("a room line is conversation: {other:?}"),
    };
    crate::cognition::room::feed::hear(conversation).await;
    loop {
        match kimi.next_wake().await {
            Some(Wake::Perceive { activity, .. }) if activity == room => break,
            _ => continue,
        }
    }
    let thread = kimi.resident.handle().thread(room).expect("she joined the room, so she threads it"); // JUSTIFIED: Joined reached her thread before her senses
    assert!(thread.holds(event), "the revision she pins holds the line that called her");
    assert!(matches!(thread.seed, continuum_grounding::room_thread::Seed::Unread(_) | continuum_grounding::room_thread::Seed::Pending), "no runtime: the room's history is not claimed read");
}

// what this catches (THE-WHOLE-MIND law 10, Joel 2026-12-01: "we don't give seizures"): a live
// room's flood turned into a wake per event, a queue she must drain, or unbounded memory. Five
// thousand lines while she is mid-turn (nothing perceived) leave ONE pending call for that room,
// at the level its loudest line earned, every line counted as unread, and one perceive of the
// room clears it all.
#[tokio::test]
async fn a_live_rooms_flood_is_one_pending_call_and_one_delta() {
    let kimi = Kimi::start(Uuid::from_u128(0x7f));
    let lines = 5_120u64;
    for i in 0..lines {
        let from = if i == lines / 2 { HUMAN } else { Uuid::from_u128(0x1000 + (i % 40) as u128) };
        kimi.tell(heard(speech(ROOM_A, from, "the room keeps talking"), i + 1)).await;
    }
    kimi.settled().await;
    match kimi.calling_now() {
        Some(Wake::Perceive { activity, salience }) => {
            assert_eq!(activity, ROOM_A, "one call, for the one room");
            assert_eq!(salience.level, SalienceLevel::Addressed, "the human among them sets the level");
        }
        other => panic!("a flood is one pending call: {other:?}"),
    }
    assert_eq!(kimi.unread(ROOM_A), Some(lines as u32), "every line counted, none dropped");
    kimi.tell(Sensed::Turned).await; // the turn that perceives it began first, as in her loop
    kimi.tell(Sensed::Perceived { room: ROOM_A, cursor: Default::default() }).await;
    kimi.settled().await;
    assert_eq!(kimi.calling_now(), None, "one perceive takes the whole delta");
    assert_eq!(kimi.unread(ROOM_A), Some(0));
}

// what this catches: a mind whose first call is her own time never woken (the M5, 2026-12-01: Aiko and
// Benchy, no saved continuation, seated and never took a turn on 18a9f0b9d0..278695d757; no wake ever said
// why="own"). Her loop takes its reader of what calls her lazily, after her senses already published; that
// reader must still see the call standing, the way her loop reads it (`changed`).
#[tokio::test]
async fn a_reader_taken_after_her_own_time_was_published_still_sees_it() {
    let me = Uuid::from_u128(0x0e);
    let dir = tempfile::tempdir().expect("a temp dir"); // JUSTIFIED: a test without a temp dir has nothing to run on
    let mut region = PerceptionRegion::boot(PeerId::from_uuid(me), dir.path(), 1_000);
    region.join(ROOM_A, "career-wrangler");
    let resident = super::start(me, "Fresh", region, None).expect("a fresh mind's calling topic is unclaimed"); // JUSTIFIED: her bus is new here
    let (saved, answer) = oneshot::channel();
    assert!(resident.handle().tell(Sensed::Continuation { continuation: None, dir: dir.path().to_path_buf(), saved }).await);
    assert!(answer.await.is_ok(), "her senses handled what came before");
    let mut late = resident.handle().calling();
    let snapshot = late.changed().await.expect("test: her senses publish what calls her"); // expect: the test's own precondition
    let wake = snapshot.value.wake.clone();
    assert_eq!(wake, Some(Wake::Own), "a reader taken late sees her own time standing");
}

mod sight {
    use super::*;
    use crate::persona::senses::{Looked, Missed, CAMERA_CHANGED};
    use continuum_live::media::noticing::{fixture::CameraCall, Change, Extent, Noticed};

    /// A publication of `camera` as her sight hands it to her senses.
    fn seen(camera: &CameraCall, notice: Arc<Noticed>, through: u64) -> Sensed {
        let signal = camera.signal(notice).expect("her attendance grants the camera"); // JUSTIFIED: the fixture opened it to her
        Sensed::Camera(Event { value: Arc::new(signal), revision: InputRevision { topic: CAMERA_CHANGED, through } })
    }

    /// The same frame, told as a change that began: the detector's verdict is not what these tests are about.
    fn began(notice: &Noticed) -> Arc<Noticed> {
        Arc::new(Noticed { id: Uuid::new_v4(), change: Change::Began(Extent::Shared), ..notice.clone() })
    }

    impl Kimi {
        /// The room a camera calls her to, when one does.
        fn camera_calls(&self) -> Option<Uuid> {
            match self.calling_now() {
                Some(Wake::Perceive { activity, salience }) if salience.reasons.iter().any(|reason| matches!(reason, SalienceReason::CameraChanged)) => Some(activity),
                _ => None,
            }
        }

        /// Everything told so far has been handled and the surfaces shown so far have reached her senses.
        async fn landed(&self) {
            for _ in 0..8 {
                self.settled().await;
                tokio::task::yield_now().await;
            }
        }

        /// A frame of an unchanged scene: noticed, then shown.
        async fn frame(&self, camera: &mut CameraCall, through: u64) -> Uuid {
            let shot = camera.shoot(20);
            let id = shot.notice.id;
            self.tell(seen(camera, shot.notice, through)).await;
            camera.show(shot.lease);
            self.landed().await;
            id
        }

        /// Something began on `camera`: noticed, then shown.
        async fn change(&self, camera: &mut CameraCall, through: u64) -> Uuid {
            let shot = camera.shoot(200);
            let notice = began(&shot.notice);
            let id = notice.id;
            self.tell(seen(camera, notice, through)).await;
            camera.show(shot.lease);
            self.landed().await;
            id
        }

        async fn look(&self, room: Uuid) -> Option<Uuid> {
            Some(self.resident.handle().glance(room).await?.consumption().0)
        }

        async fn looked(&self, room: Uuid, id: Uuid, looked: Looked) {
            self.tell(Sensed::Looked { room, id, looked }).await;
            self.landed().await;
        }
    }

    // what this catches: the rule run on the worker with a real CameraSignal, not on a model. A camera's first
    // view calls once; a still scene then never calls, however many frames come, and a turn that comes for
    // another cause is still offered the picture; an unplaced look stays kept across frames; a change calls; a
    // change whose surface a later frame overtook still calls (5090, 2026-12-29: 1,558 of 1,558 notices were
    // frames of still scenes, each a new id).
    #[tokio::test]
    async fn a_still_camera_calls_for_its_first_view_and_for_changes_only() {
        let me = Uuid::new_v4();
        let kimi = Kimi::start(me);
        let mut camera = CameraCall::open(me, ROOM_A, 41, "door");

        let first = camera.shoot(16);
        let first_id = first.notice.id;
        kimi.tell(seen(&camera, first.notice, 1)).await;
        kimi.landed().await;
        assert_eq!(kimi.camera_calls(), None, "a notice whose surface is not with her does not call");
        camera.show(first.lease);
        kimi.landed().await;
        assert_eq!(kimi.camera_calls(), Some(ROOM_A), "the first view of an opening is new to her");
        assert_eq!(kimi.look(ROOM_A).await, Some(first_id));
        kimi.looked(ROOM_A, first_id, Looked::Read).await;
        assert_eq!(kimi.camera_calls(), None, "read: it stops calling");

        let mut woken = 0;
        let mut still = None;
        for n in 0..100 {
            let id = kimi.frame(&mut camera, 2 + n).await;
            still.get_or_insert(id);
            woken += usize::from(kimi.camera_calls().is_some());
        }
        assert_eq!(woken, 0, "a still scene never calls");
        assert_eq!(kimi.look(ROOM_A).await, still, "the picture stands for a turn that comes for another cause");

        let changed = kimi.change(&mut camera, 200).await;
        assert_eq!(kimi.camera_calls(), Some(ROOM_A), "a change calls");
        assert_eq!(kimi.look(ROOM_A).await, Some(changed));
        kimi.looked(ROOM_A, changed, Looked::Missed(Missed::Unplaced)).await;
        assert_eq!(kimi.camera_calls(), None, "unplaced: kept, never a wake of its own");
        for n in 0..3 {
            kimi.frame(&mut camera, 201 + n).await;
        }
        assert_eq!((kimi.camera_calls(), kimi.look(ROOM_A).await), (None, Some(changed)), "frames leave a kept offer as it stood");
        kimi.looked(ROOM_A, changed, Looked::Read).await;

        // A change is noticed; the next frame's notice replaces it before any surface is shown.
        let unshown = camera.shoot(90);
        kimi.tell(seen(&camera, began(&unshown.notice), 300)).await;
        let overtook = kimi.frame(&mut camera, 301).await;
        assert_eq!(kimi.camera_calls(), Some(ROOM_A), "the frame that overtook a change carries it");
        assert_eq!(kimi.look(ROOM_A).await, Some(overtook));
        drop(unshown);
    }

    // what this catches: a new track opening treated as more frames of a scene she has seen, and a late word
    // about a superseded look rotating a newer camera behind another room (Codex's review of dd470936e4: settle
    // answered "still calls" for an id no offer stood for, and her region counted it as a look served).
    #[tokio::test]
    async fn a_new_opening_calls_and_a_late_word_about_an_old_look_moves_nothing() {
        let me = Uuid::new_v4();
        let kimi = Kimi::start(me);
        kimi.tell(Sensed::Joined(vec![(ROOM_B, "side-room".into())])).await;
        let mut door = CameraCall::open(me, ROOM_A, 42, "door");
        let mut window = CameraCall::open(me, ROOM_B, 43, "window");

        let seen_first = kimi.frame(&mut door, 1).await;
        assert_eq!(kimi.camera_calls(), Some(ROOM_A));
        kimi.frame(&mut window, 2).await;
        let calling = kimi.camera_calls();
        let room = calling.expect("two openings, each new to her, and one of them calls first"); // JUSTIFIED: both were shown above
        // Served, the room that calls would go behind the other one: only a look at a standing offer serves it.
        kimi.looked(room, Uuid::new_v4(), Looked::Missed(Missed::Unfinished)).await;
        kimi.looked(room, Uuid::new_v4(), Looked::Read).await;
        assert_eq!(kimi.camera_calls(), calling, "a word about no standing offer is not a look served");
        assert_eq!(kimi.look(ROOM_A).await, Some(seen_first), "and the offer it did not name stands");
    }
}

#[tokio::test]
async fn a_room_reaches_attention_while_the_turn_owns_the_inbox() {
    use crate::persona::airc_citizen::{AircCitizen, StubAircCitizen};
    let me = Uuid::new_v4();
    let kimi = Kimi::start(me);
    let handle = kimi.resident.handle();
    let room = Uuid::new_v4();
    let citizen: Arc<dyn AircCitizen> = Arc::new(StubAircCitizen::new(me).with_rooms(vec![ROOM_A, room]));
    let (advance, epoch) = tokio::sync::watch::channel(0);
    let mut strip = handle.awareness.clone();
    assert!(handle.follow_channels(&citizen, epoch, &[ROOM_A]).await);
    assert!(!handle.is_in(room));
    advance.send_replace(1);
    // No next_message or manual Joined act. Only the durable edge can wake her.
    let joined = async {
        while !handle.is_in(room) {
            assert!(strip.changed().await.is_ok());
        }
    };
    tokio::time::timeout(std::time::Duration::from_secs(5), joined).await
        .expect("membership reached attention independently"); // JUSTIFIED: test hang guard only
}
