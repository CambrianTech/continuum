//! The node's call history: each verb's recent run times and quiet stretches, and every verb's quiet stretches together
//! (Codex on §8b: one history per node, keyed by verb; her waiting decisions stay hers). Time executing only: a queued
//! call's wait is not its verb's.
//!
//! It is learned state, saved and loaded as bytes by its keeper (MIND-PARTS §8d slice 1), so a restarted node still
//! knows how long each verb goes quiet: a verb with no history has no quiet timer, and its call could never stall. A
//! verb this node has never run is watched against the node's quiet stretches over every verb, the measured prior.

use std::collections::HashMap;
use std::num::NonZeroUsize;
use std::sync::OnceLock;
use std::time::Duration;

use parking_lot::Mutex;

use super::Verb;
use crate::decide::{Fraction, Measured, Window};

/// Each verb's recent durations and quiet stretches on this node, and the node's quiet stretches over every verb.
pub struct History {
    kept: Mutex<Kept>,
}

struct Kept {
    verbs: HashMap<Verb, Verbs>,
    /// Every verb's quiet stretches, in arrival order: the prior a verb without its own history is watched against.
    node_quiet: Window,
}

struct Verbs {
    ran: Window,
    quiet: Window,
}

/// The recent runs a verb's history keeps: enough that one slow run is seen against its peers.
fn recent() -> NonZeroUsize {
    NonZeroUsize::MIN.saturating_add(31)
}

impl Verbs {
    fn new() -> Self {
        Self { ran: Window::new(recent()), quiet: Window::new(recent()) }
    }
}

impl Kept {
    fn new() -> Self {
        Self { verbs: HashMap::new(), node_quiet: Window::new(recent()) }
    }

    fn verb(&mut self, verb: &Verb) -> &mut Verbs {
        self.verbs.entry(verb.clone()).or_insert_with(Verbs::new)
    }
}

/// Saved bytes this history did not write: nothing of them is loaded, and what it holds is unchanged.
#[derive(Debug, PartialEq, Eq)]
pub struct Unreadable;

/// The node's call history.
pub fn history() -> &'static History {
    static HISTORY: OnceLock<History> = OnceLock::new();
    HISTORY.get_or_init(|| History { kept: Mutex::new(Kept::new()) })
}

impl History {
    /// An empty history, apart from the node's: what a test compares a loaded one against.
    #[cfg(test)]
    pub(super) fn empty() -> Self {
        Self { kept: Mutex::new(Kept::new()) }
    }

    /// A call of `verb` was quiet for `stretch` (start to first word, between words, or last word to its end).
    pub fn quiet(&self, verb: &Verb, stretch: Duration) {
        let secs = stretch.as_secs_f64();
        let mut kept = self.kept.lock();
        kept.verb(verb).quiet.observe(secs);
        kept.node_quiet.observe(secs);
    }

    /// A call of `verb` ran for `took`, start to end.
    pub fn ran(&self, verb: &Verb, took: Duration) {
        self.kept.lock().verb(verb).ran.observe(took.as_secs_f64());
    }

    /// The longest quiet stretch `verb` has had in its recent history; `None` before it has one.
    pub fn longest_quiet(&self, verb: &Verb) -> Option<Duration> {
        let kept = self.kept.lock();
        longest(&kept.verbs.get(verb)?.quiet)
    }

    /// The longest quiet stretch of any verb in the node's recent history; `None` on a node that has run nothing.
    pub fn longest_quiet_on_node(&self) -> Option<Duration> {
        longest(&self.kept.lock().node_quiet)
    }

    /// The longest `verb` has run in its recent history; `None` before it has one.
    pub fn longest_run(&self, verb: &Verb) -> Option<Duration> {
        let kept = self.kept.lock();
        longest(&kept.verbs.get(verb)?.ran)
    }

    /// The whole history as learned state: the node's quiet window, the verb count (u64), then each verb as its name's
    /// length (u64) and bytes, its run window and its quiet window.
    pub fn save(&self, into: &mut Vec<u8>) {
        let kept = self.kept.lock();
        kept.node_quiet.save(into);
        into.extend_from_slice(&(kept.verbs.len() as u64).to_le_bytes()); // usize to u64: lossless on every target we build
        for (verb, verbs) in &kept.verbs {
            into.extend_from_slice(&(verb.0.len() as u64).to_le_bytes()); // usize to u64: lossless on every target we build
            into.extend_from_slice(verb.0.as_bytes());
            verbs.ran.save(into);
            verbs.quiet.save(into);
        }
    }

    /// What `save` wrote, replacing what this history holds; refused whole, and nothing changed, for bytes it did not
    /// write. Loading changes only what calls are watched against: no call runs because of it.
    pub fn load(&self, from: &[u8]) -> Result<(), Unreadable> {
        let loaded = read(from).ok_or(Unreadable)?;
        *self.kept.lock() = loaded;
        Ok(())
    }
}

fn read(from: &[u8]) -> Option<Kept> {
    let mut kept = Kept::new();
    let mut rest = kept.node_quiet.load(from)?;
    let count;
    (count, rest) = take_u64(rest)?;
    for _ in 0..count {
        let len;
        (len, rest) = take_u64(rest)?;
        let (name, after) = rest.split_at_checked(usize::try_from(len).ok()?)?;
        let name = std::str::from_utf8(name).ok()?;
        let mut verbs = Verbs::new();
        rest = verbs.ran.load(after)?;
        rest = verbs.quiet.load(rest)?;
        kept.verbs.insert(Verb(name.into()), verbs);
    }
    rest.is_empty().then_some(kept)
}

fn take_u64(from: &[u8]) -> Option<(u64, &[u8])> {
    let (bytes, rest) = from.split_first_chunk::<8>()?;
    Some((u64::from_le_bytes(*bytes), rest))
}

fn longest(window: &Window) -> Option<Duration> {
    match window.quantile(Fraction::of(1.0)?) {
        Measured::Value(secs) => Duration::try_from_secs_f64(secs).ok(),
        Measured::Unmeasured => None,
    }
}
