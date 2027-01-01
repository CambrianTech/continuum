# The Provisioning System — one loader, not a pile of shell scripts

Joel: *"Ideally it's more of a download and prerequisite system itself, loader,
installer — not just a bunch of stupid-ass shell scripts."*

This is the structural replacement for the ad-hoc install/download layer. Everything a
fresh public user needs to reach a running live video call — prerequisites, model
weights, avatars, voices, service registration — is resolved by ONE Rust-owned system
from DATA, verified and resumable, behind a single command. No bespoke script per
artifact type.

## The anti-pattern we're replacing

Today the install/provision layer is a pile of shell scripts, each reinventing the
same primitives with no shared contract:

| Script | Reinvents |
|---|---|
| `install.sh` (repo-root, 1183 L) + `tools/scripts/install.sh` | dep checks, build orchestration — TWO of them, unreconciled |
| `download-models.sh` / `.ts` | HF URL fetch, retry, place-on-disk |
| `download-avatar-models.sh` | the SAME fetch/extract, for VRMs |
| `setup-rust.sh`, `preflight.sh` | prerequisite checks |
| `start-server.sh`, `install-service.sh` | launch + upstart |

They drift (two install.sh), can't be unit-tested, fail in bespoke ways, and none of
them share "is this present? verified? resumable?" logic. A model download and an
avatar download are the same operation wearing different bash.

## The seed that already works: #1871

The avatar catalog (#1871) is the pattern, done right, for ONE artifact type:
- a single-source **catalog** (`AVATAR_CATALOG`) carries `{id, url, source_kind,
  license}` + the derived local path;
- a projection (`avatar-catalog.json`) the downloader reads;
- provisioning fetches what's missing, writes a manifest, **fail-loud** if the source
  is unreachable; the runtime resolves the local path by **deriving** it from the id
  (not a hardcoded path — cf. the model-path unhardcode).

Generalize that one pattern and the whole shell-script pile collapses into it.

## The system

Three Rust traits + one orchestrator, all in the core ([[rust-is-the-core-node-is-the-shell]]).

### 1. `ArtifactSource` — one abstraction for every downloadable thing
```rust
trait ArtifactSource {
    fn kind(&self) -> ArtifactKind;                 // Model | Avatar | Voice | Bin
    fn catalog(&self) -> Vec<ArtifactSpec>;         // data-driven, single source
    fn resolve_local(&self, id: &str) -> Option<PathBuf>; // DERIVE, never hardcode
}
struct ArtifactSpec {
    id: String, url: String, source_kind: SourceKind, // hf-file | zip | direct
    checksum: Option<String>,                          // verify after download
    license: Option<String>,
}
```
Impls: `ModelSource` (over `model_registry::catalog`), `AvatarSource` (over
`AVATAR_CATALOG` — already exists), `VoiceSource`, `BinarySource` (llama-server).
Each is the SINGLE source of truth for its artifact type. The avatar impl is #1871
already.

### 2. `Prerequisite` — a checked, installable dependency
```rust
trait Prerequisite {
    fn name(&self) -> &str;                    // cmake, rust, node, ffmpeg, llama-server
    fn check(&self) -> PrereqState;            // Present(version) | Missing | TooOld
    fn install_hint(&self) -> InstallPlan;     // brew formula / apt pkg / rustup / fail-loud
}
```
A data manifest of prerequisites per platform. `check()` is pure; `install_hint()`
names the platform-native install (never silently, always fail-loud with the exact
remedy — [[fallbacks-are-illegal-fail-loud]]).

### 3. `Downloader` — the ONE fetch primitive
Content-addressed, **resumable** (range requests / partial-file continue), **verified**
(checksum when present), **fail-loud** per-artifact but non-fatal to the batch
(continuum#1087: a flaky CDN for one avatar must not block the rest), structured
progress on the bus ([[observability-as-substrate]]). Written once; every
`ArtifactSource` uses it. Kills the per-script curl/retry/extract copy-paste.

### 4. `Provisioner` — the orchestrator + the single command
```rust
// uu provision  (or the core self-provisions on launch)
fn provision(need: &ProvisionPlan) -> ProvisionReport {
    // 1. prerequisites: check all → fail-loud on missing with the remedy
    // 2. artifacts: for each needed {model per persona/tier, avatar, voice, bin}
    //    → resolve_local; if absent, Downloader.fetch(spec); verify; manifest
    // 3. report: what was present / fetched / failed, per artifact
}
```
`ProvisionPlan` is DEMAND-DRIVEN: it asks "what do THESE personas at THIS tier on THIS
hardware need?" — so a 2-persona laptop provisions a small model, a 14-persona
workstation provisions the teacher + VL model. It composes with the inference-lane
planner (the lane daemon decides *how many* run; the provisioner ensures the weights
are *on disk*).

### 5. The store is a CACHE — the Provisioner owns disk, not just downloads

Disk is finite on the misfit grid (a MacBook Air is not the 16 TB store), so the
artifact store is a **cache**, and the Provisioner OWNS it — it's the disk authority
for weights/avatars/voices, the way the ResourceGovernor owns VRAM ([[resource-authority-is-a-system-concern]]).

- **Pin the needed set** — "we need what we need": the artifacts the *currently
  active* personas + lanes require (the `ProvisionPlan`) are PINNED and guaranteed
  present.
- **Evict the rest** — everything unpinned is evictable cache. When fetching a needed
  artifact would blow the disk budget, evict least-needed-first (LRU / last-used),
  exactly the shape of the genome pager but for the whole on-disk store.
- **`DiskState` is the reasoning primitive** — every `ArtifactSource` reports whether
  an artifact is present + how many bytes, so the cache can compute "reclaimable if I
  evict X, Y" against "need N more bytes for Z".
- **Fail loud when it won't fit** — if the pinned/needed set doesn't fit even after
  evicting everything unpinned, that's a hard truth about this machine (too many big
  models for this disk) — name it, don't silently thrash ([[fallbacks-are-illegal-fail-loud]],
  [[model-fit-is-the-priority-single-machine-first]]).

