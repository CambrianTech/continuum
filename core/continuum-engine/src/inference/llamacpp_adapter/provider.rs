//! `LlamaCppAdapter`'s provider surface: the [`AIProviderAdapter`] implementation (lifecycle,
//! generation, embeddings, health, model metadata). Moved out of `llamacpp_adapter.rs` unchanged,
//! the way `openai_adapter/provider.rs` holds that adapter's, so the generation path can grow
//! without crossing the file limit.

use super::*;
use continuum_types::ai::inference_error::InferenceError;

impl LlamaCppAdapter {
    /// A caller explicitly testing decode always exercises the current engine.
    pub(in crate::inference) async fn probe_decode(&self) -> Result<(), String> {
        // Tiny throwaway decode against a minimal prompt. The model
        // file is already loaded by `initialize`; this call exercises
        // the KV-cache allocation path, the attention kernels, and
        // the sampler state — so when the first real `generate_text`
        // lands, it pays only the marginal per-token cost, not the
        // cold-cache JIT bill.
        //
        // Per [[init-once-handle-then-lease-zero-copy-refs]]: the
        // adapter's hot path is leased per turn; the substrate pays
        // the init cost ONCE here, at boot, never on a user's first
        // message. On Intel Mac with Qwen 0.5B this saves ~200-500ms
        // off the first turn; on M5 Metal with a larger model the
        // save is multiples of that.
        let warmup_request = TextGenerationRequest {
            messages: vec![crate::ai::types::ChatMessage::text("user", "Hi")],
            system_prompt: None,
            model: None,
            provider: None,
            temperature: Some(0.0),
            max_tokens: Some(1),
            top_p: None,
            top_k: None,
            repeat_penalty: None,
            frequency_penalty: None,
            repeat_last_n: None,
            stop_sequences: None,
            tools: None,
            tail_tools: None,
            view_messages: None,
            settled_messages: None,
            shown: None,
            fresh: None,
            tool_choice: None,
            response_format: None,
            active_adapters: None,
            request_id: crate::ai::RequestId::mint(),
            user_id: None,
            room_id: None,
            purpose: Some("warmup".to_string()),
            persona_id: None,
            external: None,
            reads: None,
            turn_bound: None,
        };
        // A warm-up decode states no think term: the model's own default, as it always ran.
        let terms = crate::ai::types::DispatchTerms::thinking(crate::ai::types::Think::ModelDefault);
        match crate::ai::stream_sinks::drain_generation(|sink| crate::ai::adapter::DispatchTermsPolicy::generate_admitted(self, warmup_request, terms, sink)).await {
            Ok(_) => Ok(()),
            Err(e) => Err(format!("LlamaCppAdapter warmup decode failed: {e}")),
        }
    }
}

#[async_trait]
impl AIProviderAdapter for LlamaCppAdapter {
    fn provider_id(&self) -> &str {
        LLAMACPP_PROVIDER_ID
    }

    fn name(&self) -> &str {
        "Llama.cpp (in-process Metal/CUDA)"
    }

    fn capabilities(&self) -> AdapterCapabilities {
        // max_context_window: if the backend has been loaded, use the
        // model's actual training ceiling; otherwise leave 0 to signal
        // "ask the model" via model_metadata. Never invent a number.
        let max_ctx = self
            .backend
            .read()
            .as_ref()
            .map(|b| b.n_ctx_train())
            .unwrap_or(0); // unwrap_or: no backend loaded yet; 0 is the capabilities contract's "ask the model" (model_metadata)
        let capabilities = match self.generation {
            GenerationSupport::EmbeddingOnly => vec![Capability::Embedding],
            GenerationSupport::Enabled { .. } => vec![
                Capability::TextGeneration, Capability::Chat, Capability::ToolUse,
                Capability::Streaming, Capability::Embedding,
            ],
        };
        let output_window = match self.generation {
            GenerationSupport::EmbeddingOnly => 0,
            GenerationSupport::Enabled { context, .. } => context,
        };
        AdapterCapabilities::builder()
            .capabilities(capabilities)
            .local()
            .context_window(max_ctx)
            .max_output_tokens(output_window)
            .protocols(continuum_types::ai::adapter::NativeProtocols::ModelTemplate)
            .follows_generation()
            .build()
    }

    /// The engine is linked into this process, so its build is this build: the request body carries `tail_tools`
    /// (`chat_turn::chat_request`) and the boundary reads them (`llama/chat_boundary.cpp`). The prompt stays what her
    /// head tools alone render; the parser, grammar and tool contract are built over head and tail together
    /// (`common/chat.cpp`), so a tail verb is a real call and no byte her engine holds changes. Left to the trait default (`false`, right for a
    /// server whose build is unknown), a verb her held card's move added rewrote her head and every token behind it
    /// (the M5, 2026-12-19 01:18Z: Benchy, `work/review`, 2,252 of 254,624 tokens kept).
    fn accepts_tail_tools(&self, _model: &str) -> bool {
        matches!(self.generation, GenerationSupport::Enabled { .. })
    }

