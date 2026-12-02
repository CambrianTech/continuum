# The fork on SAGE: the engine's C++ as components, objects and pages

Owner: Fable (engine, fork), Codex (lane, admission, serving fit). Status: proposed 2026-12-02, for review before code.

[CONTINUUM-ENGINE.md §4.1](CONTINUUM-ENGINE.md) moves the resident path onto the protocol and SAGE's owners on the
Rust side. This chapter does the same for the other half: our llama.cpp fork. The fork is where the only serial work
in a mind's life (the step) runs, and it was written as functions called one at a time from one Rust thread. Joel,
2026-12-02: "your cpp needs its own easy threading like sage"; "apply these principles to llama and make reusable
objects there too"; "if the code was written in centralized ways this shit wouldn't happen".

**Contents**
- [What failed, measured](#what-failed-measured)
- [The rule](#the-rule)
- [SAGE in the fork: the same pieces, the same names](#sage-in-the-fork-the-same-pieces-the-same-names)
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
6. **Objects are reusable parents.** A leaf declares only its difference (a decode row, a prefill chunk, a labelled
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

## The objects

Each is a parent in the fork with leaves for its differences, each in its own file.

| Object | Owns | Parent of | Exists today as |
|---|---|---|---|
| `llama_persona` (a stream) | her blocks (`llama_kv_stream_blocks`, recurrent storage), her token history (`llama_persona_tokens`), her sampler state on the device, her marks | one per activity of a mind (CONTINUUM-ENGINE §5.1) | built; tokens unused by the driver; sampler on the CPU |
| `frame` | the step's draw list: entries from the lane, composed into one graph; double-buffered (frame N executes while N+1 is built and encoded) | entries: `decode_rows` (one token per stream, batched), `prefill_chunk`, `labelled_rows` (learning), `embed_batch` | the driver's single `Step`; `sage::frame` in Rust, not called |
| `graph_cache` | graphs keyed by frame shape (entry kinds, stream count, chunk length bucket), reused across frames | upstream's graph reuse extended to batched shapes | upstream reuse for one stream |
| `pool` | the Core's KV cells as one unified pool (`kv_unified`), every stream addressing the whole window, cells by occupancy; size set by the placer | per-tier leaves: unified memory (pointer exchange), VRAM with pinned staging (DMA) | n_ctx = window x streams, one stream |
| `sampler` (on the device) | the distribution chain as graph ops: penalties, top-k/p, temperature, the draw; the token written into the next frame's input on the device | upstream backend samplers (`backend_init`/`backend_apply`: greedy, dist, top_k, top_p, min_p, temp, penalties, logit_bias); our lazy grammar as a device mask applied only when it is active | `common_sampler` on the CPU each token |
| `cache` | blocks keyed by content: a token block's prefix KV keyed by the hash chain of the tokens before it (shared across minds and activities, S5), so a span any stream already computed is attached by handle, never prefilled again; one owner for every stream on the node | leaves per kind: attention KV rows, recurrent checkpoints at block boundaries | none: each stream holds only its own KV |
| `emitter` | detokenizing, stop detection by token id and byte tail (#6279), reasoning boundaries; a component on the worker set fed by the token stream | none | inside the engine thread |
| `link` | moves of pages: `exchange` (pointer), `dma` (copy queue + event), `mapping` (OS paging) | UNIFIED-PAGING.md | exchange and mapping built in Rust's `continuum-blocks` |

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

Each step lands as its own PR on the stack, on the M5's production model, deployed and measured over a fixed window
before the next. Each names the failures it removes.

1. **One pool, the batch fires (F2).** Expose `kv_unified` in the binding; the Core's context is one unified pool
   sized by the placer's grant, `n_seq_max` the lane's batch width from the measured decode knee; serving's fit
   publishes that width and the other four fits are deleted (Codex owns the serving fit; agreed on airc before code).
   Validator: the dyno's contention replay at four minds, per-stream tok/s and p50/p90 wait. Live: `batched > 0`,
   switches per turn under 10.
2. **`llama-sage` in the fork (F1, F6).** `sage::state`, `sage::stream`, `sage::workers`, `sage::component`,
   `sage::frame_no`, in our own files; unit tests of ordering, coalescing and rest under contention; no upstream
   function edited.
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
