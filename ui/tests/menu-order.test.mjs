// Each person's menu in their own order, per kind of screen, and what
// administrators leave out (A46; docs/development/ui.md, "Look" and
// Settings › Menu; docs/contracts/api.md, "Menus and presets"): the order
// rule, the kind of screen by the browser's width and the menu it shows, the
// shell's items, the phone's bar with and without an order of the person's
// and More with every other item, Settings › Menu's list with the reasons
// for what is left out and what each change sends, the focus and what is
// said after a move, choices on their way while the core answers them and
// tells of them in any order, the administrators' "Who sees what", and
// German's du. The browser's width is this test's own (matchMedia).
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { after, afterEach, before, beforeEach, test } from 'node:test';
import { h, render } from 'preact';
import { answers, done, draw, load, refused, requests, settle, sockets } from './harness.mjs';

// The browser's width, and its media queries as a browser answers them: only widths count here.
let width = 1280;
const queries = [];
globalThis.matchMedia = (media) => {
  const max = /max-width:\s*(\d+)px/.exec(media);
  const min = /min-width:\s*(\d+)px/.exec(media);
  const q = {
    media,
    listeners: [],
    get matches() {
      return (!!max || !!min) && (!max || width <= Number(max[1])) && (!min || width >= Number(min[1]));
    },
    addEventListener(_type, f) {
      this.listeners.push(f);
    },
    removeEventListener() {},
  };
  queries.push(q);
  return q;
};
/** The window made narrower or wider: each query whose answer changes says so, as a browser does. */
function resize(w) {
  const was = queries.map((q) => q.matches);
  width = w;
  queries.forEach((q, i) => q.matches !== was[i] && q.listeners.forEach((f) => f({ matches: q.matches, media: q.media })));
}
globalThis.requestAnimationFrame ??= (f) => setTimeout(f, 0);
globalThis.cancelAnimationFrame ??= (id) => clearTimeout(id);
globalThis.dispatchEvent ??= () => true;

let app, menu, system, bar, settings, dialog, live;
/** The element the page last put the focus on. */
let focused = null;
const ids = (items) => items.map((n) => n.id ?? app.navId(n));
const STANDARD = ['homes', 'home', 'lists', 'calendar', 'plan', 'places', 'automation', 'devices', 'notifications', 'chat', 'people', 'building', 'settings'];
const admin = { person: { id: 'u_amy', name: 'Amy' }, rights: { home: 'administer' } };
const member = { person: { id: 'u_paula', name: 'Paula' }, rights: { home: 'control' } };
const home = { name: 'Home', home: 'p_home', version: '0', setup_needed: false, safe_mode: false, time_zone: 'UTC' };
const MENU = { hidden: [], order: [], folded: false, more_options: false, technical: false, screens: {}, presets: [], left_out: [], not_shown: { menu: [], settings: [], home_screen: [] } };
const withMenu = (m) => (menu.menu.value = { ...MENU, ...m, not_shown: { ...MENU.not_shown, menu: (m.left_out ?? []).map((x) => x.id) } });
/** Everything an administrator may use in a household without chat, in the standard order. */
const ADMIN_ALL = ['home', 'lists', 'calendar', 'plan', 'places', 'automation', 'devices', 'notifications', 'people', 'settings'];

before(async () => {
  system = await load('/src/state/system.ts');
  menu = await load('/src/state/menu.ts');
  bar = await load('/src/shell/bar.ts');
  app = await load('/src/app.tsx');
  settings = await load('/src/pages/settings/Menu.tsx');
  dialog = await load('/src/kit/dialog.tsx');
  // The event connection, on a socket this test plays the core on, for the topic `menu`.
  live = await load('/src/state/live.ts');
  live.startEvents();
  sockets.at(-1).open();
  // The page's elements, as far as the list needs them: a grip or a Move button found by its row, to keep
  // the focus on it, and the element that has the focus.
  const proto = Object.getPrototypeOf(document.createElement('div'));
  proto.querySelector ??= function (sel) {
    const m = /^\[([\w-]+)="(.+)"\]$/.exec(sel);
    return this.all((n) => !!m && n.attributes[m[1]] === m[2])[0] ?? null;
  };
  proto.focus = function () {
    focused = this;
  };
  proto.querySelectorAll ??= function () {
    return this.all((n) => n.attributes['data-row'] !== undefined);
  };
});
// Each test's pages are taken down when it ends, so that a card of one never reads the core a later test
// plays (a page left drawn shows its administrators' cards again when a later test signs an administrator
// in, and reads that test's core), and the event connection stops with the file, so that its keep-alive
// no longer holds the file open. Only the page's timers for leaving a topic run on, at most 10 s, and send
// nothing.
afterEach(() => drawn.splice(0).forEach((at) => render(null, at)));
after(async () => {
  live.stopEvents();
  await done();
});
beforeEach(() => {
  focused = null;
  resize(1280);
  system.setSystem(home);
  system.session.value = admin;
  withMenu({});
  requests.length = 0;
});

