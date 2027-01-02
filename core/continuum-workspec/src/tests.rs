#![cfg(test)]
//! The spec's own vectors (CambrianTech/forge-alloy `fixtures/question`, copied at 98a85f7) are the contract: "An
//! implementation conforms to the proof part when it reproduces every `id` and accepts every signature in
//! `vectors.json`, and refuses the run if any byte of `run.jsonl` is changed."

use ed25519_dalek::SigningKey;
use serde_json::{Map, Value};

use crate::admission::Refused;
use crate::record::{document, next, verify, Draft, Head, Opened, Why};
use crate::{canonical, Id, NotCanonical, Signs};

const VECTORS: &str = include_str!("../fixtures/question/vectors.json");
const RUN: &str = include_str!("../fixtures/question/run.jsonl");

fn vectors() -> Value {
    serde_json::from_str(VECTORS).expect("the spec's vectors")
}

fn file(name: &str) -> &'static [u8] {
    match name {
        "recipe.json" => include_bytes!("../fixtures/question/recipe.json"),
        "order.json" => include_bytes!("../fixtures/question/order.json"),
        "trust.json" => include_bytes!("../fixtures/question/trust.json"),
        "page.txt" => include_bytes!("../fixtures/question/page.txt"),
        "query.txt" => include_bytes!("../fixtures/question/query.txt"),
        "records.csv" => include_bytes!("../fixtures/question/records.csv"),
        other => panic!("a file the vectors name and the crate does not carry: {other}"),
    }
}

fn key(vectors: &Value, whose: &str) -> SigningKey {
    let hex = vectors["keys"][whose]["secret_hex"].as_str().expect("a test key");
    let mut secret = [0u8; 32];
    for (byte, at) in secret.iter_mut().zip((0..64).step_by(2)) {
        *byte = u8::from_str_radix(&hex[at..at + 2], 16).expect("hex");
    }
    SigningKey::from_bytes(&secret)
}

// what this catches: a canonical form or identity that differs from the spec's for any document of the example run
// (a JSON document is hashed in canonical form, work handed in by its own bytes).
#[test]
fn every_document_has_the_specs_canonical_form_and_id() {
    let vectors = vectors();
    let documents = vectors["documents"].as_array().expect("documents");
    assert_eq!(documents.len(), 6);
    for listed in documents {
        let (name, id) = (listed["file"].as_str().expect("file"), listed["id"].as_str().expect("id"));
        match listed["canonical"].as_str() {
            Some(form) => {
                let parsed: Value = serde_json::from_slice(file(name)).expect("a JSON document");
                assert_eq!(canonical(&parsed).expect("canonical"), form.as_bytes(), "{name}");
                assert_eq!(document(file(name)).expect("an id").to_string(), id, "{name}");
            }
            None => assert_eq!(Id::of(file(name)).to_string(), id, "{name}"),
        }
    }
}

// what this catches: the example run refused, or accepted with a wrong head, opening or signer; and an entry whose
// canonical bytes, id or signature differ from the spec's vector for it. Ed25519 is deterministic, so signing the
// vector's bytes with the vector's key must give the vector's signature exactly.
#[test]
fn the_specs_run_verifies_and_every_entry_reproduces_its_vector() {
    let vectors = vectors();
    let verified = verify(RUN).expect("the spec's run holds");
    let entries = vectors["entries"].as_array().expect("entries");
    assert_eq!((verified.head.seq, verified.signers.len(), entries.len()), (15, 16, 16));
    assert_eq!(verified.opened.order, document(file("order.json")).expect("the order"));
    assert_eq!(verified.opened.recipe, document(file("recipe.json")).expect("the recipe"));
    assert_eq!(verified.head.id.to_string(), entries[15]["id"].as_str().expect("id"));
    for (line, vector) in RUN.lines().zip(entries) {
        let Value::Object(mut fields) = serde_json::from_str(line).expect("an entry") else { panic!("an object") };
        fields.remove("id");
        fields.remove("sig");
        let fields = Value::Object(fields);
        let form = canonical(&fields).expect("canonical");
        assert_eq!(form, vector["canonical"].as_str().expect("canonical").as_bytes());
        assert_eq!(Id::of(&form).to_string(), vector["id"].as_str().expect("id"));
        let by = fields["by"].as_str().expect("by");
        let theirs: crate::proof::Proof = serde::Deserialize::deserialize(&vector["sig"]).expect("the vector's proof");
        assert_eq!(Signs::sign(&key(&vectors, by), &form), theirs.value.0, "seq {}", vector["seq"]);
        assert_eq!(Signs::key(&key(&vectors, by)), theirs.key.0, "seq {}", vector["seq"]);
    }
}

