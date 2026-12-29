//! The operator's self-peer (#27) — the human's in-core airc presence.
//!
//! Until this existed, every room-scoped verb invoked without a persona
//! caller was DENIED ("the substrate-local operator has none in-core") — the
//! operator could dispatch work but could not read the rooms it ran in.
//! Diagnosing a comatose citizen took an hour of log archaeology because the
//! transcript she should have been reachable through was unreadable from the
//! operator seat (glass-boxed 2026-08-30; Joel: "Operator room issue is a
//! major bug").
//!
//! Shape: ONE durable identity per machine, kind [`IdentityKind::Human`],
//! labeled by the OS user, homed at `citizens/humans/<label>/airc/` — the
//! same runtime a persona boots (keypair, daemon attach, transcript/roster
//! readers) with NO service loop and NO registry row, so it can never be
//! picked by `any_live_citizen`, the reviewer resolver, the resumer, or any
//! other citizens-only path. Identity durability comes from the keypair on
//! disk: re-bootstrapping the same home resumes the same peer.

use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};

use crate::persona::airc_runtime::{AircBirth, PersonaAircRuntime};

static OPERATOR: OnceLock<Arc<PersonaAircRuntime>> = OnceLock::new();
static AGENT: OnceLock<Arc<PersonaAircRuntime>> = OnceLock::new();

/// The operator's label — the OS user, falling back to "operator" only when
/// the environment carries no user at all (containers).
fn operator_label() -> String {
    std::env::var("USER")
        .ok()
        .filter(|u| !u.trim().is_empty())
        .unwrap_or_else(|| "operator".to_string()) // unwrap_or: no $USER (container) = the neutral label, still durable per home dir
}

