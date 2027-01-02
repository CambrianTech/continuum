//! An identity: `sha256:` and the hex SHA-256 of canonical bytes (a document, an entry) or of a file's own bytes
//! (work handed in). Held as its 32 bytes.

use std::fmt;
use std::str::FromStr;

use sha2::{Digest, Sha256};

const PREFIX: &str = "sha256:";

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub struct Id([u8; 32]);

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum NotAnId {
    #[error("an id starts with `sha256:`")]
    Prefix,
    #[error("an id is 64 lower-case hex digits after `sha256:`")]
    Hex,
}

impl Id {
    /// The identity of exactly these bytes.
    pub fn of(bytes: &[u8]) -> Self {
        Self(Sha256::digest(bytes).into())
    }

    pub fn bytes(&self) -> &[u8; 32] {
        &self.0
    }
}

impl fmt::Display for Id {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(PREFIX)?;
        self.0.iter().try_for_each(|byte| write!(f, "{byte:02x}"))
    }
}

impl fmt::Debug for Id {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Display::fmt(self, f)
    }
}

impl FromStr for Id {
    type Err = NotAnId;

    fn from_str(text: &str) -> Result<Self, NotAnId> {
        let hex = text.strip_prefix(PREFIX).ok_or(NotAnId::Prefix)?.as_bytes();
        if hex.len() != 64 {
            return Err(NotAnId::Hex);
        }
        let digit = |ascii: u8| match ascii {
            b'0'..=b'9' => Ok(ascii - b'0'),
            b'a'..=b'f' => Ok(ascii - b'a' + 10),
            _ => Err(NotAnId::Hex),
        };
        let mut bytes = [0u8; 32];
        for (byte, pair) in bytes.iter_mut().zip(hex.chunks_exact(2)) {
            *byte = digit(pair[0])? << 4 | digit(pair[1])?;
        }
        Ok(Self(bytes))
    }
}

impl serde::Serialize for Id {
    fn serialize<S: serde::Serializer>(&self, to: S) -> Result<S::Ok, S::Error> {
        to.collect_str(self)
    }
}

impl<'de> serde::Deserialize<'de> for Id {
    fn deserialize<D: serde::Deserializer<'de>>(from: D) -> Result<Self, D::Error> {
        let text = std::borrow::Cow::<str>::deserialize(from)?;
        text.parse().map_err(serde::de::Error::custom)
    }
}
