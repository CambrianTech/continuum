//! Open views: the paging cursors of a mind working through data larger than its window.
//!
//! A file of a few hundred lines, or a saved tool result, is read in pages. What she has
//! read of it used to live only in the conversation history that carried each page, and
//! the history fit drops the oldest messages first. Measured on the M5, 2026-10-17: Benchy
//! held a card that needed a 498-line, 22 KB file (`core/source-hygiene/src/lib.rs`); her
//! prompt asked for ~66k tokens against a 34,560-token window, the fit dropped 5 of 9
//! history messages including her earlier reads, and every turn she re-read the file from
//! line 1 and never reached the write. A bigger window only moves that wall; a mind with a
//! 5,000-token window hits it on the first page (Joel: "paging cursors", "Positron needs to
//! deliver this common interface to large data").
//!
//! So working memory keeps, per view, what it is, how big it is, which line ranges she has
//! read (merged), and the handle of the saved whole result when there is one. It is state
//! of working memory, checkpointed with it, and rendered every turn as one line per view in
//! the required notices, which the history fit never drops. It is filled from the typed
//! acts at the receipt seam ([`OpenViews::note_acts`]); nothing here re-reads prose a
//! producer did not define as its own format.

use crate::ai::types::ResultCustody;
use crate::cognition::act_observe::{Observation, ToolVerb};
use crate::cognition::tool_executor::tool_output::TOOL_OUTPUT;
use crate::cognition::working_memory::ActSeq;
use crate::sdk_codegen::VerbRef;
use continuum_hands::modules::code_commands::{CodeEditParams, CodeWriteParams};
use serde::Deserialize;

/// The verb her open views name for paging a file.
const CODE_READ: VerbRef<continuum_hands::modules::code_commands::CodeRead> = VerbRef::in_hands();

/// What a view is OF.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, serde::Serialize, serde::Deserialize)]
pub enum ViewSubject {
    /// A file in the checkout she is rooted at, by the path `code/read` reported.
    File { path: String },
    /// A tool result saved whole because it was larger than her share for one result.
    Output { handle: String },
}

/// One open view: a large thing she is working through, and how far.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct OpenView {
    pub subject: ViewSubject,
    /// The command that opened it (`code/read`, `code/shell`, ...).
    pub label: String,
    /// Lines in the whole thing, when its producer said.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub total_lines: Option<u32>,
    /// The 1-based inclusive line ranges she has been shown, sorted and merged.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub seen: Vec<(u32, u32)>,
    /// Where the whole result of the read that last opened it is saved, when it was larger
    /// than what she was shown (`ResultCustody::Pointer`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub handle: Option<String>,
    /// The receipt `#seq` that last touched this view; the oldest leaves first.
    pub touched_seq: u64,
    /// The acting root she stood at (a card's checkout), so a path means the file in THAT
    /// checkout; `None` = her own workspace.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scope: Option<String>,
    /// Intent stated before the read, not a conclusion drawn from its result. Offered only
    /// in the whole representation; the shared context allocator decides its visibility.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    /// The room she had that thought in. Her thought lives in that activity's stream, so only that stream's
    /// view offers it with the cursor; every other stream of hers gets the cursor alone (the M5, 2026-12-30: a
    /// new video room's first look prefilled 45k chars of intents from three other activities, 40% of its
    /// prompt). `None` (kept before rooms were) belongs to no activity (`context_streams::activity::holds`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub noted_in: Option<uuid::Uuid>,
    /// What her hands have done with it: seen, read, or being edited ([`ViewWork`]).
    #[serde(default, skip_serializing_if = "ViewWork::is_seen")]
    pub work: ViewWork,
}

impl OpenView {
    /// Whether it is the view of `subject` from `scope`: what a view is known by, never when it was touched (every file one
    /// receipt opened has that receipt's number).
    fn is_of(&self, subject: &ViewSubject, scope: Option<&str>) -> bool {
        self.subject == *subject && self.scope.as_deref() == scope
    }
}

