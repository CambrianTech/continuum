//! A mind's window in the shared pool is what she needs, granted from her measured requirement;
//! never the pool divided by a count (Joel, 2026-11-03: "It's all about what they need. System
//! accommodates it doesn't do stupid division"; "Stupid divisions or constants are always gonna
//! fail").
//!
//! [`DemandFollowing`] grants every mind her required tokens when the pool holds them all, and no
//! more: what is left stays unallocated in the shared pool, where any sequence may grow into it and
//! a mind whose need rises is granted it on the next tick. A slack share granted as a window would
//! be pinned by a turn in flight while another mind's real need went unmet (Cormac on #5733). When
//! the pool cannot hold every need, a turn in flight keeps at least what it holds (a grant never shrinks under a running
//! turn) and the rest share what remains in proportion to what each still needs, so every prompt
//! compresses to its grant instead of one mind being cut while another holds slack. The pool is
//! the engine's; paging a cold mind out and making the next one wait for admission are how the
//! node accommodates past it. [`super::window_sim`] validates the contract against today's equal
//! split; ONE-BUDGET slice 3b's solver replaces this policy with `cambrian-flex` claims.

use std::collections::BTreeMap;

use crate::inference::planning::window_allocator::Tokens;

mod lease;
#[cfg(test)]
pub(crate) use lease::dyno_seam;
pub use lease::is_grant_retiring;
pub use lease::{
    begin_grant_handoff, grant_with_reservations, hold_for_act, honoring_reservations,
    honoring_reservations_and_receipts, publish_at_the_act, reserve_attempt, settle, ActHold,
    DispatchState, DispatchWait, GrantHandoff, GrantReservation, HandoffRefused, ReserveRefused,
    TerminalReceipt,
};
pub(crate) use lease::{record_reclaimed_grant, record_refused_grant};

/// One publication of one mind's grant: monotonic and never reused in this process. A grant that
/// moves, or a new engine incarnation, takes a new revision, so a lease priced at an old one fails
/// even when the size came back (shrink then regrow to the same size is the ABA case a size compare
/// would miss).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct GrantRevision(u64);

impl GrantRevision {
    /// A test's revision literal (production revisions are only issued at a publish).
    #[cfg(test)]
    pub(crate) const fn test(n: u64) -> Self {
        Self(n)
    }

    /// The next revision this process has never issued.
    fn issue() -> Self {
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
        Self(NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed))
    }
}

/// The grant owner that issued a revision: one per process (the serving daemon's grant table), so
/// a revision from another owner (another core on the grid, a restarted one) is never this one's.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct GrantOwner(uuid::Uuid);

impl GrantOwner {
    /// The owner's id on a wire (a residency or grant registered with an engine names it).
    pub fn id(&self) -> uuid::Uuid {
        self.0
    }

    /// This process's grant owner.
    pub fn this_process() -> Self {
        static OWNER: std::sync::OnceLock<GrantOwner> = std::sync::OnceLock::new();
        *OWNER.get_or_init(|| GrantOwner(uuid::Uuid::new_v4()))
    }
}

/// What a request is priced against: her grant's size and its IDENTITY, the revision that
/// published it on which engine incarnation by which owner. A reserve compares the identity,
/// never the size.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GrantLease {
    pub tokens: u32,
    pub revision: GrantRevision,
    /// The engine incarnation the grant is on (pid, OS start time, port: a restarted pid is another).
    pub engine: Option<crate::inference::engine_residency::EngineIncarnation>,
    pub owner: GrantOwner,
}

impl GrantLease {
    /// The same publication of the same grant: revision, incarnation and owner.
    pub fn same_identity(&self, other: &GrantLease) -> bool {
        (self.revision, self.engine, self.owner) == (other.revision, other.engine, other.owner)
    }
}

/// Stamp `next`'s revisions against `current` (what is published now): a mind whose grant is
/// unchanged on the same engine incarnation keeps her revision; any other takes a new one.
pub fn stamp_revisions(current: Option<&PoolGrants>, next: &mut PoolGrants) {
    let same_engine = current.filter(|c| c.engine == next.engine);
    let revisions = next
        .by_mind
        .iter()
        .map(|(mind, tokens)| {
            let kept = same_engine
                .filter(|c| c.grant_for(*mind) == Some(*tokens))
                .and_then(|c| c.revisions.get(mind).copied());
            (*mind, kept.unwrap_or_else(GrantRevision::issue)) // unwrap_or_else: a moved grant (or a new engine) takes a new revision
        })
        .collect();
    next.revisions = revisions;
}

/// What the serving daemon grants the local minds on its engine's pool, each by her persona id.
/// Published on every tick that moves a grant; a mind's binding follows hers.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PoolGrants {
    /// The engine's pool: every token its KV holds.
    pub pool_tokens: u32,
    /// The most one sequence may hold: the pool itself on a shared pool (capped at the trained
    /// window), a slot's window on fixed slots. No grant exceeds it.
    pub per_sequence_cap: u32,
    pub by_mind: BTreeMap<uuid::Uuid, u32>,
    /// The engine incarnation these grants are on, as the serving layer reads it
    /// (`LlamaServerControl::served_incarnation`); a new one re-issues every revision.
    pub engine: Option<crate::inference::engine_residency::EngineIncarnation>,
    /// Each mind's grant revision ([`stamp_revisions`]).
    pub revisions: BTreeMap<uuid::Uuid, GrantRevision>,
    /// Each mind owed a seat, at the publication she became owed (the dispatch owner's queue, oldest
    /// first by value). A waiting mind reads her place in it ([`Self::owed_rank`]), never the churn.
    pub owed: BTreeMap<uuid::Uuid, u64>,
}

impl PoolGrants {
    /// How many owed minds wait ahead of her (owed at an earlier publication, ties by id), when she
    /// is owed. `None` when she is not owed: granted, or not waiting on this pool.
    pub fn owed_rank(&self, persona: uuid::Uuid) -> Option<usize> {
        let since = *self.owed.get(&persona)?;
        Some(
            self.owed
                .iter()
                .filter(|(mind, at)| (**at, **mind) < (since, persona))
                .count(),
        )
    }

    /// Her grant, when she is one of the minds on this pool.
    pub fn grant_for(&self, persona: uuid::Uuid) -> Option<u32> {
        self.by_mind.get(&persona).copied()
    }

    /// Her grant with the revision that published it.
    pub fn lease_for(&self, persona: uuid::Uuid) -> Option<GrantLease> {
        Some(GrantLease {
            tokens: self.grant_for(persona)?,
            revision: *self.revisions.get(&persona)?,
            engine: self.engine,
            owner: GrantOwner::this_process(),
        })
    }
}

static GRANTS: std::sync::OnceLock<tokio::sync::watch::Receiver<Option<PoolGrants>>> =
    std::sync::OnceLock::new();

/// Install the serving daemon's grants as the process-wide readable seam, beside
/// `install_serving_state`. Set once; a second call is ignored. `true` iff this call installed it.
pub fn install_grants(rx: tokio::sync::watch::Receiver<Option<PoolGrants>>) -> bool {
    GRANTS.set(rx).is_ok()
}

/// A receiver of the published grants, for a waiter that must wake when they change
/// ([`super::mind_window::grants_waiter`]). `None` before the serving daemon installs them.
pub fn grants_receiver() -> Option<tokio::sync::watch::Receiver<Option<PoolGrants>>> {
    GRANTS.get().cloned()
}

