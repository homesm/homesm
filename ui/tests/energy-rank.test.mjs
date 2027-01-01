// The Energy page's ranked list by cost or by energy (docs/development/ui.md,
// "Energy"): both orders with everything else ranked among the parts, ties
// in the core's order, the grid's price breaking a tie of cost once the
// parts carry it; the line when the first place differs, and when only the
// order below does; no switch without a currency; the card's Cost | Energy
// switch, which changes the order and is kept in this browser, and works
// where the browser keeps nothing. The grid's price breaks ties only when
// every row carries it, so each order is a total order whatever the order
// the rows come in.
import assert from 'node:assert/strict';
import { after, afterEach, before, beforeEach, test } from 'node:test';
import { h, render } from 'preact';
import { Router } from 'wouter-preact';
import { memoryLocation } from 'wouter-preact/memory-location';
import { done, draw, load, settle } from './harness.mjs';

let rank, live, system, format, RankedCard;
const part = (id, caps) => ({ id, capabilities: caps.map((capability) => ({ capability })) });
const device = (id, name) => ({ id, name, module: 'zigbee', kind: 'plug', parts: [part('main', ['onoff', 'energy_meter'])] });
const DEVICES = [device('d_dryer', 'Dryer'), device('d_heat', 'Heat pump'), device('d_tv', 'TV')];
const p = (device, wh, cost, more) => ({ device, part: 'main', wh, cost, estimated: false, ...more });

/** An answer of `GET /energy` for today, with what a test says of it. */
const use = (more) => ({
  from: '2026-11-28T00:00:00Z',
  to: '2026-11-29T00:00:00Z',
  currency: 'EUR',
  price: 'fixed',
  measured_wh: 9000,
  estimated_wh: 0,
  energy_cost: 2,
  cost: 2,
  days: [],
  // The dryer ran in dear hours, the heat pump in cheap ones.
  parts: [p('d_dryer', 2000, 0.9), p('d_heat', 5000, 0.8), p('d_tv', 500, 0.1)],
  unmetered: [],
  ...more,
});
/** A row's name, as the card says it. */
const name = (r) => (r.part ? DEVICES.find((d) => d.id === r.part.device).name : 'Everything else');
const order = (rows) => rows.map(name);

/** What the browser keeps, for the test to read and set; `off` makes every use of it throw, as a browser with storage off does. */
const stored = new Map();
let off = false;
globalThis.localStorage = {
  getItem: (k) => {
    if (off) throw new Error('storage is off');
    return stored.get(k) ?? null;
  },
  setItem: (k, v) => {
    if (off) throw new Error('storage is off');
    stored.set(k, String(v));
  },
  removeItem: (k) => stored.delete(k),
};

before(async () => {
  rank = await load('/src/energy/rank.ts');
  live = await load('/src/state/live.ts');
  system = await load('/src/state/system.ts');
  format = await load('/src/text/format.ts');
  ({ RankedCard } = await load('/src/energy/overview.tsx'));
});
after(done);
const drawn = [];
afterEach(() => drawn.splice(0).forEach((at) => render(null, at)));
beforeEach(() => {
  stored.clear();
  off = false;
  system.session.value = { person: { id: 'u_amy', name: 'Amy' }, rights: { home: 'administer' } };
  system.setSystem({ name: 'Home', version: '0', setup_needed: false, safe_mode: false, time_zone: 'Europe/London', languages: ['en'], energy: { price_per_kwh: 0.3, currency: 'EUR' } });
  format.unitTable.value = { watt_hour: { symbol: 'Wh', quantity: 'energy', factor: 1, offset: 0 }, kilowatt_hour: { symbol: 'kWh', quantity: 'energy', factor: 1000, offset: 0 } };
  live.devices.value = DEVICES;
});

