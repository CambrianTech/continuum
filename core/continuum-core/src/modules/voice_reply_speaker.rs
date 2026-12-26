//! Reply speaker — a hosted persona's room line becomes her VOICE while the
//! room has a live call.
//!
//! Before this, a call had twelve animated heads and hold music: citizens
//! answered the human in TEXT (the room line, the token rail lit the tile)
//! and nothing ever reached `voice/speak-in-call`, so nobody was audible
//! (Joel, 2026-09-05: "they say they're talking … no output"). The room is
//! the call (`call_id == room_id`, #193), so the seam is the bus: every
//! `chat:posted` in a room with an active voice session, from a persona this
//! node hosts, is spoken through ONE path — [`VoiceState::speak_in_room`].
//!
//! She speaks sentence by sentence (`utterances`, card 0878ec5d): the next is voiced as the one before it begins to be
//! heard, so the listener waits for one sentence and not for the whole reply. What is heard is what the bridge says it
//! played, never a duration. In one room minds are heard one after another, each when the call has gone quiet; two calls
//! do not wait on each other.

use continuum_base::time::EpochMs;
use std::sync::Arc;

use continuum_flow::dataflow::Event;
use continuum_flow::Qos;
use continuum_sage::component::{node, start, Component, Ctx, Running, Wiring};
use std::collections::{HashMap, VecDeque};
use std::num::NonZeroUsize;
use std::time::{Duration, Instant};
use tokio::sync::broadcast::{error::RecvError, Receiver};
use uuid::Uuid;

use crate::ipc::positron_source::parse_chat_posted;
use crate::modules::live::VoiceState;
use crate::live::audio::utterances::Utterances;
use crate::live::transport::bridge_client::{Playout, Speaking, Utterance, VoiceHeard, PLAYOUT};
use crate::modules::live::Said;
use crate::runtime::message_bus::{BusEvent, MessageBus};

/// A reply older than this when it is due is not begun: it stays on screen as text. Replies are heard one after another, so
/// twelve citizens answering one question queue up, and a fluent answer minutes late is worse than silence because the
/// human cannot tell it is stale (BigMama's review of #3754). One she has begun ends when she does (Fable on #6600).
/// Dropped for a STATED reason (`live.tts.stale_dropped`), never because a buffer happened to fill.
pub(crate) const MAX_LINE_AGE_MS: u64 = 20_000;

/// Is a line posted at `posted_ms` still worth beginning at `now_ms`?
pub(crate) fn fresh_enough(posted_ms: u64, now_ms: u64) -> bool {
    now_ms.saturating_sub(posted_ms) <= MAX_LINE_AGE_MS
}

/// The bridge's moments kept while the speaker is busy: a call says two a sentence.
const HEARD_WINDOW: NonZeroUsize = NonZeroUsize::MIN.saturating_add(255);

/// The speaker at work: dropped, it stops.
pub(crate) type SpeakerAtWork = Running<ReplySpeaker>;

/// Speak the room lines of `bus` into the calls of `state`, for as long as what is returned is held.
pub(crate) async fn speaking(bus: Arc<MessageBus>, state: Arc<VoiceState>) -> SpeakerAtWork {
    let speaker = ReplySpeaker { state, bus, rooms: HashMap::new() };
    let speaking = start(speaker, node(), continuum_flow::dataflow::OwnerId(Uuid::nil()), 0);
    speaking.teller().tell(Input::Begin).await; // told before anything it hears can stop it
    speaking
}

/// One mind's reply in a call.
struct Reply {
    by: Speaking,
    name: String,
    /// When its newest line was posted, in epoch ms.
    posted: u64,
    says: Utterances,
    call: Hears,
    /// Its newest sentence as sent, and as heard: said together once both are known, in either order.
    sent: Option<Sent>,
    began: Option<Heard>,
}

/// What the call hears of a reply.
#[derive(Debug, Clone, Copy)]
enum Hears {
    /// None of it yet.
    Nothing,
    /// A sentence of it, now.
    Her,
    /// It fell quiet after a sentence of it, then: the gap to the next is measured from there.
    QuietSince(Instant),
}

