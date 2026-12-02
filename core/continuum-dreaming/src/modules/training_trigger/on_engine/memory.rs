use super::*;

impl OnEngine {
    pub(super) fn seated(&self, key: &BucketKey) -> bool {
        self.seats.lock().values().any(|seat| seat.key == *key)
    }

    pub(super) fn key_of(&self, seat: SeatId) -> Option<BucketKey> {
        self.seats.lock().get(&seat).map(|held| held.key.clone())
    }

    /// Whether `key` is still held off on `port`: a defect while the same engine serves, an ask until it
    /// is granted. A granted ask becomes the bucket's reserve and the hold is dropped.
    pub(super) fn holds(&self, key: &BucketKey, port: &Arc<dyn LearnPort>) -> bool {
        let mut held = self.held_off.lock();
        let still = match held.get_mut(key) {
            None => return false,
            Some(HeldOff::Defect { engine }) => std::ptr::addr_eq(engine.as_ptr(), Arc::as_ptr(port)),
            Some(HeldOff::Asked { ticket }) => !self.reserve_granted(key, ticket),
        };
        if !still {
            held.remove(key);
        }
        still
    }

    /// Take `ticket`'s grant into `key`'s reserve, if it was granted.
    fn reserve_granted(&self, key: &BucketKey, ticket: &mut AskTicket) -> bool {
        let Some(granted) = ticket.granted() else { return false };
        let key = key.clone();
        self.reserves.lock().entry(key).or_default().push(granted);
        true
    }

    /// Say the pending buckets this engine does not serve the base of, when they or the served base
    /// changed since last said.
    pub(super) fn say_unserved(&self, served: &str, elsewhere: &[BucketKey]) {
        let mut said = self.unserved.lock();
        if said.as_ref().is_some_and(|(base, keys)| base == served && keys.as_slice() == elsewhere) {
            return;
        }
        if !elsewhere.is_empty() {
            let mut bases: Vec<&str> = elsewhere.iter().map(|key| key.base_model.as_str()).collect();
            bases.sort_unstable();
            bases.dedup();
            continuum_base::probe!(class = "training.on_engine.unserved_base", served = %served, buckets = elsewhere.len(), bases = ?bases,
                "pending lessons wait on a base this engine does not serve: nothing here learns them");
        }
        *said = Some((served.to_owned(), elsewhere.to_vec()));
    }

    /// Whether any bucket waits for memory.
    pub(super) fn waits_for_memory(&self) -> bool {
        self.held_off.lock().values().any(|hold| matches!(hold, HeldOff::Asked { .. }))
    }

    /// The buckets whose asks were granted and that hold no seat, their grants taken into their reserves
    /// and their holds dropped: what a release wakes. A bucket whose seat is still being let go is left
    /// to its Released ([`Self::covered`]).
    pub(super) fn freed(&self) -> Vec<BucketKey> {
        let seats = self.seats.lock();
        let mut held = self.held_off.lock();
        let mut ready = Vec::new();
        for (key, hold) in held.iter_mut() {
            if seats.values().any(|seat| seat.key == *key) {
                continue;
            }
            if let HeldOff::Asked { ticket } = hold {
                if self.reserve_granted(key, ticket) {
                    ready.push(key.clone());
                }
            }
        }
        for key in &ready {
            held.remove(key);
        }
        ready
    }

    /// Whether `key`, its seat just let go, had its ask granted (the grant taken into its reserve and
    /// the hold dropped). A release said while that seat was still being let go woke nothing for it, so
    /// its Released seats it again.
    pub(super) fn covered(&self, key: &BucketKey) -> bool {
        let mut held = self.held_off.lock();
        let covered = match held.get_mut(key) {
            Some(HeldOff::Asked { ticket }) => self.reserve_granted(key, ticket),
            _ => false,
        };
        if covered {
            held.remove(key);
        }
        covered
    }

    /// `key`'s reserve is spent or no longer wanted (its seat is seated, or let go): what is left of it
    /// goes back to the authority.
    pub(super) fn release_reserve(&self, key: &BucketKey) {
        self.reserves.lock().remove(key);
    }

    /// Hold `key` off after the authority refused `needed` bytes of `kind` for `rows`: a defect past the
    /// whole governed device, otherwise an ask for that much, which waits until it is granted (granted at
    /// once, it is the bucket's reserve and nothing is held).
    fn hold_off(&self, key: &BucketKey, port: &Arc<dyn LearnPort>, wait: Short, ask: impl FnOnce(ResourceKind, u64) -> Result<Ask, crate::resources::LeaseError>) {
        let Short { kind, needed, capacity } = wait;
        let defect = |why: &str| {
            continuum_base::probe!(class = "training.on_engine.measure_defect", persona = %key.persona_id, kind = ?kind, needed, capacity = ?capacity, why = why,
                "the engine measured more than the whole governed device holds: a measurement defect, not a wait; this bucket is not seated again on this engine");
            HeldOff::Defect { engine: Arc::downgrade(port) }
        };
        let held = match capacity {
            Some(capacity) if needed > capacity => defect("past the governed capacity"),
            _ => match ask(kind, needed) {
                Ok(Ask::Granted(granted)) => {
                    let key = key.clone();
                    self.reserves.lock().entry(key).or_default().push(granted);
                    return;
                }
                Ok(Ask::Waiting { ticket, short }) => {
                    continuum_base::probe!(class = "training.on_engine.awaiting_memory", persona = %key.persona_id, kind = ?kind, needed, short, capacity = ?capacity,
                        "short of memory: the whole seat is asked of the authority, and this bucket waits for the grant");
                    HeldOff::Asked { ticket }
                }
                Err(refused) => defect(&format!("the authority refused the ask: {refused:?}")),
            },
        };
        self.held_off.lock().insert(key.clone(), held);
    }
}

