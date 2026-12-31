//! What was sent to a stream while the Core was busy, beside the lane's record (`--long-turn`).
//!
//! The lane's record knows every stream's turns and nothing of what was put before a stream from outside: a camera's
//! scene changing, a line said in its room. This is that second record, kept apart from the first on purpose
//! (Codex, 2026-12-31: "separate sender offers from observed Ready and simulated opportunities from native
//! consumption; keep missing timestamps unknown"):
//! - `sent` is the SENDER's clock: when a thing was put before her, never when she was Ready for it;
//! - `native` is what the node itself recorded consuming, for the comparison;
//! - a `Fate` is what a run of the world shows for one thing sent, and an absent part of it is unknown, never zero.
//!
//! Two questions are priced, kept apart:
//! - CROSS-STREAM: with her other streams busy, when could this stream's next turn have begun (`Arrival`);
//! - SAME-STREAM: a thing sent while this stream's own turn runs: the first step boundary after it is the earliest
//!   opportunity. That is all it is: whether a turn could end there with a tool call or its sampling state kept is not
//!   assumed, and nothing here truncates a turn.

use std::time::Duration;

use continuum_persona_engine::persona::PersonaId;
use continuum_sage::decide::Measured;

/// When a watched stream's next turn can begin.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Arrival {
    /// As the node ran it: her next turn on the stream arrives when it did in the record.
    Recorded,
    /// When something new was sent to the stream, whatever her other streams are doing; several things pending are
    /// one turn's, never a turn each.
    PerActivity,
}

/// What kind of thing was sent.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Stimulus {
    /// What the camera shows changed.
    Scene,
    /// A line was said in the stream's room.
    Line,
}

/// One thing sent to a stream: when, what, and what appending it costs as the node measured it (the rows it lands as,
/// and the time from sent to ready to append). A cost the node did not keep is unmeasured.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Sent {
    pub at: Duration,
    pub kind: Stimulus,
    pub rows: Measured<u64>,
    pub prep: Measured<Duration>,
}

impl Sent {
    /// A thing sent whose costs were not kept.
    pub fn unpriced(at: Duration, kind: Stimulus) -> Self {
        Self { at, kind, rows: Measured::Unmeasured, prep: Measured::Unmeasured }
    }
}

/// One turn of a stream in a run of the world: its first step and its end, in the world's time.
#[derive(Debug, Clone, Copy)]
pub struct Span {
    pub stream: PersonaId,
    pub first_step: Duration,
    pub ended: Duration,
}

/// One frame the node recorded natively: captured for her, consumed by the engine, and her turn's end.
#[derive(Debug, Clone, Copy)]
pub struct Native {
    pub captured: Duration,
    pub consumed: Duration,
    pub ended: Duration,
}

/// A stream things were sent to, with what the node recorded for it.
#[derive(Debug, Clone)]
pub struct Watched {
    pub stream: PersonaId,
    pub sent: Vec<Sent>,
    pub native: Vec<Native>,
    /// The tokens each of her turns generated, in order, by the engine's own count (`persona.engine.turn`). The lane's
    /// record holds only the steps it decided: a mind decoding with nobody else ready is not in it (the M5,
    /// 2026-12-31: 3,405 of a turn's 7,328 tokens, 14 of another's 552).
    pub decoded: Vec<u64>,
    /// Where her turns were inside tool syntax (`delivery::Blocked`): read from her captured output, empty when it was
    /// not kept, and then an append at the next step is a lower bound.
    pub blocked: Vec<super::delivery::Blocked>,
}

/// The second record, and the rule a run reads it by.
#[derive(Debug, Clone)]
pub struct Scenario {
    pub arrival: Arrival,
    /// When a thing sent inside a running turn reaches her.
    pub delivery: super::delivery::Delivery,
    pub watched: Vec<Watched>,
}

/// Where a stream stands when its next turn's arrival is asked: the arrival the record has, when its last turn took
/// its first step (`None` before any), and when the stream is free.
#[derive(Debug, Clone, Copy)]
pub struct Standing {
    pub recorded: Duration,
    pub last_began: Option<Duration>,
    pub free: Duration,
}

impl Scenario {
    fn of(&self, stream: PersonaId) -> Option<&Watched> {
        self.watched.iter().find(|watched| watched.stream == stream)
    }

