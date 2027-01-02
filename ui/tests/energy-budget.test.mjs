// The Energy page's Budget card (docs/development/ui.md, "Energy"): its
// sentence on track and over, for money and for energy, with the bar's
// values in words; a budget already passed; no budget, which offers "Set a
// monthly budget" to someone who may configure the home and shows nothing
// to anyone else; and the sheet's reading of what is typed. The card's texts
// are in every language, with plural forms where a number stands.
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { after, before, beforeEach, mock, test } from 'node:test';
import { h } from 'preact';
import { answers, done, draw, everyLanguage, load, requests, settle } from './harness.mjs';

const read = (path) => JSON.parse(readFileSync(new URL(path, import.meta.url), 'utf8'));
let system, format, en, card, t;
const en_text = (key, example) => t.t(key, { example });

/** An answer of `GET /energy/budget` for November, 12 days left, with what a test says of it. */
const budget = (more) => ({
  from: '2026-10-31T23:00:00Z',
  to: '2026-11-30T23:00:00Z',
  days_left: 12,
  days_measured: 7,
  currency: 'EUR',
  budget: null,
  goal: null,
  alert: false,
  ...more,
});
const line = (limit, spent, projected) => ({ limit, spent, left: spent === null ? null : limit - spent, projected, pass_on: null, on_track: projected === null ? null : projected <= limit });

before(async () => {
  system = await load('/src/state/system.ts');
  format = await load('/src/text/format.ts');
  en = (await load('/src/text/en.ts')).default;
  card = await load('/src/pages/energy/Budget.tsx');
  t = await load('/src/text/t.ts');
  const unit = (symbol, quantity, factor) => ({ symbol, quantity, factor, offset: 0 });
  format.unitTable.value = { watt_hour: unit('Wh', 'energy', 1), kilowatt_hour: unit('kWh', 'energy', 1000) };
});
after(done);

const configurer = () => (system.session.value = { person: { id: 'u_amy', name: 'Amy' }, rights: { home: 'administer' } });
const member = () => (system.session.value = { person: { id: 'u_mia', name: 'Mia' }, rights: { home: 'control' } });
beforeEach(() => {
  configurer();
  card.forgetBudget();
});

/** The card drawn with this answer. */
async function drawn(answer, fresh = true) {
  if (fresh) card.forgetBudget();
  answers((method, path) => (path === '/energy/budget' ? answer : {}));
  const root = await draw(h(card.BudgetCard, {}));
  await settle();
  return root;
}
const lines = (root) => root.all((n) => n.localName === 'p').map((n) => n.textContent);

test('on track: what is spent of the budget, the days left and the pace, with the leaf', async () => {
  const root = await drawn(budget({ budget: line(80, 46, 74) }));
  const text = lines(root);
  assert.ok(text.includes('€46 of €80 so far, 12 days left · at this pace €74'), text.join('\n'));
  assert.ok(text.includes('On track'), text.join('\n'));
  const state = root.all((n) => n.is('budget-state'))[0];
  assert.ok(state.is('is-ok') && state.all((n) => n.localName === 'svg').length === 1, 'the leaf');
  const meter = root.all((n) => n.attributes.role === 'meter')[0];
  assert.equal(meter.attributes['aria-valuetext'], '€46 of €80');
  assert.ok(!meter.is('tone-warn'));
  assert.ok(root.textContent.includes('Tell me when it will pass'));
});

