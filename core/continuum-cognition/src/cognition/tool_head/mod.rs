//! Her learned tool head (plan goal 10, card ecd5dff3): which tool schemas the head of her
//! prompt carries for an epoch, learned online from her own calls, and which verbs she has
//! loaded into the tail since it turned over.
//!
//! # The rules it keeps
//!
//! - The head changes ONLY when her view starts a new epoch: the schemas render right after
//!   the system prompt, so any other change would re-prefill everything after them. Each act
//!   computes the head the NEXT epoch would hold ([`ToolHead::next`]), the budget reserves
//!   the larger of the two, and [`ToolHead::turn_over`] adopts it at the turnover.
//! - Every verb stays reachable. One she does not hold, she finds with `commands/help`; its
//!   schema is in that result (the tail) and the verb rides the request's `tail_tools`, which
//!   the engine's parser and grammar accept without rendering it in the head. It stays loaded
//!   until the epoch ends. A refusal loads the same way: the commands its typed next moves name
//!   ride her next act ([`ToolHead::load`]), so a move a refusal tells her to make is callable.
//! - The policy is the replay-tested one (`tool-working-set`, slice 1): an online logistic
//!   blend of her recent and standing habits, the activity's, her call-to-call chain and the
//!   relevance of her latest acts, deciding each verb by `p · miss > schema · (1 − p)`. It
//!   learns at every turnover from the epoch that just ended.
//!
//! - What she LEARNS is hers, mind-wide: her calls and the weights. What an epoch HOLDS belongs to the activity
//!   whose view the epoch is: the head it holds, the verbs loaded into its tail, the head reserved for its next
//!   epoch and the fields its calls lacked ([`Hold`]). Every verb that reads or changes those takes the activity,
//!   so one activity's turnover cannot clear what another loaded or adopt the head another's act reserved (Kimi on
//!   the 5090, 2026-12-31: four turnovers elsewhere, then two tail verbs gone from a view that had not turned).
//!
//! Its state ([`ToolHeadState`]) is hers and survives a restart (see `entity`).

pub mod entity;
#[cfg(test)]
mod tests;

use continuum_base::time::EpochMs;
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use tool_working_set::features::{Signals, LONG_HALF_LIFE_MS};
use tool_working_set::head::{choose, HeadSet};
use tool_working_set::logistic::Logistic;
use tool_working_set::policy::blend::examples;
use tool_working_set::relevance::Lexical;
use tool_working_set::epoch::Calls;
use tool_working_set::{ActivityId, Call, CostModel, Epoch, History, ToolId, Vocabulary};
use uuid::Uuid;

/// The verb that finds the others: always held, so every verb is one call away.
pub const FINDER: &str = "commands/help";

/// The online learner's step size: the rate the slice-1 replay ran (`--online-rate 0.05`, the
/// best held-out cost of every policy there).
const ONLINE_RATE: f64 = 0.05;

/// One call she made.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct UseRecord {
    pub at_ms: u64,
    /// Canonical command name (`code/read`).
    pub verb: String,
    pub room: Option<Uuid>,
    /// Her act as recorded (the call line), the text relevance reads.
    pub text: String,
    /// The epoch it fell in.
    pub epoch: u64,
}

/// Where one of her epochs began.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct EpochStart {
    pub epoch: u64,
    pub start_ms: u64,
    /// The activity whose view began it. `None`: an act outside any room, and every epoch a row saved before
    /// epochs had an activity holds.
    #[serde(default)]
    pub activity: Option<ActivityId>,
}

