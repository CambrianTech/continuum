use super::*;

/// Why a turn is happening — the thing it is a RESPONSE to, and the root of its
/// causal thread (CAUSAL-MEMORY-GRAPH.md §3a).
///
/// Joel's law, 2026-08-18: *any stimulus has a response — that is what comes into a
/// system, like any input to a channel — therefore needing causal linkage.* A mind
/// whose acts chain only to each other has instants, not experience; it can say "I ran
/// a command" but never "I ran a command BECAUSE she asked". Without a head on the
/// thread there is no path in the graph from a work card to the acts done for it, and
/// no query can show a link that was never recorded.
///
/// This is an ENUM rather than an `Option<Uuid>` on purpose. The optional form made
/// "nothing caused this" and "nobody wired this up" the same value, so a burst site
/// that simply forgot was indistinguishable from one being honest — and the compiler
/// helped it forget. Naming the reasons separately means an uncaused turn is a
/// measurable fact ([`Cause::Ambient`]) instead of a silence.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Cause {
    /// A discrete input to a channel — the message, kickoff or event this turn
    /// answers — already admitted as an engram. The thread has a head, so the first
    /// act carries a real `CausedBy` edge back to what provoked it.
    Stimulus(uuid::Uuid),

    /// A self-directed wake: her own cadence noticed the world had changed, with no
    /// single admitted input to point at. The idle tick perceives AMBIENT state (a
    /// re-read of the room, the board, her work) rather than an arrival, so there is
    /// nothing to root in and inventing one would be a lie.
    ///
    /// Honest, but not the end state: the ambient sources are projections that drop
    /// their items' identity, so an idle turn *cannot yet* name the change that woke
    /// it. Giving deliveries a handle back to their source item is what would let this
    /// become a `Stimulus` — see `docs/architecture/CONTENT-TRAVELS-BY-HANDLE.md`.
    Ambient,

    /// A burst assembled with no live antecedent at all: eval exams, replay fixtures,
    /// faculty tests. Distinct from [`Ambient`](Self::Ambient) so measurements of how
    /// many LIVE turns run uncaused are not diluted by fixtures.
    Synthetic,
}

impl Cause {
    /// The engram a chain rooted here begins from — `Some` only for a real stimulus.
    /// Ambient and synthetic bursts have no antecedent, and reporting one they do not
    /// have would fabricate an edge.
    pub fn root(&self) -> Option<uuid::Uuid> {
        match self {
            Cause::Stimulus(id) => Some(*id),
            Cause::Ambient | Cause::Synthetic => None,
        }
    }

    /// Short tag for probes and receipts — the vocabulary a measurement groups by.
    pub fn as_str(&self) -> &'static str {
        match self {
            Cause::Stimulus(_) => "stimulus",
            Cause::Ambient => "ambient",
            Cause::Synthetic => "synthetic",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum CameraCause {
    Room(TurnSource),
    Notice(uuid::Uuid),
}

impl CameraCause {
    fn matches(self, turn: &BurstTurn) -> bool {
        match self {
            Self::Room(event) => !event.event.is_nil() && turn.source == Some(event) && turn.notice.is_none(),
            Self::Notice(id) => !id.is_nil() && turn.voice == TurnVoice::Perception && turn.source.is_none() && turn.notice == Some(id),
        }
    }
}

/// A choice is owned by one incoming event. Frame leases are acquired
/// later, by the scheduler, after fitting and admission.
#[derive(Clone)]
pub(super) struct CameraStimulus {
    source: CameraCause,
    selection: continuum_live::media::CameraSelection,
}

impl std::fmt::Debug for CameraStimulus {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CameraStimulus").field("source", &self.source).finish_non_exhaustive()
    }
}

impl Burst {
    /// A selected live observation fixes the activity across fits and tool
    /// continuations, even once consumed. The checkout remains in her hands.
    /// A wake alone has no such authority. Dispatch still checks the grant.
    pub(crate) fn observing_in(&self, viewer: Uuid) -> Option<Uuid> {
        let camera = self.camera.as_ref()?;
        let room = self.room.as_uuid();
        camera.selection.belongs_to(viewer, room).then_some(room)
    }

    /// Keep an outstanding fit intact through retries, including silent ones.
    pub(crate) fn can_refresh_view(&self) -> bool {
        self.camera.as_ref().is_none_or(|c| c.selection.pending().is_none())
    }

    /// Only a newly admitted line in this activity can be the speaker.
    pub(crate) fn fresh_view_source(&self, start: usize) -> Option<TurnSource> {
        let room = self.room.as_uuid();
        let line = self.room_updates.get(start..)?.iter().rev()
            .find(|line| line.room_id == room && line.work.is_none() && !line.event_id.is_nil())?;
        Some(TurnSource { room, event: line.event_id, lamport: line.lamport })
    }

    /// Keep the speaker as the required Ask. The camera notice is independent
    /// evidence and never a second speaker or a replacement for the question.
    pub fn attach_view(&mut self, source: TurnSource, views: continuum_live::media::NoticedViews) -> Result<(), continuum_engine::ai::inference_error::InferenceError> {
        let (id, selection) = views.into_parts();
        if !self.place_view_source(source, id) {
            return Err(continuum_engine::ai::inference_error::InferenceError::Protocol(
                "camera requires one identifiable incoming turn".into(),
            ));
        }
        self.camera = Some(CameraStimulus { source: CameraCause::Room(source), selection });
        Ok(())
    }

