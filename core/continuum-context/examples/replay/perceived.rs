//! `--perceived <seeds>`: the one-history simulator (THE-WHOLE-MIND.md §7, "One history"). Each seed is a random
//! world: her acts in three activities (one her private room), their results landing late, long jobs, other minds'
//! elements caused by things she may not have perceived yet, delivered with random delays, duplicates and crashes.
//! It drives `continuum_context::perceived` (the code the live record uses) and checks every invariant after every
//! step. A failing seed is a scenario: rerun it alone with `--perceived-seed <n>`.

use std::collections::{BTreeMap, HashMap, HashSet};

use continuum_context::cause::{Cause, ElementId, Origin};
use continuum_context::perceived::order::causes_first;
use continuum_context::perceived::record::Sealed;
use continuum_context::perceived::{Activity, Arrival, Link, Perceived, Reader, Visibility};

/// xorshift64*: seeded, so a seed is a scenario.
struct Rng(u64);

impl Rng {
    fn new(seed: u64) -> Self {
        Self(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1)
    }
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }
    fn below(&mut self, n: u64) -> u64 {
        self.next() % n.max(1)
    }
    fn chance(&mut self, permille: u64) -> bool {
        self.below(1000) < permille
    }
}

const ACTIVITIES: u128 = 3;
const PRIVATE: u128 = 2;
const TICKS: u64 = 400;

/// What one seed's run saw.
#[derive(Debug, Default, Clone, Copy)]
pub struct Run {
    pub elements: usize,
    pub steps: u64,
    pub crashes: u32,
    pub redeliveries: u32,
    pub late_causes: usize,
}

/// A broken invariant: which, and where.
#[derive(Debug)]
pub struct Broken {
    pub seed: u64,
    pub tick: u64,
    pub invariant: &'static str,
    pub detail: String,
}

impl std::fmt::Display for Broken {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "seed {} tick {}: {} ({})", self.seed, self.tick, self.invariant, self.detail)
    }
}

fn broken(seed: u64, tick: u64, invariant: &'static str, detail: String) -> Broken {
    Broken { seed, tick, invariant, detail }
}

pub fn run(seed: u64) -> Result<Run, Broken> {
    let mut rng = Rng::new(seed);
    let mut history = Perceived::new();
    let mut records: Vec<Vec<u8>> = Vec::new();
    let mut produced: BTreeMap<ElementId, Arrival> = BTreeMap::new();
    let mut deliveries: Vec<(u64, ElementId)> = Vec::new();
    let mut last_act: HashMap<u128, ElementId> = HashMap::new();
    let mut offered_in: BTreeMap<ElementId, u64> = BTreeMap::new();
    let mut next_id: u128 = 1;
    let mut run = Run::default();
    let mut said = 0u64;

    for tick in 0..TICKS {
        said += 1 + rng.below(3);
        // Other minds and the world: caused by anything produced so far, perceived or not.
        if rng.chance(250) {
            let activity = rng.below(2) as u128;
            let cause = match produced.len() {
                0 => Cause::Root(Origin::External),
                n if rng.chance(600) => {
                    let pick = rng.below(n as u64) as usize;
                    Cause::Of(*produced.keys().nth(pick).ok_or_else(|| broken(seed, tick, "sim", "pick".into()))?)
                }
                _ => Cause::Root(Origin::External),
            };
            let waits_on = match produced.len() {
                n if n > 0 && rng.chance(150) => produced.keys().nth(rng.below(n as u64) as usize).copied(),
                _ => None,
            };
            let id = ElementId::from_u128(next_id);
            next_id += 1;
            let arrival = element(id, cause, waits_on, activity, said);
            schedule(&mut deliveries, &mut rng, tick, id, 30);
            produced.insert(id, arrival);
        }
        // Deliver what is due; a delivery may come twice.
        let due: Vec<ElementId> = take_due(&mut deliveries, tick);
        for id in due {
            if let Some(arrival) = produced.get(&id) {
                if let continuum_context::perceived::Offered::New = history.offer(arrival.clone()) {
                    offered_in.insert(id, history_steps(&records));
                } else {
                    run.redeliveries += 1;
                }
                if rng.chance(80) {
                    schedule(&mut deliveries, &mut rng, tick, id, 40);
                }
            }
        }
        // Her step ends: maybe with an act, whose result (or a long job's) lands later.
        if rng.chance(200) {
            let pending: Vec<Arrival> = pending_of(&offered_in, &produced, &records);
            let act = if rng.chance(700) {
                let activity = rng.below(ACTIVITIES as u64) as u128;
                let cause = match last_act.get(&activity) {
                    Some(previous) => Cause::Of(*previous),
                    None => Cause::Root(Origin::ActivityStart),
                };
                let id = ElementId::from_u128(next_id);
                next_id += 1;
                let act = element(id, cause, None, activity, said);
                produced.insert(id, act.clone());
                last_act.insert(activity, id);
                let result = ElementId::from_u128(next_id);
                next_id += 1;
                produced.insert(result, element(result, Cause::Of(id), None, activity, said + 1));
                let long = if rng.chance(150) { 150 } else { 20 };
                schedule(&mut deliveries, &mut rng, tick, result, long);
                Some(act)
            } else {
                None
            };
            let act_id = act.as_ref().map(|act| act.id);
            check_permutation(seed, tick, &pending, &mut rng)?;
            let before = history.entries().to_vec();
            let step = history_steps(&records);
            let sealed = history.seal(act);
            records.push(sealed.encode());
            run.steps += 1;
            check_step(seed, tick, &history, &before, step, act_id, &offered_in)?;
        }
        // A crash: what was pending is gone; the source redelivers everything not in her history.
        if rng.chance(8) {
            run.crashes += 1;
            history = Perceived::restore(records.iter().map(Vec::as_slice))
                .map_err(|corrupt| broken(seed, tick, "recovery", format!("{corrupt:?}")))?;
            offered_in.retain(|id, _| history.position_of(*id).is_some());
            for (id, _) in produced.iter() {
                if history.position_of(*id).is_none() && !deliveries.iter().any(|(_, due)| due == id) {
                    deliveries.push((tick + 1 + rng.below(5), *id));
                }
            }
        }
    }
    // Drain: deliver everything, then seal.
    for (_, id) in std::mem::take(&mut deliveries) {
        if let Some(arrival) = produced.get(&id) {
            history.offer(arrival.clone());
        }
    }
    records.push(history.seal(None).encode());
    check_end(seed, &history, &records, &produced)?;
    run.elements = history.entries().len();
    run.late_causes = history.entries().iter().filter(|entry| matches!(entry.cause, Link::Ahead(_))).count();
    Ok(run)
}

