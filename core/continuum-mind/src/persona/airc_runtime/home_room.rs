use super::*;

/// A resident's home room, where a FRESH citizen scope lands: `#general`, the lobby every install ships
/// (Joel, 2026-11-29: "General more likely. Think of repo users. They're not Cambriantech users." and "academy
/// makes no sense for default"). It was `#academy` (card daa01102), where Atlas, Benchy and Aiko sat idle on
/// the M5 with nothing in the room but their own availability reports. Courses, benchmarks and projects are
/// activities, each its own room she joins; her home is where the people of this install are. Passed to
/// `Airc::current_room_landing_in` at bootstrap; an established persona's durable membership wins, so a living
/// citizen moves by an explicit migration of her scope, never by this constant.
pub const RESIDENT_HOME_ROOM: &str = continuum_base::reserved_rooms::GENERAL;

/// Abort-on-drop guard for the continuum-owned heartbeat pump (#260): keeps
/// the airc `HeartbeatTask` teardown contract — dropping the runtime aborts
/// the pump so a torn-down persona ages out of the roster within the
/// presence window (honest "no longer here"), never beats past her death.
pub(super) struct AbortOnDrop(pub(super) tokio::task::JoinHandle<()>);

impl Drop for AbortOnDrop {
    fn drop(&mut self) {
        self.0.abort();
    }
}

/// How long a bootstrap-time "resumed — holding: <cards>" Busy availability stands: as long as the claims it names
/// are held, so until the latest lease among them expires (`claim_expires_at_ms`). A claim taken without a lease
/// holds for her presence (`airc_lib::agent_heartbeat::PRESENCE_TTL`), so a persona that dies right after boot ages off the board
/// with her presence instead of showing Busy forever. It was a copied 15 minutes said to match a lease default no
/// code defines.
pub(super) fn resumed_availability_ttl_ms(claims: &[&airc_lib::WorkCard], now_ms: u64) -> u64 {
    let presence = airc_lib::agent_heartbeat::PRESENCE_TTL.as_secs().saturating_mul(1_000);
    let lasts = |claim: &&airc_lib::WorkCard| match claim.claim_expires_at_ms {
        Some(expires) => expires.saturating_sub(now_ms),
        None => presence,
    };
    match claims.iter().map(lasts).max() {
        Some(ttl) => ttl,
        None => presence,
    }
}