test('by cost and by energy, everything else ranked among the parts', () => {
  const rows = rank.rankRows(use({ home: { wh: 12000 }, rest: { wh: 3500, cost: 1.2 } }));
  assert.deepEqual(order(rows), ['Dryer', 'Heat pump', 'TV', 'Everything else'], "as the core sent them, the rest after the parts");
  assert.deepEqual(order(rank.ranked(rows, 'cost')), ['Everything else', 'Dryer', 'Heat pump', 'TV']);
  assert.deepEqual(order(rank.ranked(rows, 'energy')), ['Heat pump', 'Everything else', 'Dryer', 'TV']);
  // No rest without the home's figures, nor when the parts counted all of it or more.
  assert.equal(rank.rankRows(use({ rest: { wh: 3500 } })).length, 3);
  assert.equal(rank.rankRows(use({ home: { wh: 7500 }, rest: { wh: -100, reason: 'meters_disagree' } })).length, 3);
  // A cost below zero (negative prices) is the least.
  assert.deepEqual(order(rank.ranked(rank.rankRows(use({ parts: [p('d_dryer', 2000, -0.2), p('d_tv', 100, 0.01)] })), 'cost')), ['TV', 'Dryer']);
});

test("ties: a tie of cost goes to the energy, a tie of energy to the cost, then the core's order", () => {
  const rows = rank.rankRows(use({ parts: [p('d_tv', 1000, 0.5), p('d_dryer', 3000, 0.5), p('d_heat', 3000, 0.7)] }));
  assert.deepEqual(order(rank.ranked(rows, 'cost')), ['Heat pump', 'Dryer', 'TV']);
  assert.deepEqual(order(rank.ranked(rows, 'energy')), ['Heat pump', 'Dryer', 'TV']);
  const same = rank.rankRows(use({ parts: [p('d_tv', 1000, 0.5), p('d_dryer', 1000, 0.5)] }));
  assert.deepEqual(order(rank.ranked(same, 'cost')), ['TV', 'Dryer'], "in every way the same: the core's order");
  assert.deepEqual(order(rank.ranked(same, 'energy')), ['TV', 'Dryer']);
  assert.equal(rank.orderLine(same, 'cost', name), null);
});

test("the grid's price breaks a tie of cost once the parts carry it (Decision 6), never the cost's own order", () => {
  // The same paid; at the grid's price the TV would have cost more (it ran on the sun less).
  const rows = rank.rankRows(use({ parts: [p('d_dryer', 3000, 0.5, { cost_at_grid_price: 0.6 }), p('d_tv', 1000, 0.5, { cost_at_grid_price: 0.9 }), p('d_heat', 9000, 0.4, { cost_at_grid_price: 2.5 })] }));
  assert.deepEqual(order(rank.ranked(rows, 'cost')), ['TV', 'Dryer', 'Heat pump'], 'cost first, the grid price next, before the energy');
  assert.deepEqual(order(rank.ranked(rows, 'energy')), ['Heat pump', 'Dryer', 'TV']);
  // Where one of the two has none, the energy decides.
  const one = rank.rankRows(use({ parts: [p('d_tv', 1000, 0.5, { cost_at_grid_price: 0.9 }), p('d_dryer', 3000, 0.5)] }));
  assert.deepEqual(order(rank.ranked(one, 'cost')), ['Dryer', 'TV']);
  // The same energy and cost: the grid's price orders them in both, so the line says nothing that is not so.
  const even = rank.rankRows(use({ parts: [p('d_dryer', 1000, 0.5, { cost_at_grid_price: 0.6 }), p('d_tv', 1000, 0.5, { cost_at_grid_price: 0.9 })] }));
  assert.deepEqual(order(rank.ranked(even, 'cost')), ['TV', 'Dryer']);
  assert.deepEqual(order(rank.ranked(even, 'energy')), ['TV', 'Dryer']);
  assert.equal(rank.orderLine(even, 'cost', name), null);
  assert.equal(rank.orderLine(even, 'energy', name), null);
});


