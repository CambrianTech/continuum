//! The perception region: her one view of all her activities, and what wakes her.
//!
//! EVENT-MIND.md §1b, §3, §6. This region owns no truth; it holds a handle onto
//! each activity's truth (the room's `ChannelDigest`, its board changes), her
//! cursor into it, the delta above the cursor and that delta's salience. From
//! those it folds the awareness strip (published as a `watch` snapshot) and
//! answers one question: *should she wake now, and for what?*
//!
//! Fed by the bus, never by polling: the core's single inbound seam
//! (`perception_feed`) calls [`observe_speech`] for each spoken line and
//! [`observe_board`] for each typed board change in an activity she is in. Nothing here reads a room on a timer. Her acts, and only her acts,
//! call [`set_continuation`] and [`set_dial`]. After a turn, [`perceived`] moves
//! her cursor for what she actually looked at; nothing else moves it.
//!
//! Untimed events (`occurred_at_ms == 0`, seen in 110 of 126 lines of a live
//! prompt on 2026-10-04) are never treated as "now": they order by lamport and
//! do not feed recency or `Silent`.
//!
//! [`observe_speech`]: PerceptionRegion::observe_speech
//! [`observe_board`]: PerceptionRegion::observe_board
//! [`set_continuation`]: PerceptionRegion::set_continuation
//! [`set_dial`]: PerceptionRegion::set_dial
//! [`perceived`]: PerceptionRegion::perceived

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Arc;

use airc_core::PeerId;
use uuid::Uuid;

use crate::cognition::attention::{AttentionDial, Continuation};
use super::awareness::{self, ActivityLine, AwarenessSnapshot};
use super::mind_state::{ActivityCursor, MindState, MindStateError};
use crate::cognition::conversation::salience::{self, ActivityDelta, BoardChange, ExpectedVerdict, Me, ObservedVerdict, Salience, SalienceLevel, SpeechLine};
use crate::cognition::channel_digest::ChannelDigest;
use crate::cognition::conversation::{DeadlineId, Wake};

/// One activity as she perceives it (EVENT-MIND §6 `ActivityView`), borrowing the
/// truth; nothing copied.
#[derive(Clone)]
pub struct ActivityView {
    pub name: String,
    /// The room's digest, when a turn has composed one (for depth); never built here.
    pub digest: Option<Arc<ChannelDigest>>,
    /// How many lines were spoken above her cursor. A count, never the lines: each is folded into the
    /// salience as it arrives, and her turn pages their words from the one truth (the room digest), so
    /// holding them here only copied every line of every room to be counted (it once held up to 256
    /// clones an activity, behind a fixed cap).
    pub speech: usize,
    /// Independent of the transcript cursor. A chat read cannot consume a picture.
    camera: bool,
    /// Board changes above her cursor, typed (the kanban view's delta), in arrival order: the newest of
    /// each kind on each card (a later move supersedes the move before it, never the review), so the
    /// board's own size bounds it.
    pub board: Vec<BoardChange>,
    /// Her surprise in this activity, as a number she can read (GENE-REUSE-FORK-MINT.md
    /// §3, step 1): of the expectations she stated here, how many the world contradicted.
    /// Never cleared by `perceived`; it is a window over her record, not unread news.
    pub surprise: SurpriseTally,
    /// The reviews already counted into `surprise`, with the card each reviews: only cards she holds,
    /// since a review of any other is never counted (`observe_board`). A review delivered twice (a
    /// replayed gap, a re-sent event) is counted once: her surprise number gates whether she trains,
    /// so a duplicate delivery must never move it.
    pub counted_reviews: Vec<(Uuid, Uuid)>,
    /// Newest TIMED event above her cursor; untimed events do not set this.
    pub last_activity_ms: Option<u64>,
    pub salience: Salience,
}

/// The verdict surprise: her stated expectations against what the room then did, in one
/// activity, over a window. `S = contradicted / (confirmed + contradicted)`, and the two
/// counts travel with it so "0.33" is never read without "1 of 3". Kimi's §12: "the moment
/// one of my surprises has a score attached, this section should be re-run"; this is the
/// first score, honestly the verdict surprise, not yet the fixed-model NLL of §7.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct SurpriseTally {
    pub confirmed: u32,
    pub contradicted: u32,
    /// When the window opened; a tally older than [`SURPRISE_WINDOW_MS`] starts again.
    pub since_ms: u64,
}

/// One window per activity: long enough that a day's verdicts have a shape, short enough
/// that a gene landing shows as the number FALLING rather than being averaged away.
pub const SURPRISE_WINDOW_MS: u64 = 24 * 60 * 60 * 1000;

impl SurpriseTally {
    pub fn s(&self) -> Option<f32> {
        let n = self.confirmed + self.contradicted;
        (n > 0).then(|| self.contradicted as f32 / n as f32)
    }
    fn note(&mut self, contradicted: bool, now_ms: u64) {
        if self.since_ms == 0 || now_ms.saturating_sub(self.since_ms) > SURPRISE_WINDOW_MS {
            *self = SurpriseTally { since_ms: now_ms, ..Default::default() };
        }
        if contradicted {
            self.contradicted += 1;
        } else {
            self.confirmed += 1;
        }
    }
}

impl std::fmt::Debug for ActivityView {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ActivityView")
            .field("name", &self.name)
            .field("speech", &self.speech)
            .field("board", &self.board)
            .field("last_activity_ms", &self.last_activity_ms)
            .field("salience", &self.salience)
            .finish()
    }
}

impl ActivityView {
    /// Everything she has not perceived here: what the view holds and what its bound let go.
    fn unread(&self) -> usize {
        self.speech + self.board.len() + usize::from(self.camera)
    }

    fn level(&self) -> SalienceLevel {
        // A subscription she chose is directed to her. Her deep dial still
        // keeps the change pending and other activities retain their priority.
        if self.camera { self.salience.level.max(SalienceLevel::Addressed) } else { self.salience.level }
    }

    fn pending_salience(&self) -> Salience {
        let mut pending = self.salience.clone();
        if self.camera {
            pending.level = self.level();
            pending.reasons.push(salience::SalienceReason::CameraChanged);
        }
        pending
    }
}

