//! Real native adapter and tier. Run with CONTINUUM_TEST_MODEL set to a small attention model.
//!
//! Her labelled rows are decoded as production decodes them (`Execute::submit_branched`, the driver's
//! `in_work/branch.rs`): served unlabelled on her sequence, then again with their labels on a branch that takes
//! her point before them and is emptied after its step.
use continuum_persona_engine::persona::{Epoch, MindId, PersonaId};
use continuum_persona_engine::residency::{Branch, Direction, Execute, Tier};
use continuum_persona_llama::{base_genes, KvHome, Learns, LiveFiles, Step, Tokens, UnifiedTier};
use llama::{
    ContextParams, FlashAttn, FreshGeometry, KvLayout, Model, ModelParams, Optimizer,
    PersonaCheckpoint, Pos, Shadow, Walk,
};
use std::sync::Arc;

// what this catches: a cell her shadow touched left in her own context (card e3b4760d): the row served after a
// training step must read the same cells whether or not the step before it learned.
#[test]
#[ignore = "requires CONTINUUM_TEST_MODEL"]
fn a_private_update_must_not_change_the_next_unlabelled_decode(
) -> Result<(), Box<dyn std::error::Error>> {
    llama::backend_init();
    let model = Model::load(
        std::env::var("CONTINUUM_TEST_MODEL")?,
        ModelParams::all_layers(llama::Purpose::Learns),
    )?;
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("shadow.gguf");
    let targets = vec!["attn_q".to_owned(), "attn_v".to_owned()];
    let geometry = FreshGeometry {
        rank: 8,
        alpha: 16.0,
        targets: &targets,
        seed: 42,
        top_layers: 0,
    };
    model.write_fresh_shadow(&path, &geometry)?;
    let shadow = |adapter, learning_rate| {
        Arc::new(Shadow {
            adapter: Arc::new(adapter),
            optimizer: Optimizer::AdamW {
                learning_rate,
                beta1: 0.9,
                beta2: 0.999,
                eps: 1e-8,
                weight_decay: 0.0,
            },
            recompute: true,
            walk: Walk::default(),
            storage: None,
        })
    };
    use continuum_persona_engine::residency::Learns as _;
    // Each arm starts with the same fresh file and trains on exactly the
    // same first batch. Only the middle batch's labels change. The last
    // batch has one unlabelled row and does not wear the private adapter.
    let run = |label_middle: bool, rate: f32| -> Result<Vec<f32>, Box<dyn std::error::Error>> {
        let instance = tempfile::tempdir()?;
        let current = shadow(model.load_shadow(&path)?, rate);
        let mut ctx = model.new_context(ContextParams {
            n_ctx: 256,
            pooling_type: llama::PoolingType::None,
            n_batch: 64,
            n_ubatch: 64,
            n_seq_max: 2,
            kv: KvLayout::Streams,
            flash_attn: FlashAttn::Enabled,
            ..ContextParams::default()
        })?;
        let (home, _lease) = continuum_blocks::Instance::join(instance.path(), "shadow-cells")?;
        let mut tier = UnifiedTier::new(&mut ctx, KvHome::Mapped(LiveFiles::over(home, std::sync::Arc::new(continuum_blocks::fixtures::Pages(continuum_blocks::TierKind::Ram)))?));
        let id = MindId {
            persona: PersonaId(uuid::Uuid::new_v4()),
            epoch: Epoch(1),
        };
        let mut blocks = tier.blocks_for(id)?;
        let _landed = tier.begin(id, &mut blocks, Direction::In)?;
        let branch = MindId {
            persona: PersonaId(uuid::Uuid::new_v4()),
            epoch: Epoch(1),
        };
        let mut beside = tier.blocks_for(branch)?;
        let _bound = tier.begin(branch, &mut beside, Direction::In)?;
        let mut point = PersonaCheckpoint::new().ok_or("no checkpoint buffer")?;
        struct Fixture;
        impl llama::OptimizerLease for Fixture {
            fn admit(&self, _: llama::Slot, _: u64) -> bool {
                true
            }
            fn release(&self, _: llama::Slot, _: u64) {}
        }
        tier.retain(&current, Box::new(Fixture))
            .map_err(|_| "fixture already retained")?;
        let prompt: Arc<[i32]> = (1..=17).collect::<Vec<_>>().into();
        for (pos, end, labelled) in [(0u16, 8usize, true), (8, 16, label_middle), (16, 17, false)] {
            let learns = labelled.then(|| Learns {
                shadow: Arc::clone(&current),
                weight: 1.0,
                newest: std::num::NonZeroU32::new(7).unwrap(),
            });
            let span = || Tokens::Span {
                of: Arc::clone(&prompt),
                from: usize::from(pos),
                to: end,
            };
            // her point before the rows, taken before they are served
            let head = match (&learns, pos) {
                (Some(_), 1..) => {
                    assert_eq!(tier.checkpoint(id, &mut point)?, u32::from(pos) - 1);
                    Some(&point)
                }
                _ => None,
            };
            tier.submit(
                id,
                Step {
                    tokens: span(),
                    from: Pos::at(pos),
                    logits_at_end: end == prompt.len(),
                    genes: base_genes(),
                    learns: None,
                },
            )?;
            tier.settle()?;
            if let Some(learns) = learns {
                tier.submit_branched(
                    Branch {
                        donor: id,
                        branch,
                        head,
                    },
                    Step {
                        tokens: span(),
                        from: Pos::at(pos),
                        logits_at_end: false,
                        genes: base_genes(),
                        learns: Some(learns),
                    },
                )?;
                assert_eq!(tier.holds(branch)?, 0, "the branch holds nothing after its step");
                assert_eq!(tier.holds(id)?, u32::try_from(end)?, "her own rows stay");
            }
            if pos == 0 {
                assert_eq!(tier.committed(id, &current)?, 1);
            }
            if pos == 8 {
                assert_eq!(
                    tier.committed(id, &current)?,
                    if label_middle { 2 } else { 1 }
                );
            }
        }
        let values = tier.logits_ith(-1);
        assert!(!values.is_empty() && values.iter().all(|v| v.is_finite()));
        Ok(values.to_vec())
    };
    let delta = |a: &[f32], b: &[f32]| {
        assert_eq!(a.len(), b.len());
        a.iter()
            .zip(b)
            .map(|(x, y)| (x - y).abs())
            .fold(0f32, f32::max)
    };
    let plain = run(false, 5e-3)?;
    let learned = run(true, 5e-3)?;
    let noise = delta(&plain, &run(false, 5e-3)?).max(delta(&learned, &run(true, 5e-3)?));
    let movement = delta(&plain, &learned);
    let tiny_plain = run(false, 1e-15)?;
    let tiny_learned = run(true, 1e-15)?;
    let graph = delta(&tiny_plain, &tiny_learned);
    eprintln!(
        "same graph tiny-rate: delta={graph} plain_rate_change={} labelled_rate_change={}",
        delta(&tiny_plain, &plain),
        delta(&tiny_learned, &learned)
    );
    eprintln!("next unlabelled row: max_abs={movement} repeat_max_abs={noise}");
    assert!(
        movement <= noise.max(graph),
        "the next served row depends on a private training step"
    );
    Ok(())
}
