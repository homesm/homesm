// Settings › Menu's administrators' cards while what they read is on its way
// or could not be read (A46; docs/development/ui.md, Settings › Menu): a
// person's switches are drawn only while the settings held are that
// person's, also in the frame right after another is picked, and while the
// presets and the groups are known; a read the cards need that fails
// (everyone's settings, a person's, the presets, the groups, the people) is
// said in the card with Try again, which reads that one again, never taken
// for none and never a list that stays busy; the list is busy while what it
// needs is on its way, and a Try again while the read it started runs; only
// the newest read of the presets counts; and one picked who leaves the home
// gives way to Everyone.
import assert from 'node:assert/strict';
import { after, afterEach, before, beforeEach, test } from 'node:test';
import { h, render } from 'preact';
import { answers, done, draw, load, requests, settle, sockets } from './harness.mjs';

globalThis.requestAnimationFrame ??= (f) => setTimeout(f, 0);
globalThis.cancelAnimationFrame ??= (id) => clearTimeout(id);
globalThis.dispatchEvent ??= () => true;

let system, menu, groups, toasts, settings, dialog, live;
const admin = { person: { id: 'u_amy', name: 'Amy' }, rights: { home: 'administer' } };
const home = { name: 'Home', home: 'p_home', version: '0', setup_needed: false, safe_mode: false, time_zone: 'UTC' };
const MENU = { hidden: [], order: [], folded: false, more_options: false, technical: false, screens: {}, presets: [], left_out: [], not_shown: { menu: [], settings: [], home_screen: [] } };
/** The core did not answer: the page says why as for a home that does not answer. */
const down = () => {
  throw new Error('down');
};
const DOWN = 'Your home did not answer. Check the connection and try again.';

before(async () => {
  system = await load('/src/state/system.ts');
  menu = await load('/src/state/menu.ts');
  groups = await load('/src/people/groups.ts');
  toasts = await load('/src/state/toasts.ts');
  // The shell, which gives Settings › Menu the main menu's items.
  await load('/src/app.tsx');
  settings = await load('/src/pages/settings/Menu.tsx');
  dialog = await load('/src/kit/dialog.tsx');
  // The event connection, on a socket this test plays the core on.
  live = await load('/src/state/live.ts');
  live.startEvents();
  sockets.at(-1).open();
});
// Each test's pages are taken down when it ends, so that a card of one never reads the core a later test
// plays, and the event connection stops with the file, so that its keep-alive no longer holds the file open.
afterEach(() => drawn.splice(0).forEach((at) => render(null, at)));
after(async () => {
  live.stopEvents();
  await done();
});
beforeEach(() => {
  system.setSystem(home);
  system.session.value = admin;
  menu.menu.value = MENU;
  // The people and groups as the core gives them, read anew.
  system.people.value = null;
  system.peopleUnread.value = null;
  groups.groups.value = null;
  groups.groupsUnread.value = null;
  toasts.toasts.value = [];
  requests.length = 0;
});

/** The pages drawn by the test that runs, taken down when it ends. */
const drawn = [];
const section = async () => {
  const at = await draw(h('div', null, h(settings.MenuSection, { sections: [] }), h(dialog.ConfirmHost, {})));
  drawn.push(at);
  await settle();
  return at;
};
/**
 * The core: Amy, Bob and Paula, no groups, no presets, nothing left out for
 * anyone; a change answered as asked. `over` answers a GET of a path itself,
 * and a change under "PUT path" with its body.
 */
