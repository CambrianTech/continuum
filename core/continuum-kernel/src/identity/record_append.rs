//! **One writer from the record as it stands to her entry on disk.**
//!
//! A run record is a file several identities append to (`continuum-workspec`, "Run record"). An entry names the
//! one before it, so an append is a read of the whole record and a write that is only right if nothing was
//! written in between. [`RecordSigner::append`] is that one step: it takes the record's own lock, verifies
//! every line already there, refuses a record that does not hold or that belongs to another run, signs her
//! entry after its head and writes it as one line, and the lock is let go only once the line is on the drive.
//! The signing never leaves this call: a caller gives what she did and gets back where it landed.
//!
//! Holding a valid chain says the file was not altered, and says nothing about who may write to it: whose keys
//! a reader trusts is the reader's trust file. So what comes back names the key that signed, and no more.

use std::io::{Read, Seek, SeekFrom, Write};
use std::path::Path;

use continuum_host::durable;
use continuum_workspec::record::{next, verify, Broken, Draft, Head};
use continuum_workspec::{NotCanonical, Signs, PUBLIC_KEY_LEN};
use serde_json::{Map, Value};

use super::record_signer::RecordSigner;

/// What she did, to be written as the next entry of `run`.
#[derive(Debug)]
pub struct Entry<'a> {
    /// The run she believes the record is: checked against the run its first entry opened.
    pub run: &'a str,
    pub kind: &'a str,
    pub body: Map<String, Value>,
}

/// Her entry, on the drive.
#[derive(Debug, PartialEq, Eq)]
pub struct Appended {
    /// The record's head now: her entry's place and id.
    pub head: Head,
    /// The public key that signed it, for a trust file to bind to her id.
    pub key: [u8; PUBLIC_KEY_LEN],
}

/// Where a record that does not hold stops holding: its last good entry, and the byte its line ends at.
#[derive(Debug, PartialEq, Eq)]
pub struct Boundary {
    pub head: Head,
    pub bytes: u64,
}

impl Boundary {
    /// The lines of `held` before the one `broken` names, if there are any and they hold on their own.
    fn before(held: &str, broken: &Broken) -> Option<Self> {
        let good: usize = held.split_inclusive('\n').take(broken.line.checked_sub(1)?).map(str::len).sum();
        let head = verify(held.get(..good)?).ok()?.head;
        Some(Self { head, bytes: good as u64 })
    }
}