// what this catches (the spec's conformance rule): any one changed byte of the record accepted. Every byte of the
// file is changed in turn, by one bit: a byte inside an entry is checked against the true head before that entry
// (so each change costs one entry's check, not the whole chain's), a line's ending against the whole record.
#[test]
fn the_run_is_refused_if_any_byte_of_it_is_changed() {
    let (mut before, mut changed_bytes) = (None, 0);
    let mut line = Vec::new();
    for entry in RUN.split_inclusive('\n') {
        let text = entry.strip_suffix('\n').expect("every line ends");
        line.clear();
        line.extend_from_slice(text.as_bytes());
        for at in 0..line.len() {
            line[at] ^= 1;
            let accepted = std::str::from_utf8(&line).is_ok_and(|changed| crate::record::entry(changed, before.as_ref()).is_ok());
            assert!(!accepted, "seq {:?}: byte {at} changed and the entry still held", before.map(|head: Head| head.seq + 1));
            line[at] ^= 1;
            changed_bytes += 1;
        }
        before = Some(crate::record::entry(text, before.as_ref()).expect("unchanged, it holds").head);
    }
    let mut whole = Vec::with_capacity(RUN.len());
    whole.extend_from_slice(RUN.as_bytes());
    for at in RUN.match_indices('\n').map(|(at, _)| at) {
        whole[at] ^= 1;
        assert!(!std::str::from_utf8(&whole).is_ok_and(|changed| verify(changed).is_ok()), "the line ending at {at} changed and the run still verified");
        whole[at] ^= 1;
        changed_bytes += 1;
    }
    assert_eq!(changed_bytes, RUN.len(), "every byte of the file was tried");
}

// what this catches: refusals that name the wrong cause or line, which is what whoever checks a run reads.
#[test]
fn a_broken_record_says_where_and_why() {
    let mut lines = RUN.lines();
    let (first, second, _third, fourth) = (lines.next().expect("1"), lines.next().expect("2"), lines.next().expect("3"), lines.next().expect("4"));
    let without_third = format!("{first}\n{second}\n{fourth}\n");
    assert!(matches!(verify(&without_third), Err(broken) if broken.line == 3 && broken.why == Why::Seq { expected: 2, found: 3 }));
    let from_second = RUN.split_once('\n').expect("more than one line").1;
    assert!(matches!(verify(from_second), Err(broken) if broken.line == 1 && matches!(broken.why, Why::Seq { expected: 0, found: 1 })));
    assert!(matches!(verify(""), Err(broken) if broken.why == Why::Empty));
    let edited = RUN.replacen("\"by\":\"analyst\"", "\"by\":\"someone\"", 1);
    let first_of_theirs = RUN.lines().position(|line| line.contains("\"by\":\"analyst\"")).expect("the analyst wrote") + 1;
    assert!(matches!(verify(&edited), Err(broken) if broken.line == first_of_theirs && matches!(broken.why, Why::Id(_))));
}