test('the order: the items it names first, each other one right after the item before it in the standard order, unknown ids passed over', () => {
  assert.deepEqual(menu.inOrder(STANDARD, []), STANDARD, 'an empty order is the standard order');
  assert.deepEqual(menu.inOrder(STANDARD, undefined), STANDARD);
  assert.deepEqual(menu.inOrder(['a', 'b', 'c', 'd'], ['c', 'a']), ['c', 'd', 'a', 'b'], 'd after c, b after a');
  assert.deepEqual(menu.inOrder(['a', 'b', 'c'], ['c', 'b']), ['a', 'c', 'b'], 'first when it is first in the standard order');
  // A page added later stands after the one before it there.
  assert.deepEqual(menu.inOrder(['a', 'b', 'new', 'c'], ['c', 'b', 'a']), ['c', 'b', 'new', 'a']);
  assert.deepEqual(menu.inOrder(['a', 'b'], ['x', 'b', 'y', 'a']), ['b', 'a'], 'ids the page does not know are ignored');
  assert.deepEqual(menu.inOrder(['a', 'b'], ['b', 'b', 'a']), ['b', 'a'], 'each once');
  assert.deepEqual(menu.inOrder(['a', 'b', 'c'], ['zz']), ['a', 'b', 'c'], 'only unknown ids: the standard order');
  assert.deepEqual(menu.inOrder([], ['a']), []);
});

test('the kind of screen follows the width as it changes: a phone below 600 px, a tablet below 1,024 px, a computer from there', () => {
  const seen = [];
  for (const w of [1280, 1024, 1023, 800, 600, 599, 360, 1500]) {
    resize(w);
    seen.push(menu.screenKind.value);
  }
  assert.deepEqual(seen, ['desktop', 'desktop', 'tablet', 'tablet', 'tablet', 'phone', 'phone', 'desktop']);
});

test("a kind shows its own menu when the person gave it one, else every screen's", () => {
  withMenu({ hidden: ['plan'], order: ['lists', 'home'], screens: { phone: { hidden: ['calendar'], order: ['settings', 'home'] } } });
  assert.deepEqual(menu.menuOf('phone'), { hidden: ['calendar'], order: ['settings', 'home'] });
  assert.equal(menu.menuOf('tablet'), menu.menu.value);
  assert.equal(menu.menuOf('desktop'), menu.menu.value);
  menu.menu.value = null;
  assert.equal(menu.menuOf('phone'), null);
});

test("the shell draws this screen's menu, in its order, without what it hides or administrators leave out; Settings always", () => {
  assert.deepEqual(ids(app.navShown()), ADMIN_ALL, 'no order of theirs: the standard order');
  withMenu({ hidden: ['plan', 'settings'], order: ['settings', 'people', 'home'], screens: { phone: { hidden: ['calendar'], order: ['lists', 'home'] } }, left_out: [{ id: 'places', by: 'everyone' }] });
  // A computer and a tablet: every screen's menu.
  assert.deepEqual(ids(app.navShown()), ['settings', 'people', 'home', 'lists', 'calendar', 'automation', 'devices', 'notifications']);
  resize(800);
  assert.deepEqual(ids(app.navShown()), ['settings', 'people', 'home', 'lists', 'calendar', 'automation', 'devices', 'notifications']);
  // A phone: its own, and what administrators leave out stays out there too. The order names two
  // items: each other one follows the one before it in the standard order, so Home, which comes
  // first there, ends up after the chain that follows Lists.
  resize(400);
  assert.deepEqual(ids(app.navShown()), ['lists', 'plan', 'automation', 'devices', 'notifications', 'people', 'settings', 'home']);
  // Without a menu (not read yet), everything in the standard order.
  menu.menu.value = null;
  assert.deepEqual(ids(app.navShown()), ADMIN_ALL);
});

test("the phone's bar with no order of the person's: four by their rights, in the menu's order, and More with every other item", () => {
  resize(400);
  const { bar: on, more } = app.phoneBar(app.navShown());
  assert.deepEqual(ids(on), ['home', 'lists', 'automation', 'notifications']);
  assert.deepEqual(ids(more), ['calendar', 'plan', 'places', 'devices', 'people', 'settings']);
  // The phone's own menu with no order of its own is no order, whatever every screen's is.
  withMenu({ order: ['settings', 'people'], screens: { phone: { hidden: [], order: [] } } });
  assert.deepEqual(ids(app.phoneBar(app.navShown()).bar), ['home', 'lists', 'automation', 'notifications']);
  // One who may not configure the home: Home, Lists, Calendar and Notifications.
  system.session.value = member;
  withMenu({});
  assert.deepEqual(ids(app.phoneBar(app.navShown()).bar), ['home', 'lists', 'calendar', 'notifications']);
});

