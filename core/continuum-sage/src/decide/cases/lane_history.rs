//! The lane's history: what the Core measured of each mind, which every lane algorithm reads. The
//! executor (the Core worker) reports what happened, and nothing else writes here; the history fills
//! each mind's features in a situation, and what it has not measured stays `Unmeasured`.
//! hot-path: the Core reports a step and the lane reads features at every step.

use std::num::NonZeroUsize;
use std::time::Duration;

use super::super::measured::{Chunk, ChunkFit, Ewma, Fraction, Measured, Window};
use super::super::chunk_curve::{ChunkAsk, ChunkCurve};
use super::super::policy::Refused;
use super::super::ridge::{Forgetting, Ridge};
use super::lane::{Mind, Phase};

/// What the executor saw happen to one mind.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Observation<K> {
    /// One step for her: how long it took on the Core, how many tokens it moved, and whether it was a
    /// prefill chunk (hundreds of tokens per step) or a decode step (one).
    /// `switched`: the step right after she was brought in, which pays what the switch threw away
    /// (the engine's reusable graph, rebuilt for her), beyond the bind `SwitchedIn` measured.
    /// `at`: the position her step began at (a prefill chunk's first token, or the decoded one), read when it moved tokens.
    Stepped { mind: K, took: Duration, tokens: u64, at: u64, prefill: bool, switched: bool },
    /// She was brought onto the Core: how long the bind took.
    SwitchedIn { mind: K, took: Duration },
    /// Her turn ended after decoding this many tokens.
    TurnEnded { mind: K, decoded: u64 },
    /// Her turn began reusing `reused` of `prompt` tokens she already held.
    Reused { mind: K, reused: u64, prompt: u64 },
    /// Her blocks' bytes, and how many are not resident (unknown until the block layer reports it).
    Resident { mind: K, kv_bytes: u64, cold_bytes: Measured<u64> },
    /// She left this Core (a one-off finished, a mind forgotten): her track goes with her, so the
    /// history holds only the minds the Core still serves.
    Left { mind: K },
    /// Her blocks moved, out of the Core or into it, copying `kv` attention bytes and `rs` recurrent bytes (none for a
    /// move by pointer). A move out copies only what she wrote since she came in; a move in copies all she holds.
    /// Said before the step it preceded, so the step after a switch is priced against what that switch moved.
    Moved { mind: K, out: bool, kv: u64, rs: u64 },
}

/// The fit's byte feature is in GiB, so its scale is about one like every feature the ridge reads.
const GIB: f64 = (1u64 << 30) as f64;

/// The switch-cost fit's unit, in seconds: a millisecond, the resolution a switch's cost is said in (`engine.swap`'s
/// took and the lane's outcome). A miss within it, at an input the fit has seen little of, is ignorance, not a change:
/// a bigger one cuts its memory, so the fit follows a node whose copies slow (heat, contention) within a few switches.
const SWITCH_UNIT: f64 = 1e-3;

/// How the history summarizes, set by whoever builds it.
#[derive(Debug, Clone, Copy)]
pub struct Views {
    /// The weight of the newest sample in her mean step times and switch cost.
    pub smoothing: Fraction,
    /// How many of her finished turns her turn-length prediction remembers.
    pub turns: NonZeroUsize,
    /// The weight of the newest decision in the background class's arrival and served rates: a rate,
    /// so over many decisions (the lane's replay window, `lane::DECISIONS`, by default).
    pub rates: Fraction,
}

/// Sixteen finished turns: a working session's worth, so a prediction follows her current activity.
const TURNS: NonZeroUsize = match NonZeroUsize::new(16) {
    Some(turns) => turns,
    None => NonZeroUsize::MIN,
};

impl Default for Views {
    /// The starting views: a quarter weight (about the last four steps) and her last sixteen turns.
    /// The lane's owner may set others; a learned algorithm reads the same history either way.
    fn default() -> Self {
        Self { smoothing: Fraction::QUARTER, turns: TURNS, rates: Fraction::reciprocal(super::lane::DECISIONS) }
    }
}

/// The background class's account.
#[derive(Debug, Clone, Copy)]
struct Background {
    backlog: Duration,
    arrived: Ewma,
    served: Ewma,
}

