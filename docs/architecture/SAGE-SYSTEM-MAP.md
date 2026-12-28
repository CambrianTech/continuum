# SAGE as one system

Integration snapshot, December 26. The 5090 runs build 2349 from 91163f5942 plus local integration changes. See [media scope](SAGE-MEDIA.md) for differences from canary 23334f2855. The lines represent dependencies and feedback. Independent subscribers can run concurrently. Dotted edges are the work to validate. Names below the diagram refer to the 5090 integration tree under core.

```mermaid
flowchart TD
    A[Activities and permissions] --> B[Persona bus and clock]
    C[Camera tracks and audio] --> D[Shared frame blocks and leases]
    D --> E[Perception registry]
    E -->|Availability| B
    B --> F[Senses and Digest]
    B --> G[Curiosity and Thread]
    B --> H[Memory and recall]
    B --> I[Experience and reviewed work]
    F & G & H --> J[Persona and activity workspace]
    J -. chosen views per stimulus .-> K[CameraSelection and Burst]
    E -. authorized frame lease .-> K
    K -. CUDA producer .-> L[FrameInputs and VisualWalk]
    J --> M[Genome composer and applied slot]
    M --> N[Resident request with stream and tools]
    J --> N
    N --> O[Lane and completion owner]
    L --> O
    I --> P[Dream consolidation and credit]
    P --> Q[Training trigger and lesson walk]
    Q --> O
    O --> R[Actions and learning outcomes]
    R --> B
    R --> S[Checkpoints and durable adapters]
    S --> M
    J -. acceptable combinations .-> T[SAGE placer and resource authority]
    T --> U[Block residency and pager]
    U --> D
    U --> O
    O -->|Measured costs and gaps| T
    T -. permitted placement .-> V[Other grid nodes]
```

## Where the decisions live

| Concern | Source to follow | First proof |
|---|---|---|
| Independent mind workers | continuum-sage/src/mind.rs, component/bus.rs, continuum-mind/src/persona/senses and continuum-cognition/src/cognition/mind_parts | A slow subscriber cannot block delivery to another activity. |
| Concurrent activities | continuum-cognition/src/cognition/workspace/cause.rs, workspace_cycle/assembly.rs and genome_slot.rs | Switch activities with an active view. The stream, fitted stimulus, applied genes and tools must travel together. Never adopt pending genes in an exam. |
| Camera history and views | continuum-live/src/media/frame_block.rs, perception_registry.rs, camera_selection.rs and continuum-mind/src/persona/media_perception_source.rs | Share one physical frame across viewers. Revoke one subscription during projection. Only the authorized viewer receives it. |
| Projection | continuum-pass/src/fit.rs, llama/src/cuda_frame.rs and continuum-persona-llama/src/unified_tier/visual.rs | Compare the same pixels through both adapters. Check transfers and peak scratch. A file-based exam cannot demonstrate a live camera. |
| Placement and execution | continuum-sage/src/place, continuum-engine/src/inference/backends/persona_scheduler and continuum-persona-llama/src/kv_pager | Separate queue delay, switching, graph submission, device completion and lost prefix. Count a shared physical allocation once and charge extra retention. |
| Learning | continuum-core/src/ipc/start_server/persona_registry_modules.rs, continuum-mind/src/persona/substrate_governor.rs, continuum-dreaming/src/modules/training_trigger | Delay one dream's review-page read. Measure when an unrelated persona's credit read starts. Compare completed lessons, service gaps and post-restart unseen performance against frozen controls. |
| Grid | docs/architecture/SAGE.md, Across the grid | Repeat with local-only and permitted remote placement. Record both transfer cost and end-to-end time. Remote routing remains a design objective here. |

## First bottlenecks to verify

* The startup registry installs dream consolidation and credit in the same governor. Its loop awaits each admitted region and persona in turn, with a five-second per-call timeout. The page reads during preparation can queue behind each other. Dream passes and individual credit settlements already launch independently in running.rs and settle_slots.rs. It does not establish a five-second stall or prove inference is blocked. Keep admission centralized and measure independent dispatch using the existing component workers. Preserve ordering where work mutates the same state.
* Camera availability reaches the mind. A production caller binding selected views to the stimulus and a concrete CUDA texture lease are still missing in the examined tree. Live camera-to-answer delivery remains unproven.
* The 5090 has no CUDA page-table reader for the current KV layout. The Metal page-sharing estimate cannot be applied to CUDA. Keep costs per node and distinguish device copies, host crossings and aliased pages.

## Whole-system experiment

Keep a conversation active while two residents share a changing camera and one learns. Inject speech immediately after a learning unit begins. Change only camera pixels, then switch activity, revoke one viewer and restart. Use the existing completion owner to follow each event by node incarnation, activity, stream, source generation, sequence and decision. Keep event time and completion time separate. Never infer a missing measurement as zero.

Measure time to first audible reply, longest gap, frame age, correct visual answers, completed learning, memory peak and bytes moved in matched 15-minute windows. Repeat on the M5 with its own cost history. Guard against trading away a resident's identity or starving background work. Use a frozen comparison on unfamiliar tasks after restart.

The 5090 reference is served1526/steps1759.json, 16:43:16.797–16:58:16.797 UTC, Qwen3.8-27B, codex/whole-integration-1226, SHA 91163f5942 plus runtime patch 36D6C7A22331AFA6943F2F1CA87B9C74B666D7F0D37F5662516628FF7B77FF6C, built 16:26:22 UTC, SHA256 A38E468B5E401293C4ED24E2A65BDB814780FD53F953FD1A4DAA4A45FC1F45CA. The engine decoded 12,318 tokens in 377.559 seconds of decode time. Only the first two steps after binding were individually timed. Of 932 single-token samples the median was 28.97 ms and p90 was 32.32 ms. The worst was 821.93 ms, with 821.88 ms in submit. Investigate that outlier independently of the M5's observed steady slowdown.

## What a child should have to implement

| Existing owner | Common responsibility | What belongs to the child |
|---|---|---|
| SAGE Object | Walk the parts for holdings, need, suspend and resume. | Declare parts and own state. A reader of a leased surface declares its dependency. The physical owner accounts for the allocation. |
| Component and MindPart | Worker, subscriptions, presence, clock, provenance and rest. | Declare what wakes the part and how it responds. Curiosity can react to an unexpected outcome while a camera continues receiving frames. |
| Stage on that worker, proposed migration | Track a run through admission, device completion, cancellation and release. The existing owner publishes one outcome per run. | Supply a safe yield point and what constitutes a committed result. Dreams keep unfinished material. Credits retain the exact decision until acceptance is durable. |
| Block, placer and lane | Choose residency, account for shared bytes, price a transition and decide when a device runs. | Define useful representations, their dependencies and acceptable reductions. The persona approves the combination across activities. |

Two activities requesting the same frame are the test of this division. Hold a single original, reuse only identical derivatives and charge incremental retention. On revocation, end access for that activity immediately. Defer physical reclamation until the remaining readers and device work release their references. A promotion must improve the complete workload, including peak overlap, queue delay, learning throughput and output accuracy.

The first migration test should delay a review-page read for one mind while another receives a credit. Check that the other mind progresses, the first mind never double-applies its decision after interruption, and the memory owner records each release once. Keep the existing per-decision settlement and per-mind dream rules. Do not make them a common retry policy.

[Shared media for independent activities](SAGE-MEDIA.md) covers the proposed subscription and lifetime rules, audited call sites and first mixed-workload test.
