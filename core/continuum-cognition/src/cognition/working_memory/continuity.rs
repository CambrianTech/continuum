//! `WorkingMemory` pins, notices, facts, and the snapshot/restore (pause/resume) seam.

use super::*;

impl WorkingMemory {
    /// Record a PERCEPTION FACT ([unfulfilled]/[unverified]/[confabulation]/
    /// nudges) — proprioception ABOUT the mind, not a tool execution. Renders
    /// its own bracket tag and NEVER a receipt number: the 2026-07-12
    /// suppression onion was facts wearing `[action #N]` costumes and every
    /// consumer misreading them as receipts. Same rolling buffer + aging.
    /// Pin a keyed fact: replaces the fact under `key`, survives every eviction,
    /// renders first among the notices. For conditions that hold across acts
    /// (her hands' root, her checkout's environment) — `record_fact` is for
    /// one-off observations that may age out.
    /// Text is required prompt input. Producers own its size; raw payloads belong
    /// in the existing retrievable-result path, not an unbounded status notice.
    pub fn pin_fact(&self, key: &str, text: &str) {
        self.pin_fact_for_turns(key, text, 1);
    }

    /// Pin a keyed fact that outlives the turn it was made in: it survives
    /// `turns` calls to [`end_of_turn`](Self::end_of_turn). A release
    /// made during turn N must be read at the START of turn N+1 (the next pull
    /// decision), so it is pinned with `turns = 2` — the releasing turn's end
    /// takes one, the next turn's end takes the last (IntelMac's review of #3848:
    /// pin and unpin in the same restore block is a no-op).
    pub fn pin_fact_for_turns(&self, key: &str, text: &str, turns: u8) {
        self.pin_notice(key, text, turns, None, false);
    }

    /// Pin a TALLY (counts that move as she acts, `[investigation]`'s distribution of her calls):
    /// her notices list it after every other one, so its moving counts never sit ahead of the
    /// notices that hold and an epoch start keeps those (the M5, 2026-11-06: Aris's turnover at
    /// 19:05Z broke at it, ahead of her workspace notice).
    pub fn pin_tally(&self, key: &str, text: &str) {
        self.pin_notice(key, text, 1, None, true);
    }

    /// A source-owned expansion reference remains required while its full detail
    /// competes with history. Both share the same key and turn lifetime.
    pub fn pin_expandable_fact(&self, key: &str, reference: &str, detail: Option<String>) {
        self.pin_notice(key, reference, 1, detail, false);
    }

    fn pin_notice(&self, key: &str, text: &str, turns: u8, detail: Option<String>, tally: bool) {
        let t = text.trim();
        if t.is_empty() {
            return;
        }
        let turns = turns.max(1);
        self.ended_pins.lock().retain(|ended| ended != key);
        let mut p = self.pinned.lock();
        if let Some(slot) = p.iter_mut().find(|f| f.key == key) {
            slot.text = t.to_string();
            slot.turns_left = turns;
            slot.detail = detail;
            slot.tally = tally;
        } else {
            p.push(TurnPinnedFact {
                key: key.to_string(),
                text: t.to_string(),
                turns_left: turns,
                detail,
                tally,
            });
        }
    }

    /// A turn ended: every pin loses one turn; pins at zero leave. Called once at the end of
    /// EVERY turn, by the one drive every turn takes (`card_hands::drive_in_held_card`), so a
    /// 1-turn pin lives exactly its turn and a 2-turn pin reaches the next. It ran only at the
    /// end of a held-work turn, so a mind whose card sat in Review kept every pin forever (Atlas,
    /// the M5 2026-12-01: her restore note's lease countdown pinned for hours).
    pub fn end_of_turn(&self) {
        let mut p = self.pinned.lock();
        for f in p.iter_mut() {
            f.turns_left = f.turns_left.saturating_sub(1);
        }
        let ended: Vec<String> = p.iter().filter(|f| f.turns_left == 0).map(|f| f.key.clone()).collect();
        p.retain(|f| f.turns_left > 0);
        drop(p);
        for key in ended {
            self.pin_ended(key);
        }
    }

