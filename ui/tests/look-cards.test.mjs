// The cards of a person's own making (docs/development/ui.md, "Web pages on
// a card", "Cards"; docs/contracts/cards.md): a web page in its two frames, a
// picture with devices on it, and a card someone made: what it is told, what
// it may send, and how it is added, shared and removed.
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { h, render } from 'preact';
import { after, afterEach, before, beforeEach, test } from 'node:test';
import { answers, done, draw, load, refused, requests, settle } from './harness.mjs';

after(done);
globalThis.requestAnimationFrame ??= (f) => setTimeout(f, 0);
globalThis.cancelAnimationFrame ??= clearTimeout;
globalThis.dispatchEvent ??= () => true;
globalThis.getComputedStyle = () => ({ getPropertyValue: (k) => `of ${k}` });
document.documentElement.dataset = {};
const listening = new Set();
globalThis.addEventListener = (type, f) => type === 'message' && listening.add(f);
globalThis.removeEventListener = (type, f) => type === 'message' && listening.delete(f);
const went = [];
globalThis.history = { state: null, pushState: (_s, _t, to) => went.push(to), replaceState() {} };

const PICTURE = 'b'.repeat(32);
const device = (id, name, capabilities, kind = 'light') => ({ id, module: 'sim', name, kind, place: 'p_home', availability: 'online', parts: [{ id: 'main', kind, capabilities: capabilities.map((capability) => ({ capability })) }] });
const DIAL = {
  item: 'my_home.dial',
  own: true,
  address: '0123456789abcdef',
  document: {
    format: 1,
    interface: 1,
    id: 'dial',
    name: 'Dial',
    summary: 'A dial.',
    sizes: ['wide', 'full'],
    devices: [{ id: 'room', name: 'Temperature from', capability: 'temperature_measurement' }, { id: 'lamp', name: 'Lamp', capability: 'onoff', optional: true }],
    controls: true,
    settings: [
      { id: 'words', name: 'Words', type: 'text', default: 'Now' },
      { id: 'top', name: 'Top', type: 'number', min: 1, max: 9, default: 5 },
      { id: 'tint', name: 'Tint', type: 'colour', default: '#112233' },
      { id: 'how', name: 'How', type: 'choice', choices: [{ id: 'a', name: 'A' }, { id: 'b', name: 'B' }], default: 'a' },
    ],
  },
};

let live, system, made, page, cards;
before(async () => {
  live = await load('/src/state/live.ts');
  system = await load('/src/state/system.ts');
  made = await load('/src/home/made.ts');
});
beforeEach(async () => {
  requests.length = went.length = 0;
  cards = [DIAL];
  answers((method, path) => {
    if (path === '/cards') return method === 'POST' ? DIAL : cards;
    return method === 'POST' ? { id: 'op_1', state: 'sending', kind: 'command' } : [];
  });
  system.setSystem({ name: 'Home', home: 'p_home', version: '0', time_zone: 'UTC' });
  system.session.value = { person: { id: 'u_amy', name: 'Amy' }, rights: { home: 'administer', installation: 'administer' } };
  live.places.value = [{ id: 'p_home', type: 'home', name: 'Home' }];
  live.devices.value = [device('d_lamp', 'Sofa lamp', ['onoff']), device('d_other', 'Other lamp', ['onoff']), device('d_room', 'Thermometer', ['temperature_measurement'], 'climate_sensor')];
  says('d_lamp', 'onoff', 'on', false);
  says('d_other', 'onoff', 'on', false);
  says('d_room', 'temperature_measurement', 'temperature', 21.5);
  system.catalogue.value = {
    version: 1,
    kinds: [],
    units: [],
    capabilities: [
      { id: 'onoff', values: [{ id: 'on', type: 'bool' }], commands: [{ id: 'on' }, { id: 'off' }, { id: 'toggle' }] },
      { id: 'temperature_measurement', values: [{ id: 'temperature', type: 'number', unit: 'celsius' }], commands: [] },
    ],
  };
  await made.loadMadeCards(true);
  requests.length = 0;
});
afterEach(async () => {
  if (page) render(null, page);
  page = undefined;
  await settle(20);
});
const says = (id, capability, value, data) => {
  live.reading(id, 'main', capability, value).value = { device: id, part: 'main', capability, value, data, quality: 'fresh', at: new Date().toISOString() };
};
const commands = () => requests.filter((r) => r.path.endsWith('/command')).map((r) => [r.path.split('/')[2], r.body.capability, r.body.command]);

// ---------------------------------------------------------------- a web page

