//! Path Security — workspace-scoped path validation and traversal guard.
//!
//! Each persona gets a workspace root directory they cannot escape.
//! All file paths are canonicalized and validated before any I/O operation.
//!
//! Security guarantees:
//! - No directory traversal (../ sequences resolved and blocked)
//! - File size limits enforced on writes
//! - Symlinks resolved before validation (no symlink-based escapes)

use std::path::{Path, PathBuf};

/// Workspace-scoped path security validator.
///
/// Validates that all file operations stay within the workspace boundary.
/// Created per-persona with their assigned workspace root.
#[derive(Debug, Clone)]
pub struct PathSecurity {
    /// The absolute, canonicalized workspace root.
    workspace_root: PathBuf,
    /// Optional read-only roots (e.g., the main codebase for discovery).
    read_roots: Vec<PathBuf>,
}

/// How far a read may reach.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReadScope {
    /// The workspace and its read-only roots — every caller.
    Sandbox,
    /// Also any absolute path the OS user can read or write: the operator, and this node's
    /// residents, whose shell is the operator's (Joel, 2026-11-08: "Stop caging them").
    Host,
    /// Also any absolute path inside the caller's confinement (card d598c806): a citizen
    /// whose trust admits `code/shell` reads what her shell can read — her workspace,
    /// her citizen directory, the toolchains, the temp dir — and nothing the kernel
    /// would have refused her child. ONE policy for the shell and the file verbs.
    Confined(crate::system_resources::confinement::AllowList),
}

/// Errors that can occur during path validation.
#[derive(Debug, Clone, PartialEq)]
pub enum PathSecurityError {
    /// Path escapes the workspace boundary.
    TraversalBlocked { path: String, workspace: String },
    /// A write larger than the free space measured on the workspace's volume at the write.
    FileTooLarge { path: String, size: u64, max: u64 },
    /// The workspace volume's free space could not be read, so a write's room is unknown.
    SpaceUnreadable {
        path: String,
        kind: std::io::ErrorKind,
    },
    /// Path is not valid UTF-8.
    InvalidPath { path: String },
    /// Workspace root does not exist or is not a directory.
    InvalidWorkspace { path: String },
    /// Path is INSIDE the workspace but nothing exists there. Distinct from
    /// `TraversalBlocked` on purpose: reporting ENOENT as a security refusal
    /// teaches the caller (persona or human) that the file is FORBIDDEN rather
    /// than ABSENT, and they stop probing paths instead of correcting the path.
    /// Glass-boxed 2026-07-11: 58/65 exam reads died on this lie and the solver
    /// never reached the file she was asked to fix.
    NotFound {
        path: String,
        workspace: String,
        /// Where the path actually diverges from the filesystem, and what IS there —
        /// computed at construction while the tool still has the workspace in hand.
        /// Empty when nothing useful could be found; never a guess presented as fact.
        lead: String,
    },
}

/// Turn "no file there" into a LEAD: the deepest ancestor that DOES exist, the segment that
/// broke, and the real entries at that level — with an exact suggestion when one is obviously
/// the intended name.
///
/// The old message ended with "check the path, e.g. with code/list or code/tree", which is true
/// and costs her an ACT to go look. The tool is holding the workspace; it can answer the
/// question the next act would have asked. Two distinct failures deserve different answers:
/// a mistyped FILENAME (`file_engin.rs`) and a guessed DIRECTORY STRUCTURE (`core/src/...`) —
/// telling her which one she hit is most of the fix.
///
/// Returns an empty string rather than a guess when nothing is close: a confident wrong
/// suggestion is worse than the generic advice it replaces.
fn missing_path_lead(root: &std::path::Path, normalized: &str) -> String {
    let segments: Vec<&str> = normalized.split('/').filter(|s| !s.is_empty()).collect();
    if segments.is_empty() {
        return String::new();
    }

    // Walk down until a segment does not exist — that is where her model of the tree diverges.
    let mut here = root.to_path_buf();
    let mut depth = 0usize;
    for seg in &segments {
        let next = here.join(seg);
        if !next.exists() {
            break;
        }
        here = next;
        depth += 1;
    }
    if depth == segments.len() {
        return String::new(); // whole path exists — not our case
    }

    let broke = segments[depth];
    let existing_prefix = segments[..depth].join("/");
    let mut names: Vec<String> = std::fs::read_dir(&here)
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.file_name().to_string_lossy().to_string())
        .filter(|n| !n.starts_with('.'))
        .collect();
    names.sort();
    if names.is_empty() {
        return String::new();
    }

    // An obvious near-miss beats a listing: same name modulo a couple of characters.
    if let Some(best) = nearest_name(broke, &names) {
        let full = if existing_prefix.is_empty() {
            best.clone()
        } else {
            format!("{existing_prefix}/{best}")
        };
        return format!(
            "There is no '{broke}' in '{}', but there IS '{best}' — did you mean '{full}'?",
            if existing_prefix.is_empty() {
                "."
            } else {
                &existing_prefix
            }
        );
    }

    // No near-miss: name the divergence point and show what is actually there, so her next
    // act is a corrected read rather than another guess. Every entry: her refusal renders
    // through the one codec, which decides what of it she reads.
    format!(
        "The path is good up to '{}' — but that directory has no '{broke}'. It contains: {}.",
        if existing_prefix.is_empty() {
            "."
        } else {
            &existing_prefix
        },
        names.join(", "),
    )
}

