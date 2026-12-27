#![cfg(test)]

use super::*;
use crate::genome::carried::{Carried, Why};

fn asked(path: &str, scale: f64) -> ActiveAdapterRequest {
    ActiveAdapterRequest { name: path.to_owned(), path: path.to_owned(), domain: String::new(), scale }
}

fn artifact(of: u8) -> Artifact {
    // boundary: test fixture, an artifact from its serialized 32 bytes
    let Ok(artifact) = serde_json::from_str::<Artifact>(&format!("{:?}", [of; 32])) else { panic!("32 bytes are an artifact") };
    artifact
}

/// The engine's saying of `genes` (path, scale, what it read the gene to be) applied by `request`.
fn held(genes: &[(&str, f32, Option<Artifact>)], request: Option<RequestId>) -> HeldBasis {
    let artifacts: Option<Vec<Artifact>> = genes.iter().map(|gene| gene.2).collect();
    let genes = genes.iter().map(|gene| crate::inference::applied_basis::AppliedGene { path: PathBuf::from(gene.0), scale: gene.1 }).collect();
    HeldBasis::Held(AppliedBasis { genes, artifacts: artifacts.map(Arc::from), request })
}

fn carried(request: RequestId, why: Why, genes: Vec<ActiveAdapterRequest>) -> Carried {
    Carried { request, why, genes: Arc::new(genes) }
}

const MEASURED: Why = Why::Composed(Perception::Measured);

// what this catches: her measured choice, applied by the engine, not kept; or kept from a saying whose genes are in
// another order or whose scale differs only below the f32 the engine applies.
#[test]
fn a_measured_choice_the_engine_applied_is_recorded_as_it_ran() {
    let request = RequestId::mint();
    let said = held(&[("/g/speech", 0.179, Some(artifact(1))), ("/g/code", 0.149, Some(artifact(2)))], Some(request));
    let carried = carried(request, MEASURED, vec![asked("/g/code", f64::from(0.149_f32)), asked("/g/speech", f64::from(0.179_f32))]);
    let Ok(Kept { request: by, genes }) = judged(&said, Some(&carried)) else { panic!("a measured, applied choice is recorded") };
    assert_eq!(by, request);
    assert_eq!(genes, [
        AppliedGeneRecord { path: "/g/speech".into(), artifact: artifact(1), scale: 0.179 },
        AppliedGeneRecord { path: "/g/code".into(), artifact: artifact(2), scale: 0.149 },
    ]);
}

// what this catches (the 5090, 2026-12-27: Kimi wore no gene after her embedder was refused its memory): the base
// alone, applied because her perception was not read, recorded as her retiring her genes; and the reverse, a
// measured choice of none not recorded as the retirement it is.
#[test]
fn only_a_measured_empty_set_is_a_retirement() {
    let request = RequestId::mint();
    let base_alone = held(&[], Some(request));
    let unperceived = carried(request, Why::Composed(Perception::Missing), Vec::new());
    assert_eq!(judged(&base_alone, Some(&unperceived)), Err(Unrecorded::NotChosen(Why::Composed(Perception::Missing))));
    let chose_none = carried(request, MEASURED, Vec::new());
    assert_eq!(judged(&base_alone, Some(&chose_none)), Ok(Kept { request, genes: Vec::new() }), "she measured, and chose none");
}

// what this catches: an application recorded as her choice when it was not one, or not the one said: an older
// request's application confirming a later request's set (Codex on the design), a mind resumed from disk, a mind said
// cold, a set kept from her blocks, an exam's set, a load that applied fewer genes than were carried (so the ones left
// out would read as retired), and a gene whose artifact the engine did not read.
#[test]
fn nothing_else_is_recorded() {
    let (earlier, later) = (RequestId::mint(), RequestId::mint());
    let gene = || [("/g/code", 0.5, Some(artifact(2)))];
    let said = held(&gene(), Some(earlier));
    let same = |why| carried(earlier, why, vec![asked("/g/code", 0.5)]);
    assert_eq!(judged(&said, Some(&carried(later, MEASURED, vec![asked("/g/code", 0.5)]))), Err(Unrecorded::AnotherRequest { applied: earlier, carried: later }));
    assert_eq!(judged(&held(&gene(), None), Some(&same(MEASURED))), Err(Unrecorded::Resumed));
    assert_eq!(judged(&HeldBasis::Cold, Some(&same(MEASURED))), Err(Unrecorded::Cold));
    assert_eq!(judged(&said, None), Err(Unrecorded::Unsaid));
    assert_eq!(judged(&said, Some(&same(Why::Held))), Err(Unrecorded::NotChosen(Why::Held)));
    assert_eq!(judged(&said, Some(&same(Why::Exam))), Err(Unrecorded::NotChosen(Why::Exam)));
    let two = carried(earlier, MEASURED, vec![asked("/g/code", 0.5), asked("/g/speech", 0.2)]);
    assert_eq!(judged(&said, Some(&two)), Err(Unrecorded::Differs), "one of two carried genes ran");
    assert_eq!(judged(&said, Some(&carried(earlier, MEASURED, vec![asked("/g/code", 0.4)]))), Err(Unrecorded::Differs), "another scale ran");
    let unread = held(&[("/g/code", 0.5, None)], Some(earlier));
    assert_eq!(judged(&unread, Some(&same(MEASURED))), Err(Unrecorded::ArtifactsUnread));
}