/// Boot (or resume) the operator self-peer. Idempotent; first success wins.
/// Called from the persona instance manager's start path — after the daemon
/// socket exists and the executor is installed, alongside citizen births.
pub async fn ensure_operator_peer(
    continuum_root: &Path,
    daemon_socket: PathBuf,
    executor: Arc<crate::runtime::command_executor::CommandExecutor>,
) {
    if OPERATOR.get().is_some() {
        return;
    }
    let label = operator_label();
    match PersonaAircRuntime::bootstrap_as(
        crate::identity::citizen_path::CitizenKind::Human,
        AircBirth {
            persona_id: uuid::Uuid::new_v4(), // pre-mint id; the durable identity is the home keypair (post-collapse peer id wins)
            agent_name: label.clone(),
            continuum_root,
            daemon_socket,
            source: crate::persona::identity_provider::PersonaIdentitySource::ResumedFromDisk,
            executor,
        },
    )
    .await
    {
        Ok(rt) => {
            let rt = Arc::new(rt);
            continuum_base::probe!(
                class = "operator.peer.online",
                label = %label,
                peer_id = %rt.airc().peer_id(),
                "operator self-peer online — room-scoped verbs now act as the human, not a denial (#27)"
            );
            // Default profile picture from the OS account picture — off the
            // boot path, bounded, named outcome (operator_avatar_seed.rs).
            crate::persona::operator_avatar_seed::spawn_seed_default_avatar(
                rt.airc().peer_id().as_uuid(),
            );
            // The human stands in the residents' home, `#general` (RESIDENT_HOME_ROOM), so a room-scoped verb
            // without a persona resolves the room every resident boards from, and an operator's card lands where
            // they see it (measured 2026-09-04 on the IntelMac when the two differed: 47 cards in one room, 3 in the
            // other, all three the operator's). The project base below is subscribed without promoting; the join
            // after it decides the focus, and on an established scope repairs a drifted default on the next boot.
            // Both failures are loud and non-fatal, and the resolved room is probed below either way.
            // THE PROJECT TREE (Joel, 2026-09-05: "You never work in rooms… you were
            // building continuum in its academy"): the org room airc derives from the
            // checkout's git remote (the repo OWNER's channel, whoever that is) is the base of the project
            // tree — project rooms nest under it, card rooms under those. The human's
            // desktop lists the rooms the operator peer is SUBSCRIBED to, so until the
            // operator subscribes the org room the whole project tree is invisible and
            // every project line lands in the lobby. Subscribe without
            // promoting (Keep): the home join below still decides the focus.
            // The org channel is the TRACKED CHECKOUT'S fact (`persona::org_room`, card
            // 11b66313), the same rule `airc join` applies to a directory — never the
            // process cwd. The first cut (#3770) walked the continuum home's ancestors,
            // found no remote, subscribed nothing and said nothing; the second read the
            // cwd, which is the checkout only under the script launcher: a supervised
            // core (launchd's WorkingDirectory ~/.continuum, the Windows S4U task) found
            // nothing again and the whole project tree stayed invisible on those nodes.
            // An installed product with no checkout gets the named absence below; its
            // project rooms then carry their own repo owner (follow-up: derive the org
            // room from each `project` activity's `repo` param).
            let project_bases: Vec<airc_lib::ChannelName> = match crate::persona::org_room::org_channel() {
                Ok(org) => vec![org],
                Err(absence) => {
                    continuum_base::probe!(
                        class = "operator.peer.project_base_none",
                        why = %absence,
                        "no org room names this node — nothing to subscribe; project rooms root top-level until one is spawned with a parent"
                    );
                    Vec::new()
                }
            };
            for channel in project_bases.iter() {
                match rt.subscribe_room(channel.as_str()).await {
                    Ok(_) => continuum_base::probe!(
                        class = "operator.peer.project_base_subscribed",
                        room = %channel.as_str(),
                        "operator self-peer subscribed the project base room (the org room from the git remote)"
                    ),
                    Err(e) => continuum_base::probe!(
                        class = "operator.peer.project_base_subscribe_failed",
                        room = %channel.as_str(),
                        error = %e.to_string(),
                        "operator self-peer could not subscribe the project base room — the project tree stays invisible on this desktop until room/join"
                    ),
                }
            }
            if let Err(e) = rt
                .join_room(crate::persona::airc_runtime::RESIDENT_HOME_ROOM)
                .await
            {
                continuum_base::probe!(
                    class = "operator.peer.home_join_failed",
                    error = %e.to_string(),
                    "operator self-peer could not join the residents' home — operator cards and room-scoped verbs land wherever the focus already was"
                );
            }
            // WHERE THE HUMAN ACTUALLY ENDED UP. The bug this replaces was
            // invisible precisely because nothing ever stated the resolved room;
            // it had to be reconstructed from card_created room ids across two
            // thousand events on another machine. One probe closes that.
            //
            // `peek_default_room`, NEVER `current_room_landing_in`. That is not
            // a style preference — the landing variant MUTATES when no default
            // exists yet (airc.rs: it subscribes, `set_default`s, saves,
            // publishes presence, and emits an identity card). Used here it
            // would fire on exactly the path where the joins above FAILED, and
            // would then quietly perform the very subscribe that failed and
            // report a healthy room — a probe manufacturing the state it claims
            // to observe, which is the worst possible reading for the one line
            // whose whole job is to be trustworthy about where cards go.
            //
            // airc already names this distinction and built the read-only door:
            // `peek_default_room` exists as the #1217 regression fix, after
            // `airc network` was caught silently subscribing to #general via
            // `current_room` while claiming to be an inspection command. Same
            // trap, same module, one caller later. (Found in review by IntelMac
            // on the merged #3716 — the mutation was mine.)
            //
            // Three outcomes, three DIFFERENT facts, none collapsed: a room, no
            // default at all, or an unreadable subscription set.
            match rt.airc().peek_default_room().await {
                Ok(Some(room)) => continuum_base::probe!(
                    class = "operator.peer.room",
                    room = %room.name,
                    channel = %room.channel,
                    home = %crate::persona::airc_runtime::RESIDENT_HOME_ROOM,
                    "operator self-peer default room — operator cards and room-scoped verbs land HERE"
                ),
                // No default AFTER both joins ran means both failed. Loud, and
                // specifically NOT the same row as a successful landing in her home:
                // the human has no room, so operator cards have nowhere
                // predictable to go and the probes above say why.
                Ok(None) => continuum_base::probe!(
                    class = "operator.peer.room_unset",
                    home = %crate::persona::airc_runtime::RESIDENT_HOME_ROOM,
                    "operator self-peer has NO default room after subscribe+join — both joins failed; operator cards have no predictable board"
                ),
                Err(e) => continuum_base::probe!(
                    class = "operator.peer.room_unresolved",
                    error = %e.to_string(),
                    "operator self-peer default room could not be READ — where operator cards land is UNKNOWN, which is not the same as unset"
                ),
            }
            let _ = OPERATOR.set(rt);
        }
        Err(e) => {
            // Loud, not fatal: the substrate runs without an operator peer the
            // way it always has — verbs deny with the #27 message — but the
            // failure is a named probe, never silence.
            continuum_base::probe!(
                class = "operator.peer.boot_failed",
                label = %label,
                error = %e.to_string(),
                "operator self-peer failed to boot — room verbs stay denied (#27 still open on this boot)"
            );
        }
    }
}

