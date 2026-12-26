//! Explicit selection of one legacy volatile checkpoint, never a merge or a
//! recency heuristic. Whole original bytes survive ordinary restore unchanged.
//! The shared checkpoint lock excludes participating readers/writers. Old
//! binaries cannot retroactively honor it: adoption additionally requires the
//! caller's offline check, and never claims the selected snapshot was flushed
//! at shutdown or authenticated to a process lifetime.

use std::fs::{self, File};
use std::io::{self, Read};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use uuid::Uuid;

use super::volatile_path;

// context-budget-exempt: bounds offline untrusted file decoding, not inference.
const MAX_CHECKPOINT_BYTES: u64 = 64 * 1024 * 1024;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CheckpointSummary {
    pub build_sha: String,
    pub saved_at_ms: u64,
    pub next_action_seq: u64,
    pub entries: usize,
    pub result_receipts: usize,
    /// Entries this build cannot read: adopted with the rest, as they were written.
    pub unread: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CheckpointSelection {
    pub path: PathBuf,
    pub sha256: String,
    pub bytes: u64,
    pub summary: CheckpointSummary,
}

/// The persona a plan adopts a checkpoint for. Never nil: the nil UUID names no one, so it is
/// refused where the id is parsed (the command line, a plan file) and a plan cannot carry it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "Uuid", into = "Uuid")]
pub struct DeclaredPersona(Uuid);

impl DeclaredPersona {
    pub fn id(self) -> Uuid {
        self.0
    }
}

impl TryFrom<Uuid> for DeclaredPersona {
    type Error = NilPersona;
    fn try_from(id: Uuid) -> Result<Self, NilPersona> {
        if id.is_nil() { Err(NilPersona) } else { Ok(Self(id)) }
    }
}

impl From<DeclaredPersona> for Uuid {
    fn from(persona: DeclaredPersona) -> Self {
        persona.0
    }
}

impl std::str::FromStr for DeclaredPersona {
    type Err = PersonaParse;
    fn from_str(text: &str) -> Result<Self, PersonaParse> {
        Ok(Self::try_from(text.parse::<Uuid>()?)?)
    }
}

/// The nil UUID offered as a persona.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("the nil UUID names no persona")]
pub struct NilPersona;

/// Why text is not a declared persona.
#[derive(Debug, thiserror::Error)]
pub enum PersonaParse {
    #[error("invalid persona UUID: {0}")]
    Uuid(#[from] uuid::Error),
    #[error(transparent)]
    Nil(#[from] NilPersona),
}

/// Public reviewable preconditions. The UUID is a caller declaration checked
/// against the selected directory; the legacy payload has no embedded UUID.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AdoptionPlan {
    pub format_version: u32,
    pub declared_persona_id: DeclaredPersona,
    pub source: CheckpointSelection,
    pub destination_path: PathBuf,
    pub prior_destination: Option<CheckpointSelection>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum AdoptionAssurance {
    /// No old-core final-flush acknowledgment or embedded lifetime identity.
    SelectedLegacySnapshotWithDeclaredPersonaBinding,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AdoptionReceipt {
    pub plan: AdoptionPlan,
    pub assurance: AdoptionAssurance,
    /// Always false: adoption cannot manufacture an old-core flush receipt.
    pub legacy_final_flush_acknowledged: bool,
    pub source_archive: PathBuf,
    pub prior_destination_archive: Option<PathBuf>,
    pub receipt_path: PathBuf,
    /// True only when this exact completed plan still matches destination bytes.
    pub already_applied: bool,
}

#[derive(Debug, thiserror::Error)]
pub enum AdoptionError {
    #[error(transparent)]
    Io(#[from] io::Error),
    #[error("invalid checkpoint selection: {0}")]
    Invalid(String),
    #[error("the selected source changed since inspection")]
    SourceChanged,
    #[error("the destination changed since inspection; nothing was overwritten")]
    DestinationChanged,
    #[error("adoption evidence conflicts or needs recovery: {0}")]
    EvidenceConflict(String),
}

fn invalid(detail: impl Into<String>) -> AdoptionError {
    AdoptionError::Invalid(detail.into())
}

fn digest(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

fn read_bounded(path: &Path) -> Result<Vec<u8>, AdoptionError> {
    let metadata = fs::symlink_metadata(path)?;
    if !metadata.is_file() || metadata.file_type().is_symlink() {
        return Err(invalid("checkpoint/evidence must be a regular file"));
    }
    if metadata.len() > MAX_CHECKPOINT_BYTES {
        return Err(invalid("checkpoint exceeds the offline decoding limit"));
    }
    let mut bytes = Vec::new();
    File::open(path)?
        .take(MAX_CHECKPOINT_BYTES + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() as u64 > MAX_CHECKPOINT_BYTES {
        return Err(invalid("checkpoint grew beyond the offline decoding limit"));
    }
    Ok(bytes)
}

fn summary(bytes: &[u8]) -> Result<CheckpointSummary, AdoptionError> {
    // Decode the existing storage schema without restoring, trimming, adding
    // resumed facts, or reserializing the selected memory.
    let persisted = match super::decode_checkpoint(bytes).map_err(|error| invalid(format!("volatile snapshot schema: {error}")))? {
        super::Decoded::Current(persisted) => persisted,
        super::Decoded::Other(found) => return Err(invalid(format!("the checkpoint is of format {found:?}, not this build's"))),
    };
    let wm = &persisted.wm;
    if wm.next_action_seq == 0 {
        return Err(invalid("next_action_seq must be positive"));
    }
    if wm.entries.iter().any(|entry| matches!(&entry.kind, super::super::working_memory::WmKind::Receipt { n } if *n == 0 || *n >= wm.next_action_seq)) {
        return Err(invalid("working-memory receipt sequence is outside the recorded counter"));
    }
    if wm
        .last_action
        .as_ref()
        .is_some_and(|(seq, _)| *seq == 0 || *seq >= wm.next_action_seq)
        || wm
            .recent_results
            .iter()
            .any(|(seq, _, _, _, _)| *seq == 0 || *seq >= wm.next_action_seq)
    {
        return Err(invalid("receipt sequence must precede next_action_seq"));
    }
    let mut previous = None;
    for (seq, _, _, _, _) in &wm.recent_results {
        if previous.is_some_and(|old| old >= *seq) {
            return Err(invalid("result receipt sequences must strictly increase"));
        }
        previous = Some(*seq);
    }
    Ok(CheckpointSummary {
        build_sha: wm.build_sha.clone(), // cold: an explicit one-time checkpoint adoption, beside its file writes
        saved_at_ms: wm.saved_at_ms,
        next_action_seq: wm.next_action_seq,
        entries: wm.entries.len(),
        result_receipts: wm.recent_results.len(),
        unread: wm.unread.len(),
    })
}

fn selection(path: &Path) -> Result<(CheckpointSelection, Vec<u8>), AdoptionError> {
    let bytes = read_bounded(path)?;
    let selected = CheckpointSelection {
        path: path.to_path_buf(),
        sha256: digest(&bytes),
        bytes: bytes.len() as u64,
        summary: summary(&bytes)?,
    };
    Ok((selected, bytes))
}

fn optional_selection(path: &Path) -> Result<Option<CheckpointSelection>, AdoptionError> {
    match selection(path) {
        Ok((selected, _)) => Ok(Some(selected)),
        Err(AdoptionError::Io(error)) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

fn resolved_path(path: &Path) -> Result<PathBuf, AdoptionError> {
    match fs::symlink_metadata(path) {
        Ok(metadata) => {
            if metadata.file_type().is_symlink() {
                return Err(invalid(
                    "symbolic checkpoint/evidence paths are not accepted",
                ));
            }
            Ok(fs::canonicalize(path)?)
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            let parent = path.parent().ok_or_else(|| invalid("path has no parent"))?;
            let name = path
                .file_name()
                .ok_or_else(|| invalid("path has no filename"))?;
            Ok(resolved_path(parent)?.join(name))
        }
        Err(error) => Err(error.into()),
    }
}

fn source_path(path: &Path, persona: DeclaredPersona) -> Result<PathBuf, AdoptionError> {
    let persona = persona.id();
    let path = resolved_path(&std::path::absolute(path)?)?;
    if path.file_name().and_then(|s| s.to_str()) != Some("volatile.json")
        || path
            .parent()
            .and_then(Path::file_name)
            .and_then(|s| s.to_str())
            .and_then(|s| Uuid::parse_str(s).ok())
            != Some(persona)
    {
        return Err(invalid(
            "source must be <declared-persona-UUID>/volatile.json",
        ));
    }
    Ok(path)
}

/// Inspect only: no locks/files/directories are created and no winner is chosen
/// by sequence or timestamp. A missing destination is an explicit precondition.
/// Both the selected source and an existing destination must decode as the
/// current checkpoint schema. Recovery OVER a corrupt/incompatible destination
/// is deliberately unsupported here: its original bytes remain untouched and
/// the caller receives the decoding error, never an implicit overwrite policy.
pub fn inspect(source: &Path, persona_id: DeclaredPersona) -> Result<AdoptionPlan, AdoptionError> {
    let source = source_path(source, persona_id)?;
    let destination_path = resolved_path(&std::path::absolute(volatile_path(persona_id.id())?)?)?;
    if source == destination_path {
        return Err(invalid("source and destination must be distinct"));
    }
    let (source, _) = selection(&source)?;
    let prior_destination = optional_selection(&destination_path)?;
    Ok(AdoptionPlan {
        format_version: 1,
        declared_persona_id: persona_id,
        source,
        destination_path,
        prior_destination,
    })
}

fn exists(path: &Path) -> io::Result<bool> {
    match fs::symlink_metadata(path) {
        Ok(_) => Ok(true),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error),
    }
}

/// Same file lock used by save, load and adoption. Callers keep the returned
/// handle alive until their complete file operation ends. Readers wait rather
/// than interpreting another owner's work as an absent checkpoint.
pub(super) fn lock_checkpoint(path: &Path, wait: bool) -> io::Result<continuum_host::durable::Lock> {
    let parent = path
        .parent()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "checkpoint has no parent"))?;
    fs::create_dir_all(parent)?;
    let lock_path = parent.join(".volatile.lock");
    match fs::symlink_metadata(&lock_path) {
        Ok(metadata) if metadata.file_type().is_symlink() || !metadata.is_file() => {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "checkpoint lock is not a regular file",
            ));
        }
        Ok(_) => {}
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => return Err(error),
    }
    continuum_host::durable::lock_path(&lock_path, wait)
}

/// Place `bytes` at `path` as immutable evidence: staged beside it, synced, and published without
/// ever replacing what is there (`durable::write_new`), so an interrupted write never occupies the
/// final name. Evidence already there (before, or placed by a racing publisher) is accepted only
/// when it holds the same bytes, and its durability fence is completed again: a previous
/// publication may have reached its name before its fence did.
fn preserve(path: &Path, bytes: &[u8]) -> Result<(), AdoptionError> {
    match continuum_host::durable::write_new(path, bytes) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
            if read_bounded(path)? != bytes {
                return Err(AdoptionError::EvidenceConflict(path.display().to_string())); // cold: an explicit one-time checkpoint adoption, beside its file writes
            }
            continuum_host::durable::fence_path(path)?;
            Ok(())
        }
        Err(error) => Err(error.into()),
    }
}

/// Adopt the selected bytes under the checkpoint owner's exclusion. The
/// callback MUST reject any running core, including unresponsive/legacy cores;
/// it runs after acquiring the lock and immediately before publication. This
/// condition is essential because legacy binaries do not honor the new lock.
pub fn adopt(
    plan: &AdoptionPlan,
    mut ensure_offline: impl FnMut() -> io::Result<()>,
) -> Result<AdoptionReceipt, AdoptionError> {
    if plan.format_version != 1 {
        return Err(invalid("unsupported adoption plan version"));
    }
    ensure_offline()?;
    let destination = resolved_path(&std::path::absolute(volatile_path(
        plan.declared_persona_id.id(),
    )?)?)?;
    if destination != plan.destination_path
        || source_path(&plan.source.path, plan.declared_persona_id)? != plan.source.path
    {
        return Err(invalid(
            "plan paths no longer match declared identity and native destination",
        ));
    }
    let _lock = lock_checkpoint(&destination, false)?;
    ensure_offline()?;
    let encoded_plan = serde_json::to_vec(plan).map_err(|error| invalid(error.to_string()))?; // file on disk: the plan preserved as adoption evidence // cold: an explicit one-time checkpoint adoption, beside its file writes
    let parent = destination
        .parent()
        .ok_or_else(|| invalid("destination has no parent"))?;
    let evidence = parent
        .join(".checkpoint-adoptions")
        .join(digest(&encoded_plan));
    if resolved_path(&evidence)? != evidence {
        return Err(invalid("evidence path is redirected"));
    }
    let archive = evidence.join("source.json");
    let prior = evidence.join("prior.json");
    let intent = evidence.join("plan.json");
    let receipt_path = evidence.join("receipt.json");
    let mut receipt = AdoptionReceipt {
        plan: plan.clone(), // cold: an explicit one-time checkpoint adoption, beside its file writes
        assurance: AdoptionAssurance::SelectedLegacySnapshotWithDeclaredPersonaBinding,
        legacy_final_flush_acknowledged: false,
        source_archive: archive.clone(), // cold: an explicit one-time checkpoint adoption, beside its file writes
        prior_destination_archive: plan.prior_destination.as_ref().map(|_| prior.clone()), // cold: an explicit one-time checkpoint adoption, beside its file writes
        receipt_path: receipt_path.clone(), // cold: an explicit one-time checkpoint adoption, beside its file writes
        already_applied: false,
    };

    let (current_source, source_bytes) = selection(&plan.source.path)?;
    if current_source != plan.source {
        return Err(AdoptionError::SourceChanged);
    }
    let current_destination = optional_selection(&destination)?;
    // A receipt/intent plus matching archives proves this request's prior
    // attempt. Matching destination content alone is not adoption evidence.
    let receipt_exists = exists(&receipt_path)?;
    if receipt_exists || exists(&intent)? {
        if read_bounded(&intent)? != encoded_plan || read_bounded(&archive)? != source_bytes {
            return Err(AdoptionError::EvidenceConflict(
                "intent/source archive mismatch".into(),
            ));
        }
        if let Some(expected) = &plan.prior_destination {
            let bytes = read_bounded(&prior)?;
            if digest(&bytes) != expected.sha256 {
                return Err(AdoptionError::EvidenceConflict(
                    "prior destination archive mismatch".into(),
                ));
            }
        }
        if current_destination
            .as_ref()
            .is_some_and(|current| current.sha256 == plan.source.sha256)
        {
            // Complete a previous rename's directory durability step before
            // acknowledging recovery, even if its first attempt failed here.
            continuum_host::durable::fence_path(&destination)?;
            let encoded_receipt =
                serde_json::to_vec(&receipt).map_err(|error| invalid(error.to_string()))?; // file on disk: the adoption receipt // cold: an explicit one-time checkpoint adoption, beside its file writes
            preserve(&receipt_path, &encoded_receipt)?;
            receipt.already_applied = true;
            return Ok(receipt);
        }
        if receipt_exists {
            return Err(AdoptionError::DestinationChanged);
        }
    }
    if current_destination != plan.prior_destination {
        return Err(AdoptionError::DestinationChanged);
    }
    fs::create_dir_all(&evidence)?;
    // Archives before intent: a visible plan always has complete preserved
    // inputs. Partial files are a refusal on retry, never silently overwritten.
    preserve(&archive, &source_bytes)?;
    if let Some(expected) = &plan.prior_destination {
        let (current, bytes) = selection(&destination)?;
        if &current != expected {
            return Err(AdoptionError::DestinationChanged);
        }
        preserve(&prior, &bytes)?;
    }
    preserve(&intent, &encoded_plan)?;
    // Separate inode from immutable evidence, so future in-place writes to the
    // live file cannot alter the source archive.
    // One staged payload per explicit plan: repeated offline/precondition
    // refusals reuse its verified bytes instead of accumulating full copies.
    let staged = evidence.join("staged.json");
    preserve(&staged, &source_bytes)?;
    ensure_offline()?;
    if selection(&plan.source.path)?.0 != plan.source {
        return Err(AdoptionError::SourceChanged);
    }
    if optional_selection(&destination)? != plan.prior_destination {
        return Err(AdoptionError::DestinationChanged);
    }
    // The adopted checkpoint names handles the list beside the old one does not know: clear the
    // list first, so until her next save writes one the checkpoint protects everything of hers.
    crate::cognition::result_store::checkpoint_handles::clear(&destination)?;
    continuum_host::durable::replace(&staged, &destination)?;
    let published = optional_selection(&destination)?;
    if published
        .as_ref()
        .is_none_or(|value| value.sha256 != plan.source.sha256)
    {
        return Err(AdoptionError::EvidenceConflict(
            "destination changed after publication".into(),
        ));
    }
    let encoded_receipt =
        serde_json::to_vec(&receipt).map_err(|error| invalid(error.to_string()))?; // file on disk: the adoption receipt // cold: an explicit one-time checkpoint adoption, beside its file writes
    preserve(&receipt_path, &encoded_receipt)?;
    Ok(receipt)
}
