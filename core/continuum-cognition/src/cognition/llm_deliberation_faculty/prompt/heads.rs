//! Her heads, one per activity (card 0ca40589). Each activity of a mind is its own engine stream, and the served
//! template renders her tool schemas first, so each stream's saved state begins with the head text THAT stream was
//! last sent. The faculty held one head for the whole mind until this: a head turned by an act in one activity
//! became the head of every activity, and a stream laid under earlier text was sent other text at its first bytes
//! and re-read whole (the M5, 2026-12-28 11:59Z on 55f52d15ce: one stream held 501,246 tokens, shared 2,252 and
//! rewrote 498,994, about 23 minutes of the Core, while 20 other streams reused what they held). A head belongs to
//! the view it heads, as her views belong to their activities (`views.rs`).

use std::collections::HashMap;

use continuum_persona_engine::protocol::ActivityId;

use super::tools_epoch::Replaced;
use crate::cognition::working_memory::held_tools::KeptHead;

/// One stream's head: what its epoch holds (the tool set it chose and the text it was sent with, changed only where
/// that head is), and the head its last offered prompt replaced until the engine answers or refuses it.
#[derive(Default)]
pub(in super::super) struct StreamHead {
    pub(in super::super) held: KeptHead,
    pub(in super::super) replaced: Option<Replaced>,
}

/// Her heads by activity: the one owner, so every site reads the head of the stream its act is sent on.
#[derive(Default)]
pub(in super::super) struct Heads(parking_lot::Mutex<HashMap<ActivityId, StreamHead>>);

impl Heads {
    /// Read or change `activity`'s head under one lock. The stream's first read places it from `resume` (what her
    /// checkpoint kept for that stream); it is never resumed a second time.
    pub(in super::super) fn with<R>(&self, activity: ActivityId, resume: impl FnOnce() -> KeptHead, change: impl FnOnce(&mut StreamHead) -> R) -> R {
        let mut heads = self.0.lock();
        let head = heads.entry(activity).or_insert_with(|| StreamHead { held: resume(), replaced: None });
        change(head)
    }

    /// A new surface: every head read so far is chosen afresh and never re-adopted from her checkpoint. A stream not
    /// read yet resumes what her checkpoint kept, as every stream does at spawn (the surface is built before any read).
    pub(in super::super) fn begin_again(&mut self) {
        for head in self.0.get_mut().values_mut() {
            *head = StreamHead::default();
        }
    }
}