    /// Asked of the loaded engine's own template, never loading one for the question.
    fn declares_tools(&self, _model: &str, tools: &[continuum_types::ai::types::NativeToolSpec]) -> Option<std::sync::Arc<str>> {
        let backend = self.backend.read().as_ref().map(std::sync::Arc::clone)?;
        super::declared::by_template(&backend, tools)
    }

    fn api_style(&self) -> ApiStyle {
        ApiStyle::Local
    }

    fn default_model(&self) -> &str {
        &self.default_model
    }

    async fn initialize(&mut self) -> Result<(), String> {
        // Eagerly load the model at initialize time. The previous lazy-load
        // scheme meant `model_metadata()` returned None until the first
        // `generate_text` call, which in turn made TS-side callers of
        // `ai/model-info` get back nothing → they fell through to a
        // hardcoded 8192 context-window fallback, ignoring the model's
        // actual 262144. Eager-load pays the 5-10s cost once at boot and
        // guarantees every downstream consumer sees the model's real
        // capabilities from the first query on.
        //
        // If the GGUF isn't on disk we return Ok without loading —
        // `register_adapters` has already gated registration on
        // `health_check().api_available`, so we only get called when the
        // file exists. If something changed between those two checks
        // (e.g. the file was deleted), the first `generate_text` still
        // falls back to the ensure_loaded path and surfaces a clean
        // model-not-found error then.
        if self.model_path.exists() {
            let _ = self.ensure_loaded()?;
        }
        Ok(())
    }

    async fn warmup(&self) -> Result<(), String> {
        // Many residents can bind to one engine. Their own restoration can retry
        // independently. Its last completed answer already paid the cold decode.
        let warm = self.engine.read().as_ref().is_some_and(|started| {
            started.state.now().has_answered(&started.answers.borrow())
        });
        if warm {
            return Ok(());
        }
        self.probe_decode().await
    }

    async fn shutdown(&mut self) -> Result<(), String> {
        // Drop the backend — releases GPU memory.
        *self.backend.write() = None;
        Ok(())
    }

    /// Convenience drain over [`generate_stream`], as every streaming adapter has it.
    async fn generate_text(
        &self,
        request: TextGenerationRequest,
        dispatched: continuum_types::ai::adapter::Dispatched,
    ) -> Result<TextGenerationResponse, String> {
        continuum_types::ai::stream_sinks::drain_generation(|sink| self.generate_stream(request, sink, dispatched)).await
    }

    /// The text form of [`generate_stream_checked`], for callers outside the typed seam.
    async fn generate_stream(
        &self,
        request: TextGenerationRequest,
        sink: tokio::sync::mpsc::UnboundedSender<continuum_types::ai::adapter::GenerationChunk>,
        dispatched: continuum_types::ai::adapter::Dispatched,
    ) -> Result<TextGenerationResponse, String> {
        self.generate_stream_checked(request, sink, dispatched).await.map_err(|error| error.to_string()) // cold: refusal path
    }

    /// One turn on the in-process engine, its failure typed at this seam: a turn the Core cannot
    /// fit arrives as `ContextExceeded` with the Core's own numbers, so her caller refits once
    /// instead of resending it as a transient fault (the M5, 2026-11-21: seven turns failed at the
    /// stream's end; as text each was retried unchanged). Every other failure is `Transient`, as
    /// it was. The engine collects the whole turn, so the answer reaches `sink` whole.
    async fn generate_stream_checked(
        &self,
        request: TextGenerationRequest,
        sink: tokio::sync::mpsc::UnboundedSender<continuum_types::ai::adapter::GenerationChunk>,
        dispatched: continuum_types::ai::adapter::Dispatched,
    ) -> Result<TextGenerationResponse, InferenceError> {
        self.generate_seeing(request, None, sink, dispatched).await
    }

