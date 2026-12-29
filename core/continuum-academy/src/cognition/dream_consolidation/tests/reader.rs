#![cfg(test)]

// Whose turn a dream is (card dd55afa6).

use super::digested::dreamt_by;
use super::super::reader::Reader;
use super::*;
use crate::inference::role_seat::Seats;

fn cluster() -> Vec<Engram> {
    ["the gate was red", "the gate was red again"].iter().map(|said| episodic(Uuid::new_v4(), said, &["gate"])).collect()
}

// what this catches: a generation of the pass sent as nobody's, so what it read is dropped at a stop; as hers, so it
// replaces her conversation's context; or naming a room, which the engine refuses for a reading.
#[tokio::test]
async fn every_generation_of_a_dream_is_the_historians_reading_of_her() {
    let (persona, role) = (measured(Uuid::new_v4()), Uuid::new_v4());
    let cluster = cluster();
    let asked = dreamt_by((Reader::Historian(Seats::node().of(role)), HeuristicInferenceAdapter::new()), persona, &seeded_admission(&cluster), &cluster).await;
    assert!(asked.len() >= 2, "the lesson and the historian's look");
    let role = role.to_string();
    for request in &asked {
        assert_eq!((request.persona_id.as_deref(), request.reads, request.room_id.as_deref()), (Some(role.as_str()), Some(persona), None));
    }
}

// what this catches: an engine that keeps no stream of ours told whom a dream reads.
#[tokio::test]
async fn a_dream_on_another_engine_names_neither_the_role_nor_the_mind() {
    let persona = measured(Uuid::new_v4());
    let cluster = cluster();
    let asked = dreamt_by((Reader::OneOff, HeuristicInferenceAdapter::new()), persona, &seeded_admission(&cluster), &cluster).await;
    assert!(!asked.is_empty() && asked.iter().all(|request| request.persona_id.is_none() && request.reads.is_none()));
}