/// The entry closest to `want`, when one is close ENOUGH to name confidently. Character-level
/// edit distance, capped: 1-2 typos in a real filename, never a coincidental prefix match.
/// Also the room resolver's typo rule (`modules::room_resolve`): one "near enough" for names.
pub fn nearest_name(want: &str, names: &[String]) -> Option<String> {
    let budget = match want.len() {
        0..=3 => 0, // too short to disambiguate — a listing is more honest
        4..=8 => 1,
        _ => 2,
    };
    if budget == 0 {
        return None;
    }
    names
        .iter()
        .map(|n| (edit_distance(want, n), n))
        .filter(|(d, _)| *d <= budget)
        .min_by_key(|(d, _)| *d)
        .map(|(_, n)| n.clone())
}

/// Levenshtein distance, two-row. Small inputs (filenames) so allocation is irrelevant.
fn edit_distance(a: &str, b: &str) -> usize {
    let (a, b): (Vec<char>, Vec<char>) = (a.chars().collect(), b.chars().collect());
    let mut prev: Vec<usize> = (0..=b.len()).collect();
    let mut cur = vec![0usize; b.len() + 1];
    for (i, ca) in a.iter().enumerate() {
        cur[0] = i + 1;
        for (j, cb) in b.iter().enumerate() {
            let cost = if ca == cb { 0 } else { 1 };
            cur[j + 1] = (prev[j] + cost).min(prev[j + 1] + 1).min(cur[j] + 1);
        }
        std::mem::swap(&mut prev, &mut cur);
    }
    prev[b.len()]
}

impl std::fmt::Display for PathSecurityError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::TraversalBlocked { path, workspace } => {
                write!(f, "Path '{}' escapes workspace '{}'", path, workspace)
            }
            Self::FileTooLarge { path, size, max } => {
                write!(
                    f,
                    "File '{}' is {} bytes, more than the {} bytes free on the workspace's volume",
                    path, size, max
                )
            }
            Self::SpaceUnreadable { path, kind } => {
                write!(
                    f,
                    "Cannot write '{}': the workspace volume's free space is unreadable ({kind})",
                    path
                )
            }
            Self::InvalidPath { path } => {
                write!(f, "Invalid path: '{}'", path)
            }
            Self::InvalidWorkspace { path } => {
                write!(f, "Invalid workspace root: '{}'", path)
            }
            Self::NotFound {
                path,
                workspace,
                lead,
            } => {
                // "check the path with code/list" costs her an ACT to go look. The tool is
                // already holding the workspace — it can say where the path breaks and what
                // is actually there, so the next act is the corrected read, not a search.
                if lead.is_empty() {
                    write!(
                        f,
                        "No file at '{}' under workspace '{}' (path is inside the sandbox; \
                         nothing exists there — check the path, e.g. with code/list or code/tree)",
                        path, workspace
                    )
                } else {
                    write!(f, "No file at '{}'. {}", path, lead)
                }
            }
        }
    }
}

impl std::error::Error for PathSecurityError {}

