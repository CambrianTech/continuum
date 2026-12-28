//! One epoch of a mind's model view: a stable head, then versioned events in arrival order.
//!
//! Within an epoch the view only grows at its end. A source whose rendering changes does not
//! rewrite its earlier block; its new version is appended and supersedes the old one. So
//! every act's prompt is the previous act's prompt plus a tail, and the engine reuses the
//! whole previous prefix. Superseded versions cost tokens until the view starts a new epoch
//! (`view::View::turn_over`), which re-renders from the sources rather than editing this one.

/// Names a block's producer and the item it renders: the source (the results ring, the kanban, recall, a
/// perception feed) and the item's key within it, as two fields. Spelled into one string and parsed back by
/// prefix, a source's ownership of her act loop was lost wherever another key carried it (the M5, 2026-12-05).
/// Saved as `source/key`, the form a checkpointed view already holds; parsed once, at restore.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, serde::Serialize, serde::Deserialize)]
#[serde(into = "String", try_from = "String")]
pub struct SourceId {
    source: String,
    key: String,
}

impl SourceId {
    pub fn new(source: &str, key: &str) -> Self {
        Self { source: source.to_owned(), key: key.to_owned() }
    }

    /// The source that produced it.
    pub fn source(&self) -> &str {
        &self.source
    }

    /// The item's key within its source.
    pub fn key(&self) -> &str {
        &self.key
    }

    /// Whether `source` produced it.
    pub fn is_of(&self, source: &str) -> bool {
        self.source == source
    }
}

impl std::fmt::Display for SourceId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}/{}", self.source, self.key)
    }
}

impl From<SourceId> for String {
    fn from(id: SourceId) -> Self {
        id.to_string() // cold: serde's `into = "String"`, run when a checkpointed view is saved
    }
}

/// A saved id with no `source/` before its key: a record no build wrote.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MalformedSourceId(pub String);

impl std::fmt::Display for MalformedSourceId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "a saved source id without a source: {:?}", self.0)
    }
}

impl TryFrom<String> for SourceId {
    type Error = MalformedSourceId;

    fn try_from(saved: String) -> Result<Self, Self::Error> {
        match saved.split_once('/') {
            Some((source, key)) => Ok(Self::new(source, key)),
            None => Err(MalformedSourceId(saved)),
        }
    }
}

/// What a block holds: plain text, or a caller's richer rendering (a role-tagged message).
/// The epoch compares blocks for equality and counts their characters; nothing else.
pub trait Block: Clone + PartialEq + std::hash::Hash {
    /// The block's text: what it costs and what its content hash is taken over.
    fn text(&self) -> &str;

    /// Characters this block costs the view, the unit [`Epoch::superseded_chars`] counts:
    /// characters, never bytes (bytes would weigh a non-ASCII block heavier than its twin and skew
    /// the one allocation).
    fn chars(&self) -> usize {
        self.text().chars().count()
    }
}

impl Block for String {
    fn text(&self) -> &str {
        self
    }
}

/// One rendered block: what a source said, and which of its versions this is.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Event<T = String> {
    pub source: SourceId,
    /// The occurrence this block renders (`crate::cause`); `None` for a source's fold block,
    /// which stands for a range of items.
    pub element: Option<crate::cause::ElementId>,
    /// The level the view rendered it at: what a render receipt reports she was shown.
    pub level: crate::level::Level,
    pub version: u32,
    pub text: T,
    /// The source ended with this notice; turnover drops it entirely.
    pub retired: bool,
    /// Who may read it (`crate::perceived::Visibility`): a capture of what she was sent projects a
    /// private block away.
    #[serde(default)]
    pub visibility: crate::perceived::Visibility,
    /// Where the occurrence this block renders came from (`crate::attribution`): `None` for every other block, and
    /// for every block of a view saved before attributions were kept, which is never inferred from its text. Decoded as
    /// its type: a saved attribution that is not one fails the view's decode loudly, never read as none.
    #[serde(default)]
    pub attribution: Option<Box<crate::attribution::Attribution>>,
}

/// What [`Epoch::observe`] did with a source's current rendering.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Observed {
    /// Identical to the source's latest version: nothing appended, the view is unchanged.
    Unchanged,
    /// Appended as a new version at the end of the view.
    Appended { version: u32 },
}

