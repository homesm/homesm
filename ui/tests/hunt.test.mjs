// The power hunt (docs/development/ui.md, "The Calendar tab" and "Energy"; api.md, "The power hunt"): the big number's
// label for each source of the figure, with its phones; the cards with and without the right to control a plug that
// measures; the Kids view's card only while a mission runs or waits for its stars; the parents' card's start sheet with
// a "Keep this on" switch for each device; the card and the hunt following the mission, a minute at a time while
// shown; an early end said as such; and the size report's line counting the hunt's own chunk.
import assert from 'node:assert/strict';
import { after, before, beforeEach, mock, test } from 'node:test';
import { h } from 'preact';
import { answers, done, draw, hide, load, requests, settle } from './harness.mjs';
import { HUNT_BUDGET, huntProblems, huntSize } from '../scripts/hunt-size.mjs';

let system, live, hunt, kids, card;

const figure = (watts, measured, estimated, source = 'parts') => ({ watts, source, measured_watts: measured, estimated_watts: estimated, phones: Math.round(watts / 9), year_wh: watts * 8760 });
const devices = [
  { id: 'd_tv_plug', name: 'TV plug', parts: [{ id: 'main', capabilities: [] }] },
  { id: 'd_desk', name: 'Desk lamp', parts: [{ id: 'main', capabilities: [] }] },
  { id: 'd_tv', name: 'Television', parts: [{ id: 'main', capabilities: [] }] },
];
const running = (over = {}) => ({
  state: 'running',
  may_lead: false,
  id: 'hn_one',
  started: '2026-11-28T16:00:00Z',
  ends: '2026-12-05T00:00:00Z',
  baseline: figure(84, 84, 0, 'meter'),
  now_watts: 84,
  phones: 9,
  found: 0,
  cards: [],
  team: 1,
  hunting: false,
  ...over,
});

before(async () => {
  system = await load('/src/state/system.ts');
  system.setSystem({ name: 'Home', version: '0', setup_needed: false, safe_mode: false, time_zone: 'Europe/London', languages: ['en'] });
  system.session.value = { person: { id: 'u_mia', name: 'Mia' }, rights: { home: 'control' } };
  // The people, read already: the parents' card reads them only when they are not.
  system.people.value = [{ id: 'u_mia', name: 'Mia' }];
  (await load('/src/text/format.ts')).unitTable.value = { watt: { symbol: 'W', quantity: 'power', factor: 1, offset: 0 } };
  live = await load('/src/state/live.ts');
  live.devices.value = devices;
  hunt = await load('/src/energy/hunt/Hunt.tsx');
  kids = await load('/src/calendar/kids.tsx');
  card = await load('/src/energy/hunt/HuntCard.tsx');
});
after(done);
// Each test reads the mission it answers: the card's kept answer is forgotten.
beforeEach(() => card.forgetHunt());

const buttons = (root, text) => root.all((n) => n.localName === 'button' && n.textContent.includes(text));

test("the big number says measured, guessed or partly guessed by the figure's source, with its phones", async () => {
  assert.equal(hunt.saidOf(figure(84, 84, 0, 'meter')), 'measured');
  assert.equal(hunt.saidOf(figure(46, 0, 46)), 'guessed', 'all of it estimated');
  assert.equal(hunt.saidOf(figure(46, 31, 15)), 'partly guessed');
  answers(() => running());
  for (const [base, said] of [
    [figure(84, 84, 0, 'meter'), 'measured'],
    [figure(46, 0, 46), 'guessed'],
    [figure(46, 31, 15), 'partly guessed'],
  ]) {
    const page = await draw(h(hunt.HuntView, { panel: false, onMission: () => {}, mission: running({ baseline: base, now_watts: base.watts, phones: base.phones }), onClose: () => {} }));
    const big = page.all((n) => n.is('hunt-big'))[0].textContent;
    assert.ok(big.includes('Things that are always on'), big);
    assert.ok(big.includes(`${base.watts} W`), big);
    assert.ok(big.includes(said), big);
    assert.ok(big.includes(`like ${base.phones} phones charging all day long`), big);
  }
});

