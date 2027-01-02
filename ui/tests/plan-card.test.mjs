// A floor plan's card (docs/development/ui.md, "Cards"): what it says of its
// floor, which lamp a tap switches, which floor it shows, who sees what of
// it, and that a value that changes draws a lamp again and not the floor.
import assert from 'node:assert/strict';
import { readdirSync, readFileSync } from 'node:fs';
import { h, options, render } from 'preact';
import { after, afterEach, before, beforeEach, test } from 'node:test';
import { answers, done, draw, load, refused, requests, settle } from './harness.mjs';

after(done);
globalThis.requestAnimationFrame ??= (f) => setTimeout(f, 0);
globalThis.cancelAnimationFrame ??= clearTimeout;
globalThis.dispatchEvent ??= () => true;

// ---- what is in the browser and not in the harness: sizes, and what lies around a node ----
const SIZE = [400, 300];
globalThis.ResizeObserver = class {
  constructor(f) {
    this.f = f;
  }
  observe() {
    this.f();
  }
  disconnect() {}
};
const NodeOf = Object.getPrototypeOf(document.createElement('div'));
/** How wide the floors' row is; a floor's button is as wide as its name. */
let floorsRoom = SIZE[0];
NodeOf.getBoundingClientRect = function () {
  const width = this.is?.('floor-tabs') ? floorsRoom : this.is?.('chip') ? 24 + 8 * this.textContent.length : SIZE[0];
  return { left: 10, top: 20, width, height: SIZE[1] };
};
NodeOf.closest = function () {
  for (let n = this; n; n = n.parentNode) if (n.attributes?.['data-lamp']) return { dataset: { lamp: n.attributes['data-lamp'] } };
  return null;
};
const kept = new Map();
globalThis.localStorage = { getItem: (k) => kept.get(k) ?? null, setItem: (k, v) => kept.set(k, v), removeItem: (k) => kept.delete(k) };
const went = [];
globalThis.history = { state: null, pushState: (_s, _t, to) => went.push(to), replaceState() {} };

/** The components drawn, each with how often. */
const drawn = new Map();
const before_ = options.__r;
options.__r = (v) => {
  if (typeof v.type === 'function') drawn.set(v.type.name, (drawn.get(v.type.name) ?? 0) + 1);
  before_?.(v);
};

// ---- the home: two floors of two rooms each, a garden on none ----
const HOME = [
  { id: 'p_home', type: 'home', name: 'Home' },
  { id: 'p_ground', type: 'floor', name: 'Ground floor', parent: 'p_home', order: 1 },
  { id: 'p_upper', type: 'floor', name: 'Upstairs', parent: 'p_home', order: 2 },
  { id: 'p_living', type: 'room', name: 'Living room', parent: 'p_ground', order: 1 },
  { id: 'p_kitchen', type: 'room', name: 'Kitchen', parent: 'p_ground', order: 2 },
  { id: 'p_bed', type: 'room', name: 'Bedroom', parent: 'p_upper', order: 1 },
];
const device = (id, name, place, capabilities, of = {}) => ({ id, module: 'sim', name, place, availability: 'online', kind: 'light', ...of, parts: [{ id: 'main', capabilities: capabilities.map((capability) => ({ capability })) }] });
const DEVICES = [
  device('d_sofa', 'Sofa lamp', 'p_living', ['onoff', 'level']),
  device('d_ceiling', 'Ceiling', 'p_living', ['onoff']),
  device('d_counter', 'Counter', 'p_kitchen', ['onoff']),
  // In a room of the floor and not placed on its plan.
  device('d_loose', 'Loose lamp', 'p_kitchen', ['onoff']),
  device('d_plug', 'Kettle', 'p_kitchen', ['onoff'], { kind: 'plug' }),
  device('d_radar', 'Radar', 'p_living', ['occupancy'], { kind: 'occupancy_sensor' }),
  device('d_leak', 'Under the sink', 'p_kitchen', ['water_leak'], { kind: 'leak_sensor' }),
  device('d_door', 'Terrace door', 'p_living', ['contact'], { kind: 'door' }),
  device('d_alarm', 'Alarm', 'p_home', ['alarm_panel'], { kind: 'alarm' }),
  device('d_bed', 'Bedside', 'p_bed', ['onoff']),
];
const room = (place, x, y, w, h_) => ({ place, points: [[x, y], [x + w, y], [x + w, y + h_], [x, y + h_]] });
const GROUND = {
  v: 1,
  rooms: [room('p_living', 0, 0, 500, 400), room('p_kitchen', 500, 0, 300, 400)],
  walls: [{ id: 'w1', points: [[0, 0], [800, 0], [800, 400], [0, 400], [0, 0]], thick: 20 }],
  openings: [{ id: 'o1', kind: 'door', wall: 'w1', seg: 2, t: 0.5, width: 90, device: 'd_door' }],
  items: [
    { device: 'd_sofa', x: 100, y: 300 },
    { device: 'd_ceiling', x: 250, y: 200 },
    { device: 'd_counter', x: 700, y: 100 },
    { device: 'd_plug', x: 700, y: 300 },
    { device: 'd_radar', x: 20, y: 20 },
  ],
  furniture: [],
  labels: [{ id: 'l1', x: 5000, y: 5000, text: 'far away' }],
  voids: [{ id: 'v1', points: [[600, 300], [650, 300], [650, 350], [600, 350]] }],
};
const UPPER = { ...GROUND, rooms: [room('p_bed', 0, 0, 400, 400)], items: [{ device: 'd_bed', x: 200, y: 200 }], openings: [], voids: [], labels: [] };

