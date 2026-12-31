#![cfg(test)]

use super::*;

#[test]
fn silent_updates_reuse_one_slot_and_leave_the_original_turn_alone() {
    let mut burst = Burst::from("original question");
    let initial = burst.turns.len();
    let first = uuid::Uuid::new_v4();
    assert!(!burst.place_notice(uuid::Uuid::nil()));
    assert!(burst.place_notice(first));
    assert!(!burst.place_notice(first));
    let text = burst.rendered.clone();
    for _ in 0..32 {
        let next = uuid::Uuid::new_v4();
        assert!(burst.place_notice(next));
        assert_eq!(burst.turns.len(), initial + 1);
        assert_eq!(burst.rendered, text);
        assert_eq!(stimulus_position(&burst.turns, Some(CameraCause::Notice(next))), Some(initial));
        assert_eq!(stimulus_position(&burst.turns, Some(CameraCause::Notice(first))), None);
    }
    burst.turns.push(BurstTurn::noticed(first, "ambiguous"));
    assert!(!burst.place_notice(uuid::Uuid::new_v4()));
}

#[tokio::test]
async fn a_consumed_camera_can_refresh_the_same_attributed_line() {
    use continuum_live::media::{noticing::fixture::CameraCall, CameraMoment};
    let mut burst = Burst::from("original question");
    let room = burst.room.as_uuid();
    let viewer = Uuid::new_v4();
    let source = TurnSource { room, event: Uuid::new_v4(), lamport: 1 };
    let line = BurstTurn::attributed(false, "first", "what changed?", None).from_event(source);
    burst.turns.push(line);
    let count = burst.turns.len();
    let mut camera = CameraCall::open(viewer, room, 6752, "refresh");
    let mut look = |luma| {
        let shot = camera.shoot(luma);
        let signal = camera.signal(shot.notice).expect("fixture grants this viewer"); // JUSTIFIED: CameraCall opens the track
        camera.show(shot.lease);
        let head = signal.observation_for(CameraMoment::Latest).expect("published frame"); // JUSTIFIED: just shown
        signal.glance(head).expect("authorized camera") // JUSTIFIED: same viewer and room
    };
    let first = look(16);
    let (_, receipt) = first.consumption();
    assert!(burst.attach_view(source, first).is_ok());
    let early = look(90);
    assert!(burst.attach_view(source, early).is_err(), "a pending selection owns its slot");
    let held = burst.camera.as_ref().expect("attached camera"); // JUSTIFIED: attachment succeeded
    let views = held.selection.camera();
    let frame = views.views()[0].acquire(viewer, room).expect("live frame"); // JUSTIFIED: published above
    frame.permit.consumed();
    assert!(receipt.observed());
    let fresh = look(220);
    assert!(burst.attach_view(source, fresh).is_ok());
    assert!(!burst.can_refresh_view(), "the replacement has its own receipt");
    assert_eq!(burst.turns.len(), count);
}

#[test]
fn a_visual_refresh_tracks_new_same_room_input_even_when_words_repeat() {
    let mut burst = Burst::from("original question");
    let room = burst.room.as_uuid();
    let line = |room_id, lamport| Arc::new(crate::cognition::conversation::IncomingMessage {
        event_id: uuid::Uuid::new_v4(), room_id, lamport, peer_id: uuid::Uuid::new_v4(),
        work: None, media: Vec::new(), text: "what changed?".into(),
    });
    let first = line(room, 1);
    let next = line(room, 2);
    burst.room_updates = Arc::new(vec![first, Arc::clone(&next), line(uuid::Uuid::new_v4(), 3)]);
    assert_eq!(burst.fresh_view_source(1), Some(TurnSource { room, event: next.event_id, lamport: 2 }));
    assert_eq!(burst.fresh_view_source(2), None);
    assert_eq!(burst.fresh_view_source(3), None);
    let source = TurnSource { room, event: next.event_id, lamport: 2 };
    let count = burst.turns.len();
    assert!(burst.place_view_source(source, Uuid::new_v4()));
    assert!(burst.place_view_source(source, Uuid::new_v4()));
    assert_eq!(burst.turns.len(), count + 1);
    assert!(!burst.place_view_source(TurnSource { room: Uuid::new_v4(), ..source }, Uuid::new_v4()));
    let again = burst.turns[count].clone();
    burst.turns.push(again);
    assert!(!burst.place_view_source(source, Uuid::new_v4()));
}

