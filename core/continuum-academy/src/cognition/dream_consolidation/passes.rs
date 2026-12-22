//! The dream, review and supersession passes (free functions over a reflector).

use super::*;

pub(super) async fn finish_review_boundaries(
    all: &Mutex<HashMap<Uuid, ReviewBoundaries>>,
    persona: Uuid,
    reviews: &[Uuid],
    eligible_clusters: usize,
    store: Option<&Arc<dyn ReviewBoundaryLedger>>,
) {
    if let Some(store) = store {
        if let Err(error) = store.finish(reviews, eligible_clusters).await {
            continuum_base::probe!(class = "dream.review_completion_deferred", persona = %persona, error = ?error,
                "processed boundary remains pending until its durable receipt is acknowledged");
            return;
        }
    }
    let mut all = all.lock();
    if let Some(receipts) = all.get_mut(&persona) {
        for review in reviews {
            if receipts.pending.remove(review) {
                receipts.completed.insert(*review);
                continuum_base::probe!(class = "dream.review_boundary_processed", persona = %persona,
                    acceptance = %review, eligible_clusters,
                    "eligible episode clusters processed; not a training or adoption receipt");
            }
        }
    }
}

/// Acceptance IDs captured by the pass, never IDs that arrived during it.
pub(super) struct ReviewSettlement<'a> {
    pub(super) pass: Uuid,
    pub(super) ledger: &'a Mutex<HashMap<Uuid, ReviewBoundaries>>,
    pub(super) ids: &'a [Uuid],
    pub(super) store: Option<&'a Arc<dyn ReviewBoundaryLedger>>,
}

/// Whose dream, through what, and what it marks as it goes.
pub(super) struct Dream {
    pub(super) reflector: PersonaReflector,
    pub(super) distiller: SemanticDistiller,
    pub(super) persona_id: Uuid,
    pub(super) consolidated: Arc<Mutex<HashMap<Uuid, Arc<HashSet<Uuid>>>>>,
    pub(super) reviewed: Arc<Mutex<HashMap<Uuid, HashSet<Uuid>>>>,
}