/// Boot (or resume) the AGENT self-peer — the identity an AI agent session
/// (Claude Code, Codex…) speaks as when it drives this node's CLI. Its own
/// durable peer, kind [`IdentityKind::Agent`], so an agent's probes and chat
/// never wear the human's name (Joel, 2026-09-01: "the chat history is
/// clearly attributing shit you did to me"). Same no-service-loop shape as
/// the operator peer.
pub async fn ensure_agent_peer(
    continuum_root: &Path,
    daemon_socket: PathBuf,
    executor: Arc<crate::runtime::command_executor::CommandExecutor>,
) {
    if AGENT.get().is_some() {
        return;
    }
    match PersonaAircRuntime::bootstrap_as(
        crate::identity::citizen_path::CitizenKind::Agent { provider: "claude-code" },
        AircBirth {
            persona_id: uuid::Uuid::new_v4(), // pre-mint; the durable identity is the home keypair
            agent_name: "Claude".to_owned(),
            continuum_root,
            daemon_socket,
            source: crate::persona::identity_provider::PersonaIdentitySource::ResumedFromDisk,
            executor,
        },
    )
    .await
    {
        Ok(rt) => {
            let rt = Arc::new(rt);
            continuum_base::probe!(
                class = "agent.peer.online",
                peer_id = %rt.airc().peer_id(),
                "agent self-peer online — agent-driven CLI sessions speak as Claude, never as the human"
            );
            let _ = AGENT.set(rt);
        }
        Err(e) => {
            continuum_base::probe!(
                class = "agent.peer.boot_failed",
                error = %e.to_string(),
                "agent self-peer failed to boot — agent sessions fall back to DENIAL on caller-less verbs, never to the human's identity"
            );
        }
    }
}

/// WHO IS ACTING — the one answer for every verb. A persona through her toolbelt is
/// herself; an agent-driven session (the CLI's `actorKind` claim) is the AGENT
/// self-peer; a caller-less local session is the OPERATOR self-peer (the durable human
/// identity, #27). An anonymous socket (the desktop's WS, stamped nil) carries no
/// identity and resolves like a caller-less session.
///
/// Before 2026-09-12 three verbs answered this three ways: the work verbs fell back to
/// the operator, board seeding authored through a random live citizen, and the code
/// verbs invented an anonymous "local-owner" — so one `uu` session claimed a card as
/// one identity, could not stage it, and edited files as another. One resolver, one
/// identity per session, every verb.
pub fn acting(
    registry: &crate::persona::PersonaAircRuntimeRegistry,
    ctx: &crate::sdk_codegen::Ctx,
    family: &str,
) -> Result<Acting, crate::sdk_codegen::CommandError> {
    use crate::sdk_codegen::CommandError;
    if let Some(caller) = ctx.caller.as_ref().filter(|c| !c.is_anonymous_socket()) {
        // A signed caller IS who it says it is — an identity even with no live runtime
        // here (a remote peer, a persona not hosted on this node).
        let peer = caller.peer_id.as_uuid();
        // A self-peer presenting itself — a birth's pipeline acting AS its spawner
        // ([`acting_caller`]) — is still the agent or the human with its own runtime,
        // never a stranger persona with none.
        let runtime = registry.get(peer).or_else(|| local_runtime_of(peer));
        let kind = self_peer_kind(peer).unwrap_or(ActorKind::Persona); // unwrap_or: not a self-peer = a citizen, by definition of the two self-peers
        return Ok(Acting { peer, kind, runtime });
    }
    if ctx.claimed_actor_kind.as_deref() == Some("agent") {
        let rt = agent_runtime().ok_or_else(|| {
            CommandError::Internal(format!(
                "{family} acts as the agent self-peer, which is not online yet this boot — \
                 retry shortly; an agent session never resolves to the human's identity"
            ))
        })?;
        return Ok(Acting { peer: rt.airc().peer_id().as_uuid(), kind: ActorKind::Agent, runtime: Some(rt) });
    }
    let rt = operator_runtime().ok_or_else(|| {
        CommandError::Denied(format!(
            "{family} acts as the caller's own airc identity, and the operator self-peer \
             is not online yet this boot (it starts beside the citizens — retry shortly, \
             or check the operator.peer.boot_failed probe)."
        ))
    })?;
    Ok(Acting { peer: rt.airc().peer_id().as_uuid(), kind: ActorKind::Human, runtime: Some(rt) })
}

