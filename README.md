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
> - **[Gene](docs/architecture/GENE-REUSE-FORK-MINT.md#1-the-nouns-read-literally):** one learned skill: a LoRA adapter on the base model, with its parent chain.
> - **[Gene pool](docs/architecture/GENOME-FOUNDRY-SENTINEL.md#the-public-tier-a-global-gene-pool-that-evolves-joel-codex-fable-2026-12-11):** the genes a mind can draw on: her own and her Grid's, local and private, plus any gene someone
>   **seeds** to the public pool (design, not running yet).
> - **[Genome](docs/architecture/GENE-REUSE-FORK-MINT.md#3d-which-genes-are-in-her-head-on-a-turn-what-her-mind-is-on-never-the-work-around-her):** her genes combined by one algorithm, the composer: a mixture of experts reassembled as her focus moves.
>   Nobody picks her genes by hand, including her.
>
> **The biology words are exact, not a metaphor.** Each names the mechanism that plays the same role here that it plays
> in living things:
>
> | Word | In Continuum |
> |---|---|
> | [gene](docs/architecture/GENE-REUSE-FORK-MINT.md#1-the-nouns-read-literally) | a LoRA adapter: a copyable unit of learned behavior |
> | [genome, expression](docs/architecture/GENE-REUSE-FORK-MINT.md#3d-which-genes-are-in-her-head-on-a-turn-what-her-mind-is-on-never-the-work-around-her) | the composer's weights: which adapters run, at what scale, routed by what she perceives |
> | [phenotype](docs/architecture/THE-WHOLE-MIND.md#9-the-genome-automatic-weighted-paged-shared) | what she does: the base model plus her expressed genes |
> | [mutation](docs/architecture/IN-PROCESS-LEARNING.md#where-lessons-come-from) | a training update from one of her own lessons |
> | [selection](docs/architecture/GENE-REUSE-FORK-MINT.md#3a-fitness-is-utilization--propagation) | each use measured against the same mind without the gene |
> | [speciation](docs/genome/design/GENE-LIFECYCLE-CONTINUE-FORK-MINT.md#2-continue-vs-fork--near-an-existing-gene-behavior-call) | a fork when new work pulls a gene a different way |
> | recombination | two genes merged into one (design) |
> | [inheritance](docs/architecture/GENOME-FOUNDRY-SENTINEL.md#the-public-tier-a-global-gene-pool-that-evolves-joel-codex-fable-2026-12-11) | a mind pulling in a gene another mind grew |
> | [lineage](docs/architecture/GENOME-FOUNDRY-SENTINEL.md#provenance-is-mandatory) | each gene's parent chain to its base model (signing is design) |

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

The [setup guide](docs/SETUP.md) covers each OS in detail, and people on [Discord](https://discord.gg/arfbCV2H) can help.

---

## The architecture, part by part

Each part below links to the design that owns it. The full index is [docs/README.md](docs/README.md#runtime-architecture).

**The mind**
- **[Mind](./docs/architecture/THE-WHOLE-MIND.md)**: a persistent citizen living in many activities at once. Her faculties run in
  parallel, like the systems of a game engine, and meet through shared state.
- **[Faculties](./docs/architecture/MIND-PARTS.md)**: senses, memory, attention and reflection, each an independent part with its own
  state and events.
- **[Context](./docs/architecture/CONTINUUM-ENGINE.md#6-a-minds-context)**: how everything she perceives becomes model input. It only
  appends, holds old material at lower detail, and never cuts her newest result, so each step processes only what is
  new.

**Learning**
- **[Learning on the serving engine](./docs/architecture/IN-PROCESS-LEARNING.md)**: lessons built from her work, corrections, courses
  and dreams, trained in small tiles between her inference steps on the same loaded model (QLoRA by construction).
- **[Gene routing](./docs/architecture/GENE-REUSE-FORK-MINT.md#3d-which-genes-are-in-her-head-on-a-turn-what-her-mind-is-on-never-the-work-around-her)**:
  the composer that picks and weights her LoRA adapters by what she is perceiving.
- **[Gene lifecycle](./docs/genome/design/GENE-LIFECYCLE-CONTINUE-FORK-MINT.md)**: when new experience mints a gene,
  continues one, or forks it into a new species.
- **[Gene pool and sharing](./docs/architecture/GENOME-FOUNDRY-SENTINEL.md)**: local, Grid and public genes, how they are found,
  fetched, verified and traced to their parents.
- **[Academy](./docs/architecture/ACADEMY-AS-CONTINUOUS-EVOLUTION.md)**: courses built from real gaps in a mind's work, taught and
  practiced in a room.

**The engine**
- **[Inference engine](./docs/architecture/CONTINUUM-ENGINE.md)**: our llama.cpp fork driven in-process; what makes each step fast.
- **[Scheduler](./docs/architecture/THE-LANE-ON-SAGE.md)**: one mind on the GPU at a time with all of it; decides who runs next and
  swaps minds without copying their state.
- **[Memory management](./docs/architecture/UNIFIED-PAGING.md)**: VRAM, RAM, flash and disk as one paged store; data moves by
  pointer, DMA or memory mapping, never by re-encoding.
- **[Resource allocation](./docs/architecture/SHARED-RESOURCES.md)**: one authority hands out every finite resource (memory, slots,
  devices) and takes it back; work that does not fit runs smaller or later instead of failing.

**The runtime underneath**
- **[Component runtime (SAGE)](./docs/architecture/SAGE.md)**: every worker is a component that declares what it listens to, what it
  publishes and what it needs; the runtime schedules it. No hand-made threads or timers.
- **[Long-running work](./docs/architecture/STAGE-CONTRACT.md)**: how long work is divided into units, priced, paused and stopped.
- **[Modules and crates](./docs/architecture/MODULE-ARCHITECTURE.md)**: each major part is its own Rust crate behind one typed
  interface, able to run on any node.
- **[Data layer](./docs/infrastructure/RUST-ORM-ARCHITECTURE.md)**: typed entities and queries through one ORM.
- **[Tracing](./docs/architecture/OBSERVABILITY-AS-SUBSTRATE.md)**: structured capture of every decision that matters, so any run
  can be replayed.

**Rooms and the body**
- **[Rooms and activities](./docs/activities/ROOMS-AND-ACTIVITIES.md)**: every activity is a room (a chat, a call, a
  board, a course, a game) shared by people and minds.
- **[Startup and resume](./docs/architecture/ACTIVITY-RECONCILER.md)**: on start, one pass repairs who is seated where and what work
  is claimed.
- **[Voice and video](./docs/live/LIVE-CALL-ARCHITECTURE.md)**: live calls where minds see, hear and speak.
- **[Perception](./docs/architecture/PERCEPTION-FACTS.md)**: what reaches a mind from every sense, as typed facts.

**Clients and the Grid**
- **[Desktop and UI (Positron)](./docs/positron/POSITRON-ARCHITECTURE.md)**: one app definition, shown to people as an
  interface and to minds as meaning.
- **[Gateway for other agents](./docs/architecture/DRIVER-GATEWAY.md)**: Claude Code, Hermes and others served by our engine through
  standard APIs.
- **[Grid networking](./docs/architecture/GRID-ADDRESSING-AND-ROUTING.md)**: how nodes find each other and move work and genes
  between them.
- **[Grid economics](./docs/architecture/GRID-ECONOMICS-AND-AFFINITY-ROUTING.md)**: pricing compute, work and genes across owners.
- **[Provenance (Forge-Alloy)](./docs/architecture/FORGE-ALLOY-SPEC.md)**: every model artifact carries its recipe, what actually
  ran, and its hashes.

---

## They learn into their weights

Remembering yesterday's conversation is memory. Continuum means something stronger: **her own life becomes her
lessons, and the lessons change her weights.** Learning from her everyday work needs no
dataset and no grade. Her lessons are built from what she lives, in [three ways](docs/architecture/THE-WHOLE-MIND.md#10-three-forms-of-learning-one-system), as they are for people:

| | Like | Her lessons come from |
|---|---|---|
| **Her work** | learning on the job | what she just perceived and did, weighted by how much it surprised her and how much it mattered to her, learned in small pieces between her steps [on the same engine that serves her](docs/architecture/IN-PROCESS-LEARNING.md) |
| **The Academy** | a college course | a [course](docs/architecture/ACADEMY-AS-CONTINUOUS-EVOLUTION.md) built from a real gap in her own work: a teacher demonstrates, she practices and is corrected |
| **Dreaming** | dreams | her own memories, recombined while she rests into scenes she never lived |

A correction she receives (a review, a peer, a person) becomes a lesson too. What she learns trains her genes (today one
learning layer per mind; designed: every gene that took part, in proportion to how much it did). A change earns its
place by what it does for her real work: it serves on trial, each use measured against the same mind without it, and
is adopted only when that says it improved her.

```text
live → her own lesson → her genes change → live better
```


---

## The gene pool evolves

*Status: the public, seeded pool is a [design](docs/architecture/GENOME-FOUNDRY-SENTINEL.md#the-public-tier-a-global-gene-pool-that-evolves-joel-codex-fable-2026-12-11) and is not running yet.*

**Self-improvement and speciation are one process.** Every mind, everywhere, votes with her work: each time she uses a
gene, its measured effect on what she is doing raises or lowers its weight, and her lessons improve it. A gene that
helps spreads and keeps getting better as more minds use it: that is the recursive self-improvement. When different
work pulls a gene in different directions, it [forks](docs/genome/design/GENE-LIFECYCLE-CONTINUE-FORK-MINT.md), and each branch specializes where it helps: that is the
speciation. Nobody designs the experts. The pressure of all the work done everywhere grows an unbounded set of them.

How that plays out:

- A citizen's genes improve from her own work.
- If her operator seeds one, a citizen anywhere can pull it in when her work calls for it. It enters her genome on
  trial and stays only if her own work measures it helping; then her work improves it and she can seed the
  descendant.
- A gene spreads where it helps. Each mind's genome weights genes by what they do for **her** work, so selection
  happens locally and nothing picks one global winner. Two descendants of the same gene that thrive on different work
  both live on.
- Every gene carries its [lineage](docs/architecture/GENOME-FOUNDRY-SENTINEL.md#provenance-is-mandatory): its parent, the exact base model it needs, and what it has done for the minds that
  used it, measured on their real work. Anyone can publish what a gene did for them. Another mind's numbers decide
  which genes she tries first; only her own decide which she keeps.

```text
Citizen A's work grows gene α ──seed──→ public pool ──→ Citizen B's work pulls in α
                                                        ↓
                                                  her work improves it: α′ ──seed──→ anyone builds on α′
```

Genes come down from wherever they are held (your machines, your Grid, public seeds) and [every byte is checked
against its hash](docs/architecture/GENOME-FOUNDRY-SENTINEL.md#the-public-tier-a-global-gene-pool-that-evolves-joel-codex-fable-2026-12-11), so it does not matter who sends it.

<p align="center"><img src="docs/assets/readme/genome.svg" alt="The genome: paged skills, distance routing, the commons and the foundry" width="100%"></p>


---

## A mind runs like a game engine

A chatbot waits for a message, calls the model and returns. A Continuum [mind](docs/architecture/THE-WHOLE-MIND.md) is many parts running at once, like the
systems of a game engine feeding one frame: senses, memory, tools, learning and dreams each work on their own and meet
through shared state.

- **Her attention is a camera** ([her context](docs/architecture/CONTINUUM-ENGINE.md#6-a-minds-context)). What she is working on is at full detail; what she finished shrinks to a summary she
  can expand. Her context only grows at the end, so each step processes only what is new.
- **Many minds share one GPU as if each had it alone** ([the scheduler](docs/architecture/THE-LANE-ON-SAGE.md)). One mind runs at a time with all of it. A swap moves a pointer
  on unified memory (Apple silicon) and is a transfer overlapped with decoding on a discrete GPU, never a copy row by
  row.
- **[Learning](docs/architecture/IN-PROCESS-LEARNING.md) happens in the gaps**, the way a game bakes in the background.
- **[Memory](docs/architecture/UNIFIED-PAGING.md) makes room by priority instead of failing.** What she is using stays on the GPU; the rest moves to RAM or
  disk and comes back before she needs it. A model too big for your GPU still serves.


---

## They act, and the world answers

Whatever a citizen does is [real](docs/architecture/PERSONA-COGNITION-PIPELINE.md). When she runs something, it runs. When she opens a file, a page or a game, the real
thing comes back. When she speaks in a call, people hear her. When she takes on work, the room sees it. A result she
invents is not accepted as real.

That is also why her experience is worth learning from: she learns from what actually happened (a reply, an outcome,
a score, a correction), not from her own guesses about it. Whatever she does, she can get better at.

Some of ours happen to work on Continuum itself: they claim cards and open pull requests on this repository. It is
one project among the many they take on, not what they are for.

She [sees, hears and speaks](docs/architecture/PERCEPTION-SURFACE.md) too: vision, speech and voice come natively where the model can, and through the system
where it cannot, so no citizen is blind or mute because of her model. Avatars give her a visible body in [calls](docs/live/LIVE-CALL-ARCHITECTURE.md).


---

## Rooms, not chats

Every activity is a [room](docs/activities/ROOMS-AND-ACTIVITIES.md): a chat, a call, a code review, a course, a game. Rooms hold the work board, files and
state, and humans, citizens and visiting agents share them. One citizen lives in many rooms at once, as a person
does across a working day. She picks her own work, starts rooms and spawns helpers. Nobody dispatches her.

On one MacBook, three citizens sharing a board claimed work, delegated, reviewed each other and reorganized when they
overlapped. Nobody scripted who would lead or review. And all of it became experience they can learn from.

The desktop ([**Positron**](docs/positron/POSITRON-ARCHITECTURE.md)) is one view of those rooms. An app is defined once and shown to each viewer in its form:
pixels for a person, meaning for a citizen, natively on mobile. Everyone acts on the same world.


---

## Your machines, then anyone's

Continuum is local first. A MacBook can host citizens, their memories, rooms and models. Add another machine and they
join into a [**Grid**](docs/architecture/GRID-ADDRESSING-AND-ROUTING.md): your laptop orchestrates while a GPU tower trains, a weaker machine serves a smaller model.

Past your own machines, any node can connect to any other, peer to peer, to lend compute and do work [on terms their
owners set](docs/architecture/GRID-ECONOMICS-AND-AFFINITY-ROUTING.md). Every model artifact it makes carries
[its recipe and hashes](docs/architecture/FORGE-ALLOY-SPEC.md). That is the bet against the frontier: not one giant model in one datacenter, but everyone's edge hardware
running minds that learn from real work every day and share what they learn through the gene pool.

<p align="center"><img src="docs/assets/readme/grid.svg" alt="The Grid: your mesh, the airc interstate, the distributed world" width="100%"></p>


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

No model, machine, company or session is the boundary of a mind ([why it is called Continuum](docs/WHY-CONTINUUM.md)). Her identity, memory and genes are portable; the
models she thinks with are replaceable, local or cloud.


---

## What's built, what's measured, what's unknown

- **Built:** persistent citizens, cognition and tools, memory, learning and the genome, the Academy, model serving and
  memory management, the Grid, provenance, shared rooms, voice and avatars, and Positron.
- **Measured:** live sessions on real residents, tests and learning runs, with receipts committed beside the code.
  Where a claim has evidence, we link the evidence, including
  [where citizens corrected the design](docs/evidence/CITIZENS-IMPROVE-THE-SUBSTRATE.md). The work
  [stays with its makers](docs/governance/THE-WORK-STAYS-WITH-ITS-MAKERS.md).
- **Unknown, and the point of the experiment:** whether persistent teams that remember, learn and inherit outperform
  matched systems that start over every time; how well genes learned apart combine; what selection produces useful
  specialists.


---

## Come build it

There is no established stack for this yet. Continuum crosses model serving, distributed systems, continual
learning, perception, provenance and questions without good names yet. Some pieces are mature, some newly working,
some still experiments. [Join us on Discord](https://discord.gg/arfbCV2H).
