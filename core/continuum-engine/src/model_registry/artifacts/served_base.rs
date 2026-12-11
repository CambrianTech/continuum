//! Which base a file set IS: the identity everything computed under a model's weights is valid against (a
//! mind's KV and checkpoints, her in-work gene and its optimizer moments, a saved gene's session). A catalog
//! id names a family and a path names a place; two quant tiers, a re-downloaded revision or a file rewritten
//! in place are other weights, and the same weights on another drive are the same base.
//!
//! The identity is the model id, the quant tier the header declares, and a digest of the content of every
//! shard, whole. Hashing 20-49 GB costs tens of seconds, so each shard's digest is kept on disk beside what it
//! serves, valid against the file's stamp (`WeightsStamp`: path, size, modification time and identity on its
//! volume) and read through one handle proved to be that file. The bound is the stamp's, stated there: a
//! rewrite in place that keeps size and modification time is not seen.

use std::path::{Path, PathBuf};

use continuum_saved_state::{positional, Contract, Encoded, OwnedFile, Positional, Retention, SavedState, Store, Undecodable, Unencodable};
use sha2::{Digest, Sha256};

use crate::inference::weights_stamp::{StampRefusal, WeightsStamp};

/// A digest of a base's files (see the module).
#[derive(Clone, Copy, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub struct BaseDigest(pub [u8; 32]);

impl BaseDigest {
    /// Its first eight bytes in hex: a directory name for what is kept per base.
    pub fn short(&self) -> String {
        self.0[..8].iter().map(|byte| format!("{byte:02x}")).collect()
    }
}

impl std::fmt::Debug for BaseDigest {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "BaseDigest({})", self.short())
    }
}

/// One base: what state computed under its weights is bound to.
#[derive(Debug, Clone, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub struct BaseIdentity {
    pub model_id: String,
    /// The quant tier its header declares; `None` for a file that declares none.
    pub tier: Option<u32>,
    pub digest: BaseDigest,
}

/// Why a base's files could not be identified.
#[derive(Debug, thiserror::Error)]
pub enum BaseUnread {
    #[error("{}: {source}", path.display())]
    Io { path: PathBuf, source: std::io::Error },
    #[error(transparent)]
    Tier(#[from] super::tiers::TierUnread),
    #[error("{0} changed while it was read")]
    Changed(String),
    #[error("{0}")]
    Unreadable(String),
}

/// The kind: one shard's content digest, valid while the file is the stamped file.
pub struct ShardDigest;

impl SavedState for ShardDigest {
    const KIND: &'static str = "weights-digest";
    const FORMAT: u32 = 1;
    const RETENTION: Retention = Retention::PerKey { bound: "one 32-byte value per weights file path this node has served" };
    type Key = uuid::Uuid;
    type Contract = WeightsStamp;
    type Value = Positional<[u8; 32]>;
    type Medium = OwnedFile;
}

impl Encoded for WeightsStamp {
    fn encode(&self, out: &mut Vec<u8>) -> Result<(), Unencodable> {
        positional::encode(self, out)
    }
    fn decode(bytes: &[u8]) -> Result<Self, Undecodable> {
        positional::decode(bytes)
    }
}

impl Contract for WeightsStamp {
    fn diverged(&self, saved: &Self) -> Option<&'static str> {
        (self != saved).then_some("the file")
    }
}

/// The identity of the base whose first file is `first`. Each shard's digest comes from `digests` when its
/// file is still the stamped one, and is read whole (and kept) otherwise.
pub fn identity(model_id: &str, first: &Path, digests: &Store<ShardDigest>) -> Result<BaseIdentity, BaseUnread> {
    let tier = super::tiers::declared_tier(first)?;
    let mut all = Sha256::new();
    for shard in super::shard_set(first) {
        all.update(shard_digest(&shard, digests)?);
    }
    Ok(BaseIdentity { model_id: model_id.to_owned(), tier: tier.map(|tier| tier.0), digest: BaseDigest(all.finalize().into()) })
}