test('the line: who is first in each order when that differs; that the order below differs, by the order not shown; nothing when the same', () => {
  const rows = rank.rankRows(use());
  assert.equal(rank.orderLine(rows, 'cost', name), 'Dryer costs the most; Heat pump uses the most energy.');
  assert.equal(rank.orderLine(rows, 'energy', name), 'Dryer costs the most; Heat pump uses the most energy.');
  const below = rank.rankRows(use({ parts: [p('d_heat', 5000, 1.5), p('d_dryer', 1000, 0.5), p('d_tv', 2000, 0.4)] }));
  assert.equal(rank.orderLine(below, 'cost', name), 'By energy the order is different.');
  assert.equal(rank.orderLine(below, 'energy', name), 'By cost the order is different.');
  const same = rank.rankRows(use({ parts: [p('d_heat', 5000, 1.5), p('d_dryer', 2000, 0.5)] }));
  assert.equal(rank.orderLine(same, 'cost', name), null);
  assert.equal(rank.orderLine(rank.rankRows(use({ parts: [p('d_tv', 100, 0.1)] })), 'cost', name), null, 'one row has one order');
  // Everything else named as the list names it.
  const rest = rank.rankRows(use({ home: { wh: 12000 }, rest: { wh: 3500, cost: 1.2 } }));
  assert.equal(rank.orderLine(rest, 'cost', name), 'Everything else costs the most; Heat pump uses the most energy.');
});

/** The card for an answer, drawn as the Overview draws it. */
async function card(answer) {
  const ctx = { use: answer, period: 'day', query: { period: 'day' }, current: true, reload() {} };
  const at = await draw(h(Router, { hook: memoryLocation({ path: '/energy' }).hook }, h(RankedCard, { ctx })));
  drawn.push(at);
  return at;
}
const titles = (at) => at.all((n) => n.is('row-title')).map((n) => n.textContent);
const radios = (at) => at.all((n) => n.attributes.role === 'radio');
const chosen = (at) => radios(at).find((n) => String(n.attributes['aria-checked']) === 'true')?.textContent;
const heading = (at) => at.all((n) => n.is('card-title'))[0].textContent;
const line = (at) => at.all((n) => n.is('energy-order-line')).map((n) => n.textContent);

test('the card: the switch only with a currency, by cost first; Energy orders by energy, says so in the title and is kept in this browser', async () => {
  let at = await card(use());
  const group = at.all((n) => n.attributes.role === 'radiogroup')[0];
  assert.equal(group?.attributes['aria-label'], 'Order by');
  assert.deepEqual(radios(at).map((n) => n.textContent), ['Cost', 'Energy']);
  assert.equal(chosen(at), 'Cost');
  assert.equal(heading(at), 'What costs the most');
  assert.deepEqual(titles(at), ['Dryer', 'Heat pump', 'TV']);
  assert.deepEqual(line(at), ['Dryer costs the most; Heat pump uses the most energy.']);
  radios(at)[1].click();
  await settle();
  assert.equal(chosen(at), 'Energy');
  assert.equal(heading(at), 'What uses the most');
  assert.deepEqual(titles(at), ['Heat pump', 'Dryer', 'TV']);
  assert.deepEqual(line(at), ['Dryer costs the most; Heat pump uses the most energy.'], 'the line stays');
  // Each bar its share of the first by what is ordered: the heat pump's energy is the most.
  const bars = at.all((n) => n.attributes.role === 'meter').map((n) => [n.attributes['aria-label'], Number(n.attributes['aria-valuenow']), Number(n.attributes['aria-valuemax'])]);
  assert.deepEqual(bars, [['Heat pump', 5000, 5000], ['Dryer', 2000, 5000], ['TV', 500, 5000]]);
  assert.equal(stored.get('homesm.energy.rank'), 'energy');
  // Opened again in this browser: by energy.
  at = await card(use());
  assert.equal(chosen(at), 'Energy');
  assert.deepEqual(titles(at), ['Heat pump', 'Dryer', 'TV']);
  radios(at)[0].click();
  await settle();
  assert.deepEqual(titles(at), ['Dryer', 'Heat pump', 'TV']);
  assert.equal(stored.get('homesm.energy.rank'), 'cost');
});