/// What her hands have done with a view, one state: an edit always has the read her view keeps
/// beside it, so "edited but nothing read to keep" cannot be represented.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum ViewWork {
    /// Open, nothing of it read whole or edited (a saved output she pages, a read that failed).
    #[default]
    Seen,
    /// Read: the read her view would keep.
    Read(KeptRead),
    /// Edited from this checkout after `read`: her edit of it is open while the view is open where
    /// her hands stand, and her view keeps `read` whole through a turnover
    /// ([`OpenViews::working_reads`]).
    Editing { read: KeptRead, edited: ActSeq },
}

impl ViewWork {
    fn is_seen(&self) -> bool {
        *self == Self::Seen
    }

    /// After a read of it.
    fn read(self, read: KeptRead) -> Self {
        match self {
            Self::Seen => Self::Read(read),
            Self::Read(kept) => Self::Read(kept.or(read)),
            Self::Editing { read: kept, edited } => Self::Editing { read: kept.or(read), edited },
        }
    }

    /// After an edit of it at `edited`. A file she never read opens no edit: no read of it is hers
    /// to keep.
    fn edited(self, edited: ActSeq) -> Self {
        match self {
            Self::Seen => Self::Seen,
            Self::Read(read) | Self::Editing { read, .. } => Self::Editing { read, edited },
        }
    }
}

/// One read of a file her view may keep whole while she edits it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct KeptRead {
    /// The act that read it.
    pub seq: ActSeq,
    /// It showed every line: a later partial read (one region, her newest look) never replaces it,
    /// or a turnover would keep a page and collapse the file (Aris on the M5, 2026-11-14: a whole
    /// read at 00:28Z, then five reads of single regions).
    pub whole: bool,
}

impl KeptRead {
    /// The read to keep of this and a `newer` one: the newer, unless it is a region and this
    /// showed the whole file.
    fn or(self, newer: Self) -> Self {
        if newer.whole || !self.whole { newer } else { self }
    }
}

/// Storage retention in records, not a prompt budget. Cursor and intent costs are measured
/// separately by the shared context allocator. The ninth view evicts the least recently
/// touched record; this bound must never be used to estimate its rendered cost.
// derived-or-floor: a count of retained records in her own state, never prompt tokens
const OPEN_VIEWS_KEPT: usize = 8;

/// The open views of one mind, least recently touched first.
#[derive(Debug, Clone, Default)]
pub struct OpenViews {
    views: Vec<OpenView>,
}

impl OpenViews {
    /// Her saved views, one per thing she has open: a view another build wrote and this one put back may be of a file she
    /// has opened again since, and then the freshest stands (Codex on #6610).
    pub fn from_saved(mut saved: Vec<OpenView>) -> Self {
        saved.sort_by_key(|v| v.touched_seq);
        let mut views: Vec<OpenView> = Vec::with_capacity(saved.len());
        for view in saved {
            views.retain(|older| !older.is_of(&view.subject, view.scope.as_deref()));
            views.push(view);
        }
        let mut this = Self { views };
        this.evict_over_kept();
        this
    }

    pub fn saved(&self) -> Vec<OpenView> {
        self.views.clone()
    }


    /// Record what one receipt's acts opened or paged. Returns whether any view changed.
    pub fn note_acts(&mut self, acts: &[Observation], seq: u64, scope: Option<&str>) -> bool {
        let mut changed = false;
        for act in acts {
            changed |= self.note_act(act, seq, scope);
        }
        changed
    }

    fn note_act(&mut self, act: &Observation, seq: u64, scope: Option<&str>) -> bool {
        let result = &act.output.result;
        if act.output.verb == ToolVerb::Read {
            return self.note_file_read(act, seq, scope);
        }
        if matches!(act.output.verb, ToolVerb::Edit | ToolVerb::Write) {
            return self.note_edit(act, seq, scope);
        }
        let name = crate::ai::tool_dialect::resolve_wire_name(&act.call.name);
        if name == TOOL_OUTPUT.canonical() {
            return self.note_output_page(act, seq);
        }
        // Any other result saved whole because it was too big to show: open it as an output,
        // successful or not (a failing build's log is exactly what gets paged).
        if let ResultCustody::Pointer { handle } = &result.custody {
            let subject = ViewSubject::Output { handle: handle.clone() };
            let view = self.view_mut(subject, &name, seq, scope);
            view.touched_seq = seq;
            return true;
        }
        false
    }

