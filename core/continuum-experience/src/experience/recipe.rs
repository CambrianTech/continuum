//! Recipe-as-data authoring surface for the Join Contract — the "author once,
//! extend indefinitely" seam. A room's [`Experience`] manifest is authored as
//! DATA (`recipes/*.json`), not a hand-written Rust builder; a new experience is a
//! new recipe entry, **zero code**.
//!
//! The recipe carries only what an author legitimately owns — `purpose`, `regions`,
//! the verbs (`affordances` as `{verb, command}`), and an optional `layout`. It does
//! NOT carry:
//! - **`who_may`** — authorization is *computed* from the live ACL at
//!   [`ExperienceRecipe::project`] time (`acl::required_trust`), so an authored
//!   manifest can never advertise a trust tier the door doesn't enforce
//!   (`[[fallbacks-are-illegal-fail-loud]]` sibling: trust is derived at the seam,
//!   never hand-set).
//! - **`membership`** — that is live roster state, filled by the runtime, not the
//!   author.
//!
//! This keeps the ACL invariant that [`Experience`]'s tests pin: `who_may` always
//! equals `required_trust(command)`, whether the manifest was hand-built or loaded
//! from recipe JSON.

use serde::{Deserialize, Serialize};
use ts_rs::TS;
use uuid::Uuid;

use super::{Affordance, Experience, Layout, Member, ProofSpec, Region};

/// Stable identity for a recipe. Task #274.
///
/// A newtype rather than a bare `Uuid` so a recipe id can never be passed where a
/// room id, peer id, or card id is expected — the same discipline #396 is applying
/// to airc identities. Serializes as a plain UUID string, so authored JSON stays
/// readable and hand-editable.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize, TS, schemars::JsonSchema)]
#[ts(
    export,
    export_to = "../../../protocol/typescript/experience/RecipeId.ts"
)]
#[serde(transparent)]
pub struct RecipeId(#[ts(type = "string")] pub Uuid);

impl RecipeId {
    /// Build from a literal — how `shipped::` constants are authored, so the
    /// prod-critical set is `const`-nameable and never a magic string in core code.
    pub const fn from_u128(value: u128) -> Self {
        Self(Uuid::from_u128(value))
    }

    pub fn as_uuid(&self) -> Uuid {
        self.0
    }

    /// The identity an authored recipe gets when its file names no `id`.
    ///
    /// A real RFC 4122 v5 UUID under a fixed namespace — deterministic, so every
    /// node that loads the same authored file derives the same identity without
    /// coordinating, and collision-resistant, unlike the readable stems a human
    /// (or a model) reaches for when inventing an id by hand.
    pub fn derived_from_purpose(purpose: &str) -> Self {
        Self(Uuid::new_v5(&RECIPE_NAMESPACE, purpose.as_bytes()))
    }
}

/// The v5 namespace all purpose-derived recipe ids live under. Itself a genuine v4,
/// generated once and frozen: changing it re-identifies every derived recipe.
const RECIPE_NAMESPACE: Uuid = Uuid::from_u128(0x2a9a1f1e_8bd2_4a56_9c0f_7d3f1a4e6b85);

impl std::fmt::Display for RecipeId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.0)
    }
}

/// Recipes authored before `version` existed are revision 1, not revision 0 — a
/// recipe that exists has shipped at least once.
fn default_version() -> u32 {
    1
}

