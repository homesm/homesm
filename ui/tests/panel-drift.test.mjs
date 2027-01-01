// A wall panel's guard against burn-in (docs/development/ui.md, "Energy";
// Decision 19), on a fake clock: the Energy page's content moves every 10
// minutes of the clock through 8 places, none more than 4 px from where it
// stands, with a 2 s ease, and with none, though it still moves, for a person
// who asks for less motion; nothing off a panel; back in its place and no
// more moves once the page is left. The panel's Energy page, its own or over
// another start, drifts; leaving it ends that; the panel's rule that hides a
// page's actions still reaches the Energy page through the drift's box.
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { after, afterEach, before, beforeEach, mock, test } from 'node:test';
import { h, render } from 'preact';
import { useRef } from 'preact/hooks';
import { act } from 'preact/test-utils';
import { Router } from 'wouter-preact';
import { memoryLocation } from 'wouter-preact/memory-location';
import { answers, done, draw, load, settle } from './harness.mjs';

// The chart is drawn at its box's width; the test's page has none.
globalThis.ResizeObserver = class {
  observe() {}
  disconnect() {}
};
// A wall panel marks the page's root, which the stand-in page has no class list for.
document.documentElement.classList ??= { add() {}, remove() {} };

const MIN = 60_000;
/** Saturday 28 November 2026, 10:03 UTC: 3 minutes into a 10 minutes of the clock. */
const T0 = Date.parse('2026-11-28T10:03:00Z');
let drift, panelState, live, system, format;
/** What `prefers-reduced-motion: reduce` answers. */
let less = false;
const realMedia = globalThis.matchMedia;

before(async () => {
  drift = await load('/src/shell/drift.ts');
  panelState = await load('/src/state/panel.ts');
  live = await load('/src/state/live.ts');
  system = await load('/src/state/system.ts');
  format = await load('/src/text/format.ts');
  await load('/src/shell/Panel.tsx');
  await load('/src/pages/Energy.tsx');
});
after(async () => {
  globalThis.matchMedia = realMedia;
  await done();
});
beforeEach(() => {
  less = false;
  globalThis.matchMedia = (q) => ({ matches: q === '(prefers-reduced-motion: reduce)' && less, addEventListener() {}, removeEventListener() {} });
  panelState.panel.value = { page: '' };
});
afterEach(() => mock.timers.reset());

/** A box that drifts, drawn on the fake clock with its effects run at once; `el` is its element. */
function box() {
  const at = document.createElement('div');
  document.body.appendChild(at);
  function Box() {
    const ref = useRef(null);
    drift.useDrift(ref);
    return h('div', { ref });
  }
  act(() => render(h(Box, {}), at));
  const el = at.childNodes[0];
  return { el: () => el, leave: () => act(() => render(null, at)) };
}
const place = (el) => /^translate\((-?\d+)px, (-?\d+)px\)$/.exec(el.style.transform)?.slice(1).map(Number) ?? null;

test('8 places within 4 px, one for each 10 minutes of the clock, round again after the eighth', () => {
  assert.equal(drift.DRIFT.length, 8);
  assert.equal(new Set(drift.DRIFT.map((p) => p.join())).size, 8, 'each a place of its own');
  for (const [x, y] of drift.DRIFT) assert.ok(Math.abs(x) <= 4 && Math.abs(y) <= 4, `${x}, ${y}`);
  assert.equal(drift.DRIFT_EVERY, 10 * MIN);
  const start = Math.floor(T0 / drift.DRIFT_EVERY) * drift.DRIFT_EVERY;
  assert.deepEqual(drift.driftAt(start), drift.driftAt(start + 10 * MIN - 1));
  assert.notDeepEqual(drift.driftAt(start), drift.driftAt(start + 10 * MIN));
  assert.deepEqual(drift.driftAt(start), drift.driftAt(start + 80 * MIN));
});