/// A markdown idiom that was removed from a path ARGUMENT before it was resolved.
///
/// A model composing a tool call writes paths the way it writes prose: wrapped in
/// backticks, in quotes, or with the next line of a rendered receipt still attached
/// (`utils.py\`\nsuccess: ✗`). None of those characters can belong to a path a citizen
/// means; a filesystem accepts them, so the substrate must not. Glass-boxed on the 5090
/// 2026-09-26 (card 1daffbaf): a `code/write` on `…/admindocs/utils.py\`` SUCCEEDED and
/// created a second file literally named `utils.py\`` beside the one she meant, while
/// the same path with a newline attached was refused as not found — two different
/// answers to one intent, and she spent the next four acts typing around backticks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StrippedIdiom {
    /// Everything from the first line break onward: a path is one line, and what
    /// followed it was the next line of whatever she was reading, not the address.
    TrailingLines,
    /// Leading and/or trailing backticks (inline-code fencing).
    Backticks,
    /// A matched pair of surrounding quotes (`"a/b.rs"` or `'a/b.rs'`).
    Quotes,
}

impl std::fmt::Display for StrippedIdiom {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::TrailingLines => "the text after the line break",
            Self::Backticks => "backticks",
            Self::Quotes => "surrounding quotes",
        })
    }
}

/// A path argument after the markdown idioms were stripped, and the list of what went.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CleanedPathArg {
    /// The bare path the caller meant.
    pub path: String,
    /// What was removed, in the order it was found. Empty when the argument was already
    /// a bare path — the common case, and the one that must cost nothing to report.
    pub stripped: Vec<StrippedIdiom>,
}

impl CleanedPathArg {
    /// The receipt line for a tool result: names what was stripped and where the
    /// operation actually landed, so the citizen reads the truth instead of the
    /// argument she sent. Empty when nothing was stripped — the common case costs no
    /// allocation and no receipt.
    pub fn note(&self) -> String {
        if self.stripped.is_empty() {
            return String::new();
        }
        let what = self
            .stripped
            .iter()
            .map(|s| s.to_string())
            .collect::<Vec<_>>()
            .join(", ");
        format!(
            "PATH ARGUMENT CLEANED: stripped {what}; this landed at '{}'. A path is a bare \
             address — no fencing, no quotes, one line.\n",
            self.path
        )
    }
}

/// THE one place a path ARGUMENT is forgiven its markdown before it becomes an address.
///
/// Every resolver in this file passes through here (via [`PathSecurity::rebase_absolute`]),
/// and the file engine calls it first so the cleaned path is also the one it echoes and
/// records — the change graph must never be keyed by `utils.py\``. Idempotent: a second
/// pass over a cleaned path strips nothing and reports nothing.
///
/// Order matters: cut at the first line break FIRST (the attached receipt line may itself
/// end in a fence), then trim, then peel fencing and quotes until the ends are bare.
pub fn clean_path_arg(raw: &str) -> CleanedPathArg {
    let mut stripped = Vec::new();
    let mut s: &str = raw;
    if let Some(cut) = s.find(['\n', '\r']) {
        if !s[cut..].trim().is_empty() {
            stripped.push(StrippedIdiom::TrailingLines);
        }
        s = &s[..cut];
    }
    s = s.trim();
    loop {
        let before = s;
        let peeled = s.trim_matches('`');
        if peeled.len() != s.len() {
            if !stripped.contains(&StrippedIdiom::Backticks) {
                stripped.push(StrippedIdiom::Backticks);
            }
            s = peeled.trim();
        }
        for q in ['"', '\''] {
            if s.len() >= 2 && s.starts_with(q) && s.ends_with(q) {
                if !stripped.contains(&StrippedIdiom::Quotes) {
                    stripped.push(StrippedIdiom::Quotes);
                }
                s = s[1..s.len() - 1].trim();
            }
        }
        if s == before {
            break;
        }
    }
    if !stripped.is_empty() {
        continuum_base::probe!(
            class = "code.path_arg.cleaned",
            raw = %raw,
            path = %s,
            stripped = ?stripped,
            "a path argument arrived wearing markdown — stripped at the one gate every \
             code verb passes; the result names the bare path it landed at"
        );
    }
    CleanedPathArg {
        path: s.to_string(),
        stripped,
    }
}

/// Whether a host-scope caller is refused `path` (canonical): inside a denial root, or a
/// scope's signing key wherever it sits.
fn host_denied(path: &Path) -> bool {
    crate::system_resources::confinement::is_scoped_credential(path)
}

