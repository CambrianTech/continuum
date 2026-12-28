//! Her running set against her base, on her own cognition (card 84d7c6ec): which tasks, then each one sat by every arm
//! before the next. What it means is the examiner's (`genome::examiner::set`).

use super::gene_exam::load_set;
use super::*;
use crate::cognition::held_out::{trained, Trained};
use crate::genome::examiner::set::{order, FrozenGene, Novelty, SetArm, SetExam, TaskSat};
use crate::genome::examiner::{ExamRefusal, SetHears, SetSaid};

pub(super) async fn sit(exam: &SetExam, said: &dyn SetHears) -> Result<(), ExamRefusal> {
    let records: Vec<Option<Trained>> = exam.genes.iter().map(record).collect();
    let chosen = choose(named(&exam.sets)?, &records, exam.at_most.get() as usize);
    if chosen.tasks.is_empty() {
        return Err(ExamRefusal::Unexaminable("no task of these sets is new to the set".into()));
    }
    say(said, SetSaid::Chosen { without_record: chosen.without_record, excluded: chosen.excluded }).await?;
    let seat = ExamSeat::take(exam.persona, &exam.base_model_id).await?;
    let sat = every_task(&seat, exam, &chosen, said).await;
    seat.leave().await;
    sat
}

async fn every_task(seat: &ExamSeat, exam: &SetExam, chosen: &Chosen<'_>, said: &dyn SetHears) -> Result<(), ExamRefusal> {
    let arms = SetArm::of(&exam.genes);
    for (nth, Drawn { set, task }) in chosen.tasks.iter().enumerate() {
        let mut passed = std::collections::BTreeMap::new();
        for arm in order(&arms, nth) {
            let out = seat
                .sit(&arm.genome(&exam.genes), std::slice::from_ref(task))
                .await
                .map_err(|why| ExamRefusal::NotNow(format!("the lane faulted, so this task was graded for no arm: {why}")))?;
            passed.insert(arm, out.pass == 1);
        }
        say(said, SetSaid::Sat(TaskSat { set: (*set).to_owned(), task: task.id.clone(), novelty: chosen.novelty, passed })).await?;
    }
    Ok(())
}

/// Tell whoever keeps the receipt. No one there: the sitting ends, since nothing it finds would be kept.
async fn say(said: &dyn SetHears, what: SetSaid) -> Result<(), ExamRefusal> {
    match said.hears(what).await {
        true => Ok(()),
        false => Err(ExamRefusal::NotNow("nobody keeps this sitting's receipt any more".into())),
    }
}

/// A set by its name, with its tasks.
type Named<'a> = (&'a str, Vec<EvalTask>);

fn named(sets: &[String]) -> Result<Vec<Named<'_>>, ExamRefusal> {
    sets.iter().map(|set| Ok((set.as_str(), load_set(set)?))).collect()
}

/// What the training job of `gene` was taught on, when it has one that reads.
fn record(gene: &FrozenGene) -> Option<Trained> {
    // one that does not read is no record: the receipt counts it among those without
    let request = crate::genome::fine_tuning::job_dir::read_job_request(gene.trained_from.as_deref()?).ok()?;
    Some(trained(&request.dataset.examples))
}

/// One task to sit, and the set it is of.
struct Drawn<'a> {
    set: &'a str,
    task: EvalTask,
}

struct Chosen<'a> {
    tasks: Vec<Drawn<'a>>,
    /// How every one of them is known to be new.
    novelty: Novelty,
    without_record: u32,
    excluded: u32,
}

/// PURE: up to `at_most` tasks no gene's record names, each once, from one set after another in turn.
fn choose<'a>(sets: Vec<Named<'a>>, records: &[Option<Trained>], at_most: usize) -> Chosen<'a> {
    let whole = |record: &Option<Trained>| record.as_ref().is_some_and(|trained| trained.unknown() == 0);
    let without_record = records.iter().filter(|record| !whole(record)).count();
    let taught = |set: &str, id: &str| records.iter().flatten().any(|trained| trained.names(set, id));
    let mut excluded = 0u32;
    let mut met = std::collections::BTreeSet::new();
    let mut lines = Vec::with_capacity(sets.len());
    for (set, tasks) in sets {
        let mut new = Vec::with_capacity(tasks.len());
        for task in tasks {
            // a set asked for twice, or a task listed twice in one, is sat once
            if !met.insert((set, task.id.clone())) {
                continue;
            }
            match taught(set, &task.id) {
                true => excluded += 1,
                false => new.push(Drawn { set, task }),
            }
        }
        lines.push(new.into_iter());
    }
    let mut chosen = Vec::new();
    loop {
        let before = chosen.len();
        for line in &mut lines {
            if chosen.len() < at_most {
                chosen.extend(line.next());
            }
        }
        if chosen.len() == before {
            let novelty = if without_record == 0 { Novelty::HeldOut } else { Novelty::NotKnownSeen };
            return Chosen { tasks: chosen, novelty, without_record: without_record as u32, excluded };
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn set<'a>(name: &'a str, ids: &[&str]) -> Named<'a> {
        (name, ids.iter().map(|id| EvalTask { id: (*id).to_owned(), ..Default::default() }).collect())
    }

    fn record_of(metadata: serde_json::Value) -> Option<Trained> {
        Some(trained(&[crate::genome::fine_tuning::types::TrainingExample { prompt: "p".into(), completion: "c".into(), metadata: Some(metadata), lived: None }]))
    }

    // what this catches: a task one gene of several was taught on sat as new, a gene of no record passed off as proven, a
    // set taken whole before the next is begun, one task counted twice because its set was named twice, and two sets'
    // tasks of one name taken for one.
    #[test]
    fn the_tasks_are_new_to_every_gene_and_say_how_that_is_known() {
        let sets = || vec![set("a", &["1", "2", "3"]), set("b", &["1", "2"]), set("a", &["1", "2", "3"])];
        let worked = record_of(json!({"task": {"task": {"set": "a", "task": "1"}}}));
        let ordinary = record_of(json!({"task": "notATask"}));
        let ids = |chosen: &Chosen<'_>| chosen.tasks.iter().map(|drawn| format!("{}/{}", drawn.set, drawn.task.id)).collect::<Vec<_>>();

        let chosen = choose(sets(), &[ordinary, worked], 9);
        assert_eq!(ids(&chosen), ["a/2", "b/1", "a/3", "b/2"]);
        assert_eq!((chosen.novelty, chosen.excluded, chosen.without_record), (Novelty::HeldOut, 1, 0));

        let chosen = choose(sets(), &[None, record_of(json!({}))], 2);
        assert_eq!(ids(&chosen), ["a/1", "b/1"]);
        assert_eq!((chosen.novelty, chosen.without_record), (Novelty::NotKnownSeen, 2), "no record, and one that does not say");
        assert!(choose(Vec::new(), &[], 5).tasks.is_empty());
    }
}
