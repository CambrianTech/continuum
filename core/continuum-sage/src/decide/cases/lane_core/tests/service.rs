use super::*;

#[test]
fn physical_service_belongs_to_the_closed_step_even_after_slot_reuse() {
    let policy = lane::algorithms::<u8>()
        .expect("lane policies") // expect: the fixture uses the compiled registry
        .create(lane::SERVING)
        .expect("serving lane"); // expect: registry entries
    let mut core = LaneCore::new(Decider::new(policy, std::num::NonZeroUsize::MIN));
    let member = |stream| lane::Member {
        stream,
        request: lane::Request([stream; 16]),
        at: 42,
        phase: lane::StepPhase::Decode,
        applied: 1,
        expected: 43,
        emitted: 1,
        bound: false,
        end: lane::StepEnd::Continues,
    };
    core.member(member(9));
    assert_eq!(core.unassigned_members(), 1);
    let mut previous = None;
    for peer in [2, 3] {
        stepped(&mut core, want(1), u64::from(peer) * 10, 0);
        core.member(member(1));
        core.member(member(peer));
        core.rest(Duration::from_millis(u64::from(peer) * 10 + 5));
        let outcome = core
            .decider()
            .records()
            .find_map(|r| r.outcome.as_ref())
            .expect("closed step"); // expect: rest closed this step
        assert_eq!(outcome.members(), &[member(1), member(peer)]);
        assert_eq!(outcome.engine, Duration::from_millis(5));
        let allocation = outcome.members().as_ptr();
        if let Some(old) = previous {
            assert_eq!(allocation, old);
        }
        previous = Some(allocation);
        assert_eq!(core.unassigned_members(), 1);
    }
}