test('on a panel the content moves at each 10 minutes of the clock with a 2 s ease, the first place at once and still', () => {
  mock.timers.enable({ apis: ['setTimeout', 'Date'], now: T0 });
  const { el } = box();
  assert.deepEqual(place(el()), [...drift.driftAt(T0)], 'where the clock stands, at once');
  assert.equal(el().style.transition, 'none', 'no movement as the page opens');
  mock.timers.tick(7 * MIN - 1);
  assert.deepEqual(place(el()), [...drift.driftAt(T0)], 'not before the 10 minutes are up');
  mock.timers.tick(1);
  assert.deepEqual(place(el()), [...drift.driftAt(T0 + 7 * MIN)]);
  assert.notDeepEqual(place(el()), [...drift.driftAt(T0)]);
  assert.equal(el().style.transition, 'transform 2s ease');
  // Every 10 minutes after: each of the 8 places, within 4 px.
  const seen = new Set();
  for (let i = 0; i < 8; i++) {
    const [x, y] = place(el());
    assert.ok(Math.abs(x) <= 4 && Math.abs(y) <= 4);
    seen.add(`${x},${y}`);
    mock.timers.tick(10 * MIN);
  }
  assert.equal(seen.size, 8);
});

test('kept for a person who asks for less motion: it still moves, with no transition', () => {
  less = true;
  mock.timers.enable({ apis: ['setTimeout', 'Date'], now: T0 });
  const { el } = box();
  const first = place(el());
  mock.timers.tick(7 * MIN);
  assert.notDeepEqual(place(el()), first, 'a shift every 10 minutes is no movement: it stays');
  assert.equal(el().style.transition, 'none');
});

test('none off a panel', () => {
  panelState.panel.value = null;
  mock.timers.enable({ apis: ['setTimeout', 'Date'], now: T0 });
  const { el } = box();
  assert.equal(el().style.transform, undefined);
  mock.timers.tick(60 * MIN);
  assert.equal(el().style.transform, undefined);
  assert.equal(el().style.transition, undefined);
});

test('stopped when the page is left: back in its place, and no more moves', () => {
  mock.timers.enable({ apis: ['setTimeout', 'Date'], now: T0 });
  const { el, leave } = box();
  const node = el();
  assert.ok(place(node));
  leave();
  assert.equal(node.style.transform, '');
  assert.equal(node.style.transition, '');
  mock.timers.tick(60 * MIN);
  assert.equal(node.style.transform, '', 'its timer is gone');
});

/** A wall panel the hub knows, starting where `start` says, at a route, as the app draws it. */
async function panelAt(start, path) {
  const today = { from: '2026-11-27T23:00:00Z', to: '2026-11-28T23:00:00Z', measured_wh: 1000, estimated_wh: 0, days: [], parts: [], unmetered: [] };
  answers((method, p) => {
    if (p === '/panels/pn_hall') return { id: 'pn_hall', name: 'Hall', start, clock: false, pin: false };
    if (p.startsWith('/energy')) return today;
    if (p === '/devices') return live.devices.value;
    if (p === '/places') return [];
    return {};
  });
  panelState.panel.value = { page: '', id: 'pn_hall' };
  const { Panel } = await load('/src/shell/Panel.tsx');
  const loc = memoryLocation({ path, record: true });
  const at = await draw(h(Router, { hook: loc.hook }, h(Panel, {})));
  await settle(500);
  return { at, loc };
}
const drifting = (at) => at.all((n) => typeof n.style?.transform === 'string' && n.style.transform.startsWith('translate('));

/** The home the panel's tests show, with one plug that counts energy. */
function home() {
  system.session.value = { person: { id: 'u_amy', name: 'Amy' }, rights: { home: 'administer' } };
  system.setSystem({ name: 'Home', energy_on: true, home: 'p_home', version: '0', setup_needed: false, safe_mode: false, time_zone: 'Europe/London', languages: ['en'] });
  format.unitTable.value = { watt_hour: { symbol: 'Wh', quantity: 'energy', factor: 1, offset: 0 } };
  live.devices.value = [{ id: 'd_plug', name: 'Fridge plug', module: 'zigbee', kind: 'plug', parts: [{ id: 'main', capabilities: [{ capability: 'energy_meter' }] }] }];
}

