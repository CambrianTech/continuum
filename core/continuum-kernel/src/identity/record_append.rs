//! **One writer from the record as it stands to her entry on disk.**
//!
//! A run record is a file several identities append to (`continuum-workspec`, "Run record"). An entry names the
//! one before it, so an append is a read of the whole record and a write that is only right if nothing was
//! written in between. [`RecordSigner::append`] is that one step: it takes the record's own lock, verifies
//! every line already there, refuses a record that does not hold or that belongs to another run, signs her
//! entry after its head and writes it as one line, and the lock is let go only once the line is on the drive.
//! The signing never leaves this call: a caller gives what she did and gets back where it landed.
//!
//! A worker's entry also rests on the work she holds: what she holds is asked while the record is locked
//! ([`Standing::Holder`]), and a vouch her keeper gave for one claim on a work card does not carry her entry
//! once that claim is over, even before the keeper withdraws it.
//!
//! Holding a valid chain says the file was not altered, and says nothing about who may write to it: whose keys
//! a reader trusts is the reader's trust file. So what comes back names the key that signed, and no more.

use std::io::{Read, Seek, SeekFrom, Write};
use std::path::Path;

use continuum_host::durable;
use continuum_workspec::admission::{Binding, Holding};
use continuum_workspec::record::{next, verify, Broken, Draft, Head, Why};
use continuum_workspec::{NotCanonical, Signs, PUBLIC_KEY_LEN};
use serde_json::{Map, Value};

use super::record_signer::RecordSigner;

/// Why she is not holding the work her entry is written for.
#[derive(Debug, thiserror::Error)]
pub enum NotHolding {
    #[error("no live claim of hers is on that work card")]
    NotHeld,
    #[error("what she holds could not be read")]
    Unread(#[source] Box<dyn std::error::Error + Send + Sync>),
}

/// In what standing an entry is written to a record that already stands.
pub enum Standing<'a> {
    /// As the record's keeper, who holds no work card for it. Any other signer is refused.
    Keeper,
    /// As a worker on held work. Asked once, while the record is locked and after the record's own rule has
    /// admitted the entry: what she holds at that moment, never what she held when she began the call.
    Holder(&'a (dyn Fn() -> Result<Holding, NotHolding> + Sync)),
}

/// What she did, to be written as the next entry of `run`.
pub struct Entry<'a> {
    /// The run she believes the record is: checked against the run its first entry opened.
    pub run: &'a str,
    pub kind: &'a str,
    pub body: Map<String, Value>,
    pub standing: Standing<'a>,
}

/// Her entry, on the drive.
#[derive(Debug, PartialEq, Eq)]
pub struct Appended {
    /// The record's head now: her entry's place and id.
    pub head: Head,
    /// The public key that signed it, for a trust file to bind to her id.
    pub key: [u8; PUBLIC_KEY_LEN],
}

/// The bytes of `held` before the line `broken` names, where the record held that far.
fn holding(held: &str, broken: &Broken) -> u64 {
    match broken.held {
        Some(_) => held.split_inclusive('\n').take(broken.line.saturating_sub(1)).map(str::len).sum::<usize>() as u64,
        None => 0,
    }
}

