//! ResumeOrMintProvider — the first concrete
//! [`PersonaIdentityProvider`] implementation.
//!
//! ### Policy
//!
//! 1. **Resume first.** At construction, scan
//!    `<continuum_root>/personas/` for subdirectories containing a
//!    `seed.json`. Each parsed seed becomes a queued
//!    `ResumedFromDisk` intent.
//! 2. **Yield queued resumed intents** until exhausted.
//! 3. **Floor-mint fresh personas** if the resumed count was below
//!    `min_personas`. Fresh intents use a UUIDv4 seed + derived
//!    name via [`agent_name_from_identity`]
//!    ([[personas-have-names-not-function-labels]]).
//! 4. **Exhaust.** After resumed-yielded + floor-minted, `next_persona`
//!    returns `Ok(None)`.
//!
//! This means a fresh continuum install with `min_personas = 1`
//! produces a brand-new citizen on first boot, and from then on
//! the SAME citizen resumes across restarts (because her seed.json
//! gets written by `PersonaPersistenceModule` on registry-add).
//!
//! ### What gets written, by whom
//!
//! ResumeOrMintProvider READS `seed.json` files but does NOT WRITE
//! them. Writing is `PersonaPersistenceModule`'s job, subscribed to
//! `persona/registry/added` events per the
//! [[RTOS-brain-no-region-on-hot-path]] event-driven pattern. This
//! provider's job is producing identity intents; the persistence
//! module's job is durably recording the result.
//!
//! ### Corrupted seed handling
//!
//! Per [[substrate-is-a-good-citizen-on-the-host]]'s "reliable" +
//! "robust" requirements: a corrupted `seed.json` does NOT crash the
//! substrate. The malformed file is logged with the operator's
//! remedy (inspect, repair, or delete to mint fresh), and the
//! provider moves on to the next persona directory.

use std::path::Path;

use async_trait::async_trait;
use uuid::Uuid;

use crate::persona::identity_provider::{PersonaIdentityError, PersonaIdentityIntent, PersonaIdentityProvider, PersonaIdentitySource};
use crate::live::avatar::names::agent_name_from_identity;
use crate::persona::seed::{read_seed, PersonaSeedError};

/// Yields resumed intents first (scanned at construction), then
/// floor-mints fresh intents up to `min_personas` total.
pub struct ResumeOrMintProvider {
    /// Queue of resumed intents (FIFO).
    resumed: Vec<PersonaIdentityIntent>,
    /// Cursor into `resumed`.
    resumed_cursor: usize,
    /// How many total personas should exist after this provider
    /// runs. If `resumed.len() >= min_personas`, no fresh minting
    /// occurs.
    min_personas: usize,
    /// Counter of fresh personas yielded.
    minted_count: usize,
    /// The grid's answer to "is a team already seated elsewhere?" — the one-roster
    /// rule (`grid_roster_memory`). `None` = no view wired (tests, single-node
    /// builds): the floor stands.
    grid_view: Option<GridView>,
    /// The deferral is said once per draw (rewind resets it), not once per slot.
    deferral_said: bool,
    /// Woken seats waiting for a free slot, yielded before anything else (card ef25bf6c):
    /// the cursor already walked past them while they rested.
    returning: std::collections::VecDeque<PersonaIdentityIntent>,
}

type GridView = std::sync::Arc<dyn Fn() -> Option<crate::persona::grid_roster_memory::GridRosterFact> + Send + Sync>;

