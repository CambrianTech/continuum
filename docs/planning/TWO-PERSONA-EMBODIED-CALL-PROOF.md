# Two-persona embodied call proof

Owner: Astra, with Fable reviewing, Cormac owning voice/packaging and IntelMac
coverage, and BIGGIEDESK owning Windows installation. Updated 2026-10-04.
Acceptance card: 42656796-6999-4ecf-9576-96576d039175.
This polishes existing call, mind, grid and avatar paths. It does not create a
second conferencing stack. Read with MULTIMODAL-STREAMING-MIND-COMPLETION.md and
the reviewed voice-model plan PR4697; the older voice ladder is historical.

The beta demonstration is two persistent personas meeting, listening, speaking
with their own genome voices, looking at one another's rendered bodies, and
recovering when a node leaves. An outside agent observes the actual delivered
media and public behavior. A transcript, process ping or successful transport
fixture is insufficient.

## Current gaps and ownership

| Gap | Existing work that closes it | Delivery evidence still owed |
|---|---|---|
| Kimi project continuity | Slice2 card74ec9613; PR4700 af6864014; Astra/Fable | Kimi's own fresh tests, revised artifact and independent review, then installed reclaim/move preserving that work |
| Incremental native generation | PR4648/4701; Astra | Common-chat template/parser and scheduler constraints; authenticated remote cancel; lossless media backpressure; installed real model stream |
| Learned local voice | Cormac card3f44bd80; voice plan card7ffa5e12/PR4697 | Provisioned Qwen3-TTS candidate, declared capabilities, genome LoRA identity, uniqueness and latency; approved model choice is not a loaded artifact |
| Remove cloud speech dependency | Cormac cardab567967 | Supported installation and no cloud request; compatibility speech does not prove native model speech |
| Call consumer, native hearing, lips and observer | Acceptance card42656796; Astra, existing live/mind owners | Stages below; no inferred audio capability from the current Qwen3.8-27B binding |

The local catalog last captured51 llama-server models and no declared audio/speech
capability. Preserve each persona's existing cognition binding. Any genome voice
expert is an explicit model/gene binding through existing genome and grid owners;
it cannot silently replace the cognition model or count text-to-speech plus
transcription as native hearing. Unsupported combinations fail visibly.

## Stages and receipts

These are proposed beta targets for review, not measured performance claims.
Baseline and compare the same model/artifacts, context, resolution and workload.
Report both cold and warm turns and outliers; cache hits cannot conceal cold cost.

