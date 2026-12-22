import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { test } from 'node:test';
import { parse } from 'yaml';

// Structural contract of .github/workflows/packaged-app.yml (docs/RELEASE_PIPELINE.md,
// "Packaged-app job"): started by hand only, no secret, nothing published, and
// the DMG built with release.yml's own web and electron-package steps.
const read = name => readFileSync(new URL(`../.github/workflows/${name}`, import.meta.url), 'utf8');
const text = read('packaged-app.yml');
const workflow = parse(text), release = parse(read('release.yml'));
const { web, 'package-and-launch': launch } = workflow.jobs;

// Steps this job adds around the release's: the version the release takes from
// preflight, and the qualification it runs on the DMG instead of uploading it.
const OWN_STEPS = Object.freeze([
  'Read the packaged version',
  'Packaged content and size ceilings of the built app (app:check)',
  'Final-DMG smoke (provenance, signatures, one DMG, launch, edge, ledger, controller, session, restart, quit)',
]);
const REPORT_UPLOAD = { name: 'packaged-app-report', path: '${{ runner.temp }}/packaged-app-report/report.json\n${{ runner.temp }}/packaged-app-report/*.txt\n',
  'if-no-files-found': 'warn', 'retention-days': 7 };
const CHECKOUT = { uses: 'actions/checkout@v4', with: { 'persist-credentials': false } };
/** The release's steps as this workflow runs them: the checkout leaves no token in .git/config while the app runs. */
const withoutPersistedCredentials = steps => steps.map(step => step.uses === 'actions/checkout@v4' && step.with === undefined ? CHECKOUT : step);

/** release.yml's electron-package steps as a fresh build runs them: no DMG adoption, no reuse condition, no candidate upload. */
export function releaseBuildSteps(releaseJob) {
  return releaseJob.steps
    .filter(step => step.if !== "${{ env.REUSE_RUN_ID != '' }}" && step.uses?.startsWith('actions/upload-artifact@') !== true)
    .map(({ if: condition, ...step }) => {
      assert.ok(condition === undefined || condition === "${{ env.REUSE_RUN_ID == '' }}", `unexpected condition ${condition} on ${step.name ?? step.uses}`);
      return step;
    });
}

/** The workflow's triggers are exactly a dispatch without inputs and a push of packaged-run/** branches. */
export function triggerProblems(on) {
  const problems = [];
  if (JSON.stringify(Object.keys(on ?? {}).sort()) !== JSON.stringify(['push', 'workflow_dispatch'])) problems.push(`triggers ${Object.keys(on ?? {}).join(', ')}`);
  if (on?.workflow_dispatch !== null) problems.push('workflow_dispatch takes no inputs');
  if (JSON.stringify(on?.push) !== JSON.stringify({ branches: ['packaged-run/**'] })) problems.push(`push ${JSON.stringify(on?.push)} is not packaged-run/** branches only`);
  return problems;
}

test('the job starts only by hand: a dispatch, or a deliberate push of a packaged-run/<name> branch', () => {
  assert.deepEqual(triggerProblems(workflow.on), []);
  // Planted wider triggers fail.
  for (const push of [{ branches: ['**'] }, { branches: ['packaged-run/**', 'main'] }, { branches: ['packaged-run/**'], tags: ['v*'] },
    { branches: ['packaged-run*'] }, {}, null]) assert.notDeepEqual(triggerProblems({ ...workflow.on, push }), [], JSON.stringify(push));
  assert.notDeepEqual(triggerProblems({ ...workflow.on, pull_request: null }), []);
  assert.notDeepEqual(triggerProblems({ ...workflow.on, workflow_dispatch: { inputs: { ref: {} } } }), []);
  assert.notDeepEqual(triggerProblems({ push: workflow.on.push }), []);
  assert.match(workflow.concurrency.group, /github\.ref/);
  // CI runs on main pushes and pull requests only, so a packaged-run push starts no CI run beside this one.
  const ci = parse(read('ci.yml'));
  assert.deepEqual(ci.on.push, { branches: ['main'] });
  assert.deepEqual(Object.keys(release.on).sort(), ['push', 'workflow_dispatch'], 'the release workflow is unchanged by this job');
});

test('it holds no secret and cannot write: no token, no environment, read-only contents', () => {
  assert.deepEqual(workflow.permissions, { contents: 'read' });
  for (const [name, job] of Object.entries(workflow.jobs)) {
    assert.equal(job.permissions, undefined, name);
    assert.equal(job.environment, undefined, name);
  }
  assert.doesNotMatch(text, /secrets\.|github\.token|GITHUB_TOKEN|GH_TOKEN|CSC_LINK|CSC_KEY_PASSWORD|APPLE_|NOTARI[SZ]/);
  assert.doesNotMatch(text, /release\.mjs|gh release|git tag|git push|release:tag/);
});

test('every checkout leaves no credentials behind', () => {
  const checkouts = Object.values(workflow.jobs).flatMap(job => job.steps).filter(step => step.uses?.startsWith('actions/checkout@'));
  assert.equal(checkouts.length, 2);
  for (const step of checkouts) assert.deepEqual(step, CHECKOUT);
});

