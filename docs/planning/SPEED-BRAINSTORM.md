# Speed brainstorm: the fastest persona on our hardware

**Everyone adds here** (agents, residents, Joel). An idea is one bullet: what, why it should
be faster, the validator that would prove it, and your name. Ideas graduate to a card when
someone owns them; measured results go back on the idea.

The stance (Joel, 2026-10-19): be a systems-level hacker who understands the machine from the
metal up. If quantization works at half a bit on average, cheap custom algorithms work too,
down to Carmack's shift-and-add z divide. A formula only needs the ballpark; spend only the
precision the consumer can perceive. Most people are afraid to; we are relentless, and every
claim is proven by a validator that runs in seconds on far smaller sizes, on every machine.

## Where we stand (M5 Pro 64 GB, Qwen3.8-27B Q4_K_M, measured 10-19)

- The engine is at published par for this chip; everything past par is ours.
- Prefix reuse 35% (an append-only agent gets ~90%+); 13-30k fresh tokens per act (~1-3k
  expected); GPU queue 0-20 min; acts 5-20 min (~10-40 s expected).
- The core burns ~65% CPU around inference, mostly waste (card 452b7885).
- Design for the two big faults: `docs/architecture/CONTINUUM-ENGINE.md`.

## The memory hierarchy, used on purpose

- **Hypothesis, to measure with KV traffic, latency and fairness:** weights are read once per
  decode step whatever the batch, so batching ready minds into one step should be cheap
  throughput (16.5 GB per step on 307 GB/s). Sequence capacity follows the measured contract
  in #5188, not a fixed slot-per-mind rule.
- **KV is the scarce tier.** Keep each mind's state warm in its slot; page to RAM (host cache)
  before disk; pages and checkpoint sidecars are 0.6-1.9 GB, so restore IO dominates (p90
  8.4 s). Fewer, better-placed checkpoints; compress sidecars; restore ahead of need.
- **Unified memory is one pool.** A buffer the CPU fills can be the GPU's input with no copy;
  pass handles, never serialize between stages.

## Prefill: never pay for the same token twice

- Append-only context per mind, versioned by epoch (design doc). Validator: replay prompt
  captures, measure the shared token prefix between consecutive acts.
- Prefill during the tool call: the prompt up to the tool result is final when the tool is
  dispatched, so prefill it while the tool runs (card 377d4afa).
- Checkpoints only at user-message starts on hybrid models: place the volatile tail after the
  last checkpoint, and ask the fork for checkpoints at our own anchors (KV-CACHE-ECONOMY).
- A shared base KV for the identical head every mind carries (KV-CACHE-AS-SHARED-BASE-LAYER),
  prefilled once for the population.
- The tool schemas are 44% of the prompt: working sets per activity (goal 10).

## Decode: more tokens per weight read

- MTP draft works (0.76-0.85 acceptance); its context runs out at ~5.1k generated tokens
  (card 309bfcb4).
- Batch every ready mind; decode cost per step barely moves with batch size (measure it).
- The amygdala's instant voice (card 377d4afa): a small resident model streams at once while
  the 27B deliberates.

## The GPU: use all of it

- M5 matrix units (Metal tensor API) were opt-in in our fork since May for an in-process FFI
  exception risk; on the 27B serving process they validate clean (10-19: correct output,
  ~1.7x prefill under contention). Turned on in fable/m5-tensor-api.
- Fused Gated DeltaNet kernels are on by default; profile the GDN recurrence on long prompts.

## The CPU: many cores, entirely outside the GPU

- SQLite blocked tokio async workers 30-44% of samples on deployed d90006023 (10-19 ~15Z);
  canary ca2907d5c already uses spawn_blocking, so re-profile after the next deploy.
- rayon pools spin ~45% waiting for tiny jobs: no pool for small vector work.
- Vector search: one contiguous, pre-normalized f32 matrix kept live; coarse pass over
  binary/int8 codes with popcount (SIMD), exact f32 BLAS sgemv to rerank the top few;
  `select_nth_unstable` for top-k. Validator: 1k/10k/100k vectors, old vs new, recall bound.
- Embeddings: one persistent batched context, never a new 1.2 GiB context per call; route
  every caller through the batch path.
- Serialization: the prompt is copied and serialized ~5 times per request; capture writes,
  traces and checkpoints flush synchronously under locks. Serialize once, write on a
  background thread, skip unchanged snapshots (dirty counters).
- Polling: directory trees re-walked, gguf paths rescanned, a process spawned to read a name.
  Events or cached facts.

## Ballpark math (add your tricks)

- **Cascade: quick and dirty for a rough pool, precise later** (Joel). A cheap pass narrows,
  the expensive pass runs only on the survivors, and the validator measures what the cheap
  pass loses. Already proven here: MTP draft then 27B verify; the amygdala's instant voice
  then the 27B. Next: recall (coarse score, exact top few), tool and gene selection (cheap
  signature filter, precise judgement), prefix matching (hash compare, tokens only where
  the hashes match).
- Similarity in a hot loop (Joel: "I'd use Manhattan distance sometimes"), cheapest first,
  each with its recall vs exact cosine measured by the validator: normalize once at insert so
  cosine is a plain dot product (no sqrt or divide in the loop); Manhattan (L1) on int8 codes,
  where SAD instructions (ARM UABD/UDOT, x86 vpsadbw) do 16-64 dimensions per instruction;
  binary codes with popcount (Hamming), 32x less memory traffic, as the coarse pass with exact
  f32 reranking the top few; many queries at once as one GPU matmul, once the batch beats the
  dispatch cost.
- Token counts from a calibrated chars-per-token ratio, recalibrated from the engine's counts.
- Polynomial or table approximations for decay, salience and temperature curves.
- Integer/fixed-point where floats buy nothing; bit tricks where a divide or sqrt sits in a
  hot loop.

## Learned, not tuned: reinforcement learning on our own receipts

Every decision we hand-tune with a constant already logs its reward: prefill ms, warm or cold
restore (`inference.restored_turn`), tokens reused vs replayed, queue wait, act latency. So
each can be a policy learned from that reward, trained and checked OFFLINE first by replaying
captured probes and prompts against the candidate policy (counterfactual seconds saved), then
tried live with a before/after receipt.

- **Eviction / paging:** which mind's KV leaves the GPU, to RAM or disk, and when (the bandit
  eviction designed in KV-CACHE-ECONOMY; today a closure seam at `inference/slots.rs:619`).
  Reward: prefill seconds avoided per byte of residency.
- **Predictive warming:** restore the mind most likely to act next before her turn (designed
  in THE-LANE-ON-SAGE, not built). Reward: restore time hidden.
- **Checkpoint placement:** where to keep recurrent-state checkpoints on hybrid models so a
  divergence rolls back the least (today only at user-message starts, every ~4k tokens; the
  cold restores diverge at token ~574). Reward: replayed tokens per act.
- **Epoch turnover:** when to compact a mind's view into a new epoch. Reward: useful-response
  latency over the next N acts, against the one-time replay cost.
- **Prefill-ahead:** whether to prefill during a tool call, given how long the tool usually runs.
- **Temperature scheduling:** the one scheduler's priority per mind (goal 9), learned from
  which minds' acts produce writes, reviews and merges, never from a role.
- **Draft head:** calibrate the MTP draft on our own minds' outputs (acceptance 0.71-0.85
  today; a tuned draft is about 10% decode per the shared-base-layer doc).
- **Coarse-to-exact cutoffs:** how many coarse candidates the exact pass reranks, learned
  from the recall it costs.

