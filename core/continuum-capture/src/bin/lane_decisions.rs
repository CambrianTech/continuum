//! The lane's recorded decisions, read back from this node's decision log (docs/architecture/SELECTION.md; Joel,
//! 2026-11-29: "iterate on real runs"). For every sealed window: how many decisions, how many pending at its cutoff,
//! and each outcome that broke the lane's wait bound with what the lane saw when it issued it (every ready mind's wait,
//! deadline, step and switch-in cost) and what it chose. `--all` prints every decision, not only the violations.

use std::time::Duration;

use continuum_capture::decision_frames::{read, RecordedIssue, RecordedVerdict, RecordedWindow, LANE_OWNER};
use continuum_persona_engine::persona::PersonaId;
use continuum_sage::decide::capture::{at_cutoff, Standing};
use continuum_sage::decide::cases::lane::{Action, Mind, Outcome, Situation};
use continuum_sage::decide::Measured;

type Window = RecordedWindow<Situation<PersonaId>, Action, Outcome>;

fn ms(d: Duration) -> String {
    format!("{:.0}", d.as_secs_f64() * 1_000.0)
}

fn micros(m: Measured<Duration>) -> String {
    match m {
        Measured::Value(d) => format!("{:.0}", d.as_secs_f64() * 1_000_000.0),
        Measured::Unmeasured => "?".to_owned(),
    }
}

fn measured(m: Measured<Duration>) -> String {
    match m {
        Measured::Value(d) => ms(d),
        Measured::Unmeasured => "?".to_owned(),
    }
}

fn mind(role: &str, m: &Mind<PersonaId>) -> String {
    let deadline = m.deadline.map_or("bg".to_owned(), ms);
    let phase = match m.phase {
        continuum_sage::decide::cases::lane::Phase::Prefill { remaining } => format!("prefill {remaining}"),
        continuum_sage::decide::cases::lane::Phase::Decode => "decode".to_owned(),
    };
    let id = m.mind.0.to_string();
    format!("    {role} {} waited {} of {} ms, step {} us/token + {} ms fixed, switch-in {} ms, {phase}", id, ms(m.waited), deadline, micros(m.step), measured(m.overhead), measured(m.switch_in))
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
        "  decision {}/{} by {}: {} -> {} tokens, worst wait {} of {} ms, engine {} ms, switching {} ms",
        issue.run,
        issue.decision,
        issue.policy.name,
        verdict(&issue.verdict),
        match outcome.tokens {
            Measured::Value(tokens) => tokens.to_string(),
            Measured::Unmeasured => "?".to_owned(),
        },
        ms(outcome.worst_wait),
        ms(outcome.worst_deadline),
        ms(outcome.engine),
        ms(outcome.switching)
    )];
    lines.extend(issue.situation.running.iter().map(|m| mind("running", m)));
    lines.extend(issue.situation.ready.iter().map(|m| mind("ready  ", m)));
    lines.join("\n")
}

fn summarize(window: &Window, all: bool) {
    let standings = at_cutoff(window.events.iter().map(|(at, event)| (*at, event)), window.cutoff());
    let (mut closed, mut pending, mut carried, mut broke) = (0, 0, 0, Vec::new());
    for (_, standing) in &standings {
        match standing {
            Standing::Terminal(issue, outcome) => {
                closed += 1;
                if all || outcome.worst_wait > outcome.worst_deadline {
                    broke.push(describe(issue, outcome));
                }
            }
            Standing::Pending(_) => pending += 1,
            Standing::CarriedIn(_) => carried += 1,
        }
    }
    let violations = standings.iter().filter(|(_, s)| matches!(s, Standing::Terminal(_, o) if o.worst_wait > o.worst_deadline)).count();
    println!(
        "window {} [{}s, {}s) replayable={} dropped={}: {} closed, {} pending at cutoff, {} carried in, {} broke the wait bound",
        window.head.index,
        window.head.from.as_secs(),
        window.head.to.as_secs(),
        window.replayable(),
        window.head.dropped,
        closed,
        pending,
        carried,
        violations
    );
    for line in broke {
        println!("{line}");
    }
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let all = std::env::args().any(|arg| arg == "--all");
    let class = continuum_capture::capture::prompt_class_offline()?;
    let recording = read::<Situation<PersonaId>, Action, Outcome>(&class, LANE_OWNER)?;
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
        for window in &session.windows {
            summarize(window, all);
        }
    }
    Ok(())
}