/// Nothing was written.
#[derive(Debug, thiserror::Error)]
pub enum AppendRefusal {
    /// `broken.held` is its last good entry and `holds_to` the byte that entry's line ends at, for whoever
    /// keeps the record to recover from: nothing here truncates or repairs, since a torn write and an edit
    /// look the same from the bytes.
    #[error("the record does not hold: {broken}")]
    Broken { broken: Broken, holds_to: u64 },
    #[error("the record is run `{record}`, not the run this entry names")]
    OtherRun { record: String },
    /// An entry continues a record its keeper opened ([`RecordSigner::open`]); it never begins one.
    #[error("there is no record here to continue: its keeper opens it")]
    NoRecord,
    /// The record holds and this mind may not write this entry to it: its keeper has not vouched her key, or
    /// not for this seat, or the vouch has ended (spec, "Who may write to a record").
    #[error("this entry may not be written here: {0}")]
    NotAdmitted(Why),
    /// She wrote as the keeper and the record's keeper is another key.
    #[error("this record is kept by another: only its keeper writes without held work")]
    NotKeeper,
    #[error("this entry is written for work she does not hold: {0}")]
    NotHolding(#[source] NotHolding),
    /// The record admits her key, under a vouch its keeper gave for other held work: another card, or an
    /// earlier claim on this one. The keeper vouches the claim she holds now.
    #[error("the vouch that admits her was given for other held work: the keeper vouches the claim she holds now")]
    HeldElsewhere,
    #[error("the entry cannot be written canonically: {0}")]
    NotCanonical(#[from] NotCanonical),
    #[error("the record is not valid UTF-8 text")]
    NotText,
    #[error(transparent)]
    Io(#[from] std::io::Error),
}

/// What a write means to do with the file it holds locked.
enum Intent {
    /// The keeper's: the file may be made, and an empty one is begun.
    Begin,
    /// A writer's: the file stands and holds a record, or nothing is written.
    Continue,
}

/// The record file a write holds locked, and what it means to do there.
struct Held<'a> {
    lock: durable::Lock,
    record: &'a Path,
    intent: Intent,
}

impl RecordSigner {
    /// Begin the record at `record` as its keeper: the `opened` entry of `run`, signed by this mind's key,
    /// which every later writer's admission then rests on. A record already begun is refused.
    pub fn open(&self, record: &Path, run: &str, body: Map<String, Value>) -> Result<Appended, AppendRefusal> {
        // the lock is on the record itself, so its lock and its bytes are one file and nothing is left beside it
        self.write(Held { lock: durable::lock_path(record, true)?, record, intent: Intent::Begin }, Entry { run, kind: "opened", body, standing: Standing::Keeper })
    }

    /// Append `entry` to the record at `record` as this mind, waiting for any other writer of it. The record
    /// is one its keeper already opened: nothing is made here, and whether there is a record to continue is
    /// read from the file this call holds locked, never from a look taken before the lock (Codex on #6806: a
    /// file removed, emptied or replaced in between would otherwise be created, or begun by an entry that may
    /// only continue). A record whose last line has no line end is continued on a new line. A refusal leaves
    /// the file's bytes as they were.
    pub fn append(&self, record: &Path, entry: Entry<'_>) -> Result<Appended, AppendRefusal> {
        match durable::lock_standing(record)? {
            Some(lock) => self.write(Held { lock, record, intent: Intent::Continue }, entry),
            None => Err(AppendRefusal::NoRecord),
        }
    }

    fn write(&self, held: Held<'_>, entry: Entry<'_>) -> Result<Appended, AppendRefusal> {
        let Held { lock, record, intent } = held;
        let mut file = lock.file();
        let mut held = Vec::new();
        file.seek(SeekFrom::Start(0))?;
        file.read_to_end(&mut held)?;
        let held = std::str::from_utf8(&held).map_err(|_| AppendRefusal::NotText)?;
        let before = match held.is_empty() {
            true if matches!(intent, Intent::Continue) => return Err(AppendRefusal::NoRecord),
            true => None,
            false => {
                let verified = verify(held).map_err(|broken| AppendRefusal::Broken { holds_to: holding(held, &broken), broken })?;
                if verified.run != entry.run {
                    return Err(AppendRefusal::OtherRun { record: verified.run });
                }
                Some(verified)
            }
        };
        let (now, by) = (chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true), self.persona().as_uuid().to_string()); // cold: one entry being written
        // a record's time does not go backwards, and another node's clock may be ahead of this one: what this
        // node knows then is that its entry is not before the last, and it says so
        let at = match before.as_ref().map(|verified| verified.admission.at().to_string()) { // cold: one entry being written
            Some(last) if now < last => last,
            _ => now,
        };
        let (mut line, head) = next(before.as_ref().map(|verified| &verified.head), Draft { run: entry.run, at: &at, by: &by, kind: entry.kind, body: entry.body }, self)?;
        // judged as a reader will judge it, before a byte is written: only `opened` begins a record, and
        // after it only a key the record admits writes, and only what it may
        match &before {
            None => drop(verify(&line).map_err(|broken| AppendRefusal::Broken { broken, holds_to: 0 })?),
            Some(verified) => {
                let admitted = verified.admits(&line).map_err(AppendRefusal::NotAdmitted)?;
                match entry.standing {
                    Standing::Keeper if Signs::key(self) == *verified.admission.keeper() => {}
                    Standing::Keeper => return Err(AppendRefusal::NotKeeper),
                    Standing::Holder(holds) => {
                        let held = holds().map_err(AppendRefusal::NotHolding)?;
                        // only the vouches the rule admitted this entry by: one for another seat, or given
                        // after the claim it rests on, does not stand in for them (Codex on #6812)
                        if verified.binding(&admitted, &held) == Binding::Elsewhere {
                            return Err(AppendRefusal::HeldElsewhere);
                        }
                    }
                }
            }
        }
        line.push('\n');
        if before.is_some() && !held.ends_with('\n') {
            line.insert(0, '\n');
        }
        file.seek(SeekFrom::End(0))?;
        file.write_all(line.as_bytes())?;
        match before {
            // a record that already had a durable name needs only its new bytes on the drive
            Some(_) => file.sync_data()?,
            None => durable::fence(file, record)?,
        }
        Ok(Appended { head, key: Signs::key(self) })
    }
}

#[cfg(test)]
mod tests {
    use continuum_workspec::admission::Refused;