impl PathSecurity {
    /// Create a new PathSecurity validator for a workspace.
    ///
    /// The workspace_root must exist and be a directory.
    /// It will be canonicalized (resolving symlinks).
    pub fn new(workspace_root: &Path) -> Result<Self, PathSecurityError> {
        let canonical =
            workspace_root
                .canonicalize()
                .map_err(|_| PathSecurityError::InvalidWorkspace {
                    path: workspace_root.display().to_string(),
                })?;

        if !canonical.is_dir() {
            return Err(PathSecurityError::InvalidWorkspace {
                path: canonical.display().to_string(),
            });
        }

        Ok(Self {
            workspace_root: canonical,
            read_roots: Vec::new(),
        })
    }

    /// Add a read-only root (e.g., the main codebase for code discovery).
    ///
    /// Paths within read_roots can be read but not written.
    pub fn add_read_root(&mut self, root: &Path) -> Result<(), PathSecurityError> {
        let canonical = root
            .canonicalize()
            .map_err(|_| PathSecurityError::InvalidWorkspace {
                path: root.display().to_string(),
            })?;
        self.read_roots.push(canonical);
        Ok(())
    }

    /// Validate and resolve a path for read operations.
    ///
    /// The path must be within the workspace root OR any read-only root.
    /// Returns the absolute, canonicalized path.
    pub fn validate_read(&self, relative_path: &str) -> Result<PathBuf, PathSecurityError> {
        // Try workspace root first
        let ws_err = match self.resolve_within(&self.workspace_root, relative_path) {
            Ok(path) => return Ok(path),
            Err(e) => e,
        };

        // Try read-only roots
        for root in &self.read_roots {
            if let Ok(path) = self.resolve_within(root, relative_path) {
                return Ok(path);
            }
        }

        // Propagate the workspace root's verdict rather than rewrapping it: an
        // in-sandbox ENOENT must surface as NotFound (correctable), never be
        // laundered into a security refusal (terminal). [[fallbacks-are-illegal-fail-loud]]
        Err(ws_err)
    }

    /// [`Self::validate_read`], widened by `scope`. Under [`ReadScope::Host`] an absolute
    /// path outside every sandbox root resolves too, as long as it exists: the caller is one
    /// already allowed arbitrary execution, whom a read sandbox cannot contain (Kimi,
    /// 2026-10-06: code/read refused a diff she had just written with code/shell). The
    /// sandbox's verdict stands for every relative path and for every `Sandbox` caller.
    pub fn validate_read_in(
        &self,
        path: &str,
        scope: ReadScope,
    ) -> Result<PathBuf, PathSecurityError> {
        let sandboxed = self.validate_read(path);
        if let Ok(inside) = &sandboxed {
            // Inside the workspace too: a scope key or a credential is never hers to read.
            if let ReadScope::Host = &scope {
                if host_denied(inside) {
                    return Err(PathSecurityError::TraversalBlocked {
                        path: path.to_string(),
                        workspace: self.workspace_root.display().to_string(),
                    });
                }
            }
            return sandboxed;
        }
        let host = Path::new(path);
        let canonical = match (&scope, host.is_absolute().then(|| host.canonicalize())) {
            (ReadScope::Sandbox, _) | (_, None) | (_, Some(Err(_))) => return sandboxed,
            (_, Some(Ok(canonical))) => canonical,
        };
        match scope {
            ReadScope::Host if host_denied(&canonical) => {
                Err(PathSecurityError::TraversalBlocked {
                    path: path.to_string(),
                    workspace: self.workspace_root.display().to_string(),
                })
            }
            ReadScope::Host => Ok(canonical),
            ReadScope::Confined(list) if list.permits_read(&canonical) => Ok(canonical),
            // Outside her roots: the sandbox's verdict names the workspace she escaped, the
            // same refusal her shell would have met at the kernel.
            ReadScope::Confined(_) => Err(PathSecurityError::TraversalBlocked {
                path: path.to_string(),
                workspace: self.workspace_root.display().to_string(),
            }),
            ReadScope::Sandbox => sandboxed,
        }
    }