/// [`acting`] against the live runtime registry: who is acting in `ctx`, for a verb that
/// answers it (identity/whoami) or RECORDS a decision under it (training-trigger
/// resolve/retire: a CLI decision names its decider instead of recording NULL).
pub fn acting_now(ctx: &crate::sdk_codegen::Ctx, family: &str) -> Result<Acting, crate::sdk_codegen::CommandError> {
    let registry = crate::persona::PersonaAircRuntimeRegistry::try_global().unwrap_or_default(); // unwrap_or_default: no registry yet = no personas to name; the self-peers still resolve
    acting(&registry, ctx, family)
}

/// The identity a verb's SUB-DISPATCHES act as — what a recipe's birth pipeline threads
/// into every step so `work/create` in step 3 is the same peer that joined the room in
/// step 0. A signed caller passes through unchanged (its trust is its own); an agent or
/// operator session becomes its self-peer as a local caller, which [`acting`] resolves
/// back to the same runtime. Measured 2026-09-13: a seeded round born by the CLI joined
/// its room as the agent peer and posted its cards as the operator — "room … is not
/// among the rooms this caller is in" — zero cards, a room bound and empty.
pub fn acting_caller(
    registry: &crate::persona::PersonaAircRuntimeRegistry,
    ctx: &crate::sdk_codegen::Ctx,
    family: &str,
) -> Result<crate::routing::CallerIdentity, crate::sdk_codegen::CommandError> {
    if let Some(caller) = ctx.caller.as_ref().filter(|c| !c.is_anonymous_socket()) {
        return Ok(caller.clone());
    }
    let peer = acting(registry, ctx, family)?.peer;
    Ok(crate::routing::CallerIdentity::local(crate::identity::PeerId::from_uuid(peer)))
}

/// Which self-peer a peer id is, if either.
fn self_peer_kind(peer: uuid::Uuid) -> Option<ActorKind> {
    if agent_runtime().is_some_and(|rt| rt.airc().peer_id().as_uuid() == peer) {
        return Some(ActorKind::Agent);
    }
    if operator_runtime().is_some_and(|rt| rt.airc().peer_id().as_uuid() == peer) {
        return Some(ActorKind::Human);
    }
    None
}

/// The runtime a verb ACTS THROUGH — [`acting`] with a live runtime demanded: a signed
/// caller this node does not host cannot claim, release, or speak from here.
pub fn acting_runtime(
    registry: &crate::persona::PersonaAircRuntimeRegistry,
    ctx: &crate::sdk_codegen::Ctx,
    family: &str,
) -> Result<(Arc<PersonaAircRuntime>, ActorKind), crate::sdk_codegen::CommandError> {
    let a = acting(registry, ctx, family)?;
    let peer = a.peer;
    a.runtime.map(|rt| (rt, a.kind)).ok_or_else(|| {
        crate::sdk_codegen::CommandError::NotFound(format!("no live airc runtime for persona {peer}"))
    })
}