    /// A `code/read`: the range she was shown, from the read's own header when she was shown
    /// all of it, and from the gutter numbers of the head she was shown when it was stored.
    fn note_file_read(&mut self, act: &Observation, seq: u64, scope: Option<&str>) -> bool {
        if !act.completed_successfully() {
            return false;
        }
        let result = &act.output.result;
        let header = crate::cognition::result_store::result_scalars(&result.content);
        let field_u32 = |key: &str| -> Option<u32> {
            header.as_ref()?.get(key)?.as_u64().and_then(|n| u32::try_from(n).ok())
        };
        let Some(path) = header
            .as_ref()
            .and_then(|h| h.get("file_path")?.as_str().map(one_spelling))
            .or_else(|| act.call.input.get("file_path")?.as_str().map(one_spelling))
        else {
            return false;
        };
        let shown = match &result.custody {
            ResultCustody::Pointer { .. } => {
                let mut numbers =
                    result.content.lines().filter_map(crate::code::file_engine::gutter_line_number);
                numbers.next().map(|first| (first, numbers.last().unwrap_or(first))) // unwrap_or: a one-line head ends where it starts
            }
            _ => match (field_u32("start_line"), field_u32("end_line"), field_u32("lines_returned")) {
                (Some(start), Some(end), Some(returned)) if returned > 0 && end >= start => Some((start, end)),
                _ => None,
            },
        };
        let view = self.view_mut(ViewSubject::File { path }, "code/read", seq, scope);
        view.touched_seq = seq;
        if let Some(total) = field_u32("total_lines") {
            view.total_lines = Some(total);
        }
        if let Some(range) = shown {
            merge_range(&mut view.seen, range);
        }
        // A paged read names the handle its rest is saved under; an inline read that showed the
        // WHOLE file names its own, so a file folded out of her view is reopened, never read again
        // (the M5, 2026-11-10: 20 identical re-reads, 2,876 s; Atlas read one 666-line file 4x).
        // A partial inline read keeps the handle already named: its own covers only its range.
        let whole_file = shown.zip(field_u32("total_lines")).is_some_and(|((start, end), total)| start <= 1 && end >= total);
        view.work = view.work.read(KeptRead { seq: ActSeq(seq), whole: whole_file });
        view.handle = match (&result.custody, whole_file) {
            (ResultCustody::Pointer { handle }, _) => Some(handle.clone()),
            (ResultCustody::Whole { handle }, true) => Some(handle.clone()),
            _ => view.handle.take(),
        };
        true
    }

    /// An edit or write of a file she has open from this checkout: her edit of it is open
    /// ([`ViewWork::Editing`]). Matched by the file, whichever spelling (relative to the
    /// checkout or absolute) the read and the edit used; an edit of a file she never read opens
    /// nothing, since no read of it is hers to keep.
    fn note_edit(&mut self, act: &Observation, seq: u64, scope: Option<&str>) -> bool {
        if !act.completed_successfully() {
            return false;
        }
        // Her call as the tool decoded it: an applied act's input is its typed params.
        let target = match act.output.verb {
            ToolVerb::Edit => CodeEditParams::deserialize(&act.call.input).map(|params| params.file_path),
            ToolVerb::Write => CodeWriteParams::deserialize(&act.call.input).map(|params| params.file_path),
            _ => return false,
        };
        let Ok(target) = target else {
            return false; // not a code/edit or code/write call: a tool whose name only says "edit" or "write"
        };
        let edited = in_checkout(&target, scope);
        let mut changed = false;
        for view in self.views.iter_mut().filter(|view| view.scope.as_deref() == scope) {
            if matches!(&view.subject, ViewSubject::File { path } if in_checkout(path, scope) == edited) {
                view.work = view.work.edited(ActSeq(seq));
                changed = true;
            }
        }
        changed
    }

