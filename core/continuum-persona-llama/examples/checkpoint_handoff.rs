//! A mind's view-end checkpoint handed over by a stop with her blocks and taken back by a new core, on a
//! real model (CONTINUUM-ENGINE 4.15 and 4.16). Without it a hybrid mind restored with every token she held
//! could not rewind to her view's end, so her first turn after a restart re-prefilled her whole prompt (the
//! M5, 2026-11-27: Aiko shared 214,911 of 246,764 tokens with what she held and prefilled 1,019 s).
//!
//! The old core prefills her view, takes her checkpoint at its end, prefills the turn's tail and decodes,
//! parks her and hands over her checkpoint and her blocks. A new core restores her blocks, refuses her
//! checkpoint of another generation, takes it back of hers, rewinds her to it and prefills a NEW tail: only
//! the tail, never her view. A control mind that never stopped prefills her view and the new tail whole.
//! Every token she decodes after the rewind must equal the control's (next-token continuity), and the
//! prefill she paid after the restart is the tail's, not her view's.
//!
//! The second act proves #6791's exclusion on the same model: two places can hold ONE end — a settled front
//! where a view's end stands, a view's end aged onto her ladder — and named by their end alone they were one
//! file. View + Settled at her view's end and a Learned boundary + Rung at a later shared end go through an
//! actual stop and start here: every .ckp is named by its end AND its place, sealed extents cross digest-bound
//! to their slot (another place's seal does not verify them), every filename the manifest records is on disk,
//! all four headers come back at the positions they were taken — and she resumes with exactly the control's
//! tokens.
//!
//! The source-checkable half of this proof — the naming convention, the place numbers, exclusion through ONE owner —
//! lives in continuum_blocks::checkpoint (its tests) and engine preserve's tests: cargo test, no model. This binary
//! is the MODEL-DEPENDENT act (it runs on an M5 window; never a second full load elsewhere), and it names every file
//! through that same shared typed helper production uses — so it cannot stay green while production names differently
//! (Codex on #6794).
//!
//! cargo run --release -p continuum-persona-llama --features llama/metal,test-fixtures --example checkpoint_handoff -- <model.gguf> <view_tokens> <tail_tokens> <decode_tokens>

use std::path::Path;
use std::time::Instant;

use continuum_host::durable::Placing;
use continuum_blocks::checkpoint::{checkpoint_file_name, CheckpointSlot};
use continuum_blocks::slab::Place;
use continuum_persona_engine::persona::{Epoch, MindId, PersonaId};
use continuum_persona_engine::residency::{Direction, Execute, Tier};
use continuum_persona_llama::{base_genes, Blocks, KeptAt, KeptContent, KeptSeal, KeptTake, KvHome, Leaving, LiveFiles, RowsDigest, Seal, Step, Tokens, UnifiedTier};
use llama::{ContextParams, FlashAttn, Model, ModelParams, PersonaCheckpoint, Pos};

fn argmax(logits: &[f32]) -> i32 {
    let mut best = (0usize, f32::MIN);
    for (i, &v) in logits.iter().enumerate() {
        if v > best.1 {
            best = (i, v);
        }
    }
    best.0 as i32
}

fn arg(args: &[String], i: usize, what: &str) -> Result<usize, String> {
    args.get(i).ok_or(format!("missing {what}"))?.parse().map_err(|e| format!("{what}: {e}"))
}

/// A manifest row's one field: what it names, when it is missing or not a number.
fn field<T: std::str::FromStr>(text: Option<&str>, what: &str) -> Result<T, String>
where
    <T as std::str::FromStr>::Err: std::fmt::Display,
{
    text.ok_or(format!("a manifest row without {what}"))?.parse().map_err(|e| format!("{what}: {e}"))
}

