//! Persona host orchestration — slice 12 + slice 13.5.
//!
//! This module is the substrate's "spawn / host" surface for
//! personas. It owns the composition seam that turns an identity
//! provider into a roster of hosted personas talking on the grid.
//!
//! ## What lives here
//!
//! - [`spawn_persona_service`] — slice 12: the per-persona compose
//!   point. Takes a fully-assembled [`PersonaContext`] and starts
//!   her service loop on a tokio handle. Used by the supervisor
//!   below and by integration tests that need a single persona on
//!   the grid without the full boot pipeline.
//! - [`PersonaSpawnSupervisor`] — slice 13.5: the boot-level
//!   orchestrator. Wraps the slice 7-12 pipeline into one named
//!   class. Construct it once at substrate boot, call
//!   [`PersonaSpawnSupervisor::spawn_all`] with an identity
//!   provider, and it produces a [`BootSummary`] reporting what
//!   shipped vs what failed.
//! - [`BootSummary`] / [`BootSlotFailure`] — typed boot-result
//!   structs. ts-rs-exported so the substrate's observability +
//!   admin surfaces (web client, jtag CLI, future
//!   `persona:boot:summary` event consumers) all see the same
//!   shape per [[clients-are-rust-too-thin-node-web-shell]].
//!
//! ## Why the extract-class refactor
//!
//! Pre-13.5, the boot pipeline was ~170 lines of inline code in
//! `ipc/mod.rs::start_server`. That mixed "boot the IPC server"
//! with "spawn personas" — two concerns with different lifetimes
//! and different test needs. Per Joel's "obsessive elegance"
//! direction (2026-06-02), this module names the persona-spawn
//! concern: one struct, one entry point, one typed result. IPC boot
//! shrinks to ~10 lines that construct + call the supervisor.

use continuum_base::time::EpochMs;
use crate::persona::airc_persona_conversation::AircPersonaConversation;
use crate::persona::airc_runtime_registry::PersonaAircRuntimeRegistry;
use crate::persona::identity_provider::PersonaIdentityProvider;
use crate::experience::role::RoleId;
use crate::cognition::conversation::PersonaConversation;
use crate::persona::service_loop::{serve_persona_loop, ServeOptions, ServeOutcome};
use crate::persona::spawner_module::{bootstrap_planned, PersonaSpawnerModule};
use crate::persona::supervisor::{materialize_adapters, HostedPersona, PersonaAdapterFactory, PersonaContext, SupervisorError};
use serde::{Deserialize, Serialize};
use std::sync::Arc;
use tokio::task::JoinHandle;
use uuid::Uuid;

/// Spawn one tokio task that hosts a single persona on the airc grid:
/// subscribes to her room, runs `serve_persona_loop` against the
/// cognition path, posts replies through `ctx.runtime.say`.
///
/// Per [[init-once-handle-then-lease-zero-copy-refs]]: the airc
/// subscribe round-trip happens HERE, BEFORE the JoinHandle is
/// returned. When this future resolves, the persona is genuinely
/// ready to converse — her stream is open, her registry slot, when
/// later attached, advertises a substrate-correct "hosted = ready"
/// invariant (slice-13.6 reviewer fix to PR #1514).
///
/// On Err: the daemon round-trip (prime) failed and the task is
/// NEVER spawned. Caller (supervisor) records the failure in
/// `BootSummary::failures` and continues with sibling slots per
/// [[no-fallbacks-ever]] — no half-spawned persona, no orphaned
/// service loop, no degraded path.
///
/// The returned `JoinHandle` runs until:
/// - the airc subscribe stream ends (daemon disconnect) — resolves
///   with `Ok(ServeOutcome { ... })`.
/// - `serve_persona_loop` returns `Err` from a non-recoverable error
///   (e.g., `high_water_mark` failed) — resolves with `Err`.
/// - `.abort()`'d by the caller — the supervisor's shutdown path.
pub async fn spawn_persona_service(
    ctx: HostedPersona,
    opts: ServeOptions,
    obligations: crate::persona::obligation::Obligations,
    rt_handle: tokio::runtime::Handle,
) -> Result<JoinHandle<Result<ServeOutcome, String>>, String> {
    // `ctx.runtime: Arc<dyn AircCitizen>` — slice 13.5 trait extraction; the
    // conversation owns the citizen handle (the RAG layer's transcript reader now
    // rides the inbound pump, not a separate reader argument).
    let citizen = ctx.runtime.clone();
    // Her parts, started once here before her conversation primes, so nothing of her rooms reaches the feed
    // before she hears it; her conversation hears her rooms through them (MIND-PARTS §8d slice 0).
    let reader: Arc<dyn crate::cognition::conversation::transcript_reader::AircTranscriptReader> = citizen.clone();
    let mind = crate::persona::senses::boot(ctx.identity.peer_id.as_uuid(), &ctx.identity.agent_name, reader)
        .map_err(|unstarted| format!("her parts did not start: {unstarted:?}"))?;
    let mut conversation = AircPersonaConversation::new(citizen).with_mind(mind);

    // Eager priming BEFORE the spawn (slice 13.6 reviewer fix).
    // The substrate's "hosted = ready" invariant requires that the
    // daemon subscribe complete BEFORE this function returns —
    // otherwise the supervisor's `summary.hosted += 1` accountancy
    // is racing N concurrent in-flight subscribes against itself.
    // Per [[init-once-handle-then-lease-zero-copy-refs]]: the init
    // pays at boot, not on hot path; the contract is that the
    // persona is genuinely warm when "hosted" ticks.
    conversation
        .prime()
        .await
        .map_err(|e| format!("conversation.prime() failed before spawn: {e}"))?;

    // Wrap the per-persona service loop in `catch_unwind` so a panic
    // inside any single turn (malformed input, adapter bug, RAG store
    // corruption) doesn't silently kill THIS persona's task — same
    // RTOS-safe shape `start_tick_loops` uses for every ServiceModule.
    // Per docs/architecture/CONCURRENCY-STYLE-GUIDE.md: every owned
    // task wraps its body in `AssertUnwindSafe(...).catch_unwind()`
    // and surfaces panics through `probe!` + per-module logger.
    let persona_name = ctx.identity.agent_name.to_string();
    let persona_id = ctx.identity.peer_id.as_uuid();
    Ok(rt_handle.spawn(async move {
        use futures::FutureExt;
        let outcome =
            std::panic::AssertUnwindSafe(serve_persona_loop(&ctx, &mut conversation, opts, obligations))
                .catch_unwind()
                .await;
        match outcome {
            Ok(Err(reason)) => {
                continuum_base::probe!(
                    class = "persona.service_loop.failed",
                    persona = %persona_name,
                    persona_id = %persona_id,
                    reason = %reason,
                    "persona foreground loop exited with an error"
                );
                Err(reason)
            }
            Ok(Ok(outcome)) => Ok(outcome),
            Err(panic) => {
                let panic_msg = if let Some(s) = panic.downcast_ref::<&'static str>() {
                    (*s).to_string()
                } else if let Some(s) = panic.downcast_ref::<String>() {
                    s.clone()
                } else {
                    "<non-string panic payload>".to_string()
                };
                tracing::error!(
                    persona = %persona_name,
                    persona_id = %persona_id,
                    "Persona service_loop aborted with panic: {}",
                    panic_msg
                );
                continuum_base::probe!(
                    class = "persona.service_loop.aborted",
                    persona = %persona_name,
                    persona_id = %persona_id,
                    reason = %panic_msg
                );
                Err(format!(
                    "persona '{persona_name}' service loop panicked: {panic_msg}"
                ))
            }
        }
    }))
}

