# One media pipeline for cameras, renderers and resident vision

[Shared media](SAGE-MEDIA.md) · [Native frame transport](NATIVE-FRAME-TRANSPORT.md) · [System map](SAGE-SYSTEM-MAP.md)

**Design and code audit, 29 December 2026.** This is a proposed implementation of the existing media contracts. The trace below distinguishes repository paths from observed 5090 traffic. No new runtime path is enabled by this document.

Start with the output. If three minds want the same monochrome view and a fourth wants one color crop, produce one preview and one crop. If nobody needs a full image, never make a full intermediate just to throw it away. Send the request upstream before committing memory, rendering, decoding or moving pixels.

## Where the bytes go today

```mermaid
flowchart LR
  A[Remote camera] -->|encoded media| B[WebRTC decoder in bridge]
  B -->|borrow Y| C[CPU luma reduction]
  C --> D[Shared preview ring]
  D -->|sequence and time| E[Noticing and attention]
  B -->|sample all planes| F[CPU copy into shared slots]
  F -->|lease at dispatch| G[CUDA mapped host reads]
  E -->|choose view| G
  G --> H[GPU fit into projector input]
  H --> I[Projection worker]
  I --> J[Resident VisualWalk]
  K[Private KV and genome] --> J
  classDef cost fill:#fee2c8,color:#422
  class C,F,G cost
```

The decoder already produced a frame before the bridge checks cadence. Lower sampling alone cannot reduce upstream decode. On the observed Windows path the bridge borrows I420 planes, writes a sampled frame to a mapped block, and announces its slot. CUDA registration removes an explicit staging upload. GPU reads of host memory still traverse the bus on a discrete card. The shared slot lets many readers avoid another host copy.

```mermaid
flowchart LR
  A[Pose and expression] --> B[Bevy render texture]
  B --> C[GPU readback]
  C --> D[Owned RGBA vector]
  D --> E[Avatar pump]
  E -->|native call open| F[RGBA vector copy to broadcast]
  E -->|VideoRgba payload| G[Bridge process]
  G --> H[New I420 buffer and CPU conversion]
  H --> I[WebRTC video source]
  I --> J[Encoder and network]
  B -. separate Metal path .-> K[GPU NV12 IOSurface]
  K --> L[CVPixelBuffer and native source]
  classDef cost fill:#fee2c8,color:#422
  class C,D,F,G,H cost
```

The live session calls the avatar pump. Moving a Rust vector through a queue preserves ownership but the preceding readback and subsequent transport still move pixels. The native call branch explicitly copies its RGBA slice when the call exists. A separate Metal publisher wraps an IOSurface. A separate wgpu converter stages I420 back to the CPU. Neither establishes a direct encoder path for the live pump. These are code paths, not measurements of a live avatar call.

### Source ledger

Paths below are relative to [core](../../core). Line numbers refer to the reviewed sight-floor base at `3a92e8ff90`. The 5090 integration build is identified separately below.

