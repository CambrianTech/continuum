//! [`UnifiedTier`]: the persona engine's residency tier on one libllama context, the Core's (object
//! model 4.11). One execution stream, the occupant's, holding the whole context: the mind swapped in
//! has all of it. Every other mind's blocks stay in host memory exactly as she left them. A swap moves
//! the occupant out first (the fork's native save: her rows copied to her blocks, her stream emptied)
//! and then moves the next mind in (its native bind into the emptied stream). Both are synchronous
//! copies, so the fence a move returns has already landed.
//!
//! One stream, because the fork moves a mind by copying her own stream's rows (it requires per-stream
//! KV), and llama.cpp sizes each stream at the context divided by the stream count: a second stream to
//! bind the next mind into would halve the occupant's context, and buys nothing while a swap is a
//! synchronous copy (2026-11-21: a 24,320-token half held seven dying turns while the other half held
//! nobody decoding). The next mind's prefetch lives in host memory, where her blocks already are.

use std::cell::Cell;

use std::rc::Rc;
use std::sync::Arc;

use continuum_persona_engine::persona::MindId;
use continuum_persona_engine::residency::{By, Completion, Direction, Execute, Fence, FenceTag, Native, OsFailure, OsStep, Recovered, Tier, TierRefusal, Traffic, DeviceTime, Landed, LANDED_PER_MOVE};
use llama::{Batch, BindRefusal, ChatRefusal, Context, IoStep, LoraAdapter, PersonaBlocks, PersonaCheckpoint, PersonaOwner, PersonaRefusal, Pos, TurnSampler};

mod kv_home;
mod kept;
mod seal;
mod visual;
pub use visual::{Sight, SightError, SightStep, ViewInput};
mod batch;
mod genes;

mod graphs;
mod learn;
mod lesson;
mod gene_block;
mod paging;
mod sampling;
pub use paging::{worth_a_row, Held};
pub use gene_block::GeneBlock;
pub use kv_home::{KvCopied, KvHandedOver, KvHome, LiveFiles};
pub use lesson::Learns;
use graphs::{KeptGraphs, Resident};
use kv_home::KvMemory;
pub use kept::{HandOverCost, HandedOver, KeptAt, KeptKey, KeptRefusal, KeptTake, Leaving, Lost, Restored, SealedName, TakenBack};
pub use seal::{KeptContent, KeptSeal, RowsDigest, Seal};
pub use learn::LearnReply;


/// The context's execution stream, by the sequence id the context knows it as.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Stream(i32);

impl Stream {
    /// The sequence id to decode her tokens as.
    pub fn seq(self) -> i32 {
        self.0
    }
}

/// A move this tier performed: what it copied, and the earlier moves of hers that landed by then. Ready when it exists:
/// the fork orders a queued copy behind her work on the device's own queue.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Moved {
    tag: FenceTag,
    by: By,
    traffic: Traffic,
    landed: Landed,
}

impl Fence for Moved {
    fn tag(&self) -> FenceTag {
        self.tag
    }

    fn complete(&self) -> bool {
        true
    }

    fn by(&self) -> By {
        self.by
    }

    fn traffic(&self) -> Traffic {
        self.traffic
    }

    fn landed(&self) -> Landed {
        self.landed
    }
}

/// How a mind's last bind met her blocks: on the sequence she was saved from (her cells keep their
/// label), or on the other one (the fork relabels her cells, a walk over her span; Codex on #6134).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Rebind {
    SameSequence,
    OtherSequence,
    /// Her blocks came back from her file after a restart (CONTINUUM-ENGINE 4.16).
    FromFile,
}

/// What her blocks hold beyond their preparation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Saved {
    /// Nothing: she starts on a stream as it is.
    Never,
    /// Saved out of this stream.
    From(Stream),
    /// Read back from her file after a restart.
    Restored,
}

/// Her blocks: the unit's blocks part (CONTINUUM-ENGINE 4.17). The native blocks her moves copy,
/// stamped with her owner at creation, and what they hold. The unit carries them; the tier moves
/// them when handed them and keeps no copy of who she is.
pub struct Blocks {
    native: PersonaBlocks,
    saved: Saved,
    // A partial visual prefill travels with the exact blocks that contain it.
    sight: visual::Boundary,
    /// Her KV storage's memory (her mapped file, or none: the fork's own). Declared after `native`, so it
    /// drops after the fork blocks that view it.
    memory: KvMemory,
    /// She is one of the minds the tier serves for as long as her blocks live (unified_tier/graphs.rs).
    _resident: Resident,
    /// Her moves on this tier (unified_tier/paging.rs).
    paging: continuum_blocks::Paging,
    /// Her reached pages' bytes as she last parked: what her residency pins while parked (the KV pager, kv_pager.rs).
    reached: u64,
    /// Her kept points' slabs (unified_tier/kept.rs): one `Blocks` is one stream, so these are that stream's.
    kept: kept::KeptSlabs,
}

/// What a stop's hand-over of one mind's blocks did and what each stage cost. `kv` is `None` when her record
/// holds her rows and no file of hers was named.
#[derive(Debug, Clone, Copy)]
pub struct BlocksHandedOver {
    pub kv: Option<KvHandedOver>,
    pub sight: std::time::Duration,
    pub record_write: std::time::Duration,
    pub record_fence: std::time::Duration,
    pub release: std::time::Duration,
}

