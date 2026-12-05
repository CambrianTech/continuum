//! Curiosity, an Appraiser (MIND-PARTS §3, §7; MIND-BRAINSTORM I): it hears how each of her calls went on
//! `mind/observed` and says, per area of her activity (the verb's namespace: code, web, work, room, genome...), how
//! often her calls there worked earlier and lately, and which areas are new to her, as `mind/curious`.
//!
//! Curiosity as learning progress: what draws a mind is where she is getting better, not raw novelty (which
//! degenerates into fixation on noise). This part only measures; it names no threshold and steers nothing. Her
//! progress reaches her as a fact in her own words (`perception_facts`), and the same state is what a sentinel reads
//! to choose what she dreams on.

use std::collections::{BTreeMap, VecDeque};
use std::num::NonZeroUsize;

use continuum_flow::dataflow::{Event, Publisher, TopicName};
use continuum_flow::Qos;
use continuum_sage::component::{Bus, Component, Ctx, Key, Taken, Wiring};
use continuum_sage::mind::{Family, MindPart, Says};

use crate::cognition::act_observe::observed::{Observed, Outcome, MIND_OBSERVED};

/// Her progress by area, said on her bus.
pub const MIND_CURIOUS: TopicName = TopicName("mind/curious");

/// Curiosity's appraisal parameters, with their first values: to be learned like the rest of her appraisal (Codex on
/// 5d9a063acc: they belong to this part's policy, never a bare constant).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CuriosityPolicy {
    /// How many decided outcomes (worked or failed) an area keeps: the older half is "earlier", the newer "lately".
    pub window: NonZeroUsize,
    /// An area is new to her for this many of her calls after her first call there.
    pub new_for: u64,
}

impl Default for CuriosityPolicy {
    fn default() -> Self {
        Self { window: NonZeroUsize::MIN.saturating_add(15), new_for: 32 }
    }
}

/// Of `of` decided calls, how many worked.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Tally {
    pub worked: u32,
    pub of: u32,
}

/// One area of her activity: how her calls there went earlier and lately.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AreaProgress {
    pub area: String,
    pub earlier: Tally,
    pub lately: Tally,
    /// Calls she made here, decided or not.
    pub calls: u64,
    /// Whether her first call here was within her last [`CuriosityPolicy::new_for`] calls.
    pub new: bool,
}

/// Every area she has acted in, by name.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Curious {
    pub areas: Vec<AreaProgress>,
}

#[derive(Debug, Default)]
struct Area {
    decided: VecDeque<bool>,
    calls: u64,
    first_at: u64,
}

impl Area {
    fn progress(&self, name: &str, now: u64, new_for: u64) -> AreaProgress {
        let half = self.decided.len() / 2;
        let tally = |outcomes: &mut dyn Iterator<Item = &bool>| {
            outcomes.fold(Tally::default(), |t, worked| Tally { worked: t.worked + u32::from(*worked), of: t.of + 1 })
        };
        AreaProgress {
            area: name.to_owned(),
            earlier: tally(&mut self.decided.iter().take(half)),
            lately: tally(&mut self.decided.iter().skip(half)),
            calls: self.calls,
            new: now.saturating_sub(self.first_at) < new_for,
        }
    }
}

/// An area of her calls: a command namespace (the verb before its first `/`), or a verb with none.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
struct AreaName(String);

impl AreaName {
    fn of(verb: &str) -> Self {
        Self(match verb.split_once('/') {
            Some((namespace, _)) => namespace.to_owned(),
            None => verb.to_owned(),
        })
    }
}

/// Her calls so far, by area: what the part folds.
#[derive(Debug, Default)]
pub struct Progress {
    areas: BTreeMap<AreaName, Area>,
    calls: u64,
    policy: CuriosityPolicy,
}

impl Progress {
    /// Fold one act batch's outcomes.
    pub fn observe(&mut self, observed: &Observed) {
        for call in &observed.calls {
            self.calls += 1;
            let calls = self.calls;
            let area = self.areas.entry(AreaName::of(&call.verb)).or_insert_with(|| Area { first_at: calls, ..Area::default() });
            area.calls += 1;
            let decided = match call.outcome {
                Outcome::Succeeded => Some(true),
                Outcome::Failed => Some(false),
                Outcome::Running | Outcome::Unknown => None,
            };
            if let Some(worked) = decided {
                area.decided.push_back(worked);
                if area.decided.len() > self.policy.window.get() {
                    area.decided.pop_front();
                }
            }
        }
    }

