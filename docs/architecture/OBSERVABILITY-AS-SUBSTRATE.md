# Observability As Substrate

> Roughly half the substrate's surface area is structured capture
> of load-bearing decisions. That's correct, not bloat. Sophisticated
> behavior is unanalyzable any other way. Every module ships a
> CaptureSink companion to its primary trait. Default is Noop
> (zero hot-path overhead). The opt-in sinks are how AIs inspect
> their own prompts, how mechanics debug, how replay reproduces.

**Status:** Doctrine (2026-05-31). Reference implementation:
`RagCaptureSink` family in `core/continuum-core/src/persona/rag_capture.rs`.

**Parents:**
- [`CONTINUUM-ENGINE.md`](CONTINUUM-ENGINE.md)
- [`AI-COMMAND-NAMESPACE.md`](AI-COMMAND-NAMESPACE.md)

---

## The thesis stated plainly

Joel, 2026-05-31:

> "Yeah we need half the architecture just debug features. I don't
> know how to do anything sophisticated any other way. We don't
> slow anything down of course, but it's easiest to answer what is
> wrong when you're observing the actual inputs and outputs."

> "This is the differentiator between a complex guess and an
> intentional brain. If we have observability and replay at any
> stage, we can iterate, improve, add complexity, try out new
> ideas in realistic scenarios and look at it ourselves: with this
> prompt would I respond as it requests at this step? Which layer
> is broken? Missing, is this contextually relevant (hippocampus
> and caches)?"

Three canonical introspection questions fall out of this:

1. **Counterfactual evaluation** — "with this prompt would I
   respond as it requests at this step?" Requires full prompt
   visible + replay against the same (or different) model.
2. **Fault isolation** — "which layer is broken?" Requires per-layer
   deliveries clearly delineated.
3. **Relevance assessment** — "is this contextually relevant?"
   Requires scoring rationale, marginal-next-item hints, drop
   reasons.

Without these, model bugs and substrate bugs are
indistinguishable. With them, the substrate becomes an intentional
brain instead of a complex guess.

---

## The pattern

Every module with a load-bearing decision ships a
`<Module>CaptureSink` trait alongside its primary trait. The shape
is the same every time:

```rust
// 1. Enum of capture events the module emits
pub enum FooCaptureEvent {
    StageA { captured_at_ms: u64, persona_id: Uuid, ... },
    StageB { ... },
    StageC { ... },
}

// 2. The sink trait
pub trait FooCaptureSink: Send + Sync {
    fn record(&self, event: FooCaptureEvent);
}

// 3. Three concrete impls always ship
pub struct NoopFooCaptureSink;        // zero-cost default
pub struct JsonlFooCaptureSink { ... } // file-backed for replay
pub struct InMemoryFooCaptureSink { ... } // for tests + introspection

// 4. A decorator wraps the primary trait
pub struct RecordingFoo<F: Foo> {
    inner: F,
    sink: Arc<dyn FooCaptureSink>,
}
impl<F: Foo> Foo for RecordingFoo<F> {
    fn do_thing(&self) -> Output {
        self.sink.record(FooCaptureEvent::StageA { ... });
        let result = self.inner.do_thing();
        self.sink.record(FooCaptureEvent::StageB { ... });
        result
    }
}
```

The hot path holds `Arc<dyn FooCaptureSink>`. The sink's `record()`
is a virtual call; the Noop impl reduces to a no-op. **Never branch
in the caller on "is observability enabled?"** — let the sink
decide. The caller's code path is identical in production
(Noop sink) and during introspection (JSONL sink).

---

## What constitutes a load-bearing decision

The bar is "if a future reviewer asks why a module behaved this
way on a specific input, the capture trace must answer that
question without re-running the code."

Examples:
- **Admission gates** — what got admitted as engram, what got
  dropped + which criterion fired, what salience curve was assigned
- **Allocators (RAG L1 budget)** — final allocation per source +
  state (Satisfied / FloorOnly / Dropped / UnderProvisioned) +
  escalation flags + warnings
- **Sources (RagSource, future VisionSource, …)** — items
  delivered, tokens used, continuation cursor state, scoring
  rationale per item