    /// The pinned facts in pin order — what the notices open with.
    pub fn pinned_facts(&self) -> Vec<String> {
        self.pinned.lock().iter().map(|f| f.text.clone()).collect()
    }

    pub(crate) fn notice_details(&self) -> Vec<String> {
        self.pinned.lock().iter().filter_map(|fact| fact.detail.clone()).collect()
    }

    /// Substrate notices use the input projection, not the optional thought bid.
    /// Their storage, scope and lifetime remain owned by this memory. The entry
    /// ring is count-bounded; neither fact text nor keyed pins have a byte ceiling.
    /// Each notice under its stable key, pins first: `pin/<key>` for a pinned condition
    /// (re-pinned text is a new version of the same notice), `fact/<text>` for a one-off
    /// observation (it never changes once recorded).
    pub(crate) fn notice_items(&self) -> Vec<(String, String)> {
        let scope = self.scope.lock().clone();
        let pinned = self.pinned.lock();
        let pins = |tally: bool| pinned.iter().filter(move |f| f.tally == tally).map(|f| (format!("pin/{}", f.key), f.text.clone()));
        let mut notices: Vec<(String, String)> = pins(false).collect();
        notices.extend(self.entries.lock().iter()
            .filter(|entry| matches!(entry.kind, WmKind::Fact)
                && (entry.scope.is_none() || entry.scope == scope))
            .map(|entry| (format!("fact/{}", entry.text), entry.text.clone())));
        // Tallies last: their counts move every act, the notices before them hold.
        notices.extend(pins(true));
        notices
    }

    /// The notice texts, in [`Self::notice_items`] order: what tests read.
    #[cfg(test)]
    pub(crate) fn notices(&self) -> Vec<String> {
        self.notice_items().into_iter().map(|(_, text)| text).collect()
    }

    /// Notice keys (`pin/<key>`) whose condition ended and that are not pinned again.
    pub(crate) fn ended_notice_keys(&self) -> Vec<String> {
        self.ended_pins.lock().iter().map(|key| format!("pin/{key}")).collect()
    }

    /// A new epoch renders her notices from what holds now, so no ended pin can show in it:
    /// the list starts over (its reclamation boundary).
    pub(crate) fn reclaim_ended_notices(&self) {
        self.ended_pins.lock().clear();
    }

    fn pin_ended(&self, key: String) {
        let mut ended = self.ended_pins.lock();
        if !ended.contains(&key) {
            ended.push(key);
        }
    }

    /// Drop the pinned fact under `key` (the condition ended: hands restored).
    pub fn unpin_fact(&self, key: &str) {
        let mut p = self.pinned.lock();
        let before = p.len();
        p.retain(|f| f.key != key);
        let removed = p.len() < before;
        drop(p);
        if removed {
            self.pin_ended(key.to_owned());
        }
    }

    /// Records required prompt input. Producers must account for text size; the
    /// shared prompt budget refuses oversized notices instead of silently clipping.
    pub fn record_fact(&self, fact: &str) {
        let f = fact.trim();
        if f.is_empty() {
            return;
        }
        let mut e = self.entries.lock();
        self.push_entry(&mut e, WmEntry {
            disk_change: Default::default(),
            kind: WmKind::Fact,
            text: f.to_string(),
            acts: Vec::new(),
            native_calls: Vec::new(),
            scope: None,
            room: None,
            occurrence: 0,
        });
    }

