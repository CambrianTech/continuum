const { test } = require('node:test');
const assert = require('node:assert/strict');
const path = require('node:path');
const { selectChecks, readWorkspace, readPolicy, deriveCrates, publishedBinaries, TESTED_CRATES, TEST_FEATURES, LIB_TESTS, RESTORES_TARGET } = require('../ci-change-scope.cjs');
const ALL = { crates: TESTED_CRATES, cli: true };
const NONE = { crates: [], cli: false };
const select = (...paths) => {
  const { rust, installer, publication } = selectChecks(paths.map(filename => ({ filename })));
  return { rust, installer, publication };
};

// Tested crates a kernel change does not reach: the floor (base, host, git, service, saved-state) and
// the leaves that depend on nothing in the workspace (the codec continuum-context, the flow
// continuum-flow, the proving ground's types continuum-proving-types, selection's floor continuum-contest, a
// frame's surface descriptors continuum-frame).
const BELOW_KERNEL = ['continuum-workspec', 'continuum-frame', 'continuum-frame-graph', 'continuum-frame-block', 'continuum-frame-exec', 'continuum-base', 'continuum-host', 'continuum-blocks', 'continuum-pass', 'continuum-git', 'continuum-service', 'continuum-saved-state', 'continuum-context', 'continuum-flow', 'continuum-contest', 'continuum-proving-types', 'continuum-persona-engine', 'continuum-persona-llama', 'continuum-sage', 'step-replay', 'continuum-fetch', 'continuum-types', 'continuum-machine'];
// continuum-fetch sits on continuum-host alone (durable::Partial keeps what it fetched).
// continuum-workspec (the work spec's proof part) depends on nothing in the workspace.
// continuum-sage is under the kernel (the kernel's disk relief is a SAGE component); step-replay reads captures
// on continuum-base alone: neither depends on the kernel or the CLI lifecycle.

test('installer repairs run installer checks without unrelated Rust builds', () => {
  for (const file of ['install.ps1', 'tools/scripts/lib/install-common.ps1', 'tools/scripts/lib/win-modules.ps1', 'tools/scripts/lib/win-engine.ps1', 'tools/scripts/lib/windows-engine-receipt.ps1', 'tools/scripts/lib/windows-service.ps1', 'tools/scripts/lib/windows-media-reconciliation.ps1', 'tools/scripts/lib/windows-elevation.ps1', 'tools/scripts/tests/windows-process.test.ps1', 'tools/scripts/tests/windows-airc-download.test.ps1', 'tools/scripts/tests/windows-xz.test.ps1', 'tools/scripts/sync-windows-bootstrap.ps1'])
    assert.deepEqual(select(file), { rust: false, installer: true, publication: true });
});
test('unknown, Rust, dependency, workflow and genome inputs retain full gates', () => {
  for (const file of ['core/continuum-core/src/lib.rs', 'Cargo.lock', 'Cargo.toml', '.github/workflows/continuum-rust-tests.yml', 'docs/genome/recipe.md', 'new-installer.ps1', 'tools/scripts/ci-change-scope.cjs'])
    assert.deepEqual(select(file), { rust: true, installer: true, publication: true });
});
test('rename sources cannot hide a Rust deletion in docs', () => {
  assert.deepEqual(selectChecks([{ filename: 'docs/old.md', previous_filename: 'core/old.rs' }]), { rust: true, installer: true, publication: true, ...ALL, bins: {}, examples: {} });
});
test('missing or malformed change evidence runs full gates', () => {
  for (const files of [null, undefined, [], [{}]]) assert.deepEqual(selectChecks(files), { rust: true, installer: true, publication: true, ...ALL, bins: {}, examples: {} });
});
test('mixed changes retain all affected checks', () => {
  assert.deepEqual(select('docs/setup.md', 'install.ps1'), { rust: false, installer: true, publication: true });
  assert.deepEqual(select('install.ps1', 'core/lib.rs'), { rust: true, installer: true, publication: true });
  assert.deepEqual(select('docs/setup.md'), { rust: false, installer: false, publication: true });
});

const publisher = '.github/workflows/core-binaries.yml';
const gate = "${{ !cancelled() && needs.publication-scope.outputs.publication != 'false' }}";
const workflow = () => ({ name: 'core-binaries', on: { push: { branches: ['canary'] } },
  permissions: { contents: 'write' }, concurrency: { 'cancel-in-progress': false },
  jobs: { build: { 'runs-on': 'ubuntu-latest', steps: [{ run: 'cargo build' }] },
    'publish-check': { needs: 'build', steps: [{ run: 'publish' }] } } });
