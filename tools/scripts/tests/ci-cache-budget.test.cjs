const { test } = require('node:test');
const assert = require('node:assert/strict');
const { VERDICT, Unmeasured, family, budget, stale, against, measured } = require('../ci-cache-budget.cjs');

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

// what this catches: a pull request judged on what canary already exceeds (red for a fault it cannot
// change, 2027-01-02), and the opposite faults: a worse change passing because the base was red too, a
// base nobody measured read as zero, and a change that stops fitting where its base fitted.
test('a pull request is judged against its measured base on the same listing', () => {
  const publisher = [cache('mac-build-0958339b', 5, '2027-01-02T04:00:00Z'), cache('win-build-0958339b', 4.5, '2027-01-02T04:10:00Z')];
  const saving = gbs => ({ [TARGET]: gbs * 1e9 });
  const base = budget(publisher, REF, saving(5.4));
  assert.equal(base.fits, false, 'the base already fails');
  assert.equal(against(base, budget(publisher, REF, saving(5.4))), VERDICT.NoWorse, 'equal is not worse');
  assert.equal(against(base, budget(publisher, REF, saving(3.5))), VERDICT.NoWorse, 'smaller, still short');
  assert.equal(against(base, budget(publisher, REF, saving(5.5))), VERDICT.Worse, 'a larger peak');
  assert.equal(against(undefined, budget(publisher, REF, saving(3.5))), VERDICT.BaseUnknown, 'an unmeasured base is never a pass');
  assert.equal(against(undefined, budget(publisher, REF, saving(0.4))), VERDICT.Fits, 'a change that fits needs no base');
  // a family the base keeps and the change loses, at a peak no larger: the listing gains a small cache the base's
  // eviction stops short of
  const kept = [cache('small-0958339b', 0.2, '2027-01-02T03:00:00Z'), cache('mid-0958339b', 6, '2027-01-02T03:30:00Z'), cache('late-0958339b', 3, '2027-01-02T05:00:00Z')];
  const stops = budget(kept, REF, saving(1)); // 10.2: evicts small only
  assert.deepEqual([stops.lost.map(c => c.key), against(stops, stops)], [['small-0958339b'], VERDICT.NoWorse]);
  const loses = { ...stops, lost: [...stops.lost, kept[1]] };
  assert.equal(against(stops, loses), VERDICT.Worse, 'a newly lost family at the same peak');
  // where the base fits, the change must fit
  const roomy = [cache('mac-build-0958339b', 3, '2027-01-02T04:00:00Z')];
  assert.equal(against(budget(roomy, REF, saving(5)), budget(roomy, REF, saving(8))), VERDICT.Worse, 'the base fitted');
  // a key already held is not saved again: its bytes count on neither side
  const held = [...publisher, cache(TARGET, 5.4, '2027-01-02T04:20:00Z')];
  assert.equal(budget(held, REF, saving(9)).peak, budget(held, REF, saving(5.4)).peak, 'held keys suppress new bytes on both sides');
});

// what this catches: a size that is not a measurement (an empty job output, `null` from a malformed
// artifact, a fraction, zero) becoming NaN or 0 in the budget, where every comparison then passes or
// fails by accident.
test('a size is a positive whole number of bytes, or it is refused', () => {
  assert.deepEqual(measured(['a-key=12', 'k=with=equals=7']), { 'a-key': 12, 'k=with=equals': 7 });
  for (const bad of ['key=', 'key=null', 'key=NaN', 'key=1.5', 'key=0', 'key=-3', 'key=1e9', 'key= 12', '=12', 'key', `key=${'9'.repeat(20)}`]) {
    assert.throws(() => measured([bad]), Unmeasured, bad);
  }
});

// what this catches (Codex on #6809, 2cf6d043): the base counted under a key whose tail is a word. Its
// family then differs from the target canary holds, which is not replaced and counts beside it: a 9 GB
// base read as 13 GB, and an 11 GB change passed as no worse. Both sides are keyed as the workflow keys
// them, prefix plus the tested commit, so each replaces the held target.
test("the base and the change are the held target's family, keyed as the workflow keys them", () => {
  const PREFIX = 'continuum-rust-target-v4-portable-Linux-X64-8eb5d683b6316c48-';
  const tested = 'f'.repeat(40);
  const listing = [cache('other-0958339b', 5, '2027-01-02T03:00:00Z'), cache(`${PREFIX}${'a'.repeat(40)}`, 4, '2027-01-02T04:00:00Z')];
  const base = budget(listing, REF, { [`${PREFIX}${tested}`]: 4e9 });
  const change = budget(listing, REF, { [`${PREFIX}${tested}`]: 6e9 });
  assert.deepEqual([base.peak, base.fits, change.peak, change.fits], [9e9, true, 11e9, false]);
  assert.equal(against(base, change), VERDICT.Worse, 'the base fitted and the change does not');
  assert.equal(family(`${PREFIX}base`) === family(`${PREFIX}${tested}`), false, 'a word for a tail is another family: never key a side that way');
});