// what this catches: a record that does not come back as it was kept (the scale's bits, the artifact), one read for
// another base, a newer write not replacing an older, and a record trusted after her genome moved: a gene no longer
// hers, or a file that now holds other bytes, fails the whole set and never part of it.
#[tokio::test]
async fn a_kept_record_is_read_back_checked_against_her_genome_now() {
    let (adapter, _tmp) = crate::orm::store::fresh_adapter().await;
    let Ok(rows) = OrmStore::<LastAppliedRecord>::new(adapter).await else { panic!("the store opens") };
    let store = LastAppliedStore::new(Arc::new(rows));
    let Ok(dir) = tempfile::tempdir() else { panic!("a temp dir") };
    let file = |name: &str, bytes: &[u8]| {
        let path = dir.path().join(name);
        let Ok(()) = std::fs::write(&path, bytes) else { panic!("a gene file is written") };
        path
    };
    let (code, speech) = (file("code.gguf", b"code v1"), file("speech.gguf", b"speech v1"));
    let record = |path: &Path, scale: f32| {
        let Ok(artifact) = Artifact::of_file(path) else { panic!("the gene file reads") };
        AppliedGeneRecord { path: path.to_owned(), artifact, scale }
    };
    let pool = |paths: &[&Path]| paths.iter().map(|path| asked(&path.to_string_lossy(), 1.0)).collect::<Vec<_>>();
    let stream = Uuid::new_v4();
    let read = |pool: Vec<ActiveAdapterRequest>, base: &'static str| {
        let store = store.clone();
        async move {
            let Ok(recorded) = store.of(Row { stream, base }).await else { panic!("the row reads") };
            checked(recorded, &pool)
        }
    };

    assert_eq!(read(pool(&[&code, &speech]), "qwen").await, LastApplied::Unobserved, "nothing kept yet");
    let kept = store.keep(Row { stream, base: "qwen" }, Kept { request: RequestId::mint(), genes: vec![record(&code, 0.149), record(&speech, 0.179)] }).await;
    assert!(matches!(kept, Ok(Some(1))), "{kept:?}");
    let LastApplied::Applied(phenotype) = read(pool(&[&code, &speech]), "qwen").await else { panic!("both genes are hers and unchanged") };
    let scales: Vec<u32> = phenotype.genes.iter().map(|gene| (gene.scale as f32).to_bits()).collect();
    assert_eq!(scales, [0.149_f32.to_bits(), 0.179_f32.to_bits()], "the scales the engine applied, bit for bit");
    assert_eq!(read(pool(&[&code, &speech]), "other-base").await, LastApplied::Unobserved, "another base has its own row");

    assert_eq!(read(pool(&[&code]), "qwen").await, LastApplied::Unverified { gene: speech.clone(), why: Unfit::NotHers }, "one gene left her pool: none runs");
    let Ok(()) = std::fs::write(&code, b"code v2") else { panic!("the gene file is rewritten") };
    assert_eq!(read(pool(&[&code, &speech]), "qwen").await, LastApplied::Unverified { gene: code.clone(), why: Unfit::Changed }, "retrained in place: not what ran");

    let retired = store.keep(Row { stream, base: "qwen" }, Kept { request: RequestId::mint(), genes: Vec::new() }).await;
    assert!(matches!(retired, Ok(Some(2))), "{retired:?}");
    assert_eq!(read(pool(&[&code, &speech]), "qwen").await, LastApplied::Applied(Phenotype::default()), "her retirement replaced the set");
}
