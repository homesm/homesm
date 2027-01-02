// A camera's card and the sheet it opens (docs/development/ui.md, "Cards"):
// when it asks for a picture and when it does not, what it says of one that
// is old, of a camera that does not answer or runs on a battery, and who is
// offered it. The clock is the test's own.
import assert from 'node:assert/strict';
import { h, render } from 'preact';
import { after, afterEach, before, beforeEach, test } from 'node:test';
import { answers, done, draw, hide, load, refused, requests, settle } from './harness.mjs';

after(done);
globalThis.requestAnimationFrame ??= (f) => setTimeout(f, 0);
globalThis.cancelAnimationFrame ??= clearTimeout;

// ---- the test's clock: what waits half a second or longer waits on it ----
const real = { set: globalThis.setTimeout, clear: globalThis.clearTimeout, now: Date.now };
let now = Date.parse('2026-12-30T12:00:00Z');
let waiting = [];
Date.now = () => now;
globalThis.setTimeout = (f, ms = 0, ...of) => {
  if (ms < 500) return real.set(f, ms, ...of);
  const x = { f: () => f(...of), at: now + ms, of: f };
  waiting.push(x);
  return x;
};
globalThis.setInterval = (f, ms, ...of) => {
  const x = { at: now + ms, f: () => ((x.at += ms), waiting.push(x), f(...of)) };
  waiting.push(x);
  return x;
};
globalThis.clearInterval = globalThis.clearTimeout = (x) => (x && typeof x === 'object' && 'at' in x ? void (waiting = waiting.filter((y) => y !== x)) : real.clear(x));
/**
 * Lets what the page began finish while the clock stands: a number of turns of the event loop, not a length
 * of time, so that a busy machine only takes longer over them; a part loaded when first shown is waited for.
 */
async function calm() {
  for (let i = 0; i < 25; i++) await new Promise((f) => real.set(f, 1));
  await settle(0);
}
/** Lets time pass, with what falls due in it. */
async function pass(ms) {
  const end = now + ms;
  for (;;) {
    const next = waiting.filter((x) => x.at <= end).sort((a, b) => a.at - b.at)[0];
    if (!next) break;
    waiting = waiting.filter((x) => x !== next);
    now = Math.max(now, next.at);
    next.f();
    await calm();
  }
  now = end;
  await calm();
}

// ---- what is in the browser and not in the harness ----
const views = [];
globalThis.IntersectionObserver = class {
  constructor(f) {
    this.f = f;
    views.push(this);
  }
  observe(el) {
    this.el = el;
    this.f([{ isIntersecting: true }]);
  }
  disconnect() {
    this.f = () => {};
  }
};
const scrolled = (on) => views.forEach((v) => v.f([{ isIntersecting: on }]));
const urls = new Set();
let made = 0;
URL.createObjectURL = () => {
  const u = `blob:${++made}`;
  urls.add(u);
  return u;
};
URL.revokeObjectURL = (u) => urls.delete(u);

// ---- the core: a camera whose stills it shares as docs/contracts/api.md says ----
let cameras;
const camera = (id) => (cameras[id] ??= { at: undefined, asked: 0, answers: true });
function still(id, fresh, battery) {
  const c = camera(id);
  if (c.refuses) return refused(...c.refuses);
  const age = c.at === undefined ? Infinity : now - c.at;
  if (battery ? fresh && age >= 3000 : age >= (fresh ? 3000 : (c.every ?? 10) * 1000)) {
    c.asked++;
    if (c.answers) c.at = now;
  }
  if (c.at === undefined) return battery && c.answers ? new Response(null, { status: 204 }) : refused(503, 'device_unavailable');
  return new Response('jpeg', { headers: { 'content-type': 'image/jpeg', 'X-Still-Taken': new Date(c.at).toISOString(), Age: String(Math.floor((now - c.at) / 1000)), 'X-Still-Answering': String(c.answers) } });
}
const asks = () => requests.filter((r) => r.path.includes('/still')).map((r) => r.path);

const device = (id, name, of = {}) => ({
  id,
  module: 'camera',
  name,
  kind: 'camera',
  availability: 'online',
  place: 'p_home',
  parts: [{ id: 'main', capabilities: [{ capability: 'camera', values: ['motion', 'person', 'vehicle'], features: ['snapshot'], ...(of.every && { still_every_s: of.every }) }, ...(of.battery ? [{ capability: 'battery', values: ['level'] }] : [])] }, ...(of.rings ? [{ id: 'doorbell', capabilities: [{ capability: 'button' }] }] : [])],
  ...of.device,
});

