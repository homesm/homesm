// A setting that could not be read is not an empty one (kit/unread.tsx): it is
// said, with Try again, and nothing on the page can save an empty one over
// what the hub keeps. And an answer to what was asked before, coming late,
// does not stand for what is asked now.
import assert from 'node:assert/strict';
import { h, render } from 'preact';
import { after, beforeEach, test } from 'node:test';
import { answers, done, draw, load, refused, requests, settle } from './harness.mjs';

after(done);

const button = (page, name) => page.all((n) => n.localName === 'button' && n.textContent.trim() === name)[0];
const saved = () => requests.filter((r) => r.method !== 'GET');
const notRead = /This could not be read, so it is not shown here/;

beforeEach(() => (requests.length = 0));

const chat = (id, features) => ({ id, module: 'telegram', name: id, kind: 'service', availability: 'online', parts: [{ id: 'main', kind: 'service', capabilities: [{ capability: 'messaging', features }] }] });

async function signedIn() {
  const { session } = await load('/src/state/system.ts');
  const { devices } = await load('/src/state/live.ts');
  session.value = { person: { id: 'u_amy', name: 'Amy' }, rights: { home: 'administer' } };
  devices.value = [chat('d_family', ['commands']), chat('d_work', [])];
}

test("a person's channels that could not be read show no switch; read again, turning one on keeps the other", async () => {
  await signedIn();
  const { ChannelsCard } = await load('/src/pages/channels.tsx');
  answers(() => refused(500, 'internal'));
  const page = await draw(h(ChannelsCard, {}));
  assert.match(page.textContent, notRead);
  const switches = () => page.all((n) => n.attributes.role === 'switch' || n.attributes.type === 'checkbox');
  assert.equal(switches().length, 0, 'nothing to press while they are not known');
  answers((method, _path, body) => (method === 'PUT' ? body : { channels: [{ device: 'd_family', part: 'main' }] }));
  button(page, 'Try again').click();
  await settle();
  assert.equal(switches().length, 2, page.textContent);
  const work = switches()[1];
  work.checked = true;
  work.fire(work.listeners.change ? 'change' : 'click');
  await settle();
  assert.deepEqual(saved().map((r) => r.body), [{ channels: [{ device: 'd_family', part: 'main' }, { device: 'd_work', part: 'main' }] }]);
});

test('commands in a chat that could not be read cannot be added to', async () => {
  await signedIn();
  const { BotCommandsCard } = await load('/src/pages/channels.tsx');
  answers((_method, path) => (path.endsWith('/commands') ? refused(500, 'internal') : path.endsWith('/channels') ? { channels: [{ device: 'd_family', part: 'main' }] } : []));
  const page = await draw(h(BotCommandsCard, {}));
  assert.match(page.textContent, notRead);
  assert.ok(button(page, 'Try again'), page.textContent);
  assert.ok(!button(page, 'Add'), page.textContent);
});

test("a to-do item's note and steps that could not be read are neither shown nor saved", async () => {
  await signedIn();
  const { ItemSheet } = await load('/src/lists/todo/ItemSheet.tsx');
  const { ItemMore } = await load('/src/lists/more/parts.tsx');
  const item = { id: 'i_1', text: 'Paint the door', position: 1, has_note: true, steps: { done: 0, all: 2 } };
  answers((method, path, body) => (method === 'PATCH' ? { ...item, ...body } : path.includes('/items/') ? refused(500, 'internal') : []));
  const page = await draw(h(ItemSheet, { list: 'd_list', kind: 'todo', item, onClose() {}, onDone() {}, onRemove: async () => {} }));
  assert.match(page.textContent, notRead);
  assert.equal(page.all((n) => n.localName === 'textarea').length, 0, 'no empty note to write in');
  page.all((n) => n.localName === 'input')[0].fire('input', { target: { value: 'Paint the gate' }, currentTarget: { value: 'Paint the gate' } });
  await settle();
  page.all((n) => n.localName === 'form')[0].fire('submit');
  await settle();
  assert.deepEqual(saved().map((r) => r.body), [{ text: 'Paint the gate' }]);
  let collect;
  const more = await draw(h(ItemMore, { list: 'd_list', kind: 'todo', item, register: (c) => (collect = c), onItem() {} }));
  assert.match(more.textContent, notRead);
  assert.deepEqual(collect(), {}, 'and the steps stay as the hub has them');
});

test('an answer to what was asked before does not stand for what is asked now', async () => {
  const { useRead } = await load('/src/kit/unread.tsx');
  const answer = {};
  const Of = ({ id }) => useRead(() => new Promise((yes) => (answer[id] = yes)), [id]).data ?? 'reading';
  const page = await draw(h(Of, { id: 'fr' }));
  render(h(Of, { id: 'de' }), page);
  await settle();
  answer.de('Germany');
  await settle();
  answer.fr('France');
  await settle();
  assert.equal(page.textContent, 'Germany');
});

test("a country chosen after another shows its own holidays, whichever answer comes last", async () => {
  await signedIn();
  const { WorkdayForm } = await load('/src/pages/workday.tsx');
  const answer = {};
  const year = (name) => ({ year: 2030, days: [{ date: '2030-01-01', name, kind: 'public', day_off: true }] });
  answers((_method, path) => (path === '/holidays' ? { countries: [{ id: 'FR', regions: [] }, { id: 'DE', regions: [] }] } : new Promise((yes) => (answer[/holidays\/(\w\w)/.exec(path)[1]] = yes))));
  const page = await draw(h(WorkdayForm, { s: { country: 'FR' }, set() {} }));
  render(h(WorkdayForm, { s: { country: 'DE' }, set() {} }), page);
  await settle();
  answer.DE(year('Neujahr'));
  await settle();
  answer.FR(year('Nouvel An'));
  await settle();
  assert.match(page.textContent, /Neujahr/);
  assert.doesNotMatch(page.textContent, /Nouvel An/);
});

test("a person's page shows nothing of the person whose page was open before, however late their answer", async () => {
  await signedIn();
  const { PersonPage } = await load('/src/people/PersonPage.tsx');
  const { people } = await load('/src/state/system.ts');
  people.value = [{ id: 'u_eva', name: 'Eva' }, { id: 'u_paula', name: 'Paula' }];
  const answer = {};
  const settings = (own_location) => ({ tracking: true, share: 'home', leave_delay: 'PT5M', sources: [], role: 'resident', own_location });
  answers((_method, path) => {
    const of = /^\/people\/(\w+)\/presence$/.exec(path)?.[1];
    if (of) return new Promise((yes) => (answer[of] = yes));
    if (path === '/people') return people.value;
    if (path === '/presence') return { people: [] };
    if (/\/(channels|commands)$/.test(path)) return { channels: [], commands: [] };
    return /^\/people\/u_\w+$/.test(path) ? people.value.find((p) => path.endsWith(p.id)) : [];
  });
  const page = await draw(h(PersonPage, { params: { id: 'u_eva' } }));
  render(h(PersonPage, { params: { id: 'u_paula' } }), page);
  await settle();
  const sources = () => page.all((n) => n.is('source-row')).length;
  answer.u_paula(settings(false));
  await settle();
  answer.u_eva(settings(true));
  await settle();
  assert.match(page.textContent, /Paula/);
  assert.equal(sources(), 0, page.textContent.slice(0, 600));
});
