// Settings › Connection's connection tools (docs/development/ui.md,
// "Settings › Connection"): a card for each of Tailscale, WireGuard VPN and
// Dynamic DNS whose module the core lists, in that order; none for a module
// it does not list. Each says what it is for, its network's line, its state
// (a module that cannot start with the core's reason), the switch for an
// administrator and the conversations the module offers for its network, in
// the module's order and in the UI's own words, for people who may change
// settings; a finished conversation leaves the person on the page.
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { after, before, test } from 'node:test';
import { h } from 'preact';
import { answers, done, draw, everyLanguage, load, module_, settle } from './harness.mjs';

let live, system;

before(async () => {
  live = await load('/src/state/live.ts');
  system = await load('/src/state/system.ts');
  system.setSystem({ name: 'Home', version: '0', setup_needed: false, safe_mode: false, time_zone: 'UTC', languages: ['en'] });
});
after(done);

const as = (right) => (system.session.value = { person: { id: 'u_amy', name: 'Amy' }, rights: { home: right } });
const flows = (ids) => ids.map((id) => ({ id, title: `${id[0].toUpperCase()}${id.slice(1)} (module’s title)` }));

// The conversations as the modules list them: their titles are the modules' English, which the page does not show.
const tailscale = module_({
  id: 'tailscale',
  name: 'Tailscale',
  setup_flows: flows(['connect', 'settings', 'logout']),
  networks: [{ id: 'tailnet', title: 'Tailnet', state: 'running', detail: 'homesm-hub · 100.64.0.7', setup: ['settings', 'logout'] }],
});
// The module's order, which is not the alphabet's: the page keeps it.
const wireguard = module_({
  id: 'wireguard',
  name: 'WireGuard VPN',
  setup_flows: flows(['connect', 'settings', 'key', 'forget']),
  networks: [{ id: 'tunnel', state: 'running', detail: 'Connected to vpn.example.org:51820', setup: ['connect', 'settings', 'key', 'forget'] }],
});
const ddns = module_({
  id: 'ddns',
  name: 'Dynamic DNS',
  setup_flows: flows(['connect', 'settings', 'update', 'forget']),
  networks: [{ id: 'name', state: 'running', detail: 'myhome.example.org points to 203.0.113.7, updated 5 minutes ago', setup: ['connect', 'settings', 'update', 'forget'] }],
});
const other = module_({ id: 'mqtt', name: 'MQTT', networks: [{ id: 'broker', state: 'running', detail: 'broker.example.org' }] });

async function page(list) {
  live.modules.value = list;
  const { ConnectionTools } = await load('/src/pages/Connections.tsx');
  return draw(h(ConnectionTools, {}));
}

/** Each card as a person reads it: title, state, what it is for, the row's title and line, a switch, the buttons. */
const cards = (at) =>
  at
    .all((n) => n.localName === 'section' && n.is('card'))
    .map((c) => ({
      title: c.all((n) => n.is('card-title'))[0]?.textContent,
      state: c.all((n) => n.is('pill'))[0]?.textContent,
      tone: c.all((n) => n.is('pill'))[0]?.attributes.class,
      text: c.all((n) => n.localName === 'p')[0]?.textContent,
      row: c.all((n) => n.is('row-title'))[0]?.textContent,
      line: c.all((n) => n.is('row-sub'))[0]?.textContent,
      switch: c.all((n) => n.getAttribute('role') === 'switch').length > 0,
      buttons: c.all((n) => n.localName === 'button' && n.is('btn')).map((b) => b.textContent),
      icon: c.all((n) => n.localName === 'path')[0]?.attributes.d,
    }));

