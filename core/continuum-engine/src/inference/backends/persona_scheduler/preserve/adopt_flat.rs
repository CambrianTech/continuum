//! The one-time move of the flat layout into a base's directory. Until format 11 a node kept ONE manifest at
//! the root of persona-blocks, valid against the path of the GGUF it served, with every mind's files beside
//! it. Those minds hold days of context, checkpoints and learned in-work genes: refusing the old format alone
//! would strand them, and publishing beside them would leave them unowned.
//!
//! Adopted only on verified provenance: the flat manifest matches under the path this engine loaded, and no
//! shard at that path was written after the manifest (so the weights it was computed under are the weights
//! identified now). Then every file it names moves into the base's directory, the manifest is published
//! there under the base's identity, and the flat one is removed. Anything else (another path's manifest, an
//! unreadable one, weights newer than it) is set aside whole under `unclaimed/`, never deleted and never
//! published over. Delete this file once no node holds a flat manifest (card on the board).

use std::path::Path;

use continuum_saved_state::{positional, Contract, Encoded, Loaded, OwnedFile, Positional, Retention, SavedState, Singleton, Store, Undecodable, Unencodable};

use super::{BaseIdentity, PreservedMind, PreservedMinds};

/// The flat layout's contract: the served GGUF's path, as text.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
struct FlatModel {
    model: String,
}

impl Encoded for FlatModel {
    fn encode(&self, out: &mut Vec<u8>) -> Result<(), Unencodable> {
        positional::encode(self, out)
    }
    fn decode(bytes: &[u8]) -> Result<Self, Undecodable> {
        positional::decode(bytes)
    }
}

impl Contract for FlatModel {
    fn diverged(&self, saved: &Self) -> Option<&'static str> {
        (self.model != saved.model).then_some("model")
    }
}

/// The flat layout's kind: format 10 of the same value.
struct FlatMinds;

impl SavedState for FlatMinds {
    const KIND: &'static str = PreservedMinds::KIND;
    const FORMAT: u32 = 10;
    const RETENTION: Retention = Retention::PerKey { bound: "read once, then moved into its base's directory or set aside" };
    type Key = Singleton;
    type Contract = FlatModel;
    type Value = Positional<Vec<PreservedMind>>;
    type Medium = OwnedFile;
}

/// Adopt or set aside the flat generation at `root`, if there is one. `weights` is the first file of the base
/// this engine loaded; `store` and `dir` are that base's.
pub(super) fn adopt(root: &Path, dir: &Path, store: &Store<PreservedMinds>, base: &BaseIdentity, weights: &Path) -> std::io::Result<()> {
    let flat = Store::<FlatMinds>::at(root.to_path_buf());
    let Some(manifest) = flat.path(&Singleton).filter(|path| path.is_file()) else { return Ok(()) };
    let written = std::fs::metadata(&manifest)?.modified()?;
    let loaded = flat.load(&Singleton, &FlatModel { model: weights.display().to_string() });
    let minds = match loaded {
        Loaded::Matched(minds) if weights_older_than(weights, written)? => std::sync::Arc::unwrap_or_clone(minds).0,
        other => {
            let aside = set_aside(root, &manifest, written)?;
            continuum_base::probe!(class = "persona.preserved.set_aside", verdict = %other.describe(), aside = %aside.display(), base = ?base.digest,
                "a flat generation's provenance is not this base's: its files are kept whole, apart, and nothing publishes over them");
            return Ok(());
        }
    };
    let mut moved = 0u64;
    for file in minds.iter().flat_map(PreservedMind::files) {
        let (from, to) = (root.join(file), dir.join(file));
        if from.is_file() {
            std::fs::rename(&from, &to)?;
            moved += 1;
        } else if !to.is_file() {
            // named by the manifest and in neither place: leave everything as it is for the operator to see
            return Err(std::io::Error::new(std::io::ErrorKind::NotFound, format!("the flat manifest names {file}, found in neither {} nor {}", root.display(), dir.display())));
        }
    }
    store.save(&Singleton, base, &Positional(minds.clone())).map_err(std::io::Error::other)?;
    flat.remove(&Singleton).map_err(std::io::Error::other)?;
    // what the flat layout's own next publish would have removed: files no manifest names
    let stale = super::unreferenced(root, &[])?;
    for path in &stale {
        std::fs::remove_file(path)?;
    }
    continuum_base::probe!(class = "persona.preserved.adopted", minds = minds.len() as u64, files = moved, stale_removed = stale.len() as u64, base = ?base.digest, model = base.model_id.as_str(),
        "the flat generation moved into its base's directory, by verified provenance");
    Ok(())
}

/// Whether every shard of the weights was last written before `manifest_written`: the files identified now
/// are the files the manifest's minds were computed under.
fn weights_older_than(weights: &Path, manifest_written: std::time::SystemTime) -> std::io::Result<bool> {
    for shard in crate::model_registry::artifacts::shard_set(weights) {
        if std::fs::metadata(&shard)?.modified()? > manifest_written {
            return Ok(false);
        }
    }
    Ok(true)
}

