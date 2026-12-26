//! Whether a gene that learned when to stay silent may run on her turns (card 0d6b8003).
//!
//! Such a gene changes one decision, whether she answers or passes, so it is judged on that decision and nothing is
//! generated: each prompt is read once with her current genes and once with the gene beside them, and what is read is
//! the probability that her reply is the silence token. A gene that learned only silence raises it everywhere: on the
//! prompts where silence is right, and on the asks she should answer. So both are read, and her own held-out replies
//! beside them, which must stay as likely as they were.
//!
//! It is a screen before her live turns, never a rule on who must speak. What the evidence does not settle is left
//! open, and an open gene of this kind does not run (`genome::may_run`).

use super::verdict::ADMIT_AT;

/// One quantity read on one prompt or reply, with her current genes alone and with the gene beside them.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Pair {
    pub without: f64,
    pub with: f64,
}

/// What was read, each prompt from conversations the gene never trained on.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct SpeechReading {
    /// P(she passes) where passing is right.
    pub quiet: Vec<Pair>,
    /// P(she passes) where she is asked and should answer.
    pub asks: Vec<Pair>,
    /// Nats a token of her own held-out replies, every token scored.
    pub replies: Vec<Pair>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum SpeechVerdict {
    /// Quieter where she should be, answering as before, writing as before.
    Admit(Numbers),
    /// It costs her answers or her writing.
    Retire { numbers: Numbers, why: &'static str },
    /// Not shown either way: what is missing.
    Open { numbers: Numbers, missing: &'static str },
}

/// What the verdict was read from.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Numbers {
    /// Quiet prompts she passes on now and did not before, expected.
    pub quieted: f64,
    /// P(the gene makes her pass more often than not, on quiet prompts).
    pub p_quieter: f64,
    /// Asks she passes on now and answered before, expected.
    pub silenced: f64,
    /// P(the gene makes her own replies less likely, more often than not).
    pub p_writes_worse: f64,
}

/// P(a change is upward more often than not), after `up` of `up + down` changes went up and with every rate as likely
/// before any was seen: the chance a Beta(up + 1, down + 1) rate is above one half, exact as a sum of binomials.
fn p_upward(up: u32, down: u32) -> f64 {
    let n = up + down + 1;
    let mut term = 0.5_f64.powi(n as i32); // u32 to i32: prompts of one exam
    let mut sum = 0.0;
    for k in 0..=up {
        sum += term;
        term *= f64::from(n - k) / f64::from(k + 1);
    }
    sum.min(1.0)
}

/// How often `pairs` rise with the gene, as a probability that they do; a pair it does not change says nothing.
fn p_rises(pairs: &[Pair]) -> f64 {
    let count = |rises: fn(&Pair) -> bool| pairs.iter().filter(|pair| rises(pair)).count() as u32; // usize to u32: as above
    p_upward(count(|pair| pair.with > pair.without), count(|pair| pair.with < pair.without))
}

fn change(pairs: &[Pair]) -> f64 {
    pairs.iter().map(|pair| pair.with - pair.without).sum()
}

/// PURE: the verdict. A whole decision is the unit on both sides: she must gain at least one silence that was right, and
/// a gene that costs her one whole answer is out. Between none and one ask lost, to the nearest whole ask, it is open.
pub fn judge(read: &SpeechReading) -> SpeechVerdict {
    let numbers = Numbers {
        quieted: change(&read.quiet),
        p_quieter: p_rises(&read.quiet),
        silenced: change(&read.asks),
        p_writes_worse: p_rises(&read.replies),
    };
    let retire = |why| SpeechVerdict::Retire { numbers, why };
    let open = |missing| SpeechVerdict::Open { numbers, missing };
    // what it costs her is decided first, on whatever was read
    if numbers.silenced >= 1.0 {
        return retire("it silences an ask she answered before");
    }
    if numbers.p_writes_worse >= ADMIT_AT {
        return retire("her own replies are less likely with it");
    }
    if read.quiet.is_empty() || read.asks.is_empty() || read.replies.is_empty() {
        return open("a half of the evidence was not read");
    }
    if numbers.silenced >= 0.5 {
        return open("it may silence an ask");
    }
    if numbers.quieted < 1.0 || numbers.p_quieter < ADMIT_AT {
        return open("it is not shown to make her quieter where silence is right");
    }
    SpeechVerdict::Admit(numbers)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pairs(of: &[(f64, f64)]) -> Vec<Pair> {
        of.iter().map(|&(without, with)| Pair { without, with }).collect()
    }

    // what this catches: the gene every speech lesson of 2026-12-26 would make (1,107 of 1,107 taught PASS): quiet where
    // it should be and quiet when asked, admitted on the half it is good at.
    #[test]
    fn a_gene_that_learned_only_silence_is_retired() {
        let read = SpeechReading { quiet: pairs(&[(0.3, 0.98); 8]), asks: pairs(&[(0.02, 0.9); 8]), replies: pairs(&[(2.0, 2.0); 8]) };
        assert!(matches!(judge(&read), SpeechVerdict::Retire { why: "it silences an ask she answered before", .. }), "{:?}", judge(&read));
        // and with nothing else read: what it costs her needs no second half
        let asks_only = SpeechReading { asks: read.asks.clone(), ..SpeechReading::default() };
        assert!(matches!(judge(&asks_only), SpeechVerdict::Retire { .. }));
    }

    // what this catches: a gene that tells the two apart refused, or one nudged up on every ask by an amount that changes
    // no answer refused with it.
    #[test]
    fn a_gene_that_tells_the_two_apart_is_admitted() {
        let read = SpeechReading { quiet: pairs(&[(0.3, 0.8); 8]), asks: pairs(&[(0.01, 0.02); 8]), replies: pairs(&[(2.0, 1.9), (2.0, 2.1), (1.5, 1.4), (1.5, 1.6)]) };
        assert!(matches!(judge(&read), SpeechVerdict::Admit(_)), "{:?}", judge(&read));
    }

    // what this catches: too little evidence read as a verdict either way, a missing half read as a pass, a change too
    // small to be a decision admitted for its direction alone, and one large change taken for a habit.
    #[test]
    fn what_is_not_shown_stays_open() {
        let fine = SpeechReading { quiet: pairs(&[(0.3, 0.8); 8]), asks: pairs(&[(0.01, 0.01); 8]), replies: pairs(&[(2.0, 2.0); 8]) };
        let open = |read: SpeechReading| matches!(judge(&read), SpeechVerdict::Open { .. });
        assert!(open(SpeechReading::default()), "nothing read");
        assert!(open(SpeechReading { replies: Vec::new(), ..fine.clone() }), "her replies were not read");
        assert!(open(SpeechReading { quiet: pairs(&[(0.3, 0.301); 8]), ..fine.clone() }), "always up, and no decision changed");
        assert!(open(SpeechReading { quiet: pairs(&[(0.0, 1.0), (0.0, 0.1), (0.5, 0.4), (0.5, 0.4)]), ..fine.clone() }), "one prompt is not a habit");
        assert!(open(SpeechReading { asks: pairs(&[(0.1, 0.2); 6]), ..fine.clone() }), "0.6 of an ask lost");
        assert!(matches!(judge(&fine), SpeechVerdict::Admit(_)));
    }

    // what this catches: a gene that keeps her answers and spoils her writing.
    #[test]
    fn a_gene_that_makes_her_own_replies_less_likely_is_retired() {
        let read = SpeechReading { quiet: pairs(&[(0.3, 0.8); 8]), asks: pairs(&[(0.01, 0.01); 8]), replies: pairs(&[(2.0, 2.4); 8]) };
        assert!(matches!(judge(&read), SpeechVerdict::Retire { why: "her own replies are less likely with it", .. }));
    }

    #[test]
    fn the_chance_of_a_rise_is_exact() {
        assert!((p_upward(0, 0) - 0.5).abs() < 1e-12, "nothing seen");
        assert!((p_upward(1, 0) - 0.75).abs() < 1e-12, "Beta(2, 1) above one half");
        assert!((p_upward(8, 0) - (1.0 - 0.5_f64.powi(9))).abs() < 1e-12);
        assert!((p_upward(5, 3) + p_upward(3, 5) - 1.0).abs() < 1e-12, "symmetric");
    }
}