test("the phone's bar with an order of the person's: the first four in it, More with every other one in the menu's order", () => {
  resize(400);
  withMenu({ screens: { phone: { hidden: [], order: ['people', 'settings', 'devices', 'home'] } } });
  let { bar: on, more } = app.phoneBar(app.navShown());
  // Notifications follows Devices, as in the standard order.
  assert.deepEqual(ids(on), ['people', 'settings', 'devices', 'notifications']);
  assert.deepEqual(ids(more), ['home', 'lists', 'calendar', 'plan', 'places', 'automation']);
  // Every screen's order while the phone has no menu of its own.
  withMenu({ order: ['places', 'plan'] });
  ({ bar: on, more } = app.phoneBar(app.navShown()));
  assert.deepEqual(ids(on), ['home', 'lists', 'calendar', 'places']);
  assert.deepEqual([...ids(on), ...ids(more)].sort(), [...ADMIN_ALL].sort(), 'every item is on the bar or under More');
  assert.deepEqual(ids(more), ['automation', 'devices', 'notifications', 'people', 'settings', 'plan']);
});

test('five items or fewer are all on the bar, whichever they are, and nothing is under More', () => {
  resize(400);
  withMenu({ hidden: ['lists', 'calendar', 'plan', 'automation', 'devices', 'notifications'] });
  const { bar: on, more } = app.phoneBar(app.navShown());
  assert.deepEqual(ids(on), ['home', 'places', 'people', 'settings'], 'places and people too, which are no longer out of reach');
  assert.deepEqual(more, []);
  // The rule itself, with items of any kind.
  const five = ['home', 'people', 'places', 'building', 'settings'].map((id) => ({ id }));
  assert.deepEqual(ids(bar.phoneBar(five, true).bar), ['home', 'people', 'places', 'building', 'settings']);
  assert.deepEqual(ids(bar.phoneBar(five, false, true).more), []);
  const six = [...five, { id: 'lists' }];
  assert.deepEqual(ids(bar.phoneBar(six, false, true).bar), ['home', 'people', 'places', 'building']);
  assert.deepEqual(ids(bar.phoneBar(six, false, true).more), ['settings', 'lists']);
  assert.deepEqual(ids(bar.phoneBar(six, false).bar), ['home', 'people', 'places', 'lists'], 'by rights: Home and Lists first, then the next in the menu\'s order');
});

// ---------------------------------------------------------------- Settings › Menu

/** The pages drawn by the test that runs, taken down when it ends. */
const drawn = [];
const section = async () => {
  const at = await draw(h('div', null, h(settings.MenuSection, { sections: [] }), h(dialog.ConfirmHost, {})));
  drawn.push(at);
  return at;
};
const buttons = (page, label) => page.all((n) => n.localName === 'button' && n.textContent.trim() === label);
const labelled = (page, label) => page.all((n) => n.attributes['aria-label'] === label)[0];
const open = (page) => page.all((n) => n.localName === 'dialog' && n.open)[0];
const rowsOf = (page) => page.all((n) => n.localName === 'li' && n.is('menu-row'));
const rowNames = (page) => rowsOf(page).map((li) => li.all((n) => n.is('menu-item-label'))[0].textContent);
const switchOf = (li) => li.all((n) => n.attributes.role === 'switch')[0];
const isOn = (sw) => sw.attributes['aria-checked'] === 'true';
const off = (n) => n.attributes.disabled !== undefined && n.attributes.disabled !== false && n.attributes.disabled !== 'false';
const puts = () => requests.filter((r) => r.method === 'PUT').map((r) => [r.path, r.body]);
/** The core answers a PUT /menu with the menu as asked, and keeps it; an administrator's cards read a home with no settings of theirs. */
function core() {
  answers((method, path, body) => {
    if (path === '/people' || path === '/people/groups' || path === '/menu/presets') return [];
    if (path === '/menu/everyone') return { hidden: [] };
    if (method === 'PUT' && path === '/menu') {
      const m = structuredClone(menu.menu.peek());
      const { screens, ...rest } = body;
      Object.assign(m, rest);
      for (const [k, v] of Object.entries(screens ?? {})) {
        if (v === null) delete m.screens[k];
        else m.screens[k] = { hidden: v.hidden ?? m.screens[k]?.hidden ?? m.hidden, order: v.order ?? m.screens[k]?.order ?? m.order };
      }
      return m;
    }
    return {};
  });
}

