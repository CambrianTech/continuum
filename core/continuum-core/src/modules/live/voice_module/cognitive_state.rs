//! A persona's cognitive state, shown on her avatar.

use super::super::*;

impl VoiceModule {
    pub(super) async fn cmd_set_cognitive_state(&self, p: &Params<'_>) -> Result<CommandResult, String> {
        let user_id = p.str("user_id")?;
        let state_str = p.str("state")?;

        use crate::live::session::cognitive_animation::CognitiveState;
        let state = match state_str {
            "evaluating" => CognitiveState::Evaluating,
            "generating" => CognitiveState::Generating,
            "idle" => CognitiveState::Idle,
            _ => return Err(format!("Invalid cognitive state: {state_str} (expected evaluating|generating|idle)")),
        };

        #[cfg(feature = "avatar-3d")]
        let found = if let Some(bevy_system) = crate::live::video::bevy_renderer::try_get()
        {
            bevy_system.set_cognitive_state_by_identity(user_id, state)
        } else {
            false
        };
        // Built without `avatar-3d`: no 3D avatar exists to carry the state, so
        // nothing was set — the same answer as a renderer that isn't running.
        #[cfg(not(feature = "avatar-3d"))]
        let found = {
            let _ = (user_id, state);
            false
        };

        Ok(CommandResult::Json(serde_json::json!({ "set": found })))
    }
}
