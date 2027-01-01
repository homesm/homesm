// A row of tabs or tools that never scrolls sideways (src/kit/fit.tsx): which
// parts fit, the one a person is on always among them, "More" with the others
// in a menu by pointer and by keyboard; and where it stands: the first page's
// tabs and Automation's.
import assert from 'node:assert/strict';
import { after, before, beforeEach, test } from 'node:test';
import { h } from 'preact';
import { answers, done, draw, load, settle } from './harness.mjs';
import { layout } from './layout.mjs';

const page = layout();
let fit, system, screen, arrange, automation;
before(async () => {
  system = await load('/src/state/system.ts');
  system.session.value = { person: { id: 'u_eva', name: 'Eva' }, rights: { home: 'configure' } };
  fit = await load('/src/kit/fit.tsx');
  screen = await load('/src/home/screen.ts');
  arrange = await load('/src/home/Arrange.tsx');
  automation = await load('/src/pages/Automation.tsx');
});
after(done);
beforeEach(() => {
  page.room = 1000;
  location.pathname = '/';
});

/** What a person sees of a row: its parts, the button, the menu's lines. */
const seen = (at) => {
  const row = at.all((n) => n.is('fit'))[0];
  const parts = row.all((n) => n.is('fit-part'));
  const more = row.childNodes.find((n) => n.is?.('fit-more'));
  return {
    row,
    parts: parts.filter((n) => !n.is('is-out')).map((n) => n.textContent.trim()),
    out: parts.filter((n) => n.is('is-out')).map((n) => n.textContent.trim()),
    more: more && !more.is('is-out') ? more : undefined,
    lines: row.all((n) => (n.attributes.role ?? '').startsWith('menuitem')),
  };
};
const parts = (names, keep = {}, more = {}) => names.map((id) => ({ id, row: h('button', { type: 'button' }, id), more: [{ icon: 'home', text: id, ...more[id] }], keep: keep[id] }));
const row = async (list, props) => {
  const at = await draw(h(fit.FitRow, { parts: list, button: 'chip', ...props }));
  return { at, see: () => seen(at) };
};

test('everything stands in the row where it fits, else the first that do with room for "More"', () => {
  const w = (list, keep = {}) => list.map((x, i) => ({ w: x, keep: keep[i] }));
  assert.deepEqual(fit.fitting(216, 8, 60, w([100, 108])), [true, true]);
  assert.deepEqual(fit.fitting(215, 8, 60, w([100, 108])), [true, false]);
  // The order holds: a short one never overtakes a long one.
  assert.deepEqual(fit.fitting(300, 8, 60, w([100, 200, 30, 30])), [true, false, false, false]);
  // The one a person is on always shows, wherever it stands, and takes its room first.
  assert.deepEqual(fit.fitting(300, 8, 60, w([100, 100, 100, 100], { 3: 2 })), [true, false, false, true]);
  assert.deepEqual(fit.fitting(120, 8, 60, w([100, 100, 100], { 2: 2 })), [false, false, true]);
  // Those with 1 come before the others, each where it fits.
  assert.deepEqual(fit.fitting(330, 8, 60, w([80, 80, 80, 40, 90], { 0: 2, 3: 1, 4: 1 })), [true, false, false, true, true]);
});

test('no row shows more than its width at any width, and the tab one is on is among those shown', () => {
  const widths = [83, 121, 95, 88, 97, 90, 140];
  for (let room = 150; room < 900; room += 7)
    for (let on = 0; on < widths.length; on++) {
      const shown = fit.fitting(room, 8, 78, widths.map((w, i) => ({ w, keep: i === on ? 2 : undefined })));
      const all = shown.every(Boolean);
      const used = widths.reduce((x, w, i) => x + (shown[i] ? w + 8 : 0), all ? -8 : 78);
      assert.ok(shown[on], `${on} at ${room}`);
      assert.ok(used <= room || shown.filter(Boolean).length === 1, `${used} in ${room}`);
    }
});

test('the row follows its width: with less room more goes behind "More", with more it comes back', async () => {
  page.room = 1000;
  const r = await row(parts(['Home', 'My morning', 'Evening', 'Garden'], { Home: 2 }));
  assert.deepEqual(r.see().parts, ['Home', 'My morning', 'Evening', 'Garden']);
  assert.equal(r.see().more, undefined);
  await page.resize(300);
  assert.deepEqual(r.see().parts, ['Home', 'My morning']);
  assert.ok(r.see().more);
  await page.resize(1000);
  assert.deepEqual(r.see().parts, ['Home', 'My morning', 'Evening', 'Garden']);
  assert.equal(r.see().more, undefined);
});