    /// The reads her view keeps whole for the change she is making where her hands stand (`scope`):
    /// each file she is editing, and each file she has read since the change opened (`since`, her
    /// last commit there; `None` when she has committed nothing there), one kept read per file
    /// whichever spellings name it (a whole read before a region, then the newest).
    ///
    /// Reads made to PREPARE an edit belong to the change too (Atlas on the M5, 2026-11-16
    /// 04:49-06:46Z, card 29f5cd07): a change needing two files read each in turn, the read of one
    /// collapsed the other, and he re-read smoke.rs nine acts running without reaching his edit.
    /// Bounded by the views she holds open and by the change: a commit closes it.
    pub fn working_reads(&self, scope: Option<&str>, since: Option<ActSeq>) -> Vec<ActSeq> {
        let mut kept: std::collections::BTreeMap<std::path::PathBuf, KeptRead> = std::collections::BTreeMap::new();
        let in_change = |read: &KeptRead| since.is_none_or(|opened| read.seq > opened);
        let editing = self.views.iter().filter(|view| view.scope.as_deref() == scope).filter_map(|view| match (&view.subject, view.work) {
            (ViewSubject::File { path }, ViewWork::Editing { read, .. }) => Some((in_checkout(path, scope), read)),
            (ViewSubject::File { path }, ViewWork::Read(read)) if in_change(&read) => Some((in_checkout(path, scope), read)),
            (ViewSubject::File { .. }, ViewWork::Seen | ViewWork::Read(_)) | (ViewSubject::Output { .. }, _) => None,
        });
        for (file, read) in editing {
            let held = kept.entry(file).or_insert(read);
            if (read.whole, read.seq) > (held.whole, held.seq) {
                *held = read;
            }
        }
        kept.into_values().map(|read| read.seq).collect()
    }

    /// A `tool/output` line range over a saved output: the requested range, clamped to the
    /// output's size, when the page came back whole. A page of a stored FILE read only
    /// touches that file's view: its line numbers are the saved result's, which open with a
    /// header line, not the file's.
    fn note_output_page(&mut self, act: &Observation, seq: u64) -> bool {
        let header = crate::cognition::result_store::result_scalars(&act.output.result.content);
        // The output she named, or, for a call by act number, the one the result echoes.
        let named = act.call.input.get("outputId").and_then(|v| v.as_str());
        let echoed = header.as_ref().and_then(|h| h.get("outputId")?.as_str());
        let Some(handle) = named.or(echoed) else {
            return false;
        };
        let Some(index) = self.views.iter().position(|v| {
            v.handle.as_deref() == Some(handle)
                || v.subject == ViewSubject::Output { handle: handle.to_owned() }
        }) else {
            return false;
        };
        let mut view = self.views.remove(index);
        view.touched_seq = seq;
        if act.completed_successfully() && matches!(view.subject, ViewSubject::Output { .. }) {
            let total = header.as_ref().and_then(|h| h.get("totalLines")?.as_u64()).and_then(|n| u32::try_from(n).ok());
            let truncated = header.as_ref().and_then(|h| h.get("truncated")?.as_bool()).unwrap_or(true); // unwrap_or: a page that does not say it came back whole is not counted as read
            let line = |key: &str| act.call.input.get(key)?.as_u64().and_then(|n| u32::try_from(n).ok());
            if total.is_some() {
                view.total_lines = total;
            }
            if let (Some(start), false) = (line("startLine"), truncated) {
                let end = line("endLine").unwrap_or(u32::MAX).min(total.unwrap_or(u32::MAX)); // unwrap_or: no endLine reads to the end of the output
                if end >= start {
                    merge_range(&mut view.seen, (start, end));
                }
            }
        }
        self.views.push(view);
        true
    }