| Stage | Reused seams and execution node | Receipt and acceptance target | README promise proved |
|---|---|---|---|
| 0. Parallel product peer and capability baseline | Kimi Slice2, work submission/review, grid placement;5090 cognition, M5 capability check, IntelMac observer | Kimi authors useful code, tests it, incorporates independent review and submits the actual bytes. Record serving revision, model/gene hashes, capabilities, CPU/RSS/GPU/swap and available capacity. No native audio claim until actual input/output is observed. | Persistent citizen/tools; independent product work |
| 1. One speaker reaches one listener | Native model adapters and generation events; call_server begin_persona_generation/push_persona_generation/finish_persona_generation; mixer and NativePlaybackLease. M5 Metal first where the required artifact is actually supported;5090 second | Twenty alternating turns of real audio at the receiving model input and real model speech at receiver playout. Preserve request/phase/sequence/model/gene identity. Proposed warm TTFA p95<=2s, no underruns during speech and no hidden batch replay. Cold TTFA reported separately. If unsupported on M5, record refusal and run capable5090 path; do not claim Metal acceptance. | Voice/video client table: delivered local voices |
| 2. Interrupt, cancel and continue | Existing RequestBoundary, request guard, playback lease, admission and grid cancellation; same nodes | Ten controlled mid-utterance interruptions plus disconnect/rejoin. Proposed stop-audible p95<=200ms after local cancellation; network contribution separately measured. No stale generation resumes, no duplicate turns or persona/UI replay, final PCM drains on success, failed call names its gap. Identity, memory and activity survive reconnect. | Same personas everywhere: continuity through interruption |
| 3. Rendered body and native vision | Existing Bevy avatar renderer, speech clips/visemes, adaptive idle cadence, GPU frame publishers and perception/observe. M5 render first,5090 render second; IntelMac low-resolution receiver | Two speaker tiles deliver>=24fps at declared480x360, proposed p95 absolute lip/audio offset<=80ms and capture-to-remote-display<=250ms. Each persona answers a changing visible gesture/object from actual video input, not room text. Existing envelope mouth motion is the first measured baseline; speech-token viseme mapping is a later refinement on this same stream. | README hero live-session image and P1 vision |
| 4. Outside observer and churn | Existing call subscription/media tracks, perception/observe, public live-state/typed probes and PumpTally summaries. IntelMac observer/floor; M5/5090 own heavy inference/render | Observer sees both delivered streams with proposed p95 extra observation lag<=500ms; records public transcript separately. Alternate one serving node off/on, preserve model/gene ownership and durable cursor, no duplicated side effects. Weak machine can remain a useful observer/tool peer without loading the large model. Ten-minute two-persona soak: no growing queue/RSS, no persistent CPU saturation attributable to idle avatar work. | Same personas everywhere; weak-node grid membership |
| 5. Scale the same contracts | Same render governor, pooled publishers, admission and grid owners; M5/5090 with IntelMac observer | Four-persona baseline then14 resident tiles with natural speaker scheduling. Speaker>=24fps; idle cadence reported separately. Compare process CPU/core-seconds, GPU load, frame copies/bytes, queue age, TTFA and p95/p99 latency against two-persona run. No mandatory14 concurrent model decodes or duplicated audio encodes. Reuse shared prefixes only when exact tokens/positions/model/LoRA match; persona-private branches remain isolated. | Client table and hero under multi-persona load |

Stage0 project review runs in parallel; Kimi is the product peer we call, and her
Slice2 review cycle does not gate stage1. Capability validation belongs to the call
itself. Native audio input and output, streaming rendering and observed call behavior may
advance independently. Passing an earlier stage never fabricates missing native
capabilities for the next stage. LiveKit/desktop integration follows demonstrated
persona-to-persona behavior; it does not block these substrate proofs.


## Run it again through one authored activity

Acceptance card42656796 must author purpose embodied-call/proof in the existing
ExperienceRecipe catalogue, reusing RecipeStep and PipelineExecutor through
activity/spawn. This is a proposed purpose, not an installed command today.
One activity/spawn invocation supplies two stable persona IDs, observer identity,
stage, node preferences, workload seed, context, resolution, duration and a prior
receipt ID. The same recipe shape serves every stage; its version is in receipts.

The pipeline validates bindings/capabilities, opens the existing call, joins the
two personas, explicitly attaches the external observer, runs the declared turn/
interruption/churn scenario, collects phase summaries, and emits one ORM receipt
row with an artifact reference. Existing call/lease ownership must release observer,
call resources and temporary captures on success, cancellation or failed steps.
A stop-on-error pipeline alone is not a cleanup guarantee. No script daemon or
always-on listener. A rerun creates a new call/generation and isolated sample set;
it cannot replay last run's tool side effects or overwrite persona memory.

A regression is a diff of two receipt rows with identical recipe version and
declared workload/artifact controls; differing nodes, models or clock uncertainty
are shown, not folded into a speedup. The output includes metrics, cleanup result,
unsupported stages and the remaining gap. CI can exercise generic ownership/
receipt contracts once; actual Metal/CUDA adapters and delivered media still
require their real node receipts.