/// Why a stop could not hand a mind's blocks over (UNIFIED-PAGING slice 2). The manifest's last
/// generation stands; the stop reports her as not preserved.
#[derive(Debug, thiserror::Error)]
pub enum HandOverRefusal {
    #[error("visual prefill must finish or rewind before durable handover")]
    PartialView,
    #[error("the fork refused to write her record: {0}")]
    Record(#[from] PersonaRefusal),
    #[error("her files were not made durable: {0}")]
    Io(#[from] std::io::Error),
}

/// Why a point's rows did not come back into her slab.
#[derive(Debug, thiserror::Error)]
pub enum KeptBackRefusal {
    #[error("her slab had no room for its rows: {0}")]
    Room(KeptRefusal),
    #[error(transparent)]
    Fork(#[from] PersonaRefusal),
}

impl Blocks {
    /// What taking her KV file over at this restore cost, where the filesystem makes no clones and it was copied:
    /// for her restore's owner to report with her restore (bytes on the drive, time). `None` for a clone, for blocks
    /// made here, and for storage that is no file of hers.
    pub fn kv_copied(&self) -> Option<KvCopied> {
        self.memory.copied()
    }

    /// Room for one kept point of this stream, lent to be written in place (UNIFIED-PAGING "A kept point is a
    /// block"): `PersonaCheckpoint::take_into` writes her rows over `bytes_mut()`, and the caller commits it to the
    /// extent its ladder entry holds, or drops it when the take is refused, is stateless or lands off its end.
    pub fn reserve_kept(&mut self) -> Result<continuum_blocks::slab::Reserved<'_, KeptKey>, KeptRefusal> {
        self.kept.reserve()
    }

    /// Hand her kept points to the next start, before [`Self::hand_over`] consumes her blocks: the ladder surrenders
    /// each point's extent with what it is bound to, and gets what its manifest records ([`KeptAt`]) and which points
    /// were not kept. The manifest is published after every rename here, never before.
    pub fn hand_over_kept<'a>(&mut self, leaving: impl IntoIterator<Item = Leaving<'a>>, dir: &std::path::Path, generation: u64) -> HandedOver {
        self.kept.hand_over(leaving, dir, generation)
    }

    /// Her kept points back, after her blocks are restored from the same stop: the manifest's `kept`, each as its
    /// extent where the stop recorded it. No row is read here; the ladder holds each point's claim
    /// ([`Restored::claim`]) with the header it read back and the basis it matched, and proves it before its first rewind.
    pub fn restore_kept(&mut self, kept: &[KeptAt], from: &std::path::Path, generation: u64) -> TakenBack {
        self.kept.restored(kept, from, generation)
    }

    /// Hand her blocks to the next start (UNIFIED-PAGING slice 2, custody by rename). Her record goes to
    /// `record`, stamped with the stop's `generation` and made durable. Then, where her storage is her
    /// mapped file: the fork's view of it released, every dirty page written and the file synced, the
    /// mapping dropped and the file renamed to `kv`. Returns whether `kv` now holds her rows (otherwise her
    /// record does) and what each stage cost. Her unit is parked, never bound, when a caller holds her blocks;
    /// this consumes them, so nothing views her file after.
    pub fn hand_over(self, record: &std::path::Path, kv: &std::path::Path, generation: u64) -> Result<BlocksHandedOver, HandOverRefusal> {
        let began = std::time::Instant::now();
        self.sight.durable()?;
        let sight = began.elapsed();
        let writing = std::time::Instant::now();
        self.native.write_file(record, generation)?;
        let record_write = writing.elapsed();
        let fencing = std::time::Instant::now();
        continuum_host::durable::fence_path(record)?;
        let record_fence = fencing.elapsed();
        let Blocks { native, mut memory, .. } = self;
        let releasing = std::time::Instant::now();
        drop(native); // the fork's tensors over her mapping go before the mapping does
        let release = releasing.elapsed();
        let kv = memory.hand_over(kv)?;
        Ok(BlocksHandedOver { kv, sight, record_write, record_fence, release })
    }

    /// Hand her checkpoint over beside her blocks, before [`Self::hand_over`] consumes them: written at `name` in
    /// the stop's directory for its `generation` only while it is still valid against these blocks, and its bytes
    /// synced. Its name is durable with the rest of what the stop places, at `placing`'s one fence: a manifest
    /// names it only after that.
    pub fn hand_over_checkpoint(&self, checkpoint: &PersonaCheckpoint, name: &std::path::Path, generation: u64, placing: &mut continuum_host::durable::Placing) -> Result<(), HandOverRefusal> {
        self.sight.durable()?;
        checkpoint.write_file(&self.native, &placing.path(name), generation)?;
        placing.written(name)?;
        Ok(())
    }

    /// Her checkpoint back into `into` from what the stop of `generation` handed over, once these blocks
    /// were restored from her record of it ([`UnifiedTier::restore`]): bound to her restored cells, so it
    /// rewinds as one taken before the stop.
    pub fn restore_checkpoint(&mut self, into: &mut PersonaCheckpoint, path: &std::path::Path, generation: u64) -> Result<(), PersonaRefusal> {
        into.read_file(&mut self.native, path, generation)
    }

    /// [`Self::restore_checkpoint`] for a point whose file holds its rows, landed in an extent of her slab instead of
    /// buffers of the handle's own (the M5, 2027-01-01: 158 such points, 10.5 GB of anonymous memory, written whole
    /// again at every stop because no live take ever replaced them). The rows go from the file straight into the
    /// reserved room; the extent is committed only when the fork read every row, and a refused read returns the room
    /// to her slab. A file with none to land (a header alone, a point with no recurrent state) comes back as the plain
    /// read leaves it. Called after [`Self::restore_kept`], so a room is never opened under a slab the stop published.
    pub fn restore_checkpoint_kept(&mut self, into: &mut PersonaCheckpoint, path: &std::path::Path, generation: u64) -> Result<KeptTake, KeptBackRefusal> {
        let mut room = match self.kept.reserve() {
            Ok(room) => room,
            // a context with no recurrent rows keeps none apart: her handle holds the whole point
            Err(KeptRefusal::NoRows) => return Ok(into.read_file(&mut self.native, path, generation).map(|()| KeptTake::Ordinary)?),
            Err(refusal) => return Err(KeptBackRefusal::Room(refusal)),
        };
        Ok(match into.read_file_into(&mut self.native, path, generation, room.bytes_mut())? {
            llama::Kept::Rows => KeptTake::Rows(room.commit()),
            llama::Kept::Stateless => KeptTake::Stateless,
        })
    }
}

/// Her owner stamp for the fork: a fold of her 128-bit id, the same in every process, so the blocks
/// she wrote before a restart are hers after it. The fork's check that blocks bind only under the
/// owner and epoch they were made for.
pub(crate) fn owner_of(mind: MindId) -> PersonaOwner {
    let (high, low) = mind.persona.0.as_u64_pair();
    PersonaOwner { persona: high ^ low, epoch: mind.epoch.0 }
}

/// The persona engine's tier over one context's native persona blocks. Its own state is which stream
/// holds which mind; her blocks are her unit's.
pub struct UnifiedTier<'c, 'm> {
    ctx: &'c mut Context<'m>,
    /// Who occupies each execution stream, by her whole id: a stream holds one generation of her. One stream per
    /// mind the context can bind at once (its sequences: the fork's move needs a stream per bound mind).
    streams: Vec<Option<MindId>>,
    sight: Vec<visual::Boundary>,
    last_rebind: Option<Rebind>,
    /// The mind bound last and how many of her steps since were timed (the first two are: `InFlight::timed`).
    after_bind: Option<(MindId, u8)>,
    /// The steady steps timed while the engine part is watched (`sampling`).
    sampling: sampling::Sampling,
    /// The steps that served several minds, since the context began.
    shared_steps: u64,
    /// The last submitted decode, until the device is known to have finished it.
    in_flight: Option<InFlight>,
    /// The genes each stream's sequence wears, as the tier named them (fork #172): named when the mind bound there
    /// first steps under a set the stream does not wear, cleared when she moves out. `None`: the context's set.
    stream_genes: Vec<Option<Genes>>,
    /// Decode steps that read each stream's mind since her last move (unified_tier/paging.rs).
    stream_steps: Vec<u64>,
    /// Where each mind's KV storage lives: her mapped file on every node whose context has the Core's shape.
    home: KvHome,
    /// Whether this node's device reads her storage where it lies (unified memory, the CPU): then a move points
    /// the stream at it. Otherwise (a discrete GPU) her storage is her rows' home on the host and a move copies
    /// rows between it and the stream. Read once from the device (UNIFIED-PAGING.md, "One kind of block").
    views: bool,
    /// The bytes one mind's whole window of K/V storage takes where the device views it, 0 where it does not: what
    /// her bind is priced by (unified_tier/paging.rs, `arriving`). Read once from the context's layout.
    storage: u64,
    /// The rows of one page of her storage: her bind makes whole pages resident. `None`: wrapped whole.
    page_rows: Option<std::num::NonZeroU32>,
    /// The one decode batch, sized to the engine's batch at construction and cleared each step.
    batch: Batch,
    /// The last step's rows in the engine's order (stream order), and the caller's token indices into them.
    order: batch::RowOrder,
    /// A decode graph kept for each mind it serves, and whom its stream serves now (fork #170).
    graphs: KeptGraphs,
    /// How closely the engine part is observed (`ENGINE_PART` on the node's bus): `Kernels` profiles its timed steps.
    observe: continuum_flow::dataflow::Reader<continuum_sage::component::Observe>,
    /// The shadow the context trains (the fork selects one): the last lesson.s, kept selected across steps.
    training: Option<(Arc<llama::Shadow>, Genes)>,
    replacement: Option<Arc<llama::LoraAdapter>>,
    /// The reply open on the context between two of its units (`Learns::learn_begin`), if one is.
    learning: Option<learn::Open>,
}

/// A submitted step: its landed flag, and the mind it was submitted for (a failure is reported as hers).
struct InFlight {
    landed: Rc<Cell<bool>>,
    mind: MindId,
    /// Timed when it is one of the first two steps after her bind (where a switch's cost lands) or a steady step the
    /// watched engine samples: split into the CPU's submit (graph build, allocation, encode) and the device's run
    /// (submit to landed).
    timed: Option<Timed>,
}

/// One timed step, said once it lands (`persona.engine.step_split`).
struct Timed {
    submitted: std::time::Instant,
    submit: std::time::Duration,
    /// Which step after her bind, or `None` for a steady step.
    nth_after_bind: Option<u8>,
    /// The minds the step carried, and its rows over all of them.
    minds: usize,
    tokens: usize,
    from: u32,
    graph_reused: bool,
    /// Run one kernel at a time for its per-op device times (the engine part observed at `Observe::Kernels`).
    profiled: bool,
}

/// One graph run a kernel at a time, as its probe names it: whose, a turn's step or a learning unit, and its rows.
pub(super) struct Profiled {
    pub(super) mind: MindId,
    pub(super) work: &'static str,
    pub(super) nth_after_bind: Option<u8>,
    /// The minds the graph served.
    pub(super) minds: u64,
    /// A turn's step: its tokens and where they start. A learning unit: the rows it decoded and, of them, trained.
    pub(super) tokens: u64,
    pub(super) from: u64,
}

impl Profiled {
    /// Say the device time of each kind of op in the graph `synced` last computed.
    pub(super) fn say(&self, synced: &Context<'_>) {
        for op in synced.last_graph_ops() {
            continuum_base::probe!(class = "persona.engine.step_op", persona = %self.mind.persona.0, work = self.work, nth_after_bind = ?self.nth_after_bind, minds = self.minds,
                tokens = self.tokens, from = self.from, op = op.op, gpu_us = op.gpu.as_micros() as u64, kernels = u64::from(op.kernels), groups = op.groups, threads = op.threads, again_us = op.again.as_micros() as u64,
                rows = op.read.rows, row_bytes = op.read.row_bytes, listed = op.read.listed, variant = op.read.variant,
                "a profiled graph's device time for one kind of op");
        }
    }
}

/// The engine's part name for SAGE's observe switch (`sage/observe`): `Kernels` profiles its timed steps per op.
pub const ENGINE_PART: &str = "persona.engine";

impl InFlight {
    /// It landed: said once, with its device time, when it was timed. `synced` is the context after a synchronize (so
    /// its last graph is this step's), or `None` where the step failed. Its device's own account splits a slow first
    /// step into slower work or a longer wait; a profiled step says its device time per op instead.
    fn land(&self, synced: Option<&Context<'_>>) {
        if self.landed.replace(true) {
            return;
        }
        if let Some(t) = &self.timed {
            let device_us = t.submitted.elapsed().saturating_sub(t.submit).as_micros() as u64;
            if t.profiled {
                if let Some(synced) = synced { // a failed step measured no ops
                    Profiled { mind: self.mind, work: "turn", nth_after_bind: t.nth_after_bind, minds: t.minds as u64, tokens: t.tokens as u64, from: u64::from(t.from) }.say(synced);
                }
                return;
            }
            // a device that keeps no account of its graph says only how long it took
            let gpu = synced.and_then(Context::last_graph_gpu);
            continuum_base::probe!(class = "persona.engine.step_split", persona = %self.mind.persona.0, nth_after_bind = ?t.nth_after_bind, minds = t.minds as u64,
                tokens = t.tokens as u64, from = t.from as u64, graph_reused = t.graph_reused,
                submit_us = t.submit.as_micros() as u64, device_us = device_us,
                gpu_busy_us = gpu.as_ref().map(|g| g.busy.as_micros() as u64), gpu_span_us = gpu.as_ref().map(|g| g.span.as_micros() as u64), gpu_gap_us = gpu.as_ref().map(|g| g.gap.as_micros() as u64),
                "a timed step (just after her bind, or a steady one sampled while watched), split: the CPU's submit and the device's run");
        }
    }
}

impl<'c, 'm> UnifiedTier<'c, 'm> {
    pub fn new(ctx: &'c mut Context<'m>, home: KvHome) -> Self {
        let batch = Batch::allocated(i32::try_from(ctx.n_batch()).unwrap_or(i32::MAX), 1); // unwrap_or: a batch past i32 is the most llama can address
        // Her lessons replay the routing she served (IN-PROCESS-LEARNING.md), so the tier records it from
        // her first step. A context that cannot record has its lessons refused by the engine, by name.
        match ctx.record_routing() {
            Ok(capture) => continuum_base::probe!(class = "persona.routing.capture", capture = ?capture, "the tier records the routing its minds serve"),
            Err(refused) => continuum_base::probe!(class = "persona.routing.capture_refused", refused = %refused,
                "the tier cannot record its minds' routing; their lessons on this base are refused until it can"),
        }
        let streams = vec![None; ctx.n_seq_max() as usize]; // u32 to usize: lossless on every target this runs on
        let stream_genes = vec![None; streams.len()];
        let stream_steps = vec![0; streams.len()];
        let views = PersonaBlocks::storage_viewable(ctx);
        let storage = if views { PersonaBlocks::storage_bytes(ctx) as u64 } else { 0 }; // usize to u64: lossless
        let page_rows = PersonaBlocks::page_rows(ctx);
        let sight = (0..streams.len()).map(|_| visual::Boundary::default()).collect(); // cold: once, when the tier is built
        Self { ctx, streams, sight, learning: None, last_rebind: None, after_bind: None, sampling: sampling::Sampling::default(), shared_steps: 0, in_flight: None, stream_genes, stream_steps, home, views, storage, page_rows, batch, order: batch::RowOrder::default(), graphs: KeptGraphs::new(), observe: continuum_sage::component::node().reader(continuum_sage::component::OBSERVE, continuum_sage::component::presence_key(ENGINE_PART)), training: None, replacement: None }
    }

