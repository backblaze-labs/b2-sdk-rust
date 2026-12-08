import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import test from 'node:test';
import { Evaluator, Lexer, Parser, data } from '@actions/expressions';
import { parse } from 'yaml';

const root = new URL('../../', import.meta.url);
const workflow = parse(readFileSync(new URL('.github/workflows/release.yml', root), 'utf8'));
const jobs = workflow.jobs;

function expressionData(value) {
  if (typeof value === 'string') return new data.StringData(value);
  if (typeof value === 'boolean') return new data.BooleanData(value);
  return new data.Dictionary(...Object.entries(value).map(([key, entry]) => ({
    key, value: expressionData(entry),
  })));
}

function publicationEligible(flag, isPrivate) {
  const source = jobs.publish.if.replace(/^\$\{\{\s*|\s*\}\}$/g, '');
  const ast = new Parser(new Lexer(source).lex().tokens, ['vars', 'github'], []).parse();
  const vars = flag === undefined ? {} : { CARGO_PUBLISH_ENABLED: flag };
  const context = expressionData({ vars, github: { event: { repository: { private: isPrivate } } } });
  return new Evaluator(ast, context).evaluate().coerceString() === 'true';
}

function assertRehearsalBeforePublication(candidate) {
  const needs = candidate.publish.needs;
  assert.ok(needs.includes('verify_tag'), 'publication must require signature verification');
  assert.ok(needs.includes('dry_run'), 'publication must require a successful rehearsal');
  assert.doesNotMatch(candidate.publish.if, /\b(always|failure|cancelled)\s*\(/,
    'publication must retain the implicit success condition on dependencies');
  assert.equal(candidate.dry_run.needs, 'verify_tag');
  const steps = candidate.dry_run.steps;
  let previous = -1;
  for (const command of [
    'cargo test --locked',
    'cargo clippy --locked --all-targets -- -D warnings',
    'cargo publish --dry-run --locked --registry crates-io',
  ]) {
    const index = steps.findIndex(step => step.run === command);
    assert.ok(index > previous, `${command} must run in rehearsal order`);
    assert.equal(steps[index].if, undefined, `${command} must not be conditionally skipped`);
    assert.equal(steps[index]['continue-on-error'], undefined, `${command} must block on failure`);
    previous = index;
  }
  assert.equal(candidate.dry_run['continue-on-error'], undefined);
  assert.equal(candidate.verify_tag['continue-on-error'], undefined);
}

test('tag-only workflow verifies the event revision using trusted main and immutable outputs', () => {
  assert.deepEqual(workflow.on, { push: { tags: ['v*'] } });
  assert.equal(jobs.verify_tag.steps[0].with.ref, 'main');
  assert.equal(jobs.verify_tag.steps[0].with['fetch-depth'], 0);
  const verify = jobs.verify_tag.steps.find(step => step.id === 'verify');
  assert.equal(verify.if, undefined);
  assert.equal(verify['continue-on-error'], undefined);
  assert.equal(verify.env.EXPECTED_RELEASE_REVISION, '${{ github.event.after }}');
  assert.match(verify.run, /"\$EXPECTED_RELEASE_REVISION"/);
  assert.equal(jobs.verify_tag.outputs.commit, '${{ steps.verify.outputs.commit }}');
  for (const name of ['dry_run', 'publish']) {
    assert.equal(jobs[name].steps[0].with.ref, '${{ needs.verify_tag.outputs.commit }}');
  }
});

test('tests, clippy and credential-free publish rehearsal must succeed before publication', () => {
  assertRehearsalBeforePublication(jobs);
});

test('the regression guard detects removal of each rehearsal command or its dependency', () => {
  for (const command of ['cargo test', 'cargo clippy', 'cargo publish --dry-run']) {
    const changed = structuredClone(jobs);
    changed.dry_run.steps = changed.dry_run.steps.filter(step => !step.run?.startsWith(command));
    assert.throws(() => assertRehearsalBeforePublication(changed), undefined, command);
  }
  const changed = structuredClone(jobs);
  changed.publish.needs = ['verify_tag'];
  assert.throws(() => assertRehearsalBeforePublication(changed), /successful rehearsal/);
});

for (const flag of [undefined, 'false', 'yes', '1', 'true', 'TRUE']) {
  for (const isPrivate of [true, false]) {
    test(`publish opt-in ${flag ?? '(unset)'}, ${isPrivate ? 'private' : 'public'} repository`, () => {
      // GitHub string equality is case-insensitive; other truthy strings are not opt-ins.
      const expected = (flag === 'true' || flag === 'TRUE') && !isPrivate;
      assert.equal(publicationEligible(flag, isPrivate), expected);
    });
  }
}

test('checkout authentication is distinct from crates.io/OIDC publishing authentication', () => {
  const documentation = readFileSync(new URL('RELEASE.md', root), 'utf8');
  assert.ok(
    /GitHub checkout authentication is separate from crates\.io\/OIDC publishing authentication\./.test(documentation),
    'Describe checkout authentication separately from crates.io/OIDC publishing authentication',
  );
  assert.deepEqual(workflow.permissions, { contents: 'read' });
  assert.doesNotMatch(JSON.stringify(workflow.env ?? {}), /CARGO_REGISTRY_TOKEN|id-token/);
  assert.equal(jobs.publish.environment, 'crates-io');
  assert.equal(jobs.publish.permissions['id-token'], 'write');
  for (const [name, job] of Object.entries(jobs)) {
    if (name === 'publish') continue;
    assert.notEqual(job.permissions?.['id-token'], 'write');
    assert.doesNotMatch(JSON.stringify(job), /secrets\.|CARGO_REGISTR(Y|IES)_|CRATES_IO|crates-io-auth-action/i);
    for (const step of job.steps) {
      for (const line of (step.run ?? '').split('\n')) {
        if (/\bcargo\s+publish\b/.test(line)) assert.match(line, /--dry-run\b/);
      }
    }
  }
});

test('release-process regressions run in CI independently of the skip-changelog label', () => {
  const ci = parse(readFileSync(new URL('.github/workflows/changelog.yml', root), 'utf8'));
  const job = ci.jobs.release_tests;
  assert.ok(job, 'the permanent release-process tests need a CI job');
  assert.equal(job.name, 'release-tests', 'the job must report the required status context');
  assert.doesNotMatch(job.if, /skip-changelog/);
  assert.match(job.if, /dependabot/);
  assert.ok(job.steps.some(step => step.run === 'make release-test'));
  assert.ok(job.steps.some(step => step.run?.includes('npm ci --prefix scripts/release-tests')));
});

test('the main ruleset requires the release-tests status check to block merges', () => {
  const ruleset = JSON.parse(readFileSync(new URL('.github/rulesets/main.json', root), 'utf8'));
  const statusRule = ruleset.rules.find(rule => rule.type === 'required_status_checks');
  assert.ok(statusRule, 'the main ruleset must enforce required status checks');
  const contexts = statusRule.parameters.required_status_checks.map(check => check.context);
  assert.ok(contexts.includes('release-tests'),
    'a passing release-tests job is worthless unless the ruleset requires it: failing release-process checks must block merging');
});

test('the main ruleset requires the msrv status check to block merges', () => {
  const ruleset = JSON.parse(readFileSync(new URL('.github/rulesets/main.json', root), 'utf8'));
  const statusRule = ruleset.rules.find(rule => rule.type === 'required_status_checks');
  assert.ok(statusRule, 'the main ruleset must enforce required status checks');
  const contexts = statusRule.parameters.required_status_checks.map(check => check.context);
  assert.ok(contexts.includes('msrv'),
    'the msrv job is worthless unless the ruleset requires it: a sub-MSRV regression must block merging');
});

test('PR and merge queue require the diff mutation check', () => {
  const rules = JSON.parse(readFileSync(new URL('.github/rulesets/main.json', root), 'utf8')).rules;
  const checks = rules.find(rule => rule.type === 'required_status_checks').parameters.required_status_checks;
  assert.ok(checks.some(check => check.context === 'mutation-diff'));
  const mutations = parse(readFileSync(new URL('.github/workflows/mutations.yml', root), 'utf8'));
  assert.ok('pull_request' in mutations.on && 'merge_group' in mutations.on);
  assert.equal(mutations.jobs.diff_gate.name, 'mutation-diff');
  assert.deepEqual(mutations.jobs.diff_gate.needs, ['plan', 'mutants']);
});

test('release verification requires a full mutation run for the verified commit', () => {
  const step = jobs.verify_tag.steps.find(step => step.run?.includes('scripts/require-mutation-run.sh'));
  assert.ok(step);
  assert.equal(step.env.RELEASE_SHA, '${{ steps.verify.outputs.commit }}');
  assert.equal(step.run, 'scripts/require-mutation-run.sh "$RELEASE_SHA"');
  assert.equal(step.if, undefined);
  assert.equal(step['continue-on-error'], undefined);
});

test('the release commit schedules its own full mutation run when it reaches main', () => {
  const mutations = parse(readFileSync(new URL('.github/workflows/mutations.yml', root), 'utf8'));
  assert.deepEqual(mutations.on.push, { branches: ['main'], paths: ['.changes/v*.md'] });
});