First provisioning candidate follows reviewed PR4697: Qwen3-TTS1.7B Base Q4_K_M
plus its Q8 codec on M5 Metal, repeated on5090 CUDA, with separately base-bound
persona voice LoRAs. Cormac card3f44bd80 owns the actual files, hashes and
voice/selftest adapter proof before stage1. The0.6B tier requires forge conversion
according to that plan, so it is not assumed provisioned. Exact Base/codec filenames,
first capable node and completion milestone are requested from Cormac; no installed
file or delivery date is invented here. This is the remaining stage1 handoff,
alongside actual native hearing capability; genome voice output alone is not hearing.
## Hearing gene handoff

Fable reports the selected direction on card87f6544a: audio input is a sensory
projection grafted onto the existing Ornith-1.5 and Qwen3.8-27B bases. Preserve
those cognition bindings. A community bridge is the explicitly labelled bridged
floor; it is not proof of native hearing. Forge produces the per-base projection,
with later training in the Rust engine. Cormac owns the first real-speech bridge
measurement and the subsequent forge/training handoffs through existing owners.

At this handoff the M5 measurement is deferred: Fable reports zero free memory,
13/14GB swap and no Ornith9B artifact on disk. Select the M5 after capacity clears
or the5090 after BIGGIEDESK's installation window; record the actual node and
artifact hashes before loading. No measurement or completion date is claimed.
Stage1 still requires delivered real speech at the bound model input and output.

## Observation and measurement contract

The observer is explicitly invoked for a named call and stops after the run,
including failure. Reuse existing media subscriptions and perception providers;
no permanent debug listener, new background monitor or production test adapter.
A useful reusable regression belongs outside the runtime path and may run in CI.
Do not promise that this Codex session directly hears audio: available tools may
only expose frames or public text. Mark each receipt as actual audio/video
observation, transcript-only observation or another evaluator's report.

Trace public request/call/generation IDs through capture, encode, publish,
receive, decode, playback and display. Use monotonic elapsed time within a node;
cross-node latency requires measured clock offset and uncertainty, or a bounded
round-trip estimate. Report that uncertainty rather than subtracting unrelated
timestamps. Lip offset compares matching audio sample time and displayed mouth
pose from the same receiver timeline. Delivered fps counts displayed/received
frames, not renderer loop ticks. TTFA starts at explicit accepted input/turn
boundary and ends at receiver's first audible sample; report prefill and voice
generation separately where they are distinct bound experts.

Existing PumpTally aggregates frame counts/bytes/max latency once per interval:
do not flood cognition probes or the UI with a row per frame. Extend typed
existing probes for missing phase timing. Persist receipts and consumer bookmarks
through ORM only, with bounded retention. Public transcript and system facts are
available for diagnosis; private reasoning and hidden model content are not an
observer feed. Reconnect resumes each consumer's durable cursor; historical replay
must neither duplicate persona input nor re-execute a tool.

Each receipt names source and running revision, node, model and voice-gene hashes,
sampling/context parameters, call IDs, cold/warm classification, sample count,
p50/p95/p99, CPU/RSS/GPU/swap, drops/underruns, cleanup result and remaining gap.
Retain actual media where authorized with bounded storage; public transcript is
a separate artifact. End-user installations consume prebuilt artifacts. Check
deploy.claim/compiler ownership before any developer build; preserve active
serving, persona work and shared Cargo cache.

## Sharing a view across minds

When Kimi circles a failing check on a screen share, Sahar should see the mark
on the same line even at a different zoom. If the file has scrolled, show the
marked frame or explicitly track the line into a later frame. Never paste the
old rectangle onto whatever happens to be on screen now.

### Ownership and next validation steps

The first slice replaces the unbounded queue of sampled JPEGs with a node-owned
SAGE component. Each call and speaker has one pending view in a batch. Newer
frames supersede older pending frames for that pair. Audio and the display
track continue independently. The component reports offers and superseded
frames through the node bus. A delivery receipt ends at fan-out. The rest of
this section describes the next contracts to implement and test.