/// A source's rendering as an epoch records it ([`Epoch::observe`]).
#[derive(Clone, Debug)]
pub struct Sighting<T> {
    pub source: SourceId,
    pub element: Option<crate::cause::ElementId>,
    pub level: crate::level::Level,
    pub text: T,
    pub visibility: crate::perceived::Visibility,
    pub attribution: Option<Box<crate::attribution::Attribution>>,
}

/// A point in an epoch's events: what [`Epoch::rewind`] returns it to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Mark {
    events: usize,
    superseded_chars: usize,
}

/// A mind's view for one epoch.
#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub struct Epoch<T = String> {
    id: u64,
    head: Vec<T>,
    events: Vec<Event<T>>,
    superseded_chars: usize,
}

impl<T: Block> Epoch<T> {
    /// A fresh epoch whose stable head (identity, policy, tool schemas) never changes within it.
    pub fn new(id: u64, head: Vec<T>) -> Self {
        Self { id, head, events: Vec::new(), superseded_chars: 0 }
    }

    pub fn id(&self) -> u64 {
        self.id
    }

    /// How many messages its stable head renders, ahead of every event.
    pub(crate) fn head_len(&self) -> usize {
        self.head.len()
    }

    /// Record a source's current rendering. Appends only when it differs from that source's
    /// latest version; never edits an earlier block.
    pub fn observe(&mut self, sighting: Sighting<T>) -> Observed {
        let Sighting { source, element, level, text, visibility, attribution } = sighting;
        // A private block names no attribution: its identity is her private metadata, kept out of every event she
        // saves exactly as its words are kept out of every capture (`crate::attribution::named`).
        let attribution = crate::attribution::named(visibility, attribution);
        let latest = self.events.iter().rposition(|e| e.source == source);
        if let Some(i) = latest {
            if self.events[i].text == text {
                // The same bytes now stand for another occurrence or level (a short item whose
                // pointer is itself, a re-read of unchanged content): the prompt is unchanged, so
                // nothing appends, but what the block IS updates in place, or a receipt would
                // report the old occurrence or level (Codex on #5639).
                let event = &mut self.events[i];
                event.element = element;
                event.level = level;
                // The same bytes standing for a private occurrence are private.
                event.visibility = event.visibility.with(visibility);
                // ...and where it came from is what this occurrence names, set or cleared: another review in the same
                // bytes is another review, never the old one's. Bytes that are private stay unnamed.
                event.attribution = crate::attribution::named(event.visibility, attribution);
                return Observed::Unchanged;
            }
            self.superseded_chars += self.events[i].text.chars();
        }
        let version = latest.map_or(0, |i| self.events[i].version + 1);
        self.events.push(Event { source, element, level, version, text, retired: false, visibility, attribution });
        Observed::Appended { version }
    }

    /// A source ended (a view closed, a result was revoked from her view): append a short
    /// superseding notice instead of deleting its block, so the prefix never moves. Removal of
    /// the tokens themselves happens at the next turnover; a privacy revocation that cannot
    /// wait for it is the caller's reason to turn over now.
    pub fn retire(&mut self, source: SourceId, notice: T) -> Observed {
        let Some(i) = self.events.iter().rposition(|e| e.source == source) else {
            return Observed::Unchanged;
        };
        if self.events[i].retired {
            return Observed::Unchanged;
        }
        self.superseded_chars += self.events[i].text.chars();
        let (element, version, visibility) = (self.events[i].element, self.events[i].version + 1, self.events[i].visibility);
        // A retirement notice is attributed to nothing it ended.
        self.events.push(Event { source, element, level: crate::level::Level::Pointer, version, text: notice, retired: true, visibility, attribution: None });
        Observed::Appended { version }
    }

    /// Where the view stands now, to [`Epoch::rewind`] to before anything is sent from it.
    pub(crate) fn mark(&self) -> Mark {
        Mark { events: self.events.len(), superseded_chars: self.superseded_chars }
    }

    /// Drop what was appended since `mark`. Only for an act whose prompt was never sent: the
    /// engine holds nothing past the mark, so nothing it cached moves.
    pub(crate) fn rewind(&mut self, mark: Mark) {
        self.events.truncate(mark.events);
        self.superseded_chars = mark.superseded_chars;
    }

