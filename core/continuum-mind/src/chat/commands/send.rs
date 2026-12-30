//! `chat/send` — store + broadcast a chat message, as a typed self-routing
//! [`ActionCommand`](crate::sdk_codegen::ActionCommand).
//!
//! Dep-holding: the command captures the owning
//! [`ChatModule`](crate::chat::ChatModule)'s shared late-bound
//! [`CommandExecutor`](crate::runtime::CommandExecutor) slot. The body reconstructs
//! a transient `ChatModule` over that same slot (`from_slot`) and delegates to the
//! canonical [`ChatModule::send`](crate::chat::ChatModule::send) — the
//! dual-write (data + airc) composition lives in one place. Assembled by
//! [`command_objects`](super::command_objects).

use continuum_base::time::EpochMs;
use std::sync::Arc;

use serde::{Deserialize, Serialize};
use ts_rs::TS;
use uuid::Uuid;

use crate::chat::types::{ChatSendParams, ChatSendResult};
use crate::chat::ChatModule;
use crate::sdk_codegen::CommandError;

/// The caller-facing wire shape — `senderId` is OPTIONAL here and resolved by
/// the priority chain the kernel doc assigns to "the caller": explicit
/// `senderId` → the authenticated calling peer → the operator self-peer (#27).
/// The kernel (`ChatModule::send`) keeps requiring a resolved UUID; this
/// boundary is the ONE place the chain lives. Before it, a human at the CLI
/// had to hand-type their own uuid to say hello — the exact "chat should be
/// easy and common" gap (caught live 2026-08-31, spawn→invite→ask flow).
#[derive(Debug, Clone, Serialize, Deserialize, TS, schemars::JsonSchema)]
#[ts(export, export_to = "../../../protocol/typescript/chat/ChatSendWireParams.ts")]
#[serde(rename_all = "camelCase")]
pub struct ChatSendWireParams {
    /// Omit to reply in the current activity. Supply a room UUID to address another
    /// room or when calling without an activity.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional, type = "string")]
    pub room_id: Option<Uuid>,
    /// Sender identity. Omit to speak as yourself: the calling peer, or — for
    /// the substrate-local operator at the CLI — the operator self-peer.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional, type = "string")]
    pub sender_id: Option<Uuid>,
    /// Message text.
    pub text: String,
    /// Optional thread anchor (reply-to link on both the stored row and the wire).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional, type = "string")]
    pub reply_to_id: Option<Uuid>,
}

impl ChatSendWireParams {
    // Use the immutable scope of this call. A resident may be speaking in several rooms
    // concurrently, so the transport's current room cannot stand in for the activity.
    fn destination(&self, activity: Option<Uuid>) -> Result<Uuid, CommandError> {
        self.room_id.or(activity).filter(|id| !id.is_nil()).ok_or_else(|| {
            CommandError::Invalid("chat/send requires a roomId outside an activity".into())
        })
    }
}

