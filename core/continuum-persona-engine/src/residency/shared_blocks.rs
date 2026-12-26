//! Shared prefixes across minds, found automatically and held once (CONTINUUM-ENGINE §6, S5).
//!
//! A mind's token strand is cut into blocks of the engine's KV page granularity. Each block's key hashes its
//! parent's key and its token ids, and the root's parent is the [`Basis`] its cells are computed under, so equal
//! keys mean equal K/V: the same tokens at the same depth under the same model, template and genes. Nobody
//! declares what is shared: a mind attaching her chain finds the longest prefix any resident mind already holds.
//!
//! [`SharedBlocks`] is the index: each held block counted by the minds whose chains hold it, each mind's current
//! chain. A held chain holds every ancestor of each of its blocks, so a block's presence vouches for its whole
//! prefix, and the longest resident match is one walk from the root.

use std::collections::HashMap;
use std::num::NonZeroU32;

use crate::persona::MindId;

/// 128 bits of a block's identity: a collision would attach another mind's cells, so the key is wide enough that
/// one never happens in any pool's lifetime.
type Key = [u8; 16];

/// What a block's cells are computed under: the model, its tokenizer, the chat template and the gene set with its
/// scales, each given whole by its owner. Two minds share cells only under one basis.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Basis(Key);

impl Basis {
    /// The basis of `parts`, each length-prefixed so no two different lists hash alike.
    pub fn of(parts: &[&[u8]]) -> Self {
        let mut hasher = blake3::Hasher::new();
        for part in parts {
            hasher.update(&(part.len() as u64).to_le_bytes());
            hasher.update(part);
        }
        Self(truncated(&hasher))
    }

    /// Its bytes, for a file our own code writes and reads back (a kept walk's header).
    pub fn to_bytes(self) -> [u8; 16] {
        self.0
    }

    /// The basis a file named by its bytes.
    pub fn from_bytes(bytes: [u8; 16]) -> Self {
        Self(bytes)
    }
}

/// One block's key in a chain.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct BlockKey(Key);

/// A mind's strand as the keys of its full blocks, root first. A partial last block has no key: its cells are
/// only ever hers until it fills.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Chain {
    keys: Vec<BlockKey>,
    block: NonZeroU32,
}

impl Chain {
    /// `tokens` under `basis`, in blocks of `block` tokens.
    pub fn of(basis: Basis, tokens: &[i32], block: NonZeroU32) -> Self {
        let mut parent = basis.0;
        let mut bytes = Vec::with_capacity(block.get() as usize * 4);
        let keys = tokens
            .chunks_exact(block.get() as usize)
            .map(|chunk| {
                bytes.clear();
                bytes.extend(chunk.iter().flat_map(|token| token.to_le_bytes()));
                let mut hasher = blake3::Hasher::new();
                hasher.update(&parent);
                hasher.update(&bytes);
                parent = truncated(&hasher);
                BlockKey(parent)
            })
            .collect();
        Self { keys, block }
    }

    /// Its full blocks.
    pub fn blocks(&self) -> usize {
        self.keys.len()
    }

    /// The tokens its full blocks cover.
    pub fn tokens(&self) -> usize {
        self.keys.len() * self.block.get() as usize
    }

    /// The blocks this chain and `other` hold in common from the root.
    fn common(&self, other: &Self) -> usize {
        self.keys.iter().zip(&other.keys).take_while(|(mine, theirs)| mine == theirs).count()
    }
}

/// What attaching a chain found resident, in blocks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Attached {
    /// The longest prefix any resident mind holds: prefill starts after it.
    pub matched: usize,
    /// The part of `matched` her own previous chain held: what she reuses without sharing.
    pub own: usize,
    /// Whose cells give her the blocks past `own`: the resident mind holding the most of her chain. `None` when no
    /// other mind holds a block past her own.
    pub donor: Option<MindId>,
}

impl Attached {
    /// The blocks only another mind's cells gave her.
    pub fn shared(&self) -> usize {
        self.matched - self.own
    }
}

/// Every resident mind's chain and each held block's count of holders.
#[derive(Debug, Default)]
pub struct SharedBlocks {
    holders: HashMap<BlockKey, NonZeroU32>,
    chains: HashMap<MindId, Chain>,
}

impl SharedBlocks {
    /// `mind` holds `chain` in place of her previous one: its longest resident prefix is attached, the rest is
    /// hers to prefill, and each block of her previous chain no other mind holds is released.
    pub fn attach(&mut self, mind: MindId, chain: Chain) -> Attached {
        let matched = chain.keys.iter().take_while(|key| self.holders.contains_key(key)).count();
        let own = match self.chains.get(&mind) {
            Some(previous) => previous.common(&chain),
            None => 0, // her first chain: she held no blocks of her own
        };
        // the other mind whose chain runs furthest along hers: a held chain holds every ancestor, so she holds all
        // of `matched` past `own`. Equal runs go to the lower id, so the choice never depends on map order.
        let donor = self
            .chains
            .iter()
            .filter(|(other, _)| **other != mind)
            .map(|(other, held)| (held.common(&chain), std::cmp::Reverse((other.persona.0, other.epoch.0)), *other))
            .filter(|(common, ..)| *common > own)
            .max_by_key(|(common, order, _)| (*common, *order))
            .map(|(.., other)| other);
        for key in &chain.keys {
            self.holders.entry(*key).and_modify(|count| *count = count.saturating_add(1)).or_insert(NonZeroU32::MIN);
        }
        if let Some(previous) = self.chains.insert(mind, chain) {
            self.release_keys(&previous.keys);
        }
        Attached { matched, own, donor }
    }