    /// The view for `(scope, subject)`, moved to the most-recent end, or a new one.
    fn view_mut(&mut self, subject: ViewSubject, label: &str, seq: u64, scope: Option<&str>) -> &mut OpenView {
        let found = self
            .views
            .iter()
            .position(|v| v.is_of(&subject, scope));
        let view = match found {
            Some(index) => self.views.remove(index),
            None => OpenView {
                subject,
                label: label.to_owned(),
                total_lines: None,
                seen: Vec::new(),
                handle: None,
                touched_seq: seq,
                scope: scope.map(str::to_owned),
                note: None,
                noted_in: None,
                work: ViewWork::Seen,
            },
        };
        self.views.push(view);
        self.evict_over_kept();
        let last = self.views.len() - 1;
        &mut self.views[last]
    }

    fn evict_over_kept(&mut self) {
        if self.views.len() > OPEN_VIEWS_KEPT {
            let excess = self.views.len() - OPEN_VIEWS_KEPT;
            self.views.drain(..excess);
        }
    }

    /// Retain the intent preceding this receipt without applying a source-local budget.
    /// Visibility of this detail belongs to the shared context allocation.
    pub fn annotate(&mut self, seq: u64, label: &str, room: uuid::Uuid) -> bool {
        let note = label.split_whitespace().collect::<Vec<_>>().join(" ");
        if note.is_empty() {
            return false;
        }
        let mut changed = false;
        for view in self.views.iter_mut().filter(|v| v.touched_seq == seq) {
            if view.note.as_deref() != Some(note.as_str()) || view.noted_in != Some(room) {
                view.note = Some(note.clone());
                view.noted_in = Some(room);
                changed = true;
            }
        }
        changed
    }

    /// The banner her open views are listed under.
    pub fn banner() -> String {
        format!(
            "[open views] Files and outputs I have open, and which lines of each I have read \
             (kept across turns and restarts; not a message from anyone). {CODE_READ} with \
             start_line/end_line pages a file; {TOOL_OUTPUT} with outputId and startLine/endLine \
             pages an output:"
        )
    }

    /// Each visible view's stable key, whole representation and resolvable cursor. Planning
    /// prose is detail, never part of the mandatory cursor floor (FOCUS-CONTRACT rules 1–3).
    /// A view's intent is part of its whole representation only where `thought_here` says the room it was
    /// noted in is the reading stream's own.
    pub fn lines(&self, scope: Option<&str>, thought_here: impl Fn(Option<uuid::Uuid>) -> bool) -> Vec<ViewLine> {
        let mut visible: Vec<&OpenView> = self.views.iter().filter(|v| visible_from(v, scope)).collect();
        visible.sort_by(|a, b| a.subject.cmp(&b.subject));
        visible.into_iter().map(|view| {
            let pointer = render_cursor(view);
            let full = match view.note.as_ref().filter(|_| thought_here(view.noted_in)) {
                Some(note) => format!("{pointer}; intent before this read: \"{note}\""),
                None => pointer.clone(),
            };
            ViewLine { key: view_key(view), full, pointer, touched_seq: view.touched_seq }
        }).collect()
    }

    /// The keys of views her hands cannot see from `scope` (they stand in another checkout):
    /// her context view retires them, and offers them again when her hands return.
    pub fn out_of_scope(&self, scope: Option<&str>) -> Vec<String> {
        self.views.iter().filter(|v| !visible_from(v, scope)).map(view_key).collect()
    }

    #[cfg(test)]
    pub fn render(&self, scope: Option<&str>) -> Option<String> {
        let lines = self.lines(scope, |_| true);
        if lines.is_empty() {
            return None;
        }
        let mut out = Self::banner();
        for line in lines {
            out.push_str("\n- ");
            out.push_str(&line.full);
        }
        Some(out)
    }
}

/// One open view as her view renders it: its key, its whole and pointer lines, and the act that
/// last read it (its cause).
pub struct ViewLine {
    pub key: String,
    pub full: String,
    pub pointer: String,
    pub touched_seq: u64,
}

fn visible_from(view: &OpenView, scope: Option<&str>) -> bool {
    view.scope.is_none() || view.scope.as_deref() == scope
}