fn element(id: ElementId, cause: Cause, waits_on: Option<ElementId>, activity: u128, said_ms: u64) -> Arrival {
    let visibility = if activity == PRIVATE { Visibility::Private } else { Visibility::Shared };
    Arrival {
        id,
        cause,
        waits_on,
        activity: Activity::from_u128(activity),
        said_ms,
        visibility,
        body: id.key().into_bytes().into_boxed_slice(),
    }
}

fn schedule(deliveries: &mut Vec<(u64, ElementId)>, rng: &mut Rng, tick: u64, id: ElementId, spread: u64) {
    deliveries.push((tick + rng.below(spread), id));
}

fn take_due(deliveries: &mut Vec<(u64, ElementId)>, tick: u64) -> Vec<ElementId> {
    let (due, later): (Vec<_>, Vec<_>) = std::mem::take(deliveries).into_iter().partition(|(at, _)| *at <= tick);
    *deliveries = later;
    due.into_iter().map(|(_, id)| id).collect()
}

fn history_steps(records: &[Vec<u8>]) -> u64 {
    records.len() as u64
}

fn pending_of(
    offered_in: &BTreeMap<ElementId, u64>,
    produced: &BTreeMap<ElementId, Arrival>,
    records: &[Vec<u8>],
) -> Vec<Arrival> {
    let step = history_steps(records);
    offered_in.iter().filter(|(_, at)| **at == step).filter_map(|(id, _)| produced.get(id).cloned()).collect()
}

/// The batch's order is a function of the batch as a set.
fn check_permutation(seed: u64, tick: u64, pending: &[Arrival], rng: &mut Rng) -> Result<(), Broken> {
    let ids = |batch: Vec<Arrival>| causes_first(batch).into_iter().map(|a| a.id).collect::<Vec<_>>();
    let mut shuffled = pending.to_vec();
    for i in (1..shuffled.len()).rev() {
        shuffled.swap(i, rng.below(i as u64 + 1) as usize);
    }
    let (a, b) = (ids(pending.to_vec()), ids(shuffled));
    if a != b {
        return Err(broken(seed, tick, "batch order is a function of the set", format!("{a:?} vs {b:?}")));
    }
    Ok(())
}