/// Who a request acts as: the peer, its kind, and the live runtime when this node
/// hosts it.
pub struct Acting {
    pub peer: uuid::Uuid,
    pub kind: ActorKind,
    pub runtime: Option<Arc<PersonaAircRuntime>>,
}

/// The peer a request acts AS, without a registry and without failing: a persona
/// caller's peer, else the agent or operator self-peer when online. `None` only in
/// the boot window before the self-peers exist.
pub fn acting_peer_id(ctx: &crate::sdk_codegen::Ctx) -> Option<uuid::Uuid> {
    if let Some(caller) = ctx.caller.as_ref().filter(|c| !c.is_anonymous_socket()) {
        return Some(caller.peer_id.as_uuid());
    }
    let rt = if ctx.claimed_actor_kind.as_deref() == Some("agent") {
        agent_runtime()
    } else {
        operator_runtime()
    }?;
    Some(rt.airc().peer_id().as_uuid())
}

/// The runtime that can publish a chat row here under its own wire identity.
/// Sending and importing must agree on this set or the echo gets a second row.
pub fn chat_publisher(peer: uuid::Uuid) -> Option<Arc<PersonaAircRuntime>> {
    publisher_in(crate::persona::PersonaAircRuntimeRegistry::try_global().as_ref(), peer)
}

fn publisher_in(
    registry: Option<&crate::persona::PersonaAircRuntimeRegistry>,
    peer: uuid::Uuid,
) -> Option<Arc<PersonaAircRuntime>> {
    registry
        .and_then(|r| r.get(peer))
        .filter(|rt| rt.airc().peer_id().as_uuid() == peer)
        .or_else(|| local_runtime_of(peer))
}

/// The self-peer runtime (agent or operator) whose peer is `peer`, when online.
pub fn local_runtime_of(peer: uuid::Uuid) -> Option<Arc<PersonaAircRuntime>> {
    [agent_runtime(), operator_runtime()]
        .into_iter()
        .flatten()
        .find(|rt| rt.airc().peer_id().as_uuid() == peer)
}

/// Is this peer one of the node's LOCAL identities (the operator or the agent
/// self-peer)? Their hands live in the core's own checkout — a held card roots them
/// at its staged checkout — while every other peer works in her citizen layer.
pub fn is_local_identity(peer: uuid::Uuid) -> bool {
    local_runtime_of(peer).is_some()
}

/// What kind of actor a session resolved to — the word `identity/whoami` prints.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ActorKind {
    Persona,
    Agent,
    Human,
}

impl ActorKind {
    pub fn as_str(self) -> &'static str {
        match self {
            ActorKind::Persona => "persona",
            ActorKind::Agent => "agent",
            ActorKind::Human => "human",
        }
    }
}

/// The agent self-peer's runtime, when online.
pub fn agent_runtime() -> Option<Arc<PersonaAircRuntime>> {
    AGENT.get().cloned()
}

/// The operator's airc handle, when the self-peer is online.
pub fn operator_airc() -> Option<Arc<airc_lib::Airc>> {
    OPERATOR.get().map(|rt| rt.airc().clone())
}

/// The operator's runtime (transcript/roster readers), when online.
pub fn operator_runtime() -> Option<Arc<PersonaAircRuntime>> {
    OPERATOR.get().cloned()
}

/// Test-only seam (#6273 follow-up, card ba2782c0): seeds this process's OPERATOR self-peer slot so an
/// end-to-end attribution test can exercise the KNOWN-SENDER gate (`is_self_peer` reads it fresh at every
/// call) without booting production wiring. `OnceLock` semantics stay honest: first write wins, and a seed
/// against an already-filled slot returns false instead of silently replacing what another test seeded.
#[cfg(any(test, feature = "test-fixtures"))]
pub fn seed_operator_peer_for_test(runtime: Arc<PersonaAircRuntime>) -> bool {
    OPERATOR.set(runtime).is_ok()
}

/// Test-only seam, agent slot — same shape and the same first-write-wins honesty as
/// [`seed_operator_peer_for_test`]. The gate consults both slots; a mirror test needs only one.
#[cfg(any(test, feature = "test-fixtures"))]
pub fn seed_agent_peer_for_test(runtime: Arc<PersonaAircRuntime>) -> bool {
    AGENT.set(runtime).is_ok()
}