/// A sentence as the call heard it begin.
struct Heard {
    utterance: Utterance,
    since_posted: u64,
    gap: Option<u64>,
}

/// A sentence as it was voiced and sent.
struct Sent {
    utterance: Utterance,
    chars: usize,
    synthesis: Duration,
    audio_ms: u64,
}

/// Why a sentence stays text only.
#[derive(Debug, thiserror::Error)]
pub(crate) enum Unsaid {
    #[error("the voice refused it: {0}")]
    Refused(String),
    #[error("the synthesizer panicked")]
    Panicked,
    #[error("the call could not play the rest of it: {0}")]
    Unplayed(String),
}

impl Reply {
    fn unsaid(&self, why: &Unsaid) {
        continuum_base::probe!(class = "live.tts.failed", module = "live", room = self.by.call.as_str(), persona = self.name.as_str(), error = %why, "a sentence was not heard — it stays text-only");
    }

    /// `utterance` begins to be heard in the call.
    fn began(&mut self, utterance: Utterance) {
        self.says.answered(utterance);
        let gap = match std::mem::replace(&mut self.call, Hears::Her) {
            Hears::QuietSince(then) => Some(then.elapsed().as_millis() as u64),
            Hears::Nothing | Hears::Her => None,
        };
        self.began = Some(Heard { utterance, since_posted: EpochMs::now().millis().saturating_sub(self.posted), gap });
        self.spoken();
    }

    /// Its newest sentence was sent.
    fn sent(&mut self, sent: Sent) {
        self.sent = Some(sent);
        self.spoken();
    }

    /// since_posted_ms on a reply's first sentence is what the listener waited after she had finished writing; gap_ms is
    /// the silence between two sentences, absent when the next was ready in time.
    fn spoken(&mut self) {
        let (Some(sent), Some(heard)) = (&self.sent, &self.began) else { return };
        if sent.utterance != heard.utterance {
            return;
        }
        continuum_base::probe!(class = "live.tts.spoken", module = "live", room = self.by.call.as_str(), persona = self.name.as_str(), chars = sent.chars as u64, audio_ms = sent.audio_ms,
            synth_ms = sent.synthesis.as_millis() as u64, since_posted_ms = heard.since_posted, gap_ms = ?heard.gap, "a sentence of a room line is heard in the call");
        (self.sent, self.began) = (None, None);
    }

    /// Everything of it was answered, and nothing of it is being heard.
    fn is_over(&self) -> bool {
        self.says.is_done() && !matches!(self.call, Hears::Her)
    }
}

pub(crate) struct ReplySpeaker {
    state: Arc<VoiceState>,
    bus: Arc<MessageBus>,
    /// Each call's replies, in the order posted; the first is being said.
    rooms: HashMap<Uuid, VecDeque<Reply>>,
}

pub(crate) enum Input {
    /// Listen to the bus from now on.
    Begin,
    Posted(Receiver<BusEvent>, Result<BusEvent, RecvError>),
    Heard(Arc<VoiceHeard>),
    /// The sentence being voiced in a room was sent, or not.
    Voiced(Uuid, Result<Sent, Unsaid>),
}

impl From<Event<VoiceHeard>> for Input {
    fn from(heard: Event<VoiceHeard>) -> Self {
        Self::Heard(heard.value)
    }
}

impl ReplySpeaker {
    /// Wait for the next posted line on `posted`.
    fn listen(mut posted: Receiver<BusEvent>, ctx: &mut Ctx<Self>) {
        ctx.run(async move { let next = posted.recv().await; (posted, next) }, |ended| match ended {
            Ok((posted, next)) => Input::Posted(posted, next),
            Err(_) => Input::Begin, // the wait panicked and took the receiver with it: listen anew
        });
    }

