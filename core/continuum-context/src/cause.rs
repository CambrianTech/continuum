//! What each element she perceives follows from (CONTINUUM-ENGINE.md, "causality is
//! in the type"). Every element is one occurrence in a causal chain: an act and its result, a
//! message and its reply, a move and the position after it. The view keeps chains whole at their
//! heads, folds a chain without breaking it, and renders an element only with its cause
//! represented, so no source can present a repeat as progress or an effect without its cause.

use sha2::{Digest, Sha256};

/// One occurrence, named by the producer that persists it (an act, a message, an engram):
/// stable across epochs and restarts, never an in-view position. Two reads of one file are two
/// occurrences with two ids; the file they read is the item's `key`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, serde::Serialize, serde::Deserialize)]
pub struct ElementId(u128);

impl ElementId {
    pub const fn from_u128(raw: u128) -> Self {
        Self(raw)
    }

    pub const fn as_u128(self) -> u128 {
        self.0
    }

    /// The id as an item's key ([`crate::source::Item::occurrence`]): one rendering, so an item
    /// about nothing but its own occurrence carries no second identity beside it.
    pub fn key(self) -> String {
        format!("{:032x}", self.0)
    }

    /// The id named by a producer's stable identity, given as its parts (whose, which producer,
    /// the producer's own id for it): the first 128 bits of their SHA-256. One derivation, so two
    /// producers never disagree about how an identity becomes an id. Each part is length-prefixed,
    /// so the boundary between parts is part of the identity: `["ab", "c"]` and `["a", "bc"]` are
    /// different occurrences (Cormac on #5611).
    pub fn of(identity: &[&[u8]]) -> Self {
        let digest = length_prefixed_digest(identity.iter().copied());
        let (head, _) = digest.split_at(std::mem::size_of::<u128>());
        let mut bytes = [0u8; std::mem::size_of::<u128>()];
        bytes.copy_from_slice(head);
        Self(u128::from_be_bytes(bytes))
    }
}

/// SHA-256 over parts, each prefixed by its length, so the boundary between parts is part of
/// what is hashed. The one derivation behind every identity built from parts here.
fn length_prefixed_digest<'a>(parts: impl IntoIterator<Item = &'a [u8]>) -> [u8; 32] {
    let mut hasher = Sha256::new();
    for part in parts {
        hasher.update((part.len() as u64).to_le_bytes());
        hasher.update(part);
    }
    hasher.finalize().into()
}

/// What an act asked for (CONTINUUM-ENGINE section 5 invariant 4): its calls in order, each the verb and its
/// arguments as the tool saw them (`ToolCall::canonical_input`). No argument is excluded here;
/// an exclusion is named only by the tool's own schema. Two acts with equal fingerprints asked
/// the same thing; whether the outcome was unchanged is the producer's evidence, never this.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub struct Fingerprint([u8; 32]);

impl Fingerprint {
    /// Its 32 bytes, as an identity another owner keys by (SAGE's `ActKey`).
    pub const fn bytes(self) -> [u8; 32] {
        self.0
    }

    /// The fingerprint of an act's calls, each `(verb, canonical arguments)`, in the order made.
    pub fn of<'a>(calls: impl IntoIterator<Item = (&'a str, &'a [u8])>) -> Self {
        Self(length_prefixed_digest(
            calls.into_iter().flat_map(|(verb, arguments)| [verb.as_bytes(), arguments]),
        ))
    }
}

/// What a command declares its calls do to the world: one type, on the floor, declared by each
/// command in the kernel's descriptor and read here.
pub use continuum_base::tool_effect::ToolEffect;

/// A refusal's typed identity, on the floor beside the effect: the producer's evidence that a call changed nothing.
pub use continuum_base::refusal_key::RefusalKey;

/// What an act asked for, what its tool declares it does, and whether its producer refused it before any effect: the
/// producer's half of invariant 4. Whether its outcome was unchanged is decided by the view, from this and the item's
/// content.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub struct Act {
    pub fingerprint: Fingerprint,
    pub effect: ToolEffect,
    /// `Some` only when the producer refused the call before any effect (THE-WHOLE-MIND.md §7, "One history"): the
    /// same request refused with the same key is a repeat, whatever `effect` declares. An error after dispatch is
    /// `None`.
    pub refused: Option<RefusalKey>,
}

