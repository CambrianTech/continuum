# Mind parts: the mind built from SAGE parts

Design, before code (card e2e28eda). Owner: Fable, with the owner of each part. Builds on
[SAGE.md](SAGE.md) (the substrate), [THE-WHOLE-MIND.md](THE-WHOLE-MIND.md) (what a mind is) and
[PRIVACY-OF-THOUGHT.md](PRIVACY-OF-THOUGHT.md) (what may leave her). Review: Codex (the engine, the
grid, the bridge), Cormac (memory, learning, the genome).

[Runtime architecture](../README.md#runtime-architecture)

**Contents**

- [1. Why](#1-why)
- [2. What exists](#2-what-exists)
- [3. The tree](#3-the-tree)
- [4. The MindPart contract](#4-the-mindpart-contract)
- [5. Her state has one owner](#5-her-state-has-one-owner)
- [6. Every topic is an export: reach](#6-every-topic-is-an-export-reach)
- [7. The parts](#7-the-parts)
- [8. Her act without inline retries](#8-her-act-without-inline-retries)
- [9. Validators](#9-validators)
- [10. The order, and what each step deletes](#10-the-order-and-what-each-step-deletes)

## 1. Why

On the M5, 2026-11-29, one afternoon:

- **A restart re-prefilled whole contexts.** Benchy resumed holding 75,459 tokens. Her next prompt shared all of them, yet reused 0 and re-prefilled 131,083: her gene signature had changed between turns. The composer set her genes, while the engine and the faculty each held their own copy of what her cache was computed under.
- **A failed embedding ran every gene at 1.0.** The embedder's 40 MiB lease was refused, the composer read the empty vector as a perception, and it invalidated every mind's cache, twice.
- **A mind looped inside her act.** Atlas: 18 of 19 turns ended with no text, each retried by a sentinel inlined in the deliberation faculty, each appending ~500 tokens to her view and teaching her measured need down to 14. Aiko repeated the same thought and `work/release` once a minute.
- **Dreams stored nothing and took the Core.** 124 passes, 0 lessons, 399 of 454 engine turns.

Each was fixed where it lived (#6323, #6324, #6325, #6326). They lived where they did because a mind's state and decisions are spread across functions, regions and caches that call one another. This design ends that. Every part of her is a SAGE part on her bus. Her state has one owner. Everything she does is a published event, readable by any part, tool, system process, the desktop, and other nodes.

## 2. What exists

| What | Where | Use in this design |
|---|---|---|
| `Component`: `Input`, `NAME`, `QOS`, `wire`, `handle`, `rest`; engine-owned `Presence` and `Need` | `continuum-sage/src/component` | the root of the tree |
| `PersonaUnit`: her five parts (`blocks`, `tokens`, `genome`, `learning`, `decode`) as one value; `Lifecycle` (`suspend` → `Preservation`) and `Footprint` derived over the parts by `persona_parts!` | `continuum-persona-engine/src/persona` (#6130, #6274) | the one owner of her state (§5) |
| `Senses`, `Digest`, the room `Thread` | `continuum-mind/src/persona/senses/{worker,digest}.rs`, `continuum-cognition/src/cognition/room/thread/part.rs` | the first parts; each implements `Component` directly today |
| `Faculty`: bids into a workspace, called inline every turn | `continuum-cognition/src/cognition/workspace/cause.rs:689` | replaced by parts (§8) |
| `GenomeSlot`, applied set plus pending set, adopted at her view's start | `continuum-cognition` (#6326, merged 20:22Z) | the genome part's first state |
| Three event systems: SAGE `Bus` (in-process only); kernel events plus `AircEventTransport` (JSON request/ack/deliver); Positron `ViewState` envelopes | sage; `continuum-kernel/src/routing/airc_event_transport.rs`; `continuum-positron` | one event, one bridge (§6) |

## 3. The tree

Each level declares only what differs from its parent. A parent does its shared work once.

```
Component                       SAGE: worker, intake, subscriptions, presence, need, rest
└── MindPart                    on her bus as her, rests and wakes with her, suspends with her unit,
    │                           every topic declares its reach (§4, §6)
    ├── Sense                   hears the world outside her, says perceptions
    │   ├── Senses, RoomThread, Digest            (exist)
    │   ├── Hearing, Sight                        (media in: STT, vision)
    │   └── ToolResult                            (her hands' results as perceptions)
    ├── Detector                hears perceptions or her own events, says change facts
    │   ├── Surprise            prediction error against what she expected
    │   ├── Repetition          the same act, thought or line again (Aiko's loop)
    │   ├── EmptyAct            acts that said nothing (Atlas's loop)
    │   ├── Drift               her view growing faster than what was appended
    │   └── Addressed           someone named her, or waits on her
    ├── Appraiser               hears perceptions and facts, says weights
    │   ├── Amygdala            salience: what matters and how much
    │   ├── Curiosity           novelty worth following
    │   └── Critic              is her own output right (review before it lands)
    ├── Keeper                  owns a durable slice of her and says its state
    │   ├── View                her context epoch: append-only, collapse only at a start
    │   ├── Hippocampus         her engrams: index, recall, which experiences to learn
    │   ├── Genome              her gene weights as state, changed only at her view's start
    │   ├── WorldModel          beliefs with confidence and provenance
    │   ├── Agenda              the cards and obligations she holds
    │   └── SelfModel           identity, role, what she can do
    ├── Actor                   asks the Core or the world to do something, says outcomes
    │   ├── Deliberation        her act on the big model
    │   ├── Glance              a short call on her warm prefix: does this change what I am doing
    │   ├── Voice               first words while the deep act runs; speech out
    │   └── Hands               tools as tasks with handles; their landing wakes her
    ├── Learner                 changes her from what she lived
    │   ├── InWork              her replies learned in place between steps
    │   ├── Dreams              consolidation and synthetic recombination while she rests
    │   └── Association         what she perceives activates what it resembles, in the background
    └── Settle                  the one part that decides her next step from the others' state (§8)
```

Awareness is no longer a separate holder. It is the set of facts the Detectors publish, which any part reads. Her need is the fold of every part's need, and the lane shares the Core by it, as today.

## 4. The MindPart contract

`MindPart` is the intermediate parent SAGE.md lists as proposed. A part declares:

- `NAME`, `QOS`: as for any `Component`.
- `hears`: topics on her bus, the node's bus, or a peer's topic named the same way (§6).
- `says`: the topics it publishes, each with its `Reach`.
- `handle`: compare against what it knows (`Known`), work only on what is new, publish, set its need.
- `holds`: which slice of her `PersonaUnit` it reads or writes, if any (§5). A part holds no copy of her state.

The parent gives it, once for every part:

- **Her identity on her bus.** It is started with her `PersonaId` and `Epoch`; every frame it says is stamped with them. The engine's provenance does the rest.
- **Rest and wake with her.** When she rests (parked, swapped out, the node stopping), every part's `rest` runs. Her next input wakes them. No part keeps a worker or a cache warm for a mind that is not here.
- **Suspend with her unit.** A part that holds a slice of her state takes part in her `Lifecycle::suspend`, so a restart is one suspend of the whole tree and one resume. That is the same path a swap takes, so a restart preserves exactly what a swap preserves.
- **Need folds into hers.** A part's `Urgency` folds into her need through `Need::max`.
- **Export by reach.** Every topic it says is reachable as far as its `Reach` allows (§6), with no extra code in the part.

## 5. Her state has one owner

`PersonaUnit` owns her execution state: KV blocks, token history and its checkpoints, genome basis, learning pass, decode tenure. Today three other places keep their own copy of part of it:

| Copy | Where | Becomes |
|---|---|---|
| Her view epoch and its basis | the deliberation faculty (`prompt/epoch.rs`) | the `View` keeper's state, derived from her unit's `tokens`; the faculty reads it |
| Her gene set and scales | `GenomeSlot` and the composer | the `Genome` keeper's state; her unit's `genome` is what her blocks hold, and the keeper proposes the next one, adopted at her view's start |
| What a turn starts from | `reuse.rs` choosing against kept checkpoints | unchanged in place, but it reads only her unit |

The rule: what her blocks were computed under (tokens and basis) lives in her unit only. A part that wants her next genes or her next view proposes them. The unit changes them only at one point, her view's start, where the change and its single re-prefill are the same decision (#6326 is the first instance).

A swap and a restart both move her unit whole. Its timing (bytes, milliseconds, tier) is one probe at the paging mover ([UNIFIED-PAGING.md](UNIFIED-PAGING.md)).

## 6. Every topic is an export: reach

A part publishes once. Who may read it is a property of the topic, declared where the topic is claimed:

```rust
pub enum Reach {
    /// Her own parts only. Sealed when stored (PRIVACY-OF-THOUGHT §4): her private thoughts.
    Her,
    /// Any part or system process on this node: the lane, the health line, the efficiency gates.
    Node,
    /// The members of a room she is acting in: what she said and did there.
    Room(RoomId),
    /// Peers whose airc trust reaches this level: grid placement, a mind leased in, a dashboard.
    Grid(TrustLevel),
}
```

One `Bridge` component per bus carries every topic past its own process, as far as its reach allows:

- **Over airc, the same frame.** Topic, key, frame number and provenance are kept. A topic on another node's bus is still a topic: a part subscribes to it by name and its frames arrive over airc (SAGE.md, "Across the grid"). Frames are versioned binary, never JSON.
- **Tools read the same events.** A `events/watch` command opens a subscription through the bridge, at the caller's trust. Her tools and our efficiency gates read her `turn`, `swap` and `fresh` events instead of parsing logs.
- **The desktop is a client like any other.** Positron subscribes to the topics of the rooms and minds it shows, through the same bridge. A view's state is the newest frame of its topics, never a separate envelope.
- **Privacy holds by construction.** A `Reach::Her` topic has no route off her bus. What leaves her leaves because a part she owns published it at a wider reach.

This retires `AircEventTransport` and its JSON request/ack (its callers move to subscriptions through the bridge), and Positron's per-view envelopes, each in the change that moves its last caller.

## 7. The parts

| Part | Family | Hears | Says (reach) | Owner | Now |
|---|---|---|---|---|---|
| Senses | Sense | the node feed, her rooms | `mind/perceived` (Her) | Fable | component |
| RoomThread | Sense | the node feed | `mind/thread` (Room) | Fable | component |
| Digest | Sense | her awareness strip | `mind/digest` (Her) | Fable | component |
| ToolResult | Sense | her hands' handles | `mind/tool_result` (Room) | Fable | inline in settle |
| Hearing, Sight | Sense | call media | `mind/heard`, `mind/seen` (Room) | BigMama | adapters |
| Surprise | Detector | perceptions, `mind/expected` | `mind/surprise` (Her) | Fable | `SurpriseTally`, inline |
| Repetition | Detector | `mind/acted`, `mind/said` | `mind/fact/repeating` (Node) | Fable | `own_repetition` fact, inline |
| EmptyAct | Detector | `mind/acted` | `mind/fact/empty_acts` (Node) | Fable | sentinel retries, inline |
| Drift | Detector | `mind/view`, `engine/turn` | `mind/fact/view_drift` (Node) | Fable | none |
| Addressed | Detector | perceptions | `mind/fact/addressed` (Her) | Fable | directedness, inline |
| Amygdala | Appraiser | perceptions, facts | `mind/salience` (Her) | Fable | salience, inline |
| Curiosity | Appraiser | `mind/surprise`, recall | `mind/curious` (Her) | Fable | none |
| Critic | Appraiser | `mind/draft` | `mind/critique` (Her) | Fable | none |
| View | Keeper | perceptions, `mind/acted`, her unit's tokens | `mind/view` (Her), `mind/view/stats` (Node) | Fable | the faculty's epoch |
| Hippocampus | Keeper | perceptions, `mind/acted` | `mind/recalled` (Her) | Cormac | stage run |
| Genome | Keeper | `mind/recalled`, `mind/salience`, `mind/view` start | `mind/genes/proposed` (Node) | Cormac | `GenomeSlot` plus composer |
| WorldModel | Keeper | facts, tool results | `mind/beliefs` (Her) | Fable | none |
| Agenda | Keeper | the board, her claims | `mind/agenda` (Room) | Fable | claim renewals, inline |
| SelfModel | Keeper | her identity, her genome | `mind/self` (Grid) | Fable | identity card |
| Deliberation | Actor | `mind/settle/act` | `mind/acted`, `mind/said` (Room), `mind/thought` (Her) | Fable | the `Faculty` cycle |
| Glance | Actor | `mind/fact/addressed`, `mind/salience` | `mind/glanced` (Her) | Fable | none |
| Voice | Actor | `mind/said`, `mind/glanced` | `mind/speech` (Room) | BigMama | TTS adapters |
| Hands | Actor | `mind/acted` calls | `mind/task` (Room), handles | Fable | tool executor, blocking |
| InWork | Learner | `engine/turn`, `mind/acted` | `mind/learned` (Node) | Cormac | `Job::Learn` |
| Dreams | Learner | her rest, `mind/recalled` | `mind/lesson` (Node) | Cormac | `BrainRegion` |
| Association | Learner | perceptions | `mind/associated` (Her) | Cormac | none |
| Settle | Settle | every fact, her agenda, `mind/acted` | `mind/settle/act`, `mind/settle/rest` (Node) | Fable | `act_observe::settle`, inline |

The engine publishes on the node's bus, for every part, tool and dashboard to read: `engine/turn` (sent, reused, fresh tokens, start kind, duration) and `engine/swap` (bytes, milliseconds, tier, direction). Both are `Node`. These are today's probes, promoted to topics.

## 8. Her act without inline retries

Today the deliberation faculty decides inline what an empty or cut act means. It sends a sentinel, and the next generation retries. A run of empty acts is invisible to everything but the log.

As parts:

1. **Deliberation** runs one act when Settle asks and publishes what happened: `mind/acted` with its typed outcome (answered, called, think-only, cut, empty), never a retry of its own.
2. **EmptyAct** and **Repetition** hear `mind/acted` and publish facts: three empty acts in a row, the same call five times.
3. **Settle** hears the facts, her agenda and her salience, and chooses: act again with what she now knows, glance, rest, or say that she is stuck to the room she is in. A run of empty acts is something she perceives and acts on, never a loop the substrate hides.
4. An answerless act never appends to her **View** as if it were an act (#6325's rule, at the keeper). Her view grows only by what she perceived and did.

## 9. Validators

Each part lands with a replay validator built from recorded sessions; today's M5 archive (`~/.continuum/archive/m5-evidence-2026-11-29/`) is the first corpus.

| Part | Validator, on recorded sessions |
|---|---|
| Her unit through a restart and a swap | fresh tokens equal appended tokens; every swap timed; Benchy's turn reuses 75,459 |
| Genome | a failed embedding mid-epoch: her signature unchanged until her view's start |
| EmptyAct, Repetition, Settle | Atlas's 19 turns and Aiko's repeated release: the loop ends in a different act within three |
| View | her view grows only by perceived and acted tokens; no growth on an empty act |
| Dreams | lessons published per pass (#6323's live gate: 5 of 5 against 0 of 124) |
| Bridge | a topic said on one node, heard on another with the same frame number; a `Reach::Her` topic never leaves |

The same numbers go on the node's hourly health line: fresh against appended, swap time, act loops, tokens per second.

## 10. The order, and what each step deletes

1. **`MindPart` and `Reach`, then re-parent `Senses`, `RoomThread` and `Digest`.** No behaviour change, proven by their existing tests. Deletes nothing yet; the parent is proven by three instances.
2. **Her unit as the one owner, with timed swaps.** The `View` keeper reads her unit's tokens. Deletes the faculty's private epoch basis and the composer's private copy of her held basis.
3. **Detectors, Settle and Deliberation as parts.** Deletes the sentinel retries in `contribute.rs` (`THINK_ONLY_SENTINEL` and its siblings) and the inline settle loop.
4. **The Bridge, local first:** `engine/turn` and `engine/swap` to the health line and `events/watch`. Then the desktop. Then the grid over airc. Deletes `AircEventTransport` and Positron's per-view envelopes as their last callers move.
5. **Genome (Cormac) and Dreams (Cormac) as parts.** Deletes the per-turn `compose()` call in `turn_cycle.rs` and the dream consolidation `BrainRegion`.
6. **The new parts:** Glance, Voice, Curiosity, Critic, WorldModel, Association. Each is one more subscription; nothing existing is edited.

What stays as it is: the lane (THE-LANE-ON-SAGE.md) and the paging mover (UNIFIED-PAGING.md). Parts publish their need and their unit's size, and the lane and the mover read those.
