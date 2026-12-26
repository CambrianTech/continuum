//! The order relief drops entries in: every entry on a pressured volume, from every holder, least worth first
//! (`continuum_blocks::life::worth_of`: remake cost over bytes, discounted by the next read). A pinned entry and her
//! only copy are never in it. Equal worth goes oldest first: the entry read longest ago.

use std::path::Path;

use continuum_blocks::life::{worth_of, NextRead, Worth};

use super::holder::Stored;

/// An entry relief may drop, with the holder that keeps it.
#[derive(Debug, Clone)]
pub struct Droppable {
    /// Index of its holder in relief's list.
    pub holder: usize,
    pub stored: Stored,
    pub worth: Worth,
}

/// The entries on the pressured volume (`on_volume`, asked of `drives::drive_holding`) that may go, least worth first,
/// at `now` (seconds since the epoch).
pub fn droppable(entries: Vec<(usize, Stored)>, now: u64, on_volume: impl Fn(&Path) -> bool) -> Vec<Droppable> {
    let mut out: Vec<Droppable> = entries
        .into_iter()
        .filter(|(_, stored)| stored.pinned.is_none() && on_volume(&stored.path))
        .filter_map(|(holder, stored)| {
            let cost = stored.remake.cost()?;
            let bytes = usize::try_from(stored.bytes).ok()?; // an entry past the address space is never ranked by a wrapped size
            let worth = worth_of(cost, bytes, stored.next, now);
            Some(Droppable { holder, stored, worth })
        })
        .collect();
    out.sort_by(|a, b| a.worth.0.total_cmp(&b.worth.0).then_with(|| last_read(a.stored.next).cmp(&last_read(b.stored.next))));
    out
}

/// When an entry was last read, as its next read knows it: the oldest first among equals.
fn last_read(next: NextRead) -> u64 {
    match next {
        NextRead::Cadence { last, .. } => last,
        NextRead::Expected(at) => at,
        NextRead::Unknown => 0,
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;
    use std::time::Duration;

    use continuum_blocks::life::{NextRead, Remake};

    use super::super::holder::{Pinned, Stored};
    use super::droppable;

    fn stored(key: &str, bytes: u64, remake: Remake, last: u64, pinned: Option<Pinned>) -> Stored {
        Stored { key: key.into(), path: PathBuf::from("/v").join(key), bytes, remake, next: NextRead::Cadence { born: 0, last, reads: 1 }, pinned }
    }

    // what this catches: her only copy or a pinned entry offered for dropping, or a costly-to-remake entry
    // dropped before a cheap one. Equal worth leaves oldest first, and an entry on another volume is never asked.
    #[test]
    fn only_copies_and_pinned_never_rank_and_the_least_worth_goes_first() {
        let entries = vec![
            (0, stored("only", 10, Remake::Only, 5, None)),
            (0, stored("locked", 10, Remake::Rebuild(Duration::ZERO), 5, Some(Pinned::Locked))),
            (1, stored("costly", 10, Remake::Fetch(Duration::from_secs(600)), 990, None)),
            (1, stored("newer-log", 10, Remake::Record, 900, None)),
            (2, stored("older-log", 10, Remake::Record, 100, None)),
        ];
        let mut elsewhere = stored("elsewhere", 10, Remake::Record, 1, None);
        elsewhere.path = PathBuf::from("/other/elsewhere");
        let mut all = entries;
        all.push((2, elsewhere));
        let order: Vec<String> = droppable(all, 1_000, |path| path.starts_with("/v")).into_iter().map(|d| d.stored.key).collect();
        assert_eq!(order, vec!["older-log", "newer-log", "costly"]);
    }
}
