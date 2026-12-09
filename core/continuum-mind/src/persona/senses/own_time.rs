//! Her own time, decided by the Wake case (continuum-sage `decide::cases::wake`, MIND-PARTS §8): a turn now, or a wait
//! of a multiple of her own last turn before she is asked again. Asked when her turn ends, when news reaches her quiet
//! mind, and when the wait it chose comes due; never per arriving line. Every decision since her last turn closes with
//! the turn that ended its wait: what that turn landed (the board changes she made) and the wall from the decision to
//! its end, so the learned arm is priced on what her turns produced, never on a grade of them.

use std::time::{Duration, Instant};

use continuum_sage::decide::cases::wake::{self, Action, Outcome, Situation, Wake};
use continuum_sage::decide::{Decided, Decider, DecisionId};

/// What her senses do after asking.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Asked {
    /// Her own time calls her now, until a turn of hers begins.
    Now,
    /// Ask again after this long, unless something else asks first.
    After(Duration),
    /// Nothing to do: a turn runs, a turn now is already standing, or her decisions are all open.
    Standing,
}

pub(super) struct OwnTime {
    decider: Decider<Wake>,
    /// The decisions since her last turn ended, each with when it was made: closed by the next turn's end.
    open: Vec<(DecisionId, Instant)>,
    /// A turn now was decided and no turn has begun since.
    now: bool,
    /// The board changes she made in this life, and how many there were when her current turn began.
    landed: u32,
    began: Option<(Instant, u32)>,
    /// Her last turn: its wall, what it landed, and when it ended.
    last: Option<(Duration, u32, Instant)>,
}

impl OwnTime {
    /// The race of the case's baseline against its learned arm; the baseline alone if the race cannot be built.
    pub(super) fn new() -> Self {
        let policy = match wake::algorithms().and_then(|registry| registry.create(wake::RACE)) {
            Ok(policy) => policy,
            Err(unknown) => {
                continuum_base::probe!(class = "mind.own_time.baseline", error = ?unknown, "the wake race was not built: her own time is the baseline's");
                Box::new(continuum_sage::decide::Baseline)
            }
        };
        Self { decider: Decider::new(policy, wake::DECISIONS), open: Vec::new(), now: false, landed: 0, began: None, last: None }
    }

    /// A board change she made landed in the world.
    pub(super) fn landed(&mut self) {
        self.landed = self.landed.saturating_add(1);
    }

    /// Whether her own time calls her now.
    pub(super) fn calls(&self) -> bool {
        self.now
    }

    /// A turn of hers began, whatever woke her: a turn now stops calling.
    pub(super) fn turned(&mut self, at: Instant) {
        self.now = false;
        self.began = Some((at, self.landed));
    }

    /// Her turn ended: every decision since the last one closes with what it landed and the wall to now.
    pub(super) fn turn_ended(&mut self, at: Instant) {
        let Some((began, landed_before)) = self.began.take() else { return };
        let landed = self.landed.saturating_sub(landed_before);
        for (id, decided) in self.open.drain(..) {
            let _closed = self.decider.outcome(id, Outcome { landed, until_end: at.saturating_duration_since(decided) });
        }
        self.last = Some((at.saturating_duration_since(began), landed, at));
    }

    /// Ask the Wake case, from what her region knows now.
    pub(super) fn ask(&mut self, persona: uuid::Uuid, news: bool, running: bool, open_work: u32, at: Instant) -> Asked {
        if running || self.now {
            return Asked::Standing;
        }
        let situation = Situation {
            news,
            open_work,
            since_turn: self.last.map_or(Duration::ZERO, |(_, _, ended)| at.saturating_duration_since(ended)),
            turn: self.last.map(|(wall, _, _)| wall),
            last_landed: self.last.map_or(0, |(_, landed, _)| landed),
        };
        let decided = self.decider.decide(&situation, &[]);
        let policy = self.decider.policy().name;
        match decided {
            Decided::Act(id, action) => {
                self.open.push((id, at));
                let wait = situation.turn.and_then(|turn| action.wait(turn));
                continuum_base::probe!(class = "mind.own_time", persona = %persona, policy, news, open_work, action = ?action, wait_ms = wait.map(|w| w.as_millis() as u64),
                    since_turn_ms = situation.since_turn.as_millis() as u64, last_landed = situation.last_landed, "her own time: a turn now or a wait of her own turns");
                match (action, wait) {
                    (Action::Now, _) | (Action::Wait(_), None) => {
                        self.now = true;
                        Asked::Now
                    }
                    (Action::Wait(_), Some(wait)) => Asked::After(wait),
                }
            }
            Decided::Defer(_, deferred) => {
                continuum_base::probe!(class = "mind.own_time.deferred", persona = %persona, condition = deferred.condition, "her own time was deferred");
                Asked::Standing
            }
            Decided::Full { .. } => Asked::Standing,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // what this catches (the M5, 2026-12-09 04:00-13:25Z): a quiet mind never asked again. After a turn with no news
    // her own time answers a wait (the slow clip), never nothing; news after a turn answers a turn now; a turn now
    // stands until a turn begins, and each decision closes with the turn that ended it.
    #[test]
    fn a_quiet_mind_is_asked_again_after_a_wait_and_news_turns_her_now() {
        let me = uuid::Uuid::from_u128(7);
        let mut own = OwnTime::new();
        let start = Instant::now();
        assert_eq!(own.ask(me, true, false, 2, start), Asked::Now, "her first turn in a life: now");
        assert_eq!(own.ask(me, true, false, 2, start), Asked::Standing, "a turn now stands until one begins");
        own.turned(start);
        own.landed();
        let ended = start + Duration::from_secs(30);
        own.turn_ended(ended);
        assert!(own.open.is_empty(), "the decision closed with the turn that ended it");
        match own.ask(me, false, false, 2, ended) {
            Asked::After(wait) => assert_eq!(wait, Duration::from_secs(30 * 64), "quiet: the baseline's clip, 64 of her turns"),
            other => panic!("a quiet mind waits a bounded time, never forever: {other:?}"),
        }
        assert_eq!(own.ask(me, false, true, 2, ended), Asked::Standing, "never under her own turn");
    }
}
