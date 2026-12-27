use super::*;
use continuum_kernel::system_resources::disk_reporters::TrackedDir;

/// A seal that hides and binds without a cipher: every byte turned over, its binding beside it.
struct Turned;

#[derive(Debug, thiserror::Error)]
#[error("sealed under another binding")]
struct Elsewhere;

impl Seal for Turned {
    fn seal(&self, binding: &[u8], plain: &[u8]) -> Result<Vec<u8>, SealError> {
        Ok(binding.iter().copied().chain(plain.iter().map(|byte| !byte)).collect())
    }
    fn open(&self, binding: &[u8], sealed: &[u8]) -> Result<Vec<u8>, SealError> {
        let hidden = sealed.strip_prefix(binding).ok_or_else(|| SealError::of(Elsewhere))?;
        Ok(hidden.iter().map(|byte| !byte).collect())
    }
}

const STREAM: Uuid = Uuid::from_u128(7);

fn book() -> (tempfile::TempDir, Book) {
    let root = tempfile::tempdir().expect("test: a directory");
    let class = TrackedDir::new("lived", root.path().join("lived")).writer();
    (root, Book::of(&class, Uuid::from_u128(1), Arc::new(Turned)))
}

/// Three turns: a whole prompt, one after it whose tail repeats the end she sampled and never decoded, one after that.
fn three(book: &Book) -> (Chain, [Kept; 3]) {
    let (chain, a) = book.begin(STREAM, Turn { first: 0, sent: &[1, 2, 3], wrote: &[10, 11, 99], held: 5 }).expect("test: begun");
    let (chain, b) = chain.append(Turn { first: 5, sent: &[99, 20], wrote: &[21, 99], held: 8 }).expect("test: follows");
    let (chain, c) = chain.append(Turn { first: 8, sent: &[99, 30], wrote: &[31], held: 11 }).expect("test: follows");
    (chain, [a, b, c])
}

fn file_of(book: &Book, passage: &Passage) -> PathBuf {
    book.files.owned_by(passage.stream).path(&name(passage.file)).expect("test: a path")
}

// what this catches: a lesson read back as other than the turn she lived (a sampled end left in twice, a later turn's ids
// in an earlier one's), or its reply labelled from another place.
#[test]
fn each_turn_reads_back_as_all_she_was_sent_and_wrote() {
    let (_root, book) = book();
    let (_chain, [a, b, c]) = three(&book);
    assert_eq!(book.read(&a.passage).expect("test: read")[..], [1, 2, 3, 10, 11, 99]);
    assert_eq!(book.read(&b.passage).expect("test: read")[..], [1, 2, 3, 10, 11, 99, 20, 21, 99]);
    assert_eq!(book.read(&c.passage).expect("test: read")[..], [1, 2, 3, 10, 11, 99, 20, 21, 99, 30, 31]);
    assert_eq!((a.passage.reply_from, b.passage.reply_from, c.passage.reply_from), (3, 7, 10));
}

// what this catches: a chain that goes on over ids it does not hold, so a lesson is a conversation nobody had.
#[test]
fn a_turn_that_does_not_follow_ends_the_chain_by_name() {
    let (_root, book) = book();
    for first in [4, 6, 0] {
        let (chain, _) = book.begin(STREAM, Turn { first: 0, sent: &[1, 2, 3], wrote: &[10, 11], held: 5 }).expect("test: begun");
        let refused = chain.append(Turn { first, sent: &[7], wrote: &[8], held: first + 2 }).err();
        assert!(matches!(refused, Some(BookError::Unchained { held: 5, first: at }) if at == first), "{refused:?}");
    }
    assert!(matches!(book.begin(STREAM, Turn { first: 5, sent: &[7], wrote: &[8], held: 7 }).err(), Some(BookError::Unchained { held: 0, first: 5 })), "a tail begins nothing");
    assert!(matches!(book.begin(STREAM, Turn { first: 0, sent: &[7], wrote: &[8], held: 3 }).err(), Some(BookError::Miscounted(_))), "her stream held more than there is");
}

