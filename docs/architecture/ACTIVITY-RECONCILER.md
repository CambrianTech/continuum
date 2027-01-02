# The Activity Reconciler — startup and resume without a hand

*2026-09-05. Joel: "Startups and resume still really disorganized and falls apart without
intervention. What is missing from our designs WITHOUT losing organic behavior?"*

## The diagnosis

An activity (a benchmark round is one) has no owner for its consistency. Its truth is
spread across the round tracker file, the board's cards and claims, the run room's
membership, the staged checkouts, and each citizen's process memory. Nothing reconciles
them, so every seam (a reboot, a pause, a lapsed claim, a re-dispatch) needs a human to
repair the world by hand. Measured on 2026-09-04/05 in one team round:

| Seam | What broke | Hand that fixed it |
|---|---|---|
| reboot | run room kept ONE member for 30 min; ten citizens held nothing and pulled nothing | `benchmark/dispatch --room <run room> --limit 0` re-seated the roster |
| pause | old round's twelve held cards blocked every pull (WIP=1) | `work/state open` ×10, once the verb could follow a card to its room |
| lapse | claims lapsed under working holders; 32 pulls / 32 re-stagings in 15 min | none possible by hand — fixed in the pump |
| dispatch | cards claimed faster than lanes could serve them | reopen seven cards by hand |

The organic loop (pull → work → done → review) was never the problem. The world under it
was inconsistent, and nobody owned repairing it.

## The rules (in build order)

1. **A reconciler per activity, not a resume script.** Desired state = the recipe + the
   board (cards, roles, "one measured round at a time"). An idempotent desired-vs-actual
   pass runs on a cadence — the hosting reconciler already does this for lanes — and repairs
   the WORLD only: stages a missing checkout, lapses a dead claim, re-seats a resident,
   re-publishes an unreceipted doctrine, pauses a competing round. It never tells a citizen
   what to think, so behaviour stays organic.
   *Shipped:* `reseat_working_rounds` on every resume pass (`modules/benchmark_resume.rs`);
   re-fire is the detached driver's compensation only.
2. **Liveness tied to acts, not timers.** A claim's heartbeat is her loop being alive and
   thinking — a work turn, a self-cycle, a lane wait — never "a room message within one
   lease". A working citizen keeps her card; a stuck one loses it; she or a peer pulls it
   again.
   *Shipped:* the cognition pulse counts self-cycles; renewals every `TTL/6`; the pump
   re-claims her own lapsed hold when she holds nothing live (`persona.claim.recovered`).
3. **Perception continuity instead of process continuity.** Where she stands and what she
   was doing is substrate state, not process memory: her own newest thoughts on the held
   card lead the work turn; receipts carry the acting root and only same-root receipts are
   perceived; the workspace map renders the acting root.
   *Shipped:* `persona/work_burst.rs`, `WorkingMemory::set_scope`, `acting_root_of`.
4. **Receipts for every signal.** Heard-by was the first. Kickoffs, doctrine, directed
   lines, review requests each get a receipt, and the reconciler re-sends until receipted.
5. **One admission predicate per consumer.** A wake signal is derived from the consumer's
   own admission function (`directed_pending` signals only lines that decode as a turn).
6. **Readiness gates for the room plane.** Lanes have `await_ready`; rooms need the same:
   subscribe, prime, seat — then serve.
7. **Every operator verb addressable by id.** `work/state`, `work/release`, `work/claim`
   follow a card to its room, node-wide through the round tracker. Any resume that needs a
   human to `room/join` first is a design defect.

8. **Planes, not deserialization.** A citizen's line carries its class at its head — `💭`
   thought, `⚙` act receipt (`cognition/presence_glyph.rs`, the one vocabulary) — and every reader
   sniffs the class before it reads the body. While she holds work: her digest carries the
   MESSAGE plane only (human/agent lines, citizens' real speech; no presence lines, hers
   included), a line is a wake only if a human wrote it or it names her (agent status traffic is
   perception, not a trigger), and her receipts radiate into the held card's run room, not the
   room whose line triggered the turn. Measured 2026-09-04 before the cut: ten holders, 8 work
   turns an hour — every agent status line in #academy woke all twelve for a 265 s message turn.
   *Shipped:* PR 3698 (`airc_source::collapse_work_receipts(working)`, `turn_is_directed`,
   `acting_card_of` → `room_for_card`). Next: presence-class traffic on its own channel class so
   the message plane never carries it.

