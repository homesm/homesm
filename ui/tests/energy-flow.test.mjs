// The flow picture (docs/development/ui.md, "Energy", the flow picture),
// drawn from data: a node only for what the data has; the top row always the
// grid, the sun and the battery in their places, their lines along it and
// into the roof; the car under the house, first; no label touching another or
// a node and no word cut at 296, 311, 360, 375, 640 and 800 px (what a phone
// leaves the picture too) in every language the UI has, on a 320 px phone
// only the top row's longest words broken, each with a hyphen, every other
// one under the house a level lower where the row is too narrow for its
// words, and no label leaving the picture or touching another or a node for
// random data from 240 px in every language; the picture's label built from its
// values and a hidden list of every value; lines that move only when the data
// says so and never under reduced motion; one column at 360 px with the
// labels under the nodes; stale nodes greyed with their last value; the
// battery's losses off the battery; gas, water and heat as tiles joined to no
// line, water in litres or m³, gas in m³; and a tap naming the node.
import assert from 'node:assert/strict';
import { after, before, test } from 'node:test';
import { h } from 'preact';
import { done, draw, load, servedTexts, settle } from './harness.mjs';

let Flow, layoutFlow, flowLabel, overlaps, hitsCircle;

before(async () => {
  const format = await load('/src/text/format.ts');
  format.unitTable.value = {
    watt_hour: { symbol: 'Wh', quantity: 'energy', factor: 1, offset: 0 },
    kilowatt_hour: { symbol: 'kWh', quantity: 'energy', factor: 1000, offset: 0 },
    watt: { symbol: 'W', quantity: 'power', factor: 1, offset: 0 },
    kilowatt: { symbol: 'kW', quantity: 'power', factor: 1000, offset: 0 },
    litre: { symbol: 'L', quantity: 'volume', factor: 1, offset: 0 },
    cubic_metre: { symbol: 'm³', quantity: 'volume', factor: 1000, offset: 0 },
  };
  ({ Flow, layoutFlow, flowLabel, overlaps, hitsCircle } = await load('/src/energy/Flow.tsx'));
});
after(done);

/** Most homes: the grid, the house, its three largest rooms or devices and everything else. */
const plain = () => ({
  unit: 'Wh',
  moving: false,
  grid: { drawn: 6600, returned: 0 },
  home: { used: 6600, from: { grid: 6600, sun: 0, battery: 0 } },
  items: [
    { id: 'r_kitchen', name: 'Kitchen', value: 2500, kind: 'room' },
    { id: 'd_heat_pump', name: 'Heat pump', value: 1500, kind: 'device' },
    { id: 'd_tv', name: 'Television', value: 500, kind: 'device', estimated: true },
  ],
  flows: [{ from: 'grid', to: 'home', value: 6600 }],
});

/** A home with solar, a battery and a car, gas, water and heat. The car's charging is part of what the house used. */
const full = () => ({
  unit: 'Wh',
  moving: true,
  grid: { drawn: 2300, returned: 900, lowCarbon: 0.62 },
  sun: { produced: 7200 },
  battery: { charged: 1200, discharged: 800, level: 64, losses: 120 },
  car: { charged: 3000 },
  home: { used: 8200, from: { grid: 2300, sun: 5100, battery: 800 } },
  items: [{ id: 'r_kitchen', name: 'Kitchen', value: 3600, kind: 'room' }],
  flows: [
    { from: 'sun', to: 'home', value: 5100 },
    { from: 'grid', to: 'home', value: 2300 },
    { from: 'battery', to: 'home', value: 800 },
    { from: 'sun', to: 'battery', value: 1200 },
    { from: 'sun', to: 'grid', value: 900 },
  ],
  gas: { value: 3200, unit: 'litre' },
  water: { value: 412 },
  heat: { value: 18000 },
});

/** A month of everything at once: long names, large numbers, the grid and the battery trading both ways, a car that gave back, a stale sun. */
const month = () => ({
  unit: 'Wh',
  moving: false,
  grid: { drawn: 412300, returned: 318900, lowCarbon: 0.47 },
  sun: { produced: 1234500, stale: true },
  battery: { charged: 254100, discharged: 231800, level: 9, losses: 22300 },
  car: { charged: 312400, returned: 41200 },
  home: { used: 1034000, from: { grid: 392300, sun: 409900, battery: 231800 } },
  items: [
    { id: 'r_living', name: 'Living room', value: 210500, kind: 'room' },
    { id: 'd_heat_pump', name: 'Heat pump in the cellar', value: 198700, kind: 'device' },
    { id: 'd_dishwasher', name: 'Dishwasher', value: 90100, kind: 'device', estimated: true },
  ],
  flows: [
    { from: 'sun', to: 'home', value: 409900 },
    { from: 'grid', to: 'home', value: 392300 },
    { from: 'battery', to: 'home', value: 231800 },
    { from: 'sun', to: 'grid', value: 318900 },
    { from: 'sun', to: 'battery', value: 234100 },
    { from: 'grid', to: 'battery', value: 20000 },
    { from: 'battery', to: 'grid', value: 1500 },
  ],
  gas: { value: 85200, unit: 'litre' },
  water: { value: 9400 },
  heat: { value: 1250000 },
});

/** The case review found: the grid, the sun and a battery that gave more than it took, with losses, and the car, items and the rest under the house. */
const crowded = () => ({
  unit: 'Wh',
  moving: true,
  grid: { drawn: 2300, returned: 0 },
  sun: { produced: 7200 },
  battery: { charged: 300, discharged: 800, losses: 60 },
  car: { charged: 3000 },
  home: { used: 9900, from: { grid: 2300, sun: 6800, battery: 800 } },
  items: [
    { id: 'r_living', name: 'Living room', value: 2500, kind: 'room' },
    { id: 'r_kitchen', name: 'Kitchen', value: 1200, kind: 'room' },
    { id: 'd_tv', name: 'Television', value: 800, kind: 'device' },
  ],
  flows: [
    { from: 'sun', to: 'home', value: 6800 },
    { from: 'sun', to: 'battery', value: 300 },
    { from: 'grid', to: 'home', value: 2300 },
    { from: 'battery', to: 'home', value: 800 },
  ],
  gas: { value: 1100, unit: 'litre' },
  water: { value: 230 },
  heat: { value: 9000 },
});

