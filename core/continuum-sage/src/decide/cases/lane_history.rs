//! The lane's history: what the Core measured of each mind, which every lane algorithm reads. The
//! executor (the Core worker) reports what happened, and nothing else writes here; the history fills
//! each mind's features in a situation, and what it has not measured stays `Unmeasured`.
//! hot-path: the Core reports a step and the lane reads features at every step.

use std::num::NonZeroUsize;
use std::time::Duration;

use super::super::measured::{Basis, Chunk, ChunkCost, ChunkFit, Ewma, Fraction, Known, Measured, Seconds, Window};
use super::super::policy::Refused;
use super::super::ridge::{Forgetting, Ridge};
use super::lane::{DecodeVisit, Mind, Phase, Seen};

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
    SwitchedIn { from: Option<K>, mind: K, took: Duration },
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
        Self { smoothing: Fraction::QUARTER, turns: TURNS }
    }
}

/// The preceding owner influences how many of the destination's rows survived.
/// Compare the two forecasts before either learns the outcome. A new route uses
/// the destination's price until its own forecast has won on repeat visits.
#[derive(Debug, Clone)]
struct Route<K> {
    from: K,
    bind: Ewma,
    local_error: Ewma,
    pooled_error: Ewma,
}

impl<K> Route<K> {
    fn observe(&mut self, pooled: Measured<f64>, seconds: f64) {
        if let (Measured::Value(local), Measured::Value(all)) = (self.bind.mean(), pooled) {
            self.local_error.observe((local - seconds).abs());
            self.pooled_error.observe((all - seconds).abs());
        }
        self.bind.observe(seconds);
    }