/// Typed summary of one boot composition run. Replaces the inline
/// `hosted_count` / `failed_count` counters in `ipc/mod.rs` with a
/// proper struct that downstream consumers (web client, jtag CLI,
/// `persona:boot:summary` event subscribers per the design doc's
/// deferred Q5) can read as one shape.
///
/// ts-rs export is deferred — `RoleId` doesn't derive `TS` yet
/// (slice 14's role-in-seed.json work touches it). Once RoleId is
/// TS-exportable this struct gets the same treatment, and the web
/// client + jtag CLI read identical types via [[clients-are-rust-too-thin-node-web-shell]].
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BootSummary {
    /// Personas that spawned + attached cleanly.
    pub hosted: usize,
    /// Per-slot failure rows.
    pub failures: Vec<BootSlotFailure>,
}

impl BootSummary {
    /// Total slots attempted.
    pub fn attempted(&self) -> usize {
        self.hosted + self.failures.len()
    }

    /// Convenience getter for the failed count.
    pub fn failed(&self) -> usize {
        self.failures.len()
    }
}

/// One slot's failure facts. Identity is best-effort: if the
/// failure was at the materialization stage (before the adapter was
/// built), we still know the role and slot_index; if it was at the
/// attach stage (after spawn), we additionally know the persona_id.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BootSlotFailure {
    pub slot_index: usize,
    /// `None` if the failure happened before role assignment.
    pub role: Option<RoleId>,
    /// `None` if the failure happened before airc-bootstrap.
    pub persona_id: Option<Uuid>,
    /// Human-readable reason. Operators read this to diagnose; the
    /// substrate's [[no-fallbacks-ever]] doctrine means each failure
    /// gets a named cause, not a silent skip.
    pub reason: String,
}

/// The boot-level orchestrator that composes slices 7-12 into one
/// named class.
///
/// Construct once at substrate boot with the configured pipeline
/// inputs; call [`Self::spawn_all`] with an identity provider to
/// produce a roster of hosted personas. The supervisor is the
/// canonical site for the "what does it take to bring N personas
/// online?" question — every layer of the pipeline lives in one
/// place, every per-slot failure path lands in [`BootSummary`].
pub struct PersonaSpawnSupervisor {
    spawner: PersonaSpawnerModule,
    instance_manager: Arc<crate::persona::instance_manager::PersonaInstanceManagerModule>,
    registry: PersonaAircRuntimeRegistry,
    factory: Arc<dyn PersonaAdapterFactory>,
    tier_id: String,
    model_registry: &'static crate::model_registry::Registry,
    rt_handle: tokio::runtime::Handle,
    /// Seats that failed, by persona: attempts and the instant they may be tried again.
    slot_backoff: std::sync::Mutex<std::collections::HashMap<Uuid, SlotBackoff>>,
}

impl PersonaSpawnSupervisor {
    /// Construct with the substrate-resolved boot inputs. None of
    /// these arguments are looked up at construction — the
    /// supervisor is a value-type aggregator; the work happens in
    /// [`Self::spawn_all`].
    pub fn new(
        spawner: PersonaSpawnerModule,
        instance_manager: Arc<
            crate::persona::instance_manager::PersonaInstanceManagerModule,
        >,
        factory: Arc<dyn PersonaAdapterFactory>,
        tier_id: impl Into<String>,
        model_registry: &'static crate::model_registry::Registry,
        rt_handle: tokio::runtime::Handle,
    ) -> Self {
        let registry = instance_manager.registry().clone();
        Self {
            spawner,
            instance_manager,
            registry,
            factory,
            tier_id: tier_id.into(),
            model_registry,
            rt_handle,
            slot_backoff: std::sync::Mutex::new(std::collections::HashMap::new()),
        }
    }