    /// The stream's second record when its running turn takes appends at the next step.
    pub fn appends_to(&self, stream: PersonaId) -> Option<&Watched> {
        self.of(stream).filter(|_| self.delivery == super::delivery::Delivery::NextStep)
    }

    /// Whether `stream` is one things were sent to.
    pub fn watches(&self, stream: PersonaId) -> bool {
        self.of(stream).is_some()
    }

    /// When `stream`'s next turn is ready. As recorded, unless per-activity readiness brings it sooner: the first thing
    /// sent after her last turn began (what that turn could not have seen). Never before the stream is free.
    pub fn ready(&self, stream: PersonaId, standing: Standing) -> Duration {
        let unseen = |at: &Duration| match standing.last_began {
            Some(began) => *at > began,
            None => true,
        };
        let sooner = match self.arrival {
            Arrival::Recorded => None,
            Arrival::PerActivity => self.of(stream).and_then(|watched| watched.sent.iter().map(|sent| sent.at).find(unseen)),
        };
        match sooner {
            Some(at) => at.min(standing.recorded).max(standing.free),
            None => standing.recorded.max(standing.free),
        }
    }
}

/// What a run shows for one thing sent. Each part absent is unknown.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Fate {
    /// It arrived inside a running turn of the stream: the wait to the first step boundary after it (absent when the
    /// turn took no further step), and the wait to that turn's end.
    pub during: Option<(Option<Duration>, Duration)>,
    /// The first turn of the stream to begin after it: the wait to its first step and to its end.
    pub next: Option<(Duration, Duration)>,
}

/// The fate of a thing sent at `at`, over one stream's turns (in order) and its step boundaries (in order).
pub fn fate(at: Duration, spans: &[Span], boundaries: &[Duration]) -> Fate {
    let during = spans.iter().find(|span| span.first_step < at && at < span.ended).map(|span| {
        let boundary = boundaries.iter().find(|boundary| **boundary > at && **boundary < span.ended).map(|boundary| *boundary - at);
        (boundary, span.ended - at)
    });
    let next = spans.iter().find(|span| span.first_step >= at).map(|span| (span.first_step - at, span.ended - at));
    Fate { during, next }
}

fn secs(wait: Option<Duration>) -> String {
    match wait {
        Some(wait) => format!("{:.1}", wait.as_secs_f64()),
        None => "unknown".to_owned(),
    }
}

/// One run's account of everything sent, a line a thing, then what the node recorded natively beside it.
pub fn report(scenario: &Scenario, spans: &[Span], boundaries: &[(PersonaId, Duration)]) {
    for watched in &scenario.watched {
        let hers: Vec<Span> = spans.iter().copied().filter(|span| span.stream == watched.stream).collect();
        let steps: Vec<Duration> = boundaries.iter().filter(|(stream, _)| *stream == watched.stream).map(|(_, at)| *at).collect();
        println!("    stream {}: {} turns in the run, {} things sent", watched.stream.0, hers.len(), watched.sent.len());
        let mut answering: Vec<Duration> = Vec::new();
        for Sent { at, kind, .. } in &watched.sent {
            let seen = fate(*at, &hers, &steps);
            if let Some(span) = hers.iter().find(|span| span.first_step >= *at) {
                if answering.last() != Some(&span.first_step) {
                    answering.push(span.first_step);
                }
            }
            println!(
                "      {kind:?} sent at {:.0} s: inside a running turn [earliest boundary +{} s, that turn's end +{} s]; next turn [first step +{} s, end +{} s]",
                at.as_secs_f64(),
                secs(seen.during.and_then(|(boundary, _)| boundary)),
                secs(seen.during.map(|(_, end)| end)),
                secs(seen.next.map(|(first, _)| first)),
                secs(seen.next.map(|(_, end)| end)),
            );
        }
        println!("      coalesced: {} turns began after the {} things sent", answering.len(), watched.sent.len());
        for native in &watched.native {
            println!(
                "      native (the node's own record): captured at {:.0} s, consumed +{:.0} s, turn ended +{:.0} s",
                native.captured.as_secs_f64(),
                native.consumed.saturating_sub(native.captured).as_secs_f64(),
                native.ended.saturating_sub(native.captured).as_secs_f64(),
            );
        }
    }
}

