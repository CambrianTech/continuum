# Shared resources: placement and the one authority

How everything finite that is shared (memory on a tier, an awake slot on the Core, a share of the engine's time, a
port, a build cache, a device) is given out, given back and seen by everyone. Owners: Cormac (the authority, the
trainer side), Codex (admission, host-wide arbitration, discrete tiers), Fable (`continuum_sage::place`, the
engine's holders). How bytes physically move between tiers is [UNIFIED-PAGING.md](UNIFIED-PAGING.md); how a run
asks for its room is [STAGE-CONTRACT.md](STAGE-CONTRACT.md).

[Runtime architecture](../README.md#runtime-architecture)

**Contents**

- [The rules](#the-rules)
- [Where it stands](#where-it-stands)
- [The contract: prepare, consume, commit, release](#the-contract-prepare-consume-commit-release)
- [Room by priority: holders are Residents](#room-by-priority-holders-are-residents)
- [One authority, one ledger](#one-authority-one-ledger)
- [Residency over time](#residency-over-time)
- [Capacity is live](#capacity-is-live)
- [Resource kinds and domain bases](#resource-kinds-and-domain-bases)
- [The lease types today, and where each folds](#the-lease-types-today-and-where-each-folds)
- [Acceptance under changing load](#acceptance-under-changing-load)
- [The order](#the-order)

## The rules

- **Resources flow like data.** A consumer acquires for one operation and releases at its end; a reservation that
  outlives its work is occupation, the defect. A guarantee (recall must always be able to embed) is a priority on
  the next turn, never bytes held between turns.
- **Every decision is a price, in time.** Holding costs what everyone else waits behind it; releasing costs the
  measured time to bring it back. With fast tiers, releasing nearly always wins.
- **Nothing is refused for pressure.** A request that cannot be met now waits, named with its shortfall, and the
  law makes room; the only refusal is a proven "never here": the request alone past what this place could hold with
  everything movable moved.
- **Nothing is taken.** A holder gives back only what it is asked for and agrees to give, and bytes count as freed
  only after a fenced move and the allocator's release.
- **Derived values are cached by their inputs.** A prefill, a render, a file read, an embedding is keyed by a hash
  or generation of what derived it and invalidated by that input's revision, never by time; a recomputation from
  unchanged inputs is a named miss.
- **Nothing names a language, a toolchain or a kind of work.** Those are adapters.

## Where it stands

Built (`core/continuum-sage/src/place`, `core/continuum-kernel/src/resources`):

| Piece | Where |
|---|---|
| The placement ledger: typed places and quantities (`Bytes`, `Slots`, `Tokens`), claims, holdings, waits, fenced releases | `place/{claim,holding,ledger,quantity}.rs` |
| `PlacerCore` and the `Placer` component; elastic claims (`Act::Elastic`) and shrink requests (`Status::Shrink`) | `place/core.rs`, `place/component.rs` |
| The flexbox, one solver over any unit; a mind's prompt budget calls it | `place/flex.rs`; `continuum-context/src/flex.rs` delegates to it |
| The `Resident` parent: `report`, `shrink`, `grow`; `Varies`, `Way`, `Given` | `place/resident.rs` |
| `Lease<Q>` over a typed quantity, observed against committed | `decide/capacity.rs` |
| The node's resource authority (`ResourceDaemon`), `resources/free` on the node bus, the lease ledger | `continuum-kernel/src/resources/{daemon,ledger}.rs` |

Not built: the authority as a `place` ledger (in progress on `cormac/step3`), holders implementing `Resident` (none
yet), shrink delivered to running work (STAGE-CONTRACT.md, "Control"), and the fold of the lease types below.

## The contract: prepare, consume, commit, release

One shape for every place and every quantity:
- **Prepare:** one claim across every place a piece of work needs, all of it or a wait. A claim carries its id and
  its owner's generation, so an owner that restarted cannot spend a stale one.
- **Consume:** the consumer spends its prepared claim from its own atomics and never waits, so a claim can be spent
  inside an engine step (a graph's workspace growth is consumed at the scheduler's admission callback).
- **Commit or unwind:** what was consumed becomes held at its actual size; what was not is returned. An allocator
  failure after a prepare keeps the original backing usable and releases the unused claim.
- **Release:** a holding returns only when its owner's allocator has released it, after its fence.
- **A claim is held per period, not per run.** A thread that runs many units holds one elastic claim sized to its
  current unit and resizes it when its unit size changes (Cormac: asks through the authority's lock on every step
  cost more than they save). Per-run claims are for rare work (a checkpoint save).

## Room by priority: concerns in, decisions out

Joel, 2026-12-07: the nodes provide their concerns and what the governor needs to know; the governor, which sees
every concern and the whole machine, makes the decisions and ranks priority. If learning or dreaming matters more
now, or has simply waited a while, it fits them in. Neither side carries the other's knowledge.

**A consumer states a concern, and is handed a handle.** It says what it is trying to do, never where bytes live:

```rust
let h = governor.concern(Concern {
    key,                 // what: her KV, a lesson's rows, an embedder's window, a build
    need: Need { floor, want },   // least to make progress, most it could use well
    class,               // Interactive | Work | Learning | Background
});
h.estimate(work)         // facility: what would this much more work take? (N tokens, a lesson, a prefill)
h.granted()              // read at its next yield point; fit the work to it (a smaller batch, fewer rows)
```

- **Floor and want are mostly facts, not guesses.** For a block the layer derives them (her KV's want is rows written
  times the layout's bytes per row, its floor what a transfer still in flight holds) and updates them on the event
  that changes them. Where a consumer must guess (a lesson's size, a build's peak), `estimate` gives it the layer's
  best number, learned from the last measurements of the same key, so no consumer keeps a model of memory.
- **The consumer's only duty is to fit its work to its grant** at its own yield points. It never answers a shrink,
  picks a tier, or computes a cost. Moving bytes (cache out, page back, resize a view) is the block layer's work
  under the handle.

**The governor holds every concern and decides by four things it alone knows:**
- **Fit.** Floors first in priority order, then wants, by the flexbox; a holding above its grant is shrunk by the
  block layer, a holding below its want is grown when no wait needs the room (control both ways). **An offer is a
  grant:** the room offered is the one rule's (`continuum-sage` `place/ledger/room.rs`), asked for no owner: the
  place's free room bounded by the pool it draws on, less every floor still lacking on that memory, and only when no
  wait is on that memory. On the M5 on 2026-12-25 the offer read VRAM's own account alone and gave one workspace
  32,259,458,976 B on a host with 8 GB not resident, 56 s after that workspace measured a need of 6.7 GB.
- **Transfer.** Where a byte sits is decided by what it costs to bring back: the measured link (pointer on unified
  memory, pinned DMA on a discrete GPU, flash), and how soon the run queue says it is needed. The block layer reports
  the cost; the governor uses it.
- **Priority with aging.** A class sets the base; an unserved concern accumulates cost while it waits and spends it
  when served, like an RTOS run queue (stride or vruntime), so Learning and Background are never starved and win a
  slice in due course. That is learning as PWM: a duty cycle, never a refusal.
- **What is actually held.** Measured from the allocator and the OS (resident pages, VRAM), never a holder's word;
  a concern that has not stated a need is fixed: unknown is never room.

**Floors first holds where room is answered (2026-12-25).** A budget can fall under what is already charged, because
memory outside the ledger became resident. An owner is then still granted what its own floor lacks, from what
elastic holdings keep past their floors (`place/ledger/room.rs`): they run on their floors, and that room is the
law's to ask back. An owner with no floor, and anything past a floor, has only the room anyone has. Measured on the
M5 (f14fa0611e, 00:21-00:50Z): a seat's workspace lease held the law's offer of 10,148,517,624 B while the host went
from 39.8 to 61.3 GB, and the embed lane's context leases were refused 450 times at 0 available inside the floor its
residency reserves, so recall judged no memory. Still to build (card 7deb6212): a budget that falls under what is
charged asks elastic holdings back (today only a prioritized wait does, so a consumer that takes rather than waits
never gets room back); an offer of room is bounded by the pool and net of the floors owed; and a lease's holder
declares it landed (no production caller today, so every lease is counted on top of what is resident).

**Simple parts, composed (Joel, 2026-12-07: "a persona's implementation of these methods calling down their mind
parts... it lets each part stay simple").** Complexity is compressed by recycling one contract at every level, never
by one object that knows everything:

| Level | Owns | Code it writes | Where |
|---|---|---|---|
| Governor | fit, transfer, priority with aging, measured held | the law, once | `continuum-sage` `place/` (`flex`, `ledger`, `core`) |
| Composite | folding its parts' needs; sharing a grant among them by the same flexbox | none: it is `Composite` | `place/composite.rs` |
| Level | a row's facts, checks against floor and want, the contract's answers | none per leaf | `place/levels.rs` (`Fixed`, `Resizing`) |
| Leaf | its domain's one difference: what its minimum executable unit is, how it fits work to a grant | one method | the domain's crate |
| Block layer | moving bytes: tiers, views, staging, fences, link costs per device | its adapters (Unified, Dedicated) | `continuum-blocks` |

- A persona is a `Composite` of her parts (her KV, her context, her genes, a lesson in flight); the Core a composite
  of its minds and workspace; a node of its engines, embedder and builds; the grid of nodes. Each parent folds and
  shares; no part writes sharing code, and no part sees another's.
- **A need bubbles up to the level that can solve it; nothing below refuses (Joel, 2026-12-12: "Refusal is
  impossible unless you've coded it to be"; "It should bubble up to solve").** A part that cannot fit its work to
  its grant fits what it can with its own lever (a step: a smaller chunk, its learning rows later) and hands the rest
  to its parent as a need, with what it already gave. Each parent tries its own levers before its parent: a mind
  reshares among her parts (her context collapses oldest first, her pages give back their least worth); the Core
  reshares among its minds, lets parked minds' pages go, reserves its workspace narrower, and recreates its device
  backend after a device fault and runs the step again; the node's governor shrinks its other holders by aging (the
  embedder, builds, learning) and its serving geometry; the grid moves a mind or her learning to a node with room.
  The answer comes back down as each child's new grant, which the child reads at its next yield point. Every hop is
  a decision record, so a need that keeps reaching a high level names the lower level that is mis-sized. A device
  fault is one such need, never an engine's end: the M5 on 2026-12-12 19:26-19:41Z ended its engine at each
  out-of-memory, relaunched, refused every mind's resume and re-prefilled 230-495k tokens a mind, which filled the
  device again.
- A leaf names its **minimum executable unit** as its floor (Codex): her KV's rows a step needs; ONE lesson at its own
  rows, which cannot be cut, priced from that lesson's own measured rows at her actual extent, never from a
  capacity quote (the 5090, 12-07: every lesson was priced at the whole 262,144-token capacity, 4,461,276,544 B
  against 3,275,841,792 B held, so none could ever fit); a build's peak. The floor moves with the work (a lesson's is set on each pick, via `estimate`), not
  once at seating.
- A leaf's yield point is its natural boundary (between lessons, between steps); a grant reduced mid-step stays
  usable until that step's fence.
- **Placement is a typed descriptor behind the key** (Codex): device identity and domain, acceptable memory kinds;
  on unified memory the aliases resolve to one physical budget. A scalar of fungible host+VRAM bytes cannot express
  a discrete lease. The consumer still names no tier: its key resolves the descriptor.
- **A move is granted whole or not started:** dependent host staging and destination VRAM fit together first; nothing
  waits holding a partial grant. Reclaimed capacity is credited only after the allocator's release.
- **Everything feeds back.** No floor, want or priority is a constant; every grant, shrink, wait and release is a
  record in the `decide` replay log the placement policy trains on.
- **What changes from today.** The contract and its levels stay; what moves is who knows what. A leaf no longer
  reports ways of giving back and their costs: moving bytes is the block layer's, so a leaf's `Ways` shrink to the one
  thing only its domain can do (run a smaller batch, fewer rows). The kernel's `hold_elastic` taking a fixed floor
  and want at registration goes stale as she writes; its limits come from the leaf on each change. On the trainer
  this deletes `on_engine`'s `HeldOff::{Defect, Asked}` and the reserve/ask path (Cormac), which become the concern's
  wait with Learning aging into a slice.

## One authority, one ledger

- The node's authority (`ResourceDaemon`) is the one ledger. Every lease, ask and carved stage is an entry there,
  so every citizen sees who holds what (published as a view, like the kanban), and no subsystem keeps a second
  picture of the same memory.
- The engine's memory is one holding per tier on the authority, sub-allocated by the block layer's own table, so the
  authority sees one holder and the block table is the only picture of what is inside. Pressure from outside (other
  apps, our own builds) arrives as that holding's budget shrinking; a growing budget wakes waiting claims.
- Tiers are per physical memory: on unified memory pinned RAM and GPU mappings alias, so a smaller KV share or a
  move from RAM to RAM never pays for a device shortage.
- Across instances on one host, one elected owner holds the host's reservations (a host-scoped OS lock); other
  instances prepare through its endpoint, and a successor reconciles live allocator receipts before granting.
- A shrink reaches running work as a control request at its next yield point (STAGE-CONTRACT.md); the kernel's
  elastic hold and `ShrinkHolder` are that request's adapter onto the authority, never a second path.

Why one owner: on the night of 2026-11-26 six counters (`LearningMemory`, `lease_memory`, `learning::leased`, the
admission metrics sum, `window_grant` with `GrantHandoff`, `training_demand` through `window_allocator`) each held a
private picture of one memory, so every refusal needed a trace to explain and a fix to one left five wrong.

## Residency over time

A holding also says how long its bytes must stay, as a graphics engine treats a frame's memory:
- **Resident:** stays while its holder runs (base weights; a mind's KV while she acts).
- **Transient:** one bounded operation, never at once with other transient work in the same arena (an embedding
  context, a vision pass, a learning unit's scratch). Transient claims alias one arena sized to the largest need, not
  to the sum of every consumer's floor.
- **Pageable:** leaves the fast tier between uses and comes back (KV, adapters, experts, a small model's weights),
  placed by how soon it is needed against what it costs to bring back.

## Capacity is live

Usable capacity is measured continually, never established at start: other processes take memory, a drive slows
when hot, a volume comes and goes. Consumers hold their claims loosely and the law re-derives grants from the live
reading, so an init-time reserve blind to outside pressure (the 2026-07-16 compute-buffer OOM) cannot be written.
The capacity simulator (`continuum-engine/src/capacity/sim.rs`) plays the same allocator against a scenario timeline
on a virtual clock, so a scenario is a regression test; grid negotiation of capacity is
[GRID-ELASTIC-CAPABILITY.md](GRID-ELASTIC-CAPABILITY.md).

## Resource kinds and domain bases

Proposed. Each kind of resource answers five questions (how much exists, how much is in use, how to acquire, how to
release, how to tell a holder is dead) in an adapter; nothing above knows how a kind is measured:

| Kind | Measures and acts on |
|---|---|
| Memory tiers | device, host and flash memory, through the block layer |
| Files and directories | worktrees, caches, documents: shared reads, exclusive writes per file or region |
| Devices | display, camera, microphone, GPU |
| Processes | a share of CPU, a scheduling class, a lifetime |
| Network endpoints | ports, bandwidth, an external API's quota |
| Seats | an account, or an app session one holder drives at a time |

**Files and directories: in use is published by change, never re-walked** (Joel, 2026-12-06: "Half those can just run
their own state/lifecycle/cache"). Measured on the M5 at 010958b1bc, 19:20Z: `disk_reporters::walk_tree` held 31.6k
of 42.4k on-CPU samples in one minute; the scanner's `walk_ms` probes sum to 226 s of one thread an hour, in bursts
of about half a core every five minutes. One walk of `airc-worktrees` visited 6,232,260 entries in 131.7 s, to learn
that almost nothing had changed.

- A class's size is a tree of measured nodes (`disk_reporters::size_tree`): each node holds the bytes below it
  except its child nodes. A subdirectory becomes its own node when its last walk held more than 1/256 of the class's
  entries (ballpark: at most a few hundred nodes per class; the split is by share, never a byte constant).
- The OS change feed (FSEvents, inotify, ReadDirectoryChangesW, through `notify`) marks the deepest node holding a
  changed path dirty. A pass re-walks only dirty nodes; an unchanged class costs nothing. The feed's overflow or a
  failed watch marks the whole class dirty: the fallback to measuring is a walk, never a guessed number.
- A pool that writes and evicts its own class (spill, captures, cargo targets) also publishes the bytes it freed at
  once (`record_freed`), so its number is right between passes.
- A build tree is given back only by its holders. The registry that admits every command writing into a cargo tree
  (`disk_reporters/registry`) also records the tree each workspace built into, from its first building command until
  the workspace is released or its commands write elsewhere, and grants the tree's one eviction under the same lock
  (`registry/tree_use.rs`); a writer arriving during an eviction waits for its end. Cargo's own lock covers only a
  running cargo: on the M5 on 2026-12-30 the pool waited out that lock three times and freed the shared tree 2 to 4
  minutes later, between a resident's build and the command that would have used it (card ab539e70). Still owed
  there: a build claims its Disk bytes before it starts, and a held tree gives up the output of retired workspaces.
- Derived classes (cargo targets, citizen builds, repo clones, caches, probes, logs) are excluded from backup and
  indexing at install (`continuum install`, a `continuum-host` adapter per OS); her durable data (`personas/`,
  `state/`, uncommitted work) never is.

A domain base holds once what a kind of work shares (Code: a worktree, declared caches, a build as a background
process; Web: a dev server, its port, a browser session; Documents; Media; CAD; Calls), and each tool adapter holds
only its difference from its base.

## The lease types today, and where each folds

About 25 types each decide alone whether their work runs. Each folds into a `place` claim on the authority when its
caller moves, and is deleted then:

| Type | File | Folds into |
|---|---|---|
| `ResourceLease`, `LeaseRequest`, `ResourceLeaseLedger`, `LeaseBoard`, `LeaseGuard`, `LeaseArbiter`, `MemoryHolder` | `continuum-kernel/src/resources/{lease,ledger,daemon,arbiter,holders}.rs` | the authority as a `place::Ledger<_, Bytes>` |
| `ThroughputLease`, `ThroughputLeaseRegistry` | `continuum-kernel/src/resources/throughput_lease.rs` | a `place` ledger over `Slots` |
| `Permit` (admission gate), `Lease<K>` (per-key gate) | `continuum-kernel/src/runtime/{admission_gate,per_key_gate}.rs` | claims on their place |
| `HandsLease`, `PersonaHandsLease`, `CargoTargetGrant`, two `PortLease`s | `continuum-kernel` identity and system resources; `continuum-core/src/commands/ports.rs`; `continuum-hands/src/code/ports.rs` | resource-kind adapters (seats, files, network) |
| `GrantLease`, `PoolGrants`, `GrantHandoff`, `GrantReservation`, `ActHold` | `continuum-engine/src/capacity/window_grant*.rs` | the engine's holders as `Resident`s; `GrantHandoff` stays only as slot custody, never bytes |
| `LeaseRequest`, `Grant` (capacity) | `continuum-engine/src/capacity/mod.rs` | the simulator's inputs, renamed off the authority's names |
| `HostCacheLeaseInputs`, `StickyLease` | `continuum-engine/src/capacity/host_cache_lease.rs` | the host cache as a `Resident` |
| `KvSlotLease`, `SlotPermit`, `DecodePermit`, `ServingLanePermit` | `continuum-engine/src/inference/{slots,resource_admission}` | deleted with the seat counts: the lane decides who steps |
| `HoldLease`, `ServingHold`, `CoveringLease`, `RegisteredGrant`, `GrantRefusal` | `continuum-engine/src/inference/{measured_hold,llama_server}` | deleted with llama-server's lanes |
| `LaneLeaseTerms`, `ThroughputJob` | `continuum-engine/src/inference/{single_purpose_lane,planning}` | deleted with the lane plans |
| `LeasedMemory`, `LearningMemory` | `continuum-genome/src/genome/learner/seat.rs`, `continuum-engine/src/inference/learning/memory.rs` | the learner's one elastic claim (IN-PROCESS-LEARNING.md) |

## Acceptance under changing load

Proposed. The same resident workload through three exact 900-second windows on each node: baseline, a competing GPU
and host-memory workload, then its release while the same lesson stays outstanding. Recorded: build identity,
per-pool free bytes, prepared and committed bytes, physical bytes released, moves and their time, serving latency,
and the interval from capacity returning to the grant. Verified: foreground work continues, two instances never
spend the same headroom, the lesson produces one durable generation after capacity returns, and replays of GPU
pressure (no false VRAM credit) and of unified-memory pressure with aliased views (no double credit).

## The order

1. The authority on `place` (Cormac): the kernel ledger and the throughput registry become `place` ledgers; their
   copies deleted.
2. The engine's holders as `Resident`s, the embedder's window first (it frees memory at once with no fork verb), then
   the Core's workspace, then its KV (UNIFIED-PAGING.md, `MindStorage`).
3. The learner's one elastic claim; the six counters deleted. Gate: the M5 and the 5090 each run 15 minutes on one
   head with zero refusals that are not "never here", every wait naming what it waits for, and a learned generation
   saved on both.
4. The remaining lease types fold as their callers move, each PR deleting the types it replaces.