    // A consumed selection no longer owns the slot, whether the next line
    // has already been attributed or is still in the room's update stream.
    fn place_view_source(&mut self, source: TurnSource, id: Uuid) -> bool {
        if !self.can_refresh_view() || source.room != self.room.as_uuid() || id.is_nil() || source.event.is_nil() {
            return false;
        }
        if self.turns.iter().any(|turn| turn.source == Some(source)) {
            return stimulus_position(&self.turns, Some(CameraCause::Room(source))).is_some();
        }
        let Some(line) = self.room_updates.iter().rev().find(|line| {
            line.room_id == source.room && line.event_id == source.event && line.lamport == source.lamport && line.work.is_none()
        }) else { return false };
        self.turns.push(BurstTurn::attributed(false, line.peer_id.to_string(), line.render_content(), None).from_event(source));
        true
    }
    /// A silent camera owns one perception slot across an ongoing act.
    /// Only its provenance changes. Speech, causal root and rendered text stay put.
    fn place_notice(&mut self, id: uuid::Uuid) -> bool {
        if id.is_nil() || !self.can_refresh_view() {
            return false;
        }
        let mut notices = self.turns.iter_mut().filter(|t| t.notice.is_some());
        if let Some(turn) = notices.next() {
            if notices.next().is_some() || turn.is_self || turn.voice != TurnVoice::Perception
                || turn.source.is_some() || turn.notice == Some(id)
            {
                return false;
            }
            turn.notice = Some(id);
        } else {
            let turn = BurstTurn::noticed(id, "A view from your open camera.");
            turn.write_line(&mut self.rendered);
            self.turns.push(turn);
        }
        true
    }

    pub fn attach_notice(
        &mut self,
        views: continuum_live::media::NoticedViews,
    ) -> Result<(), continuum_engine::ai::inference_error::InferenceError> {
        let (id, selection) = views.into_parts();
        if !self.place_notice(id) {
            return Err(continuum_engine::ai::inference_error::InferenceError::Protocol(
                "a burst needs one unambiguous camera stimulus".into(),
            ));
        }
        self.camera = Some(CameraStimulus { source: CameraCause::Notice(id), selection });
        Ok(())
    }

    /// Assemble an attributed burst: a `[room {room}]` header followed by each
    /// turn rendered to its historical line format. The header is rendered INTO
    /// `rendered` (so `world_state` is byte-identical to the old
    /// `build_workspace_burst`) but deliberately kept OUT of `turns` — room
    /// identity is standing context for the system prompt, not a conversation turn.
    /// **Not for a live turn.** This constructor states [`Cause::Synthetic`] on your
    /// behalf, which is true for an exam, a replay fixture or a faculty test and a lie
    /// for anything a citizen actually lived. A live burst site must call
    /// [`from_turns_at`](Self::from_turns_at) and say what caused it.
    pub fn from_turns(room: crate::identity::ActivityRoom, turns: Vec<BurstTurn>) -> Self {
        Self::from_turns_at(room, turns, None, Cause::Synthetic)
    }

    /// Like [`from_turns`](Self::from_turns) but stamps the persona's NOW into the
    /// header — the clock in her perception (task #125 prospective memory: a being
    /// who commits to "tomorrow at 2 PM" must know when now IS; glass-boxed live,
    /// her prompts carried no time referent at all, so appointments were words she
    /// could never act on). The clock is a PARAMETER, never an ambient global read:
    /// the live path passes wall-clock, the eval passes its pinned epoch (exams stay
    /// byte-reproducible), tests pass fixtures. Rendered at MINUTE granularity so
    /// the prompt prefix — and the serving KV cache — only changes once a minute.
    ///
    /// `cause` is REQUIRED, not a builder step, because it is the one field a live
    /// assembly site can silently forget. See [`Cause`].
    pub fn from_turns_at(
        room: crate::identity::ActivityRoom,
        turns: Vec<BurstTurn>,
        now_ms: Option<u64>,
        cause: Cause,
    ) -> Self {
        use std::fmt::Write as _;
        let mut rendered = String::new();
        let _ = writeln!(rendered, "[room {room}]");
        // NO [now …] line here anymore (2026-08-26 glass box): this header is the
        // FIRST bytes of the conversation, so the minute tick invalidated every
        // message behind it — measured live as `cached=7945` (the stable system
        // head) with the ENTIRE 10k-27k tail re-prefilled every act, ~647k fresh
        // tokens in one boot. Temporal grounding lives in the deliberation
        // prompt's VOLATILE tier (delivered as the newest turn, zero prefix
        // cost) fed from `now_ms`, which stays on the Burst for exactly that.
        for turn in &turns {
            turn.write_line(&mut rendered);
        }
        Self {
            room,
            turns,
            rendered,
            now_ms,
            cause,
            turn: uuid::Uuid::new_v4(),
            room_updates: Arc::default(),
            said: Arc::default(),
            hands: None,
            effects: None,
            camera: None,
        }
    }

    /// This burst is the turn `turn` (the id its compose minted), so its acts and its RAG
    /// captures name one turn.
    pub fn for_turn(mut self, turn: uuid::Uuid) -> Self {
        self.turn = turn;
        self
    }

    /// This turn acts with the hands of `context` (the card claim it works).
    pub fn in_hands(
        mut self,
        context: Option<crate::identity::hands_context::HandsContext>,
    ) -> Self {
        self.hands = context;
        self
    }

    /// What was said in this turn's room, as her speech part last published it: the snapshot
    /// her repetition facts, her anchor and her `world_state` all read.
    pub fn hearing(mut self, said: Arc<crate::cognition::room::said::Said>) -> Self {
        self.said = said;
        self
    }

    /// This turn's pre-effect mark (stop-drain S2): set by the loop when the turn has a
    /// confirmed obligation, so each tool batch and her reply are recorded before they happen.
    pub fn with_effects(mut self, gate: Option<crate::cognition::workspace::EffectGate>) -> Self {
        self.effects = gate;
        self
    }

