# Genome routing experiments, December 2026

**Decision.** Use aligned cosine retrieval for candidate discovery. Keep outcome verification and abstention in the decision to activate or adopt. The tested learned mixture changed weights across cases but did not beat the strongest simple baseline on intact inputs. The proposed next test uses real compatible LoRAs and measures behavioral lift. [Architecture and trial design](../architecture/LEARNED-GENOME-ROUTING.md) · [Replay programs and raw aggregate results](genome-routing-replay/)

## What was measured

| Experiment | Inputs and control | Result |
| --- | --- | --- |
| Cross-model alignment | Last-token outputs from frozen Qwen3.5-0.8B Q8_0 and Qwen2.5-0.5B-Instruct Q4_K_M on 132 identical commit titles. Fit PCA per model and orthogonal Procrustes on 90 pairs. Retrieve among 42 held-out target vectors by cosine. | Top-one matches at 8, 16 and 32 dimensions were 22, 33 and 38. Shuffled fit pairs yielded 1, 0 and 0. At 32 dimensions, excluding the identical title gave just 4/42 nearest neighbors in the same crate, versus 8/42 with the projected target model alone. Identity matching transferred more readily than task relevance. |
| Transformer-free routing | TF-IDF nearest centroid on 396 single-crate commit titles. Train/validation/test sizes 257/59/80. Predict the crate. | 19/80 correct versus 12/80 for the majority crate. No validation threshold reached 80% precision at ten accepts. |
| Distinct views | Pair a commit description with identifiers from added Rust lines. Of 3,500 non-merge commits inspected, 465 qualified. File-disjoint train/validation/test of 355/31/79. Search 79 held-out changes. | BM25 got 55/79 top-one and 72/79 top-five. A trained word-to-identifier table got 20/79 versus 1/79 with permuted training pairs. Removing each change’s own title terms from its indexed identifiers yielded 3/79 for the learned table, 0/79 for BM25. |
| Confidence and cost | Choose a lexical margin threshold on validation. Test before and after adding distractors. | The gate accepted 52/79 and got 49 right. With 465 candidates it accepted 44 and got 40 right. Warm indexed scoring was about 10 microseconds per pretokenized query at 79 candidates. No energy, ingestion, fallback or model-extraction cost was measured. |
| Prior experience only | Predict the touched file from a change description using earlier changes ordered by commit timestamp. Validate on 70 queries, test on 140. | Correct file first on 20/140, in top five on 32/140; most recent file got 10/140. Only 53 test files had a prior example. The retrospective gate accepted 43 and got 11 right; recalibration could not reach 90% precision at ten accepts. Local branch visibility was unverified. Touched file is a proxy for useful experience. |
| Novelty and retention | Predict nearest prior crate using native Qwen embeddings. Start with 48 examples, hold out 12 early retention probes, calibrate distance on 30 and replay 42 later cases. Admit examples only after their label is available. | Distance-gated storage got 4/42 on the 0.5B representation and 3/42 on 0.8B, within the range of 300 matched-count random schedules. The 0.5B gate reduced old correct cases from 5/12 to 3/12. Storing verified mistakes yielded 6/42 on both models; retention fell on both. This small proxy study gives no basis for promoting either update policy. |
| Direct behavioral witness | Extract and compile the effective CPU weight-repacking assignments from PR 6359 before and after correction. Six fixed cases exercise serving and learning with CPU, partial and full offload. | Parent c6ca0c27e passed 4/6. Candidate a2d19f421 passed 6/6. Two serving-only cases recovered; the other four decisions held. This verifies a specific code change, independent of perplexity. It does not establish learned or end-to-end model improvement. |

## Can the mixer learn patterns?

Two score channels act as proxy experts: lexical retrieval and a translation table trained on paired views. Each candidate score is a weighted sum of their normalized outputs. The target is the exact matching implementation. The two conditions use the same held-out files and queries. The masked condition deliberately removes shared words and is a stress test.

| Policy | Intact top-one / 79 | Masked top-one / 79 | Intact / masked mean reciprocal rank |
| --- | ---: | ---: | --- |
| Lexical only | 55 | 0 | .786 / .022 |
| Learned translation only | 20 | 3 | .375 / .105 |
| Fixed equal mixture | 49 | 0 | .714 / .040 |
| Choose one expert using a validation-selected lexical margin | 45 | 0 | .629 / .056 |
| Learn contribution weights from outcome features | 55 | 0 | .781 / .037 |
| Same learner with shuffled training outcomes | 55 | 0 | .777 / .028 |

