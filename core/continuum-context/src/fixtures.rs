//! Test fixtures shared by the crate's test modules (one owner per concern): a fixture item and a
//! source shaped like the M5's.

use crate::cause::{Cause, ElementId};
use crate::levels::{summarize, Shape};
use crate::source::{Item, Source};

/// A fixture occurrence at `key`: its id from the key, its cause unrecorded (these tests are about
/// levels and starts, not chains).
pub(crate) fn item(key: impl Into<String>, full: impl Into<String>, summary: Option<String>, pointer: Option<String>) -> Item<String> {
    let key = key.into();
    let mut item = Item::whole(ElementId::of(&[key.as_bytes()]), Cause::Unrecorded, key, full.into());
    item.summary = summary;
    item.pointer = pointer;
    item
}

/// A source shaped like the M5's: items keyed, each renderable in full or as a pointer, and, when
/// `shaped`, at its output summary level too (`levels::summarize`, `Shape::Output`).
pub(crate) struct Fake {
    pub name: &'static str,
    pub priority: u8,
    pub items: Vec<(String, String)>,
    pub retired: Vec<(String, String)>,
    pub shaped: bool,
    /// Its items are states, each ended by `[<key> ended]` once it is no longer offered.
    pub states: bool,
    /// The keys of items made in her mind room: private.
    pub private: Vec<String>,
    /// Where an item came from, by key, when the source names it.
    pub attributed: Vec<(String, crate::attribution::Attribution)>,
}

impl Fake {
    pub fn new(name: &'static str, priority: u8) -> Self {
        Self { name, priority, items: Vec::new(), retired: Vec::new(), shaped: false, states: false, private: Vec::new(), attributed: Vec::new() }
    }

    /// The same source whose items carry their summary level.
    pub fn shaped(name: &'static str, priority: u8) -> Self {
        Self { shaped: true, ..Self::new(name, priority) }
    }

    /// The same source whose items are states (`Source::states`).
    pub fn states(name: &'static str, priority: u8) -> Self {
        Self { states: true, ..Self::new(name, priority) }
    }

    pub fn drop_item(&mut self, key: &str) {
        self.items.retain(|(k, _)| k != key);
    }

    /// An item she made in her mind room.
    pub fn push_private(&mut self, key: &str, text: &str) {
        self.private.push(key.to_owned()); // cold: a fixture only tests call
        self.push(key, text);
    }

    /// An item whose content came from `attribution`; `None` takes its attribution away.
    pub fn push_attributed(&mut self, key: &str, text: &str, attribution: Option<crate::attribution::Attribution>) {
        self.attributed.retain(|(k, _)| k != key);
        if let Some(attribution) = attribution {
            self.attributed.push((key.to_owned(), attribution)); // cold: a fixture only tests call
        }
        self.push(key, text);
    }

    pub fn push(&mut self, key: &str, text: &str) {
        match self.items.iter_mut().find(|(k, _)| k == key) {
            Some(item) => item.1 = text.to_owned(),
            None => self.items.push((key.to_owned(), text.to_owned())),
        }
    }
}

impl Source<String> for Fake {
    fn name(&self) -> &str {
        self.name
    }
    fn priority(&self) -> u8 {
        self.priority
    }
    fn items(&self) -> Vec<Item<String>> {
        self.items
            .iter()
            .map(|(key, text)| {
                let summary = if self.shaped { summarize(text, Shape::Output) } else { None };
                let visibility = if self.private.contains(key) { crate::perceived::Visibility::Private } else { crate::perceived::Visibility::Shared };
                let item = item(key, text, summary, Some(format!("[{key}: {} chars, reopen by key]", text.len()))).with_visibility(visibility); // cold: a fixture only tests call
                match self.attributed.iter().find(|(k, _)| k == key) {
                    Some((_, attribution)) => item.with_attribution(*attribution, visibility),
                    None => item,
                }
            })
            .collect()
    }
    fn states(&self) -> bool {
        self.states
    }
    fn ended(&self, key: &str) -> Option<String> {
        Some(format!("[{key} ended]"))
    }
    fn retired(&self) -> Vec<Item<String>> {
        self.retired
            .iter()
            .map(|(key, text)| item(key, text, None, Some(text.to_owned()))) // cold: a fixture only tests call
            .collect()
    }

    fn fold(&self, _folded: &[Item<String>]) -> Option<String> {
        None // a fixture that does not exercise folding
    }
}