    /// `event` is a line one of this node's minds posted into a live call: hers to say.
    fn admit(&mut self, event: &BusEvent) -> Option<Uuid> {
        let posted = parse_chat_posted(&event.name, &event.payload)?;
        let room = posted.room_id;
        let call = room.to_string();
        if !self.state.has_active_session(&call) {
            return None;
        }
        // Only a persona THIS node hosts speaks here — the human's line is her own voice already, a remote peer's line is
        // spoken on its host.
        let name = crate::persona::PersonaAircRuntimeRegistry::try_global()?.get(posted.sender_id)?.agent_name().to_string();
        let text = speakable_text(&posted.content)?;
        let by = Speaking { call, user: posted.sender_id.to_string() };
        let replies = self.rooms.entry(room).or_default();
        match replies.back_mut().filter(|last| last.by == by) {
            Some(hers) => {
                hers.says.post(&text);
                hers.posted = posted.timestamp;
            }
            None => {
                let mut says = Utterances::default();
                says.post(&text);
                replies.push_back(Reply { by, name, posted: posted.timestamp, says, call: Hears::Nothing, sent: None, began: None });
            }
        }
        Some(room)
    }

    /// Voice what is due in `room`.
    fn step(&mut self, room: Uuid, ctx: &mut Ctx<Self>) {
        while let Some(reply) = self.rooms.get_mut(&room).and_then(VecDeque::front_mut) {
            if !self.state.has_active_session(&reply.by.call) {
                self.rooms.remove(&room); // the call ended: what was not said stays text
                return;
            }
            let now = EpochMs::now().millis();
            if matches!(reply.call, Hears::Nothing) && reply.says.is_idle() && !fresh_enough(reply.posted, now) {
                continuum_base::probe!(class = "live.tts.stale_dropped", module = "live", room = reply.by.call.as_str(), persona = reply.name.as_str(), age_ms = now.saturating_sub(reply.posted),
                    "a reply older than MAX_LINE_AGE_MS reached the speaker — stays text-only (backlog, not silence)");
                self.next_reply(room);
                continue;
            }
            let Some(sentence) = reply.says.next() else { return };
            let (state, by, name, chars, began) = (Arc::clone(&self.state), reply.by.clone(), reply.name.clone(), sentence.chars().count(), Instant::now());
            let voicing = async move { state.speak_in_room(&by.call, &by.user, &sentence, None, None, Some(&name)).await.map_err(Unsaid::Refused) };
            ctx.run(voicing, move |ended| {
                let sent = ended.map_err(|_| Unsaid::Panicked).and_then(|voiced| voiced);
                Input::Voiced(room, sent.map(|said: Said| Sent { utterance: said.utterance, chars, synthesis: began.elapsed(), audio_ms: said.duration_ms }))
            });
            return;
        }
    }

    fn voiced(&mut self, room: Uuid, sent: Result<Sent, Unsaid>, ctx: &mut Ctx<Self>) {
        let Some(reply) = self.rooms.get_mut(&room).and_then(VecDeque::front_mut) else { return };
        reply.says.voiced(sent.as_ref().ok().map(|sent| sent.utterance));
        match sent {
            Ok(sent) => reply.sent(sent),
            Err(why) => reply.unsaid(&why),
        }
        if reply.is_over() {
            self.next_reply(room);
        }
        self.step(room, ctx);
    }

    fn next_reply(&mut self, room: Uuid) {
        if let Some(replies) = self.rooms.get_mut(&room) {
            replies.pop_front();
        }
    }