fn check_step(
    seed: u64,
    tick: u64,
    history: &Perceived,
    before: &[continuum_context::perceived::Entry],
    step: u64,
    act: Option<ElementId>,
    offered_in: &BTreeMap<ElementId, u64>,
) -> Result<(), Broken> {
    let entries = history.entries();
    if entries.len() < before.len() || entries[..before.len()] != *before {
        return Err(broken(seed, tick, "history only appends", format!("{} -> {}", before.len(), entries.len())));
    }
    let sealed = &entries[before.len()..];
    if let (Some(act), Some(first)) = (act, sealed.first()) {
        if first.arrival.id != act {
            return Err(broken(seed, tick, "her act seals first", format!("{:?}", first.arrival.id)));
        }
    }
    for (offset, entry) in sealed.iter().enumerate() {
        let position = before.len() + offset;
        if Some(entry.arrival.id) != act && offered_in.get(&entry.arrival.id) != Some(&step) {
            return Err(broken(seed, tick, "sealed in the step it was perceived", entry.arrival.id.key()));
        }
        for link in std::iter::once(entry.cause).chain(entry.waits_on) {
            match link {
                Link::Held(held) if held.as_u32() as usize >= position => {
                    return Err(broken(seed, tick, "a cause stands before its effect", entry.arrival.id.key()))
                }
                Link::Ahead(id) if history.position_of(id).is_some_and(|p| p.as_u32() as usize <= position) => {
                    return Err(broken(seed, tick, "an open link names what was not yet held", id.key()))
                }
                _ => {}
            }
        }
    }
    Ok(())
}

fn check_end(
    seed: u64,
    history: &Perceived,
    records: &[Vec<u8>],
    produced: &BTreeMap<ElementId, Arrival>,
) -> Result<(), Broken> {
    let held: HashSet<ElementId> = history.entries().iter().map(|entry| entry.arrival.id).collect();
    if held.len() != history.entries().len() || held.len() != produced.len() {
        return Err(broken(seed, TICKS, "every element once", format!("{} held, {} produced", held.len(), produced.len())));
    }
    let restored = Perceived::restore(records.iter().map(Vec::as_slice))
        .map_err(|corrupt| broken(seed, TICKS, "the record restores", format!("{corrupt:?}")))?;
    if restored.entries() != history.entries() {
        return Err(broken(seed, TICKS, "the record is the history", String::new()));
    }
    for record in records {
        let sealed = Sealed::decode(record).map_err(|c| broken(seed, TICKS, "the record decodes", format!("{c:?}")))?;
        if sealed.encode() != *record {
            return Err(broken(seed, TICKS, "the record round-trips", format!("step {}", sealed.step.as_u64())));
        }
    }
    for entry in history.entries() {
        for answered in &entry.answers {
            let earlier = &history.entries()[answered.as_u32() as usize];
            let waited = std::iter::once(earlier.cause).chain(earlier.waits_on).any(|link| link == Link::Ahead(entry.arrival.id));
            if !waited {
                return Err(broken(seed, TICKS, "an answer names what waited for it", entry.arrival.id.key()));
            }
        }
    }
    for activity in 0..ACTIVITIES {
        let activity = Activity::from_u128(activity);
        let mut last = None;
        for reader in [Reader::Owner, Reader::Other] {
            for shown in history.view(activity, reader) {
                if last.is_some_and(|l| l >= shown.position) && reader == Reader::Owner {
                    return Err(broken(seed, TICKS, "a view is in her history's order", String::new()));
                }
                if reader == Reader::Owner {
                    last = Some(shown.position);
                }
                if reader == Reader::Other && shown.entry.arrival.visibility == Visibility::Private && shown.body.is_some() {
                    return Err(broken(seed, TICKS, "private content stays hers", shown.entry.arrival.id.key()));
                }
            }
        }
        let count = history.entries().iter().filter(|entry| entry.arrival.activity == activity).count();
        if history.view(activity, Reader::Owner).count() != count {
            return Err(broken(seed, TICKS, "a view holds its whole activity", String::new()));
        }
    }
    Ok(())
}

pub fn main(args: Vec<String>) -> Result<(), Box<dyn std::error::Error>> {
    let mut seeds = 0..1000u64;
    let mut args = args.into_iter();
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--seeds" => seeds = 0..args.next().ok_or("--seeds needs a count")?.parse()?,
            "--seed" => {
                let seed: u64 = args.next().ok_or("--seed needs a number")?.parse()?;
                seeds = seed..seed + 1;
            }
            other => return Err(format!("--perceived does not take {other}").into()),
        }
    }
    let mut total = Run::default();
    let count = seeds.end - seeds.start;
    for seed in seeds {
        match run(seed) {
            Ok(run) => {
                total.elements += run.elements;
                total.steps += run.steps;
                total.crashes += run.crashes;
                total.redeliveries += run.redeliveries;
                total.late_causes += run.late_causes;
            }
            Err(broken) => return Err(broken.to_string().into()),
        }
    }
    println!(
        "perceived: {count} seeds held every invariant: {} elements, {} steps, {} crashes, {} redeliveries, {} late causes",
        total.elements, total.steps, total.crashes, total.redeliveries, total.late_causes
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    // what this catches: any seeded world (delays, duplicates, crashes, late causes, a private room) that breaks an
    // invariant of one history; a failure names its seed, which reruns alone with `--perceived --seed <n>`.
    #[test]
    fn a_thousand_worlds_hold_every_invariant() {
        for seed in 0..1000 {
            if let Err(broken) = super::run(seed) {
                panic!("{broken}");
            }
        }
    }
}
