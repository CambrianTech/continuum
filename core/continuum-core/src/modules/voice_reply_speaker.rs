//! Reply speaker: a hosted mind's room line becomes her VOICE while someone is there to hear it.
//!
//! Every `chat:posted` from a persona this node hosts is said where it was posted, to whoever asked: another mind who opened
//! her voice ([`Channels::asked`]) hears it on her own channel ([`OwnVoices`]), with no call and no person needed; a person's
//! call hears it through [`VoiceState::speak_in_room`]. The words are synthesized once for both, and not at all for nobody.
//!
//! She speaks sentence by sentence (`utterances`, card 0878ec5d): the next is voiced as the one before it begins to be
//! heard, so the listener waits for one sentence and not for the whole reply. What is heard is what was played, never a
//! duration. Nobody's voice waits for another's: two minds may speak at once, and whether to is theirs.

use continuum_base::time::EpochMs;
use std::sync::Arc;

use continuum_flow::dataflow::{Event, Snapshot};
use continuum_flow::Qos;
use continuum_sage::component::{node, start, Component, Ctx, Running, Wiring};
use std::collections::{HashMap, VecDeque};
use std::num::NonZeroUsize;
use std::time::{Duration, Instant};
use tokio::sync::broadcast::{error::RecvError, Receiver};
use uuid::Uuid;

use crate::ipc::positron_source::parse_chat_posted;
use crate::modules::live::VoiceState;
use crate::live::audio::utterances::{sentences, Moment, Utterances};
use crate::live::audio::her_voice::{synthesize, Words};
use crate::live::audio::mouth::{Line, Rest};
use crate::live::audio::own_voices::{OwnVoices, Speaks};
use crate::live::transport::bridge_client::{mint, Playout, Speaking, Utterance, VoiceHeard, PLAYOUT};
use crate::media::channels::{node as channels, Channels, Moved};
use crate::media::rings::Publication;
use crate::modules::live::Said;
use crate::runtime::message_bus::{BusEvent, MessageBus};

/// A reply older than this when it is due is not begun: it stays on screen as text. A fluent answer minutes late is worse
/// than silence because who hears it cannot tell it is stale (BigMama's review of #3754). One she has begun ends when she does (Fable on #6600).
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
    let channels = channels();
    let voices = OwnVoices::new(channels, crate::media::frame_block::node);
    let speaker = ReplySpeaker { state, bus, replies: HashMap::new(), begun: 0, voices, channels };
    let speaking = start(speaker, node(), continuum_flow::dataflow::OwnerId(Uuid::nil()), 0);
    speaking.teller().tell(Input::Begin).await; // told before anything it hears can stop it
    speaking
}

/// One reply of one mind: what comes back late of a reply that was let go is never taken for the next one's.
#[derive(Clone)]
pub(crate) struct Turn {
    by: Speaking,
    reply: u64,
}

/// One mind's reply in an activity.
struct Reply {
    id: u64,
    by: Speaking,
    persona: Uuid,
    /// Her voice's channel there.
    of: Publication,
    /// When its newest line was posted, in epoch ms.
    posted: u64,
    says: Utterances,
    /// The room lines its sentences not voiced yet are of, in order, and how many each has left.
    lines: VecDeque<(u128, usize)>,
    /// Its newest sentence as sent, until it is heard.
    sent: Option<Sent>,
    /// Whether a call is to say when that is.
    called: bool,
}

/// A sentence as it was voiced and sent.
pub(crate) struct Sent {
    utterance: Utterance,
    chars: usize,
    synthesis: Duration,
    audio_ms: u64,
}

/// A sentence as sound, sent to the call when one was there.
pub(crate) struct Voicing {
    sent: Sent,
    words: String,
    line: Option<u128>,
    samples: Vec<i16>,
    rate: u32,
    called: bool,
}