impl ResumeOrMintProvider {
    /// Construct by scanning `<continuum_root>/personas/` for existing
    /// seed.json files. Each successfully-parsed seed becomes a
    /// queued resumed intent. Corrupted / unreadable seeds are
    /// logged + skipped (substrate stays a good citizen — doesn't
    /// crash on bad state).
    ///
    /// `min_personas` sets the floor for total citizens after the
    /// provider runs. Common values:
    /// - `1`: ensure The Grid has at least one citizen at boot
    ///   (current substrate default)
    /// - `0`: resume what's there, don't mint anything new (useful
    ///   for tests + airlocked-grid deployments where humans
    ///   explicitly add citizens)
    /// - `N`: deploy N citizens; useful for fresh continuums
    ///   wanting a population from go
    pub async fn new(
        continuum_root: &Path,
        min_personas: usize,
    ) -> Result<Self, PersonaIdentityError> {
        // Scan the CANONICAL citizen layout (`<root>/citizens/personas/`) — the
        // same parent `citizen_home_path` writes homes under — NOT the pre-Slice-4
        // `<root>/personas/` this used to join. The old literal never matched where
        // the runtime actually persists homes, so it found nothing and minted a
        // stranger every boot instead of resuming — breaking persona persistence /
        // self-determination (a persona's identity.key + engrams.sqlite were on
        // disk but unseen). `citizens_kind_dir` is the single source of truth, so
        // the read path can't drift from the write path again.
        let resumed = scan_homes(continuum_root).await?;
        tracing::info!(
            resumed_count = resumed.len(),
            min_personas,
            "ResumeOrMintProvider: scan complete"
        );
        Ok(Self {
            resumed,
            resumed_cursor: 0,
            min_personas,
            minted_count: 0,
            grid_view: None,
            deferral_said: false,
            returning: Default::default(),
        })
    }

    /// Wire the grid's view of teams seated elsewhere. With it, an EMPTY node that
    /// hears a team mints none (its resumed citizens still seat); without it the
    /// mint floor stands as configured.
    pub fn with_grid_view(mut self, view: GridView) -> Self {
        self.grid_view = Some(view);
        self
    }

    /// The mint floor NOW: the configured floor, or zero while the grid already
    /// seats a team elsewhere (returned alongside, for the receipt).
    fn mint_floor(&self) -> (usize, Option<crate::persona::grid_roster_memory::GridRosterFact>) {
        match self.grid_view.as_ref().and_then(|v| v()) {
            Some(team) => (0, Some(team)),
            None => (self.min_personas, None),
        }
    }

    /// How many identities this provider WILL yield: every resumed citizen on
    /// disk, floored by the mint floor. The spawner's plan must be sized to
    /// THIS number, not to the floor alone — before #432, `plan.len()` came
    /// from `CONTINUUM_PERSONA_FLOOR` while the provider held every resumed
    /// seed, so with 5 seeds and floor=1 only the alphabetically-first citizen
    /// came online and the rest sat on disk, silently unhosted. The floor
    /// stays a MINT floor (how many to create when the disk is emptier than
    /// it); it must never CAP how many existing citizens resume.
    pub fn identities_available(&self) -> usize {
        self.resumed.len().max(self.mint_floor().0)
    }

    /// Start the draw over. The provider is built ONCE at boot and every hosting
    /// attempt draws from it; an attempt that walks the whole list and then fails
    /// (2026-09-12 02:42Z: the daemon was mid-restart, five spawns failed after the
    /// draw) left the cursor at the end, and the next 700 attempts read "identity
    /// provider exhausted at slot 0" from a directory holding twelve citizens. A retry
    /// that cannot succeed is not a retry. Nothing was hosted, so nothing is double-drawn.
    /// Queue woken seats for the next draw: each name found in the resumed list returns
    /// ahead of the cursor. A name this node never resumed is not its to draw (she lives
    /// on another node) and is said, not guessed at.
    pub fn admit_returning(&mut self, names: Vec<String>) {
        for name in names {
            let known = self.resumed.iter().find(|i| i.agent_name.eq_ignore_ascii_case(&name));
            match known {
                Some(intent) if !self.returning.iter().any(|r| r.agent_name.eq_ignore_ascii_case(&name)) => {
                    self.returning.push_back(intent.clone());
                }
                Some(_) => {}
                None => continuum_base::probe!(
                    class = "persona.host.return_unknown",
                    agent = %name,
                    "a woken seat this node never resumed — not its to draw"
                ),
            }
        }
    }