    /// What the context holds now, per allocator (UNIFIED-PAGING.md, slice 3b).
    pub fn held(&self, into: &mut llama::Held) -> Result<(), llama::Unaccounted> {
        self.ctx.held(into)
    }

    /// Her KV memory: a block over her own file, attached as her storage on every node. Where the device
    /// views host memory the stream views it; where it cannot (a discrete GPU) it is her rows' home on the
    /// host and her rows are copied between it and the stream, so the context's one backing is still the only
    /// device memory any mind uses (UNIFIED-PAGING.md, "One kind of block").
    fn kv_memory(&mut self, mind: MindId, native: &mut PersonaBlocks) -> Result<KvMemory, TierRefusal> {
        let KvHome::Mapped(files) = &self.home else { return Ok(KvMemory::Native) };
        let bytes = PersonaBlocks::storage_bytes(self.ctx);
        if bytes == 0 {
            continuum_base::probe!(class = "persona.kv_home.native", "this context is not the Core's shape: minds' KV moves by row copy");
            self.home = KvHome::Native;
            return Ok(KvMemory::Native);
        }
        let (memory, at, len) = KvMemory::mapped(mind, files.file(mind), bytes).map_err(|_| refused(mind, "her KV file could not be mapped"))?;
        // SAFETY: `memory` owns the mapping and is held in her `Blocks` after `native`, so it outlives the
        // fork blocks that view it; nothing but the fork writes it.
        unsafe { native.attach_storage(self.ctx, at, len) }.map_err(|refusal| self::native(mind, "the fork refused her KV storage", refusal))?;
        Ok(memory)
    }

