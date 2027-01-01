// The rewards card of a list of chores (docs/development/ui.md, "More
// options"): it shows the stars and requests the core sends, "Your stars"
// to one who may not configure the list and each person's to one who may;
// on a wall panel no one's stars and no requests, whoever it is signed in
// as, and "Ask for it" offers each child of the home, none greyed out, with
// a refusal said in words without numbers; and an answer that leaves out
// the stars or requests (a reader with none left) takes them off the screen.
import assert from 'node:assert/strict';
import { after, before, test } from 'node:test';
import { h } from 'preact';
import { answers, done, draw, load, refused, requests, settle } from './harness.mjs';

let system, panel, toasts, rewards;

const people = [
  { id: 'u_amy', name: 'Amy', colour: 'violet' },
  { id: 'u_mia', name: 'Mia', colour: 'amber', child: true },
  { id: 'u_leo', name: 'Leo', colour: 'green', child: true },
  { id: 'u_kitchen', name: 'Kitchen panel', panel: true },
];

/** A list of chores as the core sends it: its rewards, the stars and the requests the reader may see. */
const chores = (stars, claims) => ({
  id: 'd_chores',
  name: 'Chores',
  kind: 'chores',
  default: true,
  open: 2,
  due: 0,
  rewards: [{ id: 'rw_ice', name: 'Ice cream', stars: 5, icon: '🍦' }],
  ...(stars ? { stars } : {}),
  ...(claims ? { claims } : {}),
});

before(async () => {
  system = await load('/src/state/system.ts');
  system.setSystem({ name: 'Home', version: '0', setup_needed: false, safe_mode: false, time_zone: 'Europe/London', languages: ['en'] });
  panel = await load('/src/state/panel.ts');
  toasts = await load('/src/state/toasts.ts');
  rewards = await load('/src/lists/more/Rewards.tsx');
});
after(done);

const buttons = (root, text) => root.all((n) => n.localName === 'button' && n.textContent.includes(text));

test("on a wall panel the card shows no one's stars and no requests, and Ask for it offers each child with no count, none greyed out", async () => {
  let asked = null;
  answers((method, path, body) => {
    if (path === '/people') return people;
    if (method === 'POST' && path === '/lists/d_chores/rewards/rw_ice/claim') {
      asked = body;
      return refused(409, 'too_few_stars');
    }
    return {};
  });
  await system.loadPeople(true);
  // Signed in as a parent who may configure the list, who gets every person's from the core.
  system.session.value = { person: { id: 'u_amy', name: 'Amy' }, rights: { home: 'configure' } };
  panel.setPanel({ page: '' });
  try {
    const list = chores({ u_mia: 7, u_leo: 3, u_amy: 2 }, [{ id: 'cl_one', person: 'u_leo', reward: 'rw_ice', at: '2026-11-28T17:00:00Z' }]);
    const page = await draw(h(rewards.Rewards, { list, control: true, configure: true, onList: () => {} }));
    const card = page.textContent;
    for (const leak of ['Mia', 'Leo', 'Amy', '7', '3', '2', 'asks for', 'Your stars']) assert.ok(!card.includes(leak), `${leak} on the panel: ${card}`);
    assert.equal(page.all((n) => n.is('lmore-stars-folks') || n.is('lmore-claims')).length, 0);
    assert.ok(card.includes('Ice cream') && card.includes('5 stars'), card);
    buttons(page, 'Ask for it')[0].click();
    await settle();
    const dialog = page.all((n) => n.localName === 'dialog')[0];
    assert.ok(dialog?.textContent.includes('Who asks for Ice cream?'), page.textContent);
    const picks = dialog.all((n) => n.is('todo-pick'));
    assert.deepEqual(
      picks.map((b) => b.textContent.replace(/^.*?(Mia|Leo)$/, '$1')),
      ['Mia', 'Leo'],
      'the children alone: no adult, no panel',
    );
    for (const b of picks) assert.equal(b.getAttribute('disabled'), null, `${b.textContent} is greyed out`);
    assert.ok(!/\d|star/.test(dialog.textContent), `a count in the dialog: ${dialog.textContent}`);
    // Mia asks; the core refuses: said in words, no numbers.
    toasts.toasts.value = [];
    requests.length = 0;
    picks[0].click();
    await settle();
    assert.deepEqual(asked, { who: 'u_mia' });
    const said = toasts.toasts.value.map((x) => x.text);
    assert.deepEqual(said, ['Not enough stars yet for Ice cream']);
  } finally {
    panel.setPanel(null);
  }
});

test('on a wall panel with no child of the home it offers no Ask for it', async () => {
  answers((_method, path) => (path === '/people' ? people.filter((p) => !p.child) : {}));
  await system.loadPeople(true);
  system.session.value = { person: { id: 'u_amy', name: 'Amy' }, rights: { home: 'configure' } };
  panel.setPanel({ page: '' });
  try {
    const page = await draw(h(rewards.Rewards, { list: chores({ u_amy: 9 }), control: true, configure: true, onList: () => {} }));
    assert.equal(buttons(page, 'Ask for it').length, 0, page.textContent);
  } finally {
    panel.setPanel(null);
  }
});