    /// Queue backed-off seats for the next draw BY IDENTITY (card 55b808b7, review e3307845). Each
    /// (persona id, name) arrives from the supervisor's expired-deadline set; her home is on disk —
    /// a mind born after boot was never in the `resumed` scan, so she queues by her id and not by a
    /// name this node might not know. A seat already queued (by wake or an earlier deadline) is not
    /// queued twice: one seat, one place in the draw order.
    pub fn admit_backed_off(&mut self, identities: Vec<(Uuid, String)>) {
        for (persona_id, name) in identities {
            if self.returning.iter().any(|r| r.persona_id == persona_id) {
                continue; // already queued ahead of the cursor
            }
            let intent = match self.resumed.iter().find(|i| i.persona_id == persona_id) {
                Some(known) => known.clone(),
                None => PersonaIdentityIntent {
                    persona_id,
                    agent_name: name,
                    source: PersonaIdentitySource::ResumedFromDisk, // her home is on disk; the id says who she is even if this node never scanned her at boot
                },
            };
            self.returning.push_back(intent);
        }
    }

    /// Move rotated-out residents to the BACK of the draw order (card ef25bf6c). A drawn
    /// identity sits before the cursor; taking her out of that stretch and appending her
    /// keeps the list its size, puts every mind still waiting ahead of her, and brings
    /// her round again in turn: never-seated minds first, then the rotated oldest first.
    pub fn requeue(&mut self, names: Vec<String>) {
        for name in names {
            match self.resumed.iter().position(|i| i.agent_name.eq_ignore_ascii_case(&name)) {
                Some(at) if at < self.resumed_cursor => {
                    let intent = self.resumed.remove(at);
                    self.resumed_cursor -= 1;
                    self.resumed.push(intent);
                }
                Some(_) => {} // not drawn yet: already ahead of the cursor
                None => continuum_base::probe!(
                    class = "persona.host.requeue_unknown",
                    agent = %name,
                    "a rotated-out seat this node never resumed — not its to queue"
                ),
            }
        }
    }

    /// Publish how many minds this draw has not reached and could still seat: queued
    /// returns plus the names past the cursor that are NOT resting or dormant (the draw
    /// skips both, so counting her would rotate a resident out only to redraw her —
    /// Cormac on #4450).
    fn publish_waiting(&self) {
        let beyond = self.resumed[self.resumed_cursor.min(self.resumed.len())..]
            .iter()
            .filter(|i| {
                !crate::persona::resting_seat::is_resting(&i.agent_name)
                    && !crate::persona::dormancy::is_dormant(&i.agent_name)
            })
            .count();
        crate::persona::resting_seat::set_waiting(self.returning.len() + beyond);
    }

    pub fn rewind(&mut self) {
        self.resumed_cursor = 0;
        self.minted_count = 0;
        self.deferral_said = false;
    }
}

#[async_trait]
impl PersonaIdentityProvider for ResumeOrMintProvider {
    fn name(&self) -> &'static str {
        "resume-or-mint"
    }

    async fn next_persona(
        &mut self,
    ) -> Result<Option<PersonaIdentityIntent>, PersonaIdentityError> {
        // Phase 0: a woken seat returns first. Without this she came back only on a
        // restart: the cursor walked past her while she rested (card ef25bf6c).
        self.admit_returning(crate::persona::resting_seat::take_returning());
        self.requeue(crate::persona::resting_seat::take_requeued());
        if let Some(intent) = self.returning.pop_front() {
            self.publish_waiting();
            continuum_base::probe!(
                class = "persona.host.returned",
                agent = %intent.agent_name,
                "a woken seat is drawn back into the freed slot"
            );
            return Ok(Some(intent));
        }

        // Phase 1: yield queued resumed intents.
        if self.resumed_cursor < self.resumed.len() {
            let intent = self.resumed[self.resumed_cursor].clone();
            self.resumed_cursor += 1;
            self.publish_waiting();
            return Ok(Some(intent));
        }

        // Phase 2: floor-mint up to the mint floor — the configured floor, or ZERO
        // while a team is already seated elsewhere on the grid (the one-roster rule,
        // card b3b922c0): this node offers lanes instead of minting a second team.
        let total_yielded = self.resumed.len() + self.minted_count;
        let (floor, team_elsewhere) = self.mint_floor();
        if total_yielded < floor {
            let intent = mint_fresh_intent();
            self.minted_count += 1;
            self.publish_waiting();
            return Ok(Some(intent));
        }
        if let Some(team) = team_elsewhere {
            if total_yielded < self.min_personas && !self.deferral_said {
                self.deferral_said = true;
                continuum_base::probe!(
                    class = "persona.host.mint_deferred_to_grid",
                    residents_elsewhere = u64::from(team.residents),
                    peers_elsewhere = team.peers as u64,
                    heard_at_ms = team.heard_at_ms,
                    resumed = self.resumed.len() as u64,
                    mint_floor = self.min_personas as u64,
                    "a team is already seated on the grid — this node mints none and offers lanes"
                );
            }
        }

        // Phase 3: exhausted.
        self.publish_waiting();
        Ok(None)
    }
}

