// How the app looks (docs/development/ui.md, "Looks"): a theme's tokens can
// be read in light and dark, the layers say the look and the picture behind
// the screen, the page takes it and the browser keeps its own reader's, and
// what a person chose of it stays theirs when their arrangement goes.
import assert from 'node:assert/strict';
import { h, render } from 'preact';
import { after, before, beforeEach, test } from 'node:test';
import { answers, done, draw, load, requests, settle } from './harness.mjs';

after(done);
globalThis.requestAnimationFrame ??= (f) => setTimeout(f, 0);
globalThis.cancelAnimationFrame ??= clearTimeout;
globalThis.dispatchEvent ??= () => true;
const kept = new Map();
globalThis.localStorage = { getItem: (k) => kept.get(k) ?? null, setItem: (k, v) => kept.set(k, v), removeItem: (k) => kept.delete(k) };
const root = document.documentElement;
root.dataset = {};

const PICTURE = 'a'.repeat(32);
let look, colours, layers, screen, system, ops;
/** The person's layer and the home's, as the core keeps them. */
let person, home;
before(async () => {
  look = await load('/src/state/look.ts');
  colours = await load('/src/state/look-colours.ts');
  layers = await load('/src/home/layers.ts');
  system = await load('/src/state/system.ts');
  screen = await load('/src/home/screen.ts');
  ops = await load('/src/home/edit/ops.ts');
});
beforeEach(async () => {
  [person, home] = [{ format: 2 }, { format: 2 }];
  answers((method, path, body) => {
    if (path === '/people/u_amy/screen') {
      if (method === 'PUT') return (person = body);
      if (method === 'DELETE') return (person = { format: 2 });
      return { screen: person, own: true, layers: [{ owner: 'home', screen: home }] };
    }
    if (path === '/system/screen') return method === 'PUT' ? (home = body) : home;
    return [];
  });
  system.setSystem({ name: 'Home', home: 'p_home', version: '0', time_zone: 'UTC' });
  system.session.value = { person: { id: 'u_amy', name: 'Amy' }, rights: { home: 'administer' } };
  await screen.loadScreen();
  requests.length = 0;
});

test('in every theme, with every accent, in light and dark: the text on the accent, the accent as text and the page’s texts read at 4.5:1', () => {
  const plain = {
    light: { '--bg': '#f3f5f4', '--surface': '#ffffff', '--surface-3': '#edf1ef', '--text': '#15201a', '--text-2': '#46534c', '--text-3': '#5f6c65', '--accent': '#19764a', '--text-on-accent': '#ffffff' },
    dark: { '--bg': '#0d1210', '--surface': '#141a17', '--surface-3': '#1f2924', '--text': '#e6ede9', '--text-2': '#b3c0b9', '--text-3': '#93a19a', '--accent': '#4cc38a', '--text-on-accent': '#04140b' },
  };
  for (const theme of Object.keys(colours.THEMES))
    for (const accent of [undefined, '#ffff00', '#000000', '#ffffff', '#ff0000', '#1010ff', '#808080', '#00ffc8'])
      for (const mode of theme === 'night' ? ['dark'] : ['light', 'dark']) {
        const k = { ...plain[mode], ...colours.tokensOf({ theme, accent }, mode === 'dark') };
        const pairs = [['--text-on-accent', '--accent'], ['--accent', '--surface'], ['--text', '--bg'], ['--text', '--surface'], ['--text-2', '--surface'], ['--text-3', '--surface']];
        if (k['--accent-text']) pairs.push(['--accent-text', '--surface']);
        for (const [on, under] of pairs) {
          const c = colours.contrast(k[on], k[under]);
          assert.ok(c >= 4.5, `${theme} ${accent ?? 'its own accent'} ${mode}: ${on} ${k[on]} on ${under} ${k[under]} is ${c.toFixed(2)}:1`);
        }
      }
});

test('HomeSM’s own theme with its own accent changes no token, and a look keeps only what this program knows', () => {
  assert.deepEqual(colours.tokensOf({}, false), {});
  assert.deepEqual(colours.tokensOf({ theme: 'homesm', accent: '#19764a', mode: 'dark' }, true), {});
  assert.deepEqual(look.known({ theme: 'of_tomorrow', accent: 'red', mode: 'dim' }), {});
  assert.deepEqual(look.known({ theme: 'ocean', accent: '#123abc', mode: 'light' }), { theme: 'ocean', accent: '#123abc', mode: 'light' });
  // The themes a look may name are the ones there are colours for.
  for (const theme of Object.keys(colours.THEMES)) assert.deepEqual(look.known({ theme }), { theme });
});

test('each field of the look is the last layer’s that says it; a field taken back is said by the layers below again', () => {
  const below = { format: 2, look: { theme: 'ocean', mode: 'dark' } };
  assert.deepEqual(layers.mergeLook([below, { format: 2 }, { format: 2, look: { mode: 'light' } }]), { theme: 'ocean', mode: 'light' });
  const mine = layers.withLook({ format: 2 }, { accent: '#123abc' });
  assert.deepEqual(mine.look, { accent: '#123abc' });
  assert.equal('look' in layers.withLook(mine, { accent: undefined }), false);
  // A layout for a kind of screen that says no look has the rest's.
  assert.deepEqual(screen.asShown({ format: 2, look: { theme: 'rose' }, screens: { phone: { status_lines: false } } }, 'phone').look, { theme: 'rose' });
});