function core(over = {}) {
  answers((method, path, body) => {
    if (method === 'GET' && over[path]) return over[path]();
    if (over[`${method} ${path}`]) return over[`${method} ${path}`](body);
    if (path === '/people') return [{ id: 'u_amy', name: 'Amy' }, { id: 'u_bob', name: 'Bob' }, { id: 'u_paula', name: 'Paula' }];
    if (path === '/people/groups' || path === '/menu/presets') return [];
    if (path === '/menu/everyone') return method === 'PUT' ? body : { hidden: [] };
    const person = /^\/menu\/people\/(\w+)$/.exec(path)?.[1];
    if (person) return method === 'PUT' ? { person, ...body, left_out: [] } : { person, shown: [], hidden: [], left_out: [] };
    return {};
  });
}
const cardOf = (page, title) => page.all((n) => n.is('card') && n.textContent.startsWith(title))[0];
const buttons = (at, label) => at.all((n) => n.localName === 'button' && n.textContent.trim() === label);
const pick = (card, id) => card.all((n) => n.localName === 'select')[0].fire('change', { target: { value: id } });
const switchOf = (row) => row.all((n) => n.attributes.role === 'switch')[0];
const nameOf = (row) => row.all((n) => n.is('menu-item-label'))[0].textContent;
/** Each switch the card draws, in words: its item, on or off, and where that comes from. */
const rows = (card) =>
  card
    .all((n) => n.is('switch-row'))
    .map((r) => {
      const hint = r.all((n) => n.is('switch-row-hint'))[0]?.textContent;
      return `${nameOf(r)}: ${switchOf(r).attributes['aria-checked'] === 'true' ? 'on' : 'off'}${hint ? `, ${hint}` : ''}`;
    });
const rowOf = (card, name) => rows(card).find((r) => r.startsWith(`${name}:`));
const switchFor = (card, name) => switchOf(card.all((n) => n.is('switch-row') && nameOf(n) === name)[0]);
const busy = (card) => card.all((n) => n.is('list'))[0].attributes['aria-busy'];
/** Whether an element is disabled, as Preact set it. */
const off = (n) => n.attributes.disabled !== undefined && n.attributes.disabled !== false && n.attributes.disabled !== 'false';
/** Presses a button as a person does in a browser, where a disabled one takes no press. */
const press = (b) => off(b) || b.click();
const gets = () => requests.filter((r) => r.method === 'GET').map((r) => r.path);
const open = (page) => page.all((n) => n.localName === 'dialog' && n.open)[0];
const options = (card) => card.all((n) => n.localName === 'option').map((o) => o.textContent);
const AMY = { id: 'u_amy', name: 'Amy' };
const BOB = { id: 'u_bob', name: 'Bob' };
const puts = () => requests.filter((r) => r.method === 'PUT').map((r) => [r.path, r.body]);
/**
 * The frame right after a pick: Preact draws it in a microtask, and runs the
 * effects of what it drew (the read of the person's settings among them)
 * only after the frame is painted, so no timer may run before it is looked at.
 */
const frame = async () => {
  for (let i = 0; i < 5; i++) await Promise.resolve();
};