    /// `mind` retires: each block only she held is released.
    pub fn retire(&mut self, mind: MindId) {
        if let Some(chain) = self.chains.remove(&mind) {
            self.release_keys(&chain.keys);
        }
    }

    /// The blocks held, each once.
    pub fn held(&self) -> usize {
        self.holders.len()
    }

    /// The blocks the resident chains name: what holding each mind's cells apart would take.
    pub fn named(&self) -> usize {
        self.chains.values().map(Chain::blocks).sum()
    }

    fn release_keys(&mut self, keys: &[BlockKey]) {
        for key in keys {
            if let Some(count) = self.holders.get_mut(key) {
                match NonZeroU32::new(count.get() - 1) {
                    Some(fewer) => *count = fewer,
                    None => {
                        self.holders.remove(key);
                    }
                }
            }
        }
    }
}

fn truncated(hasher: &blake3::Hasher) -> Key {
    let mut key = Key::default();
    hasher.finalize_xof().fill(&mut key);
    key
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::persona::{Epoch, PersonaId};

    const BLOCK: NonZeroU32 = NonZeroU32::MIN.saturating_add(3); // 4 tokens a block

    fn mind(n: u128) -> MindId {
        MindId { persona: PersonaId(uuid::Uuid::from_u128(n)), epoch: Epoch(1) }
    }

    fn basis() -> Basis {
        Basis::of(&[b"model", b"template"])
    }

    // what this catches: a student sharing a lesson's head with another not finding it, or finding more than the
    // head (a block past the divergence matched), or her own reuse counted as shared.
    #[test]
    fn a_second_mind_attaches_the_head_another_holds_and_prefills_the_rest() {
        let mut blocks = SharedBlocks::default();
        let head: Vec<i32> = (0..8).collect();
        let first = [head.as_slice(), &[100, 101, 102, 103][..]].concat();
        let second = [head.as_slice(), &[200, 201, 202, 203][..]].concat();
        assert_eq!(blocks.attach(mind(1), Chain::of(basis(), &first, BLOCK)), Attached { matched: 0, own: 0, donor: None });
        let attached = blocks.attach(mind(2), Chain::of(basis(), &second, BLOCK));
        assert_eq!(attached, Attached { matched: 2, own: 0, donor: Some(mind(1)) });
        assert_eq!(attached.shared(), 2);
        assert_eq!((blocks.held(), blocks.named()), (4, 6));
    }

    // what this catches: a block released while another mind still holds it, or a replaced chain's private
    // blocks kept forever (the pool never shrinks).
    #[test]
    fn a_replaced_chain_releases_only_what_no_one_else_holds() {
        let mut blocks = SharedBlocks::default();
        let shared: Vec<i32> = (0..8).collect();
        blocks.attach(mind(1), Chain::of(basis(), &shared, BLOCK));
        blocks.attach(mind(2), Chain::of(basis(), &[shared.as_slice(), &[9, 9, 9, 9][..]].concat(), BLOCK));
        let next = blocks.attach(mind(2), Chain::of(basis(), &[shared.as_slice(), &[7, 7, 7, 7][..]].concat(), BLOCK));
        assert_eq!(next, Attached { matched: 2, own: 2, donor: None }, "her own blocks need no donor");
        assert_eq!(blocks.held(), 3);
        blocks.retire(mind(1));
        assert_eq!(blocks.held(), 3, "mind 2 still holds the head");
        blocks.retire(mind(2));
        assert_eq!(blocks.held(), 0);
    }

    // what this catches: two minds under different genes (or models, or templates) attaching each other's cells
    // because their tokens agree, or a partial block given a key.
    #[test]
    fn equal_tokens_under_another_basis_share_nothing_and_a_partial_block_has_no_key() {
        let mut blocks = SharedBlocks::default();
        let tokens: Vec<i32> = (0..10).collect();
        blocks.attach(mind(1), Chain::of(basis(), &tokens, BLOCK));
        let other = Basis::of(&[b"model", b"template", b"genes"]);
        let chain = Chain::of(other, &tokens, BLOCK);
        assert_eq!((chain.blocks(), chain.tokens()), (2, 8));
        assert_eq!(blocks.attach(mind(2), chain).matched, 0);
    }

    // what this catches: a donor that holds less of her chain than another resident mind (she would share a
    // shorter prefix than the index matched), or a choice that changes with map order.
    #[test]
    fn the_donor_is_the_mind_holding_the_most_of_her_chain() {
        let mut blocks = SharedBlocks::default();
        let head: Vec<i32> = (0..4).collect();
        let longer = [head.as_slice(), &[5, 5, 5, 5][..]].concat();
        blocks.attach(mind(3), Chain::of(basis(), &head, BLOCK));
        blocks.attach(mind(2), Chain::of(basis(), &longer, BLOCK));
        blocks.attach(mind(1), Chain::of(basis(), &longer, BLOCK));
        let hers = [longer, vec![6, 6, 6, 6]].concat();
        assert_eq!(blocks.attach(mind(4), Chain::of(basis(), &hers, BLOCK)), Attached { matched: 2, own: 0, donor: Some(mind(1)) });
    }
}
