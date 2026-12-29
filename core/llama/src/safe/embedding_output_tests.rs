use super::*;

#[test]
fn pooled_only_preserves_embedding_and_omits_logits() {
    let path = std::env::var_os("CONTINUUM_TEST_EMBED_MODEL").expect("fixture model");
    let model = Model::load(path, ModelParams { n_gpu_layers: 0, load: WeightLoad::ByDevice, purpose: Purpose::Serves }).expect("load");
    let tokens = model.tokenize(&"The resident preserves her work. ".repeat(128), true, false).expect("tokenize");
    let width = u32::try_from(tokens.len()).expect("fixture width");
    // Positive control for the pointer check. Only an unpooled generation graph
    // produces logits. Both Last graphs omit the LM head in build_logits().
    {
        let mut ctx = model.new_context(ContextParams {
            embeddings: false, pooling_type: PoolingType::None,
            n_ctx: 64, n_batch: 64, n_ubatch: 64, ..Default::default()
        }).expect("generation control");
        ctx.decode(&Batch::for_embedding(vec![tokens[0]])).expect("generation step");
        // SAFETY: the decoded context is live and the pointer is never dereferenced.
        assert!(!unsafe { sys::llama_get_logits(ctx.ptr.as_ptr()) }.is_null());
    }
    let mut outputs = Vec::new();
    for only in [false, false, true, true] {
        let params = ContextParams {
            embeddings: true, pooling_type: PoolingType::Last,
            n_ctx: width, n_batch: width, n_ubatch: width, ..Default::default()
        };
        let mut ctx = if only { model.new_embedding_window(params).expect("pooled context") } else { model.new_context(params).expect("normal context") };
        outputs.push(ctx.embed(&tokens).expect("whole sequence"));
        // SAFETY: ctx owns a live context. The returned pointer is only checked for null.
        assert!(unsafe { sys::llama_get_logits(ctx.ptr.as_ptr()) }.is_null(), "pooled logits, independent={only}");
    }
    for (run, output) in outputs.iter().enumerate().skip(1) {
        assert_eq!(outputs[0].len(), output.len());
        let max_delta = outputs[0].iter().zip(output)
            .map(|(before, after)| (before - after).abs()).fold(0.0_f32, f32::max);
        eprintln!("embedding run {run}: max absolute delta {max_delta}");
        assert!(output.iter().all(|value| value.is_finite()));
        assert!(max_delta < 1e-5, "embedding changed in run {run}: {max_delta}");
    }
}

#[test]
fn pooled_embedding_preserves_text_after_interior_nul() {
    let path = std::env::var_os("CONTINUUM_TEST_EMBED_MODEL").expect("fixture model");
    let model = Model::load(path, ModelParams { n_gpu_layers: 0, load: WeightLoad::ByDevice, purpose: Purpose::Serves }).expect("load");
    let text = "A".repeat(7135) + "\0different suffix";
    let tokens = model.tokenize(&text, false, false).expect("tokenize full input");
    let decoded: String = tokens.iter().map(|token| model.token_to_piece(*token)).collect();
    assert_eq!(decoded, text);

    let width = u32::try_from(tokens.len()).expect("fixture width");
    let mut ctx = model.new_embedding_window(ContextParams {
        n_ctx: width, n_batch: width, n_ubatch: width,
        pooling_type: PoolingType::Last, ..Default::default()
    }).expect("pooled context");
    let output = ctx.embed(&tokens).expect("embed full input");
    assert!(!output.is_empty() && output.iter().all(|v| v.is_finite()));
}

#[test]
fn pooled_quote_matches_allocated_buffers() -> Result<(), Box<dyn std::error::Error>> {
    let path = std::path::PathBuf::from(std::env::var("CONTINUUM_TEST_EMBED_MODEL")?);
    let planner = PooledContextPlanner::open(&path, 0)?;
    let model = Model::load(&path, ModelParams { n_gpu_layers: 0, load: WeightLoad::ByDevice, purpose: Purpose::Serves })?;
    for width in [256, 2048] {
        let params = || ContextParams {
            pooling_type: PoolingType::Last,
            n_ctx: width,
            n_batch: width,
            n_ubatch: width,
            ..Default::default()
        };
        let projected = planner.quote(params())?;
        let mut allocated = model.new_embedding_window(params())?;
        let mut bytes = sys::llama_context_buffer_bytes { host: 0, device: 0 };
        // SAFETY: the allocated context and output buffer live through the call.
        assert!(unsafe { sys::llama_context_get_buffer_bytes(allocated.ptr.as_ptr(), &mut bytes) });
        assert!(bytes.host + bytes.device > 0);
        let mut tokens = model.tokenize(&"window ".repeat(width as usize), true, false)?;
        let eos = *tokens.last().expect("tokenized fixture");
        tokens.truncate(width as usize);
        assert_eq!(tokens.len(), width as usize);
        *tokens.last_mut().unwrap() = eos;
        let output = allocated.embed(&tokens).expect("full width");
        assert!(output.iter().all(|value| value.is_finite()));
        // SAFETY: context remains live after the batch.
        let mut after = sys::llama_context_buffer_bytes { host: 0, device: 0 };
        assert!(unsafe { sys::llama_context_get_buffer_bytes(allocated.ptr.as_ptr(), &mut after) });
        assert_eq!((bytes.host, bytes.device), (after.host, after.device), "first batch grew at width {width}");
        assert_eq!((projected.host, projected.device), (bytes.host, bytes.device), "width {width}");
    }
    Ok(())
}

