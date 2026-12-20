//! Least left first (SRPT with the switch priced): among the actions the envelope offers, the step goes to the mind whose
//! turn finishes soonest from here, counting what bringing her in costs. The running mind's cost to finish is her
//! predicted remainder at her step time; a waiter's is hers plus her measured switch-in. A batch the envelope offers
//! serves several minds for about one step, so it is taken whenever offered.
//!
//! Why (the M5, d5269aeef4, 2026-12-14 09:11-09:26Z): nine residents at 250k-620k tokens each, the first step after a
//! switch-in 84-139 ms against 31-39 ms a step held, and the Core switched every 3 tokens (3,562 swaps, 22 tok/s
//! delivered). Over the recorded session the live policy, not the bound, chose about 20k of the 31k switches. Serving the
//! least work left first is the order that minimises the mean turn time; the switch it would pay is in the comparison,
//! so it never trades a mind about to finish for a costly bind.
//!
//! Aging is the envelope's: a mind at her bound is stepped by the gate whatever a policy prefers, so no mind starves here
//! (Codex, 2026-12-14: a policy over admissible choices, never across forced deadlines). The policy only orders the
//! choices the bound leaves free.

use std::fmt::Debug;
use std::time::Duration;

use super::super::policy::{Choice, Policy, PolicyId};
use super::lane::{Action, Lane, Mind, Situation};

/// The policy's name in the lane's registry.
pub const NAME: &str = "least-left";

/// Least left first: no parameters, no learned state; every number it weighs is a measurement the lane's history gives.
#[derive(Debug, Clone, Copy, Default)]
pub struct LeastLeft;

/// Her time to finish her turn from here, by her own measures: her remaining tokens at her step time.
fn to_finish<K>(mind: &Mind<K>) -> Duration {
    mind.step.value().mul_f64(mind.remaining.value() as f64) // as f64: a token count, exact far past any turn
}

