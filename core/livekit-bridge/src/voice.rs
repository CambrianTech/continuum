//! One agent's voice: what the core sends her to say, played in order, and said back as it is heard (card 0878ec5d).
//!
//! Playing is the only clock speech has. The source takes a frame at once while less than [`AHEAD_MS`] of audio waits in
//! it and otherwise completes the frame as the audio before it is played, so with a short buffer the frames complete at
//! the pace the room hears them. What follows from an utterance (the next one, her mouth) waits for what is said here,
//! never for a duration computed from its samples.
//!
//! The wait is this voice's own: the socket's reader hands her audio over and reads on. Before this it waited in the
//! reader, on a 30 s buffer, and past that no video, camera release or command of any agent was read.

use std::borrow::Cow;

use continuum_bridge_protocol::{Playout, SAMPLES_PER_10MS, SAMPLE_RATE};
use livekit::webrtc::audio_frame::AudioFrame;
use livekit::webrtc::audio_source::native::NativeAudioSource;
use tokio::sync::mpsc;

/// The audio that waits in the source ahead of the room, in ms: how early [`Playout::Began`] and [`Playout::Quiet`] are
/// said. Ten of the source's own 10 ms frames, so one late wake of this task is not heard as a gap; to be set from the
/// gaps measured on a live call (the card's gate).
pub(crate) const AHEAD_MS: u32 = 100;

/// Where a voice's audio goes: completes a frame once the room has room for it.
pub(crate) trait Speaker: Send + 'static {
    /// Why it refused a frame.
    type Refused: std::fmt::Display + Send;
    fn play(&self, frame: &[i16]) -> impl std::future::Future<Output = Result<(), Self::Refused>> + Send;
}

impl Speaker for NativeAudioSource {
    type Refused = livekit::webrtc::RtcError;

    async fn play(&self, frame: &[i16]) -> Result<(), Self::Refused> {
        let frame = AudioFrame { data: Cow::Borrowed(frame), sample_rate: SAMPLE_RATE, num_channels: 1, samples_per_channel: frame.len() as u32 }; // usize to u32: at most 160 samples
        self.capture_frame(&frame).await
    }
}

/// The end the bridge hands an agent's audio to. Dropped with the agent, it ends her voice.
pub(crate) struct Voice(mpsc::UnboundedSender<Vec<i16>>);

/// Her voice has ended: the agent left its room.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Silent;

impl Voice {
    /// Queue `samples` behind what she is saying. Never waits.
    pub(crate) fn say(&self, samples: Vec<i16>) -> Result<(), Silent> {
        self.0.send(samples).map_err(|_| Silent)
    }
}

/// A voice on `speaker`, and the work of playing it, which says each utterance as it begins and the silence after the
/// last. The caller runs it for as long as the agent is in its room.
pub(crate) fn voice(speaker: impl Speaker, heard: impl Fn(Playout) + Send + 'static) -> (Voice, impl std::future::Future<Output = ()> + Send) {
    let (say, mut said) = mpsc::unbounded_channel::<Vec<i16>>();
    let playing = async move {
        let mut utterance = 0u64;
        while let Some(samples) = said.recv().await {
            heard(Playout::Began { utterance });
            let mut failed = None;
            for frame in samples.chunks(SAMPLES_PER_10MS as usize) {
                if let Err(why) = speaker.play(frame).await {
                    failed = Some(why);
                    break;
                }
            }
            if let Some(why) = failed {
                heard(Playout::Failed { utterance, why: why.to_string() }); // the rest of it is not heard; what follows it is tried
            }
            if said.is_empty() {
                heard(Playout::Quiet { after: utterance });
            }
            utterance += 1;
        }
    };
    (Voice(say), playing)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Mutex};
    use tokio::sync::Semaphore;

    /// A room that hears a frame each time the test lets it, and refuses frames that begin with `refuses`.
    struct Room {
        lets: Arc<Semaphore>,
        heard: Arc<Mutex<Vec<i16>>>,
        refuses: i16,
    }

    impl Speaker for Room {
        type Refused = &'static str;

        async fn play(&self, frame: &[i16]) -> Result<(), &'static str> {
            self.lets.acquire().await.expect("test: the room is open").forget();
            if frame[0] == self.refuses {
                return Err("refused");
            }
            self.heard.lock().expect("test: lock").push(frame[0]);
            Ok(())
        }
    }

    fn utterance(of: i16, frames: usize) -> Vec<i16> {
        vec![of; SAMPLES_PER_10MS as usize * frames]
    }

    type Said = Arc<Mutex<Vec<Playout>>>;

    fn room(refuses: i16) -> (Voice, tokio::task::JoinHandle<()>, Arc<Semaphore>, Arc<Mutex<Vec<i16>>>, Said) {
        let (lets, heard, said) = (Arc::new(Semaphore::new(0)), Arc::new(Mutex::new(Vec::new())), Said::default());
        let says = Arc::clone(&said);
        let (voice, playing) = voice(Room { lets: Arc::clone(&lets), heard: Arc::clone(&heard), refuses }, move |playout| says.lock().expect("test: lock").push(playout));
        (voice, tokio::spawn(playing), lets, heard, said)
    }

    // what this catches: the reader waiting on speech (a room that hears nothing still takes every utterance at once), an
    // utterance said to begin before the one before it was played, silence said between two queued ones, or an order lost.
    #[tokio::test]
    async fn utterances_play_in_order_and_each_is_said_as_it_begins() {
        let (voice, playing, lets, heard, said) = room(-1);
        voice.say(utterance(1, 2)).expect("test: she is in the room");
        voice.say(utterance(2, 1)).expect("test: she is in the room");
        tokio::task::yield_now().await;
        assert_eq!(*said.lock().expect("test: lock"), [Playout::Began { utterance: 0 }], "the second waits for the first to be heard");
        lets.add_permits(3);
        drop(voice);
        playing.await.expect("test: her voice ends with her");
        assert_eq!(*heard.lock().expect("test: lock"), [1, 1, 2]);
        assert_eq!(*said.lock().expect("test: lock"), [Playout::Began { utterance: 0 }, Playout::Began { utterance: 1 }, Playout::Quiet { after: 1 }]);
    }

    // what this catches: one refused frame ending her voice for the rest of the call, or passing unsaid.
    #[tokio::test]
    async fn an_utterance_the_room_refuses_is_said_and_the_next_is_heard() {
        let (voice, playing, lets, heard, said) = room(7);
        lets.add_permits(8);
        voice.say(utterance(7, 3)).expect("test: she is in the room");
        voice.say(utterance(2, 1)).expect("test: she is in the room");
        drop(voice);
        playing.await.expect("test: her voice ends with her");
        assert_eq!(*heard.lock().expect("test: lock"), [2]);
        assert_eq!(
            *said.lock().expect("test: lock"),
            [Playout::Began { utterance: 0 }, Playout::Failed { utterance: 0, why: "refused".into() }, Playout::Began { utterance: 1 }, Playout::Quiet { after: 1 }]
        );
    }
}
