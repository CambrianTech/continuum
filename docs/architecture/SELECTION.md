# Selection: the fittest survives, everywhere we choose

Joel, 2026-11-28: "the stock learner can keep the equilibrium while the complex ml finds better solutions. It's a bit
like an evolutionary algorithm"; "you need entropy or diversity of the tested algorithms, otherwise it never finds a
better one. Maybe it tries N different designs" (from the ballistic-rectifier search,
[evolutionary-device-lab](https://github.com/CambrianTech/evolutionary-device-lab)); "the a-b-....z algorithms, and the
consortium. It can solve a lot of problems. The history and its type reusable."

Status: design. `decide::Selection` (#6310, 2026-11-28) is its first child and moves under it; nothing else is built.

## Why one owner

Whenever the system chooses between alternatives whose worth only the work can show, it needs the same five things:
candidates with identities, matched work to run them on, outcomes attributed to the candidate that caused them, a
calibrated verdict, and a population diverse enough to contain something better. Today three places carry their own
partial copy, and each has the failure the shared owner removes:

| Where | What it compares | Its failure, in its own words or measured |
|---|---|---|
| `continuum-genome/src/genome/gene_trial.rs`, `examiner/` | a trained gene, with and without, on her own turns | "the without-gene arm never filled and the gate never decided": no measurement, no verdict |
| `continuum-engine/src/inference/planning/service_rate.rs` (`incumbent_displaced`) | a challenger model's rates against the serving one | a one-shot comparison of predicted rates: no outcome attribution, no calibration |
| `continuum-sage/src/decide/selection.rs` | two policies of one decision, alternating | alternation can lock to alternating costs; repeated two-standard-error peeks promote by chance (Codex, 2026-11-28) |

## The tree

The grandparent owns what every contest shares; a parent owns how its kind of contestant is run; a child is a use.
A child declares only its difference.

**The differentiator: selection is a sort** (Joel, 2026-11-28: "it works via a differentiator like a sort algorithm
in an abstract form"). A sort knows nothing of what it orders; it needs a comparator. A contest is a sort over its
contestants whose comparator is evidence, and the one difference from an ordinary sort is that the comparator may
answer "not yet":
- `Differentiator<C>`: given two contestants' histories, `Better`, `Worse`, `Alike` (the evidence says no difference
  that matters) or `Undecided { needs }` (not enough yet, and what more it needs: which contestant, how many trials).
  The ordered-objective sequential rule is one differentiator; Pareto dominance over several objectives, a per-regime
  comparison (the champion of each niche) and a learned ranking are others, each behind the same trait, registered by
  name like any algorithm.
- The contest is the sort that uses it. Two contestants (A/B) is one comparison; N (A through Z) is a sort over
  uncertain comparisons: a tournament or merge whose pending comparisons are exactly where the next trials go, so
  assignment follows from the sort (run what the undecided comparisons need) instead of being a separate policy.
- A promotion is the head of the order changing; a retirement is a contestant falling below the population's floor.
  The consortium is the same sort per niche, with novelty deciding who may enter it.

**What is measured: no score, nothing normalized by hand** (Joel, 2026-11-28: "Normalized? Score? What is it being used
for in our cases"). Every contest we have measures the same two kinds of thing:

| Contest | Bounds: kept or broken | Objectives: what it maximizes |
|---|---|---|
| `fit` | wait against her wait bound; re-decisions at most one | the level's quality |
| the lane | each waiting mind's wait against her deadline | tokens per second |
| prefetch | lateness against the bound | room not wasted |
| the gene examiner | no worse on unrelated tasks; kept after a restart | her quality on related tasks it never trained on |
| the engine's upward trial | memory under its ceiling; no mind past her bound | acts per hour; median act time |
| a kernel or quantization | accuracy within its tolerance | speed; memory saved |

- **A bound is a measurement against a limit the system already declares** (the wait bound, the memory ceiling, a
  tolerance): its ratio at or under one is kept. It is normalized by its own limit, never by a chosen scale.
- **An objective stays in its physical unit and is never combined with another into a score**: tokens per second and
  quality do not add, and a weight between them is a guess. The differentiator compares two contestants on the same
  measurement within one contest, so a value is only ever compared with itself. Bounds first; then objectives in their
  declared order, or Pareto dominance where there is no order.
- **Significance normalizes itself**: a difference is judged against its own measured spread (the difference over its
  standard error, unit-free), which is why a learner's choices are the same under a hundredfold rescale of its value.
- So an outcome is a set of named, typed measurements, each declared a `Bound { limit }` or an `Objective { direction,
  unit }`; the history keeps them raw; nothing forms a score. What is maximized is what serves the resident (her
  quality, her waits, her work done), never a proxy for it.

**Many, cheaply, without bottlenecking an epoch** (Joel, 2026-11-28: "easily spawn many simplistically, choose the
best or even top N, so if advancing genetically we're not bottlenecking too much per epoch").
- **Spawning is cheap**: a contestant is a registry factory and a genome revision (a parameter family's values, a learner's
  state), so a generation is N byte vectors, mutated or recombined, never N hand-built objects.
- **Top N is a partial sort**: the differentiator orders only what decides membership of the top N, so far fewer
  comparisons than a full order; the top N, not one winner, parent the next generation (elitism keeps them alive).
- **Racing**: every contestant gets a few trials; one the evidence already places below the top N stops early, and the
  survivors get more (successive halving), so an epoch's trials go where the order is still undecided, never spread
  evenly over the hopeless.
- **Evaluation runs where it is cheapest**: offline contestants race on recorded and replayed work, concurrently, each
  a SAGE component on its own worker across the node's cores and the grid's idle nodes; online contestants are few at a
  time (each takes live decisions), so they are the offline race's survivors, entered into a bounded live trial.

**Breeding is an algorithm too, and the population breeds** (Joel, 2026-11-28: "use the population to generate the next
offspring so a slightly worse model isn't killed off so soon"; "you could choose crossing over but you could also do any
algorithm to generate the next offspring (interpolation, clustering)").
- **Parents are drawn from the whole population**, weighted by rank (tournament or rank-proportional), never the elite
  alone: a design second-best now is often one change from best, and a population that breeds only its winners loses
  its diversity. A niche's champion breeds even when it ranks lower overall.
- **`Breeder<G>`**, registered by name like any algorithm: N parents' genomes with their measurements in, offspring
  genomes out. Crossover (each parameter from one parent); mutation (within a parameter's declared range);
  interpolation (between parents in the parameter space); a distribution fitted to the top N and sampled (the CMA-ES
  family) or clusters with offspring around each centre, so each line keeps its own; novelty-seeking (where no member
  behaves). Each declares the genome kind it handles: interpolation means something for a parameter family with typed
  ranges, never for a learned model's raw state.
- **Breeders are selected as well**: the share of the next generation each breeder makes follows how often its
  offspring win.
- **The history window is the verdict's, not a constant.** Today a learner's record and memory ceiling are 4,096
  decisions (`fit`; the lane's 8,192 is about 3.5 minutes at its 26 ms step): right for a learner tracking the work,
  too short for a generation. A contest's history is its own durable ledger across restarts; the sequential rule stops
  when it has decided, so how long a verdict takes is measured, and the ledger's retention bounds what is kept.

**Grandparent: `Contest<C>`** (its own crate, below `decide` and the genome, so both build on it)
- **Contestants**: each with a stable identity (name and parameters, as `PolicyId`) and an immutable revision of its
  genome, which stays in custody of its owner's catalog (a learner's saved state, a gene's adapter, a kernel's build) and is
  referred to by revision, never copied into the contest (Codex, 2026-11-28); a genome is its learned or
  declared state as raw bytes with that identity in the header, refused whole by any other identity.
- **Assignment**: who runs which piece of work. Seeded and balanced within comparable work (never a fixed alternation,
  never by the situation alone), each assignment with its own id, reproducible from its seed.
- **The history**: one typed ledger of trials, reused by every child: the assignment id, the situation at its decision
  revision, the contestant, the probability it gave each admissible action (so an untried action's worth can be
  estimated off-policy), and the outcome, assembled from the events the work publishes (the frame's receipts, a turn's
  completion), attributed by assignment id even when late. A contest that cannot fill its history cannot decide, and
  says so as a typed state, never a silent wait.
- **The verdict**: objectives in order, never weighted against each other (a hard load first, then value); a
  sequentially valid rule or comparisons at windows fixed in advance, so looking often does not promote by chance;
  an A/A contest (a contestant against itself, costs alternating, completions shuffled) measures its false promotions
  and gates it.
- **Promotion and retirement** as events, each with its evidence; the incumbent serves until a verdict, and the hard
  bounds of whatever it decides are never relaxed for a trial.
- **Persistence**: the incumbent, the challengers, their genomes and the open trials survive a restart.

**Grandparent's sibling: the consortium, `Population<C>`** (same crate): the contestants themselves, kept diverse.
- **Niches by regime**: the work's regimes (pressure low or high, work stable or changing, few or many minds) each
  keep their champion, so the system can be right in two different situations at once (the device lab's winner beat its
  control in 13 of 27 conditions: there is no one champion, only champions per condition).
- **Novelty in behavior, not parameters**: a contestant's descriptor is how it acts on a fixed probe set of recorded
  situations and which regimes it wins; a mutant earns a slot only if it differs from the niche's members by a
  measured share of probe decisions (the lab: position and size changes alone do not earn a slot; an 11.6% area change
  was still a close relative).
- **Variation**: mutation of a parameter family's values, recombination of two parents' parameters, and a share of
  fresh designs every generation so the population never collapses onto one lineage.
- **Parameter families first**: a heuristic with a few meaningful parameters is a small, readable genome evolution
  searches fast; learned policies are contestants beside them, not the only path.

**Parents** (how a kind of contestant runs)
- `Online`: contestants that act per decision on the live stream (a `decide` policy): assignment per decision, outcomes
  per decision. Children: the lane, prefetch, `fit`; any future use case.
- `Offline`: contestants that are artifacts evaluated on recorded or replayed work (a gene, a kernel, a fork build, a
  quantization tier, a device geometry): assignment per replay case, outcomes per case. Children: the gene examiner,
  the engine's upward trials (CLAUDE.md speed path S3, "Control both ways"), model and kernel comparisons.
- `Bounded live trial`: an offline winner promoted to a time-boxed live trial with rollback, compared after warm-up to a
  healthy matched incumbent (CLAUDE.md, "Control both ways"), kept only if measured better.

## What is reusable, and how far

| Piece | Reuse |
|---|---|
| The history (typed trial ledger, event-assembled outcomes, propensities) | every contest; also any replay or audit of decisions |
| The verdict (ordered objectives, sequential rule, A/A gate) | every contest; any "is B better than A" question with measurements |
| Assignment (seeded, balanced, ids) | every contest; any experiment over live work |
| Genome bytes with identity | every learned or declared state that is saved and restored |
| The population (niches, behavior novelty, variation) | policy search, gene search, kernel and flag search, geometry search |

No contest grades a citizen's normal work (CLAUDE.md, "No harness"): contestants are policies, genes and artifacts; the
work they are measured on is the work the minds were doing anyway.

## Order

1. The grandparent's verdict and assignment, with the A/A gate; `decide::Selection` moves onto them. Gate (Codex): a crash
   between assignment and outcome restores the same trial id, contestant revision, regime and propensity; a duplicate
   outcome is accepted once; either arm without observations is insufficient evidence; A/A over the whole shortlist
   with repeated looks measures false promotion across the search.
2. The history: outcomes from events, propensities logged; `fit` and the lane fill it.
3. A parameter family (the lane's cost model) under selection.
4. The consortium: niches by regime, behavior novelty, variation.
5. The gene examiner and `incumbent_displaced` move onto the grandparent; their copies are deleted.
