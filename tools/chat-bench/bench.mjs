// The chat bench's driver (README.md): sets homes up through the API as people would, opens event
// connections, writes messages, and asks core.sh, where the core runs, what the core's process
// did. Node 22, nothing installed: its own fetch and WebSocket.
//
//   node bench.mjs <figure>... [options]
//
// Figures: step, never, off, idle, load, floor, other, wide, where, files, building, bus, size,
// tests, and all (every one, in that order; size is the PC's and left out with --remote); probe,
// with probes (probe/) for programs, counts what is held. Several figures are taken in the order
// given; one that fails stops the cores it started, and the next is taken. Options (README.md):
//   --program <file>   the chat build where the core runs        --base <file>  the build before chat
//   --tests <file>     the core's test program where the core runs (step and tests)
//   --rounds 3         load and wide are taken this many times, each on a home of its own, the median kept
//   --floor-s 60       each stretch of the floor (a person's colour changed at load's pace)
//   --floor-rounds 5   floor: stretches of messages, each between two of the floor
//   --other-n 60       --bus-people 100  --bus-sensors 500  --bus-report-s 10  --bus-s 120
//   --data <folder>    where the core runs: the measurement's own data folders go under it
//   --state <folder>   here: the bench's people and their sessions (default: --data)
//   --url <address>    where this script reaches the core       (default http://127.0.0.1:18390)
//   --listen <addr>    what the core listens on                 (default 127.0.0.1:18390)
//   --remote <script>  runs core.sh on another machine: `sh <script> '<command>'`
//   --core-sh <file>   core.sh where the core runs              (default: beside this script)
//   --log <file>       the figures, appended                    --starts 5  --settle 20  --idle 60
//   --load-s 600       --marks-s 300   --wide-s 150   --where-s 60   --conversations 30
//   --high-load 0.5    a timed figure taken while the 1-minute load average per processor was at
//                      least this is taken again, and the lower of the two kept
//   --flats 25  --each 20  --used 8                              the building (README.md)
//
// The passwords are made here, for the bench only, and kept in --state with the sessions (mode
// 0600); nothing prints them.

import { spawn, spawnSync } from 'node:child_process';
import { randomBytes } from 'node:crypto';
import { appendFileSync, chmodSync, existsSync, mkdirSync, readFileSync, writeFileSync } from 'node:fs';
import { arch, platform } from 'node:os';
import { dirname, join } from 'node:path';
import { performance } from 'node:perf_hooks';
import { fileURLToPath } from 'node:url';

// ------------------------------------------------------------------ options

const argv = process.argv.slice(2);
const opt = { _: [] };
for (let i = 0; i < argv.length; i++) {
  const a = argv[i];
  if (a.startsWith('--')) opt[a.slice(2)] = argv[++i];
  else opt._.push(a);
}
const HERE = dirname(fileURLToPath(import.meta.url));
const cfg = {
  url: (opt.url ?? 'http://127.0.0.1:18390').replace(/\/$/, ''),
  listen: opt.listen ?? '127.0.0.1:18390',
  program: opt.program,
  base: opt.base,
  data: opt.data ?? '/tmp/chat-bench',
  state: opt.state ?? opt.data ?? '/tmp/chat-bench',
  remote: opt.remote,
  coreSh: opt['core-sh'] ?? join(HERE, 'core.sh'),
  log: opt.log,
  starts: Number(opt.starts ?? 5),
  settle: Number(opt.settle ?? 20),
  idle: Number(opt.idle ?? 60),
  loadS: Number(opt['load-s'] ?? 600),
  marksS: Number(opt['marks-s'] ?? 300),
  wideS: Number(opt['wide-s'] ?? 150),
  whereS: Number(opt['where-s'] ?? 60),
  conversations: Number(opt.conversations ?? 30),
  highLoad: Number(opt['high-load'] ?? 0.5),
  tests: opt.tests,
  rounds: Number(opt.rounds ?? 3),
  otherN: Number(opt['other-n'] ?? 60),
  busPeople: Number(opt['bus-people'] ?? 100),
  busSensors: Number(opt['bus-sensors'] ?? 500),
  busReportS: Number(opt['bus-report-s'] ?? 10),
  busS: Number(opt['bus-s'] ?? 120),
  floorS: Number(opt['floor-s'] ?? 60),
  floorRounds: Number(opt['floor-rounds'] ?? 5),
};
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

/** What core.sh says of a count the kernel does not keep (an SMHUB's has no /proc/<pid>/io and no
 * /proc/<pid>/smaps), and what a figure built on such a count says. */
const NOT_KEPT = 'not kept by this kernel';
const NOT_MEASURED = 'not measured here';

// ------------------------------------------------------------------ the log

/** Every figure, kept for the summary at the end of `all`. */
const figures = [];
function say(line = '') {
  console.log(line);
  if (cfg.log) appendFileSync(cfg.log, `${line}\n`);
}
/** One figure with its target and whether it meets it (`ok` null: no target, only reported);
 * `load`, for a timed figure, the machine's load average while it was taken (`timed`). */
function figure(what, measured, target, ok, load) {
  // A figure built on a count the kernel does not keep meets or misses nothing.
  if (String(measured).startsWith(NOT_MEASURED)) ok = null;
  figures.push({ what, measured, target, ok, load });
  say(`  FIGURE ${what}: ${measured}${target ? ` | target ${target}` : ''}${ok === null || ok === undefined ? '' : ok ? ' | meets' : ' | MISSES'}${load ? ` | ${load}` : ''}`);
}
/** A figure that cannot go on: thrown to the run, which stops the cores it started. */
class Failed extends Error {}
function fail(what, detail) {
  const line = `FAILED: ${what}${detail === undefined ? '' : `: ${typeof detail === 'string' ? detail : JSON.stringify(detail).slice(0, 600)}`}`;
  say(line);
  throw new Failed(line);
}

const median = (xs) => {
  const s = [...xs].sort((a, b) => a - b);
  if (!s.length) return NaN;
  const m = Math.floor(s.length / 2);
  return s.length % 2 ? s[m] : (s[m - 1] + s[m]) / 2;
};
/** The value below which `p` of the values lie (nearest rank). */
const quantile = (xs, p) => {
  const s = [...xs].sort((a, b) => a - b);
  return s[Math.min(s.length - 1, Math.max(0, Math.ceil(p * s.length) - 1))];
};
const f1 = (x) => (Number.isFinite(x) ? x.toFixed(1) : NOT_MEASURED);
const kib = (x) => (Number.isFinite(x) ? `${f1(x)} KiB` : NOT_MEASURED);
/** Bytes, or what stands in their place where the count is not kept. */
const bytesText = (x) => (Number.isFinite(x) ? `${Math.round(x)} B` : NOT_MEASURED);
const fixed = (x, digits) => (Number.isFinite(x) ? x.toFixed(digits) : NOT_MEASURED);

// ------------------------------------------------------------------ where the core runs