    /// A raw-string burst IN a named activity — the production path for a
    /// stimulus that arrives as text (a gate check, a replay line) but still
    /// belongs to a real room. One opaque turn, rendered verbatim.
    pub fn raw_in(room: crate::identity::ActivityRoom, s: String) -> Self {
        Self {
            room,
            turns: vec![BurstTurn::opaque(s.clone())],
            rendered: s,
            now_ms: None,
            cause: Cause::Synthetic,
            turn: uuid::Uuid::new_v4(),
            room_updates: Arc::default(),
            said: Arc::default(),
            hands: None,
            effects: None,
            camera: None,
        }
    }
}

/// Raw-string → Burst conversions are TEST-ONLY: a production burst must name
/// its activity ([`Burst::raw_in`] / [`Burst::from_turns_at`]) — a string
/// cannot, so letting it convert was the door #425 walked through. Fixtures
/// get a deterministic [`ActivityRoom::test_room`](crate::identity::ActivityRoom::test_room).
#[cfg(any(test, feature = "test-fixtures"))]
impl From<String> for Burst {
    fn from(s: String) -> Self {
        Self {
            room: crate::identity::ActivityRoom::test_room(),
            turns: vec![BurstTurn::opaque(s.clone())],
            rendered: s,
            now_ms: None,
            // A raw string arrives with no channel and no antecedent — a fixture, by
            // construction. Honest, never invented.
            cause: Cause::Synthetic,
            turn: uuid::Uuid::new_v4(),
            room_updates: Arc::default(),
            said: Arc::default(),
            hands: None,
            effects: None,
            camera: None,
        }
    }
}

#[cfg(any(test, feature = "test-fixtures"))]
impl From<&str> for Burst {
    fn from(s: &str) -> Self {
        Burst::from(s.to_string())
    }
}

#[cfg(any(test, feature = "test-fixtures"))]
impl From<&String> for Burst {
    fn from(s: &String) -> Self {
        Burst::from(s.clone())
    }
}

/// Why a turn receives attention. Human participation retains foreground
/// scheduling without claiming the speaker literally addressed this persona.
/// Addressing comes from the raw message's identity-aware mention check (or an
/// explicitly targeted command/eval), never from the speaker's kind alone.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum TurnAttention {
    #[default]
    Ambient,
    HumanOpportunity,
    Addressed,
    /// A priority room input became visible during an existing turn. This grants
    /// its next perception a foreground lane without changing what originally
    /// triggered the turn or asserting that original trigger named the persona.
    PriorityInput,
}

impl TurnAttention {
    pub fn with_input(self, input: Self) -> Self {
        if !self.requires_priority() && input.requires_priority() {
            Self::PriorityInput
        } else {
            self
        }
    }
    pub fn for_message(mentioned: bool, sender_is_human: bool) -> Self {
        if mentioned {
            Self::Addressed
        } else if sender_is_human {
            Self::HumanOpportunity
        } else {
            Self::Ambient
        }
    }

    /// A literal addressing fact, used only to frame the prompt.
    pub fn is_addressed(self) -> bool {
        matches!(self, Self::Addressed)
    }

    /// Admission, fresh perception and foreground lanes preserve the existing
    /// opportunity for a human to speak without having to name each citizen.
    pub fn requires_priority(self) -> bool {
        !matches!(self, Self::Ambient)
    }
}

/// How THIS turn is framed for the persona — the structural facts the system
/// prompt reflects: is it DIRECTED at her (suppress the silence escape) and is it
/// SELF-INITIATED (the heartbeat pursuing her own thread, vs a message/eval
/// driving it). Replaces the lone `directed: bool` that used to thread through
/// the run/settle seam, so the self-initiated framing lives in the system prompt
/// instead of being concatenated onto the burst text. Both facts are STRUCTURAL
/// (addressing / scheduling origin), never a read of her output
/// ([[no-hardcoded-heuristics-to-steer-cognition]]).
#[derive(Debug, Clone, Copy, Default)]
pub struct TurnFraming {
    /// Addressing and scheduling opportunity travel together without conflation.
    pub attention: TurnAttention,
    /// This turn's DELIVERABLE is a change in the workspace, not an utterance —
    /// declared by the caller (a SWE-style harness grades the diff; nobody reads
    /// the speech). Structural exactly like the two above: it describes the turn's
    /// contract, never a read of her output. `false` (the default) is every
    /// ordinary turn, where speech IS the deliverable.
    ///
    /// The ONE thing it changes: [`super::act_observe::drive_to_settle`] gives a
    /// zero-deliverable Speak one re-perception instead of settling on it. See
    /// that seam for why.
    pub workspace_deliverable: bool,
}

impl TurnFraming {
    /// Ordinary room chatter, message-driven — silence stays first-class.
    pub fn ambient() -> Self {
        Self::default()
    }

    /// A message put TO her (the message path's addressed turn, or an eval
    /// examiner question).
    pub fn directed() -> Self {
        Self {
            attention: TurnAttention::Addressed,
            ..Self::default()
        }
    }

    /// The message path: a turn driven by an inbound message. Its attention is a
    /// scheduling fact (lane priority); it never changes what she is told (law 9).
    pub fn message(attention: TurnAttention) -> Self {
        Self {
            attention,
            ..Self::default()
        }
    }

    /// A turn her own mind woke her for. Addressed iff she was named in what she
    /// perceived, which sets its lane priority.
    pub fn self_thread(directed: bool) -> Self {
        Self {
            attention: TurnAttention::for_message(directed, false),
            ..Self::default()
        }
    }

    /// Declare that this turn's deliverable is a WORKSPACE CHANGE, not an
    /// utterance — the SWE/agentic-harness contract, where the grader reads the
    /// diff and nobody reads the speech. Caller-declared and structural; see
    /// [`Self::workspace_deliverable`].
    pub fn on_workspace(mut self) -> Self {
        self.workspace_deliverable = true;
        self
    }
}

/// What is before her eyes in the room of a turn.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum InView {
    #[default]
    Nothing,
    /// A live camera the look would show her now ([`crate::media::PerceptionBuffer::shows`]).
    Camera,
}