/// Her current grant on this node's engine: `None` before the daemon installs its grants, before
/// the engine serves, or while she has none yet. A `watch` borrow, no I/O.
pub fn current_grant(persona: uuid::Uuid) -> Option<u32> {
    GRANTS.get()?.borrow().as_ref()?.grant_for(persona)
}

/// Her current grant and its revision: what a request is priced against and reserved by.
pub fn current_lease(persona: uuid::Uuid) -> Option<GrantLease> {
    GRANTS.get()?.borrow().as_ref()?.lease_for(persona)
}

/// Where a mind waiting for her window stands in the latest publication.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WaitingPlace {
    /// She holds a grant: her wait is answered.
    Granted,
    /// She is owed a seat behind this many owed minds.
    Owed { ahead: usize },
    /// Neither granted nor owed: the dispatch owner has not queued her.
    Unqueued,
}

/// Her place in the latest publication, or `None` when no grants are published in this process.
pub fn waiting_place(persona: uuid::Uuid) -> Option<WaitingPlace> {
    let grants = GRANTS.get()?.borrow();
    let grants = grants.as_ref()?;
    Some(
        match (grants.grant_for(persona), grants.owed_rank(persona)) {
            (Some(_), _) => WaitingPlace::Granted,
            (None, Some(ahead)) => WaitingPlace::Owed { ahead },
            (None, None) => WaitingPlace::Unqueued,
        },
    )
}

/// How wide one seat on this node's engine is: the most ONE mind may be granted, as the grant owner
/// reads it off the engine (one slot on fixed slots, the pool capped at the trained window on a shared
/// one). Never the snapshot's equal share of the pool (`sequence_share`, a KV charge): an unreported
/// seat is [`SeatWindow::Unreported`], an absence, never a number standing in for one.
///
/// The M5, 2026-11-14: a 661,504-token pool holding 262,144 per sequence was published as 5 x 132,300,
/// and the grid named Benchy (148,818) and Atlas (135,619) unservable while their grants were 170,903
/// and 160,368 (958ea3056). Then the share stood in until the first grants evaluation, and at boot the
/// grid named three minds unservable against 110,387 = 551,936 / 5 (7f875ccfd, 07:52:26-27Z; the grant
/// owner reported 262,144 at 07:52:28Z).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SeatWindow {
    /// The grant owner has not read the engine's per-sequence limit: no grants are installed, or the
    /// last evaluation granted from nothing ([`NoGrants`]).
    Unreported,
    /// The most one sequence on this engine holds.
    Reported(Tokens),
}

impl SeatWindow {
    /// The seat a published grants value reports, if any.
    pub fn of(grants: Option<&PoolGrants>) -> Self {
        match grants.and_then(|g| Tokens::new(g.per_sequence_cap)) {
            Some(cap) => Self::Reported(cap),
            None => Self::Unreported,
        }
    }

    /// The width as a wire number where 0 already means unknown (a capacity beacon, the health line).
    pub fn wire_tokens(self) -> u32 {
        match self {
            Self::Reported(cap) => cap.get(),
            Self::Unreported => 0,
        }
    }
}

/// This node's seat, as the grant owner last reported it. A `watch` borrow, no I/O.
pub fn current_seat() -> SeatWindow {
    match GRANTS.get() {
        Some(rx) => SeatWindow::of(rx.borrow().as_ref()),
        None => SeatWindow::Unreported,
    }
}

/// Why one grants evaluation granted nobody: every way `grant_inputs` has nothing to grant from,
/// typed (card 5e79e1c1; Codex: "type those truthfully").
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NoGrants {
    /// The engine does not serve yet (relaunching, faulted, not adopted).
    NotReady,
    /// The engine serves but reported a 0-token per-sequence window.
    ServedWindowZero,
    /// The engine reported no pool (`context_geometry.allocated_tokens` = 0).
    PoolZero,
    /// The served model is not in the registry, so its trained window is unknown.
    ModelUnresolved,
}

/// Why a measured mind's requirement entered no demand on one evaluation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Excluded {
    /// Her requirement has no observed need yet.
    NeedUnobserved,
    /// Her requirement has no wish.
    NoWish,
    /// Her target rounds to no tokens.
    NoTarget,
}

/// One run of the grants publisher, published EVERY time it runs, changed or not: the grants it
/// published with, and, when it granted nobody, why; and each requirement it left out, and why. One
/// value, so a mind reads her grant and its reason from the same evaluation, never two watches.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GrantEvaluation {
    /// Rises by one per evaluation: a waiter waits for one newer than what it saw.
    pub seq: u64,
    /// When this evaluation began reading its inputs: a mind measured before it is in them.
    pub started: std::time::Instant,
    /// The publisher's own interval between evaluations: a waiter that sees none begin within two
    /// of them knows the publisher stalled (`mind_window::WindowRefused::PublisherSilent`).
    pub cadence: std::time::Duration,
    pub engine: Option<crate::inference::engine_residency::EngineIncarnation>,
    /// The grants current after this evaluation (`None` when none are published).
    pub grants: Option<PoolGrants>,
    /// Why nobody could be granted; `None` when the inputs were there.
    pub nobody: Option<NoGrants>,
    /// Each requirement this evaluation could not turn into a demand.
    pub excluded: BTreeMap<uuid::Uuid, Excluded>,
    /// Each demand that reached the publisher and holds no grant after it, and why (Codex on #5890:
    /// a demand waiting for room is not one that never arrived).
    pub waiting: BTreeMap<uuid::Uuid, Waiting>,
}

/// Why a demand the publisher received holds no grant after its evaluation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Waiting {
    /// Her need is above what one sequence holds: no grant can seat her.
    NeedAboveCeiling { need: u32, ceiling: u32 },
    /// Her need is above the whole pool.
    NeedAbovePool { need: u32, pool: u32 },
    /// Her own grant is being reclaimed: she is regranted after its receipt.
    Reclaiming,
    /// Cells are being reclaimed for her from holders that are not acting: she is granted after the
    /// engine's reclaim receipt (CONTINUUM-ENGINE 4.9 P3).
    ForReclaim,
    /// Every holder that could make room is mid-act (`acting` of them): her act begins when one ends.
    BehindActs { acting: usize },
    /// Seatable, owed nothing and not granted: the publisher left her out, which it should never
    /// do. Named, so a live read shows the defect instead of a reason it does not have.
    Unplaced,
}

impl GrantEvaluation {
    /// Why `persona` holds no grant after this evaluation; `None` when she holds one.
    pub fn ungranted(&self, persona: uuid::Uuid) -> Option<Ungranted> {
        if self
            .grants
            .as_ref()
            .and_then(|g| g.grant_for(persona))
            .is_some()
        {
            return None;
        }
        Some(
            match (
                self.nobody,
                self.excluded.get(&persona),
                self.waiting.get(&persona),
            ) {
                (Some(nobody), _, _) => Ungranted::Nobody(nobody),
                (None, Some(excluded), _) => Ungranted::Excluded(*excluded),
                (None, None, Some(waiting)) => Ungranted::Waiting(*waiting),
                (None, None, None) => Ungranted::NotADemand,
            },
        )
    }
}

/// Why one mind holds no grant after an evaluation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Ungranted {
    /// The publisher could grant nobody.
    Nobody(NoGrants),
    /// Her requirement was there and left out.
    Excluded(Excluded),
    /// Her demand reached the publisher and waits, for the named reason.
    Waiting(Waiting),
    /// The publisher had inputs, but no requirement of hers reached it.
    NotADemand,
}

