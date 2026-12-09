//! Production VAD Configuration
//!
//! Two-stage VAD system optimized for:
//! - High recall (don't skip speech)
//! - Complete sentences (not fragments)
//! - Low latency (fast silence detection)
//! - Perfect noise rejection

use super::{SileroRawVAD, VADError, VoiceActivityDetection, WebRtcVAD};
use crate::{clog_debug, clog_info};
use std::collections::VecDeque;
use std::time::Instant;

/// Production VAD configuration
#[derive(Debug, Clone)]
pub struct ProductionVADConfig {
    /// Silero confidence threshold (0.3 = catch more speech, 0.5 = conservative)
    pub silero_threshold: f32,

    /// WebRTC aggressiveness (0-3, higher = more aggressive filtering)
    pub webrtc_aggressiveness: u8,

    /// Silence threshold in frames before ending transcription
    /// 40 frames @ 32ms = 1.28 seconds (allows natural pauses)
    pub silence_threshold_frames: u32,

    /// Minimum speech frames before transcribing (avoid spurious detections)
    pub min_speech_frames: u32,

    /// Pre-speech buffer (ms) - capture audio before speech detected
    pub pre_speech_buffer_ms: u32,

    /// Post-speech buffer (ms) - continue after last speech
    pub post_speech_buffer_ms: u32,

    /// Use two-stage VAD (WebRTC → Silero) for 5400x faster silence processing
    pub use_two_stage: bool,

    /// Maximum sentence duration in frames before forced split
    /// Prevents unbounded buffer accumulation during continuous speech
    /// 312 frames × 32ms = ~10 seconds (Whisper handles up to 30s but CPU is slow)
    pub max_sentence_frames: u32,
}

impl Default for ProductionVADConfig {
    fn default() -> Self {
        Self {
            // Lowered threshold to catch more speech
            silero_threshold: 0.3,

            // Moderate WebRTC aggressiveness
            webrtc_aggressiveness: 2,

            // FAST: 8 frames × 32ms = 256ms silence before utterance ends
            // This enables more conversational, responsive interactions
            // Trade-off: May split long pauses mid-thought (future: sentence detection)
            silence_threshold_frames: 8,

            // Minimum 3 frames (96ms) to avoid spurious detections
            min_speech_frames: 3,

            // Buffer around speech for context
            pre_speech_buffer_ms: 300,
            post_speech_buffer_ms: 300, // Reduced for faster feedback

            // Two-stage for performance
            use_two_stage: true,

            // Force split at 10 seconds (312 frames × 32ms)
            // Prevents Whisper from getting 38s+ audio chunks that take forever on CPU
            max_sentence_frames: 312,
        }
    }
}

/// Sentence buffer for capturing complete utterances
struct SentenceBuffer {
    /// Buffered audio chunks
    chunks: VecDeque<Vec<i16>>,

    /// Last time speech was detected
    last_speech_time: Option<Instant>,

    /// Number of consecutive silence frames
    silence_frames: u32,

    /// Number of speech frames in current buffer
    speech_frames: u32,

    /// Configuration
    config: ProductionVADConfig,

    /// Frame size in samples
    frame_size: usize,
}

impl SentenceBuffer {
    fn new(config: ProductionVADConfig) -> Self {
        Self {
            chunks: VecDeque::new(),
            last_speech_time: None,
            silence_frames: 0,
            speech_frames: 0,
            config,
            frame_size: continuum_base::audio_constants::AUDIO_FRAME_SIZE, // 512 (32ms @ 16kHz) — matches Silero's trained chunk size
        }
    }

    /// Add a frame to the buffer
    fn add_frame(&mut self, audio: &[i16], is_speech: bool) {
        // Pre-speech buffering: always keep recent audio
        let pre_buffer_frames = (self.config.pre_speech_buffer_ms as usize * 16) / self.frame_size; // ~10 frames

        if self.chunks.len() >= pre_buffer_frames && self.speech_frames == 0 {
            // Remove oldest frame if we're not recording speech
            self.chunks.pop_front();
        }

        // Add current frame
        self.chunks.push_back(audio.to_vec());

        if is_speech {
            self.last_speech_time = Some(Instant::now());
            self.silence_frames = 0;
            self.speech_frames += 1;
        } else if self.last_speech_time.is_some() {
            // Silence during an active utterance
            self.silence_frames += 1;
        }
    }