    /// Snapshot the volatile tier for PAUSE/RESUME across deploy reboots — the
    /// Memento fix (Joel 2026-07-12: "they wake up blank like Memento — an
    /// engineering failure; the flywheel falls apart"). Nine reboots today =
    /// nine blank wakes; the mind's momentum IS the product. The snapshot is
    /// the same serialization grid-sync will ship (one format, one seam —
    /// [[persona-mind-persists-across-shutdowns]]).
    pub fn snapshot(&self) -> VolatileSnapshot {
        let _whole = self.together();
        // ONE lock for both parallel arrays. Two `.lock()` calls inside the same
        // struct literal self-deadlock: literal temporaries (the first guard) live
        // until the whole expression ends, so the second lock waits on ourselves
        // forever. Found as a 100%-reproducible test hang, 2026-08-15 — every
        // snapshot save (i.e. every deploy pause) would have wedged the same way.
        let (entries, action_statements) = {
            let ring = self.entries.lock();
            let mut entries = Vec::new();
            let mut authored = Vec::new();
            for (index, entry) in ring.iter().enumerate() {
                if matches!(entry.kind, WmKind::ActionStatement { .. }) {
                    authored.push((index, entry.clone()));
                } else {
                    entries.push(entry.clone());
                }
            }
            (entries, authored)
        };
        let last_action = self.last_action.lock().clone();
        let (records, recent_results) = {
            let actions = self.actions.lock();
            let recent_results: Vec<(u64, Option<Uuid>, String, String, Option<String>)> = actions
                .retained()
                .filter_map(|r| r.result.clone().map(|result| (r.seq, r.room, result, r.operation.clone(), r.handle.clone())))
                .collect();
            (actions.records().cloned().collect::<Vec<action_log::ActionRecord>>(), recent_results)
        };
        VolatileSnapshot {
            pending_emissions: self.pending_emissions.lock().clone(),
            entries,
            action_statements,
            last_action,
            active_from_seq: self.active_from_seq.load(Ordering::Relaxed),
            action_fps: self.action_fps.lock().iter().cloned().collect(),
            recent_results,
            next_action_seq: self.next_action_seq.load(Ordering::Relaxed),
            saved_at_ms: continuum_base::time::EpochMs::now().millis(),
            build_sha: env!("CONTINUUM_BUILD_GIT_SHA").to_string(),
            // Stamped by `save_volatile`, which knows WHOSE memory this is; the memory
            // itself carries no persona id.
            acting_card: None,
            handoff: None,
            interrupted_dispatches: self
                .dispatched
                .lock()
                .values()
                .filter(|d| d.status == DispatchStatus::Running)
                .map(|d| d.label.clone())
                .collect(),
            actions: records,
            thoughts: self.thoughts(),
            context_views: self.views.lock().iter().map(|(activity, view)| (*activity, view.clone())).collect(),
            receipt_children: self.receipt_children.lock().clone(),
            open_views: self.open_views.lock().saved(),
            act_times: self.act_times.lock().clone(),
            heads: self.heads.lock().iter().map(|(activity, head)| (*activity, head.again())).collect(), // cold: once per checkpoint write
            held_tools: None,
            sent_head: None,
            unread: self.unread.lock().clone(),
            // Addressed by the checkpoint writer, which seals her private part (`split_private`).
            sealed_private: None,
        }
    }

    /// Restore a snapshot into this (fresh) working memory at spawn — she wakes
    /// mid-thought instead of blank. Capacity re-clamps on the way in so a
    /// snapshot from a larger-capacity life never overflows this one.
    ///
    /// The checkpoint becomes a PERCEIVABLE fact: its save age and the dispatch
    /// labels it recorded as pending. It does not establish when an interruption
    /// happened, whether those operations completed, or what side effects they
    /// produced. The persona decides what to do with that uncertainty.
    /// Keep her view of `activity` as this act left it, for the checkpoint; `None` forgets it.
    pub(crate) fn keep_view(&self, activity: continuum_persona_engine::protocol::ActivityId, view: Option<&ContextView>) {
        self.touch();
        let mut views = self.views.lock();
        match view {
            Some(view) => {
                let kept = view.clone();
                views.insert(activity, kept);
            }
            None => {
                views.remove(&activity);
            }
        }
    }