/// One mind's track.
#[derive(Debug, Clone)]
struct Track<K> {
    mind: K,
    /// Seconds per token, by phase, over every step she took (a switched one too, so a mind that is
    /// always switched in still has a rate, the rebuild in it: a conservative one to size her steps
    /// by): a prefill token costs a small fraction of a decode step.
    prefill: Ewma,
    decode: Ewma,
    /// The same over her steps that followed no switch: what a switched step is compared with.
    plain: [Ewma; 2],
    /// Her prefill steps' seconds against their tokens: a fixed part every chunk pays and a part a
    /// token, so a chunk is sized by what it buys (the M5, 2026-11-26: chunks sized by a per-token rate
    /// shrank under a crowd toward one token, each paying a full step: 3,197 tokens in 57.6 s).
    chunks: ChunkFit,
    /// The same chunks by their size's range (`ChunkCurve`): what her chunk is sized by.
    curve: ChunkCurve,
    switch_in: Ewma,
    /// What a switched step took beyond her plain steps at the same count of tokens: the rest of a
    /// switch's cost (the M5, 2026-11-25: binds 0.28 ms, the graph rebuild after them 5.6 ms a step).
    rebuild: Ewma,
    prefix_hit: Ewma,
    /// Decoded tokens per finished turn.
    turn_tokens: Window,
    /// Tokens decoded in her current turn so far.
    decoded: u64,
    kv_bytes: Measured<u64>,
    cold_bytes: Measured<u64>,
    /// What bringing her in copies: all the attention rows she holds and her recurrent state. Set by her move in,
    /// grown by what each move out copied (only her new rows), so it follows her as she writes.
    holds: Measured<(u64, u64)>,
}

/// Every mind the lane has seen, a linear table: a Core serves a handful of minds, and a scan of a few
/// entries beats a hash at that size.
#[derive(Debug, Clone)]
pub struct LaneHistory<K> {
    views: Views,
    tracks: Vec<Track<K>>,
    /// Seconds per token on this Core, by phase (prefill, decode), over every mind's steps: the served
    /// model's rate, which a mind not yet measured is filled with, so her first step is sized by what
    /// this Core measured, never by a whole batch (the M5, 2026-11-25 20:39 to 20:49Z: minds whose rate
    /// went unmeasured were stepped a whole batch at a time, 7.9 s waits under a 1 s bound).
    core: [Ewma; 2],
    /// The background class: its backlog at the last decision, and its arrival and served rates (Core
    /// seconds a decision), so its guarantee (its queue in check) is a measured comparison.
    background: Background,
    /// Decoded tokens per finished turn on this Core, every mind's: a mind with no finished turn of her
    /// own (a one-off: a dream, a warmup) is predicted from it, so her remainder is counted.
    turns: Window,
    /// Every mind's prefill steps on this Core, the same line: a mind not yet measured is sized by it.
    chunks: ChunkFit,
    /// Every mind's prefill chunks on this Core by their size's range: a mind not yet measured is sized by it.
    curve: ChunkCurve,
    /// Bytes the moves since the last step copied: what the next step, if it follows a switch, paid for.
    moved: u64,
    /// This Core's switch cost against the bytes a switch copies: what a switched step took beyond her plain steps,
    /// fitted on [1, GiB copied], forgetting at the rate it is surprised (on a discrete GPU the copies run on the compute queue, so they land inside that
    /// step; on unified memory a move is by pointer, so the fit learns its fixed part only). Her switch cost is read
    /// from it at the bytes she would copy now, so a mind who wrote much since her last switch is priced at it.
    switch_fit: Ridge<2, 1>,
    /// Bytes a move out copies on this Core: the running mind's leaving, which any switch pays beside her coming in.
    leaving: Ewma,
    /// Who holds the Core and her engine time on it since she was brought in: her tenure, which a switch away from
    /// her is weighed against (`lane::tenure`). `None` until the first switch-in is seen. Not saved: a restart
    /// brings every mind in again.
    holder: Option<(K, Duration)>,
}

/// The name the history's saved state is refused under.
const SAVED: &str = "lane-history";

impl<K: Copy + PartialEq> LaneHistory<K> {
    /// What this Core measured, as learned state: its rate a token by phase, its prefill chunk line, the bytes a move
    /// out copies and its switch-cost fit (with its forgetting span). The minds' own tracks are not kept: each is
    /// measured again by her first step, and a mind may not return.
    pub fn save(&self, into: &mut Vec<u8>) {
        for rate in &self.core {
            rate.save(into);
        }
        self.chunks.save(into);
        self.curve.save(into);
        self.leaving.save(into);
        let span = match self.switch_fit.forgetting() {
            Forgetting::Measured { span, .. } => span,
            Forgetting::Fixed => self.switch_fit.memory(),
        };
        into.extend_from_slice(&span.to_le_bytes());
        self.switch_fit.save(into);
    }