/// The bounded global workspace: the consolidated world-state being reasoned
/// over (channel/recipe-shaped — a text thread, a game space + player
/// positions, an AR scene, a code diff) plus what won attention and is
/// broadcast back to all faculties.
#[derive(Debug, Clone)]
pub struct Workspace {
    camera: Option<CameraStimulus>,
    /// Additional room inputs; the active turn's room and task remain separate.
    pub room_updates: Arc<Vec<Arc<crate::cognition::conversation::IncomingMessage>>>,
    /// The consolidated burst / world-state at service time, as flat text — the
    /// rendered projection of [`turns`](Self::turns). Opaque to the core; the
    /// channel/recipe adapter shapes it. Every TEXT reader (recall, dashboards,
    /// focus, capture) consumes this unchanged; the deliberation faculty reads
    /// [`turns`](Self::turns) instead to recover role attribution.
    pub world_state: String,
    /// The CANONICAL structured form of the burst — the attributed conversation
    /// the deliberation faculty turns into role-separated `Vec<ChatMessage>`
    /// (own posts → `assistant`, peers → `user`). `world_state` is its text
    /// projection; this is the source of truth for WHO said what. A raw-string
    /// burst collapses to a single opaque turn (rendered identically to today).
    pub turns: Vec<BurstTurn>,
    /// What was said in the room, carried from [`Burst::said`]: the repetition evidence that
    /// outlives the rendered window.
    pub said: Arc<crate::cognition::room::said::Said>,
    /// The wake/speech CONTEXT — the room/conversation the turn is
    /// for (the third ID tier, contextId; see
    /// docs/architecture/IDENTITY-SCOPE-PEER-LIVENESS-MODEL.md Part A). Faculties
    /// retain this provenance; task grounding and actions use `activity_room_id`.
    /// A wake in another room does not move the card's work there. `Uuid::nil()` only in faculty-isolation tests that
    /// don't run in a room. NEVER a session id — context is durable, session is
    /// ephemeral and never load-bearing for where an action lands.
    /// Guaranteed non-nil in production: the only live constructor is
    /// [`from_burst`](Self::from_burst) and a [`Burst`] carries a witnessed
    /// [`ActivityRoom`](crate::identity::ActivityRoom) (#425).
    pub room_id: Uuid,
    /// Subject activity resolved from this step's admitted hands. Grounding and acts
    /// share this scope; room_id remains wake/speech provenance.
    pub activity_room_id: Uuid,
    /// Why this turn is happening — carried from [`Burst::cause`] so downstream
    /// receipts (prompt capture, dataset fork-guard #427) can tell a LIVED turn
    /// ("stimulus"/"ambient") from an eval-fork/fixture tick ("synthetic")
    /// without inferring it from a nil room (which no longer exists).
    pub cause: Cause,
    /// Which service tick this workspace IS — the frame index every finding
    /// computed against it gets stamped with. [`CycleId::UNSTAMPED`] for
    /// hand-built / replay-reconstructed workspaces; the cycle loop sets the
    /// live value via [`with_cycle`](Self::with_cycle).
    pub cycle: CycleId,
    /// What entered the bounded workspace and is broadcast (the persona's "now").
    pub broadcast: Vec<Contribution>,
    /// The turn's addressing fact and admission opportunity. Prompt framing reads
    /// [`directed_at_self`](Self::directed_at_self); resource scheduling reads
    /// [`TurnAttention::requires_priority`]. A human speaker alone does not mean
    /// the message names this persona.
    pub attention: TurnAttention,
    /// Every generation this turn dispatched, faults included (card 0d51573a).
    ///
    /// **ORDER IS PHASE-THEN-FACULTY, NOT CHRONOLOGY.** `join_all` resolves in INPUT
    /// order, so this is: phase 1 bids in faculty order, then phase 2, with each
    /// faculty's own receipts in the order it produced them. A faculty that awaited a
    /// slow prerequisite before generating still appears at its input position, so
    /// this must NOT be read as wall-clock dispatch order. If true chronology is ever
    /// needed, it needs a real submission ordinal rather than a re-reading of this
    /// sequence (Astra, 2026-09-08).
    ///
    /// **PROVENANCE IS NOT SUBJECT TO ATTENTION.** Deliberately NOT derived from
    /// [`broadcast`](Self::broadcast): broadcast is the FOCUSED set after
    /// `SalienceArbiter` truncates to capacity, so a faculty that GENERATED but lost
    /// attention would lose its receipt — and an invisible fault is exactly what this
    /// card exists to prevent. What a turn generated is a fact about the turn; what
    /// earned a place in the prompt is a judgement about relevance. Populated from
    /// the same `all_bids` full-competition set the capture sink records.
    pub receipts: Vec<crate::ai::provenance::GenerationReceipt>,
    /// This turn's deliverable is a change in the workspace (a held card's work
    /// turn). It sets the act allowance; the tool surface is the same on every turn
    /// (`cognition::tool_surface`).
    pub workspace_deliverable: bool,
    /// The verbs this turn's ROOM authorizes, by command name, as its recipe declares
    /// them (`affordances[].command`). Stamped by the cycle from the node's experience
    /// source on every tick (S1). Empty = the recipe declares none, and the
    /// deliberation faculty offers the pre-S1 surface unchanged; non-empty = the
    /// surface is selected from these (plus the discovery pair, so a withheld verb
    /// stays one `commands/list` away). This is how "recipe = content-type + RULES"
    /// stops being half true: the rules reach her hands, not only the renderer.
    pub room_affordances: Vec<String>,
    /// Her held work this tick, read once by the cycle ([`HeldWork`](super::HeldWork)): the
    /// cards she holds and the moves each one's state gives her. Her tool surface adds those
    /// moves to the room's declared set, and her view renders each card as one keyed item, so
    /// what she can do follows her card's state (STATE-DRIVEN-SURFACE.md). Empty for a turn
    /// with no body and for a read that failed.
    pub held: Arc<super::HeldWork>,
    /// What is before her eyes in this turn's room, read once by the cycle: a camera puts the look in her hands
    /// ([`Self::moves`]).
    pub in_view: InView,
    /// The persona's NOW at burst assembly (see [`Burst::now_ms`]) — rendered as a
    /// [now …] line in the system prompt so time is a fact she can perceive (#125).
    pub now_ms: Option<u64>,
    /// Per-turn OUTPUT sink for STREAMING the deliberation's answer token-by-token
    /// (#169). `None` (the default) = the accumulate path — every current caller and
    /// test is byte-identical. When `Some`, the deliberation faculty generates through
    /// `generate_stream` instead of `generate_text` (the adapter returns the SAME full
    /// response either way — `generate_text` is literally `generate_stream` +
    /// accumulate), and forwards each [`GenerationChunk::Token`] here as it decodes so
    /// the caller can emit a progressive `persona.turn.delta` to the room / TTS /
    /// avatar. `GenerationChunk::Reasoning` is NOT forwarded — the model thinks
    /// deeply, only the ANSWER streams out ([[thinking-is-primary-never-suppress]]).
    /// Rides the Workspace because the cycle is room-agnostic (one persona, many
    /// rooms) so the output target is a per-TURN fact, not a per-cycle one. Cloneable
    /// (the sender is cheap/refcounted) so a cloned Workspace streams to the same
    /// channel; skipped by every capture/replay reader (it is live I/O, not state).
    pub token_sink: Option<tokio::sync::mpsc::UnboundedSender<crate::ai::adapter::GenerationChunk>>,
}

