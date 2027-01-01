//! S5's validator (CONTINUUM-ENGINE §6, "Shared prefixes across minds"): every captured call of every persona,
//! rendered and tokenized exactly as serving does, attached in the order they were submitted to one
//! [`SharedBlocks`] index. It reports what the index would have given each act: the blocks her own previous strand
//! held (reuse she has today), the blocks only another mind held (what sharing adds), and the cells held once
//! against each mind's apart.
//!
//! `cargo run -p continuum-capture --features test-fixtures --example shared_prefix -- --model <gguf>
//!     [--block 16,64,256] [--prefill-tok-s <r>] [--since-ms <ms>] [--until-ms <ms>] [--dump-newest <dir>] <fixtures dir> [<persona>...]`
//!
//! The fixtures dir holds `prompt-captures/<persona>/`; with no persona named, every persona there is replayed.
//! The model loads its vocabulary and chat template only: no weights, no GPU, so it runs beside a live core.
//!
//! Two things a capture does not hold, and how they are taken: the turn's think term (thinking is rendered on,
//! the default every resident turn takes unless a zero budget was stated) and her genes (one basis for every
//! mind: today's residents serve on the base weights; once genes apply at serving, the basis must carry them and
//! minds under different genes share nothing).

use std::collections::BTreeMap;
use std::error::Error;
use std::num::{NonZeroU32, NonZeroUsize};
use std::path::{Path, PathBuf};

use continuum_capture::call_playback::Playback;
use continuum_engine::inference::llamacpp_adapter::thinking_request;
use continuum_persona_engine::persona::{Epoch, MindId, PersonaId};
use continuum_persona_engine::residency::{Basis, Chain, SharedBlocks};
use uuid::Uuid;

/// One captured call: when it was submitted, whose it was, and the tokens serving prefilled for it.
struct Act {
    started_ms: u64,
    persona: Uuid,
    tokens: Vec<i32>,
    /// Her lesson from this call, framed and rendered as learning does: the context tokens it shares with
    /// the prompt she was served, out of the context it holds. `None` for a call with no reply to learn.
    lesson: Option<Result<LessonAgreement, String>>,
}

/// How far a teacher-of-self lesson's context agrees with the strand she was served.
#[derive(Debug, Clone, Copy)]
struct LessonAgreement {
    shared: usize,
    context: usize,
}

/// Each persona's newest prompt, as text: where two minds' strands part is what decides how much they can share.
type Newest = BTreeMap<Uuid, (u64, String)>;

struct Args {
    model: PathBuf,
    blocks: Vec<NonZeroU32>,
    prefill_tok_s: Option<f64>,
    since_ms: Option<u64>,
    until_ms: Option<u64>,
    fixtures: PathBuf,
    personas: Vec<Uuid>,
    /// Where to write each persona's newest prompt as `<persona>.txt`, to read where minds part.
    dump: Option<PathBuf>,
}

fn args() -> Result<Args, Box<dyn Error>> {
    let mut model = None;
    let mut blocks = vec![];
    let mut prefill_tok_s = None;
    let mut since_ms = None;
    let mut until_ms = None;
    let mut dump = None;
    let mut positional = vec![];
    let mut it = std::env::args().skip(1);
    while let Some(arg) = it.next() {
        let mut value = || it.next().ok_or_else(|| format!("{arg} takes a value"));
        match arg.as_str() {
            "--model" => model = Some(PathBuf::from(value()?)),
            "--block" => {
                for size in value()?.split(',') {
                    blocks.push(NonZeroU32::new(size.parse()?).ok_or("a block holds at least one token")?);
                }
            }
            "--prefill-tok-s" => prefill_tok_s = Some(value()?.parse()?),
            "--since-ms" => since_ms = Some(value()?.parse()?),
            "--until-ms" => until_ms = Some(value()?.parse()?),
            "--dump-newest" => dump = Some(PathBuf::from(value()?)),
            "--acts" => {}
            _ => positional.push(arg),
        }
    }
    if blocks.is_empty() {
        blocks = [16, 64, 256].into_iter().filter_map(NonZeroU32::new).collect();
    }
    let mut positional = positional.into_iter();
    let fixtures = PathBuf::from(positional.next().ok_or("name the fixtures dir")?);
    let mut personas = positional.map(|p| Uuid::parse_str(&p)).collect::<Result<Vec<_>, _>>()?;
    if personas.is_empty() {
        personas = captured_personas(&fixtures.join("prompt-captures"))?;
    }
    Ok(Args { model: model.ok_or("--model <gguf> is required")?, blocks, prefill_tok_s, since_ms, until_ms, fixtures, personas, dump })
}