/// Resolve the caller's runtime, retaining the owner of live membership changes.
/// A caller-less command uses the operator self-peer; an authenticated caller
/// must resolve its own runtime and can never fall through to another identity.
pub fn persona_runtime(
    registry: &crate::persona::PersonaAircRuntimeRegistry,
    ctx: &crate::sdk_codegen::Ctx,
    // What the CALLER actually invoked, for the refusal text (#358).
    family: &str,
) -> Result<Arc<PersonaAircRuntime>, crate::sdk_codegen::CommandError> {
    // ONE resolver (`acting_runtime`): a persona acts as herself, an agent session as the
    // agent self-peer, a caller-less session as the operator.
    acting_runtime(registry, ctx, family).map(|(rt, _)| rt)
}

/// Read/write the caller's own airc handle. Membership mutations use
/// [`persona_runtime`] instead so they also notify its live subscriptions.
pub fn persona_airc(
    registry: &crate::persona::PersonaAircRuntimeRegistry,
    ctx: &crate::sdk_codegen::Ctx,
    family: &str,
) -> Result<Arc<airc_lib::Airc>, crate::sdk_codegen::CommandError> {
    Ok(persona_runtime(registry, ctx, family)?.airc().clone())
}

#[cfg(test)]
mod tests {
    use super::*;

    // A resident's camera reply was persisted once by chat/send and again under
    // its wire event id because the inbound path recognized only self-peers.
    #[tokio::test]
    async fn a_resident_publishes_her_own_chat_without_becoming_a_self_peer() {
        let home = tempfile::tempdir().expect("test: resident home");
        let airc = airc_lib::Airc::open_with_wire_root_for_test(home.path(), home.path())
            .await
            .expect("test: resident wire");
        let peer = airc.peer_id().as_uuid();
        let registry = crate::persona::PersonaAircRuntimeRegistry::new();
        assert!(publisher_in(Some(&registry), peer).is_none());
        let resident = registry.register(PersonaAircRuntime::from_attached(
            peer,
            "resident",
            home.path().to_path_buf(),
            Arc::new(airc),
            airc_core::RoomId::from_u128(9),
            crate::persona::identity_provider::PersonaIdentitySource::FreshlyMinted,
        ));
        let publisher = publisher_in(Some(&registry), peer).expect("test: resident publisher");
        assert!(Arc::ptr_eq(&resident, &publisher));
        assert!(!is_local_identity(peer));
        assert!(publisher_in(Some(&registry), uuid::Uuid::new_v4()).is_none());
    }

    // what this catches (2026-09-13): a birth's pipeline steps acting as a DIFFERENT
    // identity than the spawner — the spawner joins the room, the steps post as
    // someone not in it. A signed caller must pass through `acting_caller` as itself,
    // and `acting` must read that same identity back (peer + kind) with no runtime
    // needed — the shape every pipeline step sees.
    #[test]
    fn a_signed_caller_is_the_identity_a_birth_acts_as() {
        let peer = uuid::Uuid::new_v4();
        let ctx = crate::sdk_codegen::Ctx {
            handle: None,
            session_id: None,
            user_id: None,
            context_id: None,
            caller: Some(crate::routing::CallerIdentity::local_persona(
                crate::identity::PeerId::from_uuid(peer),
            )),
            claimed_actor_kind: None,
        };
        let registry = crate::persona::PersonaAircRuntimeRegistry::new();
        let threaded = acting_caller(&registry, &ctx, "test").expect("a signed caller resolves");
        assert_eq!(threaded.peer_id.as_uuid(), peer);
        assert!(matches!(threaded.source, crate::routing::CallerSource::LocalPersona));
        let step_ctx = crate::sdk_codegen::Ctx { caller: Some(threaded), ..ctx };
        let a = acting(&registry, &step_ctx, "test").expect("the step acts as the same peer");
        assert_eq!(a.peer, peer);
        assert_eq!(a.kind, ActorKind::Persona);
    }
}