const quote = (w) => `'${String(w).replace(/'/g, `'\\''`)}'`;
function parse(out) {
  const r = { lines: [] };
  for (const l of out.split('\n')) {
    const i = l.indexOf('=');
    if (i < 1) continue;
    const k = l.slice(0, i);
    const v = l.slice(i + 1);
    r.lines.push([k, v]);
    if (k in r) r[k] = [].concat(r[k], v);
    else r[k] = v;
  }
  return r;
}
function command(words) {
  if (cfg.remote) return ['sh', [cfg.remote, `sh ${quote(cfg.coreSh)} ${words.map(quote).join(' ')}`]];
  return ['sh', [cfg.coreSh, ...words.map(String)]];
}
/** core.sh where the core runs, waited for. */
function at(...words) {
  const [p, a] = command(words);
  const r = spawnSync(p, a, { encoding: 'utf8', timeout: 900_000 });
  const out = parse(r.stdout ?? '');
  if (out.error || r.status !== 0) fail(`core.sh ${words[0]}`, out.error ?? r.stderr ?? r.status);
  return out;
}
/** The readings of core.sh still running beside a figure (atLater). A figure that fails ends them
 * with it: a reading of a stretch it no longer waits for would otherwise run on for the rest of
 * that stretch and say its end, a FAILED line, among the next figure's lines. `core.sh end` ends
 * them where they run, with the sleep each waits on: on a hub, ending the shell here that started
 * one (and the ssh under it) leaves the reading running there, and here it leaves its sleep. */
const readings = new Set();
function endReadings() {
  if (!readings.size) return;
  for (const c of readings) c.ended = true;
  const [p, a] = command(['end']);
  const r = spawnSync(p, a, { encoding: 'utf8', timeout: 120_000 });
  const out = parse(r.stdout ?? '');
  say(`  ended the readings it was taking (${readings.size}) where the core runs: ${r.status === 0 ? `${out.ended} ended, and ${out.children} ${out.children === '1' ? 'process' : 'processes'} they waited on` :`core.sh end failed: ${(r.stdout ?? '').trim() || r.status}`}`);
  for (const c of readings) c.kill();
  readings.clear();
}
/** core.sh where the core runs, beside what this script does meanwhile. */
function atLater(...words) {
  const [p, a] = command(words);
  const reading = new Promise((resolve, reject) => {
    const c = spawn(p, a, { stdio: ['ignore', 'pipe', 'pipe'] });
    readings.add(c);
    let out = '';
    c.stdout.on('data', (d) => (out += d));
    c.on('close', (code) => {
      readings.delete(c);
      if (c.ended) {
        reject(new Failed(`core.sh ${words[0]}: ended with the figure that failed`));
        return;
      }
      const r = parse(out);
      if (r.error || code !== 0) {
        try {
          fail(`core.sh ${words[0]}`, r.error ?? code);
        } catch (e) {
          reject(e);
        }
        return;
      }
      resolve(r);
    });
  });
  // One ended with its figure is waited for by nobody: its end is no unhandled rejection.
  reading.catch(() => {});
  return reading;
}
/** A count core.sh read; NaN where it said something else (`not kept by this kernel`). */
const num = (r, k) => {
  const v = Array.isArray(r[k]) ? r[k][0] : r[k];
  return typeof v === 'string' && /^-?\d+(\.\d+)?$/.test(v) ? Number(v) : NaN;
};
/** What core.sh read for `k`: the count, or what it said in its place. */
const raw = (r, k) => (Number.isFinite(num(r, k)) ? num(r, k) : String((Array.isArray(r[k]) ? r[k][0] : r[k]) ?? NOT_KEPT));

/** What a stretch on the core did (core.sh during), with the flash that holds the data folders. */
const during = (pid, seconds) => atLater('during', pid, seconds, cfg.data);

// ------------------------------------------------------------------ the machine's state

/** The machine's state where the core runs, from any reading of core.sh that holds it: the
 * 1-minute load average, the processors, and their clock where it can be read. */
function stateOf(r) {
  return { l1: num(r, 'load1'), l5: num(r, 'load5'), cpus: num(r, 'cpus'), mhz: r.clock_cpuinfo_mhz ?? NOT_KEPT, freq: r.clock_cpufreq_mhz ?? NOT_KEPT };
}
const loadNow = () => stateOf(at('load'));
/** The processor's clock: /proc/cpuinfo's figure and cpufreq's, lowest to highest where they differ. */
function clockText(l) {
  const mhz = (v) => v.replace('-', ' to ');
  const parts = [];
  if (/^\d/.test(l.mhz)) parts.push(`${mhz(l.mhz)} MHz by /proc/cpuinfo`);
  if (/^\d/.test(l.freq)) parts.push(`${mhz(l.freq)} MHz by cpufreq`);
  return parts.length ? `clock ${parts.join(', ')}` : 'clock not readable here';
}
const loadText = (l) => `load ${fixed(l.l1, 2)} of ${l.cpus} processors, ${clockText(l)}`;
const busyLoad = (l) => l.l1 >= cfg.highLoad * l.cpus;

// ------------------------------------------------------------------ the cores this script started

/** The cores started and not yet stopped: a figure that fails stops them, so that the next figure
 * never meets a core left running (core.sh start also refuses where something answers). */
const running = new Set();
function stopLeft() {
  for (const pid of running) {
    const [p, a] = command(['stop', pid]);
    const r = spawnSync(p, a, { encoding: 'utf8', timeout: 120_000 });
    say(`  stopped the core it started (pid ${pid}), left running by the figure: ${r.status === 0 ? 'stopped' : `core.sh stop failed: ${(r.stdout ?? '').trim() || r.status}`}`);
    running.delete(pid);
  }
}
for (const sig of ['SIGINT', 'SIGTERM', 'SIGHUP']) {
  process.on(sig, () => {
    say(`FAILED: stopped by ${sig}`);
    endReadings();
    stopLeft();
    process.exit(130);
  });
}
// What no figure caught: its cores are stopped before the script ends.
for (const ev of ['uncaughtException', 'unhandledRejection']) {
  process.on(ev, (e) => {
    if (!(e instanceof Failed)) say(`FAILED: ${e?.stack ?? e}`);
    endReadings();
    stopLeft();
    process.exit(1);
  });
}

// ------------------------------------------------------------------ the round trip to the core

/** The round trip to the core: the median of 20 GET /api/v1/health, one after another, taken at
 * the start of each figure (and of each round of `load`) once its first core answers. Over
 * Tailscale every delay holds one; each delay is given with it beside, and less it. */
let rtt = null;
let rttWanted = true;
async function roundTrip() {
  const xs = [];
  for (let i = 0; i < 20; i++) {
    const r = await fetchAgain(`${cfg.url}/api/v1/health`);
    await r.response.text();
    xs.push(performance.now() - r.t0);
  }
  return { ms: median(xs), min: Math.min(...xs), max: Math.max(...xs) };
}
/** A delay with the round trip beside it, and less it. */
const delayText = (ms, trip = rtt) =>
  trip ? `${f1(ms)} ms (${f1(ms - trip.ms)} ms less the round trip of ${f1(trip.ms)} ms)` : `${f1(ms)} ms`;

/** A timed figure (a delay, a processor time): `run()` answers `{ value, ... }`, the smaller the
 * better. The 1-minute load average is read before and after, and the higher kept with the run.
 * When it was at or above --high-load per processor, the figure is taken again and the run with
 * the lower value kept; `note` says both, so that neither is lost. */
async function timed(label, run) {
  const once = async () => {
    const before = loadNow();
    const r = await run();
    const after = loadNow();
    r.load = before.l1 >= after.l1 ? before : after;
    return r;
  };
  const first = await once();
  if (!busyLoad(first.load)) return { ...first, note: loadText(first.load), runs: [first] };
  say(`  ${label}: taken while the machine was busy (${loadText(first.load)}): taken again`);
  const second = await once();
  const kept = second.value < first.value ? second : first;
  const show = (r) => `${typeof r.value === 'number' ? f1(r.value) : r.value} at ${loadText(r.load)}`;
  return { ...kept, note: `${kept === first ? 'first' : 'second'} of two runs kept: ${show(first)}; again ${show(second)}`, runs: [first, second] };
}

// ------------------------------------------------------------------ the API

/** A request, asked again on a new connection when the one kept was a core's that stopped since
 * (a message asked again carries the same key, which stores nothing twice): the answer, when it
 * was asked, and the time to its head. */
async function fetchAgain(url, init) {
  for (let i = 0; ; i++) {
    try {
      const t0 = performance.now();
      const response = await fetch(url, init);
      return { response, t0, ms: performance.now() - t0 };
    } catch (e) {
      if (i >= 3 || e?.cause?.code !== 'UND_ERR_SOCKET') throw e;
      await sleep(100);
    }
  }
}

/** One person's way into the API: a session's cookie, and the home their requests are for. */
class Api {
  constructor(cookie = '', home = null) {
    this.cookie = cookie;
    this.home = home;
  }
  path(p) {
    return this.home ? `${cfg.url}/api/v1/homes/${this.home}/api${p}` : `${cfg.url}/api/v1${p}`;
  }
  async call(method, p, body) {
    const headers = { 'X-Requested-With': 'homesm', 'Accept-Language': 'en' };
    if (this.cookie) headers.Cookie = this.cookie;
    if (body !== undefined) headers['Content-Type'] = 'application/json';
    const { response: r, t0 } = await fetchAgain(this.path(p), { method, headers, body: body === undefined ? undefined : JSON.stringify(body) });
    const text = await r.text();
    const ms = performance.now() - t0;
    for (const c of r.headers.getSetCookie?.() ?? []) {
      const pair = c.split(';')[0];
      if (pair.includes('=') && !pair.endsWith('=')) this.cookie = pair;
    }
    let json = null;
    try {
      json = text ? JSON.parse(text) : null;
    } catch {
      json = text;
    }
    return { status: r.status, json, ms };
  }
  async ok(method, p, body) {
    const r = await this.call(method, p, body);
    if (r.status < 200 || r.status > 299) fail(`${method} ${p}`, { status: r.status, json: r.json });
    return r.json;
  }
}
const secret = () => randomBytes(18).toString('base64url');
const key = () => randomBytes(16).toString('hex');

// ------------------------------------------------------------------ the event connection

/** One event connection, as a page or the phone app holds it. */
class Conn {
  constructor(api, who) {
    this.api = api;
    this.who = who;
    this.listeners = new Set();
    this.waiting = new Map();
    this.frames = 0;
    this.bytes = 0;
    this.closed = false;
    this.alerts = 0;
    /** Frames by kind and topic (`changed chat:<cv>`, `state chat:<cv>`, `chat_alert`, …): a state
     * of a conversation that came after its first is a change read from the disk (`conn.rs`). */
    this.kinds = {};
  }
  /** The kinds counted from now on. */
  recount() {
    this.kinds = {};
  }
  open() {
    const base = cfg.url.replace(/^http/, 'ws');
    const url = this.api.home ? `${base}/api/v1/homes/${this.api.home}/events` : `${base}/ws/v1/events`;
    this.ws = new WebSocket(url, { headers: { Cookie: this.api.cookie } });
    this.ws.onmessage = (e) => {
      const at = performance.now();
      const text = typeof e.data === 'string' ? e.data : Buffer.from(e.data).toString();
      this.frames++;
      this.bytes += text.length;
      let m;
      try {
        m = JSON.parse(text);
      } catch {
        return;
      }
      if (m.type === 'chat_alert') this.alerts++;
      const kind = `${m.type}${m.topic ? ` ${m.topic.startsWith('chat:') ? 'chat:<cv>' : m.topic}` : ''}`;
      this.kinds[kind] = (this.kinds[kind] ?? 0) + 1;
      if ((m.type === 'state' || m.type === 'error') && m.topic && this.waiting.has(m.topic)) {
        this.waiting.get(m.topic)(m);
        this.waiting.delete(m.topic);
      }
      for (const f of this.listeners) f(m, at, text);
    };
    this.ws.onclose = () => (this.closed = true);
    return new Promise((resolve, reject) => {
      this.ws.onopen = () => resolve(this);
      this.ws.onerror = (e) => reject(new Error(`event connection of ${this.who}: ${e.message ?? 'failed'}`));
    });
  }
  /** Subscribes and waits for each topic's state or error: the answers by topic. */
  async sub(topics) {
    const answers = {};
    const done = topics.map(
      (t) =>
        new Promise((resolve) => {
          const timer = setTimeout(() => resolve((answers[t] = { type: 'timeout' })), 20_000);
          this.waiting.set(t, (m) => {
            clearTimeout(timer);
            resolve((answers[t] = m));
          });
        }),
    );
    this.ws.send(JSON.stringify({ op: 'sub', topics }));
    await Promise.all(done);
    return answers;
  }
  close() {
    this.closed = true;
    try {
      this.ws.close();
    } catch {
      /* already closed */
    }
  }
}

/** What a page of the home holds besides chat. */
const BASE_TOPICS = ['system', 'places', 'devices', 'operations', 'menu'];

// ------------------------------------------------------------------ a household of the bench

const FAMILY = [
  { name: 'Amy', user: 'amy', preset: 'hosts' },
  { name: 'Ben', user: 'ben', preset: 'hosts' },
  { name: 'Cleo', user: 'cleo', preset: 'young_ones' },
  { name: 'Dan', user: 'dan', preset: 'young_ones' },
  { name: 'Eva', user: 'eva', preset: 'young_ones' },
  { name: 'Finn', user: 'finn', preset: 'young_ones' },
  { name: 'Gus', user: 'gus', preset: 'young_ones' },
  { name: 'Hana', user: 'hana', preset: 'young_ones' },
];

/** The bench's own folders: core.sh refuses any other, so the owner's home is never touched. */
const folder = (name) => `${cfg.data}/chat-bench-${name}`;
const stateFile = (name) => join(cfg.state, `chat-bench-${name}.people.json`);
function keep(name, st) {
  mkdirSync(cfg.state, { recursive: true });
  writeFileSync(stateFile(name), JSON.stringify(st), { mode: 0o600 });
  chmodSync(stateFile(name), 0o600);
}
const kept = (name) => JSON.parse(readFileSync(stateFile(name), 'utf8'));

async function startCore(program, name) {
  const r = at('start', program, folder(name), cfg.listen);
  const pid = num(r, 'pid');
  running.add(pid);
  if (rttWanted) {
    rttWanted = false;
    rtt = await roundTrip();
    say(`  the round trip to the core: ${f1(rtt.ms)} ms, the median of 20 GET /api/v1/health (${f1(rtt.min)} to ${f1(rtt.max)} ms)`);
  }
  return { pid, ready: num(r, 'ready_ms') };
}
function stopCore(pid) {
  const r = at('stop', pid);
  running.delete(pid);
  return r;
}
const snap = (pid) => at('snap', pid);

/** A new household: the first run, then the people, each signed in once. */
async function household(program, name, count) {
  at('clean', folder(name));
  const { pid } = await startCore(program, name);
  // Beyond the family's eight, the household's other people (the event bus's 100 members).
  const who = (i) => FAMILY[i] ?? { name: `Person ${i + 1}`, user: `p${i + 1}`, preset: 'young_ones' };
  const people = Array.from({ length: count }, (_, i) => ({ ...who(i), password: secret() }));
  const admin = new Api();
  await admin.ok('POST', '/system/setup', {
    home_name: 'Bench home',
    time_zone: 'Europe/London',
    language: 'en',
    person: { name: people[0].name, user: people[0].user, password: people[0].password },
  });
  people[0].cookie = admin.cookie;
  people[0].id = (await admin.ok('GET', '/session')).person.id;
  const groups = await admin.ok('GET', '/people/groups');
  const group = (preset) => (groups.groups ?? groups).find((g) => g.preset === preset)?.id;
  for (const p of people.slice(1)) {
    const made = await admin.ok('POST', '/people', { name: p.name, user: p.user, password: p.password, groups: [group(p.preset)] });
    p.id = made.id;
  }
  if (people[0].preset && group('hosts')) {
    const me = await admin.ok('GET', `/people/${people[0].id}`);
    if (!(me.groups ?? []).includes(group('hosts'))) await admin.ok('PATCH', `/people/${people[0].id}`, { groups: [group('hosts')] });
  }
  for (const p of people.slice(1)) {
    const a = new Api();
    await a.ok('POST', '/session/sign-in', { user: p.user, password: p.password, device_name: 'chat-bench' });
    p.cookie = a.cookie;
  }
  const st = { people };
  keep(name, st);
  return { pid, st };
}

/** Each person's way in after a start: the session kept, or signed in again. */
async function ways(name, st) {
  let changed = false;
  for (const p of st.people) {
    const a = new Api(p.cookie);
    const r = await a.call('GET', '/session');
    if (r.status !== 200) {
      await a.ok('POST', '/session/sign-in', { user: p.user, password: p.password, device_name: 'chat-bench' });
      p.cookie = a.cookie;
      changed = true;
    }
    p.api = new Api(p.cookie);
  }
  if (changed) keep(name, { ...st, people: st.people.map(({ api, ...p }) => p) });
  return st.people;
}

/** Event connections: `n` for each of these people, each holding `topics(person, i)`. */
async function connect(people, n, topics) {
  const conns = [];
  for (const p of people) {
    for (let i = 0; i < n; i++) {
      const c = await new Conn(new Api(p.cookie, p.api?.home ?? null), p.name).open();
      c.person = p;
      c.index = i;
      const t = topics(p, i);
      const answers = await c.sub(t);
      for (const [topic, m] of Object.entries(answers)) {
        if (m.type !== 'state' && !(m.type === 'error' && m.error?.code === 'chat_off')) fail(`subscribing ${p.name} to ${topic}`, m);
      }
      conns.push(c);
    }
  }
  return conns;
}
const closeAll = (conns) => conns.forEach((c) => c.close());
/** Frames by kind: of a connection, or a stretch's count of them (writing()). */
const kindsText = (c) =>
  Object.entries(c?.kinds ?? c ?? {})
    .sort((a, b) => b[1] - a[1])
    .map(([k, n]) => `${k} ${n}`)
    .join(', ');

/** Turns chat on and makes the conversations of a family: Family, a direct one for each pair, and
 * groups of three, with one message in each: `count` in all. */
async function conversations(people, count) {
  const admin = new Api(people[0].cookie);
  await admin.ok('PUT', '/chat', { on: true });
  const list = await admin.ok('GET', '/chat/conversations');
  const family = list.find((c) => c.kind === 'home').id;
  const made = [{ id: family, kind: 'home', by: people[0] }];
  const n = people.length;
  for (let i = 0; i < n && made.length < count; i++) {
    for (let j = i + 1; j < n && made.length < count; j++) {
      const a = new Api(people[i].cookie);
      const r = await a.ok('POST', '/chat/conversations', { kind: 'direct', client_id: key(), members: [{ kind: 'person', id: people[j].id }] });
      made.push({ id: r.id, kind: 'direct', by: people[i] });
    }
  }
  // Groups made by those who made the fewest so far: at most 10 new conversations a day each.
  const madeBy = new Map(people.map((p) => [p.id, made.filter((c) => c.by === p).length]));
  for (let g = 1; made.length < count; g++) {
    const by = [...people].sort((a, b) => madeBy.get(a.id) - madeBy.get(b.id))[0];
    madeBy.set(by.id, madeBy.get(by.id) + 1);
    const at = people.indexOf(by);
    const others = [people[(at + 1) % n], people[(at + 2) % n]];
    const r = await new Api(by.cookie).ok('POST', '/chat/conversations', {
      kind: 'group',
      client_id: key(),
      name: `Group ${g}`,
      members: others.map((p) => ({ kind: 'person', id: p.id })),
    });
    made.push({ id: r.id, kind: 'group', by });
  }
  for (const c of made) {
    await write(new Api(c.by.cookie), c.id, `The first words in ${c.kind} ${c.id.slice(-4)}.`);
  }
  return { family, conversations: made.map((c) => ({ id: c.id, kind: c.kind })) };
}

/** Writes one message, waiting as the pace says when it answers 429: its answer and the time the
 * writer waited for it. */
async function write(api, cv, words) {
  const body = { client_id: key(), parts: [{ kind: 'text', text: words }] };
  for (let i = 0; i < 20; i++) {
    const r = await api.call('POST', `/chat/conversations/${cv}/messages`, body);
    if (r.status === 201 || r.status === 200) return r;
    if (r.status === 429) {
      await sleep(1000 * Math.max(1, r.json?.error?.retry_after_s ?? r.json?.retry_after_s ?? 1));
      continue;
    }
    fail(`writing in ${cv}`, { status: r.status, json: r.json });
  }
  fail(`writing in ${cv}`, 'the pace kept answering 429');
}

/** Words of `n` characters, with a mark to find them by. */
function words(n, mark) {
  const s = `${mark} `;
  const fill = 'The washing is done and the bread is in the oven, who takes the bins out tonight? ';
  let t = s;
  while (t.length < n) t += fill;
  return t.slice(0, n);
}

// ------------------------------------------------------------------ one start, measured

/** Starts the core on a data folder made before, opens connections, and reads the process: after
 * `settle` s with `first` connections, an idle stretch, then with `second` more. */
async function oneStart(program, name, { first, second = null, topics, after = null }) {
  const st = kept(name);
  const { pid, ready } = await startCore(program, name);
  // The core alone: started, nothing asked yet.
  await sleep(2000);
  const alone = snap(pid);
  const people = await ways(name, st);
  const conns = await connect(people.slice(0, first.people), first.each, topics);
  // Each topic was answered by now: the last use of a chat file (an open subscription is none).
  const answered = performance.now();
  await sleep(cfg.settle * 1000);
  const a = snap(pid);
  // A probe for the program (probe/) also says what Rust and SQLite hold.
  if (/probe/.test(program)) a.held = held(pid, name);
  const idle = await during(pid, cfg.idle);
  let b = null;
  if (second) {
    conns.push(...(await connect(people.slice(0, second.people), second.each, topics)));
    await sleep(cfg.settle * 1000);
    b = snap(pid);
    if (/probe/.test(program)) b.held = held(pid, name);
  }
  const extra = after ? await after(pid, people, conns, answered) : null;
  closeAll(conns);
  await sleep(500);
  stopCore(pid);
  return { ready, alone, a, idle, b, extra };
}

function reportStarts(label, runs) {
  const col = (f) => runs.map(f);
  // Each start's reading as core.sh gave it; the median only where every one is a count.
  const line = (what, xs) => say(`  ${label} ${what}: ${xs.join(', ')} (median ${xs.every(Number.isFinite) ? f1(median(xs)) : NOT_MEASURED})`);
  line('ready ms', col((r) => r.ready));
  line('RssAnon KiB of the core alone, 2 s after its start', col((r) => raw(r.alone, 'rss_anon_kib')));
  line('RssAnon KiB', col((r) => raw(r.a, 'rss_anon_kib')));
  if (runs[0].b) line('RssAnon KiB with more connections', col((r) => raw(r.b, 'rss_anon_kib')));
  // RssAnon leaves out what was moved to swap: a figure is sound only while this stays 0.
  line('VmSwap KiB (own memory in swap)', col((r) => raw(r.a, 'swap_kib')));
  line('open files', col((r) => num(r.a, 'fds')));
  line('chat files open', col((r) => num(r.a, 'chat_files')));
  line('threads', col((r) => num(r.a, 'threads')));
  line(`wake-ups in ${cfg.idle} s idle`, col((r) => raw(r.idle, 'wakeups')));
  line(`processor ms in ${cfg.idle} s idle`, col((r) => num(r.idle, 'cpu_ms')));
  line(`bytes written in ${cfg.idle} s idle`, col((r) => raw(r.idle, 'write_bytes')));
  line(`bytes written in ${cfg.idle} s idle to the flash that holds the data (${runs[0].idle.disk}), every process`, col((r) => raw(r.idle, 'disk_written')));
  line(`the machine's 1-minute load average at the readings (${num(runs[0].a, 'cpus')} processors)`, col((r) => num(r.a, 'load1')));
  say(`  ${label} the processor's clock at the readings: ${col((r) => clockText(stateOf(r.a))).join(' | ')}`);
  const woke = runs.map((r) => [].concat(r.idle.woke ?? []).join(' '));
  say(`  ${label} threads that woke: ${woke.join(' | ')}`);
  if (runs[0].a.held) {
    line('the probe: Rust B', col((r) => r.a.held.rust));
    line('the probe: SQLite B', col((r) => r.a.held.sqlite));
    if (runs[0].b?.held) line('the probe with more connections: Rust B', col((r) => r.b.held.rust));
    if (runs[0].b?.held) line('the probe with more connections: SQLite B', col((r) => r.b.held.sqlite));
  }
  return {
    alone: median(col((r) => num(r.alone, 'rss_anon_kib'))),
    rss: median(col((r) => num(r.a, 'rss_anon_kib'))),
    rss2: runs[0].b ? median(col((r) => num(r.b, 'rss_anon_kib'))) : null,
    fds: median(col((r) => num(r.a, 'fds'))),
    chat: Math.max(...col((r) => num(r.a, 'chat_files'))),
    threads: median(col((r) => num(r.a, 'threads'))),
    wakeups: median(col((r) => num(r.idle, 'wakeups'))),
    idleS: cfg.idle,
    cpu: median(col((r) => num(r.idle, 'cpu_ms'))),
  };
}

