const { test } = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const { prefix, UnknownShape } = require('../ci-cache-base-steps.cjs');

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
