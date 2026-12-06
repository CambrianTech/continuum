'use strict';

const fs = require('node:fs');
const {performance} = require('node:perf_hooks');

function tokens(title) {
  return new Set(title.toLowerCase().match(/[a-z0-9]+/g) || []);
}

function overlap(left, right) {
  let common = 0;
  for (const term of left) if (right.has(term)) common++;
  return common / (left.size + right.size - common || 1);
}

function predict(run, history) {
  const priorBranch = history.filter(p => p.head_branch === run.head_branch);
  const candidates = history.map(p => overlap(run.words, p.words));
  const best = candidates.lastIndexOf(Math.max(...candidates));
  const shifted = (best + Math.floor(history.length / 2)) % history.length;
  const failures = history.filter(p => p.conclusion === 'failure').length;
  return {
    majority: failures * 2 >= history.length ? 'failure' : 'success',
    latest: history.at(-1).conclusion,
    branch: priorBranch.at(-1)?.conclusion,
    title: candidates[best] > 0 ? history[best].conclusion : undefined,
    shiftedTitle: candidates[best] > 0 ? history[shifted].conclusion : undefined,
  };
}

function grade(rows, policy) {
  let correct = 0, accepted = 0, missedFailures = 0, falseAlarms = 0;
  for (const {predictions, outcome} of rows) {
    const call = predictions[policy];
    if (!call) continue;
    accepted++;
    if (call === outcome) correct++;
    else if (outcome === 'failure') missedFailures++;
    else falseAlarms++;
  }
  return {accepted, correct, missedFailures, falseAlarms};
}

const raw = process.argv.slice(2).flatMap(path => JSON.parse(fs.readFileSync(path, 'utf8').replace(/^\uFEFF/, '')));
const unique = Array.from(new Map(raw.map(r => [r.id, r])).values());
const byTime = unique.filter(r => r.run_attempt === 1 && ['success','failure'].includes(r.conclusion))
  .sort((a,b) => a.created_at.localeCompare(b.created_at) || a.id - b.id);
const heads = new Set();
const runs = byTime.filter(r => {
  if (heads.has(r.head_sha)) return false;
  heads.add(r.head_sha);
  return true;
}).map(r => ({...r, words: tokens(r.display_title)}));

const start = performance.now();
const cases = runs.slice(Math.floor(runs.length * 0.6)).map(run => {
  const history = runs.filter(p => p.created_at < run.created_at && p.updated_at < run.created_at)
    .sort((a,b) => a.updated_at.localeCompare(b.updated_at) || a.id - b.id);
  if (!history.length) throw Error('No available history');
  return {predictions: predict(run, history), outcome: run.conclusion};
});
const elapsedMs = performance.now() - start;
const results = {};
for (const policy of ['majority','latest','branch','title','shiftedTitle']) results[policy] = grade(cases, policy);
const newBranches = cases.filter(c => !c.predictions.branch);
console.log(JSON.stringify({uniqueRuns: unique.length, eligibleHeads: runs.length, test: cases.length,
  failures: cases.filter(c => c.outcome === 'failure').length, elapsedMs, results,
  unseenBranchCases: newBranches.length, titleOnUnseen: grade(newBranches,'title'),
  majorityOnUnseen: grade(newBranches,'majority')}, null, 2));