test('an address is http or https, https where none was typed; this computer, a password in it and anything else is none', async () => {
  const { webAddress, siteOf } = await load('/src/home/cards/web.tsx');
  assert.equal(webAddress(' example.org/boats '), 'https://example.org/boats');
  assert.equal(webAddress('http://192.0.2.7:8080/'), 'http://192.0.2.7:8080/');
  for (const no of ['', 'two words', 'javascript:alert(1)', 'file:///etc/passwd', 'data:text/html,x', 'http://localhost/', 'http://127.0.0.1:8081/', 'http://[::1]/', 'http://0.0.0.0/', 'https://amy:secret@example.org/', `https://example.org/${'a'.repeat(1100)}`]) assert.equal(webAddress(no), undefined, no);
  assert.equal(siteOf('https://www.example.org/x'), 'example.org');
});

test('what a browser would leave blank is said: http while HomeSM is open over https, HomeSM itself', async () => {
  const { without } = await load('/src/home/cards/web.tsx');
  const https = { protocol: 'https:', origin: 'https://home.example' };
  assert.equal(without('http://192.0.2.7/', https), 'plain');
  assert.equal(without('https://home.example/settings', https), 'own');
  assert.equal(without('https://example.org/', https), undefined);
  assert.equal(without('http://192.0.2.7/', { protocol: 'http:', origin: 'http://192.0.2.1:8081' }), undefined);
});

test('the page goes into the wrapper’s body, which holds the file’s last line break already, in a sandbox that cannot move the app; once only', async () => {
  const { WebCard } = await load('/src/home/cards/web.tsx');
  page = await draw(h(WebCard, { card: { type: 'web', options: { url: 'https://example.org/' } }, size: 'large' }));
  const [wrapper] = page.all((n) => n.localName === 'iframe');
  assert.equal(wrapper.attributes.src, '/frame.html');
  const body = document.createElement('body');
  body.append(document.createTextNode('\n\n'));
  Object.defineProperty(body, 'firstElementChild', { get: () => body.childNodes.find((n) => n.nodeType === 1) ?? null });
  wrapper.contentDocument = { body, createElement: document.createElement };
  wrapper.fire('load');
  wrapper.fire('load');
  const frames = body.all((n) => n.localName === 'iframe');
  assert.equal(frames.length, 1);
  assert.equal(frames[0].src, 'https://example.org/');
  assert.equal(frames[0].referrerPolicy, 'no-referrer');
  assert.ok(!/allow-top-navigation|allow-modals/.test(frames[0].getAttribute('sandbox')), frames[0].getAttribute('sandbox'));
  assert.equal(page.all((n) => n.localName === 'a')[0].attributes.href, 'https://example.org/', 'and a way to open it in the browser');
});