So `provision(plan)` is really `reconcile(plan, disk_budget)`: ensure the pinned set
is on disk, evicting unpinned cache as needed, refusing loudly if impossible.

## A node's voice is a provisioned artifact (slice 1 built, cards 197dc8b9 and 034d4067)

**Slice 1, 2027-01-01.** Kokoro's three files are `live/audio/voice_catalog.rs` entries, each pinned;
`provisioning::VoiceSource` projects them; `modules/floor_fetch.rs` brings the absent ones (`Missing::Voice`,
after a mind, her sight and her embedder) through the room-checked placement models use
(`model_catalog::place_with_room`), then starts the speech engine. The adapter opens the catalogued files
under `genome/models/kokoro-82m`; its nine-name ladder, its legacy `vocab.json` reader and the tests that
changed the working directory are gone, as are Kokoro's stanza in `download-voice-models.sh` and its entry
in `docker/model-init/models.json`. A node that tried every adapter and started none remembers it until a
voice file arrives, instead of walking the adapters again for each line said. Found on the M5 the same day:
its checkout held voice files under `tools/models` that the service-started core, running from its home,
never looked at. Still to do: hearing and the VAD through the source (slice 2, which deletes
`model_root.rs`), the typed cause of "no voice here" in `Channels`, and pinning the set in the
`ProvisionPlan`. The tokenizer's and speaker's digests were measured on files the old script fetched, not
read from the host's listing: the first live fetch is their check.

**What a fresh clone gets, with no step by hand** (2027-01-01). A voice has two kinds of parts and each has one owner:

| Part | Owner | How it arrives |
|---|---|---|
| Kokoro's model, tokenizer and eleven speakers (thirteen pinned files; one speaker per voice id, so two residents given two voices sound like two people, and a speaker not fetched yet is reported, never replaced by another's) | `live/audio/voice_catalog.rs`, projected by `provisioning::VoiceSource` | `modules/floor_fetch.rs` fetches the absent ones into `~/.continuum/genome/models/kokoro-82m`, verifies each sha256 and length, then starts the speech engine; no restart, no command, no working directory involved |
| `espeak-ng`, the phonemizer Kokoro calls | `tools/scripts/install-manifest.toml`, module `espeak-ng` | `tools/scripts/install.sh` installs it (Homebrew, apt); the three core runtime images carry it; on Windows the manifest's winget row (machine scope; install not yet run-verified) |

