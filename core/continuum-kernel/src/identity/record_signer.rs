//! **A mind signs her run records with a key only her node holds.**
//!
//! A run record's entry is proof that someone did a piece of work (`continuum-workspec`): it is signed, and
//! whose key signed it is what a verifier's trust file maps to a name. That key is not her airc transport key:
//! one that delivers messages must not also attest authorship, and a leaked or rotated transport key must not
//! rewrite who did what. So her node makes a second key for her at first use, keeps it in a file only this
//! user can read beside her other state (`citizens/peers/<her id>/keys/record.key`, through
//! [`continuum_host::private_file`]), and hands out only this capability. The bytes never leave it: it answers
//! her public key and signs what the one append command gives it, and prints nothing of itself.
//!
//! Who she is in a record's `by` is her immutable id ([`RecordSigner::persona`]), never a display name: a name
//! can be changed, and the trust file binds the id to the public key.

use std::path::Path;

use continuum_host::private_file::{PrivateDir, PrivateRefusal};
use continuum_workspec::{Signs, PUBLIC_KEY_LEN, SIGNATURE_LEN};
use ed25519_dalek::SigningKey;

use super::{citizen_peer_dir, PeerId};

/// The capability to sign `persona`'s run records on this node.
pub struct RecordSigner {
    persona: PeerId,
    key: SigningKey,
}

impl RecordSigner {
    /// Her signer under the continuum home at `root`: her key is read, or made now if this is her first use.
    /// Two first uses at once end with one key. A key file that is damaged, readable by others or a link is
    /// refused ([`PrivateRefusal`]) and never replaced: a new key would be a new author.
    pub fn of(root: &Path, persona: PeerId) -> Result<Self, PrivateRefusal> {
        let hers = citizen_peer_dir(root, persona);
        std::fs::create_dir_all(&hers)?;
        let keys = PrivateDir::open_or_make(&hers.join("keys"))?;
        let secret = keys.held_or_made(Path::new("record.key"), || SigningKey::generate(&mut rand::rngs::OsRng).to_bytes())?;
        Ok(Self { persona, key: SigningKey::from_bytes(secret.expose()) })
    }

    /// Whose records these are: what an entry's `by` carries.
    pub fn persona(&self) -> PeerId {
        self.persona
    }
}

impl std::fmt::Debug for RecordSigner {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RecordSigner").field("persona", &self.persona).finish_non_exhaustive()
    }
}

impl Signs for RecordSigner {
    fn key(&self) -> [u8; PUBLIC_KEY_LEN] {
        Signs::key(&self.key)
    }

    fn sign(&self, bytes: &[u8]) -> [u8; SIGNATURE_LEN] {
        Signs::sign(&self.key, bytes)
    }
}

#[cfg(test)]
mod tests {
    use continuum_workspec::record::{next, verify, Draft};

    use super::*;

    // what this catches: a restart (or a second caller) giving her a different key, two minds sharing one, a
    // signature a verifier does not attribute to her key, or her key living where her airc key does.
    #[test]
    fn her_key_is_made_once_is_hers_alone_and_signs_what_verifies() {
        let root = tempfile::tempdir().expect("a home");
        let (her, another) = (PeerId::new(), PeerId::new());
        let first = match RecordSigner::of(root.path(), her) {
            Ok(first) => first,
            // an OS with no verified private file yet (Windows) refuses and writes nothing: that refusal is its contract
            Err(PrivateRefusal::Unsupported) => return assert!(!citizen_peer_dir(root.path(), her).join("keys").exists()),
            Err(refused) => panic!("made at first use: {refused}"),
        };
        let again = RecordSigner::of(root.path(), her).expect("read back");
        let theirs = RecordSigner::of(root.path(), another).expect("another mind's");
        assert_eq!(Signs::key(&first), Signs::key(&again), "one key across uses");
        assert_ne!(Signs::key(&first), Signs::key(&theirs), "each mind her own");
        assert!(citizen_peer_dir(root.path(), her).join("keys").join("record.key").is_file(), "beside her state, in its own directory");

        let by = her.as_uuid().to_string();
        let body = serde_json::Map::from_iter([("order".to_owned(), serde_json::json!(format!("sha256:{}", "0".repeat(64)))), ("recipe".to_owned(), serde_json::json!(format!("sha256:{}", "1".repeat(64))))]);
        let (line, head) = next(None, Draft { run: "a-run.1", at: "2027-01-02T00:00:00Z", by: &by, kind: "opened", body }, &first).expect("signed");
        let verified = verify(&format!("{line}\n")).expect("her entry verifies");
        assert_eq!((verified.head, verified.signers), (head, vec![Signs::key(&again)]), "and names her key as its signer");
        assert!(!format!("{first:?}").contains("key"), "the capability prints nothing of its key");
    }
}