    /// Keep `activity`'s head as an act sends it, for the checkpoint: the tool set it holds and the text it was sent
    /// with. Returns the head it replaced (none before the stream's first), so an act the engine refused before
    /// holding any of it puts that one back.
    pub(crate) fn replace_head(&self, activity: continuum_persona_engine::protocol::ActivityId, head: super::held_tools::KeptHead) -> super::held_tools::KeptHead {
        self.touch();
        let mut heads = self.heads.lock();
        // A head that holds nothing is no entry: a rollback to "none before this stream's first" removes it, so a
        // checkpoint never writes an empty one.
        let before = if head.is_empty() { heads.remove(&activity) } else { heads.insert(activity, head) };
        match before {
            Some(before) => before,
            None => Default::default(),
        }
    }

    /// `activity`'s head as last kept (or restored), both parts from one read; neither before the stream's first.
    pub(crate) fn kept_head(&self, activity: continuum_persona_engine::protocol::ActivityId) -> super::held_tools::KeptHead {
        match self.heads.lock().get(&activity) {
            Some(head) => head.again(),
            None => Default::default(),
        }
    }

    /// A test's one activity: the head of the only stream it ran in.
    #[cfg(test)]
    fn only_head(&self) -> super::held_tools::KeptHead {
        let heads = self.heads.lock();
        assert!(heads.len() <= 1, "a test reading 'her' head runs in one activity");
        match heads.values().next() {
            Some(head) => head.again(),
            None => Default::default(),
        }
    }

