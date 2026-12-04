# The objects: who owns what, and what each parent does once

Design, before code. Owner: Fable. Review: Joel, Codex (Core, serving, grid), Cormac (memory, learning, genome).
This is the map every other chapter hangs from: [SAGE.md](SAGE.md) is the substrate, [MIND-PARTS.md](MIND-PARTS.md)
the mind's parts, [THE-WHOLE-MIND.md](THE-WHOLE-MIND.md) what a mind is, [THE-LANE-ON-SAGE.md](THE-LANE-ON-SAGE.md)
who is next on the Core, [SHARED-RESOURCES.md](SHARED-RESOURCES.md) placement. Where one of them disagrees with
this file on ownership, this file wins and that one is corrected.

Joel, 2026-12-04: "Lifecycle interface needs to be built into every persona and sub object. Again OBJECTS. Methods
call sub objects of persona, mind etc to drill down. For all shared parents. Not just lifecycle." "When you abstract
you can't forget." "Logic belongs in parents. Abstract the nuance." "Stop throwing stones together."

## 1. Why this file exists

On 2026-12-04 one morning's faults were all the same fault: a fact with no owning object, re-derived by whoever
needed it.

| Fault (the M5, 49f28069d9 and c675a0dabe) | The missing owner |
|---|---|
| 239 of 528 turns divided between minds, 54.5 min lost | nothing owned "who is on the Core"; the lane re-decided it every step |
| Windows planned as lanes x share; 2 x 52,603 on the 5090 | nothing owned "the Core's memory belongs to its one occupant" |
| Every mind cold after a restart; Atlas re-prefilled 121k tokens in 506 s | her generated turns, view head and follow handle were state outside her `Lifecycle` |
| A 157,830-token loop read six ways by six consumers | no `Generation` object with a typed outcome |
| One sampler fact in five structs | the `Model` does not own its sampling |

The rule that prevents the class: **state lives in an object; behaviour is that object's methods; a concern shared
by many objects is one parent interface, implemented down the tree, so a part cannot exist without it.** No free
functions, no loose scalars between consumers, no side table keyed by id beside the object, no step a caller has to
remember.

## 2. The hierarchy

Each level owns the level below and nothing sideways. A method on a parent is implemented by calling the same
method on its parts.

```
Grid                          nodes that lend and borrow; one registry of genes and of who is where
└── Node                      one machine: its memory tiers, its Clock, its Bus, its Placer (the one authority)
    ├── Model                 weights loaded once; owns its template, its sampling, its trained window
    ├── Core                  ONE execution context on the Model: the whole window, the whole KV budget
    │   └── occupant: Persona (one, whole; §3)
    ├── Lane                  the queue of generations waiting for the Core; chooses the next when it is free
    └── Persona  (many)       a citizen; exists whether or not she is on the Core
        ├── Unit              what the engine holds for her: Blocks (KV), Tokens, Genome basis, Learning, Decode
        └── Mind              what makes her her; a tree of MindParts on her Bus (MIND-PARTS.md §3)
            ├── Attention     which Activity is in front of her (§4); moved by her, or by her Amygdala
            ├── Activity (many)   a continuing undertaking: goal, anchors, her intent there
            │   ├── View          its context epoch: Items, append-only, levels (continuum-context)
            │   │   └── Item      one thing she perceived or said, owning every form of itself (§6)
            │   ├── Stream        its token history and KV within her Unit
            │   └── Generation    one answer in flight or landed, with its typed outcome
            ├── Memory        engrams, across ALL her activities (§5): Hippocampus, WorldModel, Agenda, SelfModel
            ├── Genome        her gene weights, proposed any time, adopted at a view's start
            ├── Senses, Detectors, Appraisers (Amygdala, Curiosity, Critic)
            ├── Actors        Deliberation, Glance, Voice, Hands
            └── Learners      InWork, Dreams, Association
```

Positron renders this tree; it holds no copy of it. A person's tab strip and a persona's Attention are the same
object seen by two kinds of citizen (§4).

## 3. One pattern, twice: an occupant has everything, a switch is a transfer