let plans;
let live;
let system;
let floors;
let model;
let PlanCard;
let page;
const at = () => new Date().toISOString();
const says = (id, capability, value, data) => {
  live.reading(id, 'main', capability, value).value = { device: id, part: 'main', capability, value, data, quality: 'fresh', at: at() };
};
const commands = () => requests.filter((r) => r.path.endsWith('/command')).map((r) => [r.path.split('/')[2], r.body.command]);

before(async () => {
  live = await load('/src/state/live.ts');
  system = await load('/src/state/system.ts');
  floors = await load('/src/plan/floors.ts');
  model = await load('/src/plan/model.ts');
  ({ PlanCard } = await load('/src/home/cards/plan.tsx'));
});
beforeEach(() => {
  kept.clear();
  floors.lookAt('');
  requests.length = went.length = 0;
  plans = { p_ground: GROUND, p_upper: UPPER };
  answers((method, path) => {
    const [, place] = path.match(/^\/places\/([^/]+)\/plan$/) ?? [];
    if (place) return plans[place] ?? {};
    return method === 'POST' ? { id: 'op_1', state: 'sending', kind: 'command' } : /routines|scenes/.test(path) ? [] : {};
  });
  system.setSystem({ name: 'Home', home: 'p_home', version: '0', time_zone: 'UTC' });
  system.session.value = { person: { id: 'u_amy', name: 'Amy' }, rights: { home: 'administer' } };
  live.places.value = [...HOME];
  live.devices.value = [...DEVICES];
  for (const d of DEVICES) if (d.parts[0].capabilities.some((c) => c.capability === 'onoff')) says(d.id, 'onoff', 'on', false);
  says('d_radar', 'occupancy', 'occupied', false);
  says('d_leak', 'water_leak', 'leak', false);
  says('d_door', 'contact', 'open', false);
  says('d_alarm', 'alarm_panel', 'state', 'disarmed');
});
afterEach(async () => {
  if (page) render(null, page);
  page = undefined;
  await settle(20);
});
const card = async (of = {}) => {
  page = await draw(h(PlanCard, { card: { type: 'plan', ...of }, size: 'large' }));
  return page;
};
const all = (cls) => page.all((n) => n.is(cls));
const line = () => all('tile-state')[0].textContent;
const names = () => all('floor-lamp').map((n) => n.getAttribute('aria-label'));
const chips = () => all('chip').map((n) => [n.textContent, n.getAttribute('aria-pressed')]);
/** A finger on the drawing, at a point of the plan. */
const touch = async (x, y, target) => {
  const v = model.fitted(model.bounds({ ...GROUND, labels: [], items: GROUND.items.filter((i) => ['d_sofa', 'd_ceiling', 'd_counter'].includes(i.device)) }, 30), SIZE);
  const s = v.w / SIZE[0];
  const stage = all('floor-stage')[0];
  stage.fire('click', { target: target ?? stage, detail: 1, clientX: 10 + (x - v.x) / s, clientY: 20 + (y - v.y) / s });
  await settle(20);
  return s;
};