/// Every persona directory holding a binary capture log.
fn captured_personas(dir: &Path) -> Result<Vec<Uuid>, Box<dyn Error>> {
    let mut personas = vec![];
    for entry in std::fs::read_dir(dir)? {
        let path = entry?.path();
        let Some(id) = path.file_name().and_then(|name| name.to_str()).and_then(|name| Uuid::parse_str(name).ok()) else { continue };
        let logged = std::fs::read_dir(&path)?.filter_map(Result::ok).any(|file| file.path().extension().is_some_and(|ext| ext == "index"));
        if path.is_dir() && logged {
            personas.push(id);
        }
    }
    personas.sort();
    Ok(personas)
}

fn main() -> Result<(), Box<dyn Error>> {
    let args = args()?;
    let model = llama::Model::load_vocab(&args.model)?;
    let templates = llama::ChatTemplates::new(&model, None)?;
    let template = model.chat_template().ok_or("the model carries no chat template")?;
    let name = args.model.file_name().and_then(|name| name.to_str()).ok_or("the model path has no file name")?;
    let basis = Basis::of(&[name.as_bytes(), template.as_bytes()]);

    let page = NonZeroUsize::new(256).ok_or("a page holds a call")?;
    let mut acts = vec![];
    let mut newest = Newest::new();
    let mut parting: Option<String> = None;
    for persona in &args.personas {
        let playback = Playback::at(&args.fixtures, *persona);
        let (mut taken, mut refused) = (0usize, 0usize);
        let mut position: Option<String> = None;
        loop {
            let listed = match playback.page(position.as_deref(), false, page) {
                Ok(listed) => listed,
                Err(error) => {
                    eprintln!("persona {persona}: its log is not a call log ({error}); skipped");
                    break;
                }
            };
            for header in &listed.entries {
                let in_window = args.since_ms.is_none_or(|since| header.started_at_ms >= since) && args.until_ms.is_none_or(|until| header.started_at_ms < until);
                if !in_window {
                    continue;
                }
                let Ok(call) = playback.call(&header.cursor) else {
                    refused += 1;
                    continue;
                };
                let rendered = thinking_request(&call.request, true)
                    .map_err(|e| e.to_string())
                    .and_then(|body| templates.render(&body.to_string(), llama::ReasoningFormat::Auto).map_err(|e| e.to_string()))
                    .and_then(|render| Ok((model.tokenize(render.prompt(), true, true)?, render.prompt().to_owned())));
                match rendered {
                    Ok((tokens, prompt)) => {
                        let lesson = call.response.clone().map(|response| lesson_agreement(&call.request, response, &header.cursor, &tokens, &templates, &model, &mut parting));
                        if newest.get(persona).is_none_or(|(at, _)| *at < header.started_at_ms) {
                            newest.insert(*persona, (header.started_at_ms, prompt));
                        }
                        taken += 1;
                        acts.push(Act { started_ms: header.started_at_ms, persona: *persona, tokens, lesson });
                    }
                    Err(_) => refused += 1,
                }
            }
            match listed.older {
                Some(older) if !listed.entries.is_empty() => position = Some(older),
                _ => break,
            }
        }
        eprintln!("persona {persona}: {taken} calls rendered, {refused} refused (not whole or not renderable)");
    }
    acts.sort_by_key(|act| act.started_ms);
    let (Some(first), Some(last)) = (acts.first(), acts.last()) else { return Err("no captured call in the window".into()) };
    println!("{} calls from {} personas, {} .. {} ms ({:.1} h)", acts.len(), args.personas.len(), first.started_ms, last.started_ms, (last.started_ms - first.started_ms) as f64 / 3.6e6);
    if std::env::args().any(|arg| arg == "--acts") {
        own_streams(&acts);
    }

    for block in &args.blocks {
        replay(&acts, basis, *block, args.prefill_tok_s);
    }
    partings(&newest, &model)?;
    lessons(&acts, parting.as_deref());
    if let Some(dir) = &args.dump {
        for (persona, (_, prompt)) in &newest {
            std::fs::write(dir.join(format!("{persona}.txt")), prompt)?;
        }
    }
    Ok(())
}