test('the wrapper has no script and may frame web pages, and nothing else', () => {
  const html = readFileSync(new URL('../public/frame.html', import.meta.url), 'utf8');
  assert.doesNotMatch(html, /<script/i);
  const [, policy] = /Content-Security-Policy" content="([^"]+)"/.exec(html);
  assert.equal(policy, "default-src 'none'; style-src 'self'; frame-src http: https:; base-uri 'none'; form-action 'none'");
});

// ---------------------------------------------------------------- a picture

test('on a picture a device does what its tile does, a value is written, a button opens its page; a device that is gone is not drawn', async () => {
  const { PictureCard } = await load('/src/home/cards/picture.tsx');
  const items = [
    { x: 10, y: 20, device: 'd_lamp', name: 'Sofa' },
    { x: 50, y: 60, device: 'd_room', capability: 'temperature_measurement', value: 'temperature' },
    { x: 70, y: 80, name: 'Garden', tap: { action: 'page', page: 'pg_1' } },
    { x: 90, y: 90, device: 'd_gone' },
  ];
  page = await draw(h(PictureCard, { card: { type: 'picture', options: { picture: PICTURE, items } }, size: 'full' }));
  const spots = page.all((n) => n.is('picture-spot'));
  assert.deepEqual(spots.map((n) => [n.style.left, n.style.top]), [['10%', '20%'], ['50%', '60%'], ['70%', '80%']]);
  spots[0].all((n) => n.is('tile-main'))[0].click();
  await settle();
  assert.deepEqual(commands().map(([d, c]) => [d, c]), [['d_lamp', 'onoff']]);
  assert.match(spots[1].textContent, /21\.5\s?°C/);
  spots[2].all((n) => n.localName === 'button')[0].click();
  assert.equal(went.length, 1);
});

test('a new device on a picture is a lamp that is not there yet, small and round while it is placed too; the arrow keys move it', async () => {
  const { PictureOptions } = await load('/src/home/edit/options-picture.tsx');
  let card = { type: 'picture', options: { picture: PICTURE, items: [] } };
  const show = async () => {
    if (page) render(h(PictureOptions, { card, set: (c) => (card = c) }), page);
    else page = await draw(h(PictureOptions, { card, set: (c) => (card = c) }));
    await settle();
  };
  await show();
  const press = async (name) => {
    page.all((n) => n.localName === 'button' && n.textContent === name)[0].click();
    await show();
  };
  await press('Add a device');
  await press('Add a device');
  assert.deepEqual(card.options.items.map((i) => i.device).sort(), ['d_lamp', 'd_other']);
  assert.deepEqual(card.options.items.map((i) => [i.x, i.y]), [[50, 50], [30, 50]], 'the second beside the first, not on it');
  page.all((n) => n.is('picture-spot'))[0].fire('keydown', { key: 'ArrowLeft' });
  assert.equal(card.options.items[0].x, 49);
  // The style that makes a tile round reaches it in the frame around it that takes the finger.
  const css = readFileSync(new URL('../src/home/cards/picture.css', import.meta.url), 'utf8');
  assert.doesNotMatch(css, /\.picture-spot > \.tile/);
});

// ---------------------------------------------------------------- a card someone made

/** Draws a made card and answers its side of the talk, as the core's card.js holds it. */
async function talk(options, { size = 'wide', document: doc } = {}) {
  if (doc) {
    cards = [{ ...DIAL, document: { ...DIAL.document, ...doc } }];
    await made.loadMadeCards(true);
  }
  const { MadeCardView } = await load('/src/home/cards/marketplace.tsx');
  const vnode = (o) => h(MadeCardView, { card: { type: 'marketplace', options: { item: 'my_home.dial', ...o } }, size });
  page = await draw(vnode(options));
  const [frame] = page.all((n) => n.localName === 'iframe');
  const heard = [];
  let port;
  frame.contentWindow = {
    postMessage: (_m, _to, [p]) => {
      port = p;
      port.onmessage = (e) => heard.push(e.data);
    },
  };
  for (const f of listening) f({ source: frame.contentWindow, data: { homesm: 1, say: 'here' } });
  await settle(60);
  const states = () => heard.filter((m) => m.say === 'state').map((m) => m.state);
  let n = 0;
  return {
    frame,
    state: () => states().at(-1),
    async choose(o) {
      render(vnode(o), page);
      await settle(60);
    },
    async say(m) {
      port.postMessage(m);
      await settle(40);
    },
    async command(device_, capability, command) {
      const id = ++n;
      port.postMessage({ say: 'command', id, device: device_, capability, command });
      await settle(40);
      return heard.find((m) => m.say === 'done' && m.id === id);
    },
  };
}
const LAMP = { room: [{ device: 'd_room' }], lamp: [{ device: 'd_lamp' }] };

test('a card runs in a frame of no origin and is told the devices chosen for it, its settings and nothing else of the home', async () => {
  const c = await talk({ devices: LAMP, settings: { top: 7, tint: 'red', how: 'c' } });
  assert.equal(c.frame.attributes.sandbox, 'allow-scripts');
  assert.equal(c.frame.attributes.src, '/api/v1/cards/my_home.dial/0123456789abcdef');
  const s = c.state();
  assert.deepEqual(Object.keys(s.devices), ['room', 'lamp']);
  assert.equal(s.devices.room.values.temperature_measurement.temperature.data, 21.5);
  assert.match(s.devices.room.values.temperature_measurement.temperature.text, /21\.5\s?°C/);
  assert.equal(s.devices.lamp.name, 'Sofa lamp');
  assert.doesNotMatch(JSON.stringify(s), /Other lamp|d_other|Amy|u_amy/);
  // A choice that does not fit is what the card says itself.
  assert.deepEqual(s.settings, { words: 'Now', top: 7, tint: '#112233', how: 'a' });
});

test('a card hears a change of its devices, also of one chosen while it shows', async () => {
  const c = await talk({ devices: { room: [{ device: 'd_room' }] } });
  assert.equal(c.state().devices.lamp, null);
  says('d_room', 'temperature_measurement', 'temperature', 23);
  await settle(60);
  assert.equal(c.state().devices.room.values.temperature_measurement.temperature.data, 23);
  await c.choose({ devices: LAMP });
  assert.equal(c.state().devices.lamp.values.onoff.on.data, false);
  says('d_lamp', 'onoff', 'on', true);
  await settle(60);
  assert.equal(c.state().devices.lamp.values.onoff.on.data, true);
});

test('a card sends a command to a device chosen for it, and to no other; a command the device has not is refused', async () => {
  const c = await talk({ devices: LAMP });
  await c.command(c.state().devices.lamp.id, 'onoff', 'toggle');
  assert.deepEqual(commands(), [['d_lamp', 'onoff', 'toggle']]);
  assert.match((await c.command('d_other/main', 'onoff', 'toggle')).error, /not chosen/);
  assert.match((await c.command(c.state().devices.lamp.id, 'onoff', 'explode')).error, /no command/);
  assert.equal(commands().length, 1);
});

test('a card that does not say that it controls sends nothing, nor does one of a person who may only look', async () => {
  let c = await talk({ devices: LAMP }, { document: { controls: undefined } });
  assert.match((await c.command(c.state().devices.lamp.id, 'onoff', 'toggle')).error, /controls/);
  render(null, page);
  page = undefined;
  system.session.value = { person: { id: 'u_kid', name: 'Kid' }, rights: { home: 'view' } };
  c = await talk({ devices: LAMP }, { document: { controls: true } });
  assert.match((await c.command(c.state().devices.lamp.id, 'onoff', 'toggle')).error, /may not control/);
  assert.deepEqual(commands(), []);
});

test('a card sends ten commands in ten seconds at most', async () => {
  const c = await talk({ devices: LAMP });
  const { id } = c.state().devices.lamp;
  let last;
  for (let i = 0; i < 11; i++) last = await c.command(id, 'onoff', 'toggle');
  assert.match(last.error, /Too many/);
  assert.equal(commands().length, 10);
});

test('a card opens only its devices’ pages, and is as high as it asks at the whole width alone, within bounds', async () => {
  let c = await talk({ devices: LAMP });
  await c.say({ say: 'open', device: 'd_other/main' });
  assert.deepEqual(went, []);
  await c.say({ say: 'open', device: c.state().devices.lamp.id });
  assert.deepEqual(went, ['/device/d_lamp']);
  const height = () => page.all((n) => n.is('made-card'))[0].style.minBlockSize;
  await c.say({ say: 'height', px: 300 });
  assert.equal(height(), undefined);
  render(null, page);
  page = undefined;
  c = await talk({ devices: LAMP }, { size: 'full' });
  await c.say({ say: 'height', px: 300 });
  assert.equal(height(), '300px');
  await c.say({ say: 'height', px: 1e9 });
  assert.equal(height(), '1200px');
});

test('what another window says is not heard', async () => {
  const { MadeCardView } = await load('/src/home/cards/marketplace.tsx');
  page = await draw(h(MadeCardView, { card: { type: 'marketplace', options: { item: 'my_home.dial', devices: LAMP } }, size: 'wide' }));
  let asked = 0;
  page.all((n) => n.localName === 'iframe')[0].contentWindow = { postMessage: () => asked++ };
  for (const f of listening) f({ source: { postMessage: () => asked++ }, data: { homesm: 1 } });
  assert.equal(asked, 0);
});

// ---------------------------------------------------------------- cards of one's own

test('Cards of your own: a file is added, one that is no card is said with the core’s words, one too large is not sent; a card can be shared and removed', async () => {
  const { OwnCards } = await load('/src/pages/settings/OwnCards.tsx');
  page = await draw(h(OwnCards, {}));
  assert.match(page.textContent, /Dial/);
  const add = async (text) => {
    const input = page.all((n) => n.attributes.type === 'file')[0];
    input.files = [{ size: text.length, text: async () => text }];
    input.fire('change');
    await settle();
  };
  await add('<!doctype html>');
  assert.deepEqual(requests.map((r) => `${r.method} ${r.path}`), ['POST /cards', 'GET /cards']);
  requests.length = 0;
  await add('x'.repeat(60 * 1024 + 1));
  assert.equal(requests.length, 0);
  assert.match(page.textContent, /larger than 60 KiB/);
  answers(() => refused(422, 'invalid'));
  await add('<!doctype html>');
  assert.equal(page.all((n) => n.is('field-error')).length, 1);
  assert.ok(page.all((n) => n.localName === 'button' && n.textContent === 'Share')[0]);
  assert.ok(page.all((n) => n.attributes['aria-label'] === 'Remove Dial')[0]);
});

test('the starter card the app hands out names what its script draws from', () => {
  const html = readFileSync(new URL('../src/pages/settings/starter.card.html', import.meta.url), 'utf8');
  const doc = JSON.parse(/<script type="application\/json" id="card">([\s\S]*?)<\/script>/.exec(html)[1]);
  const script = html.slice(html.lastIndexOf('<script>'));
  for (const d of doc.devices) assert.ok(script.includes(`devices.${d.id}`), d.id);
  for (const s of doc.settings) assert.ok(script.includes(`settings.${s.id}`), s.id);
});
