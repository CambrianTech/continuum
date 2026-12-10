# The two-pass LM head: a coarse copy ranks the vocabulary, exact rows re-score the candidates

Owner: Cormac (IntelMac). Handed by Fable 2026-12-04 as lever (2) of the M5 decode work. Goal 11.

## The fault it answers

On the M5 (Qwen3.6-35B-A3B Q4_K_M, fork 9f2477f49, 2026-12-04, Fable's per-op GPU timing) a decoded token is
20.4 ms, of which the matmuls are ~22 ms of GPU time at one-token shapes, moving 2.27 GB at ~130 GB/s effective.
`output.weight` (q6_K, [2048 x 248320]) is 417 MB of those bytes, 18% of the token, read whole every token to produce
248,320 logits of which the sampler uses a handful. The head is one matmul; no fusion or kernel helps it: only
reading fewer bytes does.

## The mechanism

Two passes inside the graph, no API change:

1. coarse: `Lc = W_coarse · h` over the whole vocabulary, where `W_coarse` is a low-bit copy of `output.weight`
   (q2_K: 2.62 bits/weight, 167 MB on the 35B head);
2. candidates: `ids = top_k(Lc, K)`;
3. exact: `rows = get_rows(output.weight, ids)` (K rows of q6_K, 1.7 MB at K=1024), `Le = rows · h`, scaled by
   `output_s` where the model has one;
4. `logits = set_rows(Lc, Le, ids)`: exact logits on the candidates, coarse logits on the tail.

The sampler receives a dense `n_vocab` vector as before. Every op exists on Metal today (GET_ROWS on every quantized
type but TQ1_0/F8, TOP_K, SET_ROWS); CUDA and CPU have them too.

## The seam

Every model builds its own head today: `cur = build_lora_mm(model.output, cur, model.output_s)` in qwen3.cpp:61,
qwen35.cpp:237, qwen35moe.cpp:240, inkling2.cpp:433 and the rest. One `llm_graph_context::build_lm_head(cur)` owns
the head; the models call it; the duplication goes. `build_lm_head` is the exact head when `cparams.n_lm_head_candidates`
is 0 (the default until the live receipt) and the two-pass head otherwise.

The coarse copy is built once at load from `output.weight` (dequantize, `ggml_quantize_chunk` to the configured type,
upload beside the head) and owned by the model as `output_coarse`; a GGUF may also ship it as `output_coarse.weight`
from llama-quantize, which skips the load-time work. A tied head (`token_embd.weight`) is handled the same way.

Contracts, not fallbacks:
- a LoRA adapter on `output.weight` makes the two-pass head unavailable: the coarse copy does not carry the delta, so
  `build_lm_head` refuses K>0 with a typed error at context creation, never silently runs the exact head;
- `n_lm_head_candidates` is clamped by nothing: K > n_vocab is a configuration error;
- prefill (n_tokens > 1 with logits requested for several positions) uses the same graph; the coarse matmul is then a
  GEMM and the candidate gather is per row.

## The validator (exists, runs in minutes on any machine)

`~/.continuum/scratch/inkling-forge`: `head-capture.cpp` captures `result_norm` per token on captured resident text;
`requant-dump.cpp` quantizes a tensor with `ggml_quantize_chunk` and writes back the dequantized values a kernel
computes with; `head-validate.py` scores, per coarse type and K: recall@K of the exact argmax, two-pass top-1
agreement, share of the exact top-0.95 mass among the candidates, KLD of the two-pass distribution against the exact
head, bytes per token.

Measured 2026-12-04 on the Qwen3.5-4B tied head (q6_K [2560 x 248320], the 35B's vocabulary and type; 2,048 hidden
states from 6,144 tokens of resident captures):

| coarse copy | bits/w | K | argmax recall | two-pass top-1 | top-0.95 mass in K | KLD mean | KLD p99 | head MB/token |
|---|---|---|---|---|---|---|---|---|
| exact q6_K | 6.56 | - | - | - | - | 0 | 0 | 521 |
| q2_K | 2.62 | 256 | 100.00% | 100.00% | 96.5% | 0.0064 | 0.054 | 209 |
| q2_K | 2.62 | 1024 | 100.00% | 100.00% | 98.4% | 0.0030 | 0.029 | 210 |
| q2_K | 2.62 | 4096 | 100.00% | 100.00% | 99.4% | 0.0011 | 0.011 | 217 |
| iq3_xxs | 3.06 | 1024 | 100.00% | 100.00% | 98.5% | 0.0014 | 0.013 | 245 |
| q3_K | 3.44 | 1024 | 100.00% | 100.00% | 98.5% | 0.0007 | 0.007 | 276 |
| q4_K | 4.50 | 1024 | 100.00% | 100.00% | 98.5% | 0.0002 | 0.002 | 360 |

Greedy decoding is exact at every setting (recall 100% even at q2_K K=64). The prune acceptance floor in use is KLD
0.01-0.02; q2_K at K=1024 is 0.003. The exact top-0.95 set has median size 16 but p90 1,120 and max 12,603; the
coarse logits carry that tail, which is why the KLD is far below a truncated head's.

## Measured on the M5 (Fable, 2026-12-04, fork PR #181 at 0a9bf8963, Qwen3.6-35B-A3B Q4_K_M, Metal)

Implementation: `src/llama-lm-head.cpp` builds the coarse copy at context creation; `build_lm_head` in
`llm_graph_context` owns the head for all 154 model graphs; `--lm-head-candidates K`, `--lm-head-coarse-type`; a
LoRA on the head is refused at attach while K>0. The head adds 4 kernels a step (MUL_MAT, TOP_K, GET_ROWS, SET_ROWS);
scheduler splits stay at 2 for every K (the head path never leaves the GPU).

| operating point | tok/s, two quiet paired rounds (513 greedy tokens) | KLD mean | KLD p99 | PPL | same top | greedy |
|---|---|---|---|---|---|---|
| exact head (K=0) | 70.8 / 70.4 | 0 (reproduces the pin bit-exactly) | 0 | x1 | 100% | reference |
| q2_K, K=1024 | 74.6 / 74.4 (+5.5%) | 0.0074 | 0.044 | x1.0094 | 99.951% | byte-identical |
| q3_K, K=1024 | 73.5 / 73.5 (+4.1%) | 0.0018 | 0.011 | x1.0030 | 99.951% | byte-identical |
| q2_K, K=4096 | 73.5 / 73.4 (+4.0%) | 0.0021 | 0.015 | x1.0026 | 99.951% | byte-identical |

Quality on 12x1024 tokens of engine design text against the exact logits. The model's last-bit floor (any
bit-changing variation: upstream fusions off, -fa off) is KLD 0.0024 / same top 97.5%: both q3_K/1024 and q2_K/4096
sit under it; q2_K/4096 costs 7 MB more head than q2_K/1024, q3_K costs 66. The operating point: **q2_K, K=4096**, +4%
single-stream at a KLD under the last-bit floor, greedy exact. The library default stays K=0 (the exact head); the
serving plan passes `--lm-head-candidates 4096`.