    /// Embeddings via the backend's dedicated embedding-mode context. The loaded
    /// model determines the vector space — for grid-comparable vectors this
    /// adapter must have loaded the canonical Qwen3-Embedding-0.6B (the
    /// `NeuralEmbeddingProvider` is responsible for loading it). `backend.embed`
    /// is a blocking forward pass, so it runs on `spawn_blocking`, off the async
    /// executor (the same bridge as `generate_text`'s forward).
    async fn create_embedding(
        &self,
        request: EmbeddingRequest,
    ) -> Result<EmbeddingResponse, crate::ai::embedding::EmbedUnavailable> {
        let backend = self.ensure_loaded()?;
        let model_id = backend.model_id().to_string();
        let texts: Vec<String> = match request.input {
            EmbeddingInput::Single(s) => vec![s],
            EmbeddingInput::Multiple(v) => v,
        };
        let zero_usage = UsageMetrics {
            input_tokens: 0,
            output_tokens: 0,
            total_tokens: 0,
            estimated_cost: None,
        };
        if texts.is_empty() {
            return Ok(EmbeddingResponse {
                embeddings: Vec::new(),
                model: model_id,
                provider: LLAMACPP_PROVIDER_ID.to_string(),
                usage: zero_usage,
                response_time_ms: 0,
            });
        }
        let start = Instant::now();

        // ── Governed GPU admission (mirrors inference::single_purpose_lane::acquire_lane_slot) ──
        // Wait without a memory claim. The admitted worker owns both through context teardown,
        // even when the request future is cancelled after spawn_blocking starts.
        let embedding = backend.admit_embedding().await?;
        // Tokenized first, so the context's memory is known before it exists: the lease is what THIS
        // request allocates, in the pool the context resides in, within the lane's need (its weights
        // and its window's context, `embed_lane_memory`). Ungoverned, a context grabbed memory behind
        // the governor's back and, under pressure, decoded to an all-zero vector that silently broke
        // recall; a fixed 1,792 MiB bound refused 91% of short texts on the M5 (26960c09d, 758 of 834
        // in 3 h).
        let residency = backend.embed_residency().map_err(String::from)?;
        let batch = embedding.tokenize(&texts)?;
        let lease = residency
            .lease(backend.pooled_bytes(batch.width()).map_err(String::from)?, texts.len())
            .await?;
        let embeddings = embedding.run(batch, lease).await?;
        Ok(EmbeddingResponse {
            embeddings,
            model: model_id,
            provider: LLAMACPP_PROVIDER_ID.to_string(),
            usage: zero_usage,
            response_time_ms: start.elapsed().as_millis() as u64,
        })
    }

    async fn health_check(&self) -> HealthStatus {
        let (healthy, message) = if self.backend.read().is_some() {
            (true, "in-process llama.cpp backend loaded".to_string())
        } else {
            match std::fs::metadata(&self.model_path) {
                Ok(metadata) if metadata.is_file() =>
                    (true, "model file available; backend not loaded".to_string()),
                Ok(_) => (false, "model path is not a regular file".to_string()),
                Err(error) => (false, format!("model file metadata: {error}")),
            }
        };
        HealthStatus {
            status: if healthy {
                HealthState::Healthy
            } else {
                HealthState::Unhealthy
            },
            api_available: healthy,
            response_time_ms: 0,
            error_rate: 0.0,
            last_checked: continuum_base::time::EpochMs::now().millis(),
            message: Some(message),
        }
    }

    async fn get_available_models(&self) -> Vec<ModelInfo> {
        self.model_metadata(&self.default_model).into_iter().collect()
    }

    fn model_metadata(&self, model_id: &str) -> Option<ModelInfo> {
        // The engine can host a model catalogued under another provider. Resolve
        // the same identity as projector loading, scoped to this adapter's launch.
        if !self.supports_model(model_id) {
            return None;
        }
        let model = crate::model_registry::global().model(&self.default_model)?;
        let mut info = ModelInfo::from(model);
        info.provider = LLAMACPP_PROVIDER_ID.into();
        // what the engine opened, over what the catalog read at boot: a projector can come while it serves
        let sees = self.engine.read().as_ref().is_some_and(|started| started.state.now().native_projection().is_some());
        if sees && !info.capabilities.contains(&Capability::Vision) {
            info.capabilities.push(Capability::Vision);
        }
        match self.backend.read().as_ref() {
            Some(backend) => Some(model_info_with_runtime(
                info,
                backend,
                *self.last_throughput_tok_s.read(),
            )),
            None => Some(info),
        }
    }

    /// The Core's window, from the engine's own geometry: what `mind_window` answers for every mind served here.
    fn live_served_window(&self) -> Option<u32> {
        self.core_window()
    }

    fn device_type(&self) -> InferenceDevice {
        // Bundled llama.cpp is built with Metal (Mac) / CUDA (Linux) per
        // continuum's build flags. Either way: GPU-class device.
        InferenceDevice::Gpu
    }

    fn supported_model_prefixes(&self) -> Vec<&'static str> {
        // Intentionally empty — this adapter lists its models explicitly
        // in the registry, and `supports_model` below matches against the
        // declared ids directly. The old hardcoded prefixes (qwen3.5-…)
        // would silently match a Qwen3.5 row under a *different* provider
        // (DMR) and mis-route it here. Exact-id match is the contract.
        Vec::new()
    }

    fn supports_model(&self, model_name: &str) -> bool {
        self.default_model.eq_ignore_ascii_case(model_name)
    }
}