test('its line says the lights on, where someone is, and what is wrong first', async () => {
  await card();
  assert.equal(all('tile-name')[0].textContent, 'Ground floor');
  assert.equal(line(), 'All lights off');
  says('d_sofa', 'onoff', 'on', true);
  says('d_loose', 'onoff', 'on', true);
  says('d_plug', 'onoff', 'on', true);
  says('d_radar', 'occupancy', 'occupied', true);
  await settle(20);
  assert.equal(line(), '2 lights on · Living room: someone there', 'a lamp of the floor counts, on its plan or not; a plug does not');
  says('d_leak', 'water_leak', 'leak', true);
  await settle(20);
  assert.equal(line(), 'Water: Kitchen · 2 lights on · Living room: someone there');
  // Marked in its room, without the sensor being on the plan.
  assert.equal(all('floor-wrong')[0].childNodes.filter((n) => n.localName === 'path').length, 1);
  assert.equal(all('floor-wrong-mark')[0].getAttribute('transform'), 'translate(650 200)');
});

test('an open door is wrong only while the alarm is on, and marked where it is', async () => {
  await card();
  says('d_door', 'contact', 'open', true);
  await settle(20);
  assert.equal(line(), 'All lights off');
  assert.equal(all('floor-wrong').length, 0);
  for (const [state, wrong] of [['arming', false], ['armed_away', true], ['pending', true], ['triggered', true], ['disarmed', false]]) {
    says('d_alarm', 'alarm_panel', 'state', state);
    await settle(20);
    assert.equal(line(), wrong ? 'Terrace door open · All lights off' : 'All lights off', state);
    assert.equal(all('floor-wrong').length, wrong ? 1 : 0, state);
  }
  // A sensor that has not answered for long says nothing.
  says('d_leak', 'water_leak', 'leak', true);
  live.reading('d_leak', 'main', 'water_leak', 'leak').value = { ...live.reading('d_leak', 'main', 'water_leak', 'leak').value, quality: 'unknown' };
  await settle(20);
  assert.equal(line(), 'All lights off');
});

test('its lamps are buttons, in the order of their rooms, with their names and whether they are on', async () => {
  says('d_counter', 'onoff', 'on', true);
  await card();
  assert.deepEqual(names(), ['Sofa lamp, Living room', 'Ceiling, Living room', 'Counter, Kitchen'], 'no plug, no sensor, no lamp that is not placed');
  assert.deepEqual(all('floor-lamp').map((n) => n.getAttribute('aria-pressed')), ['false', 'false', 'true']);
  assert.equal(all('floor-lamps')[0].getAttribute('aria-label'), 'Lamps');
  assert.equal(all('floor-svg')[0].getAttribute('aria-hidden'), 'true');
  assert.equal(page.all((n) => n.localName === 'radialGradient').length, 1, 'only the room of the lamp that is on glows');
});

test('a tap switches the nearest lamp within a finger’s reach, and elsewhere opens the Plan page on that floor', async () => {
  await card();
  const s = await touch(110, 310);
  assert.deepEqual(commands(), [['d_sofa', 'turn_on']]);
  // 21 pixels away still, 23 no more.
  await touch(250 + 21 * s, 200);
  assert.deepEqual(commands().at(-1), ['d_ceiling', 'turn_on']);
  assert.deepEqual(went, []);
  await touch(250, 200 - 23 * s);
  assert.equal(commands().length, 2);
  assert.deepEqual(went, ['/plan']);
  assert.equal(floors.lastFloor(), 'p_ground');
  assert.equal(kept.get('homesm.plan.floor'), 'p_ground');
  // Between two lamps' own squares the nearer one takes it, whichever square lies on top.
  await touch(700, 100, all('floor-lamp')[0]);
  assert.deepEqual(commands().at(-1), ['d_counter', 'turn_on']);
});

test('a key or a screen reader presses the lamp itself, and the head leads to the page', async () => {
  await card();
  all('floor-stage')[0].fire('click', { target: all('floor-lamp')[2], detail: 0, clientX: 0, clientY: 0 });
  await settle(20);
  assert.deepEqual(commands().map(([device]) => device), ['d_counter']);
  all('floor-top')[0].click();
  assert.deepEqual(went, ['/plan']);
});

test('a lamp that does not answer says so and why, and is not switched', async () => {
  live.devices.value = DEVICES.map((d) => (d.id === 'd_sofa' ? { ...d, availability: 'offline' } : d));
  await card();
  assert.equal(names()[0], 'Sofa lamp, Living room, no answer');
  await touch(100, 300);
  assert.deepEqual(commands(), []);
  assert.equal(page.all((n) => n.localName === 'dialog').length, 1);
});

