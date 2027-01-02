//! An entry's proof as the spec writes it: `sig: { alg, key, value }`, the key and the signature base64url without
//! padding (spec, "Proof", step 3). This file is the wire: bytes become text here because the spec's documents are
//! JSON another program reads, and nowhere else in the crate.

use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine;
use serde::{Deserialize, Serialize};

use crate::signs::{PUBLIC_KEY_LEN, SIGNATURE_LEN};

/// Exactly `N` bytes, written as base64url without padding and read back only from that one spelling of them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Unpadded<const N: usize>(pub [u8; N]);

impl<const N: usize> Serialize for Unpadded<N> {
    fn serialize<S: serde::Serializer>(&self, to: S) -> Result<S::Ok, S::Error> {
        to.serialize_str(&URL_SAFE_NO_PAD.encode(self.0))
    }
}

impl<'de, const N: usize> Deserialize<'de> for Unpadded<N> {
    fn deserialize<D: serde::Deserializer<'de>>(from: D) -> Result<Self, D::Error> {
        let text = std::borrow::Cow::<str>::deserialize(from)?;
        let mut bytes = [0u8; N];
        // decoded, then written again and compared: trailing bits or another alphabet would be a second spelling
        // of the same bytes, and a record whose text can change without its proof changing is not append-only
        match URL_SAFE_NO_PAD.decode_slice(text.as_bytes(), &mut bytes) {
            Ok(written) if written == N && URL_SAFE_NO_PAD.encode(bytes) == text => Ok(Self(bytes)),
            _ => Err(serde::de::Error::custom("not these many bytes as unpadded base64url")),
        }
    }
}

/// The proof's one algorithm. Another name does not decode: an entry signed some other way is not this proof.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) enum Alg {
    #[serde(rename = "ed25519")]
    Ed25519,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Proof {
    pub(crate) alg: Alg,
    pub(crate) key: Unpadded<PUBLIC_KEY_LEN>,
    pub(crate) value: Unpadded<SIGNATURE_LEN>,
}