test('over: the pace and by how much, in the warning tone, never red; the goal in kWh', async () => {
  const root = await drawn(budget({ budget: line(80, 46, 92), goal: line(300000, 205000, 331000) }));
  const text = lines(root);
  assert.ok(text.includes('At this pace €92, over by €12'), text.join('\n'));
  assert.ok(text.includes('205 kWh of 300 kWh so far, 12 days left · at this pace 331 kWh'), text.join('\n'));
  assert.ok(text.includes('At this pace 331 kWh, over by 31 kWh'), text.join('\n'));
  for (const s of root.all((n) => n.is('budget-state'))) assert.ok(s.is('is-over') && !s.all((n) => n.localName === 'svg').length);
  const meters = root.all((n) => n.attributes.role === 'meter');
  assert.ok(meters.every((m) => m.is('tone-warn') && !m.is('tone-danger')));
  assert.equal(meters[1].attributes['aria-valuetext'], '205 kWh of 300 kWh');
  // One day left: the singular.
  const last = await drawn(budget({ days_left: 1, budget: line(80, 79, 81) }));
  assert.ok(lines(last).includes('€79 of €80 so far, 1 day left · at this pace €81'), lines(last).join('\n'));
});

test('passed already, no pace yet, no price: each said in one line', async () => {
  const passed = await drawn(budget({ days_measured: 0, budget: line(80, 83, null) }));
  const text = lines(passed);
  assert.ok(text.includes('€83 of €80 so far, 12 days left'), text.join('\n'));
  assert.ok(text.includes('Over by €3.00 already'), text.join('\n'));
  assert.ok(text.includes('No pace yet: it needs a whole day of figures.'), text.join('\n'));
  const priceless = await drawn(budget({ currency: undefined, budget: line(80, null, null) }));
  assert.ok(lines(priceless).includes('No price is set, so the budget has no figures yet.'), lines(priceless).join('\n'));
});

test('the formula under the (i), and the alert switch the person turns on for themselves', async () => {
  const root = await drawn(budget({ budget: line(80, 46, 74) }));
  assert.ok(!lines(root).includes(en['energy.budget_formula']));
  root.all((n) => n.localName === 'button' && n.attributes['aria-label'] === 'How it is worked out')[0].click();
  await settle();
  assert.ok(lines(root).includes('What is spent so far, and for each day left the mean day of the last 7 days.'));
  requests.length = 0;
  answers((method, path, body) => (path === '/energy/budget/alert' ? budget({ budget: line(80, 46, 74), alert: body.on }) : {}));
  root.all((n) => n.attributes.role === 'switch')[0].click();
  await settle();
  assert.deepEqual(requests.at(-1), { method: 'PUT', path: '/energy/budget/alert', body: { on: true } });
  assert.equal(root.all((n) => n.attributes.role === 'switch')[0].attributes['aria-checked'], 'true');
});

test('no budget: an offer for someone who may configure the home, nothing for anyone else', async () => {
  const root = await drawn(budget({}));
  assert.equal(root.textContent, 'Set a monthly budget');
  assert.ok(root.all((n) => n.localName === 'button' && n.textContent === 'Set a monthly budget').length === 1);
  member();
  const none = await drawn(budget({}));
  assert.equal(none.textContent, '');
  // Someone who may not configure the home has no "Change" either.
  const set = await drawn(budget({ budget: line(80, 46, 74) }));
  assert.ok(!set.all((n) => n.localName === 'button' && n.textContent === 'Change').length);
});

test('the sheet reads numbers as the UI language writes them, and refuses in words what could be read two ways', () => {
  const en = (c, e = '') => card.readBudget(c, e, 'en');
  const de = (c, e = '') => card.readBudget(c, e, 'de');
  assert.deepEqual(en('80'), { body: { cost: 80, energy_wh: null } });
  assert.deepEqual(en('1,000'), { body: { cost: 1000, energy_wh: null } }, 'a thousand in English');
  assert.deepEqual(en('1,234.5', '0.5'), { body: { cost: 1234.5, energy_wh: 500 } });
  assert.deepEqual(en('1,5'), { field: 'cost', error: 'energy.budget_bad_number', example: '1,234.5' }, 'never guessed');
  assert.deepEqual(de('1,5', '300'), { body: { cost: 1.5, energy_wh: 300000 } }, 'one and a half in German');
  assert.deepEqual(de('1.000'), { body: { cost: 1000, energy_wh: null } });
  assert.deepEqual(de('1.234,5'), { body: { cost: 1234.5, energy_wh: null } });
  assert.deepEqual(de('80', '1.5'), { field: 'energy', error: 'energy.budget_bad_number', example: '1.234,5' });
  assert.deepEqual(en('', ''), { field: 'cost', error: 'energy.budget_need_one' });
  assert.deepEqual(en('0'), { field: 'cost', error: 'energy.budget_bad_cost' });
  assert.deepEqual(en('-5'), { field: 'cost', error: 'energy.budget_bad_cost' });
  assert.deepEqual(en('1000001'), { field: 'cost', error: 'energy.budget_bad_cost' });
  assert.deepEqual(en('ten'), { field: 'cost', error: 'energy.budget_bad_number', example: '1,234.5' });
  assert.deepEqual(en('80', '1000000'), { body: { cost: 80, energy_wh: 1e9 } });
  assert.equal(new Intl.NumberFormat('en').format(1234.5), '1,234.5');
  assert.equal(en_text('energy.budget_bad_number', '1,234.5'), 'Write the number as in 1,234.5.');
});

