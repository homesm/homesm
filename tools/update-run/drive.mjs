// Drives a home of tools/update-run through its API, as an administrator's browser would, and
// ends with code 1 at the first thing that is not as it must be. A release is named by its
// number: two of them can be of one commit.
//   node drive.mjs <home's address> wait <number>              the home answers and runs this release; sets it up
//   node drive.mjs <home's address> offer <old> <new> <how>    the dev channel chosen, the newer release offered;
//                                                              <how>: the installed_as the home must say
//   node drive.mjs <home's address> update <old> <new> <how>   offered, confirmed, installed, running; the home is
//                                                              then given another name
//   node drive.mjs <home's address> back <old> <new>           a person went back: the older release runs, the
//                                                              home has its first name, the newer one is offered
const [base, step, old, next, how] = process.argv.slice(2);
const api = `${base}/api/v1`;
// The home's one person, of this test only.
const PERSON = { name: 'Amy', user: 'amy', password: 'update-run test only' };
const NAME = 'Update run';

let cookie = '';
async function call(method, path, body) {
  const headers = { 'X-Requested-With': 'homesm' };
  if (cookie) headers.Cookie = cookie;
  if (body !== undefined) headers['Content-Type'] = 'application/json';
  const r = await fetch(`${api}${path}`, { method, headers, body: body === undefined ? undefined : JSON.stringify(body) });
  const set = r.headers.get('set-cookie');
  if (set) cookie = set.split(';')[0];
  const text = await r.text();
  let json = null;
  try {
    json = text ? JSON.parse(text) : null;
  } catch {
    json = text;
  }
  return { status: r.status, json };
}
/** A call while HomeSM may be restarting: nothing when it does not answer. */
const tryCall = (method, path) => call(method, path).catch(() => null);
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
const ok = (what) => console.log(`ok: ${what}`);
function fail(what, detail) {
  console.error(`FAILED: ${what}${detail === undefined ? '' : `: ${JSON.stringify(detail)}`}`);
  process.exit(1);
}
const expect = (what, cond, detail) => (cond ? ok(what) : fail(what, detail));

/** Waits until `found()` answers something, asking twice a second. */
async function until(what, seconds, found) {
  const end = Date.now() + seconds * 1000;
  let last;
  while (Date.now() < end) {
    last = await found();
    if (last?.done) return last.done;
    await sleep(500);
  }
  fail(`${what} within ${seconds} s`, last?.seen);
}

async function signIn() {
  const r = await call('POST', '/session/sign-in', { user: PERSON.user, password: PERSON.password, device_name: 'update-run' });
  if (r.status !== 200) fail('signing in', r.json);
}
const update = async () => (await call('GET', '/system/update')).json;
const homeName = async () => (await call('GET', '/installation')).json.homes[0].name;

/** Follows the topic `update` over the event connection and notes each state as it is pushed. */
function follow(seen) {
  const ws = new WebSocket(`${base.replace(/^http/, 'ws')}/ws/v1/events`, { headers: { Cookie: cookie } });
  ws.onopen = () => ws.send(JSON.stringify({ op: 'sub', topics: ['update'] }));
  ws.onmessage = (m) => {
    const x = JSON.parse(m.data);
    const state = x.topic === 'update' && x.data?.install?.state;
    if (state && seen.at(-1) !== state) seen.push(state);
  };
}

/** Looks until the channel offers this number, and answers the update. */
const offered = (number) =>
  until(`the channel offers ${number}`, 30, async () => {
    const r = await call('POST', '/system/update/check');
    return { done: r.status === 200 && r.json.available?.version === number ? r.json : null, seen: r.json };
  });

if (step === 'wait') {
  await until('the home answers', 60, async () => ({ done: (await tryCall('GET', '/health'))?.status === 200 }));
  const s = (await call('GET', '/system')).json;
  expect(`the home runs homesm ${s.version}`, s.version === old, s);
  if (s.setup_needed) {
    const r = await call('POST', '/system/setup', { home_name: NAME, person: PERSON, time_zone: 'Europe/London' });
    expect('the home is set up, with its administrator', r.status === 200, r.json);
  }
} else if (step === 'offer' || step === 'update') {
  await signIn();
  let u = await update();
  expect(`it says how it was installed (${how}), installs its own updates and reads the stable channel`, u.installed?.version === old && u.installed_as === how && u.installs_itself === true && u.channel === 'stable' && !u.available, u);
  const r = await call('PATCH', '/system/update', { channel: 'dev' });
  expect('the channel is dev', r.status === 200 && r.json.channel === 'dev', r.json);
  u = await offered(next);
  const a = u.available;
  expect(`version ${a.version} is available: ${a.bytes} bytes, about ${a.minutes} minutes, its notes at ${a.notes}; new: ${JSON.stringify(a.changes)}`, a.bytes > 0 && a.minutes >= 1 && /^https:\/\//.test(a.notes) && a.changes && !u.install && !u.problem, u);
  expect(`it looks next a day after this look (${u.next_check})`, Date.parse(u.next_check) - Date.parse(u.checked) === 86_400_000, u);
  if (step === 'offer') process.exit(0);
  const seen = [];
  follow(seen);
  const pressed = Date.now();
  const c = await call('POST', '/system/update/install', { version: a.version, build: a.build });
  expect('Update is pressed, and the install begins', c.status === 202 && c.json.install?.state === 'downloading', c.json);
  u = await until(`${next} runs`, 240, async () => {
    const s = await tryCall('GET', '/system');
    const now = s?.json?.version === next ? (await tryCall('GET', '/system/update'))?.json : null;
    return { done: now, seen: s?.json?.version };
  });
  const last = u.last ?? {};
  expect(`${next} runs ${Math.round((Date.now() - pressed) / 1000)} s after that, and says so`, u.installed.version === next && last.outcome === 'installed' && last.version === next && !u.install && !u.available && !u.problem, u);
  expect(`it is still ${how}`, u.installed_as === how && u.installs_itself === true, u);
  for (const state of ['downloading', 'restarting']) expect(`the event connection carried "${state}"`, seen.includes(state), seen);
  const ui = (await (await fetch(`${base}/release.txt`)).text()).trim();
  expect(`the web UI is the new version's own (${ui})`, ui === next, ui);
  expect('the session outlived the update', (await call('GET', '/session')).status === 200);
  const home = (await call('GET', '/installation')).json.homes[0].id;
  const named = await call('PATCH', `/installation/homes/${home}`, { name: 'Named after the update' });
  expect('the home is given another name', named.status === 200 && (await homeName()) === 'Named after the update', named.json);
} else if (step === 'back') {
  await until('the home answers', 60, async () => ({ done: (await tryCall('GET', '/health'))?.status === 200 }));
  await signIn();
  const u = await update();
  expect(`${old} runs again, and says nothing of the version that is gone`, u.installed.version === old && !u.last, u);
  const name = await homeName();
  expect(`the home is as it was before the update: its name is "${name}"`, name === NAME, name);
  expect(`${next} is offered again`, (await offered(next)).available.version === next);
} else {
  console.error('node drive.mjs <address> wait <number> | offer|update <old> <new> <how> | back <old> <new>');
  process.exit(2);
}
process.exit(0);