const evidence = (before = workflow(), after = workflow()) => ({ eventName: 'pull_request', complete: true,
  publicationBefore: before, publicationAfter: after });
const publication = (paths, proof) => selectChecks(paths.map(filename => ({ filename })), proof).publication;

test('scheduler-only changes skip artifacts but manual and incomplete evidence build', () => {
  assert.equal(publication(['.github/workflows/core-binaries-hourly.yml'], evidence()), false);
  assert.equal(publication(['tools/scripts/core-binaries-hourly.mjs'], evidence()), false);
  for (const proof of [{}, { eventName: 'workflow_dispatch', complete: true }, { eventName: 'pull_request', complete: false }]) {
    assert.equal(publication([publisher], proof), true);
  }
});

test('trigger-only changes and exact selector wiring skip artifact compilation', () => {
  const before = workflow(); const after = workflow();
  after.on = { workflow_dispatch: null };
  after.jobs['publication-scope'] = { steps: [{ run: 'node --test selector' }] };
  after.jobs.build.needs = 'publication-scope'; after.jobs.build.if = gate;
  assert.equal(publication([publisher, 'docs/activation.md', 'core/continuum-cli-lifecycle/src/prebuilt_artifact/tests.rs'], evidence(before, after)), false);
});

test('protected publication configuration, packages and unknown paths require artifacts', () => {
  const changes = [w => w.jobs.build.steps.push({ run: 'changed compile' }),
    w => w.jobs.build['runs-on'] = 'windows-latest', w => w.env = { FEATURES: 'new' },
    w => w.permissions.contents = 'read', w => w.concurrency['cancel-in-progress'] = true,
    w => w.jobs['publish-check'].steps[0].run = 'different publish',
    w => w.jobs.build.if = 'false', w => w.jobs.build.needs = 'other'];
  for (const change of changes) { const after = workflow(); change(after);
    assert.equal(publication([publisher], evidence(workflow(), after)), true); }
  for (const path of ['tools/scripts/lib/core-features.sh', 'tools/scripts/shared/cargo-features.sh',
    'tools/scripts/tests/publish-core-package.test.sh', 'core/src/lib.rs', 'Cargo.lock', 'unknown']) {
    assert.equal(publication([publisher, path], evidence()), true);
  }
  assert.equal(selectChecks([{ filename: 'docs/moved.md', previous_filename: 'core/lib.rs' }], evidence()).publication, true);
});

test('each side of the CUDA binding independently requires a binary build', () => {
  for (const path of ['core/vendor/llama.cpp', 'core/llama/src/cuda_frame.rs']) {
    assert.equal(publication([path], evidence()), true, path);
  }
});

test('missing or malformed publication source cannot prove a skip', () => {
  for (const invalid of [undefined, null, [], {}, { jobs: {} }]) {
    assert.equal(publication([publisher], { ...evidence(), publicationAfter: invalid }), true);
  }
  assert.equal(selectChecks([{ filename: publisher, previous_filename: 12 }], evidence()).publication, true);
});

// A PR adding a crate no published binary compiles skips the three platforms of binaries
// (#5727, #5729: each new leaf crate edited this test, so the publisher ran, and its other paths
// forced the build). Only a provable addition skips: the closure is read from the publisher's own
// --bin list and the workspace graph; a patch that changes anything else builds.
const bins = { bins: ['server'], manifests: [] };
const graph = { crates: [
  { name: 'core', dir: 'core/core', deps: ['core/kernel'], bins: [{ name: 'server', path: 'src/main.rs' }] },
  { name: 'kernel', dir: 'core/kernel', deps: [], bins: [] },
  { name: 'leaf', dir: 'core/leaf', deps: ['core/kernel'], bins: [] },
] };
const addsMember = { filename: 'Cargo.toml', patch: '@@ -10,6 +10,7 @@\n     "core/kernel",\n+    "core/leaf",\n     "core/core",' };
const addsLock = { filename: 'Cargo.lock', patch: '@@ -1,3 +1,10 @@\n+[[package]]\n+name = "leaf"\n+version = "0.1.0"\n+dependencies = [\n+ "kernel",\n+]\n+\n [[package]]' };
const leafPR = [{ filename: 'core/leaf/src/lib.rs' }, { filename: 'core/leaf/Cargo.toml' }, addsMember, addsLock,
  { filename: 'tools/scripts/tests/ci-change-scope.test.cjs' }];
