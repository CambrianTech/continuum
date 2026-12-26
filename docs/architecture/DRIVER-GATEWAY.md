<!-- Plan line 16 (be the addendum), the Serving seam of REPO-GENOME-AND-COURSES.md §17.
     Joel, 2026-10-27: "let's build a better system that all these systems can call." -->

# The driver gateway: one door every agent can call

## Why

The agents people use already exist: Claude Code, Codex CLI, Grok Build (xAI's agent, Apache 2.0 since July 2026, read-only reference at `~/.continuum/reference/grok-build`), Hermes and opencode. Each one re-sends its whole conversation on every step to a model behind an API. Each one keeps what it learns as notes reread into context: Grok Build's `xai-grok-memory` is markdown plus a consolidation pass, the same mechanism as Claude's MEMORY.md.

On 2026-10-27 that mechanism visibly failed. A correction already written in notes ("one owner per resource") was repeated within an afternoon.

Continuum can give these agents two things a stock endpoint cannot:
- **Speed.** Each session's KV stays warm across steps and pages instead of being re-prefilled. A stock server keeps one LRU slot cache, so an agent loses its prefix whenever another session runs.
- **Learning.** Every exchange is perception for the user's genes. A correction then lands in weights that persist across restarts, not in a note.

The agent changes nothing but its base URL.

## What exists today (canary 107af9167)

- `continuum-core/src/http/` serves only the Anthropic `POST /v1/messages`, on a dynamic port, started on demand for Claude Code sentinels (`mod.rs`, `anthropic_compat.rs`, 442 + 262 lines).
- Requests carry no session identity, so a call is anonymous transient traffic. On a busy node that means it borrows a resident's slot (`borrow_slot_for_transient`) and evicts her.
- There is no OpenAI surface. An agent could only reach llama-server directly, which bypasses paging, scheduling and learning.

## Design: one gateway, wire formats as adapters

**One module: `Gateway`.** It is a `ServiceModule` in the canonical shape and the only door for external agents. It folds in and deletes `http/mod.rs`'s Anthropic-only server.

The port is stable and configured, never dynamic, because an agent needs a URL it can keep. The listener is loopback by default; a LAN or grid listener needs a bearer token.

`continuum gateway env <agent>` prints exactly what to set:
- `ANTHROPIC_BASE_URL` for Claude Code;
- `OPENAI_BASE_URL` for Hermes, opencode and Codex;
- `--xai-api-base-url` for Grok Build.

**Wire formats are adapters holding only the diff.** Each one is a decoder into the one internal request (`TextGenerationRequest`) and an encoder out of its stream, with SSE included. A field the agent sent is read whole or the call is refused before anything is generated (`continuum-gateway` `wire/decode.rs`): a malformed tool or a provider's built-in one, a token limit outside the engine's range, a stop sequence that is not a string. Nothing an agent declared is dropped.

| Wire format | Path | Agents |
|---|---|---|
| Anthropic Messages | `POST /v1/messages` | Claude Code |
| OpenAI Chat Completions | `POST /v1/chat/completions` | Hermes, opencode, most others |
| OpenAI Responses | `POST /v1/responses` (incl. `previous_response_id`) | Grok Build, Codex CLI |
| Discovery | `GET /v1/models` | all |

Tools pass straight through. The agent executes its own tools; the gateway never does. Tool-call parsing and rendering stays the engine's one template owner (CONTINUUM-ENGINE.md 4.1 `template`).

**A session is kept warm, and it is not a resident** (G2; design agreed with Codex, 2026-12-23; section "G2: an external session" below).
- An agent session that names itself is continued: its next call prefills only what it appended.
- It is identified by what the caller is and what the caller says, never by its content: an authenticated principal plus the opaque session id the caller sends. A call with no session id is a one-off, exactly as before.
- It is never a persona. It has no stream of a resident's, takes no part in a resident's activation, learning or suspension, and holds no reserved seat.

## One glass box for every system (Joel, 2026-10-27)

"We should have built our replay and glass boxing around this … so that this is straightforward regardless of system."

**The seam.** Every step of every agent (Claude Code, Codex, Grok Build, Hermes, opencode) crosses the gateway. Every act of every resident crosses the deliberation faculty. Both write ONE capture, so everything we built for residents works on any system unchanged:
- the act inspector: per-act prefill, decode, reuse, view layers and divergence;
- the replay;
- the glass-box playback.

**What moves.** The capture owner (`continuum-cognition/src/cognition/prompt_capture.rs`, 940 lines, schema v4, `fixtures/prompt-captures/<persona>.jsonl`) moves down, below both callers: Serving's floor, `continuum-engine` or its own small crate.
- It is keyed by mind (`PageKey`): resident, fork, or `driver(user, session)`.
- The deliberation faculty and the gateway are its two writers, by the same `submitted`/`completed` records.
- The private-room withholding rule moves with it.
- Scope rules (§17) decide what a driver session may record at all.

**The layering: learning and the genome ride the same seam** (Joel: "learning and genome must work anyway. All about proper layering").

| Layer | Owners | Rule |
|---|---|---|
| 1. Serving floor | the engine; `MindMemory` (CONTINUUM-ENGINE.md 4.1a); the capture owner | One identity, the mind (`PageKey`), for a resident, a fork or a driver session. |
| 2. Writers | the residents' deliberation faculty; the gateway (every external agent) | Both write the same capture. Neither knows the readers. |
| 3. Readers of the capture | glass box and replay (act inspector, playback, `serving-replay`); Dreaming (`dataset/from_captures` → training → genes) | They read records, never which system produced them. |
| 4. Genome | genes selected by what a mind is on, served at `MindMemory::seat` | A gene change calls `forget`, so KV computed under the old genome is never restored. |

A driver session is perception like a resident's act. It is learned from under the scope rules and served genes the same way. Nothing above layer 1 special-cases a system.

**Why it is the tuning loop.**
- A captured Claude Code or Codex session replays against our engine on the dyno, with no live agent and no residents, under any engine config. Their loop becomes our validator: prefill per step, reuse, and time to a passing test.
- A resident's captured act is read by the same inspector beside an agent's step on the same task, so the gap is visible act by act, not argued: context size, layers, act count, reasoning length.
- Tuning our system to match theirs is then a replay comparison, and glass-boxing any system that calls us is free.

## Build order (each slice lands with its validator first, and deletes what it replaces)

| # | Slice | Validator (seconds, no residents) | Live gate | Owner |
|---|---|---|---|---|
| G0 | `Gateway` module on a stable port. The Anthropic adapter moved into it; `http/mod.rs`'s server deleted. | Claude Code's captured requests decode to the same `TextGenerationRequest` as today. | Claude Code on the M5 answers through it. | Fable |
| G1 | OpenAI Chat Completions and Responses adapters, SSE. `GET /v1/models`. | Round-trip fixtures from each agent's captured traffic (Grok Build's `mock_server_tests` show its shapes). | Hermes, opencode and Grok Build each complete a coding task on the M5. | Fable |
| G1.5 | **One capture for every system:** `prompt_capture` moved below cognition, keyed by mind. The gateway writes the same schema-v4 records as residents. | The act inspector and `serving-replay` read a captured Claude Code session exactly as a resident's. | The four-agent median-bug run glass-boxed beside Benchy's run on the same task. | Fable |
| G-lean | **A lean install for drivers** (Joel: "only install these features, reducing bloat"). A `continuum-serve` binary built from the Serving seam only: gateway, `continuum-serving` (the engine lifecycle), `continuum-engine` with `MindMemory`, and the capture owner. Learning is opt-in by adding `continuum-dreaming`. No personas, rooms, airc, desktop or academy. The provider registration moves down from the core's AI module, so both binaries share it. | `cargo tree` shows no `continuum-core`, `continuum-mind` or `continuum-cognition`. The four-agent run passes on the lean binary. | Binary size, build time and RSS at idle against the full core. The same four agents on a machine with only the lean install. | Fable (binary), Codex (engine lifecycle seam) |
| G2 | **An external session** (section below): one typed `TurnStream` in the engine's request (`Resident`, `External`, `OneOff`); the gateway names the session from principal + opaque id; exact-prefix reuse; `usage` reports prompt and cached tokens. | The nine fixtures of the section, on the scheduler with no model loaded, plus a replay of a captured agent session: re-prefilled tokens per step against appended tokens (healthy ~1:1). | **The speed gate:** the same agent and model on the gateway vs stock llama-server, with four residents running. Time per agent step and re-prefilled tokens. | Fable (gateway, engine sites), Codex (review of every scheduler site; scheduling temperature) |
| G3 | Capture to the perception stream, under the scope rules. | A captured session yields perception rows and no secret. | — | Cormac (learning side) |
| G4 | Driver genes: selected by what the session is on, served to the session. | — | **The learning gate** (§17's proof): correct an agent once, restart, give it an unseen related task. It succeeds; without the gene it fails. | Cormac, Fable |
| G5 | **Org genomes** (Joel, 2026-10-27: "genome is also given to them; shared … learned repos shared within an org"). A repo's gene is learned from every developer's agent sessions in that repo, plus the repo's history (REPO-GENOME-AND-COURSES §17). Every org member's agent wears it the first time it works there. Private repos' genes stay on the org's own nodes over the grid; publishing beyond the org is an explicit act; secrets never enter. Fitness is usage across the org; revocation removes the skill. | A gene learned from one member's corrected session passes the acceptance test on another member's agent in the same repo. | An org of two (two machines, two agents, one repo): a correction made on one machine is applied on an unseen task by the other's agent after a restart. | Cormac (genome), Codex (grid trust), Fable (gateway serving) |

G0 and G1 are live. G2 is designed below and builds next, and G4 on the residents passing the learning acceptance test (plan pipeline step 3).

## G2: an external session

**Measured before (the M5, build c72cfa4dc, 2026-12-23 21:36–21:57Z, `persona.engine.turn` and `engine.time`, timing fields only).** An external report-writing agent called `POST /v1/chat/completions` once per step with its whole conversation. Nine calls: every one arrived under a different engine identity, `start=Restart(Cold)`, `reused_tokens` 0. Prompt 2.0k–11.8k tokens; its own prefill 3.2–16.5 s; its own decode 0.6–1.7 s for 22–57 tokens; total 17–108 s (median ~78 s), the rest spent between its steps while the Core served residents. In one 392 s window the engine spent 249.7 s in prefill, 61.1 s in decode and 81.6 s switching.

**Why nothing is reused today.** `session::session_of` derives an id from the system prompt and first user message and keys the capture by it. The opt-in header `x-continuum-session: on` copies it to `request.persona_id`. Since 2026-12-01 the engine continues a stream only for a request that names both a persona and a room (`llamacpp_adapter/turn_stream.rs`), and the gateway names no room, so every gateway call is admitted as a one-off under a fresh id (`persona_scheduler/driver/intake.rs`). The header does nothing. It is deleted by this slice.

**Why it cannot be a resident's stream.** `Stream::of(persona, room)` gives every non-private room the persona's own context. A session made into a room would share one context with every other session of that caller; a session made into a persona would be a resident nobody chose, eligible for a resident's learning, tenure and suspension.

### The identity

One fact, made once at the gateway and carried to the engine as a type:

```
ExternalSession { principal: Principal, session: SessionId }
```

- `principal`: who is calling, from authentication. On a listener with bearer tokens, the token's subject. On the loopback listener, which has none, there is no shared "local" principal. A caller asks for a session explicitly (`x-continuum-session-mint: 1` on its first call) and the gateway answers with an unguessable capability in a response header; the caller sends it back on later calls, and the capability is the principal. The request to mint and the caller's own label are separate headers, so a label is never taken for a capability. The raw capability is never logged, written to a probe or persisted: only a digest of it names the principal, and it is valid for the lifetime of the gateway process that issued it (a restart ends it, and the next call says so). A caller that presents neither a token nor a capability is served as a one-off.
- `session`: the opaque id the caller supplies (`x-continuum-session: <id>`; `previous_response_id` on the Responses wire). Never derived from the prompt's content: two runs of the same task are two sessions unless the caller says otherwise. The old opt-in value `on` is not a label: the header's former meaning is deleted, and a caller still sending `on` with no principal is a one-off, never one session shared by every such caller.
The same label from two principals is two sessions; two labels from one principal are two sessions.

**The weights it was computed with are the driver's fact, not the gateway's.** The gateway carries only the scoped id above. The scheduler's driver composes the cache identity from it, the incarnation of the model it actually has loaded, and its existing gene signature (`driver/basis.rs`, which compares genes and keeps its sources and adapter handles private). A context computed under other weights is another identity there and is never resumed; no second basis type is made.

### In the engine

`TurnRequest.stream: Option<Stream>` becomes one enum, so a turn says what it is and no site infers it from an absent id:

```
enum TurnStream { Resident(Stream), External(ExternalKey), OneOff }
```

Every site that today reads `one_off` or `stream.is_some()` matches the enum. The rule at each:

| Site (`persona_scheduler/`) | Resident | External | OneOff |
|---|---|---|---|
| `driver/intake.rs` allocation | her stream | its own context, keyed by `ExternalKey` | fresh, dropped at end |
| `driver/intake.rs` `hosted.admitted` | yes | no | no |
| `driver/step.rs` `hosted.stepped`; `lived` and in-work learning | yes: stated positively as `Resident`, never as "not one-off" | never | never |
| `driver/ending.rs` hosted completion | yes | no | no |
| `driver.rs` `Tenure`; `driver/switch.rs` release and retire | hers | no protected tenure: ordinary eviction through the existing owners | n/a |
| `driver/intake.rs` suspend, `keep_in_work` | hers | never | never |
| `held_view.rs` held view | keyed by stream id | keyed by `ExternalKey`, a separate keyspace | none |
| journal, lesson targets, training capture | hers | none | none |

**The common prefix is an upper bound, and what was reused is measured.** The held view for an `External` key is compared with the new prompt's tokens; nothing past the first differing token is ever kept, and nothing is assumed from the session id. How much of that common prefix is actually reused is the engine's answer: a recurrent state can be rewound only to a checkpoint it holds, so a divergence may resume from an earlier checkpoint, or reread the whole prompt. Two numbers are therefore kept apart everywhere: the common prefix (what could have been reused) and the rows actually reused (what `usage` reports).

**One writer.** While a call of a session is in flight, a second call of the same session runs without the session's context: it is answered, and it neither waits on nor overwrites the first. It is still an external turn for every privacy and learning rule below; only its context is not kept.

**No seat, no pin, no protected tenure.** An external context is a block the existing owners page and evict by their ordinary rules; this design adds no priority of its own and promises no order. A turn in flight is never discarded by an eviction, on the Core or off it. Evicted, a session's next call is a cold start that says so.

**No learning.** No path from an `External` turn reaches a lesson, a journal entry or a training capture. Every call is still written to the one capture the glass box reads (`session.rs`), marked external; learning from driver traffic is G3 and G4, and is not enabled by this slice.

### What the caller sees

`usage.prompt_tokens` and `usage.prompt_tokens_details.cached_tokens` (Chat Completions; the matching fields on the other two wires) from the turn's own facts: `prompt_tokens` and `reused_tokens`. A cold call reports `cached_tokens: 0`, which is a measurement. A count the engine did not produce is omitted, never zero.

### Validators (seconds, no model loaded)

1. One principal, two sessions: two contexts; neither call changes the other's held view.
2. Two principals, the same session label: two contexts.
3. A second call of a session appends: only the tail is prefilled; the common prefix and the reused rows are both reported and here are equal.
4. A fork with a checkpoint gap: a call sharing 60% of the held prompt, where the nearest held checkpoint is at 40%. Common prefix 60%, reused rows 40%, `cached_tokens` says 40%; and with no checkpoint at or before the divergence, reused rows 0 and the whole prompt is read.
5. A call with no session id, and a call with a session id and no principal: one-offs.
6. A second call while the first is in flight: answered without the session's context, still external (no learning, no capture for training); the first's context is intact.
7. An external turn, run to its end: no lesson target, no journal entry, no training capture, no `hosted.admitted`, no tenure; under pressure the existing owner may evict its context, and a turn in flight is not discarded.
8. A request naming a persona and a room is a resident's stream exactly as before (the 12-01 privacy fixture, unchanged).
9. A minted capability: absent from every probe, log line and saved record (only its digest appears); refused after the issuing gateway restarts; and the old `x-continuum-session: on` from two callers with no principal is two one-offs.

### Live gate

The same agent loop as the measurement above, with a session id: re-prefilled tokens per step against appended tokens, time per step, and the residents' own act times in a matched window before and after.

## Crate divisions this work exposes (Joel: "if you see more crate divisions note or build them")

| Crate | State | From | Why it is its own crate |
|---|---|---|---|
| `continuum-gateway` | BUILT 10-27 | `continuum-core/src/http` (Anthropic-only endpoint deleted) | The Serving seam's door; depends only on the engine and capture. |
| `continuum-capture` | BUILT 10-27 | `continuum-cognition`: `prompt_capture`, its store and owner, `mind_room`, `fixture_dir` (1,920 lines moved with history, 38 callers) | One capture and one privacy gate below every writer (faculty, gateway) and reader (inspector, replay, Dreaming). |
| `continuum-mind-memory` | NEXT | `continuum-engine/src/inference/slots/*` plus the paging block of `turn_admission.rs` | CONTINUUM-ENGINE.md 4.1a's owner. A crate keeps every other path from reaching `holders` or the ledger again. |
| `continuum-providers` | NOTED | the AI provider module's registration in `continuum-core` | The lean `continuum-serve` and the full core must register adapters the same way, without the core. |
| `continuum-serve` (bin) | NOTED | — | G-lean: the Serving seam alone, learning opt-in. |
| `*-types` crates | NOTED | wire types shared by two crates (for example `TextGenerationRequest` and the capture records) | Grok Build's pattern (`xai-grok-config-types`): consumers depend on types, not on the engine. Cut where a reader such as `serving-replay` or the act inspector needs records without the engine. |
| `wire_tap` | NOTED | `continuum-engine/src/inference/wire_tap.rs` | The raw-stream tap is armed only by the capture lease: it may belong in `continuum-capture`, behind a trait the engine calls. |

## Measured before and after

- Per agent step: submit-to-first-token, total time, tokens re-prefilled, and tokens appended.
- Per node: residents' acts per hour with N driver sessions running. Drivers must never starve residents, and residents must never starve drivers.
- Per gene: the acceptance test above, and the same task without the gene.
