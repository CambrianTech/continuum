//! CONTINUUM-ENGINE section 5 invariant 4: a cycle cannot be presented as progress.
//!
//! An act that asks a tool which only observes for exactly what an earlier act in its chain asked
//! (equal [`Fingerprint`](crate::cause::Fingerprint)), and gets the same outcome (equal content
//! hash), arrives as its source's repeat block ("repeat of #n, outcome unchanged") instead of a
//! second copy of a whole she already has. It keeps its own id, order and cause, so nothing is
//! erased. The view decides here, once, for every source; the source only words it
//! ([`Source::repeat`]). This is perception, never a gate or an instruction.
//!
//! Only where the earlier whole is actually in front of her (Codex and Fable on the design): a
//! repeat is chosen for an act's first arrival in an epoch, and only when the occurrence it
//! repeats is held WHOLE in that epoch, so it was in the context she was sent. An ancestor that is
//! folded, collapsed, summarized or gone with a turnover gives no repeat: she needs the content
//! again and it arrives whole. A turnover re-renders every item as itself. A reopen
//! ([`ToolEffect::Reopens`]) repeats only an identical reopen whose whole is held: a first reopen,
//! after a repeat's pointer, always arrives whole, while reopening the same saved output again
//! with its whole in front of her is the repeat (IntelMac, 2026-11-11: 20+ identical reopens).
//!
//! And only within a cycle (Benchy on the M5, 2027-01-02, build 8b14ff5483): the walk back along her chain ends at
//! the first act that is not itself an observation. She asked `commands/help` for a verb, wrote notes, and asked
//! again: the second answer arrived as an 89-character repeat of a manual thousands of messages up, and replayed
//! offline her turn as sent (17 messages, the repeat line newest) called the verb 1 time in 3; the same 17 with only
//! the newest result swapped for the manual, 4 in 4; as sent with its nine middle messages removed, 0 in 4. A
//! refusal before any effect changed nothing, whatever its tool declares, and does not end the chain. An act that changed the world between two equal observations means she is working,
//! not circling, and her newest result arrives whole through the one allocation. A cycle of observations alone, of
//! any period (read A, read B, read A, read B), is still a run of repeats.
//!
//! Her newest act is judged the same way as her act's tail arrives ([`View::judge_tail`](super::View::judge_tail)):
//! an act judged only once it reached her sources was never seen as a repeat on its own arrival.

use std::collections::HashMap;

use crate::cause::{Cause, Content, ContentHash, ElementId, Fingerprint, RefusalKey, ToolEffect};
use crate::epoch::Block;
use crate::source::{Item, Source};

/// `items` with each repeat replaced by its source's repeat block, and for each item the
/// occurrence it repeats (`None` when it is not one). `whole` answers whether an earlier item
/// is held whole in this epoch; `arriving` whether an item is arriving for the first time (an
/// item already rendered keeps its rendering for the epoch). The block is the item's whole and its
/// pointer, with no summary and nothing stored: it costs what it says at every level.
pub(super) fn resolve<T: Block>(
    source: &(impl Source<T> + ?Sized),
    items: Vec<Item<T>>,
    whole: impl Fn(&Item<T>) -> bool,
    arriving: impl Fn(&Item<T>) -> bool,
) -> (Vec<Item<T>>, Vec<Option<ElementId>>) {
    let ancestors = ancestors(&items, &whole, &arriving);
    let blocks: Vec<Option<T>> = items
        .iter()
        .zip(&ancestors)
        .map(|(item, ancestor)| ancestor.and_then(|at| source.repeat(item, &items[at])))
        .collect();
    let repeated_of: Vec<Option<ElementId>> = ancestors
        .iter()
        .zip(&blocks)
        .map(|(ancestor, block)| block.as_ref().and(*ancestor).map(|at| items[at].id))
        .collect();
    let repeated = items
        .into_iter()
        .zip(blocks)
        .map(|(mut item, block)| {
            if let Some(block) = block {
                item.pointer = Some(block.clone());
                item.full = block;
                item.summary = None;
                item.stored = None;
            }
            item
        })
        .collect();
    (repeated, repeated_of)
}

/// For each arriving act, the position of the occurrence it repeats: walking its `Cause::Of` chain
/// back through earlier items of this source, the nearest act with its fingerprint and content
/// hash whose whole is held, with nothing but observations between them. An ancestor that matches but is not
/// whole (folded, collapsed, itself a repeat) is passed over for an older one, as is an observation of
/// something else; an act that is not an observation ends the walk. Every step lands strictly before the previous one,
/// so a malformed chain (a cause cycle) ends the walk instead of looping.
fn ancestors<T>(
    items: &[Item<T>],
    whole: &impl Fn(&Item<T>) -> bool,
    arriving: &impl Fn(&Item<T>) -> bool,
) -> Vec<Option<usize>> {
    let at: HashMap<ElementId, usize> =
        items.iter().enumerate().map(|(position, item)| (item.id, position)).collect();
    items
        .iter()
        .enumerate()
        .map(|(position, item)| {
            let identity = observed(item).filter(|_| arriving(item))?;
            let mut cause = item.cause;
            // Each step must land strictly before the last one visited, so a cycle among earlier
            // causes (1 -> 2 -> 1) ends the walk instead of looping (Codex on #5652).
            let mut bound = position;
            while let Cause::Of(parent) = cause {
                let earlier = at.get(&parent).copied().filter(|&earlier| earlier < bound)?;
                let ancestor = &items[earlier];
                // An act between them that is not itself an observation (she changed the world, or its tool
                // declares nothing) ends the chain: asking again after acting is not a cycle, and the whole
                // she is pointed at may be thousands of messages up.
                let seen = observed(ancestor)?;
                if seen == identity && whole(ancestor) {
                    return Some(earlier);
                }
                bound = earlier;
                cause = ancestor.cause;
            }
            None
        })
        .collect()
}

/// What a repeat must match beside the request: the same observation, or the same refusal.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Outcome {
    /// A tool that only observes saw content with this hash.
    Observed(ContentHash),
    /// Its producer refused it before any effect, with this typed key (THE-WHOLE-MIND.md §7, "One history").
    Refused(RefusalKey),
}

/// An item's repeat identity: an act its producer refused before any effect, whatever its tool declares; or an act
/// whose tool declares it observes and whose content is hashed. Anything else (a change, an undeclared call, an error
/// after dispatch) is never a repeat and never repeated.
fn observed<T>(item: &Item<T>) -> Option<(Fingerprint, Outcome)> {
    let act = item.act?;
    match (act.refused, act.effect, item.content) {
        (Some(key), _, _) => Some((act.fingerprint, Outcome::Refused(key))),
        (None, ToolEffect::Observes | ToolEffect::Reopens, Content::Hashed(hash)) => {
            Some((act.fingerprint, Outcome::Observed(hash)))
        }
        (None, _, _) => None,
    }
}
