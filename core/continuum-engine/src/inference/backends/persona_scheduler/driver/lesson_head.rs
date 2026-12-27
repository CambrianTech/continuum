//! A lesson takes its mind's head (IN-PROCESS-LEARNING.md, "One fork verb, three callers", caller 1).
//!
//! A lesson's stream that holds nothing begins as the stream its turn was lived on stood at one of that stream's
//! kept points: the engine reads the donor's whole pages below the point where they lie and copies the page the
//! point lies in (the fork's `llama_persona_share_from`), and the lesson decodes forward only what follows. The
//! point is the donor's deepest at or below what the lesson's context shares with her, kept under the genes the
//! lesson is told under: her recurrent state exists nowhere else.
//!
//! The lease is this file's. While a lesson reads her pages the donor's rows below the head must not change, and
//! the fork refuses by name (`LLAMA_PERSONA_STATUS_LENT`) any cut that reaches them. So every path that cuts or
//! empties a stream, or hands it over at a stop, lets its lessons go first (`let_go`): an open walk on one ends
//! where its stream is, and each borrowing lesson stream is emptied, so its lesson told again reads its context
//! itself. Her turn never waits on a lesson. A donor that parks keeps lending (the fork
//! keeps her lent pages resident), and a head not taken is said by its reason, never as zero rows shared.

use continuum_persona_engine::engine::DecodeError;
use continuum_persona_engine::persona::PersonaId;
use continuum_persona_engine::turn::common_prefix;

use super::basis::Basis;
use super::history::CheckpointBody;
use super::Driver;

/// One lesson stream reading pages of the stream its turn was lived on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Head {
    donor: PersonaId,
    lesson: PersonaId,
}

/// Why a lesson took no head and reads its context itself.
#[derive(Debug, thiserror::Error)]
pub(super) enum NoHead {
    /// The stream its turn was lived on is not bound on this Core now.
    #[error("the stream its turn was lived on is not bound")]
    NotSeated,
    /// That stream wears other genes than the lesson is told under.
    #[error("that stream wears other genes")]
    OtherGenes,
    /// She keeps no point at or below what the lesson shares with her.
    #[error("she keeps no point at or below what they share")]
    NoPoint,
    /// Her point there was restored from a stop and its rows did not prove.
    #[error("her point there did not prove")]
    Unproven,
    /// The lesson's stream was not the active one.
    #[error("the lesson's stream was not the active one")]
    Unbound,
    /// The engine refused the head, changing nothing.
    #[error("the engine refused her head: {0}")]
    Refused(DecodeError),
    /// The head stood somewhere other than her point, or its record could not be written: the stream was emptied.
    #[error("the head stood somewhere other than her point")]
    Misplaced,
    /// And the stream would not empty: it reads her pages still.
    #[error("the head was misplaced and its stream would not empty: {0}")]
    Held(DecodeError),
}

impl Driver<'_, '_> {
    /// The active lesson stream, holding nothing, takes `donor`'s deepest kept point at or below what `context`
    /// shares with her: how many of `context`'s tokens it then holds. Refused by its reason, the stream left empty.
    pub(super) fn take_her_head(&mut self, donor: PersonaId, context: &[i32], basis: &Basis) -> Result<usize, NoHead> {
        let lesson = self.engine.active().ok_or(NoHead::Unbound)?;
        let her = self.engine.bound_mut(donor).filter(|_| donor != lesson).ok_or(NoHead::NotSeated)?;
        if her.parts().genome != *basis {
            return Err(NoHead::OtherGenes);
        }
        let history = &mut her.parts_mut().tokens;
        let shared = common_prefix(history.tokens(), context);
        let end = history.head_at_or_below(shared, basis).ok_or(NoHead::NoPoint)?;
        let mut snapshot = history.take_at(end).ok_or(NoHead::NoPoint)?;
        if !snapshot.prove_pending() {
            return Err(NoHead::Unproven); // that rung is lost, as at a rewind: the snapshot is dropped, never put back
        }
        let taken = snapshot.with_body(|body| match body {
            CheckpointBody::Sealed { blocks, rows, .. } => rows.read(|bytes| self.engine.take_head_from(donor, blocks, bytes)),
            CheckpointBody::Warm(blocks) => self.engine.take_head(donor, blocks),
        });
        // her point goes back on her ladder whatever the engine said: the share reads it, it never takes it
        if let Some(her) = self.engine.bound_mut(donor) {
            her.parts_mut().tokens.put_back(snapshot);
        }
        let stands = match taken {
            Ok(last) => last as usize + 1 == end, // u32 to usize: lossless on every target we build
            Err(refusal) => return Err(NoHead::Refused(refusal)),
        };
        let recorded = stands && self.record(|stream| stream.tokens.append(&context[..end])).is_ok();
        self.heads.push(Head { donor, lesson });
        if !recorded {
            // it stands somewhere other than the point it was given, or its record could not be written: emptied, never
            // decoded past a place nobody proved
            return Err(match self.empty_lesson_stream(lesson) {
                Ok(()) => NoHead::Misplaced,
                Err(held) => NoHead::Held(held),
            });
        }
        Ok(end)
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