    /// The stream `mind` is bound to, if she is in the execution stream.
    pub fn stream_of(&self, mind: MindId) -> Option<Stream> {
        self.streams.iter().position(|held| *held == Some(mind)).map(stream_at)
    }

    /// The logits of the last decode's token `i`, in the order its steps were given (the tier submits them in its
    /// streams' order), for a token whose logits were asked for; negative counts from the engine's end.
    /// libllama synchronizes on result retrieval, so reading them also attests the last decode landed.
    pub fn logits_ith(&self, i: i32) -> &[f32] {
        let logits = self.ctx.logits_ith(self.order.engine_index(i));
        if let Some(step) = &self.in_flight {
            step.land(Some(self.ctx));
        }
        logits
    }

    /// The last position `mind`'s stream holds, while she is bound.
    pub fn position_of(&self, mind: MindId) -> Option<Pos> {
        self.stream_of(mind).and_then(|stream| self.ctx.memory_seq_pos_max(stream.seq()))
    }

    /// How many decodes on this context reused a built graph (libllama's counter).
    pub fn graphs_reused(&self) -> u64 {
        self.ctx.graphs_reused()
    }

    /// How many computes this context submitted (the fork's counter): one a step, wherever its minds' streams are.
    pub fn graphs_submitted(&self) -> u64 {
        self.ctx.graphs_submitted()
    }