/// A stream found in the record by the start of its id, with its first turn's arrival and prefilled tokens.
#[derive(Debug, Clone, Copy)]
pub struct Anchor {
    pub stream: PersonaId,
    pub ready_at: Duration,
    pub prefilled: u64,
}

/// Why a record is not the run a scenario was sent in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NotThisRun {
    /// No stream of the record has an id starting so.
    NoStream(&'static str),
    /// The anchoring stream is there, and its first turn prefilled this many tokens, not the run's.
    First { stream: PersonaId, prefilled: u64 },
}

/// The M5's camera run of 2026-12-31 (build 59762675af, 01:11:40Z to 01:26:40Z): one camera track before two viewers,
/// four scenes of 225 s each and the same line said 60 s into each. Times are seconds from 01:11:47Z, when the first
/// viewer's opening turn was admitted (`persona.engine.admitted`, read to the second), so the record's own clock
/// places everything: that turn is her stream's first in the record. The frames' Ready times were not kept
/// (the probe files had rotated) and are not invented here.
pub fn m5_camera_run(anchor: impl Fn(&str) -> Option<Anchor>) -> Result<Scenario, NotThisRun> {
    let first = anchor("77b00329").ok_or(NotThisRun::NoStream("77b00329"))?;
    let second = anchor("c4c555e0").ok_or(NotThisRun::NoStream("c4c555e0"))?;
    // her opening turn prefilled its whole 15,951-token prompt (`persona.engine.turn`: reused 0); the record holds 15,956
    if first.prefilled.abs_diff(15_951) > 64 {
        return Err(NotThisRun::First { stream: first.stream, prefilled: first.prefilled });
    }
    let at = |seconds: i64| match u64::try_from(seconds) {
        Ok(after) => first.ready_at + Duration::from_secs(after),
        Err(_) => first.ready_at.saturating_sub(Duration::from_secs(seconds.unsigned_abs())),
    };
    let sent: Vec<Sent> = [
        (-7, Stimulus::Scene),
        (53, Stimulus::Line),
        (218, Stimulus::Scene),
        (278, Stimulus::Line),
        (443, Stimulus::Scene),
        (503, Stimulus::Line),
        (668, Stimulus::Scene),
        (729, Stimulus::Line),
    ]
    .into_iter()
    // the run's frame rows, line rows and prep were not kept (the probe files had rotated): `--append` supplies them
    .map(|(seconds, kind)| Sent::unpriced(at(seconds), kind))
    .collect();
    let native = |rows: &[(i64, i64, i64)]| -> Vec<Native> {
        rows.iter().map(|&(captured, consumed, ended)| Native { captured: at(captured), consumed: at(consumed), ended: at(ended) }).collect()
    };
    Ok(Scenario {
        arrival: Arrival::Recorded,
        delivery: super::delivery::Delivery::TurnEnd,
        watched: vec![
            Watched { stream: first.stream, sent: sent.clone(), native: native(&[(0, 92, 557), (557, 564, 600), (669, 680, 720), (720, 749, 824)]), decoded: vec![7_328, 552, 542, 756], blocked: Vec::new() },
            Watched { stream: second.stream, sent, native: native(&[(-2, 98, 232), (235, 242, 266)]), decoded: vec![1_947, 549], blocked: Vec::new() },
        ],
    })
}

