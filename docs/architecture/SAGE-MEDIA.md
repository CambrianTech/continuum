# Shared media for independent activities

[System map](SAGE-SYSTEM-MAP.md) · [Native frame transport](NATIVE-FRAME-TRANSPORT.md) · [Endpoint maps and memory costs](SAGE-MEDIA-ENDPOINTS.md)

The native frame transport contract governs physical frames, leases, memory and derivatives wherever the documents overlap. This proposal governs activity subscriptions, independent attention and cross-channel timing.

**Source scope.** Canary 23334f2855 exposes LumaRings::edge and since for tracking every available sample. Cormac owns silent change events on those interfaces (8b4c86eb). The source checks below describe the 5090 integration tree, build 2349 with local changes. LumaWatch, CameraSelection::select and Burst::with_camera are integration-only here. LumaWatch may skip samples for a slower viewer. The detector needs its own continuous cursor.

Codex owns per-speaker sample identity and timing through HumanAudioChunk on AIRC card 4574798b-4d26-4be3-8872-306e5f945be5. Test overlapping speakers, dropped intervals and a reconnect while another stream continues.

A camera sees a part fall from a conveyor. Kimi is watching the line and attending a meeting. Aiko asks for the last frame before the fall. A detector wants luminance only. The meeting loses permission while a crop is still on the GPU. Kimi must still hear the next sentence, the line can keep watching, and the late crop must never enter the meeting.

## Two decisions and one lifetime

**The persona decides what is useful.** Each activity lists channels it may use. A mind part subscribes to some of them and states what it needs. The persona combines the acceptable choices across activities. Only she can authorize a lower fidelity answer to a need. An exact observation and a live glance mean different things.

**SAGE decides how to provide it.** The existing placer compares feasible ways of meeting those choices. The lane prices uninterrupted work against the earliest service needed by another consumer. Count the real cost of a shared view, including how much longer it must stay resident, transfer time, scratch, projector rows and a possible context rebuild. A prediction can warm a form. It cannot grant access, force a mind to look or displace required identity.

**The cache owns the bytes until completion.** A subscription is a small description. Only a live read acquires a lease. Withdrawal immediately ends permission to deliver. Releasing memory waits for the last reader and the last device operation. A slow reader may lose its own opportunity without blocking capture or the other readers.

## Compose the existing owners

| Owner | Responsibility | What a new consumer supplies |
|---|---|---|
| Activity and audience | Resolve permitted sources, advance permission revisions, publish changes | Which activities it serves |
| Component and MindPart | Independent intake, provenance, worker, presence and rest | Events of interest, choice of view and behavior on a gap |
| Publication and Opening | Track a source across reconnects and identify each capture | Native plane or sample layout and producer completion signal |
| Block and placement | Charge an allocation once, share in-flight work, reclaim unused forms | Derivation identity, inputs, supported devices and fidelity constraints |
| Device pass | Apply the common fit plan on the chosen device | Kernel and device memory binding |
| Lane and completion | Price bounded units, retire completed work and publish actual cost | Where an operation can yield safely |
| Workspace and genome | Bind accepted evidence to its original activity and actual applied genes | Which evidence informed a decision and which outcome followed |

Do not use an activity ID as a physical allocation key. Do not use a shared allocation as proof of authority. Two offers can refer to the same camera only when they resolve to the same trusted publication and both pass their own access checks. A redacted output cannot satisfy an unredacted request or vice versa.

## What travels on the bus

* Publication identity, opening generation, capture sequence, source clock and timestamp, with the engine frame and local arrival time. Identity survives timestamp collisions. Cross-device synchronization carries uncertainty.
* A separate subscriber identity including persona, activity, permission revision, request and originating stimulus. Recheck the grant at delivery, including downstream captions, detections, model inputs and cached projections.
* A view description including time window, cadence, normalized region in display orientation, size, planes and any required transform. Only compatible sources, pixel geometry, color and model preprocessing may share a derived result. Optical flow names both frames. Projected rows also name encoder and projector revisions.
* A handle to an immutable form. Events never carry expanded pixels, audio arrays or tensor rows. A network boundary can encode a form if necessary. A local consumer uses the native representation supported by its device.

## One subscription mechanism, different delivery rules

| Request | If the reader falls behind |
|---|---|
| Peripheral vision | Go directly to the newest permissible capture at the current cadence. |
| Exact evidence | Bind the requested capture. If it expired, say which interval is unavailable. Never use a newer frame silently. |
| Speech | Deliver ordered sample spans per speaker. Surface a lost interval before resuming so recognition cannot join unrelated words. |
| Motion or segmentation | Preserve frame identities and spatial transforms. Invalidate temporal results after a discontinuity. |
| Multimodal reasoning | Join selected observations by event and bounded time alignment. A slow modality cannot freeze the others. |

The continuous path can produce motion events and low-resolution views without consuming LLM context. A mind can request a sharper crop from history. Only its selected evidence enters the fitted request. Reusing the same tensor does not share memory of the conversation, tools or judgments.

## Source checks before implementation

* continuum-live/src/media/perception_buffer.rs already bypasses derivative warming for native planes. Observation carries a publication opening. In luma_ring.rs, LumaWatch::next takes a new cadence per read and skips stale frames. Only tests calling watch_luma were found in this checkout.
* CameraSelection::select and Burst::with_camera need a production caller. The current stimulus_camera check binds a view to the last non-self speech turn. A detector event without speech needs its own typed originating event and fitted placement. Do not synthesize a user utterance.
* continuum-live/src/live/transport/bridge_client/reader_loop.rs forwards HumanAudioChunk with call, user and samples. It loses sequence and timing at this boundary. continuum-core/src/ipc/start_server/live_call.rs has one receiver awaiting each dispatch. A saturated try_send drops the incoming chunk. Measure per-speaker queue age and gaps before attributing a live delay.
* The shared fitting plan and CUDA texture path differ in when color is clipped. Validate the eleven existing reference cases and saturated chroma before sharing normalized outputs.