// what this catches: a record this verifier admits that the spec refuses (a claim with no vouch, the wrong seat,
// a withdrawn or lapsed vouch, work from a seat never claimed or after its vouch ended, a time that goes
// backwards, a second opened, another run's entry, a vouch or withdrawal by one who may not, an entry by a key
// never admitted), or one refused at another entry or for
// another reason than the spec's own index gives.
#[test]
fn each_refused_run_is_refused_where_and_why_the_spec_says() {
    let index: Value = serde_json::from_str(include_str!("../fixtures/refused/index.json")).expect("the index");
    let runs = index["runs"].as_array().expect("runs");
    let held = [
        ("no-vouch.jsonl", include_str!("../fixtures/refused/no-vouch.jsonl")),
        ("wrong-seat.jsonl", include_str!("../fixtures/refused/wrong-seat.jsonl")),
        ("withdrawn.jsonl", include_str!("../fixtures/refused/withdrawn.jsonl")),
        ("withdrawn-then-acts.jsonl", include_str!("../fixtures/refused/withdrawn-then-acts.jsonl")),
        ("lapsed.jsonl", include_str!("../fixtures/refused/lapsed.jsonl")),
        ("lapsed-then-acts.jsonl", include_str!("../fixtures/refused/lapsed-then-acts.jsonl")),
        ("backdated.jsonl", include_str!("../fixtures/refused/backdated.jsonl")),
        ("second-opened.jsonl", include_str!("../fixtures/refused/second-opened.jsonl")),
        ("vouch-by-a-stranger.jsonl", include_str!("../fixtures/refused/vouch-by-a-stranger.jsonl")),
        ("unclaimed-seat.jsonl", include_str!("../fixtures/refused/unclaimed-seat.jsonl")),
        ("withdrawal-by-a-stranger.jsonl", include_str!("../fixtures/refused/withdrawal-by-a-stranger.jsonl")),
        ("other-run.jsonl", include_str!("../fixtures/refused/other-run.jsonl")),
        ("unvouched-entry.jsonl", include_str!("../fixtures/refused/unvouched-entry.jsonl")),
        ("self-vouch.jsonl", include_str!("../fixtures/refused/self-vouch.jsonl")),
        ("replaced-by-a-stranger.jsonl", include_str!("../fixtures/refused/replaced-by-a-stranger.jsonl")),
        ("not-revived.jsonl", include_str!("../fixtures/refused/not-revived.jsonl")),
    ];
    assert_eq!(runs.len(), held.len(), "every refused run the spec lists is held here");
    for run in runs {
        let (name, seq, because) = (run["file"].as_str().expect("file"), run["refused_at_seq"].as_u64().expect("seq"), run["because"].as_str().expect("because"));
        let Some((_, record)) = held.iter().find(|(file, _)| *file == name) else { panic!("a refused run this test does not hold: {name}") };
        let broken = verify(record).expect_err(name);
        assert_eq!((broken.line as u64, broken.why.to_string().as_str()), (seq + 1, because), "{name}");
        // and everything before the refused entry holds: the run breaks one rule, at its last entry
        let before: String = record.split_inclusive('\n').take(seq as usize).collect();
        assert_eq!(verify(&before).expect(name).head.seq + 1, seq, "{name}");
    }
}

// what this catches: a JSON writer (a dependency bump) spelling a control character another way, which would
// change canonical bytes, and so every id and signature over them, between implementations (Benchy's review of #6801).
#[test]
fn control_characters_have_one_spelling() {
    let value = serde_json::json!({ "a": "\u{b}\u{1b}\u{0}\u{8}\t\n\u{c}\r\"\\/\u{7f}" });
    let written = canonical(&value).expect("canonical");
    // short forms where JSON has them, lowercase \u00xx for the rest below 0x20; `/` and DEL (0x7f) are written as they are
    assert_eq!(std::str::from_utf8(&written).expect("text"), "{\"a\":\"\\u000b\\u001b\\u0000\\b\\t\\n\\f\\r\\\"\\\\/\u{7f}\"}");
}