test("Who sees what: right after another person is picked, no switch is drawn and the list is busy until that person's settings are read", async () => {
  let answerBob;
  core({
    '/menu/people/u_paula': () => ({ person: 'u_paula', shown: [], hidden: ['home'], left_out: [{ id: 'home', by: 'person' }] }),
    '/menu/people/u_bob': () => new Promise((r) => (answerBob = r)),
  });
  const card = cardOf(await section(), 'Who sees what');
  pick(card, 'u_paula');
  await settle();
  assert.equal(rowOf(card, 'Home'), 'Home: off, Turned off for Paula');
  assert.equal(busy(card), 'false');
  requests.length = 0;
  pick(card, 'u_bob');
  await frame();
  assert.match(card.textContent, /On: it is in Bob's menu/, 'the frame drawn for Bob');
  assert.ok(!gets().includes('/menu/people/u_bob'), "the frame before its effects, which ask for Bob's settings");
  assert.deepEqual(rows(card), [], "no switch of Paula's under Bob's name, whose click would change Paula's");
  assert.equal(busy(card), 'true');
  // Bob's settings on their way.
  await settle();
  assert.deepEqual(rows(card), []);
  assert.equal(busy(card), 'true');
  answerBob({ person: 'u_bob', shown: ['places'], hidden: [], left_out: [] });
  await settle();
  assert.equal(rowOf(card, 'Home'), 'Home: on, As for everyone');
  assert.equal(rowOf(card, 'Rooms'), 'Rooms: on, Turned on for Bob');
  assert.equal(busy(card), 'false');
});

test('presets that could not be read are said with Try again in both cards and never taken for none: a person\'s switches wait for them, everyone\'s do not', async () => {
  const simple = { id: 'mp_simple', name: 'Simple', menu: ['plan'], settings: [], home_screen: [], groups: [], people: ['u_paula'] };
  let presets = down;
  core({
    '/menu/presets': () => presets(),
    '/menu/people/u_paula': () => ({ person: 'u_paula', shown: [], hidden: [], left_out: [{ id: 'plan', by: 'preset', preset: 'mp_simple' }] }),
  });
  const page = await section();
  const card = cardOf(page, 'Who sees what');
  const presetsCard = cardOf(page, 'Menu presets');
  assert.ok(presetsCard.textContent.includes(`The menu presets could not be read, so they are not shown here: ${DOWN}`));
  assert.doesNotMatch(presetsCard.textContent, /No presets yet/);
  assert.equal(buttons(presetsCard, 'New preset').length, 1, 'a preset can still be added');
  // The presets card's Try again reads them again; they still cannot be read.
  requests.length = 0;
  buttons(presetsCard, 'Try again')[0].click();
  await settle();
  assert.deepEqual(gets(), ['/menu/presets']);
  assert.ok(presetsCard.textContent.includes('The menu presets could not be read'));
  // Everyone's switches do not need the presets.
  assert.equal(rowOf(card, 'Plan'), 'Plan: on');
  assert.doesNotMatch(card.textContent, /could not be read/);
  // A person's do.
  pick(card, 'u_paula');
  await settle();
  assert.ok(card.textContent.includes(`Paula's settings need the menu presets, which could not be read, so they are not shown here: ${DOWN}`));
  assert.deepEqual(rows(card), []);
  assert.equal(busy(card), 'false');
  assert.deepEqual(toasts.toasts.value, [], 'said in the cards, not in a toast');
  // Try again with the presets read now: Simple hides Plan for Paula, and turning it on turns it on for her.
  presets = () => [simple];
  requests.length = 0;
  buttons(card, 'Try again')[0].click();
  await settle();
  assert.deepEqual(gets(), ['/menu/presets', '/menu/people/u_paula'], "the presets, and Paula's settings with them, as whenever the presets change");
  assert.doesNotMatch(page.textContent, /could not be read/);
  assert.equal(rowOf(card, 'Plan'), 'Plan: off, Hidden by Simple');
  assert.match(presetsCard.textContent, /Simple/);
  requests.length = 0;
  switchFor(card, 'Plan').click();
  await settle();
  assert.deepEqual(puts(), [['/menu/people/u_paula', { shown: ['plan'], hidden: [] }]]);
});

test("everyone's settings and a person's that could not be read are said in the card with Try again, which reads that one again, never a toast and a list busy for ever", async () => {
  let everyone = down;
  let paula = down;
  core({ '/menu/everyone': () => everyone(), '/menu/people/u_paula': () => paula() });
  const card = cardOf(await section(), 'Who sees what');
  assert.ok(card.textContent.includes(`Everyone's settings could not be read, so the switches are not shown here: ${DOWN}`));
  assert.deepEqual(rows(card), []);
  assert.equal(busy(card), 'false');
  assert.deepEqual(toasts.toasts.value, []);
  everyone = () => ({ hidden: ['places'] });
  requests.length = 0;
  buttons(card, 'Try again')[0].click();
  await settle();
  assert.deepEqual(gets(), ['/menu/everyone']);
  assert.doesNotMatch(card.textContent, /could not be read/);
  assert.deepEqual([rowOf(card, 'Home'), rowOf(card, 'Rooms')], ['Home: on', 'Rooms: off']);
  // One person's.
  pick(card, 'u_paula');
  await settle();
  assert.ok(card.textContent.includes(`Paula's settings could not be read, so they are not shown here: ${DOWN}`));
  assert.deepEqual(rows(card), []);
  assert.equal(busy(card), 'false');
  assert.deepEqual(toasts.toasts.value, []);
  // Paula's failure is never shown for another picked, not even in the frame right after the pick.
  requests.length = 0;
  pick(card, 'u_bob');
  await frame();
  assert.match(card.textContent, /On: it is in Bob's menu/);
  assert.ok(!gets().includes('/menu/people/u_bob'), 'the frame before its effects');
  assert.doesNotMatch(card.textContent, /could not be read/);
  await settle();
  assert.equal(rowOf(card, 'Home'), 'Home: on, As for everyone');
  // Paula again: read again, and still not read; then Try again reads only hers, now answered.
  pick(card, 'u_paula');
  await settle();
  assert.ok(card.textContent.includes("Paula's settings could not be read"));
  paula = () => ({ person: 'u_paula', shown: ['places'], hidden: [], left_out: [] });
  requests.length = 0;
  buttons(card, 'Try again')[0].click();
  await settle();
  assert.deepEqual(gets(), ['/menu/people/u_paula']);
  assert.doesNotMatch(card.textContent, /could not be read/);
  assert.equal(rowOf(card, 'Rooms'), 'Rooms: on, Turned on for Paula');
  assert.equal(busy(card), 'false');
});

test("a person's switches wait for the groups, which tell which presets hold for them: groups that could not be read are said in both cards with Try again, never taken for none", async () => {
  const kids = { id: 'mp_kids', name: 'Kids preset', menu: ['plan'], settings: [], home_screen: [], groups: ['g_kids'], people: [] };
  let fail;
  let groupsRead = () => new Promise((_, no) => (fail = no));
  core({
    '/people': () => [AMY, BOB, { id: 'u_paula', name: 'Paula', groups: ['g_kids'] }],
    '/people/groups': () => groupsRead(),
    '/menu/presets': () => [kids],
    '/menu/people/u_paula': () => ({ person: 'u_paula', shown: [], hidden: [], left_out: [{ id: 'plan', by: 'preset', preset: 'mp_kids' }] }),
  });
  const page = await section();
  const card = cardOf(page, 'Who sees what');
  const presetsCard = cardOf(page, 'Menu presets');
  // On their way: Paula's settings are in, and still no switch is drawn, the list busy; the preset is not given to nobody.
  pick(card, 'u_paula');
  await settle();
  assert.deepEqual(rows(card), []);
  assert.equal(busy(card), 'true');
  assert.doesNotMatch(presetsCard.textContent, /given to nobody/);
  // They could not be read: said, with Try again, the list no longer busy.
  fail(new Error('down'));
  await settle();
  assert.ok(card.textContent.includes(`Paula's settings need the groups, which could not be read, so they are not shown here: ${DOWN}`));
  assert.deepEqual(rows(card), [], 'no switch that takes Plan for given to Paula, whose click would send what she has');
  assert.equal(busy(card), 'false');
  assert.ok(presetsCard.textContent.includes(`The groups could not be read, so they are not shown here: ${DOWN}`));
  assert.match(presetsCard.textContent, /hides 1 menu item/);
  assert.doesNotMatch(presetsCard.textContent, /given to nobody/);
  assert.deepEqual(toasts.toasts.value, [], 'said in the cards, not in a toast');
  // The preset's dialog says it where the groups' boxes would be.
  buttons(presetsCard, 'New preset')[0].click();
  await settle();
  assert.ok(open(page).textContent.includes('The groups could not be read'));
  buttons(open(page), 'Cancel')[0].click();
  await settle();
  // Try again reads them, now answered: Kids preset holds for Paula, so turning Plan on turns it on for her.
  groupsRead = () => [{ id: 'g_kids', name: 'Kids', people: ['u_paula'], rights: { home: 'see' } }];
  requests.length = 0;
  buttons(card, 'Try again')[0].click();
  await settle();
  assert.deepEqual(gets(), ['/people/groups']);
  assert.doesNotMatch(page.textContent, /could not be read/);
  assert.equal(rowOf(card, 'Plan'), 'Plan: off, Hidden by Kids preset');
  assert.equal(busy(card), 'false');
  assert.match(presetsCard.textContent, /given to Kids/);
  requests.length = 0;
  switchFor(card, 'Plan').click();
  await settle();
  assert.deepEqual(puts(), [['/menu/people/u_paula', { shown: ['plan'], hidden: [] }]]);
});

test("the groups' Try again is busy while the read it started runs, so a second press sends no second read; their answer draws the person's switches", async () => {
  let groupsRead = down;
  let answer;
  core({ '/people/groups': () => groupsRead() });
  const card = cardOf(await section(), 'Who sees what');
  pick(card, 'u_paula');
  await settle();
  assert.ok(card.textContent.includes(`Paula's settings need the groups, which could not be read, so they are not shown here: ${DOWN}`));
  // Try again, the answer held: the button is busy, and pressed again it sends nothing.
  groupsRead = () => new Promise((r) => (answer = r));
  requests.length = 0;
  const again = () => buttons(card, 'Try again')[0];
  again().click();
  await settle();
  assert.deepEqual(gets(), ['/people/groups']);
  assert.equal(again().attributes['aria-busy'], 'true', 'Try again is busy while the groups are on their way');
  assert.ok(off(again()));
  assert.ok(card.textContent.includes("Paula's settings need the groups, which could not be read"), 'said until the answer comes');
  press(again());
  await settle();
  assert.deepEqual(gets(), ['/people/groups'], 'no second read');
  // The answer: the sentence goes, and Paula's switches are drawn.
  answer([]);
  await settle();
  assert.doesNotMatch(card.textContent, /could not be read/);
  assert.equal(buttons(card, 'Try again').length, 0);
  assert.equal(rowOf(card, 'Plan'), 'Plan: on, As for everyone');
  assert.equal(busy(card), 'false');
});

test('the people that could not be read are said with Try again: the picker offers Everyone alone until they are, a page drawn later reads them again, and a preset given to people is never given to nobody', async () => {
  const forBob = { id: 'mp_bob', name: 'For Bob', menu: ['plan'], settings: [], home_screen: [], groups: [], people: ['u_bob'] };
  let peopleRead = down;
  core({ '/people': () => peopleRead(), '/menu/presets': () => [forBob] });
  const first = await section();
  assert.ok(cardOf(first, 'Who sees what').textContent.includes(`The people could not be read, so they are not shown here: ${DOWN}`));
  // A page drawn after it reads them again.
  render(null, first);
  requests.length = 0;
  const page = await section();
  assert.ok(gets().includes('/people'), 'read again, not taken for none');
  const card = cardOf(page, 'Who sees what');
  const presetsCard = cardOf(page, 'Menu presets');
  assert.deepEqual(options(card), ['Everyone']);
  assert.ok(card.textContent.includes(`The people could not be read, so they are not shown here: ${DOWN}`));
  assert.ok(presetsCard.textContent.includes(`The people could not be read, so they are not shown here: ${DOWN}`));
  assert.doesNotMatch(presetsCard.textContent, /given to nobody/);
  assert.deepEqual(toasts.toasts.value, []);
  // Everyone's switches do not need them.
  assert.equal(rowOf(card, 'Plan'), 'Plan: on');
  peopleRead = () => [AMY, BOB, { id: 'u_paula', name: 'Paula' }];
  requests.length = 0;
  buttons(card, 'Try again')[0].click();
  await settle();
  assert.deepEqual(gets(), ['/people']);
  assert.deepEqual(options(card), ['Everyone', 'Amy', 'Bob', 'Paula']);
  assert.doesNotMatch(page.textContent, /could not be read/);
  assert.match(presetsCard.textContent, /given to Bob/);
});

test("a person's switches wait for the presets: while they are on their way, and again after Try again, the list is busy", async () => {
  let answer;
  let fail;
  core({ '/menu/presets': () => new Promise((ok, no) => ((answer = ok), (fail = no))) });
  const card = cardOf(await section(), 'Who sees what');
  pick(card, 'u_paula');
  await settle();
  assert.deepEqual(rows(card), []);
  assert.equal(busy(card), 'true', "Paula's settings are in, the presets on their way");
  fail(new Error('down'));
  await settle();
  assert.ok(card.textContent.includes("Paula's settings need the menu presets, which could not be read"));
  assert.equal(busy(card), 'false');
  // Try again, and the presets are on their way again.
  buttons(card, 'Try again')[0].click();
  await settle();
  assert.doesNotMatch(card.textContent, /could not be read/);
  assert.deepEqual(rows(card), []);
  assert.equal(busy(card), 'true');
  answer([]);
  await settle();
  assert.equal(rowOf(card, 'Plan'), 'Plan: on, As for everyone');
  assert.equal(busy(card), 'false');
});

for (const [ending, end] of [
  ['fails', (first) => first.no(new Error('down'))],
  ['answers the list from before', (first) => first.ok([])],
]) {
  test(`only the newest read of the presets counts: one sent before it that ${ending} after it is let go`, async () => {
    let reads = 0;
    const first = {};
    const guests = { id: 'mp_guests', name: 'Guests', menu: ['plan'], settings: [], home_screen: [], groups: [], people: [] };
    core({ '/menu/presets': () => (++reads === 1 ? new Promise((ok, no) => Object.assign(first, { ok, no })) : [guests]) });
    const page = await section();
    const presetsCard = cardOf(page, 'Menu presets');
    // A new preset while the first read is on its way: it is sent, and the presets read again.
    buttons(presetsCard, 'New preset')[0].click();
    await settle();
    const name = open(page).all((n) => n.localName === 'input')[0];
    name.value = 'Guests';
    name.fire('input');
    await settle(20);
    open(page).all((n) => n.localName === 'form')[0].fire('submit');
    await settle();
    assert.deepEqual(
      requests.filter((r) => r.path === '/menu/presets').map((r) => r.method),
      ['GET', 'POST', 'GET'],
    );
    assert.match(presetsCard.textContent, /Guests/);
    // The first read ends now: the newer one's list stays.
    end(first);
    await settle();
    assert.doesNotMatch(page.textContent, /could not be read|No presets yet/);
    assert.match(presetsCard.textContent, /Guests/);
  });
}

test("a change answered after the person's settings could not be read again shows their switches, and no longer says they could not be read", async () => {
  let paula = () => ({ person: 'u_paula', shown: [], hidden: [], left_out: [] });
  let answerPut;
  core({ '/menu/people/u_paula': () => paula(), 'PUT /menu/people/u_paula': () => new Promise((r) => (answerPut = r)) });
  const card = cardOf(await section(), 'Who sees what');
  pick(card, 'u_paula');
  await settle();
  switchFor(card, 'Plan').click();
  await settle();
  // Bob, then Paula again, whose settings cannot be read now; the change still on its way.
  pick(card, 'u_bob');
  await settle();
  paula = down;
  pick(card, 'u_paula');
  await settle();
  assert.ok(card.textContent.includes("Paula's settings could not be read"));
  assert.deepEqual(rows(card), []);
  answerPut({ person: 'u_paula', shown: [], hidden: ['plan'], left_out: [{ id: 'plan', by: 'person' }] });
  await settle();
  assert.equal(rowOf(card, 'Plan'), 'Plan: off, Turned off for Paula');
  assert.doesNotMatch(card.textContent, /could not be read/, 'not said above the switches the change answered');
  assert.equal(buttons(card, 'Try again').length, 0);
});

test('a picked person who leaves the home gives way to Everyone', async () => {
  core();
  const card = cardOf(await section(), 'Who sees what');
  pick(card, 'u_paula');
  await settle();
  assert.match(card.textContent, /it is in Paula's menu/);
  // Another administrator removed her: the people as the core gives them now.
  system.people.value = [AMY, BOB];
  await settle();
  assert.equal(card.all((n) => n.localName === 'select')[0].attributes.value, 'everyone');
  assert.match(card.textContent, /Off leaves it out of everyone's menu/);
  assert.equal(rowOf(card, 'Plan'), 'Plan: on');
  assert.deepEqual(options(card), ['Everyone', 'Amy', 'Bob']);
});
