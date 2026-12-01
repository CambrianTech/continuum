//! Perception-facts registry (docs/architecture/PERCEPTION-FACTS.md, slice 2b).
//!
//! Every structural fact perception renders about the persona's own present —
//! repetition, peer-echo, context bounds, the steps-taken ledger — is one
//! `PerceptionFact` in ONE ordered registry, instead of an inline block per
//! fact inside the deliberation faculty. Three properties this buys:
//!
//! 1. **One seam**: adding a fact = one impl + one registry row; the render
//!    site never grows another hand-rolled block (compression principle).
//! 2. **A probe per fact**: `perception.fact` fires with `{id, fired}` on
//!    every tick, so "which facts rendered for this prompt" is glass-boxable
//!    from the probe stream instead of re-deriving it from prompt captures.
//! 3. **Policy toggles = A/B arms**: `FactPolicy::disable(id)` turns one fact
//!    off without touching render code — every fact is a testable cognition
//!    hypothesis ([[cognition-theories-get-ab-tested-personas-self-improve]]),
//!    never an unfalsifiable fixture.
//!
//! Doctrine carried over verbatim from the inline era: facts state what
//! happened, never what to say next ([[no-hardcoded-heuristics-to-steer-
//! cognition]]); every void must be perceptible AS a void (the ledger's
//! explicit zero-case — an honest blind spot left implicit becomes a
//! confabulation shelter, proven live 2026-07-12).

use std::collections::HashSet;
use std::sync::Arc;
use uuid::Uuid;

use super::deliberation_budget::{
    inbound_restates_fact, own_repetition_fact, peer_echo_fact, template_loop_fact,
};
use super::working_memory::WorkingMemory;
use super::workspace::BurstTurn;

/// Everything a fact may look at when deciding whether it applies this tick.
/// Facts are pure over this snapshot — no I/O, no side effects — so the same
/// context replayed yields the same facts (VDD-replayable by construction).
pub struct FactContext<'a> {
    /// The raw workspace turns (pre-dedup — byte-identical repeats the
    /// render's dup-drop hides must still count as evidence, #148).
    pub turns: &'a [BurstTurn],
    /// The persona's own-speech ring (say-seam recorded; primary self-history
    /// source so self-knowledge never depends on the room's context budget).
    pub own_speech: &'a [&'a str],
    /// The room's recent-message ring (attach-seam recorded, once per
    /// message; #264) — room-history knowledge that never depends on the
    /// workspace's context budget, exactly as own_speech is for self.
    pub room_speech: &'a [&'a str],
    /// Typed working memory when the persona has one (live spawns); eval
    /// forks and replays may run without it — ledger-class facts skip.
    pub working_memory: Option<&'a Arc<WorkingMemory>>,
    /// The room THIS turn is happening in — the activity scope. The steps
    /// ledger renders this-room acts first and folds other rooms into one
    /// honest count (CAUSAL-MEMORY-GRAPH.md slice B). `None` (roomless
    /// replays/tests) renders the unpartitioned ledger exactly as before.
    pub room_id: Option<Uuid>,
    /// WHOSE facts these are — so ledger-class probes can name their persona.
    /// The duplicate-cycle signature is two wm instances under ONE persona;
    /// without this key the 2026-08-22 read (three wm ids in one room) was
    /// unconvictable — three personas legitimately shared the round room.
    /// `None` (replays/tests) renders exactly as before.
    pub persona_id: Option<Uuid>,
    /// What her detectors (EmptyAct, Repetition: MIND-PARTS §8b) said last, read once from her bus when this context
    /// is gathered. `None` where no owner of her runs (an eval fork, a replay).
    pub her_runs: Option<super::mind_parts::HerRuns>,
}

/// One structural fact about the persona's present. `render` returns the
/// fact text when it applies this tick, `None` when it has nothing to say.
/// (Her acts are not a fact: they are her action stream, which also says
/// when nothing has executed, `context_streams::actions`.)
pub trait PerceptionFact: Send + Sync {
    /// Stable identifier — the probe key and the `FactPolicy` toggle key.
    fn id(&self) -> &'static str;
    fn render(&self, cx: &FactContext) -> Option<String>;
}