test('the card without a currency: no switch and no line, by energy, whatever was chosen', async () => {
  stored.set('homesm.energy.rank', 'cost');
  const at = await card(use({ currency: undefined, cost: undefined, energy_cost: undefined, parts: [p('d_dryer', 2000), p('d_heat', 5000), p('d_tv', 500)] }));
  assert.equal(radios(at).length, 0);
  assert.equal(line(at).length, 0);
  assert.equal(heading(at), 'What uses the most');
  assert.deepEqual(titles(at), ['Heat pump', 'Dryer', 'TV']);
});

test('everything else among the parts on the card, and the order below said in words', async () => {
  const at = await card(use({ home: { wh: 12000 }, rest: { wh: 3500, cost: 1.2 } }));
  assert.deepEqual(titles(at), ['Everything else', 'Dryer', 'Heat pump', 'TV']);
  radios(at)[1].click();
  await settle();
  assert.deepEqual(titles(at), ['Heat pump', 'Everything else', 'Dryer', 'TV']);
  const below = await card(use({ parts: [p('d_heat', 5000, 1.5), p('d_dryer', 1000, 0.5), p('d_tv', 2000, 0.4)] }));
  assert.deepEqual(line(below), ['By cost the order is different.'], 'by energy, as chosen above');
});

test('with storage off the card works: by cost, and the switch still orders', async () => {
  off = true;
  const at = await card(use());
  assert.equal(chosen(at), 'Cost');
  radios(at)[1].click();
  await settle();
  assert.equal(chosen(at), 'Energy');
  assert.deepEqual(titles(at), ['Heat pump', 'Dryer', 'TV']);
});

test('the card: two of the same cost and energy stand in the same order either way, by the grid price, with no line', async () => {
  const even = use({ parts: [p('d_dryer', 1000, 0.5, { cost_at_grid_price: 0.6 }), p('d_tv', 1000, 0.5, { cost_at_grid_price: 0.9 }), p('d_heat', 400, 0.2, { cost_at_grid_price: 0.2 })] });
  let at = await card(even);
  assert.deepEqual(titles(at), ['TV', 'Dryer', 'Heat pump']);
  assert.deepEqual(line(at), []);
  radios(at)[1].click();
  await settle();
  assert.deepEqual(titles(at), ['TV', 'Dryer', 'Heat pump']);
  assert.deepEqual(line(at), [], 'by energy too');
  at = await card(use());
  assert.deepEqual(line(at), ['Dryer costs the most; Heat pump uses the most energy.']);
});

test("the grid's price breaks ties only when every row carries it: one order whatever the order the rows come in, and no line for a tie", () => {
  // The same cost; A (the dryer) at a grid price of 1 and 10 Wh, B (the TV) with none and 5 Wh, C (the heat pump) at 2 and 1 Wh.
  const A = p('d_dryer', 10, 0.5, { cost_at_grid_price: 1 });
  const B = p('d_tv', 5, 0.5);
  const C = p('d_heat', 1, 0.5, { cost_at_grid_price: 2 });
  const orders = [
    [A, B, C],
    [A, C, B],
    [B, A, C],
    [B, C, A],
    [C, A, B],
    [C, B, A],
  ];
  for (const parts of orders) {
    const rows = rank.rankRows(use({ parts }));
    const given = order(rows).join(', ');
    assert.deepEqual(order(rank.ranked(rows, 'cost')), ['Dryer', 'TV', 'Heat pump'], `by cost from ${given}: B has no grid price, so the energy decides`);
    assert.deepEqual(order(rank.ranked(rows, 'energy')), ['Dryer', 'TV', 'Heat pump'], `by energy from ${given}`);
    assert.equal(rank.orderLine(rows, 'cost', name), null, `from ${given}`);
    assert.equal(rank.orderLine(rows, 'energy', name), null, `from ${given}`);
  }
  // When every row carries it, it breaks the tie of cost before the energy.
  const all = rank.rankRows(use({ parts: [A, { ...B, cost_at_grid_price: 1.5 }, C] }));
  assert.deepEqual(order(rank.ranked(all, 'cost')), ['Heat pump', 'TV', 'Dryer']);
});
