//! One producer per subscribed voice that comes from a call: a resident on another node. It asks the core for its ring,
//! fills it where every listener reads it, and makes none itself. The want, a note per span and the close go on the pipe:
//! never a sample.
use std::collections::HashMap;
use std::io;
use std::num::{NonZeroU16, NonZeroU32};
use std::ops::ControlFlow;
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use continuum_bridge_protocol::{BridgeClock, BridgeEvent, MediaKind, VoiceAnswer, VoiceRefused, VoiceWant, SAMPLE_RATE};
use continuum_frame::{CaptureTime, Generation, SourceId, VoiceGeometry};
use continuum_frame_block::header;
use continuum_frame_block::voice::{Unsaid, VoiceRing, VoiceWriter};
use futures_util::StreamExt;
use livekit::prelude::RemoteAudioTrack;
use livekit::webrtc::audio_stream::native::NativeAudioStream;
use parking_lot::Mutex;
use tokio::sync::mpsc;
use tracing::{info, warn};

use crate::camera::Track;
use crate::publication::Outbound;

/// The running voices, by channel: where the core's answer to one of them goes.
#[derive(Clone, Default)]
pub(crate) struct Voices {
    workers: Arc<Mutex<HashMap<u16, mpsc::UnboundedSender<VoiceAnswer>>>>,
}

impl Voices {
    pub fn answered(&self, channel: u16, payload: &[u8]) {
        match serde_json::from_slice(payload) { // wire protocol: control on the bridge socket is JSON, once per want
            Ok(answer) => {
                if let Some(tx) = self.workers.lock().get(&channel) {
                    drop(tx.send(answer)); // refused only once its voice ended: nobody waits on the answer
                }
            }
            Err(e) => warn!(channel, "invalid answer to a voice's want: {e}"),
        }
    }
}

/// `at` on this process's media clock, in microseconds: what every span of a voice here is stamped on.
fn clock(at: Instant) -> u64 {
    static START: OnceLock<Instant> = OnceLock::new();
    at.saturating_duration_since(*START.get_or_init(Instant::now)).as_micros() as u64 // 2^64 us is 584,000 years of uptime
}

/// How far each delivered frame arrived from its place by sample count, counted from the track's first frame. Over a
/// long call the two clocks' drift is in it too: it is read over the first minutes.
struct Spread {
    began: Option<Instant>,
    heard: u64,
    frames: u64,
    worst: u64,
    /// How many times its place by count was moved to where its frames arrive ([`Anchor`]).
    moved: u32,
    /// Frames by how far off they were: slot `k` holds those under `2^k` microseconds.
    off: [u64; u64::BITS as usize + 1],
}

impl Default for Spread {
    fn default() -> Self {
        Self { began: None, heard: 0, frames: 0, worst: 0, moved: 0, off: [0; u64::BITS as usize + 1] }
    }
}

impl Spread {
    fn frame(&mut self, now: Instant, samples: usize) {
        let began = *self.began.get_or_insert(now);
        let due = began + Duration::from_micros(self.heard * 1_000_000 / u64::from(SAMPLE_RATE));
        let off = match now.checked_duration_since(due) {
            Some(late) => late,
            None => due.saturating_duration_since(now),
        };
        let off = off.as_micros() as u64; // a frame is never 584,000 years from its place
        self.off[(u64::BITS - off.leading_zeros()) as usize] += 1;
        (self.worst, self.frames, self.heard) = (self.worst.max(off), self.frames + 1, self.heard + samples as u64);
    }

    /// The bound, in microseconds, that `permille` of every thousand frames were under. `None` when it is past what a u64 holds.
    fn under(&self, permille: u64) -> Option<u64> {
        let mut seen = 0;
        for (slot, frames) in self.off.iter().enumerate() {
            seen += frames;
            if seen * 1000 >= self.frames * permille {
                return 1u64.checked_shl(slot as u32); // slot 64 or less: a frame's place in `off`
            }
        }
        Some(self.worst)
    }
}

/// Where a voice's sample count lies on this clock. The count places every span. Two clocks drift, a dropped frame shifts
/// everything after it and a paused track resumes late, so when frames have arrived more than a span from their place,
/// all on one side, for a second of sound, the place is moved by the least of those distances, and the move is counted.
/// A second is the stretch a refused voice waits before it asks again; the measured spread is to set it.
struct Anchor {
    at: u64,
    run: Option<Run>,
}