/** Review's phone: one-word appliance names under the house beside a car that gave back, with the grid and the sun. */
const appliances = () => ({
  unit: 'Wh',
  moving: false,
  grid: { drawn: 3600, returned: 0 },
  car: { charged: 1000 },
  home: { used: 3600, from: { grid: 3600, sun: 0, battery: 0 } },
  items: [
    { id: 'd_fridge', name: 'Refrigerator', value: 800, kind: 'device' },
    { id: 'd_dishwasher', name: 'Dishwasher', value: 700, kind: 'device' },
    { id: 'd_dehumidifier', name: 'Dehumidifier', value: 600, kind: 'device' },
  ],
  flows: [{ from: 'grid', to: 'home', value: 3600 }],
});
/** The same in German, as a home names its devices, with the sun and a car that gave back. */
const german = () => ({
  unit: 'Wh',
  moving: false,
  grid: { drawn: 2920, returned: 0 },
  sun: { produced: 1800 },
  car: { charged: 292, returned: 188 },
  home: { used: 4500, from: { grid: 2920, sun: 1580, battery: 0 } },
  items: [
    { id: 'd_tv', name: 'TV', value: 300, kind: 'device' },
    { id: 'd_washer', name: 'Waschmaschine', value: 900, kind: 'device' },
    { id: 'd_heat_pump', name: 'Wärmepumpe im Keller', value: 1800, kind: 'device' },
  ],
  flows: [
    { from: 'grid', to: 'home', value: 2920 },
    { from: 'sun', to: 'home', value: 1580 },
    { from: 'sun', to: 'grid', value: 220 },
  ],
});

/** Power now, in W: everything at once. */
const power = () => ({ ...month(), unit: 'W', moving: true, ...scale(month(), 1 / 400) });
function scale(d, k) {
  const m = (v) => Math.round(v * k);
  return {
    grid: { ...d.grid, drawn: m(d.grid.drawn), returned: m(d.grid.returned) },
    sun: { produced: m(d.sun.produced) },
    battery: { ...d.battery, charged: m(d.battery.charged), discharged: m(d.battery.discharged), losses: m(d.battery.losses) },
    car: { charged: m(d.car.charged), returned: m(d.car.returned) },
    home: { used: m(d.home.used), from: { grid: m(d.home.from.grid), sun: m(d.home.from.sun), battery: m(d.home.from.battery) } },
    items: d.items.map((it) => ({ ...it, value: m(it.value) })),
    flows: d.flows.map((f) => ({ ...f, value: m(f.value) })),
  };
}

const nodes = (root) => root.all((n) => n.localName === 'g' && n.is('eflow-node'));
const ids = (root) => nodes(root).map((n) => ['grid', 'sun', 'battery', 'car', 'rest', 'losses', 'room', 'device', 'estimated'].find((k) => n.is(`tone-${k}`)));
const moving = (root) => root.all((n) => n.is('is-moving')).length;
/** A line's points, from its path. */
const points = (d) => {
  const n = d.match(/-?\d+(\.\d+)?/g).map(Number);
  return Array.from({ length: n.length / 2 }, (_, i) => [n[2 * i], n[2 * i + 1]]);
};
const byId = (L, id) => L.nodes.find((n) => n.id === id);
const line = (L, from, to) => L.lines.find((l) => l.from === from && l.to === to);
/** The picture's own widths, and what a 360 px and a 375 px phone leave it inside a page and a card. */
const WIDTHS = [296, 311, 360, 375, 640, 800];
/** Its words whole, each on one line: what is drawn is the text with its spaces, wrapped only at them. */
const whole = (drawn, text) => drawn.join(' ') === text.split(/\s+/).filter(Boolean).join(' ');
/** Its words kept: each whole, or one too long for its room broken with a hyphen at the end of every piece but the last. */
const kept = (drawn, text) => {
  const joined = drawn.reduce((s, piece) => (s.endsWith('-') ? s + piece : s ? `${s} ${piece}` : piece), '');
  const bare = (s) => s.replace(/-/g, '');
  return bare(joined) === bare(text.split(/\s+/).filter(Boolean).join(' '));
};
/** A node's words, each with its width as drawn (the name's semibold at 12 px, the values' at 11 px), and whether it is drawn whole on a line. */
const wordsOf = (n, textWidth) => {
  const drawn = new Set([...n.nameLines, ...n.valueLines].flatMap((s) => s.split(' ')));
  return [...n.name.split(/\s+/).map((w) => [w, textWidth(w, 12, true)]), ...n.values.flatMap((v) => v.split(/\s+/)).map((w) => [w, textWidth(w, 11)])]
    .filter(([w]) => w)
    .map(([w, px]) => ({ w, px, whole: drawn.has(w) }));
};

/** No label touches another, the house or a node, and every one is inside the picture; no node touches another or the house. */
function clashes(L) {
  const out = [];
  const labels = [...L.nodes.map((n) => ({ what: `${n.id}'s label`, box: n.box })), ...L.lines.map((l) => ({ what: `${l.from}>${l.to}'s number "${l.text}"`, box: l.box }))];
  for (const a of labels) {
    if (!(a.box[0] >= 0 && a.box[2] <= L.width && a.box[1] >= 0 && a.box[3] <= L.height)) out.push(`${a.what} outside the picture ${a.box.map((v) => v.toFixed(1))}`);
    if (overlaps(a.box, L.house.box)) out.push(`${a.what} on the house`);
    for (const n of L.nodes) if (hitsCircle(a.box, n.x, n.y, n.r)) out.push(`${a.what} on ${n.id}`);
  }
  for (let i = 0; i < labels.length; i++) for (let j = i + 1; j < labels.length; j++) if (overlaps(labels[i].box, labels[j].box)) out.push(`${labels[i].what} touches ${labels[j].what}`);
  for (const [i, a] of L.nodes.entries()) {
    if (overlaps([a.x - a.r, a.y - a.r, a.x + a.r, a.y + a.r], L.house.box)) out.push(`${a.id} on the house`);
    for (const b of L.nodes.slice(i + 1)) if (Math.hypot(a.x - b.x, a.y - b.y) < a.r + b.r) out.push(`${a.id} on ${b.id}`);
  }
  return out;
}