const results = {};

// ------------------------------------------------------------------ never turned on

async function never() {
  say('== never turned on: the build before chat and the chat build, the same home, chat never on');
  for (const [build, program] of [['base', cfg.base], ['chat', cfg.program]]) {
    if (!program) fail(`never: --${build === 'base' ? 'base' : 'program'} names no program`);
    const name = `never-${build}`;
    const { pid } = await household(program, name, 6);
    stopCore(pid);
    const runs = [];
    for (let i = 0; i < cfg.starts; i++) {
      runs.push(
        await oneStart(program, name, {
          first: { people: 6, each: 1 },
          second: { people: 6, each: 1 },
          topics: () => BASE_TOPICS,
          after: async (pid2, people) => {
            const files = at('files', folder(name));
            const settings = build === 'chat' ? await people[0].api.ok('GET', '/chat') : null;
            return { files, settings, maps: at('smaps', pid2) };
          },
        }),
      );
    }
    results[name] = reportStarts(build, runs);
    const maps = runs.at(-1).extra.maps;
    say(`  ${build} own memory by mapping, kB (the last start, 12 connections): ${maps.smaps ?? [].concat(maps.anon ?? []).join(' ')}`);
    if (build === 'chat') {
      const last = runs.at(-1).extra;
      figure('never turned on: a chat folder in the data folder', last.files.chat_folder === '1' ? 'yes' : 'none', 'none', last.files.chat_folder === '0');
      figure('never turned on: GET /chat', JSON.stringify(last.settings), '{"on":false}', last.settings?.on === false && Object.keys(last.settings).length === 1);
    }
  }
  const b = results['never-base'];
  const c = results['never-chat'];
  figure('never turned on: RssAnon of the core alone 2 s after its start, chat build less the build before', kib(c.alone - b.alone), 'within 16 KiB', c.alone - b.alone <= 16);
  figure('never turned on: RssAnon, chat build less the build before (median of starts, 6 connections)', kib(c.rss - b.rss), 'within 16 KiB', c.rss - b.rss <= 16);
  figure('never turned on: RssAnon difference with 12 connections', kib(c.rss2 - b.rss2), 'within 16 KiB', c.rss2 - b.rss2 <= 16);
  figure('never turned on: chat files open', String(c.chat), '0', c.chat === 0);
  figure('never turned on: open files, chat build / before', `${c.fds} / ${b.fds}`, 'the same', c.fds === b.fds);
  figure('never turned on: threads, chat build / before', `${c.threads} / ${b.threads}`, 'the same', c.threads === b.threads);
  figure(`never turned on: wake-ups in an idle ${cfg.idle} s, chat build / before (medians)`, wakeText(c.wakeups, b.wakeups), WAKE_TARGET, noMoreWakeups(c.wakeups, b.wakeups, cfg.idle));
}

/** Wake-ups against the same build's (docs/targets.md, "Chat", never on and on and idle):
 * no more than it, within 2 a minute and one ping a connection each two minutes; fewer is not a
 * miss. `n` and `ref` are counted over `seconds` and `refSeconds`; `extra` a minute is what rides
 * the minute's tick. */
const WAKE_SLACK_PER_MINUTE = 2;
/** The core pings a connection it heard nothing from for 120 s: once each two minutes for each of
 * the connections an idle stretch is counted over, which send nothing of their own. */
const PINGS_PER_MINUTE = 0.5;
const IDLE_CONNECTIONS = 6;
const WAKE_TARGET = 'no more than the same build (within 2 a minute, one ping a connection each two minutes counted)';
const perMinute = (n, seconds) => (n * 60) / seconds;
const noMoreWakeups = (n, ref, seconds, refSeconds = seconds, extra = 0) =>
  Number.isFinite(n) && Number.isFinite(ref)
    ? perMinute(n, seconds) - perMinute(ref, refSeconds) <= WAKE_SLACK_PER_MINUTE + IDLE_CONNECTIONS * PINGS_PER_MINUTE + extra
    : null;
const wakeText = (a, b) => (Number.isFinite(a) && Number.isFinite(b) ? `${a} / ${b}` : NOT_MEASURED);

// ------------------------------------------------------------------ turned off again

async function off() {
  say('== turned off again: the chat build, chat turned on, used, turned off; against it never on');
  const name = 'off-chat';
  const { pid, st } = await household(cfg.program, name, 6);
  const made = await conversations(st.people, cfg.conversations);
  for (let i = 0; i < 30; i++) await write(new Api(st.people[i % 6].cookie), made.family, words(120, `off ${i}`));
  await new Api(st.people[0].cookie).ok('PUT', '/chat', { on: false });
  stopCore(pid);
  const runs = [];
  for (let i = 0; i < cfg.starts; i++) {
    runs.push(
      await oneStart(cfg.program, name, {
        first: { people: 6, each: 1 },
        second: { people: 6, each: 1 },
        topics: () => BASE_TOPICS,
        after: async () => ({ files: at('files', folder(name)) }),
      }),
    );
  }
  const r = (results[name] = reportStarts('off', runs));
  const files = [].concat(runs.at(-1).extra.files.file ?? []);
  say(`  off: the kept chat file: ${files.join(', ')}`);
  const c = results['never-chat'];
  if (!c) {
    say('  (run `never` first for the comparison)');
    return;
  }
  figure('turned off again: RssAnon less never on (medians, 6 connections)', kib(r.rss - c.rss), 'the same as never on (within 16 KiB)', r.rss - c.rss <= 16);
  figure('turned off again: RssAnon less never on, 12 connections', kib(r.rss2 - c.rss2), 'within 16 KiB', r.rss2 - c.rss2 <= 16);
  figure('turned off again: chat files open', String(r.chat), '0 (the file kept on the disk, closed)', r.chat === 0 && files.length > 0);
  figure('turned off again: open files / never on', `${r.fds} / ${c.fds}`, 'the same', r.fds === c.fds);
  figure('turned off again: threads / never on', `${r.threads} / ${c.threads}`, 'the same', r.threads === c.threads);
  figure(`turned off again: wake-ups in an idle ${cfg.idle} s / never on`, wakeText(r.wakeups, c.wakeups), `${WAKE_TARGET}, but for chat's one timer`, noMoreWakeups(r.wakeups, c.wakeups, cfg.idle, c.idleS ?? cfg.idle));
}

// ------------------------------------------------------------------ on and idle

async function idle() {
  say(`== on and idle: 6 people, their 6 connections, ${cfg.conversations} conversations`);
  const name = 'idle-chat';
  const { pid, st } = await household(cfg.program, name, 6);
  const made = await conversations(st.people, cfg.conversations);
  keep(name, { ...st, ...made });
  stopCore(pid);
  const topics = (p, i) => (p === st.people[0] || p.name === 'Amy') && i === 0 ? [...BASE_TOPICS, 'chats', 'chat_count', `chat:${made.family}`] : [...BASE_TOPICS, 'chats', 'chat_count'];
  const runs = [];
  for (let i = 0; i < cfg.starts; i++) {
    const last = i === cfg.starts - 1;
    runs.push(
      await oneStart(cfg.program, name, {
        first: { people: 6, each: 1 },
        topics,
        after: last
          ? async (pid2, _people, _conns, used) => {
              // The file still open, from about 80 s to 260 s after its last use: the minute's
              // tick asks the writer to write what waits and close what is idle.
              const open = await during(pid2, 180);
              // The file's last use was the subscriptions' states, read when they were answered.
              const c = at('closed', pid2, 480);
              const closedAt = c.closed_after_s === 'none' ? NaN : (performance.now() - used) / 1000;
              const after = snap(pid2);
              // The file closed, the subscriptions still open.
              const shut = await during(pid2, 120);
              // The connections closed too: what stays is the core's own, or what its allocator kept.
              closeAll(_conns);
              await sleep(5000);
              const bare = snap(pid2);
              return { closedAt, after, open, shut, bare };
            }
          : null,
      }),
    );
  }
  const r = (results[name] = reportStarts('idle', runs));
  const c = results['never-chat'];
  const x = runs.at(-1).extra;
  const woke = (d) => [].concat(d.woke ?? []).join(' ');
  say(`  idle: after the file closed: RssAnon ${raw(x.after, 'rss_anon_kib')} KiB, chat files open ${num(x.after, 'chat_files')}; the connections closed too: ${raw(x.bare, 'rss_anon_kib')} KiB (never on, the core alone: ${c?.alone ?? '-'} KiB)`);
  say(`  idle: the file open, ${x.open.seconds} s: wake-ups ${x.open.wakeups} (${woke(x.open)}); the file closed, ${x.shut.seconds} s: wake-ups ${x.shut.wakeups} (${woke(x.shut)})`);
  figure('on and idle: the chat file closed, seconds after its last use', f1(x.closedAt), "at the first minute's tick after 300 s (300 to 360 s)", x.closedAt >= 300 && x.closedAt <= 362);
  if (c) {
    const refS = c.idleS ?? cfg.idle;
    const perMin = (d) => perMinute(num(d, 'wakeups'), num(d, 'seconds'));
    const minText = (d) => (Number.isFinite(perMin(d)) && Number.isFinite(c.wakeups) ? `${f1(perMin(d))} / ${f1(perMinute(c.wakeups, refS))}` : NOT_MEASURED);
    // What is held is read once the file has closed; while it is open, its writing
    // connection counts under SQLite's caches, at most 96 KiB a file, beside the 32 KiB.
    figure('on and idle: RssAnon held, file open, less never on (medians, 6 connections)', kib(r.rss - c.rss), 'at most 32 KiB held and 96 KiB for the open file (128 KiB)', r.rss - c.rss <= 32 + 96);
    figure('on and idle: RssAnon held after the file closed, less never on', kib(num(x.after, 'rss_anon_kib') - c.rss), 'at most 32 KiB', num(x.after, 'rss_anon_kib') - c.rss <= 32);
    // With a file open, the minute's tick's call to the writer and its answer ride the tick.
    figure(`on and idle: wake-ups in an idle ${cfg.idle} s, the file open, / never on (medians)`, wakeText(r.wakeups, c.wakeups), `${WAKE_TARGET}, but for what rides the minute's tick while a file is open (up to 3 a minute)`, noMoreWakeups(r.wakeups, c.wakeups, cfg.idle, refS, 3));
    figure('on and idle: wake-ups a minute, the file open (180 s) / never on', minText(x.open), `${WAKE_TARGET}, but for the tick's call to the writer (up to 3 a minute)`, noMoreWakeups(num(x.open, 'wakeups'), c.wakeups, num(x.open, 'seconds'), refS, 3));
    figure('on and idle: wake-ups a minute, the file closed (120 s) / never on', minText(x.shut), WAKE_TARGET, noMoreWakeups(num(x.shut, 'wakeups'), c.wakeups, num(x.shut, 'seconds'), refS));
    figure('on and idle: threads / never on', `${r.threads} / ${c.threads}`, 'no task of its own', r.threads === c.threads);
  }
}

// ------------------------------------------------------------------ in use: a family

/** People write into a conversation at `perMinute` messages a minute all together, for `seconds`:
 * each message of `size` characters. Readers' first connections move their read marks as a page
 * does, at most once in 2 s, when `marks`. With `send`, each request is `send(i)` instead, at the
 * same pace (the floor's). What was answered, and each answer's time. */
async function family(people, conns, cv, { seconds, perMinute, size, marks, mark = 'load', send = null, progress = {} }) {
  const gap = 60_000 / perMinute;
  const end = performance.now() + seconds * 1000;
  let n = 0;
  progress.stored = 0;
  const answers = [];
  const pending = [];
  let lastMark = new Map();
  const reader = (c) => (m) => {
    if (!marks || m.type !== 'changed' || m.topic !== `chat:${cv}` || !m.data?.message) return;
    if (m.data.message.author?.id === c.person.id) return;
    const now = performance.now();
    if (now - (lastMark.get(c) ?? 0) < 2000) return;
    lastMark.set(c, now);
    c.api.call('POST', `/chat/conversations/${cv}/read`, { seq: m.data.seq, epoch: m.data.epoch }).catch(() => {});
  };
  const readers = conns.filter((c) => c.index === 0);
  const hooks = readers.map((c) => {
    const f = reader(c);
    c.listeners.add(f);
    return [c, f];
  });
  let i = 0;
  try {
    while (performance.now() < end) {
      const t = performance.now();
      const p = people[i % people.length];
      i++;
      const sent = (send ? send(i) : write(p.api, cv, words(size, `${mark} ${i}`))).then((r) => {
        n++;
        progress.stored = n;
        answers.push(r.ms);
      });
      // A request that fails fails the stretch at its end; none is left unhandled meanwhile.
      sent.catch(() => {});
      pending.push(sent);
      const wait = gap - (performance.now() - t);
      if (wait > 0) await sleep(wait);
    }
    await Promise.all(pending);
  } finally {
    for (const [c, f] of hooks) c.listeners.delete(f);
  }
  return { stored: n, answers };
}