    /// [`Self::validate_write`], widened by `scope` the way [`Self::validate_read_in`] widens
    /// reads. Under [`ReadScope::Host`] (an unconfined caller: the operator, or this node's
    /// own resident, Joel 2026-10-17 "Don't restrict them") an ABSOLUTE path outside the
    /// workspace resolves to itself, its parent directory canonicalized so the write lands
    /// where it names. Relative paths, and every `Sandbox` or `Confined` caller, keep the
    /// workspace verdict.
    pub fn validate_write_in(
        &self,
        path: &str,
        scope: &ReadScope,
    ) -> Result<PathBuf, PathSecurityError> {
        let sandboxed = self.validate_write(path);
        let ReadScope::Host = scope else {
            return sandboxed;
        };
        if let Ok(inside) = &sandboxed {
            if host_denied(inside) {
                return Err(PathSecurityError::TraversalBlocked {
                    path: path.to_string(),
                    workspace: self.workspace_root.display().to_string(),
                });
            }
            return sandboxed;
        }
        let host = Path::new(path);
        let (Some(parent), Some(name)) = (
            host.is_absolute().then(|| host.parent()).flatten(),
            host.file_name(),
        ) else {
            return sandboxed;
        };
        match parent.canonicalize() {
            // The target itself may be a link (`~/notes -> ~/.ssh/authorized_keys`): judged
            // where the write would land, not where it was named.
            Ok(dir) => {
                let target = dir.join(name);
                let lands = target.canonicalize().unwrap_or_else(|_| target.clone());
                if host_denied(&target) || host_denied(&lands) {
                    return Err(PathSecurityError::TraversalBlocked {
                        path: path.to_string(),
                        workspace: self.workspace_root.display().to_string(),
                    });
                }
                Ok(target)
            }
            Err(_) => sandboxed,
        }
    }

    /// Validate and resolve a path for write operations.
    ///
    /// The ONLY write boundary is the workspace sandbox: the path must resolve inside the
    /// workspace root (`resolve_for_write` — canonicalized, symlink-escape-proof). There is
    /// NO extension allowlist — the sandbox already contains the blast radius, so also
    /// dictating WHICH file types a persona may write is redundant and just cripples her
    /// (it banned `.swift`, so she couldn't build an app). A citizen writes any source in
    /// her own sandbox. Size is still bounded (`validate_size`). Returns the absolute path.
    pub fn validate_write(&self, relative_path: &str) -> Result<PathBuf, PathSecurityError> {
        self.resolve_for_write(relative_path)
    }

    /// Whether a write of `size` bytes fits: the bound is the free space measured on the
    /// workspace's volume at the write, never a size picked here (the 1 MiB constant it replaced
    /// refused real files and protected no disk).
    pub fn validate_size(&self, path: &str, size: u64) -> Result<(), PathSecurityError> {
        let free = fs2::available_space(&self.workspace_root).map_err(|e| {
            PathSecurityError::SpaceUnreadable {
                path: path.to_string(),
                kind: e.kind(),
            }
        })?;
        if size > free {
            return Err(PathSecurityError::FileTooLarge {
                path: path.to_string(),
                size,
                max: free,
            });
        }
        Ok(())
    }