    /// Should we transcribe the buffer?
    fn should_transcribe(&self) -> bool {
        if self.speech_frames < self.config.min_speech_frames {
            return false; // Too short, probably spurious
        }

        // Force split at max sentence length (prevents 38s+ chunks that overwhelm Whisper)
        let total_frames = self.speech_frames + self.silence_frames;
        if total_frames >= self.config.max_sentence_frames {
            return true;
        }

        // End of sentence: long enough silence
        self.silence_frames >= self.config.silence_threshold_frames
    }

    /// Get all buffered audio
    fn get_audio(&self) -> Vec<i16> {
        self.chunks.iter().flatten().copied().collect()
    }

    /// Clear the buffer
    fn clear(&mut self) {
        self.chunks.clear();
        self.last_speech_time = None;
        self.silence_frames = 0;
        self.speech_frames = 0;
    }
}

/// Two-stage production VAD
///
/// Stage 1: WebRTC (1-10μs) - Fast pre-filter
/// Stage 2: Silero (54ms) - Accurate confirmation
///
/// Benefits:
/// - 5400x faster on silence (10μs vs 54ms)
/// - Same accuracy on speech (both stages run)
/// - Complete sentences (buffering strategy)
/// - High recall (lowered threshold)
pub struct ProductionVAD {
    webrtc: WebRtcVAD,
    silero: SileroRawVAD,
    config: ProductionVADConfig,
    buffer: SentenceBuffer,
    initialized: bool,
    frame_count: u64,
    pending_audio: std::collections::VecDeque<i16>,
}

impl ProductionVAD {
    /// Create new production VAD with default config
    pub fn new() -> Self {
        Self::with_config(ProductionVADConfig::default())
    }

    /// Create with custom configuration
    pub fn with_config(config: ProductionVADConfig) -> Self {
        let webrtc = WebRtcVAD::with_aggressiveness(config.webrtc_aggressiveness);
        let silero = SileroRawVAD::new();
        let buffer = SentenceBuffer::new(config.clone());

        Self {
            webrtc,
            silero,
            config,
            buffer,
            initialized: false,
            frame_count: 0,
            pending_audio: std::collections::VecDeque::new(),
        }
    }

    /// Initialize both VAD stages (SYNC - model loading is sync)
    pub fn initialize(&mut self) -> Result<(), VADError> {
        clog_info!("🎤 VAD: Initializing WebRTC stage...");
        self.webrtc.initialize()?;
        clog_info!("🎤 VAD: WebRTC OK. Initializing Silero stage...");
        self.silero.initialize()?;
        clog_info!("🎤 VAD: Both stages initialized successfully");
        self.initialized = true;
        Ok(())
    }

    /// Process a frame and return complete sentence when ready (SYNC - pure computation)
    ///
    /// Returns:
    /// - `Ok(Some(audio))` when complete sentence is ready for transcription
    /// - `Ok(None)` when still buffering
    /// - `Err(_)` on processing error
    pub fn process_frame(&mut self, audio: &[i16]) -> Result<Option<Vec<i16>>, VADError> {
        if !self.initialized {
            return Err(VADError::ModelNotLoaded(
                "ProductionVAD not initialized".into(),
            ));
        }

        // Transport packets are not VAD frames. LiveKit supplies 160 samples
        // (10ms); the prefilter skips partial 240-sample chunks and Silero is
        // trained on 512. Preserve every sample across packet boundaries.
        self.pending_audio.extend(audio.iter().copied());
        while let Some(frame) = take_analysis_frame(&mut self.pending_audio) {
            if let Some(sentence) = self.process_analysis_frame(&frame)? {
                return Ok(Some(sentence));
            }
        }
        Ok(None)
    }

