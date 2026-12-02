use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Weak};
use parking_lot::Mutex;

use super::*;

/// A byte tokenizer that counts its calls, at a revision the test moves.
struct Bytewise {
    revision: AtomicU64,
    encodes: AtomicU64,
    decodes: AtomicU64,
}

impl Encode for Bytewise {
    fn revision(&self) -> Revision {
        Revision(self.revision.load(Ordering::Relaxed))
    }
    fn encode(&self, bytes: &[u8]) -> Arc<[i32]> {
        self.encodes.fetch_add(1, Ordering::Relaxed);
        bytes.iter().map(|b| i32::from(*b)).collect()
    }
    fn decode(&self, tokens: &[i32]) -> Arc<[u8]> {
        self.decodes.fetch_add(1, Ordering::Relaxed);
        tokens.iter().filter_map(|t| u8::try_from(*t).ok()).collect()
    }
}

/// An embedder that counts its calls and can be unloaded.
struct Lengthwise {
    loaded: AtomicBool,
    embeds: AtomicU64,
}

impl Embed for Lengthwise {
    fn revision(&self) -> Revision {
        Revision(1)
    }
    fn embed(&self, bytes: &[u8]) -> Result<Arc<[f32]>, EmbedRefused> {
        if !self.loaded.load(Ordering::Relaxed) {
            return Err(EmbedRefused::Unloaded);
        }
        self.embeds.fetch_add(1, Ordering::Relaxed);
        Ok(Arc::from([1.0, bytes.len() as f32].as_slice()))
    }
}

/// A cache that keeps only what the blocks tell it: the block itself and the change, never a copy of its state.
#[derive(Default)]
struct Heard {
    changes: Mutex<Vec<(Weak<MemoryBlock>, Change)>>,
}

impl Watch for Heard {
    fn changed(&self, block: Weak<MemoryBlock>, change: Change) {
        self.changes.lock().push((block, change));
    }
}

impl Heard {
    fn told(&self) -> Vec<Change> {
        self.changes.lock().iter().map(|(_, change)| *change).collect()
    }
}

fn encoders() -> (Arc<Bytewise>, Arc<Lengthwise>, Encoders) {
    let encode = Arc::new(Bytewise { revision: AtomicU64::new(1), encodes: AtomicU64::new(0), decodes: AtomicU64::new(0) });
    let embed = Arc::new(Lengthwise { loaded: AtomicBool::new(true), embeds: AtomicU64::new(0) });
    let both = Encoders { encode: encode.clone(), embed: embed.clone() };
    (encode, embed, both)
}

/// A birth for test block `id`, keeping its last four states.
fn birth(id: u128, kind: Kind, encoders: Encoders, cache: Arc<dyn Watch>) -> Birth {
    let Some(keep) = std::num::NonZeroUsize::new(4) else { panic!("four is not zero") };
    Birth { id: ElementId::from_u128(id), origin: Origin { kind, from: ElementId::from_u128(100 + id) }, encoders, cache, frame: 0, keep }
}

fn result(encoders: Encoders) -> Arc<MemoryBlock> {
    MemoryBlock::from_bytes(birth(1, Kind::ToolResult, encoders, Arc::new(Heard::default())), Arc::from(b"cargo check: ok".as_slice()))
}

// what this catches: a form made again by every reader. A block read by many threads and many frames encodes once.
#[test]
fn a_byte_born_block_encodes_once_however_many_read_it() {
    let (encode, _, encoders) = encoders();
    let block = result(encoders);
    std::thread::scope(|scope| {
        for frame in 0..8 {
            let block = Arc::clone(&block);
            scope.spawn(move || block.tokens(frame).map(|made| made.value.len()));
        }
    });
    assert_eq!(block.tokens(9).map(|made| made.value.len()), Ok(15));
    assert_eq!(encode.encodes.load(Ordering::Relaxed), 1);
    assert_eq!(block.usage(FormKind::Tokens).reads, 9);
}

