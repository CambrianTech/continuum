'use strict';
// GitHub keeps at most 10 GB of Actions caches per repository. A save that takes the total past
// that evicts the least recently used caches until it fits, and a cache larger than the allowance
// is evicted with them. On 2027-01-01 the shared target cache was 12,256,983,763 bytes: every
// canary push evicted the compiler, package, Windows and macOS caches and then the target cache,
// and no job restored any of them. Nothing reported it; builds were only slow.
//
// This reads the repository's cache list (`GET /repos/{owner}/{repo}/actions/caches`) and plays
// the save forward. A cache family is a key without its trailing commit, content-hash and version
// segments. The job that saves a family first deletes that family's older entries on its branch
// (`superseded`), so the peak is the new entry beside everything else, on every ref: the
// allowance is the repository's, and a pull request's cache counts against it. Past the
// allowance, eviction takes the least recently used first, whatever its ref. The save is refused
// when that order would take the newest entry of any family on the branch every run reads, or
// when the new entries alone cannot stay. A refusal fails the job that saves; it is never a warning.

const ALLOWANCE = 10 * 1000 ** 3; // GitHub's documented per-repository cache allowance

// `native-cc-portable-ubuntu26-X64-8eb5d683-c9d0137b` and the same key at another commit are one family.
const family = key => key.replace(/(-(v?\d+(\.\d+)*|[0-9a-f]{8,}))+$/i, '');

// What a save of `saving` (key -> bytes) on `ref` leaves: the entries it replaces, the entries
// eviction then takes in least-recently-used order, and whether every cache that must stay does.
// A key that already exists on `ref` is not saved again (the cache action skips it), so it
// replaces nothing and its stored size is the one counted.
function budget(caches, ref, saving = {}) {
  const held = new Set(caches.filter(cache => cache.ref === ref).map(cache => cache.key));
  const extra = Object.fromEntries(Object.entries(saving).filter(([key]) => !held.has(key)).map(([key, bytes]) => [family(key), bytes]));
  const replaced = cache => cache.ref === ref && Object.hasOwn(extra, family(cache.key));
  const superseded = caches.filter(replaced);
  const kept = caches.filter(cache => !replaced(cache));
  const newest = new Map();
  for (const cache of kept) {
    if (cache.ref !== ref) continue;
    const held = newest.get(family(cache.key));
    if (!held || cache.created_at > held.created_at) newest.set(family(cache.key), cache);
  }
  const needed = new Set(newest.values());
  const peak = kept.reduce((sum, cache) => sum + cache.size_in_bytes, Object.values(extra).reduce((sum, bytes) => sum + bytes, 0));
  const evicted = [];
  let total = peak;
  for (const cache of [...kept].sort((a, b) => (a.last_accessed_at < b.last_accessed_at ? -1 : 1))) {
    if (total <= ALLOWANCE) break;
    evicted.push(cache); total -= cache.size_in_bytes;
  }
  const lost = evicted.filter(cache => needed.has(cache));
  const sizes = new Map([...newest].map(([name, cache]) => [name, cache.size_in_bytes]));
  for (const [name, bytes] of Object.entries(extra)) sizes.set(name, bytes);
  return { sizes, superseded, peak, evicted, lost, total, allowance: ALLOWANCE, fits: total <= ALLOWANCE && lost.length === 0 };
}

// The entries of the families named by `prefix` on `ref` that a newer entry of the same family has
// replaced. A cache action that keys on a lockfile hash saves a new entry beside the old one at every
// dependency change and deletes nothing: canary held two macos-arm64 build caches of 1.75 GB on
// 2027-01-02, which is what pushed the Linux target cache out of the 10 GB.
//
// The listing is paginated while other jobs save and evict, so one entry can arrive on two pages: an
// entry is its id, counted once, and a family's newest is an id, never an object (listed twice, the only
// entry of a family was its own older copy and was named for deletion: Codex on #6809).
function stale(caches, ref, prefix) {
  const mine = new Map(caches.filter(cache => cache.ref === ref && family(cache.key).startsWith(prefix)).map(cache => [cache.id, cache]));
  const newest = new Map();
  for (const cache of mine.values()) {
    const held = newest.get(family(cache.key));
    if (!held || cache.created_at > held.created_at) newest.set(family(cache.key), cache);
  }
  return [...mine.values()].filter(cache => newest.get(family(cache.key)).id !== cache.id);
}

if (require.main === module) {
  const args = process.argv.slice(2);
  const option = name => { const i = args.indexOf(`--${name}`); return i >= 0 ? args[i + 1] : undefined; };
  const ref = option('ref');
  if (!ref) { console.error('usage: <the actions/caches listing of the repository, slurped> | ci-cache-budget.cjs --ref refs/heads/BRANCH [--unsaved KEY=BYTES]... [--superseded] | --stale FAMILY_PREFIX'); process.exit(2); }
  const extra = Object.fromEntries(args.flatMap((arg, i) => (arg === '--unsaved' ? [args[i + 1].split('=')] : [])).map(([name, bytes]) => [name, Number(bytes)]));
  // The listing arrives paginated and slurped into one array; a single page is one object.
  const pages = [].concat(JSON.parse(require('node:fs').readFileSync(0, 'utf8')));
  if (option('stale')) { for (const cache of stale(pages.flatMap(page => page.actions_caches), ref, option('stale'))) console.log(cache.id); process.exit(0); }
  const result = budget(pages.flatMap(page => page.actions_caches), ref, extra);
  if (args.includes('--superseded')) { for (const cache of result.superseded) console.log(cache.id); process.exit(0); }
  const gb = bytes => (bytes / 1e9).toFixed(2);
  for (const [name, bytes] of [...result.sizes].sort((a, b) => b[1] - a[1])) console.log(`${gb(bytes).padStart(6)} GB  ${name}`);
  console.log(`${gb(result.peak).padStart(6)} GB  at the save on every ref (${result.superseded.length} replaced first), of ${gb(result.allowance)} GB allowed`);
  for (const cache of result.evicted) console.log(`        evicts ${gb(cache.size_in_bytes)} GB ${cache.key} (${cache.ref}, last read ${cache.last_accessed_at})`);
  if (!result.fits) {
    const why = result.lost.length
      ? `the save would evict ${result.lost.map(cache => family(cache.key)).join(', ')}, which every run restores`
      : `what is being saved cannot stay: ${gb(result.total)} GB is left after every other cache is evicted`;
    console.log(`::error title=the caches do not fit::${why}. The repository keeps ${gb(result.allowance)} GB.`);
    process.exit(1);
  }
}

module.exports = { ALLOWANCE, family, budget, stale };
