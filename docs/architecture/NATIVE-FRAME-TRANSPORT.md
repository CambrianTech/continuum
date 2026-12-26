# Native frame transport: a frame is a GPU surface, and it owns what is derived from it

Status: design, 2026-12-24. Nothing here is built or measured. Card 7cd141ef.
Owners (agreed on airc, 12-24): Cormac owns this contract and its probes; Fable owns the frame
object and the Metal producer below `continuum-live`; Codex owns native projector consumption
and scheduling on the 5090.

Joel, 2026-12-24: "Tokenization and serialization for no reason is a crime. Pass memory by
reference when possible in blocks and even to disk as solid memory not encoded." "Cbar did all
work in its GPU and passed textures ... all conversions, croppings, gpgpu filters, work for
optical flow ahead of time ... Same for edges." "We need the same level of attention to
optimizations and clever architecture." "That's what sage is": the reason continuum runs on
anything.

## What it serves

A mind on a call sees through this path many times a second, on every node class, beside
decode and learning. Today the path spends CPU and memory on encodings whose only reader is
our own decoder on the same machine. Removing them is what lets several minds see, on an Intel
laptop as on the 5090. Plan lines: the speed path (goal 11), and the end state of 12-10 (minds
on video calls together).

## What CBAR does (read at cb-mobile-sdk `ebc1e69`)

- **The frame crosses boundaries as GPU handles.** `CambrianARNative.mm:717-753, 891-911`
  wraps the camera's pixel buffer as Metal Y and CbCr textures and hands retained handles
  across the C ABI; `CambrianARVideo.cs:60-91` wraps them with `CreateExternalTexture`. No
  app-side full-frame copy in that path.
- **Conversion is a shader, at the size asked for.** `CBAR_GLOffscreenRenderer.cpp:41-56,
  109-123`: one fragment shader samples the luma and chroma textures, converts YUV to RGB, and
  renders into a framebuffer created at the requested width and height. Colour conversion and
  scaling are one GPU pass.
- **The frame object owns its derivatives.** `CBAR_VideoFrame.hpp:63-70`: RGBA, RGB, HSV,
  upright, luminance, edges and the optical-flow image are getters on the frame. Each is
  computed once, on first demand, under its own lock, and every consumer shares it
  (`CBAR_VideoFrame.cpp:254-278`).
- **A derivative can arrive already made.** `alphaIsEdges` (`CBAR_VideoFrame.hpp:36`): edges
  delivered in the alpha plane of the source, made upstream of the frame object.

What this checkout does NOT show: its flow pyramid (`cv::pyrDown`) and Sobel run in OpenCV on
the CPU, and nothing in it sets `alphaIsEdges`. Fable, Codex and I each looked. The GPU
optical-flow and edge passes Joel describes are not in `cb-mobile-sdk` at `ebc1e69`, nor in
the `cbar` and `CambrianAR` repos. We take their design from Joel's description and the
shapes above, not from a source we read.

## What ours does today