| Owner | Responsibility | Failure to test |
| --- | --- | --- |
| Call transport | Give each publication a typed view identity covering call, publisher, source kind, track and activation. Attach a monotonic sequence and capture time when available. Close it explicitly on mute, removal and disconnect. | Share a screen and a camera at once. Restart the camera while a crop is pending. A stale completion cannot replace the new view. |
| MediaFrame and SharedCompute | Own immutable native bytes and cache derived results. Use content identity for reusable work and view identity for who saw what and when. Enforce access before lookup and delivery. | Two authorized viewers request the same crop concurrently. Prove one computation and two handles. A late joiner cannot read a prior private frame. |
| Media projection | Describe the source geometry, crop, orientation, padding and destination. Map coordinates both ways. Use normalized regions. Convert to CropRect and DestSize at the image boundary. | Draw at half scale on a rotated crop and map back. Clip partial overlap. A mark outside the crop stays off screen. |
| SAGE perception components | Subscribe independently to views. Publish observations anchored to the source frame or time span, with author, revision, region, evidence, and optional confidence. Corrections reference earlier observations. | Two minds disagree about a region. Preserve both readings. A shared annotation reaches authorized viewers without exposing private reflections. |
| Native model backend | Own preprocessing, encoder and projector identity, and the layout of visual positions. Share only compatible results. An optional JEPA predictor may consume features or a supported MTP state and publish a forecast with a horizon. | Change an encoder adapter, crop or precision and verify invalidation. Score forecasts against later observations and a carry-forward control. |
| Resident lane and completion owner | Apply each mind's adapters, place native spans on her stream, retain private KV and bind the actual consumed spans to decisions and learning. | Swap images under identical text on two streams. Verify visual grounding, adapter isolation, interruption, restart and transfer to new work. |
| Voice and avatar | Accept independently timed speech, gaze and pose decisions from the resident. Return actual playback and displayed pose with the originating frame. | One resident points while listening. The other interrupts. Ensure perception continues and stale movement or audio cannot resume after leaving. |

A camera toggle changes the lifetime of a view. A zoom changes a projection.
Trying another model changes a consumer. None requires a new camera pipeline.
Cache decoded pixels only when reuse pays for their measured memory cost.
Record decode, transform, encode, projection and prefill counts separately,
including peak bytes during replacement and the age of the frame at use.
Compare one and four viewers of the same track against four distinct tracks.
A caption-only control cannot pass the direct-vision test.

### Let each mind choose where to look and listen

Kimi watches two cameras at different rates while listening to a microphone.
When a status indicator changes, she asks for its region on the frame that
caught her attention. Sahar can inspect the same evidence and ask for faster
updates without changing Kimi's view. A person can also share a different
microphone, camera and screen at the same time.

* **Source and demand.** One publication per track activation, one revocable
  subscription per authorized consumer. Carry source kind, track generation,
  activity, requested cadence, spatial region and fidelity as typed data.
  Audio expresses channel selection, time span and sample format separately.
  Preserve sample order and mark gaps. Never apply latest-frame replacement
  to audio. Let the existing placer combine compatible demands and report
  actual negotiated rates and costs. Release demand on cancellation or leave.
* **Observation and detail.** Separate inspection of a retained frame from a
  request for a future observation. Map the region back to normalized source coordinates and
  resolve the named retained frame. If evicted, report that fact. If the source
  lacks detail, request a new observation at higher fidelity and keep its new
  identity. Enlarging a thumbnail recovers no detail. Predictors can request
  a closer look through the same interface as a resident.
* **Evidence and reuse.** Pin only the selected region or frame while in use
  within the existing cache budget. Share a decoded surface, then compatible
  crops and representations, with independently paced readers. Preserve the
  transformation back to the source when a mind annotates a crop. Report
  observed rate, source age, missing samples and effective resolution to the
  requesting mind. Keep authorization separate from content deduplication.