/// For each pair of personas, how far their newest prompts agree (characters and tokens) and the text where they
/// part: the head every mind could hold once ends there.
fn partings(newest: &Newest, model: &llama::Model) -> Result<(), Box<dyn Error>> {
    let prompts: Vec<(&Uuid, &String)> = newest.iter().map(|(persona, (_, prompt))| (persona, prompt)).collect();
    for (i, (a, first)) in prompts.iter().enumerate() {
        for (b, second) in &prompts[i + 1..] {
            let agree = first.char_indices().zip(second.chars()).take_while(|((_, x), y)| x == y).last().map_or(0, |((at, c), _)| at + c.len_utf8());
            let head_tokens = model.tokenize(&first[..agree], true, true)?.len();
            let excerpt = |text: &str| text[agree..].chars().take(90).collect::<String>().replace('\n', "⏎");
            println!("PARTING {a} | {b}: agree {agree} chars ({head_tokens} tok) of {} / {}", first.len(), second.len());
            println!("    {a}: …{}", excerpt(first));
            println!("    {b}: …{}", excerpt(second));
        }
    }
    Ok(())
}

#[derive(Default)]
struct Totals {
    acts: usize,
    prompt: usize,
    own: usize,
    shared: usize,
}

/// Each act against her own recent calls, whatever stream they were on: the longest token prefix any of her last
/// `RECENT` calls shares with it. A stream that starts cold today (a new room) could take that much from a stream
/// of hers that holds it (S5 build order item 3). Counts only.
fn own_streams(acts: &[Act]) {
    const RECENT: usize = 24;
    let common = |a: &[i32], b: &[i32]| a.iter().zip(b).take_while(|(x, y)| x == y).count();
    let mut seen: BTreeMap<Uuid, Vec<&Act>> = BTreeMap::new();
    for act in acts {
        let hers = seen.entry(act.persona).or_default();
        let previous = hers.last().map(|last| common(&last.tokens, &act.tokens));
        let best = hers.iter().rev().take(RECENT).map(|earlier| common(&earlier.tokens, &act.tokens)).max();
        println!("ACT {} {} prompt {} tok, shares {:?} with her previous call, {:?} with the best of her last {RECENT}", act.started_ms, act.persona, act.tokens.len(), previous, best);
        hers.push(act);
    }
}

fn replay(acts: &[Act], basis: Basis, block: NonZeroU32, prefill_tok_s: Option<f64>) {
    let mut index = SharedBlocks::default();
    let mut all = Totals::default();
    let mut by_persona: BTreeMap<Uuid, Totals> = BTreeMap::new();
    let (mut peak_held, mut peak_named) = (0usize, 0usize);
    let tokens = block.get() as usize;
    for act in acts {
        let mind = MindId { persona: PersonaId(act.persona), epoch: Epoch(1) };
        let attached = index.attach(mind, Chain::of(basis, &act.tokens, block));
        for totals in [&mut all, by_persona.entry(act.persona).or_default()] {
            totals.acts += 1;
            totals.prompt += act.tokens.len();
            totals.own += attached.own * tokens;
            totals.shared += attached.shared() * tokens;
        }
        if index.named() > peak_named {
            (peak_held, peak_named) = (index.held(), index.named());
        }
    }
    let pct = |part: usize, whole: usize| if whole == 0 { 0.0 } else { 100.0 * part as f64 / whole as f64 };
    for (persona, t) in &by_persona {
        println!("  block {block:>4} persona {persona}: {} acts, prompt {} tok, own reuse {:.1}%, shared adds {:.1}% ({} tok)", t.acts, t.prompt, pct(t.own, t.prompt), pct(t.shared, t.prompt), t.shared);
    }
    let fresh_now = all.prompt - all.own;
    let fresh_shared = fresh_now - all.shared;
    let saved = prefill_tok_s.map(|rate| format!(", prefill saved {:.0} s at {rate} tok/s", all.shared as f64 / rate)).unwrap_or_default();
    println!(
        "TABLE block {block} acts {} prompt_tok {} own_reuse {:.1}% shared_adds {:.1}% fresh_tok {} -> {} ({:.1}% less){saved}; cells at peak {} held once vs {} apart ({:.1}% less)",
        all.acts,
        all.prompt,
        pct(all.own, all.prompt),
        pct(all.shared, all.prompt),
        fresh_now,
        fresh_shared,
        pct(all.shared, fresh_now),
        peak_held * tokens,
        peak_named * tokens,
        pct(peak_named - peak_held, peak_named),
    );
}