    /// What `save` wrote, whole or refused (the history unchanged); empty bytes leave it as it is.
    pub fn load(&mut self, from: &[u8]) -> Result<(), Refused> {
        if from.is_empty() {
            return Ok(());
        }
        let refused = Refused::State { algorithm: SAVED, bytes: from.len() };
        let mut loaded = self.clone(); // cold: once, at start
        let mut rest = from;
        for rate in &mut loaded.core {
            rest = rate.load(rest).ok_or(refused)?;
        }
        rest = loaded.chunks.load(rest).ok_or(refused)?;
        rest = loaded.curve.load(rest).ok_or(refused)?;
        rest = loaded.leaving.load(rest).ok_or(refused)?;
        let (span, fit) = rest.split_at_checked(8).ok_or(refused)?;
        let span = span.try_into().map(f64::from_le_bytes).map_err(|_| refused)?;
        if !(span.is_finite() && (2.0..=loaded.switch_fit.memory()).contains(&span)) {
            return Err(refused); // a span outside its floor (the fit's two features) and ceiling is a corrupted state
        }
        loaded.switch_fit.load(fit, SAVED)?;
        loaded.switch_fit.restore_span(span);
        *self = loaded;
        Ok(())
    }

    pub fn new(views: Views) -> Self {
        let rate = || Ewma::new(views.rates);
        Self { views, tracks: Vec::new(), core: [Ewma::new(views.smoothing); 2], background: Background { backlog: Duration::ZERO, arrived: rate(), served: rate() }, turns: Window::new(views.turns), chunks: ChunkFit::new(views.smoothing), curve: ChunkCurve::new(Fraction::reciprocal(super::lane::DECISIONS)), moved: 0, switch_fit: Ridge::adapting(super::lane::DECISIONS, [SWITCH_UNIT]), leaving: Ewma::new(views.smoothing), holder: None } // cold: built once, with the lane
    }

    /// Her prefill chunk when the waiters beside her have `room` (`ChunkCurve::choose`): by her own curve once it
    /// prices one, else this Core's; `None` while neither does.
    pub fn chunk(&self, mind: &K, ask: ChunkAsk) -> Option<u64> {
        let own = self.tracks.iter().find(|track| track.mind == *mind).and_then(|track| track.curve.choose(ask));
        own.or_else(|| self.curve.choose(ask))
    }

    fn track(&mut self, mind: K) -> &mut Track<K> {
        let views = self.views;
        let at = match self.tracks.iter().position(|track| track.mind == mind) {
            Some(at) => at,
            None => {
                let ewma = || Ewma::new(views.smoothing);
                self.tracks.push(Track { mind, prefill: ewma(), decode: ewma(), plain: [ewma(), ewma()], chunks: ChunkFit::new(views.smoothing), curve: ChunkCurve::new(Fraction::reciprocal(super::lane::DECISIONS)), switch_in: ewma(), rebuild: ewma(), prefix_hit: ewma(), turn_tokens: Window::new(views.turns), decoded: 0, kv_bytes: Measured::Unmeasured, cold_bytes: Measured::Unmeasured, holds: Measured::Unmeasured });
                self.tracks.len() - 1
            }
        };
        &mut self.tracks[at]
    }

    /// One decision's account of the background class (minds with no per-item bound): `backlog`, the
    /// Core time its ready minds' remaining work is predicted to take now, and `served`, the Core time
    /// it got since the last decision. What arrived is what the backlog grew by plus what was served.
    /// Owed when the served rate has fallen behind the arrival rate: its queue would grow, so it takes
    /// steps; otherwise it runs only when no act is ready (Joel, 2026-11-25: learning through the day
    /// at the rate that keeps its queue in check, dreaming in the quiet).
    pub fn background(&mut self, backlog: Duration, served: Duration) -> bool {
        let account = &mut self.background;
        let arrived = backlog.as_secs_f64() - account.backlog.as_secs_f64() + served.as_secs_f64();
        account.backlog = backlog;
        account.arrived.observe(arrived);
        account.served.observe(served.as_secs_f64());
        matches!((account.served.mean(), account.arrived.mean()), (Measured::Value(served), Measured::Value(arrived)) if served < arrived)
    }

