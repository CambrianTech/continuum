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
    fn encode(&self, bytes: &[u8]) -> Result<Arc<[i32]>, EncodeRefused> {
        self.encodes.fetch_add(1, Ordering::Relaxed);
        Ok(bytes.iter().map(|b| i32::from(*b)).collect())
    }
    fn decode(&self, tokens: &[i32]) -> Result<Arc<[u8]>, EncodeRefused> {
        self.decodes.fetch_add(1, Ordering::Relaxed);
        Ok(tokens.iter().filter_map(|t| u8::try_from(*t).ok()).collect())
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
fn birth(id: u128, kind: Kind, encoders: &Encoders, cache: &Arc<dyn Watch>) -> Birth {
    let Some(keep) = std::num::NonZeroUsize::new(4) else { panic!("four is not zero") };
    Birth { id: ElementId::from_u128(id), origin: Origin { kind, from: ElementId::from_u128(100 + id) }, under: None, encoders: encoders.clone(), regions: Arc::new(continuum_blocks::fixtures::Pages(continuum_blocks::TierKind::Ram)), cache: Arc::clone(cache), frame: 0, keep }
}

/// A cache that keeps only what the blocks tell it, as the one every block of a test shares.
fn heard() -> Arc<dyn Watch> {
    Arc::new(Heard::default())
}

/// The block a test birth made: a refused place fails the test with why.
fn made(born: Result<Arc<MemoryBlock>, PlaceRefused>) -> Arc<MemoryBlock> {
    match born {
        Ok(block) => block,
        Err(refused) => panic!("test: a block found no place: {refused:?}"),
    }
}

fn result(encoders: &Encoders) -> Arc<MemoryBlock> {
    made(MemoryBlock::from_bytes(birth(1, Kind::ToolResult, encoders, &heard()), b"cargo check: ok"))
}

// what this catches: a form made again by every reader. A block read by many threads and many frames encodes once.
#[test]
fn a_byte_born_block_encodes_once_however_many_read_it() {
    let (encode, _, encoders) = encoders();
    let block = result(&encoders);
    std::thread::scope(|scope| {
        for frame in 0..8 {
            let block = Arc::clone(&block);
            scope.spawn(move || block.tokens(frame, <[i32]>::len).is_ok());
        }
    });
    assert_eq!(block.tokens(9, <[i32]>::len).ok(), Some(15));
    assert_eq!(encode.encodes.load(Ordering::Relaxed), 1);
    assert_eq!(block.usage(FormKind::Tokens).reads, 9);
}

// what this catches: her own generation decoded to text and back on the engine's path. A token-born block is read by
// the engine with no encode and no decode; its bytes are made once, only when a reader asks.
#[test]
fn a_token_born_block_stays_tokens_until_someone_reads_its_bytes() {
    let (encode, _, encoders) = encoders();
    let span = made(MemoryBlock::from_tokens(birth(2, Kind::Generated, &encoders, &heard()), &[104, 105]));
    for frame in 0..4 {
        assert!(span.tokens(frame, <[i32]>::len).is_ok());
    }
    assert_eq!((encode.encodes.load(Ordering::Relaxed), encode.decodes.load(Ordering::Relaxed)), (0, 0));
    assert!(!span.holds(FormKind::Bytes));
    assert_eq!(span.bytes(5, |bytes| bytes == b"hi").ok(), Some(true));
    assert_eq!(span.bytes(6, |bytes| bytes == b"hi").ok(), Some(true));
    assert_eq!(encode.decodes.load(Ordering::Relaxed), 1);
}

// what this catches: token ids from one tokenizer served under another. A byte-born block re-encodes under the new
// revision; a token-born one is refused as stale, never read as if current.
#[test]
fn a_new_tokenizer_remakes_tokens_and_refuses_stale_born_ids() {
    let (encode, _, encoders) = encoders();
    let block = result(&encoders);
    let span = made(MemoryBlock::from_tokens(birth(3, Kind::Generated, &encoders, &heard()), &[104]));
    assert!(block.tokens(0, <[i32]>::len).is_ok());
    encode.revision.store(2, Ordering::Relaxed);
    assert!(block.tokens(1, <[i32]>::len).is_ok() && block.holds(FormKind::Tokens));
    assert_eq!(encode.encodes.load(Ordering::Relaxed), 2);
    assert!(matches!(span.tokens(1, <[i32]>::len), Err(FormRefused::Stale(Stale { born: Revision(1), now: Revision(2) }))));
}

// what this catches: a prediction the block forgets, or one that outlives the read it predicted. The earliest
// expectation is held; a read at or after it spends it.
#[test]
fn an_expected_read_is_held_until_a_read_meets_it() {
    let (_, _, encoders) = encoders();
    let block = result(&encoders);
    block.foresee(FormKind::Embedding, 12);
    block.foresee(FormKind::Embedding, 10);
    assert_eq!(block.usage(FormKind::Embedding).expected, Some(10));
    assert!(block.embedding(9, <[f32]>::len).is_ok());
    assert_eq!(block.usage(FormKind::Embedding).expected, Some(10));
    assert!(block.embedding(10, <[f32]>::len).is_ok());
    assert_eq!(block.usage(FormKind::Embedding), Usage { reads: 2, last: Some(10), expected: None });
}

// what this catches: a refused embedding kept as if made. The refusal keeps nothing; the next read once the embedder
// is loaded makes it, once.
#[test]
fn a_refused_embedding_keeps_nothing_and_is_made_once_when_it_can_be() {
    let (_, embed, encoders) = encoders();
    let block = result(&encoders);
    embed.loaded.store(false, Ordering::Relaxed);
    assert!(matches!(block.embedding(0, <[f32]>::len), Err(EmbeddingRefused::Embedder(EmbedRefused::Unloaded))));
    assert!(!block.holds(FormKind::Embedding));
    embed.loaded.store(true, Ordering::Relaxed);
    assert!(block.embedding(1, <[f32]>::len).is_ok() && block.embedding(2, <[f32]>::len).is_ok());
    assert_eq!(embed.embeds.load(Ordering::Relaxed), 1);
}

// what this catches: a cache whose picture of a block disagrees with the block, or a block that dies while held. The
// cache is told each change with the block itself, and reads the block's own state through that handle; the block
// dies only when its last holder lets go, and the cache hears it then.
#[test]
fn the_cache_and_the_block_hold_one_state_until_the_last_holder_lets_go() {
    let (encode, _, encoders) = encoders();
    let cache = Arc::new(Heard::default());
    let watch: Arc<dyn Watch> = cache.clone();
    let block = made(MemoryBlock::from_bytes(birth(4, Kind::FileRevision, &encoders, &watch), b"fn a() {}"));
    block.foresee(FormKind::Tokens, 3);
    assert!(block.tokens(3, <[i32]>::len).is_ok() && block.tokens(4, <[i32]>::len).is_ok());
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
    assert!(seen.tokens(5, <[i32]>::len).is_ok());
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
    let block = result(&encoders);
    assert_eq!(block.origin(), Origin { kind: Kind::ToolResult, from: ElementId::from_u128(101) });
    assert!(block.tokens(1, <[i32]>::len).is_ok() && block.embedding(2, <[f32]>::len).is_ok() && block.tokens(3, <[i32]>::len).is_ok());
    let cost = block.cost();
    assert_eq!((cost.makes, cost.bytes), (2, 15 * 4 + 2 * 4), "tokens and the embedding, each made once");
    assert!(
        block.history().iter().map(|entry| (entry.frame, entry.change)).eq([(1, Change::Read(FormKind::Tokens)), (2, Change::Made(FormKind::Embedding)), (2, Change::Read(FormKind::Embedding)), (3, Change::Read(FormKind::Tokens))]),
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
    fn encode(&self, bytes: &[u8]) -> Result<Arc<[i32]>, EncodeRefused> {
        std::thread::sleep(self.slow);
        Ok(bytes.iter().map(|b| i32::from(*b)).collect())
    }
    fn decode(&self, tokens: &[i32]) -> Result<Arc<[u8]>, EncodeRefused> {
        Ok(tokens.iter().filter_map(|t| u8::try_from(*t).ok()).collect())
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
    let bytes: &[u8] = b"a result worth keeping";
    let expensive = made(MemoryBlock::from_bytes(birth(5, Kind::ToolResult, &costly, &cache), bytes));
    let quick = made(MemoryBlock::from_bytes(birth(6, Kind::ToolResult, &cheap, &cache), bytes));
    let unread = made(MemoryBlock::from_bytes(birth(7, Kind::ToolResult, &cheap, &cache), bytes));
    for block in [&expensive, &quick] {
        assert!(block.tokens(10, <[i32]>::len).is_ok());
        block.foresee(FormKind::Tokens, 12);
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
    let file = made(MemoryBlock::from_bytes(birth(10, Kind::FileRevision, &encoders, &cache), b"file"));
    let span = |id: u128, text: &'static [u8]| made(MemoryBlock::from_bytes(birth(id, Kind::FileRevision, &encoders, &cache), text));
    let (head, body, tail) = (span(11, b"use a;"), span(12, b"fn b() {}"), span(13, b"// end"));
    for child in [&head, &body, &tail] {
        file.adopt(Arc::clone(child));
    }
    for frame in 1..=4 {
        assert!(head.tokens(frame, <[i32]>::len).is_ok() && body.tokens(frame, <[i32]>::len).is_ok());
    }
    file.foresee(FormKind::Tokens, 9);
    let likely = |block: &MemoryBlock| block.prediction(FormKind::Tokens).map(|predicted| predicted.likely);
    assert!(likely(&head) > Some(0.75) && likely(&body) > Some(0.75), "{:?} {:?}", likely(&head), likely(&body));
    assert!(likely(&tail) < Some(0.2), "never read with the file: only its siblings' mean over the frames seen: {:?}", likely(&tail));
    assert!(head.worth(FormKind::Tokens, 8) > tail.worth(FormKind::Tokens, 8));

    let fresh = span(14, b"fn c() {}");
    file.adopt(Arc::clone(&fresh));
    file.foresee(FormKind::Tokens, 10);
    assert!(likely(&fresh).is_some_and(|p| p > 0.3), "a new span starts at its siblings' mean: {:?}", likely(&fresh));

    assert!(head.tokens(9, <[i32]>::len).is_ok());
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
    let get = |id: u128, text: &'static [u8]| match library.bytes(birth(id, Kind::FileRevision, &encoders, &cache), text) {
        Ok(found) => found,
        Err(refused) => panic!("test: no place: {refused:?}"),
    };
    let (unchanged, first) = get(20, b"fn same() {}");
    let (edited, _) = get(21, b"fn old() {}");
    assert_eq!(first, Found::New);
    let rev1 = made(MemoryBlock::from_bytes(birth(22, Kind::FileRevision, &encoders, &cache), b"rev1"));
    rev1.adopt(Arc::clone(&unchanged));
    rev1.adopt(edited);
    assert!(rev1.children().iter().all(|span| span.tokens(1, <[i32]>::len).is_ok()));

    let (again, shared) = get(30, b"fn same() {}");
    assert_eq!(shared, Found::Shared);
    assert!(Arc::ptr_eq(&again, &unchanged), "another mind, or the next revision, holds the same block");
    let (changed, _) = get(31, b"fn new() {}");
    let rev2 = made(MemoryBlock::from_bytes(birth(32, Kind::FileRevision, &encoders, &cache), b"rev2"));
    rev2.adopt(again);
    rev2.adopt(changed);
    let before = encode_calls.encodes.load(Ordering::Relaxed);
    assert!(rev2.children().iter().all(|span| span.tokens(2, <[i32]>::len).is_ok()));
    assert_eq!(encode_calls.encodes.load(Ordering::Relaxed) - before, 1, "only the changed span is encoded");
}

// what this catches: her generated span decoded or re-encoded on the engine's path. Born as her ids, the block serves
// its tokens without a decode or an encode; her text is decoded once, only when a reader asks, and kept; the same ids
// born again under the same tokenizer are the same block, and under another tokenizer another block.
#[test]
fn her_generated_span_stays_tokens_until_a_reader_asks_and_is_decoded_once() {
    let (calls, _, encoders) = encoders();
    let cache = heard();
    let library = Library::default();
    let ids = [104, 105, 33];
    let Ok((span, first)) = library.tokens(birth(40, Kind::Generated, &encoders, &cache), &ids) else { panic!("test: no place") };
    assert_eq!(first, Found::New);
    assert_eq!(span.tokens(1, |tokens| tokens == &ids[..]).ok(), Some(true), "the engine reads the ids she generated");
    assert_eq!((calls.encodes.load(Ordering::Relaxed), calls.decodes.load(Ordering::Relaxed)), (0, 0), "no decode or encode on the engine's path");
    assert_eq!(span.bytes(2, |bytes| bytes == b"hi!").ok(), Some(true), "a reader asks for her text");
    assert_eq!(span.bytes(3, |bytes| bytes == b"hi!").ok(), Some(true));
    assert_eq!(calls.decodes.load(Ordering::Relaxed), 1, "decoded once, then kept");
    let Ok((again, shared)) = library.tokens(birth(41, Kind::Generated, &encoders, &cache), &ids) else { panic!("test: no place") };
    assert!(shared == Found::Shared && Arc::ptr_eq(&again, &span), "the same ids under one tokenizer are one block");
    calls.revision.store(2, Ordering::Relaxed);
    let Ok((other, _)) = library.tokens(birth(42, Kind::Generated, &encoders, &cache), &ids) else { panic!("test: no place") };
    assert!(!Arc::ptr_eq(&other, &span), "ids under another tokenizer are another content");
}

/// Mapped regions in a directory: forms the OS can page to flash and back.
struct Mapped {
    dir: tempfile::TempDir,
    opened: AtomicU64,
}

impl Regions for Mapped {
    fn region(&self, bytes: usize) -> Result<continuum_blocks::Region, continuum_blocks::RegionRefusal> {
        let n = self.opened.fetch_add(1, Ordering::Relaxed);
        continuum_blocks::Region::mapped(continuum_blocks::TierKind::Ram, &self.dir.path().join(n.to_string()), bytes.next_multiple_of(16 * 1024))
    }

    fn create_named(&self, path: &std::path::Path, bytes: usize) -> Result<continuum_blocks::Region, continuum_blocks::RegionRefusal> {
        let mapping = continuum_blocks::MappedRegion::create_new(path, bytes)?;
        Ok(continuum_blocks::Region::opened(continuum_blocks::TierKind::Ram, mapping))
    }

    fn opened(&self, mapping: continuum_blocks::MappedRegion) -> Result<continuum_blocks::Region, continuum_blocks::RegionRefusal> {
        Ok(continuum_blocks::Region::opened(continuum_blocks::TierKind::Ram, mapping))
    }

    fn held(&self, bytes: usize) -> Result<continuum_blocks::Hold, continuum_blocks::RegionRefusal> {
        Ok(continuum_blocks::Hold::of(continuum_blocks::TierKind::Ram, bytes, ()))
    }

    fn backed(&self, _dir: &std::path::Path, bytes: usize) -> Result<continuum_blocks::Hold, continuum_blocks::RegionRefusal> {
        Ok(continuum_blocks::Hold::of(continuum_blocks::TierKind::Flash, bytes, ()))
    }
}

// what this catches: a file's spans scattered over the heap so its subtree cannot move as one, or forms lost or
// changed by a move. Spans born under their file live in the file's region, beside each other, born and made forms
// alike; the file's region is paged to flash and back as one transfer and every span reads the same.
#[test]
fn a_subtree_lives_in_its_parents_region_and_moves_as_one() {
    use continuum_blocks::link::{Link, Mapping};
    use continuum_blocks::Placement;

    let (_, _, encoders) = encoders();
    let Ok(dir) = tempfile::tempdir() else { panic!("test: a temp dir") };
    let regions: Arc<dyn Regions> = Arc::new(Mapped { dir, opened: AtomicU64::new(0) });
    let cache: Arc<dyn Watch> = Arc::new(Heard::default());
    let under = |id: u128, parent: Option<Arc<MemoryBlock>>| {
        let mut born = birth(id, Kind::FileRevision, &encoders, &cache);
        born.regions = Arc::clone(&regions);
        born.under = parent;
        born
    };
    let file = made(MemoryBlock::from_bytes(under(40, None), b"src/lib.rs"));
    let spans: Vec<Arc<MemoryBlock>> = [b"use a;".as_slice(), b"fn b() {}", b"// end"]
        .iter()
        .enumerate()
        .map(|(i, text)| made(MemoryBlock::from_bytes(under(41 + i as u128, Some(Arc::clone(&file))), text)))
        .collect();
    assert_eq!(file.children().len(), 3, "born under the file: adopted by it");
    for span in &spans {
        assert!(span.tokens(1, <[i32]>::len).is_ok());
    }
    let homes = file.regions();
    assert_eq!(homes.len(), 1, "every span's born bytes and made tokens in the file's one region");
    assert!(spans.iter().all(|span| span.regions().is_empty()), "a span owns no region of its own");

    let to = |placement: Placement| homes[0].start(&Mapping as &dyn Link<ElementId>, placement).map(|_| ());
    assert!(to(Placement::Paged).is_ok());
    let read_back: Vec<Vec<u8>> = spans.iter().filter_map(|span| span.bytes(2, <[u8]>::to_vec).ok()).collect();
    assert_eq!(read_back, vec![b"use a;".to_vec(), b"fn b() {}".to_vec(), b"// end".to_vec()]);
    assert!(to(Placement::Resident(continuum_blocks::TierKind::Ram)).is_ok());
    assert_eq!(spans[1].tokens(3, |ids| ids.iter().copied().eq(b"fn b() {}".iter().map(|b| i32::from(*b)))).ok(), Some(true));
}

// what this catches: a pager that decides worth itself, or one that brings a subtree's regions in an order unrelated
// to what they are worth. An activity holding two files: the file whose spans were expensive to make and are expected
// soon comes first in what the activity hands the pager, and every region of the subtree is there once.
#[test]
fn a_subtree_hands_the_pager_its_regions_most_worth_first() {
    use continuum_blocks::pager::Subtree;

    let (_, embed, cheap) = encoders();
    let costly = Encoders { encode: Arc::new(Slow { slow: std::time::Duration::from_millis(20) }), embed };
    let cache: Arc<dyn Watch> = Arc::new(Heard::default());
    let at = |id: u128, encoders: &Encoders, parent: Option<Arc<MemoryBlock>>, text: &[u8]| {
        let mut born = birth(id, Kind::FileRevision, encoders, &cache);
        born.under = parent;
        made(MemoryBlock::from_bytes(born, text))
    };
    let activity = at(50, &cheap, None, b"the activity");
    let quiet = at(51, &cheap, Some(Arc::clone(&activity)), b"quiet.rs");
    let hot = at(52, &costly, Some(Arc::clone(&activity)), b"hot.rs");
    let quiet_span = at(53, &cheap, Some(Arc::clone(&quiet)), b"fn quiet() {}");
    let hot_span = at(54, &costly, Some(Arc::clone(&hot)), b"fn hot() {}");
    for span in [&quiet_span, &hot_span] {
        assert!(span.tokens(1, <[i32]>::len).is_ok());
    }
    hot.foresee(FormKind::Tokens, 3);
    quiet.foresee(FormKind::Tokens, 3);
    let order: Vec<Arc<continuum_blocks::slab::Slab<ElementId>>> = activity.ranked().into_iter().map(|ranked| ranked.slab).collect();
    assert_eq!(order.len(), 3, "the activity's own, and each file's: every region once");
    assert!(Arc::ptr_eq(&order[0], &hot.regions()[0]), "the expensive file expected as soon comes first");
    assert!(order.iter().any(|slab| Arc::ptr_eq(slab, &quiet.regions()[0])));
}

// what this catches: a form made under a held lock (every reader of the block waits out the encoder), or made twice
// when readers arrive together. Four readers ask at once for a slow form: one makes it outside any lock, the others
// wait on that making's completion, and it is made once.
#[test]
fn readers_arriving_together_share_one_making_held_under_no_lock() {
    let (_, embed, _) = encoders();
    let slow = Encoders { encode: Arc::new(Slow { slow: std::time::Duration::from_millis(50) }), embed };
    let cache: Arc<dyn Watch> = Arc::new(Heard::default());
    let block = made(MemoryBlock::from_bytes(birth(60, Kind::ToolResult, &slow, &cache), b"slow to tokenize"));
    // Four readers at once, scoped: each borrows the block and is joined before the scope ends.
    std::thread::scope(|scope| {
        let readers: Vec<_> = (0..4).map(|_| scope.spawn(|| block.tokens(1, <[i32]>::len))).collect();
        for reader in readers {
            assert!(matches!(reader.join(), Ok(Ok(16))));
        }
    });
    assert_eq!(block.cost().makes, 1, "made once for all four");
    let started = std::time::Instant::now();
    assert!(matches!(block.tokens(2, <[i32]>::len), Ok(16)));
    assert!(started.elapsed() < std::time::Duration::from_millis(5), "held: a load, not a making");
}
