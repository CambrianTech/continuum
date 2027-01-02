#!/usr/bin/env node
'use strict';

// A pull request's base is measured by the base's own warm-up: the steps of its warm-cache action that
// build and prune, and none after. This writes that prefix as an action of its own, so the job that runs
// it fails when a build or a prune fails (a base half built, or built and not pruned, would weigh more
// and make the change look better than it is) and never reaches the base's own verdict on the allowance,
// which is not the question asked of a base.
//
// The base's action is read as text and cut at one known step. Anything else is refused: a base whose
// action this does not recognise is not measured, and an unmeasured base fails the change's check.

const BOUNDARY = "    - name: The caches fit the repository's allowance together";
const RUNS = 'runs:';
// What the prefix must hold to be the warm-up: the setup whose keys are read, the builds, the prune.
const REQUIRED = ['      id: setup', 'using: composite', 'cargo test --locked', 'prune-test-executables'];
// The keys the base's own setup gives its caches: the budget counts the base under them.
const OUTPUTS = [
  'outputs:',
  '  cache-prefix:',
  "    description: The base's target cache key prefix.",
  '    value: ${{ steps.setup.outputs.cache-prefix }}',
  '  native-cache-key:',
  "    description: The base's native compiler cache key.",
  '    value: ${{ steps.setup.outputs.native-cache-key }}',
];

class UnknownShape extends Error {}

// The base action's text up to its budget step, with the setup's keys as outputs.
function prefix(action) {
  const lines = action.split('\n');
  const cuts = lines.flatMap((line, i) => (line === BOUNDARY ? [i] : []));
  if (cuts.length !== 1) throw new UnknownShape(`the budget step appears ${cuts.length} times, not once`);
  const runs = lines.flatMap((line, i) => (line === RUNS ? [i] : []));
  if (runs.length !== 1 || runs[0] > cuts[0]) throw new UnknownShape('no single `runs:` before the budget step');
  if (lines.some(line => line === 'outputs:')) throw new UnknownShape('the action already declares outputs');
  let end = cuts[0];
  while (end > 0 && lines[end - 1].startsWith('    #')) end -= 1; // the cut step's own comment goes with it
  const kept = lines.slice(0, end);
  const missing = REQUIRED.filter(part => !kept.some(line => line.includes(part)));
  if (missing.length) throw new UnknownShape(`the steps before the budget step lack: ${missing.join(', ')}`);
  return [...kept.slice(0, runs[0]), ...OUTPUTS, ...kept.slice(runs[0])].join('\n').replace(/\n*$/, '\n');
}

// The build and prune steps alone: the prefix's steps without the one that only uploads the compiler stream
// (its artifact name differs between two builds of one run and changes nothing that is built).
const EVIDENCE = '    - name: Retain warm-cache build evidence';
function recipe(action) {
  const lines = prefix(action).split('\n');
  const steps = lines.slice(lines.indexOf(RUNS));
  const at = steps.indexOf(EVIDENCE);
  if (at < 0) return steps.join('\n');
  let end = at + 1;
  while (end < steps.length && !steps[end].startsWith('    - ')) end += 1;
  let start = at;
  while (start > 0 && steps[start - 1].startsWith('    #')) start -= 1;
  return [...steps.slice(0, start), ...steps.slice(end)].join('\n');
}

// The files the warm-up never reads, by name: the budget's own workflow, action, scripts and their tests.
// No directory and no file kind is on it: crates include READMEs, files under docs/ and other workflows as
// source (continuum-frame-graph's lib.rs, academy's gym.rs; Codex on #6809), so a place is never proof.
// A test holds that no Rust source names one of these.
const NOT_BUILT = [/^\.github\/workflows\/rust-warm-cache\.yml$/, /^\.github\/actions\/warm-cache\/action\.yml$/, /^tools\/scripts\/ci-cache-[a-z-]+\.(cjs|sh)$/, /^tools\/scripts\/tests\/ci-cache-[a-z-]+\.test\.cjs$/];
// What a source file would have to contain to read one of them.
const NOT_BUILT_NAMES = ['rust-warm-cache.yml', 'warm-cache/action.yml', 'ci-cache-'];

// Whether the change builds exactly what its base builds: then two cold builds of it differ only by what
// packing and build times leave in the bytes (two hosted builds of one tree never pack to the same byte:
// job 164933581520, 2027-01-02, base and change both 11.11 GB and unequal), and ONE measured payload is
// counted on both sides. An action of an unknown shape on either side is not the same.
function sameBuild(changed, baseAction, changeAction) {
  if (!changed.every(path => NOT_BUILT.some(known => known.test(path)))) return false;
  try { return recipe(baseAction) === recipe(changeAction); } catch (refused) {
    if (refused instanceof UnknownShape) return false;
    throw refused;
  }
}

if (require.main === module) {
  const fs = require('node:fs');
  if (process.argv[2] === '--same-build') {
    // <changed paths on stdin, one per line> --same-build <the base action.yml> <the change's action.yml>
    const [base, change] = process.argv.slice(3).map(file => fs.readFileSync(file, 'utf8'));
    const changed = fs.readFileSync(0, 'utf8').split('\n').filter(Boolean);
    console.log(changed.length > 0 && sameBuild(changed, base, change));
    process.exit(0);
  }
  const [from, to] = process.argv.slice(2);
  if (!from || !to) { console.error('usage: ci-cache-base-steps.cjs <the base action.yml> <the action.yml to write>'); process.exit(2); }
  try {
    fs.mkdirSync(require('node:path').dirname(to), { recursive: true });
    fs.writeFileSync(to, prefix(fs.readFileSync(from, 'utf8')));
  } catch (refused) {
    if (!(refused instanceof UnknownShape)) throw refused;
    console.log(`::error title=the base's warm-up is not one this can measure::${refused.message}`);
    process.exit(1);
  }
}

module.exports = { prefix, recipe, sameBuild, UnknownShape, NOT_BUILT_NAMES };