test('a card for each connection tool the core lists, in the page’s order, with the module’s conversations in its order', async () => {
  as('administer');
  const all = cards(await page([ddns, other, wireguard, tailscale]));
  assert.equal(all.length, 3);
  const [ts, wg, dd] = all;
  const { icon: _i, tone: _t, ...said } = ts;
  assert.deepEqual(said, {
    title: 'Tailscale',
    state: 'Connected',
    text: 'Puts this machine on a tailnet, so that people and devices signed in to the same tailnet reach HomeSM from anywhere, as the tailnet’s rules allow.',
    row: 'On a tailnet',
    line: 'homesm-hub · 100.64.0.7',
    switch: true,
    buttons: ['Change what this machine offers on the tailnet', 'Disconnect from the tailnet'],
  });
  assert.equal(wg.title, 'WireGuard VPN');
  assert.equal(wg.state, 'Connected');
  assert.match(wg.text, /^Reach HomeSM through your own WireGuard server/);
  assert.equal(wg.row, 'Through your WireGuard server');
  assert.equal(wg.line, 'Connected to vpn.example.org:51820');
  assert.ok(wg.switch);
  assert.deepEqual(wg.buttons, ['Set up', 'Change the settings', 'Show this machine’s public key', 'Forget the settings and keys']);
  assert.equal(dd.title, 'Dynamic DNS');
  assert.equal(dd.state, 'Up to date');
  assert.match(dd.text, /^Keeps a name, such as myhome\.duckdns\.org, pointing at your home’s internet address/);
  assert.equal(dd.row, 'Your home’s name');
  assert.equal(dd.line, 'myhome.example.org points to 203.0.113.7, updated 5 minutes ago');
  assert.deepEqual(dd.buttons, ['Set up', 'Settings', 'Update now', 'Forget']);
  // Three plain icons of the UI's own set, each its own.
  assert.equal(new Set([ts.icon, wg.icon, dd.icon]).size, 3);
});

test('the conversations’ titles are the UI’s own in every language; one it has no words for keeps the module’s title', async () => {
  as('administer');
  const more = { ...ddns, setup_flows: [...ddns.setup_flows, { id: 'later', title: 'Something added later' }], networks: [{ ...ddns.networks[0], setup: ['update', 'later'] }] };
  const [dd] = cards(await page([more]));
  assert.deepEqual(dd.buttons, ['Update now', 'Something added later']);
  // Every conversation the three modules list has the UI's words in each language, none of them the English.
  const en = (await load('/src/text/en.ts')).default;
  const known = { tailscale: ['connect', 'settings', 'logout'], wireguard: ['connect', 'settings', 'key', 'forget'], ddns: ['connect', 'settings', 'update', 'forget'] };
  for (const [code, dict] of Object.entries(everyLanguage())) {
    for (const [tool, ids] of Object.entries(known))
      for (const id of ids) {
        const key = `conn.flow.${tool}.${id}`;
        assert.ok(en[key], key);
        assert.ok(dict[key] && dict[key] !== en[key], `${code}: ${key}: ${dict[key]}`);
      }
    // Tailscale's line while it is off names its button by the button's own words.
    assert.match(dict['ts.off_line'], /\{button\}/, code);
  }
});

test('Tailscale off, to an administrator: the line names the button as it reads', async () => {
  as('administer');
  const [ts] = cards(await page([{ ...tailscale, enabled: false, state: 'stopped', networks: [] }]));
  assert.equal(ts.line, 'Off. Turn it on, then “Connect to a tailnet”.');
  const [on] = cards(await page([{ ...tailscale, networks: [{ id: 'tailnet', state: 'stopped', detail: 'Not connected', setup: ['connect'] }] }]));
  assert.deepEqual(on.buttons, ['Connect to a tailnet']);
});

test('what the module offers is what the buttons are: a network that offers less shows less', async () => {
  as('administer');
  const fresh = { ...wireguard, networks: [{ id: 'tunnel', state: 'stopped', detail: 'Not set up', setup: ['connect'] }] };
  const [wg] = cards(await page([fresh]));
  assert.equal(wg.state, 'Not connected');
  assert.equal(wg.line, 'Not set up');
  assert.deepEqual(wg.buttons, ['Set up']);
});

