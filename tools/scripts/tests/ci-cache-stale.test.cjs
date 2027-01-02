const { test } = require('node:test');
const assert = require('node:assert/strict');
const { stale } = require('../ci-cache-stale.cjs');

const REF = 'refs/heads/canary';
const cache = (key, gb, last_accessed_at, ref = REF) => ({ id: key, key, size_in_bytes: gb * 1e9, created_at: last_accessed_at, last_accessed_at, ref });

// what this catches: the two macos-arm64 build caches canary held on 2027-01-02 (one per lockfile
// hash, 1.75 GB each). The older of a family goes; the newest never does, nor another platform's,
// nor another branch's, nor a family outside the prefix.
test('only the entries a newer one of their family replaced are stale', () => {
  const arm = hash => `v0-rust-core-binaries-macos-arm64-build-Darwin-arm64-0958339b-${hash}`;
  const caches = [
    cache(arm('3fd52fb8'), 1.75, '2027-01-02T04:04:00Z'),
    cache(arm('a85287ba'), 1.75, '2027-01-02T04:21:00Z'),
    cache('v0-rust-core-binaries-macos-x86_64-build-Darwin-x64-04b3da25-3fd52fb8', 1.46, '2027-01-02T04:06:00Z'),
    cache(arm('00000000'), 1.75, '2027-01-02T03:00:00Z', 'refs/pull/1/merge'),
    cache('v0-rust-source-hygiene-Linux-x64-da1439da-aa53536d', 0.24, '2027-01-02T02:00:00Z'),
    cache('v0-rust-source-hygiene-Linux-x64-da1439da-3fd52fb8', 0.24, '2027-01-02T03:00:00Z'),
  ];
  assert.deepEqual(stale(caches, REF, 'v0-rust-core-binaries-').map(c => c.key), [arm('3fd52fb8')]);
  assert.deepEqual(stale(caches.slice(1), REF, 'v0-rust-core-binaries-'), []);
  // a listing that changed between pages repeats entries: the only entry of a family listed twice is still
  // its newest, and an older one listed twice is named once
  const [older, newer] = caches;
  assert.deepEqual(stale([newer, { ...newer }], REF, 'v0-rust-core-binaries-'), [], 'the newest listed twice is not its own older copy');
  assert.deepEqual(stale([older, newer, { ...older }, { ...newer }], REF, 'v0-rust-core-binaries-').map(c => c.id), [older.id], 'the older one, once');
});