/// What one activity's current epoch holds.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Hold {
    pub activity: Option<ActivityId>,
    /// The verbs its head holds; `None` until its first learned head is adopted (until then its surface is the
    /// activity's static one).
    pub held: Option<Vec<String>>,
    /// Verbs loaded into its tail this epoch.
    pub loaded: Vec<String>,
    /// When she first touched it (a call, a load, a refusal, a reservation or a turnover): what dates an activity
    /// that has no epoch yet. A row saved before this reads 0, older than any horizon.
    #[serde(default)]
    pub since_ms: u64,
    /// The head the budget reserved in its latest act: what its turnover adopts. Not kept across a restart (her
    /// next act there reserves again).
    #[serde(skip)]
    reserved: Option<Reserved>,
    /// The required fields its calls lacked this epoch ([`Unmet`]). Not kept across a restart: a head still stale
    /// then is met again by her next such call, one refusal.
    #[serde(skip)]
    unmet: Vec<Unmet>,
}

/// What one activity holds at one time ([`ToolHead::hold_at`]).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Held {
    /// The verbs its head holds; `None` until its first learned head is adopted.
    pub head: Option<Vec<String>>,
    /// Verbs loaded into its tail this epoch.
    pub tail: Vec<String>,
    unmet: Vec<Unmet>,
}

impl Held {
    /// Whether any required field her calls there lacked this epoch satisfies `is`.
    pub fn any_unmet(&self, is: impl Fn(&Unmet) -> bool) -> bool {
        self.unmet.iter().any(is)
    }
}

/// A head reserved for an activity's turnover, by verb name: her vocabulary can be rebuilt between the act and the
/// turnover, and a tool's id is its place in the vocabulary it was chosen from.
#[derive(Debug, Clone, PartialEq)]
struct Reserved {
    at_ms: u64,
    verbs: Vec<String>,
}

/// Everything the head knows: what she called, when each activity's epochs turned over, what each activity's
/// epoch holds and has loaded, and the learned weights. A row saved before holds were per activity reads with none:
/// her calls and weights are kept, and each activity is on its static surface until its own first turnover.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ToolHeadState {
    pub uses: Vec<UseRecord>,
    /// Her epochs, oldest first, numbered mind-wide; an activity's last is its current one.
    pub epochs: Vec<EpochStart>,
    /// One per activity she has acted in.
    #[serde(default)]
    pub holds: Vec<Hold>,
    pub model: Logistic,
}

impl ToolHeadState {
    /// The epoch `activity` is in.
    fn current(&self, activity: Option<ActivityId>) -> Option<EpochStart> {
        self.epochs.iter().rev().find(|start| start.activity == activity).copied()
    }

    /// Open `activity`'s next epoch at `at`, numbered after every epoch she has had.
    fn open(&mut self, activity: Option<ActivityId>, at: EpochMs) -> u64 {
        let epoch = self.epochs.iter().map(|start| start.epoch + 1).max().unwrap_or(0); // unwrap_or: her first epoch is 0
        self.epochs.push(EpochStart { epoch, start_ms: at.millis(), activity });
        epoch
    }

    fn hold(&self, activity: Option<ActivityId>) -> Option<&Hold> {
        self.holds.iter().find(|hold| hold.activity == activity)
    }

    /// `activity`'s hold, made at `at` when this is her first touch of it.
    fn hold_mut(&mut self, activity: Option<ActivityId>, at: EpochMs) -> &mut Hold {
        let at = match self.holds.iter().position(|hold| hold.activity == activity) {
            Some(at) => at,
            None => {
                self.holds.push(Hold { activity, since_ms: at.millis(), ..Hold::default() });
                self.holds.len() - 1
            }
        };
        &mut self.holds[at]
    }
}

/// A call of hers refused because it lacked a field its command requires: the one refusal the head she holds can be
/// the cause of (a build made the field required after her tool list was sent). Her deliberation faculty reads it
/// against the text she holds; any other missing field is hers to correct and turns nothing.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Unmet {
    /// Canonical command name (`work/note`).
    pub verb: String,
    /// The required field her call did not carry.
    pub field: String,
}