/// The 5090's directed camera run of 2026-12-31 (Codex's sealed capture 8686): one viewer, four scenes about 200 s
/// apart. Source offsets and her Ready delays are Codex's, in ms from the run's source clock. A frame lands as 48
/// physical rows: every one of the run's 9 directed requests admitted one frame whose first visual chunk was exactly
/// 48 rows at its head. The text framing around an image is apart from that and was not measured, so an append here
/// carries the frame alone; and no tool-syntax spans were kept, so it is a lower bound. (What the node recorded as a
/// read's rows, 2,944 then 283, is the whole visual walk with the text after the image: the original read's cost, not
/// an append's.) The first scene was sent before her opening turn and the third before her second; the fourth is the
/// one that arrived inside her 257 s turn. Her first turn was ready at
/// source +147.564 s (admitted at +147.777 s having waited 213 ms, to the millisecond): the anchor that places the
/// source clock on the record's.
pub fn directed_5090_run(anchor: impl Fn(&str) -> Option<Anchor>) -> Result<Scenario, NotThisRun> {
    let viewer = anchor("f59c3923").ok_or(NotThisRun::NoStream("f59c3923"))?;
    // her opening turn prefilled 15,801 rows (12,857 of text and 2,944 native)
    if viewer.prefilled.abs_diff(15_801) > 64 {
        return Err(NotThisRun::First { stream: viewer.stream, prefilled: viewer.prefilled });
    }
    let first_ready = Duration::from_millis(147_564);
    let scene = |(source, ready, rows): (u64, u64, Measured<u64>)| Sent {
        // a thing sent before the record's origin is placed at the origin: its waits then read short by the difference
        at: (viewer.ready_at + Duration::from_millis(source)).saturating_sub(first_ready),
        kind: Stimulus::Scene,
        rows,
        prep: Measured::Value(Duration::from_millis(ready)),
    };
    let sent = [(8_770, 6_032), (209_136, 506), (409_468, 509), (609_754, 505)].map(|(source, ready)| (source, ready, Measured::Value(48)));
    Ok(Scenario {
        arrival: Arrival::Recorded,
        delivery: super::delivery::Delivery::TurnEnd,
        watched: vec![Watched { stream: viewer.stream, sent: sent.into_iter().map(scene).collect(), native: Vec::new(), decoded: Vec::new(), blocked: Vec::new() }],
    })
}

/// Every run a scenario was recorded for: `--long-turn` replays the one the record is.
pub fn fixtures(anchor: impl Fn(&str) -> Option<Anchor> + Copy) -> [Result<Scenario, NotThisRun>; 2] {
    [m5_camera_run(anchor), directed_5090_run(anchor)]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stream(n: u128) -> PersonaId {
        PersonaId(uuid::Uuid::from_u128(n))
    }

    fn s(seconds: u64) -> Duration {
        Duration::from_secs(seconds)
    }

    // what this catches: a thing sent inside a running turn read as answered at once, or its earliest opportunity
    // invented when the turn took no further step; and a thing no later turn began after read as a zero wait.
    #[test]
    fn a_thing_sent_inside_a_turn_waits_for_a_boundary_and_an_unanswered_one_is_unknown() {
        let spans = [Span { stream: stream(1), first_step: s(10), ended: s(500) }, Span { stream: stream(1), first_step: s(510), ended: s(540) }];
        let inside = fate(s(60), &spans, &[s(20), s(61), s(62), s(500)]);
        assert_eq!(inside.during, Some((Some(s(1)), s(440))));
        assert_eq!(inside.next, Some((s(450), s(480))));
        let last_step = fate(s(499), &spans, &[s(20), s(500)]);
        assert_eq!(last_step.during, Some((None, s(1))));
        let after_all = fate(s(600), &spans, &[s(20)]);
        assert_eq!(after_all, Fate { during: None, next: None });
    }

    // what this catches: per-activity readiness pulling a turn before the stream is free, re-reading a thing her last
    // turn already began after, or changing the recorded arrival of a stream nothing was sent to.
    #[test]
    fn per_activity_readiness_is_the_first_unseen_thing_never_before_the_stream_is_free() {
        let scenario = |arrival| Scenario {
            arrival,
            delivery: super::super::delivery::Delivery::TurnEnd,
            watched: vec![Watched { stream: stream(1), sent: vec![Sent::unpriced(s(100), Stimulus::Scene), Sent::unpriced(s(160), Stimulus::Line), Sent::unpriced(s(400), Stimulus::Scene)], native: Vec::new(), decoded: Vec::new(), blocked: Vec::new() }],
        };
        let standing = Standing { recorded: s(900), last_began: Some(s(120)), free: s(300) };
        assert_eq!(scenario(Arrival::Recorded).ready(stream(1), standing), s(900));
        // 160 was sent after her last turn began: pending, so the next turn is ready as soon as she is free
        assert_eq!(scenario(Arrival::PerActivity).ready(stream(1), standing), s(300));
        assert_eq!(scenario(Arrival::PerActivity).ready(stream(1), Standing { last_began: Some(s(200)), ..standing }), s(400));
        assert_eq!(scenario(Arrival::PerActivity).ready(stream(2), standing), s(900));
    }
}