/** Messages written by 6 people for `seconds` while the core's processor time is read: per message
 * over the whole stretch, less the idle rate, and per minute (whether a message costs more as the
 * conversation grows). What each connection got, by kind; the flash that holds the data, every
 * process's writes, beside the process's own. */
async function writing(pid, people, conns, cv, rate, opts) {
  for (const c of conns) c.recount();
  let peak = 0;
  const progress = {};
  const minutes = [];
  const readMinutes = [];
  const s0 = snap(pid);
  let last = { cpu: num(s0, 'cpu_ticks'), rchar: num(s0, 'rchar'), n: 0, t: performance.now() };
  const hz = num(s0, 'hz');
  let watchError = null;
  const watch = setInterval(() => {
    try {
      const s = snap(pid);
      peak = Math.max(peak, num(s, 'rss_anon_kib'));
      const cpu = num(s, 'cpu_ticks');
      const n = progress.stored ?? 0;
      const t = performance.now();
      if (n > last.n) minutes.push(((cpu - last.cpu) * 1000) / hz / (n - last.n) - (rate('cpu_ms') * (t - last.t)) / 1000 / (n - last.n));
      if (n > last.n) readMinutes.push((num(s, 'rchar') - last.rchar) / (n - last.n));
      last = { cpu, rchar: num(s, 'rchar'), n, t };
    } catch (e) {
      watchError ??= e;
    }
  }, 60_000);
  let busy;
  let w;
  try {
    [busy, w] = await Promise.all([during(pid, opts.seconds + 2), family(people, conns, cv, { ...opts, progress })]);
  } finally {
    clearInterval(watch);
  }
  if (watchError) throw watchError;
  const after = snap(pid);
  peak = Math.max(peak, num(after, 'rss_anon_kib'));
  const secs = num(busy, 'seconds');
  const per = (k) => (num(busy, k) - rate(k) * secs) / w.stored;
  const page = conns.find((c) => c.index === 0);
  const phone = conns.find((c) => c.index === 1);
  return {
    value: per('cpu_ms'),
    cpuPer: per('cpu_ms'),
    bytesPer: per('write_bytes'),
    diskPer: per('disk_written'),
    disk: busy.disk,
    wakePer: per('wakeups'),
    syscwPer: per('syscw'),
    syscrPer: per('syscr'),
    rcharPer: per('rchar'),
    peak,
    after,
    busy,
    w,
    minutes,
    readMinutes,
    load: stateOf(busy),
    page,
    phone,
    // What the connections got in this stretch: a later stretch counts afresh.
    pageKinds: { ...page?.kinds },
    phoneKinds: { ...phone?.kinds },
  };
}
const minutesText = (xs) => xs.map((x) => fixed(x, 1)).join(', ');
/** A stretch's writes and reads a message, as the process counts them (`/proc/<pid>/io`). */
const ioText = (r) =>
  Number.isFinite(r.syscwPer)
    ? `${fixed(r.syscwPer, 1)} writes (syscw), ${fixed(r.syscrPer, 1)} reads (syscr) of ${bytesText(r.rcharPer)}`
    : `writes and reads (syscw, syscr, rchar) ${NOT_MEASURED}: ${NOT_KEPT}`;
/** What a stretch wrote a message: the process's own count, and the device's beside it. */
const writtenLine = (r) => `written a message: by the process ${bytesText(r.bytesPer)}; to the device that holds the data (${r.disk}), every process, less idle, ${bytesText(r.diskPer)}`;
const lineOf = (r) => r.lines.filter(([k]) => k !== 'woke').map(([k, v]) => `${k}=${v}`).join(' ');

// ------------------------------------------------------------------ the floor

/** The floor's request: a person's colour changed (PATCH /people/<id>), a plain write of home.db on
 * the writer that never reaches chat (its event is presence's, which no connection of the bench
 * holds). The colours take turns, so that each request changes it. */
const COLOURS = ['teal', 'amber'];
let colourTurn = 0;
const colourChange = (p) => async () => {
  const r = await p.api.call('PATCH', `/people/${p.id}`, { colour: COLOURS[colourTurn++ % COLOURS.length] });
  if (r.status !== 200) fail('changing a person', { status: r.status, json: r.json });
  return r;
};
/** One stretch of the floor in the home where the core runs: `seconds` of the first person's colour
 * changed at load's pace (120 a minute), the same connections open; its processor time a change
 * less the idle rate, as a message's is taken. */
const floorStretch = (pid, people, conns, rate, seconds = cfg.floorS) =>
  writing(pid, people, conns, null, rate, { seconds: seconds - 2, perMinute: 120, send: colourChange(people[0]) });
/** A stretch's processor time a message in floors: over the mean of the floors beside it. */
function inFloors(x, floors) {
  const f = floors.reduce((s, y) => s + y.cpuPer, 0) / floors.length;
  return f > 0 ? x.cpuPer / f : NaN;
}
/** One stretch of the floor, said: its processor time a change, its answers, and what the
 * connections got meanwhile (none of it chat's). */
const floorText = (f) =>
  `${fixed(f.cpuPer, 3)} ms a change (${f.w.stored} changes in ${f.busy.seconds} s, the answer's median ${delayText(median(f.w.answers))}; ${loadText(f.load)}; frames to a page meanwhile: ${kindsText(f.pageKinds) || 'none'})`;

/** A family's home of its own for `load`, `floor` and `other`: 6 people, the conversations, the
 * core started again on it, and 12 connections: each person's page with Family open, and their
 * phone app in the background, holding its overview and badge. */
async function familyHome(name) {
  const { pid: p0, st } = await household(cfg.program, name, 6);
  const made = await conversations(st.people, cfg.conversations);
  keep(name, { ...st, ...made });
  stopCore(p0);
  const { pid } = await startCore(cfg.program, name);
  const people = await ways(name, st);
  const cv = made.family;
  const conns = await connect(people, 2, (p, i) => (i === 0 ? [...BASE_TOPICS, 'chats', 'chat_count', `chat:${cv}`] : [...BASE_TOPICS, 'chats', 'chat_count']));
  await sleep(cfg.settle * 1000);
  return { pid, people, cv, conns };
}

/** The name of round `k` of a figure taken in rounds: the first keeps the figure's own. */
const roundName = (name, k) => (k ? `${name}-${k + 1}` : name);
/** What `--rounds` rounds measured: the median and each round's value, and their loads. */
function rounded(rs, f, digits = 3) {
  const xs = rs.map(f);
  return { value: median(xs), text: rs.length > 1 ? `, the median of ${xs.map((x) => fixed(x, digits)).join(', ')}` : '' };
}
/** The machine's state at each round's reading: the load averages, and the clocks. */
const roundLoads = (rs, f) => {
  const ls = rs.map(f);
  return `${ls.length > 1 ? 'loads' : 'load'} ${ls.map((l) => fixed(l.l1, 2)).join(', ')} of ${ls[0].cpus} processors, ${[...new Set(ls.map(clockText))].join(' | ')}`;
};
/** A delay of each round less that round's round trip to the core: their median, and the trips. */
const lessTrip = (rs, f) =>
  rs.every((r) => r.rtt) ? `; ${f1(median(rs.map((r) => f(r) - r.rtt.ms)))} ms less the round trip (${rs.map((r) => f1(r.rtt.ms)).join(', ')} ms)` : '';
/** What a message wrote, as its figure is judged: the process's own count (`/proc/<pid>/io`), the
 * device's beside it. Where the kernel keeps no count of the process's own (a hub's) but the
 * device's, the device's count less the same length idle, a message:
 * every process's writes to that device, which on a hub are taken with the home's services stopped,
 * an upper bound for the core's own. Where neither is kept, not measured here. */
function writtenText(rs, f, g) {
  const own = rounded(rs, f, 0);
  const flash = rounded(rs, g, 0);
  const dev = rs[0].a.disk ?? 'the flash';
  if (Number.isFinite(own.value)) return `${Math.round(own.value)} B${own.text}; the device that holds the data (${dev}), every process's writes, less idle: ${bytesText(flash.value)}${flash.text}`;
  if (Number.isFinite(flash.value))
    return `${Math.round(flash.value)} B${flash.text}, by the device that holds the data (${dev}), less idle: every process's writes to it, with the home's services stopped (README.md, "On a hub"), an upper bound for the core's own; the process's own count is ${NOT_KEPT}`;
  return `${NOT_MEASURED}: the process's own count is ${NOT_KEPT}, and the device that holds the data (${dev}) gives none`;
}

/** One round of `load`, on a home of its own: what each figure measured. */
async function loadRound(k) {
  rttWanted = true;
  const name = roundName('load-chat', k);
  const { pid, people, cv, conns } = await familyHome(name);
  const trip = rtt;
  const before = snap(pid);
  say(`  load: before, 12 connections: RssAnon ${raw(before, 'rss_anon_kib')} KiB, chat files ${num(before, 'chat_files')}; ${loadText(loadNow())}`);

  // The idle reference: the same connections, nothing written.
  const quiet = await during(pid, cfg.marksS);
  say(`  load: idle ${cfg.marksS} s: ${lineOf(quiet)}`);
  const rate = (k) => num(quiet, k) / num(quiet, 'seconds');

  // Messages only: what a message costs the core; a stretch of the floor before and after, in the
  // same process, the same home and the same connections.
  const a = await timed('a message of 200 characters to 12 connections', async () => {
    const first = await floorStretch(pid, people, conns, rate);
    const m = await writing(pid, people, conns, cv, rate, { seconds: cfg.loadS - 2, perMinute: 120, size: 200, marks: false });
    const then = await floorStretch(pid, people, conns, rate);
    return { ...m, floors: [first, then] };
  });
  for (const r of a.runs) {
    say(`  load: ${r.w.stored} messages of 200 characters in ${r.busy.seconds} s: ${lineOf(r.busy)}`);
    say(`  load: processor ms a message, minute by minute: ${minutesText(r.minutes)}`);
    say(`  load: per message: wake-ups ${fixed(r.wakePer, 1)}, ${ioText(r)}${Number.isFinite(r.rcharPer) ? ` (rchar minute by minute ${r.readMinutes.map(bytesText).join(', ')})` : ''}; frames to a page: ${kindsText(r.pageKinds)}; to a phone: ${kindsText(r.phoneKinds)}`);
    say(`  load: the floor before: ${floorText(r.floors[0])}`);
    say(`  load: the floor after: ${floorText(r.floors[1])}`);
  }
  say(`  load: processor time a message ${a.cpuPer.toFixed(3)} ms (${a.note}), ${fixed(inFloors(a, a.floors), 2)} floors; ${writtenLine(a)}; the writer's answer median ${delayText(median(a.w.answers), trip)} / 95 in 100 ${delayText(quantile(a.w.answers, 0.95), trip)}`);
  say(`  load: RssAnon at the end ${raw(a.after, 'rss_anon_kib')} KiB, at its highest ${a.peak} KiB; chat files open ${num(a.after, 'chat_files')}`);

  // With the readers' marks, as pages move them; then a stretch of the floor.
  await sleep(61_000);
  const b = await writing(pid, people, conns, cv, rate, { seconds: cfg.marksS - 2, perMinute: 120, size: 200, marks: true, mark: 'marks' });
  b.load = loadNow();
  b.floors = [a.floors[1], await floorStretch(pid, people, conns, rate)];
  say(`  load with marks: ${b.w.stored} messages in ${b.busy.seconds} s: ${lineOf(b.busy)}; ${loadText(b.load)}`);
  say(`  load with marks: the floor after: ${floorText(b.floors[1])}; ${fixed(b.cpuPer, 3)} ms a message, ${fixed(inFloors(b, b.floors), 2)} floors (of the floors after the messages alone and after these)`);

  // From the writer's POST to another person's page holding the conversation.
  await sleep(61_000);
  const lat = await timed("from the writer's POST to another person's page", async () => {
    const delays = [];
    const posts = [];
    for (let k = 0; k < 100; k++) {
      const writer = people[k % 6];
      const watcher = conns.find((x) => x.index === 0 && x.person !== writer);
      const mark = `lat-${k}-${key().slice(0, 8)}`;
      const got = new Promise((resolve) => {
        const timer = setTimeout(() => resolve(NaN), 10_000);
        const f = (m, t, text) => {
          if (m.type === 'changed' && m.topic === `chat:${cv}` && text.includes(mark)) {
            watcher.listeners.delete(f);
            clearTimeout(timer);
            resolve(t);
          }
        };
        watcher.listeners.add(f);
      });
      const t0 = performance.now();
      const r = await write(writer.api, cv, words(200, mark));
      posts.push(r.ms);
      delays.push((await got) - t0);
      await sleep(600);
    }
    return { value: median(delays.slice(0, 21)), delays, posts };
  });
  say(`  load: from the POST to another page, ${lat.note}: median of 21 ${delayText(median(lat.delays.slice(0, 21)), trip)}, 95 of 100 ${delayText(quantile(lat.delays, 0.95), trip)} (max ${f1(Math.max(...lat.delays))} ms); the writer's answer alone median ${delayText(median(lat.posts), trip)}`);

  // A person's overview: asked again with the file open, then the first after a start, the file closed.
  const warm = await timed("a person's overview, asked again", async () => {
    const xs = [];
    for (let k = 0; k < 21; k++) xs.push((await people[2].api.call('GET', '/chat/conversations')).ms);
    return { value: median(xs), xs };
  });
  closeAll(conns);
  await sleep(500);
  stopCore(pid);
  const cold = await timed("a person's overview, the first after a start", async () => {
    const xs = [];
    for (let k = 0; k < cfg.starts; k++) {
      const { pid: p } = await startCore(cfg.program, name);
      const ps = await ways(name, kept(name));
      xs.push((await ps[2].api.call('GET', '/chat/conversations')).ms);
      stopCore(p);
    }
    return { value: median(xs), xs };
  });
  say(`  load: a person's overview, the first after a start ${delayText(cold.value, trip)} (${cold.xs.map(f1).join(', ')}; ${cold.note}), asked again ${delayText(warm.value, trip)} (${warm.note})`);
  return { a, b, lat, warm, cold, rtt: trip };
}