/// Her lesson from one served call, framed by learning's own owner (`learn_messages`) and rendered by the engine's
/// (`lesson::render`): how many of its context tokens equal the strand she was served. A lesson that agrees to its
/// reply attaches her whole served strand; one that parts early is prefilled again. The first parting seen is kept
/// as text, to name where the two framings differ.
fn lesson_agreement(
    request: &continuum_engine::ai::types::TextGenerationRequest,
    response: continuum_engine::ai::types::TextGenerationResponse,
    cursor: &str,
    served: &[i32],
    templates: &llama::ChatTemplates,
    model: &llama::Model,
    parting: &mut Option<String>,
) -> Result<LessonAgreement, String> {
    use continuum_engine::inference::backends::persona_scheduler::lesson::{render, LessonRefusal};
    let example = continuum_genome::genome::fine_tuning::types::TrainingExample {
        prompt: String::new(),
        completion: String::new(),
        metadata: None,
        lived: Some(continuum_genome::genome::fine_tuning::types::LivedCall { capture: cursor.to_owned(), request: request.clone(), response, prompt_held: continuum_engine::inference::lived::PromptHeld::Unsaid }),
    };
    let lesson = continuum_genome::genome::learner::example::learn_messages(&example);
    let rendered = render(
        &lesson,
        |body| templates.render(&body.to_string(), llama::ReasoningFormat::Auto).map(|r| r.prompt().to_owned()).map_err(LessonRefusal::Chat),
        |text| model.tokenize(text, true, true).map_err(LessonRefusal::Template),
    )
    .map_err(|e| e.to_string())?;
    let context = &rendered.tokens[..rendered.reply_from];
    let shared = context.iter().zip(served).take_while(|(a, b)| a == b).count();
    if parting.is_none() && shared < context.len().min(served.len()) {
        let near = |tokens: &[i32]| tokens[shared.saturating_sub(8)..(shared + 24).min(tokens.len())].iter().map(|t| model.token_to_piece(*t)).collect::<String>().replace('\n', "⏎");
        *parting = Some(format!("at token {shared}: served …{}  | lesson …{}", near(served), near(context)));
    }
    Ok(LessonAgreement { shared, context: context.len() })
}

/// Teacher-of-self: how much of each lesson's context her served strand already holds.
fn lessons(acts: &[Act], parting: Option<&str>) {
    let (mut taken, mut refused, mut shared, mut context, mut whole) = (0usize, 0usize, 0usize, 0usize, 0usize);
    for lesson in acts.iter().filter_map(|act| act.lesson.as_ref()) {
        match lesson {
            Ok(agreement) => {
                taken += 1;
                shared += agreement.shared;
                context += agreement.context;
                whole += usize::from(agreement.shared == agreement.context);
            }
            Err(_) => refused += 1,
        }
    }
    let pct = if context == 0 { 0.0 } else { 100.0 * shared as f64 / context as f64 };
    println!("LESSONS {taken} rendered ({refused} refused): context {context} tok, held by her served strand {shared} tok ({pct:.1}%), {whole} agree to the reply");
    if let Some(parting) = parting {
        println!("    first parting {parting}");
    }
}
