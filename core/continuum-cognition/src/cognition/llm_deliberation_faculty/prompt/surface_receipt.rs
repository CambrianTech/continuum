//! The hands one act was sent with, as a receipt (observation only: it changes nothing she is sent).
//!
//! Until this, nothing recorded which verbs an act put in front of her: a question such as "was `room/join`,
//! `activity/spawn` or `web/search` in her prompt when she passed?" had no answer on a live node (the M5,
//! 2026-12-23). Each request says the SET it carried by its content address, on the probe that already names the
//! request (`delib.prompt.seams`), and a set is spelled out once, when a mind's set changes. Her held head is the same shared
//! buffer act after act, so it is spelled once and recognised by identity after: an unchanged head serializes nothing. Verb names and sizes only: never a call's arguments, never her view. It is joined to
//! what she then called by the request it names.

use std::fmt::Write;
use std::sync::Arc;

use continuum_context::cause::Fingerprint;

use crate::ai::types::{NativeToolSpec, TextGenerationRequest};
use crate::cognition::tool_surface::tool_surface_tokens_of;

/// One verb as a request carries it: its canonical command name and what it costs at the level shown.
trait Verb {
    fn spell(&self, into: &mut String);
}

impl Verb for NativeToolSpec {
    fn spell(&self, into: &mut String) {
        let verb = crate::ai::tool_dialect::resolve_wire_name(&self.name);
        // writing to a String cannot fail
        let _written = write!(into, "{verb}:{}", tool_surface_tokens_of(std::slice::from_ref(self)));
    }
}

fn spell<V: Verb>(verbs: &[V]) -> String {
    let mut spelled = String::new();
    for (at, verb) in verbs.iter().enumerate() {
        spelled.push_str(if at == 0 { "" } else { " " });
        verb.spell(&mut spelled);
    }
    spelled
}

/// A set's content address: its head and its tail, each tagged, so a verb in one is never the same verb in the other.
fn address(head: &str, tail: &str) -> Fingerprint {
    Fingerprint::of([("head", head.as_bytes()), ("tail", tail.as_bytes())])
}

/// The hands one mind's last request carried: her faculty's, so it lives and ends with her.
pub(in super::super) struct Seen {
    /// The head as it was sent: the shared buffer itself, kept so the next act's is recognised by identity.
    head: Option<Arc<[NativeToolSpec]>>,
    head_spelled: String,
    set: Fingerprint,
}

/// What one request carried.
pub(in super::super) struct Carried {
    /// The set's content address ([`address`]).
    pub set: Fingerprint,
    pub head: usize,
    pub tail: usize,
    /// The set spelled as `verb:tokens`, head then `|` then tail, when it is not the set this mind's last request
    /// carried; `None` while her set holds.
    pub spelled: Option<String>,
}

impl Carried {
    /// What `request` carries, against what this mind's last request carried (`seen`, which it updates).
    pub(in super::super) fn of(seen: &mut Option<Seen>, request: &TextGenerationRequest) -> Self {
        let head = request.tools.as_ref();
        let tail = request.tail_tools.as_deref().map_or(&[][..], |specs| specs);
        // The same shared buffer (or none both times) is the same head: compared by identity, nothing read.
        let same_head = seen.as_ref().is_some_and(|seen| seen.head.as_ref().map(Arc::as_ptr) == head.map(Arc::as_ptr));
        let sent: &[NativeToolSpec] = head.map_or(&[][..], |specs| specs);
        // The set before is read whatever became of the buffer: the same hands in a new buffer are not a change.
        let before = seen.as_ref().map(|seen| seen.set);
        let prior = seen.take().filter(|_| same_head);
        let head_spelled = match prior {
            Some(held) => held.head_spelled,
            None => spell(sent),
        };
        // Her tail is the few verbs a held card's moves add: spelled each act it rides.
        let tail_spelled = spell(tail);
        let set = address(&head_spelled, &tail_spelled);
        let spelled = (before != Some(set)).then(|| format!("{head_spelled} | {tail_spelled}"));
        let carried = Self { set, head: sent.len(), tail: tail.len(), spelled };
        *seen = Some(Seen { head: head.map(Arc::clone), head_spelled, set });
        carried
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A verb and the size a level gave it.
    impl Verb for (&str, usize) {
        fn spell(&self, into: &mut String) {
            let _written = write!(into, "{}:{}", self.0, self.1);
        }
    }

    // what this catches: a receipt that cannot tell two acts' hands apart, or that calls the same hands different.
    // The same verbs at the same levels have one address; a verb shown smaller has another; and one verb in the head
    // is not that verb riding the tail (Codex's review of da07e17ca8: an untagged join made them equal).
    #[test]
    fn a_set_has_one_address_and_any_change_to_it_another() {
        let whole = spell(&[("room/join", 90), ("web/search", 40)]);
        assert_eq!(whole, "room/join:90 web/search:40");
        assert_eq!(address(&whole, ""), address(&spell(&[("room/join", 90), ("web/search", 40)]), ""));
        assert_ne!(address(&whole, ""), address(&spell(&[("room/join", 30), ("web/search", 40)]), ""), "a verb shown at another level is another set");
        let one = spell(&[("activity/spawn", 55)]);
        assert_ne!(address(&one, ""), address("", &one), "a verb in the head is not that verb riding the tail");
        assert_ne!(address(&whole, ""), address(&whole, &one), "a verb riding the tail is another set");
    }
}
