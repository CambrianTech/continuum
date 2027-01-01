#![cfg(test)]
//! Every cache class's DECIDED eviction story: an owner pool that evicts it, or a deferral
//! naming the task that owns it. Data, read by
//! `tests::every_cache_class_has_a_decided_eviction_story`, which fails on a class in
//! `standard_tracked_dirs` with neither. Its own file so the decisions are one list to read
//! and extend (card 573cc58a: it was 230 lines inside a 1,144-line test module).

/// Classes with an OWNER pool that really evicts them.
pub(super) const OWNED: &[&str] = &[
        "cargo-target",
        // Same owner and the same rule as the shared target: derived build output,
        // re-creatable by definition, evicted oldest-artifact-first under pressure.
        "cargo-target-wt",
        // Same owner, same loop, same reasoning — the airc build tree is derived
        // artifacts like its two siblings, so it is OWNED rather than deferred.
        "cargo-target-airc",
        // Owner: CitizenWorkspacePool — dormant, non-resident WORKSPACES only, and
        // only after complete verified preservation. Memory is never evicted.
        "citizens",
        // Owner: continuum-capture's CapturesPool over this class (registered in pressure_broker_wiring), closed
        // generations oldest first, never one an open log appends to. The decision logs are evidence a decider is judged
        // and replayed by, small (~55 MB/hour on the M5) beside the prompt captures; their own class is relieved as its
        // own resource, so relief (largest pool first) reaches it only after the bulkier pools on the volume.
        "decisions",
        // Owner: continuum-capture's CapturesPool over this class (registered in pressure_broker_wiring), the same rule
        // as a mind's prompt captures: closed generations oldest first, never one an open log appends to. A driver's
        // session is cold after a restart by contract (its capability dies with the gateway process), so nothing here
        // is owed to a later call.
        "external-captures",
        // Owner: AircWorktreePool: airc's own drain removes checkouts of Merged/Closed cards only;
        // a claimed or reviewed card stays however clean (81 GB sat in no pool on the IntelMac,
        // 2026-11-24, while relief wanted 74 GB and freed 67 KB).
        "airc-worktrees",
        "genome-models",
        "logs",
        // Owner: the `module-logs` FilesystemTierPool (pressure_broker_wiring), oldest first, through
        // `logger::evict_unless_open`: a log this process is writing is never deleted.
        "module-logs",
        "probes",
        // Owner: perception::eye_reaper. A profile whose browser is gone is dead
        // weight the instant the browser dies, so eviction is not age-based — the
        // reaper removes every profile no live process names, at boot and on the
        // pressure edge.
        "eye-profiles",
        // Owner: the `tool-output-spill` FilesystemTierPool (pressure_broker_wiring), oldest
        // first, through `spill::evict_unless_live`: a handle a live mind or her persisted
        // checkpoint names is never deleted. Each persona's `archive/` (her acts after they left
        // RAM, `working_memory/archive.rs`) is in this class too: under disk pressure its oldest
        // segments go first, which is her history's retention; it also drains itself (compaction
        // past her measured reopen horizon, and bodies no archived line names deleted).
        "tool-output",
        // Owner: `inference::slots::KvPageStorePool` (continuum-engine, registered in
        // pressure_broker_wiring). Value order: pages of model dirs no live slot pool serves,
        // then pages the serving pool's ledger does not confirm, then (under the store's own
        // budget or a critical volume only: `ColdPages`) the coldest confirmed pages of minds no
        // slot holds, each forgotten through `note_page_lost` before its file goes. Never a resident's page, never `saved-ledger.json`, never a served page
        // while page IO is in flight. The save-side trim still bounds the one live dir.
        "kv-pages",
];