test('a node only for what the data has: grid, house, the items and everything else', async () => {
  const L = layoutFlow(plain(), 640);
  assert.deepEqual(
    L.nodes.map((n) => n.id),
    ['grid', 'r_kitchen', 'd_heat_pump', 'd_tv', 'rest'],
  );
  assert.deepEqual(
    L.lines.map((l) => `${l.from}>${l.to}`),
    ['grid>home', 'home>r_kitchen', 'home>d_heat_pump', 'home>d_tv', 'home>rest'],
  );
  // The grid above the house, the items under it.
  const grid = L.nodes[0];
  assert.ok(grid.y < L.house.y && L.nodes.slice(1).every((n) => n.y > L.house.y));
  const root = await draw(h(Flow, { data: plain(), width: 640 }));
  // The television's value is estimated: it and its line in the estimated colour, the one energy charts name too.
  assert.deepEqual(ids(root), ['grid', 'room', 'device', 'estimated', 'rest']);
  assert.equal(line(L, 'home', 'd_tv').tone, 'estimated');
  assert.equal(root.all((n) => n.is('eflow-house')).length, 1);
  assert.equal(root.all((n) => n.is('eflow-tiles')).length, 0, 'no gas, water or heat: no tiles');
  // The rest is grey and dashed, its line too.
  assert.ok(root.all((n) => n.localName === 'circle' && n.is('is-rest')).length === 1);
  assert.ok(root.all((n) => n.localName === 'path' && n.is('eflow-line') && n.is('is-rest')).length === 1);
});

test('what leaves the house adds up to what it used: everything else is all the picture does not draw on its own, and none where nothing is left or the use is not known', () => {
  const out = (L) => L.lines.filter((l) => l.from === 'home').reduce((sum, l) => sum + l.value, 0);
  for (const d of [plain(), full(), month(), crowded(), appliances(), german(), power()]) {
    const L = layoutFlow(d, 640);
    assert.ok(Math.abs(out(L) - d.home.used) < 0.01, `${out(L)} of ${d.home.used}: ${L.nodes.filter((n) => n.row === 'under').map((n) => `${n.name} ${n.values[0]}`).join(', ')}`);
  }
  const rest = (d) => byId(layoutFlow(d, 640), 'rest');
  // A fourth device has no place of its own: its 500 Wh are in everything else.
  const four = { ...plain(), items: [...plain().items, { id: 'd_fridge', name: 'Refrigerator', value: 500, kind: 'device' }] };
  assert.deepEqual(rest(four).values, ['2.1 kWh']);
  assert.equal(byId(layoutFlow(four, 640), 'd_fridge'), undefined);
  // The items are all the house used, less than a watt-hour is left, or the devices counted more than it used: none.
  for (const used of [4500, 4500.4, 4100]) assert.equal(rest({ ...plain(), home: { ...plain().home, used } }), undefined, String(used));
  assert.deepEqual(rest({ ...plain(), home: { ...plain().home, used: 4501 } }).values, ['1 Wh']);
  // Not known what the house used: nothing is said to be left of it.
  assert.equal(rest({ ...plain(), home: { ...plain().home, used: null } }), undefined);
});

test('the picture says what it shows: its label from the values, and a hidden list of every value', async () => {
  const root = await draw(h(Flow, { data: full(), width: 800 }));
  const svg = root.all((n) => n.localName === 'svg')[0];
  assert.equal(svg.attributes.role, 'img');
  assert.equal(
    svg.attributes['aria-label'],
    'The house used 8.2 kWh: 5.1 kWh from the sun, 2.3 kWh from the grid, and 800 Wh from the battery. ' +
      'Grid: 2.3 kWh drawn, 900 Wh returned, and 62% low-carbon. Sun: 7.2 kWh produced. Battery: 800 Wh discharged, 1.2 kWh charged, and at 64%. Car: 3 kWh charged.',
  );
  const list = root.all((n) => n.localName === 'ul' && n.is('visually-hidden'))[0];
  const said = list.all((n) => n.localName === 'li').map((n) => n.textContent);
  for (const want of [
    'House: 8.2 kWh used, 5.1 kWh from the sun, 800 Wh from the battery, and 2.3 kWh from the grid.',
    'Car: 3 kWh charged.',
    'Kitchen: 3.6 kWh.',
    'Everything else: 1.6 kWh.',
    'Losses: 120 Wh.',
    'Sun to House: 5.1 kWh.',
    'Sun to Grid: 900 Wh.',
    'House to Car: 3 kWh.',
    'Battery to Losses: 120 Wh.',
    'Gas: 3.2 m³.',
    'Water: 412 L.',
    'Heat: 18 kWh.',
  ])
    assert.ok(said.includes(want), `${want}\nin\n${said.join('\n')}`);
  // The top row first, then the house, then what is under it, the car first.
  const house = said.findIndex((x) => x.startsWith('House:'));
  assert.ok(said.indexOf('Battery: 800 Wh discharged, 1.2 kWh charged, and at 64%.') < house);
  assert.ok(house < said.indexOf('Car: 3 kWh charged.') && said.indexOf('Car: 3 kWh charged.') < said.indexOf('Kitchen: 3.6 kWh.'));
  // Power now speaks in the present.
  const now = { ...plain(), unit: 'W', moving: true, grid: { drawn: 1200, returned: 0 }, home: { used: 1200, from: { grid: 1200, sun: 0, battery: 0 } }, items: [], flows: [] };
  assert.match(flowLabel(now, layoutFlow(now, 640)), /^The house uses 1\.2 kW now: 1\.2 kW from the grid\. Grid: 1\.2 kW drawn\.$/);
});

test('every line has its number and an arrowhead, in three weights so a small flow stays visible', async () => {
  const root = await draw(h(Flow, { data: full(), width: 800 }));
  const lines = root.all((n) => n.localName === 'path' && n.is('eflow-line'));
  const arrows = root.all((n) => n.localName === 'path' && n.is('eflow-arrow'));
  const pills = root.all((n) => n.is('eflow-pill')).map((n) => n.textContent);
  assert.equal(lines.length, 9);
  assert.equal(arrows.length, lines.length);
  assert.equal(pills.length, lines.length);
  assert.ok(pills.includes('5.1 kWh') && pills.includes('120 Wh'));
  for (const w of ['is-w1', 'is-w2', 'is-w3']) assert.ok(lines.some((l) => l.is(w)), w);
  // The smallest, the battery's losses, is still drawn, at the thinnest weight.
  const L = layoutFlow(full(), 800);
  assert.equal(L.lines.find((l) => l.to === 'losses').weight, 1);
  assert.equal(L.lines.find((l) => l.from === 'sun' && l.to === 'home').weight, 3);
});

