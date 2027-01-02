#!/usr/bin/env node
'use strict';

// The publisher's cargo caches that a newer one of their family replaced, for the leg that saved the newer
// one to delete. Reads the repository's actions/caches listing (slurped pages) on stdin and prints ids.

const { family } = require('./ci-cache-budget.cjs');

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
  const [ref, prefix] = process.argv.slice(2);
  if (!ref || !prefix) { console.error('usage: <the actions/caches listing of the repository, slurped> | ci-cache-stale.cjs refs/heads/BRANCH FAMILY_PREFIX'); process.exit(2); }
  // The listing arrives paginated and slurped into one array; a single page is one object.
  const pages = [].concat(JSON.parse(require('node:fs').readFileSync(0, 'utf8')));
  for (const cache of stale(pages.flatMap(page => page.actions_caches), ref, prefix)) console.log(cache.id);
}

module.exports = { stale };
