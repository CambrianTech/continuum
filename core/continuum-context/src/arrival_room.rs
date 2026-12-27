//! How large a whole each mind's view would admit a new arrival at, published per mind (card
//! ea0cc485): her act answers it from her view ([`crate::view::View::largest_admitted_whole`],
//! the rule `View::readmit` applies), and a producer that makes one item for several minds (the
//! live call's frame describer) sizes it to the largest answer among them, so it arrives whole
//! where there is room and at its summary level where there is less.
//!
//! Keyed latest-wins state: each act replaces its mind's answer; a reader takes the current
//! answers when it makes an item, never waiting and never polling.

use std::collections::BTreeMap;
use std::num::NonZeroU32;
use std::sync::LazyLock;

/// Which mind an answer is hers: the node bus's typed instance key, from her persona id.
pub use continuum_sage::component::Key as Mind;

/// Every mind's latest answer, in the unit her act's allocation prices in (her engine's tokens).
#[derive(Default)]
struct Rooms {
    rooms: BTreeMap<Mind, NonZeroU32>,
}

impl Rooms {
    /// `mind`'s latest answer; a zero answer (no room at all) withdraws hers.
    fn publish(&mut self, mind: Mind, tokens: usize) {
        // An answer past u32 is the most a room can say: it saturates, never wraps.
        let room = match u32::try_from(tokens) {
            Ok(tokens) => NonZeroU32::new(tokens),
            Err(_) => Some(NonZeroU32::MAX),
        };
        match room {
            Some(room) => self.rooms.insert(mind, room),
            None => self.rooms.remove(&mind),
        };
    }

    fn largest(&self, minds: impl IntoIterator<Item = Mind>) -> Option<NonZeroU32> {
        minds.into_iter().filter_map(|mind| self.rooms.get(&mind).copied()).max()
    }
}

static ROOMS: LazyLock<parking_lot::RwLock<Rooms>> = LazyLock::new(Default::default);

/// `mind`'s act answered: her view admits an arrival whole up to `tokens`.
pub fn publish(mind: Mind, tokens: usize) {
    ROOMS.write().publish(mind, tokens);
}

/// The largest answer among `minds`; `None` while none of them has answered.
pub fn largest(minds: impl IntoIterator<Item = Mind>) -> Option<NonZeroU32> {
    ROOMS.read().largest(minds)
}

#[cfg(test)]
mod tests {
    use super::*;

    // what this catches: a shared item sized to one viewer (the first, or the smallest) instead of
    // the largest current answer; a mind with no answer yet counted as room; a later act's answer
    // not replacing her earlier one; a zero answer standing in for room.
    #[test]
    fn the_largest_current_answer_among_the_minds_asked() {
        let (a, b, c) = (Mind(1), Mind(2), Mind(3));
        let mut rooms = Rooms::default();
        assert_eq!(rooms.largest([a, b]), None, "no mind has answered: nothing to size by");
        rooms.publish(a, 600);
        rooms.publish(b, 2_400);
        assert_eq!(rooms.largest([a, b, c]).map(NonZeroU32::get), Some(2_400));
        rooms.publish(b, 300);
        assert_eq!(rooms.largest([a, b]).map(NonZeroU32::get), Some(600), "her latest act replaces her answer");
        rooms.publish(a, 0);
        assert_eq!(rooms.largest([a]), None, "no room is no answer");
        assert_eq!(rooms.largest([c]), None, "an unasked mind has no answer");
    }
}