async function load() {
  say(`== on and in use: a family of 6, 12 connections (each person's page with Family open, and their phone); ${cfg.rounds} round${cfg.rounds > 1 ? 's' : ''}, each on a home of its own; the floor (a person's colour changed at the same pace, ${cfg.floorS} s) beside each stretch of messages`);
  const rs = [];
  for (let k = 0; k < cfg.rounds; k++) {
    say(`  load: round ${k + 1} of ${cfg.rounds}`);
    rs.push(await loadRound(k));
  }
  const cpu = rounded(rs, (r) => r.a.cpuPer);
  figure('a message of 200 characters to 12 connections: processor time of the core (less idle)', `${cpu.value.toFixed(3)} ms${cpu.text}`, 'at most 2 ms', cpu.value <= 2, roundLoads(rs, (r) => r.a.load));
  const floorMean = (fs) => fs.reduce((s, f) => s + f.cpuPer, 0) / fs.length;
  const fl = rounded(rs, (r) => floorMean(r.a.floors));
  figure(
    `the floor beside it: a person's colour changed (PATCH /people/<id>, which never reaches chat), 120 a minute, ${cfg.floorS} s before and after the messages, the same 12 connections: processor time a change, the mean of the two`,
    `${fixed(fl.value, 3)} ms${fl.text} (before / after: ${rs.map((r) => r.a.floors.map((f) => fixed(f.cpuPer, 3)).join(' / ')).join('; ')})`,
    null,
    null,
    roundLoads(rs, (r) => r.a.floors[1].load),
  );
  const ratio = rounded(rs, (r) => inFloors(r.a, r.a.floors), 2);
  figure('a message of 200 characters to 12 connections, in floors: its processor time over the floor beside it (told, not held to a target)', `${fixed(ratio.value, 2)} floors${ratio.text}`, null, null, roundLoads(rs, (r) => r.a.load));
  figure(
    `written for one message (${rs.map((r) => r.a.w.stored).join(', ')} messages, less an idle run), no read marks`,
    writtenText(rs, (r) => r.a.bytesPer, (r) => r.a.diskPer),
    'about 25 KB with the checkpoint (3 pages of the log)',
    null,
  );
  const ans = rounded(rs, (r) => median(r.a.w.answers), 1);
  figure("the writer's answer to a message under that load: median", `${f1(ans.value)} ms${ans.text}${lessTrip(rs, (r) => median(r.a.w.answers))}`, null, null, roundLoads(rs, (r) => r.a.load));
  const c = results['never-chat'];
  const peak = rounded(rs, (r) => r.a.peak, 0);
  figure('on and in use, a family: RssAnon at its highest, less never on with 12 connections', `${kib(peak.value - (c?.rss2 ?? NaN))} (${rs.map((r) => r.a.peak).join(', ')} KiB at the highest; never on ${c?.rss2 ?? '?'} KiB)`, 'at most 0.5 MiB (512 KiB) more', c ? peak.value - c.rss2 <= 512 : null, roundLoads(rs, (r) => r.a.load));
  figure(
    `written for one message with its readers' marks (6 pages moving them, ${rs.map((r) => r.b.w.stored).join(', ')} messages, less idle)`,
    writtenText(rs, (r) => r.b.bytesPer, (r) => r.b.diskPer),
    null,
    null,
  );
  const cpu2 = rounded(rs, (r) => r.b.cpuPer);
  figure("processor time for one message with its readers' marks", `${cpu2.value.toFixed(3)} ms${cpu2.text}`, null, null, roundLoads(rs, (r) => r.b.load));
  const ratio2 = rounded(rs, (r) => inFloors(r.b, r.b.floors), 2);
  figure("the same in floors: over the floors after the messages alone and after these (told, not held to a target)", `${fixed(ratio2.value, 2)} floors${ratio2.text}`, null, null, roundLoads(rs, (r) => r.b.load));
  results.load = { bytesPer: rounded(rs, (r) => r.a.bytesPer).value, bytesPer2: rounded(rs, (r) => r.b.bytesPer).value, cpuPer: cpu.value, cpuPer2: cpu2.value };
  // The delays as measured, each with the round trip to the core beside it: over Tailscale every
  // delay holds one. The verdict is the delay's as measured.
  const lat = rounded(rs, (r) => median(r.lat.delays.slice(0, 21)), 1);
  figure("from the writer's POST to another person's page: median of 21", `${f1(lat.value)} ms${lat.text}${lessTrip(rs, (r) => median(r.lat.delays.slice(0, 21)))}`, 'at most 50 ms', lat.value <= 50, roundLoads(rs, (r) => r.lat.load));
  const lat95 = rounded(rs, (r) => quantile(r.lat.delays, 0.95), 1);
  figure('the same, 95 of 100 within', `${f1(lat95.value)} ms${lat95.text}${lessTrip(rs, (r) => quantile(r.lat.delays, 0.95))}`, '200 ms', lat95.value <= 200, roundLoads(rs, (r) => r.lat.load));
  const posts = rounded(rs, (r) => median(r.lat.posts), 1);
  figure("a message stored and answered alone (the writer's answer: one stored step and the request): median", `${f1(posts.value)} ms${posts.text}${lessTrip(rs, (r) => median(r.lat.posts))}`, null, null, roundLoads(rs, (r) => r.lat.load));
  const cold = rounded(rs, (r) => r.cold.value, 1);
  figure(`working out a person's overview (GET /chat/conversations, ${cfg.conversations} conversations): the first after a start, median of ${cfg.starts}`, `${f1(cold.value)} ms${cold.text}${lessTrip(rs, (r) => r.cold.value)}`, 'at most 100 ms', cold.value <= 100, roundLoads(rs, (r) => r.cold.load));
  const warm = rounded(rs, (r) => r.warm.value, 1);
  figure('the same, asked again: median of 21', `${f1(warm.value)} ms${warm.text}${lessTrip(rs, (r) => r.warm.value)}`, 'at most 100 ms', warm.value <= 100, roundLoads(rs, (r) => r.warm.load));
}

// ------------------------------------------------------------------ the floor, alternating with messages

/** The floor: in the home of `load`, its process and its 12 connections,
 * stretches of the floor (a person's colour changed at load's pace) alternate with stretches of
 * load's messages, `--floor-rounds` of them, each between two of the floor; each stretch of
 * messages is given in floors of its own two neighbours. On a PC the ratio moves from round to
 * round and the floor itself has a slow state (README.md): it is told, not held to a target. */
async function floor() {
  say(`== the floor: a person's colour changed (PATCH /people/<id>, a write of home.db that never reaches chat) at load's pace, 120 a minute, in stretches of ${cfg.floorS} s alternating with ${cfg.floorRounds} stretches of load's messages (200 characters, 6 writers, 120 a minute) in the home of load, the same process and the same 12 connections`);
  const { pid, people, cv, conns } = await familyHome('floor-chat');
  const quiet = await during(pid, cfg.marksS);
  say(`  floor: idle ${cfg.marksS} s: ${lineOf(quiet)}`);
  const rate = (k) => num(quiet, k) / num(quiet, 'seconds');
  const floors = [await floorStretch(pid, people, conns, rate)];
  say(`  floor: stretch 1: ${floorText(floors[0])}`);
  const msgs = [];
  for (let k = 0; k < cfg.floorRounds; k++) {
    const m = await writing(pid, people, conns, cv, rate, { seconds: cfg.floorS - 2, perMinute: 120, size: 200, marks: false, mark: 'floor' });
    msgs.push(m);
    floors.push(await floorStretch(pid, people, conns, rate));
    m.ratio = inFloors(m, floors.slice(-2));
    say(`  floor: messages ${k + 1}: ${fixed(m.cpuPer, 3)} ms a message (${m.w.stored} messages in ${m.busy.seconds} s; ${loadText(m.load)}), ${fixed(m.ratio, 2)} floors of the stretches beside it`);
    say(`  floor: stretch ${k + 2}: ${floorText(floors.at(-1))}`);
  }
  closeAll(conns);
  await sleep(500);
  stopCore(pid);
  const fs = floors.map((f) => f.cpuPer);
  const ratios = msgs.map((m) => m.ratio);
  const state = (xs) => {
    const ls = xs.map((x) => x.load);
    return `loads ${fixed(Math.min(...ls.map((l) => l.l1)), 2)} to ${fixed(Math.max(...ls.map((l) => l.l1)), 2)} of ${ls[0].cpus} processors, ${[...new Set(ls.map(clockText))].join(' | ')}`;
  };
  figure(
    `the floor: a person's colour changed, 120 a minute, the 12 connections of load, ${floors.length} stretches of ${cfg.floorS} s: processor time a change (less idle), the median`,
    `${fixed(median(fs), 3)} ms (by stretch ${fs.map((x) => fixed(x, 3)).join(', ')}; from ${fixed(Math.min(...fs), 3)} to ${fixed(Math.max(...fs), 3)})`,
    null,
    null,
    state(floors),
  );
  figure(
    `a message of 200 characters to 12 connections between them, ${msgs.length} stretches: processor time a message (less idle), the median`,
    `${fixed(median(msgs.map((m) => m.cpuPer)), 3)} ms (by stretch ${msgs.map((m) => fixed(m.cpuPer, 3)).join(', ')})`,
    null,
    null,
    state(msgs),
  );
  figure(
    'the same in floors: each stretch of messages over the mean of the two floors beside it (told, not held to a target)',
    `${fixed(median(ratios), 2)} floors, the median (by stretch ${ratios.map((x) => fixed(x, 2)).join(', ')}; from ${fixed(Math.min(...ratios), 2)} to ${fixed(Math.max(...ratios), 2)})`,
    null,
    null,
    state(msgs),
  );
}

// ------------------------------------------------------------------ the home's other writes

/** The home's other writes while 6 people write: a change of a person (`PATCH /people/{id}`,
 * a write of home.db on the same writer as chat's steps) sent alone, and sent the moment six
 * people have each just sent a message, without waiting for their answers, so that it waits
 * behind every step chat has queued. The target holds when the difference stays within one
 * stored step: the `step` figure, the core's test on this data folder's flash. */
async function other() {
  const n = cfg.otherN;
  say(`== the home's other writes: a family of 6, 12 connections; ${n} changes of a person alone, then ${n} each sent the moment 6 people have each just sent a message`);
  const { pid, people, cv, conns } = await familyHome('other-chat');
  const trip = rtt;
  const change = async (k) => {
    const r = await people[0].api.call('PATCH', `/people/${people[0].id}`, { colour: k % 2 ? 'teal' : 'amber' });
    if (r.status !== 200) fail('changing a person', r);
    return r.ms;
  };
  // At most 120 messages a minute in the installation: six every 3.1 s.
  const gap = 3100;
  const held = await timed("the home's other writes while 6 people write", async () => {
    const alone = [];
    for (let k = 0; k < n; k++) {
      alone.push(await change(k));
      await sleep(250);
    }
    const during = [];
    const answers = [];
    for (let k = 0; k < n; k++) {
      const t = performance.now();
      // Each person's message is on its way, in this order, before the change is sent.
      const sent = people.map((p, i) => write(p.api, cv, words(200, `other ${k} ${i}`)));
      during.push(await change(k));
      for (const r of await Promise.all(sent)) answers.push(r.ms);
      const wait = gap - (performance.now() - t);
      if (wait > 0) await sleep(wait);
    }
    return { value: median(during) - median(alone), alone, during, answers };
  });
  closeAll(conns);
  await sleep(500);
  stopCore(pid);
  const step = results.step;
  const ref = step ? { median: step.median, p95: step.p95, what: "the core's test on this data folder's flash" } : { median: median(held.answers), p95: quantile(held.answers, 0.95), what: "no step figure (no --tests): the six messages' answers" };
  const dm = median(held.during) - median(held.alone);
  const dq = quantile(held.during, 0.95) - quantile(held.alone, 0.95);
  figure("the home's other writes (a person's colour), alone: median / 95 in 100", `${f1(median(held.alone))} / ${f1(quantile(held.alone, 0.95))} ms${trip ? `; ${f1(median(held.alone) - trip.ms)} / ${f1(quantile(held.alone, 0.95) - trip.ms)} ms less the round trip of ${f1(trip.ms)} ms` : ''}`, null, null, loadText(held.load));
  figure(
    'the same, each sent the moment 6 people have each just sent a message: median / 95 in 100',
    `${f1(median(held.during))} / ${f1(quantile(held.during, 0.95))} ms, ${f1(dm)} / ${f1(dq)} ms more (the round trip, ${trip ? `${f1(trip.ms)} ms` : 'not taken'}, in both; the six messages' answers: median ${f1(median(held.answers))}, 95 in 100 ${f1(quantile(held.answers, 0.95))} ms)`,
    `held up by at most one stored step (${f1(ref.median)} / ${f1(ref.p95)} ms, ${ref.what})`,
    dm <= ref.median && dq <= ref.p95,
    held.note,
  );
}

// ------------------------------------------------------------------ 4,000 characters to 64 connections

/** One round of `wide`, on a home of its own. */
async function wideRound(k) {
  const name = roundName('wide-chat', k);
  const { pid: p0, st } = await household(cfg.program, name, 8);
  const made = await conversations(st.people, 1);
  keep(name, { ...st, ...made });
  stopCore(p0);
  const { pid } = await startCore(cfg.program, name);
  const people = await ways(name, st);
  const cv = made.family;
  const conns = await connect(people, 8, () => [...BASE_TOPICS, 'chats', 'chat_count', `chat:${cv}`]);
  await sleep(cfg.settle * 1000);
  const before = snap(pid);
  const quiet = await during(pid, cfg.wideS);
  const rate = (k) => num(quiet, k) / num(quiet, 'seconds');
  // A stretch of the floor before and after, at the same 64 connections.
  const r = await timed('a message of 4,000 characters to 64 connections', async () => {
    const first = await floorStretch(pid, people, conns, rate);
    const m = await writing(pid, people, conns, cv, rate, { seconds: cfg.wideS - 2, perMinute: 120, size: 4000, marks: false, mark: 'wide' });
    const then = await floorStretch(pid, people, conns, rate);
    return { ...m, floors: [first, then] };
  });
  for (const x of r.runs) {
    say(`  wide: ${x.w.stored} messages in ${x.busy.seconds} s: ${lineOf(x.busy)}; processor ms a message, minute by minute: ${minutesText(x.minutes)}`);
    say(`  wide: per message: wake-ups ${fixed(x.wakePer, 1)}, ${ioText(x)}; ${writtenLine(x)}; frames to a connection: ${kindsText(x.pageKinds)}`);
    say(`  wide: the floor before: ${floorText(x.floors[0])}`);
    say(`  wide: the floor after: ${floorText(x.floors[1])}`);
  }
  say(`  wide: ${conns.length} connections; RssAnon before ${raw(before, 'rss_anon_kib')} KiB, after ${raw(r.after, 'rss_anon_kib')} KiB; idle ${quiet.cpu_ms} ms in ${quiet.seconds} s`);
  say(`  wide: frames each connection got: min ${Math.min(...conns.map((c) => c.frames))}, max ${Math.max(...conns.map((c) => c.frames))}; any closed: ${conns.some((c) => c.closed)}`);
  say(`  wide: processor time a message ${r.cpuPer.toFixed(3)} ms (${r.note}), ${fixed(inFloors(r, r.floors), 2)} floors`);
  closeAll(conns);
  await sleep(500);
  stopCore(pid);
  return r;
}