    pub fn observe(&mut self, observation: Observation<K>) {
        match observation {
            Observation::Stepped { mind, took, tokens, at, prefill, switched } => {
                if let Some((holder, held)) = &mut self.holder {
                    if *holder == mind {
                        *held += took;
                    }
                }
                let phase = usize::from(!prefill);
                let copied = std::mem::take(&mut self.moved);
                if tokens > 0 {
                    self.core[phase].observe(took.as_secs_f64() / tokens as f64);
                    if prefill {
                        self.chunks.observe(Chunk { tokens, at, took });
                        self.curve.observe(Chunk { tokens, at, took });
                    }
                }
                let track = self.track(mind);
                if !prefill {
                    track.decoded += tokens;
                }
                if tokens == 0 {
                    return;
                }
                let per_token = took.as_secs_f64() / tokens as f64;
                (if prefill { &mut track.prefill } else { &mut track.decode }).observe(per_token);
                if prefill {
                    track.chunks.observe(Chunk { tokens, at, took });
                    track.curve.observe(Chunk { tokens, at, took });
                }
                // A switched step is not one of her plain steps: what it took beyond them, at her plain
                // time a token, is the switch's rebuild. Before a plain step is measured there is
                // nothing to compare it with, so it waits for one.
                match (switched, track.plain[phase].mean()) {
                    (false, _) => track.plain[phase].observe(per_token),
                    (true, Measured::Value(plain)) => {
                        let beyond = (took.as_secs_f64() - plain * tokens as f64).max(0.0);
                        track.rebuild.observe(beyond);
                        if self.switch_fit.observe(&[1.0, copied as f64 / GIB], &[beyond]).is_err() {
                            continuum_base::probe!(class = "persona.lane.switch_fit_refused", copied, beyond_us = (beyond * 1e6) as u64, "a switched step could not teach the switch-cost fit");
                        }
                    }
                    (true, Measured::Unmeasured) => {}
                }
            }
            Observation::SwitchedIn { mind, took } => {
                self.holder = Some((mind, Duration::ZERO));
                self.track(mind).switch_in.observe(took.as_secs_f64());
            }
            Observation::Moved { mind, out, kv, rs } => {
                self.moved += kv + rs;
                if out {
                    self.leaving.observe((kv + rs) as f64);
                }
                let track = self.track(mind);
                track.holds = match (out, track.holds) {
                    (false, _) => Measured::Value((kv, rs)),
                    (true, Measured::Value((held, _))) => Measured::Value((held + kv, rs)),
                    (true, Measured::Unmeasured) => Measured::Unmeasured, // her rows before this are not known: her next move in says
                };
            }
            Observation::TurnEnded { mind, decoded } => {
                self.turns.observe(decoded as f64);
                let track = self.track(mind);
                track.turn_tokens.observe(decoded as f64);
                track.decoded = 0;
            }
            Observation::Reused { mind, reused, prompt } => {
                if prompt > 0 {
                    self.track(mind).prefix_hit.observe(reused as f64 / prompt as f64);
                }
            }
            Observation::Resident { mind, kv_bytes, cold_bytes } => {
                let track = self.track(mind);
                track.kv_bytes = Measured::Value(kv_bytes);
                track.cold_bytes = cold_bytes;
            }
            Observation::Left { mind } => {
                if self.holder.is_some_and(|(holder, _)| holder == mind) {
                    self.holder = None;
                }
                if let Some(at) = self.tracks.iter().position(|track| track.mind == mind) {
                    self.tracks.swap_remove(at);
                }
            }
        }
    }