const proof = { eventName: 'pull_request', complete: true, workspace: graph, binaries: bins };

test('a new crate no published binary compiles skips the binaries, and only a provable one', () => {
  assert.equal(selectChecks(leafPR, proof).publication, false, 'a leaf crate, its member line and its lock block');
  const builds = (files, why) => assert.equal(selectChecks(files, proof).publication, true, why);
  builds([...leafPR, { filename: 'core/kernel/src/lib.rs' }], 'a crate the binary compiles');
  builds([{ filename: 'core/leaf/src/lib.rs' }, { ...addsLock, patch: addsLock.patch + '\n+source = "registry+https://github.com/rust-lang/crates.io-index"' }], 'a new external crate in the lock');
  builds([{ filename: 'core/leaf/src/lib.rs' }, { ...addsLock, patch: addsLock.patch + '\n-version = "1.0.0"' }], 'a lock line changed');
  builds([{ filename: 'core/leaf/src/lib.rs' }, { ...addsMember, patch: addsMember.patch + '\n+[profile.release]' }], 'a manifest change beyond member lines');
  builds([{ filename: 'core/leaf/src/lib.rs' }, { filename: 'Cargo.lock' }], 'a lock diff too large to carry its patch');
  assert.equal(selectChecks(leafPR, { ...proof, binaries: { bins: ['missing'], manifests: [] } }).publication, true, 'a binary whose owner is unknown');
  assert.equal(selectChecks(leafPR, { ...proof, eventName: 'workflow_dispatch' }).publication, true, 'outside a pull request');
});

test('the real publisher names binaries every one of which has an owner in the workspace', () => {
  const real = publishedBinaries(repo);
  assert.ok(real.bins.includes('continuum-core-server') && real.manifests.includes('core/livekit-bridge'), JSON.stringify(real));
  const files = [{ filename: 'core/continuum-core/src/lib.rs' }];
  const realProof = { eventName: 'pull_request', complete: true, workspace: readWorkspace(repo), binaries: real, root: repo };
  assert.equal(selectChecks(files, realProof).publication, true, 'the core itself is in the closure');
});

// The crate scope reads the real workspace, so a new member or dependency edge is covered
// the moment it lands in a Cargo.toml: nothing here lists who depends on whom.
const repo = path.resolve(__dirname, '../../..');
const workspace = readWorkspace(repo);
const scope = (paths, eventName = 'pull_request') => {
  const { crates, cli } = selectChecks(paths.map(filename => ({ filename })), { eventName, workspace });
  return { crates, cli };
};
const crates = (...names) => ({ crates: TESTED_CRATES.filter(n => names.includes(n)), cli: false });

test('every tested crate is a workspace member, and the graph names the cut crates', () => {
  const names = workspace.crates.map(c => c.name);
  for (const name of TESTED_CRATES) assert.ok(names.includes(name), name);
  const mind = workspace.crates.find(c => c.name === 'continuum-mind');
  for (const dep of ['core/continuum-academy', 'core/continuum-hands', 'core/continuum-live', 'core/continuum-kernel', 'core/continuum-perception', 'core/continuum-genome']) assert.ok(mind.deps.includes(dep), dep);
});