9. **A hold nobody holds returns to the deck.** A card in `Claimed`/`InProgress` with
   `owner: None`, or a lapsed claim whose owner is not resident and who left no artifact, is
   held by no one — and nothing else can offer it again: `claimable_now` takes an unclaimed
   card only when it is `Open`, the pull reads that, and the grade sweep skipped owner-less
   cards outright. Measured 2026-09-11: five citizens on five warm lanes, ~55 acts and ~10
   writes an hour, **zero card transitions in six hours** — three cards sat `in_progress`
   with no owner for days after the roster went 12→5, the deck held one Open card grid-wide,
   and four citizens spent 3-minute lanes running tests in stale checkouts with nothing held.
   The sweep now returns such a card to `Open` with a probe (`benchmark_grade.sweep_reopened`)
   and a provenance line in the run room; a resident owner's lapsed hold stays hers (rule 2).
   *Shipped:* `modules/benchmark_grade.rs::sweep_verdict` — one typed decision
   (`Leave | Close | Reopen`) replacing the bool, truth-tabled.

10. **The workspace moves with the mind — by git.** Joel, 2026-09-20: "the workspace
    somehow has to transfer. Should work: just commit to git and push. That is what git is
    for." A card's checkout is a git worktree on the card's branch (`<short id>/<slug>`,
    `card_staging::card_branch`, the same name on every node). At the end of every turn
    her hands were rooted at a card, the act's work is WIP-committed (plumbing, no hooks)
    and pushed to `origin`; a push that fails is a named outcome, never the turn's. A seat
    change between machines is DEFERRED while a turn is in flight or a checkout she acted
    in holds unpushed work. Publication and placement compare against the exact card
    branch on origin: a commit on another remote branch is not delivery, and a missing
    card branch still needs publishing. When the card is staged on a node — a re-claim after it
    changed hands, a fresh worktree cut from that node's clone — the branch is fetched and
    reconciled before her first turn. A same-branch local successor (or edits atop the
    fetched tip) stays in place when origin adds no commits, with a
    `local_work_preserved` receipt; re-claiming does not undo unpublished work.
    A genuinely diverged local checkout is kept whole under `refs/continuum/stranded/<branch>-<ts>`, the remote wins, and the receipt
    says so. Probes: `workspace.push`, `placement.move.deferred_unpushed`,
    `workspace.transfer`.
    **A push is a transfer only when the other node can read its target** (Cormac's
    condition on #4278): a staged SWE-bench copy's `origin` is this node's OWN local
    mirror, so a push there would report `ok` into a repository no other node has heard of
    — blocker cleared, mind moved, work stranded under a receipt saying carried. Every
    origin is classified first (`is_transfer_target`, pure): a filesystem path, `file://`
    or a Windows drive is never a transfer target, is never pushed or committed into, and
    keeps `has_unpushed_work` TRUE so the move defers and she is pinned. Not carried at
    all (and pinning nobody): a detached checkout — a benchmark copy is graded on the node
    that staged it.
    *Shipped:* `persona/workspace_transfer.rs` (card 73eefbbb).

11. **A run's record admits exactly who holds its seats — one pass, run by its keeper.**
    A run that keeps a signed record (`continuum-workspec`; `code/record/append`) seats a
    worker by two facts that must agree: she holds the seat's work card on the board, and
    the record carries the keeper's vouch for her key, given for that card and that claim
    (`vouched.body.work = { card, claim }`). The writer already refuses an entry whose vouch
    was given for other held work (#6812); this rule is who writes and withdraws those
    vouches for a run continuum keeps. *Built so far (card d1ae5a0e): the pass as a difference (`continuum-workspec` `keeper`) and its write under the record's lock (`continuum-kernel` `identity/record_keep.rs`). Not built: the board reader, the proven key offer, the run's seat entity and the events that run a pass.*

    - **One idempotent pass per kept run, never a handler per card event.** Desired: for
      each seat card of the run, the live holder and her claim id, read from the board.
      Actual: the standing vouches that name work, folded from the record
      (`Admission`). The pass writes the difference, as the keeper, under the record's
      lock: first `withdrew` for every standing vouch whose claim is no longer the live one
      on its card, then `vouched` for every live holding that has none. A card claimed,
      released, lapsed or taken over, a key arriving, and the keeper's own start are
      triggers for the same pass, so a duplicate event, a delayed release and a restart
      are one case and converge. An event that arrives while a pass runs asks for one
      more pass; it is never applied on its own.
    - **Withdraw before grant; convergent, never atomic.** The board and the record are two
      stores and no step spans both (Codex on #6813: reading the board's revision again
      before the write cannot make the two one step, and a claim that lapses by time alone
      changes no revision). So the pass asks the board once, while it holds the record's
      lock, writes the withdrawals and then the grants, and is run again at the next event.
      What keeps a stale vouch from carrying anything in between is the worker's own write:
      her entry asks what she holds at the moment it is written, under the record's lock
      (`record_append::Standing::Holder`), and a claim released, lapsed or taken over
      refuses it with the record unchanged. A restart between the withdrawals and the
      grants leaves a record that admits fewer writers than it should, never more, and the
      next pass completes it.
    - **A vouch stands only for the whole of what it was given for:** the seat, the card,
      the claim and the proven key. One that differs in any of them is withdrawn and the
      holder vouched again as she stands now, so a key changed under the same claim is a
      withdrawal and a grant. No vouch is carried forward from an earlier claim.
    - **A board that cannot be read is unknown, never vacant.** The pass writes nothing:
      it neither withdraws a seated worker nor vouches from a stale snapshot.
    - **The key is bound to the authenticated holder.** A vouch names the public key of
      the identity the board says holds the card. The key reaches the keeper as a typed
      value from that identity's own node (her `RecordSigner`'s public half, what
      `code/record/key` returns), with proof she holds its private half: a signature over
      the run, card and claim it is offered for. A key in a chat line or a card's text is
      not a key. A holder with no proven key gets no vouch and stays a holder; the pass
      reports her as unseated with that reason.
    - **The keeper holds no seat.** A key that keeps a run is never vouched into it: a
      seat card held by the keeper's own identity is reported, and no vouch is written.
    - **Which cards are a run's seats is the keeper's typed record** (an ORM entity: run,
      record location, card, seat), written when the keeper opens the run. Nothing is read
      from a card's title or body.
    - **An outside keeper runs this rule on its own side.** For a run another system
      keeps, continuum writes no vouch: the resident's key and her claim are offered to
      that keeper, and her entries wait on its vouch.

    Validators before the live receipt (seconds, no residents): the same holder claiming
    again (old vouch withdrawn, new one granted, one pass); a stale board snapshot (nothing
    written); a holder with no key (no vouch, reported); a stop between withdraw and grant
    (next pass completes, no entry admitted in between); the same event delivered twice
    (one pass's worth of entries). Live: a resident claims a seat card, appends through
    help, releases, and her next append is refused (card b3e1d897).

## Concurrency the reconciler enforces

- **WIP = lanes, board-true.** The roster holds no more claimed/in-progress cards than the
  server has lanes (`persona/work_pull.rs`). Review cards do not count: a `done` frees the
  slot its review needs. Idle citizens take no lane for ambient deliberation while the pull
  is deferred — they watch the board.
- **One measured round at a time.** Arms starve each other at WIP = lanes; the recipe
  declares concurrency and the reconciler pauses competitors.

## How to verify (the numbers, not the build)

- Core startup to "citizens hearing": an operator line sent six minutes after boot is
  admitted by every citizen (first at ~8 s). Probes: `persona.inbound.raw_event`,
  `persona.turn.start`, `persona.inbound.catch_up_rooms`.
- A round resumes with zero hands after a reboot: `bench.round.reseated` (or silence when
  everyone is already seated), no `bench.round.pulled` storm, no `persona.claim.recovered`
  storm.
- A work turn's request offers her HANDS: `ai.request.tool_surface` reads `tools_n` ≈ a dozen on
  work turns (37 = the whole registry, 0 = her hands are muted — the 2026-09-04 regression, where
  13/13 work turns "passed" in 45 min because the filter matched wire-dialect names).
- Work turns per holder per hour ≫ 1, and `persona.turn.work` decisions are `spoke`/acted, not
  all `passed`.
- Diffs per checkout over time — the only number that is a solve.