test('the top row is always the grid left, the sun in the middle and the battery right, whatever they did more of; their lines run along it and into the roof', () => {
  const returning = { ...full(), grid: { drawn: 100, returned: 3000 }, battery: { charged: 2500, discharged: 100, losses: 120 } };
  for (const width of WIDTHS) {
    const places = [];
    for (const data of [full(), returning, month(), { ...plain(), grid: { drawn: 100, returned: 3000 } }]) {
      const L = layoutFlow(data, width);
      const [grid, sun, battery] = ['grid', 'sun', 'battery'].map((id) => byId(L, id));
      const roofTop = L.house.box[1];
      for (const n of [grid, sun, battery].filter(Boolean)) {
        assert.equal(n.row, 'top');
        assert.ok(n.y + n.r < roofTop, `${n.id} above the house`);
      }
      if (sun) {
        assert.ok(grid.x < sun.x && sun.x < battery.x, 'grid, sun, battery from the left');
        assert.equal(sun.x, L.house.x, 'the sun over the house');
        assert.ok(grid.y === sun.y && sun.y === battery.y, 'one row');
        places.push([grid.x, battery.x]);
      } else assert.ok(grid.x < L.house.x, 'the grid on the left, alone too');
      for (const l of L.lines) {
        const pts = points(l.d);
        const end = pts[pts.length - 1];
        if (['grid', 'sun', 'battery'].includes(l.from) && ['grid', 'sun', 'battery'].includes(l.to)) {
          // Along the row, never round the house: no lower than the row's middle.
          assert.ok(Math.max(...pts.map((p) => p[1])) <= sun.y + 0.01, `${l.from}>${l.to} stays on the row`);
        }
        if (l.to === 'home' && ['grid', 'sun', 'battery'].includes(l.from)) {
          // Onto the roof: its end above the eaves, inside the house's width.
          assert.ok(end[1] < L.house.y - 8 + 1 && end[1] >= roofTop && Math.abs(end[0] - L.house.x) <= 54, `${l.from}>home on the roof at ${end}`);
        }
      }
    }
    // Fixed places: at a width, the same whatever the data did.
    assert.ok(places.every((p) => p[0] === places[0][0] && p[1] === places[0][1]), `${width}: ${JSON.stringify(places)}`);
  }
  // The returning grid of review: still above, its line into the roof.
  const B = layoutFlow({ ...plain(), grid: { drawn: 100, returned: 3000 }, home: { used: 100, from: { grid: 100, sun: 0, battery: 0 } }, flows: [{ from: 'grid', to: 'home', value: 100 }] }, 640);
  assert.ok(byId(B, 'grid').y < B.house.y);
  // Between the grid and the battery, past the sun: in arcs above it, both ways one lane each.
  const M = layoutFlow(month(), 360);
  const g2b = points(line(M, 'grid', 'battery').d);
  const b2g = points(line(M, 'battery', 'grid').d);
  const sun = byId(M, 'sun');
  assert.ok(Math.min(...g2b.map((p) => p[1])) < sun.y - sun.r && Math.min(...b2g.map((p) => p[1])) < sun.y - sun.r, 'over the sun');
  assert.notEqual(Math.min(...g2b.map((p) => p[1])), Math.min(...b2g.map((p) => p[1])), 'each in its lane');
  // The battery's losses hang off the battery, never off the house.
  const losses = byId(M, 'losses');
  assert.equal(losses.row, 'side');
  assert.ok(Math.hypot(losses.x - byId(M, 'battery').x, losses.y - byId(M, 'battery').y) < 70, 'beside the battery');
  assert.ok(!M.lines.some((l) => l.from === 'home' && l.to === 'losses'), 'never off the house');
  // One node each.
  const F = layoutFlow(full(), 800);
  assert.equal(F.nodes.filter((n) => n.kind === 'grid').length, 1);
  assert.equal(F.nodes.filter((n) => n.kind === 'battery').length, 1);
  // The house's ring: its parts as the house's energy came, the whole outline.
  assert.deepEqual(F.ring.map((r) => r.kind), ['sun', 'battery', 'grid']);
  assert.ok(Math.abs(F.ring.reduce((s, r) => s + r.len, 0) - F.perimeter) < 0.01);
  assert.ok(Math.abs(F.ring[0].len / F.perimeter - 5100 / 8200) < 1e-9);
  // Gas, water and heat are tiles, joined to no line.
  assert.deepEqual(F.tiles.map((x) => x.id), ['gas', 'water', 'heat']);
  assert.ok(!F.lines.some((l) => ['gas', 'water', 'heat'].includes(l.from) || ['gas', 'water', 'heat'].includes(l.to)));
});

test('the car stands under the house, first, its charging a line from the house and what it gave back one line up into it; no flow goes to the car', async () => {
  const data = { ...full(), car: { charged: 3000, returned: 500 }, flows: [...full().flows, { from: 'grid', to: 'car', value: 2200 }, { from: 'sun', to: 'car', value: 800 }] };
  for (const width of WIDTHS) {
    const L = layoutFlow(data, width);
    const car = byId(L, 'car');
    assert.equal(car.row, 'under');
    assert.ok(car.y > L.house.y);
    const under = L.nodes.filter((n) => n.row === 'under').sort((a, b) => a.x - b.x);
    assert.deepEqual(under.map((n) => n.id), ['car', 'r_kitchen', 'rest'], 'the car first');
    assert.deepEqual(
      L.lines.filter((l) => l.from === 'car' || l.to === 'car').map((l) => `${l.from}>${l.to} ${l.text}`),
      ['home>car 3 kWh', 'car>home 500 Wh'],
    );
    // Back up into the house's floor, its arrowhead pointing up.
    const back = points(line(L, 'car', 'home').d);
    const end = back[back.length - 1];
    assert.ok(Math.abs(end[1] - (L.house.y + 46 + 3)) < 0.05, `${end}`);
    const tip = points(line(L, 'car', 'home').arrow);
    assert.ok(tip[0][1] < tip[1][1] && tip[0][1] < tip[2][1], 'pointing up');
    // The lines under the house leave its floor in the order of what they reach, so none crosses another.
    for (const d of [data, month(), crowded()]) {
      const M = layoutFlow(d, width);
      const ends = M.lines
        .filter((l) => l.from === 'home' || l.to === 'home')
        .filter((l) => byId(M, l.from === 'home' ? l.to : l.from)?.row === 'under')
        .map((l) => {
          const pts = points(l.d);
          const [floor, node] = l.from === 'home' ? [pts[0], pts[pts.length - 1]] : [pts[pts.length - 1], pts[0]];
          return { floor: floor[0], node: node[0] };
        });
      const byFloor = [...ends].sort((a, b) => a.floor - b.floor).map((e) => e.node);
      assert.deepEqual(byFloor, [...byFloor].sort((a, b) => a - b), `${width}: ${JSON.stringify(ends)}`);
    }
  }
  const root = await draw(h(Flow, { data, width: 375 }));
  const said = root.all((n) => n.localName === 'li').map((n) => n.textContent);
  assert.ok(said.includes('Car: 3 kWh charged and 500 Wh returned.'), said.join('\n'));
  assert.ok(said.includes('Car to House: 500 Wh.') && !said.some((x) => /to Car: 2\.2/.test(x)), said.join('\n'));
});

