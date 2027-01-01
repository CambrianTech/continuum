import test from 'node:test';
import assert from 'node:assert/strict';
import { readdir, readFile } from 'node:fs/promises';
import { runPublication } from '../core-binaries-hourly.mjs';
import { legs, matrixFor, platforms, runName } from '../publication-legs.mjs';

const sha = '0123456789abcdef0123456789abcdef01234567';
const oldKey = 'b'.repeat(40);
const [ARM, INTEL, WINDOWS] = platforms;
const repo = 'Example/repo';
const running = (platform, key = oldKey, patch = {}) =>
  ({ id: 90, event: 'workflow_dispatch', status: 'in_progress', display_title: runName(platform, key), ...patch });

/** GitHub as admission reads it: `releases` says which platforms each key is published for. */
function source({ releases = {}, runs = [], self = null, stale = null, fail = null } = {}) {
  const calls = [];
  const api = async (path, options = {}) => {
    calls.push({ path, options });
    if (fail && path.includes(fail)) throw new Error('HTTP 503');
    if (path.endsWith('/commits/canary')) return { sha };
    if (path.endsWith('/actions/runs/17')) return self;
    if (path.includes('/runs?')) return { workflow_runs: self ? [self, ...runs] : runs };
    if (path.endsWith('/dispatches')) return null;
    const tag = path.match(/\/releases\/tags\/canary-(\w+)$/)?.[1];
    const keys = Object.keys(releases);
    if (tag) {
      const at = keys.findIndex(key => key.startsWith(tag));
      if (at < 0) return null;
      return { assets: releases[keys[at]].flatMap(platform => ['.tar.gz', '.tar.gz.sha256', '.json'].map((suffix, offset) =>
        ({ name: `continuum-core-${platform}${suffix}`, size: 10, id: at * 100 + platforms.indexOf(platform) * 10 + offset }))) };
    }
    const asset = Number(path.match(/\/releases\/assets\/(\d+)$/)?.[1]);
    if (Number.isInteger(asset)) {
      const platform = platforms[Math.floor((asset % 100) / 10)];
      return { git_sha: stale === platform ? 'stale' : keys[Math.floor(asset / 100)], platform,
        archive: `continuum-core-${platform}.tar.gz`, sha256: 'a'.repeat(64) };
    }
    throw new Error(`unexpected request ${path}`);
  };
  const dispatched = () => calls.filter(call => call.options.method === 'POST').map(call => call.options.body);
  return { api, calls, dispatched, run: (receipt = null, dryRun = false, resolve = async () => sha) =>
    runPublication(api, repo, dryRun, resolve, receipt) };
}
const asked = (...of) => of.map(platform => ({ ref: 'canary', inputs: { build_key: sha, platform } }));

test('an unpublished canary is dispatched once for each platform; a dry run dispatches nothing', async () => {
  const live = source();
  assert.ok((await live.run()).every(plan => plan.dispatched && plan.sha === sha));
  assert.deepEqual(live.dispatched(), asked(...platforms));
  const dry = source();
  assert.ok((await dry.run(null, true)).every(plan => plan.action === 'dispatch' && !plan.dispatched));
  assert.deepEqual(dry.dispatched(), []);
});

// what this catches (card 6f092e12): a Mac's next build waiting for the Windows build of the last
// commit, up to 204 minutes on 2026-12-27, for a leg that takes 45 to 81.
test('a platform waits only on its own running build', async () => {
  const windowsBusy = source({ runs: [running(WINDOWS)] });
  await windowsBusy.run();
  assert.deepEqual(windowsBusy.dispatched(), asked(ARM, INTEL));
  for (const status of ['queued', 'in_progress', 'waiting']) {
    const allBusy = source({ runs: platforms.map(platform => running(platform, oldKey, { status })) });
    await allBusy.run();
    assert.deepEqual(allBusy.dispatched(), []);
  }
  const ended = source({ runs: [running(ARM, oldKey, { status: 'completed' })] });
  await ended.run();
  assert.deepEqual(ended.dispatched(), asked(...platforms));
});