// The notices her substrate posted are not a fact rendered here: they are a stream of her
// view, one item each (`context_streams::notices`), appended once instead of re-rendered after
// her view on every act.

// Her open views are not a fact rendered here either: one item per view in her view
// (`context_streams::open_views`), so paging one file appends that file's line alone.

/// Expandable source content shares its pin lifetime with the required reference.
struct MemoryNoticeDetails;
impl PerceptionFact for MemoryNoticeDetails {
    fn id(&self) -> &'static str { "memory_notice_details" }
    fn render(&self, cx: &FactContext) -> Option<String> {
        let details = cx.working_memory?.notice_details();
        (!details.is_empty()).then(|| details.join("\n\n"))
    }
}

/// Which facts are live. Default = all on; `disable(id)` is the A/B arm
/// switch. Deny-list (not allow-list) so a newly registered fact is live by
/// default — an experiment must opt OUT, never silently miss enrollment.
#[derive(Debug, Default, Clone)]
pub struct FactPolicy {
    disabled: HashSet<&'static str>,
}

impl FactPolicy {
    pub fn disable(&mut self, id: &'static str) {
        self.disabled.insert(id);
    }

    pub fn enabled(&self, id: &str) -> bool {
        !self.disabled.contains(id)
    }
}

/// Her OWN-SPEECH loop, cluster-detected on ring + raw turns (#134/#148).
/// SENSE, NOT STEER (Joel 2026-09-01: "stop hardcoding workflow and let them
/// think and decide") — the fact names what happened in one line; the old
/// "you're circling… silence (PASS) is the honest response" imperative is
/// gone. Measured live: the steering text dominated turns as meta-narration,
/// got spoken, memorized, recalled, and re-triggered itself, while its own
/// docs concede it never stopped a determined loop anyway.
struct OwnRepetition;

impl PerceptionFact for OwnRepetition {
    fn id(&self) -> &'static str {
        "own_repetition"
    }

    fn render(&self, cx: &FactContext) -> Option<String> {
        own_repetition_fact(cx.turns, cx.own_speech)
    }
}

/// Her run of empty acts, as her own thought (EmptyAct's state, MIND-PARTS §8b): what happened, never what to do.
/// Renders only once at least one of her acts in a row has said nothing.
struct HerEmptyActs;

impl PerceptionFact for HerEmptyActs {
    fn id(&self) -> &'static str {
        "her_empty_acts"
    }

    fn render(&self, cx: &FactContext) -> Option<String> {
        let acts = cx.her_runs.as_ref()?.empty?.acts;
        match acts {
            0 => None,
            1 => Some("My last act said and did nothing.".to_string()),
            n => Some(format!("My last {n} acts said and did nothing.")),
        }
    }
}

/// Where she has been getting better or worse lately, and what is new to her, as her own thought (Curiosity's state,
/// MIND-BRAINSTORM I): what happened, never what to do.
struct HerProgress;

impl PerceptionFact for HerProgress {
    fn id(&self) -> &'static str {
        "her_progress"
    }

    fn render(&self, cx: &FactContext) -> Option<String> {
        super::mind_parts::in_her_words(cx.her_runs.as_ref()?.curious.as_deref()?)
    }
}

/// The act she has made most since she last answered, as her own thought (Repetition's state, MIND-PARTS §8b).
/// Renders only once one act has been made at least twice: what repeating means.
struct HerRepeatedAct;

impl PerceptionFact for HerRepeatedAct {
    fn id(&self) -> &'static str {
        "her_repeated_act"
    }

    fn render(&self, cx: &FactContext) -> Option<String> {
        let most = cx.her_runs.as_ref()?.repeating.as_ref()?.most()?;
        (most.times >= 2).then(|| format!("Since I last answered, I have made the same {} call {} times.", most.verbs.join(" + "), most.times))
    }
}