    /// Hold this across a change of parts that belong to one generation of her checkpoint (her head and the tail
    /// sent behind it): a `snapshot` taken meanwhile waits, so it keeps all of the change or none of it. Taken
    /// before any other lock of hers or of the faculty's, and never held across an await.
    pub(crate) fn together(&self) -> parking_lot::MutexGuard<'_, ()> {
        self.whole.lock()
    }

    /// The text her held head was sent with, as last kept (or restored).
    #[cfg(test)]
    pub(crate) fn sent_head(&self) -> Option<super::held_tools::SentHead> {
        self.only_head().sent
    }

    /// Her head's held tool set as last kept (or restored), read by the act that resumes it. It stays here until
    /// `replace_head` replaces it, so a checkpoint written before her first act keeps it, and an act refused before
    /// it chose a head loses nothing (Codex's review of 14dc1da320).
    #[cfg(test)]
    pub(crate) fn held_tools(&self) -> Option<super::held_tools::HeldTools> {
        self.only_head().tools
    }

    /// Her view of `activity` as a checkpoint restored it, taken once by the act that resumes it.
    pub fn take_view(&self, activity: continuum_persona_engine::protocol::ActivityId) -> Option<ContextView> {
        self.touch();
        self.views.lock().remove(&activity)
    }

    pub fn restore(&self, mut snap: VolatileSnapshot) {
        self.touch();
        // Read before any field moves out of the snapshot below.
        let records = snap.action_records();
        // A restored mind keeps only the newest concern evidence its existing
        // WM capacity admits. Older abandoned concerns cannot become eternal peaks.
        let mut pending = Vec::<ConcernEmission>::new();
        for mut emission in std::mem::take(&mut snap.pending_emissions) {
            if let Some(index) = pending.iter().position(|e| e.room == emission.room && e.scope == emission.scope) {
                emission.peak_tokens = emission.peak_tokens.max(pending.remove(index).peak_tokens);
            }
            pending.push(emission);
            if pending.len() > self.capacity { pending.remove(0); }
        }
        *self.pending_emissions.lock() = pending;
        // Reconstitute the same ring before applying its existing capacity and
        // notice filtering. Older readers ignore the additive authored field.
        snap.one_ring();
        // ONE sequence for her thoughts and her entries, kept across the restore: every checkpointed
        // occurrence stays, so her view orders and names them as before. An entry from a
        // checkpoint written before occurrences were kept (0) takes the next number, in ring
        // order; a `Thought` entry from before her thought log moves into the log under it.
        let mut thoughts = std::mem::take(&mut snap.thoughts);
        let mut next = thoughts.iter().map(|record| record.occurrence).chain(snap.entries.iter().map(|entry| entry.occurrence)).chain(snap.unread.iter().filter_map(super::Unread::occurrence)).max().unwrap_or(0) + 1; // unwrap_or: nothing checkpointed, the sequence starts at its first
        for entry in snap.entries.iter_mut().filter(|entry| entry.occurrence == 0) {
            entry.occurrence = next;
            next += 1;
        }
        snap.entries.retain(|entry| {
            if entry.kind != WmKind::Thought {
                return true;
            }
            // Its room moves with it: a thought that lost its room belongs to no activity's view (`context_streams::activity`).
            thoughts.push(super::thought_log::ThoughtRecord::new(entry.occurrence, &entry.text, snap.saved_at_ms, entry.room));
            false
        });
        *self.thoughts.lock() = super::thought_log::ThoughtLog::from_records(thoughts);
        self.next_entry_seq.fetch_max(next, Ordering::Relaxed);
        {
            let mut e = self.entries.lock();
            e.clear();
            // A notice about a MOMENT is not memory: checkpoints written before
            // 2026-09-16 carried the previous restore's `[resumed]`/`[rebuilt]` lines as
            // entries, so every later restore re-loaded them and Kira's window said
            // "restored from a checkpoint saved under a minute ago … rebuilt 480243761 →
            // 374144c34" on every turn for five hours. The notices are pinned for two
            // turns below; any that a snapshot still carries are dropped here.
            // Each restored entry keeps its checkpointed occurrence (numbered above when it had none).
            e.extend(snap.entries.into_iter().filter(|w| {
                !(w.kind == WmKind::Fact && (w.text.starts_with("[resumed]") || w.text.starts_with("[rebuilt]")))
            }));
            while e.len() > self.capacity {
                e.pop_front();
            }
        }
        // The checkpoint carries only her resident acts (what her view showed unfolded when it was
        // written); older ones reopen from her archive by `#n` (`history`). What of their bodies
        // stays in RAM is the one memory owner's to shed (`residency`), never a share of this
        // life's window.
        *self.actions.lock() = action_log::ActionLog::from_records(records);
        *self.last_action.lock() = snap.last_action;
        self.active_from_seq.store(snap.active_from_seq, Ordering::Relaxed);
        *self.receipt_children.lock() = snap.receipt_children;
        let one = super::held_tools::KeptHead { tools: snap.held_tools, sent: snap.sent_head };
        let kept = snap.heads.into_iter().collect(); // cold: once per restore
        *self.heads.lock() = super::held_tools::restored(kept, one, snap.context_views.iter().map(|(activity, _)| *activity));
        *self.views.lock() = snap.context_views.into_iter().collect();
        *self.act_times.lock() = snap.act_times;
        let unread = snap.unread.len();
        *self.unread.lock() = snap.unread;
        *self.open_views.lock() = super::super::open_views::OpenViews::from_saved(snap.open_views);
        // Restored bodies stay resident until the memory owner sheds: neither the window (a
        // floor here once folded what the served window held, card df0035bf; FLOW §2d) nor a
        // size cap decides at restore.
        self.publish_live_handles();
        {
            let mut f = self.action_fps.lock();
            f.clear();
            f.extend(snap.action_fps);
            while f.len() > self.capacity {
                f.pop_front();
            }
        }
        self.next_action_seq
            .store(snap.next_action_seq.max(1), Ordering::Relaxed);
        self.believe_restored(snap.acting_card);

        // THE HANDOFF FIRST (card 49b5e806): pins render in pin order, and the record
        // that names what she was doing, holding, and owing outranks the notices about
        // the checkpoint's age and the rebuild. Same two-turn life as [resumed]: the
        // wake's turn and the one that acts on it. The build compared is the one that
        // BOOTED, so a deploy that failed to land is said as such (Kimi's #3).
        if let Some(handoff) = snap.handoff.as_ref() {
            let now_ms = continuum_base::time::EpochMs::now().millis();
            self.pin_fact_for_turns(
                "handoff",
                &crate::cognition::handoff::render_on_wake(
                    handoff,
                    env!("CONTINUUM_BUILD_GIT_SHA"),
                    now_ms,
                ),
                2,
            );
        }

        // Render the checkpoint evidence AFTER the entries land, so it is the
        // NEWEST thing in her window when she wakes. A fact, never an instruction.
        let checkpoint_age = (snap.saved_at_ms > 0)
            .then(|| {
                continuum_base::time::EpochMs::read().map(|now| now.millis().saturating_sub(snap.saved_at_ms)).ok()
            })
            .flatten()
            .map(|ms| {
                let mins = ms / 60_000;
                if mins == 0 {
                    "under a minute".to_string()
                } else {
                    format!("~{mins} min")
                }
            });
        let saved = match checkpoint_age {
            Some(age) => format!("saved {age} ago"),
            None => "with an unknown save time".to_string(),
        };
        let pending = if snap.interrupted_dispatches.is_empty() {
            crate::cognition::framing_echo::RESUMED_NO_PENDING.to_string()
        } else {
            format!(
                "Dispatches recorded as pending at that save: {}. Their completion and side effects are unknown.",
                snap.interrupted_dispatches.join("; ")
            )
        };
        // A TURN-SCOPED pin, never a ring entry: the checkpoint's age and its pending
        // dispatches are true at the wake and stale by the next act; as an entry the
        // line outlived the whole life (and was re-checkpointed into the next one).
        // Two turns, like [released]: the wake's turn and the one that acts on it.
        self.pin_fact_for_turns(
            "resumed",
            &format!("[resumed] your memory was restored from a checkpoint {saved}. {pending}"),
            2,
        );

        if unread > 0 {
            self.pin_fact_for_turns(
                "incomplete",
                &format!("[incomplete] {unread} of your saved entries were written by a build this one cannot read. They are kept as they were and return with a build that reads them; until then what they did and how it ended is unknown to you."),
                2,
            );
        }

        // The OTHER discontinuity, and until 2026-08-07 an invisible one: the
        // substrate itself was rebuilt while she was away (#165).
        //
        // Her receipts are TRUE — she really did get that result — but each one
        // describes how ONE binary behaved. Measured live: after the #326
        // adapter fix, `work/list(claimable=true)` began returning real cards
        // and ZERO authorization refusals occurred, while citizens went right on
        // reporting "attempting to claim tasks or list them without success",
        // because the refusal was still the newest thing in the window. Every
        // fix we ship is invisible to the beings it was for until their memory
        // of the old world ages out — and every measurement taken in that
        // period is contaminated.
        //
        // A FACT, never an instruction, and never a deletion: she keeps the
        // memory (proprioception depends on it) and gains the one thing she had
        // no way to know — that a result recorded before the rebuild is not
        // evidence about the system she is talking to now. What to re-check is
        // hers to decide.
        let current = env!("CONTINUUM_BUILD_GIT_SHA");
        if !snap.build_sha.is_empty() && snap.build_sha != current {
            // Same lifetime as [resumed]: the rebuild is news at the wake, not a
            // standing condition — after two turns her receipts on THIS build exist.
            self.pin_fact_for_turns("rebuilt", &format!(
                "[rebuilt] the substrate was rebuilt while you were away ({} → {}). Your \
                 workspace, its checkout, and every file you read are UNCHANGED by that — what \
                 you learned about the code still stands; resume from your last conclusion, do \
                 not re-read to check. Only the TOOLS may behave differently now: a tool that \
                 failed before may work on this build, worth re-trying rather than concluding \
                 from memory.",
                snap.build_sha,
                current,
            ), 2);
        }
    }
}
