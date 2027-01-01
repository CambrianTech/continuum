//! `ArtifactSource` for the voice files a node fetches for itself: the third source, over
//! `live::audio::voice_catalog`. Each is one pinned file at a direct URL, placed under the one
//! models root; the adapters read the same entries for the file they open.

use super::{disk_state_of, ArtifactKind, ArtifactSource, ArtifactSpec, Content, DiskState, SourceKind};
use crate::live::audio::voice_catalog::{VoiceFile, VOICE_CATALOG};

/// Provisions speech and voice-activity model files from `VOICE_CATALOG`.
pub struct VoiceSource;

/// The catalog entry as provisioning fetches it.
pub fn spec_of(file: &VoiceFile) -> ArtifactSpec {
    ArtifactSpec {
        id: file.id.to_string(),
        url: file.url.to_string(),
        source_kind: SourceKind::Direct,
        content: Content::Pinned(file.identity()),
        license: Some(file.license.to_string()),
    }
}

impl ArtifactSource for VoiceSource {
    fn kind(&self) -> ArtifactKind {
        ArtifactKind::Voice
    }

    fn catalog(&self) -> Vec<ArtifactSpec> {
        VOICE_CATALOG.iter().map(|file| spec_of(file)).collect()
    }

    fn disk_state(&self, id: &str) -> DiskState {
        match VOICE_CATALOG.iter().find(|file| file.id == id).map(|file| file.path()) {
            Some(Ok(path)) => disk_state_of(path),
            Some(Err(_)) | None => DiskState::Absent, // no home, or not a voice file: nothing of it is on disk
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // what this catches: a voice file projected without its digest (fetched unverified and not
    // resumable), and an id provisioning cannot map back to a file on disk.
    #[test]
    fn every_voice_file_is_pinned_and_found_by_its_id() {
        let source = VoiceSource;
        assert_eq!(source.kind(), ArtifactKind::Voice);
        let specs = source.catalog();
        assert_eq!(specs.len(), VOICE_CATALOG.len());
        for (spec, file) in specs.iter().zip(VOICE_CATALOG) {
            assert_eq!(spec.content, Content::Pinned(file.identity()));
            assert_eq!(source.disk_state(&spec.id), DiskState::Absent, "a test home holds no voice file");
        }
        assert_eq!(source.disk_state("no-such-voice"), DiskState::Absent);
    }
}
