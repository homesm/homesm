// Calendars in rules, run against the program (docs/contracts/rules.md,
// "Calendars in rules"; api.md, "The holiday from a calendar"): one core
// started, stopped, killed with SIGKILL and started again on one data
// folder, driven over its API with the real clock, the simulated module
// giving the home a lock. It shows a protected rule refusing an untrusted
// calendar; added firing once, and not again after a start, an import or a
// reload; the loop guard and the write cap; catch-up both ways after an
// outage, with the trace saying which; no second run after kill -9 seconds
// after a run; a schedule from a calendar holding at once after an outage;
// the Holiday suggested, put on from a question asked before the kill,
// moved with its event, ended, and with the opt-in set by itself from a
// trusted calendar and undone; MCP read_calendar and add_event with the
// person's default reminder; a reminder silent in quiet hours, and none to
// a person who takes them from the phone. Prints each check with its
// result; exits 1 if one fails. About three minutes.
//
// Usage (in the builder image, see run.sh): node drive.mjs <homesm program> <data folder>
import { spawn } from 'node:child_process';
import fs from 'node:fs';

const BIN = process.argv[2] ?? '/target/debug/homesm';
const DATA = process.argv[3] ?? '/tmp/calendar-rules-run';
const PORT = 18090;
const base = `http://127.0.0.1:${PORT}`;
const api = `${base}/api/v1`;
const PASSWORD = 'a long enough password';
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
const t0 = Date.now();
const stamp = () => `+${((Date.now() - t0) / 1000).toFixed(1)}s`;
let failed = 0;
const log = (...a) => console.log(stamp(), ...a);
function check(what, ok, detail = '') {
  if (!ok) failed++;
  console.log(stamp(), ok ? 'PASS' : 'FAIL', what, ok ? '' : `\n      ${String(detail).slice(0, 1500)}`);
}

fs.rmSync(DATA, { recursive: true, force: true });
fs.mkdirSync(DATA, { recursive: true });

// ------------------------------------------------------------------ the core
let core = null;
let exited = null;
async function start(why) {
  const err = fs.openSync(`${DATA}/core.log`, 'a');
  fs.writeSync(err, `\n==== start (${why}) at ${new Date().toISOString()}\n`);
  core = spawn(BIN, ['core', '--data', DATA, '--listen', `127.0.0.1:${PORT}`, '--updates', ''], { stdio: ['ignore', 'ignore', err] });
  exited = new Promise((r) => core.once('exit', (code, sig) => r({ code, sig })));
  for (let i = 0; i < 100; i++) {
    try {
      const r = await fetch(`${api}/health`);
      if (r.ok) {
        log(`core up (${why}), pid ${core.pid}`);
        return;
      }
    } catch {}
    await sleep(100);
  }
  throw new Error('the core did not come up');
}
async function stop(sig, why) {
  core.kill(sig);
  const e = await exited;
  log(`core down (${why}): ${sig}, exit ${e.code} ${e.sig ?? ''}`);
}

