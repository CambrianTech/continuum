//! What one act of hers was, typed once (MIND-PARTS.md §8b): the one classification Deliberation says on
//! `mind/acted`, which EmptyAct, Repetition and Settle hear. It is read from the settle step the loop already
//! produces. The reserved notes the faculty writes for an act that carried no call (`ReportedNote`: think-only, cut,
//! nameless) are decoded here into their own variants, so an answerless act is never a call and a wait is never an
//! empty act (Codex on §8b: a deferral, a withheld act and a capacity refusal stay distinct from an empty one).

use super::types::SettleStep;
use crate::cognition::tool_executor::command_executor::ReportedNote;

/// Where a generation cut at its output limit was when the cap fell.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CutIn {
    /// Inside her thinking: nothing she chose to say or call.
    Thought,
    /// Inside her answer: she was saying or calling something.
    Answer,
}

/// What one act of hers was.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ActReport {
    /// She spoke.
    Answered,
    /// She called these verbs and they were carried out.
    Called { verbs: Vec<String>, act: continuum_context::cause::Fingerprint },
    /// She called these verbs and they could not be carried out (no hands, an executor error).
    Unfulfilled { verbs: Vec<String> },
    /// She thought and said nothing, with no call in her thinking.
    ThinkOnly,
    /// The generation reached its output limit.
    Cut(CutIn),
    /// She wrote a call's arguments with no tool name.
    Nameless,
    /// She chose silence, in her own words when she gave them.
    Passed { reason: Option<String> },
    /// She chose to act and the turn's budget held it back: not an act, not empty.
    Withheld,
    /// Nothing was dispatched; her input is still pending: a wait, not an act.
    Deferred,
    /// Her input exceeds what the prompt can hold: a refusal, not an act.
    CapacityRefused,
    /// The model call itself failed: no verdict, never a chosen silence.
    InferenceFailed,
}

impl ActReport {
    /// What `step` was.
    pub fn of(step: &SettleStep) -> Self {
        match step {
            SettleStep::Spoke(_) => Self::Answered,
            SettleStep::Acted { calls, .. } => match notes_only(calls) {
                Some(note) => Self::from(note),
                None => Self::Called { verbs: verbs(calls), act: fingerprint(real(calls)) },
            },
            SettleStep::ActUnfulfilled { calls, .. } => Self::Unfulfilled { verbs: verbs(calls) },
            SettleStep::WouldAct { .. } => Self::Withheld,
            SettleStep::Passed { reason } => Self::Passed { reason: reason.clone() },
            SettleStep::DeferredBeforeDispatch => Self::Deferred,
            SettleStep::CapacityRefused { .. } => Self::CapacityRefused,
            SettleStep::InferenceFailed { .. } => Self::InferenceFailed,
        }
    }

    /// What this act does to a run of empty acts (EmptyAct, MIND-PARTS §8b): an act that said and did nothing she chose
    /// extends it; an act of hers (an answer, a call, a chosen silence, a cut inside her answer) ends it; a wait, a
    /// refusal or a failed model call is never one of hers and leaves it (Codex on §8b).
    pub fn run_effect(&self) -> RunEffect {
        match self {
            Self::ThinkOnly | Self::Cut(CutIn::Thought) | Self::Nameless => RunEffect::Extends,
            Self::Answered | Self::Called { .. } | Self::Unfulfilled { .. } | Self::Passed { .. } | Self::Cut(CutIn::Answer) => RunEffect::Ends,
            Self::Withheld | Self::Deferred | Self::CapacityRefused | Self::InferenceFailed => RunEffect::Leaves,
        }
    }
}

/// What one act does to a run of empty acts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RunEffect {
    Extends,
    Ends,
    Leaves,
}

impl From<ReportedNote> for ActReport {
    fn from(note: ReportedNote) -> Self {
        match note {
            ReportedNote::ThinkOnly => Self::ThinkOnly,
            ReportedNote::ThoughtCut => Self::Cut(CutIn::Thought),
            ReportedNote::CutAtLimit => Self::Cut(CutIn::Answer),
            ReportedNote::NamelessArgs => Self::Nameless,
        }
    }
}

/// An act's repeat identity (CONTINUUM-ENGINE §5 invariant 4): each real call resolved through the dispatch seam to the
/// command that runs, fingerprinted with its canonical arguments. The one owner of that identity: her working-memory
/// ledger and Repetition both read it, so the same act is the same act to every part of her.
pub(crate) fn fingerprint<'a>(calls: impl IntoIterator<Item = &'a crate::ai::types::ToolCall>) -> continuum_context::cause::Fingerprint {
    let resolved: Vec<(String, Vec<u8>)> =
        calls.into_iter().map(|call| (crate::ai::tool_dialect::resolve_wire_name(&call.name), call.canonical_input())).collect();
    continuum_context::cause::Fingerprint::of(resolved.iter().map(|(command, input)| (command.as_str(), input.as_slice())))
}

/// The note the calls report when every one of them is a reported note (the faculty writes one note alone).
fn notes_only(calls: &[crate::ai::types::ToolCall]) -> Option<ReportedNote> {
    let mut notes = calls.iter().map(|call| ReportedNote::of(&call.name));
    let first = notes.next()??;
    notes.all(|note| note == Some(first)).then_some(first)
}