A Core is a CPU core. It has the whole memory and gives it to its persona, singular. The others are not smaller
beside her; they are not there. When her generation ends, the Lane names the next and the Core swaps: a context
switch, designed to be fast (a pointer on unified memory; all 43,650 swaps on 2026-12-04 were pointer moves, p50
11-20 us).

A Mind does the same thing one level down. Her Attention has one Activity in front of it, and that activity has
her whole turn. Moving to another is the same swap: its Stream's KV comes in by pointer, its View is as she left it.

This is one parent, not two mechanisms:

| | `Occupancy<T>`: one occupant of many, held whole | Core | Attention | A person in Positron |
|---|---|---|---|---|
| occupant | `T` | Persona | Activity | the open tab |
| the rest | parked whole, never shrunk to make room | Personas off the Core | her other Activities | the other tabs |
| what the occupant gets | everything the owner has | the whole window and budget | her whole turn | the whole center |
| switch | a transfer, between units of work, never inside one | between generations | between her turns | a click |
| who chooses | a `decide` use case | the Lane | she does (Settle), or her Amygdala | the person |
| what the parked ones show | their newest fact, one line | their Need | one-line deltas | a badge |

`Occupancy` owns, once: the current occupant, the transfer in and out (calling the occupant's `Lifecycle`), the
refusal to switch inside a unit of work, the measurement of every switch, and the parked occupants' newest facts.
A Core and an Attention declare only what differs: what a unit of work is, and who chooses.

**Never** on either level: two occupants interleaved, an occupant's share reduced because others exist, a count of
places occupants compete for, a switch inside a generation or a turn. (For the Core this is the rule in CLAUDE.md's
engine block.)

## 4. Activities are tabs; her mind is not walled by them

An Activity scopes what she is *looking at*, not what she *knows*.

- **Scoped per activity, each turn:** its View (what was said and done there), its Stream, its tools, and the recall
  that is fetched into the turn. Recall is mostly this activity's: the query starts from where she is.
- **Never scoped:** her Memory, her Genome, her SelfModel, her Agenda. An engram formed in one activity is recalled
  in any other when it is relevant. She is one mind in many tabs, not one mind per tab.
- **Aware of all of them at once:** every other Activity is present in her turn as its newest one-line fact
  (direction and consequence), appended at the tail, never a wall of its contents.
- **Her mind moves in two ways.** Consciously: she chooses (`focus/go`), through Settle. Unconsciously: her
  Amygdala finds something salient enough and moves her, as a person's head turns at their name. Both are a switch
  of the same Attention, recorded with which one it was. THE-WHOLE-MIND.md §7 said "only she moves her focus"; that
  line is corrected by this one.

The integration point is the object, not a protocol between two copies: Positron's tab strip is a view of an
Attention. A person's Attention and a persona's are the same type; opening a tab and `focus/go` are the same
method; a badge and a one-line delta are the same fact rendered twice.

## 5. The parent interfaces: one per concern, folded down the tree

A parent implements each by calling it on every part it owns; the fold is generated from one declaration of the
parts (`persona_parts!` in `continuum-persona-engine/src/persona/lifecycle.rs` is the existing instance), never
hand-listed twice. A stateful object that does not implement these does not compile into the tree.

| Interface | Methods | The parent does once | Today |
|---|---|---|---|
| `Lifecycle` | `suspend` and its mirror `resume`, each returning a typed result per part | a swap, a restart, a move to another node and a retire are the same call on the persona; what resumes is exactly what was suspended, or says in its type that it is not | `suspend` exists and folds over the Unit's five parts; `resume` is not on the interface; the Mind's parts are outside it |
| `Footprint` | `held` | what a persona holds is the sum of her parts; the Placer reads one number per tier | exists for the Unit |
| `Need` | `need` | her urgency is the fold of her parts' (`Need::max`); the Lane orders waiting generations by it | exists in SAGE |
| `Component` / `MindPart` | `wire`, `handle`, `rest` | worker, intake, timers on the one Clock, provenance, presence | `Component` exists; `MindPart` is designed (MIND-PARTS.md §4) |
| `Resident` | its rows and ways | placement, eviction, the ledger | exists (`place/resident.rs`) |
| `Decision` (`decide`) | situation, actions, outcome | records, replay, learned policy, envelope | exists; the Lane is one use case |
| `Measured` | `account` | one typed record per unit of work, read by the health line, the 15-minute window, A/B | partly (`continuum-vitals`); consumers still read probe text |
| `Described` | `describe(level)` | one line for a badge, a paragraph for a strip, the whole thing on expand: the levels of §6 | per-source today |

Adding a concern means adding a row here and a required method, never a visit to each object's callers.

## 6. Data objects own their forms

An Item, a Generation and a Block are objects, not strings passed around.

- **Item:** owns the bytes she was sent, their token ids, and each level of detail. What was sent is the truth: a
  later render of the same item returns the sent bytes; a changed fact is a new item at the tail. This is what makes
  a restart an append (the 2026-12-04 rewind was an item re-rendered from parts that had no place for her reasoning).
- **Generation:** owns its request, its decoded tokens (reasoning included), its stop, and a typed outcome
  (`Landed`, `Cut`, `Repeating`, `Unparseable`, `Refused`). The need estimator, pace, settle deadline, history, tool
  dispatch and capture each ask it a question; none of them reads its scalars.
- **Model:** owns its sampling (from its GGUF), its template and its trained window. A request names a Model; it
  does not carry knobs.
- **Block:** a region of KV or recurrent state in one tier; moved by the block layer only (UNIFIED-PAGING.md).

Joel's four questions are asked of each: does it need to leave embedding or token form at all; can it stay cached
in a block; is anything iterating or stringifying it without a reader who needs text; can its work be done ahead on
another worker.

## 7. What this removes

Each is deleted whole, with the shape it left (no field fixed at 1, no one-variant enum):

| Removed | Because its owner is |
|---|---|
| the lane's Continue/Switch-while-running, forced preemption, chunk sizing to waiters, `Action::Batch` | `Occupancy`: no switch inside a unit of work; the Lane only names the next |
| `ServingPlan.lanes`, `MAX_LANES`, the lane-packing allocator, proportional window grants, roster pools, `--parallel lanes`, `streams` | the Core: one context, the whole window, given to its occupant |
| lane permits and the directed reserve, `LanePriority`, window grants a mind can be refused, `n_seq_max = lanes`, seats from lanes, grid "free slots" | the Lane (the one queue) and the Core |
| `Turns` and `HeldViews.answered` as process-memory handles, `take_view` and `preserve.rs` as parallel save paths | `Lifecycle` on Persona, folded through Mind, Activity, View and Item |
| loose generation scalars read by six consumers | `Generation` |
| sampling in five structs | `Model` |

## 8. The order

One object at a time, each proven on a replay of recorded live windows before the node sees it, each deleting what
it replaces in the same change.

1. **`Occupancy` with the Core as its first instance.** The turn-queue and "who is generating" become its state;
   the Lane's use case becomes "name the next". Replaces today's stopgap (c675a0dabe, a function in the driver).
   Proof: the 2026-12-04 09:33-13:29Z window replays with one swap per generation.
2. **The Core owns the window.** The serving plan is the Model and its one window, bounded only by memory, with the
   bound's reason typed. Deletes the lane and split machinery in serving, cognition and mind.
3. **`Lifecycle` with `resume`, folded through the Mind.** Proof: suspend, drop the process, resume, render the
   next act; the tokens sent before are an exact prefix, across a tool-surface change and a clock change.
4. **`Generation` and `Model`.** Proof: Benchy's captured loop yields `Repeating` to all six consumers; his captured
   prompt samples as llama-server does.
5. **Attention as the second `Occupancy`,** with Positron's tab strip as its view. THE-WHOLE-MIND.md §7's replay is
   its proof.
6. **`Measured` and `Described`** replace probe-text readers and per-source renderers.

Work stopped mid-way on 2026-12-04 (branches for the lane, serving, cognition and restart) is reference for steps
1-3, not something to merge: it removed mechanisms without first giving their facts an owner.
