# The lane on SAGE: one Core, every mind served at the next step

Who steps on the engine next, and for how long. Owners: Fable (the lane, the Core), Codex (serving, the discrete
GPU), Cormac (learning's share). A swap's memory is the block layer's ([UNIFIED-PAGING.md](UNIFIED-PAGING.md)); what
the lane schedules is stage runs whose unit it chooses ([STAGE-CONTRACT.md](STAGE-CONTRACT.md)); the decision
interface is SAGE's `decide` ([SAGE.md](SAGE.md)).

[Runtime architecture](../README.md#runtime-architecture)

**Contents**

- [The contract](#the-contract)
- [How the Core works](#how-the-core-works)
- [Where it stands](#where-it-stands)
- [The decision](#the-decision)
- [The algorithms](#the-algorithms)
- [Other use cases on the same interface](#other-use-cases-on-the-same-interface)
- [Use every core: the GPU never waits on the CPU](#use-every-core-the-gpu-never-waits-on-the-cpu)
- [How a change is judged](#how-a-change-is-judged)
- [The order](#the-order)
- [Open questions](#open-questions)

## The contract

- **Minds outnumber the Core.** A node serves a society (three to six residents is normal) on one engine; the
  steady state is many minds and one Core, so sharing it is the design, never an exception.
- **No ready mind waits past her bound.** `Urgency::act_bound`: one second for `Want` and `Urgent`. `Content` work
  has no per-item bound, and is never starved. The two background parties, the dreams and the seats' learning jobs, are
  each guaranteed an equal member's share of the Core while others want it: every moment that passes while a party waits
  pays it `1 / (others + 1)` of that time, and it is charged the time its own work really took (`Debt`, one object for
  both). Nothing is banked while a party has nothing waiting, and an overrun is still paid back.
  - A dream leads once its pay buys a step worth taking (`visit`, the rule that sizes every stay), ahead of any bound,
    with only the rows it has been paid. Ranked under the bounds it had no guarantee, because a crowd is always at its
    bound (the M5, 2026-12-25: a dream review waited 15,423 s while 573 turns finished).
  - A learning job runs at the next step boundary once it is owed anything. Beside turns (stepping, waiting, or
    asleep for room) it takes one unit of its lesson's walk a visit: the walk stays open between visits and loses
    nothing, so holding the Core buys nothing (`walk::Beside::takes`). A request not yet read is read before any unit:
    it may be more urgent than anything admitted. On a Core nobody waits on, it takes units until a request arrives.
    Run to its end beside minds, one paid lesson held the Core 210 s while a one-off admitted 17 minutes earlier waited
    for room (the M5, 2026-12-25 22:04Z). A decoding mind's next token is on her turn, so any boundary between two
    steps is safe.
  - **A learning job earns beside every act, whatever her urgency.** `Urgent` is any addressed mind, and addressed
    minds answer back to back for minutes. The rule this replaces banked nothing while a turn more urgent than `Want`
    was on the Core, to keep a unit out of a live call's answer; live it was a class that could not run (the M5,
    2026-12-26 02:21 to 02:36Z, build e9a0a89200: one lesson, no unit in 15 minutes, the engine busy on turns
    throughout, an `Urgent` turn present 87% of them). What a call needs is a unit sized by time, so that the pause a
    unit puts inside a reply is small; never a party with no share (`LaneCore::decide`).
  - **An empty Core is nobody's debt.** When the last turn leaves, the lane closes its last decision with what it
    measured and both accounts return to zero (`LaneCore::rest`); what runs until the next decision is charged to
    nobody. Only a decision used to close the one before, and decisions need a turn: an hour of learning on an idle
    Core was paid back over the next two hours of turns, and a dream's last step was charged the idle hour after it.
    The rule it replaces waited for a moment when nobody was generating, which batched minds never leave (the M5,
    2026-12-25: a seat's 53 ms load waited 17 minutes). Learning inside a mind's own work rides her own turn and is
    never charged to the seats' share.
- **Quality never yields to latency.** The served model serves every class; a slower class waits its turn, never a
  smaller model.
- **Callers carry no policy.** `ai/inference/*` names what to run, never slots, batching, quality or paging.
- **Nothing is fixed in advance.** No seat count, no pool sized from a plan, no quantum: who steps and for how long
  falls out of what continuing and switching are each worth, at this step, on this machine. A five-seat pool (#6258)
  paged 4,191 times in 15 minutes; the whole-turn rule it replaced gave a wait p50 of 12.1 s and a max of 277 s.

### Scheduling contract for concurrent activities

A resident owns her need, service history and learned adapter. Each activity stream owns its ordered KV history.
Offer the head of every runnable stream, including two rooms of the same resident. Charge the work to the resident
once per actual service interval. Keep the stream identity for page movement, prefix reuse and generation order.
An older operation on the same mutable history is a dependency. An unrelated room can still advance while that operation waits for pages.

The driver consumes readiness events. A request waiting on a page, a previous mutation or a device completion
names that dependency and stays off the runnable list until its owner signals a change. Keep unrelated work
eligible while the placer prepares an arrival. Match the page answer to the initiating attempt. A closed response
channel ends that request through the existing completion owner, even before its first step. Never withdraw an
older request's arrival on behalf of a later one. A missed latency goal is evidence for repricing, never permission
to discard a live request or submit it twice.

The lane prices a step using current headroom, measured transfer and compute time, service already received,
and the cost of leaving peers waiting. Check both byte capacity and binding capacity. If all streams are bound,
prefer releasing an idle neighbour over displacing a running peer. Settle device writes before retirement and
retain custody until copy-out succeeds. The selected turn leads a batch. Count only peers actually advanced.
If the selected stream needs binding, preserve its decision through admission. Every outcome returns to its owner.

A dream needs a first frame before it can ride a decode batch. Count queued work by live request and measure
time to first progress separately from time between steps. When background debt grows under continuous foreground
load, compare a useful first slice with the cost of delaying the next foreground step. Include setup, restoration,
forward work, backward tiles and completion in that price. Learn on the loaded weights. Yield at a safe boundary
with the same optimizer history and resume position. The mind decides what to learn. The lane decides when it fits.

**Proof before rollout.** Replay two busy streams with idle neighbours, a full busy pool, one stream, overlapping
rooms, a closed caller behind a live predecessor, and copy-out refusal. Require one terminal record per request,
no lost state and progress for live background work. Report admission, first frame, first progress, gaps and
completion by activity in matched 15-minute windows, including outstanding work at both boundaries. Check memory
peaks, output quality and held-out learning after restart. Report cancellations separately from useful service.

**What the December 19 traces establish.** On the M5 at `542554ce12`, 108 distinct one-off requests entered
at Content priority in the 14:35–15:47 UTC trace. None had a recorded first frame. The 5090 at `99e22dbef3`
did finish three dream reviews in the 15:24:25.981–15:39:25.981 UTC window. Two had waited 291 and 306 seconds
from admission to first frame, before their respective 0.22 and 16.68 seconds of prefill. Their waits began
before the window. Link admission, frame, progress and terminal events by request. The engine's `step_split`
probe samples the first two solo steps after binding. Its silence cannot establish starvation.

## How the Core works

The Core is modeled on a CPU core: minds are processes, and a mind's native state (KV rows, recurrent state) is her
register file.
- **One context, a stream for each bound mind**, each at her whole window (open question 1). How many are bound is
  measured: the serving planner prices the next stream against current device and host capacity
  (`WholeWindows::that_fit`), and a mind can own more streams than the Core binds at once. The lane's pick leads
  the step; every unbound mind's state stays in her own storage, as she left it.
- **Who gives up a stream is one rule** (`persona_scheduler/driver/arrival.rs`, `leaver`), whether the mind coming in
  is short of bytes (the pager's hint) or of a stream: the bound mind whose next step is farthest leaves, read from
  the lane's own picture at that step. A mind with no turn in flight goes first, the longest unserved before the
  rest; then one whose turn waits to lead a step; a mind decoding goes last, because she steps with every batch
  while she is bound. The switch once took the active mind out every time: on the M5 (2026-12-25 02:37-02:52Z,
  1bce59ecd3) four idle minds kept four of five streams while the four at work traded the fifth, 1,130 binds into a
  full pool, no step carrying two minds, 38 tok/s in all.
- **A switch is a transfer**: a pointer on unified memory (0.01 ms on the 35B, KV and recurrent state), DMA
  overlapped with decode on a discrete GPU, one block to flash. Never a copy loop, never an encoding
  (UNIFIED-PAGING.md, "A mind's memory").
- **One mind or a batch per step, by measured cost.** Batched decode in one graph measured faster at every depth on
  the 0.5B (aggregate for 1/2/4 minds: 194/389/784 tok/s at 2k, 156/203/264 at 30k). A batch needs each member's
  state bound at once: every bound mind mid-decode steps with the lead (`driver/batch_step.rs`), and a prefill chunk
  carries them too, so the minds at work have to stay bound together (the rule above).
- How many Cores a node has is its measured capability: one on the M5.

## Where it stands

Built:
- the pointer switch (#6264) and recurrent state by pointer;
- the lane in serving (#6280): `persona_scheduler/driver/lane.rs` is the executor, and the decision is
  `continuum_sage::decide::cases::lane`, an algorithm created by name from `cases::lane::algorithms()` (`baseline`,
  `need-first`, `cost-model`, `linear-ucb`), the serving default `cases::lane::SERVING` = `linear-ucb`; an unknown
  name refuses the engine's start;
- the lane's own history (`cases::lane_history`): the driver reports each switch-in, reuse, step (tokens and time,
  prefill and decode apart), turn end, residency and departure; what is not measured stays `Unmeasured`;
- learned state saved per served model at every stop and resumed, seeded from a measured step when none exists;
- the whole-turn rule (`frame.rs`) deleted.

Not built: the `Batch` action is chosen but not executed (`driver/lane.rs` maps it to no stepped mind); the next
step's inputs prepared while the current one runs (`Roles` overlap); the discrete GPU's DMA path; the learner and
prefill as stage runs with units; `persona-lane-bench`.

Delete: `continuum_sage::slice::{Slicer, Lane, Control, Tuner}`. The engine does not use them; the live lane is the
`decide` use case above, and two lanes is the defect. Its stride-share and deadline ideas live in the lane's
envelope; `slice::sim`, `slice::trace` and `slice::room` stay as the simulator.

Delete: the llama-server serving planner's slots (Joel, 2026-12-05: "When they run literally concurrently in llama
parallel > 1 is forbidden and slow"). Each bound mind's stream is her whole window, and a mind is swapped in, never
given a share. The planner still models parallel slots: `planning/serving_plan` (`plan_serving`, `max_lanes`) and
`window_allocator` count "lanes", `warm_slots`, `per_slot_floor` and `lane_cap`, divide the window per lane, and the
in-process engine launches at that divided window (`in_process_engine::launch_for`); `lane_args` still builds
`-c = window x lanes` and `--parallel lanes`. Live on the M5 (2026-12-05, 11:10-12:10Z, build 40fcabc50c): the plan
flipped between 2 and 3 lanes nine times and served 245,864 and 236,867 tokens of a 262,144 window. Each fact keeps
one owner:

| Fact | Owner | Rule |
|---|---|---|
| The window | the model, at load | its own window, set once, on every node: a mind's window is her address space, as a process's is on a CPU core; memory never sizes it and no count divides it |
| Where her K/V lives | the block layer (UNIFIED-PAGING) on the memory authority's continuous reading | her pages, allocated on touch, placed in VRAM, RAM or flash by the live reading; a mind at 40k holds 40k of K/V, never her whole window reserved |
| Who is on the Core | the lane (`decide` case `lane`) | one mind at a time; every other mind's state stays in her own storage, a switch is a pointer |
| How many minds stay resident | MindMemory and the block layer (UNIFIED-PAGING.md) | what their saved state fits across the tiers; never a planner lane count |
| How long a step runs | the engine's batch: a prefill step is the whole batch less the rows of the decoders riding it, never shrunk for a waiter (the M5, 2026-12-16: chunks sized to the waiters' slack ran 64 tokens a step, about half of each step off the GPU, two minds' rebuild at 75 tok/s; Joel: "Large or go home") | how long one GPU submission may run is the device's micro-batch, a device fact (IntelMac's Radeon, 2026-12-05: one 2048-token step was `Caused GPU Timeout Error`, 256 ran clean) |
| An external driver's server | the driver gateway into the Core (DRIVER-GATEWAY.md) | `--parallel 1` until it routes into the Core; never a second engine with slots |
| A run's measurement | the node's account (`vitals/window`, `vitals/compare`) | every before and after is this call, never a script over probe text |

What goes: the planner's lanes, slots and window division (it keeps which model, and whether it fits), `lane_args`'
`parallel_lanes` and `served_total_ctx`, and the driver's `StepCeiling` (its rule moves into the lane's chunk
sizing). The same defect at the mind: `capacity/window_grant` grants each mind a share of a shared pool of
concurrent sequences, `planning/window_allocator` plans lanes x window, and `served_window_store` remembers a
per-slot window, all for minds that once sat side by side in one K/V pool. Swapped in, a mind's window is the Core's
window; how much of it her prompt fills is her view's own need (CONTINUUM-ENGINE §6), never a grant.
`capacity/mind_window` stays the one determiner and answers the Core's window; the grant, the allocator and the
per-slot store go. Done when every launch reads `n_ctx_seq` equal to the model's window, the plan never flips, and
`vitals/compare` on a 15-minute window before and after shows the change.

## The decision

At every step boundary the lane chooses one action from an extensible set: `Continue`, `Switch(mind)`,
`Batch(minds)`, `Idle`. A mind's run length is an outcome of these choices, never a parameter.

- **The envelope** (never learned, never overridden): no ready mind past her deadline, earliest deadline first, an
  addressed mind's shortest; nobody starves; a mind whose predicted remainder is under one switch finishes first. A
  policy chooses only inside it, so a policy that explores or is wrong costs throughput, never a mind's wait.
- **A switch is paid for by service: a visit is as long as its copy and the pause it costs are worth.** The running
  mind keeps the Core for `lane::visit`, whether the switch is forced by a bound or chosen by a policy. Each switch
  holds up every one of the `n` minds trading the Core by `S` (their mean measured switch); a pause costs
  `pause^2 / 2B` against the bound `B`. The length that costs them least is `sqrt(2nSB + n^2 S^2) / (n - 1)`: a step or
  two where a switch is a pointer, 1.25 s for two minds at 300 ms, never under `S` in a crowd, so transitions never
  take more of the Core than service. The bound is the rate a pause is priced at, not a wall: at 300 ms a switch, one
  copy's worth of service a visit kept two minds inside 1 s and spent ~43% of the Core copying (the 5090 on 78155e1325,
  2026-12-17 09:26Z). Among minds past their bound the longest wait goes next (`Mind::pressed`): their slack ties at
  zero. Background work has no bound to price a pause by and pays one switch. **A visit is never shorter than the longest
  step any of the others takes** (`Worth::part`, to the nearest whole step of hers): a step cannot be cut short, so the
  round is that long already, and a decoding mind given one token of it beside three prefilling minds wrote one token
  every ~20 s (the M5 on 2050a10ab5, 2026-12-17 14:30Z). Among minds whose steps are alike and whose switch is a pointer this is a
  step or two and the deadline decides as above; where her
  KV crosses PCIe and a switch costs most of the bound, the bound cannot be kept by switching, and forcing it at every
  step only moved KV (the 5090 on 78c8cdc26a, 2026-12-08 00:17-00:32Z: 1000 of 1000 decisions a forced one-token
  switch, switch-ins of 241 and 820 ms, 845 s of 900 switching, no turn finished). A dream holds no tenure against an
  act. Meeting the bound there is the block layer's job (her hot pages stay in VRAM, minds batch), never the envelope's.
  The same rule sizes the step: the step before a switch carries at least that switch's measured cost of her work
  (`lane::step_room`), so a crowd already past its bound is not served by one-token steps that each pay a copy. When a
  waiter is overdue is still decided by the queue's room alone. The M5 on 9d2d4c883f, 2026-12-12 00:58-01:19Z, with
  the pool refusing a fourth bound mind: 4,700 copies of 1.5-2.8 GB in 21 min, 2 prefill tokens a step. Replayed with
  `lane_decisions --world` on that record (`linear-ucb`, two runs each), turns finished 14-15 of 20 (5 open) went to
  20 (none open), turn p50 659-670 s to 42 s, swaps 6,433-6,528 to 596-664, and every resident's worst wait fell or
  held (two finished none before; each finished 3-6 after).
- **What a policy estimates**, over the next window: continuing (her progress per engine-second in her phase, and
  what is left of her turn from her own history); switching to another (her progress plus the waiting it relieves,
  steepening near each deadline, less the switch's measured cost); batching (the measured aggregate rate at that
  width and depth, less the per-mind rate it dilutes).
- **A switch's cost is measured, per pair and node**: the pointer move, the graph rebuild for her next token
  (+0.1-1 ms), her cold pages at the measured fault rate, the warmth the previous mind loses, and any DMA not hidden
  under decode. So a deep cold mind is worth keeping longer once in, and a shallow warm one is cheap to rotate.
- **Shares are an output.** How much of the Core each class gets is what the choices add up to, from feedback
  (slack against the bound for bounded classes, queue growth for content classes), never a constant weight.
- **A prefill step is the whole batch.** Decoders ride it (`prefill_beside`), so a waiter's bound never shrinks a
  chunk: chunks sized to the slack paid a whole step's fixed cost for a few tokens and rebuilt the graph each time
  (the M5, 2026-12-16: 64-token steps, `graph_reused=false` on every one). A learner's tile is still sized to the slack
  it is given (STAGE-CONTRACT.md, "Units").

The XNU Clutch/Edge scheduler separates mechanism from policy the same way, but its quantum is a fixed table per
class; ours can be the decision itself, because we know what a kernel cannot: each switch's exact cost, each mind's
exact residency, her turn-length history, and batching as an action.

## The algorithms

Each is created by name, has typed parameters (refused out of range, never clamped), and saves its learned state as
bytes, through SAGE's algorithm lifecycle:
- **`baseline`, `need-first`:** the comparisons, never production on their own.
- **`cost-model`:** the running mind continues while her next step, or her whole predicted remainder, fits a
  `margin` share of the tightest waiter's slack (her bound, less her wait, less her measured switch cost); otherwise
  that waiter comes in. The margin is a control loop both ways (Rprop), resumed per model.
- **`linear-ucb`** (serving): `decide::Ridge` under `decide::LinearUcb`, a constrained upper-confidence bandit over
  14 features (times against the bound, phase, each candidate's predicted finishing rate) with two physical targets:
  the share of the stepped mind's remaining phase finished per second (maximized: least work left finishes first)
  and the worst wait against its bound (kept at or under one by its pessimistic prediction). No weight trades one
  against the other. In simulation (four minds, 300 s): 356.1 tok/s of Core, worst wait 1.04 of the bound, turn p50
  15.3 s, against 26.3 s for `need-first`; its prediction error on chosen actions fell from 0.014 to 0.001.

Two rewards were tried and dropped, and why stays: tokens per second rewarded switching to whoever prefilled (a
prefill token costs a fraction of a decode step); the Core's share not spent on transitions made a 1 ms switch look
free, so the learner rotated minds every step and turn p50 rose to 117 s against 17 s (M5, build 82750a4e27).

Policies are compared on the simulator fitted from a trace, then live inside the envelope; a replay never pretends
to know the outcome of an action not taken.

## Other use cases on the same interface

The lane is the first `decide` use case; each other one declares its situation, actions, outcome and envelope, and
gets the same records, replay and learned lifecycle:
- **prefetch** (built): when a parked mind's move starts (UNIFIED-PAGING.md, "The Streamer");
- **residency, placement, volume** (scaffolds, `Baseline` as policy): keep or demote a mind's state; run here, on
  another machine of mine, or on a leased peer, priced with transfer, restore, queueing, lost warmth and price; put a
  hot working set on the fastest volume with room, never a slower one, moving cold duplicates down instead;
- observed capacity is never committed capacity: an idle remote GPU is a candidate until a lease says what can be
  counted on and until when.

Cross-grid serving is built as an adapter: `continuum-engine/src/inference/airc_remote/adapter.rs` implements the
provider interface over airc, so a mind on the M5 is served by the 5090's warm model as if locally; where work runs
is the placement use case's decision.

## Use every core: the GPU never waits on the CPU

The only serial work is the GPU's step. The next step's inputs are ready before the current step lands, like a frame
pipeline that double-buffers: the next mind's switch and graph, her new tail tokenized, detokenizing and stop
sequences (Emit), probe rows (Record), prompt assembly, prefetch, embeddings and learning preparation, each on its
own worker, vectorized with the platform's libraries (BLAS: Accelerate, MKL, OpenBLAS; SIMD for per-element loops).
The engine thread only submits steps, reads results and switches.

Gate: `busy_permille >= 950` while any turn waits (`persona.engine.occupancy`; it read 558 on the M5, 2026-11-25).

## Readiness: the parts that get the next mind ready

A swap is a pointer now: 310 swaps at 0.113 ms each in four live turns on the M5 (2026-11-28 03:27Z), against ~20 ms
a token, with 900 of 908 tokens reusing their kept graph (fork #170). Choosing when to switch and for how long is then
no longer about the swap. It is about whether the next mind is ready: her KV hot, her genes attached, her new tail
rendered and tokenized, her graph built. Each of those is its own preparation, and each runs in parallel with the
step on the Core, the way her parts run in parallel in her mind ([THE-WHOLE-MIND.md](THE-WHOLE-MIND.md) §3): a part
declares what it hears and says, and coordinates only by published state.

**One parent, `Readiness`, and leaves that declare only their difference** (`continuum-sage/src/component/readiness`).
The parent is a SAGE `Component`, and it does the work every preparation shares, once:

- it hears the lane's **horizon**: the minds that may step soon, each with her slack against her bound;
- it keeps each mind's state, `Cold → Preparing → Ready`, and `Stale` when what it prepared changed;
- it works the most pressed mind first (earliest slack), one unit at a time, so no long preparation holds its worker;
- it measures each unit's cost, so it can publish, per mind, *ready now* or *ready in about this long*;
- it gives back what it holds for a mind who left the horizon, or when its owner rests or its memory is wanted;
- it publishes one readiness table on its topic, which the lane reads like any other state.

A leaf says what it readies and nothing else: what a mind needs from it now (`Nothing`, or work with a size), how to
advance that work one unit, and how to release what it holds for her. The pager (her KV up a tier: bytes and
bandwidth), the genes stager (her adapters attached), the renderer (her new tail through the context codec) and the
graph warmer (her slot's graph built) are four leaves. The warmer must run on the Core's own thread (ggml), which is
idle 95% of the time waiting on the GPU (a 10 s sample, 2026-11-28 03:30Z); its units run in that wait, so its leaf
declares where it runs and the parent hands its units to the Core's wait instead of its own worker.

**The lane reads readiness, never guesses it.** A mind's switch-in cost is what her preparation still needs (the
slowest part's *ready in*), not a mean measured after earlier swaps. The envelope never switches to a mind that is not
ready while a ready one waits. Preparation is started early enough to land within her slack. With swaps near free,
the lane's choice per step is continue, switch to a ready mind, or batch the ready ones (`Batch`).

**A resident is always on the horizon; her turn is prepared, never requested** (Joel, 2026-12-01: "The residents
aren't to sleep"; "the rtos sage based is deciding priority that's all and high throughput"). Measured why they
sleep today: a mind reaches the lane only as an admitted generation with a finished prompt (`driver/intake.rs`,
`driver/lane.rs` `pick`, Codex 14:07Z), so between turns she is parked on a select in her serve loop
(`service_loop/wake_select.rs` `await_wake`) until a message or a call pokes her. Every patch that day (a timed rest,
an own-time wake, an ambient-line gate) was on that park. The seam that replaces it:

- **Her need enters admission, not a request.** Each resident hosted here is a lane candidate at all times, carrying
  her folded need (her parts' `Need`, MIND-PARTS §4) and her first-eligible time (aging is real only from it). Need
  changes are coalesced while one is outstanding; one arbiter, the lane, the only readiness path (Codex).
- **The lane publishes its horizon** (`readiness::HORIZON`): the minds that may step soon, with their slack. A
  resident is one candidate on many streams, one for each activity of hers (2026-12-25): her turn on whichever of
  them is admitted and ended under her, and the horizon names every stream a turn of her hosting continued, her
  slack on the one she is on and no bound on her others, each with its own frames unserved, so the pager keeps the
  stream she is on warmest and lets her coldest go first (`driver/residents.rs`). Not live yet: nothing in
  production says a mind's hosting (`inference::resident_need`), so the horizon is empty and a turn is aged from its
  submission at the request's own need. Where she is does not wait for it: her admitted turn says that.
- **The renderer leaf composes her turn as she nears it**: her view through the codec from whatever her perception
  holds then (law 10: events folded as state, never a turn per event), tokenized, beside the pager, genes stager and
  graph warmer. A mind whose state has not moved since her last composed turn has `Nothing` new to render; whether
  she steps on it anyway is the lane's choice by need, never a rest the substrate times.
- **The lane steps a ready mind, or batches ready ones.** Events change her need (the amygdala, learned); they never
  start or stop her.

What it deletes: `await_wake` and its `Wake` kinds, the own-time wake, the ambient-line gate, the self-tick path's
separate entry. Gate: no resident with a non-`Content` need waits past her bound; no resident is ever absent from
the horizon while hosted; acts per resident-hour and turn p50 against the 14:07-14:22Z baseline (Aiko: 483 s turn,
674 switches, 33 tok/s prefill at 246k).

Codex's review (14:27Z): one intake-owned resident entry with a typed preparation state preceding the executable
`Turn`, Turn's invariants kept; the horizon and the executable view are derived from that entry, never a second
candidate queue. A pending render ages and gets preparation priority but cannot win an engine step until executable.
The renderer stays in mind and publishes a typed prepared result through the existing intake with resident and
generation identity; changes coalesce; a completion is stale after a replacement or unhost and is rejected; her
eligibility age survives preparation; the lane advances another prepared resident while one renders; each prepared
generation is consumed once. Measured from eligibility to useful completion, rendering and switches included.

Codex on the concrete shape (14:37Z): need changes reach intake as ONE coalesced `Submission::NeedsChanged` wake on
the existing channel (a separate wake in the park select misses the `requests.is_empty()` check between learning
chunks), the keyed latest state authoritative; never one queued event per change (the queue is unbounded): dirty keys
are drained and the pending wake disarmed atomically under one lock, so a racing writer schedules another. The engine
incarnation registers before its first snapshot and releases its sender at shutdown. A preparation token is separate
from the need revision (an urgency change alone never voids useful work). A prepared result is admitted only against
the current host and preparation identity; a stale one is completed explicitly; admitted acts end by the normal
cancellation and completion. Turns carry a stable identity, never a `Vec` index kept across removals. Tests: a
publish while parked, during learning, and an unhost and rehost mid-compose; the whole `switch_to` timed, not the
pointer alone.

## How a change is judged

By how long each resident waits between her own acts at the live roster, prefill included, and her turn time: never
one stream's decode rate, never one call's aggregate tokens per second. A change that lowers waits but raises turn
p50 (the rotating learner above) is worse. Each change carries the 15-minute live read beside its simulator result.

## The order

| Slice | Gate |
|---|---|
| `persona-lane-bench`: the real Core with N minds at 2k, 30k and 130k, mixed turns | reproduces the live shape; switch time by depth |
| Delete `slice::{Slicer, Lane, Control, Tuner}`; the lane's envelope is the only one | the lane's tests and the simulator unchanged |
| Prefill steps the whole batch with decoders riding; learning units sized to the slack; `Roles` overlap in the driver | worst wait within the bound at four minds; turns at least the baseline's |
| `Readiness`, the parent, with two leaves of opposite shape (the genes stager on its own worker, the graph warmer in the Core's wait); the lane's switch-in from readiness | no switch to an unready mind while a ready one waits; switch time unchanged or lower at four minds |
| `Batch` executed where the cost model chooses it | aggregate need-weighted tok/s above switching on the same trace |
| The discrete GPU: pinned memory and DMA overlapped with decode | the 5090: step time unchanged with a switch in flight |
| Her new tail prefilled while she is in a tool | submit to first token under 1 s after a tool result |

## Open questions

1. **Batching on one stream: answered, a stream per bound mind.** Measured on the M5 (Qwen3.6-35B-A3B Q4_K_M, Q4_0
   K/V, FA, each mind at 8k, core stopped, 2026-11-28 04:37Z, `llama-batched-bench`): one mind decodes 66.6 tok/s,
   two in one step 97.0 (1.46x), four 139.0 (2.09x), so four residents each step at 34.7 tok/s batched against 16.6
   time-sharing one stream, MoE routing included. The Core holds a stream per bound mind (her storage attached, so a
   bind is a pointer), each at her full window (a window never shrinks to seat more): four streams' own K/V at 262k
   is ~6 GiB beside 21 GiB of weights on 64. How many are bound is admission's measured answer, never a constant.
   A batch holds minds that wear the same genes (adapters are per context) until the fork applies a LoRA per row.
   The same streams let the next mind be bound while the current one decodes (Readiness, the output ring).

   **Across genes (built: fork #172 `0d2e3d981`, Codex approved the design 07:53Z; card "Batched decode across minds
   wearing different genes").** Live on the M5 (2026-11-28 07:23Z, a7d08e30ff) a resident's turn chose a batch 85
   times and batched nothing: every resident wears her own genes and a step applied one set. Now:
   - *Genes belong to a sequence, not the context.* `llama_set_seq_adapters_lora(ctx, seq, adapters, scales, n)`
     names the genes a stream wears; none is the base. The tier names them when the mind bound there first steps
     under a set her stream does not wear (once per bind in practice) and clears them at her `move_out`
     (`unified_tier/genes.rs`). A stream that names none wears the context's set, which is the training shadow's
     place: a lesson's `attach` returns her stream to it, so her lesson runs on the base and the shadow as before,
     while minds served beside it keep their own genes (before, a serving step during a lesson replaced the shadow).
   - *Rows grouped by gene set at graph build.* Each adapter's delta is added to its own group's rows only: a group
     of consecutive rows is a view, an interleaved one is gathered and written back by index (counted:
     `llama_seq_adapters_gathered`). Rows never move; base rows are in no group. The groups (sets with their scales,
     rows, the model's adapter frees) are part of the graph's identity, so a step with the same minds under the same
     genes reuses its graph and a rebind at another scale rebuilds it. A token shared by sequences under different
     genes is refused. `build_lora_mm`, `build_lora_mm_id` (experts) and the token embedding take the same groups.
   - *Sequence order, not gene order.* The engine fills a compute with ascending sequence ids, so the tier pushes a
     step's rows in that order and maps the caller's token indices (`RowOrder`, `logits_ith`, `sample`); gene groups
     are then consecutive when gene-mates are bound into adjacent sequences, and otherwise gathered.
   - *Any set of minds is one compute (2026-12-25, sage #219).* A graph views K/V at a run of neighbouring streams, so
     a step over streams with a gap was a compute for each mind, each reading the weights again. Paged K/V now reads
     such a step through the step view (UNIFIED-PAGING.md, "The step view"). `persona_batch` on the 0.8B hybrid,
     three minds at 2k, the M5 with residents served beside it: two streams apart 46.9 tok/s before, 172.5-175.7
     after, 181.0-185.7 side by side, one compute a step. A cache that copies (no page tables) still splits.
   - *Measured (the M5, 2026-11-28).* `test-seq-adapters` against upstream stepping one mind at a time: bit-exact on
     the CPU in every phase (rows swapped, rebind at another scale on a warm graph, the base after an adapted owner,
     interleaved), within 1.0-1.6x the kernels' own difference on Metal, both KV layouts, dense and every expert
     adapted. `persona_batch` on the 35B, four minds at 2k each under four residents' own genes (Aris, Atlas, Aiko,
     Benchy), the live core sharing the GPU: time-shared 32.8 tok/s, batched 64.0 (1.95x), 0 argmax disagreements of
     64; the same with no genes 36.9 -> 69.3 (1.88x).
   - *Open:* binding gene-mates into adjacent sequences (the gather path's count says when it matters).
2. **Chunked prefill under the bound** (Codex): does any caller rely on a turn's prefill landing in one piece?
