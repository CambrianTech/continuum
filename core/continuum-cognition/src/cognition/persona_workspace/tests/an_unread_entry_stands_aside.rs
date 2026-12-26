#![cfg(test)]
use super::her_private_part_is_sealed_at_rest::XorSeal;
use super::*;
use crate::ai::types::ResultCustody;
use crate::cognition::result_store::checkpoint_handles;

/// What a later build may write where this one has a kind of its own.
const LATER: &str = "a_kind_of_a_later_build";
const SAVED: &str = "8472d4bd946023ac";

fn edited(path: &std::path::Path, edit: impl FnOnce(&mut serde_json::Value)) {
    let mut checkpoint: serde_json::Value = serde_json::from_slice(&std::fs::read(path).expect("test: read")).expect("test: JSON");
    edit(&mut checkpoint["wm"]);
    std::fs::write(path, serde_json::to_vec(&checkpoint).expect("test: JSON")).expect("test: written");
}

/// A field of a MessagePack record.
fn field<'a>(record: &'a mut rmpv::Value, name: &str) -> &'a mut rmpv::Value {
    let rmpv::Value::Map(fields) = record else { panic!("test: a record") };
    fields.iter_mut().find(|(field, _)| field.as_str() == Some(name)).map(|(_, value)| value).expect("test: the field")
}

fn items(list: &mut rmpv::Value) -> &mut Vec<rmpv::Value> {
    let rmpv::Value::Array(items) = list else { panic!("test: a list") };
    items
}

fn packed(value: &rmpv::Value) -> Vec<u8> {
    let mut bytes = Vec::new();
    rmpv::encode::write_value(&mut bytes, value).expect("test: MessagePack");
    bytes
}

/// Her sealed part, opened and written back as `edit` leaves it.
fn edited_private(persona: Uuid, path: &std::path::Path, edit: impl FnOnce(&mut rmpv::Value)) {
    use base64::Engine;
    let codec = base64::engine::general_purpose::STANDARD;
    edited(path, |wm| {
        let sealed = codec.decode(wm["sealed_private"].as_str().expect("test: sealed")).expect("test: base64");
        let plain = crate::cognition::mind_seal::open(persona, PRIVATE_BINDING, &sealed).expect("test: opened");
        let mut part = rmpv::decode::read_value(&mut plain.as_slice()).expect("test: MessagePack");
        edit(&mut part);
        let sealed = crate::cognition::mind_seal::seal(persona, PRIVATE_BINDING, &packed(&part)).expect("test: sealed");
        wm["sealed_private"] = codec.encode(sealed).into();
    });
}

/// One life: her checkpoint restored into a new memory, one thing said, and saved again.
fn lives(persona: Uuid, says: &str, room: Uuid) -> WorkingMemory {
    let restored = load_volatile(persona).expect("test: the rest of her memory restores").expect("test: a checkpoint");
    let memory = WorkingMemory::new(32);
    memory.restore(restored.wm);
    memory.record_action_statement(says, room);
    save_volatile(persona, SaveReason::Seam, None, &memory, None).expect("test: saved again");
    memory
}

fn texts(memory: &WorkingMemory) -> Vec<String> {
    let snapshot = memory.snapshot();
    let mut ring: Vec<_> = snapshot.entries.into_iter().chain(snapshot.action_statements.into_iter().map(|(_, entry)| entry)).collect();
    ring.sort_by_key(|entry| entry.occurrence);
    ring.into_iter().map(|entry| entry.text).collect()
}