/// The inference-heavy dream pass — runs on ITS OWN tokio task, never inside
/// the governor's timeout-isolated tick (see [`DreamConsolidationRegion::consolidate`]).
/// Finished when every selected episode cluster was admitted or deduplicated; otherwise the first reason one was not.
/// The existing historian and belief-review tails are optional follow-on work;
/// their failures do not undo admitted cluster facts or claim a training result.
pub(super) async fn dream_pass(dream: Dream, clusters: Vec<Vec<Engram>>, fresh: Vec<Engram>, settlement: Option<ReviewSettlement<'_>>) -> PassEnd {
    let Dream { reflector, distiller, persona_id, consolidated, reviewed } = dream;
    if let Some(captured) = &settlement {
        for id in captured.ids {
            continuum_base::probe!(class = "dream.review_selected", persona = %persona_id,
                pass = %captured.pass, acceptance = %id, clusters = clusters.len(),
                "review selected for this pass");
        }
    }
    let mut published = 0usize;
    let mut unfinished: Option<Unfinished> = None;
    let mut historian_admitted = false;
    // A cluster larger than one generation is read in turns: what one was not shown is the next one's.
    let mut unread: Vec<&[Engram]> = clusters.iter().rev().map(Vec::as_slice).collect();
    while let Some(cluster) = unread.pop() {
        // #221 slice 2 — SUPERSESSION REVIEW: alongside the cluster, show
        // the distiller the persona's most related PRIOR beliefs (lexical
        // recall-key retrieval — mechanics; the model judges). Its verdict
        // rides the same single generation, so supersession costs zero
        // extra inference.
        let mut prior_beliefs = reflector.admission.semantic_beliefs_matching(
            &SemanticDistiller::union_recall_keys(cluster),
            BELIEF_REVIEW_BATCH,
        );
        // ROTATING WINDOW (#221 slice 2b): lexical overlap can't reach
        // beliefs that share no tokens with new experience (the stale
        // Rust-era beliefs vs python lessons, glass-boxed live). Each pass
        // therefore ALSO re-examines a few of her oldest not-yet-reviewed
        // beliefs — eventual coverage of the whole belief store, a few
        // beliefs per dream, marked reviewed once a verdict on them returned.
        let rotating: Vec<Uuid> = {
            let already: HashSet<Uuid> = {
                let seen = reviewed.lock();
                let mut set = seen.get(&persona_id).cloned().unwrap_or_default(); // JUSTIFIED: no entry for this persona yet means nothing reviewed; the empty set is the true value, not a guess.
                set.extend(prior_beliefs.iter().map(|e| e.id));
                set
            };
            let rotating = reviewable(&reflector.admission, &distiller, &already, ROTATING_REVIEW_PER_PASS);
            let ids = rotating.iter().map(|b| b.id).collect();
            prior_beliefs.extend(rotating);
            ids
        };
        // Distill the cluster into one durable fact. Fail LOUD per cluster:
        // a distillation error is logged and the cluster's episodics stay
        // un-consolidated (so a future dream retries them), never silently
        // swallowed (`[[fallbacks-are-illegal-fail-loud]]`).
        let fact = match distiller
            .distill_reviewing(LENS_CONSOLIDATOR, Some(persona_id), cluster, &prior_beliefs)
            .await
        {
            Ok(fact) => fact,
            Err(err) => {
                tracing::warn!(
                    persona = %persona_id,
                    error = %err,
                    "dream: distillation failed; leaving cluster for a future dream"
                );
                // The next cluster would meet the same missing engine or room.
                if Until::dependency(&err) {
                    return PassEnd::Incomplete(Unfinished::Undistilled(err));
                }
                unfinished.get_or_insert(Unfinished::Undistilled(err));
                continue;
            }
        };
        // Only what the generation was shown is digested or reviewed; an unshown belief waits for a later dream.
        let (shown, rest) = cluster.split_at(fact.source_ids.len());
        if let Some(captured) = &settlement {
            continuum_base::probe!(class = "dream.cluster_read", persona = %persona_id,
                pass = %captured.pass, presented = shown.len(), omitted = rest.len(),
                beliefs = fact.reviewed.len(), "observations presented before admission");
        }
        if !rest.is_empty() {
            unread.push(rest);
        }
        reviewed.lock().entry(persona_id).or_default().extend(rotating.into_iter().filter(|id| fact.reviewed.contains(id)));

        match reflector.admission.admit_reflection(semantic_engram(&fact)) {
            Ok(AdmissionDecision::Admit { .. }) => {
                published += 1;
                mark_consolidated(&consolidated, persona_id, shown);
                // Apply the model's supersession verdict (#221 slice 2):
                // the replaced beliefs drop to the salience floor NOW —
                // the new fact out-ranks them in recall immediately, and
                // the decay drain owns them from here. Applied ONLY on a
                // successful admit: if the new fact didn't land, the old
                // beliefs keep their standing (never orphan her knowledge).
                apply_supersessions(&reflector, persona_id, &fact.supersedes);
            }
            // Her memory declined the fact: nothing holds what these episodes taught.
            Ok(AdmissionDecision::Drop { reason: AdmissionDropReason::NotMemorable { .. } | AdmissionDropReason::PolicyDeniedAdmission { .. } }) => {
                unfinished.get_or_insert(Unfinished::Unadmitted);
            }
            Ok(AdmissionDecision::Drop { reason: AdmissionDropReason::Duplicate { .. } }) => {
                // Content-hash dedup already has this fact (e.g. a
                // post-restart re-distillation). Mark the sources
                // consolidated so we stop re-spending inference on them.
                mark_consolidated(&consolidated, persona_id, shown);
            }
            Ok(AdmissionDecision::Quarantine { .. }) => {
                unfinished.get_or_insert(Unfinished::Unadmitted);
                // Self-produced facts are SelfTrust and do not route through
                // the quarantine gate; reaching here is a contract change in
                // `admit_reflection`. Surface it rather than hide it.
                tracing::warn!(
                    persona = %persona_id,
                    "dream: self-reflection unexpectedly quarantined"
                );
            }
            Err(err) => {
                unfinished.get_or_insert(Unfinished::Unadmitted);
                tracing::warn!(
                    persona = %persona_id,
                    error = %err,
                    "dream: admit_reflection failed"
                );
            }
        }
    }

    // The required work is now complete. Optional history and backlog generation
    // retain this permit but cannot cause this review to be replayed on departure.
    if unfinished.is_none() {
        if let Some(captured) = settlement {
            finish_review_boundaries(captured.ledger, persona_id, captured.ids, clusters.len(), captured.store).await;
        }
    }

    // The wander pass (#145 outlier A): when the dream actually digested
    // something, the historian takes ONE look across the same fresh window
    // and leaves ONE provenance-tagged thought about the pattern in her own
    // recent history. Gated on `published > 0` so it fires at most once per
    // dreaming tick and never on already-consolidated material (the next
    // tick finds nothing fresh and sleeps) — bounded interiority, not a
    // second automaton.
    if published > 0 {
        match distiller
            .distill_with(LENS_HISTORIAN, Some(persona_id), &fresh)
            .await
        {
            Ok(thought) => {
                match reflector
                    .admission
                    .admit_reflection(thought_engram(&thought, LENS_HISTORIAN))
                {
                    Ok(AdmissionDecision::Admit { .. }) => {
                        published += 1;
                        historian_admitted = true;
                    }
                    Ok(_) => {}
                    Err(err) => {
                        tracing::warn!(
                            persona = %persona_id,
                            error = %err,
                            "wander: admit_reflection failed for historian thought"
                        );
                    }
                }
            }
            Err(err) => {
                tracing::warn!(
                    persona = %persona_id,
                    error = %err,
                    "wander: historian distillation failed; no thought this dream"
                );
            }
        }
    }

    // BUSY-DREAM review tail (#221 slice 2c'): drain one belief batch per dream
    // even when fresh material kept the dream busy — an active persona never
    // has a quiet day, and the backlog must not wait for one.
    let already: HashSet<Uuid> = reviewed
        .lock()
        .get(&persona_id)
        .cloned()
        .unwrap_or_default(); // JUSTIFIED: no entry for this persona yet means nothing reviewed; the empty set is the true value, not a guess.
    let backlog = reviewable(&reflector.admission, &distiller, &already, BELIEF_REVIEW_BATCH);
    // Optional follow-on work: its failure is named here and never undoes the facts above.
    let backlog_review = match backlog.is_empty() {
        true => "none",
        false => match review_pass(&reflector, persona_id, backlog, &reviewed).await {
            Ok(()) => "finished",
            Err(why) => why.name(),
        },
    };

    tracing::info!(
        persona = %persona_id,
        published,
        clusters = clusters.len(),
        clusters_processed = unfinished.is_none(),
        historian_admitted,
        backlog_review,
        probe_class = "persona.dream.pass_complete",
        "dream: pass ended; admitted counts and required-cluster outcome recorded"
    );
    match unfinished {
        None => PassEnd::Finished,
        Some(why) => PassEnd::Incomplete(why),
    }
}