| Boundary | Inspect | Finding |
|---|---|---|
| Decoder → bridge | [camera.rs](../../core/livekit-bridge/src/camera.rs), [layout.rs](../../core/livekit-bridge/src/camera/layout.rs) | The bridge samples full planes on a one-second cadence, also computes a peripheral view, and can reserve the advertised larger layout up to 16 times the received area. |
| Cache → bridge | [camera_files.rs](../../core/continuum-live/src/media/camera_files.rs), [writer.rs](../../core/continuum-frame-block/src/writer.rs) | A grant creates both frame and luma mappings. Writer copies each sampled plane into a free slot. Count mapped capacity separately from resident pages. |
| Preview → attention | [luma.rs](../../core/continuum-frame/src/luma.rs), [reader_loop.rs](../../core/continuum-live/src/live/transport/bridge_client/reader_loop.rs) | Default 256 long edge, 2 fps, 32 slots. Ring notices reference entries. Audio handling has a separate sample materialization path. |
| Selection → device | [camera_view.rs](../../core/continuum-live/src/media/camera_view.rs), [frames.rs](../../core/continuum-engine/src/inference/llamacpp_adapter/frames.rs) | A choice carries descriptors. Acquire the authorized publication at dispatch. Preserve this property. |
| Fit → model | [fit.rs](../../core/continuum-pass/src/fit.rs), [frame_fits.rs](../../core/llama/src/frame_fits.rs), [CUDA](../../core/llama/src/cuda_frame.rs), [Metal](../../core/llama/src/metal_frame.rs) | Shared crop, orientation, filter, color and normalization plan. One warm layout and one idle workspace per layout owner. Alternating sizes can rebuild tables. Measure before retaining additional layouts. |
| Projection → resident | [projection.rs](../../core/continuum-engine/src/inference/backends/persona_scheduler/projection.rs), [vision.rs](../../core/continuum-engine/src/inference/backends/persona_scheduler/driver/vision.rs), [walk.rs](../../core/llama/src/mtmd/chunks/walk.rs) | Projection is separately scheduled. Consumption completes on the active sequence. A successful projection alone cannot prove perception. |
| Screen or file → tool | [screenshotter.rs](../../core/continuum-core/src/commands/interface/capture/screenshotter.rs), [look.rs](../../core/continuum-perception/src/perception/look.rs) | Screenshot adapters specify a PNG path. External inline image replies encode a data URL. Keep those formats at explicit file or wire endpoints. |
| Animation → live call | [session.rs](../../core/continuum-core/src/modules/live/voice_module/session.rs), [setup.rs](../../core/continuum-live/src/live/video/bevy_renderer/setup.rs), [video_pump.rs](../../core/continuum-live/src/live/avatar/video_pump.rs) | Readback observer materializes pixel vectors. The pump chooses the latest after readback, too late to save the GPU work. |
| Call → bridge and local clients | [call_manager.rs](../../core/continuum-live/src/live/transport/call_server/call_manager.rs), [agent manager](../../core/continuum-live/src/live/transport/bridge_client/live_kit_agent_manager.rs), [agent.rs](../../core/livekit-bridge/src/agent.rs) | Native broadcast copies RGBA. The bridge accepts RGBA, allocates I420 and runs a CPU pixel loop before capture. |
| Existing output adapters | [Metal](../../core/continuum-live/src/live/video/metal_gpu_convert.rs), [IOSurface publisher](../../core/continuum-live/src/live/avatar/publishers/gpu_bridge.rs), [wgpu](../../core/continuum-live/src/live/video/wgpu_gpu_convert.rs) | Reuse actual kernels and handle ownership where valid. Verify encoder imports and retirement before claiming zero copies. |

## Target graph

```mermaid
flowchart TB
  subgraph Demand
    A[Activity channels and permissions] --> B[Persona accepted views]
    B --> C[SAGE placement and cache]
  end
  C -->|layer, cadence, extent| D[Camera or decoder]
  C -->|visible pose, size, deadline| E[Avatar or simulation]
  C -->|region and scale| F[Screen or image source]
  D --> G[Leased source planes or texture]
  E --> G
  F --> G
  G -->|borrow Y or reduce| H[Shared preview history]
  G -->|ROI and transform| I[Device fit]
  G -->|sample textures| J[Local view or composite]
  G -->|export or GPU format pass| K[Encoder input surface]
  H --> L[Motion, detector, predictor]
  L -->|time, region, confidence| B
  H -->|compatible view| I
  I --> M[Shared compatible projection]
  M --> N[Each mind's own sequence]
  N --> O[Authorized experience and learning]
  K --> P[WebRTC encoded layers]
  J -->|only if published| K
  O -->|measured value| C
```

The graph describes independent consumers. A slow encoder never holds up live perception. A resident watching a local avatar can sample the renderer's surface without sending it through WebRTC. A room grid can be composed at display size without making every resident ingest the grid.

### What each endpoint asks for

