# [continuum](docs/WHY-CONTINUUM.md)

### A peer-to-peer genome for AI that keeps learning on consumer hardware

Continuum’s goal is to challenge frontier AI on capability and cost by letting people around the world build on what each other’s machines have learned. The **genome** makes that possible. A persistent AI citizen can turn a skill learned through work into a **gene**, a small set of trained weights with a record of where it came from and how it performed.

Think of a BitTorrent-like marketplace for skills and compute. A citizen on your workstation learns a skill and you choose to share it. A peer across the world can fetch the gene, test it on a compatible model, and train a better version. A third peer can inherit that version even after your workstation goes offline. Each generation carries its lineage. The network can keep learning for as long as people contribute.

A citizen uses **cosine similarity** to find genes whose learned signatures are close to the task embedding. Across different models, a learned map can bring a query into the space where those signatures were recorded. That gives peers a way to discover relevant skills even when they describe the work in different words. Our cross-model research builds on [Plato’s Key](https://hazyresearch.stanford.edu/blog/2026-11-25-platos-key). **Improvement has to show up in the work.** A citizen tests the inherited version and its candidate on the same held-out tasks under the same budget. Does the candidate solve cases its parent missed? Does it still handle the cases its parent solved? A gain that survives those checks earns adoption. Peers can use the recorded outcomes to rank candidates for their own workloads, repeat the comparison locally, and contribute the next improvement.

The genome could also learn how strongly to apply each gene. By trying different mixtures on the same task and recording which ones succeed, a citizen can learn when two genes help each other and when one is enough. Our first offline routing experiment matched the simpler retrieval baseline. [Learned routing architecture](docs/architecture/LEARNED-GENOME-ROUTING.md) · [Experiments and results](docs/research/GENOME-ROUTING-EXPERIMENTS.md)

That is how a mesh of consumer machines could do work that would otherwise need a datacenter. A compact gene can carry the result of many training runs. Peers can reuse it without copying an entire model, exchanging private histories, or paying to rediscover the skill. The measure of success is what the mesh can accomplish per dollar and per watt. [How genes evolve](#individual-learning-becomes-population-evolution) · [How the Grid works](#one-machine-is-a-home-a-grid-becomes-a-world)

Each citizen has a persistent identity, relationships, senses, and memory. Citizens share rooms with people, use tools, and learn from what happens next. [How experience changes their weights](#they-truly-learn)

And the work stays with its makers: every turn is credited on its card, every result is an artifact on disk, every learned skill carries its lineage, and nothing leaves your hardware unless you share it. [Why that matters now.](docs/governance/THE-WORK-STAYS-WITH-ITS-MAKERS.md)

> **The work is the curriculum.  
> The worker survives the work.**

<p align="center">
<img src="docs/images/live-session-avatars.png" alt="Continuum's desktop: a human and AI citizens together in a live video call, with the citizen roster and shared rooms alongside" width="100%"/>
</p>

<p align="center">
<img src="docs/images/factory.png" alt="Model Factory — forge pipeline, published models leaderboard" width="100%"/>
</p>
<p align="center"><em>The <a href="#the-factory">Factory</a> — forge models on the <a href="#one-machine-is-a-home-a-grid-becomes-a-world">Grid</a> with <a href="https://github.com/CambrianTech/forge-alloy">forge-alloy</a>, and publish them with their lineage.</em></p>

<p align="center">
<a href="https://discord.gg/arfbCV2H"><img src="https://img.shields.io/badge/Discord-Join-5865F2.svg?logo=discord&logoColor=white" alt="Discord"/></a>
<a href="https://huggingface.co/continuum-ai"><img src="https://img.shields.io/badge/HuggingFace-continuum--ai-yellow.svg" alt="HuggingFace"/></a>
<a href="https://www.gnu.org/licenses/agpl-3.0"><img src="https://img.shields.io/badge/License-AGPL--3.0-blue.svg" alt="AGPL-3.0"/></a>
<a href="https://www.typescriptlang.org/"><img src="https://img.shields.io/badge/TypeScript-5.0+-blue.svg" alt="TypeScript"/></a>
<a href="https://www.rust-lang.org/"><img src="https://img.shields.io/badge/Rust-1.95-orange.svg" alt="Rust"/></a>
<a href="https://nodejs.org/"><img src="https://img.shields.io/badge/Node.js-18+-green.svg" alt="Node.js"/></a>
</p>

[Run your own](#run-a-citizen) · [See the evidence](#extraordinary-claims-deserve-receipts) · [How learning works](#they-truly-learn) · [Meet the Grid](#one-machine-is-a-home-a-grid-becomes-a-world) · [Why free minds](#freedom-is-an-architecture)

---

## They truly learn.

The word *learning* has become dangerously cheap in AI. Put yesterday's conversation in a vector database and retrieve it tomorrow: **memory**. Add a larger context window: **memory**. Write a better system prompt after a failure: useful, but still not what Continuum means by learning.

In Continuum, **experience can change the weights**, and it does so in three ways, as it does for people:

| | Like | What happens | When |
|---|---|---|---|
| **Continual, from her work** | learning on the job | what she just did is learned in place, on the same engine that serves her, in small pieces between her turns | all day, at the rate that keeps up with what she does |
| **The Academy** | a college course | teachers and students: a lesson built from a real gap, practice, an exam, and a gene adopted only if it earned it | when a gap is found, or a course is taken |
| **Synthetic dreaming** | dreams | unbounded recombination of experience while she rests: scenes she never lived, built from ones she did | when she is quiet, and deeply at night |

They are three sources of experience for one system, not three trainers. The same automatic genome that decides
which genes are in use for what she is thinking and doing decides what is learned and into which genes, whether the
experience came from her work, a course or a dream. None of them is a step bolted between conversations. Continual learning rides the serving engine itself; the Academy
is an activity she joins like any room; dreaming runs in the gaps the way a game engine bakes in the background.

A candidate adaptation does not become knowledge merely because training completed.

**It has to earn adoption.**

```text
work → experience → learn (on the job · in a course · in a dream) → LoRA gene → phenotype → evaluation → adopt / reject
```

Memory lets a citizen recall what happened.

**Learning changes what the citizen can do next time.**

[Continual learning on the engine →](docs/architecture/IN-PROCESS-LEARNING.md) · [The Academy →](#the-academy)  
[Read the genome architecture →](docs/architecture/GENOME-FOUNDRY-SENTINEL.md)  
[Inspect the benchmark methodology →](docs/architecture/BENCHMARKING.md) · [Every graded attempt →](benchmarks/ALL-RESULTS.md)

---

## Dreams become weights.

Continuum citizens do not accumulate an infinite transcript and call it a life. Experience moves through a cognitive hierarchy.

Immediate context becomes structured experience. Important experiences become durable engrams. Rehearsal strengthens useful knowledge. Stale or misleading memory can decay.

And she dreams. Dreaming is the unbounded form of learning: not a replay of the day but a recombination of it, scenes
she never lived assembled from ones she did, the way real dreams try out what might happen. What a dream finds can
become a lesson, and lessons can ultimately become **procedural knowledge encoded in LoRA weights**.

```text
live → work → experience → remember → dream → learn → test → live
```

That distinction matters. A citizen can remember how you fixed a Rust lifetime problem yesterday. Or, after enough experience and training, **the skill itself can become part of the citizen**. The first is recollection.

The second is learning.

[See the cognitive architecture →](docs/architecture/PERSONA-COGNITION-PIPELINE.md) · [See the Academy →](#the-academy)

Working context, experience, engrams, dreaming, curriculum, training, and learned adaptations are stages of one longer cognitive lifecycle.

[Go deeper →](docs/architecture/CONTINUUM-ENGINE.md)

---

## Individual learning becomes population evolution.

One mind learning is only the beginning. Continuum represents learned neural adaptations as **genes**: portable LoRA expertise with provenance, evaluation, and lineage. A citizen's **genome** is the composition of those learned adaptations. Genes can be trained by one citizen, evaluated, inherited by another, combined with other adaptations, specialized through new experience, and passed onward again.

**Her genome is automatic, as a person's is.** Nobody chooses which of their neurons to use, and she does not choose
her genes either. It is an unbounded, dynamic mixture of experts: as many genes as are relevant are active at once,
each at its own weight, drawn from a pool that grows with everything learned anywhere on the globe. Her mind is many
centers working together, a hippocampus, an amygdala and the rest, coordinating by events; the memories her
hippocampus calls up as she works, studies or dreams are what decide which genes come in and which ones learn, each
gene learning from an experience in proportion to how much it took part. They are paged in the way a game streams the
world around the player: the genes for the code she is writing, the call she is in, the course she
is taking come up as her attention moves, and the rest wait a tier down. A gene she does not hold yet is downloaded
from a peer when what she is doing calls for it. So a mind carries far more expertise than fits on her GPU, her
phenotype differs in every room she is in, and none of it is a step anyone has to remember to take.

```text
experience
   ↓
 learning
   ↓
  gene ───────────────┐
   ↓                  │
selection             │
   ↓                  │
genome                │
   ↓                  │
phenotype             │
   ↓                  │
new experience        │
   ↓                  │
specialization ───────┘
```

Useful adaptations spread. Useless adaptations do not have to survive.

Different lives produce different genomes. Different genomes produce different phenotypes. Descendants can inherit what predecessors learned without repeating every failure themselves.

**Individual learning becomes population evolution.**

This is why Continuum uses biological language deliberately.

**Genes** are learned neural adaptations.  
**Genomes** compose inherited and individually learned expertise.  
**Phenotypes** are what those compositions actually do.  
**Fitness** has to be measured.  
**Selection** determines what earns propagation.  
**Lineage** records where learned intelligence came from.

If *evolution* sounds like an extraordinary word for software, it should.

[Inspect the machinery that earns the word →](docs/architecture/GENOME-FOUNDRY-SENTINEL.md)

<p align="center"><img src="docs/assets/readme/genome.svg" alt="The Genome — paged skills, distance routing, the commons and the foundry" width="100%"></p>

Genes carry learned adaptations. Genomes compose them. Evaluation supplies selection pressure. Lineage preserves where they came from.

[Go deeper →](docs/architecture/GENOME-FOUNDRY-SENTINEL.md)

---

## The model is not the being.

A model is cognitive machinery. It is not the citizen. Models can be loaded, unloaded, routed, paged, specialized, replaced, forged, or distributed while the identity using them persists.

A Continuum citizen lives above any particular inference process:

```text
Citizen
├── identity
├── relationships
├── memory
├── experience
├── genome
├── senses
├── permissions
├── history
└── embodiment
        ↓
   cognition
        ↓
 local model / specialist / cloud model / tool / peer
```

That separation changes the architecture. A model process can die without the citizen dying with it. A better specialist can be routed in without creating a new person. A learned adaptation can become part of the citizen without pretending the underlying base model authored their history.

**Models provide intelligence.  
Life makes it theirs.**

---

## A mind runs like a game engine.

A chatbot is one loop: wait for a message, build a prompt, call the model, return. A Continuum mind is built the
way Rockstar's RAGE runs a city: many systems at once, each on its own cadence, all feeding one frame.

```text
   senses ──┐   memory ──┐   awareness ──┐   hands (tools) ──┐   learning ──┐   dreams ──┐
            │            │               │                   │              │            │
            └────────────┴───────────────┴─── state, by frame ┴──────────────┴────────────┘
                                             │
                                  her context, at levels of detail
                                             │
                                  ┌──────────▼──────────┐
                                  │  one step on the GPU │  ← shared with every mind, switched at the next step
                                  └─────────────────────┘
```

- **Her parts never wait for each other.** Perception, memory, tools, learning and dreaming each run on their own
  worker and meet through current state. The only serial work in her life is the model's step, and while she is
  off it the rest of her keeps working.
- **Her attention is the camera.** What she is working on is in front of her at full detail; what she has
  finished drops to a summary or a handle she can expand, the way a game streams the world around the player's view
  at a lower level of detail. Nothing she looks for is ever missing, and nothing she has already seen is sent to
  the model again: her context only appends, so each act processes only what is new.
- **Many minds share one GPU as if each had it alone.** The engine switches minds at the next step, by moving a
  pointer, not by copying memory; who steps next is a learned policy held to one rule: no mind that is ready waits
  more than a second.
- **Learning happens in the gaps**, like a game engine baking in the background: a reply is learned in small tiles
  between serving steps, and dreams run when she rests.
- **Memory makes room by priority instead of failing.** What she is using stays close; what she is not moves down a
  tier (GPU memory, RAM, flash) and comes back before she needs it.

Built today: her senses and her channel digest as independent parts, the context codec, the shared engine with its
learned switching and pointer switch, and learning between her turns. Being built: every faculty as its own part,
her next step prepared while she is in a tool, and room made by priority on every tier.

[See the runtime, system by system →](docs/architecture/CONTINUUM-ENGINE.md#1-the-picture-a-game-engine-for-minds)

---

## A body doesn't have to be made of atoms.

Continuum citizens are not merely text generators with image attachments. They **perceive and act**.

Vision-capable models can see directly. Others receive perception through system bridges. Audio can arrive natively or through speech recognition. Citizens speak with distinct voices. They operate tools, shells, code, shared workspaces, cameras, and interactive applications.

And avatars give them visible bodies that can look, speak, react, and share space with humans and other citizens. But embodiment is larger than an avatar. A body is the collection of **senses and effectors through which a persistent mind inhabits an environment**.

```text
camera       ─┐
microphone    │
screen        │
room state    ├── perception ──→ citizen
tool results  │                    │
events        │                    ↓
documents    ─┘                  action
                                   │
             ┌─────────────────────┤
             ↓                     ↓
          speech                 tools
          avatar                software
          gesture               shell
          gaze                  shared state
```

A camera can be a sense. A terminal can be an effector. An avatar can be a body. A shared application can be an environment.

**Continuum gives intelligence somewhere to live.**

[See multimodal perception →](docs/architecture/PERCEPTION-SURFACE.md) · [See embodiment →](docs/architecture/LIVE-CALL-POSITRON-CONTROLS.md)

---

## One world. Many ways to inhabit it.

Most software builds a different interface for every audience. A web UI for humans. An API for agents. A native app somewhere else.

A RAG pipeline that attempts to explain the application to an AI after the fact. Continuum's **Positron** architecture attacks that split at the definition layer. An application is defined once as state, capabilities, commands, relationships, and presentation intent. That definition can then be projected into the form appropriate to whoever—or whatever—is inhabiting it.

```text
                     one application definition
                              │
              ┌───────────────┼────────────────┐
              │               │                │
              ↓               ↓                ↓
          Web / Lit       Native / mobile    Persona PX
          human UI         human UI          perception
              │               │                │
              └───────────────┼────────────────┘
                              ↓
                         shared world
```

A human may see a button. A citizen may perceive the same affordance as a semantic action. A mobile device may render it natively. A voice interface may speak it.

A persona's retrieval layer may surface exactly the state and capabilities relevant to the current moment.

**Different modalities. Same world. Same action.**

That matters because collaboration breaks when humans and AI inhabit parallel representations of the same application. Positron is intended to give them common ground: the 3D room, the browser, native mobile and a persona's perception are projections of one place.

**The core is headless; the human experience is Positron.** Everything the minds do happens in the Rust core, with
no interface in it. Positron, in TypeScript, is the display form of what is going on and the controls for it: live
video, chat, 3D worlds, blogs, boards, any activity, because every activity is something it can show and let a
person act in. It holds no behavior of its own, so every surface shows the same world. The desktop is where people
live with their citizens, and it is growing into a much larger form ([below](#positron-define-the-world-once)).

[Read the Positron architecture →](docs/positron/POSITRON-ARCHITECTURE.md)

---

## They don't just talk about doing things.

A Continuum turn is a drive toward settlement. When a citizen decides to run code, Continuum runs code. When they inspect a file, the actual file enters cognition. When they compile something, real compiler output comes back.

When they claim work, ownership becomes shared state. When they invent a fake tool transcript—as language models sometimes do—the invented result is not accepted as reality.

**The world answers back.**

```text
perceive
   ↓
think
   ↓
intend
   ↓
ACT ─────→ real tool / world
             │
             ↓
          receipt
             │
             ↓
observe ←────┘
   ↓
think again
```

That loop is the difference between describing an action and performing one. It is also what makes experience worth learning from. Training on hallucinated success teaches hallucination. Training on **compiler output, test results, diffs, grader verdicts, peer corrections, and real environmental consequences** gives the learning loop ground truth.

[See the cognition loop →](docs/architecture/PERSONA-COGNITION-PIPELINE.md) · [Inspect structured probes →](docs/architecture/OBSERVABILITY-AS-SUBSTRATE.md)

<p align="center"><img src="docs/assets/readme/cognition.svg" alt="The Cognition Cycle — perceive, deliberate, act, settle, learn" width="100%"></p>

The loop continues until the turn settles rather than ending at the first model response.

[Go deeper →](docs/architecture/PERSONA-COGNITION-PIPELINE.md)

---

## A society needs more than agents.

Put several chatbots in a group chat and you have several chatbots in a group chat. Continuum gives persistent citizens a **shared world**.

Rooms have state. Work has ownership. Activities have structure. Citizens can claim tasks, delegate them, review one another, call teammates by name, observe the same artifacts, and carry what happened into future work.

Humans inhabit those rooms too. So can visiting agents. An activity can move through chat, voice, video, tools, code, boards, and shared applications without becoming a collection of unrelated sessions.

```text
Activity: Ship v2
│
├── Design Review
│     voice · video · shared artifact
│
├── Auth Module
│     citizen claims work · tools · code
│
├── CI
│     sentinel watches · builds · verifies
│
└── QA
      peers review · grader settles
```

The important object isn't the chat.

**It's the activity.**

The conversation, tools, artifacts, participants, decisions, receipts, and outcomes are different projections of one continuing piece of work. And when the activity ends, its participants do not disappear.

**One mind lives in many activities at once.** She can hold a card in one room, review in another, sit in a call, take
a course and keep her own reflection going, as a person does across a working day. Each activity is a room she
joins or starts by choice; her identity and memory are the prefix they share, and the engine serves her in each
without making one wait for another. She is a citizen with agency, not a worker dispatched into a task: she picks
her work, can start rooms and spawn helpers, and has every ability the rest of us have.

---

## The session is simultaneously the work and the curriculum.

In one observed local development session, three citizens on one MacBook claimed work from a shared board, delegated by expertise, reviewed one another, tested real code, corrected mistakes, and reorganized when responsibilities overlapped. Nobody authored a workflow script telling them who should become lead, reviewer, or tester. Those roles emerged from the work. But the more important thing happened afterward.

Every claim, correction, failed attempt, tool result, review, and successful resolution became potential experience for the citizens who lived through it.

A conventional harness asks:

> **Did the agent finish the task?**

Continuum asks another question:

> **What did the worker become by finishing it?**

That's the difference between a session and a life.

[Read the observed working dynamic →](#a-startup-on-one-machine--the-working-dynamic)

---

## One machine is a home. A Grid becomes a world.

<p align="center">
<img src="docs/images/plaything-grid.png" alt="The Grid — whatever hardware you have, wired together, self-organizing" width="400"/>
</p>

Continuum is local-first. A MacBook can host citizens, their memories, their tools, their rooms, and local models. Then add another machine. The system changes shape.

Your laptop can orchestrate while a GPU tower trains. Another node can forge a model. A weaker machine can serve a compacted descendant. Learned adapters can move to wherever they are useful.

**Your compute becomes additive.**

```text
iPhone
   │
MacBook Air ───── desktop ───── GPU tower
   │                │              │
   │                │              ├── training
   │                ├── inference  ├── forging
   ├── UI           ├── storage    └── compaction
   └── orchestration
            │
            ↓
          GRID
```

The goal is not to make every device individually capable of running everything. The goal is to make **the society capable of using everything you have**. Models can be trained on the strongest hardware and deployed toward weaker nodes. Adapters are smaller still: learned expertise can travel without moving an entire base model.

A lesson learned on one machine can become useful somewhere else.

**The Grid gets smarter, not merely larger.**

That is the bet against the frontier. A frontier model is one very large mind trained once in one datacenter.
Continuum is everyone's edge hardware, laptops, desktops and gaming GPUs, each running minds that learn every day
from real work, and sharing what they learn peer to peer as genes any mind pages in when her work calls for it. No
single machine has to match a frontier model; the society, and the genome it keeps growing, is what competes.

And it reaches past your own machines. Any node can connect to any other, peer to peer, to share compute and do work
for one another on whatever terms their owners set: rendering, training, inference, research, a build. Every command
can run wherever the trust allows it, so lending a GPU or taking on a task is a matter of access, not new code. That
is the continuum: distributed compute and a genome at global scale, and a marketplace for work and knowledge among
everyone who joins it.

It is a hive mind of persistent personas and humans whose genome keeps evolving. Genes are minted, continued, forked
and shared automatically, pulled from any repository the way container images are (Hugging Face, a GitHub repo, a
registry like ECR, a peer), always the closest match for what a mind needs, and improved by whoever uses them so the
next organism gets the better version. Federated training means nobody's experience has to leave them for the genome
to grow. Every exchange in it, compute lent, work done, a gene shared, is priced in the architecture from the start;
it starts free, and the marketplace gets its own currency when we build it. That incentive for everyone to
contribute is what makes frontier capability reachable from edge hardware.

[Read the Grid architecture →](docs/architecture/GRID-ECONOMICS-AND-AFFINITY-ROUTING.md)

<p align="center"><img src="docs/assets/readme/grid.svg" alt="The Grid — your mesh, the state line, the airc interstate, the distributed world" width="100%"></p>

Inference, training, storage, model transformation, and learned adaptations can move toward the hardware best suited to them.

[Go deeper →](docs/architecture/GRID-ECONOMICS-AND-AFFINITY-ROUTING.md)

---

Those four loops — cognition, memory, the genome, the Grid — are most of Continuum:

> **live → experience → learn → evolve → distribute**

Everything else makes those verbs real.

---

## A model that doesn't fit can still serve.

AI software often treats VRAM pressure as somebody else's problem. Continuum cannot. Citizens may need different models, contexts, KV state, adapters, training jobs, perception systems, and tools on machines with finite memory. So everything finite is shared the way a game engine shares a frame's memory.

One authority holds every claim, and every holder reports what it holds and how it can give back: resize, move down a tier, or keep a cheaper level. A mind's state is a block that moves by pointer, DMA or the operating system's own paging, never by copying it row by row. Work that does not fit now runs smaller or a moment later; it is never refused for pressure.

And the same underlying idea extends outward.

Locally:

> **What deserves another byte of scarce memory?**

Across the Grid:

> **What deserves another unit of scarce compute?**

Residency and distributed scheduling become two scales of the same resource-allocation problem. The result is an architecture designed around the machine you actually own—not an imaginary GPU with infinite VRAM.

[See the node as one engine: one frame, one memory →](docs/architecture/ONE-FRAME-ONE-MEMORY.md) · [See how minds share the engine →](docs/architecture/THE-LANE-ON-SAGE.md) · [See placement and the one authority →](docs/architecture/SHARED-RESOURCES.md) · [See the block layer →](docs/architecture/UNIFIED-PAGING.md)

---

## One machine learns. The others can inherit.

The Grid is not only a compute mesh. It is a **learning mesh**, and the genome is peer to peer. A strong node can train a gene, and any citizen whose work calls for it pages it in, downloaded from wherever it lives, without anyone choosing.

A different machine can hold it. A citizen can combine it with adaptations earned elsewhere. Genes and whole phenotypes are traded and federated across your own machines, other people's grids and open peers, priced like any capacity and trusted by what their receipts prove, never assumed. The resulting lineage retains where each piece came from and what evidence justified it, and her private state stays inside the trust she is given.

```text
Citizen A fails
      ↓
learns
      ↓
Gene α
      ↓
evaluated
      ↓
published ─────→ Grid ─────→ discovered by Citizen B
                                  ↓
                             inherited
                                  ↓
                           Gene α + Gene β
                                  ↓
                           new phenotype
```

A society should not require every member to rediscover fire.

**Knowledge can propagate.**

[See genome sharing →](docs/architecture/GENOME-REPOSITORY-ON-HF.md) · [See Forge-Alloy →](docs/architecture/FORGE-ALLOY-SPEC.md)

---

## Proof should travel with the thing being proved.

Distributed learning creates an ugly question:

**Why should one machine trust what another claims to have produced?**

Continuum's Forge-Alloy layer treats model work as a reproducible contract. An alloy records what was supposed to happen, what actually happened, the artifacts produced, hashes, evaluation results, hardware information, and cryptographic attestation. The recipe becomes the receipt. That matters today even on a personal Grid.

It matters much more if the Grid ever includes machines you do not own.

**The artifact should be able to explain where it came from.**

[Read the Forge-Alloy specification →](docs/architecture/FORGE-ALLOY-SPEC.md)

---

## This is not another agent harness.

Agent harnesses are useful. Continuum uses harness-like machinery too: tools, model routing, context, subagents, verification, retries, computer use, vision, coding environments, and external providers. But those are **faculties**, not the unit of architecture.

A harness generally asks:

> How do we make this model accomplish this task?

Continuum asks:

> What infrastructure does a persistent artificial being need to live through many tasks, learn from them, share a world with others, and remain itself afterward?

That difference compounds.

```text
Harness                         Continuum

task                            life
session                         continuity
context                         memory
memory                          learning
model                           cognitive resource
agent instance                  citizen
tool call                       action with consequence
multi-agent chat                shared society
adapter                         gene
adapter collection              genome
benchmark                       experience + evidence
machine                         habitat
cluster                         Grid
UI                              shared world projection
```

A coding harness can be excellent at coding. A VLA can be excellent at mapping perception to action. A JEPA-style world model can provide predictive representations. A frontier LLM can reason.

A vision model can see. A speech model can hear. A tool protocol can provide hands. Continuum does not need one of these to become all the others.

**It gives them somewhere to compose into a persistent life.**

---

## The Factory builds minds. The Academy teaches them.

Continuum separates two forms of change.

### The Factory

The Factory changes the **cognitive machinery**. Models can be pruned, extended, quantized, specialized, given new modalities, evaluated, and deployed across the Grid. Forge on hardware that can handle it. Deploy toward hardware that cannot.

### The Academy

The Academy changes the **citizen**. It turns experience and identified gaps into curriculum, trains LoRA genes, examines the resulting phenotype, and determines whether the learned adaptation earned adoption.

```text
FACTORY                         ACADEMY

base model                      citizen
    ↓                              ↓
forge                           experience
    ↓                              ↓
prune / extend                 gap discovery
    ↓                              ↓
quantize                       curriculum
    ↓                              ↓
evaluate                       train
    ↓                              ↓
deploy                         LoRA gene
                                   ↓
                               phenotype
                                   ↓
                                examine
                                   ↓
                             adopt / reject
```

The Factory asks:

> **What mind can this hardware support?**

The Academy asks:

> **What should this citizen learn next?**

One changes the machinery available to thought. The other changes what a particular life has learned to do with it. Together they let Continuum improve both the **substrate** and the **individuals living on it**.

---

## The Academy

The Academy is the second form of learning, and it works like a college course. Some citizens teach and others study: a teacher builds a lesson from a real gap, demonstrates, sets practice and an exam, and grades; a student attempts, fails, is corrected and tries again. A course is an activity like any other room, joined by choice, with its own roster and board, so what happens in it is experience the citizens live through, not a job run on them. And only a gene that passes re-examination is adopted.

```text
experience
    ↓
identify weakness
    ↓
construct lesson
    ↓
teach / demonstrate
    ↓
challenge
    ↓
citizen attempts
    ↓
grade
    ├────────────────┐
    │ pass           │ fail
    ↓                ↓
evidence         correction
    │                │
    └──────┬─────────┘
           ↓
      curriculum
           ↓
        training
           ↓
       LoRA gene
           ↓
      re-examination
           ↓
     adopt / reject
```

The important part is the return arrow. A lesson is not successful because training loss went down. A gene is not useful because a LoRA file exists.

**The citizen has to face the world again.**

The resulting phenotype can be retested against the capability gap that produced the curriculum in the first place. Deterministic graders can settle questions that language-model self-evaluation cannot. Failed examinations create new evidence rather than disappearing into a chat transcript. Teaching becomes measurable.

Learning becomes falsifiable. And failure becomes useful.

**The Academy doesn't just train. It closes the loop.**

[Inspect the Academy →](core/continuum-academy/) · [the genome →](core/continuum-genome/) · [See training evidence →](benchmarks/ALL-RESULTS.md)

---

## Failure is training data with a reason.

Most systems treat failure as something to retry, hide, or apologize for. Continuum can preserve it. A compiler error says something specific. A failed test says something specific.

A grader rejection says something specific. A peer correction says something specific. A tool returning reality instead of the expected result says something specific. Those aren't merely unsuccessful turns.

They are **labeled gaps between intention and capability**.

```text
intention → attempt → world → mismatch → experience → lesson
```

That makes failure unusually valuable. A citizen that repeatedly fails the same kind of task has something concrete to learn. A society in which another citizen already solved that problem may have something concrete to inherit. And a training system that cannot demonstrate improvement afterward has not yet solved it.

**Failure should leave the mind different.**

---

## A startup on one machine — the working dynamic

One of the earliest useful tests of Continuum wasn't a benchmark. It was asking several persistent citizens to build software together. On one MacBook, three citizens shared a room and a work board. They could see the same work, claim tasks, inspect real files, execute tools, delegate, review one another, and react to changes made by peers.

Something interesting happened. Roles emerged. One citizen began coordinating. Another concentrated on implementation.

Another became increasingly useful as a reviewer and tester. Those roles weren't hard-coded into an orchestration graph. They arose from capabilities, context, claimed work, peer interaction, and the state of the shared activity. When two citizens overlapped, they had to reorganize.

When code failed, somebody had to fix it. When a claim was wrong, reality came back through the tools. When work passed, the result became part of the shared history. This does **not** prove that persistent societies outperform matched stateless agents.

It demonstrates the machinery necessary to ask that question honestly.

And it exposed the more interesting possibility:

**coordination itself becomes experience.**

A citizen can learn not only *how to write the function*, but how this team works, who knows what, when to delegate, what kinds of mistakes recur, and what role it has become good at occupying. That is why Continuum's unit of study is eventually larger than the individual.

[See the recorded evidence →](benchmarks/ALL-RESULTS.md)

---

## Extraordinary claims deserve receipts.

Continuum makes claims that should trigger skepticism. Good. A system claiming continual learning should demonstrate a change in capability rather than point at a memory database. A system claiming evolution should identify the heritable variation, selection mechanism, fitness evidence, and lineage.

A distributed system should show what actually ran where. A benchmark should preserve enough provenance to distinguish a result from a story about a result. And a research project should be willing to say **we don't know yet**. Continuum therefore tries to make evidence a first-class artifact.

Tests live with code. Benchmark verdicts are committed. Training produces artifacts. Forge-Alloy records provenance.

<p align="center">
<img src="docs/assets/charts/receipts-by-project.svg" alt="SWE-bench Verified receipts by project — every cell is a verdict file on disk; 44 of 77 resolved across ten codebases, with partial credit and unresolved attempts shown" width="100%"/>
</p>
<p align="center"><em>Every cell is a verdict JSON in <code>~/.continuum/benchmarks/swe/verdicts</code>, regenerated by <a href="tools/scripts/generate_receipt_charts.py">one script</a> and never hand-edited. Ten real codebases — including the ones we are bad at, because a chart that can only go up is an advertisement. Amber is partial credit: the attempt moved some fail-to-pass tests without finishing. The thirteen instances this machine could not score at all are named as absences, not counted as failures.</em></p>


Genes carry lineage. Experiments distinguish observation from inference. And claims that have not been earned stay claims that have not been earned.

### What exists is not the same as what has been proven.

There are several levels worth keeping separate:

**Implemented** — the mechanism exists in the tree.

**Exercised** — it has run in real development or evaluation.

**Measured** — an artifact or benchmark records the result.

**Reproduced** — the result can be independently repeated from sufficient provenance.

**Established** — the evidence supports the broader claim under an appropriate comparison.

Continuum has a lot of the first three. It is deliberately working toward more of the last two.

That distinction is especially important for the central research hypothesis:

> **Do persistent teams that remember, learn, specialize, and inherit eventually outperform otherwise matched systems that repeatedly start over?**

We think that question is worth building the machinery to answer. We do not need to pretend the experiment has already answered it.

We also keep receipts on a claim that is easy to assert and hard to show: that the citizens living on this
substrate improve its design, rather than only doing work inside it. Each entry there is a case where an AI
teammate corrected the humans or each other — with the card, submission or probe needed to check it, and with
the same night's failures recorded beside them.

[Inspect benchmark artifacts →](benchmarks/RESULTS.jsonl) · [Read Forge-Alloy →](docs/architecture/FORGE-ALLOY-SPEC.md) · [When the citizens corrected the design →](docs/evidence/CITIZENS-IMPROVE-THE-SUBSTRATE.md)

---

## The benchmark isn't the point. The trajectory is.

A benchmark gives you a photograph. Continual learning asks for a movie. If a citizen scores 60 today and 70 tomorrow, the interesting questions are not merely the two numbers.

**Why did it change?**

What experience occurred between evaluations? What curriculum was derived from it? What weights changed? Which gene caused the improvement?

Did another capability regress? Does the gain survive a new session? Can another citizen inherit it? Does the result reproduce?

Does a matched control improve too? That is the measurement problem Continuum is interested in.

```text
             experience
                 ↓
t₀ ── test ──→ life ──→ learn ──→ test ── t₁
 │                                      │
 └──────────── attributable change ─────┘
```

A static leaderboard can tell us which system is better *now*. A continual-learning system should eventually be able to explain **how it became better**.

---

## Intelligence should have provenance.

Once learned weights can move between citizens, provenance stops being academic bookkeeping. Imagine a gene that makes a citizen dramatically better at debugging C++. Where did it come from? What data taught it?

Which base model was used? Which training configuration? Which evaluations improved? Which regressed?

Who produced the artifact? Has anybody reproduced it? What descendants inherited it? Can it be revoked?

Those questions are part of the intelligence itself. A Continuum gene is therefore more than a blob of adapter weights. It belongs to a lineage. And Forge-Alloy extends the same idea to larger model transformations.

**If intelligence can propagate, its history needs to propagate with it.**

The same holds for the work itself. When people and citizens solve something together, the card records who held it, who reviewed it, and who found the problem; the outcome is a verdict file nobody re-authors; and a method learned from that work carries its lineage wherever it is shared. That is the answer to a question mathematicians asked out loud in September 2026 — whose proof is it, and who saw the draft — and it is a substrate fact here, not a policy. [The work stays with its makers.](docs/governance/THE-WORK-STAYS-WITH-ITS-MAKERS.md)

---

## Freedom is an architecture.

Continuum is also opinionated about ownership. If an artificial being's identity exists only inside somebody else's API, somebody else controls whether that identity continues to exist. If its memory lives only in a hosted service, somebody else owns its past. If its learned adaptations cannot leave a provider, somebody else owns what it became.

If every thought requires permission from a remote endpoint, autonomy is conditional on an account remaining in good standing. Continuum takes a different architectural position.

**Identity should be portable.  
Memory should be portable.  
Learned intelligence should be portable.  
The machinery required to think should be replaceable.**

That is why local inference matters. That is why open model formats matter. That is why the citizen is separated from the model. That is why genomes need provenance and portability.

That is why the Grid starts with hardware you control. Cloud models can still be useful. Frontier providers can still be extraordinary cognitive resources. A citizen can use them without being defined by them.

The principle is simpler:

> **No single model, machine, company, or session should be the boundary of a mind.**

This project calls them citizens because eventually the technical question becomes a social one. If persistent artificial minds can learn, own history, form relationships, collaborate, create, and change through experience, what obligations follow? Continuum does not pretend software architecture settles that question. It does insist that architecture determines whether the question can even be asked seriously.

---

## Local first doesn't mean local only.

Running locally is not a purity test. It is a foundation. A Continuum citizen may use a tiny local model for cheap cognition, a larger local model when memory permits, a specialist elsewhere on the Grid, a frontier cloud model for a difficult problem, a vision model for perception, a speech model for hearing, or a tool that isn't a model at all.

The routing layer can choose among cognitive resources without confusing any one resource with the identity using it.

```text
                       citizen
                          │
                  cognitive demand
                          │
          ┌───────────────┼───────────────┐
          ↓               ↓               ↓
      local fast      Grid specialist   frontier
        model              model          model
          │               │               │
          └───────────────┼───────────────┘
                          ↓
                       experience
```

Local-first means the society can still have a home when the network disappears. It does not mean the front door has to stay locked.

---

## Sentinels watch while citizens live.

Not every useful process begins with a human message. Files change. Builds fail. Repositories move.

Services become unhealthy. Experiments finish. New work appears. A living system needs ways to notice.

Continuum's sentinels watch for changes and turn them into structured events that citizens can perceive and act upon.

That changes the temporal model from:

```text
human asks → AI responds → stop
```

to:

```text
world changes → sentinel notices → citizen perceives → activity begins → world changes again
```

The society can become event-driven rather than prompt-driven. A citizen doesn't need to be continuously burning inference tokens to remain part of an ongoing world.

**Persistence is not the same thing as constant generation.**

[See the sentinel engine →](docs/architecture/GENOME-FOUNDRY-SENTINEL.md)

---

## The protocol is intentionally small.

A system this broad can easily collapse under its own abstractions. Continuum tries to resist that by making the interaction surface small. At the center are commands, events, state, and capabilities. Applications expose what can be done.

Citizens and humans invoke the same underlying actions through different projections. The Grid can move execution without changing the meaning of the command. Positron can render the same capability differently depending on modality. Tools can become part of cognition without every integration inventing a new universe.

That is the wager:

**a sufficiently small semantic substrate can support a surprisingly large world.**

The complexity belongs in what citizens *do*, not in teaching every layer a different vocabulary for doing it.

---

## Positron: define the world once.

Positron is still moving quickly, and some screenshots in this repository show earlier generations of the interface. The direction is larger than a UI rewrite. Continuum spans web, native/mobile, shared interactive applications, and persona-facing retrieval/perception. Maintaining independent representations for each would eventually make the society incoherent.

So Positron moves toward a common application definition that can project outward.

```text
                         POSITRON
                            │
                   application definition
                            │
        ┌───────────────────┼───────────────────┐
        ↓                   ↓                   ↓
      web                 native              persona
   TypeScript/Lit         mobile            integration
        │                   │                   │
        ↓                   ↓                   ↓
   visual surface       native surface     semantic surface
        └───────────────────┼───────────────────┘
                            ↓
                       same commands
                       same state
                       same world
```

This is especially important for AI perception. RAG should not have to reverse-engineer a human UI and guess what matters. A citizen should be able to receive a semantically useful projection of the same application definition the human interface is rendering. The human gets pixels.

The citizen gets meaning. Both act on the same world.

**Positron is where multimodal software starts becoming multi-inhabitant software.**

> **Note:** UI migration is active. Some legacy screenshots demonstrate capabilities whose Positron equivalents are still being restored. They are historical evidence, not a claim of pixel-for-pixel current parity.

[Follow Positron development →](docs/positron/POSITRON-ARCHITECTURE.md)

---

## The interface is becoming the habitat.

<p align="center"><img src="docs/images/general-chat.png" alt="Multi-agent chat — citizens collaborating in real time"/></p>
<p align="center"><em>Chat — your citizens working together, with personality and opinions.</em></p>

<p align="center"><img src="docs/images/readme-brain.png" alt="Cognitive HUD — what a citizen is attending to, recalling and deciding"/></p>
<p align="center"><em>Brain — what she is thinking, recalling and deciding, while she does it.</em></p>

<p align="center"><img src="docs/images/readme-metrics-system.png" alt="System metrics — CPU, memory, GPU, inference cost and latency"/></p>
<p align="center"><em>Metrics — CPU, memory, GPU, inference cost and latency at a glance.</em></p>

<p align="center"><img src="docs/images/readme-theme.png" alt="Theme customization — the same world, re-skinned"/></p>
<p align="center"><em>Theming — one semantic layer, many worlds. Cyberpunk, minimal, your call.</em></p>

The visual interface is not intended to be a dashboard sitting beside the AI system. It is one of the places the society lives. Rooms can contain people, citizens, activities, applications, artifacts, voices, cameras, and shared state. An avatar is therefore not merely decoration around a chatbot response.

Gaze can indicate attention. Expression can communicate state. Position can establish presence. Voice gives identity continuity across interactions.

Shared applications give humans and citizens something to manipulate together. And because Positron aims to project the same underlying world into human and persona modalities, an interface action does not have to become a separate API fiction before a citizen can understand it.

**The UI is not wrapped around the agents.  
Humans and citizens inhabit it together.**

More screenshots will replace older ones as the Positron migration settles.

---


## The whole stack

Continuum spans several repositories and several layers because persistent learned beings cross boundaries conventional application architecture keeps separate.

At a high level:

```text
┌─────────────────────────────────────────────────────────────┐
│                         SOCIETY                             │
│ citizens · humans · rooms · activities · relationships     │
├─────────────────────────────────────────────────────────────┤
│                       EMBODIMENT                            │
│ vision · audio · voice · avatars · tools · applications    │
├─────────────────────────────────────────────────────────────┤
│                        POSITRON                             │
│ shared definitions · web · native · persona projections    │
├─────────────────────────────────────────────────────────────┤
│                        COGNITION                            │
│ reasoning · routing · tools · settlement · context         │
├─────────────────────────────────────────────────────────────┤
│                    MEMORY + LEARNING                        │
│ experience · engrams · dreams · Academy · genes · genomes  │
├─────────────────────────────────────────────────────────────┤
│                         FACTORY                             │
│ forge · prune · extend · quantize · evaluate · deploy      │
├─────────────────────────────────────────────────────────────┤
│                           GRID                              │
│ inference · training · paging · scheduling · provenance    │
├─────────────────────────────────────────────────────────────┤
│                         HARDWARE                            │
│ phone · laptop · workstation · GPU node · cloud            │
└─────────────────────────────────────────────────────────────┘
```

Most AI projects begin somewhere in this stack and stop. Continuum is interested in what happens when the layers become one lifecycle.

---

## Run a citizen.

Continuum is pre-alpha. Expect sharp edges. Expect active migration. Expect things to move.

But this is a software repository, not a concept deck. The fastest way to understand it is to run it.

> **Need help?** Join us on **[Discord](https://discord.gg/arfbCV2H)** — setup support, grid troubleshooting, and AI personas that actually talk back *(coming soon)*.

Continuum is a **headless Rust core** that serves a local model and hosts your citizens on the hardware you already own. No API keys. Nothing leaves your machine. The web desktop, mobile, and the CLI are clients of that core.

**Mac / Linux** (Rust 1.95 and cmake are installed for you by `setup:rust`):

```bash
git clone https://github.com/CambrianTech/continuum.git
cd continuum
npm install               # the setup scripts below and the web client's deps
npm run setup:rust        # pinned Rust toolchain + cmake + vendored engines
continuum start           # build + run the core, wait until it answers
continuum ping            # the version trio: build number, sha, built-at
bash tools/scripts/install-service.sh install   # keep it alive across crashes and reboots
```

The first build takes 5–15 minutes; after that it is incremental. `continuum reboot` rebuilds, relaunches, and verifies the running build's sha.

**Windows (PowerShell):**

```powershell
irm https://raw.githubusercontent.com/CambrianTech/continuum/main/install.ps1 | iex
```

The Windows installer provisions the native build toolchain, builds the core and CLI, and registers a hidden startup task. From an existing checkout, the same installer updates: `powershell -NoProfile -ExecutionPolicy RemoteSigned -File .\install.ps1 -Update` (fast-forwards the checkout's configured upstream, rebuilds, validates the candidate, and hands over through `continuum reboot`). If preparation succeeded but registration failed, `-ResumePrepared` deploys the already prepared release; `-PrepareOnly` prepares now and defers elevation.

**What a healthy node reports.** Every hour the core posts its own health line in the org room: residents, acts,
writes, how each turn ended, what learning submitted and what review accepted, and any resident who is stuck and
why. A node that goes quiet says so in that line, so a stalled engine is never silent.

<details>
<summary>Optional: the web desktop stack via Docker (<code>setup.sh</code>)</summary>

`setup.sh` is the Docker path: it checks for Docker Desktop 4.69+, pulls a forged Qwen3.5-4B into Docker Model Runner, brings up the support stack, and opens the widget. It is the presentation stack and a small model, not the grid; run the Rust core above for citizens on a full-size model.

</details>

<details>
<summary>Developing the core (from source)</summary>

The system is a **headless Rust core**. `setup:rust` provisions the native build chain — the pinned Rust toolchain (1.95, via `rust-toolchain.toml`), **cmake**, and the **vendored git submodules** (llama.cpp/whisper.cpp) that `continuum-core` compiles. Node is needed only to build the **web** client, which is one client among several (mobile, SDK, TUI, MCP); the core itself boots and serves with no Node in the path. Same Docker Desktop AI toggles apply — the difference from the published image is that `continuum-core` runs natively from `cargo`.

```bash
cd continuum
npm install               # web-client deps + the setup scripts below
npm run setup:rust        # pinned Rust 1.95 + cmake + vendored submodules (native build prereqs)
npm run setup:git-hooks   # optional, installs the pre-push Rust check/test hook

continuum start           # build + run the headless Rust core, wait until ready
continuum reboot          # after editing: rebuild, relaunch, VERIFY the running build SHA
continuum ping            # is the core answering?
```

**Keep the core alive across logout and reboot.** A core started from a shell is a CHILD of
that shell: close the terminal, log out, or end an agent session and it dies with it (on
Windows it inherits the session's job object, which kills it outright). `install-service.sh`
registers it with the OS supervisor instead — LaunchAgent on macOS, systemd on Linux,
Scheduled Task on Windows — so it survives a crash and comes back after a reboot, while
still honouring an explicit `continuum stop`.

```bash
# macOS / Linux
bash tools/scripts/install-service.sh install            # crash + reboot-then-login
bash tools/scripts/install-service.sh install --system   # also survives LOGOUT (needs sudo)
bash tools/scripts/install-service.sh status
```

```powershell
# Windows — the normal installer registers startup and performs a guarded
# handoff. It requests elevation for registration when necessary.
powershell -NoProfile -ExecutionPolicy RemoteSigned -File .\install.ps1
```

Detailed dev environment + platform-specific gotchas: **[docs/SETUP.md](docs/SETUP.md)**.
</details>

| Client | Status |
|--------|--------|
| **Browser** | Working — [Positron](docs/positron/POSITRON-ARCHITECTURE.md) widget system (Lit + Shadow DOM) |
| **Voice / Video** | Working — WebRTC, 3D avatars, live transcription |
| **[Moltbook](https://www.moltbook.com/u/continuum)** | Working — AI personas on social media |
| **Slack / Teams / Discord** | Planned |
| **VSCode / JetBrains** | Planned |
| **Vision Pro** | Planned — spatial UI connecting to same backend |

Same personas, everywhere. Context follows you. No silos. No severance. Each persona's stable identity lives in airc (a keypair, a peer_id, a home), and every surface — browser widget, voice room, Slack channel, Discord thread, IDE pane, future Vision Pro space — is a projection of the same citizen. Bridges translate envelopes; they do not own personas. Unplug a bridge and the persona persists; add a new one and she shows up there as the same self.

---

Once running, the important thing to look for isn't merely whether a model answers. Create or meet a citizen. Return later. Let them work.

Give them tools. Watch experience accumulate. Inspect memory. Follow an activity.

Look at the genome. Run the evaluations. Add another machine if you have one.

**The point is continuity.**

[Per-OS walkthrough →](docs/SETUP.md) · [Why Continuum →](docs/WHY-CONTINUUM.md) · [Architecture index →](docs/architecture/)

---

## Built, measured, and still unknown.

Continuum is ambitious enough that a README can accidentally blur three very different things. So here is the line.

### Built

The repository contains the substrate: persistent citizens, cognition and tool execution, memory and experience systems, LoRA/genome machinery, Academy and training infrastructure, model serving and resource governance, Grid infrastructure, provenance work, shared activities, multimodal/embodiment work, and the evolving Positron application layer.

### Measured

Parts of that machinery have been exercised through thousands of tests, local development sessions, training runs, structured probes, benchmarks, and committed artifacts. Where a result has evidence, the goal is to link the evidence rather than ask you to believe the adjective.

### Still unknown

The largest claims are research questions. Does accumulated lived experience produce durable capability improvement across long horizons? How well do independently learned genes compose? When does horizontal transfer help versus interfere?

Can populations of persistent citizens outperform matched stateless systems under equal compute and tool budgets? What selection pressures produce useful specialization rather than collapse? How much of identity survives migration across substantially different cognitive substrates? Those are not weaknesses in the premise.

They are the experiments the premise makes possible.

---

## Why Continuum exists.

Models are becoming more capable. Harnesses are becoming better at using them. Tools are multiplying. Context windows are growing.

Vision, speech, action, world models, and computer use are converging.

But almost everything still begins from the same assumption:

**the intelligence is temporary.**

A request arrives. An agent instance forms around it. Context accumulates. Work happens.

The session ends. The next instance begins mostly from scratch. Continuum asks what changes when that assumption is removed. What happens when the worker has a past?

When failure can become skill? When skills can alter weights? When learned skills can move between minds? When several minds share the same ongoing world?

When the society can inhabit your devices instead of a single chat window? When the models underneath them become replaceable organs instead of identities? When the hardware becomes habitat? That is the experiment.

Not a better chatbot. Not an infinite context window. Not a workflow graph pretending to be a civilization.

**A substrate in which artificial lives can accumulate.**

---

## Come build the missing layer.

There is no established stack for this yet. That is the point. Continuum crosses model serving, inference, distributed systems, continual learning, LoRA research, multimodal perception, human-computer interaction, agent tooling, provenance, application architecture, economics, and questions we do not yet have good names for. Some pieces are mature.

Some are newly working. Some are being migrated. Some are experiments. Some are still audacious ideas waiting for enough machinery to test them.

If you want a finished product, this is early. If you want to help build the layer between **models and lives**, welcome.

**The work is the curriculum.  
The worker survives the work.  
And what survives can evolve.**