/// Use this mind's granted budget. Only a shared lane can override its binding with a genome alias.
pub(super) fn distiller_for(reflector: &PersonaReflector) -> Option<SemanticDistiller> {
    let model = if reflector.adapter.serves_on_shared_pool() {
        let live = crate::inference::llama_server::current_serving();
        if !live.ready { return None; }
        Some(live.active_model?)
    } else {
        reflector.model.clone()
    };
    Some(SemanticDistiller::new(Arc::clone(&reflector.adapter), reflector.observation_bytes()).with_model(model))
}

/// Apply the model's supersession verdict: demote each replaced belief to the
/// salience floor (shared by both dream shapes — one consequence rule).
fn apply_supersessions(reflector: &PersonaReflector, persona_id: Uuid, superseded: &[Uuid]) {
    if superseded.is_empty() {
        return;
    }
    let now = continuum_base::time::EpochMs::now().millis();
    for id in superseded {
        reflector
            .admission
            .recall_metadata()
            .demote_to_floor(*id, now);
    }
    continuum_base::probe!(
        class = "hippocampus.supersede",
        persona = %persona_id,
        superseded = superseded.len(),
        "dream: stale beliefs demoted to the salience floor — \
         replaced by a newly consolidated fact (the plastic mind)"
    );
}

/// The REVIEW-ONLY dream pass (#221 slice 2c): re-examine a batch of her
/// oldest beliefs with no fresh material required. The distiller sees the
/// beliefs as both material and numbered supersession candidates; its verdict
/// demotes what no longer holds; the (possibly refreshed) restatement admits
/// through the normal dedup gate. Every belief LISTED to it is marked reviewed once its
/// verdict stands beside a fact she holds; beliefs are selected only if a review can list them
/// ([`reviewable`]), so the queue drains (the in-memory reviewed set resets on restart — a full
/// re-review cycle then is harmless by idempotence).
///
/// The review core, callable from BOTH dream shapes: the quiet-day pass above,
/// and the tail of every BUSY dream (an active persona always has fresh
/// material, so a quiet day never comes for her — the backlog must drain a
/// batch per dream regardless; glass-boxed 2026-07-22: Atlas chatted all
/// evening and the review-only branch never once fired).
pub(super) async fn review_pass(
    reflector: &PersonaReflector,
    persona_id: Uuid,
    beliefs: Vec<Engram>,
    reviewed: &Arc<Mutex<HashMap<Uuid, HashSet<Uuid>>>>,
) -> Result<(), Unfinished> {
    let distiller = distiller_for(reflector).ok_or(Unfinished::NoWindow)?;
    let fact = match distiller.review(LENS_REVIEWER, Some(persona_id), &beliefs).await {
        Ok(fact) => fact,
        Err(err) => {
            // INFRA never consumes the queue (the same INFRA≠FAIL doctrine,
            // applied inside her own mind): a failed distillation is a broken
            // lane, not a rendered judgment. The batch stays UNREVIEWED and
            // gets its day in court when inference is healthy. Glass-boxed
            // 2026-07-23: a thrashing lane produced 814 distill errors and the
            // old mark-regardless choice incinerated 200+ review batches
            // without judgment — the queue burned against a dead lane.
            tracing::warn!(persona = %persona_id, error = %err, "review pass: distillation failed — batch left UNREVIEWED for a healthy dream");
            return Err(Unfinished::Undistilled(err));
        }
    };
    // A verdict covers only the beliefs listed for it.
    if fact.reviewed.is_empty() {
        return Err(Unfinished::Unlisted);
    }
    // The verdict stands only beside a fact she holds: the one admitted, or the one it duplicates, which is never
    // demoted by its own restatement. Anything else leaves the batch unreviewed.
    let survivor = match reflector.admission.admit_reflection(semantic_engram(&fact)) {
        Ok(AdmissionDecision::Admit { engram, .. }) => engram.id,
        Ok(AdmissionDecision::Drop { reason: AdmissionDropReason::Duplicate { existing_engram_id } }) => existing_engram_id,
        Ok(AdmissionDecision::Drop { reason: AdmissionDropReason::NotMemorable { .. } | AdmissionDropReason::PolicyDeniedAdmission { .. } })
        | Ok(AdmissionDecision::Quarantine { .. }) => return Err(Unfinished::Unadmitted),
        Err(err) => {
            tracing::warn!(persona = %persona_id, error = %err, "review pass: admit failed");
            return Err(Unfinished::Unadmitted);
        }
    };
    let superseded: Vec<Uuid> = fact.supersedes.iter().copied().filter(|id| *id != survivor).collect();
    apply_supersessions(reflector, persona_id, &superseded);
    let (covered, superseded_n) = (fact.reviewed, superseded.len());
    reviewed.lock().entry(persona_id).or_default().extend(covered.iter().copied());
    tracing::info!(
        persona = %persona_id,
        reviewed = covered.len(),
        superseded = superseded_n,
        probe_class = "persona.dream.review_pass",
        "dream: quiet-day belief review complete"
    );
    Ok(())
}