    fn process_analysis_frame(&mut self, audio: &[i16]) -> Result<Option<Vec<i16>>, VADError> {
        self.frame_count += 1;
        let max_amp = audio.iter().map(|s| s.unsigned_abs()).max().unwrap_or(0);

        let is_speech = if self.config.use_two_stage {
            // Stage 1: Fast pre-filter (1-10μs)
            let quick_result = self.webrtc.detect(audio)?;

            if !quick_result.is_speech {
                // Debug: log WebRTC rejections periodically
                if self.frame_count.is_multiple_of(100) {
                    clog_debug!("VAD frame #{}: WebRTC=silence, max_amp={}, speech_frames={}, silence_frames={}",
                        self.frame_count, max_amp, self.buffer.speech_frames, self.buffer.silence_frames);
                }
                // Definite silence - skip expensive Silero check
                false
            } else {
                // Possible speech - confirm with Silero (54ms)
                let accurate_result = self.silero.detect(audio)?;
                let confirmed = accurate_result.confidence > self.config.silero_threshold;
                // Periodic Silero decision log (every 100th speech frame, not every frame)
                if self.frame_count.is_multiple_of(100) {
                    clog_debug!("VAD frame #{}: WebRTC=SPEECH, Silero={:.3} (threshold={:.1}), confirmed={}, max_amp={}",
                        self.frame_count, accurate_result.confidence, self.config.silero_threshold,
                        confirmed, max_amp);
                }
                confirmed
            }
        } else {
            // Single-stage: Silero only (54ms every frame)
            let result = self.silero.detect(audio)?;
            result.confidence > self.config.silero_threshold
        };

        // Add to buffer
        self.buffer.add_frame(audio, is_speech);

        // Check if we have a complete sentence
        if self.buffer.should_transcribe() {
            let complete_audio = self.buffer.get_audio();
            clog_info!(
                "VAD: Sentence complete! speech_frames={}, total_samples={}",
                self.buffer.speech_frames,
                complete_audio.len()
            );
            self.buffer.clear();
            Ok(Some(complete_audio))
        } else {
            Ok(None)
        }
    }

    /// Get current configuration
    pub fn config(&self) -> &ProductionVADConfig {
        &self.config
    }
}

impl Default for ProductionVAD {
    fn default() -> Self {
        Self::new()
    }
}

fn take_analysis_frame(pending: &mut std::collections::VecDeque<i16>) -> Option<Vec<i16>> {
    let size = continuum_base::audio_constants::AUDIO_FRAME_SIZE;
    if pending.len() < size {
        return None;
    }
    Some(pending.drain(..size).collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    // Real WebRTC input was always silence: 160-sample packets never reached
    // the prefilter's minimum chunk. Framing must preserve order and the tail.
    #[test]
    fn transport_packet_boundaries_preserve_vad_samples() {
        let source: Vec<i16> = (0..1600).collect();
        let mut pending = std::collections::VecDeque::new();
        let mut emitted = Vec::new();
        for packet in source.chunks(160) {
            pending.extend(packet.iter().copied());
            while let Some(frame) = take_analysis_frame(&mut pending) {
                assert_eq!(frame.len(), 512);
                emitted.extend(frame);
            }
        }
        assert_eq!(emitted.len(), 1536);
        emitted.extend(pending);
        assert_eq!(emitted, source);
    }

    #[test]
    fn test_sentence_buffer() {
        let config = ProductionVADConfig {
            silence_threshold_frames: 3,
            min_speech_frames: 2,
            ..Default::default()
        };

        let mut buffer = SentenceBuffer::new(config);

        // Add speech frames
        buffer.add_frame(&vec![1; 480], true);
        buffer.add_frame(&vec![2; 480], true);

        assert!(!buffer.should_transcribe()); // Not enough silence yet

        // Add silence frames
        buffer.add_frame(&vec![0; 480], false);
        buffer.add_frame(&vec![0; 480], false);
        buffer.add_frame(&vec![0; 480], false);

        assert!(buffer.should_transcribe()); // 3 silence frames → ready

        let audio = buffer.get_audio();
        assert_eq!(audio.len(), 480 * 5); // 2 speech + 3 silence
    }

    #[tokio::test]
    async fn test_production_vad_config() {
        let config = ProductionVADConfig::default();

        assert_eq!(config.silero_threshold, 0.3); // Lowered for production
        assert_eq!(config.silence_threshold_frames, 8); // 0.256s (faster feedback)
        assert!(config.use_two_stage); // Performance optimization
    }
}