/// A digest as 64 hex characters, and back — the manifest's record of an extent's proof.
fn hex_of(bytes: &[u8; 32]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn unhex(text: &str) -> Result<[u8; 32], String> {
    if text.len() != 64 {
        return Err(format!("a digest of {} hex characters is not 32 bytes", text.len()));
    }
    let mut out = [0u8; 32];
    for (i, pair) in text.as_bytes().chunks(2).enumerate() {
        let s = std::str::from_utf8(pair).map_err(|_| "a digest that is not hex")?;
        out[i] = u8::from_str_radix(s, 16).map_err(|e| format!("digest: {e}"))?;
    }
    Ok(out)
}

/// How many `.ckp` files a directory holds — the count two places sharing one name would collapse.
fn count_ckps(dir: &std::path::Path) -> Result<usize, String> {
    let held = std::fs::read_dir(dir).map_err(|e| e.to_string())?;
    Ok(held.filter_map(|entry| entry.ok()).filter(|entry| entry.path().extension().is_some_and(|ext| ext == "ckp")).count())
}

/// One place's header back from the file its end and place name it, at the position it was taken.
fn restore_place(blocks: &mut Blocks, into: &mut PersonaCheckpoint, dir: &std::path::Path, file: String, generation: u64, end: u32) -> Result<(), String> {
    blocks.restore_checkpoint(into, &dir.join(file), generation).map_err(|e| e.to_string())?;
    if into.pos() != Some(end) {
        return Err(format!("a place restored holding through {:?}, it was taken at {end}", into.pos()));
    }
    Ok(())
}

/// The most tokens one step submits: the context's batch.
const BATCH: usize = 2048;

/// Where her decode stands: the next position and her last sampled token.
#[derive(Clone, Copy)]
struct Cursor {
    pos: Pos,
    last: i32,
}

/// Prefill `tokens` for a bound mind from `at`.
fn prefill(tier: &mut UnifiedTier<'_, '_>, mind: MindId, tokens: &[i32], at: Cursor) -> Result<Cursor, String> {
    let Cursor { mut pos, mut last } = at;
    for chunk in tokens.chunks(BATCH) {
        tier.submit(mind, Step { tokens: Tokens::copied(chunk), from: pos, logits_at_end: true, genes: base_genes(), learns: None }).map_err(|e| e.to_string())?;
        tier.settle().map_err(|e| e.to_string())?;
        pos = pos.advanced(chunk.len()).map_err(|e| e.to_string())?;
        last = argmax(tier.logits_ith(chunk.len() as i32 - 1));
    }
    Ok(Cursor { pos, last })
}

/// Decode `n` greedy tokens for a bound mind from `at`.
fn decode(tier: &mut UnifiedTier<'_, '_>, mind: MindId, n: usize, at: Cursor) -> Result<Vec<i32>, String> {
    let Cursor { mut pos, mut last } = at;
    let mut out = Vec::with_capacity(n);
    for _ in 0..n {
        tier.submit(mind, Step { tokens: Tokens::One(last), from: pos, logits_at_end: true, genes: base_genes(), learns: None }).map_err(|e| e.to_string())?;
        tier.settle().map_err(|e| e.to_string())?;
        pos = pos.advanced(1).map_err(|e| e.to_string())?;
        last = argmax(tier.logits_ith(0));
        out.push(last);
    }
    Ok(out)
}

fn main() -> Result<(), String> {
    run().inspect_err(|why| eprintln!("checkpoint_handoff: refused: {why}"))
}

fn run() -> Result<(), String> {
    let args: Vec<String> = std::env::args().collect();
    let model_path = args.get(1).ok_or("usage: checkpoint_handoff <model.gguf> <view_tokens> <tail_tokens> <decode_tokens>")?;
    let (view_tokens, tail_tokens, decode_tokens) = (arg(&args, 2, "view_tokens")?, arg(&args, 3, "tail_tokens")?, arg(&args, 4, "decode_tokens")?);
    llama::backend_init();
    let model = Model::load(model_path, ModelParams::all_layers(llama::Purpose::Serves))?;
    let window = (view_tokens + 2 * tail_tokens + 2 * decode_tokens + 64) as u32;
    let params = || ContextParams { n_ctx: window, n_batch: BATCH as u32, n_ubatch: BATCH as u32, n_seq_max: 1, flash_attn: FlashAttn::Enabled, ..ContextParams::default() };
    let tokens_of = |text: &str, n: usize, bos: bool| -> Result<Vec<i32>, String> {
        let mut tokens = model.tokenize(&text.repeat(n / 8 + 1), bos, false)?;
        tokens.truncate(n);
        Ok(tokens)
    };
    let view = tokens_of("She keeps her own notes, and picks up exactly where she left off. ", view_tokens, true)?;
    let (old_tail, new_tail) = (tokens_of("The clock reads nine and the ask is the build. ", tail_tokens, false)?, tokens_of("Now it is ten, and the review came back green. ", tail_tokens, false)?);
    let start = Cursor { pos: Pos::ZERO, last: 0 };

    let root = tempfile::tempdir().map_err(|e| e.to_string())?;
    let (live, preserved) = (root.path().join("live"), root.path().join("preserved"));
    std::fs::create_dir_all(&preserved).map_err(|e| e.to_string())?;

    // the control: one mind, never stopped, her view and the new tail prefilled whole
    let control = {
        let mut ctx = model.new_context(params())?;
        let (home, _) = continuum_blocks::Instance::join(&root.path().join("control"), "control").map_err(|e| e.to_string())?;
        let mut tier = UnifiedTier::new(&mut ctx, KvHome::Mapped(LiveFiles::over(home, std::sync::Arc::new(continuum_blocks::fixtures::Pages(continuum_blocks::TierKind::Ram))).map_err(|e| e.to_string())?));
        let mind = MindId { persona: PersonaId(uuid::Uuid::new_v4()), epoch: Epoch(1) };
        let mut blocks = tier.blocks_for(mind).map_err(|e| e.to_string())?;
        tier.begin(mind, &mut blocks, Direction::In).map_err(|e| e.to_string())?;
        let at = prefill(&mut tier, mind, &view, start)?;
        let at = prefill(&mut tier, mind, &new_tail, at)?;
        decode(&mut tier, mind, decode_tokens, at)?
    };

    // the old core: her view, her checkpoint at its end, the old tail and a decode; then her hand-over
    let her = MindId { persona: PersonaId(uuid::Uuid::new_v4()), epoch: Epoch(1) };
    let (record, kv, checkpoint_file, generation) = (preserved.join("her.cpb"), preserved.join("her.kv"), preserved.join("her.ckp"), 0x5107_u64);
    let (in_kv, view_end) = {
        let mut ctx = model.new_context(params())?;
        let (home, _) = continuum_blocks::Instance::join(&live, "old").map_err(|e| e.to_string())?;
        let mut tier = UnifiedTier::new(&mut ctx, KvHome::Mapped(LiveFiles::over(home, std::sync::Arc::new(continuum_blocks::fixtures::Pages(continuum_blocks::TierKind::Ram))).map_err(|e| e.to_string())?));
        let mut blocks: Blocks = tier.blocks_for(her).map_err(|e| e.to_string())?;
        let mut checkpoint = PersonaCheckpoint::new().ok_or("no memory for a checkpoint")?;
        tier.begin(her, &mut blocks, Direction::In).map_err(|e| e.to_string())?;
        let at = prefill(&mut tier, her, &view, start)?;
        let view_end = tier.checkpoint(her, &mut checkpoint).map_err(|e| e.to_string())?;
        let at = prefill(&mut tier, her, &old_tail, at)?;
        decode(&mut tier, her, decode_tokens, at)?;
        tier.begin(her, &mut blocks, Direction::Out).map_err(|e| e.to_string())?;
        let mut placing = Placing::in_dir(&preserved).map_err(|e| e.to_string())?;
        blocks.hand_over_checkpoint(&checkpoint, Path::new("her.ckp"), generation, &mut placing).map_err(|e| e.to_string())?;
        placing.fence().map_err(|e| e.to_string())?;
        let in_kv = blocks.hand_over(&record, &kv, generation).map_err(|e| e.to_string())?.kv.is_some();
        (in_kv, view_end)
    }; // the old core ends
    if view_end as usize + 1 != view.len() {
        return Err(format!("her checkpoint holds through position {view_end}, her view ends at {}", view.len()));
    }
    let kv = in_kv.then_some(kv);

    // the new core: her blocks back, then her checkpoint of this generation only
    let mut ctx = model.new_context(params())?;
    let (home, _) = continuum_blocks::Instance::join(&live, "new").map_err(|e| e.to_string())?;
    let mut tier = UnifiedTier::new(&mut ctx, KvHome::Mapped(LiveFiles::over(home, std::sync::Arc::new(continuum_blocks::fixtures::Pages(continuum_blocks::TierKind::Ram))).map_err(|e| e.to_string())?));
    let mut blocks = tier.restore(her, &record, kv.as_deref(), generation).map_err(|e| e.to_string())?;
    let mut checkpoint = PersonaCheckpoint::new().ok_or("no memory for a checkpoint")?;
    if blocks.restore_checkpoint(&mut checkpoint, &checkpoint_file, generation + 1).is_ok() || checkpoint.pos().is_some() {
        return Err("a checkpoint of another generation was taken, or left one taken".into());
    }
    let t = Instant::now();
    blocks.restore_checkpoint(&mut checkpoint, &checkpoint_file, generation).map_err(|e| e.to_string())?;
    if checkpoint.pos() != Some(view_end) {
        return Err(format!("her restored checkpoint holds through {:?}, it was taken at {view_end}", checkpoint.pos()));
    }
    tier.begin(her, &mut blocks, Direction::In).map_err(|e| e.to_string())?;
    tier.rewind(her, &checkpoint).map_err(|e| e.to_string())?;
    let restored_at = Cursor { pos: Pos::ZERO.advanced(view.len()).map_err(|e| e.to_string())?, last: 0 };
    let at = prefill(&mut tier, her, &new_tail, restored_at)?;
    let after = decode(&mut tier, her, decode_tokens, at)?;
    let resumed_ms = t.elapsed().as_secs_f64() * 1e3;
    if after != control {
        let differs = after.iter().zip(&control).position(|(a, b)| a != b);
        return Err(format!("next-token continuity broken after the rewind: first difference at token {differs:?}"));
    }
    println!(
        "checkpoint_handoff: view={} tail={} decode={decode_tokens} | checkpoint {:.1} KB | after the restart she prefilled {} tokens (the tail), not {} | resumed in {resumed_ms:.1} ms | {} tokens equal the control's; another generation refused",
        view.len(),
        new_tail.len(),
        std::fs::metadata(&checkpoint_file).map(|m| m.len()).unwrap_or(0) as f64 / 1e3, // unwrap_or: a file not there reports 0 bytes
        new_tail.len(),
        view.len() + new_tail.len(),
        after.len()
    );

    // ── Second act: two places hold one end (#6791) ────────────────────────────────────────────────
    // A stop hands over every checkpoint she keeps, each with its place and body moved out of her ladder — and
    // two of those places can hold the SAME end (a settled front where a view's end stands; a view's end aged
    // onto her ladder). Named by their end alone they were one file: the second hand-over replaced the first's
    // header, and a sealed point's companion then named only one of the two places. Both pairs the request
    // named go through an actual stop and start here — View + Settled at her view's end E, a Learned boundary
    // + Rung at a later shared end F.

    let ladder = MindId { persona: PersonaId(uuid::Uuid::new_v4()), epoch: Epoch(1) };
    let (gen2, basis) = (0x5ace_u64, "gene:ladder-example"); // this stop's generation; the value her seals bind
    // The places as the engine issues them: continuum_blocks::checkpoint's CheckpointSlot, the SAME type production
    // names files with — no mirror of the numbers here to drift from it (Codex on #6794). Their values are pinned in
    // that crate's tests.
    let ladder_dir = preserved.join("ladder");
    std::fs::create_dir_all(&ladder_dir).map_err(|e| e.to_string())?;
    let (ladder_record, ladder_kv) = (preserved.join("ladder.cpb"), preserved.join("ladder.kv"));
    // The name #6791 issued — through the ONE typed helper production names by (continuum_blocks::checkpoint):
    // her persona, this stop's generation, the end a place holds, and the place itself. Removing the slot from that
    // format collapses these files and fails this act's four-file count, exactly as Codex on #6794 asked to see proven.
    let ckp_name = |end: u32, slot: CheckpointSlot| checkpoint_file_name(ladder.persona.0, gen2, end as usize, slot);

    // The old core: her view and the View place's take at its end E; past E a tail and a decode so what lies
    // below is real work; back to E for the Settled place's sealed take of the SAME end; forward again to F,
    // where a Learned boundary and a Rung share one end. One stop hands all four over.
    let (e_end, f_end, crossed, header_only, in_kv2, old_way) = {
        let mut ctx = model.new_context(params())?;
        let (home, _) = continuum_blocks::Instance::join(&live, "ladder-old").map_err(|e| e.to_string())?;
        let mut tier = UnifiedTier::new(&mut ctx, KvHome::Mapped(LiveFiles::over(home, std::sync::Arc::new(continuum_blocks::fixtures::Pages(continuum_blocks::TierKind::Ram))).map_err(|e| e.to_string())?));
        let mut blocks: Blocks = tier.blocks_for(ladder).map_err(|e| e.to_string())?;
        let mut cp_view = PersonaCheckpoint::new().ok_or("no memory for a checkpoint")?;
        let mut cp_settled = PersonaCheckpoint::new().ok_or("no memory for a checkpoint")?;
        let mut cp_learned = PersonaCheckpoint::new().ok_or("no memory for a checkpoint")?;
        let mut cp_rung = PersonaCheckpoint::new().ok_or("no memory for a checkpoint")?;
        tier.begin(ladder, &mut blocks, Direction::In).map_err(|e| e.to_string())?;
        // Her view, and the View place's ordinary take at its end — exactly as the first act takes hers.
        let at = prefill(&mut tier, ladder, &view, start)?;
        let e_end = tier.checkpoint(ladder, &mut cp_view).map_err(|e| e.to_string())?;
        if e_end as usize + 1 != view.len() {
            return Err(format!("the View place holds through position {e_end}, her view ends at {}", view.len()));
        }
        // Past E: the old tail and a decode. Her sequence has now decoded something, which is what makes the
        // takes below seal real rows rather than headers of nothing.
        let at = prefill(&mut tier, ladder, &old_tail, at)?;
        decode(&mut tier, ladder, decode_tokens.max(1), at)?;
        // Back to E, where the Settled place takes the same end again — sealed into her slab this time.
        tier.rewind(ladder, &cp_view).map_err(|e| e.to_string())?;
        let (settled_end, settled_take) = tier.checkpoint_into(ladder, &mut cp_settled, &mut blocks).map_err(|e| e.to_string())?;
        if settled_end != e_end {
            return Err(format!("the Settled place holds through {settled_end}, the View place through {e_end}: one end was expected"));
        }
        // Forward again to a second shared end F: the same tail and one decoded token, then the Learned
        // boundary's ordinary take and the Rung's sealed take at that one end.
        let at_e = Cursor { pos: Pos::ZERO.advanced(e_end as usize + 1).map_err(|e| e.to_string())?, last: 0 };
        let at = prefill(&mut tier, ladder, &old_tail, at_e)?;
        decode(&mut tier, ladder, 1, at)?;
        let f_end = tier.checkpoint(ladder, &mut cp_learned).map_err(|e| e.to_string())?;
        let (rung_end, rung_take) = tier.checkpoint_into(ladder, &mut cp_rung, &mut blocks).map_err(|e| e.to_string())?;
        if rung_end != f_end {
            return Err(format!("the Rung holds through {rung_end}, the Learned boundary through {f_end}: one end was expected"));
        }

        tier.begin(ladder, &mut blocks, Direction::Out).map_err(|e| e.to_string())?;
        // What the old convention did with a shared end, written for the record: named by it alone, both places
        // of E were one file. Whichever way the second write goes — replaced or refused — one name held two
        // places, and this act's four files are what replaces that.
        let scratch = root.path().join("end-only");
        std::fs::create_dir_all(&scratch).map_err(|e| e.to_string())?;
        let end_only = format!("{}.{:016x}.{e_end}.ckp", ladder.persona.0, gen2);
        let end_only = Path::new(end_only.as_str());
        let mut placing = Placing::in_dir(&scratch).map_err(|e| e.to_string())?;
        blocks.hand_over_checkpoint(&cp_view, end_only, gen2, &mut placing).map_err(|e| e.to_string())?;
        let replaced = blocks.hand_over_checkpoint(&cp_settled, end_only, gen2, &mut placing).is_ok();
        placing.fence().map_err(|e| e.to_string())?;
        if count_ckps(&scratch)? != 1 {
            return Err("two writes under one end-only name left more than one file: the old harm is no longer demonstrable here".into());
        }
        let old_way = if replaced { "the second write replaced the first's file" } else { "the second write was refused over it" };

        // The four places of this stop, each named by its end AND its place. A sealed place's header crosses
        // first; only then does its extent follow in the one hand_over_kept below — a header that would not
        // write leaves its extent to drop with this arm, and no pair is interrupted.
        let mut leaving = Vec::new();
        let mut header_only = 0usize;
        let mut placing = Placing::in_dir(&ladder_dir).map_err(|e| e.to_string())?;
        // The two places taken the ordinary way (no take into her slab) hold their own rows: each crosses as its
        // .ckp whole. As merged this loop held only the two sealed places, so two of the four files were never
        // written and the count below refused the act on a model.
        for (cp, take, end, slot) in [
            (&cp_view, None, e_end, CheckpointSlot::View),
            (&cp_settled, Some(settled_take), e_end, CheckpointSlot::Settled),
            (&cp_learned, None, f_end, CheckpointSlot::Learned),
            (&cp_rung, Some(rung_take), f_end, CheckpointSlot::Rung),
        ] {
            let sealed = match take {
                Some(KeptTake::Rows(rows)) => Some((rows, cp.header().ok_or("a sealed place without a header")?)),
                // A sequence that decoded nothing holds no rows (her point is a header rewinding from zero
                // bytes); a model with no recurrent rows takes ordinarily. Either way the place crosses as its
                // .ckp alone — said in the result rather than passed off as a sealed extent.
                Some(KeptTake::Stateless | KeptTake::Ordinary) => {
                    header_only += 1;
                    None
                }
                None => None,
            };
            blocks.hand_over_checkpoint(cp, Path::new(&ckp_name(end, slot)), gen2, &mut placing).map_err(|e| e.to_string())?;
            if let Some((rows, header)) = sealed {
                leaving.push(Leaving { seal: Seal { generation: gen2, mind: ladder, slot: slot.index(), end: u64::from(end), basis, header }, rows, content: KeptContent::Fresh });
            }
        }
        // Every surrendered extent goes in one call, as a stop's does; each point ends kept or lost by name.
        // This proof needs every place to have crossed: a loss is refused here, never silent.
        placing.fence().map_err(|e| e.to_string())?;
        let handed = blocks.hand_over_kept(leaving, &ladder_dir, gen2);
        if !handed.lost.is_empty() {
            return Err(format!("a place of the shared ends did not cross the stop: {}", handed.lost.iter().map(|lost| lost.why.to_string()).collect::<Vec<_>>().join("; ")));
        }
        let crossed = handed.kept.len();
        // Codex on #6794: every sealed place ends kept-as-extent or header-only — a sum short of two is a silent loss.
        if crossed + header_only != 2 {
            return Err(format!("{crossed} extents crossed and {header_only} held no rows: the two sealed places were not fully accounted for"));
        }
        // The manifest the stop would publish: every crossed extent with the file its end and place name — a
        // round trip through disk skips no filename here.
        let mut manifest = String::new();
        for at in &handed.kept {
            let place = CheckpointSlot::from_index(at.slot).ok_or(format!("a kept point names place {}, which is not one of ours", at.slot))?;
            let KeptSeal::Rows { rows, outer } = at.seal else { return Err("a hand-over sealed a point in the first layout".to_owned()) };
            manifest.push_str(&format!("{} {} {} {} {} {} {} {} {}\n", at.slot, at.end, ckp_name(at.end as u32, place), at.slab, at.slab_bytes, at.place.at, at.place.len, hex_of(rows.bytes()), hex_of(&outer)));
        }
        continuum_host::durable::write_replace(&ladder_dir.join("manifest.txt"), manifest.as_bytes()).map_err(|e| e.to_string())?;
        let in_kv2 = blocks.hand_over(&ladder_record, &ladder_kv, gen2).map_err(|e| e.to_string())?.kv.is_some();
        (e_end, f_end, crossed, header_only, in_kv2, old_way)
    }; // the old ladder core ends
    let ladder_in_kv = in_kv2.then_some(ladder_kv);

    // The new core: her blocks back, every header from the file its end and place names it, the manifest's
    // extents taken back under their own seals — and she resumes with exactly the control's tokens.
    let mut ctx = model.new_context(params())?;
    let (home, _) = continuum_blocks::Instance::join(&live, "ladder-new").map_err(|e| e.to_string())?;
    let mut tier = UnifiedTier::new(&mut ctx, KvHome::Mapped(LiveFiles::over(home, std::sync::Arc::new(continuum_blocks::fixtures::Pages(continuum_blocks::TierKind::Ram))).map_err(|e| e.to_string())?));
    let mut blocks = tier.restore(ladder, &ladder_record, ladder_in_kv.as_deref(), gen2).map_err(|e| e.to_string())?;
    // Four places at two shared ends: four files on disk, and no two of them one file.
    let on_disk = count_ckps(&ladder_dir)?;
    if on_disk != 4 {
        return Err(format!("{on_disk} .ckp files for four places — two places shared a file"));
    }
    // Every header back at the position it was taken.
    let mut cp_view2 = PersonaCheckpoint::new().ok_or("no memory for a checkpoint")?;
    let mut cp_settled2 = PersonaCheckpoint::new().ok_or("no memory for a checkpoint")?;
    let mut cp_learned2 = PersonaCheckpoint::new().ok_or("no memory for a checkpoint")?;
    let mut cp_rung2 = PersonaCheckpoint::new().ok_or("no memory for a checkpoint")?;
    restore_place(&mut blocks, &mut cp_view2, &ladder_dir, ckp_name(e_end, CheckpointSlot::View), gen2, e_end)?;
    restore_place(&mut blocks, &mut cp_settled2, &ladder_dir, ckp_name(e_end, CheckpointSlot::Settled), gen2, e_end)?;
    restore_place(&mut blocks, &mut cp_learned2, &ladder_dir, ckp_name(f_end, CheckpointSlot::Learned), gen2, f_end)?;
    restore_place(&mut blocks, &mut cp_rung2, &ladder_dir, ckp_name(f_end, CheckpointSlot::Rung), gen2, f_end)?;

    // The manifest back off disk: every crossed extent with the filename its record names, each name checked to
    // be the one its end and place issue — and present.
    let text = std::fs::read_to_string(ladder_dir.join("manifest.txt")).map_err(|e| e.to_string())?;
    let mut kept_ats: Vec<KeptAt> = Vec::new();
    for (n, line) in text.lines().enumerate() {
        let mut fields = line.split_whitespace();
        let (slot, end) = (field(fields.next(), "slot")?, field(fields.next(), "end")?);
        let file = fields.next().ok_or(format!("manifest row {}: no filename", n + 1))?.to_owned();
        let place = CheckpointSlot::from_index(slot).ok_or(format!("manifest row {} names place {}, which is not one of ours", n + 1, slot))?;
        if file != ckp_name(end as u32, place) {
            return Err(format!("manifest row {} names {file}, which is not the name end {end} place {slot} issues", n + 1));
        }
        if !ladder_dir.join(&file).exists() {
            return Err(format!("manifest row {} names {file}, which is not on disk", n + 1));
        }
        // read in the order the row was written: where the rows lie, then the two digests (the digest was read
        // fourth and written eighth before this, so a row with an extent never parsed)
        let (slab, slab_bytes) = (field(fields.next(), "slab")?, field(fields.next(), "slab_bytes")?);
        let place = Place { at: field(fields.next(), "place.at")?, len: field(fields.next(), "place.len")? };
        let (rows_text, outer_text): (String, String) = (field(fields.next(), "rows digest")?, field(fields.next(), "outer digest")?);
        kept_ats.push(KeptAt { slot, end, slab, slab_bytes, place, seal: KeptSeal::Rows { rows: RowsDigest::recorded(unhex(&rows_text)?), outer: unhex(&outer_text)? } });
    }

    // The extents back into a fresh stream of her own, each verified under the seal its place was handed over
    // with — and refused under any other place's seal, because the digest carries the place.
    let taken = blocks.restore_kept(&kept_ats, &ladder_dir, gen2);
    if !taken.lost.is_empty() {
        return Err(format!("the start could not take back extents a stop handed over: {}", taken.lost.iter().map(|lost| lost.why.to_string()).collect::<Vec<_>>().join("; ")));
    }
    if taken.points.len() != crossed {
        return Err(format!("{} of {} handed-over extents came back", taken.points.len(), crossed));
    }
    // Codex on #6794: the refusal below is claimed only when a negative check actually ran — with every extent
    // header-only (crossed == 0) none did, and this line must not speak for it.
    let mut seal_refused_checked = false;
    for restored in &taken.points {
        let header = match CheckpointSlot::from_index(restored.at.slot) {
            Some(CheckpointSlot::Settled) => cp_settled2.header().ok_or("a restored place without a header")?,
            Some(CheckpointSlot::Rung) => cp_rung2.header().ok_or("a restored place without a header")?,
            _ => return Err(format!("an extent crossed for slot {}, a place this act never sealed", restored.at.slot)),
        };
        let own = Seal { generation: gen2, mind: ladder, slot: restored.at.slot, end: restored.at.end, basis, header };
        // the record is whole under its own place's seal, and the bytes are the ones it names
        let proved = restored.claim(&own).is_some_and(|claimed| KeptContent::Claimed(claimed).proved_by(&restored.rows));
        if !proved {
            return Err(format!("the rows of slot {} at end {} do not verify under the seal their place was handed over with", restored.at.slot, restored.at.end));
        }
        let elsewhere = Seal { generation: gen2, mind: ladder, slot: restored.at.slot.saturating_add(1), end: restored.at.end, basis, header };
        if restored.claim(&elsewhere).is_some() {
            return Err(format!("the rows of slot {} verified under another place's seal — the digest does not carry the place", restored.at.slot));
        }
        seal_refused_checked = true; // the negative check ran for this extent, and the other place's seal did NOT verify it
    }

    // She resumes from her restored View@E exactly as the control does: the tail, never her view.
    tier.begin(ladder, &mut blocks, Direction::In).map_err(|e| e.to_string())?;
    tier.rewind(ladder, &cp_view2).map_err(|e| e.to_string())?;
    let at = prefill(&mut tier, ladder, &new_tail, Cursor { pos: Pos::ZERO.advanced(e_end as usize + 1).map_err(|e| e.to_string())?, last: 0 })?;
    let after2 = decode(&mut tier, ladder, decode_tokens, at)?;
    if after2 != control {
        let differs = after2.iter().zip(&control).position(|(a, b)| a != b);
        return Err(format!("next-token continuity broken in the two-places act: first difference at token {differs:?}"));
    }
    let refused_clause = if seal_refused_checked { ", another place's seal was tried and refused" } else { "" };
    println!(
        "checkpoint_handoff[two-places]: View+Settled share end {e_end}, Learned+Rung share end {f_end} | {} .ckp files named by end and place through the production helper (under the old naming each shared end was one file: {old_way}), {} sealed extent(s) crossed digest-bound to their slot{} | all four headers restored where they were taken{refused_clause}, and she resumed with {} tokens equal the control's",
        on_disk,
        crossed,
        if header_only > 0 { format!(" ({header_only} of them held no recurrent rows and crossed as headers alone)") } else { String::new() },
        after2.len()
    );
    Ok(())
}