//! Where captures land: the one fixture-directory policy shared by every live capture
//! (persona turns, prompt and workspace captures) and their readers (replay, introspect,
//! datasets). Moved down from `persona::recorder` so cognition's captures name no persona
//! module.

use std::path::PathBuf;

/// Shared fixture policy for live capture and its readers: `relative` (e.g.
/// `fixtures/prompt-captures`) under the one resolved continuum home, so `$CONTINUUM_HOME`
/// moves every capture writer and reader together (card 3c8b03ae). No home, no captures.
pub fn fixture_dir(relative: &str) -> Option<PathBuf> {
    continuum_kernel::paths::continuum_home().ok().map(|home| home.join(relative))
}

/// Where prompt-call frames live: the `prompt-captures` scope of the `fixtures` disk class, one
/// directory per persona below it. The one place that scope is named; the writer, its retention and
/// every reader resolve it here.
pub fn prompt_class() -> std::io::Result<continuum_kernel::system_resources::disk_reporters::ClassWriter> {
    prompt_scope(continuum_kernel::system_resources::disk_reporters::ClassWriter::of("fixtures")?)
}

/// The prompt-captures scope of a `fixtures` class: the one place the scope is named.
fn prompt_scope(fixtures: continuum_kernel::system_resources::disk_reporters::ClassWriter) -> std::io::Result<continuum_kernel::system_resources::disk_reporters::ClassWriter> {
    fixtures.within(PROMPT_SCOPE)
}

const PROMPT_SCOPE: &str = "prompt-captures";

/// Where outside agents' calls live: the `external-captures` disk class, one directory per session. Its own class,
/// never a scope of the minds' `fixtures`, so it has its own pool under pressure and no reader of a mind's captures
/// can reach it by walking its root. A driver's own learning and replay read it; a resident's dataset never does.
pub fn external_class() -> std::io::Result<continuum_kernel::system_resources::disk_reporters::ClassWriter> {
    continuum_kernel::system_resources::disk_reporters::ClassWriter::of(EXTERNAL)
}

const EXTERNAL: &str = "external-captures";

/// Where decision logs live: the `decisions` disk class, one directory per decider's log. The one place it is named; the
/// writer, its retention and every reader resolve it here.
pub fn decision_class() -> std::io::Result<continuum_kernel::system_resources::disk_reporters::ClassWriter> {
    continuum_kernel::system_resources::disk_reporters::ClassWriter::of(DECISIONS)
}

const DECISIONS: &str = "decisions";

/// The decision class for an offline reader, from the rows boot registers.
pub fn decision_class_offline() -> std::io::Result<continuum_kernel::system_resources::disk_reporters::ClassWriter> {
    offline_row(DECISIONS).map(|row| row.writer())
}

/// The same scope for an offline reader (a tool, not the core): the `fixtures` row resolved from the rows boot registers
/// (`standard_tracked_dirs`), never a guessed path.
pub fn prompt_class_offline() -> std::io::Result<continuum_kernel::system_resources::disk_reporters::ClassWriter> {
    prompt_scope(offline_row("fixtures")?.writer())
}

/// A class row as boot registers it (`standard_tracked_dirs`), for an offline reader.
fn offline_row(class: &str) -> std::io::Result<std::sync::Arc<continuum_kernel::system_resources::disk_reporters::TrackedDir>> {
    let continuum = continuum_kernel::paths::continuum_home().map_err(std::io::Error::other)?;
    let home = continuum_kernel::paths::home_dir().ok_or_else(|| std::io::Error::other("no user home: the tracked rows cannot be resolved"))?;
    let rows = continuum_kernel::system_resources::disk_reporters::standard_tracked_dirs(&home, &continuum);
    rows.into_iter().find(|row| row.class() == class).ok_or_else(|| std::io::Error::new(std::io::ErrorKind::NotFound, "standard_tracked_dirs has no row for the class asked"))
}


/// The prompt-captures scope of a `fixtures` class rooted at `dir`, for a test or tool.
#[cfg(any(test, feature = "test-fixtures"))]
pub fn fixture_class(dir: &std::path::Path) -> continuum_kernel::system_resources::disk_reporters::ClassWriter {
    let class = continuum_kernel::system_resources::disk_reporters::TrackedDir::new("fixtures", dir.to_path_buf()).writer();
    class.within(PROMPT_SCOPE).expect("a plain scope name") // JUSTIFIED: a constant plain name, refused only if it had a separator
}