    pub fn curious(&self) -> Curious {
        Curious { areas: self.areas.iter().map(|(name, area)| area.progress(&name.0, self.calls, self.policy.new_for)).collect() }
    }
}

/// The part: her progress so far, and where it says it.
pub struct Curiosity {
    progress: Progress,
    last: Curious,
    said: Publisher<Curious>,
}

impl Curiosity {
    /// Curiosity on her `bus`; refused when another writer holds her progress's topic.
    pub fn new(bus: &Bus) -> Result<Self, Taken> {
        Ok(Self { progress: Progress::default(), last: Curious::default(), said: bus.publisher::<Curious>(MIND_CURIOUS, Key::ONE)? })
    }
}

/// One act batch's outcomes, as heard on `mind/observed`.
pub struct Heard(Event<Observed>);

impl From<Event<Observed>> for Heard {
    fn from(event: Event<Observed>) -> Self {
        Self(event)
    }
}

impl Component for Curiosity {
    type Input = Heard;
    const NAME: &'static str = "curiosity";
    const QOS: Qos = Qos::Utility;

    fn wire(&self, wiring: &mut Wiring<'_, Self>) {
        wiring.hear::<Observed>(MIND_OBSERVED, NonZeroUsize::MIN.saturating_add(15));
    }

    async fn handle(&mut self, Heard(event): Heard, ctx: &mut Ctx<Self>) {
        self.progress.observe(&event.value);
        let next = self.progress.curious();
        if next != self.last {
            self.last = next.clone();
            ctx.publish(&mut self.said, next);
        }
    }
}

impl MindPart for Curiosity {
    const FAMILY: Family = Family::Appraiser;
    const SAYS: &'static [Says] = &[Says::public(MIND_CURIOUS)];
}

fn calls(n: u64) -> String {
    if n == 1 { "1 call".to_owned() } else { format!("{n} calls") }
}

/// Her progress in her own words: the areas where how her calls went has changed, and the areas new to her. What
/// happened, never what to do. `None` while there is nothing to say.
pub fn in_her_words(curious: &Curious) -> Option<String> {
    let mut said = Vec::new();
    for area in &curious.areas {
        let (earlier, lately) = (area.earlier, area.lately);
        if area.new {
            said.push(format!("{} is new to me ({} so far)", area.area, calls(area.calls)));
        } else if earlier.of > 0 && lately.of > 0 && earlier.worked * lately.of != lately.worked * earlier.of {
            said.push(format!("in {}, {} of my last {} calls worked, {} of {} before that", area.area, lately.worked, lately.of, earlier.worked, earlier.of));
        }
    }
    (!said.is_empty()).then(|| format!("Lately: {}.", said.join("; ")))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cognition::act_observe::observed::CallOutcome;

    fn batch(calls: &[(&str, Outcome)]) -> Observed {
        Observed { calls: calls.iter().map(|(verb, outcome)| CallOutcome { verb: (*verb).to_owned(), outcome: *outcome }).collect() }
    }

    // what this catches: a mind that cannot perceive where she is getting better (MIND-BRAINSTORM A4, I). Her code
    // calls fail then work: she reads it as progress in code, earlier against lately; a first web call reads as new;
    // a call still running decides nothing; an area long behind her is no longer new.
    #[test]
    fn she_perceives_where_she_is_improving_and_what_is_new() {
        let mut progress = Progress::default();
        for _ in 0..4 {
            progress.observe(&batch(&[("code/run", Outcome::Failed)]));
        }
        for _ in 0..4 {
            progress.observe(&batch(&[("code/run", Outcome::Succeeded)]));
        }
        progress.observe(&batch(&[("web/search", Outcome::Succeeded), ("code/shell", Outcome::Running)]));
        let curious = progress.curious();
        let code = curious.areas.iter().find(|a| a.area == "code").expect("code is an area");
        assert_eq!((code.earlier, code.lately), (Tally { worked: 0, of: 4 }, Tally { worked: 4, of: 4 }), "the running call decides nothing");
        assert_eq!(code.calls, 9);
        let words = in_her_words(&curious).expect("something to say");
        assert!(words.contains("web is new to me (1 call so far)"), "{words}");
        for _ in 0..CuriosityPolicy::default().new_for {
            progress.observe(&batch(&[("code/read", Outcome::Succeeded)]));
        }
        let curious = progress.curious();
        assert!(!curious.areas.iter().find(|a| a.area == "web").expect("web stays an area").new, "no longer new");
        assert_eq!(in_her_words(&Curious::default()), None, "nothing yet: nothing said");
    }
}
