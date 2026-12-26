//! A refusal's typed identity: what a command refused and on exactly what, never how it worded it. Declared by each
//! refusal's cause in the kernel, read by the view's repeat rule (THE-WHOLE-MIND.md §7, "One history"; CONTINUUM-ENGINE
//! section 5 invariant 4). On the floor because both reach it and neither may import the other, as `tool_effect`.
//!
//! A refusal is the producer's own evidence that a call changed nothing: it refused before any effect. So the same
//! request refused with the same key is a repeat, whatever its tool declares. Only a refusal carries a key: an error
//! after dispatch or a partial write is not one, however alike its words, and its outcome stays unresolved until the
//! completion owner reconciles it by the act's durable id (Codex's review of #6341).

use sha2::{Digest, Sha256};

/// What was refused and on exactly what: the refusal's code and its dependency (for a merge, the card and the head its
/// review must cover), hashed with each part's length so the boundary between parts is part of the key.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub struct RefusalKey([u8; 32]);

impl RefusalKey {
    /// The key of a refusal coded `code` (stable across releases, never its message) on `dependency`'s parts, in order.
    pub fn of(code: &'static str, dependency: &[&[u8]]) -> Self {
        let mut hasher = Sha256::new();
        for part in std::iter::once(code.as_bytes()).chain(dependency.iter().copied()) {
            hasher.update((part.len() as u64).to_le_bytes());
            hasher.update(part);
        }
        Self(hasher.finalize().into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // what this catches: two refusals that differ in what they wait on (another head, another card) or in kind
    // sharing a key, which would show a new situation to her as a repeat; and a boundary between parts dropped.
    #[test]
    fn a_key_is_the_code_and_the_exact_dependency() {
        let review = |card: &[u8], head: &[u8]| RefusalKey::of("merge.review_gap", &[card, head]);
        assert_eq!(review(b"3d6b72bf", b"87e6bfaa"), review(b"3d6b72bf", b"87e6bfaa"));
        assert_ne!(review(b"3d6b72bf", b"87e6bfaa"), review(b"3d6b72bf", b"244c059a"));
        assert_ne!(review(b"3d6b72bf", b"87e6bfaa"), RefusalKey::of("merge.checks_pending", &[b"3d6b72bf", b"87e6bfaa"]));
        assert_ne!(RefusalKey::of("c", &[b"ab", b"c"]), RefusalKey::of("c", &[b"a", b"bc"]));
    }
}