impl Ungranted {
    /// Her turn comes once room opens: cells are being reclaimed for her, every holder is mid-act,
    /// or the engine is relaunching.
    /// She waits for a later evaluation, never fails her turn (Joel, 2026-11-09: "get what it needs
    /// and wait its turn"). Her own seat being RECLAIMED is waited out too: the window is decided
    /// before her act's custody guard is taken (`MindTurn` at admission), and warm-ahead never begins
    /// on a retiring grant (`MindTurn::try_begin`), so a turn waiting here holds nothing the reclaim
    /// takes. Ending her turn instead cost Aris three turns in fifteen minutes on the M5 under P3
    /// (26512dc03, 2026-11-16 06:22-06:37Z; card d50e8e66, Joel: "Have we taken away persona freedom
    /// and agency?"). Every other reason names a defect.
    pub fn awaits_room(&self) -> bool {
        matches!(
            self,
            Self::Waiting(Waiting::ForReclaim | Waiting::Reclaiming | Waiting::BehindActs { .. })
                | Self::Nobody(NoGrants::NotReady)
        )
    }
}

impl std::fmt::Display for Ungranted {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Nobody(why) => write!(f, "the grants publisher could grant nobody: {why:?}"),
            Self::Excluded(why) => {
                write!(f, "her requirement was left out of the demands: {why:?}")
            }
            Self::Waiting(why) => write!(
                f,
                "her demand reached the grants publisher and waits: {why:?}"
            ),
            Self::NotADemand => f.write_str("no requirement of hers reached the grants publisher"),
        }
    }
}

static EVALUATIONS: std::sync::OnceLock<tokio::sync::watch::Receiver<Option<GrantEvaluation>>> =
    std::sync::OnceLock::new();

/// Install the grants publisher's evaluations beside its grants ([`install_grants`]). Set once.
pub fn install_evaluations(rx: tokio::sync::watch::Receiver<Option<GrantEvaluation>>) -> bool {
    EVALUATIONS.set(rx).is_ok()
}

/// A receiver of the publisher's evaluations: what an ungranted mind waits on. `None` before the
/// serving daemon installs them.
pub fn evaluations_receiver() -> Option<tokio::sync::watch::Receiver<Option<GrantEvaluation>>> {
    EVALUATIONS.get().cloned()
}

/// How many demand moves there have been: every listener holds its own receiver, so each sees every
/// move. A `Notify` woke one waiter of all the process's listeners (`notify_one`), so a second listener
/// (another daemon's in the test process, a relaunch's) took the wake meant for this one (the M5,
/// 2026-11-25: a_demand_move_publishes_the_grants_without_a_tick timing out under parallel load).
static DEMAND_MOVED: std::sync::LazyLock<tokio::sync::watch::Sender<u64>> =
    std::sync::LazyLock::new(|| tokio::sync::watch::Sender::new(0));

/// A mind became ready without a grant, or an act ended and its cells came free: the grants
/// publisher evaluates now, never at its next tick (RTOS rule 10; the M5 2026-11-15: every ready
/// mind waited up to a 5 s tick for a grant the free cells already held).
pub fn demand_moved() {
    DEMAND_MOVED.send_modify(|moves| *moves = moves.wrapping_add(1));
}

/// A listener's own receiver of demand moves, made before it waits (a move after this call is never
/// missed: its `changed()` resolves for it).
pub fn demand_moves() -> tokio::sync::watch::Receiver<u64> {
    DEMAND_MOVED.subscribe()
}

/// One measured mind's current demand on the pool: her floor and target, and whether a turn of hers
/// is in flight now. A mind not measured yet has no `Demand`: there is no number to grant her
/// (`Measure::Unmeasured`), and her first view measures her.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Demand<K> {
    pub mind: K,
    /// The least her turn holds: below it she cannot think (the median of her held turns, else her
    /// wish). Never trimmed here; a need above what one sequence holds waits.
    pub need: Tokens,
    /// What she would read whole (her wish with headroom), granted when the pool holds every target.
    pub target: Tokens,
    /// Her wish without headroom: a grant that covers it is kept; one that does not grows to her
    /// target, so headroom is room to grow into (about one regrant per headroom of growth).
    pub wish: Tokens,
    pub in_flight: bool,
    /// She has completed a turn since her grant last changed (the fair publisher reads it off her
    /// receipts): only then may her grant shrink toward her share, never under a view she began on it.
    pub settled: bool,
    /// The most she may be granted: what one sequence of the engine can hold.
    pub ceiling: u32,
}

impl Demand<uuid::Uuid> {
    /// Her requirement as a demand on a pool whose one sequence holds `ceiling`, on a model trained
    /// to `trained`, or why it is none. `in_flight`: a turn of hers runs now.
    pub fn of(
        r: &crate::inference::planning::window_allocator::LaneRequirement,
        trained: Tokens,
        ceiling: u32,
        in_flight: bool,
    ) -> Result<Self, Excluded> {
        use crate::inference::planning::window_allocator::Measure;
        // A bound is clamped to what one sequence holds (`Observed::within`); an exact need is not. A
        // wish no held turn has measured is no floor, only the most she might need: clamped to what
        // one sequence holds, so she is granted it and her first held turn measures her. Read as
        // exact, a wish above the ceiling was never granted, never held, never measured: every act
        // refused for good (BigMama, Sahar on 10523b95e: 'NeedAboveCeiling need127103 ceiling58112'
        // while her fit was 28,928). A declared size stays a hard floor (an authored requirement),
        // and the wish never enters `Observed`, so no ring reader can take it for a sample (Codex).
        let observed = r
            .measure
            .observed_need()
            .ok_or(Excluded::NeedUnobserved)?
            .map(|need| need.min(trained));
        let need = match (r.measure, Tokens::new(ceiling)) {
            (Measure::Wished { .. }, Some(ceiling)) => observed.value().min(ceiling),
            _ => observed.within(ceiling),
        };
        let wish = r.wish.ok_or(Excluded::NoWish)?.min(trained);
        // Her target is room to grow over what her turns hold (her held need with the sent
        // headroom), and never less than what her view holds at full detail (her wish, measured
        // from her items at their whole level, never from a render a grant collapsed). A grant is a
        // ceiling, not an allocation: KV is paged on use, and the act's priced allocation decides how
        // much of it an act holds (`continuum_context::allocation::priced`). Below her wish, her
        // view collapses at every start, her next demand is measured from the collapse, and the
        // grant sized from it falls again (Aris on the M5, 2026-11-13, 2b17c41df: 109,745 -> 43,807
        // alone on a 247,040-token pool, six re-reads of one file, no edit). Growing past it stays
        // a priced decision, never "fill because the pool has room" (the M5, 2026-11-07: targets of
        // 150-557k from untrimmed demand grew grants to 197k, 71 acts vs 158; 7b7a696a).
        let headroom = crate::inference::planning::serving_plan::SENT_HEADROOM;
        let target = Tokens::new((f64::from(need.get()) * headroom) as u32)
            .ok_or(Excluded::NoTarget)?
            .max(wish)
            .min(trained);
        Ok(Demand {
            mind: r.persona,
            need,
            target,
            wish,
            in_flight,
            // read off her receipts by the fair publisher, which owns them (`publish_at_the_act`)
            settled: false,
            ceiling,
        })
    }
}