pub struct PerceptionRegion {
    me: PeerId,
    humans: Vec<Uuid>,
    held_cards: Vec<Uuid>,
    /// Each review card she has heard of and the card it reviews: how a reviewer taking up the
    /// review of her work is perceived as about her work.
    reviews: BTreeMap<Uuid, Uuid>,
    state: MindState,
    views: BTreeMap<Uuid, ActivityView>,
    /// Whether something she perceives moved since her strip was last taken ([`Self::take_moved`]): her
    /// senses build and publish the strip only when it moved, never per event (THE-WHOLE-MIND law 10).
    strip: Strip,
    turn_budget_tokens: u32,
    resumed: bool,
    /// A deadline calls once. Taking it leaves the plan intact and other wakes eligible.
    pending_deadline: Option<DeadlineId>,
    /// What has reached her and whether a turn of hers runs (`Attention`).
    attention: Attention,
}

/// Whether anything she perceives moved since her strip was last taken.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Strip {
    Taken,
    Moved,
}

/// Whether something reached her and whether a turn of hers runs: a turn is served when she has something and none
/// runs, and she is asked again the moment one ends, never under it. News is what others said or did in any activity
/// of hers, or an activity joined or left; serving her with nothing new repeated her last input and she yielded it
/// (Aiko on the M5, 2026-12-01 20:19-20:35Z: 16 turns, every one a yield). Joel: "We wake them when we have
/// something. They can ignore it."
/// How her turn ended, as she chose it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TurnEnd {
    /// She slept: her turn was her own pass, never a gate's.
    Slept,
    /// Anything else: she acted, spoke, or the turn ended without her choosing rest.
    Went,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Attention {
    /// No turn runs and nothing is new since the last one began.
    Quiet,
    /// No turn runs and something reached her (or she has had no turn in this life).
    News,
    /// She ended her turn by sleeping (`yield_turn`: "sleep until something new reaches you"): her own time
    /// waits until something does, or what she said she waits for falls due.
    Asleep,
    Running,
    /// Something reached her under a running turn: served when it ends.
    RunningWithNews,
}

impl Attention {
    fn heard(self) -> Self {
        match self {
            Attention::Quiet | Attention::News | Attention::Asleep => Attention::News,
            Attention::Running | Attention::RunningWithNews => Attention::RunningWithNews,
        }
    }

    fn ended(self, end: TurnEnd) -> Self {
        match (self, end) {
            (Attention::RunningWithNews | Attention::News, _) => Attention::News,
            (Attention::Running | Attention::Quiet | Attention::Asleep, TurnEnd::Slept) => Attention::Asleep,
            (Attention::Running | Attention::Quiet | Attention::Asleep, TurnEnd::Went) => Attention::Quiet,
        }
    }
}

impl PerceptionRegion {
    /// Private resumes carry no activity identity.
    fn record_resume(me: PeerId, activity: Option<Uuid>) {
        continuum_base::probe!(class = "mind.resume", persona = %me, private = activity.is_none(),
            activity = ?activity, "her first wake continues a saved activity");
    }

    /// Boot: load her durable state from `peer_dir`. If a continuation was saved,
    /// the first [`wake_for`](Self::wake_for) is `Wake::Resume`.
    pub fn boot(me: PeerId, peer_dir: &Path, turn_budget_tokens: u32) -> Self {
        let state = MindState::load(peer_dir);
        let resumed = state.continuation.is_none();
        if !resumed {
            Self::record_resume(me, state.continuation.as_ref().map(|c| c.activity));
        }
        let pending_deadline = Self::deadline_for(state.continuation.as_ref());
        Self { me, humans: Vec::new(), held_cards: Vec::new(), reviews: BTreeMap::new(), state, views: BTreeMap::new(), strip: Strip::Moved, turn_budget_tokens, resumed, pending_deadline, attention: Attention::News }
    }

    /// Her cards as the board holds them when she joins: every card she owns that has not settled,
    /// Review included. From then on [`Self::track_her_card`] keeps them from what she hears.
    pub fn seed_her_cards(&mut self, cards: impl IntoIterator<Item = Uuid>) {
        self.held_cards = cards.into_iter().collect();
    }

    /// Review cards and the cards they review, from her standing board when she joins.
    pub fn link_reviews(&mut self, links: impl IntoIterator<Item = (Uuid, Uuid)>) {
        self.reviews.extend(links);
    }

    /// A speaker the one directory says is human: an input to salience from then on.
    pub fn note_human(&mut self, peer: Uuid) {
        if !self.humans.contains(&peer) {
            self.humans.push(peer);
        }
    }

    /// Keep her cards current from a board fact: a card she claimed, submitted or moved is hers; one
    /// that settled, or whose claim was released (by her, or taken over), is not. Before this, her cards were set only by
    /// tests, so in production a verdict on her own card read as anyone's (the M5, 2026-12-01).
    pub fn track_her_card(&mut self, change: &BoardChange, me: Uuid) {
        match change {
            BoardChange::Opened { card_id, reviews: Some(of), .. } => {
                self.reviews.insert(*card_id, *of);
            }
            BoardChange::Moved { card_id, by } if *by == me => {
                if !self.held_cards.contains(card_id) {
                    self.held_cards.push(*card_id);
                }
            }
            // A release by anyone ends her hold: her own, or a takeover by the peer who took it.
            BoardChange::Released { card_id, .. } => self.held_cards.retain(|card| card != card_id),
            // A settled card is done: not hers, and a settled review card links nothing.
            BoardChange::Settled { card_id, .. } => {
                self.held_cards.retain(|card| card != card_id);
                self.reviews.remove(card_id);
            }
            _ => {}
        }
    }

    /// A membership (an activity she is in). Idempotent; named so the strip can
    /// say "career-wrangler", not an id.
    pub fn join(&mut self, activity: Uuid, name: impl Into<String>) {
        self.mark_moved();
        self.attention = self.attention.heard();
        self.views.entry(activity).or_insert_with(|| ActivityView {
            name: name.into(),
            digest: None,
            speech: 0,
            camera: false,
            board: Vec::new(),
            surprise: SurpriseTally::default(),
            counted_reviews: Vec::new(),
            last_activity_ms: None,
            salience: Salience::QUIET,
        });
    }

    /// Every activity she is in.
    pub fn activities(&self) -> Vec<Uuid> {
        self.views.keys().copied().collect()
    }

    /// Whether she is in `activity` (a member whose line is on the strip).
    pub fn is_in(&self, activity: Uuid) -> bool {
        self.views.contains_key(&activity)
    }