fn stimulus_position(turns: &[BurstTurn], selected: Option<CameraCause>) -> Option<usize> {
    let Some(source) = selected else {
        return turns
            .iter()
            .rposition(|turn| !turn.is_self && turn.voice == TurnVoice::Speech);
    };
    // The fitted request needs one unambiguous source. A later speaker cannot
    // inherit a view, and a perception can be selected in a silent room.
    let mut matches = turns
        .iter()
        .enumerate()
        .filter(|(_, turn)| source.matches(turn));
    let (index, turn) = matches.next()?;
    (!turn.is_self && matches.next().is_none()).then_some(index)
}

#[cfg(test)]
mod stimulus_tests {
    use super::*;

    #[test]
    fn silent_updates_reuse_one_slot_and_leave_the_original_turn_alone() {
        let mut burst = Burst::from("original question");
        let initial = burst.turns.len();
        let first = uuid::Uuid::new_v4();
        assert!(!burst.place_notice(uuid::Uuid::nil()));
        assert!(burst.place_notice(first));
        assert!(!burst.place_notice(first));
        let text = burst.rendered.clone();
        for _ in 0..32 {
            let next = uuid::Uuid::new_v4();
            assert!(burst.place_notice(next));
            assert_eq!(burst.turns.len(), initial + 1);
            assert_eq!(burst.rendered, text);
            assert_eq!(stimulus_position(&burst.turns, Some(CameraCause::Notice(next))), Some(initial));
            assert_eq!(stimulus_position(&burst.turns, Some(CameraCause::Notice(first))), None);
        }
        burst.turns.push(BurstTurn::noticed(first, "ambiguous"));
        assert!(!burst.place_notice(uuid::Uuid::new_v4()));
    }

    #[tokio::test]
    async fn a_consumed_camera_can_refresh_the_same_attributed_line() {
        use continuum_live::media::{noticing::fixture::CameraCall, CameraMoment};
        let mut burst = Burst::from("original question");
        let room = burst.room.as_uuid();
        let viewer = Uuid::new_v4();
        let source = TurnSource { room, event: Uuid::new_v4(), lamport: 1 };
        let line = BurstTurn::attributed(false, "first", "what changed?", None).from_event(source);
        burst.turns.push(line);
        let count = burst.turns.len();
        let mut camera = CameraCall::open(viewer, room, 6752, "refresh");
        let mut look = |luma| {
            let shot = camera.shoot(luma);
            let signal = camera.signal(shot.notice).expect("fixture grants this viewer"); // JUSTIFIED: CameraCall opens the track
            camera.show(shot.lease);
            let head = signal.observation_for(CameraMoment::Latest).expect("published frame"); // JUSTIFIED: just shown
            signal.glance(head).expect("authorized camera") // JUSTIFIED: same viewer and room
        };
        let first = look(16);
        let (_, receipt) = first.consumption();
        assert!(burst.attach_view(source, first).is_ok());
        let early = look(90);
        assert!(burst.attach_view(source, early).is_err(), "a pending selection owns its slot");
        let held = burst.camera.as_ref().expect("attached camera"); // JUSTIFIED: attachment succeeded
        let views = held.selection.camera();
        let frame = views.views()[0].acquire(viewer, room).expect("live frame"); // JUSTIFIED: published above
        frame.permit.consumed();
        assert!(receipt.observed());
        let fresh = look(220);
        assert!(burst.attach_view(source, fresh).is_ok());
        assert!(!burst.can_refresh_view(), "the replacement has its own receipt");
        assert_eq!(burst.turns.len(), count);
    }