Today the bridge samples at one frame per second, the ring can hold eight
entries per participant, and perception/look reads the newest source at
thumbnail or full fidelity. These are implementation limits. A passing test
must change the source between detection and inspection, recover the original
region or report eviction, and verify a later high-resolution view carries a
different time. Repeat with overlapping camera and screen publications,
concurrent microphone tracks, mute and rapid reactivation.

### A region has one address

Use a typed region anchored to a view activation and frame sequence. Coordinates
are finite fractions of the full, upright source. The top left is (0, 0) and
the bottom right is (1, 1). A rectangle includes its left and top edges and
excludes its right and bottom edges. Reject inverted, empty, out-of-range and
nonfinite input. A missing region is a separate request for the whole view.

A projection owns the transform and its inverse. Undo the display's padding,
mirror and rotation before mapping a point from a crop to the source.
For a crop with origin (x, y) and extent (w, h), a crop-local point (u, v)
maps to (x + u × w, y + v × h). Compose nested transforms before rounding.
A pointer in a letterbox bar has no source location. Preserve the original
region when clipping it for display. Pixel conversion happens once at the
boundary. Round lower edges down and upper edges up to cover the region.

For example, the center of the right half of an image is (0.75, 0.5).
The region from (0.5, 0.25) to (0.75, 0.5) selects 120 × 68 pixels on
a 480 × 270 preview and 960 × 540 on a 3840 × 2160 source. The annotation
retains its normalized edges even after the preview rounds a half pixel.
Changing cameras requires a new mapping. A screen coordinate alone does
not identify a location in another camera's view.

### Spend pixels where they help

A frame query specifies an authorized track activation, capture clock,
half-open time window, normalized region, minimum samples within that region
and the representation needed. Return a handle with actual timestamp,
sequence, geometry and fidelity. Distinguish an empty window, insufficient
detail and an unavailable clock. Check authorization again on delivery.
When multiple observations qualify, prefer the newest, breaking ties by
sequence. An exact-frame request must match the named observation.

For frequent change detection, sample a sparse grid directly from an available
luma plane using its row stride. Reuse caller-owned output storage. Accept a
tile, a denser grid or full color as distinct demands. A change in hue can
leave luma unchanged and a sparse grid can miss movement between samples.
Measure missed changes and false alarms against full frames, including
color-only indicators, before relying on this signal. It cannot suppress a
resident's explicit request. Using decoded Y avoids RGB conversion and JPEG
work when nobody needs them. It does not eliminate a required codec decode.

Keep observation identity even when two successive frames share bytes.
Recycle a surface only after its last consumer and device completion release
it. Account for the physical allocation once. A viewer releasing a handle
does not prove that memory was freed.

Carry a region's change evidence on SAGE with the source activation, both
frame sequences, elapsed capture time, normalized bounds, representation,
sample coverage and magnitude. Reuse the same evidence across subscribers.
Keep local peaks separate from averages. A small cursor, raised hand or
warning light can disappear in a room average. A resident may turn to look,
request a denser region, follow a moving object or keep listening. Combine
the evidence with speech and her own activity. A detector has no authority
to decide what she must ignore.

This follows CBAR_VideoFrame's reusable image derivatives and
CBAR_VideoThread's independently paced consumers. For example, an object
detector can publish a box, a segmenter can refine it into a mask, and a
predictor can anticipate where it moves. All three can refer to the same
observation. A predicted location remains a hypothesis until a later view
confirms it.

### Keep the view on the device

The current incoming bridge copies three I420 planes, converts them to RGB
on the CPU and JPEG-encodes a full frame before SAGE sees the sample. The
outgoing avatar renderer already has GPU conversion stages. Measure these
directions separately. Moving ingest onto a worker leaves the inbound copies
in place.