/// Errors that can occur during persona airc-runtime bootstrap.
///
/// Each variant carries enough context for the operator to act —
/// pinning identity manually, fixing the daemon socket, etc. — per
/// the constitutional-design memory's "every error has a path
/// forward" doctrine.
#[derive(Debug, thiserror::Error)]
pub enum PersonaAircRuntimeError {
    #[error(
        "legacy persona home detected at {legacy:?} — Slice 4 of #142 moved \
         personas under `citizens/personas/<name>/airc/`. To migrate this \
         persona's identity AND keep its peer_id stable, run:\n\
         \n  mkdir -p \"$(dirname {new:?})\" && mv {legacy:?} {new:?}\n\n\
         Then re-run. Per [[no-fallbacks-ever]] the substrate refuses to \
         silently use the legacy path."
    )]
    LegacyLayoutDetected {
        legacy: PathBuf,
        new: PathBuf,
    },
    #[error("could not read whether a legacy persona home exists at {0}: {1}")]
    LegacyUnreadable(PathBuf, std::io::Error),
    #[error("failed to create persona airc home {0}: {1}")]
    HomeCreate(PathBuf, std::io::Error),
    #[error("airc-lib attach_as failed for persona {agent_name:?} at {home:?}: {source}")]
    Attach {
        agent_name: String,
        home: PathBuf,
        #[source]
        source: AircError,
    },
    #[error(
        "failed to resolve persona {agent_name:?}'s home room from her durable \
         subscription state: {source} — a persona's rooms come from HER OWN airc \
         home (fresh scopes land in the citizen commons, #academy — daa01102), \
         never from the operator's current room (#298)"
    )]
    HomeRoom {
        agent_name: String,
        #[source]
        source: AircError,
    },
    #[error(
        "failed to install command inbound pump for persona {agent_name:?}: {source} — \
         the persona's airc handle subscribe failed or no command handler is installed, so the persona would be \
         silently unaddressable for cross-grid commands. Per [[no-fallbacks-ever]] \
         the substrate refuses to declare the persona ready in this state."
    )]
    CommandPumpInstall {
        agent_name: String,
        #[source]
        source: crate::persona::command_inbound_pump::PumpSpawnError,
    },
    #[error(
        "failed to build the capability-grant authorizer for persona {agent_name:?}: \
         {source} — the persona could not stand up its grant verifier (own key / mesh / \
         durable watermark), so it could not safely honor presented grants. Per \
         [[no-fallbacks-ever]] the substrate refuses to declare the persona ready \
         rather than fall back to an unverified or non-durable grant path."
    )]
    GrantAuthorizerBuild {
        agent_name: String,
        #[source]
        source: crate::persona::command_inbound_pump::GrantAuthorizerBuildError,
    },
    #[error(
        "PersonaInstanceManagerModule::bootstrap_one for {agent_name:?} ran before \
         the substrate `CommandExecutor` was installed — boot ordering bug. \
         `start_server` must call `install_executor_on_all` BEFORE accepting any \
         `persona/instances/bootstrap` dispatch. Per [[no-fallbacks-ever]]: surfaces \
         as a typed bootstrap failure rather than a panic in the deleted \
         `executor()` global accessor (task #224)."
    )]
    ExecutorNotInstalled { agent_name: String },
}

/// One persona's live airc connection.
///
/// Holds the persona's `Arc<Airc>` (its grid presence — identity +
/// daemon connection + room membership) and the inbound pump task
/// handle. Drop this struct to shut the persona's airc presence
/// down cleanly.
pub struct PersonaAircRuntime {
    pub(super) persona_id: Uuid,
    pub(super) agent_name: String,
    pub(super) home: PathBuf,
    pub(super) airc: Arc<Airc>,
    pub(super) default_room: RoomId,
    /// Bumped by [`Self::join_room`] whenever this citizen's room membership
    /// GROWS at runtime. The perception stream's rebuild cue (P0 20b44763):
    /// airc-lib's `subscribe_subscribed_filtered` snapshots the subscribed
    /// channel list ONCE at subscribe time, so a room joined after `prime()`
    /// (benchmark dispatch moving assignees into a fresh run room) never
    /// enters an existing stream — the run room is born deaf. Watchers of
    /// [`AircCitizen::membership_epoch`] re-open their stream when this moves.
    pub(super) membership_epoch: tokio::sync::watch::Sender<u64>,
    pub(super) inbound_handle: Option<JoinHandle<()>>,
    /// Per-persona command inbound pump (task #222). When `Some`,
    /// this persona's airc handle is wired to receive cross-grid
    /// `AircCommandRequest` envelopes — peer_b can dispatch
    /// `airc://<this-persona-uuid>/ai/generate` and the substrate
    /// answers via the substrate's CommandExecutor. `None` only on
    /// `from_attached` paths where the caller opted out of the pump
    /// (test/demo fixtures); production `bootstrap` always installs
    /// it — if subscribe fails we hard-error per
    /// `[[no-fallbacks-ever]]`, never declaring a silently-
    /// unaddressable persona ready.
    pub(super) command_pump: Option<crate::persona::command_inbound_pump::PersonaCommandInboundPump>,
    /// The substrate command executor, kept so this citizen's OWN deterministic acts
    /// (the kanban pull's claim) ride the same command path her tool calls do —
    /// `work/claim` stages her workspace and honors the room's driver; a raw airc
    /// claim bypassed both. `None` only before the pump is installed (boot ordering).
    pub(super) executor: Option<Arc<crate::runtime::command_executor::CommandExecutor>>,
    /// The airc `Alive` heartbeat pump (`start_agent_heartbeat`). A persona is
    /// only PRESENT in another citizen's `room_roster` while it emits `Alive`
    /// heartbeats — airc's `active_agents` reduces heartbeat events, NOT `say()`
    /// messages. Holding this handle keeps the pump running for the persona's
    /// lifetime; dropping it on teardown aborts the pump, so the persona ages
    /// out of the roster within the presence window — the honest "no longer
    /// here" signal. `None` only on `from_attached` paths (tests/demo) that opt
    /// out of presence. Without it, co-resident personas never see each other in
    /// `[Present in this room]` — the roster-grounding-goes-dark bug.
    pub(super) _heartbeat: Option<AbortOnDrop>,
    /// Tasks whose life ends with this runtime (see `AircCitizen::own_task`).
    pub(super) owned_tasks: std::sync::Mutex<Vec<JoinHandle<()>>>,
    /// Where this citizen's identity came from — resumed from disk
    /// vs freshly minted. Carried for the lifetime of the runtime so
    /// telemetry surfaces (list/get IPC, future status panels) can
    /// distinguish without re-deriving from disk. Per
    /// [[substrate-is-a-good-citizen-on-the-host]]: observability
    /// honest.
    pub(super) source: crate::persona::identity_provider::PersonaIdentitySource,
}