test('it shows the floor looked at last, or its own, and offers the others that are drawn', async () => {
  await card();
  assert.deepEqual(chips(), [['Ground floor', 'true'], ['Upstairs', 'false']]);
  all('chip')[1].click();
  await settle(20);
  assert.equal(all('tile-name')[0].textContent, 'Upstairs');
  assert.deepEqual(names(), ['Bedside, Bedroom']);
  assert.equal(kept.get('homesm.plan.floor'), 'p_upper', 'kept in this browser');
  render(null, page);
  await card();
  assert.equal(all('tile-name')[0].textContent, 'Upstairs');
  render(null, page);
  // Its own floor, whatever was looked at; a chip shows another until it is drawn anew.
  await card({ place: 'p_ground', name: 'Downstairs' });
  assert.equal(all('tile-name')[0].textContent, 'Downstairs');
  all('chip')[1].click();
  await settle(20);
  assert.deepEqual(names(), ['Bedside, Bedroom']);
  render(null, page);
  await card({ place: 'p_ground' });
  assert.equal(names().length, 3);
  render(null, page);
  // One floor drawn: nothing to choose.
  delete plans.p_upper;
  live.places.value = [...HOME];
  await card();
  assert.deepEqual([chips(), all('tile-name')[0].textContent], [[], 'Ground floor']);
});

test('floors that do not fit on one line stand in a select, never on a row wider than the card', async () => {
  // "Ground floor" 120 px, "Upstairs" 88, 8 between them.
  for (const [room, fits] of [[216, true], [215, false]]) {
    floorsRoom = room;
    await card();
    const select = page.all((n) => n.localName === 'select');
    assert.deepEqual([chips().length, all('is-out').length, select.length], [2, fits ? 0 : 2, fits ? 0 : 1], `${room} px`);
    if (!fits) {
      assert.deepEqual(page.all((n) => n.localName === 'option').map((n) => n.textContent), ['Ground floor', 'Upstairs']);
      assert.equal(page.all((n) => n.localName === 'label')[0].textContent, 'Floors');
      select[0].value = 'p_upper';
      select[0].fire('change', { target: select[0] });
      await settle(20);
      assert.equal(all('tile-name')[0].textContent, 'Upstairs');
      assert.equal(kept.get('homesm.plan.floor'), 'p_upper');
    }
    render(null, page);
  }
  floorsRoom = SIZE[0];
});

test('without a plan it leads to drawing one, and says when it could not be read', async () => {
  plans = {};
  await card();
  assert.match(page.textContent, /No floor is drawn yet\. Tap to draw one\./);
  all('tile-main')[0].click();
  assert.deepEqual(went, ['/plan']);
  render(null, page);
  system.session.value = { person: { id: 'u_kid', name: 'Kim' }, rights: { home: 'control' } };
  await card();
  assert.match(page.textContent, /No floor is drawn yet\.$/, 'who may not draw is not sent to draw');
  render(null, page);
  system.session.value = { person: { id: 'u_amy', name: 'Amy' }, rights: { home: 'administer' } };
  plans = { p_upper: UPPER };
  live.places.value = [...HOME];
  await card({ place: 'p_ground' });
  assert.match(page.textContent, /This floor is not drawn yet\. Tap to draw it\./);
  render(null, page);
  plans = { p_ground: refused(500, 'internal'), p_upper: refused(500, 'internal') };
  live.places.value = [...HOME];
  await card();
  assert.match(page.textContent, /The plan could not be read\./);
});

test('rooms, devices and floors a person may not see are not there', async () => {
  // As the core tells them: without the kitchen and its devices.
  live.places.value = HOME.filter((p) => p.id !== 'p_kitchen');
  live.devices.value = DEVICES.filter((d) => d.place !== 'p_kitchen');
  await card({ place: 'p_ground' });
  assert.deepEqual(names(), ['Sofa lamp, Living room', 'Ceiling, Living room']);
  assert.deepEqual(all('plan-room').map((n) => n.getAttribute('data-id')), ['p_living']);
  render(null, page);
  // Not their floor: refused, so it is offered nowhere.
  plans = { p_ground: GROUND, p_upper: refused(403, 'forbidden') };
  live.places.value = HOME.filter((p) => p.id !== 'p_kitchen');
  await card();
  assert.deepEqual([names().length, chips()], [2, []]);
  render(null, page);
  live.places.value = HOME.filter((p) => !['p_upper', 'p_bed'].includes(p.id));
  await card({ place: 'p_upper' });
  assert.match(page.textContent, /Its floor is gone, or you may not see it\./);
  assert.doesNotMatch(page.textContent, /Upstairs|Bedroom|Bedside/);
});

