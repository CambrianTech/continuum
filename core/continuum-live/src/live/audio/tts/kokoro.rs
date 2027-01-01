//! Kokoro TTS Adapter
//!
//! Local TTS inference using Kokoro-82M v1.0 via ONNX Runtime.
//! Uses espeak-ng for phonemization + Kokoro vocab for tokenization.
//!
//! GPU Acceleration:
//! - CoreML (Apple Silicon) - macOS
//! - CUDA (NVIDIA GPUs) - Linux/Windows

use super::normalize;
use super::{SynthesisResult, TTSError, TextToSpeech, VoiceInfo};
use crate::gpu::memory_manager::{GpuPriority, GpuSubsystem};
use crate::gpu::tracker::GpuModelTracker;
use crate::live::audio::reloadable::ReloadableModel;
use crate::live::audio::voice_catalog::{NoHome, KOKORO_MODEL, KOKORO_SPEAKERS, KOKORO_TOKENIZER};
use crate::{clog_info, clog_warn};
use async_trait::async_trait;
use ndarray;
use ort::session::builder::GraphOptimizationLevel;
use ort::session::Session;
use parking_lot::Mutex;
use std::collections::HashMap;
use std::path::PathBuf;
use std::process::Command;
use std::sync::Arc;

/// Global Kokoro session + tokenizer
static KOKORO_SESSION: ReloadableModel<Mutex<KokoroModel>> = ReloadableModel::new("Kokoro");

/// GPU allocation tracking for the loaded Kokoro ONNX model.
static KOKORO_GPU: GpuModelTracker = GpuModelTracker::new("Kokoro");

/// Kokoro model wrapper
struct KokoroModel {
    session: Session,
    vocab: HashMap<char, i64>,
    voices_dir: PathBuf,
    /// Cached voice embeddings: voice_id -> (N, 256) float32 array
    voice_cache: HashMap<String, Vec<Vec<f32>>>,
    #[allow(dead_code)]
    sample_rate: u32,
}

/// The part of Kokoro's `tokenizer.json` this adapter reads.
#[derive(serde::Deserialize)]
struct Tokenizer {
    model: TokenizerModel,
}

#[derive(serde::Deserialize)]
struct TokenizerModel {
    vocab: HashMap<String, i64>,
}

/// Available Kokoro voices
const KOKORO_VOICES: &[(&str, &str, &str)] = &[
    ("af", "American Female (default)", "en-US"),
    ("af_bella", "Bella", "en-US"),
    ("af_nicole", "Nicole", "en-US"),
    ("af_sarah", "Sarah", "en-US"),
    ("af_sky", "Sky", "en-US"),
    ("am_adam", "Adam", "en-US"),
    ("am_michael", "Michael", "en-US"),
    ("bf_emma", "Emma", "en-GB"),
    ("bf_isabella", "Isabella", "en-GB"),
    ("bm_george", "George", "en-GB"),
    ("bm_lewis", "Lewis", "en-GB"),
];

/// A voice file cannot be located: the adapter's own "not loaded".
fn no_home(homeless: NoHome) -> TTSError {
    TTSError::ModelNotLoaded(homeless.to_string())
}

/// Kokoro TTS Adapter
pub struct KokoroTTS {
    model_path: Option<PathBuf>,
}

impl KokoroTTS {
    pub fn new() -> Self {
        Self { model_path: None }
    }

    #[allow(dead_code)]
    pub fn with_model_path(model_path: PathBuf) -> Self {
        Self {
            model_path: Some(model_path),
        }
    }

    /// The model file: the one given, else the catalogued one when this node holds it whole.
    fn find_model_path(&self) -> Result<Option<PathBuf>, TTSError> {
        if let Some(given) = self.model_path.as_ref().filter(|path| path.exists()) {
            return Ok(Some(given.clone()));
        }
        let here = KOKORO_MODEL.is_here().map_err(no_home)?;
        if !here {
            return Ok(None);
        }
        KOKORO_MODEL.path().map(Some).map_err(no_home)
    }