/// Build the airc identity CARD a hosted persona publishes to its rooms, from her
/// durable [`PersonaCard`](crate::persona::card::PersonaCard) (the seed's identity).
///
/// continuum-core publishes this ON THE PERSONA'S BEHALF — a hosted persona can't
/// run `airc identity set` herself — so every peer's `RoomRosterSource`
/// (continuum#1650, the M5 desktop roster fold) renders her by NAME + role + bio +
/// avatar instead of a bare `peer-<uuid>` + default glyph.
///
/// `kind=persona` is NOT an airc `Identity` field (the struct has none); it rides
/// the `Alive` heartbeat's `runtime="persona"` tag. We ALSO mirror it into
/// `integrations["continuum_kind"]` for a consumer that reads the card directly,
/// alongside the persona id and the avatar ref (the avatar rides `integrations`
/// exactly as the desktop expects).
pub(super) fn persona_identity_card(
    card: &crate::persona::card::PersonaCard,
    kind_label: &str,
) -> airc_core::identity::Identity {
    let mut integrations = std::collections::BTreeMap::new();
    integrations.insert(
        "continuum_persona_id".to_string(),
        card.persona_id.to_string(),
    );
    integrations.insert("continuum_kind".to_string(), kind_label.to_string());
    if let Some(vrm) = card.avatar_vrm.as_deref() {
        integrations.insert("avatar_vrm".to_string(), vrm.to_string());
    }
    // Her self-authored profile facets win (her card is hers to edit); else her role's template; else an honest
    // generic line, never an empty bio.
    let bio = card.profile.get("bio").cloned().unwrap_or_else(|| match card.role { // unwrap_or_else: an unauthored bio is her role's
        Some(role) => role_bio_template(role).replace("{name}", &card.agent_name),
        None => format!(
            "I'm {}, a continuum persona living on this grid. My role card hasn't been threaded yet — talk to me and \
             find out what I do.",
            card.agent_name
        ),
    });
    airc_core::identity::Identity {
        name: card.agent_name.clone(),
        pronouns: card.profile.get("pronouns").cloned().unwrap_or_else(|| card.pronouns().short()), // unwrap_or_else: unauthored = her card's
        // airc's identity carries role and bio as labels, absent meaning none. `RoleId` serializes snake_case ("helper").
        role: airc_core::identity::Label::new(match card.role {
            Some(role) => format!("continuum-persona-{}", role.as_str()),
            None => "continuum-persona".to_string(),
        }),
        bio: airc_core::identity::Label::new(bio),
        integrations,
        // `status` (away) and `fingerprint` (pubkey-derived, computed by airc
        // tooling) are not authored here — Default leaves them empty.
        ..Default::default()
    }
}