| Endpoint | Smallest useful input | Expensive work only on demand |
|---|---|---|
| Camera, screen share, factory sensor | Publication, available layers, timestamps, device and access grant | Subscribe to the lowest sufficient layer. Request a higher layer before an anticipated inspection. Unsubscribe idle sources. |
| Avatar, game, simulated POV | Pose, camera transform, viewport, visibility, deadline | Cull before drawing. Render directly into a leased target sized for the largest compatible current request. Skip unused views. Retain the previous complete image for a static pose where allowed. |
| Local display, grid, mirror | Texture handle and normalized source rectangle | Sample directly into the visible viewport. Render one composite only when a consumer requests one. Avoid a separate crop texture when UV coordinates suffice. |
| Peripheral observer | Y plane, recent timestamps and change events | Start near 256 on the long edge and 3 fps when requested. Preserve aspect ratio, avoid upscaling. Skip, slow or accelerate per demand. No automatic allocation of a full-color history. |
| Motion, flow, segmentation, YOLO, future JEPA | Smallest supported plane, tiles, pair or temporal window | Share pyramids and feature maps where definitions match. Include both source identities for flow. Carry the transform back to source coordinates. A detector may require color. |
| Resident multimodal input | Recent ordered view descriptors alongside chat, audio and activity | Automatically deliver a model-compatible view. Preserve color when required. A Y-only watcher cannot replace model input. No forced response, tool call or fabricated speech. |
| Deliberate look, evidence, visual comparison | Capture identity, normalized ROI, size, fidelity and time tolerance | Fit just the requested area with the filter halo. An exact old frame needs an existing lease or retained original. A later high-resolution stream cannot restore it. |
| Screenshot, attachment, document, browser | Surface, encoded source reference or page region | Ask the origin for the requested viewport, render scale or decode region first. Keep original encoded bytes once. Use a file only for an actual file consumer. |
| Projector and inference | Compatible fit and leased device rows | Coalesce identical in-flight work. Share only immutable results independent of private weights and sequence state. Keep model-specific dimensions, patch order, positions and time alignment exact. |
| Recall, embeddings, learning and dreams | Evidence references, observed rows or allowed replay material | Retain only selected evidence under its own policy. Record exact preprocessing and model basis. Train on the observation actually used. A digest alone cannot reproduce pixels. |
| Speech, spatial audio and listening | Timestamped sample spans per speaker and channel | Share capture, resample once per compatible format, mix per listener only when needed. Keep ordered speech and explicit gaps. Never apply latest-frame dropping to audio. |
| Remote viewers and recorders | Compatible encoded stream, timestamps, codec and layer | Reuse an existing encoded layer where permitted. Packetize and protect per session. Encode again only for a different output contract. |
| External API, file export, cross-grid worker | Smallest authorized representation the receiver can consume | Reduce and redact at source before transfer. A different machine receives bounded bytes or an authorized reference. It cannot dereference a local pointer. |

### One frame, many requested forms

1. **Describe.** Carry publication, generation, sequence, capture clock, source size, plane format, stride, color range, chroma siting, orientation, device and readiness. Carry subscriber, activity and permission revision separately. No image bytes in events.
2. **Negotiate.** Each mind offers acceptable sizes, cadence, history, latency and quality. SAGE groups compatible requests by source and actual deadlines. A single crop at 30 fps and a full preview at 3 fps do not imply full-resolution color at 30 fps. Choose each due view independently.
3. **Reduce before transfer.** Prefer sender-side layer selection, then producer-side crop, rotation, mirroring, scaling and plane selection. Compose transforms before sampling. Convert normalized display coordinates to source pixels once, account for chroma alignment and filter support, and preserve the inverse map. Use a small source layer or mip for large reductions when fidelity permits. Never inspect every pixel with the CPU to decide whether inspection is worth doing.
4. **Borrow or render directly.** A view can be a subresource and transform over an existing allocation. When new pixels are necessary, write the final destination directly. Fuse passes only if sampling, color and model accuracy hold. Bound intermediate rows for separable filters and charge them through the same cache. A render pass producing the requested output is necessary work. A CPU raster, staging image or full-size texture created solely for transport is avoidable work.
5. **Coalesce.** Key a derived form by capture identities, effective rectangle, transform, size, plane set, color, filter, precision, redaction and algorithm revision. Add model, preprocessing, projector and any relevant adapter revisions for tensors. Reuse the producer completion signal for concurrent requests. Hold declarative interests without pinning frames. Recheck access before delivery, even on a cache hit.
6. **Retire.** The cache owns or accounts for each physical allocation once. Readers borrow it. The final reader and the last GPU or encoder completion release it. An Arc protects CPU lifetime only. A revoked request immediately loses delivery rights. A late release for an old generation cannot free a new frame.

