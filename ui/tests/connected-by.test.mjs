// How a device is connected, in words, on the Devices page and on the device's own (`wayOf`, pages/add/connect.ts): the
// network it is on, else its module's way; a service of a module that has several ways is an online service.
import assert from 'node:assert/strict';
import { after, before, test } from 'node:test';
import { done, load } from './harness.mjs';

const module = (id, connects, networks = []) => ({ id, name: id, enabled: true, state: 'running', connects, networks });
const device = (id, module_, more = {}) => ({ id, name: id, kind: 'other', module: module_, availability: 'online', parts: [], ...more });
const MODULES = [
  module('several', ['zigbee', 'bluetooth', 'lan'], [{ id: 'zb', name: 'Zigbee', type: 'zigbee' }, { id: 'ble', name: 'Bluetooth', type: 'bluetooth' }]),
  module('radio', ['zigbee', 'service'], [{ id: 'main', name: 'Zigbee', type: 'zigbee' }]),
  module('server', ['lan']),
  module('weather', ['service']),
  module('helpers', ['home']),
];
let connectedBy;

before(async () => {
  (await load('/src/state/live.ts')).modules.value = MODULES;
  ({ connectedBy } = await load('/src/pages/DevicesList.tsx'));
});
after(done);

test('a service of a module that has several ways is an online service, never its first way', () => {
  assert.equal(connectedBy(device('d_weather', 'several', { service: true })), 'Online service');
  assert.equal(connectedBy(device('d_plug', 'several')), 'Zigbee');
  // Nor on the one network that module has.
  assert.equal(connectedBy(device('d_price', 'radio', { service: true })), 'Online service');
  assert.match(connectedBy(device('d_bulb', 'radio')), /Zigbee/);
});

test('a service of a module with one way is connected that way', () => {
  assert.equal(connectedBy(device('d_model', 'server', { service: true })), 'Wi-Fi or cable');
  assert.equal(connectedBy(device('d_forecast', 'weather', { service: true })), 'Online service');
});

test('a network a service names is said, and what HomeSM keeps itself is connected no way', () => {
  assert.match(connectedBy(device('d_cloud', 'several', { service: true, network: 'ble' })), /Bluetooth/);
  assert.equal(connectedBy(device('d_timer', 'helpers')), undefined);
  assert.equal(connectedBy(device('d_gone', 'nowhere', { service: true })), undefined);
});
