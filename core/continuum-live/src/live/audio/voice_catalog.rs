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
//! the Intel Mac); the tokenizer's was measured 2027-01-01 on a file the retired download script
//! had fetched from the same URL, and fetched and verified live that day; each speaker's is the
//! host's own. A host that publishes other bytes is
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

/// A sha256 as the host prints it, as its bytes. A digest of the wrong length or with a letter that is
/// not a hex digit does not compile.
const fn digest(hex: &str) -> [u8; 32] {
    let hex = hex.as_bytes();
    assert!(hex.len() == 64, "a sha256 is 64 hex digits");
    let mut bytes = [0u8; 32];
    let mut at = 0;
    while at < 32 {
        bytes[at] = nibble(hex[2 * at]) << 4 | nibble(hex[2 * at + 1]);
        at += 1;
    }
    bytes
}

const fn nibble(digit: u8) -> u8 {
    match digit {
        b'0'..=b'9' => digit - b'0',
        b'a'..=b'f' => digit - b'a' + 10,
        _ => panic!("a sha256 is written in lowercase hex"),
    }
}

const fn speaker(id: &'static str, place: &'static str, url: &'static str, sha256: &str, length: u64) -> VoiceFile {
    VoiceFile { id, place, url, sha256: digest(sha256), length, license: "Apache-2.0" }
}

/// The Kokoro speech model (82M; 8-bit weights, 16-bit activations).
pub const KOKORO_04c658aec1b6008857c2ad10f8c589d4180d0ec427e7e6118ceb487e215c3cd0: VoiceFile = VoiceFile {
    id: "kokoro-82m",
    place: "kokoro-82m/model_q8f16.onnx",
    url: "https://huggingface.co/onnx-community/Kokoro-82M-v1.0-ONNX/resolve/main/onnx/model_q8f16.onnx",
    sha256: digest("04c658aec1b6008857c2ad10f8c589d4180d0ec427e7e6118ceb487e215c3cd0"),
    length: 86_033_585,
    license: "Apache-2.0",
};

/// Kokoro's phoneme vocabulary.
pub const KOKORO_77a02c8e164413299b4b4c403b14f8e0e1c1b727db4d46a09d6327b861060a34ENIZER: VoiceFile = VoiceFile {
    id: "kokoro-82m-tokenizer",
    place: "kokoro-82m/tokenizer.json",
    url: "https://huggingface.co/onnx-community/Kokoro-82M-v1.0-ONNX/resolve/main/tokenizer.json",
    sha256: digest("77a02c8e164413299b4b4c403b14f8e0e1c1b727db4d46a09d6327b861060a34"),
    length: 3497,
    license: "Apache-2.0",
};

