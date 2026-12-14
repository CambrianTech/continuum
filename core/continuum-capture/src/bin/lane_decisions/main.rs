//! The lane's recorded decisions, read back from this node's decision log (docs/architecture/SELECTION.md; Joel,
//! 2026-11-29: "iterate on real runs"). For every sealed window: how many decisions, how many pending at its cutoff,
//! and each outcome that broke the lane's wait bound with what the lane saw when it issued it (every ready mind's wait,
//! deadline, step and switch-in cost) and what it chose. `--all` prints every decision, not only the violations.

use std::time::Duration;

mod first_step;
mod fits;
mod world;
mod sim;

use continuum_capture::decision_frames::{RecordedIssue, RecordedVerdict, RecordedWindow, LANE_OWNER};
use continuum_persona_engine::persona::PersonaId;
use continuum_sage::decide::capture::{at_cutoff, Standing};
use continuum_sage::decide::cases::lane::{Action, Mind, Outcome, Situation};
use continuum_sage::decide::{Basis, Known, Measured};

type Window = RecordedWindow<Situation<PersonaId>, Action, Outcome>;

/// The value after `name` on the command line.
fn flag(name: &str) -> Option<String> {
    let args: Vec<String> = std::env::args().collect();
    args.iter().position(|arg| arg == name).and_then(|i| args.get(i + 1).cloned())
}

fn ms(d: Duration) -> String {
    format!("{:.0}", d.as_secs_f64() * 1_000.0)
}

/// A cost with whose it is: hers bare, else the Core's or the initial named.
fn known<T: Copy>(k: Known<T>, show: fn(T) -> String) -> String {
    let whose = match k.basis() {
        Basis::Hers => "",
        Basis::Core => " (core)",
        Basis::Initial => " (initial)",
    };
    format!("{}{whose}", show(k.value()))
}

fn micros(d: Duration) -> String {
    format!("{:.0}", d.as_secs_f64() * 1_000_000.0)
}

fn mind(role: &str, m: &Mind<PersonaId>) -> String {
    let deadline = m.deadline.map_or("bg".to_owned(), ms);
    let phase = match m.phase {
        continuum_sage::decide::cases::lane::Phase::Prefill { remaining, at } => format!("prefill {remaining} at {at}"),
        continuum_sage::decide::cases::lane::Phase::Decode => "decode".to_owned(),
    };
    let id = m.mind.0.to_string();
    let remaining = known(m.remaining, |left| left.to_string());
    let unserved = match m.unserved {
        Measured::Value(frames) => format!("{frames} frames unserved"),
        Measured::Unmeasured => "never stepped".to_owned(),
    };
    format!("    {role} {} waited {} of {} ms ({unserved}), step {} us/token + {} ms fixed, switch-in {} ms, {phase}, {remaining} left", id, ms(m.waited), deadline, known(m.step, micros), known(m.overhead, ms), known(m.switch_in, ms))
}

fn verdict(v: &RecordedVerdict<Action>) -> String {
    match v {
        RecordedVerdict::Chosen { action, .. } => format!("chose {action:?}"),
        RecordedVerdict::Forced(action) => format!("forced {action:?}"),
        RecordedVerdict::Refused { action, index } => format!("refused index {index}, took {action:?}"),
        RecordedVerdict::Deferred(why) => format!("deferred: {}", why.condition),
        RecordedVerdict::Vacant => "vacant".to_owned(),
    }
}