// what this catches: her own generation decoded to text and back on the engine's path. A token-born block is read by
// the engine with no encode and no decode; its bytes are made once, only when a reader asks.
#[test]
fn a_token_born_block_stays_tokens_until_someone_reads_its_bytes() {
    let (encode, _, encoders) = encoders();
    let span = MemoryBlock::from_tokens(birth(2, Kind::Generated, encoders, Arc::new(Heard::default())), Arc::from([104, 105].as_slice()));
    for frame in 0..4 {
        assert!(span.tokens(frame).is_ok());
    }
    assert_eq!((encode.encodes.load(Ordering::Relaxed), encode.decodes.load(Ordering::Relaxed)), (0, 0));
    assert!(!span.holds(FormKind::Bytes));
    assert_eq!(span.bytes(5).as_deref(), Ok(b"hi".as_slice()));
    assert_eq!(span.bytes(6).as_deref(), Ok(b"hi".as_slice()));
    assert_eq!(encode.decodes.load(Ordering::Relaxed), 1);
}

// what this catches: token ids from one tokenizer served under another. A byte-born block re-encodes under the new
// revision; a token-born one is refused as stale, never read as if current.
#[test]
fn a_new_tokenizer_remakes_tokens_and_refuses_stale_born_ids() {
    let (encode, _, encoders) = encoders();
    let block = result(encoders.clone());
    let span = MemoryBlock::from_tokens(birth(3, Kind::Generated, encoders, Arc::new(Heard::default())), Arc::from([104].as_slice()));
    assert!(block.tokens(0).is_ok());
    encode.revision.store(2, Ordering::Relaxed);
    assert_eq!(block.tokens(1).map(|made| made.revision), Ok(Revision(2)));
    assert_eq!(encode.encodes.load(Ordering::Relaxed), 2);
    assert_eq!(span.tokens(1), Err(Stale { born: Revision(1), now: Revision(2) }));
}

// what this catches: a prediction the block forgets, or one that outlives the read it predicted. The earliest
// expectation is held; a read at or after it spends it.
#[test]
fn an_expected_read_is_held_until_a_read_meets_it() {
    let (_, _, encoders) = encoders();
    let block = result(encoders);
    block.expect(FormKind::Embedding, 12);
    block.expect(FormKind::Embedding, 10);
    assert_eq!(block.usage(FormKind::Embedding).expected, Some(10));
    assert!(block.embedding(9).is_ok());
    assert_eq!(block.usage(FormKind::Embedding).expected, Some(10));
    assert!(block.embedding(10).is_ok());
    assert_eq!(block.usage(FormKind::Embedding), Usage { reads: 2, last: Some(10), expected: None });
}

// what this catches: a refused embedding kept as if made. The refusal keeps nothing; the next read once the embedder
// is loaded makes it, once.
#[test]
fn a_refused_embedding_keeps_nothing_and_is_made_once_when_it_can_be() {
    let (_, embed, encoders) = encoders();
    let block = result(encoders);
    embed.loaded.store(false, Ordering::Relaxed);
    assert_eq!(block.embedding(0), Err(EmbeddingRefused::Embedder(EmbedRefused::Unloaded)));
    assert!(!block.holds(FormKind::Embedding));
    embed.loaded.store(true, Ordering::Relaxed);
    assert!(block.embedding(1).is_ok() && block.embedding(2).is_ok());
    assert_eq!(embed.embeds.load(Ordering::Relaxed), 1);
}

// what this catches: a cache whose picture of a block disagrees with the block, or a block that dies while held. The
// cache is told each change with the block itself, and reads the block's own state through that handle; the block
// dies only when its last holder lets go, and the cache hears it then.
#[test]
fn the_cache_and_the_block_hold_one_state_until_the_last_holder_lets_go() {
    let (encode, _, encoders) = encoders();
    let cache = Arc::new(Heard::default());
    let block = MemoryBlock::from_bytes(birth(4, Kind::FileRevision, encoders, cache.clone()), Arc::from(b"fn a() {}".as_slice()));
    block.expect(FormKind::Tokens, 3);
    assert!(block.tokens(3).is_ok() && block.tokens(4).is_ok());
    let tokens = FormKind::Tokens;
    assert_eq!(cache.told(), vec![Change::Born, Change::Expected(tokens), Change::Made(tokens), Change::Read(tokens), Change::Read(tokens)]);
    let handle = {
        let changes = cache.changes.lock();
        let Some((held, _)) = changes.first() else { panic!("the cache heard the block's birth") };
        Weak::clone(held)
    };
    let Some(seen) = handle.upgrade() else { panic!("the cache's handle is the live block") };
    assert!(Arc::ptr_eq(&seen, &block));
    assert_eq!(seen.usage(tokens), Usage { reads: 2, last: Some(4), expected: None });
    // a second holder (another activity) keeps it alive and its forms made after the first lets go
    drop(block);
    assert!(seen.holds(tokens) && cache.told().last() == Some(&Change::Read(tokens)));
    assert!(seen.tokens(5).is_ok());
    assert_eq!(encode.encodes.load(Ordering::Relaxed), 1);
    drop(seen);
    assert_eq!(cache.told().last(), Some(&Change::Died));
    assert!(handle.upgrade().is_none());
}

