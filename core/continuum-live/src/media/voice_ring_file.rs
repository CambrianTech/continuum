//! The file a voice's samples live in, made by the core and filled by whoever speaks: her own mouth in this process, the
//! mixer, or the bridge for a voice that comes from a call.
//!
//! New root in this crate, and why: a voice's ring was made by its speaker in the system's temporary directory with only
//! its memory claimed, the fault `camera_files` ended for a camera. This is that maker for a voice: one file, its bytes
//! claimed on the drive and in memory before a sample is written, in the same place and under the same names.

use continuum_blocks::{Instance, Regions};
use continuum_frame::{Generation, SourceId, VoiceGeometry};
use continuum_frame_block::voice::VoiceRing;

use super::camera_files::{Names, Unmade};
use super::frame_block::VoiceReader;

/// Where this process names its media files. Asked at each opening, as regions are.
pub type Place = fn() -> std::io::Result<&'static Instance>;

/// This core's one place for voice names, joined at the first voice.
pub fn node_place() -> std::io::Result<&'static Instance> {
    static PLACE: std::sync::OnceLock<Instance> = std::sync::OnceLock::new();
    match PLACE.get() {
        Some(place) => Ok(place),
        None => {
            let joined = super::camera_files::place()?;
            Ok(PLACE.get_or_init(|| joined)) // two first voices at once: one place is kept, the other's lease ends with it
        }
    }
}

/// What a voice needs room for.
#[derive(Clone, Copy, Debug)]
pub struct Wanted {
    pub source: SourceId,
    pub generation: Generation,
    pub geometry: VoiceGeometry,
}

/// A voice's ring: read here, and to be filled by the speaker told of `ring`.
pub struct VoiceRingFile {
    pub reader: VoiceReader,
    pub ring: VoiceRing,
    /// Until the speaker has it mapped. Readers and speaker keep the file without its name.
    pub names: Names,
}

/// Make the file in `place`, its bytes claimed on the drive and in memory before a speaker can write one.
pub fn make(place: &Instance, regions: &dyn Regions, wanted: Wanted) -> Result<VoiceRingFile, Unmade> {
    let Wanted { source, generation, geometry } = wanted;
    let names = Names::under(place)?; // dropped by a refusal below, after the region made in it
    let ring = VoiceRing { path: names.named("voice"), source, generation, geometry };
    let reader = VoiceReader::over(regions.create_named(&ring.path, ring.bytes()?)?, &ring)?;
    Ok(VoiceRingFile { reader, ring, names })
}

/// A test's place: a directory of its own, kept for the test process.
#[cfg(test)]
pub fn test_place() -> std::io::Result<&'static Instance> {
    let root = Box::leak(Box::new(tempfile::tempdir()?));
    let (place, _) = Instance::join(root.path(), "core")?;
    Ok(Box::leak(Box::new(place)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use continuum_blocks::fixtures::Pages;
    use continuum_blocks::TierKind;
    use continuum_frame::CaptureTime;
    use continuum_frame_block::voice::VoiceWriter;
    use std::num::{NonZeroU16, NonZeroU32};

    type Checked = Result<(), Box<dyn std::error::Error>>;

    // what this catches: a speaker that makes a file of its own beside the one the core claimed, or a ring whose name
    // has to outlive the moment its speaker mapped it.
    #[test]
    fn a_speaker_fills_the_file_the_core_made_and_both_outlive_its_name() -> Checked {
        let place = test_place()?;
        let (rate, one) = (NonZeroU32::new(16_000).ok_or("a rate")?, NonZeroU16::MIN);
        let (span, slots) = (NonZeroU16::new(320).ok_or("a span")?, NonZeroU16::new(4).ok_or("slots")?);
        let geometry = VoiceGeometry { rate, channels: one, span, slots };
        let wanted = Wanted { source: SourceId(3), generation: Generation(1), geometry };
        let VoiceRingFile { reader, ring, names } = make(place, &Pages(TierKind::Ram), wanted)?;
        let mut speaker = VoiceWriter::fill(ring)?;
        drop(names);
        assert_eq!(std::fs::read_dir(place.dir())?.count(), 0);
        let mut open = speaker.open(span, CaptureTime(5))?;
        open.samples().fill(7);
        let held = reader.hold(open.commit()).ok_or("the span")?;
        assert_eq!(held.samples(), [7; 320]);
        Ok(())
    }
}