// ------------------------------------------------------------------ people's sessions
const jars = {};
async function call(who, method, path, body, { auth } = {}) {
  const headers = { 'X-Requested-With': 'homesm' };
  if (jars[who]) headers.Cookie = jars[who];
  if (auth) headers.Authorization = auth;
  if (body !== undefined) headers['Content-Type'] = 'application/json';
  const r = await fetch(`${api}${path}`, { method, headers, body: body === undefined ? undefined : JSON.stringify(body) });
  const set = r.headers.get('set-cookie');
  if (set && set.startsWith('homesm_session=')) jars[who] = set.split(';')[0];
  const text = await r.text();
  let json = null;
  try {
    json = text ? JSON.parse(text) : null;
  } catch {
    json = text;
  }
  return { status: r.status, json };
}
const iso = (ms) => new Date(ms).toISOString();
const day = (d) => d.toISOString().slice(0, 10);
const addDays = (n) => {
  const d = new Date();
  d.setUTCHours(12, 0, 0, 0);
  d.setUTCDate(d.getUTCDate() + n);
  return d;
};
async function notes(who) {
  const r = await call(who, 'GET', '/notifications');
  return Array.isArray(r.json) ? r.json : [];
}
const count = async (who, text) => (await notes(who)).filter((n) => String(n.message).includes(text)).length;
const traces = async (id) => {
  const r = await call('amy', 'GET', `/automation/rules/${id}/traces`);
  return Array.isArray(r.json) ? r.json : [];
};
async function rule(who, doc) {
  const r = await call(who, 'POST', '/automation/rules', { format: 1, type: 'rule', enabled: true, ...doc });
  if (r.status !== 201) log('rule refused', doc.id, r.status, JSON.stringify(r.json).slice(0, 400));
  return r;
}
async function event(cal, body) {
  const r = await call('amy', 'POST', `/calendars/${cal}/events`, body);
  if (r.status !== 201) throw new Error(`event: ${r.status} ${JSON.stringify(r.json)}`);
  return r.json.id;
}
async function value(id, capability, v) {
  const r = await call('amy', 'GET', `/devices/${id}/values`);
  return (Array.isArray(r.json) ? r.json : []).find((x) => x.capability === capability && x.value === v)?.data;
}
const notify = (text) => ({ id: 'tell', do: 'notify', to: ['u_amy'], message: [{ text }] });

// ================================================================== set up
await start('first');
let r = await call('amy', 'POST', '/system/setup', {
  home_name: 'Calendar home', person: { name: 'Amy', user: 'amy', password: PASSWORD },
  time_zone: 'Europe/London', location: { latitude: 51.51, longitude: -0.13 }, language: 'en',
});
check('the home is set up', r.status === 200, JSON.stringify(r.json));
r = await call('amy', 'POST', '/people', { name: 'Ben', user: 'ben', password: PASSWORD, rights: { home: 'administer', protected_kinds: true } });
check('Ben is added', r.status === 201, JSON.stringify(r.json));
r = await call('ben', 'POST', '/session/sign-in', { user: 'ben', password: PASSWORD, device_name: 'Real run' });
check('Ben signs in', r.status === 200, JSON.stringify(r.json));
r = await call('amy', 'PATCH', '/modules/sim', { enabled: true });
for (let i = 0; i < 50; i++) {
  r = await call('amy', 'GET', '/modules/sim');
  if (r.json?.state === 'running') break;
  await sleep(200);
}
r = await call('amy', 'POST', '/modules/sim/setup', { flow: 'demo' });
await sleep(800);
const devices = (await call('amy', 'GET', '/devices')).json ?? [];
const door = devices.find((d) => d.parts?.some((p) => p.capabilities?.some((c) => c.capability === 'lock')));
check('the simulated home has a lock', !!door, devices.map((d) => d.kind).join(','));
const cals = {};
for (const name of ['Family', 'Inbox', 'Log', 'Loop']) {
  r = await call('amy', 'POST', '/calendars', { name });
  cals[name] = r.json.id;
}
check('four calendars kept in HomeSM', Object.values(cals).every(Boolean), JSON.stringify(cals));

// ================================================================== a protected rule and an untrusted calendar
{
  const doc = {
    id: 'door_for_piano', name: 'Door for the piano teacher',
    when: [{ id: 't', kind: 'calendar', moment: 'starts', offset: '-PT5M', calendars: [cals.Family], words: { match: 'any', words: ['piano'] } }],
    then: [{ id: 'open', do: 'command', target: { device: door.id, part: 'main' }, capability: 'lock', command: 'unlock' }],
  };
  r = await call('amy', 'POST', '/automation/rules', { format: 1, type: 'rule', enabled: true, ...doc });
  check('a rule on a lock refuses an untrusted calendar (untrusted_calendar)', r.status === 422 && JSON.stringify(r.json).includes('untrusted_calendar'), JSON.stringify(r.json));
  r = await call('amy', 'PATCH', `/calendars/${cals.Family}`, { trusted: true });
  check('an administrator marks Family trusted', r.status === 200, JSON.stringify(r.json));
  r = await call('amy', 'POST', '/automation/rules', { format: 1, type: 'rule', enabled: true, ...doc });
  check('the same rule is saved from a trusted calendar', r.status === 201, JSON.stringify(r.json));
  r = await call('amy', 'PATCH', `/calendars/${cals.Family}`, { trusted: false });
  r = await call('amy', 'GET', '/automation/health');
  check('rule health names the calendar that lost its trust (calendar_untrusted)', JSON.stringify(r.json).includes('calendar_untrusted'), JSON.stringify(r.json).slice(0, 600));
  await call('amy', 'DELETE', '/automation/rules/door_for_piano');
  await call('amy', 'PATCH', `/calendars/${cals.Family}`, { trusted: true });
}