### First Rust slice

The [GPU example](../../core/continuum-frame-graph/examples/edges/main.rs) feeds two synthetic luminance textures across a seam through a Gaussian convolution and Sobel edge detection. Three readers share two filter dispatches. Only four output samples return to the CPU for verification. Camera import and resident delivery require separate integration tests.

[continuum-frame-graph](../../core/continuum-frame-graph/src/lib.rs) resolves one capture for a set of already authorized, due readers. Each caller supplies a typed view and a chain of deterministic filters. Readers share the same resolved pixel crop and common filter prefix. Each branch receives a batch-local port. The dependency order permits a backend to fuse compatible steps without materializing intermediate images. An empty list schedules no image work. The planner owns reusable descriptor storage only. The existing frame crate supplies rotation, normalized crop geometry and aspect-preserving scale. Cadence, permissions, device choice, leases and GPU fences stay with their current owners.

This slice runs in isolation. The camera and avatar callers still use the paths in the first two diagrams. The next integration point is upstream of bridge file creation and renderer slot allocation. Keep the demand alive independently of the first delivered frame so a resident does not have to ask for sight.

### Device adapters

Use the source → operation → sink composition familiar from [GPUImage3](https://github.com/BradLarson/GPUImage3). Its implementation is Swift and Metal. Keep the contract in Rust, extend the existing block and pass owners, and let each device implement import, compatible formats, kernels, export and completion. Never create a camera-specific allocator or placement daemon.

| Boundary | Preferred handoff | Proof required |
|---|---|---|
| Same process and device | Borrowed texture, plane, buffer range or tensor view with a lease and fence | Same allocation identity through every alias. No bulk copy or queue-wide synchronization. |
| Windows renderer, CUDA and WebRTC bridge | Negotiate the same physical adapter and compatible exportable texture or shared heap, with a shared fence. Have the encoder consume that surface or a GPU-written NV12 target. | Verify graphics API, plane layout, external-memory import and actual encoder acceptance. The current RGBA bridge interface cannot do this. |
| Apple Metal and WebRTC | Retain the native pixel buffer, expose plane textures, render or convert into an IOSurface-backed encoder target, and wrap it for the native source. | Verify IOSurface sharing across the actual process boundary and release after encoder completion. A retained pointer alone works only inside its process. |
| Linux and Android | Negotiate DMA-BUF or hardware buffer handles, modifiers, planes and fences when supported. | Probe the actual decoder, graphics device, driver and codec. No claim of support from API names alone. |
| Host-only producer, different GPU or unsupported import | Request a smaller source first. SAGE may explicitly choose a bounded reduced transfer, a compatible source-side operation, or relocate the consumer. | Record reason, bytes and time. A host pointer mapped into CUDA can cause PCIe traffic on each read. A required native view cannot be silently downgraded. |

## Size the working set from demand

A publication with no readers needs a descriptor, with no dedicated preview, detail or encoder pool. With a preview reader, grant the accepted preview history and any required decoder surfaces. Add a color view only when a model, user or output needs one. Acquire just before use. A publisher's advertised maximum is a capability, not a reservation. Grow on an accepted change. Account for overlap during resize until old fences retire.

| Example payload | Bytes | Consequence |
|---|---:|---|
| 256 × 144 Y8 at 3 fps | 110,592/s | 32 slots use 1.125 MiB for one 16:9 camera. Four such cameras use 4.5 MiB total, even for multiple identical authorized subscribers. |
| 256 × 256 Y8 at 3 fps | 196,608/s | 32 slots use 2 MiB for a square source. |
| 1920 × 1080 I420 | 3,110,400/frame | Three tightly packed slots use 8.90 MiB before alignment. One copy per second is still unnecessary for preview alone. |
| 1920 × 1080 RGBA at 30 fps | 248,832,000/s | One traversal costs 237.3 MiB/s of payload per avatar. This is an illustrative size, not the measured render size. |
| 640 × 360 RGBA at 30 fps | 27,648,000/s | Even this smaller example moves 26.4 MiB/s per raw output before any further conversion or copies. |

These are payload calculations. Keep allocated capacity, committed physical memory, mapped address ranges, pinned pages, GPU-local reads, DMA, host copies and encoded network traffic in separate columns. Measure actual strides and alignment, codec reference surfaces, temporary storage, tensor rows and overlapping generations. Do not add alias sizes to physical residency.

**Reclaim by value.** Evict unused scratch and reproducible cold forms first. Let each component offer fewer history slots, a smaller view or lower cadence where acceptable. Preserve precise evidence leases, active identity and required multimodal service. A detector can keep small historical features without pinning every source. Do not let a tiny long-lived crop pin a whole decoder pool when a compact derivative is cheaper. Price the lifetime of the parent too.

**Choose the route with feedback.** Compare marginal work and completion time, including queueing, synchronization, transfers, kernel time, future reuse and displaced KV. Measure per device and layout. A warm compatible form costs only the incremental lease. Treat missing measurements as unknown. A prediction may prewarm a compatible form within the shared plan. No consumer may independently reserve the same capacity.

## Validation and migration

The 5090 observation covers one incoming track, two residents and 900 seconds from 22:12:46.494 UTC on 29 December. Integration branch `codex/sight1757`, source `bca21db582bbbc2e2c756504d319e9fc7bd83aad` plus runtime patch `5D6D729EE6C226D5C50BA6DD6406634AAF00E1427CF4C0F4723A80C47611A2DD`, build time 21:51:31 UTC, executable SHA-256 `ED89B62F8C91C49503910C728C305A1352D730837022A8E76FA94C486800D5D7`.

The bridge announced 232 × 184 with strides 232, 116, 116 and three slots of 257,600 bytes each. The payload is 64,032 bytes per frame. The three-slot mapping reserved 772,800 bytes, about four times the payload of three such frames. This does not establish physical residency or copy bandwidth. There were 782 notices and five native projections consumed. Projection took 235,902 µs in total. Projection completion to consumption took 5.248–56.095 seconds. The 3.27 TB of incoming KV belongs to sequence switches across the engine. No camera throughput or avatar benchmark follows from that number.

| Slice | Exercise | Required result before replacing the old caller |
|---|---|---|
| 1. Demand and accounting | Start idle, add one preview, then another viewer, request a detail view, revoke it and disconnect. Alternate source layouts. | Zero full-color slots or full-frame host copies solely for preview. One shared derivative for equal requests. Count layout rebuilds, retained scratch, peak bytes and late releases. |
| 2. Native ingress | Compare a decoder-owned view with direct decode into cache-owned memory. Exercise both color and luma on rotated, padded and odd crops. | Import the real producer surface or reduce at origin. Confirm identities, fences, pixel parity, bounded working set and zero stale delivery. No raw pointer in IPC. |
| 3. Avatar egress | Render a moving pose to two local observers and one real remote WebRTC subscriber. Then hide the avatar, resize and reconnect. | Verify decoded motion and timestamps remotely. Trace renderer allocation to encoder input. Zero full-frame CPU readbacks, RGBA IPC and CPU color loops on the native route. Remove the displaced raw pump and duplicate conversion caller. |
| 4. Perception and learning | Change blinded images under identical text. Repeat and shuffle frames, include silent activity, natural conversation, concurrent learning and a restart. | Verify acquisition, exact fitted view, consumed rows and applied genes independently. Measure frame age and abstention. Separately show a committed update and transfer to unseen work after restart. |
| 5. Scale and contention | Repeat matched 15-minute windows with one, four and many views, mixed priorities, duplicate viewers, two devices and pressure. | Compare end-to-end latency, p95 service gap, stalls, useful output, visual accuracy, audio gaps, memory high-water marks and transfer bytes. Investigate regressions before promotion. |

Every trace connects source, generation, sequence, requested view, physical allocation, parent, device, completion, reader and release. Count any unavoidable copy once at its actual boundary. A moved vector, a GPU shader, a low allocation count or a successful call alone cannot prove zero-copy transport.