test('a card offers Switch off to one who may control a plug that measures, else Switch it off at the plug', async () => {
  answers(() => ({}));
  const cards = [
    { device: 'd_tv_plug', part: 'main', standby_watts: 14, measured: true, off: false, control: true },
    { device: 'd_desk', part: 'main', standby_watts: 5, measured: true, off: false, control: false },
    { device: 'd_tv', part: 'main', standby_watts: 10, measured: false, off: true, control: true },
  ];
  const page = await draw(h(hunt.HuntView, { panel: false, onMission: () => {}, mission: running({ cards }), onClose: () => {} }));
  const each = page.all((n) => n.is('hunt-card'));
  assert.equal(each.length, 3);
  assert.ok(each[0].textContent.includes('TV plug') && each[0].textContent.includes('14 W all the time'), each[0].textContent);
  assert.equal(buttons(each[0], 'Switch off').length, 1);
  for (const c of [each[1], each[2]]) {
    assert.equal(c.all((n) => n.localName === 'button').length, 0, c.textContent);
    assert.ok(c.textContent.includes('Switch it off at the plug'), c.textContent);
  }
  requests.length = 0;
  buttons(each[0], 'Switch off')[0].click();
  await settle();
  const sent = requests.find((r) => r.method === 'POST' && r.path === '/devices/d_tv_plug/command');
  assert.equal(sent?.body?.command, 'turn_off', JSON.stringify(requests));
  // A switched-off plug that measures says it is found.
  const off = await draw(h(hunt.HuntView, { panel: false, onMission: () => {}, mission: running({ cards: [{ ...cards[0], off: true }], found: 1, now_watts: 70 }), onClose: () => {} }));
  assert.equal(off.all((n) => n.is('is-found')).length, 1);
  assert.equal(buttons(off, 'Switch on').length, 1);
  assert.ok(off.textContent.includes('1 found!'), off.textContent);
});

test("the Kids view shows the power hunt's card while a mission runs or waits for its stars, and no other time", async () => {
  const ended = (over) => ({ ...running(), state: 'ended', ended: '2026-12-05T00:00:00Z', ...over });
  assert.equal(kids.huntShows(null), false);
  assert.equal(kids.huntShows({ state: 'none', may_lead: false }), false);
  assert.equal(kids.huntShows(running()), true);
  assert.equal(kids.huntShows(ended({ team: 2 })), true, 'waits for its stars');
  assert.equal(kids.huntShows(ended({ team: 2, stars: { stars: 3, at: '2026-12-05T11:00:00Z' } })), false, 'its stars given');
  assert.equal(kids.huntShows(ended({ team: 0 })), false, 'nobody to give stars to');
  for (const [answer, shown] of [
    [running(), true],
    [ended({ team: 2, stars: { stars: 3, at: '2026-12-05T11:00:00Z' } }), false],
    [{ state: 'none', may_lead: false }, false],
  ]) {
    answers((method, path) => (method === 'GET' && path === '/energy/hunt' ? answer : {}));
    const page = await draw(h(kids.HuntEntry, { panel: false }));
    assert.equal(page.all((n) => n.is('kids-hunt')).length, shown ? 1 : 0, `${answer.state}: ${page.textContent}`);
    if (shown) assert.ok(page.textContent.includes('Power hunt') && buttons(page, "Let's go").length === 1, page.textContent);
  }
});

