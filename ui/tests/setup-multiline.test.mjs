// A set-up form's text of several lines (module protocol, "Steps", format
// `multiline`): a text area in a fixed-width font, about 10 lines, without
// spell checking, correction or capitals of its own; its line ends are sent
// as typed; its length is counted in Unicode characters (code points), as
// every string field's is; and like a secret it is never shown again once
// it is sent, not when the module answers with the same form nor after an
// error step; nor is a secret's. Both stay in place when the answer did not
// reach the module (no connection, the core refused it), to be sent again.
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { after, before, test } from 'node:test';
import { h } from 'preact';
import { answers, done, draw, load, module_, refused, requests, settle } from './harness.mjs';

let live;
before(async () => {
  live = await load('/src/state/live.ts');
  live.modules.value = [module_({ id: 'wireguard', name: 'WireGuard VPN' })];
});
after(done);

const form = {
  type: 'object',
  required: ['config'],
  order: ['config', 'name'],
  properties: {
    config: { type: 'string', title: 'Configuration', description: 'The text of the .conf file.', format: 'multiline', minLength: 2, maxLength: 4096 },
    name: { type: 'string', title: 'Name', maxLength: 4 },
    psk: { type: 'string', title: 'Preshared key', format: 'password' },
  },
};
const formStep = (text) => ({ flow_id: 'f_1', step: { kind: 'form', title: 'Paste the configuration from your server', text, form } });
// Made up for the test: no real key.
const CONF = '[Interface]\r\nPrivateKey = bm90IGEga2V5LCBqdXN0IGEgdGVzdCB2YWx1ZSAxMjM=\r\nAddress = 10.8.0.2/24\n\n[Peer]\nEndpoint = vpn.example.org:51820\n';

async function opened() {
  const { SetupFlow } = await load('/src/pages/SetupFlow.tsx');
  const page = await draw(h(SetupFlow, { module: 'wireguard', flow: 'connect', title: 'Set up', onClose() {} }));
  return {
    page,
    area: () => page.all((n) => n.localName === 'textarea')[0],
    input: () => page.all((n) => n.localName === 'input')[0],
    secret: () => page.all((n) => n.localName === 'input')[1],
    form: () => page.all((n) => n.localName === 'form')[0],
    errors: () => page.all((n) => n.is('field-error')).map((n) => n.textContent),
  };
}

const type = async (el, value) => {
  el.value = value;
  el.fire('input');
  await settle(20);
};

test('a multiline field is a text area of 10 lines, fixed-width, with no spell checking, correction or capitals, and no native length limit', async () => {
  answers(() => formStep());
  const { area, input, page } = await opened();
  const a = area();
  assert.ok(a, page.textContent);
  assert.ok(a.is('input-lines'), a.attributes.class);
  assert.equal(a.rows ?? Number(a.attributes.rows), 10);
  assert.equal(a.spellcheck, false);
  assert.equal(a.attributes.autocorrect, 'off');
  assert.equal(a.autocapitalize ?? a.attributes.autocapitalize, 'off');
  // A native maxlength counts UTF-16 units and would cut a text the contract allows: none, here or on a line field.
  // Preact sets it as a property where the element has one and else as an attribute under the name written (maxLength).
  const native = (el) => el.maxLength ?? el.attributes.maxLength ?? el.attributes.maxlength;
  assert.equal(native(a), undefined);
  assert.equal(native(input()), undefined);
  assert.ok(page.textContent.includes('The text of the .conf file.'));
  // Fixed-width, wrapped within its width and scrolling inside itself: never wider than the page.
  const css = readFileSync(new URL('../src/styles/kit.css', import.meta.url), 'utf8');
  const rule = css.match(/textarea\.input-lines \{[^}]*\}/)?.[0] ?? '';
  assert.match(rule, /font-family: var\(--font-mono\);/);
  assert.match(rule, /overflow-wrap: anywhere;/);
  assert.match(rule, /max-inline-size: 100%;/);
});

test('its line ends are sent as typed, and the text and the secret are gone once sent, also when the module asks again', async () => {
  answers(() => formStep());
  const { area, input, secret, form, page } = await opened();
  await type(area(), CONF);
  await type(input(), 'hub');
  assert.equal(secret().attributes.type ?? secret().type, 'password');
  await type(secret(), 'made-up-psk');
  requests.length = 0;
  answers(() => formStep('That configuration has no [Peer]. Paste the whole file.'));
  form().fire('submit');
  await settle();
  const sent = requests.find((r) => r.method === 'POST' && r.path === '/setup/f_1/step');
  assert.deepEqual(sent.body, { input: { config: CONF, name: 'hub', psk: 'made-up-psk' } });
  // The same form again, with the module's problem: neither the pasted text nor the secret is put back
  // (the secret's eye would show it); the other field stays.
  assert.ok(page.textContent.includes('That configuration has no [Peer].'), page.textContent);
  assert.equal(area().value, '');
  assert.equal(secret().value, '');
  assert.equal(input().value, 'hub');
  // Nothing says it is missing until the person sends again.
  assert.equal(page.all((n) => n.is('field-error')).length, 0);
});

