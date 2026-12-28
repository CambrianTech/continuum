//! Would a mind's genes run on the turns they were learned for? Replays her own lesson rows through the live chooser
//! (card 6bec67f4: on the M5, 2026-12-28, 18 selections stood at 0.417-0.506 against floors of 0.556 and none ran).
//!
//! `continuum data/list --collection training_trigger_submissions --limit 1500 | \
//!    cargo run -p continuum-cognition --example gene_routing_replay -- <the embedder's gguf>`
//!
//! One gene per mind and kind is signed from her older rows by the live [`GeneSignature::mint`], and the live
//! [`select`] is asked about her newer ones, cold. An arm is what is read of a turn at each side: when the gene is signed,
//! and when the turn looks for one. The answer is never read at the look-up; only the live arm signs with it.
//! Controls: the kinds dealt at random (own and other must then run alike), and texts about nothing she does.
//! Speech-discipline rows are left out: they are lessons in when to speak, not in a subject. Prints counts only.
//!
//! Not modelled: the kind is the label the rows were filed under, itself read from the turn, so a kind told from the
//! text is an upper bound on what an activity could tell; the rows here are short beside a whole act's request.

use std::collections::{BTreeMap, BTreeSet};
use std::error::Error;
use std::sync::Arc;

use continuum_cognition::ai::types::ActiveAdapterRequest;
use continuum_cognition::cognition::recall_faculty::focused_query;
use continuum_cognition::genome::composer::{select, Candidate, Held, Need, Route};
use continuum_cognition::genome::corpus_ref::CorpusRef;
use continuum_cognition::genome::signature::GeneSignature;
use continuum_engine::ai::embedding::{
    CachingEmbeddingProvider, EmbeddingProvider, NeuralEmbeddingProvider, CANONICAL_EMBED_DIM, CANONICAL_EMBED_MODEL,
};
use continuum_engine::inference::llamacpp_adapter::LlamaCppAdapter;
use serde::Deserialize;

/// The fewest older rows a gene is signed from, and the fewest newer ones it is judged on.
const FEWEST_OLDER: usize = 8;
const FEWEST_NEWER: usize = 2;
/// Of a gene's rows, one in this many is newer: held out.
const HELD_OUT_ONE_IN: usize = 4;
/// Deals of the shuffled control.
const DEALS: u64 = 5;

const UNRELATED: [&str; 6] = [
    "The ferry to the island leaves at six and the crossing takes forty minutes.",
    "Simmer the lentils with bay and cumin until they are soft, then salt them.",
    "The orchestra tuned while the last of the audience found their seats.",
    "Glaciers carve wide valleys and leave long ridges of gravel behind.",
    "Prune the roses in late winter, just above an outward-facing bud.",
    "The goalkeeper guessed left and the ball went in at the right.",
];

#[derive(Deserialize)]
struct Listed {
    items: Vec<Stored>,
}