// ================================================================== the moments to come, the store's rules, the holiday
const now = Date.now();
const T2 = Math.ceil((now + 14_000) / 1000) * 1000; // "Bins": runs, then kill -9
const T1 = Math.ceil((now + 40_000) / 1000) * 1000; // "Piano" and "Office": while the core is down
const TC = Math.ceil((now + 200_000) / 60_000) * 60_000; // "Choir", reminded a minute before
await event(cals.Family, { title: 'Bins out', starts: iso(T2), ends: iso(T2 + 600_000) });
await event(cals.Family, { title: 'Piano lesson', starts: iso(T1), ends: iso(T1 + 3_600_000) });
await event(cals.Family, { title: 'Office day', tags: ['office'], starts: iso(T1), ends: iso(T1 + 3_600_000) });
await event(cals.Family, { title: 'Choir', starts: iso(TC), ends: iso(TC + 3_600_000), reminders: [1], people: ['u_amy', 'u_ben'] });
log(`moments: Bins ${iso(T2)}, Piano and Office ${iso(T1)}, Choir ${iso(TC)} (reminder a minute before)`);
const fam = [cals.Family];
await rule('amy', { id: 'bins_once', name: 'Bins once', when: [{ id: 't', kind: 'calendar', moment: 'starts', calendars: fam, words: { match: 'any', words: ['bins'] } }], then: [notify('W34 bins ran')] });
await rule('amy', { id: 'piano_late', name: 'Piano late', when: [{ id: 't', kind: 'calendar', moment: 'starts', calendars: fam, words: { match: 'any', words: ['piano'] }, catch_up: { policy: 'late', within: 'PT15M' } }], then: [notify('W34 piano late ran')] });
await rule('amy', { id: 'piano_skip', name: 'Piano skip', when: [{ id: 't', kind: 'calendar', moment: 'starts', calendars: fam, words: { match: 'any', words: ['piano'] }, catch_up: { policy: 'skip' } }], then: [notify('W34 piano skip ran')] });
await rule('amy', { id: 'added_once', name: 'Added', when: [{ id: 't', kind: 'calendar', moment: 'added', calendars: fam, words: { match: 'any', words: ['dentist'] } }], then: [notify('W34 added ran')] });
r = await call('amy', 'POST', '/devices/helpers', { name: 'Office heat', type: 'calendar_schedule', calendars: fam, tags: ['office'], values: { unit: '°C', on: 21, off: 18 } });
check('a schedule from a calendar is added', r.status === 201, JSON.stringify(r.json));
const heat = r.json?.id;
check('the schedule is 18 before the office day', (await value(heat, 'number', 'value')) === 18, JSON.stringify(await call('amy', 'GET', `/devices/${heat}/values`)));
await event(cals.Family, { title: 'Dentist', starts: iso(now + 86_400_000), ends: iso(now + 86_400_000 + 3_600_000) });
await sleep(500);
check('added: the store change starts its rule once', (await count('amy', 'W34 added ran')) === 1);

// The holiday: an event of three nights for everyone who lives here.
const italy = await event(cals.Family, { title: 'Italy', all_day: true, starts: day(addDays(10)), ends: day(addDays(17)), people: ['u_amy', 'u_ben'] });
await sleep(300);
let q = (await notes('ben')).find((n) => n.actions?.some((a) => a.id === 'holiday_on'));
check('the Holiday is suggested to Ben', !!q && q.message.startsWith('Italy, '), JSON.stringify(await notes('ben')).slice(0, 600));
check('and to Amy', (await notes('amy')).some((n) => n.actions?.some((a) => a.id === 'holiday_on')));