/// Grants every mind a window from the pool, given every mind's current demand and the grants
/// they hold now.
pub trait WindowPolicy<K> {
    fn grant(
        &mut self,
        demands: &[Demand<K>],
        held: &BTreeMap<K, u32>,
        pool_tokens: u32,
    ) -> BTreeMap<K, u32>;
}

/// Demand-following over one shared pool. A grant is never below a mind's need: below it she cannot
/// hold her turn, so a sub-need window is the hard cut Joel ruled out ("System accommodates it doesn't
/// do stupid division"), and on the M5 on 2026-11-03 proportional shares of a 2,048-token launch pool
/// bound every resident to 409-819 tokens and rebound them every few seconds. So:
/// - her want is her need, capped at what one sequence holds; a mind already holding at least her need
///   keeps what she holds, so a drifting estimate never rebinds her (each rebind resizes her view and
///   costs her prompt cache: the M5 rebound all four every 2-3 minutes);
/// - when the wants fit but the targets do not, the surplus above every need is shared toward the
///   targets in proportion to each mind's remaining growth, never leaving room idle; a grant shrinks
///   toward her share only once she has served on it, and drift within one headroom never rebinds;
/// - when the wants do not all fit, surplus is reclaimed first: a mind not in a turn gives back what
///   she holds above her need; a turn in flight keeps what it holds;
/// - when the needs still do not all fit, minds are admitted in order (turns in flight, then minds
///   already holding a grant, then the rest as given), each with her whole need or nothing. A mind
///   left out keeps her current binding and is admitted when the pool has room (the engine's
///   admission queues her turn); she is never granted a fraction of what she needs.
pub struct DemandFollowing;