// what this catches: a block that cannot say what it is, where it came from or what it cost, so the expensive ones
// cannot be found. Its origin is what it was born with; its history keeps its newest states in order; its cost sums
// every making over its life, measured, with the bytes each form holds.
#[test]
fn a_block_keeps_what_it_is_where_it_came_from_and_what_it_cost() {
    let (_, _, encoders) = encoders();
    let block = result(encoders);
    assert_eq!(block.origin(), Origin { kind: Kind::ToolResult, from: ElementId::from_u128(101) });
    assert!(block.tokens(1).is_ok() && block.embedding(2).is_ok() && block.tokens(3).is_ok());
    let cost = block.cost();
    assert_eq!((cost.makes, cost.bytes), (2, 15 * 4 + 2 * 4), "tokens and the embedding, each made once");
    let kept: Vec<(u64, Change)> = block.history().iter().map(|entry| (entry.frame, entry.change)).collect();
    assert_eq!(
        kept,
        vec![(1, Change::Read(FormKind::Tokens)), (2, Change::Made(FormKind::Embedding)), (2, Change::Read(FormKind::Embedding)), (3, Change::Read(FormKind::Tokens))],
        "the newest four of its six states (born, made and read tokens, made and read the embedding, read tokens)"
    );
    assert!(block.history().iter().filter(|entry| matches!(entry.change, Change::Made(_))).all(|entry| entry.took.is_some()));
}

/// A tokenizer that takes `slow` per call: an expensive block's encoder.
struct Slow {
    slow: std::time::Duration,
}

impl Encode for Slow {
    fn revision(&self) -> Revision {
        Revision(1)
    }
    fn encode(&self, bytes: &[u8]) -> Arc<[i32]> {
        std::thread::sleep(self.slow);
        bytes.iter().map(|b| i32::from(*b)).collect()
    }
    fn decode(&self, tokens: &[i32]) -> Arc<[u8]> {
        tokens.iter().filter_map(|t| u8::try_from(*t).ok()).collect()
    }
}

// what this catches: a priority set from outside the blocks, or one that ignores what they cost. Each block says what
// keeping its tokens fast is worth from its own history: the block that was expensive to make and is read again soon
// outranks the cheap one and the one nothing will read; a block never read and never expected is worth nothing.
#[test]
fn a_block_says_what_keeping_a_form_is_worth_from_its_own_history() {
    let (_, embed, cheap) = encoders();
    let costly = Encoders { encode: Arc::new(Slow { slow: std::time::Duration::from_millis(20) }), embed };
    let cache: Arc<dyn Watch> = Arc::new(Heard::default());
    let bytes: Arc<[u8]> = Arc::from(b"a result worth keeping".as_slice());
    let expensive = MemoryBlock::from_bytes(birth(5, Kind::ToolResult, costly, cache.clone()), Arc::clone(&bytes));
    let quick = MemoryBlock::from_bytes(birth(6, Kind::ToolResult, cheap.clone(), cache.clone()), Arc::clone(&bytes));
    let unread = MemoryBlock::from_bytes(birth(7, Kind::ToolResult, cheap, cache), bytes);
    for block in [&expensive, &quick] {
        assert!(block.tokens(10).is_ok());
        block.expect(FormKind::Tokens, 12);
    }
    let at = |block: &MemoryBlock| block.worth(FormKind::Tokens, 11);
    assert!(at(&expensive) > at(&quick), "{:?} vs {:?}", at(&expensive), at(&quick));
    assert!(at(&quick) > at(&unread));
    assert_eq!(at(&unread), Worth(0.0));
    // read sooner is worth more: the same block, nearer its expected read
    assert!(expensive.worth(FormKind::Tokens, 12) > expensive.worth(FormKind::Tokens, 11));
}