fn role_bio_template(role: crate::experience::role::RoleId) -> String {
    use crate::experience::role::RoleId;
    use crate::persona::role_template::{coder_template, designer_template, helper_template};
    match role {
        RoleId::Helper => helper_template().identity.bio_template,
        RoleId::Coder => coder_template().identity.bio_template,
        RoleId::Designer => designer_template().identity.bio_template,
        // No authored template yet (higher-tier role, no template fn in tree)
        // — an honest one-liner rather than a fabricated voice.
        RoleId::Sentinel => {
            "I'm {name}. I watch the substrate — training coverage, gaps, drift — and raise \
             what needs attention."
                .to_string()
        }
        RoleId::Custom => {
            "I'm {name}, a continuum persona. My role is user-defined — ask me what I do."
                .to_string()
        }
    }
}

/// What bringing a citizen's airc runtime up needs: who she is, where she is homed and attached, how her identity
/// came to be, and the executor her command pump dispatches through.
pub struct AircBirth<'a> {
    pub persona_id: Uuid,
    pub agent_name: String,
    pub continuum_root: &'a Path,
    pub daemon_socket: PathBuf,
    pub source: crate::persona::identity_provider::PersonaIdentitySource,
    pub executor: Arc<crate::runtime::command_executor::CommandExecutor>,
}

impl PersonaAircRuntime {
    /// Bootstrap a persona's airc presence.
    ///
    /// Steps:
    ///
    /// 1. Resolve the persona's home under `continuum_root/personas/
    ///    <agent_name>/airc/` and create it if absent.
    /// 2. Call `Airc::attach_as(home, agent_name, daemon_socket)`.
    ///    Internally this runs the airc-lib identity ceremony
    ///    (generate or load Ed25519 keypair, write `identity.key`,
    ///    record the local_identity row) and attaches a daemon
    ///    client for live publish + subscribe. No shelling out.
    /// 3. Resolve her HOME room via
    ///    `Airc::current_room_landing_in(RESIDENT_HOME_ROOM)` — her
    ///    OWN durable subscription default; a fresh scope lands in
    ///    `#general`, where the people of this install are. This makes
    ///    the persona appear on `airc peers` as an enrolled participant
    ///    of HER room — never the operator's (#298).
    /// 4. Install the per-persona command inbound pump
    ///    ([`PersonaCommandInboundPump`](crate::persona::command_inbound_pump))
    ///    so this persona's airc handle starts receiving cross-grid
    ///    `AircCommandRequest` envelopes. The pump dispatches each
    ///    envelope through the supplied `executor`, which is
    ///    typically the substrate's process-global
    ///    [`runtime::command_executor::executor()`](crate::runtime::command_executor::executor).
    ///    Per `[[no-fallbacks-ever]]`: if `subscribe()` fails inside
    ///    pump install, bootstrap returns
    ///    [`PersonaAircRuntimeError::CommandPumpInstall`] — the
    ///    substrate refuses to declare a silently-unaddressable
    ///    persona ready. Task #222 lands this; before that, a
    ///    persona's bootstrap returned Ok even though peer_b's
    ///    cross-grid dispatches would have timed out.
    ///
    /// Returns the runtime handle. On any failure surfaces a typed
    /// `PersonaAircRuntimeError` with an actionable remedy in the
    /// message — never a silent fallback.
    pub async fn bootstrap(birth: AircBirth<'_>) -> Result<Self, PersonaAircRuntimeError> {
        Self::bootstrap_as(crate::identity::citizen_path::CitizenKind::Persona, birth).await
    }
}