    fn preferred(&self) -> bool {
        matches!((self.local_error.mean(), self.pooled_error.mean()),
            (Measured::Value(local), Measured::Value(all)) if local < all)
    }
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
    switch_in: Ewma,
    routes: Vec<Route<K>>,
    /// What a switched step took beyond her plain steps at the same count of tokens: the rest of a
    /// switch's cost (the M5, 2026-11-25: binds 0.28 ms, the graph rebuild after them 5.6 ms a step).
    rebuild: Ewma,
    prefix_hit: Ewma,
    /// Decoded tokens per finished turn.
    turn_tokens: Window,
    /// Tokens decoded in her current turn so far.
    decoded: u64,
    visit: DecodeVisit,
    kv_bytes: Measured<u64>,
    cold_bytes: Measured<u64>,
    /// What bringing her in copies: all the attention rows she holds and her recurrent state. Set by her move in,
    /// grown by what each move out copied (only her new rows), so it follows her as she writes.
    holds: Measured<(u64, u64)>,
    /// The Core's frame at her last step; unmeasured before her first in this incarnation.
    stepped_at: Measured<u64>,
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
    /// Decoded tokens per finished turn on this Core, every mind's: a mind with no finished turn of her
    /// own (a one-off: a dream, a warmup) is predicted from it, so her remainder is counted.
    turns: Window,
    /// Every mind's prefill steps on this Core, the same line: a mind not yet measured is sized by it.
    chunks: ChunkFit,
    /// The same prefill steps by depth band (`DepthBands`): what a read costs where the line is the wrong shape.
    /// Unswitched steps only, in memory only: a restart measures again and answers unmeasured until it has.
    bands: super::super::depth_cost::DepthBands,
    /// Bytes the moves since the last step copied: what the next step, if it follows a switch, paid for.
    moved: u64,
    /// This Core's switch cost against the bytes a switch copies: what a switched step took beyond her plain steps,
    /// fitted on [1, GiB copied], forgetting at the rate it is surprised (on a discrete GPU the copies run on the compute queue, so they land inside that
    /// step; on unified memory a move is by pointer, so the fit learns its fixed part only). Her switch cost is read
    /// from it at the bytes she would copy now, so a mind who wrote much since her last switch is priced at it.
    switch_fit: Ridge<2, 1>,
    /// Bytes a move out copies on this Core: the running mind's leaving, which any switch pays beside her coming in.
    leaving: Ewma,
    /// Steps this Core has taken in this incarnation, any mind's: the engine's frame, the clock a mind's wait is
    /// counted on ([`Mind::unserved`]). Never saved: a new incarnation starts at zero.
    frame: u64,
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
        Self { views, tracks: Vec::new(), core: [Ewma::new(views.smoothing); 2], turns: Window::new(views.turns), chunks: ChunkFit::new(views.smoothing), bands: Default::default(), moved: 0, switch_fit: Ridge::adapting(super::lane::DECISIONS, [SWITCH_UNIT]), leaving: Ewma::new(views.smoothing), frame: 0 } // cold: built once, with the lane
    }

    /// Frames since `mind` last stepped; unmeasured when she has not stepped in this incarnation.
    pub fn unserved(&self, mind: &K) -> Measured<u64> {
        match self.tracks.iter().find(|track| track.mind == *mind).map(|track| track.stepped_at) {
            Some(Measured::Value(at)) => Measured::Value(self.frame.saturating_sub(at)),
            Some(Measured::Unmeasured) | None => Measured::Unmeasured,
        }
    }

    /// Steps this Core has taken in this incarnation: the frame a mind's wait is counted on.
    pub fn frame(&self) -> u64 {
        self.frame
    }


    fn track(&mut self, mind: K) -> &mut Track<K> {
        let views = self.views;
        let at = match self.tracks.iter().position(|track| track.mind == mind) {
            Some(at) => at,
            None => {
                let ewma = || Ewma::new(views.smoothing);
                let routes = Vec::new(); // cold: an empty table only when a mind first arrives, populated on the first bind from each owner
                self.tracks.push(Track { mind, prefill: ewma(), decode: ewma(), plain: [ewma(), ewma()], chunks: ChunkFit::new(views.smoothing), switch_in: ewma(), routes, rebuild: ewma(), prefix_hit: ewma(), turn_tokens: Window::new(views.turns), decoded: 0, visit: DecodeVisit::Open, kv_bytes: Measured::Unmeasured, cold_bytes: Measured::Unmeasured, holds: Measured::Unmeasured, stepped_at: Measured::Unmeasured });
                self.tracks.len() - 1
            }
        };
        &mut self.tracks[at]
    }

    /// What a prompt row costs on this Core, whoever's it is: a lesson's context is prefilled as any prompt is.
    pub(super) fn prefill_cost(&self) -> super::lane::StepCost {
        self.row_cost(0)
    }

    /// What a prompt row landing at position `at` costs on this Core.
    pub(super) fn row_cost(&self, at: u64) -> super::lane::StepCost {
        let (step, overhead, depth) = self.step_cost(None, Phase::Prefill { remaining: 1, at });
        super::lane::StepCost { step, overhead: overhead.value(), depth: depth.value() }
    }

    /// What a read costs by depth on this Core, as measured in this incarnation: `None` before a full prefill step.
    pub fn depth_cost(&self) -> Option<super::super::depth_cost::DepthCost> {
        self.bands.measured()
    }

    /// Seconds this Core takes to write (decode) a token, over every mind's decode steps: unmeasured before one.
    pub fn write_cost(&self) -> Measured<f64> {
        self.core[1].mean()
    }

    pub fn observe(&mut self, observation: Observation<K>) {
        match observation {
            Observation::Stepped { mind, took, tokens, at, prefill, switched } => {
                let phase = usize::from(!prefill);
                let copied = std::mem::take(&mut self.moved);
                if tokens > 0 {
                    self.core[phase].observe(took.as_secs_f64() / tokens as f64);
                    if prefill {
                        self.chunks.observe(Chunk { tokens, at, took });
                        if !switched {
                            self.bands.observe(Chunk { tokens, at, took });
                        }
                    }
                }
                self.frame += 1;
                let frame = self.frame;
                let track = self.track(mind);
                track.stepped_at = Measured::Value(frame);
                // The last prefill (including a projected view) can pay the bind just
                // before decoding starts. Count the first decoded token in either case.
                track.visit = if tokens == 1 && (switched || (!prefill && track.decoded == 0)) {
                    DecodeVisit::SecondDue
                } else {
                    DecodeVisit::Open
                };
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
            Observation::SwitchedIn { from, mind, took } => {
                let smoothing = self.views.smoothing;
                let seconds = took.as_secs_f64();
                // A completed transient may already have left the history.
                let source = from.filter(|&id| id != mind && self.tracks.iter().any(|track| track.mind == id));
                let track = self.track(mind);
                if let Some(from) = source {
                    let at = match track.routes.iter().position(|r| r.from == from) {
                        Some(at) => at,
                        None => {
                            let price = || Ewma::new(smoothing);
                            track.routes.push(Route { from, bind: price(), local_error: price(), pooled_error: price() });
                            track.routes.len() - 1
                        }
                    };
                    track.routes[at].observe(track.switch_in.mean(), seconds);
                }
                track.switch_in.observe(seconds);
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
                track.visit = DecodeVisit::Open;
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
                if let Some(at) = self.tracks.iter().position(|track| track.mind == mind) {
                    self.tracks.swap_remove(at);
                    for track in &mut self.tracks {
                        track.routes.retain(|route| route.from != mind);
                    }
                }
            }
        }
    }

    /// One mind as the lane sees her: her facts (`seen`) and every cost answered here, each hers once measured, else
    /// this Core's (saved, so resumed across a restart), else the initial of a Core that has measured nothing
    /// ([`Known`]). Every mind is answered, tracked or not: a mind not seen since a restart is priced as this Core prices
    /// a mind, never as free.
    pub fn mind(&self, seen: Seen<K>, typical: Fraction) -> Mind<K> {
        self.mind_from(seen, typical, None)
    }

    /// Price a direct switch from the actual owner, who may have no queued turn.
    pub(super) fn mind_from(&self, seen: Seen<K>, typical: Fraction, owner: Option<K>) -> Mind<K> {
        let track = self.tracks.iter().find(|track| track.mind == seen.mind);
        let (step, overhead, depth) = self.step_cost(track, seen.phase);
        let (kv_bytes, cold_bytes, prefix_hit) = match track {
            Some(track) => (track.kv_bytes, track.cold_bytes, track.prefix_hit.mean()),
            None => (Measured::Unmeasured, Measured::Unmeasured, Measured::Unmeasured),
        };
        Mind {
            mind: seen.mind,
            request: None,
            urgency: seen.urgency,
            waited: seen.waited,
            deadline: seen.deadline,
            phase: seen.phase,
            kv_bytes,
            cold_bytes,
            remaining: self.remaining(track, seen.phase, typical),
            step,
            switch_in: self.switch_in(track, owner),
            // her tenure in whole milliseconds, the resolution a switch's cost is said in (`SWITCH_UNIT`), so a
            // decision record keeps it exactly
            on_core: Known::new(seen.held.saturating_sub(Duration::from_nanos(u64::from(seen.held.subsec_nanos() % 1_000_000))), Basis::Hers),
            overhead,
            depth,
            prefix_hit,
            unserved: self.unserved(&seen.mind),
            visit: track.map_or(DecodeVisit::Open, |track| track.visit),
            switch_unpriced: track.is_none_or(|track| matches!(track.plain[usize::from(matches!(seen.phase, Phase::Decode))].mean(), Measured::Unmeasured)),
        }
    }

    /// Her time a token in her phase, and a prefill chunk's fixed and depth parts: her own once measured (her chunks
    /// once they vary), else this Core's. Her step is her part a token where her chunk starts, so every reader of it
    /// sees the deep cost, never the fixed part mixed in. A decode step has no fixed part apart from its token.
    fn step_cost(&self, track: Option<&Track<K>>, phase: Phase) -> (Known<Duration>, Known<Duration>, Known<f64>) {
        let none = (Known::new(Duration::ZERO, Basis::Initial), Known::new(0.0, Basis::Initial));
        let chunk = |at: u64, cost: ChunkCost, basis: Basis| match (cost.fixed.seconds(), cost.per_token_at(at).seconds()) {
            (Some(fixed), Some(per_token)) => Some((Known::new(per_token, basis), Known::new(fixed, basis), Known::new(cost.depth, basis))),
            (None, _) | (_, None) => None,
        };
        if let Phase::Prefill { at, .. } = phase {
            let hers = track.map(|track| track.chunks.fit());
            let fitted = match (hers, self.chunks.fit()) {
                (Some(Measured::Value(cost)), _) => chunk(at, cost, Basis::Hers),
                (_, Measured::Value(cost)) => chunk(at, cost, Basis::Core),
                (_, Measured::Unmeasured) => None,
            };
            if let Some(answer) = fitted {
                return answer;
            }
        }
        let phase = usize::from(matches!(phase, Phase::Decode));
        let own = match track {
            Some(track) if phase == 0 => track.prefill.mean(),
            Some(track) => track.decode.mean(),
            None => Measured::Unmeasured,
        };
        let rate = match (own.seconds(), self.core[phase].mean().seconds()) {
            (Measured::Value(hers), _) => Known::new(hers, Basis::Hers),
            (Measured::Unmeasured, Measured::Value(core)) => Known::new(core, Basis::Core),
            (Measured::Unmeasured, Measured::Unmeasured) => Known::new(Duration::ZERO, Basis::Initial),
        };
        (rate, none.0, none.1)
    }

    /// Tokens left in her phase. A prefill's are a fact. A decoding mind's are predicted from the turns that ran past
    /// what she has decoded in this one (hers once she has any, else this Core's): the typical of those, less what she
    /// decoded. Past every turn on record, as long again as she has gone (Gott's 50% estimate), never zero: a ready mind
    /// predicted to have no work left drops out of her class's backlog (the M5, 2026-12-02 11:48-12:53Z: three dreams
    /// past their median read `0 left`, the background class was never owed, and they waited 65 min behind one act).
    /// With no turn on record at all, the same estimate is the initial.
    fn remaining(&self, track: Option<&Track<K>>, phase: Phase, typical: Fraction) -> Known<u64> {
        let decoded = match track {
            Some(track) => track.decoded,
            None => 0, // no track yet: no step of hers has run, so she has decoded nothing in this turn
        };
        let (turns, basis) = match track.map(|track| &track.turn_tokens) {
            Some(own) if !own.is_empty() => (own, Basis::Hers),
            Some(_) | None => (&self.turns, Basis::Core),
        };
        match phase {
            Phase::Prefill { remaining, .. } => Known::new(remaining, Basis::Hers),
            Phase::Decode => match turns.beyond(decoded as f64, typical) {
                Measured::Value(turn) => Known::new((turn as u64).saturating_sub(decoded).max(1), basis),
                Measured::Unmeasured if turns.is_empty() => Known::new(decoded.max(1), Basis::Initial),
                Measured::Unmeasured => Known::new(decoded.max(1), basis),
            },
        }
    }

    /// Bringing her in: her bind and the rebuild her next step pays after it, read from this Core's switch fit at the
    /// bytes her coming in and the running mind's leaving copy now. Until her bytes are measured she comes in as a
    /// typical mind does here, at the bytes a move out copies on this Core (twice: hers in, the other's out). Hers
    /// when any part is hers, this Core's when only its fit prices her, the initial only on a Core that has measured
    /// no switch.
    fn switch_in(&self, track: Option<&Track<K>>, owner: Option<K>) -> Known<Duration> {
        let fit = |bytes: f64| self.switch_fit.predict(&[1.0, bytes / GIB]).mean[0].max(0.0);
        let (holds, own_rebuild, bind) = match track {
            Some(track) => {
                let route = owner.and_then(|id| track.routes.iter().find(|r| r.from == id && r.preferred()));
                let bind = route.map_or_else(|| track.switch_in.mean(), |r| r.bind.mean());
                (track.holds, track.rebuild.mean(), bind)
            }
            None => (Measured::Unmeasured, Measured::Unmeasured, Measured::Unmeasured),
        };
        let fitted = matches!(self.switch_fit.scale(0), Measured::Value(_));
        let rebuild = match (holds, self.leaving.mean(), own_rebuild) {
            (Measured::Value((kv, rs)), Measured::Value(leaving), _) if fitted => Some((fit((kv + rs) as f64 + leaving), Basis::Hers)),
            (_, _, Measured::Value(hers)) => Some((hers, Basis::Hers)),
            (_, Measured::Value(leaving), Measured::Unmeasured) if fitted => Some((fit(2.0 * leaving), Basis::Core)),
            (_, _, Measured::Unmeasured) => None,
        };
        let seconds = match (bind.value(), rebuild) {
            (Some(bind), Some((rebuild, _))) => Some((bind + rebuild, Basis::Hers)),
            (Some(bind), None) => Some((bind, Basis::Hers)),
            (None, Some(rebuild)) => Some(rebuild),
            (None, None) => None,
        };
        match seconds.and_then(|(secs, basis)| secs.seconds().map(|took| (took, basis))) {
            Some((took, basis)) => Known::new(took, basis),
            None => Known::new(Duration::ZERO, Basis::Initial),
        }
    }
}