// what this catches: her ids in the open on disk, in a file or its name.
#[test]
fn nothing_she_was_sent_or_wrote_is_in_the_open() {
    let (_root, book) = book();
    let secret: Vec<i32> = (0x5EC2_E700..0x5EC2_E708).collect();
    let (_chain, kept) = book.begin(STREAM, Turn { first: 0, sent: &secret, wrote: &secret, held: 16 }).expect("test: begun");
    let bytes = std::fs::read(file_of(&book, &kept.passage)).expect("test: the file");
    for id in &secret {
        assert!(!bytes.windows(4).any(|run| run == id.to_le_bytes()), "{id:#x} is plain");
    }
}

// what this catches: a frame altered, or put in another file, read as hers.
#[test]
fn an_altered_or_moved_frame_does_not_open() {
    let (_root, book) = book();
    let (_chain, [a, b, _c]) = three(&book);
    let path = file_of(&book, &a.passage);
    let whole = std::fs::read(&path).expect("test: the file");
    let (_other, there) = book.begin(STREAM, Turn { first: 0, sent: &[1], wrote: &[2], held: 2 }).expect("test: another");
    std::fs::write(file_of(&book, &there.passage), &whole).expect("test: moved");
    assert!(matches!(book.read(&Passage { file: there.passage.file, ..a.passage }).err(), Some(BookError::Seal(_))), "another file's frame");
    // the count of what she was sent, one more, with one less written: the same length
    let mut altered = whole;
    altered[8] += 1;
    altered[16] -= 1;
    std::fs::write(&path, &altered).expect("test: altered");
    assert!(matches!(book.read(&b.passage).err(), Some(BookError::Seal(_))), "counts are bound too");
}

// what this catches: a chain lost to every restart, one resumed over ids her stream no longer holds, or a write the core
// stopped inside read as a turn of hers.
#[test]
fn after_a_restart_a_chain_goes_on_only_where_her_stream_holds_the_same_ids() {
    use std::io::Write as _;
    let (_root, book) = book();
    let (chain, [_a, _b, c]) = three(&book);
    drop(chain);
    let holds = [1, 2, 3, 10, 11, 99, 20, 21, 99, 30, 31];
    let mut torn = std::fs::OpenOptions::new().append(true).open(file_of(&book, &c.passage)).expect("test: the file");
    torn.write_all(&[0xAB; HEADER + 3]).expect("test: a write cut short");
    drop(torn);
    assert!(book.resume(STREAM, &holds[..10]).expect("test: read").is_none(), "rewound");
    let mut other = holds;
    other[4] = 12;
    assert!(book.resume(STREAM, &other).expect("test: read").is_none(), "other ids");
    assert!(book.resume(Uuid::from_u128(8), &holds).expect("test: read").is_none(), "a stream with no file");
    let chain = book.resume(STREAM, &holds).expect("test: read").expect("test: resumed");
    let (_chain, d) = chain.append(Turn { first: 11, sent: &[40], wrote: &[41], held: 13 }).expect("test: follows");
    assert_eq!(d.passage.file, c.passage.file);
    assert_eq!(book.read(&d.passage).expect("test: read")[11..], [40, 41]);
}

// what this catches: a file let go under a lesson that names it, under a row being written, or under her next turn; and one
// nothing needs kept for good.
#[test]
fn a_file_goes_only_when_no_lesson_no_writer_and_no_next_turn_needs_it() {
    let (_root, book) = book();
    let begin = |id: i32| book.begin(STREAM, Turn { first: 0, sent: &[id], wrote: &[id], held: 2 }).expect("test: begun");
    let (named, (writing, staging), (idle, unnamed), (newest, last)) = (begin(1).1.passage, begin(2), begin(3), begin(4));
    drop((idle, writing, newest));
    let unnamed = { let passage = unnamed.passage; drop(unnamed); passage };
    let rows = HashSet::from([named.file]);
    assert_eq!(book.let_go(&rows).expect("test: let go"), 1);
    assert!(matches!(book.read(&unnamed).err(), Some(BookError::Gone)));
    for kept in [named, staging.passage, last.passage] {
        assert!(book.read(&kept).is_ok(), "{kept:?}");
    }
    let staged = staging.passage;
    drop(staging);
    assert_eq!(book.let_go(&rows).expect("test: let go"), 1, "its row was never written");
    assert!(matches!(book.read(&staged).err(), Some(BookError::Gone)));
}
