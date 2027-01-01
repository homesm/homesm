// Drives the home of tools/ddns-run through its API, as an administrator's browser would, and
// the stand-in through its own port; ends with code 1 at the first thing that is not as it must be.
//   node drive.mjs <home> <stand-in control> <phase>
// Phases, in this order: first, same, changed, backup, refusal, trouble, cloudflare, restore, unreadable, folder,
// othername, templateuser, forget.
const [base, stand, phase] = process.argv.slice(2);
const api = `${base}/api/v1`;
// The home's one person and the providers' tokens, all of this test only.
const PERSON = { name: 'Amy', user: 'amy', password: 'ddns-run test only' };
export const DUCK_TOKEN = 'made-up-duck-token-0001';
const CF_TOKEN = 'made-up-cloudflare-token';
// The ways on after a refusal of DuckDNS, as the module says them: never "the settings", which hold no token or name.
const WAYS = '“Set up” takes a new token or name, and “Update now” tries once more.';

let cookie = '';
async function call(method, path, body) {
  const headers = { 'X-Requested-With': 'homesm' };
  if (cookie) headers.Cookie = cookie;
  if (body !== undefined) headers['Content-Type'] = 'application/json';
  const r = await fetch(`${api}${path}`, { method, headers, body: body === undefined ? undefined : JSON.stringify(body) });
  const set = r.headers.get('set-cookie');
  if (set) cookie = set.split(';')[0];
  const t = await r.text();
  let json = null;
  try {
    json = t ? JSON.parse(t) : null;
  } catch {
    json = t;
  }
  return { status: r.status, json };
}
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
const ok = (what) => console.log(`ok: ${what}`);
function fail(what, detail) {
  console.error(`FAILED: ${what}${detail === undefined ? '' : `: ${JSON.stringify(detail)}`}`);
  process.exit(1);
}
const expect = (what, cond, detail) => (cond ? null : fail(what, detail));

async function until(what, seconds, found) {
  const end = Date.now() + seconds * 1000;
  let last;
  while (Date.now() < end) {
    last = await found().catch((e) => ({ seen: String(e) }));
    if (last?.done) return last.done;
    await sleep(300);
  }
  fail(`${what} within ${seconds} s`, last?.seen);
}

const seen = async () => (await fetch(`${stand}/seen`)).json();
const set = (v) => fetch(`${stand}/set`, { method: 'POST', body: JSON.stringify(v) });
const updates = async () => (await seen()).seen.filter((s) => s.host === 'www.duckdns.org');
// Whether a request the stand-in received carries a token: in its address, its body, or a header.
const carries = (s, token) => JSON.stringify(s.query).includes(token) || s.body.includes(token) || (s.auth || '').includes(token);
const echoes = async () => (await seen()).seen.filter((s) => s.host === 'api.ipify.org' || s.host === 'ipv4.icanhazip.com');

async function module() {
  return (await call('GET', '/modules/ddns')).json;
}
const network = async () => (await module())?.networks?.find((n) => n.id === 'name');
const line = async () => (await network())?.detail ?? '';
async function lineHas(what, words, seconds = 30) {
  return until(what, seconds, async () => {
    const l = await line();
    return { done: words.every((w) => l.includes(w)) ? l : null, seen: l };
  });
}

/** A conversation: started, each input given in turn, progress steps followed; the last step. */
async function converse(flow, inputs) {
  let r = await call('POST', '/modules/ddns/setup', { flow, network: 'name' });
  expect(`${flow} starts`, r.status === 200, r.json);
  const id = r.json.flow_id;
  let step = r.json.step;
  for (const input of inputs) {
    r = await call('POST', `/setup/${id}/step`, { input });
    expect(`${flow}: a step`, r.status === 200, r.json);
    step = r.json.step;
    while (step.kind === 'progress') {
      await sleep(300);
      r = await call('POST', `/setup/${id}/step`, { input: {} });
      expect(`${flow}: the step after progress`, r.status === 200, r.json);
      step = r.json.step;
    }
  }
  return step;
}