// what this catches: an entry this crate writes that its own verifier (or the spec's chain rule) refuses, a signer
// other than the one asked, an entry appended to the spec's run that does not continue it, and a fraction signed
// instead of refused; an entry of another run accepted into this record because it chains and is signed; and a
// writer told it may write what a reader then refuses (or the reverse), before and after the keeper's vouch.
#[test]
fn a_signed_next_entry_continues_a_run_and_a_fraction_is_refused() {
    let vectors = vectors();
    let (person, analyst) = (key(&vectors, "person"), key(&vectors, "analyst"));
    let body = |fields: Value| -> Map<String, Value> {
        match fields {
            Value::Object(fields) => fields,
            _ => panic!("a body is an object"),
        }
    };
    let (order, recipe) = (document(file("order.json")).expect("order"), document(file("recipe.json")).expect("recipe"));
    let opened = Draft { run: "a-run.1", at: "2027-01-01T00:00:00Z", by: "person", kind: "opened", body: body(serde_json::json!({ "order": order.to_string(), "recipe": recipe.to_string() })) };
    let (first, head) = next(None, opened, &person).expect("opened");
    let claimed = || Draft { run: "a-run.1", at: "2027-01-01T00:00:01Z", by: "analyst", kind: "claimed", body: body(serde_json::json!({ "seat": "analyst" })) };
    // before the keeper vouches her, her claim is rightly signed and chained and still may not be written
    let begun = verify(&format!("{first}\n")).expect("opened");
    let (early, _) = next(Some(&head), claimed(), &analyst).expect("it signs");
    assert_eq!(begun.admits(&early), Err(Why::Refused(Refused::ClaimNoVouch)));
    let theirs = crate::Unpadded(Signs::key(&analyst));
    let vouched = Draft { run: "a-run.1", at: "2027-01-01T00:00:00Z", by: "person", kind: "vouched", body: body(serde_json::json!({ "identity": "analyst", "key": theirs, "seat": "analyst" })) };
    let (vouch, head) = next(Some(&head), vouched, &person).expect("vouched");
    let (second, head) = next(Some(&head), claimed(), &analyst).expect("claimed");
    let admitted = verify(&format!("{first}\n{vouch}\n")).expect("vouched");
    assert_eq!(admitted.admits(&second).map(|taken| taken.head), Ok(head), "the writer's question has the reader's answer");
    let record = format!("{first}\n{vouch}\n{second}\n");
    let verified = verify(&record).expect("what this crate signs, it verifies");
    assert_eq!((verified.head, verified.opened), (head, Opened { order, recipe, decides: Vec::new() }));
    assert_eq!(verified.signers, [Signs::key(&person), Signs::key(&person), Signs::key(&analyst)]);
    assert_eq!(verified.admission.keeper(), &Signs::key(&person));

    // the spec's own run, continued: the new entry chains to its head and the whole still holds
    let theirs = verify(RUN).expect("the spec's run");
    let noted = Draft { run: "question-2026-12-15-late-orders.1", at: "2027-01-01T00:00:02Z", by: "person", kind: "stopped", body: body(serde_json::json!({ "reason": "done", "resumable": false })) };
    let (line, after) = next(Some(&theirs.head), noted, &person).expect("a next entry");
    let longer = format!("{RUN}{line}\n");
    assert_eq!(verify(&longer).expect("the continued run").head, after);

    // an entry of another run, chained and signed correctly onto this one: the chain alone would take it
    let stray = Draft { run: "another-run.1", at: "2027-01-01T00:00:02Z", by: "person", kind: "stopped", body: body(serde_json::json!({ "reason": "done", "resumable": false })) };
    let (line, _) = next(Some(&theirs.head), stray, &person).expect("it signs");
    let lines = RUN.lines().count();
    assert!(matches!(verify(&format!("{RUN}{line}\n")), Err(broken) if broken.line == lines + 1 && broken.why == Why::OtherRun));
    assert_eq!(theirs.run, "question-2026-12-15-late-orders.1");
    assert_eq!(after.seq, 16);

    let fraction = Draft { run: "a-run.1", at: "2027-01-01T00:00:03Z", by: "person", kind: "noted", body: body(serde_json::json!({ "score": 0.5 })) };
    assert!(matches!(next(Some(&head), fraction, &person), Err(NotCanonical::NotAnInteger(_))));
}

