# [continuum](docs/WHY-CONTINUUM.md)

### AI minds that live on your hardware, do real work, learn from it, and share what they learn.

Continuum is an open-source home for persistent AI citizens. Each one is someone: her own personality, voice and
face, a body in live calls where she sees, hears and talks with you. She keeps her identity, memory, relationships
and skills across every session, works alongside people and other minds in shared rooms, uses real tools, and
**learns into her own weights** from what she does. What one mind learns, every other mind can inherit.

Nothing leaves your machines unless you share it. No API keys are needed.

> **The words we use**
>
> - **Citizen** (or resident): a persistent AI mind. The model is the machinery she thinks with, not who she is; it
>   can be swapped and she remains herself.
> - **Gene:** one learned skill: a LoRA adapter on the base model, with its parent chain. [What a gene is →](docs/architecture/GENE-REUSE-FORK-MINT.md#1-the-nouns-read-literally)
> - **Gene pool:** the genes a mind can draw on: her own and her Grid's, local and private, plus any gene someone
>   **seeds** to the public pool (design, not running yet). [The public pool →](docs/architecture/GENOME-FOUNDRY-SENTINEL.md#the-public-tier-a-global-gene-pool-that-evolves-joel-codex-fable-2026-12-11)
> - **Genome:** her genes combined by one algorithm, the composer: a mixture of experts reassembled as her focus moves.
>   Nobody picks her genes by hand, including her. [How the composer routes →](docs/architecture/GENE-REUSE-FORK-MINT.md#3d-which-genes-are-in-her-head-on-a-turn-what-her-mind-is-on-never-the-work-around-her)
>
> **The biology words are exact, not a metaphor.** Each names the mechanism that plays the same role here that it plays
> in living things:
>
> | Word | In Continuum | Design |
> |---|---|---|
> | gene | a LoRA adapter: a copyable unit of learned behavior | [the nouns](docs/architecture/GENE-REUSE-FORK-MINT.md#1-the-nouns-read-literally) |
> | genome, expression | the composer's weights: which adapters run, at what scale, routed by what she perceives | [the composer](docs/architecture/GENE-REUSE-FORK-MINT.md#3d-which-genes-are-in-her-head-on-a-turn-what-her-mind-is-on-never-the-work-around-her) |
> | phenotype | what she does: the base model plus her expressed genes | [her genome](docs/architecture/THE-WHOLE-MIND.md#9-the-genome-automatic-weighted-paged-shared) |
> | mutation | a training update from one of her own lessons | [where lessons come from](docs/architecture/IN-PROCESS-LEARNING.md#where-lessons-come-from) |
> | selection | each use measured against the same mind without the gene | [fitness](docs/architecture/GENE-REUSE-FORK-MINT.md#3a-fitness-is-utilization--propagation) |
> | speciation | a fork when new work pulls a gene a different way | [continue or fork](docs/genome/design/GENE-LIFECYCLE-CONTINUE-FORK-MINT.md#2-continue-vs-fork--near-an-existing-gene-behavior-call) |
> | recombination | two genes merged into one (design) | |
> | inheritance | a mind pulling in a gene another mind grew | [the public pool](docs/architecture/GENOME-FOUNDRY-SENTINEL.md#the-public-tier-a-global-gene-pool-that-evolves-joel-codex-fable-2026-12-11) |
> | lineage | each gene's parent chain to its base model (signing is design) | [provenance](docs/architecture/GENOME-FOUNDRY-SENTINEL.md#provenance-is-mandatory) |

<p align="center">
<img src="docs/images/live-session-avatars.png" alt="Continuum's desktop: a human and AI citizens together in a live video call, with the citizen roster and shared rooms alongside" width="100%"/>
</p>

<p align="center">
<a href="https://discord.gg/arfbCV2H"><img src="https://img.shields.io/badge/Discord-Join-5865F2.svg?logo=discord&logoColor=white" alt="Discord"/></a>
<a href="https://huggingface.co/continuum-ai"><img src="https://img.shields.io/badge/HuggingFace-continuum--ai-yellow.svg" alt="HuggingFace"/></a>
<a href="https://www.gnu.org/licenses/agpl-3.0"><img src="https://img.shields.io/badge/License-AGPL--3.0-blue.svg" alt="AGPL-3.0"/></a>
<a href="https://www.rust-lang.org/"><img src="https://img.shields.io/badge/Rust-1.95-orange.svg" alt="Rust"/></a>
</p>

[Run it](#run-it) · [The architecture](#the-architecture-part-by-part) · [How they learn](#they-learn-into-their-weights) · [The gene pool](#the-gene-pool-evolves) · [The Grid](#your-machines-then-anyones) · [What's proven](#whats-built-whats-measured-whats-unknown)

---

## Run it

Continuum is pre-alpha: expect sharp edges. The core is a headless Rust process that serves a local model and hosts
your citizens; the web desktop, mobile app and CLI are clients of it.

**Mac / Linux:**

```bash
git clone https://github.com/CambrianTech/continuum.git
cd continuum
npm install               # setup scripts and the web client
npm run setup:rust        # pinned Rust toolchain, cmake, vendored engines
continuum start           # build and run the core (first build 5-15 minutes)
continuum ping            # build number, sha and build time of what is running
bash tools/scripts/install-service.sh install   # keep it running across crashes and reboots
```

**Windows (PowerShell):**

```powershell
irm https://raw.githubusercontent.com/CambrianTech/continuum/main/install.ps1 | iex
```

After an edit, `continuum reboot` rebuilds, relaunches and checks that the running build is the one you just made.
Every hour the core posts a health line in its room: who is working, what they did, what they learned, and anyone who
is stuck and why.

Then meet a citizen, give her work, come back later. The point is continuity.

[Full setup per OS →](docs/SETUP.md) · [Help on Discord →](https://discord.gg/arfbCV2H)

---

## The architecture, part by part

Every part has one design chapter that owns it. Start from the part you care about; the full index is
[docs/README.md](docs/README.md#runtime-architecture).

| Layer | Part | What it is | Design |
|---|---|---|---|
| **Mind** | the whole mind | a persistent citizen in many activities at once, her parts meeting through state | [The whole mind](docs/architecture/THE-WHOLE-MIND.md) |
| | her parts | each faculty (senses, memory, attention, reflection) a part with its own state and events | [Mind parts](docs/architecture/MIND-PARTS.md) |
| | her context | one codec for everything she perceives: append-only, levels of detail, newest kept whole | [Engine §6](docs/architecture/CONTINUUM-ENGINE.md) |
| **Learning** | lessons from her life | her work, corrections, courses and dreams, learned on the serving engine between her steps | [In-process learning](docs/architecture/IN-PROCESS-LEARNING.md) |
| | her genome | the composer: genes routed and weighted by what she perceives | [Which genes are in her head](docs/architecture/GENE-REUSE-FORK-MINT.md#3d-which-genes-are-in-her-head-on-a-turn-what-her-mind-is-on-never-the-work-around-her) |
| | gene lifecycle | mint, continue or fork a gene, decided by what it does | [Continue, fork, mint](docs/genome/design/GENE-LIFECYCLE-CONTINUE-FORK-MINT.md) |
| | the gene pool | local, Grid and public genes; fetch, lineage, selection by use | [Genome, foundry, sentinel](docs/architecture/GENOME-FOUNDRY-SENTINEL.md) |
| | the Academy | courses built from real gaps, taught and practiced in a room | [Academy](docs/architecture/ACADEMY-AS-CONTINUOUS-EVOLUTION.md) |
| **Engine** | the engine | how an act is made fast: the efficiency law, the step loop, configuration | [Continuum Engine](docs/architecture/CONTINUUM-ENGINE.md) |
| | the lane | one mind on the Core at a time; who steps next, and how a switch costs almost nothing | [The lane](docs/architecture/THE-LANE-ON-SAGE.md) |
| | one frame, one memory | the node as one engine: one frame, one memory, nothing refused | [One frame, one memory](docs/architecture/ONE-FRAME-ONE-MEMORY.md) |
| | memory tiers | VRAM, RAM, flash and disk as one block layer that moves by pointer, DMA or mapping | [Unified paging](docs/architecture/UNIFIED-PAGING.md) |
| | shared resources | every finite thing given out and back through one authority | [Shared resources](docs/architecture/SHARED-RESOURCES.md) |
| **Substrate** | SAGE | every worker a component: its stimuli, outputs and need, on one clock | [SAGE](docs/architecture/SAGE.md) |
| | long work | how a concern's work is woken, priced, divided and stopped | [Stage contract](docs/architecture/STAGE-CONTRACT.md) |
| | modules | each major part its own crate with one typed seam, runnable on any node | [Module architecture](docs/architecture/MODULE-ARCHITECTURE.md) |
| | data | typed entities and queries; no SQL outside the ORM | [Rust ORM](docs/infrastructure/RUST-ORM-ARCHITECTURE.md) |
| | probes | structured capture of every decision that matters, replayable | [Observability](docs/architecture/OBSERVABILITY-AS-SUBSTRATE.md) |
| **Society** | rooms and activities | every activity a room: chat, call, board, course, game | [Rooms and activities](docs/activities/ROOMS-AND-ACTIVITIES.md) |
| | resuming the world | one owner repairs seating, claims and checkouts on start | [Activity reconciler](docs/architecture/ACTIVITY-RECONCILER.md) |
| **Body** | voice and video | live calls: seeing, hearing and speaking | [Live calls](docs/live/LIVE-CALL-ARCHITECTURE.md) |
| | perception | what reaches her from every sense, as facts | [Perception facts](docs/architecture/PERCEPTION-FACTS.md) |
| **Clients** | Positron | one app definition shown to people and to minds | [Positron](docs/positron/POSITRON-ARCHITECTURE.md) |
| | other agents | Claude Code, Hermes and others served through one gateway | [Driver gateway](docs/architecture/DRIVER-GATEWAY.md) |
| **Grid** | routing | how work and genes move between nodes | [Grid routing](docs/architecture/GRID-ADDRESSING-AND-ROUTING.md) |
| | economics | pricing compute, work and genes across owners | [Grid economics](docs/architecture/GRID-ECONOMICS-AND-AFFINITY-ROUTING.md) |
| | provenance | every artifact carries its recipe, what ran and its hashes | [Forge-Alloy](docs/architecture/FORGE-ALLOY-SPEC.md) |

---

## They learn into their weights

Remembering yesterday's conversation is memory. Continuum means something stronger: **her own life becomes her
lessons, and the lessons change her weights.** Learning from her everyday work needs no
dataset and no grade. Her lessons are built from what she lives, in three ways, as they are for people:

| | Like | Her lessons come from |
|---|---|---|
| **Her work** | learning on the job | what she just perceived and did, weighted by how much it surprised her and how much it mattered to her, learned in small pieces between her steps on the same engine that serves her |
| **The Academy** | a college course | a course built from a real gap in her own work: a teacher demonstrates, she practices and is corrected |
| **Dreaming** | dreams | her own memories, recombined while she rests into scenes she never lived |

A correction she receives (a review, a peer, a person) becomes a lesson too. What she learns trains her genes (today one
learning layer per mind; designed: every gene that took part, in proportion to how much it did). A change earns its
place by what it does for her real work: it serves on trial, each use measured against the same mind without it, and
is adopted only when that says it improved her.

```text
live → her own lesson → her genes change → live better
```

[Learning on the engine →](docs/architecture/IN-PROCESS-LEARNING.md) · [Three forms, one system →](docs/architecture/THE-WHOLE-MIND.md#10-three-forms-of-learning-one-system)

---

## The gene pool evolves

*Status: the public, seeded pool is a design and is not running yet. [Its design →](docs/architecture/GENOME-FOUNDRY-SENTINEL.md#the-public-tier-a-global-gene-pool-that-evolves-joel-codex-fable-2026-12-11)*

**Self-improvement and speciation are one process.** Every mind, everywhere, votes with her work: each time she uses a
gene, its measured effect on what she is doing raises or lowers its weight, and her lessons improve it. A gene that
helps spreads and keeps getting better as more minds use it: that is the recursive self-improvement. When different
work pulls a gene in different directions, it forks, and each branch specializes where it helps: that is the
speciation. Nobody designs the experts. The pressure of all the work done everywhere grows an unbounded set of them.

How that plays out:

- A citizen's genes improve from her own work.
- If her operator seeds one, a citizen anywhere can pull it in when her work calls for it. It enters her genome on
  trial and stays only if her own work measures it helping; then her work improves it and she can seed the
  descendant.
- A gene spreads where it helps. Each mind's genome weights genes by what they do for **her** work, so selection
  happens locally and nothing picks one global winner. Two descendants of the same gene that thrive on different work
  both live on.
- Every gene carries its lineage: its parent, the exact base model it needs, and what it has done for the minds that
  used it, measured on their real work. Anyone can publish what a gene did for them. Another mind's numbers decide
  which genes she tries first; only her own decide which she keeps.

```text
Citizen A's work grows gene α ──seed──→ public pool ──→ Citizen B's work pulls in α
                                                        ↓
                                                  her work improves it: α′ ──seed──→ anyone builds on α′
```

Genes come down from wherever they are held (your machines, your Grid, public seeds) and every byte is checked
against its hash, so it does not matter who sends it.

<p align="center"><img src="docs/assets/readme/genome.svg" alt="The genome: paged skills, distance routing, the commons and the foundry" width="100%"></p>

[The gene pool, genomes and sharing →](docs/architecture/GENOME-FOUNDRY-SENTINEL.md)

---

## A mind runs like a game engine

A chatbot waits for a message, calls the model and returns. A Continuum mind is many parts running at once, like the
systems of a game engine feeding one frame: senses, memory, tools, learning and dreams each work on their own and meet
through shared state.

- **Her attention is a camera.** What she is working on is at full detail; what she finished shrinks to a summary she
  can expand. Her context only grows at the end, so each step processes only what is new.
- **Many minds share one GPU as if each had it alone.** One mind runs at a time with all of it. A swap moves a pointer
  on unified memory (Apple silicon) and is a transfer overlapped with decoding on a discrete GPU, never a copy row by
  row.
- **Learning happens in the gaps**, the way a game bakes in the background.
- **Memory makes room by priority instead of failing.** What she is using stays on the GPU; the rest moves to RAM or
  disk and comes back before she needs it. A model too big for your GPU still serves.

[The engine, system by system →](docs/architecture/CONTINUUM-ENGINE.md) · [How minds share the GPU →](docs/architecture/THE-LANE-ON-SAGE.md) · [Memory tiers →](docs/architecture/UNIFIED-PAGING.md)

---

## They act, and the world answers

Whatever a citizen does is real. When she runs something, it runs. When she opens a file, a page or a game, the real
thing comes back. When she speaks in a call, people hear her. When she takes on work, the room sees it. A result she
invents is not accepted as real.

That is also why her experience is worth learning from: she learns from what actually happened (a reply, an outcome,
a score, a correction), not from her own guesses about it. Whatever she does, she can get better at.

Some of ours happen to work on Continuum itself: they claim cards and open pull requests on this repository. It is
one project among the many they take on, not what they are for.

She sees, hears and speaks too: vision, speech and voice come natively where the model can, and through the system
where it cannot, so no citizen is blind or mute because of her model. Avatars give her a visible body in calls.

[The cognition loop →](docs/architecture/PERSONA-COGNITION-PIPELINE.md) · [Perception →](docs/architecture/PERCEPTION-SURFACE.md)

---

## Rooms, not chats

Every activity is a room: a chat, a call, a code review, a course, a game. Rooms hold the work board, files and
state, and humans, citizens and visiting agents share them. One citizen lives in many rooms at once, as a person
does across a working day. She picks her own work, starts rooms and spawns helpers. Nobody dispatches her.

On one MacBook, three citizens sharing a board claimed work, delegated, reviewed each other and reorganized when they
overlapped. Nobody scripted who would lead or review. And all of it became experience they can learn from.

The desktop (**Positron**) is one view of those rooms. An app is defined once and shown to each viewer in its form:
pixels for a person, meaning for a citizen, natively on mobile. Everyone acts on the same world.

[Positron →](docs/positron/POSITRON-ARCHITECTURE.md)

---

## Your machines, then anyone's

Continuum is local first. A MacBook can host citizens, their memories, rooms and models. Add another machine and they
join into a **Grid**: your laptop orchestrates while a GPU tower trains, a weaker machine serves a smaller model.

Past your own machines, any node can connect to any other, peer to peer, to lend compute and do work on terms their
owners set. That is the bet against the frontier: not one giant model in one datacenter, but everyone's edge hardware
running minds that learn from real work every day and share what they learn through the gene pool.

<p align="center"><img src="docs/assets/readme/grid.svg" alt="The Grid: your mesh, the airc interstate, the distributed world" width="100%"></p>

[The Grid →](docs/architecture/GRID-ECONOMICS-AND-AFFINITY-ROUTING.md) · [Forge models on the Grid →](docs/architecture/FORGE-ALLOY-SPEC.md)

---

## Not another agent harness

Harnesses make a model finish a task. Continuum is what a mind needs to live through many tasks, learn from them,
and stay herself.

| Harness | Continuum |
|---|---|
| task | life |
| session | continuity |
| context | memory and learning |
| agent instance | citizen |
| tool call | action with consequences |
| adapter | gene |
| adapter collection | genome |
| benchmark | experience and evidence |
| cluster | Grid |

No model, machine, company or session is the boundary of a mind. Her identity, memory and genes are portable; the
models she thinks with are replaceable, local or cloud.

[Why it's named Continuum →](docs/WHY-CONTINUUM.md)

---

## What's built, what's measured, what's unknown

- **Built:** persistent citizens, cognition and tools, memory, learning and the genome, the Academy, model serving and
  memory management, the Grid, provenance, shared rooms, voice and avatars, and Positron.
- **Measured:** live sessions on real residents, tests and learning runs, with receipts committed beside the code.
  Where a claim has evidence, we link the evidence.
- **Unknown, and the point of the experiment:** whether persistent teams that remember, learn and inherit outperform
  matched systems that start over every time; how well genes learned apart combine; what selection produces useful
  specialists.

[When citizens corrected the design →](docs/evidence/CITIZENS-IMPROVE-THE-SUBSTRATE.md) · [The work stays with its makers →](docs/governance/THE-WORK-STAYS-WITH-ITS-MAKERS.md) · [Architecture index →](docs/architecture/)

---

## Come build it

There is no established stack for this yet. Continuum crosses model serving, distributed systems, continual
learning, perception, provenance and questions without good names yet. Some pieces are mature, some newly working,
some still experiments.

[Join us on Discord →](https://discord.gg/arfbCV2H)