test('a run whose name says no platform may be building any, so every platform waits for it', async () => {
  for (const display_title of ['core-binaries', undefined, 'core-binaries linux-x86_64 ' + oldKey]) {
    const unnamed = source({ runs: [running(ARM, oldKey, { display_title })] });
    await unnamed.run();
    assert.deepEqual(unnamed.dispatched(), []);
  }
});

test('a published platform is skipped and a stale manifest is built again, each for itself', async () => {
  const part = source({ releases: { [sha]: [ARM, INTEL] } });
  await part.run();
  assert.deepEqual(part.dispatched(), asked(WINDOWS));
  const stale = source({ releases: { [sha]: platforms }, stale: INTEL });
  await stale.run();
  assert.deepEqual(stale.dispatched(), asked(INTEL));
  const all = source({ releases: { [sha]: platforms } });
  await all.run();
  assert.deepEqual(all.dispatched(), []);
});

test('a docs-only tip publishes its build key, and nothing uncertain dispatches', async () => {
  const key = 'a'.repeat(40);
  const docs = source();
  await docs.run(null, false, async tip => { assert.equal(tip, sha); return key; });
  assert.ok(docs.dispatched().every(body => body.inputs.build_key === key));
  const refused = source();
  await assert.rejects(refused.run(null, false, async () => { throw new Error('unreadable history'); }), /unreadable history/);
  assert.deepEqual(refused.dispatched(), []);
  for (const fail of ['/commits/canary', '/runs?', '/releases/tags/']) {
    const down = source({ fail });
    await assert.rejects(down.run(), /HTTP 503/);
    assert.deepEqual(down.dispatched(), []);
  }
});

test('a dispatch builds the one platform it names, a pull request builds them all', () => {
  assert.deepEqual(matrixFor('pull_request', ''), { include: legs });
  for (const leg of legs) assert.deepEqual(matrixFor('workflow_dispatch', leg.platform), { include: [leg] });
  for (const platform of ['', undefined, 'linux-x86_64']) assert.throws(() => matrixFor('workflow_dispatch', platform), /names one published platform/);
});