// what this catches: a writer's question (`admits`) answered differently from the reader's at any step of one
// run that walks the rule: a deciding seat vouching before it is claimed, after, and for its own key; a claim
// ended by a withdrawal, not revived by a new vouch, and made again; what a deciding seat vouched outliving
// that seat's own vouch.
#[test]
fn a_deciding_seat_vouches_but_not_for_itself_and_a_new_vouch_revives_no_claim() {
    let vectors = vectors();
    let (person, owner, analyst) = (key(&vectors, "person"), key(&vectors, "reviewer"), key(&vectors, "analyst"));
    let spelled = |of: &SigningKey| serde_json::to_value(crate::Unpadded(Signs::key(of))).expect("a key");
    let mut record = String::new();
    let mut head: Option<Head> = None;
    let mut second = 0_u32;
    // each entry is asked of the writer's rule first, and the reader's rule must then agree with it
    let mut write = |record: &mut String, by: &SigningKey, kind: &str, body: &Value| -> Result<Head, Why> {
        let Value::Object(body) = body else { panic!("a body is an object") };
        let body = body.to_owned();
        second += 1;
        let at = format!("2027-01-01T00:00:{second:02}Z");
        let (line, _) = next(head.as_ref(), Draft { run: "a-run.1", at: &at, by: "someone", kind, body }, by).expect("it signs");
        let asked = match head {
            Some(_) => verify(record).expect("the record so far").admits(&line).map(|taken| taken.head),
            None => verify(&line).map(|verified| verified.head).map_err(|broken| broken.why),
        };
        let read = verify(&format!("{record}{line}\n")).map(|verified| verified.head).map_err(|broken| broken.why);
        assert_eq!(asked, read, "writer and reader agree on {kind}");
        if let Ok(written) = &read {
            record.push_str(&line);
            record.push('\n');
            head = Some(*written);
        }
        read
    };
    let zero = format!("sha256:{}", "0".repeat(64));
    write(&mut record, &person, "opened", &serde_json::json!({ "order": zero, "recipe": zero, "decides": ["owner"] })).expect("opened");
    let admitted = write(&mut record, &person, "vouched", &serde_json::json!({ "identity": "owner", "key": spelled(&owner), "seat": "owner" })).expect("the keeper vouches the owner");
    // vouched for the deciding seat and not yet in it: still a stranger to vouching
    let theirs = serde_json::json!({ "identity": "analyst", "key": spelled(&analyst), "seat": "analyst" });
    assert_eq!(write(&mut record, &owner, "vouched", &theirs), Err(Why::Refused(Refused::VouchByStranger)));
    write(&mut record, &owner, "claimed", &serde_json::json!({ "seat": "owner" })).expect("claims the deciding seat");
    assert_eq!(write(&mut record, &owner, "vouched", &serde_json::json!({ "identity": "owner", "key": spelled(&owner), "seat": "owner" })), Err(Why::Refused(Refused::VouchForItself)));
    let first = write(&mut record, &owner, "vouched", &theirs).expect("a claimed deciding seat vouches");
    write(&mut record, &analyst, "claimed", &serde_json::json!({ "seat": "analyst" })).expect("claimed under it");
    // its issuer withdraws it: her claim is over, and stays over when she is vouched again, until she claims again
    write(&mut record, &owner, "withdrew", &serde_json::json!({ "entry": first.id.to_string(), "reason": "again" })).expect("its issuer withdraws it");
    assert_eq!(write(&mut record, &analyst, "submitted", &serde_json::json!({ "seat": "analyst" })), Err(Why::Refused(Refused::ActedWithdrawn)));
    write(&mut record, &owner, "vouched", &theirs).expect("vouched again");
    assert_eq!(write(&mut record, &analyst, "submitted", &serde_json::json!({ "seat": "analyst" })), Err(Why::Refused(Refused::NoClaim)));
    write(&mut record, &analyst, "claimed", &serde_json::json!({ "seat": "analyst" })).expect("claims again under the new vouch");
    write(&mut record, &analyst, "submitted", &serde_json::json!({ "seat": "analyst" })).expect("and acts from it");
    // what the deciding seat vouched outlives that seat's own vouch
    write(&mut record, &person, "withdrew", &serde_json::json!({ "entry": admitted.id.to_string(), "reason": "done" })).expect("the keeper withdraws the owner");
    assert_eq!(write(&mut record, &owner, "vouched", &theirs), Err(Why::Refused(Refused::Unvouched)));
    write(&mut record, &analyst, "submitted", &serde_json::json!({ "seat": "analyst" })).expect("still seated");
}

// what this catches: a run the spec admits whole that this verifier refuses (a deciding seat's vouch, a vouch
// replaced by its issuer, a claim standing on the one of two vouches that still holds, a seat claimed again).
#[test]
fn each_admitted_run_is_admitted_whole() {
    let index: Value = serde_json::from_str(include_str!("../fixtures/admitted/index.json")).expect("the index");
    let runs = index["runs"].as_array().expect("runs");
    let held = [
        ("decider-vouches.jsonl", include_str!("../fixtures/admitted/decider-vouches.jsonl")),
        ("replaced-by-its-issuer.jsonl", include_str!("../fixtures/admitted/replaced-by-its-issuer.jsonl")),
        ("two-vouches-one-withdrawn.jsonl", include_str!("../fixtures/admitted/two-vouches-one-withdrawn.jsonl")),
        ("claimed-again.jsonl", include_str!("../fixtures/admitted/claimed-again.jsonl")),
    ];
    assert_eq!(runs.len(), held.len(), "every admitted run the spec lists is held here");
    for run in runs {
        let (name, entries) = (run["file"].as_str().expect("file"), run["entries"].as_u64().expect("entries"));
        let Some((_, record)) = held.iter().find(|(file, _)| *file == name) else { panic!("an admitted run this test does not hold: {name}") };
        assert_eq!(verify(record).map(|verified| verified.head.seq + 1), Ok(entries), "{name}");
    }
}