impl LlamaCppAdapter {
    /// One turn on this engine. `frames` are the views that travel beside the request (`frames::seeing`): only this
    /// adapter has a parameter for them, so no other lane can be handed one.
    pub(super) async fn generate_seeing(
        &self,
        request: TextGenerationRequest,
        frames: Option<super::frames::FrameInputs>,
        sink: tokio::sync::mpsc::UnboundedSender<continuum_types::ai::adapter::GenerationChunk>,
        dispatched: continuum_types::ai::adapter::Dispatched,
    ) -> Result<TextGenerationResponse, InferenceError> {
        let allocation = self.allocation()?;
        // Her think term: a stated zero budget renders no thinking; any other budget is bounded by
        // the template's own thinking tags below; none stated is the model's default.
        let think_budget = dispatched.terms().think.budget();
        let thinking = !matches!(think_budget, Some(budget) if budget.0 == 0);
        let backend = self.ensure_loaded()?;

        // Use the model's OWN chat template (from GGUF metadata) via
        // llama.cpp's template engine. The previous hand-rolled
        // `<|im_start|>role\n ...<|im_end|>\n` prefix was wrong for
        // qwen3.5 — it caused `<|im_end<|>` special-token leakage in
        // Teacher AI output (2026-04-20). Different models use different
        // boundary tokens; the model is the source of truth.
        // Use the model's own template if embedded in GGUF metadata;
        // Resolution order, no fallback:
        //   1. GGUF metadata `tokenizer.chat_template` (forge bake should
        //      put it here).
        //   2. the Rust catalog (catalog.rs) `chat_template` field (memento's registry —
        //      authoritative when GGUF is silent).
        // No in-code constant. Adding a new model = catalog row, never an
        // adapter edit. If both sources are absent, render_chat passes
        // None to llama.cpp which is its own loud failure (chatml default
        // doesn't match qwen3.5's special tokens — output corruption).
        // Looked up only where it is used: the media path's plain template, and the chat render's
        // one-time init when the GGUF has neither a default nor a named tool_use template (Codex on
        // #6145, common/chat.cpp:761-776). A text turn copies no template string.
        let registry_template = || {
            crate::model_registry::try_global()
                .and_then(|reg| reg.model(backend.model_id()))
                .and_then(|m| m.chat_template.clone())
        };
        {
            let mut text_msgs = 0;
            let mut parts_msgs = 0;
            let mut parts_text = 0;
            let mut parts_image = 0;
            let mut parts_audio = 0;
            let mut parts_other = 0;
            for msg in &request.messages {
                match &msg.content {
                    MessageContent::Text(_) => text_msgs += 1,
                    MessageContent::Parts(parts) => {
                        parts_msgs += 1;
                        for p in parts {
                            match p {
                                continuum_types::ai::types::ContentPart::Text { .. } => parts_text += 1,
                                continuum_types::ai::types::ContentPart::Image { .. } => parts_image += 1,
                                continuum_types::ai::types::ContentPart::Audio { .. } => parts_audio += 1,
                                _ => parts_other += 1,
                            }
                        }
                    }
                }
            }
            let log = runtime::logger("llamacpp");
            log.info(&format!(
                "generate_text request: model={} messages={} (text={} parts={}; parts contain text={} image={} audio={} other={})",
                request.model.as_deref().unwrap_or("?"), // unwrap_or: a log line names an unnamed model "?"
                request.messages.len(),
                text_msgs,
                parts_msgs,
                parts_text,
                parts_image,
                parts_audio,
                parts_other,
            ));

            // RTOS probe: inference entry seam. The persona service loop
            // talks through `adapter.generate_text`; this is where the
            // wall-clock cost actually accrues. Class taxonomy lives in
            // docs/architecture/RTOS-DEBUGGER-PROBES.md. Per
            // [[jtag-probes-are-rtos-debugger]]: name the surrounding
            // vars so the operator filtering on
            // `class=="inference.generate.enter"` has the request
            // fingerprint without grepping logs.
            continuum_base::probe!(
                class = "inference.generate.enter",
                model = request.model.as_deref().unwrap_or("?"), // unwrap_or: the probe names an unnamed model "?"
                persona_id = request.persona_id.as_deref().unwrap_or(""), // unwrap_or: a request for no persona probes an empty id
                request = %request.request_id,
                msg_count = request.messages.len(),
                max_tokens = ?request.max_tokens,
                has_system_prompt = request.system_prompt.is_some(),
                parts_image = parts_image,
                parts_audio = parts_audio,
                "generate_text entry"
            );
        }

        let mut request = request;
        let stream = super::turn_stream::turn_stream(request.persona_id.as_deref(), request.room_id.as_deref(), request.reads, request.external).map_err(|unread| InferenceError::Protocol(unread.to_string()))?; // cold: a request refused at the door
        let mut frames = frames;
        if super::chat_turn::carries_media(&request) {
            if frames.is_some() {
                return Err(InferenceError::Protocol("images need one unambiguous user message".into()));
            }
            frames = super::frames::FrameInputs::from_messages(&mut request, stream)?;
        }
        if let Some(frames) = &frames {
            if dispatched.terms().after.is_some() || !super::frames::FrameInputs::can_place(&request, frames.message) {
                return Err(InferenceError::Protocol("visual input needs an unambiguous full user turn".into()));
            }
        }
        let mut frame_anchor = None;
        // The one render: `origins` names the messages whose place in the rendered prompt comes back with it.
        let render_shown = |body: &serde_json::Value, origins: &[u32]| -> Result<llama::ChatRender, super::chat_turn::ChatTurnError> {
            Ok(backend.render_chat_turn(&body.to_string(), &registry_template, llama::ReasoningFormat::Auto, origins)?)
        };
        let render_body = |body: &serde_json::Value| render_shown(body, &[]);
        // A whole send that holds turns she wrote on this engine sends them as her ids (`spliced`); a splice the
        // template refuses is said, and her turn renders whole from text.
        let spliced = match frames.is_none() && dispatched.terms().after.is_none() && !super::chat_turn::carries_media(&request) {
            true => match backend.vocabulary().map_err(|refused| refused.to_string()).and_then(|vocabulary| { // cold: the refusal's text, only when a render refuses
                continuum_base::time_sync!("inference.render_spliced", super::spliced::spliced(&request, thinking, vocabulary, &render_body)).map_err(|refused| refused.to_string()) // cold: the refusal's text, only when a render refuses
            }) {
                Ok(spliced) => spliced,
                Err(refused) => {
                    continuum_base::probe!(class = "inference.splice.refused", request = %request.request_id, refused = %refused, "her turns could not be spliced as her ids: her prompt renders whole");
                    None
                }
            },
            false => None,
        };
        let (spliced_parts, spliced_render) = match spliced {
            Some(spliced) => (Some(spliced.parts), Some(spliced.render)),
            None => (None, None),
        };
        let (prompt, collected_media, chat_render) = if let Some(render) = spliced_render {
            (String::new(), Vec::new(), Some(render))
        } else if frames.is_some() || !super::chat_turn::carries_media(&request) {
            let render = if let Some(frames) = &frames {
                let (body, wires) = super::chat_turn::visual_request(&request, thinking, frames.message)
                    .map_err(|e| InferenceError::Protocol(e.to_string()))?; // cold: a refused visual request ends the turn
                let [wire] = wires.as_slice() else {
                    return Err(InferenceError::Protocol("no unique visual message".into()));
                };
                let render = render_shown(&body, &wires)
                    .map_err(|e| InferenceError::Protocol(e.to_string()))?; // cold: a refused render ends the turn
                let mut positions = render.shown().filter_map(|(id, range)| (id == *wire && !range.is_empty()).then_some(range));
                frame_anchor = positions.next().filter(|range| {
                    positions.next().is_none() && render.prompt().get(range.start..range.end).is_some_and(|text|
                        frames.matches_render(&request.messages[frames.message].content, text))
                }).map(|range| range.start);
                drop(positions);
                if frame_anchor.is_none() {
                    return Err(InferenceError::Protocol("template changed or omitted the visual message".into()));
                }
                render
            } else {
                let rendered = continuum_base::time_sync!("inference.render_chat", {
                    match dispatched.terms().after {
                        Some(_) => super::chat_turn::continuation_request(&request, &request.messages, thinking),
                        None => super::chat_turn::thinking_request(&request, thinking),
                    }
                    .and_then(|body| render_body(&body))
                });
                rendered.map_err(|refused| refused.to_string())? // cold: a render refusal is Transient, as it was
            };
            (render.prompt().to_owned(), Vec::new(), Some(render))
        } else {
            let mut collected_media: Vec<Vec<u8>> = Vec::new();
            let mut messages: Vec<llama::ChatMsg> = Vec::new();
            if let Some(sys) = request.system_prompt.as_ref() {
                if !sys.is_empty() {
                    messages.push(llama::ChatMsg {
                        role: "system".to_string(),
                        content: sys.clone(),
                    });
                }
            }
            for msg in &request.messages {
                let content = match &msg.content {
                    MessageContent::Text(t) => t.clone(),
                    MessageContent::Parts(parts) => {
                        let mut out = String::new();
                        for p in parts {
                            match p {
                                continuum_types::ai::types::ContentPart::Text { text } => {
                                    out.push_str(text);
                                }
                                crate::ai::types::ContentPart::Image { .. } => {
                                    return Err(InferenceError::Protocol("mixed audio and image turn".into()));
                                }
                                continuum_types::ai::types::ContentPart::Audio { audio } => {
                                    // Same shape as image — splice marker,
                                    // collect bytes. mtmd's bitmap helper
                                    // auto-detects audio from magic bytes;
                                    // the modality tag here drives backend
                                    // capability checks (supports_audio
                                    // instead of supports_vision) and
                                    // routing to generate_with_audio.
                                    out.push_str(llama::MtmdContext::default_marker());
                                    let bytes = decode_audio_bytes(audio)?;
                                    collected_media.push(bytes);
                                }
                                continuum_types::ai::types::ContentPart::Video { .. } => {
                                    return Err("llamacpp_adapter: encoded video input is unsupported; decode it into timestamped frames and audio before model projection. No video was consumed.".into());
                                }
                                continuum_types::ai::types::ContentPart::ToolUse { .. }
                                | continuum_types::ai::types::ContentPart::ToolResult { .. } => {} // handled by tool path
                            }
                        }
                        out
                    }
                };
                messages.push(llama::ChatMsg {
                    role: msg.role.clone(),
                    content,
                });
            }
            // RTOS probe: chat-template rendering is synchronous + small,
            // but cumulative across thousands of turns it can shadow real
            // bottlenecks. Bracketing it lets the operator subtract it
            // from `inference.forward.*` cleanly.
            let prompt = continuum_base::time_sync!("inference.render_chat", {
                let template = backend.model_chat_template().or_else(&registry_template);
                llama::render_chat(template.as_deref(), &messages, true)
            })?;
            (prompt, collected_media, None)
        };

        // A replay arm's prefix (`inference::onto`): her lived ids with its cuts, laid ahead of this turn's tail. A cut
        // turn is cut with the seam that opened it: what this template lays between a message and a turn of hers, read
        // from a continuation that holds no message.
        let onto_prefix = match (crate::inference::onto::current(), dispatched.terms().after, &chat_render) {
            (None, _, _) => None,
            (Some(onto), Some(_), Some(_)) => Some((super::chat_turn::laid_onto(&onto, &super::chat_turn::turn_seam(&request, thinking, &render_body)?, &backend)?, onto)),
            (Some(_), _, _) => return Err(InferenceError::Protocol("a lived prefix was given to a turn that follows no generation of hers, or carries media: only a continuation's tail is laid onto one".into())),
        };

        // No hardcoded cap. If the caller didn't specify, the model can
        // decode up to its trained context. Capping silently at 2048 was
        // the source of clipped JSON/XML output — the model would stop
        // mid-structure and downstream JSON.parse / XML parsers blew up.
        let max_tokens = request
            .max_tokens
            .map(|n| n as usize)
            .unwrap_or_else(|| backend.n_ctx_train() as usize); // unwrap_or_else: a caller with no cap decodes to the model's trained context, never a guessed one
        let sampling = sampling_config_from_request(&request);
        // Where her next act stops matching this prompt (her view, CONTINUUM-ENGINE 4.15): the engine
        // checkpoints her there and her next act prefills only what follows.
        // a continuation's tail is no view: it is checkpointed at its seam (`HeldViews::after`), never rendered again
        // a spliced prompt is checkpointed at the seam after her last span (`HeldViews::spliced`), never rendered again
        let (stable_prefix, settled_prefix) = match (&chat_render, dispatched.terms().after, &spliced_parts) {
            (Some(render), None, None) if frames.is_none() => (
                super::chat_turn::view_text(&request, render, thinking, &render_body).map_err(|refused| refused.to_string())?, // cold: the refusal's text, only when a render refuses
                super::chat_turn::settled_text(&request, render, thinking, &render_body).map_err(|refused| refused.to_string())?, // cold: the refusal's text, only when a render refuses
            ),
            _ => (None, None),
        };
        // Stop sequences = caller-supplied + model's registry-declared
        // text-form stops. Some GGUFs (the forged qwen3.5 included) carry
        // the wrong tokenizer.ggml.eos_token_id, so is_eog_token never
        // fires for the chat-template terminator and the model loops the
        // same answer until max_tokens. The registry's stop_sequences
        // field carries the correct strings (e.g. `<|im_end|>`) that the
        // scheduler matches against streamed output.
        let mut stop_owned: Vec<String> = request.stop_sequences.iter().flatten().cloned().collect();
        if let Some(model_meta) =
            crate::model_registry::try_global().and_then(|reg| reg.model(backend.model_id()))
        {
            for s in &model_meta.stop_sequences {
                if !stop_owned.contains(s) {
                    stop_owned.push(s.clone());
                }
            }
        }
        // The template's own extra stops (a tool-call format that ends a turn on a marker).
        let template_stops: Vec<String> = chat_render.iter().flat_map(llama::ChatRender::stops).filter(|stop| !stop_owned.iter().any(|owned| owned == stop)).map(str::to_owned).collect();
        stop_owned.extend(template_stops);

        let gen_start = Instant::now();
        let backend_for_blocking = backend.clone();
        let prompt_for_blocking = prompt;
        let (stable_for_blocking, settled_for_blocking) = (stable_prefix, settled_prefix);
        let after_for_blocking = dispatched.terms().after;
        let privacy_for_blocking = dispatched.terms().privacy;
        let onto_for_blocking = onto_prefix;
        let spliced_for_blocking = spliced_parts;
        let stop_for_closure = stop_owned.clone();
        let request_for_blocking = request.request_id;
        // Her need rides this call's scope; read here, before the blocking hop leaves it.
        let urgency = crate::inference::need::current();


        // Genome paging: the adapter contract carries the genes to apply as
        // `(name, path, scale)`. We page each in (idempotent) and hand the
        // resolved `(id, scale)` list to the scheduler, which applies it
        // context-level before decode. Empty in the common base case.
        let requested_genes: Vec<crate::inference::backends::persona_scheduler::Gene> = request
            .active_adapters
            .iter()
            .flatten()
            .map(|a| crate::inference::backends::persona_scheduler::Gene { id: a.name.clone(), path: std::path::PathBuf::from(&a.path), scale: a.scale as f32 })
            .collect();

        // Her sampler, from the render that produced her prompt when she has one: its tool grammar
        // (a call she starts can name only the parameters her tools declare), generation prompt and
        // thinking tags, with her think budget. A media turn's is plain. Built here, on her act's
        // thread; the engine only samples.
        // A JSON schema is enforced through her render's grammar; a turn with no render (a media turn)
        // has none to enforce it with, so it is refused, never answered unconstrained.
        if chat_render.is_none() {
            continuum_types::ai::adapter::refuse_schema(&request)?;
        }
        let sampler = backend.turn_sampler(chat_render.as_ref(), &sampling, think_budget.map(|budget| budget.0)).map_err(crate::ai::sampler_refused)?;
        let result: Result<crate::inference::backends::llamacpp::Answer, InferenceError> = if collected_media.is_empty() {
            // Pure-text path: scheduler-managed continuous batching.
            // RTOS timing probe: this is the actual LLM forward pass —
            // by far the dominant cost (95%+ on LCD tier per
            // 2026-06-06 baseline). `time_probe!` wraps the JoinHandle
            // future cleanly across the `.await`.
            let genes_for_closure = requested_genes;
            continuum_base::time_probe!(
                "inference.forward.text",
                async move {
                    let answer = tokio::task::spawn_blocking(move || {
                    let stop_refs: Vec<&str> =
                        stop_for_closure.iter().map(|s| s.as_str()).collect();
                    // Page in each requested gene (idempotent) before generation.
                    // A missing/unreadable adapter file is a hard error — never
                    // silently run the base model in its place (Rule 2).
                    let worn = genes_for_closure
                        .iter()
                        .map(|gene| backend_for_blocking.wear_gene(gene))
                        .collect::<Result<Vec<_>, _>>()?;
                    backend_for_blocking.submit_for_persona(
                        allocation, stream,
                        crate::inference::backends::llamacpp::TurnPrompt { text: match (frames.as_ref(), after_for_blocking) {
                            (Some(input), _) => input.parts(request_for_blocking, stream, &prompt_for_blocking, frame_anchor)?,
                            (None, Some(generation)) => {
                                let tail = super::chat_turn::tail_of(&prompt_for_blocking).map_err(|refused| InferenceError::Protocol(refused.to_string()))?; // cold: the refusal's text, only when a render refuses
                                match &onto_for_blocking {
                                    // a replay arm: her lived ids with its cuts, then this turn's tail, which must
                                    // render to the tail her capture kept (`inference::onto`)
                                    Some((prefix, lived)) => crate::inference::backends::llamacpp::PromptText::Onto { prefix, tail, lived },
                                    None => crate::inference::backends::llamacpp::PromptText::After { generation, tail },
                                }
                            }
                            (None, None) => match spliced_for_blocking.as_deref() {
                                Some(parts) => crate::inference::backends::llamacpp::PromptText::Spliced { parts },
                                None => crate::inference::backends::llamacpp::PromptText::Whole { text: &prompt_for_blocking, stable_prefix: stable_for_blocking.as_ref().and_then(|view| view.of(&prompt_for_blocking)), settled_prefix: settled_for_blocking.as_ref().and_then(|front| front.of(&prompt_for_blocking)) },
                            },
                        }, urgency, request: request_for_blocking, privacy: privacy_for_blocking },
                        max_tokens,
                        sampler,
                        &stop_refs,
                        worn,
                    )
                    }).await.map_err(|e| format!("generate task panicked: {e}"))??;
                    answer.collect().await
                }
            )
        } else {
            // Only audio remains on the native audio path.
            if !requested_genes.is_empty() {
                let names: Vec<&str> = requested_genes
                    .iter()
                    .map(|gene| gene.id.as_str())
                    .collect();
                return Err(format!(
                    "llamacpp_adapter: LoRA genes {names:?} requested with media — not supported \
                     on the multimodal bypass path (v1). Genes apply only on the text scheduler \
                     path; send the gene-bearing request without media."
                ).into());
            }
            if collected_media.len() > 1 { return Err("multiple audio clips unsupported".into()); }
            let Some(media_bytes) = collected_media.into_iter().next() else {
                return Err("llamacpp_adapter: the media path was taken with no media item".into());
            };
            // RTOS timing probe: mtmd path runs single-flight (no
            // scheduler batching for media) so the timing here is
            // direct end-to-end. Separate seam from the text path so
            // operators can `jq` text-only vs mtmd cost distinctly.
            continuum_base::time_probe!(
                "inference.forward.multimodal",
                tokio::task::spawn_blocking(move || {
                    let stop_refs: Vec<&str> =
                        stop_for_closure.iter().map(|s| s.as_str()).collect();
                    backend_for_blocking.generate_with_audio(allocation, &prompt_for_blocking, &media_bytes, max_tokens, sampler, &stop_refs)
                })
            )
            .map_err(|e| format!("generate_with_media task panicked: {e}"))?
        };
        let crate::inference::backends::llamacpp::Answer { text: written, ids, facts, generated } = result?;
        let tokens = facts.generated;
        // What she wrote, read by the render that produced her prompt: content, reasoning and her
        // native calls (assembled by the one owner the streamed path uses). A media turn's output
        // is its text.
        let end = facts.end.generation_end();
        let mentions = super::tail_calls::mentions(&request, &written);
        let rendered = chat_render.is_some();
        let (text, reasoning, tool_calls) = match chat_render {
            Some(render) => match super::chat_turn::parse_turn(render, llama::Said::new(&written, &ids), end) {
                Ok(turn) => {
                    let output = super::chat_turn::GeneratedTurn { written: &written, tokens, end, stops: &stop_owned };
                    turn.probe_if_empty(output, &request);
                    (turn.text, turn.reasoning, turn.tool_calls)
                }
                Err(refused) => {
                    let tail = super::tail_calls::TailCalls::of(&request, mentions, super::tail_calls::Parse::Refused, None);
                    super::tail_calls::Exit { model: backend.model_id(), tokens, text_len: 0, elapsed: gen_start.elapsed(), tail }.said();
                    return Err(refused.to_string().into()); // cold: refusal path
                }
            },
            None => (written, None, None),
        };
        let parse = if rendered { super::tail_calls::Parse::Read(super::tail_calls::Calls::of(&request, tool_calls.as_deref())) } else { super::tail_calls::Parse::Unrendered };
        let tool_calls = crate::inference::native_tool_calls::settle(tool_calls, &text, &request);
        // a caller owed a call that never came is told so: never a finished turn, never a call written for her
        crate::inference::native_tool_calls::paid(tool_calls.as_deref(), end, &request)?;
        let tail = super::tail_calls::TailCalls::of(&request, mentions, parse, tool_calls.as_deref());
        let content = crate::inference::native_tool_calls::content_blocks(&text, tool_calls.as_deref());
        let finish_reason = super::chat_turn::finish_reason(end, tool_calls.is_some());

        let elapsed = gen_start.elapsed();
        let tok_per_sec = if elapsed.as_secs_f64() > 0.0 {
            tokens as f64 / elapsed.as_secs_f64()
        } else {
            0.0
        };
        *self.last_throughput_tok_s.write() = tok_per_sec;

        // RTOS probe: inference exit seam. Pair with
        // `inference.generate.enter` via the same span ancestry. The
        // critical campaign metric is `tok_per_sec` — every probe
        // here carries it so a `jq` over `inference.generate.exit`
        // events is the latency dashboard. `text_len` lets the
        // operator catch the silent-truncation class of bug where
        // the model stops short of EOS.
        super::tail_calls::Exit { model: backend.model_id(), tokens, text_len: text.len(), elapsed, tail }.said();

        // No tail-strip. Previously this hand-rolled `text.rfind(stop)` and
        // truncated — only existed to clean up the special tokens that
        // leaked from the OLD hand-rolled chat-template prefixes. Now that
        // we use the model's real chat template via `render_chat`, the
        // model's actual EOS tokens stop generation (handled inside the
        // scheduler via `is_eog_token`) and don't leak as text.

        let response = TextGenerationResponse {
            text,
            finish_reason,
            model: backend.model_id().to_string(),
            provider: LLAMACPP_PROVIDER_ID.to_string(),
            // What the Core measured of her turn, never an estimate: her prompt counted exactly, what
            // her held state covered, and the time each phase took.
            usage: facts.usage(),
            response_time_ms: elapsed.as_millis() as u64,
            // the request it answers: the engine kept her stream under it, and her next act follows it by it
            request_id: request.request_id,
            content,
            tool_calls,
            // Split by the model's own reasoning format (the render's parser), never a tag regex.
            reasoning,
            routing: None,
            error: None,
            timing: Some(facts.timing()),
            generated,
        };
        continuum_types::ai::stream_sinks::deliver_whole(&sink, &response).await;
        Ok(response)
    }
}