## First whole-system test

One real source, two independently authorized activities, two minds. Subscribe at different cadences, request the same crop twice, then request an exact earlier frame. Delay one consumer. Revoke just the meeting during device work, reopen the track with the same name, and inject speech while a lesson runs. Repeat with the detector as the only stimulus. Compare against a single-viewer run and against the workload without learning.

Pass only with one production of each compatible requested form, no delivery after revocation, no cross-generation substitution, no unreported audio gap, continued independent service, verified delivery of distinct pictures with unchanged text, intact genomes and eventual reclamation. Record per-stage time, peak simultaneous bytes, physical copies, missed deadlines, quality, abstentions and committed learning in matched 15-minute windows. Test comprehension separately when there is an independently checkable outcome. Silence is valid. Use the frozen post-restart arm separately to test transfer.

## The call grid is a view

A resident in a call and a simulation can have two body cameras, remote feeds, a shared screen, several audio tracks and independent pose, expression, voice and video outputs. Each activity publishes changes to its authorized inputs and outputs. A source arriving, leaving, changing format or reopening creates a timestamped revision. Identity includes the activity binding and source generation. Keep the physical cache key separate so authorized consumers can share work.

A composite stores the layout revision, tile transforms, z order and the actual source sample each tile presented. A gaze point on an old grid resolves against that revision. Map normalized coordinates through the visible tile and its crop, excluding letterboxing. Split a region spanning tiles by visible coverage. Request the original samples directly, increasing resolution only where asked. Never substitute the new occupant of the same square. Render a composite only for a consumer that needs its pixels.

Audio spans carry sample ranges and clock mappings. A mix retains track contributions. A mouth pose and its audio share presentation time even when they finish out of order. An animation target or microphone can disappear without invalidating unrelated channels. Synchronization is local to the consumer that needs a pair. The detector, speaker, listener and avatar never wait for every tile to be ready. A predictor may propose a gaze, zoom or warm request. The persona chooses, and SAGE prices the incremental resources once.

Validate a nine-tile call while two people trade positions, one leaves and returns, a detector fires in silence and a second activity uses the same physical camera. Delay one projector, revoke one viewer, and verify the original tile source, continued audio, pose timing, independent authorization and one production per compatible form. Include a silent mind that never speaks.

## A mind in a live conversation

Design for implementation. Follow [SAGE](SAGE.md), the [focus contract](FOCUS-CONTRACT.md)
and the ownership rules above. The [embodied call proof](../planning/TWO-PERSONA-EMBODIED-CALL-PROOF.md)
defines the live experiment.

Someone on a call says “that changed” while pointing at a chart. Kimi may turn to the
speaker, follow the gesture to the shared screen, inspect what changed, then keep
listening. Another resident may stay focused on the chart. The person pointing might
be an animated teammate. Her rendered video reaches other minds through the same
camera path as a human participant. Nobody needs to send a chat message to start
seeing, and nobody owes a reply.

### What runs together

Use the existing mind bus and component workers. Keep each consumer's cursor and
history independent. An engine frame orders local decisions. Source times locate
the observed moment. A decision records the revisions it actually read, including
which channels had a gap or no observation yet. There is no meeting-wide barrier.

| Owner | Reads | Publishes or changes |
|---|---|---|
| Activity and channel chooser | Live publications, grants, the mind's choices | Openings per activity. Sample permitted live views on join. Each mind chooses which voices to open. Price active listeners and share compatible audio work. A close supersedes prior demand. |
| Sight and ears | Openings, native frame histories, ordered spans per speaker | Latest accessible views and ordered hearing with gaps. Continue during recall, speech, decoding and learning. |
| Mind parts on the persona bus | Observations, conversation, predictions, ongoing commitments and outcomes | Proposals to orient, sample, recall, rehearse, speak or act. Each names its evidence and uncertainty. |
| Persona attention and focus | Proposals, resource quotes and current intentions across activities | Independent choices of where to look, what to bring into thought and what to express. A look need not become public gaze. |
| Workspace and deliberation | A cause and the evidence selected for this activity | One fitted request with her stream, genome, recalled material and available tools. A tool result can prompt another look. |
| Voice and body consumers | Her selected actions, the current scene and actual playout | Audible samples and presented poses, with completion, interruption or loss linked to the action. |
| SAGE resource owners | Acceptable forms, urgency, shared residency and measured costs | One placement decision for each physical demand, with actual service and release events. |

### A voice heard from another node

**Proposed (card 482b1292). The rule is Joel's, 2026-12-28:** "Voice is a stream same as video. Id you're sticking it in
json packets and promises it's a failure." "And it's part of video typically. ... If you're tokenizing it's dumb." An
earlier draft of this section put a voice on its own lane of numbered datagrams beside the call, with the sentence's text
on a second lane; it is withdrawn. Sound travels as a camera does.

**What exists (read at canary 793f33bb67).** In one call the SFU carries a participant's picture and sound as two tracks
on one timeline. The bridge forwards an AI participant's video into the camera ring (`livekit-bridge/src/agent.rs:546-551`,
`camera::forward`) and skips her audio (`agent.rs:537-539`, "Skipping non-human audio"). A person's audio is sent to
VAD and STT. On her own node a mind's voice is already a stream: PCM spans in a mapped ring (`media/voice_ring.rs`), no
JSON. But nothing outside tests reads those samples: `Listening` counts frames, `HeardVoice::told` makes a text line, and
`awareness_source.rs` puts that line in the listener's view. A voice never reaches a mind as sound (Cormac's read,
15:36Z).

**The shape.**

| | Picture | Sound |
|---|---|---|
| In the call | the participant's video track | the same participant's audio track, same timeline |
| Into this node | `camera::forward` writes frames into the camera ring | a forwarder writes the track's PCM, with its capture time, into `Rings<Voice>`: the ring a local voice already writes |
| Opening | per track, keyed by call and track SID | its own `Opening`, so a camera restart never ends a voice and a mic works with no camera |
| To her | frames through the projector on the media-input seam | spans through the model's audio encoder on the same seam, where the served model takes audio (`mtmd` `support_audio`); a transcript only where it does not, typed as a transcript |

