//! Owning the model catalog — WE decide which GGUF a repo offers
//! and which quantization fits THIS machine. This module is the pure selection heart:
//! given the files a repo publishes + a VRAM budget, pick the highest-fidelity quant
//! that fits, or fail loud that the machine can't host the model. The HF API query that
//! lists a repo's files feeds these candidates (next slice); keeping the *policy* pure
//! makes the hardware-fit decision testable without a network.
//!
//! This is the convergence point with the lane governor: "which quant to fetch" IS
//! "which base model to serve" ([[model-fit-is-the-priority-single-machine-first]],
//! [[governor-settles-on-measured-throughput]]) — one decision, made from measured VRAM,
//! never a hardcoded `Q4_K_M`.

pub use continuum_engine::capacity::power_mode::{
    serving_mode_for_pressure, serving_mode_for_pressure_from, PowerMode, ECO_ENTER_BYTES, ECO_EXIT_BYTES,
};

use continuum_proving_types::closed::{GitSha, Sha256};

/// One GGUF file a repo publishes at a pinned revision: the filename (which encodes the
/// quant), the size that decides whether it fits, and the sha256 its download must match.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GgufCandidate {
    pub filename: String,
    pub size_bytes: u64,
    pub sha256: Sha256,
}

impl GgufCandidate {
    pub fn new(filename: impl Into<String>, size_bytes: u64, sha256: Sha256) -> Self {
        Self {
            filename: filename.into(),
            size_bytes,
            sha256,
        }
    }

    /// The quant label parsed from the filename, e.g. "Q4_K_M" (None if unparseable).
    pub fn quant(&self) -> Option<String> {
        parse_quant(&self.filename)
    }

    /// True for an actual quantization (Q… / IQ…), false for raw float weights
    /// (F16/F32/BF16). Float GGUFs are ~2× a near-lossless Q8 for inference — on a
    /// shared misfit pool that's memory stolen from other personas + KV + render, so
    /// they're a last resort, not the preferred pick.
    pub fn is_quantized(&self) -> bool {
        matches!(self.quant().as_deref(), Some(q) if q.starts_with('Q') || q.starts_with("IQ"))
    }

    /// Auxiliary GGUFs that are NOT the main weights: the vision projector (`mmproj-…`)
    /// and multi-part splits (`…-00002-of-00003.gguf`) — the main-weight selection must
    /// skip these, they're fetched alongside the chosen quant, not instead of it.
    pub fn is_auxiliary(&self) -> bool {
        let lower = self.filename.to_lowercase();
        lower.contains("mmproj") || lower.contains("-of-")
    }
}

/// Parse the quant label out of a GGUF filename: the last hyphen/dot-delimited token
/// that looks like a quant tag (`Q4_K_M`, `IQ3_XXS`, `F16`, `BF16`, `Q8_0`). Returns the
/// tag verbatim (upper-cased), or None if the name carries no recognizable quant.
pub fn parse_quant(filename: &str) -> Option<String> {
    let stem = filename.trim_end_matches(".gguf");
    // Tokens are separated by '-' or '.'; scan right-to-left so `…-Instruct-Q4_K_M`
    // returns the quant, not an earlier token.
    for token in stem.rsplit(['-', '.']) {
        if looks_like_quant(token) {
            return Some(token.to_uppercase());
        }
    }
    None
}

fn looks_like_quant(token: &str) -> bool {
    let up = token.to_uppercase();
    // Float weights.
    if matches!(up.as_str(), "F16" | "F32" | "BF16") {
        return true;
    }
    // Integer quants: Q… or IQ… followed by a digit (Q4_K_M, IQ3_XXS, Q8_0).
    let rest = up.strip_prefix("IQ").or_else(|| up.strip_prefix('Q'));
    matches!(rest, Some(r) if r.chars().next().is_some_and(|c| c.is_ascii_digit()))
}

/// Pick the highest-fidelity main-weight GGUF that FITS `vram_budget_bytes`: among the
/// non-auxiliary candidates whose size ≤ budget, the LARGEST (bigger quant ≈ bigger file
/// ≈ higher fidelity). Returns None when NONE fit — a hard truth about this machine, to
/// be surfaced (fail loud), never silently downgraded past what exists or oversized past
/// what fits.
pub fn select_best_fit(
    candidates: &[GgufCandidate],
    vram_budget_bytes: u64,
) -> Option<&GgufCandidate> {
    select_for_mode(candidates, vram_budget_bytes, PowerMode::Comfort)
}

/// Pick the main-weight GGUF for a mode. Non-`allows_float` modes prefer the largest
/// QUANTIZED tier that fits (near-lossless, leaves the pool for others), falling to float
/// only if no quant fits. `Performance` (`allows_float`) takes the single largest that
/// fits, raw F16 included. None when nothing fits (fail loud).
pub fn select_for_mode(
    candidates: &[GgufCandidate],
    vram_budget_bytes: u64,
    mode: PowerMode,
) -> Option<&GgufCandidate> {
    // Largest that fits, deterministic tie-break by name — over a given candidate set.
    let largest = |quantized_only: bool| {
        candidates
            .iter()
            .filter(|c| !c.is_auxiliary() && c.size_bytes <= vram_budget_bytes)
            .filter(|c| !quantized_only || c.is_quantized())
            .max_by(|a, b| {
                a.size_bytes
                    .cmp(&b.size_bytes)
                    .then_with(|| b.filename.cmp(&a.filename))
            })
    };
    if mode.allows_float() {
        // Floor it: the biggest thing that fits, F16 included.
        largest(false)
    } else {
        // Share the box: near-lossless quantized, float only if no quant fits.
        largest(true).or_else(|| largest(false))
    }
}

/// A Hugging Face repo as `org/name`, the form [`normalize_repo`] makes: a failure names the repo it
/// was about as a repo, never as free text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RepoName(String);

impl RepoName {
    /// `hint` in any of the forms callers pass, as its `org/name`.
    pub fn of(hint: &str) -> Self {
        Self(normalize_repo(hint))
    }
}