The **learned** router is trained to predict the reciprocal rank obtained by each of five scalar choices (second expert weight 0, .25, .5, .75, 1). Its inputs are available at ranking time: the experts’ margins, agreement, scores assigned to one another’s first choice, lexical coverage and query length. Seven file-disjoint folds produced out-of-fold expert scores on 355 training changes in both conditions. These are 710 routing observations, with two correlated observations per change. Ridge regularization was selected on validation. Test-time selection uses predicted utility and sees no answer label.

On intact inputs it chose the five weights 33, 21, 9, 2 and 14 times respectively. It learned a variable policy and recovered the lexical baseline’s top-one count, but shuffling outcome labels matched that count. On masked inputs it missed all top-one matches, including the three the translation expert could retrieve alone. This is an exploratory extension of an already inspected test set. Both channel scores were computed for this experiment. A zero contribution therefore demonstrates no compute savings. None of these arms applies adapters to a transformer.

A retrospective check measures the headroom available to the router. On intact queries, choosing the better individual expert with the answer in hand gives 56/79. Choosing the best of the five mixtures per query gives 58/79. Two cases require an intermediate weight to rank the target first. On masked queries, both ceilings are 3/79. These are upper bounds for this candidate set. The learner has yet to identify those two cases prospectively.

## Native two-adapter smoke test

Two distinct Kimi code_owner GGUF adapters were loaded into an isolated CPU process serving Qwen3.8-27B Q4_K_M, snapshot 0669b98607d47046c7c2b3f801011d54a08cfccf. The engine reported revision 7d72fbae7. We read the contribution scalars back before each pair of requests. Greedy decoding used three CPU threads, a fresh prefill and the same prompts in each arm. Two bitwise expressions have reproducible answers, 3 and 6 respectively. The initial newline-stop probe returned empty strings in all eight trials. A second run constrained output to one decimal digit.

| Adapter A, B | First output | Second output | Correct |
| --- | ---: | ---: | ---: |
| 0, 0 | 4 | 5 | 0/2 |
| 1, 0 | 4 | 5 | 0/2 |
| 0, 1 | 5 | 3 | 0/2 |
| 0.5, 0.5 | 5 | 3 | 0/2 |

The eight constrained requests took 7.70–8.13 seconds each. Fixed run order and two prompts preclude a speed comparison. These prompts test the native weighting and scoring path. They do not evaluate code ownership skills. The next outcome trial needs representative tasks with complementary successes from the two genes before training a router.

## Which crate owns this declaration?

We pinned the checkout at f425fb6119 and selected four public Rust types from different core crates. For each type, Git identified the crate containing its declaration. The isolated 27B model saw the symbol and two crate names. We swapped their positions and required one letter, giving eight prompts per configuration. A success on both presentations requires choosing the same owner after it moves. Neither local adapter request file contained a literal match for the four symbol names. Broader training exposure is unknown.

| Native adapter weights | Correct presentations / 8 | Correct in both orders / 4 |
| --- | ---: | ---: |
| Base (0, 0) | 4 | 0 |
| A only (1, 0) | 5 | 1 |
| B only (0, 1) | 4 | 0 |
| Equal mixture (0.5, 0.5) | 4 | 0 |

A alone located CoreSplit in continuum-vitals in both orders. All other arms always chose the second option. The benchmark comprises four distinct questions, with fixed arm order, greedy generation, fresh prefills and no opportunity for the model to abstain. This establishes one behavior change under the specified prompts. Generalization, learning during this replay and a policy for selecting A remain open.

A teacher-free lookup indexed 4,639 distinct public struct and enum names in 288 ms. Six queries together took 0.14 ms after indexing. It returned the correct crate and declaration line on all four questions. It abstained on Event (five declaring crates) and on an absent control name. We checked the returned lines against the pinned tree. This path requires source access and exact names. It covers declarations matching the replay grammar, excluding aliases, re-exports and generated definitions. The native arms had no source tool. Each model request took several seconds on CPU; the single run supports no speed ranking among adapters. Energy was unmeasured.

