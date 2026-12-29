//! A voice that comes from a call, as the core binds it: the ring made and claimed here, announced to the bridge, and
//! opened to listeners once the bridge says it has it mapped and how its clock lies on this node's.

use std::num::{NonZeroU16, NonZeroU32};
use std::time::Instant;

use continuum_bridge_protocol::{BridgeClock, MediaKind, VoiceAnswer, VoiceRefused, VoiceWant};
use continuum_frame::{ArrivalTime, CaptureTime, ClockMap, SourceId, VoiceGeometry};
use continuum_kernel::resources::topology::NoNode;

use super::{joined, short_of, Connection, InMediaBinding, MediaFrame, PublishedTrack, Seen, Tracks};
use crate::media::camera_files;
use crate::media::frame_block::{Opening, VoiceReader};
use crate::media::rings::{OpenedRing, Publication};
use crate::media::voice_ring::voices;
use crate::media::voice_ring_file::{self, VoiceRingFile, Wanted};

/// A voice track's ring.
pub(super) enum Voice {
    /// Made and announced: the bridge has not said it has it mapped, so no listener is offered it.
    Made { want: u32, reader: VoiceReader, per_second: u8, of: Publication },
    Open { want: u32, of: Publication, opening: Opening },
}

/// Why a voice track has no ring.
#[derive(Debug, thiserror::Error)]
enum Unbound {
    #[error("the call id is not one: {0}")]
    Call(#[from] uuid::Error),
    #[error("this node speaks that voice itself")]
    Local,
    #[error("a mind here goes by that voice's name")]
    Taken,
    #[error("no ring keeps spans of {span} sample frames, {channels} to a frame, at {rate} a second")]
    Shape { rate: u32, span: u16, channels: u16 },
    #[error("the voice ring's place has a name that is not UTF-8, so the bridge cannot be told it")]
    Path,
    #[error("the node's regions could not be reached: {0}")]
    Node(#[from] NoNode),
    #[error(transparent)]
    File(#[from] camera_files::Unmade),
}

impl Unbound {
    fn said(&self) -> VoiceRefused {
        match self {
            Self::Local => VoiceRefused::Local,
            Self::Taken => VoiceRefused::Taken,
            Self::File(files) => match short_of(files) {
                Some(short) => VoiceRefused::Short(short),
                None => VoiceRefused::Unmade,
            },
            Self::Call(_) | Self::Shape { .. } | Self::Path | Self::Node(_) => VoiceRefused::Unmade,
        }
    }
}

impl Tracks {
    /// Make the ring a voice track wants, bind the track to it and say so.
    pub(super) fn grant_voice(&mut self, channel: u16, seen: Seen, want: VoiceWant) {
        let answer = match self.bind_voice(channel, seen, &want) {
            Ok(granted) => granted,
            Err(why) => return refuse(&self.owed, channel, Refusal { want: want.want, said: why.said(), why: &why }),
        };
        say(&self.owed, channel, &answer);
    }

    fn bind_voice(&mut self, channel: u16, seen: Seen, want: &VoiceWant) -> Result<VoiceAnswer, Unbound> {
        let call = uuid::Uuid::parse_str(&seen.call_id)?;
        // her own voice is made on this node (`OwnVoice`): what the call sends back of it is not a second voice
        if uuid::Uuid::parse_str(&seen.speaker_id).is_ok_and(|mind| crate::media::channels::node().speakers.speaks_here(mind)) {
            return Err(Unbound::Local);
        }
        // a voice is asked for by name: one from a call never stands under the name of a mind who speaks here
        if crate::media::channels::node().speakers.named(&seen.speaker_name) {
            return Err(Unbound::Taken);
        }
        let shape = || Unbound::Shape { rate: want.rate, span: want.span, channels: want.channels };
        let rate = NonZeroU32::new(want.rate).ok_or_else(shape)?;
        let span = NonZeroU16::new(want.span).ok_or_else(shape)?;
        let channels = NonZeroU16::new(want.channels).ok_or_else(shape)?;
        let a_second = want.rate / u32::from(want.span);
        let per_second = u8::try_from(a_second).map_err(|_| shape())?;
        let slots = crate::live::audio::own_voice::kept(a_second).ok_or_else(shape)?;
        let place = joined(&mut self.place, self.join).map_err(camera_files::Unmade::File)?;
        let generation = camera_files::next_generation();
        let wanted = Wanted { source: SourceId(u32::from(channel)), generation, geometry: VoiceGeometry { rate, channels, span, slots } };
        let VoiceRingFile { reader, ring, names } = voice_ring_file::make(place, (self.regions)()?.as_ref(), wanted)?;
        let path = ring.path.to_str().map(str::to_owned).ok_or(Unbound::Path)?;
        let of = Publication { activity: call, channel: seen.speaker_name.as_str().into() };
        // the track's last ring, if any, closes here
        self.bound.insert(
            channel,
            PublishedTrack {
                call,
                track_sid: seen.track_sid.into(),
                binding: InMediaBinding {
                    kind: MediaKind::VoiceSpan,
                    call_id: seen.call_id.into(),
                    speaker_id: seen.speaker_id.into(),
                    speaker_name: seen.speaker_name.into(),
                    frames: 0,
                },
                block: None,
                pictures: super::picture::Pictures::default(),
                names: Some(names),
                voice: Some(Voice::Made { want: want.want, reader, per_second, of }),
            },
        );
        let at = crate::media::clock::node_time(Instant::now()).0;
        Ok(VoiceAnswer::Granted { want: want.want, generation: generation.0, ring: path, slots: slots.get(), at })
    }

    /// The bridge has the ring of its `want` mapped: listeners are offered the voice, its clock laid on this node's.
    pub(super) fn voice_filled(&mut self, channel: u16, want: u32, clock: BridgeClock) {
        let Some(track) = self.bound.get_mut(&channel) else { return };
        let made = match track.voice.take() {
            Some(Voice::Made { want: made, reader, per_second, of }) if made == want => (reader, per_second, of),
            other => return track.voice = other, // of an earlier want, or already open: nothing changes
        };
        let (reader, per_second, of) = made;
        let opening = reader.opening();
        let clock = ClockMap { captured: CaptureTime(clock.captured), arrived: ArrivalTime(clock.arrived), uncertain: clock.uncertain };
        continuum_base::probe!(
            class = "live.voice.ring_opened",
            call = %of.activity,
            channel = u64::from(channel),
            voice = of.channel.as_ref(),
            per_second = u64::from(per_second),
            uncertain_us = clock.uncertain,
            "a voice from a call has its ring: listeners may open it"
        );
        track.names = None; // the bridge has it mapped: its name has done its work
        // cold: once per opened voice
        match voices().open_free(of.clone(), OpenedRing { reader, per_second, opened_by: opening, clock }) {
            Ok(()) => track.voice = Some(Voice::Open { want, of, opening }),
            // another voice is heard under this name and stays: the ring made for this one goes with its reader
            Err(_unopened) => refuse(&self.owed, channel, Refusal { want, said: VoiceRefused::Taken, why: &"another voice has that name's ring open" }),
        }
    }
}

/// A voice that is not heard here: which want, what the bridge is told, and why in full.
pub(super) struct Refusal<'a> {
    pub(super) want: u32,
    pub(super) said: VoiceRefused,
    pub(super) why: &'a dyn std::fmt::Display,
}

/// Tell the bridge the voice on `channel` is not heard here, so it asks later or stops filling a ring nobody reads.
pub(super) fn refuse(owed: &Connection, channel: u16, Refusal { want, said, why }: Refusal<'_>) {
    continuum_base::probe!(
        class = "live.voice.ring_refused",
        channel = u64::from(channel),
        want = u64::from(want),
        said = ?said,
        why = %why,
        "a voice from a call has no ring here: its bridge is told"
    );
    say(owed, channel, &VoiceAnswer::Refused { want, why: said });
}

fn say(owed: &Connection, channel: u16, answer: &VoiceAnswer) {
    // A want that cannot be answered would be waited on for good, so the connection ends, which answers all of it.
    let Ok(payload) = serde_json::to_vec(answer) else { return owed.end() }; // wire protocol: control on the bridge socket is JSON
    owed.queue.owe(MediaFrame::new(MediaKind::VoiceAnswer, channel, None, payload, "voice-answer"));
}