test('Your menu: the items they may use in their order, with a switch each; those administrators leave out after them, off, each with why', async () => {
  core();
  withMenu({
    hidden: ['calendar'],
    order: ['lists', 'home', 'calendar', 'plan', 'places', 'automation', 'devices', 'notifications', 'people', 'settings'],
    presets: [{ id: 'mp_simple', name: 'Simple', menu: ['plan'], settings: [] }],
    left_out: [
      { id: 'people', by: 'person' },
      { id: 'plan', by: 'preset', preset: 'mp_simple' },
      { id: 'places', by: 'everyone' },
    ],
  });
  const page = await section();
  assert.deepEqual(rowNames(page), ['Lists', 'Home', 'Calendar', 'Automation', 'Devices', 'Notifications', 'Settings', 'Plan', 'Rooms', 'People']);
  const rows = rowsOf(page);
  assert.deepEqual(rows.map((li) => isOn(switchOf(li))), [true, true, false, true, true, true, true, false, false, false]);
  // Settings: on, and its switch cannot be turned off.
  assert.ok(off(switchOf(rows[6])));
  // What is left out: off, not movable, with the reason.
  const out = rows.slice(7);
  assert.ok(out.every((li) => li.is('is-out') && off(switchOf(li)) && !li.all((n) => n.is('menu-grip')).length));
  assert.deepEqual(
    out.map((li) => li.all((n) => n.is('small'))[0].textContent),
    ['Hidden by Simple', 'Hidden for everyone', 'Hidden for you by an administrator'],
  );
  // A switch sends the list it changes and nothing else.
  switchOf(rows[2]).click();
  await settle();
  assert.deepEqual(puts(), [['/menu', { hidden: [] }]]);
});

test('moving a row (Move down, the arrow keys on its grip) sends the whole order, and Standard order an empty one', async () => {
  core();
  withMenu({});
  const page = await section();
  assert.deepEqual(rowNames(page), ['Home', 'Lists', 'Calendar', 'Plan', 'Rooms', 'Automation', 'Devices', 'Notifications', 'People', 'Settings']);
  assert.ok(off(labelled(page, 'Move Home up')), 'the first cannot go up');
  assert.ok(off(labelled(page, 'Move Settings down')), 'the last cannot go down');
  assert.equal(buttons(page, 'Standard order').length, 0, 'already the standard order');
  labelled(page, 'Move Home down').click();
  await settle();
  // Items not listed (Homes, Energy, Chat, Building) keep their places in it.
  assert.deepEqual(puts(), [['/menu', { order: ['homes', 'lists', 'home', 'calendar', 'plan', 'energy', 'places', 'automation', 'devices', 'notifications', 'chat', 'people', 'building', 'settings'] }]]);
  assert.deepEqual(rowNames(page).slice(0, 3), ['Lists', 'Home', 'Calendar']);
  requests.length = 0;
  labelled(page, 'Move Settings (arrow keys up and down)').fire('keydown', { key: 'Home' });
  await settle();
  assert.deepEqual(puts()[0][1].order.slice(0, 3), ['homes', 'settings', 'lists']);
  assert.equal(rowNames(page)[0], 'Settings');
  requests.length = 0;
  labelled(page, 'Move Settings (arrow keys up and down)').fire('keydown', { key: 'ArrowDown' });
  await settle();
  assert.deepEqual(rowNames(page).slice(0, 2), ['Lists', 'Settings']);
  requests.length = 0;
  buttons(page, 'Standard order')[0].click();
  await settle();
  assert.deepEqual(puts(), [['/menu', { order: [] }]]);
  assert.equal(rowNames(page)[0], 'Home');
});

test('Move up and Move down keep the focus on the moved row, on its other button where it reached an end, and every move says where the row is now', async () => {
  core();
  withMenu({});
  const page = await section();
  const status = () => page.all((n) => n.attributes.role === 'status' && n.is('visually-hidden'))[0].textContent;
  assert.equal(status(), '', 'nothing said before a move');
  labelled(page, 'Move Home down').click();
  await settle();
  assert.equal(focused, labelled(page, 'Move Home down'), 'the same button');
  assert.equal(status(), 'Home: place 2 of 10');
  // Back at the top, Move up turns off: the focus goes to Move down.
  labelled(page, 'Move Home up').click();
  await settle();
  assert.ok(off(labelled(page, 'Move Home up')));
  assert.equal(focused, labelled(page, 'Move Home down'));
  assert.equal(status(), 'Home: place 1 of 10');
  // At the bottom, Move down turns off: the focus goes to Move up.
  labelled(page, 'Move People down').click();
  await settle();
  assert.equal(focused, labelled(page, 'Move People up'));
  assert.equal(status(), 'People: place 10 of 10');
  // A key on the grip keeps the focus on the grip, and says it too.
  const grip = labelled(page, 'Move Settings (arrow keys up and down)');
  grip.fire('keydown', { key: 'Home' });
  await settle();
  assert.equal(focused, grip);
  assert.equal(status(), 'Settings: place 1 of 10');
});