#[test]
fn a_later_speaker_cannot_inherit_a_camera_or_displace_its_question() {
    let source = TurnSource { room: uuid::Uuid::new_v4(), event: uuid::Uuid::new_v4(), lamport: 8 };
    let selected = Some(CameraCause::Room(source));
    let question = BurstTurn::attributed(false, "first", "what changed?", None).from_event(source);
    let mut turns = vec![question.clone(), BurstTurn::attributed(false, "second", "hello", None)];
    assert_eq!(stimulus_position(&turns, None), Some(1));
    assert_eq!(stimulus_position(&turns, selected), Some(0));
    turns.push(question);
    assert_eq!(stimulus_position(&turns, selected), None);
}

#[test]
fn silent_notice_and_speech_have_independent_identities() {
    let event = TurnSource { room: uuid::Uuid::new_v4(), event: uuid::Uuid::new_v4(), lamport: 8 };
    let selected = Some(CameraCause::Notice(event.event));
    let sight = BurstTurn::noticed(event.event, "");
    let mut turns = vec![sight.clone()];
    assert_eq!(stimulus_position(&turns, None), None);
    assert_eq!(stimulus_position(&turns, selected), Some(0));
    assert!(turns[0].source.is_none());
    turns.push(BurstTurn::attributed(false, "peer", "hello", None).from_event(event));
    assert_eq!(stimulus_position(&turns, None), Some(1));
    assert_eq!(stimulus_position(&turns, Some(CameraCause::Room(event))), Some(1));
    assert_eq!(stimulus_position(&turns, selected), Some(0));
    for other in [TurnSource { lamport: 7, ..event }, TurnSource { room: uuid::Uuid::new_v4(), ..event }] {
        assert_eq!(stimulus_position(&turns, Some(CameraCause::Room(other))), None);
    }
    turns.push(sight);
    assert_eq!(stimulus_position(&turns, selected), None);
    turns.pop();
    turns[0].is_self = true;
    assert_eq!(stimulus_position(&turns, selected), None);
    turns.remove(0);
    assert_eq!(stimulus_position(&turns, selected), None);
}

#[tokio::test]
async fn retry_depends_on_the_opening_only_until_native_consumption() {
    use continuum_live::media::{noticing::fixture::CameraCall, CameraMoment};
    for consumed in [false, true] {
        let mut burst = Burst::from("silent view");
        let viewer = Uuid::new_v4();
        let room = burst.room.as_uuid();
        let mut call = CameraCall::open(viewer, room, 6753 + u32::from(consumed), "retry");
        let shot = call.shoot(42);
        let signal = call.signal(shot.notice).expect("fixture opening"); // JUSTIFIED: just opened
        call.show(shot.lease);
        let head = signal.observation_for(CameraMoment::Latest).expect("fixture head"); // JUSTIFIED: just published
        let views = signal.glance(head).expect("fixture audience"); // JUSTIFIED: same opening
        assert!(burst.attach_notice(views).is_ok());
        let retry = burst.clone();
        assert!(!retry.lost_opening());
        if consumed {
            let camera = burst.camera.as_ref().expect("attached"); // JUSTIFIED: attachment succeeded
            let frame = camera.selection.camera().views()[0].acquire(viewer, room).expect("live"); // JUSTIFIED: still open
            frame.permit.consumed();
        }
        drop(call);
        assert_eq!(retry.lost_opening(), !consumed);
    }
}