crate::action_command! {
    /// Reply here with `text`. Omit `roomId` to use this activity. Specify the destination
    /// UUID for another room or outside an activity. Accepts an optional `replyToId`
    /// thread anchor, and an optional `senderId` — omit it to speak as yourself
    /// (personas act as themselves; the operator's CLI speaks as the operator
    /// self-peer). This is a persona's primary voice: it stores the message locally
    /// AND broadcasts it over airc.
    pub struct ChatSend { executor_slot: Arc<crate::chat::ChatSlot> }
    name: "chat/send",
    access: AiSafe,
    params: ChatSendWireParams,
    output: ChatSendResult,
    run(this, ctx, p) => {
        // An AGENT-driven session (actorKind claim from the CLI env) speaks as
        // the AGENT self-peer — never as the human operator. Attribution is
        // identity's whole point (Joel, 2026-09-01).
        let agent_session = ctx.claimed_actor_kind.as_deref() == Some("agent");
        // The sender is bound to the authenticated caller: a persona or a grid peer speaks as
        // itself, and naming anyone else is refused (it was the first link of the chain, so any
        // caller could post as anyone). Only the substrate's own local code (`caller: None`,
        // the owner) may name the sender, as the live-call transcript does for a speaker.
        if let (Some(caller), Some(named)) = (ctx.caller.as_ref(), p.sender_id) {
            if caller.peer_id.as_uuid() != named {
                return Err(CommandError::Denied(format!(
                    "caller {} may not speak as {named}; omit senderId to speak as yourself",
                    caller.peer_id.as_uuid()
                )));
            }
        }
        let sender_id = ctx
            .caller
            .as_ref()
            .map(|c| c.peer_id.as_uuid())
            .or(p.sender_id)
            .or_else(|| {
                if agent_session {
                    crate::persona::operator_peer::agent_runtime()
                        .map(|rt| rt.airc().peer_id().as_uuid())
                } else {
                    crate::persona::operator_peer::operator_runtime()
                        .map(|rt| rt.airc().peer_id().as_uuid())
                }
            })
            .ok_or_else(|| CommandError::Invalid(
                "no sender: pass senderId, or wait for the operator self-peer to come \
                 online this boot (it starts beside the citizens)".into(),
            ))?;
        // ONE row per line (2026-09-03): resolve the sender's own runtime FIRST.
        // With a runtime, the say below is the wire leg and the envelope leg is
        // skipped; both used to run and every window read the operator twice.
        let runtime = crate::persona::operator_peer::chat_publisher(sender_id);
        let chat = ChatModule::from_slot(this.executor_slot.clone());
        let params = ChatSendParams {
            room_id: p.destination(ctx.context_id)?,
            sender_id,
            text: p.text.clone(),
            reply_to_id: p.reply_to_id,
            media: Vec::new(),
        };
        let wire = if runtime.is_some() {
            crate::chat::WireLeg::CallerSpeaks
        } else {
            crate::chat::WireLeg::Envelope
        };
        let mut result = chat
            .send_with_wire(params.clone(), wire)
            .await
            .map_err(CommandError::Internal)?;
        // ── The DAEMON half of the voice (found live 2026-08-31) ──
        // Citizens hear rooms through the airc DAEMON transcript (`say`), and
        // `chat/history` reads the same store. Speak it through the SENDER'S
        // own runtime (persona from the registry; the operator self-peer only
        // for its own id — never misattributed). If the say fails, the
        // envelope leg runs as the fallback so the line still reaches the wire
        // — and the miss is named in `warning`, never silent.
        match runtime {
            Some(rt) => {
                let mut publication = publish_as_sender(rt.airc(), result.message_id, &params).await;
                if publication.is_err() && crate::persona::operator_peer::is_local_identity(sender_id) {
                    if let Some(name) =
                        crate::persona::airc_citizen::room_name_by_id(params.room_id).await
                    {
                        if rt.airc().subscribe_room(&name).await.is_ok() {
                            publication = publish_as_sender(rt.airc(), result.message_id, &params).await;
                        }
                    }
                }
                match publication {
                    Ok(event_id) => result.event_id = Some(event_id.as_uuid().to_string()),
                    Err(e) => {
                        // The say missed: fall back to the envelope leg so the line
                        // still reaches the wire, and say why. The core now publishes for the caller,
                        // so its publication obligation is recorded first (#5696).
                        chat.record_publication(result.message_id, &params)
                            .await
                            .map_err(CommandError::Internal)?;
                        let fallback = chat
                            .broadcast_envelope(
                                result.message_id,
                                &params,
                                EpochMs::now().millis(),
                            )
                            .await
                            .map_err(CommandError::Internal)?;
                        result.event_id = fallback.event_id;
                        result.warning = Some(format!(
                            "the daemon-room say failed ({e}); the line went out as an \
                             envelope instead{}",
                            fallback
                                .warning
                                .map(|w| format!(" — and that missed too: {w}"))
                                .unwrap_or_default() // unwrap_or: no second miss = nothing to append
                        ));
                    }
                }
            }
            None => {
                result.warning = Some(format!(
                    "message stored + live-fed, but no airc runtime speaks for sender \
                     {sender_id} — citizens in the room did not hear it"
                ));
            }
        }
        Ok(result)
    }
}