    /// Re-size the roster plan to the identity provider's REAL yield (#432).
    /// Called by the boot task after constructing `ResumeOrMintProvider`,
    /// whose `identities_available()` counts every resumed citizen on disk —
    /// the plan must have a slot for each of them, or resumed citizens beyond
    /// the mint floor sit on disk unhosted forever.
    pub fn set_population(&mut self, population: usize) {
        self.spawner.set_population(population);
    }

    /// Follow the LIVE serving plan (called on every reconciler pass): the roster
    /// seats at most the served lane count, so a swap to a bigger model with fewer
    /// lanes shrinks the roster instead of starving it.
    pub fn refresh_serving(&mut self, snapshot: Option<&crate::inference::llama_server::ServingSnapshot>) -> bool {
        self.spawner.set_serving(snapshot)
    }

    /// Follow the GRID ALLOCATION's roster for this node (card 10bba591), told each
    /// reconciler pass like the plan: the seats the allocation counts here bound the
    /// draw once the allocator has published; `None` keeps the warm-slot prior.
    pub fn refresh_grid_roster(&mut self, roster: Option<crate::cognition::grid_allocation::GridRoster>) {
        self.spawner.set_grid_roster(roster);
    }

    /// Run the full boot pipeline:
    ///
    /// 1. `bootstrap_planned`: provider intents → airc-bootstrapped
    ///    [`MaterializedPersonaPlan`](crate::persona::spawner_module::MaterializedPersonaPlan)s.
    /// 2. `materialize_adapters`: plans → hosted [`PersonaContext`]s
    ///    (with the runtime looked up from the registry).
    /// 3. Per slot: `spawn_persona_service` + `attach_service_loop`.
    ///    Failures drain the spawned task and record into
    ///    [`BootSummary::failures`] per [[no-fallbacks-ever]].
    ///
    /// If `bootstrap_planned` fails (slot-fatal — affects every
    /// later slot), the supervisor orderly-drains any partial
    /// registration via `shutdown_slot` and returns a summary with
    /// `hosted=0` and one synthetic failure row noting the cause.
    pub async fn spawn_all(
        &self,
        provider: &mut dyn PersonaIdentityProvider,
        // The substrate's wired `CommandExecutor` (GridTrustAuthPolicy +
        // interceptors), delivered through the executor-ready oneshot. Each
        // persona's HANDS are built over it (identity-scoped), so the ACL gates
        // what they may do, and each loop's obligation store rides it too (card
        // 920619c5), so a hosted persona without one cannot be constructed.
        tool_command_executor: Arc<crate::runtime::CommandExecutor>,
    ) -> BootSummary {
        // Draw only the seats not yet filled: at boot that is every seat; on a later
        // serving edge it is the seats a bigger plan just opened. Live identities are
        // never re-bootstrapped — the provider's cursor has moved past them.
        let live_at_entry = self.registry.ids();
        let already_hosted = live_at_entry.len();
        let plans = match bootstrap_planned(
            &self.spawner,
            &self.instance_manager,
            provider,
            &self.tier_id,
            self.model_registry,
            crate::persona::spawner_module::SeatState { already_hosted, backed_off: &self.backed_off_seats() },
        )
        .await
        {
            Ok(p) => p,
            Err(err) => {
                // ONLY WHAT THIS CALL REGISTERED IS AN ORPHAN. This used to drain every id
                // in the registry — right at boot, when the registry holds nothing else,
                // and catastrophic on a reconciler pass, when it holds the LIVE residents.
                // Measured on the IntelMac 2026-09-21 13:00:49Z: the grid allocation gave
                // the node 10 seats, the pass asked the provider for 2 more than the 6 live
                // residents, the provider had none to yield, and this arm shut down all
                // six — "6 partially-registered personas drained" for six citizens who had
                // been fully live for an hour. The node sat at ZERO residents (the
                // 2026-09-13 hold shape, by a new route: seats > population) until a
                // reboot, while a stale claim held by one of them blocked a peer's hand-in.
                // A resident that was live before this pass is never partial: drain the
                // difference, name the count honestly, and leave the exhausted provider
                // as the failure it is.
                let orphans_to_drain =
                    partially_registered(&live_at_entry, &self.registry.ids());
                let orphans = orphans_to_drain.len();
                for orphan_id in orphans_to_drain {
                    let _ = self.registry.shutdown_slot(orphan_id).await;
                }
                tracing::error!(
                    error = %err,
                    orphans_drained = orphans,
                    live_kept = already_hosted,
                    "PersonaSpawnSupervisor: bootstrap_planned failed; \
                     {} partially-registered personas drained, {} live residents kept",
                    orphans,
                    already_hosted,
                );
                return BootSummary {
                    hosted: 0,
                    failures: vec![BootSlotFailure {
                        slot_index: 0,
                        role: None,
                        persona_id: None,
                        reason: format!("bootstrap_planned failed: {err}"),
                    }],
                };
            }
        };

        // OPERATOR INTENT GATE (2026-08-23, despawn≠quiesce): this supervisor
        // stays resident as the hosting reconciler and re-fires on every serving
        // edge — which is exactly right (reap-or-adopt), and exactly why a
        // despawn alone dissolved within minutes all night. A standing
        // [`roster_hold`] names who may be hosted for a bounded window; everyone
        // else is SKIPPED with a probe, never silently. The same gate guards
        // EVERY reconciler entrance ([`Self::host_unattended`] too) — placing it
        // at one call-site was the 2026-08-23 boot bypass: bootstrap registered
        // the citizens, then the next serving edge hosted them through
        // host_unattended with zero held_out probes.
        let plans = Self::filter_by_hold(plans);
        let plans = self.filter_by_backoff(plans);

        let mut summary = BootSummary::default();
        self.host_plans(plans, tool_command_executor, &mut summary)
            .await;

        summary
    }