test('WireGuard VPN and Dynamic DNS: Set up is the main button while the tool offers no Settings (not set up, a key or token missing, settings that cannot be read); otherwise it has none, its network up or failed', async () => {
  as('administer');
  const variants = (at) =>
    at
      .all((n) => n.localName === 'section' && n.is('card'))
      .map((c) => c.all((n) => n.localName === 'button' && n.is('btn')).map((b) => [b.textContent, b.is('btn-primary')]));
  const none = (buttons) => buttons.map((b) => [b, false]);
  const wgButtons = ['Set up', 'Change the settings', 'Show this machine’s public key', 'Forget the settings and keys'];
  const ddButtons = ['Set up', 'Settings', 'Update now', 'Forget'];
  // Set up, its network up: no main button.
  assert.deepEqual(variants(await page([wireguard, ddns])), [none(wgButtons), none(ddButtons)]);
  // Not set up: the module offers no "settings" conversation, and Set up is the main button, its network stopped or failed.
  const notUp = { ...wireguard, networks: [{ id: 'tunnel', state: 'stopped', detail: 'Not set up', setup: ['connect'] }] };
  // A key made here before its form was taken: still not set up, and Set up finishes it.
  const keyOnly = { ...wireguard, networks: [{ id: 'tunnel', state: 'stopped', detail: 'This machine’s key is kept', setup: ['connect', 'key', 'forget'] }] };
  const tsOff = { ...tailscale, networks: [{ id: 'tailnet', state: 'stopped', detail: 'Not connected', setup: ['connect'] }] };
  assert.deepEqual(variants(await page([tsOff, notUp])), [[['Connect to a tailnet', true]], [['Set up', true]]]);
  assert.deepEqual(variants(await page([keyOnly])), [
    [
      ['Set up', true],
      ['Show this machine’s public key', false],
      ['Forget the settings and keys', false],
    ],
  ]);
  // Set up, its network failed: the provider refused, the server stopped answering. The line says what to do, and no
  // button is the main one: Set up is not what mends a server that stopped answering. The refusal is Dynamic DNS's own
  // line for DuckDNS's KO, word for word.
  const refusedLine =
    'The provider refused the update: DuckDNS refused the token or the name (KO): check both at duckdns.org. Nothing more is sent until you act: “Set up” takes a new token or name, and “Update now” tries once more.';
  const refused = { ...ddns, networks: [{ ...ddns.networks[0], state: 'failed', detail: refusedLine }] };
  const silent = {
    ...wireguard,
    networks: [{ id: 'tunnel', state: 'failed', detail: 'The server vpn.example.org:51820 has not answered for 3 minutes; HomeSM keeps trying.', setup: ['connect', 'settings', 'key', 'forget'] }],
  };
  const [wg, dd] = variants(await page([silent, refused]));
  assert.deepEqual([wg, dd], [none(wgButtons), none(ddButtons)]);
  assert.equal(cards(await page([refused]))[0].line, refusedLine);
  // A key or token missing after a restore from another machine (none in the backup, or this machine's own given for
  // other settings): the module offers Set up and Forget alone, no Settings, so Set up is the main button by the same
  // rule; its line (tssm's, word for word) names Set up as the way to give the key or token again.
  const noKeyLine =
    "This machine's key is missing (keys are in no backup). “Set up” makes a new one here or takes your server's configuration again.";
  const noKey = { ...wireguard, networks: [{ id: 'tunnel', state: 'failed', detail: noKeyLine, setup: ['connect', 'forget'] }] };
  const noToken = {
    ...ddns,
    networks: [
      {
        ...ddns.networks[0],
        state: 'failed',
        detail: 'The token for myhome.example.org is not on this machine: the one here was given for DuckDNS and is sent nowhere else. “Set up” gives it again.',
        setup: ['connect', 'forget'],
      },
    ],
  };
  assert.deepEqual(variants(await page([noKey, noToken])), [
    [
      ['Set up', true],
      ['Forget the settings and keys', false],
    ],
    [
      ['Set up', true],
      ['Forget', false],
    ],
  ]);
  assert.equal(cards(await page([noKey]))[0].line, noKeyLine);
  // WireGuard's pre-shared key missing (none kept, or one kept for another server) is a key missing as any other: the
  // module offers Set up and Forget alone, no Settings, so Set up is the main button; its line (tssm's, word for word)
  // names Set up. A Dynamic DNS secret whose file cannot be read is missing as any other, and Set up writes a new one;
  // Dynamic DNS settings that cannot be read are mended by Set up too, which replaces them, and Forget removes them.
  const noPskLine =
    "The pre-shared key is missing (keys are in no backup). “Set up” sets it up again: it takes your server's configuration again or makes a new key here.";
  const noPsk = { ...wireguard, networks: [{ id: 'tunnel', state: 'failed', detail: noPskLine, setup: ['connect', 'forget'] }] };
  const unreadableToken = {
    ...ddns,
    networks: [
      {
        ...ddns.networks[0],
        state: 'failed',
        detail: "The token for myhome.example.org is not on this machine: the file that holds it cannot be read (the module's log says why), so it is sent nowhere. “Set up” gives it again.",
        setup: ['connect', 'forget'],
      },
    ],
  };
  const unreadableLine = "The saved settings cannot be read; the module's log says why. “Set up” sets it up again.";
  const unreadable = { ...ddns, networks: [{ id: 'name', state: 'failed', detail: unreadableLine, setup: ['connect', 'forget'] }] };
  const missing = await page([noPsk, unreadableToken]);
  assert.deepEqual(variants(missing), [
    [
      ['Set up', true],
      ['Forget the settings and keys', false],
    ],
    [
      ['Set up', true],
      ['Forget', false],
    ],
  ]);
  assert.equal(cards(missing)[0].line, noPskLine);
  const broken = await page([unreadable]);
  assert.deepEqual(variants(broken), [
    [
      ['Set up', true],
      ['Forget', false],
    ],
  ]);
  assert.deepEqual([cards(broken)[0].state, cards(broken)[0].line], ['Not working', unreadableLine]);
});

