//! A lesson riding ordinary decodes (MIND-PARTS.md §8c; the fork's `llama_opt_lesson`): her shadow is the
//! context's trainable adapter, and her labelled rows ride the serving batch beside every other mind's rows
//! ([`Batch::push_labelled`]). Each labelled step adds its share of the lesson's gradient; the step that completes
//! the lesson commits one optimizer step. The graph shares serving compute. The retained lease covers
//! native optimizer allocations, while the gene block owns its mapped moments.

use std::num::NonZeroU32;

use super::*;

impl Learner<'_, '_> {
    /// Make `shadow` the context's trainable adapter: her labelled rows train it from the next step on. Selecting
    /// another mind's shadow keeps each one's optimizer moments (the fork keeps one optimizer per shadow).
    pub fn select(&mut self, shadow: &Shadow) -> Result<(), LearnRefusal> {
        let data = {
            let holder = self.holder();
            let key = ShadowKey::of(&shadow.adapter);
            if holder.shadows.get(key).is_none() {
                return Err(LearnRefusal { step: "select_shadow", message: "the shadow is not retained on this context".into() });
            }
            holder.selected = Some(key);
            holder.optimizer = optimizer_params(shadow.optimizer);
            std::ptr::from_mut(holder).cast::<c_void>()
        };
        let mut params = shadow_params(shadow, data, self.replaces);
        // Only the serving arena is shared. Native optimizer growth still asks this shadow's lease.
        params.workspace_admission = None;
        params.workspace_admission_data = std::ptr::null_mut();
        // exact, so a lesson longer than one window can walk ([`super::Walking`]); the per-step lesson never reads it
        params.walk_exact = true;
        // her optimizer state in her gene's block when she has one (`storage.rs`), else native code allocates it
        if let Some(store) = &shadow.storage {
            params.static_storage = Some(super::storage::give);
            params.static_storage_data = std::ptr::from_ref(&**store).cast_mut().cast::<c_void>();
        }
        if unsafe { sys::llama_opt_init(self.ctx.as_ptr(), self.ctx.model.as_ptr(), params) } {
            Ok(())
        } else {
            Err(self.refusal("select_shadow"))
        }
    }

    /// The next `rows` labelled rows decoded on this context are one lesson for the selected shadow.
    pub fn open_lesson(&mut self, rows: NonZeroU32) -> Result<(), LearnRefusal> {
        if unsafe { sys::llama_opt_lesson(self.ctx.as_ptr(), i64::from(rows.get())) } {
            Ok(())
        } else {
            Err(self.refusal("open_lesson"))
        }
    }

    /// Drop the open lesson's partial gradient: nothing commits, her optimizer moments stay.
    pub fn cancel_lesson(&mut self) -> Result<(), LearnRefusal> {
        if unsafe { sys::llama_opt_lesson(self.ctx.as_ptr(), 0) } {
            Ok(())
        } else {
            Err(self.refusal("cancel_lesson"))
        }
    }

    /// The optimizer steps `shadow` has committed on this context.
    pub fn committed(&mut self, shadow: &Shadow) -> i64 {
        unsafe { sys::llama_opt_shadow_steps(self.ctx.as_ptr(), shadow.adapter.ptr.as_ptr()) }
    }
}