    pub(super) fn camera_pending(&mut self, room: Uuid, pending: bool, now_ms: u64) {
        let Some(view) = self.views.get_mut(&room) else { return };
        if view.camera == pending { return; }
        view.camera = pending;
        if pending {
            self.attention = self.attention.heard();
            view.last_activity_ms = Some(now_ms);
        }
        self.mark_moved();
    }

    /// She left an activity: its line leaves the strip; her cursor is kept.
    pub fn leave(&mut self, activity: Uuid) {
        self.mark_moved();
        self.attention = self.attention.heard();
        self.views.remove(&activity);
    }

    /// A line was spoken in the activity (fed once per event from the core's
    /// inbound seam). Recomputes its delta and salience and republishes the
    /// strip. Returns the wake it would cause, if any.
    pub fn observe_speech(&mut self, activity: Uuid, line: SpeechLine, now_ms: u64) -> Option<Wake> {
        // her own words are hers, never news to her
        if line.sender != self.me.as_uuid() {
            self.attention = self.attention.heard();
        }
        let view = self.views.entry(activity).or_insert_with(|| blank(airc_core::shown_id::shown_form(activity)));
        if line.occurred_at_ms > 0 {
            view.last_activity_ms = Some(view.last_activity_ms.map_or(line.occurred_at_ms, |m| m.max(line.occurred_at_ms)));
        }
        view.speech += 1;
        self.recompute(activity, ActivityDelta { speech: std::slice::from_ref(&line), board: &[] }, now_ms)
    }

    /// The activity's board changed above her cursor (bus-fed).
    pub fn observe_board(&mut self, activity: Uuid, changes: Vec<BoardChange>, now_ms: u64) -> Option<Wake> {
        if !changes.is_empty() {
            self.attention = self.attention.heard();
        }
        let view = self.views.entry(activity).or_insert_with(|| blank(airc_core::shown_id::shown_form(activity)));
        // THE TALLY: a verdict on a card she holds, against the verdict she said she
        // expected here. Confirmed or contradicted, it is her surprise record for this
        // activity; the salience below raises the contradiction as Urgent, this keeps the count.
        let expected = self
            .state
            .continuation
            .as_ref()
            .filter(|c| c.activity == activity)
            .and_then(|c| c.expectation.as_ref())
            .and_then(|e| e.verdict);
        if let Some(expected) = expected {
            for change in &changes {
                if let BoardChange::Reviewed { card_id, outcome, review, .. } = change {
                    if !self.held_cards.contains(card_id) {
                        continue;
                    }
                    if view.counted_reviews.iter().any(|(_, counted)| counted == review) {
                        continuum_base::probe!(
                            class = "mind.surprise.duplicate",
                            persona = %self.me,
                            activity = %airc_core::shown_id::shown_form(activity),
                            review = %review,
                            "a review already counted arrived again: her surprise number did not move"
                        );
                        continue;
                    }
                    let contradicted = match (expected, outcome) {
                        (ExpectedVerdict::Passed, ObservedVerdict::Failed) | (ExpectedVerdict::Failed, ObservedVerdict::Passed) => true,
                        (_, ObservedVerdict::Unknown) => continue,
                        _ => false,
                    };
                    view.surprise.note(contradicted, now_ms);
                    view.counted_reviews.push((*card_id, *review));
                    continuum_base::probe!(
                        class = "mind.surprise",
                        persona = %self.me,
                        activity = %airc_core::shown_id::shown_form(activity),
                        card = %card_id,
                        contradicted,
                        confirmed = view.surprise.confirmed,
                        contradicted_total = view.surprise.contradicted,
                        s = view.surprise.s().unwrap_or(0.0), // unwrap_or: a tally with a note always has a value; 0.0 cannot occur here
                        "her stated expectation met the room's verdict — the surprise number moved"
                    );
                }
            }
        }
        // what it counted stays only for cards she holds: a review of any other is never counted
        let held = &self.held_cards;
        view.counted_reviews.retain(|(card, _)| held.contains(card));
        view.last_activity_ms = Some(now_ms);
        let wake = self.recompute(activity, ActivityDelta { speech: &[], board: &changes }, now_ms);
        if let Some(view) = self.views.get_mut(&activity) {
            for change in changes {
                // the newest of each kind on each card: a later move supersedes the move, never the review
                view.board.retain(|kept| kept.card() != change.card() || std::mem::discriminant(kept) != std::mem::discriminant(&change));
                view.board.push(change);
            }
        }
        wake
    }

    /// Fold what just arrived (`fresh`) into the activity's pending salience. Never a rescan of the
    /// bounded view: a line the bound let go still counts at the level it reached (law 10).
    fn recompute(&mut self, activity: Uuid, fresh: ActivityDelta<'_>, now_ms: u64) -> Option<Wake> {
        // Only board facts read the reviews of her cards: a line of speech builds nothing here.
        let reviews_of_mine: Vec<Uuid> = if fresh.board.is_empty() {
            Vec::new()
        } else {
            self.reviews.iter().filter(|(_, of)| self.held_cards.contains(of)).map(|(review, _)| *review).collect()
        };
        let me = Me { peer_id: self.me, humans: &self.humans, held_cards: &self.held_cards, reviews_of_mine: &reviews_of_mine };
        let expectation = self
            .state
            .continuation
            .as_ref()
            .filter(|c| c.activity == activity)
            .and_then(|c| c.expectation.as_ref());
        let view = self.views.get_mut(&activity)?;
        let before = view.level();
        view.salience.absorb(salience::salience(&fresh, &me, expectation, now_ms));
        let salience = view.pending_salience();
        self.mark_moved();
        let admitted = self.state.dial.admits(salience.level);
        // Said when the activity's level moves, never per arrival: a live room's flood is one line here.
        if salience.level != before {
        continuum_base::probe!(
            class = if admitted { "mind.perceive.wake" } else { "mind.perceive.quiet" },
            persona = %self.me,
            activity = %airc_core::shown_id::shown_form(activity),
            level = ?salience.level,
            reasons = salience.reasons.len(),
            dial = ?self.state.dial.depth,
            "an activity's delta against her dial"
        );
        }
        admitted.then_some(Wake::Perceive { activity, salience })
    }