    use super::super::PeerId;
    use super::*;

    fn opened() -> Map<String, Value> {
        let id = format!("sha256:{}", "0".repeat(64));
        Map::from_iter([("order".to_owned(), Value::String(id.clone())), ("recipe".to_owned(), Value::String(id))])
    }

    fn vouch(whom: &RecordSigner) -> Map<String, Value> {
        let key = serde_json::to_value(continuum_workspec::Unpadded(Signs::key(whom))).expect("a key as the spec spells it");
        Map::from_iter([("identity".to_owned(), Value::from(whom.persona().as_uuid().to_string())), ("key".to_owned(), key)])
    }

    /// The work a test's worker holds: one card, one claim.
    const HELD: Holding = Holding { card: uuid::Uuid::from_u128(7), claim: uuid::Uuid::from_u128(1) };

    fn holds() -> Result<Holding, NotHolding> {
        Ok(HELD)
    }

    fn noted(what: u64) -> Map<String, Value> {
        Map::from_iter([("step".to_owned(), Value::from(what))])
    }

    /// Two minds' signers under one home.
    fn two(home: &Path) -> (RecordSigner, RecordSigner) {
        (RecordSigner::of(home, PeerId::new()).expect("one mind's signer"), RecordSigner::of(home, PeerId::new()).expect("another's"))
    }

    // what this catches: two writers reading the same head and both appending after it (a fork: the record no
    // longer verifies), an entry lost, an entry signed by the wrong mind's key, `by` not being her id, or a mind
    // the keeper never vouched writing to the run.
    #[test]
    fn two_minds_appending_at_once_leave_one_chain_that_verifies() {
        let home = tempfile::tempdir().expect("a home");
        let (one, other) = two(home.path());
        let record = home.path().join("run.jsonl");
        // nobody continues a record that was never opened, and asking leaves nothing behind
        assert!(matches!(one.append(&record, Entry { run: "r.1", kind: "noted", body: noted(0), standing: Standing::Keeper }), Err(AppendRefusal::NoRecord)));
        assert!(!record.exists());
        let first = one.open(&record, "r.1", opened()).expect("opened");
        assert!(matches!(other.open(&record, "r.1", opened()), Err(AppendRefusal::NotAdmitted(Why::Refused(Refused::OpenedAgain)))));
        assert_eq!((first.head.seq, first.key), (0, Signs::key(&one)));
        // the other mind is not yet in this run: her entry is refused and the record is as it was
        let whole = std::fs::read(&record).expect("one line");
        assert!(matches!(other.append(&record, Entry { run: "r.1", kind: "noted", body: noted(0), standing: Standing::Holder(&holds) }), Err(AppendRefusal::NotAdmitted(Why::Refused(Refused::Unvouched)))));
        assert_eq!(std::fs::read(&record).expect("unchanged"), whole);
        one.append(&record, Entry { run: "r.1", kind: "vouched", body: vouch(&other), standing: Standing::Keeper }).expect("the keeper vouches her");
        std::thread::scope(|both| {
            for who in [&one, &other] {
                let record = &record;
                both.spawn(move || (0..20).for_each(|step| {
                    let _appended = who.append(record, Entry { run: "r.1", kind: "noted", body: noted(step), standing: Standing::Holder(&holds) }).expect("appended");
                }));
            }
        });
        let text = std::fs::read_to_string(&record).expect("the record");
        let verified = verify(&text).expect("one chain");
        assert_eq!((verified.head.seq, verified.run.as_str()), (41, "r.1"));
        let (ones, others) = (verified.signers.iter().filter(|key| **key == Signs::key(&one)).count(), verified.signers.iter().filter(|key| **key == Signs::key(&other)).count());
        assert_eq!((ones, others), (22, 20), "each entry signed by the mind who appended it");
        assert!(text.contains(&format!("\"by\":\"{}\"", one.persona().as_uuid())), "and says who by her id");
    }

