#![cfg(test)]
use super::*;

/// A stand-in for her mind store's seal: a keyed xor bound to the binding, enough to prove nothing
/// private reaches disk plain and that a wrong binding does not open.
pub(super) struct XorSeal(pub(super) u8);
impl continuum_saved_state::Seal for XorSeal {
    fn seal(&self, binding: &[u8], plain: &[u8]) -> Result<Vec<u8>, continuum_saved_state::SealError> {
        let mut out = binding.to_vec();
        out.extend(plain.iter().map(|b| b ^ self.0));
        Ok(out)
    }
    fn open(&self, binding: &[u8], sealed: &[u8]) -> Result<Vec<u8>, continuum_saved_state::SealError> {
        let body = sealed.strip_prefix(binding).ok_or_else(|| continuum_saved_state::SealError::of(std::io::Error::new(std::io::ErrorKind::InvalidData, "bound to another state")))?;
        Ok(body.iter().map(|b| b ^ self.0).collect())
    }
}

// what this catches (CONTINUUM-ENGINE 5.1): what she did and thought in her mind room written plain
// in her checkpoint; a restore that drops it or reorders her memory; a checkpoint naming a private
// part that is gone (the content address); stale private parts left on disk; and a private part
// written or read with no seal seated, instead of a refusal. And it is one file: no sidecar created and deleted
// per write (Joel 2026-12-01: "You can't just willy nilly use json and especially files").

#[test]
fn her_mind_room_is_sealed_in_her_checkpoint_and_restored_whole() {
    let dir = tempfile::tempdir().expect("test: tempdir");
    let _home = crate::paths::NativeHomeOverride::install(&dir.path().join("native"));
    let persona = Uuid::new_v4();
    let room = Uuid::from_u128(1);
    let her_room = crate::cognition::mind_room::mind_room_id(persona);
    let memory = WorkingMemory::new(8);
    memory.record_action_statement("I will review the PR", room);
    memory.record_action_statement("I doubt my own verdict", her_room);

    let refused = save_volatile(persona, SaveReason::Seam, None, &memory, None);
    assert!(refused.is_err(), "no seal seated: her private part is refused, never written plain");

    crate::cognition::mind_seal::seat(persona, std::sync::Arc::new(XorSeal(0x5a)));
    save_volatile(persona, SaveReason::Seam, None, &memory, None).expect("test: sealed checkpoint");
    let path = volatile_path(persona).expect("test: path");
    let dir_of = path.parent().expect("test: dir");
    let on_disk: Vec<Vec<u8>> = std::fs::read_dir(dir_of)
        .expect("test: list")
        .map(|e| std::fs::read(e.expect("test: entry").path()).unwrap_or_default())
        .collect();
    assert!(on_disk.iter().all(|bytes| !bytes.windows(7).any(|w| w == b"I doubt")), "nothing private plain at rest");
    assert!(std::fs::read_to_string(&path).expect("test: shared").contains("I will review the PR"));

    memory.record_action_statement("a second private doubt", her_room);
    save_volatile(persona, SaveReason::Seam, None, &memory, None).expect("test: second checkpoint");
    let parts = std::fs::read_dir(dir_of)
        .expect("test: list")
        .filter(|e| e.as_ref().is_ok_and(|e| e.file_name().to_string_lossy().contains(".private.")))
        .count();
    assert_eq!(parts, 0, "her private part is in her checkpoint: no file of its own (no create/delete churn)");

    let restored = load_volatile(persona).expect("test: load").expect("test: a checkpoint");
    let expected = memory.snapshot();
    assert_eq!(
        serde_json::to_value(&restored.wm.action_statements).expect("restored"),
        serde_json::to_value(&expected.action_statements).expect("expected"),
        "her memory restored whole, in order"
    );
}

// what this catches: the deploy that ships the inline part strands a resident whose checkpoint was
// written by the sidecar builds (717cefbd07..40a15a9a93): the checkpoint names a sidecar file with
// JSON inside the seal. The one-release migration reads it and merges it; the file goes only once her
// next checkpoint, carrying it inline, has replaced the one naming it, so a crash between restore and
// save never leaves a checkpoint naming a file that is gone (Cormac on #6334: deleted at load, every
// later respawn refused her). Remove with the migration.
#[test]
fn a_sidecar_from_the_previous_builds_is_merged_and_deleted_only_once_superseded() {
    let dir = tempfile::tempdir().expect("test: tempdir");
    let _home = crate::paths::NativeHomeOverride::install(&dir.path().join("native"));
    let persona = Uuid::new_v4();
    let her_room = crate::cognition::mind_room::mind_room_id(persona);
    crate::cognition::mind_seal::seat(persona, std::sync::Arc::new(XorSeal(0x33)));
    let memory = WorkingMemory::new(8);
    memory.record_action_statement("I will review the PR", Uuid::from_u128(1));
    memory.record_action_statement("a doubt from before", her_room);
    let mut snapshot = memory.snapshot();
    let part = snapshot.split_private(|room| room == her_room).expect("test: private");
    let sealed = crate::cognition::mind_seal::seal(persona, PRIVATE_BINDING, &serde_json::to_vec(&part).expect("test: old JSON")).expect("test: seal");
    let digest: [u8; 32] = { use sha2::Digest; sha2::Sha256::digest(&sealed).into() };
    let path = volatile_path(persona).expect("test: path");
    std::fs::create_dir_all(path.parent().expect("test: dir")).expect("test: dir");
    let mut old = serde_json::to_value(&PersistedVolatile { wm: snapshot, mind: None }).expect("test: old checkpoint");
    old["wm"]["private_part"] = serde_json::to_value(digest).expect("test: digest");
    std::fs::write(&path, serde_json::to_vec(&old).expect("test: bytes")).expect("test: write");
    let sidecar = path.parent().expect("test: dir").join(format!(
        "{}.private.{}",
        path.file_name().expect("test: name").to_string_lossy(),
        digest.iter().map(|b| format!("{b:02x}")).collect::<String>()
    ));
    std::fs::write(&sidecar, &sealed).expect("test: sidecar");

    let restored = load_volatile(persona).expect("test: load").expect("test: a checkpoint");
    assert!(
        restored.wm.action_statements.iter().any(|(_, e)| e.text.contains("a doubt from before")),
        "the sidecar's private part is merged"
    );
    assert!(sidecar.exists(), "kept while the checkpoint on disk still names it");
    // the process dies after the migration and before her first ordinary save: she reopens, twice
    let _first_reopen = load_volatile(persona).expect("test: a reopen before her save still loads").expect("test: a checkpoint");
    let again = load_volatile(persona).expect("test: and again").expect("test: a checkpoint");
    assert!(again.wm.action_statements.iter().any(|(_, e)| e.text.contains("a doubt from before")), "each reopen merges her private part");
    let memory = WorkingMemory::new(8);
    memory.restore(again.wm);
    save_volatile(persona, SaveReason::Seam, None, &memory, None).expect("test: the checkpoint that carries it inline");
    assert!(!sidecar.exists(), "deleted once a checkpoint without it replaced the one naming it");
    let carried = load_volatile(persona).expect("test: load").expect("test: a checkpoint");
    assert!(carried.wm.action_statements.iter().any(|(_, e)| e.text.contains("a doubt from before")), "her private part, inline now");
}