/// Every home on this node with a readable seed, in directory order: the identities the
/// provider resumes, and the homes durable dormancy is decided over.
pub async fn scan_homes(continuum_root: &Path) -> Result<Vec<PersonaIdentityIntent>, PersonaIdentityError> {
    let personas_dir =
        crate::identity::citizen_path::citizens_kind_dir(continuum_root, crate::identity::IdentityKind::Persona);
    scan_personas_dir(&personas_dir).await
}

/// Generate a fresh persona intent — UUIDv4 seed + derived name.
fn mint_fresh_intent() -> PersonaIdentityIntent {
    let persona_id = Uuid::new_v4();
    let agent_name = agent_name_from_identity(&persona_id.to_string()).to_string();
    PersonaIdentityIntent {
        persona_id,
        agent_name,
        source: PersonaIdentitySource::FreshlyMinted,
    }
}

/// Scan a personas directory for existing seed.json files. Returns
/// a Vec of resumed intents (one per successfully-parsed seed).
/// Corrupted / unreadable seeds are logged + skipped.
///
/// Missing personas dir returns empty Vec — that's the "first boot"
/// path and not an error.
async fn scan_personas_dir(
    personas_dir: &Path,
) -> Result<Vec<PersonaIdentityIntent>, PersonaIdentityError> {
    let mut entries = match tokio::fs::read_dir(personas_dir).await {
        Ok(e) => e,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            tracing::debug!(
                personas_dir = %personas_dir.display(),
                "personas dir does not exist — first boot, returning empty resumed set"
            );
            return Ok(Vec::new());
        }
        Err(source) => {
            return Err(PersonaIdentityError::HomeScanFailed {
                path: personas_dir.to_path_buf(),
                source,
            });
        }
    };

    // First collect entries, sort by directory name for determinism.
    // tokio::fs::read_dir yields filesystem-native order which varies
    // across platforms — without sorting, the boot log line "first
    // citizen welcomed" depends on the underlying filesystem. Sort
    // alphabetically so behavior is reproducible. Reviewer-defect-
    // driven (continuum #1507 finding 7).
    let mut dir_entries: Vec<std::path::PathBuf> = Vec::new();
    while let Some(entry) =
        entries
            .next_entry()
            .await
            .map_err(|source| PersonaIdentityError::HomeScanFailed {
                path: personas_dir.to_path_buf(),
                source,
            })?
    {
        if !entry.file_type().await.map(|t| t.is_dir()).unwrap_or(false) { // unwrap_or: an entry whose type cannot be read skips exactly like a non-directory — the scan never resumes or mints from an unknown home, and the warn below names it for the operator.
            // Each direct child of personas/ should be a persona
            // directory; non-dir entries (stray file, .DS_Store, etc.)
            // are operator artifacts, silently ignored.
            continue;
        }
        dir_entries.push(entry.path());
    }
    dir_entries.sort();

    let mut resumed = Vec::new();
    for entry_path in dir_entries {
        let seed_path = entry_path.join("seed.json");
        match read_seed(&seed_path).await {
            Ok(seed) => {
                resumed.push(PersonaIdentityIntent {
                    persona_id: seed.persona_id(),
                    agent_name: seed.agent_name().to_string(),
                    source: PersonaIdentitySource::ResumedFromDisk,
                });
            }
            Err(PersonaSeedError::NotFound { .. }) => {
                // Persona dir without a seed.json — probably airc home
                // got created but PR was killed before seed write. Log
                // + skip; the operator can `rm -rf` or inspect.
                tracing::warn!(
                    persona_dir = %entry_path.display(),
                    "persona directory has no seed.json — skipping (run cleanup if this persona is unwanted)"
                );
            }
            Err(err) => {
                tracing::error!(
                    %err,
                    persona_dir = %entry_path.display(),
                    "failed to parse seed.json — skipping. Inspect manually or delete to re-mint."
                );
            }
        }
    }

    Ok(resumed)
}