test('Tailscale keeps its own rule: Connect to a tailnet is the main button while its tailnet does not run', async () => {
  as('administer');
  // Once it has a node, Tailscale's module offers every conversation in every state (tssm's health): the card goes by
  // the network's state, as it always did.
  const all = ['connect', 'settings', 'logout'];
  const buttons = ['Connect to a tailnet', 'Change what this machine offers on the tailnet', 'Disconnect from the tailnet'];
  const at = (state, detail) => ({ ...tailscale, networks: [{ id: 'tailnet', title: 'Tailscale', state, detail, setup: all }] });
  const mains = async (m) =>
    (await page([m]))
      .all((n) => n.localName === 'button' && n.is('btn'))
      .map((b) => [b.textContent, b.is('btn-primary')]);
  const lead = [[buttons[0], true], ...buttons.slice(1).map((b) => [b, false])];
  assert.deepEqual(await mains(at('starting', 'Waiting for someone to sign the hub in: “Connect to a tailnet” shows the link.')), lead);
  assert.deepEqual(await mains(at('stopped', 'Logged out.')), lead);
  assert.deepEqual(await mains(at('failed', 'The sign-in was refused.')), lead);
  assert.deepEqual(
    await mains(at('running', 'homesm-hub · 100.64.0.7 · 3 of 4 devices online')),
    buttons.map((b) => [b, false]),
  );
});

test('a finished conversation leaves the person on the page: its main button closes the dialog', async () => {
  as('administer');
  answers((method, path) =>
    method === 'POST' && path === '/modules/ddns/setup' ? { flow_id: 'f_1', step: { kind: 'done', title: 'Updated', text: 'myhome.example.org points to 203.0.113.7.' } } : {},
  );
  const at = await page([ddns]);
  at.all((n) => n.localName === 'button' && n.textContent === 'Update now')[0].click();
  const dialog = () => at.all((n) => n.localName === 'dialog')[0];
  // The dialog's code is loaded with the first conversation, which a Vite that has not read it yet takes seconds for.
  for (let waited = 0; waited < 10_000 && !dialog()?.textContent.includes('points to'); waited += 100) await settle(100);
  assert.ok(dialog(), at.textContent);
  assert.match(dialog().textContent, /points to 203\.0\.113\.7/);
  const buttons = dialog()
    .all((n) => n.localName === 'button' && n.is('btn'))
    .map((b) => [b.textContent, b.is('btn-primary')]);
  assert.deepEqual(buttons, [['Close', true]]);
  assert.ok(!dialog().textContent.includes('See your devices'));
  dialog()
    .all((n) => n.localName === 'button' && n.textContent === 'Close')[0]
    .click();
  await settle();
  assert.equal(dialog(), undefined);
});

test('each card and each of its buttons is named by its tool, for a screen reader: two tools both offer Settings and Forget', async () => {
  as('administer');
  const at = await page([tailscale, wireguard, ddns]);
  const byId = (id) => at.all((n) => n.attributes?.id === id);
  for (const card of at.all((n) => n.localName === 'section' && n.is('card'))) {
    const title = card.all((n) => n.is('card-title'))[0];
    const id = card.attributes['aria-labelledby'];
    assert.ok(id, title.textContent);
    // The id is the card's title, and it is the only element with that id on the page.
    assert.deepEqual(byId(id), [title]);
    const buttons = card.all((n) => n.localName === 'button' && n.is('btn'));
    assert.ok(buttons.length > 0, title.textContent);
    for (const b of buttons) assert.equal(b.attributes['aria-describedby'], id, `${title.textContent}: ${b.textContent}`);
  }
});