test('off a wall panel one who may not configure the list sees Your stars and their own request; one who may sees each person', async () => {
  answers((_method, path) => (path === '/people' ? people : {}));
  await system.loadPeople(true);
  // Mia's own, as the core sends them to her.
  system.session.value = { person: { id: 'u_mia', name: 'Mia' }, rights: { home: 'control' } };
  const mine = chores({ u_mia: 7 }, [{ id: 'cl_one', person: 'u_mia', reward: 'rw_ice', at: '2026-11-28T17:00:00Z' }]);
  let page = await draw(h(rewards.Rewards, { list: mine, control: true, configure: false, onList: () => {} }));
  let text = page.textContent;
  assert.ok(text.includes('Your stars7'), text);
  assert.equal(page.all((n) => n.is('lmore-stars-folks')).length, 0, 'no list of people');
  assert.ok(text.includes('You asked for Ice cream: waiting for an answer'), text);
  assert.equal(buttons(page, 'Take back').length, 1);
  // A parent who may configure the list: each person's, as before.
  system.session.value = { person: { id: 'u_amy', name: 'Amy' }, rights: { home: 'configure' } };
  const all = chores({ u_mia: 7, u_leo: 3 }, [{ id: 'cl_one', person: 'u_mia', reward: 'rw_ice', at: '2026-11-28T17:00:00Z' }]);
  page = await draw(h(rewards.Rewards, { list: all, control: true, configure: true, onList: () => {} }));
  text = page.textContent;
  assert.ok(!text.includes('Your stars'), text);
  const folks = page.all((n) => n.is('lmore-stars-folk')).map((n) => n.textContent);
  assert.equal(folks.length, 2, text);
  assert.ok(folks[0].includes('Mia') && folks[0].endsWith('7') && folks[1].includes('Leo') && folks[1].endsWith('3'), folks.join(' | '));
  assert.ok(text.includes('Mia asks for Ice cream (5 ★)'), text);
  assert.equal(buttons(page, 'Yes').length, 1);
});

test('a request given and the last stars spent leave the list of chores: the answer without them is what it shows', async () => {
  const todo = await load('/src/lists/todo/TodoView.tsx');
  // Mia's 5 stars and her request for the ice cream of 5, given by a parent; the core's answer has neither left.
  answers((method, path) => {
    if (path === '/people') return people;
    if (method === 'POST' && path === '/lists/d_chores/claims/cl_one') return chores();
    return {};
  });
  await system.loadPeople(true);
  system.session.value = { person: { id: 'u_amy', name: 'Amy' }, rights: { home: 'configure' } };
  const list = chores({ u_mia: 5 }, [{ id: 'cl_one', person: 'u_mia', reward: 'rw_ice', at: '2026-11-28T17:00:00Z' }]);
  const device = { id: 'd_chores', name: 'Chores', module: 'lists', kind: 'list', place: null, parts: [] };
  const page = await draw(h(todo.TodoView, { device, control: true, kind: 'chores', items: [], changed: () => {}, got: () => {}, list }));
  let text = page.textContent;
  assert.ok(text.includes('Mia asks for Ice cream (5 ★)'), text);
  assert.equal(page.all((n) => n.is('lmore-stars-folk')).length, 1, text);
  buttons(page, 'Yes')[0].click();
  await settle();
  text = page.textContent;
  assert.ok(!text.includes('asks for'), `the request stays: ${text}`);
  assert.equal(page.all((n) => n.is('lmore-stars-folk')).length, 0, `Mia's spent stars stay: ${text}`);
  assert.ok(text.includes('Ice cream'), 'the reward itself is still there');
});

test('Ask for it, Give, Not now and Take back are 44 px targets on a touch screen and on a wall panel', async () => {
  const { readFileSync } = await import('node:fs');
  const css = readFileSync(new URL('../src/lists/more/more.css', import.meta.url), 'utf8');
  const coarse = /@media \(pointer: coarse\) \{([\s\S]*?\})\s*\}/.exec(css)?.[1] ?? '';
  assert.match(coarse, /\.lmore-rewards \.btn-sm \{\s*min-block-size: var\(--tap\);/, 'on a coarse pointer');
  assert.match(css, /\n\.is-panel \.lmore-rewards \.btn-sm \{\s*min-block-size: var\(--tap\);/, 'on a wall panel');
  // The rule reaches each of the four: small buttons inside the rewards' section.
  answers((_method, path) => (path === '/people' ? people : {}));
  await system.loadPeople(true);
  const inRewards = (b) => {
    for (let x = b; x; x = x.parentNode) if (x.is?.('lmore-rewards')) return true;
    return false;
  };
  const claim = [{ id: 'cl_one', person: 'u_mia', reward: 'rw_ice', at: '2026-11-28T17:00:00Z' }];
  system.session.value = { person: { id: 'u_amy', name: 'Amy' }, rights: { home: 'configure' } };
  const parent = await draw(h(rewards.Rewards, { list: chores({ u_mia: 7 }, claim), control: true, configure: true, onList: () => {} }));
  system.session.value = { person: { id: 'u_mia', name: 'Mia' }, rights: { home: 'control' } };
  const child = await draw(h(rewards.Rewards, { list: chores({ u_mia: 12 }, claim), control: true, configure: false, onList: () => {} }));
  for (const [page, text] of [
    [parent, 'Yes'],
    [parent, 'Not now'],
    [child, 'Take back'],
    [child, 'Ask for it'],
  ]) {
    const b = buttons(page, text);
    assert.equal(b.length, 1, `${text}: ${page.textContent}`);
    assert.ok(b[0].is('btn-sm') && inRewards(b[0]), text);
  }
});