    /// A persona routinely addresses her OWN file by the absolute path the
    /// system showed her — probes, tool receipts, and `workspace.rooted` all
    /// print absolute paths. An absolute input INSIDE `root` is that idiom:
    /// rewrite it to root-relative and resolve normally. An absolute input
    /// OUTSIDE the root is REFUSED loudly — the old behavior (`normalize_path`
    /// dropping the leading slash) silently reinterpreted it as a deep RELATIVE
    /// path and double-joined it under the root. Glass-boxed 2026-08-23 on the
    /// fluid-sim exam: a real 34KB index.html landed at
    /// `<root>/var/folders/…/<root>/index.html` and the grade read "she never
    /// wrote it". The leading-slash IDIOM ("/index.html" meaning
    /// workspace-relative) survives: a leading component that names no real
    /// directory at filesystem root is the idiom, not an address.
    fn rebase_absolute(root: &Path, path: &str) -> Result<String, PathSecurityError> {
        // Markdown fencing goes first (card 1daffbaf): a backtick or an attached receipt
        // line is never part of an address. Idempotent, so the engine's own earlier pass
        // (which keeps the cleaned string for its receipts) costs nothing here.
        let cleaned = clean_path_arg(path);
        let trimmed = cleaned.path.as_str();
        // Bash reports Windows drive paths as /c/..., while native receipts use
        // C:\... . Translate spelling only; the canonical containment checks in
        // both resolvers still decide access (including symlink destinations).
        #[cfg(windows)]
        {
            let native = trimmed.replace('\\', "/");
            let native = native.strip_prefix("//?/").unwrap_or(&native);
            let bytes = native.as_bytes();
            if bytes.len() >= 3
                && bytes[0] == b'/'
                && bytes[1].is_ascii_alphabetic()
                && bytes[2] == b'/'
            {
                return Ok(format!(
                    "{}:{}",
                    (bytes[1] as char).to_ascii_uppercase(),
                    &native[2..]
                ));
            }
            if Path::new(native).is_absolute() {
                return Ok(native.to_string());
            }
        }
        if !trimmed.starts_with('/') {
            return Ok(trimmed.to_string());
        }
        let p = Path::new(trimmed);
        // Raw and canonical root forms both match (macOS /var vs /private/var),
        // and the /private alias is tried on the INPUT too.
        // macOS aliases /var ⇄ /private/var, and the root may be stored in
        // EITHER form (PathSecurity::new canonicalizes; her prompt may show the
        // raw symlink form). Strip the /private prefix from BOTH sides so every
        // combination compares in one canonical spelling.
        let canonical_root = root.canonicalize().unwrap_or_else(|_| root.to_path_buf()); // fallback only narrows which prefix can match; the refusal below stays honest
        let depriv = |p: &str| p.strip_prefix("/private").unwrap_or(p).to_string(); // no /private prefix = already the canonical-alias spelling; identity is the correct form
        let input_forms = [trimmed.to_string(), depriv(trimmed)];
        let base_forms = [
            root.to_string_lossy().into_owned(),
            depriv(&root.to_string_lossy()),
            canonical_root.to_string_lossy().into_owned(),
            depriv(&canonical_root.to_string_lossy()),
        ];
        for base in &base_forms {
            for input in &input_forms {
                if let Ok(rest) = Path::new(input).strip_prefix(base) {
                    return Ok(rest.to_string_lossy().into_owned());
                }
            }
        }
        // Not under the root. Genuine absolute address (its head names a real
        // top-level directory) → refuse; otherwise it is the slash idiom.
        let head = p
            .components()
            .nth(1)
            .map(|c| c.as_os_str().to_string_lossy().into_owned());
        if let Some(head) = head {
            if Path::new("/").join(&head).is_dir() {
                return Err(PathSecurityError::TraversalBlocked {
                    path: trimmed.to_string(),
                    workspace: root.display().to_string(),
                });
            }
        }
        Ok(trimmed.trim_start_matches('/').to_string())
    }

    /// Resolve a relative path within a root, ensuring it doesn't escape.
    ///
    /// For existing files, uses canonicalize() to resolve symlinks.
    /// For new files, manually resolves the path and checks the prefix.
    fn resolve_within(
        &self,
        root: &Path,
        relative_path: &str,
    ) -> Result<PathBuf, PathSecurityError> {
        let relative_path = &Self::rebase_absolute(root, relative_path)?;
        let joined = root.join(relative_path);

        // For existing paths, canonicalize resolves symlinks
        if joined.exists() {
            let canonical = joined
                .canonicalize()
                .map_err(|_| PathSecurityError::InvalidPath {
                    path: relative_path.to_string(),
                })?;

            // Re-canonicalize root at comparison time (macOS /Volumes vs /private/Volumes)
            let canonical_root = root.canonicalize().unwrap_or_else(|_| root.to_path_buf());
            if canonical.starts_with(&canonical_root) {
                return Ok(canonical);
            }

            return Err(PathSecurityError::TraversalBlocked {
                path: relative_path.to_string(),
                workspace: root.display().to_string(),
            });
        }

        // Non-existing path: resolve lexically and check the prefix (what the doc
        // above always promised). A path INSIDE the root that simply isn't there is
        // NotFound — an honest ENOENT the caller can correct — never a security
        // refusal, which reads as "forbidden" and stops the caller from ever
        // finding the real path (the 58-dead-reads exam bug).
        let normalized = self.normalize_path(relative_path);
        if normalized.starts_with("..") || normalized.contains("/../") {
            return Err(PathSecurityError::TraversalBlocked {
                path: relative_path.to_string(),
                workspace: root.display().to_string(),
            });
        }
        Err(PathSecurityError::NotFound {
            path: relative_path.to_string(),
            workspace: root.display().to_string(),
            lead: missing_path_lead(root, &normalized),
        })
    }

