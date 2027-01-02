// A request whose body stopped arriving for half a minute (the API's
// `408 body_stopped`) has a text of its own, an upload's own text where a
// file was sent, and is never taken for a conversation that ended by itself:
// the error is said and the answer stays to be sent again. In the
// description editor's conversation, where an answer refused `bad_request`
// is one that ended and starts a new conversation, such an error starts no
// new conversation: a step of trying a description, and the description
// sent to be saved, each refused so, start none.
import assert from 'node:assert/strict';
import { after, before, test } from 'node:test';
import { h } from 'preact';
import { answers, done, draw, load, module_, refused, requests, settle } from './harness.mjs';

const STOPPED = 'Nothing more of the request arrived for half a minute. Check the connection and try again.';

let live;
before(async () => {
  live = await load('/src/state/live.ts');
  live.modules.value = [module_({ id: 'wireguard', name: 'WireGuard VPN' }), module_({ id: 'described', name: 'Described devices' })];
});
after(done);

test('a body that stopped arriving is said as such, and as an upload where a file was sent', async () => {
  const { ApiError } = await load('/src/api/client.ts');
  const { errorText } = await load('/src/state/errors.ts');
  const stopped = new ApiError(408, 'body_stopped');
  assert.equal(errorText(stopped), STOPPED);
  assert.equal(errorText(stopped, true), 'Nothing more of the upload arrived for half a minute. Try again.');
  assert.equal(errorText(new ApiError(400, 'bad_request'), true), 'That request was not understood.');
});

test('a described device conversation that ended by itself is not a body that stopped', async () => {
  const { ApiError } = await load('/src/api/client.ts');
  const { ended } = await load('/src/describe/flow.ts');
  assert.equal(ended(new ApiError(400, 'bad_request')), true);
  assert.equal(ended(new ApiError(408, 'body_stopped')), false);
});

test('a set-up step whose body stopped arriving is said, and its answer stays', async () => {
  const form = { type: 'object', required: ['name'], order: ['name'], properties: { name: { type: 'string', title: 'Name' } } };
  answers(() => ({ flow_id: 'f_1', step: { kind: 'form', title: 'Name it', form } }));
  const { SetupFlow } = await load('/src/pages/SetupFlow.tsx');
  const page = await draw(h(SetupFlow, { module: 'wireguard', flow: 'connect', title: 'Set up', onClose() {} }));
  const input = page.all((n) => n.localName === 'input')[0];
  input.value = 'hub';
  input.fire('input');
  await settle(20);
  answers(() => refused(408, 'body_stopped'));
  page.all((n) => n.localName === 'form')[0].fire('submit');
  await settle();
  assert.ok(page.textContent.includes(STOPPED), page.textContent);
  assert.equal(page.all((n) => n.localName === 'input')[0].value, 'hub');
});

/**
 * The described-devices module's `describe` conversation as the editor speaks it: a conversation for the
 * list (`f_list`), then one for each new start (`f_new1`, …); a new description's form, the check with Try
 * and Save, and Try's settings form. `stalled` names the answer refused as a body that stopped arriving.
 */
function describeModule(stalled) {
  let started = 0;
  return (method, path, body) => {
    if (method === 'POST' && path === '/modules/described/setup') {
      const flow_id = started++ ? `f_new${started - 1}` : 'f_list';
      return { flow_id, step: { kind: 'choice', title: 'Descriptions', choices: [] } };
    }
    const at = /^\/setup\/([^/]+)\/step$/.exec(path);
    if (method !== 'POST' || !at) return {};
    const flow_id = at[1];
    const input = body?.input ?? {};
    if (stalled in input) return refused(408, 'body_stopped');
    if (input.choice === 'new') return { flow_id, step: { kind: 'form', title: 'Description', form: { type: 'object', properties: { document: { type: 'string' } } } } };
    if ('document' in input) return { flow_id, step: { kind: 'choice', title: 'Checked', choices: [{ id: 'try', title: 'Try' }, { id: 'save', title: 'Save' }] } };
    if (input.choice === 'try') {
      const form = { type: 'object', required: ['host'], order: ['host'], properties: { host: { type: 'string', title: 'Address' } } };
      return { flow_id, step: { kind: 'form', title: 'Settings', form } };
    }
    return {};
  };
}

/** The descriptions page with a new description open in the editor. */
async function editor() {
  const { DescriptionsPage } = await load('/src/describe/DescriptionsPage.tsx');
  const page = await draw(h(DescriptionsPage, {}));
  button(page, 'New description').click();
  await settle();
  return page;
}

const button = (at, text) => {
  const b = at.all((n) => n.localName === 'button' && n.textContent === text)[0];
  assert.ok(b, `a button "${text}" in ${at.textContent}`);
  return b;
};

test('a step of trying a description whose body stopped arriving is said, and no new conversation starts', async () => {
  answers(describeModule('host'));
  const page = await editor();
  button(page, 'Try on a device').click();
  await settle();
  const dialog = page.all((n) => n.localName === 'dialog')[0];
  assert.ok(dialog?.textContent.includes('Address'), page.textContent);
  const input = dialog.all((n) => n.localName === 'input')[0];
  input.value = 'plug.local';
  input.fire('input');
  await settle(20);
  requests.length = 0;
  dialog.all((n) => n.localName === 'form')[0].fire('submit');
  await settle();
  assert.deepEqual(
    requests.map((r) => `${r.path} ${Object.keys(r.body?.input ?? {})}`),
    ['/setup/f_list/step host'],
    'the step was sent once, and no new conversation was started',
  );
  assert.ok(dialog.textContent.includes(STOPPED), dialog.textContent);
  assert.equal(dialog.all((n) => n.localName === 'input')[0].value, 'plug.local');
});

test('a description sent to be saved whose body stopped arriving is said, and no new conversation starts', async () => {
  const { toasts } = await load('/src/state/toasts.ts');
  answers(describeModule('document'));
  const page = await editor();
  requests.length = 0;
  button(page, 'Save').click();
  await settle();
  assert.deepEqual(
    requests.map((r) => `${r.path} ${Object.keys(r.body?.input ?? {})}`),
    ['/setup/f_list/step choice', '/setup/f_list/step document'],
    'the description was sent once, and no new conversation was started',
  );
  const said = toasts.value.at(-1);
  assert.equal(said?.text, 'The description could not be saved.');
  assert.equal(said?.detail, STOPPED);
});
