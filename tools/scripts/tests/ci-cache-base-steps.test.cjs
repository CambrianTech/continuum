const { test } = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const { prefix, recipe, sameBuild, UnknownShape, NOT_BUILT_NAMES } = require('../ci-cache-base-steps.cjs');

const ACTION = fs.readFileSync(path.join(__dirname, '../../../.github/actions/warm-cache/action.yml'), 'utf8');
const BUDGET = "    - name: The caches fit the repository's allowance together";

// what this catches: a base measured past its build and prune (its own budget verdict, a save), or cut
// short of them; and the setup's keys not reaching the job that must count the base under them.
test("the base's warm-up is its steps up to the budget step, with the setup's keys as outputs", () => {
  const cut = prefix(ACTION);
  assert.ok(!cut.includes('allowance together') && !cut.includes('actions/cache/save'), 'nothing from the budget step on');
  assert.ok(cut.includes('prune-test-executables') && cut.includes('cargo test --locked'), 'the builds and the prune are kept');
  assert.ok(cut.indexOf('outputs:') < cut.indexOf('runs:'), 'outputs are declared before the steps');
  assert.ok(cut.includes('value: ${{ steps.setup.outputs.native-cache-key }}') && cut.includes('value: ${{ steps.setup.outputs.cache-prefix }}'));
  assert.ok(!cut.includes('Compressed as the cache action compresses'), "the cut step's comment went with it");
});

// what this catches: a base whose action is not the one this knows, measured anyway: a renamed or
// repeated budget step, a prefix with no prune, an action that already has outputs.
test('an action of another shape is refused, never measured', () => {
  const refused = text => assert.throws(() => prefix(text), UnknownShape);
  refused(ACTION.replace(BUDGET, '    - name: Something else'));
  refused(ACTION + '\n' + BUDGET + '\n');
  refused(ACTION.replaceAll('prune-test-executables', 'prune-nothing'));
  refused(ACTION.replace('runs:', 'outputs:\n  x:\n    value: y\nruns:'));
  refused(ACTION.replace('      id: setup', '      id: other'));
});

// what this catches: one payload counted on both sides for a change that builds something else (its base
// then looks as large as it is and any growth passes), and the opposite: a change that touches only the
// budget's own files measured twice and failed on packing noise (job 164933581520).
test('a change builds what its base builds only when nothing the build reads changed', () => {
  const renamed = ACTION.replace('name: ${{ inputs.evidence-name }}', 'name: warm-cache-build-evidence');
  const budgetOnly = ['.github/workflows/rust-warm-cache.yml', '.github/actions/warm-cache/action.yml', 'tools/scripts/ci-cache-budget.cjs', 'tools/scripts/ci-cache-measure.sh', 'tools/scripts/tests/ci-cache-budget.test.cjs'];
  assert.equal(recipe(renamed), recipe(ACTION), "the evidence upload's name is not part of what is built");
  assert.equal(sameBuild(budgetOnly, renamed, ACTION), true);
  assert.equal(sameBuild([...budgetOnly, 'core/llama/build.rs'], renamed, ACTION), false, 'a core file');
  assert.equal(sameBuild([...budgetOnly, 'core/Cargo.lock'], renamed, ACTION), false, 'the lockfile');
  assert.equal(sameBuild([...budgetOnly, 'core/continuum-frame-graph/README.md'], renamed, ACTION), false, 'a README a crate includes is source');
  assert.equal(sameBuild([...budgetOnly, 'README.md'], renamed, ACTION), false, 'no file kind is exempt');
  assert.equal(sameBuild([...budgetOnly, 'docs/genome/hard-rs.jsonl'], renamed, ACTION), false, 'a file under docs a crate includes');
  assert.equal(sameBuild([...budgetOnly, '.github/workflows/core-binaries.yml'], renamed, ACTION), false, 'a workflow a test includes');
  assert.equal(sameBuild([...budgetOnly, 'tools/scripts/tests/ci-change-scope.test.cjs'], renamed, ACTION), false, "another script's test");
  assert.equal(sameBuild([...budgetOnly, '.github/actions/rust-ci-setup/action.yml'], renamed, ACTION), false, 'the setup the build runs in');
  assert.equal(sameBuild([...budgetOnly, 'tools/scripts/ci-change-scope.cjs'], renamed, ACTION), false, 'the list of what is built');
  assert.equal(sameBuild(budgetOnly, renamed, ACTION.replace('prune-test-executables warm.jsonl', 'prune-test-executables warm.jsonl --more')), false, 'another prune');
  assert.equal(sameBuild(budgetOnly, 'not an action', ACTION), false, 'an unknown shape is not the same');
});

// what this catches: a crate that starts to include one of the files sameBuild says the build never
// reads (as crates include READMEs, docs and other workflows today): the one payload would then be
// counted for a change that builds something else.
test('no Rust source includes, and no build script names, a file the build is said never to read', () => {
  const core = path.join(__dirname, '../../../core');
  const naming = [];
  const walk = dir => {
    for (const entry of fs.readdirSync(dir, { withFileTypes: true })) {
      if (entry.name === 'target' || entry.name === 'vendor' || entry.name.startsWith('.')) continue;
      const at = path.join(dir, entry.name);
      if (entry.isDirectory()) walk(at);
      else if (entry.name.endsWith('.rs')) {
        // a build script reads files by path at build time; any other source only through an include macro
        const reads = line => NOT_BUILT_NAMES.some(name => line.includes(name)) && (entry.name === 'build.rs' || /\binclude(_str|_bytes)?!/.test(line));
        if (fs.readFileSync(at, 'utf8').split('\n').some(reads)) naming.push(path.relative(core, at));
      }
    }
  };
  walk(core);
  assert.deepEqual(naming, []);
});
