//! The hands one act was sent with, as a receipt (observation only: it changes nothing she is sent).
//!
//! Until this, nothing recorded which verbs an act put in front of her: a question such as "was `room/join`,
//! `activity/spawn` or `web/search` in her prompt when she passed?" had no answer on a live node (the M5,
//! 2026-12-23). Each request says the SET it carried by its content address, on the probe that already names the
//! request (`delib.prompt.seams`), and a set is spelled out once, when a mind's set changes, so a held head costs
//! one short field an act. Verb names and sizes only: never a call's arguments, never her view. It is joined to
//! what she then called by the request it names.

use std::collections::HashMap;
use std::fmt::Write;

use continuum_context::cause::Fingerprint;

use crate::ai::types::{NativeToolSpec, TextGenerationRequest};
use crate::cognition::tool_surface::tool_surface_tokens_of;

/// The set each mind's last request carried, each keyed by the mind's own address, so an unchanged set is named,
/// never spelled again.
static LAST: parking_lot::Mutex<Option<HashMap<Fingerprint, Fingerprint>>> = parking_lot::Mutex::new(None);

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

/// What one request carried.
pub(in super::super) struct Carried {
    /// The set's content address: its verbs in sent order, each with the size its level gave it, head then tail.
    pub set: Fingerprint,
    pub head: usize,
    pub tail: usize,
    /// The set spelled as `verb:tokens`, head then `|` then tail, when it is not the set this mind's last request
    /// carried; `None` while her set holds.
    pub spelled: Option<String>,
}

impl Carried {
    /// What `request` carries, against what this mind's last request carried.
    pub(in super::super) fn of(request: &TextGenerationRequest) -> Self {
        let head = request.tools.as_deref().map_or(&[][..], |specs| specs);
        let tail = request.tail_tools.as_deref().map_or(&[][..], |specs| specs);
        let (set, spelled) = address(head, tail);
        let mind = Fingerprint::of([("mind", request.persona_id.as_deref().map_or(&[][..], str::as_bytes))]);
        let changed = LAST.lock().get_or_insert_with(HashMap::new).insert(mind, set) != Some(set);
        Self { set, head: head.len(), tail: tail.len(), spelled: changed.then_some(spelled) }
    }
}

/// A set's address and its spelling, from one pass over its verbs.
fn address<V: Verb>(head: &[V], tail: &[V]) -> (Fingerprint, String) {
    let mut spelled = String::new();
    for (at, verb) in head.iter().chain(tail).enumerate() {
        spelled.push_str(if at == 0 { "" } else if at == head.len() { " | " } else { " " });
        verb.spell(&mut spelled);
    }
    (Fingerprint::of([("hands", spelled.as_bytes())]), spelled)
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
    // The same verbs at the same levels have one address; a verb shown smaller and a verb riding the tail each have
    // another; a verb is spelled by its command name, head before tail.
    #[test]
    fn a_set_has_one_address_and_any_change_to_it_another() {
        let whole = [("room/join", 90), ("web/search", 40)];
        assert_eq!(address(&whole, &[]).0, address(&[("room/join", 90), ("web/search", 40)], &[]).0);
        assert_ne!(address(&whole, &[]).0, address(&[("room/join", 30), ("web/search", 40)], &[]).0, "a verb shown at another level is another set");
        let (with_tail, spelled) = address(&whole, &[("activity/spawn", 55)]);
        assert_ne!(address(&whole, &[]).0, with_tail, "a verb riding the tail is another set");
        assert_eq!(spelled, "room/join:90 web/search:40 | activity/spawn:55");
    }
}