    fn heard(&mut self, heard: &VoiceHeard, ctx: &mut Ctx<Self>) {
        let (by, playout) = match heard {
            VoiceHeard::Played { by, playout } => (by, playout),
            VoiceHeard::BridgeGone => {
                self.state.livekit_manager.unheard();
                self.rooms.clear();
                return;
            }
        };
        match playout {
            Playout::Began { utterance } => self.state.livekit_manager.began(*utterance),
            Playout::Failed { utterance, .. } => self.state.livekit_manager.failed(*utterance),
            Playout::Quiet { .. } => {}
        }
        let Ok(room) = Uuid::parse_str(&by.call) else { return }; // a call that is no room has no lines to say
        let Some(reply) = self.rooms.get_mut(&room).and_then(VecDeque::front_mut).filter(|reply| reply.by == *by) else { return };
        match playout {
            Playout::Began { utterance } => reply.began(*utterance),
            Playout::Quiet { .. } => reply.call = Hears::QuietSince(Instant::now()),
            Playout::Failed { utterance, why } => {
                reply.says.answered(*utterance);
                reply.unsaid(&Unsaid::Unplayed(why.clone()));
            }
        }
        if reply.is_over() {
            self.next_reply(room);
        }
        self.step(room, ctx);
    }
}

impl Component for ReplySpeaker {
    type Input = Input;
    const NAME: &'static str = "live-reply-speaker";
    const QOS: Qos = Qos::Interactive;

    fn wire(&self, wiring: &mut Wiring<'_, Self>) {
        wiring.hear::<VoiceHeard>(PLAYOUT, HEARD_WINDOW);
    }

    async fn handle(&mut self, input: Input, ctx: &mut Ctx<Self>) {
        match input {
            Input::Begin => Self::listen(self.bus.receiver(), ctx),
            Input::Posted(posted, next) => {
                let room = match next {
                    Ok(event) => self.admit(&event),
                    Err(RecvError::Lagged(n)) => {
                        continuum_base::probe!(class = "live.tts.bus_lagged", module = "live", skipped = n, "reply speaker fell behind the bus — those lines stay text-only");
                        None
                    }
                    Err(RecvError::Closed) => return, // the bus is gone, and every line with it
                };
                Self::listen(posted, ctx);
                if let Some(room) = room {
                    self.step(room, ctx);
                }
            }
            Input::Heard(heard) => self.heard(&heard, ctx),
            Input::Voiced(room, sent) => self.voiced(room, sent, ctx),
        }
    }
}

/// What of a room line is worth SAYING: thought receipts (`💭 …`) are the glass box, not speech, and code fences are read
/// on screen, not aloud. `None` when nothing speakable remains.
pub(crate) fn speakable_text(content: &str) -> Option<String> {
    let trimmed = content.trim();
    if trimmed.is_empty() || trimmed.starts_with("💭") {
        return None;
    }
    // Drop fenced code blocks wholesale.
    let mut out = String::with_capacity(trimmed.len());
    let mut in_fence = false;
    for line in trimmed.lines() {
        if line.trim_start().starts_with("```") {
            in_fence = !in_fence;
            continue;
        }
        if !in_fence {
            out.push_str(line);
            out.push(' ');
        }
    }
    let spoken: String = out.split_whitespace().collect::<Vec<_>>().join(" ");
    (!spoken.is_empty()).then_some(spoken)
}

#[cfg(test)]
mod tests {
    use super::*;

    // what this catches: the staleness floor — a line 20 s old speaks, a line
    // 20.001 s old does not, and a clock that reads earlier than the post
    // (skew) never underflows into "infinitely fresh".
    #[test]
    fn a_stale_line_is_dropped_at_speak_time_and_skew_never_underflows() {
        assert!(fresh_enough(1_000, 1_000 + MAX_LINE_AGE_MS));
        assert!(!fresh_enough(1_000, 1_000 + MAX_LINE_AGE_MS + 1));
        assert!(fresh_enough(5_000, 4_000), "posted 'after' now (skew) is fresh, not underflowed");
    }

    // what this catches: a thought receipt or a code block said aloud, or the prose around the block lost with it.
    #[test]
    fn receipts_are_silent_and_fences_drop() {
        assert_eq!(speakable_text("💭 Let me look at the repo"), None);
        assert_eq!(speakable_text("   "), None);
        assert_eq!(speakable_text("```rust\nlet x = 1;\n```"), None, "only code: nothing to say");
        assert_eq!(speakable_text("Try this:\n```rust\nlet x = 1;\n```\nThen run it.").as_deref(), Some("Try this: Then run it."));
    }
}