    /// Load Kokoro's vocabulary from its tokenizer.json (HuggingFace format).
    fn load_vocab() -> Result<HashMap<char, i64>, TTSError> {
        let tokenizer_path = KOKORO_TOKENIZER.path().map_err(no_home)?;
        let content = std::fs::read_to_string(&tokenizer_path).map_err(TTSError::IoError)?;

        let tokenizer: Tokenizer = serde_json::from_str(&content)
            .map_err(|e| TTSError::ModelNotLoaded(format!("Failed to parse tokenizer.json: {e}")))?;

        let mut vocab = HashMap::new();
        for (key, value) in tokenizer.model.vocab {
            if let Some(ch) = key.chars().next() {
                vocab.insert(ch, value);
            }
        }

        clog_info!(
            "Kokoro vocab loaded from tokenizer.json: {} entries",
            vocab.len()
        );
        Ok(vocab)
    }

    /// Load voice embedding from .bin file
    fn load_voice_embedding(
        voices_dir: &PathBuf,
        voice_id: &str,
    ) -> Result<Vec<Vec<f32>>, TTSError> {
        // Each voice has its own speaker file; a speaker not fetched yet is said, never replaced by another's.
        let voice_path = voices_dir.join(format!("{voice_id}.bin"));
        if !voice_path.exists() {
            return Err(TTSError::VoiceNotFound(format!("Kokoro's speaker {voice_id} is not on this node yet")));
        }

        let bytes = std::fs::read(&voice_path).map_err(TTSError::IoError)?;

        // Parse as float32 array
        let num_floats = bytes.len() / 4;
        let mut floats = Vec::with_capacity(num_floats);
        for chunk in bytes.chunks_exact(4) {
            floats.push(f32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]));
        }

        // Reshape to (N, 256)
        let embedding_dim = 256;
        let num_rows = num_floats / embedding_dim;
        let mut embeddings = Vec::with_capacity(num_rows);
        for row in 0..num_rows {
            let start = row * embedding_dim;
            let end = start + embedding_dim;
            embeddings.push(floats[start..end].to_vec());
        }

        clog_info!(
            "Loaded voice '{}': {} style vectors ({}x{})",
            voice_id,
            num_rows,
            num_rows,
            embedding_dim
        );

        Ok(embeddings)
    }

    /// Normalize voice ID to a known voice
    fn normalize_voice(voice: &str) -> &str {
        for (id, _, _) in KOKORO_VOICES {
            if *id == voice {
                return id;
            }
        }
        "af" // Default
    }

    /// Call espeak-ng to phonemize text (same as Piper, but returns raw IPA string)
    fn phonemize(text: &str) -> Result<String, TTSError> {
        let espeak_ng_bin = std::env::var("ESPEAK_NG_BIN").unwrap_or_else(|_| "espeak-ng".to_string()); // unset: the phonemizer on PATH
        let output = Command::new(espeak_ng_bin)
            .args(["-v", "en-us", "-q", "--ipa=3"])
            .arg(text)
            .output()
            .map_err(|e| TTSError::SynthesisFailed(format!("Failed to run espeak-ng: {e}")))?;

        if !output.status.success() {
            return Err(TTSError::SynthesisFailed(format!(
                "espeak-ng failed: {}",
                String::from_utf8_lossy(&output.stderr)
            )));
        }

        let phonemes = String::from_utf8_lossy(&output.stdout)
            .trim()
            .to_string()
            .replace(['\u{200D}', '\u{200C}', '\u{FEFF}'], "") // Zero-width characters
            .replace(['\n', '\r'], " ");

        Ok(phonemes)
    }

    /// Tokenize phoneme string using Kokoro vocab
    fn tokenize(phonemes: &str, vocab: &HashMap<char, i64>) -> Vec<i64> {
        let mut tokens = Vec::with_capacity(phonemes.len() + 2);

        // Start padding token
        tokens.push(0);

        // Map each phoneme character through vocab (skip unknown chars)
        for ch in phonemes.chars() {
            if let Some(&id) = vocab.get(&ch) {
                tokens.push(id);
            }
            // Unknown chars are silently skipped (filtered out)
        }

        // End padding token
        tokens.push(0);

        tokens
    }

    /// Keep `tokens` within `longest`, ending on the padding token. A voice holds one style vector per token
    /// count, so the number it holds is the longest input it can say: read from the voice, never a constant.
    fn fit(tokens: &mut Vec<i64>, longest: usize) {
        if tokens.len() > longest {
            tokens.truncate(longest);
            if let Some(last) = tokens.last_mut() {
                *last = 0;
            }
        }
    }

    /// Synchronous synthesis
    fn synthesize_sync(
        session: &Arc<Mutex<KokoroModel>>,
        text: &str,
        voice: &str,
        speed: f32,
    ) -> Result<SynthesisResult, TTSError> {
        if text.is_empty() {
            return Err(TTSError::InvalidText("Text cannot be empty".into()));
        }

        let voice_id = Self::normalize_voice(voice);
        let mut model = session.lock();

        // Step 1: Phonemize text via espeak-ng
        let phonemes = Self::phonemize(text)?;
        clog_info!(
            "Kokoro phonemized: '{}' -> '{}'",
            super::truncate_str(text, 40),
            super::truncate_str(&phonemes, 60)
        );

        // Step 2: Tokenize using Kokoro vocab
        let mut tokens = Self::tokenize(&phonemes, &model.vocab);
        if tokens.len() < 3 {
            return Err(TTSError::InvalidText(
                "Text produced no valid tokens".into(),
            ));
        }

        // Step 3: The voice's style vectors, loaded the first time this voice speaks
        let model = &mut *model; // the guard's fields are borrowed apart from here on
        let voice_embeddings = match model.voice_cache.entry(voice_id.to_string()) {
            std::collections::hash_map::Entry::Occupied(held) => held.into_mut(),
            std::collections::hash_map::Entry::Vacant(free) => free.insert(Self::load_voice_embedding(&model.voices_dir, voice_id)?),
        };
        Self::fit(&mut tokens, voice_embeddings.len());
        let token_count = tokens.len();
        clog_info!("Kokoro tokenized: {} tokens", token_count);

        // Select style vector based on token count (clamped to available range)
        let style_idx = token_count.min(voice_embeddings.len().saturating_sub(1));
        let style_vector = &voice_embeddings[style_idx];

        // Step 4: Build ONNX input tensors
        // input_ids: shape (1, token_count)
        let input_ids = ndarray::Array2::from_shape_vec((1, token_count), tokens).map_err(|e| {
            TTSError::SynthesisFailed(format!("Failed to create input_ids tensor: {e}"))
        })?;

        // style: shape (1, 256)
        let style =
            ndarray::Array2::from_shape_vec((1, 256), style_vector.clone()).map_err(|e| {
                TTSError::SynthesisFailed(format!("Failed to create style tensor: {e}"))
            })?;

        // speed: shape (1,)
        let speed_tensor = ndarray::Array1::from_vec(vec![speed]);

        // Step 5: Run ONNX inference
        let input_ids_tensor = ort::value::Tensor::from_array(input_ids).map_err(|e| {
            TTSError::SynthesisFailed(format!("Failed to create input_ids tensor: {e}"))
        })?;
        let style_tensor = ort::value::Tensor::from_array(style).map_err(|e| {
            TTSError::SynthesisFailed(format!("Failed to create style tensor: {e}"))
        })?;
        let speed_ort_tensor = ort::value::Tensor::from_array(speed_tensor).map_err(|e| {
            TTSError::SynthesisFailed(format!("Failed to create speed tensor: {e}"))
        })?;
        let outputs = model
            .session
            .run(ort::inputs![
                "input_ids" => input_ids_tensor,
                "style" => style_tensor,
                "speed" => speed_ort_tensor
            ])
            .map_err(|e| TTSError::SynthesisFailed(format!("ONNX inference failed: {e}")))?;

        // Step 6: Extract audio output
        let (_, audio_data) = outputs[0]
            .try_extract_tensor::<f32>()
            .map_err(|e| TTSError::SynthesisFailed(format!("Failed to extract audio: {e}")))?;

        // Step 7: Normalize to standard 16kHz i16 PCM via shared audio utilities
        let f32_samples: Vec<f32> = audio_data.to_vec();
        let result = normalize::normalize_audio(&f32_samples, 24000)?;

        clog_info!(
            "Kokoro synthesized {} samples ({}ms) for '{}...'",
            result.samples.len(),
            result.duration_ms,
            super::truncate_str(text, 30)
        );

        Ok(result)
    }
}