    // what this catches: an append to a record of another run, to a record someone edited, or a first entry
    // that is not `opened`, each of which must write nothing; a record whose last line has no line end
    // continued on that same line; and a torn last line truncated, repaired or appended after.
    // what this catches (Codex on #6806): an append that begins a record. It looked for the file, then locked
    // it with a call that creates, and took an empty file as leave to start: so a record removed or emptied
    // between the look and the lock was made anew by a writer, or begun by an `opened` nobody's keeper wrote.
    // Absent, empty, `opened` through append, and emptied while the append waits for the lock.
    #[test]
    fn an_append_never_begins_a_record_whatever_happens_before_it_holds_the_lock() {
        let home = tempfile::tempdir().expect("a home");
        let (one, _) = two(home.path());
        let record = home.path().join("run.jsonl");
        let beginning = || Entry { run: "r.1", kind: "opened", body: opened(), standing: Standing::Keeper };
        assert!(matches!(one.append(&record, beginning()), Err(AppendRefusal::NoRecord)));
        assert!(!record.exists(), "an absent record is not made by looking for it");
        std::fs::write(&record, b"").expect("an empty file");
        assert!(matches!(one.append(&record, beginning()), Err(AppendRefusal::NoRecord)));
        assert_eq!(std::fs::metadata(&record).expect("still there").len(), 0, "an empty file is not begun by an append");
        one.open(&record, "r.1", opened()).expect("its keeper opens it");
        let begun = std::fs::read(&record).expect("read");
        assert!(matches!(one.append(&record, beginning()), Err(AppendRefusal::NotAdmitted(Why::Refused(Refused::OpenedAgain)))));
        assert_eq!(std::fs::read(&record).expect("unchanged"), begun);
        // another holder empties the record while the append waits: what the append reads is the file it locked
        // the record is emptied and only then released, so whenever the append arrives it takes the lock after
        // the emptying and must judge the file it then holds. It says when it starts so that it usually arrives
        // first; no event tells a holder that another is waiting on its lock, so that order is not forced here
        let holder = durable::lock_path(&record, true).expect("held by another");
        let (started, start) = std::sync::mpsc::channel();
        std::thread::scope(|waiting| {
            let append = waiting.spawn(|| {
                started.send(()).expect("the holder listens");
                one.append(&record, Entry { run: "r.1", kind: "noted", body: noted(0), standing: Standing::Keeper })
            });
            start.recv().expect("the append started");
            holder.file().set_len(0).expect("emptied under the lock");
            drop(holder);
            assert!(matches!(append.join().expect("joined"), Err(AppendRefusal::NoRecord)));
        });
        assert_eq!(std::fs::metadata(&record).expect("still there").len(), 0);
        // a name that is not a regular file is refused by the lock and never read
        let folder = home.path().join("folder");
        std::fs::create_dir(&folder).expect("a directory");
        assert!(matches!(one.append(&folder, Entry { run: "r.1", kind: "noted", body: noted(0), standing: Standing::Keeper }), Err(AppendRefusal::Io(_))));
    }