Build the next path from composable operations. Each operation declares the
planes, stride, geometry, color metadata and device it accepts, the result
it produces and its dependencies. Let the existing placer choose where the
graph runs. Let the existing completion owner release the backing surfaces.
Keep commands and intermediate buffers on the GPU. Encode dependent stages
together and let independent branches proceed as their inputs become ready.

* Import a decoded surface once where possible. For host I420, transfer only
  the planes and regions needed, coalescing overlapping requests. Account
  for padding and align chroma against the original frame, even on odd crops.
* Read Y directly for motion or shape. A reduction can feed both a Sobel
  convolution and a predictor. A consumer requesting color can fuse crop,
  conversion, scale and normalization into the encoder's input layout.
  Share compatible results across authorized consumers.
* Publish typed handles with readiness events. Return small observations
  such as peaks and their coordinates to the host when requested. Keep full
  tensors on the device. A slow subscriber cannot hold capture or make
  another subscriber wait for a readback.

Let a consumer request an intermediate result directly. Two requests for
edge orientation and motion may share the same luma pyramid. A gradient
stage can feed both a tracker and an edge map without either consumer
running the rest of a detector. Keep signed derivatives if a downstream
consumer needs direction. Magnitude alone loses it. Reuse the render target
or storage buffer through a lease until its final reader completes. Fuse
stages when a temporary has only one reader and measured cost favors fusion.
Test that a second reader shares the upstream dispatch, a late subscriber
cannot read recycled pixels and an unused branch issues no commands.

Check padded rows, odd origins, range and color matrix against an independent
reference. Compare the resident GPU path, host upload and current bridge on
identical frames. Record acquisition to usable observation, p95 response
during learning, input and output bytes, staging, peak allocation and misses.
A shader dispatch time alone cannot establish a faster call.

### Remember a moment and recognize a view

Kimi sees the same slide twice, first as a proposal and later as the decision.
The pixels may match exactly. The two moments have different speakers,
evidence and implications. Compute the visual features once and preserve
both occurrences.

1. Keep the observation tied to its authorized source, activation, sequence,
   capture interval and normalized region. Use MediaFrame and SharedCompute
   for reusable derivatives within the allowed sharing scope. A content hash
   identifies bytes. It cannot grant access or identify an occurrence.
2. Extend EngramOrigin with a typed media reference. Let the existing
   admission and memory owners retain each mind's selected experiences
   and their evidence. A rolling frame handle expires. Durable recall needs
   a separately authorized retained source or a record of what was observed
   with explicit evidence availability. Never pin the live ring for recall.
3. Use the existing embedding and recall lifecycle. Identify the feature
   space by encoder revision, active weights, preprocessing and output
   semantics. Compare vectors only in a compatible space. Spatial features
   retain the mapping to the source. Retrieve by exact reference for a
   known crop and by similarity for discovery. A brightness signature
   alone cannot establish what a region means.
4. Test the same slide in two rooms, a crop of one slide, and a similar
   slide from an inaccessible room. Revoke access during generation.
   Verify isolation of search, cached hits and delivery. After eviction and
   restart, confirm which evidence can be rebuilt, which has expired and
   which judgment the mind learned on new work.

## Kanban handoff

Finish current continuity repair/review while native binding and voice owners
continue their own scoped work. Acceptance card42656796 owns call/observer/lip
proofs; it does not absorb Cormac's voice or Fable's installer work. Start stage1
only with a declared, supported actual audio artifact, and stage3 with real vision
input. Fable reviews this plan and observable behavior; Cormac maps it to README
promises and supplies IntelMac floor evidence. Record before/after commits,
responsibility owner, migrated callers, deleted duplication, retained contracts
and installed result. No stage closes on instructions or green tests alone.

## Can they follow the same moment?