/// Use the sender's own durable transport for references as well as text.
/// The existing envelope codec preserves attribution and all media metadata;
/// no blob is fetched, copied, or interpreted on this path.
async fn publish_as_sender(
    airc: &airc_lib::Airc,
    message_id: Uuid,
    params: &ChatSendParams,
) -> Result<airc_core::EventId, String> {
    if params.media.is_empty() {
        // The publisher's own row id rides the wire as HEADER_CONTINUUM_EVENT_ID so inbound
        // attach reuses it on loopback and ChatStore::persist dedupes to ONE stored row
        // (card c0c5538e). A spoken line stamps no headers of its own, hence this one
        // direct publish instead of publish_line_in_room.
        let mut headers = airc_core::Headers::new();
        headers.insert(
            continuum_kernel::routing::airc_realtime_wire::HEADER_CONTINUUM_EVENT_ID.to_string(),
            message_id.to_string(),
        );
        return airc
            .publish(
                crate::persona::airc_citizen::publish_target_for(params.room_id),
                airc_protocol::FrameKind::Message,
                airc_core::Body::text(&params.text),
                headers,
            )
            .await
            .map(|receipt| receipt.event_id)
            .map_err(|e| e.to_string());
    }
    let envelope: crate::routing::airc_realtime::AircRealtimeEnvelope = serde_json::from_value( // airc wire boundary: the shared chat envelope is the JSON wire shape, decoded here to the typed publish codec
        crate::cognition::conversation::room_event::chat_transcript_envelope(
            message_id,
            &params.transcript_line(),
            EpochMs::now().millis(),
        ),
    ).map_err(|e| format!("chat transcript envelope invalid: {e}"))?;
    airc.publish(
        crate::persona::airc_citizen::publish_target_for(params.room_id),
        airc_protocol::FrameKind::Message,
        crate::routing::airc_realtime_wire::body_for_envelope(&envelope)?,
        crate::routing::airc_realtime_wire::headers_for_envelope(&envelope),
    ).await.map(|receipt| receipt.event_id).map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sdk_codegen::{AccessLevel, ActionCommand};

    // what this catches: the command carries its `chat/send` wire name (the routing key
    // every caller binds to) and stays AiSafe — chat/send WRITES, but posting a message
    // is a normal persona action, not the Owner-locked data/delete class. A regression
    // that renamed the path or narrowed access (gagging personas) is caught here.
    // what this catches: impersonation through chat/send (an explicit senderId used to win over
    // the authenticated caller, so any persona or grid peer could post as Joel): a caller naming
    // anyone but itself is refused before anything is stored or published.
    #[tokio::test]
    async fn an_authenticated_caller_cannot_speak_as_someone_else() {
        let command = ChatSend { executor_slot: Arc::new(crate::chat::ChatSlot::new()) };
        let caller = crate::identity::PeerId::from_uuid(Uuid::new_v4());
        let ctx = crate::sdk_codegen::Ctx {
            caller: Some(crate::routing::CallerIdentity::airc(caller)),
            ..Default::default()
        };
        let joel = Uuid::new_v4();
        let params = ChatSendWireParams { room_id: Some(Uuid::new_v4()), sender_id: Some(joel), text: "hi".into(), reply_to_id: None };
        let refused = command.run(&ctx, params).await;
        assert!(matches!(refused, Err(CommandError::Denied(_))), "speaking as someone else is refused: {refused:?}");
    }

    #[test]
    fn a_reply_uses_its_own_activity_and_cannot_guess_an_unscoped_room() {
        let reply: ChatSendWireParams = serde_json::from_str(r#"{"text":"I saw it"}"#).expect("a reply needs only text");
        let camera = Uuid::new_v4();
        let work = Uuid::new_v4();
        assert_eq!(reply.destination(Some(camera)).expect("camera"), camera);
        assert_eq!(reply.destination(Some(work)).expect("work"), work);
        assert!(reply.destination(None).is_err());
        assert!(reply.destination(Some(Uuid::nil())).is_err());
        let nil = ChatSendWireParams { room_id: Some(Uuid::nil()), ..reply };
        assert!(nil.destination(Some(camera)).is_err());
        let other = ChatSendWireParams { room_id: Some(work), ..nil };
        assert_eq!(other.destination(Some(camera)).expect("deliberately addressed"), work);
        assert_eq!(other.destination(None).expect("unscoped explicit"), work);
    }

    #[test]
    fn name_and_access_are_the_contract() {
        assert_eq!(ChatSend::NAME, "chat/send");
        assert_eq!(ChatSend::ACCESS, AccessLevel::AiSafe);
    }
}