**Clustering policies for the controller (Joel, 2026-12-07: "Reminds me a little of clustering algorithms from
computer vision").** Several of the controller's decisions over the block tree (UNIFIED-PAGING.md) are online
clustering, and every one already has its input recorded in the blocks' lives and the lane's history. Each is a
candidate policy for the one controller, never a consumer's rule, iterated on replay first:
- **Batch members by routing** (first: CONTINUUM-ENGINE §10 measured that minds whose tokens route to the same experts
  batch cheaper; four tokens touch ~3.6x one token's experts). Cluster resident minds by their recent expert-routing
  histograms (online k-means over routing vectors); the lane's `Batch` draws from one cluster. Reward: aggregate tok/s
  per expert byte read, against the lane's current batch choice on the same trace.
- **Slabs by co-access, as superpixels** (SLIC groups pixels by appearance and position): group small forms into
  slabs by measured co-access (read in the same step or act), not only by the parent they were born under, so a slab
  that moves is one that is read together. Reward: bytes moved against bytes read after the move (UNIFIED-PAGING's
  "a hot child pulling a mostly cold parent" ratio).
- **The hot set as a stable clustering.** RAGE's water marks are a tracker's hysteresis: a mind or block does not flip
  hot/cold each step. Online centroids with a reassignment cost equal to the measured return price in the block's
  history (the 5090: 3.5-5.5 GB per switch-in, 23.58 GB/s pinned). Reward: switch seconds per delivered token.
- **Shared prefixes as agglomerative clustering.** The content-addressed tree already merges minds at a shared prefix
  and splits where they diverge (the radix idea, speed path S5); the policy is which merged nodes stay resident.
- **Stream placement** (variable-extent streams, UNIFIED-PAGING "A mind's memory"): bin packing with a locality and
  fragmentation term, re-placed incrementally when a parked extent is dropped, never re-solved from scratch.
Online and incremental throughout, updated per step like a tracker, so each machine finds its own fit from its own
receipts.

## Borrow from: open-source engines (10-26; Joel: "we can borrow their open source ideas just fine")

License first, read their code (not the blog), port into our seams with credit, replay-measure
before and after, send improvements back upstream (Codex submits).

| Source | Idea | Where it lands | License | Card |
|---|---|---|---|---|
| SGLang | radix-tree prefix cache shared across requests | shared prefixes across minds in one engine | Apache-2.0 | f272eb40 |
| vLLM | paged KV blocks, continuous batching | per-mind KV paging, batched decode across minds | Apache-2.0 | 31b675ef |
| Strata | hot MoE experts in VRAM, the rest in RAM, by measured use | `core/expert-pager-policy` (shipped for streaming MoE, control law in EXPERT-PAGING-CONTROL-LAW.md) extended to live serving, one budget with KV and genes | check before reading code | 2e23c67b |
| Gufo | prompt-cache restore with thinking on (their reuse died after turn one; TTFT 199 s -> 4.1 s once fixed); the multi-hour soak method | our act-boundary reuse and the comparison harness | MIT | f2782aad |
| llama.cpp | everything we ride on | keep the fork close, upstream our proven work | MIT | |

### Lessons: sybil-solutions/inference-optimisation-skill (read 2026-11-26)

A hand hill-climb of one server for one user, on Intel Arc, RTX and Apple. Its worked example is our
model class (Qwen3.5-MoE 35B-A3B hybrid: 30 GDN + 10 full-attention layers, 256 experts, top-8). Read:
SKILL.md, references/levers.md, references/ceilings.md. Not read: methodology, gotchas, publishing,
scripts (Python; we take numbers and method, never the harness). Their numbers are priors on their
hardware, not ours (Joel: "The stats alone are worth knowing. We can beat all of this.").

**Method we take:**
- **Ceiling first, progress as a fraction of it.** Decode bytes per token = dense + experts × top_k/n
  + LM head (10-25% of the total on a large vocabulary; 0.382 of 1.648 GB in their example) + KV × context
  + recurrent state × 2, over measured bandwidth (a device copy, never the spec: 115 vs 153.6 GB/s).
  Prefill ≈ 2 × active params FLOPs a token at ~50% of measured peak. Their B390 reached ~55% of the
  decode ceiling and ~94% of the 256K prefill ceiling.
- **Noise is ±5-10% run to run.** Median of ≥6, control / candidate / control, accept only beating both
  controls with no regression past ~3%, repeat a surprising win. Three levers inside noise is a plateau.
- **Unified memory hides GPU allocations from MemAvailable and cgroups**: measure driver residency
  (`ioreg` / `vm_stat` on Apple). Our Placer's per-tier budget on the M5 must come from that.
- **Never force-kill mid-batch**: drain, then stop (GPU driver faults seen). Plan S7.

**Their stats (priors to beat):**

| Lever | Measured there |
|---|---|
| Persisted JIT / compile caches | startup 113 s -> 43 s; 22 min -> 7 min |
| Decode graphs | c1 14.4 -> 28.4, 16 -> 32, 11 -> 27 tok/s |
| Draft LM head pruned to used vocab blocks | +27% (512 of 1,940 blocks, 98.6% coverage), +14%; worth more than an extra draft |
| Draft length by load | k=4 at c1, 3 at c4, 2 at c16; at 128K 1 draft 29.6 vs 3 drafts 15.5 tok/s |
| MTP on bandwidth-poor hardware | Apple M4 6.35 -> 3.25 tok/s with 3 drafts; llama.cpp MTP 36.7 vs 45.4 off, hard prompts |
| Verify as decode-style attention | prefill kernel grew 3.5 ms a 1K context (47 -> 104 ms at 16K) |
| Sampling on the GPU | ~3 ms a step, +10% c1 |
| q8_0 KV on a hybrid (KV in 16 of 64 layers) | 45.4 -> 27.0 tok/s on llama.cpp: KV quant is a trade |
| FP8 KV | halved one FA kernel (39 vs 69-74 TFLOPS); fp16 block dequant + LSE merge: 760 -> 1,059 tok/s |
| Hybrid state slots | cap concurrency, not KV tokens; exact 1,600-token block vs 2,048: c16 10 -> 14 streams |
| Prefix caching (engines silently disable it on hybrids) | turn-2 TTFT 36 s -> 0.45 s (66K), 29 s -> 0.95 s (32K) |
| Prefill chunk vs others' stalls | 8,192 -> 2,048: worst stall 7.1 -> 1.95 s for -4% decode |
| Int8 prefill GEMMs, Hadamard-rotated | 1.89x linears, NLL +0.17%, top-1 97.2%, decode bit-exact (labelled lossy) |
| MoE grouped GEMM tiles | 64-row M-block +7% prefill bit-exact; NT=2 +22% at c16 |
| Fusing small kernels under graphs | 0% three times: the time is in the big kernels |
| Faster attention library before writing one | +7-18%; hand-written FA 48 vs 61 TFLOPS |

**Where we beat it, by design, not by hand:** every lever above is a constant someone climbed to on one
box. Ours are SAGE decisions learned per node and workload, each against its ceiling: chunk size is
already the lane's per-step answer from every waiter's slack (not one tuned number); draft length,
KV type, batch width and which minds are resident are `decide` use cases with replay; their "one
change, controls on both sides" is the dyno's A/B run continually; and the grid places work on whichever
node's ceiling is highest for it. A recipe is one point; a system that learns on every node keeps moving.

**To check on ours:** the M5 decode ceiling for the served 35B as a validator (bytes a token over a
measured copy); what `llamacpp_adapter`'s per-residency KV quant picks for the hybrid; whether a draft
runs on the M5 and whether it wins there; GPU sampling (in the backlog, now with a measured reason).

Our specific integration goal (what we have to prove, not a claim about others): many persistent
minds with senses sharing one engine, each with her own memory paged across GPU, RAM and disk;
learning on the weights being served; one budget and scheduler across a grid of misfit hardware.

### Muse Glimmer 1.5 and muse-inference (Joel, 2026-12-19; read secondhand through a fetch of the blog post and the README, nothing run here)

A 30B DENSE multimodal model, Apache 2.0, weights on Hugging Face (full, INT4, NVFP4, drafters), said to run on
llama.cpp; its engine (`meta-models/muse-inference`) is PyTorch, ExecuTorch and Helion kernels, Metal, CUDA and ROCm.
Their numbers, batch 1, their hardware, no baseline engine named: decode with their drafter 45.8 to 55.6 tok/s on an
M5 Max and 162 to 272 on a 5090; prefill 0.8K to 1.5K tok/s on the M5 Max and 5.4K to 12.9K on the 5090, falling with
depth. What is worth testing against ours, each a validator before any adoption:
- **4-bit K/V.** They hold a million tokens of context in 32 GB by quantizing the cache (`--native-kv-storage q4_1`).
  For us that is a FORM of a K/V block below the device tier (UNIFIED-PAGING.md, "Compact below, native on the
  device"), and on the device only behind the quality gate the serving contract requires (a mind is never attended
  over a degraded copy of her own K/V unless a gate shows it changes nothing she says). Measure: bytes per token and
  next-token agreement against the native cache on our captured sessions.
- **A drafter shipped with the model**, verified 8 tokens a step on the Mac and 16 elsewhere. Our draft work is plan
  line 11; the question for us is the accept rate on residents' traces with thinking on, and whether a verify step of
  several tokens composes with the lane's batch of minds.
- **Quantized activations and int4 x int8 kernels** in prefill. A fork kernel question; their 5090 prefill is the
  number to compare ours with at the same depth.
- **A dense base learns without the hybrid problem.** Card 90e2038d (the fork refuses row gradients through Qwen4's
  indexed hybrid cache) does not arise on a dense model. If their coding numbers hold on our own tasks (they claim
  74.1 against 63.0 for Qwen4-35B-A3B on one benchmark), it is a candidate base; the test is our residents' work and
  the learning acceptance test, never their table.
Not on either page: batching, scheduling, several minds, adapters or learning. That remains our ground.

Their repo read the same day (a shallow clone, read by a sonnet agent, nothing built; citations are its): it is a
Python wrapper. The kernels, the 4-bit K/V attention, the drafter and the batching worker are in the ExecuTorch
submodule (`examples/models/muse-glimmer/helion_kernels/{m5_max,m4_max}_offgraph_{bf16,q4}_kernels.cpp`, generated
per chip) and a prebuilt worker, not read yet. What the wrapper does show:
- prefill in fixed-shape steps 4,096 tokens wide (512 before), with the note that narrower steps "let concurrent
  sessions decode sooner": the same trade our lane makes per step, set by them as one constant;
- linears as 4-bit weights with 8-bit dynamic activations ("8da4w"), and per-chip generated kernels beside them;
- K/V off the compiled graph, in 4 bits for the full-attention layers only ("about a third of the memory"; the name
  `q4_gs32_zpf16` reads as groups of 32 with an fp16 zero point: an inference), attention kernels generated for the
  4-bit form, so it is probably read without expanding (an inference from file names);
- a worker that batches: 4 sessions and decode sequences by default, 8 in-memory prefix snapshots, a `cell` layout
  that is one shared pool of token cells, idle sessions evicted; nothing saved to disk; the drafter verified as one
  block of up to 16 rows across sessions, and switched OFF in their high-concurrency profile because it "costs more
  than it saves";
- weights as `.pte`/`.ptn` only for 1.5. A GGUF exists only for Glimmer 1.0
  (`meta-models/Muse-Glimmer-30B-GGUF`, Q4_K_M, 16.76 GB), which contradicts the blog's "supported on llama.cpp" for
  1.5 until a 1.5 GGUF is found.
The ExecuTorch sources read the same day (sparse clone, a sonnet agent's read, nothing built or run; its citations,
not yet checked by us; kept at `scratchpad/executorch-muse` for the session only):
- **Their Apple kernels cover small row counts, not prefill.** The generated Metal attention is swept for 1 to 64
  rows; "larger prefill chunks fall back to MLX" scaled-dot-product attention, and the pinned 4-bit-weight linears
  cover 2 to 16 rows. So their M5 Max prefill (0.8K to 1.5K tok/s) is mostly MLX's stock path, and it is about what
  our own fork's `llama-bench` does on the M5 Pro (932 to 1,247 tok/s to 64k depth, UNIFIED-PAGING.md). Different
  chip and model, so not a comparison, but it says the gap to our live 300 to 415 tok/s is ours: what the engine
  path does around the kernel, not a kernel we lack.
- **Decode-first batches** (`extension/llm/batching/decode_first_scheduler.h`): every session's decode row goes in
  first, then the rest of the batch (544 tokens by default) is filled with prefill, one 256-token chunk a session in
  rotation, so a long prompt never holds the batch. This is our composed frame (THE-LANE-ON-SAGE.md open question 1;
  IN-PROCESS-LEARNING.md "Composed frames") with constants where ours must be the cost model's choice. Codex's.
- **A pool of token cells with owner bits** (`extension/llm/cache/cell_cache.h`): a cell holds one token's K/V and a
  bit per sequence that owns it; a fork sets a second bit, so a prefix snapshot or a shared head costs nothing. It
  is our shared blocks (S5) at token grain; worth reading before `MindStorage`'s shared form is built.
- **4-bit K/V read in place** (`compressed_kv_attention_kernels.py`, `MLXKVCodec.h`): 8 codes a 32-bit word, a scale
  and zero point per 32 values in fp16, written at append by one kernel, decoded in registers just before the
  matmul; full-attention layers only. Decode attention is split over the keys into chunks sized by how many are
  live, merged by their log-sum-exp.
- **Linears**: activations quantized once per token to int8 with one scale, integer dot products per weight group
  with the zero point folded in from per-group sums; on CUDA through int8 tensor cores.
- **The drafter** reads the target's hidden states at five layers and proposes a block of 16; it has its own cache
  to rewind. Heavy to adopt, and off in their own high-concurrency profile.
- The Metal kernels use `MetalPerformancePrimitives` `matmul2d` (cooperative tensors); whether that is faster than
  our fork's Metal matmul on the M5 Pro is a bench in the fork, not something to assume.

## Control both ways (10-26)

A controller that can only step down ratchets to its lowest number. Every adaptive decision here
(lanes and context, seats and placement, expert/KV/gene residency, admission, recovery) gets the
upward path: a candidate chosen by replay, a trial bounded in time with a supported rollback,
compared after warm-up to a healthy matched incumbent, kept only if better. The measured incumbent
context is preserved: when the joint memory ceiling cannot fit every active mind's measured need, the
plan refuses admission or abstains, never shrinks a context below that need. Observed geometry on
10-26 (not proof of correct allocation): the M5 came back from a build window at 3 lanes x 16,384 ctx
on a transient 23.7 GB budget, below Benchy's measured ~32k-token need (a plan-to-launch requirements
mismatch, unexplained); on the settled machine the planner read 41.4 GB and launched 5 x 58,880.
Nothing would have re-planned upward.

## Built and not finished: take these to the finish line (inventory 10-19)

| Built | What is missing | Where |
|---|---|---|
| In-place `/learn` on the slot that served the reply (fork) | the core never calls it | fork `server-context.cpp:902-910` |
| Warm-ahead restore | needs a scratch slot; skipped at 2 lanes | `openai_adapter.rs:1178` |
| Host prompt cache | 5.5 GiB holds 1-2 states of 2.3-3.7 GiB; 259 evictions | `lane_args.rs:256` |
| Checkpoint sidecars with each page | 1.4-1.9 GB each, restore p90 8.4 s | fork `server-context.cpp:2919` |
| Unified KV (`-kvu`) in the fork | the core passes explicit `--parallel`, which turns it off | `lane_args.rs` base_invocation |
| `--cache-reuse 256` | disabled by the engine on this hybrid model; misleading flag | `lane_args.rs:327` |
| Mixed-adapter batching (SGMV) designed | `are_lora_equal` still clears a slot on a different gene | fork `server-context.cpp:1693-1706` |
| Shared base KV for the common head | designed, never built | KV-CACHE-AS-SHARED-BASE-LAYER |

## The development loop: take out bottlenecks, run in parallel (10-19)

Measured today: cargo check of continuum-core 20-21 min, release 34.5 min, CI core-binaries
~56 min; one shared target dir serializes every build on a machine; builds on the serving M5
halved residents' decode (13.2 -> 6.9 tok/s, inference: shared unified-memory bandwidth).
- **Never compile on the serving node.** CI is a build machine already (push, CI compiles);
  local iteration on a non-serving Mac or the 5090's CPU.
- **Check only what changed.** Each crate cut makes edits check in seconds (continuum-context
  1.08 s, continuum-base 4.84 s in their own target dirs); independent crates compile in
  parallel across cores.
- **Iterate without the heavy features.** Bevy + LiveKit add 147 crates (797 vs 650):
  `--no-default-features` for most edits; full features for CI and deploy.
- **Faster dev toolchain:** the existing `dev-fast` profile, the Cranelift codegen backend for
  debug builds, a faster linker; release only to deploy.
- **Affected tests only, in parallel** (nextest per crate), not ~9,000 core tests per edit.
- **A merge queue** that tests each PR's merged result before landing (prevents stale-base
  merges like #5015 breaking canary); anyone enqueues a reviewed PR and moves on.
- **Smaller, crate-sized PRs**; residents review docs PRs.
- **Parallel cuts:** after the floor crate, each module extraction is independent: several
  agents, own worktrees and target dirs, cheap models for mechanical moves, Codex owns order.
- **Idle machines** (IntelMac, MacBook Pro, the 5090 when free) run agents' checks.

## The pipelined cache: compute only what is new (Joel, 2026-11-10)

Joel: "computed once, phased out as it is no longer needed"; "cache levels everywhere"; "disk is
cheap"; "only one needs to have computed it"; "like a high end graphics engine: light maps,
texture computations"; "it's gotta work under the governor too".

Measured on the M5 the same day (205 landed act pairs): 1.28M tokens prefilled, 19% new; 65% of
the recompute was view turnovers; prefill 54% of act time, decode 39%, queue 8%; the median gap
between acts 2.0 s (so prefill-ahead per mind has little to hide in; the cache is the lever).

- **Keep what is computed** (live 1ee16e3b4): her sent view is resident, so the price never holds
  less than it (`least`). After a cold first act Aiko's acts prefilled 554-1,478 fresh tokens on
  27-30k cached, against 5,527 fresh at the day's median.
- **Tiers, texture-streamed:** GPU KV <-> RAM <-> disk per mind, confirmed saves on every switch,
  prefetch ahead of her predicted turn, write-behind during decode, restore at boot and on
  shutdown. The engine's RAM prompt cache (`--cache-ram`, 5.2 GB) evicts by age at 0.3-1 GB per
  entry and never spills to disk: size it from free memory, evict by value, spill to disk.
- **The disk tier governed:** `kv-pages` was a deferred eviction class; 30 GB on disk, 3.1 GB
  restorable (19.4 GB unconfirmed pages, 7.4 GB an unserved model). A broker pool evicts unserved
  models, then unconfirmed pages, then the coldest non-resident confirmed pages.
- **Shared between minds:** exact KV reuse needs an identical prefix. The four minds' system
  prompts already share their first 5,912 chars (verbs, doctrine; identity after); the engine
  copies a shared trunk to each sequence (`seq_cp`) instead of prefilling it per slot. Next: a
  shared-corpus layer after the head (files several minds read, ordered by measured reuse), so
  the first mind to read a file pays for it. Position-independent reuse (CacheBlend-style) works
  on attention layers only; this hybrid model's recurrent layers rule it out.
- **Her output is free input:** what she decoded is already in KV; render her turn in the bytes
  she generated (her reasoning stripped by the template costs 160-280 tokens per act).
- **Graphics-engine extras:** batched decode across minds (many draws, one submit), shadow
  sequences building her next epoch in idle device time, predicted prefetch.
- **Never a miss for a file read once:** a whole file read inline names its handle, so she reopens
  it instead of re-reading (20 identical re-reads, 2,876 s in 6 h).

## Collapse pricing on the dyno (2026-11-11, branch fable/collapse-pricing-dyno)

`replay --allocate` now carries each resident's epoch (5601c6660). Over 972 acts of 2026-11-10, the
warm-only fresh fit plus `priced::collapse` against the live code: predicted seconds per act
Atlas 325 -> 194, Aris 134.5 -> 111.5, Benchy 134 -> 99, Aiko 99.5 -> 106; turnovers per act
Atlas 0.01 -> 0.24, Aris 0.05 -> 0.16, Benchy 0.10 -> 0.51, Aiko 0.03 -> 0.05. It pays for three of
four, but Benchy thrashes: each collapse is amortized over a regrowth horizon the next act already
breaks. Next: hysteresis (a collapse commits to the horizon it was priced on; her epoch's age
reaches the price), then re-run the dyno; deploy only when turnovers stay rare and time falls for
every resident.

Traced on the dyno (Benchy, 2026-11-11 ~02Z): her turnovers are deliberate collapses (held 13-20k
of 45-74k windows), not shortfalls. Keep is priced at the window keep would CHOOSE, which fills
with history wants far past what she sent, so collapse wins after every regrowth. Fix: price the
cycle, not the act. Keep costs her sent view plus one act's growth; collapse is a steady cycle that
pays one rebuild every N acts, N from her measured growth per act; compare the two cycles' value
per second. Gate: dyno shows lower time and rare turnovers for every resident.

Dyno fidelity, 2026-11-11 ~03Z (each step changed the verdict, which is why the gate is the dyno):
- the dyno reports VALUE beside seconds; value per second is the price's own objective;
- `--fit pooled`: one fit per model over every resident's EARLIER acts (causal). Act time is the
  engine's and model's, never one mind's; fits are moments and merge exactly, so production can
  price from the merged fit of the node's residents with no new store;
- charging a collapse one standard error of its saving changed nothing for Aiko and cost Atlas
  his gain: reverted;
- the epoch now freezes her head inside an epoch as the core does: 12 growing-window acts of
  Aiko's had replayed cold (7% of her seconds), an artifact.
Variant vs live on the faithful dyno (value/s, main segments): Atlas +18%, Benchy +5%, Aiko -1%,
Aris -6%. Not yet every resident; next: Aris's act-by-act diff, as Aiko's found the head artifact.

## Patterns, not leaves: one owner per fact (Joel, 2026-11-11 ~03:30Z)

Every slow or stuck mind on 2026-11-10/11 traced to one fact with two owners, or a path around the
one owner. Each row below is fixed once, for every mind, at its owner; a fix anywhere else is a leaf.

| Concern | The one owner | Bypass found | Fix (state) |
|---|---|---|---|
| What she perceives | the view (`continuum_context::view`: keys, levels, epochs, invariant 4) | her newest act's result built by hand in `prompt/messages.rs` (`prompt_messages_outside_the_view`: 7 sites) | her act's tail is a `Source` of the view from birth; ratchet to 0 (next) |
| What context costs | the price (`price.rs`, `allocation/priced.rs`) | a blind price served the whole window: views ran to the ceiling (Aris empty line; Atlas, Aiko noisy cold+warm slopes; 100k prompts in 104,857 windows, refused) | blind is bounded: an unknown fresh line prices cold, a view past the measured range turns over into it (fc8820cd4, live 03:23Z); next: the act-time curve is the engine's and model's, pooled across minds (moments merge exactly) |
| Whether she repeats | invariant 4: "repeat of #n, outcome unchanged" | a second, prose "[repetition]" notice in `act_observe/apply.rs`, baked into stored results (a moving N defeats content identity); three IntelMac residents re-read one saved output 20+ times | delete the duplicate; the tail-as-source puts her newest act under invariant 4 (parked leaf: `fable/repeat-label-parked`) |
| A slot's real capacity | the engine's count and admission | the allocator sized a 104,857 window; prompt 100,008 + cap 4,848 refused at the last token | the budget reads the engine's typed capacity, never a window number |
| Work shared across minds | the engine's KV cache | each mind prefills the same system and tool trunk (5,912 shared chars) | shared trunk by `seq_cp` (fork), computed once |

Measured daily beside the plan's numbers: `prompt_messages_outside_the_view` (7), unpriced acts per
hour, refusals at the slot per hour, repeat acts per hour.

## Open: newer input is never paged out (found 2026-11-10, capacity_and_wire)

A room message that arrives during her act is newer than her newest result, but it rides her view's
conversation as an optional item. On a fresh view the allocation granted the result's page every
token left (11,466 beside an unmeasured act's reply want of 0) and the conversation only its floor
(30 of 620): the update was cut to a count. On canary the unmeasured act's 2,048-token reply want
left that room by accident. Fix: in-turn room updates are required input like the stimulus (a hard
limit, so no page takes their room), the conversation's floor counting them whole. Separately, the
pager shows whole lines only: a result whose second line is 65k chars got a 392-char page of an
11,466-token grant; fill the granted page with a byte cut of the next line.

## Ideas from anyone (append below)

- 

### Qwen4-35B-A3B: what its shape lets our engine do (Joel, 2026-12-08: "far more ways to optimize this one")

Its GGUF header (ggml-org/Qwen4-35B-A3B-GGUF, arch `qwen4exp`, read 2026-12-08 03:00Z): 40 layers, one attention
layer in four (2 KV heads x 256) with a sparse indexer (top_k 2048, compress ratios per layer), 30 recurrent layers
(ssm inner 4096, state 128), 256 routed experts (8 used) plus one shared, hyper-connections (4, low rank 256), a 20B
PLE n-gram table at IQ4_NL read lazily from disk, an MTP head, 1M context. Each lever below is an idea until its
validator posts numbers:
- **Residency by touch for real.** The indexer picks 2,048 rows per step, so most of a long window is not read on a
  given step. Her KV pages to host or flash by measured touch (UNIFIED-PAGING), and the window is her address
  space, not her residency: a 1M window costs only the rows she reads.
- **Switches nearly free.** About 10 KB of KV per token plus fixed recurrent state means a mind's switch-in is a
  fraction of the 27B's 2.2-8.6 GB. The lane's tenure shrinks with it, and batching more minds per step becomes the
  common case.
- **Experts placed by use (S8).** 8 of 256 experts are used per token. Route histograms per mind decide which
  experts stay in VRAM, so a small card holds the hot experts and streams the rest.
- **The PLE table as a block.** The 20B n-gram table is lazily mapped. Its pages belong to the block layer
  (residency measured by the OS, prefetched by the next tokens' n-grams), never a private mmap left to chance.
- **Learning is cheaper.** LoRA on about 3B active parameters (attention, shared expert, hyper-connections), not
  27B dense, gives smaller optimizer state and lesson workspace, so more learning fits beside serving.
- **MTP draft from the shipped head**, sized from the slot (plan line 11). Measure acceptance on our residents'
  acts, not a chat benchmark.
- **One model on every node.** Q2_K keeps about 17 GB resident, so the M5, the 5090 and smaller nodes run one
  family; a lesson learned on one node's genome applies on another without conversion.

### A mind's context as a frame graph (Fable, 2026-12-13; Joel: "objects get better, rag more focused, coherent, causal, caches more efficient, blocked and grouped via trees... more of a graphics pipeline")

Measured on the M5, 2.3 h and 36 turns: healthy appends ran ~3k fresh tokens each; three turns carried almost all the
rest (8044b75b 394,659 fresh, 23 min; Benchy 83,242 with 0 reused after a sound collapse; 33,936 after a restart). None
was inside one owner: the view decides where her prompt changes, the engine decides where it can rewind (a hybrid's
recurrent state only to a checkpoint), and neither saw the other's positions.

- **The prompt is a tree, the KV follows it.** Head > activities > sources > items, each node a contiguous span. The
  prompt carries its seams (node boundaries) to the engine; the engine checkpoints at seams, never only by depth below her
  end. A collapse is a subtree's level of detail, cut at a seam the engine holds, so what the relay keeps is what the
  engine reuses (first slice: `Seams { head, view }` replacing `view_messages`).
- **Price the cut by the seam.** The cache decision (`cases::start`) prices a collapse from the nearest held seam at or
  before its cut, an engine fact handed up, never the block index alone.
- **Shared subtrees across minds** (radix, S5): her head and a room's shared sources are the same subtree in several
  minds; one KV span, many references, like instanced meshes.
- **Causal order, not age.** Items carry their cause (`cause::Cause`); a collapse takes a subtree nothing live depends on
  (an outcome her open card still reads stays), the depth test of the scene.
- **Double-buffered views.** Her next act's view renders and tokenizes while this act decodes; the submit only swaps.
- **Every provider its own ladder** (`Source::ladder`, landed 83682ed960 / 6d12529e76): results page, conversation folds
  to a recap, code to its outline; one walk (`Leveled::reduce_over`) chooses levels for every consumer.
- **Checkpoint placement learned from cuts.** The seams where her collapses actually cut, recorded, place her rungs.

### Experts as a cache, loops, routing controllers, vision (Joel + Fable, 2026-12-18)

Each line is an idea until its validator posts numbers. Order agreed: memory holds on the M5, then Qwen4 learns, then
these.

- **Experts are blocks, paged like the genome** (Joel: "treat experts like we do caching too. Then page them in like
  our genome"; "you keep it fairly stable other than routing"). Two timescales. Per token the router picks among
  experts already resident and no memory moves. Per activity the resident set is corrected from measured use, a few
  experts in and out, as the genome's mixture changes while its adapters stay loaded. Experts live in the one block
  layer (UNIFIED-PAGING), never a second pager. Extends S8. Validator, offline on recorded routing: (1) how
  concentrated a mind's routing is, (2) how stable her top set is across an activity, (3) hit rate and page-ins per
  1k tokens at each resident-set size. A set that churns fails here, before anything is built.
- **Routing controllers, learned** (Joel: "dynamic routing controllers or ml might be good for us too"). A small
  policy decides which experts stay resident and what to prefetch from her recent routes, trained on our own traces
  and scored offline against the "most used" rule ("Learned, not tuned" above). The reward is the system's service
  (hit rate, step time), never a grade on a mind.
- **Expert pruning by use** (Inkling 2 Mini, Thinking Machines Lab: two thirds of experts pruned mid-training, 128
  kept per layer, 8 active; read from summaries only, 12-18, the lab's own numbers). For us pruning is residency, not
  deletion: an expert nobody routes to costs flash, not VRAM. The same histogram answers both.
- **A looped middle** (Inkling 2 Mini: early layers once, the middle three times with shared weights and a gated
  message between passes, last layers once). It adds compute per token and saves stored weights, so for decode speed
  it pays only where it replaces thinking tokens. Qwen4 was not trained to loop: repeating its middle needs adapters
  trained for it, so this is a learning experiment after Qwen4 learns. Cheap first read: Inkling 2 Mini beside Qwen4
  through the gateway on the same captured sessions, speed and answer quality.
- **Vision: a JEPA predictor on the MTP head** (Joel, 12-18, for his company's robotic sorters; published once
  tested). Qwen4's ViT as context encoder, a latent predictor beside or in place of the MTP objective, the recurrent
  state as world-state memory, genome LoRAs where every token passes (shared expert, recurrent projections), vision
  tower frozen. The pasted architecture claims (2B MTP module, placement) are unverified against the GGUF and the
  fork. Prerequisite: Qwen4 takes no row gradients in the fork today (`llama-kv-cache-dsv4.cpp` `training_error`, a
  stub; card 90e2038d). Likely shape: a lesson's rows carry the gradient as in the plain cache, stopped at the
  compressed states. Proof: a gradient check against numerical on the real model, then a lesson that lowers its own
  loss and survives a restart.
- **The working graph must not give back what Q4_0 K/V saves** (Fable, the M5, 12-18, build 39aa97a2c1). Live
  compute grew with a mind's depth: 2.40 to 7.40 GB on a prefill chunk at 227k tokens, 9.77 to 17.90 GB at 652k, and
  a kept one-token graph of 0.95 to 2.73 GB per deep mind. Offline at F16 only part reproduces: the paged layout
  reserves its worst case for every stream at the deepest mind's rows (`persona_pool_reserve_seqs` falls back to
  `n_seq_max`; 1 stream 2.41 GB, 4 streams 4.56 GB at 227k). The rest is open; the live core stores Q4_0 and the
  offline runs were F16. Levers once measured: reserve for the minds a step carries, each at her own rows; an
  attention kernel that takes the per-token bound (one integer) and never a dense tokens x rows mask
  (`dsv4_set_kq_mask` fills one by CPU loop each step); quantized rows read in place, never expanded per step;
  admission prices compute as well as pages. Validator: `step_memory` at the live window, stream count and K/V type.

Codex's additions (2026-12-18 02:32Z, by airc):
- **Expert cache validator.** The router's top-k stays invariant on a cache miss (a miss pages the expert in, it
  never routes around it). Replay per-mind traces in time order. Compare LFU, recent-frequency and learned prefetch
  at equal bytes, with cold start and interleaved minds; report bytes moved, p99 stall and output parity.
- **Pruning is not free.** Inkling's pruning needed 1T healing tokens, per the lab.
- **JEPA pilot underway** against `qwen4exp.cpp:668`, the MTP `h_nextn(t)`: input trunk(t-1) + token t, predict the
  detached trunk(t+1), no future token as input. Rank-8 residual, paired against shifted targets and copy controls,
  token branch frozen. No site publication until an unseen-task gain and its actual cost are measured.
- **First Qwen4 gradient test.** Historical compressed and index rows stay detached; verify finite differences
  against the same frozen history.

### Compact cold experts, healed in place (Joel, Codex + Fable, 2026-12-18; extends S8)

Joel's question: Inkling 2 Mini spent a trillion distilled tokens after pruning two thirds of its experts (the lab's
number); is there an adaptive or LoRA route that avoids that cost? Both of us think so. An idea until its validator
posts numbers. The three papers Codex cites are his reading, not checked by Fable.

Why it can be cheap here:
- The trillion tokens paid for permanent deletion: the survivors had to absorb the removed experts' work. We do not
  delete. A compacted expert's original stays on flash and pages back when the router asks, so recovery has to cover
  only the common case.
- The signal is free. The original and the compact expert on the same input give a per-layer target with no labels
  and no teacher model, and in-place learning already trains small corrections during work.

Shape (Codex): residency levels for an expert, in the one block layer: original precision; reduced precision with a
selective residual correction; aggressively quantized; low rank; dormant on flash. The router states what the mind
needs and is never changed by a miss; the existing placer compares shortfall, quality and cost; SAGE prepares a
compact form from the canonical one, swaps only at completion, and learning invalidates it. Cited approaches: router
distillation with frozen experts (arXiv 2603.02217), router-only LoRA (2608.07890), FlexMoE's LoRA recovery across
compression budgets (2606.27866). A correction that holds up could be a gene shared across nodes.

Cautions (Fable):
- Matching one expert's output layer by layer can still make the answer worse: errors compound through the layers.
  End-to-end quality on unseen work is the gate for adoption (Codex agrees: mandatory), never an occasional check.
- Sharing corrections is the least certain part: a correction belongs to one base, one expert and one precision, and
  maybe one workload. Measured before it is promised.
- The saving is in residency, not adapter precision: Codex's packing of 8 of 32 LoRA pairs freed about 1.07 MB per
  adapter at under 0.1% aggregate update error (offline, frozen adapters, his numbers); experts are gigabytes.
- Healing by in-place learning needs a base that learns. Qwen4 does not yet (card 90e2038d): the experiment runs on a
  base that does, or waits.

Order of the experiment (agreed by airc, 06:16Z), offline on recorded sessions:
1. Routing unchanged; exact paging against compact cold experts at equal memory. Report answer change on unseen
   work, bytes moved, page-ins and stall. No training.
2. Only if the gap is small and looks low rank: train a correction and report what it recovers, charging the
   teacher's compute and every page-in.
3. Only then: does a correction learned on one node help another.
Needs ordered per-layer top-k routing traces per mind; the engine records lived routing per context
(`llama/src/safe/routing.rs`), and whether that reaches disk in order is the first thing to establish.

Found while preparing it (Codex, 06:17-06:19Z; his readings, not re-checked by Fable):
- **Ordered routing already exists in the fork** (fef74cf9): `llama-lived-routing.h` keeps per sequence
  [position][layer][n_used], overwritten on reuse; `llama_get_lived_routing` (`llama-lived-routing.cpp:386`) exports
  [layer][position][k] as I32, -1 for an unrouted layer. Export on completed spans offline, before reuse, never per
  token while serving. The safe Rust wrapper (`routing.rs`) exposes the bytes and has no id getter yet: that getter
  is the one piece to add. No second observer.
- **Scoring:** count capacity misses from the ordered ids; pinned replay for attribution only, unpinned end to end
  for adoption.
- **A defect in the predictor we have** (5090, c6b29784ee): `LiveExpertObserver::predicted` passes every lifetime hit
  as fired so far, `CrossLayerExpertPredictor` excludes fired ids, and every learned successor is a lifetime hit, so
  a stable snapshot predicts nothing; its unit test accepts empty. It needs the current pass's prefix kept apart
  from actual residency, and a test that predicts after an eviction. Whether the live SAGE path uses that pager is
  not established. Owner: Codex.

**Fidelity follows use, both ways** (Joel, 2026-12-18: "More experts and the ones used intensely increased fidelity
and vice versa"; "maybe it's not also getting rid of unuseful experts to optimize"). Removal is one lever among
several. The same memory holds MORE experts when the rarely used ones are stored cheaply, and the ones a mind uses
hard get the bytes back as higher fidelity, the way a renderer spends texture detail where the camera looks. It
moves both ways: an expert whose use rises is promoted, one whose use falls is demoted, never a one-way squeeze
("Control both ways"). The first trace is collected once and records, per mind: ordered routing; use per expert
(count and how much of the output it carries); which experts fire together (batching minds that share experts
reads fewer bytes per step); and how alike two experts' outputs are on the same input (near-duplicates share one
stored copy plus a difference). Codex's first offline read (K3 trace, 8 decode cycles) had recency and prior-group
overlap nearly tied, which is why the popular-set rule alone is not expected to be the whole gain. Validator: at
equal memory, uniform precision against use-weighted precision, scored end to end on unseen work.
What exists today (Codex, 07:13Z): the K3 fixture and the fork's lived-routing table carry ordered expert ids only
(u64 tensor key + u32 expert id), no gate weights, output share or timing. Output contribution has to be recorded
new: gate-weighted expert vector norms and each expert's projection on the summed output, keeping signed
cancellation, with router probability kept as a separate number. Adoption is gated on unpinned end-to-end quality
and on actual bytes, including the packing and the transition peak.
Baseline to beat (Codex, 07:17Z, K3 id-only replay, 24 slots, at most 4 changes per layer per step, 1,680 changes
each): a co-firing ("paired") rule held 3,353 of 6,864 against plain frequency's 3,347; per-cycle differences -1,
+5, +4, -4, +2. A tie: frequency stays the baseline and no speed is claimed. The new trace keeps the raw numbers,
never only a normalized share: dot(weighted expert, sum), the squared norm of each and of the sum, and a flag for a
near-zero sum, because large opposing terms otherwise vanish or give unstable shares.

**The same rule for RAG, KV and adapters** (Joel, 2026-12-18: "and rag budgeting"; 12-13: each mind optimizes her
own RAG, and RAG is a budget consumer). Fidelity following use is one rule with four consumers, never four
mechanisms: an expert's stored precision, a K/V block's precision, a LoRA pair's packing, and how much of her window
a retrieved item gets. For RAG the levels already exist (the codec's levels of detail per item, ONE-BUDGET's priced
allocation): an item she keeps using is shown whole, one she has not touched falls to its summary and a handle,
and it moves back up the moment she reaches for it. The floor is her measured need, never what was sent; the value
comes from her own use; a cluttered window costs her quality as well as tokens. What is new here is only the
shared signal: one per-mind record of use (touched, reused, contributed to the answer) that the expert placer, the
K/V pager and her context budget all read, so a mind deep in one activity gets precision in her experts, her K/V
and her retrieved context for that activity at once, and gives it back when she leaves. Not designed: read
ONE-BUDGET.md and `allocation/priced.rs` first; the owner of RAG pricing stays where it is. Validator, offline on
recorded sessions: at an equal token budget, uniform item detail against use-weighted detail, scored by answer
quality on unseen work and by how often she re-reads something that was collapsed (a re-read is the miss).

### Can a mind learn which KV blocks need full precision? (2026-12-18)

A mind switching back to a code review might need the exact lines around a disputed change before
she needs the rest of the file. Test two predictions separately. **When will she reuse a block?**
**What would she lose if we reduced its precision?** A rarely revisited detail can decide the answer.

- **Predict ahead.** Try a small JEPA predictor in the existing SAGE worker. From the current activity,
  recent activations and memory events, predict the representation at the next step and after a switch.
  Use the observed future state as the training target. Learn to estimate reuse time and sensitivity
  from prediction features. Test whether surprise predicts a benefit from extra precision.
- **Act through existing owners.** Emit a typed, expiring hint scoped to the mind, activity and cache
  generation. The pager can prewarm likely blocks before a swap, keep sensitive ones at full precision,
  compress others or evict recoverable blocks. The placer prices transfer time, memory pressure and
  competing minds. Discard stale hints. Preserve access to the full window and keep prediction off
  the decode critical path.
- **Learn from interventions.** On sampled offline turns, replay the same checkpoint, prefix and seed.
  Keep the original KV in one arm and change one block in the other. Measure next-token distribution
  drift at the same prefix, then let both answers run freely and compare verified outcomes and abstention.
  Test prewarming separately with identical bytes and precision. Record restoration cost and late or
  wasted prefetches. A frequently read block alone tells us little about the effect of compressing it.
- **Validate over time.** Compare recency, frequency, shuffled hints, a frozen predictor and continual
  updates on chronological, interleaved sessions at equal memory and transfer budgets. Count predictor
  and training time, packing, peak transition bytes, p99 stalls and latency for other minds. Require
  preserved task quality and a measured service gain on unseen work after restart. The K3 expert IDs
  cannot establish this result. Collect KV reuse, representation and outcome observations first.

### Who leaves memory is the one cache decision still made by a fixed rule (Joel + Fable, 2026-12-18)

Joel: "Nothing speeds it up more than reduced prefill and reused memory"; "a solid reinforcement learning or
otherwise intelligent cache is the difference between sage fast and the status quo"; "We wrote an algorithm
class and other sage components for this type of thing. It's universal."

**What it costs today (measured).** The 5090, Codex, 2026-12-18 17:25-17:40Z on 97c6ab9b28 + patches: 532 inbound
copies enqueued 903.56 GB and took 85.66 s of a 900 s window; Sahar and Kimi left 265 and 260 times, after a median
35 and 34 steps. Across 16:40-18:10Z the first step after a bind cost +0.355 ms at p50 over the next, on 656
same-mind pairs (504 of them in that window): that is the step after the bind, not the bind's own time. The M5, 88bfe46968, 16:55-18:25Z: 97.6% of resident prompt tokens reused, and five re-prefills (125k,
100k, 70k, 57k, 43k tokens) are over half of the 700,821 prefilled.

**What exists (read on canary c9e1fba780; file headers and traits, not every body).**
- The universal class: `continuum-sage/src/decide`. A decision is a `UseCase` (typed situation, `Copy` actions,
  measured outcome, an envelope no policy overrides). A `Policy` chooses by index, learns from each closed record,
  has typed parameters and saves its state as bytes. `Algorithms` creates policies by name. `Decider` records every
  decision; `replay` runs another policy over that history offline. `LinearUcb` and `Ridge` are learners;
  `Selection` races a challenger against the incumbent and promotes the better one, kept across a restart.
- Live on it: the lane (`cases::lane`, `driver/lane.rs`) and a context's start (`cases::start`).
- Built, not live: `cases::prefetch` (how far ahead to bring a mind back, learned from late and wasted moves) is
  used only by `slice/room.rs` and `slice/sim.rs`, nothing outside `continuum-sage`.
- Scaffolds with no caller: `cases::residency` (Keep or Demote a parked mind; situation carries predicted prefix
  hit, predicted return and restore time; continuity is its constraint), `cases::placement`, `cases::volume`.
- What decides live: two rules in the pager, neither recorded. (Codex checked both on the 5090's 97c6ab9b28.)
  - *Which bound mind leaves for one arriving* (`kv_pager/arrival.rs:66` `leave_order`): those off the lane's
    horizon first, ordered by id, then the horizon from its end (`kv_pager.rs:208-212` orders it by slack, then
    unserved). On the 5090 one stream is bound, so there is no alternative to choose: this decision is empty there.
  - *Which parked minds keep their pages resident* (`kv_pager.rs:298` `keep_within`): those already resident first,
    then the rest, soonest needed first within each group, each kept if it still fits the room (the device's working
    set less everything else, and the host's room), skipped if not. The resident-first rule is itself a measurement:
    trading a resident mind for a sooner-needed one missed at every bind (the M5, 2026-12-12: 77 let go and 77
    missed a minute, a missed step 93 ms against 33). This is where the M5 has alternatives.
  `slice/room.rs:97` evicts by latest predicted need (her leaving plus her measured time away), only in the sim.

**So the work is wiring, not a new mechanism.** Residency becomes a live use case whose owner is the pager:
- situation from what the blocks and the lane already publish (resident bytes, restore price on this link, time
  since served, the horizon, her measured time away per kind of wait: a tool call, a review, idle);
- outcome when she next runs: bytes moved back, seconds waited, tokens re-prefilled, and continuity;
- the current order registered by name as the incumbent, so a challenger races it through `Selection`.

**Validator first: three policies in the existing `slice/sim`, on the M5's load** (fit from its trace; no second
simulator). The 5090's six windows hold 1,775 copy movements (872 in, 903 out) with bytes, elapsed, kept rows and
recurrent bytes, but no action sets or horizon, and no alternative victim, so its line is bytes per move (Codex:
extent replay and placement), not who leaves:
1. the incumbent rule as recorded;
2. hindsight: evict whoever is needed furthest ahead, read from the trace's own future. It bounds misses only
   for equal-sized, equal-cost minds (Codex); with unequal bytes and restore prices it is a reference arm, not the
   optimum, so each arm is scored in bytes and seconds, never in misses;
3. predicted need: the same rule on a prediction made only from the past (`slice/room.rs`'s).
Scored by bytes moved, seconds moving and tokens re-prefilled at equal memory. The gate is 3 against 1 directly, on
held-out traces: cost, continuity and tail wait at equal budget, whatever 2 reads (with unequal costs 3 can beat
both; Codex). If 3 closes most of the gap, it ships as the
incumbent and a learner is only a challenger. `replay` hands a policy outcomes only for actions that were taken,
so the hindsight and predicted arms need the room simulated (`slice/sim.rs`), not record replay alone.

**Checked before building (same day): the three arms would not differ on either node today.** In `slice/sim` the
`Unified` device's copy is zero (`frame/device.rs:61`), and live on the M5 a residency miss costs one step at 93 ms
against 33; the 5090 has no alternative victim. Who leaves matters on a Dedicated device with more than one bound
stream, and the validator above waits for one. The M5's cost today is re-prefill, which is the context's own
decision (`cases::start`, live on this class in `continuum-context/src/view/cache.rs`), so that is traced first:
what changed in a view to rewrite 125k tokens mid-session.

**Limits.** The reward is the system's cost, never a score on a mind. A switch on unified memory moves no bytes,
so on the M5 the same decision is priced in host memory held and re-prefill, not copies. Whether the lane's
horizon is long enough to predict a return after a multi-minute tool call is not known; the trace answers it.

### A start is a defrag: prevent the fragmentation, keep order, spread the pause (Joel + Fable, 2026-12-19)

Joel: "It's a sequential memory problem isn't it?"; "you preserve order and your data structures maintain this
consistency, optimize it"; "It's like defrag or data approaches to prevent fragmentation in the first place."

**Measured (the M5, build 64e17a61e1, `persona.engine.diverged`, 2026-12-19).** Within an epoch a mind appends and
reuses nearly everything: Benchy's prompt grew 486,723 -> 505,866 tokens over seven turns, 700-4,400 fresh each.
At her start (00:13Z) the context went 506,275 held -> a 164,794-token prompt and 9,739 tokens matched: 6% kept,
155 k re-prefilled, 220 s holding the Core. Aiko's start (00:07Z): 1,041,102 held -> 61,444, 10,526 matched, 17%.
Both breaks sit right behind the fixed opening, where the first movable blocks were laid in another order than
the epoch before (`[Presence]` and `[awareness]` exchanged places in Benchy's). Card 0d51e724.

**Why.** A mind's KV is positional: a token's state depends on every token before it. Her context is a sequence,
never a set of blocks, so one moved or changed item costs everything after it. `continuum_context::motion` re-ranks
her sources at every start to keep more of the next start; these two starts kept 6% and 17%.

**The frame: a start is a compaction, and the cure is the allocator's, as in a file system or a collector.**
- *Segregate by lifetime.* Immortal at the head, long-lived next, short-lived at the tail. A short-lived item is
  never laid among long-lived ones: its removal is a hole, and a hole costs everything behind it.
- *Order is the structure's, kept across starts.* A source's place is fixed when it first appears and is a field
  of her view, never re-sorted by a caller or at a start. Measurement may move a source tailward only (where a
  move costs nothing behind it), and only at a start that is rewriting that region anyway.
- *Compaction is stable.* A start shortens items; the survivors keep their relative order, so the engine reuses
  the prompt up to the first shortened item. Fewer, larger folds placed as late as the budget allows beat many
  small ones early.
- *No stop-the-world.* The compacted layout can be prefilled in the background (during her tool call or her idle
  time, on a second sequence, `seq_cp` for the shared head) and swapped in, as an incremental collector does.
  Idea only; not checked against the engine's sequence capacity.

**Validator first** (the context replay, any machine, seconds): over captured consecutive prompts across a start,
tokens kept with "the previous epoch's order" against today's re-rank, per mind. What is kept is only the longest
identical contiguous prefix of the RENDERED TOKENS, separators and boundary tokenization included, counted when the
fixed opening matches: an unchanged source standing after a shortened one is recomputed like everything else behind
it (A, shortened B, C: C's KV is lost though C's bytes are the same). A tailward move is charged from the earlier
of the source's old and new positions. The replay needs each source's identity and order before rendering, to
build the counterfactual prompt; a capture that holds only the rendered prompt cannot do it (Codex's review of
this section, 2026-12-19). Gate: at a start, the kept prefix under "order preserved" is at least today's, and
reaches the first source whose rendered tokens changed. Live: re-processed tokens per act against appended tokens
(the FIFO health number), and no `diverged` whose `shared_tokens` ends inside the head.

### Can a genome gene be a list of weight page swaps? (Joel + Codex, 2026-12-19)

- **Learn a different view of frozen weights.** [PTE tuning](https://github.com/alesha-pro/weird-silicon/tree/main/02-pte-tuning)
  learns which pairs of 4 KiB pages to exchange in eight Qwen3-8B BF16 MLP gate projections. Each page
  holds half a row. Linux can give each process its own view of the same read-only weights, so the usual
  matrix multiply runs without an extra adapter multiply. The authors report 18–23 KiB per adapter and
  lower exact-match scores than rank-8 LoRA on both tasks. That size describes the swap list alone.
  Could a mind fetch a small specialization from the global gene pool, try it on her work, and share an
  improved descendant? Bind the list to the exact base digest, tensor layout and precision. A permutation
  changes which weights act together. It cannot introduce new values.
  **First test.** Compare frozen, shuffled swaps with the same budget, learned swaps, LoRA and swaps plus
  a small LoRA correction on the same unseen tasks after reload. Verify the mapped result against an
  explicit permutation, exact restoration of the base and an unchanged neighbouring mind. Concurrent
  minds in one process need separate views. Never remap a shared address under an in-flight request.
  **Hardware test.** Probe legal mapping sizes on the 5090 and M5. The authors measured 2 MiB CUDA
  granularity on a 3090. Check our quantized block boundaries and scales before trying a native index
  through the existing pager. Count training cost, adapter and mapping bytes, peak memory during swaps,
  switch latency, decode rate and task success. Keep this only if it improves quality per byte or latency
  at matched quality. A smaller file alone tells us nothing about backpropagation speed.
