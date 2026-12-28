# In-process learning: her frame with labels on

Owners: Fable (her genome's learning, the unit-stage parent, the fork's walk, the llama crate), Cormac (the correction
and course sources, the competence rule, the authority's ledger), Codex (serving, admission, the fence, review). Read
with [THE-WHOLE-MIND.md](THE-WHOLE-MIND.md) (§9 the genome, §10 three forms of learning), [SAGE.md](SAGE.md),
[STAGE-CONTRACT.md](STAGE-CONTRACT.md), [SHARED-RESOURCES.md](SHARED-RESOURCES.md),
[UNIFIED-PAGING.md](UNIFIED-PAGING.md), [THE-LANE-ON-SAGE.md](THE-LANE-ON-SAGE.md) and
[CONTINUUM-ENGINE.md](CONTINUUM-ENGINE.md) §1. The object model's chapter 0 (what RAGE learned, one price) and
chapter 6 (the genome) are on `fable/learning-l2-design` and are cited here by section until they land.

[Runtime architecture](../README.md#runtime-architecture)

**Contents**

- [The law](#the-law)
- [Why it is rewritten](#why-it-is-rewritten)
- [Who decides what](#who-decides-what)
- [The objects](#the-objects)
- [Where lessons come from](#where-lessons-come-from)
- [A lesson in frames](#a-lesson-in-frames)
- [Memory: one placer, pages by handle, never refused](#memory-one-placer-pages-by-handle-never-refused)
- [On and off](#on-and-off)
- [Checked against the engine](#checked-against-the-engine)
- [What is deleted](#what-is-deleted)
- [The order](#the-order)
- [Open questions](#open-questions)

## The law

Learning is inference plus a little: her frame on the Core with labels switched on over some of its rows. The model is
her served model as it serves (frozen, at its served quantization), with her genome's small trainable layer on top.
Only the backward through that layer is extra. A quantized frozen base under a trainable low-rank layer is QLoRA by
construction; the base is never copied, dequantized or reloaded.

Five properties, each a consequence of building it on the engine rather than beside it:
- **Her context comes from her cache.** A lesson's context is the K/V and recurrent state she holds, or an exact
  checkpoint of it. It is never prefilled again for learning; only the lesson's own rows run.
- **Rows in the frame.** A Core frame is a draw list: the bound mind's decode row, a prefill chunk, a lesson's
  labelled rows (object model 0.2, "A frame is built in passes"). A lesson is learned a tile of rows at a time, last
  tile to first (the exact walk), each tile an entry in some frame's draw list, chosen by the lane.
- **Time-shared like anything else.** Learning is a thread on the lane: runnable while she owes lessons, given its
  share from feedback, preempted at every tile boundary. Overload spreads a lesson over more frames; it never drops
  it (0.4, "Overload slows the clock").
- **Pages, not reservations.** Her learning state (the shadow, its optimizer, the walk's accumulator and
  checkpoints) is pages in the block layer, held by handle, moved by a link, placed by the one placer. Between
  lessons none of it is on the device. Switching learning on or off is a page move, the same as switching minds.
- **Never refused.** Learning keeps the four laws every consumer keeps (ONE-FRAME-ONE-MEMORY.md, "The laws that make
  refusal impossible"): every holding a page or a transient, a measured floor tile, room only from pages priced below
  the lesson, and an arena sized for the frame it composes. What does not fit now fits smaller or later.

## Why it is rewritten

The form on canary at 5138272ccc cannot work on an edge node:

| Defect | Where | Receipt |
|---|---|---|
| The bytes follow the reply, not the context | `core/llama/examples/lesson_size.rs` (M5, 35B, native attention backward) | reply:lesson 64:4096 1.72 GB, 256:4096 3.88 GB, 784:4096 10.10 GB, 784:16384 10.15 GB, 2048:4096 24.98 GB, 2048:16384 25.09 GB: about 12.2 MB per trained row |
| A lesson runs as one blocking loop on the engine thread, outside the lane | `unified_tier/learn.rs` (`learn`: `run.step()` until done, a `go_on` callback) | the lane never sees a learn unit |
| Memory is decided in the leaves: the trainer leases weights, optimizer and workspace itself and hands a `Fit` down | `inference/learning.rs` (`Load { fit }`), `training_trigger/{on_engine,seat_run}.rs` | a second picture of one memory beside the authority's |
| Learning is a seat protocol driven job by job: `Measure`, `Load`, `Seat`, `Learn`, `Checkpoint`, `Release` | same | 5090, #6292 build 2163: 11 loaded and released, 11 memory waits, zero steps, zero saves; #6293: 18 of 18 loaded and released, zero steps |
| The trainer is a node service fed text examples, not part of her | `continuum-dreaming/src/modules/training_trigger.rs` (a journal per persona, trait and base), `dataset/turn_to_example.rs` | the lesson's context is rebuilt as a prompt, never her cache |
| Learning from her own work is not built | `label_weight` has no caller outside `core/llama` | |
| Learning from work waits behind a credit gate | `continuum-mind/src/persona/training_producer/` | M5 health line, 2026-11-27: "credit accepted 0" |
| Dreams are a `BrainRegion` | `continuum-academy/src/cognition/dream_consolidation/region.rs` | |
| Learning state leaves the device as an encoding | `llama_opt_shadow_state_write` (a serialized write to a `FILE`) | a page move that serializes |
| Genes have a private memory owner beside the placer (deleted 2026-12-17: the engine loads a worn gene and leases its buffers) | `continuum-engine/src/inference/backends/llamacpp/gene_load.rs` | |
| The form that matched the engine was closed | #6203, "A lesson is her ordinary decode with labels", closed unmerged 2026-11-25 as superseded by the seat form | |

The tiled exact walk was built in the fork (`llama-context-learn-tiles.cpp`, `llama_opt_learn_tile`,
`llama_opt_learn_unit`, `llama_opt_learn_last_unit`). Its pricing and its scheduling as frames were marked "Proposed"
here and never built. Nothing below patches the live path. The objects replace it, and it is deleted in the same
change.

Kept, measured (64-row tiles against the exact step):

| Backend | Model | Result |
|---|---|---|
| Metal (M5) | Qwen3.5-0.8B-Q8_0 | cosine 1.0000; stride 1: 8 units, 440 rows; stride 4: 17 units, 824 rows; max 64 rows per unit |
| Metal (M5) | Qwen3.6-35B-A3B-Q4_K_M | 0.9976, equal to the untiled learn (production layout) |
| CPU (IntelMac) | Qwen3.5-0.8B, Qwen2.5-0.5B | 1.0000 in all four cases (Cormac, 1eb66d1db) |
| CUDA (5090) | Qwen3.5-0.8B | at the merged fork 9f2477f49: CPU-only against CUDA, cosine 0.999569 whole and 0.999627 tiled, 319,488 adapter elements (Codex, 2026-11-27 17:29Z); 0.31 and 0.33 at 398bf318d before it |

## Who decides what

One owner per decision. Learning owns none of these; its objects only declare.

| Decision | Owner | What learning's objects provide |
|---|---|---|
| Every byte on every tier | the placer over the one authority (`place::PlacerCore`, `ResourceDaemon`) | `Resident` reports: rows, ways, costs, what each row requires beside it |
| When a page moves, and by which link | the Streamer, its `prefetch` use case | the walk's pages, named in the order it will touch them |
| Which entries make the next frame, and their units | the lane (`decide::cases::lane`, `driver/lane.rs`) | a lever (rows) and the cost of a tile at a unit |
| What matters, and how much | the one importance over her parts: her hippocampus's active engrams, weighed by her amygdala (THE-WHOLE-MIND §9) | a lesson's value is read from it, never computed by learning |
| What her genes are, which gene a lesson trains, adoption | her genome | the methods below |

Until the object model's `Demand` (chapter 3.8) is built, a lesson's price reaches the lane as its stage's `Need`
and reaches the placer as its rows' `Qos` and wait. When `Demand` lands, a lesson becomes one: its essential is its
whole labelled piece committed as one update, its progress is the tiles done, its switch cost is its pages.

## The objects

Parents first: each shared pattern is a parent that does its work once, and learning's objects are leaves that
declare their difference.

**`UnitStage`, the parent of long work on the Core** (STAGE-CONTRACT.md, "Units", whose intermediate parent this
is). A SAGE `Component` whose work divides. The parent owns everything shared:
- one elastic claim on the compute arena, sized to its current unit and resized when the unit changes, never asked
  per frame (`hold_elastic` and `ShrinkHolder`, in #6287, are its adapter onto the authority);
- the yield point at every unit boundary, and the control receipts (`Paused`, `Yielded { residency_kept }`,
  `Cancelled { committed_effects }`);
- `did <= unit`, asserted where the completion lands;
- a shrink answered by a smaller unit at the next frame, down to `least`, then a yield with its pages kept;
- its rows folded into its owner's report.

```rust
/// Long work the lane runs a unit at a time. The parent does claims, yields, receipts and reports.
pub trait UnitStage: Resident<Place, Bytes> {
    type Unit: Quantity;
    /// How the work divides: least is the smallest unit it is correct at (measured), left what remains.
    fn lever(&self) -> Lever<Self::Unit>;
    /// What one unit costs, allocating nothing: its transient scratch and its time, from its own measure.
    fn cost(&self, unit: Self::Unit) -> UnitCost;
    /// Put one unit's rows in the frame the lane is building. Never more than the unit.
    fn draw(&mut self, frame: &mut FrameList<'_>, unit: Self::Unit) -> Did<Self::Unit>;
}
```

Her prefill is its other consumer (`driver/prefill_rate.rs` moves onto it), so the parent is extracted at its
second instance.

**Her genome**, the object (THE-WHOLE-MIND §9; object model 6.1). A `Resident` of her mind, and a tree of parts:

```text
Genome                 her genes as states of one object                      continuum-genome
├─ genes: GeneSet      the genes she wears, at their weights in her phenotype; stable genes are shared archetypes
├─ shadow: Shadow      the small layer she learns into, above her stable stack, never a copy
│  └─ LearningPages    shadow weights, optimizer moments, step count: pages of her genome's region
├─ lessons: Lessons    her lesson queue: spans offered by her parts, priced by her importance
├─ walk: Option<Walk>  the lesson in progress, a UnitStage (below)
├─ snapshots           immutable candidate genes at an optimizer boundary
└─ lineage             parents, data, base, exams, wearers
```

Its methods are the only way learning changes her: `grow(basis) -> &mut Shadow` (a fresh shadow made in memory, or
forked from a parent gene), `commit(update) -> Generation`, `basis_for(competence) -> GeneBasis` (today's
`competence::decide`, moved to its owner), and `adopt(snapshot)` after its exam (a pointer swap between frames).
How an update spreads across the genes active in her phenotype, by their weights, is the genome's (THE-WHOLE-MIND
§10, "learning spread by weight"); the shadow is its first form.

**The walk**, the lesson in progress. A `UnitStage` whose unit is rows, and a `Resident`:

| Row | Residency | Varies | Ways |
|---|---|---|---|
| shadow and optimizer (her genome's `LearningPages`) | Pageable | `Elastic`: a tile needs only the slices of the layers it trains | `cache_out` by link, paged back before her next tile |
| K/V gradient accumulator for the lesson's span, and the recurrent-state gradient carried across tile boundaries on a hybrid's linear-attention layers | Pageable | `Elastic`: a tile reads and writes only its rows' slice | `cache_out` by link |
| recurrent checkpoints | Pageable | `Elastic { floor: one }` | `collapse`: fewer checkpoints, priced in replay time; `cache_out` |
| a tile's scratch | Transient, in the Core's compute arena, which the placer sizes for the frame that composes it | sized by the unit | the unit itself |

Its `Requires` names what each row needs beside it (her K/V for the lesson's context, her genes at the lesson's
basis), so the placer never frees one without the other.

**The walk cannot touch her live tail, by type** (Codex). Her identity and continuity survive every change in what is
resident, so the walk's API holds no write to her sequence at all:

```rust
/// The rows a lesson learns from: read-only views by handle (her K/V pages, the capture), never her sequence.
pub struct LivedSpan<'a> { /* page handles, positions, the adapter generation, and each row's routed experts, as lived */ }
/// What the walk may write: its own pages (accumulator, checkpoints) and its tile's scratch.
pub struct WalkScratch<'a> { /* transient and walk-owned pages only */ }

impl Walk {
    fn draw(&mut self, lived: LivedSpan<'_>, scratch: WalkScratch<'_>, unit: Rows) -> Did<Rows>;
}
```


**Routing is part of what was lived** (Cormac, on the 35B). On a mixture-of-experts base, a near-tie in a row's top-k
can choose a different expert when the arithmetic differs slightly (a tile of 64 rows against one of 512, CPU against
CUDA), and the discrete choice turns a 1e-4 difference into a different function. The walk therefore replays each
row's expert choices as recorded when she lived it, never routing it again: it trains the function she served,
deterministically, and skips the router's top-k. The recorded choices ride with the span (a few bytes per row per
layer), captured where serving already computes them.
Rewinding recurrent state happens in the walk's scratch, reconstructed from a checkpoint; her own state is never
restored over. While she speaks during a lesson, serving owns her advancing tail, the walk reads only the span it
named, and a turn appended after that span is untouched by construction. The commit introduces a version boundary,
and the context owner validates cache reuse across it.

**Engineering uses the same machinery, with nothing held back** (Joel). The rule above is the runtime product's: the
installs no one is working on, where a mind's continuity is the point. Engineering on a development node is dirty by
design. Restoring a checkpoint, rewinding or replaying a mind, corrupting or deleting a persona to reproduce a fault
are ordinary tools there, with no grant to ask for. They act on the same state, frames and pages as runtime, so a
captured failure replays faithfully and one thing can be varied at a time.

**Where a lesson learns today** (`driver/lesson_stream.rs`, 2026-12-11). Until `LivedSpan` exists, one rule in the
driver keeps her live tail untouched: every lesson learns on a stream of its own, a pool sequence bound beside her
as a one-off under its seat's id, with her genes and her shadow. (Until 2026-12-25 a lesson whose whole context she
held learned on her own sequence; 0 of 672 lessons on two nodes' journals took that place, and with her turns served
between a walk's units her turn would decode into rows the reply still owned, so it is deleted.) Its context is prefilled there, forward only, in batches that
yield to a waiting turn and keep what they decoded on that stream. Her history is never cut for a lesson, so the
refusal `WouldCutHerContext` (#6286; 7 of every 8 seated corrections on the M5, 2026-12-11) is deleted. Open: the
stream prefills its whole context once, because her prefix is not forked into it (a hybrid needs a recurrent
checkpoint at the fork point, and the fork's share verb works only inside a pool while production runs streams: see
"A lesson borrows her head" below), and it is not preserved across a stop.
The fork's first customer is a hybrid mind's lesson of an older act: she holds its whole context and it still
prefills on the stream. A stream resumes a yielded prefill only under the same genes and the same tokens.
Measured on the M5 (91a4205922, 2026-12-11 03:57Z): the corrections refused before share 1 to 32 tokens with her
cache and their contexts are 7.6k to 69k tokens (a measure of the re-rendered lesson, not of her cache: below); and seated lessons ran only in the
first 32 s after boot (38 jobs, then none for 3 minutes with jobs waiting): the driver gives a job the Core only
with no turn in flight or when the lane owes the background class between generations (`lane_core.rs` `decide`:
owed only when the queue's room holds one job). Over the ten hours before, that was 3 to 41 owed steps and 17 to 63
lesson jobs an hour, a job one 2,048-token batch: about 77 batches for those seven contexts.
`learning.lesson.own_stream` records each lesson's shared, context and held tokens: the sizes the fork is built from.

**A lesson borrows her head** (design, Fable with Codex and Cormac, 2026-12-26; nothing below is built except where
marked). The law's first property is not met today: a lesson prefills its whole context on its stream. Measured on the
M5 (1b091ba315, 16:50 to 17:30Z): Aiko's lesson, 11,520 context tokens for 915 reply rows, and Benchy's, 198,313 for
8,237, prefilled at about 5 tokens a second between turns' steps, visits of 61 to 77 rows taking 3.3 to 3.8 s; the
second would take about nine hours to reach its first trained row. On the 5090 the same prefill moved 2.19 TB of K/V
and recurrent copies in fifteen minutes (Codex). Two causes, and the note above misread both:

- *The lesson's tokens are rendered again from text* (`continuum-genome` `learner/example.rs` `learn_messages`, then
  `persona_scheduler/lesson.rs` `render`), so they leave what she was sent early: her own earlier turns are spliced
  into her view with their reasoning and rendered without it, the request's tail tools, tool choice and schema are
  not carried, and images are dropped (Cormac, read at 56d1601440). The lessons above share 2,252 of 11,520 and
  9,739 of 198,313 tokens with her stream. "Share 1 to 32 tokens" (2026-12-11) and "8.8%" (2026-12-25) measured
  this mismatch, never her cache. A re-rendered reply is also a correctness fault: its targets may not be the tokens
  she wrote. The fix is the capture's (card 28306011): a lived turn keeps the ids she was sent and wrote, by
  reference, with the stream, generation, model, vocabulary and genes it was served under; a turn whose prompt
  held a private block keeps identity and counts and withholds the ids. Old text rows are historical coursework,
  never re-rendered as lived.
- *Nothing shares her rows with the lesson's stream.* The fork's `llama_persona_share` takes a head by reference
  only inside a pool, and production runs a stream a mind (`KvLayout::Streams`, `driver.rs`), so it refuses on every
  node. Built for the pool: the sparse-attention memory (Qwen4's indexer cache) now shares a head too, and
  `test-walk-exact` `WALK_LIVE_SHARED` holds a lesson on a borrowed head to the walk's exact step (sage #228: CPU,
  two fixtures, six cases, cosine 1.0000, donor byte-identical). It removes no prefill in production.

The form on streams follows what a stream already is, a page table over her storage (UNIFIED-PAGING.md, "Paged K/V
below every model"):

0. **The donor is the stream the turn was served on** (`Served.stream` of the capture), not the stream she is on
   when the lesson is placed: a lesson of another activity of hers compared with her current stream shares nothing
   and says so wrongly. A parked stream's pages are hers to read without binding it; a stream no longer held is
   named.
1. **Whole pages below the head are hers, read where they lie.** The lesson stream's table entries for those pages
   point at her storage pages, read-only: no byte moves. That is every paged tensor of hers, the sparse-attention
   indexer's keys with K and V. The indexer writes: a pool's key is written into its last member's row, so a borrow
   never starts with a regroup of hers pending below the head (she pools hers first, or the borrow is refused by
   name); in a pool both may write a shared cell, on streams it would be a write into her page, so that case has
   its own expected answer in the validator. The page the head lies
   in is the lesson's own copy of its rows up to the head (at most one page a layer), because her next act appends
   into that page and the lesson writes past the head in it. Her recurrent rows come from a checkpoint she took at or
   below the head (`driver/history.rs` already keeps them at her view ends, her settled front and a ladder of rungs,
   each with its end and genes); the lesson decodes forward only from that checkpoint to its first scored row, and
   those rows are counted as replayed. The head ends before the first scored input: her prompt is `prompt_tokens`
   long and the first scored input is `prompt_tokens - 1` (Codex).
2. **The borrow is a lease on her pages**, held by the lesson through its walk under the one cache owner. The pager
   never ends a borrowed page's residency under a walk, and her storage stays mapped while a lease stands.
3. **Her cut below a borrowed head revokes the borrow, by name.** The owner that drops her checkpoints at a cut
   (`History::cut`) ends the walk where it is: nothing applied, the lesson offered again, the revocation counted.
   Copy on her write is built only if that count says lessons are lost often.
4. **A discrete GPU is another adapter of the same verb.** Where device pages cannot be mapped twice the head is a
   device-side row copy: bytes, so priced by the cache owner like any other (unmeasured: rows times row bytes over
   the device's measured copy rate, against the prefill it replaces).

A lesson with no checkpoint of hers at or below its head, or under other genes, prefills as today and says which.
Acceptance, before any live node: `WALK_LIVE_SHARED`'s six cases on the streams layout (the head inside a page and
inside an indexer pool, the donor moved on, cut below the head, a regroup pending, either release order), her served
K/V and next logits unchanged, then the M5: prefilled context rows per lesson and time to the first trained row,
before and after, on the 35B.

**One fork verb, three callers** (design, Fable with Codex and Cormac, 2026-12-27; built for her in-work rows,
below, on fork d7dc7c326c; the lesson caller is `driver/lesson_head.rs`, not yet wired to a seated lesson). The borrow above is
not a lesson's own mechanism. Three things need a stream that begins as a copy of a resident stream's past and then
goes its own way, and each was about to build it: a lesson (above); a replay arm, which asks what she would have
answered had an earlier item of her view been different; and a one-off of hers (a review, a dream) whose prompt opens
with her head. The verb is one, in the fork and the scheduler, owner Fable:

```text
fork(parent: stream, at: a checkpoint of the parent's, basis) -> child stream | Refused
```

- **What the child holds.** Steps 1 and 2 above, for any caller: table entries for the parent's whole pages below
  `at` (read where they lie, no byte moved), its own copy of the page `at` lies in, the parent's recurrent state from
  the checkpoint at `at`, and a lease on those pages and that checkpoint. Everything past `at` is the child's own. Its
  marginal bytes (the one copied page a layer, the checkpoint if it is copied, its own tail) are charged through the
  pager like any stream's.
- **`at` is a checkpoint, never an arbitrary row.** A hybrid's recurrent state exists only where one was taken
  (`driver/history.rs`: her view ends, her settled front, the ladder's rungs). A caller that differs from the parent
  at row `d` forks at the deepest checkpoint at or below `d` and reads forward from there; those rows are counted as
  replayed.
- **Conditions** (Codex, 2026-12-27): the same authorized principal and activity as the parent's turn (an external
  driver's streams are never a parent for a resident's, nor the reverse); the child's input equal to the parent's
  token for token up to `at`; the same model and applied genes at `at`, meaning the genes' actual revisions and
  scales (an optimizer update to the same handle is another revision); K/V and recurrent state taken at the same
  boundary; the parent's pages and checkpoint leased, immutable, until the child completes or is cancelled, and
  released only after native access to them has completed. Equal token ids are not an equal prefix across an image:
  a span that was projected binds its capture generation and sequence, crop and fit, projector version and positions,
  or the fork is refused at that span.
- **A refusal is typed and costs the parent nothing**: no checkpoint at or below, another basis, another principal,
  the parent no longer held, a regroup pending below `at`. A caller that holds its whole input in its own right then
  reads it as today and says which refusal it met; a refused principal, or a caller holding only a continuation's
  tail, reads nothing. For a past turn, "the parent's state then is not available" is its own answer, never a
  measured zero of shared rows.
- **The parent is untouched, proven**: after sibling children with different tails, after a refused fork and after a
  child cancelled part way, the parent's next logits and its checkpoint are byte for byte what they were (the
  `WALK_LIVE_SHARED` cases above, on streams, with those three added).

The callers, in the order they are built:
1. *A lesson*: `lesson_stream` forks the stream its turn was served on (step 0) in place of prefilling. Gate: prefilled
   context rows per lesson and time to the first trained row on the M5's 35B, before and after.
2. *A replay arm* (`cognition/replay-request`): a third identity beside `isolated` and `resident`, forked from her
   stream, with typed edits bound to the captured turn. A resident's captured call is a continuation: its messages are
   only that turn's tail (Atlas, the M5, 2026-12-27 07:13Z: 32 tail messages of a 519-message view, 90,142 input
   tokens). Its whole prompt is read back in ids (`continuum-capture` `LivedTurns::prompt`, Cormac), so an arm runs
   today without the fork, read whole on a one-off stream (about four minutes an arm at that size with the Core to
   itself); the fork makes an arm cost only what follows its first edit. Her own stream, memory, history and
   learning are never written.
3. *A one-off of hers*, when the one-off lane is built.

What the verb does not give (measured 2026-12-27): a lesson older than her present head shares only the bytes before
the first changed tool with her stream (the M5: 2,252 of 502,068 and of 198,313 tokens; the 5090: 70 of 27,867 and of
33,948), because its turn was served behind another head. Only her state from then would serve it. Open, the cache
owner's to price (Codex owns the pricing): keeping the checkpoint a turn was served from when that turn is accepted as a lesson, by
reference, against the read it saves; and the order lessons are taken in (Cormac's `next_lesson`), which decides how
many meet a parent that still holds their past.

**Her work learns beside her stream** (Fable, Codex and Cormac, 2026-12-27; card e3b4760d). A labelled row adds her
shadow to what the row computes, so its K/V cells and the recurrent state after it are not what her worn genes
compute. In-work learning labelled her newest prefill rows on her own sequence, so those cells stayed in her context,
were attended by every row after them and were saved with her. Codex measured it on a small model (two arms that
differ only in whether the middle eight rows learned: the next served row's logits moved 0.000228, and 0 with the
rate at 1e-15); on the M5 one mind held 3,737 such steps when her thoughts degraded (inferred as the cause, not
proven), and in-work learning was switched off there (#6654).

So a chunk that learns is the second caller of the fork verb above. Her stream decodes the chunk unlabelled, like
any other; her point before it is taken first into one buffer kept for her; then the same rows are decoded with their
labels on a branch, a sequence bound beside her that takes her state at that point, commits the step into her shadow
and is emptied before anything else runs (`Execute::submit_branched`, the tier's one verb for it on every backend;
`driver/in_work/branch.rs`). The branch holds nothing between steps and leaves its stream at the next switch as a
finished one-off does. It costs the labelled rows a second decode and one checkpoint take a step. A chunk whose
branch cannot be had (every stream taken, her point refused) is served and not learned, said as
`learning.in_work.unlearned` with its reason; her turn never waits and no mind at work is moved out for a branch.
A branch that will not empty stays on the lease list of `driver/lesson_head.rs`, so her next cut lets it go first.
The gate is `tests/shadow_cells.rs` in `continuum-persona-llama`: the row served after a step reads the same whether
or not that step learned, on Metal and CUDA. Not built: both decodes in one engine step.

**One shadow for all of her streams** (Fable and Codex, 2026-12-19). Her shadow is a part of her genome (above),
so it is one per mind. Built for her in-work shadow: the driver holds it under her own id, one for every stream of
hers (`driver.rs` `shadows`, `driver/in_work.rs`), and her kept pair is one per mind and model
(`driver/in_work/kept.rs`). Before that it lived in each engine stream's unit, keyed by the stream's id: with two
streams a mind (her own and her mind room's) that was two optimizer histories, and what she learned thinking
privately never reached her acting (the M5, probes kept to 2026-12-19 02:40Z: `learning.in_work.committed` 54, 90
and 7 on three minds' mind-room streams, beside 160, 2 and 160 on their own). Since 2026-12-25 each activity
continues its own stream (THE-WHOLE-MIND §7, "The engine cut"), which that keying would have made one history per
activity. The seated-lesson rule below is built as marked; provenance and sealing are still proposal.

The rule: everything she lives is hers to learn from, her private reflection included (Joel, 2026-12-19: "Having a
mind room learn is ideal"), and what she learns is hers in every activity.

- *Owner and stream are different keys.* A stream (`continuum_base::mind_room::Stream`) says whose it is. Her K/V,
  held view, seam, continuation, checkpoints and what is in flight stay keyed by stream. Her shadow, its optimizer
  block, its pace and its kept pair are keyed by owner, in one table the driver holds; the unit's learning slot
  goes. At a prefill step the driver attaches her one shadow to whichever stream of hers is bound.
- *A seated lesson* binds a stream of hers that holds the lesson's context (`lesson_stream::place_of` decides, as
  today, over her bound streams), otherwise the lesson's own stream. It never creates a stream under her persona
  id to learn on, and "the stream she last used" is not evidence that it holds the context. Built 2026-12-25
  (`driver/learning.rs` `learn_placed`): it binds the stream she is on (`residents::Hosted::on`, the one her last
  admitted turn continued), `place_of` decides there, and a lesson lived in another activity prefills on its own
  stream under the genes of the one she is on. A seat told before any turn of hers on this Core is not measured: it
  waits in the driver holding nothing (`measure_placed`, counted by `learning.seat.awaits_her_turn`), and her first
  admitted turn measures it, so nothing is refused and nothing is told again. Her admitted turn alone says where she
  is, whether or not a hosting was said for her: read from her hosting, which nothing in production says yet, every
  seat on every node waited until its engine stopped (2026-12-25, card f95fb201). Open (card 08981f5c): `place_of` over
  every stream of hers, and the lesson carrying the stream and applied genes of the turn it was lived in.
- *Provenance rides with what is learned.* Each committed step records the stream it came from and whether that
  stream was private. The record commits atomically with the kept pair, and follows everything derived from it:
  moments, checkpoints, snapshots, generations.
- *Private learning is sealed, and sharing is her act* (PRIVACY-OF-THOUGHT §5). A generation whose provenance
  holds a private step is never exported, published to a catalog or offered to another mind unless she chose to
  share that generation. Selection (what she learns, at what weight) is her memory's and her parts', by SAGE
  events; replay deduplication and attribution are separate from it.
- *The shadows already kept under mind-room ids* stay where they are, isolated: not resumed into her one shadow,
  not exported, not deleted, until she can choose.
- *Fairness and service are charged to the owner* (the lane; Codex), so more streams buy no priority.

Checked before a resident gets it (the last three are Codex's, on 8ea21bd35d):
- a lesson learned in her private stream changes her answer in another activity after a restart, against three
  controls: her shadow frozen, a plain reload, and another mind, whose answers are unchanged. A changed answer and
  an improved answer on unseen tasks are reported separately;
- no artifact with private provenance appears in a published catalog;
- one optimizer history per owner across A, B, A and a restart;
- two streams of one owner in the same step never update her block twice and never serve a half-updated
  generation: the update lands at the existing completion boundary, with no reservation;
- her shadow is never attached for an update on one stream while a walk of hers on that adapter is parked on
  another (the fork's park and resume tickets name the sequence): checked by A, B, A with a pause mid-walk, reading
  steps, lease count and each stream's K/V;
- a crash between the pair's write and its provenance's leaves a whole old generation or a whole new one; a pair
  whose provenance is missing is never publishable.

Residency (Resident, Transient, Pageable) is SHARED-RESOURCES.md's "Residency over time"; it is not yet a field of a
`Resident` row, and slice 3 adds it there, once, for every holder.

**A lesson is the tokens she lived** (design, Cormac with Fable and Codex, 2026-12-27; card 28306011; not built except
where marked). What a lesson from her own work is, who keeps it, and what of hers never enters it.

*Measured.* Lessons render the captured request again from its text, and the render is another prompt. It leaves the
stream its mind is on at one fixed place: token 2,252 on the M5 (575 yields), token 70 on the 5090 (104 of 104
observations). That compares a lesson with the stream hosted now, never yet with the same turn's own ids, so that the render
is the cause is inferred until that comparison is made (the first refutation below). A followed act's capture is its tail alone (#6441), so since 2026-12-18 such a
lesson lacked the conversation it answered; #6639 stops those. Captures are kept by retention, and disk relief removed them
all on both nodes on 2026-12-27 (#6641 ended that). And of 24 completed continuations on the M5, 10 were withheld, all of
Aris's: a prompt that carries one private block keeps none of its ids.

*So the capture is not where a lesson lives.* It is a debugging record: bounded, readable by an operator, and right to
refuse a private prompt. A lesson is her record of her own work, and her journal keeps it.

1. **Taken at the turn's end, in the node.** The engine already says a turn in ids as it ends (`Lived`: `Served`, `Sent`,
   `wrote`; built, #6619). Her training journal takes it there, beside the capture and never through it. Nothing is
   rendered, and nothing is read back from a log.
   The hand-over is `inference::kept_turns` (built; a keeper is seated by the journal's component, not yet): the keeper
   the node seats once is told every turn of a resident stream as it ends, captured or not, with whether the owner of its
   prompt said it carried a private block (`DispatchTerms::privacy`; her mind room's stream is always private), and is told
   once, before a restored stream's first turn, what it holds through its last answered generation. A turn it is not told
   of (a prompt with an image's rows, a replay arm) ends that stream's chain by itself: the next act names a generation
   the chain does not end with. What keeping a turn with pictures would hold is proposed in
   [SAGE-MEDIA](SAGE-MEDIA.md#a-picture-in-a-lesson).
2. **Kept as bytes, by her journal, until learned or withdrawn** (`continuum-lived`, built; nothing writes it yet). A chain
   is a stream's turns since a whole prompt, one append-only file of native `i32`, a frame to a turn. A row holds the turn's
   name (stream, file, place, where her reply begins, its end), so a file begun after a rewind or a new start names nothing
   old; never ids as text, and never a digest of them: the row is plain, and a short private text can be guessed against its
   digest. The seal proves the bytes instead (3). They are durable before the row is admitted, so a row always reads. A turn
   that does not begin where the chain ended (ids missing, or her stream rewound) ends it by name, and the next begins at a
   whole prompt. **A restart does not break the chain** (Fable): the ids the stream holds as its first turn begins are
   compared with the file's, and it goes on where it was. Whose the content is goes with the chain, sealed with it: once
   anything only she may keep was in view (4), no later turn of that chain is taught, after a restart either. A stream with
   no file that matches waits for her next whole prompt. A file is let go when no row
   names it, nothing in the process is using it, and the stream has a newer chain. This is a tracked class with its own
   horizon, exactly those conditions, so relief can never take what a row still names. The engine hands a turn to her journal
   and to nobody else: raw ids are on no bus (Codex).
3. **Sealed, every byte, under her key** (`mind_seal`), private blocks or not: one rule, no second path. The seal binds the
   stream, the file, the turn's place and its counts, so a frame altered, moved or renamed does not open. A mind with no
   seal on this node has no lived lessons there.
4. **Her private blocks are out unless she says otherwise.** PRIVACY-OF-THOUGHT 5: no training on private content without
   her consent, per item. So the record marks the spans her private blocks filled, as the prompt was laid, and a lesson is
   her ids with those spans cut at their own seams. It is then not the exact prompt she was served, and it says so
   (`Cut { spans }`): it is measured apart from whole ones, and it no longer equals `Served`. Zeroing the loss over a private
   span is not enough and is not offered: the reply's rows still attend to it.
   **An echo is private too** (Codex). With a private block in view, what she writes may repeat it, and her later prompts
   carry what she wrote. So origin travels with the ids, turn to turn: a span is *hers alone* if it is a private block, or
   if she wrote it with one in view and never published it. Her reasoning is that. What she said in a room others are in
   she published, and publishing is her act (PRIVACY-OF-THOUGHT 4): exactly the span that was delivered, by its delivery
   receipt, to that audience. A failed send published nothing, a scoped message is not public, and an outward effect does not
   publish the arguments of the call that had it (Codex): with a private block in view a call's arguments and its result are
   hers alone. Who may see a span and what may be trained on or exported are two rights, kept apart. A turn with a private
   input keeps the labels she did publish. Spans that are hers alone are cut from the prompt and are never
   labels. A boundary that cannot be placed exactly, or an origin nobody recorded, counts as hers alone: a turn with one is
   not taught.
5. **What she may consent to.** An act of hers, naming the turn, never a setting and never asked for by the trainer. The
   gene learned from it, and every gene that descends from or is composed with that one, is private: sealed at rest, worn by
   her alone on her own node, refused by every export, publish and grid path by its type. A gene is private if any
   ancestor lesson was; the ancestry is on the gene (Codex), and on its optimizer moments, its checkpoints and every cache
   made from it, across a restart. A gene whose ancestry cannot be read is private, never public. Consent can be taken back
   until the lesson is learned: it is read again as the lesson is told, not only as it is staged.
6. **In the engine a lesson has two forms.** `Told { messages, tools }` is coursework, rendered as today. `Lived { served,
   tokens, reply_from }` is handed down as it is: `served.model` and `served.vocabulary` must be the engine's, or it is
   refused by name. One longer than the seat is refused by name, never collapsed. Labels are `wrote` from its first id to
   its end token, so a target is a token she wrote. `Rendered` gains `lived_on: Option<Served>`.
7. **What the fork may borrow** (the verb above). The donor is `served.stream`, seated, or the fork is *unavailable* and the
   lesson reads. The two share the longest prefix of the lesson's ids that stream still holds under the same model, vocabulary,
   genes and positions; the head is her nearest CHECKPOINT at or below its end, because her recurrent state exists nowhere
   else (Fable). Whole pages below the head are read in place and the rest is decoded forward. "The same genes" read strictly
   is no row at all once her first step commits, since every step changes them: what a shadow a few steps on may borrow from
   the genes before it is open, Codex's to price, and its validator is the loss and gradient against a full read. For a cut lesson that is at
   most the rows before her first private span: past it the stream's rows were computed from what the lesson leaves out.
   So where her private blocks lie in a prompt sets what her lessons cost, and they belong as near its end as her view
   allows.
8. **Not taught as lived, each by its name and counted by node:** a chain that does not verify, a turn another node served,
   another vocabulary, no seal, and an image in the prompt. The image is open, not decided: its positions cannot be replayed
   from ids, and its span would have to bind the capture, the crop and the projector it was read through (Cormac).

*What would refute it, before any of it runs on a node.*
- The same turn, its lesson's ids against the ids served: equal to the last one, and no split at 70 or 2,252.
- A cold start after every capture is deleted: the staged lesson still reads, every id. One of two rows naming a range
  is learned, and the other still reads.
- A synthetic secret in a private block, never a real one: absent from the lesson's ids, from every probe and from every
  file unsealed. The same secret echoed by her in reasoning, in a call she made to herself, in its result, and so in her next
  prompt: absent from every later lesson. Also a call whose private input is not shown in its
  effect, a scoped message, a send that failed, and a public reply that quotes part of it: only the delivered part is a
  label. With consent given and then withdrawn before the lesson is told: not taught. And a
  gene trained on the cut lesson does not say it on held-out questions that ask for it, beside a
  control gene trained with it, which does. The control is what shows the question can find it.
- An export of a private gene, and of one composed with it, does not compile or is refused, and says which ancestor.
- Learning: lived lessons, the same turns rendered, and a frozen base, on tasks and days none of them trained on, at equal
  engine time. If lived is not better than rendered the exactness was not worth its bytes, and this says so.

*Order.* The engine's `Lived` form and `lived_on` (Fable's caller needs only these); the journal's bytes and the turn-end
tap; private spans; then consent, which nothing before it needs. Until spans are marked, a turn with a private block is
not taught as lived.

## Rooms within her memory budget

The persona persists as she moves from work to a course, a dream, and back. A room identifies the activity, its participants, what each can perceive, and where effects belong. Joining one acquires no GPU memory by itself. Her private mind room is where she chooses her focus. Its sealed deliberations stay outside training captures. Her components communicate on her bus. See [The whole mind, §7](THE-WHOLE-MIND.md) and [the academy room design](ACADEMY-EXAM-ROOM-POSITRONIC-SURFACE.md).

| Activity | What the participants do | What the learner retains |
|---|---|---|
| Course | The student practises in the course room. When she needs help, she can take the teaching role herself or ask another participant. Each activity has its own view. Turns on the same loaded base share its weights. | The student's capture references the demonstration she perceived, her attempt, and its provenance. Practice and exam tasks keep distinct identities. |
| Dream | Her hippocampus recalls eligible engrams and varies an experience. She can try a different act inside the dream. | The dream carries its source engram handles and its own outcome. An imagined result cannot establish that a real tool succeeded. |
| Return to work | She resumes her work activity under her stable genes. | An unseen task with a verifiable outcome tests whether the candidate helped. A dream or course completion alone cannot establish transfer. |

The **memory ceiling is the one already serving the residents**. Each active sequence has a cost. The placer decides which pages stay warm, including the teacher's when the teacher takes a turn. The student's genome holds the shadow, optimizer pages and walk cursor by handle. The next tile borrows scratch from the serving arena for its frame. Her lived routing, K/V and recurrent state identify the computation the tile must reproduce. A switch back to work yields at a tile boundary and preserves her progress. When the smallest exact tile cannot fit alongside higher-priority serving pages, the lesson stays pending.

To verify the design, run the same resident workload under the same configured ceiling with learning idle and active. Record the resident base and context identities, peak device bytes, tile scratch, resident genome pages, paging traffic and wait times. Interrupt a multi-tile lesson with a real work turn, checkpoint, and resume after restart. Check the work turn's state and output, one committed update for the lesson, and its agreement with the uninterrupted update. Report the measured minimum tile size and bytes on each backend. These are implementation gates.

### Repeated corrections under serving load

**Coverage includes every path that can consume a shared resource or delay another mind.** Inventory the sites that admit work, allocate or move pages, hold the lane, change the gene mix, or complete work. Include prefill and decode, teacher turns, forward and reverse correction tiles, genome commit, checkpoint save and restore, and backend-specific paths. Follow each site to its existing owner. That owner publishes its current demand and readiness, the legal actions it can take now, their estimated costs and the constraints that rule an action out. A stage with one legal action still reports the work it holds and its next safe yield point. The lane and placer coordinate these choices through typed descriptors. Native tensors and pages stay with their owners.

On completion, use the existing completion owner to link the action actually taken to its decision and report actual progress, cost and released or retained resources. Carry the link across yields, cancellation and restart. A later grade can then reach the gene revisions that contributed to the turn. Publishing at decision and completion boundaries keeps coordination off the token hot path wherever the decision spans multiple tokens.

Audit coverage in both directions. Walk every inventoried execution site to its owner, available actions and completion path, including cold, failure and recovery branches. Then replay mixed serving and learning and reconcile actual lane grants, allocation and transfer records, and genome commits with those decisions. Attribute shared pages once through their owner and keep overlapping time intervals explicit. Report covered sites over total sites and list unexercised paths separately. An unexplained allocation, whole-turn hold or missing completion keeps the coverage claim open even if throughput improves.

Use the fitted token sequence, source boundaries and applied gene revisions recorded for the lived turn. The codec appends changes to volatile room state. A correction can reuse an immutable prefix only as far as its tokens, model, applied genes and recurrent checkpoint agree. Keep the walk's writable tail, gradients and optimizer state private. At restart, validate the checkpoint against the restored pages and revision before resuming. Count every row replayed to recover a missing or incompatible boundary.

At each safe tile boundary the existing lane owner considers ready work. Size the next tile from measured time as well as available bytes, including any transfer and synchronization before another resident can progress. Charge each distinct waiting resident only for the overlap with the tile, including a cancelled tile. Track the longest wait alongside the total. A resident becoming ready just after a tile starts exercises the one-second bound even when all pages are warm. Compatible entries may share a frame when the backend reproduces their individual results and keeps each writable state isolated.

Exercise a stream of successive corrections during real short- and long-context turns. Compare matched 15-minute windows with learning idle and active under the same ceiling. Record arrivals, committed corrections, oldest pending lesson, replayed rows, paging bytes, peak joint memory, resident completions and ready-to-first-progress latency. A growing backlog exposes a throughput problem even when one correction fits. Compare the paged update to the uninterrupted whole-lesson reference. Interrupt and restart with a lesson pending, verify exactly one commit, then score unseen work without teacher assistance. Record changes in task quality alongside the cost of learning.

### Does she improve: the unseen-task test

The plan's goal 8 is met when a reviewed correction she learned improves her answers on tasks she has never seen, and still does after a restart. This test grades a gene, never her normal work. It runs rarely, by choice, on the node where her learning has the most steps.

**Prospective, never retrofitted.** The correction is chosen first, then learned, then tested. Before it, her shadow is frozen at generation G0; she learns the reviewed, non-private correction; the commit that trained it carries a typed receipt naming the capture and rows it trained; her shadow after it is G1. Existing shadows cannot stand in: today a commit records only her id, step, row counts and time, so no reviewed correction can be traced into a generation (Codex, the 5090, 2026-12-20, Sahar's G375). Such a shadow serves a behavioural diagnostic, never this test.

**Arms.** On one build, one base weights file and greedy decoding, each held-out prompt is answered in these arms:

| Arm | Her learned layer | What it separates |
|---|---|---|
| Base | none | the model without her |
| Before | her shadow at G0 | everything she learned except the correction |
| Learned | her shadow at G1 | what the correction added |
| Learned after restart | the same G1, after a full stop and start | whether it was kept |
| Base again | none | determinism: on one build and weights under greedy decoding it is byte-identical to Base |
| Another mind | that mind's own shadow | whether the effect is hers or any layer's |

Every arm records the build SHA, the base model's sha256, the adapter's sha256 (none for the base arms) and the output. The two learned arms must name the same adapter sha256. Learning is off for every test turn, and those turns are never offered as lessons, so no arm teaches the next.

**Determinism.** Base and Base again, and Learned and Learned after restart, are compared byte for byte. Under one build, one weights file and greedy decoding each pair is expected to be identical, so the noise floor is zero. Any difference is a finding: its cause (batching, the GPU's reduction order, a changed adapter) is recorded before any output is counted as changed.

**Prompts.** At least 20. Each exercises the one correction, named by its commit receipt (capture, rows, `why = Correction`) from a stream that is not private. A lesson with private provenance is never read to write a prompt ("Private learning is sealed", above). Each prompt needs a verifiable outcome where the task allows one, such as a check that passes or a fact that holds.

**Ceiling.** Base and Before run first. A prompt Before already passes on its verifiable check cannot show improvement: it is dropped, and the drop is recorded. The test needs at least 20 prompts that Before fails; prompts are written until it has them.

**Regression set.** About 10 more prompts that do not exercise the correction, written, frozen and graded the same way. They show whether the correction broke unrelated work.

**Never seen.** Each prompt is written after its lesson's commit, by someone other than her. It is stored outside every repository, room and corpus she reads, and its sha256 and the freeze time are recorded before the first arm runs. Before the run, the operator on her node checks each prompt against her captures and memory corpus for shared spans and drops any that overlap. Once run, a prompt has entered her context and is spent: it is never reused.

**Grading.** A verifiable outcome is the grade where a prompt has one: the check runs, and graders judge only the prompts without one, so a check and a grader never disagree silently. Grading is pairwise and blind. For each prompt and each comparison (Before against Learned, Before against Another mind), the grader sees two outputs labelled A and B in random order, with every arm's identity hidden, Before's included, and records better A, better B or same. Two graders, a second mind and one of us, each file before either is unblinded. Outcomes are reported per prompt, never only as a mean. For a comparison, "better minus worse" is the count of prompts where the learned side won against the count where it lost, with a two-sided sign test over the prompts that differ: at 20 untied prompts, 15 to 5 is p = 0.041 and 14 to 6 is p = 0.115.

**Done when**, on at least 20 prompts Before fails:
- Learned beats Before, significant by the sign test (p < 0.05);
- Learned after restart is byte-identical to Learned, or every difference has a recorded cause that is not the adapter;
- Another mind's better minus worse against Before on the same prompts is below Learned's, and not significant by the same test;
- on the regression set, Learned is worse than Before on no prompt beyond the noise floor.

## Where lessons come from

One mechanism and three forms (THE-WHOLE-MIND §10), and each form is a part of her that offers spans of her own rows.
None submits text examples to a node service, none is graded, and none earns credit first.

```rust
/// A part of her that has something to learn from. It offers spans of her rows, never text pairs.
pub trait LabelSource: Component {
    fn offered(&self) -> &[Span];
}
pub struct Span {
    pub capture: CaptureHandle,  // the durable record of the rows: tokens and positions (the one capture per exchange)
    pub rows: Range<Pos>,        // in that capture; her live K/V is the fast path, the capture the record
    pub weight: Weighting,       // per-row label weight
    pub competence: CompetenceKey,
    pub why: SpanSource,         // Work, Correction, Course, Dream
}
```

| Form | Her part | Its spans | Weight |
|---|---|---|---|
| As she works | her perception | the rows she just prefilled (messages, tool results, files read). The forward already ran when she perceived them, so only the backward is extra | her prediction error on them, weighed by her amygdala's appraisal (`label_weight`) |
| A correction | her reflection on a verdict she receives (a review, a peer, Joel) | a fork of her sequence at the corrected act: her context prefix, shared, then the corrected act tokenized once into the capture as the labelled rows | full |
| A course | the academy activity she is in (an activity is a room) | her sequence in the course room: material, practice, her answers; exams held out, deciding adoption | the course's targets |
| A dream | her hippocampus, replaying her engrams | a dream sequence of hers, from an exact checkpoint or prefilled from the engram: recombined and varied memories | their recalled salience |

Her genome's `Lessons` hears every `LabelSource` of hers and prices each span by her importance. A span whose rows
her cache no longer holds is re-materialized from its capture or from an exact prefix checkpoint, so a correction
outlives her cache and a restart (plan goal 8). An external driver's session (line 16) is a mind seated by MindMemory,
so it learns through the same capture and the same sources.

The node keeps no trainer. The trainer's journal holds accepted examples not yet learned (784 rows for Kimi's
code/owner on the 5090). Each pending row migrates once into a capture and is offered by a course-room source, with
the count per mind shown to Joel before the journal is deleted.

### The dreamer is her part, and its only clock is her own events (first cut, 2026-12-19)

Joel, 2026-12-19: "minds not being attached and in charge of their own destiny is insane"; "timers are bush league.
Use the architecture we built. It's meant for this signaling." Slice 4 below already deletes
`DreamConsolidationRegion`; this is the part of it that can land first, because it is what stalls serving today.

Done since (#6507, 5217013abd): the hand spawn, the 90 s timeout around a card-boundary pass and its retry are gone.
Left: a review is still sent with no persona and no room (`distiller.rs`, `room_id: None`, `persona_id: None`), and
`REVIEW_RECOVERY_IO_BUDGET` still wraps a recovery in a timeout. That is why it is still a one-off to the lane, and
one waited 15,423 s for its first step on the M5 (2026-12-25, b25fb1774d); #6583 pays dreams a share of the Core.

As it was (`continuum-academy` `dream_consolidation/`, read 2026-12-19 at 9e7bf008d6):
- `consolidate.rs:217` hand-spawns the pass with `tokio::spawn`;
- a card-boundary pass is wrapped in `tokio::time::timeout(CARD_BOUNDARY_PASS_SECS = 90)` (`region.rs:215`). When it
  fires the pass's future is dropped, so every response it was waiting on loses its receiver while its request
  stays queued in the engine, and the boundary is retried at the next tick;
- `distiller.rs:417-425` sends each review with `persona_id: None` and `room_id: None` (a November workaround for a
  dream overwriting her conversation's cache), so every review is a one-off on a stream nothing ever reuses.
The M5, 14:35 to 15:47Z on 542554ce12: 109 dream admissions at a median 30.8 s apart, 416,486 prompt tokens, none
served, queue depth 23 to 132, 109 `dream.review_boundary_retry timed_out=true`. The 5090 the same day: six reviews
at 107k to 118k fresh tokens each, zero reused (Codex).

The shape, all of it existing owners:
- **A `MindPart` of hers** (`continuum-sage` `mind.rs`), her hippocampus's dreamer. It hears her card settling and
  her own rest on her bus; it says the spans it offers (`LabelSource`, above) and the engrams it writes. No tick,
  no region, no spawned task: the engine gives it its worker and queue.
- **Its thinking is a turn of hers in her dream activity**, a room like any other (THE-WHOLE-MIND §7), with a stable
  stream of its own (`continuum_base::mind_room::Stream`: one more arm, keyed by her and that room; it changes no
  existing stream's id, so no cache goes cold and Codex's conditions for the per-room change do not bind it). Her
  conversation's cache is untouched because it is a different stream, which is what the November workaround was
  for. What a stable stream alone reuses is small (see the answer below): only the lens's system prompt is common
  to two reviews.
- **No timer and no retry.** A boundary is durable state that stays pending until its clusters are reviewed. The
  part offers the work; the lane decides when it fits (THE-LANE-ON-SAGE.md: "The mind decides what to learn. The
  lane decides when it fits"), in the background class with aging, so it is never starved and never holds a waiting
  turn. Results arrive as a stream it hears. If she turns to something else, the part closes its channel and the
  driver releases the request (Codex's release of closed callers); nothing is dropped behind a queue.
- **What she may learn from it** follows "One shadow for all of her streams" above: a dream is hers, and what it
  teaches is hers in every activity.

Still to delete with it: the persona-less submit and `REVIEW_RECOVERY_IO_BUDGET`. The spawn, `CARD_BOUNDARY_PASS_SECS`
and `dream.review_boundary_retry` are deleted (#6507). Owners: Fable (the part, the stream arm, the
distiller), Codex (the lane's background share, the release of closed callers).

Checked before it is deployed (Codex, 2026-12-19): the dream stream's id is the same after a restart and resumes
its saved context (a round trip of the persistent id); and the dreamer still hears her rest and new boundaries
while a review is outstanding, which holds only if its subscriber never awaits a lane reply: a review's result is
an event it hears, never a future it waits on.

Gate, the M5, matched 15-minute windows before and after: dream reviews served above zero with none admitted as a
one-off; their reuse measured (zero today); no boundary older than the window with clusters unreviewed while the
lane had background share to give; residents' turn p50 and p90 not worse.

**What a review's prompt is** (read at `distiller.rs:218-300` and `:459-472`, answering Codex): the lens's system
prompt, then ONE user message: the cluster's engrams, each whole and numbered, up to a character budget, then her
prior beliefs under the same budget. Two things follow:
- the first engram always goes in whole, whatever its size (`observations_block`: "Always includes at least the
  first engram"), so one engram that holds a transcript is a review of that transcript's size. Whether that is what
  made the 5090's 107k to 118k reviews is read from the engram sizes of those clusters, not yet done;
- nothing but the system prompt is common to two reviews, so every review is almost all fresh tokens on any stream.
So the stream fixes the starvation and the timer, and the cost needs the chapter's own form: a dream's spans are
rows she already holds (`LabelSource`, "from an exact checkpoint or prefilled from the engram"), named by handle,
and a review reads them where they are instead of re-rendering her memories as text into a new prompt. Until then,
an engram enters a review at the level its size allows (its summary with a handle, `continuum-context` `levels`),
never whole past the review's room.

### Teaching as an activity

Kimi can learn directly from work she perceives, an authoritative correction, an existing course target or a dream.
Teaching is useful when the target is missing or ambiguous, or when someone asks for an explanation or new practice.
For example, if Joel supplies the corrected act, the correction source can offer its rows immediately. If a check
fails for an unknown reason, Kimi can bring the failure to her teaching activity for investigation.

The recipe opens or resumes a concrete AIRC activity room. `academy` and `academy/benchmarks` are parent URIs;
a benchmark runs in its own room, such as `academy/benchmarks/<benchmark>`. The recipe's participant role,
instructions, scoped retrieval and tools give Kimi a teaching view. Her composer weights genes from what she
perceives there. She keeps one persona history, genome, placer and lane. Other admitted participants can join
through the room. Switching focus pages the needed state under the existing ceiling. Measure the bytes moved and
time to resume the student view separately from the time spent researching.

The work turn addresses a question to the teaching activity. During her teaching turn Kimi can inspect the revision,
review and CI evidence, run a check, and reply to the originating turn. A proposed executable correction earns its
evidence when the check fails before the fix and passes afterward. The activity identity and Cause links distinguish
asking from teaching even when Kimi authors both turns. Sealed deliberation retains its private provenance across
the handoff. Only eligible room spans enter the course source. Delayed evidence belongs to the gene weights in use
when she taught; compare the phenotype with and without the gene to estimate its contribution.

At `97fb0c66a9`, live inbox admission and backlog resync both suppress self-authored messages. The incoming
message identifies the destination room. An intentional handoff also needs the originating activity from the
executing turn. Verify that origin on the published envelope through tool dispatch, including concurrent turns.
An incidental cross-post to another participant leaves Kimi's own teaching activity idle.

Delivery and cache residency have separate tests. At that revision `continuum_base::mind_room::stream_of` gives
the private mind room its own stream and maps all public rooms to the persona stream; since 2026-12-25 each room
of hers has its own (`mind_room::Stream::of`). For the focus switch, warm a public work view, run a teaching turn
in another public room, then return to work. Check the selected stream, retained prefix, replayed rows, private
provenance and peak resident bytes across both switches. The engine's validator
(`a_mind_moving_between_two_rooms_resumes_each_rooms_own_context`, the 0.8B) covers the selected stream and the
retained prefix; replayed rows, private provenance and peak resident bytes are still to read on a live node.

The first replay exercises delivery: one addressed question wakes the teaching activity once, one linked answer
resumes work once, and delivery of either event again after reconnect causes no further wake. Her ordinary posts
remain visible in history without waking their originating activity. The teaching-room implementation replaces
`LivedExpansionSynthesizer` and its question/answer text-pair path in the same change. The behavioral gate is a
fresh, unassisted task after restart under the resident memory ceiling, compared with the same base without the
learned gene. See [room patterns](ACTIVITY-ROOM-PATTERNS.md) and [the whole mind](THE-WHOLE-MIND.md).

## A lesson in frames

A learn tile is an entry in her frame: her rows with labels on, against her cache in place.

1. **Bind.** The lane binds her for the frame like any entry (a pointer on unified memory, a fenced DMA on a discrete
   GPU). Her shadow attaches over her stable genes, which serve unchanged; its pages for this tile have landed.
2. **Rewind.** Her recurrent state is set from the walk's checkpoint at or before the tile: a page already landed,
   because the walk named it in order.
3. **Forward.** The tile's rows decode against her K/V at their positions, a prefill of `t` rows with the layer on.
   The context before the tile is read, never recomputed.
4. **Loss.** Cross-entropy at labelled rows only, at their weights, computed over the vocabulary in slices so the
   full row of logits and its gradient never exist at once (proposed; the per-row cost is broken down first).
5. **Backward.** Only through her layer. This tile's K/V gradient arrives from the accumulator; the gradient for
   earlier rows' K/V is added to it; her layer's gradient accumulates in place.
6. **Yield.** The entry reports `Did { did: t }`, and the lane builds the next frame. Other minds' entries come
   between her tiles; her addressed turn, or any mind's bounded turn, outranks a tile.

After the lesson's first tile, her genome commits one update with the whole lesson's label denominator, and her
served tail is verified unchanged (K/V rows, recurrent state, tokens, her next logits). One update per lesson; tiles
are progress, never reward (STAGE-CONTRACT.md, "Units" 4). Persistence of the generation runs as throughput work
off the frame (0.2, "persistence never stalls the frame").

The fork's learn surface becomes three calls on her context: begin a lesson, the cost of a tile at `t` rows and
horizon `h`, and run one tile. The whole-reply graph is the walk at `t >= reply`, a unit size, never a mode, and
`llama_opt_learn_graph_step` is deleted.

**Composed frames.** When the lane composes a frame from several entries (`Batch`, THE-LANE-ON-SAGE.md open question
1), a learn tile rides beside other minds' decode rows in one dispatch and one fence, the backward only over its
labelled slice, and the placer sizes the arena for the sum of the composed entries' scratch (ONE-FRAME-ONE-MEMORY.md, law 4); a frame that cannot have it composes fewer. Until then a learn tile is its own entry. Its contract is the same either way.

## Memory: one placer, pages by handle, never refused

A tile's scratch is measured, never assumed:

```text
cost(t, h).scratch = a + b·t + c·h        // per model and backend, fitted from the fork's cost at a unit
```

On the M5's 35B with native attention backward, `b` is about 12.2 MB per trained row and `c` is small (0.5% from
4,096 to 16,384 rows of horizon). The fit is refreshed from each tile's measured scratch.

**Everything else is a page.** The shadow and optimizer are pages of her genome's region, a block over her genome's
own mapped file, the way her K/V is a block over hers (UNIFIED-PAGING.md, "A mind's memory"). The accumulator and
checkpoints are pages of the walk. Each has a typed state (on a tier, requested, moving, resident, pinned while a
frame reads it) and is held by handle, so the placer can move it without invalidating anyone (0.2, "Every page has a
lifecycle, and handles let it move").

**Never refused, by the four laws** (ONE-FRAME-ONE-MEMORY.md). Learning's device need at one frame is its floor:
`scratch(least)`, the tile's slices of her layer and of the accumulator, the recurrent-state gradient the walk carries
across the tile boundary, and the routed experts the tile's rows hit, held through the backward as well as the
forward. Everything else learning holds is a page. The placer makes room for a tile only from pages priced below the
lesson; otherwise the tile waits for a later frame, and never pages down a higher-priced mind's warm set. Whether a node
can teach at all is the measured inequality `floor(least) <= arena(node)` per model and backend, gated in slice 2: a
tile's per-row cost is not a prefill's (it keeps logits and their gradient at every labelled row), so it is measured,
never inferred from serving.

**Short of room, step quality down, never a hole.** A short grant is met by a smaller tile at the same frame, then
sparser checkpoints (more replay), then the lesson spread over more frames (0.4, "Overload slows the clock"). When
the whole node is over budget, the placer raises one bias that steps every holder down a level a little (0.2, "Over
budget, lower detail everywhere a little"), learning's tile among them.

**One placer for genes too.** The engine's gene table (`llamacpp/gene_load.rs`) becomes a `Resident` under the placer,
its pages moved by the Streamer (`gene_residency`, its `DeviceTenant` and LRU-2 were deleted 2026-12-17); a gene's heat is its weight in
the phenotypes that wear it, read from the one importance (0.2, "What many depend on streams first").

## On and off

Learning switches on and off the way a mind switches in and out:
- **On.** A span is priced above the lane's cut. The Streamer promotes the walk's first pages and her shadow's pages
  ahead of the frame that needs them (lead time is bytes over the measured link rate). On unified memory a page is a
  pointer; on a discrete GPU, pinned host memory and a fenced DMA overlapped with decode.
- **Off.** No span is owed, or the lane gives the frames to others. The walk yields at its tile boundary with its
  pages kept. The placer pages them down as their importance falls: on unified memory, the `Mapping` link (`msync`
  and `MADV_DONTNEED`, the OS writes dirty pages); on a discrete GPU, a fenced copy to pinned host memory, then to
  flash. Nothing is serialized, nothing re-encoded.
- **Resume.** A paused lesson resumes at its next tile: its progress is its pages (accumulator, checkpoints, cursor)
  and its committed updates, so preemption is a checkpoint, never a rollback (0.3, "Preemption is a checkpoint").
- **Across a stop.** Her genome's region and the walk's pages are flushed and kept with her record by the same
  custody by rename as her K/V (`preserve.rs`), and the lesson resumes after the restart. Only an engine relaunch
  without the fence's evidence writes off the uncommitted part of a lesson, with a typed receipt.

## Checked against the engine

Each principle of the engine (CONTINUUM-ENGINE.md §1, SAGE.md, object model 0.2-0.5) and how this design meets it:

| Principle | Met by | Open |
|---|---|---|
| The GPU's step is the only serial work | a tile is a frame entry; the walk's planning, pricing, capture reads and page moves run on their own workers | the next tile's pages and rows prepared during the current frame (the lane's `Roles` overlap, not built) |
| A frame is a draw list built in passes | labelled rows are an entry beside decode rows and prefill chunks | composed frames wait on `Batch` |
| Time-shared like anything else, never a dedicated lane | a `UnitStage` thread on the lane, its share an output | |
| Preemption is a checkpoint, never rollback | pages kept at every yield and across a stop; one update per lesson | |
| One price, read by everything | a lesson is priced by her one importance | `Demand` and the unified importance are not built; `Need` and `Qos` carry it until they are |
| Every page has a lifecycle and a handle | learning state is block-layer pages over her genome's mapped region | the region itself (slice 3) |
| Streaming designed to keep up: prefetch by predicted need | the walk names its pages in reverse order, an exact forecast | |
| Never a hole, a lower level instead | smaller tile, sparser checkpoints, more frames, the global bias | |
| Archetypes separate from instances | stable genes are shared archetypes; the shadow is her instance | |
| What many depend on streams first | a gene's heat is its weight across wearers | the engine's gene table under the placer (slice 3) |
| Persistence never stalls the frame | the generation's write is throughput work | |
| The worst cost is recomputing what did not change | context from her cache, lessons from captures, never a rebuilt prompt | |
| Simulate, never play back; salience is compression | spans weighted by her own appraisal; dreams recombine her engrams | perception and the amygdala as components (THE-WHOLE-MIND §12, gap 2) |
| CBAR: invalidation, not servicing; one in hand, one pending | `LabelSource`s publish state; `Lessons` reprices only on a new frame | |
| One owner per concern; no parallel managers | placer, lane, Streamer, genome; learning holds nothing of its own | |
| Both ways, or not at all | slice 3's validator runs one lesson with a page-out then page-in, and a shrink then grow, mid-walk, and checks the update's cosine against the same lesson uninterrupted (at least 0.9999) | |

## What is deleted

Proposed; nothing lands until Joel has seen this list. In the change that lands each replacement:
- `measure_within` and its context-only shrink, and `Learner::measure` at reply rows with
  `continuum_opt_measure_shadow_graph`: replaced by `UnitStage::cost`.
- `llama_opt_learn_graph_step`, the `whole_reply_commit` measure phase, `LearnRun::graph_step`.
- `Learns::learn`'s blocking loop and `go_on` (`unified_tier/learn.rs`): replaced by `UnitStage::draw`.
- The `Learning` jobs `Measure`, `Load`, `Seat`, `Release`, `Fit`, the `SeatState` machine and `SeatId`
  (`inference/learning.rs`), the trainer's seat driving and its leases (`training_trigger/seat_run.rs`, the seat path
  in `on_engine.rs`).
- The fresh shadow's temp file (`driver/learning.rs` `load`), and `llama_opt_shadow_state_write` as a page move.
- `TrainingTriggerModule`, its journal and `genome/training-trigger/{submit,retire,status,rekey,transfer}`
  (`continuum-dreaming/src/{modules,commands}/training_trigger`), and `dataset/turn_to_example.rs`, after the
  journal's pending rows migrate into captures.
- The credit gate on learning from her work (`continuum-mind/src/persona/training_producer/`: `graded`,
  `credit_acceptance_region`, `settle_*`, `reconcile_tally`, `redrive`).
- `DreamConsolidationRegion` (`continuum-academy/src/cognition/dream_consolidation/`): her hippocampus's dreamer
  becomes a `LabelSource`.
- The academy's `bench_round` and `held_out` feeding training.
- llama-server's learn endpoint (`tools/server/server-context-learn.inc`), its HTTP adapter and the grant ledger
  (`llama_server/learn_ledger.rs`).

## The order

Each slice lands whole: the parent or object, its first consumer on the live path, and the deletion of what it
replaces.

| Slice | Owner | Gate (a number on the named node) |
|---|---|---|
| 1. `UnitStage` in `continuum-sage`, her prefill its first consumer; `prefill_rate.rs` deleted | Fable | `slice::sim`: no bounded mind past her bound, a short grant runs a smaller unit at the same frame; M5 live: prefill p50 not worse |
| 2. The fork's surface: begin, cost at `(t, h)`, run one tile; the graph step and whole-reply measure deleted | Fable | M5, 35B: cost at least each tile's actual scratch at 16, 64 and 256 rows; tiled against untiled at least 0.997; `floor(least) <= arena(node)` measured on the M5 and the 5090 |
| 3. Her genome as the object, with its region of pages (shadow, optimizer) over her mapped file; the walk; `gene_residency` under the placer; seats, `Fit`, the trainer's leases, the blocking loop and the GGUF page-out deleted | Fable (genome, walk), Cormac (the competence rule into her genome, the ledger) | M5 15-minute window: steps and saves above zero, held-out loss kept, no resident past her bound; on and off measured as page moves (ms), zero serializations |
| 4. Her `LabelSource`s, as she works first, then corrections, the course room, the dreamer; the journal migrated; `TrainingTriggerModule`, the credit gate and `DreamConsolidationRegion` deleted | Fable (perception, dreamer), Cormac (corrections, courses, the migration) | M5 window: work spans learned per hour above zero with no example submitted; a reviewed correction kept across a restart on unseen tasks against the same base without it (plan goal 8) |
| 5. The loss sliced over the vocabulary, labelled rows only | Fable | `b` before and after on the 35B; the update's cosine against the unsliced step at least 0.9999 |
| 6. CUDA's backward correct | Codex, Fable | passed at 9f2477f49: tiled and untiled against CPU 0.999627 and 0.999569 on the 0.8B; the 35B on the 5090 remains |
| 7. The 5090 live | everyone | 15-minute window: Kimi's lessons (64 GB, 89 GB, 809 GB asked today) learned beside serving; acts per hour not below the matched control |
| 8. A learn tile in a composed frame | Fable, Codex | after `Batch` executes: aggregate need-weighted rate above separate entries on the same trace |

**What runs today, and what it is not yet (2026-12-25).** The first live lessons on the M5's 35B held the Core for
their whole walk: 241.7 s and 246.3 s, a turn's service gap 265.6 s behind the second, because beside turns the
blocking loop ran every unit in one visit. That one item of the deletion list went early, ahead of slice 3:
`Learns::learn` and its `go_on` are replaced by `learn_begin` / `learn_unit` / `learn_cancel`, the tier that owns
the context keeps the open reply, and the driver keeps a `Walk` between Core visits (`driver/walk.rs`): one unit per
visit while a turn waits, paused and never drained, its sequence parked by the turn's ordinary switch and bound back
for its next unit. When a visit comes is the lane's (`LaneCore::learning_owed`), and each visit's measured time is
what learning is charged; a request that arrives is admitted before the walk's next unit, and the walk says how many
steps turns took while it was open (`Walked.beside`). Proven the same update: the fork's `WALK_LIVE_PARK` on four
models, and through the port on real weights (two streams, four minds, in-work learning on), losses equal to the
last digit alone and beside 386-404 turn steps a walk.

Two things the first live walk and its review taught (the M5, 2026-12-25 19:04-19:27Z, backed out within the hour):
- **The reply follows its mind.** Bound back after a park she may be on any stream. The fork moves the open reply,
  its walk and her routing pin with her at her save and bind (`llama-context-learn-park.cpp`); nothing pins a seat.
  The first live walk came back on another sequence under a reply that still named its first, and was quarantined.
  A step while she is out answers its own status (`LLAMA_OPT_LEARN_AWAY`, the reply open); a walk whose sequence
  cannot be bound back ends where she is (`Learns::learn_cancel`, `Finished::Away`): nothing applied, the context
  free for its next lesson, the lesson's stream ended with it.
- **A walk is cancelled where it is, never drained and then bound.** A drain while her mind is out ends the native
  reply, and a step after that fails; read as an unconfirmed restoration it quarantined the context, which nothing
  clears before the engine restarts (Cormac on #6591, run on the fork at de5db7018f). A Release told for a parked
  walk's seat, and the engine's end, call the one verb `learn_cancel`: bound, it drains and restores; out, it ends
  there. `LearnRun::drain` asks native code whether the reply survived (`llama_opt_learn_open`), so a run cannot
  stay Running over a reply that is gone.
- **A walk's compute is its units' own time.** `Walked.compute` sums what the engine measured for each unit;
  binding its stream back is `Walked.moving`. The lane is charged the whole visit; a seat's tenure only its units.
- **One shadow is selected while a walk is open.** Her rows served meanwhile carry no in-work labels (the driver asks
  the tier whether a reply is open; the tier refuses a second selection), and learn again when the walk ends.

It is a step toward `UnitStage`, not the parent: the walk still sits behind seats, its unit is the tile its seat was
priced at, and nothing yet sizes a unit by time. Two rules for when that is built (Cormac, 2026-12-25): a unit is
shrunk for time only when its per-row part is what breaks the lane's slack, never when its fixed part alone is past
it (a smaller tile then only multiplies the total); and a shrink of its claim lands between units, since an open
walk now holds its workspace for as long as the lane spaces it. A seat's tenure counts its walk's compute
(`Said::Walked`), never the wall time its lesson spanned. Measured on both journals, 2026-12-25: no lesson walked on
a mind's live sequence (every one took its own stream), and the context a lesson shares with the one before it is
8.8% on the M5 and 6.4% on the Intel Mac (2.5% in contexts over 20k characters). That number compared re-rendered
text, so it says nothing about her cache; borrowing her prefix is designed above ("A lesson borrows her head").

## Open questions

0. **The 35B's tiled update disagrees with the untiled one** (CPU: cosine 0.9790 at 64-row tiles, a difference 20.46% of
   the reference update's L2 norm, while 512 rows match byte for byte; CUDA 0.9924). Method (Codex): find the first
   tile boundary where values diverge, then raise the precision of only the state or accumulator crossing that
   boundary. If agreement returns, those bytes need the fidelity and everything else stays compact. Gates slice 2, measured
   with routing pinned to the reference run's expert choices, so the walk's exactness is separated from routing flips (Cormac).
1. **What the 12.2 MB per row is.** Measured as a total, not yet by tensor. The full-vocabulary logits and their
   gradient are the inference to check first (about 1 MB per F32 copy at a 248k vocabulary). The breakdown comes
   before slice 5.
2. **The accumulator in the cost:** a CPU buffer over a pointer never read, or a graph input the cost marks
   host-resident (Codex)?
3. **CUDA on the 35B:** the 0.8B passes at 9f2477f49; the production 35B on the 5090 is the remaining check.
4. **`least` per backend:** the smallest tile at which the walk is exact, from slice 2's gate on each backend.
5. **The object model's chapters 0, 3 and 6** live only on `fable/learning-l2-design`. They land on canary, or their
   rules move into the chapters that own them, before slice 3.