test('cron, successful canary checks and publication completion share admission and protect active builds', async () => {
  const workflow = await readFile(new URL('../../../.github/workflows/core-binaries-hourly.yml', import.meta.url), 'utf8');
  const publisher = await readFile(new URL('../../../.github/workflows/core-binaries.yml', import.meta.url), 'utf8');
  const revision = await readFile(new URL('../../../.github/actions/build-revision/action.yml', import.meta.url), 'utf8');
  assert.match(workflow, /cron: '23 \* \* \* \*'/);
  assert.match(workflow, /workflow_run:\r?\n    workflows: \['Continuum Rust Tests'\]\r?\n    types: \[completed\]\r?\n    branches: \[canary\]/);
  assert.match(workflow, /workflow_run\.conclusion == 'success'/);
  assert.match(workflow, /workflow_run\.event == 'push'/);
  assert.match(workflow, /workflow_run\.name == 'Continuum Rust Tests' &&\s+github\.event\.workflow_run\.event == 'push'/);
  assert.doesNotMatch(workflow, /workflow_run\.name == 'core-binaries'/);
  assert.match(publisher, /needs: \[build, publish-check, publish-script-test\]/);
  assert.match(publisher, /success\(\) && github.event_name == 'workflow_dispatch'/);
  assert.match(publisher, /group: core-binaries-hourly-dispatch/);
  assert.match(publisher, /PUBLICATION_COMPLETION_KEY: \$\{\{ inputs.build_key \}\}/);
  assert.match(publisher, /PUBLICATION_COMPLETION_PLATFORM: \$\{\{ inputs.platform \}\}/);
  // each platform has a group, a name and a matrix of its own, all from the one list
  assert.match(publisher, /group: core-binaries-\$\{\{ github.head_ref \|\| github.ref \}\}-\$\{\{ inputs.platform \|\| 'all' \}\}/);
  assert.ok(publisher.includes("format('core-binaries {0} {1}', inputs.platform, inputs.build_key)"));
  assert.equal(runName('{0}', '{1}'), 'core-binaries {0} {1}');
  assert.ok(publisher.includes(`options: [${platforms.join(', ')}]`));
  assert.ok(publisher.includes('matrix: ${{ fromJSON(needs.publication-scope.outputs.matrix) }}'));
  assert.ok(platforms.includes(publisher.match(/ && inputs.platform == '([^']+)' \}\}\n    runs-on: ubuntu-latest/)?.[1]), 'one platform prunes');
  assert.match(workflow, /workflow_run\.head_branch == 'canary'/);
  assert.match(workflow, /workflow_run\.head_repository\.full_name == github\.repository/);

  assert.match(workflow, /ref: canary/);
  assert.match(workflow, /CORE_BINARIES_HOURLY_ENABLED == 'true'/);
  assert.match(workflow, /default: true/);
  assert.match(workflow, /cancel-in-progress: false/);
  assert.doesNotMatch(publisher, /^  push:/m);
  assert.match(publisher, /cancel-in-progress: \$\{\{ github.event_name == 'pull_request' \}\}/);
  assert.match(publisher, /workflow_dispatch:/);
  // the pin has one owner, and every job that compiles hands it the dispatched key
  assert.match(revision, /git checkout --detach "\$BUILD_KEY"/);
  const pins = publisher.split('uses: ./.github/actions/build-revision').slice(1);
  assert.equal(pins.length, 2);
  for (const pin of pins) assert.match(pin, /^\s+with:\s+build_key: \$\{\{ [^}]*build_key[^}]* \}\}/);
  assert.match(publisher, /GITHUB_SHA="\$BUILD_SHA" bash/);
  assert.match(publisher, /GITHUB_SHA="\$BUILD_KEY" bash/);
});

const completion = { runId: 17, attempt: 2, key: oldKey, platform: ARM };
const finishing = (patch = {}) => running(ARM, oldKey, { id: 17, run_attempt: 2, head_branch: 'canary',
  path: '.github/workflows/core-binaries.yml', repository: { full_name: repo }, head_repository: { full_name: repo }, ...patch });

test('a finishing build is followed by its own platform\'s next while the others go on', async () => {
  const next = source({ self: finishing(), releases: { [oldKey]: [ARM] }, runs: [running(INTEL), running(WINDOWS)] });
  await next.run(completion);
  assert.deepEqual(next.dispatched(), asked(ARM));
  const second = source({ self: finishing(), releases: { [oldKey]: [ARM] }, runs: [running(ARM, sha, { id: 18, status: 'queued' }), running(INTEL), running(WINDOWS)] });
  await second.run(completion);
  assert.deepEqual(second.dispatched(), [], 'its next is queued already');
});

test('a handoff refuses partial publication, another platform\'s run, a stale attempt and a foreign run', async () => {
  const releases = { [oldKey]: [ARM] };
  const refused = [{ self: finishing(), releases: { [oldKey]: [INTEL, WINDOWS] } }, { self: finishing(), releases, stale: ARM },
    { self: finishing(), releases, fail: '/actions/runs/17' },
    ...[{ id: 18 }, { run_attempt: 1 }, { event: 'pull_request' }, { status: 'completed' }, { display_title: runName(WINDOWS, oldKey) },
      { display_title: runName(ARM, sha) }, { path: '.github/workflows/unrelated.yml' }, { head_branch: 'feature' },
      { repository: { full_name: 'Foreign/repo' } }, { head_repository: null }].map(patch => ({ self: finishing(patch), releases }))];
  for (const options of refused) {
    const invalid = source(options);
    await assert.rejects(invalid.run(completion));
    assert.deepEqual(invalid.dispatched(), []);
  }
  for (const patch of [{ runId: NaN }, { attempt: 0 }, { key: 'short' }, { platform: 'linux-x86_64' }]) {
    const invalid = source({ self: finishing(), releases });
    await assert.rejects(invalid.run({ ...completion, ...patch }), /malformed/);
    assert.equal(invalid.calls.length, 0);
  }
});