// what this catches: a tree that cannot predict by where a block lives, or that counts a shared block twice. A file's
// spans under the file: the spans read together whenever the file is read are predicted when the file is expected,
// one never read with it is predicted weakly (its siblings' mean as one frame of evidence, shrinking as frames pass), a new span starts at its siblings' mean, and a read meets the prediction.
#[test]
fn a_parent_predicts_its_children_by_how_they_are_read_with_it() {
    let (_, _, encoders) = encoders();
    let cache: Arc<dyn Watch> = Arc::new(Heard::default());
    let file = MemoryBlock::from_bytes(birth(10, Kind::FileRevision, encoders.clone(), cache.clone()), Arc::from(b"file".as_slice()));
    let span = |id: u128, text: &'static [u8]| MemoryBlock::from_bytes(birth(id, Kind::FileRevision, encoders.clone(), cache.clone()), Arc::from(text));
    let (head, body, tail) = (span(11, b"use a;"), span(12, b"fn b() {}"), span(13, b"// end"));
    for child in [&head, &body, &tail] {
        file.adopt(Arc::clone(child));
    }
    for frame in 1..=4 {
        assert!(head.tokens(frame).is_ok() && body.tokens(frame).is_ok());
    }
    file.expect(FormKind::Tokens, 9);
    let likely = |block: &MemoryBlock| block.prediction(FormKind::Tokens).map(|predicted| predicted.likely);
    assert!(likely(&head) > Some(0.75) && likely(&body) > Some(0.75), "{:?} {:?}", likely(&head), likely(&body));
    assert!(likely(&tail) < Some(0.2), "never read with the file: only its siblings' mean over the frames seen: {:?}", likely(&tail));
    assert!(head.worth(FormKind::Tokens, 8) > tail.worth(FormKind::Tokens, 8));

    let fresh = span(14, b"fn c() {}");
    file.adopt(Arc::clone(&fresh));
    file.expect(FormKind::Tokens, 10);
    assert!(likely(&fresh).is_some_and(|p| p > 0.3), "a new span starts at its siblings' mean: {:?}", likely(&fresh));

    assert!(head.tokens(9).is_ok());
    assert_eq!(head.prediction(FormKind::Tokens), None, "the read met it");
    assert_eq!(file.subtree_cost().makes, 2, "head and body each tokenized once");
}

// what this catches: the same content made once per mind, or an edit that re-reads a whole file. Two minds' trees
// reach one block per content; a new revision of a file shares its unchanged span, made once.
#[test]
fn the_library_shares_one_block_per_content_across_minds_and_revisions() {
    let (encode_calls, _, encoders) = encoders();
    let cache: Arc<dyn Watch> = Arc::new(Heard::default());
    let library = Library::default();
    let get = |id: u128, text: &'static [u8]| library.bytes(birth(id, Kind::FileRevision, encoders.clone(), cache.clone()), Arc::from(text));
    let (unchanged, first) = get(20, b"fn same() {}");
    let (edited, _) = get(21, b"fn old() {}");
    assert_eq!(first, Found::New);
    let rev1 = MemoryBlock::from_bytes(birth(22, Kind::FileRevision, encoders.clone(), cache.clone()), Arc::from(b"rev1".as_slice()));
    rev1.adopt(Arc::clone(&unchanged));
    rev1.adopt(edited);
    assert!(rev1.children().iter().all(|span| span.tokens(1).is_ok()));

    let (again, shared) = get(30, b"fn same() {}");
    assert_eq!(shared, Found::Shared);
    assert!(Arc::ptr_eq(&again, &unchanged), "another mind, or the next revision, holds the same block");
    let (changed, _) = get(31, b"fn new() {}");
    let rev2 = MemoryBlock::from_bytes(birth(32, Kind::FileRevision, encoders, cache), Arc::from(b"rev2".as_slice()));
    rev2.adopt(again);
    rev2.adopt(changed);
    let before = encode_calls.encodes.load(Ordering::Relaxed);
    assert!(rev2.children().iter().all(|span| span.tokens(2).is_ok()));
    assert_eq!(encode_calls.encodes.load(Ordering::Relaxed) - before, 1, "only the changed span is encoded");
}