test('"More" by keyboard: the first line has the focus, the arrows go round, Escape closes and gives the focus back', async () => {
  page.room = 200;
  const did = [];
  const r = await row(parts(['Home', 'One', 'Two', 'Three'], { Home: 2 }, { Two: { run: () => did.push('Two') }, Three: { run: () => did.push('Three') } }));
  const more = r.see().more;
  assert.equal(more.attributes['aria-haspopup'], 'menu');
  assert.equal(more.attributes['aria-expanded'], 'false');
  more.focus();
  more.click();
  await settle(150);
  let lines = r.see().lines;
  assert.deepEqual(lines.map((n) => n.textContent), r.see().out);
  assert.equal(more.attributes['aria-expanded'], 'true');
  assert.equal(document.activeElement, lines[0]);
  const key = (name) => document.activeElement.fire('keydown', { key: name });
  key('ArrowDown');
  assert.equal(document.activeElement, lines[1]);
  key('End');
  assert.equal(document.activeElement, lines.at(-1));
  key('ArrowDown');
  assert.equal(document.activeElement, lines[0]);
  key('ArrowUp');
  assert.equal(document.activeElement, lines.at(-1));
  key('Home');
  assert.equal(document.activeElement, lines[0]);
  key('Escape');
  await settle();
  assert.equal(r.see().lines.length, 0);
  assert.equal(document.activeElement, more);
  // The arrow down opens it too, and a line pressed does what it says and closes.
  more.fire('keydown', { key: 'ArrowDown' });
  await settle(150);
  lines = r.see().lines;
  lines.find((n) => n.textContent === 'Three').click();
  await settle();
  assert.deepEqual(did, ['Three']);
  assert.equal(r.see().lines.length, 0);
});

test('a line that stays keeps the menu open, one that is disabled does nothing, and what is on says so', async () => {
  page.room = 200;
  let n = 0;
  const r = await row(parts(['Home', 'Undo', 'Redo', 'Select'], { Home: 2 }, { Undo: { run: () => n++, stay: true }, Redo: { run: () => (n += 100), disabled: true }, Select: { on: true, run: () => undefined } }));
  r.see().more.click();
  await settle(150);
  const line = (x) => r.see().lines.find((l) => l.textContent === x);
  line('Undo').click();
  line('Undo').click();
  line('Redo').click();
  await settle();
  assert.equal(n, 2);
  assert.equal(line('Redo').attributes['aria-disabled'], 'true');
  assert.equal(line('Select').attributes.role, 'menuitemcheckbox');
  assert.equal(line('Select').attributes['aria-checked'], 'true');
});

/** Pages of one's own, as the screen has them. */
const PAGES = [
  { id: 'pg_1', name: 'My morning', cards: [] },
  { id: 'pg_2', name: 'Evening', cards: [] },
  { id: 'pg_3', name: 'Energy', cards: [] },
  { id: 'pg_4', name: 'Garden', cards: [] },
];
test('the first page’s tabs: the page one is on shows on a phone, the others lead from the menu', async () => {
  answers(() => ({ screen: { format: 1 }, own: false, layers: [{ screen: { format: 1, pages: PAGES } }] }));
  await screen.loadScreen();
  page.room = 328;
  const at = await draw(h(arrange.PageTabs, { current: 'pg_4' }));
  const s = seen(at);
  assert.deepEqual(s.parts, ['Home', 'Garden']);
  assert.equal(at.all((n) => n.localName === 'a' && n.attributes['aria-current'] === 'page')[0].textContent.trim(), 'Garden');
  s.more.click();
  await settle(150);
  assert.deepEqual(seen(at).lines.map((n) => [n.textContent, n.attributes.href ?? n.href]), [['My morning', '/page/pg_1'], ['Evening', '/page/pg_2'], ['Energy', '/page/pg_3']]);
});

test('Automation’s tabs: a tablist of tabs with "More" beside it, saying how many there are', async () => {
  answers((_, path) => (path.startsWith('/automation') ? [] : {}));
  page.room = 328;
  const at = await draw(h(automation.AutomationPage, { params: { type: 'recipes' } }));
  const list = at.all((n) => n.attributes.role === 'tablist')[0];
  const tabs = list.all((n) => n.attributes.role === 'tab');
  assert.deepEqual(tabs.map((n) => n.attributes['aria-posinset']), ['1', '2', '3', '4', '5']);
  assert.ok(tabs.every((n) => n.attributes['aria-setsize'] === '5'));
  assert.ok(seen(at).parts.includes('Recipes'));
  assert.ok(seen(at).more);
  assert.ok(!list.contains(seen(at).more));
});