test('a crate-local change runs that crate and every crate that depends on it', () => {
  assert.deepEqual(scope(['core/continuum-mind/src/persona/unified.rs']), crates('continuum-mind', 'continuum-dreaming', 'continuum-grid', 'continuum-serving', 'continuum-core'));
  assert.deepEqual(scope(['core/continuum-core/src/modules/chat.rs']), crates('continuum-core'));
  assert.deepEqual(scope(['core/continuum-hands/src/lib.rs']), crates('continuum-hands', 'continuum-cognition', 'continuum-academy', 'continuum-mind', 'continuum-dreaming', 'continuum-grid', 'continuum-serving', 'continuum-core'));
  const aboveLive = ['continuum-live', 'continuum-perception', 'continuum-cognition', 'continuum-academy', 'continuum-mind', 'continuum-dreaming', 'continuum-grid', 'continuum-serving', 'continuum-core'];
  assert.deepEqual(scope(['core/continuum-live/src/lib.rs']), crates(...aboveLive));
  assert.deepEqual(scope(['core/continuum-perception/src/lib.rs']), crates('continuum-perception', 'continuum-cognition', 'continuum-academy', 'continuum-mind', 'continuum-dreaming', 'continuum-grid', 'continuum-serving', 'continuum-core'));
  // capture's S5 replay frames lessons with genome's learn_messages (a dev-dependency), so capture and the crates on it run too.
  assert.deepEqual(scope(['core/continuum-genome/src/lib.rs']), crates('continuum-genome', 'continuum-vitals', 'continuum-capture', 'continuum-cognition', 'continuum-academy', 'continuum-gateway', 'continuum-mind', 'continuum-dreaming', 'continuum-grid', 'continuum-serving', 'continuum-core'));
  assert.deepEqual(scope(['core/continuum-memory/src/lib.rs']), crates('continuum-memory', 'continuum-cognition', 'continuum-academy', 'continuum-mind', 'continuum-dreaming', 'continuum-grid', 'continuum-serving', 'continuum-core'));
  assert.deepEqual(scope(['core/continuum-experience/src/lib.rs']), crates('continuum-experience', 'continuum-rooms', 'continuum-vitals', 'continuum-capture', 'continuum-cognition', 'continuum-academy', 'continuum-gateway', 'continuum-mind', 'continuum-dreaming', 'continuum-grid', 'continuum-serving', 'continuum-core'));
  assert.deepEqual(scope(['core/continuum-cognition/src/lib.rs']), crates('continuum-cognition', 'continuum-academy', 'continuum-mind', 'continuum-dreaming', 'continuum-grid', 'continuum-serving', 'continuum-core'));
  // The plan's executor (continuum-frame-exec) is a leaf on it: it runs too, and nothing below the kernel beside it.
  assert.deepEqual(scope(['core/continuum-frame-graph/src/lib.rs']), crates('continuum-frame-graph', 'continuum-frame-exec', ...aboveLive));
  const belowMind = crates('continuum-engine', 'continuum-vitals', 'continuum-prompt', 'continuum-capture', 'continuum-models', 'continuum-genome', 'continuum-cognition', 'continuum-academy', 'continuum-mind', 'continuum-dreaming', 'continuum-grid', 'continuum-serving', 'continuum-core', 'continuum-gateway');
  assert.deepEqual(scope(['core/continuum-engine/src/lib.rs']), belowMind);
  // The floor crates (base, host, git) sit below the kernel: a kernel change runs everything above them.
  const aboveFloor = TESTED_CRATES.filter(n => !BELOW_KERNEL.includes(n));
  // A request names the activity its turn is of, so the shared types sit on the persona engine and the kernel on
  // them: a change to it runs its llama tier, the types and everything above the kernel.
  assert.deepEqual(scope(['core/continuum-persona-engine/src/persona/unit.rs']), crates(...aboveFloor, 'continuum-types', 'continuum-persona-engine', 'continuum-persona-llama'));
  assert.deepEqual(scope(['core/continuum-types/src/ai/types.rs']), crates(...aboveFloor, 'continuum-types'));
  assert.deepEqual(scope(['core/continuum-kernel/src/lib.rs']), { crates: aboveFloor, cli: false });
  // A floor change runs the floor crate and every crate built on it.
  assert.deepEqual(scope(['core/continuum-host/src/durable/mod.rs']), { crates: TESTED_CRATES.filter(n => !['continuum-workspec', 'continuum-frame', 'continuum-frame-graph', 'continuum-base', 'continuum-service', 'continuum-flow', 'continuum-contest', 'continuum-proving-types', 'continuum-persona-engine', 'continuum-sage', 'step-replay'].includes(n)), cli: true });
  // continuum-git is used by hands (a citizen's git) and core (the deploy tree): both run, and every crate above hands.
  assert.deepEqual(scope(['core/continuum-git/src/index_lock.rs']), crates('continuum-git', 'continuum-hands', 'continuum-cognition', 'continuum-academy', 'continuum-mind', 'continuum-dreaming', 'continuum-grid', 'continuum-serving', 'continuum-core'));
  // Untested crates reach the tested ones through the graph: llama -> engine -> ...; the model registry is built
  // on llama too (it measures resident weight bytes through its planner), and plasticity on the registry.
  assert.deepEqual(scope(['core/llama/src/lib.rs']), crates(...belowMind.crates, 'continuum-persona-llama', 'continuum-model-registry', 'continuum-plasticity'));
  assert.deepEqual(scope(['core/continuum-mind/src/a.rs', 'core/continuum-live/src/b.rs']), crates('continuum-live', 'continuum-perception', 'continuum-cognition', 'continuum-academy', 'continuum-mind', 'continuum-dreaming', 'continuum-grid', 'continuum-serving', 'continuum-core'));
  // A crate's own manifest is that crate's change; a rename counts both ends.
  assert.deepEqual(scope(['core/continuum-hands/Cargo.toml']), crates('continuum-hands', 'continuum-cognition', 'continuum-academy', 'continuum-mind', 'continuum-dreaming', 'continuum-grid', 'continuum-serving', 'continuum-core'));
  const { crates: moved } = selectChecks([{ filename: 'core/continuum-mind/src/x.rs', previous_filename: 'core/continuum-engine/src/x.rs' }], { eventName: 'pull_request', workspace });
  assert.ok(moved.includes('continuum-engine'));
});