/// Move the flat manifest and every file of the flat layout under `unclaimed/<written ms>`.
fn set_aside(root: &Path, manifest: &Path, written: std::time::SystemTime) -> std::io::Result<std::path::PathBuf> {
    let ms = written.duration_since(std::time::UNIX_EPOCH).map_err(std::io::Error::other)?.as_millis();
    let aside = root.join("unclaimed").join(ms.to_string());
    std::fs::create_dir_all(&aside)?;
    for path in super::unreferenced(root, &[])? {
        if let Some(name) = path.file_name() {
            std::fs::rename(&path, aside.join(name))?;
        }
    }
    if let Some(name) = manifest.file_name() {
        std::fs::rename(manifest, aside.join(name))?;
    }
    Ok(aside)
}

#[cfg(test)]
mod tests {
    use super::super::tests::{base, mind};
    use super::super::{Preserved, PreservedShadow};
    use super::*;

    /// A flat generation at `root` valid against `weights`: one mind's record, history and in-work pair, one
    /// stale record no manifest names, and her custody lock.
    fn flat(root: &Path, weights: &Path) -> PreservedMind {
        let hers = PreservedMind { shadow: Some(PreservedShadow { adapter: "a.g1.iwa".into(), optimizer: "a.g1.iwo".into() }), ..mind(1, "a.g1.cpb") };
        for file in hers.files().chain(["a.g0.cpb", "a.custody"]) {
            std::fs::write(root.join(file), file.as_bytes()).expect("test: write"); // expect: the test's own precondition
        }
        Store::<FlatMinds>::at(root.to_path_buf())
            .save(&Singleton, &FlatModel { model: weights.display().to_string() }, &Positional(vec![hers.clone()]))
            .expect("test: the flat manifest saves"); // expect: the test's own precondition
        hers
    }

    fn weights(dir: &Path) -> std::path::PathBuf {
        let path = dir.join("w.gguf");
        std::fs::write(&path, b"weights").expect("test: write"); // expect: the test's own precondition
        path
    }

    // what this catches: the format bump stranding every mind a node holds (days of context, checkpoints and
    // learned genes), or adoption losing a named file. A flat generation written under the weights being
    // served now resumes from the base's directory, byte for byte, and the flat manifest is gone.
    #[test]
    fn a_flat_generation_of_these_weights_moves_into_its_base() {
        let root = tempfile::tempdir().expect("test: a temp dir"); // expect: the test's own precondition
        let model = weights(root.path());
        let hers = flat(root.path(), &model);
        let preserved = Preserved::at(root.path().to_path_buf(), base("m"), &model).expect("test: opens"); // expect: what the test asserts
        assert_eq!(preserved.load().matched().map(|minds| minds.0.clone()).ok(), Some(vec![hers.clone()]));
        for file in hers.files() {
            assert_eq!(std::fs::read(preserved.path(file)).expect("test: moved"), file.as_bytes(), "{file} is hers, unchanged"); // expect: what the test asserts
            assert!(!root.path().join(file).exists(), "{file} left the root");
        }
        assert!(!root.path().join("preserved-minds.state").exists(), "the flat manifest is gone");
        assert!(!root.path().join("a.g0.cpb").exists(), "a file no manifest named is removed, as the flat publish would have");
        assert!(root.path().join("a.custody").exists(), "her custody lock stays at the root");
    }

    // what this catches: minds computed under other weights adopted as this base's (a manifest of another
    // path, or weights rewritten after it), or their files deleted. They are kept whole, apart.
    #[test]
    fn a_flat_generation_of_unverified_provenance_is_set_aside_whole() {
        for rewrite_weights in [false, true] {
            let root = tempfile::tempdir().expect("test: a temp dir"); // expect: the test's own precondition
            let model = weights(root.path());
            let written_under = if rewrite_weights { model.clone() } else { root.path().join("another.gguf") };
            let hers = flat(root.path(), &written_under);
            if rewrite_weights {
                let later = std::time::SystemTime::now() + std::time::Duration::from_secs(60);
                std::fs::File::options().write(true).open(&model).and_then(|file| file.set_modified(later)).expect("test: touch"); // expect: the test's own precondition
            }
            let preserved = Preserved::at(root.path().to_path_buf(), base("m"), &model).expect("test: opens"); // expect: what the test asserts
            assert_eq!(preserved.load(), Loaded::Absent, "nothing of unverified provenance resumes");
            let aside: Vec<_> = std::fs::read_dir(root.path().join("unclaimed")).expect("test: set aside").filter_map(Result::ok).collect(); // expect: what the test asserts
            assert_eq!(aside.len(), 1);
            for file in hers.files().chain(["a.g0.cpb", "preserved-minds.state"]) {
                assert!(aside[0].path().join(file).is_file(), "{file} is kept");
            }
        }
    }
}