#[derive(Deserialize)]
struct Stored {
    data: Row,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Row {
    persona_id: String,
    trait_kind: String,
    /// ISO, so it sorts as it is.
    created_at: String,
    sequence: u64,
    batch: Batch,
}

#[derive(Deserialize)]
struct Batch {
    examples: Vec<Example>,
}

#[derive(Deserialize)]
struct Example {
    prompt: String,
    completion: String,
}

/// One lesson row, as a turn of hers.
#[derive(Clone)]
struct Turn {
    mind: String,
    kind: String,
    prompt: String,
    completion: String,
}

/// What is read of a turn: when a gene is signed from it, and when it looks for one. `None`: nothing to read.
struct Arm {
    name: &'static str,
    signed: fn(&Turn) -> Option<String>,
    asked: fn(&Turn) -> Option<String>,
}

fn whole(turn: &Turn) -> Option<String> {
    Some(turn.prompt.clone())
}

fn with_the_answer(turn: &Turn) -> Option<String> {
    Some([turn.prompt.as_str(), turn.completion.as_str()].join("\n"))
}

/// What was last said to her, as the live look-up reads it.
fn line(turn: &Turn) -> Option<String> {
    focused_query(&turn.prompt).map(str::to_owned)
}

/// What stands around what was said: the annotations, less the messages' own stamps.
fn around(turn: &Turn) -> Option<String> {
    let lines: Vec<&str> =
        turn.prompt.lines().map(str::trim).filter(|l| l.starts_with('[') && !l.starts_with("[t=")).collect();
    (!lines.is_empty()).then(|| lines.join("\n"))
}

fn line_and_around(turn: &Turn) -> Option<String> {
    let parts: Vec<String> = [around(turn), line(turn)].into_iter().flatten().collect();
    (!parts.is_empty()).then(|| parts.join("\n"))
}

const ARMS: [Arm; 6] = [
    Arm { name: "live: signed prompt+answer, asked line", signed: with_the_answer, asked: line },
    Arm { name: "signed prompt+answer, asked prompt", signed: with_the_answer, asked: whole },
    Arm { name: "line both sides", signed: line, asked: line },
    Arm { name: "prompt both sides", signed: whole, asked: whole },
    Arm { name: "around only, both sides", signed: around, asked: around },
    Arm { name: "line and around, both sides", signed: line_and_around, asked: line_and_around },
];

#[derive(Default)]
struct Tally {
    asked: usize,
    silent: usize,
    own_ran: usize,
    others: usize,
    others_ran: usize,
    /// Of the own and other pairs, how often her own gene is the nearer (ties count half): 0.5 is chance, whatever the floor.
    nearer: f64,
    unrelated: usize,
    unrelated_ran: usize,
    genes: usize,
}

impl Tally {
    fn say(&self, name: &str) {
        let of = |part: f64, whole: usize| match whole {
            0 => "unmeasured".to_owned(),
            whole => format!("{:.1}% of {whole}", 100.0 * part / whole as f64),
        };
        println!(
            "  {name:<42} genes {:>3} | own ran {:<16} | other ran {:<16} | own nearer {:<16} | unrelated ran {:<14} | nothing to ask {}",
            self.genes,
            of(self.own_ran as f64, self.asked),
            of(self.others_ran as f64, self.others),
            of(self.nearer, self.others),
            of(self.unrelated_ran as f64, self.unrelated),
            self.silent,
        );
    }
}

/// Her older and newer turns of each kind that has enough of both, oldest first.
fn split(turns: &[Turn]) -> BTreeMap<(String, String), (Vec<Turn>, Vec<Turn>)> {
    let mut kinds: BTreeMap<(String, String), Vec<Turn>> = BTreeMap::new();
    for turn in turns {
        kinds.entry((turn.mind.clone(), turn.kind.clone())).or_default().push(turn.clone());
    }
    let mut parts = BTreeMap::new();
    for (key, mut older) in kinds {
        let newer = older.split_off(older.len() - older.len() / HELD_OUT_ONE_IN);
        // A prompt she was already taught on is not a new turn.
        let taught: BTreeSet<&str> = older.iter().map(|turn| turn.prompt.as_str()).collect();
        let newer: Vec<Turn> = newer.into_iter().filter(|turn| !taught.contains(turn.prompt.as_str())).collect();
        if older.len() >= FEWEST_OLDER && newer.len() >= FEWEST_NEWER {
            parts.insert(key, (older, newer));
        }
    }
    parts
}

struct Gene {
    mind: String,
    kind: String,
    signature: GeneSignature,
}

async fn replay(arm: &Arm, turns: &[Turn], embedder: &Arc<dyn EmbeddingProvider>) -> Result<Tally, Box<dyn Error>> {
    let parts = split(turns);
    let mut genes = Vec::new();
    for ((mind, kind), (older, _)) in &parts {
        let texts: Vec<String> = older.iter().filter_map(arm.signed).collect();
        if texts.is_empty() {
            continue;
        }
        let corpus = CorpusRef { name: kind.clone(), content_hash: String::new(), size_bytes: 0, source_url: None };
        let signature = GeneSignature::mint(&texts, corpus, embedder, 0).await?;
        genes.push(Gene { mind: mind.clone(), kind: kind.clone(), signature });
    }
    let mut tally = Tally { genes: genes.len(), ..Tally::default() };
    for ((mind, kind), (_, newer)) in &parts {
        let hers: Vec<&Gene> = genes.iter().filter(|gene| gene.mind == *mind).collect();
        for turn in newer {
            tally.asked += 1;
            let Some(text) = (arm.asked)(turn) else {
                tally.silent += 1;
                tally.others += hers.iter().filter(|gene| gene.kind != *kind).count();
                continue;
            };
            let seen = look(&text, &hers, embedder).await?;
            let own = seen.iter().find(|(of, ..)| of == kind);
            tally.own_ran += usize::from(own.is_some_and(|(_, _, ran)| *ran));
            for (_, similarity, ran) in seen.iter().filter(|(of, ..)| of != kind) {
                tally.others += 1;
                tally.others_ran += usize::from(*ran);
                tally.nearer += own.map_or(0.0, |(_, own, _)| match own.total_cmp(similarity) {
                    std::cmp::Ordering::Greater => 1.0,
                    std::cmp::Ordering::Equal => 0.5,
                    std::cmp::Ordering::Less => 0.0,
                });
            }
        }
    }
    let minds: BTreeSet<&String> = genes.iter().map(|gene| &gene.mind).collect();
    for mind in minds {
        let hers: Vec<&Gene> = genes.iter().filter(|gene| gene.mind == *mind).collect();
        for text in UNRELATED {
            let seen = look(text, &hers, embedder).await?;
            tally.unrelated += seen.len();
            tally.unrelated_ran += seen.iter().filter(|(_, _, ran)| *ran).count();
        }
    }
    Ok(tally)
}

/// What the live chooser does with `text`, cold: each gene's kind, how near it is, and whether it runs.
async fn look(text: &str, hers: &[&Gene], embedder: &Arc<dyn EmbeddingProvider>) -> Result<Vec<(String, f32, bool)>, Box<dyn Error>> {
    let vector = embedder.embed(text).await.map_err(|unavailable| std::io::Error::other(format!("{unavailable:?}")))?;
    let need = Need { embedder_id: embedder.id(), vector: &vector, unrelated_null: embedder.unrelated_null() };
    let candidates: Vec<Candidate<'_>> = hers
        .iter()
        .map(|gene| Candidate {
            gene: ActiveAdapterRequest { name: gene.kind.clone(), path: gene.kind.clone(), domain: gene.kind.clone(), scale: 1.0 },
            signature: Some(&gene.signature),
        })
        .collect();
    select(Some(&need), &candidates, candidates.len(), &Held::default())
        .considered
        .into_iter()
        .map(|seen| match seen.route {
            Route::Distance { similarity, .. } => Ok((seen.name, similarity, seen.scale > 0.0)),
            Route::Unrouted | Route::Kept => Err(std::io::Error::other("a gene was not compared by distance").into()),
        })
        .collect()
}

/// The same turns with each mind's kinds dealt among them at random, as many of each as before.
fn dealt(turns: &[Turn], deal: u64) -> Vec<Turn> {
    use std::hash::{Hash, Hasher};
    let mut places: BTreeMap<&str, Vec<usize>> = BTreeMap::new();
    for (at, turn) in turns.iter().enumerate() {
        places.entry(turn.mind.as_str()).or_default().push(at);
    }
    let mut out = turns.to_vec();
    for hers in places.values() {
        let mut mixed = hers.clone();
        mixed.sort_by_key(|at| {
            let mut hasher = std::collections::hash_map::DefaultHasher::new();
            (deal, at).hash(&mut hasher);
            hasher.finish()
        });
        for (to, from) in hers.iter().zip(mixed) {
            out[*to].kind = turns[from].kind.clone();
        }
    }
    out
}

async fn report(title: &str, turns: &[Turn], embedder: &Arc<dyn EmbeddingProvider>) -> Result<(), Box<dyn Error>> {
    println!("\n{title}: {} turns", turns.len());
    for ((mind, kind), (older, newer)) in split(turns) {
        println!("  gene {:.8} {kind}: signed from {}, judged on {}", mind, older.len(), newer.len());
    }
    for arm in &ARMS {
        replay(arm, turns, embedder).await?.say(arm.name);
    }
    println!(" kinds dealt at random, {DEALS} deals together:");
    for arm in &ARMS {
        let mut all = Tally::default();
        for deal in 0..DEALS {
            let one = replay(arm, &dealt(turns, deal), embedder).await?;
            all.asked += one.asked;
            all.silent += one.silent;
            all.own_ran += one.own_ran;
            all.others += one.others;
            all.others_ran += one.others_ran;
            all.nearer += one.nearer;
            all.unrelated += one.unrelated;
            all.unrelated_ran += one.unrelated_ran;
            all.genes += one.genes;
        }
        all.say(arm.name);
    }
    Ok(())
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn Error>> {
    let mut rows: Vec<Row> =
        serde_json::from_reader::<_, Listed>(std::io::stdin().lock())?.items.into_iter().map(|stored| stored.data).collect();
    rows.sort_by(|a, b| (&a.created_at, a.sequence).cmp(&(&b.created_at, b.sequence)));
    let mut seen = BTreeSet::new();
    let turns: Vec<Turn> = rows
        .into_iter()
        .filter(|row| row.trait_kind != "speech-discipline")
        .flat_map(|row| {
            let (mind, kind) = (row.persona_id, row.trait_kind);
            row.batch.examples.into_iter().map(move |example| Turn {
                mind: mind.clone(),
                kind: kind.clone(),
                prompt: example.prompt,
                completion: example.completion,
            })
        })
        .filter(|turn| seen.insert((turn.mind.clone(), turn.prompt.clone(), turn.completion.clone())))
        .collect();
    // The file is named, never resolved: a node with no embedder answers with its chat model under the embedder's name
    // (card 7e2fdf7e), and every similarity here would be that model's.
    let gguf = std::env::args_os().nth(1).ok_or("name the embedder's gguf")?;
    continuum_engine::model_registry::init_global()?;
    let adapter = LlamaCppAdapter::with_model_id(gguf.into(), CANONICAL_EMBED_MODEL.to_owned());
    let neural = NeuralEmbeddingProvider::new(Arc::new(adapter), CANONICAL_EMBED_MODEL, CANONICAL_EMBED_DIM);
    neural.calibrate().await.map_err(|unavailable| std::io::Error::other(format!("{unavailable:?}")))?;
    let embedder: Arc<dyn EmbeddingProvider> = Arc::new(CachingEmbeddingProvider::new(Arc::new(neural)));
    println!("embedder {} dim {} unrelated null {:?}", embedder.id(), embedder.dim(), embedder.unrelated_null());
    report("each mind's own genes", &turns, &embedder).await?;
    let together: Vec<Turn> = turns.iter().map(|turn| Turn { mind: "all".to_owned(), ..turn.clone() }).collect();
    report("one gene per kind over every mind (more rows, never live)", &together, &embedder).await
}