/** Amy, who may control the home, and Sue, who may only see it. */
const AMY = { person: { id: 'u_amy', name: 'Amy' }, rights: { home: 'control' } };
const SUE = { person: { id: 'u_sue', name: 'Sue' }, rights: { home: 'see' } };

let live;
let system;
let panelState;
let feeds;
let CameraCard;
let page;
before(async () => {
  live = await load('/src/state/live.ts');
  system = await load('/src/state/system.ts');
  panelState = await load('/src/state/panel.ts');
  feeds = await load('/src/home/feeds.ts');
  ({ CameraCard } = await load('/src/home/cards/camera.tsx'));
});
beforeEach(() => {
  cameras = {};
  system.session.value = AMY;
  requests.length = 0;
  waiting = [];
  answers((_m, path) => {
    const [, id, query] = path.match(/^\/devices\/([^/]+)\/still\??(.*)$/) ?? [];
    if (id) return still(id, /new=true/.test(query), live.devices.value.find((d) => d.id === id)?.parts.some((p) => p.capabilities.some((c) => c.capability === 'battery')));
    return path.startsWith('/history/activity') ? { entries: [] } : {};
  });
  live.devices.value = [device('d_door', 'Front door', { rings: true }), device('d_garden', 'Garden'), device('d_shed', 'Shed', { battery: true })];
});
afterEach(async () => {
  if (page) render(null, page);
  page = undefined;
  panelState.setPanel(null);
  panelState.covered.value = false;
  hide(false);
  await calm();
  assert.equal(urls.size, 0, 'no picture held once nothing shows it');
  // A topic nothing uses any more is left a moment later (state/live.ts).
  await pass(60_000);
  assert.deepEqual(waiting.map((x) => String(x.of ?? x.f)), [], 'no timer left once nothing shows it');
});
const card = async (id, of = {}) => {
  page = await draw(h(CameraCard, { card: { type: 'camera', device: id, ...of }, size: 'wide' }));
  await calm();
  return page;
};
const words = () => page.textContent;
const says = (id, capability, value, data) => {
  live.reading(id, 'main', capability, value).value = { device: id, part: 'main', capability, value, data, quality: 'fresh', at: new Date(now).toISOString() };
};
const rings = (at) => {
  feeds.lastEvents.value = new Map([['d_door', { what: 'event', device: 'd_door', part: 'doorbell', capability: 'button', value: 'pressed', at: new Date(at).toISOString(), id: 1 }]]);
};

test('a camera on the screen is asked every 10 seconds, and never when nobody can look', async () => {
  await card('d_garden');
  assert.match(words(), /Garden/);
  assert.match(words(), /Now/);
  assert.deepEqual(asks(), ['/devices/d_garden/still']);
  await pass(8000);
  assert.match(words(), /8 s ago/);
  assert.equal(asks().length, 1);
  await pass(32_000);
  assert.equal(camera('d_garden').asked, 4, 'a new picture each time it is asked for');
  assert.equal(asks().length, 4);
  // Scrolled away, in the background, under a wall panel's clock.
  for (const [away, back] of [
    [() => scrolled(false), () => scrolled(true)],
    [() => hide(true), () => hide(false)],
    [() => (panelState.covered.value = true), () => (panelState.covered.value = false)],
  ]) {
    const n = asks().length;
    away();
    await calm();
    await pass(60_000);
    assert.equal(asks().length, n);
    back();
    await calm();
    assert.equal(asks().length, n + 1, 'asked at once when it is seen again');
  }
  // Seen again soon, its picture still young: nothing is asked.
  await pass(2000);
  const n = asks().length;
  scrolled(false);
  scrolled(true);
  await calm();
  assert.equal(asks().length, n);
});

test('a camera behind its maker’s cloud is asked once a minute, its age as it is, and at once for news', async () => {
  live.devices.value = [device('d_ring', 'Ring', { every: 60 })];
  camera('d_ring').every = 60;
  await card('d_ring');
  assert.equal(asks().length, 1);
  await pass(59_000);
  assert.equal(asks().length, 1, 'a wall panel looks all day');
  assert.match(words(), /59 s ago/);
  await pass(2000);
  assert.equal(asks().length, 2);
  assert.equal(camera('d_ring').asked, 2);
  // Off the screen and back: the still kept is young enough.
  scrolled(false);
  await pass(20_000);
  scrolled(true);
  await calm();
  assert.equal(asks().length, 2);
  await pass(41_000);
  assert.equal(asks().length, 3);
  // Someone at the door, a while after: at once.
  await pass(5000);
  says('d_ring', 'camera', 'person', true);
  await calm();
  assert.equal(asks().length, 4);
  assert.match(asks()[3], /new=true/);
});

