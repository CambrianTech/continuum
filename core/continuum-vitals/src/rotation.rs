//! Who gives her seat to a mind that waits for one, once an hour: judged here, taken by `citizen_health` in the core.

use crate::health_ledger::{MindHour, HEALTH_WINDOW};

/// A resident as the hourly rotation judges her.
#[derive(Debug, Clone)]
pub struct Seated {
    pub id: uuid::Uuid,
    pub hour: MindHour,
    /// When she took her seat; `None` when nothing says.
    pub since_ms: Option<u64>,
    /// Whether a turn of hers runs now (`turn_ledger::is_thinking`).
    pub thinking: bool,
}

/// THE SLOW CLIP (card ef25bf6c; Joel: dormant is not off, every mind gets a slow clip at
/// any grid size). With every seat on the grid taken, a mind outside the draw waited
/// forever: 8 of 18 on the IntelMac, the oldest 533 minutes, with no resting record for
/// any wake to reach. Each hourly pass, while a dormant mind waits and no seat was already
/// freed this pass, ONE resident yields: the least served of those whose hour held no act
/// and no write, who is not thinking now, and who has held her seat at least a full window.
/// Ordered least lane grants first. Pure; the caller also skips anyone holding a live claim.
///
/// An act is counted when it ends, and on a slow node one turn outlasts the hour: an hour without an
/// act is a quiet one only when nothing of hers is running (IntelMac, 2026-12-26: Delia rested 4,007 s
/// into a generation and Eitan 10,754 s into his, each dropped with the seat).
pub fn rotation_candidates(dormant_waiting: bool, residents: &[Seated], now_ms: u64) -> Vec<(uuid::Uuid, MindHour)> {
    if !dormant_waiting {
        return Vec::new();
    }
    let window = HEALTH_WINDOW.as_millis() as u64;
    let mut out: Vec<(uuid::Uuid, MindHour)> = residents
        .iter()
        .filter(|seated| seated.hour.acts == 0 && seated.hour.writes == 0 && !seated.thinking)
        .filter(|seated| seated.since_ms.is_some_and(|at| now_ms.saturating_sub(at) >= window))
        .map(|seated| (seated.id, seated.hour.clone())) // cold: once an hour
        .collect();
    out.sort_by_key(|(_, m)| (m.lane_grants, m.verdicts));
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    // what this catches: a dormant mind that never gets a turn while every seat is taken
    // (card ef25bf6c, 533 minutes on the IntelMac), and a rotation that evicts a working
    // mind or one just seated. Only a quiet resident with a full window of tenure yields,
    // the least served first; nobody yields when nobody waits or a seat already freed.
    #[test]
    fn a_quiet_resident_yields_her_seat_only_while_a_dormant_mind_waits() {
        let now = 10 * 3_600_000;
        let seated = |name: &str, acts, writes, lane_grants| Seated {
            id: uuid::Uuid::new_v4(),
            hour: MindHour { agent_name: name.into(), acts, writes, lane_grants, ..MindHour::default() },
            since_ms: Some(now - 2 * 3_600_000),
            thinking: false,
        };
        let mut residents = vec![
            seated("working", 3, 1, 9),
            seated("quiet-many-grants", 0, 0, 4),
            seated("quiet-few-grants", 0, 0, 1),
            Seated { since_ms: Some(now - 60_000), ..seated("just-seated", 0, 0, 0) },
            // what this catches (card 72ce3e6a, IntelMac 2026-12-26): a turn longer than the hour read as a quiet
            // hour, and dropped with the seat
            Seated { thinking: true, ..seated("mid-turn", 0, 0, 0) },
        ];
        let names = |residents: &[Seated], waits| rotation_candidates(waits, residents, now).into_iter().map(|(_, hour)| hour.agent_name).collect::<Vec<_>>();
        assert_eq!(names(&residents, true), ["quiet-few-grants", "quiet-many-grants"], "quiet and tenured only, least served first");
        assert!(names(&residents, false).is_empty(), "nobody waits: nobody yields");
        residents.iter_mut().for_each(|mind| mind.since_ms = None);
        assert!(names(&residents, true).is_empty(), "unknown tenure never yields");
    }
}