/// What one ended epoch cost, the miss/waste receipt.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct EpochCost {
    pub calls: u64,
    /// Distinct verbs she called that the head did not hold: each cost one find.
    pub misses: u64,
    /// Head schema tokens of verbs she did not call.
    pub waste_tokens: u64,
    pub head_tokens: u64,
    /// Whether a learned head was held (before the first adoption her surface was static).
    pub learned: bool,
}

/// The vocabulary the head is chosen from and the relevance model built over it, rebuilt
/// whenever her tool set or model changes.
#[derive(Debug)]
struct Live {
    vocab: Vocabulary,
    lexical: Lexical,
}

/// Her tool head. Interior-mutable, one per mind, shared by the act path (which notes her
/// calls) and the deliberation faculty (which reads and adopts the head).
#[derive(Debug, Default)]
pub struct ToolHead {
    state: Mutex<ToolHeadState>,
    live: Mutex<Option<Live>>,
    /// Her row in her own store, attached for a resident mind (never a measurement fork).
    store: Mutex<Option<entity::ToolHeadStore>>,
}

impl ToolHead {
    /// The verbs the head may hold, with each schema's price.
    pub fn set_vocabulary(&self, vocab: Vocabulary) {
        let lexical = Lexical::new(&vocab);
        *self.live.lock() = Some(Live { vocab, lexical });
    }

    /// Her calls of one act. A `commands/help` call naming a verb loads that verb into the
    /// tail; so do the verbs a help query returned (`found`).
    pub fn note(&self, at: EpochMs, room: Option<Uuid>, verbs: &[String], found: &[String], text: &str) {
        let activity = room.map(ActivityId);
        let mut state = self.state.lock();
        retire_left(&mut state, at);
        let epoch = match state.current(activity) {
            Some(start) => start.epoch,
            None => state.open(activity, at),
        };
        for verb in verbs {
            state.uses.push(UseRecord { at_ms: at.millis(), verb: verb.clone(), room, text: text.to_owned(), epoch });
        }
        load_into(state.hold_mut(activity, at), found);
    }

    /// Load `verbs` (canonical names) into `activity`'s tail for the rest of its epoch: callable on her
    /// next act there whatever its head holds. The finder's finds load this way ([`Self::note`]), and
    /// so do the commands a refusal she received names as her next moves.
    pub fn load(&self, at: EpochMs, activity: Option<ActivityId>, verbs: &[String]) {
        let mut state = self.state.lock();
        retire_left(&mut state, at);
        load_into(state.hold_mut(activity, at), verbs);
    }

    /// A call of hers in `activity` was refused for a required field it lacked.
    pub fn refused_for(&self, at: EpochMs, activity: Option<ActivityId>, unmet: &Unmet) {
        let mut state = self.state.lock();
        retire_left(&mut state, at);
        let hold = state.hold_mut(activity, at);
        if !hold.unmet.contains(unmet) {
            let kept = unmet.clone(); // cold: once per distinct refused field in an epoch
            hold.unmet.push(kept);
        }
    }

    /// The head `activity`'s next epoch would hold, were it to turn over now (her current epochs counted
    /// as ended), reserved for that activity's turnover to adopt. `None` when there is no
    /// vocabulary or no call to learn from yet.
    pub fn next(&self, at: EpochMs, activity: Option<ActivityId>, budget_tokens: u32, cost: &CostModel) -> Option<HeadSet> {
        let live = self.live.lock();
        let live = live.as_ref()?;
        let mut state = self.state.lock();
        retire_left(&mut state, at);
        let (calls, epochs) = replayable(&state, &live.vocab, None);
        if calls.is_empty() {
            return None;
        }
        let history = History {
            vocab: &live.vocab,
            calls: &calls,
            epochs: &epochs,
            at,
            activity,
            population: None,
        };
        let head = head_from(&history, &live.lexical, &state.model, cost, budget_tokens);
        let verbs: Vec<String> = head.tools().iter().map(|tool| live.vocab.name(*tool).to_owned()).collect(); // cold: once per act
        state.hold_mut(activity, at).reserved = Some(Reserved { at_ms: at.millis(), verbs });
        Some(head)
    }