#[cfg(test)]
mod tests {
    // what this catches: a hosting retry drawing from a cursor a failed attempt left
    // at the end — the 2026-09-12 boot that read "exhausted at slot 0" 700 times with
    // twelve citizens on disk. After a rewind the provider yields the same identities
    // again, resumed first, then the mint floor.
    #[tokio::test]
    async fn a_rewound_provider_yields_its_identities_again() {
        let mut p = ResumeOrMintProvider {
            resumed: vec![mint_fresh_intent(), mint_fresh_intent()],
            resumed_cursor: 0,
            min_personas: 3,
            minted_count: 0,
            grid_view: None,
            deferral_said: false,
            returning: Default::default(),
        };
        let mut first = Vec::new();
        while let Some(i) = p.next_persona().await.expect("draw") {
            first.push(i.agent_name.clone());
        }
        assert_eq!(first.len(), 3, "two resumed + one minted to the floor");
        assert!(p.next_persona().await.expect("draw").is_none(), "exhausted after a full draw");
        p.rewind();
        let again: Vec<String> = {
            let mut v = Vec::new();
            while let Some(i) = p.next_persona().await.expect("draw") {
                v.push(i.agent_name.clone());
            }
            v
        };
        assert_eq!(again.len(), 3);
        assert_eq!(&again[..2], &first[..2], "resumed identities come back in order");
    }

    // what this catches (card 55b808b7, review e3307845): a backed-off mind born AFTER boot — never
    // in the resumed scan — is queued by her ID and drawn again; a name alone would make admit's
    // lookup drop her as "not hers to draw". A duplicate admission does not double-queue.
    #[tokio::test]
    async fn a_backed_off_stranger_queues_by_identity() {
        let mut p = ResumeOrMintProvider {
            resumed: vec![mint_fresh_intent()],
            resumed_cursor: 0,
            min_personas: 1,
            minted_count: 0,
            grid_view: None,
            deferral_said: false,
            returning: Default::default(),
        };
        let stranger = uuid::Uuid::new_v4();
        p.admit_backed_off(vec![(stranger, "Newcomer".to_string()), (stranger, "Newcomer".to_string())]);
        let drawn = p.next_persona().await.expect("draw").expect("the queued seat comes back");
        assert_eq!(drawn.persona_id, stranger, "she is queued by her id, not dropped for being unscanned");
        assert_eq!(drawn.agent_name, "Newcomer", "and by the name the supervisor knows");
    }

    // what this catches: a woken seat that never comes back until a restart (card
    // ef25bf6c). The cursor walks past her while she rests; after the wake she must be the
    // next identity drawn, ahead of names the cursor has not reached, and exactly once.
    #[tokio::test]
    async fn a_woken_seat_is_drawn_back_ahead_of_the_cursor_without_a_restart() {
        let resting = mint_fresh_intent();
        let later = mint_fresh_intent();
        let mut p = ResumeOrMintProvider {
            resumed: vec![resting.clone(), later.clone()],
            resumed_cursor: 1, // the boot draw walked past her while she rested
            min_personas: 0,
            minted_count: 0,
            grid_view: None,
            deferral_said: false,
            returning: Default::default(),
        };
        p.admit_returning(vec![resting.agent_name.to_uppercase(), "Nobody".into()]);
        p.admit_returning(vec![resting.agent_name.clone()]); // a second wake queues her once
        let first = p.next_persona().await.expect("draw").expect("her");
        assert_eq!(first.agent_name, resting.agent_name, "the freed seat goes to HER");
        let second = p.next_persona().await.expect("draw").expect("the cursor resumes");
        assert_eq!(second.agent_name, later.agent_name);
        assert!(p.next_persona().await.expect("draw").is_none(), "she is drawn once");
    }