/// Kokoro's speakers, one file each: every voice id the adapter offers has its own, so two residents
/// given two voices sound like two people. Digests and lengths are the host's own (read 2027-01-01).
pub static KOKORO_SPEAKERS: [VoiceFile; 11] = [
    speaker("kokoro-82m-voice-af", "kokoro-82m/voices/af.bin", "https://huggingface.co/onnx-community/Kokoro-82M-v1.0-ONNX/resolve/main/voices/af.bin", "a4f11d9d055a12bfa0db2668a3e4f0ef8fd1f1ccca69494479718e44dbf9e41a", 524288),
    speaker("kokoro-82m-voice-af_bella", "kokoro-82m/voices/af_bella.bin", "https://huggingface.co/onnx-community/Kokoro-82M-v1.0-ONNX/resolve/main/voices/af_bella.bin", "f69d836209b78eb8c66e75e3cda491e26ea838a3674257e9d4e5703cbaf55c8b", 522240),
    speaker("kokoro-82m-voice-af_nicole", "kokoro-82m/voices/af_nicole.bin", "https://huggingface.co/onnx-community/Kokoro-82M-v1.0-ONNX/resolve/main/voices/af_nicole.bin", "cd2191ab31b914ed7b318416b0e4440fdf392ddad9106a060819aa600a64f59a", 522240),
    speaker("kokoro-82m-voice-af_sarah", "kokoro-82m/voices/af_sarah.bin", "https://huggingface.co/onnx-community/Kokoro-82M-v1.0-ONNX/resolve/main/voices/af_sarah.bin", "4409fbc125afabacc615d94db5398d847006a737b0247d6892b7a9a0007a2f0a", 522240),
    speaker("kokoro-82m-voice-af_sky", "kokoro-82m/voices/af_sky.bin", "https://huggingface.co/onnx-community/Kokoro-82M-v1.0-ONNX/resolve/main/voices/af_sky.bin", "4435255c9744f3f31659e0d714ab7689bf65d9e77ec1cce060f083912614f0b9", 522240),
    speaker("kokoro-82m-voice-am_adam", "kokoro-82m/voices/am_adam.bin", "https://huggingface.co/onnx-community/Kokoro-82M-v1.0-ONNX/resolve/main/voices/am_adam.bin", "162b035ed91cfc48b6046982184c645f72edcdd1b82843347f605d7bf7b15716", 522240),
    speaker("kokoro-82m-voice-am_michael", "kokoro-82m/voices/am_michael.bin", "https://huggingface.co/onnx-community/Kokoro-82M-v1.0-ONNX/resolve/main/voices/am_michael.bin", "1d1f21dd8da39c30705cd4c75d039d265e9bc4a2a93ed09bc9e1b1225eb95ba1", 522240),
    speaker("kokoro-82m-voice-bf_emma", "kokoro-82m/voices/bf_emma.bin", "https://huggingface.co/onnx-community/Kokoro-82M-v1.0-ONNX/resolve/main/voices/bf_emma.bin", "669fe0647f9dd04fcab92f1439a40eeb4c8b4ab1f82e4996fe3d918ce4a63b73", 522240),
    speaker("kokoro-82m-voice-bf_isabella", "kokoro-82m/voices/bf_isabella.bin", "https://huggingface.co/onnx-community/Kokoro-82M-v1.0-ONNX/resolve/main/voices/bf_isabella.bin", "3754352c4aaa46d17f27654ab7518d65b62ad6163a0f55a5f4330c2da2c4e94f", 522240),
    speaker("kokoro-82m-voice-bm_george", "kokoro-82m/voices/bm_george.bin", "https://huggingface.co/onnx-community/Kokoro-82M-v1.0-ONNX/resolve/main/voices/bm_george.bin", "c4b235a4c1f2cd3b939fed08b899ce9385638b763f7b73a59616c4fc9bd6c9bc", 522240),
    speaker("kokoro-82m-voice-bm_lewis", "kokoro-82m/voices/bm_lewis.bin", "https://huggingface.co/onnx-community/Kokoro-82M-v1.0-ONNX/resolve/main/voices/bm_lewis.bin", "b8f671cef828c30e66fdf0b0756a76bba58f6bb3398cbbf27058642acbcedb97", 522240),
];

/// The speaker file of one Kokoro voice id.
pub fn kokoro_speaker(voice: &str) -> Option<&'static VoiceFile> {
    KOKORO_SPEAKERS.iter().find(|file| file.place.strip_prefix("kokoro-82m/voices/").and_then(|name| name.strip_suffix(".bin")) == Some(voice))
}

/// Every file fetched, in the order it is brought: what speaks first, then each further speaker.
pub fn catalog() -> impl Iterator<Item = &'static VoiceFile> {
    [&KOKORO_04c658aec1b6008857c2ad10f8c589d4180d0ec427e7e6118ceb487e215c3cd0, &KOKORO_77a02c8e164413299b4b4c403b14f8e0e1c1b727db4d46a09d6327b861060a34ENIZER].into_iter().chain(&KOKORO_SPEAKERS)
}

/// The catalogued files this node does not hold.
pub fn absent() -> Result<Vec<&'static VoiceFile>, NoHome> {
    let mut absent = Vec::new();
    for file in catalog() {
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
        let files: Vec<_> = catalog().collect();
        for (at, file) in files.iter().enumerate() {
            assert!(!file.place.starts_with('/') && !file.place.contains(".."), "{} leaves the root", file.place);
            for other in &files[at + 1..] {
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
