// The rule judge of release-rules.mjs on synthetic rows: what the order rule may not cover.
// Its rules on real rows, with their planted defects, run in the harnesses themselves.
import assert from 'node:assert/strict';
import { test } from 'node:test';
import { REFERENCE_SELECT_VARIABLE } from '../ledger-native/ledger-reference.mjs';
import { ORDER_RULE, SAME_PLACE_RULE, createRuleJudge } from './release-rules.mjs';

const rules = [{ id: ORDER_RULE, reason: 'test', plants: [['a defect', () => {}]] }];
/** A row differing from the release; `ordered` what is left against the code-unit release, `differ` whether the two references differ. */
const comparison = ({ ordered, differ }) => Object.assign(async ({ ordered: byCodeUnit, plant }) => (plant || !byCodeUnit ? ['difference'] : ordered), { referencesDiffer: async () => differ });
const judged = async (row, compare) => {
  const before = process.env[REFERENCE_SELECT_VARIABLE];
  process.env[REFERENCE_SELECT_VARIABLE] = 'release';
  try { const judge = createRuleJudge(rules); return { ...await judge.judge({ name: 'row', ...row }, compare), problems: judge.finish([ORDER_RULE]).problems }; }
  finally { if (before === undefined) delete process.env[REFERENCE_SELECT_VARIABLE]; else process.env[REFERENCE_SELECT_VARIABLE] = before; }
};

test('a row that agrees with the code-unit release is covered', async () => {
  assert.deepEqual(await judged({}, comparison({ ordered: [], differ: true })), { rules: [ORDER_RULE], differences: [], problems: [] });
});
test('a row that still differs from it, or whose references agree, is not', async () => {
  for (const compare of [comparison({ ordered: ['lost path'], differ: true }), comparison({ ordered: [], differ: false })]) {
    const result = await judged({}, compare);
    assert.deepEqual([result.rules, result.differences], [[], ['difference']]);
    assert.equal(result.problems.length, 1, 'an unused rule must be a problem');
  }
});
test('a scenario whose calls race is never covered: its references differ by which call came first', async () => {
  assert.deepEqual((await judged({ concurrent: true }, comparison({ ordered: [], differ: true }))).differences, ['difference']);
});
test('a planted defect the rule lets through is a problem', async () => {
  const compare = Object.assign(async ({ ordered }) => (ordered ? [] : ['difference']), { referencesDiffer: async () => true });
  assert.match((await judged({}, compare)).problems.join(), /was not caught/);
});

/** The same-place rule against the frozen reference: `left` what differs from the reference that names the conflict. */
const samePlace = async (row, { left = [], differ = true, caught = true } = {}) => {
  const before = process.env[REFERENCE_SELECT_VARIABLE];
  delete process.env[REFERENCE_SELECT_VARIABLE];
  const compare = Object.assign(async ({ named, plant }) => (named ? (plant && caught ? ['defect'] : left) : ['difference']), { referencesDiffer: async ({ named }) => named && differ });
  try {
    const judge = createRuleJudge([...rules, { id: SAME_PLACE_RULE, reason: 'test', plants: [['a defect', () => {}]] }], { samePlace: { listed: ['a.js'] } });
    return { ...await judge.judge({ name: 'row', ...row }, compare), problems: judge.finish([SAME_PLACE_RULE]).problems };
  } finally { if (before !== undefined) process.env[REFERENCE_SELECT_VARIABLE] = before; }
};
test('a listed scenario that agrees with the reference naming the conflict is covered, without the release selected', async () => {
  assert.deepEqual(await samePlace({ scenario: 'listed' }), { rules: [SAME_PLACE_RULE], differences: [], problems: [] });
});
test('the same-place rule covers no other scenario, no racing one, nothing left over, and no pair of references that agree', async () => {
  for (const [row, options] of [[{ scenario: 'other' }], [{}], [{ scenario: 'listed', concurrent: true }], [{ scenario: 'listed' }, { left: ['lost'] }], [{ scenario: 'listed' }, { differ: false }]]) {
    const result = await samePlace(row, options);
    assert.deepEqual([result.rules, result.differences], [[], ['difference']]);
    assert.equal(result.problems.length, 1, 'an unused rule must be a problem');
  }
});
test('a planted defect the same-place rule lets through is a problem', async () => {
  assert.match((await samePlace({ scenario: 'listed' }, { caught: false })).problems.join(), /was not caught/);
});
