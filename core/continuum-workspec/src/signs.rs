//! Whoever holds a key. The proof's signature is Ed25519 over an entry's canonical bytes (spec, "Proof", step 3).
//! This crate holds no key: the owner of a key implements [`Signs`], and the bytes to sign are handed to it.

use ed25519_dalek::{Signature, Signer, SigningKey, VerifyingKey};

pub const PUBLIC_KEY_LEN: usize = ed25519_dalek::PUBLIC_KEY_LENGTH;
pub const SIGNATURE_LEN: usize = ed25519_dalek::SIGNATURE_LENGTH;

/// A key's holder, asked to sign. The public half says which key signed; whose it is is the trust file's to say.
pub trait Signs {
    fn key(&self) -> [u8; PUBLIC_KEY_LEN];
    fn sign(&self, bytes: &[u8]) -> [u8; SIGNATURE_LEN];
}

/// The plain adapter: a key held in this process's memory by its owner.
impl Signs for SigningKey {
    fn key(&self) -> [u8; PUBLIC_KEY_LEN] {
        self.verifying_key().to_bytes()
    }

    fn sign(&self, bytes: &[u8]) -> [u8; SIGNATURE_LEN] {
        Signer::sign(self, bytes).to_bytes()
    }
}

/// Whether `signature` is `key`'s over `bytes`, strictly (no malleable encodings).
pub(crate) fn signed_by(key: &[u8; PUBLIC_KEY_LEN], bytes: &[u8], signature: &[u8; SIGNATURE_LEN]) -> bool {
    VerifyingKey::from_bytes(key).is_ok_and(|key| key.verify_strict(bytes, &Signature::from_bytes(signature)).is_ok())
}