fn describe(issue: &RecordedIssue<Situation<PersonaId>, Action>, outcome: &Outcome) -> String {
    let mut lines = vec![format!(
        "  decision {}/{} by {}: {} -> {} tokens, {}, engine {} ms, switching {} ms, background {}",
        issue.run,
        issue.decision,
        issue.policy.name,
        verdict(&issue.verdict),
        match outcome.tokens {
            Measured::Value(tokens) => tokens.to_string(),
            Measured::Unmeasured => "?".to_owned(),
        },
        match outcome.waited {
            continuum_sage::decide::cases::lane::Waited::Nobody => "no bounded mind waited".to_owned(),
            continuum_sage::decide::cases::lane::Waited::Bounded { wait, bound } => format!("worst wait {} of {} ms", ms(wait), ms(bound)),
        },
        ms(outcome.engine),
        ms(outcome.switching),
        if issue.situation.background_owed { "owed" } else { "not owed" }
    )];
    lines.extend(issue.situation.running.iter().map(|m| mind("running", m)));
    lines.extend(issue.situation.ready.iter().map(|m| mind("ready  ", m)));
    lines.join("\n")
}

fn summarize(window: &Window, all: bool) {
    let standings = at_cutoff(window.events.iter().map(|(at, event)| (*at, event)), window.cutoff());
    let (mut closed, mut pending, mut carried, mut broke) = (0, 0, 0, Vec::new());
    let (mut moved, mut minds) = (0u64, std::collections::BTreeSet::new());
    for (_, standing) in &standings {
        match standing {
            Standing::Terminal(issue, outcome) => {
                if let Measured::Value(tokens) = outcome.tokens {
                    moved += tokens;
                }
                minds.extend(issue.situation.running.iter().chain(issue.situation.ready.iter()).map(|m| m.mind));
                closed += 1;
                if all || outcome.waited.overrun().is_some() {
                    broke.push(describe(issue, outcome));
                }
            }
            Standing::Pending(_) => pending += 1,
            Standing::CarriedIn(_) => carried += 1,
        }
    }
    let violations = standings.iter().filter(|(_, s)| matches!(s, Standing::Terminal(_, o) if o.waited.overrun().is_some())).count();
    println!(
        "window {} [{}s, {}s) replayable={} dropped={}: {} closed, {} pending at cutoff, {} carried in, {} broke the wait bound; workload {} tokens moved, {} minds",
        window.head.index,
        window.head.from.as_secs(),
        window.head.to.as_secs(),
        window.replayable(),
        window.head.dropped,
        closed,
        pending,
        carried,
        violations,
        moved,
        minds.len()
    );
    for line in broke {
        println!("{line}");
    }
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let all = std::env::args().any(|arg| arg == "--all");
    let pricing = std::env::args().any(|arg| arg == "--model");
    let class = continuum_capture::capture::decision_class_offline()?;
    if std::env::args().any(|arg| arg == "--simulate") {
        return simulate(&class);
    }
    if std::env::args().any(|arg| arg == "--chunk") {
        return race(&class);
    }
    if std::env::args().any(|arg| arg == "--world") {
        // one core run (a session): its turns' think times are only meaningful within it; `--session <id>` names it (as
        // `--sessions` lists them), else the busiest by events
        let recording = continuum_capture::decision_frames::read_packed::<continuum_sage::decide::cases::lane::Lane<PersonaId>>(&class, LANE_OWNER)?;
        let named = flag("--session").map(|id| u64::from_str_radix(&id, 16)).transpose()?;
        let events = |s: &continuum_capture::decision_frames::Session<_, _, _>| s.windows.iter().map(|w| w.events.len()).sum::<usize>() + s.unsealed.len();
        if std::env::args().any(|arg| arg == "--sessions") {
            for s in &recording.sessions {
                let span = s.windows.last().map_or(Duration::ZERO, |w| w.head.to);
                println!("session {:016x}: {} windows, {} s, {} events", s.id, s.windows.len(), span.as_secs(), events(s));
            }
            return Ok(());
        }
        let session = match named {
            Some(id) => recording.sessions.iter().find(|s| s.id == id),
            None => recording.sessions.iter().max_by_key(|s| events(s)),
        };
        let Some(session) = session else { return Ok(()) };
        let open = session.unsealed.last().map(|(last, _)| RecordedWindow { head: continuum_capture::decision_frames::WindowHead { session: session.id, index: session.windows.len() as u64, from: session.windows.last().map_or(Duration::ZERO, |w| w.head.to), to: last.since_origin() + Duration::from_nanos(1), dropped: 0 }, events: session.unsealed.clone() });
        // `--from <s> --to <s>`: the windows within those seconds of the session's origin (whole windows; the grid is the
        // session's own)
        let from = flag("--from").map(|s| s.parse::<u64>()).transpose()?.map_or(Duration::ZERO, Duration::from_secs); // map_or: no --from is the session's start
        let to = flag("--to").map(|s| s.parse::<u64>()).transpose()?.map_or(Duration::MAX, Duration::from_secs); // map_or: no --to is its end
        let windows: Vec<&Window> = session.windows.iter().chain(open.iter()).filter(|w| w.head.from >= from && w.head.to <= to).collect();
        let span = windows.last().map_or(Duration::ZERO, |w| w.head.to).saturating_sub(windows.first().map_or(Duration::ZERO, |w| w.head.from));
        println!("session {:016x}: {} windows over {} s", session.id, windows.len(), span.as_secs());
        let Some(costs) = fits::switch_cost(&windows) else { return Ok(()) };
        world::replay(&windows, costs, span);
        return Ok(());
    }
    if std::env::args().any(|arg| arg == "--fits") {
        let recording = continuum_capture::decision_frames::read_packed::<continuum_sage::decide::cases::lane::Lane<PersonaId>>(&class, LANE_OWNER)?;
        let opens: Vec<Option<Window>> = recording.sessions.iter().map(|session| session.unsealed.last().map(|(last, _)| RecordedWindow { head: continuum_capture::decision_frames::WindowHead { session: session.id, index: session.windows.len() as u64, from: session.windows.last().map_or(Duration::ZERO, |w| w.head.to), to: last.since_origin() + Duration::from_nanos(1), dropped: 0 }, events: session.unsealed.clone() })).collect();
        let windows: Vec<&Window> = recording.sessions.iter().zip(&opens).flat_map(|(session, open)| session.windows.iter().chain(open.iter())).collect();
        if std::env::args().any(|arg| arg == "--shape") {
            fits::shape(&windows);
            return Ok(());
        }
        fits::run(&windows);
        fits::gaps(&windows);
        if fits::switch_cost(&windows).is_none() {
            println!("  switch cost: no recorded switch to fit");
        }
        return Ok(());
    }
    let recording = continuum_capture::decision_frames::read_packed::<continuum_sage::decide::cases::lane::Lane<PersonaId>>(&class, LANE_OWNER)?;
    for session in &recording.sessions {
        println!("session {:016x}: {} sealed windows, {} events unsealed", session.id, session.windows.len(), session.unsealed.len());
        if std::env::args().any(|arg| arg == "--open") {
            if let Some((last, _)) = session.unsealed.last() {
                let to = last.since_origin();
                let open = RecordedWindow { head: continuum_capture::decision_frames::WindowHead { session: session.id, index: session.windows.len() as u64, from: session.windows.last().map_or(Duration::ZERO, |w| w.head.to), to, dropped: 0 }, events: session.unsealed.clone() };
                println!("(the open window, to its last event; not sealed: its loss is not yet counted)");
                summarize(&open, all);
            }
        }
        if std::env::args().any(|arg| arg == "--speed") {
            let open = session.unsealed.last().map(|(last, _)| RecordedWindow { head: continuum_capture::decision_frames::WindowHead { session: session.id, index: session.windows.len() as u64, from: session.windows.last().map_or(Duration::ZERO, |w| w.head.to), to: last.since_origin() + Duration::from_nanos(1), dropped: 0 }, events: session.unsealed.clone() });
            let all_windows: Vec<&Window> = session.windows.iter().chain(open.iter()).collect();
            speed(&all_windows);
            continue;
        }
        if pricing {
            let open = session.unsealed.last().map(|(last, _)| RecordedWindow { head: continuum_capture::decision_frames::WindowHead { session: session.id, index: session.windows.len() as u64, from: session.windows.last().map_or(Duration::ZERO, |w| w.head.to), to: last.since_origin() + Duration::from_nanos(1), dropped: 0 }, events: session.unsealed.clone() });
            let all_windows: Vec<&Window> = session.windows.iter().chain(open.iter()).collect();
            model(&all_windows);
            continue;
        }
        for window in &session.windows {
            summarize(window, all);
        }
    }
    Ok(())
}