test('on a page of cards, one whose floor is not theirs leaves no gap, and one of a newer core says so', async () => {
  const screen = await load('/src/home/screen.ts');
  const { pageCards } = await load('/src/home/cards.ts');
  const { CardView } = await load('/src/home/Card.tsx');
  const add = [
    { id: 'c_upper', type: 'plan', place: 'p_upper' },
    { id: 'c_last', type: 'plan' },
    { id: 'c_new', type: 'of_tomorrow' },
  ];
  answers((_m, path) => (path.includes('/screen') ? { screen: { format: 2 }, own: false, layers: [{ screen: { format: 2, pages: [{ id: 'pg_1', name: 'Wall', add }] } }] } : {}));
  await screen.loadScreen();
  assert.deepEqual(pageCards('pg_1').map((c) => c.key), ['c_upper', 'c_last', 'c_new']);
  live.places.value = HOME.filter((p) => !['p_upper', 'p_bed'].includes(p.id));
  assert.deepEqual(pageCards('pg_1').map((c) => c.key), ['c_last', 'c_new']);
  screen.arranging.value = true;
  assert.equal(pageCards('pg_1').length, 3, 'while arranging it is there, to be removed');
  screen.arranging.value = false;
  // An app kept from before a kind of card came: it says that it cannot show it, and draws the rest.
  page = await draw(h(CardView, { placed: pageCards('pg_1')[1] }));
  assert.ok(page.textContent.length > 0);
  assert.equal(all('card').length, 1);
});

test('two drawings of one floor on a page have names of their own', async () => {
  says('d_sofa', 'onoff', 'on', true);
  page = await draw(h('div', {}, h(PlanCard, { card: { type: 'plan' }, size: 'large' }), h(PlanCard, { card: { type: 'plan', place: 'p_ground' }, size: 'full' })));
  const ids = page.all((n) => n.getAttribute('id')).map((n) => n.getAttribute('id'));
  assert.ok(ids.length >= 6, String(ids));
  assert.equal(new Set(ids).size, ids.length, String(ids));
  assert.equal(requests.filter((r) => r.path.endsWith('/plan')).length, 2, 'each floor’s plan is read once for both');
});

test('a value that changes draws its lamp and its line again, not the floor', async () => {
  await card();
  drawn.clear();
  says('d_sofa', 'onoff', 'on', true);
  await settle(20);
  const said = JSON.stringify([...drawn]);
  for (const still of ['PlanCard', 'Drawn', 'Stage', 'Floor', 'Day', 'Dark', 'OpeningLines']) assert.equal(drawn.get(still) ?? 0, 0, `${still}: ${said}`);
  assert.equal(drawn.get('LampButton'), 1, said);
  assert.equal(drawn.get('LightGlow'), 1, said);
  drawn.clear();
  // A temperature somewhere else.
  says('d_bed', 'onoff', 'on', true);
  await settle(20);
  assert.equal([...drawn.values()].reduce((a, b) => a + b, 0), 0, JSON.stringify([...drawn]));
});

test('the drawing is cut to the house, and the nearest lamp is the one within reach', () => {
  const b = model.bounds({ ...GROUND, labels: [], items: [] }, 30);
  assert.deepEqual(b, { x: -30, y: -30, w: 860, h: 460 });
  // A wide card: as high as the house, the rest beside it; a tall one the other way.
  assert.deepEqual(model.fitted({ x: 0, y: 0, w: 400, h: 200 }, [800, 200]), { x: -200, y: 0, w: 800 });
  assert.deepEqual(model.fitted({ x: 0, y: 0, w: 400, h: 200 }, [400, 400]), { x: 0, y: -100, w: 400 });
  const lamps = [{ x: 0, y: 0 }, { x: 30, y: 0 }];
  assert.equal(model.nearest(lamps, [18, 0], 22), lamps[1]);
  assert.equal(model.nearest(lamps, [15, 40], 22), undefined);
});