/// Her real calls, never a reported note.
fn real(calls: &[crate::ai::types::ToolCall]) -> impl Iterator<Item = &crate::ai::types::ToolCall> {
    calls.iter().filter(|call| ReportedNote::of(&call.name).is_none())
}

/// The verbs she called that are real calls, never a reported note.
fn verbs(calls: &[crate::ai::types::ToolCall]) -> Vec<String> {
    real(calls).map(|call| &call.name).cloned().collect()
}

/// The topic on her bus every act of hers is said on (Public: her tools, the health line and the desktop may hear it).
pub const MIND_ACTED: continuum_flow::dataflow::TopicName = continuum_flow::dataflow::TopicName("mind/acted");

/// The emitter of `mind/acted` on each running mind's bus, claimed once per bus (a new owner of her after a restart is
/// a new bus, so a new claim).
fn sayers() -> &'static parking_lot::Mutex<std::collections::HashMap<continuum_flow::dataflow::OwnerId, Sayer>> {
    static SAYERS: std::sync::OnceLock<parking_lot::Mutex<std::collections::HashMap<continuum_flow::dataflow::OwnerId, Sayer>>> = std::sync::OnceLock::new();
    SAYERS.get_or_init(parking_lot::Mutex::default)
}

struct Sayer {
    bus: std::sync::Weak<continuum_sage::component::Bus>,
    emitter: continuum_flow::dataflow::Emitter<ActReport>,
}

/// Say `report` on `persona`'s bus as her act. She says nothing while no owner of her runs here (an eval mind with no
/// senses), and the probe names any other writer that holds her topic.
pub fn say(persona: uuid::Uuid, report: ActReport) {
    let id = continuum_flow::dataflow::OwnerId(persona);
    let Some(bus) = continuum_sage::mind::bus_of(id) else { return };
    let mut sayers = sayers().lock();
    let current = sayers.get(&id).is_some_and(|sayer| sayer.bus.upgrade().is_some_and(|held| std::sync::Arc::ptr_eq(&held, &bus)));
    if !current {
        match bus.emitter::<ActReport>(MIND_ACTED) {
            Ok(emitter) => {
                sayers.insert(id, Sayer { bus: std::sync::Arc::downgrade(&bus), emitter });
            }
            Err(taken) => {
                continuum_base::probe!(class = "mind.acted.unsaid", persona = %persona, topic = taken.0 .0, "another writer holds mind/acted on her bus: her act is not said");
                return;
            }
        }
    }
    if let Some(sayer) = sayers.get_mut(&id) {
        sayer.emitter.emit(report);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn call(name: &str) -> crate::ai::types::ToolCall {
        crate::ai::types::ToolCall { id: format!("id-{name}"), name: name.to_string(), input: serde_json::json!({}) }
    }

    // what this catches (MIND-PARTS §8b; Codex on it): an answerless act read as a call (the reserved notes
    // ride in as calls named tools/<...>), or a wait read as an empty act. Each note is its own report and
    // counts as empty; a deferral, a withheld act, a capacity refusal and a failed model never do; a real call
    // beside a note is a call of only the real verbs.
    #[test]
    fn a_note_is_its_own_report_and_a_wait_is_never_an_empty_act() {
        let acted = |names: &[&str]| SettleStep::Acted { calls: names.iter().map(|n| call(n)).collect(), intent: String::new() };
        for (note, report) in [
            (ReportedNote::ThinkOnly, ActReport::ThinkOnly),
            (ReportedNote::ThoughtCut, ActReport::Cut(CutIn::Thought)),
            (ReportedNote::CutAtLimit, ActReport::Cut(CutIn::Answer)),
            (ReportedNote::NamelessArgs, ActReport::Nameless),
        ] {
            assert_eq!(ActReport::of(&acted(&[note.name()])), report, "{note:?}");
        }
        for empty in [ActReport::ThinkOnly, ActReport::Nameless, ActReport::Cut(CutIn::Thought)] {
            assert_eq!(empty.run_effect(), RunEffect::Extends, "{empty:?} is one of her empty acts");
        }
        assert_eq!(ActReport::Cut(CutIn::Answer).run_effect(), RunEffect::Ends, "a cut inside her answer was saying something");
        let read = ActReport::of(&acted(&["code/read"]));
        assert!(matches!(&read, ActReport::Called { verbs, .. } if verbs == &["code/read".to_string()]), "{read:?}");
        assert_eq!(read, ActReport::of(&acted(&["code/read", ReportedNote::ThinkOnly.name()])), "a real call beside a note is the real call, the same act");
        assert_ne!(read, ActReport::of(&acted(&["code/search"])), "another verb is another act");
        for wait in [SettleStep::DeferredBeforeDispatch, SettleStep::InferenceFailed { error: "x".into() }] {
            assert_eq!(ActReport::of(&wait).run_effect(), RunEffect::Leaves, "{wait:?} is not one of her acts");
        }
        assert_eq!(ActReport::Withheld.run_effect(), RunEffect::Leaves);
        assert_eq!(ActReport::CapacityRefused.run_effect(), RunEffect::Leaves);
    }
}