    /// Whether a live block of this epoch renders `element`, at any level: one element, one
    /// occurrence, whatever key it arrived under.
    pub(crate) fn holds_element(&self, element: crate::cause::ElementId) -> bool {
        self.events.iter().any(|event| !event.retired && event.element == Some(element))
    }

    /// Whether a live block of this epoch renders `element` whole: what a repeat may point at,
    /// whichever source's key it arrived under.
    pub(crate) fn holds_element_whole(&self, element: crate::cause::ElementId) -> bool {
        self.events.iter().any(|event| !event.retired && event.element == Some(element) && event.level == crate::level::Level::Full)
    }

    /// The latest whole `source` showed, when it ended after showing it: those bytes still stand in this epoch's prompt
    /// under its retire notice, so a state that returns with the same bytes need not send them again (2f50b223, the M5,
    /// 2026-12-16: one 28,533-char wall post appended whole on each of six returns to its room).
    pub(crate) fn whole_before_ended(&self, source: &SourceId) -> Option<&T> {
        let mut ended = false;
        for event in self.events.iter().rev().filter(|event| &event.source == source) {
            ended |= event.retired;
            if !event.retired && event.level == crate::level::Level::Full {
                return ended.then_some(&event.text);
            }
        }
        None
    }

    /// Whether `source` has a version in this epoch.
    pub(crate) fn holds(&self, source: &SourceId) -> bool {
        self.events.iter().any(|e| &e.source == source)
    }

    /// Every block after the head, in prompt order, superseded versions included: what a render
    /// receipt projects.
    pub fn events(&self) -> &[Event<T>] {
        &self.events
    }

    /// The view in order: the head, then every event as it arrived.
    pub fn render(&self) -> impl Iterator<Item = &T> {
        self.head.iter().chain(self.events.iter().map(|e| &e.text))
    }

    /// [`Self::render`] with who may read each block: her head (identity, doctrine) is shared.
    pub fn render_visible(&self) -> impl Iterator<Item = (&T, crate::perceived::Visibility)> {
        let head = self.head.iter().map(|text| (text, crate::perceived::Visibility::Shared));
        head.chain(self.events.iter().map(|e| (&e.text, e.visibility)))
    }

    /// Where the blocks hers alone sit in [`Self::render`]'s order, each with the source it is from: what a capture
    /// of a prompt rendered from this epoch withholds. Read in the pass that renders it, never again later: a block
    /// shed or re-levelled afterwards is still in the prompt that was rendered.
    pub fn private_at(&self) -> impl Iterator<Item = (usize, &SourceId)> {
        let head = self.head.len();
        self.events.iter().enumerate().filter(|(_, e)| e.visibility == crate::perceived::Visibility::Private).map(move |(at, e)| (head + at, &e.source))
    }

    /// The characters the whole view costs, superseded versions included.
    pub fn chars(&self) -> usize {
        self.render().map(Block::chars).sum()
    }

    /// Characters held by versions a later version superseded: the price of never rewriting.
    pub fn superseded_chars(&self) -> usize {
        self.superseded_chars
    }
}

#[cfg(test)]
mod tests {
    // what this catches: a receipt reporting stale evidence when identical bytes change meaning:
    // a block first shown as a pointer whose whole is the same bytes, or a re-read of unchanged
    // content by a new occurrence (Codex on #5639). The prompt must not grow; the metadata must.
    #[test]
    fn identical_bytes_with_a_new_level_or_occurrence_update_the_block_without_appending() {
        use crate::cause::ElementId;
        use crate::level::Level;
        let mut e = Epoch::<String>::new(1, Vec::new());
        let (first, second) = (ElementId::of(&[b"read 1"]), ElementId::of(&[b"read 2"]));
        assert_eq!(e.observe(Sighting { source: src("open-views/a.rs"), element: Some(first), level: Level::Pointer, text: "a.rs: 3 lines".into(), visibility: crate::perceived::Visibility::Shared, attribution: None }), Observed::Appended { version: 0 });
        assert_eq!(e.observe(Sighting { source: src("open-views/a.rs"), element: Some(first), level: Level::Full, text: "a.rs: 3 lines".into(), visibility: crate::perceived::Visibility::Shared, attribution: None }), Observed::Unchanged);
        assert_eq!((e.events().len(), e.events()[0].level), (1, Level::Full), "same bytes, now its whole");
        assert_eq!(e.observe(Sighting { source: src("open-views/a.rs"), element: Some(second), level: Level::Full, text: "a.rs: 3 lines".into(), visibility: crate::perceived::Visibility::Shared, attribution: None }), Observed::Unchanged);
        assert_eq!((e.events().len(), e.events()[0].element), (1, Some(second)), "same bytes, now the newer occurrence");
    }