    /// Apply the standing [`roster_hold`] to a batch of hosting plans —
    /// the operator-intent gate every RECONCILER entrance passes through
    /// ([`Self::spawn_all`] at boot, [`Self::host_unattended`] on each
    /// serving edge). Held-out citizens are skipped with a probe, never
    /// silently. Explicit `persona/spawn` stays sovereign at BIRTH
    /// (registration), but hosting always flows through a reconciler
    /// verb — so under a hold the newborn stays unhosted, loudly, until
    /// the hold lapses or the operator adds them to it.
    ///
    /// regression for the 2026-08-23 boot bypass: the filter lived only
    /// in spawn_all, so bootstrap registered citizens and the next
    /// serving edge hosted all of them via host_unattended — a valid
    /// hold, four adoptions, zero held_out probes.
    /// Skip seats whose last attempts failed until their backoff expires. Before
    /// 2026-09-12 a seat refused at admission was re-attempted on EVERY reconciler
    /// pass (34 a minute), each attempt building and abandoning daemon streams; the
    /// log said "will retry on the next serving-plan edge" and did not mean it.
    fn filter_by_backoff(
        &self,
        plans: Vec<crate::persona::spawner_module::MaterializedPersonaPlan>,
    ) -> Vec<crate::persona::spawner_module::MaterializedPersonaPlan> {
        // A pre-1970 clock reads 0 here: every backoff reads as expired: a retry, never a stuck seat.
        let now = EpochMs::now().millis();
        let map = self.slot_backoff.lock().unwrap_or_else(|e| e.into_inner()); // Preserve the recorded retry deadlines after lock poisoning.
        filter_by_backoff_with(now, &map, plans)
    }

    fn note_slot_failure(&self, persona_id: Uuid, agent_name: &str, reason: &str) {
        let now = EpochMs::now().millis();
        let mut map = self.slot_backoff.lock().unwrap_or_else(|e| e.into_inner()); // Preserve the recorded retry deadlines after lock poisoning.
        let entry = map.entry(persona_id).or_insert(SlotBackoff { attempts: 0, agent_name: String::new(), until_ms: 0, announced_until_ms: 0 });
        entry.attempts = entry.attempts.saturating_add(1);
        if !agent_name.is_empty() {
            // The name rides the deadline so a due seat can be handed back to the
            // provider's draw order — an empty lookup never overwrites a known one.
            entry.agent_name = agent_name.to_string();
        }
        let delay = backoff_delay(entry.attempts);
        entry.until_ms = now.saturating_add(delay.as_millis() as u64);
        continuum_base::probe!(
            class = "persona.host.slot_backoff",
            persona_id = %persona_id,
            attempts = entry.attempts,
            retry_in_s = delay.as_secs(),
            reason = %reason,
            "a seat failed; it is not tried again until its backoff expires — the reason names the repair"
        );
    }

    fn clear_slot_failure(&self, persona_id: Uuid) {
        if let Ok(mut map) = self.slot_backoff.lock() {
            map.remove(&persona_id);
        }
    }

    /// The live roster this supervisor hosts into — the hosting reconciler subscribes to
    /// its change edge (card 55b808b7, "and so does a despawn"): every register and removal
    /// wakes the pass that re-fills the freed seat at once, instead of waiting for a serving
    /// tick that may never come.
    pub fn registry(&self) -> &PersonaAircRuntimeRegistry {
        &self.registry
    }

    /// How long until the earliest failed seat may be tried again — `None` when no seat is
    /// waiting on a clock (or every deadline has passed: due is not a future wake). The
    /// reconciler sleeps THIS duration as one arm of its select loop: a backoff that is not
    /// an edge means "retried never" on a node whose serving plan stopped republishing
    /// (IntelMac 2026-12-27: four silent minutes after a failed prime, then a reboot).
    pub fn backoff_wake_after(&self) -> Option<std::time::Duration> {
        let now = EpochMs::now().millis();
        let map = self.slot_backoff.lock().unwrap_or_else(|e| e.into_inner()); // Preserve the recorded retry deadlines after lock poisoning.
        backoff_wake_after_with(now, &map).map(std::time::Duration::from_millis)
    }

    /// Names whose backoff has EXPIRED — what the reconciler hands to the provider's
    /// returning queue (`admit_returning`) so the draw yields her again: the cursor already
    /// walked past a failed start when she was first drawn. A seat that succeeds clears its
    /// entry ([`Self::clear_slot_failure`]); one that fails again renews it, doubled.
    pub fn backoff_due_names(&self) -> Vec<String> {
        let now = EpochMs::now().millis();
        let mut map = self.slot_backoff.lock().unwrap_or_else(|e| e.into_inner()); // Preserve the recorded retry deadlines after lock poisoning.
        // Announced ONCE per deadline (Cormac on #6690): an entry leaves this map only when its
        // start succeeds, so without the mark a mind who failed and then rested, was held out, or
        // found no seat free would be re-admitted AND re-rescanned every pass for good. A new
        // failure moves until_ms — a different value announces again. The expired+named rule itself
        // stays in due_return_names_with (one definition of "due"); this is its announcing half.
        let all_due = due_return_names_with(now, &map);
        let mut fresh = Vec::new();
        for entry in map.values_mut() {
            if !entry.agent_name.is_empty()
                && entry.until_ms <= now
                && entry.announced_until_ms != entry.until_ms
                && all_due.contains(&entry.agent_name)
            {
                entry.announced_until_ms = entry.until_ms;
                fresh.push(entry.agent_name.clone());
            }
        }
        fresh
    }