Run source-owner.cjs with a checkout, revision and symbol names. For the native replay, start a dedicated local llama-server with the same base and two adapters, in digest order from the results. Use CPU, three threads, a 512-token context, one slot and adapters initially inactive. Pass native-owner.cjs the checkout, revision, dedicated loopback port and the two exact adapter paths. It checks identity, reads back every scale change and restores starting scales on exit. [Replay and per-prompt results](genome-routing-replay/native-owner-results.json)

## How these results inform the mind and mesh

The observed serving bottleneck gives routing churn a concrete price. In a 900-second 5090 window, 3,178 native state moves copied 7.76 TB; inbound movement took about 745 seconds. Another window had zero resident completions, eleven one-off completions and only 0.306 seconds switching. These workloads show why both cache movement and completed resident work belong in an evaluation. They provide no evidence that geometric rotation compresses KV or that a new mixer would solve either window.

Kimi’s signed review and persisted staged-credit snapshot were separate receipts. Neither demonstrated an optimizer update or adopted phenotype. For a genome trial, require a trace from the lived episode through training, paired evaluation, adoption, restart and a new correct act. Federation adds an independently reproduced result on another opt-in node.

## Anticipating CI from project history

We froze 300 pull-request runs of Continuum Rust Tests (GitHub workflow 295951066). Keeping first attempts with a success or failure and one observation per head SHA left 168 heads. We evaluated the latest 68 by creation time, including 43 failures. For each prediction we admitted earlier results only after their recorded update time preceded the new run. All arms were teacher-free. Branch identity and title are GitHub snapshot values. The replay does not verify that a resident had seen them, that titles never changed, or that the current run was known in advance to finish without cancellation.

| Signal | Correct / answered | Abstentions | Failures predicted to pass |
| --- | ---: | ---: | ---: |
| Historical majority | 43/68 | 0 | 0 |
| Most recently completed run | 42/68 | 0 | 12 |
| Most recently completed run on this branch | 52/56 | 12 | 3 |
| Earlier run with most similar title | 56/68 | 0 | 3 |
| Same title retrieval, prior labels cyclically shifted | 43/68 | 0 | 1 |

The same-branch lookup made one false alarm. On the 12 cases without a previous result for that branch, title retrieval was correct on four, versus three for majority. Revisions of the same PR can share a branch, title and failing check. The observed signal supports looking at the preceding run to prioritize inspection. Exact-head CI still supplies the verdict. Independent projects and first-time failures remain untested. The initial 68 predictions took about 4 ms total after input parsing and tokenization, excluding data collection. [Replay](genome-routing-replay/ci-history.cjs) · [Frozen inputs](genome-routing-replay/ci-history-input.json)

## Measuring the incremental cost of learning on SAGE

The 5090 receipt for Kimi's code/owner lesson measured the legacy training seat. For 33,158 labelled reply rows it requested 119,388,648,320 bytes of shared compute workspace, reported 2,963,366,144 bytes of workspace already held and measured 36,176,000 device bytes in the optimizer role. The request was refused. The first figure is a graph-sizing request; it does not measure allocated VRAM or the extra space needed by in-process learning. The legacy driver floors its graph at the full reply length. Even when it cannot fit, it cannot measure a smaller tile of that reply.

The target is the existing SAGE frame with labelled rows, her resident state, and paged shadow and gradient blocks. Measure a serving-only baseline and the paired peak with learning active, using the same base, residents, context and frame budget. Vary total labelled reply length at fixed maximum tile size. Record peak incremental device bytes by role, host and disk growth, labelled rows consumed, steps, serving latency and completed turns. Check the accumulated update against a small reference and verify one durable commit and reload. The resulting measurements can distinguish extra frames for a longer lesson from extra device residency. The current seat receipt cannot establish that incremental peak. [In-process learning design](../architecture/IN-PROCESS-LEARNING.md)

## Research basis