test("the parents' card starts a mission with a Keep this on switch for each device, and is nothing to anyone else", async () => {
  let started = null;
  const offer = {
    baseline: figure(46, 31, 15),
    cards: [
      { device: 'd_tv_plug', part: 'main', standby_watts: 14, measured: true, off: false, control: true },
      { device: 'd_desk', part: 'main', standby_watts: 5, measured: true, off: false, control: true },
    ],
  };
  answers((method, path, body) => {
    if (method === 'GET' && path === '/energy/hunt') return { state: 'none', may_lead: true };
    if (method === 'GET' && path === '/energy/hunt/offer') return offer;
    if (method === 'POST' && path === '/energy/hunt') {
      started = body;
      return running({ may_lead: true, keep_on: body.keep_on, joined: [] });
    }
    return {};
  });
  const page = await draw(h(card.HuntCard, {}));
  assert.ok(page.textContent.includes('Power hunt'), page.textContent);
  buttons(page, 'Start a power hunt')[0].click();
  await settle();
  const dialog = page.all((n) => n.localName === 'dialog')[0];
  assert.ok(dialog?.textContent.includes('Always on now: 46 W (partly guessed).'), page.textContent);
  const rows = dialog.all((n) => n.is('switch-row'));
  assert.deepEqual(
    rows.map((r) => r.all((n) => n.is('switch-row-label'))[0].textContent),
    ['Keep TV plug on', 'Keep Desk lamp on'],
  );
  assert.ok(rows[0].textContent.includes('14 W all the time'), rows[0].textContent);
  rows[1].all((n) => n.getAttribute('role') === 'switch')[0].click();
  await settle();
  buttons(dialog, 'Start a power hunt').at(-1).click();
  await settle();
  assert.deepEqual(started, { keep_on: ['d_desk'] });
  // While it runs: the number now, and the keep-on switches.
  assert.ok(page.textContent.includes('Always on now 84 W, from 84 W at the start (measured).'), page.textContent);
  assert.equal(buttons(page, 'End it now').length, 1);
  // One who may not lead gets no card.
  card.forgetHunt();
  answers((method, path) => (path === '/energy/hunt' ? running() : {}));
  const none = await draw(h(card.HuntCard, {}));
  assert.equal(none.textContent, '');
});

