//! The loaded model's own declaration of a tool set, kept for as long as the model is loaded.
//!
//! A verb a mind gains after her prompt began is said in her view in the text her model's chat template writes
//! for its tools (`llama::ChatTemplates::declares`). That text is a function of the template and the tool set.
//! The template is this backend's for its whole life, so the answers are kept on the backend and go when it
//! does: another model, or this one loaded again, starts with none.

use std::collections::VecDeque;
use std::sync::Arc;

use parking_lot::Mutex;

/// How many tool sets' answers are kept. A bound on memory, not a tuned number: an answer not kept costs two
/// renders of a two-message conversation the next time it is asked, and each kept one is a tool set's JSON and
/// its declaration (a few kilobytes for a tail of a few verbs).
const KEPT: usize = 32;

/// The declarations asked of this backend's template, newest last.
#[derive(Default)]
pub(super) struct Declared {
    kept: Mutex<VecDeque<(String, Option<Arc<str>>)>>,
}

impl Declared {
    /// The kept answer for `tools` (a tool set as the request carries it): `Some(None)` is the template's kept
    /// answer that it gives no one clean declaration.
    pub(super) fn known(&self, tools: &str) -> Option<Option<Arc<str>>> {
        self.kept.lock().iter().find(|(asked, _)| asked == tools).map(|(_, said)| said.as_ref().map(Arc::clone))
    }

    /// Keep the template's answer for `tools`, dropping the oldest past the bound. Two askers of one new set
    /// both render and both keep: the second finds the first's and keeps nothing.
    pub(super) fn keep(&self, tools: &str, said: Option<&Arc<str>>) {
        let mut kept = self.kept.lock();
        if kept.iter().any(|(asked, _)| asked == tools) {
            return;
        }
        if kept.len() == KEPT {
            kept.pop_front();
        }
        kept.push_back((tools.to_owned(), said.map(Arc::clone))); // cold: once per new tool set while the model is loaded
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // what this catches (Codex on #6819): answers that outgrow their bound, an answer kept twice, and "no one
    // clean declaration" forgotten and asked of the template again on every act.
    #[test]
    fn answers_are_kept_once_within_the_bound_and_a_none_is_an_answer() {
        let declared = Declared::default();
        assert_eq!(declared.known("[a]"), None, "never asked");
        let said: Arc<str> = Arc::from("# Tools");
        declared.keep("[a]", Some(&said));
        declared.keep("[a]", None);
        assert_eq!(declared.known("[a]"), Some(Some(said)), "the first answer stands");
        declared.keep("[none]", None);
        assert_eq!(declared.known("[none]"), Some(None), "no declaration is an answer");
        (0..KEPT).for_each(|at| declared.keep(&format!("[{at}]"), None));
        assert_eq!(declared.kept.lock().len(), KEPT);
        assert_eq!(declared.known("[a]"), None, "the oldest went");
    }
}