impl std::fmt::Display for RepoName {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

#[derive(Debug, thiserror::Error)]
pub enum CatalogError {
    #[error("hf api error for {repo}: {source}")]
    Http {
        repo: String,
        #[source]
        source: reqwest::Error,
    },
    #[error("no quant of {repo} fits {} MiB of VRAM — this machine can't host it", budget >> 20)]
    NoneFit { repo: String, budget: u64 },
    /// The host asked us to wait — its own Retry-After / rate-limit headers, honored so a
    /// retry loop never earns a 429-then-ban (Joel 2026-09-17: read the headers, they are
    /// for your own good). The caller sleeps `wait_ms` before trying `repo` again.
    #[error("huggingface rate-limited {repo}: wait {wait_ms} ms (the host's own Retry-After)")]
    RateLimited { repo: String, wait_ms: u64 },
    /// A GGUF the repo lists without a sha256 (its LFS object id): there is nothing to verify
    /// a download against, so it is never fetched.
    #[error("{repo} lists {} without a sha256 to verify it against", path.display())]
    Unverifiable { repo: RepoName, path: std::path::PathBuf },
    /// The repo's head is not a whole commit id (40 hex digits), so no listing or download can
    /// be pinned to it. An abbreviated one is refused too: it does not name one commit for good.
    #[error("{repo} reported a head that is not a whole 40-digit commit id")]
    NoRevision { repo: RepoName },
    /// Neither the repo, nor any published quantization of the model it was made from, carries a projector.
    #[error("no projector is published for {repo} or for the model it was made from")]
    NoProjector { repo: RepoName },
}

/// The resolved decision of what to download for a model repo on this machine: the exact
/// file URL at the pinned revision, its name, size, sha256 and quant. Produced cheaply (two
/// API calls, no download) so the hardware-fit choice is inspectable before a multi-GB fetch.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModelFetchPlan {
    pub url: String,
    pub filename: String,
    pub size_bytes: u64,
    pub sha256: Sha256,
    pub quant: Option<String>,
}

/// A repo's GGUFs as one revision publishes them: the listing and every download name the
/// same commit, so a file cannot change between being chosen and being fetched.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RepoSnapshot {
    pub repo: String,
    pub revision: GitSha,
    pub ggufs: Vec<GgufCandidate>,
}

/// Normalize a `gguf_hint` to a bare `org/name` HF repo id (strip scheme + host + slashes, and a served form named
/// after the repo, `…/X-GGUF:Q4_K_M`).
pub fn normalize_repo(hint: &str) -> String {
    let repo = hint.trim().trim_start_matches("https://").trim_start_matches("http://").trim_start_matches("huggingface.co/");
    let repo = repo.split_once(':').map_or(repo, |(repo, _form)| repo);
    repo.trim_matches('/').to_string()
}

/// The direct download URL for one file of a repo at a pinned revision.
pub fn resolve_file_url(repo: &str, revision: &GitSha, filename: &str) -> String {
    format!(
        "https://huggingface.co/{}/resolve/{}/{filename}",
        normalize_repo(repo),
        revision.as_str()
    )
}

#[derive(serde::Deserialize)]
struct HfTreeEntry {
    #[serde(rename = "type")]
    entry_type: String,
    path: String,
    #[serde(default)]
    size: u64,
    /// Present on LFS files: `oid` is the sha256 of the file's content (the top-level `oid`
    /// is the git blob's sha1, which no download can be checked against).
    lfs: Option<HfLfs>,
}

#[derive(serde::Deserialize)]
struct HfLfs {
    oid: String,
}

#[derive(serde::Deserialize)]
struct HfRevision {
    sha: String,
}

/// One GET against the HF API, read as JSON. The host's own rate-limit signal is read BEFORE
/// `error_for_status` turns a 429 into an opaque error: Retry-After / x-ratelimit-* are honored
/// so the caller waits exactly as told instead of hammering into a ban (`continuum_fetch::rate_limit`).
async fn hf_api_json<T: serde::de::DeserializeOwned>(client: &reqwest::Client, repo: &str, url: &str) -> Result<T, CatalogError> {
    let http = |source| CatalogError::Http { repo: repo.to_string(), source };
    let resp = client.get(url).header("user-agent", "continuum-provisioner").send().await.map_err(http)?;
    let now_ms = continuum_base::time::EpochMs::now().millis();
    let limit = continuum_fetch::rate_limit::RateLimit::from_response(resp.status().as_u16(), resp.headers(), now_ms);
    let wait = limit.remaining_wait_ms(now_ms);
    if wait > 0 {
        return Err(CatalogError::RateLimited { repo: repo.to_string(), wait_ms: wait });
    }
    resp.error_for_status().map_err(http)?.json().await.map_err(http)
}

/// The GGUFs of a tree listing, each with the sha256 its download is verified against. A GGUF
/// with no LFS sha256 refuses the whole listing: a model that cannot be verified is never offered.
fn ggufs_of_tree(repo: &str, entries: Vec<HfTreeEntry>) -> Result<Vec<GgufCandidate>, CatalogError> {
    entries
        .into_iter()
        .filter(|e| e.entry_type == "file" && e.path.to_lowercase().ends_with(".gguf"))
        .map(|e| {
            let sha256 = e.lfs.and_then(|lfs| Sha256::try_from(lfs.oid).ok());
            match sha256 {
                Some(sha256) => Ok(GgufCandidate::new(e.path, e.size, sha256)),
                None => Err(CatalogError::Unverifiable { repo: RepoName::of(repo), path: e.path.into() }),
            }
        })
        .collect()
}

/// The commit a repo's head names, whole, or the typed refusal.
fn pinned_head(repo: &str, head: HfRevision) -> Result<GitSha, CatalogError> {
    match GitSha::try_from(head.sha) {
        Ok(revision) if revision.is_whole() => Ok(revision),
        _ => Err(CatalogError::NoRevision { repo: RepoName::of(repo) }),
    }
}

