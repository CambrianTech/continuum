//! `activity/open` and `activity/close`: what she hears and sees of an activity is hers to choose.
//!
//! An activity's voices and cameras are its channels. Being in the activity is what lets her open one; nothing opens one for
//! her, and opening a channel tells nobody to speak or be still.

use super::*;
use crate::persona::senses::{Act, Choice};
use continuum_live::media::openings::{ChannelKind, NotAMember, Wanted};

#[derive(Debug, Clone, Serialize, Deserialize, TS, JsonSchema)]
pub struct ActivityChannelParams {
    /// The activity's room, by name or id. Yours now when left out.
    #[serde(default)]
    pub room: Option<String>,
    /// `voice` to hear, `camera` to see.
    pub kind: ChannelKind,
    /// One channel by its name: whose voice, or which camera. Every one of the kind when left out, those that begin later too.
    #[serde(default)]
    pub channel: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, TS)]
pub struct OpenChannel {
    pub kind: ChannelKind,
    pub channel: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, TS)]
pub struct ActivityChannelsResult {
    /// What is open to you in that activity now. Empty when nothing you asked for is offered yet: it opens when it is.
    pub open: Vec<OpenChannel>,
}

/// Her choice, taken by the part of her that holds what she has open.
async fn choose(registry: &PersonaAircRuntimeRegistry, ctx: &Ctx, p: ActivityChannelParams, act: Act) -> Result<ActivityChannelsResult, CommandError> {
    let hers = caller_airc(registry, ctx)?;
    let persona = ctx.caller.as_ref().ok_or_else(|| CommandError::Denied("what is open is one mind's own, and this call names none".into()))?.peer_id.as_uuid();
    let senses = crate::persona::senses::of(persona).ok_or_else(|| CommandError::Invalid("only a mind resident on this node has channels open here".into()))?;
    let here = ctx.context_id.filter(|id| !id.is_nil()).map(|id| id.to_string());
    let activity = resolve_room(&hers, p.room.as_deref().or(here.as_deref())).await?.channel.as_uuid();
    let wanted = match p.channel {
        Some(channel) => Wanted::One(p.kind, channel.into()),
        None => Wanted::Every(p.kind),
    };
    let stopped = || CommandError::Internal("your senses stopped before taking your choice".into());
    let open = senses.choose(Choice { activity, act, wanted }).await.ok_or_else(stopped)?.map_err(|NotAMember(_)| {
        // the room resolved, so she is subscribed: her senses were told of fewer rooms than her airc handle has
        CommandError::Invalid("your senses have not taken in that you are in that activity; ask again".into())
    })?;
    let open = open.0.iter().filter(|open| open.of.activity == activity).map(|open| OpenChannel { kind: open.kind, channel: open.of.channel.to_string() }).collect();
    Ok(ActivityChannelsResult { open })
}

/// Hear or see what an activity offers.
pub(crate) struct ActivityOpen {
    pub registry: PersonaAircRuntimeRegistry,
}

#[async_trait]
impl ActionCommand for ActivityOpen {
    const NAME: &'static str = "activity/open";
    const NATIVE: bool = true;
    const DISCLOSURE: continuum_base::tool_disclosure::Disclosure = continuum_base::tool_disclosure::Disclosure::OnDemand;
    /// AiSafe: it is her own hearing and sight, in an activity she is already in.
    const ACCESS: AccessLevel = AccessLevel::AiSafe;
    const DESCRIPTION: &'static str = "Hear the voices or see the cameras of an activity you are in: all of a kind, or one by name. Yours alone; \
         it stays open until you close it or leave.";
    type Params = ActivityChannelParams;
    type Output = ActivityChannelsResult;

    async fn run(&self, ctx: &Ctx, p: ActivityChannelParams) -> Result<ActivityChannelsResult, CommandError> {
        choose(&self.registry, ctx, p, Act::Open).await
    }
}

crate::register_command!(ActivityOpen);

/// Stop hearing or seeing it.
pub(crate) struct ActivityClose {
    pub registry: PersonaAircRuntimeRegistry,
}

#[async_trait]
impl ActionCommand for ActivityClose {
    const NAME: &'static str = "activity/close";
    const NATIVE: bool = true;
    const DISCLOSURE: continuum_base::tool_disclosure::Disclosure = continuum_base::tool_disclosure::Disclosure::OnDemand;
    const ACCESS: AccessLevel = AccessLevel::AiSafe;
    const DESCRIPTION: &'static str = "Stop hearing the voices or seeing the cameras of an activity: all of a kind, or one by name. You stay in the activity.";
    type Params = ActivityChannelParams;
    type Output = ActivityChannelsResult;

    async fn run(&self, ctx: &Ctx, p: ActivityChannelParams) -> Result<ActivityChannelsResult, CommandError> {
        choose(&self.registry, ctx, p, Act::Close).await
    }
}

crate::register_command!(ActivityClose);
