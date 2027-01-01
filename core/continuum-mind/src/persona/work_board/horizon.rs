//! The boards a citizen can see (one per subscribed room) and the walk that finds a card on
//! them, with read failures carried rather than reported as absence.

use std::sync::Arc;
use std::time::Instant;

use airc_core::shown_id::ShownScope;
use airc_lib::{Airc, ClaimId, WorkCardId};

use crate::sdk_codegen::CommandError;

/// The room whose board holds `card_id` — the ONE place that answers *which
/// activity does this card belong to*.
///
/// A card carries no room of its own (airc's `WorkCard` has no such field);
/// boards are PER-ROOM, so a card's activity IS the room whose board it appears
/// on. Two callers need that fact and used to derive it separately — badly: the
/// wrong-room claim retry inlined the scan, and the claim-fired solve dispatch
/// did not derive it at all and went roomless instead (#425, measured: 13,209
/// roomless turns, 35% of one citizen's cognition, invisible to every room).
///
/// Rooms are tried in subscription order and a card exists on exactly one board,
/// so the first hit is the only hit. A caller can only read boards of rooms it is
/// SUBSCRIBED to, so this widens no visibility — it only stops discarding what
/// the caller can already see.
pub async fn room_holding_card(
    airc: &Arc<Airc>,
    card_id: WorkCardId,
) -> Option<airc_lib::Room> {
    card_in_subscribed_rooms(airc, card_id)
        .await
        .map(|(room, _)| room)
}

/// The card AND the subscribed room whose board holds it — the one walk behind
/// [`room_holding_card`], kept whole for callers that need the card's own fields
/// (its title is what on-claim staging resolves the recipe from).
pub async fn card_in_subscribed_rooms(
    airc: &Arc<Airc>,
    card_id: WorkCardId,
) -> Option<(airc_lib::Room, airc_lib::WorkCard)> {
    board_horizon_for_card(airc, Some(card_id))
        .await
        .ok()?
        .boards
        .into_iter()
        .find_map(|(room, board)| {
            board
                .snapshot()
                .cards
                .iter()
                .find(|c| c.card_id == card_id)
                .map(|card| (room, card.clone()))
        })
}

/// Every board the caller can SEE: one fold per subscribed room, in subscription
/// order. This is the ONE definition of "a card I can address" for this scope.
///
/// The scope's current room is a cwd-derived default, not a horizon: a citizen
/// resident in the academy AND a run room addresses a card by prefix meaning
/// "a card on any board I am in". Resolving prefixes against the current room
/// alone answered Joaquin's `work/get 0c4317e1` with "available: the 12 bench
/// cards" — the run room's board — while her academy board held the card the
/// whole time (2026-09-05; the fold, the cursor and the page size were all
/// exonerated before the resolver was read). A room whose board fails to read
/// is skipped, never fatal: a stale run room must not hide the academy.
/// The board a READ verb looks at: `room`'s when named (a room name or channel id
/// this persona is subscribed to), else the CURRENT room's. Boards are per room —
/// #academy holds 176 cards, #continuum 231, a fresh activity room none — and a
/// citizen seated in a triage room saw an EMPTY board because `work/list` read the
/// room she was standing in (2026-09-17). The board she triages is the board she
/// names. Write verbs are unaffected: they resolve a card across every subscribed
/// board already.
pub async fn board_to_read(
    airc: &Arc<Airc>,
    room: Option<&str>,
) -> Result<airc_lib::BoardSnapshot, CommandError> {
    let projection = match room.map(str::trim).filter(|r| !r.is_empty()) {
        Some(name) => {
            let room = airc
                .room_by_name_or_channel(name, "read the work board of")
                .await
                .map_err(|e| CommandError::Invalid(format!("room {name:?}: {e}")))?;
            airc.project_room_work_board(&room, airc_lib::WORK_BOARD_PROJECTION_PAGE_SIZE)
                .await
                .map_err(|e| CommandError::Internal(format!("board read ({name}): {e}")))?
        }
        None => airc
            .work_board_complete(airc_lib::WORK_BOARD_PROJECTION_PAGE_SIZE)
            .await
            .map_err(|e| CommandError::Internal(format!("board read: {e}")))?,
    };
    Ok(projection.snapshot())
}