test('when the answer does not reach the module, the text and the secret stay to be sent again', async () => {
  answers(() => formStep());
  const { area, secret, form, page } = await opened();
  await type(area(), CONF);
  await type(secret(), 'made-up-psk');
  // The core refuses (the conversation ended meanwhile), then the connection is gone.
  for (const failure of [() => refused(503, 'module_unavailable'), () => Promise.reject(new TypeError('Failed to fetch'))]) {
    answers(failure);
    form().fire('submit');
    await settle();
    assert.ok(page.all((n) => n.getAttribute('role') === 'alert').length > 0, page.textContent);
    assert.equal(area().value, CONF);
    assert.equal(secret().value, 'made-up-psk');
    assert.equal(page.all((n) => n.is('field-error')).length, 0);
  }
  // Sent again once the module can be reached: it arrives whole, and is gone after.
  requests.length = 0;
  answers(() => formStep('Try once more.'));
  form().fire('submit');
  await settle();
  assert.deepEqual(requests.find((r) => r.path === '/setup/f_1/step')?.body, { input: { config: CONF, psk: 'made-up-psk' } });
  assert.equal(area().value, '');
  assert.equal(secret().value, '');
});

// The error step takes the form away, and Back draws a new one: this shows that nothing is carried across
// (no copy kept beside the form) and that the text is nowhere on the page; the clearing itself is shown by the test of the same form again.
test('after an error step and Back, the form is empty again', async () => {
  answers(() => formStep());
  const { area, form, page } = await opened();
  await type(area(), CONF);
  answers(() => ({ flow_id: 'f_1', step: { kind: 'error', title: 'Not saved', text: 'The configuration could not be read.' } }));
  form().fire('submit');
  await settle();
  assert.ok(page.textContent.includes('The configuration could not be read.'));
  assert.equal(area(), undefined);
  answers(() => formStep());
  page.all((n) => n.localName === 'button' && n.textContent === 'Back')[0].click();
  await settle();
  assert.equal(area().value, '');
  assert.ok(!page.textContent.includes('PrivateKey'), page.textContent);
});

test('a number’s limits are checked in the UI’s words, not the browser’s, and a secret’s eye says what it shows', async () => {
  const numbers = {
    type: 'object',
    required: ['keepalive'],
    properties: {
      keepalive: { type: 'integer', title: 'Keepalive (seconds)', minimum: 5, maximum: 60, default: 25 },
      key: { type: 'string', title: 'Preshared key', format: 'password' },
      big: { type: 'number', title: 'Big', minimum: 1000.5 },
    },
  };
  answers(() => ({ flow_id: 'f_1', step: { kind: 'form', title: 'Settings', form: numbers } }));
  const { page, input, form, errors } = await opened();
  // The browser's own check is off: it would answer "Value must be less than or equal to 60."
  const f = form();
  assert.ok(f.noValidate === true || 'noValidate' in f.attributes || 'novalidate' in f.attributes, JSON.stringify(f.attributes));
  const big = page.all((n) => n.localName === 'input')[2];
  await type(input(), '61');
  await type(big, '7');
  requests.length = 0;
  form().fire('submit');
  await settle(20);
  assert.deepEqual(errors(), ['At most 60.', 'At least 1,000.5.']);
  assert.equal(requests.filter((r) => r.path === '/setup/f_1/step').length, 0);
  await type(input(), '4');
  form().fire('submit');
  await settle(20);
  assert.equal(errors()[0], 'At least 5.');
  const eye = page.all((n) => n.is('input-reveal'))[0];
  assert.equal(eye.attributes['aria-label'], 'Show what is typed');
});

test('lengths are counted in Unicode characters, not UTF-16 units', async () => {
  const { characters } = await load('/src/pages/SetupFlow.tsx');
  assert.equal(characters('😀'), 1);
  assert.equal(characters('a😀\r\n'), 4);
  answers(() => formStep());
  const { area, input, form, errors } = await opened();
  // 4,096 characters beyond the first plane: 8,192 UTF-16 units, and allowed.
  const most = '😀'.repeat(4096);
  await type(area(), most);
  await type(input(), '🏠🏠🏠🏠');
  requests.length = 0;
  form().fire('submit');
  await settle();
  assert.deepEqual(errors(), []);
  assert.equal(requests.find((r) => r.path === '/setup/f_1/step')?.body.input.config, most);
  // One more is one too many; one such character is fewer than two.
  await type(area(), most + '😀');
  form().fire('submit');
  await settle(20);
  // Written as the person's region writes numbers, as a module's hint writes it.
  assert.deepEqual(errors(), ['At most 4,096 characters.']);
  await type(area(), '😀');
  await type(input(), '🏠🏠🏠🏠🏠');
  form().fire('submit');
  await settle(20);
  assert.deepEqual(errors(), ['At least 2 characters.', 'At most 4 characters.']);
});