// what this catches (card d1ae5a0e): a record that admits someone who no longer holds a seat, or does not admit
// someone who does. The same holder claiming her card again (old vouch taken back, new one given, one pass); a
// card another worker took; a key changed under the same claim; a holder with no proven key and the keeper's own
// key on a seat card (neither vouched); a pass cut short between taking back and giving (the next pass gives, and
// takes nothing back twice); a vouch that names no work left alone; and a settled record giving an empty pass.
#[test]
fn the_keepers_pass_is_the_difference_between_the_record_and_the_board() {
    use crate::admission::Holding;
    use crate::keeper::{Grant, Held, Holder, Seat, Unseated};
    let vectors = vectors();
    let (keeper, analyst, reviewer) = (key(&vectors, "person"), key(&vectors, "analyst"), key(&vectors, "reviewer"));
    let spelled = |of: &SigningKey| serde_json::to_value(crate::Unpadded(Signs::key(of))).expect("a key");
    let (card, other_card) = (uuid::Uuid::from_u128(7), uuid::Uuid::from_u128(8));
    let claim = uuid::Uuid::from_u128;
    let mut record = String::new();
    let mut head: Option<Head> = None;
    let mut second = 0_u32;
    let mut write = |record: &mut String, kind: &str, body: Value| -> Head {
        let Value::Object(body) = body else { panic!("a body is an object") };
        second += 1;
        let at = format!("2027-01-02T00:00:{second:02}Z");
        let (line, written) = next(head.as_ref(), Draft { run: "kept.1", at: &at, by: "keeper", kind, body }, &keeper).expect("it signs");
        record.push_str(&line);
        record.push('\n');
        head = Some(written);
        written
    };
    let vouch = |of: &SigningKey, seat: &str, work: Holding| serde_json::json!({ "identity": seat, "key": spelled(of), "seat": seat, "work": work });
    let pass = |record: &str, seats: &[Seat<'_>]| {
        let admission = verify(record).expect("the record holds").admission;
        admission.pass(seats, admission.at()).expect("each seat and card listed once")
    };
    let seat = |held: Held| Seat { seat: "analyst", card, held };
    let who = uuid::Uuid::from_u128(40);
    let by = |claim: uuid::Uuid, of: Option<&SigningKey>| Held::By(Holder { who, claim, key: of.map(Signs::key) });
    let grant = |of: &SigningKey, claim: uuid::Uuid| Grant { identity: who, seat: "analyst".to_owned(), key: Signs::key(of), work: Holding { card, claim } };
    let zero = format!("sha256:{}", "0".repeat(64));
    write(&mut record, "opened", serde_json::json!({ "order": zero, "recipe": zero }));
    // by hand, naming no work: never the pass's to take back
    write(&mut record, "vouched", serde_json::json!({ "identity": "reviewer", "key": spelled(&reviewer), "seat": "reviewer" }));

    // she holds the card with a proven key and no vouch: one grant
    let first = pass(&record, &[seat(by(claim(1), Some(&analyst)))]);
    assert_eq!((first.withdraw.len(), first.grant.as_slice(), first.unseated.len()), (0, [grant(&analyst, claim(1))].as_slice(), 0));
    let given = write(&mut record, "vouched", vouch(&analyst, "analyst", Holding { card, claim: claim(1) }));
    assert!(pass(&record, &[seat(by(claim(1), Some(&analyst)))]).settled(), "settled: the same pass again writes nothing");

    // the same holder claims again: the old vouch is taken back and the new claim vouched, in one pass
    let again = pass(&record, &[seat(by(claim(2), Some(&analyst)))]);
    assert_eq!((again.withdraw.as_slice(), again.grant.as_slice()), ([given.id].as_slice(), [grant(&analyst, claim(2))].as_slice()));
    // another worker took the card; her key changed under the same claim; the card carries another seat
    assert_eq!(pass(&record, &[seat(by(claim(3), Some(&reviewer)))]).grant, [grant(&reviewer, claim(3))]);
    assert_eq!(pass(&record, &[seat(by(claim(1), Some(&reviewer)))]).withdraw, [given.id], "a changed key under the same claim");
    assert_eq!(pass(&record, &[Seat { seat: "builder", card, held: by(claim(1), Some(&analyst)) }]).withdraw, [given.id], "another seat on the same card");
    // released, or a card that is none of the run's seats: taken back, nothing given
    let released = pass(&record, &[seat(Held::Vacant)]);
    assert_eq!((released.withdraw.as_slice(), released.grant.len()), ([given.id].as_slice(), 0));
    assert_eq!(pass(&record, &[Seat { seat: "analyst", card: other_card, held: Held::Vacant }]).withdraw, [given.id]);

    // no proven key, and the keeper's own key on a seat: held, said, never vouched
    let unproven = pass(&record, &[seat(by(claim(2), None))]);
    assert_eq!((unproven.grant.len(), unproven.unseated.as_slice()), (0, [("analyst".to_owned(), Unseated::NoProvenKey)].as_slice()));
    assert_eq!(pass(&record, &[seat(by(claim(2), Some(&keeper)))]).unseated, [("analyst".to_owned(), Unseated::KeeperHolds)]);

    // cut short after the taking back: the record admits fewer, and the next pass only gives
    write(&mut record, "withdrew", serde_json::json!({ "entry": given.id.to_string(), "reason": "claimed again" }));
    let resumed = pass(&record, &[seat(by(claim(2), Some(&analyst)))]);
    assert_eq!((resumed.withdraw.len(), resumed.grant.as_slice()), (0, [grant(&analyst, claim(2))].as_slice()));
    // two vouches for one standing: one stands, the other is taken back
    write(&mut record, "vouched", vouch(&analyst, "analyst", Holding { card, claim: claim(2) }));
    let twin = write(&mut record, "vouched", vouch(&analyst, "analyst", Holding { card, claim: claim(2) }));
    assert_eq!(pass(&record, &[seat(by(claim(2), Some(&analyst)))]).withdraw, [twin.id]);

    // a seat or a card listed twice is no pass at all (Codex on #6820: two identical rows granted twice, then
    // withdrew and granted again on every pass)
    let admission = verify(&record).expect("the record holds").admission;
    let twice = [seat(by(claim(2), Some(&analyst))), seat(by(claim(2), Some(&analyst)))];
    assert_eq!(admission.pass(&twice, admission.at()), Err(crate::keeper::ListedTwice));
    let one_card = [seat(Held::Vacant), Seat { seat: "builder", card, held: Held::Vacant }];
    assert_eq!(admission.pass(&one_card, admission.at()), Err(crate::keeper::ListedTwice));
    // a vouch with an end, and a pass timed after it with no entry written since: it no longer stands, she is
    // vouched again once, and the pass after that is settled
    let timed = serde_json::json!({ "identity": "builder", "key": spelled(&reviewer), "seat": "builder", "work": Holding { card: other_card, claim: claim(9) }, "until": "2027-01-02T00:01:00Z" });
    write(&mut record, "vouched", timed);
    let builder = [seat(by(claim(2), Some(&analyst))), Seat { seat: "builder", card: other_card, held: by(claim(9), Some(&reviewer)) }];
    let admission = verify(&record).expect("the record holds").admission;
    assert!(admission.pass(&builder, admission.at()).expect("listed once").withdraw.len() == 1, "only the twin: the timed vouch stands at the record's last entry");
    let later = crate::Time::read("2027-01-02T00:02:00Z").expect("a time");
    let lapsed = admission.pass(&builder, later).expect("listed once");
    assert_eq!(lapsed.grant, [Grant { identity: who, seat: "builder".to_owned(), key: Signs::key(&reviewer), work: Holding { card: other_card, claim: claim(9) } }]);
    write(&mut record, "withdrew", serde_json::json!({ "entry": twin.id.to_string(), "reason": "twin" }));
    write(&mut record, "vouched", vouch(&reviewer, "builder", Holding { card: other_card, claim: claim(9) }));
    let admission = verify(&record).expect("the record holds").admission;
    assert!(admission.pass(&builder, later).expect("listed once").settled(), "renewed once, then nothing");
}