/// Every board the caller can see, AND every subscribed room whose board could not
/// be read this walk. A skipped room is not fatal (the doc on [`board_to_read`]:
/// a stale run room must not hide the academy) — but it is not SILENT either.
/// Kimi's `work/get 31c241e2` ran during a daemon outage (2026-09-21, card
/// cb4dea0f): every board read failed, the walk returned an empty set, and the
/// resolver told her "no cards exist … there are none to choose from" — a read
/// failure reported as an absence, and she reasoned from it. The horizon carries
/// the failures so a miss can say which it was.
pub struct BoardHorizon {
    pub boards: Vec<(airc_lib::Room, airc_lib::WorkBoardProjection)>,
    /// `(room name, error)` for each subscribed room skipped this walk.
    pub unreadable: Vec<(String, String)>,
}

/// Error returned when the bounded board read exceeds its timeout.
pub struct BoardReadTimedOut {
    /// How many milliseconds were waited before aborting.
    pub waited_ms: u64,
    /// The room whose board read was still in flight when the bound expired — the one that
    /// blocked the walk — named by [`RoomProbe`]; `None` when no read had started yet (the bound
    /// expired between rooms) or the probe could not be read.
    pub blocked_room: Option<String>,
}

/// Per-room read progress shared between a bounded walk and its timeout handler: every board read
/// is bracketed by [`RoomProbe::begin`] / [`RoomProbe::done`], so when tokio cancels the walk
/// mid-await, the room whose read never returned is still named here. This is the diagnostic half
/// of September's send-back ("which room or call blocks") — until it landed a production timeout
/// carried only a duration and could not name the blocking room. Locks are held only across these
/// synchronous updates, never over an await (the crate denies `await_holding_lock`), and poisoning
/// is tolerated rather than panicked on (the crate denies `unwrap_used`).
#[derive(Default)]
pub(crate) struct RoomProbe {
    in_flight: std::sync::Mutex<Option<String>>,
}

impl RoomProbe {
    /// Marks `room`'s board read as started — called immediately before the await, so a
    /// cancellation leaves this room named.
    fn begin(&self, room: &str) {
        if let Ok(mut in_flight) = self.in_flight.lock() {
            *in_flight = Some(room.to_string());
        }
    }

    /// Clears the in-flight marker once a read returns (either outcome).
    fn done(&self) {
        if let Ok(mut in_flight) = self.in_flight.lock() {
            *in_flight = None;
        }
    }

    /// The room whose read was still in flight — what the timeout handler names. The name is
    /// taken out of the probe, so a second call reports `None`; the timeout path reads it once.
    fn blocked_room(&self) -> Option<String> {
        let mut in_flight = self.in_flight.lock().ok()?;
        in_flight.take()
    }
}

/// Every card her subscribed boards hold: where a card handle she was shown resolves
/// (`Shown::resolve_in`). Each board names its own cards (airc-work's `BoardSnapshot` scope).
impl ShownScope<WorkCardId> for BoardHorizon {
    fn shown_ids(&self) -> Vec<WorkCardId> {
        self.boards.iter().flat_map(|(_, board)| ShownScope::<WorkCardId>::shown_ids(&board.snapshot())).collect()
    }
}

/// Every live claim on her subscribed boards: where a claim handle she was shown resolves.
impl ShownScope<ClaimId> for BoardHorizon {
    fn shown_ids(&self) -> Vec<ClaimId> {
        self.boards.iter().flat_map(|(_, board)| ShownScope::<ClaimId>::shown_ids(&board.snapshot())).collect()
    }
}

impl BoardHorizon {
    pub(crate) fn readable_room_names(&self) -> Vec<String> {
        self.boards.iter().map(|(room, _)| room.name.clone()).collect()
    }

    /// What to say of a card id that is no card's and begins like one here. She is shown the first
    /// [`SHOWN_DIGITS`] characters of an id, and a small model writes the rest itself. It names the card and does not
    /// take it for her: a whole id that is wrong may be another's. `None` when no card here begins so, and while a board of
    /// hers could not be read: the card may be on that one (Codex on #6660).
    pub fn begins_like(&self, requested: &str) -> Option<String> {
        if !self.unreadable.is_empty() {
            return None;
        }
        let cards = self.boards.iter().flat_map(|(_, board)| {
            ShownScope::<WorkCardId>::shown_ids(&board.snapshot()).into_iter().filter_map(|id| Some((id.to_string(), board.card(id)?.title.as_str())))
        });
        said_of_alike(cards, requested)
    }

