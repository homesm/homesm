// The Plan page fits a floor's plan to the screen when it is read (docs/development/ui.md, "The plan page"): it arrives
// after the page is drawn, and is fitted then, once, but not over a view the person moved meanwhile, nor when it changes.
import assert from 'node:assert/strict';
import { after, before, test } from 'node:test';
import { h } from 'preact';
import { answers, done, draw, load, settle } from './harness.mjs';

// The page's size is not measured here: the drawing keeps the one it starts with.
globalThis.ResizeObserver = class {
  observe() {}
  disconnect() {}
};

const places = [
  { id: 'p_home', name: 'Home', type: 'home' },
  { id: 'p_up', name: 'Upstairs', type: 'floor', parent: 'p_home', order: 1 },
  { id: 'p_down', name: 'Downstairs', type: 'floor', parent: 'p_home', order: 0 },
];
/** A plan that is one wall, `w` centimetres long. */
const wall = (w) => ({ v: 1, rooms: [], walls: [{ id: 'w1', points: [[0, 0], [w, 0]], thick: 10 }], openings: [], items: [], furniture: [], labels: [], voids: [] });
let live;
let page;
/** The answers to `GET /places/{id}/plan` still held back, by floor. */
const held = new Map();
const arrive = async (floor, plan) => {
  held.get(floor)(plan);
  held.delete(floor);
  await settle();
};
/** The width of the plan shown, in centimetres. */
const shown = () => Number(page.all((n) => n.localName === 'svg' && n.attributes.viewBox && n.is('plan-svg'))[0].attributes.viewBox.split(' ')[2]);
const press = async (label) => {
  page.all((n) => n.localName === 'button' && n.attributes['aria-label'] === label)[0].click();
  await settle();
};
const open = async (floor) => {
  page.all((n) => n.localName === 'button' && n.textContent === floor)[0].click();
  await settle();
};

before(async () => {
  live = await load('/src/state/live.ts');
  const system = await load('/src/state/system.ts');
  system.setSystem({ name: 'Home', home: 'p_home', version: '0', time_zone: 'UTC' });
  system.session.value = { person: { id: 'u_amy', name: 'Amy' }, rights: { home: 'administer' } };
  live.places.value = places;
  live.devices.value = [];
  answers((_method, path) => {
    const floor = /^\/places\/(\w+)\/plan$/.exec(path)?.[1];
    return floor ? new Promise((r) => held.set(floor, r)) : {};
  });
  const { PlanPage } = await load('/src/plan/PlanPage.tsx');
  page = await draw(h(PlanPage, {}));
});
after(done);

test('a plan is fitted when it arrives, and not again when it changes', async () => {
  const empty = shown();
  await arrive('p_down', wall(5000));
  const fitted = shown();
  assert.ok(fitted >= 5000 && fitted > empty, `${empty} → ${fitted}`);
  // Another page saved the plan: it is read again, and the view stays.
  live.places.value = [...places];
  await settle();
  await arrive('p_down', wall(9000));
  assert.equal(shown(), fitted);
});

test('a view moved before the plan arrived stays the person’s; "Fit to the screen" fits it', async () => {
  await open('Upstairs');
  await press('Zoom in');
  const theirs = shown();
  await arrive('p_up', wall(5000));
  assert.equal(shown(), theirs);
  await press('Fit to the screen');
  assert.ok(shown() >= 5000);
});

test('an answer for a floor left meanwhile is not shown as this floor’s', async () => {
  await open('Downstairs');
  const late = held.get('p_down');
  held.delete('p_down');
  await open('Upstairs');
  await arrive('p_up', wall(3000));
  const up = shown();
  late(wall(9000));
  await settle();
  assert.equal(shown(), up);
});

test('a floor seen from afar shows its devices small and without their values; both come with zooming in', async () => {
  const system = await load('/src/state/system.ts');
  system.catalogue.value = { capabilities: [{ id: 'temperature_measurement', values: [{ id: 'temperature', type: 'number', unit: 'celsius' }] }], units: [], kinds: [] };
  live.devices.value = [{ id: 'd_air', name: 'Air', kind: 'climate_sensor', place: 'p_down', parts: [{ id: 'main', capabilities: [{ capability: 'temperature_measurement' }] }] }];
  live.reading('d_air', 'main', 'temperature_measurement', 'temperature').value = { data: 21.4, quality: 'fresh', at: '2026-12-30T10:00:00.000Z' };
  await open('Downstairs');
  await arrive('p_down', { ...wall(9000), items: [{ device: 'd_air', x: 4500, y: 0 }] });
  /** Its size in pixels, the drawing being 800 wide, and its value. */
  const mark = () => {
    const [it] = page.all((n) => n.is('plan-item'));
    return [Math.round((it.all((n) => n.is('plan-dot'))[0].attributes.r * 800) / shown()), it.all((n) => n.is('plan-value')).map((n) => n.textContent)[0]];
  };
  assert.deepEqual(mark(), [9, undefined]);
  while (shown() > 2400) await press('Zoom in');
  assert.equal(mark()[0], 17);
  assert.match(mark()[1], /21\.4/);
});
