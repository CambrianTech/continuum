'use strict';

const { execFileSync } = require('node:child_process');
const { performance } = require('node:perf_hooks');

// Research baseline. The index covers public structs and enums declared at the
// start of a line in this revision's core crates. It answers at crate granularity.
function buildIndex(repo, revision) {
  const git = (...args) => execFileSync('git', ['-C', repo, ...args], {
    encoding: 'utf8',
    maxBuffer: 32 * 1024 * 1024,
  });
  const sha = git('rev-parse', '--verify', revision + '^{commit}').trim();
  const declarations = git('grep', '--no-color', '-n', '-E', '^pub (struct|enum) [A-Za-z_]', sha,
    '--', 'core/*/src/*.rs');
  const symbols = new Map();
  for (const line of declarations.split(/\r?\n/)) {
    const match = /^[0-9a-f]+:core\/([^/]+)\/src\/(.+?):(\d+):pub (?:struct|enum) (\w+)/.exec(line);
    if (!match) continue;
    const [, owner, sourcePath, lineNumber, symbol] = match;
    if (!symbols.has(symbol)) symbols.set(symbol, []);
    symbols.get(symbol).push({ owner, path: "core/" + owner + "/src/" + sourcePath, line: Number(lineNumber) });
  }
  return { sha, symbols };
}

function resolve(symbols, symbol) {
  const declarations = symbols.get(symbol);
  if (!declarations) return { status: 'missing' };
  const owners = new Set(declarations.map(entry => entry.owner));
  if (owners.size > 1) return { status: 'ambiguous', owners: [...owners].sort(), declarations };
  return { status: 'found', owner: owners.values().next().value, declarations };
}

if (require.main === module) {
  const [repo, revision, ...queries] = process.argv.slice(2);
  if (!repo || !revision || !queries.length) throw Error('Pass checkout, revision and exact symbol names');
  const start = performance.now();
  const { sha, symbols } = buildIndex(repo, revision);
  const buildMs = performance.now() - start;
  const firstQuery = performance.now();
  const answers = queries.map(symbol => ({ symbol, ...resolve(symbols, symbol) }));
  console.log(JSON.stringify({ sha, names: symbols.size, buildMs, lookupMs: performance.now() - firstQuery, answers }, null, 2));
}