// The loop guard and the write cap.
await rule('amy', { id: 'echo', name: 'Echo', when: [{ id: 't', kind: 'calendar', moment: 'added', calendars: [cals.Loop], skip: 'none' }],
  then: [{ id: 'add', do: 'command', target: { device: cals.Loop, part: 'main' }, capability: 'calendar', command: 'add_event', args: { title: { text: 'Echo' }, starts: { fn: 'now' } } }] });
await event(cals.Loop, { title: 'Seed', starts: iso(now + 7_200_000), ends: iso(now + 7_300_000) });
await sleep(1500);
r = await call('amy', 'GET', `/calendars/${cals.Loop}/occurrences?from=${iso(now - 86_400_000)}&to=${iso(now + 86_400_000)}`);
const echoes = (r.json?.occurrences ?? []).filter((o) => o.title === 'Echo').length;
check('a rule that writes into the calendar it watches does not start itself again (one Echo)', echoes === 1, JSON.stringify(r.json).slice(0, 500));
r = await call('amy', 'GET', '/automation/health');
check('rule health warns that it writes events that can start itself (starts_itself)', JSON.stringify(r.json).includes('starts_itself'), JSON.stringify(r.json).slice(0, 500));
await rule('amy', { id: 'copy', name: 'Copy', when: [{ id: 't', kind: 'calendar', moment: 'added', calendars: [cals.Inbox] }],
  then: [{ id: 'add', do: 'command', target: { device: cals.Log, part: 'main' }, capability: 'calendar', command: 'add_event', args: { title: { text: 'Copy' }, starts: { fn: 'now' } } }] });
for (let i = 0; i < 21; i++) await event(cals.Inbox, { title: `Note ${i}`, starts: iso(now + 3_600_000 + i * 60_000), ends: iso(now + 3_660_000 + i * 60_000) });
await sleep(2500);
r = await call('amy', 'GET', `/calendars/${cals.Log}/occurrences?from=${iso(now - 86_400_000)}&to=${iso(now + 86_400_000)}`);
const copies = (r.json?.occurrences ?? []).filter((o) => o.title === 'Copy').length;
const tc = await traces('copy');
check('the write cap: 20 events an hour from one rule, the 21st fails', copies === 20 && JSON.stringify(tc).includes('20'), `copies ${copies}; ${JSON.stringify(tc.slice(0, 1)).slice(0, 600)}`);

// Quiet hours on now, silent; Ben takes his reminders from his phone.
{
  const h = Number(new Intl.DateTimeFormat('en-GB', { hour: '2-digit', hour12: false, timeZone: 'Europe/London' }).format(new Date()));
  const hm = (x) => `${String((x + 24) % 24).padStart(2, '0')}:00`;
  r = await call('amy', 'PUT', '/quiet-hours', { on: true, from: hm(h - 1), until: hm(h + 2), silent_notifications: true });
  check('quiet hours are on now', r.status === 200 && r.json?.in_effect === true, JSON.stringify(r.json));
  const v = (await call('ben', 'GET', '/calendar/view')).json;
  v.settings = { ...(v.settings ?? {}), reminders_from: 'phone' };
  r = await call('ben', 'PUT', '/calendar/view', v);
  check('Ben takes his reminders from his phone', r.status === 200 || r.status === 204, JSON.stringify(r.json));
}