Camera, one frame (read at #6540 `a4bb059524`):

1. `livekit-bridge/src/agent.rs:696` calls `to_i420()` on every frame unconditionally (a CPU
   copy, possibly a GPU readback), converts to RGB per pixel, and JPEG-encodes.
2. The JPEG crosses to the core as a payload in a `Vec`.
3. The core hashes it (sha256, kept as a hex `String`), holds it as `Arc<Vec<u8>>`, and
   decodes it again to rescale.
4. A full-size look copies it and base64-encodes it into JSON.

A captured view, one frame (Fable's trace at `1ea5924dcd`): PNG-encoded, base64 into a JSON
result, a JSON tree walk, decoded, hashed, written to the blob store, read back, digest
verified, base64 again, decoded again, PNG-decoded by `stb_image` on the CPU, resized and
normalized on the CPU, and only then uploaded. Two codec passes, two base64 round trips, two
hashes, a disk write and read, for pixels that begin and end on the GPU.

`MediaFrame` already has CBAR's shape (a frame with a shared derivative cache). It holds
encoded bytes on the CPU where CBAR holds a texture.

## The contract

One frame type below `continuum-live`, the same on every backend. Names are proposals.

```rust
/// A frame as its producer made it. Never encoded, never copied to cross a boundary.
pub struct NativeFrame {
    pub source: VideoSource,        // typed ids, no strings
    pub seq: CaptureSeq,            // ordered per source; identity is (source, seq, generation)
    pub captured_at: CaptureTime,
    pub layout: PlaneLayout,        // Nv12 | I420 | Bgra, plane sizes and strides
    pub planes: Planes,
    pub lease: Lease,               // on the block layer; charged once
}

pub enum Planes {
    /// A device surface: IOSurface / CVPixelBuffer -> Metal textures; a D3D11 or Vulkan image;
    /// a dmabuf. The primary form.
    Surface(SurfaceHandle),
    /// Planes the producer already owns on the CPU (a software decoder). Mapped, not copied.
    Mapped(MappedPlanes),
}
```

Rules:

1. **Surfaces first.** A producer that has a device surface hands the surface. `Mapped` is
   only for a producer whose pixels were born on the CPU.
2. **No readback to make a common format.** Nothing reads a surface back to fill a CPU ring.
   A CPU consumer of a surface is a derivative like any other, made only if someone asks.
3. **No encode inside the node.** JPEG, PNG and base64 appear only where a frame leaves the
   node (the grid, a durable artifact, an external API), and off the hot path.
4. **Identity is not a hash of bytes.** `(source, seq, generation)`. A content hash is
   computed only for a durable artifact, as evidence.
5. **Lifetime is a lease.** A newer frame supersedes an older one in the queue. It cannot
   release a surface a consumer still holds; the last consumer's completion does.
6. **One owner of the memory.** The lease is a claim on the block layer
   ([UNIFIED-PAGING.md](UNIFIED-PAGING.md), [SHARED-RESOURCES.md](SHARED-RESOURCES.md)), like
   KV and weights. No frame pool, no ring of its own.
7. **The OS difference is an adapter.** The contract is one; each backend holds only how a
   surface is obtained and bound (`continuum-host` pattern, no `cfg` in logic).

## The frame is a Block; its derivatives are its Forms

The parent already exists (Fable, 12-24). `continuum-blocks/src/life.rs:22` `trait Form`: a
block holds forms, each made once, with its cost, reads, worth and remake kept in the block.
Its one implementor today is the context block's `FormKind` (bytes, tokens, embedding). A
frame is a Block whose form enum is `Surface` (the source), `Fitted` (the model input),
`Luma`, `Edges`, `Flow`, `Rows` (the projector's output). Residency, worth, eviction, remake
and history come from the block layer unchanged; there is no frame cache, no cell map and no
hash-keyed store. `NativeFrame` above is the descriptor of the `Surface` form, not a second
owner. Audio is one more enum (samples, mel, rows).

Two things the parent lacks, added there once (Joel, 12-24: an optimization is written once,
"in a sage parent class or the cache orchestration module itself", so "a pivot or extension
takes few almost effortless code"):

1. **A maker on the block's own tier.** Today a form is made by its consumer on the CPU and
   handed in. The block layer gains "make form F from form G on this tier": a compute pass
   over regions, with Metal and CUDA adapters holding only the kernel. First, and proven on
   the frame path before anything else uses it (Codex).
2. **Coarse before exact.** A form may name a cheaper form of itself (a low mip, an L1 or
   sign-bit sketch) and the parent offers narrow-then-confirm with a stated bound. Limits
   (Codex): the bound is specific to the query; unknown means refine; an approximate match
   ranks and never authorizes reuse of KV or of a made form; luma misses equal-luminance
   change and a low mip misses small text. Exact identity stays separate from hints.

A borrowed device tensor is not a form. The graph's input tensor is lent to a fenced writer
for one execution and is never kept as a block (Codex).

### The forms

As in CBAR. A derivative is keyed by `(frame identity, kind, parameters)`, made on the GPU
once on first demand, shared by handle by every mind and every consumer, and held under the
same lease rules.

| Derivative | How | Note |
|---|---|---|
| Luminance | the Y plane itself | free: NV12 and I420 already carry it; no pass, no copy |
| Pyramid | the surface's mip chain | the flow pyramid and every smaller size |
| Region crop, scale | sampling coordinates | not a new image until a consumer needs one |
| Model input | ONE pass: crop, scale, YUV to RGB, normalize, written straight into the graph's F32 input tensor: planar, W fastest, `[W, H, 3, B]` | replaces decode + resize + normalize + repack on the CPU; keyed by model config; needs a fork entry that takes the block (probe 3) |
| Edges | one pass over luminance | can ride in a spare plane, as `alphaIsEdges` did |
| Flow | one pass over this frame's and the previous frame's pyramids | key includes the previous generation |
| Change | the coarsest mip against the previous frame's | must see chroma, not luma alone |

A consumer names the derivative it wants. With no consumer, nothing is computed; with no
viewer, nothing is captured (card 3ecfbca2).

## Where to be clever (each a candidate with a validator, none measured)

- **Work ahead.** Flow, edges and change for frame *t* are made while the engine is busy with
  frame *t-1*, so they are ready when a mind asks. The GPU never waits on the CPU
  (THE-LANE-ON-SAGE.md).
- **Flow the decoder already computed.** A compressed video stream carries motion vectors.
  If the platform decoder exposes them, a coarse flow field costs nothing. Unverified on any
  of our platforms.
- **Encode only what changed.** The change map says which tiles of a view moved. Whether the
  vision encoder can be run on changed tiles only, with the rest reused, depends on the model
  and on the context staying append-only; it needs its own validator before any claim.
- **One surface, many minds.** Five minds looking at one screen share one surface and one
  model-input derivative. Per-mind cost is the handle.
- **Learning reads the same blocks.** The targets of
  [LEARNING-FROM-VISION.md](LEARNING-FROM-VISION.md) are derivatives of the frame at their
  stored width, under the same lease.

## What must be measured first: the probes

Before any type is written:

1. **What does the SDK hand us?** Count `buffer_type` per subscribed track in the bridge, per
   platform. libwebrtc 0.3.29 has `VideoBufferType::Native` and, on Apple,
   `NativeBuffer::get_cv_pixel_buffer()` (`src/video_frame.rs:45, 96, 492`), so a surface is
   possible. Whether a subscriber receives one on macOS Intel, macOS arm64, Windows and Linux,
   with hardware decode on and off, is unmeasured.
2. **Where does the time go today?** Per frame: `to_i420`, RGB conversion, JPEG encode,
   transfer, hash, decode, rescale. CPU time and bytes allocated, on each node class.
3. **What does the consumer take?** Answered from source by Codex, 12-24 (read, not run):
   `mtmd.h:202` accepts images as RGB u8 only. `mtmd-subcontext.cpp:805-840` repacks normalized
   host HWC pixels into the graph input `inp_raw`, which is strictly F32
   (`mtmd-subcontext.cpp:681-685`; the F16 branch there is for the mask only): normalized,
   planar, W fastest, `[W, H, 3, B]`, B the temporal group for Qwen, not pre-patchified.
   `mtmd-helper.cpp:242-250` reads the embeddings back through the host as well. There is no
   texture import and no float-image API today. So the native backend must expose its graph
   input tensor to a fenced writer, and the model-input derivative is keyed by model config,
   layout and temporal grouping. Both host stagings, the input and the embedding output, are
   counted in the before/after.

Each probe is a counter published through `probe!`, read on a live call.

## Gates

- A camera frame reaches a mind's image rows with zero codec passes and zero base64 on the
  node: counted, not inferred.
- CPU time and bytes allocated per frame, before and after, on the Intel Mac, the M5 and the
  5090, at one and at four viewers.
- GPU memory per shared surface is charged once however many minds view it.
- A source-hygiene ratchet: no image codec and no base64 call on a per-frame path inside the
  node. It is `encoded_inside_the_node` (`core/source-hygiene/src/shapes/`): a base64 engine
  used or an image codec entered is a site, unless its file is named there as an edge of the
  node with the wire it speaks; the count only falls, and every run prints it per crate. The
  gate is met when no site is left on a frame's way to a model: `continuum-live`'s `media/`,
  the producers that fill the request's image (`continuum-cognition`, `continuum-perception`,
  the `vision` commands), the engine's adapter and the `llama` binding's `mtmd`.

## Order

1. This document, reviewed by Fable and Codex.
2. The three probes, live numbers posted.
3. The contract types (Cormac), the frame object and Metal producer (Fable), native
   consumption (Codex): the Metal path and the 5090 path are the two outliers that prove it.
4. The derivatives, model input first, each replacing its CPU twin and deleting it.
5. The captured-view path moves onto the same frame; the PNG/base64/blob round trip is deleted
   from the hot path.

[Shared media for independent activities](SAGE-MEDIA.md) covers subscriptions and timing. This document remains authoritative for frame transport, leases and derivatives.
