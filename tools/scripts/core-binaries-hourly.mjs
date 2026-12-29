// Hourly publication admission. No build, ledger, tag, or runtime mutation here.
import { pathToFileURL } from 'node:url';
import { resolveBuildKey } from './publication-build-key.mjs';
import { platforms, runName } from './publication-legs.mjs';

async function published(api, repo, sha, platform) {
  const prefix = `/repos/${repo}`;
  const release = await api(`${prefix}/releases/tags/canary-${sha.slice(0, 12)}`, { allow404: true });
  if (release === null) return false;
  if (!Array.isArray(release.assets)) throw new Error('release assets response is malformed');
  if (release.draft) return false;
  const name = `continuum-core-${platform}`;
  const assets = ['.tar.gz', '.tar.gz.sha256', '.json'].map(suffix =>
    release.assets.find(asset => asset.name === name + suffix && asset.size > 0));
  if (assets.some(asset => !asset)) return false;
  // Manifest is the publication commit point, uploaded last by the existing publisher.
  if (!Number.isSafeInteger(assets[2].id)) throw new Error('manifest asset id is malformed');
  const manifest = await api(`${prefix}/releases/assets/${assets[2].id}`, { asset: true });
  return manifest.git_sha === sha && manifest.platform === platform &&
    manifest.archive === `${name}.tar.gz` && /^[0-9a-f]{64}$/.test(manifest.sha256);
}

// Only the successful publisher may hand off its own finishing run. The release
// manifest proves publication, while the run receipt binds the exclusion to this
// repository, workflow, branch, platform, key and attempt. No arbitrary active-run exemption.
async function finishingPublication(api, repo, completion) {
  const { runId, attempt, key, platform } = completion;
  if (!Number.isSafeInteger(runId) || runId <= 0 ||
      !Number.isSafeInteger(attempt) || attempt <= 0 || !/^[0-9a-f]{40}$/.test(key) || !platforms.includes(platform)) {
    throw new Error('malformed publication completion');
  }
  const run = await api(`/repos/${repo}/actions/runs/${runId}`);
  if (run.id !== runId || run.run_attempt !== attempt || run.event !== 'workflow_dispatch' ||
      run.path !== '.github/workflows/core-binaries.yml' || run.head_branch !== 'canary' ||
      run.display_title !== runName(platform, key) ||
      run.repository?.full_name !== repo || run.head_repository?.full_name !== repo ||
      run.status !== 'in_progress') throw new Error('publication completion run does not match');
  if (!await published(api, repo, key, platform)) throw new Error('finishing publication is incomplete');
  return runId;
}

// The platform an active run builds. A name that says none (a run begun before each had its own)
// may be building any of them, so it holds every platform back.
const builds = (run, platform) => {
  const named = platforms.find(one => run.display_title?.startsWith(runName(one, '')));
  return named === undefined || named === platform;
};

/** What each platform needs now: its own next build, or why not. No platform waits on another. */
export async function planPublication(api, repo, resolve = resolveBuildKey, completion = null) {
  const finishingId = completion === null ? null : await finishingPublication(api, repo, completion);
  const prefix = `/repos/${repo}`;
  const { sha: tip } = await api(`${prefix}/commits/canary`);
  if (!/^[0-9a-f]{40}$/.test(tip)) throw new Error('canary did not resolve to a full SHA');
  const sha = await resolve(tip, process.cwd());
  const runs = await api(`${prefix}/actions/workflows/core-binaries.yml/runs?event=workflow_dispatch&per_page=100`);
  if (!Array.isArray(runs.workflow_runs)) throw new Error('workflow runs response is malformed');
  const active = runs.workflow_runs.filter(run => run.event === 'workflow_dispatch' &&
    run.status !== 'completed' && run.id !== finishingId);
  const plans = [];
  for (const platform of platforms) {
    if (await published(api, repo, sha, platform)) plans.push({ sha, platform, action: 'skip', reason: 'manifest published' });
    else if (active.some(run => builds(run, platform))) plans.push({ sha, platform, action: 'skip', reason: 'publication already queued or running' });
    else plans.push({ sha, platform, action: 'dispatch', reason: 'latest canary is not published for it' });
  }
  return plans;
}

export async function runPublication(api, repo, dryRun, resolve = resolveBuildKey, completion = null) {
  const plans = await planPublication(api, repo, resolve, completion);
  const done = [];
  for (const plan of plans) {
    const dispatched = plan.action === 'dispatch' && !dryRun;
    if (dispatched) {
      // Keep the canary concurrency group while pinning the build's immutable identity.
      await api(`/repos/${repo}/actions/workflows/core-binaries.yml/dispatches`, {
        method: 'POST', body: { ref: 'canary', inputs: { build_key: plan.sha, platform: plan.platform } },
      });
    }
    done.push({ ...plan, dryRun, dispatched });
  }
  return done;
}

if (process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href) {
  const repo = process.env.GITHUB_REPOSITORY;
  const token = process.env.GH_TOKEN;
  if (!repo || !token) throw new Error('GITHUB_REPOSITORY and GH_TOKEN are required');
  if (!['true', 'false'].includes(process.env.DRY_RUN)) throw new Error('DRY_RUN must be true or false');
  const api = async (path, { allow404 = false, asset = false, method = 'GET', body } = {}) => {
    const response = await fetch(`https://api.github.com${path}`, {
      method, headers: { Authorization: `Bearer ${token}`, Accept: asset ? 'application/octet-stream' : 'application/vnd.github+json',
        'X-GitHub-Api-Version': '2022-11-28' },
      body: body ? JSON.stringify(body) : undefined, signal: AbortSignal.timeout(30000),
    });
    if (allow404 && response.status === 404) return null;
    if (!response.ok) throw new Error(`GitHub ${method} ${path}: HTTP ${response.status}`);
    return response.status === 204 ? null : response.json();
  };
  const completion = process.env.PUBLICATION_COMPLETION_KEY === undefined ? null : {
    runId: Number(process.env.GITHUB_RUN_ID), attempt: Number(process.env.GITHUB_RUN_ATTEMPT),
    key: process.env.PUBLICATION_COMPLETION_KEY, platform: process.env.PUBLICATION_COMPLETION_PLATFORM,
  };
  console.log(JSON.stringify(await runPublication(api, repo, process.env.DRY_RUN === 'true', resolveBuildKey, completion)));
}