/// The step a decision took, and the mind it stepped: Continue steps the running mind, Switch(slot) the ready mind in
/// that slot; a batch or idle has no one mind's step to price.
pub(crate) fn stepped<'s>(issue: &'s RecordedIssue<Situation<PersonaId>, Action>) -> Option<&'s Mind<PersonaId>> {
    let action = match &issue.verdict {
        RecordedVerdict::Chosen { action, .. } | RecordedVerdict::Forced(action) | RecordedVerdict::Refused { action, .. } => *action,
        RecordedVerdict::Deferred(_) | RecordedVerdict::Vacant => return None,
    };
    match action {
        Action::Continue => issue.situation.running.as_ref(),
        Action::Switch(slot) => issue.situation.ready.get(usize::from(slot)),
        Action::Batch(_) | Action::Idle => None,
    }
}

/// How well the lane's step model (fixed part + tokens x time a token, as the stepped mind's record held them at issue)
/// predicted each prefill step's engine time, by her KV depth: the error a chunk sized to a bound must leave room for.
pub fn model(windows: &[&Window]) {
    // (depth bucket of 100 MB, or none when unmeasured; actual / predicted)
    let mut ratios: Vec<(Option<u64>, f64)> = Vec::new();
    let mut skipped = [0u64; 4]; // [prefill unpriced, not prefill, depth unmeasured, fixed part unmeasured]
    for window in windows {
        for (_, standing) in at_cutoff(window.events.iter().map(|(at, event)| (*at, event)), window.cutoff()) {
            let Standing::Terminal(issue, outcome) = standing else { continue };
            let Some(mind) = stepped(issue) else { continue };
            let (continuum_sage::decide::cases::lane::Phase::Prefill { .. }, Some(per_token), Measured::Value(tokens)) = (mind.phase, mind.step.measured(), outcome.tokens) else {
                skipped[usize::from(!matches!(mind.phase, continuum_sage::decide::cases::lane::Phase::Prefill { .. }))] += 1;
                continue;
            };
            let depth = match mind.kv_bytes {
                Measured::Value(kv) => Some(kv / 100_000_000),
                Measured::Unmeasured => {
                    skipped[2] += 1;
                    None
                }
            };
            let Some(fixed) = mind.overhead.measured() else {
                skipped[3] += 1;
                continue;
            };
            let predicted = fixed + per_token.mul_f64(tokens as f64);
            if predicted.is_zero() {
                continue;
            }
            ratios.push((depth, outcome.engine.saturating_sub(outcome.switching).as_secs_f64() / predicted.as_secs_f64())); // a switch's time is not the step's
        }
    }
    coverage(&ratios);
    println!("prefill steps priced at issue, actual / predicted engine time, by KV depth (skipped: {} prefill unpriced, {} not prefill, {} with no measured fixed part; {} with depth unmeasured, bucketed apart):", skipped[0], skipped[1], skipped[3], skipped[2]);
    let mut buckets: Vec<Option<u64>> = ratios.iter().map(|(b, _)| *b).collect();
    buckets.sort_unstable();
    buckets.dedup();
    for bucket in buckets {
        let mut r: Vec<f64> = ratios.iter().filter(|(b, _)| *b == bucket).map(|(_, r)| *r).collect();
        r.sort_by(f64::total_cmp);
        let q = |p: f64| r[((r.len() as f64 * p) as usize).min(r.len() - 1)];
        let depth = bucket.map_or("unmeasured".to_owned(), |b| format!("{}-{} MB", b * 100, b * 100 + 100));
        println!("  KV {depth:>12}: {:>4} steps, ratio p50 {:.2} p90 {:.2} p95 {:.2} max {:.2}", r.len(), q(0.5), q(0.9), q(0.95), r[r.len() - 1]);
    }
}