async function wide() {
  say(`== 4,000 characters to 64 connections: 8 people with 8 connections each, all holding Family; ${cfg.rounds} round${cfg.rounds > 1 ? 's' : ''}, each on a home of its own`);
  const rs = [];
  for (let k = 0; k < cfg.rounds; k++) {
    say(`  wide: round ${k + 1} of ${cfg.rounds}`);
    rs.push(await wideRound(k));
  }
  const cpu = rounded(rs, (r) => r.cpuPer);
  figure(`a message of 4,000 characters to 64 connections: processor time of the core (${rs.map((r) => r.w.stored).join(', ')} messages, less idle)`, `${cpu.value.toFixed(3)} ms${cpu.text}`, 'at most 8 ms', cpu.value <= 8, roundLoads(rs, (r) => r.load));
  const fl = rounded(rs, (r) => (r.floors[0].cpuPer + r.floors[1].cpuPer) / 2);
  figure(`the floor beside it: a person's colour changed, 120 a minute, ${cfg.floorS} s before and after the messages, the same 64 connections: processor time a change, the mean of the two`, `${fixed(fl.value, 3)} ms${fl.text} (before / after: ${rs.map((r) => r.floors.map((f) => fixed(f.cpuPer, 3)).join(' / ')).join('; ')})`, null, null, roundLoads(rs, (r) => r.floors[1].load));
  const ratio = rounded(rs, (r) => inFloors(r, r.floors), 2);
  figure('a message of 4,000 characters to 64 connections, in floors: its processor time over the floor beside it (told, not held to a target)', `${fixed(ratio.value, 2)} floors${ratio.text}`, null, null, roundLoads(rs, (r) => r.load));
}

// ------------------------------------------------------------------ where a message's processor time goes

/** Not a figure of the budget: the processor time of a message with no connection, with
 * connections that hold nothing of chat, with pages holding the conversation, with phones holding
 * the overview and the badge, and as in `load`; then 4,000 characters without and with the pages.
 * Each against an idle stretch of the same connections. It says which part costs what. */
async function where() {
  say(`== where a message's processor time goes: 6 people, ${cfg.conversations} conversations, 120 messages a minute for ${cfg.whereS} s in each set-up`);
  const name = 'where-chat';
  const { pid: p0, st } = await household(cfg.program, name, 6);
  const made = await conversations(st.people, cfg.conversations);
  keep(name, { ...st, ...made });
  stopCore(p0);
  const { pid } = await startCore(cfg.program, name);
  const people = await ways(name, st);
  const cv = made.family;
  const page = [...BASE_TOPICS, `chat:${cv}`];
  const phone = [...BASE_TOPICS, 'chats', 'chat_count'];
  const steps = [
    ['200 characters, no event connection', 200, 0, null],
    ['200 characters, 12 connections holding nothing of chat (alerts still go to each)', 200, 2, () => BASE_TOPICS],
    ['200 characters, 6 pages holding Family only', 200, 1, () => page],
    ['200 characters, 6 phones holding the overview and the badge only', 200, 1, () => phone],
    ['200 characters, as in load: 6 pages with Family, the overview and the badge, 6 phones', 200, 2, (p, i) => (i === 0 ? [...page, 'chats', 'chat_count'] : phone)],
    ['4,000 characters, no event connection', 4000, 0, null],
    ['4,000 characters, 6 pages holding Family only', 4000, 1, () => page],
  ];
  const out = [];
  for (const [what, size, each, topics] of steps) {
    const conns = each ? await connect(people, each, topics) : [];
    await sleep(5000);
    const quiet = await during(pid, 20);
    const rate = (k) => num(quiet, k) / num(quiet, 'seconds');
    const r = await writing(pid, people, conns, cv, rate, { seconds: cfg.whereS - 2, perMinute: 120, size, marks: false, mark: 'where' });
    const l = loadNow();
    say(`  where: ${what}: ${r.cpuPer.toFixed(3)} ms a message (${r.w.stored} messages; minute by minute ${minutesText(r.minutes)}), wake-ups ${fixed(r.wakePer, 1)} a message, ${ioText(r)}; ${loadText(l)}`);
    if (conns.length) say(`    frames to the first connection: ${kindsText(r.pageKinds)}${each === 2 ? `; to the second: ${kindsText(r.phoneKinds)}` : ''}`);
    out.push([what, r.cpuPer, l]);
    closeAll(conns);
    await sleep(1000);
  }
  for (const [what, ms, l] of out) figure(`where it goes: ${what}`, `${ms.toFixed(3)} ms of processor time a message`, null, null, loadText(l));
  stopCore(pid);
}

// ------------------------------------------------------------------ chat files open at once

async function files() {
  say('== chat files open at once: one installation with 6 homes, chat on in each');
  const name = 'files-chat';
  const { pid, st } = await household(cfg.program, name, 2);
  const amy = new Api(st.people[0].cookie);
  const homes = [(await amy.ok('GET', '/session')).home ?? 'p_home'];
  for (let i = 2; i <= 6; i++) homes.push((await amy.ok('POST', '/installation/homes', { name: `Home ${i}` })).id);
  for (const h of homes) await new Api(amy.cookie, h === homes[0] ? null : h).ok('PUT', '/chat', { on: true });
  const inHome = (h) => new Api(amy.cookie, h === homes[0] ? null : h);
  let most = 0;
  const seen = [];
  const r = await timed('opening a chat file', async () => {
    const cold = [];
    const warm = [];
    for (let round = 0; round < 3; round++) {
      for (const h of homes) {
        const a = inHome(h);
        const first = await a.call('GET', '/chat/conversations');
        const again = await a.call('GET', '/chat/conversations');
        if (first.status !== 200) fail(`the overview in ${h}`, first);
        if (round > 0) {
          cold.push(first.ms);
          warm.push(again.ms);
        }
        const s = snap(pid);
        most = Math.max(most, num(s, 'chat_files'));
        seen.push(`${h}:${num(s, 'chat_files')}[${s.chat_homes}]`);
      }
    }
    return { value: median(cold) - median(warm), cold, warm };
  });
  say(`  files: after each home's overview, the chat files open: ${seen.join(' ')}`);
  figure('chat files open at once, 6 homes used in turn', String(most), 'at most 4; a fifth closes the one used longest ago', most <= 4);
  figure("opening a chat file (a home's overview with its file closed, less the same with it open; small files): median", `${f1(r.value)} ms (closed ${f1(median(r.cold))}, open ${f1(median(r.warm))}${rtt ? `; the round trip, ${f1(rtt.ms)} ms, in both` : ''})`, 'at most 20 ms', r.value <= 20, r.note);
  stopCore(pid);
}

// ------------------------------------------------------------------ a building at its limits

async function building() {
  // The contract's building at its limits: 500 people with a sign-in, 20 members a home. The
  // bench's: --flats × --each, the last flat one less, with the building's administrator.
  const flats = Number(opt.flats ?? 25);
  const each = Number(opt.each ?? 20);
  const used = Number(opt.used ?? 8);
  const per = 8;
  say(`== at the limits: a building of ${flats} flats, ${per * used} connections open (${per} people in each of ${used} flats); chat never on, then on in those flats`);
  const name = 'building-chat';
  at('clean', folder(name));
  let { pid } = await startCore(cfg.program, name);
  const admin = new Api();
  const adminPw = secret();
  await admin.ok('POST', '/system/setup', { home_name: 'Bench building', time_zone: 'Europe/London', language: 'en', building: true, person: { name: 'Bea', user: 'bea', password: adminPw } });
  const st = { admin: { user: 'bea', password: adminPw, cookie: admin.cookie }, flats: [] };
  for (let f = 1; f <= flats; f++) {
    const home = await admin.ok('POST', '/installation/homes', { name: `Flat ${f}`, kind: 'residence' });
    const inv = await admin.ok('POST', `/installation/homes/${home.id}/invitations`, { name: `F${f} One` });
    const first = { name: `F${f} One`, user: `f${f}p1`, password: secret() };
    const a = new Api();
    await a.ok('POST', '/invitations/accept', { code: inv.code, user: first.user, password: first.password });
    first.cookie = a.cookie;
    first.id = (await a.ok('GET', '/session')).person.id;
    const people = [first];
    const inFlat = new Api(a.cookie, home.id);
    // The installation's people: the building's administrator and the residents.
    const here = f === flats ? each - 1 : each;
    for (let k = 2; k <= here; k++) {
      const p = { name: `F${f} P${k}`, user: `f${f}p${k}`, password: secret() };
      p.id = (await inFlat.ok('POST', '/people', { name: p.name, user: p.user, password: p.password, rights: { home: 'control' } })).id;
      people.push(p);
    }
    st.flats.push({ id: home.id, people });
  }
  // The people who will hold the connections sign in: `per` in each of `used` flats.
  for (const fl of st.flats.slice(0, used)) {
    for (const p of fl.people.slice(1, per)) {
      const a = new Api();
      await a.ok('POST', '/session/sign-in', { user: p.user, password: p.password, device_name: 'chat-bench' });
      p.cookie = a.cookie;
    }
  }
  keep(name, st);
  const count = (await admin.ok('GET', '/installation/people')).length;
  say(`  building: ${flats} flats, people of the installation: ${count}`);
  stopCore(pid);

  // With a probe for the program (probe/): what Rust and SQLite hold beside RssAnon, and with
  // `--probe-sites yes` where what the last start's subscriptions hold was taken.
  const probing = /probe/.test(cfg.program ?? '');
  const heldRef = [];
  const heldOn = [];
  const hold = async (topics, record = false) => {
    if (record) process.env.HOMESM_PROBE_RECORD = '1';
    ({ pid } = await startCore(cfg.program, name));
    delete process.env.HOMESM_PROBE_RECORD;
    const conns = [];
    for (const fl of st.flats.slice(0, used)) {
      for (const p of fl.people.slice(0, per)) {
        p.api = new Api(p.cookie, fl.id);
        if ((await p.api.call('GET', '/session')).status !== 200) {
          const a = new Api();
          await a.ok('POST', '/session/sign-in', { user: p.user, password: p.password, device_name: 'chat-bench' });
          p.cookie = a.cookie;
          p.api = new Api(p.cookie, fl.id);
        }
        const c = await new Conn(new Api(p.cookie, fl.id), p.name).open();
        c.person = p;
        c.index = 0;
        const ans = await c.sub(topics(fl));
        for (const [t, m] of Object.entries(ans)) if (m.type !== 'state' && m.error?.code !== 'chat_off') fail(`${p.name} subscribing to ${t}`, m);
        conns.push(c);
      }
    }
    return conns;
  };
  // Chat never on: the reference, the median of a few starts.
  const ref = [];
  for (let i = 0; i < 3; i++) {
    const conns = await hold(() => BASE_TOPICS);
    await sleep(cfg.settle * 1000);
    ref.push(num(snap(pid), 'rss_anon_kib'));
    if (probing) heldRef.push(held(pid, name));
    closeAll(conns);
    await sleep(500);
    stopCore(pid);
  }
  say(`  building, chat never on, ${per * used} connections: RssAnon ${ref.join(', ')} KiB`);

  // Chat on in the flats used, each with its 50 conversations (a flat's limit) and a message in each.
  ({ pid } = await startCore(cfg.program, name));
  for (const fl of st.flats.slice(0, used)) {
    const ps = fl.people.slice(0, per);
    for (const p of ps) p.api = new Api(p.cookie, fl.id);
    await ps[0].api.ok('PUT', '/chat', { on: true });
    fl.family = (await ps[0].api.ok('GET', '/chat/conversations')).find((c) => c.kind === 'home').id;
    fl.cvs = [fl.family];
    for (let k = 0; fl.cvs.length < 50; k++) {
      const by = ps[k % ps.length];
      const others = [ps[(k + 1) % ps.length], ps[(k + 2) % ps.length]];
      const r = await by.api.ok('POST', '/chat/conversations', { kind: 'group', client_id: key(), name: `G${k}`, members: others.map((p) => ({ kind: 'person', id: p.id })) });
      fl.cvs.push(r.id);
    }
    for (const [k, cv] of fl.cvs.entries()) await write(ps[k % ps.length].api, cv, words(80, `b ${k}`));
  }
  keep(name, st);
  stopCore(pid);
  const on = [];
  const subscribed = [];
  let most = 0;
  for (let i = 0; i < 3; i++) {
    const sites = probing && opt['probe-sites'] === 'yes' && i === 2;
    const conns = await hold((fl) => [...BASE_TOPICS, 'chats', 'chat_count', `chat:${fl.family}`], sites);
    await sleep(cfg.settle * 1000);
    const s0 = snap(pid);
    subscribed.push(num(s0, 'rss_anon_kib'));
    if (probing) heldOn.push(held(pid, name));
    if (sites) {
      say('  building, subscribed: what was taken since the start and is still held, by where (blocks of 256 B or more):');
      for (const l of [].concat(at('sites', pid, folder(name), 'stop').site ?? [])) say(`    ${l}`);
    }
    most = Math.max(most, num(s0, 'chat_files'));
    // Each flat's people write, so that every flat's file is used and pace counts are held.
    for (let r = 0; r < 2; r++) {
      for (const fl of st.flats.slice(0, used)) {
        for (const p of fl.people.slice(0, per)) await write(p.api, fl.family, words(200, `w ${r}`));
        most = Math.max(most, num(snap(pid), 'chat_files'));
      }
    }
    await sleep(cfg.settle * 1000);
    const s = snap(pid);
    on.push(num(s, 'rss_anon_kib'));
    say(`  building, chat on: ${conns.length} connections, chat files open ${num(s, 'chat_files')} [${s.chat_homes}], frames on a connection ${conns[0].frames}, any closed: ${conns.some((c) => c.closed)}`);
    closeAll(conns);
    await sleep(500);
    stopCore(pid);
  }
  const people = st.flats.reduce((n, f) => n + f.people.length, 1);
  say(`  building, chat on in ${used} flats, ${per * used} connections: RssAnon after subscribing ${subscribed.join(', ')} KiB; after writing ${on.join(', ')} KiB`);
  if (probing) {
    const m = (xs, f) => median(xs.map(f));
    say(`  building, the probe: never on ${heldRef.map(heldText).join(' | ')}; subscribed ${heldOn.map(heldText).join(' | ')}`);
    say(`  building, the probe: subscribed less never on (medians): Rust ${m(heldOn, (h) => h.rust) - m(heldRef, (h) => h.rust)} B, SQLite ${m(heldOn, (h) => h.sqlite) - m(heldRef, (h) => h.sqlite)} B; by size, the first starts: ${bySizeText(heldRef[0], heldOn[0])}`);
  }
  figure(`at the limits, subscribed: a building of ${people} people with a sign-in, ${per * used} connections holding their overview, badge and Family, chat on in ${used} flats: RssAnon less chat never on (medians of 3 starts)`, kib(median(subscribed) - median(ref)), 'at most 1 MiB (1,024 KiB) more', median(subscribed) - median(ref) <= 1024);
  figure(`at the limits, in use: the same after each of the ${per * used} wrote 2 messages of 200 characters in their flat's Family`, kib(median(on) - median(ref)), 'at most 1 MiB (1,024 KiB) more', median(on) - median(ref) <= 1024);
  figure(`at the limits: chat files open at once, ${used} flats writing in turn`, String(most), 'at most 4', most <= 4);
}