test('a crate no tested crate depends on runs no crate job', () => {
  for (const file of ['core/jtag-mcp/src/main.rs', 'apps/cli/src/main.rs', 'client/continuum-client-ffi/src/lib.rs']) assert.deepEqual(scope([file]), NONE);
});

test('workspace-wide, build, vendor and unknown inputs select every crate', () => {
  for (const file of ['Cargo.lock', 'Cargo.toml', 'rust-toolchain.toml', 'core/.cargo/config.toml', '.cargo/config.toml',
    'core/continuum-core/build.rs', 'core/llama/build.rs', 'core/vendor/llama.cpp', 'core/vendor/llama.cpp/ggml/src/ggml.c',
    '.github/workflows/continuum-rust-tests.yml', 'tools/scripts/ci-change-scope.cjs', 'protocol/typescript/x.ts',
    'docs/genome/coder-eval.jsonl', 'core/README-not-md.txt', 'unknown'])
    assert.deepEqual(scope([file]), ALL, file);
  assert.deepEqual(scope(['core/continuum-mind/src/a.rs', 'Cargo.lock']), ALL);
});

test('docs, markdown and installer-only changes run no crate', () => {
  for (const file of ['docs/setup.md', 'core/continuum-mind/README.md', 'install.ps1']) assert.deepEqual(scope([file]), NONE, file);
  assert.deepEqual(scope(['docs/setup.md', 'core/continuum-mind/src/a.rs']), crates('continuum-mind', 'continuum-dreaming', 'continuum-grid', 'continuum-serving', 'continuum-core'));
});

test('CLI handoff regressions run for the CLI and lifecycle paths, or with everything', () => {
  assert.deepEqual(scope(['core/continuum-core/src/bin/continuum/reboot.rs']), { crates: ['continuum-core'], cli: true });
  assert.deepEqual(scope(['core/continuum-core/src/bin/continuum.rs']), { crates: ['continuum-core'], cli: true });
  assert.deepEqual(scope(['core/continuum-cli-lifecycle/src/lib.rs']), { crates: TESTED_CRATES.filter(n => !BELOW_KERNEL.includes(n)), cli: true });
  assert.equal(scope(['core/continuum-core/src/bin/continuum_other.rs']).cli, false);
  assert.equal(scope(['core/continuum-mind/src/a.rs']).cli, false);
});