/// Chronological held-out coverage of a quantile reserve (Codex, 2026-11-29): for each priced step in the order the
/// lane took them, `q` is the 95th percentile of the actual / predicted ratios of the steps completed before it (a
/// window of the last `n`), and the step is covered when its own ratio is at most `q`. A step before the window holds
/// `n` is cold. A chunk sized to `room / q` uses `1 / q` of the room: the mean of that is what the reserve costs.
fn coverage(ratios: &[(Option<u64>, f64)]) {
    use continuum_sage::decide::{Fraction, Window};
    let Some(p95) = Fraction::of(0.95) else { return };
    println!("a p95 reserve learned from earlier steps only, tested on each next step ({} steps):", ratios.len());
    if ratios.is_empty() {
        return;
    }
    let today = ratios.iter().filter(|(_, ratio)| *ratio <= 1.0).count();
    println!("  today (no reserve): {:.1}% covered; a chunk uses 100% of the room", 100.0 * today as f64 / ratios.len() as f64);
    for (n, warm_from) in [(256usize, 64usize), (256, 128)] {
        let Some(capacity) = std::num::NonZeroUsize::new(n) else { continue };
        let mut window = Window::new(capacity);
        let (mut covered, mut warm, mut used) = (0usize, 0usize, 0.0f64);
        for (seen, &(_, ratio)) in ratios.iter().enumerate() {
            if let (Measured::Value(q), true) = (window.quantile(p95), seen >= warm_from) {
                warm += 1;
                covered += usize::from(ratio <= q);
                used += 1.0 / q;
            }
            window.observe(ratio);
        }
        if warm == 0 {
            continue;
        }
        println!("  last {n} from {warm_from} samples: {warm_from:>4} cold; of {warm:>4} warm, {:.1}% covered; a chunk uses {:.0}% of the room on average", 100.0 * covered as f64 / warm as f64, 100.0 * used / warm as f64);
    }
    for n in [16usize, 32, 64, 128, 256] {
        let Some(capacity) = std::num::NonZeroUsize::new(n) else { continue };
        let mut window = Window::new(capacity);
        let (mut cold, mut covered, mut warm, mut used) = (0usize, 0usize, 0usize, 0.0f64);
        for (seen, &(_, ratio)) in ratios.iter().enumerate() {
            match window.quantile(p95) {
                Measured::Value(q) if seen >= n => {
                    warm += 1;
                    covered += usize::from(ratio <= q);
                    used += 1.0 / q;
                }
                Measured::Value(_) | Measured::Unmeasured => cold += 1,
            }
            window.observe(ratio);
        }
        if warm == 0 {
            println!("  last {n:>3}: {cold} cold, none warm yet");
            continue;
        }
        println!("  last {n:>3}: {cold:>4} cold; of {warm:>4} warm, {:.1}% covered; a chunk uses {:.0}% of the room on average", 100.0 * covered as f64 / warm as f64, 100.0 * used / warm as f64);
    }
}