// ------------------------------------------------------------------ the event bus

/** The event bus's test (docs/targets.md, "Chat"): a household of `--bus-people` (100), all of them
 * in Family, each with a page holding Family, the overview and the badge; 6 of them write at the
 * installation's pace while the simulated module's sensors report, their values on the same bus,
 * the writers' pages holding the home's values as a home screen does. No page loads again: no
 * `reload`, no `state` of a topic after its first (a resync, or a change read from the disk), and
 * each page gets each message as a change. */
async function bus() {
  const n = cfg.busPeople;
  say(`== the event bus: ${n} people, all in Family, a page each; 6 of them write 120 messages a minute for ${cfg.busS} s while the simulated module's ${cfg.busSensors} sensors report every ${cfg.busReportS} s`);
  const name = 'bus-chat';
  const { pid, st } = await household(cfg.program, name, n);
  const admin = new Api(st.people[0].cookie);
  await admin.ok('PUT', '/chat', { on: true });
  const fam = (await admin.ok('GET', '/chat/conversations')).find((c) => c.kind === 'home').id;
  // The simulated module, its sensors made by number (docs/development/simulated-module.md, `scale`).
  await admin.ok('PATCH', '/modules/sim', { enabled: true });
  let m = null;
  for (let i = 0; i < 100 && m?.state !== 'running'; i++) {
    m = await admin.ok('GET', '/modules/sim');
    if (m.state !== 'running') await sleep(200);
  }
  if (m?.state !== 'running') fail('the simulated module does not run', m);
  let s = await admin.ok('POST', '/modules/sim/setup', { flow: 'scale' });
  s = await admin.ok('POST', `/setup/${s.flow_id}/step`, { input: { choice: 'other' } });
  s = await admin.ok('POST', `/setup/${s.flow_id}/step`, { input: { count: cfg.busSensors, report_s: cfg.busReportS } });
  if (s.step?.kind !== 'done') fail('making the sensors', s);
  let devices = 0;
  for (let i = 0; i < 150 && devices < cfg.busSensors; i++) {
    devices = (await admin.ok('GET', '/devices')).length;
    if (devices < cfg.busSensors) await sleep(200);
  }
  const home = (await admin.ok('GET', '/places')).find((p) => p.type === 'home')?.id;
  if (!home) fail('the home has no place of its own');
  keep(name, { ...st, family: fam });
  const people = await ways(name, st);
  const writers = people.slice(0, 6);
  const conns = await connect(people, 1, (p) => [...BASE_TOPICS, ...(writers.includes(p) ? [`values:${home}`] : []), 'chats', 'chat_count', `chat:${fam}`]);
  say(`  bus: ${devices} devices, ${conns.length} pages; ${loadText(loadNow())}`);
  const count = (c, f) => Object.entries(c.kinds).filter(([k]) => f(k)).reduce((s, [, v]) => s + v, 0);
  await sleep(cfg.settle * 1000);
  // What came before the writing counts too (`writing` counts its frames afresh): while the pages
  // settled, any reload and a topic's state after its first; while the values flowed alone, any
  // reload or state.
  const settled = conns.map((c) => ({
    reloads: count(c, (k) => k.startsWith('reload')),
    states: Object.entries(c.kinds).filter(([k]) => k.startsWith('state')).reduce((s, [, v]) => s + Math.max(0, v - 1), 0),
  }));
  for (const c of conns) c.recount();
  const quiet = await during(pid, 20);
  const rate = (k) => num(quiet, k) / num(quiet, 'seconds');
  const valuesIdle = conns[0].kinds[`changed values:${home}`] ?? 0;
  for (const [i, c] of conns.entries()) {
    settled[i].reloads += count(c, (k) => k.startsWith('reload'));
    settled[i].states += count(c, (k) => k.startsWith('state'));
  }
  const r = await writing(pid, writers, conns, fam, rate, { seconds: cfg.busS, perMinute: 120, size: 200, marks: false, mark: 'bus' });
  await sleep(2000);
  const l = loadNow();
  const reloads = conns.map((c, i) => settled[i].reloads + count(c, (k) => k.startsWith('reload')));
  const states = conns.map((c, i) => settled[i].states + count(c, (k) => k.startsWith('state')));
  const changes = conns.map((c) => c.kinds['changed chat:<cv>'] ?? 0);
  const values = writers.map((p) => conns.find((c) => c.person === p).kinds[`changed values:${home}`] ?? 0);
  const again = conns.filter((c, i) => reloads[i] || states[i] || c.closed).length;
  const seconds = num(r.busy, 'seconds');
  say(`  bus: ${r.w.stored} messages in ${seconds} s; ${r.cpuPer.toFixed(3)} ms of processor time a message (less idle), ${bytesText(r.rcharPer)} read a message; ${loadText(l)}`);
  say(`  bus: frames to a writer's page: ${kindsText(conns[0])}; to another page: ${kindsText(conns[conns.length - 1])}`);
  say(`  bus: values to a writer's page: ${values.map((v) => (v / seconds).toFixed(1)).join(', ')} a second (${(valuesIdle / 20).toFixed(1)} in the idle 20 s before)`);
  say(`  bus: changes of Family each page got: min ${Math.min(...changes)}, max ${Math.max(...changes)}; reloads ${reloads.reduce((a, b) => a + b, 0)}, states after the first ${states.reduce((a, b) => a + b, 0)}, closed ${conns.filter((c) => c.closed).length}`);
  figure(
    `the event bus: ${n} members, 6 writing, ${cfg.busSensors} sensors reporting every ${cfg.busReportS} s: pages that loaded again`,
    `${again} of ${conns.length} (each page got ${Math.min(...changes)} to ${Math.max(...changes)} of the ${r.w.stored} messages as changes; the writers' pages ${f1(median(values) / seconds)} values a second)`,
    'none: no reload, no state after the first, every message a change',
    again === 0 && Math.min(...changes) === r.w.stored,
    loadText(l),
  );
  closeAll(conns);
  await sleep(500);
  stopCore(pid);
}

// ------------------------------------------------------------------ a stored step, and the core's measurement tests

/** The core's measurement tests (crates/homesm-core/src/chat/tests_messages.rs), by name. */
const TESTS = {
  step: 'chat::tests_messages::a_stored_step_on_this_flash',
  writes: 'chat::tests_messages::what_a_message_writes',
  file: 'chat::tests_messages::a_chat_file_of_50_000_messages',
};
/** One of them, from the test program `--tests`, in a data folder of its own where the core runs. */
async function coreTest(name, test) {
  const before = loadNow();
  const r = await atLater('tests', cfg.tests, folder(name), test);
  const after = loadNow();
  for (const l of [].concat(r.said ?? [])) say(`  ${l}`);
  r.load = before.l1 >= after.l1 ? before : after;
  return r;
}
const f2 = (x) => (Number.isFinite(x) ? x.toFixed(2) : String(x));

/** A stored step's own time on the data folder's flash, taken first: the
 * figure the other targets that hang on a step are set from (`other`). */
async function step() {
  say("== a stored step of chat on this data folder's flash: the core's test, taken first");
  if (!cfg.tests) return say("  step: no --tests program given; `other` takes the six messages' answers for the step");
  const r = await coreTest('step', TESTS.step);
  results.step = { median: num(r, 'step_ms_median'), p95: num(r, 'step_ms_p95'), commit: num(r, 'commit_ms_median'), commit95: num(r, 'commit_ms_p95'), build: r.build };
  mkdirSync(cfg.state, { recursive: true });
  writeFileSync(join(cfg.state, 'chat-bench-step.json'), JSON.stringify(results.step));
  figure(
    `a stored step of chat on this data folder's flash: a message of 200 characters stored alone, ${r.steps} times (the core's test, ${r.build} build): median / 95 in 100`,
    `${f2(results.step.median)} / ${f2(results.step.p95)} ms; a commit of one page on the same file alone ${f2(results.step.commit)} / ${f2(results.step.commit95)} ms`,
    null,
    null,
    loadText(r.load),
  );
}

/** The core's two measurement tests where the core runs: what a message writes, and the file
 * after 50,000 messages with its opening and a person's overview on it. */
async function tests() {
  say("== the core's measurement tests, on this data folder's disk");
  if (!cfg.tests) return say('  tests: no --tests program given');
  const w = await coreTest('writes', TESTS.writes);
  const page = 4096 + 24;
  const b = (k) => num(w, `${k}_log`);
  const both = (k) => `${num(w, `${k}_log`)} / ${num(w, `${k}_flash`)} B`;
  figure('what_a_message_writes: a message, the log / with the checkpoint', both('message'), '3 pages (about 12 KB) / about 25 KB', b('message') <= 3 * page + 32);
  figure('what_a_message_writes: with a mention', both('mention'), 'one page more', b('mention') <= 4 * page + 32);
  figure('what_a_message_writes: an edit; a reaction', `${both('edit')}; ${both('reaction')}`, null, null);
  figure("what_a_message_writes: a read mark, written at the core's minute", both('mark'), null, null);
  figure("what_a_message_writes: the minute that writes the marks of 3 readers of a message and clears its work, in one step", both('marks'), null, null);
  const f = await coreTest('file', TESTS.file);
  figure(
    'a_chat_file_of_50_000_messages: the file',
    `${num(f, 'file_bytes')} B (${Math.round(num(f, 'file_bytes') / 50000)} B a message); compacted ${num(f, 'file_compacted_bytes')} B; with no key ${num(f, 'file_keyless_bytes')} B`,
    null,
    null,
  );
  const [open, closed, warm] = ['open_ms_median', 'overview_closed_ms_median', 'overview_open_ms_median'].map((k) => num(f, k));
  figure("opening that file on the writer / a person's overview on it, the file closed and open (medians of 5)", `${f2(open)} ms / ${f2(closed)} and ${f2(warm)} ms`, 'at most 20 ms / 100 ms', open <= 20 && closed <= 100 && warm <= 100, loadText(f.load));
}

// ------------------------------------------------------------------ the program's size

/** The programs given, each pair (the build before, the chat build) labelled by the machine its
 * programs are for, as their ELF headers say; the target is RISC-V's (at most 1 MiB
 * added). A PC's figure: `all` leaves it out with --remote. */
function size() {
  say('== the program');
  const pairs = [
    [cfg.base, cfg.program],
    [opt['base-riscv'], opt['program-riscv']],
  ].filter(([b, p]) => b && p);
  if (!pairs.length) return say('  size: no programs given (--base and --program, or --base-riscv and --program-riscv)');
  const r = at('size', ...pairs.flat());
  const split = (k) => Object.fromEntries([].concat(r[k] ?? []).map((l) => [l.slice(0, l.lastIndexOf(':')), l.slice(l.lastIndexOf(':') + 1)]));
  const sizes = split('size');
  const arch = split('arch');
  for (const [p, b] of Object.entries(sizes)) say(`  size ${p}: ${b} B, ${arch[p] ?? 'unknown'}`);
  for (const [b, p] of pairs) {
    if (arch[b] !== arch[p]) fail('size', `${b} is for ${arch[b]} and ${p} for ${arch[p]}`);
    const d = (Number(sizes[p]) - Number(sizes[b])) / 1024;
    const what = `the program, ${arch[p]}: added by chat (${p.split('/').pop()} against ${b.split('/').pop()})`;
    const measured = `${kib(d)} (${sizes[b]} B before, ${sizes[p]} B with chat)`;
    if (arch[p] === 'RISC-V') figure(what, measured, 'at most 1 MiB (1,024 KiB)', d <= 1024);
    else figure(what, measured, null, null);
  }
}

// ------------------------------------------------------------------ what is held, by a probe

/** A probe's reading (probe/): what Rust holds and what SQLite holds, in bytes, and Rust's by the
 * size of its blocks. */
function held(pid, name) {
  const r = at('alloc', pid, folder(name));
  const rss = num(snap(pid), 'rss_anon_kib');
  return { rust: num(r, 'alloc_live_bytes'), blocks: num(r, 'alloc_live_blocks'), sqlite: num(r, 'alloc_sqlite_bytes'), book: num(r, 'alloc_book_bytes'), rss, bySize: String(r.alloc_by_size ?? '').split(',').map(Number) };
}
const heldText = (h) => `Rust ${h.rust} B in ${h.blocks} blocks, SQLite ${h.sqlite} B (RssAnon ${h.rss} KiB${h.book ? `, the probe's own bookkeeping ${h.book} B apart` : ''})`;
/** What a probe's sites hold (`core.sh sites ... stop`): all of them, and the transport's buffers
 * (the blocks tungstenite took for a connection: its write buffer, which keeps the room of the
 * largest frame sent, and its read buffer), which are the connection's, not chat's. */
function siteBytes(r) {
  let all = 0;
  let transport = 0;
  for (const l of [].concat(r.site ?? [])) {
    const m = /^alloc_site bytes=(\d+) blocks=\d+ at=(.*)$/.exec(l);
    if (!m) continue;
    all += Number(m[1]);
    if (m[2].startsWith('tungstenite-')) transport += Number(m[1]);
  }
  return { all, transport };
}
/** RssAnon beside a probe's figure: a probe that records where blocks are taken holds memory of
 * its own for it (its symbols once it says where), so its RssAnon is not read beside; the bench's
 * own `never` and `idle` give it. */
const rssBeside = (recording, kib) => (recording ? "RssAnon not read: the probe's record of places holds memory of its own; never and idle give it" : `RssAnon ${kib} KiB beside`);
const SIZES = ['16', '32', '64', '128', '256', '512', '1K', '2K', '4K', '8K', '16K', '32K', '64K', '128K', '256K', '512K', '1M', 'more'];
/** Where two readings differ, by the size of Rust's blocks. */
const bySizeText = (a, b) =>
  SIZES.map((s, i) => [s, (b.bySize[i] ?? 0) - (a.bySize[i] ?? 0)])
    .filter(([, d]) => d !== 0)
    .map(([s, d]) => `${s}:${d > 0 ? '+' : ''}${d}`)
    .join(' ');

