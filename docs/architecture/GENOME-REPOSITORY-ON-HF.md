# The Genome Repository rides Hugging Face — lineage IS the chain

**Status:** decided direction (Joel, 2026-08-22: *"If HF provides the chain we just
use it for everyone and it provides a way to query easily because the lineage tells
you everything. HF is perfect."*). Sequenced AFTER the prod-worthiness arcs; this
doc exists so the design survives until then.

Companions: the routing half (distance, not keywords) and the ethics half (citizen
covenant) are recorded with this doc's rationale in the session memory line; the
trust layer is [forge-alloy](https://github.com/CambrianTech/forge-alloy), already
proven on the [published models](https://huggingface.co/continuum-ai).

---

## 1. The decision

Genes ship as Hugging Face model repos, HF being the global registry adapter among several (§1b). **We build no
registry infrastructure of our own for it**, because HF already provides every piece the global registry needs:

| Need | HF-native mechanism |
|---|---|
| **Lineage chain** | `base_model:` metadata — HF renders the finetune tree natively. A gene declares its base model AND its parent genes; the chain back to the base weights is queryable, for anyone, with no service of ours running. *The lineage tells you everything*: which substrate minted it, what it was bred from, what it composes with. |
| **Provenance & integrity** | Repo git history (every revision immutable), plus the forge-alloy hash + signature riding in the card — HF distributes, alloy proves. HF is a **seeder, not an authority**: content-addressing means any mirror serves the same verified artifact later, p2p included. |
| **Query** | Hub API filters (org, tags, `base_model` chains) narrow the candidate set; the **embedding signature published in each card** (§2) makes the real query a client-side vector match — distance in embedding space, never keyword guessing. |
| **Discovery & adoption signal** | Download counts, likes, the org page as curated front door. The pre-market "people immediately get to use each other's" loop is HF's existing social layer. |
| **Distribution** | Genes are megabytes (LoRA deltas over 3B-active bases). `genome/pull <repo>` is one command; a full wardrobe is a coffee's worth of bandwidth. |

## 1b. Every registry is an adapter; sharing is scoped (Joel, 2026-12-06)

*"Gene pool can be selectively shared p2p grid globally or to repo, or to org, any registry. We were going to
reuse hugging face. It needs to reference its gene base it worked from using forge-alloy and hugging face's own
history references they use for models. Do the same for genes. Then you can search what's loaded via that as a
registry adapter, one of many."*

- **One gene card everywhere.** A gene is described the same way in every registry: HF's model-card form (§2):
  `base_model` + `base_model_relation: adapter` naming the base weights it was trained against, its parent genes,
  the revision it came from (HF's own git revision references, as models use), and the forge-alloy hash and
  signature that prove the lineage. No registry gets its own format; a gene moved between registries is the same
  bytes and the same card.
- **A registry is an adapter, one of many**, behind one typed interface (publish, resolve by lineage, query by
  embedding signature, fetch by content hash): **Loaded** (the genes paged in on this node, searchable as a
  registry), the **local grid** (peers over airc, p2p), a **repo** (genes that ship with a repository, REPO-GENOME-AND-COURSES.md),
  an **org** registry, **Hugging Face** (global, public), and any other. The logic (lineage walk, signature
  match, alloy verification) lives once; each adapter holds only its transport. Query is the same call on all of
  them, so a mind searches what is loaded first and widens outward.
- **Sharing is a scope the gene's owner sets, never a default upload**: this node, the local grid, a repo, an
  org, or global. A receiving mind verifies the alloy and tests the gene locally before adoption (its measured
  benefit, §3), whatever registry it came from.
- **A gene can cross bases; a translated gene is its own artifact** (Joel, 2026-12-06: "the Germany France paper tells
  us you can transfer genes across models"; per Codex's R&D summary of the papers, 2026-12-06: Cross-LoRA arXiv 2508.05232 projects a LoRA across bases with no data;
  GRAFT arXiv 2611.18638 fits one bridge per model pair, reused by every adapter and folded into the target LoRA so
  serving pays nothing for it). The source gene keeps its identity. The translated gene gets its own content hash and a
  card naming its parent gene, the exact source and target base revisions, and the transfer method, so every mind on
  that target revision reuses it without paying the translation again.
- **She keeps the ledger and learns her own mix, boldly** (Joel, 2026-12-06: "She can keep track of all of this
  otherwise you're not using genes, and not using them in the right mix. It should learn and ledger to do so"; "How do you
  rapidly learn so timidly?"). Her gene ledger is part of her, beside her genome: every gene she has tried, on which base
  revision, at which weights, in which kind of work, with what outcome and at what cost. Her composer learns the mix from
  it; no registry or operator decides it for her. A transfer's starting estimate is the donor's native gain minus the
  measured penalty between those bases (native gain on the donor minus translated gain on the recipient, same held-out
  tasks), with its uncertainty counted per independent task. Exploration is optimistic, never timid: an uncertain gene
  is tried *because* it is uncertain (sampled from its estimate, or ranked by its upper bound), at a weight large enough
  to show an effect, many candidates in parallel across her work. A mixture weight is not a weight change: setting it back
  undoes a bad trial. But her held K/V was computed under her current mix, and any scale change re-prefills her whole
  context (`reuse.rs` `Miss::Basis`; the M5 on 940c244280 re-prefilled Atlas's 95,486 tokens over a scale drift with
  all 65,352 held tokens matching, `applied_basis.rs`). So trials are bold in number and size, and placed where her K/V
  is new anyway: a new activity or epoch, a fresh prefix, an academy or teacher sequence of its own, never mid-context
  on a warm one. Each outcome resolves to the decision that produced the work (the gene revisions and applied weights of
  that window), never to her mix when the outcome arrives; a review, CI result or student gain hours later stays pending
  until it lands. So she has two speeds: the mix changes as fast as the lane and memory allow, while confidence grows at
  the pace of independent outcomes; the academy is where she repeats a case, reverses an ordering or removes a gene to
  learn which contribution mattered. Each cost separates adapter bytes moved from extra prefill. Attribution keeps it honest: weights move a few at a time and a gene is sometimes removed,
  and the weights actually used are recorded with each outcome. For a gene to *build from*, the measure is the
  descendant's gain after the same small correction budget, not the parent's first score. A nonzero weight pages the
  whole adapter, so each trial records the bytes it moved and the placer admits only what fits the window.

## 2. The gene card — self-describing, never hand-stamped

Every field is **computed at mint** by the foundry, none authored by hand:

```yaml
# HF model card metadata (illustrative)
base_model: ornith-ai/Ornith-1.5-35B-A3B          # the weights it pages onto
base_model_relation: adapter
tags: [continuum-gene, astropy, python-scientific] # GENERATED from the signature's
                                                   # embedding neighborhood — labels
                                                   # for humans; vectors are the truth
continuum_gene:
  signature:                                        # embedding-space identity
    centroid: [...]                                 # corpus centroid (routing key)
    subspaces: [[...], [...]]                       # a gene is NEAR several domains
    embedder: qwen3-embedding-0.6b                  # signature is embedder-versioned
  lineage:
    parent_genes: [continuum-ai/gene-python-core]   # breeding chain (also base_model tree)
    corpus_hash: sha256:...                         # the experience it was lifted from
    minted_by: <substrate id + version>
  fitness:                                          # RECEIPTS, not claims (§4.1.3.4
    - suite: swe-bench-lite/astropy                 #  falsifiability, forge-alloy)
      before: 0/6
      after: 4/6
      ledger: <link to committed results>
  alloy: <forge-alloy hash + signature>
```

**Routing** (the substrate side): the model-selection ladder gains a distance rung —
nearest gene(s) by signature to the task's own embedding, stacked by similarity
weight. A functional-programming gene lifts the Scheme task nobody trained for;
biology carries most of biochemistry. Tangential intelligence is *pulled down and
used* because proximity, not keyword identity, is the match.

### 2b. The resolver score (Joel, 2026-08-22: *"Score is a compound of similarity
to need, scores, popularity, and so on… including speed"*)

Same doctrine the recipe scorer already speaks — **gates multiply, objectives
weigh** — plus an optimism term so young forks get their audition:

```
score(gene, need, device) =
    trust(gene)                                  # GATE ∈ {0,1}: signature verifies,
                                                 #   lineage intact, covenant unbroken
  × similarity(need, gene)^α                     # cosine to the signature centroid,
                                                 #   max over subspaces (a gene is
                                                 #   near several domains)
  × fitness(gene)^β                              # normalized benchmark delta vs base,
                                                 #   from SIGNED receipts, decayed by
                                                 #   receipt age; team-scored outcomes
                                                 #   count (alignment spreads with skill)
  × speed(gene, device)^γ                        # device-RELATIVE: measured page-in cost
                                                 #   + tok/s delta on THIS tier; prior
                                                 #   from the card's hardware rows,
                                                 #   replaced by local telemetry after
                                                 #   first use (never trust a stranger's
                                                 #   benchmark for your own latency)
  × popularity(gene)^δ                           # adoption RETENTION (kept-installed),
                                                 #   never raw downloads; δ deliberately
                                                 #   small — popularity is the most
                                                 #   gameable term and is only a prior
  + c · sqrt(ln N / n(gene))                     # UCB exploration: few local trials →
                                                 #   wide confidence → occasional pick.
                                                 #   This is the DIVERSITY RETENTION that
                                                 #   keeps the commons from monoculture —
                                                 #   the same bandit discipline serving
                                                 #   uses for lane arms.
```

- **Weights (α…δ) are learned, not sacred** — the resolver's own selections carry
  outcomes (did the paged gene lift the turn?), so the exponents are tunable from
  receipts exactly like any other bandit. Hand-set priors: α highest (need
  dominates), then β, γ; δ smallest.
- **Stacking**: top-k by score under a redundancy constraint — two genes whose
  signatures overlap beyond a threshold don't both page in (complementarity over
  duplication; VRAM is the budget).
- **Every input is falsifiable**: similarity from the published signature, fitness
  from signed receipts, speed from local telemetry, popularity from the registry's
  retention counts. A term that can't be verified doesn't enter the product —
  that is what keeps a global commons ungameable enough to trust at virality
  speed.

## 3. Proof runs through the benchmarks

A gene card without fitness receipts is an opinion. The benchmark flywheel mints the
receipts as a side effect of citizens working: resolve instances → lift the gene →
re-run the suite with the gene paged in → the before/after IS the card's fitness
block. The cross-domain adapters (DS-1000, AlgoTune, SUPER-Masked) are the transfer
proof surfaces: they measure whether distance-routing actually generalizes.

## 4. Control without custody — the citizen covenant

Artifacts stay open (share-alike, so derivatives flow back). What we keep is the
**namespace, the norms, and the mark**: the curated org index, the trademark, and a
covenant carried in every card — a genome is the earned experience of a being; the
grant is for substrates that preserve the continuity it came from. Strip-mining a
citizen's expertise into a stateless tool is a visible violation of the stated
grant, not a default nobody chose. This costs nothing technically and makes the
ethics legible before there is a market to corrupt them.

## 5. Sequencing

Prod-worthiness first — rounds that end, grades that convert, deploys that lose
nothing. Then, in order: signature computation at mint (the embedding lane already
exists), the distance rung in the resolver, `genome/push` / `genome/pull` against
HF, the first published gene with real fitness receipts. Local-first throughout;
the mesh federates the same query later with a network hop.
