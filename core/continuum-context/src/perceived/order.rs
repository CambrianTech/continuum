//! The one order of a sealed batch: causes before effects, then by the moment said, then by id. A function of the
//! batch as a set, so any arrival order gives the same history (Codex's review of #6341).

use std::collections::{BTreeSet, HashMap};

use crate::cause::{Cause, ElementId};

use super::Arrival;

/// `batch` in its one order. An element waits for each cause or wait inside the batch; among the ready, the earliest
/// said goes first, then the lowest id. A cycle (no element ready) is broken at its earliest said, lowest id, so the
/// order stays total and deterministic whatever producers claim.
pub fn causes_first(batch: impl IntoIterator<Item = Arrival>) -> Vec<Arrival> {
    let batch: Vec<Arrival> = batch.into_iter().collect();
    let index: HashMap<ElementId, usize> = batch.iter().enumerate().map(|(i, arrival)| (arrival.id, i)).collect();
    let mut blocked_by = vec![0usize; batch.len()];
    let mut unblocks: Vec<Vec<usize>> = vec![Vec::new(); batch.len()];
    for (i, arrival) in batch.iter().enumerate() {
        let cause = match arrival.cause {
            Cause::Of(id) => Some(id),
            Cause::Root(_) | Cause::Unrecorded => None,
        };
        for parent in cause.into_iter().chain(arrival.waits_on) {
            if let Some(&p) = index.get(&parent) {
                if p != i {
                    blocked_by[i] += 1;
                    unblocks[p].push(i);
                }
            }
        }
    }
    let key = |i: usize| (batch[i].said_ms, batch[i].id, i);
    let mut ready: BTreeSet<(u64, ElementId, usize)> =
        (0..batch.len()).filter(|&i| blocked_by[i] == 0).map(key).collect();
    let mut waiting: BTreeSet<(u64, ElementId, usize)> =
        (0..batch.len()).filter(|&i| blocked_by[i] > 0).map(key).collect();
    let mut order = Vec::with_capacity(batch.len());
    while order.len() < batch.len() {
        let next = match ready.pop_first() {
            Some(next) => next,
            None => match waiting.pop_first() {
                Some(cycle_break) => cycle_break,
                None => break,
            },
        };
        let (_, _, i) = next;
        order.push(i);
        for &child in &unblocks[i] {
            if blocked_by[child] > 0 {
                blocked_by[child] -= 1;
                if blocked_by[child] == 0 && waiting.remove(&key(child)) {
                    ready.insert(key(child));
                }
            }
        }
    }
    let mut slots: Vec<Option<Arrival>> = batch.into_iter().map(Some).collect();
    order.into_iter().filter_map(|i| slots[i].take()).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cause::Origin;
    use crate::perceived::{Activity, Visibility};

    fn arrival(id: u128, cause: Cause, said_ms: u64) -> Arrival {
        Arrival {
            id: ElementId::from_u128(id),
            cause,
            waits_on: None,
            activity: Activity::from_u128(1),
            said_ms,
            visibility: Visibility::Shared,
            body: Box::from(&b""[..]),
        }
    }

    fn ids(batch: Vec<Arrival>) -> Vec<u128> {
        causes_first(batch).into_iter().map(|arrival| arrival.id.as_u128()).collect()
    }

    // what this catches: an effect said earlier than its cause (another node's clock) ordered before it.
    #[test]
    fn a_cause_goes_first_even_when_its_clock_says_later() {
        let effect = arrival(2, Cause::Of(ElementId::from_u128(1)), 1);
        let cause = arrival(1, Cause::Root(Origin::External), 9);
        assert_eq!(ids(vec![effect.clone(), cause.clone()]), [1, 2]);
        assert_eq!(ids(vec![cause, effect]), [1, 2]);
    }

    // what this catches: a cycle claimed by producers dropping elements or looping forever.
    #[test]
    fn a_claimed_cycle_still_orders_every_element() {
        let a = arrival(1, Cause::Of(ElementId::from_u128(2)), 5);
        let b = arrival(2, Cause::Of(ElementId::from_u128(1)), 3);
        assert_eq!(ids(vec![a, b]), [2, 1]);
    }
}