/// The authored, data-only shape of an [`Experience`] — everything a recipe owns,
/// nothing the system computes. Projected to a full manifest by [`Self::project`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS, schemars::JsonSchema)]
#[ts(
    export,
    export_to = "../../../protocol/typescript/experience/ExperienceRecipe.ts"
)]
#[serde(rename_all = "camelCase")]
pub struct ExperienceRecipe {
    /// Stable identity. Task #274.
    ///
    /// Recipes are open — shipped in the binary, authored on disk, installed at
    /// runtime, GENERATED on the fly — so identity cannot be a Rust enum and must
    /// not be a name. `purpose` used to carry identity AND taxonomy at once, which
    /// is why `benchmark` (a family) and `benchmark/hard-rs` (an instance) were
    /// indistinguishable and why a room could bind to a purpose that resolves to
    /// nothing and silently render as plain chat.
    ///
    /// Deliberately NOT a content hash: a shipped recipe is prod-critical and
    /// long-lived, so a bugfix to `chat.json` must not orphan every chat room in
    /// existence. Identity survives content edits. Reproducibility lives in the RUN
    /// RECEIPT instead — `(recipe_id, version, content_hash)` — which is what pins
    /// the exact bytes an exam was administered under without making identity
    /// brittle. Same split forge-alloy uses for models.
    pub id: RecipeId,

    /// Which revision of this recipe. Bumped on install when the id already exists,
    /// so a room's receipt can name the revision it ran under.
    #[serde(default = "default_version")]
    pub version: u32,

    /// The activity nature — the content-dispatch key and this recipe's table key.
    ///
    /// As of #274 this is a hierarchical LABEL (`benchmark/hard-rs`,
    /// `academy/bench/swe-lite`), not identity: it groups for discovery and drives
    /// UI sectioning, while [`Self::id`] is what anything resolves by.
    pub purpose: String,
    /// The regions this room surfaces (authored verbatim — regions carry no
    /// computed fields).
    pub regions: Vec<Region>,
    /// The verbs available, authored as intent (`{verb, command, proves?}`); each
    /// gains its computed `who_may` at projection.
    #[serde(default)]
    pub affordances: Vec<AffordanceRecipe>,
    /// The parameters this recipe accepts (#433) — typed knobs with EASY
    /// DEFAULTS, so a zero-arg `activity/spawn` always works while callers can
    /// target anything dynamic (suite, instances, team, budget…). Declared as
    /// DATA in the recipe JSON: authoring a parameterized activity is a file,
    /// zero code. Empty (the default) means the recipe takes no parameters.
    #[serde(default)]
    #[ts(type = "Record<string, ParamDecl>")]
    pub params: std::collections::BTreeMap<String, ParamDecl>,
    /// The resident citizens this experience wants HOSTED — the roster as
    /// authored DATA (#430). The DEFAULT experience's citizens are the node's
    /// resident population: what the persona spawner plans at boot, replacing
    /// the hardcoded `plan_for_tier` role vec. Empty (the default) means this
    /// experience declares no residents — for most activity recipes that is
    /// the ordinary state; membership is live roster state, not authorship.
    #[serde(default)]
    pub citizens: Vec<CitizenRecipe>,
    /// What this activity DOES — a pipeline of command invocations, walked by
    /// [`crate::recipe::PipelineExecutor`], the executor that already exists.
    ///
    /// Before this field an activity recipe could describe a room and nothing
    /// else, so every activity with real behaviour (benchmarks, the forge, a
    /// training cycle) had to be Rust, with its own store and its own loader —
    /// three systems called "recipe", none of them complete. See
    /// docs/architecture/RECIPES-ARE-THREE-SYSTEMS-THAT-NEVER-MEET.md.
    ///
    /// Empty (the default) is the ordinary state: a chat room, a profile page, a
    /// theme pane are regions and nothing more. Steps are ordinary discoverable
    /// commands — the extension surface is the command system itself, never a new
    /// field here.
    #[serde(default)]
    pub pipeline: Vec<crate::recipe::types::RecipeStep>,

    /// Optional explicit composition (level-3 layout). Omitted → organic placement.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub layout: Option<Layout>,
    /// The default top-level BASE this recipe's activities root under, by what the
    /// activity IS (Joel 2026-09-03: "The academy. Think of what the word means. It's for
    /// learning. Now for other stuff: not inside academy."). The shipped bases are
    /// `academy` (learning by purpose: benchmark rounds, training, exams, curricula),
    /// `projects`, `commons`, `personal`; any room may technically root from any base
    /// path — the defaults are the ship, not a rule in code. `None` = the activity roots
    /// wherever it was spawned from. A SUB-activity's parent is always the activity
    /// that spawned it, never the base.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub base: Option<String>,
}