Stanford’s factual-recall experiment mapped a hidden representation from one frozen model into another with a rotation and a global scale. Selecting layers by functional transfer substantially outperformed selecting by geometric similarity. Their reduced-dimension result concerns factual keys. [Plato’s Key](https://hazyresearch.stanford.edu/blog/2026-11-25-platos-key)

The JEPA theorem depends on positive pairs being suitable observations of the same latent scene. This motivates pairing distinct descriptions of the same verified failure. A shared topic alone is a weaker training signal. [Proving and Improving the Platonic Representation Hypothesis with JEPAs](https://arxiv.org/abs/2610.39302)

Learned within-model rotations for quantization and on-policy distillation with low-precision experts provide separate precedents for the compression and teacher-free student experiments. A cross-model hidden-state map is insufficient evidence for direct weight editing or adapter compatibility. [SpinQuant](https://arxiv.org/abs/2405.16406) · [Inkling 2 Mini](https://thinkingmachines.ai/news/inkling-2-mini/)

## Correction fidelity and the cost of returning to serving

Fable ran the CPU validator on fork `87331fd65` with the Qwen3.5-0.8B Q8_0 hybrid, 64 context rows, 96 reply rows and one SGD update. Against the same reply in one graph, three windows of 40, 40 and 16 rows gave update cosine 0.9072 and norm ratio 0.799. Six 16-row windows gave 0.8495 and 0.758. Even the best scalar rescaling leaves relative errors of 42% and 53%, computed as the square root of one minus squared cosine. Correction windows therefore need a differential test of gradient propagation across boundaries. The open test on the 5090 is whether a reviewed correction improves unseen work after restart.

On the 5090, 945 retained inbound KV swap receipts covered 3.53 TB. Median restore time was 400 ms and p95 was 457 ms. The 945 outbound receipts had median 20 ms and p95 26 ms. A cold-start logical prefix cache replay used a 4.80 GB KV budget derived from planner geometry and modeled 28.3% fewer inbound KV bytes. At 4.32 GB the reduction was 15.5%, with all individual restores fitting. At 4.08 GB, 173 restores exceeded the budget. This replay excludes recurrent transfers, per-layer page alignment and page-table workspace. Actual learning-page transfer costs and process memory high-water remain unmeasured.

The separate ready-only 900-second runtime window recorded 12 resident and eight one-off completions, 2.53 TB copied and 255.8 seconds of switching. It recorded zero milliseconds of learning. The deployed core had SHA-256 `BFF11DAE13733A56E69059FA5FFDA0748C0B74013562DD3986DEAB478501C23B` on development base `f425fb6119`. The immutable perception-vector change and its concurrency tests are in [PR #6363](https://github.com/CambrianTech/continuum/pull/6363).

## Reproduce

Use an isolated scratch directory as the working directory. Copy the adjacent replay programs there. The recorded runs used Node, ml-matrix 6.12.1, Git and the Windows Rust compiler for the isolated behavioral witness. Preserve the committed result files for comparison; scripts emit local results into their working directory.

1. From the Continuum checkout at f425fb6119, export three UTF-8 inputs into scratch. For history-input.txt run `git log f425fb6119 --no-merges -n 900 --format='@@%H %s' --name-only -- 'core/*/src/*.rs'`. For rust-changes.diff run `git log f425fb6119 --no-merges -n 3500 --format='@@COMMIT %H %s' --no-renames --no-ext-diff --no-color -U0 -p -- 'core/*/src/*.rs'`. For commit-times.txt run `git log f425fb6119 -n 15000 --format='%H %ct'`.
2. Run router.cjs to produce examples.json. Set LLAMA_SERVER to the local native binary. Run embed.cjs with model path, unused loopback port and output file (qwen05.json or qwen08.json) for each model. Use the Q4_K_M Qwen2.5 snapshot 9217f5db79a29953eb74d5343926648285ec7e67 and Q8_0 Qwen3.5 snapshot 6ab461498e2023f6e3c1baea90a8f0fe38ab64d0. The collector uses CPU, last-token pooling and three threads. Run align.cjs and novelty.cjs.
3. Run cross-view.cjs, prior-only.cjs, mix.cjs and learned-mix.cjs with Node. The first script exports the shared extractor and scoring functions. Repeated timing runs vary with host load.
4. Set CONTINUUM_REPO to a checkout containing both reviewed revisions and run behavioral-witness.cjs. The harness compiles extracted effective assignments into a temporary executable. It does not build the entire engine.

No production inference change, M5 deployment, learned gene adoption, global marketplace transaction or energy advantage is claimed by this record.