    /// What reading steps through the fork's step view cost: steps, slots pointed, waits.
    pub fn step_view_stats(&self) -> llama::sys::llama_step_view_stats {
        self.ctx.step_view_stats()
    }

    /// Sample her next token from output `i` of the last decode with her turn's sampler. Like
    /// [`Self::logits_ith`], reading the logits synchronizes, so it also attests the last decode
    /// landed. A step her sampler refuses (a token its grammar cannot accept) is named, never a
    /// token.
    pub fn sample(&self, sampler: &mut TurnSampler, i: i32) -> Result<i32, ChatRefusal> {
        let token = sampler.sample(self.ctx, self.order.engine_index(i))?;
        if let Some(step) = &self.in_flight {
            step.land(Some(self.ctx));
        }
        Ok(token)
    }

    /// The device as this engine's context sees it: its own model, context and compute against all the device holds.
    pub fn device_account(&self) -> Option<llama::DeviceAccount> {
        self.ctx.device_account()
    }

    /// The compute bytes the graphs kept per mind hold beside the context's own: a part of the account's `compute`.
    pub fn kept_graph_bytes(&self) -> u64 {
        self.ctx.kept_graph_bytes() as u64
    }

    /// The bytes `mind`'s stream holds, while she is bound (her footprint in the context).
    pub fn state_bytes_of(&self, mind: MindId) -> Option<u64> {
        self.stream_of(mind).map(|stream| self.ctx.seq_state_bytes(stream.seq()))
    }

    /// The raw context, past every binding: only for custody replays that must put foreign state on a
    /// stream (an adopted context). Never on the production path.
    #[cfg(feature = "test-fixtures")]
    pub fn raw_context(&mut self) -> &mut Context<'m> {
        self.ctx
    }

    /// How the last move in met her blocks; `None` when she had never been saved.
    pub fn last_rebind(&self) -> Option<Rebind> {
        self.last_rebind
    }

    /// Her blocks back from what a stop handed over (UNIFIED-PAGING slice 2), bound when she is next
    /// scheduled. With her KV file (`kv`): taken over as this core's filesystem allows
    /// (`takeover.rs`), attached as her storage, and her record read over it, so the fork checks owner, epoch,
    /// generation, layout and the storage's bytes before she runs (`KvMemory::restored`). A refused restore
    /// leaves the file where the manifest names it. Without one, her record carries her rows (a record
    /// from before her storage was attached on this node, or a format-1 record migrated once) and they are
    /// copied into her storage.
    pub fn restore(&mut self, mind: MindId, record: &std::path::Path, kv: Option<&std::path::Path>, generation: u64) -> Result<Blocks, TierRefusal> {
        let Some(kv) = kv else {
            let mut blocks = self.blocks_for(mind)?;
            blocks.native.read_file(record, generation).map_err(|e| native(mind, "the fork refused her record", e))?;
            blocks.saved = Saved::Restored;
            return Ok(blocks);
        };
        let KvHome::Mapped(files) = &self.home else { return Err(refused(mind, "her KV file needs a mapped home on this node")) };
        // Rust drops locals in reverse declaration order. Keep the mapping alive on every
        // refusal, including a record that fails verification after its storage is attached.
        let memory;
        let mut native = PersonaBlocks::new(self.ctx, owner_of(mind)).ok_or_else(|| refused(mind, "this context's memory has no persona move"))?;
        let bytes = native.file_storage(self.ctx, record, generation).map_err(|e| self::native(mind, "the fork refused her storage layout", e))?;
        let (mapped, at, len) = KvMemory::restored(mind, kv, files, bytes).map_err(|why| match why {
            kv_home::TakeoverRefusal::NoGrant { .. } => refused(mind, "the drive has no room for this core's copy of her KV file; the stop's stays as it is"),
            kv_home::TakeoverRefusal::File(_) => refused(mind, "her KV file is absent or not the length her storage maps"),
            kv_home::TakeoverRefusal::NoLinks => refused(mind, "this drive gives a file no second name"), // a KV file is copied, never read in place: not reached
        })?;
        memory = mapped;
        // SAFETY: `memory` owns the mapping and is held in her `Blocks` after `native`, so it outlives the fork
        // blocks that view it; nothing but the fork writes it.
        unsafe { native.attach_storage(self.ctx, at, len) }.map_err(|refusal| self::native(mind, "the fork refused her KV file as her storage", refusal))?;
        native.read_file(record, generation).map_err(|e| self::native(mind, "the fork refused her record", e))?;
        let kept = self.kept_for(mind);
        Ok(Blocks { native, saved: Saved::Restored, sight: visual::Boundary::default(), memory, _resident: self.graphs.resident(), paging: continuum_blocks::Paging::default(), reached: 0, kept })
    }