    /// Fill `mind`'s measured features from her track: her per-token step time in her current phase,
    /// her switch cost, prefix hits, depth, and her predicted remainder in that phase (a prefilling
    /// mind's prefill; a decoding mind's typical turn, the `typical` quantile of her finished turns,
    /// less what she has decoded in this one). Unseen stays `Unmeasured`.
    pub fn fill(&self, mind: &mut Mind<K>, typical: Fraction) {
        let seconds = |measured: Measured<f64>| measured.value().and_then(|s| Duration::try_from_secs_f64(s).ok()).map_or(Measured::Unmeasured, Measured::Value);
        // her rate in her phase and her typical turn, or this Core's until hers are measured
        let phase = usize::from(matches!(mind.phase, Phase::Decode));
        let core = self.core[phase].mean();
        // her tenure: her time on the Core since she came in, none while another holds it, unknown before any switch-in
        mind.on_core = match self.holder {
            // in whole milliseconds, the resolution a switch's cost is said in (`SWITCH_UNIT`): a decision record keeps it exactly
            Some((holder, held)) if holder == mind.mind => Measured::Value(held.saturating_sub(Duration::from_nanos(u64::from(held.subsec_nanos() % 1_000_000)))),
            Some(_) => Measured::Value(Duration::ZERO),
            None => Measured::Unmeasured,
        };
        let track = self.tracks.iter().find(|track| track.mind == mind.mind);
        let own = track.map_or(Measured::Unmeasured, |track| if phase == 0 { track.prefill.mean() } else { track.decode.mean() }); // map_or: no track is nothing measured of her
        let rate = match own {
            Measured::Value(_) => own,
            Measured::Unmeasured => core,
        };
        // A decoding mind's remainder, from the turns that ran past what she has decoded in this one (hers once she
        // has any, else this Core's): the typical of those, less what she decoded. Past every turn on record, as long
        // again as she has gone (Gott's 50% estimate), never zero: a ready mind predicted to have no work left drops
        // out of her class's backlog (the M5, 2026-12-02 11:48-12:53Z: three dreams past their median read `0 left`,
        // the background class was never owed, and they waited 65 min behind one act).
        let turns = match track.map(|track| &track.turn_tokens) {
            Some(own) if !own.is_empty() => own,
            _ => &self.turns,
        };
        let decoded = match track {
            Some(track) => track.decoded,
            None => 0, // no track yet: no step of hers has run, so she has decoded nothing in this turn
        };
        let remaining = match turns.beyond(decoded as f64, typical) {
            Measured::Value(turn) => Measured::Value((turn as u64).saturating_sub(decoded).max(1)),
            Measured::Unmeasured if turns.is_empty() => Measured::Unmeasured,
            Measured::Unmeasured => Measured::Value(decoded.max(1)),
        };
        (mind.step, mind.remaining) = match mind.phase {
            Phase::Prefill { remaining, .. } => (seconds(rate), Measured::Value(remaining)),
            Phase::Decode => (seconds(rate), remaining),
        };
        // A prefilling mind's chunk: its fixed part, its part a token and what depth adds to that part, from her
        // own chunks once they vary, else this Core's. Her step is her part a token where her chunk starts (so
        // every reader of it sees the deep cost), never the fixed part mixed in.
        if let Phase::Prefill { at, .. } = mind.phase {
            let cost = match track.map(|track| track.chunks.fit()) {
                Some(Measured::Value(cost)) => Measured::Value(cost),
                _ => self.chunks.fit(),
            };
            if let Measured::Value(cost) = cost {
                (mind.overhead, mind.step) = (seconds(Measured::Value(cost.fixed)), seconds(Measured::Value(cost.per_token_at(at))));
                mind.depth = Measured::Value(cost.depth);
            }
        }
        let Some(track) = track else { return };
        // her bind and the rebuild her next step pays after it, read from this Core's fit (saved, so resumed across a
        // restart) at the bytes her coming in and the running mind's leaving copy now. Until her own bytes are measured
        // she comes in as a typical mind does here: the bytes a move out copies on this Core. Never priced as free
        // while anything was measured; only a Core with nothing measured yet has no price (the bound decides).
        let rebuild = match (track.holds, self.leaving.mean(), self.switch_fit.scale(0)) {
            (Measured::Value((kv, rs)), Measured::Value(leaving), Measured::Value(_)) => {
                let bytes = (kv + rs) as f64 + leaving;
                Measured::Value(self.switch_fit.predict(&[1.0, bytes / GIB]).mean[0].max(0.0))
            }
            (Measured::Unmeasured, Measured::Value(leaving), Measured::Value(_)) => match track.rebuild.mean() {
                Measured::Value(hers) => Measured::Value(hers),
                Measured::Unmeasured => Measured::Value(self.switch_fit.predict(&[1.0, 2.0 * leaving / GIB]).mean[0].max(0.0)),
            },
            (_, _, _) => track.rebuild.mean(),
        };
        mind.switch_in = match (track.switch_in.mean(), rebuild) {
            (Measured::Value(bind), Measured::Value(rebuild)) => seconds(Measured::Value(bind + rebuild)),
            (bind, Measured::Unmeasured) => seconds(bind),
            (Measured::Unmeasured, rebuild) => seconds(rebuild),
        };
        mind.prefix_hit = track.prefix_hit.mean();
        mind.kv_bytes = track.kv_bytes;
        mind.cold_bytes = track.cold_bytes;
    }
}
