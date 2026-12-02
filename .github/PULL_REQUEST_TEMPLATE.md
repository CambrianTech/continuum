## What it does for the minds

<!-- One or two sentences: how this serves persistent, multi-activity citizens, and which line of the plan it advances
(CLAUDE.md, "THE PLAN"). A reviewer refuses a PR that cannot say. -->

## Shape (answer each; a reviewer refuses a blank or "n/a" without a reason)

Read first: `docs/architecture/DEVELOPMENT-DOCTRINE.md`, `docs/architecture/SAGE.md`, and the chapter of
`docs/architecture/CONTINUUM-ENGINE.md` for the area you touch.

- **Objects.** Which object owns each new piece of state, and which file it lives in? Name the parent (the trait or
  base) its leaves implement, and what each leaf adds beyond the shared logic.
- **SAGE components and events.** Each new concern is a `Component`. List its stimuli (topics it hears), its outputs
  (topics or keyed state it publishes), and its need. A hand-spawned task, thread, interval or sleep is refused, and
  the `spawned_workers` / `timer_loops` ratchets fail it.
- **Locks.** Every lock added makes a few words atomic, briefly. Name it, and show it is never held across work
  (an encode, an allocation, I/O, a device sync, an await).
- **Reused owner.** Which existing owner does this extend (the Rust SAGE owner first, then the fork's C++ SAGE
  mirror, then the domain's owner)? Name a copy of the same logic that this deletes. Logic is never written twice.
- **Defaults that carry the burden of proof.** Does it use serial steps, JSON or text for a fact, tokenizing again,
  leaving embedding space, an encode/decode round trip, a copy, a wait or a poll? For each, where is it justified in
  the code, and what shows it is not the bottleneck?
- **No constants where a measurement exists.** Each threshold, bound or rate: the measurement it is derived from, or
  the expression or learned policy that sets it. A hard limit standing in for a cost is refused.

## Proof

- **Offline.** The validator, replay or simulation that ran, and its numbers before and after.
- **Deployed.** The node, the running build SHA (`continuum ping`), and the time.
- **Live window.** A fixed window against a named baseline build: acts or turns, turn p50/p90, swaps, re-prefilled
  vs appended tokens, memory, plus this change's own number.
- **Residents.** What they noticed, asked on airc in their rooms (never graded where they read).

## Removed

Lines and files deleted, the duplicate migrated, and the old path that no longer exists.
