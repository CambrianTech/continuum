// The platforms the canary core is published for, and the runner each is built on: the one list.
// Each is dispatched, built, published and followed by its next alone, so none waits on the slowest.
import { pathToFileURL } from 'node:url';

export const legs = [
  { platform: 'macos-arm64', runner: 'macos-latest', uname: 'Darwin arm64' },
  { platform: 'macos-x86_64', runner: 'macos-15-intel', uname: 'Darwin x86_64' },
  // VS2022 (14.4x) is nvcc 12.x's host compiler; windows-build-env.sh selects it.
  { platform: 'windows-x86_64', runner: 'windows-2022', uname: 'Windows-NVIDIA x86_64' },
];
export const platforms = legs.map(leg => leg.platform);

/** The name of the run that builds `key` for `platform`: how admission tells one platform's run from another's. */
export const runName = (platform, key) => `core-binaries ${platform} ${key}`;

/** The matrix of a run: the one leg a dispatch names, every leg for a pull request. */
export function matrixFor(event, platform) {
  if (event === 'pull_request') return { include: legs };
  const named = legs.filter(leg => leg.platform === platform);
  if (named.length !== 1) throw new Error(`a dispatch names one published platform, not '${platform}'`);
  return { include: named };
}

if (process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href) {
  console.log(`matrix=${JSON.stringify(matrixFor(process.env.GITHUB_EVENT_NAME, process.env.PLATFORM))}`);
}