    #[test]
    fn a_visual_refresh_tracks_new_same_room_input_even_when_words_repeat() {
        let mut burst = Burst::from("original question");
        let room = burst.room.as_uuid();
        let line = |room_id, lamport| Arc::new(crate::cognition::conversation::IncomingMessage {
            event_id: uuid::Uuid::new_v4(), room_id, lamport, peer_id: uuid::Uuid::new_v4(),
            work: None, media: Vec::new(), text: "what changed?".into(),
        });
        let first = line(room, 1);
        let next = line(room, 2);
        burst.room_updates = Arc::new(vec![first, Arc::clone(&next), line(uuid::Uuid::new_v4(), 3)]);
        assert_eq!(burst.fresh_view_source(1), Some(TurnSource { room, event: next.event_id, lamport: 2 }));
        assert_eq!(burst.fresh_view_source(2), None);
        assert_eq!(burst.fresh_view_source(3), None);
        let source = TurnSource { room, event: next.event_id, lamport: 2 };
        let count = burst.turns.len();
        assert!(burst.place_view_source(source, Uuid::new_v4()));
        assert!(burst.place_view_source(source, Uuid::new_v4()));
        assert_eq!(burst.turns.len(), count + 1);
        assert!(!burst.place_view_source(TurnSource { room: Uuid::new_v4(), ..source }, Uuid::new_v4()));
        let again = burst.turns[count].clone();
        burst.turns.push(again);
        assert!(!burst.place_view_source(source, Uuid::new_v4()));
    }

    #[test]
    fn a_later_speaker_cannot_inherit_a_camera_or_displace_its_question() {
        let source = TurnSource { room: uuid::Uuid::new_v4(), event: uuid::Uuid::new_v4(), lamport: 8 };
        let selected = Some(CameraCause::Room(source));
        let question = BurstTurn::attributed(false, "first", "what changed?", None).from_event(source);
        let mut turns = vec![question.clone(), BurstTurn::attributed(false, "second", "hello", None)];
        assert_eq!(stimulus_position(&turns, None), Some(1));
        assert_eq!(stimulus_position(&turns, selected), Some(0));
        turns.push(question);
        assert_eq!(stimulus_position(&turns, selected), None);
    }

    #[test]
    fn silent_notice_and_speech_have_independent_identities() {
        let event = TurnSource { room: uuid::Uuid::new_v4(), event: uuid::Uuid::new_v4(), lamport: 8 };
        let selected = Some(CameraCause::Notice(event.event));
        let sight = BurstTurn::noticed(event.event, "");
        let mut turns = vec![sight.clone()];
        assert_eq!(stimulus_position(&turns, None), None);
        assert_eq!(stimulus_position(&turns, selected), Some(0));
        assert!(turns[0].source.is_none());
        turns.push(BurstTurn::attributed(false, "peer", "hello", None).from_event(event));
        assert_eq!(stimulus_position(&turns, None), Some(1));
        assert_eq!(stimulus_position(&turns, Some(CameraCause::Room(event))), Some(1));
        assert_eq!(stimulus_position(&turns, selected), Some(0));
        for other in [TurnSource { lamport: 7, ..event }, TurnSource { room: uuid::Uuid::new_v4(), ..event }] {
            assert_eq!(stimulus_position(&turns, Some(CameraCause::Room(other))), None);
        }
        turns.push(sight);
        assert_eq!(stimulus_position(&turns, selected), None);
        turns.pop();
        turns[0].is_self = true;
        assert_eq!(stimulus_position(&turns, selected), None);
        turns.remove(0);
        assert_eq!(stimulus_position(&turns, selected), None);
    }
}

impl Workspace {
    pub(crate) fn stimulus_index(&self) -> Option<usize> {
        stimulus_position(&self.turns, self.camera.as_ref().map(|camera| camera.source))
    }

    pub(crate) fn stimulus_camera(&self) -> Result<Option<&continuum_live::media::CameraSelection>, continuum_engine::ai::inference_error::InferenceError> {
        let Some(camera) = &self.camera else { return Ok(None) };
        let wrong_room = matches!(camera.source, CameraCause::Room(event) if event.room != self.room_id);
        if self.stimulus_index().is_none() || wrong_room || self.room_id != self.activity_room_id {
            return Err(continuum_engine::ai::inference_error::InferenceError::Protocol(
                "camera selection no longer belongs to this stimulus".into(),
            ));
        }
        Ok(camera.selection.pending())
    }

    /// TEST-ONLY faculty-isolation shorthand. Production has no roomless
    /// workspaces (#425): the burst carries its [`ActivityRoom`](crate::identity::ActivityRoom)
    /// and [`from_burst`](Self::from_burst) is the one live constructor.
    #[cfg(any(test, feature = "test-fixtures"))]
    pub fn new(burst: impl Into<Burst>) -> Self {
        Self::from_burst(burst.into())
    }

    /// TEST-ONLY compat: construct with an explicit room override. Lets faculty
    /// tests exercise arbitrary rooms without hand-building attributed bursts.
    #[cfg(any(test, feature = "test-fixtures"))]
    pub fn in_room(burst: impl Into<Burst>, room_id: Uuid) -> Self {
        let mut ws = Self::from_burst(burst.into());
        ws.room_id = room_id;
        ws
    }

    /// Construct from an attributed burst — the ONE production constructor.
    /// The room comes from the burst itself (witnessed non-nil at burst
    /// construction), so a workspace whose header renders room A can no longer
    /// be driven in room B or in nil: there is only one room, stated once.
    pub fn from_burst(burst: Burst) -> Self {
        let burst_now = burst.now_ms;
        Self {
            world_state: burst.rendered,
            turns: burst.turns,
            room_updates: burst.room_updates,
            camera: burst.camera,
            said: burst.said,
            room_id: burst.room.as_uuid(),
            activity_room_id: burst.room.as_uuid(),
            cause: burst.cause,
            cycle: CycleId::UNSTAMPED,
            broadcast: Vec::new(),
            attention: TurnAttention::Ambient,
            receipts: Vec::new(),
            workspace_deliverable: false,
            room_affordances: Vec::new(),
            held: Arc::default(),
            in_view: InView::Nothing,
            now_ms: burst_now,
            token_sink: None,
        }
    }