impl<K: Ord + Copy> WindowPolicy<K> for DemandFollowing {
    fn grant(
        &mut self,
        demands: &[Demand<K>],
        held: &BTreeMap<K, u32>,
        pool_tokens: u32,
    ) -> BTreeMap<K, u32> {
        // Her need is never trimmed: a need above what one sequence can hold right now (a small pool)
        // waits for room. The model's own trained limit is applied by the caller before this.
        // What she holds, as the policy reads it. A settled mind with no turn in flight holds no more
        // than her target: what she holds above it is released at her next view start (the M5,
        // 2026-11-07, 19426f454: grants grown to 197k toward untrimmed demand made every act slower,
        // 71 acts and a 104 s median against 158 and 50 s the hour before; Fable on 7b7a696a). A mind
        // that has not served on her grant, or whose turn is in flight, keeps all of it.
        let holds = |d: &Demand<K>| {
            let held = held.get(&d.mind).copied().unwrap_or(0).min(d.ceiling); // unwrap_or: a mind with no grant yet holds nothing
            match d.settled && !d.in_flight {
                true => held.min(d.target.get().min(d.ceiling)),
                false => held,
            }
        };
        // Only a mind who holds nothing is dropped for a need above what one sequence holds now (she
        // waits). A holder whose need outgrew it keeps what she holds as her need: her binding stays
        // counted, so it can never be bound beside the pool uncounted (Cormac on #5745: A holding 40k,
        // need 70k, dropped while B was granted 60k bound 100k on a 65,536 pool).
        let need = |d: &Demand<K>| match d.need.get() > d.ceiling {
            true => holds(d),
            false => d.need.get(),
        };
        let demands: Vec<&Demand<K>> = demands.iter().filter(|d| need(d) > 0).collect();
        let demands = demands.as_slice();
        // What each mind keeps when there is room for everyone: at least her need, and what she already
        // holds when that is more (no shrink for drift).
        let want = |d: &Demand<K>| need(d).max(holds(d));
        let total =
            |f: &dyn Fn(&Demand<K>) -> u32| demands.iter().map(|d| u64::from(f(d))).sum::<u64>();
        let pool = u64::from(pool_tokens);
        // Every mind's target, never below what she needs. When every target fits, every mind is
        // sized to it, settled or not: a mind settled at a small grant stayed there with the pool
        // three-quarters free (the M5, 2026-11-04 07:40Z: 14,445 / 14,242 / 18,213 beside one
        // 262,144, so three views kept 81-88 tokens of history and turned over on every act). A mind
        // holding more keeps it while everything still fits with it (no rebind for drift), and gives
        // back only what the others' targets need.
        // A grant only grows while everything fits, so no regime flip ever rebinds her (each flip rebound
        // all four residents: 22 rebinds in 15 minutes on the M5, d47c5c2a6); a turn in flight keeps
        // what it holds even when the others' targets need it back.
        let target = |d: &Demand<K>| match d.in_flight {
            true => d.target.get().min(d.ceiling).max(need(d)).max(holds(d)),
            false => d.target.get().min(d.ceiling).max(need(d)),
        };
        // A grant that still covers her wish is kept; only a wish that outgrew it grows her, to her
        // target. Growing on every upward move of a target that is recomputed every act regranted
        // most acts (Cormac on #5758).
        let keep_or_grow = |d: &Demand<K>| match holds(d) >= d.wish.get().min(d.ceiling) {
            true => holds(d).max(need(d)),
            false => target(d).max(holds(d)),
        };
        if total(&keep_or_grow) <= pool {
            return demands.iter().map(|d| (d.mind, keep_or_grow(d))).collect();
        }
        if total(&target) <= pool {
            return demands.iter().map(|d| (d.mind, target(d))).collect();
        }
        // Every want fits but not every target: the surplus above the needs is shared toward the
        // targets in proportion to each mind's remaining growth (flexbox's grow, the principle the act
        // allocation searches by), so the largest demand gets the largest share. #5813 grew the smallest
        // growth first, and the largest demand was reached last on every publish (the M5, 2026-11-07
        // 08:46-09:46Z, a947e4ed1: Atlas granted 14,353 against a 111,165-token view, 18 acts at 42%
        // reuse, while the pool stayed with whoever was filled first; Fable and Cormac on 20b830fb).
        // A grant moves only where it may: a mind whose turn is in flight, or who has not served since
        // her grant last changed, never shrinks; a settled mind within one headroom of her share keeps
        // what she holds (no rebind for drift, Cormac on #5758); anyone else moves toward her share.
        // Every mind gets her low end, and what the low ends leave is filled in the same proportion.
        if total(&want) <= pool {
            let surplus = pool - total(&need);
            let growth = |d: &Demand<K>| u64::from(target(d) - need(d));
            // Positive here: the targets overflow the pool, which the wants fit, so some target is above its need.
            let growths: u64 = demands.iter().map(|d| growth(d)).sum();
            let share = |d: &Demand<K>| match u32::try_from(surplus * growth(d) / growths) {
                Ok(portion) => need(d) + portion,
                Err(_) => target(d), // a portion past u32 is past any target
            };
            // Her low end and her high end. Only a settled mind holding more than one headroom above
            // her share gives anything back, and only down to her share; every other mind keeps her
            // want and grows toward her share when the room is there (a mind below her share is never
            // shrunk to feed another).
            let bounds = |d: &Demand<K>| -> (u32, u32) {
                let share = share(d);
                let held = holds(d);
                let above_band = f64::from(held)
                    > f64::from(share) * crate::inference::planning::serving_plan::SENT_HEADROOM;
                match d.settled && !d.in_flight && above_band {
                    true => (share, share),
                    false => (want(d), want(d).max(share)),
                }
            };
            let bounds: Vec<(u32, u32)> = demands.iter().map(|d| bounds(d)).collect();
            // Every low end is at most her want, and the wants fit: the low ends fit.
            let left = pool - bounds.iter().map(|(low, _)| u64::from(*low)).sum::<u64>();
            let room: u64 = bounds.iter().map(|(low, high)| u64::from(high - low)).sum();
            return demands
                .iter()
                .zip(&bounds)
                .map(|(d, &(low, high))| {
                    let range = u64::from(high - low);
                    let add = match room <= left {
                        true => range,
                        false => left * range / room,
                    };
                    // `add` is at most `range`, a u32 difference.
                    (
                        d.mind,
                        low + u32::try_from(add).map_or(high - low, |add| add),
                    )
                })
                .collect();
        }
        // Surplus reclaimed: only a turn in flight keeps more than its need.
        let reclaimed = |d: &Demand<K>| match d.in_flight {
            true => want(d),
            false => need(d),
        };
        if total(&reclaimed) <= pool {
            return demands.iter().map(|d| (d.mind, reclaimed(d))).collect();
        }
        // Not every need fits. What every holder is bound to is already spent: a holder's binding is
        // her floor (down to her need when she is not in a turn and holds more; a turn in flight keeps
        // what it holds), so a mind left out never adds to what the pool carries (Cormac on #5745: A
        // grown first while B kept her 25k bound 75k on a 65,536 pool). Growth and newcomers are
        // admitted whole, in order (turns in flight, holders, the rest), from what the floors leave.
        let floor = |d: &Demand<K>| match (d.in_flight, held.contains_key(&d.mind)) {
            (true, _) => holds(d),
            (false, true) => holds(d).min(need(d)),
            (false, false) => 0,
        };
        let mut left = pool.saturating_sub(total(&floor));
        let rank = |d: &Demand<K>| match (d.in_flight, held.contains_key(&d.mind)) {
            (true, _) => 0,
            (false, true) => 1,
            (false, false) => 2,
        };
        let mut order: Vec<&Demand<K>> = demands.to_vec();
        order.sort_by_key(|d| rank(d)); // stable: within a rank, the caller's order
        let mut grants = BTreeMap::new();
        for d in order {
            let target = reclaimed(d).max(floor(d));
            let growth = u64::from(target - floor(d));
            let amount = match growth <= left {
                true => {
                    left -= growth;
                    target
                }
                false => floor(d), // no room to grow: she keeps her floor (0 = a newcomer waits)
            };
            if amount > 0 {
                grants.insert(d.mind, amount);
            }
        }
        grants
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use crate::inference::planning::window_allocator::observed::Observed;
    use crate::inference::planning::window_allocator::test_tokens as t;

    /// A mind whose need is her target (a wish with no held turn yet).
    fn demand(mind: u32, need: u32, in_flight: bool, ceiling: u32) -> Demand<u32> {
        Demand {
            mind,
            need: t(need),
            target: t(need),
            wish: t(need),
            in_flight,
            settled: true,
            ceiling,
        }
    }

    // what this catches (Codex on card 06254dcc): a waiting mind's place read wrong, which her grant
    // wait counts as progress. Minds owed at the same publication are one cohort, ordered by id as the
    // dispatch owner iterates them; a mind not owed has no rank, which is not rank zero.
    #[test]
    fn her_rank_counts_older_cohorts_then_ids_and_absent_is_not_rank_zero() {
        let mind = uuid::Uuid::from_u128;
        let grants = PoolGrants {
            owed: BTreeMap::from([(mind(1), 7), (mind(2), 9), (mind(3), 9), (mind(4), 12)]),
            ..PoolGrants::default()
        };
        assert_eq!(
            grants.owed_rank(mind(1)),
            Some(0),
            "the oldest waits behind no one"
        );
        assert_eq!(
            grants.owed_rank(mind(2)),
            Some(1),
            "same publication as mind 3: the lower id goes first"
        );
        assert_eq!(
            grants.owed_rank(mind(3)),
            Some(2),
            "behind the older one and her cohort's lower id"
        );
        assert_eq!(grants.owed_rank(mind(4)), Some(3));
        assert_eq!(
            grants.owed_rank(mind(5)),
            None,
            "not owed: no rank, never rank zero"
        );
    }

    // what this catches: a window divided by a count (Joel, 2026-11-03: "What a mind needs not what
    // you dictate"). Minds that fit get exactly what they need, never an equal split, never past one
    // sequence's ceiling; what is left stays in the pool, granted to no one.
    #[test]
    fn every_mind_gets_what_she_needs_and_the_rest_stays_in_the_pool() {
        let pool = 257_536;
        let demands = [
            demand(1, 70_000, false, pool),
            demand(2, 20_000, false, pool),
            demand(3, 10_000, false, pool),
        ];
        let grants = DemandFollowing.grant(&demands, &BTreeMap::new(), pool);
        assert_eq!(
            grants,
            BTreeMap::from([(1, 70_000), (2, 20_000), (3, 10_000)])
        );
        let too_big =
            DemandFollowing.grant(&[demand(1, 40_000, false, 32_768)], &BTreeMap::new(), pool);
        assert!(
            too_big.is_empty(),
            "a need above what one sequence holds now waits, never trimmed: {too_big:?}"
        );
    }

    // what this catches (the M5, 2026-11-14: `grid.mind.unservable widest_window=132300` on 958ea3056,
    // then `widest_window=110387` at boot on 7f875ccfd): a seat read as the pool's equal share, first
    // always, then as a stand-in until the grant owner reported. The seat is the grant owner's
    // per-sequence limit, and before it reports there is no seat, never the share.
    #[test]
    fn a_seat_is_what_one_sequence_holds_and_unreported_until_the_grant_owner_reads_it() {
        let grants = |cap| PoolGrants {
            pool_tokens: 551_936,
            per_sequence_cap: cap,
            ..PoolGrants::default()
        };
        assert_eq!(
            SeatWindow::of(Some(&grants(262_144))),
            SeatWindow::Reported(t(262_144)),
            "the engine's per-sequence limit"
        );
        assert_eq!(
            SeatWindow::of(Some(&grants(262_144))).wire_tokens(),
            262_144
        );
        assert_eq!(
            SeatWindow::of(None),
            SeatWindow::Unreported,
            "no grants evaluation yet: no seat, never 110,387"
        );
        assert_eq!(
            SeatWindow::of(Some(&grants(0))),
            SeatWindow::Unreported,
            "a zero limit is no report"
        );
        assert_eq!(
            SeatWindow::Unreported.wire_tokens(),
            0,
            "the wire's own unknown"
        );
    }

    // what this catches (the M5, 2026-11-03, 2bbfa56c9): a grant below need. The 2,048-token launch
    // pool was shared in proportion, binding every resident to 409-819 tokens. A mind gets her whole
    // need or no grant (she keeps her binding and waits for room), never a fraction.
    #[test]
    fn a_grant_is_never_below_need_a_mind_that_does_not_fit_waits() {
        let grants = DemandFollowing.grant(
            &[
                demand(1, 20_000, false, 2_048),
                demand(2, 30_000, false, 2_048),
            ],
            &BTreeMap::new(),
            2_048,
        );
        assert!(
            grants.is_empty(),
            "a 2,048 pool holds no one's need: nobody is bound to a sliver: {grants:?}"
        );
        let pool = 65_536;
        let grants = DemandFollowing.grant(
            &[
                demand(1, 40_000, false, pool),
                demand(2, 20_000, false, pool),
                demand(3, 30_000, false, pool),
            ],
            &BTreeMap::new(),
            pool,
        );
        assert!(
            grants
                .iter()
                .all(|(m, g)| *g == [0, 40_000, 20_000, 30_000][*m as usize]),
            "whole needs only: {grants:?}"
        );
        assert!(grants.values().map(|&g| u64::from(g)).sum::<u64>() <= u64::from(pool));
        assert_eq!(
            grants.len(),
            2,
            "the third need does not fit and waits: {grants:?}"
        );
    }

    // what this catches (the M5, 2026-11-03): every resident rebound every 2-3 minutes as her estimate
    // drifted, each rebind resizing her view and dropping her prompt cache. Holding at least her need,
    // she keeps her grant; a turn in flight keeps what it holds even when room must be made.
    #[test]
    fn a_held_grant_survives_drift_and_a_running_turn_keeps_its_grant() {
        let pool = 257_536;
        let held = BTreeMap::from([(1, 50_000), (2, 30_000)]);
        // Targets as production builds them: her held need with the sent headroom (x1.25). A drift
        // inside the headroom keeps her grant; that headroom is what makes drift free (7b7a696a).
        let real = |m, need: u32| Demand {
            mind: m,
            need: t(need),
            target: t(need + need / 4),
            wish: t(need),
            in_flight: false,
            settled: true,
            ceiling: pool,
        };
        let drift = DemandFollowing.grant(&[real(1, 44_000), real(2, 31_000)], &held, pool);
        assert_eq!(
            drift[&1], 50_000,
            "her need drifted down inside her headroom: she keeps what she holds"
        );
        assert_eq!(
            drift[&2], 38_750,
            "her need rose above what she holds: she grows to her target"
        );
        let pool = 65_536;
        let held = BTreeMap::from([(1, 40_000), (2, 20_000)]);
        let tight = DemandFollowing.grant(
            &[
                demand(1, 20_000, true, pool),
                demand(2, 10_000, false, pool),
                demand(3, 30_000, false, pool),
            ],
            &held,
            pool,
        );
        assert_eq!(tight[&1], 40_000, "a turn in flight keeps what it holds");
        assert_eq!(
            tight[&2], 10_000,
            "a mind not in a turn gives back her surplus to make room"
        );
        assert!(
            !tight.contains_key(&3) || tight[&3] == 30_000,
            "a newcomer gets her whole need or waits"
        );
    }

    // what this catches (Cormac on #5745): ordered admission overspending the pool. A mind left out
    // keeps her binding, so what is bound (grants, plus the bindings of minds without one) never
    // exceeds the pool. A holds 40k rising to 50k, B holds 25k, pool 65,536: B's 25k is a floor, A
    // grows only into what is left.
    #[test]
    fn what_is_bound_never_exceeds_the_pool() {
        let pool = 65_536;
        let held = BTreeMap::from([(1, 40_000), (2, 25_000)]);
        let demands = [
            demand(1, 50_000, false, pool),
            demand(2, 25_000, false, pool),
            demand(3, 20_000, false, pool),
        ];
        let grants = DemandFollowing.grant(&demands, &held, pool);
        let bound: u64 = demands
            .iter()
            .map(|d| {
                u64::from(
                    grants
                        .get(&d.mind)
                        .copied()
                        .or_else(|| held.get(&d.mind).copied())
                        .unwrap_or(0),
                )
            })
            .sum();
        assert!(
            bound <= u64::from(pool),
            "bound {bound} on a {pool} pool: {grants:?}"
        );
        assert_eq!(
            grants.get(&2),
            Some(&25_000),
            "B keeps her binding as a floor"
        );
        assert!(
            grants.get(&1).is_some_and(|&g| g >= 40_000),
            "A keeps at least what she holds: {grants:?}"
        );
        assert!(
            !grants.contains_key(&3),
            "the newcomer waits: no room for her whole need"
        );
    }

    // what this catches (Cormac on #5745): a holder whose need outgrew one sequence dropped from the
    // grants while keeping her binding, so a newcomer's grant bound past the pool. She keeps what she
    // holds, counted; the newcomer is admitted only into what is left.
    #[test]
    fn a_holder_whose_need_outgrew_the_sequence_keeps_her_counted_binding() {
        let pool = 65_536;
        let held = BTreeMap::from([(1, 40_000)]);
        let demands = [
            demand(1, 70_000, false, pool),
            demand(2, 60_000, false, pool),
        ];
        let grants = DemandFollowing.grant(&demands, &held, pool);
        assert_eq!(
            grants.get(&1),
            Some(&40_000),
            "she keeps what she holds: {grants:?}"
        );
        let bound: u64 = demands
            .iter()
            .map(|d| {
                u64::from(
                    grants
                        .get(&d.mind)
                        .copied()
                        .or_else(|| held.get(&d.mind).copied())
                        .unwrap_or(0),
                )
            })
            .sum();
        assert!(
            bound <= u64::from(pool),
            "bound {bound} on a {pool} pool: {grants:?}"
        );
    }

    // what this catches (the M5, 2026-11-03, b7c815484): grants sized from her wish instead of her
    // need. Benchy's wish took the model's whole 262,144 of a 524,288 pool, Aiko's 104,015 and
    // Aris's 88,380, and Atlas got nothing. Every need is granted before any growth; the surplus then
    // goes to every mind in proportion to her remaining growth.
    #[test]
    fn needs_are_granted_before_any_target_and_targets_only_when_all_fit() {
        let pool = 524_288;
        let mind = |m, need, target| Demand {
            mind: m,
            need: t(need),
            target: t(target),
            wish: t(target),
            in_flight: false,
            settled: true,
            ceiling: 262_144,
        };
        let wishes = [
            mind(1, 70_000, 262_144),
            mind(2, 60_000, 104_015),
            mind(3, 50_000, 88_380),
            mind(4, 40_000, 90_000),
        ];
        let grants = DemandFollowing.grant(&wishes, &BTreeMap::new(), pool);
        // 220,000 of needs leave 304,288, shared in proportion to growths 192,144 / 44,015 / 38,380 / 50,000.
        assert_eq!(
            grants,
            BTreeMap::from([(1, 250_154), (2, 101_268), (3, 85_985), (4, 86_880)]),
            "every need first, then the surplus: {grants:?}"
        );
        let modest = [
            mind(1, 70_000, 100_000),
            mind(2, 60_000, 104_015),
            mind(3, 50_000, 88_380),
            mind(4, 40_000, 90_000),
        ];
        let grants = DemandFollowing.grant(&modest, &BTreeMap::new(), pool);
        assert_eq!(
            grants,
            BTreeMap::from([(1, 100_000), (2, 104_015), (3, 88_380), (4, 90_000)]),
            "every target fits: each reads whole"
        );
    }

    // what this catches (the M5, 2026-11-04 07:40Z): three minds settled at their needs beside one
    // holding most of the pool, so their views kept 81-88 tokens of history and turned over on every
    // act (55 turnovers in 66 acts, prefix reuse 0 on 46 of 69). Every target fits once the large
    // holder gives back what she holds above hers: everyone is sized to her target. When everything
    // fits as held, nobody shrinks.
    #[test]
    fn every_mind_grows_to_her_target_when_every_target_fits() {
        let pool = 323_840;
        let mind = |m, need, target| Demand {
            mind: m,
            need: t(need),
            target: t(target),
            wish: t(target),
            in_flight: false,
            settled: true,
            ceiling: 262_144,
        };
        let demands = [
            mind(1, 19_384, 78_000),
            mind(2, 14_499, 35_000),
            mind(3, 16_004, 51_000),
            mind(4, 14_477, 42_000),
        ];
        let held = BTreeMap::from([(1, 262_144), (2, 14_445), (3, 18_213), (4, 14_242)]);
        let grants = DemandFollowing.grant(&demands, &held, pool);
        assert_eq!(
            grants,
            BTreeMap::from([(1, 78_000), (2, 35_000), (3, 51_000), (4, 42_000)]),
            "every target: {grants:?}"
        );
        let roomy = DemandFollowing.grant(&demands, &BTreeMap::from([(1, 100_000)]), pool);
        // A settled holder above her target is released to it even when the pool has room: every held
        // token slows every act (the M5, 2026-11-07: grants grown to 197k, 71 acts vs 158; 7b7a696a).
        assert_eq!(
            roomy[&1], 78_000,
            "a settled holder above her target is released to it"
        );
        assert_eq!(
            DemandFollowing.grant(&demands, &grants, pool),
            grants,
            "a steady demand is a steady grant"
        );
    }

    // what this catches (the M5, 2026-11-07 06:50Z, fe91c2b55): surplus left idle when the wants fit
    // and the targets do not. Benchy 24,012 / Aiko 30,195 / Aris 29,589 / Atlas 34,018 held needs on a
    // 152,832 pool, targets 150-557k: 35,018 was granted to no one. The surplus is shared in proportion
    // to each mind's growth (targets capped at one sequence), no grant falls below a need, the pool is
    // spent but for rounding, and the next tick on those grants moves nothing.
    #[test]
    fn surplus_above_every_need_grows_minds_toward_their_targets() {
        let pool = 152_832;
        let mind = |m, need, target| Demand {
            mind: m,
            need: t(need),
            target: t(target),
            wish: t(target),
            in_flight: false,
            settled: true,
            ceiling: pool,
        };
        let demands = [
            mind(1, 24_012, 150_000),
            mind(2, 30_195, 557_000),
            mind(3, 29_589, 200_000),
            mind(4, 34_018, 180_000),
        ];
        // Negative control: the needs alone leave the surplus this spends.
        let needs: u32 = demands.iter().map(|d| d.need.get()).sum();
        assert_eq!(
            pool - needs,
            35_018,
            "precondition: the 06:50Z ungranted surplus"
        );
        let grants = DemandFollowing.grant(&demands, &BTreeMap::new(), pool);
        assert_eq!(
            grants,
            BTreeMap::from([(1, 33_003), (2, 38_947), (3, 38_384), (4, 42_497)]),
            "{grants:?}"
        );
        assert_eq!(
            DemandFollowing.grant(&demands, &grants, pool),
            grants,
            "a steady demand is a steady grant"
        );
    }

    // what this catches (the M5, 2026-11-07 08:46-09:46Z, a947e4ed1): a slow mind starved by the
    // surplus order. #5813 grew the smallest growth first, so Atlas, with the largest view, was
    // reached last on every publish and sat at a 14,353 grant against a 111,165-token view (18 acts at
    // 42% reuse) while Aris held far above her share. Shared in proportion, the largest demand gets
    // the largest share, and a settled holder gives back what she holds above hers. One who has not
    // served on her grant yet is never shrunk: the others grow only from what she leaves.
    #[test]
    fn the_largest_demand_gets_the_largest_share_and_only_a_settled_holder_gives_back() {
        let pool = 152_832;
        let mind = |m, need, target, settled| Demand {
            mind: m,
            need: t(need),
            target: t(target),
            wish: t(target),
            in_flight: false,
            settled,
            ceiling: pool,
        };
        let held = BTreeMap::from([(1, 80_000), (2, 30_000), (3, 14_353), (4, 28_479)]);
        let demands = [
            mind(1, 30_000, 60_000, true),
            mind(2, 30_000, 70_000, true),
            mind(3, 14_353, 140_000, true),
            mind(4, 20_000, 120_000, true),
        ];
        let grants = DemandFollowing.grant(&demands, &held, pool);
        assert_eq!(
            grants,
            BTreeMap::from([(1, 35_934), (2, 37_912), (3, 39_205), (4, 39_780)]),
            "{grants:?}"
        );
        assert!(
            grants[&3] > 2 * held[&3],
            "Atlas grows from 14,353: {grants:?}"
        );
        assert_eq!(
            DemandFollowing.grant(&demands, &grants, pool),
            grants,
            "a steady demand is a steady grant"
        );
        // Aris has not served on her 80,000 yet: she keeps it. The pool is spent, so the others keep
        // what they hold (none below her share is shrunk to feed another) and Atlas grows once Aris
        // has served (above).
        let unserved = [
            mind(1, 30_000, 60_000, false),
            demands[1],
            demands[2],
            demands[3],
        ];
        let grants = DemandFollowing.grant(&unserved, &held, pool);
        assert_eq!(
            grants, held,
            "nothing moves until the holder above her share has served: {grants:?}"
        );
    }

    // what this catches (the M5, 2026-11-07, 19426f454; card 7b7a696a): grants grown toward
    // untrimmed demand kept. After the pool regrew to 755,456, minds held up to 197k, prompts grew to
    // 35-75k and every act slowed (71 acts at a 104 s median against 158 at 50 s). A settled mind with
    // no turn in flight is released down to her target (her held need with headroom) at her next
    // start; one that has not served on her grant keeps it until she has.
    #[test]
    fn a_settled_holder_above_her_target_is_released_to_it() {
        let pool = 755_456;
        let mind = |m, settled| Demand {
            mind: m,
            need: t(30_000),
            target: t(37_500),
            wish: t(400_000),
            in_flight: false,
            settled,
            ceiling: pool,
        };
        let held = BTreeMap::from([(1, 197_000), (2, 30_000)]);
        let grants = DemandFollowing.grant(&[mind(1, true), mind(2, true)], &held, pool);
        assert_eq!(grants[&1], 37_500, "released to her target: {grants:?}");
        let grants = DemandFollowing.grant(&[mind(1, false), mind(2, true)], &held, pool);
        assert_eq!(
            grants[&1], 197_000,
            "not yet served on it: kept until she has: {grants:?}"
        );
        let in_flight = Demand {
            in_flight: true,
            ..mind(1, true)
        };
        assert_eq!(
            DemandFollowing.grant(&[in_flight, mind(2, true)], &held, pool)[&1],
            197_000,
            "never under a turn in flight"
        );
    }

    // what this catches (Cormac on #5758): growing on every upward move of a target recomputed every
    // act, which regranted most acts as an append-only view grew. Her wish rises 300 tokens a call
    // and her target is the wish x 1.25: the grant holds while it covers the wish and regrants only
    // when the wish passes it, about once per 25% of growth.
    #[test]
    fn a_rising_wish_regrants_only_when_it_passes_the_grant() {
        let pool = 323_840;
        let at = |wish: u32| Demand {
            mind: 1u32,
            need: t(10_000),
            target: t(wish + wish / 4),
            wish: t(wish),
            in_flight: false,
            settled: true,
            ceiling: 262_144,
        };
        let mut held = BTreeMap::new();
        let mut regrants = 0;
        for call in 0..100u32 {
            let wish = 20_000 + 300 * call;
            let grants = DemandFollowing.grant(&[at(wish)], &held, pool);
            if held.get(&1) != grants.get(&1) {
                regrants += 1;
            }
            assert!(
                grants[&1] >= wish,
                "the grant always covers her wish: {} < {wish}",
                grants[&1]
            );
            held = grants;
        }
        // 20,000 -> 49,700 is about 2.5x: a grant regrows by 25% each time, so ~5 regrants, not ~100.
        assert!(
            (3..=8).contains(&regrants),
            "{regrants} regrants over 100 calls of a rising wish"
        );
    }

    // what this catches (the M5, 2026-11-03, d47c5c2a6: 22 rebinds in 15 minutes): a grant that moves
    // when the regime flips. Every target fits, so each mind is granted her target; then one mind's
    // need grows past what the targets leave. She is granted her need from the room, and every other
    // mind, still holding at least her need, keeps exactly her grant: no rebind. What is bound stays
    // within the pool.
    #[test]
    fn a_regime_flip_never_rebinds_a_mind_whose_grant_still_fits() {
        let pool = 200_000;
        let mind = |m, need, target| Demand {
            mind: m,
            need: t(need),
            target: t(target),
            wish: t(target),
            in_flight: false,
            settled: true,
            ceiling: pool,
        };
        let first = [
            mind(1, 14_000, 47_000),
            mind(2, 20_000, 53_000),
            mind(3, 20_000, 51_000),
            mind(4, 14_000, 45_000),
        ];
        let held = DemandFollowing.grant(&first, &BTreeMap::new(), pool);
        assert_eq!(
            held,
            BTreeMap::from([(1, 47_000), (2, 53_000), (3, 51_000), (4, 45_000)]),
            "every target fits"
        );
        // Mind 4's need grows to 49,000: the targets no longer all fit (47+53+51+60 > 200), but her need
        // fits in what the others hold above theirs (47+53+51+49 = 200).
        let flipped = [
            mind(1, 14_000, 47_000),
            mind(2, 20_000, 53_000),
            mind(3, 20_000, 51_000),
            mind(4, 49_000, 60_000),
        ];
        let next = DemandFollowing.grant(&flipped, &held, pool);
        for m in [1, 2, 3] {
            assert_eq!(
                next.get(&m),
                held.get(&m),
                "mind {m} still holds at least her need: no rebind ({next:?})"
            );
        }
        assert_eq!(
            next.get(&4),
            Some(&49_000),
            "the grower gets her need from what the others leave"
        );
        assert!(
            next.values().map(|&g| u64::from(g)).sum::<u64>() <= u64::from(pool),
            "bound within the pool: {next:?}"
        );
        // And the same grants again: nothing moves.
        assert_eq!(
            DemandFollowing.grant(&flipped, &next, pool),
            next,
            "a steady demand is a steady grant"
        );
    }

    // what this catches (Cormac on #5773): a censored need above the ceiling dropped a mind holding
    // nothing (`need > ceiling => holds = 0`). On fixed slots or a small pool she was then never
    // granted, never took a turn, and her `AtLeast` bound never aged out of her ring: starvation
    // forever. A bound is clamped to the ceiling, so she is granted all one sequence holds; an exact
    // need above it still waits for room, as before.
    #[test]
    fn a_bound_above_the_ceiling_is_granted_the_ceiling_and_an_exact_need_waits() {
        let (pool, ceiling) = (654_336, 8_192);
        let at = |need: Tokens| Demand {
            mind: 1u32,
            need,
            target: need,
            wish: need,
            in_flight: false,
            settled: true,
            ceiling,
        };
        let bound = Observed::AtLeast {
            at_least: t(65_672),
        };
        let grants = DemandFollowing.grant(&[at(bound.within(ceiling))], &BTreeMap::new(), pool);
        assert_eq!(
            grants,
            BTreeMap::from([(1, ceiling)]),
            "a bound past one sequence is granted one sequence, never dropped"
        );
        let exact = DemandFollowing.grant(
            &[at(Observed::Exact(t(65_672)).within(ceiling))],
            &BTreeMap::new(),
            pool,
        );
        assert!(
            exact.is_empty(),
            "an exact need past the ceiling still waits for room: {exact:?}"
        );
        // Negative control, the pre-fix read: the bound's value taken as her need drops her.
        let unclamped = DemandFollowing.grant(&[at(bound.value())], &BTreeMap::new(), pool);
        assert!(
            unclamped.is_empty(),
            "precondition: the unclamped bound is the drop this fixes: {unclamped:?}"
        );
        assert_eq!(
            Observed::AtLeast { at_least: t(4_096) }.within(ceiling),
            t(4_096),
            "a bound within the ceiling is untouched"
        );
    }

    // what this catches (Aris on the M5, 2026-11-13, 2b17c41df: alone on a 247,040-token pool,
    // granted 43,807 = 1.25 x her collapsed-render wish of 35,046 while her priced need read at least
    // 56-99k): a target below what her view holds at full detail, so her settled grant was released
    // down to it and every start collapsed again. Her target is never below her wish, and on an idle
    // pool her grant holds it; a need still waits in order when the pool is short.
    #[test]
    fn an_idle_pool_grants_her_whole_view_and_never_releases_below_it() {
        use crate::inference::planning::window_allocator::LaneRequirement;
        let (pool, trained) = (247_040, t(262_144));
        let aris = uuid::Uuid::from_u128(0x8044b75b);
        let full_detail = t(63_000);
        let requirement = LaneRequirement::wished(
            aris,
            full_detail,
            crate::inference::planning::serving_plan::SENT_HEADROOM,
        )
        .held(Observed::Exact(t(38_075)));
        let demand = Demand::of(&requirement, trained, pool, false)
            .expect("test: a held requirement is a demand"); // expect: a wished and held requirement has a need, target and wish
        assert_eq!(demand.wish, full_detail);
        assert!(
            demand.target >= full_detail,
            "her target holds her whole view: {demand:?}"
        );
        let settled = Demand {
            settled: true,
            ..demand
        };
        let grants = DemandFollowing.grant(&[settled], &BTreeMap::from([(aris, 109_745)]), pool);
        assert!(
            grants[&aris] >= full_detail.get(),
            "a settled grant on an idle pool never falls below her whole view: {grants:?}"
        );
        let fresh = DemandFollowing.grant(&[settled], &BTreeMap::new(), pool);
        assert!(
            fresh[&aris] >= full_detail.get(),
            "granted her whole view at once: {fresh:?}"
        );
    }

    // what this catches: a floored need crossing a JSON boundary (requirements to the serving
    // daemon) read back as a bare bound with its floor dropped, because untagged reads try variants
    // in order and ignore unknown fields; and a bare bound or exact size no longer reading as before.
    #[test]
    fn every_need_shape_survives_a_json_round_trip() {
        for need in [
            Observed::Exact(t(30_000)),
            Observed::AtLeast {
                at_least: t(116_240),
            },
            Observed::Floored {
                at_least: t(116_240),
                floor: t(60_000),
            },
        ] {
            let json = serde_json::to_string(&need).expect("test: a need serializes"); // expect: plain numbers always serialize
            assert_eq!(
                serde_json::from_str::<Observed<Tokens>>(&json).expect("test: it reads back"),
                need,
                "{json}"
            ); // expect: written by the line above
        }
    }
}
