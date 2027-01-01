const { test } = require('node:test');
const assert = require('node:assert/strict');
const { family, budget } = require('../ci-cache-budget.cjs');

const REF = 'refs/heads/canary';
const cache = (key, gb, last_accessed_at, ref = REF) => ({ id: key, key, size_in_bytes: gb * 1e9, created_at: last_accessed_at, last_accessed_at, ref });

// what this catches: two commits of one cache counted as two caches that must both stay (a false
// failure), or two different caches merged into one family (an overrun that passes).
test('a family is a key without its commit, hash and version tail', () => {
  assert.equal(family('native-cc-portable-ubuntu26-X64-8eb5d683b6316c48-c9d0137b21d95377'), 'native-cc-portable-ubuntu26-X64');
  assert.equal(family(`continuum-rust-target-v4-portable-Linux-X64-8eb5d683b6316c48-${'a'.repeat(40)}`), 'continuum-rust-target-v4-portable-Linux-X64');
  assert.equal(family('apt-debs-ubuntu26-94487700deba542f-20261220.41.1'), 'apt-debs-ubuntu26');
  assert.notEqual(family('v0-rust-core-binaries-windows-x86_64-cli-windows-cli-Windows_NT-x64-b9aa11cc'), family('v0-rust-core-binaries-macos-arm64-build-Darwin-arm64-0958339b-c91e4d3a'));
});

const TARGET = `target-Linux-X64-${'b'.repeat(40)}`;
const old = cache(`target-Linux-X64-${'a'.repeat(40)}`, 5, '2027-01-01T02:00:00Z');
const windows = cache('windows-build-0958339b', 2, '2027-01-01T01:00:00Z');

// what this catches: the fault of 2027-01-01, a target cache that alone exceeds the allowance
// and evicts every other cache, passing unreported.
test('a cache larger than the allowance is refused', () => {
  const over = budget([old, windows], REF, { [TARGET]: 12256983763 });
  assert.deepEqual([over.fits, over.evicted.map(c => c.key), over.lost.map(c => c.key)], [false, [windows.key], [windows.key]]);
});

// what this catches: Codex's case on #6785 (a8f304f3): Windows 2 GB least recently used, the old
// target 5 GB, a new target 5 GB under another key. Counted as a working set that is 7 GB and
// fits; saved beside the old target it is 12 GB and Windows goes first. The old entry is replaced
// before the save, and the peak is then what is counted.
test('the entry a save replaces is named, and the peak is counted without it', () => {
  const result = budget([old, windows], REF, { [TARGET]: 5 * 1e9 });
  assert.deepEqual([result.superseded.map(c => c.id), result.peak, result.evicted.length, result.fits], [[old.id], 7e9, 0, true]);
});

// what this catches: the allowance read as this branch's alone, or eviction read as taking another
// ref's caches first. It takes the least recently used, and a pull request's cache can outlive ours.
test('every ref counts toward the peak, and eviction follows last use across refs', () => {
  const stale = cache('pr-cache-0958339b', 4, '2026-12-31T00:00:00Z', 'refs/pull/1/merge');
  const fresh = cache('pr-cache-1958339b', 4, '2027-01-01T03:00:00Z', 'refs/pull/2/merge');
  const harmless = budget([old, windows, stale], REF, { [TARGET]: 5 * 1e9 });
  assert.deepEqual([harmless.peak, harmless.evicted.map(c => c.key), harmless.fits], [11e9, [stale.key], true], 'an older pull-request cache goes first');
  const harmful = budget([old, windows, fresh], REF, { [TARGET]: 5 * 1e9 });
  assert.deepEqual([harmful.evicted.map(c => c.key), harmful.lost.map(c => c.key), harmful.fits], [[windows.key], [windows.key], false], 'Windows is older than the pull-request cache and is lost');
  assert.equal(budget([cache('one-0958339b', 10, '2027-01-01T00:00:00Z')], REF).fits, true, 'exactly the allowance fits');
});

// what this catches: the compiler cache, whose key is the same on every push, deleted before a
// save that the cache action then skips (Codex on c5c52101): the node is left with none.
test('a key that already exists is not saved, replaces nothing, and counts once', () => {
  const native = cache('native-cc-ubuntu26-X64-8eb5d683b6316c48', 0.5, '2027-01-01T02:24:00Z');
  const result = budget([native, windows], REF, { [native.key]: 0.6 * 1e9 });
  assert.deepEqual([result.superseded, result.peak, result.fits], [[], 2.5e9, true]);
});