test('a PR that touches an example builds it, and runs the tests of one declaring them', () => {
  // what this catches: a PR breaking examples/replay reaching canary uncompiled, because every
  // crate job builds only the lib (#5511, Cormac on #5611: E0425 in examples/replay/sediment.rs).
  const examples = (paths, eventName = 'pull_request') =>
    selectChecks(paths.map(filename => ({ filename })), { eventName, workspace }).examples;
  const context = workspace.crates.find(c => c.name === 'continuum-context');
  assert.ok(context.examples.some(e => e.name === 'replay' && e.test), 'replay declares test = true');
  // A module file under examples/<name>/ names the example; the implicit summarize is built, not tested.
  assert.deepEqual(examples(['core/continuum-context/examples/replay/sediment.rs', 'core/continuum-context/examples/summarize.rs']),
    { 'continuum-context': { all: ['replay', 'summarize'], tested: ['replay'] } });
  // An example whose required features the crate's test build does not enable is not selected.
  const core = workspace.crates.find(c => c.name === 'continuum-core');
  assert.ok(core.examples.some(e => e.name === 'avatar_breathe' && e.requiredFeatures.includes('avatar-3d')));
  assert.deepEqual(examples(['core/continuum-core/examples/avatar_breathe.rs'])['continuum-core'],
    TEST_FEATURES['continuum-core'].includes('avatar-3d') ? { all: ['avatar_breathe'], tested: [] } : undefined);
  // A lib change, docs and pushes build no example.
  assert.deepEqual(examples(['core/continuum-context/src/source.rs']), {});
  assert.deepEqual(examples(['docs/a.md']), {});
  assert.deepEqual(examples(['core/continuum-context/examples/replay.rs'], 'push'), {});
  // what this catches: #6283 built `--example learn_in_place` on the PR that deleted it. A deleted
  // example, or a rename's old name, is not built; a rename's new name is.
  const removed = selectChecks([{ filename: 'core/continuum-context/examples/summarize.rs', status: 'removed' }], { eventName: 'pull_request', workspace }).examples;
  assert.deepEqual(removed, {});
  const renamed = selectChecks([{ filename: 'core/continuum-context/examples/summarize.rs', previous_filename: 'core/continuum-context/examples/old_name.rs', status: 'renamed' }], { eventName: 'pull_request', workspace }).examples;
  assert.deepEqual(renamed, { 'continuum-context': { all: ['summarize'], tested: [] } });
});

test('a PR that touches a declared binary\'s own source compiles that binary', () => {
  // what this catches: a PR editing core/continuum-core/src/main.rs reaching canary with no
  // compile of continuum-core-server, because every crate job builds only the lib (card 67bf5d81).
  const bins = (paths, eventName = 'pull_request') =>
    selectChecks(paths.map(filename => ({ filename })), { eventName, workspace }).bins;
  const core = workspace.crates.find(c => c.name === 'continuum-core');
  assert.ok(core.bins.some(b => b.name === 'continuum-core-server' && b.path === 'src/main.rs'));
  assert.deepEqual(bins(['core/continuum-core/src/main.rs']), { 'continuum-core': ['continuum-core-server'] });
  assert.deepEqual(bins(['core/continuum-core/src/bin/forge_custodian.rs', 'core/continuum-core/src/main.rs']),
    { 'continuum-core': ['continuum-core-server', 'forge-custodian'] });
  // The manifest declares the bins: changing it checks every declared one but the CLI.
  assert.deepEqual(bins(['core/continuum-core/Cargo.toml'])['continuum-core'],
    core.bins.map(b => b.name).filter(name => name !== 'continuum'));
  // A lib change, the CLI (compiled by the handoff job), docs, and pushes compile no extra binary.
  assert.deepEqual(bins(['core/continuum-core/src/modules/chat.rs']), {});
  assert.deepEqual(bins(['core/continuum-core/src/bin/continuum/reboot.rs']), {});
  assert.deepEqual(bins(['docs/a.md']), {});
  assert.deepEqual(bins(['core/continuum-core/src/main.rs'], 'push'), {});
});

test('pushes to canary/main and a missing workspace run every crate', () => {
  assert.deepEqual(scope(['core/continuum-mind/src/a.rs'], 'push'), ALL);
  const { crates: c, cli } = selectChecks([{ filename: 'core/continuum-mind/src/a.rs' }], { eventName: 'pull_request' });
  assert.deepEqual({ crates: c, cli }, ALL);
  assert.deepEqual(scope(['docs/a.md'], 'push'), NONE);
});

test('a malformed workspace cannot be read as a narrower scope', () => {
  const fs = require('node:fs'); const os = require('node:os');
  const root = fs.mkdtempSync(path.join(os.tmpdir(), 'ws-'));
  fs.writeFileSync(path.join(root, 'Cargo.toml'), '[workspace]\nmembers = ["a"]\n');
  fs.mkdirSync(path.join(root, 'a'));
  fs.writeFileSync(path.join(root, 'a/Cargo.toml'), '[dependencies]\nx = 1\n');
  assert.throws(() => readWorkspace(root), /package name/);
  fs.writeFileSync(path.join(root, 'Cargo.toml'), '[workspace]\n');
  assert.throws(() => readWorkspace(root), /members/);
  fs.rmSync(root, { recursive: true });
});

