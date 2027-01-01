//! The voice files this node fetches for itself: what each is, where it is published, and the
//! bytes it must be (PROVISIONING-SYSTEM.md, "A node's voice is a provisioned artifact").
//!
//! One entry per file, read by the adapter that opens it (its path), by provisioning (its
//! source and identity: `continuum-core` `provisioning::VoiceSource`) and by the fetcher that
//! brings what is absent. An adapter never keeps a list of file names it might find: the file
//! it opens is the one named here, under the root every other model of this node is kept in.
//!
//! A voice is a set: the model alone speaks nothing without its vocabulary and a speaker. The
//! model's digest and length are the host's own (read 2026-12-28 and checked against a file on
//! the Intel Mac); the tokenizer's and the speaker's were measured 2027-01-01 on files the
//! retired download script had fetched from the same URLs. A host that publishes other bytes is
//! refused.

use std::path::PathBuf;

use continuum_host::durable::PartialIdentity;
use continuum_kernel::paths::ContinuumLayout;

/// This process has no continuum home, so nothing of a voice can be placed or found.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("no continuum home to keep voice files under: {0}")]
pub struct NoHome(String);

/// One published file of a voice adapter.
#[derive(Debug, PartialEq, Eq)]
pub struct VoiceFile {
    /// Its id in the provisioning catalog.
    pub id: &'static str,
    /// Where it lives under the model root (`genome/models` in the continuum home).
    pub place: &'static str,
    pub url: &'static str,
    pub sha256: [u8; 32],
    pub length: u64,
    pub license: &'static str,
}

impl VoiceFile {
    /// Where this node keeps it.
    pub fn path(&self) -> Result<PathBuf, NoHome> {
        ContinuumLayout::home().map(|home| home.genome_models().join(self.place)).map_err(NoHome)
    }

    /// The bytes it must be.
    pub fn identity(&self) -> PartialIdentity {
        PartialIdentity { sha256: self.sha256, length: self.length }
    }

    /// Whether it is on this node at its length. Its digest was checked when it was placed.
    pub fn is_here(&self) -> Result<bool, NoHome> {
        let path = self.path()?;
        Ok(std::fs::metadata(path).is_ok_and(|file| file.is_file() && file.len() == self.length))
    }
}

/// The Kokoro speech model (82M; 8-bit weights, 16-bit activations).
pub const KOKORO_MODEL: VoiceFile = VoiceFile {
    id: "kokoro-82m",
    place: "kokoro-82m/model_q8f16.onnx",
    url: "https://huggingface.co/onnx-community/Kokoro-82M-v1.0-ONNX/resolve/main/onnx/model_q8f16.onnx",
    sha256: [0x04, 0xc6, 0x58, 0xae, 0xc1, 0xb6, 0x00, 0x88, 0x57, 0xc2, 0xad, 0x10, 0xf8, 0xc5, 0x89, 0xd4, 0x18, 0x0d, 0x0e, 0xc4, 0x27, 0xe7, 0xe6, 0x11, 0x8c, 0xeb, 0x48, 0x7e, 0x21, 0x5c, 0x3c, 0xd0],
    length: 86_033_585,
    license: "Apache-2.0",
};

/// Kokoro's phoneme vocabulary.
pub const KOKORO_TOKENIZER: VoiceFile = VoiceFile {
    id: "kokoro-82m-tokenizer",
    place: "kokoro-82m/tokenizer.json",
    url: "https://huggingface.co/onnx-community/Kokoro-82M-v1.0-ONNX/resolve/main/tokenizer.json",
    sha256: [0x77, 0xa0, 0x2c, 0x8e, 0x16, 0x44, 0x13, 0x29, 0x9b, 0x4b, 0x4c, 0x40, 0x3b, 0x14, 0xf8, 0xe0, 0xe1, 0xc1, 0xb7, 0x27, 0xdb, 0x4d, 0x46, 0xa0, 0x9d, 0x63, 0x27, 0xb8, 0x61, 0x06, 0x0a, 0x34],
    length: 3497,
    license: "Apache-2.0",
};

/// Kokoro's `af` voice, the one every other voice name falls back to.
pub const KOKORO_VOICE_AF: VoiceFile = VoiceFile {
    id: "kokoro-82m-voice-af",
    place: "kokoro-82m/voices/af.bin",
    url: "https://huggingface.co/onnx-community/Kokoro-82M-v1.0-ONNX/resolve/main/voices/af.bin",
    sha256: [0xa4, 0xf1, 0x1d, 0x9d, 0x05, 0x5a, 0x12, 0xbf, 0xa0, 0xdb, 0x26, 0x68, 0xa3, 0xe4, 0xf0, 0xef, 0x8f, 0xd1, 0xf1, 0xcc, 0xca, 0x69, 0x49, 0x44, 0x79, 0x71, 0x8e, 0x44, 0xdb, 0xf9, 0xe4, 0x1a],
    length: 524288,
    license: "Apache-2.0",
};

/// Every file fetched, in the order it is brought.
pub const VOICE_CATALOG: [&VoiceFile; 3] = [&KOKORO_MODEL, &KOKORO_TOKENIZER, &KOKORO_VOICE_AF];

/// The catalogued files this node does not hold.
pub fn absent() -> Result<Vec<&'static VoiceFile>, NoHome> {
    let mut absent = Vec::new();
    for file in VOICE_CATALOG {
        if !file.is_here()? {
            absent.push(file);
        }
    }
    Ok(absent)
}

#[cfg(test)]
mod tests {
    use super::*;

    // what this catches: two entries placed at one path or under one id (the second fetch would
    // replace the first file, and provisioning could not tell them apart), and a file placed
    // outside the model root.
    #[test]
    fn every_file_has_its_own_id_and_its_own_place_under_the_root() {
        for (at, file) in VOICE_CATALOG.iter().enumerate() {
            assert!(!file.place.starts_with('/') && !file.place.contains(".."), "{} leaves the root", file.place);
            for other in &VOICE_CATALOG[at + 1..] {
                assert!(file.id != other.id && file.place != other.place, "{} and {} collide", file.id, other.id);
            }
        }
    }

    // what this catches: a file counted present when a fetch left it short, so the adapter opens a
    // truncated model; and the root depending on the working directory (the M5, 2027-01-01: the
    // files were in the checkout, the core ran from its home and found none).
    #[test]
    fn a_file_is_here_only_whole_and_only_under_the_home() {
        let path = KOKORO_TOKENIZER.path().expect("a test build has a home");
        assert!(path.is_absolute() && path.ends_with("genome/models/kokoro-82m/tokenizer.json"), "{}", path.display());
        std::fs::create_dir_all(path.parent().expect("it has a directory")).expect("directory");
        std::fs::write(&path, b"short").expect("write");
        assert_eq!(KOKORO_TOKENIZER.is_here(), Ok(false));
        std::fs::write(&path, vec![0u8; KOKORO_TOKENIZER.length as usize]).expect("write");
        assert_eq!(KOKORO_TOKENIZER.is_here(), Ok(true));
        assert!(!absent().expect("a home").contains(&&KOKORO_TOKENIZER));
    }
}