    fn move_in(&mut self, mind: MindId, blocks: &mut Blocks) -> Result<(), TierRefusal> {
        if self.streams.iter().flatten().any(|held| held.persona == mind.persona) {
            return Err(refused(mind, "already bound"));
        }
        // a free sequence is only her name while bound: which physical stream holds her is the fork's choice, by the rows
        // each stream still keeps of hers (llama_kv_cache::persona_empty_stream)
        let slot = self.streams.iter().position(Option::is_none).ok_or_else(|| refused(mind, "the occupant has not moved out"))?;
        let stream = stream_at(slot);
        // A mind with nothing to bind starts on this stream as it is, so it must hold nothing (the
        // context may have been in use before this tier wrapped it). The engine's own memory is the
        // evidence, never this tier's bookkeeping.
        if blocks.saved == Saved::Never && self.ctx.memory_seq_pos_max(stream.seq()).is_some() {
            return Err(refused(mind, "her stream already holds another sequence's state"));
        }
        self.last_rebind = None;
        // a mind whose storage the device views is bound even before her first save, so she decodes straight
        // into it from her first token; where her rows are copied, she decodes into the stream and her first park
        // copies them home
        if blocks.saved == Saved::Never && blocks.memory.held() && self.views {
            blocks.native.bind_fresh(self.ctx, stream.seq()).map_err(|e| bind_refused(mind, e))?;
        }
        if blocks.saved != Saved::Never {
            // the KV pager brings a parked mind's pages back ahead of her bind; one it had not is brought by the bind
            // what her bind requests is only the pages let go, never her whole reach (the M5 12-21: every miss said 6.6 GB)
            // unreadable, her bind requests every page, so her whole reach is the miss and the row says why
            let missed = match blocks.native.residency().pages() {
                Ok(pages) => pages.iter().filter(|page| !page.resident).fold((0u64, 0u64, None), |(bytes, n, why), page| (bytes + page.bytes, n + 1, why)),
                Err(unread) => (blocks.reached, 0, Some(unread)),
            };
            if let (bytes @ 1.., pages, why) = missed {
                continuum_base::probe!(class = "persona.kv_pager.missed", key = ?mind.persona, bytes = bytes, pages = pages, reached = blocks.reached, unread = ?why,
                    "a mind bound before the KV pager brought her pages back: her bind requests them");
            }
            // A parked walk can resume on another sequence. The native bind moves KV only.
            // Name its mixture before any quote, replay or drain, even without a prefill.
            let route = self.learning.as_ref().and_then(|open| open.genes_for(mind));
            if let Some(genes) = &route {
                self.wear(mind, stream, genes)?;
            }
            if let Err(error) = blocks.native.bind(self.ctx, stream.seq(), owner_of(mind)) {
                if route.is_some() {
                    self.forget_stream_genes(stream);
                }
                return Err(bind_refused(mind, error));
            }
            self.last_rebind = Some(match blocks.saved {
                Saved::From(from) if from == stream => Rebind::SameSequence,
                Saved::Restored => Rebind::FromFile,
                _ => Rebind::OtherSequence,
            });
        }
        self.graphs.bind(self.ctx, stream.seq(), owner_of(mind).persona);
        self.sight[slot] = std::mem::take(&mut blocks.sight);
        self.streams[slot] = Some(mind);
        self.after_bind = Some((mind, 0));
        // counted since the context began and said here because a bind is rare and a step is not: over any window, how
        // many steps served several minds, how many of those had their streams apart, and the computes they all took
        let view = self.step_view_stats();
        continuum_base::probe!(class = "persona.engine.computes", persona = %mind.persona.0, computes = self.graphs_submitted(), shared_steps = self.shared_steps,
            viewed_steps = view.steps as u64, slots_pointed = view.pointed as u64, view_waits = view.waited as u64, "the engine's computes and shared steps as a mind binds");
        Ok(())
    }

    fn move_out(&mut self, mind: MindId, blocks: &mut Blocks) -> Result<(), TierRefusal> {
        // whether her save waits for the device is the fork's one owner's decision (llama_device_fences): a pointer move
        // waits for nothing, a save by bytes for her own sequence's last work
        let slot = self.streams.iter().position(|held| *held == Some(mind)).ok_or_else(|| refused(mind, "not bound"))?;
        let stream = stream_at(slot);
        blocks.native.save(self.ctx, stream.seq()).map_err(|e| native(mind, "the fork refused her save", e))?;
        blocks.sight = std::mem::take(&mut self.sight[slot]);
        blocks.saved = Saved::From(stream);
        blocks.reached = blocks.native.reached_bytes() as u64; // usize to u64: lossless
        self.streams[slot] = None;
        self.forget_stream_genes(stream); // the next mind here names her own genes
        Ok(())
    }

    /// Her stream's kept points' home: beside her KV, mapped where her KV is and host memory where it is the fork's.
    fn kept_for(&mut self, mind: MindId) -> kept::KeptSlabs {
        let home = match &self.home {
            KvHome::Mapped(files) => kept::KeptHome::Mapped { dir: files.dir().to_path_buf(), takeover: files.takeover() },
            KvHome::Native => kept::KeptHome::Native,
        };
        kept::KeptSlabs::new(mind, home, PersonaCheckpoint::rows_bytes(self.ctx), PersonaCheckpoint::ROWS_ALIGN)
    }
}

impl Tier for UnifiedTier<'_, '_> {
    type Fence = Moved;
    type Blocks = Blocks;

    fn name(&self) -> &'static str {
        TIER
    }

    /// New blocks for `mind`, stamped with her owner and epoch.
    fn blocks_for(&mut self, mind: MindId) -> Result<Blocks, TierRefusal> {
        let mut native = PersonaBlocks::new(self.ctx, owner_of(mind)).ok_or_else(|| refused(mind, "this context's memory has no persona move"))?;
        let memory = self.kv_memory(mind, &mut native)?;
        let kept = self.kept_for(mind);
        Ok(Blocks { native, saved: Saved::Never, sight: visual::Boundary::default(), memory, _resident: self.graphs.resident(), paging: continuum_blocks::Paging::default(), reached: 0, kept })
    }

    fn begin(&mut self, mind: MindId, blocks: &mut Blocks, direction: Direction) -> Result<Moved, TierRefusal> {
        let asked = std::time::Instant::now();
        // the steps that read her while bound end with her move out (none read her while she is away)
        let reads = match direction {
            Direction::In => 0,
            Direction::Out => self.stream_of(mind).map_or(0, |stream| self.steps_since_move(stream)),
        };
        match direction {
            Direction::In => self.move_in(mind, blocks)?,
            Direction::Out => self.move_out(mind, blocks)?,
        }
        // her mapped file is the stream's view where the device views it, so no byte moves; otherwise her rows
        // are copied between it and the stream
        let by = if blocks.memory.held() && self.views { By::Pointer } else { By::Copy };
        let moved = blocks.native.last_move();
        let traffic = Traffic { kv_bytes: moved.kv_bytes, rs_bytes: moved.rs_bytes, kept_rows: moved.kept_rows, waited: moved.waited, move_id: moved.move_id };
        let mut times = [llama::MoveTime::default(); LANDED_PER_MOVE];
        let n = blocks.native.take_landed(&mut times);
        let mut landed: Landed = [None; LANDED_PER_MOVE];
        for (slot, t) in landed.iter_mut().zip(&times[..n]) {
            let direction = match t.direction {
                llama::MoveDirection::Out => Direction::Out,
                llama::MoveDirection::In => Direction::In,
            };
            *slot = Some(DeviceTime { move_id: t.move_id, direction, device: std::time::Duration::from_micros(t.device_us), legs: t.legs, timed: t.timed });
        }
        self.record_move(mind, blocks, direction, by, traffic, &landed, asked.elapsed(), reads);
        Ok(Moved { tag: FenceTag { mind, direction }, by, traffic, landed })
    }
}