test('every tested crate names the features its tests build with', () => {
  // what this catches: a crate added to TESTED_CRATES whose job and cache warm-up would build
  // it without its fixtures, or two different feature sets for the two.
  assert.deepEqual(Object.keys(TEST_FEATURES), TESTED_CRATES);
  for (const crate of TESTED_CRATES) assert.equal(typeof TEST_FEATURES[crate], 'string', crate);
});

test('a crate dropped into the workspace is tested, featured and counted with no list edited', () => {
  // what this catches: the hand-kept crate lists (review missed an entry twice on 2026-10-26,
  // #5456 and #5465): a new member must reach the matrix, its features, the generic lib-test
  // step and the warnings ratchet from `members` alone.
  const fs = require('node:fs'); const os = require('node:os');
  const root = fs.mkdtempSync(path.join(os.tmpdir(), 'ws-'));
  const crate = (dir, name, extra = '') => {
    fs.mkdirSync(path.join(root, dir), { recursive: true });
    fs.writeFileSync(path.join(root, dir, 'Cargo.toml'), `[package]\nname = "${name}"\n${extra}`);
  };
  fs.writeFileSync(path.join(root, 'Cargo.toml'), `[workspace]
members = ["core/continuum-core", "core/continuum-brand-new", "core/continuum-plain", "core/vendored-thing", "apps/cli"]
[workspace.metadata.ci]
by_nature = ["vendored-thing"]
pending = []
own_lib_test_step = ["continuum-core"]
longest_first = ["continuum-core"]
split_prefixed = []
unaudited = []
warnings_uncounted = ["continuum-plain"]
`);
  crate('core/continuum-core', 'continuum-core');
  crate('core/continuum-brand-new', 'continuum-brand-new', '[features]\ntest-fixtures = []\n');
  crate('core/continuum-plain', 'continuum-plain');
  crate('core/vendored-thing', 'vendored-thing');
  crate('apps/cli', 'cli');
  const got = deriveCrates(readWorkspace(root), readPolicy(root));
  assert.deepEqual(got.tested, ['continuum-core', 'continuum-brand-new', 'continuum-plain']);
  assert.equal(got.features['continuum-brand-new'], 'test-fixtures');
  assert.equal(got.features['continuum-plain'], '');
  assert.deepEqual(got.libTests, { 'continuum-core': false, 'continuum-brand-new': true, 'continuum-plain': true });
  assert.deepEqual(got.warned, ['continuum-core', 'continuum_core', 'continuum-brand-new', 'continuum_brand_new']);
  fs.writeFileSync(path.join(root, 'Cargo.toml'), '[workspace]\nmembers = []\n');
  assert.throws(() => readPolicy(root), /by_nature/);
  fs.rmSync(root, { recursive: true });
});

test('the real workspace derives a lib-test flag for every tested crate', () => {
  assert.deepEqual(Object.keys(LIB_TESTS), TESTED_CRATES);
  for (const own of readPolicy(repo).own_lib_test_step) assert.equal(LIB_TESTS[own], false, own);
});


test('client transport changes execute client lib tests through the CLI job', () => {
  assert.equal(scope(['client/continuum-client/src/airc_ipc.rs']).cli, true);
  assert.equal(scope(['client/continuum-client/Cargo.toml']).cli, true);
});


test('CRLF workspace comments do not become phantom crate members', () => {
  const fs = require('node:fs'); const os = require('node:os');
  const root = fs.mkdtempSync(path.join(os.tmpdir(), 'ws-crlf-'));
  fs.writeFileSync(path.join(root, 'Cargo.toml'), '[workspace]\r\nmembers = [\r\n # "core/removed"\r\n]\r\n');
  assert.deepEqual(readWorkspace(root).crates, []);
  fs.rmSync(root, { recursive: true });
});