test('Menu for: this screen marked; a kind without a menu of its own gets a copy of every screen\'s, and goes back after a confirmation', async () => {
  core();
  resize(400);
  withMenu({ hidden: ['calendar'] });
  const page = await section();
  const kinds = page.all((n) => n.attributes.role === 'radio').map((b) => b.textContent);
  assert.deepEqual(kinds.slice(2), ['Every screen', 'Computer', 'Tablet', 'Phone (this screen)']);
  assert.equal(page.all((n) => n.attributes.role === 'radio' && n.attributes['aria-checked'] === 'true')[1].textContent, 'Every screen', 'it opens on Every screen');
  buttons(page, 'Phone (this screen)')[0].click();
  await settle();
  assert.match(page.textContent, /Phones show the menu of every screen\./);
  buttons(page, 'Give phones their own menu')[0].click();
  await settle();
  assert.deepEqual(puts(), [['/menu', { screens: { phone: {} } }]]);
  assert.deepEqual(menu.menu.value.screens.phone, { hidden: ['calendar'], order: [] });
  assert.doesNotMatch(page.textContent, /Phones show the menu of every screen/);
  // Its own list: a switch sends only the phone's list.
  requests.length = 0;
  switchOf(rowsOf(page).find((li) => li.textContent.includes('Lists'))).click();
  await settle();
  assert.deepEqual(puts(), [['/menu', { screens: { phone: { hidden: ['calendar', 'lists'] } } }]]);
  assert.deepEqual(menu.menu.value.hidden, ['calendar'], "every screen's stays as it was");
  // Back to every screen's menu, once confirmed.
  requests.length = 0;
  buttons(page, 'Show the menu of every screen here')[0].click();
  await settle();
  assert.match(open(page).textContent, /Show the menu of every screen on phones\?/);
  buttons(open(page), 'Show it')[0].click();
  await settle();
  assert.deepEqual(puts(), [['/menu', { screens: { phone: null } }]]);
  assert.equal(menu.menu.value.screens.phone, undefined);
});