/// Frames in a row that arrived more than a span from their place, on one side of it.
struct Run {
    late: bool,
    least: u64,
    heard: u32,
}

impl Anchor {
    /// When sample frame `next`, the first of `frames` that arrived at `now`, was captured; and whether the place moved.
    fn place(&mut self, next: u64, (frames, span): (NonZeroU16, NonZeroU16), now: u64) -> (u64, bool) {
        let along = |frames: u64| frames * 1_000_000 / u64::from(SAMPLE_RATE);
        let place = self.at + along(next);
        let (late, off) = if now >= place { (true, now - place) } else { (false, place - now) };
        if off <= along(span.get().into()) {
            self.run = None;
            return (place, false);
        }
        let run = match self.run.take() {
            Some(run) if run.late == late => Run { late, least: run.least.min(off), heard: run.heard.saturating_add(frames.get().into()) },
            Some(_) | None => Run { late, least: off, heard: frames.get().into() },
        };
        if run.heard < SAMPLE_RATE {
            self.run = Some(run);
            return (place, false);
        }
        self.at = if late { self.at + run.least } else { self.at.saturating_sub(run.least) };
        (self.at + along(next), true)
    }
}

enum State {
    /// Nothing is asked. `heard` sample frames have gone by since the last refusal: a second of them asks again.
    Unasked { heard: u32 },
    /// The core has not answered. `said_at` is this clock's reading when the want went.
    Asked { want: u32, geometry: (NonZeroU32, NonZeroU16), said_at: u64 },
    /// The ring the core made for `want`, mapped. `anchor` begins at this clock's reading at the first sample written.
    Filling { want: u32, writer: VoiceWriter, anchor: Option<Anchor> },
}

struct Voice {
    channel: u16,
    track: Track,
    tx: crate::publication::Channel,
    routes: Voices,
    state: State,
    /// How many wants it has made: the number of the last one.
    wants: u32,
    spread: Spread,
}

impl Drop for Voice {
    fn drop(&mut self) {
        self.routes.workers.lock().remove(&self.channel);
    }
}

impl Voice {
    /// Ask the core for a ring of spans as long as the track's frames are.
    fn want(&mut self, span: NonZeroU16) -> io::Result<()> {
        let want = self.wants.wrapping_add(1);
        let rate = NonZeroU32::new(SAMPLE_RATE).ok_or_else(|| io::Error::other("a voice has a sample rate"))?;
        let said_at = clock(Instant::now());
        self.tx.send(Outbound::control(BridgeEvent::VoiceWanted {
            channel: self.channel,
            call_id: self.track.call_id.clone(),
            speaker_id: self.track.speaker_id.clone(),
            speaker_name: self.track.speaker_name.clone(),
            track_sid: self.track.track_sid.clone(),
            voice: VoiceWant { want, rate: rate.get(), channels: 1, span: span.get() },
        })?)?;
        (self.state, self.wants) = (State::Asked { want, geometry: (rate, span), said_at }, want);
        Ok(())
    }