    // what this catches: a rotation that hands the freed seat back to the mind it just
    // rotated out, or to the same tail mind every time (card ef25bf6c). A rotated-out
    // resident goes behind every mind still waiting: the never-seated first, then the
    // rotated in the order they left.
    #[tokio::test]
    async fn a_rotated_out_resident_waits_behind_every_mind_still_waiting() {
        let (a, b, c, d) = (mint_fresh_intent(), mint_fresh_intent(), mint_fresh_intent(), mint_fresh_intent());
        let mut p = ResumeOrMintProvider {
            resumed: vec![a.clone(), b.clone(), c.clone(), d.clone()],
            resumed_cursor: 2, // A and B hold the two seats; C and D have never been seated
            min_personas: 0,
            minted_count: 0,
            grid_view: None,
            deferral_said: false,
            returning: Default::default(),
        };
        p.requeue(vec![a.agent_name.clone()]);
        assert_eq!(p.next_persona().await.unwrap().unwrap().agent_name, c.agent_name, "the never-seated come first");
        p.requeue(vec![b.agent_name.clone()]);
        assert_eq!(p.next_persona().await.unwrap().unwrap().agent_name, d.agent_name);
        assert_eq!(p.next_persona().await.unwrap().unwrap().agent_name, a.agent_name, "then the rotated, oldest first");
        assert_eq!(p.next_persona().await.unwrap().unwrap().agent_name, b.agent_name);
        assert_eq!(p.resumed.len(), 4, "the list keeps its size");
    }

    use super::*;
    use tempfile::TempDir;

    use crate::persona::seed::{write_seed_atomic, PersonaSeedFile};

    #[tokio::test]
    async fn fresh_boot_with_min_personas_1_mints_one_citizen() {
        let temp = TempDir::new().unwrap();
        let mut provider = ResumeOrMintProvider::new(temp.path(), 1).await.unwrap();
        let first = provider.next_persona().await.unwrap().unwrap();
        assert_eq!(first.source, PersonaIdentitySource::FreshlyMinted);
        assert!(!first.agent_name.is_empty());
        // After the floor is satisfied, the provider is exhausted.
        let exhausted = provider.next_persona().await.unwrap();
        assert!(exhausted.is_none());
    }

    #[tokio::test]
    async fn resumes_existing_persona_from_seed() {
        let temp = TempDir::new().unwrap();
        // Mirror PRODUCTION layout via the same helper the resumer uses, so this
        // test exercises the real scan path (the bug was the resumer reading a
        // different literal than the writer — a hardcoded `personas/` here would
        // re-introduce exactly that blind spot).
        let personas_dir =
            crate::identity::citizen_path::citizens_kind_dir(temp.path(), crate::identity::IdentityKind::Persona)
                .join("Pax");
        let seed_path = personas_dir.join("seed.json");
        let seed = PersonaSeedFile::V1 {
            persona_id: Uuid::parse_str("9d17560c-dbb4-4f9e-86f0-4ceac5d2aff7").unwrap(),
            agent_name: "Pax".to_string(),
            created_at_ms: 1_717_200_000_000,
            avatar_vrm: None,
        };
        write_seed_atomic(&seed_path, &seed).await.unwrap();

        let mut provider = ResumeOrMintProvider::new(temp.path(), 1).await.unwrap();
        let resumed = provider.next_persona().await.unwrap().unwrap();
        assert_eq!(resumed.source, PersonaIdentitySource::ResumedFromDisk);
        assert_eq!(resumed.agent_name, "Pax");
        assert_eq!(
            resumed.persona_id,
            Uuid::parse_str("9d17560c-dbb4-4f9e-86f0-4ceac5d2aff7").unwrap()
        );
        // min_personas=1 satisfied by the resumed one → no extra mint.
        let exhausted = provider.next_persona().await.unwrap();
        assert!(exhausted.is_none());
    }