/// The chunk race read back: for each window, each arm's steps, how many overran the room they were sized for, the share
/// of the room they used, and the tokens they moved.
fn race(class: &continuum_kernel::system_resources::disk_reporters::ClassWriter) -> Result<(), Box<dyn std::error::Error>> {
    use continuum_capture::decision_frames::CHUNK_OWNER;
    use continuum_sage::decide::cases::chunk;
    let recording = continuum_capture::decision_frames::read_packed::<chunk::Chunk>(class, CHUNK_OWNER)?;
    for session in &recording.sessions {
        println!("chunk race, session {:016x}: {} sealed windows, {} events unsealed", session.id, session.windows.len(), session.unsealed.len());
        let open = session.unsealed.last().map(|(last, _)| RecordedWindow { head: continuum_capture::decision_frames::WindowHead { session: session.id, index: session.windows.len() as u64, from: session.windows.last().map_or(Duration::ZERO, |w| w.head.to), to: last.since_origin() + Duration::from_nanos(1), dropped: 0 }, events: session.unsealed.clone() });
        // the last decision the incumbent chose in this session: the race ran through it
        let last_raced = session.windows.iter().flat_map(|w| w.events.iter()).chain(session.unsealed.iter()).filter_map(|(_, event)| match event {
            continuum_capture::decision_frames::RecordedEvent::Issued(issue) if issue.policy.name == "baseline" && matches!(issue.verdict, RecordedVerdict::Chosen { .. }) => Some(issue.decision),
            _ => None,
        }).max().unwrap_or(0); // unwrap_or: no race yet, so every decision is cold or promoted
        for (window, sealed) in session.windows.iter().map(|w| (w, true)).chain(open.iter().map(|w| (w, false))) {
            // per period and arm (Codex: the periods have different assignment probabilities): cold (the incumbent forced
            // before the calibration warmed), racing (both arms assigned, through the last decision the incumbent chose in
            // this session), promoted (after it); each (steps, overran, room used, tokens, engine seconds)
            let mut arms: std::collections::BTreeMap<(&str, &str), (u64, u64, f64, u64, f64)> = std::collections::BTreeMap::new();
            for (_, standing) in at_cutoff(window.events.iter().map(|(at, event)| (*at, event)), window.cutoff()) {
                let Standing::Terminal(issue, outcome) = standing else { continue };
                let period = match (&issue.verdict, issue.decision <= last_raced) {
                    (RecordedVerdict::Forced(_), _) => "1 cold",
                    (_, true) => "2 racing",
                    (_, false) => "3 promoted",
                };
                let arm = arms.entry((period, issue.policy.name.as_str())).or_default();
                arm.0 += 1;
                arm.1 += u64::from(outcome.took > outcome.room);
                arm.2 += (outcome.took.as_secs_f64() / outcome.room.as_secs_f64()).min(1.0);
                arm.3 += outcome.moved;
                arm.4 += outcome.took.as_secs_f64();
            }
            println!("  window {} [{}s, {}s){}:", window.head.index, window.head.from.as_secs(), window.head.to.as_secs(), if sealed { "" } else { " (open)" });
            for ((period, name), (steps, overran, used, tokens, engine)) in arms {
                println!("    {period:>10} {name:>10}: {steps:>5} chunks, {overran:>4} overran their room ({:.1}%), {:.0}% of the room used, {tokens} tokens, {:.0} tokens per engine-second", 100.0 * overran as f64 / steps as f64, 100.0 * used / steps as f64, tokens as f64 / engine);
            }
        }
    }
    Ok(())
}

