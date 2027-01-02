// The photos a wall panel shows while nobody touches it (docs/development/ui.md,
// "A wall panel"), on the test's clock: after two minutes by day the home's
// photos, one every 30 s, each once before any comes again; the clock small
// over one, large without; none by night, for a panel that has them off or
// whose clock is off; one that does not load passed over; read again when
// they change; a tap brings the screen back. And which photo fills the screen.
import assert from 'node:assert/strict';
import { after, afterEach, before, test } from 'node:test';
import { h, render } from 'preact';
import { Router } from 'wouter-preact';
import { memoryLocation } from 'wouter-preact/memory-location';
import { answers, done, draw, load, requests, settle } from './harness.mjs';

globalThis.ResizeObserver = class {
  observe() {}
  disconnect() {}
};
document.documentElement.classList ??= { add() {}, remove() {} };
globalThis.innerWidth = 1280;
globalThis.innerHeight = 800;

// ---- the test's clock: what waits a second or longer waits on it ----
const real = { set: globalThis.setTimeout, clear: globalThis.clearTimeout, now: Date.now };
let now = Date.parse('2026-12-30T12:00:20Z');
let waiting = [];
Date.now = () => now;
globalThis.setTimeout = (f, ms = 0, ...of) => {
  if (ms < 1000) return real.set(f, ms, ...of);
  const x = { f: () => f(...of), at: now + ms };
  waiting.push(x);
  return x;
};
globalThis.clearTimeout = (x) => (x && typeof x === 'object' && 'at' in x ? void (waiting = waiting.filter((y) => y !== x)) : real.clear(x));
async function calm() {
  for (let i = 0; i < 20; i++) await new Promise((f) => real.set(f, 1));
  await settle(20);
}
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

// ---- photos the browser decodes, but those in `broken` ----
const broken = new Set();
globalThis.Image = class {
  naturalWidth = 1600;
  naturalHeight = 1000;
  async decode() {
    if ([...broken].some((id) => this.src.endsWith(id))) throw new Error('no picture');
  }
};

let panelState, hubState, live, system, format, photos;
let kept = [];
let hall = {};
before(async () => {
  panelState = await load('/src/state/panel.ts');
  hubState = await load('/src/state/panel-hub.ts');
  live = await load('/src/state/live.ts');
  system = await load('/src/state/system.ts');
  format = await load('/src/text/format.ts');
  photos = await load('/src/shell/photos.tsx');
});
after(async () => {
  Object.assign(globalThis, { setTimeout: real.set, clearTimeout: real.clear });
  Date.now = real.now;
  await done();
});
let shown;
afterEach(() => {
  if (shown) render(null, shown);
  shown = undefined;
  waiting = [];
  broken.clear();
  hubState.panelHub.value = null;
});

/** A wall panel as it is drawn, known to the hub (`hall`) or not, by day or by night. */
async function wall({ id, up = true } = {}) {
  requests.length = 0;
  answers((method, p) => {
    if (p === '/panels/pn_hall') return { id: 'pn_hall', name: 'Hall', start: 'home', clock: true, photos: true, pin: false, ...hall };
    if (p === '/panels/photos') return { photos: kept.map((x) => ({ id: x })) };
    if (p === '/places' || p === '/devices') return [];
    return {};
  });
  system.session.value = { person: { id: 'u_amy', name: 'Amy' }, rights: { home: 'administer' } };
  system.setSystem({ name: 'Home', home: 'p_home', version: '0', setup_needed: false, safe_mode: false, time_zone: 'Europe/London', languages: ['en'], sun: { up } });
  format.unitTable.value = {};
  live.devices.value = [];
  panelState.panel.value = { page: '', ...(id ? { id } : {}) };
  const { Panel } = await load('/src/shell/Panel.tsx');
  const loc = memoryLocation({ path: '/', record: true });
  shown = await draw(h(Router, { hook: loc.hook }, h(Panel, {})));
  await calm();
  return shown;
}
const clock = (at) => at.all((n) => n.is?.('panel-clock'))[0];
const onScreen = (at) => at.all((n) => n.is?.('panel-photo-img')).map((n) => String(n.src ?? n.attributes.src).split('/').at(-1));
const asked = () => requests.filter((r) => r.path === '/panels/photos').length;