/// One declared recipe parameter (#433). The DEFAULT is also the TYPE
/// declaration: a supplied value must carry the same JSON type as the default,
/// and a parameter cannot be authored WITHOUT a default — so "a zero-arg spawn
/// always works" holds by construction, not by review. Richer shapes (member
/// lists, durations) arrive as conventions over these JSON types when the
/// activities that need them land; the schema stays this small on purpose.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS, schemars::JsonSchema)]
#[ts(
    export,
    export_to = "../../../protocol/typescript/experience/ParamDecl.ts"
)]
#[serde(rename_all = "camelCase")]
pub struct ParamDecl {
    /// The default value — applied when the caller omits the param, and the
    /// authority on the param's TYPE (a supplied value of a different JSON
    /// type is refused at spawn).
    #[ts(type = "unknown")]
    pub default: serde_json::Value,
    /// What this knob does, for the refusal message and the catalog.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub doc: String,
}

/// One resident citizen an experience declares (#430) — a ROLE, not an
/// identity. Identity (peer_id, name) is minted or resumed by the identity
/// provider at hosting time; the MODEL is the serving daemon's per-host
/// decision. A recipe authoring a device-specific model id would make the
/// recipe non-portable across the grid, so the role is all it declares.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS, schemars::JsonSchema)]
#[ts(
    export,
    export_to = "../../../protocol/typescript/experience/CitizenRecipe.ts"
)]
#[serde(rename_all = "camelCase")]
pub struct CitizenRecipe {
    /// Role identifier (snake_case: `helper`, `coder`, `sentinel`, …) —
    /// `experience::role::RoleId`'s own serde form.
    #[ts(type = "string")]
    pub role: crate::experience::role::RoleId,
    /// What one of this citizen's turns NEEDS of a lane — the grid allocator's
    /// requirement for the role (card 10bba591; Joel: never a constant of our grid, a
    /// declared input). Absent = unmeasured: the residents' measured typical prompt
    /// stands as the window, any model qualifies, decode is not judged.
    #[serde(default)]
    #[ts(optional)]
    pub requirement: Option<CitizenRequirement>,
}

/// A role's declared lane requirement — the recipe's word on what a seat must hold
/// before one of its minds sits there (continuum-mind's `cognition::grid_allocation::Requirement`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS, schemars::JsonSchema)]
#[ts(
    export,
    export_to = "../../../protocol/typescript/experience/CitizenRequirement.ts"
)]
#[serde(rename_all = "camelCase")]
pub struct CitizenRequirement {
    /// Tokens one turn of this role needs (a real coding turn, a chat turn).
    pub window_tokens: u32,
    /// The least capable model this role is competent on, on the footprint rank scale
    /// (`ModelFootprint::capability_rank`: a measured score — the AA index, 27B ≈ 42 —
    /// else the weights-GB proxy, +2 for tool use, capped at 40); 0 = any. A coder
    /// activity declares its tier here: 12 = a 27B-class Q4 base (16.5 GB → 18) or a
    /// measured score above it; a 1.5B (1 GB → 3), 7B (4.7 GB → 6) or 14B Q4 (9 GB → 11)
    /// CPU seat never holds a coder (card ccb316a7; Cormac on #4416: the floor sits
    /// BELOW the 27B's own proxy, or no seat holds a coder at all).
    #[serde(default)]
    pub min_capability: u8,
    /// Per-stream decode below this is not a seat; absent = not judged.
    #[serde(default)]
    #[ts(optional)]
    pub decode_floor_tps: Option<f32>,
}