test('no label touches another or a node, and no word is cut: at 296, 311, 360, 375, 640 and 800 px', async () => {
  const { textWidth } = await load('/src/kit/textWidth.ts');
  const cases = { plain, full, month, crowded, power, appliances, german, few: () => ({ ...crowded(), gas: undefined, water: undefined, heat: undefined }) };
  for (const [name, make] of Object.entries(cases)) {
    for (const width of WIDTHS) {
      const L = layoutFlow(make(), width);
      const where = `${name} at ${width}`;
      assert.deepEqual(clashes(L), [], where);
      for (const n of L.nodes) {
        // Never cut: every word of its name and values drawn whole on one line, none with "…", each line within its label's box.
        const drawn = [...n.nameLines, ...n.valueLines];
        assert.ok(!drawn.some((s) => s.includes('…')), `${where}: ${drawn}`);
        assert.ok(whole(n.nameLines, n.name), `${where}: ${n.id}'s name ${JSON.stringify(n.nameLines)}`);
        assert.ok(whole(n.valueLines, n.kind === 'losses' ? '' : n.values.join(' ')), `${where}: ${n.id}'s values ${JSON.stringify(n.valueLines)}`);
        for (const s of n.nameLines) assert.ok(textWidth(s, n.kind === 'losses' ? 11 : 12, n.kind !== 'losses') <= n.box[2] - n.box[0] + 0.01, `${where}: ${s}`);
        for (const s of n.valueLines) assert.ok(textWidth(s, 11) <= n.box[2] - n.box[0] + 0.01, `${where}: ${s}`);
      }
    }
  }
  // Review's phone: one-word names under the house, whole, at the picture's 360 and 375 px and at what a phone leaves it.
  for (const width of [296, 311, 360, 375]) {
    const A = layoutFlow(appliances(), width);
    assert.deepEqual(['d_fridge', 'd_dishwasher', 'd_dehumidifier'].map((id) => byId(A, id).nameLines), [['Refrigerator'], ['Dishwasher'], ['Dehumidifier']], `${width}`);
    assert.equal(byId(A, 'rest').nameLines.join(' '), 'Everything else', `${width}`);
    const G = layoutFlow(german(), width);
    assert.deepEqual(byId(G, 'd_washer').nameLines, ['Waschmaschine'], `${width}`);
    assert.ok(whole(byId(G, 'd_heat_pump').nameLines, 'Wärmepumpe im Keller') && byId(G, 'd_heat_pump').nameLines.some((s) => s.split(' ').includes('Wärmepumpe')), `${width}: ${byId(G, 'd_heat_pump').nameLines}`);
    // Without a car too, and other long German names.
    const N = layoutFlow({ ...german(), car: undefined }, width);
    assert.deepEqual(byId(N, 'd_washer').nameLines, ['Waschmaschine'], `${width}`);
    const names = ['Waschmaschine', 'Geschirrspüler', 'Wärmepumpe'];
    const K = layoutFlow({ ...german(), items: names.map((name, i) => ({ id: `d_${i}`, name, value: 900 - i * 100, kind: 'device' })) }, width);
    assert.deepEqual(names.map((_, i) => byId(K, `d_${i}`).nameLines), names.map((s) => [s]), `${width}`);
  }
  // Review's cases: at 360 px the names wrap, whole, and at 640 too.
  const C = layoutFlow(crowded(), 360);
  assert.deepEqual(byId(C, 'r_living').nameLines, ['Living', 'room']);
  assert.equal(byId(C, 'rest').nameLines.join(' '), 'Everything else');
  assert.equal(byId(layoutFlow(crowded(), 640), 'rest').nameLines.join(' '), 'Everything else');
  // A node's values wrap under it rather than run into the next node's: the battery's, at 360 px, in its third of the row.
  const battery = byId(C, 'battery');
  assert.ok(battery.box[2] - battery.box[0] <= 360 / 3, `${battery.box}`);
  // Two numbers that would touch: the smaller moves along its own line, the largest keeps its middle.
  const M = layoutFlow(month(), 360);
  const middle = (l) => {
    const pts = points(l.d);
    return [(pts[0][0] + pts[pts.length - 1][0]) / 2, (pts[0][1] + pts[pts.length - 1][1]) / 2];
  };
  const largest = M.lines.reduce((a, b) => (b.value > a.value ? b : a));
  const away = (l) => Math.abs(l.at[1] - middle(l)[1]);
  assert.ok(away(largest) < 1, `${largest.from}>${largest.to} at ${largest.at}`);
  assert.ok(M.lines.filter((l) => l.to !== 'losses').some((l) => away(l) > 4), 'some smaller number moved along its line');
  // As drawn: each name whole in the picture's text.
  const root = await draw(h(Flow, { data: crowded(), width: 375 }));
  const living = nodes(root).find((g) => g.textContent.includes('Living'));
  assert.equal(living.all((n) => n.localName === 'tspan' && n.is('eflow-name')).map((n) => n.textContent).join(' '), 'Living room');
  assert.ok(!root.textContent.includes('…'));
});