test('what the camera reports is said and asks for a new picture at once', async () => {
  await card('d_door');
  await pass(5000);
  assert.equal(asks().length, 1);
  says('d_door', 'camera', 'person', true);
  await calm();
  assert.match(words(), /Person/);
  assert.equal(asks().at(-1), '/devices/d_door/still?new=true');
  assert.equal(camera('d_door').asked, 2);
  // A ring a second later: the picture of before the ring is given again, so it is asked for once more.
  await pass(1000);
  rings(now);
  await calm();
  assert.match(words(), /Someone rang/);
  assert.equal(camera('d_door').asked, 2);
  await pass(2200);
  assert.equal(camera('d_door').asked, 3);
  assert.equal(asks().filter((x) => x.includes('new=true')).length, 3);
  // The ring stands for a minute, then what it still sees.
  await pass(58_000);
  assert.doesNotMatch(words(), /Someone rang/);
  assert.match(words(), /Person/);
  says('d_door', 'camera', 'person', false);
  await calm();
  assert.doesNotMatch(words(), /Person/);
  // Nothing of it while the card is not seen.
  scrolled(false);
  await calm();
  const n = asks().length;
  says('d_door', 'camera', 'motion', true);
  await calm();
  assert.equal(asks().length, n);
  says('d_door', 'camera', 'motion', false);
});

test('a camera that does not answer keeps its last picture, in grey, with its time', async () => {
  await card('d_garden');
  camera('d_garden').answers = false;
  await pass(11_000);
  assert.match(words(), /Not answering · picture from 12:/);
  assert.equal(page.all((n) => n.is('is-grey')).length, 1);
  assert.equal(page.all((n) => n.localName === 'img').length, 1);
  camera('d_garden').answers = true;
  await pass(11_000);
  assert.match(words(), /Now|s ago/);
  assert.equal(page.all((n) => n.is('is-grey')).length, 0);
  // With none it says so under its icon, and goes on asking.
  render(null, page);
  await calm();
  cameras = { d_garden: { answers: false, asked: 0 } };
  await card('d_garden');
  assert.match(words(), /^GardenNot answering$/);
  assert.equal(page.all((n) => n.localName === 'img').length, 0);
  camera('d_garden').answers = true;
  await pass(11_000);
  assert.equal(page.all((n) => n.localName === 'img').length, 1);
});

test('a camera on a battery is asked when a person asks or it sees something, never by the clock', async () => {
  await card('d_shed');
  assert.match(words(), /Tap for a picture/);
  await pass(60_000);
  assert.deepEqual([camera('d_shed').asked, asks().length], [0, 1]);
  says('d_shed', 'camera', 'motion', true);
  await calm();
  assert.equal(camera('d_shed').asked, 1);
  assert.match(words(), /Movement/);
  await pass(300_000);
  assert.equal(camera('d_shed').asked, 1);
  assert.match(words(), /5 minutes ago/);
  says('d_shed', 'camera', 'motion', false);
  // A tap opens it large, and that asks.
  page.all((n) => n.is('camera-open'))[0].click();
  await calm();
  assert.equal(camera('d_shed').asked, 2);
  assert.match(words(), /runs on a battery/);
});

test('a tap opens the picture large, with a new one on a button and the other cameras below', async () => {
  await card('d_garden');
  page.all((n) => n.is('camera-open'))[0].click();
  await calm();
  const dialog = page.all((n) => n.localName === 'dialog')[0];
  assert.match(dialog.textContent, /^Garden/);
  assert.match(dialog.textContent, /a new picture every 10 seconds while you look/);
  const thumbs = () => dialog.all((n) => n.is('camera-thumb'));
  assert.deepEqual(thumbs().map((n) => n.textContent), ['Front door', 'Garden', 'Shed']);
  assert.deepEqual(thumbs().map((n) => n.getAttribute('aria-current')), [null, 'true', null]);
  assert.equal(camera('d_garden').asked, 1, 'the card and the sheet share one picture');
  // The others are read once, the one on a battery not woken.
  assert.deepEqual([camera('d_door').asked, camera('d_shed').asked], [1, 0]);
  await pass(4000);
  const button = dialog.all((n) => n.is('btn-primary'))[0];
  button.click();
  await calm();
  assert.equal(camera('d_garden').asked, 2);
  thumbs()[0].click();
  await calm();
  assert.match(dialog.textContent, /^Front door/);
  await pass(21_000);
  assert.ok(camera('d_door').asked >= 3, 'the one now large is renewed');
});