/// The chunk race over every recorded lane step (sim.rs): the live algorithms, then the calibrated sizing under other
/// calibrations, so a margin rule is compared in seconds before any live trial.
fn simulate(class: &continuum_kernel::system_resources::disk_reporters::ClassWriter) -> Result<(), Box<dyn std::error::Error>> {
    use continuum_sage::decide::cases::chunk;
    use continuum_sage::decide::{CalibrationParams, Fraction};
    let recording = continuum_capture::decision_frames::read_packed::<continuum_sage::decide::cases::lane::Lane<PersonaId>>(class, LANE_OWNER)?;
    let mut steps = Vec::new();
    let mut most = 1;
    for session in &recording.sessions {
        let open = session.unsealed.last().map(|(last, _)| RecordedWindow { head: continuum_capture::decision_frames::WindowHead { session: session.id, index: session.windows.len() as u64, from: session.windows.last().map_or(Duration::ZERO, |w| w.head.to), to: last.since_origin() + Duration::from_nanos(1), dropped: 0 }, events: session.unsealed.clone() });
        let windows: Vec<&Window> = session.windows.iter().chain(open.iter()).collect();
        let (session_steps, session_most) = sim::steps(&windows);
        steps.extend(session_steps);
        most = most.max(session_most);
    }
    for algorithm in ["baseline", chunk::CALIBRATED, chunk::RACE] {
        sim::run(&steps, most, algorithm, chunk::CALIBRATION)?;
    }
    let n = |v| std::num::NonZeroUsize::new(v).ok_or(sim::Refused::NoSamples);
    for (retains, warm_from, coverage) in [(256, 64, 0.90), (256, 64, 0.99), (64, 32, 0.95), (1024, 64, 0.95)] {
        let params = CalibrationParams { retains: n(retains)?, warm_from: n(warm_from)?, coverage: Fraction::of(coverage).ok_or(sim::Refused::NotAFraction(coverage))? };
        sim::run(&steps, most, chunk::CALIBRATED, params)?;
    }
    Ok(())
}