// ================================================================== kill -9 within a minute of a run
await sleep(Math.max(0, T2 + 1500 - Date.now()));
check('the bins moment ran once', (await count('amy', 'W34 bins ran')) === 1);
await stop('SIGKILL', 'kill -9, seconds after the run');
await start('after kill -9');
await sleep(4000);
check('after kill -9 and a start within the catch-up window: no second run', (await count('amy', 'W34 bins ran')) === 1);
check('the store change did not fire again after the start (index read again from home.db)', (await count('amy', 'W34 added ran')) === 1);
// The holiday's question survived the kill: Ben answers it now.
r = await call('ben', 'POST', `/notifications/${q.id}/answer`, { action: 'holiday_on' });
check('Ben puts the home on Holiday from a question asked before the kill', r.status === 204, JSON.stringify(r.json));
await sleep(500);
r = await call('amy', 'GET', '/presence');
check('the Holiday is on for the trip, with its event and its title', r.json?.holiday?.until === day(addDays(17)) && r.json?.holiday?.event?.title === 'Italy', JSON.stringify(r.json?.holiday));

// ================================================================== down while Piano and Office begin: catch-up both ways
await sleep(Math.max(0, T1 - 8000 - Date.now()));
await stop('SIGTERM', 'an outage over the piano lesson and the office day');
await sleep(Math.max(0, T1 + 70_000 - Date.now()));
await start('after the outage');
await sleep(4000);
check('catch-up late within 15 minutes: the piano rule ran late', (await count('amy', 'W34 piano late ran')) === 1);
check('catch-up skip: the other did not run', (await count('amy', 'W34 piano skip ran')) === 0);
const late = JSON.stringify(await traces('piano_late'));
check('the trace says which catch-up applied', late.includes('catch_up late'), late.slice(0, 600));
log('the late run says:', (await traces('piano_late'))[0]?.trigger?.facts?.catch_up);
check('the schedule from a calendar holds 21 at once after the outage', (await value(heat, 'number', 'value')) === 21);
check('no second bins run after a second start', (await count('amy', 'W34 bins ran')) === 1);

// No run after a resync: the same events brought in again from a file, the calendar's settings reloaded.
{
  const ics = (await fetch(`${api}/calendars/${cals.Family}/calendar.ics`, { headers: { Cookie: jars.amy, 'X-Requested-With': 'homesm' } }).then((x) => x.text()));
  r = await call('amy', 'POST', `/calendars/${cals.Family}/import`, { ics: ics.replace(/UID:[^\r\n]*/g, (u) => u), replace: false });
  log('import of the calendar written out again:', r.status, JSON.stringify(r.json).slice(0, 200));
  r = await call('amy', 'PATCH', `/calendars/${cals.Family}`, { colour: 'teal' });
  await sleep(1500);
  check('an import and a reload fire no added', (await count('amy', 'W34 added ran')) === 1);
}

// ================================================================== the holiday moved with its event, and ended
r = await call('amy', 'PATCH', `/calendars/${cals.Family}/events/${italy}`, { starts: day(addDays(11)), ends: day(addDays(18)) });
check('Italy moves a day', r.status === 200, JSON.stringify(r.json));
await sleep(300);
q = (await notes('ben')).find((n) => n.actions?.some((a) => a.id === 'holiday_move'));
check('asked to move the Holiday too', !!q && q.message.startsWith('Italy moved to '), JSON.stringify(await notes('ben')).slice(0, 400));
r = await call('ben', 'POST', `/notifications/${q.id}/answer`, { action: 'holiday_move' });
await sleep(500);
r = await call('amy', 'GET', '/presence');
check('the Holiday moved with it', r.json?.holiday?.until === day(addDays(18)), JSON.stringify(r.json?.holiday));
r = await call('amy', 'DELETE', `/calendars/${cals.Family}/events/${italy}`);
await sleep(300);
q = (await notes('ben')).find((n) => n.actions?.some((a) => a.id === 'holiday_end'));
check('asked to end the Holiday when Italy is removed', !!q && q.message.startsWith('Italy was removed'), JSON.stringify(await notes('ben')).slice(0, 400));
r = await call('ben', 'POST', `/notifications/${q.id}/answer`, { action: 'holiday_end' });
await sleep(500);
r = await call('amy', 'GET', '/presence');
check('the Holiday ended', !r.json?.holiday, JSON.stringify(r.json?.holiday));