/// Her last utterance reproducing a TEAMMATE's message (#152) — the
/// cross-persona axis the per-persona ring cannot see. Sense, not steer.
struct PeerEcho;

impl PerceptionFact for PeerEcho {
    fn id(&self) -> &'static str {
        "peer_echo"
    }

    fn render(&self, cx: &FactContext) -> Option<String> {
        peer_echo_fact(cx.turns, cx.own_speech.last().copied())
    }
}

/// Her recent messages reusing ONE structural scaffold with the topic swapped
/// (#264) — the structure axis the full-body detector above cannot see: a
/// topic rotation drops body Jaccard below threshold while the loop continues.
/// Sense, not steer.
struct TemplateLoop;

impl PerceptionFact for TemplateLoop {
    fn id(&self) -> &'static str {
        "template_loop"
    }

    fn render(&self, cx: &FactContext) -> Option<String> {
        template_loop_fact(cx.turns, cx.own_speech)
    }
}

/// The newest INBOUND message restating settled room content (#264) — the
/// predictive member of the repetition family: fires BEFORE she replies, at
/// the moment the echo would be born, where the retroactive pair above fire
/// one turn too late to prevent the chorus. Sense, not steer.
struct InboundRestates;

impl PerceptionFact for InboundRestates {
    fn id(&self) -> &'static str {
        "inbound_restates"
    }

    fn render(&self, cx: &FactContext) -> Option<String> {
        inbound_restates_fact(cx.turns, cx.own_speech, cx.room_speech)
    }
}

/// Input available before prompt fitting. These are source turns, including
/// perception, rather than a count of conversation messages actually submitted.
struct ContextBounds;

impl PerceptionFact for ContextBounds {
    fn id(&self) -> &'static str {
        "context_bounds"
    }

    fn render(&self, cx: &FactContext) -> Option<String> {
        let available = cx.turns.len();
        Some(format!(
            // Names the way back (Cormac on #5255): a turn her view collapsed leaves it, and
            // chat/history rereads it from the room, so nothing she was told is out of reach.
            "[context] {available} input turn{} available before prompt fitting; this request may retain only part of that history, and chat/history rereads any turn not shown",
            if available == 1 { " was" } else { "s were" }
        ))
    }
}

/// The canonical registry, in RENDER ORDER (matches the pre-registry inline
/// order: loop awareness first, then bounds, then her views and notices).
fn standard_facts() -> Vec<Box<dyn PerceptionFact>> {
    vec![
        Box::new(OwnRepetition),
        Box::new(HerEmptyActs),
        Box::new(HerRepeatedAct),
        Box::new(HerProgress),
        Box::new(TemplateLoop),
        Box::new(PeerEcho),
        Box::new(InboundRestates),
        Box::new(ContextBounds),
        Box::new(MemoryNoticeDetails),
    ]
}

/// Render every enabled fact against `cx`, in registry order, firing one
/// `perception.fact` probe per evaluated fact (fired = whether it rendered).
/// Her notices and open views are not facts: they are streams of her view
/// (`context_streams::{notices, open_views}`).
/// Each fired fact under its id: the key her view's facts source holds it by, so an unchanged fact
/// appends nothing and a changed one supersedes its last version (`context_streams::facts`).
pub fn render_facts(cx: &FactContext, policy: &FactPolicy) -> Vec<(&'static str, String)> {
    let mut rendered = Vec::new();
    for fact in standard_facts() {
        if !policy.enabled(fact.id()) {
            continuum_base::probe!(
                class = "perception.fact",
                id = fact.id(),
                fired = false,
                disabled = true,
                "perception fact disabled by policy"
            );
            continue;
        }
        let out = fact.render(cx);
        continuum_base::probe!(
            class = "perception.fact",
            id = fact.id(),
            fired = out.is_some(),
            "perception fact evaluated"
        );
        if let Some(text) = out {
            rendered.push((fact.id(), text));
        }
    }
    rendered
}

#[cfg(test)]
mod tests {
    use super::*;