    /// The core's answer. `Break` when this voice is not one to forward: the node speaks it itself. A name another
    /// voice has is asked for again: a mind who republishes her track is refused by her own old ring until it closes.
    fn answered(&mut self, answer: VoiceAnswer) -> ControlFlow<()> {
        // the core may refuse a ring it granted: a mind there opened her own voice under this one's name
        if let (VoiceAnswer::Refused { want, why }, State::Filling { want: filling, .. }) = (&answer, &self.state) {
            if want == filling {
                warn!(channel = self.channel, want, ?why, "voice ring taken back");
                self.state = State::Unasked { heard: 0 };
                return ControlFlow::Continue(());
            }
        }
        let State::Asked { want: asked, geometry: (rate, span), said_at } = self.state else { return ControlFlow::Continue(()) };
        match answer {
            VoiceAnswer::Granted { want, generation, ring, slots, at } if want == asked => {
                let filled = NonZeroU16::new(slots).ok_or_else(|| io::Error::other("a ring of no slots")).and_then(|slots| {
                    let geometry = VoiceGeometry { rate, channels: NonZeroU16::MIN, span, slots };
                    let ring = VoiceRing { path: ring.into(), source: SourceId(self.channel.into()), generation: Generation(generation), geometry };
                    let writer = VoiceWriter::fill(ring).map_err(io::Error::other)?;
                    // the core read its clock between the want and now: this clock's reading then is within half the round trip of the middle
                    let heard_at = clock(Instant::now());
                    let clock = BridgeClock { captured: said_at + (heard_at - said_at) / 2, arrived: at, uncertain: (heard_at - said_at).div_ceil(2) };
                    self.tx.send(Outbound::control(BridgeEvent::VoiceFilled { channel: self.channel, want, clock })?)?;
                    Ok(writer)
                });
                self.state = match filled {
                    Ok(writer) => State::Filling { want, writer, anchor: None },
                    Err(e) => {
                        warn!(channel = self.channel, want, "voice ring not filled: {e}");
                        State::Unasked { heard: 0 }
                    }
                };
            }
            VoiceAnswer::Refused { want, why } if want == asked => {
                self.state = State::Unasked { heard: 0 };
                if why == VoiceRefused::Local {
                    return ControlFlow::Break(());
                }
                warn!(channel = self.channel, want, ?why, "voice ring refused");
            }
            // an answer to an earlier want is of a ring this voice no longer asks for
            VoiceAnswer::Granted { .. } | VoiceAnswer::Refused { .. } => {}
        }
        ControlFlow::Continue(())
    }

    /// One delivered frame: written into the ring once, where it is read, and a note of each span sent.
    fn heard(&mut self, samples: &[i16], now: Instant) -> io::Result<()> {
        self.spread.frame(now, samples.len());
        let frames = u16::try_from(samples.len()).ok().and_then(NonZeroU16::new).ok_or_else(|| io::Error::other("an empty or oversized voice frame"))?;
        match &mut self.state {
            State::Unasked { heard } => {
                *heard = heard.saturating_add(frames.get().into());
                // its first frame asks; after a refusal, a second's worth of later ones does
                if self.wants == 0 || *heard >= SAMPLE_RATE {
                    self.want(frames)?;
                }
            }
            State::Asked { .. } => {} // nothing takes it yet: the ring's count starts at the first sample written
            State::Filling { writer, anchor, .. } => {
                let now = clock(now);
                let anchor = anchor.get_or_insert_with(|| Anchor { at: now, run: None });
                let span = writer.ring().geometry.span;
                for chunk in samples.chunks(span.get().into()) {
                    let Some(frames) = u16::try_from(chunk.len()).ok().and_then(NonZeroU16::new) else { continue };
                    let (captured_at, moved) = anchor.place(writer.next(), (frames, span), now);
                    self.spread.moved += u32::from(moved);
                    let captured_at = CaptureTime(captured_at);
                    match writer.open(frames, captured_at) {
                        Ok(mut open) => {
                            open.samples().copy_from_slice(chunk);
                            let mut payload = Vec::new();
                            header::encode_voice_note_into(&mut payload, open.commit());
                            self.tx.send(Outbound::Payload(MediaKind::VoiceSpan, self.channel, payload))?;
                        }
                        Err(Unsaid::Held(_)) => {} // the count has passed it: every listener knows from the next span
                        Err(longer @ Unsaid::Longer { .. }) => return Err(io::Error::other(longer)),
                    }
                }
            }
        }
        Ok(())
    }
}