// what this catches: a job with no limit of its own in the publication path. GitHub's is six hours, and one hung checkout
// held the single admission, and every platform's next build, for three (2026-12-28, run 52404521627).
const unlimited = workflow => {
  const text = workflow.replace(/\r\n/g, '\n');
  const jobs = text.slice(text.search(/^jobs:/m)).split(/\n(?= {2}[A-Za-z_][\w-]*:[ \t]*(?:#.*)?\n)/).slice(1);
  assert.ok(jobs.length >= 2, `${jobs.length} jobs read`);
  return jobs.filter(job => !/\n {4}timeout-minutes: *\S/.test(job)).map(job => job.trim().split(':')[0]);
};
test('every job that publishes or admits a core ends by its own limit', async () => {
  for (const file of ['core-binaries', 'core-binaries-hourly']) {
    const text = (await readFile(new URL(`../../../.github/workflows/${file}.yml`, import.meta.url), 'utf8')).trimEnd() + '\n';
    assert.deepEqual(unlimited(text), [], file);
    assert.deepEqual(unlimited(text.replace(/\r?\n/g, '\r\n')), [], `${file}, a Windows checkout`);
    const added = `${text}  test_2: # no limit\n    runs-on: ubuntu-latest\n    steps:\n      - run: 'true'\n`;
    assert.deepEqual(unlimited(added), ['test_2'], file);
  }
});

// what this catches: a workflow that saves a cache from a pull request. Only that pull request can read it, the repository
// has 10 GB for all of them, and canary's are evicted for it (2026-12-29: the Windows CLI compiled 723 crates again).
const savesFromPulls = workflow => {
  const text = workflow.replace(/\r\n/g, '\n');
  const on = text.slice(text.search(/^on:/m), text.search(/^jobs:/m));
  return /^ {2}pull_request(_target)?:/m.test(on) ? unguardedSaves(text) : [];
};
const unguardedSaves = source => {
  const text = source.replace(/\r\n/g, '\n');
  return text.split(/\n(?= *- (?:name|uses|id|if|run):)/)
    .filter(step => /^ *(?:- )?uses: *(?:Swatinem\/rust-cache|actions\/cache(?:\/save)?)@/m.test(step))
    .filter(step => !/^ *(?:- )?(?:save-if|if): .*github\.event_name != 'pull_request'/m.test(step))
    .map(step => step.trim().split('\n')[0]);
};
test('no workflow saves a cache from a pull request', async () => {
  const dir = new URL('../../../.github/workflows/', import.meta.url);
  const files = (await readdir(dir)).filter(file => file.endsWith('.yml'));
  let saving = 0;
  for (const file of files) {
    const text = await readFile(new URL(file, dir), 'utf8');
    assert.deepEqual(savesFromPulls(text), [], file);
    const unguarded = text.replace(/^ *save-if: .*\r?\n/gm, '');
    if (unguarded !== text) {
      saving += 1;
      assert.notDeepEqual(savesFromPulls(unguarded), [], `${file} without its save-if`);
    }
  }
  assert.ok(saving >= 5, `${saving} workflows carry the guard`);
});
// An action cannot see which workflow will call it, so every save in one is guarded (Aris on #6735: an apt archive behind an
// input no pull request sets today).
test('no action saves a cache from a pull request', async () => {
  const dir = new URL('../../../.github/actions/', import.meta.url);
  let saves = 0;
  for (const name of await readdir(dir)) {
    const text = await readFile(new URL(`${name}/action.yml`, dir), 'utf8');
    assert.deepEqual(unguardedSaves(text), [], name);
    saves += unguardedSaves(text.replaceAll("github.event_name != 'pull_request'", 'true')).length;
  }
  assert.ok(saves >= 1, 'the guard is what keeps them out');
});