// what this catches (card c156da58): a context with no layer on a GPU not known to run on the CPU, so its steps keep
// the library's 4 threads. Read from a real context, the way the lane asks.
#[test]
fn a_context_with_no_gpu_layer_runs_on_the_cpu() -> Result<(), Box<dyn std::error::Error>> {
    let path = std::env::var_os("CONTINUUM_TEST_EMBED_MODEL").ok_or("fixture model")?;
    let model = Model::load(path, ModelParams { n_gpu_layers: 0, load: WeightLoad::ByDevice, purpose: Purpose::Serves })?;
    let ctx = model.new_context(ContextParams { n_ctx: 256, n_batch: 256, n_ubatch: 256, ..Default::default() })?;
    assert!(ctx.runs_on_cpu()?);
    Ok(())
}

// what this catches (UNIFIED-PAGING.md, slice 3b): the Core's residency on the board read per allocator
// disagreeing with llama's own accounting, or a re-read growing its buffer. Every byte the context
// reports (KV, compute, output) and the model's weights appear once, in the pool they live in.
#[test]
fn held_rows_add_up_to_llamas_own_accounting_and_rereads_allocate_nothing() -> Result<(), Box<dyn std::error::Error>> {
    let path = std::env::var_os("CONTINUUM_TEST_EMBED_MODEL").ok_or("fixture model")?;
    let model = Model::load(path, ModelParams { n_gpu_layers: 99, load: WeightLoad::ByDevice, purpose: Purpose::Serves })?;
    let ctx = model.new_context(ContextParams { n_ctx: 4096, n_batch: 512, n_ubatch: 512, ..Default::default() })?;
    let mut held = Held::default();
    ctx.held(&mut held)?;
    let (mut device, mut host, mut weights_device, mut weights_host) = (0u64, 0u64, 0u64, 0u64);
    for buffer in held.buffers() {
        let beyond_weights = buffer.context + buffer.compute + buffer.output;
        if buffer.buffer.is_host() {
            host += beyond_weights;
            weights_host += buffer.model;
        } else {
            device += beyond_weights;
            weights_device += buffer.model;
        }
    }
    let mut bytes = sys::llama_context_buffer_bytes { host: 0, device: 0 };
    // SAFETY: the context lives through the call.
    assert!(unsafe { sys::llama_context_get_buffer_bytes(ctx.ptr.as_ptr(), &mut bytes) });
    assert_eq!((host, device), (bytes.host, bytes.device), "context, compute and output, per pool");
    let weights = model.weight_allocation();
    assert_eq!((weights_host, weights_device), (weights.host, weights.device), "weights, per pool");
    assert!(device + weights_device + host + weights_host > 0);
    let rows = held.buffers().count();
    let capacity = held.capacity();
    ctx.held(&mut held)?;
    assert_eq!((held.buffers().count(), held.capacity()), (rows, capacity), "a re-read reuses its buffer");
    Ok(())
}

// what this catches (Codex on #6279): the answer's text decoded by a different path than the bytes
// its stops were watched on (the native detokenizer cleans spaces after the fact), so a stop matched
// on the pieces survives in the text, or a leading space changes. On a real vocab, the text is exactly
// the concatenated piece bytes, leading whitespace and multi-byte characters included, and cutting
// the tokens inside a character leaves that character out and counts its bytes.
#[test]
fn an_answers_text_is_its_pieces_bytes_on_a_real_vocab() {
    let path = std::env::var_os("CONTINUUM_TEST_EMBED_MODEL").expect("fixture model");
    let model = Model::load_vocab(path).expect("load the vocab");
    let input = "  two leading spaces, é and 字符 and 𝄞, then a stop !";
    let tokens = model.tokenize(input, false, false).expect("tokenize");
    let mut piece = Vec::new();
    let bytes: Vec<u8> = tokens.iter().flat_map(|token| model.piece_into(*token, &mut piece).expect("piece").to_vec()).collect();
    let decoded = model.pieces_text(&tokens).expect("decode");
    assert_eq!(decoded.text.as_bytes(), bytes.as_slice(), "the text is exactly the bytes the stops were watched on");
    // A SentencePiece vocab's tokenizer prefixes the text with one space (add_space_prefix), and its
    // first piece carries it: the text is the input after that prefix, its own two spaces whole (the
    // native detokenizer would strip the prefix and reshape spaces, which is the divergence fixed here).
    assert!(
        matches!(decoded.text.strip_suffix(input), Some("" | " ")),
        "the input whole, its leading whitespace and multi-byte characters included, after at most the tokenizer's one space: {:?}",
        decoded.text
    );
    assert!(decoded.text.ends_with(" !"), "a stop matched on the pieces is the stop the text ends with");
    // A token prefix whose bytes end inside a character, found from the bytes alone (std's decoder,
    // not the code under test): the 4-byte 𝄞 is split into byte tokens by a byte-level vocab.
    let mut ends = Vec::new();
    for token in &tokens {
        ends.push(ends.last().copied().unwrap_or(0) + model.piece_into(*token, &mut piece).expect("piece").len()); // unwrap_or: no token before the first
    }
    let n = (1..tokens.len())
        .find(|&n| std::str::from_utf8(&bytes[..ends[n - 1]]).is_err_and(|error| error.error_len().is_none()))
        .expect("precondition: this vocab splits a character across tokens");
    let partial = model.pieces_text(&tokens[..n]).expect("decode the cut prefix");
    assert!(partial.cut_bytes > 0, "the cut character's bytes are counted");
    assert!(decoded.text.starts_with(&partial.text), "a cut answer is a prefix of the whole answer, never garbage");
}