/// The authored shape of an [`Affordance`] — the verb and its command plus the
/// proof its result yields. `who_may` is intentionally ABSENT: it is computed from
/// the ACL at projection so authorization can never be forged in a recipe.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS, schemars::JsonSchema)]
#[ts(
    export,
    export_to = "../../../protocol/typescript/experience/AffordanceRecipe.ts"
)]
#[serde(rename_all = "camelCase")]
pub struct AffordanceRecipe {
    /// The user-facing verb.
    pub verb: String,
    /// The command URI this affordance fires.
    pub command: String,
    /// What proof the result yields. Defaults to [`ProofSpec::None`].
    #[serde(default)]
    pub proves: ProofSpec,
}

impl ExperienceRecipe {
    /// Parse a recipe from its JSON text (an embedded `recipes/*.json` or a loaded
    /// recipe file). Fails loud on malformed data — a broken embedded recipe is a
    /// build-time authoring bug, caught by the tests.
    pub fn from_json(json: &str) -> Result<Self, serde_json::Error> {
        let mut value: serde_json::Value = serde_json::from_str(json)?;

        // An author writing a recipe file must never have to hand-mint a UUID —
        // "author a file, zero code" includes zero `uuidgen`. A recipe that arrives
        // without an id gets one DERIVED from its purpose (RFC 4122 v5), so the
        // same authored file resolves to the same identity on every node that ever
        // loads it. That determinism is what makes it safe across a partition: two
        // machines that independently load the same file agree, with nothing to
        // reconcile. A recipe that DOES carry an id keeps it verbatim — shipped
        // recipes pin theirs so identity survives a purpose rename.
        if let Some(object) = value.as_object_mut() {
            if !object.contains_key("id") {
                if let Some(purpose) = object.get("purpose").and_then(|p| p.as_str()) {
                    let derived = RecipeId::derived_from_purpose(purpose);
                    object.insert("id".into(), serde_json::json!(derived.to_string()));
                }
                // No purpose either → fall through and let serde report the missing
                // field, which names the real authoring error.
            }
        }

        serde_json::from_value(value) // boundary: the authored recipe file on disk — every node loads the same JSON text through this one crossing
    }

