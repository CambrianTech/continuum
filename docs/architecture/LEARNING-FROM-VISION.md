# Learning from vision: predict what she will see next, in her own latent space

Status: design, 2026-12-24. Nothing here is built or measured. Owner: Cormac (learning side).
The native vision path it reads from is Codex's (`VisualWalk`, #6540 and its native branch).

Joel, 2026-12-24: "Learning from vision", and the JEPA layer we planned "works with what we're
doing for Vision". This is that layer, placed on the learning seam that already exists
([IN-PROCESS-LEARNING.md](IN-PROCESS-LEARNING.md), "Where lessons come from") and on the
predictor the embodied-call plan already names
([TWO-PERSONA-EMBODIED-CALL-PROOF.md](../planning/TWO-PERSONA-EMBODIED-CALL-PROOF.md), the
"Native model backend" row: "An optional JEPA predictor may consume features ... and publish a
forecast with a horizon").

## What it serves

A mind on a call sees a camera or a screen as native image rows in her own context. Today she
can learn from text she perceives. She cannot learn from what she sees. This gives her one way
to: she predicts the next view of a track and learns from where she was wrong. It advances plan
goal 8 (learning) for the end state Joel set on 12-10: minds on video calls together.

## The one idea

For one publication (a camera or screen track), predict the embeddings of its NEXT sampled
frame from her state at the current frame. Predict in latent space, never pixels (JEPA
[WORLD-MODELS-VS-EVENT-MIND.md](../research/WORLD-MODELS-VS-EVENT-MIND.md)). The target is
something the engine already computed to show her the frame, so the lesson needs no second
encoder pass and no second copy.

## What it is not

- Not a new learning path. It is one more `LabelSource` of hers; `Lessons` prices its spans
  like any other.
- Not a pixel decoder, a captioner, or a world model that plans.
- Not a grade on her. The error is a property of the scene and of her model of it.
- Not ordinary next-token learning. Image rows are not token ids and have no vocabulary target
  (Codex, 12-24).

## The objects

Names are proposals until the native branch lands; each maps to a fact `VisualWalk` already
reports (image rows, total rows, logical positions, per-chunk yield: for example 162 image
rows in 207 physical rows over 63 logical positions).

```rust
/// How a frame became rows. Two targets compare only when this is equal.
pub struct VisualTransform {
    pub encoder: EncoderId,        // the vision encoder's identity
    pub projector: ProjectorId,    // the projector into her embedding space
    pub projection: Projection,    // crop, orientation, destination size (the media projection)
    pub precision: Precision,      // the stored width of the embeddings
}

/// One frame's embeddings as she was shown them. Never a token id.
pub struct VisualTarget {
    pub frame: ContentHash,          // the MediaFrame it came from
    pub source: VideoSource,         // room, call, participant, track
    pub transform: VisualTransform,
    pub chunk: ChunkIndex,           // which image chunk of the frame
    pub rows: Range<ImageRow>,       // image rows only, from VisualWalk's yield
    pub positions: Range<Pos>,       // her logical positions for those rows
    pub revision: TrackRevision,     // bumps on any transform change or a cut
    pub embeddings: BlockHandle,     // borrowed from the block owner; never copied
}
```

Rules the types carry:

1. **A target is frozen.** It is the projector output computed with the base and no gene of
   hers, and no gradient flows into it. Otherwise she could lower the loss by changing the
   target (representation collapse).
2. **A target lives where the frame's rows already live.** The existing block owner holds the
   embeddings for as long as it holds the frame's rows. The learner borrows the handle. If the
   block is gone, the span is not offered; nothing re-encodes a frame to learn from it.
3. **A change of transform is a new revision.** A different encoder adapter, crop or precision
   makes old targets incomparable. They are refused, never reused (the plan's "verify
   invalidation" test).
4. **A pair never crosses a cut.** Context frame and target frame share one `source` and one
   `revision`. A track close, a re-open, or a scene cut ends the sequence.
5. **The row mapping is read, never re-derived.** Which physical rows are image rows, and at
   which logical positions, comes from `VisualWalk`'s own yield.

## The lesson

- **Context:** her hidden state at the image rows of frame *t* of a track.
- **Prediction:** a small predictor head maps it to the embeddings of frame *t+h* of the same
  track, for a stated horizon *h* (one sample period first).
- **Loss:** a distance in embedding space over image rows only. Squared distance on unit
  vectors, no roots (CONTINUUM-ENGINE §2).
- **What trains:** the predictor head and a LoRA-sized gene of hers. The base, the encoder and
  the projector stay frozen.
- **When:** between decode steps, as a `UnitStage`, like every other lesson. A yield keeps its
  pages.

It joins the table in IN-PROCESS-LEARNING.md as a fifth row once it passes its gate:

| Form | Her part | Its spans | Weight |
|---|---|---|---|
| What she sees | her visual perception | consecutive frames of one track at one revision | see "Credit" |

## Credit: surprise is a feature, not a reason

A large error does not mean there is something to learn (Codex, 12-24). Sensor noise, a
compression artefact and a hard cut all produce error and teach nothing.

- Cuts and re-opens are removed by rule 4, before any error is computed.
- Noise is separated from signal by disagreement, not raw error
  (WORLD-MODELS-VS-EVENT-MIND.md, "What it should take from them"): the error must persist
  across consecutive pairs of the track, or two predictions must disagree, before a span has
  weight.
- The perception buffer's own change signal (`perception_buffer.rs`, the luma signature) says
  which tracks are static. A static track offers no spans.
- The error itself is published as a number per track (a probe), so falling surprise on a
  track is visible whether or not anything is learned from it.

The weighting rule is the open part of this design. It is chosen by the validator below, not
argued here.

## The gate comes first: an offline validator

Nothing trains in place until this passes. It runs on recorded tracks, with no live minds.

**Data:** recorded frames of real call tracks (camera, screen share), split by track into
train and held-out.

**The predictor must beat three controls on held-out tracks:**

| Control | What it predicts | What beating it shows |
|---|---|---|
| Persistence | frame *t+h* equals frame *t* | it learned change, not that scenes are mostly still |
| Shuffled time | trained on the same frames in random order | it uses order, not appearance |
| Retrieval | the nearest past frame of the same track | it generalises, not memorises |

**Reported:** the error against each control on held-out tracks, per source kind, with the
model, quantization, build SHA and time. On Qwen4, the model minds run on; a tiny fixture
proves the code only.

**Outcomes:** it beats all three, and the design proceeds to in-place training. Or it does not,
and this document records that it does not pay and the row is not added. Both are results.

**Then the behavioural gate**, the same shape as goal 8: a held-out visual task after restart,
the same base with and without the gene.

## Memory and concurrency

Memory is the constraint (Joel, 12-24: "Memory is scarce. The dynamic cache system needs to
work with everything").

- **No new pool.** Targets are handles to blocks the block owner already holds
  ([UNIFIED-PAGING.md](UNIFIED-PAGING.md)). The predictor and its gene are claims on the one
  authority ([SHARED-RESOURCES.md](SHARED-RESOURCES.md)).
- **Stored width.** A target is read at the precision the cache stores it. Whether a quantized
  target costs prediction quality is a row in the validator's table, not an assumption.
- **No second forward.** Her forward over the image rows already ran when she perceived the
  frame. Only the predictor and the backward are extra.
- **No frame is kept to learn from.** If the rows were evicted, the pair is gone. Learning
  never pins a frame.
- **Concurrent with serving.** A `UnitStage` on the lane, yielding at every unit; the GPU
  never waits on it.

What it costs is unmeasured. The validator reports bytes and time per pair before any live
trial.

### Bytes stay bytes: nothing is encoded to be learned from

Joel, 12-24: "Tokenization and serialization for no reason is a crime. Pass memory by reference
when possible in blocks and even to disk as solid memory not encoded ... Imagine how insane
this would be with images and video."

- A target is a block of floats at its stored width, passed by handle. It is never a list, a
  JSON array, base64 or a re-tokenized image.
- A target that pages to disk goes as its solid block through the block layer (one write or
  mmap), described by a typed header (dims, dtype, transform, revision). It is not serialized
  element by element and not compressed to be decompressed on the next step.
- The validator's recorded tracks are stored the same way: embedding blocks plus descriptors.
  It replays blocks, it does not decode images.
- A pair is two handles and two row ranges. No copy is made to form it.

The same rule applies upstream of learning, and today it is broken there (cards 7cd141ef and
3ecfbca2 from the review of #6540): the bridge converts I420 to RGB per pixel and JPEG-encodes
each frame, and the core decodes it to rescale it. An encode whose only reader is our own
decoder on the same machine is pure waste. The frame should cross as its native planes in a
shared block, at the size minds read.

## What this needs from the native side

1. The projector output per image chunk addressable as a block: handle, dimensions, dtype.
   Not exposed today (Codex, 12-24: "No output handle yet").
2. The per-chunk yield as a typed struct: image rows, physical rows, logical positions.
3. Encoder, projector and precision identities, so `VisualTransform` compares real values.
4. A track revision that bumps on transform change and on close or re-open.

## Open questions

- The weighting rule (above).
- The horizon: one sample period first; longer horizons only if the validator shows they pay.
- Whether the context should be her hidden state or the frame's own embeddings. The first
  teaches her; the second is a cheaper predictor that teaches her nothing. The validator runs
  both.
- Where "the JEPA layer we had" lives. On canary at 74c48b9f6e there is the seam
  (EVENT-MIND.md, the embodied-call plan) and no code.
- INTACT-Zero (roboparty.github.io/INTACT-Zero) reports a ~18M-parameter policy trained from
  scratch in simulation on 500-1,000 trajectories per task, running zero-shot on real robots
  at ~5 ms on an RTX 5060. Its page states no architecture. It is evidence that small models
  on latent targets can be enough, not a design to copy.

## Order

1. This document, reviewed by Codex and Fable.
2. The native handles above (Codex).
3. The offline validator and its table.
4. Only if it passes: the `LabelSource`, in place, one track, one mind, with a before/after
   on the live node.