    #[test]
    fn a_refused_append_writes_nothing_and_a_last_line_without_its_end_is_continued() {
        let home = tempfile::tempdir().expect("a home");
        let (one, _) = two(home.path());
        let record = home.path().join("run.jsonl");
        let beginning = Held { lock: durable::lock_path(&record, true).expect("locked"), record: &record, intent: Intent::Begin };
        assert!(matches!(one.write(beginning, Entry { run: "r.1", kind: "noted", body: noted(0), standing: Standing::Keeper }), Err(AppendRefusal::Broken { holds_to: 0, .. })), "a record begins with opened");
        assert_eq!(std::fs::read(&record).expect("left empty").len(), 0);
        one.open(&record, "r.1", opened()).expect("opened");

        let whole = std::fs::read_to_string(&record).expect("one line");
        assert!(matches!(one.append(&record, Entry { run: "r.2", kind: "noted", body: noted(0), standing: Standing::Keeper }), Err(AppendRefusal::OtherRun { record }) if record == "r.1"));
        assert_eq!(std::fs::read_to_string(&record).expect("unchanged"), whole);

        std::fs::write(&record, whole.trim_end()).expect("the line end removed, as an editor or a copy may");
        let after = one.append(&record, Entry { run: "r.1", kind: "noted", body: noted(1), standing: Standing::Keeper }).expect("continued on a new line");
        let text = std::fs::read_to_string(&record).expect("two lines");
        assert_eq!((verify(&text).expect("holds").head, text.lines().count()), (after.head, 2));

        let edited = text.replacen("\"step\":1", "\"step\":2", 1);
        std::fs::write(&record, &edited).expect("an entry altered after it was signed");
        let first_line = edited.find('\n').expect("two lines") as u64 + 1;
        assert!(matches!(one.append(&record, Entry { run: "r.1", kind: "noted", body: noted(3), standing: Standing::Keeper }), Err(AppendRefusal::Broken { broken, holds_to }) if broken.line == 2 && broken.held.is_some_and(|good| good.seq == 0) && holds_to == first_line));
        assert_eq!(std::fs::read_to_string(&record).expect("unchanged"), edited);

        // a write the drive stopped part way: the bytes stay, every append is refused, and what holds is named
        let torn = format!("{whole}{}", &text[whole.len()..text.len() - 40]);
        std::fs::write(&record, &torn).expect("half a line");
        assert!(matches!(one.append(&record, Entry { run: "r.1", kind: "noted", body: noted(4), standing: Standing::Keeper }), Err(AppendRefusal::Broken { broken, holds_to }) if broken.line == 2 && holds_to == whole.len() as u64));
        assert_eq!(std::fs::read_to_string(&record).expect("kept as found"), torn);
    }

