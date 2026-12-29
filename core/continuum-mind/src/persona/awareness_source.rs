//! The awareness strip as a grounding source: what she perceives across ALL her
//! activities, loudest first, with her continuation and her dial (EVENT-MIND §6, the
//! strip). One `RagSource` like the roster and the doctrine, so it rides the same
//! budgeter, the same capture and the same prefix order as every other grounding.
//! Without it (found 2026-10-04 by BigMama while building the Wake consumer) the fold
//! was published on a watch nobody held: a Resume turn could not show her own note.
use std::sync::Arc;

use crate::persona::held_work::AircWorkReader;
use crate::cognition::rag_budget::{RagContext, RagDelivery, RagItem, RagSource};

use crate::cognition::faculty_ids::AWARENESS;

/// The heading the block renders under; fixed, so the prefix bytes are stable.
const HEADING: &str = "Across your activities (loudest first):";

pub struct AwarenessRagSource {
    persona_id: uuid::Uuid,
    /// Her own airc handle, for the one fact the strip needs that her region does not
    /// hold: whether she holds work. `None` when the offer cannot be computed.
    claims: Option<Arc<dyn AircWorkReader>>,
}

/// THE OFFER (BigMama, step 1b of HER-LOOP phase 2): she holds work and has written no
/// continuation, so the strip's lead line says so and names the verb. An offer in her
/// perception; the system never writes her note for her. The 2026-09-02 shape (22 cards
/// claimed, zero progress) becomes a line she can read instead of a silent stall.
pub(crate) fn offer_line(held: usize) -> String {
    format!(
        "[working] you hold {held} card{} with no note of where you are; focus/continue writes one",
        if held == 1 { "" } else { "s" }
    )
}

/// What an activity offers her that she has not opened, as one line; none when there is nothing. It states what is there and
/// the verb, and asks nothing of her.
fn unopened_line(name: &str, there: &continuum_live::media::channels::Unopened) -> Option<String> {
    let can = |names: &[Arc<str>], what: &str| (!names.is_empty()).then(|| format!("{} can be {what}", names.join(", ")));
    let parts: Vec<String> = [can(&there.voices, "heard aloud"), can(&there.cameras, "seen")].into_iter().flatten().collect();
    (!parts.is_empty()).then(|| format!("{name}: {} (activity/open, kind voice or camera)", parts.join("; ")))
}

impl AwarenessRagSource {
    pub fn new(persona_id: uuid::Uuid, claims: Option<Arc<dyn AircWorkReader>>) -> Self {
        Self { persona_id, claims }
    }

    /// Keyed lines for the turn: the offer first when it applies (her continuation leads
    /// the strip when she has one; the offer stands in its place when she has none). A
    /// key is the identity of what the line describes, so the view re-appends a line only
    /// when its activity's line changes.
    async fn lines_for_turn(&self, snapshot: &crate::persona::awareness::AwarenessSnapshot, room: Option<uuid::Uuid>) -> Vec<(String, String)> {
        // `render_lines_in` emits the continuation (if any) then one line per visible activity.
        let mut keys: Vec<String> = Vec::new();
        if snapshot.continuation.is_some() {
            keys.push("continuation".to_owned());
        }
        keys.extend(snapshot.visible().iter().map(|l| l.activity.to_string()));
        let mut lines: Vec<(String, String)> =
            keys.into_iter().zip(snapshot.render_lines_in(self.persona_id, room)).collect();
        if snapshot.continuation.is_none() {
            if let Some(reader) = &self.claims {
                match reader.active_claims().await {
                    Ok(claims) if !claims.is_empty() => lines.insert(0, ("offer".to_owned(), offer_line(claims.len()))),
                    Ok(_) => {}
                    Err(e) => continuum_base::probe!(
                        class = "mind.strip.claims_unreadable",
                        persona = %self.persona_id,
                        error = %e.to_string(),
                        "her claims could not be read for the offer — the strip stands without it"
                    ),
                }
            }
        }
        lines
    }
}

#[async_trait::async_trait]
impl RagSource for AwarenessRagSource {
    fn source_id(&self) -> &'static str {
        AWARENESS
    }

    fn expand_command(&self) -> Option<&'static str> {
        // The strip is already her whole awareness, reduced; nothing fuller to expand to.
        None
    }

    async fn deliver(&self, ctx: &RagContext) -> RagDelivery {
        if ctx.persona_id != self.persona_id {
            return RagDelivery::empty(AWARENESS);
        }
        let Some(senses) = crate::persona::senses::of(self.persona_id) else {
            return RagDelivery::empty(AWARENESS);
        };
        let Some(snapshot) = senses.awareness(ctx.now_ms) else {
            return RagDelivery::empty(AWARENESS);
        };
        let mut lines = self.lines_for_turn(&snapshot, ctx.airc_room.map(|r| r.as_uuid())).await;
        // who is speaking aloud now, of the voices she opened: what to do about it is hers
        lines.extend(senses.hearing().0.iter().filter_map(|voice| Some((format!("voice:{}:{}", voice.of.activity, voice.of.channel), voice.told()?))));
        // who could be heard or seen where she is, and is not yet open to her
        if let Some(here) = ctx.airc_room.map(|room| room.as_uuid()) {
            let there = continuum_live::media::channels::node().unopened(self.persona_id, here);
            let name = snapshot.visible().iter().find(|line| line.activity == here).map_or("Here", |line| line.name.as_str());
            lines.extend(unopened_line(name, &there).map(|line| (format!("unopened:{here}"), line)));
        }
        if lines.is_empty() {
            return RagDelivery::empty(AWARENESS);
        }
        // The heading is its own first item: the lines read as nothing without it. Each
        // line follows, loudest first, as its own unit for the view to level. Each is its own
        // pointer: there is no verb to reopen the strip, so collapsed it stays as it is.
        let meta = serde_json::json!({
            "live_activities": snapshot.load.live_activities,
            "unread_total": snapshot.load.unread_total,
        });
        let mut items = Vec::with_capacity(lines.len() + 1);
        items.push(RagItem::whole("heading", HEADING, meta.clone()).with_pointer(HEADING));
        items.extend(lines.iter().map(|(key, line)| RagItem::whole(key.clone(), line.clone(), meta.clone()).with_pointer(line.clone())));
        let delivery = RagDelivery::of(AWARENESS, items, false);
        continuum_base::probe!(
            class = "mind.strip.delivered",
            persona = %self.persona_id,
            lines_total = lines.len() as u64,
            tokens = delivery.tokens_used,
            "her awareness strip is in this turn's grounding"
        );
        delivery
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // what this catches: the offer names the verb and the count, and is an offer (the
    // word "writes one" — it never claims to have written anything).
    #[test]
    fn the_offer_names_the_verb_and_never_writes() {
        let one = offer_line(1);
        assert!(one.starts_with("[working] you hold 1 card with no note") && one.contains("focus/continue writes one"), "{one}");
        assert!(offer_line(3).contains("3 cards"));
    }

    // what this catches: a line with nothing in it, or one that leaves out what is there or how it is opened.
    #[test]
    fn the_line_names_who_and_the_verb_or_is_not_there() {
        use continuum_live::media::channels::Unopened;
        assert_eq!(unopened_line("general", &Unopened::default()), None);
        let there = Unopened { voices: vec!["Aiko".into(), "Atlas".into()], cameras: vec!["Aris".into()] };
        assert_eq!(
            unopened_line("general", &there).as_deref(),
            Some("general: Aiko, Atlas can be heard aloud; Aris can be seen (activity/open, kind voice or camera)")
        );
    }
}