// what this catches (the 5090, 2026-12-26, and Codex on #6609): one entry of another build keeping every other from
// restoring, on each retry; and, once it stands aside, any way of losing it: its bytes changed, a second copy at the next
// save, its place taken by a newer entry's number, its saved result evicted, a private one written outside the seal or
// quoted, or a build that reads it finding it out of order.
#[test]
fn an_entry_of_a_later_build_is_carried_as_written_until_a_build_reads_it() {
    let dir = tempfile::tempdir().expect("test: tempdir");
    let _home = crate::paths::NativeHomeOverride::install(&dir.path().join("native"));
    let (persona, room) = (Uuid::new_v4(), Uuid::from_u128(1));
    let her_room = crate::cognition::mind_room::mind_room_id(persona);
    crate::cognition::mind_seal::seat(persona, std::sync::Arc::new(XorSeal(0x5a)));
    let memory = WorkingMemory::new(32);
    memory.record_action_statement("first", room);
    memory.record_receipt_typed(&[], "an act of a later build", Some(room), ResultCustody::Whole { handle: SAVED.into() });
    memory.record_action_statement("second", room);
    memory.record_action_statement("a private doubt", her_room);
    memory.record_action_statement("the newest", her_room);
    save_volatile(persona, SaveReason::Seam, None, &memory, None).expect("test: saved");
    let path = volatile_path(persona).expect("test: path");
    let whole = texts(&memory);

    // a later build wrote one shared entry, its act, and the two newest private ones
    let mut entry_was = serde_json::Value::Null;
    edited(&path, |wm| {
        let entry = wm["entries"].as_array_mut().and_then(|entries| entries.iter_mut().find(|entry| entry["text"].as_str().is_some_and(|text| text.contains("an act of")))).expect("test: her receipt");
        entry_was = std::mem::replace(&mut entry["kind"], LATER.into());
        let verbs = wm["actions"][0].as_object_mut().expect("test: her act").insert("verbs".into(), serde_json::json!([LATER]));
        assert!(verbs.is_none(), "test: an act with no verbs writes none");
    });
    let mut kinds = Vec::new();
    edited_private(persona, &path, |part| {
        for positioned in items(field(part, "action_statements")) {
            kinds.push(std::mem::replace(field(&mut items(&mut items(positioned)[1])[1], "kind"), LATER.into()));
        }
    });

    let aside = |path: &std::path::Path| {
        let mut rows = serde_json::Value::Null;
        edited(path, |wm| rows = wm["unread"].clone());
        rows
    };
    let first = lives(persona, "the life after", room);
    let once = aside(&path);
    assert_eq!(once.as_array().map(Vec::len), Some(2), "her entry and its act, once each: {once}");
    let told = first.pinned_facts().into_iter().find(|fact| fact.contains("[incomplete]")).expect("test: she is told");
    assert!(told.contains(" 4 of your saved entries") && !told.contains("doubt"), "{told}");
    let second = lives(persona, "and the next", room);
    assert_eq!(aside(&path), once, "a second save neither grows, drops nor rewrites them");
    assert_eq!(second.snapshot().unread.len(), 4);
    assert!(checkpoint_handles::listed(&path).expect("test: list").expect("test: listed").contains(SAVED), "what its act saved is still hers");
    let disk = std::fs::read(&path).expect("test: read");
    let says = |words: &str| disk.windows(words.len()).any(|at| at == words.as_bytes());
    assert!(says("an act of a later build") && !says("private doubt") && !says("the newest"), "a private entry stays under the seal");

    // the build that reads them
    edited(&path, |wm| {
        for row in wm["unread"].as_array_mut().expect("test: rows") {
            let mut entry: serde_json::Value = serde_json::from_str(row["written"]["Json"].as_str().expect("test: text")).expect("test: JSON");
            if entry.as_object_mut().expect("test: an entry").remove("verbs").is_none() {
                entry["kind"] = entry_was.clone();
            }
            row["written"]["Json"] = entry.to_string().into();
        }
    });
    edited_private(persona, &path, |part| {
        for (row, was) in items(field(part, "unread")).iter_mut().zip(&kinds) {
            let bytes = items(field(field(row, "written"), "MessagePack"));
            let plain: Vec<u8> = bytes.iter().map(|byte| byte.as_u64().and_then(|byte| byte.try_into().ok()).expect("test: a byte")).collect();
            let mut entry = rmpv::decode::read_value(&mut plain.as_slice()).expect("test: MessagePack");
            *field(&mut entry, "kind") = was.clone();
            *bytes = packed(&entry).into_iter().map(Into::into).collect();
        }
    });
    let last = lives(persona, "whole again", room);
    let expected: Vec<String> = whole.into_iter().chain(["the life after", "and the next", "whole again"].map(str::to_owned)).collect();
    assert_eq!(texts(&last), expected, "each in its place, none twice");
    assert!(last.snapshot().unread.is_empty() && aside(&path).is_null());
    assert_eq!(last.snapshot().actions.iter().map(|act| act.handle.as_deref()).collect::<Vec<_>>(), [Some(SAVED)], "her act, once, with what it saved");
}

// what this catches (Codex on card 3f63987a): an entry set aside whose own number cannot be read, so its place and what it
// keeps would be a guess, or a checkpoint nothing in a list refused passed as whole. Both refuse, and her file is untouched.
#[test]
fn what_cannot_be_named_refuses_the_restore_and_leaves_her_checkpoint() {
    let dir = tempfile::tempdir().expect("test: tempdir");
    let _home = crate::paths::NativeHomeOverride::install(&dir.path().join("native"));
    let persona = Uuid::new_v4();
    let memory = WorkingMemory::new(8);
    memory.record_receipt_typed(&[], "an act", None, ResultCustody::Whole { handle: SAVED.into() });
    let path = volatile_path(persona).expect("test: path");
    let refusals: [&dyn Fn(&mut serde_json::Value); 3] = [
        &|wm| wm["actions"][0]["seq"] = "one".into(),
        &|wm| wm["actions"][0]["handle"] = serde_json::json!({ "later": SAVED }),
        &|wm| wm["next_action_seq"] = LATER.into(),
    ];
    for edit in refusals {
        save_volatile(persona, SaveReason::Seam, None, &memory, None).expect("test: saved");
        edited(&path, edit);
        let written = std::fs::read(&path).expect("test: read");
        assert!(load_volatile(persona).is_err());
        assert_eq!(std::fs::read(&path).expect("test: read"), written, "her checkpoint is as it was");
    }
}
