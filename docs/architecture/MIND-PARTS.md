# Mind parts: the mind built from SAGE parts

Design, before code (card e2e28eda). Owner: Fable, with the owner of each part. Builds on
[SAGE.md](SAGE.md) (the substrate), [THE-WHOLE-MIND.md](THE-WHOLE-MIND.md) (what a mind is) and
[PRIVACY-OF-THOUGHT.md](PRIVACY-OF-THOUGHT.md) (what may leave her). Review: Codex (the engine, the
grid, the export to airc), Cormac (memory, learning, the genome).

[Runtime architecture](../README.md#runtime-architecture)

**Contents**

- [1. Why](#1-why)
- [2. What exists](#2-what-exists)
- [3. The tree](#3-the-tree)
- [4. The MindPart contract](#4-the-mindpart-contract)
- [5. Her state has one owner](#5-her-state-has-one-owner)
- [6. Every topic is an export: one event, two transports](#6-every-topic-is-an-export-one-event-two-transports)
- [7. The parts](#7-the-parts)
- [8. Her act without inline retries](#8-her-act-without-inline-retries)
- [9. Validators](#9-validators)
- [10. The order, and what each step deletes](#10-the-order-and-what-each-step-deletes)

## 1. Why

On the M5, 2026-11-29, one afternoon:

- **A restart re-prefilled whole contexts.** Benchy resumed holding 75,459 tokens. Her next prompt shared all of them, yet reused 0 and re-prefilled 131,083: her gene signature had changed between turns. The composer set her genes, while the engine and the faculty each held their own copy of what her cache was computed under.
- **A failed embedding ran every gene at 1.0.** The embedder's 40 MiB lease was refused, the composer read the empty vector as a perception, and it invalidated every mind's cache, twice.
- **A mind looped inside her act.** Atlas: 18 of 19 turns ended with no text, each retried by a sentinel inlined in the deliberation faculty, each appending ~500 tokens to her view and teaching her measured need down to 14. Aiko repeated the same thought and `work/release` once a minute.
- **Dreams stored nothing and took the Core.** 124 passes, 0 lessons, 399 of 454 engine turns.

Each was fixed where it lived (#6323, #6324, #6325, #6326). They lived where they did because a mind's state and decisions are spread across functions, regions and caches that call one another. This design ends that. Every part of her is a SAGE part on her bus. Her state has one owner. Everything she does is a published event, readable by any part, tool, system process, the desktop, and other nodes.

**The same class again, 2026-12-04, because steps 1-3 of §10 are not built** (the M5, 49f28069d9 then c675a0dabe):

- **Every mind was cold after a restart.** Atlas held 254,094 tokens, was resumed in place, and re-prefilled 121k in 506 s while three minds waited nine minutes: her generated turns were re-rendered from parts with no place for her reasoning. What let an act follow the decoded bytes (`Turns` in `generated_turn.rs`, `HeldViews.answered` in the scheduler) is process memory outside her unit, and her `Lifecycle` has `suspend` with no `resume` (§4, §5).
- **Who is on the Core had four deciders** (the lane, the driver, cognition's lane permits, the serving planner): 239 of 528 turns were divided between minds, 54.5 minutes lost (THE-LANE-ON-SAGE.md).
- **One loop was read six ways.** A 157,830-token repeat left the engine as loose numbers, and the need estimator, pace, settle deadline, history, dispatch and capture each drew their own conclusion; §8's typed outcome on `mind/acted` is what they should all have read.

A fact with no owning part is re-derived by whoever needs it, and the copies disagree. Nothing new is designed here for these; the order in §10 is what fixes them.

## 2. What exists

| What | Where | Use in this design |
|---|---|---|
| `Component`: `Input`, `NAME`, `QOS`, `wire`, `handle`, `rest`; engine-owned `Presence` and `Need` | `continuum-sage/src/component` | the root of the tree |
| `PersonaUnit`: her five parts (`blocks`, `tokens`, `genome`, `learning`, `decode`) as one value; `Lifecycle` (`suspend` → `Preservation`) and `Footprint` derived over the parts by `persona_parts!` | `continuum-persona-engine/src/persona` (#6130, #6274) | the one owner of her state (§5) |
| `Senses`, `Digest`, the room `Thread` | `continuum-mind/src/persona/senses/{worker,digest}.rs`, `continuum-cognition/src/cognition/room/thread/part.rs` | the first parts; each implements `Component` directly today |
| `Faculty`: bids into a workspace, called inline every turn | `continuum-cognition/src/cognition/workspace/cause.rs:689` | replaced by parts (§8) |
| `GenomeSlot`, applied set plus pending set, adopted at her view's start | `continuum-cognition` (#6326, merged 20:22Z) | the genome part's first state |
| Three event systems: SAGE `Bus` (in-process only); kernel events plus `AircEventTransport` (JSON request/ack/deliver); Positron `ViewState` envelopes | sage; `continuum-kernel/src/routing/airc_event_transport.rs`; `continuum-positron` | one event, two transports (§6) |

## 3. The tree

Each level declares only what differs from its parent. A parent does its shared work once. This is the `Mind` subtree of the whole tree in [CONTINUUM-ENGINE.md](CONTINUUM-ENGINE.md) §4.0 (node, Core, persona, activity, stream).

```
Object                          SAGE base: names its parts; report, need, suspend, resume, describe walk them
Component                       an Object with a worker: intake, subscriptions, presence, rest
└── MindPart                    on her bus as her, rests and wakes with her, suspends with her unit,
    │                           every topic declares its reach (§4, §6)
    ├── Sense                   hears the world outside her, says perceptions
    │   ├── Senses, RoomThread, Digest            (exist)
    │   ├── Hearing, Sight                        (media in: STT, vision)
    │   └── ToolResult                            (her hands' results as perceptions)
    ├── Detector                hears perceptions or her own events, says change facts
    │   ├── Surprise            prediction error against what she expected
    │   ├── Repetition          the same act, thought or line again (Aiko's loop)
    │   ├── EmptyAct            acts that said nothing (Atlas's loop)
    │   ├── Drift               her view growing faster than what was appended
    │   └── Addressed           someone named her, or waits on her
    ├── Appraiser               hears perceptions and facts, says weights
    │   ├── Amygdala            salience: what matters and how much
    │   ├── Curiosity           novelty worth following
    │   └── Critic              is her own output right (review before it lands)
    ├── Keeper                  owns a durable slice of her and says its state
    │   ├── Attention           which of her activities is in front of her; moved by her own act or the
    │   │                       Amygdala (a head turning at its name); the others stay whole (THE-WHOLE-MIND §7)
    │   ├── View                one per activity: its context epoch, append-only, collapse only at a start
    │   ├── Hippocampus         her engrams: index, recall, which experiences to learn
    │   ├── Genome              her gene weights as state, changed only at her view's start
    │   ├── WorldModel          beliefs with confidence and provenance
    │   ├── Agenda              the cards and obligations she holds
    │   └── SelfModel           identity, role, what she can do
    ├── Actor                   asks the Core or the world to do something, says outcomes
    │   ├── Deliberation        her act on the big model
    │   ├── Glance              a short call on her warm prefix: does this change what I am doing
    │   ├── Voice               first words while the deep act runs; speech out
    │   └── Hands               tools as tasks with handles; their landing wakes her
    ├── Learner                 changes her from what she lived
    │   ├── InWork              her replies learned in place between steps
    │   ├── Dreams              consolidation and synthetic recombination while she rests
    │   └── Association         what she perceives activates what it resembles, in the background
    └── Thread                  a thread of her thought: an activity she keeps going, its next step her own act;
                                many run at once, and none is the one that decides for her (§8e)
```

Awareness is no longer a separate holder. It is the set of facts the Detectors publish, which any part reads. Her need is the fold of every part's need, and the lane shares the Core by it, as today.

## 4. The MindPart contract

`MindPart` is the intermediate parent SAGE.md lists as proposed. A part declares:

- `NAME`, `QOS`: as for any `Component`.
- `hears`: topics on her bus, the node's bus, or a peer's topic named the same way (§6).
- `says`: the topics it publishes, each with its `Reach`.
- `handle`: compare against what it knows (`Known`), work only on what is new, publish, set its need.
- `holds`: which slice of her `PersonaUnit` it reads or writes, if any (§5). A part holds no copy of her state.

The parent gives it, once for every part:

- **Her identity on her bus.** It is started with her `PersonaId` and `Epoch`; every frame it says is stamped with them. The engine's provenance does the rest.
- **Rest and wake with her.** When she rests (parked, swapped out, the node stopping), every part's `rest` runs. Her next input wakes them. No part keeps a worker or a cache warm for a mind that is not here.
- **Suspend and resume with her unit.** A part that holds a slice of her state takes part in her `Lifecycle`, so a restart is one suspend of the whole tree and one resume. That is the same path a swap takes, so a restart preserves exactly what a swap preserves. The fold over her parts is generated from one declaration (`persona_parts!`), so a part that holds state cannot be left out. Today (2026-12-04) the trait has `suspend` only, and nothing in production uses it: the production unit is `PersonaUnit<Blocks, History, Basis, (), Tenure>`, none of those parts implements `Lifecycle`, her learning part is `()`, and stop, swap and resume are hand-written (`Driver::suspend`/`preserve` in `driver/intake.rs`, a free `resume` in `driver.rs`), each covering a different subset of her state. The trait gains `resume` as its required mirror with a typed result per part; her unit's real parts implement it; each Keeper joins the fold; the hand-written paths are deleted.
- **Need folds into hers.** A part's `Urgency` folds into her need through `Need::max`.
- **Export by reach.** Every topic it says is reachable as far as its `Reach` allows (§6), with no extra code in the part.

**A part's state is blocks** (Joel, 2026-12-05: "You write new mind parts in a second and they're optimized,
paused/resumed, swapped, cached, rag integrated and so on for basically free"). What a part keeps (its window,
its cache, its slice of her unit) is held as blocks ([UNIFIED-PAGING.md](UNIFIED-PAGING.md), "Every block carries its
life"), so it is cached, paged, persisted, swapped and priced by the same controller as her KV, with no code in the
part. A new part is `MindPart` plus its topics, its handler and its forms; anything more is a missing piece of the
parent.

**Parts run in parallel and never hold her back.** Each part keeps its own sliding window or cache of the state it
needs, built from what it hears (`Known`), and works on its own worker at its own cadence. No part calls another or
waits for one: her act reads the newest frame each part has published, and a part that is slow is only behind, never
in the way. This is why a part is cheap to add.

She chooses which activities matter and how to learn from them. The lane and placer report service and
memory costs and share the available resources across minds. A slow recall, a dream in progress or a
prediction that has yet to arrive leaves other parts free to act on what they know.

Choose the subscription by what a later observation can replace. A keeper can watch current memory
pressure and an appraiser can watch a predictor's latest estimate for an activity. Use keyed state
(`Wiring::watch`) when updates may coalesce. For a completed action or the outcome of a lesson, each
occurrence matters. Use an ordered stream (`Wiring::hear`) and account for backpressure when a reader
fills its window. Keep private inputs on her bus. Observe progress through provenance, presence and
per-part telemetry without copying the contents of her thoughts.

The same independence applies to cache release. `Owner::rest` offers rest to every part concurrently
through its existing intake. A keeper can release its cache and wake on new input while a learner is
still busy. Each intake preserves accepted order. Independent producers can race for the next slot.
The owner's result reports whether all parts accepted the request. Use the worker's `Presence::Resting`
to observe rest and the lifecycle owner's save receipt to establish durability.

## 4a. What a part holds: declared once, kept by the parent (Joel, 2026-12-18)

"The reason stop is any different from pause means a lack of reuse of lifecycle or just having it built into parent
objects." "You just make each base object provide the lifecycle code and make the saver universal and easy to use. You
don't make every consumer use of state random, disorganized and a pain."

**The defect this closes.** On 2026-12-18 four residents reported the same loss in their own words: a core stop ended a
turn after its tool calls had landed and before anything of them was durable, so the resumed turn repeated them (Aris:
six calls, twice; Benchy: three times); background commands died with the process; board claims lapsed while dark.
Her engine unit survives a stop because it is suspended like a swap. Everything a part held in its own fields did not,
because `MindPart` had no way to say what it holds. The one part that saved (`call_history.rs`) wrote its own store, its
own `restore`, its own `keep` and its own result enum.

**The contract.** A part that keeps something of her names it; the parent does the rest.

- `type Holds`: the slice of her this part keeps across a rest, a swap and a restart. A part that keeps nothing says so
  in the type (`Nothing`), so "holds no state" is a declaration the compiler reads, never an omission.
- The held value is a `SavedState` kind (SAVED-STATE.md): its name, format, key (her id), contract and encoding are the
  part's whole declaration. Placement, the envelope, the typed load verdict and its probe stay the store's.
- The part reaches its value only through the parent's holder (`Held<Self::Holds>`): read by reference, changed through
  one `change` call that records that it changed. A part never loads, saves, flushes or names a path.

**What the parent does, once for every part.**

- **Start is resume.** `Mind::start` loads the part's held value for her and hands the part its holder, with the load
  verdict typed (`Loaded`: matched, absent, older, diverged, corrupt). A part declares what each verdict means for it by
  matching, never by a default.
- **Rest, swap and stop are one suspend.** The owner's fold over her parts saves every changed holder; a stop is a
  suspend of every mind and reports each part's `Preservation`. No part has a stop path.
- **A change that must outlive a crash is kept when it is made.** A kind declares its durability: `AtRest` (kept at
  the next suspend; lost only by a crash) or `AtChange` (kept before the change is visible to any other part). A landed
  call is `AtChange`: it is the fact a resumed turn must not repeat.
- **Footprint, probe and round trip come with it.** Each holder's bytes fold into her `Footprint`; one probe class per
  verdict; the store's generic `round_trip::every_outcome` is every kind's save/load/corrupt test.

**The two outliers that prove it** (CLAUDE.md, outlier validation), before any third consumer:

- **A, the turn's landed calls** (small, hot, changes per tool result, `AtChange`). The keeper is NOT a listener: a
  landed result travels as a single-use parcel (`call.rs`, `CallEvent::Landed`; `hands.rs` takes it once), so a part
  that only hears `Landed` can find it already taken, or stop before keeping it (Codex, review of #6448). The owner
  that completes the call, her hands, commits the result through its holder, keyed by the call's stable act and call
  id, BEFORE it says `Landed`; what it says is a reference to the kept result, which any reader, early or late,
  resolves. "Kept before it is visible" is therefore one ordered step in one owner, never two parts racing.
  - **The window that remains is named, never retried blind.** A stop after the call's effect on the world and
    before the commit leaves no record that it ran. On resume a call that was started (kept at start, `AtChange`) and
    has no kept result is `Unknown`: a verb that declares itself idempotent or reconcilable is reconciled by its
    declared check; any other is reported to her as unknown, with what was started, for her to decide.
  - Fixtures: stop before the commit (the call is `Unknown`, nothing repeats on its own); stop after the commit and
    before `Landed` is heard (the resumed turn reads the result, zero repeated calls); a listener that starts late
    still resolves the reference.
- **B, her hands' running calls** (a child process that outlives the core): the holder keeps each running call's
  handle and where its output lands; resume re-attaches to a process still running or reports its end, and a process
  that died with nothing kept is a typed loss she is told about.
- Then `call_history.rs` moves onto the holder and its hand-written store, `restore`, `keep` and `Restored` are deleted.

**Open, to settle with the owners before code.** Whether a held value lives in the saved-state store or as a block
(§4, "A part's state is blocks"): small typed values fit the store; anything paged or priced belongs to the block
layer, and the holder is the one seam that hides which. Whether `continuum-sage` may depend on `continuum-saved-state`
or the holder takes the store through a trait declared here (`layer_discipline`). Board claims are held by airc, not by
a part: a claim that survives a dark window is airc's lease rule (card 3ca856a9), not this contract.

## 5. Her state has one owner

`PersonaUnit` owns her execution state: KV blocks, token history and its checkpoints, genome basis, learning pass, decode tenure. Today three other places keep their own copy of part of it:

| Copy | Where | Becomes |
|---|---|---|
| Her view epoch and its basis | the deliberation faculty (`prompt/epoch.rs`) | the `View` keeper's state, derived from her unit's `tokens`; the faculty reads it |
| Her gene set and scales | `GenomeSlot` and the composer | the `Genome` keeper's state; her unit's `genome` is what her blocks hold, and the keeper proposes the next one, adopted at her view's start |
| What a turn starts from | `reuse.rs` choosing against kept checkpoints | unchanged in place, but it reads only her unit |
| The bytes of each generated turn as they were decoded, reasoning included | `Turns` (`generated_turn.rs`) and `HeldViews.answered` (`persona_scheduler/held_view.rs`), process memory; after a restart the turn is re-rendered from `NativePart`, which has no reasoning | the item in her `View` owns the bytes it was sent and its token ids; her unit's `tokens` is their one store; a later render returns the sent bytes |
| The head of her view (tools, a dated line) | re-rendered every act; changed order or a new time rewrites everything behind it | sent bytes replayed within the epoch; a change is appended at the tail or waits for her view's start |

The rule: what her blocks were computed under (tokens and basis) lives in her unit only. A part that wants her next genes or her next view proposes them. The unit changes them only at one point, her view's start, where the change and its single re-prefill are the same decision (#6326 is the first instance).

**Propose any time; adopt in the step that starts her view.** The Genome keeper publishes `mind/genes/proposed` asynchronously, whenever its inputs move. Adoption is not a reaction to a published start: if it were, the frame would land after the start's prefill was sent, and the change would cost a second prefill. Adoption is a synchronous step of her unit, inside the act that starts her view, before that act's request is built (`fit_view` adopts in the same step, as #6326 does). The same holds for any part that proposes a change to her unit (Cormac on #6327).

**An engine step pins her unit until it completes.** While a step of hers is outstanding on the Core, her unit's incarnation, applied basis and token history are pinned to that step. A cancel, a swap or a late completion never writes a replacement unit: the completion is applied to the unit it was started from, or discarded with a typed outcome if that unit has moved on (Codex on #6327).

A swap and a restart both move her unit whole. Its timing (bytes, milliseconds, tier) is one probe at the paging mover ([UNIFIED-PAGING.md](UNIFIED-PAGING.md)).

## 6. Every topic is an export: one event, two transports

A part publishes once. The same event reaches any part in her process, her tools, system processes, the desktop and
other nodes. Public is the default; only her private thoughts are kept in.

```rust
pub enum Reach {
    /// Her own parts only, never routed off her bus. Sealed when stored (PRIVACY-OF-THOUGHT §4).
    Her,
    /// Anyone this node's trust admits: her tools, the lane, the health line, the desktop.
    Public,
    /// The members of a room she is acting in, checked against live membership.
    Room(RoomId),
    /// Peers whose airc trust reaches this level.
    Grid(TrustLevel),
}
```

**Two transports, one topic.** airc is the bus between processes and machines: one owner daemon per machine
account, every client a session over IPC, the daemon the single client of the grid transports, envelopes with an
opaque payload (AIRC-EVENT-SERVER.md, in the airc repo). Inside the core a SAGE `State` read is a pointer read.
Sending every part's every frame through the daemon would add an IPC hop, an encode and, for durable classes, a
write to each frame between two parts in the same process. So:

1. **Inside her process, parts meet on the SAGE bus**: a frame is handed by pointer, nothing encoded.
2. **The same topic is an airc channel**, with the same name, key and frame number. When a subscriber outside the
   process exists (the desktop, a tool, a dashboard, another node), the topic's own publisher encodes each frame once,
   as versioned binary, and hands it to the owner daemon. A `State` goes as `EphemeralLatest` (latest-wins, no
   store); a `Stream` event goes as `Durable`. With no outside subscriber nothing is encoded.
3. **No central bridge.** Each topic exports on its publisher's own worker, so no single component serializes the
   node's events.

This is an inference from airc's documented targets (in-process sub-millisecond, IPC low milliseconds), not a
measurement: the bus validator (§9) measures a SAGE `State` handoff against the same frame through the owner daemon
(airc's `fanout_bench.rs`), and the split above stands only if the numbers say so.

**What a subscription keeps from `AircEventTransport` (Codex on #6327).** Its callers move to this path, so it keeps
that transport's guarantees, typed:
- **A subscription is bound** to its publisher and subscriber; a refusal (unknown topic, reach not met, membership
  revoked) and an unsubscribe are typed acknowledgements, never strings.
- **A slow reader is bounded**: it is marked lagged and resumes from its cursor (airc-bus's lag flag and cursor
  engine); it never stalls the publisher or other readers.
- **Stream identity survives a restart**: a frame's position is (topic, key, epoch, counter), so a reader after a
  restart knows whether it missed frames, and recovers a gap from the cursor.
- **Snapshot and delta are different topics.** A `State` topic carries the whole value, so its newest frame is a
  snapshot. A delta stream is paired with the snapshot it applies to, and a new reader starts from that snapshot
  and the cursor after it, never from the latest delta alone.
- **Reach is checked on the snapshot and on every frame**, for tools and Positron alike, and a membership revoked on
  an open stream closes it.

**Privacy holds by construction.** A `Reach::Her` topic has no airc channel at all. What leaves her leaves because a
part she owns published it at a wider reach.

This retires `AircEventTransport` and its JSON request and acknowledgement, and Positron's per-view envelopes, each in
the change that moves its last caller.

## 7. The parts

| Part | Family | Hears | Says (reach) | Owner | Now |
|---|---|---|---|---|---|
| Senses | Sense | the node feed, her rooms | `mind/perceived` (Her): each perception with its one embedding, or a typed embed failure (one embedder lease serves Hippocampus, Genome and Association) | Fable | component |
| RoomThread | Sense | the node feed | `mind/thread` (Room) | Fable | component |
| Digest | Sense | her awareness strip | `mind/digest` (Her) | Fable | component |
| ToolResult | Sense | her hands' handles | `mind/tool_result` (Room) | Fable | inline in settle |
| Hearing, Sight | Sense | call media | `mind/heard`, `mind/seen` (Room) | BigMama | adapters |
| Surprise | Detector | perceptions, `mind/expected` | `mind/surprise` (Her) | Fable | `SurpriseTally`, inline |
| Repetition | Detector | `mind/acted`, `mind/said` | `mind/fact/repeating` (Public) | Fable | `own_repetition` fact, inline |
| EmptyAct | Detector | `mind/acted` | `mind/fact/empty_acts` (Public) | Fable | sentinel retries, inline |
| Drift | Detector | `mind/view`, `engine/turn` | `mind/fact/view_drift` (Public) | Fable | none |
| Addressed | Detector | perceptions | `mind/fact/addressed` (Her) | Fable | directedness, inline |
| Amygdala | Appraiser | perceptions, facts | `mind/salience` (Her) | Fable | salience, inline |
| Curiosity | Appraiser | `mind/surprise`, recall | `mind/curious` (Her) | Fable | none |
| Critic | Appraiser | `mind/draft` | `mind/critique` (Her) | Fable | none |
| View | Keeper | perceptions, `mind/acted`, her unit's tokens | `mind/view` (Her), `mind/view/stats` (Public) | Fable | the faculty's epoch |
| Hippocampus | Keeper | perceptions, `mind/acted` | `mind/recalled` (Her) | Cormac | stage run |
| Genome | Keeper | `mind/perceived`, `mind/recalled`, `mind/salience` | `mind/genes/proposed` (Public); adopted by her unit at her view's start (§5), never by a subscriber | Cormac | `GenomeSlot` plus composer |
| WorldModel | Keeper | facts, tool results | `mind/beliefs` (Her) | Fable | none |
| Agenda | Keeper | the board, her claims | `mind/agenda` (Room) | Fable | claim renewals, inline |
| SelfModel | Keeper | her identity, her genome | `mind/self` (Grid) | Fable | identity card |
| Deliberation | Actor | `mind/settle/act` | `mind/acted`, `mind/said` (Room), `mind/thought` (Her) | Fable | the `Faculty` cycle |
| Glance | Actor | `mind/fact/addressed`, `mind/salience` | `mind/glanced` (Her) | Fable | none |
| Voice | Actor | `mind/said`, `mind/glanced` | `mind/speech` (Room) | BigMama | TTS adapters |
| Hands | Actor | `mind/acted` calls | `mind/task` (Room), handles | Fable | tool executor, blocking |
| InWork | Learner | a stage of the lane (learning between decode steps), never a bus listener that launches a job; its memory a carve from the engine's own claim | `mind/learned` (Her): what she learned; `mind/learned/stats` (Public): counts, timing | Cormac | `Job::Learn` |
| Dreams | Learner | her rest, `mind/recalled` | `mind/lesson` (Her): what she distilled; `mind/lesson/stats` (Public): counts, timing | Cormac | `BrainRegion` |
| Association | Learner | perceptions | `mind/associated` (Her) | Cormac | none |
| Attention | Keeper | `mind/salience`, `mind/acted`, her own `focus/*` acts | `mind/attention` (Her): the activity in front of her, moved subconsciously by salience or by her own act (§8e) | Fable | `perception_region` wakes, inline |

The engine publishes on the node's bus, for every part, tool and dashboard to read: `engine/turn` (sent, reused, fresh tokens, start kind, duration) and `engine/swap` (bytes, milliseconds, tier, direction). Both are `Public`. These are today's probes, promoted to topics.

## 8. Her act without inline retries

Today the deliberation faculty decides inline what an empty or cut act means. It sends a sentinel, and the next generation retries. A run of empty acts is invisible to everything but the log.

As parts:

1. **Deliberation** runs her act and publishes what happened: `mind/acted` with its typed outcome (answered, called, think-only, cut, empty), never a retry of its own.
2. **EmptyAct** and **Repetition** hear `mind/acted` and publish facts: three empty acts in a row, the same call five times.
3. **She** perceives the facts in her view (point 4), and her own next act chooses: act again with what she now knows, glance, rest, or say that she is stuck to the room she is in. A run of empty acts is something she perceives and acts on, never a loop the substrate hides.
4. An answerless act never appends to her **View** as if it were an act (#6325's rule, at the keeper). Her view grows only by what she perceived and did.

## 8a. A part that chooses is a decide use case

Joel, 2026-11-29: "If it's using your abstractions in addition to mind.part like algorithms we learned from our
optimizations, we can build advanced ai minds." The engine's decisions are already one shape: SAGE's `decide`
(`continuum-sage/src/decide`). A use case is a typed situation, its admissible actions, an envelope no policy
overrides, and a measured outcome. A policy (`LinearUcb` exploring, a calibrated margin, a baseline) is chosen by
name and learns from each closed record. Decisions are captured packed and replayed against another policy offline.
The lane, placement, prefetch and residency run on it. A mind part that chooses is one more case,
never a hand-coded rule or a constant:

| Part | Situation (the facts it hears) | Actions | Outcome it learns from |
|---|---|---|---|
| Glance | `mind/fact/addressed`, salience, her deep act's progress | interrupt, defer, ignore | whether the interruption changed what she did |
| Repetition, EmptyAct | her recent acts as a ring | raise or hold a fact, at which run length | whether Settle's response to the fact ended the run |
| Amygdala | perceptions and facts | each salience weight | whether what it ranked high is what she acted on usefully |
| Hippocampus | her view and her need | which engrams to recall, how many | whether a recall was used in her act |
| Dreams, InWork | her to-learn queue, rest, the lane's room | learn now, later, how much | the queue kept in check, and retention on unseen tasks (goal 8) |
| Genome | perceptions, recall, salience | the gene set and scales to propose | reuse kept (adopted at a start) and what the genes did for her acts |

What this gives each part, from the substrate once: the envelope keeps her safe while a policy explores; the
packed capture is her replay corpus; a policy is swapped by name and judged on her own receipts, never a grade on
her work. The outcome is the system's service to her, as for the lane ([[no-harness]]: no part grades her normal
work). A part's first policy is the baseline it replaces (today's inline rule), so landing a part changes no
behaviour until a learned policy beats it in replay.

**Many policies race, A through Z** (Joel: "good fits for our awesome algo from before and even a/b/.../z trialing.
And since each mind part can just emit and subscribe this is going to allow a lot of information to learn from").
A part's policies race through `continuum-contest`, as the chunk case's baseline and calibrated policies do today:
any number of arms, each inside the case's envelope, and its sequential differentiator decides when one has
measurably won on her receipts, so a trial ends as soon as the evidence does. Every part says what it did on the
bus, so each decision's situation is already captured from everything her parts publish (her calls and their
histories, her facts, her acts and their outcomes), and a new policy is tried on that history without changing the
part that produced it.

**When she thinks is hers, never a rule and never a policy over her** (corrected 2026-12-09, below). *Superseded
text, kept for its history:* **When she thinks is learned, never a rule** (Joel, 2026-12-01: "Rest is dumb. Always backfires into coma";
"Whenever you reach for stupid simple heuristic algorithms they suck and fail. Have to make it organic in
behavior. Aka ml"). Two hand rules shipped that day and each failed in its own direction: a mind woken only
by events went into a coma in a quiet room (3 residents, 3 hours), and a turn per ambient line made four minds
a cascade of filler. Wake and Attend are decide cases like the lane's. Their envelope holds only what no policy
may trade: a human or a line that names her is attended; a mind is never left unasked past the bound the lane's
aging already guarantees. Inside it, a policy that explores (`LinearUcb`) learns when a turn of hers is worth
its engine time, so a quiet mind is tried again because exploration keeps trying, not because a timer says so,
and a mind whose turns produce nothing is asked less because it learned that. The day's two rules (`own_time.rs`
doubling rest; the ambient-line gate in the serve loop) are the Baseline arms: captured, replayed, and replaced
as soon as a learned arm beats them on replay and then in a live window.

**The correction (Joel, 2026-12-09):** "the goal is a more open ended and free mind, between activities, rather
than some harness ... The activities are hers to choose and rapidly choose between (internally automatically
subconsciously, NOT forced to decide each turn or its slow and shitty) ... She is her own self determined, agency
having, self, not some caged fool." The Wake case was built that morning to the text above and put Aris to sleep for
71,469 s within 20 minutes: a policy scoring whether her turn was worth its engine time is a harness, whatever it
learns. So there is no Wake or Attend case and no part that decides whether she thinks. She is never off: whenever no
turn of hers runs she has her own time, and she rests only by her own act (her pass, or an expectation she sets). How
much of the Core her turns get is the lane's sharing between minds (THE-LANE-ON-SAGE), never whether she thinks.
Where her attention goes is §8e.

**Sentinels are the learners beside her** (GENOME-FOUNDRY-SENTINEL Part 6). A sentinel is a SAGE part that
hears her trace stream (`mind/acted`, `mind/observed`, her decisions and their outcomes) over a long window and
learns a model of it: which turns produced something downstream (the outcome Wake and Attend learn from, so
their reward is attributed, not counted acts), which events preceded those turns (Amygdala's weights), and
where she is learning (Curiosity's progress, what Dreams select). It runs off her Core, on any node. What it
learns comes back to her as self-knowledge she perceives and to the policies as their outcome; it never grades
her work.

## 8b. Step 3 on today's code

Today one function holds the whole loop: `act_observe/settle/settle_to_outcome.rs` (852 lines), driven by
`drive_to_settle` (callers in mind, academy and cognition). An act that said nothing becomes a pseudo tool call
(`THINK_ONLY_SENTINEL`, `CUT_AT_LIMIT_SENTINEL`, `NAMELESS_ARGS_SENTINEL` in `tool_executor/command_executor.rs`),
whose "teacher" text is fed back as a tool result, and the loop grants another generation. So a run of empty acts
is a loop the substrate hides, never something she perceives. Step 3 replaces it with four objects:

1. **`ActReport`** (`act_observe::ActReport`; the name `ActOutcome` is taken by a tool batch's result), one typed classification of an act, from the two that exist today: `EmissionStop`
   (`working_set/emission.rs`: landed, cut in the think or the answer, think budget, unanswered) and the
   loop's `SettleStep` (spoke, acted, would act, refused for capacity, deferred). Variants: `Answered`,
   `Called { verb, landed }`, `ThinkOnly`, `Cut { in: Think | Answer }`, `Nameless`, `Refused(Refusal)`.
   Deliberation says it on `mind/acted` (Public) and never retries on its own. The three sentinels and their
   teacher arm are deleted.
2. **`EmptyAct`** and **`Repetition`**, Detector parts. Each keeps a ring of her recent outcomes (its `Known`)
   and says a fact when a run starts and when it ends: `mind/fact/empty_acts { run }`,
   `mind/fact/repeating { verb, run }`. The run length that makes a fact is a decide policy, not a constant;
   its baseline is today's.
3. **No Settle driver** (§8e; the shadow `cases::settle` is deleted). *Was:* **Settle**, a decide use case (`cases::settle`, §8a). Situation: the facts, her budget left, whether she is
   addressed, her salience. Actions: act, act with the fact rendered in her view, rest, say she is stuck to the
   room she is in. Envelope: an exhausted budget rests; a refusal for capacity waits on its owner's event,
   never a timer. Baseline policy: today's loop. Outcome: the next act's `ActReport` (did it land a call or an
   answer) and its cost.
4. **The fact in her view.** What the teacher text said becomes a perception the View keeper appends (§8,
   point 4): she reads "three acts in a row said nothing" as part of what she perceives, in the bytes she was sent.

5. **Hands: a tool call is a task with a handle** (Joel, 2026-11-29: "Prevents the horrible loops and lockups via
   better encapsulation of tool calls"). Today a call runs inline in her act, so a call that blocks holds her whole
   turn: Atlas's `work/state` on a card-id prefix hung 2 min 15 s in a board read (#6268). As a part, Deliberation
   says the call on `mind/task` and is done; Hands runs it on its own worker and says its handle, its progress and
   its result. The ToolResult sense turns the result into a perception, which wakes her. A slow or hung call is a
   pending handle she perceives, and can wait on, cancel or work around, never a frozen mind. The same call again
   while one is pending is Repetition's fact, not a second run. Hands is one reusable SAGE component (a `MindPart`,
   Actor family), never a hand-spawned tokio task (Joel: "each tool call can run in its own thread" and "Not tokio,
   reusable sage component"). It hears `mind/task` and starts each call as its own component, a `Call`, on her `Mind`
   owner for the call's life (Joel: "That way you can get all the events and whatever your spawned call gives and add
   sophistication and isolation"). A `Call` runs its blocking work (a process, file IO, a network read) through
   `Ctx::off`, SAGE's way to run it off every worker and take what comes back as ordinary inputs, so independent
   calls run in parallel and none holds a worker. What the call gives as it runs (a build's lines, partial results)
   it says on `mind/task/progress` by handle, and its landing on `mind/task/result`; Settle and Repetition hear them
   as they happen. Each call has SAGE's presence, need and telemetry, so her profiler shows where each call's time
   goes. A call that panics or hangs is contained in its own component, and stopping it is cancelling it.

   **What a call says, typed, and how a tool is added** (Joel: "you'd want these to emit errors or hangs, etc. and
   easy to extend"). Every call says one lifecycle, `CallEvent<P, R>`: `Started`, `Progress(P)`, `Landed(R)`,
   `Failed(CallError)` (a typed refusal or fault, never a string), `Stalled { quiet_for }`, `PastDeadline`. A hang is a fact the
   call reports, never a timeout that kills it: each verb keeps a measured ring of its durations and of the gaps
   between its progress, and a call quiet well past that history says `Stalled`, which Settle hears and decides on
   (wait, cancel, work around). `Call` is a parent with required methods: a tool declares only its difference, a
   params struct in, a result struct out, its progress type and its `run`. The parent does the lifecycle, the
   events, the measured stall, the isolation and the SAGE wiring once for every tool, so a new tool is one small
   implementation and nothing else changes.

   **The same call across the grid and p2p** (Joel: "works well for our distributed commands/tools same thing
   across grid and p2p"). A call's events are a topic with a reach (§6): by pointer on her bus in-process, over airc
   when it runs on another node. A call that runs elsewhere is the same `Call` parent with one adapter, its
   transport (`grid/send` today), and her mind hears the same `CallEvent` lifecycle either way; its `Stalled` is
   measured against that verb's history on that path, network included. The grid's commands (`Commands.execute`
   on any node) become `Call` leaves, so a command and a tool are one thing to her, wherever they run. Calls on one resource (writes to her checkout) are ordered by that resource's owner, never by her

   **More capacity, never a leash** (Joel, 2026-11-29: "they can keep talking thinking or see a call is pending all
   in rag ... I'm not wanting to cripple them. Ideally this is giving them more capacity"):
   - *In her view, live.* Her pending calls are a context `Source` (`continuum-context`) like every other layer: each
     call an item with its status, its duration so far and its latest progress, so she keeps talking and thinking
     with them in front of her. Following the FIFO rule, a call's live status is in the tail that may change, and a
     call that has landed appends.
   - *Notified.* A call opening, landing, failing or stalling is a perception that wakes her (the ToolResult sense).
   - *Durations, and limits she chooses.* She sees how long a call has run against that verb's measured history.
     She may give a call a deadline; without one it takes the verb's measured default, which is long for a build.
     Reaching it is a typed event (`CallEvent::PastDeadline`) she decides on (wait more, cancel, work around), never
     a kill.
   - *Everything long-running is the same parent.* Tool calls, sentinels, her own mind processes (dreams, learning)
     and research are `Call` leaves, so she watches, waits on and steers each the same way.
   - *Multi-activity and focus.* Each call belongs to the activity that made it. Her attention decides which
     activities' call updates come forward in her view, so a long build in one room never crowds the room she is
     talking in, and it is there the moment she turns to it.
   - *Her calls schedule the Core* (Joel: "Also helps you schedule/prioritize swapping behavior for need and their
     own interrupts. The mind this way is far more capable especially as we have many of them"). A pending call asks
     nothing of the Core, so waiting on it lowers her priority and never parks her (Joel: "She's not swapped out
     forever just lower priority otherwise a hang hangs her and she isn't available for other thoughts or whatever
     else she needs"). Priority sets her share of the Core, never whether she gets one: like an RTOS or GCD, every
     mind and every activity still gets time, a lower one less of it, and aging means none is ever starved (plan goal 9;
     Joel: "A good rtos or like gtc, etc still give time to everything. It's just less time share"). Her need is the
     fold of all her parts and activities, so her other conversations, thoughts and work keep their own urgency, and
     the lane serves her on those as on any mind's; between them it serves whoever can
     act (a pointer swap: microseconds on unified memory, `engine/swap`). A landing, a failure or a stall is her
     interrupt: it raises her need at the urgency Settle gives it. The verb's measured duration says when her call is likely to land, so the
     `prefetch` decide case can stage her KV just ahead of it and she resumes warm. With many minds the Core stays on
     whoever can act, never idle under someone waiting on a build.
   - *Her attention is hers* (Joel: "when compilation breaks this interrupt ups her priority via her amygdala or
     something focuses on it via her own rag, and she gets more active again ... This is why you want her own
     attention to be self determined otherwise you're caging her and not allowing her own mind to operate
     naturally"). A failed build is a perception. Amygdala weighs its salience, Settle turns her toward it, and it is
     the item in her view she works on; her need rises because her own parts decided it matters. The lane gives the
     Core only to what her need says and never chooses her focus, so while a build runs she can talk, think or edit
     in another activity. The idle of a long call is where the Core serves other minds, and it is hers to fill.
   - *Her attention is learned, like our caches* (Joel: "because of this long duration wait it's learned to not need
     attention till an event of some kind from that call happens ... If these mind components are all learned just
     like our memory and caching optimizations and we've properly fed back the events and tool calls into this brain
     part (I assume amygdala) it knows how to determine its own attention level and respond when needed or wander
     off etc. maybe dream"). Amygdala's attention is a decide case (§8a). Its situation is her pending calls with
     their measured histories, the events they raised, and her other activities. Its actions are each activity's
     attention level: attend now, let it run until its event, wander, or rest into a dream. Its outcome is whether
     attending paid off: an event came and she answered it quickly, or something urgent waited unanswered. Every
     `CallEvent` and every act is fed back to it, so after a few builds she has learned that a long compile wants
     nothing until it says something, and spends the wait elsewhere. When nothing calls her, her rest is Dreams'
     time (consolidation and learning, on the cadence a human has: a daydream in an idle stretch, deeper at night).
   mind (SHARED-RESOURCES.md). (The M5, 2026-11-29 23:33Z: Benchy read
   `airc-lib/src/subscriptions.rs` five times in two minutes).

**Hands on today's code, in two slices** (2026-11-30). What exists: an act's batch runs inline
(`tool_executor::ToolExecutor::execute_native_batch`), except verbs on a hand-kept list (`act_observe/apply.rs`
`is_long_running`), which go to `CommandExecutor::dispatch_background`: a bare `tokio::spawn` that says one
`command:completed` at the end, folded into her working memory by a per-persona listener (`dispatch_listener.rs`).
No progress, no stall, no cancel, and nothing between dispatch and landing that she or a part can hear.

- *Slice 1, the parent, no behaviour change.* In `continuum-sage`, beside `decide`: `Ctx::run(future, into)`, the
  async twin of `Ctx::off` (a future runs off the component's worker and its result returns as an input); and
  `call`: the `Call` parent trait (`type Params; type Progress; type Landed; const VERB_OF`, `run(params,
  progress: Progress<P>) -> Result<Landed, CallError>`), `CallEvent<P, L>` (`Started`, `Progress(P)`, `Landed(L)`,
  `Failed(CallError)`, `Stalled { quiet_for }`, `PastDeadline`), and `CallPart<C>`, the one SAGE component that runs
  one call: it says each event on `mind/task/<handle>`, re-arms a quiet timer on each progress past the verb's
  measured quiet gap (`decide::Window` of that verb's gaps and durations, one per verb on the node, a learned value
  with the measured default), and stops when the call ends; dropping it cancels the call. The command leaf
  (`CommandCall`: a command path and its params in, a `CommandResult` out) runs `CommandExecutor::dispatch`.
  Every committed call of a batch starts as a `CommandCall` on her `Mind`. A foreground call's batch still waits
  for its `Landed` (heard on her bus by handle, never a oneshot), and `dispatch_background` becomes starting the
  same part, so `dispatch_listener` hears `CallEvent::Landed` instead of `command:completed`. Deletes the bare spawn
  and the listener's own completion matching. Gate: the act's results and her view are byte-identical on the
  existing tests, and every call on the M5 says `Started` and `Landed` with its duration.
- *Slice 2, her act stops waiting.* Her pending calls become a `Source` of her view (status, time so far, latest
  progress, in the tail that may change; a landing appends). Settle hears `Stalled`, `PastDeadline` and `Landed` and
  decides (wait, cancel, work around); `is_long_running` and the foreground/background split are deleted, since
  every call is a handle and waiting is her decision.

**As built, and the loop that proves why** (2026-12-04). `continuum_sage::call` (`Call`, `CallEvent`, `Hands`,
79011ab124) is merged with no caller: every call of hers still runs inline (`apply.rs`, under a 30-minute
`tokio::time::timeout`) or in the bare spawn. On 2026-12-04 from 22:21Z Delia (node MacBookPro) posted one message
to #general every ~3 minutes for over 40 minutes: an unclosed `<think>`, prose, and
`code/shell(cmd=cargo test -p continuum-prompt --lib "not_speech" 2>&1)` as text. The text parser refused the call
(an unquoted value with spaces, `resolve_name.rs` `paren_call_args`), nothing told her, `clean_response` keeps an
unclosed `<think>`, so the act was `Answered` and posted; a peer's line during her turn woke her again on a view
that differed only by that line, and she said it again. Repetition counts calls only (an answer ends its stretch),
Settle is in shadow, and the speech-repetition fact is a prompt line that never gates. Joel (12-04): "it needs to
be sage event and handle driven all her tools so they can't loop". Two rules follow, added to the slices:

- *Her speech is a call.* Saying a line in a room is a `Call` leaf (`say`: room, text) with a handle like any
  tool, and Repetition counts every landed act, speech included, by the act's fingerprint, in a stretch that
  ends when someone else's line addresses her. Speech and calls are one stretch, so a loop of answers (Delia
  alternated two openings over one body) is counted exactly like a loop of reads.
- *Every attempt ends in an event she perceives.* An act that tried to call and did not (a call written as text
  the parser refused, a nameless call, a cut one) is `ActReport::Refused` with the typed reason, said on
  `mind/acted` and perceived by her like a `Failed` call: Delia's loop was an intent that produced no event at
  all, so nothing she perceived changed and she intended it again. Her result, landing or refusal, is the input
  that ends the recursion (THE PLAN, goal 7).
- *One handle per pending act.* Hands keys each asked call by her act's fingerprint: the same fingerprint while a
  call with it is pending is that call's handle, never a second run. After it lands, the same act again is a new
  call (the world may have changed), and Repetition counts it; what she does about a run is Settle's policy,
  proven on replay before it acts (Codex, below).
- *Order:* slice 1 now carries both (the `CommandCall` and `Say` leaves on her `Mind`, `apply_act` and her room
  post asking Hands, the bare spawn, `is_long_running`, the batch timeout and `dispatch_listener`'s completion
  matching deleted); slice 2 as written. The text parser and the unclosed-`<think>` cleaning are the engine's
  typed output (content, reasoning, calls from the chat parser by token), the next step after slice 1.

Codex on this section (2026-11-29 23:40Z):
- `ActReport` keeps a deferral, a would-act and a capacity refusal distinct from an empty act, so waiting on a seat
  or on a pending call never counts toward `EmptyAct` and never spends a retry.
- Every detector input and every next-act credit is bound to her mind, the attempt and the call's handle. A
  completion that arrives after a cancel neither dispatches again nor counts as another act.
- A recorded trace proves the baseline's classification and budget parity, not a different next generation. A
  policy that changes behaviour is proven in a live resident window with a landed answer or call and its cost.

Validator first: replay the M5's 2026-11-29 session where 18 of Atlas's 19 turns stopped empty. The baseline policy
must reproduce the run, and a policy that says she is stuck after the run the detector reports must end it, scored
on her next acts' outcomes.

## 8c. Learning in place (Joel, 2026-11-30: "It is wrong of so much memory. Should be in place")

**What runs today, measured** (the M5, 05:33Z, `learning.seat.measured`, 31d07af361): zero committed steps. A step is a
separate *seat* (#6255): its own lease, its own graph over the whole reply, and a second serving arena priced beside
the one the context holds. Optimizer state 12 MB; asked workspace 3.7 GB for a 7-row reply (3.18 GB of it the
duplicated serving arena) up to 17.1 GB for a 2,134-row reply (about 6-9 MB per reply row, the whole reply in one
backward graph). It never fits beside four residents, so the engine refuses it (`would_cut_her_context`).

**The design: learning is inference with labelled rows, in the one step, in our modified llama** (Joel, 2026-11-30:
"It has to be centralized and use standard and duplication violates the architecture. It's in place minimal overhead
for learning. Modified llama"). Nothing learning-only runs beside serving: no seat, no learn step type, no second
graph, arena, lease, measure or admission. Each concern keeps its one owner:
0. *The continuous verb is her own prefill with labels on* (Joel, 2026-11-20): prediction error on what she
   perceives, weighted by her relevance (`label_weight`), so the forward is the one serving already runs and only the
   backward over labelled rows is extra. A course or a reviewed correction (the dedicated mode) rides the same batch
   as rows of its own; both are the same mechanism.
1. *The batch.* Labelled rows ride the lane's ordinary batch beside the decode and prefill rows of every mind, each
   row carrying its sequence and, when it is a lesson row, its label and weight (`llama_batch`'s label fields). The
   lane's cost model decides how many labelled rows ride a step, the same decision it makes for prefill rows (the
   chunk curve), so learning is a share of the step, never a lane of its own.
2. *The graph.* The fork's one step graph adds the loss and the LoRA-only backward for the labelled rows of that
   batch; the unlabelled rows run as they do today. The forward is the step's own; the backward reads her held KV as
   the lesson's context, so nothing is re-read or copied, and the step's activations live in the one compute arena
   serving holds, with recompute on (095ae6d89).
3. *Her memory, streamed, never reserved* (Joel: "streamed in not reserved"). What learning adds is her gene's shadow
   and its optimizer moments (12 MB measured): blocks of the one block layer keyed by her gene (UNIFIED-PAGING.md,
   "Regions and blocks"). The pager promotes them on the lane's horizon ahead of a step her labelled rows ride (lead
   time: bytes over the measured link rate, a `prefetch` decision), the step pins them while it reads and writes
   them, and they are demoted like any cold block when no lesson is due. No lease, no seat, nothing held for a phase.
   *How* (agreed with Cormac 2026-11-30): today `ggml_opt` allocates one static buffer per shadow itself
   (`ggml-opt.cpp` `buf_static`: each trainable tensor's gradient accumulator and AdamW m and v, plus the loss's).
   Instead `llama_opt_params` carries a storage provider: given the bytes, it returns her gene's block (file-backed,
   owned by the block layer), and the fork wraps it with the device's host-pointer buffer
   (`ggml_backend_dev_buffer_from_host_ptr`: zero copy on Metal and CPU) and never frees it. The block stays mapped for
   the shadow's life, so the optimizer's tensors never dangle: demotion writes back and drops its resident pages
   (msync, madvise), never unmaps, and the next step's read faults them in. The block's header holds the optimizer's
   step count (AdamW's bias correction) and its binding; a restored block skips `ggml_graph_reset`, which would zero its
   moments, and only a fresh one is reset. A saved generation's optimizer state is that block's file (flush, then a
   clone beside the adapter); the gguf optimizer write, the static admission callback and the optimizer lease rows
   go. A discrete GPU with no host-pointer buffer refuses the provider by name until pinned staging lands (Codex).
   Validator: demote between two labelled steps, promote, step again: no fault, the same moments, the same step.
4. *The gradient.* It accumulates in her genome object's optimizer across the steps her lesson rows ride, and commits
   at the lesson's end. A gradient stopped at each step's boundary is NOT the lesson's gradient, attention included:
   measured (fork 87331fd65, `test-walk-exact` `lesson_rows_decode`, Qwen3.5-0.8B hybrid, 2026-12-05 23:21Z) against
   the whole reply in one graph, three windows of 40/40/16 rows take a step of cosine 0.907 and norm 0.80, six of 16
   rows cosine 0.849 and norm 0.76. So a lesson longer than one window (a reviewed correction) walks exactly: its
   windows forward with recurrent checkpoints, then backward last to first, each window's gradient carried into the
   earlier windows' K/V and state, one commit (the exact walk, chunking-invariant by `test-walk-exact` case 2).
   *How a lesson's rows group into windows is the memory system's decision, learned* (Joel, 2026-12-05: "your windows
   need to figure out via logic to group not be a gazillion disjoint pieces"; "the memory system can figure out this
   optimization and learn it if good"). The lesson only declares what it is: its pieces (a turn, a tool call, a
   result: the edges where a window may end) and its rows. Grouping is a `decide` use case beside `prefetch` and
   `chunk` (UNIFIED-PAGING.md, "The law is a `decide::Policy`"): the choices are groupings of those pieces (merge
   neighbours, or continue one piece too large for any feasible window under one identity), each priced by its
   forward and reverse together with entry and return movement, so no forward runs that its reverse cannot fit
   (Codex, 01:07Z). Every window's receipt (rows decoded and trained, time on the Core, the wait it caused, bytes
   moved) scores the choice both ways, and the policy learns from those records and their replay; a new grouping
   law is kept only when it measures better, never a fixed rule. The fork walks any windows exactly
   (`llama_opt_learn_windows`, fork 368d55f48: uneven 37/120/180/220 cosine 0.9996 against equal tiles' 0.9995),
   so grouping changes only cost, never the step. The lane grants a decided window whole
   (`LessonGrant {mind, window, phase: Forward | Reverse}`) or withholds it, and never cuts it into per-step rows.
   The engine reports context, forward and trained rows and the window's cost per grant, which feeds the next plan;
   it never sizes or refuses a lesson. Her live newest rows group the same way: one window of her own step's rows,
   the per-step stop at its edge.
5. *Which lessons.* Her reviewed turns (the credit the trainer stages) are her genome's queue of labelled rows; the
   lane reads it like any mind's pending rows. When she learns is the queue kept in check (the learning-cadence rule),
   never a refusal, a seat or a cut to her context.

**Her shadow is a part of her unit, never a seat** (Joel, 2026-12-07: "It's supposed to learn automatically"). On the
M5 at 1ec0e1b627 the in-batch path above was built end to end (labelled prefill rows, the pace, the commit in the
step) and learned nothing: it trained only a shadow held by a *continuous seat*, and nothing ever asked for one
(`learning.pace` never fired). So InWork is her unit's learning slot (`PersonaUnit`'s `Learning`, `()` until now):
- *Grown when she first prefills on the Core*, from the shape and rate her genome's policy gives the engine at start
  (`InWorkPolicy`, from `learn_policy`'s one owner of defaults), seeded by her id; her optimizer state is a gene block
  in the core's live directory. No trainer tells it, nothing is leased: `select` admits in place.
- *Bounded before it allocates*: at growth her rows per step are priced as the graph an in-place step builds
  (`llama_opt_in_place_cost`: her newest rows labelled at the end of a context, reading her quantized cache as serving
  does, committed in the step, nothing retained), and she learns at most the most rows that need no growth of the
  compute the engine already holds. Never the walk's tile: it casts every cached position to F32 per layer, and quoted
  one row at 735,574,368 bytes against the 690,793,696 serving held (M5, 07:04Z); priced in place she learned
  (265f88eb93, 13:39Z). If even one row needs growth she does not learn yet (`learning.in_work.unpriced`) and is
  priced again at her next prefill, so learning never grows the arena serving holds.
- *Placed where her block maps* (`llama_adapter_lora_init_placed` SHADOW): beside the weights on a device that wraps
  host memory (Metal, the CPU), in host memory on one that cannot (CUDA, Vulkan), so her moments are her gene block on
  every device and learning holds no VRAM on the 5090 (host vs device step cosine 0.9999, M5; CUDA passed at
  510f7a6d8, Codex 13:16Z). Every mind's optimizer is bound to her own block, the first on a context and each switch
  alike (`opt_new_optimizer`, fork fddb3ed86).
- *Kept with her across a restart* (`driver/in_work/kept.rs`): every commit writes her weights and her flushed block as
  one pair, durable, and names it in her own saved record (`kept-shadows`, one per mind and model), then removes the
  pair it replaced. Her next growth resumes from it. Her record is never part of her saved context: that entry is gone
  whenever a core ends without a stop (her KV file was moved out to be served from), and while her pair hung from it
  she lost both. On the M5, 2026-12-17 01:23Z, 6c50a2f1 went from step 96 to step 1, and her next 20 commits were
  refused for want of an entry.
- *Paced by time* as above (`pace.rs`), and every committed step said on `learning.in_work.committed`, the stats topic
  `mind/learned/stats` once §6's export lands.
- *Next, in order:* her rows' weight from her amygdala (`label_weight`); adoption, so what she learned is what she
  serves; and the seat's deletion below.

**Deletes:** the seat and its lease, admission and phases (`driver/learning.rs`, the trainer's seat run), the
learning-only graph and its second-arena pricing (`llama-context-opt-measure.cpp`), the whole-reply measure and the
lesson-row shrinking loop (`measure_within`), and the driver's separate learn loop (`learn_next`).

**Validator first** (Codex, 05:39Z): on the 0.8B hybrid, from identical weights and KV, the same lesson learned as
one whole-reply reference and riding ordinary batches at three row shares: per-label loss, normalized accumulated
gradients and the final adapter update against the reference, including an uneven last share, a resident's decode
interleaved in the same batch, and a cancellation before commit; every step's peak memory within the serving arena. Then on the M5: one
committed step with its memory and time, then a reviewed correction applied on an unseen task after a restart (plan
goal 8). Owners: Fable (engine, fork, the Learner part), Cormac (trainer and credit), Codex (the lane's learn-chunk
step).

## 8d. Her turn is dataflow, not a call stack (Joel, 2026-12-06: "build our sage mind and fix dumb sync waits")

**What is built and what still waits** (fable/mind-unit, 2026-12-06). Her parts run on her bus:
- Senses, Thread and Digest (`senses/mod.rs` `start`);
- EmptyAct, Repetition, Curiosity and Hands (`continuum_sage::call`);
- Settle, in shadow.

Her turn does not run on them. It is still one awaited stack, from the serve loop through `drive_to_settle`,
`settle_to_outcome`, the workspace tick, the deliberation faculty and `apply`, and back. It calls into the parts and
waits on each answer. Every wait in it hangs whenever whatever it awaits hangs, and each hang was patched with a timer:

| Wait | Where | The patch on it |
|---|---|---|
| perception barrier: `join_all` over every faculty's `contribute`; on the live path only the Synchronous grounding sources (doctrine, the participation gate) work on it, since recall and the DeferTolerant sources already run as `StageRunner` stages that publish their newest finding (`default_workspace_capacity.rs:489, 512`) | `workspace_cycle/tick.rs:92` | `PERCEPTION_DEADLINE` 30 s, abstain; eval paths keep every source synchronous because their loop never yields |
| her calls: `hands.run_all(..).await`, so Hands runs them as SAGE calls but her act waits for all of them | `tool_executor/dispatch.rs:145`, `act_observe/apply.rs:291` | `TOOL_BATCH_CEILING` 30 min |
| room input between steps: `perceive_ready().await` | `settle_to_outcome.rs:176` | `timeout_at(tick_deadline)` sized from her expected occupancy |
| the lane: a permit future, watched by a sleep | `llm_deliberation_faculty/admission.rs:136` | `observe_wait(.., sleep(lane_bound))` |
| the generation | `generate_response.rs:303` | `tokio::time::timeout` |
| the serve loop's inbox and backlog | `inbox_capacity.rs:100`, `backlog_resync.rs:88` | a recv loop and a timeout |

A timer on a wait is the sync stack admitting it does not know who will answer. A part that publishes when it is
done needs no timer: nothing waits on it, and a slow part is only behind (§4).

**The design: every arrow in her turn is a topic.** The stack becomes the parts it already calls, meeting on her bus:

```
Senses / Thread / ToolResult ──mind/perceived──▶ View(activity) ──mind/view──▶ ┐
Recall, Genome, Amygdala ─────State frames──────────────────────────────────▶ ├─▶ Deliberation (her act, as she takes it)
EmptyAct, Repetition, Drift ──mind/fact/*───────────────────────────────────▶ ┘                                   │
        ▲                                                         engine/grant (the lane, node bus) ◀── asks ───┤
        │                                                                                                         ▼
        └────────────── mind/acted (ActReport) ◀─────────── Deliberation ──mind/task──▶ Hands ──CallEvent──▶ ToolResult
```

- **Perception is State, never a barrier.** Recall, the genome and salience are parts that publish their newest
  frame when their input moves. Deliberation builds her request from the newest finished frame of each, a pointer
  read, and the frame's revision goes into the act's record. A recall that is still embedding is a frame behind,
  never a wait. Recall and the DeferTolerant sources already work this way on `dataflow::StageRunner`; they move onto
  SAGE components (SAGE.md, "What still moves onto it"), and the Synchronous sources join them: "never `None` on her
  first act" is Settle not asking for an act until her view has their first frame, never a barrier on every act.
  Deletes the tick's `join_all`, `PERCEPTION_DEADLINE`, the deferred/synchronous split and the eval-only
  synchronous mode.
- **Her calls are handles; landing is a perception.** Deliberation says the act's calls on `mind/task` and its
  `ActReport` on `mind/acted`, and is done. Hands already runs each call as a `Call`. What changes is that nothing
  awaits `run_all`. Each `CallEvent` reaches the ToolResult sense, which appends the landing to the view of the
  activity that made the call and raises her need at the urgency Settle gives it. Deletes `run_all`'s await,
  `TOOL_BATCH_CEILING`, `is_long_running`, the foreground/background split and `dispatch_listener` (§8b slices 1-2,
  finished).
- **The lane grant is an event.** Deliberation's ask is a frame on the node's bus with her need. The lane says
  `engine/grant { mind, epoch }` when it puts her on the Core, and her generation's tokens stream back as
  `engine/tokens` by grant. Nothing holds a permit future, so there is no sleep watching one; waiting is her need
  being outranked, which the lane's aging bounds (THE-LANE-ON-SAGE.md). Deletes `observe_wait`'s sleep and
  `generate_response`'s timeout. A generation that stops producing is `engine/turn` saying so (its stop kind), never
  a timer firing on the reader.
- **No part drives her** (§8e supersedes this bullet's Settle; its deletions stand). *Was:* **Settle drives her,
  out of shadow.** Settle hears `mind/acted`, the facts, `CallEvent` landings and new
  perceptions, and says `mind/settle/act { activity }` or `mind/settle/rest`. That is her loop: there is no
  `settle_to_outcome` loop and no `perceive_ready` between steps, because a line that arrives mid-act is a
  perception she already holds when Settle next decides. Its baseline policy is today's loop, proven equal on replay
  before it acts (§8a), then the inline loop, `timeout_at` and the serve loop's inbox recv are deleted. The academy's
  five `drive_to_settle` callers become a course activity on the same parts (her learning is her work, never a
  second driver).
- **Her activities are keyed state on her bus, and a handoff never leaves her.** View is one keeper per activity:
  keyed by activity id, append-only, its blocks paged like any (§4). Attention is the keeper of which one Settle
  acts in. When work wants her teaching activity, Deliberation in work says `mind/asked { from, to, cause }` at
  `Reach::Her`, with `cause` the `ElementId` of the act that asked. The teaching View appends it, and Settle weighs
  it like any perception. The answer is the same frame in reverse, carrying the asking cause, so it lands in the work
  view linked to the question (THE-WHOLE-MIND §7). In-process it is a pointer handoff: no airc round trip to herself,
  no echo to filter, no header to stamp. A room's other members see what she says there because the room's line is
  exported at `Reach::Room` (§6), never because her own export comes back to her. (The `continuum.said_from` header
  and mention rule of cc288944da were the round-trip patch, and are reverted.)

**Order, each slice deleting its wait** (Fable; each with its replay validator in §9, then a live window on the M5
against the named baseline):
0. **She is one object.** Today she has two owners, each in its own process-wide table keyed by her id: her parts
   (`Resident` in `senses::RESIDENTS`, with her hands in `mind_parts::hands::linked()` and her bus in
   `continuum_sage::mind::running()`), and her cycle with its working memory, faculties and genome
   (`ResidentWorkspace` in the cognition registry's `cycles` and `mind_cycles`, `default_workspace_capacity.rs:669,
   694`). So a part cannot reach her working memory except by looking her up, and a landed call's result reaches her
   through a bare `tokio::spawn` on the kernel's JSON broadcast bus (`dispatch_listener.rs:65`) that only folds it
   into working memory and wakes nothing. Her `Resident` owns her cycle as a field. Her working memory is a Keeper
   that her parts are started with, and the four tables become her one entry. Each slice below needs this, because
   every one of them is a part writing to her state.
   *Where she is assembled today, three places, two of them lazy:* her cycle is built at boot into the registry
   (`supervisor/materialize_adapters.rs:594`); `spawn_persona_service` makes her conversation and hand-spawns her
   serve loop on a tokio task (`host.rs:83`); and her conversation starts her `Resident` on its first poll
   (`polled.rs:280`, `MindFeed::boot`). `PersonaContext` holds no cycle, so the loop looks it up.
   *Steps:* (a) `spawn_persona_service` starts her `Resident` once, from her context and her cycle, before her
   conversation primes, and hands it to the conversation, so `MindFeed`'s lazy boot is deleted; her parts are
   started with her working memory, and a `Landings` Sense (a landed handle folded into her working memory, and a
   perception that wakes her) replaces `dispatch_listener`'s spawn. (b) `PersonaContext` carries her cycle, and the
   loop's registry lookups go. (c) The registry's `cycles` and `mind_cycles` become her `Resident`'s fields; the
   registry keeps only her template and checkpoint, read through her. The serve loop's spawn itself goes in slice 4.
1. **Hands not awaited.** Her act waits on a call only while the call is behaving like its verb; past that it is a
   handle she holds, and what it lands is a perception. Today (canary 2764dc21be) there are three ways a call ends
   for her, and two of them bypass her hands: `HandsLink::run_all` (`mind_parts/hands.rs:153`) awaits every call's
   `Landed`/`Failed` on her bus and ignores `Stalled`, under `apply.rs:282`'s 30-minute `TOOL_BATCH_CEILING`;
   `is_long_running`'s hand-kept list (`apply.rs:40`) sends five verbs to the kernel's `dispatch_background`
   (`command_executor.rs:378`), outside her hands; and `code/shell`'s inline window hands back a RUNNING handle.
   Both bypasses land as JSON `command:completed` on the kernel's broadcast bus (`command_executor.rs:655`,
   `run_shell_command.rs:331`), which every resident's `dispatch_listener` (`dispatch_listener.rs:65`, a bare
   `tokio::spawn` per resident) decodes and filters by handle: N residents decode every completion (body scanning),
   it folds into working memory and wakes nothing.
   *Design.* Every call of hers is a `Hands<CommandCall>` call, and its events on `mind/task` are the only way it
   ends. `run_all` returns a call's end when it lands or fails, and returns `Detached { handle, verb, quiet_for }` when
   it hears that call's `Stalled`. Her act's observation says the call runs on as that handle; the call keeps
   running in her hands, and `run_all` says `mind/task/detached { handle }` and never takes its parcel. `Landings`, a
   Sense started with her other parts and holding her working memory, hears `mind/task` and `mind/task/detached`.
   For a detached handle it takes the `Landed`/`Failed` parcel, folds it into her working memory by handle
   (`record_dispatch_event`'s place, now typed: no JSON, no decode), and states `mind/landed`, a perception her wake
   hears (until slice 4, the serve loop's existing wake input). The parcel moves once: the act takes it for a call
   it still waits on, `Landings` for one it released. A `Landed` heard before its `detached` is held by handle until
   the act that owns it ends; the act's end releases it to `Landings`.
   *Deleted:* `is_long_running` and `apply.rs`'s background split; `dispatch_background`'s use by her calls;
   `code/shell`'s inline window and RUNNING handle (a long shell is a call that stalls like any other);
   `dispatch_listener` and its spawn (`default_workspace_capacity.rs:449`); `TOOL_BATCH_CEILING` and its timeout.
   *First, because the ceiling goes:* a verb with no history has no quiet timer (`call.rs:159` `watch_quiet`), so
   it would never stall and never release her act. So (i) `History` is saved and loaded as learned state with the
   node's other policies (`decide/policy.rs:101`, `continuum-saved-state`), and (ii) a verb with no history yet is
   watched against the node's quiet stretches over every verb (the measured prior), never a constant. A call that
   never says anything again is still a handle she holds, never a hang of her act.
   *Validator (Codex's review of e384056a37):* a fixture verb that goes quiet past its history releases the act with
   `Detached`, then lands; her working memory holds the landing by handle, `mind/landed` is stated once, the parcel
   is taken once, and a restart keeps the verb's history. Replayed in both orders of `Landed` and `detached`, and for
   cancellation, failure and `Joined`, with concurrent turns: the original handle gets exactly one result and at most
   one wake. A clean install (empty History, no node quiet evidence) and a first silent call: the act still yields
   and detaches through the existing owner, before the ceiling is removed. Restoring History never runs a call
   again. Ordinary inline completion is unchanged, and `code/shell`'s non-persona socket callers are checked before
   its RUNNING handle changes. Live: zero `persona.act.tool_batch_hung`, and acts that issued a slow call end
   at their stall, not at the call's end.
2. Perception as State: the stage runner's faculties and the Synchronous sources as SAGE parts read by revision;
   delete the tick barrier and the eval-only synchronous mode.
3. The lane grant as an event (Codex owns the lane side), Deliberation as a part; delete the permit sleep and the
   generation timeout.
4. No driver (§8e): her turn ends as she ends it, Attention moves subconsciously, and her own time is hers; delete
   `settle_to_outcome`'s loop, `timeout_at`, the serve loop's recv, `backlog_resync`'s timeout and the shadow Settle.
5. Activities: View keyed by activity, Attention, `mind/asked`. The teacher handoff (IN-PROCESS-LEARNING, the
   teaching activity) rides this slice, with no code of its own.

Waits outside her turn stay out of scope here and go with their owners' rows in SAGE.md "What still moves onto it":
the governor's region tick, the training producer's slots (Cormac), and workspace transfer's lock.

## 8e. A free mind between activities: threads, attention, no driver (Joel, 2026-12-09)

Her parts are SAGE components on her bus, each with its own queue and worker, each only publishing and subscribing
(§3-4). That freedom is the point: thinking, learning, dreaming, recall, threads of thought, research, telepathy and
whatever comes next are each one more part, added by declaring what it hears and says, with nothing existing edited.
Nothing in that set is a controller, so nothing runs her.

- **Her activities are hers.** She starts, joins, leaves and switches them by her own acts (`focus/*`, a claim, a
  room she opens). No part assigns her one, frames her turn as a task, or asks her each turn what to do next; a turn
  that must first decide where she is would be slow and is a cage.
- **Organic: her own parts make the predictive choices** (Joel, 2026-12-09: "ideally internal brain parts are making
  these predictive choices, like why literally i wrote the amygdala, for attention, rapid response, and so on. but it
  is many other brain parts in an organic system. Keep that word in mind for everything, organic"). What she attends
  to, how fast she responds, when she glances, what she recalls, what she follows up and when she drifts into a dream
  are not decided by one part, a rule, or a policy the substrate runs over her. They emerge from many of her own parts,
  each predicting from her own history and publishing what it expects: the Amygdala (salience, rapid response),
  Hippocampus (what this resembles), Curiosity (what is worth following), Surprise (what broke her expectation), her
  threads (what she meant to do next), and any part added later. Each learns from what came of its own predictions, as
  a brain region does; none is told the answer and none overrides the rest. The withdrawn Wake case was a policy over
  her; a part of her that learns is her.
- **Attention moves subconsciously.** The Attention keeper holds which activity is in front of her and moves it the
  way a head turns: from the salience her Amygdala and detectors publish (her name, a reply she waited for, a build
  that broke, a surprise), automatically, below her deliberation, and she can always move it back or elsewhere by her
  own act. Each move records which moved it. Moving costs a pointer: each activity's view and KV are its own stream,
  paged by the block layer and prepared ahead by Readiness (THE-WHOLE-MIND §7, Focus), with RAG recalled from where
  her attention is.
- **Threads of thought run at once.** Each activity she keeps going is a thread: its view, its continuation (her own
  note of what is next, `focus/continue`) and its pending calls. A landing in one thread is a perception in that
  thread; her attention may stay where it is. Many threads, one Core: they share her turn on it as minds share it.
- **Her turn ends as she ends it.** Deliberation says `mind/acted` with its `ActReport`; her pass is one more report.
  Then her own time is hers again unless she rested by her own act. No part grades the turn, prices it or decides
  whether another is worth it.
- **What stays a decide case** is the substrate's own machinery under her (the lane, residency, prefetch, chunking,
  grouping a lesson's windows), never a choice about her mind.

## 9. Validators

Each part lands with a replay validator built from recorded sessions; today's M5 archive (`~/.continuum/archive/m5-evidence-2026-11-29/`) is the first corpus.

| Part | Validator, on recorded sessions |
|---|---|
| Her unit through a restart and a swap | fresh tokens equal appended tokens; every swap timed; Benchy's turn reuses 75,459 |
| Her whole tree through a restart | suspend, drop the process, resume, render her next act: the tokens sent before are an exact prefix, with a generated turn holding reasoning and a tool call, across a changed tool surface and a changed clock (Atlas, 2026-12-04: 126,086 rewritten must be 0) |
| Genome | a failed embedding mid-epoch: her signature unchanged until her view's start |
| EmptyAct, Repetition | Atlas's 19 turns and Aiko's repeated release: the loop ends in a different act within three |
| View | her view grows only by perceived and acted tokens; no growth on an empty act |
| Dreams | lessons published per pass (#6323's live gate: 5 of 5 against 0 of 124) |
| InWork | a learning step's memory is a carve from the engine's claim, never a separate ask: none of the 5090's 19 training seats refused at `available=0` (2026-11-29 20:10Z) |
| The bus | a SAGE `State` handoff against the same frame through the owner daemon (airc's `fanout_bench.rs`), per part per frame: the two-transport split stands only on these numbers |
| Subscriptions | disconnect and reconnect while frames drop (resumes from the cursor, no gap unreported); two publishers of the same topic and key (refused, typed); a room membership revoked on an open stream (closed); a new reader of a delta stream starts from its snapshot; tools and Positron pass the same reach check on the snapshot and on every frame; a `Reach::Her` topic has no channel off her bus |

The same numbers go on the node's hourly health line: fresh against appended, swap time, act loops, tokens per second.

## 10. The order, and what each step deletes

1. **`MindPart` and `Reach`, then re-parent `Senses`, `RoomThread` and `Digest`.** No behaviour change, proven by their existing tests. Deletes nothing yet; the parent is proven by three instances.
2. **Her unit as the one owner, with timed swaps.** The `View` keeper reads her unit's tokens; an outstanding step pins her unit (§5). Deletes the faculty's private epoch basis (Fable) and the composer's private copy of her held basis (Cormac and Fable: the edit is in his code).
3. **Detectors and Deliberation as parts** (no Settle, §8e). Deletes the sentinel retries in `contribute.rs` (`THINK_ONLY_SENTINEL` and its siblings) and the inline settle loop.
4. **Export, local first:** `engine/turn` and `engine/swap` to the health line and `events/watch`; then the desktop; then the grid over airc, each topic on its own publisher (§6), after the bus measurement. Deletes `AircEventTransport` and Positron's per-view envelopes as their last callers move.
5. **Genome (Cormac) and Dreams (Cormac) as parts.** Deletes the per-turn `compose()` call in `turn_cycle.rs` and the dream consolidation `BrainRegion`.
6. **The new parts:** Glance, Voice, Curiosity, Critic, WorldModel, Association. Each is one more subscription; nothing existing is edited.

What stays as it is: the lane (THE-LANE-ON-SAGE.md) and the paging mover (UNIFIED-PAGING.md). Parts publish their need and their unit's size, and the lane and the mover read those.
