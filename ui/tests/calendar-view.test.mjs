// The person's calendar view (docs/development/ui.md, "The Calendar tab", Coming back): while the hub's could not be read
// the defaults show, and are never saved over it; a change made meanwhile is made on what the hub has, once it is read.
import assert from 'node:assert/strict';
import { after, before, test } from 'node:test';
import { answers, done, load, refused, requests, settle } from './harness.mjs';

const theirs = { format: 1, sets: [{ id: 'family', name: 'Family', calendars: [] }, { id: 'gym', name: 'Gym', calendars: ['c_gym'] }], settings: { event_minutes: 30 }, last: { layout: 'day_grid', span: 31 } };
let store;
let toasts;
let hub = theirs;
let reads;
const sent = () => requests.map((r) => r.method);
/** A change is saved 1.5 s after it. */
const later = () => settle(1700);
const numbers = (on) => (v) => ({ ...v, settings: { ...v.settings, week_numbers: on } });

before(async () => {
  store = await load('/src/calendar/store.ts');
  ({ toasts } = await load('/src/state/toasts.ts'));
  answers((method, path, body) => {
    if (path !== '/calendar/view') return [];
    if (method === 'PUT') return (hub = body);
    return reads ? hub : refused(503, 'service_unavailable');
  });
});
after(done);

test('the defaults shown while the view could not be read are not saved, and the change waits', async () => {
  await store.readView();
  assert.deepEqual(store.view.value.sets.map((s) => s.id), ['family']);
  requests.length = 0;
  store.setView(numbers(true));
  assert.equal(store.settings().week_numbers, true, 'shown at once');
  await later();
  assert.deepEqual(sent(), ['GET'], 'read again before the save, and nothing saved');
  assert.equal(toasts.value.length, 1, 'which is said');
  assert.deepEqual(hub, theirs);
});

test('once it is read, every change made meanwhile is made on what the hub has', async () => {
  reads = true;
  requests.length = 0;
  store.setView((v) => ({ ...v, settings: { ...v.settings, second_zone: 'Europe/Paris' } }));
  await later();
  assert.deepEqual(sent(), ['GET', 'PUT']);
  assert.deepEqual(hub, { ...theirs, settings: { event_minutes: 30, week_numbers: true, second_zone: 'Europe/Paris' } });
  assert.deepEqual(store.view.value, hub);
  // Known from now on: a change is sent without reading.
  requests.length = 0;
  store.setView(numbers(false));
  await later();
  assert.deepEqual(sent(), ['PUT']);
  assert.deepEqual(hub.sets, theirs.sets);
});

test('a change stays when the view is read again before it is saved', async () => {
  store.setView(numbers(true));
  await store.readView(true);
  assert.equal(store.settings().week_numbers, true);
  await later();
  assert.equal(hub.settings.week_numbers, true);
});
