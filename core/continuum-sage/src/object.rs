//! The base every object in the tree is (SAGE.md, "Parents and parts"; Joel, 2026-12-04: "some kind of base
//! object which would already abstractly implement lifecycle and other core needs"; "The parent object does
//! the work and the difference is the abstract method. And an object is made up of parts. A method on that
//! object calls its sub objects method of the same name").
//!
//! An object names itself and its parts. Everything else is already written here, once: what it holds
//! ([`Object::report`]), how much it wants to act ([`Object::need`]), its sleep and its waking
//! ([`Object::suspend`], [`Object::resume`]) and its shape ([`Object::describe`]) each do the object's own
//! work through one hook and then call the same method on every part. A leaf with no state of its own writes
//! no code at all.
//!
//! So a manager above the tree (the node's memory authority, a cache, the lane) never needs to know what a
//! thing is: it asks the root, and every object below delivers what it holds, how that can vary and at what
//! measured cost (the rows of [`Report`], the same rows `place` already shares by), and takes the call that
//! acts on it. Nothing outside the tree keeps a second picture of any part of it.
//!
//! Control never waits, as in [`crate::place::Resident`]: a suspend or a resume answers at once with
//! [`Kept::Done`], [`Kept::Pending`] while its move is in flight, or [`Kept::Refused`]. Both are idempotent:
//! asked again, an object that is already there answers `Done`, so the owner of a pending walk repeats it when
//! the object's next report lands.

use crate::component::Need;
use crate::place::Report;

/// An object's answer to a suspend or a resume, folded up the tree.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kept {
    /// It is there: suspended with all it holds preserved, or resumed with all it held restored.
    Done,
    /// Started; it is there when its fence lands. Asking again is safe.
    Pending,
    /// It could not, named by the part that refused and why. The object is as it was: custody stays with it.
    Refused { part: &'static str, why: &'static str },
}

impl Kept {
    /// Two parts' answers as one: a refusal anywhere is the whole's (the first met), else anything still in
    /// flight makes the whole pending, else it is done.
    pub fn and(self, other: Kept) -> Kept {
        match (self, other) {
            (refused @ Kept::Refused { .. }, _) | (_, refused @ Kept::Refused { .. }) => refused,
            (Kept::Pending, _) | (_, Kept::Pending) => Kept::Pending,
            (Kept::Done, Kept::Done) => Kept::Done,
        }
    }

    pub fn is_done(self) -> bool {
        matches!(self, Kept::Done)
    }
}

/// One line of a tree's shape: an object, how deep it sits, and its own need.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Described {
    pub depth: usize,
    pub name: &'static str,
    pub need: Need,
}

/// The base. `P` is where bytes can be (a tier, a volume) and `Q` what is counted there, as in `place`.
///
/// Implement [`Object::name`]; an object with parts implements the two `parts` visitors (one declaration through
/// [`object_parts!`]); an object with state of its own overrides the `own_*` hook for it. The provided methods are
/// the contract every caller uses and are not meant to be overridden: overriding one is writing the walk twice.
pub trait Object<P, Q>: Send {
    /// What it is, the same wherever it runs.
    fn name(&self) -> &'static str;

    /// Each part, once, in a stable order. A leaf has none.
    fn parts(&self, each: &mut dyn FnMut(&dyn Object<P, Q>)) {
        let _ = each;
    }

    /// Each part, once, in the same order, to act on it.
    fn parts_mut(&mut self, each: &mut dyn FnMut(&mut dyn Object<P, Q>)) {
        let _ = each;
    }

    /// Its own direct holdings, one row per place: never a part's.
    fn own_report(&self, into: &mut Report<P, Q>) {
        let _ = into;
    }

    /// Its own need, apart from its parts'.
    fn own_need(&self) -> Need {
        Need::default()
    }

    /// Preserve its own direct state. Called after its parts were asked, so a parent seals what its parts wrote.
    fn own_suspend(&mut self) -> Kept {
        Kept::Done
    }

    /// Restore its own direct state. Called before its parts are asked, so a part finds its parent there.
    fn own_resume(&mut self) -> Kept {
        Kept::Done
    }

    /// Everything it holds: its own rows, then each part's.
    fn report(&self, into: &mut Report<P, Q>) {
        self.own_report(into);
        self.parts(&mut |part| part.report(into));
    }

    /// How much it wants to act: the highest of its own need and its parts'.
    fn need(&self) -> Need {
        let mut need = self.own_need();
        self.parts(&mut |part| need = need.max(part.need()));
        need
    }