    /// Attach a per-turn token sink for STREAMING the answer (#169). Builder form,
    /// mirroring [`directed`](Self::directed).
    /// `None` stays the default everywhere; the live caller sets `Some` only for a
    /// turn it wants to stream to the room/TTS/avatar. See [`token_sink`](Self::token_sink).
    pub fn with_token_sink(
        mut self,
        sink: Option<tokio::sync::mpsc::UnboundedSender<crate::ai::adapter::GenerationChunk>>,
    ) -> Self {
        self.token_sink = sink;
        self
    }

    /// Mark whether this turn is directed AT the persona (builder form). See
    /// [`directed_at_self`](Self::directed_at_self) — `true` suppresses the silence
    /// escape so a question put to her is not ghosted; `false` keeps silence
    /// first-class for ambient participation.
    pub fn directed(mut self, directed: bool) -> Self {
        self.attention = TurnAttention::for_message(directed, false);
        self
    }

    pub fn with_attention(mut self, attention: TurnAttention) -> Self {
        self.attention = attention;
        self
    }

    /// Whether this message was actually addressed to the persona. Human
    /// opportunity affects scheduling, not this prompt-grounding fact.
    pub fn directed_at_self(&self) -> bool {
        self.attention.is_addressed()
    }

    pub fn workspace_deliverable(mut self, workspace_deliverable: bool) -> Self {
        self.workspace_deliverable = workspace_deliverable;
        self
    }

    /// Stamp the room's authorized verbs (builder form; see
    /// [`room_affordances`](Self::room_affordances)). The cycle calls this once
    /// per tick from the node's experience source.
    pub fn room_affordances(mut self, commands: Vec<String>) -> Self {
        self.room_affordances = commands;
        self
    }

    /// Say what is before her eyes in this turn's room (builder form; see [`in_view`](Self::in_view)).
    pub fn in_view(mut self, in_view: InView) -> Self {
        self.in_view = in_view;
        self
    }

    /// The command names her state puts in her hands beside the room's declared set and her core hands: the moves of
    /// the cards she holds, and the look while a camera is before her. They only add. Each once, in canonical order.
    /// Her view names the look beside every face on a call, and she did not hold it (Sahar on the 5090, 2026-12-29:
    /// asked four times what the camera showed, four tries, no verb to look with).
    pub fn moves(&self) -> Vec<String> {
        let mut moves = self.held.move_commands();
        match self.in_view {
            InView::Nothing => {}
            InView::Camera => {
                let look = <crate::perception::look::LookCommand as crate::sdk_codegen::ActionCommand>::NAME;
                if let Err(at) = moves.binary_search_by(|held| held.as_str().cmp(look)) {
                    moves.insert(at, look.to_owned());
                }
            }
        }
        moves
    }

    /// Stamp her held work for this tick (builder form; see [`held`](Self::held)). The cycle
    /// calls this once per tick from the one read of her board.
    pub fn held_work(mut self, held: super::HeldWork) -> Self {
        self.held = Arc::new(held);
        self
    }

    /// Stamp this workspace with the cycle it represents (builder form). The
    /// cycle loop calls this so every finding collected against it inherits the
    /// frame index — the seam a deferred faculty later reads to know how stale
    /// its own finding is.
    pub fn with_cycle(mut self, cycle: CycleId) -> Self {
        self.cycle = cycle;
        self
    }

    /// The assembled perception a phase-2 (deliberation) faculty conditions on:
    /// every context contribution that won attention this tick, newline-joined.
    /// This is where the persona reads what its perception faculties surfaced —
    /// roster/doctrine grounding, recall hits, and (the proprioception channel)
    /// her view's render of its own recent acts. A deliberation
    /// faculty scans THIS, not the raw `world_state` burst — the burst is the
    /// stimulus, the broadcast is what the mind actually knows going into the
    /// decision. (Replaces the deleted eval-only `[you just acted]` world-state
    /// fold: act-results now reach the mind through working memory, identically
    /// in the live heartbeat and the eval fork.)
    pub fn perceived(&self) -> String {
        self.broadcast
            .iter()
            .map(|c| c.content.as_str())
            .collect::<Vec<_>>()
            .join("\n")
    }

    /// The participation decision that won attention this tick, if any. It is
    /// the highest-salience contribution that carries a [`Decision`] — i.e. the
    /// deliberation faculty's verdict, if it made it into the bounded workspace.
    pub fn decision(&self) -> Option<&Decision> {
        self.winning_verdict().and_then(|c| c.decision.as_ref())
    }

    /// The generation that produced [`decision`](Self::decision): the winning verdict's own
    /// last served receipt (a retry leaves a fault receipt before it). Read from the same
    /// selection as the decision, never from the turn-wide receipts, whose order is
    /// phase-then-faculty. Its tool calls carry it, so a command can bind what she submits to
    /// the turn that made it (card fe8554d2).
    pub fn decision_generation(&self) -> Option<crate::ai::RequestId> {
        self.winning_verdict().and_then(|c| {
            c.receipts
                .iter()
                .rev()
                .find(|r| matches!(r.outcome, crate::ai::provenance::GenerationOutcome::Served { .. }))
                .map(|r| r.submitted_request_id)
        })
    }

    /// The cost of the verdict that won attention this tick — latency + tokens of
    /// the deliberation model call behind the decision. `None` when no verdict
    /// carried metrics (a context-only tick, or a faculty stand-in that did no
    /// generation). Read by the settle loop to accumulate per-task speed/latency.
    pub fn metrics(&self) -> Option<TurnMetrics> {
        self.winning_verdict().and_then(|c| c.metrics)
    }

    /// The single decision-carrying contribution that won attention — the shared
    /// selection both [`decision`](Self::decision) and [`metrics`](Self::metrics)
    /// read from, so they can never disagree about WHICH verdict won.
    pub(super) fn winning_verdict(&self) -> Option<&Contribution> {
        self.broadcast
            .iter()
            .filter(|c| c.decision.is_some())
            .max_by(|a, b| a.salience.total_cmp(&b.salience))
    }