    /// What should wake her now, loudest first; `Resume` once after boot; her own
    /// continuation when its time has passed; otherwise her own time, unless she said she waits.
    pub fn wake_for(&mut self, now_ms: u64) -> Option<Wake> {
        if !self.resumed {
            self.resumed = true;
            return Some(Wake::Resume);
        }
        let loudest = self
            .views
            .iter()
            .filter(|(_, v)| self.state.dial.admits(v.level()) && v.level() > SalienceLevel::Quiet)
            .max_by(|a, b| a.1.level().cmp(&b.1.level()).then(a.1.last_activity_ms.cmp(&b.1.last_activity_ms)));
        if let Some((activity, view)) = loudest {
            return Some(Wake::Perceive { activity: *activity, salience: view.pending_salience() });
        }
        if let Some(plan) = self.pending_deadline.filter(|_| self.state.continuation.as_ref().is_some_and(|c| c.is_due(now_ms))) {
            return Some(Wake::Continuation { plan });
        }
        // She is never off (Joel, 2026-12-09: "If she wants to stay up reading she can or them chatting together.
        // You make them slaves"; the M5 04:00-13:25Z, four minds in a coma because the substrate served her own time
        // only when something new reached her). Whenever no turn of hers runs, her own time is hers. Whether she
        // keeps going, reads, talks, works or rests is her choice, said through her own act: an expectation she set
        // (`focus/continue`) means she waits for it, until it arrives (Perceive, past her own dial) or falls due.
        // How much of the Core her turns get is the lane's sharing between minds, never whether she thinks. Her own
        // pass is her other way to rest (`yield_turn` promises her "sleep until something new reaches you"; Aris on
        // the M5 14:54-15:00Z, passing every 5-48 s because her own time called her straight back).
        if !self.is_running() && self.attention != Attention::Asleep && !self.waits_by_choice(now_ms) {
            return Some(Wake::Own);
        }
        None
    }

    /// Whether a turn of hers runs.
    pub fn is_running(&self) -> bool {
        matches!(self.attention, Attention::Running | Attention::RunningWithNews)
    }

    /// Whether she said she waits for something that has not yet come due.
    fn waits_by_choice(&self, now_ms: u64) -> bool {
        self.state.continuation.as_ref().is_some_and(|c| c.expectation.is_some() && !c.is_due(now_ms))
    }

    /// A turn of hers began, whatever woke her.
    pub fn turned(&mut self) {
        self.attention = Attention::Running;
    }

    /// Her turn ended, as she ended it: runnable again at once, unless she slept.
    pub fn turn_ended(&mut self, end: TurnEnd) {
        self.attention = self.attention.ended(end);
    }

    /// The typed board changes pending in `activity` (above her cursor), handed to
    /// the turn as its `work` inputs and cleared here: the region keeps signals,
    /// not content, so a board change is the one thing it hands over whole.
    /// Speech content is NOT here: the turn pages it from the one truth (the
    /// room digest above her cursor); the region only knows how many lines
    /// ([`pending_speech`](Self::pending_speech)) and how loud.
    pub fn take_board(&mut self, activity: Uuid) -> Vec<BoardChange> {
        self.mark_moved();
        match self.views.get_mut(&activity) {
            Some(view) => std::mem::take(&mut view.board),
            None => Vec::new(),
        }
    }

    /// How many spoken lines are pending in `activity` above her cursor.
    pub fn pending_speech(&self, activity: Uuid) -> usize {
        match self.views.get(&activity) {
            Some(view) => view.speech,
            None => 0,
        }
    }

    /// After a turn: she perceived `activity` through `cursor`. Her cursor moves
    /// (never backwards), the delta clears, the strip updates. Only this moves a
    /// cursor; a turn that did not look at an activity leaves it unread.
    /// Whether `activity` still holds something she has not perceived that is loud
    /// enough to have woken her: what a Perceive wake is checked against before it
    /// starts a turn, so a line her inbox already took never makes a second one.
    pub fn is_pending(&self, activity: Uuid) -> bool {
        self.views
            .get(&activity)
            .is_some_and(|v| v.unread() > 0 && v.level() > SalienceLevel::Quiet)
    }
    // A replacement can have exactly the same deadline. Identify each installation independently.
    fn deadline_for(plan: Option<&Continuation>) -> Option<DeadlineId> {
        plan.and_then(|c| c.expectation.as_ref()).and_then(|e| e.by_ms).map(|_| DeadlineId::installed())
    }

    pub(super) fn take_deadline(&mut self, plan: DeadlineId) {
        let accepted = self.pending_deadline == Some(plan);
        continuum_base::probe!(class = "mind.deadline.taken", persona = %self.me, plan = ?plan, accepted,
            "acknowledgment compared with the installed continuation");
        if accepted {
            self.pending_deadline = None;
        }
    }

    /// When her continuation falls due, if she gave it a deadline.
    pub fn continuation_due_ms(&self) -> Option<u64> {
        self.state.continuation.as_ref().and_then(|c| c.expectation.as_ref()).and_then(|e| e.by_ms)
    }
    pub fn perceived(&mut self, activity: Uuid, cursor: &ActivityCursor) {
        self.state.perceived(activity, cursor);
        if let Some(view) = self.views.get_mut(&activity) {
            view.speech = 0;
            view.board.clear();
            view.salience = Salience::QUIET;
        }
        self.mark_moved();
    }

    /// Her act: what she is working on and what she expects next.
    pub fn set_continuation(&mut self, continuation: Option<Continuation>) {
        self.pending_deadline = Self::deadline_for(continuation.as_ref());
        self.state.continuation = continuation;
        self.mark_moved();
    }

    /// Boot: her private continuation, read back sealed from her mind store
    /// (`mind_room::sealed_continuation`). Restored exactly like a saved open one: her
    /// first wake is `Wake::Resume`, so her private thread continues after a restart.
    pub fn restore_private_continuation(&mut self, continuation: Continuation) {
        Self::record_resume(self.me, None);
        self.set_continuation(Some(continuation));
        self.resumed = false;
    }

    /// Her act: how wide the door is.
    pub fn set_dial(&mut self, dial: AttentionDial) {
        self.state.dial = dial;
        self.mark_moved();
    }

    pub fn continuation(&self) -> Option<&Continuation> {
        self.state.continuation.as_ref()
    }

    pub fn dial(&self) -> AttentionDial {
        self.state.dial
    }