/// One step of the bound mind's decode: her tokens from position `from`, with the logits of the last
/// one if `logits_at_end`. It names no sequence: the tier decodes on the stream she is bound to.
#[derive(Clone)]
pub struct Step {
    pub tokens: Tokens,
    pub from: Pos,
    pub logits_at_end: bool,
    /// The gene set she decodes under. The tier applies it only when it differs from the set
    /// already on the context, and only for her: no step is decoded under another mind's genes.
    pub genes: Genes,
    /// Her rows of this step learn (`lesson.rs`): `None` serves them only.
    pub learns: Option<Learns>,
}

/// The tokens of a step, named, never copied: the one token she just sampled, or a span of her
/// prompt, which is shared once at admission (a chunk is a range of it, never a `to_vec`; a decoded
/// token was a fresh `vec!` every step).
#[derive(Clone)]
pub enum Tokens {
    One(i32),
    Span { of: Arc<[i32]>, from: usize, to: usize },
}

impl Tokens {
    /// A span over its own copy of `tokens`: for a caller holding no shared prompt (an example, a
    /// replay); the serving path names spans of her shared prompt instead.
    pub fn copied(tokens: &[i32]) -> Self {
        Self::Span { of: Arc::from(tokens), from: 0, to: tokens.len() }
    }

    pub fn as_slice(&self) -> &[i32] {
        match self {
            Self::One(token) => std::slice::from_ref(token),
            Self::Span { of, from, to } => of.get(*from..*to).unwrap_or(&[]), // unwrap_or: a span past her prompt names nothing, refused below as an empty step
        }
    }
}

/// A gene set: adapter handles and their scales, shared so steps name it without copying. Empty is
/// the base model.
pub type Genes = Arc<[(Arc<LoraAdapter>, f32)]>;

/// The base model's gene set (no adapters).
pub fn base_genes() -> Genes {
    Arc::from(Vec::new())
}

/// A decode this tier submitted. `llama_decode` may return while the device still runs it (libllama
/// synchronizes on result retrieval, Codex on #6139), so it reports landed only once the tier saw a
/// result read or settled.
#[derive(Debug, Clone)]
pub struct Decoded {
    landed: Rc<Cell<bool>>,
}

impl Completion for Decoded {
    fn complete(&self) -> bool {
        self.landed.get()
    }
}

impl Execute for UnifiedTier<'_, '_> {
    type Work = Step;
    type Done = Decoded;

    /// Her step is a batch of one (unified_tier/batch.rs): one decode path for one mind or several.
    fn submit(&mut self, mind: MindId, step: Step) -> Result<Decoded, TierRefusal> {
        self.decode_steps(&[(mind, &step)])
    }

    fn submit_batch(&mut self, steps: &[(MindId, &Step)]) -> Result<Decoded, TierRefusal> {
        self.decode_steps(steps)
    }

    /// Waits for the last step and reports it failed when its device failed it (out of memory): synchronizing says
    /// nothing, so without this the step that failed would read as landed and its logits be sampled.
    fn settle(&mut self) -> Result<(), TierRefusal> {
        self.ctx.synchronize();
        let Some(step) = self.in_flight.take() else { return Ok(()) }; // nothing submitted since the last report
        step.land(Some(self.ctx));
        match self.ctx.failed() {
            false => Ok(()),
            true => Err(TierRefusal { tier: TIER, mind: step.mind, reason: "the device failed her step", native: Native::DeviceFailed(llama::DecodeRefusal::ComputeFailed.to_string()) }), // cold: only when the device failed her step
        }
    }

    /// The context computes again, its memory and every mind's storage kept; what the failed step wrote is the
    /// caller's to rewind.
    fn recover(&mut self) -> Recovered {
        if let Some(step) = self.in_flight.take() {
            step.land(None); // its graph failed: nothing it measured is hers to read
        }
        match self.ctx.recover() {
            llama::Recovery::Computes => Recovered::Computes,
            llama::Recovery::StillFailed => Recovered::StillFailed,
        }
    }

    /// Her recurrent rows copied out where she stands; her attention KV stays in place (the fork's
    /// `llama_persona_checkpoint_*`). Its buffers are reused take after take.
    type Checkpoint = PersonaCheckpoint;
    /// What her take left of her rows (card ef91d28c): a committed extent, nothing written for a sequence that has
    /// decoded nothing, or the ordinary take's whole point.
    type KeptTake = kept::KeptTake;

    fn checkpoint(&mut self, mind: MindId, into: &mut PersonaCheckpoint) -> Result<u32, TierRefusal> {
        let stream = self.stream_of(mind).ok_or_else(|| refused(mind, "not bound"))?;
        self.check_boundary(mind, stream)?;
        // the fork waits for her sequence's last work before copying her rows (llama_device_fences)
        into.take(&mut *self.ctx, stream.seq(), owner_of(mind)).map_err(|refusal| native(mind, "the fork refused her checkpoint", refusal))?;
        into.pos().ok_or_else(|| refused(mind, "her checkpoint holds no position"))
    }