test('the sheet sends what was typed and shows the core’s answer', async () => {
  const root = await drawn(budget({}));
  root.all((n) => n.localName === 'button' && n.textContent === 'Set a monthly budget')[0].click();
  await settle();
  const inputs = root.all((n) => n.localName === 'input');
  assert.equal(inputs.length, 2);
  // Nothing typed: the field says so and nothing is sent.
  requests.length = 0;
  root.all((n) => n.localName === 'form')[0].fire('submit');
  await settle();
  assert.equal(requests.length, 0);
  assert.ok(root.textContent.includes('Enter a budget, a goal or both.'));
  inputs[0].fire('input', { target: { value: '80' } });
  await settle();
  answers((method, path, body) => (method === 'PUT' && path === '/energy/budget' ? budget({ budget: line(body.cost, 46, 74) }) : {}));
  root.all((n) => n.localName === 'form')[0].fire('submit');
  await settle();
  assert.deepEqual(requests.at(-1), { method: 'PUT', path: '/energy/budget', body: { cost: 80, energy_wh: null } });
  assert.ok(lines(root).includes('€46 of €80 so far, 12 days left · at this pace €74'), lines(root).join('\n'));
});

test('a failed read is said with Try again, never taken for no budget', async () => {
  answers((method, path) => (path === '/energy/budget' ? { refusedWith: 500, error: { code: 'internal', message: 'x' } } : {}));
  const root = await draw(h(card.BudgetCard, {}));
  await settle();
  assert.equal(root.textContent, 'The budget could not be loaded.Try again');
  assert.ok(!root.textContent.includes('Set a monthly budget'));
  answers((method, path) => (path === '/energy/budget' ? budget({ budget: line(80, 46, 74) }) : {}));
  root.all((n) => n.localName === 'button' && n.textContent === 'Try again')[0].click();
  await settle();
  assert.ok(lines(root).includes('€46 of €80 so far, 12 days left · at this pace €74'), lines(root).join(' | '));
});

test('with no budget set the sheet says the home currency', async () => {
  const root = await drawn(budget({ days_measured: undefined, currency: 'DKK' }));
  root.all((n) => n.localName === 'button' && n.textContent === 'Set a monthly budget')[0].click();
  await settle();
  const suffixes = root.all((n) => n.is('input-suffix')).map((n) => n.textContent);
  assert.deepEqual(suffixes, ['DKK', 'kWh']);
});

test('drawn again within the hour, as the Overview is for each period, the card asks nothing again', async () => {
  requests.length = 0;
  await drawn(budget({ budget: line(80, 46, 74) }));
  const again = await drawn(budget({ budget: line(80, 50, 90) }), false);
  assert.equal(requests.filter((r) => r.path === '/energy/budget').length, 1);
  assert.ok(lines(again).includes('€46 of €80 so far, 12 days left · at this pace €74'), lines(again).join(' | '));
});