/// The rows a signature was minted from: each submission and how many examples it held. A new
/// submission or more examples in one makes it a different set.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct RowsSeen(Vec<(Uuid, usize)>);

impl RowsSeen {
    pub(super) fn of(rows: &[Arrival]) -> Self {
        Self(rows.iter().map(|row| (row.id, row.examples.len())).collect())
    }
}

/// One lease the trainer asks the authority for: `rows` for `consumer`, as part of the whole seat
/// `whole` (every row seating it again leases), which a refusal for memory waits for.
pub(super) struct Lease<'a> {
    pub(super) consumer: &'a str,
    pub(super) rows: &'a [MemoryRow],
    pub(super) whole: &'a [MemoryRow],
}

/// What the authority refused: `needed` bytes of `kind`, of the `capacity` it governs of that kind
/// (`None` when it governs none).
struct Short {
    kind: ResourceKind,
    needed: u64,
    capacity: Option<u64>,
}

/// What a seat may lease of each kind beside its `weights`: the kind's ceiling (capacity less what
/// nothing can demote and what others hold now) less them. Never capacity: on the 5090 a lesson sized
/// within the whole card asked for 29.5 GB serving held 30.7 GB of, and waited forever (Cormac,
/// 2026-11-26). A kind the authority does not govern leaves none, and weights past a byte count leave none.
pub(super) fn fit_beside(free: &Free, weights: &[MemoryRow]) -> Fit {
    let room = |kind: ResourceKind| match (free.kind(kind), leased(weights, kind)) {
        (Some(governed), Some(held)) => governed.ceiling.saturating_sub(held),
        (None, _) | (_, None) => 0,
    };
    Fit { vram: room(ResourceKind::Vram), ram: room(ResourceKind::Ram) }
}

/// What `authority` shows free now.
pub(super) fn free_now(authority: &Authority) -> Free {
    Free::of(&authority.resources.board())
}

impl TrainingTriggerState {
    /// Lease `rows` for `consumer`, carved from `key`'s reserve where it holds one. A refusal for memory
    /// asks the authority for the WHOLE seat (`whole`, every row seating it again leases) of the short
    /// kind and holds `key` until it is granted: a hold for the refused lease alone was covered by the
    /// seat's own weights freed by its release, and it was measured, loaded and refused again in a loop
    /// (the 5090, 2026-11-26: 97 Loaded, 0 Seated in four minutes); a hold that only watched what is free
    /// was never woken while serving held the device.
    pub(super) fn lease(&self, port: &Arc<dyn LearnPort>, key: &BucketKey, ask: Lease<'_>) -> Result<LeasedMemory, OnEngineError> {
        let Lease { consumer, rows, whole } = ask;
        let leased_now = {
            let reserves = self.on_engine.reserves.lock();
            let reserve = reserves.get(key).map_or(&[][..], Vec::as_slice); // map_or: no reserve is an empty one
            lease_memory_within(&self.authority, reserve, consumer, rows.iter().cloned())
        };
        leased_now.map_err(|refusal| {
            if let SeatRefusal::AwaitingMemory(TrainingWait::Capacity { kind, needed, .. }) = &refusal {
                // a kind the rows do not name, or rows past a byte count, ask for the refused lease alone
                let seat = leased(whole, *kind).map_or(*needed, |seat| seat.max(*needed));
                let whole_seat = |kind, bytes| crate::inference::training_admission::ask_training_memory(&self.authority.resources, consumer, kind, bytes);
                let capacity = free_now(&self.authority).kind(*kind).map(|governed| governed.capacity);
                self.on_engine.hold_off(key, port, Short { kind: *kind, needed: seat, capacity }, whole_seat);
            }
            OnEngineError::Lease(refusal)
        })
    }

    /// The whole seat `seat` asks for: the weights the engine measured for it, its `optimizer` and its
    /// `workspace`, every row seating it again leases.
    pub(super) fn whole_seat(&self, seat: SeatId, optimizer: &[MemoryRow], workspace: &[MemoryRow]) -> Vec<MemoryRow> {
        let seats = self.on_engine.seats.lock();
        let weights: &[MemoryRow] = match seats.get(&seat) {
            Some(held) => &held.weights,
            None => &[], // a seat already let go has no weights left to lease again
        };
        weights.iter().chain(optimizer).chain(workspace).cloned().collect()
    }
}