    /// Project this authored recipe into a live [`Experience`]: compute each
    /// affordance's `who_may` from the ACL and attach the runtime `membership`.
    /// This is the `RoomPurposeSource → Experience` projection made concrete — the
    /// data becomes the manifest, with authorization and roster supplied by the
    /// system, never the author.
    pub fn project(self, membership: Vec<Member>) -> Experience {
        Experience {
            purpose: self.purpose,
            regions: self.regions,
            affordances: self
                .affordances
                .into_iter()
                .map(|a| Affordance::for_command(&a.verb, &a.command).proving(a.proves))
                .collect(),
            membership,
            layout: self.layout,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every shipped recipe file parses as strict JSON.
    // what this catches: trailing data past the object — a shell fragment left inside a
    // generated file (the benchmark-team-round send-back, card 854c1200) — is inert to
    // every test that never reads recipes/, and fatal at first adoption when
    // Recipe::from_json's serde_json::from_str refuses it. The loader is strict; the
    // directory must be too.
    #[test]
    fn every_shipped_recipe_file_is_strict_json() {
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src/experience/recipes");
        let mut checked = 0;
        for entry in std::fs::read_dir(&dir).expect("the recipes directory is readable") {
            let path = entry.expect("a dir entry").path();
            if path.extension().and_then(|e| e.to_str()) != Some("json") {
                continue;
            }
            let contents = std::fs::read_to_string(&path).expect("a recipe file is readable");
            match serde_json::from_str::<serde_json::Value>(&contents) {
                Ok(_) => {}
                Err(e) => panic!("{} is not strict JSON: {e}", path.display()),
            }
            checked += 1;
        }
        assert!(checked >= 1, "no recipe files found under {}", dir.display());
    }

    #[test]
    fn an_activity_recipe_carries_a_pipeline_of_ordinary_commands() {
        // what this catches: before S0 an activity recipe could describe a room and
        // nothing else, so every activity with real behaviour had to be Rust with its
        // own store and its own loader. A pipeline of DISCOVERABLE COMMANDS is the
        // whole extension surface — if this stops round-tripping through the authoring
        // path, authored activities are back to being compiled ones. Unknown fields at
        // both levels are TOLERATED (a file authored for a newer executor loads on this
        // one; capability grows in data first) — the invariant the deleted pipeline
        // `Recipe` type used to carry.
        let recipe = ExperienceRecipe::from_json(
            r#"{
                "purpose": "campaign/applications",
                "regions": [],
                "futureConcept": { "nested": true },
                "pipeline": [
                    { "command": "web/search", "params": { "q": "$targets" }, "outputTo": "found" },
                    { "command": "work/create", "condition": "$found.total != 0", "someFutureKnob": 3 }
                ]
            }"#,
        )
        .expect("a recipe with a pipeline parses");

        assert_eq!(recipe.pipeline.len(), 2);
        assert_eq!(recipe.pipeline[0].command, "web/search");
        assert_eq!(recipe.pipeline[0].output_to.as_deref(), Some("found"));
        assert_eq!(recipe.pipeline[1].condition.as_deref(), Some("$found.total != 0"));
    }

    // what this catches: the recipe file has a PUBLISHED schema — an author's editor
    // validates and completes an authored recipe against it (`"$schema"`), and CI
    // diffs it, so a schema change is a reviewed change. Written on every test run,
    // exactly as the ts-rs bindings are; the drift job refuses an unreviewed one.
    #[test]
    fn the_recipe_schema_is_published_beside_the_bindings() {
        let mut schema = schemars::schema_for!(ExperienceRecipe);
        schema.schema.metadata().title = Some("Continuum activity recipe".to_string());
        schema.schema.metadata().description = Some(
            "An authored activity: what a room IS (regions, affordances, citizens, params) and \
             what it DOES (pipeline). Drop the file in <continuum_root>/recipes/ — it is live \
             on a running core, no deploy."
                .to_string(),
        );
        // The loader derives a missing `id` from `purpose` (RFC 4122 v5) — "author a
        // file, zero code" includes zero uuidgen — so the PUBLISHED schema must not
        // demand one. The Rust type keeps `id` required (a loaded recipe always has
        // one); the file-level contract is the loader's, and it says optional.
        let mut json_schema = serde_json::to_value(&schema).expect("schema serializes");
        if let Some(required) = json_schema.get_mut("required").and_then(serde_json::Value::as_array_mut) {
            required.retain(|v| v.as_str() != Some("id"));
        }
        if let Some(id) = json_schema.pointer_mut("/properties/id") {
            if let Some(obj) = id.as_object_mut() {
                obj.insert(
                    "description".into(),
                    serde_json::Value::String(
                        "Stable identity (UUID). Omit it: the loader derives one from `purpose` \
                         deterministically, so the same file resolves to the same id on every \
                         node. Shipped recipes pin theirs so identity survives a purpose rename."
                            .into(),
                    ),
                );
            }
        }
        let json = serde_json::to_string_pretty(&json_schema).expect("schema serializes") + "\n"; // boundary: the published schema file on disk
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../protocol/schema/experience-recipe.schema.json");
        std::fs::create_dir_all(path.parent().expect("schema dir")).expect("mkdir schema");
        std::fs::write(&path, json).expect("write the published schema");
    }

    #[test]
    fn a_recipe_without_a_pipeline_stays_the_ordinary_case() {
        // what this catches: chat, profile, theme/universe and settings are positron
        // pages — regions and nothing more. Adding `pipeline` must never make them
        // author a step, so it defaults to empty and their existing files are unchanged.
        let recipe = ExperienceRecipe::from_json(r#"{ "purpose": "chat", "regions": [] }"#)
            .expect("a page recipe still parses with no pipeline");

        assert!(
            recipe.pipeline.is_empty(),
            "an absent pipeline means no behaviour, never a parse error"
        );
    }
}