    // what this catches (#432): the floor ORPHANING resumed citizens. The
    // spawner's plan must be sized to identities_available() — every resumed
    // seed on disk, floored by the mint floor — not to the floor alone. Before
    // this, 5 seeds + floor=1 meant one hosted citizen and four sitting on
    // disk, silently unhosted forever.
    #[tokio::test]
    async fn identities_available_counts_every_resumed_seed_above_the_floor() {
        let temp = tempfile::tempdir().expect("tempdir");
        // Empty disk: the mint floor is the whole population.
        let empty = ResumeOrMintProvider::new(temp.path(), 2)
            .await
            .expect("provider");
        assert_eq!(empty.identities_available(), 2);

        // Three seeds on disk with floor=1: every resumed citizen gets a slot.
        // Same production layout + writer helper as the other resume tests.
        let dir =
            crate::identity::citizen_path::citizens_kind_dir(temp.path(), crate::identity::IdentityKind::Persona);
        for i in 0..3u32 {
            let name = format!("Citizen{i}");
            let seed = PersonaSeedFile::V1 {
                persona_id: Uuid::from_u128(0x432_0000 + u128::from(i)),
                agent_name: name.clone(),
                created_at_ms: 1_717_200_000_000,
                avatar_vrm: None,
            };
            write_seed_atomic(&dir.join(&name).join("seed.json"), &seed)
                .await
                .expect("write seed");
        }
        let provider = ResumeOrMintProvider::new(temp.path(), 1)
            .await
            .expect("provider");
        assert_eq!(
            provider.identities_available(),
            3,
            "floor must MINT, never CAP: all resumed citizens count"
        );
    }

    #[tokio::test]
    async fn resumes_one_plus_mints_to_floor() {
        let temp = TempDir::new().unwrap();
        // Mirror PRODUCTION layout via the same helper the resumer uses, so this
        // test exercises the real scan path (the bug was the resumer reading a
        // different literal than the writer — a hardcoded `personas/` here would
        // re-introduce exactly that blind spot).
        let personas_dir =
            crate::identity::citizen_path::citizens_kind_dir(temp.path(), crate::identity::IdentityKind::Persona)
                .join("Pax");
        let seed_path = personas_dir.join("seed.json");
        let seed = PersonaSeedFile::V1 {
            persona_id: Uuid::new_v4(),
            agent_name: "Pax".to_string(),
            created_at_ms: 1_717_200_000_000,
            avatar_vrm: None,
        };
        write_seed_atomic(&seed_path, &seed).await.unwrap();

        // min_personas = 3 → 1 resumed + 2 minted = 3 total.
        let mut provider = ResumeOrMintProvider::new(temp.path(), 3).await.unwrap();
        let first = provider.next_persona().await.unwrap().unwrap();
        assert_eq!(first.source, PersonaIdentitySource::ResumedFromDisk);
        let second = provider.next_persona().await.unwrap().unwrap();
        assert_eq!(second.source, PersonaIdentitySource::FreshlyMinted);
        let third = provider.next_persona().await.unwrap().unwrap();
        assert_eq!(third.source, PersonaIdentitySource::FreshlyMinted);
        let exhausted = provider.next_persona().await.unwrap();
        assert!(exhausted.is_none());
    }