- **Schedulers (#109)** — which pool the request landed in, which
  slot served it, what quantization tier, batch composition,
  routing decision (local / remote-grid), wait time
- **Inference adapters** — adapter chosen, model loaded, LoRA
  stack applied, prompt hash, response hash, latency
- **Personas (cognition turn)** — full turn capture per
  [`persona-record-replay-is-a-product-requirement`]

If your module makes a decision and you can't, after the fact,
explain why from the capture trace alone, the trace is
insufficient — add scoring rationale, drop reasons,
marginal-next-item hints, whatever's needed. The bar is
mechanic-grade.

---

## The Noop default is non-negotiable

The production hot path pays zero for observability it didn't ask
for. Concretely:

- The Noop impl's `record()` is `#[inline]` and empty.
- No allocations on the production path (the Noop sink doesn't
  touch the event struct's owned strings — it drops the argument).
- The branch on sink type happens at sink construction (which is
  before any hot work), not per `record()` call.
- Tests should assert this on the next slice that touches each
  module. The discipline is permanent.

If a perf regression traces to observability, the right fix is
NEVER "skip the sink on the hot path" — it's "the Noop sink isn't
actually noop, fix it."

---

## How AIs use it

Captured data is the substrate's truth for that decision. Tests,
mechanic-shop introspection, AIs analyzing other AIs, replay
adversarial review, training fixtures all read the same trace
format. Don't fork "debug output" and "telemetry" and "test
fixtures" — one stream, multiple consumers.

The canonical introspection question every AI inspecting another
AI's behavior asks:

> "What did the model actually see, and would I respond the same way?"

The capture answers the first half (look at the trace, see the
exact prompt). Replay against a model answers the second half
(feed the captured prompt back, see the response, compare). Both
sides are first-class substrate primitives.

---

## Introspection must be reachable as a command

Files on disk are for replay-after-the-fact. **Commands are how
other AIs reach observability live.** When a sentinel persona is
reviewing Paige's turn, it doesn't `cat | jq` — it calls
`Commands.execute('persona/rag-inspect', { persona: 'Paige' })`
and gets back structured data immediately.

Module-level inspection commands should be normal additions to
the `<module>/*` namespace. The future:

- `ai/inference/inspect` — handle observability snapshot
- `persona/rag-inspect` — RAG layer state (#100)
- `cognition/state` — current cognitive load
- `genome/working-set` — paged-in adapters
- `scheduler/queue` — current pool queue depth + wait times

Each is a thin wrapper over the same in-memory state the JSONL
sink captures. The file format and the command shape return the
same data, just to different audiences (humans replay files; AIs
call commands).

---

## A run's account: one owner, any window (Joel, 2026-11-30)

Joel, after a 15-minute before/after window on the M5 was computed with a jq script over the probe files (its window
bounds first typed wrong by hand): "the hand calculation is the issue that needs algorithm and accounting aka object
interfaces etc consumer". The plan's rule 3 (exact 15-minute windows, timing, memory, quality, learning) is a question
the node answers, never a script someone writes. Today it cannot: the health ledger (`continuum-vitals::health_ledger`)
is a set of static counters, each with its own `note_*` function, read and reset by one hourly tick, so no window but
the last hour exists and history is gone at every read; the turn's own record (`TurnRow`) is typed in the engine and
leaves only as probe text.

**The facts are typed topics.** As `engine/swap` already is (MIND-PARTS §7): `engine/turn` carries the finished turn
(`TurnRow` made public: prompt, reused and shared tokens, wait, switch, prefill, decode, generated, total), and
`engine/diverged` the divergence (held, prompt, shared, rewritten). Learning jobs and stops join as the same kind of
topic. The probe stays as narration; the value is the topic.

**One owner, `Account`, in `continuum-vitals`.** A SAGE component hears those topics and writes each record to its own
capture log (`continuum-capture`, packed fixed layouts, the decisions' path), so a window reads across a restart: the
before/after a deploy is exactly a comparison across one.

**One algorithm.** `Account::of(records, [t0, t1))` is a typed `WindowAccount`: turns and residents; total, wait,
prefill, decode and switch as quantiles from the records (never a hand EMA); prompt, reused and fresh tokens; rewritten
tokens and prompts larger than twice what she held; refusals; learning jobs by kind and their time. `compare(a, b)`
returns both accounts and typed facts on whether they match (roster, demand, time since the core started), so an
unmatched comparison says so in its type, not in a reader's prose.

**What a window must carry** (Codex's review, 2026-11-30; each reuses the owner that already holds the fact, never a
copy):

1. **Segment identity.** A window is made of segments, one per running process: build SHA and time, branch and base
   with a digest of any uncommitted patch, the core's and the engine's artifact digests, the model, and the process
   incarnation. A crash or a gap is a segment boundary with its coverage marked incomplete; a capture resumed after a
   restart is deduplicated, never counted twice. Only intervals with known coverage aggregate.
2. **Waits apart from switches.** The ready-wait (and whether it broke the lane's bound) is its own measure, apart from
   the bind and switch time: on the 5090 at 15:34 to 15:49Z the median wait was 1.50 s against a 0.91 s switch. Prefill
   carries its fresh and reused tokens and its elapsed time; a learning step carries its kind, context and labelled
   rows, so steps are compared only like for like.
3. **Memory, sampled.** The process's resident and private peak, physical GPU used and free, dedicated, shared or
   unified memory, and paging, each with its sample coverage. A refusal carries the bytes requested, granted and short
   at the moment of admission (the resource owner's record): a free-memory reading taken later cannot explain it.
4. **From demand to what she said.** Each turn links to the demand that caused it and to her visible final output and
   stop reason (the completion owner's record), so a one-off, a caller's release and a think-only act stay distinct, and
   quality is unscored where there is no answer.
5. **From credit to a learned step that stayed.** Credit or the source submission, then the committed optimizer step,
   the saved generation, its reload and its first later use (the checkpoint owner's record). A measure or a release is
   never a commit.

`compare(a, b)` also compares the two windows' workload and identities and names every difference.

**A turn that crosses a window** (Codex's line review): a completion counts at its event time; a swap and a ready-wait
count from their owners' events as they happen, never from the finished turn's totals; a turn's elapsed occupancy is
attributed by the intersection of its interval with the window; and the demand still unfinished at each boundary is
part of the account. On the 5090 one live window had 585 swaps costing 534 s and no finished resident turn: read from
finished turns alone it showed nothing, and the next window would have been charged all 534 s. Regression: one turn
spanning two adjacent 900 s windows reconciles to the 1,800 s union with exactly one completion, and its first window
still shows its work.

**Consumers.** The hourly health line is `Account::of` over its hour, and each static counter in `health_ledger` is
deleted as its line field moves. `vitals/window {from, to}` and `vitals/compare {a, b}` are the commands an agent or a
person calls. The 15-minute run is a call, not a script.

---

## What the doctrine forbids

- **Conditional observability.** Code like `if log_enabled { …
  capture … }` is wrong. The sink decides; the caller doesn't
  guard.
- **String-based debug logs as the truth.** `tracing::debug!` is
  fine for narration, but the truth a future reviewer needs lives
  in the structured capture, not in unstructured log strings.
- **Per-module unique formats.** Every capture sink follows the
  same trait shape so consumers (replay, mechanics, sentinels)
  don't relearn the format per module.
- **Silent truncation.** If a sink can't write the full event
  (file full, IPC backpressure), it emits a typed dropped-event
  marker — never just drops on the floor.
- **Heavy-handed hot-path work.** Capture sinks at production-mode
  Noop must be free; the JSONL impl writes asynchronously through
  a small buffer; the InMemory impl uses a bounded ring.

---

## What's built and where

| Reference | File |
|---|---|
| `RagCaptureSink` trait + Noop / JSONL / InMemory | `core/continuum-core/src/persona/rag_capture.rs` |
| `RecordingRagSource` decorator | same file |
| `ReplayRagSource` (the consumer side) | `core/continuum-core/src/persona/rag_replay.rs` |
| Capture-aware inspection (deep introspection mode) | `core/continuum-core/src/persona/rag_inspect.rs` |
| Demo binary that exercises the loop end-to-end | `core/continuum-core/src/bin/airc_rag_demo.rs` |

---

## What's not yet built (per doctrine compliance)

- **Admission sink.** AdmissionState doesn't yet emit capture
  events. Engram-side observability gap; needs a slice to add
  `AdmissionCaptureSink` shape mirroring the RAG side.
- **Scheduler sink.** InferenceScheduler (#109) ships with capture
  from day one — no retrofitting tolerated. The slice that lands
  the scheduler MUST land the sink in the same PR.
- **Inference-call sink.** `ai/inference/generate` doesn't yet
  emit per-call capture (adapter chosen, prompt hash, response
  summary). Add as part of #109 or earlier as standalone.
- **Cognition sink.** PersonaCognition's turn loop has partial
  capture (RagAssemblySeed exists) but the full
  ConsolidatedInboxChunk → DecideTurn → Generate → Replay loop
  doesn't yet record every decision. Task #56.
- **Multi-sink composition.** Today a sink is one of Noop / JSONL
  / InMemory. Composing (JSONL + IPC publish + InMemory) is open
  question Q15 in the AI-lane open-questions doc.

---

## When to violate

Don't.

If a slice ships a module without observability hooks, that slice
is incomplete. The follow-up is sized into the same task. The
doctrine survives because it's never optional.