test('two minutes untouched, by day: the photos, 30 s each, every one before any comes again', async () => {
  kept = ['pho_a', 'pho_b', 'pho_c'];
  const at = await wall();
  assert.equal(clock(at), undefined);
  assert.equal(asked(), 0, 'not read while the panel is used');
  await pass(121_000);
  assert.ok(clock(at).is('has-photo'), 'the clock small over the first');
  assert.equal(asked(), 1);
  const seen = [onScreen(at).at(-1)];
  for (let i = 0; i < 2; i++) {
    await pass(30_000);
    seen.push(onScreen(at).at(-1));
  }
  assert.deepEqual([...seen].sort(), kept);
  await pass(5_000);
  assert.equal(onScreen(at).length, 1, 'the one under it goes once the next has faded in');
  assert.equal(panelState.covered.value, true, 'nothing under it is looked at');
  // A tap: the screen again, and no more photos.
  clock(at).click();
  await calm();
  assert.equal(clock(at), undefined);
  assert.equal(panelState.covered.value, false);
});

test('without a photo, at night, with them off and with the clock off', async () => {
  kept = [];
  let at = await wall();
  await pass(121_000);
  assert.ok(clock(at) && !clock(at).is('has-photo'), 'the clock alone, large');
  render(null, at);

  kept = ['pho_a'];
  at = await wall({ up: false });
  await pass(121_000);
  assert.ok(clock(at).is('is-night') && !clock(at).is('has-photo'));
  assert.deepEqual(onScreen(at), []);
  render(null, at);

  hall = { photos: false };
  at = await wall({ id: 'pn_hall' });
  await pass(121_000);
  assert.ok(clock(at) && !clock(at).is('has-photo'));
  assert.equal(asked(), 0);
  render(null, at);

  hall = { clock: false };
  at = await wall({ id: 'pn_hall' });
  await pass(300_000);
  assert.equal(clock(at), undefined, 'nothing stands over the screen');
  hall = {};
});

test('one that does not load is passed over; with none that does, the clock is large', async () => {
  kept = ['pho_a', 'pho_b'];
  broken.add('pho_a');
  let at = await wall();
  await pass(121_000);
  assert.deepEqual(onScreen(at), ['pho_b']);
  await pass(60_000);
  assert.equal(onScreen(at).at(-1), 'pho_b');
  render(null, at);

  broken.add('pho_b');
  at = await wall();
  await pass(121_000);
  assert.ok(clock(at) && !clock(at).is('has-photo'));
  assert.deepEqual(onScreen(at), []);
});

test('the deck deals each once, never one twice in a row, and one alone stays', () => {
  const next = photos.deck(['a', 'b', 'c', 'd']);
  let last;
  for (let round = 0; round < 50; round++) {
    const dealt = Array.from({ length: 4 }, () => {
      const x = next();
      assert.notEqual(x, last);
      return (last = x);
    });
    assert.deepEqual(dealt.sort(), ['a', 'b', 'c', 'd']);
  }
  const one = photos.deck(['a']);
  assert.deepEqual([one(), one()], ['a', 'a']);
  assert.equal(photos.deck([])(), undefined);
});

test('a photo of nearly the screen’s shape fills it, any other shows whole', () => {
  const wide = { width: 1280, height: 800 };
  assert.ok(photos.fills({ width: 1920, height: 1080 }, wide));
  assert.ok(photos.fills({ width: 1600, height: 1200 }, wide));
  assert.ok(!photos.fills({ width: 1080, height: 1920 }, wide));
  assert.ok(!photos.fills({ width: 4000, height: 1000 }, wide));
  assert.ok(photos.fills({ width: 1080, height: 1920 }, { width: 800, height: 1280 }));
});