/// What the Core served, by window (`--speed`): its decode and prefill rates (tokens a second of engine time in each),
/// and each mind's own tokens a second over the window, decoding and prefilling, busiest first: how fast a mind is
/// served as more share the Core.
fn speed(windows: &[&Window]) {
    for window in windows {
        let span = window.head.to.saturating_sub(window.head.from).as_secs_f64();
        let (mut decode, mut prefill) = ((0u64, 0.0f64), (0u64, 0.0f64));
        let mut minds: std::collections::BTreeMap<PersonaId, (u64, u64)> = std::collections::BTreeMap::new();
        for (_, standing) in at_cutoff(window.events.iter().map(|(at, event)| (*at, event)), window.cutoff()) {
            let Standing::Terminal(issue, outcome) = standing else { continue };
            let (Some(mind), Measured::Value(tokens)) = (stepped(issue), outcome.tokens) else { continue };
            let engine = outcome.engine.saturating_sub(outcome.switching).as_secs_f64();
            let served = minds.entry(mind.mind).or_default();
            match mind.phase {
                continuum_sage::decide::cases::lane::Phase::Decode => {
                    decode = (decode.0 + tokens, decode.1 + engine);
                    served.0 += tokens;
                }
                continuum_sage::decide::cases::lane::Phase::Prefill { .. } => {
                    prefill = (prefill.0 + tokens, prefill.1 + engine);
                    served.1 += tokens;
                }
            }
        }
        let rate = |(tokens, secs): (u64, f64)| if secs > 0.0 { tokens as f64 / secs } else { 0.0 };
        let decoding = minds.values().filter(|(d, _)| *d > 0).count();
        println!(
            "window {} [{}s, {}s): the Core decoded {:.1} tok/s of decode time ({:.0}% of the window), prefilled {:.0} tok/s ({:.0}%); {} minds stepped, {} decoding",
            window.head.index,
            window.head.from.as_secs(),
            window.head.to.as_secs(),
            rate(decode),
            100.0 * decode.1 / span,
            rate(prefill),
            100.0 * prefill.1 / span,
            minds.len(),
            decoding
        );
        let mut busiest: Vec<(PersonaId, (u64, u64))> = minds.into_iter().collect();
        busiest.sort_by_key(|(_, (d, p))| std::cmp::Reverse(d + p));
        for (mind, (d, p)) in &busiest {
            println!("    {}  decode {:>6.2} tok/s  prefill {:>7.1} tok/s over the window", mind.0, *d as f64 / span, *p as f64 / span);
        }
    }
}