    /// Sleep: every part is asked, then itself. Every part is asked even after one refuses or is pending, so one
    /// walk starts every move there is to start and a slow part costs the slowest, never the sum.
    fn suspend(&mut self) -> Kept {
        let mut kept = Kept::Done;
        self.parts_mut(&mut |part| kept = kept.and(part.suspend()));
        match kept {
            Kept::Done => self.own_suspend(),
            // A parent seals only what its parts finished: it stays as it is until they are there.
            unfinished @ (Kept::Pending | Kept::Refused { .. }) => unfinished,
        }
    }

    /// Wake: itself, then every part. A part is not asked until its parent is there.
    fn resume(&mut self) -> Kept {
        match self.own_resume() {
            Kept::Done => {
                let mut kept = Kept::Done;
                self.parts_mut(&mut |part| kept = kept.and(part.resume()));
                kept
            }
            unfinished @ (Kept::Pending | Kept::Refused { .. }) => unfinished,
        }
    }

    /// Its shape, depth first: itself at `depth`, then each part one deeper.
    fn describe(&self, depth: usize, each: &mut dyn FnMut(Described)) {
        each(Described { depth, name: self.name(), need: self.own_need() });
        self.parts(&mut |part| part.describe(depth + 1, each));
    }
}

/// An absent part is no part: it holds nothing, wants nothing, and is always there.
impl<P, Q, T: Object<P, Q>> Object<P, Q> for Option<T> {
    fn name(&self) -> &'static str {
        match self {
            Some(object) => object.name(),
            None => "absent",
        }
    }

    fn parts(&self, each: &mut dyn FnMut(&dyn Object<P, Q>)) {
        if let Some(object) = self {
            each(object);
        }
    }

    fn parts_mut(&mut self, each: &mut dyn FnMut(&mut dyn Object<P, Q>)) {
        if let Some(object) = self {
            each(object);
        }
    }
}

/// Many of one kind are that many parts (a Core's personas, a mind's activities, a view's items).
impl<P, Q, T: Object<P, Q>> Object<P, Q> for Vec<T> {
    fn name(&self) -> &'static str {
        "each"
    }

    fn parts(&self, each: &mut dyn FnMut(&dyn Object<P, Q>)) {
        for object in self {
            each(object);
        }
    }

    fn parts_mut(&mut self, each: &mut dyn FnMut(&mut dyn Object<P, Q>)) {
        for object in self {
            each(object);
        }
    }
}

