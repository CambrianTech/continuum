# The fork on SAGE: the engine's C++ as components, objects and pages

Owner: Fable (engine, fork), Codex (lane, admission, serving fit). Status: proposed 2026-12-02, for review before code.

[CONTINUUM-ENGINE.md §4.1](CONTINUUM-ENGINE.md) moves the resident path onto the protocol and SAGE's owners on the
Rust side. This chapter does the same for the other half: our llama.cpp fork. The fork is where the only serial work
in a mind's life (the step) runs, and it was written as functions called one at a time from one Rust thread. Joel,
2026-12-02: "your cpp needs its own easy threading like sage"; "apply these principles to llama and make reusable
objects there too"; "if the code was written in centralized ways this shit wouldn't happen".

**Contents**
- [What failed, measured](#what-failed-measured)
- [The governing model: an operating system](#the-governing-model-an-operating-system)
- [The rule](#the-rule)
- [SAGE in the fork: the same pieces, the same names](#sage-in-the-fork-the-same-pieces-the-same-names)
- [The priority tree](#the-priority-tree)
- [One object model, two languages](#one-object-model-two-languages)
- [The objects](#the-objects)
- [One step, as components](#one-step-as-components)
- [What already exists and is not used](#what-already-exists-and-is-not-used)
- [What it deletes](#what-it-deletes)
- [The plan](#the-plan)
- [Gates](#gates)

## What failed, measured

Each line is a failure of mine on 2026-12-02 (the M5, Qwen3.6-35B-A3B Q4_K_M, builds e9487df421 and 303ef29327) and
the shape that produced it. The plan below names which step removes each.

| # | Failure | Receipt | The shape behind it |
|---|---|---|---|
| F1 | The engine thread is serial: submit, block on the GPU, sample on the CPU, submit | `sample` of `persona-scheduler` 19:36Z: 91% of samples in `waitUntilCompleted`; per token 16-18 ms GPU, 5-6 ms submit, 1.3-1.5 ms CPU sampling, never overlapped (`persona.engine.turn` 19:32-19:35Z); decode 22-44 tok/s | functions on one thread; the GPU's completion is waited on, never heard |
| F2 | One stream on the Core, so the lane's `Batch` never fires and minds time-slice | engine load 19:28:28Z `n_seq_max: 1, decoding: 1` though the decode knee is 8 (clamped 3); `batched=0` on every turn; 100-315 switches per turn; a 12k-token turn 204-316 s wall for 12 s of compute | the context sized as one whole window per stream (`driver.rs` `context`: `n_ctx = window x streams`); the stream count decided in five places (`device_fit`, `served_window_store`, `lane_footprint`, `serving_footprints`, the driver) |
| F3 | Her prompt re-rendered and re-tokenized each act; after a restart nothing reused | `Restart(Diverged)`, 0 reused, at 18:13:39, 18:33:45, 18:34:53, 18:35:35, 19:32:13, 19:32:54, 19:34:04 (11.6k-12.8k tokens each) | text, JSON and Jinja to the engine; reuse rediscovered by comparing tokens |
| F4 | Her own generation prefilled again after a rewind | 18:22:40: 23,403 of 164,413 tokens recomputed | her turn returned as text and re-encoded |
| F5 | Patches added as second owners of her tokens, and a gate | `HeldViews`, `generated_turn`, `ContinuationLost`, a receipt gate that refused 32 of her acts (18:43-19:00Z) | patching the text path instead of using the owner (`History`, and in the fork `llama_persona_tokens`) |
| F6 | My first design invented managers SAGE already has | §4.1 first draft (4c26becafa: `Streams`, `Encoded`, `ActivityContext`); a C++ `Stage`/ring/pool sketch on 12-02 | designing before reading the owners |
| F7 | Built objects never wired | `sage::frame` and `sage::place` called by no engine code; `llama_persona_tokens` allocated per persona, used by no caller | merged counted as done |
| F8 | Disk walks and log volume on the core | `disk.scan.walk` airc-mirrors 10.7 GB, 166,553 entries, 7.1 s every 300 s; `service.err.log` 2.0 GB unrotated | a private walker per class; stderr as telemetry |

## The governing model: an operating system

Every object here is checked against the OS concept it is (Joel, 2026-12-02: "Would this shit work in an operating
system?"). If a design would not work as an OS, it is wrong here too.

| OS | Here | So, never |
|---|---|---|
| a process with its own virtual address space | a mind (per activity, a stream of her history) addressing her whole window | a window reserved up front in physical memory |
| pages allocated on first touch, a page table per process | her KV and recurrent blocks allocated as she writes them, a block table per stream (paged attention) | sizing anything as `streams x window` |
| the VM manager: one owner of physical memory, evicts the coldest page under pressure, by priority | the placer and the pager over `continuum-blocks` | memory pressure reducing how many minds may run |
| the run queue: priority with aging, preemption at the quantum | the lane over the priority tree; the quantum is the frame | a fixed rotation, a turn-long hold, a count of slots from a free-memory read |
| SMP: every core runs a thread at once | the frame decodes every ready stream's row in one dispatch; the width is the measured batch knee, a fact about the device | one mind decoding while the others queue |
| interrupts: the device signals completion | the frame's fence heard as an event | a thread parked in `waitUntilCompleted` while there is work |
| the page cache and the TLB | the content-keyed `cache` of prefix blocks; `graph_cache` by frame shape | encoding or prefilling what is already held |
| context switch: save registers, swap the page-table pointer | bind a mind: point the stream at her blocks | copying her state |
| kernel threads per subsystem, priorities inherited | `sage::workers` ordered by the tree | a thread per task, a sleep, a poll |
| the scheduler and the VM manager are separate owners that read the same priorities | the lane (time) and the placer (space) read one tree | either deciding the other's resource |

## The rule

The fork's C++ follows SAGE's rules, with SAGE's names, so one design serves both sides of the seam:

1. **A concern is a component.** It declares what it hears and what it says, and is handed a worker; it never spawns a
   thread, sleeps, polls or blocks a worker on a device. The fork has one worker set, sized from the node's cores
   once, owned by one object; Metal's encode threads (`n_cb`) and ggml's CPU threadpool are its leaves, not
   peers.
2. **A device completion is an event.** A frame's fence is heard (Metal's completion handler, CUDA's event callback)
   and published; nothing waits in `waitUntilCompleted` while there is other work. The only blocking point left is
   the one a stage genuinely cannot pass, and it is measured.
3. **The heartbeat is the frame number.** Every publication carries the frame it was computed for; a component with
   no newer frame rests.
4. **Everything held is a page.** KV rows, recurrent state, token history, sampler state, graphs and scratch are
   blocks with handles on a tier, moved by links (UNIFIED-PAGING.md), never copied by loops or encoded.
5. **One owner per fact, central where shared.** The Core's memory is one pool owned by the placer; the number of
   streams decoding at once, the batch, and the KV pool size come from it and from the lane, never from a local fit.
6. **Parallel by default.** Anything that can run beside something else does, on the worker set or the device's own
   queues (compute, copy, encode); work is serialized only where it contends for the same resource, and that
   contention is measured and named (a lock, a queue, a bandwidth), never assumed. Within a frame the device runs
   independent ops concurrently (Metal's concurrency, CUDA streams); across frames, building, encoding, sampling,
   paging and emitting overlap the step.
7. **Priority decides everything, from one tree.** See [The priority tree](#the-priority-tree).
8. **Objects are reusable parents.** A leaf declares only its difference (a decode row, a prefill chunk, a labelled
   row; a Metal link, a CUDA link). Our additions live in our own files with one-line hooks into upstream.

## SAGE in the fork: the same pieces, the same names

`continuum-sage` cannot run inside a ggml callback or a Metal completion handler, so the fork carries a small C++
mirror of its core contracts, `src/llama-sage.h` / `.cpp` (our files), and nothing beyond them. The Rust side remains
the owner of policy (the lane, the placer, importance); the C++ side owns execution.

| SAGE piece (Rust) | Fork mirror (C++) | What it does there |
|---|---|---|
| `Component` (`handle`, `rest`, `need`) | `sage::component` | a part with typed intake, run by the worker set when it has a newer input; rests otherwise |
| `dataflow::State<T>` | `sage::state<T>` | newest value with its frame number; readers never wait (one atomic pointer swap) |
| `dataflow::Stream<T>` | `sage::stream<T>` | every event in order to its subscriber, bounded, never dropped (a single-producer ring) |
| the engine's workers | `sage::workers` | one set per node, from the core count read once; components are scheduled on it by need |
| `Clock`, frame counter | `sage::frame_no` | the Core's frame counter; every publication stamps it |
| `place`, `Resident` | none: placement is Rust's | the fork reports pages and obeys moves (`llama_persona` blocks, links) |
| `decide` (the lane) | none: decisions are Rust's | the fork executes a frame it is handed |

The seam between them is one pair of binary rings per Core: frames in (the lane's draw list), events out (tokens,
marks reached, fences landed, refusals naming the command). No JSON, no text, no callback into Rust per token.

## The priority tree

As a game engine keeps one priority over everything it streams and schedules (RAGE: what the camera sees and is
about to see orders meshes, textures, audio, physics and AI by distance and visibility, every frame), the node keeps
one tree, and every resource reads it. Nothing has its own idea of what matters.

```
node
├── the host's own use (the operator's apps)        priced above everything we run, never paged by us
├── mind (Aiko, Atlas, Benchy, ...)                  her need, folded from her parts (Need::max)
│   ├── activity (her focus first, others by temperature)
│   │   ├── stream: decode rows, prefill chunks       GPU time in frames
│   │   ├── her pages: KV, recurrent, tokens           memory tiers
│   │   └── her preparation: encode, prefix, tail      CPU workers
│   ├── learning: labelled rows, genes' pages          background class, owed when its queue grows
│   └── perception, tools, memory parts               CPU workers, embed batches
└── shared assets: base weights, experts, genes, cached prefix blocks
                                                       priority = the sum of their dependents' (a block many minds need
                                                       outranks one only a cold mind needs)
```

- **One value per node of the tree**, computed once per frame from what owns it (a mind's need from her parts, an
  activity's temperature, a waiter's slack against her wait bound, a block's dependents) and published as state with
  the frame number. It is ONE-FRAME-ONE-MEMORY.md's importance (`Demand`, not built), owned in Rust by `sage` and
  read by the fork through the frame ring.
- **Every resource is ordered by it, by its own owner:**

| Resource | Owner | Reads the tree to |
|---|---|---|
| GPU time | the lane (`decide::cases::lane`) composing each `frame` | which streams' rows enter the next frame, how wide the batch, how long a prefill chunk |
| CPU | `sage::workers` (Rust and the fork's mirror) | which component runs next on a free core: the frame's `composer` and `encoder` first, then the soonest-stepping mind's preparation, then background |
| Memory | the placer (`sage::place`, the flexbox) | which pages stay on the fastest tier, which go down a tier first (coldest first), what the `pool` grants each stream |
| Moves and prefetch | the pager (`readiness` leaf) | which block moves first: the soonest-needed by the lane's horizon |
| Assets | the placer, over their dependents | which models, experts, genes and cached prefix blocks are hot |
| Device queues | the frame | which copy runs on the copy queue beside compute |

- **Aging, so no one starves:** a waiting node's value rises with its wait until it is served (THE-LANE-ON-SAGE,
  the wait bound); a background class that is owed takes its turn.
- **Both ways:** when room or time returns, the highest-valued waiter grows first, by the same tree.

## One object model, two languages

Rust and C++ hold the same objects, with the same names, semantics and tests (Joel, 2026-12-02: "cpp and rust both
need the same kinds of cache and threading objects"). A difference between the two sides is a defect in one of them.
Each C++ file names the Rust file it mirrors; a behavioral test written for one side is written for the other.

| Concept | Rust (`continuum-sage`, `continuum-blocks`, `continuum-context`) | C++ (fork `src/sage/`, `src/paging/`) | State |
|---|---|---|---|
| frame number | `InputRevision`, the frame counter | `sage::frame_no`, `clock` | built both |
| class floor and need | `Qos`, `Urgency`, `Need` | `sage::qos`, `urgency`, `need` | built both |
| newest value, never waited on | `dataflow::State<T>` | `sage::state<T>` (frame-epoch reclamation) | built both |
| ordered events, never dropped | `dataflow::Stream<T>`, bounded intake | `sage::stream<T>`, `sage::intake<T>` (MPSC) | built both |
| a worker per concern, by priority | `Component`, the engine's workers | `sage::component`, `sage::workers` (per-core run queues, aging within class, owed classes) | built both |
| a region of memory with an owner | `continuum-blocks` `Region` | `paging::region` (anonymous, per-OS adapters) | built both |
| how a memory's cells are allocated | the placer's charge per allocation policy | `paging::virtual_cells` outcome | C++ built; reported to Rust: lane 1 |
| content object with lazy forms | the codec item (`continuum-context`, §6 "One cache system") | the `cache` of prefix blocks by chain hash | proposed both |
| the priority tree | `Demand` (ONE-FRAME-ONE-MEMORY) | read from the frame ring, ordering `workers` and the `cache` | proposed |

### Tested the same way on both sides

One object model means one test model (Joel, 2026-12-02: "we can unit and integration test them, load test sort of.
And use scenarios if not our own systems"). Every object above is proven at four levels, and a level that passes on one
side and is missing on the other is an open defect:

| Level | What it proves | Rust | C++ |
|---|---|---|---|
| unit | the object's contract alone: ordering, aging, owed classes, reclamation, one fact per region | `cargo test -p continuum-sage` | `tests/sage/`, `test-virtual-memory` |
| integration | objects wired the way the engine wires them, on the prod model | the in-process engine tests | the fork's persona tests on Qwen3.6-35B-A3B |
| load | throughput and worst wait under contention, kept out of the pass/fail tests | the lane simulator (`slice::sim`) | `bench-sage` |
| scenario | a recorded day replayed through the real policy: no thrashing, no needless prefill | the dyno, the serving replay, the context replay | the same scenario files, read by a fork replay driver (lane 5) |

**A scenario is data, shared by both sides.** One file format holds a workload: minds, their prompts as token blocks
(appended, never re-rendered), their tool gaps, and when each arrives. Sources, in order: our own captures (the
gateway's one capture, the M5 days already in `fixtures/dyno/`), other agents' sessions through the gateway (Claude Code,
Hermes, opencode, Codex: the outlier-B test of our seams), and published serving traces for arrival shape. Both the Rust
policy and the fork's objects run the same file.

**The method** (Joel, 2026-12-02: "Find slowness, record, replay and iterate till fixed"): find a slow window on a
live node; record it as a scenario; replay it through the real code offline and iterate until its numbers pass; deploy
once and confirm the same numbers live. The scenario stays in the fixtures as a regression.

**A recording is the objects, carrying their state** (Joel, 2026-12-02: "You can't just drop it into functions. You
move the objects around so this info is carried with"; "It's state so it goes with"). Never a chain of functions
deriving averages from logs afterwards: that throws away exactly what found the slowness. What a scenario holds is
the content objects of the window (CONTINUUM-ENGINE §6, "One cache system") and each occurrence that pointed at one:
its span bounds (the start and stop codons recorded when it was encoded), and for each form (tokens, embedding, KV,
text) the state the object already carries: produced when, under which producer revision, read when and by whom.
An object never encodes twice: its form is its state, so asking for it again returns the form it holds (Joel: "Stuff
can't get encoded twice if it's carried as an object's state and properties"). Nothing detects a double encoding;
the design makes one impossible. What replay measures is what the objects cannot settle alone: a form not ready
when it is read (a stall the cache did not predict), and KV computed again because the prefix before an object
changed (the stated limit, CONTINUUM-ENGINE §6). The read history on each object is what the cache learns from:
which forms each kind of object's readers need and how far ahead, so it produces them before the read, or never.

**What a scenario fails on** (each a number, never a log line):
- *thrash*: a block paged out and paged back in within the same scenario window while memory was available for both;
- *needless prefill*: tokens re-processed at an act boundary that were already in her KV (the FIFO health: re-processed
  to appended, healthy ~1:1, CONTINUUM-ENGINE §6);
- *a stall*: any wait over 1 s, and the Core idle while a mind's next step was ready;
- *decode under 50 tok/s* for the mind on the Core.

## The objects

Each is a parent in the fork with leaves for its differences, each in its own file.

| Object | Owns | Parent of | Exists today as |
|---|---|---|---|
| `llama_persona` (a stream) | her blocks (`llama_kv_stream_blocks`, recurrent storage), her token history (`llama_persona_tokens`), her sampler state on the device, her marks | one per activity of a mind (CONTINUUM-ENGINE §5.1) | built; tokens unused by the driver; sampler on the CPU |
| `frame` | the step's draw list: entries from the lane, composed into one graph; double-buffered (frame N executes while N+1 is built and encoded) | entries: `decode_rows` (one token per stream, batched), `prefill_chunk`, `labelled_rows` (learning), `embed_batch` | the driver's single `Step`; `sage::frame` in Rust, not called |
| `graph_cache` | graphs keyed by frame shape (entry kinds, stream count, chunk length bucket), reused across frames | upstream's graph reuse extended to batched shapes | upstream reuse for one stream |
| `pool` | the Core's stream slots (views) and the minds' pages they view, cells by real occupancy; sized by the placer | per-tier leaves: unified memory (pointer exchange), VRAM with pinned staging (DMA) | each stream charged a whole window; one to three streams by free memory |
| `sampler` (on the device) | the distribution chain as graph ops: penalties, top-k/p, temperature, the draw; the token written into the next frame's input on the device | upstream backend samplers (`backend_init`/`backend_apply`: greedy, dist, top_k, top_p, min_p, temp, penalties, logit_bias); our lazy grammar as a device mask applied only when it is active | `common_sampler` on the CPU each token |
| `cache` | blocks keyed by content: a token block's prefix KV keyed by the hash chain of the tokens before it (shared across minds and activities, S5), so a span any stream already computed is attached by handle, never prefilled again; one owner for every stream on the node | leaves per kind: attention KV rows, recurrent checkpoints at block boundaries | none: each stream holds only its own KV |
| `emitter` | detokenizing, stop detection by token id and byte tail (#6279), reasoning boundaries; a component on the worker set fed by the token stream | none | inside the engine thread |
| `link` | moves of pages: `exchange` (pointer), `dma` (copy queue + event), `mapping` (OS paging) | UNIFIED-PAGING.md | exchange and mapping built in Rust's `continuum-blocks` |
| `fences` | per device resource (a stream's rows, an adapter, the optimizer state, the routing table, the output ring), the event of the last submitted work that writes it; the one decision whether anything waits | per backend: an event (Metal, CUDA), or the device's own sync where a backend has no events (its capability, declared) | 19 whole-device `synchronize()` calls in our own files plus the Rust tier's `settle()`, each deciding alone; every swap drained the GPU twice |

## Waiting on the device: one owner

Joel, 2026-12-02: "That's why I said centralised logic and encapsulation of state." Whether work must wait for the
device is a fact about a resource: has the work that writes it landed. It is decided once, by `fences`, from state
each resource carries; never by a caller draining the whole device.

- Submitting a frame records one event per backend and marks each resource the frame writes (the streams in it; the
  routing table and the output ring when they are on; the adapter and optimizer state when it learns).
- A device consumer on the same in-order queue never waits: a pointer move of a mind's storage (`persona_view`) only
  changes what the next encode reads, and work already encoded or launched captured its pointers.
- A CPU reader of a resource (a checkpoint's rows, a restore, the routing table, a buffer being replaced) waits on
  that resource's last event alone, and not at all when it already landed.
- A copy move (a discrete GPU with no host view of her storage) is queued on the device behind her stream's writes and
  lands at its own event; nothing waits for it on the CPU unless the CPU reads it.
- The Rust tier's `settle()` before a move asks the same owner; it never decides on its own.

Gate: two minds alternating by pointer over many steps produce logits byte-identical to the same run with a
whole-device sync at every move, and the GPU idle time per switch falls (test-persona-blocks, then the M5 window).

## One step, as components

The step is not a function; it is four components meeting through state on the frame number.

| Component | Hears | Says | Runs on |
|---|---|---|---|
| `composer` | the lane's draw list for frame N+1 (ring in), streams' readiness | frame N+1 built: graph from `graph_cache`, inputs bound to device buffers | a worker, while frame N executes |
| `encoder` | frame N+1 built, frame N's fence (for the sampled tokens' buffers) | frame N+1 committed to the device queue | Metal's `n_cb` encode threads under one worker; commits as soon as N's sampled tokens are on the device, which needs no CPU read |
| `sampler` | inside the frame's graph (device) | each stream's token in device memory, copied to the next frame's input by the graph | the GPU |
| `landing` | frame N's fence (completion handler) | tokens per stream (ring out), marks reached, the frame's timings | the completion handler publishes; never a wait |
| `emitter` | the token stream | text for readers that need text, stops, reasoning boundaries | a worker |

Per token, the engine's time becomes the GPU's frame time alone: building, encoding, sampling and emitting run
beside it. A frame carries every ready stream's decode row (F2), so four minds advance in one dispatch at about one
step's cost (the M5, 2026-11-28: 67.1 to 141.6 tok/s aggregate at four minds).

The grammar's case: while a stream's lazy grammar is inactive (her thinking and text, nearly every token) her
sampling is on the device. When it activates (a tool call's arguments), that stream's row is sampled on a worker from
the frame's logits for those tokens; the frame still commits for the other streams. This is the stream's state,
declared per row, not a fallback path.

## What already exists and is not used

Wiring these, and deleting the copies beside them, is most of the work (F7):
- `llama_persona_tokens` (fork): her token history with appends that name the expected frontier, a receipt per
  sequence, retries that write nothing. It is the seam Codex asked for on §4.1. The Rust driver's `History`
  (`driver/history.rs`, `Vec<i32>`) duplicates it; `History` becomes a view of it.
- Upstream backend samplers (`llama_sampler_i::backend_*`, `llama_get_sampled_token_ith`).
- `kv_unified` in `llama_context_params`; our Rust binding (`llama/src/safe/backend_init.rs`) does not expose it.
- `sage::frame` (Rust): the draw list and per-entry fit; the driver does not call it.
- The lane's `Action::Batch` and `driver/batch.rs`: built, starved by F2.
- `continuum-blocks` links and `sage::place`: no holder is a `Resident` yet.

## What it deletes

In the same changes that replace them:
- the five stream-count fits; the stream count is the lane's batch width over the placer's pool (F2);
- `n_ctx = window x streams` in the driver (F2);
- `Execute::settle`'s blocking wait on the engine thread, and the separate `forward`/`gpu`/`sample` serial phases
  (F1);
- the CPU `common_sampler` on the resident path while grammar is inactive (F1);
- Rust `History` as a second token copy; `HeldViews`; `generated_turn`; `ContinuationLost`; the receipt gate (F3-F5);
- the resident text render (`render_chat_turn` and JSON) once §4.1's steps land (F3);
- the per-class disk walkers, replaced by the placer's resident reports (F8).

## The plan

The steps are lanes worked at the same time, by different owners where they can be; an arrow is a real dependency,
not an order of convenience. Each lands as its own PR, deployed on the M5's production model and measured over a
matched window; the 5090 verifies CUDA once a candidate lands (Codex, 12-02).

| Lane | Depends on | Owner |
|---|---|---|
| 1 streams as view slots, the batch fires | none | Fable, with Codex's serving fit (agreed 12-02 19:47Z) |
| 2 `llama-sage`: worker set by priority, state, stream, component | none | Fable |
| 4 sampling on the device | none (validated alone on recorded seeds) | Fable |
| T the priority tree (`Demand`) published per frame | none | Fable (tree), Codex (lane reads it) |
| 3 the frame as components | 2 | Fable |
| 5 her tokens' one owner, the content cache | none for the owner swap; 1 for shared prefixes across streams | Fable, Codex reviews the seam |
| 6 restart is page-in | 5 | Fable |
| 7 pages for everything held | 1, T | Fable, Codex (placer) |

1. **Streams are view slots; memory is minds' pages; the batch fires (F2).** Measured after the first draft: each
   mind's KV and recurrent state already live in her own storage (`llama_kv_stream_blocks`, her mapped file) that a
   Core stream views by pointer while she is bound, yet serving charges every stream a whole window of its own
   (`lane_footprint.rs:90`: `lanes x window x per_token`) against free host memory re-read every ~90 s, so the stream
   count flaps between 1 and 3 (`serving.plan` 19:42:55Z `lanes=1` at 4.3 GB usable, 19:44:25Z `lanes=2` at 7.6 GB)
   and the Core loaded with one (`n_seq_max: 1`, 19:28:28Z). The change:
   - the stream count is the lane's batch width, from the measured decode knee and the backend's sequence-state
     allocation (a hybrid model's recurrent rows per sequence, measured), never from memory over whole windows;
   - the stream count reads the one owner of the measured knee (`decode_knee.rs`, `knee_for(model)`); nothing else
     computes it;
   - a stream's own cells are virtual memory: where the device wraps host memory (Metal, unified), the fork backs
     each stream's own KV and recurrent tensors with an anonymous mapping through the existing owner of storage over
     caller memory (`llama-persona-view`, `ggml_backend_dev_buffer_from_host_ptr`), so the OS commits a page only
     when it is written; an unbound stream costs no physical memory and is never cleared by touching it (the
     mapping reads as zeros). Where the device cannot wrap host memory (CUDA), the stream's own cells are pages the
     placer grants, by the same block layer;
   - memory is the sum of the bound minds' pages at their real occupancy, placed by the one placer; total pool cells,
     per-sequence limit and active sequence count stay three distinct numbers (Codex, 12-02);
   - the plan stops re-sizing streams from a fluctuating free-memory read; the placer moves pages instead.
   - the charge comes from the allocation the fork actually made, never from ownership (Codex, 12-02 20:28Z): the
     fork reports per memory which policy it selected, `LazyHost` (a host region the device wraps, committed on
     write: macOS, Linux), `CommittedHost` (a host region charged at commit: Windows) or `PhysicalDevice` (the
     device's own allocation: CUDA); `HostBudgetInputs -> HostBudget` carries that typed descriptor once, the lane
     arithmetic (`window_within` and its siblings) takes it, callers hold no booleans; refreshed whenever the backend
     is replaced; tested on all three policies plus shared holding;
   - the decoding width counts in an actual batch submission (two or more streams' rows in one decode), never the
     capacity `n_seq_max` alone.
   Serving's fit publishes the width through the one placement owner; the other fits' callers migrate (keeping their
   admission and footprint duties) before those fits are deleted. Live gate (Codex): two resident ids in one
   submitted decode batch, each output and position attributed to its stream, each resuming its raw blocks;
   completion, latency, peak bytes and worst wait compared over matched 900 s windows.
2. **`llama-sage` in the fork (F1, F6).** `sage::state`, `sage::stream`, `sage::workers` (a priority queue per worker
   read from the tree, stealing between workers, never preempting a running handler), `sage::component`,
   `sage::frame_no`, in our own files; unit tests of ordering, coalescing and rest under contention; no upstream
   function edited.
   **Every serial edge needs a reason (Joel, 2026-12-05: "have a REASON to not run something in parallel").** Today
   `driver::run` (`persona_scheduler/driver.rs:356`) runs every stage of a step on the engine thread in sequence:
   drain, pick, encode, block in `settle`, sample on the CPU, record, checkpoint. Measured on the M5 (33c927645b and
   before, 2026-12-05): the engine thread waits on the GPU 69% of the time and encodes 27% while the GPU idles, so
   neither is ever busy while the other works. Each edge, and what removes it:

   | Edge | Real dependency | Removed by |
   |---|---|---|
   | encode N+1 after N lands | only a decode of the same mind (N+1's input is N's token) | the sampled token written into N+1's input on the device queue (step 4); prefill chunks and other minds never depended on N |
   | the engine thread blocks in `settle` | none: only CPU readers of N's outputs need it landed | the completion as an event on the ring (`landing`), read on a worker |
   | sampling on the CPU | none outside an active grammar | the device sampler; grammar-active rows on a worker |
   | the lane's pick for N+1 | its measured costs and the waiting set, never N's result | the lane component publishing its choice as state |
   | record, emit, stop detection | N's token, not the engine thread | the existing stages, fed by `landing` |
   | a checkpoint at a boundary | N's rows written | the fence on her rows alone (`fences`), read on a worker |
   | an ending (EOG, a stop) | known only after N lands | speculation: N+1 is already encoded; if N ended, its one row is rewound, never waited for |

   The one serial edge left is the device's in-order queue. Gate: the engine thread never blocks on the device
   while a step is ready, and `busy_permille >= 950` while turns wait.

3. **The frame as components (F1).** `composer`, `encoder`, `landing` over the double-buffered `frame` and
   `graph_cache`; the engine thread stops waiting; the completion is an event on the ring. Validator: a replay of
   captured decode at fixed depths against stock `llama-bench`. Live: `busy_permille >= 950` while turns wait.
4. **Sampling on the device (F1).** The persona's sampler chain as backend samplers; the next frame's token input
   bound to the sampled token's buffer; grammar rows sampled on a worker only while active; `emitter` on the worker
   set. Validator: token-identical output to the CPU chain on recorded seeds, then tok/s at depth.
5. **Her tokens have one owner, spans shared by content (F3-F5, F7).** The driver's `History` becomes a view of `llama_persona_tokens`;
   `protocol::Command::Extend` appends through its header (expected frontier, sequence, identity); the deletions
   listed above; `cache` attaches any span already computed, by content. Validator: replay of 12-02's acts with zero tokens prefilled beyond those appended; retry and
   cancel cases append once.
6. **Restart is page-in (F3).** The pool's pages and her token history leave through the block layer and return at
   her acknowledged mark. Live: zero prefill on her first act after `continuum reboot`.
7. **Pages for everything held (F8).** The pool, graphs' scratch and her storage report as `Resident`s; the disk
   walkers fold into the placer's reports.

## Gates

On the M5's production model, against the receipts in the table above:
- one model on the Core, never concurrent;
- decode at 50 tok/s or more per stream to 32k depth; past it, at or above stock `llama-bench` at the same depth
  (stock: 74.2 at 0, 55.1 at 32k, 34.1 at 131k, measured 2026-12-02 with the core stopped), and the 131k row
  stays open until it reaches 50;
- no wait over one second for a ready stream (`sage.decide.violated` for the lane's wait bound: 242 in four minutes
  on 12-02, p50 1.02 s);
- `batched > 0` whenever two streams decode; aggregate tok/s at four minds at least 2x one;
- zero prefill beyond appended tokens per act, and zero on the first act after a restart;
- the engine thread's samples in `waitUntilCompleted` under 10% while turns wait (91% on 12-02).
