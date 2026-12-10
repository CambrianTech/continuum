# Dynamic Personas & Model Search — de-hardcoding the cooperative multi-persona system

> We are a cooperative multi-persona system, and it is still hardcoded: a fixed
> roster, a fixed model-per-role table, a static model catalog, and personas that
> only exist by editing Rust. This is the spec to make **who the personas are** and
> **what models they run** *data and dynamic discovery*, not code.

Companions: [[ask-anything-assemble-best-self-or-train]], [[shop-genome-market]],
[[room-purpose-is-per-recipe-not-an-enum]], 
[THE-LANE-ON-SAGE](../architecture/THE-LANE-ON-SAGE.md),
[GENOME-FOUNDRY-SENTINEL](../architecture/GENOME-FOUNDRY-SENTINEL.md).

---

## 0. Where this stands (2026-12-10) and what is built next

Joel, 2026-12-10: "we need the system to download these models, for other users. You are not building a system for
us alone, it is the community, so it must be automated"; "we will need a real catalog". The target model is
Qwen4-35B-A3B. This chapter owns the model catalog, how a node acquires a model, which quant tier it takes and which
model it serves. It is indexed from [docs/README.md](../README.md#runtime-architecture).

**Read on the M5 that day** (64 GB; the commands and lines are the receipts):

| Fact | Receipt |
|---|---|
| The node serves Qwen3.6-35B-A3B. Qwen4-35B-A3B is `ready` on disk and never considered, because a saved pin names 3.6 and a pin leaves the planner one candidate. | `serving/status`, `serving/plan`, `~/.continuum/state/serving-pin.state` |
| Moving the pin to Qwen4 is refused: "needs ~49.0GB of weights but this host's serving budget is only ~29.9GB". | `serving/pin`, 16:53:52Z |
| A model's quant tier is decided by file modification time: the newest main GGUF in its directory is the model. Q8_0 arrived after Q4_K_M, so Qwen4 is the 49 GB Q8_0 on this node. | `model_registry/artifacts.rs:576` `pick_best_candidate` |
| The fit prices the file's bytes as resident weights. Qwen4 Q4_K_M is 32.9 GB on disk and was measured at 24.6 GB RSS loaded at 262k (its n-gram table is read lazily), so a model measured to run is refused. | `serving_plan/footprint.rs:24`, the Qwen4 row's comment in `catalog/models/llama_server_frontier.rs` |
| A node with no weights serves nothing and prints "pull one with `continuum models/pull`". Nothing acquires a model unless a person runs that command. | `serving_daemon/catalog.rs:220`, `continuum-models/src/commands/pull.rs` |
| The catalog is 1,234 lines of hand-written Rust rows; its measurements live in comments. | `model_registry/catalog/models/*.rs` |

Sections 1 and 6 below predate the in-process engine and the crate cuts: where they say llama-server's `/v1/models`,
read "what the node can load"; file paths are as of 2026-10.

**Three kinds of fact, three owners** (Astra's condition, 2026-12-10). Today one Rust row and one mtime mix them:

1. **Declared**: what a model is. Its source repository, architecture, trained window, capabilities, chat
   template, and the tiers its publisher ships. Data, the same on every node, hydrated from the artifact where the
   artifact states it (`hydrate.rs` already does this for GGUF headers). This is the catalog, and it becomes an ORM
   entity that a node can extend without a rebuild.
2. **Measured**: what a model does on a class of hardware at one tier. Resident weight bytes, KV bytes a token,
   tokens a second at depth, and capability scores. Each is a receipt with its subject, build and time. A measurement
   is never typed into the declared row, and a model nobody measured on this class is measured at first load, not
   guessed from its file size.
3. **Held**: which verified artifacts are on this node's disk, by content hash. A fact about the node.

**What is built, in order.** Each slice ends with the M5 doing the thing with no hand step, then the 5090.

| # | Slice | Done when |
|---|---|---|
| 1 | The tier is chosen, never found: among the tiers a model's publisher ships, the node takes the best one whose measured resident bytes fit its budget, and names it. `pick_best_candidate` is deleted. | the M5 selects Qwen4-35B-A3B Q4_K_M with Q8_0 also on disk |
| 2 | Resident weight bytes are a measured fact per (model, tier, host class), read from the engine at load and saved. The fit reads it. A model not yet measured here is loaded once to measure. | the M5 serves Qwen4-35B-A3B with no pin |
| 3 | The node's target is stated once: the residents' model is a declared fact the planner reads. A pin stays an operator override and is reported as one wherever the model is shown. | a node with both models on disk serves Qwen4 with no pin |
| 4 | Acquisition is a SAGE component, not a command a person runs. A node whose target tier is not held acquires it, resumable and verified by hash, with progress on the bus for every client, and serves the best model it already holds meanwhile. `models/pull` becomes a request to that owner. | a fresh install on an empty disk reaches a serving resident with no command typed |
| 5 | The catalog moves from Rust rows to the ORM entity, seeded from a data file in the repository; measurements move out of comments into their records. | adding a model is a data change and `catalog/models/*.rs` is deleted |

Settled with Astra (2026-12-10 16:55Z): the 29.9 GB is already after credit. `budget.rs` `pin_fit_decision` adds
the incumbent's weight bytes to the live usable budget, so the loaded model is not charged against its replacement
(the M5's board at 16:54Z: 12.46 GB available, 25.14 GB ceiling, 28.72 GB attributed to the core). Her conditions
for slice 2: a measured resident size is keyed by tier, artifact digest and backend/offload; KV, scratch, training
and lazily touched pages stay separately priced under load; never a second credit.

## 1. The hardcoding today (what we're replacing — with file refs)

| What | Where | Shape |
|---|---|---|
| The roster (which personas spawn) | `persona/spawner_module.rs::plan_for_tier()` | hardcoded `Vec<DesiredRole>` (one Helper today; `[Helper, Coder]` commented for "slice 14") |
| Model per role × tier | `persona/role_template.rs` `helper_template()` / `coder_template()` | hardcoded `model_per_tier` maps of model-id strings |
| Roles | `experience/role.rs` `RoleId` | enum `Helper/Coder/Sentinel/Custom` |
| Model catalog | `model_registry/catalog.rs::models()` | static Rust `Vec<Model>` — NOT read from any `/v1/models` |
| Model resolution | `cognition/model_resolver/` | static filter chain over the static catalog |
| Persona identity | minted in `modules/persona_instance_manager.rs` (`Uuid::new_v4()` + derived name) + `persona/seed.rs` JSON | no persona-as-data; no `persona/create`; name derived, not authored |
| Per-persona model | `persona/supervisor.rs::ServedModelPersonaAdapterFactory` | **discards `profile.model_id`, sends `model: None`** → every persona shares the ONE loaded model |

**The sharpest consequence:** there is currently **no per-persona model** — every persona
runs whatever single model the engine has loaded. A cooperative team of specialists that
all think with the identical model is not yet the system we describe.

## 2. The thesis (what it should be)

Per [[ask-anything-assemble-best-self-or-train]]: given a *need*, the system
**assembles the best self** or **forages/trains** to become it. Per
[[room-purpose-is-per-recipe-not-an-enum]]: behavior is **data**, not an enum. So:

- **Models are discovered + selected to FIT the hardware** — this is the hard,
  high-value problem and the priority. Machines vary wildly (a 53 GB M-series, a
  Windows box with a big discrete GPU, a small laptop, CPU-only). The system must
  detect the host's real capability and pick the **largest/best model that actually
  fits** from the discovered set (llama-server's `/v1/models` ∪ the trust-scoped genome
  market) — never a hardcoded model-per-tier table.
- **Personas are data — a curated desired list now; generated-on-demand is the ideal
  endgame.** We already know roughly which personas we want to build (Helper, Coder,
  specialists…). So near-term a persona is a `PersonaSpec` (data: name, specialty,
  persona-card, a *model-fit policy*, trust scope) drawn from a curated list;
  generation-from-need (slice 6) is the aspirational top, not the starting point. The
  weight of the work is **model fit**, not persona invention.

### Scope: single-machine first; the grid is a deferred capability axis

Most users start on **one machine**, so optimize model-fit for the single host first
and do our best there. The grid adds a **shared capability** (route a too-big need to a
peer with the VRAM, [[compute-lease-boundary]] / [[inference-lanes-realistic]]) — a real
axis, but a *later* one. Design model-fit so "the capability I can reach" can grow from
"this host" to "this host + grid peers" without reshaping the selection logic, then ship
the single-host case first.

## 3. Invariants (the lessons — hold every line)

1. **No fallbacks.** If a persona's model can't be selected/assembled, **fail loud and
   name it** — never silently downgrade to a default model
   ([[fallbacks-are-illegal-fail-loud]]). A persona with no resolvable model does not
   spawn-on-a-stand-in; it surfaces the gap.
2. **One place.** A persona is defined in ONE data source (entity/seed), never split
   across Rust + data. The runnable model set has ONE discovered source (llama-server +
   market); the static catalog degrades to *priors/metadata*, not truth.
3. **Intentional + visible.** Boot/roster **announces** which personas are live and
   which model each runs (the same `boot_status` discipline that now announces the
   inference path). You always know — no silent "everyone shares one model."
4. **The engine (llama-server) is the runtime.** Selection resolves to a concrete model id the gateway
   serves (loading via the keystone / genome page-in if needed); the persona adapter
   sends that **explicit** id — which is also what lets N personas run N models on the
   one gateway ([[inference-lanes-realistic]]).
5. **Trust-scoped discovery.** Model / genome / persona discovery is bounded by the
   deployment trust boundary (home / hospital / public) via `GridTrustAuthPolicy`
   ([[lora-layers-p2p]]).

## 4. Architecture

**A. Model search/selection** (replaces the static catalog + `model_per_tier`):
- *Discover:* query the runnable set — llama-server `/v1/models` (live catalog) ∪
  the trust-scoped genome market. The Rust catalog stays only as priors (benchmarks,
  capability tags), never as the authority on what can run.
- *Select:* given a `PersonaSpec`'s need (specialty/task/fitness target), pick the best
  by fitness — capability match, context, benchmark priors, A/B history
  ([[search-then-ab-dont-start-from-zero]]).
- *Assemble:* the result may be **base + LoRA composed** for the need (the foundry
  composer), not just a bare pick.
- The persona adapter sends the **selected** model id (kill the `model: None` shortcut),
  so per-persona models are real and multi-lane.

**B. Persona generation as data** (replaces `plan_for_tier` + role templates + minted-only):
- `PersonaSpec` entity (data): identity, specialty, persona-card, model-selection
  policy, trust scope. Generalizes the existing `RoleTemplate` ORM from roles to
  personas.
- `persona/create` command: materialize a persona from a `PersonaSpec` at runtime.
- The roster = a **data query** (specs scoped to deployment + tier), not `plan_for_tier`'s
  hardcoded `Vec`. The existing spawner already materializes per-row — feed it the query.
- *Generate from need:* a manager/sentinel persona can author a `PersonaSpec` from a
  stated gap ("we need a gastro specialist") → model-search assembles its model → spawn
  ([[academy-training-design-corpus]], the cooperative-management angle).

## 5. Slice plan (VDD-gated; each no-fallback + boot-visible)

Reordered to lead with **model-fit** (the priority), single-host first.

1. **Capability detection + model discovery (single host).** Detect the host's real
   capability (VRAM/tier — the boot log already prints `GPU=… VRAM=…`) and discover the
   runnable set from llama-server's `/v1/models`. Boot announces both. The static
   `catalog.rs` becomes priors. *No selection logic yet — just "what can I run, on what."*
2. **Fit selection (replace `model_per_tier`).** Given capability + the discovered set,
   select the **largest/best model that fits** for a need; delete the hardcoded
   `model_per_tier` table and `plan_for_tier`'s model strings. Fail loud if nothing fits
   (name the gap — don't silently pick a tiny default). *This is the core de-hardcoding.*
3. **Per-persona model is real.** Adapter sends the **selected** model id (kill
   `model: None`); personas can run different fitted models/LoRAs on the one gateway;
   boot announces each persona's model. *Kills "everyone shares one model."*
4. **PersonaSpec as data + `persona/create`.** Personas become data drawn from a curated
   list (delete `plan_for_tier`'s hardcoded roster `Vec`); roster = a query; each spec
   carries a model-fit policy consumed by slice 2.
5. **Fitness + foundry assembly + genome-market discovery (trust-scoped).** Compose
   base + LoRA for the need; extend discovery to the P2P market within
   `GridTrustAuthPolicy` scope ([[shop-genome-market]], [[search-then-ab-dont-start-from-zero]]).
6. **Grid-shared capability + persona generation from need (aspirational).** "Capability
   I can reach" grows to include grid peers (route too-big needs, [[compute-lease-boundary]]);
   a manager/sentinel persona authors a `PersonaSpec` from a gap and the system assembles + spawns it.

## 6. Code map

| Concern | Today | Becomes |
|---|---|---|
| Roster | `spawner_module.rs::plan_for_tier()` (Rust Vec) | data query over `PersonaSpec`s |
| Persona def | minted UUID + `seed.rs` JSON | `PersonaSpec` entity (ORM) + `persona/create` |
| Model per persona | `role_template.rs` `model_per_tier` + adapter `model: None` | spec's model-selection policy → discovered selection → explicit model id |
| Catalog | `model_registry/catalog.rs` static Vec | llama-server `/v1/models` ∪ genome market; static Vec = priors |
| Selection | `model_resolver` static filter | fitness selection over discovered set + foundry assembly |

The bones exist (PersonaInferenceProfile, the per-row spawner, RoleTemplate ORM, the
serving gateway, the foundry, GridTrustAuthPolicy). The build is **making the roster and
the model a discovered/generated data flow** — slice by slice, each held to §3.