async function restart() {
  const r = await call('POST', '/modules/ddns/restart');
  expect('the module restarts', r.status === 200 || r.status === 202, r.json);
  await sleep(500);
  // Running, and degraded while the provider refused or asked for a pause.
  await until('the module runs again', 30, async () => {
    const st = (await module())?.state;
    return { done: st === 'running' || st === 'degraded', seen: st };
  });
}

async function signIn() {
  await until('the home answers', 60, async () => ({ done: (await call('GET', '/health').catch(() => ({}))).status === 200 }));
  const s = (await call('GET', '/system')).json;
  if (s.setup_needed) {
    const r = await call('POST', '/system/setup', { home_name: 'DDNS run', person: PERSON, time_zone: 'Europe/London' });
    expect('the home is set up', r.status === 200, r.json);
  }
  const r = await call('POST', '/session/sign-in', { user: PERSON.user, password: PERSON.password, device_name: 'ddns-run' });
  expect('signing in', r.status === 200, r.json);
}

/** The settings conversation, saved as it is: a saved change makes a check. */
const saveSettings = () => converse('settings', [{ check_minutes: 5, ipv6: false }]);

await signIn();

if (phase === 'first') {
  const m = await module();
  expect('the core knows the module ddns, off', m?.name === 'Dynamic DNS' && m.enabled === false, m);
  expect('its memory cap is 32 MiB', m.memory_cap_bytes === 32 * 1024 * 1024, m.memory_cap_bytes);
  const r = await call('PATCH', '/modules/ddns', { enabled: true });
  expect('the module is turned on', r.status === 200, r.json);
  await until('the module runs', 30, async () => ({ done: (await module())?.state === 'running', seen: (await module())?.state }));
  await lineHas('the state says not set up', ['Not set up']);
  const step = await converse('connect', [{ choice: 'duckdns' }, { name: 'https://myhome.duckdns.org/', secret: DUCK_TOKEN }]);
  expect('the first update ends done', step.kind === 'done', step);
  const u = await updates();
  expect('DuckDNS was asked once', u.length === 1, u);
  expect(
    'with the name, the token and the echo service\'s address, under HomeSM\'s client name',
    u[0].query.domains === 'myhome' && u[0].query.token === DUCK_TOKEN && u[0].query.ip === '203.0.113.10' && /^HomeSM\/\S+ \(\+https:\/\/home-sm\.com\)$/.test(u[0].agent),
    u[0],
  );
  const l = await lineHas('the state line', ['myhome.duckdns.org points to 203.0.113.10, updated']);
  ok(`the first update: DuckDNS told 203.0.113.10; state "${l}"`);
} else if (phase === 'same') {
  const before = (await updates()).length;
  const e = (await echoes()).length;
  await restart();
  await until('the check at the start', 30, async () => ({ done: (await echoes()).length > e }));
  await saveSettings();
  await until('the check after a saved change', 30, async () => ({ done: (await echoes()).length > e + 1 }));
  await sleep(1500);
  const after = (await updates()).length;
  expect('no call to DuckDNS', after === before, { before, after });
  ok(`no call when the address did not change: a restart and a saved change checked the echo service, DuckDNS was asked ${after - before} times`);
} else if (phase === 'changed') {
  const before = (await updates()).length;
  await set({ ip: '203.0.113.11' });
  await saveSettings();
  await until('DuckDNS is told the new address', 30, async () => {
    const u = await updates();
    return { done: u.length === before + 1 && u.at(-1).query.ip === '203.0.113.11' ? u : null, seen: u.slice(before) };
  });
  const l = await lineHas('the state line', ['points to 203.0.113.11']);
  ok(`a call when it changed: DuckDNS told 203.0.113.11; state "${l}"`);
} else if (phase === 'backup') {
  // A backup of the home while DuckDNS is set up: its settings, never its token.
  const r = await call('POST', '/system/backups');
  expect('a backup is being made', r.status === 202, r.json);
  await until('the backup is made', 60, async () => {
    const op = (await call('GET', `/operations/${r.json.id}`)).json;
    if (op?.state === 'failed') fail('the backup', op);
    return { done: op?.state === 'done', seen: op };
  });
  const list = (await call('GET', '/system/backups')).json;
  expect('one backup, with the module ddns', list.length === 1 && list[0].modules?.includes('ddns'), list);
  ok(`a backup of the home with DuckDNS set up: ${list[0].id}`);
} else if (phase === 'refusal') {
  const before = (await updates()).length;
  await set({ ip: '203.0.113.12', duck: [200, 'KO'] });
  await saveSettings();
  // The line names the ways that mend it: Set up for the token or the name, Update now to try once more.
  const l = await lineHas('the refusal is named with the ways that mend it', ['refused', 'KO', `Nothing more is sent until you act: ${WAYS}`]);
  expect('one call', (await updates()).length === before + 1);
  await restart();
  await set({ ip: '203.0.113.99' });
  await converse('settings', []); // opened and left: nothing saved
  await sleep(3000);
  const after = (await updates()).length;
  expect('no call after the refusal, a restart and a new address', after === before + 1, { before, after });
  await lineHas('the state still names it', ['refused', 'KO']);
  ok(`a refusal stops the calls and is named: "${l}"; after a restart and a new address DuckDNS was not asked again`);
} else if (phase === 'trouble') {
  const before = (await updates()).length;
  await set({ ip: '203.0.113.13', duck: [503, ''] });
  // Saved as they were, the settings keep the refusal; a changed one lets updates go again.
  const same = await saveSettings();
  expect('settings saved unchanged keep the refusal and name the ways that mend it', same.kind === 'done' && same.text === `Nothing changed: the provider's refusal holds. ${WAYS}`, same);
  await converse('settings', [{ check_minutes: 6, ipv6: false }]);
  const l = await lineHas('the pause is named', ['trouble of its own', 'HTTP 503', 'next try at']);
  expect('one call', (await updates()).length === before + 1);
  await restart();
  await saveSettings();
  await sleep(3000);
  const now = await converse('update', []);
  expect('Update now waits for the pause', now.kind === 'error' && now.text.includes('next try'), now);
  const again = await converse('connect', [{ choice: 'duckdns' }, { name: 'myhome' }]);
  expect('Set up again with the same name waits for the pause', again.kind === 'done' && again.text.includes('is sent at'), again);
  await sleep(2000);
  const after = (await updates()).length;
  expect('no call in the pause', after === before + 1, { before, after });
  ok(`a pause after the provider's own trouble: "${l}"; a restart, a saved change, Update now and Set up again sent nothing`);
} else if (phase === 'cloudflare') {
  let step = await converse('forget', [{ choice: 'forget' }]);
  expect('DuckDNS forgotten', step.kind === 'done', step);
  await set({ ip: '203.0.113.20' });
  step = await converse('connect', [{ choice: 'cloudflare' }, { name: 'home.example.org', secret: CF_TOKEN }]);
  expect('the first Cloudflare update ends done', step.kind === 'done', step);
  const s = await seen();
  const rec = s.records.find((r) => r.name === 'home.example.org' && r.type === 'A');
  expect('the A record made with TTL 60, not proxied', rec && rec.content === '203.0.113.20' && rec.ttl === 60 && rec.proxied === false, s.records);
  const zones = s.seen.filter((x) => x.host === 'api.cloudflare.com' && x.path === '/client/v4/zones').map((x) => x.query.name);
  expect('the zone found by the name\'s suffixes', zones.join() === 'home.example.org,example.org', zones);
  await set({ ip: '203.0.113.21' });
  await saveSettings();
  await until('the record changed', 30, async () => {
    const r = (await seen()).records.find((x) => x.id === rec.id);
    return { done: r.content === '203.0.113.21' && r.proxied === false ? r : null, seen: r };
  });
  const patch = (await seen()).seen.find((x) => x.method === 'PATCH');
  expect('the change sends the content only', patch && JSON.stringify(JSON.parse(patch.body)) === '{"content":"203.0.113.21"}', patch);
  await lineHas('the state line', ['home.example.org points to 203.0.113.21']);
  ok('Cloudflare: zone by suffix, the record made (TTL 60, not proxied), then changed in its content only');
} else if (phase === 'restore') {
  // The backup made while DuckDNS was set up, restored here while this machine's private/ holds the token it was
  // given for Cloudflare: the settings are the backup's, the token this machine's, as after a restore from another
  // machine. The token is used with no settings but Cloudflare's: DuckDNS is never told, nothing carries it.
  const [backup] = (await call('GET', '/system/backups')).json;
  const n = (await seen()).seen.length;
  const r = await call('POST', `/system/backups/${backup.id}/restore`);
  expect('the restore is staged', r.status === 202, r.json);
  // HomeSM stops and starts again with the restored home, which holds no session made after the backup: this one is
  // refused once the restored home answers.
  await until('HomeSM is back with the restored home', 90, async () => {
    const back = await call('GET', '/modules/ddns').catch(() => null);
    return { done: back?.status === 401, seen: back?.status };
  });
  cookie = '';
  await signIn();
  const l = await lineHas('the line says the token is missing and why', [
    'The token for myhome.duckdns.org is not on this machine: the one here was given for Cloudflare and is sent nowhere else.',
  ]);
  const net = await network();
  expect('Set up and Forget alone are offered', JSON.stringify(net.setup) === '["connect","forget"]', net);
  expect('the network is failed', net.state === 'failed', net);
  // Asked all the same, Update now and Settings are refused; Set up with the field empty asks for the token.
  const now = await converse('update', []);
  expect('Update now is refused', now.kind === 'error', now);
  const settings = await converse('settings', []);
  expect('Settings is refused', settings.kind === 'error' && settings.title === 'The token is missing', settings);
  const empty = await converse('connect', [{ choice: 'duckdns' }, { name: 'myhome' }]);
  expect('Set up with the field empty needs the token', empty.kind === 'form' && empty.text === 'The token is needed.', empty);
  await sleep(3000);
  const after = (await seen()).seen.slice(n);
  expect('nothing was sent to DuckDNS after the restore', !after.some((x) => x.host === 'www.duckdns.org'), after);
  expect('no request carries the Cloudflare token', !after.some((x) => carries(x, CF_TOKEN)), after);
  // Set up with DuckDNS's own token: kept with its record and sent.
  await set({ duck: [200, 'OK'] });
  const step = await converse('connect', [{ choice: 'duckdns' }, { name: 'myhome', secret: DUCK_TOKEN }]);
  expect('Set up with the token ends done', step.kind === 'done', step);
  const u = (await seen()).seen.slice(n).filter((x) => x.host === 'www.duckdns.org');
  expect('DuckDNS told once, with its own token', u.length === 1 && u[0].query.token === DUCK_TOKEN, u);
  await lineHas('the state line', ['myhome.duckdns.org points to']);
  ok(`a restore whose settings name DuckDNS beside this machine's Cloudflare token: "${l}"; DuckDNS was not told, no request carried the Cloudflare token; Set up and Forget offered, then Set up with DuckDNS's token updated it`);
} else if (phase === 'unreadable') {
  // run.sh wrote a settings.json the module cannot read in place of DuckDNS's: a provider it does not know, under a
  // name of this test's own (garbage-*), which the JSON reader's own words would quote. The module started again
  // reads it: nothing is checked or sent, nothing of it is said, and Set up replaces it.
  const LINE = 'The saved settings cannot be read; the module\'s log says why. “Set up” sets it up again.';
  const n = (await seen()).seen.length;
  await restart();
  const l = await lineHas('the line says the settings cannot be read', [LINE]);
  expect('the line is that alone', l === LINE, l);
  const net = await network();
  expect('Set up and Forget alone are offered', JSON.stringify(net.setup) === '["connect","forget"]', net);
  expect('the network is failed', net.state === 'failed', net);
  // Asked all the same, Update now and Settings say what mends it; Set up starts empty, and its empty field keeps
  // nothing: the token kept beside the file is not used.
  const now = await converse('update', []);
  expect('Update now is refused with the line', now.kind === 'error' && now.title === 'Not updated' && now.text === LINE, now);
  const settings = await converse('settings', []);
  expect('Settings is refused', settings.kind === 'error' && settings.title === 'The settings cannot be read', settings);
  const r = await call('POST', '/modules/ddns/setup', { flow: 'connect', network: 'name' });
  const form = (await call('POST', `/setup/${r.json.flow_id}/step`, { input: { choice: 'duckdns' } })).json.step;
  expect('the form starts empty', form.kind === 'form' && form.form.properties.name.default === '' && form.form.required.includes('secret'), form);
  const empty = (await call('POST', `/setup/${r.json.flow_id}/step`, { input: { name: 'myhome' } })).json.step;
  expect('the empty field needs the token', empty.kind === 'form' && empty.text === 'The token is needed.', empty);
  await sleep(3000);
  const quiet = (await seen()).seen.slice(n);
  expect('nothing was asked or sent while the settings could not be read', quiet.length === 0, quiet);
  const said = JSON.stringify([await module(), now, settings, form, empty]);
  expect('nothing of the file is said', !said.includes('garbage-'), said);
  // Set up: new settings in place of the file, and the module runs with them.
  await set({ duck: [200, 'OK'] });
  const step = await converse('connect', [{ choice: 'duckdns' }, { name: 'myhome', secret: DUCK_TOKEN }]);
  expect('Set up ends done', step.kind === 'done', step);
  const u = (await seen()).seen.slice(n).filter((x) => x.host === 'www.duckdns.org');
  expect('DuckDNS told once, with its token', u.length === 1 && u[0].query.token === DUCK_TOKEN, u);
  await lineHas('the state line', ['myhome.duckdns.org points to']);
  const up = await network();
  expect('all four offered again', JSON.stringify(up.setup) === '["connect","settings","update","forget"]', up);
  await restart();
  await lineHas('a restart reads the new settings', ['myhome.duckdns.org points to']);
  ok(`settings.json that cannot be read: "${l}"; Set up and Forget offered, nothing asked, sent or quoted; Set up wrote new settings, DuckDNS was told, and a restart reads them`);
} else if (phase === 'folder') {
  // run.sh put folders, each with a file in it, in the places of settings.json and state.json (as by hand, or from a
  // crafted backup). The module started again cannot read the settings: the same line and offers as for any that
  // cannot be read, nothing asked or sent, and Set up writes the files in the folders' places.
  const LINE = "The saved settings cannot be read; the module's log says why. “Set up” sets it up again.";
  const n = (await seen()).seen.length;
  await restart();
  const l = await lineHas('the line says the settings cannot be read', [LINE]);
  expect('the line is that alone', l === LINE, l);
  const net = await network();
  expect('Set up and Forget alone are offered', JSON.stringify(net.setup) === '["connect","forget"]', net);
  expect('the network is failed', net.state === 'failed', net);
  await sleep(3000);
  const quiet = (await seen()).seen.slice(n);
  expect('nothing was asked or sent while the settings could not be read', quiet.length === 0, quiet);
  await set({ duck: [200, 'OK'] });
  const step = await converse('connect', [{ choice: 'duckdns' }, { name: 'myhome', secret: DUCK_TOKEN }]);
  expect('Set up ends done', step.kind === 'done', step);
  const u = (await seen()).seen.slice(n).filter((x) => x.host === 'www.duckdns.org');
  expect('DuckDNS told once, with its token', u.length === 1 && u[0].query.token === DUCK_TOKEN, u);
  await lineHas('the state line', ['myhome.duckdns.org points to']);
  const up = await network();
  expect('all four offered again', JSON.stringify(up.setup) === '["connect","settings","update","forget"]', up);
  ok(`folders in the places of settings.json and state.json: "${l}"; Set up and Forget offered, nothing asked or sent; Set up wrote the files in their places and DuckDNS was told`);
} else if (phase === 'othername') {
  // A restore whose settings use the same provider as this machine's token, with another name, as a backup of a
  // second home on the same DuckDNS account: the backup is made while DuckDNS keeps otherhome.duckdns.org, and
  // restored after Set up gave this machine's token for myhome.duckdns.org again. The settings are the backup's, the
  // token this machine's, given for another name: DuckDNS is never told, no request carries the token.
  await set({ duck: [200, 'OK'] });
  let step = await converse('connect', [{ choice: 'duckdns' }, { name: 'otherhome' }]);
  expect('Set up with another name and the token field empty ends done', step.kind === 'done', step);
  let u = await updates();
  expect('DuckDNS told the other name, with the token kept', u.at(-1).query.domains === 'otherhome' && u.at(-1).query.token === DUCK_TOKEN, u.at(-1));
  const had = new Set((await call('GET', '/system/backups')).json.map((b) => b.id));
  const made = await call('POST', '/system/backups');
  expect('a backup is being made', made.status === 202, made.json);
  await until('the backup is made', 60, async () => {
    const op = (await call('GET', `/operations/${made.json.id}`)).json;
    if (op?.state === 'failed') fail('the backup', op);
    return { done: op?.state === 'done', seen: op };
  });
  const backup = (await call('GET', '/system/backups')).json.find((b) => !had.has(b.id));
  expect('the new backup is listed, with the module ddns', backup?.modules?.includes('ddns'), backup);
  // A session made after the backup, which the restored home does not hold: it is refused once that home answers.
  cookie = '';
  await signIn();
  step = await converse('connect', [{ choice: 'duckdns' }, { name: 'myhome' }]);
  expect('Set up with this machine\'s own name and the field empty ends done', step.kind === 'done', step);
  u = await updates();
  expect('DuckDNS told myhome', u.at(-1).query.domains === 'myhome' && u.at(-1).query.token === DUCK_TOKEN, u.at(-1));
  await lineHas('the state line', ['myhome.duckdns.org points to']);
  const n = (await seen()).seen.length;
  const r = await call('POST', `/system/backups/${backup.id}/restore`);
  expect('the restore is staged', r.status === 202, r.json);
  await until('HomeSM is back with the restored home', 90, async () => {
    const back = await call('GET', '/modules/ddns').catch(() => null);
    return { done: back?.status === 401, seen: back?.status };
  });
  cookie = '';
  await signIn();
  const LINE =
    'The token for otherhome.duckdns.org is not on this machine: the one here was given for another name at DuckDNS, so it is sent nowhere. “Set up” gives it again.';
  const l = await lineHas('the line says the token is missing and that another name is why', [LINE]);
  expect('the line is that alone', l === LINE, l);
  const net = await network();
  expect('Set up and Forget alone are offered', JSON.stringify(net.setup) === '["connect","forget"]', net);
  expect('the network is failed', net.state === 'failed', net);
  const now = await converse('update', []);
  expect('Update now is refused', now.kind === 'error', now);
  const settings = await converse('settings', []);
  expect('Settings is refused', settings.kind === 'error' && settings.title === 'The token is missing', settings);
  const empty = await converse('connect', [{ choice: 'duckdns' }, { name: 'otherhome' }]);
  expect('Set up with the field empty needs the token', empty.kind === 'form' && empty.text === 'The token is needed.', empty);
  await sleep(3000);
  const after = (await seen()).seen.slice(n);
  expect('nothing was sent to DuckDNS after the restore', !after.some((x) => x.host === 'www.duckdns.org'), after);
  expect('no request carries the DuckDNS token', !after.some((x) => carries(x, DUCK_TOKEN)), after);
  const said = JSON.stringify([await module(), now, settings, empty]);
  expect('no step and no line holds the token', !said.includes(DUCK_TOKEN), said);
  // Set up with the token given again: kept with its record and sent.
  step = await converse('connect', [{ choice: 'duckdns' }, { name: 'myhome', secret: DUCK_TOKEN }]);
  expect('Set up with the token ends done', step.kind === 'done', step);
  u = (await seen()).seen.slice(n).filter((x) => x.host === 'www.duckdns.org');
  expect('DuckDNS told once, for myhome, with the token', u.length === 1 && u[0].query.domains === 'myhome' && u[0].query.token === DUCK_TOKEN, u);
  await lineHas('the state line', ['myhome.duckdns.org points to']);
  ok(`a restore whose settings name otherhome.duckdns.org at DuckDNS beside this machine's DuckDNS token given for myhome: "${l}"; DuckDNS was not told, no request carried the token; Set up and Forget offered, then Set up with the token updated myhome`);
} else if (phase === 'templateuser') {
  // An address template whose password is in user:password@, and one whose user name and password are query values,
  // each against the DuckDNS stand-in. Set up again with another user name beside the *** is refused: nothing is
  // saved, and no request carries the password with another user name. The same user name with the *** keeps it.
  const PW = 'made-up-template-password';
  const BESIDE =
    '*** stands for a token or password used only with the user name and the values shown as *** it was given with: type the secret itself.';
  const basic = (u) => `Basic ${Buffer.from(`${u}:${PW}`).toString('base64')}`;
  const start = (await seen()).seen.length;
  await set({ duck: [200, 'OK'] });
  const cases = [
    {
      made: `https://me:${PW}@www.duckdns.org/update?domains=myhome&ip={{ip}}`,
      shown: 'https://me:***@www.duckdns.org/update?domains=myhome&ip={{ip}}',
      other: 'https://other:***@www.duckdns.org/update?domains=myhome&ip={{ip}}',
      sent: (x, u) => x.auth === basic(u),
    },
    {
      made: `https://www.duckdns.org/update?domains=myhome&user=me&pass=${PW}&ip={{ip}}`,
      shown: 'https://www.duckdns.org/update?domains=myhome&user=***&pass=***&ip={{ip}}',
      other: 'https://www.duckdns.org/update?domains=myhome&user=other&pass=***&ip={{ip}}',
      sent: (x, u) => x.query.user === u && x.query.pass === PW,
    },
  ];
  for (const c of cases) {
    let n = (await seen()).seen.length;
    let step = await converse('connect', [{ choice: 'template' }, { name: 'myhome.duckdns.org', address: c.made }]);
    expect('the template set up ends done', step.kind === 'done', step);
    let u = (await seen()).seen.slice(n).filter((x) => x.host === 'www.duckdns.org');
    expect('the stand-in was told once, with the user name me', u.length === 1 && c.sent(u[0], 'me'), u);
    const r = await call('POST', '/modules/ddns/setup', { flow: 'connect', network: 'name' });
    const form = (await call('POST', `/setup/${r.json.flow_id}/step`, { input: { choice: 'template' } })).json.step;
    expect('the form shows the template with *** alone', form.form.properties.address.default === c.shown, form);
    n = (await seen()).seen.length;
    step = await converse('connect', [{ choice: 'template' }, { name: 'myhome.duckdns.org', address: c.other }]);
    expect('another user name beside the *** is refused', step.kind === 'form' && step.text === BESIDE, step);
    expect('the refusal holds no password', !JSON.stringify(step).includes(PW), step);
    await sleep(3000);
    const after = (await seen()).seen.slice(n);
    expect('nothing was sent after the refusal', after.length === 0, after);
    // The same user name with the ***: kept, and sent with it.
    step = await converse('connect', [{ choice: 'template' }, { name: 'myhome.duckdns.org', address: c.shown }]);
    expect('the same user name with the *** ends done', step.kind === 'done', step);
    u = (await seen()).seen.slice(n).filter((x) => x.host === 'www.duckdns.org');
    expect('the stand-in was told once more, with the user name me', u.length === 1 && c.sent(u[0], 'me'), u);
  }
  const all = (await seen()).seen.slice(start);
  const others = all.filter((x) => cases.some((c) => c.sent(x, 'other')));
  expect('no request carried the password with the user name other', others.length === 0, others);
  ok(`an address template's password, in user:password@ and as a query value: another user name beside the *** is refused with "${BESIDE}", nothing saved or sent; the same user name keeps it; ${all.filter((x) => x.host === 'www.duckdns.org').length} requests, none with the other user name`);
} else if (phase === 'forget') {
  const step = await converse('forget', [{ choice: 'forget' }]);
  expect('forgotten', step.kind === 'done', step);
  await lineHas('the state says not set up', ['Not set up']);
  ok('forget: the module says "Not set up"');
} else {
  fail(`no phase ${phase}`);
}