fn shard_digest(shard: &Path, digests: &Store<ShardDigest>) -> Result<[u8; 32], BaseUnread> {
    let stamp = WeightsStamp::of(shard).map_err(|source| BaseUnread::Io { path: shard.to_path_buf(), source })?;
    let key = uuid::Uuid::new_v5(&uuid::Uuid::NAMESPACE_OID, shard.as_os_str().as_encoded_bytes());
    if let Ok(kept) = digests.load(&key, &stamp).matched() {
        return Ok(kept.0);
    }
    let started = std::time::Instant::now();
    let digest: [u8; 32] = stamp
        .read_verified(|file| {
            let mut hasher = Sha256::new();
            std::io::copy(file, &mut hasher).map_err(|e| e.to_string())?;
            Ok(hasher.finalize().into())
        })
        .map_err(|refused| match refused {
            StampRefusal::Changed(what) => BaseUnread::Changed(what),
            StampRefusal::Unreadable(why) => BaseUnread::Unreadable(why),
        })?;
    continuum_base::probe!(class = "weights.digest.read", path = %shard.display(), bytes = stamp.bytes, took_ms = started.elapsed().as_millis() as u64,
        "a weights file was read whole for its content digest: once per file as it is on disk");
    if let Err(_probed_by_the_store) = digests.save(&key, &stamp, &Positional(digest)) {
        // a digest that cannot be kept is read again at the next start
    }
    Ok(digest)
}

#[cfg(test)]
mod tests {
    use super::*;
    use candle_core::quantized::gguf_file::{self, Value};

    /// A two-shard base under `dir`: a real (empty) GGUF header first, then `second`.
    fn two_shards(dir: &Path, second: &[u8]) -> PathBuf {
        let first = dir.join("m-00001-of-00002.gguf");
        let md = [("general.architecture", Value::String("qwen2".into())), ("general.file_type", Value::U32(15))];
        let refs: Vec<(&str, &Value)> = md.iter().map(|(k, v)| (*k, v)).collect();
        let mut file = std::fs::File::create(&first).expect("test: create"); // expect: the test's own precondition
        gguf_file::write(&mut file, &refs, &[]).expect("test: a header"); // expect: the test's own precondition
        std::fs::write(dir.join("m-00002-of-00002.gguf"), second).expect("test: write"); // expect: the test's own precondition
        first
    }

    // what this catches: a base keeping its identity when any byte of any shard changes (only the second shard
    // replaced; one byte changed in the middle of it), so minds and learned pairs of the old weights load on
    // the new; or the same content at another path being another base, so a drive move strands them.
    #[test]
    fn any_shards_content_is_the_base_and_its_place_is_not() {
        let (here, there, kept) = (tempfile::tempdir().expect("dir"), tempfile::tempdir().expect("dir"), tempfile::tempdir().expect("dir")); // expect: the test's own precondition
        let digests = Store::<ShardDigest>::at(kept.path().to_path_buf());
        let content = vec![7u8; 4096];
        let first = two_shards(here.path(), &content);
        let base = identity("m", &first, &digests).expect("test: identified"); // expect: what the test asserts
        assert_eq!(base.tier, Some(15));
        assert_eq!(identity("m", &first, &digests).expect("test: identified"), base, "a kept digest is the same digest");
        assert_eq!(identity("m", &two_shards(there.path(), &content), &digests).expect("test: identified"), base, "the same content elsewhere is the same base");

        let mut changed = content.clone();
        changed[2048] ^= 1;
        std::fs::write(here.path().join("m-00002-of-00002.gguf"), &changed).expect("test: replace shard 2"); // expect: the test's own precondition
        assert_ne!(identity("m", &first, &digests).expect("test: identified").digest, base.digest, "one byte of the second shard is another base");
    }

    // what this catches: a file that is not a model identified as some base.
    #[test]
    fn a_file_that_is_not_a_gguf_has_no_identity() {
        let dir = tempfile::tempdir().expect("dir"); // expect: the test's own precondition
        let path = dir.path().join("not.gguf");
        std::fs::write(&path, b"nope").expect("test: write"); // expect: the test's own precondition
        assert!(matches!(identity("m", &path, &Store::at(dir.path().join("kept"))), Err(BaseUnread::Tier(_))));
    }
}
