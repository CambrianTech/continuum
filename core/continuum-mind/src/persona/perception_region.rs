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

/// A chosen camera's picture in an activity, as her senses report it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Picture {
    /// Nothing of it calls her.
    Settled,
    /// A publication calls her and has not been looked at.
    Calls,
}

impl Picture {
    fn of(pending: bool) -> Self {
        if pending { Self::Calls } else { Self::Settled }
    }

    fn calls(self) -> bool {
        self == Self::Calls
    }
}

/// What she was served last: after a look, a waiting picture yields to her own time and to a deadline.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Served {
    Turn,
    Look,
}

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
    camera: Picture,
    // Local ordering only. A fresh frame must not move a waiting room to the back.
    last_served: u64,
    camera_available: bool,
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
        self.speech + self.board.len() + usize::from(self.camera.calls()) + usize::from(self.camera_available)
    }

    fn level(&self) -> SalienceLevel {
        // A subscription she chose is directed to her. Her deep dial still
        // keeps the change pending and other activities retain their priority.
        if self.camera.calls() { self.salience.level.max(SalienceLevel::Addressed) }
        else if self.camera_available { self.salience.level.max(SalienceLevel::Notable) }
        else { self.salience.level }
    }

    fn pending_salience(&self) -> Salience {
        let mut pending = self.salience.clone();
        if self.camera_available {
            pending.level = self.level();
            pending.reasons.push(salience::SalienceReason::CameraAvailable);
        }
        if self.camera.calls() {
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
    offers: Arc<continuum_live::media::openings::CameraOffers>,
    /// Whether something she perceives moved since her strip was last taken ([`Self::take_moved`]): her
    /// senses build and publish the strip only when it moved, never per event (THE-WHOLE-MIND law 10).
    strip: Strip,
    turn_budget_tokens: u32,
    resumed: bool,
    service_order: u64,
    after: Served,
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
        Self { service_order: 0, after: Served::Turn, offers: Arc::default(), me, humans: Vec::new(), held_cards: Vec::new(), reviews: BTreeMap::new(), state, views: BTreeMap::new(), strip: Strip::Moved, turn_budget_tokens, resumed, pending_deadline, attention: Attention::News }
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
        self.views.entry(activity).or_insert_with(|| blank(name.into(), self.offers.available(activity)));
    }

    /// A selected still may already be available when membership reaches this
    /// worker. Only the membership event may create the activity. Re-read the
    /// live choice here so a revoked offer cannot be replayed on rejoin.
    pub(super) fn join_observed(&mut self, room: Uuid, name: String, selected: Option<Uuid>, now: u64) {
        self.join(room, name);
        self.camera_pending(room, selected.is_some(), now);
    }

    /// Every activity she is in.
    pub fn activities(&self) -> Vec<Uuid> {
        self.views.keys().copied().collect()
    }

    /// Whether she is in `activity` (a member whose line is on the strip).
    pub fn is_in(&self, activity: Uuid) -> bool {
        self.views.contains_key(&activity)
    }

    /// Announce a new publication once. A changed sample never reopens a
    /// dismissed offer. A selected channel has its own explicit notice path.
    pub(super) fn camera_offers(&mut self, next: Arc<continuum_live::media::openings::CameraOffers>, now: u64) {
        let mut moved = false;
        for (&room, view) in &mut self.views {
            let before = view.camera_available;
            if next.newly_available(&self.offers, room) {
                self.attention = self.attention.heard();
                view.last_activity_ms = Some(now);
                view.camera_available = true;
            } else if !next.available(room) {
                view.camera_available = false;
            }
            moved |= before != view.camera_available;
        }
        self.offers = next;
        if moved { self.mark_moved(); }
    }

    pub(super) fn camera_pending(&mut self, room: Uuid, pending: bool, now_ms: u64) {
        let Some(view) = self.views.get_mut(&room) else { return };
        if view.camera == Picture::of(pending) { return; }
        view.camera = Picture::of(pending);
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
        let view = self.views.entry(activity).or_insert_with(|| blank(airc_core::shown_id::shown_form(activity), self.offers.available(activity)));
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
        let view = self.views.entry(activity).or_insert_with(|| blank(airc_core::shown_id::shown_form(activity), self.offers.available(activity)));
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

    /// Apply the same dial, salience and service order to each set of eligible activities.
    fn loudest(&self, eligible: impl Fn(&ActivityView) -> bool) -> Option<(&Uuid, &ActivityView)> {
        self.views.iter()
            .filter(|(_, v)| eligible(v) && self.state.dial.admits(v.level()) && v.level() > SalienceLevel::Quiet)
            .max_by_key(|(_, v)| (v.level(), std::cmp::Reverse(v.last_served), std::cmp::Reverse(v.last_activity_ms)))
    }

    /// An act already admits text from other rooms. Only a waiting view needs a separate visual turn.
    pub(super) fn waiting_view(&self) -> Option<Uuid> {
        self.loudest(|view| view.camera.calls()).map(|(room, _)| *room)
    }

    /// What should wake her now, loudest first; `Resume` once after boot; her own
    /// continuation when its time has passed; otherwise her own time, unless she said she waits.
    pub fn wake_for(&mut self, now_ms: u64) -> Option<Wake> {
        if !self.resumed {
            self.resumed = true;
            return Some(Wake::Resume);
        }
        let due = self.pending_deadline.filter(|_| self.state.continuation.as_ref().is_some_and(|c| c.is_due(now_ms)));
        let own = !self.is_running() && self.attention != Attention::Asleep && !self.waits_by_choice(now_ms);
        // A continuing feed may not displace her own work indefinitely. Only
        // yield the camera boost when another wake is actually available.
        let yield_picture = self.after == Served::Look && (due.is_some() || own);
        let loudest = self.loudest(|v| !yield_picture || !v.camera.calls() || v.salience.level >= SalienceLevel::Addressed);
        if let Some((activity, view)) = loudest {
            return Some(Wake::Perceive { activity: *activity, salience: view.pending_salience() });
        }
        if let Some(plan) = due {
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
        if own {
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
        self.after = Served::Turn;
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
    // Rotate on actual service, never on reading the wake snapshot.
    fn served(&mut self, activity: Uuid) {
        if let Some(view) = self.views.get_mut(&activity) {
            self.service_order += 1;
            view.last_served = self.service_order;
        }
    }

    pub(super) fn camera_settled(&mut self, room: Uuid, pending: bool, now: u64) {
        if !self.views.contains_key(&room) { return; }
        self.served(room);
        self.after = Served::Look;
        self.camera_pending(room, pending, now);
    }

    pub fn perceived(&mut self, activity: Uuid, cursor: &ActivityCursor) {
        // Chat can arrive between actions in another activity. It settles the line,
        // but only camera_settled can rotate a view still awaiting visual service.
        if !self.views.get(&activity).is_some_and(|view| view.camera.calls()) {
            self.served(activity);
        }
        self.state.perceived(activity, cursor);
        if let Some(view) = self.views.get_mut(&activity) {
            view.camera_available = false;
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


fn blank(name: String, camera_available: bool) -> ActivityView {
    ActivityView {
            name,
            digest: None,
            speech: 0,
            camera: Picture::Settled,
            last_served: 0,
            camera_available,
            board: Vec::new(),
            surprise: SurpriseTally::default(),
            counted_reviews: Vec::new(),
            last_activity_ms: None,
            salience: Salience::QUIET,
    }
}

#[cfg(test)]
mod tests;