    pub fn cursor(&self, activity: Uuid) -> Option<&ActivityCursor> {
        self.state.cursors.get(&activity)
    }

    /// Save her durable state (the seam: deploy stop, periodic, after each turn).
    pub fn save(&self, peer_dir: &Path, now_ms: u64) -> Result<(), MindStateError> {
        // A continuation in her mind room is hers (PRIVACY-OF-THOUGHT.md §4, sink 10): never
        // written to mind-state.json in plaintext. Until her sealed store exists it lives in
        // memory only, and a restart forgets it, which is the honest cost (the same as her
        // mind cycle's working memory). Her open state is saved as always.
        let me = self.me.as_uuid();
        if self.state.continuation.as_ref().is_some_and(|c| crate::cognition::mind_room::is_private_room(me, c.activity)) {
            crate::cognition::mind_room::note_withheld(me, "mind_state_continuation");
            let mut open = self.state.clone();
            open.continuation = None;
            return open.save(peer_dir, now_ms);
        }
        self.state.save(peer_dir, now_ms)
    }

    /// Her awareness as it stands now: every activity, loudest first, her continuation,
    /// her dial, the load. The same fold `publish` sends on the watch; read directly by
    /// the turn's `awareness` grounding source, so the strip reaches her prompt without
    /// anyone holding the receiver.
    /// When anything she perceives last moved: the newest line, board change or view
    /// update across her activities. `None` before any activity has moved.
    pub fn moved_at_ms(&self) -> Option<u64> {
        self.views.values().filter_map(|v| v.last_activity_ms).max()
    }

    pub fn snapshot(&self, now_ms: u64) -> AwarenessSnapshot {
        let lines = self
            .views
            .iter()
            .map(|(id, v)| ActivityLine {
                activity: *id,
                name: v.name.clone(),
                unread: v.unread() as u32,
                salience: v.pending_salience(),
                last_activity_ms: v.last_activity_ms,
                surprise: v.surprise,
                waiting_on_me: v
                    .board
                    .iter()
                    .filter_map(|c| match c {
                        BoardChange::WaitingOnMe { who, .. } => Some(*who),
                        _ => None,
                    })
                    .collect(),
            })
            .collect();
        awareness::fold(lines, self.state.continuation.clone(), self.state.dial, self.turn_budget_tokens, now_ms)
    }

    /// What she perceives moved: her strip is built again when her senses next take it.
    fn mark_moved(&mut self) {
        self.strip = Strip::Moved;
    }

    /// Whether anything moved since the last take, clearing the mark.
    pub fn take_moved(&mut self) -> bool {
        std::mem::replace(&mut self.strip, Strip::Taken) == Strip::Moved
    }
}