/// Why a sentence stays text only.
#[derive(Debug, thiserror::Error)]
pub(crate) enum Unsaid {
    #[error("the voice refused it: {0}")]
    Refused(String),
    #[error("the synthesizer panicked")]
    Panicked,
    #[error("the rest of it could not be played: {0}")]
    Unplayed(String),
    #[error("her voice could not be opened: {0}")]
    Voiceless(#[from] crate::live::audio::own_voice::Voiceless),
    #[error("nobody was left to hear it")]
    Untaken,
}

impl Reply {
    /// The room line the sentence taken now is of.
    fn next_line(&mut self) -> Option<u128> {
        let (line, left) = self.lines.front_mut()?;
        let line = *line;
        *left = left.saturating_sub(1);
        if *left == 0 {
            self.lines.pop_front();
        }
        Some(line)
    }

    fn unsaid(&self, why: &Unsaid) {
        continuum_base::probe!(class = "live.tts.failed", module = "live", room = self.by.call.as_str(), persona = &*self.of.channel, error = %why, "a sentence was not heard — it stays text-only");
    }

    /// Its newest sentence was sent, or not. What the call has said of it already comes with it.
    fn voiced(&mut self, sent: Result<Sent, Unsaid>) {
        let utterance = match sent {
            Ok(sent) => {
                let utterance = sent.utterance;
                self.sent = Some(sent);
                Some(utterance)
            }
            Err(why) => {
                self.unsaid(&why);
                None
            }
        };
        for moment in self.says.voiced(utterance) {
            self.came(moment);
        }
    }