test('at a wall panel a camera its screen does not show is refused and left out', async () => {
  panelState.setPanel({ page: '', id: 'pn_hall' });
  cameras.d_door = { refuses: [403, 'forbidden'] };
  await card('d_garden');
  assert.deepEqual(asks(), ['/devices/d_garden/still?panel=pn_hall']);
  page.all((n) => n.is('camera-open'))[0].click();
  await calm();
  assert.deepEqual(page.all((n) => n.is('camera-thumb')).map((n) => n.textContent), ['Garden', 'Shed']);
  render(null, page);
  await calm();
  requests.length = 0;
  await card('d_door');
  assert.match(words(), /Not shown on this wall panel/);
  await pass(60_000);
  assert.equal(asks().length, 1, 'not asked again and again');
});

test('a camera of another home, one that takes no pictures and one that is gone say so and ask nothing', async () => {
  live.devices.value = [device('d_far', 'Cabin', { device: { module: 'homes' } }), { ...device('d_blind', 'Yard'), parts: [{ id: 'main', capabilities: [{ capability: 'camera', values: ['motion'] }] }] }];
  await card('d_far');
  assert.match(words(), /Its pictures stay in its own home/);
  render(null, page);
  await card('d_blind');
  assert.match(words(), /It takes no still pictures/);
  render(null, page);
  await card('d_gone', { name: 'Gate' });
  assert.match(words(), /^GateIts camera is gone, or you may not see it/);
  assert.deepEqual(asks(), []);
});

test('who may only see the home has no card of a camera and is offered none; one camera given to them has its card', async () => {
  const { partFitting } = await load('/src/home/edit/values.ts');
  system.session.value = SUE;
  await card('d_door');
  assert.match(words(), /Its camera is gone, or you may not see it/);
  assert.deepEqual(asks(), []);
  assert.equal(partFitting('camera', device('d_door', 'Front door')), undefined);
  render(null, page);
  system.session.value = { ...SUE, rights: { home: 'see', devices: { d_door: 'control' } } };
  await card('d_door');
  assert.deepEqual(asks(), ['/devices/d_door/still']);
  page.all((n) => n.is('camera-open'))[0].click();
  await calm();
  assert.deepEqual(page.all((n) => n.is('camera-thumb')), [], 'no other camera below it');
});

test('the gallery offers it for the cameras of this home that take pictures', async () => {
  const { looksOf, partFitting } = await load('/src/home/edit/values.ts');
  const { tilesOf } = await load('/src/home/model.ts');
  const { autoCard, defaultSize } = await load('/src/home/cards.ts');
  const { sizesFor } = await load('/src/home/edit/sizes.tsx');
  const door = device('d_door', 'Front door', { rings: true });
  assert.equal(partFitting('camera', door).id, 'main');
  assert.equal(partFitting('camera', device('d_far', 'Cabin', { device: { module: 'homes' } })), undefined);
  assert.deepEqual(looksOf(tilesOf(door)[0]), ['device', 'camera']);
  assert.equal(autoCard(tilesOf(door)[0]).type, 'device', 'a camera’s own card stays its tile until someone changes it');
  assert.equal(defaultSize('camera'), 'wide');
  assert.deepEqual(sizesFor({ type: 'camera', device: 'd_door' }), ['small', 'wide', 'large', 'full']);
});

test('what is news, and when the next picture is due', async () => {
  const { isNews, nextIn, rangAt, reports, withoutOf } = await load('/src/camera/still.ts');
  const s = (...x) => new Set(x);
  assert.equal(isNews({ seen: s('motion') }, { seen: s('motion', 'person') }, now), true);
  assert.equal(isNews({ seen: s('motion', 'person') }, { seen: s('motion') }, now), false);
  assert.equal(isNews({ seen: s() }, { seen: s(), rang: now - 5000 }, now), true);
  assert.equal(isNews({ seen: s() }, { seen: s(), rang: now - 3600e3 }, now), false, 'an old press read late');
  assert.equal(reports(s('motion', 'vehicle', 'person'), undefined, now), 'person');
  assert.equal(reports(s('person'), now - 59_000, now), 'rang');
  assert.equal(reports(s(), now - 61_000, now), undefined);
  assert.equal(rangAt({ capability: 'button', value: 'released', at: new Date(now).toISOString() }), undefined);
  assert.equal(nextIn({ at: now - 4000, answering: true }, now, 10_000), 6100);
  assert.equal(nextIn({ at: now - 4000, answering: true }, now, 60_000), 56_100);
  assert.equal(nextIn({ at: now - 60_000, answering: false }, now, 10_000), 10_100);
  assert.equal(withoutOf('home_network_only'), undefined);
});