/// What an element follows from.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Cause {
    /// The occurrence it follows from: her act for its result, the message a reply answers, the
    /// act before this one in her chain.
    Of(ElementId),
    /// A genuine origin, the only cause that is not another element. The source-hygiene ratchet
    /// counts each source's `Root` constructions: an origin claimed where a cause exists is how a
    /// chain breaks without anyone seeing it.
    Root(Origin),
    /// A record restored from before causes were kept: its cause was never written. Counted
    /// by the validator, never toward causal closure and never a repeat's ancestor; not
    /// `CauseNotHeld`, which promises a durable handle these never had (Cormac on #5607).
    Unrecorded,
}

/// The genuine origins.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Origin {
    /// From outside her: a person's message, a peer's event, a notice from the world.
    External,
    /// The start of an activity she entered: the first element of its chain.
    ActivityStart,
}

/// What is known of an element's whole: its hash, or nothing at all for a record restored from
/// before hashes were kept. Never a minted hash.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Content {
    Hashed(ContentHash),
    Absent,
}

/// The hash of an element's whole, computed once where the whole is held or stored, so a deferred
/// whole is compared without being read again. Serialized so a record whose body left RAM keeps
/// it across a checkpoint (`ActionRecord::stored_content`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub struct ContentHash([u8; 32]);

impl ContentHash {
    /// The hash of a whole's text.
    pub fn of(whole: &str) -> Self {
        Self::of_bytes(whole.as_bytes())
    }

    /// The hash of a whole's bytes.
    pub fn of_bytes(whole: &[u8]) -> Self {
        Self(Sha256::digest(whole).into())
    }

    /// The hash of a whole born as token ids under tokenizer revision `revision`: its identity before it has bytes.
    pub fn of_tokens(revision: u64, ids: &[i32]) -> Self {
        const _: () = assert!(cfg!(target_endian = "little"), "token ids are hashed as the little-endian bytes they lie as");
        Self(length_prefixed_digest([b"tokens".as_slice(), &revision.to_le_bytes(), bytemuck::cast_slice::<i32, u8>(ids)]))
    }

    /// The address a stored whole is filed under: the hash's leading 64 bits as 16 hex digits,
    /// the form a saved result's handle takes (and has always taken, so every handle already on
    /// disk or in a checkpoint still names its file).
    pub fn address(&self) -> String {
        let [a, b, c, d, e, f, g, h, ..] = self.0;
        format!("{:016x}", u64::from_be_bytes([a, b, c, d, e, f, g, h]))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // what this catches: two occurrences with the same output compared as one effect. Content
    // equality is evidence only for an unchanged observation; the occurrences stay distinct
    // (Codex on #5607: two appends can both return "OK").
    #[test]
    fn equal_content_hashes_equal_and_distinct_occurrences_stay_distinct() {
        assert_eq!(ContentHash::of("fn a() {}"), ContentHash::of("fn a() {}"));
        assert_ne!(ContentHash::of("fn a() {}"), ContentHash::of("fn b() {}"));
        assert_ne!(ElementId::from_u128(1), ElementId::from_u128(2));
    }

    // what this catches: two different occurrences sharing an id because their identity parts
    // concatenate to the same bytes; every chain is keyed by the id (Cormac on #5611).
    // what this catches: two acts that asked different things sharing a fingerprint because a
    // verb's bytes ran into its arguments, or because the order of calls was dropped (invariant 4
    // would then call a new request a repeat).
    #[test]
    fn a_fingerprint_keeps_each_calls_verb_arguments_and_order() {
        let read = Fingerprint::of([("code/read", br#"{"path":"a.rs"}"#.as_slice())]);
        assert_eq!(read, Fingerprint::of([("code/read", br#"{"path":"a.rs"}"#.as_slice())]));
        assert_ne!(read, Fingerprint::of([("code/search", br#"{"path":"a.rs"}"#.as_slice())]));
        assert_ne!(read, Fingerprint::of([("code/rea", br#"d{"path":"a.rs"}"#.as_slice())]));
        let (a, b) = (("code/read", b"1".as_slice()), ("code/search", b"2".as_slice()));
        assert_ne!(Fingerprint::of([a, b]), Fingerprint::of([b, a]));
    }

    #[test]
    fn the_boundary_between_identity_parts_is_part_of_the_id() {
        assert_ne!(ElementId::of(&[b"ab", b"c"]), ElementId::of(&[b"a", b"bc"]));
        assert_ne!(ElementId::of(&[b"ab"]), ElementId::of(&[b"a", b"b"]));
        assert_eq!(ElementId::of(&[b"a", b"bc"]), ElementId::of(&[b"a", b"bc"]));
    }
}