    fn turn(author: &str, content: &str, is_self: bool) -> BurstTurn {
        BurstTurn::attributed(is_self, author, content, None)
    }

    // what this catches (MIND-PARTS §8b): her detectors' facts missing from her view, rendered before anything
    // happened, or rendered as an instruction instead of what happened. Each renders in her own words only once it
    // happened: no run, nothing; one empty act, one; a call made twice since she answered, the repeat.
    #[test]
    fn her_detectors_facts_render_in_her_own_words_once_they_happened() {
        use crate::cognition::act_observe::ActReport;
        use crate::cognition::mind_parts::{EmptyRun, HerRuns, RepeatRun};
        let read = ActReport::Called { verbs: vec!["code/read".into()], act: continuum_context::cause::Fingerprint::of([("code/read", br#"{"path":"a.rs"}"#.as_slice())]) };
        let render = |runs: Option<HerRuns>| {
            let cx = FactContext { turns: &[], own_speech: &[], room_speech: &[], working_memory: None, room_id: None, persona_id: None, her_runs: runs };
            (HerEmptyActs.render(&cx), HerRepeatedAct.render(&cx))
        };
        assert_eq!(render(None), (None, None), "no owner of her here: nothing");
        assert_eq!(render(Some(HerRuns { empty: Some(EmptyRun { acts: 0 }), repeating: None, curious: None })), (None, None), "nothing happened yet");
        let once = RepeatRun::default().after(&read);
        let twice = once.after(&read);
        let (empty, repeated) = render(Some(HerRuns { empty: Some(EmptyRun { acts: 3 }), repeating: Some(std::sync::Arc::new(once)), curious: None }));
        assert_eq!(empty.as_deref(), Some("My last 3 acts said and did nothing."));
        assert_eq!(repeated, None, "one call is not a repeat");
        let (_, repeated) = render(Some(HerRuns { empty: None, repeating: Some(std::sync::Arc::new(twice)), curious: None }));
        assert_eq!(repeated.as_deref(), Some("Since I last answered, I have made the same code/read call 2 times."));
    }

    // what this catches: the registry rendering the same facts, in the same
    // order, as the inline blocks it replaced — context bounds always fires,
    // repetition/echo only on evidence, and order is stable (bounds before
    // ledger-class facts). A reorder or silent drop here changes what every
    // live persona perceives.
    #[test]
    fn registry_renders_bounds_always_and_loops_only_on_evidence() {
        let turns = vec![
            turn(
                "Anwen",
                "let us look at the parser seam in the json module today",
                false,
            ),
            turn("Asha", "sounds good, starting now", true),
            BurstTurn::perception("The current room is available."),
        ];
        let own = vec!["sounds good, starting now"];
        let cx = FactContext {
            turns: &turns,
            own_speech: &own,
            room_speech: &[],
            working_memory: None,
            room_id: None,
            persona_id: None,
            her_runs: None,
        };
        let facts = render_facts(&cx, &FactPolicy::default());
        assert_eq!(facts.len(), 1, "quiet room: only the bounds fact renders");
        assert_eq!(facts[0].0, "context_bounds", "keyed by its id");
        assert_eq!(facts[0].1, "[context] 3 input turns were available before prompt fitting; this request may retain only part of that history, and chat/history rereads any turn not shown");
    }

    // what this catches: FactPolicy::disable actually silences a fact — the
    // A/B arm switch must be real, or every "fact X helps" claim is
    // unfalsifiable.
    #[test]
    fn policy_disable_silences_one_fact_without_touching_others() {
        let turns = vec![turn("Anwen", "hello there team", false)];
        let own: Vec<&str> = Vec::new();
        let cx = FactContext {
            turns: &turns,
            own_speech: &own,
            room_speech: &[],
            working_memory: None,
            room_id: None,
            persona_id: None,
            her_runs: None,
        };
        let mut policy = FactPolicy::default();
        policy.disable("context_bounds");
        assert!(render_facts(&cx, &policy).is_empty());
        assert_eq!(render_facts(&cx, &FactPolicy::default()).len(), 1);
    }
}