Resident text, decode path (Fable, M5 window with the core stopped, 2026-12-04 21:3xZ, merged #183 + line): the
chosen point q2_K K=4096 scores KLD 0.0064 where the exact head's own last-bit floor on that text is 0.0056, and the
same top 96.95% for both: on the residents' real inputs the head adds ~0.0008 of KLD over the floor and no top-1 loss.

CPU, IntelMac, Qwen3.5-0.8B Q4_K_M, the branch rebased onto the upstream sync (fork fc6565243, 2026-12-05 00:52-01:04Z),
3.4k tokens of held-out resident text, `llama-perplexity -c 512 -ub 1` so every token takes the two passes: K=4096 vs
K=0 mean KLD 0.0017 (p99 0.019, max 0.048), same top 96.16%, PPL x1.0047. Yardstick on the same base, the exact head at
`-ub 2` vs `-ub 1` (a kernel-shape change and nothing else): KLD 0.0022, same top 92.2%, PPL x1.0026; the head sits
under that floor. (An earlier CPU receipt here, "4B KLD 0.0023, same top 100.000%", was a batched run and so measured
the exact head; withdrawn.) Greedy K=0 vs K=1024 vs K=4096 byte-identical over 48 tokens on the pre-rebase branch.

### The compute buffer is sized by the longest batch, not the decode step (Fable's review, 2026-12-04 20:28Z)

K=4096 failed 9 of 9 runs at 19:45Z with `kIOGPUCommandBufferCallbackErrorOutOfMemory` while K=1024 and K=2048 ran
clean in the same minutes. Not TOP_K: `get_rows` gathers K exact rows per output token as f32, and the scheduler
reserves the graph for the long batch (n_ubatch = 512 outputs), so the compute buffer is K x 512 x 2048 x 4 bytes.
Measured, MTL0 compute buffer: K=0 505 MiB; K=1024 4,601 MiB; K=4096 16,897 MiB (with -ub 32: 288 / 1,056 MiB). As
first written, K=1024 cost the live node 4.1 GB of GPU memory it never used at decode, and K=4096 failed whenever
the core held what it normally holds.

The rule (in `build_lm_head`): two passes only when they read fewer weight bytes than the exact head, coarse bytes +
K x n_out x exact row bytes < exact bytes. A decode step (n_out 1) takes the two passes; a long batch (prefill, the
scheduler's reserve) takes the exact head, so its gathered rows never size the buffer. Measured on the M5 with it,
3 paired rounds: buffer 505 MiB at K=0, 1024 and 4096, 0 OOM; exact 73.0 / 73.6 / 72.6, K=1024 76.4 / 76.7 / 75.6
(+4.3%), K=4096 75.5 / 75.1 / 75.4 (+3.1%); greedy byte-identical in all 9.

Consequence for every quality receipt: a batched `llama-perplexity` no longer measures the head (its 512-token
batches take the exact head); `-ub 1` does, every token through the two passes. On that path, 3 x 1024 tokens:
exact KLD 0.0042 against the base (the ub=1 batch-shape floor), K=4096 0.0062, same top 96.12% for both: ~0.002 of
KLD on the path it serves, no top-1 loss. Combined with the q6_K projections (K=1024): baseline 71.3, head 74.4
(+4.3%), projections 78.2 (+9.6%), both 81.8 tok/s (+14.7%); together KLD 0.0202, same top 94.0%, PPL x1.0102.

## Acceptance

1. `head-validate.py` on the target head (the 35B's `output.weight`, captured on the M5) at the shipped type and K:
   argmax recall 100%, KLD at or under 0.005.
2. `llama-perplexity --kl-divergence -ub 1` on 10k tokens of resident text, two-pass vs exact: KLD at or under 0.005,
   same-top within 0.5% of 100 (a batched run measures the exact head, see above).
3. Live on the M5: bytes per token and single-stream tok/s before and after on the same build, residents paused, with
   the per-op timing hook: the head matmul's GPU time falls by the bytes it no longer reads (~250 MB, ~2 ms at
   130 GB/s). A result inside noise is a refusal, not a merge.

## Headroom, after the first receipt

Recall is 100% at q2_K and K=64, so the coarse copy has room below 2.6 bits (IQ2_XXS/IQ1 with an imatrix,
~100-130 MB) and K has room below 1024; each is a validator run, not a design change. Inkling 2 Mini (201k vocabulary,
n_embd 2304) takes the same head unchanged.