/// Her oldest beliefs, not in `exclude`, that `distiller` can list for a verdict: up to `batch` of them. One too
/// large for any review at this window is passed over, so it never stalls the oldest-first queue.
pub(super) fn reviewable(
    admission: &AdmissionState,
    distiller: &SemanticDistiller,
    exclude: &HashSet<Uuid>,
    batch: usize,
) -> Vec<Engram> {
    let before = continuum_base::time::EpochMs::now().millis().saturating_sub(REVIEW_MIN_AGE_MS);
    admission.semantic_beliefs_oldest_where(exclude, before, batch, |belief| distiller.can_review(belief))
}

/// Episodics not yet folded into a fact for this persona.
#[cfg(test)]
pub(super) fn fresh_episodics(
    consolidated: &Arc<Mutex<HashMap<Uuid, Arc<HashSet<Uuid>>>>>,
    persona_id: Uuid,
    episodics: &[Engram],
) -> Vec<Engram> {
    let consolidated = consolidated.lock();
    let seen = consolidated.get(&persona_id);
    episodics
        .iter()
        .filter(|e| seen.map_or(true, |set| !set.contains(&e.id)))
        .cloned()
        .collect()
}

/// Record a cluster's episodics as consolidated (clustering-input dedup).
fn mark_consolidated(
    consolidated: &Arc<Mutex<HashMap<Uuid, Arc<HashSet<Uuid>>>>>,
    persona_id: Uuid,
    cluster: &[Engram],
) {
    let mut consolidated = consolidated.lock();
    let set = Arc::make_mut(consolidated.entry(persona_id).or_default());
    for e in cluster {
        set.insert(e.id);
    }
}
