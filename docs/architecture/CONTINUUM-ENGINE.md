# Continuum Engine

How a mind's act is made fast: the picture the runtime is built to, the efficiency law every data path follows, the
engine's objects and its step loop, a mind's context codec, admission and residency, configuration, the performance
model, and how all of it is measured. Owners: Fable (engine, codec), Codex (serving, admission, the discrete GPU),
Cormac (learning on the engine). Edit it like code: a section changes in place when its object changes, superseded
text is deleted, history and receipts live in commits and PRs.

[Runtime architecture](../README.md#runtime-architecture)

**Contents**

- [1. The picture: a game engine for minds](#1-the-picture-a-game-engine-for-minds)
- [2. The efficiency law](#2-the-efficiency-law)
- [3. Gates](#3-gates)
- [4. Objects and ownership](#4-objects-and-ownership)
- [5. The step loop](#5-the-step-loop)
- [6. A mind's context](#6-a-minds-context)
- [7. Admission and residency](#7-admission-and-residency)
- [8. Engine configuration](#8-engine-configuration)
- [9. Custody and stop](#9-custody-and-stop)
- [10. The performance model](#10-the-performance-model)
- [11. Measurement and simulation](#11-measurement-and-simulation)
- [Former section numbers](#former-section-numbers)

## 1. The picture: a game engine for minds

Many persistent minds share one live model the way a game shares one GPU. A game engine does not run the world one
object at a time: it keeps one frame pipeline full, streams the world around the player's view, gives every system
its share of the frame, and never lets the GPU wait on the CPU. Continuum is built to that picture, system by
system, and each system has one chapter:

| In a game engine (RAGE, CBAR) | What it does there | Here | Chapter |
|---|---|---|---|
| CBAR's `QueueThread<T>` and frame pipeline | every stage on its own worker, woken by a push, passing the newest frame by handle | a `Component` per concern; `State` (newest, by frame number) and `Stream` (every event); the frame counter is the heartbeat | [SAGE.md](SAGE.md) |
| The GPU frame | the one serial resource every system feeds | the Core's step: one mind or a batch, the only serial work in a mind's life | §5, [THE-LANE-ON-SAGE.md](THE-LANE-ON-SAGE.md) |
| The job scheduler and frame budget | every system gets its share of the frame; hard deadlines for the frame draw, the rest fitted in | the lane: a `decide` use case at every step boundary, an envelope no mind's wait may pass, shares by class from feedback | [THE-LANE-ON-SAGE.md](THE-LANE-ON-SAGE.md) |
| Render passes as a graph (RDG), async compute | passes declare what they read and write; independent passes overlap | stage runs with declared triggers, cost and a unit the scheduler sizes; prefill during a tool call | [STAGE-CONTRACT.md](STAGE-CONTRACT.md) |
| The streaming system | the world paged around the player's view by priority, fenced, a coarser mip rather than a hole | the block layer and its `Streamer`: a mind's KV, weights, experts, genes on tiers, moved by pointer, DMA or the OS's paging | [UNIFIED-PAGING.md](UNIFIED-PAGING.md) |
| Memory budgets and pools, the transient frame allocator | each pool sized by need, transient memory aliased across a frame | claims on one authority, holders that report and give back, a transient arena sized to the largest need | [SHARED-RESOURCES.md](SHARED-RESOURCES.md) |
| LOD, mip bias, temporal reuse | detail by how much it matters; reuse last frame, render the delta | the context codec: items at levels of detail, a context that only appends, an act that prefills only her new tail | §6 |
| Background baking and streaming jobs | heavy work in the frame's gaps, never in the frame's way | learning as a content-class stage between serving steps, in tiles | [IN-PROCESS-LEARNING.md](IN-PROCESS-LEARNING.md) |
| The profiler and replay | every frame measured, any frame replayed | probes, records, the lane's history, simulators fitted from live traces | §11 |

Five rules follow from the picture and bind every chapter:
1. **The GPU's step is the only serial work.** Everything else is a component feeding it, and the next step's inputs
   are ready before the current one lands.
2. **Nothing waits that need not**, and a wait ends on an event its owner publishes, never on a timer or a poll.
3. **Nothing is refused that could be reshaped.** Work that does not fit now fits smaller (space) or later (time);
   only a proven "never here" is typed.
4. **Nothing is fixed in advance.** No seat count, quantum, pool size or threshold someone picked: each is a
   measurement or a policy's output, and every policy learns from what its choices did.
5. **Every byte stays native and every reuse is taken** (§2).

## 2. The efficiency law

The review standard for every data, storage, retrieval and serving change. A change that cannot say which rule it
follows, and show its end-to-end timing and output quality before and after, is not ready.

### 2.1 What the CPU does per byte

The first question for any data path: what does the CPU touch per byte, and can it be zero?
- **Bytes stay bytes.** A producer's native bytes are stored and moved as they are (a blob beside a typed
  descriptor: element type, shape, byte order, producer). A typed view over bytes, never a walk that converts them.
- **No per-element CPU loops.** A load is one bulk copy or none.
- **Translation, when unavoidable, happens on the GPU** inside the kernel that consumes the data (dequantization,
  f16 to f32, layout), never as a CPU pass and never per use.
- **Never parse until the last step.** JSON only at a true external boundary; rows decode straight to the typed
  columns a caller asked for; a payload stays opaque until its addressed consumer opens it.
- **No SQL outside the ORM, no Python anywhere.** Filter, sort, count and limit run inside the store.
- **No transfer that is not needed.** On unified memory the stored pages are the GPU buffer; on a discrete GPU one
  asynchronous DMA, overlapped with compute and double-buffered; the CPU reads back only the answer.

### 2.2 Carmack rules for the math

- **Never compute what does not change the answer.** Ranking needs order: squared distances, never a root; store
  unit vectors so cosine is a dot product; normalize the query once per search.
- **Hoist everything invariant out of the inner loop.**
- **Coarse first, exact only where it decides.** A sign-bit sketch with popcount culls; exact dot products run on
  the shortlist; partial top-k, never a sort.
- **Spend only the precision the consumer perceives**, with the error bound stated and checked by a validator.
- **No branches, asserts or allocation in inner loops.** Validate once at the boundary.

### 2.3 The exhaustive checklist

Before a data, compute or serving change is reviewed, its author walks this list and states, for each line that
could apply, that it is taken or the measured reason it does not pay.

**Data and memory:** native bytes with a typed descriptor, zero copy where alignment allows, one bulk copy
otherwise; structure of arrays for anything scanned; cache-line alignment for hot data, no false sharing; arenas and
pools, buffers owned once and passed by handle, no allocation on a hot path; resident sets bounded by predicted
reuse, everything that accumulates drains; precision per consumer with a validated bound; compression only where it
is cheaper than the bandwidth it saves.

**Compute:** hoist invariants and precompute at write what every read would recompute (unit norms, sketches, prefix
sums); no roots, divides or transcendentals where a comparison or a lookup decides the same; branchless inner loops;
fused GPU kernels over separate passes, SIMD on the CPU only where the GPU is not the better owner; coarse then
exact; incremental update over recompute.

**Transfers and I/O:** the pointer, the DMA or the OS's paging (UNIFIED-PAGING.md), never a copy loop; read back
only the answer; sequential, mapped reads; write coalescing behind ring buffers, never on the request path; binary
frames on every wire.

**Scheduling and concurrency:** the act is a dependency graph and independent passes overlap (prefill during tools,
retrieval during perception); batch across minds where the measured cost says it pays; wake on events, never poll,
spin or hold a lock across an await; drop stale work instead of draining obsolete queues; hold the act-time target
by reshaping, never by refusing.

**Reuse:** one shared prefix held once across minds, never prefilled again (§6, "Shared prefixes across minds"); prefill only the appended tail;
content-addressed caches kept while predicted reuse beats recompute.

### 2.4 How a change proves itself

Frame time is act time. Every change posts, on a replay validator and on a live node: act latency (median and
p90), the stage it targets (prefill and decode tok/s, search latency, store op p50 and p99), memory (free,
compressed, swap, footprint) and output quality (recall@k, review outcome). A health line's label is not a
measurement.

## 3. Gates

A change to the engine reports both rates, before and after, on the live node:

| Gate | Target | Measured by |
|---|---|---|
| Delivered tokens per second over 900 s of real resident work, switches and waits included | at least 60 on the M5, 200 on the 5090, with per-resident progress reported | `Record` turn rows (§11) |
| Engine occupancy while any turn waits | `busy_permille` at least 950, no idle gap a step's inputs could have filled | `EngineSnapshot` (§11) |
| Prefill per act | equal to the appended tokens (§6) | the prefill decision probe |
| No ready mind past her bound | `Urgency::act_bound` (1 s for `Want` and `Urgent`) | the lane's records |

Two rates, never confused. The **wall-window rate** is output tokens delivered over the whole window's wall time:
prefill, switches, waits and idle count against it, and it is the gate. The **decode-only rate** is output tokens
over time in decode steps: the engine's speed for one mind at her depth (26-32 tok/s on the M5 at depth without the
MTP draft). So 60 needs batching, the draft and prefill overlapped with decode, not one mind alone.

## 4. Objects and ownership

| Object | Where | Owns |
|---|---|---|
| `PersonaEngine` | `continuum-persona-engine/src/engine.rs` | the engine's decode: a step of the active mind after the previous step landed, staging the next mind, the handoff once her fence lands |
| `Roles` | `pipeline/roles.rs` | which mind is active, staged and retiring, and the transitions between them; exactly one active, by construction; a refusal returns every owned value it received |
| `PersonaUnit` | `persona/unit.rs` | her parts as one value (blocks, token history, basis, learning, decode marks); the only constructor takes every part, so a move is whole by type |
| `MindId { persona, epoch }` | `persona/id.rs` | her identity; the fork's stamp is derived from it inside the tier only |
| `Tier`, `Fence`, `Execute` | `residency/{tier,fence,execute}.rs` | the native moves for her blocks under one contract for every memory; a move's completion, tied to the mind and direction; the decode a tier runs for the mind bound to its stream, taking her tokens, never a sequence id |
| `Footprint`, `Lifecycle` | `persona/{footprint,lifecycle}.rs` | what a node holds is the sum of its children; each owner suspends its own children |
| `protocol` | `protocol.rs` | the one seam between minds and the engine: typed commands in, typed events out |
| the scheduler and its driver | `continuum-engine/src/inference/backends/persona_scheduler.rs`, `.../driver.rs` | the in-process engine over one libllama context, created by `in_process_engine.rs`: the step loop (§5) |
| the lane's executor | `persona_scheduler/driver/lane.rs` | carries out the lane's choice and reports what happened (THE-LANE-ON-SAGE.md) |
| `EngineGeometry` | `persona_scheduler/geometry.rs` | what the context actually applied, named by engine incarnation (§8) |
| `PreservedMinds` | `persona_scheduler/preserve.rs` | what outlives a restart (§7) |
| `Emit`, `Record` | `persona_scheduler/{emit,record}.rs` | an answer's text and stops; every measurement of a step and a turn (§11) |

**The grid is one more tier.** A mind is a value her blocks travel with, so moving her to another node is a tier
move whose transfer crosses the network; its fence lands when the peer holds her blocks, and a refusal returns her
whole. Proposed: before that tier's shape is fixed, a replay covers a lost acknowledgement (the peer accepts her,
its ACK is lost, the sender retries, the old completion arrives after the stream was reused); the two nodes agree on
one owner of her decode, and a byte stream received alone never grants a second decode authority.

Proposed, the rest of the object map, each row deleting the copies it names: one `EngineConfig` (§8); `Emit`
owning an answer end to end, the backend's collector and its per-turn blocking spawn deleted, media joining the one
decode path as an extension of her activity; `Record` deriving every turn time from one span per step; the engine as
a `Lifecycle` node whose children are its minds; one owner each for prefill and for scheduling (`turn::plan` and
the driver's leftovers folded into the lane); then the lanes, `kv_page`, served windows and the media bypass
deleted (serving, grid and governor: Codex; engine planning, persona and spawner: Fable).

### 4.0 The tree, top down: every object, its parts and its verbs

Joel, 2026-12-04: "each core has the whole memory and it allocates to its persona, singular ... a cpu core with
context switches designed to be fast swaps. The activities are another layer for the persona itself ... their
mind able to sort of swap the same way as a core does with its persona"; "When you centralize its verbs you're
calling and they make your life easier by consistency making logic straightforward."

Every box is an `Object` (`continuum-sage/src/object.rs`; SAGE.md "Parents and parts"): it names itself and its
parts, held as fields, and gets `report`, `need`, `suspend`, `resume` and `describe` from the base, each calling
the same method on every part. A box with a worker is a `Component` as well. An object's own verbs are listed;
nothing reaches inside it another way.

```
Node                             the process: its bus, clock and the managers that read the tree (below)
├── Model                        one served model: weights, tokenizer, chat template, control tokens, sampling
│                                defaults, trained window, MTP head. Verbs: count(text), encode(text) -> tokens,
│                                channel_of(token), render(item) at the template's edges
├── Core                         one per engine (one on the M5). Holds the whole window and memory and gives them
│   │                            to the one persona on it, for her whole generation. Verbs: seat(persona), step
│   ├── Roles                    active, next, retiring: exactly one active by construction (exists)
│   └── Tier                     the native moves for her blocks (exists: UnifiedTier)
└── Persona (many)               one citizen. Verbs: attend(activity). Her need is her parts' needs folded
    ├── Mind                     her parts on her own bus (MIND-PARTS.md §3 is this subtree): senses, detectors,
    │                            appraisers, keepers (attention, memory, genome, agenda), actors, learners.
    │                            Memory, genes, agenda and self are HERS, never an activity's (THE-WHOLE-MIND §8)
    └── Activity (many)          one undertaking: a room, the same record as a Positron tab (§5.1). One is in
        │                        her attention; the rest stay whole. Verbs, the only way to her stream:
        │                        extend(items), think(ask) -> Generation, mark, rewind(mark), release
        ├── View                 what she perceives of it: an epoch of items, append-only (§6)
        │   └── Item (many)      one perceived thing with its forms: text, tokens, span bounds, embedding, the
        │                        KV block it sits in where shared. Each form made once, read by accessor
        ├── Stream               her execution state for it: a whole value, moved by pointer (exists: PersonaUnit)
        │   ├── blocks           her KV and recurrent state in the block layer (UNIFIED-PAGING.md)
        │   ├── tokens           the one copy of what the engine holds, with every mark and its checkpoint
        │   ├── genome           the genes her KV was computed under
        │   ├── learning         her lessons' rows and optimizer state for this stream
        │   └── decode           her tenure on the Core
        └── Generation (0..1)    the answer being decoded or just landed: its tokens as spans by channel
                                 (thinking, answer, call), split by control-token id where sampled; its end,
                                 typed; its measured times. It lands in the stream as a Generated span: never
                                 decoded to text for the engine, never encoded again
```

**The two switches are one mechanism.** The Core seating another persona and a persona attending another activity
both bind a `Stream` by pointer, both are prepared ahead by `readiness`, and both leave the one switched away from
whole in the `place` ledger. Only who chooses differs: the lane chooses the next persona; her attention (her own
choice, or her amygdala) chooses her next activity. A new activity's stream starts as a block copy of her head.

**Thinking is part of her mind, not text to parse** (Joel, 2026-12-04: "think could literally be part of her mind
itself ... outputted only when needed and unless you need to parse it, it could stay in embedding space
entirely"). A `Generation` knows its channels from the tokens that open and close them (`Model::channel_of`), so
her thinking stays in her stream as a span, her answer is decoded only for a reader (a room line, a person's
screen), and a call's arguments are decoded only for the hand that runs it. Nothing downstream scans text for
`<think>`, a tool envelope or another peer's voice; `not_speech`, the think-only sentinels and the stop scanners
on text are deleted as their callers move.

Where each fact of a `Generation` has its one owner (2026-12-05):

- **The channel tokens are `Model`'s.** The template already names them: upstream's chat render holds its thinking
  start and end tags and the grammar triggers that open a call (`common/chat.h`, `thinking_start_tag`,
  `thinking_end_tags`, `grammar_triggers`; a token trigger carries its id). `Model` turns them into ids once per
  template, and `channel_of(token)` reads that table; nothing matches the tags as text afterwards.
- **The spans are the `Generation`'s, classified as the ids stream.** Emit already hands each sampled id to its
  turn (`TokenEvent::Token`); the `Generation` folds each one into its current channel there, so the answer is never
  decoded whole and parsed back.
- **A call's arguments are its command's.** The command's params schema builds the grammar that constrains her
  arguments in the call channel and is the same schema the dispatch check accepts, so arguments are valid by
  construction and decoded once, for the hand that runs them (MIND-PARTS §8b, Hands).
- **A span nobody reads is never decoded; what the engine holds is never encoded again** (Joel, 2026-12-05: "skip
  over sections that don't need encoding or decoding"). Her thinking stays ids unless a reader (the glass box) asks;
  her generated span enters her stream as ids. During generation the same holds: Emit decodes every sampled id to
  piece bytes today only to watch text stops, and with channels and stops by id that per-token decode goes away.
- **A malformed call is not an outcome to describe in text.** Under the schema's grammar it cannot be sampled; a
  call cut by the output limit is the `Generation`'s typed end, never a sentinel note.

**Managers read the tree and call its verbs; none keeps its own picture.**

| Manager | Reads from the tree | Calls |
|---|---|---|
| Memory (`place`) | every row of `report`: where, how much, how it varies, its ways and their measured cost | `shrink`, `grow` on the holder (the next addition to the base) |
| Lane | each persona's folded `need`, her wait, her readiness | `Core::seat` between generations |
| Attention (hers) | each activity's salience and what waits in it | `Persona::attend` |
| Readiness | the lane's horizon and each activity's pending items | `Activity::extend` ahead of her turn; the pager's move |
| Lifecycle | nothing: it is the walk | `suspend`, `resume` on the node |
| Measurement | each `Generation`'s times and each switch | nothing |

**A model is one object, so changing it is one object's difference.** Template, control tokens, sampling and
token density have one owner; a candidate (Inkling 2 Mini's loop and MTP head, Cormac's line) is a second `Model`
measured on the same replay, and an optimization loop written against `Model`'s verbs runs on any of them.

**The order, by measured loss (the M5, 2026-12-04, 70 minutes at c675a0dabe: 28 rewinds re-prefilled 258,918
tokens in 231 s; decode 35-46 tok/s with about a third of it off the GPU; the Core idle 42% of the window).**
Each step moves the live path onto an object above and deletes what the "As built" table names; each is proven on
a replay of that window before it reaches a resident.

1. The base (`Object`): done, 7fc01d93d3.
2. `Stream` on the base, entered only by `protocol::Command` for one resident activity; her turn lands as a
   Generated span (§4.1 steps 1-2). Gate: no act starts as a rewind; tokens prefilled equal tokens appended.
3. `Persona` and `Activity` as objects owning their mind, views and streams; the lifecycle walk replaces the four
   restart writers (MIND-PARTS §10 step 2). Gate: zero tokens re-prefilled on the first act after a restart.
4. `Generation` and `Model`: channels by token id, sampling and counting in one place. Gate: tokenizer calls per
   act equal items arriving; decode at or above 50 tok/s at each depth, with the CPU share of a step measured.
5. `shrink` and `grow` in the base; streams and minds are holders in `place` (§7). Deletes window grants, lane
   permits and the kernel's separate consumer contract. With Codex: serving and the lane are theirs.
6. `readiness` leaves for her prompt and her next activity (THE-LANE-ON-SAGE.md). Gate: Core busy at or above
   950 permille while any turn waits.
7. The rest of her mind as parts (MIND-PARTS §10 steps 3-6); a Positron tab and an `Activity` as one record.

**As built, 2026-12-04** (checked against code at f20838d37b by reading constructors and callers; the rule is
SAGE.md "Parents and parts"). The Core is solid: `PersonaEngine`, `Roles` with one active unit by construction, the
pointer swap in `UnifiedTier`, `PersonaUnit` as a whole value per stream. What the live path goes around:

| Designed object | In code today | What moving onto it deletes |
|---|---|---|
| Persona, one object owning her mind and her streams | none: `PersonaContext`, `PersonaSlot`, `PersonaCognition`, two workspace cycles and her units sit in separate global tables; 68 or more process-wide tables are keyed by persona id | the tables; the mind cycle built beside the live cycle |
| Activity, the same object as a Positron tab | none: `ActivityId(room)` in the mind, a stream uuid typed `PersonaId` in the engine (`mind_room::Stream::of`: one for each room of hers since 2026-12-25), `NavTab.id: String` in Positron | `Stream::of`; the three keyings |
| The seam, `protocol::Command`/`Event` | defined, no caller; her prompt crosses as text with a uuid | `HeldViews`, `generated_turn::Turns`, the prompt-prefix statics, re-tokenizing what the engine holds |
| `Lifecycle` from the node down | `suspend` only, leaf implementations in tests only; stop and resume hand-written in the driver; four writers, four formats, four triggers at restart | `Driver::suspend`/`preserve`/`resume`, `save_volatile`, `mind-state.json` and the demand files as separate writers |
| Her unit's learning part | the unit type `()`; state in `Driver.learning` and a custody static | the side state |
| `place`: streams and minds as `Resident` holders | `PlacerCore` live in the kernel ledger; the `Placer` component, `Composite` and every `Resident` implementor are test-only | window grants, lane permits, the planner's lanes (§7) |
| `readiness` and the lane's horizon | parent and pager leaf start only in tests; `Horizon` is published and nothing reads it; the need registry has no writer | `await_wake`, the own-time wake, rendering her prompt inside her turn |
| One lane decision | live, beside a second admission (static `LANES`), `slice::Slicer`, `NextPolicy` and a learning gate in the driver | each of those |
| Model: template, sampling, trained window, token density | three backend fields, nine sampling structs, three config structs, six token estimators in three units | the estimators and copies; `EngineConfig` (§8) is this object's configuration |
| Generation: her answer as spans by channel | the ids are decoded whole once (`llama_cpp_backend::answer_text`), the template's PEG parser reads that text back (`chat_turn::parse_turn`), the result crosses as JSON into serde and `native_tool_calls::assemble`; `openai_adapter/stream.rs` `extract_reasoning` matches `<think>` as text; `continuum-tool-protocol`'s parser (~2,250 lines) lifts calls out of prose; reported-note sentinels describe malformed calls | `parse_turn` and `ParsedMessage` for our engine, `extract_reasoning`, the text lifters, the sentinels |
| Her mind's parts as `MindPart`s (MIND-PARTS §3) | seven are (Senses, Thread, Digest, three detectors, Settle in shadow); deliberation, recall, genome slot, working memory, attention, hands, learner and dreams are faculties, registries, node components or a `BrainRegion` | the registries; `BrainRegion`; the second settle |

Speed is the reason for each row (Joel: "speed and throughput are EVERYTHING"): the seam and `Lifecycle` rows are
what made a restart cost Atlas 126,086 re-prefilled tokens and 506 s; the `readiness` row is her prompt composed
before her turn instead of inside it; the Model row is no text re-tokenized. The order is §4.1's, with MIND-PARTS §10.

### 4.1 The resident path is the protocol: each fact has one owner, nothing is encoded twice

**Proposed (Joel, 2026-12-02: "Why would you encode and then decode the same thing? It's like digging a hole and
filling it up"; "we need architecture and objects for sage").**

**Why.** The engine side is objects (`PersonaEngine` over `PersonaUnit<Blocks, History, Basis, ..>`, keyed per
stream), but the mind side still talks to it as an HTTP client: every act renders her whole view to `ChatMessage`
strings, serializes the request to OpenAI JSON, renders it through the Jinja template to one string, and the engine
tokenizes that string and has `History::reuse` compare the result against the tokens it already holds to rediscover
where her new input starts. Everything that comparison misses is KV computed again. Receipts, the M5 2026-12-02:
- after every restart her first act was `Restart(Diverged)`, 0 tokens reused (18:13:39, 18:33:45, 18:34:53, 18:35:35:
  11.6k-12.5k tokens each): her preserved stream was fine, but her view rendered to different bytes;
- `Rewind` to her last checkpoint, then her own generation and the tail prefilled again (18:22:40: 23,403 of 164,413
  tokens recomputed; on this hybrid model state rewinds only to a checkpoint), because her turn came back as text;
- three second owners of her tokens were added to patch this (`HeldViews` strand, `generated_turn` turns,
  `ContinuationLost` and a receipt gate that refused 32 of her acts, 18:43-19:00Z). Each was a patch on the text
  path; this section replaces all three.

**The objects: nothing new where SAGE has the owner** (Joel, 2026-12-02: "systems that can efficiently divide and
allocate resources centrally and in streams with tree priority determined predicted ... Not a bunch of separate copies
of the same logic for anything EVER"). Each row names the one owner; the live path is moved onto it, never beside it.

| Role | The one owner (exists) | Live today (2026-12-02) | What this section changes |
|---|---|---|---|
| A stream: one activity of one mind, its blocks, tokens, checkpoints, basis | `PersonaUnit` with `History` (`continuum-persona-engine`, the driver's `Mind`) | yes, keyed per stream | `History` becomes the only copy of her tokens; `HeldViews` and `generated_turn` are deleted |
| Allocation of everything finite: KV bytes on each tier, minds awake, the model hot | `continuum_sage::place` (one claim law, the `Placer`), folded through `place::composite` (a mind over her streams, the Core over its minds, the node over its engines; one flexbox grows and shrinks by priority) | in the kernel's resource ledger, not under the engine's streams | each stream is a `Resident` holder in that tree; no engine-side seat count, pool or second ledger |
| Priority: who needs the Core next, predicted | the lane's `decide` case (`decide/cases/lane`, history and conditional remainder) over the need each mind's parts publish, with `readiness`'s `Horizon` (who may step soon) | the lane case is live; priority is per mind, sliced step by step | priority is per stream (her activity's temperature), and the horizon is the prediction readiness works ahead of |
| Getting a stream ready while the Core steps | `continuum_sage::readiness` (`Readies` leaves: KV hot, genes attached, new tail encoded, graph built) | one use in `driver/residents.rs` | encoding her new blocks is a `Readies` leaf: done before she is chosen, never in her turn |
| One dispatch per step: the lead stream and other streams' decode rows composed | `continuum_sage::frame` (draw list of `Units` leaves, `fit` per entry) | not called by the driver | the driver executes the frame: ready streams decode in one batch when the cost model says so |
| An item's encoded form: tokens and span bounds, once per content hash | the codec's item (`continuum-context`, keyed by `ElementId` and content hash) | text only | the item carries its tokens (§6 "An item carries its form"); no separate cache |
| The seam | `protocol::Command` / `Event` | defined, unused | the mind sends `Extend`/`Think`/`Mark`/`Rewind` per activity |

**The flow of one act.**
1. A source's change (a line in a room, a tool result, a card move) is encoded once where it enters, by a `readiness`
   leaf, into the codec item's tokens and span bounds, before any act asks for it.
2. Her view of that activity (the codec's `View`, held by her deliberation part) appends the items and sends `Extend { activity, spans }`: only
   what the engine does not hold. The engine prefills it as soon as the lane schedules the stream, during her tool
   calls and while other minds decode.
3. Her act is `Think { activity, answer, .. }`. The tokens she decodes are pushed into the stream's `History` as
   they are sampled; `Emit` streams them to her as tokens, and text is decoded only for a reader that needs it (a room
   line, a person's screen, a tool's arguments).
4. Her tool's result is the next `Extend` on that activity, whenever it arrives. Her next `Think` continues from the
   end: no comparison, no rewind, nothing she generated is ever encoded again.
5. A rewrite she chooses (a new epoch: a basis change, a turnover, a revocation) is `Rewind { to: mark }` then
   `Extend`, an explicit command naming its cost, never a divergence discovered by comparing text.

**Restart.** The `Placer` pages each stream out through the block layer (UNIFIED-PAGING) as raw blocks with its
`History` and marks; her view keeps its items and the mark the engine held. Restarting pages the
blocks in, and her context resumes at that mark: zero prefill, by construction rather than by matching bytes.

**What it deletes, each when its replacement passes the gates below:** `HeldViews` (`held_view.rs`); `PromptText`
`Whole`/`After`; the resident use of `render_chat_turn` and the OpenAI JSON request (they remain only behind the
driver gateway for external clients, line 16); `History::reuse` as a comparison of whole prompts (a rewind is a
command); `generated_turn.rs`, `ContinuationLost`, `DispatchTerms::after` and the receipt pairing gate; the faculty's
whole-prompt `TextGenerationRequest` for residents.

**Order, each step onto the existing owner and deleting what it replaces.** (1) the codec's item carries its tokens,
encoded by a `readiness` leaf, proven on the replay for tool results; (2) the driver applies `protocol::Command` for one
resident activity, `History` the one copy of her tokens (deletes `HeldViews`, `generated_turn`, `ContinuationLost`, the
receipt gate); (3) the driver executes `sage::frame` (batched decode rows) chosen by the lane case per stream;
(4) streams as `place::composite` residents, restart paging them through the block layer at her mark; (5) every source
on encoded items, then the resident text path deleted.

**Seam conditions (Codex on 4c26becafa):** an `Extend` carries the stream's typed identity and the mark it expects to
append after; the engine acknowledges a mark only once the work behind it completed, and accounts that work against the
existing resource owner; a stale or duplicate `Extend` (a cancel, then a retry) never appends twice; a rewind or an
eviction invalidates work queued for the old generation; the acknowledged mark is persisted with its exact native
snapshot, with a test of an interrupted publication; external drivers' text is translated at the gateway's ingress, and
resident commands enter directly. Step (3) also measures per-stream useful tokens per grant and resident completions
(the 5090 2026-12-02: 133 swaps in 23.52 s of Core, zero resident completions in 900 s).

**The engine's half is [THE-FORK-ON-SAGE.md](THE-FORK-ON-SAGE.md):** the fork's C++ on SAGE's rules and names
(components on one worker set, completions as events, a double-buffered frame of every ready stream, sampling on the
device, one unified KV pool, her tokens in `llama_persona_tokens`), with the failures it removes and its plan.

**Hard limits (Joel, 2026-12-02), every node:** ONE model on the one Core, never concurrent models; a mind's decode at
50 tok/s or more, below it is an emergency (the M5 2026-12-02 18:23-18:35Z: 22-40 tok/s); any wait over one second
(a queue, a gap between her steps, a gap between her inferences) is a failure (the same turns: service gaps of 2.0-6.8 s).

**Gates (measured on the M5 against 2026-12-02's receipts):** tokens prefilled per act equal to the tokens appended
(today Rewind recomputes 23k); zero prefill on the first act after a restart (today 11.6k-12.5k); tokenizer calls per
act equal to items arriving; no text rendered for the engine on the resident path; wait between her inferences near
zero when no other mind is stepping.

## 5. The step loop

The engine is an object you submit to, and its thread is a step loop. It never serves a whole turn in one call:
each step advances the mind (or the batch) the lane chose by one unit, a prefill chunk the whole batch (bound
decoders riding it) or a decoded token, so no mind waits out another's whole prompt (before the lane, turns waited 300-360 s behind each
other's prefills, and a five-seat pool paged 4,191 times in 15 minutes).

- **Who steps** is the lane's decision at every step boundary (THE-LANE-ON-SAGE.md); the driver only executes it
  and reports each switch, step, turn end and residency into the lane's history.
- **Nothing on the engine thread waits.** Everything else is a SAGE stage on its own worker (`continuum_sage::Stage`,
  CBAR's `QueueThread<T>`): **Emit** turns tokens into text, streams them to the caller and watches for stop
  sequences, and a stop it sees or a caller that hung up raises the answer's cancel flag, read at the next step
  without a lock; **Record** merges each step's span into busy windows, publishes the `EngineSnapshot` and writes each
  turn's row. Each stage's worker is its one lifecycle owner, joined after the driver exits.
- **The protocol** (`protocol.rs`): a mind runs many activities (a card, a conversation, a review, her own
  reflection), and her identity and memory are the prefix they share. A command is sent and the sender goes on; its
  outcome is an event the interested stage reacts to; a tool's result extends the activity that called it whenever
  it arrives. Commands to one activity apply in order; activities interleave as the lane decides.
- **A lock only guards an enqueue.** A permit or lock held across IO, compute or another wait serializes everything
  behind it.
- **Proposed: overlap.** The next mind's switch, her tokens and her graph are prepared while the current step runs,
  and her new tail is prefilled while she is in a tool. Gate: GPU idle between steps near zero (§3).

**A step that never ends is heard from outside the thread.** A device call that never returns refuses nothing, so the
engine's state stays Ready (the M5, 2026-12-17: hours, with no alarm). The thread says what it is doing and since when
on `engine/work` (`persona_scheduler/busy.rs`); the `engine-overrun` component probes `persona.engine.overrun` once that
outlasts the longest finished piece of its kind, and again each time it doubles; `health-check` answers with the same
reading. No limit is chosen. It stops nothing: an engine recreated beside a stuck one would load the model twice.
Before any work has finished nothing is judged, and `health-check` still says what it is on and for how long.

### 5.1 A mind's activities: one mind, a stream per activity, nothing severed

Joel, 2026-12-01: "a mind needs to have a context awareness of all activities simultaneously … you don't want the
Severance for minds across activities"; "object oriented design … extensible to anything"; ids are UUIDv7.

**Why.** On the M5 (2026-12-01 04:00-04:09Z) a turn in her mind room ran on a second cycle with its own working memory
and view (PRIVACY-OF-THOUGHT §4), every other room on her live cycle, and the engine keyed both by her persona: two
views on one stream. Each move between them diverged at the end of her shared prefix (9,712-9,713 tokens) and
prefilled the rest, 75k-131k tokens a move, 365k in nine minutes. Keying the engine by stream (82cab581a9, a step) took
every divergence after it to a tail of 231-660 tokens. It also showed what is still wrong: her private thinking and
her acting are two memories that do not know each other.

**The object.** An `Activity` (protocol.rs) is one stream of a mind's thinking, and every activity is a room she is in:
a card's room, a conversation, a review, a game, a course, her own reflection. Its id is the room's id, so airc's
identity is continuum's. Her mind room is a room too (local, never published); its id is a UUIDv7 minted once and kept
in her home, like every id we mint, not derived from a namespace. Nothing about an activity is special-cased by kind: a
new kind of activity is a new room.

**The shape.**
- *One mind.* One working memory, one history (THE-WHOLE-MIND §7, `continuum_context::perceived`): every activity's
  events append to it in causal order.
- *A shared head, a tail per activity.* Her identity, her memory and her awareness of all her activities (what each is
  on, loudest first) are the head every activity's view begins with. Each activity's view is that head and its own
  tail. So she always knows what she is doing elsewhere; no activity is a severed self.
- *Privacy is per entry.* An entry made in her mind room is `Visibility::Private`: it is in her own view where her
  rules allow, and projected away for any other reader (a capture, a peer, a training row). The sinks of
  PRIVACY-OF-THOUGHT §4 gate on the entry's visibility; no second cycle or second memory is needed to keep it.
- *The engine keeps a stream per activity.* A turn names its activity; the engine keys her blocks, held view,
  preserved files and lane step by it. Switching activity binds that activity's stream by pointer (a switch between
  minds is the same move). A new activity's stream starts as a block clone of her head (a copy-on-write clone where the
  storage allows), never a prefill of it. Parked streams page through the one block layer (UNIFIED-PAGING.md).
- *Learning stays hers.* Rows are labelled on her own turns; a private entry is never a training row without her
  consent (PRIVACY-OF-THOUGHT §5).

**Steps, each run live on a node and measured before it is shared.** Measure: re-prefilled tokens per activity
switch (gate: no more than the switched-to activity's own new tail), and her view's head identical across activities.
1. A turn names its activity; the engine keys by it. Built 2026-12-25 on today's key: her act's request names her
   activity's room and `continuum_base::mind_room::Stream::of` gives each room of hers its own stream
   (THE-WHOLE-MIND §7, "The engine cut"); the typed `ActivityId` across the seam is step 5's.
2. Her mind room's id is a minted UUIDv7 kept in her home; `mind_room_id`'s namespace derivation goes.
3. One working memory: her mind room's turns run on her one cycle; entries carry visibility; the mind cycle goes.
4. A view per activity over the shared head; a new activity's stream is a clone of her head's blocks.
5. The live path moves onto `protocol::Command` (`Extend`/`Think` per activity), and the whole-prompt request goes.

## 6. A mind's context

A mind's context has one codec, the `continuum-context` crate, built like a video
codec over mipmaps. It owns what a mind perceives, in what order, at what level of
detail, and when any of it is rewritten. No layer and no faculty re-implements any
of that. This section is the design; each rule is marked **Built** (with the code
that implements it) or **Proposed** (designed, not in the tree).

Why one owner: Aiko read one 51,827-char file whole 9 times in 43 acts, because three
owners each decided a piece of what she saw (working memory collapsed results against
its own share, a hand table set the restart order, the view's start stopped keeping
items whole at the first one too large). Every incident had been fixed where it
happened, so the next one appeared somewhere else.

### The governing law: a context is a FIFO

An engine reuses a prompt up to the first token that differs from the last one and
recomputes everything after it. So the nature of an LLM decides the memory
architecture: every rule below follows from where a change lands.

1. **Order by stability.** An immutable head (identity, tools, policy), an append-only
   middle (her history, results, what reached her rooms), and a tail that alone may
   change (this act's facts, the clock, the newest result). Whatever can change sits
   after everything that cannot.
   The head is held as the TEXT that was sent, not as the choices it was rendered from: a build that rewords a tool
   or adds a parameter sends the old text until the head's next epoch, and the change is one appended block
   (`SentHead`, 2026-12-17: one optional parameter had made five minds re-read 1.05M tokens).
   It is held PER STREAM, with the view it heads (`ActivityHeads` in her working memory, `prompt::Heads` in the
   faculty, card 0ca40589): each activity of a mind is its own engine stream, whose saved state begins with the head
   text that stream was last sent. One head kept for the whole mind made a head turned in one activity the head of
   every activity, and a stream laid under the earlier text re-read whole (the M5, 2026-12-28 on 55f52d15ce: one
   stream held 501,246 tokens, shared 2,252 and rewrote 498,994, about 23 minutes of the Core, while 20 other
   streams reused what they held). Each act says how its head came to be sent (`head` on `delib.prompt.seams`:
   Kept, Began, Adopted), so an engine divergence at the head joins to its cause per stream.
2. **Never re-place what exists.** An item already sent stays where it was sent. Moving
   it, reordering it, or re-rendering it in new words re-sends everything behind it.
3. **Page by position.** The head is one copy shared by every mind; the middle is cold
   and pages to RAM and disk; the tail is hot and stays in VRAM.
4. **Collapse only the oldest end, and only at a restart.** A collapse anywhere else
   rewrites what follows it. Her newest end is never clipped, with one exception: when
   her newest arrival alone exceeds what her window leaves it, it arrives at its
   summary (or first page) with a handle she can expand, never dropped and never cut
   without a way to read on (invariant 2 below).
5. **One health number: re-processed tokens per act against appended tokens.** Healthy
   is about 1:1. Every change to what a mind perceives reports it before and after.

At 12:1 (Aris, 12-13k tokens re-prefilled while about 1k was appended, because a drive's
room updates were re-placed below every act) the engine spends most of each act
re-reading and four residents saturate it; at 1:1 the same machine seats many minds.
Engine memory work (a fixed-size recurrent state per mind, one shared head state) is
measured against the clean 1:1 baseline, never against a feed that breaks rule 2.

**Built.** Rules 1, 2 and 4 are enforced by the view: `Epoch`
(`continuum-context/src/epoch.rs`) only appends, `View::turn_over` and `View::start`
(`view.rs`) are the only places a block is rewritten, and the allocation
(`allocation.rs`, `allocation/newest.rs`) never cuts the newest end. Rule 5 is
`View::appended_per_act` plus the per-start `Start` receipt (`view.rs`). Rule 3 is
carried by the engine's per-mind KV files and checkpoints (§7), not by the
codec. The ratchets in `core/source-hygiene/src/context_codec.rs` fail any change that
adds a way around rules 1 and 2 (see "How to add a layer").

### One codec for every layer

Every layer a mind or a human perceives is a positron layer, and every positron layer
is a context `Source`. The contract:

- **Keyed items, never one block.** Each item has a stable key naming its whole
  subject (one result, one open file, one card, one roster per room). Within an epoch
  a change appends that item's new version; nothing earlier is rewritten.
- **Levels of detail on every item:** `full`, `summary` (an outline, a digest, a
  thumbnail: a mipmap level) and `pointer`. A pointer is an expand handle that a
  command resolves back to `full`. An item whose pointer cannot be expanded is a
  defect, not a level. Two more levels exist for specific arrivals: `Repeat` (an
  unchanged observation she already holds whole) and `Page` (her newest result's first
  page, cut to the room its allocation left, naming how to read on).
- **A fold below the pointer** (`Source::fold`): the contiguous oldest run of a
  source's items as one block naming its range and count, O(1) in the run, never a
  list of ids. The source's floor is that block, not the sum of its pointers, so a
  floor does not grow with every act she takes (Aris had about 95 pointers at about 190
  chars before anything whole fit). The fold is fixed at its start; folded items never
  arrive mid-epoch; a later start restores them only for a rise to summary or whole.
  A fold, like a pointer, must name how one of its items reopens (her acts:
  `tool/output` with `act`). `fold` has no default: a source states its decision.
- **A level her cache decision lowered never rises in place** (`view/lowered.rs`). The
  priced decision lowers an item because holding it costs her more than reading it
  again; that level is a ceiling for every start after it, a restored view included.
  A start with room would otherwise render the item whole where it stood, and
  everything behind it is read again (IntelMac, 2026-12-27: lowered 12:26Z, raised
  13:18Z by a `sized` turnover, 57 items, 24.8k tokens, 28 minutes, lowered again
  17:52Z). The item rises only when she reopens it, and then it arrives whole at her
  tail. An item a start collapsed only for want of room is not under this ceiling: a
  start with room still gives it back.
- **Admission instead of turnovers.** An arrival that does not fit is admitted at the
  level the room allows (`View::readmit`), so overflow does not cost a re-prefill.
- **Collapse only at a start, oldest first.** Between starts the view only appends.
- **Restart order is measured per mind** (`Motion`), never labelled.
- **The same items for humans and minds.** A human renderer and a mind's view consume
  one layer at the level each can afford.

**Built:** `Source` and `Item` (`continuum-context/src/source.rs`), `Level`
(`level.rs`), `Source::fold` (`source.rs`), `View::readmit`
(`view.rs`), `Motion` (`motion.rs`), `Epoch` (`epoch.rs`), `allot` (`view/allot.rs`),
the one allocator `flex_allocate` (`flex.rs`) and the act's one allocation
(`allocation.rs`).

**The view decides its own advance; the price only prices (proposed, 2026-12-05).** Whether her view keeps
appending, admits an arrival smaller, or starts over and how deep, is the view's decision about its own epoch, and today
four owners make it from three pictures of the view:
- the time price releases her view past its measured contexts (`allocation/priced.rs`, the release branch);
- the act's allocation protects a held basis it is handed as each view claim's `min` (`prompt/epoch.rs` `view_claims`);
- the faculty compares a second estimate of the rendered view against the grant (`prompt/epoch.rs` `fit_view`,
  `turnover_due`, `admit_view`, `turn_over_view_with`) and sizes the start (`start_grants`, `depth_grant`); its fifth
  site, the restore check, is deleted (2026-12-24, below);
- the depth chooser picks what a start keeps (`depth.rs`).

Receipts, the M5 2026-12-05: nine turnovers re-prefilled 320k tokens in 25 minutes (01:42-02:07Z); after the price's
release wall was removed (eb1f5066e1), seven more in 15 minutes under a priced hold, Aiko's window 31,044 held with her
view at 32,507 and `view/actions` granted 9,927 of 28,950 (02:48:44Z). The pieces disagree because none owns the view.

The owners:
- **`View` owns its advance.** It measures itself in one unit, its own cost estimate, for what it holds (`held`), what
  this act appends, and what it claims, so "view against grant" never compares two estimates. Given the act's grant it
  answers one typed `Advance { Keep, Admit, Start(depth) }` and carries it out. The decision is a SAGE `decide` use case,
  `continuum_sage::decide::cases::start`, beside lane, residency and placement:
  - situation: what the view holds resident, its growth per act, the grant and the room, her act-time lines and their
    measured range, each collapsible run (`depth::Collapsible`);
  - envelope: never collapses her newest or her work in hand (codec invariant 2); `Keep` is admissible only when this
    act's appends fit;
  - policy (by name, replayable): one smooth cost over the acts a choice buys, a start's one re-prefill and its expected
    re-reads against the smaller acts it buys until her growth refills the gap;
  - outcome: tokens re-prefilled and seconds per act until the next start.
- **The price prices, never releases.** Her view's held basis is resident in every plan it chooses; whether to give
  that basis up is the view's `Start`, priced by the same act-time lines.
- **The faculty supplies and renders.** It hands the view its sources and the act's plan and renders what the view
  answers; `turnover_due`, `start_grants`, `depth_grant` and `admit_view` leave `prompt/epoch.rs`.

Order: the probe of each claim's grant, min and max (7d3641969e) names where the held basis was lost; the `Advance`
object and `cases::start` land in `continuum-context` with the faculty moved onto them and the four sites deleted;
validated on the replay (card 88f4b2c1) and then a live window against 01:42-02:07Z.

**Her working memory is a cache: holding has a price, so what she stopped using is evicted** (Joel, 2026-12-13:
"Every personas mind must optimize its own rag or it's going to fall apart... a cluttered mind is gonna fall apart";
"it is her working memory, causal chained, so many cache concepts and collapses of less relevant parts, expandable by
her own mind automatically or by tool ideally, same approach for all"). The advance priced a start only against
turnover misses (`depth`: `miss(S) = g (S - C) / (W - S)`), and took one only on overflow or when it was free. Holding
cost nothing but the window wall, so on a 1M window nothing was ever evicted. Receipts, the M5 2026-12-13 (saved views,
`volatile.json`): Aiko's #general view held 2.39M chars, 68% her `tail`, of which ONE `code/github/pr-checks` result was
1,497,977 chars (~400k tokens) kept whole 25 acts after she read it; 2f50b223's #general view was 47% `room-wall`;
decode at 600k+ context ran 7.5 tok/s against 40 shallow.

One object, one decision, one cost (Joel, 2026-12-13: "Importance of consistency in objects not random functions, like
we did cache and not so scattered. Cache might be fighting too if they're not working together"). Five deciders
priced a mind's context from five pictures: `priced::hold` (window tokens), `View::readmit` (half the view's room),
`depth::choose` (turnover misses), `turnover_due` (overflow), and SAGE `cases::residency` (block bytes). They fight:
admission takes a 400k result whole and the next start collapses it (one re-prefill for nothing); the price grows her
window a step while a start shrinks it; residency keeps warm the KV of a context the view is about to rebuild.

- **Her working memory is one object, `View`.** Each act it publishes one typed situation, `cases::start::Situation`:
  every held item and this act's arrivals in order, each with its tokens, its collapsed size (summary, else pointer),
  its age and measured re-read hazard (`rereads`), whether it is protected (her newest, her work in hand), and whether
  it is already sent. A sent item's change re-prefills everything after it; an unsent arrival's costs nothing.
- **One decision, `continuum_sage::decide::cases::start`**, beside lane and residency. Its action is `Keep` or
  `Collapse { from }`: collapse every collapsible item at or after slot `from` that is worth it. Admission is the same
  action on unsent arrivals (no suffix cost), eviction on sent ones. Envelope: protected items are never collapsed, and
  a view over what she may hold admits only actions that bring it under. Constraint: her newest whole. Outcome: the act
  seconds, the tokens re-prefilled and the re-reads that followed, recorded so the policy learns and replays.
- **One cost per mind, `price::ActTime`.** The default policy (`priced`) prices in prefill tokens: holding an item costs
  `seconds_per_token / prefill` of its size every act; collapsing it costs its hazard times its whole every act, plus
  once the tokens re-prefilled after `from`. Unpriced or unmeasured, the policy is `Keep` except on overflow (the rules
  before this).
- **A re-lay is taken once holding can have paid for it, never on a predicted life (2026-12-24).** One re-prefill now
  against a little every act, for a number of acts nobody knows, is renting against buying: buy once the rent paid
  comes to the price. A cut is worth what it saves her each act, over the acts she has held her view as it was last
  laid down (her one clock, `rereads`: everything a re-lay frees she has held since then at most), less its one
  re-prefill; the cut worth the most is taken, and `Keep` while none is worth anything. The horizon before this was her
  last closed epoch's length, one sample. Receipts, the M5 2026-12-24 (d937b73ac9, `delib.view.cache`): Aiko
  22:45:45Z, 65,822 tokens re-prefilled to free 24,670 at 0.0243 a held token an act, 38 minutes after her last
  collapse, read as paying over 2,384 acts (it can have paid after 110); Aris 21:50:53Z, 15,623 to free 3,602 at 0.0103
  over 447 (after 422); 22:53:45Z, 7,207 to free 14,398 one act after a collapse (after 33). A cut that has paid
  within the acts she already held her view is still taken at her next act: 187,705 freed for 7,115 (22:52:10Z) and
  341,880 for 61,502 (Aiko 22:07:23Z) each pay after 4 to 5 acts. What the re-lay lays down again goes as low as it is
  worth in the same decision at no further cost, so nothing is left for her next act to lower.
- **A view says what the engine holds of it, and every reader takes it from the view.** One stream holds one prompt,
  and each room of a mind continues a stream of its own (`mind_room::Stream::of`, 2026-12-25), so what the engine holds
  of a view is what that view's last prompt carried: no other view can replace it. Two readers take it from the view
  (`View::held_total`, `Standing::Sent`): the window price, which holds what is resident because it costs no prefill,
  and the cache decision, which prices a cut's re-prefill from what is held. While every open room of a mind shared
  one stream both were wrong (Benchy, the M5, 2026-12-24 22:55:33Z: a window held at 192,904 tokens and 265 predicted
  seconds an act for a view the engine shared 9,739 tokens of; four of that day's ten collapses priced a re-prefill
  that was free), and the record that corrected them (`View::displaced_by`) went with the sharing. Every act names
  what the engine holds of her view going in (`delib.view.advance`: `held_events` of `events`).
- **Who keeps what:** `priced::hold` prices her act's window and never decides her view; `depth`, `readmit`'s
  threshold, `turnover_due` and `eviction_pays` become the `priced` policy and leave; the faculty renders what the view
  answers. Residency and prefetch read the same `ActTime` for her, so the KV cache and the context cache price one
  mind's memory with one number.
- **Expansion is the same cache in reverse:** a collapsed item she asks for again arrives whole (automatic, a counted
  re-read that raises its hazard so it is kept longer), and its pointer reopens it by its key (her tool). A view that
  fits is never started over to give a collapsed item back: the start her growth forces gives each item the most that
  fits then. The check that started her over early on a predicted overflow is deleted (2026-12-24): Atlas, the M5,
  21:16:57Z, view 155,173 of 181,901 granted, one act's append measured at 96,862 chars, re-prefilled 54,701 tokens to
  restore 1,195 chars.

#### Her work in hand: what no decision lowers

**Built.** Her work in hand is data her sources mark on their items (`Item::in_hand`), read off state her memory
already keeps (`working_memory/in_hand.rs`, `InHand`): the read of each file she is editing where her hands stand, and
her own note on what each edit did. A start keeps those whole beside her newest (`view/allot.rs`), and the cache
decision never collapses them (`cases::start`, `protected`). It is never a separate allowance: each is charged to its
source's grant like any item.

**Why a view well under its window is still collapsed.** Holding has a price per act (above), so the decision cuts
when the cut has paid, wherever the wall is. The M5, 2026-12-28, 5e8913d956, all three collapses of 10:51-12:03Z
(`delib.view.cache`):

| When | Held of allowed (tokens) | Freed | Re-prefilled | Price per held token an act | Predicted to pay after | Held as laid |
|---|---|---|---|---|---|---|
| 11:07:42Z | 58,081 of 59,120 | 37,591 | 14,956 | 0.00719 | 55 acts | 112 acts |
| 11:18:31Z | 476,052 of 481,628 | 352,080 | 59,454 | 0.00507 | 33 acts | 84 acts |
| 11:35:19Z | 416,146 of 843,311 | 375,211 | 26,329 | 0.01004 | 7 acts | 144 acts |

The third is the case in question: 49 pct of what she was allowed, and by the decision's own prices the cut had paid
twenty times over. That is the rule working as designed. Two limits on what the table shows: "pays after" is the
decision's estimate (re-prefilled / (freed x price)), counted over acts already taken, and the price is in tokens only.
What a cut really saved is known from the acts after it, and what it cost her includes the acts she spends finding
again what it lowered; neither is measured here (the validator below counts the second). What the rule does not yet
know is one kind of work in hand.

**Proposed (2026-12-28, with Cormac and Codex): the newest note on a card she holds is in hand.** A mind who holds a
card writes notes on it as she goes (`work/note`): where she is, what she ruled out, what is next. That note is her own
statement of her work in progress, and nothing else in her view says it; lowered to a summary, she reads the card again
and starts the step over (the same loss as the "item 4 is done" note of 2026-11-14 that `InHand::notes` was built for,
on a card instead of a file).

- **The fact and its owner.** `InHand` gains her held notes: for each card she holds now, the newest note of hers that
  LANDED on it during her present tenure of the card. One item per held card, so the protected set grows with the cards
  she holds and never with her acts.
- **A note is one that landed, in the board's order.** An act that is a note on a card records its typed subject when
  it completes: the card, the claim it was made under, and the identity and place the board gave the committed note
  (from the command's result, never from what was asked). A refused `work/note` is an act with the same subject and no
  committed note, and it never displaces the note that landed. "Newest" is the board's order of committed notes, so two
  completions that return out of order, or one that returns after she claimed the card again, resolve the same way on
  every node. Her act log today holds only the call as text (`operation`); a subject parsed back out of it would be a
  second owner of the fact.
- **Keyed by her tenure of the card, never by one claim id** (Cormac, 2026-12-28). A claim lapses under a mind who is
  still working (a turn longer than its lease) and she claims again: a new claim id, the same work. Her tenure of a
  card is her unbroken holding of it: it continues across a lapse and her own reclaim, and it ends when she releases
  the card, when the card ends, or when anyone else held it in between. Keyed by the claim id alone, her note would
  become collapsible exactly after her longest acts.
- **Both ways.** Protection is read each act from her claims and the card's own history, so it ends by itself: a newer
  landed note in the same tenure takes its place, and a tenure that ended protects nothing. From her next decision the
  old note is priced like any item.
- **What yields when there is no room.** A priced cut never lowers a held note. An overflow start can have no choice:
  several held notes and her newest may exceed what her window leaves. Then the oldest held note goes first, to its
  summary and handle, and her newest never does (codec invariant 2).
- **Nothing is added about her.** The note is the item she already holds, kept at its whole; no line restates it and
  nothing re-sends it (THE-WHOLE-MIND §7, "Nothing is added about her").
- **Measured where it can fail.** Every collapse reports held notes lowered by cause (`delib.view.cache`): priced,
  which is 0 always and a defect otherwise, with the card and claim named; and no room, which is reported with the
  same names. A held card whose notes cannot be told (acts recorded before the subject existed, a card row that could
  not be read) is reported as unobservable, never counted into the 0.
- **Validator first** (`continuum-context` replay, seconds). Whole: a held card's note behind large results under a
  priced cut; a lapse and her own reclaim; two held cards, one note each. Collapsible: an older note once a newer one
  landed; after a release and reclaim; after another holder in between. Order and landing: a refused note leaves the
  landed one protected; a completion arriving after her reclaim; two completions out of order. No room: an overflow
  start lowers the oldest held note first and reports it. And the cost the price does not see: reads of the same card
  in the acts after a collapse, before and after the rule, so the gain is seen and not assumed (first recorded case
  to replay: the M5, 2026-12-28 09:26:37Z, named by Cormac).

#### The object map of a mind's context (2026-12-05)

`continuum-context` holds about 130 public types in 40 files. Charted by purpose and data, they fall into eight
families, and inside most families the same fields and decisions repeat under different names. Each repeat is a fact
with two owners; the M5's turnovers on 2026-12-05 came from two of them (a held basis counted by a key's prefix while
identity was the element; a release decided by the price while the depth was decided by the view). The map, then the
moves:

```text
Mind's context
├── Identity ........ ElementId, ContentHash, Activity, SubjectId, Fingerprint, SourceId(String), Item.key(String)
├── Content ......... Item {full, summary, pointer, stored}   nav::Entry, nav::Unit {full, summary, pointer}
│                     MemoryBlock {bytes, tokens, embedding forms}   Rungs (each level's size), Level, Shape
├── Lists ........... Source (trait, 10 direct leaves)   Collection (parent) + Family {Timeline, Standing, Ranked}
│                     + Collected (adapter, 1 leaf: recall)   Perceived {Arrival, Entry, Sealed}
├── The view ........ View, Epoch, Event, Sighting, Motion, Rereads, log, tail, held, advance
├── Claims on room .. Span {floor, min, want}   FlexClaim {floor, min, max, priority, required}
│                     view::Claim {floor, full, held, newest}   StartSource {floor, grant, newest, required, priority}
│                     ViewClaim {claim, consumer, arrived}   Head {leveled, held, consumer}   Leveled   Group {options}
├── Decisions ....... ActPlan, Priced, ActNeed, NewestShown, Searched, Depth/Chosen, Turnover, StartGrants/StartDepth
├── Measurements .... ActTimeFit/Line/ActTime (forgetting fits)   Rereads/Tally/Hazard (decayed counts)
│                     Motion/Measured   block Reads/Usage/Worth/NextRead/Cost
└── Receipts and refusals
                      Advance, SourceAdvance, Start, Receipt/Rendered, Placed, Judged
                      Overflow == IrreducibleShortfall (same four fields, one copied into the other)
                      StartRefused, GrantMismatch, FormRefused, PlaceRefused, EncodeRefused, EmbedRefused, Corrupt
```

The hierarchies of similarity, and what each compresses to:

| Family | What repeats | The one form | Removes |
|---|---|---|---|
| Identity | a source's ownership spelled into `SourceId("source/key")`, parsed back by prefix | `SourceId { source, key }` typed; ownership by `ElementId` | the held-basis class of defect (3 turnovers in 15 min) |
| Claims on room | floor/min/max/priority/required in seven structs, `SourceAllocation` echoing them as `requested_*` | one `Part` parent: id, priority, `Rungs` levels, held (resident basis), required, consumer; leaves declare only their difference (head parts re-prefill on change, view sources grow by append, act parts are this act's) | per-struct conversions in `view_claims`, `start_grants`, `choosable` |
| Content | full/summary/pointer in `Item`, `nav::Entry`, `nav::Unit`; forms in `MemoryBlock` | an item's levels are each a `MemoryBlock` (born in one form, the rest made once on read); `Rungs` read their sizes | the text-only item; her own turn encoded again (step 2) |
| Lists | `name/priority/items/fold` in ten direct `Source` leaves | every list a `Collection` of its `Family` (actions, conversation, thoughts: `Timeline`; board, held work, notices, facts, open views, blocks, tasks: `Standing`; recall: `Ranked`); `Source` stays the codec's side, reached through `Collected` | ten hand-written sources |
| Decisions | keep/restore/turn over/how deep in four sites; the release in the price | `View::advance` through `cases::start` (above); every decider a SAGE `decide` case | the second deciders |
| Measurements | decayed counts and forgetting lines, written per measure | SAGE's `decide::measured` (`Measured`, `Ewma`, `Window`) and `Surprise` as the parent of every running measure | four private decay schemes |
| Refusals | `Overflow` and `IrreducibleShortfall` identical | one `IrreducibleShortfall` (the search's `Overflow` deleted) | a copy |
| Receipts | per-operation report structs | kept: each reports a different operation; they stay typed | nothing |

Order, each a pure move or a migration that deletes what it replaces, proven by the crate's tests and the replay:
1. Done (eb5c5709ca): `IrreducibleShortfall` is the one refusal (the search's `Overflow` deleted).
2. Done: `SourceId { source, key }` typed; every prefix test is a field read. With it, what her view holds is one
   fact of the View (`View::held_total`), carried as `ActClaims::view_held` and seated by the allocation in the
   growing view source; the price no longer sums it from the claims' shares, which lost every sent event no source
   still offers.
3. `View::advance` and `cases::start`; the price's release branch and the faculty's turnover orchestration deleted.
4. The `Part` parent for claims; `view_claims`, `start_grants` and `choosable` read it.
5. The ten sources onto `Collection` families.
6. Item levels as `MemoryBlock`s (step 2 of §4.0: her turn lands as a generated span).
7. Running measures onto `decide::measured`.

#### Levels from shape

Levels are generated, not hand-written per source. `levels::summarize(full, Shape::…)`
(`levels.rs`) produces the summary for a `Shape` of `Code` (with the producer's line
parser), `Output` or `List`. The pointer names the handle that expands the item.
**Built.**

#### Views both a mind and a person navigate

A board, a wall, a roster or an activity's controls declares only its shape as
`continuum_context::nav::Entry` values: a typed key, its whole, an optional summary
(else derived by `levels`), its pointer, and what it is to her (`Need::Focus`, or a
member of a `Group { label, expand, fold }` with its recency). `nav::collapse` does the
rest for every view alike: her focus whole and last; each group's most recently changed
`nav::standing(n)` entries (the geometric mean of 1 and n) on their own and the rest as
one `nav::Node` (label, count, the typed command that opens it); a `Fold::All` group
(history) only its node. A group whose verb selects by recency names its `cursor`, and the node
carries it at the oldest standing entry, so opening a node returns exactly what it folded and is
itself collapsed the same way (`work/list` folds an opened group by priority, then by age: Aris's
`work/list claimable=true` was 686 cards, 166,233 chars, on the M5 2026-12-13). A source's folded oldest run is a `Node` too. In
`continuum-mind`, a view returns its entries and calls `viewstate_rag::rag_items`; it
never collapses on its own. **Built** (`continuum-context/src/nav.rs`;
`continuum-mind/src/persona/viewstate_rag.rs`).

#### Media is the same codec

**Proposed.** A frame, a chat image or an audio segment is an item with levels by token
budget (a glance, grounding at 1,024+ image tokens for UI work, full, an unchanged frame
as its content hash alone), chosen per mind and task by the same allocation as text. The levels, identity
and form of a picture in a live call are in [SAGE-MEDIA](SAGE-MEDIA.md#a-picture-in-her-view).

### The codec invariants

`continuum-context` (`View`, `Epoch`, `Motion`) is the one owner. Code cites these by
number.

1. **Within an epoch the prompt only appends.** A rewrite is a turnover, and turnover is
   the only place collapse happens. That includes the act's tail: once served it joins
   the epoch in the bytes it was sent, and what it showed never arrives again from its
   source. Facts are a source of states (`Source::states`, `Source::ended`): appended
   once, ended once. Re-rendering the tail every act re-prefilled 2,822 s over 78 acts
   in 3 h on the hybrid M5 model. **Built** (`epoch.rs`, `view.rs`, `view/tail.rs`,
   `source.rs`).
2. **The newest arrival stays whole unless it alone exceeds what a start would grant
   it.** Then it arrives at its summary (admission, `View::readmit`); otherwise the view
   turns over and shrinks oldest first. The same rule covers her newest native tool
   result: when it alone exceeds what the window leaves it after the irreducible parts
   (`RequiredParts`, `prompt/types.rs`), it arrives as its first page (`Level::Page`)
   with a note and the handle that reads on, never dropped. Kept whole, it made every
   request overflow and she could not act at all (Aris: a 340,832-char result, 0 acts for
   a day). A result that fits is never touched. **Built** (`view.rs` `readmit`;
   `allocation/newest.rs`; `continuum-cognition/.../prompt/newest_result.rs`).
3. **A start gives each item the most detail that fits, newest first.** One oversized
   item never collapses the others. **Built** (`view/allot.rs`, `levels.rs`).
4. **Restart order comes from measured motion** (`kept / (1 - p)` per source), never a
   label. At a start, sources are ordered by the exchange argument over the prefix each
   shares with the epoch before; a source that never changed leads, one never measured
   goes to the tail, and sources whose rates are within measurement error keep their
   last order, so the order does not flap. Recomputed only at a start. A hand table that
   called the roster "board churn" led with it while a resident acting in three rooms
   changed it at most starts. **Built** (`motion.rs`; ratchet `hand_churn_labels` is a
   zero gate).
5. **The engine's held references are known to the encoder, and every miss is a probe
   with its cause.** Slot prefixes, checkpoints and the shared head are what the encoder
   consults before it chooses an order. **Partly built:** every miss has a typed reason
   (`Miss` in `continuum-engine/.../persona_scheduler/reuse.rs`: cold,
   diverged-before-checkpoint, genes-changed, no-checkpoint). The encoder-side
   `references()` call is **Proposed**; no such function exists.
6. **Every decision (start, lease size, order, prefetch) is an explicit action with an
   exact cost** (prefill tokens, seconds), and a learned policy must beat the hand rule
   in replay before it runs live. **Partly built:** `price.rs` (what holding context
   costs an act, measured per model), `depth.rs`, `rereads.rs` and the replay validator
   `continuum-context/examples/replay.rs`; learned policies are **Proposed**.

### How to add a layer

The whole recipe; everything else is free.

1. Implement `continuum_context::source::Source` for it. `name` and `priority` are
   required; set `required` only for input she must read. `fold` is required: state
   how the oldest run folds, or justify `None`.
2. `items()` returns one `Item` per subject, under a key that names that whole subject.
   Construct it with `Item::whole` / `Item::occurrence` / `Item::rendered`, which
   require its cause and take its content hash from the bytes. Build its `summary` with
   `levels::summarize(full, Shape::…)` (`Code`, `Output`, `List`). Its `pointer` names
   the handle that expands it. A view a mind and a person both navigate declares its
   shape as `nav::Entry`s and calls `nav::collapse` through `viewstate_rag::rag_items`.
3. Add the source to the view's source list. Never push a prompt message by hand, never
   collapse outside the view, never pick an order by a label: the view appends, levels,
   admits, orders by measured motion and turns over.
4. Prove it with a fixture in the source's test mod, then with the replay validator.

What you get for free: append-only caching within an epoch, levels of detail that never
collapse the newest, admission instead of turnovers, a restart order measured per mind,
and (with the engine's shared head) one head across minds.

The source-hygiene ratchets (`core/source-hygiene/src/context_codec.rs`) fail a change
that goes around the codec:

| Ratchet | Fails on | State |
|---|---|---|
| `prompt_messages_outside_the_view` | `ChatMessage::text(` / `tool_results(` under `cognition/llm_deliberation_faculty/prompt/` | never increases (target: the tail's single renderer only) |
| `collapse_outside_the_view` | `.collapse_over(` / `collapse_results_over_cap()` callers | zero gate: working memory bounds RAM by handle, never what she sees |
| `hand_churn_labels` | `churn_of` callers | zero gate: `Motion` orders every start |

**Built.** A positron `ViewState` kind that is not yet a context `Source` is the
remaining migration; its target is zero, one adapter with items, levels and expand
handles. **Proposed** as a ratchet (no counting rule exists for it).

### Collections: every list she perceives readies itself

**Proposed (Joel, 2026-12-01: "the whole point of a turn or the lists going into rag is a
consolidation"; "they all have the same kind of general requirements so they should be the same
object"; "a concern or at least its parent class can know how, and override for nuance").**

Everything a turn shows her is a list of subjects: what was said, her acts and their results, her
thoughts, her tasks, the board, the wall, the roster, recall, her open views, notices, facts. Each list has the same
requirements: one entry per subject, a new revision only when the subject changed, levels of
detail, an order that means something to her, a fold for what does not fit, a claim on the one
budget, and a cause for every entry. Today every list meets them on its own, so each meets them
differently and the view receives a dump it can only trim.

**What the code does now** (inventory of `core/`, 2026-12-01, build 12918724fb):
- **Two pipelines.** Her own streams (`context_streams/`: conversation, actions, thoughts, tasks,
  open views, notices, facts, held work, the tail) emit the codec's `Item`. Every grounding block
  (recall, roster, board, wall, doctrine, workspace map, awareness, media) emits `RagItem`
  (`continuum-grounding/src/rag_budget/substrate_context.rs:163`: a key, text, pre-counted tokens,
  a `serde_json` metadata bag, no cause, no occurrence), converted to `Item` in
  `context_streams/blocks.rs`. The board is rendered to text and parsed back there
  (`strip_prefix("card ")`).
- **No identity join.** Chat is keyed by event id, recall by engram id, the board by `card:{id}`,
  held work by card uuid plus state, acts by `seq`. A memory of a line already in the conversation,
  a card both on the board and in her hand, a doctrine post on the wall: each shows twice, and the
  only cross-list dedupe is text containment inside recall (`recall_faculty.rs` ~490-535).
- **Volatile text in content.** Recall renders "(heard, 2h ago)" into the line (`recall_faculty.rs`
  748, 777) and awareness renders unread counts (`awareness_source.rs` 98). The age ticks, the
  item's bytes change, and the same memory appends again: Benchy's prompt on 12918724fb holds one
  memory at two points and 48 `[recall]` blocks. `RECALL_STICKY_TURNS` and `volatile_content` are
  the patches.
- **Staleness per source.** Three sources use `CachedRagSource` with hand-wired invalidators, the
  roster is deliberately uncached, the rest ride `DeferredFaculty`'s last-good, and her own streams
  rebuild from `WorkingMemory` every act and are diffed by key afterwards. No producer says what
  changed.
- **Three level vocabularies.** The view's whole/summary/pointer, `ladder::Leveled` for the system
  prompt, tools and framing, and an unrelated `sage::frame::units::Leveled`. Ordering and folding
  are per source (`nav::collapse`, tally-last, `Source::fold`, which most sources answer `None`).

#### One causal tree; a Collection is a query over it

Joel, 2026-12-01: "the tree causal structure is inherently the same over and over." Every list is
the same structure: a subject, its occurrences, and what caused each (a line answers a line, a
result answers an act, a verdict answers a submission, a memory comes from a line, a card moves
because of an act). So the data is ONE causal tree, the history of THE-WHOLE-MIND.md §7, and a
Collection never holds a copy of it: it is a query that selects nodes and ranks them. The families
differ only in that query (`Timeline`: in perception order; `Standing`: states still offered;
`Ranked`: by weight). Two consequences:

- **Detail is chosen per subtree, not per list.** A finished chain (her act, its result, what
  answered it) folds into one node holding its outcome and a handle back, so a fold never separates
  a cause from its effect, and her live chains stay whole at their heads (§6 causality invariants 2,
  3 and 5, the chain as the claim unit). Like an octree's level of detail: whole near what she is
  working on, folded further away. A list's oldest-run fold (`Source::fold`) is the special case of a
  chain with one subject.
- **The same tree serves a person.** Positron's collapsed navigation (`nav`) renders these nodes,
  and expands them with the same commands a mind uses.

#### The parent and its families

One abstract parent, `Collection`, in `continuum-context`. It does every shared step once, as a
default; a family overrides what its kind of list does differently; a leaf declares only its
subjects and overrides only its nuance.

```rust
pub trait Collection {
    type Subject;                                            // typed: Card, Engram, Post, Act, Thought
    // required: what only the leaf knows
    fn subjects(&self) -> Vec<Self::Subject>;                // its typed state, never rendered text
    fn identity(&self, s: &Self::Subject) -> SubjectId;      // the one identity (below)
    fn render(&self, s: &Self::Subject) -> String;           // stable facts only: a moment, never an age
    fn shape(&self, s: &Self::Subject) -> Shape;             // Code | Output | List | Line
    fn need(&self, s: &Self::Subject) -> Need;               // her focus, or a group with its weight
    fn cause(&self, s: &Self::Subject) -> Cause;             // what this occurrence follows from
    // provided: defaults every family may override
    fn consolidate(&self, held: &Held) -> Vec<Entry> { … }  // one entry per identity; revision only on a content change
    fn order(&self, entries: &mut [Entry]) { … }            // least important first (the family decides); the view's walk fits them
    fn levels(&self, e: &Entry) -> Rungs { … }              // levels::summarize by shape, then pointer, then fold
    fn claim(&self) -> FlexClaim { … }                       // floor: focus and nodes; want: everything whole
    fn fold(&self, run: &[Entry]) -> Node { … }             // one node: count, range, the verb that opens it
}
impl<C: Collection> Source for C { … }                       // every Collection is a view source, for free
```

| Family | What it is | Overrides | Leaves |
|---|---|---|---|
| `Timeline` | events that stay what happened | `order`: perception order, never re-sorted; `fold`: "n earlier, #a to #b" | conversation, actions and results, thoughts, tasks |
| `Standing` | states true while offered | `consolidate`: superseded on identity, `ended` when no longer offered; counts are tallies | board, held work, roster, wall, awareness, presence, open views, notices, facts |
| `Ranked` | retrieved by score | `order`: weight; `consolidate`: a stronger match raises an entry's weight, never adds a copy; near-duplicates are one entry | recall, search, media perception |

`Fixed` is not a family: a single subject (doctrine, the workspace map, the system prompt, tools,
framing) is a one-entry `Standing` whose `fit` is whole-or-floor, nothing between, until distinct
membership or lifetime semantics appear (Codex on 6003fa88a0).

Leaf nuance, for example: `Board: Standing` overrides `need` so the card she holds is her focus,
and is then the same subject as held work, not a second list. `Results: Timeline` overrides `fit`
so her newest result never falls below its page (codec invariant 2). `Recall: Ranked` renders no age.
`Thoughts: Timeline` is private (`Visibility`).

#### One identity: the join

`SubjectId` is typed by what the subject is, never by which list carries it: `Said(EventId)`,
`Act(seq)`, `Card(CardId)`, `Engram(EngramId)`, `Post(PostId)`, `Peer(PersonaId)`, `File(path, rev)`.
An engram formed from a line she heard carries that line's `Said` id as its origin, so recall of it
resolves to the same subject as the conversation. When a subject is already held by another list,
the second list's entry is a reference to it ("the line from #general at 14:02, above"), never a
second copy. A Collection's `consolidate` reads what the view holds (`Held`, a read of the epoch's
keys and content hashes), so cross-list dedupe has one owner and is never text containment. The
join identifies the subject only: each occurrence keeps its own `ElementId`, `Visibility` and
`Cause`, so a reference never borrows another list's cause or exposes a private item (Codex on
6003fa88a0).

#### Stable bytes: volatile facts are derived at the edge

`render` returns the subject's stable facts. A time is rendered as the moment it happened ("heard
in #general, 2026-11-29 14:02Z"), never as an age: the tail's clock already says what time it is
now, so the age is hers to see without the entry changing. A count that moves while its subject does
not (unread, presence) is a tally entry of its own, ordered after the body (as `nav` tallies are
now), never text inside another entry. The entry's content hash covers only its stable bytes, so a
memory recalled again an hour later is the same entry, and nothing re-appends because time passed. This deletes the sticky recall cache,
`RECALL_STICKY_TURNS` and `volatile_content`.

#### The fit is the view's, by the Collection's order

`fit` is not a new algorithm. A Collection's entries, in the order its family gives them (least
important first), go through the walk the codec already has (`view/allot.rs`, `ladder::Leveled::
reduce`): every entry starts at its floor, the grant is spent most important first, each taking the
most detail that still fits, and an entry is never kept more whole than the one after it, so
shrinking is least important first and the folded entries are one contiguous run into its node. What
"most important" means is the family's: newest for a `Timeline`, highest weight for `Ranked`, her
focus for `Standing`. The rational form comes from the order, not from a second fit. An earlier
draft stepped every entry down one rung together; that fills less important entries past a large
important one, which doubled start sizes (median 14,238 to 27,696 chars) and took the median act
from 83-111 s to 140 s (the M5, 2026-10-25, recorded at `view/allot.rs`), so it is not the rule.
Nothing is trimmed after the view receives it. Within an epoch the fit applies only at a start
(codec invariant 1); between starts a changed entry arrives at the level the room allows, through
`View::readmit`.

#### Each Collection is a part of her mind

A Collection's work never runs on the lane's critical path. Each runs as a `Projector`, the
intermediate parent SAGE.md lists as proposed, in the `Keeper` family of MIND-PARTS.md:

- **Hears** the topics its subjects come from (`mind/thread`, `mind/perceived`, `mind/acted`,
  `mind/recalled`, the board projection, presence), never a poll and never an airc read in the act.
- **Knows** its entries by identity and content hash (`Known`); an input whose subjects did not
  change does nothing. Rest is free.
- **Says** one `State` frame on her bus, `mind/collection/{name}` (Her reach): a complete,
  immutable snapshot (an `Arc`) of its entries by identity and revision, with their levels and
  claim. Never a delta: `State` coalesces to the newest, so a reader jumping from revision 1 to 3
  would miss a removal made in 2. The reader diffs the whole identity/revision map against the
  snapshot it last consumed, removals included, on every gap and after a publisher restart (Codex
  on 6003fa88a0). The view appends only the identities that differ.
- **One input cut per step.** The act's assembly seals one cut through the existing history owner
  (THE-WHOLE-MIND.md §7, "perception order, sealed at her step"): it pins the frame handles it
  read, and an effect is visible only if its cause is represented at that cut. A per-topic
  revision cannot say whether a verdict depends on an act still pending, so causal closure is
  checked at the cut, not per frame. What arrives after the cut stays pending for her next step. A
  fit retry (a refit, a changed grant) reuses the same cut unless it starts another step, and the
  input actually fitted is recorded on dispatch in the existing turn record, beside the view's
  receipt. Every entry carries its `Cause` from the one history, so no list can show her an answer
  before the act it answers, and a cause folded away folds with its effect (§6 causality
  invariant 3).
- **Redundant without a second truth.** A frame is derived state: on restart, swap-in or a lost
  frame, the part rebuilds it from its sources and the sealed history record, and the view's
  receipt says what she was actually sent. A frame is never the authority for what she saw. A
  slow part is only behind: her act reads its last frame, whose revision says how far behind it is.
- **Efficient.** A frame carries handles to bodies held once (a result's spill, a file revision),
  never copies; levels are computed once per entry revision, not per act. The act's cost is
  O(changed identities).

#### Why this stops the confusion and the loops

Every recorded loop is her next input equal to her last, or something she already holds arriving
as new. With one identity, a revision only on a real content change, and volatile facts out of
content, the only new entries she sees are things that changed. With causes sealed in perception
order, a result always sits after the act that caused it, and a repeated act renders as a repeat
(§6 causality invariant 4). With the fit ordered by what matters to her, no list drops its newest entries to keep an old one
whole.

#### What is deleted

`RagItem`, `RagSource`, `CriticalSource`, `RagSourceFaculty`, `CachedRagSource` and its
hand-wired invalidators, the `RagBudgetManager` shell, `context_streams/blocks.rs`'s text
round-trip, recall's text-containment dedupe and sticky cache, `volatile_content`, and the
standing-grounding pricing in `prompt/grounding.rs` (single subjects claim through the one allocation).
`ladder::Leveled` becomes `Collection::levels`.

#### Order of work

1. `Collection`, `SubjectId` and the three families in `continuum-context`, proven on two
   very different leaves: `Recall: Ranked` (scored, unordered, shared) and `Thoughts: Timeline`
   (ordered, private). The test: the parent's defaults hold both without forcing.
2. Recall and the board move onto it, with recall's and the board's old paths deleted.
3. The remaining grounding sources, then her own streams; `RagItem` and its pipeline deleted.
4. Each Collection becomes a `Projector` part; the act reads frames.

**Proven by:** the replay validator, on Benchy's and Aiko's captured prompts: every subject appears
once; no entry re-appends without a content change (an hour of recalled memories appends nothing);
at three grant sizes no entry is more whole than a more important one in its Collection; an epoch's
bytes are identical whatever order the frames arrive in; and Codex's regression: delay the acts'
projector, advance the results' projector during the fit, then replay, and the visible bytes are
the same (a result never shows ahead of its act). Live, 15-minute windows on the M5 before
and after: re-processed tokens per act against appended (§6 rule 5), repeats per resident-hour, and
`[recall]` blocks per prompt (48 on 12918724fb).

**Open:**
- Whether an engram keeps its origin's `SubjectId` today. Recall would need it added at formation;
  Cormac owns the Hippocampus.
- What a reference to a subject held by another list says, and what it costs at each rung.

### Her act's tail is a source

Her act's tail (the stimulus, her statement and calls, their results, the volatile
framing, an empty room's world state) is one `Source`
(`context_streams::tail::Tail`, `continuum-cognition/src/cognition/context_streams/tail.rs`)
and one renderer of her native protocol, so the codec governs the one act that matters
most: repeats are judged on arrival, levels and admission apply, and no prompt message is
built by hand. Items are keyed by what they are: `act/{seq}/call` (her statement and
calls as she wrote them), `event/{id}` (what answers her: her tool's result, a board
change, another mind's verdict, once per immutable event id, rendered beside the event
that caused it. THE-WHOLE-MIND.md §7, "One history", is the rule; `act/{seq}/result` is
what it replaces), `turn/{key}/stimulus` (the ask,
required, whole), `context/{hash}` (the room's working-context block) and
`framing/{hash}` (the clock, what is in force, in its place before the ask). A framing
line was true when sent, so it is kept as append-only history and folds with its act;
making it the mutable end would break the cached prefix every act. Items keyed by content
hash that she already holds are the same element and are not shown twice. The newest
result's paging is a level of its item (`Level::Page`) decided by the allocation. One
occurrence is one element: the tail's result and her actions source's item for the same
act share one element id (`element(persona, Act, seq)`), so an act never shows twice.

**Where it joins: after the allocation, before the send.** The tail is not a start
source: an advance runs before the allocation that decides her newest result's level, and
a start must never collapse her newest result. An act is rendered several times before
one is served (refits, a changed grant), so judging and joining are two steps:
`View::judge_tail` judges and renders with no side effect, and `View::append_tail` adds
exactly the judged items when the request is served. A turnover starts from the view's
sources, then appends this act's tail.

The engine sees identical bytes only if the render keeps the exact typed message
sequence (roles, order, content-part boundaries, call ids, names, argument bytes, which
call each result answers, the framing's position, no same-role coalescing across native
tool boundaries). The replay therefore gates at the rendered messages and at the final
wire request's token prefix, never at text length or item hashes alone: hashes prove
provenance, not that the engine's KV holds the same tail. A learn step is framed from
the served request's own messages through the same `wire_messages` serving uses. A
restart restores a checkpointed view's items but not their KV, so her first act after it
re-prefills them: an intentional cold start, never a fast-path miss.

**Built:** `Tail`, `View::judge_tail`, `View::append_tail`
(`continuum-context/src/view/tail.rs`), `Level::Page`, the page renderer
`prompt/newest_result.rs`. The untyped after-send join (`append_sent`) is gone.

### Causality: a cycle cannot be presented as progress

Every recorded loop has one shape: her next input equals her last, because a cause lost
its effect or an effect lost its cause (residents read one file up to 8 times an hour
and made 2 edits in 75 reads, because each turnover collapsed earlier results to
one-line notes). So causality is in the type: every element she perceives is a node in a
causal chain.

**The item** (`Item { key, id, cause, content, ... }`, `source.rs`):
- `cause` is a typed, stable id from the producer that persists the element, never an
  in-view position, so edges cross sources, epochs and restarts. `Cause::Of(ElementId)`
  follows an occurrence; `Cause::Root(Origin)` (`External`, `ActivityStart`) is the only
  cause that is not another element, and a ratchet counts `Root` constructions per
  source; `Cause::Unrecorded` is a record restored from before causes were kept, counted
  by the validator and never toward closure or as a repeat's ancestor.
- `content` is the hash of the whole (`ContentHash`), computed once where the whole is
  held or stored; `Content::Absent` for a record from before hashes, never a minted hash.
- The constructors require `cause` and hash the bytes, and nothing replaces `full`
  afterwards, so a source cannot build an element without causality.

**Built** (`continuum-context/src/cause.rs`, `source.rs`). A cause the view cannot
resolve rendering as a typed `CauseNotHeld` with a durable handle is **Proposed**; the
type does not exist.

**The invariants the view enforces centrally** (numbered separately from the codec
invariants; code that cites "invariant 4" for repeats means item 4 here):

1. **Causal closure.** An element renders only if its cause is represented: whole,
   summarized, or folded with its outcome. **Proposed:** the view has no closure check.
2. **Every chain's head is whole.** "Never clip the newest end" generalizes from the
   newest message to the newest element of each causal thread. A source marks work in
   hand with `Item::in_hand` (the read of a file she is editing); a start keeps it whole
   while its source's grant holds it beside the rest at their floor, the oldest given up
   first (Aris: two turnovers collapsed the file she was editing and she read it whole
   again after each). **Built** (`source.rs`, `view/allot.rs`, `view/tests/in_hand.rs`).
3. **Collapse folds a chain segment; it never breaks a chain.** A contiguous run becomes
   one node keeping its outcome and a pointer back. **Partly built:** `Source::fold`
   folds a source's oldest run; folding by causal chain is **Proposed**.
4. **A cycle cannot be presented as progress.** Repeat identity is (action fingerprint,
   outcome content). The fingerprint (`cause::Fingerprint`) is the normalized request,
   the verb and arguments as the tool saw them; no argument is excluded except by the
   tool's own schema. A new act whose fingerprint matches a prior act in its chain, with
   unchanged outcome content, renders as "repeat of #n, outcome unchanged", and only
   while #n's whole is in front of her:
   - chosen on the act's first arrival in an epoch, and only when #n is held whole in it
     (not folded, collapsed, summarized or itself a repeat), so a repeat never points at
     what her view lacks; a turnover re-renders every item as itself; an explicit reopen
     (`tool/output`) is always whole; a repeat never discharges a whole-result obligation;
   - and only within a cycle: the walk back along her chain ends at the first act that is
     not itself an observation. Asking again after she changed the world is work, not a
     circle, and "held whole in the epoch" can be thousands of messages up. Measured on the
     M5, 2027-01-02, build 8b14ff5483: a second `commands/help` arrived as an 89-character
     repeat; replayed offline, that turn as sent (all 17 messages, the repeat line newest)
     called the verb 1 time in 3; the same 17 messages with only the newest result swapped
     for the manual, 4 in 4; and as sent with its nine middle messages removed, 0 in 4. A
     refusal before any effect changed nothing and does not end the chain. Observations alone, of any period
     (read A, read B, read A, read B), still repeat;
   - the effect is the command's own declaration (`CommandSpec::EFFECT`: `Observes`,
     `Changes`, `Reopens`, `Undeclared`), never inferred from a name or output;
     `Undeclared` authorizes nothing; an act mixing effects takes the strongest;
   - same output is not the same effect: two appends can both answer "OK". Every
     occurrence keeps its own id, order and receipt; "unchanged" is claimed only on the
     producer's evidence (a read whose hash is unchanged, not a write's "OK");
   - it is perception, never a gate or an injected instruction; whether she stops
     repeating is behavior, proven only by live useful work.

   **Built** (`view/repeat.rs`, `cause.rs` `Fingerprint`/`Act`, `Source::repeat`,
   `Level::Repeat`, `continuum-base/src/tool_effect.rs`, `CommandSpec::EFFECT` in
   `continuum-kernel/src/sdk_codegen/command.rs`, `examples/replay/validate.rs`). On
   IntelMac's captures: 8 exact re-reads, 8 unchanged, 6 rendered as repeats.
5. **Asking again for a folded ancestor is a measured miss.** The handle-expand request
   on a folded node is counted in one place and raises that chain's claim in the one
   allocation. **Partly built:** `rereads.rs` and `depth.rs` count re-requests by age and
   set collapse depth; the per-chain claim raise is **Proposed**.

**Proposed:** a finished chain folds whole into one node holding its outcome and only
live chains hold a skeleton; if live skeletons exceed the grant, the allocation returns a
typed refusal and never breaks a chain; the chain is the flexbox claim unit (floor its
skeleton, want the whole chain, grow most-missed and most-recent first). Live signal:
repeats per resident-hour (`Advance::repeats`, **Built**).

### The render receipt: what was actually sent

An item's id, cause and content hash say what it is; the receipt says what the render
sent, so no consumer mistakes delivery for perception.

- **A render is not a send.** The view, the only place that decides levels, produces a
  candidate receipt with each render. It becomes the receipt only at the successful
  submission of the request; a discarded render (refit, refusal) or failed send
  discharges nothing. Sources and consumers never assemble it.
- **Per item:** its `ElementId`, the level sent (`Full`, `Summary`, `Pointer`, `Folded`,
  `Repeat`, `Page`), version, whether it retires an ended state, and its size.
- **Consumers read the receipt, never the prompt text.** A task wake discharges only when
  the request was submitted and its result's item was sent at `Full`. Delivery,
  checkpoints and ACKs never imply she saw it. The receipt is also the source of faults
  (a re-read of an item last sent folded) and repeats; nothing downstream re-decides
  levels.

**Built:** `View::receipt`, `View::sent`, `View::take_submitted`, `Receipt`, `Rendered`
(`continuum-context/src/view.rs`). **Proposed:** binding the receipt to the engine epoch
and allocation; a per-item load outcome (`Resident`, `Loaded`, typed
`Unavailable { handle, kind }`, where an unreadable stored whole is never silently
replaced by its pointer: a mandatory whole refuses or defers, an optional item's lower
level is an explicit allocator decision with a fresh receipt); task-wake consumption (no
call site was found).

### Her token history and reuse

Today the prompt is text and the engine reuses tokens by comparing it to what it holds; §4.1 replaces the
comparison with commands (the engine is told what to append, never asked to rediscover it). Only what is new is tokenized and
prefilled, and a mind rewinds only to where its state can go.

- **Tokenize once, at the edge.** Her view only appends within an epoch, so her new
  prompt begins with the view her last act held. The held view's text and tokens are
  kept per persona (`HeldViews`); an act whose prompt begins with them (one byte
  comparison, about 25 us for 500 KB) tokenizes only past them, at a message boundary
  where the template starts a special token. A template that does not render a prefix
  identically must never feed her tokens of text she was not sent. Tokenizing a whole
  100k-233k-token prompt took 4.2-7.1 s on a busy Core.
- **Prefill only the new tail.** `reuse::choose` picks the start from her held tokens, her
  checkpoints and the new prompt: `Append { from }` when the prompt extends what she
  holds; `Rewind { from }` to the furthest checkpoint both histories hold unchanged under
  the same genes; else `Restart(Miss)` with its reason (`Cold`, `Diverged`, `Basis`,
  `NoCheckpoint`).
- **Hybrid and recurrent models rewind only to a checkpoint.** Attention cells cut back
  natively; recurrent state cannot. The furthest legal start is her checkpoint at her last
  view's end (or a learned-prefix checkpoint) when the new prompt holds her tokens through
  it under the same genes; a cut below a checkpoint's end drops it. A changed trailer
  without this rule re-prefilled her whole prompt every act.
- **A new epoch on any basis change.** What her blocks were computed under (`Basis`, her
  gene set's identity) is compared beside her tokens; a changed basis, or any change to
  her view before her checkpoint (turnover, revocation, stale prerequisite), is a new
  epoch, whose one full re-prefill is reported with its trigger.
- **Learn step.** Native learning starts only where her state ends at the prefix it learns
  from; on a hybrid model she is rewound to her deepest checkpoint at or below it and the
  rest is prefilled under the genes she was served with. Usually that prefills nothing.

**Built (being replaced, §4.1):** `HeldViews` (`continuum-engine/src/inference/backends/persona_scheduler/held_view.rs`),
`reuse::choose`, `Reuse`, `Miss` (`.../persona_scheduler/reuse.rs`), `History`, `Basis`,
three kept checkpoints (view end, latest learned prefix, earliest valid learned prefix;
`.../driver/history.rs`, `.../driver/basis.rs`), `reposition_to_served_prefix`
(`.../driver/prefix.rs`). **Proposed:** a basis that also binds model, tokenizer and
chat-template identities (built `Basis` compares the gene set only), and a continuation
receipt binding the view epoch, engine epoch, those identities, the accepted token
frontier and the recurrent/KV state identity, with reused, new and replayed counts
recorded separately. Generated boundary tokens are kept exactly (including a cancelled
generation's accepted prefix), and private reasoning is not published merely because the
backend retains its token identity.

### Shared prefixes across minds: found automatically, held once (S5)

Joel, 2026-12-05: "If it automatically matches this is how it makes this free"; "the teacher of oneself has a ton,
or so would many students simultaneously. The overlap is automatically handled." Nobody declares a shared prefix.
The engine finds every prefix two minds already hold in common and holds it once, the way a page cache holds a file
once for every process that maps it.

**A block chain is the key.** Her token strand is cut into blocks of the engine's KV page granularity. Each block's
key is a hash of its parent block's key, its token ids, and the `Basis` its cells were computed under: model,
tokenizer, chat template and gene set with scales (the proposed `Basis` above; built `Basis` binds the gene set
only, which is not enough to share across minds). A block's position follows from its depth in the chain, so equal
keys mean equal K/V, bit for bit. No text is compared, no cosine is taken: exact reuse is a hash lookup.

**One index, one owner.** MindMemory (§4.1a) owns every mind's KV, so it owns the index: key to the block's cells
in the pool, or its page on a lower tier (UNIFIED-PAGING.md). A block is reference-counted by the minds whose
chains hold it. A mind's turn walks her chain against the index; the longest resident match is attached to her
sequence, and prefill starts at her first unmatched block. Students in one lesson share its whole head. A teacher
studying her own work shares everything up to where the lesson diverges.

**The pool is the page table** (2026-12-10; supersedes the 12-06 choice of per-stream pages). The 12-06 objection to a
unified pool was stock `kv_unified`: every mind's step attended over the whole pool (59.8 against 67.8 tok/s for one
mind on the M5). The fork's pool (`llama-kv-cache-pool.cpp`, card f3f7b030) removed it: every resident mind is a
sequence of ONE stream and attends only to her own cells through her row list, so taking turns moves nothing, and a
mind's cells move only when the pool needs them (pressure) or she parks. In that pool a shared block is what upstream
already has: `seq_cp` inside one stream adds her sequence to the donor's cells and copies no byte
(`llama-kv-cache.cpp:528-553`), and the pool keeps a cell while any sequence holds it. Proven by
`tests/test-persona-pool-shared.cpp` (sage 863d7a335, the M5, 2026-12-10): a second mind takes a 96-token head by
reference and prefills her tail only; her tail, both minds' next 40 steps, her steps with the donor paged out and the
donor's after her page-in are byte-identical to never having shared, on the generated hybrid (CPU and Metal) and
Qwen3.5-0.8B (Metal).

**The same pool is what lets a step decode several minds.** Until 2026-12-10 the Core's context was a stream per bound
mind, each a whole window reserved up front (`host_fit::WholeWindows`), so one stream fit on the M5 and on the 5090,
the lane's batch width was 1 and no step ever decoded two minds (every recorded window: batch widths empty; the M5 at
six minds, 12:00-12:15Z: median turn 55 s, gaps to 14 s, the Core busy the whole window, 72-81% of it decoding one
mind a step). A window is a mind's address space, never a reservation: the pool is sized in cells by what memory
holds, a sequence may use any of them, and how many minds are resident is how many cells their contexts touch.

**Objects, one owner each.**
- *The pool context* (`llama::KvLayout::Pool`): one context, its cells sized by the block layer's grant, a sequence
  per resident mind. The engine's tier (`UnifiedTier`) serves it unchanged: the fork's save and bind dispatch to the
  pool's page-out and page-in, so no second tier exists. Measured through the tier (`persona_batch`, the M5,
  Qwen3.5-0.8B Q8_0, four minds at 2,000 tokens, 64 steps, beside the serving core, 2026-12-10 14:01Z): time-shared
  29.0 tok/s aggregate, a batch over a stream each 83.2, the same batch over one pool 84.4 (2.91x time-shared), every
  mind's argmax equal to her time-shared one on all 64 steps.
- *`share`, a verb of the tier* (`Execute::share(donor, her, head)`): her empty sequence takes the donor's state as
  it stood at `head`, a checkpoint the donor took as she passed the boundary and whose cells she still holds uncut:
  the attention cells by reference, the checkpoint's recurrent rows in a cell of her own (the fork's
  `llama_persona_share`, sage 60eb71d96). The donor may be any distance past the head. Unified and discrete memory
  differ only below it. Measured through the tier (`persona_share`, the M5, Qwen3.5-0.8B Q8_0, a 6,700-token head and
  a 400-token tail, the donor 432 tokens past the head, beside the serving core, 2026-12-10 14:14Z, two runs): she
  paid 226 and 70 ms shared against 3,161 and 5,247 ms prefilling the head herself, her logits byte-identical on all
  33 reads.
- *`SharedBlocks`* (the index, `MindMemory`'s): `attach` answers the longest resident prefix and the donor holding it.
- *A recurrent checkpoint is a block.* Taken at a block boundary where chains branch (a shared head's end, a lesson's
  boundary), keyed by that boundary's `BlockKey`, priced in the one budget. A match counts to the deepest boundary
  with one, so a mind's prefill ends a chunk at each such boundary and takes the checkpoint there (the 5090,
  2026-12-10 14:01Z: 140,272 tokens in common and no checkpoint at them, so a 5.6 s copy-in and a restart).
- *The lane's batch width* is the count of resident minds mid-generation, told by the engine that binds them; the
  window-sized stream count (`WholeWindows`, `LaneContract.streams`) is deleted.

**Concurrency is SAGE components, never the lane's work.** `PrefixMatch` hears a mind's view appended and says her
`Attached` (chain hashed and matched off the Core, ready before she reaches it). `Branches` watches where resident
chains part and says which boundaries earn a checkpoint and which layout order would lengthen the common prefix (the
tool surface parts minds at ~6.7k tokens on 2026-12-10; the view lays the common subtrees first).

**Build order, each with its gate.**
1. Fork: the shared-head test (done, 863d7a335).
2. `llama` wrapper: `KvLayout::Pool` (done; `persona_batch`'s third arm is its gate).
3. `share` on the tier (done; `persona_share` is its gate) + `SharedBlocks` donor (done in the index). Open: the
   engine takes the boundary checkpoint as a mind's prefill passes it, and asks `share` before a cold prefill.
4. Launch and lane: pool cells from the block layer's grant, sequences by roster, batch width from the engine;
   `WholeWindows` deleted. Gate: `lane_decisions --world` with batches, then a 15-minute M5 window against
   12:00-12:15Z (median 55.0 s, p90 150.7 s, longest gap 14.2 s), and the 5090's against its own.
5. `PrefixMatch` and `Branches` as components; the canonical tool order in the view.

**Nothing shared is ever written.** A context is a FIFO (§6): cells before her tail never change, so a shared block
needs no copy-on-write. She appends past the shared blocks into cells of her own, and a changed tail touches only
her own cells.

**Recurrent state shares only at a checkpoint.** Attention cells share by pointer; a Gated Delta Net layer's state
(most of Qwen3.6's layers) is one running state per sequence, valid only at the position it was saved. So a match
counts up to the deepest block boundary that has a recurrent checkpoint under the same basis. Checkpoints are kept
where reuse is predicted: the end of shared heads (identity, tool schemas, a recipe's doctrine), a lesson's
boundary, her view's end. Each checkpoint is a block with an owner and a price in the one budget, never a side table.

**Kept by value, in the one budget.** A shared block's value is its predicted reuse (its holders and Readiness's
predicted next activities) times what recomputing it would cost. Eviction ranks blocks against every other resident
claim (§7, P6); there is no private prefix cache with its own size.

**Approximate reuse is step two, measured.** The same content at a different depth (a file two minds read at
different points) is not an exact match: its cells were computed beside different neighbours at different
positions. Position-independent reuse work (CacheBlend, EPIC, APE, KVLink: named from memory, not yet read here;
read them before designing) re-computes a small fraction of tokens to repair cross-attention. It lands only after
exact reuse, and only where a replay shows answer quality equal to full recompute.

**Gates.** Validator first: replay captured sessions (four residents, and a teacher with several students) through
the index, and report shared tokens per act, prefill saved, and cells held against the sum of per-mind cells.
Then live: prefix reuse, act time, and resident memory before and after, on the M5.

**Measured: residents share their head, and only their head.** The index is `SharedBlocks`
(`continuum-persona-engine/src/residency/shared_blocks.rs`); the validator is
`continuum-capture/examples/shared_prefix.rs`. The validator renders each captured call with serving's own body
(`thinking_request`) and the GGUF's template, tokenizes it as serving does, and attaches the calls in submission
order. On the M5 captures (2026-12-06; 107 calls of Aiko, Atlas and Benchy over 1.2 h; the fourth resident's
retained log was empty), sharing at 16, 64 and 256-token blocks gives:

- **Little extra reuse.** It adds 1.3% of prompt tokens on top of 70% own reuse: the first act of two minds found
  another's head resident.
- **Fresher prefill.** Fresh tokens fall 4.3%, about 12 s of prefill at 1480 tok/s.
- **Fewer cells.** Cells at peak fall 8.3%.

Their prompts agree for 9,184 tokens (34.9k chars: tool schemas and doctrine) and part at the persona's name. With
the name masked, the system turn is identical to its end (36.7k chars, about 9.7k tokens), and what follows is each
mind's own conversation. So between residents, S5 pays off in three places, and the larger sharing belongs to
lessons:

1. **Each cold attach** (restart, epoch start, eviction) skips its ~9.2k-token head, about 6 s at the M5's prefill
   rate.
2. **The head is held once** instead of once a mind.
3. **The name moves after the common doctrine**, which extends the head by ~500 tokens.

**Teacher-of-self already shares, on her own sequence.** The validator frames each captured call as learning does
(`learn_messages`) and renders it with the engine's `lesson::render`. In all 186 lessons (2.72M context tokens, the
M5, 2026-12-06, 2.1 h), the lesson's context is token-for-token the strand she was served. The engine already
learns on her own sequence when she still holds the lesson's whole context (`driver/lesson_stream.rs`, `place_of`),
and on the lesson's own stream otherwise, which prefills that context once (her prefix is not yet forked into it).
So a lesson learned while her strand is resident prefills nothing. The cross-mind index adds nothing there.

**Decision: the fork's paged cross-stream layout waits for students.** What remains for a cross-mind index is many
minds on one lesson's head (an academy section with several students). No such sessions exist in today's captures.
The paged layout is built when a multi-student session can be replayed and shows a prefill or footprint saving
worth its cost. Until then the gains are a ~9.2k-token head per resident cold attach (about 6 s) and ~8% of
resident cells.

### An item carries its form; text is decoded only when asked for

**Proposed (Joel, 2026-12-02: "Design your memory and/or rag objects to only decode when asked for, or mark them
by property? More opportunities for something reused a lot like we just did for swap as activities"; and "a
private or not displayed inference which feeds back into itself never needs to go in cache... It gets converted
right back. Thinking sections too.")**

Today her own thinking is decoded to text, rendered back as a `- (my own thought)` user line in her thoughts
source, and her previous assistant turn is re-rendered by the template without it, so her next prompt diverges
where her own generation began and the engine prefills, as new text, KV it computed moments before (card
0322d9c5: 8 of 10 turns diverge at the act boundary). The same round trip through text happens wherever an item
the engine already encoded is rendered again.

Every item carries its **form**, a property the codec reads, never inferred from its text:
- **Generated**: she decoded it (her thinking, her calls); its tokens and KV are in her stream. The view
  appends after it and never re-renders it; the thoughts source does not offer a second copy. Prefill: none.
- **Tokens**: encoded once when it arrived (a tool result, a memory at formation, a file revision, a badge
  revision); its token ids are held by content hash and shared across her activities and across minds. Prefill
  only, never a second tokenize.
- **Text**: nothing has encoded it yet; it is tokenized once, at the edge, and becomes Tokens.

**Her Generated item has one owner, her view, and survives a restart like a page** (2026-12-09). Her turn joins her
view as the item she generated (`View::generated`), carrying its span (`GeneratedSpan`), and her view alone says
where her newest turn stands (`View::her_turn`): the follow (`DispatchTerms::after`) and the covers of what her
sources make of it read it from there. The span lives in one of two places: *held*, a block in the node's library;
or *saved*, its ids in her saved view under the vocabulary they were decoded in, held again by content on its next
send (`HeldViews::spliced`). Ids of another vocabulary are no span there, and her turn renders from its text. This
replaced a faculty side table that held her turn per activity, in memory only: at every restart her next prompt
re-rendered her turn without its reasoning (the template keeps reasoning only after her last query), and the engine
rewrote her stream from there (the M5, 2026-12-09 15:19Z, build 1e4275c277: four residents, 790 to 31,099 tokens
each; 145k of 371k fresh tokens in 15:18-16:02Z were her own turns re-encoded at turn boundaries).

Still open, the same shape (one item, many renders, each a copy):
- *Her spoken turn.* A turn that speaks returns from the room as her line under the room event's id, so her view
  never holds it as Generated and her next prompt renders it from text. The room's echo of her line should be the
  same item, carrying her span.
- *Her thought and her call* still arrive from her thoughts source and her act's tail and are covered per epoch
  (`View::cover`, `without_generated_call`). They are renders of the one item; the item should be the only thing
  that arrives.
- *Two owners of her stream's tokens:* the adapter's `HeldViews` (in memory, lost at a restart) and the driver's
  `History` (what her blocks hold, restored with her checkpoint). The marks (generation to token range) belong on
  `History`, so a follow survives a restart without a whole send.

**Spans, like genes with start and stop codons** (Joel: "Exactly like dna with start and stop codons"). Her
context is one encoded strand; each item is a span on it, opened and closed by markers, the chat template's own
control tokens where they exist (`<|im_start|>`...`<|im_end|>`, `<think>`...`</think>`) and an item's recorded
token bounds elsewhere. Reading an item finds its markers and expresses that span alone; the strand is never
rewritten into text and back. So a span's bounds are exact positions recorded when it was encoded, never found by
searching its text.

**Decoded only on request**: a person's view, a capture someone reads, a tool that needs the bytes. The engine
path never passes through text. Captures and replay keep token ids and decode them when read.

**Reuse this opens:** her own turns as pure appends (each activity's stream, Focus); a result or file read
tokenized once per content hash across activities and minds; shared heads (identity, tool schemas, a recipe's
doctrine) as one KV block copied by pointer into each stream that opens with it (S5); memories tokenized at
formation, so recall costs prefill only.

**One encoded object per content hash** (Joel: "That should really reduce a lot of the embedding iteration...
Prediction is easier maybe too. Objects really assist here."). What an item is encoded into is one object, keyed by
its content hash: its token ids, its span bounds, its embedding, and its KV block handle where it sits on a shared
prefix. Each is computed once, when the content is first encoded, and read by every consumer: the view (tokens),
recall, the genome composer and Association (the embedding: today recall embeds its candidates on every tick,
`recall_faculty.rs`, saved from repeating only by the embedder's cache), the engine (the KV handle). MIND-PARTS
already has Senses publish each perception with its one embedding; the object makes that hold for memories and
results too. Prediction works over the same objects, by similarity and by cause, never by re-reading text:
Readiness predicting her next activity, prefetching what she is likely to read, and her parts' expectations
(Surprise).

**Each derived part names what it was derived under** (Codex on 5f5790b113). The content hash identifies the bytes
only. Token ids hold under one tokenizer revision and one encoding boundary (a span tokenized alone can differ from
the same bytes tokenized beside its neighbours); an embedding under one encoder revision; a KV handle under its exact
prefix, the weights and adapters it was computed with, and a live engine allocation. Each part is keyed by those
typed dependencies, invalidated by the owner that changes them (the tokenizer, the embedder, the genome, the
engine), and a stale part is never served as current. A hit shared across residents still honors the occurrence's
visibility: sharing the encoding never shares the reading. Regression cases: identical bytes after a tokenizer or
adapter change, a span whose tokens differ at an adjacent boundary, and an evicted KV handle after a restart.

**One cache system: identity, lazy forms, priority and prediction** (Joel, 2026-12-02: "the cache SYSTEM sees
trees and priorities and does all efficiently ideally predictively ahead of time to reduce these massive and stupid
stalls"; "an id (uuidv7) or hash as identification and lazy access to embedding, but through an optimized pathway").
- *Two identities.* An occurrence is named by a time-ordered id (UUIDv7, `ElementId`): this arrival, its reader
  visibility, its activity, its order. Its bytes are named by their content hash. Occurrences point at one content
  object; the object holds the forms. Sharing a form never shares the right to read the occurrence.
- *Forms resolved lazily through one owner.* A consumer asks a handle for a form (tokens, span bounds, embedding,
  KV, or text for a person) and receives a pointer when the form exists; otherwise the owner produces it. Nothing
  decodes or encodes on a consumer's path, and text is one more form, produced only for a reader.
- *The cache decides when; the producers decide how.* The tokenizer, the embedder and the engine stay the owners of
  how each form is made, as `readiness` leaves the cache schedules; each form's key includes its producer's revision
  (and for KV its prefix chain hash, weights and adapters), so an owner's change invalidates exactly its forms.
- *Ordered by the priority tree, ahead of need.* Each content object's priority is the sum over its dependents
  (minds, activities, recall candidates) of their value from the tree, discounted by predicted time to use: the
  lane's horizon (who steps soon), her likely next activity, recall's likely next query. Forms are produced and
  promoted up the tiers before they are needed (the pager's `prefetch` use case); the coldest go down a tier, never
  deleted above the bottom one. A form not ready at use is a counted prefetch miss with its cause, never a silent
  stall.
- *One owner, many tiers:* the content objects are pages of the block layer (UNIFIED-PAGING), placed by the placer;
  no consumer keeps a private cache of tokens, embeddings or KV.

**The block owns its forms: encapsulation** (Joel, 2026-12-02: "The memory block object can just keep its
embeddings or pointers to as part of it. And do this lazily once, or only if the block was dropped. It's like
reference counting... And we can do the same for cache levels themselves."). A memory block is an object whose forms
(token ids, span bounds, embedding, KV handle) are its private state, reached only through its own accessors
(`tokens()`, `embedding()`, `kv(prefix)`): each returns what the block holds, or produces it once and keeps it. A form
is produced again only when its bytes were dropped or its producer's revision changed. Holders are counted, as
`continuum-blocks::Block` counts its pins: while an occurrence holds the block it stays; when the last lets go it
moves down the tiers, its forms with it. The cache levels are objects of the same kind: a tier owns its blocks and
their placement, and moving a block moves everything it owns. No consumer computes a form outside its block; the
copies that do today are deleted when their callers move onto the accessors (recall's per-tick embedding of its
candidates, `recall_faculty.rs`; the held view's tokenizer pass, `held_view.rs`).

**Every datum is a block, bound to the managers that serve all its consumers** (Joel, 2026-12-02: "this is for all
data really. KV caches, anything going into and out of an LLM. And we can share them, append or prepend a little
like a vector, and do so efficiently. We can have encoders that prioritize and even the resources performing them
(GPU vs cpu) depending on time and priority. But it requires both the encapsulation within these blocks and the
entanglement with the holistic managers that satisfy all consumers."). Two halves, neither enough alone:
- *Encapsulation.* Everything entering or leaving the model is a block that owns its forms and its state: a message,
  a tool result, a file revision, her generated span, a perception, a shared head (identity, tool schemas, a
  template's control tokens), and the KV computed over a sequence of them. No caller reaches inside one or keeps a
  table about it.
- *Entanglement.* Each block is bound to the managers that serve every consumer at once, and tells them each change
  with itself: the cache (what to hold, on which tier, what to make ahead), the placer (where its bytes live), the
  lane (when the KV over it is used). A manager decides from the blocks' own state, never from a copy.

*Never recomputed, never on the wrong tier, never lost while held* (Joel, 2026-12-02: "From vram, to ram to flash,
to even disk and this depends on the hardware. All about making fast switches or swaps of persona or their
activities. So these blocks aren't recalculated or in the wrong cache level. Or lost unless they're dead."). A block
lives while anything holds it, counted as references are; letting go of a form is a move down the tiers the node
has (VRAM or unified, pinned, RAM, flash, cold disk: `continuum-blocks`, UNIFIED-PAGING), never a discard, and the
pager brings it back up before its predicted read. A block and its forms end only when its last holder drops it. A
persona or activity switch then finds every block of hers already made and on the tier her next step reads from.

What that makes possible:
- *A sequence is a vector of blocks.* A context, a shared head, a turn: an ordered list of `Arc` blocks, shared by
  pointer across minds and activities. Appending a block extends it and its KV by the new block's tokens only;
  prepending or inserting is cheap for the tokens (they are the block's) and recomputes KV only after the change
  (KV depends on its prefix; the KV over a run of blocks is itself a block keyed by that run's prefix chain).
- *Encoding is scheduled work.* Making a form (tokenizing, embedding, prefilling KV) is a job the manager places by
  the block's priority and when it will be read: on the GPU when it is needed soon and the Core has room, on the CPU
  or an idle core when it can wait, never on a consumer's path. The encoder is a resource like any other; the
  block's accessor, called by the manager ahead of need, is the only way a form is made.

**Born in one form, the rest on request** (Joel, 2026-12-02: "This can let you stay in embedding space unless
someone actually needs it in string form"). A block is born in the form it arrived in and records which:
her generated span as token ids (and its KV, by prefix), a tool result or a message as bytes, a perception as its
embedding. Every other form is produced from that one, by the block, the first time something asks for it: tokens
the first time the engine reads a byte-born block, text the first time a person or a text tool reads a token-born
one, the embedding the first time recall or the composer compares it. Text is a form for readers only: the engine
path goes block to tokens to KV and never through a string. Ahead of need is the same accessor called earlier (Joel: "if you need it earlier or
predictively you can still do it ahead of lazily just it's calling into the object or informing its state of this
earlier usage. Sometimes I just call the lazy property itself"): the cache calls the form's accessor on a worker
before the read, or tells the block when it expects to be read, and the block keeps that in its state; there is no
second, prefetching path.

What this replaces, in order (each step deletes the text path it replaces):
1. `MemoryBlock` in `continuum-context` (`block/`): occurrence id, content hash taken from the bytes it was born in,
   its born form, `OnceLock` forms behind accessors, its read history; the tokenizer and embedder reached through
   two traits the crate declares (`Encode`, `Embed`), each carrying its revision, implemented by the engine, so the
   context crate imports no engine.
2. `Item` holds an `Arc<MemoryBlock>` in place of `full: T`; the view prices items in tokens the block reports
   (a byte-born block not yet tokenized is priced by its byte count until its first read, then exactly), and the
   summary and pointer levels are blocks of their own.
3. The view hands the engine a sequence of blocks, never a prompt string: the engine appends each block's tokens
   (the chat template's control tokens are blocks too, born as tokens), so `held_view.rs`'s tokenizer pass and
   the render-then-retokenize path are deleted.
4. Recall and the composer read `embedding()`; recall's per-tick embedding of its candidates is deleted.
5. The fork mirrors it: `llama_persona_tokens` holds the same blocks' token spans by occurrence id.

**Built first, her own turns (2026-12-07, 21e97d7570), a slice of steps 1-3 for the Generated form.** The engine's
tokenizer is a block's `Encode` (`backends/llamacpp/model_encoder.rs`: its revision a hash of the vocabulary; decode
renders control tokens' own text, so a block decodes to the bytes it was born from). The ids the engine decoded for her
are born as one block in token form (`TurnBlocks`, on the node's `Topology` regions and `Library`, at the engine's frame),
travel in-process only (response, then `ContextMessage`, then `ChatMessage`, never serialized), and a whole send that
holds them is spliced (`llamacpp_adapter/spliced.rs`): the messages before her first turn rendered with the generation
prompt, her ids, and after each turn the continuation tail, the same two renders a follow builds her stream from.
Every other item still renders as text; step 3 replaces the splice with the view's own block sequence.

**The limit, stated:** KV depends on everything before it, so a block is reused as-is only where the prefix
matches: shared heads, her own turns, a resumed activity. Elsewhere the tokens are reused and the KV is computed
again: the tokenizer is saved, not the prefill. Partial-recompute reuse of non-prefix KV (CacheBlend-style) is a
measured experiment, never assumed.

**Measured by:** tokens of her own generation prefilled again per act (target zero), tokenizer calls per act
against items arriving, and re-processed against appended tokens per act (§6 rule 5).

### A new epoch is built behind the one serving (the back buffer)

**Proposed (Joel, 2026-11-29: "the graphics engine approach").** A basis change still begins a new epoch with one
full re-prefill, but nobody waits for it: the new epoch is built behind the one serving, as a renderer fills its back
buffer, and swapped in whole.

**Why.** The M5, 2026-11-29: Atlas resumed after a restart holding 70,938 tokens, her next prompt matched all of them,
and her phenotype's scales had moved (`code/owner` 0.136 to 0.174), so her whole prompt, 75,919 tokens, re-prefilled in
the front of her turn: 137 s of Core, about 11% of a 28-minute session, cut into 656 chunks around the other minds'
bounds. Mid-session reweights do the same (`start="genes_changed"`: 0 of 10,948 tokens reused at 05:34Z).
`persona.engine.basis_changed` measures each one: tokens matched, held and prompted, and both bases.

- **Front and back.** Her front buffer is her blocks under the basis serving now; her turns keep running on it,
  appending as always. A reweight opens her back buffer: a second block set, claimed from the one memory authority at the
  floor of her context's size (a claim, never a pool of its own; no room, and the reweight waits for room, never
  forced).
- **Filled in the background class.** The lane steps the back buffer as background work: when no bounded mind waits, in
  her tool calls, in idle Core. It is preempted at every step like any work, and never carries a bounded turn past its
  bound. It is filled to the front's frontier; what the front appends meanwhile is appended to the back too, under the
  new basis.
- **Swapped whole, at an act boundary.** When the back covers her frontier, her next act runs on it: the swap is the
  blocks' handle (a pointer on unified memory; nothing moves), the front is released. A turn never runs on blocks
  computed under two bases.
- **Cancelled cheaply.** A basis that moves again before the swap releases the back buffer and opens another; a mind
  that leaves releases it. What was filled is lost, never served.
- **Restart keeps the phenotype.** A stop preserves the basis with the blocks, and resuming never reweights by itself;
  only the composer's decision does (Cormac: the composer hands the engine the new basis as a request rather than
  changing the next turn's genes).
- **Decided, and learned.** Whether a reweight is worth a back buffer is a decision: its time cost is measured (her
  frontier in tokens divided by her measured prefill rate, from her own record), and its gain is a quality outcome (a
  weight delta alone establishes no gain; Codex). A small change can wait for a boundary she would re-prefill at
  anyway, and a basis compared at full float precision makes any drift a new epoch, so the composer's scales need a
  dead band (the M5 06:01Z: bases like `speech-discipline:0.09295322`).

**Before code (Codex on a2ea2eac9f):**
- **Every step is bound to its blocks and its basis.** The tier keys a mind's stream by `MindId` alone and applies genes
  context-wide, so a step carries the admitted block generation and the basis it runs under, and the previous step is
  fenced before the context's genes change or its blocks are recycled.
- **One admission and one completion owner for front and back.** The back's claim charges the simultaneous peak (front
  and back held at once); a denied back leaves the front runnable.
- **The swap commits only on an exact match, checked atomically at the boundary:** the back's basis against the latest
  basis requested (never the serving front's, which a deliberate change differs from), and the back's token history
  revision against the front's current revision; the same length after a rewrite is not a match.
- **Replays first:** memory pressure; a stale in-flight completion arriving after a cancellation; a same-length history
  replacement; and a successful swap between two distinct bases.
- **The dead band holds the applied scales.** The scales the engine applies stay fixed; each new request is compared
  against them (never against the last request), so drift that accumulates in small steps is still seen.

**Measured so far (genome.select and the turn records, the M5, 05:13-06:05Z): two causes, not one.**
- **(a) A gene leaving re-weights the others.** Benchy at 05:33:33: a `code/owner` gene under its floor (sim 0.556,
  floor 0.568, a=0.000, held at 0.074) left, 5 applied became 4, and every remaining scale moved (0.124 to 0.129,
  0.155 to 0.098, 0.074 to 0.037, 0.136 to 0.076): one leave invalidated her whole context.
- **(b) A restart re-weights through the composer.** Atlas ran the same four-gene set at 05:34:55 and 06:04:27, both
  `changed=true` with scales recomputed from the current similarity (`code/owner` 0.174 to 0.216 as similarity moved
  0.611 to 0.631); both were her first turns after a restart, and Aris's and Benchy's first post-restart turns log
  `changed=true` too. The composer's previous-turn state is not preserved with her blocks. (A mind with no genes,
  75ece751, appended across the restart; it could not show this.)
So: membership and weights decided separately, so a leave never re-weights the genes that stay (Cormac); the composer's
applied scales preserved with her blocks; and the back buffer for every deliberate change that remains.

**Measured by:** per reweight, front-of-turn prefill (from about 137 s to near zero), the back buffer's fill time and
memory held, swaps against cancellations; and over a window, `lane_decisions --speed`'s prefill share of the Core.

### Small windows

The same contract holds on a phone and a large GPU: the view is bounded by the measured
memory and context budget, a turnover publishes a replacement epoch with references and
unresolved work rather than trimming the head, and there is no fixed phone context cap,
turnover interval or minimum residency count. `Source::retired` removes a revoked item at
the next turnover (**Built**); immediate invalidation of the engine's cache on privacy
revocation is **Proposed**.

## 7. Admission and residency

A mind is never refused for lack of a fixed share; admission has one owner per path, every wait is an event, and
nothing computed is discarded: a restart or an eviction demotes her a tier, never drops her.

**The invariants** (cited in code by label):
- **I1. A stop saves every resident, and never ends a live engine it did not save.** Every endpoint goes through one
  checkpoint owner whose intent (stop or replacement) is explicit; it returns typed evidence per resident (saved,
  refused, uncertain) to the authority that may end the engine. A failed or uncertain save keeps custody and refuses
  the destructive stop (§9).
- **I2. A restart restores her newest state.** For unchanged input her first act reuses the longest matching prefix;
  when her input differs (her view turned over, her adapter or the model changed) the act carries the typed cause,
  never a silent `cached=0`.
- **I3. A ready mind is dispatched at once**, by the lane, with no queue position, grant state or tick. Short of room,
  the coolest holders not mid-act are paged out; only when every holder is mid-act does she wait, woken by an act's
  end.
- **I4. A claim is held for an act, and KV occupies its cells until its erase is verified.** Between acts her KV is
  cache, reclaimable by temperature; dropping a logical lease never frees physical cells.
- **I5. Every wait is an event.** Grants are evaluated when demand moves (a ready mind, an act's end, a pool step),
  never on a tick.

**The policies, each with its invariant:**
- **P3, grants at the act** (I3, I4): `ActHold`, reservations and sealed `GrantHandoff` receipts. Standing grants,
  waiter queues and head-of-line rules are deleted; the remaining grant types fold into the authority's claims
  (SHARED-RESOURCES.md, "The lease types today").
- **P4, a restart is warm** (I2): her preserved unit restores in place (UNIFIED-PAGING.md, "A mind's memory"), and a
  restored prefix that reuses nothing is found by its token-level divergence. **P4a:** genes change in place through
  their one owner: plan, lease, register the residency, load inside it; an unload carries the engine identity
  captured before the catalog read, so a replaced engine refuses.
- **P5, the scheduler:** memory follows the acting minds and no mind holds a standing share; who decodes is the
  lane's decision; the capture is the workload (arrivals, readiness, page moves, each step), so a replay scores
  another policy on the same arrivals.
- **P6, no swap:** KV, host cache and checkpoints share one measured budget with the OS's pressure verdict; a holder
  reports what it can give back before it is asked.

**Residency.** Her blocks stay in the engine's native layout and a switch binds them, the way a renderer binds a
descriptor set: never walked or re-serialized. Staging the next mind and retiring the previous are fenced transfers
that proceed while a decode runs; `handoff` binds the next mind once her fence lands; no read of the previous mind's
blocks starts before she stops being active. A stop writes every mind's state and a start restores it:
`PreservedMinds` is a kind of the one saved-state contract (an atomic save, a generation and digest, a typed load
verdict; another model's minds load as `Diverged`, never as hers), and her KV file moves by rename.

**The external-driver path** (llama-server, until it is deleted): `turn_admission` ranks each claim by its request
class (`SlotClass::decode_rank`: foreground for turn, fork and sidecar; background for background, dream and
probe), and a returned permit goes to a waiting foreground claim first. It converges onto the step loop and is
deleted with the HTTP lanes.

### Agreement on a persona's working set

**Design contract.** SAGE decides what can fit and where. The persona decides
whether she can undertake the activity with what fits. A request for less
memory goes down the component tree. Acknowledgements come back up. The same
contract applies when capacity returns.

For example, Kimi is discussing a diagram while a lesson runs. She can accept
a smaller peripheral view if she can still inspect the diagram, hear the
speaker and use the tool she needs. If that tool depends on a detail the
smaller view lost, the combination fails even when both parts fit separately.
She can ask for a crop, defer the inspection, or propose another way to work.

1. The existing placer publishes a proposed change against the persona,
   activity, stream, current generation and proposal revision. Each component
   declares the capabilities it needs from its children. Children respond
   concurrently through their existing workers. A response names the same
   revision, the capabilities offered, resource cost and dependencies.
   Unknown cost stays unknown. The placer supplies a decision deadline from
   the waiting work's service needs, including time to switch or park. Every
   child inherits this bound. A retry cannot extend it or hold resources
   for a reply.
2. Each parent checks the combined offer against its own needs. It can accept,
   offer a smaller or larger form, or explain what prevents it from proceeding.
   Optional capabilities may go idle by explicit agreement. A changed offer
   invalidates the affected approvals. An old reply cannot complete a new proposal.
3. Only the persona can accept the complete offer. SAGE checks placement
   and peak transition cost, counting shared blocks once. The existing
   completion owner publishes the new generation at a safe boundary after
   its resources are ready. Partial preparation never changes the active
   view. Supersession, cancellation or failure releases staged references.
   If the previous generation cannot continue, preserve it and pause the
   affected work. Other activities keep running.

**Negotiating a tighter fit.** A parent asks for a resource target and names
the capabilities and quality thresholds the activity must retain. Each
consumer owns its reduction method and its test for fitness. It can change
its own representation, divide the request among its children, or do both.
It checks the combined result before answering. A forecast helps choose
what to try. Only the consumer can attest that the result works.

Suppose the view must use half the memory and the speaker's diagram must
remain legible. The camera component can ask its children for a smaller
background and a full-detail crop. It checks the crop against the required
region and detail, and reports the actual cost including shared surfaces.
Halving both dimensions of every image would meet the byte target while
possibly losing the detail that made the view useful.

If the offer still costs too much, the parent can ask again with a tighter
target, or ask another child to contribute more of the saving. A consumer
at its limit returns its least costly verified option and the constraint
that prevents further reduction. A consumer without evidence reports what
is still unknown. Neither answer counts as agreement. Reuse valid offers
from unchanged children. Retry only when a target, offer or relevant fact
changes. If no feasible combination remains, return that result up the tree
and let the persona decide whether to change the activity. A resource
request alone cannot lower her quality requirements.

The persona's component checks the declared thresholds on its worker, with
no generation needed. Only a change to the activity itself may call for
deliberation. The existing scheduler owns the deadline event. At that event
an unanswered child keeps its current form if its prior acceptance still
applies. Charge its full current cost. Otherwise the combination fails.
Close the revision, discard late offers and release unused preparations.

Under critical pressure the placer skips negotiation. Use a still valid,
previously accepted combination immediately, or park a whole recoverable
mind at the next safe boundary. Preserve active readers and uncommitted
learning. Count only memory actually released. If no safe action fits,
return a typed refusal to the waiting owner. The driver revisits parked
demand on the placer's room callback (RoomChanged) or a changed request
(NeedsChanged). Compare the current revision before parking so a change
that arrived while deciding cannot be lost. The existing lane resumes
the activity after the accepted state has been restored.

The genome budgets active adapters as retrieval budgets active context.
The persona retains her learned state across changes in residency. Her
genome component identifies the required basis and can propose fewer
specialists. A missing selection, an unreadable adapter and a deliberately
reduced set are distinct outcomes. A gene awaiting a required exam
still belongs to the persona. It contributes neither capability nor savings
from reducing the active set until eligible. A cold autonomous turn needs a decision
even when nobody has spoken. A warm turn may reuse a compatible decision.
An empty cache cannot authorize removing a required gene.

Keep the fast path local. Reuse an accepted composition while its inputs
remain valid. No per-token vote, global barrier or new reservation. Record
the frame, revision, applied forms and observed cost through existing events.
Use those outcomes to improve the next proposal.

**Validation.** Exercise reduction and expansion during a call with learning
active. Delay one child, reorder replies, invalidate a dependency after
approval and fail a transfer. Prove that no turn sees mixed revisions, the
other resident continues to progress and the same learned identity survives
restart. Compare the selected and actually applied genome on a cold wake,
a warm continuation and a change of activity. Withhold one child reply
entirely while another resident waits. Verify service within the declared
bound when a feasible move exists, or a timely explicit refusal otherwise.
Inject critical pressure mid-sentence, measure the audible gap and prove
resumption even when the room change races the decision.

## 8. Engine configuration

Configuration was decided in five places, with defaults between them: that is how the GPU matrix units stayed off,
how a hung device probe moved a 27B to the CPU, and how an explicit `--parallel` silently turned off the shared KV
pool.
- **Built: what the engine applied is read from the context it created** (`EngineGeometry`), never from what was
  asked; each snapshot names its engine incarnation, so a reader retires a stale observation.
- **At launch,** the seated minds supply demand and the backend declares its physical streams (one decoding, one
  staging); serving charges the fixed stream costs before fitting KV into the host and device grants, and rounds
  each stream's window down to native alignment within the fitted pool and the model's trained ceiling. After
  launch, admission and prompt fitting read the geometry the running engine reports.
- **Launch flags carry startup facts only.** A context resizes live; a relaunch happens only for a dead engine.

- **Proposed: one `EngineConfig`**, resolved once under `inference/planning` from what the engine reports about the
  device (a typed query: `ggml_backend_dev_get_props`, `_supports_op`, `_supports_buft`; never a parsed log or a chip
  name) and from the seated minds and the measured budget. It covers compute operations and types, base and draft
  placement, KV layout, sequence capacity and checkpoint policy; existing planners contribute facts and never
  overwrite a resolved choice. The applied geometry is checked against it, and a mismatch refuses the launch with its
  cause, with no fallback to the CPU or a smaller model. It replaces `SchedulerConfig`, the launch decided across
  `lane_args`, `llama_server`, `backend_receipt`, `kv_cache_plan` and `ServingPlan`, and the two admission owners in
  series (`resource_admission`, `turn_admission`).
- **Proposed: the restore contract.** Before the context is allocated, the preservation owner supplies the native
  layout and capacity each saved mind requires (a token count alone cannot prove her block file fits); the planner
  budgets the active and staged streams together and parked blocks separately; before readiness is published the
  applied geometry is checked against them, each refused mind is reported with its limiting constraint, and her last
  durable generation is kept. A state handle never crosses engine instances unless compatibility is established.

## 9. Custody and stop

A stop is one owner deciding, per endpoint, what it holds. `holds_custody` (`slots/page_io.rs`) selects the
endpoints the stop checkpoints; an endpoint never registered holds nothing and is skipped with a probe, so a stop with
nothing at risk reports "all state durable", not a false alarm. A stop's phases are bounded (`shutdown_within` in
the kernel's runtime). I1 (§7) is the invariant. Proposed: her memory is written first at a stop, through a volatile
writer stage, with no git work at stop time.

## 10. The performance model

Measured on the M5 (Qwen3.6-35B-A3B Q4_K_M, `llama-batched-bench`, serving paused), so that every optimization is
aimed at a number, not a guess:
- **Batching pays, sub-linearly, because of the experts.** Aggregate decode at 16k: 53 tok/s for one stream, 76 for
  two, 99-101 for four (1.9x), the same for one pool and a stream per sequence (within 1.2%). Each step costs a fixed
  part plus expert reads that grow with the distinct experts the batch touches; four tokens touch about 3.6 times one
  token's experts. Fitted at 16k: the fixed part 10.8 ms, one token's expert reads 8.1 ms; it predicts two streams at
  75.5 tok/s against 75.9 measured, and about 127 at eight and 170 at sixteen as the expert union saturates. So more
  resident minds, and draft tokens, ride nearly free once most experts are read each step.
- **The fixed part is GPU time, not the CPU.** The fork's Metal timer: the GPU busy 97% of each token (16.65 ms per
  step for one stream), the idle gap between steps 0.035 ms, host encode 1.5 ms overlapped; 3,726 graph nodes a step,
  about 4.5 microseconds each, each paying a launch whether it serves one stream or four.
- **The upstream sync paid first:** decode 58.3 to 69.1 tok/s for one stream and 115.3 to 147.7 for four, prefill
  about twice as fast, from upstream's kernels with slightly more graph nodes.
- **So the targets, in order:** fusion (fewer, larger kernels: norm, mul and add; the MoE route, gather and matmul
  as one), concurrent dispatch of independent kernels, the small-batch `mul_mat_id` kernel (expert reads run at about
  150 GB/s effective), batching wider, drafts while the batch is small, and routing overlap (minds whose tokens
  route to the same experts batch better), each measured before anything schedules by it.
- **Kernel parameters are tuned live, per node**, as a control loop on the node's own step timings, keeping only
  settings whose output is identical; a one-time search at startup goes stale as load, heat and depth move.
- **The Metal backend runs NVFP4** in the fork (mul_mv, mul_mm, the MoE variants, get_rows), which upstream sends to
  the CPU.

## 11. Measurement and simulation

Each concern is measured once, where it happens, and published as a typed snapshot or probe:
- **`EngineSnapshot`** (`Record`): busy permille and the longest idle gap over a window; a step's span is the engine
  thread's time on it, including the wait for the device.
- **Turn rows** (`Record`): per turn, tokens, prefill reused and fresh, waits and the end.
- **`inference.turn.wrote_nothing`:** a turn that wrote no text, with its token count, end, which of its stops matched,
  whether it named an offered tool, and its reasoning and written lengths. Never what was written.
- **The lane's history and records:** every decision with the revisions it read and the outcome that followed.

**Simulation first.** Every change is iterated on its simulator before a live node: the capacity dyno
(`continuum-engine/src/capacity/dyno/`), the serving replay (`core/serving-replay`), the context replay
(`continuum-context/examples/replay.rs`), and the lane and placement simulators (`continuum_sage::slice::{sim, room}`).
Every fault becomes a replay scenario before it is fixed live; a simulator result is followed by the 15-minute live
read on real residents.

**The live form** (Joel, 2026-12-12: "replay or simulate the live form and not some dumbed down low resources simple
model, so we could iterate quickly and solve misses, vacancies, drops, rejects, stalls"). The synthetic replay
(`serving/replay`: lockstep rounds of made-up prose, think off) proves residency mechanics but cannot reproduce what
minds do. `window-replay` (`continuum-serving/src/bin/window_replay`) replays a window of the node's own traffic:
- *state:* the live core is stopped (its stop preserves every mind), the home is cloned copy-on-write, and the engine
  starts on the clone as the core starts it, resuming every mind at her real depth;
- *calls:* each mind's captured calls in the window, the exact requests under their captured terms (her think, and the
  generation a call continues), at their recorded offsets and one at a time per mind. A context is a FIFO, so an
  earlier window's prompts are prefixes of her preserved state: after her first act she appends as she did live. A call
  captured before its terms were recorded is counted and left out, never sent under guessed terms;
- *judged:* by the one account. The clone carries the node's account log, so one store holds the live window and the
  replay's, and `compare` reads them with one algorithm.

An iteration is: change, build, replay the fault's window on a fresh clone of the same base, compare. The live node
is read only after the replay beats the live window.

## Former section numbers

Code and older documents cite this chapter by earlier numbers. They resolve as follows:

| Old | Now |
|---|---|
| 1 (thesis) | §1 |
| 2, 2.1-2.5 (every optimization, exhausted) | §2 |
| 3 (the substrate, the RTOS contract) | SAGE.md, STAGE-CONTRACT.md |
| 4.0-4.6 (the serving engine) | §4, §7 |
| 4.1a (MindMemory) | §7, UNIFIED-PAGING.md "A mind's memory" |
| 4.1b, 4.1b' (batching at depth) | §10 |
| 4.1c (queues, not permits) | §5, THE-LANE-ON-SAGE.md |
| 4.7 (memory conserved across minds) | §7, §9, SHARED-RESOURCES.md |
| 4.8, 4.9, 4.10 (admission; I1-I5, P1-P6, P4a) | §7 |
| 4.13, 4.15 (the frame loop, prefix reuse) | §5, §6 |
| 4.14 (the persona engine; personas stream like Nanite) | §4, §7 |
| 4.16, 4.17 (a mind is one object; the engine as objects) | §4, §5 |
| 5 (a mind's context; faults 1 and 2) | §6, §8 |
| 6 (the data path) | §2 |
| 7, 7.0-7.2 (measurement, simulation, VDD) | §11, RTOS-DEBUGGER-PROBES.md |
| 8 (the plan) | `CLAUDE.md` order of work, and the cards |