fn view_key(view: &OpenView) -> String {
    // An unscoped view is visible from every checkout.
    let scope = match view.scope.as_deref() {
        Some(scope) => scope,
        None => "*",
    };
    match &view.subject {
        ViewSubject::File { path } => format!("{scope}/file/{path}"),
        ViewSubject::Output { handle } => format!("{scope}/output/{handle}"),
    }
}

/// One spelling per file: `./core/x` and `core/x` are the same file, so they are one view (the
/// M5, 2026-11-10: her ledger listed one file under both spellings).
fn one_spelling(path: &str) -> String {
    std::path::Path::new(path)
        .components()
        .filter(|component| !matches!(component, std::path::Component::CurDir))
        .collect::<std::path::PathBuf>()
        .to_string_lossy()
        .into_owned()
}

/// One file under one spelling from where her hands stand: a path relative to the checkout `scope`
/// joined to it, so `core/x.rs` and `<checkout>/core/x.rs` name the same file (the M5, 2026-11-14:
/// Aris's open views listed `deploy_actuator.rs` under both).
fn in_checkout(path: &str, scope: Option<&str>) -> std::path::PathBuf {
    let path = std::path::PathBuf::from(one_spelling(path));
    match scope {
        Some(root) if path.is_relative() => std::path::Path::new(root).join(path),
        _ => path,
    }
}

fn render_cursor(view: &OpenView) -> String {
    let mut line = match &view.subject {
        ViewSubject::File { path } => path.clone(),
        ViewSubject::Output { handle } => format!("output `{handle}` (from {})", view.label),
    };
    if let Some(total) = view.total_lines {
        line.push_str(&format!(", {total} lines"));
    }
    line.push_str(": ");
    let ranges = |rs: &[(u32, u32)]| rs.iter().map(|(a, b)| format!("{a}-{b}")).collect::<Vec<_>>().join(", ");
    if view.seen.is_empty() {
        line.push_str("not yet read past what was first shown");
    } else {
        line.push_str("read ");
        line.push_str(&ranges(&view.seen));
        // An unknown length leaves what is unread unknown: nothing is claimed about it.
        match view.total_lines.map(|total| unread_ranges(&view.seen, total)) {
            Some(unread) if unread.is_empty() => line.push_str(" (all of it)"),
            Some(unread) => {
                line.push_str("; not yet read ");
                line.push_str(&ranges(&unread));
            }
            None => {}
        }
    }
    if let (ViewSubject::File { .. }, Some(handle)) = (&view.subject, &view.handle) {
        line.push_str(&format!(" (that whole read is saved as output `{handle}`)"));
    }
    line
}

/// The saved results these views page, which must stay resolvable while a view is open.
pub fn view_handles(views: &[OpenView]) -> impl Iterator<Item = &str> {
    views.iter().filter_map(|v| match &v.subject {
        ViewSubject::Output { handle } => Some(handle.as_str()),
        ViewSubject::File { .. } => v.handle.as_deref(),
    })
}

/// Merge one inclusive range into sorted, merged ranges (touching ranges join).
fn merge_range(seen: &mut Vec<(u32, u32)>, (a, b): (u32, u32)) {
    seen.push((a.min(b), a.max(b)));
    seen.sort_unstable();
    let mut merged: Vec<(u32, u32)> = Vec::with_capacity(seen.len());
    for (start, end) in seen.drain(..) {
        match merged.last_mut() {
            Some(last) if start <= last.1.saturating_add(1) => last.1 = last.1.max(end),
            _ => merged.push((start, end)),
        }
    }
    *seen = merged;
}

/// The ranges of `1..=total` not covered by the merged `seen`.
fn unread_ranges(seen: &[(u32, u32)], total: u32) -> Vec<(u32, u32)> {
    let mut gaps = Vec::new();
    let mut next = 1u32;
    for &(start, end) in seen {
        if start > next && next <= total {
            gaps.push((next, (start - 1).min(total)));
        }
        next = next.max(end.saturating_add(1));
    }
    if next <= total {
        gaps.push((next, total));
    }
    gaps
}
