'use strict';
// GitHub keeps at most 10 GB of Actions caches per repository. A save that takes the total past
// that evicts the least recently used caches until it fits, and a cache larger than the allowance
// is evicted with them. On 2027-01-01 the shared target cache was 12,256,983,763 bytes: every
// canary push evicted the compiler, package, Windows and macOS caches and then the target cache,
// and no job restored any of them. Nothing reported it; builds were only slow.
//
// This reads the repository's cache list (`GET /repos/{owner}/{repo}/actions/caches`) and answers
// one question: do the caches that must be live together fit? A cache family is a key without its
// trailing commit, content-hash and version segments; only the newest entry of a family has to
// stay, since an older one is what eviction is for. Only the branch every run can read counts.
// Over the allowance is a failure of the job that saved, never a warning.

const ALLOWANCE = 10 * 1000 ** 3; // GitHub's documented per-repository cache allowance

// `native-cc-portable-ubuntu26-X64-8eb5d683-c9d0137b` and the same key at another commit are one family.
const family = key => key.replace(/(-(v?\d+(\.\d+)*|[0-9a-f]{8,}))+$/i, '');

// The newest cache of each family on `ref`, plus entries not saved yet (`extra`: family -> bytes).
function live(caches, ref, extra = {}) {
  const newest = new Map();
  for (const cache of caches) {
    if (cache.ref !== ref) continue;
    const name = family(cache.key);
    const held = newest.get(name);
    if (!held || cache.created_at > held.created_at) newest.set(name, cache);
  }
  const sizes = new Map([...newest].map(([name, cache]) => [name, cache.size_in_bytes]));
  for (const [name, bytes] of Object.entries(extra)) sizes.set(name, bytes);
  return sizes;
}

function budget(caches, ref, extra) {
  const sizes = live(caches, ref, extra);
  const total = [...sizes.values()].reduce((sum, bytes) => sum + bytes, 0);
  return { sizes, total, allowance: ALLOWANCE, fits: total <= ALLOWANCE };
}

if (require.main === module) {
  const args = process.argv.slice(2);
  const option = name => { const i = args.indexOf(`--${name}`); return i >= 0 ? args[i + 1] : undefined; };
  const ref = option('ref');
  if (!ref) { console.error('usage: <the actions/caches listing of the repository, slurped> | ci-cache-budget.cjs --ref refs/heads/BRANCH [--unsaved FAMILY=BYTES]...'); process.exit(2); }
  const extra = Object.fromEntries(args.flatMap((arg, i) => (arg === '--unsaved' ? [args[i + 1].split('=')] : [])).map(([name, bytes]) => [name, Number(bytes)]));
  // The listing arrives paginated and slurped into one array; a single page is one object.
  const pages = [].concat(JSON.parse(require('node:fs').readFileSync(0, 'utf8')));
  const result = budget(pages.flatMap(page => page.actions_caches), ref, extra);
  const gb = bytes => (bytes / 1e9).toFixed(2);
  for (const [name, bytes] of [...result.sizes].sort((a, b) => b[1] - a[1])) console.log(`${gb(bytes).padStart(6)} GB  ${name}`);
  console.log(`${gb(result.total).padStart(6)} GB  live together on ${ref}, of ${gb(result.allowance)} GB allowed`);
  if (!result.fits) {
    console.log(`::error title=the caches do not fit::${gb(result.total)} GB must be live together and the repository keeps ${gb(result.allowance)} GB: every save evicts the rest, and no job restores anything.`);
    process.exit(1);
  }
}

module.exports = { ALLOWANCE, family, live, budget };