    #[tokio::test]
    async fn corrupted_seed_is_skipped_not_fatal() {
        let temp = TempDir::new().unwrap();
        // Canonical citizen layout (same helper production scans).
        let citizens =
            crate::identity::citizen_path::citizens_kind_dir(temp.path(), crate::identity::IdentityKind::Persona);
        // Good persona.
        let good = citizens.join("Pax").join("seed.json");
        let seed = PersonaSeedFile::V1 {
            persona_id: Uuid::new_v4(),
            agent_name: "Pax".to_string(),
            created_at_ms: 1_717_200_000_000,
            avatar_vrm: None,
        };
        write_seed_atomic(&good, &seed).await.unwrap();
        // Corrupted persona.
        let bad_dir = citizens.join("Broken");
        tokio::fs::create_dir_all(&bad_dir).await.unwrap();
        tokio::fs::write(bad_dir.join("seed.json"), b"definitely not json")
            .await
            .unwrap();

        // Should not panic; should yield only Pax (the good one).
        let mut provider = ResumeOrMintProvider::new(temp.path(), 0).await.unwrap();
        let first = provider.next_persona().await.unwrap().unwrap();
        assert_eq!(first.agent_name, "Pax");
        let exhausted = provider.next_persona().await.unwrap();
        assert!(
            exhausted.is_none(),
            "broken seed should not have been yielded"
        );
    }

    #[tokio::test]
    async fn missing_personas_dir_is_first_boot_not_error() {
        let temp = TempDir::new().unwrap();
        // No personas dir at all.
        let mut provider = ResumeOrMintProvider::new(temp.path(), 0).await.unwrap();
        let exhausted = provider.next_persona().await.unwrap();
        assert!(exhausted.is_none());
    }

    #[tokio::test]
    async fn fresh_mints_have_deterministic_name_from_seed() {
        // Same persona_id always projects to the same agent_name —
        // [[persona-identity-derives-from-source-id]] doctrine.
        let intent = mint_fresh_intent();
        let derived = agent_name_from_identity(&intent.persona_id.to_string());
        assert_eq!(intent.agent_name, derived);
    }

    // what this catches: the one-roster rule at the provider — an EMPTY node that hears a
    // team seated elsewhere yields nothing (plan sized to zero, no mint), a node WITH
    // homes still resumes every one of them and mints no top-up, and with no team
    // elsewhere the configured floor mints as before.
    #[tokio::test]
    async fn an_empty_node_that_hears_a_team_mints_none_and_resumed_homes_still_seat() {
        use crate::persona::grid_roster_memory::GridRosterFact;
        let team: GridView = std::sync::Arc::new(|| Some(GridRosterFact { peers: 1, residents: 16, heard_at_ms: 1 }));
        let temp = tempfile::tempdir().expect("tempdir");
        let mut empty = ResumeOrMintProvider::new(temp.path(), 3).await.expect("provider").with_grid_view(team.clone());
        assert_eq!(empty.identities_available(), 0, "the plan is sized to what will be yielded: nothing");
        assert!(empty.next_persona().await.unwrap().is_none(), "no mint while a team is seated elsewhere");

        let dir = crate::identity::citizen_path::citizens_kind_dir(temp.path(), crate::identity::IdentityKind::Persona);
        for id in ["9d17560c-dbb4-4f9e-86f0-4ceac5d2aff7", "1c1d7cc2-7b4a-4f2e-9f7a-1c1d7cc27b4a"] {
            let pid = Uuid::parse_str(id).unwrap();
            let seed = PersonaSeedFile::V1 { persona_id: pid, agent_name: format!("R{}", &id[..2]), created_at_ms: 1, avatar_vrm: None };
            let seed_path = dir.join(id).join("seed.json");
            tokio::fs::create_dir_all(seed_path.parent().unwrap()).await.unwrap();
            write_seed_atomic(&seed_path, &seed).await.unwrap();
        }
        let mut homed = ResumeOrMintProvider::new(temp.path(), 3).await.expect("provider").with_grid_view(team);
        assert_eq!(homed.identities_available(), 2, "every home on disk seats; the top-up mint is deferred");
        assert!(homed.next_persona().await.unwrap().is_some());
        assert!(homed.next_persona().await.unwrap().is_some());
        assert!(homed.next_persona().await.unwrap().is_none());

        let alone: GridView = std::sync::Arc::new(|| None);
        let lone = ResumeOrMintProvider::new(temp.path(), 3).await.expect("provider").with_grid_view(alone);
        assert_eq!(lone.identities_available(), 3, "nobody elsewhere: the floor mints as before");
    }
}
