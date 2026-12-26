#![cfg(test)]
use super::her_private_part_is_sealed_at_rest::XorSeal;
use super::*;
use crate::ai::types::ResultCustody;
use crate::cognition::result_store::checkpoint_handles;
use crate::cognition::working_memory::SealedPrivate;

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
    edited(path, |wm| {
        let SealedPrivate(sealed) = serde_json::from_value(wm["sealed_private"].take()).expect("test: sealed");
        let plain = crate::cognition::mind_seal::open(persona, PRIVATE_BINDING, &sealed).expect("test: opened");
        let mut part = rmpv::decode::read_value(&mut plain.as_slice()).expect("test: MessagePack");
        edit(&mut part);
        let sealed = crate::cognition::mind_seal::seal(persona, PRIVATE_BINDING, &packed(&part)).expect("test: sealed");
        wm["sealed_private"] = serde_json::to_value(SealedPrivate(sealed)).expect("test: JSON");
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

/// Every entry of the shared part a later build wrote, by its list, as the file holds it.
fn later(path: &std::path::Path) -> serde_json::Value {
    let mut found = serde_json::json!({});
    edited(path, |wm| {
        for list in ["entries", "actions", "open_views"] {
            let rows = wm[list].as_array().into_iter().flatten().filter(|row| row.to_string().contains(LATER)); // cold: a test
            found[list] = rows.cloned().collect(); // cold: a test reads her file
        }
    });
    found
}

// what this catches (the 5090, 2026-12-26, and Codex on #6609 and #6610): one entry of another build keeping every other
// from restoring, on each retry; and, once it stands aside, any way of losing it: its bytes changed, a second copy at the
// next save, its number given to a newer entry, its saved result evicted, a private one written outside the seal or quoted,
// a build that does not know it told that the rest is whole, or one that does finding it out of order.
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
    let whole = memory.recent();

    // a later build wrote one shared entry, its act, the two newest private ones, and two views: `b` beside others opened
    // by the same receipt, and an old one of `d`, which she has opened again since
    let mut entry_was = serde_json::Value::Null;
    edited(&path, |wm| {
        let entry = wm["entries"].as_array_mut().and_then(|entries| entries.iter_mut().find(|entry| entry["text"].as_str().is_some_and(|text| text.contains("an act of")))).expect("test: her receipt");
        entry_was = std::mem::replace(&mut entry["kind"], LATER.into());
        let verbs = wm["actions"][0].as_object_mut().expect("test: her act").insert("verbs".into(), serde_json::json!([LATER]));
        assert!(verbs.is_none(), "test: an act with no verbs writes none");
        let view = |path: &str, seq: u64| serde_json::json!({ "subject": { "File": { "path": path } }, "label": "code/read", "touched_seq": seq });
        let of_later = |mut view: serde_json::Value| {
            view["work"] = LATER.into();
            view
        };
        wm["open_views"] = serde_json::json!([of_later(view("d", 3)), view("a", 5), of_later(view("b", 5)), view("c", 5), view("d", 9)]);
    });
    let mut kinds = Vec::new();
    edited_private(persona, &path, |part| {
        for positioned in items(field(part, "action_statements")) {
            kinds.push(std::mem::replace(field(&mut items(&mut items(positioned)[1])[1], "kind"), LATER.into()));
        }
    });
    let written = later(&path);

    for (life, says) in ["the life after", "and the next"].into_iter().enumerate() {
        let memory = lives(persona, says, room);
        assert_eq!(later(&path), written, "life {life}: each once, in its list, as it was written");
        assert_eq!(memory.snapshot().unread.len(), 6, "life {life}");
        let told = memory.pinned_facts().into_iter().find(|fact| fact.contains("[incomplete]")).expect("test: she is told");
        assert!(told.contains(" 6 of your saved entries") && !told.contains("doubt"), "{told}");
        assert!(checkpoint_handles::listed(&path).expect("test: list").expect("test: listed").contains(SAVED), "what its act saved is still hers");
        let disk = std::fs::read(&path).expect("test: read");
        let holds = |words: &str| disk.windows(words.len()).any(|at| at == words.as_bytes());
        assert!(holds("an act of a later build") && !holds("private doubt") && !holds("the newest"), "a private entry stays under the seal");
        assert!(serde_json::from_slice::<PersistedVolatile>(&disk).is_err(), "a build that stands nothing aside refuses it: never told the rest is whole");
    }

    // the build that reads them
    edited(&path, |wm| {
        for entry in wm["entries"].as_array_mut().expect("test: entries").iter_mut().filter(|entry| entry["kind"] == LATER) {
            entry["kind"] = entry_was.take();
        }
        for (list, of_later) in [("actions", "verbs"), ("open_views", "work")] {
            for row in wm[list].as_array_mut().expect("test: rows") {
                row.as_object_mut().expect("test: a row").remove(of_later);
            }
        }
    });
    edited_private(persona, &path, |part| {
        let mut kinds = kinds.into_iter();
        for positioned in items(field(part, "action_statements")) {
            *field(&mut items(&mut items(positioned)[1])[1], "kind") = kinds.next().expect("test: one for each");
        }
    });
    let last = lives(persona, "whole again", room);
    let expected: Vec<String> = whole.into_iter().chain(["the life after", "and the next", "whole again"].map(str::to_owned)).collect(); // cold: a test
    assert_eq!(last.recent(), expected, "each in its place, none twice");
    let snapshot = last.snapshot();
    assert!(snapshot.unread.is_empty());
    assert_eq!(snapshot.actions.iter().map(|act| act.handle.as_deref()).collect::<Vec<_>>(), [Some(SAVED)], "her act, once, with what it saved"); // cold: a test
    let views: Vec<_> = snapshot.open_views.iter().map(|view| (&view.subject, view.touched_seq)).collect(); // cold: a test
    let file = |path: &str| crate::cognition::open_views::ViewSubject::File { path: path.into() };
    assert_eq!(views, [(&file("a"), 5), (&file("b"), 5), (&file("c"), 5), (&file("d"), 9)], "beside its siblings, and the freshest of one opened again");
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