/// Nothing was written.
#[derive(Debug, thiserror::Error)]
pub enum AppendRefusal {
    /// `verified` is how much of it does hold, for whoever keeps the record to recover from: nothing here
    /// truncates or repairs, since a torn write and an edit look the same from the bytes.
    #[error("the record does not hold: {broken}")]
    Broken { broken: Broken, verified: Option<Boundary> },
    #[error("the record is run `{record}`, not the run this entry names")]
    OtherRun { record: String },
    #[error("the entry cannot be written canonically: {0}")]
    NotCanonical(#[from] NotCanonical),
    #[error("the record is not valid UTF-8 text")]
    NotText,
    #[error(transparent)]
    Io(#[from] std::io::Error),
}

impl RecordSigner {
    /// Append `entry` to the record at `record` as this mind, waiting for any other writer of it. The first
    /// entry of a new record must be `opened`; a record whose last line has no line end is continued on a new
    /// line. A refusal leaves the file's bytes as they were (a record that did not exist is left empty).
    pub fn append(&self, record: &Path, entry: Entry<'_>) -> Result<Appended, AppendRefusal> {
        // the lock is on the record itself, so its lock and its bytes are one file and nothing is left beside it
        let lock = durable::lock_path(record, true)?;
        let mut file = lock.file();
        let mut held = Vec::new();
        file.seek(SeekFrom::Start(0))?;
        file.read_to_end(&mut held)?;
        let held = std::str::from_utf8(&held).map_err(|_| AppendRefusal::NotText)?;
        let before = match held.is_empty() {
            true => None,
            false => {
                let verified = verify(held).map_err(|broken| AppendRefusal::Broken { verified: Boundary::before(held, &broken), broken })?;
                if verified.run != entry.run {
                    return Err(AppendRefusal::OtherRun { record: verified.run });
                }
                Some(verified.head)
            }
        };
        let (at, by) = (chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true), self.persona().as_uuid().to_string()); // cold: one entry being written
        let (mut line, head) = next(before.as_ref(), Draft { run: entry.run, at: &at, by: &by, kind: entry.kind, body: entry.body }, self)?;
        line.push('\n');
        if before.is_none() {
            // only `opened` begins a record: judged by the verifier itself before a byte is written
            verify(&line).map_err(|broken| AppendRefusal::Broken { broken, verified: None })?;
        } else if !held.ends_with('\n') {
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
    use continuum_host::private_file::PrivateRefusal;

    use super::super::PeerId;
    use super::*;

    fn opened() -> Map<String, Value> {
        let id = format!("sha256:{}", "0".repeat(64));
        Map::from_iter([("order".to_owned(), Value::String(id.clone())), ("recipe".to_owned(), Value::String(id))])
    }

    fn noted(what: u64) -> Map<String, Value> {
        Map::from_iter([("step".to_owned(), Value::from(what))])
    }

    /// Two minds' signers under one home, or `None` on an OS whose private file is not verified yet.
    fn two(home: &Path) -> Option<(RecordSigner, RecordSigner)> {
        match (RecordSigner::of(home, PeerId::new()), RecordSigner::of(home, PeerId::new())) {
            (Ok(one), Ok(other)) => Some((one, other)),
            (Err(PrivateRefusal::Unsupported), _) => None,
            (one, other) => panic!("signers: {:?} {:?}", one.err(), other.err()),
        }
    }

    // what this catches: two writers reading the same head and both appending after it (a fork: the record no
    // longer verifies), an entry lost, an entry signed by the wrong mind's key, or `by` not being her id.
    #[test]
    fn two_minds_appending_at_once_leave_one_chain_that_verifies() {
        let home = tempfile::tempdir().expect("a home");
        let Some((one, other)) = two(home.path()) else { return };
        let record = home.path().join("run.jsonl");
        let first = one.append(&record, Entry { run: "r.1", kind: "opened", body: opened() }).expect("opened");
        assert_eq!((first.head.seq, first.key), (0, Signs::key(&one)));
        std::thread::scope(|both| {
            for who in [&one, &other] {
                let record = &record;
                both.spawn(move || (0..20).for_each(|step| drop(who.append(record, Entry { run: "r.1", kind: "noted", body: noted(step) }).expect("appended"))));
            }
        });
        let text = std::fs::read_to_string(&record).expect("the record");
        let verified = verify(&text).expect("one chain");
        assert_eq!((verified.head.seq, verified.run.as_str()), (40, "r.1"));
        let (ones, others) = (verified.signers.iter().filter(|key| **key == Signs::key(&one)).count(), verified.signers.iter().filter(|key| **key == Signs::key(&other)).count());
        assert_eq!((ones, others), (21, 20), "each entry signed by the mind who appended it");
        assert!(text.contains(&format!("\"by\":\"{}\"", one.persona().as_uuid())), "and says who by her id");
    }

    // what this catches: an append to a record of another run, to a record someone edited, or a first entry
    // that is not `opened`, each of which must write nothing; a record whose last line has no line end
    // continued on that same line; and a torn last line truncated, repaired or appended after.
    #[test]
    fn a_refused_append_writes_nothing_and_a_last_line_without_its_end_is_continued() {
        let home = tempfile::tempdir().expect("a home");
        let Some((one, _)) = two(home.path()) else { return };
        let record = home.path().join("run.jsonl");
        assert!(matches!(one.append(&record, Entry { run: "r.1", kind: "noted", body: noted(0) }), Err(AppendRefusal::Broken { verified: None, .. })), "a record begins with opened");
        assert_eq!(std::fs::read(&record).expect("left empty").len(), 0);
        one.append(&record, Entry { run: "r.1", kind: "opened", body: opened() }).expect("opened");

        let whole = std::fs::read_to_string(&record).expect("one line");
        assert!(matches!(one.append(&record, Entry { run: "r.2", kind: "noted", body: noted(0) }), Err(AppendRefusal::OtherRun { record }) if record == "r.1"));
        assert_eq!(std::fs::read_to_string(&record).expect("unchanged"), whole);

        std::fs::write(&record, whole.trim_end()).expect("the line end removed, as an editor or a copy may");
        let after = one.append(&record, Entry { run: "r.1", kind: "noted", body: noted(1) }).expect("continued on a new line");
        let text = std::fs::read_to_string(&record).expect("two lines");
        assert_eq!((verify(&text).expect("holds").head, text.lines().count()), (after.head, 2));

        let edited = text.replacen("\"step\":1", "\"step\":2", 1);
        std::fs::write(&record, &edited).expect("an entry altered after it was signed");
        let first_line = edited.find('\n').expect("two lines") as u64 + 1;
        assert!(matches!(one.append(&record, Entry { run: "r.1", kind: "noted", body: noted(3) }), Err(AppendRefusal::Broken { broken, verified: Some(good) }) if broken.line == 2 && good.head.seq == 0 && good.bytes == first_line));
        assert_eq!(std::fs::read_to_string(&record).expect("unchanged"), edited);

        // a write the drive stopped part way: the bytes stay, every append is refused, and what holds is named
        let torn = format!("{whole}{}", &text[whole.len()..text.len() - 40]);
        std::fs::write(&record, &torn).expect("half a line");
        assert!(matches!(one.append(&record, Entry { run: "r.1", kind: "noted", body: noted(4) }), Err(AppendRefusal::Broken { broken, verified: Some(good) }) if broken.line == 2 && good.bytes == whole.len() as u64));
        assert_eq!(std::fs::read_to_string(&record).expect("kept as found"), torn);
    }
}