    /// The deliberation FAULT this tick, if the model call FAILED (as opposed to
    /// producing a verdict or a chosen `Pass`). Scans the broadcast for the
    /// highest-salience fault contribution ([`Contribution::deliberation_fault`]).
    /// `Some` means the settle step MUST surface `InferenceFailed` — a failed model
    /// is never a silence. The settle step checks this BEFORE [`decision`], so a
    /// fault can never be read as a `Pass` ([[fallbacks-are-illegal-fail-loud]]).
    /// Every generation THIS TURN dispatched, faults included, in phase-then-faculty
    /// order — see [`Workspace::receipts`], which this returns (card 0d51573a).
    ///
    /// This is the collection credit is traced through. There is no canonical
    /// singular request for a cycle — a turn may dispatch several calls and some may
    /// fail — so a single request id could not represent it, and
    /// [`Workspace::metrics`] aggregates across the cycle and cannot say which call
    /// produced what.
    ///
    /// Faults are INCLUDED deliberately. Filtering to served-only would make a turn
    /// that failed twice and succeeded once indistinguishable from a turn that
    /// succeeded once, and the staged record would then claim cleaner provenance
    /// than the turn actually had.
    ///
    /// Distinct from [`deliberation_fault`](Self::deliberation_fault), which is the
    /// contribution-level verdict failure the settle step turns into
    /// `InferenceFailed`. A turn can have fault RECEIPTS here and no deliberation
    /// fault at all — a retry that failed and then succeeded is exactly that.
    pub fn generation_receipts(
        &self,
    ) -> impl Iterator<Item = &crate::ai::provenance::GenerationReceipt> {
        self.receipts.iter()
    }

    pub fn prompt_capacity_refusal(&self) -> Option<CapacityRefusal> {
        self.broadcast
            .iter()
            .find_map(|c| c.capacity_refusal.clone())
    }

    pub fn deliberation_fault(&self) -> Option<&str> {
        self.broadcast
            .iter()
            .filter(|c| c.fault.is_some())
            .max_by(|a, b| a.salience.total_cmp(&b.salience))
            .and_then(|c| c.fault.as_deref())
    }
}

/// A cognitive faculty — a swappable ML adapter. The brain never knows whether
/// the backend is an LLM, a custom/sentinel-ai-forged specialist, or a
/// composite. Async because backends do real inference/IPC.
#[async_trait]
pub trait Faculty: Send + Sync {
    fn id(&self) -> FacultyId;
    /// Bid into the workspace given the current state. `None` = abstain.
    ///
    /// Called once in the faculty's phase (see [`Faculty::reacts_to_broadcast`]).
    /// Perception faculties see an empty `ws.broadcast` (they react to the raw
    /// world-state); deliberation faculties see the *assembled context* that won
    /// attention in phase 1. A faculty's intelligence is entirely here — the
    /// arbiter only integrates the salience it returns.
    async fn contribute(&self, ws: &Workspace) -> Option<Contribution>;

    /// The faculty's **dependency / phase** in the staged cycle — the reactive
    /// "what do I fire on" declaration (a faculty is a React hook; this is its
    /// dependency array). This is the direct analog of cbar's `needsRealTime()`
    /// bool that split real-time motion from delayed scene understanding: a
    /// *structural* scheduling declaration, **not** a cognition gate.
    ///
    /// - `false` (default) — **perception tier**: reacts to the raw world-state,
    ///   bids in phase 1 (recall, world-model, affect, salience, roster…).
    /// - `true` — **deliberation tier**: reacts to the *assembled broadcast* (the
    ///   context that won attention), bids in phase 2 so it can condition its
    ///   [`Decision`] on what recall/world-model/affect actually surfaced.
    ///
    /// This is what makes "pull relevant memory, *then* decide" expressible: the
    /// decider runs after, over the assembled context — cbar's lines→planes, GWT's
    /// broadcast-then-rebid. It does NOT enumerate faculties or privilege a
    /// decider; any faculty may be either tier.
    fn reacts_to_broadcast(&self) -> bool {
        false
    }
}

/// What the FOCUS LAYER knows about THIS tick beyond the raw bids — the ask, and
/// the situation it's in — so it can streamline the assembled context *for the
/// given ask* instead of dumping everything. This is the "REALLY good hints"
/// seam ([[persona-brain-reactive-cognition]], `docs/cognition/REALLY-GOOD-HINTS.md`):
/// the focuser curates the INPUT context the model reasons over (legitimate
/// attention, exactly what every brain does), it NEVER reads or filters the
/// model's OUTPUT ([[no-hardcoded-heuristics-to-steer-cognition]] — the forbidden
/// move). Borrows the tick's world-state so the hot path copies a pointer, not a
/// string.
pub struct FocusContext<'a> {
    /// The consolidated burst / ask this tick reasoned over (the world-state).
    pub world_state: &'a str,
    /// The situation this tick is in — see [`Situation`].
    pub situation: Situation,
}

/// The situation a tick is in, as a TYPED signal — never inferred by reading the
/// burst text back (that brittle string-matching is the heuristic we forbid). It
/// tells a situation-aware focuser how much context the ask actually needs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Situation {
    /// A fresh ask / new burst: the persona may need fuller standing grounding
    /// (who's here, what the room is for) to decide well. The safe default — when
    /// in doubt, ground more, never less.
    #[default]
    FreshContext,
    /// The last externalized act was a tool run and this tick re-perceives its
    /// result. The persona doesn't need the standing grounding re-dumped — it
    /// needs the result + the affordances for "what next" — so a focuser can drop
    /// re-grounding and tighten the context. Carried from the act→observe loop.
    PostAction,
}
