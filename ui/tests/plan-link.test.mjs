// A link to the Plan page names a floor and a network (`/plan?floor=…&net=…`, docs/development/ui.md, "The plan page"):
// the network is drawn once its floor shows, and another floor starts with none.
import assert from 'node:assert/strict';
import { after, before, test } from 'node:test';
import { h } from 'preact';
import { answers, done, draw, load, settle } from './harness.mjs';

globalThis.ResizeObserver = class {
  observe() {}
  disconnect() {}
};
globalThis.location.search = '?floor=p_up&net=zigbee';

const lamp = (id, place) => ({ id, name: id, place, module: 'zb', network: 'zigbee', availability: 'online', parts: [{ id: 'main', name: 'Lamp', capabilities: [{ capability: 'on_off' }] }] });
const item = (device, x) => ({ id: `i_${device}`, device, x, y: 100 });
const PLAN = { v: 1, rooms: [], walls: [{ id: 'w1', points: [[0, 0], [900, 0]], thick: 10 }], openings: [], furniture: [], labels: [], voids: [] };
let page;
const drawn = () => page.all((n) => n.is('plan-net-line')).length;

before(async () => {
  const live = await load('/src/state/live.ts');
  const system = await load('/src/state/system.ts');
  system.setSystem({ name: 'Home', home: 'p_home', version: '0', time_zone: 'UTC' });
  system.session.value = { person: { id: 'u_amy', name: 'Amy' }, rights: { home: 'administer' } };
  live.places.value = [
    { id: 'p_home', name: 'Home', type: 'home' },
    { id: 'p_up', name: 'Upstairs', type: 'floor', parent: 'p_home', order: 1 },
    { id: 'p_down', name: 'Downstairs', type: 'floor', parent: 'p_home', order: 0 },
  ];
  live.devices.value = [lamp('d_a', 'p_up'), lamp('d_b', 'p_up'), lamp('d_c', 'p_down')];
  answers((_method, path) => {
    const floor = /^\/places\/(\w+)\/plan$/.exec(path)?.[1];
    return floor ? { ...PLAN, items: floor === 'p_up' ? [item('d_a', 200), item('d_b', 600)] : [item('d_c', 300)] } : {};
  });
  const { PlanPage } = await load('/src/plan/PlanPage.tsx');
  page = await draw(h(PlanPage, {}));
  await settle();
});
after(done);

test('the network a link names is drawn on its floor, and not on another', async () => {
  assert.equal(drawn(), 2);
  page.all((n) => n.localName === 'button' && n.textContent === 'Downstairs')[0].click();
  await settle();
  assert.equal(drawn(), 0);
  page.all((n) => n.localName === 'button' && n.textContent === 'Upstairs')[0].click();
  await settle();
  assert.equal(drawn(), 0);
});