    /// `activity`'s view started a new epoch at `at`: learn from its epoch that ended, report what it
    /// cost, hold the head the budget reserved in that activity's act, and keep the state in her store.
    pub fn turn_over_reserved(&self, at: EpochMs, activity: Option<ActivityId>) -> Option<EpochCost> {
        let reserved = {
            let mut state = self.state.lock();
            retire_left(&mut state, at);
            state.holds.iter_mut().find(|hold| hold.activity == activity).and_then(|hold| hold.reserved.take())
        };
        let receipt = self.turn_over(at, activity, reserved.as_ref().map(|reserved| reserved.verbs.as_slice()));
        self.keep();
        receipt
    }

    /// [`Self::turn_over_reserved`] with an explicit head, by verb name: the names her vocabulary still has are
    /// held. Epochs are numbered here, monotonically across restarts (the view's own counter restarts). Only
    /// `activity`'s hold changes.
    pub fn turn_over(&self, at: EpochMs, activity: Option<ActivityId>, next: Option<&[String]>) -> Option<EpochCost> {
        let live = self.live.lock();
        let mut state = self.state.lock();
        retire_left(&mut state, at);
        let receipt = live.as_ref().and_then(|live| learn_from_ended(&mut state, live, activity));
        let hold = state.hold_mut(activity, at);
        if let Some(live) = live.as_ref() {
            if let Some(next) = next {
                hold.held = Some(next.iter().filter(|verb| live.vocab.id(verb).is_some()).cloned().collect());
            }
        }
        hold.loaded.clear();
        hold.unmet.clear();
        hold.reserved = None;
        state.open(activity, at);
        prune(&mut state, at);
        receipt
    }

    /// What `activity` holds at `at`, read whole under one lock, after any activity she left before the horizon
    /// has given up its hold: the first read on her return is a first visit's, whether or not anything else has
    /// touched her head since.
    pub fn hold_at(&self, at: EpochMs, activity: Option<ActivityId>) -> Held {
        let mut state = self.state.lock();
        retire_left(&mut state, at);
        let Some(hold) = state.hold(activity) else {
            return Held::default(); // an activity she has not acted in holds nothing
        };
        let (head, tail, unmet) = (hold.held.clone(), hold.loaded.clone(), hold.unmet.clone()); // cold: once per act
        Held { head, tail, unmet }
    }

    /// Attach her store and bring back what a previous life kept. A load that lands after she
    /// has already acted this life keeps the live state (the newer evidence) and says so.
    pub fn attach(self: &std::sync::Arc<Self>, store: entity::ToolHeadStore) {
        *self.store.lock() = Some(store.clone());
        let Ok(runtime) = tokio::runtime::Handle::try_current() else {
            continuum_base::probe!(class = "delib.tool_head.unpersisted", "no runtime to read her saved tool head on");
            return;
        };
        let head = std::sync::Arc::clone(self);
        runtime.spawn(async move {
            match store.load().await {
                Ok(Some(saved)) => {
                    let mut state = head.state.lock();
                    if state.uses.is_empty() {
                        *state = saved;
                    } else {
                        continuum_base::probe!(
                            class = "delib.tool_head.restore_late",
                            live_uses = state.uses.len() as u64,
                            saved_uses = saved.uses.len() as u64,
                            "her saved tool head arrived after she acted; the live state stays"
                        );
                    }
                }
                Ok(None) => {}
                Err(error) => continuum_base::probe!(class = "delib.tool_head.load_failed", error = %error, "her saved tool head could not be read"),
            }
        });
    }

    /// Write her state to her store, off the act path.
    fn keep(&self) {
        let Some(store) = self.store.lock().clone() else {
            return;
        };
        let Ok(runtime) = tokio::runtime::Handle::try_current() else {
            return;
        };
        let state = self.snapshot();
        runtime.spawn(async move {
            if let Err(error) = store.keep(state).await {
                continuum_base::probe!(class = "delib.tool_head.save_failed", error = %error, "her tool head could not be saved");
            }
        });
    }