Exercise [the live conversation design](../architecture/SAGE-MEDIA.md#a-mind-in-a-live-conversation).
The scripted stimuli belong to the environment. Residents control their behavior.
Keep the transport exercises above distinct from voluntary participation. If no
resident chooses to speak, a playback test can still validate the device path.
Leave live speech latency unmeasured in that run.

### Validate the owners before a call

Use the existing component test bus and controllable event order. Advance source
sequences and presentation frames explicitly. No timing sleeps decide a pass.

| Inject | Required evidence |
|---|---|
| Two identical chat lines, one camera event, each order of arrival | The fitted request retains the addressed line by event ID, the image by observation ID and the right tools, activity and genes. Repeat after trimming and a tool result. A late frame belongs to a later decision. |
| Static capture during a slow visual walk, followed by motion | The available series advances, the number of waiting turns stays bounded, and completing the old walk leaves the newer reason to look intact. |
| An occupied activity, a silent call and a second viewer of the same source | Only the affected demand parks. Prove independent progress and a single compatible native derivative. Release the capacity owner and verify one resumption. |
| Two overlapping speakers, delayed video, a missing span and a reconnect | Both hearing cursors advance independently. The gap survives. No word or gesture is joined across an opening change. |
| A target changes tile, leaves and is replaced under the same display name | Trace the gaze target through the old layout to the original publication. Presentation never follows the replacement. |
| Yield during synthesis, then deliver a late chunk and a simultaneous head turn | The old utterance and its mouth cues end at the same playout boundary. The head turn and incoming hearing continue. |
| A false prediction or a revoked view during projection | No predicted frame masquerades as captured evidence. No late delivery, stale pose or leaked lease. |
| A deliberate pass, then restart. Repeat with a gate refusal or a fault | Only items actually delivered and passed over stay settled. A refused draft leaves its evidence pending. |
| Chat, picture, tool result, newer picture | With room to fit, the new request preserves the served prefix byte for byte. Under pressure older optional views yield before the latest view and the question remains. |
| Close a private view after delivery, switch activities and inspect retention | No new delivery. Existing rows, captures and journal entries keep their visibility. No disclosure to the other audience or training without consent. |

### Observe a real call

Run two residents with a third observer at the receiving end. Share an authorized
screen and an avatar camera. Change anonymous images with identical chat and no
filename cues. Repeat with a silent source. Present a gesture in forward and
reverse order with the same final frame. Shuffle timing independently of speech
and include an unchanged control. Record whether each resident follows an event
with a look, a sharper crop, a tool action or a voluntary remark. Record no
observable action separately. Never count a scheduled sample as chosen attention.

Compare matched 15-minute windows on each device. Change one variable at a time.
First hold cadence fixed and test short sides of 256, 480 and 720 pixels where
the source permits. Then hold geometry fixed and test 0.5, 1, 2 and 5 samples/s
where available. These are experimental points. Record actual dimensions and
cadence at capture, selection and model consumption. Compare the newest frame
alone with an ordered recent series at equal visual token cost. Repeat under
concurrent learning and with a second activity. Record the build SHA, branch,
build time, artifact digest, model, projector and active adapter revisions.

* **Delivery.** Join capture, grant, acquisition, projection and consumed rows
  by source generation, sequence, viewer and request. Trace the other avatar's
  presented frame through the receiver's camera path. Sender render alone proves
  only local output.
* **Responsiveness.** Measure capture to available view, decision to displayed
  gaze, speech choice to first audible sample, interruption to last old sample,
  audio to lip skew and longest service gap per channel. Separate time spent
  deciding from time spent waiting. Report sample counts, median, p95, worst,
  lost spans and clock uncertainty. Unknown stays unknown.
* **Cost.** Record peak simultaneous memory, bytes copied by tier, repeated
  projections, visual tokens, engine time and cache reuse. Include transitions
  and outliers. Reject extra work that degrades the other participant's service
  without a measured benefit.
* **Understanding and learning.** Use an independently verifiable action or
  outcome for semantic credit. Compare unseen examples after restart with the
  frozen adapter under identical retrieval access. Keep exposure, consumption,
  attention, correct action and retained learning as distinct findings.
