//! A mind's voice in one activity: her ring there, open while someone wants to hear her, and the mouth that says into it.
//!
//! It is what a listener reads whether or not a call was made or a person is present. Where a call plays the same words, the
//! call says when they are heard ([`Line::tells`]) and the ring says nothing twice.

use std::num::{NonZeroU16, NonZeroU32};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::Instant;

use continuum_flow::dataflow::OwnerId;
use continuum_frame::{CaptureTime, Generation, SourceId, VoiceGeometry};
use continuum_frame_block::voice::{VoiceRing, VoiceWriter};
use continuum_frame_block::RingError;
use continuum_sage::component::{node, start, Running};
use uuid::Uuid;

use super::mouth::{Anchor, Input, Line, Mouth, Said, Speaking as Mouthing};
use crate::live::transport::bridge_client::{heard, Speaking, VoiceHeard};
use crate::media::frame_block::{open_voice, Node, Opening, Unheld};
use crate::media::rings::{OpenedRing, Publication};
use crate::media::voice_ring::VoiceRings;

/// Spans a second: 20 ms each, the frame a call's audio is cut in, so a voice and a call are cut alike.
const SPANS_A_SECOND: u8 = 50;
/// The spans a ring keeps: 2 s of speech, what a listener may fall behind before it is told that it missed some.
const KEPT: NonZeroU16 = NonZeroU16::MIN.saturating_add(99);

/// Why she has no voice there.
#[derive(Debug, thiserror::Error)]
pub enum Voiceless {
    #[error("a voice of {0} samples a second cannot be cut in spans")]
    Rate(u32),
    #[error(transparent)]
    Ring(#[from] RingError),
    #[error(transparent)]
    Unheld(#[from] Unheld),
}

type Told = Box<dyn FnMut(Said) + Send>;

pub struct OwnVoice {
    of: Publication,
    opening: Opening,
    rate: u32,
    path: PathBuf,
    rings: &'static VoiceRings,
    mouth: Running<Mouthing<Told>>,
}

/// Where a voice is opened, and whose.
pub struct Opens {
    pub by: Speaking,
    pub of: Publication,
    pub rings: &'static VoiceRings,
    pub regions: Node,
}

impl OwnVoice {
    /// Open her voice at `rate` samples a second.
    pub fn open(Opens { by, of, rings, regions }: Opens, rate: u32) -> Result<Self, Voiceless> {
        static OPENED: AtomicU32 = AtomicU32::new(0);
        let a_second = NonZeroU32::new(rate).ok_or(Voiceless::Rate(rate))?;
        let span = u16::try_from(rate / u32::from(SPANS_A_SECOND)).ok().and_then(NonZeroU16::new).ok_or(Voiceless::Rate(rate))?;
        let geometry = VoiceGeometry { rate: a_second, channels: NonZeroU16::MIN, span, slots: KEPT };
        let path = std::env::temp_dir().join(format!("continuum-voice-{}", Uuid::new_v4()));
        let source = SourceId(OPENED.fetch_add(1, Ordering::Relaxed)); // names the opening's file only: a listener asks by publication
        let writer = VoiceWriter::create(VoiceRing { path: path.clone(), source, generation: Generation(1), geometry })?;
        let reader = open_voice(regions().map_err(Unheld::Node)?.as_ref(), writer.ring())?;
        let opening = reader.opening();
        rings.open(of.clone(), OpenedRing { reader, per_second: SPANS_A_SECOND, opened_by: opening });
        let now = Instant::now();
        let mouth = Mouth::new(writer, Anchor { at: now, captured: CaptureTime(0) }); // her clock starts as her voice opens
        let told = {
            let of = of.clone();
            Box::new(move |said| match said {
                Said::Begins(sentence) => drop(rings.begins(&of, opening, sentence)), // false once she closed: nobody is left to tell
                Said::Span(note) => drop(rings.note(&of, opening, note)),
                Said::Lost(why) => continuum_base::probe!(class = "live.voice.span_lost", channel = &*of.channel, error = %why, "a span of a voice was not written: every listener is told it missed it"),
                Said::Playout(playout) => heard(VoiceHeard::Played { by: by.clone(), playout }),
            }) as Told
        };
        let mouth = start(Mouthing { mouth, said: told }, node(), OwnerId(Uuid::nil()), 0);
        Ok(Self { of, opening, rate, path, rings, mouth })
    }

    /// What her samples must be at to be said here.
    pub fn rate(&self) -> u32 {
        self.rate
    }

    /// Say `line` after what she is saying.
    pub async fn say(&self, line: Line) -> bool {
        self.mouth.tell(Input::Say(line)).await
    }
}

impl Drop for OwnVoice {
    /// Her listeners are told; what one holds of her stays mapped until it lets go.
    fn drop(&mut self) {
        self.rings.close(&self.of, self.opening);
        if let Err(kept) = std::fs::remove_file(&self.path) {
            continuum_base::probe!(class = "live.voice.file_kept", path = %self.path.display(), error = %kept, "a closed voice's file could not be removed while it is mapped");
        }
    }
}