test('in languages of short and long words, no label leaves the picture or touches another, no word is split from 296 px, and on a 320 px phone only the top row’s longest words break, each with a hyphen', async () => {
  const { setLanguage } = await load('/src/text/t.ts');
  const { textWidth } = await load('/src/kit/textWidth.ts');
  const cases = { full, month, power };
  try {
    for (const lang of ['en', 'de', 'fr', 'it', 'pl']) {
      servedTexts(lang);
      await setLanguage(lang);
      for (const [name, make] of Object.entries(cases))
        for (const width of [240, 256, 280, 296, 311, 320, 360, 375, 640, 800]) {
          const L = layoutFlow(make(), width);
          const where = `${lang}, ${name} at ${width}`;
          assert.deepEqual(clashes(L), [], where);
          for (const n of L.nodes) {
            const drawn = [...n.nameLines, ...n.valueLines];
            const values = n.kind === 'losses' ? '' : n.values.join(' ');
            // English and German keep them whole on a 320 px phone too.
            if (width >= 296 || (width === 256 && (lang === 'en' || lang === 'de'))) {
              assert.ok(whole(n.nameLines, n.name), `${where}: ${n.id}'s name ${JSON.stringify(n.nameLines)}`);
              assert.ok(whole(n.valueLines, values), `${where}: ${n.id}'s values ${JSON.stringify(n.valueLines)}`);
            } else {
              // Narrower, a word may break, a hyphen at the end of each piece but its last; nothing is left out.
              assert.ok(kept(n.nameLines, n.name) && kept(n.valueLines, values), `${where}: ${n.id} ${JSON.stringify(drawn)}`);
            }
          }
          // The grid's label stays inside the left edge.
          assert.ok(byId(L, 'grid').box[0] >= 0, `${where}: ${byId(L, 'grid').box}`);
          // In the top row, a word breaks only when it is at least as long as every word of the row kept whole.
          const words = L.nodes.filter((x) => x.row === 'top').flatMap((n) => wordsOf(n, textWidth));
          const kepts = words.filter((x) => x.whole);
          for (const b of words.filter((x) => !x.whole)) assert.ok(kepts.every((k) => k.px <= b.px + 0.01), `${where}: "${b.w}" broke beside a longer word kept whole`);
          // Still in their places: the grid left, the sun, the battery right.
          const xs = ['grid', 'sun', 'battery'].map((id) => byId(L, id)?.x).filter((x) => x !== undefined);
          assert.deepEqual([...xs].sort((a, b) => a - b), xs, where);
        }
    }
  } finally {
    servedTexts('en');
    await setLanguage('en');
  }
});

test('a word longer than its line breaks at its own hyphen first, else with a hyphen after each piece, never one letter alone', async () => {
  const { textWidth, wrapText } = await load('/src/kit/textWidth.ts');
  assert.deepEqual(wrapText('62% low-carbon', textWidth('low-carb', 11), 11), ['62%', 'low-', 'carbon']);
  assert.deepEqual(wrapText('Omrežje', textWidth('Omrežj-', 12, true) + 0.1, 12, true), ['Omrež-', 'je']);
  const pieces = wrapText('низьковуглецевої', 40, 11);
  assert.ok(pieces.length > 1 && pieces.slice(0, -1).every((p) => p.endsWith('-')) && !pieces.at(-1).endsWith('-'), `${pieces}`);
  assert.ok(pieces.every((p) => textWidth(p, 11) <= 40) && pieces.join('').replace(/-/g, '') === 'низьковуглецевої', `${pieces}`);
  // A word that fits stays whole, and the next goes on its line where there is room.
  assert.deepEqual(wrapText('2.3 kWh drawn', textWidth('2.3 kWh', 11) + 0.1, 11), ['2.3 kWh', 'drawn']);
});

test('a language written without spaces breaks between its words, without a hyphen, and is measured as it is drawn', async () => {
  const { textWidth, wrapText } = await load('/src/kit/textWidth.ts');
  assert.equal(textWidth('暖房用ポンプ', 12), 72);
  assert.equal(textWidth('น้ำ', 10), textWidth('นำ', 10), 'a mark above a letter takes no room');
  assert.deepEqual(wrapText('暖房用ポンプ', 48, 12), ['暖房用', 'ポンプ']);
  for (const text of ['その他すべて', '取暖水泵和其他', 'เครื่องอบผ้า', 'ปั๊มความร้อน', '난방 순환 펌프']) {
    const lines = wrapText(text, 40, 12);
    assert.ok(lines.length > 1 && lines.every((l) => textWidth(l, 12) <= 40), `${lines}`);
    assert.equal(lines.join('').replace(/-/g, ''), text.replace(/ /g, ''));
  }
  // A browser that cannot tell words or letters apart (Firefox before 125): between any letters.
  const { Segmenter } = Intl;
  try {
    Intl.Segmenter = undefined;
    assert.deepEqual(wrapText('暖房用ポンプ', 48, 12), ['暖房用ポ', 'ンプ']);
    assert.equal(wrapText('เครื่องอบผ้า', 40, 12).join(''), 'เครื่องอบผ้า');
  } finally {
    Intl.Segmenter = Segmenter;
  }
});

test('where the row under the house is too narrow for its words, every other one stands lower, its line dropping straight between the upper ones’ labels', () => {
  for (const width of [296, 311]) {
    const L = layoutFlow(german(), width);
    const under = L.nodes.filter((n) => n.row === 'under').sort((a, b) => a.x - b.x);
    assert.deepEqual(under.map((n) => n.id), ['car', 'd_tv', 'd_washer', 'd_heat_pump', 'rest'], 'in their order across');
    const [hi, lo] = [under[0].y, under[1].y];
    assert.ok(lo > hi, `${width}: the second lower`);
    assert.deepEqual(under.map((n) => n.y), [hi, lo, hi, lo, hi], `${width}: every other one`);
    const upper = under.filter((n) => n.y === hi);
    for (const n of under.filter((x) => x.y === lo)) {
      // Under the upper ones' labels.
      assert.ok(upper.every((u) => n.y - n.r > u.box[3]), `${width}: ${n.id} under the labels above it`);
      // Its line ends in a drop straight down at its middle, from the upper ones' tops, clear of their labels.
      const pts = points(line(L, 'home', n.id).d);
      const [from, to] = [pts[pts.length - 3], pts[pts.length - 1]];
      assert.ok(Math.abs(from[0] - n.x) < 0.05 && Math.abs(to[0] - n.x) < 0.05, `${width}: ${n.id}'s drop ${from} ${to}`);
      assert.ok(from[1] <= hi - 22 && to[1] < n.y - n.r, `${width}: ${n.id}'s drop from ${from[1]} to ${to[1]}`);
      for (const u of upper) assert.ok(n.x < u.box[0] - 4 || n.x > u.box[2] + 4, `${width}: ${n.id}'s line through ${u.id}'s label ${u.box}`);
    }
  }
  // With the room, all on one row.
  const W = layoutFlow(german(), 640);
  assert.equal(new Set(W.nodes.filter((n) => n.row === 'under').map((n) => n.y)).size, 1);
});