- The remote forwarder is the diff: one arm of `Forwarders::start` beside the camera's. No second transport, no wish
  protocol, no sentence fact, no samples in any event.
- A mind's own node never loops her voice back: her local `OwnVoice` ring is the one her neighbours read; the track from
  the SFU is for other nodes.
- Loss on the way is not visible in the ring. The call's receiver conceals it: libwebrtc 0.3.29's `AudioFrame` carries
  data, rate, channels and length and no mark of concealment (`audio_frame.rs:18-23`), so a lost packet arrives as made-up
  sound and the ring looks whole. A gap in the ring means only that our own reader fell behind. Nothing counts text
  against either.
- The words of a line said aloud stay in the room as they are.

**Memory and buffering (Joel, 2026-12-28: "Don't dumb this down especially memory and buffering").** The camera path is
the model; a person's microphone path today is the one not to copy.

| | Camera today (`livekit-bridge/src/camera.rs`) | A person's audio today (`agent.rs:605-630`) | A resident's voice, this design |
|---|---|---|---|
| Who owns the memory | the core grants the producer its block files (`BlockWant` / `GrantedFiles`); the producer "fills them, and makes none itself" | the bridge allocates a `Vec<u8>` for every 20 ms frame | the core grants the forwarder the voice ring's file, a region of the one block layer, budgeted where every other block is |
| What crosses the pipe | a frame header; pixels are already in shared memory | every sample, re-encoded byte by byte in a loop, as a payload | a span header (sequence, capture time); samples are already in the ring |
| Copies per span | the decoder's buffer into the granted plane, once | decoder to `Vec`, `Vec` to pipe, pipe to the core, the core to its consumer | the decoder's 20 ms buffer into the ring's next span, once (320 samples, 640 bytes at 16 kHz); `i16` is the ring's own format, so no per-sample work |
| Readers | map the same file; inference holds a slot by lease | the core's VAD and STT take their own copies | ears map the same pages. The audio encoder does not yet: at fork pin e1c3edb05 `mtmd_audio_stream_push` takes `const float *` and appends to its own vector (`mtmd.cpp:5738-5742`), and the ring is `i16` (`continuum-frame-block` `voice.rs:200`), so today that is one conversion and one copy per window on the CPU. Fork work first (Cormac, a sage PR): a push that borrows an `i16` span and converts once, straight into the encoder's own input |

- **One jitter buffer, the call's.** `NativeAudioStream` hands frames already ordered, concealed and resampled by the
  call's own receiver; the forwarder asks it for the ring's rate and channel count so nothing is resampled twice and no
  second queue sits between the track and the ring.
- **The ring is the buffer.** It keeps 2 s (100 spans of 20 ms, `own_voice.rs`: `SPANS_A_SECOND`, `KEPT`), which is what a
  reader may fall behind before it is told it missed some. A slow reader is told and jumps; it never makes the writer
  wait, and nothing queues behind it.
- **Nobody waits on a span.** The writer publishes the ring's head as state; a reader wakes on it, takes every span since
  its cursor in one pass (a window, not span by span), and the encoder is fed windows sized to its own hop, never a
  per-span call.
- **Nothing is made for a voice nobody has open.** No opening, no forwarder, no ring: the track is not subscribed.
- **The same change moves a person's microphone onto the ring**, so the copy-per-frame payload path is deleted rather
  than left beside the new one; VAD and STT become readers of the ring.

**Who.** Fable: the remote audio track into the ring, and the node's voice model (PROVISIONING-SYSTEM.md, "A node's voice
is a provisioned artifact"). Codex: the shared feed and the media-input seam. Cormac: ring to encoder on that seam, and
the removal of text-line hearing when sound works.