/** Not a figure of the budget: what chat holds, counted by probes (probe/build.sh) of the chat build
 * (--program) and of the build before (--base), where RssAnon cannot tell what is held from what the
 * allocator kept. Never on: the core alone, with 6 and with 12 connections, both builds; on and
 * idle (the home of `idle`): the file open, closed, and the connections closed. */
async function probe() {
  say(`== what is held, by probes of both builds (Rust's allocations and SQLite's), ${cfg.starts} starts each`);
  if (!cfg.base || !cfg.program) fail('probe: --program and --base name the probes');
  const never = {};
  // `--probe-sites yes`: the probes record where blocks are taken from their start (the chat
  // build's never on too, for its transport's buffers with 6 connections), counted apart from what
  // is held, and say what of it is still held.
  const sites = opt['probe-sites'] === 'yes';
  for (const [build, program] of [['base', cfg.base], ['chat', cfg.program]]) {
    const name = `probe-never-${build}`;
    const { pid } = await household(program, name, 6);
    stopCore(pid);
    const rows = { alone: [], six: [], twelve: [], transport: [] };
    for (let i = 0; i < cfg.starts; i++) {
      const st = kept(name);
      const record = sites && build === 'chat';
      if (record) process.env.HOMESM_PROBE_RECORD = '1';
      const { pid: p } = await startCore(program, name);
      delete process.env.HOMESM_PROBE_RECORD;
      await sleep(2000);
      rows.alone.push(held(p, name));
      const people = await ways(name, st);
      const conns = await connect(people, 1, () => BASE_TOPICS);
      await sleep(cfg.settle * 1000);
      rows.six.push(held(p, name));
      if (record) rows.transport.push(siteBytes(at('sites', p, folder(name), 'stop')).transport);
      conns.push(...(await connect(people, 1, () => BASE_TOPICS)));
      await sleep(cfg.settle * 1000);
      rows.twelve.push(held(p, name));
      closeAll(conns);
      await sleep(500);
      stopCore(p);
    }
    for (const k of ['alone', 'six', 'twelve']) say(`  ${build}, never on, ${k}: ${rows[k].map(heldText).join(' | ')}`);
    if (rows.transport.length) say(`  ${build}, never on, six: the transport's buffers ${rows.transport.join(', ')} B`);
    never[build] = rows;
  }
  const med = (xs, f) => median(xs.map(f));
  for (const k of ['alone', 'six', 'twelve']) {
    const [b, c] = [never.base[k], never.chat[k]];
    const rust = med(c, (h) => h.rust) - med(b, (h) => h.rust);
    say(`  never on, ${k}: chat build less the build before: Rust ${rust} B, SQLite ${med(c, (h) => h.sqlite) - med(b, (h) => h.sqlite)} B, RssAnon ${med(c, (h) => h.rss) - med(b, (h) => h.rss)} KiB (medians); by size, the first starts: ${bySizeText(b[0], c[0])}`);
    // What SQLite holds more never on is home.db's: the pages of chat's two empty tables, which the
    // start reads, in home.db's bounded cache; not chat's. Chat's own is Rust's.
    figure(`probe: never on, ${k}: chat's own (what Rust holds, chat build less the build before; home.db's pages not counted)`, `${rust} B (${rssBeside(sites, med(c, (h) => h.rss) - med(b, (h) => h.rss))})`, 'within 16 KiB (16,384 B)', rust <= 16384);
  }
  say(`  chat build: 6 connections more, Rust ${med(never.chat.twelve, (h) => h.rust) - med(never.chat.six, (h) => h.rust)} B; the build before ${med(never.base.twelve, (h) => h.rust) - med(never.base.six, (h) => h.rust)} B`);
  // `--probe-idle no`: never on alone, for a probe of one change (`open`: also the file open).
  if (opt['probe-idle'] === 'no') return;

  // On and idle: the home of `idle`, through the probe of the chat build.
  const name = 'probe-idle';
  const { pid, st } = await household(cfg.program, name, 6);
  const made = await conversations(st.people, cfg.conversations);
  keep(name, { ...st, ...made });
  stopCore(pid);
  const topics = (p, i) => (p.name === 'Amy' && i === 0 ? [...BASE_TOPICS, 'chats', 'chat_count', `chat:${made.family}`] : [...BASE_TOPICS, 'chats', 'chat_count']);
  // `--probe-sites yes`: the probe records where blocks are taken from its start, and says what
  // of it is still held once the file closed (its own bookkeeping counted apart).
  if (sites) process.env.HOMESM_PROBE_RECORD = '1';
  const { pid: p } = await startCore(cfg.program, name);
  delete process.env.HOMESM_PROBE_RECORD;
  await sleep(2000);
  const alone = held(p, name);
  const people = await ways(name, kept(name));
  const conns = await connect(people, 1, topics);
  await sleep(cfg.settle * 1000);
  const open = held(p, name);
  // `--probe-idle open`: the reading with the file open, and no more.
  if (opt['probe-idle'] === 'open') {
    stopCore(p);
    const six = { rust: med(never.chat.six, (h) => h.rust), sqlite: med(never.chat.six, (h) => h.sqlite) };
    say(`  on and idle, the core alone after its start: ${heldText(alone)}`);
    say(`  on and idle, 6 connections, the file open: ${heldText(open)}; less never on with 6: Rust ${open.rust - six.rust} B, SQLite ${open.sqlite - six.sqlite} B`);
    return;
  }
  const c = at('closed', p, 480);
  await sleep(2000);
  const closed = held(p, name);
  let closedSites = null;
  if (sites) {
    const r = at('sites', p, folder(name), 'stop');
    closedSites = siteBytes(r);
    say('  on and idle, the file closed: what was taken since the start and is still held, by where (blocks of 256 B or more):');
    for (const l of [].concat(r.site ?? [])) say(`    ${l}`);
  }
  closeAll(conns);
  await sleep(5000);
  const bare = held(p, name);
  stopCore(p);
  const six = { rust: med(never.chat.six, (h) => h.rust), sqlite: med(never.chat.six, (h) => h.sqlite) };
  say(`  on and idle, the core alone after its start: ${heldText(alone)}`);
  say(`  on and idle, 6 connections, the file open: ${heldText(open)}; less never on with 6: Rust ${open.rust - six.rust} B, SQLite ${open.sqlite - six.sqlite} B`);
  say(`  on and idle, the file closed (${c.closed_after_s} s after the readings began): ${heldText(closed)}; less never on with 6: Rust ${closed.rust - six.rust} B, SQLite ${closed.sqlite - six.sqlite} B; by size against never on: ${bySizeText(never.chat.six[0], closed)}`);
  say(`  on and idle, the connections closed too: ${heldText(bare)}; less never on alone: Rust ${bare.rust - med(never.chat.alone, (h) => h.rust)} B, SQLite ${bare.sqlite - med(never.chat.alone, (h) => h.sqlite)} B`);
  // What counts as chat's: the transport's buffers are the connections', and
  // home.db's pages in its bounded cache home.db's; what SQLite holds once the file closed is
  // home.db's alone (no chat file is open then), and the chat file's connection is what SQLite holds
  // with the file open less after it closed, home.db's pages the same in both.
  figure('probe: on and idle, everything held after the file closed, less never on (Rust and SQLite, 6 connections)', `${closed.rust - six.rust + closed.sqlite - six.sqlite} B (${rssBeside(sites, closed.rss - med(never.chat.six, (h) => h.rss))})`, null, null);
  if (closedSites && never.chat.transport.length) {
    const tSix = median(never.chat.transport);
    const own = closed.rust - closedSites.transport - (six.rust - tSix);
    say(`  the transport's buffers: ${closedSites.transport} B with the file closed, ${tSix} B never on with 6 connections (the median of ${never.chat.transport.join(', ')})`);
    figure("probe: on and idle, chat's own state held after the file closed, less never on (what Rust holds less the transport's buffers; SQLite's, home.db's pages, not counted; 6 connections)", `${own} B (Rust ${closed.rust - six.rust} B less the transport's ${closedSites.transport - tSix} B; SQLite ${closed.sqlite - six.sqlite} B of home.db's; ${rssBeside(sites, closed.rss - med(never.chat.six, (h) => h.rss))})`, 'at most 32 KiB (32,768 B)', own <= 32768);
  } else {
    say("  chat's own state after the file closed is counted with --probe-sites yes (the transport's buffers by where they were taken)");
  }
  const file = open.sqlite - closed.sqlite;
  figure("probe: on and idle, the chat file's writing connection: what SQLite holds with the file open less after it closed (its cache, schema and statements, lookaside off)", `${file} B (with the file open SQLite holds ${open.sqlite - six.sqlite} B more than never on, home.db's pages among it; ${rssBeside(sites, open.rss - closed.rss)})`, 'at most 96 KiB a file (98,304 B)', file <= 98304);
}

// ------------------------------------------------------------------ the run

const steps = { step, never, off, idle, load, floor, other, wide, where, files, building, bus, size, tests, probe };
const names = opt._;
if (!names.length || names.some((n) => !(n in steps || (n === 'all' && names.length === 1)))) {
  const head = readFileSync(fileURLToPath(import.meta.url), 'utf8').split('\n');
  console.log(head.slice(0, head.findIndex((l) => l.startsWith('// The passwords')) - 1).join('\n'));
  process.exit(2);
}
if (cfg.log) mkdirSync(dirname(cfg.log), { recursive: true });
// A hub's address is not written into the log, which may be kept with the repository: a core on
// this machine is named by its address, any other by its port alone.
const coreAt = (() => {
  const u = new URL(cfg.url);
  return /^(127\.\d+\.\d+\.\d+|localhost|\[::1\])$/.test(u.hostname) ? cfg.url : `the address given with --url (not written here), port ${u.port || 80}`;
})();
say(`chat-bench ${names.join(' ')}, driven from ${platform()} ${arch()}, ${new Date().toISOString()}; core at ${coreAt}; starts ${cfg.starts}, settle ${cfg.settle} s, idle ${cfg.idle} s`);
{
  const m = at('machine');
  const b = at('busy');
  say(`  the machine: ${m.cpu}, ${m.cpus} processors, ${Math.round(num(m, 'memory_kib') / 1024)} MiB, Linux ${m.kernel}; ${b.busy_pct} % busy in the 5 s before; ${loadText(stateOf(b))}`);
  say(`  this script from commit ${process.env.HOMESM_COMMIT || 'unknown'}${process.env.HOMESM_MODIFIED ? ' with changes' : ''}; the chat build ${cfg.program ?? '-'}, the build before ${cfg.base ?? '-'}`);
}
/** The flash that holds the data folders, now: core.sh disk, or null where it cannot say. */
function diskNow() {
  try {
    return { at: performance.now(), r: at('disk', cfg.data) };
  } catch {
    return null;
  }
}
/** What the flash that holds the data took during a figure: the device's own count, every
 * process's writes (a hub's kernel keeps no count of the core's own). */
function flash(s, d0, d1) {
  if (!d0 || !d1) return;
  const secs = Math.round((d1.at - d0.at) / 1000);
  const what = `the device that holds the data (${cfg.data}: ${d1.r.disk}) during the figure ${s}, every process's writes to it (/proc/diskstats)`;
  const k = (num(d1.r, 'disk_sectors') - num(d0.r, 'disk_sectors')) / 2;
  const whole = d1.r.disk_whole ? `; the disk it is a part of, ${d1.r.disk_whole}, ${kib((num(d1.r, 'disk_whole_sectors') - num(d0.r, 'disk_whole_sectors')) / 2)}` : '';
  figure(what, Number.isFinite(k) ? `${kib(k)} in ${secs} s${whole}` : NOT_MEASURED, null, null);
}
// `probe` needs probes for programs, and is no figure of the budget: never in `all`. `size` is the
// PC's (README.md, "On a hub"): left out of `all` when core.sh runs on another machine.
const order = names[0] === 'all' ? Object.keys(steps).filter((s) => s !== 'probe' && !(s === 'size' && cfg.remote)) : names;
if (names[0] === 'all' && cfg.remote) say('  size is the PC\'s: left out here (README.md, "On a hub")');
const failed = [];
let neverFailedSaid = false;
for (const s of order) {
  // `never` is the reference of the others: read again from its results when run alone. When it
  // failed in this run, what the state folder holds is an earlier run's: the figures after it go
  // without the comparison rather than compare with that one.
  if (s !== 'never' && s !== 'size' && !results['never-chat'] && existsSync(join(cfg.state, 'chat-bench-never.json'))) {
    if (failed.includes('never')) {
      if (!neverFailedSaid) say("  never failed in this run: the figures after it are not compared with an earlier run's never");
      neverFailedSaid = true;
    } else {
      const { step: _, ...never } = JSON.parse(readFileSync(join(cfg.state, 'chat-bench-never.json'), 'utf8'));
      Object.assign(results, never);
    }
  }
  // `step` is the stored step the other writes are held to: read again when taken before, but not
  // an earlier run's when it failed in this one.
  if (s === 'other' && !results.step && existsSync(join(cfg.state, 'chat-bench-step.json'))) {
    if (failed.includes('step')) say("  other: step failed in this run, so other holds the home's writes to the six messages' answers, not to an earlier run's step");
    else results.step = JSON.parse(readFileSync(join(cfg.state, 'chat-bench-step.json'), 'utf8'));
  }
  // Each figure takes its own round trip to the core, once its first core answers.
  rtt = null;
  rttWanted = true;
  const d0 = s === 'size' ? null : diskNow();
  try {
    await steps[s]();
    if (s === 'never') writeFileSync(join(cfg.state, 'chat-bench-never.json'), JSON.stringify(results));
  } catch (e) {
    // A figure that fails stops the cores it started, and the next figure is taken.
    if (!(e instanceof Failed)) say(`FAILED: ${s}: ${e?.stack ?? e}`);
    failed.push(s);
  } finally {
    // Its readings first, so that none sees its core stop and says so.
    endReadings();
    stopLeft();
  }
  flash(s, d0, s === 'size' ? null : diskNow());
}
say('== figures');
for (const f of figures) say(`  ${f.ok === null || f.ok === undefined ? '        ' : f.ok ? 'meets   ' : 'MISSES  '} ${f.what}: ${f.measured}${f.target ? ` (target ${f.target})` : ''}${f.load ? ` [${f.load}]` : ''}`);
if (failed.length) say(`  FAILED   ${failed.join(', ')}: what the log says above; the cores they started were stopped`);
process.exit(failed.length ? 1 : 0);
