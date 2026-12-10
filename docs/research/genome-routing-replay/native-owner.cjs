'use strict';

// Run against a dedicated loopback llama-server with exactly two preloaded
// adapters. The adapter scales are process-wide for this server version.
const { execFileSync } = require('node:child_process');
const { performance } = require('node:perf_hooks');

const cases = [
  ['RecallMetadata', 'genome'],
  ['CorpusRef', 'engram'],
  ['CoreSplit', 'cognition'],
  ['ActReport', 'vitals'],
];
const arms = [[0, 0], [1, 0], [0, 1], [0.5, 0.5]];

async function main() {
  const [checkout, revision, port, adapterA, adapterB] = process.argv.slice(2);
  if (!checkout || !revision || !/^\d+$/.test(port) || !adapterA || !adapterB) {
    throw Error('Pass checkout, revision, dedicated loopback server port, and both loaded adapter paths in ID order');
  }
  async function call(endpoint, body) {
    const options = { signal: AbortSignal.timeout(120_000) };
    if (body !== undefined) Object.assign(options, {
      method: 'POST', headers: { 'Content-Type': 'application/json' }, body: JSON.stringify(body),
    });
    const res = await fetch('http://127.0.0.1:' + port + endpoint, options);
    if (!res.ok) throw Error(endpoint + ' returned ' + res.status);
    return res.json();
  }
  const loaded = await call('/lora-adapters');
  if (loaded.length !== 2 || loaded[0].id !== 0 || loaded[1].id !== 1 ||
      loaded[0].path !== adapterA || loaded[1].path !== adapterB) throw Error('Adapter identity mismatch');

  const git = (...args) => execFileSync('git', ['-C', checkout, ...args], { encoding: 'utf8' }).trim();
  const source = git('rev-parse', '--verify', revision + '^{commit}');
  const gold = cases.map(([symbol, foil]) => {
    const lines = git('grep', '-l', '-E', '^pub (struct|enum) ' + symbol + '[ {(;]', source, '--', 'core/*/src/*.rs');
    const owners = new Set(lines.split(/\r?\n/).map(line => line.split(':core/')[1].split('/')[0]));
    if (owners.size !== 1 || owners.has('continuum-' + foil)) throw Error('Invalid case ' + symbol);
    return { symbol, owner: [...owners][0], foil: 'continuum-' + foil };
  });
  try {
    for (const [a, b] of arms) {
      await call('/lora-adapters', [{ id: 0, scale: a }, { id: 1, scale: b }]);
      const applied = await call('/lora-adapters');
      if (applied[0].scale !== a || applied[1].scale !== b) throw Error('Scale readback mismatch');
      for (const [i, item] of gold.entries()) {
        for (const reversed of [false, true]) {
          const ownerFirst = (i % 2 === 0) !== reversed;
          const options = ownerFirst ? [item.owner, item.foil] : [item.foil, item.owner];
          const prompt = 'Which Rust crate defines ' + item.symbol + ' in Continuum?\nA. ' + options[0] + '\nB. ' + options[1] + '\nAnswer:';
          const start = performance.now();
          const result = await call('/completion', {
            prompt, n_predict: 1, temperature: 0, seed: 19, cache_prompt: false, grammar: 'root ::= [AB]',
          });
          const elapsedMs = performance.now() - start;
          const correct = result.content === (ownerFirst ? 'A' : 'B');
          console.log(JSON.stringify({ source, a, b, symbol: item.symbol, options, output: result.content, correct, elapsedMs }));
        }
      }
    }
  } finally {
    await call('/lora-adapters', loaded.map(({ id, scale }) => ({ id, scale })));
  }
}
main().catch(error => { console.error(error); process.exitCode = 1; });