test('on a wall panel the card shows its figures only: no alert switch, no Change, and no offer of a budget', async () => {
  const panel = await load('/src/state/panel.ts');
  panel.panel.value = { page: '' };
  try {
    const root = await drawn(budget({ budget: line(80, 46, 74) }));
    assert.ok(lines(root).includes('€46 of €80 so far, 12 days left · at this pace €74'), lines(root).join(' | '));
    assert.equal(root.all((n) => n.attributes.role === 'switch').length, 0, 'no alert switch');
    assert.ok(!root.textContent.includes('Tell me when it will pass'));
    assert.equal(root.all((n) => n.localName === 'button' && n.textContent === 'Change').length, 0, 'no Change');
    const none = await drawn(budget({}));
    assert.equal(none.textContent, '', 'no offer of a budget');
  } finally {
    panel.panel.value = null;
  }
  // Off the panel, the same person has both.
  const root = await drawn(budget({ budget: line(80, 46, 74) }));
  assert.equal(root.all((n) => n.attributes.role === 'switch').length, 1);
  assert.equal(root.all((n) => n.localName === 'button' && n.textContent === 'Change').length, 1);
});

test('the card follows the page’s reads: within the hour it asks nothing again, the next hour’s read brings a new answer', async () => {
  const { render } = await import('preact');
  const ctx = (n) => ({ use: { n }, period: 'day', query: {}, current: true, reload() {}, wall: false });
  let answer = budget({ budget: line(80, 46, 74) });
  answers((method, path) => (path === '/energy/budget' ? answer : {}));
  mock.timers.enable({ apis: ['Date'], now: Date.parse('2026-11-18T10:20:00Z') });
  try {
    requests.length = 0;
    const root = await draw(h(card.BudgetCard, { ctx: ctx(1) }));
    assert.ok(lines(root).includes('€46 of €80 so far, 12 days left · at this pace €74'), lines(root).join(' | '));
    // The page reads its figures again within the hour: the budget kept is still the hour's.
    answer = budget({ budget: line(80, 49, 80) });
    mock.timers.tick(30 * 60_000);
    render(h(card.BudgetCard, { ctx: ctx(2) }), root);
    await settle();
    assert.equal(requests.filter((r) => r.path === '/energy/budget').length, 1, 'not asked again within the hour');
    // The next hour begins with the page's read: the card reads its own again and shows the new answer.
    mock.timers.tick(30 * 60_000);
    render(h(card.BudgetCard, { ctx: ctx(3) }), root);
    await settle();
    assert.equal(requests.filter((r) => r.path === '/energy/budget').length, 2, 'read again in the next hour');
    assert.ok(lines(root).includes('€49 of €80 so far, 12 days left · at this pace €80'), lines(root).join(' | '));
    // A read again that fails keeps the month's budget shown while the month holds; past it, it says so.
    answer = { refusedWith: 500, error: { code: 'internal', message: 'x' } };
    mock.timers.tick(60 * 60_000);
    render(h(card.BudgetCard, { ctx: ctx(4) }), root);
    await settle();
    assert.ok(lines(root).includes('€49 of €80 so far, 12 days left · at this pace €80'), lines(root).join(' | '));
    mock.timers.setTime(Date.parse('2026-12-01T00:10:00Z'));
    render(h(card.BudgetCard, { ctx: ctx(5) }), root);
    await settle();
    assert.equal(root.textContent, 'The budget could not be loaded.Try again', 'never last month’s budget as this one');
  } finally {
    mock.timers.reset();
  }
});

test('every text of the card in every language, with plural forms where a number stands', () => {
  const langs = { en, ...everyLanguage() };
  const keys = Object.keys(en).filter((k) => k.startsWith('energy.budget'));
  assert.ok(keys.length >= 20);
  for (const [l, d] of Object.entries(langs))
    for (const k of keys) {
      assert.ok(d[k], `${l}: ${k}`);
      if (k === 'energy.budget_spent') assert.deepEqual(Object.keys(d[k]).sort(), [...new Intl.PluralRules(l).resolvedOptions().pluralCategories].sort(), `${l}: ${k}`);
    }
});