test('the page takes the look with its tokens, and the browser keeps both for the next first paint; HomeSM’s own leaves nothing', async () => {
  const { effect } = await import('@preact/signals');
  const off = effect(() => look.draw(look.look.value, look.dark.value));
  look.showLook({ theme: 'ocean', mode: 'dark' });
  await settle(60);
  assert.equal(root.dataset.mode, 'dark');
  assert.equal(root.style['--accent'], colours.tokensOf({ theme: 'ocean' }, true)['--accent']);
  const was = JSON.parse(kept.get('homesm.look'));
  assert.deepEqual(was.look, { theme: 'ocean', mode: 'dark' });
  assert.equal(was.tokens.light['--accent'], colours.tokensOf({ theme: 'ocean' }, false)['--accent']);
  // Another's look, while their screen is edited, shows and is not kept.
  look.showLook({ theme: 'rose' }, false);
  await settle(60);
  assert.equal(root.dataset.mode, 'light');
  assert.equal(root.style['--accent'], colours.tokensOf({ theme: 'rose' }, false)['--accent']);
  assert.deepEqual(JSON.parse(kept.get('homesm.look')).look, { theme: 'ocean', mode: 'dark' });
  look.showLook({});
  await settle(60);
  assert.equal(root.style['--accent'], undefined);
  assert.equal(kept.has('homesm.look'), false);
  off();
});

test('Settings › Look: a theme is saved at once as the person’s own, and made everyone’s it is the home’s', async () => {
  const { LookSection } = await load('/src/home/Look.tsx');
  const at = await draw(h(LookSection, {}));
  const button = (name) => at.all((n) => n.localName === 'button' && (n.textContent === name || n.attributes['aria-label'] === name))[0];
  assert.equal(button('Use this look for everyone'), undefined, 'nothing to hand on yet');
  button('Violet').click();
  await settle();
  assert.deepEqual(person.look, { theme: 'violet' });
  button('Dark').click();
  await settle();
  assert.deepEqual(person.look, { theme: 'violet', mode: 'dark' });
  button('Use this look for everyone').click();
  await settle();
  assert.deepEqual(home.look, { theme: 'violet', mode: 'dark' });
  assert.equal('look' in person, false, 'and the person follows the home');
  assert.deepEqual(look.look.value, { theme: 'violet', mode: 'dark' });
  render(null, at);
});

test('the picture behind the screen: the home screen’s for every page that says nothing, a page’s own, or none', () => {
  ops.setBackground(undefined, { picture: PICTURE, dim: 50 });
  assert.deepEqual(screen.background.value, { picture: PICTURE, dim: 50 });
  const below = { format: 2, background: { picture: PICTURE }, pages: [{ id: 'pg_1', name: 'Garden' }] };
  const own = { format: 2, background: null, pages: [{ id: 'pg_1', background: null }] };
  assert.equal(layers.last([below, own], 'background'), null, 'a person has none though the home has one');
  assert.equal(layers.mergePages([below])[0].background, undefined);
  assert.equal(layers.mergePages([below, own])[0].background, null);
  ops.setBackground(undefined, null);
  assert.equal(screen.background.value, null);
  assert.equal('background' in screen.mine.value, false, 'no picture where the layers below have none is nothing to keep');
});

test('back to the home’s screen the arrangement goes and the look stays; it is no difference of the arrangement', async () => {
  person = { format: 2, look: { theme: 'rose' }, background: { picture: PICTURE } };
  await screen.loadScreen();
  assert.equal(ops.differences(), 1, 'the picture is one, the look none');
  await screen.resetScreen();
  assert.deepEqual(person, { format: 2, look: { theme: 'rose' } });
  // What is handed to everyone holds the picture, and the home's look and not the person's.
  person = { format: 2, look: { theme: 'rose' }, background: { picture: PICTURE } };
  home = { format: 2, look: { theme: 'ocean' } };
  await screen.loadScreen();
  const all = ops.flatten();
  assert.deepEqual([all.look, all.background], [{ theme: 'ocean' }, { picture: PICTURE }]);
});

test('the page draws the picture with its cover, and marks itself while one is there', async () => {
  const { Backdrop, DIM } = await load('/src/home/Backdrop.tsx');
  person = { format: 2, background: { picture: PICTURE, blur: true } };
  await screen.loadScreen();
  const at = await draw(h(Backdrop, {}));
  const [behind] = at.all((n) => n.is('backdrop'));
  assert.ok(behind.is('is-blur'));
  assert.equal(behind.all((n) => n.localName === 'img')[0].attributes.src, `/api/v1/screen/pictures/${PICTURE}`);
  assert.equal(behind.all((n) => n.localName === 'span')[0].style.opacity, String(DIM / 100));
  assert.equal(root.dataset.backdrops, '1');
  render(h(Backdrop, { page: { id: 'pg_1', background: null } }), at);
  await settle();
  assert.equal(at.all((n) => n.is('backdrop')).length, 0, 'a page that wants none has none');
  assert.equal('backdrops' in root.dataset, false);
  render(null, at);
});