test("the size report's line counts the hunt's chunk, what only it imports, its styles and texts, and fails over 20,000 B", () => {
  const f = (path, size) => ({ path, size });
  const files = [f('assets/Hunt-aaaaaaaa.js', 9000), f('assets/Hunt-aaaaaaaa.css', 2500), f('assets/only-bbbbbbbb.js', 700), f('assets/kit-cccccccc.js', 50000), f('assets/kids-dddddddd.js', 70000)];
  const by = new Map(files.map((x) => [x.path, x]));
  const imports = { 'assets/Hunt-aaaaaaaa.js': ['assets/only-bbbbbbbb.js', 'assets/kit-cccccccc.js'] };
  const name = (p) => p.replace(/^assets\//, '').replace(/-[\w-]{8}\.(js|css)$/, '');
  // The report's walk: static imports, and the styles named after what it holds.
  const withImports = (roots, skip) => {
    const out = [];
    const todo = [...roots];
    while (todo.length) {
      const x = todo.pop();
      if (out.includes(x) || skip.has(x.path)) continue;
      out.push(x);
      todo.push(...(imports[x.path] ?? []).map((p) => by.get(p)));
    }
    const names = new Set(out.map((x) => name(x.path)));
    return [...out, ...files.filter((x) => x.path.endsWith('.css') && !skip.has(x.path) && names.has(name(x.path)))];
  };
  const held = { 'assets/Hunt-aaaaaaaa.js': { modules: ['src/energy/hunt/Hunt.tsx'], css: ['assets/Hunt-aaaaaaaa.css'] }, 'assets/kids-dddddddd.js': { modules: ['src/calendar/kids.tsx'], css: [] } };
  const texts = { 'energy.hunt.Hunt': { en: 3000, th: 4100 } };
  const ctx = {
    files,
    roots: [by.get('assets/Hunt-aaaaaaaa.js')],
    others: new Set(['index.html', 'assets/kit-cccccccc.js']),
    withImports,
    held,
    textSize: (p, l) => texts[p]?.[l] ?? 0,
    largestOf: (p) => p,
    largest: (p) => (texts[p] && texts[p].th > texts[p].en ? 'th' : 'en'),
  };
  const line = huntSize(ctx);
  assert.deepEqual(line.files.map((x) => x.path).sort(), ['assets/Hunt-aaaaaaaa.css', 'assets/Hunt-aaaaaaaa.js', 'assets/only-bbbbbbbb.js'], 'not what the first load carries');
  assert.equal(line.code, 9000 + 2500 + 700);
  assert.equal(line.texts, 4100);
  assert.equal(line.lang, 'th');
  assert.equal(line.total, 16300);
  assert.deepEqual(huntProblems(line, { roots: ctx.roots, kids: [by.get('assets/kids-dddddddd.js')], held, name }), []);
  // Over: the failing check names what is over and what it is made of.
  by.get('assets/Hunt-aaaaaaaa.js').size = 13000;
  const over = huntSize(ctx);
  const said = huntProblems(over, { roots: ctx.roots, kids: [], held, name });
  assert.equal(said.length, 1);
  assert.ok(said[0].includes(`${over.total - HUNT_BUDGET} B over`) && said[0].includes('Hunt 13000 B') && said[0].includes('energy.hunt.Hunt in th 4100 B'), said[0]);
  // The hunt's code in the Kids view's chunks, or no chunk of it: refused.
  held['assets/kids-dddddddd.js'].modules.push('src/energy/hunt/Hunt.tsx');
  assert.ok(huntProblems(line, { roots: ctx.roots, kids: [by.get('assets/kids-dddddddd.js')], held, name }).some((p) => p.includes("Kids view's chunks")));
  assert.ok(huntProblems(line, { roots: [], kids: [], held, name }).some((p) => p.includes('No power hunt chunk')));
});

test("the Kids view's card follows the mission: when the hunt opens, every minute while shown, none while hidden, at once when shown again", async () => {
  let reads = 0;
  const plug = { device: 'd_tv_plug', part: 'main', standby_watts: 14, measured: true, off: false, control: true };
  let now = running({ cards: [plug] });
  answers((method, path) => {
    if (method === 'GET' && path === '/energy/hunt') {
      reads++;
      return now;
    }
    return {};
  });
  mock.timers.enable({ apis: ['setInterval', 'Date'], now: 1_000_000 });
  try {
    const page = await draw(h(kids.HuntEntry, { panel: false }));
    assert.equal(reads, 1, 'read as the card is drawn');
    buttons(page, "Let's go")[0].click();
    await settle();
    assert.equal(reads, 2, 'and as the hunt opens');
    assert.equal(buttons(page, 'Switch off').length, 1);
    // A parent puts the plug on the keep-on list: within the minute its card goes.
    now = running({ cards: [] });
    mock.timers.tick(60_000);
    await settle();
    assert.equal(reads, 3);
    assert.equal(buttons(page, 'Switch off').length, 0, page.textContent);
    // Hidden, nothing is read; shown again after more than a minute, at once.
    hide(true);
    mock.timers.tick(180_000);
    await settle();
    assert.equal(reads, 3, 'paused while hidden');
    now = { ...running(), state: 'ended', ended: '2026-11-30T19:20:00Z', ended_early: true, team: 1, suggested_stars: 1 };
    hide(false);
    await settle();
    assert.equal(reads, 4);
    assert.ok(page.textContent.includes('Ended early, so there is no week to compare.'), page.textContent);
    assert.equal(page.all((n) => n.is('hunt-cards')).length, 0, 'no cards once it ended');
  } finally {
    mock.timers.reset();
    hide(false);
  }
});

test("the parents' card says a mission ended early has no week to compare", async () => {
  answers((method, path) => (path === '/energy/hunt' ? { ...running({ may_lead: true, joined: ['u_mia'] }), state: 'ended', ended: '2026-11-30T19:20:00Z', ended_early: true, suggested_stars: 1 } : {}));
  const page = await draw(h(card.HuntCard, {}));
  assert.ok(page.textContent.includes('Ended early, so there is no week to compare.'), page.textContent);
  assert.ok(!page.textContent.includes('less'), page.textContent);
});

test("on a wall panel there is no parents' card, whoever it is signed in as: its Overview line does not show, and the card asks nothing", async () => {
  const panel = await load('/src/state/panel.ts');
  const slots = await load('/src/energy/slots.tsx');
  const line = slots.CARDS.find((c) => c.id === 'hunt');
  system.session.value = { person: { id: 'u_amy', name: 'Amy' }, rights: { home: 'administer' } };
  try {
    assert.equal(!line.shows || line.shows({}), true, 'off a panel it shows');
    panel.panel.value = { page: '' };
    assert.equal(line.shows({}), false, 'on a panel it does not');
    answers((method, path) => (path === '/energy/hunt' ? { state: 'none', may_lead: true } : {}));
    requests.length = 0;
    const page = await draw(h(card.HuntCard, {}));
    assert.equal(page.textContent, '');
    assert.ok(!requests.some((r) => r.path.startsWith('/energy/hunt')), JSON.stringify(requests));
    (await import('preact')).render(null, page);
  } finally {
    panel.panel.value = null;
    system.session.value = { person: { id: 'u_mia', name: 'Mia' }, rights: { home: 'control' } };
  }
});

test("the parents' card names who is hunting: it reads the people when it is drawn", async () => {
  system.people.value = null;
  answers((method, path) => {
    if (method === 'GET' && path === '/energy/hunt') return running({ may_lead: true, joined: ['u_mia', 'u_leo'] });
    if (method === 'GET' && path === '/people') return [{ id: 'u_mia', name: 'Mia' }, { id: 'u_leo', name: 'Leo' }];
    return {};
  });
  requests.length = 0;
  const page = await draw(h(card.HuntCard, {}));
  await settle();
  assert.ok(requests.some((r) => r.method === 'GET' && r.path === '/people'), JSON.stringify(requests));
  assert.ok(page.textContent.includes('Hunting: Mia and Leo'), page.textContent);
  assert.ok(!page.textContent.includes('u_mia'), page.textContent);
});

test("the parents' card follows the page's reads: within its minute it asks nothing again, after it the page's read brings the new figure", async () => {
  const { render } = await import('preact');
  const ctx = (n) => ({ use: { n }, period: 'day', query: {}, current: true, reload() {}, wall: false });
  let now = running({ may_lead: true, joined: [], now_watts: 84 });
  answers((method, path) => (method === 'GET' && path === '/energy/hunt' ? now : {}));
  mock.timers.enable({ apis: ['Date'], now: Date.parse('2026-11-30T11:00:00Z') });
  try {
    requests.length = 0;
    const page = await draw(h(card.HuntCard, { ctx: ctx(1) }));
    const reads = () => requests.filter((r) => r.path === '/energy/hunt').length;
    assert.ok(page.textContent.includes('Always on now 84 W'), page.textContent);
    now = running({ may_lead: true, joined: [], now_watts: 61 });
    mock.timers.tick(30_000);
    render(h(card.HuntCard, { ctx: ctx(2) }), page);
    await settle();
    assert.equal(reads(), 1, 'not asked again within the minute');
    mock.timers.tick(31_000);
    render(h(card.HuntCard, { ctx: ctx(3) }), page);
    await settle();
    assert.equal(reads(), 2, 'read again with the page after it');
    assert.ok(page.textContent.includes('Always on now 61 W'), page.textContent);
  } finally {
    mock.timers.reset();
  }
});

test('"End it now" asks first and promises no result, in every language', async () => {
  const dialog = await load('/src/kit/dialog.tsx');
  answers((method, path) => (method === 'GET' && path === '/energy/hunt' ? running({ may_lead: true, joined: [] }) : {}));
  const host = await draw(h(dialog.ConfirmHost, {}));
  const page = await draw(h(card.HuntCard, {}));
  requests.length = 0;
  buttons(page, 'End it now')[0].click();
  await settle();
  assert.ok(host.textContent.includes('End the power hunt now?'), host.textContent);
  assert.ok(host.textContent.includes('It ends without a result; stars can still be given.'), host.textContent);
  host.all((n) => n.localName === 'button' && n.textContent === 'Cancel')[0].click();
  await settle();
  assert.ok(!requests.some((r) => r.method === 'POST'), 'nothing sent unless confirmed');
  const { readFileSync } = await import('node:fs');
  const said = (l) => JSON.parse(readFileSync(new URL(`../src/text/locales/${l}.json`, import.meta.url), 'utf8'))['hunt.end_text'];
  assert.equal(said('de'), 'Sie endet ohne Ergebnis; Sterne können trotzdem gegeben werden.');
  assert.equal(said('pl'), 'Skończy się bez wyniku; gwiazdki nadal można dać.');
  assert.equal(said('it'), 'Finisce senza un risultato; si possono comunque dare delle stelle.');
});

test('a screen reader hears the number once, at its new value, never the counting, and no emoji', async () => {
  answers(() => ({}));
  const atPlug = { device: 'd_tv', part: 'main', standby_watts: 10, measured: false, off: false, control: true };
  const page = await draw(h(hunt.HuntView, { panel: false, onMission: () => {}, mission: running({ now_watts: 70, found: 1, hunting: true, cards: [atPlug] }), onClose: () => {} }));
  const big = page.all((n) => n.is('hunt-big'))[0];
  assert.equal(big.getAttribute('aria-live'), null, 'not the section, whose number counts');
  assert.equal(page.all((n) => n.is('hunt-num'))[0].getAttribute('aria-hidden'), 'true', 'the counting number');
  const heard = page.all((n) => n.getAttribute('aria-live') === 'polite');
  assert.equal(heard.length, 1);
  assert.ok(heard[0].is('visually-hidden'));
  assert.equal(heard[0].textContent, '70 W · 1 found!');
  // Every emoji before a text is hidden from a screen reader, as the Kids view card's ⚡ is.
  const ended = await draw(h(hunt.HuntView, { panel: false, onMission: () => {}, mission: { ...running(), state: 'ended', ended: '2026-11-30T19:20:00Z', ended_early: true, team: 1 }, onClose: () => {} }));
  const emoji = /\p{Extended_Pictographic}/u;
  const hidden = (n) => {
    for (let x = n; x; x = x.parentNode) if (x.getAttribute?.('aria-hidden') === 'true') return true;
    return false;
  };
  const texts = (n) => (n.nodeType === 3 ? [n] : n.childNodes.flatMap(texts));
  const seen = [...texts(page), ...texts(ended)].filter((n) => emoji.test(n.data));
  for (const e of ['🔌', '✅', '💬', '🧑‍🤝‍🧑', '⚡', '✨', '🏆']) assert.ok(seen.some((n) => n.data.includes(e)), `${e} drawn`);
  assert.deepEqual(
    seen.filter((n) => !hidden(n)).map((n) => n.data),
    [],
    'no emoji a screen reader reads',
  );
});

test("the parents' card's emoji are hidden from a screen reader too", async () => {
  const emoji = /\p{Extended_Pictographic}/u;
  const hidden = (n) => {
    for (let x = n; x; x = x.parentNode) if (x.getAttribute?.('aria-hidden') === 'true') return true;
    return false;
  };
  const texts = (n) => (n.nodeType === 3 ? [n] : n.childNodes.flatMap(texts));
  const ended = { ...running({ may_lead: true, joined: ['u_mia'] }), state: 'ended', ended: '2026-12-05T00:00:00Z', ended_early: true, suggested_stars: 1, star_lists: [{ list: 'l_chores', name: 'Chores' }] };
  const seen = [];
  for (const m of [{ state: 'none', may_lead: true }, ended]) {
    card.forgetHunt();
    answers((method, path) => (method === 'GET' && path === '/energy/hunt' ? m : {}));
    const page = await draw(h(card.HuntCard, {}));
    seen.push(...texts(page).filter((n) => emoji.test(n.data)));
  }
  for (const e of ['⚡', '⭐']) assert.ok(seen.some((n) => n.data.includes(e)), `${e} drawn`);
  assert.deepEqual(
    seen.filter((n) => !hidden(n)).map((n) => n.data),
    [],
  );
});

test("the start sheet says when its offer cannot be read, with Try again", async () => {
  let offers = 0;
  answers((method, path) => {
    if (method === 'GET' && path === '/energy/hunt') return { state: 'none', may_lead: true };
    if (method === 'GET' && path === '/energy/hunt/offer') return ++offers === 1 ? { refusedWith: 500, error: { code: 'internal', message: 'x' } } : { baseline: figure(46, 31, 15), cards: [] };
    return {};
  });
  const page = await draw(h(card.HuntCard, {}));
  buttons(page, 'Start a power hunt')[0].click();
  await settle();
  const dialog = page.all((n) => n.localName === 'dialog')[0];
  assert.ok(dialog.textContent.includes('What is always on now could not be loaded.'), dialog.textContent);
  buttons(dialog, 'Try again')[0].click();
  await settle();
  assert.equal(offers, 2);
  assert.ok(dialog.textContent.includes('Always on now: 46 W (partly guessed).'), dialog.textContent);
  assert.equal(buttons(dialog, 'Try again').length, 0);
});