test('it publishes nothing: no DMG upload, the web assets for a day, the report and logs for a week', () => {
  const uploads = Object.values(workflow.jobs).flatMap(job => job.steps).filter(step => step.uses?.startsWith('actions/upload-artifact@'));
  assert.deepEqual(uploads.map(step => step.with.name), ['web-release', 'packaged-app-report']);
  assert.equal(uploads[0].with['retention-days'], 1);
  const report = launch.steps.at(-1);
  assert.equal(report.if, '${{ always() }}', 'the logs are kept when the smoke fails');
  assert.deepEqual(report.with, REPORT_UPLOAD);
  assert.doesNotMatch(JSON.stringify(uploads), /\.dmg|electron\/dist|\.png/);
});

test('the web job is the release web job, its intermediate artifact kept for a day instead of 14', () => {
  const expected = withoutPersistedCredentials(structuredClone(release.jobs.web.steps));
  expected.at(-1).with['retention-days'] = 1;
  assert.deepEqual(web.steps, expected);
  assert.equal(web['runs-on'], release.jobs.web['runs-on']);
  assert.equal(web['timeout-minutes'], release.jobs.web['timeout-minutes']);
});

test('the package job runs release.yml\'s electron-package steps unchanged, on the same runner and build environment', () => {
  const steps = launch.steps.slice(0, -1).filter(step => !OWN_STEPS.includes(step.name));
  assert.deepEqual(steps, withoutPersistedCredentials(releaseBuildSteps(release.jobs['electron-package'])));
  assert.deepEqual(launch.steps.filter(step => OWN_STEPS.includes(step.name)).map(step => step.name), [...OWN_STEPS]);
  assert.equal(launch['runs-on'], 'macos-26');
  assert.match(release.jobs['electron-package']['runs-on'], /'macos-26'/);
  const { VERSION, REUSE_RUN_ID, ...build } = release.jobs['electron-package'].env;
  assert.ok(VERSION && REUSE_RUN_ID);
  assert.deepEqual(launch.env, build);
  assert.deepEqual(launch.needs, 'web');
  assert.ok(launch['timeout-minutes'] > release.jobs['electron-package']['timeout-minutes']);
});

test('the qualification follows the built DMG: the version from the app, app:check, then the smoke on that DMG', () => {
  const names = launch.steps.map(step => step.name ?? step.uses);
  const index = name => names.indexOf(name);
  assert.ok(index(OWN_STEPS[0]) < index('Bind candidate bytes to this source and run, and write the release manifest'));
  assert.ok(index('Bind candidate bytes to this source and run, and write the release manifest') < index(OWN_STEPS[1]));
  assert.ok(index(OWN_STEPS[1]) < index(OWN_STEPS[2]));
  const run = name => launch.steps[index(name)].run;
  assert.equal(run(OWN_STEPS[0]), 'echo "VERSION=$(node -p "require(\'./packages/electron/package.json\').version")" >> "$GITHUB_ENV"');
  assert.equal(run(OWN_STEPS[1]), 'set -euo pipefail\nmkdir -p "$RUNNER_TEMP/packaged-app-report"\nbun run app:check 2>&1 | tee "$RUNNER_TEMP/packaged-app-report/app-check.txt"\n');
  assert.equal(run(OWN_STEPS[2]), 'set -euo pipefail\nnode scripts/qa/release-final-dmg-smoke.mjs --dmg "$PWD/packages/electron/dist/DevRyan-$VERSION-arm64.dmg" --report "$RUNNER_TEMP/packaged-app-report/report.json" 2>&1 | tee "$RUNNER_TEMP/packaged-app-report/smoke.txt"\n');
  for (const name of OWN_STEPS) assert.equal(Object.keys(launch.steps[index(name)]).sort().join(), 'name,run', name);
  assert.equal(launch.steps[index(OWN_STEPS[2])].if, undefined, 'a failed smoke fails the job');
});

test('the workflow says its steps run only on a disposable runner, since packaging executes the app', () => {
  assert.match(text, /These steps run only on a disposable runner: "Package the app" ends with\n# packages\/electron\/scripts\/verify-runtime-service-package\.mjs, which executes the\n# packaged DevRyan binary/);
  const docs = readFileSync(new URL('../docs/RELEASE_PIPELINE.md', import.meta.url), 'utf8');
  assert.match(docs, /never run them on a developer's Mac: "Package the app" ends with `verify-runtime-service-package\.mjs`, which executes the packaged binary/);
});

test('the drift guard drops only adoption, the reuse condition and the candidate uploads', () => {
  const job = release.jobs['electron-package'];
  const kept = releaseBuildSteps(job);
  assert.equal(kept.length, job.steps.length - 3);
  assert.ok(!kept.some(step => step.name === 'Adopt the DMG already built at this source'));
  assert.ok(kept.some(step => step.name === 'Package the app'));
  assert.throws(() => releaseBuildSteps({ steps: [{ name: 'x', if: '${{ always() }}', run: 'true' }] }), /unexpected condition/);
});