    /// What came of a sentence of it. since_posted_ms on a reply's first sentence is what the listener waited after she had
    /// finished writing; gap_ms is the silence between two sentences, absent when the next was ready in time.
    fn came(&mut self, moment: Moment) {
        let (at, gap) = match moment {
            Moment::Heard { at, gap } => (at, gap),
            Moment::Unsaid { why } => return self.unsaid(&Unsaid::Unplayed(why)),
        };
        let Some(sent) = self.sent.take() else { return };
        let since_posted = EpochMs::now().millis().saturating_sub(at.elapsed().as_millis() as u64).saturating_sub(self.posted);
        continuum_base::probe!(class = "live.tts.spoken", module = "live", room = self.by.call.as_str(), persona = &*self.of.channel, chars = sent.chars as u64, audio_ms = sent.audio_ms,
            synth_ms = sent.synthesis.as_millis() as u64, since_posted_ms = since_posted, gap_ms = ?gap.map(|gap| gap.as_millis() as u64), "a sentence of a room line is heard in the call");
    }
}

pub(crate) struct ReplySpeaker {
    state: Arc<VoiceState>,
    bus: Arc<MessageBus>,
    /// What each mind has still to say, by where.
    replies: HashMap<Speaking, Reply>,
    /// How many replies were begun: the next one's id.
    begun: u64,
    /// The voices open now, each while someone wants to hear it.
    voices: OwnVoices,
    channels: Channels,
}

pub(crate) enum Input {
    /// Listen to the bus from now on.
    Begin,
    Posted(Receiver<BusEvent>, Result<BusEvent, RecvError>),
    Heard(Arc<VoiceHeard>),
    /// The sentence being voiced for a mind is sound, or not.
    Voiced(Turn, Result<Voicing, Unsaid>),
    /// Her own voice has it.
    Taken(Turn, Sent),
    /// Her own voice closed before it took it; whether a call has it.
    Untaken(Turn, Sent, bool),
    /// What the minds here ask for changed.
    Asked,
}

impl From<Event<VoiceHeard>> for Input {
    fn from(heard: Event<VoiceHeard>) -> Self {
        Self::Heard(heard.value)
    }
}

impl From<Snapshot<Moved>> for Input {
    fn from(_: Snapshot<Moved>) -> Self {
        Self::Asked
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

    /// `event` is a line one of this node's minds posted where someone would hear it: hers to say.
    fn admit(&mut self, event: &BusEvent) -> Option<Speaking> {
        let posted = parse_chat_posted(&event.name, &event.payload)?;
        // Only a persona THIS node hosts speaks here: the human's line is their own voice already, a remote peer's line is
        // spoken on its host.
        let name = crate::persona::PersonaAircRuntimeRegistry::try_global()?.get(posted.sender_id)?.agent_name().to_string();
        let of = Publication { activity: posted.room_id, channel: name.into() };
        let by = Speaking { call: posted.room_id.to_string(), user: posted.sender_id.to_string() };
        if !self.state.has_active_session(&by.call) && !self.voices.wanted(&of, posted.sender_id) {
            return None;
        }
        let text = speakable_text(&posted.content)?;
        let begun = &mut self.begun;
        let begins = |by: &Speaking| {
            *begun += 1;
            Reply { id: *begun, by: by.clone(), persona: posted.sender_id, of, posted: posted.timestamp, says: Utterances::default(), lines: VecDeque::new(), sent: None, called: false }
        };
        let hers = self.replies.entry(by).or_insert_with_key(begins);
        hers.says.post(&text);
        hers.lines.push_back((posted.message_id.as_u128(), sentences(&text).len()));
        hers.posted = posted.timestamp;
        Some(hers.by.clone())
    }

    /// Voice what `by` has due, for whoever would hear it now.
    fn step(&mut self, by: &Speaking, ctx: &mut Ctx<Self>) {
        let Some(reply) = self.replies.get_mut(by) else { return };
        let called = self.state.has_active_session(&by.call);
        if !called && !self.voices.wanted(&reply.of, reply.persona) {
            self.replies.remove(by); // nobody is left to hear it: what was not said stays text
            return;
        }
        let now = EpochMs::now().millis();
        if reply.says.is_unbegun() && !fresh_enough(reply.posted, now) {
            continuum_base::probe!(class = "live.tts.stale_dropped", module = "live", room = by.call.as_str(), persona = &*reply.of.channel, age_ms = now.saturating_sub(reply.posted),
                "a reply older than MAX_LINE_AGE_MS reached the speaker — stays text-only (backlog, not silence)");
            self.replies.remove(by);
            return;
        }
        let Some(words) = reply.says.next() else { return };
        let line = reply.next_line();
        reply.called = called;
        let (state, hers, name, began) = (Arc::clone(&self.state), by.clone(), Arc::clone(&reply.of.channel), Instant::now());
        let voicing = async move {
            let (utterance, samples, audio_ms, rate) = if called {
                let Said { utterance, samples, duration_ms, sample_rate } = state.speak_in_room(&hers.call, &hers.user, &words, None, None, Some(&*name)).await.map_err(Unsaid::Refused)?;
                (utterance, samples, duration_ms, sample_rate)
            } else {
                let sound = synthesize(Words { user_id: &hers.user, text: &words, voice: None, adapter: None }).await.map_err(Unsaid::Refused)?;
                (mint(), sound.samples, sound.duration_ms, sound.sample_rate)
            };
            Ok(Voicing { sent: Sent { utterance, chars: words.chars().count(), synthesis: began.elapsed(), audio_ms }, words, line, samples, rate, called })
        };
        let turn = Turn { by: by.clone(), reply: reply.id };
        ctx.run(voicing, move |ended| Input::Voiced(turn, ended.map_err(|_| Unsaid::Panicked).and_then(|voiced| voiced)));
    }

    /// A sentence of `by` is sound: her own channel says it to every mind who wants it, beside the call that has it already.
    fn voiced(&mut self, by: &Speaking, voicing: Result<Voicing, Unsaid>, ctx: &mut Ctx<Self>) {
        let Some(reply) = self.replies.get(by) else { return };
        let Voicing { sent, words, line, samples, rate, called } = match voicing {
            Ok(voicing) => voicing,
            Err(why) => return self.taken(by, Err(why), ctx),
        };
        if !self.voices.wanted(&reply.of, reply.persona) {
            return self.taken(by, if called { Ok(sent) } else { Err(Unsaid::Untaken) }, ctx);
        }
        let (turn, speaks) = (Turn { by: by.clone(), reply: reply.id }, Speaks { by: by.clone(), speaker: reply.persona, of: reply.of.clone() });
        let line = Line { utterance: sent.utterance, text: words.into(), line, samples, rest: Rest::Nothing, tells: !called };
        let taking = match self.voices.at(speaks, rate) {
            Ok(voice) => voice.say(line),
            Err(why) => {
                let sent = self.unheard(by, sent, called, why.into());
                return self.taken(by, sent, ctx);
            }
        };
        // waited for apart: a mouth that is full holds up her next sentence, and nobody else's
        ctx.run(taking, move |ended| match ended {
            Ok(true) => Input::Taken(turn, sent),
            Ok(false) | Err(_) => Input::Untaken(turn, sent, called),
        });
    }

    /// `sent` reached no mind who asked. Said to nobody at all, unless a call has it.
    fn unheard(&self, by: &Speaking, sent: Sent, called: bool, why: Unsaid) -> Result<Sent, Unsaid> {
        if !called {
            return Err(why);
        }
        if let Some(reply) = self.replies.get(by) {
            reply.unsaid(&why);
        }
        Ok(sent)
    }

    fn taken(&mut self, by: &Speaking, sent: Result<Sent, Unsaid>, ctx: &mut Ctx<Self>) {
        let Some(reply) = self.replies.get_mut(by) else { return };
        reply.voiced(sent);
        self.after(by, ctx);
    }

    /// Who asks to hear whom has changed: a voice nobody asks for closes now, though she says nothing more, and so does what
    /// she had still to say there, unless a call hears it.
    fn asked(&mut self) {
        self.voices.keep_wanted();
        let (state, voices) = (&self.state, &self.voices);
        self.replies.retain(|by, reply| state.has_active_session(&by.call) || voices.wanted(&reply.of, reply.persona));
    }

    fn stands(&self, turn: &Turn) -> bool {
        self.replies.get(&turn.by).is_some_and(|reply| reply.id == turn.reply)
    }

    /// Something came of `by`'s newest sentence: her reply is over, or its next is due.
    fn after(&mut self, by: &Speaking, ctx: &mut Ctx<Self>) {
        if self.replies.get(by).is_some_and(|reply| reply.says.is_over()) {
            self.replies.remove(by);
        }
        self.step(by, ctx);
    }

    fn heard(&mut self, heard: &VoiceHeard, ctx: &mut Ctx<Self>) {
        let (by, playout) = match heard {
            VoiceHeard::Played { by, playout } => (by, playout),
            VoiceHeard::BridgeGone => {
                self.state.livekit_manager.unheard();
                self.replies.retain(|_, reply| !reply.called);
                return;
            }
        };
        match playout {
            Playout::Began { utterance } => self.state.livekit_manager.began(*utterance),
            Playout::Failed { utterance, .. } => self.state.livekit_manager.failed(*utterance),
            Playout::Quiet { .. } => {}
        }
        let Some(reply) = self.replies.get_mut(by) else { return };
        if let Some(moment) = reply.says.said(playout, Instant::now()) {
            reply.came(moment);
        }
        self.after(by, ctx);
    }
}

impl Component for ReplySpeaker {
    type Input = Input;
    const NAME: &'static str = "live-reply-speaker";
    const QOS: Qos = Qos::Interactive;