test('whatever the data and the language, no label touches another or a node, none leaves the picture and no node touches another: from 240 px, the narrowest the picture is drawn', async () => {
  // Random homes, the same each run: any of the grid, the sun, the battery (with losses), the car (giving back), up to three
  // items with names long and short, English and German, in Wh or in W, the values from 10 to a million.
  let seed = 36;
  const r = () => ((seed = (seed * 1664525 + 1013904223) >>> 0) / 2 ** 32);
  const NAMES = ['TV', 'Television', 'Refrigerator', 'Dishwasher', 'Dehumidifier', 'Living room', 'Kitchen', 'Heat pump in the cellar', 'Server rack', 'Waschmaschine', 'Geschirrspüler', 'Wärmepumpe im Keller', 'Wäschetrockner', 'Kühlschrank', 'Gefriertruhe', 'Kinderzimmer'];
  const random = () => {
    const v = () => Math.round(10 ** (1 + r() * 5));
    const has = (p) => r() < p;
    const d = { unit: has(0.3) ? 'W' : 'Wh', moving: false, home: { used: 0, from: { grid: 0, sun: 0, battery: 0 } }, items: [], flows: [] };
    if (has(0.9)) d.grid = { drawn: v(), returned: has(0.5) ? v() : 0, ...(has(0.3) ? { lowCarbon: r() } : {}), stale: has(0.1) };
    if (has(0.6)) d.sun = { produced: v(), stale: has(0.1) };
    if (has(0.5)) d.battery = { charged: v(), discharged: v(), ...(has(0.5) ? { level: Math.round(r() * 100) } : {}), ...(has(0.5) ? { losses: v() } : {}), stale: has(0.1) };
    if (has(0.5)) d.car = { charged: v(), ...(has(0.4) ? { returned: v() } : {}), stale: has(0.1) };
    for (const s of ['grid', 'sun', 'battery'])
      if (d[s] && has(0.8)) {
        d.home.from[s] = v();
        d.flows.push({ from: s, to: 'home', value: d.home.from[s] });
      }
    for (const [a, b] of [['sun', 'grid'], ['sun', 'battery'], ['grid', 'battery'], ['battery', 'grid']]) if (d[a] && d[b] && has(0.4)) d.flows.push({ from: a, to: b, value: v() });
    for (let i = Math.floor(r() * 4); i > 0; i--) d.items.push({ id: `i${i}`, name: NAMES[Math.floor(r() * NAMES.length)], value: v(), kind: has(0.5) ? 'room' : 'device', estimated: has(0.2) });
    // What the house used: what stands under it, and in most homes more, which is everything else.
    d.home.used = (d.car?.charged ?? 0) + d.items.reduce((n, it) => n + it.value, 0) + (has(0.8) ? v() : 0);
    return d;
  };
  const { setLanguage } = await load('/src/text/t.ts');
  try {
    // English with the most homes, the other languages with fewer each.
    for (const [lang, homes] of [['en', 250], ['de', 60], ['fr', 60], ['pl', 60]]) {
      servedTexts(lang);
      await setLanguage(lang);
      for (const width of [240, 256, 280, 296, 311, 320, 344, 360, 375, 414, 480, 560, 640, 800]) {
        for (let k = 0; k < homes; k++) {
          const data = random();
          const L = layoutFlow(data, width);
          assert.deepEqual(clashes(L), [], `${lang} at ${width}: ${JSON.stringify(data)}`);
          for (const n of L.nodes) {
            const values = n.kind === 'losses' ? '' : n.values.join(' ');
            // Nothing left out, a word broken only with a hyphen; from 280 px, the names and values under the house keep their words whole.
            assert.ok(kept(n.nameLines, n.name) && kept(n.valueLines, values), `${lang} at ${width}: ${n.id} ${JSON.stringify([...n.nameLines, ...n.valueLines])}`);
            if (width >= 280 && n.row === 'under') assert.ok(whole(n.nameLines, n.name) && whole(n.valueLines, values), `${lang} at ${width}: ${n.id} ${JSON.stringify([...n.nameLines, ...n.valueLines])}`);
          }
        }
      }
    }
  } finally {
    servedTexts('en');
    await setLanguage('en');
  }
});

test('water in whole litres, from 1,000 L in m³ with up to two decimals, gas always in m³, and gas’s energy in Wh, from 1,000 Wh in kWh, as the table writes them', () => {
  const water = (value) => layoutFlow({ ...plain(), water: { value } }, 640).tiles.find((x) => x.id === 'water').value;
  assert.deepEqual([412, 999, 1000, 1234, 1500, 2400, 9400, 12340].map(water), ['412 L', '999 L', '1 m³', '1.23 m³', '1.5 m³', '2.4 m³', '9.4 m³', '12.34 m³']);
  assert.equal(layoutFlow(month(), 800).tiles.find((x) => x.id === 'water').value, '9.4 m³');
  assert.equal(layoutFlow(month(), 800).tiles.find((x) => x.id === 'gas').value, '85.2 m³');
  const gas = (value, unit) => layoutFlow({ ...plain(), gas: { value, unit } }, 640).tiles.find((x) => x.id === 'gas').value;
  assert.deepEqual([gas(0, 'litre'), gas(222, 'litre'), gas(1234, 'litre'), gas(500, 'watt_hour'), gas(47040, 'watt_hour')], ['0 m³', '0.222 m³', '1.23 m³', '500 Wh', '47 kWh']);
});

test('lines move only when the data says so, and stand still when the person asks for less motion', async () => {
  const before = globalThis.matchMedia;
  try {
    assert.ok(moving(await draw(h(Flow, { data: full(), width: 800 }))) > 0, 'moving');
    assert.equal(moving(await draw(h(Flow, { data: { ...full(), moving: false }, width: 800 }))), 0, 'still');
    globalThis.matchMedia = (q) => ({ matches: q === '(prefers-reduced-motion: reduce)', addEventListener() {}, removeEventListener() {} });
    const root = await draw(h(Flow, { data: full(), width: 800 }));
    assert.equal(moving(root), 0, 'reduced motion: still');
    // The arrowheads still say which way.
    assert.ok(root.all((n) => n.is('eflow-arrow')).length > 0);
  } finally {
    globalThis.matchMedia = before;
  }
});