/// Query the HF API for a repo's GGUF files at its current head, pinned: the head's commit is
/// read once, and the tree, every size and sha256, and every later download name that commit.
/// WE are the catalog, so this is how we learn what quants exist to choose among. Returns every
/// `.gguf` (main weights + auxiliaries; `select_best_fit` filters auxiliaries at pick time).
pub async fn list_repo_ggufs(client: &reqwest::Client, repo: &str) -> Result<RepoSnapshot, CatalogError> {
    let repo = normalize_repo(repo);
    let head: HfRevision = hf_api_json(client, &repo, &format!("https://huggingface.co/api/models/{repo}/revision/main")).await?;
    let revision = pinned_head(&repo, head)?;
    let pinned = revision.as_str();
    let entries: Vec<HfTreeEntry> =
        hf_api_json(client, &repo, &format!("https://huggingface.co/api/models/{repo}/tree/{pinned}?recursive=true")).await?;
    let ggufs = ggufs_of_tree(&repo, entries)?;
    Ok(RepoSnapshot { repo, revision, ggufs })
}

/// The weights budget for a mode: Eco leaves most of the box free (others, battery,
/// thermal); Comfort is the conservative everyday; Sport takes most of it; Performance
/// takes nearly all. Pass live `available_bytes` for an adaptive pick, `total` for the
/// theoretical ceiling.
pub fn budget_for_mode(total_bytes: u64, mode: PowerMode) -> u64 {
    const RESERVE: u64 = 4 * (1 << 30); // OS + Bevy render + LiveKit encode
    let usable = total_bytes.saturating_sub(RESERVE);
    match mode {
        PowerMode::Eco => (usable as f64 * 0.35) as u64,
        PowerMode::Comfort => (usable as f64 * 0.70) as u64,
        PowerMode::Sport => (usable as f64 * 0.90) as u64,
        // Floor it: the whole box minus a thin OS reserve.
        PowerMode::Performance => total_bytes.saturating_sub(2 * (1 << 30)),
    }
}

/// The model-weight budget (bytes) derivable from a machine's total memory — the pure
/// policy, so the caller passes `SystemResourceMonitor::memory().total` (the ONE resource
/// authority — never a parallel probe) and gets a conservative weights budget. Reserves
/// headroom for the OS + Bevy render + LiveKit, then leaves a share for the KV cache /
/// activations. On Mac unified memory this IS the GPU pool; the governor's measured VRAM
/// refines it on discrete GPUs. Conservative on purpose — a quant that fits beats an OOM.
pub fn model_budget_from_total(total_bytes: u64) -> u64 {
    // The Comfort (everyday) budget — reserve OS+render, 70% of the rest for weights.
    budget_for_mode(total_bytes, PowerMode::Comfort)
}

/// Resolve WHAT to download for `repo` on a machine with `total_memory_bytes` at demand
/// `target`: derive the budget (shared vs floored), query the repo, pick the best quant
/// that fits, and return the download plan. Fails loud (`NoneFit`) when nothing fits —
/// this machine can't host the model at this demand, don't pretend otherwise. Cheap (one
/// API call, no download); the fetch is the proven Downloader.
pub async fn plan_model_fetch(
    client: &reqwest::Client,
    repo: &str,
    total_memory_bytes: u64,
    mode: PowerMode,
) -> Result<ModelFetchPlan, CatalogError> {
    let budget = budget_for_mode(total_memory_bytes, mode);
    let snapshot = list_repo_ggufs(client, repo).await?;
    let pick = select_for_mode(&snapshot.ggufs, budget, mode).ok_or_else(|| CatalogError::NoneFit {
        repo: snapshot.repo.clone(),
        budget,
    })?;
    Ok(ModelFetchPlan::of(&snapshot, pick))
}

impl ModelFetchPlan {
    /// `pick` of `snapshot`, at the revision that listed it.
    fn of(snapshot: &RepoSnapshot, pick: &GgufCandidate) -> Self {
        Self {
            url: resolve_file_url(&snapshot.repo, &snapshot.revision, &pick.filename),
            filename: pick.filename.clone(),
            size_bytes: pick.size_bytes,
            sha256: pick.sha256,
            quant: pick.quant(),
        }
    }
}

/// The projector a listing carries: the smallest, since every form of one projector gives a mind the same picture to
/// within its rounding, and it is held beside the weights for as long as they serve.
fn projector_in(ggufs: &[GgufCandidate]) -> Option<&GgufCandidate> {
    ggufs.iter().filter(|file| file.filename.to_lowercase().contains("mmproj")).min_by_key(|file| file.size_bytes)
}

#[derive(serde::Deserialize)]
struct HfModel {
    id: String,
}

#[derive(serde::Deserialize)]
struct HfCard {
    #[serde(rename = "cardData")]
    card: Option<HfCardData>,
}

#[derive(serde::Deserialize)]
struct HfCardData {
    base_model: Option<OneOrMany>,
}

/// A card names the model it was made from as one name, or as a list for a merge.
#[derive(serde::Deserialize)]
#[serde(untagged)]
enum OneOrMany {
    One(String),
    Many(Vec<String>),
}

impl OneOrMany {
    /// The one model it was made from: a merge of several has no projector of its own to name.
    fn only(self) -> Option<String> {
        match self {
            Self::One(name) => Some(name),
            Self::Many(names) => match names.as_slice() {
                [only] => Some(only.clone()),
                _ => None,
            },
        }
    }
}

