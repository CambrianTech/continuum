//! Real native adapter and tier. Run with CONTINUUM_TEST_MODEL set to a small attention model.
use std::sync::Arc;
use continuum_persona_engine::persona::{Epoch, MindId, PersonaId};
use continuum_persona_engine::residency::{Direction, Execute, Tier};
use continuum_persona_llama::{base_genes, Genes, KvHome, Learns, LiveFiles, Step, Tokens, UnifiedTier};
use llama::{ContextParams, FlashAttn, FreshGeometry, KvLayout, Model, ModelParams, Optimizer, Pos, Shadow, Walk};

#[test]
#[ignore = "requires CONTINUUM_TEST_MODEL"]
fn unrelated_or_missing_lineage_never_mutes_a_turn() -> Result<(), Box<dyn std::error::Error>> {
    llama::backend_init();
    let model = Model::load(std::env::var("CONTINUUM_TEST_MODEL")?, ModelParams::all_layers(llama::Purpose::Learns))?;
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("shadow.gguf");
    let targets = vec!["attn_q".to_owned(), "attn_v".to_owned()];
    let geometry = FreshGeometry { rank: 8, alpha: 16.0, targets: &targets, seed: 42, top_layers: 0 };
    model.write_fresh_shadow(&path, &geometry)?;
    let shadow = |adapter| Arc::new(Shadow {
        adapter: Arc::new(adapter),
        optimizer: Optimizer::AdamW { learning_rate: 5e-3, beta1: 0.9, beta2: 0.999, eps: 1e-8, weight_decay: 0.0 },
        recompute: true,
        walk: Walk::default(),
        storage: None,
    });
    let current = shadow(model.load_shadow(&path)?);
    let parent = Arc::new(model.load_lora(&path)?);
    let route: Genes = Arc::from([(Arc::clone(&parent), -0.25)]);
    assert!(current.adapter.lineage().is_some());
    assert!(Learns::check_route(&current, &route).is_ok());
    // Rename only the metadata key in this throwaway fixture, preserving its tensor bytes.
    let mut file = std::fs::read(&path)?;
    let key = b"adapter.lineage";
    let at = file.windows(key.len()).position(|v| v == key).ok_or("missing lineage")?;
    file[at] = b'x';
    std::fs::write(&path, file)?;
    let old = shadow(model.load_shadow(&path)?);
    assert!(old.adapter.lineage().is_none());
    let genes = base_genes();
    let mut ctx = model.new_context(ContextParams { n_ctx: 512, n_batch: 64, n_ubatch: 64, n_seq_max: 1, kv: KvLayout::Streams, flash_attn: FlashAttn::Enabled, ..ContextParams::default() })?;
    let (home, _lease) = continuum_blocks::Instance::join(dir.path(), "lesson-route")?;
    let mut tier = UnifiedTier::new(&mut ctx, KvHome::Mapped(LiveFiles::over(home, std::sync::Arc::new(continuum_blocks::fixtures::Pages(continuum_blocks::TierKind::Ram)))?));
    let id = MindId { persona: PersonaId(uuid::Uuid::new_v4()), epoch: Epoch(1) };
    let mut blocks = tier.blocks_for(id)?;
    let _landed = tier.begin(id, &mut blocks, Direction::In)?;
    let tokens = Tokens::copied(&[1, 2, 3, 4]);
    let learns = Learns::check_route(&old, &genes).ok().map(|()| Learns { shadow: old, weight: 1.0, newest: std::num::NonZeroU32::MIN });
    assert!(learns.is_none());
    tier.submit(id, Step { tokens, from: Pos::ZERO, logits_at_end: true, genes, learns })?;
    tier.settle()?;
    let logits = tier.logits_ith(-1);
    assert!(!logits.is_empty() && logits.iter().all(|v| v.is_finite()));
    Ok(())
}