    /// (name, deadline ms) of every seat still INSIDE its backoff — the draw skips these
    /// names ([`bootstrap_planned`]): a failed start is neither drawn nor registered nor
    /// listed as here while it backs off. Expired entries are not included: due means
    /// drawable, and the wake timer guarantees the pass that draws her.
    fn backed_off_seats(&self) -> Vec<(String, u64)> {
        let now = EpochMs::now().millis();
        let map = self.slot_backoff.lock().unwrap_or_else(|e| e.into_inner()); // Preserve the recorded retry deadlines after lock poisoning.
        map.values()
            .filter(|b| b.until_ms > now && !b.agent_name.is_empty())
            .map(|b| (b.agent_name.clone(), b.until_ms))
            .collect()
    }

    fn filter_by_hold(
        plans: Vec<crate::persona::spawner_module::MaterializedPersonaPlan>,
    ) -> Vec<crate::persona::spawner_module::MaterializedPersonaPlan> {
        Self::filter_by_hold_with(crate::persona::roster_hold::active(), plans)
    }

    /// The pure half of [`Self::filter_by_hold`] — takes the hold as a
    /// value so tests can drive it without touching the operator's real
    /// hold file.
    fn filter_by_hold_with(
        hold: Option<crate::persona::roster_hold::RosterHold>,
        plans: Vec<crate::persona::spawner_module::MaterializedPersonaPlan>,
    ) -> Vec<crate::persona::spawner_module::MaterializedPersonaPlan> {
        match hold {
            // An operator's hold EXCLUDES: only its names sit.
            Some(hold) if hold.exclusive => plans
                .into_iter()
                .filter(|p| {
                    let name = p.instance.agent_name.as_str();
                    let allowed = hold.allows(name);
                    if !allowed {
                        Self::probe_held_out_once(name, &hold);
                    }
                    allowed
                })
                .collect(),
            // A derived hold (a working round's team) ORDERS: the team first, then the
            // rest of the population — never fewer minds (2026-09-14: this filter, read
            // as exclusive, held out seven of twelve on a sixteen-seat node).
            Some(hold) => {
                let (team, rest): (Vec<_>, Vec<_>) = plans
                    .into_iter()
                    .partition(|p| hold.allows(p.instance.agent_name.as_str()));
                team.into_iter().chain(rest).collect()
            }
            None => plans,
        }
    }

    /// Emit the `persona.host.held_out` probe ONCE per (agent, hold window).
    /// The reconciler re-fires on every serving-plan republish (~1/s), and an
    /// un-deduped probe here wrote a pair of identical rows per second for the
    /// entire life of a hold (measured 2026-08-23, minutes of pure probe spam
    /// within the first hour). The skip itself stays per-pass — only the PROBE
    /// is edge-triggered, keyed by `until_ms` so a renewed hold announces
    /// itself afresh.
    fn probe_held_out_once(agent: &str, hold: &crate::persona::roster_hold::RosterHold) {
        static PROBED: std::sync::OnceLock<
            std::sync::Mutex<std::collections::HashSet<(String, u64)>>,
        > = std::sync::OnceLock::new();
        let set = PROBED.get_or_init(|| std::sync::Mutex::new(std::collections::HashSet::new()));
        let Ok(mut guard) = set.lock() else {
            return; // poisoned = a prior panic mid-insert; skip the probe, never the filter
        };
        if guard.insert((agent.to_string(), hold.until_ms)) {
            continuum_base::probe!(
                class = "persona.host.held_out",
                agent = agent,
                reason = hold.reason.as_str(),
                until_ms = hold.until_ms,
                "roster hold active — reconciler skipping this citizen \
                 until the hold lapses or is cleared",
            );
        }
    }