test('the gallery offers the floors that are drawn, or to draw one', async () => {
  const { Gallery } = await load('/src/home/edit/Gallery.tsx');
  const { gallery } = await load('/src/home/editing.ts');
  const { sizesFor } = await load('/src/home/edit/sizes.tsx');
  assert.deepEqual(sizesFor({ type: 'plan' }), ['large', 'full']);
  const opened = async () => {
    gallery.value = { favourites: true };
    page = await draw(h(Gallery, {}));
    all('gallery-type').find((n) => n.textContent.startsWith('A floor of the plan')).click();
    await settle();
  };
  await opened();
  assert.deepEqual(all('gallery-item').map((n) => n.all((x) => x.is('gallery-title'))[0]?.textContent), ['The floor I looked at last', 'Ground floor', 'Upstairs']);
  assert.equal(all('floor-card').length, 3, 'each as it will look');
  render(null, page);
  plans = {};
  live.places.value = [...HOME];
  await opened();
  const link = page.all((n) => n.localName === 'a')[0];
  assert.equal(link.textContent, 'Draw a floor');
  assert.equal(link.getAttribute('href'), '/plan');
  render(null, page);
  gallery.value = null;
});

// ---- its styles: worked out from the files, as no browser runs here ----
const SRC = new URL('../src/', import.meta.url);
/** Every rule of the app's styles, those within `@media` and `@container` too: its file, one selector, what it says. */
const RULES = readdirSync(SRC, { recursive: true })
  .filter((f) => f.endsWith('.css'))
  .flatMap((f) => [...readFileSync(new URL(f.replaceAll('\\', '/'), SRC), 'utf8').replace(/\/\*[^]*?\*\//g, '').matchAll(/([^{}]+)\{([^{}]*)\}/g)].flatMap(([, selectors, says]) => selectors.split(/,(?![^(]*\))/).map((x) => ({ file: f, selector: x.trim(), says }))));
/** A selector's weight: ids, then classes, attributes and states, then elements. */
const weight = (selector) => {
  const n = (re) => (selector.match(re) ?? []).length;
  return n(/#[\w-]+/g) * 10_000 + n(/\.[\w-]+|\[[^\]]*\]|(?<!:):(?!:|is\(|not\(|has\(|where\()[\w-]+/g) * 100 + n(/(?<![\w.#:[-])[a-z][\w-]*/g);
};
/** The rules that may say `what` of an element with these classes, whatever is around it: its size, the gallery, a wall panel. */
const saysOf = (classes, what) =>
  RULES.filter(({ selector, says }) => {
    const last = selector.split(/[\s>+~]+(?![^(]*\))/).pop();
    if (/::/.test(last) || !new RegExp(`(^|[;\\s])${what}[\\w-]*\\s*:`).test(says)) return false;
    const own = last.replace(/:[\w-]+(\([^)]*\))?/g, '');
    return /^(\*|div)?(\.[\w-]+)*$/.test(own) && (own.match(/\.[\w-]+/g) ?? []).every((x) => classes.includes(x.slice(1)));
  });

test('in every size, in the gallery and on a wall panel the card keeps the margin every card has, whichever styles load last', async () => {
  await card();
  const classes = all('floor-card')[0].attributes.class.split(' ');
  const rules = saysOf(classes, 'padding').sort((a, b) => weight(b.selector) - weight(a.selector));
  assert.ok(rules.some((x) => x.selector === '.tile.card'), 'the rule every card starts from is among them');
  const [own, next] = rules;
  assert.match(own.file, /plan\.css$/);
  assert.ok(weight(own.selector) > weight(next.selector), `${own.selector} outweighs ${next.selector} (${next.file})`);
  const step = own.says.match(/padding:\s*var\((--s-\d)\);/)?.[1];
  const px = Number(RULES.flatMap((x) => x.says.match(new RegExp(`${step}:\\s*(\\d+)px`))?.[1] ?? [])[0]);
  assert.ok(px >= 12 && px <= 13, `${step} is ${px} px`);
});

test('its styles are its own: no class of them is styled elsewhere', () => {
  const classesIn = (rules) => new Set(rules.flatMap((x) => x.selector.match(/\.floor-[\w-]+/g) ?? []));
  const mine = classesIn(RULES.filter((x) => /cards[\\/]plan\.css$/.test(x.file)));
  const others = classesIn(RULES.filter((x) => !/cards[\\/]plan\.css$|plan-floor\.css$/.test(x.file)));
  assert.ok(mine.size > 5);
  assert.deepEqual([...mine].filter((x) => others.has(x)), []);
});
