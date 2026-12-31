# Unified paging: one block layer for every tier

How memory moves between VRAM, pinned host memory, unified memory, RAM, flash and cold disk. Owner: Fable
(`continuum-blocks`, the Core's consumer); Codex (discrete tiers, the hot tier). Who gets room on a tier, and who
gives it back, is the placement chapter ([SHARED-RESOURCES.md](SHARED-RESOURCES.md)); the engine that uses the
blocks is [THE-LANE-ON-SAGE.md](THE-LANE-ON-SAGE.md).

[Runtime architecture](../README.md#runtime-architecture)

**Contents**

- [The rule](#the-rule)
- [Where it stands](#where-it-stands)
- [Tiers and topology](#tiers-and-topology)
- [Regions and blocks](#regions-and-blocks)
- [Links and transfers](#links-and-transfers)
- [The pager](#the-pager)
- [A mind's memory: the first consumer](#a-minds-memory-the-first-consumer)
- [Other copies of us](#other-copies-of-us)
- [The grid](#the-grid)
- [Per platform](#per-platform)
- [Validators](#validators)
- [The order](#the-order)
- [Open questions](#open-questions)

## The rule

Every byte that moves between tiers is a block moved by a link, and a link is one of three things the hardware
already does: a pointer (memory both sides see), a DMA on a copy stream with an event as its fence, or the OS's own
paging of a mapped file. Never a CPU loop over rows, never an encoding, never a private mover. A block's bytes are
their native layout (KV rows as the cache lays them out, weights as the GGUF does); moving a block never interprets
it.

ggml already gives each: `ggml_backend_dev_buffer_from_host_ptr` wraps memory we own as a device buffer where the
device supports it (Metal, including a file mapping; not CUDA); `ggml_backend_dev_host_buffer_type` gives pinned
memory a DMA reads at full rate; the `_async` tensor calls and `ggml_backend_event_*` give DMA with a fence;
`ggml_backend_cpu_buffer_from_ptr` wraps host memory for the CPU backend.

## Where it stands

Built (`core/continuum-blocks`, the fork's persona storage):

| Piece | Where |
|---|---|
| `TierKind` (`Unified`, `Vram`, `Pinned`, `Ram`, `Flash`) | `continuum-blocks/src/tier.rs` |
| `Region` and `Backing` (device, host, mapped file); `Block<K>` and `Pin` | `region.rs`, `block.rs` |
| `Link<K>::start` returning a `Transfer`; `Completion` (`landed`, `settle`); a `Transfer` dropped unlanded waits for the device | `link.rs` |
| The `Mapping` link (host tier to flash) and `Exchange` (two blocks trading regions: the pointer switch) | `link.rs` |
| The pager, a leaf of `Readiness` (THE-LANE-ON-SAGE.md, "Readiness"): holds, moves and lands blocks, the most pressed mind first; a block held again mid-move never takes the old move's landing | `pager.rs` |
| When a move starts, learned: the `prefetch` use case | `continuum-sage/src/decide/cases/prefetch.rs`, simulated in `slice/room.rs` |
| A mind's KV storage over her own mapped file, viewed by the Core's stream; custody by rename at stop and restart | fork `llama-persona-storage.cpp`, `llama_persona_storage_attach` (`llama.h`); `preserve.rs` |
| Her recurrent state the same way: a switch is a pointer on hybrids too (Qwen3.6-35B-A3B: 3.16 ms to 0.01 ms) | fork `llama-persona-recurrent-storage.cpp`, `llama-persona-view.cpp` |
| An OS-locked lease per running core | `continuum-blocks/src/instances.rs` |
| The OS calls for a writable file mapping, per OS | `continuum-host` (`mod.rs` logic, `unix.rs`/`windows.rs` calls) |
| A form made on the device where the block lies: `Kernel`, `Device`, `Pass`; the Metal and CPU adapters; `fit` (a frame to a projector's input) | `core/continuum-pass` |

Built 2026-12-14 (F1): the board's disk axis per volume (`ResourceKind::Disk(Volume)`), the flash tier's scratch on
each volume in placement order. Proposed: rate-ranked volumes, the `Cold` tier and per-volume tiers, the `Dma`, `DirectIo` and `Staged` links, a mind's
storage as one object with an adapter per memory, the compute workspace as a block, and the remaining consumers
(weights, experts, genes). Each is marked where it is described.

## Tiers and topology

A node's tiers are detected and measured, never listed. Proposed beyond the built kinds: a tier per volume
(`Flash { volume }`, `Cold { volume }`), any number, ranked by measured read and write rate. Two flash volumes are
two tiers; a volume that disappears takes its blocks with it, counted, never assumed still there.

`Topology` (proposed), a SAGE component, keeps every quantity current from the cheapest true source, published as
frame-numbered state so a reader sees how stale a number is:
- **Free memory per tier** is the resource authority's `resources/free`, never a second measurement (two owners of
  "free" once let the 5090's trainer read 428 TB free). On unified memory the GPU's resident bytes are not in the
  OS's available counters, so the authority's unified number must include them.
- **Link and drive rates, passively:** every move is a measurement (bytes over time, by direction and volume); a
  probe runs only for a volume no move has used within its staleness window, and only while it is idle.
- **Volumes** from the OS's notifications (`DiskArbitration`, `WM_DEVICECHANGE`), else its free-space query.
- **Our share against everything else**, so another process's pressure shows as a shrinking budget, not as our
  misses. A budget that grows is an input too: blocks move back up ahead of use, in steps, re-measured between.

**Given less at any tier, at any time** (Joel, 2026-12-02: "adapt to the memory we've been given. Deal with being
given less at any tier at any time, always measured, not assumed or only at launch. Monitored. Someone could start or
stop a game"). Every block (CONTINUUM-ENGINE §6: a message, a result, her span, its tokens, its embedding, the KV
over a run of them) is bound to its tier and lives while held, so drops, moves and deletes follow from the budget
alone, with nothing to call:
- the budget per tier is the resource board's live reading (`resources/board`: capacity, other processes' bytes,
  ours, available), re-read on every poll, never a launch-time number; a person starting a game shows as other
  processes' bytes rising and our available falling at the next poll;
- a shrinking budget demotes the coldest blocks of that tier one tier down, chosen from each block's own read state
  and expected read, until the tier fits; nothing is recomputed (each form moves with its block) and nothing is lost
  (only a block whose last holder let go ends); a block of hers the lane needs next is the last to go;
- a growing budget (the game stops) promotes blocks back up in steps, re-measured between, soonest read first;
- an embedding, a tokenization or a prefill is therefore done once per block and revision, whatever the memory does.

**Gate: the game scenario** (replayed, then live). A recorded window of residents working; at a set moment another
process takes most of the fastest tier, holds it, then lets it go. Passes when: no form is made twice (encoder
calls per block per revision stay one), no block a holder still holds is lost, the lane's worst wait stays within its
bound while the budget falls, and the blocks come back up before their predicted reads after it returns.

**Blocks of blocks: a tree** (Joel, 2026-12-02: "Usually it's trees so like blocks of blocks of blocks. That's how
information works everywhere."). A block's children are blocks. One node kind serves every level: a form's extent, a
message, an act, an activity, a mind, the node; a sequence is a block whose children are in order, and shared prefix
KV is the same tree keyed by prefix (a child shared by many parents is held by each, alive while any holds it). What
each level adds is only its difference: a leaf owns bytes in a form; an inner block owns the region its children's
small forms are packed into (what an OS calls a slab) and the sum of their history, cost and worth. The pager moves a
subtree as one transfer at whatever level its worth says: an activity's block when she switches activity, a mind's
when she is swapped, a single large leaf (her KV) alone. A child larger than its parent's region is its own region.
A child's death returns its extent to its parent; a parent with no live children returns its region and tells its
own parent.

The tree is also the prediction context (Joel, 2026-12-02: "The data from like a block of a file for example or a
group of them are all the same directory, in the same activity and so on up. So they typically move together. And it
gives the prediction context"). Data placed together is used together: a file's blocks under its file, files under
their directory, directories under her activity, activities under her. A read is evidence about its siblings and its
ancestors' other children, so an expectation (`expect`) propagates down from the ancestor a read lands in, weighted by
how that ancestor's children have historically been read together; a block's worth includes its ancestors' path as
features, so the learned policy predicts by where a block lives, not only by its own history.

Shared across minds, and compressed by sharing (Joel, 2026-12-02: "It'll be shared across persona or the
predictions could. Gives you compression ideas"). The tree is content-addressed, so it is a DAG: a file, a directory,
a tool's schema read by several minds is one block held by each of their parents, made, encoded and embedded once for
all of them. A new revision of a file shares every unchanged child with the old one, so an edit costs only its
changed blocks, never a re-read or re-embed of the whole. Predictions split the same way: how a subtree's children
are read together is a property of the content, learned once and held on the shared block as a prior; each mind
holds only her difference from it, as her genome holds her difference from the base. A pattern one mind taught the
shared block predicts for every mind that reaches it.

A move of a subtree keeps the rules every move keeps (Codex's review, 2026-12-02): the region stays a claim on the
one grant owner, never a private pool; the destination is published to readers only after the transfer's fence; the
source stays pinned and valid until its last reader lets go; and a returned extent carries a generation, so a stale
handle can never read a later tenant's bytes. Each move records bytes moved against bytes its children were then
read for: a hot child pulling a mostly cold parent across tiers shows as a low ratio, and the pager's answer is to
move that child alone, one level down the tree.

### Small forms share slabs; slabs move; a worker defragments them by use

**Layout is the second level, under worth (Joel, 2026-12-12: "making them sequentially aligned so they move better
together ... alike, or frequently used together get bulk combined, potentially with room for appending ... OpenCV did
this a lot under the hood"; "It's like defragging in real time by worker").** Worth decides *what* is fast; layout
decides what a decision *costs*. Blocks that are read together, or are alike, lie in one contiguous run of one slab,
in the order they are read, so relief, a prefetch or a swap of them is one bulk copy, one DMA or one residency change,
never a gather of strided pieces. This holds whatever the cache's hits and misses, on every link.

- *A slab* (`continuum-blocks` `slab.rs`) is one page-aligned region of one tier holding many forms as extents; the
  pager moves the slab, or a run of it, never a form at a time.
- *Headroom, as a `cv::Mat`'s step or a vector's capacity.* A form that grows at an end (a mind's KV at her tail, a
  vector, a log) is given room past its end in its slab, so an append writes in place and moves nothing; a full slab
  grows geometrically, and a mapped slab takes disk only as it is written. Nothing reserves a form's largest size up
  front.
- *Views with a stride.* A form with several dimensions is laid out by how it moves, and each reader sees it through a
  strided view (a Mat's ROI): no reader copies it into the shape it wants.
- *The packer is a SAGE component* (SAGE.md), a defragmenter that runs continuously by use, not only by free space. It
  reads what the blocks already carry, their place in the tree (mind, activity, act) and their co-read history
  (`life`: reads, cadence, worth), and decides slab membership and order: read together goes together, alike goes
  together (a prefix, a gene, a tool schema shared across minds is packed once and held by each parent, so sharing
  also compresses), and when co-reads drift it repacks. It moves whole runs, in the Core's wait and never on its
  step, under the move rules above (the destination published after its fence, the source valid until its last
  reader lets go), and each repack records what it saved: later moves of that run against the gathers it replaced.
- *The win is far fewer copies, not faster ones (Joel, 2026-12-12: "It's not MANY copies as much as it is far
  fewer").* The system's workers optimize two numbers continuously, each a per-window measurement: transfers per
  swap, relief or prefetch (one run where there were twenty gathers), and bytes held per distinct content (alike
  blocks and overlap held once: a shared prefix, a gene, a schema, an unchanged child of a new revision). A repack or
  a merge is kept only if those fall on the window after it.

**A mind's KV, first consumer (2026-12-12).** The fork lays her storage out tensor-major and window-sized
(`llama-persona-view.cpp` `lay_out`: each layer's K across all 262,144 cells, then its V, then the next layer: 1,440
MiB per mind on the M5, whatever she holds), so a range of her tokens across the layers, the unit that moves together,
is 20 strided extents, and wrapping her storage wires all of it. Her storage becomes page-major: a page is every
layer's K and V for one run of tokens, contiguous; pages lie in token order in her slab with headroom at her tail; each
layer reads a page through its strided view. Her oldest tiles let go, her newest brought in, or a shared prefix's
pages copied between minds, are then each one run. The layout change is a KV file format change: every mind's
preserved context is carried across by a migration that writes her new file from her old one before the old is
retired, never a refusal that costs her context (12-12: a back-out across a KV format cost seven minds theirs).

**Every swap is one verb: get the next subtree ready (Joel, 2026-12-07).** Switching minds, switching one of her
activities, a tool call like her last, a gene about to be worn, a prefix another mind already made: each is the same
event, the next subtree she will touch, and each is made ready the same way, during the step before it (N+1 ready
before N lands). Nothing in the pager knows which kind it is:
- *what comes next* is the lane's horizon (which mind, which activity) and the tree's own expectation (a read lands in
  an ancestor and raises its siblings: the tool she called and the files it read are siblings under the act that
  called them, so a similar call finds its schema, its prefix and often its result already near);
- *how far to bring it* is worth: the smallest subtree whose children will be read, moved one transfer, at the tier its
  lead time allows;
- *what it costs* is the link's measured rate against the slack before its use.

Focus is not ignorance. An activity's subtree is what is resident at full detail while she works in it; every other
activity stays in her one memory and her one head (CONTINUUM-ENGINE §5.1), at the level of detail its worth earns, so
she always knows what she is doing elsewhere and can reach any of it. Cross-pollination needs no mechanism of its own:
the tree is a DAG, so a file, a finding or a tool's result reached in one activity is the same block in another, and a
recall that brings it into her focus is a read like any other, which raises its worth and brings its neighbours. A
smaller focused context is the speed and the coherence (less clutter, as in a person's attention); the cross-activity
reach is the same blocks at a coarser level, never a copy and never a wall.

**A new class gets all of this by declaring its key, its forms and its parent.** Prediction, prefetch, sharing,
paging, persistence and its price on every tier come from the block; which of them to use, when and how far is the
controller's learned policy over every block's facts, per node, from its own receipts. No consumer writes a policy,
and a new kind of swap is a new subtree, not a new mechanism.

## Regions and blocks

```rust
pub struct Region { tier: TierKind, backing: Backing, bytes: u64 }   // RAII: drop returns it to its tier
pub enum Backing { Device(NativeBuffer), Host { ptr: NonNull<u8> }, Mapped { file: MappedFile, offset: u64 } }
pub struct Block<K> { key: K, region: Region, .. }                    // the key is the consumer's own type
pub struct Pin<'b>(..);                                                // while held, the block does not move
```

A block's key is its consumer's type (a mind, a model shard, an expert, a gene), never an enum in the floor crate,
which would make it depend on the crates above it. A block is pinned while device work reads it, and only then.
Nothing is reserved for a phase of work: a gene's learning state (its shadow adapter and its optimizer moments,
keyed by the gene) is an ordinary block, streamed to the device ahead of the steps her labelled rows ride, pinned
while one reads it, and demoted when none is due, exactly as her KV is (MIND-PARTS §8c; Joel, 2026-11-30: "streamed
in not reserved").

### Every block carries its life (Joel, 2026-12-05)

"The memory blocks themselves must encapsulate info such as usage history, paging history, encoding/decoding and
pointers etc so nothing can ever be done twice or thrown away when it's needed." A context block already does
(`continuum-context` `MemoryBlock`: its forms, reads, history and worth, CONTINUUM-ENGINE §6); the floor `Block` did
not, so the engine's own memory (her KV storage, its device view, a graph slot, a recorded command stream, the compute
workspace) was made, moved and freed by code that knew nothing of its past. The life moves down into this crate, once,
and every block has it:

```rust
pub trait Form: Copy + Eq + Hash + Debug + Send + Sync + 'static { const ALL: &'static [Self]; fn slot(self) -> usize; }
pub struct Life<F: Form> { reads: Reads<F>, history: History<F> }   // on every Block<K, F>
// history entries: Born, Read(F), Expected(F), Made(F) { took, bytes }, Moved { from, to, bytes, took }, Let(F), Died
```

- **Forms are the consumer's enum, never the floor's.** Context: bytes, tokens, embedding. Her KV: her rows (the mapped
  file) and the device's view of them (the wrapper a backend builds over the mapping). A gene: adapter, optimizer
  moments. A recorded step: its encoded command stream. Each form's making is measured into its block's history.
- **Nothing is done twice.** A form, once made, is reached through its block; remaking it is a lookup that finds it.
  A consumer never makes a form outside its block and never frees one: it lets go of its hold, and the block keeps
  the form until the controller lets it go.
- **Nothing needed is thrown away.** Only the controller lets a form go or moves a block, ranking by the worth each
  block computes from its own life (remake cost over bytes, discounted by its next read); demotion goes one tier
  down, and only the bottom tier deletes.
- **Thrash is a measured fact.** Every move lands in its block's history with its way (in toward its reader, or out),
  whether it reused the bytes where they lie or copied them, its bytes, host time and the device's own time once the
  copies land, so a block brought in and sent out again with no read between is a counted thrash (`Paging`,
  `Block::paged`, `Block::moves`). The policy's price for evicting it includes the return it will cost, so hysteresis
  comes from history, never from a constant.
- **A mind's KV records the same life** (Codex, 2026-12-05). Her rows live in the engine's memory, not a `Block`'s
  region, so her tier's blocks carry the record itself (`continuum_blocks::Paging`, continuum-persona-llama
  `unified_tier/paging.rs`). The scheduler owns who runs; each bind and retire it asks for lands in her record: a hot
  handoff on a device that views her storage (the M5) is a reused move of 0 bytes, an eviction and a restore on a device
  that copies (CUDA) are copied moves by their bytes, each direction counted on its own side with the decode steps
  that read her between. Her lived routing while she is away is charged to her (`Blocks::held`,
  `llama_persona_routing_bytes`). Probe: `persona.blocks.moved`.
- **One controller, not serial.** Blocks tell their watcher each change (`Watch`); the controller reads the latest
  state from the blocks on its own worker. Its decision is a `decide` use case. Moves run in parallel on the movers.
  Only the tier ledger's accounting is one owner's serial work (SHARED-RESOURCES.md, "One authority"). The engine
  thread reads a published table and never waits for a decision.
- **A consumer writes only its difference:** its key, its forms, how each form is made from the one it was born in,
  and optionally its parent in the tree. Reads, history, worth, paging, pins, persistence (the durable lifecycle
  below) and moving with her when she swaps come with the block.

Order: (1) the life moves from `continuum-context` into this crate, generic over `Form`, the context block a consumer
of it, test counts unchanged; (2) `Block` carries it and every placement change records `Moved`; (3) her KV storage
becomes a block whose device view is a form, so binding, unbinding and stopping never rebuild or free it outside the
controller; (4) graph slots and recorded encode streams become forms of the step's block, kept per mind across a
switch.

### A form is made by a pass, where the block lies (Joel, 2026-12-24)

"Anything with more than a short array" is made by pointer on the fastest hardware the node has, and the way it is
made is written once. A block's forms are made from one another by a **pass** (`core/continuum-pass`): a kernel
compiled once per device and run over regions in place. Nothing is decoded, encoded, hashed or copied to make a form,
and on unified memory what the kernel wrote is already where its next reader looks.

```rust
pub trait Kernel: Sealed { const NAME: &'static str; const BINDS: &'static [Access]; type Params: Pod; }  // apart from any device
pub trait On<D: Device>: Kernel { const SOURCE: D::Source; }                                      // one line per device
pub trait Device { type Source; type Compiled; fn compile<K: On<Self>>(&self) -> Result<Self::Compiled, Refused>; fn run(&self, scope: &mut Scope, steps: &[Step<Self>]) -> Result<Ran, Refused>; }
pub struct Scope<'a> { shared: &'a [&'a Region], held: &'a mut [&'a mut Region] }                 // read by many, or written alone
```

- The parent owns what every kernel needs: compiling once, binding regions in order, refusing a step that writes a
  region others share or binds a written region twice, and running several steps as one submission so a form made in
  two kernels costs one round trip to the device. A submission borrows its written regions alone until the device
  has finished: two submissions over one output, a slice of a written region kept across the write, and a region
  both shared and held are each a compile error (the `compile_fail` proofs on `Scope`, run by CI), while any number
  of submissions read one source at once.
- A device adapter holds only its calls. `metal.rs` views each region where it lies (`newBufferWithBytesNoCopy`);
  `cpu.rs` runs a kernel as a function and is the reference every other adapter is checked against, bit for bit.
  `metal.rs` is the unified adapter: one buffer and no transfer, so it refuses a device with memory of its own by
  name (`Refused::NotUnified`, an Intel Mac's discrete GPU), where a view would be a copy the pager never saw. A
  discrete device is one more adapter over the same parent (Codex): transfer in, run, transfer out.
- A kernel is its parameters, what it binds, one `On` line beside each device's source, and the entry that proves
  its regions. A device indexes its buffers by a kernel's parameters and takes its binds as given, so neither is a
  caller's to supply. Kernels are declared only in this crate (`Kernel` is sealed) and a step is made only there:
  `Fit::run` refuses a frame that holds fewer bytes than its fitting reads before it makes one, and nothing outside
  the crate can make a step, from a compiled kernel or written out (the `compile_fail` proofs on `Step` and
  `Kernel`, with the public fit run beside them; Codex on #6559). What a kernel says of its binds is checked on
  each device when it compiles: the CPU hands a function shared slices for what it reads, and Metal compares what
  the compiled function says of each buffer and refuses a source that could write a region its kernel only reads,
  could not write one it holds to write, could write its parameters, or binds a buffer the kernel never declared
  (`Refused::BindsDiffer`).

First kernel, `fit`: a frame made ready for a vision projector. It reproduces the engine's own preprocessing (the
fork's `mtmd-image.cpp`: Pillow's two fixed-point resampling passes, then `(sample / 255 - mean) / std` in rows of
interleaved floats) so the device's result is the same bytes the engine would have made. A crop is an offset into the
frame; the per-axis tables are a few kilobytes made once per layout.

Measured on the M5, 2026-12-24 (worktree at canary 4ccee9945a plus this crate; fork 48986cbee):

| Frame to fitted | Engine's own resize and normalize, CPU, best of 20 | `fit` on Metal, median of 50 |
|---|---|---|
| 1280x720 to 896x504, bicubic | 3.20 ms | 0.56 ms |
| 320x240 to 448x336, bicubic | 0.60 ms | 0.29 ms |
| 613x409 crop of 1280x720 to 448x308 | 0.87 ms | 0.36 ms |
| 640x480 to 224x224, bilinear | 0.48 ms | 0.28 ms |
| 1920x1080 to 28x28 | 1.24 ms | 1.00 ms |

All five are the engine's bytes exactly (the hash of its floats, in `fit/proof.rs`), on both adapters. The Metal
column is `cargo run --release -p continuum-pass --features test-fixtures,metal --bin pass-fit`, beside a serving core; each
run views four regions, submits once and waits, so about a quarter of a millisecond of it is the submission and not
the kernel, and a small frame gains little from the kernel alone. Timed by stage over the eight proof cases (M5,
2026-12-24, 50 submissions each): the four region views take 20 to 23 us together, encoding 2 to 3 us, and commit
plus the wait 280 to 650 us. The floor is the commit and the synchronous wait, so it falls by putting more work in
one submission and by not waiting (a completion the pass publishes), not by keeping views. The CPU adapter is the reference, and it is what a node
with no device adapter runs, so its sums are added in the order a CPU is fastest at: samples side by side are cut at
a fixed width, and the pass down takes a whole working row by one weight, both forms the compiler takes many bytes of
at a step (every sum is integer, so the order changes no bit). Measured on the M5, 2026-12-24 19:34Z, median of 50,
three runs, no core serving: 4.2 to 4.4 ms on the first row and 1.2 ms on the last, where walking each pixel's own
taps took 7.4 and 3.6 ms; every case of the proof set is 1.5 to 2.9 times faster, the camera cases 4.5 ms from 9.4. What the device path removes is everything before this stage:
today a frame reaches the projector through a PNG encode, two base64 round trips, two hashes, a blob written and
read, and a PNG decode, about 6.6 ms of CPU for a frame this size in a separate bench before the resize begins, and
every hop a copy.

Every layout of the frame contract (`continuum-frame`) is read as it lies. Video arrives as luma with half-size
chroma (NV12, I420) and is never made an RGB image at its own size: each plane is resampled across where it lies
(chroma has half the samples, so half the work), and one kernel resamples them down, applies the surface's own
matrix (`Yuv::to_rgb`, in fixed point) and normalizes. Chroma is resampled from where its siting puts it, also for
a part that starts on an odd pixel. The engine reads packed colour only, so there is no engine result to equal;
the planar fit is held to two things instead (`fit.rs` tests): every device makes the CPU reference's bits, and the
result stays close to making colour first at the frame's size and fitting that (measured on the M5, 2026-12-24,
this branch: mean 0.32 to 0.49 of an 8-bit step, worst 3 to 4, from each side's 8-bit working rows).

| Frame to fitted, Metal, median of 50 beside a serving core, two runs | Packed colour | NV12 |
|---|---|---|
| 1280x720 to 896x504, bicubic | 0.55 to 0.64 ms | 0.65 to 0.70 ms |
| 320x240 to 448x336 | 0.29 ms (bicubic) | 0.32 to 0.34 ms (bilinear) |

A turned surface is read turned, never copied upright. The contract's rotation is how the stored surface must be
turned to be upright (clockwise: at `R90` the stored left edge is the upright top) and a part is fractions of the
upright surface. Both become three numbers of the resampling kernel: the byte of the part's first stored sample,
and the bytes to the next sample along the axis the first pass resamples and to the next of its rows (a pixel and a
stride, or the other way round a quarter turn from upright). A kernel always walks forwards through the bytes: the
taps are the upright picture's own, and an axis whose samples lie in the other order has its table reversed
(`Taps::backwards`), which changes no bit of an integer sum. So the same picture stored each way fits to the same
bits (and a turned packed surface to the engine's own bytes); chroma's half-size samples and its siting, which
names a side of the stored surface, are flipped with the axis they lie on, and every siting stored every way comes
out of every device as the reference's bits (`every_device_reads_turned_chroma_where_the_reference_does`). A turned frame costs what an upright one does: measured
on the M5, 2026-12-24, median of 50 beside a serving core, three runs: 613x409 of a 1280x720 screen to 448x308
in 0.35 ms upright and 0.39 ms stored upside down; a 1280x720 NV12 camera frame to 896x504 in 0.39 to 0.49 ms
upright and 0.50 ms as a phone held upright stores it (a quarter turn).

Not built: a frame arriving as a device surface (`Backing::Device`, so a camera's or a renderer's texture is the
block with no copy in; the gain is the copy, since remaking a view per run measured 5 us); the frame's other forms (luminance, edges, flow, a low mip that
finds what changed before any fit is made) as kernels on this parent; the fitted region handed to the engine's
projector with no copy (the fork takes a bitmap today); the RGBA to NV12 kernel in
`continuum-live/src/live/video/metal_gpu_convert.rs` moved onto this parent and out of its renderer plugin; a pass
run as a `Component` on its own worker. `Device::run` returns when the device has finished, which is right inside a
worker and wrong anywhere a mind's step could wait on it.

## Links and transfers

```rust
pub trait Link<K>: Send + Sync {
    fn name(&self) -> &'static str;
    fn start(&self, block: &mut Block<K>, to: Placement) -> Result<Transfer, LinkRefusal>;   // answers at once
}
pub struct Transfer { bytes, started, to: Placement, done: Box<dyn Completion>, into: Option<Region> }
```

The destination region is reserved before the copy; `Transfer::land` hands it to the block only when `done` fires,
so the source stays charged and valid until then, and a refused move leaves the block as it was. A transfer dropped
before its fence waits for the device (settle), so no freed memory is ever still being read.

| Link | Between | What moves | State |
|---|---|---|---|
| `Exchange` | two blocks on memory both sides see | nothing: the regions change owner (the Core's switch on the M5) | built |
| `Mapping` | a host tier and flash | demote: `msync` and `MADV_DONTNEED`, the OS writes dirty pages; promote: `MADV_WILLNEED` | built |
| `Dma` | VRAM and pinned | an async copy on the copy stream, overlapped with compute, an event as the fence | proposed (Codex) |
| `DirectIo` | a host tier and cold | one unbuffered sequential stream on an IO worker, aligned to the drive | proposed |
| `Staged` | VRAM and flash or cold | a mapping or direct read into pinned memory, then DMA: two links as one transfer | proposed |

## The pager

The one part that moves blocks (RAGE's streaming system), a leaf of `continuum_sage::readiness::Readiness`: the parent hears
the lane's horizon, puts the most pressed mind first, measures each move's rate (bytes a second) and publishes her
readiness; the pager says only what a mind's block needs, how one move starts, and how a fence lands it.

| Hears | Says | Need |
|---|---|---|
| the lane's `Horizon` (who steps soon, with her slack; an expert router's routing and the hot tier's plan are the next forecasts), memory pressure, completions | a readiness `Table` (state: each mind ready, preparing with an estimate, or refused) | Urgent when a forecast block will not land in time; Want under pressure; Content otherwise |

Its law, once, at every rung:
- a block is promoted early enough to land before its use: lead time is bytes over the measured link rate;
- under a tier's budget the fastest tier keeps the soonest-needed blocks, and the coldest is demoted one tier:
  demotion, never deletion; only the bottom tier deletes, and only what its owner allows;
- a pinned block never moves; a moving block moves again only after its completion;
- transfers run on the pager's worker; the engine thread reads its table and never waits on a move, and a
  block not resident when needed is a counted miss;
- when a move starts is a `decide` use case (`prefetch`), never a fixed lead: start now, or a learned margin before
  need, or only at need, scored both ways (late: the lane waited; wasted: moved and parked again unused). In the
  simulator, three minds in room for two on the 5090's day: 82.9 s of switching never prefetching, 71.7 s starting
  at park, 68.0 s learned.

The law is a `decide::Policy`, so placement shares the decide module's records, replay and checkpointed learning
with every other decision, and a new law is tried against recorded history without changing the pager.

**Live first cut and what it becomes (2026-12-12, 6ae748247f; Joel: "stream in the next needs for the next mind,
activity or swap, preserve as much overlap as required, evict minimally what's needed ... know priority of what is
optimally expendable ... generically across vram, unified and swap").** After the M5's 16:41Z out-of-memory fault,
minds' KV residency is owned by the KV pager (continuum-persona-llama `kv_pager.rs`, 45e6706d8c), a leaf of SAGE
readiness on its own worker. It hears the lane's horizon (`Readies::heard`), so it keeps the soonest-needed parked
minds' pages resident within the device's own working set and the host's free target, ends the rest's residency
(fork `llama_persona_set_resident`, on her pages or her whole storage's buffer) latest-needed first, and brings a
let-go mind back while the Core decodes another; a bind that finds her away brings her itself and is counted
(`persona.kv_pager.missed`). A mind goes and comes back whole, so short of critical pressure she goes only once the
host's ask (its shortfall and what it displaced unanswered) covers all of her (2026-12-17: one displaced byte let
0.9-3.3 GB go 19 times, each bind asked for it again, and twice that request never returned). The driver tells it facts (Parked, Bound, Grew) and decides no memory. It is the law
above at its coarsest, on one link and a mind as the unit; each step below refines it in place:
1. *Granularity is the page, not the mind.* Her storage is already pages (fork `persona_reach`); relief lets go her
   oldest tiles first and never her newest, so a mind due back soon keeps the rows her next step reads and reloads
   only what she has not touched in longest. The minimal eviction is the fewest bytes of the least worth.
2. *Overlap is held once.* A page shared by several minds (a prefix, `shared_blocks.rs`; a gene; a tool schema) is one
   block held by each parent; its worth is the sum of its holders', so it leaves only when no near holder needs it.
3. *What comes next is a subtree, not a mind.* The horizon names the next mind; her next activity's block names what
   she will read (her focus stream's pages, its genes, its prefix). The pager brings that subtree during the step
   before it, as the "one verb" paragraph above says, and nothing else of hers.
4. *Expendability is worth.* Seconds saved per byte held: the chance it is read before it would come back (horizon
   slack, activity, the tree's co-read history) times its reload cost over the link's measured rate. A clean page on a
   fast drive is cheap to drop; a dirty one costs its write first. One number, learned on recorded traces (`decide`).
5. *One law, three links.* The pager decides; the link differs: Unified ends or requests residency (zero bytes copied),
   Dedicated (the 5090, Windows) moves the page by DMA through the staging ring, Flash is the mapping the OS pages.
   The KV pager's relief and readiness are the Unified link's; a Dedicated leaf moves the same decisions by DMA.
6. *Misses are counted, never refused.* A step whose pages are not in is a readiness miss (counted now): the lane is
   to read the pager's table and step a ready mind while they land, and the miss, its bytes and its wait feed the law above.
Learning rides the same law (fa998f73): its labelled rows and her optimizer moments are blocks with worth, scheduled
by priority and traffic beside serving, never a seat that admission can refuse.

**The Unified link's readiness is not yet true (measured, Fable 2026-12-14; proposed fix for review, Codex for every
non-Metal adapter).** "Bringing a mind in is readiness ahead of her step, never a fault at it", and the `Unified`
adapter's view is "always resident" ("Every memory, one contract" below). On the M5 it is not: 944
`persona.engine.step_split` samples on 9e9255e9f5 put the first step after a bind at 65 ms on the device at 128k-400k
tokens and 117-123 ms past 400k, against 25-30 ms for her next step, reused graph or not. Her pages were requested
resident but held for no command buffer (a paged op reads them through its table, so none names them), and the device
faulted them in on her first step.
- *The fix is the Unified link's, not a new path.* The link's one native verb, `ggml_backend_buffer_set_resident`
  (called by the pager through `llama_persona_set_resident`), means resident for execution: from `true` to `false`
  every graph reads the buffer without a fault, so the readiness the link publishes is true. Metal's implementation is
  its whole diff: the buffer's allocations join or leave one residency set the device's queue holds (a queue holds at
  most 32 sets and the engine has one per page buffer; adding each aborted the M5 core on every boot, 2026-12-14).
  Only a buffer a table reads by address is held (a paged K/V page or a gathered expert slot, marked where
  `ggml_backend_page_offset` / `ggml_backend_moe_gather_entry` first address it); a command's named buffers already
  are. The hold follows the owner's verb and nothing else (sage 021a0f884, replacing ceb7cb8c4's hook on Metal's set
  collection, which held every buffer below the pager's decisions).
- *Every other memory keeps its own link, unchanged in contract.* `Dedicated` (CUDA, the 5090 and Windows) is ready
  when the staging ring's DMA has landed in her device view (the contract above); the verb is not its mechanism. A
  CUDA node whose memory is unified (managed or integrated) implements the verb as prefetch-and-advise, Codex's adapter.
  Metal on a discrete GPU (IntelMac) has no residency sets and stays the open question under "address space, committed
  on touch". Each link returns the same readiness result, so the lane and the pager never branch.
- *Gate:* `serving/replay` under the fleet lease on the M5 and the 5090: first step after a bind within the noise of her
  next at every depth bucket, zero refused binds, turns and act time against the last healthy window.
- *The verb has no latency bound, so it never runs on the lane (measured, the M5 2026-12-18, card 5f5cdd22).* On
  88bfc7122b the scheduler thread called the verb at a bind (`persona_view` -> `ggml_metal_buffer_set_resident` ->
  `-[IOGPUMetalResidencySet requestResidency]`) for a mind whose view the lane had quoted at 4,759,961,600 B, with host
  swap at 17.3 of 18.4 GB, and the kernel call did not return: no step for an hour, a stop that could not complete,
  and a process that could not exit until the OS restarted. Apple documents the request as best effort and deferred
  under contention. So: the pager prices host memory and reclaims idle holds before it asks; the request is prepared
  on the pager's worker ahead of her step, and the lane only reads the readiness it publishes; a view that cannot be
  made resident is a typed outcome the lane acts on, never a wait inside it. Not yet built.
- *A crash inside custody is the lifecycle's next slice, not a new mechanism.* The built custody (one whole-window KV
  file per mind, adopted at start and renamed back at a clean stop) loses her rows to an abort between the two: the M5's
  crash loop of 2026-12-14 left every active mind re-prefilling 176k-366k tokens though her recurrent snapshots
  (`.ckp`) at those depths survived. "Her K/V blocks on the lifecycle" below already resumes at the latest verified
  block and snapshot; that slice is what makes a crash cost a section, never her context.

## A mind's memory: the first consumer

**Built: her storage is hers for life, and the Core's stream is a view of it.** Each mind's KV and recurrent state
are attached over her own mapped file (`llama_persona_storage_attach`); the stream binds her storage when she is on
the Core, so a switch moves no row on unified memory. At a stop her storage is flushed and her file renamed into the
preserved directory with her record (custody by rename: metadata only, no byte copied); a restart clones it into its
own instance directory (blocks shared until written: 2 ms and no space for a 7.6 GB file on the M5's APFS, 2026-12-17),
maps the clone and attaches it, so a core that dies costs only what came after the last stop. Before, the file itself
moved, and the next start reclaimed it with the dead core's directory (the M5, 2026-12-17 14:17Z: 51.7 GB, five minds).
How a file is taken over is one adapter (`takeover.rs`: `Clones`, `Moves`), picked once by asking this core's own directory
whether it clones files. NTFS and ext4 do not: there `Moves` renames it, and a crash starts her cold. Measured on the M5 (Metal,
fork 62923e28b): Qwen2.5-0.5B at 30k, hand-over 14-16 ms and restore 6.8-9.7 ms, her 371 MB file moved by rename,
the tokens after restore equal to the control's. Recurrent state by pointer took the 35B's switch from 3.16 ms to
0.01 ms (fork b46a43f93, a08234c04).

**Proposed (Joel, 2026-12-09: "the kv files should be many not one then it cant reject the whole thing outright";
"worst case its a section of them"; "need a good data structure"): her KV is a chain of blocks, never one file.**
Today each mind's KV is one file sized to her whole window (1,575,813,120 B each on the M5, `live/<instance>/<mind>.1.kv`),
and a restore is all or nothing: one length comparison (`kv_home.rs` `handed`) refuses every row she held, and the
refusal drops its cause (`unified_tier.rs` `restore`, `map_err(|_| …)`). At 17:04:00Z on 2026-12-09 all seven minds
on the M5 were refused so and started cold; Benchy's 201,625-token re-prefill, shared with six others, was still
unfinished 2,307 s later when the next stop came (144,147 tokens held). One file is also slow and gigantic for
everything else that touches it: every flush, rename, copy, backup, eviction or grid transfer is a whole-window
object, so nothing can move, share or drop part of her.

**Built by extending the block objects that exist, no new structure.** Her prompt is already a sequence of shared
`MemoryBlock`s (`continuum-context` `block.rs`: one block per content in the node's `Library`, children in a tree,
each form made once under a `Revision` and refused `Stale` when its encoder changes, homed in a `continuum-blocks`
`Slab` region, paged by worth through `Paged`, its life told through `life::Change`). Her K/V rows are one more form
of those same blocks:
- **`FormKind::Kv` beside `Bytes`, `Tokens` and `Embedding`.** Its encoder is the engine (prefill makes it from the
  block's tokens); its `Revision` is the layout fingerprint (model, K/V types, layer geometry) plus the hash of the
  prefix before the block, since a block's rows depend on what precedes it. A layout change or a different prefix
  makes the form `Stale`, exactly as a vocabulary change does for `Tokens` today; nothing is checked by length.
- **Her KV is her held sequence.** The blocks `HeldViews` already holds for her, in order, are her page table; there
  is no second list and no file sized from her window. Restore reads each block's `Kv` form from the head: current
  ones are bound, the first `Stale` or missing one is where her prefill starts, and only blocks from there are remade.
  The worst case loses a section.
- **Everything else is inherited.** Sharing across minds is the `Library` (a common prefix's rows are one form held
  once); tiers and movement are the block's home region under the pager and `Paged` worth; the durable copy is that
  region mapped on flash under the durable-block lifecycle below; a changed tail retires only the blocks after it.
- **The fork reads a block's rows through a handle, never an address it was handed once** (Joel, 2026-12-09: "you
  can provide handles to the leaf so it gets the best of both worlds"). Where her rows lie is the block layer's
  choice and changes over her life, so the `Kv` form is a handle with one interface and an adapter per layout, the
  same "handles both ways" table below (`grow`, `release`, plus `rows(layer, from, to)` answering the span or the row
  index for that range):
  - *Extent*: her rows as a range of her own mapped region, contiguous per layer, as `llama_persona_storage_attach`
    reads them today; a block is its row range in every layer, its digest over those ranges (Cormac's review).
  - *Shared*: a block held once in the `Library` for every mind whose prefix reaches it, read through a row index
    (attention over a page table), so cross-mind sharing moves no byte; it needs the variable-extent streams in the
    fork (`llama-kv-streams`, owning the `get_k`/`get_v` views).
  A block moves between the two (a mind's private tail becomes shared when a second mind reaches it) by the block
  layer alone; the fork, the driver and the mind never branch on which it is. Phase 1 builds the handle with the
  *Extent* adapter; *Shared* is the second adapter, proving the interface (the outlier-B rule).
- **Why several bound minds copy today, and what Extent changes in the graph** (fork, 2026-12-09). Every stream's
  K/V lives in one tensor per layer, and attention reads the step's streams as one 4D view at a fixed stride
  (`llama_kv_cache::get_k`/`get_v`, stride `nb[2]`); the recurrent state is laid out the same way. A stream can
  therefore hold her rows by pointer only when it is the cache's one stream (`persona_by_pointer`: `n_stream == 1`,
  recurrent `size == 1`); with more, binding copies her rows into the stream's slot. That is why 369d4fed58 reverted
  four streams (the M5 and the 5090, 2026-11-29/30: every restore refused, 52.8% of a replay spent copying). The
  *Extent* adapter makes each bound stream's K/V and recurrent tensors her own region, and attention takes one view
  per stream instead of one strided view, so binding stays a pointer at any stream count, on unified and dedicated
  memory alike. Correction the same hour, from the code: the tier already keeps a bound mind in her own stream slot
  (`UnifiedTier.streams`, `unified_tier.rs:245`), so a switch between bound minds moves nothing whatever the layout;
  what failed on 11-30 is the fork's gate. At more than one stream `persona_storage_bytes` is 0 (no file to restore
  into) and the copied-home mode, which moves only her changed row ranges (`persona_kept`), is gated off with the
  pointer mode. So the first slice needs no graph change: at more than one stream her storage is one stream slot's
  size, binding her into a slot copies in only her changed ranges and parking copies them out, and the pointer mode
  stays for one stream. Per-stream views (above) are kept as the later step that makes even a page-in a pointer.
  Validator: at two streams a switch between bound minds moves zero K/V and recurrent bytes, a restore is never
  refused, and a restart resumes both minds warm with tokens equal to the control (Cormac).
  Only then does the Core bind more than one stream (the placer's fit at the measured cost per stream) and the step
  carry the lead's prefill chunk with every other bound mind's decode row (ONE-FRAME step 3).
- **What it deletes:** the whole-window `.kv` file and its length check, `llama_persona_storage_bytes` sizing, the
  `.tok` side file (her tokens are already the blocks' `Tokens` form), and the driver `History` checkpoint format,
  whose kept points become blocks whose `Kv` form is kept.
- **A kept point is a block, and its ladder holds handles** (designed 2026-12-19, not built; card ef91d28c, PR #6451;
  decided by Codex, the ladder's owner: no interim file per rung). Measured on the M5, 2026-12-17 20:36Z: 85 whole
  checkpoint copies of parked minds, 5.6 GB, as anonymous host buffers the OS could only swap (Aiko).
  - *What it is.* A rung's recurrent rows (~63 MiB on the Qwen3.6-35B-A3B) are one `Extent` in a `Slab` whose `Region`
    is her own mapping on flash (`Region::mapped`), in the subtree the pager already holds for her
    (`PagerAct::Hold`). The ladder (`driver/history/rungs.rs`) keeps its rule and its entry is the extent's handle, the
    rung's end and the basis it was computed under (`KeptCheckpoint { body, end, basis }` today, `body` becoming the
    handle; `leaving_checkpoints` still filters on basis); it holds no bytes and names no file. Her two newest view ends are the same kind of block with a higher
    worth, so "kept in memory because they rewind every act" is the pager's ranking, not a second storage kind.
  - *Cool is not a write the driver makes.* A take lands in her mapped region where the device can read it. Its
    pages are dirty until the OS has written them back: a rung no reader can change is not thereby durable, and only
    after writeback is it clean cache. Letting it leave memory is the `Mapping` link's demote (its dirty pages written back by the
    OS, then dropped), started by relief when memory is wanted, least worth first. The driver's step never waits on
    it: a move answers at once with its `Transfer` and its `Completion` lands as `PagerAct::Landed`.
  - *Warm is the rewind's demand.* A rewind names the rung it will read; that is an expected read on its block
    (`Change::Expected`), the pager promotes it (read-ahead through the same link) ranked with every other mind's
    need, and the rewind proceeds when `Landed` arrives. Nothing is rewritten afterwards: a rung the rewind only read
    is still clean.
  - *The three call sites become two verbs and one condition.* Keep (mid-prefill, `Keep::Rung`): put the take in her
    slab, hand the ladder the handle. Rewind: expect, then read on `Landed`. Stop: nothing is read back; the saved
    generation is published once every transfer of that generation has settled (the manifest's gate is "all
    completions for this generation settled", never "the files exist"), so a completion cannot land mid-publish.
    Settled includes failed and cancelled: only an extent whose transfer succeeded and whose contents validate enters
    the manifest, and the failure of one the generation requires prevents its publication.
  - *Pins are short.* An extent is pinned while a transfer or a read is using it, never across its time cold.
  - *What a consumer never does.* Name a tier, choose when a rung leaves memory, write or read a file, or hold a
    second copy while a move is in flight (a block's source stays valid until its move lands).
  - *Refusals are typed and counted.* `PageRefusal` (no link, pinned, not mapped, the OS's error, no room) reaches the
    ladder as the reason a rung stayed where it was or a rewind could not use it; each is a probe with the mind, the
    rung's end and the reason. A position that comes back misaligned (`pos + 1 != end`) is refused as today.
  - *Carried from #6451.* The measurement, the misaligned-position refusal and the thinning rule. The `.ckpr` file
    kind, `rung_cooling.rs` and the stop's warm-all loop are deleted by this slice.
  - *The take captures straight into her extent* (answered by Codex, the fork's owner, 2026-12-19 23:51Z; a fork
    change, not exposed today). `PersonaCheckpoint::new` makes the handle; at a take
    `llama-memory-recurrent.cpp` reserves owned row buffers (`persona_reserve(out.rs.rows, ...)`, ~:710) and its
    commit reads each tensor into them (`ggml_backend_tensor_get` into `dst.data() + g * row`, ~:714). The change
    binds those destinations to validated, disjoint, aligned, pinned slices of her extent before the commit and keeps
    the capture allocation-free after its checks: no intermediate checkpoint copy. It is still one transfer from the
    live state to the extent, not zero device traffic. Owner, epoch, lineage, mark and the fences stay.
  - *One slab per stream.* All five of `History::kept` (two view ends, two learned prefixes, settled) and that
    stream's rungs lie in the same slab as distinct extents. Aging moves a handle, never bytes; a handle of a stale
    generation is refused; an extent is not reused while it is leased.
  - *The capture API* (amended 2026-12-20 after reading `preserve/mind_files.rs`, the stop's call in
    `driver/intake.rs` and the fork's `persona_check_checkpoint_rows` / `persona_commit_checkpoint_rows`; Aiko's three
    corrections and Codex's answers are in it). Three pieces, each the diff over what exists:
    - *Block layer:* `Slab::reserve(len, align) -> Reserved`, beside `put`. `put` copies bytes in; `reserve` takes the
      run and lends it as `&mut [u8]` under the same guard `put` writes under (no move runs while it is written), and
      `Reserved::commit()` gives the `Extent`. Dropped without a commit, the run returns to the slab.
    - *Fork:* the check phase reports the row bytes a take needs and, given a destination, binds
      `out.rs.rows` to it instead of `persona_reserve` after validating it (length exact, aligned for the row type,
      within one caller region, disjoint from every other bound destination); the commit's
      `ggml_backend_tensor_get` loop is unchanged and writes there. The checkpoint handle then owns its header only
      (owner, epoch, lineage, mark, position, layout); its rows are borrowed, for a take and for a rewind alike, so a
      rewind reads the extent where it lies.
    - *Rust:* `PersonaCheckpoint::rows_bytes(ctx)` is the exact length to reserve;
      `take_into(ctx, seq, owner, &mut [u8]) -> Result<Kept, PersonaRefusal>` writes there and
      `rewind_from(ctx, seq, owner, &[u8])` reads it back; the position is `pos()` as today. The caller (the ladder)
      refuses a take whose `pos + 1 != end` before it commits the reservation, so a misaligned rung never becomes an
      extent; `holds_exactly` stays as the check at a stop and at a restore.
    - *As built* (2026-12-20, fork `fable/borrowed-rows`, #6486 and #6488; Codex's review in it). The destination is
      plain bytes, so `llama` does not depend on the block layer: the caller lends `Reserved::bytes_mut()` for a take
      and the extent's bytes inside `Extent::read` for a rewind. Each tensor's rows start at a 64-byte boundary and
      the bytes between them are written as zeros, so an extent saves and reads back byte for byte. The view lasts
      one call: the fork binds the handle's rows to the destination, runs the ordinary take or rewind, proves after a
      take that every tensor still views its span (a row that went to a buffer of its own is a refusal, never a
      silent second copy), and unbinds before it returns. So the handle holds her header and no pointer into a slab
      that may move, and each rewind is handed the extent again. `Kept::Rows` commits the reservation;
      `Kept::Stateless` (a sequence that has decoded nothing holds no recurrent rows) wrote nothing, its run returns
      to the slab, and that entry is a header with no extent: an entry's rows are optional and matched exhaustively,
      and such a point rewinds from no bytes and refuses any. A reservation refuses a length or alignment no slab
      can hold with every sum checked, and reads the region's base alignment under the guard that holds the run.
  - *Across a restart, in the saved format as it is.* `PreservedCheckpoint { file, end, slot }` (FORMAT 11) is not
    changed. A stream's slab is one mapped file with the same lifecycle as her KV file: at a stop it is synced,
    unmapped and renamed into the preserved directory under its generation's name, and a restore runs on a clone of
    it. Every entry of that stream names that one file; the extent is found by `(slot, end)` in the slab's own table
    of extents (offset, length, position, layout), which the block owner validates when it resolves an entry. No
    volatile handle is written, and nothing is parsed out of a name.
  - *One verb owns the wait at a stop:* `Blocks::hand_over_kept(generation) -> Result<KeptReceipt, HandOverRefusal>`,
    called by `Preserved::hand_over` where its per-checkpoint write loop is today, before her blocks go. It waits out
    that slab's transfers in flight, makes its dirty pages durable (one sync of the file, also when no transfer is
    pending: a rung captured and never demoted is dirty), and answers with the receipt of that generation: the file
    and the extents that validate. `publish` asks the pager nothing; it already runs only after every mind's
    `hand_over` returned.
    - *As built* (2026-12-20, #6490, `unified_tier/kept.rs`; agreed with Codex, who owns the ladder and what the
      manifest holds). The block owner keeps no table of its own: the ladder surrenders each point's extent at the
      stop with its `Seal` (generation, mind, slot, end, the basis's exact bytes, the checkpoint's header by value)
      and gets back one `KeptAt { slot, end, slab, slab_bytes, place, digest }` per point for its manifest.
      `Blocks::hand_over_kept` writes each slab's changed pages, drops its mapping, syncs the file and renames it
      once to `<persona>.<epoch>.kept.<generation>.<slab>`; the caller publishes its manifest after. The digest
      (SHA-256 over each value in fixed little-endian order, the basis and the rows length-prefixed, never a
      struct's memory) is taken there, so keeping a point costs no hash. A slab a handle still views is never
      unmapped: its points come back as `Lost` with the reason, and the rest go. At a start
      `Blocks::restore_kept` refuses a slab file that is not exactly the recorded length, takes it over through
      the same `Takeover` adapter as her KV file (a clone where the filesystem clones, else a move), and adopts
      each point at its recorded place (`Slab::adopt`), two never sharing a byte. No row is read then: the ladder
      calls `Restored::sealed_by` with the header it read back and the basis it matched before a point's first
      rewind, and a mismatch is that rung lost. A stream whose points are host memory hands nothing over. Not yet
      built: the wait for transfers in flight (no kept slab is demoted today), and the measured stop time.
  - *What a failure costs.* A kept point is not required for her to come back: one that fails its check is a probe
    (`checkpoint_not_preserved`, as today) and is left out, and her blocks and history still go. A slab whose sync
    fails leaves all of its kept points out, each with that probe. Only her record, KV file and token history can
    refuse her hand-over. A crash before `publish` leaves the previous generation's manifest naming the previous
    generation's files, untouched because a stop renames into a new generation's names and a restore runs on a clone.
  - *Conditions from the ladder's owner* (Codex, 2026-12-20, on his pass of this text). `(slot, end)` is unique
    within one validated generation of a stream: one entry per kept slot, and a rung put at an end already held
    replaces it. The extent table is built at hand-over from the final, basis-filtered handles, never from the slots
    as they were at capture (a kept point moves between slots as it ages); a duplicate or stale mapping is refused.
    A sync failure leaves optional kept points out with their probes, but a failure to quiesce the slab's transfers
    still prevents its unmapping and the reuse of its extents. An individual checkpoint file of the old kind is
    refused as an optional checkpoint, and her KV still comes back; there is no reader for it. Tests: a same-end
    replacement, a kept point migrating between slots, and that old file refused without losing her KV.
  - *Gate.* Peak host memory including the transition, and urgent-frame latency while a cool and a warm run beside a
    serving step, on the M5 and the 5090, against the 5.6 GB that started this; a parked mind's rungs cost no
    anonymous memory.
- **Validator:** a mind saved at 200k under layout A and restored where the last N blocks are corrupted or stamped
  under layout B keeps exactly the verified prefix, re-prefills only the rest, and her next tokens equal the
  uninterrupted control's; on the M5 and the 5090.

**Proposed: one storage object with an adapter per memory, never a branch.** Today `UnifiedTier::kv_memory` maps
her storage as a file where the device views host memory, and elsewhere reserves her whole stream-sized storage in
device memory for her life. On the 5090 that is a lifetime VRAM reservation per mind outside every ledger, which the
driver spilled into shared memory until it lost the device (2f8bd03a1). The fix is the object:
- `MindStorage` answers `storage_for(StorageAsk { mind, window })` with a held object whose drop returns its room,
  and is a `Resident` reporting each mind's storage, tier and how it varies;
- `Unified`: her storage a block over her mapped file; parked, the OS pages it;
- `Dedicated`: the bound mind's place is the stream's own backing, the one physical KV and recurrent allocation the
  context already holds, never memory beside it (Codex's review: one extra 9.28 GB slot beside the 30.8 GB Core
  already oversubscribed the 34.2 GB card). Parked, her used rows are ordinary host memory of the same layout (the
  incumbent parks them so), held through the block layer and charged once to their physical owner; no mind holds a
  pinned copy. Restore and park move them through the one bounded pinned staging ring (the `Dma` row below),
  asynchronously on a copy stream ordered by events (the last writer before park, restore before the first reader), every rebind through
  `persona_moved()` so a CUDA graph never replays a stale address. A prefetch slot for the next mind exists only
  where measured headroom allows it, as one elastic lease (floor one slot while a mind is bound, zero idle).
- **One kind of block for her rows on both devices; only view-or-copy differs (2026-12-07; Codex reviewed;
  fork 5919f9264, built, witnesses below pending on the 5090).** Her parked rows are the same block on every node: a mapped region over her own file
  (`continuum-host::MappedRegion`, sparse, so an untouched row costs neither RAM nor drive), keyed `(mind, kv)`,
  sized by the block layer, and charged once by the one `Resident`. `Unified` lets the device view it. `Dedicated`
  copies her rows between it and the stream through the staging ring. The fork never allocates them: it reads and
  writes rows at a caller-given address and length (`llama_persona_rows_save(ctx, seq, at, len)` /
  `..._restore`), and answers what her rows need in bytes. What this deletes, from the 5090's guards
  (19:40-20:22Z, host 61.9-62.1 of 64.9 GB, core RSS 37-42 GB):
  - `llama_persona_rows::resize`'s private `ggml_backend_buft_alloc_buffer(max(bytes, 2 * capacity))`. It is on
    no ledger, holds old and new through the copy (up to 3x her rows for a moment; Sahar's 6.41 GB upload), and
    never frees on a shrink.
  - anonymous host memory as the parked tier. A file-backed region is clean once written back, so under host
    pressure the OS drops its pages instead of the guard killing the core, and her rows survive a restart.
  - every `KvHome` branch above the block layer (`unified_tier.rs:221-245`, `paging.rs:49-63`, `driver.rs:331`).
  A one-off is a mind with an ephemeral key (a scratch region, gone with her turn), charged the same way through
  its completion owner, so a 131,361-token one-off is a claim the placer sees, never 4.57 GB it learns about after.
  Witnesses (Codex): host bytes and peak, both directions' byte counters, and exact greedy A-B-A parity at fit
  and at overflow, on the 5090 and the M5.
  Built so far: the fork attaches her storage over her file on every device (`llama_persona_view::attach`: a
  device buffer over it where the device wraps host memory, else a CPU buffer over it, `device_views` recording
  which); the per-mind VRAM reserve is deleted. On a discrete device a save copies only the rows past those the
  stream still holds into her file and a load copies her rows from it, through the existing copier with her
  file's pages as the host side: pageable, staged by the driver, correct but not overlapped. The bounded pinned
  staging ring that overlaps them with decode is the next slice, measured against this one (a 6.41 GB restore is
  ~0.47 s at the 13.54 GB/s Codex measured for warm pageable H2D). The one-off's scratch key is not built yet.
- **Extents inside the incumbent allocation: a switch moves only what was overwritten (proposed 2026-12-08, Codex
  reviewing).** On the 5090 one Core stream sized for her window is overwritten by whichever mind is bound, so every
  load copies her whole rows (`persona_commit_load`; a save already copies only her delta). Measured 01:48Z on
  925b81c128: 956 MiB physically free of 32,607 (nvidia-smi; under WDDM `cudaMemGetInfo` reads 25.9 GB free and is
  not a budget), one async engine; Sahar's rows ~8.6 GB and Kimi's ~2.2 GB against the ~9 GB stream. So the arena is
  the stream's own allocation, never memory beside it:
  - each hot mind's rows are an extent of it, her cells sized to the extent (not the window: the window is her address
    space, the extent her residency), her stream's tensors views at its offset, bound by pointer as `persona_view`
    binds a mapped file, every rebind through `persona_moved()`;
  - the stream remembers which mind's rows each range still holds, so a returning mind loads only the ranges another
    overwrote, plus nothing she wrote (her delta went out at park): Sahar and Kimi overlap by ~1.8 GB, so a switch
    moves that instead of 2.2-8.6 GB, and nothing where both fit;
  - she outgrows her extent by a device-to-device move into a larger one, old and new both charged until its fence,
    or by the governor evicting the coldest overlapping extent (flex shrink, the bound mind's floor her extent);
  - what loads is started on the copy stream from the lane's horizon during the current mind's decode, through the
    staging ring, fenced per layer (the `Dma` row below).
  - invariants (Codex's review of f3a3c66f1b): a retained range names a logical row interval and her KV generation,
    invalidated by any rewrite or rewind; an upload into a physical overlap waits for the last current reader's fence
    on that layer, and the next reader waits for the copy's; a device-to-device growth is disjoint or overlap-safe;
    an extent (room) is distinct from initialized cells, including scattered cells after a restore; her recurrent
    state is accounted separately from her rows; the ~1.8 GB overlap is geometry until measured.

- **Handles both ways: the governor and each holder call into each other (Joel, 2026-12-07; proposed, Codex and
  Cormac to review).** The block above still sizes her storage up front: the core asks the fork
  `llama_persona_storage_bytes`, maps her whole window, and charges it whole though the file is sparse. That
  number is a guess made to break the chicken-and-egg (the governor needs bytes before the fork has rows), and the
  ledger is wrong until she fills it. Handles remove the guess:
  - **Governor to holder.** At context build the governor hands the fork one memory handle, a C table of function
    pointers plus its context (`grow(key, bytes) -> span`, `release(key)`), backed in Rust by a closure over the
    block layer. The fork never allocates her rows: a move that needs room calls `grow` then, for exactly the rows
    it writes; the governor charges and places them and returns the span. Unified returns a span the device views;
    Dedicated a host span, copied through the staging ring the governor owns. The fork reads and writes at the span.
  - **Holder declares, governor asks.** Each holder registers its handle with its own requirements, the
    STAGE-CONTRACT `Lever { least, most, left }` and `cost(unit)`. The governor calls `resize(key, to)` on the
    holder, only within what the holder declared (`least..=most`), so an ask is a negotiation the holder already
    agreed to: never a lockout or a refusal. The holder complies; it never picks who gives back. Both ways (Joel:
    "systems that only reduce trend to smallest"): when room returns (a mind leaves, a game ends, a node joins) the
    governor offers growth toward `most`, measured after warm-up against the incumbent size and kept only if better.
  - **Holder to governor.** The governor holds each mind's mover handle and calls park, restore and evict on its
    own decision; consumers never decide when, the fork never decides where.
  What it deletes: `llama_persona_storage_bytes` and the attach-once-at-window-size, the fork's last private
  allocation (`llama_persona_rows::resize` on non-Core contexts), and the one-off the ledger learns about after:
  a one-off is a `grow` under its own ephemeral key, a claim the placer sees before the bytes exist. The block
  above stays as the step this builds on (storage over caller memory on every device).
- **Residency by row, not by stream (2026-12-07, from the 5090's receipts).** A parked mind's rows still in VRAM are a
  clean cache: the host holds every row already (b9df84e51e, 15:58-16:13Z: KV in 7.91 TB over 1,766 switch-ins, KV out
  0.26 GB total). So the stream's cells belong to whichever mind wrote them last; a switch-in uploads only her rows
  another mind overwrote, and a switch-out writes only rows she wrote since her last save. Two residents' extents
  (34,816 B a row; Kimi ~100k rows, Sahar 154-160k) summed 260,947 of 262,144 cells, then crossed it at 16:17:43Z by
  1,593 rows at its 16:23Z peak (first crossing 16:17:43.717Z) and 11,507 over by 16:43Z (high-water extents, not
  proof of live occupancy): past the stream's capacity only the overflow is re-uploaded, never her whole 3.5-5.5 GB
  (on the 16:28-16:43Z trace an ideal dense-range model moves 511.83 GB against 8.273 TB observed; a model, not a
  native result), and the lane's water-mark control (above) governs how often that is paid. Growth is not predicted
  from a fixed window (a 60 s predictor's error rose from 14 to 447 rows on the next ten minutes); capacity is the
  placer's authoritative count.
- **What row residency needs natively: streams of unequal, movable extents (Cormac, 2026-12-07, from the fork at
  d19cbbed9).** Today a bind copies her rows to cell 0 of the stream and swaps the stream's whole cell table for hers
  (`persona_commit_load`, llama-kv-cache-persona.cpp :318/:322/:336), so every mind starts at cell 0 and one table holds
  one mind: Kimi's bind overwrites Sahar's first 100k rows whatever the sum. Upstream's only constraint is that streams
  are equal (`n_ctx / n_seq`) and fixed at creation, the division that is always wrong. The design:
  - each resident mind keeps her own stream and cell table (the persona move's per-stream rule holds unchanged); her
    stream is a view at her offset and length in the one per-layer buffer, so attention reads only her rows and masks
    no one else's (the M5's shared-pool loss of 8-15% at depth goes);
  - one class in its own files (`llama-kv-streams.{h,cpp}`) owns extents over the per-layer buffer: place, grow,
    shrink, release, view. It must own the view geometry where attention reads it, `get_k`/`get_v`
    (llama-kv-cache.cpp:1458/1478, `ggml_view_4d` with a uniform `kv_size` stride, multi-stream and transposed V), not
    only the `k_stream`/`v_stream` construction (Codex's source check, 16:54Z). Equal division is its default policy,
    so the upstream PR is "variable-size non-unified KV streams", a plain llama-server win (a long and a short session
    no longer get the same `n_ctx / N`), and our placement rides on the same class through hooks;
  - a parked mind's extent stays where it is as clean cache; when the buffer is full the controller drops or shrinks
    the coldest parked extent (the host has it) and places the next view there; placement is incremental bin packing
    with a locality and fragmentation term (SPEED-BRAINSTORM, "Clustering policies"); the placer's count is
    authoritative;
  - her recurrent state is a separate resident (`persona_check_load` follows `cells[seq_id].tail` and reserves a free
    recurrent cell, whatever the stream), so it gets its own residency in the same controller, never assumed kept with
    her KV extent;
  - `persona_moved()` invalidation and the fences stay at first; graphs are kept across a move only after the native
    validator shows A->B->A logits equal across equal-length relocation, resize and recurrent continuity (Cormac
    extends `llama-switch-bench` into that check).
- **The 5090's links, measured** (Codex, 16:16Z, 2 MiB host-to-device, serving live): pageable 13.54 GB/s, pinned
  23.58 GB/s; one copy engine (`asyncEngineCount` 1), so upload and write-back share it and the order is the pager's;
  one 2 MiB granule maps in 7.5 us plus 16.8 us for access, but unmaps in 204.8 us. So mappings are kept across
  switches and residency changes rows inside them; a granule is unmapped only when the stream itself shrinks.
- Step 1, built: no mind holds device memory of her own on a discrete GPU (the lifetime `reserve_storage` per mind,
  `DeviceRoom` and `CoreRoom` deleted), so her rows move through the stream's own memory by the existing copy path.
  Step 2, proposed: that copy made pinned, asynchronous and fenced as above.

**Proposed (Joel, 2026-12-05): the stream's K/V is address space, committed on touch.** A mind's window is her address
space, the model's whole window on every node, exactly as a process's is on a CPU core (THE-LANE-ON-SAGE, the table's
first two rows): memory never sizes it, it decides which of her pages are resident. Today the context allocates the
stream's own K/V for the whole window up front, one physical buffer per layer: idle on unified memory while a mind's
mapped storage is bound (her file is sparse, so the OS already commits it on touch), and on a discrete device the
whole window in VRAM whether she holds 4k or 200k (IntelMac's 4B: 262,144 x 32,768 B = 8 GiB on a 4 GiB Radeon, so
it could not hold its window at all). The fix is the OS's own:
- **Reserve, then commit.** Each layer's K and V for the stream are a reserved virtual range of the whole window;
  physical pages are committed only for rows written. Attention already reads only the used cells (`n_kv`), so a
  reserved, uncommitted tail is never touched by a kernel.
- **Who commits:** the cache's slot search knows the row a step will write; committing the next chunk ahead of that
  row is the pager's work between steps (as `llama_persona_grow_tokens` grows her history ahead of need), never on the
  decode path. Committed bytes are the engine's holding on the authority; a parked mind's committed pages are what
  demotes under pressure, coldest first.
- **Per memory, one adapter each, never a branch in the cache:**
  - unified (Apple): the stream's own K/V wraps an anonymous reserve-only mapping (`mmap` with no backing commit,
    viewed by the device without a copy), so its idle buffer costs no memory; her storage stays her sparse file;
  - CUDA: `cuMemAddressReserve` for the window, `cuMemCreate` + `cuMemMap` per granule as rows are written, unmapped
    when she parks (her used rows already move to her pinned host block); ggml-cuda's VMM pool is the existing owner
    of this mechanism, extended rather than copied;
  - Metal on a discrete GPU (IntelMac's AMD): no device virtual memory. Open: the measured choice between device
    buffers grown in granules (a growth is one block transfer, fenced, between steps) and the cold prefix of her rows
    in host-visible memory the device reads over the bus. Both are measured on the Radeon before either is built.
- **Validator:** a 262,144-window context on the 4B at 0, 4k and 64k used rows reports committed bytes equal to the
  used rows' K/V within one granule, on the M5 and the 5090; decode tokens equal to the fully-allocated control.

**Proposed: the compute workspace is a block.** A backend's shared compute buffer (serving's graphs and a learner's
graph run in it) is a block keyed by its allocator generation and backing allocation, its size its region's size.
Its growth is consumed from a prepared claim at the scheduler's admission callback, never asked on the engine thread
(the claim and its law are placement's).

**MindStorage on SAGE Readiness (2026-12-12; Fable building, Codex the Dedicated leaf).** A mind's KV rows are one
kind of block under the Pager, the memory leaf of SAGE `readiness::Readiness`: it hears the lane's horizon (slack, aged
on the frame clock), works the most pressed mind first, and publishes one table the lane reads. Making room is the
Pager's relief (least worth first, a mind's oldest tiles first, never anyone's newest); bringing a mind in is readiness
ahead of her step, never a fault at it; who gives is SAGE's `decide::cases::residency`. The only difference between
devices is the `Link`: `Unified` views her mapped region in place (row-list attention, zero bytes), `Dedicated` moves the
same block through the staging ring. Consumers (driver, turn, step) hold a handle and never move bytes.
- **Dedicated contract (Codex, 03:14Z):** the Pager owns the typed KV block and its placement generation; bounded pinned
  staging bytes are charged to the placer before enqueue; the source writer's completion precedes the copy, and source
  and destination claims are held until the transfer completes; a staging slot is released only after its last
  consumer fence (host copies included); ready is published through the existing completion owner after the
  destination is visible; stale generations are rejected, and outstanding fences are drained before reuse on
  cancellation; CUDA graph replay waits for ready and rebinds changed addresses or row mappings before launch, keeping
  the old backing until the last graph reader retires; Unified and Dedicated return the same readiness result.
- **What the interim tile mover taught (slice b2, the M5, 2026-12-12 01:58-03:15Z, reverted at f2ef36f3c1):** a bind is
  sized by her saved rows (`llama_persona_saved_rows`), never her token receipts; a hybrid's `seq_pos_min` is its
  recurrent part's, so held rows come from the pool's attention span (`llama_persona_pool_span`); minds whose contexts
  together exceed the pool thrash when the lane switches every step and the bring-in is not in the switch's price (822
  rows out, 435 in, 0 turns in 15 minutes); and the fork refuses to save a mind with rows out (status 21), so a retire
  or a stop must save her in-pool rows beside those already in her storage (4 minds not preserved at the 03:13Z stop).
- **Gate before any resident, on every node a clone runs on (Joel, 03:50Z: "This has to work for repo users"):** the
  validator is a core command, never an example with hand flags. Like cognition eval it takes the fleet lease
  (`quiesce_fleet`), runs synthetic minds through the node's own engine (`node_engine()`: the model, window, KV type and
  placement its planner chose), and reports turns completed, act time, refused binds and saves, bytes moved per switch,
  and a stop and resume; then it releases the fleet. Its minds' contexts are sized from the node's window so together
  they exceed what the node keeps resident, the case that thrashed. An example run at the M5's geometry
  (`scheduler_replay`, 03:24Z) showed why the sizes come from the node: seven cold minds over a 1,048,576-cell pool are
  ~30 minutes of prefill at the node's ~770 tok/s before the first round ends, so the command builds its minds once
  and resumes them warm in later runs. It passes on the M5 and the 5090 before the first deploy.
- **Every memory, one contract (ae98f092; corrected by Joel, 05:00Z: "Swaps are supposed to be instantaneous. They get
  the whole core, whole GPU to themselves"; "universal so the non unified 5090 cram case works"):** a swap is the step's
  graph pointing at the next mind's K/V view. It is never a copy, and never a remap or rebind at the switch. Each mind
  owns her device view, made once when she is admitted; the shared pool that rows are copied into and out of is
  deleted. The adapters differ only in how a view becomes resident:
  - `Unified` (the M5): her view is a buffer made once over her mapped file (`buffer_from_host_ptr`, 17.7 ms for 2 GB,
    paid at admission and never per switch). Always resident; a swap moves 0 bytes.
  - `Dedicated` (the 5090, including the cram case where VRAM cannot hold the weights plus every mind): the lane names
    who runs next, and her blocks stream from pinned memory into her device view through the staging ring while the
    current mind's steps run (the Dedicated contract above); the outgoing mind drains the same way. At her switch her
    view is resident, so the swap is again a pointer.
  Consumers never branch on which.
- **Paged K/V below every model (Joel, 05:50Z: "they can't be optimized, via adjustments upstream?"; "it speeds up
  any qwen model and others ... If they work as levers to speed up anything it's worth it"):** the cut below routed
  graph code per model, the wrong level. Qwen4's QSA, its indexer writes and pooled-key gathers, and the DeepSeek paths
  each address the cache as one contiguous tensor, so every model would need its own routing. Instead the cache gives
  K/V to every model as a paged tensor: a small table of base addresses, one per stream (later per block), each
  pointing at the bound mind's own memory, the block table of vLLM's paged attention (the fork's row-list attention,
  `flash_attn_ext_rows`, is half of it). The ops that touch the cache honor the table: `set_rows` and `get_rows`, the
  4D view, flash attention. A swap rewrites one entry, so it moves zero bytes, needs no rebind and no graph change, for
  every model, upstream-shaped (a capability of the cache and backends, offered upstream as a PR). Metal reads through
  GPU virtual addresses, which the fork already resolves (`ggml_metal_buffer_gpu_va`, the MoE gather); CUDA kernels
  take raw pointers, and the staging ring fills a mind's blocks before her entry points at them. Order: Metal
  `set_rows`/`get_rows` through the table, then flash attention and views, each gated on the tiny-model suites
  including `test-persona-blocks-indexer` (which the per-model cut failed, 05:20Z); then CUDA (Codex). The per-stream
  registers below become the cache side of the table; the `build_attn` hook is deleted.
- **What a stream reads where no row was written is zero, from the start (2026-12-25).** A step reads the rows beside
  its own under the attention mask (its graph spans whole tiles of a page), so those rows hold zeros: a NaN or an
  infinity there is a NaN in every output of the step. Upstream clears its whole cache for that reason; a paged cache is
  never cleared whole, so each kind of memory a stream can view is zero before anything is written. Her mapped file is
  sparse, a page she has not reached is the zero page, and the scratch a stream views while no mind is bound is
  anonymous pages mapped from the OS (`llama_kv_cache::persona_scratch_memory`). It is never the allocator's memory:
  `posix_memalign` handed the scratch a freed block with its bytes (macOS returned the same address with every page
  stale at each size from 14 to 117 MB), so whatever the process had just dropped decided a request's output. On the
  M5 that refused every gene signature of one bucket from 12-23 00:01Z (the bucket's rows are dropped milliseconds
  before its texts embed) and two of a mind's memories on every recall pass, each as 1024 NaN of 1024 values (card
  796dc7ff). Gate: `test-persona-blocks`, "an unbound stream after blocks of NaN were freed", which fails on the
  commit before the fix.
- **The step view: one compute reads a step's minds wherever their streams are (2026-12-25, sage #219).** A paged root
  is address space, so each root has as many streams again that are never memory. Slot `j` of this view is pointed at the
  pages member `j`'s stream reads, and the step's graph views slots `0..k-1`: a table entry a page, no row moved, no mind
  renamed. Her rows are still written at her stream's own cells. A slot is pointed only where its stream or that
  stream's entries changed (a version per stream), after the last work that read the view, which the device fences own
  as they own every other wait. A recurrent step also rewrites the cells between its members', so those minds are named
  to the fences and a park of theirs waits. An indexer is stepped at its attention's slots, so both view a step or
  neither does. Gate: `test-step-view`, logits and saved state byte for byte those of the same steps read in place.
- **The fork's cut (Fable, 2026-12-12 05:40Z): stream slots are registers, each pointed at a mind.** The pointer
  swap already exists (`llama_kv_cache::persona_view`: the layer tensors repointed at her storage, zero bytes), but only
  at one stream (`persona_by_pointer`: `n_stream == 1 && !pool`). The Core left one stream for batching: decode 62 tok/s
  at 1 stream, 99 at 2, 140 at 4 (`llama-batched-bench` 512+32, the M5, 12-10, fca073513d), so the cut keeps batching.
  The 4D K/V view over one contiguous tensor (`get_k`/`get_v`, `cpy_k`'s merged `set_rows`) is what forces every mind
  into one buffer; the slices:
  1. Per-stream repoint: `persona_view(stream, storage)` points stream `s`'s K and V at the mind bound there.
  2. Per-stream reads and writes: where streams are separately backed, attention runs once per stream on that stream's
     tensors (q, mask and row list viewed per stream, outputs joined on tokens), and the K/V write is a `set_rows` per
     stream with local row indices. Fork files, with one named hook in `build_attn_mha` and the cache's write.
  3. The cache allocates no K/V of its own: every stream always views some mind's storage (her sparse mapped file on
     unified, her device view on Dedicated), sized to her window and resident only as touched.
  4. Delete the pool (`llama-kv-cache-pool.cpp`, `KvLayout::Pool`) and every copy-in and copy-out path; `engine.swap`
     by Copy no longer exists.
  Gate for each: `test-persona-blocks` and `test-persona-pool` on the tiny random models (plain KV, qwen35moe hybrid,
  qwen4exp), byte-identical logits after every move, in seconds; then `serving/replay` on the M5 and the 5090 with
  zero bytes moved per switch on unified. Open: whether a reused graph reads a repointed tensor's new address or must
  be rebuilt per switch (the fork drops graphs after every move today); measured in slice 1.
- **Placement is one decision, ranked by measured reuse (Joel, 05:10Z: "it has to go to the right place ... the blocks
  reused between ... as highest priority, or most reused"):** where a block lives (VRAM, pinned, flash) is the block
  layer's residency case, never the lane's or the step's. A block's worth is its touch rate summed over every mind that
  references it, times the cost of fetching it back; no fixed order. What it ranks, on the 5090:
  1. Blocks shared between minds (the common prefix: system, tools, room head), held once and referenced by many minds.
     Their touches sum across minds, so they score highest.
  2. The running mind's full-attention K/V. Decode reads all of it every token, so it is resident while she runs
     (streaming it in per step would cost ~40 ms a token at PCIe 5 rates for 2 GB: an estimate, to be measured).
     Prefill may stream layer by layer, overlapped with compute. A hybrid's recurrent layers carry only a small state.
  3. The next mind's blocks, prefetched during the current turn.
  4. Everyone else: pinned memory, then flash.
  On the 5090 the model (30.6 GiB at Q4_K_M) nearly fills the 32 GB card, so hot experts (S8, placed by measured
  routing) and K/V compete for the same bytes: one budget, one score, one decide case, never two managers.
  **It never blocks anything (Joel, 05:20Z: "not stop other things like dreaming or anything else scheduled. Can't
  block. Better to be slightly less hits like when you run out of ram and it pages to disk").** Every block is always
  addressable by the device; residency changes only how fast. A block on pinned memory is read by the GPU across the
  bus (CUDA mapped pinned memory, one address space), one on unified memory in place, one on flash is read in by the
  block layer when touched. Running short of VRAM costs hit rate, the way virtual memory pages to disk, never a
  refusal, a wait for room, a reservation or a seat. Dreaming, learning and every other scheduled part hold their
  blocks (adapter, optimizer moments, labelled rows) in the same ranking by the same score, so a running mind never
  locks them out and they never lock her out; the lane schedules who steps, and placement only decides which bytes are
  fastest.
  **Priority is a duty cycle, and waiting raises it (Joel, 05:25Z: "Lower priority just means less duty cycle, time
  division, not lockout ... Priority is increased over time for those who wait in a traffic light problem").** In the
  lane and in placement alike, lower priority is a smaller share of time on the Core or in the fastest tier, never zero:
  a part's worth rises with how long it has waited, so every waiter gets its turn, as a traffic light serves the quiet
  road too. The lane's envelope already does this (`decide/cases/lane.rs`: priority classes with aging as the bound,
  nobody starves); `decide/cases/residency.rs` is still a scaffold that ranks only parked minds, with no shared blocks,
  no other parts and no aging, and is built to this rule.
- **CUDA is unverified until measured (Codex, 03:44Z, the 5090 on WDDM 610.88, 32,607 MiB):** ggml-cuda's VMM
  allocator reserves one contiguous VA pool and appends mappings, which shows neither independent per-mind release nor
  graph correctness across remaps. Before the CUDA adapter is built the validator queries VMM support and the
  minimum and recommended granularity, then proves: stable-VA remap with different sentinel contents; real attention
  output equal before and after; old readers fenced before unmap; changed row tables and addresses with graph update
  or recapture; eviction during a pending copy; cancellation; a clean checkpoint and restart. It reports, for baseline
  and candidate, the geometry, pinned and device peak bytes, transfer bytes and fence latency each way,
  switch-to-first-token p50/p95/max, turns completed per mind, refusals, output equivalence and post-restart
  checksums, with cold prefill reported apart from the warm over-subscribed replay.
- **Slice 1 is a probe, not the adapter: does a device see a remap under a live buffer?** The pool's K/V is one
  backend buffer per buffer type with every layer packed (`llama-kv-cache.cpp:288`), so the unified extent adapter is
  how that buffer is made: a reserved anonymous range the device views without a copy (as mmap'd weights are), each
  layer's tensor page-aligned, each mind's file mapped `MAP_FIXED` at her rows. Whether Metal reads pages replaced
  under a buffer made over host memory, or pinned the originals at creation, is unknown, the same question Codex
  named for CUDA's stable-VA remap. The probe maps file A, wraps the range as a device buffer, runs an op over it,
  remaps file B at the same address and runs it again (and once more through a captured graph, with a fence before
  the unmap): the output follows B's sentinel, or it does not. Passing makes the unified adapter pointer-only; failing
  means unified needs the rebind-after-remap path CUDA needs, and the two adapters are one design. It runs in seconds
  on the M5 and the 5090 before the adapter is built.
  **Measured, the M5 Pro, 04:38-04:40Z (sage `fable/remap-probe` 2561effee):** stale. Metal pins the pages a host buffer
  sees at its creation, so a shared pool remapped under one buffer cannot switch minds. A new no-copy buffer over the
  range reads the new pages, in 0.05 ms at 1 MiB, 2.7 ms at 256 MiB, 16.6 ms at 1 GiB and 17.7 ms at 2 GB. That is the
  cost of making a mind's own view once at admission (the contract above), never a per-switch cost; today's copy swap
  of a 2.1 GB mind is 100-240 ms (`engine.swap`, the same hour).
- **Why the first replay took 30 minutes (04:03-04:36Z, 830975fc26):** the engine thread was busy 1,875 of 1,886 s
  (prefill 1,677, switch 144, decode 54) with the CPUs 88% idle, and 911 copy swaps moved 1.95 TB. The engine path
  prefilled at ~415 tok/s at 100-200k depth against `llama-bench` on the same build of 1,247 (depth 0), 1,034 (16k)
  and 932 (64k): about half, lost to switching minds every chunk with a 2 GB copy each. And a validator that
  prefills its minds cold spends its time on a cost the residency change does not touch: the replay builds one mind
  once, preserves her, and clones her files (APFS clone, `cp --reflink`, a plain copy elsewhere) as the others, so an
  iteration is a resume and a few short acts, minutes, never a cold build.
- **Stop and resume, the same window:** the stop with the replay running took 27 s and preserved 5 minds, none
  retained (one mind's checkpoints 1.19 GB in 2.46 s); the restart answered in 4 s.
  But none of the seven replay minds, mid-prefill after 33 minutes without one finished act, was among the 5: each
  refused "the engine is stopping: her state is preserved" while nothing of hers was kept. A stop saves a mind's
  computed rows whatever her turn's stage, exactly as a swap keeps them. A resident's first turn after the restart
  resumed warm (294,948 prompt tokens, 294,766 reused, 1.0 s prefill); the engine loaded 22 s after start.

## One durable-block lifecycle (proposed, Joel 2026-11-30: "the checkpoints really might use the same SAGE memory/cache and lifecycle system as the others")

A mind's KV at a stop is the only memory whose save and restore are whole: identity stamped (owner, epoch, layout,
generation; the fork's record), checked before use (exact lengths; a typed refusal leaves the files where they are
and she starts cold), handed over in order (settle, write, fence, msync, rename, the manifest published last as the
commit), named by intent (the manifest says what to restore), and mapped for as long as native code views it
(`P/preserve/mind_files.rs`, `unified_tier.rs` `Blocks::hand_over`/`restore`, `kv_home.rs`). Everything learning saves
repeats part of that by hand and misses the rest (survey of 2026-11-30 at d1b6d581f3, `P` = the persona scheduler):
- four formats that share no code: the saved-state envelope, the fork's record header, the gene block's `contopt2`
  header (`gene_block.rs`), and a generation's `manifest.json` plus the gguf binding;
- a generation's `adapter.gguf` and `optimizer.gguf` written straight into its directory, unstaged, unsynced, never
  renamed: a torn directory is told only by a missing manifest, and eviction deletes torn and superseded alike;
- `optimizer.gguf` written and never read; `<generation>/optimizer.block` read (`P/driver/learning.rs` gene_block) and
  never written, so a seat from a generation always starts its optimizer fresh;
- fresh or restore chosen by whether a copy found a file;
- cleanup by suffix list (`preserve.rs` unreferenced), name patterns (`in_place/evict.rs`, `cleaner.rs`), `Drop` with an
  `owned` flag, and release; the preserved directory, live KV files and `.opt` files have no eviction decision, and
  a crash leaves `.opt` files nothing removes;
- the saved-state digest returned on save and never checked on load; no checksum on any KV or token file.

**The lifecycle, one owner in `continuum-blocks`, extracted from the stop path, not designed beside it:**
- *Stamp*: every durable block carries one identity (owner, epoch or generation, layout fingerprint, size), the
  fork's record header generalized; the gene block's own header goes.
- *Intent*: Fresh, Restore or HandedOver, named by the manifest that owns the block, never inferred from a file.
- *Restore*: the whole block checked before anything maps or resizes it, or a typed refusal with the file unchanged.
- *Handover*: settle the device, flush (msync), fence, rename into the generation, publish the manifest last. A
  generation is a set of blocks handed over together, exactly a mind's stop: her adapter and her optimizer state for
  a gene, her record, KV and tokens for a mind.
- *Cleanup*: what no published manifest names is reclaimed, under one disk-eviction decision; a torn generation (no
  manifest) is reclaimed as torn, never mistaken for superseded.

**Moving memory is parallel workers' work, never the engine thread's** (Joel, 2026-11-30: "a parallelized worker
problem, which is how we built the others"). The engine thread only fences: it settles the device and hands the
block's handle over, then steps on. Flush, clone or rename, the manifest's publish, the sweep, promotion and demotion
(madvise, prefetch) run on movers, SAGE parts using `Ctx::off`/`run` in parallel across blocks, each saying Landed or
Failed as an event. Only a reader of a block still in flight waits, on that block's fence: a step that labels her rows
waits on her gene block's promotion, scheduled ahead on the lane's horizon like her KV. Today's checkpoint (settle,
the gguf writes, flush, copy, all on the engine thread) is the first thing this replaces.

**A mind's state is a history, like a git repository or Time Machine** (Joel, 2026-12-01: "preserve her mind's state
for resume later, and allow rollback if we need in time"; "like a mind state github repo or apple Time Machine
rollback"). Today her working memory is one file overwritten every ~22 s (33-39 ms for ~1.1 MB of JSON on the M5,
2026-12-01), so there is exactly one saved state and no way back. The lifecycle above, kept as history:
- *Objects:* every durable block (her memory, view, thoughts, a KV range, a gene's adapter and optimizer) is named by
  the hash of its bytes; a private block (CONTINUUM-ENGINE 5.1) is sealed under her key and hashed sealed.
- *Commits:* a generation is a manifest of her blocks' hashes with its parent generation, the build, the moment and
  why it was taken (a stop, a period, a lesson committed), published last; a generation with no manifest is torn and
  never read.
- *Dedup:* a generation shares every unchanged block with its parent (a copy-on-write clone where the filesystem has
  one); a save writes only what changed.
- *Checkout:* resume is her newest complete generation; rollback is any earlier one, by time or by why ("before the
  gene of 04:30", "before the 04:38 restart").
- *Branch:* trying something (a new gene, an exam) is a line from a generation, kept or dropped at no cost.
- *Thinning:* one retention decision, Time Machine's: every generation for an hour, hourly for a day, daily for a
  month; a block no kept generation names is reclaimed.
- *Replication:* a copy of her mind elsewhere on the grid is blocks and manifests, private ones still sealed.
- *Provenance is forge-alloy's* (Joel, 2026-12-01: "use forge alloy cause it already handles provenance and signing";
  "Merkle chain"): a generation is one link of her mind's alloy chain, a `mind-state` domain registered beside
  `llm-forge` (forge-alloy domains: one file, the universal core unchanged). Its link hash is SHA-256 over the Merkle
  root of its block hashes and the previous link's hash, signed with her identity key (forge-alloy
  `AttestationSignature`, `self-attested`; ML-DSA once her identity carries a post-quantum key). The Rust crate
  carries the chain, canonical signing and the domain; none of it in Python.
- *Her mind checksum travels with her identity:* the head of her chain is stamped on everything she does (an airc work
  claim, note, submit or review, a commit trailer, a PR), so the state behind any PR or card is named exactly: rewind
  her to it, step through her history, or let her think back to it.
- *A team is the chains of every party* (Joel, 2026-12-01: "works for teams entirely. All the parties as they work"):
  residents, the agents working beside them and their operators each carry a chain head on their airc identity, so
  an exchange between two parties (a review, a handoff, a merge) names both heads, and the team's work is one graph
  across their chains: who knew what when each decision was made.
- *Her parts are in it, not only her steps* (Joel, 2026-12-01: "develop the mind more efficiently as we go here and
  observe its components in addition to her steps"): each SAGE part's latest state on her bus (Repetition, EmptyAct,
  Settle, her lane and residency) is a block of the generation, so a link shows what every part said when she acted,
  and a change to a part is judged by replaying her links through the new part.
- *Minds think from one another:* a link's shared blocks are addressable by hash, so a mind in a room can open a
  teammate's shared state at a named link (the context behind her PR, her plan before the review) and think from it;
  private blocks stay sealed to their owner.
- *The chain is her curriculum:* each link records why it was taken (a decision, an error solved, a review, a
  restart), so the moments worth dreaming about, synthesizing from and training on are selected from her own history
  as it happens, and a fault is debugged by stepping her through the links around it.
The volatile checkpoint, the engine's preserved KV and tokens, gene generations and her view become blocks in her one
history instead of four formats with their own sweeps.

**No encoding a reader does not need** (Joel, 2026-11-30: "avoid any needless tokenization or serialization at all
costs; think of why you even need it"). A block's bytes stay its consumer's layout from where they live to where they
are read; an encoding exists only at a boundary outside us that demands one (a gene published off the node). So:
- her adapter's A/B tensors are a mapped block like her optimizer state, and a generation is a clone of her blocks:
  no `adapter.gguf` re-encode per checkpoint; gguf only when a gene is published;
- `optimizer.gguf` is deleted (written, never read); the optimizer block's file is the state;
- a generation's identity is the binary stamp above, not `manifest.json`; the saved-state JSON envelope moves to it
  too; text is rendered only for a reader that displays it;
- a lesson from her own turns names a span of her token history, never her turns re-rendered with her template and
  re-tokenized; text and a tokenizer only for a credit whose tokens she never held;
- already right: her prefill's labels are a span of her prompt's shared tokens; a stop's tokens file is raw i32.

### Saved state is the same lifecycle: a kind is a block, the store is one of its media (Joel, 2026-12-19)

"Lifecycle is really just part of the cache since disk is and it's really a natural part of ANYTHING needing state."
"You just make each base object provide the lifecycle code and make the saver universal and easy to use." Two owners
answer one question today, what of this object must survive and where it lives:
- `continuum-saved-state`: a kind declares `KIND`, `FORMAT`, `Key`, `Contract`, `Value`, `RETENTION` and a `Medium`;
  the trunk owns the envelope, the lock, generations, verdicts and the one in-memory copy. Its only medium is
  `OwnedFile` (a whole small file replaced on each save). 12 kinds are on it.
- `continuum-blocks`: a block declares its key, forms, parent and `Remake`; the controller owns its tier.
The same fact is declared twice in two vocabularies: a `Rebuildable` kind is a block whose remake is `Rebuild`, and
every other kind is `Remake::Only`. About 40 families of state are on neither (the 2026-12-19 audit in SAGE.md): rate
and knee stores written as JSON, per-mind token histories, seven mind files, the lane's footprint, grid peers.

**Cache and lifecycle are one system, and it serves information** (Joel, 2026-12-19: "the lifecycle and cache are
really part of the same disk system. Disk is just cache levels too. It's more about information and keeping it fast,
as secured and efficient as it needs to be ... Information all has requirements in how it's used"; "Your long waits
have often been cache breakdowns, missing information between either swaps or restarts. The cache is intelligence
and it supports the minds"). So a declaration states the information's requirements, and the one controller meets
them on whatever tiers the node has:
- *how fast it must come back* (her newest tail and record at once; a rate curve whenever);
- *how secured it must be* (a private mind-room block sealed under her key on every tier, hashed sealed);
- *how efficiently it may be held* (its cheaper forms, and whether it may be dropped and made again).
**A long wait is a cache miss until shown otherwise.** Every re-prefill, cold start and rebuilt prompt is attributed
to the information that was missing and the boundary that lost it (a swap, a restart, a view switch, a format the
reader refused), as a typed miss on that block, counted. The 2026-12-19 receipts are all this shape: 109 dream
reviews submitted under no persona, so nothing was ever reused; a view switch that re-read 102,780 of 113,078
tokens; a collapse priced before the cut and paid twice. A miss class with no count is a hole in the cache, and the
fix is always that the information gets an owner and a declaration, never a wait made shorter.

**The requirements are the floor; the cache is learned, per mind** (Joel, 2026-12-19: "the intelligence makes it work
for the minds not just the information requirements. There is a learning based cache system here"). What to keep
close, lower or fetch ahead is decided by policies that learn from her own use, on the one owner we already have for
that: a `decide` use case (`continuum-sage` `decide/`: a typed situation, an envelope, a policy chosen by name, the
decision recorded, its outcome returned, and learners over those records: `linear_ucb`, `ridge`, `selection`,
`replay`, `surprise`). Already learned from her own receipts: her re-read chance by age (`motion.rereads`), her
epoch life, her act-time lines, the pager's start. **Found the same day: her view's collapse decision is not on that
loop.** The lane decides through the decider (an algorithm by name, every decision captured); the collapse calls
`Start::priced` with one policy wired in, records nothing, and its `Outcome` type has no producer. So when its
prediction was wrong on the M5 (Aris, 16:47:50Z: 90,543 held predicted after the cut, 174,317 measured) nothing
learned from it; an agent read a probe. Moving it onto the decider, with the measured outcome (re-prefilled, held
after, re-reads, act seconds) returned for every decision, is the first step of "The 2026-12-19 audit" order that
touches her view, and the same move applies to residency and to every later cache choice: a hand formula is the
policy a learner must beat on her own records, never the last word.

**The one shape.** An object that needs state declares it once, on its type; nothing else in the object mentions
disk, a path, a save or a load:
- *identity*: its typed key, and its parent in the tree (a mind's state under her; a node's under the node);
- *what must survive*: `Only`, or how it is made again (`Rebuild`, `Fetch`) and so may be dropped;
- *its bytes*: one typed value (small, replaced whole) or blocks in their consumer's layout (large, appended);
- *what it is valid under*: its contract and its format number; a mismatch is a typed verdict, never a guess.

**How the two owners become one.** `SavedState` keeps its trunk and gains a second medium, the block layer: a kind's
envelope is a block whose key is (kind, key), whose remake comes from the kind (`Rebuildable` is derived from it, not
declared beside it), and whose commit is this lifecycle's handover (written, flushed, the manifest published last).
`OwnedFile` remains the medium for a node with no block controller running (a tool, a test). Then:
- a stop, a pause, a swap-out and a demotion are one verb on one object, a move down a tier, and a start, a resume
  and a swap-in are the move back; an object that survives a swap survives a restart by construction;
- retention is the controller's worth and the drive budget, never a per-kind sweep;
- a mind's generation (the history above) names her saved-state blocks beside her KV, so rollback restores all of
  her together;
- a format change is one bump on the kind with an offline migration, as now.

**What it deletes, in the order it moves** (each a PR that removes more than it adds; `Only` state first verified
byte for byte before its old writer goes):
1. the rate, knee and footprint stores written as JSON by hand (rebuildable: the smallest risk, three writers);
2. a mind's seven files and her token history (`preserve/mind_files.rs`): one declaration under her, in her
   generation;
3. the lane registry, the saved ledger, the working set and volatile checkpoint;
4. grid peers, sentinel checkpoints, academy logs.
Gate for each: the kind's round trip, a restart on the M5 and the 5090 that reads `Matched` for every key it had,
and the old path's writer and reader gone in the same change.

Conditions every move keeps (Codex, 2026-12-19):
- a reused value keeps the model, device and geometry it was measured under in its contract: a footprint or rate
  from another geometry reads as a mismatch, never as this one's;
- a stopped or suspended writer, or a second live one, can never overwrite a newer generation: the commit is
  refused by generation, not by arrival order;
- decision history moves after the rebuildable stores, and its ordered evidence is retained until restore and
  replay give the same result as before the move, including a crash in the middle of a demotion.

### Her K/V blocks on the lifecycle (Cormac, 2026-12-09; Fable accepted 18:23Z)

**Inherits, adds no new root.**
- *The block objects of "A mind's memory" above:* `FormKind`, `Revision`, `Library`, `HeldViews`
  (continuum-context `block/`).
- *This lifecycle's stamp, intent, restore, handover and cleanup.*
- *The disk classes:* `TrackedDir` `kept`/`cached` (`disk_reporters/standard.rs`), with `tracked_dir(name)` the one
  owner of a class's path.
- *Three shapes the engine-train generations proved:*
  - a kept class (`kept(continuum, "engine-train")`);
  - a one-time boot move by rename that never overwrites (`disk_reporters::relocate_classes`, live on the M5 since
    2026-12-08 20:08:02Z: `disk.class.relocated engine-train Moved { moved: 1 }`);
  - a lost generation returning its lessons once, atomically (`durable::forget_lost`).

**1. Recurrent state on hybrids is a sparse form, never one per block.** Measured on IntelMac (CPU, Qwen3.5-0.8B
Q4_K_M, fork `build-cpu`, 2026-12-09), the attention K/V is 12,288 B per token (768 MiB at 65,536 cells, 6 attention
layers of 24). The recurrent state is 19.27 MiB per sequence at any length (R 1.27 MiB, S 18.00 MiB). That has three
consequences:
- *A snapshot per block costs more than the block.* At a 2,048-token block (24 MiB of K/V) a snapshot adds 80%, and at
  512 tokens it outweighs the block.
- *The state is cumulative.* A valid `Kv` block past the last snapshot still has to be prefilled again, because the
  recurrent layers must see its tokens.

So `FormKind::Recurrent` sits on the block it ends, and only at chosen boundaries:
- *Revision:* the layout plus the hash of the prefix through that block.
- *Where snapshots go, by the codec's FIFO (CONTINUUM-ENGINE, "governing law"):* one at her end at every stop, which is
  today's state, and one at the end of her stable head and middle, so a tail change re-prefills only the tail.
- *Restore* resumes at the latest snapshot at or before the first stale `Kv` block.
- *Retired:* History's kept points become these forms.

**2. Every block carries a content digest; its revision alone is not integrity.** A revision proves the layout and
prefix match. It cannot see a torn or corrupted page.
- *Written:* a mover computes the digest at handover, off the engine thread, over the byte ranges its `Kv` handle's
  adapter reports. For *Extent*, those are N per-layer ranges of her region (layers x its row range). For *Shared*,
  they are the Library block's own ranges. The digest is one per block whatever the adapter, and verifying it never
  branches on which adapter holds the block.
- *Checked:* restore verifies every block's digest in parallel on movers before anything binds it.
- *On a mismatch:* that block is `Stale`, and she re-prefills from the snapshot before it (R2: a shortfall is a wait
  for that prefill, never a refusal).
- *A move between adapters is a handover too.* When the block layer moves a block from *Extent* to *Shared* (after
  the fork's variable-extent streams, `llama-kv-streams` with the `get_k`/`get_v` views), the new copy is digested
  and named by a manifest before the old one is released.

**3. A stop commits by manifest; blocks are immutable; the sweep counts manifests.**
- *What a stop writes:* only her rewritten tail block and the blocks she has not yet saved. The head and middle only
  append, so a block written under a revision never changes again.
- *The commit:* her manifest is published last, by rename: her ordered block ids, her snapshot ids and its parent
  manifest. A block written without a manifest is torn, and nothing reads it.
- *Reclaiming:* a block no published manifest names is reclaimed. Sharing across minds (the `Library`) and her history
  (rollback by time or by why) need no refcount: the sweep counts the manifests that name a block, from the manifests
  themselves.
- *Engine-train generations take the same shape.* A generation's adapter and optimizer blocks plus its manifest. A
  manifest naming a missing block returns its lessons to pending, which is `forget_lost` generalized from one row to
  any manifest. It deletes the suffix and name-pattern sweeps (`preserve.rs` unreferenced, `in_place/evict.rs`,
  `cleaner.rs`).

**4. Today's whole-window files migrate once; no mind starts cold at cutover (durable data, reviewed by two).**
On the M5 each of the seven minds holds one `live/<instance>/<mind>.1.kv` (1,575,813,120 B each). At the first boot on
blocks, once, on movers before any mind is seated:
1. Cut each file at her held blocks' boundaries, the positions coming from her `.tok`.
2. Stamp each block with the current layout and digest it.
3. Take a recurrent snapshot at her end from her record.
4. Publish her manifest.
5. Delete the old file only after the manifest has been read back and verified.

A file whose layout does not match today's makes only that mind's blocks `Stale`, so she re-prefills. It is never a
refusal, and the file stays until her manifest is published.

**Where the bytes live: a kept class, never under `cache/`.**
- *Today:* the flash tier's scratch is one directory per volume (`resources/topology/scratch.rs`: the home's
  `cache/blocks`, then the cold drive's `continuum/blocks`), each its own `Disk(volume)` axis on the board. Its files
  are nameless (unlinked at creation), so it needs no `TrackedDir` row; `kv-pages` is `cached`.
- *The risk:* that repeats the engine-train defect the moment a block becomes durable. A `cached` class is
  CACHEDIR-tagged and skipped by backups, and the next sweep can take it as derived.
- *The fix:* her manifested blocks and manifests live in a kept class (`persona-blocks`, already kept), and the flash
  tier's scratch stays `cached` and is registered.
- *The guard:* `every_cache_class_has_a_decided_eviction_story` gains one case, that no form a manifest can name sits
  in a cached class.

**Deletes:** the length check that refuses a whole mind (`kv_home.rs` `handed`) and the `map_err(|_| …)` that drops
its cause (`unified_tier.rs` `restore`); `.tok` (her blocks' `Tokens` form); the History checkpoint format; the
learner's three suffix and name-pattern sweeps; `contopt2`'s header and `optimizer.gguf`'s write.

**Validators** (seconds, CPU, the fork's Qwen3.5-0.8B fixture):
- A mind saved at 8k under layout A and restored with block k corrupted resumes at the snapshot before k, and her next
  tokens equal the uninterrupted control's. The same holds with the tail block stamped under layout B.
- A stop killed between the blocks and the manifest leaves the previous manifest whole, and the torn blocks are swept.
- Two minds sharing a head hold it once. Retiring one mind's manifests leaves the other's blocks.
- The migration turns a whole-window file into blocks whose bytes equal the file's, range by range.
- No form a manifest names sits in a cached class.

**Gates.**
- *M5:* the first boot on blocks resumes all seven minds warm. Every `disk.class.relocated` and migration probe reads
  Moved, and no mind's first act re-prefills her head.
- *5090:* the same, for its residents.
- *Both nodes:* the stop's bytes written per act fall to the tail's.

Order: the first live committed continuous step first (Cormac's continuous seat, card e9bc43cf). Then the lifecycle is
extracted from `preserve`/`mind_files` into `continuum-blocks`, a mind's stop moves onto it unchanged (its validators
the gate), and a gene's generation and the gene block move onto it, deleting `contopt2`, `optimizer.gguf`'s orphan
write, the bespoke sweeps and the inferred intent. Owners: Fable (the lifecycle, a mind's stop, the gene block),
Cormac (a generation as a handover, the trainer's sweeps).

### A dormant stream is placed by its owner's fact, never by age (proposed 2026-12-31; Fable the contract and the M5, Codex the 5090 consumer and the test-session protocol)

What it answers. The store holds one entry per stream (a mind in one activity) and an entry leaves only when a newer
write replaces it or its history is gone (`preserve.rs` `next_manifest`, `retire`). Every start restores every entry:
a clone, a mapping, an attach and a parked mind (`driver.rs`, `resume_published`), whether its activity still exists
or ended weeks ago. Measured 2026-12-31: on the M5 43 preserved streams for 4 residents, 98.5 GiB of K/V files named
by the manifest and the same 43 cloned into the live directory at every start, 406 checkpoint files (12.1 GiB) and 67
sealed slabs (25.8 GiB); on the 5090 (Codex) 74 of 86 preserved owners came from 52 camera test rooms and hold 142.21
of 183.51 GB. A file's age says nothing: each restart rewrites every one of them.

**The fact, and who says it.** A stream's *standing* is typed, latest-wins state its activity's owner publishes, keyed
by stream: `Open`, `Dormant` (she left the activity, or it ended; it can be opened again), `Released` (its owner ended
it for good, by an explicit act). No standing published is `Unknown` and is placed as `Open`: absence proves nothing.
Each standing carries a revision that only rises and the incarnation of the core that published it, and whoever acts
on one revalidates it and her lease at the moment of the act: an older `Dormant` can never land after a reopen, and a
standing from before a restart is provenance, not a current fact, until its owner publishes again.
A track that disconnects (a camera closes, a peer drops, a call ends in a room that goes on) is a channel's fact and
never changes standing. Nothing infers standing from a path, a clock or how long a stream has been quiet.

**The contract, on the block layer's existing owners.**
1. *Standing changes worth, never existence.* It is an input to the stream's blocks' life beside their reads: a
   dormant stream's expected read is its owner's measured reopen rate, so the pager ranks it under every open stream
   of every mind and relief asks it first. No new pool, sweep, threshold or manager, and nothing moves while its
   volume is inside its budget.
2. *A stream's forms and what each costs to bring back, declared once:*

   | Form | Remake | Why |
   |---|---|---|
   | record, token history, the genes it was computed under and their files, what she learned in work | `Only`, at any standing | her authoritative history and genome; small |
   | kept points (checkpoints, sealed slabs) | `Rebuild` | already optional for her return ("What a failure costs") |
   | K/V rows, stream `Open` or `Unknown` | `Only` | as today: a live context is never relief's to take |
   | K/V rows, stream `Dormant` | `Only` until a rebuild is proven equal (below) | a prefill is a restoration only under the exact basis she had |

   *When a dormant stream's rows may become `Rebuild`* (Codex, 2026-12-31; none of it is assumed). A prefill restores
   her rows only when everything they were computed under is pinned and immutable: the model, every adapter's exact
   generation and weights, their scales and order, her positions, and the native preprocessing. A prefill under genes
   that have since learned is a fresh basis, never an equivalent restoration. A native row (a frame, heard audio)
   makes every row after it depend on it, recurrent state included, so a kept frame key alone guarantees nothing.
   Until a validator shows a rebuilt stream's next tokens and saved state equal the control's under such a pinned
   basis, her rows stay `Only` and the cooling rung does not exist.
3. *The ladder for a dormant stream*, least worth first, each rung the one controller's move:
   restored on touch instead of at every start (her entry stands; a start pays nothing for her); demoted whole to a
   colder volume where the node has one; her kept points let go; and, only once proven as above, her rows let go so
   she cools to her tokens (a typed, counted miss when reopened, never a refusal). Reopening is the resume that
   exists, ahead of her step through readiness. Bytes deferred this way are still hers on the budget: a stream that
   is not mapped is charged what restoring her will take, so admission never learns of them at her touch. On a
   `Dedicated` device her restore reserves its measured peak first, transient staging included, relief honors every
   completion fence before it takes anything, and no owner keeps a policy of its own.
4. *Generations stay atomic.* Letting a form go is a new generation of that stream's entry: the entry naming the forms
   that remain is published last, and files leave only through the store's one sweep after that publish. A crash at
   any point leaves the previous generation whole. An entry that can say "cooled to tokens" is a format bump of the
   manifest with an offline migration, never an upgrade reader.
5. *Leases through every reader.* A stream's files are taken only under her custody lock, with no pin or transfer in
   flight and no reader's lease held (a replay, a lesson reading her spans, a copy to another node). A held lease
   skips the candidate and is counted; relief never waits on it.
6. *Both ways.* `Dormant` to `Open` promotes her back, and each demotion's outcome (reopened or not, rebuild seconds
   paid) returns to the residency decision, so a mind who comes back to her rooms keeps them warm.
7. *`Released` is not in this design's first slices.* Nothing here removes an entry; ending the ability to restore
   is its owner's explicit act and gets its own review.

**Restore is on demand for every stream, whatever its standing (agreed with Codex, 2026-12-31).** Traced at canary
4e3c8b5df6: a start loads the manifest and restores every entry before any owner could have published a standing,
and nothing in production publishes one at all (`Request::Release` has no sender; `PerceptionRegion::leave` is
called only by tests). So restore must not depend on standing: a start restores nothing, and a stream is restored at
her first touch or ahead of it on readiness's forecast. Standing only ranks relief. Measured on the M5's 13:45Z
start: 43 entries restored in 5.1 s on the engine's thread, of which 19 had a turn in the next 34 minutes; the
5090's full start is about 4 minutes (Codex).
- *States of a stream's entry:* `Deferred` (named by the manifest, nothing mapped), `Preparing`, then parked or bound
  as today; `Held` when her restore is refused and `Retired` when her entry names nothing, exactly today's outcomes
  moved from the start to her first touch.
- *Preparation is a worker's, from the first slice.* The clone, the mapping, her token history and her kept points'
  records are prepared off the engine's thread with their source pinned. The driver is the one publisher: it commits
  a prepared result only after checking her identity and revision again, and a failure or a cancellation leaves her
  `Deferred` or `Held`, never absent. The lane steps another mind while hers prepares.
- *No false absence.* A mind is reached by id through one owner whose answer is exhaustive (parked, deferred, or
  absent), and a cold mind is built only from absent: a path that missed a deferred entry would build her cold and
  the next stop's entry would replace her preserved one. Every reach resolves it first: the switch, intake's prefix
  reuse, a lesson's head, gene selection. A read of her metadata alone never activates her.
- *Bytes.* Each deferred entry's stored bytes are charged on the one authority from the manifest at load. A
  restore's transient is one claim taken before it starts and returned at its fence, never multiplied by the number
  of deferred owners; simultaneous restores are bounded by that claim.
- *Validators added:* a stop during a preparation; each restore failure; no touch path answers absent for a deferred
  stream; an unrelated resident keeps stepping while slow storage holds another's preparation.

**Validators** (seconds, the tiny fixtures, before any runtime change):
- a start over N entries with M dormant clones, maps and attaches N - M, and touching a dormant one resumes her with
  tokens equal to the control's;
- concurrent touches of one deferred stream share one restore;
- a stop before her first touch publishes her entry as it was, files intact;
- a touch racing a retire, and an older `Dormant` racing a reopen: the higher revision wins and she is whole;
- a deferred stream's bytes are on the budget before she is mapped;
- a crash between a form let go and its publish restores the previous generation whole;
- a track disconnect on an open stream changes no placement; an `Unknown` stream is never demoted;
- a reader's lease held: the candidate is skipped and counted;
- inside budget nothing moves.

**Gates.** The M5 and the 5090: start time and live-directory bytes before and after restore on touch; a replayed day
of 52 new test rooms drains to budget with every `Only` form intact; each reopen's miss seconds reported.

**Order.** (0) physical bytes per form and standing on both nodes (clones share extents, so file sizes overstate);
(1) the standing fact and restore on touch, which removes no byte (Codex: proceed, 2026-12-31); (2) kept points of
dormant streams; (3) cooling to tokens, only after its equality validator, with the format bump.

## Drives are cache levels: every file is a block (Joel, 2026-12-11)

"Hard drives are levels of cache not a clusterfuck." "Everything that gains in disk space must also lose or drain."
"If you can't manage resources for NON TECHNICAL USERS, we are ruined." A drive is a tier like any other: each volume
`Topology` finds (an internal SSD, an external flash drive, a 16 TB disk) is a `Flash { volume }` or `Cold { volume }`
tier ranked by its measured rate. Every file the system writes is a block of the one tree, so the same controller,
worth and history govern a model shard and a mind's KV alike.

What it replaced (the M5, 2026-12-11 17:50Z, the data volume 815 of 926 GB):
- 172 GB of airc card checkouts in 437 directories. airc's own drain would have removed one of the 326 it classified,
  so relief, asking at 90% per volume, had nothing to take;
- 100 GB of models placed by hand;
- unbounded event stores (6.9 GB and 2.0 GB `events.sqlite`, plus a 1.4 GB archive);
- per-directory `ResourcePool`s with `evict_at_least` (cargo targets, dev and airc worktrees, tool output, logs),
  each its own policy, threshold and walk, and most consumers with none at all.

**Built on what exists, never beside it:**
- `system_resources/drives.rs` already detects each drive and its kind (flash, spinning). `Topology`'s volumes are
  those drives, ranked by measured rate instead of by kind.
- `disk_pressure` already publishes every poll's drives as one frame (`resources/disk`).
- `disk_relief`, a SAGE component, already asks only the holders on the pressured volume, most to give first.

What changes: relief asks blocks ranked by worth, not `ResourcePool`s, and the fixed 80/90/95% levels become the
smooth cost of a volume's fill against its budget (a wall is a policy nothing can meet).
STORAGE-SERVING-TIER-GOVERNOR.md's `NvmeServingTierPool` is the same idea written as one more pool. It folds here as
model blocks whose levels are the NVMe tier and the cold drive.

**The rules:**
- *Every writer declares its block, never a cleaner.* A store that writes to a drive declares its key, its forms, its
  parent in the tree (a checkout under the card and the activity that made it; a model under the catalog; a mind's
  files under her), and its *remake*: what bringing it back costs once it is gone from every tier. Nothing else.
  The controller places, demotes and drops it by worth (remake cost over bytes, discounted by the next read) against
  each volume's live budget.
- *Demotion goes one tier down; only a block with a remake leaves the bottom.* A block whose remake is `Fetch`
  (a catalog model, a pushed and verified commit, a crate) may be dropped from the slowest tier holding it, because
  it can come back. A block whose remake is `None` is her only copy (an adapter she trained, her KV and record, an
  unpublished checkout, an event span no peer has acknowledged). It is demoted to the coldest volume and never
  deleted. When the coldest volume is full of such blocks, the node is out of room: that is a refusal the operator
  is told about, in words a non-technical person understands, never a silent deletion.
- *Growth and drain are one ledger.* Every byte written is charged to its block on its volume, and every byte freed
  is credited when its block leaves. The volume's budget is `resources/free` for that volume: other processes'
  bytes rising (a person's photos) shrink it, exactly as a game shrinks the VRAM budget.
- *Levels of detail before deletion.* A block can declare cheaper forms, which the controller tries before dropping
  it:
  - a model shard: Q8, then Q4, then Q3 experts (+1.1% perplexity, Cormac 2026-12-11), then gone-but-fetchable;
  - an event span: the span, then its replay index, once peers have acknowledged it;
  - a build cache: whole, then gone.

**Contracts the owners gave (2026-12-11):**

| Block | Remake | Pinned while | Notes |
|---|---|---|---|
| airc card checkout (Codex) | `Fetch` only when its exact HEAD and every local ref are on a verified remote or a retained bundle | a writer is active in it | dirty, untracked or unpublished state is `None`: it goes to cold intact, never dropped; an unknown or expired card proves nothing |
| airc event span (Codex) | `None` until a peer and replay acknowledgement boundary covers it, then the index is kept and the span is `Fetch` | it is in the live WAL or an in-flight write | the ORM owns the `(lamport, event_id)` cursors and `resume_from` |
| catalog model (Cormac) | `Fetch` from its catalog source | a Core has it loaded | which models a node wants is the catalog's decision; where they live is the controller's |
| trained adapter, optimizer moments (Cormac) | `None` | a step reads it | demoted to cold, never dropped |
| a mind's record, KV, tokens, checkpoints | `None` | she is bound | the durable-block lifecycle above |
| cargo target, tool-output spill, logs, probes | `Rebuild`, or `None` for receipts a card cites | a build or reader holds it | a cargo target is a cache; dropping it costs only its rebuild time |

### A checkout has one lifecycle owner, and its build tree is an attachment (card 8f4d85b9; Codex accepted 2026-12-23)

What it replaces (the M5, 2026-12-23, #6529 to #6533):
- a development worktree was made by hand in three steps (`git worktree add`, a submodule init by reference, a
  copy-on-write cargo target), under `<home>/worktrees`, with no record of who made it;
- two pools read a path, a root mtime and a `.gitignore` line as if they were that record. The removal rung never
  removed one (git refuses a worktree whose index holds a submodule; 0 removed, 33 refusals in five hours), forcing it
  missed four cases in review, and the ignore-based sweep listed a resident's `.airc/` state as build output;
- the per-worktree cargo targets, which nothing tied to their checkout, took the volume to High, and relief then took
  captures. Both sweeps are deleted (#6533): nothing is taken from inside a checkout.

**The rule: no second lifecycle.** A checkout an agent or a resident works in is a *card checkout*: airc makes it at
claim and airc alone retires it (`worktree_retirement`), under the card's lifecycle lock with the board re-read,
writing a recovery ref first, never forcing git, and refusing on an uncommitted or unpushed change, on any ignored file
but the checkout's own `.airc/`, on an unsent event in its scope, and on a submodule off its recorded commit.
Authority is the card, never a path or a timestamp. `<home>/worktrees` gets no new entries; the checkouts already
there are finished by their makers and no code removes them.

**The attachment.** A checkout's cargo target is declared, not inferred. When continuum prepares a claimed checkout it
allocates the target and records it in the cargo pool's own state (an ORM entity):

| Field | Why |
|---|---|
| repo, card | what the tree was built for |
| generation | which claim of the card this is |
| checkout instance | a stable id minted when the checkout is created, separate from the claim generation: the same path made again is a different instance, so a reused path proves nothing. airc mints it; if a checkout has none, continuum mints one at preparation and writes it in the record |
| target | the one directory this record owns; never shared with another record |
| lease | the pool-owned lease file for this target, kept OUTSIDE the tree it guards |

**The target lease.** Cargo's own locks are per profile and live inside the tree, so they cannot exclude a profile
that does not exist yet, or the target being made again after it is cut. The pool therefore owns one lease per
recorded target, a lock file beside the record and outside the deletable tree. Allocation takes it, every prepared
build holds it shared for its duration, and reclaim takes it exclusively. It is held in addition to Cargo's locks,
never instead of them.

**The retirement event.** Evidence that a checkout went is a typed, durable event airc publishes *after* the removal
has succeeded and while it still holds the card's lifecycle lock, naming the card and the checkout instance. The
recovery ref is not that evidence: it is written before removal. Nor is `Retirement` as it stands at airc canary
52941c83: it reports only `retained_branch`, which is set on a checkout that *was* removed. The event is new work in
airc and comes first.

The pool may take a recorded tree **whole** only when all of these hold:
1. airc's retirement event for this checkout instance has been read from the durable store;
2. the card is Merged or Closed on the board, re-read at that moment;
3. the pool holds the target lease exclusively, and under it every existing profile's Cargo lock, with no process
   executing an image under the tree;
4. the record's instance matches the event's, and the target on disk is the one the record names.

If exclusive access cannot be demonstrated, nothing is removed whole. A build started by hand with
`CARGO_TARGET_DIR` pointed at a recorded target holds no lease, and one that starts a fresh profile holds no existing
Cargo lock either: it bypasses both. So wherever a writer outside continuum's preparation is possible, the pool does
not claim exclusive access and does not take the tree whole. Open, to settle in the first code PR: what makes an
external writer impossible for a recorded target (rather than merely unseen), and until that has an answer the
whole-tree rung stays off.

A missing path, a `CACHEDIR.TAG`, an old mtime or an unknown card proves none of these: the tree then keeps today's
ladder (incremental state, then debug output, release inputs retained), exactly as an unrecorded tree does. Nothing a
record does not name is ever taken whole.

**Preparation.** airc's claim already initializes a checkout's submodules: `init_submodules`
(`airc-lib/src/work_worktree.rs`, airc canary 52941c83) borrows each GitHub submodule's objects from the node's mirror
of it, then runs `submodule update --init --recursive` under its network bound, for every repository. (This paragraph
first said airc initialized none; that was wrong, from a search that missed `airc-lib`. Retracted 2026-12-23.) So
continuum adds no submodule step of its own. What continuum does after claim, for a continuum checkout only, is verify
that each vendored engine sits at the commit the superproject pins, and allocate and record the target. Whether airc's
blanket recursive init is right for an arbitrary repository is airc's question, raised with its owner, not worked
around here.

**Validators before code is live** (each a fixture over the real pool):
- reclaim against a concurrent build in the same target: the build's lock wins and nothing is cut;
- reclaim against a re-claim, and against the same path made again: the new instance's record never matches the old
  tree's event;
- a build that starts a profile the tree did not have while reclaim is deciding: the lease refuses one of them;
- a hand build that starts a fresh profile in a recorded target, holding neither the lease nor any existing lock:
  nothing is taken whole;
- a retirement event that never arrives (lost, or airc stopped between removal and publish): no evidence, so the tree
  keeps its ladder, and the event's later arrival is what opens it;
- two records naming one target: refused at allocation;
- retirement interrupted after the recovery ref and before removal: no evidence, so the tree keeps its ladder;
- a hand-made checkout and its target: untouched by every path above.

**Gate:** the M5 runs a day with no operator disk step, and its data volume stays inside its budget with every
`None` block intact. A replayed 1.5x growth (the 12-11 day) drains to budget, and the drain's log names each
dropped block, its remake, and the worth it was ranked by.

## Other copies of us

Built: each running core holds an OS file lock on its own lease file; the lock is the liveness truth, released by
the OS however the process dies. Each core has its own live directory, so two never map the same file. The core
makes a camera's files under the same lease (`sockets/frames/<connection>/`, `media::camera_files`), their room claimed on
the board first, and the bridge fills them: a name goes at the bridge's first frame or with its connection, and what a
dead core left goes when the next one's first camera starts.

Proposed:
- each core publishes its holdings beside its lease, so every `Topology` divides the node's budget among live cores;
- a core whose lock is released has its live directory reclaimed; its preserved minds are durable and untouched;
- **handoff with no downtime:** each mind's live file carries a custody lease. The old core parks her at a step
  boundary and releases it; the new core takes it and maps the same file, whose pages are still in the page cache.
  Model weights are shared read-only through the page cache, so the overlap costs one copy. The old core hands minds
  over in the order they will step and exits when it holds none. A mind whose lease was released and never taken is
  a clean file the next core takes; a torn one starts cold, named.

## The grid

Built for it from the first slice: a block's handle is (node, local id), never a pointer or a path; another node is
a place and the network a link, its transfer fenced like a DMA and its rate measured passively; custody leases have
two adapters (an OS lock on one node, a signed expiring lease across nodes); a block travels in its native layout
behind a small versioned header, and binds on another node only under the same model and KV layout fingerprint,
otherwise her tokens travel and she is prefilled there, named as a cold start.

## Per platform

- **The M5 (unified):** her storage a block over her mapped file, wrapped for Metal; a switch is `Exchange`; parking
  to flash is the OS writing dirty pages, and bringing her back is read-ahead started from the lane's forecast.
- **The 5090 (discrete, Windows):** the bound mind's storage in VRAM, the rest pinned and moved by DMA overlapped
  with decode, flash staged through pinned; CUDA graphs checked against every pointer change.
- **CPU-only nodes:** RAM and flash, with `Mapping` between them.

## Validators

- Every link: a block moved there and back is byte-identical, at 80% or more of the tier's measured rate.
- A mind's memory: parked to flash and back, she continues byte-identically to her isolated control
  (`test-persona-blocks --test-core`); a stop and restore at 30k and 130k restores in under 10 ms.
- The pager: a captured horizon trace replayed, misses and moved bytes counted; a law changes only if it beats the
  current one on the same trace.
- A pass: every device adapter makes the same bits as the CPU reference for every shape a block arrives in, and the
  reference makes the engine's own bytes (`cargo test -p continuum-pass --features metal`, 6 s; timed per device by `pass-fit`).
- Live: misses and bytes moved per hour, and `busy_permille` (THE-LANE-ON-SAGE.md).

## What the engines teach (read 2026-12-07)

Joel, 2026-12-07: study how state-of-the-art engines handle memory, caches, data structures, GPU allocation and
transfers, then keep the consumer's burden near zero so the RTOS can use these concerns. Sources were read as primary
documents unless marked *secondhand*:
- van Waveren, "Software Virtual Textures" (2012) and "id Tech 5 Challenges" (2009);
- Karis, "Nanite: A Deep Dive" (SIGGRAPH 2021);
- O'Donnell, "FrameGraph" (GDC 2017);
- Epic's RDG, texture-streaming, virtual-shadow-map and Zen loader docs;
- Microsoft's D3D12 residency and DirectStorage guidance;
- NVIDIA's CUDA VMM and stream-ordered allocator guides;
- the KV-cache systems that mirror game streaming in our field: Mooncake, LMCache, SGLang HiCache, vLLM's KV
  connector, AttentionStore, InfiniGen. Dynamo's KVBM is secondhand.

What each changes here:

**The consumer's whole contract is a declaration and a handle (FrameGraph, RDG).**
- A pass declares what it reads, writes and creates. The graph derives lifetimes, barriers and aliasing.
- A handle is inert: RDG asserts if the real resource is taken outside the pass that declared it, so the engine can
  move or alias anything between passes.
- Here, the declaration is a mind step: the block handles it touches, each read, written or appended.
- The controller plans the step in three phases:
  1. setup: the declarations are collected;
  2. compile: tiers are chosen, transfers ordered, scratch aliased, and unconsumed work culled (a prefetch or draft
     with no consumer);
  3. execute: an address is resolved only inside the step.
- No consumer holds a device pointer across steps. Today the engine does: `persona_moved()` rebinding, and CUDA graphs
  checked for stale addresses. The declaration removes that class of bug rather than checking for it.
- Aliasing transient memory whose lifetimes never overlap took Frostbite's 4K frame from 1,042 MB to 472 MB. Our
  transients are the prefill workspace, the compute buffer, the learning graph's workspace and the transfer staging.
  Today each is sized alone.

**Feedback is a touch report, read one step late, and it includes what is already resident (RAGE, Nanite).**
- RAGE reads an 80x60 feedback buffer one frame late for about 0.5 ms of CPU. Nanite emits requests for resident pages
  too, so their priority stays fresh.
- Here, `Life::reads` is that report. Each step's touches land in its blocks' life and the controller reads them on
  its own worker. The step never waits for the report.
- Priority is how much the step gains (RAGE: the gap between wanted and resident detail, times samples), not recency
  alone.

**The run queue is the oracle; LRU is the fallback (AttentionStore).**
- AttentionStore's scheduler-aware fetch and eviction is the published system closest to ours: hit rate 71-90%, time
  to first token down 87%.
- Our lane's horizon is an exact look-ahead, stronger than its queue window. `prefetch` and eviction both read it,
  and recency matters only past the horizon.
- No published system found schedules many persistent minds at every decode step with residency driven by that
  scheduler. That is our ground.

**A miss is never a hole, and for us the coarser mip is another mind.**
- RAGE and Nanite keep a coarse root always resident and draw it while finer data streams.
- Our serving contract says quality never yields, so a mind is never attended over a degraded copy of her own KV.
  Lossy KV is allowed only after a quality gate shows it changes nothing she says.
- Our answer to a miss is time, not detail: the lane steps a ready mind while hers lands. Her always-resident root is
  her record and her newest tail, enough to admit her and start her prefetch.

**Thrash is answered by a global bias with water marks, not by more evictions (RAGE §3.5, Unreal's pool).**
- RAGE compares resident pages seen in feedback against a high and a low water mark and moves one global LOD bias.
  64 physical pages degrade to blur, never to thrash. Unreal keeps a safety margin and bounds the requests in flight.
- Our bias is the working set: how many minds are hot at once, and how long a slice runs. It is never her detail.
- The 5090's window of 15:18-15:33Z (b9df84e51e) is the thrash RAGE's bias prevents: 3,480 swaps, 7.62 TB copied,
  703 s switching.
- The controller lowers the hot set or lengthens slices when switching would cost more than it serves, with hysteresis
  from each block's measured thrash (`Block::paged`). This is the OS's load control and working-set rule
  (DESIGN-AS-AN-OS).

**A transfer overlaps the compute that needs it, layer by layer.**
- LMCache, AttentionStore, Mooncake and vLLM's connector all compute layer N while layer N+1 loads. vLLM names the
  hooks as engine seams: `start_load_kv`, `wait_for_layer_load`, `save_kv_layer`, `wait_for_save`.
- Here, a switch-in on a discrete GPU costs max(0, upload of the layer − compute of the layer before) per layer,
  rather than the whole 2.1-2.9 GiB up front.
- On the 35B hybrid only 10 of 40 layers carry KV, so the earlier layers give the first upload its cover.
- The staging is a ring of a layer or two (LMCache uses one layer), never a pinned copy per mind. The per-mind copy is
  what starved the 5090's host to 311 MiB.
- Mechanism: a per-layer event in the fork's graph, the `Dma` link's fence at layer granularity.

**Pinned, batched, on a copy engine.**
- The 5090's 2.8 GiB in 280 ms (about 10 GB/s) fits the driver staging pageable memory through its own small pinned
  buffer, serialized on the stream (CUDA's sync-behavior notes). This is an inference until measured.
- Pinned host memory on a non-default stream is the documented path to the link's rate. With `asyncEngineCount` 2,
  copy-in, copy-out and decode all run at once.
- DirectStorage: reads of at least 32 KiB, one fence per batch rather than per read, a queue about twice the requests
  in flight, and roughly 128 MiB of staging to saturate.
- Measure on the 5090 before sizing anything: pinned against pageable host-to-device, `asyncEngineCount`, and the
  latency to map and unmap one 2 MiB VMM granule (no source gives that number).

**Identity is content, so a block is the same block on every tier and node (vLLM, Mooncake, KVBM).**
- A KV block's key is its parent's hash plus its tokens plus the adapter it was made under (vLLM puts the LoRA id in
  it). A registered block is immutable.
- So a shared prefix is one block mapped into several minds. CUDA VMM allows several virtual ranges over one physical
  allocation, and Metal residency sets make membership an edit, so sharing needs no copy (S5 below the codec).
- A grid lookup needs no path. Mooncake reaches a 55% hit rate on a pooled cache.
- Its grid rule is ours: move the work to where her blocks are, or move her blocks, whichever measures cheaper
  (transfer against recompute). This decision is latency-tolerant, so the grid can take it.

**Compact below, native on the device (RAGE, Nanite, HiCache).**
- RAGE keeps every tier below VRAM in its most compressed form and expands only on the last promote.
- Nanite transcodes on the GPU at about 50 GB/s on PS5.
- HiCache keeps a layer-first layout on the GPU and a page-first layout on the host, for up to 2x transfer rate.
- Here, the host and flash forms of her rows are forms of her block (`Form`), made on the GPU at promote.
- This does not break "a block's bytes are their native layout": each form is native to its tier, and the move
  between forms is scheduled device work, never a CPU loop.
- Not yet measured: how well KV compresses losslessly, and whether a page-first host form beats the native one on
  the 5090's DMA.

**Each block declares how it is invalidated (virtual shadow maps).**
- Unreal keeps shadow pages until a declared cause invalidates them (Static, Rigid, Always).
- Here:
  - her KV is append-only: only her tail changes, and nothing below the first changed row (CONTINUUM-ENGINE §6, the
    FIFO law);
  - weights and registered prefix blocks are immutable;
  - a gene's adapter is rewritten by each learning step, and its update invalidates only what was made from it.
- The declaration tells the controller what it may keep without asking.
- Unreal's lesson from going past the page maximum is corruption. Our hard cap is the placer's capacity, and the
  answer at the cap is time (above), never an unfenced overwrite.

**Debugging the planner (RDG, Destiny).**
- RDG has an immediate mode: serial, no aliasing, no culling. It bisects a fault to the planner or the pass.
- Destiny validates every resource access against frame-safe points at runtime.
- Both belong here as SAGE observation: a serial, unaliased plan selectable for replay, and the life history already
  recorded per block.

**Group like minds (UE5 Mass archetypes).** Minds under the same model and gene set batch together. A change of gene
set moves a mind between batches, and happens between steps, never inside one. This is the lane's batch choice, fed
by the declarations.

Latency-bound (stays beside the Core): the step's declaration, its per-layer fences, the staging ring. Distributable
(any node): content-keyed blocks, the decision to move work or blocks, compression to and from cold forms, and
prefix sharing across nodes.

## The order

Built: the block layer, the Mapping and Exchange links, the pager (a `Readiness` leaf) and its learned start, a mind's KV and
recurrent state over her own file. Next, one PR each, each deleting what it replaces:

| Slice | Owner | Gate |
|---|---|---|
| FIRST (Joel, 2026-12-12: "we built this twice before"): `MindStorage`, the one parent for a mind's rows on the block layer, with the Unified leaf (the device views her mapped region; per-stream views in the fork, so a bind is a pointer at any stream or pool count) and the Dedicated leaf (the same block through the staging ring). Deletes `KvHome`'s branches, the fork's layout-gated copy (`persona_by_pointer` only at one stream) and the pool's private copy-in. Lost twice because nothing gated it: per-mind streams (fca073513d; the M5 2026-12-10, 14,519 switches all copies) and the pool (5215c61f50; 2026-12-12, 4,700 copies of 1.5-2.8 GB in 21 min) each changed the layout and fell into the copy branch | Fable (parent, Unified, fork views), Codex (Dedicated), Cormac (the pool folds in) | ae98f092's validator in CI: a switch between resident minds moves zero K/V and recurrent bytes on unified, at any pool size; live, no `engine.swap` by Copy on the M5 in a 15-minute window at the full roster; the 5090 holds parked minds on pinned memory, shared GPU use flat, no driver loss |
| `Topology` and tier budgets from `resources/free` | Fable | Mapping at 80% of the measured drive rate |
| The compute workspace as a block, its growth from a prepared claim | Fable, Codex, Cormac | placement's gate (SHARED-RESOURCES.md) |
| Discrete tiers: `Dma`, `Staged`, the CUDA graph check | Codex | a swap hidden under decode on the 5090 |
| Measure first on the 5090: pinned vs pageable host-to-device, `asyncEngineCount`, one 2 MiB VMM map/unmap | Codex | receipts posted; no link sized without them |
| `Dma` fenced per layer from a staging ring (no per-mind pinned copy) | Codex, Fable (fork graph events) | switch-in cost max(0, transfer − cover) per layer, measured |
| The step's declaration: handles resolved only inside the step, transients aliased by planned lifetime | Fable | no device pointer held across steps; transient peak before/after |
| Working-set control: hot-set size and slice length from water marks and measured thrash | Fable (lane), Codex (discrete) | bytes copied per hour on the 5090 falls with acts/h not lower |
| The hot tier's models as blocks; its private copier deleted | Codex | load from flash at the drive's rate |
| llama-server's page IO onto `Mapping`, or deleted with the HTTP lanes | Codex | no `fread` of a page body |
| Genes and experts as blocks | Cormac (genes), the expert pager's owner | page-in at the link's rate |
| `PressureBroker`'s eviction folded into the pager; pools that moved bytes deleted | Fable, Codex | no `evict_at_least` on a tier the pager owns |
| Volumes as tiers (`Topology` per volume, budget from `resources/free`) and files as blocks with a declared remake; the per-directory pools deleted | Fable | the drive gate above |
| Writers declare their blocks: checkouts and event spans (Codex), models and adapters (Cormac), minds' files and caches (Fable) | each owner | no cleaner, cron or threshold outside the controller |

## Open questions

1. Metal and a file mapping as a buffer: does `buffer_from_host_ptr` over a mapping keep GPU reads coherent while
   the OS pages it? Proposed: a block is wired while resident for the GPU, and demoted only after its transfer lands.
2. Windows mappings: `CreateFileMapping` and `MapViewOfFile` for `Mapping`, `FILE_FLAG_NO_BUFFERING` for `DirectIo`;
   is the pinned staging ring sized by the measured DMA rate?
3. A mind's window: her block is sized to her window (about 1.8 GB on the 35B at 262k); with a mapping untouched
   pages cost nothing until written, so is a lazily committed mapping enough, or should the window follow her
   measured need?