    pub fn snapshot(&self) -> ToolHeadState {
        self.state.lock().clone()
    }

    pub fn restore(&self, state: ToolHeadState) {
        *self.state.lock() = state;
    }
}

/// Load `verbs` into `hold`'s tail: each one its head does not hold and its tail lacks.
fn load_into(hold: &mut Hold, verbs: &[String]) {
    for verb in verbs {
        let held = hold.held.as_ref().is_some_and(|held| held.contains(verb));
        if !held && !hold.loaded.contains(verb) {
            hold.loaded.push(verb.clone());
        }
    }
}

/// The verbs a batch of calls found with the finder: `commands/help(name=X)` loads `X`, by its
/// canonical name whichever dialect she asked in (`read_file` loads `code/read`).
pub fn found_by_finder<'a>(calls: impl Iterator<Item = &'a crate::ai::types::ToolCall>) -> Vec<String> {
    calls
        .filter(|call| call.name == FINDER)
        .filter_map(|call| call.input.get("name").and_then(serde_json::Value::as_str))
        .map(|name| crate::ai::tool_dialect::resolve_wire_name(name).to_string())
        .collect()
}

/// Her calls as the policy reads them, in the order she made them, and her epochs before `before` (an epoch
/// start; `None`: every epoch, the current ones counted as ended), each listing which calls are its own.
/// Activities' epochs overlap in time, so an epoch that began earlier gives only the calls made by the time
/// `before` began: what she had done when it did. Calls of verbs the vocabulary lacks are left out (a verb her
/// tool set no longer has cannot be held).
fn replayable(state: &ToolHeadState, vocab: &Vocabulary, before: Option<EpochStart>) -> (Vec<Call>, Vec<Epoch>) {
    let known = |record: &&UseRecord| before.is_none_or(|before| record.epoch < before.epoch && record.at_ms <= before.start_ms);
    let mut calls = Vec::new();
    let mut theirs: Vec<Vec<usize>> = vec![Vec::new(); state.epochs.len()];
    for record in state.uses.iter().filter(known) {
        let (Some(tool), Some(epoch)) = (vocab.id(&record.verb), state.epochs.binary_search_by_key(&record.epoch, |start| start.epoch).ok()) else { // her epochs are numbered as they open: ascending
            continue;
        };
        theirs[epoch].push(calls.len());
        let call = Call { at: EpochMs::from_millis(record.at_ms), tool, activity: record.room.map(ActivityId), text: record.text.clone() };
        calls.push(call);
    }
    let epochs = state
        .epochs
        .iter()
        .zip(theirs)
        .filter(|(_, theirs)| !theirs.is_empty())
        .map(|(start, theirs)| Epoch { start: EpochMs::from_millis(start.start_ms), calls: Calls::of(theirs) })
        .collect();
    (calls, epochs)
}

/// The head the blend chooses for `history`, the finder always held.
fn head_from(history: &History<'_>, lexical: &Lexical, model: &Logistic, cost: &CostModel, budget_tokens: u32) -> HeadSet {
    let signals = Signals::of(history, lexical);
    let chance: Vec<f32> = (0..history.vocab.len())
        .map(|tool| if signals.any(tool) { model.chance(&signals.row(tool)) } else { 0.0 })
        .collect();
    let pinned: Vec<ToolId> = history.vocab.id(FINDER).into_iter().collect();
    choose(history.vocab, &chance, cost, budget_tokens, &pinned)
}