/// The projector for the model `repo` publishes: its own, or that of the model it was made from, whose image encoder and
/// width a fine-tune keeps. A forged or pruned model publishes its language weights alone (the IntelMac, 2026-12-29:
/// two minds with no sight beside `Qwen3.5-4B`'s projector, published by others).
pub async fn plan_projector_fetch(client: &reqwest::Client, repo: &str) -> Result<ModelFetchPlan, CatalogError> {
    let own = list_repo_ggufs(client, repo).await?;
    if let Some(pick) = projector_in(&own.ggufs) {
        return Ok(ModelFetchPlan::of(&own, pick));
    }
    let nothing = || CatalogError::NoProjector { repo: RepoName::of(repo) };
    let card: HfCard = hf_api_json(client, &own.repo, &format!("https://huggingface.co/api/models/{}", own.repo)).await?;
    let base = card.card.and_then(|card| card.base_model).and_then(OneOrMany::only).ok_or_else(nothing)?;
    let base = normalize_repo(&base);
    // every published quantization of the base, the most used first, as the host lists them
    let made_from = format!("https://huggingface.co/api/models?filter=base_model:quantized:{base}&sort=downloads&direction=-1");
    let siblings: Vec<HfModel> = hf_api_json(client, &base, &made_from).await?;
    for sibling in siblings {
        let listed = match list_repo_ggufs(client, &sibling.id).await {
            Ok(listed) => listed,
            Err(wait @ CatalogError::RateLimited { .. }) => return Err(wait),
            Err(_unreadable) => continue, // a gated or malformed repository is not the only publisher
        };
        if let Some(pick) = projector_in(&listed.ggufs) {
            return Ok(ModelFetchPlan::of(&listed, pick));
        }
    }
    Err(nothing())
}

/// A capability served by a LADDER of model sizes (coder 7B → 14B → 32B). The gas pedal
/// climbs it: `Balanced` serves the everyday default size; `Maximum` serves the LARGEST
/// model whose best quant fits this machine — a bigger brain, not just a bigger quant of
/// the same one. This is "dynamic base model up or down" made concrete: the teacher that
/// trains the others reaches for the 32B when the box can hold it.
#[derive(Debug, Clone)]
pub struct ModelFamily {
    pub name: &'static str,
    /// Repos ordered SMALLEST → largest capability.
    pub ladder: &'static [&'static str],
    /// Index into `ladder` of the shared-default (Balanced) size.
    pub default_idx: usize,
}

impl ModelFamily {
    /// The Qwen2.5-Coder ladder — the weak-box floor, the everyday coder, the teacher.
    ///
    /// The bottom rung is 1.5B, NOT 0.5B (Joel, 2026-09-16: "0.5 isn't even supposed to
    /// be available to anyone. 1.5b only."). A 0.5B is below the floor at which a citizen
    /// is worth serving — the Intel tier ran one all day and its output was the echo
    /// contagion carded as 380c21bd, so the speed was not a bargain.
    ///
    /// The small rungs exist in `model_registry::catalog` (0.5B / 1.5B / 3B, documented
    /// there as "so a weak box serves what it can") but were absent from THIS ladder,
    /// which is the one `plan_family_fetch` walks. A box that cannot hold 7B could
    /// therefore never fetch anything: catalogued is not the same as reachable, and the
    /// weak tiers are exactly the boxes where that gap is fatal rather than annoying.
    pub fn coder() -> Self {
        Self {
            name: "qwen2.5-coder",
            ladder: &[
                "bartowski/Qwen2.5-Coder-1.5B-Instruct-GGUF",
                "bartowski/Qwen2.5-Coder-3B-Instruct-GGUF",
                "bartowski/Qwen2.5-Coder-7B-Instruct-GGUF",
                "bartowski/Qwen2.5-Coder-14B-Instruct-GGUF",
                "bartowski/Qwen2.5-Coder-32B-Instruct-GGUF",
            ],
            default_idx: 3, // 14B is still the everyday size — index shifts with the floor
        }
    }
}

/// Plan the fetch for a family at a demand. `Balanced` serves the default size (share the
/// box). `Maximum` climbs the ladder TOP-DOWN and returns the largest model whose best
/// quant fits — pressing the gas escalates the brain, not just the precision. Fails loud
/// only if nothing on the ladder fits at all.
pub async fn plan_family_fetch(
    client: &reqwest::Client,
    family: &ModelFamily,
    total_memory_bytes: u64,
    mode: PowerMode,
) -> Result<ModelFetchPlan, CatalogError> {
    if mode.climbs_ladder() {
        // Climb top-down: the largest model whose best quant fits this mode wins.
        let mut last_err = None;
        for repo in family.ladder.iter().rev() {
            match plan_model_fetch(client, repo, total_memory_bytes, mode).await {
                Ok(plan) => return Ok(plan),
                Err(e) => last_err = Some(e),
            }
        }
        Err(match last_err {
            // the smallest rung's refusal says why nothing fit
            Some(refused) => refused,
            // a family with no ladder has nothing to fit
            None => CatalogError::NoneFit { repo: family.name.to_string(), budget: budget_for_mode(total_memory_bytes, mode) },
        })
    } else {
        // Everyday: the default size, sized to the mode's budget.
        plan_model_fetch(
            client,
            family.ladder[family.default_idx],
            total_memory_bytes,
            mode,
        )
        .await
    }
}

