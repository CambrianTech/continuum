//! Her running set against her base, on her own cognition (card 84d7c6ec): which tasks, then each one sat by every arm
//! before the next. What it means is the examiner's (`genome::examiner::set`).

use super::gene_exam::load_set;
use super::*;
use crate::cognition::held_out::{trained, Trained};
use crate::genome::examiner::set::{order, FrozenGene, Novelty, SetArm, SetExam, TaskSat};
use crate::genome::examiner::{ExamRefusal, SetHears, SetSaid};

pub(super) async fn sit(exam: &SetExam, said: &dyn SetHears) -> Result<(), ExamRefusal> {
    let records: Vec<Option<Trained>> = exam.genes.iter().map(record).collect();
    let chosen = choose(&named(&exam.sets)?, named(&exam.sets_after_frozen)?, &records, exam.at_most.get() as usize);
    if chosen.tasks.is_empty() {
        return Err(ExamRefusal::Unexaminable("no task of these sets is new to the set".into()));
    }
    say(said, SetSaid::Chosen { without_record: chosen.without_record, excluded: chosen.excluded }).await?;
    let seat = ExamSeat::take(exam.persona, &exam.base_model_id).await?;
    let sat = every_task(&seat, exam, &chosen.tasks, said).await;
    seat.leave().await;
    sat
}

async fn every_task(seat: &ExamSeat, exam: &SetExam, tasks: &[(Novelty, EvalTask)], said: &dyn SetHears) -> Result<(), ExamRefusal> {
    let arms = SetArm::of(&exam.genes);
    for (nth, (novelty, task)) in tasks.iter().enumerate() {
        let mut passed = std::collections::BTreeMap::new();
        for arm in order(&arms, nth) {
            let out = seat
                .sit(&arm.genome(&exam.genes), std::slice::from_ref(task))
                .await
                .map_err(|why| ExamRefusal::NotNow(format!("the lane faulted, so this task was graded for no arm: {why}")))?;
            passed.insert(arm, out.pass == 1);
        }
        say(said, SetSaid::Sat(TaskSat { task: task.id.clone(), novelty: *novelty, passed })).await?;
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

struct Chosen {
    tasks: Vec<(Novelty, EvalTask)>,
    without_record: u32,
    excluded: u32,
}

/// PURE: up to `at_most` tasks no gene's record names, those written after the set was frozen first, then one set after
/// another in turn.
fn choose(old: &[Named<'_>], after: Vec<Named<'_>>, records: &[Option<Trained>], at_most: usize) -> Chosen {
    let whole = |record: &Option<Trained>| record.as_ref().is_some_and(|trained| trained.unknown() == 0);
    let without_record = records.iter().filter(|record| !whole(record)).count();
    let novelty = if without_record == 0 { Novelty::HeldOut } else { Novelty::NotKnownSeen };
    let taught = |set: &str, task: &EvalTask| records.iter().flatten().any(|trained| trained.names(set, &task.id));
    let mut excluded = 0u32;
    let mut lines: Vec<std::vec::IntoIter<EvalTask>> = Vec::with_capacity(old.len());
    for (set, tasks) in old {
        let new: Vec<EvalTask> = tasks.iter().filter(|task| !taught(set, task)).cloned().collect();
        excluded += (tasks.len() - new.len()) as u32;
        lines.push(new.into_iter());
    }
    let mut chosen: Vec<(Novelty, EvalTask)> =
        after.into_iter().flat_map(|(_, tasks)| tasks).take(at_most).map(|task| (Novelty::AfterFrozen, task)).collect();
    loop {
        let before = chosen.len();
        for line in &mut lines {
            if chosen.len() < at_most {
                chosen.extend(line.next().map(|task| (novelty, task)));
            }
        }
        if chosen.len() == before {
            return Chosen { tasks: chosen, without_record: without_record as u32, excluded };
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
    // set taken whole before the next is begun, and tasks written after the freeze crowded out by old ones.
    #[test]
    fn the_tasks_are_new_to_every_gene_and_say_how_that_is_known() {
        let old = [set("a", &["a1", "a2", "a3"]), set("b", &["b1", "b2"])];
        let worked = record_of(json!({"task": {"task": {"set": "a", "task": "a1"}}}));
        let ordinary = record_of(json!({"task": "notATask"}));
        let ids = |chosen: &Chosen| chosen.tasks.iter().map(|(novelty, task)| (*novelty, task.id.clone())).collect::<Vec<_>>();
        let held = |id: &str| (Novelty::HeldOut, id.to_owned());

        let chosen = choose(&old, Vec::new(), &[ordinary, worked], 3);
        assert_eq!(ids(&chosen), [held("a2"), held("b1"), held("a3")]);
        assert_eq!((chosen.excluded, chosen.without_record), (1, 0));

        let chosen = choose(&old, vec![set("new", &["n1"])], &[None, record_of(json!({}))], 2);
        assert_eq!(ids(&chosen), [(Novelty::AfterFrozen, "n1".to_owned()), (Novelty::NotKnownSeen, "a1".to_owned())]);
        assert_eq!(chosen.without_record, 2, "no record, and one that does not say");
        assert!(choose(&[], Vec::new(), &[], 5).tasks.is_empty());
    }
}