/// Classes whose eviction is deferred, each with the reason and the task that owns it.
pub(super) const DEFERRED: &[(&str, &str)] = &[
    // Hand-made development worktrees. No pool takes anything from them: a path, an idle timestamp and a
    // `.gitignore` line are not a record of who owns a directory or whether it can be made again (Codex on #6533:
    // an ignored `.private/` of notes, a resident's `.airc/` in her card checkout). Card 8f4d85b9 owns it: a
    // lifecycle owner that creates a disposable worktree with a custody record and is its only remover.
    ("worktrees", "card 8f4d85b9: a worktree lifecycle owner with a custody record; until then nothing is evicted"),
        // CONTINUUM-ENGINE 4.16 (restore is the norm). Deferred, not owned: a mind's file is her
        // only copy across a restart, so no age- or size-based pool may delete it (Codex on
        // 2990b44831). Its owner is the persona engine's manifest: one generation per mind,
        // replaced at every stop; a mind the manifest no longer names is redundant.
        (
            "persona-blocks",
            "persona engine manifest (continuum-engine persona_scheduler::preserve): remove the files \
             of minds the published manifest does not name; never a file the manifest names. What lasts \
             only one process (live KV, a seat's optimizer block) is under live/<instance>, reclaimed with \
             an instance whose lease no running core holds",
        ),
        // Hers, sealed, and the only copy of a lesson not learned yet, so no age- or size-based pool takes one.
        (
            "lived",
            "continuum-lived Book::let_go (card 8d7f91cf): a file goes when no lesson names it and its stream has a \
             newer whole prompt; never by age, size or pressure",
        ),
        // Registered by card 75dd8bfe. Each writer now bounds its own files per persona
        // (prompt captures: two 64 MiB segments; workspace traces: 2 x MAX_LOG_BYTES), but
        // the class total scales with persona count, so the broker needs an owner it can
        // lower. Deferred, not owned, until that pool exists: a live sink's file must
        // never be deleted beneath it.
        (
            "evidence",
            "fable, PR of fable/boards-on-sage: weighed, not evicted: a finding's only receipts, several agents', kept by \
             hand. Its owner needs each folder's agent and the card it proves, then evicts what a closed card no longer \
             needs; never a blind oldest-first",
        ),
        (
            "fixtures",
            "6fc44bda: FixturesPool — evict rotated capture generations (*.jsonl.1, \
             *.prev.jsonl/.prev.pidx) oldest-first across personas, then non-resident \
             personas' live files; never a file a live sink holds",
        ),
        // Registered 2026-09-28 with claim-time cloning: a repo card for a repo the
        // node never checked out is cloned here so the citizen's hands root in it.
        // Deferred, not owned, because blind deletion is UNSAFE: every live per-card
        // worktree is a linked worktree of one of these clones and dies with it.
        (
            "repos",
            "5c5f3b42: managed-clone pool — evict a clone no live card worktree is cut \
             from and no claimed card names, oldest first, retiring its repo_registry \
             entry in the same step; sweep `.partial-` dirs a timed-out clone left",
        ),
        (
            "hf-hub",
            "#155: hub LRU keyed on last-access — downloads are re-fetchable. Measured \
             2026-09-06 (M5): 51 GB of `models--*` blobs, every one a staging copy of a \
             GGUF already promoted into the `models` store; the owner evicts a hub entry \
             the moment its artifact is present in the store, and the rest by last access",
        ),
        // Registered 2026-09-06, the day the M5 hit zero free with 360 GB here and the
        // governor unable to see it. Two sub-classes: SERVED weights (the catalog's
        // active/pinned/roster tiers — never blind-deleted, same rule as genome-models'
        // NvmeServingTierPool) and UNROSTERED weights (a store entry matching no catalog
        // id: two concluded experiments held 186 GB that day). The owner evicts the
        // second class oldest-access first and must ask the registry resolver, never a
        // name heuristic, whether an entry is on a serving path.
        (
            "models",
            "58c27b0c/#155: unrostered-weights pool — evict store entries the registry \
             resolves to NO catalog id and no active/pinned lane, oldest access first; \
             served tiers are the NvmeServingTierPool's, never this pool's",
        ),
        // Registered 2026-09-18, the day the 5090's system volume hit 0 bytes free
        // with 760 GB of K3 expert bank sitting on it unweighed. The bank is a SERVING
        // artifact when K3 is the served model (per-token paged off NVMe — never the
        // cold HDD tier, [[hdd-vs-nvme-is-a-residency-tier]]) and a COLD artifact the
        // rest of the time. The owner is the NvmeServingTierPool's migrate rule
        // extended to this class: not on a serving path → migrate to the cold tier
        // (`<cold>/continuum-cold/k3-container`), never blind-delete; on a serving
        // path → protected by `serving_active_artifacts`, exactly like a served GGUF.
        (
            "k3-container",
            "a5d4c876/#155: cold-tier MIGRATION when K3 is not the served model, through \
             NvmeServingTierPool's migrate rule with the container as one artifact; \
             protected by serving_active_artifacts while served; never deleted in place",
        ),
        ("core-artifacts-configured", "139c651d: shared configured staging root; writer projected-byte admission and post-success retention, no migration/deletion of legacy cache"),
        ("core-artifacts-legacy", "4dedb177: the historical ~/.continuum/cache/artifacts after $CONTINUUM_HOME moved; no writer adds to it, tracked only while it exists so its bytes stay visible; no automatic deletion"),
        (
            "core-artifacts",
            "50ca737e: bounded by its writer — the deploy consumer keeps the newest 3 \
             CI-built cores and removes older ones only after successful preparation; all \
             re-downloadable from the canary releases. Owner when built: a capped pool \
             like cargo-target, if pressure ever needs more than three",
        ),
        (
            "progress",
            "a4bbae0a: run ledgers — one small JSON row per detached run (teach, eval). A run \
             in flight is never evicted (its status poller reads it); a finished run's row is \
             its only durable result. Owner when built: an age-based sweep of FINISHED rows \
             (complete:true) past their reader's retention, skipping any run still in flight",
        ),
        (
            "moe-probe",
            "a5d4c876/#155: age-based sweep — every run is a re-creatable measurement \
             (expert-activation traces, coverage curves); the K3 predictor memories hold \
             the conclusions. Owner when built: a capped appender like the log pool",
        ),
        // Measured 2026-09-06 (M5, the day the disk hit zero): 33 workspace copies of the
        // repo (12 resident citizens, 21 dormant), 7–20 GB EACH, none of it hers: a 7.6 GB
        // .git holding the canonical clone's history plus COPIED stale worktree metadata
        // (5 × 462 MB of vendored llama.cpp packs per copy), 4.5 GB of gitignored model
        // caches (tools/models), 2 GB of mobile build output, node_modules. The by-hand
        // eviction that day (alternates to the canonical objects + repack -l, ignored
        // dirs dropped, dormant copies patch-then-dropped) is the pool's spec.
        // Sibling of `citizens` and inherits its rule: a LIVE mind's longterm.db and
        // working-set.json are MEMORY, never auto-evicted. What IS evictable is the
        // GHOST sub-class — a dir whose uuid appears in no roster and which never
        // recorded a turn, left by the spawn name-pool (#437). Measured 2026-08-20:
        // 295 dirs, 286 of them under 100 KB, 2 real citizens. Small in bytes, which is
        // exactly why it went unnoticed for so long — the hazard here is not capacity,
        // it is that ghost identities pollute the roster and the demand ceiling. An
        // owner pool must key on "has this uuid ever completed a turn", never on size.
        (
            "personas",
            "#155/#437: per-persona MEMORY, never blind-LRU'd. Evictable sub-class is \
             GHOST dirs only — no roster entry AND no recorded turn — which needs a pool \
             that can ask the roster, not a size heuristic",
        ),
        // Joel 2026-10-19: the retired harness's state is ARCHIVED, never deleted. Written
        // once at boot and never grown, so it has no pressure story to defer to a pool.
        (
            "benchmark-harness-archive",
            "c4f4b8cd: never evicted by the substrate — Joel decided to archive, not delete; \
             removal is an operator's decision. Bounded: written once, the receipt stops \
             any second write",
        ),
        ("forge", "#155: export trimmer — intermediates only, published artifacts stay"),
        // Registered the day benchmark/swe-* landed, BEFORE a sweep ran. Everything under
        // it is re-creatable — repo clones from git, venvs from uv, the dataset from HF —
        // so eviction is safe by construction; what it must never do is delete an instance
        // dir mid-grade, which is why it wants a pool that knows the in-flight set rather
        // than a blind LRU. Until then it is tracked and REPORTED, so the class can never
        // be the silent one again.
        (
            "benchmarks",
            "#155: LRU over per-instance dirs, skipping the in-flight set — clones/venvs \
             are re-creatable from git+uv, so only an active grade is at risk. NOT \
             everything under it is re-creatable: `swe/captures/run-*/attempt-N.patch` \
             is a citizen's actual diff, deleted from her workspace the moment the next \
             attempt resets it (#379). An eviction pool here must treat captures as \
             EVIDENCE — small, and the only thing that can answer what she wrote — and \
             reclaim the bulky re-creatable clones/venvs instead. Corrected 2026-08-18: \
             this entry read \"everything under it is re-creatable\", which the 25 \
             patches already sitting there had falsified since before it was written. \
             The `swe/grades` sub-class is owned in-file since 2026-09-25: \
             `GradeCheckoutHold` removes a grade's tree when the grade ends and the \
             next grade sweeps any tree no live grade holds",
        ),
        // Steady-state owner ALREADY EXISTS in-file: RAII drop on every in-process
        // return path + the provision-time orphan sweep for worlds a killed process
        // leaves behind (an eval run cannot survive its process, so any non-live
        // sibling is debris; everything inside is a CoW clone of the checkout —
        // re-creatable by construction). Deferred only for the broker seam: under
        // real disk pressure the broker cannot yet claw these bytes back BETWEEN
        // provisions — that wants a pool that consults `live_eval_roots()`, never
        // a blind LRU that could delete a mid-exam world.
        (
            "eval-roots",
            "#155: broker-reachable pool over cognition/eval::live_eval_roots(); \
             sweep + RAII already own the steady state and the crash path",
        ),
        // airc's per-room projection snapshots (operator scope; the personas' live under
        // `citizens`). Size is O(rooms × projection): the board snapshot is the folded
        // board (cards, not events), the wall snapshot is the room's posts (few). Both
        // are accelerators rebuilt from the transcript on any anomaly, so eviction is
        // always safe; what they want is a sweep keyed on the room directory — a
        // snapshot for a room that is archived or no longer subscribed is dead weight.
        (
            "airc-board-cache",
            "1291173d/#155: sweep snapshots of rooms absent from the directory or \
             archived; rebuilt from the transcript on the next read, so deletion is \
             always safe",
        ),
        (
            "airc-wall-cache",
            "airc#1390/#155: same sweep as airc-board-cache — one file per room, the \
             room's posts; rebuilt on the next read",
        ),
        ("airc-mirrors", "card d166e4f2 (Cormac): never pruned in place (preciousObjects; card clones borrow its objects); evict a whole mirror only when no live card clone's alternates name it. Owner not built"),
        // airc's own state (card 0af5d5ec). Deferred, never owned by a continuum
        // delete: every byte's safety is a fact only airc holds — which store pages are
        // free, which log the daemon still writes. Each owner drains through airc.
        (
            "airc-store",
            "airc bdf34c4c: retention reclaims the pages it frees (the pass removes rows \
             but reports `reclaim None`); the event store is never deleted from outside",
        ),
        (
            "airc-daemon-log",
            "airc 551fe5ae: the daemon bounds its own log (rotate at a cap, one \
             predecessor) and writes it in its own home, not the spawning scope's",
        ),
        // Every lane's --train-dir. Since learning moved in place (card 4114a2c6) it holds
        // staged genes and each learning bucket's shadows and checkpoint generations. The
        // training trigger's candidate sweep deletes every bucket's generations older than its
        // committed one (`in_place::evict`); candidate genes are copies in the genome store.
        (
            "engine-train",
            "card 4114a2c6 (Cormac): no pressure-driven pool yet; the trigger's sweep keeps one \
             generation per bucket. Owed, behind custody's fence: shadows and their .pending dirs \
             no custody entry holds; staged genes no adapter catalog names; the batch trainer's files",
        ),
        // Saved state: small measured or recorded facts, one file per key, never a cache. Losing
        // one costs a re-measure, so byte pressure is never a reason; what can go is a key with no
        // live owner (a model no longer served, a persona gone), which the saved-state trunk's
        // retention sweep decides from each kind's declared Retention.
        (
            "state",
            "8a983e31: the decode knee, prefill rate and lane footprint files still written here \
             by hand move onto the saved-state contract with their observers (controller card). \
             Bounded meanwhile by one file per key",
        ),
        (
            "training-demand",
            "bounded by one file per persona with parked examples",
        ),
        // A camera's files, made by the core. No pool takes from it: their bytes are claimed on the board while a reader or
        // the bridge has them mapped, and their names go with the bridge's first frame.
        (
            "frame-blocks",
            "continuum-live `media::camera_files` over `continuum_blocks::Instance`: a name goes when the bridge first \
             writes, and with its connection; what a dead core left is removed by the next one's first camera",
        ),
        (
            "training-rate",
            "one file per node, one row per (base, chunk) ever trained; nothing to evict",
        ),
        // The deploy consumer's detached worktree at `<home>/cache/deploy-checkout`: ONE fixed path,
        // refreshed in place. A tip change removes the stale tree (`git worktree remove --force`)
        // before recreating it at the new tip, so nothing accumulates to sweep; re-creatable by
        // construction if pressure ever clears this class (the consumer rebuilds it on its next pass).
        (
            "deploy-checkout",
            "31ac055d: one fixed worktree path refreshed in place — a tip change removes the stale \
             tree before recreating it, so no accumulation exists and no sweep is owed; re-creatable \
             by construction if pressure ever clears this class",
        ),
        // Loose top-level files at the continuum home root (2026-11-14 inventory, card 12ad2a0a):
        // hand-made `config.env.bak-*` backups and stale `last*.jsonl` captures — twelve and ten at
        // the M5's root. No writer in this repo produces these shapes (git grep on canary finds none),
        // so there is no event to evict by; a backup may hold config an operator edited by hand, which
        // is why nothing here is blind-deleted. The `root-strays` reporter row (disk_reporters::standard)
        // names them with their bytes on every monitor poll; removal stays the operator's decision until
        // a lifecycle owner exists. Not a TrackedDir — it weighs files AT a root, not a tree under one —
        // so `the_runtime_stray_row_names_planted_files_and_carries_a_decision` pins this entry to the row.
        (
            "root-strays",
            "12ad2a0a: hand-made home-root backups and stale captures; no writer exists to bound or \
              evict by event, the reporter row names them each poll, removal is an operator's decision",
        ),
];