/// Declare an object's parts once: the fields named are visited in the order written, by both visitors, so a
/// part that holds state cannot be in one walk and missing from another.
///
/// ```ignore
/// impl Object<Tier, Bytes> for Stream {
///     fn name(&self) -> &'static str { "stream" }
///     object_parts!(Tier, Bytes; blocks, tokens, genome, learning);
/// }
/// ```
#[macro_export]
macro_rules! object_parts {
    ($place:ty, $quantity:ty; $($field:ident),+ $(,)?) => {
        fn parts(&self, each: &mut dyn FnMut(&dyn $crate::object::Object<$place, $quantity>)) {
            $(each(&self.$field);)+
        }

        fn parts_mut(&mut self, each: &mut dyn FnMut(&mut dyn $crate::object::Object<$place, $quantity>)) {
            $(each(&mut self.$field);)+
        }
    };
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::component::Urgency;
    use crate::place::{Bytes, Row, Varies};
    use continuum_flow::Qos;
    use std::time::Duration;

    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    enum Tier {
        Ram,
    }

    /// A leaf with state: it holds bytes, wants at an urgency, and answers a suspend as told.
    struct Leaf {
        name: &'static str,
        held: u64,
        urgency: Urgency,
        answers: Kept,
        asked: u32,
        awake: bool,
    }

    impl Leaf {
        fn new(name: &'static str, held: u64) -> Self {
            Self { name, held, urgency: Urgency::Content, answers: Kept::Done, asked: 0, awake: true }
        }
    }

    impl Object<Tier, Bytes> for Leaf {
        fn name(&self) -> &'static str {
            self.name
        }

        fn own_report(&self, into: &mut Report<Tier, Bytes>) {
            into.row(Row { place: Tier::Ram, held: Bytes(self.held), want: Bytes(self.held), varies: Varies::Fixed { why: "a test leaf" }, qos: Qos::Work, waited: Duration::ZERO });
        }

        fn own_need(&self) -> Need {
            Need { urgency: self.urgency, waiting: 0 }
        }

        fn own_suspend(&mut self) -> Kept {
            self.asked += 1;
            if self.answers.is_done() {
                self.awake = false;
            }
            self.answers
        }

        fn own_resume(&mut self) -> Kept {
            self.awake = true;
            Kept::Done
        }
    }

    /// A leaf with no state of its own: it writes no code past its name.
    struct Plain;

    impl Object<Tier, Bytes> for Plain {
        fn name(&self) -> &'static str {
            "plain"
        }
    }

    /// A parent of two kinds of part and many of a third, with one byte of its own, recording the order it was
    /// asked in against its parts.
    struct Parent {
        first: Leaf,
        plain: Plain,
        many: Vec<Leaf>,
        maybe: Option<Leaf>,
        sealed_after_parts: Option<bool>,
        woke_before_parts: Option<bool>,
    }

    impl Parent {
        fn new() -> Self {
            Self { first: Leaf::new("first", 10), plain: Plain, many: vec![Leaf::new("a", 1), Leaf::new("b", 2)], maybe: None, sealed_after_parts: None, woke_before_parts: None }
        }
    }

    impl Object<Tier, Bytes> for Parent {
        fn name(&self) -> &'static str {
            "parent"
        }

        object_parts!(Tier, Bytes; first, plain, many, maybe);

        fn own_report(&self, into: &mut Report<Tier, Bytes>) {
            into.row(Row { place: Tier::Ram, held: Bytes(100), want: Bytes(100), varies: Varies::Fixed { why: "its own" }, qos: Qos::Work, waited: Duration::ZERO });
        }

        fn own_suspend(&mut self) -> Kept {
            self.sealed_after_parts = Some(!self.first.awake && self.many.iter().all(|leaf| !leaf.awake));
            Kept::Done
        }

        fn own_resume(&mut self) -> Kept {
            self.woke_before_parts = Some(!self.first.awake);
            Kept::Done
        }
    }

    fn held(object: &dyn Object<Tier, Bytes>) -> u64 {
        let mut report = Report::default();
        object.report(&mut report);
        report.rows().iter().map(|row| row.held.0).sum()
    }

    // what this catches: a part left out of the walk. Every method must reach every declared part, through
    // fields, a Vec and an Option, with the parent's own state counted once.
    #[test]
    fn one_call_on_the_parent_reaches_every_part() {
        let mut parent = Parent::new();
        assert_eq!(held(&parent), 100 + 10 + 1 + 2);
        parent.maybe = Some(Leaf::new("maybe", 7));
        assert_eq!(held(&parent), 100 + 10 + 1 + 2 + 7);

        parent.many[1].urgency = Urgency::Urgent;
        assert_eq!(parent.need().urgency, Urgency::Urgent);

        let mut shape = Vec::new();
        parent.describe(0, &mut |line| shape.push((line.depth, line.name)));
        assert_eq!(shape, [(0, "parent"), (1, "first"), (1, "plain"), (1, "each"), (2, "a"), (2, "b"), (1, "maybe"), (2, "maybe")]);
    }

    // what this catches: a parent sealing before its parts are preserved, or a part waking before its parent
    // is there (a restart that restores a view before the stream it renders into).
    #[test]
    fn parts_sleep_before_their_parent_and_wake_after_it() {
        let mut parent = Parent::new();
        assert_eq!(parent.suspend(), Kept::Done);
        assert_eq!(parent.sealed_after_parts, Some(true));
        assert_eq!(parent.resume(), Kept::Done);
        assert_eq!(parent.woke_before_parts, Some(true));
        assert!(parent.first.awake && parent.many.iter().all(|leaf| leaf.awake));
    }

    // what this catches: a walk that stops at the first pending or refusing part, so the moves behind it never
    // start and a suspend costs the sum of its parts; and a parent sealing over an unfinished part.
    #[test]
    fn every_part_is_asked_even_when_one_is_pending_or_refuses() {
        let mut parent = Parent::new();
        parent.first.answers = Kept::Pending;
        assert_eq!(parent.suspend(), Kept::Pending);
        assert_eq!(parent.many.iter().map(|leaf| leaf.asked).collect::<Vec<_>>(), [1, 1]);
        assert_eq!(parent.sealed_after_parts, None);

        parent.many[0].answers = Kept::Refused { part: "a", why: "in a test" };
        assert_eq!(parent.suspend(), Kept::Refused { part: "a", why: "in a test" });
        assert_eq!(parent.many[1].asked, 2);

        parent.first.answers = Kept::Done;
        parent.many[0].answers = Kept::Done;
        assert_eq!(parent.suspend(), Kept::Done);
        assert_eq!(parent.sealed_after_parts, Some(true));
    }
}