impl Default for KokoroTTS {
    fn default() -> Self {
        Self::new()
    }
}

impl From<ort::Error> for TTSError {
    fn from(e: ort::Error) -> Self {
        TTSError::SynthesisFailed(e.to_string())
    }
}

#[async_trait]
impl TextToSpeech for KokoroTTS {
    fn name(&self) -> &'static str {
        "kokoro"
    }

    fn description(&self) -> &'static str {
        "Local Kokoro TTS (82M params, ONNX, espeak-ng phonemizer)"
    }

    fn is_initialized(&self) -> bool {
        KOKORO_SESSION.is_loaded()
    }

    async fn initialize(&self) -> Result<(), TTSError> {
        if KOKORO_SESSION.is_loaded() {
            clog_info!("Kokoro already initialized");
            return Ok(());
        }

        // Find model
        let Some(model_path) = self.find_model_path()? else {
            return Err(TTSError::ModelNotLoaded(format!("Kokoro's model ({}) is not on this node yet", KOKORO_MODEL.place)));
        };

        // A voice that cannot phonemize cannot speak: say so at the start, naming the program, not at her first line.
        Self::phonemize("a")?;

        // Its voices are the files beside the catalogued one.
        let voice = KOKORO_SPEAKERS[0].path().map_err(no_home)?;
        let Some(voices_dir) = voice.parent().map(PathBuf::from) else {
            return Err(TTSError::ModelNotLoaded(format!("{} has no directory", voice.display())));
        };

        // Load vocab
        let vocab = Self::load_vocab()?;

        let num_threads = num_cpus::get();
        // Use all available cores for intra-op parallelism (matrix ops within a node).
        // On Apple Silicon M-series: 8-12 performance cores.
        // On server CPUs: 16-64 cores. Cap at 8 to avoid scheduler overhead.
        let intra_threads = num_threads.min(8);
        // Inter-op: parallelize independent graph nodes (2 threads is optimal for Kokoro's graph)
        let inter_threads = 2;

        clog_info!(
            "Loading Kokoro model from: {:?} (intra_threads={}, inter_threads={})",
            model_path,
            intra_threads,
            inter_threads
        );

        // GPU execution providers via the centralized helper (#985 / #964).
        // Per architecture, CPU fallback is forbidden — TTS matmul must
        // run on GPU. Pre-this-PR Kokoro never configured an EP at all,
        // so ORT's implicit CPU EP took every op silently. The helper
        // adds the right EP for the current build (CoreML on Mac,
        // CUDA on Linux+Nvidia) and hard-fails when neither is available.
        let providers = crate::inference::ort_providers::build_ort_gpu_execution_providers()
            .map_err(|e| {
                TTSError::ModelNotLoaded(format!("ORT GPU EP setup failed (Kokoro TTS): {e}"))
            })?;
        let session = Session::builder()?
            .with_execution_providers(providers)?
            .with_optimization_level(GraphOptimizationLevel::Level3)?
            .with_intra_threads(intra_threads)?
            .with_inter_threads(inter_threads)?
            .commit_from_file(&model_path)?;

        let model = KokoroModel {
            session,
            vocab,
            voices_dir,
            voice_cache: HashMap::new(),
            sample_rate: 24000,
        };

        // Track GPU allocation for TTS model (non-critical: proceed on failure)
        let _ = KOKORO_GPU.track_file(
            GpuSubsystem::Tts,
            &model_path,
            super::gpu_manager(),
            GpuPriority::Interactive,
        );

        let _ = KOKORO_SESSION.load_with(|| Ok::<_, TTSError>(Mutex::new(model)));

        clog_info!("Kokoro model loaded successfully");
        Ok(())
    }

    async fn synthesize(&self, text: &str, voice: &str) -> Result<SynthesisResult, TTSError> {
        KOKORO_GPU.touch();

        let session = KOKORO_SESSION
            .get()
            .ok_or_else(|| TTSError::ModelNotLoaded("Kokoro not initialized".into()))?;

        let text = text.to_string();
        let voice = voice.to_string();

        tokio::task::spawn_blocking(move || Self::synthesize_sync(&session, &text, &voice, 1.0))
            .await
            .map_err(|e| TTSError::SynthesisFailed(format!("Task join error: {e}")))?
    }

    async fn shutdown(&self) -> Result<(), TTSError> {
        if KOKORO_SESSION.unload() {
            KOKORO_GPU.release();
            clog_info!("Kokoro: Models unloaded (~82MB freed)");
        }
        Ok(())
    }

    fn available_voices(&self) -> Vec<VoiceInfo> {
        KOKORO_VOICES
            .iter()
            .map(|(id, name, lang)| VoiceInfo {
                id: id.to_string(),
                name: name.to_string(),
                language: lang.to_string(),
                gender: if id.contains("m_") {
                    Some("male".to_string())
                } else {
                    Some("female".to_string())
                },
                description: None,
            })
            .collect()
    }

    fn default_voice(&self) -> &str {
        "af"
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // ========================================================================
    // Unit Tests (no model files needed)
    // ========================================================================

    #[test]
    fn test_kokoro_adapter_basics() {
        let adapter = KokoroTTS::new();
        assert_eq!(adapter.name(), "kokoro");
        assert!(!adapter.is_initialized());
        assert_eq!(adapter.default_voice(), "af");
        assert_eq!(
            adapter.description(),
            "Local Kokoro TTS (82M params, ONNX, espeak-ng phonemizer)"
        );
    }

    #[test]
    fn test_available_voices_non_empty() {
        let adapter = KokoroTTS::new();
        let voices = adapter.available_voices();
        assert!(!voices.is_empty(), "Should have at least one voice");
        assert!(
            voices.iter().any(|v| v.id == "af"),
            "Should have default 'af' voice"
        );
        assert!(
            voices.iter().any(|v| v.id == "am_adam"),
            "Should have 'am_adam' voice"
        );
        // Verify gender tagging
        let adam = voices.iter().find(|v| v.id == "am_adam").unwrap();
        assert_eq!(adam.gender.as_deref(), Some("male"));
        let bella = voices.iter().find(|v| v.id == "af_bella").unwrap();
        assert_eq!(bella.gender.as_deref(), Some("female"));
    }


    #[test]
    fn test_tokenize_basic_vocab() {
        let mut vocab = HashMap::new();
        vocab.insert('h', 50);
        vocab.insert('e', 47);
        vocab.insert('l', 54);
        vocab.insert('o', 57);

        let tokens = KokoroTTS::tokenize("helo", &vocab);
        // Should be: [0, 50, 47, 54, 57, 0]
        assert_eq!(tokens[0], 0, "Start padding");
        assert_eq!(tokens[1], 50); // h
        assert_eq!(tokens[2], 47); // e
        assert_eq!(tokens[3], 54); // l
        assert_eq!(tokens[4], 57); // o
        assert_eq!(*tokens.last().unwrap(), 0, "End padding");
        assert_eq!(tokens.len(), 6);
    }

    #[test]
    fn test_tokenize_unknown_chars_skipped() {
        let mut vocab = HashMap::new();
        vocab.insert('a', 10);
        vocab.insert('b', 11);

        // 'x' and 'y' are not in vocab — should be silently skipped
        let tokens = KokoroTTS::tokenize("axby", &vocab);
        // Should be: [0, 10, 11, 0] — only a and b mapped
        assert_eq!(tokens[0], 0);
        assert_eq!(tokens[1], 10); // a
        assert_eq!(tokens[2], 11); // b
        assert_eq!(*tokens.last().unwrap(), 0);
        assert_eq!(tokens.len(), 4);
    }

    #[test]
    fn test_tokenize_empty_phonemes() {
        let vocab = HashMap::new();
        let tokens = KokoroTTS::tokenize("", &vocab);
        // Should be: [0, 0] — start and end padding only
        assert_eq!(tokens, vec![0, 0]);
    }

    #[test]
    fn a_line_longer_than_the_voice_holds_ends_on_the_padding_token() {
        // what this catches: a long line sent whole to a voice with fewer style vectors than tokens
        // (an index past the voice's end), or cut without its closing padding token.
        let mut vocab = HashMap::new();
        vocab.insert('a', 10);
        let mut tokens = KokoroTTS::tokenize(&"a".repeat(600), &vocab);
        assert_eq!(tokens.len(), 602);
        KokoroTTS::fit(&mut tokens, 512);
        assert_eq!((tokens.len(), tokens.first(), tokens.last()), (512, Some(&0), Some(&0)));
        let mut short = vec![0, 10, 0];
        KokoroTTS::fit(&mut short, 512);
        assert_eq!(short, [0, 10, 0], "a line the voice holds is said whole");
    }

    // what this catches: a voice the adapter offers with no speaker file in the catalog, so a resident
    // given that voice is never heard (before 2027-01-01 she was silently given `af`, and every resident
    // on a node sounded the same).
    #[test]
    fn every_voice_offered_has_its_own_speaker_file() {
        for (voice, _, _) in KOKORO_VOICES {
            let file = crate::live::audio::voice_catalog::kokoro_speaker(voice);
            assert!(file.is_some_and(|file| file.place.ends_with(&format!("voices/{voice}.bin"))), "{voice} has no speaker file");
        }
        assert_eq!(KOKORO_VOICES.len(), KOKORO_SPEAKERS.len(), "a speaker file no voice uses");
    }

    #[test]
    fn test_normalize_voice_known() {
        assert_eq!(KokoroTTS::normalize_voice("af"), "af");
        assert_eq!(KokoroTTS::normalize_voice("am_adam"), "am_adam");
        assert_eq!(KokoroTTS::normalize_voice("bf_emma"), "bf_emma");
    }

    #[test]
    fn test_normalize_voice_unknown_defaults() {
        assert_eq!(KokoroTTS::normalize_voice("nonexistent"), "af");
        assert_eq!(KokoroTTS::normalize_voice(""), "af");
    }

    // ========================================================================
    // Need espeak-ng on this machine. Run with:
    //   cargo test --package continuum-live -- --ignored kokoro
    // ========================================================================

    #[test]
    #[ignore] // Requires espeak-ng installed
    fn test_phonemize_real() {
        let phonemes = KokoroTTS::phonemize("Hello world").expect("Phonemization failed");
        assert!(!phonemes.is_empty(), "Phonemes should not be empty");
        // Should contain IPA characters, not ASCII text
        assert!(
            phonemes.contains('ə') || phonemes.contains('ɛ') || phonemes.contains('ˈ'),
            "Expected IPA characters in output, got: '{}'",
            phonemes
        );
        println!("Phonemized 'Hello world' -> '{}'", phonemes);
    }

    #[test]
    #[ignore] // Requires espeak-ng installed
    fn test_phonemize_empty_input() {
        // espeak-ng with empty string should return empty or minimal output
        let result = KokoroTTS::phonemize("");
        // Either succeeds with empty/whitespace or fails gracefully
        match result {
            Ok(phonemes) => println!("Empty input phonemized to: '{}'", phonemes),
            Err(e) => println!("Empty input correctly failed: {}", e),
        }
    }
}