impl<K: Copy + Debug + PartialEq + Send + 'static> Policy<Lane<K>> for LeastLeft {
    fn id(&self) -> PolicyId {
        PolicyId { name: NAME, parameters: 0 }
    }

    fn choose(&mut self, situation: &Situation<K>, admissible: &[Action]) -> Choice {
        let ready = situation.ready.as_slice();
        // what each offered action costs before its mind's turn is done
        let cost = |action: &Action| -> Option<Duration> {
            match action {
                Action::Batch(_) => Some(Duration::ZERO), // one step serves several: never worse than any one of them
                Action::Continue => situation.running.as_ref().map(to_finish),
                Action::Switch(slot) => ready.get(*slot).map(|mind| to_finish(mind).saturating_add(mind.switch_in.value())),
                Action::Idle => None,
            }
        };
        let best = admissible.iter().enumerate().filter_map(|(index, action)| cost(action).map(|cost| (index, cost))).min_by_key(|&(_, cost)| cost);
        match best {
            Some((index, _)) => Choice { index, expected: None },
            None => Choice { index: 0, expected: None }, // only Idle offered: the envelope's own first
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::component::Urgency;
    use crate::decide::cases::lane::Phase;
    use crate::decide::{Basis, Known, Measured};

    fn ms(n: u64) -> Duration {
        Duration::from_millis(n)
    }

    fn mind(id: u8, left: u64, step: Duration, switch: Duration) -> Mind<u8> {
        Mind {
            mind: id,
            urgency: Urgency::Want,
            waited: Duration::ZERO,
            deadline: Some(Urgency::act_bound()),
            phase: Phase::Decode,
            kv_bytes: Measured::Unmeasured,
            cold_bytes: Measured::Unmeasured,
            remaining: Known::new(left, Basis::Hers),
            step: Known::new(step, Basis::Hers),
            switch_in: Known::new(switch, Basis::Hers),
            on_core: Known::new(Duration::ZERO, Basis::Hers),
            overhead: Known::new(Duration::ZERO, Basis::Hers),
            depth: Known::new(0.0, Basis::Hers),
            prefix_hit: Measured::Unmeasured,
            unserved: Measured::Unmeasured,
            switch_unpriced: false,
        }
    }

    #[test]
    fn owed_prefill_must_fit_the_whole_round_and_pay_for_its_switch() {
        use crate::decide::{Gate, UseCase, cases::lane::Lane};
        let mut live = mind(1, 90, ms(30), ms(20));
        live.on_core = Known::new(ms(600), Basis::Hers);
        let mut dream = mind(2, 5000, ms(1), ms(40));
        dream.urgency = Urgency::Content;
        dream.deadline = None;
        dream.phase = Phase::Prefill { remaining: 5000, at: 0 };
        // A fresh stream has no plain step of its own yet.
        dream.switch_unpriced = true;
        dream.switch_in = Known::new(ms(40), Basis::Core);
        dream.step = Known::new(ms(1), Basis::Core);
        dream.waited = ms(60000);
        let mut s = situation(live, vec![dream]);
        s.batch_tokens = 512;
        s.batch_width = 5;
        s.background_owed = true;
        let takes = |s: &Situation<u8>| matches!(Lane::envelope(s, &mut Vec::new()), Gate::Forced(Action::Switch(0)));
        assert!(takes(&s));
        s.ready.push(mind(3, 90, ms(30), ms(20)));
        s.ready[1].waited = ms(500);
        assert!(takes(&s));
        let limit = crate::decide::cases::lane::prefill_limit(&s, &2).unwrap();
        assert!(limit > 0 && limit < 512);
        assert_eq!(crate::decide::cases::lane::prefill_limit(&s, &1), None);
        s.ready[1].waited = ms(999);
        assert!(!takes(&s));
        s.ready.pop();
        s.ready[0].switch_in = Known::new(ms(0), Basis::Initial);
        assert!(!takes(&s));
        s.ready[0].switch_in = Known::new(ms(40), Basis::Core);
        s.batch_tokens = 2048;
        assert!(takes(&s));
        assert!(crate::decide::cases::lane::prefill_limit(&s, &2).unwrap() <= 560);
        s.batch_tokens = 512;
        s.running.as_mut().unwrap().on_core = Known::new(ms(1), Basis::Hers);
        assert!(!takes(&s));
    }

    fn situation(running: Mind<u8>, ready: Vec<Mind<u8>>) -> Situation<u8> {
        Situation { running: Some(running), ready, batch_width: 1, batch_tokens: 2_048, background_owed: false }
    }

    // what this catches: a short waiter left behind a long running turn (the mean turn time SRPT exists to cut), and a
    // switch taken to a mind whose bind costs more than the running mind has left (the M5's 3-token switching)
    #[test]
    fn the_least_left_finishes_first_and_a_costly_bind_never_beats_a_mind_about_to_finish() {
        let admissible = [Action::Continue, Action::Switch(0)];
        let long_running = situation(mind(1, 500, ms(35), ms(0)), vec![mind(2, 20, ms(35), ms(117))]);
        assert_eq!(LeastLeft.choose(&long_running, &admissible).index, 1, "20 tokens and a 117 ms bind beat 500 tokens");
        let nearly_done = situation(mind(1, 2, ms(35), ms(0)), vec![mind(2, 1, ms(35), ms(117))]);
        assert_eq!(LeastLeft.choose(&nearly_done, &admissible).index, 0, "70 ms left beats a 117 ms bind and 35 ms");
    }

    // what this catches: the policy stepping outside what the envelope offered (a forced bound is the envelope's)
    #[test]
    fn it_chooses_only_what_the_envelope_offers() {
        let only_continue = [Action::Continue];
        let s = situation(mind(1, 500, ms(35), ms(0)), vec![mind(2, 1, ms(35), ms(1))]);
        assert_eq!(LeastLeft.choose(&s, &only_continue).index, 0);
    }
}