    fn checkpoint_into(&mut self, mind: MindId, into: &mut PersonaCheckpoint, blocks: &mut Blocks) -> Result<(u32, KeptTake), TierRefusal> {
        let stream = self.stream_of(mind).ok_or_else(|| refused(mind, "not bound"))?;
        self.check_boundary(mind, stream)?;
        // A context with no recurrent rows takes ordinarily: there is nothing to reserve and her handle holds the whole
        // point. `rows_bytes` is the exact length a take of this memory needs (UNIFIED-PAGING.md, "The capture API").
        if PersonaCheckpoint::rows_bytes(&mut *self.ctx) == 0 {
            into.take(&mut *self.ctx, stream.seq(), owner_of(mind)).map_err(|refusal| native(mind, "the fork refused her checkpoint", refusal))?;
            return Ok((into.pos().ok_or_else(|| refused(mind, "her checkpoint holds no position"))?, KeptTake::Ordinary));
        }
        // The reservation lends one extent's worth of room in her own slab. The fork binds its row destinations there for
        // this call only and proves every tensor still views its span before unbinding (a row that went to a buffer of
        // its own is a refusal, never a silent second copy): the handle keeps her header and no pointer into a slab that
        // may move. It waits for her sequence's last work first (llama_device_fences).
        let mut room = blocks.reserve_kept().map_err(|refusal| TierRefusal { tier: TIER, mind, reason: "her slab had no room for the take", native: Native::Reported(refusal.to_string()) })?; // cold: only when her slab has no room — a refusal path, once per failed take
        let taken = match into.take_into(&mut *self.ctx, stream.seq(), owner_of(mind), room.bytes_mut()).map_err(|refusal| native(mind, "the fork refused her checkpoint", refusal))? {
            llama::Kept::Rows => KeptTake::Rows(room.commit()),
            // A sequence that has decoded nothing holds no recurrent rows: the take wrote nothing and `room`'s drop
            // returns its run to the slab. Her point is a header with no extent, rewinding from zero bytes.
            llama::Kept::Stateless => KeptTake::Stateless,
        };
        Ok((into.pos().ok_or_else(|| refused(mind, "her checkpoint holds no position"))?, taken))
    }

    fn rewind(&mut self, mind: MindId, from: &PersonaCheckpoint) -> Result<(), TierRefusal> {
        let stream = self.stream_of(mind).ok_or_else(|| refused(mind, "not bound"))?;
        // the fork waits for her sequence's last work before writing her rows back (llama_device_fences)
        from.rewind(&mut *self.ctx, stream.seq(), owner_of(mind)).map_err(|refusal| native(mind, "the fork refused her rewind", refusal))?;
        self.reset_boundary(stream);
        Ok(())
    }

    fn rewind_from(&mut self, mind: MindId, from: &mut PersonaCheckpoint, src: &[u8]) -> Result<(), TierRefusal> {
        let stream = self.stream_of(mind).ok_or_else(|| refused(mind, "not bound"))?;
        // the fork waits for her sequence's last work before writing her rows back (llama_device_fences); `src` is the
        // bytes of one of her extents, held by the caller for this call — empty where the point was taken without state,
        // and such a point rewinds from no bytes and refuses any.
        from.rewind_from(&mut *self.ctx, stream.seq(), owner_of(mind), src).map_err(|refusal| native(mind, "the fork refused her rewind", refusal))?;
        self.reset_boundary(stream);
        Ok(())
    }

    fn share(&mut self, donor: MindId, her: MindId, head: &PersonaCheckpoint) -> Result<u32, TierRefusal> {
        let from = self.stream_of(donor).ok_or_else(|| refused(donor, "the donor is not bound"))?;
        let into = self.stream_of(her).ok_or_else(|| refused(her, "not bound"))?;
        self.check_boundary(donor, from)?;
        self.check_boundary(her, into)?;
        // the fork waits for both sequences' last work before her sequence joins the donor's cells (llama_device_fences)
        head.share(&mut *self.ctx, from.seq(), into.seq()).map_err(|refusal| native(her, "the fork refused her the donor's prefix", refusal))?;
        head.pos().ok_or_else(|| refused(her, "the shared checkpoint holds no position"))
    }

    fn clear(&mut self, mind: MindId) -> Result<(), TierRefusal> {
        let stream = self.stream_of(mind).ok_or_else(|| refused(mind, "not bound"))?;
        self.settle()?;
        if !self.ctx.memory_seq_truncate(stream.seq(), Pos::ZERO) || self.ctx.memory_seq_pos_max(stream.seq()).is_some() {
            return Err(refused(mind, "the engine could not empty her sequence"));
        }
        self.reset_boundary(stream);
        Ok(())
    }

    fn holds(&self, mind: MindId) -> Result<u32, TierRefusal> {
        self.stream_of(mind).ok_or_else(|| refused(mind, "not bound"))?;
        Ok(self.position_of(mind).map_or(0, |last| last.get().saturating_add(1)))
    }
}

const TIER: &str = "unified";

fn stream_at(slot: usize) -> Stream {
    Stream(slot as i32)
}

fn refused(mind: MindId, reason: &'static str) -> TierRefusal {
    TierRefusal { tier: TIER, mind, reason, native: Native::NotAsked }
}

/// The fork refused: keep its status and name in the refusal.
fn native(mind: MindId, reason: &'static str, refusal: PersonaRefusal) -> TierRefusal {
    let os = refusal.io.map(|io| OsFailure {
        step: match io.step {
            IoStep::Open => OsStep::Open,
            IoStep::Write => OsStep::Write,
            IoStep::Flush => OsStep::Flush,
            IoStep::Close => OsStep::Close,
            IoStep::Replace => OsStep::Replace,
            IoStep::Read => OsStep::Read,
        },
        os_error: io.os_error,
    });
    if refusal.no_free_cell() {
        return TierRefusal { tier: TIER, mind, reason, native: Native::NoRoom };
    }
    TierRefusal { tier: TIER, mind, reason, native: Native::Refused { status: refusal.status, name: refusal.name, os } }
}

/// A refused bind, by who refused: her blocks' stamp (another owner or a stale epoch) or the fork.
fn bind_refused(mind: MindId, refusal: BindRefusal) -> TierRefusal {
    match refusal {
        BindRefusal::WrongOwner { .. } => refused(mind, "her blocks are stamped for another owner or epoch"),
        BindRefusal::NotFresh { .. } => refused(mind, "her blocks were saved before: a fresh bind is only for blocks never saved"),
        BindRefusal::Native(native_refusal) => native(mind, "the fork refused her bind", native_refusal),
    }
}
