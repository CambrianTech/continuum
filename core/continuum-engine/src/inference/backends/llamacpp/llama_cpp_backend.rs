use super::*;
use continuum_types::ai::inference_error::InferenceError;

/// A turn's prompt: its text, how much her mind needs it and which request it is.
pub struct TurnPrompt<'a> {
    pub text: PromptText<'a>,
    /// How much her mind needs this turn: the Core ranks waiting turns by it.
    pub urgency: continuum_sage::component::Urgency,
    /// The submitted request's id, carried into the engine's transitions.
    pub request: continuum_types::ai::types::RequestId,
    /// Whether its prompt carries what only she may keep, as its owner said (`DispatchTerms::privacy`).
    pub privacy: crate::inference::kept_turns::Privacy,
}

/// What an act sends the engine as her prompt.
pub enum PromptText<'a> {
    Images { parts: Vec<llama::VisualPart<'a, &'a [u8]>>, add_special: bool },
    Visual { permits: Vec<continuum_frame_block::delivery::Delivery>, parts: Vec<llama::VisualPart<'a, llama::FrameInput>>, add_special: bool },
    /// Her whole prompt, rendered, and the head of it her next act will hold unchanged (her view, without the
    /// generation prompt), which the engine checkpoints her at; `None` for a turn with no view. `settled_prefix` is her
    /// settled front's text, what a collapse keeps (`Seams::settled`).
    Whole { text: &'a str, stable_prefix: Option<&'a str>, settled_prefix: Option<&'a str> },
    /// Only what follows `generation` (one of hers her stream ends with): `tail`, rendered by the model's own
    /// template from her turn's end. Her stream's tokens through that generation are never re-encoded.
    After { generation: continuum_types::ai::types::RequestId, tail: &'a str },
    /// Her whole prompt with her own generated turns sent as her ids between its rendered text: what her stream held
    /// when each turn was answered, never her turns re-rendered from text.
    Spliced { parts: &'a [super::super::persona_scheduler::PromptPart] },
    /// A replay arm (`inference::onto`): `prefix`, a prompt of hers in her own ids as her capture kept them, then
    /// `tail` rendered as a continuation's is. Read whole, on whatever stream the replay names: never appended to hers.
    Onto { prefix: &'a [i32], tail: &'a str, lived: &'a crate::inference::onto::Onto },
}

impl PromptText<'_> {
    /// The rendered characters this act sends (her spans are ids, not text).
    pub fn chars(&self) -> usize {
        fn chars<F>(parts: &[llama::VisualPart<'_, F>]) -> usize {
            parts.iter().map(|part| match part {
                llama::VisualPart::Text { text, .. } => text.len(),
                llama::VisualPart::Frame(_) => 0,
            }).sum()
        }
        match self {
            Self::Whole { text, .. } | Self::After { tail: text, .. } | Self::Onto { tail: text, .. } => text.len(),
            Self::Images { parts, .. } => chars(parts),
            Self::Visual { parts, .. } => chars(parts),
            Self::Spliced { parts } => parts.iter().map(|part| match part {
                super::super::persona_scheduler::PromptPart::Text(text) => text.len(),
                super::super::persona_scheduler::PromptPart::Span(_) | super::super::persona_scheduler::PromptPart::Settled => 0,
            }).sum(),
        }
    }
}

#[derive(Debug, thiserror::Error)]
pub(crate) enum EmbedPlanError {
    #[error(transparent)]
    Quote(#[from] llama::ContextQuoteError),
    #[error("{0}")]
    NoWindow(&'static str),
}

impl From<EmbedPlanError> for String {
    fn from(error: EmbedPlanError) -> Self { error.to_string() }
}

/// A turn as it leaves for the engine, as its record needs it: the stream it continues, the request it is, the
/// genes it wears, and whose eyes what it lives is for (`None` for a replay arm, which is not a turn she lived).
struct Leaving<'t> {
    stream: crate::inference::backends::persona_scheduler::TurnStream,
    request: crate::ai::RequestId,
    lived: Option<crate::inference::kept_turns::Privacy>,
    worn: &'t [crate::inference::backends::persona_scheduler::WornGene],
}

impl LlamaCppBackend {
    /// Load a GGUF model.
    pub fn load(config: LlamaCppConfig) -> Result<Self, String> {
        let log = runtime::logger("llamacpp");
        if !config.model_path.exists() {
            return Err(format!(
                "Model file not found: {}",
                config.model_path.display()
            ));
        }
        let model_id = config
            .model_path
            .file_stem()
            .map(|s| s.to_string_lossy().to_string())
            .unwrap_or_else(|| "unknown".into()); // unwrap_or_else: a model path with no file stem is named "unknown" in logs and receipts

        let load_start = Instant::now();
        let model = Model::load(
            &config.model_path,
            ModelParams {
                n_gpu_layers: config.n_gpu_layers,
                load: llama::WeightLoad::ByDevice,
                // An engine whose minds learn inside generations (`in_work`) holds its weights in the
                // layout the backward reads: on a CPU-only node, under the expert pager, or with partial
                // offload, a repacked CPU weight refuses the lesson step (Purpose::Learns).
                purpose: match config.in_work {
                    Some(_) => llama::Purpose::Learns,
                    None => llama::Purpose::Serves,
                },
            },
        )?;
        let weights = model.weight_allocation();
        let caps = ModelCapabilities::from_model(&model);
        log.info(&format!(
            "Loaded {} in {:.2}s (vocab={}, n_ctx_train={}, n_layer={}, \
             n_head={}, n_head_kv={}, kv={}B/tok)",
            model_id,
            load_start.elapsed().as_secs_f64(),
            model.n_vocab(),
            caps.n_ctx_train,
            caps.n_layer,
            caps.n_head,
            caps.n_head_kv,
            caps.kv_bytes_per_token(config.type_k, config.type_v),
        ));

        Ok(Self {
            embedding_lane: super::embedding_lane::EmbeddingLane::new(),
            held_views: Arc::default(),
            turn_blocks: OnceLock::new(),
            chat: OnceLock::new(),
            declared: Default::default(),
            model: Arc::new(model),
            config,
            model_id,
            weights,
            embed_planner: OnceLock::new(),
            embed_residency: OnceLock::new(),
            caps,
            scheduler: OnceLock::new(),
            mtmd: Mutex::new(None),
            genes: Arc::default(),
        })
    }

    pub(crate) fn pooled_bytes(&self, width: u32) -> Result<super::ContextBytes, EmbedPlanError> {
        let planner = match self.embed_planner.get() {
            Some(planner) => planner,
            None => {
                let planner = llama::PooledContextPlanner::open(&self.config.model_path, self.config.n_gpu_layers)
                    .map_err(llama::ContextQuoteError::from)?;
                self.embed_planner.get_or_init(|| planner)
            }
        };
        let bytes = planner.quote(super::embedding_batch::pooled_params(width))?;
        Ok(super::ContextBytes { host: bytes.host, device: bytes.device })
    }

    pub(crate) fn embed_residency(&self) -> Result<&crate::inference::embed_lane_memory::EmbedResidency, EmbedPlanError> {
        if let Some(residency) = self.embed_residency.get() { return Ok(residency); }
        let window = super::EmbedWindow::for_model(self.caps.n_ctx_train).ok_or(EmbedPlanError::NoWindow(super::NO_TRAINED_CONTEXT))?;
        let need = crate::inference::embed_lane_memory::EmbedNeed {
            weights: super::ContextBytes { device: self.weights.device, host: self.weights.host },
            context: self.pooled_bytes(window.tokens())?,
        };
        Ok(self.embed_residency.get_or_init(|| crate::inference::embed_lane_memory::EmbedResidency::claim(need)))
    }

    pub fn capabilities(&self) -> &ModelCapabilities {
        &self.caps
    }

    /// Generation consumes its caller's explicit context allocation. The backend
    /// validates against model capability; it never invents a memory grant.
    pub fn effective_context_length(
        &self,
        allocation: GenerationAllocation,
    ) -> Result<u32, String> {
        let granted = allocation.tokens();
        if granted == 0 || self.caps.n_ctx_train == 0 || granted > self.caps.n_ctx_train {
            return Err(format!(
                "context allocation {granted} outside model capacity {}",
                self.caps.n_ctx_train
            ));
        }
        Ok(granted)
    }

    /// Admit one embedding context on this backend before claiming its memory.
    /// The returned call binds the model to its permit and retains both through
    /// blocking execution, even if its async caller disappears. Generation uses
    /// its separate scheduler context; embeddings clear KV between input texts.
    pub(crate) async fn admit_embedding(
        &self,
    ) -> Result<super::embedding_lane::EmbeddingCall, String> {
        let permit = self.embedding_lane.acquire().await?;
        Ok(super::embedding_lane::EmbeddingCall {
            model: Arc::clone(&self.model),
            permit,
        })
    }

    /// Lazily load the multimodal projector. Returns Err when
    /// `config.mmproj_path` is None (text-only backend) or when the
    /// mmproj file fails to load. Idempotent — caches the loaded
    /// MtmdContext under the mutex.
    pub(super) fn ensure_mtmd(&self) -> Result<Arc<llama::MtmdContext>, String> {
        let mut guard = self
            .mtmd
            .lock()
            .map_err(|e| format!("mtmd lock poisoned: {e}"))?;
        if let Some(existing) = guard.as_ref() {
            return Ok(existing.clone());
        }
        let mmproj = self.config.mmproj_path.as_ref().ok_or_else(|| {
            format!(
                "model {} has no mmproj configured — text-only backend can't process images. \
                 Set `mmproj_local_path` in the Rust catalog (catalog.rs) AND declare Capability::Vision.",
                self.model_id
            )
        })?;
        if !mmproj.exists() {
            return Err(format!(
                "mmproj file declared but missing on disk: {} (model: {})",
                mmproj.display(),
                self.model_id
            ));
        }
        let ctx = llama::MtmdContext::from_file(mmproj, &self.model).map_err(|e| {
            format!(
                "MtmdContext::from_file failed for {}: {e}",
                mmproj.display()
            )
        })?;
        let arc = Arc::new(ctx);
        *guard = Some(arc.clone());
        Ok(arc)
    }

    /// Audio uses its own decoder until scheduled audio chunks are supported.
    pub fn generate_with_audio(
        &self,
        allocation: GenerationAllocation,
        prompt_with_marker: &str,
        media_bytes: &[u8],
        max_tokens: usize,
        mut sampler: llama::TurnSampler,
        stop_sequences: &[&str],
    ) -> Result<Answer, InferenceError> {
        let log = runtime::logger("llamacpp");
        let start = Instant::now();
        let mtmd = self.ensure_mtmd()?;
        if !mtmd.supports_audio() {
            return Err(InferenceError::Protocol("projector does not support audio".into()));
        }
        let per_seq = self.effective_context_length(allocation)?;
        let mut ctx = self
            .model
            .new_context(llama::ContextParams {
                n_ctx: per_seq,
                n_batch: self.config.n_batch,
                n_ubatch: self.config.n_ubatch,
                n_seq_max: 1,
                kv: llama::KvLayout::Streams,
                flash_attn: self.config.flash_attn,
                type_k: self.config.type_k,
                type_v: self.config.type_v,
                embeddings: false,
                pooling_type: llama::PoolingType::None,
                // MoE expert-selection observer — None for now; the K3 serving path
                // sets a LiveExpertObserver here to feed the residency PGO tally.
                expert_observer: None,
            })
            .map_err(|e| format!("new_context failed: {e}"))?;

        // Eval text + media into the context, advancing n_past.
        let eval_params = llama::MtmdEvalParams {
            n_past: llama::Pos::ZERO,
            n_batch: self.config.n_batch as i32,
            seq_id: 0,
            logits_last: true,
        };
        let n_past = mtmd.eval_audio(&mut ctx, prompt_with_marker, media_bytes, &eval_params)
            .map_err(|e| format!("mtmd audio eval failed: {e}"))?;
        let prefill = start.elapsed();
        log.info(&format!(
            "mtmd audio eval done: prompt and audio consumed {} positions in {}ms",
            n_past,
            start.elapsed().as_millis()
        ));

        // Sample-until-done loop, single-seq, no scheduler, with the sampler the provider built for
        // her turn. EOG / max_tokens / stop-sequence are the three exit conditions.
        let mut output = String::new();
        let mut ids: Vec<i32> = Vec::with_capacity(max_tokens);
        let mut pos = n_past;
        let mut tokens_generated = 0usize;
        // Sample at -1 = "last logits in last batch" — same convention
        // brew's mtmd-cli uses (mtmd-cli.cpp:186 calls
        // common_sampler_sample(smpl, lctx, -1) right after eval). After
        // mtmd_helper_eval_chunks with logits_last=true, the final
        // text-batch's last token has logits set and llama_get_logits_ith
        // honors -1 as that position.
        let capacity = super::super::persona_scheduler::Capacity::new(ctx.n_ctx() as usize);
        let end = loop {
            let token = sampler.sample(&ctx, -1).map_err(crate::ai::sampler_refused)?;
            if self.model.is_eog_token(token) {
                break TurnEnd::Finished;
            }
            let piece = self.model.token_to_piece(token);
            output.push_str(&piece);
            ids.push(token);
            tokens_generated += 1;
            // Stop sequence early-exit — same end-of-output trim shape
            // as the scheduler path.
            if stop_sequences.iter().any(|s| output.ends_with(s)) {
                break TurnEnd::Stopped;
            }
            if tokens_generated >= max_tokens {
                break TurnEnd::AtCap;
            }
            if !capacity.holds(pos) {
                break TurnEnd::CapacityReached;
            }
            // Push the sampled token back so the next decode can advance; a refused decode is the
            // turn's failure, never a quietly shorter answer.
            let mut batch = llama::Batch::allocated(1, 1);
            batch.push(token, pos, &[0], true);
            ctx.decode(&batch).map_err(String::from)?;
            let Ok(next) = pos.advanced(1) else { break TurnEnd::CapacityReached };
            pos = next;
        };

        log.info(&format!(
            "generate_with_audio done: {} tokens in {}ms ({:.1} tok/s)",
            tokens_generated,
            start.elapsed().as_millis(),
            tokens_generated as f64 / start.elapsed().as_secs_f64().max(0.001)
        ));
        let elapsed = start.elapsed();
        let facts = TurnFacts {
            // the positions the projector consumed
            prompt_tokens: usize::from(n_past),
            reused_tokens: 0,
            generated: tokens_generated,
            held: pos.get() as usize, // u32 to usize: lossless; where her undecoded last token would have gone
            prefill,
            decode: elapsed.saturating_sub(prefill),
            elapsed,
            end,
        };
        Ok(Answer { text: output, ids, facts, generated: None })
    }

    pub fn model_id(&self) -> &str {
        &self.model_id
    }

    /// Model's trained context length, straight from the GGUF metadata.
    /// Single source of truth — never hardcode a context window in
    /// adapters or RAG budgeters; ask this.
    pub fn n_ctx_train(&self) -> u32 {
        self.model.n_ctx_train()
    }

    /// Model's embedded chat template (Jinja-style string). Used by
    /// adapters to render messages through `llama::render_chat`. None
    /// means the model carries no template — callers answer that with an
    /// error or a repaired artifact; a default format is never served.
    pub fn model_chat_template(&self) -> Option<String> {
        self.model.chat_template()
    }

    /// Render one chat turn through the model's own chat handling (llama.cpp common/chat): the
    /// OpenAI-shaped `request` (messages, tools, tool_choice) with its tools and reasoning. The
    /// templates load once, at the first turn, and decide there: a GGUF carrying its default OR its
    /// named `tool_use` template loads its own (common/chat promotes a lone named one to default,
    /// and any override would mask it); only a GGUF with neither takes `fallback_template`, which is
    /// asked for at that one init and never per turn; with neither and no fallback the templates refuse — upstream's
    /// chatml renders no reasoning and no tools (Soren's qwen3.5-4b-code-forged, chat_said 9d2d4c883f). The lock is held for the render alone, so it
    /// is released before decode. The returned render keeps its parser for every partial and the
    /// final parse of this request.
    pub fn render_chat_turn(
        &self,
        request: &str,
        fallback_template: impl FnOnce() -> Option<String>,
        reasoning: llama::ReasoningFormat,
        origins: &[u32],
    ) -> Result<llama::ChatRender, llama::ChatRefusal> {
        self.chat_templates(fallback_template)?.render_shown(request, reasoning, origins)
    }

    /// This model's chat templates, loaded at first use and held for one render.
    fn chat_templates(&self, fallback_template: impl FnOnce() -> Option<String>) -> Result<std::sync::MutexGuard<'_, llama::ChatTemplates>, llama::ChatRefusal> {
        let templates = self
            .chat
            .get_or_init(|| {
                let native = self.model.has_chat_format();
                let fallback = if native { None } else { fallback_template() };
                llama::ChatTemplates::new(&self.model, fallback.as_deref()).map(Mutex::new)
            })
            .as_ref()
            .map_err(Clone::clone)?;
        // A render reads the templates and never mutates them, so a lock poisoned by a panicking
        // render leaves them intact.
        Ok(templates.lock().unwrap_or_else(std::sync::PoisonError::into_inner)) // unwrap_or_else: a poisoned render lock guards immutable templates
    }

    /// What this model's chat template writes to declare `tools`: the form a verb outside her opening list is
    /// said in (`llama::ChatTemplates::declares`). `None` when the template gives no one clean answer, and when
    /// it refuses the render. An answer is kept while this model is loaded (`declared`); a refusal is not, so
    /// it is asked again. The template is asked with no lock of the kept answers held.
    pub fn declares_tools(&self, tools: &[crate::ai::types::NativeToolSpec]) -> Option<Arc<str>> {
        if tools.is_empty() {
            return None;
        }
        let asked = serde_json::Value::Array(crate::inference::request_body::openai_tools(tools)).to_string(); // cold: once per act that carries tail verbs, a few hundred bytes
        if let Some(known) = self.declared.known(&asked) {
            return known;
        }
        let registry_template = || crate::model_registry::try_global().and_then(|reg| reg.model(&self.model_id)).and_then(|m| m.chat_template.as_deref().map(str::to_owned)); // cold: only at the templates' one-time init
        // A template that refuses this stub render refuses her turn's render too, where the turn fails and
        // says why (`render_chat_turn`): here it is "no declaration" for this act only.
        let said = self.chat_templates(registry_template).and_then(|templates| templates.declares(&asked)).ok()?.map(Arc::<str>::from); // ok: the refusal is her turn's render's to report
        self.declared.keep(&asked, said.as_ref());
        said
    }

    /// Her turn's sampler on this model: from `render` when her turn has one (its tool grammar,
    /// generation prompt and thinking tags, with `think_budget`), else from `sampling` alone.
    pub fn turn_sampler(
        &self,
        render: Option<&llama::ChatRender>,
        sampling: &SamplingConfig,
        think_budget: Option<u32>,
    ) -> Result<llama::TurnSampler, llama::ChatRefusal> {
        match render {
            Some(render) => render.sampler(&self.model, sampling.knobs(), think_budget),
            None => llama::TurnSampler::plain(&self.model, sampling.knobs(), sampling.grammar.as_deref()),
        }
    }

    /// Gene `id` is loaded from `path` with its memory leased, once per engine: a gene already loaded charges nothing.
    /// Held across the load, the lock makes a second request for the same gene find it rather than load it again.
    pub fn wear_gene(&self, gene: &crate::inference::backends::persona_scheduler::Gene) -> Result<crate::inference::backends::persona_scheduler::WornGene, super::GeneLoadRefused> {
        self.genes.lock().wear(&self.model, gene)
    }

    fn projector(&self, path: &std::path::Path) -> Result<llama::VisualProjector, super::super::persona_scheduler::SchedulerError> {
        use super::super::persona_scheduler::{SchedulerError, Unprojected};
        let start = Instant::now();
        let loaded = llama::VisualProjector::load(path, Arc::clone(&self.model));
        continuum_base::probe!(class = "engine.projector.done", model = %self.config.model_path.display(), elapsed_ms = start.elapsed().as_millis() as u64, ok = loaded.is_ok(), "the visual projector loader returned");
        loaded.map_err(|why| SchedulerError::Projector(Unprojected::Load(why)))
    }

    /// Open the projector at `path` on the engine this backend serves, for the model it holds: a projector of another
    /// width is refused by the loader. An engine that already sees, or has not started (its start reads the disk), is
    /// left as it is.
    pub(crate) fn see(&self, path: &std::path::Path) -> Result<(), super::super::persona_scheduler::SchedulerError> {
        match self.scheduler.get() {
            Some((_, Ok(serving))) if serving.preparer().is_none() => serving.see(self.projector(path)?),
            _ => Ok(()),
        }
    }

    /// Lazily spawn (or get) the persona scheduler. Single instance per backend: it owns the context
    /// and the driver thread. The allocation is the Core's whole context, and the mind swapped in has
    /// all of it: one mind decodes at a time, so nothing divides it among minds.
    pub(super) fn scheduler(&self, allocation: GenerationAllocation) -> Result<&Scheduler, String> {
        let total_n_ctx = self.effective_context_length(allocation)?;
        let (bound, scheduler) = self.scheduler.get_or_init(|| {
            (
                allocation,
                self.config.mmproj_path.as_deref().map(|path| self.projector(path)).transpose().and_then(|projector|Scheduler::spawn(
                    self.model.clone(),
                    SchedulerConfig {
                        model: self.config.model_path.display().to_string(),
                        n_ctx: total_n_ctx,
                        streams: allocation.streams(),
                        n_batch: self.config.n_batch,
                        n_ubatch: self.config.n_ubatch,
                        type_k: self.config.type_k,
                        type_v: self.config.type_v,
                        lane_algorithm: self.config.lane_algorithm,
                        lane_capture: self.config.lane_capture.clone(), // cold: once, when the scheduler spawns
                        in_work: self.config.in_work.clone(), // cold: once, when the scheduler spawns
                        genes: Arc::clone(&self.genes),
                    },
                    projector,
                )),
            )
        });
        if *bound != allocation {
            return Err(
                "scheduler allocation changed; release the existing backend before resizing".into(),
            );
        }
        match scheduler {
            Ok(scheduler) => Ok(scheduler),
            Err(refused) => Err(refused.to_string()), // cold: refusal path
        }
    }

    /// Start the persona scheduler for `allocation` (idempotent) and return its lifecycle and its work.
    pub fn start_scheduler(
        &self,
        allocation: GenerationAllocation,
    ) -> Result<super::super::persona_scheduler::Started, String> {
        Ok(self.scheduler(allocation)?.started())
    }

    /// Prepare and enqueue on a blocking worker. The caller owns the returned event receiver.
    pub fn submit_for_persona(
        &self,
        allocation: GenerationAllocation,
        stream: crate::inference::backends::persona_scheduler::TurnStream,
        turn: TurnPrompt<'_>,
        max_tokens: usize,
        sampler: llama::TurnSampler,
        stop_sequences: &[&str],
        worn: Vec<crate::inference::backends::persona_scheduler::WornGene>,
    ) -> Result<TurnAnswer, InferenceError> {
        let gen_start = Instant::now();
        let prompt_len_chars = turn.text.chars();

        // Channel for streaming tokens back from the scheduler.
        let (response_tx, response_rx) = tokio::sync::mpsc::unbounded_channel::<TokenEvent>();

        // Tokenized here, on this act's own thread, so the engine thread never tokenizes.
        let preparer = || -> Result<&llama::VisualPreparer, InferenceError> {
            self.scheduler(allocation)?.preparer()
                .ok_or_else(|| InferenceError::Protocol("no bound projector".into()))
        };
        let visual = |prepared: Result<llama::PreparedVisual, llama::MediaError>, permits| {
            prepared.and_then(|prepared| Prompt::visual(Selection { prepared, permits }, Default::default()))
                .map_err(|error| InferenceError::Protocol(error.to_string())) // cold: a refused visual input ends the turn
        };
        // The visual preparer takes ownership of the surfaces. Keep only the journal terms.
        let lived = (!matches!(&turn.text, PromptText::Onto { .. })).then_some(turn.privacy);
        let prompt = match turn.text {
            PromptText::Visual { parts, add_special, permits } => visual(preparer()?.prepare_surfaces(parts, add_special), permits)?,
            PromptText::Images { parts, add_special } => visual(preparer()?.prepare_visual(&parts, add_special), Vec::new())?,
            PromptText::Whole { text, stable_prefix, settled_prefix } => {
                let whole = super::super::persona_scheduler::WholeText { prompt: text, view: stable_prefix, settled: settled_prefix };
                let (tokens, seams) = self.held_views.prepare(&self.model, stream.resident().map(|stream| stream.id()), whole)?;
                Prompt::Whole { tokens: tokens.into(), seams }
            }
            // only the tail is tokenized: the engine appends it to her blocks while they end with `generation`
            // (`History::follows`), so her own tokens are never copied out of the engine and sent back
            PromptText::After { generation, tail } => {
                stream.resident().ok_or_else(|| InferenceError::Protocol("a continuation names no stream to continue".into()))?;
                Prompt::After { generation, tail: self.model.tokenize(tail, false, true)? }
            }
            PromptText::Onto { prefix, tail, lived } => {
                let tail = self.model.tokenize(tail, false, true)?;
                lived.tail_as_lived(&tail)?;
                let mut tokens = Vec::with_capacity(prefix.len() + tail.len());
                tokens.extend_from_slice(prefix);
                tokens.extend(tail);
                Prompt::Whole { tokens: tokens.into(), seams: Default::default() }
            }
            PromptText::Spliced { parts } => {
                let frame = self.scheduler(allocation)?.snapshot().borrow().frame;
                let blocks = self.turn_blocks()?;
                let (tokens, seams) = self.held_views.spliced(&self.model, &blocks, stream.resident().map(|stream| stream.id()), parts, frame)?;
                Prompt::Whole { tokens: tokens.into(), seams }
            }
        };
        let living = self.living(Leaving { stream, request: turn.request, lived, worn: &worn }, &prompt)?;
        // her generated span is held once her act is answered, for the turn her view keeps
        let strand = stream.resident().map(|_| Keeping { request: turn.request, blocks: self.turn_blocks() });
        let req = GenerationRequest {
            prompt,
            turn: TurnRequest {
            max_tokens,
            sampler,
            stop_sequences: stop_sequences.iter().map(|s| s.to_string()).collect(),
            active_loras: worn,
            response_tx,
            stream,
            urgency: turn.urgency,
            request: turn.request,
            submitted: Instant::now(),
            },
        };

        let scheduler = self.scheduler(allocation)?;
        if let Err(refused) = scheduler.enqueue(req) {
            return Err(InferenceError::Transient(refused.to_string())); // cold: refusal path of a full queue
        }
        let frames = scheduler.snapshot();

        let model = Arc::clone(&self.model);
        Ok(TurnAnswer {
            events: response_rx,
            started: gen_start,
            prompt_chars: prompt_len_chars,
            stops: stop_sequences.iter().map(|s| s.to_string()).collect(),
            decode: Arc::new(move |ids| model.pieces_text(ids)),
            max_tokens,
            strand: strand.map(|keeping| (keeping, frames)),
            living,
        })
    }

    /// The tokens of a turn of a stream of hers, as it leaves for the engine, for the capture that watches it and for who
    /// keeps her turns: `None` when neither does, or when no stream of hers is continued (nothing of it is ever learned).
    fn living(&self, leaving: Leaving<'_>, prompt: &Prompt) -> Result<Option<crate::inference::lived::Living>, InferenceError> {
        use crate::inference::kept_turns::Privacy;
        use crate::inference::lived::{Living, Sent, Served};
        let Leaving { stream, request, lived, worn } = leaving;
        let Some(stream) = stream.resident() else { return Ok(None) };
        let capture = crate::inference::wire_tap::keeps(request);
        let hers = match (lived, crate::inference::kept_turns::keeper()) {
            // a replay arm reads her ids on a stream: not a turn she lived
            (None, _) | (_, None) => None,
            // her mind room's stream is her private thinking, whatever its prompt's owner said
            (Some(privacy), Some(_)) => Some((stream, if stream.is_private() { Privacy::Private } else { privacy })),
        };
        if capture.is_none() && hers.is_none() {
            return Ok(None);
        }
        let sent = match prompt {
            // Projected rows and trailing text are absent from a token-only head.
            Prompt::Visual { .. } => return Ok(None),
            Prompt::Whole { tokens, .. } => Sent::Whole(Arc::clone(tokens)),
            Prompt::After { generation, tail } => Sent::After { generation: *generation, tail: tail.as_slice().into() }, // cold: once for an act, on its own thread, the tail alone
        };
        let served = Served {
            stream: stream.id(),
            generation: request,
            model: self.served_model(),
            vocabulary: self.turn_blocks()?.revision().0,
            genes: crate::inference::backends::persona_scheduler::genes_signature(worn),
            prompt_tokens: 0, // counted by the engine: `Living::ended`
            held: 0,
        };
        Ok(Some(Living { served, sent, capture, hers }))
    }

    /// The model as a turn's record names it, and as a lesson lived on it is asked for by.
    pub(super) fn served_model(&self) -> String {
        self.config.model_path.display().to_string() // cold: once for a captured act or a lesson, off the engine's thread
    }

    /// The loaded model's vocabulary: the revision her spans are decoded in, and the model that reads her text.
    pub fn vocabulary(&self) -> Result<Vocabulary<'_>, super::TurnBlockRefused> {
        self.turn_blocks().map(|blocks| Vocabulary { revision: blocks.revision(), model: &self.model })
    }

    fn turn_blocks(&self) -> Result<Arc<super::TurnBlocks>, super::TurnBlockRefused> {
        match self.turn_blocks.get_or_init(|| super::TurnBlocks::of(Arc::clone(&self.model)).map(Arc::new)) {
            Ok(blocks) => Ok(Arc::clone(blocks)),
            Err(refused) => Err(refused.clone()), // cold: the engine's one refusal, handed back on a refusal path
        }
    }
}

/// A loaded model's vocabulary, as her prompt is built in it: the revision her spans are decoded in (a span of another
/// revision means nothing here), and the model that says where her text may be split.
#[derive(Clone, Copy)]
pub struct Vocabulary<'a> {
    pub revision: continuum_context::block::Revision,
    pub model: &'a llama::Model,
}

/// Where her answered act's generation is kept: her generated span, as a block.
struct Keeping {
    /// The act's request id: the generation her span is born under.
    request: continuum_types::ai::types::RequestId,
    blocks: Result<Arc<super::TurnBlocks>, super::TurnBlockRefused>,
}

impl Keeping {
    /// The ids the engine decoded for her (`held` in all, her prompt `prompt_tokens` of them: a sampled end-of-generation
    /// is never decoded, a token cut at her cap is emitted and never decoded) held as one block in token form, or her ids
    /// saved when the board has no room for it.
    fn answered(&self, ids: &[i32], held: usize, prompt_tokens: usize, frame: u64) -> Option<continuum_types::ai::generated_span::GeneratedSpan> {
        // the engine holds her prompt and what it decoded: fewer held than her prompt, or more decoded than she was
        // sent, is the engine's defect, said, never clamped into a span she did not write
        let Some(decoded) = held.checked_sub(prompt_tokens).and_then(|n| ids.get(..n)) else {
            continuum_base::probe!(class = "blocks.generated.inconsistent", request = %self.request, held = held as u64, prompt_tokens = prompt_tokens as u64, emitted = ids.len() as u64, "the engine's count of her held tokens does not cover her prompt and her emitted ids: no span is kept");
            return None;
        };
        let blocks = match self.blocks.as_ref() {
            Ok(blocks) => blocks,
            Err(refused) => {
                continuum_base::probe!(class = "blocks.generated.refused", request = %self.request, tokens = decoded.len() as u64, refused = %refused, "no runtime holds her spans here: her next whole send renders her turn from text");
                return None;
            }
        };
        let span = match blocks.generated(self.request, decoded, frame) {
            Ok(block) => continuum_types::ai::generated_span::GeneratedSpan::held(self.request, blocks.revision(), block),
            Err(refused) => {
                // the board had no room for its block: her span stays her ids, saved, and is sent as them
                continuum_base::probe!(class = "blocks.generated.saved", request = %self.request, tokens = decoded.len() as u64, refused = %refused, "her span's block was refused: her span is kept as her ids");
                continuum_types::ai::generated_span::GeneratedSpan::saved(self.request, blocks.revision(), decoded.into())
            }
        };
        Some(span)
    }
}

/// Turns an answer's token ids into its text, once, when it ends: the same piece bytes Emit watched
/// its stops on ([`llama::Model::pieces_text`]), so a stop it matched is the stop the text ends with.
pub(crate) type Decode = Arc<dyn Fn(&[i32]) -> Result<llama::PiecesText, llama::TextRefused> + Send + Sync>;

/// Dropping a turn drops its receiver even when the native driver is busy.
pub struct TurnAnswer {
    events: tokio::sync::mpsc::UnboundedReceiver<TokenEvent>,
    started: Instant,
    prompt_chars: usize,
    stops: Vec<String>,
    decode: Decode,
    /// The most tokens the answer can hold: its id buffer is sized to this once.
    max_tokens: usize,
    /// Where her stream is kept once she is answered, and this act's place in it (`HeldViews::answered`); `None` for
    /// a turn with no stream or no request id.
    /// and the engine's snapshot, whose frame her span is born at.
    strand: Option<(Keeping, tokio::sync::watch::Receiver<continuum_persona_engine::protocol::EngineSnapshot>)>,
    /// The turn in tokens, for the capture that watches it and for who keeps her turns.
    living: Option<crate::inference::lived::Living>,
}

/// The answer's text from its `ids`, decoded once, with any trailing stop sequence trimmed (Emit
/// streams a stop's tokens before the answer ends).
fn answer_text(ids: &[i32], decode: &Decode, stops: &[String]) -> Result<String, llama::TextRefused> {
    let llama::PiecesText { mut text, cut_bytes } = decode(ids)?;
    if cut_bytes > 0 {
        continuum_base::probe!(class = "persona.engine.answer_cut_mid_character", cut_bytes, tokens = ids.len(),
            "the answer ended inside a multi-byte character: its text ends before that character");
    }
    for stop in stops {
        if text.ends_with(stop.as_str()) {
            text.truncate(text.len() - stop.len());
        }
    }
    Ok(text)
}

/// What the model wrote, with what the engine measured of writing it.
#[derive(Debug, Clone)]
pub struct Answer {
    pub text: String,
    /// The ids she wrote, whose pieces spell `text` (and may run past it: a trimmed stop, a character cut at her
    /// cap). Her render's parser matches a template's markers by id, so it reads these, never `text` alone.
    pub ids: Vec<i32>,
    pub facts: TurnFacts,
    /// Her decoded span as a block in token form, when her act has a stream to keep it in and the node a place for it.
    pub generated: Option<continuum_types::ai::generated_span::GeneratedSpan>,
}

impl TurnAnswer {
    /// Until her first token arrives (a test's proof that her turn is running, never a timed guess).
    /// The token is consumed; a test that waits on it does not read the answer's text.
    #[cfg(test)]
    pub(crate) async fn until_first_token(&mut self) {
        while let Some(event) = self.events.recv().await {
            if matches!(event, TokenEvent::Token(_)) {
                return;
            }
        }
    }

    pub async fn collect(mut self) -> Result<Answer, InferenceError> {
        let mut ids: Vec<i32> = Vec::with_capacity(self.max_tokens);
        loop {
            match self.events.recv().await {
                Some(TokenEvent::Token(token)) => ids.push(token),
                Some(TokenEvent::Done(facts)) => {
                    let elapsed = self.started.elapsed();
                    runtime::logger("llamacpp").info(&format!(
                        "Generated {} tokens in {:.3}s ({:.1} tok/s, scheduler={}ms, prompt={}chars)",
                        facts.generated,
                        elapsed.as_secs_f64(),
                        facts.generated as f64 / elapsed.as_secs_f64().max(0.001),
                        facts.elapsed.as_millis(),
                        self.prompt_chars
                    ));
                    let generated = self.strand.as_ref().and_then(|(keeping, frames)| keeping.answered(&ids, facts.held, facts.prompt_tokens, frames.borrow().frame));
                    let text = answer_text(&ids, &self.decode, &self.stops).map_err(|refused| InferenceError::Protocol(refused.to_string()))?;
                    if let Some(living) = self.living.take() {
                        let (capture, hers) = (living.capture, living.hers);
                        let lived = Arc::new(living.ended(facts.prompt_tokens, facts.held, &ids));
                        if let Some(keep) = capture {
                            crate::inference::wire_tap::lived(lived.served.generation, lived.kept(keep));
                        }
                        if let (Some((stream, privacy)), Some(keeper)) = (hers, crate::inference::kept_turns::keeper()) {
                            keeper.turn(crate::inference::kept_turns::Turn { stream, lived, privacy });
                        }
                    }
                    return Ok(Answer { text, ids, facts, generated });
                }
                Some(TokenEvent::Exceeded(exceeded)) => {
                    // The Core's own numbers outrank any window cached from a plan: her caller
                    // refits to them, never resends this request.
                    return Err(refit_to(exceeded));
                }
                Some(TokenEvent::ContinuationLost(lost)) => return Err(InferenceError::ContinuationLost(lost)),
                Some(TokenEvent::Error(e)) => return Err(e),
                None => {
                    return Err(InferenceError::Transient("scheduler closed without Done event".to_string()));
                }
            }
        }
    }
}

/// The Core's refusal as the typed error her caller refits on. Counts outside the error's token
/// range are a broken receipt, not a number to clamp (as `serving_guard` types a measured overflow).
fn refit_to(exceeded: crate::inference::backends::persona_scheduler::Exceeded) -> InferenceError {
    match (u32::try_from(exceeded.prompt_tokens), u32::try_from(exceeded.capacity)) {
        (Ok(requested), Ok(available)) => InferenceError::ContextExceeded { requested, available },
        _ => InferenceError::Protocol("the Core's refusal counts exceed the typed error's token range".into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // what this catches: a turn the Core refused at its door for want of room reaching her caller as
    // a transient fault (text), so it was resent unchanged; it must arrive as `ContextExceeded` with
    // the Core's own numbers, the one refusal cognition refits on (the M5, 2026-11-21).
    #[tokio::test]
    async fn a_turn_the_core_cannot_fit_reaches_its_caller_as_context_exceeded() {
        let (refusal, events) = tokio::sync::mpsc::unbounded_channel();
        let exceeded = crate::inference::backends::persona_scheduler::Exceeded { prompt_tokens: 24_202, capacity: 24_320 };
        assert!(refusal.send(TokenEvent::Exceeded(exceeded)).is_ok());
        let answer = TurnAnswer { events, started: Instant::now(), prompt_chars: 0, stops: Vec::new(), decode: fake_decode(), max_tokens: 0, strand: None, living: None };
        let refused = answer.collect().await;
        assert!(
            matches!(refused, Err(InferenceError::ContextExceeded { requested: 24_202, available: 24_320 })),
            "{refused:?}"
        );
    }

    /// A decoder that spells each id as one ASCII letter (`0` = 'a'), and refuses id -1.
    fn fake_decode() -> Decode {
        Arc::new(|ids| {
            let text = ids
                .iter()
                .map(|id| u8::try_from(*id).ok().map(|byte| char::from(b'a' + byte % 26)).ok_or(llama::TextRefused::Render(llama::RenderRefused { needed: *id })))
                .collect::<Result<String, _>>()?;
            Ok(llama::PiecesText { text, cut_bytes: 0 })
        })
    }

    // what this catches: an answer decoded piece by piece instead of once (a multi-byte character
    // split across tokens lost), or a stop's own text left at the end of the answer. collect hands
    // every id to one decode call, in order, and trims a trailing stop.
    #[tokio::test]
    async fn an_answer_is_decoded_once_from_its_ids_and_its_trailing_stop_trimmed() {
        let (tell, events) = tokio::sync::mpsc::unbounded_channel();
        let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let counted = Arc::clone(&calls);
        let inner = fake_decode();
        let decode: Decode = Arc::new(move |ids| {
            counted.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            inner(ids)
        });
        for id in [7, 4, 11, 11, 14, 25, 25] {
            assert!(tell.send(TokenEvent::Token(id)).is_ok());
        }
        let zero = std::time::Duration::ZERO;
        let facts = TurnFacts { prompt_tokens: 0, reused_tokens: 0, generated: 7, held: 7, prefill: zero, decode: zero, elapsed: zero, end: crate::inference::backends::persona_scheduler::TurnEnd::Stopped };
        assert!(tell.send(TokenEvent::Done(facts)).is_ok());
        let answer = TurnAnswer { events, started: Instant::now(), prompt_chars: 0, stops: vec!["zz".into()], decode, max_tokens: 16, strand: None, living: None };
        let answer = answer.collect().await.expect("test: the answer ends");
        assert_eq!(answer.text, "hello", "decoded from every id, its trailing stop trimmed");
        assert_eq!(calls.load(std::sync::atomic::Ordering::Relaxed), 1, "one decode for the whole answer");
    }

    // what this catches: a decode the model refuses turned into empty text, a silent wrong answer.
    // It reaches the caller as an error.
    #[test]
    fn an_answer_the_model_will_not_decode_is_an_error_not_empty_text() {
        assert!(answer_text(&[0, -1], &fake_decode(), &[]).is_err());
    }
}
