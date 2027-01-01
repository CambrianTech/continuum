const { test } = require('node:test');
const assert = require('node:assert/strict');
const { ALLOWANCE, family, budget } = require('../ci-cache-budget.cjs');

const REF = 'refs/heads/canary';
const cache = (key, size_in_bytes, created_at, ref = REF) => ({ key, size_in_bytes, created_at, ref });

// what this catches: two commits of one cache counted as two caches that must both stay (a false
// failure), or two different caches merged into one family (an overrun that passes).
test('a family is a key without its commit, hash and version tail', () => {
  assert.equal(family('native-cc-portable-ubuntu26-X64-8eb5d683b6316c48-c9d0137b21d95377'), 'native-cc-portable-ubuntu26-X64');
  assert.equal(family(`continuum-rust-target-v4-portable-Linux-X64-8eb5d683b6316c48-${'a'.repeat(40)}`), 'continuum-rust-target-v4-portable-Linux-X64');
  assert.equal(family('apt-debs-ubuntu26-94487700deba542f-20261220.41.1'), 'apt-debs-ubuntu26');
  assert.notEqual(family('v0-rust-core-binaries-windows-x86_64-cli-windows-cli-Windows_NT-x64-b9aa11cc'), family('v0-rust-core-binaries-macos-arm64-build-Darwin-arm64-0958339b-c91e4d3a'));
});

// what this catches: the fault of 2027-01-01, a target cache that alone exceeds the allowance
// and evicts every other cache, passing unreported.
test('the newest of each family on the shared branch must fit together', () => {
  const caches = [
    cache(`target-Linux-X64-${'a'.repeat(40)}`, 6e9, '2027-01-01T01:00:00Z'),
    cache(`target-Linux-X64-${'b'.repeat(40)}`, 7e9, '2027-01-01T02:00:00Z'),
    cache('windows-build-0958339b', 2e9, '2027-01-01T02:10:00Z'),
    cache('pr-only-0958339b', 9e9, '2027-01-01T02:20:00Z', 'refs/pull/1/merge'),
  ];
  const fitting = budget(caches, REF);
  assert.deepEqual([fitting.total, fitting.fits], [9e9, true], 'an older commit of a family and another branch do not count');
  const over = budget(caches, REF, { 'target-Linux-X64': 12256983763 });
  assert.deepEqual([over.total, over.fits], [12256983763 + 2e9, false], 'a size measured before the save replaces the saved one');
  assert.equal(budget([cache('one-0958339b', ALLOWANCE, '2027-01-01T00:00:00Z')], REF).fits, true, 'exactly the allowance fits');
});