/// Forward one subscribed voice until its track ends, its forwarder is stopped, or the core says it speaks that voice
/// itself. `tx` is the channel its spans are noted and closed on.
pub(crate) async fn forward(routes: Voices, tx: crate::publication::Channel, audio: RemoteAudioTrack, track: Track) {
    let channel = tx.id();
    let (answer, mut answers) = mpsc::unbounded_channel();
    match routes.workers.lock().entry(channel) {
        std::collections::hash_map::Entry::Vacant(v) => {
            v.insert(answer);
        }
        std::collections::hash_map::Entry::Occupied(_) => {
            warn!(channel, "voice channel already bound");
            return;
        }
    }
    let mut voice = Voice { channel, track, tx, routes, state: State::Unasked { heard: 0 }, wants: 0, spread: Spread::default() };
    // asked at the ring's rate, one channel: the track's decoder resamples once, and nothing here does again
    let mut stream = NativeAudioStream::new(audio.rtc_track(), SAMPLE_RATE as i32, 1);
    loop {
        tokio::select! {
            Some(answer) = answers.recv() => {
                if voice.answered(answer).is_break() {
                    break;
                }
            }
            frame = stream.next() => {
                let Some(frame) = frame else { break };
                if let Err(e) = voice.heard(frame.data.as_ref(), Instant::now()) {
                    warn!(channel, "voice span: {e}");
                    if e.kind() == io::ErrorKind::BrokenPipe {
                        break;
                    }
                }
            }
        }
    }
    let spread = &voice.spread;
    info!(
        channel,
        frames = spread.frames,
        half_under_us = ?spread.under(500),
        most_under_us = ?spread.under(990),
        worst_us = spread.worst,
        moved = spread.moved,
        "a voice's frames arrived this far from their place by sample count"
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    // what this catches: a voice refused because another has her name ended for good (Cormac on #6710): a mind who
    // republishes her track is refused by her own old ring, and stayed silent here until she published again.
    #[test]
    fn a_voice_refused_for_her_name_asks_again_and_one_this_node_speaks_ends() -> io::Result<()> {
        let (tx, mut sent) = mpsc::unbounded_channel();
        let track = Track { call_id: "call".into(), speaker_id: "her".into(), speaker_name: "Asha".into(), track_sid: "TR".into(), offered: (0, 0) };
        let mut voice = Voice { channel: 8, track, tx: crate::publication::Channel::new(8, tx), routes: Voices::default(), state: State::Unasked { heard: 0 }, wants: 0, spread: Spread::default() };
        let (frame, now) = ([0i16; 160], Instant::now());
        let mut asked = |voice: &mut Voice, frames: usize| -> io::Result<usize> {
            for _ in 0..frames {
                voice.heard(&frame, now)?;
            }
            Ok(std::iter::from_fn(|| sent.try_recv().ok()).count())
        };
        assert_eq!(asked(&mut voice, 1)?, 1, "her first frame asks");
        assert!(voice.answered(VoiceAnswer::Refused { want: 1, why: VoiceRefused::Taken }).is_continue());
        assert_eq!(asked(&mut voice, 99)?, 0, "not before a second of her sound");
        assert_eq!((asked(&mut voice, 1)?, voice.wants), (1, 2), "then she asks again");
        assert!(voice.answered(VoiceAnswer::Refused { want: 2, why: VoiceRefused::Local }).is_break());
        Ok(())
    }

    // what this catches: a place by count kept for ever, so that drift, a dropped frame or a pause leaves every later span
    // stamped in the past and the mixer gives the voice to nobody (Cormac on #6710); and one moved by a single late frame.
    #[test]
    fn a_place_moves_after_a_second_of_frames_off_one_way_and_never_for_a_late_one() {
        let Some(frame) = NonZeroU16::new(160) else { panic!("test: a frame") };
        let mut anchor = Anchor { at: 1_000_000, run: None };
        let arrives = |anchor: &mut Anchor, n: u64, shift: u64| anchor.place(n * 160, (frame, frame), 1_000_000 + n * 10_000 + shift);
        for n in 0..50 {
            assert_eq!(arrives(&mut anchor, n, if n == 20 { 45_000 } else { 0 }), (1_000_000 + n * 10_000, false));
        }
        // the track paused for 300 ms: its frames keep their count and now arrive that much after their place
        let moved: Vec<bool> = (50..160).map(|n| arrives(&mut anchor, n, 300_000).1).collect(); // cold: a test's frames
        assert_eq!((moved.iter().filter(|moved| **moved).count(), moved.iter().position(|moved| *moved)), (1, Some(99)));
        assert_eq!(arrives(&mut anchor, 160, 300_000), (1_300_000 + 160 * 10_000, false));
    }

    // what this catches: a spread that reports the first frame's own arrival as lateness, or a bound that is not one.
    #[test]
    fn frames_on_their_place_are_under_a_microsecond_and_a_late_one_is_the_worst() {
        let began = Instant::now();
        let mut spread = Spread::default();
        for frame in 0..99u64 {
            spread.frame(began + Duration::from_millis(frame * 10), 160);
        }
        spread.frame(began + Duration::from_millis(99 * 10 + 7), 160);
        assert_eq!((spread.under(500), spread.worst), (Some(1), 7_000));
        assert!(spread.under(1000) >= Some(7_000));
    }
}
