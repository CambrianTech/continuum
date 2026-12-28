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

use continuum_bridge_protocol::{Playout, Utterance, SAMPLES_PER_10MS, SAMPLE_RATE};
use livekit::webrtc::audio_frame::AudioFrame;
use livekit::webrtc::audio_source::native::NativeAudioSource;
use tokio::sync::{mpsc, oneshot};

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

/// One utterance for her to say.
pub(crate) struct Say {
    pub(crate) utterance: Utterance,
    pub(crate) samples: Vec<i16>,
}

/// The end the bridge hands an agent's audio to. Dropped with the agent, it ends her voice there and then: what she had
/// not said yet is not heard, and is said so.
pub(crate) struct Voice {
    say: mpsc::UnboundedSender<Say>,
    /// Closed when she leaves.
    _here: oneshot::Sender<std::convert::Infallible>,
}

/// Why an utterance is not heard when it is not the room that refused it.
const LEFT: &str = "she left the call";

impl Voice {
    /// Queue `say` behind what she is saying. Never waits. Handed back when her voice has ended.
    pub(crate) fn say(&self, say: Say) -> Result<(), Say> {
        self.say.send(say).map_err(|unsaid| unsaid.0)
    }
}

/// A voice on `speaker`, and the work of playing it, which answers every utterance it is handed.
pub(crate) fn voice(speaker: impl Speaker, heard: impl Fn(Playout) + Send + 'static) -> (Voice, impl std::future::Future<Output = ()> + Send) {
    let (say, mut said) = mpsc::unbounded_channel::<Say>();
    let (here, mut left) = oneshot::channel();
    let playing = async move {
        let mut last = None;
        let mut gone = false;
        while !gone {
            let Some(Say { utterance, samples }) = (tokio::select! {
                biased;
                _ = &mut left => None,
                next = said.recv() => next,
            }) else {
                break;
            };
            last = Some(utterance);
            let mut unheard = samples.is_empty().then(|| "it holds no audio".to_owned());
            for (at, frame) in samples.chunks(SAMPLES_PER_10MS as usize).enumerate() {
                let played = tokio::select! {
                    biased;
                    _ = &mut left => { gone = true; Err(LEFT.to_owned()) }
                    played = speaker.play(frame) => played.map_err(|why| why.to_string()),
                };
                match played {
                    Ok(()) if at == 0 => heard(Playout::Began { utterance }),
                    Ok(()) => {}
                    Err(why) => {
                        unheard = Some(why);
                        break;
                    }
                }
            }
            if let Some(why) = unheard {
                heard(Playout::Failed { utterance, why }); // what follows it is tried
            }
            if said.is_empty() && !gone {
                heard(Playout::Quiet { after: utterance });
            }
        }
        said.close(); // from here a `say` is handed back to its caller
        while let Ok(Say { utterance, .. }) = said.try_recv() {
            last = Some(utterance);
            heard(Playout::Failed { utterance, why: LEFT.to_owned() });
        }
        if let Some(after) = last {
            heard(Playout::Quiet { after });
        }
    };
    (Voice { say, _here: here }, playing)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Mutex};
    use tokio::sync::Semaphore;

    /// A room that hears a frame each time the test lets it, and refuses frames that begin with `refuses`.
    struct Room {
        lets: Arc<Semaphore>,
        refuses: i16,
    }

    impl Speaker for Room {
        type Refused = &'static str;

        async fn play(&self, frame: &[i16]) -> Result<(), &'static str> {
            self.lets.acquire().await.expect("test: the room is open").forget();
            if frame[0] == self.refuses {
                return Err("refused");
            }
            Ok(())
        }
    }

    fn say(id: u64, of: i16, frames: usize) -> Say {
        Say { utterance: Utterance(id), samples: vec![of; SAMPLES_PER_10MS as usize * frames] }
    }

    /// Her voice at work in a room, and what is said of it.
    struct Hers {
        voice: Voice,
        playing: tokio::task::JoinHandle<()>,
        lets: Arc<Semaphore>,
        said: Arc<Mutex<Vec<String>>>,
    }

    impl Hers {
        fn refusing(refuses: i16) -> Self {
            let (lets, said) = (Arc::new(Semaphore::new(0)), Arc::<Mutex<Vec<String>>>::default());
            let says = Arc::clone(&said);
            let (voice, playing) = voice(Room { lets: Arc::clone(&lets), refuses }, move |playout| {
                says.lock().expect("test: lock").push(match playout {
                    Playout::Began { utterance } => format!("{} began", utterance.0),
                    Playout::Quiet { after } => format!("quiet after {}", after.0),
                    Playout::Failed { utterance, why } => format!("{} failed: {why}", utterance.0),
                });
            });
            Self { voice, playing: tokio::spawn(playing), lets, said }
        }

        fn say(&self, say: Say) {
            assert!(self.voice.say(say).is_ok(), "test: she is in the room");
        }

        async fn said(&self) -> Vec<String> {
            for _ in 0..32 {
                tokio::task::yield_now().await; // the room and her voice run on this thread
            }
            self.said.lock().expect("test: lock").clone()
        }

        async fn leaves(self) -> Vec<String> {
            drop(self.voice);
            self.playing.await.expect("test: her voice ends with her");
            let said = self.said.lock().expect("test: lock").clone();
            said
        }
    }

    // what this catches: the reader waiting on speech (a room that hears nothing still takes every utterance at once), an
    // utterance said to begin before the room took any of it or while the one before it plays, or quiet between two queued.
    #[tokio::test]
    async fn utterances_play_in_order_and_each_is_said_as_the_room_takes_it() {
        let hers = Hers::refusing(-1);
        hers.say(say(40, 1, 2));
        hers.say(say(41, 2, 1));
        assert!(hers.said().await.is_empty(), "the room has taken nothing");
        hers.lets.add_permits(1);
        assert_eq!(hers.said().await, ["40 began"]);
        hers.lets.add_permits(2);
        assert_eq!(hers.said().await, ["40 began", "41 began", "quiet after 41"]);
    }

    // what this catches: one refused frame ending her voice for the rest of the call, or an utterance never answered.
    #[tokio::test]
    async fn an_utterance_the_room_refuses_is_answered_and_the_next_is_heard() {
        let hers = Hers::refusing(7);
        hers.lets.add_permits(8);
        hers.say(say(1, 7, 3));
        hers.say(say(2, 0, 0));
        hers.say(say(3, 2, 1));
        assert_eq!(hers.said().await, ["1 failed: refused", "2 failed: it holds no audio", "3 began", "quiet after 3"]);
    }

    // what this catches (Codex on #6600 e1d05596ee): an agent that left still talking from a task of its own, or what it had
    // queued never answered, so whoever sent it waits for the rest of the call.
    #[tokio::test]
    async fn she_stops_where_she_leaves_and_everything_unsaid_is_answered() {
        let hers = Hers::refusing(-1);
        hers.say(say(1, 1, 9));
        hers.say(say(2, 1, 1));
        hers.lets.add_permits(1);
        assert_eq!(hers.said().await, ["1 began"]);
        assert_eq!(hers.leaves().await, ["1 began", "1 failed: she left the call", "2 failed: she left the call", "quiet after 2"]);
    }
}