    /// The truthful "not found" for this walk — see [`not_found_in`]. `label` is the
    /// id kind the caller resolves (`"card"`, `"claim"`), the same word `id_resolve` gets.
    pub fn not_found(&self, label: &str, requested: &str) -> CommandError {
        if label == <WorkCardId as airc_core::shown_id::ShownKind>::LABEL {
            if let Some(said) = self.begins_like(requested) {
                return CommandError::NotFound(said);
            }
        }
        not_found_in(
            &self.readable_room_names(),
            &self.unreadable,
            label,
            requested,
        )
    }
}

/// How much of an id a board shows her.
const SHOWN_DIGITS: usize = 8;

fn said_of_alike<'a>(cards: impl Iterator<Item = (String, &'a str)>, requested: &str) -> Option<String> {
    let shown = requested.trim().get(..SHOWN_DIGITS)?;
    // by id: a card on two of her boards is one card
    let alike: std::collections::BTreeMap<String, &str> = cards.filter(|(id, _)| id.get(..SHOWN_DIGITS).is_some_and(|begins| begins.eq_ignore_ascii_case(shown))).collect();
    let named: Vec<String> = alike.iter().map(|(id, title)| format!("{id} \"{title}\"")).collect();
    match named.as_slice() {
        [] => None,
        [one] => Some(format!("card {requested}: no card has that id. The one on your board that begins with {shown} is {one}. {shown} alone is enough")),
        several => Some(format!("card {requested}: no card has that id. {} on your boards begin with {shown}: {}. Give the whole id of the one you mean", several.len(), several.join(", or "))),
    }
}

/// One sentence per way an id can fail to be found on the boards a citizen can see,
/// because they call for different next moves: a read failure means RETRY, an empty
/// subscription means JOIN the card's room, and a readable miss means the card lives
/// in a room she has not joined. Folding all three into "no cards exist" (the
/// resolver's empty-candidate line) sent Kimi looking for a fold bug during an outage.
pub fn not_found_in(
    readable_rooms: &[String],
    unreadable: &[(String, String)],
    label: &str,
    requested: &str,
) -> CommandError {
    if !unreadable.is_empty() {
        let failed = unreadable
            .iter()
            .map(|(room, err)| format!("{room} ({err})"))
            .collect::<Vec<_>>()
            .join("; ");
        let searched = if readable_rooms.is_empty() {
            "none".to_string()
        } else {
            readable_rooms.join(", ")
        };
        return CommandError::Internal(format!(
            "{label} {requested}: board read FAILED in {} of {} subscribed room(s) — {failed}; \
             readable boards searched: {searched}. This is a read failure, not an absence: \
             the {label} may be on an unreadable board — retry before concluding it does not exist",
            unreadable.len(),
            unreadable.len() + readable_rooms.len(),
        ));
    }
    if readable_rooms.is_empty() {
        return CommandError::NotFound(format!(
            "{label} {requested}: you are subscribed to no rooms, so there is no board to \
             search — join the room that holds the {label} and retry"
        ));
    }
    if label == "claim" {
        return CommandError::NotFound(format!(
            "claim {requested}: no claims at all on the boards of the rooms you are in ({}) — \
             a claim that is gone from the board has EXPIRED or been released; if it was \
             yours, claim the card again and retry — YOUR WORK IS UNTOUCHED, a lapsed claim takes nothing from your checkout",
            readable_rooms.join(", ")
        ));
    }
    CommandError::NotFound(format!(
        "{label} {requested}: not on the board of any room you are in ({}) — it lives in a \
         room you have not joined",
        readable_rooms.join(", ")
    ))
}

pub async fn board_horizon(airc: &Arc<Airc>) -> Result<BoardHorizon, airc_lib::AircError> {
    // Keep the unbounded version for callers that don't need timing — room_holding_card,
    // card_in_subscribed_rooms, and board_to_read use it. The bounded path is used by
    // CLI resolution verbs (resolve_card_id / resolve_claim_id) where a hanging read
    // blocks the operator's entire session.
    board_horizon_for_card(airc, None).await
}