test('at 360 px: one column, the tiles under the picture, every label under its node and inside the width', async () => {
  const L = layoutFlow(full(), 360);
  assert.equal(L.narrow, true);
  assert.equal(L.width, 360);
  for (const n of L.nodes) assert.ok(n.x - n.r >= 0 && n.x + n.r <= 360, `${n.id} at ${n.x}`);
  const root = await draw(h(Flow, { data: full(), width: 360 }));
  const box = root.childNodes[0];
  assert.ok(box.is('eflow') && box.is('is-narrow'));
  const kids = box.childNodes.map((n) => n.localName);
  assert.ok(kids.indexOf('svg') < kids.indexOf('div'), 'tiles after the picture');
  assert.equal(box.all((n) => n.localName === 'svg')[0].attributes.width, '360');
  for (const g of nodes(root).filter((n) => !n.is('tone-losses'))) {
    const circle = g.all((n) => n.localName === 'circle' && n.is('eflow-ring-node'))[0];
    const label = g.all((n) => n.localName === 'text')[0];
    assert.ok(Number(label.attributes.y) > Number(circle.attributes.cy) + Number(circle.attributes.r), 'label under the node');
    assert.equal(label.attributes['text-anchor'], 'middle');
  }
  // Wide, the tiles stand beside the picture and take their room from it.
  const wide = layoutFlow(full(), 800);
  assert.equal(wide.narrow, false);
  assert.equal(wide.width, 800 - 148 - 16);
});

test('a stale node is greyed with its last value', async () => {
  const data = { ...plain(), grid: { drawn: 6600, returned: 0, stale: true } };
  const root = await draw(h(Flow, { data, width: 640 }));
  const grid = nodes(root).find((n) => n.is('tone-grid'));
  assert.ok(grid.is('is-stale'));
  assert.match(grid.textContent, /6\.6 kWh drawn.*last known/);
  assert.ok(!nodes(root).find((n) => n.is('tone-room')).is('is-stale'));
  const list = root.all((n) => n.localName === 'li').map((n) => n.textContent);
  assert.ok(list.includes('Grid: 6.6 kWh drawn and last known.'), list.join('\n'));
});

test('a tap on a node, the house or a tile names it; without a handler nothing is a button', async () => {
  const tapped = [];
  const root = await draw(h(Flow, { data: full(), width: 800, onNode: (id) => tapped.push(id) }));
  const svg = root.all((n) => n.localName === 'svg')[0];
  assert.equal(svg.attributes.role, 'group');
  const buttons = root.all((n) => n.attributes.role === 'button');
  assert.ok(buttons.every((b) => b.attributes.tabIndex === '0' || b.tabIndex === 0));
  nodes(root).find((n) => n.is('tone-grid')).click();
  root.all((n) => n.is('eflow-house'))[0].click();
  nodes(root).find((n) => n.is('tone-room')).fire('keydown', { key: 'Enter' });
  root.all((n) => n.localName === 'button' && n.is('eflow-tile'))[1].click();
  await settle();
  assert.deepEqual(tapped, ['grid', 'home', 'r_kitchen', 'water']);
  assert.equal(nodes(root).find((n) => n.is('tone-grid')).attributes['aria-label'], 'Grid: 2.3 kWh drawn, 900 Wh returned, and 62% low-carbon.');
  const still = await draw(h(Flow, { data: full(), width: 800 }));
  assert.equal(still.all((n) => n.attributes.role === 'button').length, 0);
  assert.equal(still.all((n) => n.localName === 'button').length, 0);
});

test('the low-carbon share is drawn on the grid node, green, as long as its share of the circle', async () => {
  const root = await draw(h(Flow, { data: full(), width: 800 }));
  const arc = root.all((n) => n.localName === 'circle' && n.is('eflow-low-carbon'))[0];
  const [on, all] = arc.attributes['stroke-dasharray'].split(' ').map(Number);
  assert.ok(Math.abs(on / all - 0.62) < 0.001);
  assert.equal(root.all((n) => n.is('eflow-low-carbon')).length, 1);
  const none = await draw(h(Flow, { data: plain(), width: 640 }));
  assert.equal(none.all((n) => n.is('eflow-low-carbon')).length, 0);
});

test('the share under the grid node is one value, its kind, its device’s name and a period’s hours without one; "low-carbon" where its kind is not given; in several languages it touches nothing and loses no word, from 240 px', async () => {
  const of = (make, lowCarbonOf) => {
    const d = make();
    return { ...d, grid: { ...d.grid, lowCarbonOf } };
  };
  const values = (d) => byId(layoutFlow(d, 800), 'grid').values;
  assert.deepEqual(values(of(full, { kind: 'fossil_free', source: 'Electricity Maps', missing: 3 })), ['2.3 kWh drawn', '900 Wh returned', '62% fossil-free · Electricity Maps · 3 hours without a share']);
  assert.deepEqual(values(of(full, { kind: 'renewable', missing: 1 })), ['2.3 kWh drawn', '900 Wh returned', '62% renewable · 1 hour without a share']);
  assert.deepEqual(values(of(full, { kind: 'fossil_free', source: 'Electricity Maps', missing: 0 })), ['2.3 kWh drawn', '900 Wh returned', '62% fossil-free · Electricity Maps']);
  assert.deepEqual(values(full()), ['2.3 kWh drawn', '900 Wh returned', '62% low-carbon']);
  const { setLanguage } = await load('/src/text/t.ts');
  try {
    for (const lang of ['en', 'de', 'fr', 'it', 'pl']) {
      servedTexts(lang);
      await setLanguage(lang);
      for (const make of [full, month, power])
        for (const kind of ['fossil_free', 'renewable'])
          for (const width of [240, 256, 280, 296, 320, 360, 640, 800]) {
            const L = layoutFlow(of(make, { kind, source: 'Electricity Maps', missing: 12 }), width);
            const where = `${lang}, ${make.name} ${kind} at ${width}`;
            assert.deepEqual(clashes(L), [], where);
            const g = byId(L, 'grid');
            assert.ok(kept(g.valueLines, g.values.join(' ')), `${where}: ${JSON.stringify(g.valueLines)}`);
          }
    }
  } finally {
    servedTexts('en');
    await setLanguage('en');
  }
});