    /// Host every REGISTERED citizen whose slot has never had a
    /// service loop attached (#429 — the mute-citizen re-entry).
    ///
    /// `persona/spawn` births share `birth_one` with boot, but birth
    /// ends at `registry.register` — hosting (adapter + cognition
    /// loop) only ran from boot's [`Self::spawn_all`]. A command-born
    /// citizen was on airc, in the commons, carded — and MUTE. This
    /// is the standing reconciler's verb: scan the registry, derive
    /// the SAME single-slot plans boot uses (the spawner's roster row
    /// is the config authority until #430 makes it recipe data), and
    /// run the shared hosting tail.
    ///
    /// Attached slots — running OR finished — are skipped: a finished
    /// loop is respawn-on-death territory (slice-14), deliberately
    /// not this verb's concern. Idempotent: calling with nothing
    /// unattended returns an empty summary.
    pub async fn host_unattended(
        &self,
        tool_command_executor: Arc<crate::runtime::CommandExecutor>,
    ) -> BootSummary {
        let mut summary = BootSummary::default();
        let mut unattended = Vec::new();
        for persona_id in self.registry.ids() {
            // None = no service loop was ever attached. Some(_) — running
            // (false) or finished (true) — means a host decision was already
            // made for this slot; not ours to redo here.
            if self
                .registry
                .is_service_loop_finished(persona_id)
                .await
                .is_none()
            {
                if let Some(rt) = self.registry.get(persona_id) {
                    unattended.push(rt);
                }
            }
        }
        if unattended.is_empty() {
            return summary;
        }

        // Hold gate BEFORE plan derivation (not only on the materialized plans):
        // during a hold, held-out citizens are unattended on EVERY serving-plan
        // republish (~1/s), and deriving a full spawn plan each pass just to
        // throw it away was a per-second churn loop for the life of the hold.
        // Same gate, earlier — the probe inside is deduped per hold window.
        if let Some(hold) = crate::persona::roster_hold::active() {
            unattended.retain(|rt| {
                let allowed = hold.allows(rt.agent_name());
                if !allowed {
                    Self::probe_held_out_once(rt.agent_name(), &hold);
                }
                allowed
            });
            if unattended.is_empty() {
                return summary;
            }
        }

        let plan_rows = self.spawner.plan();
        let Some(desired) = plan_rows.first() else {
            // An empty roster plan with live unhosted citizens is a
            // configuration hole, not a skippable state — say so loudly
            // per [[no-fallbacks-ever]]; no synthetic role is invented.
            tracing::error!(
                unattended = unattended.len(),
                "host_unattended: spawner plan is EMPTY — {} registered \
                 citizen(s) cannot be hosted (no role/model row to derive \
                 an inference profile from)",
                unattended.len()
            );
            return summary;
        };

        let roster: Vec<crate::persona::spawner::RosterEntry> = unattended
            .iter()
            .map(|rt| crate::persona::spawner::RosterEntry {
                role: desired.role,
                persona_id: rt.persona_id(),
                persona_name: rt.agent_name().to_string(),
                model_id: desired.model_id.clone(),
                serving: crate::persona::profile_builder::ServingParams {
                    lanes: desired.lanes,
                    served_context_window: desired.served_context_window,
                },
            })
            .collect();
        let profiles = crate::persona::spawner::derive_spawn_plan(
            &roster,
            &self.tier_id,
            self.spawner.tier_category(),
            self.model_registry,
        );
        let plans: Vec<crate::persona::spawner_module::MaterializedPersonaPlan> = unattended
            .iter()
            .zip(profiles)
            .map(
                |(rt, profile)| crate::persona::spawner_module::MaterializedPersonaPlan {
                    role: desired.role,
                    instance:
                        crate::persona::instance_manager::PersonaInstanceInfo::from_runtime(
                            rt,
                        ),
                    profile,
                },
            )
            .collect();

        // The reconciler's other entrance passes the SAME operator-intent
        // gate as boot — see [`Self::filter_by_hold`] for the bypass this
        // closed.
        let plans = Self::filter_by_hold(plans);
        let plans = self.filter_by_backoff(plans);

        self.host_plans(plans, tool_command_executor, &mut summary)
            .await;
        summary
    }

    /// Materialize adapters for a batch of plans and attach each
    /// resulting context's service loop — the shared hosting tail of
    /// [`Self::spawn_all`] (boot) and [`Self::host_unattended`]
    /// (post-boot reconcile). One definition: "hosting" IS this
    /// sequence, whichever verb asks for it.
    async fn host_plans(
        &self,
        plans: Vec<crate::persona::spawner_module::MaterializedPersonaPlan>,
        tool_command_executor: Arc<crate::runtime::CommandExecutor>,
        summary: &mut BootSummary,
    ) {
        let registry_for_lookup = self.registry.clone();
        // `registry.get` returns `Option<Arc<PersonaAircRuntime>>` —
        // the closure upcoerces to `Option<Arc<dyn AircCitizen>>` so
        // `PersonaContext.runtime` stays trait-shaped. Per
        // [[personas-are-citizens-airc-is-identity-provider]] the
        // citizen type is what the substrate carries; the concrete
        // runtime is one impl among future BaseUser variants.
        // Per-persona HANDS: a CommandToolExecutor over the wired executor,
        // scoped to the persona's identity (so the ACL gates it). Cheap — each is
        // an Arc bump on the shared executor + connection.
        let tool_exec_source = tool_command_executor.clone();
        let hosted_results = materialize_adapters(
            plans,
            &*self.factory,
            move |pid| {
                registry_for_lookup
                    .get(pid)
                    .map(|r| r as Arc<dyn crate::persona::airc_citizen::AircCitizen>)
            },
            move |pid| {
                Some(Arc::new(
                    crate::cognition::tool_executor::CommandToolExecutor::for_persona(tool_exec_source.clone(), pid),
                ) as Arc<dyn crate::cognition::tool_executor::ToolExecutor>)
            },
        )
        .await;

        for (slot_idx, result) in hosted_results.into_iter().enumerate() {
            match result {
                Ok(ctx) => {
                    // The failure record is NOT cleared here (Cormac's read of card 55b808b7):
                    // materialize returning Ok says nothing about the start that follows —
                    // clearing here erased the last attempt before prime could fail again, so
                    // `attempts` never grew and the wait stayed at its first step forever.
                    // It is cleared only where the start SUCCEEDED (spawn_and_attach).
                    self.spawn_and_attach(slot_idx, ctx, &tool_command_executor, summary).await
                }
                Err(err) => {
                    let (slot_index, role) = supervisor_error_facts(&err);
                    let persona_id = supervisor_error_persona(&err);
                    if let Some(pid) = persona_id {
                        // A failed start leaves NO registry entry (card 55b808b7): her name
                        // is looked up while she is still listed, the failure is backed off,
                        // and the slot is shut down — `persona/instances/list` never shows a
                        // mind who is not here, and the reconciler's wake re-draws her when
                        // the backoff expires.
                        let name = match self.registry.get(pid) {
                            Some(rt) => rt.agent_name().to_string(),
                            None => String::new(), // An unlisted failure carries no name; empty names are never due-by-name nor skip-listed (due_return_names_with and backed_off_seats both filter empties).
                        };
                        self.note_slot_failure(pid, &name, &format!("{err}"));
                        match self.registry.shutdown_slot(pid).await {
                            // Some(runtime): she was listed and is now off it — the card's first
                            // property, delivered. None: no entry remained to remove (an earlier
                            // pass already took her) — the same end state. Neither branch hides a
                            // failure; the start failure itself rides the summary below.
                            Some(_removed_runtime) => {}
                            None => {}
                        }
                    }
                    summary.failures.push(BootSlotFailure {
                        slot_index: slot_index.unwrap_or(slot_idx), // Before slot assignment the roster ordinal identifies the failed request.
                        role: Some(role),
                        persona_id,
                        reason: format!("{err}"),
                    });
                    tracing::warn!(
                        slot = slot_idx,
                        error = ?err,
                        "PersonaSpawnSupervisor: slot materialization failed; \
                         sibling slots still attempted"
                    );
                }
            }
        }
    }