test("the panel's Energy page drifts, its own or over another start; leaving it ends that", async () => {
  home();
  // The clock alone is the test's (the page's own waits are the harness's): 10:03, the fifth place.
  mock.timers.enable({ apis: ['Date'], now: T0 });
  assert.deepEqual(drift.driftAt(T0), [-3, -4]);
  const own = await panelAt('energy', '/');
  const main = own.at.all((n) => n.localName === 'main')[0];
  const [moved] = drifting(main);
  assert.ok(moved, 'the page on a panel that starts on it');
  assert.deepEqual(place(moved), [-3, -4]);
  assert.match(moved.textContent, /All together/, 'its content: the Energy page');
  render(null, own.at);
  assert.equal(moved.style.transform, '', 'the panel left: back in its place');
  // Over a panel that starts on the plan: drifts while it is shown, back when Back closes it.
  const over = await panelAt('plan', '/energy');
  const dialog = over.at.all((n) => n.localName === 'dialog' && n.open)[0];
  const [inDialog] = drifting(dialog);
  assert.ok(inDialog, 'the page over the panel');
  over.loc.navigate('/');
  await settle(300);
  assert.equal(inDialog.style.transform, '', 'the page left');
  assert.equal(drifting(over.at).length, 0);
  render(null, over.at);
});

/**
 * Whether a CSS selector of descendant and child combinators and classes matches a node of the page: `.is-panel`,
 * which the panel sets on the page's root, is taken as there.
 */
function matches(node, selector) {
  const parts = selector.trim().replace(/\s*>\s*/g, ' > ').split(/\s+/).filter((x) => x !== '.is-panel' && x !== 'html.is-panel');
  const fits = (n, compound) => !!n?.is && compound.split('.').filter(Boolean).every((c) => n.is(c));
  const at = (n, i) => {
    if (!fits(n, parts[i])) return false;
    if (i === 0) return true;
    if (parts[i - 1] === '>') return at(n.parentNode, i - 2);
    for (let up = n.parentNode; up; up = up.parentNode) if (at(up, i - 1)) return true;
    return false;
  };
  return at(node, parts.length - 1);
}

test("the panel's rule that hides a page's actions reaches the Energy page through the drift's box", async () => {
  home();
  mock.timers.enable({ apis: ['Date'], now: T0 });
  const css = readFileSync(new URL('../src/shell/panel.css', import.meta.url), 'utf8');
  const rule = /([^{}]*\.page-actions[^{}]*)\{\s*display: none;\s*\}/.exec(css);
  assert.ok(rule, 'the rule');
  const selectors = rule[1].replace(/\/\*[\s\S]*?\*\//g, '').split(',');
  const own = await panelAt('energy', '/');
  const head = own.at.all((n) => n.is('page-head'))[0];
  assert.ok(head, "the Energy page's head");
  assert.ok(drifting(own.at)[0].contains(head), 'inside the drift');
  // An action in the page's head, as a page with actions has it.
  const actions = document.createElement('div');
  actions.setAttribute('class', 'page-actions');
  head.appendChild(actions);
  assert.ok(selectors.some((x) => matches(actions, x)), `hidden on the panel: ${selectors.map((x) => x.trim()).join(' | ')}`);
  // The matcher holds the rule to the page's structure: an action deeper in the page is not the page's.
  const card = document.createElement('div');
  card.setAttribute('class', 'page-head');
  const inner = document.createElement('div');
  inner.setAttribute('class', 'page-actions');
  card.appendChild(inner);
  own.at.all((n) => n.is('card'))[0].appendChild(card);
  assert.ok(!selectors.some((x) => matches(inner, x) && x.includes('page-actions')), 'a card\'s own head is not the page\'s');
  render(null, own.at);
});