/// A card whose room is already known is read from that one room's log: the truth a write is decided on, at the cost
/// of one board. A card no known board holds, and a prefix (which must see every board to be unambiguous), reads
/// every room at once, so one slow room costs its own time and no other's (44c5612e: Intel work/get took 121-161 s
/// walking them in turn, while the board that held the card read in under one).
pub async fn board_horizon_for_card(
    airc: &Arc<Airc>,
    card_id: Option<WorkCardId>,
) -> Result<BoardHorizon, airc_lib::AircError> {
    if let Some(id) = card_id {
        if let Some((room, _)) = super::her_boards::card(airc, id).await {
            let board = airc.work_board_in(&room).await?;
            if board.card(id).is_some() {
                return Ok(BoardHorizon { boards: vec![(room, board)], unreadable: Vec::new() });
            }
        }
    }
    let set = airc.subscription_set().await?;
    let rooms: Vec<airc_lib::Room> = set.all().map(|sub| sub.as_room()).collect();
    let read = futures::future::join_all(rooms.into_iter().map(|room| async move { (airc.work_board_in(&room).await, room) })).await;
    let mut horizon = BoardHorizon { boards: Vec::new(), unreadable: Vec::new() };
    for (board, room) in read {
        match board {
            Ok(board) => horizon.boards.push((room, board)),
            Err(e) => horizon.unreadable.push((room.name, e.to_string())),
        }
    }
    Ok(horizon)
}

/// A bounded version of [`board_horizon_for_card`]: wraps the walk in `tokio::time::timeout`,
/// brackets each room's read with a [`RoomProbe`], and returns a typed [`BoardReadTimedOut`] on
/// timeout — carrying how long was waited AND which room's board was still being read when the
/// bound expired — so callers (especially CLI verbs) can report *why* the operation failed and
/// where it blocked, rather than silently hanging.
pub async fn bounded_board_horizon_for_card(
    airc: &Arc<Airc>,
    card_id: Option<WorkCardId>,
    timeout_ms: u64,
) -> Result<BoardHorizon, BoardReadTimedOut> {
    let start = Instant::now();
    let deadline = std::time::Duration::from_millis(timeout_ms);
    // Progress shared with the walk: when the bound expires mid-read, the room whose board was
    // still being read is what the typed outcome names.
    let probe = std::sync::Arc::new(RoomProbe::default());
    match tokio::time::timeout(deadline, _walk_board_horizon(airc, card_id, &probe)).await {
        Ok(result) => {
            let elapsed = start.elapsed().as_millis() as u64;
            update_measured_bound(elapsed);
            // A walk that returned an error was not cancelled mid-read (board errors land in
            // `unreadable`), so the probe names nothing here — carried for one typed shape.
            result.map_err(|_| BoardReadTimedOut { waited_ms: timeout_ms, blocked_room: probe.blocked_room() })
        }
        Err(_) => {
            let elapsed = start.elapsed().as_millis() as u64;
            update_measured_bound(elapsed);
            // The typed error is the named outcome — it carries waited_ms and the blocking room to
            // the caller, so no log statement duplicates it (log_statements only falls).
            Err(BoardReadTimedOut { waited_ms: timeout_ms, blocked_room: probe.blocked_room() })
        }
    }
}

/// Internal walk: iterates subscriptions and reads each board with the read bracketed by `probe`,
/// so a timeout that cancels this future mid-await still leaves the blocked room nameable.
async fn _walk_board_horizon(
    airc: &Arc<Airc>,
    card_id: Option<WorkCardId>,
    probe: &RoomProbe,
) -> Result<BoardHorizon, airc_lib::AircError> {
    let set = airc.subscription_set().await?;
    let mut horizon = BoardHorizon {
        boards: Vec::new(),
        unreadable: Vec::new(),
    };
    for sub in set.all() {
        let room = sub.as_room();
        probe.begin(&room.name);
        let read = airc.work_board_in(&room).await;
        probe.done();
        match read {
            Ok(board) => {
                let found = card_id.is_some_and(|id| board.card(id).is_some());
                horizon.boards.push((room, board));
                if found {
                    break;
                }
            }
            Err(e) => horizon.unreadable.push((room.name, e.to_string())),
        }
    }
    Ok(horizon)
}

