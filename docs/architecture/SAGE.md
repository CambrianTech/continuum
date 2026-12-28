# SAGE: the engine every worker stands on

`continuum-sage` is the substrate every concern in Continuum runs on: each concern is a component that declares what
it hears and what it says, and the engine gives it a worker, its subscriptions, provenance, timers on one clock,
presence and rest. It is a game engine's frame pipeline (CBAR, RAGE) for minds. Owner: Fable, with every owner of a
component.

[Runtime architecture](../README.md#runtime-architecture)

**Contents**

- [The rule](#the-rule)
- [The pieces](#the-pieces)
- [Principles the pieces encode](#principles-the-pieces-encode)
- [Rules every part keeps](#rules-every-part-keeps)
- [How to add a part](#how-to-add-a-part)
- [Intermediate parents](#intermediate-parents)
- [Ebb and flow: one placement pattern at every scale](#ebb-and-flow-one-placement-pattern-at-every-scale)
- [What still moves onto it](#what-still-moves-onto-it)

## The rule

Every worker is a SAGE `Component`. It declares only its stimuli (topics it hears or watches on its owner's `Bus`),
its outputs (topics it says), its handler and its need. Never a hand-spawned task, a `BrainRegion`, a governor tick,
a module `tick_interval`, a sleep or a timer: the heartbeat is the frame counter, and the only wait is an alarm on
the one `Clock`. Long work is a stage run on its component's worker ([STAGE-CONTRACT.md](STAGE-CONTRACT.md)); room
is a claim on the one authority ([SHARED-RESOURCES.md](SHARED-RESOURCES.md)); time on the engine is the lane's
decision ([THE-LANE-ON-SAGE.md](THE-LANE-ON-SAGE.md)).

## The pieces

All in `core/continuum-sage/src`.

| Piece | What it is |
|---|---|
| `component::Component` | the parent: `Input`, `NAME`, `QOS`, `wire`, `handle`, `rest` (default no-op) |
| `component::start(c, &bus, owner, epoch)` | its worker, bounded intake (producers wait for room), subscriptions attached, a `Running` handle (drop stops it) |
| `component::Bus` | an owner's topics by name, key and type; one writer per topic (`Taken`) |
| `dataflow::State<T>` (`state`, `Publisher`, `Reader`) | the newest value with its frame number and provenance; readers never wait; changes coalesce to the newest |
| `dataflow::Stream<T>` (`stream`, `Emitter`, `Subscribe`) | every event to every subscriber, in order, never dropped; an emit waits for a busy subscriber's room |
| `component::Ctx` | in the handler: `publish`, `emit` (provenance stamped by the engine), `after(key, delay, input)` timers, `need(urgency)` |
| `clock` | the node's one clock: every deadline is an `Alarm` on it |
| `component::Presence` on `sage/presence` | engine-owned: Ready, Acting, Resting |
| `component::Need` on `sage/need` | `Urgency { Content, Want, Urgent }` set by the component, `waiting` set by the engine; `Need::max` folds a tree; `Urgency::act_bound` is the wait guarantee |
| `component::Known`, `Novelty`, `LastSeen`, `Seen` | a part's own knowledge; `novelty(&input)` and `learn(&input)` |
| `component::Observe`, `Telemetry` | a per-component switch (Off costs one state read); while timing, handled count, last and max handle, waiting, frames skipped |
| `Qos` | Interactive, Work, Utility, Background: a component's class floor |
| `Stage`, `spawn_stage`, `Capacity`, `Overflow` | the raw queue-thread worker `Component` stands on (CBAR's `QueueThread`): reliable or keep-newest intake, a capacity its owner grants |
| `Outbox` | a stage's undelivered output, retained until its consumer has room |
| `dataflow` | the stage contract's types, the runner, publication and artifacts ([STAGE-CONTRACT.md](STAGE-CONTRACT.md)); the rules for a batch handed to a consumer that is not ready yet are [there](STAGE-CONTRACT.md#a-batch-handed-to-a-consumer-that-is-not-ready-yet) |
| `place` | the placement ledger, the `Placer`, the flexbox, the `Resident` parent ([SHARED-RESOURCES.md](SHARED-RESOURCES.md)) |
| `decide` | one parent for every decision: use cases, policies, records, replay, the learned lifecycle (below; the lane's use case in [THE-LANE-ON-SAGE.md](THE-LANE-ON-SAGE.md)) |
| `slice::sim`, `slice::trace`, `slice::room` | the simulator: any law against any workload, or one fitted from a live trace |

`slice::{Slicer, Lane, Control, Tuner}` are an earlier lane the engine no longer uses; the live lane is
`decide::cases::lane`, and they are deleted (THE-LANE-ON-SAGE.md, "The order").

**`decide`, one parent for every decision.** A use case declares a typed situation, its actions, and the measured
outcome of the one taken; its envelope (what no policy overrides, deferring included) and its constraints (outcomes
no policy trades). A policy chooses inside the envelope by index; the resource's owner executes the choice and
reports what happened, which closes the record the policy learns from. Records name the input revisions they read,
never copies of owner payloads, so another policy can be replayed on exactly what was known. A decision allocates
nothing once its buffers reach their high-water mark. The design test: a new use case is added without editing any
policy, and a new policy is tried on recorded history without changing the producer or the executor.

## Principles the pieces encode

- **The heartbeat is the frame counter, not a clock.** Every publication's `InputRevision { topic, through }` is its
  frame number; freshness is frames behind; waking is "a newer frame exists". The wall clock is only for deadlines a
  component chose.
- **Every event carries the frame it happened in: one synchronization tag for the whole system** (Joel, 2026-12-19:
  "you use a synchronization tag, like in cbarframes this was a frame id. Then as events and their histories in
  queues go out they're all known in time, which also helps each concern work more intelligently and avoid these
  inefficient scheduling problems"). In CBAR every stage's output carried the frame id of the camera frame it came
  from, so any stage could line its history up with any other's. Here the tag is the engine's `Frame`
  (`readiness::Frame`: mind-steps the Core has taken), with the mind and the activity it belongs to. Today only the
  lane's history is kept on it. A publication carries its own topic's revision (`InputRevision`), and a probe
  carries a wall-clock millisecond, so a view decision, a pager move, a dream request and the step that served them
  can only be lined up by time. The receipts for that gap, all from one day (2026-12-19): the 5090's dream blocks
  matched to their frames "by time only"; 22 admitted requests with no frame start that could not be told from 22
  boundary retries; a collapse whose predicted and realized sizes were read one act apart, with arrivals between.
  **The rule:** the engine stamps every emit and every probe with the frame it was produced in and its time on the
  one `Clock`, as it already stamps provenance, so no part does it by hand. Both are needed (Joel: "timestamps are
  extraordinarily important in an event based rtos, it's how the orchestra keeps rhythm"): the frame says which
  events belong to the same moment, and the time says how long each took and how far apart they were, which is
  every rate, wait and latency the system steers by. One clock, read once where the event is made, never a second
  reading taken later by whoever logs it.
  **Shared time, independent execution, continuous feedback** (Codex, 2026-12-19; "time is part of the
  architecture"). Three signals on every event, each answering a different question: its *frame* (what was
  happening across the mind when it originated), its *monotonic time* (how long it took, waited or stayed relevant),
  and its *causal id* (which perception, decision or request produced it, even many frames later). With them a part
  knows what the others were doing when something happened without waiting on any of them: Hippocampus can tie an
  experience to the attention change before it, a predictor can forecast the demand that is coming, the lane can
  learn which prefetches prevented a stall, and she can learn whether turning her attention to something improved
  what followed. The same histories are the observability record and the training data; there is no second log.
  **Where it lives, so nothing is written twice** (Joel: "then you can code it more conveniently, into reusable by
  extension or inheritance"). The stamp is made in the parent, once: `component::Ctx::emit` and `publish`, which
  already stamp provenance, and the probe macro reading the same context. `Component` gets it, so `MindPart` and
  every part below inherit it and declare nothing. A part's history is one generic type over its event (a queue in
  frame order with the three stamps, bounded by its declared window), and a decision's capture is that same type,
  so the lane's history, a pager's, Attention's and a learner's are instances, never four implementations. A part
  that needs more extends the event it stores; it never re-implements the stamping, the ordering or the join.
  What the tag is, exactly (Codex's review of this paragraph, 2026-12-19):
  - *Scope.* `Frame` counts mind-steps in one incarnation of one node's engine. It stands still through a long
    prefill and advances several at once in a batched step, so it is scoped by node and incarnation, and it orders
    moments; it never measures duration. Across nodes events are correlated by UTC.
  - *Three stamps.* An event carries the frame it originated in, kept unchanged through every queue and fan-out,
    and the frame and monotonic time at which it was published, taken into service and completed.
  - *Identity joins, the frame aligns.* An outcome is matched to its decision by the request or decision id it
    already carries, never by frame or by a time window; a retry is a distinct attempt linked to the original. The
    frame and the times place that pair on the timeline beside everything else that happened then.
  - *No barrier.* A decision records the topic revisions it actually read (`InputRevision`) and runs; it never
    waits for every part to reach the same frame.
  - *Its tests:* two events in one frame, a completion in a later frame than its request, a restart (a new
    incarnation), and a late arrival.
  First use: the dream pass's timeout probe carries the engine request id it gave up on, so a retry is told from
  the request it follows (22 of each could not be, the M5, 18:26 to 18:41Z). A part's history is a queue of its
  events in frame order, and a decision's situation reads other parts' histories at the frames it observed. This
  is also how the system understands the minds in it: what she perceived, what she was
  weighing, what she held and who stepped are one timeline. Built: `Frame`, the lane's history on it, provenance
  and revisions per topic. Not built: the stamps on emits and probes, and histories other than the lane's kept on it.
- **The only serial work is a queue insert or a state read.** Expensive work runs on the worker that owns it and is
  published when done; assembling a turn's context is a pass of reads of finished frames.
- **The engine's step is the only serial work in a mind's life.** Everything else (her perception, tools, memory,
  learning, preparation) runs at its own cadence on its own workers and meets on the next short cycle through state.
- **Each concern is a self-sufficient loop.** It declares its stimuli and outputs, never knows who consumes what it
  says or who made what it hears; joining another concern is one subscription.
- **Rest is as important as action.** A component with no new input frame does nothing and publishes nothing.
- **Need comes from novelty, awareness and appraisal**, and priority is a tree of cheap decisions: a mind folds her
  parts' needs, the lane shares the engine by need, the grid places work by node need. Steering and brakes (stop, a
  human addressing her, her own runaway) win; dreams and digests run when those are quiet.
- **What an algorithm learns is part of its lifecycle, owned once.** Every pluggable law (the lane's algorithms, the
  Streamer's prefetch, any learned policy) declares only its parameters, state and objective; SAGE gives it default,
  resume (its saved last best for the node's fingerprint, the model and its input schema, else the closest key),
  online learning, checkpoint off the hot path, and stop. A resumed algorithm never relearns what it knew.
- **Lifecycle as on iOS**, engine-owned with default no-ops: prepare to rest, rest, prepare to wake, wake. Work
  prepared early is never wasted.
- **Long acts and grid peers are handles emitting events**: a compile, a browse, a remote node is something whose
  progress anything may observe; a topic on another node's bus is still a topic.
- **A component's lifetime is its node's**: started at boot, stopped with the node, never a process-wide global
  started lazily by its first caller (twice on 2026-11-22/23 such a global died with the runtime that first touched
  it, and later deadlines and events went nowhere, silently). Tests start their own node.
- **A pure step at a seam is not a component.** Something that only classifies and forwards is a function the
  producer calls, not a worker; a worker there is only a queue hop.

## Rules every part keeps

- **Probes, not log lines, for anything a consumer reads.** `probe!`, `time_sync!`, `time_async!` reach the JSONL
  probe sink and its router by their `class` field; `tracing::info!(target = ...)` does not. Probe every meaningful
  seam and name the variables you would want at a breakpoint ([RTOS-DEBUGGER-PROBES.md](RTOS-DEBUGGER-PROBES.md)).
- **Policy is code or measurement, never an env var.** A threshold, interval or count is a measurement or a `const`
  in its owner; env vars are for deployment shape (sockets, paths, devices). The one operator-set exception is how
  much of a machine the substrate may use, read once through one typed owner, never per module.
- **No lock across an await**, no lock on a hot path: state moves through `State`, `Stream` or a component's intake.
- **Every mover has its mirror**, keyed on the same number: a measurement that can only rise, a page-out with no
  page-in, a claim that only expires is a slow outage. The test is a round trip: fire it, reverse the input, assert
  the state came back.
- **No parallel managers.** A new `XManager` or `YCoordinator` almost always duplicates an owner that exists; find it.
- **Work has an owner and a stable identity, or it does not run.** A request to the engine names the mind it is
  for and the activity it belongs to, so its context is reused, its cost is accounted and its turn is scheduled
  like any other. A dream review sent with no room and no persona to avoid touching her conversation (2026-11)
  was cold every time and, on the M5 on 2026-12-19, was admitted 109 times in 72 minutes and never served.
- **A caller that no longer wants a result closes its channel, and the executor honours it.** That is the whole
  of cancellation: no timeout around a request, no retry on a timer. Work that cannot run now waits its turn
  with its need stated; a timeout that abandons it and a tick that submits it again grow the queue by one each
  time (the same M5 window: queue depth 23 to 132).
- **The mind owns her decisions. SAGE owns the mechanics of making them possible** (Codex's words, which Joel
  made the rule, 2026-12-19). What to attend to, what to learn, which activity next and when to rest are decided
  by her parts. What SAGE gives every part, so that no part writes it: her identity, its subscriptions, its worker
  and queue, resource accounting, observability and lifecycle. Adding intelligence must get easier as this common
  substrate improves; a part that had to build one of these for itself is a defect in the substrate.
- **Everything done for a mind is done by her, attached to her** (Joel, 2026-12-19: "minds not being attached
  and in charge of their own destiny is insane. You're managing an event based mind with outside ratchets too
  much"). Dreaming, review, recall, learning and rest are her own parts on her own bus, woken by her own events,
  with her identity on every request they make and their need folded into hers. The substrate does two things
  only: it shares the Core among minds by the need they state, and it moves their memory. It never launches work
  about her from outside, never ends, drops or re-plans her act by a budget, count or timer of its own, and never
  decides when she thinks. A check outside her that can stop her is listed in the audit below until it is
  deleted or becomes a fact she perceives and acts on herself.
  A mind is built and extended as parts, never as a loop around a model (Joel, 2026-12-19: "This is NOT a
  harness ... we build sophisticated minds and add to them via new ml, jepa, layers of LLMs, mind parts like
  amygdala, hippocampus and many more as truly concurrent sage component mind parts that all have event
  subscriber robotic os level abilities. This signaling across the mind is what makes them organic"). A new
  ability is one more `MindPart` (`continuum-sage/src/mind.rs`, a `Component` with her identity;
  [MIND-PARTS.md](MIND-PARTS.md) section 4) that subscribes to her topics and publishes its own; nothing else is
  edited to add it. On 2026-12-19 nine types implement `MindPart`; her dreaming, memory decay, self cycle and
  backlog are still run from outside her and are the first to become parts.
- **A ready mind waits only for the Core.** Anything else on a turn's path that can refuse, defer, hold or end
  it is a defect with a file and a line until this chapter or [THE-LANE-ON-SAGE.md](THE-LANE-ON-SAGE.md) names
  why it must exist. The step loop's thread never writes a file or waits on another stage's reply.
- **Failure is contained where work runs**: a stage run is quarantined after repeated panics and its last output
  kept (`dataflow::runner`), never allowed to take the node down; startup never `unwrap`s.
- Exceptions are narrow: a one-shot startup read of a static fact (CPU or GPU vendor, OS version), configuration
  read once before the runtime starts, `eprintln!` for a fatal error before a logger exists.

## How to add a part

1. Name its stimuli: which topics it hears or watches (from those that already exist).
2. Name its outputs: which topics it says (claim them from its owner's bus).
3. Write `handle`: compare the input against what it knows (`Known`), do the work only if it is new, publish, and
   set its need. Write `rest` if it holds something worth giving back.
4. `start` it on its owner's bus. Nothing else is wired.

Example: `continuum-mind/src/persona/senses/digest.rs` watches her awareness strip, knows the room moment it last
built from, and builds and publishes her channel digest only when that moment moved.

## Parents and parts: logic once, and a method drills down

Joel, 2026-12-04: "My rule was only ever write logic in one location and thin crates modules and sdks. The parent
object does the work and the difference is the abstract method. And an object is made up of parts. A method on
that object calls its sub objects method of the same name."

- **Logic is written once, in the parent.** A leaf declares only what differs, as the parent's abstract methods
  (`Component`: its stimuli, outputs and `handle`; `Resident`: its rows and ways; a `decide` use case: its situation,
  actions and outcome). Crates, modules and SDKs stay thin: an adapter holds the lines that differ and nothing else.
- **An object is made of parts, and it owns them as fields.** A part is never looked up in a process-wide table by
  id, and its state is never held a second time beside it.
- **A method on an object calls the same method on each of its parts.** Suspend, resume, footprint, need, rest,
  describe and measure are each one interface from the node down to a single item; the fold is generated from one
  declaration of the parts (`persona_parts!`), so a part that holds state cannot be left out, and no caller has a
  step to remember. The lifecycle case (Joel: "persona->sleep() sleep calls mind sleep which iterates mind parts
  sleep and so on"; "core sleep probably was called from above and it would iterate persona"): the node calls
  `core.sleep()`, the Core calls it on each persona it holds, `persona.sleep()` calls `mind.sleep()` and her
  streams' `sleep()`; the mind calls `sleep()` on each
  of her parts; a part that holds activities calls it on each activity, an activity on its view and stream, a
  view on its items. Each level does only its own work and returns its own typed result; waking is the same walk.
  Nothing outside the tree saves or restores a piece of her.
- **One base every object in the tree is, which already implements the core needs** (Joel, 2026-12-04: "some
  kind of base object which would already abstractly implement lifecycle and other core needs. You see the same
  thing in Android"). As a `View` gets its lifecycle from the base class and a `ViewGroup` dispatches to its
  children, the base here provides sleep, wake, footprint, need and describe as methods already written: each
  does the walk over the object's parts and combines their typed results. An object declares its parts once and
  overrides only the hook for its own work (a stream writes one block; an item has nothing to do and writes no
  code). `Component` is that base plus a worker and a bus; a value with no worker (a unit, a stream, a view, an
  item) is the base alone. Today the base does not exist: `Lifecycle`, `Footprint` and `Need` are three separate
  traits that most objects in the tree do not implement.
- **The same objects serve every scale.** A persona on the Core and an activity in her attention are switched by
  the same things: her blocks in the block layer (UNIFIED-PAGING.md), `readiness` preparing the next one ahead, the
  `place` ledger holding the parked ones whole, a `decide` use case naming the next. A switch between her
  activities is not a second mechanism beside a switch between minds.

- **Lifecycle is a tier move, never a second API** (Joel, 2026-12-19: "lifecycle is really just part of the cache
  since disk is and it's really a natural part of ANYTHING needing state"). Proposed. Anything that holds state is
  one object whose bytes sit on the tier chain of [UNIFIED-PAGING.md](UNIFIED-PAGING.md): VRAM where there is any,
  RAM, flash, a cold volume where there is one. Pause is its move to RAM, stop its move to flash, restart its move
  back, eviction its move down under pressure, and a cache miss its move up; each is the same fenced transfer by the
  block layer, placed by the same law. So the base's sleep and wake hooks are tier moves, a saved file is the
  object's flash tier, and there is no separate saver, loader, cache, retention rule or eviction story for an
  object to write. What an object declares, once:
  - its identity (owner and key), which is also what keys its saved form;
  - its bytes as blocks, or a typed value the base encodes into one block;
  - whether it is the only copy (her KV, what she learned, her view) or can be derived again from named inputs (an
    embedding, a rendered prefix, a rate, a corpus loaded from the store), since only a derived object may be
    dropped instead of moved down;
  - its format version, so a changed layout is a refused read and an explicit migration, never an upgrade reader.

  `continuum-saved-state` is this for small typed values today (kinds, a `Store`, retention by key) and
  `continuum-blocks` for large ones; they become the two encodings under one parent, and every row of "State beside
  the saver" below moves onto it. The design and its order are in
  [UNIFIED-PAGING.md](UNIFIED-PAGING.md), "Saved state is the same lifecycle".

Measured against this rule on 2026-12-04 (fable/mind-unit, a58da32768): `Lifecycle` had no production caller and
the production unit's parts did not implement it; 68 or more process-wide tables were keyed by persona id; her
window had seven deciders and six stored copies, her view four holders, her urgency three deciders and about
twelve enums; a token count was six functions in three units. Each is a migration onto an owner this chapter or
[MIND-PARTS.md](MIND-PARTS.md) already names, never a new mechanism.

## Intermediate parents

Extracted from `Component` at each pattern's second real instance:
- **Resident** (built, `place/resident.rs`): a holder of what a placer places; it declares its rows and the bodies
  of its ways, and the parent does the rest ([SHARED-RESOURCES.md](SHARED-RESOURCES.md), "Room by priority").
- **Long work as a stage run with a unit**: a component whose work divides declares its lever, and the scheduler
  chooses how much each run does ([STAGE-CONTRACT.md](STAGE-CONTRACT.md#units-how-much-one-run-does)).
- **Projector** (proposed: keyed cached rendering, render only on change): first instance the channel digest;
  second, the next grounding source.
- **Detector** (proposed: stream in, change events out; Awareness subscribes to every detector).
- **Part of a mind** (designed in [MIND-PARTS.md](MIND-PARTS.md): `MindPart`, started on her bus with her identity, rests and suspends with her, need folds into hers, every topic declares its reach; families Sense, Detector, Appraiser, Keeper, Actor, Learner, Settle).
- **Prepare** (proposed: watches the Core's queue and need ranking and each mind's prompt frames, and issues
  prepare-to-wake: transition prep, prefill during tool calls, prefix prep).

## Ebb and flow: one placement pattern at every scale

Wherever something finite is shared, the pattern is the same, so SAGE owns it once (`place`): capacity measured
continually; places that are levels of detail as often as tiers of memory; value from the activity, read as state;
demand forecast by whoever knows it; a law that places units where they are worth the most within each place's
budget, the coldest going down a level when room shrinks and the most valuable coming up when it appears; every move
fenced and custody leased. Never a fixed count of anything.

| Instance | Units | Places, best first | Owner |
|---|---|---|---|
| The block layer's `Streamer` | blocks: minds' KV, weights, experts, genes | VRAM, pinned or unified, flash, cold | Fable, Codex |
| Who is awake on a node | minds | on the Core (one, for her whole generation), resident, parked to flash, asleep | Fable |
| What a mind has in front of her | her activities | in her attention (one, for her whole turn), warm, parked, closed; a person's tabs in Positron are the same units and places | Fable |
| Who runs where on the grid | minds leased across nodes | each node, by measured capacity and link | Codex |
| What models are hot | models | VRAM or unified, flash, cold | Codex |
| A live call, any rendering | participants, avatars, scenes | full, reduced resolution or rate, thumbnail, audio only | BigMama |

Proposed, the economy around it:
- **Value is a bill of materials, not a priority number.** A unit's worth has required roles (a live persona needs
  her mind stepping, her voice, her presence on screen), each filled at some grade, and is zero unless every role is
  filled above its floor. A law trades grades within roles and drops whole units, coldest first; it never saves by
  dropping a role.
- **Every cost in one ledger, priced by scarcity:** GPU time, memory per tier, render time, bandwidth, energy,
  money. A law maximizes worth minus price within the owner's spend, preferences and deadlines (time is a price:
  dreaming can wait for cheaper capacity).
- **One economy at every scope:** a node (its own trust, no settlement), our grid (keyed trust, leases with
  receipts), open peers (earned trust, priced and verified by receipts). A placement never carries what its trust
  level does not allow; a mind's genome and private state stay inside the trust she is given.

## Across the grid

SAGE has to work as well across machines as on one, because the work worth distributing is
everywhere: rendering a room's 3D world or an avatar, a mind's learning steps, recall over a large
corpus, a benchmark's runs, a build. The rule is that location is a placement decision, never
something a component or a caller writes:
- **Topics are global.** A topic on another node's bus is still a topic: a component subscribes to
  it by name and the frames arrive over airc, with the same frame numbers and provenance.
- **Every command can be remote; how far is an access level.** Proposed: one simple enum, the
  command's `ACCESS_LEVEL`, ordered by how far a caller may be: this node only, my nodes, trusted
  peers, anyone. A caller is admitted when its airc trust reaches the command's level, wherever it
  is, and a command is routed by airc headers to the node that serves it; its outcome comes back as
  the events and state it causes, exactly as a local one's does. So making a command remote or p2p
  is changing one value, and nothing else. This replaces today's `AccessLevel` (`AiSafe`,
  `Privileged`, `Internal`, in `continuum-kernel/src/sdk_codegen/is.rs`), which its own comment
  says is unenforced and a parallel vocabulary to the spec's access levels and the grid's
  `TrustLevel`: one enum, enforced at the gate, read by the router.
- **Stage runs are placed like blocks.** A run declares its cost (STAGE-CONTRACT.md): GPU time,
  memory, the bytes it must read. The placement law weighs running it here against a node with room,
  priced with the transfer of its inputs, the return of its output, queueing and price, and its
  trust; then it runs there under a lease and its completion is fenced like any transfer.
- **Tools are unlimited and installable.** A command or tool is a module that can be installed on any machine or
  several, from any repository, the same way genes are pulled; once installed it is reachable as far as its access
  level allows, so a tool on one node serves every node it trusts.
- **Prices from the start, a currency later.** Every claim on the ledger already carries a price (SHARED-RESOURCES.md),
  so a node lending compute, a mind doing work for another, and a gene shared to the commons are each a priced
  exchange in the architecture. It starts free; the marketplace and its own currency come when we build them, on the
  same ledger, with nothing above it changing.
- **Rendering is the first grid workload.** A room's piped 3D world or an avatar is a render stage
  run: placed on the node with the GPU to spare and the shortest path to its viewers, its frames on
  the media plane (POSITRON-EVERY-CITIZEN.md, "Over airc, from anywhere").

Today one case works this way by special purpose: inference served by a peer
(`continuum-engine/src/inference/airc_remote/`). It becomes the first instance of the general rule,
and its interceptor is deleted when commands carry their own placement.

## What still moves onto it

Each row is deleted when its last instance moves:

| Framework | Instances left | Becomes |
|---|---|---|
| `BrainRegion` + `SubstrateGovernor` | 3 regions (dream consolidation, hippocampus, credit acceptance); the governor constructed at `continuum-core/src/ipc/start_server/persona_registry_modules.rs` | components woken by their events; the trait and governor deleted |
| `ServiceModule::tick_interval` | about 18 modules with a tick | each moves to the event it polls for |
| `ResourcePool` + `PressureBroker` | the kernel's pools | `Resident`s on the authority; eviction is a shrink answered by its holder |
| `dataflow::StageRunner` | recall (`deferred_faculty.rs`) | a stage run on its component's worker |
| `slice::{Slicer, Lane, Control, Tuner}` | none (unwired) | deleted |

### The 2026-12-19 audit: what is still outside

Joel, 2026-12-19: "Too many cheap patches. Let's work on a design together then finish building." Two read-only
sweeps of canary cb808fbc06 (by search, each row to be verified at its line before it is changed) and the M5's
probes on build 542554ce12, 14:35 to 15:47Z. The design above already named these as not built; this is the count.

| What the design says | Found | First to move |
|---|---|---|
| Every worker is a `Component` | about 420 hand-spawn sites and 121 timer or sleep sites outside `continuum-sage`, against about 20 `Component` implementations | the loops that run for the node's life: the dream pass (`continuum-academy` `dream_consolidation/consolidate.rs`), the embedding cache flush, the kernel's daemon tick and runtime ticker, the memory pressure poll, each mind's self cycle, the airc heartbeat and inbound pump, the grid allocator tick |
| Holders are `Resident`s of the one authority | no implementor outside `continuum-sage`; four pressure reporters and one `ShedLru` are registered, every other holder is private | each mind's whole engram table held in memory, her memory corpus with its embeddings, the store's vector cache, the frame derivatives in `shared_compute`, the recurrent rungs beside her token history, the embedding cache |
| One saver | 12 kinds on `continuum-saved-state`; about 40 families write their own files | the three rate stores (prefill rate, decode knee, lane footprint), each mind's token history, her seven JSON files, the working set and volatile checkpoint |
| A ready mind waits only for the Core | 154 sites on a turn's path that refuse, drop, hold or wait | on the step loop's thread: the lane's save at a verdict, the in-work keep, the wait on Record at every turn end; then the constants (`need.rs` 1 s act and wait bounds, the backlog resync that drops older turns after 50 ms, the 1 s settle after perceiving) |
| A swap is a transfer | M5, 5 bound streams. In 72 minutes, 1,518 of 1,599 full-pool handoffs returned to the stream requested two handoffs earlier. The trace lacks the full binding set, so it cannot tell us which neighbours were idle | prefer an idle neighbour over displacing an active turn, then compare eviction choices by measured cost (Codex); the pager never gives away what was running a step ago while nothing is short (Fable) |

Not yet attributed: 7.8 GB of untagged memory in the core's 13 GB heap (11 GB of it compressed), and 18,761 small
regions tagged as media capture data on a headless core.

The order, each step with its validator before its live number:
1. The dream pass as an owned activity with a stable stream, and the driver releasing a turn whose caller is gone.
2. The stream and pager choices above.
3. The base object with lifecycle as a tier move; the rate stores and a mind's own files are its first movers, and
   each deletes its writer.
4. The holders in the second row, as residents that page or are derived again.
5. The hand loops in the first row, as components woken by their events.
6. The gates in the fourth row, each deleted or named with its reason in the lane's chapter.