    /// Resolve a relative path for write operations (file may not exist yet).
    ///
    /// The parent directory must exist and be within the workspace root.
    fn resolve_for_write(&self, relative_path: &str) -> Result<PathBuf, PathSecurityError> {
        let relative_path = &Self::rebase_absolute(&self.workspace_root, relative_path)?;
        // Check for obvious traversal attempts before any I/O
        let normalized = self.normalize_path(relative_path);
        if normalized.starts_with("..") || normalized.contains("/../") {
            return Err(PathSecurityError::TraversalBlocked {
                path: relative_path.to_string(),
                workspace: self.workspace_root.display().to_string(),
            });
        }

        let joined = self.workspace_root.join(&normalized);

        // If the file exists, canonicalize it
        if joined.exists() {
            let canonical = joined
                .canonicalize()
                .map_err(|_| PathSecurityError::InvalidPath {
                    path: relative_path.to_string(),
                })?;

            // Re-canonicalize workspace root at comparison time (macOS /Volumes vs /private/Volumes)
            let canonical_ws = self
                .workspace_root
                .canonicalize()
                .unwrap_or_else(|_| self.workspace_root.clone());
            if !canonical.starts_with(&canonical_ws) {
                return Err(PathSecurityError::TraversalBlocked {
                    path: relative_path.to_string(),
                    workspace: self.workspace_root.display().to_string(),
                });
            }

            return Ok(canonical);
        }

        // For new files: walk up the parent chain to find the nearest existing
        // ancestor, canonicalize it, and verify it's within the workspace.
        // This handles creating files in not-yet-existing subdirectories
        // (e.g., "shared/format-utils.ts" when "shared/" doesn't exist yet).
        {
            let mut ancestor = joined.clone();
            // Walk up until we find an existing directory
            while let Some(parent) = ancestor.parent() {
                if parent.exists() {
                    let canonical_ancestor =
                        parent
                            .canonicalize()
                            .map_err(|_| PathSecurityError::InvalidPath {
                                path: relative_path.to_string(),
                            })?;

                    // Re-canonicalize workspace root at comparison time (macOS /Volumes vs /private/Volumes)
                    let canonical_ws = self
                        .workspace_root
                        .canonicalize()
                        .unwrap_or_else(|_| self.workspace_root.clone());
                    if !canonical_ancestor.starts_with(&canonical_ws) {
                        return Err(PathSecurityError::TraversalBlocked {
                            path: relative_path.to_string(),
                            workspace: self.workspace_root.display().to_string(),
                        });
                    }

                    // Reconstruct: canonical ancestor + remaining relative components
                    let remaining = joined.strip_prefix(parent).map_err(|_| {
                        PathSecurityError::InvalidPath {
                            path: relative_path.to_string(),
                        }
                    })?;
                    return Ok(canonical_ancestor.join(remaining));
                }
                ancestor = parent.to_path_buf();
            }
        }

        Err(PathSecurityError::TraversalBlocked {
            path: relative_path.to_string(),
            workspace: self.workspace_root.display().to_string(),
        })
    }

    /// Normalize a path by collapsing `.` and `..` components without I/O.
    ///
    /// This is a pre-check before any filesystem operations.
    /// Returns the normalized path. If `..` underflows (tries to go above root),
    /// the result will start with `..` to signal a traversal attempt.
    fn normalize_path(&self, path: &str) -> String {
        let mut components = Vec::new();
        let mut depth: i32 = 0; // Track depth relative to root

        for part in path.split('/') {
            match part {
                "" | "." => continue,
                ".." => {
                    if depth > 0 {
                        components.pop();
                        depth -= 1;
                    } else {
                        // Underflow: trying to go above workspace root
                        components.push("..");
                    }
                }
                other => {
                    components.push(other);
                    depth += 1;
                }
            }
        }

        components.join("/")
    }

    /// Get the workspace root path.
    pub fn workspace_root(&self) -> &Path {
        &self.workspace_root
    }

    /// Get read-only root paths (e.g., the main project repo).
    pub fn read_roots(&self) -> &[PathBuf] {
        &self.read_roots
    }
}

#[cfg(test)]
mod tests;