test('for the phone, "Under More" after the fourth item shown when more than five show and the order is theirs', async () => {
  core();
  withMenu({ screens: { phone: { hidden: ['lists'], order: ['settings', 'home', 'lists', 'people', 'plan', 'calendar', 'places', 'automation', 'devices', 'notifications'] } } });
  const page = await section();
  buttons(page, 'Phone')[0].click();
  await settle();
  const list = page.all((n) => n.localName === 'ul' && n.is('menu-order'))[0];
  const lines = list.childNodes.map((li) => (li.is('menu-under-more') ? '—' : li.all((n) => n.is('menu-item-label'))[0].textContent));
  // Lists is hidden there, so the fourth shown is Plan.
  assert.deepEqual(lines.slice(0, 7), ['Settings', 'Home', 'Lists', 'People', 'Plan', '—', 'Calendar']);
  // Not on Every screen.
  buttons(page, 'Every screen')[0].click();
  await settle();
  assert.equal(page.all((n) => n.is('menu-under-more')).length, 0);
  // With no order of theirs, the bar goes by rights: said in a sentence, not a line.
  withMenu({});
  buttons(page, 'Phone')[0].click();
  await settle();
  assert.equal(page.all((n) => n.is('menu-under-more')).length, 0);
  assert.match(page.textContent, /Until you change the order, a phone's bar holds four places chosen by what you may do/);
});

test('"The menu starts" and technical details each send only their own field', async () => {
  core();
  withMenu({ hidden: ['plan'], order: ['lists'] });
  const page = await section();
  buttons(page, 'Folded')[0].click();
  await settle();
  const technical = page.all((n) => n.is('switch-row') && n.textContent.includes('Show technical details'))[0];
  switchOf(technical).click();
  await settle();
  assert.deepEqual(puts(), [
    ['/menu', { folded: true }],
    ['/menu', { technical: true }],
  ]);
  assert.equal(menu.menu.value.folded, true);
  assert.deepEqual(menu.menu.value.order, ['lists'], 'the rest stays as it was');
});

// ---------------------------------------------------------------- choices on their way

/** The core answering each PUT /menu when the test says, in any order: `later[i](answer)` for the i-th sent. */
function slowCore() {
  const later = [];
  answers((method, path) => {
    if (method === 'PUT' && path === '/menu') return new Promise((r) => later.push(r));
    if (path === '/session') return admin;
    if (path === '/people' || path === '/people/groups' || path === '/menu/presets') return [];
    if (path === '/menu/everyone') return { hidden: [] };
    return {};
  });
  return later;
}
/** The menu as the core keeps it after these changes of the one the test began with. */
const kept = (m) => ({ ...MENU, ...m, not_shown: MENU.not_shown });

test("two choices refused one after the other: the menu shows what the core kept, not the first of them", async () => {
  withMenu({});
  let later = slowCore();
  const first = menu.setOwnMenu({ hidden: ['lists'] }).catch((e) => e);
  const second = menu.setOwnMenu({ hidden: ['lists', 'plan'] }).catch((e) => e);
  await settle(20);
  assert.deepEqual(menu.menu.value.hidden, ['lists', 'plan'], 'shown at once');
  later[0](refused(503, 'unavailable'));
  assert.equal((await first).status, 503);
  assert.deepEqual(menu.menu.value.hidden, ['lists', 'plan'], 'the one still on its way stays shown');
  later[1](refused(503, 'unavailable'));
  assert.equal((await second).status, 503);
  assert.deepEqual(menu.menu.value.hidden, [], 'what the core kept');
  // The first refused, the second kept: the second's answer, and nothing of the first.
  later = slowCore();
  const third = menu.setOwnMenu({ folded: true }).catch((e) => e);
  const fourth = menu.setOwnMenu({ hidden: ['calendar'] });
  await settle(20);
  later[0](refused(503, 'unavailable'));
  await third;
  assert.deepEqual([menu.menu.value.folded, menu.menu.value.hidden], [false, ['calendar']], 'the refused one taken back, the other still shown');
  later[1](kept({ hidden: ['calendar'] }));
  await fourth;
  assert.deepEqual([menu.menu.value.folded, menu.menu.value.hidden], [false, ['calendar']]);
});

test("an answer that comes after a later choice's is passed over", async () => {
  withMenu({});
  const later = slowCore();
  const first = menu.setOwnMenu({ order: ['lists'] });
  const second = menu.setOwnMenu({ order: ['plan'] });
  await settle(20);
  later[1](kept({ order: ['plan'] }));
  await second;
  later[0](kept({ order: ['lists'] }));
  await first;
  assert.deepEqual(menu.menu.value.order, ['plan']);
});

test('the topic of one move while the next is on its way leaves the next on screen, and the move after starts from it', async () => {
  withMenu({});
  const later = slowCore();
  const page = await section();
  labelled(page, 'Move Home down').click();
  await settle(20);
  labelled(page, 'Move Home down').click();
  await settle(20);
  const [one, two] = puts().map(([, b]) => b.order);
  assert.deepEqual(rowNames(page).slice(0, 4), ['Lists', 'Calendar', 'Home', 'Plan']);
  // The core says the first on the topic before it answers it.
  sockets.at(-1).say({ type: 'changed', topic: 'menu', data: kept({ order: one }) });
  await settle(20);
  assert.deepEqual(rowNames(page).slice(0, 4), ['Lists', 'Calendar', 'Home', 'Plan'], 'the second move stays');
  labelled(page, 'Move Home down').click();
  await settle(20);
  const three = puts()[2][1].order;
  // Energy, which the list does not show, goes along with Plan before it.
  assert.deepEqual(three.slice(0, 6), ['homes', 'lists', 'calendar', 'plan', 'energy', 'home'], 'from where the second move put it');
  // The answers, and the topics of the next two, as the core sends them.
  later[0](kept({ order: one }));
  later[1](kept({ order: two }));
  sockets.at(-1).say({ type: 'changed', topic: 'menu', data: kept({ order: two }) });
  await settle(20);
  assert.deepEqual(rowNames(page).slice(0, 4), ['Lists', 'Calendar', 'Plan', 'Home'], 'the third still shown');
  later[2](kept({ order: three }));
  sockets.at(-1).say({ type: 'changed', topic: 'menu', data: kept({ order: three }) });
  await settle();
  assert.deepEqual(rowNames(page).slice(0, 4), ['Lists', 'Calendar', 'Plan', 'Home']);
  assert.deepEqual(menu.menu.value.order, three);
});

test("a choice for a kind of screen is shown as the core keeps it: a copy of every screen's for a kind without one, as the choice leaves it", () => {
  const m = kept({ hidden: ['plan'], order: ['lists'], screens: { tablet: { hidden: ['devices'], order: [] } } });
  assert.deepEqual(menu.withChoice(m, { hidden: ['calendar'], screens: { phone: {} } }).screens.phone, { hidden: ['calendar'], order: ['lists'] });
  assert.deepEqual(menu.withChoice(m, { screens: { phone: { order: ['home'] }, tablet: { order: ['people'] } } }).screens, { phone: { hidden: ['plan'], order: ['home'] }, tablet: { hidden: ['devices'], order: ['people'] } });
  assert.deepEqual(menu.withChoice(m, { screens: { tablet: null } }).screens, {});
  assert.deepEqual(m.screens, { tablet: { hidden: ['devices'], order: [] } }, 'the menu it starts from stays as it was');
});

// ---------------------------------------------------------------- Who sees what

test("Who sees what: everyone's switches, and one person's with where each comes from; a change back to what everyone's setting and the presets give leaves both lists", async () => {
  const paula = { person: 'u_paula', shown: ['automation'], hidden: ['people'], left_out: [{ id: 'people', by: 'person' }, { id: 'plan', by: 'preset', preset: 'mp_simple' }, { id: 'devices', by: 'preset', preset: 'mp_simple' }, { id: 'places', by: 'everyone' }] };
  const everyone = { hidden: ['automation', 'places'] };
  answers((method, path, body) => {
    // Each change answered with the settings as they were, so that each step below starts from them.
    if (path === '/menu/everyone') return everyone;
    if (path === '/menu/people/u_paula') return paula;
    if (path === '/menu/presets') return [{ id: 'mp_simple', name: 'Simple', menu: ['plan', 'devices'], settings: [], home_screen: [], groups: ['g_guests'], people: [] }];
    if (path === '/people') return [{ id: 'u_amy', name: 'Amy' }, { id: 'u_paula', name: 'Paula', groups: ['g_guests'] }];
    if (path === '/people/groups') return [{ id: 'g_guests', name: 'Guests', rights: {}, role: 'guest', people: ['u_paula'] }];
    return {};
  });
  withMenu({});
  // The people and groups as the core gives them, read anew.
  system.people.value = null;
  (await load('/src/people/groups.ts')).groups.value = null;
  const page = await section();
  await settle();
  const card = page.all((n) => n.is('card') && n.textContent.startsWith('Who sees what'))[0];
  assert.ok(card, 'the card is there for an administrator');
  const rowOf = (name) => card.all((n) => n.is('switch-row') && n.all((x) => x.is('menu-item-label'))[0]?.textContent === name)[0];
  const state = (name) => isOn(switchOf(rowOf(name)));
  assert.match(card.textContent, /Off leaves it out of everyone's menu, administrators too/);
  assert.deepEqual(['Home', 'Automation', 'Rooms', 'Settings'].map(state), [true, false, false, true]);
  assert.ok(off(switchOf(rowOf('Settings'))));
  switchOf(rowOf('Lists')).click();
  await settle();
  assert.deepEqual(puts(), [['/menu/everyone', { hidden: ['automation', 'places', 'lists'] }]]);
  // One person.
  card.all((n) => n.localName === 'select')[0].fire('change', { target: { value: 'u_paula' } });
  await settle();
  const hint = (name) => rowOf(name).all((n) => n.is('switch-row-hint'))[0]?.textContent;
  assert.deepEqual(['Automation', 'People', 'Plan', 'Rooms', 'Home'].map(hint), ['Turned on for Paula', 'Turned off for Paula', 'Hidden by Simple', 'As for everyone', 'As for everyone']);
  assert.deepEqual(['Automation', 'People', 'Plan', 'Rooms', 'Home'].map(state), [true, false, false, false, true]);
  const set = async (name) => {
    requests.length = 0;
    switchOf(rowOf(name)).click();
    await settle();
    return puts()[0];
  };
  // Automation off: as everyone's setting gives it, so out of both lists.
  assert.deepEqual(await set('Automation'), ['/menu/people/u_paula', { shown: [], hidden: ['people'] }]);
  // Plan on: the preset hides it, so it is turned on for her.
  assert.deepEqual(await set('Plan'), ['/menu/people/u_paula', { shown: ['automation', 'plan'], hidden: ['people'] }]);
  // People on: nothing else hides it, so out of `hidden`.
  assert.deepEqual(await set('People'), ['/menu/people/u_paula', { shown: ['automation'], hidden: [] }]);
  // Home off: turned off for her.
  assert.deepEqual(await set('Home'), ['/menu/people/u_paula', { shown: ['automation'], hidden: ['people', 'home'] }]);
  requests.length = 0;
  buttons(card, "Back to everyone's settings")[0].click();
  await settle();
  assert.deepEqual(puts(), [['/menu/people/u_paula', { shown: [], hidden: [] }]]);
});

test("Who sees what: a change's answer that comes after another person was picked is not shown for them", async () => {
  const paula = { person: 'u_paula', shown: [], hidden: [], left_out: [] };
  const amy = { person: 'u_amy', shown: [], hidden: [], left_out: [] };
  let answerPetra;
  answers((method, path) => {
    if (path === '/menu/everyone') return { hidden: [] };
    if (path === '/menu/presets' || path === '/people/groups') return [];
    if (path === '/people') return [{ id: 'u_amy', name: 'Amy' }, { id: 'u_paula', name: 'Paula' }];
    if (path === '/menu/people/u_paula') return method === 'PUT' ? new Promise((r) => (answerPetra = r)) : paula;
    if (path === '/menu/people/u_amy') return amy;
    return {};
  });
  withMenu({});
  system.people.value = null;
  (await load('/src/people/groups.ts')).groups.value = null;
  const page = await section();
  await settle();
  const card = page.all((n) => n.is('card') && n.textContent.startsWith('Who sees what'))[0];
  const pick = (id) => card.all((n) => n.localName === 'select')[0].fire('change', { target: { value: id } });
  const rowOf = (name) => card.all((n) => n.is('switch-row') && n.all((x) => x.is('menu-item-label'))[0]?.textContent === name)[0];
  pick('u_paula');
  await settle();
  // Home off for Paula, and Amy picked while it is on its way.
  switchOf(rowOf('Home')).click();
  await settle(20);
  pick('u_amy');
  await settle();
  answerPetra({ ...paula, hidden: ['home'], left_out: [{ id: 'home', by: 'person' }] });
  await settle();
  assert.ok(isOn(switchOf(rowOf('Home'))), "Amy's, not Paula's");
  assert.equal(rowOf('Home').all((n) => n.is('switch-row-hint'))[0].textContent, 'As for everyone');
  requests.length = 0;
  switchOf(rowOf('Lists')).click();
  await settle();
  assert.deepEqual(puts(), [['/menu/people/u_amy', { shown: [], hidden: ['lists'] }]]);
});

test("Who sees what lists the items this home can have, for everyone and for a person, by the home alone: never the administrator's own session or anyone's rights", async () => {
  const paula = { person: 'u_paula', shown: [], hidden: [], left_out: [] };
  answers((method, path) => {
    if (path === '/menu/everyone') return { hidden: [] };
    if (path === '/menu/presets' || path === '/people/groups') return [];
    if (path === '/people') return [{ id: 'u_amy', name: 'Amy' }, { id: 'u_paula', name: 'Paula', rights: { home: 'control' } }];
    if (path === '/menu/people/u_paula') return paula;
    return {};
  });
  withMenu({});
  /** The items the card lists, for everyone and then for Paula, who may not configure the home. */
  const listed = async () => {
    system.people.value = null;
    (await load('/src/people/groups.ts')).groups.value = null;
    const page = await section();
    await settle();
    const card = page.all((n) => n.is('card') && n.textContent.startsWith('Who sees what'))[0];
    const names = () => card.all((n) => n.is('switch-row')).map((r) => r.all((x) => x.is('menu-item-label'))[0].textContent);
    const everyone = names();
    card.all((n) => n.localName === 'select')[0].fire('change', { target: { value: 'u_paula' } });
    await settle();
    return [everyone, names()];
  };
  // A household without chat: Homes, as Multihome is each person's own switch, and Notifications;
  // no Chat, no Building; Rooms and Devices, which need the right to configure, for Paula too.
  const plain = ['Homes', 'Home', 'Lists', 'Calendar', 'Plan', 'Energy', 'Rooms', 'Automation', 'Devices', 'Notifications', 'People', 'Settings'];
  assert.deepEqual(await listed(), [plain, plain]);
  // Chat on in a building, for an administrator whose own session has no chat, no Multihome and no
  // installation right, so that their own menu has none of Homes, Chat and Building: the card still
  // lists them, and Notifications, which anyone without chat keeps.
  system.setSystem({ ...home, chat: true });
  system.session.value = { ...admin, use: 'building' };
  const all = ['Homes', 'Home', 'Lists', 'Calendar', 'Plan', 'Energy', 'Rooms', 'Automation', 'Devices', 'Notifications', 'Chat', 'People', 'Building', 'Settings'];
  assert.deepEqual(await listed(), [all, all]);
  // An administrator whose own session has all three lists the same.
  system.session.value = { ...admin, chat: true, multihome: true, use: 'building', installation: 'administer' };
  assert.deepEqual(await listed(), [all, all]);
  // The presets' dialog still offers every item.
  const page = await section();
  await settle();
  buttons(page, 'New preset')[0].click();
  await settle();
  const boxes = open(page).all((n) => n.is('menu-check')).map((l) => l.textContent.trim());
  assert.ok(['Homes', 'Notifications', 'Chat', 'Building'].every((x) => boxes.includes(x)));
});

test('Who sees what is for administrators only', async () => {
  system.session.value = member;
  answers(() => ({}));
  const page = await section();
  assert.equal(page.all((n) => n.is('card') && n.textContent.startsWith('Who sees what')).length, 0);
  assert.equal(requests.filter((r) => r.path.startsWith('/menu/everyone') || r.path.startsWith('/menu/people')).length, 0);
});

// ---------------------------------------------------------------- texts

test('German speaks to the person as du in every text, Settings › Menu and everywhere else', () => {
  const de = JSON.parse(readFileSync(new URL('../src/text/locales/de.json', import.meta.url), 'utf8'));
  // Each form of a plural is a text of its own.
  const said = (v) => (typeof v === 'string' ? v : Object.values(v).join('. '));
  // Sie and Ihr- that start a sentence are a preset's, a rule's or the tools' ("Sie blendet nur aus",
  // "Ihre Gruppen", "Sie auszublenden"); anywhere else, and after a verb, they speak to the person as Sie.
  const formal = /(?<![.:!?]\s|^)\b(Sie|Ihr\p{L}*|Ihnen)\b|\b\p{L}+en Sie\b/u;
  const left = Object.entries(de)
    .filter(([, v]) => formal.test(said(v)))
    .map(([k]) => k);
  assert.deepEqual(left, []);
  // The ones that start with it.
  assert.equal(de['menu.own_title'], 'Dein Menü');
  assert.match(de['menu.own_hint'], /^Wähle, was dein Hauptmenü zeigt/);
  assert.match(de['menu.who_intro'], /^Lass Einträge /);
  assert.match(de['menu.presets_intro'], /\. Sie blendet nur aus:/);
  assert.equal(de['groups.why_you'], 'Was du darfst, und warum');
  assert.match(de['groups.tree_hint'], /^Kreuze die Gruppen an/);
});