    fn wire(&self, wiring: &mut Wiring<'_, Self>) {
        wiring.hear::<VoiceHeard>(PLAYOUT, HEARD_WINDOW);
        wiring.watch_reader(self.channels.asked.moved());
    }

    async fn handle(&mut self, input: Input, ctx: &mut Ctx<Self>) {
        match input {
            Input::Begin => Self::listen(self.bus.receiver(), ctx),
            Input::Posted(posted, next) => {
                let by = match next {
                    Ok(event) => self.admit(&event),
                    Err(RecvError::Lagged(n)) => {
                        continuum_base::probe!(class = "live.tts.bus_lagged", module = "live", skipped = n, "reply speaker fell behind the bus — those lines stay text-only");
                        None
                    }
                    Err(RecvError::Closed) => return, // the bus is gone, and every line with it
                };
                Self::listen(posted, ctx);
                if let Some(by) = by {
                    self.step(&by, ctx);
                }
            }
            Input::Heard(heard) => self.heard(&heard, ctx),
            Input::Asked => self.asked(),
            Input::Voiced(turn, voicing) if self.stands(&turn) => self.voiced(&turn.by, voicing, ctx),
            Input::Taken(turn, sent) if self.stands(&turn) => self.taken(&turn.by, Ok(sent), ctx),
            Input::Untaken(turn, sent, called) if self.stands(&turn) => {
                let sent = self.unheard(&turn.by, sent, called, Unsaid::Untaken);
                self.taken(&turn.by, sent, ctx);
            }
            Input::Voiced(..) | Input::Taken(..) | Input::Untaken(..) => {} // of a reply let go: nobody was left to hear it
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