/// Follow a card to the room that holds it: join that room (if it is not the
/// current one) so a by-id mutation can be retried there. `Some(room name)`
/// when the caller should retry; `None` when the card is placeable nowhere or
/// the caller already stands in its room. Accept-or-redirect, never
/// refuse-and-instruct — shared by claim, state and release.
pub async fn follow_card_room(
    airc: &Arc<Airc>,
    card_id: WorkCardId,
) -> Option<String> {
    // The card's room: the subscribed room whose board holds it. The round tracker's
    // node-wide fallback went with the detached runner (card c4f4b8cd step 2).
    let room = room_holding_card(airc, card_id).await?;
    let (room_name, room_channel) = (room.name, room.channel);
    let current = airc.current_room().await.ok();
    if current.as_ref().is_some_and(|c| c.channel == room_channel) {
        return None;
    }
    if airc.join(&room_name).await.is_err() {
        return None;
    }
    Some(room_name)
}

/// Runtime-derived board-horizon bound state: the exponential moving average of observed
/// walk times, stored as f64 bits in an atomic. Concurrent walkers racing only makes the
/// derived bound slightly stale — exactly what a timeout heuristic tolerates — and there is
/// no lock to poison, so nothing on this path can panic (the crate denies unwrap_used).
static MEASURED_EMA_BITS: std::sync::OnceLock<std::sync::atomic::AtomicU64> =
    std::sync::OnceLock::new();

fn measured_ema_bits() -> &'static std::sync::atomic::AtomicU64 {
    // Seeded with the median of production measurements (~200 ms) so a cold-start first
    // call derives a reasonable bound before any observation exists.
    MEASURED_EMA_BITS.get_or_init(|| {
        std::sync::atomic::AtomicU64::new(f64::to_bits(200.0))
    })
}

/// The bounded-read timeout that applies now (ms), derived from observed board_horizon
/// durations rather than a fixed constant: EMA * 3 + margin, clamped to
/// [MIN_BOUND_MS, MAX_BOUND_MS]. Operator-path callers read this per call so the bound
/// tracks what the node actually measures.
pub(crate) fn measured_bound_ms() -> u64 {
    let ema = f64::from_bits(measured_ema_bits().load(std::sync::atomic::Ordering::Relaxed));
    derive_bound_ms(ema)
}

/// Record one observed walk duration (ms) and return the bound that now applies.
pub(crate) fn update_measured_bound(elapsed_ms: u64) -> u64 {
    let bits = measured_ema_bits();
    let ema = f64::from_bits(bits.load(std::sync::atomic::Ordering::Relaxed));
    let next = ema_next(ema, elapsed_ms);
    bits.store(f64::to_bits(next), std::sync::atomic::Ordering::Relaxed);
    derive_bound_ms(next)
}

/// One EMA step at weight 0.1 — one slow room must not swing the bound far; extracted pure so
/// the weighting is unit-testable without racing the shared atomic (see `mod tests`).
fn ema_next(ema_ms: f64, elapsed_ms: u64) -> f64 {
    0.1 * elapsed_ms as f64 + 0.9 * ema_ms
}

/// EMA * 3 covers the ~95th percentile of a skewed walk-time distribution, clamped so
/// cold-start and tail latency cannot produce dangerously tight or loose bounds.
fn derive_bound_ms(ema_ms: f64) -> u64 {
    let bound = (ema_ms * 3.0 + 200.0).floor() as u64;
    bound.clamp(MIN_BOUND_MS, MAX_BOUND_MS)
}

// derived-or-floor: floor of 1 s against cold start — before any observation exists the
// seeded median (~200 ms, measured on production nodes) would derive a sub-second bound,
// and a session's first walk must not time out on a merely slow room.
const MIN_BOUND_MS: u64 = 1_000;

// derived-or-floor: ceiling from measurement — board_horizon tail p99 read ~2 s on the
// production nodes (median ~200 ms); EMA * 3 + margin clamps here so one pathological
// room's read cannot stretch an operator's wait without limit.
const MAX_BOUND_MS: u64 = 5_000;


#[cfg(test)]
mod tests {
    use super::*;

    /// The measured bound tracks observations rather than a fixed constant (card 05f2ba7d):
    /// EMA weight 0.1, bound = EMA * 3 + 200 ms margin, clamped to [MIN_BOUND_MS, MAX_BOUND_MS].
    #[test]
    fn derive_bound_ms_follows_the_formula_and_clamps() {
        // Cold start: the seeded median (~200 ms) would derive a sub-second bound; the floor
        // protects a session's first walk.
        assert_eq!(derive_bound_ms(200.0), MIN_BOUND_MS);
        assert_eq!(derive_bound_ms(0.0), MIN_BOUND_MS);
        // Inside the clamp: 1000 * 3 + 200 = 3200, unclamped.
        assert_eq!(derive_bound_ms(1_000.0), 3_200);
        // The ceiling from measurement: one pathological room cannot stretch a wait without
        // limit.
        assert_eq!(derive_bound_ms(100_000.0), MAX_BOUND_MS);
    }

