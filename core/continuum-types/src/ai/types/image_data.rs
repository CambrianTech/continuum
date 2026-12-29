//! An attachment keeps its original allocation across prompt fits. Only the
//! serializer and remote adapters need a textual representation.
use base64::{engine::general_purpose::STANDARD, Engine};
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use std::{borrow::Cow, fmt, sync::Arc};
use ts_rs::TS;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS, schemars::JsonSchema)]
#[ts(export, export_to = "../../../protocol/typescript/ai/ImageInput.ts")]
#[serde(rename_all = "camelCase")]
pub struct ImageInput {
    #[serde(skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub url: Option<String>,
    #[serde(rename = "base64", skip_serializing_if = "Option::is_none")]
    #[ts(optional, as = "Option<String>", rename = "base64")]
    #[schemars(with = "Option<String>")]
    pub data: Option<ImageData>,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub mime_type: Option<String>,
}

#[derive(Clone, PartialEq)]
pub enum ImageData {
    Bytes(Arc<Vec<u8>>),
    Base64(Arc<str>),
}

impl ImageData {
    pub fn for_wire(&self) -> Cow<'_, str> {
        match self {
            Self::Bytes(bytes) => Cow::Owned(STANDARD.encode(bytes.as_slice())),
            Self::Base64(text) => Cow::Borrowed(text),
        }
    }
}

impl fmt::Debug for ImageData {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Bytes(bytes) => f.debug_tuple("Bytes").field(&bytes.len()).finish(),
            Self::Base64(text) => f.debug_tuple("Base64").field(&text.len()).finish(),
        }
    }
}

impl Serialize for ImageData {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.for_wire())
    }
}
impl<'de> Deserialize<'de> for ImageData {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        String::deserialize(deserializer).map(Self::from)
    }
}
impl From<String> for ImageData {
    fn from(text: String) -> Self {
        Self::Base64(text.into())
    }
}
impl From<&str> for ImageData {
    fn from(text: &str) -> Self {
        Self::Base64(text.into())
    }
}
impl From<Vec<u8>> for ImageData {
    fn from(bytes: Vec<u8>) -> Self {
        Self::Bytes(Arc::new(bytes))
    }
}
