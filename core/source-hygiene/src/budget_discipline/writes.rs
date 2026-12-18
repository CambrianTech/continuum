//! `writes_outside_a_class`: a file written to a path its writer chose. Every directory the
//! substrate fills is a class with a claim; the class owner resolves the continuum home,
//! hands out the path and turns its grant into retention. A writer that picks its own path,
//! rotation count or age is how 460 GB filled the M5 (2026-07-13) and how ~15 writers grow
//! without bound today (inventory on canary 365f70fe4).

use super::{is_vendored, owned_by};
use crate::{sites, SourceFile, SourceRule, Violation};

/// The owners of persistent bytes: the ORM (stores), the disk classes (`ClassWriter`), and the
/// one primitive both place files through (`continuum_host::durable`: staging, placement, locks).
/// `continuum_host::read_pin` writes nothing: it is the one owner of a read-only open under an OS
/// share mode (an `OpenOptions` chain), so a pinned reader elsewhere never spells one.
/// `continuum_host::capture_file` keeps no bytes past its handles: a child's output file the OS
/// makes anonymous (unlinked the moment it opens on Unix, a refused capture if that fails;
/// delete-on-close on Windows, so a forced exit leaves nothing either).
const OWNERS: &[&str] = &[
    "core/continuum-kernel/src/orm/",
    "core/continuum-kernel/src/system_resources/disk_reporters",
    "core/continuum-host/src/durable/",
    "core/continuum-host/src/read_pin/",
    "core/continuum-host/src/capture_file/",
];

/// The ways Rust code creates or appends to a file.
const WRITES: &[&str] = &["fs::write(", "File::create(", "OpenOptions::new()"];

pub struct WritesOutsideAClass;

impl SourceRule for WritesOutsideAClass {
    fn name(&self) -> &'static str {
        "writes_outside_a_class"
    }

    fn check(&self, file: &SourceFile) -> Vec<Violation> {
        if is_vendored(file) || owned_by(file, OWNERS) {
            return Vec::new();
        }
        sites(file, self.name(), |code| WRITES.iter().find(|w| code.contains(**w)).map(|w| format!("writes with `{w}`")))
    }
}

/// `uncapped_appends`: a file opened to append outside the writers that bound one. A log nobody bounded is never
/// missed until the disk is full: 8 GB of module logs and a 1.9 GB stderr file on the M5 (2026-12-17). Append through
/// `continuum_kernel::routing::capped_appender::CappedAppender`.
pub struct UncappedAppends;

const APPENDERS: &[&str] = &[
    "core/continuum-kernel/src/routing/capped_appender.rs",
    "core/continuum-kernel/src/system_resources/disk_reporters",
    "core/continuum-host/src/",
];

impl SourceRule for UncappedAppends {
    fn name(&self) -> &'static str {
        "uncapped_appends"
    }

    fn check(&self, file: &SourceFile) -> Vec<Violation> {
        if is_vendored(file) || owned_by(file, APPENDERS) {
            return Vec::new();
        }
        sites(file, self.name(), |code| code.contains(".append(true)").then(|| "appends with no bound".to_owned()))
    }
}

/// `log_statements`: every statement that writes a log line. On 2026-12-17 production code held 1,437 probe classes and
/// no code or script read 1,376 of them; nobody ever took one out. A new one is paid for by deleting an old one.
pub struct LogStatements;

const LOGS: &[&str] = &["probe!(", "trace!(", "debug!(", "info!(", "warn!(", "error!(", "println!(", "_debug!(", "_info!(", "_warn!(", "_error!("];

/// The replay tools that run beside no core: what one prints to its terminal is the result it was run for.
const OFFLINE_TOOLS: &[&str] = &["core/continuum-capture/src/bin/lane_decisions/", "core/continuum-serving/src/bin/window_replay/"];

/// Whether `file` is run by hand for the table it prints: a cargo example, or one of [`OFFLINE_TOOLS`]. A binary the
/// node runs (the CLI, the core, a supervisor) is not: its `println!` is a line in somebody's log.
fn prints_its_result(file: &SourceFile) -> bool {
    let mut parts = file.repo.split('/');
    // a crate's own `examples/` directory only: a library module named `examples` is still library code
    (parts.next() == Some("core") && parts.nth(1) == Some("examples")) || owned_by(file, OFFLINE_TOOLS)
}

impl SourceRule for LogStatements {
    fn name(&self) -> &'static str {
        "log_statements"
    }

    fn check(&self, file: &SourceFile) -> Vec<Violation> {
        if is_vendored(file) {
            return Vec::new();
        }
        // a result table is not a log line; a probe or a diagnostic in the same tool still is (Codex, 2026-12-18)
        let result = prints_its_result(file);
        // `eprintln!(` contains `println!(`: what such a tool writes to stderr is a diagnostic, and counts
        let printed_result = |code: &str| result && !code.contains("eprintln!(");
        sites(file, self.name(), |code| LOGS.iter().any(|log| code.contains(log) && !(*log == "println!(" && printed_result(code))).then(|| "writes a log line".to_owned()))
    }
}
