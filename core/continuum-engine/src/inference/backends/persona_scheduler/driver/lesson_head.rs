//! The lease on a stream whose pages another stream reads (IN-PROCESS-LEARNING.md, "One fork verb, three callers").
//!
//! A stream that took another's head reads the donor's whole pages below it where they lie (the fork's
//! `llama_persona_share`). While it does, the donor's rows below the head must not change, and the fork refuses by
//! name (`LLAMA_PERSONA_STATUS_LENT`) any cut that reaches them. So every path that cuts or empties a stream, or
//! hands it over at a stop, lets its readers go first (`let_go`): an open walk on one ends where its stream is, and
//! each reading stream is emptied. Her turn never waits on a reader. Today's reader is the branch her in-work rows
//! learn on (`in_work/branch.rs`), which empties itself after every step and is listed here only if that failed; a
//! lesson that takes her head is the next.

use continuum_persona_engine::engine::DecodeError;
use continuum_persona_engine::persona::PersonaId;

use super::Driver;

/// One lesson stream reading pages of the stream its turn was lived on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Head {
    donor: PersonaId,
    lesson: PersonaId,
}

impl Driver<'_, '_> {
    /// `lesson`'s stream reads `donor`'s pages and would not empty: every cut of hers lets it go first (`let_go`).
    pub(super) fn still_reads(&mut self, donor: PersonaId, lesson: PersonaId) {
        self.heads.push(Head { donor, lesson });
    }

    /// `donor`'s rows are about to be cut, emptied or handed over: every lesson reading her pages lets go first.
    pub(super) fn let_go(&mut self, donor: PersonaId) {
        if !self.heads.iter().any(|head| head.donor == donor) {
            return;
        }
        let reads = |heads: &[Head], lesson: PersonaId| heads.iter().any(|head| head.donor == donor && head.lesson == lesson);
        // a walk open on one of them ends where its stream is: the optimizer is its own until it does
        if self.learning.walking_as().is_some_and(|lesson| reads(&self.heads, lesson)) {
            self.drain_walk();
        }
        // each asked once, a handful of ids: one that will not empty stays on the list and says so where it was refused
        // (`empty_lesson_stream`), and the fork refuses her cut by name
        let mut at = 0;
        while let Some(head) = self.heads.iter().copied().skip(at).find(|head| head.donor == donor) {
            if self.empty_lesson_stream(head.lesson).is_err() {
                at = self.heads.iter().position(|kept| *kept == head).map_or(self.heads.len(), |here| here + 1); // map_or: a head no longer listed ends the pass
            }
        }
    }

    /// `lesson`'s stream holds nothing from now, wherever it is, and reads nobody's pages: bound, its sequence is
    /// emptied (the fork releases its borrow with its whole clear); parked, its blocks are dropped where they wait.
    pub(super) fn empty_lesson_stream(&mut self, lesson: PersonaId) -> Result<(), DecodeError> {
        let emptied = match self.engine.bound_mut(lesson).is_some() {
            true => self.engine.clear_bound(lesson),
            false => {
                self.parked.remove(&lesson); // dropped where it waits: its storage lets go of her pages as it goes
                Ok(())
            }
        };
        if emptied.is_ok() {
            self.heads.retain(|head| head.lesson != lesson);
            if let Some(stream) = self.engine.bound_mut(lesson) {
                stream.parts_mut().tokens.cut(0);
            }
        }
        continuum_base::probe!(class = "learning.lesson.head_let_go", lesson = %lesson.0, refused = ?emptied.as_ref().err(),
            "a lesson's stream let go of its mind's pages and holds nothing, or would not empty: it reads them still, and her next cut below them is refused by name");
        emptied
    }

    /// Whether `lesson`'s stream reads another stream's pages.
    pub(super) fn reads_a_head(&self, lesson: PersonaId) -> bool {
        self.heads.iter().any(|head| head.lesson == lesson)
    }
}