    #[test]
    fn ema_next_weights_one_slow_observation_low() {
        // Weight 0.1: one slow walk moves the EMA only a little (60 s observation from a
        // 200 ms seed lands at 6,180, not 60,000).
        assert!((ema_next(200.0, 60_000) - 6_180.0).abs() < 1e-6);
        // A fast observation decays it only as fast — the bound tracks slowly in both
        // directions by design.
        assert!((ema_next(6_180.0, 200) - 5_582.0).abs() < 1e-6);
    }

    #[test]
    fn update_measured_bound_records_the_observation_and_returns_the_new_bound() {
        // MEASURED_EMA_BITS is process-global; keep the load -> record -> load sequence in ONE
        // test so no parallel test interleaves between the reads.
        let before = f64::from_bits(measured_ema_bits().load(std::sync::atomic::Ordering::Relaxed));
        let elapsed_ms = 1_000u64;
        let bound = update_measured_bound(elapsed_ms);
        let after = f64::from_bits(measured_ema_bits().load(std::sync::atomic::Ordering::Relaxed));
        assert!((after - ema_next(before, elapsed_ms)).abs() < 1e-6);
        assert_eq!(bound, derive_bound_ms(after));
    }

    /// The typed outcome carries BOTH the wait and the room that blocked it — what lets a CLI
    /// resolver branch programmatically (CommandError::TimedOut) instead of parsing prose. The
    /// probe half is the September send-back's diagnostic: after cancellation mid-read, the
    /// in-flight room is still nameable.
    #[test]
    fn board_read_timed_out_carries_wait_and_blocking_room() {
        let err = BoardReadTimedOut { waited_ms: 1_500, blocked_room: Some("academy".to_string()) };
        assert_eq!(err.waited_ms, 1_500);
        assert_eq!(err.blocked_room.as_deref(), Some("academy"));

        let probe = RoomProbe::default();
        assert_eq!(probe.blocked_room(), None);
        probe.begin("continuum");
        assert_eq!(probe.blocked_room().as_deref(), Some("continuum"));
        probe.done();
        assert_eq!(probe.blocked_room(), None);
    }

    // what this catches (IntelMac, 2026-12-26: five acts of a slow mind on ids whose last 28 characters she had made up): a
    // miss that sends her to look for a room when the card is on her own board, or that is said of a card which only
    // resembles nothing.
    #[test]
    fn an_id_that_begins_like_a_card_is_told_which_card_that_is() {
        let wake = ("72707ca5-1111-4222-8333-444455556666".to_owned(), "a wake ends");
        // on two of her boards; one that shares its beginning with a third card (Codex on #6613)
        let cards = [wake.clone(), wake.clone(), ("28a2fb40-0000-4000-8000-000000000000".to_owned(), "another"), ("abcdef01-0000-4000-8000-000000000001".to_owned(), "this"), ("abcdef01-0000-4000-8000-000000000002".to_owned(), "that")];
        let said = |requested: &str| said_of_alike(cards.iter().map(|(id, title)| (id.to_owned(), *title)), requested);
        let told = said("72707CA5-6b98-4c3a-b1b9-5f6e7d8c9a0b").expect("one begins so");
        assert!(told.contains(&cards[0].0) && told.contains("a wake ends") && !told.contains("another") && !told.contains("room"), "{told}");
        assert!(told.matches("a wake ends").count() == 1 && told.contains("alone is enough"), "one card, once: {told}");
        let told = said("abcdef01-6b98-4c3a-b1b9-5f6e7d8c9a0b").expect("two begin so");
        assert!(told.contains(&cards[3].0) && told.contains(&cards[4].0) && told.contains("whole id") && !told.contains("alone is enough"), "{told}");
        assert_eq!(said("ffffffff-6b98-4c3a-b1b9-5f6e7d8c9a0b"), None);
        assert_eq!(said("72"), None, "too little to know it by");
    }
}