**The mixer (Joel, 2026-12-28: "it's so much like video but has to enter a mixer too. Hard. You don't hear your own
voice").** This is where sound stops being like a camera. Pictures stay apart: fourteen cameras are fourteen things to
look at. Sound sums: fourteen voices in a room are one thing to hear, and a model's audio encoder takes one stream.

| | Picture | Sound |
|---|---|---|
| What a listener takes | the cameras she chose, each its own frames | one mix of every voice she has open, minus her own |
| Cost as a call grows | per camera looked at | one encoder stream per listener, however many speak |
| Alignment | each frame alone | every voice placed on the call's timeline by capture time before it is summed |

- **To be measured against the alternative** (Cormac, 15:49Z): LFM3 and Gemma 4 rows do not depend on the listener, so
  one encoder per speaker could serve every listener with no mixer; she would then take each voice as its own rows, with
  speakers kept apart, at a context cost of the sum of all voices' time rather than the call's time once. The mix is
  the default because sound sums and her window is the scarce thing; a listener whose own span is silent takes the bus
  itself, so quiet listeners share one stream.
- **Mix-minus, computed once.** A call has one bus per 20 ms span: the sum of every voice on the timeline. A listener's
  mix is the bus minus her own span. One sum and one subtraction per listener: order N, not N squared, and each ring is
  read once. A listener who has only some voices open (a room with a few audio connections) gets the sum of those.
- **Her own voice never reaches her ear.** It is subtracted by identity (her own publication), not by level or by
  guessing. What she said she knows from having said it.
- **The mixer is a SAGE component per call**, running at the pace of the sound and only while someone is listening. It
  reads the voice rings by cursor and writes each listener's mix as spans in a ring of the same kind, so the encoder and
  ears read a mix exactly as they would read one voice. No new buffer type, no queue.
- **Who is speaking is a fact beside the mix, not in it.** A sum has no speakers. Each span of a mix carries which
  publications were above their own floor in it (the mouth already meters level per span), so a mind can know who she is
  hearing without a second model listening.
- **Loss and clocks.** A voice with no span for a slot adds nothing to that slot; the bus never waits for it. Remote
  tracks arrive on the call's timeline already; local rings carry capture time. Two nodes' clocks are reconciled by the
  call's timeline, never by arrival order.
- **Subtract before saturating.** The bus is an `i32` sum per sample frame; bus minus her own span is exact in `i32`; the
  result is clamped to the ring's `i16` once, at the write. A bus clipped first would hand a loud speaker a distorted
  echo of herself.
- **A mix is keyed by which voice is left out**, not by listener: `(call, minus: Option<Publication>)`, and the encoder
  on it by `(model, call, opening, minus)`. Everyone who is not speaking hears the same samples, the whole bus. With
  fourteen in a call and one speaking that is two mixes and two encoders, not fourteen. A mind who starts to speak takes
  her own from there on; when she may return to the shared one is a fact of the encoder (its state must hold nothing
  from before she fell silent), read per encoder, and until it is known she keeps her own for the call. Permits stay per
  viewer, and one who joins takes rows from her joining only.
- **A late voice.** A span not there when its slot is due is either waited for (delaying everyone) or left out (lost).
  The bound on lateness comes from the measured spread of arrival times on real calls, stated with that measurement; it
  is not chosen here.

**Validator for the mixer.** Three tones at different pitches on three rings: each listener's mix holds exactly the other
two (her own pitch absent to the noise floor); with one voice silent the bus does not stall; a voice arriving 40 ms
late lands in its capture slot, not the current one; per-span cost counted at 3, 7 and 14 voices. A voice at full scale beside two
quiet ones: the loud speaker's own mix holds the quiet two undistorted. Fourteen voices, one speaking: two mixes written.

**A mind hears only on a model that hears** (Joel, 2026-12-28: "Wire up multimodal models for what they're good at not
some hack"). No listener model beside her handing her text. The Qwen models our minds run on have no audio half (their
published configs and the M5's projector, read 2026-12-28), and rows from one model's audio encoder are readable only by
that model's own text half. Which model can be a mind that hears, sees, calls tools and fits each node is Cormac's
comparison; Joel decides any change of a mind's model. Speech out and the audio stream are exposed in `core/llama` by
Fable (`mtmd_gen_audio`, `mtmd_audio_stream`; neither is reachable from Rust today).

**Her voice is hers (Joel, 2026-12-28: "Our personalities for residents all have their own voice, ideally Lora too,
customized").** A voice is part of who a mind is, kept with her as her genes are, never a node default that every mind
on it shares.

- **Two parts, both hers.** A reference of her voice (a clip, with its words for models that clone more closely with
  them) that the speech model speaks in, and, where she has one, a voice adapter (a LoRA on the speech model) trained
  on her own speech. The engine seam takes both: `MtmdContext::voice_of(clip)` gives a `Voice` built once and held, and
  the adapter attaches through the one adapter owner the genome already uses, not a second loader.
- **One speech model on a node, many voices.** The weights load once; what changes between two minds' lines is the
  voice reference and the adapter set, as a mind's genes change between two turns. No model per mind.
- **It travels with her.** A mind leased to another node speaks there in the same voice: the reference and the adapter
  are fetched as her own artifacts, pinned and verified like any gene.
- **Until she has one** she is voiceless by type (`Speakers::have_a_voice`), never given another mind's voice or a
  stock one in her name.
- **Open, for Joel:** where a first voice comes from (designed by her, chosen from the model's own set, or made from a
  description), and what her adapter is trained on.

**Heard rows are embeddings, cached and shared as projected pictures are** (Joel, 2026-12-28: "if something hears you
need to think about the same cache concerns as video and images have, similar reuse ideally ... All ultimately
embeddings as everything is"). Proposed.

What an audio encoder gives is rows in the model's embedding space, the same kind of thing the projector gives for a
frame. They take the same form and the same owner:

| | Picture rows (today) | Heard rows |
|---|---|---|
| Form | `Projected`, beside `Generated`, `Tokens` and `Text` | the same form: rows, their span of time, the encoder's identity |
| Made | once per frame and layout | once per mix, stretch of time and state lineage (the join epoch, each voice's gain and configuration, and for an encoder whose rows depend on sampled tokens, those too), at the pace of the sound |
| Key | the frame's identity, the layout, the projector | the mix (the voices summed and those left out), the sample range on the node's media clock, the encoder, its stream epoch and the size of the pushes it was stepped after (measured on LFM3-Omni-2B, Intel Mac, 2026-12-28: the same samples in 1 s pushes and in 20 ms pushes give rows 0.6 pct apart, cause not established, so one fixed push size per encoder, catching up included) |
| Shared | every viewer of that frame at that layout takes the same rows | every listener of that mix takes the same rows; the sound is encoded once however many hear it |
| Hers | her permit, her cursor, her place in her own sequence | the same: permits per listener, rows from her joining only, and a cursor that moves only after her decode of those rows has landed |
| Kept | sealed under her key with her turn; a handle reopens it or says it is gone | the same chain; a stretch that left the cache reopens as an unheard interval, never as later sound |
| Lowered | to a smaller level by the one priced decision | to its words (the timed annotation of the level below: her own exact line for a resident, the shared recognizer's for a voice without words; typed as which) and then to a handle, oldest first, never the newest |

- **One cache owner.** Heard rows are blocks of the one block layer, placed and evicted by the placer that places
  picture rows and KV. No row cache beside it, and no encoder that holds rows of its own past the step that made them.
- **Reuse is across time too.** A mind who looks back at what was said takes the rows already made for that stretch;
  nothing is encoded twice. Rows already in her sequence are her KV and are never re-read (the FIFO law).
- **Her own voice.** She is not sent the sound of herself: her mix leaves her out, and what she said is already in her
  sequence as the line she spoke, which is exact where rows of her own sound would be a lossy second copy costing
  window. People do hear themselves, mostly to monitor delivery; if a mind should have that (was she cut off, did the
  line play out), it is a small fact beside her line (said whole, cut at this point), not her own audio encoded again.
  **Open, for Joel:** whether a mind should ever take her own sound, for example to hear how her voice came out.
- **What is shared and what is not.** Shared: the samples (rings), the mixes, the encoder weights, the rows of a mix.
  Never shared: a cursor, a permit, a sequence, or encoder state across a join or a change of who is left out.
- **First numbers** (Cormac, LFM3-Omni-2B on the Intel Mac's CPU, niced beside a serving core, 2026-12-28): 12.7 rows a
  second of sound, so a minute heard is about 760 rows of a window; 83 to 104 ms of encoding per second of sound.
- **Cost, still to be measured:** rows a second per encoder on each node's own model (so what a minute of talk costs a window), and the cache hit
  rate of heard rows at 3, 7 and 14 listeners on one call.

**Levels of hearing, as a camera has levels** (Joel, 2026-12-28: "audio transcription should run like yolo does for
video, always on for calls, but at the same time, they're receiving audio at low res? ... then introspect or choose
higher?"). Proposed; Codex's answer on the glance shape is pending.

| Level | What she gets | Made | Cost |
|---|---|---|---|
| Who and words | per voice: who is speaking, when, and the words | always on in a call, once per voice, read by everyone | a resident's own words are exact already (the line she spoke, with its sample range): no recognizer runs for her. A small streaming recognizer runs only for people and for voices that arrive without their words |
| The mix, where someone sounds | native rows of voiced windows of her mix, delivered to a mind whose model hears without her asking, each with a little sound before and after it so no word is clipped; a quiet stretch is a cue of its length; a loss is an explicit gap, and the encoder starts a new stream across it | at the pace of the sound, once per mix and lineage | 12.7 rows a second of speech on LFM3-Omni (measured); quiet free |
| A closer listen, by her choice | a stretch, or one voice alone, encoded at full detail | when she asks | a cold start of the encoder on that stretch, said as one |

- **Low res is fewer rows, not fewer bits.** Sample rate and bitrate do not change what her window pays; the encoder's
  row rate does. The exact saving is quiet. Pooling projected rows in time is not a level: it is tried only in a
  controlled test that reads back words, timing and prosody (Cormac, LFM3-Omni), and ships only if that passes.
- **The sound is kept as samples, for minutes.** 16 kHz mono `i16` is 32,000 bytes a second, 1.92 MB a minute; rows are
  about three times that (12.7 x 2048 floats a second on LFM3-Omni) plus the encoding. What is kept is each
  PUBLICATION's samples, budgeted as blocks of the block layer: a mix cannot give one speaker back, and any mix is a
  sum of what is kept. A closer listen, of the mix or of one voice, encodes the stretch asked for, and native rows are
  reused for as long as they are resident. The 2 s of today's
  ring is only a size. No compressed second form, and no full-rate rows made for listeners who did not ask.
- **The transcript is the detector, not the hearing.** It is what lets a mind who is busy elsewhere notice she was
  named, as a detection lets her notice a face; what she hears when she attends is the sound. On a node whose minds
  cannot hear it is all there is, and it is typed as a transcript.

**Source checks before code.**
1. Does the served model take audio? The M5's projector (`mmproj-Qwen4-35B-A3B-Q8_0.gguf`) names a vision encoder and no
   audio key in the first 4 MB of its header (strings scan, 2026-12-28); `support_audio` at load is the answer.
2. The sample rate and channel count the track delivers against the ring's geometry (16 kHz, 20 ms spans): resampled
   once, at the forwarder, on the audio thread.
3. Which node writes the ring when both minds are on one node and in a call: the local `OwnVoice` only (by test).

**Validator.** Counted, not asserted: allocations and bytes copied per span on the forwarder (target: zero allocations, 640 bytes once), and bytes on the pipe per span (a header). Two bridges in loopback on one machine: a PCM tone published as one participant's audio track arrives in
the other side's `Rings<Voice>` with the same samples and a monotonic capture time; with the publisher's camera stopped
and restarted mid-tone the voice ring's opening does not change. **Live receipt:** two residents on two nodes, no person
present; one speaks, the other's ring holds her samples.

### Seeing while thinking

Use three independent rates. Capture follows the source. Each mind asks for a
sampling cadence and a recent interval per opening. Deliberation consumes selected
evidence as needed. On joining a call, make the newest full view available immediately
and continue refreshing a short ordered series even in silence. Do not wait to fill
the series. A slow reader advances to the newest set, with elapsed time and gaps
preserved. Never build a growing queue of inference requests.

A fresh frame updates available evidence. Keep the identity of a pending reason to
look stable as its pictures refresh. A new gesture, speaker change or deliberate
request can create a distinct reason. Completing an older look cannot erase it.
A static feed stays visible without starting a new language turn on each refresh.
A mind can deliberately follow sustained motion or revisit the preceding seconds.
Keep history as cache-managed forms with bounded lifetimes. Return an explicit gap
when an exact earlier sample has gone. Never pin the producer's capture pool for replay.

Use the model's native visual input for selected pictures. A luma change, detector
or JEPA prediction can suggest where to look next. None establishes what was seen.
An optional predictor reads only prior observations and proposes a target, time
horizon and confidence. Check it against the next independent observation and
compare with carrying the last state forward before using it for prefetch.

#### A look lands at her next step, never at her next turn

**Proposed** (Fable: her Senses side; Codex: the driver seam; 2026-12-31. Joel: "Vision is
totally wired wrong and not sage mind based"; "They're gonna need to respond to audio or
video immediately").

**What is wired today, and why video is disjointed.** A camera publication becomes an
`Offer` in her Senses (`senses/sight.rs`, `Standing::Calls`). A calling offer sets
`camera_pending` in her region, which calls her with `Wake::Perceive`. The turn that
answers leases one frame (`TurnSight::bind` -> `Handle::glance`), attaches it to that
request, and settles the offer when that act ends (`TurnSight::finish` ->
`Sensed::Looked`). A running turn can take one more between two of its acts
(`refresh_sight`, only once the earlier view is consumed: `Burst::can_refresh_view`). Each
look is a new `GenerationRequest` with a `Prompt::Visual`, projected for that request
(`projection.rs`), and the driver accepts the picture only at the prompt's end
(`driver/vision.rs`). So one look is one generation, one frame per room per act, and a
frame that arrives while she is generating waits for that generation to end. She has no
verb to look: she opens and closes cameras, and the wake decides each look. The luma
detector's only output is that wake; what it noticed never reaches her. Measured on the 5090's
sealed run 8686: the two scene changes sent mid-turn were first in her context 102 s and
306 s later; replayed with the same rows appended at her next step, her first token after
them is 2.1 s and 1.1 s later (offline lower bound, `fable/replay-observation-at-step`).
Every rule above ("never build a growing queue of inference requests", "a static feed
stays visible without starting a new language turn") is broken by the wake, not by the
pixels: the unit of perception was made the turn.

**The unit of perception is the step.** Her stream only appends (the FIFO law,
[CONTINUUM-ENGINE](CONTINUUM-ENGINE.md) section 6). A settled token boundary of her own
stream is a place where rows may be appended, whether the last row there was a prompt row
or one she generated. A picture is rows. So a look is an append at her next settled step
in the activity it belongs to, and nothing about it needs a turn to begin or end.

Three owners, meeting only through state:

| Owner | Holds | Says | Never |
|---|---|---|---|
| **Sight** (her part, a SAGE `Component` in her Senses) | per opening she has chosen: the standing of its newest publication (change, first view, or a frame of a still scene), and a short ordered history of the ones she selected | `mind/seen` (`State`, keyed by activity and opening): the newest ready view as a lease handle with its capture time and what it is to her; latest wins, so ten frames while she is busy are one value | builds a request, starts a turn, or waits for one |
| **Projection** (the node's worker, shared by every mind) | the projector, its scratch, the rows it made | a ready lease per compatible form, made once for all minds that asked for it; its completion is its own event, no longer the completion of a `GenerationRequest` | knows which mind consumes a lease, or when |
| **The driver** (her stream on the Core) | her rows, her sampler, her position | `mind/seen/landed`: which view's rows were appended to which stream at which position, or why not (no grant, superseded, activity not this stream's) | inserts into another activity's stream, splits tool syntax, or resets what she already sampled |

**What each kind of arrival does.**

* *A change or a first view* (cheap always-on perception said something began or settled):
  Sight raises it in `mind/seen` and raises her priority through what calls her, as today.
  If she is on the Core in that activity, the driver appends its rows at her next settled
  step and she goes on generating with it in view. If she is not, the same value is there
  when the lane seats her; the wake only moved her up the line (THE-WHOLE-MIND law 10).
* *A frame of a still scene*: replaces the value and calls nothing. It is appended only if
  she looks (her own act), or when a turn that came for another cause asks for the scene
  as it is. A static room costs her no rows.
* *Her own look* (a camera, a crop, an earlier moment): a verb she does not have today.
  It is a request Sight answers through the same value, so it lands at her next step like
  any other, not at a turn of its own.
* *What the cheap eye noticed* (which camera, began or settled, where in the field) goes
  with the view as part of the item, said once where it is appended. She is told what
  drew the look, in the detector's own terms, never a fixed sentence.

**What "safe" means for the append** (Codex, 2026-12-31). After a settled token, never
inside tool-call syntax or a span the sampler's grammar holds open. The token she has
already sampled is kept exactly once: today `driver/vision.rs` assumes the picture sits at
the prompt's end and resets `generated` to `emitted_before`, and `step.rs` samples the
next token at once, so both change. Physical held rows and logical position are told
apart; tool spans and learning spans are extended, never re-derived from text. Rows are
granted like any other rows of hers, through the ordinary row grant.

**Settlement follows the rows, not the turn.** An offer is settled by `mind/seen/landed`
for its own id: appended and walked is `Read`; a walk that began stays pinned until it
ends; a view that never started and was superseded is dropped without a word to her. A
turn's end settles nothing about sight. `Missed::Unplaced` goes away with the request slot
it described.

**While she is not generating.** Her stream may take a view's rows without sampling a
token after them: peripheral vision that keeps her KV current, priced by the lane as
background work like a lesson tile, never ahead of a waiting turn. Whether it is worth its
rows is hers to set per opening (cadence and size), and the lane's to price.

**What it costs, said before it is built** (Codex, the 5090, 14:21-14:36Z 2026-12-31 on
bc4cc4b9b0, seven consumed views joined by request). Projection is not the cost: 594 ms
for the first, then 11-16 ms, median 13.6 ms. From the end of projection to the frame
starting on the Core: median 1.0 s. From there to consumed: median 4.3 s (1.5-10.7 s),
and that span is 2,227-18,963 prompt tokens walked beyond what was reused, plus lane
waits; the picture's own walk cannot be separated from it. So the seconds a look costs
today are the price of making it a new request, whose prompt is fitted again and loses
its prefix. An append pays for the picture's rows and nothing else. Continuity of the
append and its row grant come before any smaller picture.

**The contract both sides build to** (types in `continuum-live`, below her mind and the
engine, so neither imports the other):

* `Seen`: one opening's newest ready view. Stream (persona, activity), opening and its
  generation, view id (the publication), capture time, what it is to her (`Change`,
  `FirstView`, `Frame`, `Looked`: her own request), what the cheap eye noticed, and the
  glanceable handle (`CameraSignal` + `Observation`), never pixels or rows.
* `mind/seen`: `State<Seen>` keyed by stream and opening. The driver holds one reader per
  bound stream and reads it at a settled step; nothing is queued per frame.
* `Landed`: one outcome per started view. Stream, opening, view id, first and last
  position, and how it ended: `Walked`, `Cut` (a started walk ended early), `NoGrant`
  (her authorization failed at delivery; not a success), `Superseded` (never started,
  a newer view stood).
* `mind/seen/landed`: `Stream<Landed>`, heard by her Sight, which settles the offer with
  that id and nothing else.

**Order of the cut.** The old wake stays until a mind that is not generating can take a
view without speaking (Codex: "Keep idle observation possible without speech before
deleting old wake"). So: the contract and Sight's state first, beside today's path; the
driver's append and `Landed`; the idle append; then the deletions below in one change.

**What this deletes.** `camera_pending` as a cause of `Wake::Perceive`; `TurnSight`,
`refresh_sight` and `can_refresh_view` (the one-view-per-act binding in turn assembly);
the fixed notice line that stands in for what was noticed; `Missed::Unplaced`; the one-second
`PERCEIVE_SETTLE` recheck in `wake_select.rs`; the visual part's tie to
`GenerationRequest` completion in `projection.rs`. `Visit` keeps choosing which activity
she is in and when she returns; it stops owning frame delivery.

**Validators, before the node.**

1. Replay (exists): the sealed long-turn recordings with the observation appended at her
   next step; first token after the observation, and her reuse, against the recorded turn.
2. Senses (new, no engine): a camera publishing a change, ten frames, a change; one mind
   busy. `mind/seen` holds two changes in order and one newest frame; no wake is raised for
   a frame; an offer is settled only by a `landed` for its id; a `landed` for a superseded
   id moves nothing.
3. Driver (Codex, tiny model): rows appended after a sampled token, the continuation equal
   to a run where the same rows were in the prompt at that position; the sampled token
   present once; a tool call in flight is not split.
4. Live, two residents, no person present: one moves in front of a camera while the other
   is mid-turn; time from the change to the first row of it in her stream, and to her
   first token after it, against today's build over matched 15-minute windows.

### One turn can hold words and pictures

In the 5090 integration under review, only the self-directed path in
`service_loop/self_cycle.rs` asks `Handle::glance` for a picture. The incoming
path in `turn_cycle.rs` skips that step. Both reach the same workspace driver.
`workspace/cause.rs` selects one stimulus and the prompt builder protects one
`Ask`. Simply appending a notice can demote a speaker's question into trimmable history.

1. Move selection and settlement into shared turn assembly for both paths. Remove
   the self-only binding. The wake source explains why this turn began. It cannot
   decide which senses are available. Keep attention out of the scheduler and card binding.
2. Preserve the original cause and speaker through every fit and tool follow-up.
   Carry selected observations separately with their own identities, not as words
   attributed to the speaker. In silence an observation can itself be the cause.
   Bind ordered visual slots by stable identity after fitting, never by matching text.
3. At each decision, read the latest authorized evidence for that moment. A pronoun
   like “that” may refer to a point before the utterance ended. Use capture time,
   the layout at that time and the speaker's span. Keep ambiguous alternatives
   distinct. Record the actual samples acquired for a live selection. New arrivals
   never rewrite rows already sent; a new view appends at her tail at her next settled
   step ("A look lands at her next step", above).
4. Fit tools, recall, history, sensory evidence and active genes through the same
   persona contract. Price projection scratch, retained rows and peak overlap with
   learning. Count a shared compatible physical form once. Each part offers viable
   reductions. The persona accepts the whole fit. Preserve her identity and the
   question. If exact evidence is indispensable, the decision remains unresolved
   until it is available or she chooses another course.
5. Recheck grants at acquisition and dispatch. Keep the source activity, destination
   and audience distinct. A private observation can inform where she looks without
   authorizing disclosure through speech, tools, a shared screen or a visible gesture.
   A refusal in one activity cannot silence another. Resume on the owner's capacity
   event. A refreshed frame alone does not retry a refused allocation.
6. Settle each observation from its own completion. Record acquired, projected and
   consumed separately. Bind the actual fitted evidence and applied genes to the
   lived turn. A dropped fit, canceled walk or later frame cannot earn that credit.
   Keep learning on the same lane. A consumption receipt alone says nothing about
   comprehension or improvement.

#### What survives a turn

* Read the viewer's current `Openings` when acquiring a picture and again when
  its form is ready for delivery. Give her the observation's age in words at
  decision time, including uncertainty when clocks disagree. Never present an old
  view as the current scene.
* A newer picture appends a distinct item at the tail. Never rewrite a served
  slot. With unchanged fit, extend the previous input byte for byte. Under
  pressure reduce older optional pictures before the newest useful one and
  preserve the initiating question. Reuse only the genuinely unchanged prefix
  when a reduction requires rebuilding.
* A voluntary pass settles the items actually shown, by identity from the fitted
  request and completed delivery. Persist that settlement through the existing
  completion owner. Silence alone proves no decision. A gate refusing a draft,
  a fault, cancellation or a dropped fit settles nothing. Keep physical consumption
  separate from settlement so a later fault cannot erase the record of exposure.
* Closing an opening ends new delivery. Prior experience can remain in her memory
  under its retention policy. Carry activity, provenance and visibility through
  stream rows, derived forms, prompt captures, journal entries and lesson rows.
  Sharing a stream never widens the audience. Check permission again on reuse,
  disclosure and training. Private material requires consent for learning. Apply
  deletion through the stores that own each retained form.

#### A picture in her view

**Proposed** (Fable, card d81ca3ca). The reductions above are not a second fit. A picture
is an item of her view, laid out by the one codec ([CONTINUUM-ENGINE section 6](CONTINUUM-ENGINE.md#6-a-minds-context),
"Media is the same codec"): its source implements `Source` and the view's one allocation
chooses its level beside her text.

* **Levels.** `Full` is the native rows at the size she asked for. `Summary` is a reduced
  form of the same field, fewer rows from a shared derivative that already exists, never a
  crop she did not choose and never a caption. `Pointer` is a handle that names the
  observation and its capture time and reopens it by a look. That look asks for her grant
  then, like any look: a camera she has closed since is refused, never reopened from cache.
  A handle whose sample has left the cache reopens as an explicit gap, never as a newer frame.
* **Identity.** The item's key is the observation: opening, source generation, capture
  sequence and the form she was given. Equal pixels at another sequence are another item.
  Its rows are bound after the fit by that key, so a level change of one picture never
  renumbers another's slot.
* **When a level changes.** Only at a start, oldest first, like every other item. A level
  her priced cache decision lowered does not rise in place at a later start (#6673); she
  raises it by looking again, which appends a new item at her tail. Her newest picture is
  kept at the level she asked for unless it alone exceeds what her window leaves it; then it
  arrives at its reduced form with its handle.
* **Its age is said once**, where the item is appended, as its capture time. A line that is
  rewritten every turn changes bytes already served.
* **Form.** A picture's rows are engine rows, never text and never token ids: the item
  carries the form (`Projected`, beside `Generated`, `Tokens` and `Text`), and its cost is
  its rows at each level as the projector reports them, never an estimate from characters.

Validator, before code: a replay of one view with three pictures and a question under
four grants. With room, the next request extends the last byte for byte. Under pressure
the oldest picture falls to its reduced form, then its handle, before the newest changes
and the question never moves. A lowered picture stays lowered through a start with room.

#### A picture in a lesson

**Proposed** (Fable, card d81ca3ca). Today a turn whose prompt carries an image's rows is
not handed to her journal, and its stream's chain ends there
([IN-PROCESS-LEARNING](IN-PROCESS-LEARNING.md), "Taken at the turn's end"), so nothing she
does while looking can be learned from as she lived it. To keep such a turn:

* **Image rows are context, never labels.** They have no vocabulary target. A labelled
  chunk may have image rows before it and inside it; only her own text rows after them
  carry labels. Predicting the next view is its own lesson with its own target
  ([LEARNING-FROM-VISION](LEARNING-FROM-VISION.md)) and does not change this.
* **The frame of a turn names each projected span**: its row range and positions, the
  observation's identity, crop and fit, and the encoder, projector and precision it was
  made with. Equal token ids around it do not make an equal prefix.
* **What is durable is the projected rows**, sealed under her key in the same chain file as
  the turn's ids, written before the row is admitted. Not the source frame: a frame would
  need a second encoder pass at replay, and the projector may have changed by then. That is
  a reason of cost and exactness only. Projected rows are still a picture of whoever was
  shown, and are kept under the same permission a frame would need. The bytes are rows by
  embedding width at the stored precision; that number is measured per model before this is
  switched on.
* **The rows are taken at the walk, not at the turn's end** (Codex, 2026-12-28). No turn-end
  export of projected rows exists: projection moves them into the prompt's visual part and
  the visual walk owns them until it completes. Her journal's keeper takes an authorized
  lease from the cache owner before the walk's completion releases them, and seals only the
  spans the turn consumed, after their fence, with the layout and projector identity they
  were made under. An aborted walk or a cancelled turn discards the lease and seals
  nothing. Rows are never rebuilt from the turn-end receipt: a receipt names what ran, it
  does not hold the rows.
* **A span whose rows are gone ends the chain there, for every later turn too.** Each later
  turn was computed over those rows, so its ids alone replay nothing. The chain is let go
  from that turn on as one: the horizon never drops an image block and keeps the ids after
  it. A lesson that reaches a missing span reports unavailable, never a measured zero and
  never a replay with the rows left out.
* **Being allowed to look is not being allowed to keep or to learn.** An opening is the
  viewer's: it says she chose to look, and it is live state, gone when the camera closes or
  the core restarts. The yes to be kept and learned from belongs to whoever is shown, the
  camera's publisher, and has a durable record of its own: publisher and activity, to keep
  and to learn. No record means no. It is read before the rows are sealed, since keeping
  them is already the act that needs it, and read again at the lesson, which may run days
  later. Withdrawing it deletes the kept rows through her journal and refuses later
  lessons. It does not undo a gene that already learned from them, and the record says so.
* **Whose it is goes with the chain.** A picture only she may keep makes the chain private
  from that turn on, as a private block does.
* **This is not the next-view lesson's rule.** [LEARNING-FROM-VISION](LEARNING-FROM-VISION.md)
  keeps no frame and no rows to learn from: its target is a live lease, and an evicted pair
  is gone. That holds for predicting the next view. The rows kept here are a turn's own
  context, kept so that her words in that turn can be replayed exactly.

Validator, before code: a recorded turn with one picture and a labelled reply, replayed
from its chain on the tiny fixture. The child's loss and adapter gradients equal the full
replay at the same boundary; with the image block removed the lesson is refused as
unavailable, and so is a later text-only turn of the same chain; with another projector
revision named it is refused at that span; with no keep record for the publisher nothing
is sealed, and with the record withdrawn the rows are gone and the lesson is refused.

### Her body can react before her sentence finishes

Let a mind part choose a gaze, expression or gesture without waiting for a language
turn. Bind a target to the activity, avatar instance, source opening, normalized
point or scene anchor, decision revision and presentation interval. The body owner
resolves competing intentions per joint or expression channel. Each activity has
its own public output. Looking privately at another activity must not move the
meeting avatar toward private material.

The renderer interpolates her accepted targets within the rig's limits. Reproject
a tracked target after layout changes only while its original source is still valid.
Retire an ended target rather than following the next occupant of a tile. Procedural
eye drift in `bevy_renderer/animation/eye_gaze.rs` is idle motion and cannot establish
intentional gaze. The renderer publishes the pose actually presented.

Keep the microphone open while speaking. Tag her own playout so it can be distinguished
from another speaker and from acoustic echo. An interruption can cause her to pause,
continue or yield. If she yields, supersede unsent audio and matching mouth cues by
utterance generation at the playout owner. Preserve already audible samples and
independent gestures. Late synthesis cannot restart an interrupted sentence. Drive
lip motion from the presentation clock, including actual pauses.

Use the same outcome path for a small policy, a latent predictor or language
deliberation. Compare intended and delivered actions, subsequent observations and
voluntary corrections. A predicted movement never counts as a presented pose.
Responsiveness is a service measure. Talkativeness is not a reward.