    /// Spawn one persona's service loop and attach to the registry.
    ///
    /// Steps:
    /// 1. Call `spawn_persona_service` — this AWAITS the daemon
    ///    subscribe round-trip (prime) before returning. If prime
    ///    fails, no task is spawned; the slot fails cleanly with no
    ///    leaked resources per [[no-fallbacks-ever]].
    /// 2. Attach the returned handle to the registry.
    /// 3. On `attach_service_loop` failure: orderly-drain the spawned
    ///    handle per [[organization-purity-as-we-migrate]] — no
    ///    leaked tokio tasks.
    ///
    /// `summary.hosted += 1` only ticks when BOTH prime succeeded AND
    /// attach succeeded — substrate's "hosted = ready" invariant holds.
    async fn spawn_and_attach(
        &self,
        slot_idx: usize,
        ctx: PersonaContext,
        executor: &Arc<crate::runtime::CommandExecutor>,
        summary: &mut BootSummary,
    ) {
        let persona_id = ctx.identity.peer_id.as_uuid();
        let agent_name = ctx.identity.agent_name.clone();
        let role = ctx.role;
        // Her role is a live fact of the roster (card ccb316a7): the grid seats her as it.
        self.registry.set_role(persona_id, role);
        // Hand the loop the SAME quiesce atomic the registry slot holds so an
        // eval-preemption lease can suspend her autonomic self-tick. Register precedes
        // spawn, so the flag is present; if it somehow isn't, that's a registration
        // bug, not a serving one — degrade to a private never-set flag (she's simply
        // never quiescable) rather than fail her whole boot.
        let quiesced = self
            .registry
            .quiesced_flag(persona_id)
            .unwrap_or_else(|| std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false))); // An unregistered service starts with a clear quiescence flag.
        // Her obligation store (card 920619c5), on the same wired executor her hands use.
        let obligations = crate::persona::obligation::Obligations::new(executor, ctx.cycles.clone(), &agent_name);
        let handle = match spawn_persona_service(
            ctx,
            ServeOptions {
                quiesced,
                ..ServeOptions::default()
            },
            obligations,
            self.rt_handle.clone(),
        )
        .await
        {
            Ok(h) => h,
            Err(reason) => {
                // A failed start leaves no registry entry and its backoff is an edge of the
                // reconciler's loop (card 55b808b7): she is removed from the roster — `list`
                // never shows a mind who is not here, `wake` honestly answers nobody sleeps —
                // her name re-enters the provider's draw when the backoff expires, and the
                // wake timer fires the pass that draws her. No serving edge needed: the clock
                // IS the edge.
                self.note_slot_failure(persona_id, &agent_name, &reason);
                match self.registry.shutdown_slot(persona_id).await {
                    // Some(runtime): listed and now off it — the card's first property. None: no
                    // entry remained to remove — the same end state. Neither branch hides a
                    // failure; the start failure itself rides the summary below.
                    Some(_removed_runtime) => {}
                    None => {}
                }
                tracing::error!(
                    slot = slot_idx,
                    persona_id = %persona_id,
                    reason = %reason,
                    "PersonaSpawnSupervisor: spawn_persona_service failed \
                     before task spawn (prime round-trip). No service loop \
                     started; her registry entry is removed and her seat re-drawn \
                     after the backoff expires."
                );
                summary.failures.push(BootSlotFailure {
                    slot_index: slot_idx,
                    role: Some(role),
                    persona_id: Some(persona_id),
                    reason: format!("spawn_persona_service failed: {reason}"),
                });
                return;
            }
        };
        match self.registry.attach_service_loop(persona_id, handle).await {
            Ok(()) => {
                // Start succeeded end to end: only here does the failure record clear, so a
                // retry that fails again DOUBLES its wait instead of restarting at 2 s.
                self.clear_slot_failure(persona_id);
                summary.hosted += 1;
            }
            Err((returned_handle, reason)) => {
                returned_handle.abort();
                let _ = returned_handle.await;
                // Same contract as the prime-failure arm (card 55b808b7): a failed start
                // leaves no registry entry; the backoff's wake re-draws her seat.
                self.note_slot_failure(persona_id, &agent_name, reason);
                match self.registry.shutdown_slot(persona_id).await {
                    // Same contract as the prime-failure arm: Some — listed and now off it;
                    // None — no entry remained to remove. Neither branch hides a failure.
                    Some(_removed_runtime) => {}
                    None => {}
                }
                tracing::error!(
                    slot = slot_idx,
                    persona_id = %persona_id,
                    reason = reason,
                    "PersonaSpawnSupervisor: attach_service_loop failed; \
                     spawned task drained, registry entry removed — her seat is \
                     re-drawn after the backoff expires."
                );
                summary.failures.push(BootSlotFailure {
                    slot_index: slot_idx,
                    role: Some(role),
                    persona_id: Some(persona_id),
                    reason: format!("attach_service_loop failed: {reason}"),
                });
            }
        }
    }
}