// With the opt-in: set by itself from a trusted calendar, and undone.
r = await call('amy', 'PATCH', '/presence', { holiday_from_calendars: 'automatic' });
check('the home opts in', r.status === 200, JSON.stringify(r.json).slice(0, 300));
await event(cals.Log, { title: 'Coast', all_day: true, starts: day(addDays(30)), ends: day(addDays(33)), people: ['u_amy', 'u_ben'] });
await sleep(500);
r = await call('amy', 'GET', '/presence');
check('an untrusted calendar only suggests', !r.json?.holiday, JSON.stringify(r.json?.holiday));
await event(cals.Family, { title: 'Lakes', all_day: true, starts: day(addDays(3)), ends: day(addDays(6)), people: ['u_amy', 'u_ben'] });
await sleep(700);
r = await call('amy', 'GET', '/presence');
check('a trusted calendar sets it by itself', r.json?.holiday?.event?.automatic === true && r.json?.holiday?.until === day(addDays(6)), JSON.stringify(r.json?.holiday));
q = (await notes('ben')).find((n) => n.actions?.some((a) => a.id === 'holiday_undo'));
check('with a notice that undoes it', !!q && q.message.startsWith('The home is on Holiday'), JSON.stringify(await notes('ben')).slice(0, 400));
r = await call('ben', 'POST', `/notifications/${q.id}/answer`, { action: 'holiday_undo' });
await sleep(500);
r = await call('amy', 'GET', '/presence');
check('Undo ends it', !r.json?.holiday, JSON.stringify(r.json?.holiday));

// ================================================================== MCP read_calendar and add_event
{
  r = await call('amy', 'POST', '/tokens/assistants', { name: 'Real run assistant', level: 'control' });
  const secret = r.json?.secret;
  const mcp = async (name, args) => {
    const headers = { Authorization: `Bearer ${secret}`, 'Content-Type': 'application/json', Accept: 'application/json, text/event-stream', 'MCP-Protocol-Version': '2026-07-28', 'Mcp-Method': 'tools/call', 'Mcp-Name': name };
    const res = await fetch(`${base}/mcp/v1`, { method: 'POST', headers, body: JSON.stringify({ jsonrpc: '2.0', id: 1, method: 'tools/call', params: { name, arguments: args, _meta: { 'io.modelcontextprotocol/protocolVersion': '2026-07-28', 'io.modelcontextprotocol/clientCapabilities': {} } } }) });
    return (await res.json().catch(() => null))?.result;
  };
  const v = (await call('amy', 'GET', '/calendar/view')).json;
  v.settings = { ...(v.settings ?? {}), reminder: 15 };
  await call('amy', 'PUT', '/calendar/view', v);
  let t = await mcp('read_calendar', { from: iso(Date.now()), to: iso(Date.now() + 2 * 86_400_000), calendars: fam });
  check('MCP read_calendar reads the family calendar at the caller\'s level', t?.isError === false && JSON.stringify(t).includes('Dentist'), JSON.stringify(t).slice(0, 500));
  t = await mcp('add_event', { calendar: cals.Family, title: 'Parents evening', starts: iso(Date.now() + 3 * 86_400_000), duration: 'PT1H' });
  check('MCP add_event adds to a writable calendar', t?.isError === false, JSON.stringify(t).slice(0, 400));
  await sleep(500);
  r = await call('amy', 'GET', `/calendars/${cals.Family}`);
  const pe = (r.json?.items ?? []).find((e) => e.title === 'Parents evening');
  check('with the person\'s default reminder', JSON.stringify(pe?.reminders) === '[15]', JSON.stringify(pe));
}

// ================================================================== reminders in quiet hours
await sleep(Math.max(0, TC - 60_000 + 3000 - Date.now()));
{
  const a = (await notes('amy')).find((n) => String(n.message).startsWith('Choir'));
  check('the reminder reaches Amy, silent in quiet hours (importance low)', a?.importance === 'low', JSON.stringify(a));
  check('and none reaches Ben, who takes his from his phone', !(await notes('ben')).some((n) => String(n.message).startsWith('Choir')));
}

await stop('SIGTERM', 'the end');
console.log(stamp(), failed ? `${failed} FAILED` : 'ALL PASSED');
process.exit(failed ? 1 : 0);
