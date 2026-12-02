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

fn result(encoders: Encoders) -> Arc<MemoryBlock> {
    MemoryBlock::from_bytes(ElementId::from_u128(1), Arc::from(b"cargo check: ok".as_slice()), encoders, Arc::new(Heard::default()))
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
    let span = MemoryBlock::from_tokens(ElementId::from_u128(2), Arc::from([104, 105].as_slice()), encoders, Arc::new(Heard::default()));
    for frame in 0..4 {
        assert!(span.tokens(frame).is_ok());
    }
    assert_eq!((encode.encodes.load(Ordering::Relaxed), encode.decodes.load(Ordering::Relaxed)), (0, 0));
    assert!(!span.holds(FormKind::Bytes));
    assert_eq!(span.bytes(5).as_deref(), Ok(b"hi".as_slice()));
    assert_eq!(span.bytes(6).as_deref(), Ok(b"hi".as_slice()));
    assert_eq!(encode.decodes.load(Ordering::Relaxed), 1);
}

// what this catches: a released form served from nowhere, or a block that loses what it was born as. A released form
// is made again at its next read; the born form survives every release.
#[test]
fn a_released_form_is_made_again_and_the_born_form_is_never_released() {
    let (encode, _, encoders) = encoders();
    let block = result(encoders);
    assert!(block.tokens(0).is_ok());
    block.release(FormKind::Tokens);
    block.release(FormKind::Bytes);
    assert!(!block.holds(FormKind::Tokens) && block.holds(FormKind::Bytes));
    assert!(block.tokens(1).is_ok());
    assert_eq!(encode.encodes.load(Ordering::Relaxed), 2);
}

// what this catches: token ids from one tokenizer served under another. A byte-born block re-encodes under the new
// revision; a token-born one is refused as stale, never read as if current.
#[test]
fn a_new_tokenizer_remakes_tokens_and_refuses_stale_born_ids() {
    let (encode, _, encoders) = encoders();
    let block = result(encoders.clone());
    let span = MemoryBlock::from_tokens(ElementId::from_u128(3), Arc::from([104].as_slice()), encoders, Arc::new(Heard::default()));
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

// what this catches: a cache whose picture of a block disagrees with the block. The cache is told each change with the
// block itself, and what it reads back through that handle is the block's own state: born, expected, made on the
// first read only, read, released.
#[test]
fn the_cache_and_the_block_hold_one_state() {
    let (_, _, encoders) = encoders();
    let cache = Arc::new(Heard::default());
    let block = MemoryBlock::from_bytes(ElementId::from_u128(4), Arc::from(b"fn a() {}".as_slice()), encoders, cache.clone());
    block.expect(FormKind::Tokens, 3);
    assert!(block.tokens(3).is_ok() && block.tokens(4).is_ok());
    block.release(FormKind::Tokens);
    let tokens = FormKind::Tokens;
    assert_eq!(
        cache.told(),
        vec![Change::Born, Change::Expected(tokens), Change::Made(tokens), Change::Read(tokens), Change::Read(tokens), Change::Released(tokens)]
    );
    let changes = cache.changes.lock();
    let Some((held, _)) = changes.first() else { panic!("the cache heard the block's birth") };
    let Some(seen) = held.upgrade() else { panic!("the cache's handle is the live block") };
    assert!(Arc::ptr_eq(&seen, &block));
    assert_eq!(seen.usage(tokens), Usage { reads: 2, last: Some(4), expected: None });
    assert!(!seen.holds(tokens));
}