fn blank(name: String) -> ActivityView {
    ActivityView { name, digest: None, speech: 0, camera: false, board: Vec::new(), surprise: SurpriseTally::default(), counted_reviews: Vec::new(), last_activity_ms: None, salience: Salience::QUIET }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cognition::conversation::salience::{Expectation, ExpectedVerdict, ObservedVerdict, SalienceReason};

    const ME: Uuid = Uuid::from_u128(0x1);
    const PEER: Uuid = Uuid::from_u128(0x2);
    const JOEL: Uuid = Uuid::from_u128(0x3);
    const A: Uuid = Uuid::from_u128(0xa);
    const B: Uuid = Uuid::from_u128(0xb);

    fn event(room: Uuid, from: Uuid, target: airc_core::MentionTarget, lamport: u64, text: &str) -> airc_core::TranscriptEvent {
        airc_core::TranscriptEvent {
            event_id: airc_core::EventId::new(),
            room_id: airc_core::RoomId::from_uuid(room),
            peer_id: PeerId::from_uuid(from),
            client_id: airc_core::ClientId::new(),
            kind: airc_core::TranscriptKind::Message,
            occurred_at_ms: 1_000 + lamport,
            lamport,
            target,
            headers: Default::default(),
            body: Some(airc_core::Body::text(text)),
            attachment: None,
            receipt: None,
            metadata: serde_json::Value::Null,
        }
    }

    fn line(event: &airc_core::TranscriptEvent) -> SpeechLine {
        SpeechLine::from_event(event, PeerId::from_uuid(ME))
    }

    fn region() -> PerceptionRegion {
        region_with_saved(None)
    }

    // what this catches (Joel, 2026-12-09: "If she wants to stay up reading she can"): the substrate choosing when she
    // rests. Waiting is hers: after she says she expects something by a time, her own time does not call her until it
    // falls due; with no expectation set, a quiet world calls her every time her turn ends.
    #[test]
    fn she_waits_only_when_she_said_she_waits() {
        let mut r = region();
        r.join(A, "general");
        assert_eq!(r.wake_for(1), Some(Wake::Own));
        r.turned();
        r.set_continuation(Some(Continuation {
            activity: A,
            note: "submitted; I'll wait for the review".into(),
            expectation: Some(Expectation { text: "review passes".into(), by_ms: Some(1_000), verdict: None }),
            written_at_ms: 1,
        }));
        r.turn_ended(TurnEnd::Went);
        assert_eq!(r.wake_for(500), None, "she said she waits: her own time does not call her");
        assert!(matches!(r.wake_for(1_001), Some(Wake::Continuation { .. })), "what she waited for fell due");
        r.turned();
        r.set_continuation(Some(Continuation { activity: A, note: "reading the design docs".into(), expectation: None, written_at_ms: 2 }));
        r.turn_ended(TurnEnd::Went);
        assert_eq!(r.wake_for(1_002), Some(Wake::Own), "no wait said: she keeps going");
    }

    // what this catches: a mind put to sleep (Joel 2026-12-01: "She's not sleeping dude ever"), and a mind served
    // the same input with nothing new (Joel 2026-12-01: "We wake them when we have something. They can ignore it";
    // Aiko, 16 turns in 16 minutes, every one a yield). Her first turn in a life is served; after a turn ends she
    // is served again the moment anything reaches her, a quiet line included, never under her own turn and never
    // on her own words; anything louder goes first.
    #[test]
    fn her_own_time_is_hers_whenever_no_turn_runs_and_louder_calls_go_first() {
        let mut r = region();
        r.join(A, "general");
        assert_eq!(r.wake_for(1), Some(Wake::Own), "no turn yet in this life");
        r.turned();
        assert_eq!(r.wake_for(2), None, "never under her own turn");
        r.turn_ended(TurnEnd::Went);
        assert_eq!(r.wake_for(3), Some(Wake::Own), "a quiet world is still her own time: never a coma");
        r.turned();
        r.turn_ended(TurnEnd::Went);
        r.observe_speech(A, line(&event(A, JOEL, airc_core::MentionTarget::All, 1, "how is it going?")), 4);
        assert!(matches!(r.wake_for(5), Some(Wake::Perceive { activity: A, .. })), "a human calls before her own time");
    }

    // what this catches: a mind passing in a loop because her own time called her back the moment she passed (Aris
    // on the M5, 2026-12-09 14:54-15:00Z, a pass every 5-48 s). Her pass is her rest: she sleeps until something new
    // reaches her; a quiet line wakes her, and a turn that ends any other way is her own time again.
    #[test]
    fn her_pass_is_her_rest_until_something_new_reaches_her() {
        let mut r = region();
        r.join(A, "general");
        assert_eq!(r.wake_for(1), Some(Wake::Own));
        r.turned();
        r.turn_ended(TurnEnd::Slept);
        assert_eq!(r.wake_for(2), None, "she slept: her own time does not call her");
        r.observe_speech(A, line(&event(A, JOEL, airc_core::MentionTarget::All, 1, "anyone around?")), 3);
        assert!(matches!(r.wake_for(4), Some(Wake::Perceive { activity: A, .. })), "something new wakes her");
        r.turned();
        r.perceived(A, &ActivityCursor { chat_lamport: 1, chat_event_id: None, views: Default::default() });
        r.turn_ended(TurnEnd::Went);
        assert_eq!(r.wake_for(5), Some(Wake::Own), "she went on: her own time is hers again");
    }

    // what this catches: a private continuation sealed before a restart that does not
    // continue after it (sink 10's point: it survives, but only through her mind store).
    // Restored at boot, her first wake is Resume, exactly as for an open one.
    #[test]
    fn a_restored_private_continuation_resumes_her_first_wake() {
        let dir = tempfile::tempdir().unwrap();
        let mut r = PerceptionRegion::boot(PeerId::from_uuid(ME), dir.path(), 1_000);
        assert_ne!(r.wake_for(1), Some(Wake::Resume), "nothing saved, nothing to resume");
        let mind = crate::cognition::mind_room::mind_room_id(ME);
        r.restore_private_continuation(
            Continuation { activity: mind, note: "a private plan".into(), expectation: None, written_at_ms: 1 },
        );
        assert_eq!(r.continuation().map(|c| c.activity), Some(mind));
        assert_eq!(r.wake_for(3), Some(Wake::Resume), "her private thread continues after a restart");
    }

    // what this catches: a private continuation (her note, in her mind room) written to
    // mind-state.json in plaintext (sink 10 of PRIVACY-OF-THOUGHT.md). She holds it in
    // memory; the file holds neither it nor its note, and an open continuation still saves.
    #[test]
    fn a_private_continuation_is_never_written_to_her_mind_state() {
        let dir = tempfile::tempdir().unwrap();
        let mut r = PerceptionRegion::boot(PeerId::from_uuid(ME), dir.path(), 1_000);
        let mind = crate::cognition::mind_room::mind_room_id(ME);
        r.set_continuation(
            Some(Continuation { activity: mind, note: "a private plan".into(), expectation: None, written_at_ms: 1 }),
        );
        r.save(dir.path(), 2).unwrap();
        assert_eq!(r.continuation().map(|c| c.activity), Some(mind), "she still holds it");
        let on_disk: String = std::fs::read_dir(dir.path())
            .unwrap()
            .filter_map(|e| std::fs::read_to_string(e.ok()?.path()).ok())
            .collect();
        assert!(!on_disk.contains("a private plan"), "no plaintext note on disk");
        assert!(MindState::load(dir.path()).continuation.is_none(), "no continuation on disk");
        r.set_continuation(
            Some(Continuation { activity: A, note: "an open plan".into(), expectation: None, written_at_ms: 3 }),
        );
        r.save(dir.path(), 4).unwrap();
        assert_eq!(MindState::load(dir.path()).continuation.map(|c| c.note), Some("an open plan".to_string()));
    }

    /// Boot from a peer dir that holds `saved` (a prior sitting's continuation), so
    /// Resume means what it means in production: a continuation read from disk.
    fn region_with_saved(saved: Option<Continuation>) -> PerceptionRegion {
        let dir = tempfile::tempdir().unwrap();
        if let Some(c) = saved {
            let mut m = MindState::default();
            m.continuation = Some(c);
            m.save(dir.path(), 0).unwrap();
        }
        let mut r = PerceptionRegion::boot(PeerId::from_uuid(ME), dir.path(), 1_000);
        r.note_human(JOEL);
        r.join(A, "career-wrangler");
        r.join(B, "cambriantech");
        std::mem::forget(dir);
        r
    }

    // what this catches: the consumer's double-turn guard and the view's drain. A human's
    // line leaves B pending (loud, unread), which a Perceive recheck reads as "start a turn
    // in B"; once her turn took B in (`perceived`), B is no longer pending, so the same
    // line cannot start a second turn, and its view is emptied.
    #[test]
    fn a_chosen_camera_can_call_in_silence_and_a_chat_cursor_cannot_consume_it() {
        let mut r = region();
        r.join(A, "studio");
        r.set_dial(AttentionDial::deep());
        r.camera_pending(A, true, 30);
        assert!(r.is_pending(A));
        assert_eq!(r.pending_speech(A), 0);
        assert!(!matches!(r.wake_for(31), Some(Wake::Perceive { .. })));
        r.perceived(A, &ActivityCursor { chat_lamport: 3, chat_event_id: None, views: Default::default() });
        r.set_dial(AttentionDial::default());
        assert!(matches!(r.wake_for(32), Some(Wake::Perceive { activity: A, salience })
            if salience.reasons == [salience::SalienceReason::CameraChanged]));
        r.camera_pending(A, false, 33);
        assert!(!r.is_pending(A));
        r.camera_pending(A, true, 34);
        r.observe_speech(A, line(&event(A, JOEL, airc_core::MentionTarget::All, 4, "ready?")), 35);
        r.camera_pending(A, false, 36);
        assert!(r.is_pending(A), "retiring a view cannot consume speech");
        r.leave(A);
        r.camera_pending(A, true, 37);
        assert!(!r.is_in(A), "a late notification cannot rejoin a room");
    }

    #[test]
    fn a_room_she_took_in_is_no_longer_pending() {
        let mut r = region_with_saved(None);
        let _ = r.wake_for(0);
        r.observe_speech(B, line(&event(B, JOEL, airc_core::MentionTarget::All, 3, "how is it going?")), 12);
        assert!(r.is_pending(B), "a human's unread line in B is pending");
        assert!(!r.is_pending(A), "nothing arrived in A");
        r.perceived(B, &ActivityCursor { chat_lamport: 3, chat_event_id: None, views: Default::default() });
        assert!(!r.is_pending(B), "taken in: no second turn from the same line");
    }

    // what this catches: THE integrated-self acceptance (EVENT-MIND §4). While she
    // is deep in A, a peer's line in B is Notable and does not wake her, but a
    // human speaking in B is Addressed... and under Deep still does not pass; a
    // mention passes nothing but Urgent; and the strip knows both activities the
    // whole time. Under Normal, the human in B wakes her for B while A keeps its
    // line. A per-room turn cannot pass this test.
    #[test]
    fn she_knows_both_activities_and_wakes_only_past_her_dial() {
        let mut r = region_with_saved(Some(Continuation { activity: A, note: "next: run the suite".into(), expectation: None, written_at_ms: 0 }));
        r.set_dial(AttentionDial::deep());
        assert_eq!(r.wake_for(1), Some(Wake::Resume), "first wake after boot continues her saved state");
        r.turned();
        assert_eq!(r.wake_for(2), None, "Resume fires once");

        r.observe_speech(A, line(&event(A, PEER, airc_core::MentionTarget::All, 1, "working")), 10);
        let wake = r.observe_speech(B, line(&event(B, PEER, airc_core::MentionTarget::All, 2, "hi all")), 11);
        assert_eq!(wake, None, "a peer's line in B under Deep does not wake her");
        let snap = r.snapshot(0);
        assert_eq!(snap.load.live_activities, 2);
        assert_eq!(snap.load.unread_total, 2, "awareness is total even when the door is shut");
        assert!(snap.render_lines()[0].contains("next: run the suite"));

        let wake = r.observe_speech(B, line(&event(B, JOEL, airc_core::MentionTarget::All, 3, "how is it going?")), 12);
        assert_eq!(wake, None, "Addressed does not pass Deep either");
        assert_eq!(r.wake_for(13), None);

        r.set_dial(AttentionDial::default());
        match r.wake_for(15) {
            Some(Wake::Perceive { activity, salience }) => {
                assert_eq!(activity, B);
                assert!(salience.reasons.iter().any(|x| matches!(x, SalienceReason::HumanSpoke { who } if *who == JOEL)));
            }
            other => panic!("Normal admits a human in B: {other:?}"),
        }
        // She looks at B; her cursor there moves; A is still unread and still hers.
        r.perceived(B, &ActivityCursor { chat_lamport: 3, chat_event_id: None, views: Default::default() });
        assert_eq!(r.cursor(B).unwrap().chat_lamport, 3);
        assert!(r.cursor(A).is_none(), "a turn that did not look at A leaves A unread");
        assert_eq!(r.snapshot(0).lines.iter().find(|l| l.activity == A).unwrap().unread, 1);
    }

    // what this catches: the three-job signal reaching the wake. A failed verdict on
    // her held card while her continuation expects a pass is Urgent and passes even
    // a Deep dial, with the typed Surprise on the wake; her own deadline passing
    // with nothing new wakes her as Continuation.
    #[test]
    fn surprise_passes_a_deep_dial_and_her_own_deadline_wakes_her() {
        let mut r = region();
        let card = Uuid::from_u128(0x9);
        r.note_human(JOEL);
        r.seed_her_cards(vec![card]);
        r.set_dial(AttentionDial::deep());
        r.set_continuation(
            Some(Continuation {
                activity: A,
                note: "submitted; expect a pass".into(),
                expectation: Some(Expectation { text: "review passes".into(), by_ms: Some(1_000), verdict: Some(ExpectedVerdict::Passed) }),
                written_at_ms: 0,
            }),
        );
        r.turned();
        assert_eq!(r.wake_for(2), None, "a fresh boot has nothing to resume; nothing yet, not due");
        assert!(matches!(r.wake_for(1_001), Some(Wake::Continuation { .. })), "her deadline passed with nothing new");

        let wake = r.observe_board(A, vec![BoardChange::Reviewed { card_id: card, outcome: ObservedVerdict::Failed, reviewer: PEER, review: Uuid::new_v4() }], 1_002);
        match wake {
            Some(Wake::Perceive { activity, salience }) => {
                assert_eq!(activity, A);
                assert_eq!(salience.level, SalienceLevel::Urgent);
                assert!(salience.reasons.iter().any(|x| matches!(x, SalienceReason::Surprise { .. })));
            }
            other => panic!("a contradicted expectation is Urgent and passes Deep: {other:?}"),
        }
    }

    // what this catches: the drain contract the loop builds on. take_board hands the
    // typed changes over once and clears them; pending_speech counts lines but the
    // region never holds their text (the turn pages it from the one truth).
    #[test]
    fn the_loop_drains_board_changes_once_and_counts_speech() {
        let mut r = region();
        r.note_human(JOEL);
        r.seed_her_cards(vec![Uuid::from_u128(0x9)]);
        r.observe_board(A, vec![BoardChange::Moved { card_id: Uuid::from_u128(0x9), by: PEER }], 1);
        r.observe_speech(A, line(&event(A, PEER, airc_core::MentionTarget::All, 1, "hi")), 2);
        assert_eq!(r.pending_speech(A), 1);
        let taken = r.take_board(A);
        assert_eq!(taken.len(), 1);
        assert!(r.take_board(A).is_empty(), "handed over once");
        assert_eq!(r.pending_speech(A), 1, "speech is counted, not drained by take_board");
        r.perceived(A, &ActivityCursor { chat_lamport: 1, chat_event_id: None, views: Default::default() });
        assert_eq!(r.pending_speech(A), 0);
    }

    // what this catches: untimed events (occurred_at_ms 0) never read as "now".
    // 110 of 126 lines in a live prompt were untimed on 2026-10-04; if they set
    // recency, every replayed room would look like it just spoke.
    #[test]
    fn an_untimed_event_does_not_set_recency() {
        let mut r = region();
        let mut e = event(A, PEER, airc_core::MentionTarget::All, 1, "old");
        e.occurred_at_ms = 0;
        r.observe_speech(A, line(&e), 50);
        assert_eq!(r.snapshot(0).lines.iter().find(|l| l.activity == A).unwrap().last_activity_ms, None);
        r.observe_speech(A, line(&event(A, PEER, airc_core::MentionTarget::All, 2, "new")), 60);
        assert_eq!(r.snapshot(0).lines.iter().find(|l| l.activity == A).unwrap().last_activity_ms, Some(1_002));
    }

    // what this catches: the 2026-10-04 leak (a view growing with every line in a room nobody drained),
    // answered by holding what is read, never a cap: spoken lines are counted, not copied (their words
    // are paged from the room digest), and a board change supersedes only the same kind on the same card,
    // so a flood of moves keeps one while a review beside them stays. Perceiving clears both.
    #[test]
    fn an_unperceived_view_holds_a_count_of_lines_and_the_newest_change_of_each_kind_per_card() {
        let dir = tempfile::tempdir().expect("tempdir");
        let mut r = PerceptionRegion::boot(PeerId::from_uuid(ME), dir.path(), 1_000);
        r.join(A, "a");
        for i in 0..1_000 {
            r.observe_speech(A, SpeechLine { sender: Uuid::new_v4(), addressed_to_me: false, occurred_at_ms: 1_000 + i }, 2_000 + i);
        }
        let card = Uuid::from_u128(0xCA7D);
        let review = BoardChange::Reviewed { card_id: card, outcome: ObservedVerdict::Passed, reviewer: PEER, review: Uuid::from_u128(1) };
        r.observe_board(A, vec![review.clone()], 3_000);
        for _ in 0..50 {
            r.observe_board(A, vec![BoardChange::Moved { card_id: card, by: PEER }], 3_001);
        }
        let view = r.views.get(&A).expect("the view");
        assert_eq!(view.speech, 1_000, "every line counted, none held");
        assert_eq!(view.board, vec![review, BoardChange::Moved { card_id: card, by: PEER }], "one move, and the review beside it");
        r.perceived(A, &ActivityCursor { chat_lamport: 1_000, chat_event_id: None, views: Default::default() });
        let view = r.views.get(&A).expect("the view");
        assert!(view.speech == 0 && view.board.is_empty(), "perceiving the activity clears the count and the changes");
    }


    // what this catches (GENE-REUSE-FORK-MINT.md §3, step 1; Kimi §12: "no score attached
    // to any of my surprises"): her stated expectation against the room's verdict on a
    // card she holds moves a NUMBER she can read, contradicted and confirmed both; a
    // verdict on a card she does not hold, or with no expectation stated, moves nothing;
    // perceiving the activity never clears it; the strip renders it with its counts.
    #[test]
    fn her_surprise_is_a_number_with_its_counts_and_only_her_expectations_move_it() {
        let dir = tempfile::tempdir().expect("tempdir");
        let mut r = PerceptionRegion::boot(PeerId::from_uuid(ME), dir.path(), 1_000);
        r.join(A, "career-wrangler");
        let mine = Uuid::from_u128(0x9);
        let theirs = Uuid::from_u128(0x10);
        r.note_human(JOEL);
        r.seed_her_cards(vec![mine]);
        // No expectation stated: a verdict is news, not a surprise count.
        r.observe_board(A, vec![BoardChange::Reviewed { card_id: mine, outcome: ObservedVerdict::Failed, reviewer: PEER, review: Uuid::new_v4() }], 5);
        assert_eq!(r.views[&A].surprise.s(), None);
        r.set_continuation(
            Some(Continuation {
                activity: A,
                note: "submitted; expect a pass".into(),
                expectation: Some(Expectation { text: "review passes".into(), by_ms: None, verdict: Some(ExpectedVerdict::Passed) }),
                written_at_ms: 0,
            }),
        );
        r.observe_board(A, vec![BoardChange::Reviewed { card_id: mine, outcome: ObservedVerdict::Failed, reviewer: PEER, review: Uuid::new_v4() }], 10);
        r.observe_board(A, vec![BoardChange::Reviewed { card_id: theirs, outcome: ObservedVerdict::Failed, reviewer: PEER, review: Uuid::new_v4() }], 11);
        r.observe_board(A, vec![BoardChange::Reviewed { card_id: mine, outcome: ObservedVerdict::Passed, reviewer: PEER, review: Uuid::new_v4() }], 12);
        r.observe_board(A, vec![BoardChange::Reviewed { card_id: mine, outcome: ObservedVerdict::Unknown, reviewer: PEER, review: Uuid::new_v4() }], 13);
        let t = r.views[&A].surprise;
        assert_eq!((t.contradicted, t.confirmed), (1, 1), "one contradicted, one confirmed; theirs and Unknown count nothing");
        assert_eq!(t.s(), Some(0.5));
        let strip = r.snapshot(0).render_lines().join("\n");
        assert!(strip.contains("surprise 0.50 (1 of 2 expectations contradicted)"), "{strip}");
        r.perceived(A, &ActivityCursor { chat_lamport: 99, chat_event_id: None, views: Default::default() });
        assert_eq!(r.views[&A].surprise.s(), Some(0.5), "perceiving clears news, never her record");
        // what this catches (2026-10-06, Joel's no-replay rule): the same review delivered
        // again (a replayed gap, a re-sent event) does not move her number, which gates
        // whether she trains; a NEW review of the same card does.
        let review = Uuid::from_u128(0xabc);
        let again = || vec![BoardChange::Reviewed { card_id: mine, outcome: ObservedVerdict::Failed, reviewer: PEER, review }];
        r.observe_board(A, again(), 30);
        let once = r.views[&A].surprise;
        r.observe_board(A, again(), 31);
        assert_eq!(r.views[&A].surprise, once, "a duplicate delivery is counted once");
        r.observe_board(A, vec![BoardChange::Reviewed { card_id: mine, outcome: ObservedVerdict::Failed, reviewer: PEER, review: Uuid::from_u128(0xabd) }], 32);
        assert_eq!(r.views[&A].surprise.contradicted, once.contradicted + 1, "a new review counts");
    }

}