// A PR adding a crate tests that crate, not the workspace (#6312: one new leaf crate ran all 41 crates' lib tests, 14
// to 19 minutes each, and the binaries on three platforms, because its root Cargo.toml also adds the crate's
// [workspace.dependencies] path entry). A manifest and lock edit that only adds members, and those members' path
// entries, selects no crate by itself; the new crate is selected by its own files. Anything else still selects every
// crate. (On the fixture graph, whose crates are not in TESTED_CRATES: the leaf's own files select nothing tested.)
test('a new crate selects only itself, and only a provable addition narrows', () => {
  const withEntry = { ...addsMember, patch: addsMember.patch + '\n@@ -30,2 +31,3 @@\n kernel = { path = "core/kernel" }\n+leaf = { path = "core/leaf" }' };
  const files = [{ filename: 'core/leaf/src/lib.rs' }, { filename: 'core/leaf/Cargo.toml' }, withEntry, addsLock];
  const select = (changed, eventName = 'pull_request') => selectChecks(changed, { eventName, workspace: graph }).crates;
  assert.deepEqual(select(files), [], 'the member line, its path entry and its lock block select no other crate');
  const every = extra => select([...files.filter(f => f.filename !== extra.filename), extra]);
  assert.deepEqual(every({ ...withEntry, patch: withEntry.patch + '\n+[profile.release]' }), TESTED_CRATES, 'a manifest change beyond members');
  assert.deepEqual(every({ ...withEntry, patch: withEntry.patch.replace('+leaf = { path', '+serde = { path') }), TESTED_CRATES, 'a path entry for something not a member');
  assert.deepEqual(every({ ...addsLock, patch: addsLock.patch + '\n+source = "registry+https://github.com/rust-lang/crates.io-index"' }), TESTED_CRATES, 'a new external crate in the lock');
  assert.deepEqual(every({ filename: 'Cargo.lock' }), TESTED_CRATES, 'a lock diff too large to carry its patch');
  assert.deepEqual(select(files, 'push'), TESTED_CRATES, 'after a merge every crate runs');
  assert.equal(selectChecks(leafPR.map(f => f.filename === 'Cargo.toml' ? withEntry : f), proof).publication, false, 'and the binaries skip a leaf crate with its path entry');
});

// what this catches: a crate job above the engine building cold (the 24 minute core job of #6789),
// or a crate below it paying to unpack a cache its one-minute build never needed.
test('the crates whose build reaches the engine restore the shared target cache, the others build cold', () => {
  assert.deepEqual(Object.keys(RESTORES_TARGET), TESTED_CRATES);
  for (const above of ['continuum-core', 'continuum-engine', 'continuum-mind', 'continuum-persona-llama']) assert.equal(RESTORES_TARGET[above], true, above);
  for (const below of ['continuum-kernel', 'continuum-base', 'continuum-store']) assert.equal(RESTORES_TARGET[below], false, below);
});

// what this catches: a crate's answer depending on visit order when the graph has a cycle (two
// crates naming each other, one of them also naming the engine).
test('a dependency cycle beside a route to the engine still restores, in either order', () => {
  const crate = (name, deps) => ({ name, dir: `core/${name}`, deps: deps.map(d => `core/${d}`), features: [], bins: [], examples: [] });
  const policy = { ...readPolicy(path.resolve(__dirname, '../../..')), untested: [], longest_first: [], own_lib_test_step: [], warnings_uncounted: [], unaudited: [], split_prefixed: [] };
  for (const order of [['a', 'b'], ['b', 'a']]) {
    const crates = [crate('llama', []), ...order.map(name => crate(name, name === 'a' ? ['b'] : ['a', 'llama'])), crate('c', [])];
    const got = deriveCrates({ crates }, policy).restoresTarget;
    assert.deepEqual([got.a, got.b, got.c], [true, true, false], order.join());
  }
});

// what this catches: every canary push paying for a Windows build (billed double), a pull request or
// main push treated as the saver, or a lockfile change that leaves labelled pull requests compiling cold.
test('only a canary push that changes a cache input seeds the Windows cache', () => {
  const { windowsSeedLegs, WINDOWS_LEGS } = require('../ci-change-scope.cjs');
  const canary = { eventName: 'push', ref: 'refs/heads/canary' };
  const lock = [{ filename: 'core/continuum-kernel/src/lib.rs' }, { filename: 'Cargo.lock' }];
  const seeded = windowsSeedLegs(lock, canary);
  assert.ok(seeded.length > 0 && seeded.every(leg => WINDOWS_LEGS.includes(leg)));
  assert.deepEqual(windowsSeedLegs([{ filename: 'core/continuum-kernel/src/lib.rs' }], canary), []);
  assert.deepEqual(windowsSeedLegs(lock, { eventName: 'pull_request', ref: 'refs/pull/1/merge' }), []);
  assert.deepEqual(windowsSeedLegs(lock, { eventName: 'push', ref: 'refs/heads/main' }), []);
  assert.deepEqual(windowsSeedLegs(null, canary), []);
});
