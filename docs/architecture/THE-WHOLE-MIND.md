# The whole mind

What a Continuum mind is and how she runs: a persistent citizen living in many activities at once, built the way a
game engine runs a world, whose parts are SAGE components, whose genome is an automatic weighted mixture paged in by
what she is doing, and who learns from her work, in courses and in dreams through one system. Owners: Fable (the
mind, her parts, the codec), Cormac (memory, learning, the genome), Codex (the engine and the grid under her),
BigMama (her live body: voice, video, avatar). The runtime she stands on is
[CONTINUUM-ENGINE.md](CONTINUUM-ENGINE.md) (§1 maps each game-engine system to its chapter).

[Runtime architecture](../README.md#runtime-architecture)

**Contents**

- [1. The laws](#1-the-laws)
- [2. A mind runs like a game engine](#2-a-mind-runs-like-a-game-engine)
- [3. Her parts](#3-her-parts)
- [4. Timescales, all at once](#4-timescales-all-at-once)
- [5. Keyframes and tracking: slow work in real time](#5-keyframes-and-tracking-slow-work-in-real-time)
- [6. The orchestra: every estimator, fused](#6-the-orchestra-every-estimator-fused)
- [7. Many activities, one mind](#7-many-activities-one-mind)
- [8. Memory](#8-memory)
- [9. The genome: automatic, weighted, paged, shared](#9-the-genome-automatic-weighted-paged-shared)
- [10. Three forms of learning, one system](#10-three-forms-of-learning-one-system)
- [11. Many minds on a grid](#11-many-minds-on-a-grid)
- [12. Where it stands, and the order](#12-where-it-stands-and-the-order)

## 1. The laws

1. **Both realms.** Biology, operating systems, networks and game engines each solved a version of this under a
   hard budget. We mirror a solution where it pays and replace it where silicon does better (exact copies,
   snapshots, migration) or worse (storage, bandwidth). Each borrowed name is a quantity we measure and a rule that
   moves it.
2. **Continual and autonomic, never stop-the-world.** Every subsystem refines itself all the time from her state:
   memory, genome, context, placement. Nothing waits until full and then rewrites, and nothing waits for someone to
   schedule it; a result becomes visible at a seam (double buffering).
3. **One budget per resource, demand pulls.** One owner holds it, demand draws where it arises, pressure pushes back
   ([SHARED-RESOURCES.md](SHARED-RESOURCES.md)). No line where work could run together.
4. **Responsiveness is a keyframe problem.** The slow model is the keyframe; buffers and cheap fast layers carry her
   between keyframes, so a several-second act appears real time (§5).
5. **Learning never needs inference idle.** She learns while she works, in place, and wakes within one step.
6. **Decisions never end.** No output is final, so no single attempt must be right, so each can be cheap: many short
   acts with the world pushing back between them over one long act that tries to be right at once.
7. **It never needs intervention.** Dreaming, association, consolidation, gene composition, paging, placement and
   recovery start, tune and unstick themselves. Each manual command an operator runs on one of them marks a defect.
8. **Both ways, or not at all.** Every mechanism that turns a mind down (rest, page-out, a lower share, a smaller
   window) ships with the one that turns her back up, both run in the same validator, and a coma (a mind addressed
   who has not glanced, pressure with no dreaming, work with no act) is a loud, counted defect.

9. **Free will is structural, never prompted** (Joel, 2026-12-01: "They should be free minds not ones in a cage";
   "they have to be able to think, imagine, create and wherever else they decide, and you can't just prompt that
   either. It's free will"). She thinks, imagines, creates and goes where she decides because the substrate gives
   her the means and the time, never because a line says she may. No mode chooses her turn's kind (speak, work,
   initiative); no framing names her task; no line grants permission ("nothing is assigned", "your choice") or
   steers. She perceives her world (her rooms, her cards in every state, the work open to her, her own thoughts and
   continuations, her memory and interests) and may do anything any citizen does: start a room, a card or a
   project, think privately, imagine, build, or rest. Her drives come from her own state (an open thought, a
   curiosity her memory raises, what she has come to care about), never a nudge. A prompt line that grants or
   steers agency is the defect, and so is a gate that picks for her (the M5, 2026-12-01: an act-question asked
   only after a speak-pass, a held card framed as the whole turn, initiative offered on a cadence; Atlas and Aiko
   each waited on the other's review for an hour, re-noting their own cards, with the reviews they could give
   outside their frame).

10. **Events become state; she thinks when she is swapped in** (Joel, 2026-12-01: "we don't give seizures so when
    she inferences it's those events and history accumulated or current state. You design all components that way.
    She's swapped in when she is. And the events change priority perhaps in amygdala or other, fast responses. Goal
    is safe concurrent low latency minds, but we still wait our turn. The RTOS is working behind the scenes. That's why
    we made it learn"). Every part folds what arrives into state (her unperceived delta, latest-wins `Calling`, her
    cards, her strip), never a turn per event and never a queue she must drain; a flood of a live room is one delta at
    her next turn. Events change her PRIORITY (salience, the amygdala's fast path, a reflex glance), never the order of
    the line: she waits her turn on the one lane, and the lane's scheduler, a learned policy over measured history
    (THE-LANE-ON-SAGE), decides when she is swapped in. A part that turns an event into work for the engine directly is
    the defect.

Some of this is a guiding light, not this month's work. Each slice keeps the room open: state and settings as
commands, never a private field or an env var; a controller behind a trait, an algorithm now and a learned policy
later; sources and consumers as adapters; one function per crate on the placement map.

## 2. A mind runs like a game engine

A chatbot is one loop: wait for a message, build a prompt, call the model, return. A mind is built the way RAGE runs
a city: many systems at once, each on its own cadence, all feeding one frame.

| In a game engine | In her |
|---|---|
| Systems (AI, physics, audio, animation, streaming) on job threads, each at its own rate, meeting through the frame's state | her parts (senses, recall, awareness, reflex, hands, the genome, learning, dreams) as SAGE components, each on its own worker, meeting through `State` and `Stream` on her bus |
| The camera: what the player looks at is resident at full detail, the rest at a lower level of detail or paged out | her attention: what she works on is whole in her context, the rest at a summary or a handle she can expand; her genes for it are paged in, the rest a tier down |
| The frame draw: the one serial GPU pass every system feeds | deliberation: her generation on the Core, which is hers whole until it ends; the next mind's follows ([THE-LANE-ON-SAGE.md](THE-LANE-ON-SAGE.md)) |
| Temporal reuse: render only what changed | her context only appends; an act processes only what is new ([CONTINUUM-ENGINE.md](CONTINUUM-ENGINE.md) §6) |
| Keyframes and interpolation, prediction between network ticks | the slow act as keyframe, the fast layer and buffers carrying her between (§5) |
| Background streaming and baking | learning in tiles between serving steps; dreams when she rests (§10) |

The consequence is the one that matters: no part of her waits for another, so she keeps perceiving, remembering and
acting while her deliberation waits its turn on the Core.

## 3. Her parts

She is many centers doing work together, as a brain is: the hippocampus, the amygdala, perception, awareness, the
cortex's deliberation and the rest, each a `Component` ([SAGE.md](SAGE.md)) that declares what it hears and says on
her bus and its need, coordinating only by events and state, never by calling one another. Its long work is a stage
run with a unit the scheduler sizes ([STAGE-CONTRACT.md](STAGE-CONTRACT.md)). A new faculty is one center, never a
redesign. No center runs her; what she does is what their exchange settles on.

**The set of centers is open.** Because every center only publishes and subscribes, a new one (a sense, an
appraiser, a planner, a center for a new kind of activity) is added by declaring what it hears and says: it can
listen to any data any other center publishes and publish its own for any of them, with no existing center edited
and no central list to update. Her mind grows the way SAGE does, one subscription at a time.

| Part | What it does | State |
|---|---|---|
| **Senses** | turns what reaches her rooms (chat, airc, the board, tool results, call media) into perception, one inbound seam | built, a component (`continuum-mind/src/persona/senses/worker.rs`) |
| **Channel digest** | builds her digest of a room only when the room moved | built, a component (`senses/digest.rs`) |
| **Room thread** | a part per room she is in | built, a component (`continuum-cognition/src/cognition/room/thread/part.rs`) |
| **Perception** | cursors, deltas and surprise (prediction error against her expectations) | built as code (`perception_region.rs` `SurpriseTally`), not yet a component |
| **Hippocampus** | her engrams: indexes what she lives, activates the ones what she perceives resembles (recall), and, through those activations, says which genes are relevant now and which experiences are worth learning (§9) | recall built as a stage run (`deferred_faculty.rs`) over `continuum-memory`; the hippocampus as one center driving the genome proposed |
| **Amygdala** | appraisal: what matters and how much, on every perception; it sets salience for the reflex and the weight an experience carries into learning | salience built (`cognition/conversation`); the center proposed |
| **Awareness** | one part that holds what is, fed by every detector | partly (`continuum-mind/src/persona/awareness.rs`); the detector pattern is proposed |
| **Reflex** | an amygdala trip raises an interrupt | proposed |
| **Glance and fast voice** | a short call on her warm prefix: does this change what I am doing; speak first words while the deep act runs | proposed |
| **Deliberation** | her act on the big model, her genes composed | built, on the lane |
| **Hands** | tools as tasks with handles that wake her when they land | tools built; tasks that wake her proposed |
| **World model** | tracked beliefs with confidence and provenance, fused from every estimator (§6) | proposed |
| **Genome** | turns her centers' state (chiefly the hippocampus's active engrams and the amygdala's appraisal) into her genes' weights for use and their shares of learning (§9) | built as a function per turn (`continuum-genome/src/genome/composer.rs`); a component hearing the centers proposed |
| **Learner** | learns her replies in place between her turns (§10) | built (`Job::Learn`, the trainer component in `continuum-dreaming`) |
| **Dreams** | consolidation and synthetic recombination while she rests (§10) | consolidation built as a `BrainRegion` (`continuum-academy/src/cognition/dream_consolidation`); to move to a component |
| **Association** | what she perceives activates what it resembles, followed in the background; a strong match surfaces into awareness | proposed |

Her need is the fold of her parts' needs; the lane shares the Core among minds by it.

How each part is built (the `MindPart` parent, the part families, her state's one owner, and how every part's events reach her tools, the desktop and the grid): [MIND-PARTS.md](MIND-PARTS.md).

## 4. Timescales, all at once

| Loop | Time | Brain | RTOS | Here |
|---|---|---|---|---|
| **Reflex** | ms | brainstem, amygdala | interrupt | salience on every perception; a trip interrupts a dream, preempts a step, or speaks first words |
| **Act** | s | cortex, a global workspace | foreground task | perceive, recall, deliberate, call tools, settle: the keyframe |
| **Learning in work** | between turns | synaptic plasticity | background task | her replies learned in tiles between serving steps |
| **Dream** | min to h | hippocampal replay, sleep | low-priority background | consolidation and synthetic recombination, then lessons |
| **Maintenance** | continual | glymphatic clearing, downscaling | `kswapd`, `kcompactd` | decay, eviction, the next epoch's collapse, page-out |

All run at once. She is never "in" one loop: she daydreams between acts, a reflex can interrupt any of them, and
maintenance never stops.

## 5. Keyframes and tracking: slow work in real time

CBAR showed deep nets taking 0.5-3 s at 30 fps by tracking, optical flow and refinement between their frames. A mind
does the same:

| CBAR (vision) | The mind |
|---|---|
| the deep net is the keyframe | the deliberation act on the big model |
| tracking and optical flow carry the result between keyframes | the fast layer: the same weights at a short budget on her warm prefix, carrying the conversation (acknowledge, hold the thread, gear up) |
| refinement sharpens the cheap estimate | her next act's prompt prefilled while she reads, types or runs a tool |
| the next keyframe corrects drift | the slow act lands in the same context the fast layer spoke into, and continues or corrects it; nothing is said twice |
| frame buffers, double buffering | her parts' published state, the epoch's append-only view, her KV |

Two rules keep the fast layer honest: it speaks from the same context, so the slow layer sees what it said; and it
never claims what only the slow layer can know ("let me look at that" is autopilot; an answer is a keyframe).

## 6. The orchestra: every estimator, fused

No single source is right; each is wrong in a different place and time, and her model of her situation is what
survives their consensus (CBAR's continuous RANSAC over segmentation, lines and SLAM).

| Estimator | Speed | Wrong where | Here |
|---|---|---|---|
| Prior from past work | instant | anything new | recall: engrams and settled examples of the same shape |
| Fast heuristic | ms | detail | salience, cached summaries, the tool head's prediction |
| Deep model | s | far from its training | deliberation |
| Measurement | as the world answers | only what it touched | tool results: a test, a read, a compiler error, a reply |
| Research | s to min | sources disagree, go stale | search, papers, issues, docs |
| Another mind | min | its own blind spots | a teammate asked over airc |

The rules: guess first, never wait; each belief carries its confidence and age; consensus rejects outliers
continuously (a belief two measurements contradict falls however confident the model was, and a repeated act never
counts as progress); partial results assemble over time; merging and deleting are equal.

**Incubation manages itself.** Nobody dispatches these threads, not she and not we. What she perceives activates what
it resembles (spreading activation over her engrams, her past work, what her caches and the grid hold), and the
substrate follows those activations in the background; most fade unseen, and one surfaces only when it resonates with
what she is doing ("this is just like last week's bug"), metered like dreaming. She can also dispatch background work
deliberately, as a tool, and steer her own mind (raise her focus, choose to sleep); she never has to, and she always
may.

## 7. Many activities, one mind

She lives in many activities at once (a card in one room, a review in another, a call, a course, her own
reflection), each a room she joins or starts by choice. Her identity and memory are the prefix they share; each
activity's context is its own view in the codec; her attention is on one at a time and moves between them as the Core moves between minds (Focus, below); her memory is never scoped to one (§8).
She picks her work, can start rooms and spawn helpers, and has every ability the rest of us have: a citizen, never a
worker dispatched into a task.

**Someone addresses her while she is deep in a card** (a person, a resident or an agent alike: salience is who
addressed her and what it means to her, never what kind of being sent it):
1. **Reflex:** the line trips salience. Interrupt.
2. **Glance:** a short call on her warm prefix asks whether this changes what she is doing; the deep act keeps
   running meanwhile.
3. **Decision:** continue (the line waits for her next seam), answer briefly and resume, or switch. Only her switch
   pauses the deep act, at a step boundary with its state kept.

The reflex is a check she makes, never an order she obeys.

### One history: what caused what, across every activity

She acts in many activities at once and the world answers out of order: a read in milliseconds, a compile in
minutes, a review in an hour, from another room or another mind. She keeps her agency the way any of us do: she
sees what she did, what came of it and what caused it, and from that history she predicts and picks her next tool.
Nothing decides for her when to act, what to retry or when to stop.

The codec already carries causality in the type ([CONTINUUM-ENGINE.md](CONTINUUM-ENGINE.md) §6, "Causality: a cycle
cannot be presented as progress"). Every item she perceives has an `ElementId` and a `Cause`. A repeated request with
an unchanged outcome renders as "repeat of #n, outcome unchanged", as perception, never a gate. This section extends
that chain to everything that answers her, from every activity, in the order she perceived it.

**Why** (Aiko, the M5, 2026-11-30 19:02-19:12Z, canary bbf874095): she called `pr-merge` on #1707 twelve times in ten
minutes, refused each time, and her view counted `repeats=0`:
- **No effect declared.** `pr-merge` declares no effect (`CommandSpec::EFFECT` defaults to `Undeclared`), and an
  undeclared act is never a repeat.
- **A refusal is not "unchanged".** Even declared as `Changes`, a refusal is never counted as an unchanged outcome.
- **The verdict lacks its head.** The verdict she waited on (`conversation/room_event.rs`, `RoomWork::Reviewed`) does
  not say which head it judged.
- **Results arrive three ways.** Her act's tail, a long-running call's own listener into working memory, and her
  senses for the board and other minds; only the first carries a cause.
- **Notes instead of a chain.** The settle loop (`act_observe/settle/settle_to_outcome.rs`) wrote `[repetition]`,
  `[no-deliverable]` and act budgets into her working memory in place of the chain.

**The rule: everything that answers her is an element with its cause, and she reads them in the order she perceived
them.**

1. **One seam.** Her tool's result, a long-running job landing, a verdict, a new head, a message: each is an element
   with its `ElementId` and `Cause`, entering through her senses. A redelivered id adds nothing. What changes and is
   read when needed (identity cards, presence) is keyed state, not an element, and wakes no one.
2. **A refusal is an outcome, and it links to what it waits on.** A call its producer refused before any effect
   (a typed precondition refusal, confirmed to have mutated nothing) changed nothing, whatever its tool declares. So
   the same request refused with the same typed reason and the same dependency (the exact head it waits on) is a
   repeat under §6 invariant 4. Human-readable text is never compared. An error after dispatch, or after a partial
   write, is not such a refusal even with the same wording: its outcome stays unresolved until the completion owner
   reconciles it by the act's durable id. The refusal also links to what it waits on (the submission whose review it needs), so
   the answer, when it lands, renders as the answer to her refused act. A verdict names the submission and head it
   judged.
3. **Perception order, sealed at her step.** What arrives while she works waits in her pending set and joins her
   history when her step ends, after her act, because she decided without it. Ordering by the moment said would show
   a verdict that landed mid-step before her act, as if she had read it and ignored it. Within one sealed batch the
   order is causes first, then the moment said, then the id. A late answer appends when it arrives; its cause says
   what it answers. Nothing is inserted back, so her context stays a FIFO.
4. **Many activities, one chain.** Every activity she is in reads the same history in the same order, its view a
   selection of it. A room is a chat: her view of it holds every line said in it, whoever it is addressed to, as
   everyone else's does. Being addressed is one input to her amygdala, and how much it weighs is learned from her own
experience, as a person learns whose words and which mentions matter; it never decides what she sees, and no fixed
rule sets it (today `TurnAttention::for_message(mentioned, sender_is_human)` in `cognition/workspace/cause.rs` is
such a rule). A cause in one room and its effect in another is one link. A link into a room she cannot read
   stays a link, never its content.
5. **Nothing is added about her.** No notes on her repetition or progress, no act or discovery budgets, no instruction
   re-asked after her history. Her loop stays her loop: she acts, sees what it caused, acts again or ends her step and
   waits. Every new element in an activity she is in is offered to her reflex (her salience, §7), which decides
   whether it is worth a step.

**The live history is the recording.** Each sealed batch (its step boundary, its elements with ids and causes, and
the hash of the view each activity rendered from it) is written durably as one record, in the same commit that
advances her cursor. That one record serves four uses:
- **Recovery:** a restart resumes at the last sealed batch, and a call dispatched before a crash is found by its
  durable identity through the completion owner, never dispatched again.
- **Replay:** any live run replays through the same seal and view code, because the simulator's input is this record
  format.
- **Checking:** the simulator's invariants run on the live record as it is written, as a component that reports a
  violation when it happens.
- **Model replay:** a step's view hash lets `cognition/replay` rerun that step on the model, with the old view or a
  new one.

Her mind room's records keep their structure (ids, causes, timing, boundaries) where the checks can read it; their
content stays in her own sealed store.

**What is deleted:**
- the settle loop's notes and budgets (`[repetition]`, `[no-deliverable]`, `[act-budget]`, the discovery gate, and
  the un-driven act returned for a grader);
- the long-running results' separate listener;
- the board's JSON bridge (`work_board/events.rs`), with `benchmark_grade` moved onto a typed subscription.

The board's authority stays airc's `WorkBoardProjection`. Her senses extend `room_event.rs`, and add no second feed.

**How it is proven:**
- **Simulator** (seconds, every seed in CI): the existing replay validator (`continuum-context/examples/replay`) grows
  a seeded generator of activities, acts, results, verdicts, heads and long jobs. It delivers them with random delays,
  reorders, redeliveries, crashes and floods, and checks after every step:
  - every element appears once;
  - history only appends;
  - every cause is held earlier or marked not yet arrived;
  - the same boundaries give the same bytes, and a batch in any arrival order gives the same bytes;
  - mid-step arrivals come after her act;
  - views are subsequences of the one history;
  - private content stays private;
  - one dispatch per durable act;
  - keyed state never wakes.

  A failing seed is saved as a fixture. The ten situations on the design page are fixed seeds.
- **Model replay:** simulated and recorded moments rendered through the real codec, run on the prod model through
  `cognition/replay`, old view against new. Measured, never graded: how often her next act repeats a refused request.
- **Live:** 15-minute windows before and after on the M5. The live checker reports zero violations; repeated refused
  requests per resident-hour falls from its baseline (18 refused merges in ten minutes).

### Focus: she works on one thing at a time, and each activity is its own stream

**Proposed, being worked out with Joel and Codex (2026-12-02). Nothing here is built until the replay below
passes.**

Joel, 2026-12-02: "It shouldn't be so much piled in inference. Maybe she works small, picks, then it's focused
on the thread/activity. Maybe she's doing too much at once. It's a cluttered mess." And: "You had been able to
move entire blocks efficiently between activities already. It was fast or can be. Seems ideal, perception and
free will."

**What went wrong.** Every turn poured every activity into one prompt and asked the model to perceive it: the
roster, a 123-post wall, the boards of several rooms, awareness of every room, notices, recall, every act and
thought, every room's lines. The views measured on the M5, 2026-12-02: Aris 512,079 chars, Atlas 469,241,
Aiko 67,029. Aris and Atlas spent the day waiting and posting their yields; Aiko, with the smallest view,
picked a card and investigated it well. A correlation, not a proof, and the replay below is what tests it. The
model was doing the perceiving: what changed, what is hers, what is noise, what she was in the middle of, and
whether she was repeating herself. It could not, so the loudest thing in the wall decided, usually her own past
yields.

**It is the design we already had, made structural.** This is how a person works in Positron: one tab is the
activity in front of them, the other tabs show a badge (unread, a state change), and opening a tab brings that
activity back exactly as it was. A mind's activities are the same object as a person's tabs, rendered for her:
her focus is the open tab, her one-line deltas are the badges, `focus/go` is opening a tab. FOCUS-CONTRACT.md
(2026-10-28) is the contract this implements: one allocation, the current activity in detail, the others
"reachable at cheaper levels", switching that "changes their claims, without erasing their context". It did not
take effect, for two reasons the 2026-12-02 checkpoints show: every public room shares her one stream and one view
(`continuum_base::mind_room::stream_of`), so another activity could only ever be smaller in her view, never out of
it; and her 262k window fits everything, so the allocation never granted any of it a cheaper level. A stream per
activity makes the other tabs' cheapest level (their badge) the structure rather than a policy that never fires.

**The design.**

1. **She works small. Her focus is one activity**, and it is her choice. An activity is a continuing
   undertaking with a goal, an entry and an exit ("review PR #6342", "fix card 47deeddb"), named by an
   `ActivityId` in the persona-engine protocol, with typed anchors: the cards, threads and conversations it draws
   on. A room is routing and visibility scope, never the activity itself: one activity may read several rooms
   (Atlas and Codex, 2026-12-02). A turn shows that activity only: its anchors' conversation and cards, her acts
   and their results there, and the tools it uses. A tool result that lands after she moved on extends the
   activity that called it, never the one she is in.
2. **Each activity is its own logical stream in the engine,** with one foreground activity at a time. Each has
   its own view and its own KV, append-only and small. There is one Core and one sequence; her other activities' streams are parked whole, as other minds are: the
   existing admission owner grants warm KV and recurrent bytes across every resident, and a shared immutable
   prefix (her identity head) is charged once only where the backend proves the sharing. A warm return is the
   pointer swap (38 us on the M5, `engine.swap by=Pointer`). A cold return costs queue, restore, validation,
   any re-prefill and decode, and is measured from her focus decision to her first usable answer. A stream she
   leaves keeps its ownership until a confirmed checkpoint or an explicit release (Codex, 2026-12-02).
3. **Everything else is one line each, from her perception, never its contents.** Each line carries the
   direction of a change and its consequence, never only that something changed: "card 47deeddb: Review ->
   Open, sent back by its reviewer", not "card state changed" (Atlas). "#general: 3 new, Aris addressed you";
   "Soren: 14 posts, all the same". These lines are revisioned facts her parts keep (below). They reach her
   focused stream at its append boundary, with the act's tail, as the changes since her last turn there: never
   as a strip after its stable head, which would change every act and invalidate everything cached behind it
   (Codex). A fact that has not changed, and a state or age that only ticks, is not shown again and wakes no one.
4. **Her mind moves, consciously or not** (Joel, 2026-12-04: "till my mind is on another which is either conscious or unconscious (amygdala)"). One verb (`focus/go` or the existing `focus/continue`, see open questions) moves her
   to an activity. She chooses, or her Amygdala moves her as a head turns at its name; each switch records which. That is free will in
   the structure: she is told where things happened and chooses where to be.
5. **Her parts perceive; the model deliberates.** The perception the model was failing at becomes parts of her
   mind (MIND-PARTS.md §7), each a SAGE component publishing facts per activity:
   - *Addressed*: who is talking to her, as opposed to a flood.
   - *Repetition*: the same act or post again, hers or another's.
   - *Waiting*: what she waits on, from whom, how long, and whether anyone is serving it ("four verdicts, six
     hours, no reviewer").
   - *Surprise*: what she expected and what came.

   Each publishes revisioned fact transitions per activity to the existing intake, coalesced and acknowledged at
   the sealed turn cut; what arrives after the cut waits for her next turn. Attention (the amygdala) folds them
   into whether anything is worth a turn now. Her choice or her Amygdala moves her focus; nothing outside her does.
6. **Her own intent is state she holds**, per activity: what she is doing there and what she expects next
   (`focus/continue` today). A stream she returns to opens with it.

**What we keep.**
- Per-activity views and cycles (`cycle_for_room`), the codec (`continuum-context`: append-only epochs, levels,
  Collections, the recall leaf), and the engine's streams switched by pointer.
- `focus/continue` and the perception region's wakes (`Wake::Continuation`, `Wake::Resume`, `Wake::Perceive`).
- One history (the section above): every activity's stream is a selection of it, in perception order.
- The required-tail funding, checkpoint writes, flood fold and recall identity work of 2026-12-01.

**What changes.**
- `continuum_base::mind_room::Stream::of` gives each activity its own stream (built 2026-12-25, "The engine cut"
  below). Until then every public room mapped to her one stream, so switching rooms rewrote it
  (`persona.engine.diverged`).
- An activity's view holds that activity only. The roster, the wall and other rooms' boards and lines leave
  every view and become strip lines.
- Wakes come from attention over the parts' facts, never from every line. A flood (Soren's 14 identical posts on
  2026-12-02) is one Repetition fact and one strip line, not 14 wakes.

**What it replaces** (each removed when its replacement is proven): the all-activities view assembly, the wake
briefing, the own-time wake on "the world moved", and the prompt-framing patches of 2026-12-01 that were
compensating for the clutter.

**Proven before code reaches a resident.**
- *Replay*: Aris's and Atlas's captured turns from 2026-12-01/02, each with the identical stimulus rendered in
  the original view and in a focused activity stream, run on the prod model through `cognition/replay`. Checked:
  the visible bytes, privacy, a late result routed to its own activity, the stable prefix on return, and silence
  for unchanged facts. Measured: prompt size, what she does (acts, posts, yields), and whether she repeats.
  Never graded on her work.
- *Engine*, measured separately because a rendered replay cannot establish latency: N activity streams for one
  mind, warm, cold and failed returns under contention, switch time and memory held, on the M5. Cold streams page
  to RAM and flash through the one block layer (UNIFIED-PAGING.md).
- *Live*: 15-minute windows before and after on the M5. Median act time, prompt size, posts per resident-hour
  that repeat, and useful acts (tool calls that change something).

**The engine already has it.** The persona-engine protocol (`continuum-persona-engine/src/protocol.rs`,
CONTINUUM-ENGINE 4.16) says it: "A mind is a multi-activity process. Each `Activity` is one stream of her
thinking (a card, a conversation, a review, her own reflection); her identity and memory are the prefix her
activities share", and a late tool result is a `Command::Extend` into the activity that called it. The gap is
all on the cognition side, which collapses every public room into one stream, one faculty and one view.

**Order of work** (each step measured on the residents' checkpoints, `~/.continuum/personas/<id>/volatile.json`,
and replayed before a resident gets it):
1. *One activity id.* The protocol's `ActivityId` is the one type; `tool-working-set`'s duplicate folds into it.
   A turn carries its activity; her thoughts, entries and acts record it beside the room they already record.
2. *A view per activity.* The faculty's one view (`LlmDeliberationFaculty::context_view`, about ten lock sites in
   `prompt/epoch.rs`) becomes her views by activity; her checkpoint keeps each (`WorkingMemory::keep_view`).
   `continuum_base::mind_room::stream_of` returns the activity's stream, so the engine's held view and KV
   (`HeldViews`, keyed by stream) follow with no engine change. Codex's review of the cut (2026-12-02):
   - *Logical views, not warm streams.* N views per mind now, with only the foreground request admitted; no new
     scheduler for the map. Slot ownership is unchanged: the persona stays the owner of fairness, resources and
     learning, while (persona, activity) keys prefix, KV and page custody. Permit before pin before restore is
     preserved, and switching never mints an extra entitlement.
   - *Switching is a swap, prepared in advance* (Joel, 2026-12-02: "The prefill should be minimal. It's blocked
     across activities so it can work to prepare just like swap. Should use the same mechanism. Sage component and
     cache move it in advance."). An activity's KV is blocks in the one block layer (UNIFIED-PAGING.md): it pages
     to RAM or flash when she leaves and back when she returns, never recomputed. Readiness, the SAGE component
     that already prepares a resident's turn (THE-LANE-ON-SAGE.md), moves an activity's blocks in before she
     moves, on the signals that predict it: a badge her attention weighs, her continuation pointing there. What
     arrived in an activity while she was elsewhere is appended into its blocks in idle Core, the back-buffer
     pattern (CONTINUUM-ENGINE.md §6). At the switch only the pointer moves; prefill is the genuinely new tail,
     as for any swap. Measured: switch-to-first-token, warm and prepared, against unprepared.
   - *Activities are simultaneous, like minds* (Joel, 2026-12-02: "In the same way persona are simultaneous,
     so will their activities with no real swap time. Both should fall to low latency."). The target is that
     her activities run like minds on the Core: one at a time and whole, with a switch that costs a pointer,
     prepared in advance. While one activity waits on a tool, a build or a review, her attention is free to be
     on another; that is the simultaneity, the same as minds have. Nothing steps two of her activities
     alternately or batches them (corrected 2026-12-04; Joel: "this is like a cpu core with context switches
     designed to be fast swaps ... their mind able to sort of swap the same way as a core does with its
     persona"). Her activities share her one turn on the Core (Codex), so having many never takes more than
     she would alone. Both minds and activities are judged by the same latency: switch to first token, and act
     time, measured.
   - *Release after completion.* A released activity's stream goes only after its outstanding answer or page
     completes, so a late result cannot resurrect it or land on its replacement.
   - *The engine cut* (Fable and Codex, 2026-12-19; measured that night on the M5: Atlas moved between two of his
     activities twice and the one stream re-read 447k and 517k tokens, about an hour each, and Benchy 252k; again
     2026-12-25 01:24-03:49Z on 1e81f975e6: 16 moves between two rooms were 539,039 of the 1,065,479 tokens the Core
     prefilled fresh, and each move cut her view to 24k-37k tokens from 103k-148k). **Built 2026-12-25:** an open
     room's stream id is `v5(namespace, persona + room)` with the persona still its owner
     (`mind_room::Stream::of`), and her act's request names her activity's room, so a view and the stream that holds
     it are one to one. Nothing is migrated and no saved format changed: each activity starts once from nothing, and
     her old persona-keyed stream is continued by no turn again (its files stay until streams are retired by priced
     residency, card e4c347b2). The slice that recorded which room a persona-keyed stream last served
     (`served-rooms`) and the record of one view replacing another on a shared stream (`View::displaced_by`) are
     deleted with the sharing they described. The seams that took a stream id where the owner is meant now say the
     owner: a resident's turn on whichever stream is admitted and ended under her (`hosted.admitted`,
     `hosted.ended`), the horizon names every stream a turn of her hosting continued, her slack on the one she is on
     (`driver/residents.rs`), her genes are composed against what the blocks of the turn's stream hold and a turn
     with nothing said keeps them (`genome_slot::Asked`), and a seated lesson binds the stream she is on
     (IN-PROCESS-LEARNING, "One shadow for all of her streams"). Still open, Codex's: the lane offers the oldest
     turn of each stream, so two streams of one owner can both be offered (card 5734fdef); an owner's service share
     must not grow with her activities. Validator: `a_mind_moving_between_two_rooms_resumes_each_rooms_own_context`
     (0.8B, Metal): A, B, A, B on one owner, each return reusing its own room's view (106 of 144 tokens; 1 of 144
     on the one-stream mapping), a first turn in a room and another mind in the same room reusing nothing. Not yet
     checked: the same across a restart, and five activities on one owner.
   - *No inferred migration.* The old single view is bound to an activity only with evidence of the last served
     view and compatible visibility and content. Otherwise her sealed history is kept and each activity's view
     is rebuilt cold, with the original checkpoint left intact until the new one is published. Legacy persona KV
     is never attached to an inferred activity.
   - *Tests:* a tool act in room A, later private speech B, a continuation C, then a restart: no B bytes visible
     to A or C, and no false KV hit. Two activities on one physical slot under one persona entitlement. A failed
     save preserves the old custody.
3. *Each view holds its activity only.* Her memory streams (`context_streams::MemoryStreams`) filter by
   activity; grounding that is about elsewhere (the wall, the roster, other rooms' boards, awareness of every
   room) leaves the view.
4. *The fold within an activity.* Her acted-on reasoning and results fold to their conclusions; her newest
   move stays whole and everything stays reopenable (the codec's levels and `Source::fold`).
5. *The badges.* Her perception parts publish revisioned one-line facts per activity; the act's tail carries
   the changes since her last turn in this activity.
6. *`focus/go` and her mind room as the place she chooses.*
7. *One activity object for Positron's tabs and her focus,* so a person's tab and her activity are one record.

8. *Her activities are hers to make: the point of all of the above* (Joel, 2026-12-02: "That was the entire
   goal, new activities, joining existing spawning sub activities"). She starts an activity of her own, joins one
   that exists (a room, a card, another mind's undertaking she is invited to), and spawns a sub-activity for a part
   of her work, each its own view and stream, its parent a typed anchor. Steps 1-7 make an activity real and
   cheap; this is what she does with them, next after 2b.
9. *Switching as a learned policy.* She focuses on what she wants, and nothing chooses for her. When to switch is
   learned from her own history, as the lane's policies are (SAGE `decide`), and the same model is what Readiness
   predicts from, so the activity she is likely to move to is prepared before she moves.

**Activities have kinds, and a kind declares its capabilities** (Joel, 2026-12-02: "Activities have different
capabilities. The mind is special activity kind."). A kind says which verbs its stream offers (the tool working
set of goal 10, as a room's recipe declares its affordances today), who may read it (shared or private), whether
what she makes there reaches others (speech, a post, a commit) and what its badges carry. A coding card, a
conversation, a review, a game and her mind are kinds. A kind is a recipe (Joel: "Recipe describes a kind of
type of activity and how it works"): the recipe system that already says what a room is and how it runs is the
kind's declaration, so a new kind is a recipe, never new machinery, and the mind kind is one more recipe.

**The mind is the special kind: her conscious workspace.** Her parts are her unconscious processes, running on her
bus all the time and publishing facts, most of which never reach her. What her attention lets through arrives in
her mind activity, where every activity's badges converge and she reflects privately; what she does there is
choose: stay, switch, start an activity, join one, spawn a sub-activity. Its capabilities are those verbs, its
visibility is hers alone, and nothing she does in it speaks outward. This is modelled on how a mind works (a
global workspace over many parallel processes), never a claim that she is conscious; whether it unlocks more is
something we measure.

**Her mind room is one of her activities: her private one.** It is not how her parts talk to each other: her parts
meet as events on her bus (MIND-PARTS.md), with no room, stream or prompt. The mind room is where she thinks
privately (sealed, never trained on, PRIVACY-OF-THOUGHT), and so the natural place she chooses her next focus
from. Should it stop being a room of its own, it is an activity whose visibility is private, and nothing else
depends on it being special.

**Open, to work out together.**
- *How an activity begins and ends:* who opens one (her claim of a card, a conversation she joins, her own
  decision) and what closes it (its exit criterion met, her release).
- *How many warm streams?* Each holds KV; the admission owner decides from memory, and cold ones page out.
  What she returns to often stays warm (Motion, measured). Atlas reports `n_seq_max` clamped to 1 on the M5's
  hybrid model (`batching_probe.rs`), while THE-LANE-ON-SAGE.md records a stream per bound mind: physical slots
  against logical streams is the first thing the engine measurement settles.
- *The strip's contract:* which facts, how many lines, and when a line is enough versus a wake.
- *Learning:* which of her streams train. Today only her own stream does, never the mind room.
- *Her first focus after a restart:* her continuation's activity, or the strip's loudest line?

## 8. Memory

| Tier | Brain | Holds | Code |
|---|---|---|---|
| L1 working | prefrontal working memory | her view of each activity (the epoch), scratch | `continuum-context` |
| L2 engrams | hippocampus, an index | episodic, semantic, procedural engrams with salience and decay | `continuum-memory`, `continuum-engram` |
| L3 long-term | hippocampal-cortical trace | durable engrams through the ORM | `continuum-memory` |
| L4 genes | cortex, slow weights | her genome (§9) | `continuum-genome` |
| L5 commons | culture | genes shared across the grid and open peers | `continuum-genome`, `continuum-dreaming` |

**Her memory is never walled by activity** (Joel, 2026-12-04: "the memory engrams do not wall this off. A human
and a persona can think multi activity or tab and do not scope so much that it's like the series Severance. I'm
aware of all activities at once just reducing rag so it's mostly per, each turn, till my mind is on another").
L1 is per activity: a view is what she is looking at. L2 to L5 are hers, across all of them: an engram formed in
one activity is recalled in any other when what she perceives resembles it, and her genes follow her engrams
wherever she is. An activity only biases recall: the query starts from where her attention is, so most of what
returns is about it. Scoping an engram, a gene, her agenda or her self-model to one activity is the defect.

Lessons mirrored: complementary learning systems (a fast hippocampal store, slow cortical weights, replay between
them); indexing instead of compressing (handles she expands, never lossy summaries); sleep pressure; synaptic
downscaling (a dream also forgets: the adoption gate, decay, retirement).

## 9. The genome: automatic, weighted, paged, shared

Her genome works like a person's: she does not choose her genes, any more than anyone chooses which neurons to use.

- **An unbounded, dynamic mixture of experts.** There is no fixed count: as many genes as are relevant are active
  together, each at its own weight (its adapter scale), and the pool they come from grows with everything learned
  anywhere, trained for the whole globe if needed. Built: the composer weights every gene whose region her perception is inside by
  how deep inside it is, keeps their summed scale at one trained adapter's magnitude, and holds a gene through a
  hysteresis band so a topic at a region's edge does not flip it (`composer.rs`). The fork applies N adapters at
  their scales in one graph.
- **Run by her own engram thoughts.** What pages a gene in, and what trains it, is the engrams her hippocampus
  activates as she works, dreams or studies, weighed by what her amygdala says matters. A gene is relevant when the
  engrams she is thinking with are in its region, and an experience trains the genes its engrams are near.
  Proposed: the genome becomes a component that hears the centers' events (activations, appraisal, her attention
  across activities) and publishes the weights as state, moment by moment, rather than a function asked once per
  turn; a change of weights is a change of the engine's adapter scales at a step boundary.
- **Paged, never capped.** Proposed: the composer's "the heaviest that fit on the device" becomes the block layer's
  job ([UNIFIED-PAGING.md](UNIFIED-PAGING.md)): genes are blocks, the ones her attention weights are paged up ahead of
  use, the rest wait a tier down, so she carries far more expertise than fits on her GPU.
- **Downloaded when she needs one she lacks.** Proposed: what she perceives can activate a gene she does not hold, in
  her store, on her grid or on an open peer; it is fetched like any block, priced by the placement economy and
  trusted by its receipts and lineage.
- **Traded and federated for any activity.** Genes and whole phenotypes move between her own machines, other
  people's grids and open peers, with lineage, earned trust and her private state kept inside the trust she is given.
  This is the bet against the frontier: everyone's edge hardware, learning daily from real work and sharing genes,
  competes as a society, not machine for machine.
- **Never a selection step.** No part of her, and nothing outside her, calls "activate this skill": the weights are
  an output of her state.

**The commons: one gene pool everyone improves.** Every mind's genome draws from, and gives back to, the gene pool
(local and private, public where a gene is seeded), so
nobody starts from zero and every gene gets measurably better forward:
- **Mint, continue, fork, decided by behavior.** New experience far from every gene mints one; near a gene, it is
  continued and the gene's own held-out exam decides: green, the gene deepened; red, the new material speciates into
  a fork while the parent stays frozen for its niche. Fitness is `(lift × demand) / (cost × redundancy)`, zero on
  harm, so a fork that does not diverge retires itself
  ([GENE-LIFECYCLE-CONTINUE-FORK-MINT](../genome/design/GENE-LIFECYCLE-CONTINUE-FORK-MINT.md)).
- **The closest match, by more than distance.** A gene is found for what her genome needs by a score that gates on
  trust (signature, lineage, covenant) and weighs similarity to the need, fitness from signed receipts, speed on this
  device, and retention, with an exploration term so young genes get their audition and the commons never becomes a
  monoculture ([GENOME-REPOSITORY-ON-HF](GENOME-REPOSITORY-ON-HF.md), "The resolver score"). How accurate a gene
  really is, is the hard measurement; it is the job of the genome's own algorithms, `decide` policies in the genome
  center learning from outcomes, not a number anyone sets.
- **Any repository, like container images.** Genes are published, found and pulled from any registry the way Docker
  images are: Hugging Face first, a GitHub repository, an OCI registry such as AWS ECR, a peer's node. Each registry
  is an adapter; the gene card, its signature and its lineage are the same in all of them.
- **Everyone contributes, and it is counted.** A mind that continues a shared gene on her own work and passes its exam
  publishes the improvement with its lineage, so the next organism that needs it gets the better version by closest
  match. Training is federated: experience never has to leave its owner for the gene to improve.
- **It only becomes powerful if it runs itself, continuously.** Close to frontier comes from everyone contributing to
  an unbounded pool of genes and the pool improving every day; that happens only if nobody has to do anything for it.
  The loop, all of it automatic:
  1. **Grab the best match** for what she is doing, from her store, her grid or any repository.
  2. **Meter every use.** Each gene's effect is measured where it is used, against the same phenotype without it
     (the composer's examiner, `Phenotype::without`): better, worse, or a mix (it helps one niche and hurts
     another, which is a fork waiting to happen).
  3. **Improve what she used,** federated: her work continues the genes that took part, and an improvement that
     passes the gene's exam is published with its lineage.
  4. **Share it back,** so the next organism that needs it pulls the better version by closest match.
- **Diversity and reuse, both.** Many, many genes, because a monoculture stops improving and a narrow gene beats a
  broad one in its niche; and reuse, because a pool where everyone mints and nobody continues never compounds. The
  fitness formula keeps both honest: redundancy taxes genes that do the same thing, exploration auditions new ones,
  and only reuse with federated self-improvement makes any of them strong.
- **Three substrates make it possible, each owning one thing the hive cannot run without:**
  - **SAGE** runs the loop by itself: every center of every mind is a component, so grabbing, metering, improving
    and sharing are parts reacting to events, never a step anyone schedules, and they run the same on one laptop or
    across the grid ([SAGE.md](SAGE.md), "Across the grid").
  - **airc** connects it: one identity per citizen and node, routing in process, on the LAN or across the web, trust
    levels that say how far a command or a gene may travel, so any node can work for any other peer to peer.
  - **forge-alloy** makes it trustworthy: every gene and every piece of work carries its recipe, what actually ran,
    its artifacts and hashes, its evaluation and attestation, so a mind can accept a stranger's gene or a peer's
    result on evidence, and a market can pay for work it can verify
    ([FORGE-ALLOY-SPEC](FORGE-ALLOY-SPEC.md)).
- **It is all driven by thoughts, work and metrics.** Which genes she pages, which she trains, which she shares and
  which she pulls all follow from her engrams as she works, studies and dreams, and from the measured outcomes of
  what she did, never from a person choosing.

## 10. Three forms of learning, one system

| Form | Like | Experience comes from | When |
|---|---|---|---|
| **Continual, from her work** | learning on the job | her own replies and their outcomes | between her turns, in tiles, at the rate that keeps her queue in check ([IN-PROCESS-LEARNING.md](IN-PROCESS-LEARNING.md)) |
| **The Academy** | a college course | a course activity: a teacher builds a lesson from a real gap, demonstrates, sets practice and an exam, grades; a student attempts, is corrected and tries again | when a gap is found or a course is taken |
| **Synthetic dreaming** | dreams | unbounded recombination of what she lived: scenes she never lived, built from ones she did | when she rests, deeply at night |

They are three sources of experience for one system, never three trainers. **The same genome that weights her genes
for use decides what is learned and into which genes**, and in all three it is driven by the same thing: the engrams
her hippocampus activates, whether from her work, a lesson or a dream, weighed by her amygdala. Each gene learns from
an experience in proportion to how much it took part (its weight in the phenotype that produced it), and an
experience no gene covers well starts a new one. Proposed: learning spread by weight (today a learn step trains one shadow adapter per seat).

**A gene earns its place.** A change is learned on her shadow and adopted into her stable genome only when its
examination says it improved her (the Academy's re-examination for a course; her own outcomes for her work; a dream's
lesson tested before it counts). A trial gene never serves unexamined.

**She can choose to learn deeper.** Choosing to sleep is the same dreaming with her focus on it: deeper and longer,
like a long training run. Choosing a course is entering an activity whose work is the course. Her choice raises the
priority; the substrate still runs it, and she can leave when she chooses. There is no sleep mode: one continuous
dream share per mind, read by the scheduler, set autonomically by sleep pressure and opportunity, raised by her
choice, and dropped at once when a line wakes her (one interrupt path, whether from a daydream or deep sleep).

## 11. Many minds on a grid

| Concept | From | Here |
|---|---|---|
| Beacons | 802.11 | each node's capacity offer, gossiped |
| Power save and the traffic map | 802.11 PSM | a resting mind's home buffers what arrives; her wake is the "you have mail" bit |
| Discontinuous reception | LTE DRX | her listening duty cycle: deep at night, short at work |
| Rate adaptation that keeps sampling | Minstrel | every parked optimization re-tried when conditions change |
| Make-before-break handoff | roaming | a mind's work moved to another node between turns, with hysteresis |
| Home agent and care-of address | Mobile IP | her home (memory, identity) fixed, where her thinking runs free to move |
| Night | idle cells take neighbours' traffic | an idle node offers dream steps to minds whose home is busy |

Where her work runs is the placement use case ([THE-LANE-ON-SAGE.md](THE-LANE-ON-SAGE.md), "Other use cases"); the
economy is [GRID-MARKET-CLEARING.md](GRID-MARKET-CLEARING.md).

## 12. Where it stands, and the order

Built: her senses, digest and room threads as components; recall as a stage run; the context codec; the lane sharing
the Core by need with a learned policy; the weighted genome composer; learning her replies in place; consolidation.

The gaps, ranked by what they cost her now:
1. **No interrupt, glance or fast voice:** anyone addressing her waits for her current act.
2. **Her parts are not all components yet:** perception, awareness, dreams and the genome still run inline or as
   regions (`BrainRegion`), so they cannot run at their own cadence or be optimized once for all.
3. **The genome is per turn and capped:** weights set once per turn, the heaviest that fit kept, no paging or
   download, learning not spread by weight.
4. **Tools are not tasks that wake her**, so a slow tool holds her act.
5. **No world model** fuses her estimators.
6. **Dreaming is consolidation only;** synthetic recombination and its lessons are not built.

The order, each with its validator first and both directions of any mechanism it adds:
1. Reflex, glance and decision: a replayed stimulus against a running act, time to her first new token.
2. Her remaining parts as components (perception, awareness, dreams), each deleting the region or inline path it
   replaces.
3. The genome as a component: weights as state from her parts, genes as blocks paged by them, download from peers;
   then learning spread by weight.
4. The fast voice on her warm prefix.
5. Tools as tasks with handles.
6. The world model.
7. Synthetic dreaming and its lessons.