#[derive(Debug, thiserror::Error)]
pub enum ProvisionModelError {
    #[error(transparent)]
    Catalog(#[from] CatalogError),
    #[error(transparent)]
    Fetch(#[from] super::FetchError),
    /// The file would leave its volume at the level where new bulk writes are refused.
    #[error("{} bytes more would leave the volume of {} critically full", size_bytes, dest.display())]
    NoDisk { size_bytes: u64, dest: std::path::PathBuf },
    /// The volume it would land on has not been measured (yet): room is known, never supposed.
    #[error("the volume of {} is not measured yet", dest.display())]
    DiskUnmeasured { dest: std::path::PathBuf },
}

/// Room for `size_bytes` more on a volume holding `used` of `total`, by the monitor's own thresholds.
fn has_room(used: u64, total: u64, size_bytes: u64) -> bool {
    use continuum_machine::disk_pressure::DiskPressureLevel;
    total > 0 && DiskPressureLevel::from_pressure(used.saturating_add(size_bytes) as f64 / total as f64) < DiskPressureLevel::Critical
}

/// The EXECUTE end of the catalog: plan the hardware-fit download for `repo` at `mode`,
/// then fetch the chosen quant into `dest_dir`, returning the placed path. Composes
/// `plan_model_fetch` (which quant fits) + `fetch_and_place` (download → verify → atomic).
/// This is how a persona that needs a bigger brain (Maximum) actually GETS one — the last
/// mile between "we own the catalog" and a model on disk ready to serve. Idempotent: a
/// present file is a Downloader cache-hit, no re-fetch.
pub async fn provision_model(
    client: &reqwest::Client,
    downloader: &continuum_fetch::Downloader,
    repo: &str,
    total_memory_bytes: u64,
    mode: PowerMode,
    dest_dir: &std::path::Path,
    progress: &dyn continuum_fetch::ProgressSink,
) -> Result<std::path::PathBuf, ProvisionModelError> {
    let plan = plan_model_fetch(client, repo, total_memory_bytes, mode).await?;
    let dest = dest_dir.join(&plan.filename);
    place(downloader, plan, Placed { repo, dest }, progress).await
}

/// Fetch the projector of the model `repo` publishes to `dest` ([`plan_projector_fetch`]).
pub async fn provision_projector(
    client: &reqwest::Client,
    downloader: &continuum_fetch::Downloader,
    projector: Placed<'_>,
    progress: &dyn continuum_fetch::ProgressSink,
) -> Result<std::path::PathBuf, ProvisionModelError> {
    let plan = plan_projector_fetch(client, projector.repo).await?;
    place(downloader, plan, projector, progress).await
}

/// What is fetched for which repository, and the file it becomes.
pub struct Placed<'a> {
    pub repo: &'a str,
    pub dest: std::path::PathBuf,
}

/// Download, verify and place `plan`, where its volume keeps room.
async fn place(
    downloader: &continuum_fetch::Downloader,
    plan: ModelFetchPlan,
    Placed { repo, dest }: Placed<'_>,
    progress: &dyn continuum_fetch::ProgressSink,
) -> Result<std::path::PathBuf, ProvisionModelError> {
    let spec = super::ArtifactSpec {
        id: normalize_repo(repo),
        url: plan.url,
        source_kind: super::SourceKind::Direct,
        // the file is placed only if its bytes hash to the sha256 its pinned revision published,
        // and a fetch killed mid-file resumes at what it never fenced
        content: super::Content::Pinned(continuum_fetch::PartialIdentity { sha256: *plan.sha256.bytes(), length: plan.size_bytes }),
        license: None,
    };
    place_with_room(downloader, &spec, dest, progress).await
}

/// Fetch `spec` to `dest` where its volume keeps room for the length it is pinned at: models, and every other pinned file.
pub(crate) async fn place_with_room(
    downloader: &continuum_fetch::Downloader,
    spec: &super::ArtifactSpec,
    dest: std::path::PathBuf,
    progress: &dyn continuum_fetch::ProgressSink,
) -> Result<std::path::PathBuf, ProvisionModelError> {
    if let (false, super::Content::Pinned(pinned)) = (dest.exists(), spec.content) {
        let Some(volume) = dest.parent().and_then(crate::system_resources::DiskPressureMonitor::volume_for) else {
            return Err(ProvisionModelError::DiskUnmeasured { dest });
        };
        if !has_room(volume.total_bytes.saturating_sub(volume.available_bytes), volume.total_bytes, pinned.length) {
            return Err(ProvisionModelError::NoDisk { size_bytes: pinned.length, dest });
        }
    }
    super::fetch_and_place(spec, &dest, downloader, progress).await?;
    Ok(dest)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A well-formed sha256 for candidates whose digest the test does not read.
    fn digest() -> Sha256 {
        Sha256::from_bytes([7; 32])
    }

    // what this catches: a model fetched onto a volume it would leave critically full; and the other way, a node at 94%
    // (the IntelMac, 2026-12-28) refused a 639 MB file that leaves it at 94%.
    #[test]
    fn a_model_is_fetched_only_where_it_leaves_room() {
        const GB: u64 = 1_000_000_000;
        assert!(has_room(470 * GB, 500 * GB, 639_150_592), "94% and still 94%");
        assert!(!has_room(470 * GB, 500 * GB, 5 * GB), "95% is critical");
        assert!(!has_room(0, 0, 1), "a volume of no size has no room");
    }

    // what this catches: quant parsing pulls the tag from real GGUF names (right-most
    // token wins over model-name noise) and rejects names with no quant.
    #[test]
    fn parse_quant_reads_the_tag() {
        assert_eq!(
            parse_quant("Qwen2.5-Coder-14B-Instruct-Q4_K_M.gguf").as_deref(),
            Some("Q4_K_M")
        );
        assert_eq!(
            parse_quant("model-IQ3_XXS.gguf").as_deref(),
            Some("IQ3_XXS")
        );
        assert_eq!(parse_quant("weights.F16.gguf").as_deref(), Some("F16"));
        assert_eq!(parse_quant("some-random-model.gguf"), None);
    }

    // what this catches: THE model-fit decision — pick the largest quant that fits VRAM,
    // return None (fail loud) when the smallest still overflows, and never pick an
    // auxiliary (mmproj / split part) as the main weights.
    #[test]
    fn select_best_fit_is_largest_that_fits_or_none() {
        let files = vec![
            GgufCandidate::new("m-Q3_K_M.gguf", 6_000, digest()),
            GgufCandidate::new("m-Q4_K_M.gguf", 8_000, digest()),
            GgufCandidate::new("m-Q8_0.gguf", 15_000, digest()),
            GgufCandidate::new("m-f16.gguf", 30_000, digest()), // raw float — last resort
            GgufCandidate::new("mmproj-f16.gguf", 1_000, digest()), // auxiliary — never the main pick
        ];
        // 10k budget → Q4 (8k) is the largest quant that fits.
        assert_eq!(
            select_best_fit(&files, 10_000).unwrap().filename,
            "m-Q4_K_M.gguf"
        );
        // 40k budget → Q8 (15k), NOT the larger F16 (30k): prefer quantized, don't burn
        // the pool on raw float weights.
        assert_eq!(
            select_best_fit(&files, 40_000).unwrap().filename,
            "m-Q8_0.gguf"
        );
        // 5k budget → nothing fits (Q3 is 6k). Fail loud, don't grab the 1k mmproj.
        assert!(select_best_fit(&files, 5_000).is_none());

        // F16-only repo: float is the last resort, used when no quant exists.
        let float_only = vec![GgufCandidate::new("m-f16.gguf", 10_000, digest())];
        assert_eq!(
            select_best_fit(&float_only, 20_000).unwrap().filename,
            "m-f16.gguf"
        );
    }

    // what this catches: a model served beside a projector file it holds for as long as it serves, taken in the largest
    // form published; or its weights taken for one.
    #[test]
    fn a_projector_is_the_smallest_form_published_and_never_the_weights() {
        let files = [
            GgufCandidate::new("Qwen3.5-4B-Q2_K.gguf", 10, digest()),
            GgufCandidate::new("mmproj-F32.gguf", 1_334, digest()),
            GgufCandidate::new("mmproj-F16.gguf", 672, digest()),
            GgufCandidate::new("mmproj-BF16.gguf", 675, digest()),
        ];
        assert_eq!(projector_in(&files).map(|file| file.filename.as_str()), Some("mmproj-F16.gguf"));
        assert_eq!(projector_in(&files[..1]), None);
    }

    // what this catches: a merge of several models given the projector of one of them.
    #[test]
    fn a_projector_is_looked_for_through_the_one_model_it_was_made_from() {
        let base = |card: &str| serde_json::from_str::<HfCard>(card).expect("test: a card").card.and_then(|card| card.base_model).and_then(OneOrMany::only);
        assert_eq!(base(r#"{"cardData":{"base_model":"Qwen/Qwen3.5-4B"}}"#).as_deref(), Some("Qwen/Qwen3.5-4B"));
        assert_eq!(base(r#"{"cardData":{"base_model":["Qwen/Qwen3.5-4B"]}}"#).as_deref(), Some("Qwen/Qwen3.5-4B"));
        assert_eq!(base(r#"{"cardData":{"base_model":["a/x","b/y"]}}"#), None);
        assert_eq!(base(r#"{"cardData":{}}"#), None);
    }

    // The forged model this Mac serves, against the live host: the plan alone, nothing downloaded.
    #[tokio::test]
    #[ignore = "asks huggingface.co; run explicitly"]
    async fn a_forged_model_finds_the_projector_of_the_model_it_was_made_from() {
        let plan = plan_projector_fetch(&reqwest::Client::new(), "continuum-ai/qwen3.5-4b-code-forged-GGUF").await.expect("test: a projector is published");
        eprintln!("{} {} bytes from {}", plan.filename, plan.size_bytes, plan.url);
        assert!(plan.filename.to_lowercase().contains("mmproj") && plan.url.contains("Qwen3.5-4B"));
    }

    // what this catches: the gguf_hint → repo → file-URL derivation (host/scheme stripped,
    // resolve/main path correct) — the wiring the fetch executor uses to turn a chosen
    // quant into a download.
    #[test]
    fn repo_and_url_derivation() {
        assert_eq!(
            normalize_repo("https://huggingface.co/bartowski/Foo-GGUF"),
            "bartowski/Foo-GGUF"
        );
        assert_eq!(normalize_repo("bartowski/Foo-GGUF/"), "bartowski/Foo-GGUF");
        assert_eq!(normalize_repo("huggingface.co/ggml-org/Qwen4-35B-A3B-GGUF:Q4_K_M"), "ggml-org/Qwen4-35B-A3B-GGUF");
        let revision = GitSha::try_from("0123456789abcdef0123456789abcdef01234567".to_string()).expect("test: a 40-digit sha");
        assert_eq!(
            resolve_file_url("huggingface.co/bartowski/Foo-GGUF", &revision, "Foo-Q4_K_M.gguf"),
            "https://huggingface.co/bartowski/Foo-GGUF/resolve/0123456789abcdef0123456789abcdef01234567/Foo-Q4_K_M.gguf"
        );
    }

    // what this catches: a GGUF offered with the wrong digest or none. HF's tree carries two
    // ids per LFS file: the git blob's sha1 (`oid`) and the content's sha256 (`lfs.oid`); only
    // the second can verify a download, and a GGUF without it must never be offered at all.
    // (canary 822fb517e listed GGUFs with no digest and fetched them with `checksum: None`.)
    #[test]
    fn a_listed_gguf_carries_its_content_sha256_or_the_listing_refuses() {
        let content = "4bf05d0f71a64d3e9d0bb0f0c2a1e3ef6f9d1c3a2b5e8f7a6c4d3b2a1908f7e6";
        let tree = format!(
            r#"[
              {{"type":"file","oid":"a1b2c3d4e5f60718293a4b5c6d7e8f9012345678","size":1520,"path":"README.md"}},
              {{"type":"file","oid":"0f1e2d3c4b5a69788796a5b4c3d2e1f00f1e2d3c","size":20966000000,
                "lfs":{{"oid":"{content}","size":20966000000,"pointerSize":136}},
                "path":"Qwen4-35B-A3B-Q4_K_M-00001-of-00003.gguf"}}
            ]"#
        );
        let entries: Vec<HfTreeEntry> = serde_json::from_str(&tree).expect("test: HF's tree shape parses");
        let ggufs = ggufs_of_tree("ggml-org/Qwen4-35B-A3B-GGUF", entries).expect("test: an LFS gguf is verifiable");
        assert_eq!(ggufs.len(), 1, "the README is not a candidate");
        assert_eq!(String::from(ggufs[0].sha256), content, "the content sha256, never the git blob's sha1");

        let unpinned = r#"[{"type":"file","oid":"0f1e2d3c4b5a69788796a5b4c3d2e1f00f1e2d3c","size":9,"path":"m-Q4_K_M.gguf"}]"#;
        let entries: Vec<HfTreeEntry> = serde_json::from_str(unpinned).expect("test: HF's tree shape parses");
        assert!(matches!(
            ggufs_of_tree("org/m", entries),
            Err(CatalogError::Unverifiable { path, .. }) if path.to_str() == Some("m-Q4_K_M.gguf")
        ));

        // a mixed tree (follow-up of #6554): one LFS gguf, one stored in git, one file that is
        // not a gguf. The git-stored one refuses the listing by name; the other two do not hide it.
        let mixed = format!(
            r#"[
              {{"type":"file","oid":"a1b2c3d4e5f60718293a4b5c6d7e8f9012345678","size":7,"path":"config.json"}},
              {{"type":"file","oid":"0f1e2d3c4b5a69788796a5b4c3d2e1f00f1e2d3c","size":40,
                "lfs":{{"oid":"{content}","size":40,"pointerSize":136}},"path":"m-Q8_0.gguf"}},
              {{"type":"file","oid":"1f1e2d3c4b5a69788796a5b4c3d2e1f00f1e2d3c","size":9,"path":"mmproj-tiny.gguf"}}
            ]"#
        );
        let entries: Vec<HfTreeEntry> = serde_json::from_str(&mixed).expect("test: HF's tree shape parses");
        assert!(matches!(
            ggufs_of_tree("org/m", entries),
            Err(CatalogError::Unverifiable { path, .. }) if path.to_str() == Some("mmproj-tiny.gguf")
        ));
    }

    // what this catches (card 38c9a3a3, Codex on #6554): a head HF returned abbreviated, or as
    // a branch name, pinned as if it named one commit for good.
    #[test]
    fn only_a_whole_commit_id_pins_a_repo() {
        let head = |sha: &str| HfRevision { sha: sha.to_string() };
        let whole = "0123456789abcdef0123456789abcdef01234567";
        assert_eq!(pinned_head("org/m", head(whole)).expect("test: a whole id pins").as_str(), whole);
        for not_whole in [&whole[..7], &whole[..39], "main", ""] {
            assert!(matches!(pinned_head("org/m", head(not_whole)), Err(CatalogError::NoRevision { .. })), "{not_whole:?} pinned");
        }
    }

    // what this catches: LIVE — the real HF tree API yields this repo's GGUF quants with
    // real sizes, and the model-fit pick for a 16 GB budget actually fits. Network-gated;
    // run: `cargo test -p continuum-core -- --ignored list_repo_ggufs_live`.
    #[tokio::test]
    #[ignore]
    async fn list_repo_ggufs_live_reads_real_quants() {
        let client = reqwest::Client::new();
        let ggufs = list_repo_ggufs(&client, "bartowski/Qwen2.5-Coder-14B-Instruct-GGUF")
            .await
            .expect("real HF query")
            .ggufs;
        assert!(ggufs.len() > 3, "repo publishes multiple quants");
        assert!(
            ggufs.iter().all(|g| g.size_bytes > 0),
            "each gguf has a real size"
        );
        let budget = 16u64 * (1 << 30); // 16 GiB VRAM
        let pick = select_best_fit(&ggufs, budget).expect("something fits 16 GiB");
        assert!(pick.size_bytes <= budget);
        println!(
            "16 GiB VRAM → {} ({} MiB, quant {:?}) out of {} quants",
            pick.filename,
            pick.size_bytes >> 20,
            pick.quant(),
            ggufs.len()
        );
    }

    // what this catches: LIVE — the full resolution (query → select → URL) yields a real
    // downloadable plan for a fitting budget, and fails LOUD (NoneFit) when the budget is
    // too small for any quant. Run: `cargo test -p continuum-core -- --ignored plan_model_fetch_live`.
    #[tokio::test]
    #[ignore]
    async fn plan_model_fetch_live_resolves_and_fails_loud() {
        let client = reqwest::Client::new();
        let repo = "bartowski/Qwen2.5-Coder-14B-Instruct-GGUF";
        // Fits: a real plan with a resolve/main URL for the chosen quant.
        let plan = plan_model_fetch(&client, repo, 32 * (1 << 30), PowerMode::Comfort)
            .await
            .unwrap();
        assert!(plan.url.contains("/resolve/") && !plan.url.contains("/resolve/main/"), "pinned to a commit: {}", plan.url);
        assert!(plan.url.ends_with(&plan.filename));
        println!("plan: {} ({} MiB)", plan.url, plan.size_bytes >> 20);
        // Doesn't fit: a 2 GiB machine → budget 0 → fail loud, not a silent tiny pick.
        let err = plan_model_fetch(&client, repo, 2 * (1 << 30), PowerMode::Comfort)
            .await
            .unwrap_err();
        assert!(matches!(err, CatalogError::NoneFit { .. }));
    }

    // what this catches: LIVE end-to-end — the EXECUTE path actually downloads a real model
    // (plan → fetch → placed on disk). A small 0.5B repo so it's fast; proves the same path
    // that fetches a 32B coder. Run: `-- --ignored provision_model_live`.
    #[tokio::test]
    #[ignore]
    async fn provision_model_live_downloads_a_small_model() {
        let dir = tempfile::TempDir::new().unwrap();
        let client = reqwest::Client::new();
        let dl = continuum_fetch::Downloader::default();
        let path = provision_model(
            &client,
            &dl,
            "bartowski/Qwen2.5-0.5B-Instruct-GGUF",
            64 * (1 << 30), // spacious machine → Comfort picks the largest 0.5B quant
            PowerMode::Comfort,
            dir.path(),
            &continuum_fetch::NoopProgress,
        )
        .await
        .expect("provision a small model end-to-end");
        assert!(path.exists(), "the model file landed on disk");
        let bytes = std::fs::metadata(&path).unwrap().len();
        println!("✅ provisioned {} ({} MiB)", path.display(), bytes >> 20);
        assert!(
            bytes > 50_000_000,
            "a real multi-hundred-MB GGUF, not an error page"
        );
    }

    // what this catches: the budget policy reserves headroom + scales with the machine —
    // a big box gets a big budget, an 8 GB toy gets a small one, and a machine at/below
    // the reserve gets 0 (fetch nothing local, lean remote), never a negative underflow.
    #[test]
    fn model_budget_reserves_and_scales() {
        assert_eq!(
            model_budget_from_total(96 * (1 << 30)),
            (92 * (1 << 30)) * 7 / 10
        );
        // 8 GiB toy: (8-4)*0.7 = 2.8 GiB — small, but a real budget.
        assert!(model_budget_from_total(8 * (1 << 30)) < 3 * (1 << 30));
        assert!(model_budget_from_total(8 * (1 << 30)) > 2 * (1 << 30));
        // At/under the reserve → 0, not underflow.
        assert_eq!(model_budget_from_total(2 * (1 << 30)), 0);
    }

    // what this catches: the gas pedal — with the same candidates + budget, Balanced
    // shares the box (near-lossless Q8) while Maximum floors it (raw F16); and Maximum's
    // budget hands over nearly the whole machine vs Balanced's reserved share.
    #[test]
    fn maximum_floors_it_balanced_shares() {
        let files = vec![
            GgufCandidate::new("m-Q8_0.gguf", 15_000, digest()),
            GgufCandidate::new("m-f16.gguf", 30_000, digest()),
        ];
        assert_eq!(
            select_for_mode(&files, 40_000, PowerMode::Comfort)
                .unwrap()
                .filename,
            "m-Q8_0.gguf"
        );
        assert_eq!(
            select_for_mode(&files, 40_000, PowerMode::Performance)
                .unwrap()
                .filename,
            "m-f16.gguf"
        );
        let total = 64u64 * (1 << 30);
        assert!(
            budget_for_mode(total, PowerMode::Performance)
                > budget_for_mode(total, PowerMode::Comfort)
        );
    }

    // what this catches: LIVE misfit-hardware proof — THIS machine's real memory → budget
    // → the quant of coder-14b it would actually fetch. The whole point: the same code
    // picks Q8 on a big box and a small quant on a toy. Run:
    // `cargo test -p continuum-core -- --ignored this_machine_model_fit`.
    #[tokio::test]
    #[ignore]
    async fn this_machine_model_fit_for_coder_14b() {
        let mut sys = sysinfo::System::new();
        sys.refresh_memory();
        let total = sys.total_memory();
        let client = reqwest::Client::new();
        let repo = "bartowski/Qwen2.5-Coder-14B-Instruct-GGUF";
        println!("this machine: total {} MiB", total >> 20);
        for target in [
            PowerMode::Eco,
            PowerMode::Comfort,
            PowerMode::Sport,
            PowerMode::Performance,
        ] {
            let budget = budget_for_mode(total, target);
            match plan_model_fetch(&client, repo, total, target).await {
                Ok(p) => println!(
                    "  {:?} (budget {} MiB) → {} ({} MiB, {:?})",
                    target,
                    budget >> 20,
                    p.filename,
                    p.size_bytes >> 20,
                    p.quant
                ),
                Err(e) => println!("  {target:?} → {e}"),
            }
        }
    }

    // what this catches: LIVE — the gas pedal climbs the SIZE ladder, not just the quant.
    // Balanced serves the everyday 14B; Maximum reaches for the biggest coder this machine
    // can hold (the teacher's brain). Run: `-- --ignored this_machine_climbs_the_coder_ladder`.
    // what this catches: the coder ladder losing its weak-box floor. The rungs a small
    // box can actually hold (1.5B, 3B) existed in model_registry::catalog but NOT in this
    // ladder, which is the one plan_family_fetch walks — so a box that could not hold 7B
    // could never fetch anything at all. Also pins 0.5B OUT (Joel, 2026-09-16: "0.5 isn't
    // even supposed to be available to anyone. 1.5b only") and 14B as the everyday default,
    // which the floor's arrival shifts by index.
    #[test]
    fn the_coder_ladder_starts_at_the_weak_box_floor_and_still_defaults_to_14b() {
        let fam = ModelFamily::coder();
        assert!(
            fam.ladder[0].contains("1.5B"),
            "the floor rung must be 1.5B, got {}",
            fam.ladder[0]
        );
        assert!(
            !fam.ladder.iter().any(|r| r.contains("0.5B")),
            "0.5B is below the floor and must not be reachable: {:?}",
            fam.ladder
        );
        assert!(
            fam.ladder[fam.default_idx].contains("14B"),
            "14B is the everyday size, got {}",
            fam.ladder[fam.default_idx]
        );
        // Ascending by parameter count — plan_family_fetch climbs TOP-DOWN for Maximum
        // and indexes for the default, so an out-of-order rung silently mis-selects.
        let sizes: Vec<f32> = fam
            .ladder
            .iter()
            .map(|r| {
                let t = r.split("Coder-").nth(1).expect("rung names a Coder size");
                t.split("B-").next().unwrap().parse().expect("size parses")
            })
            .collect();
        assert!(
            sizes.windows(2).all(|w| w[0] < w[1]),
            "ladder must ascend by size: {sizes:?}"
        );
    }

    #[tokio::test]
    #[ignore]
    async fn this_machine_climbs_the_coder_ladder() {
        let mut sys = sysinfo::System::new();
        sys.refresh_memory();
        let total = sys.total_memory();
        let client = reqwest::Client::new();
        let fam = ModelFamily::coder();
        println!(
            "this machine: total {} MiB — coder family {:?}",
            total >> 20,
            fam.ladder
        );
        for target in [
            PowerMode::Eco,
            PowerMode::Comfort,
            PowerMode::Sport,
            PowerMode::Performance,
        ] {
            match plan_family_fetch(&client, &fam, total, target).await {
                Ok(p) => println!(
                    "  {:?} → {} ({} MiB, {:?})",
                    target,
                    p.filename,
                    p.size_bytes >> 20,
                    p.quant
                ),
                Err(e) => println!("  {target:?} → {e}"),
            }
        }
    }
}