test('a module the core does not list has no card', async () => {
  as('administer');
  const shown = cards(await page([tailscale, ddns]));
  assert.deepEqual(
    shown.map((c) => c.title),
    ['Tailscale', 'Dynamic DNS'],
  );
  assert.deepEqual(cards(await page([other])), []);
});

test('a person who may not change settings sees the state, and no switch or buttons', async () => {
  as('control');
  const shown = cards(await page([tailscale, wireguard, ddns, { ...ddns, id: 'x' }]));
  assert.deepEqual(
    shown.map((c) => [c.title, c.state, c.line, c.switch, c.buttons.length]),
    [
      ['Tailscale', 'Connected', 'homesm-hub · 100.64.0.7', false, 0],
      ['WireGuard VPN', 'Connected', 'Connected to vpn.example.org:51820', false, 0],
      ['Dynamic DNS', 'Up to date', 'myhome.example.org points to 203.0.113.7, updated 5 minutes ago', false, 0],
    ],
  );
  // Off: an administrator turns it on.
  const [off] = cards(await page([{ ...wireguard, enabled: false, state: 'stopped', networks: [] }]));
  assert.deepEqual([off.state, off.line, off.switch], ['Off', 'Off. An administrator turns it on.', false]);
  // Someone who may change the home's settings, but not run the installation: the conversations, no switch.
  as('configure');
  const [wg] = cards(await page([wireguard]));
  assert.deepEqual([wg.switch, wg.buttons.length], [false, 4]);
});

test('a module that cannot start says so, with the core’s reason, and offers no conversation', async () => {
  as('administer');
  const failed = { ...wireguard, state: 'stopped_after_failures', detail: 'the tunnel door is not open', networks: [] };
  const [wg] = cards(await page([failed]));
  assert.equal(wg.state, 'Stopped after failures');
  assert.match(wg.tone, /tone-danger/);
  assert.equal(wg.line, 'the tunnel door is not open');
  assert.ok(wg.switch);
  assert.deepEqual(wg.buttons, []);
  // Without a reason, the state is the line.
  const [bare] = cards(await page([{ ...failed, detail: undefined }]));
  assert.equal(bare.line, 'Stopped after failures');
  // Off, to an administrator: how to begin.
  const [off] = cards(await page([{ ...ddns, enabled: false, state: 'stopped', networks: [] }]));
  assert.deepEqual([off.state, off.line], ['Off', 'Off. Turn it on, then set it up here.']);
});

test('Advanced › Modules sends WireGuard VPN and Dynamic DNS to Settings › Connection, as it does Tailscale', async () => {
  as('administer');
  live.modules.value = [wireguard, ddns, tailscale];
  const { ModulesList } = await load('/src/pages/Modules.tsx');
  const at = await draw(h(ModulesList, {}));
  for (const row of at.all((n) => n.is('module-row-main'))) row.click();
  await new Promise((r) => setTimeout(r, 120));
  const text = at.textContent;
  assert.equal(text.split('Set up in Settings › Connection').length - 1, 3, text);
  // Their conversations are offered there, not here.
  assert.ok(!text.includes('Key (module’s title)'), text);
});

test('Advanced › Modules names a connection tool as its card does, in the person’s language, not by the core’s English name', async () => {
  as('administer');
  // The core's name stands apart from the card's title here, as "Dynamic DNS" does from "Dynamisches DNS" in German.
  live.modules.value = [{ ...ddns, name: 'DDNS (core’s name)' }, { ...wireguard, name: 'WG (core’s name)' }, tailscale];
  const { ModulesList } = await load('/src/pages/Modules.tsx');
  const at = await draw(h(ModulesList, {}));
  const titles = at.all((n) => n.is('row-title')).map((n) => n.textContent);
  assert.deepEqual(titles, ['Dynamic DNS', 'Tailscale', 'WireGuard VPN']);
  assert.ok(!at.textContent.includes('core’s name'), at.textContent);
  const switches = at.all((n) => n.getAttribute('role') === 'switch').map((n) => n.attributes['aria-label']);
  assert.ok(switches.some((l) => l?.includes('Dynamic DNS')), JSON.stringify(switches));
});