    /// A test block: whole, standing for no particular occurrence.
    fn seen(e: &mut Epoch<String>, source: SourceId, text: String) -> Observed {
        e.observe(Sighting { source, element: None, level: crate::level::Level::Full, text, visibility: crate::perceived::Visibility::Shared, attribution: None })
    }

    use super::*;

    fn src(s: &str) -> SourceId {
        match s.split_once('/') {
            Some((source, key)) => SourceId::new(source, key),
            None => SourceId::new(s, ""),
        }
    }

    fn joined(e: &Epoch) -> String {
        e.render().map(String::as_str).collect::<Vec<_>>().join("\n")
    }

    // what this catches: any act that rewrites an earlier block, which made every restored KV
    // page cold on the M5 (10-19: the results ring mid-prompt re-prefilled 17-29k tokens per act).
    #[test]
    fn within_an_epoch_every_act_only_appends() {
        let mut e = Epoch::<String>::new(1, vec!["identity".into(), "tools".into()]);
        let acts: [&[(&str, &str)]; 4] = [
            &[("kanban", "board v1"), ("ring", "result 1")],
            &[("kanban", "board v1"), ("ring", "result 1\nresult 2")],
            &[("kanban", "board v2"), ("ring", "result 1\nresult 2")],
            &[("recall", "a memory"), ("kanban", "board v2")],
        ];
        let mut previous = joined(&e);
        for act in acts {
            for (s, t) in act {
                seen(&mut e, src(s), t.to_string());
            }
            let now = joined(&e);
            assert!(now.starts_with(&previous), "an act rewrote the prefix:\n{previous}\n---\n{now}");
            previous = now;
        }
    }

    // what this catches: re-sending an unchanged block as new tokens.
    #[test]
    fn an_unchanged_source_appends_nothing() {
        let mut e = Epoch::<String>::new(1, vec![]);
        assert_eq!(seen(&mut e, src("kanban"), "v1".into()), Observed::Appended { version: 0 });
        assert_eq!(seen(&mut e, src("kanban"), "v1".into()), Observed::Unchanged);
        assert_eq!(seen(&mut e, src("kanban"), "v2".into()), Observed::Appended { version: 1 });
        assert_eq!(e.superseded_chars(), 2);
    }

    // what this catches: a whole-block source (open views, working memory) re-appending all of
    // itself when one item changes. Keyed per item, an act appends only what changed: replayed
    // on the M5's captures, whole-block keys grew the view ~19k chars per act.
    #[test]
    fn per_item_sources_append_only_the_item_that_changed() {
        let mut e = Epoch::<String>::new(1, vec![]);
        for view in ["a.rs", "b.rs", "c.rs"] {
            seen(&mut e, src(&format!("open-views/{view}")), format!("{view} v1 {}", "x".repeat(1000)));
        }
        let before: usize = e.chars();
        seen(&mut e, src("open-views/a.rs"), "a.rs v1 ".to_string() + &"x".repeat(1000));
        seen(&mut e, src("open-views/b.rs"), "b.rs v2".into());
        seen(&mut e, src("open-views/c.rs"), "c.rs v1 ".to_string() + &"x".repeat(1000));
        let after: usize = e.chars();
        assert_eq!(after - before, "b.rs v2".len(), "only the changed view was appended");
    }

    // what this catches: a closed view still read as open (no notice appended), or a close
    // that rewrites the prefix to drop the view.
    #[test]
    fn retiring_a_source_appends_its_notice_once() {
        let mut e = Epoch::<String>::new(1, vec![]);
        seen(&mut e, src("open-views/a.rs"), "a.rs contents".into());
        let before = joined(&e);
        assert_eq!(e.retire(src("open-views/a.rs"), "[closed a.rs]".into()), Observed::Appended { version: 1 });
        assert!(joined(&e).starts_with(&before));
        assert_eq!(e.retire(src("open-views/never-opened"), "[closed]".into()), Observed::Unchanged);
        assert_eq!(e.retire(src("open-views/a.rs"), "[closed a.rs]".into()), Observed::Unchanged, "retired once");
    }
}
