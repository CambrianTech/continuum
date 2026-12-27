//! What a mind sounds like: the one place her voice is chosen, whoever is to hear it.

use super::tts::SynthesisResult;
use super::tts_service;
use crate::live::avatar::gender::gender_from_identity;
use crate::live::avatar::types::AvatarGender;

/// Words to say, and whose.
#[derive(Debug, Clone, Copy)]
pub struct Words<'a> {
    pub user_id: &'a str,
    pub text: &'a str,
    pub voice: Option<&'a str>,
    pub adapter: Option<&'a str>,
}

pub async fn synthesize(Words { user_id, text, voice, adapter }: Words<'_>) -> Result<SynthesisResult, String> {
    // TTS runs HERE in core (uses ort — safe, no webrtc in this process)
    // Name-anchored gender first so the voice matches the persona's NAME +
    // avatar ([[procedural-persona-genesis]]); id-hash only as a fallback.
    let gender = crate::live::avatar::selection::registered_gender(user_id)
        .unwrap_or_else(|| gender_from_identity(user_id)); // unwrap_or_else: a speaker with no registered avatar takes the gender its id hashes to, so its voice is the same every time
    let gender_str = match gender {
        AvatarGender::Male => "male",
        AvatarGender::Female => "female",
        // Neuter (they/them): pass "neutral" — resolve_voice_gendered picks a
        // neutral-tagged voice if the backend has one, else falls through to an
        // identity-seeded pick from the full pool (any voice is coherent with
        // they/them). Forward-compatible with neuter voices as they're added.
        AvatarGender::Neutral => "neutral",
    };

    // Gap #2 ([[procedural-persona-genesis]]): when the persona has no explicit
    // voice, seed the voice pick from its IDENTITY — NOT the literal "default",
    // which hashes to ONE voice and collapses every same-gender persona onto it.
    // The TTS resolver treats an arbitrary string as a gender-filtered per-voice
    // SEED, so `user_id` is exactly the right seed: a stable, UNIQUE voice per
    // persona, coherent with the gender + avatar (all drawn from the same id).
    let voice_seed = match voice {
        Some(v) if !v.is_empty() && v != "default" => v,
        _ => user_id,
    };
    tts_service::synthesize_speech_async(text, Some(voice_seed), adapter, Some(gender_str))
            .await
            .map_err(|e| format!("TTS synthesis failed: {}", e))
}