/// Teach the model `activity`'s epoch that just ended (its last one), and what it cost against the
/// head that activity held. `None` when it has no epoch that ended with a call in it.
fn learn_from_ended(state: &mut ToolHeadState, live: &Live, activity: Option<ActivityId>) -> Option<EpochCost> {
    let ended = state.current(activity)?;
    let mut used: Vec<ToolId> =
        state.uses.iter().filter(|record| record.epoch == ended.epoch).filter_map(|record| live.vocab.id(&record.verb)).collect();
    let calls = used.len() as u64;
    if used.is_empty() {
        return None;
    }
    used.sort_unstable();
    used.dedup();
    let (prior_calls, prior_epochs) = replayable(state, &live.vocab, Some(ended));
    let history = History {
        vocab: &live.vocab,
        calls: &prior_calls,
        epochs: &prior_epochs,
        at: EpochMs::from_millis(ended.start_ms),
        activity,
        population: None,
    };
    let signals = Signals::of(&history, &live.lexical);
    state.model.learn(&examples(&signals, &used), ONLINE_RATE);
    let learned = state.hold(activity).is_some_and(|hold| hold.held.is_some());
    let held: Vec<ToolId> =
        state.hold(activity).and_then(|hold| hold.held.as_ref()).into_iter().flatten().filter_map(|verb| live.vocab.id(verb)).collect();
    let held_set = HeadSet::of(&live.vocab, held);
    Some(EpochCost {
        calls,
        misses: used.iter().filter(|tool| !held_set.contains(**tool)).count() as u64,
        waste_tokens: held_set.tools().iter().filter(|tool| used.binary_search(tool).is_err()).map(|tool| u64::from(live.vocab.tokens(*tool))).sum(),
        head_tokens: held_set.tokens(),
        learned,
    })
}

/// How far back her calls still weigh at `at`: four of the longest half-lives the policy reads (older weigh under
/// a sixteenth).
fn horizon(at: EpochMs) -> u64 {
    at.millis().saturating_sub(4 * LONG_HALF_LIFE_MS)
}

/// Whether she has been in `hold`'s activity since `horizon`: she first touched it, its current epoch began, an
/// act of hers reserved a head there, or she called a tool.
fn still_hers(state: &ToolHeadState, hold: &Hold, horizon: u64) -> bool {
    hold.since_ms >= horizon
        || state.current(hold.activity).is_some_and(|start| start.start_ms >= horizon)
        || hold.reserved.as_ref().is_some_and(|reserved| reserved.at_ms >= horizon)
        || state.uses.iter().any(|record| record.at_ms >= horizon && record.room.map(ActivityId) == hold.activity)
}

/// Before anything reads or changes an activity's hold at `at`: an activity she left before the horizon gives up
/// everything it holds, so a return starts as a first visit (never on the head, tail, reservation or refusal of
/// months ago).
fn retire_left(state: &mut ToolHeadState, at: EpochMs) {
    let horizon = horizon(at);
    if state.holds.iter().any(|hold| !still_hers(state, hold, horizon)) {
        prune(state, at);
    }
}

/// Drop calls older than the horizon, the ended epochs left with none, and the whole hold (head, tail,
/// reservation, unmet fields) and current epoch of an activity she has not been in since then (a one-off room she
/// left; were she to return, it is on its static surface until its first turnover), so her state stays bounded
/// by her own pace.
fn prune(state: &mut ToolHeadState, at: EpochMs) {
    let horizon = horizon(at);
    state.uses.retain(|record| record.at_ms >= horizon);
    let live: Vec<bool> = state.holds.iter().map(|hold| still_hers(state, hold, horizon)).collect(); // cold: once per turnover
    let mut live = live.into_iter();
    state.holds.retain(|_| live.next().unwrap_or(true)); // unwrap_or: one entry per hold, by construction
    let current: Vec<u64> = state.holds.iter().filter_map(|hold| state.current(hold.activity)).map(|start| start.epoch).collect(); // cold: once per turnover
    let uses = &state.uses;
    state.epochs.retain(|start| current.contains(&start.epoch) || uses.iter().any(|record| record.epoch == start.epoch));
}