    // what this catches: a vouch outliving the claim it was given for. She releases the card, or loses it and
    // claims it again, and the keeper's withdrawal has not arrived: without this her old vouch still writes
    // (Codex on a09f6d60: a delayed revoke after a reclaim). Also a worker passing as the keeper, and what she
    // holds being asked before the record's own rule has admitted her.
    #[test]
    fn a_vouch_given_for_one_claim_carries_no_entry_once_she_holds_another() {
        let home = tempfile::tempdir().expect("a home");
        let (keeper, worker) = two(home.path());
        let record = home.path().join("run.jsonl");
        keeper.open(&record, "r.1", opened()).expect("opened");
        let (again, elsewhere) = (Holding { claim: uuid::Uuid::from_u128(2), ..HELD }, Holding { card: uuid::Uuid::from_u128(8), ..HELD });
        let bound = |to: Holding| {
            let mut body = vouch(&worker);
            body.insert("work".to_owned(), serde_json::to_value(to).expect("a holding as the body writes it"));
            body
        };
        let write = |holds: &(dyn Fn() -> Result<Holding, NotHolding> + Sync)| worker.append(&record, Entry { run: "r.1", kind: "noted", body: noted(0), standing: Standing::Holder(holds) });
        // not admitted yet: the record refuses her before anyone is asked what she holds
        let asked = std::sync::atomic::AtomicBool::new(false);
        let counted = || {
            asked.store(true, std::sync::atomic::Ordering::SeqCst);
            Ok(HELD)
        };
        assert!(matches!(write(&counted), Err(AppendRefusal::NotAdmitted(Why::Refused(Refused::Unvouched)))));
        assert!(!asked.load(std::sync::atomic::Ordering::SeqCst), "her holding is read only for an entry the record admits");

        keeper.append(&record, Entry { run: "r.1", kind: "vouched", body: bound(HELD), standing: Standing::Keeper }).expect("vouched for card 7, claim 1");
        write(&holds).expect("she holds what the vouch was given for");
        let whole = std::fs::read(&record).expect("three lines");
        assert!(matches!(write(&|| Ok(again)), Err(AppendRefusal::HeldElsewhere)), "the same card claimed again is another claim");
        assert!(matches!(write(&|| Ok(elsewhere)), Err(AppendRefusal::HeldElsewhere)), "another card");
        assert!(matches!(write(&|| Err(NotHolding::NotHeld)), Err(AppendRefusal::NotHolding(NotHolding::NotHeld))), "nothing held");
        assert!(matches!(worker.append(&record, Entry { run: "r.1", kind: "noted", body: noted(0), standing: Standing::Keeper }), Err(AppendRefusal::NotKeeper)));
        assert_eq!(std::fs::read(&record).expect("unchanged"), whole, "a refusal writes nothing");

        // the keeper vouches the claim she holds now; the old vouch, not yet withdrawn, still carries nothing else
        keeper.append(&record, Entry { run: "r.1", kind: "vouched", body: bound(again), standing: Standing::Keeper }).expect("vouched for claim 2");
        write(&|| Ok(again)).expect("her new claim, vouched");
        assert!(matches!(write(&|| Ok(elsewhere)), Err(AppendRefusal::HeldElsewhere)));
        assert_eq!(verify(&std::fs::read_to_string(&record).expect("the record")).expect("one chain").head.seq, 4);
    }

    // what this catches: held work judged against ANY of her standing vouches instead of the ones the rule
    // admitted the entry by (Codex on #6812 at 749a22baec): a vouch for another seat, or one given after the
    // claim she acts under, satisfying a binding that is over.
    #[test]
    fn work_is_bound_by_the_vouches_an_entry_rests_on_and_no_others() {
        let home = tempfile::tempdir().expect("a home");
        let (keeper, worker) = two(home.path());
        let record = home.path().join("run.jsonl");
        keeper.open(&record, "r.1", opened()).expect("opened");
        let again = Holding { claim: uuid::Uuid::from_u128(2), ..HELD };
        let vouched = |seat: &str, work: Holding| {
            let mut body = vouch(&worker);
            body.insert("seat".to_owned(), Value::from(seat));
            body.insert("work".to_owned(), serde_json::to_value(work).expect("a holding as the body writes it"));
            keeper.append(&record, Entry { run: "r.1", kind: "vouched", body, standing: Standing::Keeper }).expect("vouched");
        };
        let from = |kind: &'static str, holding: Holding| {
            let body = Map::from_iter([("seat".to_owned(), Value::from("coder"))]);
            worker.append(&record, Entry { run: "r.1", kind, body, standing: Standing::Holder(&move || Ok(holding)) })
        };
        vouched("coder", HELD);
        from("claimed", HELD).expect("claimed under the vouch for claim 1");
        from("noted", HELD).expect("acts from the seat on the work it was vouched for");

        // another seat, vouched for the claim she holds now: what she does from `coder` does not rest on it
        vouched("analyst", again);
        assert!(matches!(from("noted", again), Err(AppendRefusal::HeldElsewhere)), "a vouch for another seat");
        // the same seat vouched again for her new claim: her standing claim was made before it
        vouched("coder", again);
        assert!(matches!(from("noted", again), Err(AppendRefusal::HeldElsewhere)), "a vouch given after the claim she acts under");
        // she claims the seat again, under the vouch for the work she holds, and acts
        from("claimed", again).expect("claimed again");
        from("noted", again).expect("and acts on it");
        assert_eq!(verify(&std::fs::read_to_string(&record).expect("the record")).expect("one chain").head.seq, 7);
    }
}