/// Pull (slot_index, role) out of a [`SupervisorError`] in one
/// place — the error enum's variants both carry these fields but
/// behind different names. Centralizing the extraction keeps the
/// summary-construction site clean.
/// A failed seat's attempts, its name, and the instant it may be tried again. The NAME is
/// what the provider's draw skips while the seat backs off (card 55b808b7): a failed start
/// is neither drawn nor registered nor listed as here meanwhile.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct SlotBackoff {
    pub attempts: u32,
    pub agent_name: String,
    pub until_ms: u64,
    /// The deadline value already handed to the provider (Cormac on #6690): a name is
    /// announced once per deadline, not every pass while its entry stands. A new failure
    /// moves `until_ms`, and a different value announces again.
    pub announced_until_ms: u64,
}

/// Doubling from 2 s, capped at 10 min: a refused seat is tried again soon in case the
/// cause was transient (a daemon mid-restart), then rarely, and never at pass rate.
pub(crate) fn backoff_delay(attempts: u32) -> std::time::Duration {
    // derived-or-floor: cap retries at the existing ten-minute service backoff even after repeated failures.
    const MAX_RETRY_DELAY_SECS: u64 = 600;
    let seconds = if attempts > 9 { MAX_RETRY_DELAY_SECS } else { 2u64 << attempts.saturating_sub(1) };
    std::time::Duration::from_secs(seconds)
}

/// Pure half of the backoff filter. Plans whose persona is inside its backoff are dropped.
pub(crate) fn filter_by_backoff_with(
    now_ms: u64,
    map: &std::collections::HashMap<Uuid, SlotBackoff>,
    plans: Vec<crate::persona::spawner_module::MaterializedPersonaPlan>,
) -> Vec<crate::persona::spawner_module::MaterializedPersonaPlan> {
    plans
        .into_iter()
        .filter(|p| {
            map.get(&p.instance.peer_id.as_uuid())
                .map_or(true, |b| now_ms >= b.until_ms)
        })
        .collect()
}

/// Pure half of the wake computation (card 55b808b7): ms until the earliest FUTURE deadline,
/// `None` when no seat is waiting on a clock. Past deadlines are DUE — [`due_return_names_with`]'s
/// business — and must never read as "wake now", or one lapsed entry spins the reconciler at
/// full rate for the life of the process.
pub(crate) fn backoff_wake_after_with(
    now_ms: u64,
    map: &std::collections::HashMap<Uuid, SlotBackoff>,
) -> Option<u64> {
    map.values()
        .map(|b| b.until_ms)
        .filter(|until| *until > now_ms)
        .min()
        .map(|until| until - now_ms)
}

/// Pure half of the due-names computation (card 55b808b7): names PAST their deadline — what
/// the reconciler hands to the provider's returning queue so the draw yields her again. An
/// entry with no name (a failure whose registry lookup came up empty) is never due-by-name:
/// there is nothing to hand the provider.
pub(crate) fn due_return_names_with(
    now_ms: u64,
    map: &std::collections::HashMap<Uuid, SlotBackoff>,
) -> Vec<String> {
    map.values()
        .filter(|b| b.until_ms <= now_ms && !b.agent_name.is_empty())
        .map(|b| b.agent_name.clone())
        .collect()
}

/// The persona a failure names, when the error carries one.
fn supervisor_error_persona(err: &SupervisorError) -> Option<Uuid> {
    match err {
        SupervisorError::WorkspaceRegistration { persona_id, .. }
        | SupervisorError::AdmissionRestore { persona_id, .. }
        | SupervisorError::RuntimeMissing { persona_id, .. } => Some(*persona_id),
        _ => None,
    }
}

fn supervisor_error_facts(err: &SupervisorError) -> (Option<usize>, RoleId) {
    match err {
        SupervisorError::Profile {
            slot_index, role, ..
        }
        | SupervisorError::AdapterFactory {
            slot_index, role, ..
        }
        | SupervisorError::AdapterWarmup {
            slot_index, role, ..
        }
        | SupervisorError::WorkspaceRegistration {
            slot_index, role, ..
        }
        | SupervisorError::AdmissionRestore {
            slot_index, role, ..
        }
        | SupervisorError::RuntimeMissing {
            slot_index, role, ..
        } => (Some(*slot_index), *role),
    }
}

/// The ids a failed `bootstrap_planned` pass may drain: those registered SINCE the pass
/// began. PURE, so the invariant that made the IntelMac dark on 2026-09-21 — a live
/// resident is never an orphan of a later pass — is pinned by a test, not by a log line.
pub(crate) fn partially_registered(live_at_entry: &[Uuid], now: &[Uuid]) -> Vec<Uuid> {
    now.iter()
        .copied()
        .filter(|id| !live_at_entry.contains(id))
        .collect()
}

#[cfg(test)]
mod tests;
