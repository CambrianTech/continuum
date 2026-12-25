//! Her views, one per activity (THE-WHOLE-MIND.md §7, "Focus"): each activity she works on is its
//! own FIFO of what she perceives there, and an act reads and extends only its own. Before this
//! the faculty held one view for every room she was in, so every activity's thoughts, results,
//! boards and walls piled into one prompt (the M5, 2026-12-02 checkpoints: Aris 259k chars, 52% her
//! own thoughts; Atlas 559k).

use std::collections::HashMap;

use continuum_context::view::View;
use continuum_persona_engine::protocol::ActivityId;

use crate::cognition::context_streams::ContextMessage;

/// Her views by activity: the one owner, so every site reads the view of the activity its act is in.
#[derive(Default)]
pub(in super::super) struct Views(parking_lot::Mutex<HashMap<ActivityId, View<ContextMessage>>>);

impl Views {
    /// Read `activity`'s view (`None` before its first).
    pub(in super::super) fn with<R>(&self, activity: ActivityId, read: impl FnOnce(Option<&View<ContextMessage>>) -> R) -> R {
        read(self.0.lock().get(&activity))
    }

    /// Read or change `activity`'s view: taken out of the map for the call (so `None` in, `Some`
    /// out places one; `Some` in, `None` out forgets it) and put back as the call leaves it, all
    /// under one lock.
    pub(in super::super) fn with_mut<R>(&self, activity: ActivityId, change: impl FnOnce(&mut Option<View<ContextMessage>>) -> R) -> R {
        let mut views = self.0.lock();
        let mut held = views.remove(&activity);
        let out = change(&mut held);
        if let Some(view) = held {
            views.insert(activity, view);
        }
        out
    }

    /// A prompt built on `activity`'s view reached the engine: every other view of hers on the same stream (`shares`)
    /// is held only as far as it begins like that one (`View::displaced_by`). One engine stream holds one prompt, so
    /// a mind in two rooms on one stream held each room's view in turn while both views said the engine held them
    /// (the M5, 2026-12-24). `kept` is handed the view that reached it, for her views kept elsewhere (the copies
    /// her checkpoint holds, a restart's among them, which no act has resumed here yet).
    pub(in super::super) fn displace(&self, activity: ActivityId, shares: impl Fn(ActivityId) -> bool, kept: impl FnOnce(&View<ContextMessage>)) {
        let mut views = self.0.lock();
        let Some(reached) = views.remove(&activity) else { return };
        for (_, view) in views.iter_mut().filter(|(other, _)| shares(**other)) {
            view.displaced_by(&reached);
        }
        kept(&reached);
        views.insert(activity, reached);
    }

    /// A test's one activity: the view of the only activity it ran in, read.
    #[cfg(test)]
    pub(in super::super) fn with_any<R>(&self, read: impl FnOnce(&View<ContextMessage>) -> R) -> Option<R> {
        let views = self.0.lock();
        assert!(views.len() <= 1, "a test reading 'its' view runs in one activity");
        views.values().next().map(read)
    }

    /// A test's one activity: the view of the only activity it ran in, changed.
    #[cfg(test)]
    pub(in super::super) fn with_any_mut<R>(&self, change: impl FnOnce(&mut View<ContextMessage>) -> R) -> Option<R> {
        let mut views = self.0.lock();
        assert!(views.len() <= 1, "a test changing 'its' view runs in one activity");
        views.values_mut().next().map(change)
    }
}
