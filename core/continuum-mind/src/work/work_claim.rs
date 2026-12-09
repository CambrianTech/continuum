use super::*;

#[async_trait]
impl ActionCommand for WorkClaim {
    const NAME: &'static str = "work/claim";
    const NATIVE: bool = true; // core room workflow — claiming shared-board work as yourself
                               // AiSafe since 2026-07-10: claiming/working a card AS YOURSELF is the
                               // self-scoped cooperative act the shared board exists for. It was
                               // Privileged, so every persona claim all day was structurally impossible —
                               // narrated claims, then Atlas's honest real attempt bounced off the gate
                               // ("I don't have access to work/claim") while the board, the room, and the
                               // operators all urged them to claim. The lifecycle verbs (claim/release/
                               // state/heartbeat) act only on the caller's own identity + lease;
                               // work/create (board curation) stays Privileged.
    const ACCESS: AccessLevel = AccessLevel::AiSafe;
    const DESCRIPTION: &'static str =
        "Claim a work card on the shared airc board as yourself, so others see you own it. \
         Pass the card_id from the board. Returns a claim_id.";
    type Params = WorkClaimParams;
    type Output = WorkClaimResult;

    async fn run(&self, ctx: &Ctx, p: WorkClaimParams) -> Result<WorkClaimResult, CommandError> {
        let airc = persona_airc(&self.registry, ctx, "work commands")?;
        let card_id = resolve_card_id(&airc, &p.card_id).await?;
        // AIRC normally resumes the same owner's claim as Ok(existing_id).
        // Capture that identity before claiming: a resume must not transfer an
        // existing checkout as if ownership had just changed.
        let previous_claim = card_in_subscribed_rooms(&airc, card_id)
            .await
            .filter(|(_, card)| card.owner == Some(airc.peer_id()))
            .and_then(|(_, card)| card.claim_id);
        // A card whose instance this box cannot grade is refused at the VERB
        // (`swe_verdict_sweep::standing_refusal_for_card`): a message-turn claim by id took
        // requests-1766 anyway (Atlas, 2026-09-13, an hour of lane on work no grade could score).
        if let Ok(board) = airc
            .work_board_complete(airc_lib::WORK_BOARD_PROJECTION_PAGE_SIZE)
            .await
        {
            let board = board.snapshot();
            if let Some(card) = board.cards.iter().find(|c| c.card_id == card_id) {
                if let Some((instance, reason)) =
                    crate::cognition::swe_verdict_sweep::standing_refusal_for_card(&card.title)
                {
                    continuum_base::probe!(
                        class = "work.claim.refused_ungradeable",
                        card_id = %card_id.as_uuid(),
                        instance = %instance,
                        "claim refused: this box cannot grade the instance"
                    );
                    return Err(CommandError::Invalid(format!(
                        "card {} names {instance}, which this box cannot grade ({}). It is                          withheld from claims until the environment changes (benchmark/validate                          re-checks it); take another card, one the board lists as claimable.",
                        short8(card_id.as_uuid()),
                        reason.trim_end_matches('.')
                    )));
                }
                // THE PRECONDITION, at the mutation boundary, against the card as the board holds
                // it now (`work_preconditions::claim`, the one owner the surface reads too): any card
                // not in a settled state. Another's claim is taken over on the record by airc's
                // claim (ClaimReleased naming them, then hers). Refused, she gets the card now and
                // her moves on it, and the rejection stays in her perception past the receipt.
                let now_ms = EpochMs::now().millis();
                // A REVIEW CARD IS NEVER CLAIMED BY THE MIND WHOSE WORK IT JUDGES (card 0174211f),
                // unless her room declares `self: true`: compared as minds, never as raw ids.
                let judged =
                    crate::cognition::review_verdict::judged_submission(card, &board.cards).filter(
                        |judged| {
                            crate::cognition::review_verdict::same_mind(
                                &self.registry,
                                judged.publisher,
                                airc.peer_id(),
                            )
                        },
                    );
                if let Some(judged) = judged {
                    let policy = match card_in_subscribed_rooms(&airc, card_id).await {
                        Some((room, _)) => {
                            crate::persona::work_board::review::room_policy(&airc, &room).await
                        }
                        None => crate::persona::work_board::review::PolicyRead::Unavailable(
                            "the card's room is not one she stands in".into(),
                        ),
                    };
                    let mine = crate::cognition::review_verdict::author_may_review(
                        policy.declared(),
                        &self.registry,
                        judged,
                        airc.peer_id(),
                    )
                    .map_err(work_preconditions::Unmet::AuthorCannotReview);
                    if let Err(refusal) =
                        work_preconditions::decide(mine, card, airc.peer_id(), now_ms)
                    {
                        crate::persona::claim_rejections::record(
                            airc.peer_id().as_uuid(),
                            &p.card_id,
                            &refusal.to_string(),
                        );
                        return Err(super::refused(refusal));
                    }
                }
                match work_preconditions::decide(
                    work_preconditions::claim(card, airc.peer_id(), now_ms),
                    card,
                    airc.peer_id(),
                    now_ms,
                ) {
                    Ok(work_preconditions::ClaimRoute::Takeover { from }) => {
                        continuum_base::probe!(
                            class = "work.claim.taken_over",
                            card_id = %card_id.as_uuid(),
                            from = %from.as_uuid(),
                            "a card someone else held is taken over on the record"
                        )
                    }
                    Ok(
                        work_preconditions::ClaimRoute::Fresh
                        | work_preconditions::ClaimRoute::Resume,
                    ) => {}
                    Err(refusal) => {
                        crate::persona::claim_rejections::record(
                            airc.peer_id().as_uuid(),
                            &p.card_id,
                            &refusal.to_string(),
                        );
                        return Err(super::refused(refusal));
                    }
                }
            }
        }
        let ttl_ms = p.ttl_ms.unwrap_or(DEFAULT_CLAIM_TTL_MS); // unwrap_or: an omitted ttl_ms is the declared default lease, the param's documented meaning
        let origin = p.origin.into();
        let mut claim_attempt = airc
            .claim_work_card_with_origin(ClaimWorkCard { card_id, ttl_ms }, origin)
            .await;
        // FOLLOW THE CARD TO ITS ROOM (#328 accept-or-redirect, live 2026-08-11):
        // Atlas's very first act on her dispatched SWE card was work/claim by full
        // uuid — refused with "not in current room general; switch to the card's
        // room", because her room pointer was still on #general while the bench
        // card lived on another board. The refusal burned the act, taught her the
        // substrate was broken, and set off a 4×code/list discovery spiral that
        // ended in an empty patch. A card id is unguessable and she can only see
        // boards of rooms she is SUBSCRIBED to, so an explicit claim-by-id is
        // unambiguous intent: find which of her rooms holds the card, switch her
        // there (room = the activity — being in the card's room IS correct), and
        // claim. airc's room-scoping semantics stay untouched; this is her own
        // client doing exactly what the refusal text instructs.
        if matches!(
            claim_attempt,
            Err(airc_lib::AircError::WorkCardNotInCurrentRoom { .. })
        ) {
            if let Some(retry) = claim_following_card_room(&airc, card_id, ttl_ms, origin).await {
                claim_attempt = retry;
            }
        }
        let claim_id = match claim_attempt {
            Ok(id) => {
                crate::persona::work_board::board_index::wrote_card(&airc, card_id);
                id
            }
            Err(e) => {
                // Another's card is never a refusal (it is taken over), so a failed claim is a fault,
                // or a card she already holds. Best-effort board read; the original error stands
                // alone if the board is unreadable.
                let msg = e.to_string();
                // Set when the live holder turns out to be the caller herself.
                let mut already_yours = None;
                let caller_short = ctx
                    .caller
                    .as_ref()
                    .map(|c| short8(c.peer_id.as_uuid()))
                    .unwrap_or_else(|| "-".to_string()); // unwrap_or_else: a log label for an anonymous caller, never a decision
                if let Ok(board) = airc
                    .work_board_complete(airc_lib::WORK_BOARD_PROJECTION_PAGE_SIZE)
                    .await
                {
                    let board = board.snapshot();
                    if let Some(card) = board.cards.iter().find(|c| c.card_id == card_id) {
                        // The hold must be LIVE. `card.owner` alone is not contention:
                        // expiry never clears owner/claim_id (airc-work
                        // projection/apply.rs clears them only on release or on a NEW
                        // claim), so a card claimed once carries an owner forever. Keying
                        // off the bare field relabelled EVERY refusal — settled work,
                        // wrong-room, transport faults — as "held by peer X", and then
                        // `claim_rejections::record` below burned that fabrication into
                        // perception for ten minutes.
                        //
                        // Measured 2026-08-07: ~50 of 61 cards on #general and 4 of 12 on
                        // #k3-serving (a RETIRED subsystem-named room — do not copy the name;
                        // rooms are activities WITH LIFETIMES) carried a stale owner with a
                        // lease expired 134h+; three
                        // of the latter are in Review, where the true refusal is "settled
                        // work is not claimable". Two citizens spent the day quoting this
                        // string back — "expired leases or the cards being held by others"
                        // is THIS format string, both halves of it.
                        //
                        let now_ms = EpochMs::now().millis();
                        // ASK WHO, NOT JUST WHETHER. `holder_on_record` says whose claim is on
                        // the card; `classify_refusal` says whether that person is YOU.
                        // Without the second question this arm told Anon her own card was
                        // a stranger's (2026-08-14) — see `ClaimRefusal`.
                        let caller_uuid = ctx.caller.as_ref().map(|c| c.peer_id.as_uuid());
                        // Whose claim stands, by the claim precondition's own rule
                        // (`work_preconditions`, airc projection/apply.rs:285-300): a live lease, or a
                        // claim still on record, which the projection keeps its holder's while she is away.
                        let holder =
                            crate::cognition::work_preconditions::holder_on_record(card, now_ms)
                                .map(|o| o.as_uuid());
                        match classify_refusal(holder, caller_uuid) {
                            ClaimRefusal::AlreadyYours => already_yours = card.claim_id,
                            // Not hers: the original error stands as written.
                            ClaimRefusal::Fault => {}
                        }
                    }
                }
                // A claim you ALREADY HOLD is satisfied, not refused: the verb's goal
                // ("this citizen owns this card") is already true, so report success
                // with the live claim rather than inventing a rival. Deliberately does
                // NOT start anything: a claim starts no detached work.
                if let Some(claim_id) = already_yours {
                    if origin == airc_work::ClaimOrigin::Explicit {
                        airc.select_work_claim(card_id, claim_id)
                            .await
                            .map_err(|e| CommandError::Denied(e.to_string()))?;
                        crate::persona::work_board::board_index::wrote_card(&airc, card_id);
                    }
                    continuum_base::probe!(
                        class = "work.claim",
                        card_id = %card_id.as_uuid(),
                        claimer = %caller_short,
                        "re-claim of a card the caller already holds — satisfied, no re-dispatch"
                    );
                    record_held_claim(&airc, card_id, claim_id).await;
                    return Ok(WorkClaimResult {
                        card_id: p.card_id,
                        claim_id: claim_id.as_uuid().to_string(),
                        workspace: super::claim_workspace::for_claim(&airc, card_id, true).await,
                    });
                }
                // A rejection is WORK-STATE, not a transient tool result: the
                // raw receipt scrolls out of the persona's short window and the
                // intent narrative resurfaces as "I've claimed it" (glass-boxed
                // 2026-08-02, card 44ebaa41). Record it so her held work
                // (`persona::held_work`) keeps the fact in perception past the receipt's lifetime.
                if let Some(caller) = ctx.caller.as_ref() {
                    crate::persona::claim_rejections::record(
                        caller.peer_id.as_uuid(),
                        &p.card_id,
                        &msg,
                    );
                }
                return Err(CommandError::Internal(msg));
            }
        };
        // Ownership stands independently of provisioning. Return its outcome so the
        // caller can distinguish held-but-unbound from a usable workspace.
        record_held_claim(&airc, card_id, claim_id).await;
        let workspace =
            super::claim_workspace::for_claim(&airc, card_id, previous_claim == Some(claim_id))
                .await;
        Ok(WorkClaimResult {
            card_id: p.card_id,
            claim_id: claim_id.as_uuid().to_string(),
            workspace,
        })
    }
}