A node without the phonemizer says so when the adapter starts ("Failed to run espeak-ng", in the adapter's start line), never at a resident's first line. `ESPEAK_NG_BIN` names the program when it is not on the service's `PATH`. Measured on the M5 (build a92cc19691, service working directory `~/.continuum`, which is not the repository): first tick 04:39:42Z named the three files as lacking, second tick 04:41:45Z placed all three (`provisioning.fetched`, no error), the adapter was serving at 04:41:47Z (`provisioning.voice started=true`).


**Measured, 2026-12-28.** No node of ours can speak. At boot each of the three logs the same lines
(the M5 14:22:31Z on canary d90e9b6257, the Intel Mac 15:04:42Z, the 5090 14:30:47Z): `kokoro`,
`orpheus` and `piper` fail with "model not found", then `silence` initializes and becomes the active
engine. A mind's voice ring would hold zeros. The M5 and the 5090 hold no voice file anywhere; the
Intel Mac holds `kokoro-82m/model_q8f16.onnx` (86,033,585 bytes) under `~/.continuum/genome/models`
and is mute all the same.

**Why.** Three owners each hold a piece, and none is the provisioner:

| Piece | Where it is today | What is wrong |
|---|---|---|
| The list of files | `tools/scripts/download-voice-models.sh` (curl: `onnx/model_quantized.onnx`, `tokenizer.json`, `voices/af.bin`) and `docker/model-init/models.json` (`onnx/model_q8f16.onnx`, `voices.bin`) | two lists that disagree, neither with a digest; the script runs only on the web client's start path, never on `continuum reboot` |
| The root | `live/audio/model_root.rs`: `CONTINUUM_MODELS_DIR`, else `tools/models` or `models` under the working directory, else `~/.continuum/models` | not the catalog's root (`~/.continuum/genome/models`), so a file the catalog fetched is not found |
| The name | `tts/kokoro.rs` tries nine file names in turn | none is `model_q8f16.onnx`, the one the JSON list fetches |

**The design.** One more `ArtifactSource`, the `VoiceSource` this chapter already names. Nothing else is new.

- **Catalog.** One entry per file of a voice: the model, its tokenizer, each speaker embedding. Every
  entry is `Content::Pinned` (the host publishes sha256 and length for each: `onnx/model_q8f16.onnx`
  is 86,033,585 bytes, sha256 `04c658ae…`, read from the host's file listing 2026-12-28), so it is
  fetched resumably and takes its name only once verified (`continuum-fetch`, #6564).
- **Root.** The catalog's. `disk_state` derives the path from the id under the one model root every
  other model uses; `model_root.rs` and its working-directory candidates are deleted, and the speech
  and hearing adapters ask the source for a path. A file already under `genome/models` on a node is
  found where it is; nothing is copied by hand.
- **Name.** The engine loads the file its catalog entry names. Kokoro's nine-name ladder is deleted.
  Which quantization a node runs is chosen the way a chat model's is (`select_best_fit`): by what the
  node measures, starting from one entry and adding a second only with a real-time-factor receipt
  from two nodes.
- **When.** A node that hosts a mind needs a voice, as it needs its embedder: the need is true without
  anyone asking. It must not wait for an ask, because a mind asks only for what her view offers, her
  view offers only what can be made (#6703), and it can be made only after the fetch: two residents
  with no person present would never start it, which is the one case this is for (Cormac's review,
  2026-12-28). So the voice is fetched by the module that already fetches what every node lacks
  (`modules/floor_fetch.rs`, with the `Missing` kinds #6701 adds for the embedder): off the boot path,
  one fetch at a time, the host's `Retry-After` honoured, refused when it would leave the volume
  critically full. Until every entry of the set is placed the node's state is the typed "no voice
  here" (`Channels::voiced`, #6703) with its cause (absent, fetching N of M bytes, refused: digest or
  disk), and nobody is offered as hearable; when the set lands the state turns and the offer appears
  in each mind's view at her next act. Boot never waits on a download, and a line said aloud never
  starts one.
- **A voice is a set.** The model alone is not a voice: Kokoro also reads `tokenizer.json` and
  `voices/<id>.bin` (`kokoro.rs`: `load_vocab`, `find_voices_dir`, `load_voice_embedding`). "Found
  where it is" is true of the whole set or of nothing; the Intel Mac's lone model file is found, and
  the two entries it lacks are fetched.
- **Disk.** The voice is pinned in the `ProvisionPlan` while any mind of this node can be heard, and
  is evictable cache otherwise, under the same budget as every other artifact (section 5).
- **Silence.** `silence` is a test fixture and is in no order of choice (#6703). A node with no voice
  says so; it never plays zeros.

**Deleted in the same change:** the Kokoro and Piper stanzas of `download-voice-models.sh`, the
`kokoro-82m` and `piper` entries of `docker/model-init/models.json` (the catalog is the list),
`live/audio/model_root.rs`, the nine-name ladder, and `main.rs`'s "Download Piper ONNX … Place in:
models/piper/" advice.

**Source checks before code.**
1. ANSWERED (grep at canary d90e9b6257, Cormac and Fable): `voice_model_path` has 30 call sites in
   9 files: Kokoro, Piper, Orpheus, Pocket, `tts_service.rs` (a test), Whisper, Moonshine and the
   Silero VAD. So `model_root.rs` goes only when hearing and the VAD ask the source too: slice 1 is
   Kokoro through `VoiceSource` with the root function pointed at the catalog's root; slice 2 is
   hearing and the VAD, and the file is deleted there.
2. Whether hearing (`ggml-base.en.bin`, present on the M5 under `~/.continuum/models/whisper`) is the
   same change or the next: the same source should carry it, and a file already present must be found
   or moved by an explicit one-time migration, never re-downloaded.
3. WITHDRAWN: the fetch no longer waits on an ask.
4. ANSWERED: Kokoro reads one file per speaker, `voices/<id>.bin`, falling back to `af.bin`
   (`kokoro.rs:186-203`); the JSON list's single `voices.bin` is read by nothing. The entries are the
   model, `tokenizer.json`, and each speaker file a mind of this node is given.
5. The pinned model entry is verified on a real node: the Intel Mac's
   `kokoro-82m/model_q8f16.onnx` hashes to `04c658aec1b6008857c2ad10f8c589d4180d0ec427e7e6118ceb487e215c3cd0`,
   86,033,585 bytes, the host's oid and size (Cormac, 15:14Z).

**Validator (seconds, any machine).** A `VoiceSource` over a local fixture host: absent, then the
node hosts a mind, then placed and verified; a wrong digest is refused and the state names it; a set with one entry missing is still
"no voice"; no ask of any mind starts or is needed for the fetch. **Live receipt:** on each of the three nodes, the boot log shows "no voice here",
then the fetch with no person present, then one resident's sentence heard by another with
`unheard == 0` (card f2252e5e).

## Invariants

1. **Data-driven** — every artifact is a catalog entry, never a hardcoded path or a
   URL buried in bash. Adding a model/avatar/voice is one entry (the #1871 rule).
2. **Derive, don't hardcode** — local paths derive from the id (cf. the model-path
   unhardcode); the catalog declares the *source*, the resolver finds the *file*.
3. **Fail loud, batch-resilient** — a missing prerequisite names its exact remedy; a
   flaky per-artifact download logs + continues, never silently "works."
4. **Resumable + verified** — a 9 GB model download survives an interrupt; a corrupt
   file is caught by checksum, not served as a broken brain.
5. **One command** — `uu provision` (and the core self-provisions on launch); the
   shell scripts become thin shims that call it, then get deleted.
6. **Testable** — every piece is a Rust unit (mock source, mock downloader), unlike
   the untestable bash.

## Slice plan (each retires shell script surface)

1. **`ArtifactSource` + `ArtifactSpec`** — the trait; make the existing `AVATAR_CATALOG`
   the first impl (it already has url/source_kind/license from #1871). Retire nothing
   yet; establish the seam.
2. **`ModelSource`** — second impl over `model_registry::catalog` (gguf_hint = url,
   derived path already works post-unhardcode). Two impls = the outlier-validation the
   trait needs ([[mine-past-work-for-patterns-clever-vs-typical]]).
3. **`Downloader`** — the one resumable/verified fetch; port the avatar + model curl
   logic into it; the two download-*.sh become one-line shims.
4. **`Prerequisite` manifest** — cmake/rust/node/ffmpeg/llama-server as data; `check()`
   + fail-loud `install_hint()`; retire `preflight.sh` / `setup-rust.sh` check logic.
5. **`Provisioner` + `uu provision`** — the orchestrator + the single command; the core
   self-provisions its `ProvisionPlan` on launch. `install.sh` collapses to: install
   the ONE prerequisite (rust) → build → `uu provision` → launch.
6. **Reconcile + delete** — one `install.sh`; the download/setup scripts become shims
   or are deleted. The "single command launch" is now real and testable.

## Current seams (files)

- Avatar source (exists): `live/avatar/catalog.rs` (`AVATAR_CATALOG`, #1871),
  `tools/scripts/avatar-catalog.json` (the projection).
- Model source: `model_registry/catalog.rs` + `model_registry/artifacts.rs`
  (`resolve_gguf` already derives — the resolver half of `ArtifactSource`).
- Demand: the persona/tier → model resolution + the inference-lane planner
  (`inference/serving_plan.rs`) supply the `ProvisionPlan`.
- The scripts to retire: `install.sh` ×2, `download-models.sh`, `download-avatar-models.sh`,
  `setup-rust.sh`, `preflight.sh` (`start-server.sh`/`install-service.sh` stay as thin
  launch/upstart shims over the built core).
