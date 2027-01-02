// Finds words that do not fit: draws the app's pages in a browser and lists
// every text that is cut off, sticks out of its box, lies over another, has a
// word broken over two lines, or makes a page wider than the screen
// (docs/development/ui.md, "Saying things"). It needs a running core with
// something to show (the demo) and Edge or Chrome on this machine:
//
//   node scripts/fit.mjs http://127.0.0.1:8080 [--lang pseudo,fr,ja] [--width 360,768,1440]
//        [--page /,/calendar] [--shots <folder>] [--dark] [--all]
//
// A page may name a device or a list by its name ("/device/Front door"), and
// what to press once it is drawn by its selector: "/ @.bottom-nav button" is
// the phone's menu. `pseudo` is English with accents on its letters and every
// word 40 % longer, for a language nobody has written yet. What English does
// not fit either is left out, unless --all asks for it; what ends in "…" by
// its style is counted, not listed (--all lists it). Exits 1 when it lists
// anything.
import { spawn } from 'node:child_process';
import { existsSync, mkdirSync, mkdtempSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';

const args = process.argv.slice(2);
const option = (name, otherwise) => (args.includes(`--${name}`) ? args[args.indexOf(`--${name}`) + 1] : otherwise);
const base = args[0]?.replace(/\/$/, '');
if (!/^https?:/.test(base ?? '')) {
  console.error('usage: node scripts/fit.mjs <address of a running core> [--lang ..] [--width ..] [--page ..] [--shots ..] [--dark] [--all]');
  process.exit(2);
}
const langs = option('lang', 'pseudo').split(',');
const widths = option('width', '360,768,1440').split(',').map(Number);
const shots = option('shots');
const everything = args.includes('--all');

// ---------------------------------------------------------------- the browser

const PROGRAMS = [
  process.env.BROWSER,
  'C:/Program Files (x86)/Microsoft/Edge/Application/msedge.exe',
  'C:/Program Files/Google/Chrome/Application/chrome.exe',
  '/usr/bin/chromium',
  '/usr/bin/google-chrome',
  '/Applications/Google Chrome.app/Contents/MacOS/Google Chrome',
];
const program = PROGRAMS.find((p) => p && existsSync(p));
if (!program) throw new Error('no Edge or Chrome found: name one in BROWSER');
const profile = mkdtempSync(join(tmpdir(), 'homesm-fit-'));
const browser = spawn(program, ['--headless=new', '--remote-debugging-port=0', `--user-data-dir=${profile}`, '--no-first-run', '--hide-scrollbars', '--lang=en-GB', 'about:blank'], { stdio: ['ignore', 'ignore', 'pipe'] });
const address = await new Promise((yes, no) => {
  let said = '';
  browser.stderr.on('data', (d) => {
    said += d;
    const m = /DevTools listening on (ws:\S+)/.exec(said);
    if (m) yes(m[1]);
  });
  browser.on('exit', () => no(new Error(`the browser ended: ${said}`)));
});
const socket = new WebSocket(address);
await new Promise((yes) => socket.addEventListener('open', yes));
const waiting = new Map();
let count = 0;
socket.addEventListener('message', (e) => {
  const m = JSON.parse(e.data);
  const w = waiting.get(m.id);
  if (!w) return;
  waiting.delete(m.id);
  if (m.error) w.no(new Error(`${w.method}: ${m.error.message}`));
  else w.yes(m.result);
});
let sessionId;
const ask = (method, params = {}) =>
  new Promise((yes, no) => {
    const id = ++count;
    waiting.set(id, { yes, no, method });
    socket.send(JSON.stringify({ id, method, params, ...(sessionId ? { sessionId } : {}) }));
  });
const wait = (ms) => new Promise((yes) => setTimeout(yes, ms));
const { targetId } = await ask('Target.createTarget', { url: 'about:blank' });
sessionId = (await ask('Target.attachToTarget', { targetId, flatten: true })).sessionId;
await ask('Page.enable');
await ask('Runtime.enable');
await ask('Emulation.setEmulatedMedia', { features: [{ name: 'prefers-color-scheme', value: args.includes('--dark') ? 'dark' : 'light' }, { name: 'prefers-reduced-motion', value: 'reduce' }] });
const run = async (f, ...given) => {
  const r = await ask('Runtime.evaluate', { expression: `(${f})(...${JSON.stringify(given)})`, awaitPromise: true, returnByValue: true });
  if (r.exceptionDetails) throw new Error(r.exceptionDetails.exception?.description ?? r.exceptionDetails.text);
  return r.result.value;
};

// ------------------------------------------------- what runs inside the page

/** Before the app starts: the language, and for `pseudo` its texts made of English's as they are read. */
function begin(lang) {
  try {
    localStorage.setItem('homesm.lang', lang === 'pseudo' ? 'en' : lang);
  } catch {
    return;
  }
  if (lang !== 'pseudo') return;
  const ACCENTS = { a: 'á', c: 'č', d: 'ď', e: 'ê', g: 'ğ', i: 'í', l: 'ł', n: 'ñ', o: 'ö', r: 'ř', s: 'š', t: 'ť', u: 'ů', y: 'ý', z: 'ž', A: 'Å', C: 'Č', D: 'Ď', E: 'Ê', I: 'Í', N: 'Ñ', O: 'Ö', R: 'Ř', S: 'Š', T: 'Ť', U: 'Ů', Z: 'Ž' };
  const word = (w) => {
    const more = Math.round(w.length * 0.4);
    const at = Math.ceil(w.length / 2);
    return [...(w.slice(0, at) + 'eoiaeoiaeoia'.slice(0, more) + w.slice(at))].map((c) => ACCENTS[c] ?? c).join('');
  };
  const text = (s) => s.split(/(\{\w+\})/).map((part, i) => (i % 2 ? part : part.replace(/\p{L}{2,}/gu, word))).join('');
  const real = window.fetch;
  window.fetch = async (url, init) => {
    const r = await real(url, init);
    if (!String(url).includes('/assets/texts/') || !r.ok) return r;
    const all = await r.json();
    for (const [k, v] of Object.entries(all)) all[k] = typeof v === 'string' ? text(v) : Object.fromEntries(Object.entries(v).map(([f, s]) => [f, text(s)]));
    return new Response(JSON.stringify(all), { headers: { 'content-type': 'application/json' } });
  };
}

/** Every text of the page as drawn that does not fit: `{ how, where, text, by }`, `by` in pixels. */
function misfits() {
  const out = [];
  const name = (e) => `${e.localName}${[...e.classList].map((c) => `.${c}`).join('')}`;
  const where = (e) => {
    const up = [];
    for (let x = e; x && x !== document.body && up.length < 3; x = x.parentElement) up.unshift(name(x));
    return up.join(' > ');
  };
  const add = (how, e, text, by) => out.push({ how, where: where(e), text: text.trim().replace(/\s+/g, ' ').slice(0, 70), by: Math.round(by) });
  const style = new Map();
  const css = (e) => {
    let s = style.get(e);
    if (!s) style.set(e, (s = getComputedStyle(e)));
    return s;
  };
  const wide = document.scrollingElement.scrollWidth - innerWidth;
  const drawn = [];
  const all = document.createTreeWalker(document.body, NodeFilter.SHOW_TEXT);
  for (let n = all.nextNode(); n; n = all.nextNode()) {
    const text = n.data;
    const e = n.parentElement;
    if (!text.trim() || !e || e.closest('script, style, title, desc, .visually-hidden, [hidden], select, [inert]')) continue;
    const s = css(e);
    if (s.visibility !== 'visible' || !e.checkVisibility({ opacityProperty: true, visibilityProperty: true, contentVisibilityAuto: true })) continue;
    const range = document.createRange();
    range.selectNodeContents(n);
    const r = range.getBoundingClientRect();
    if (r.width < 1 || r.height < 1) continue;
    // Up to the box that draws or clips it: how far the text sticks out of it.
    let fits = true;
    let box = false;
    for (let x = e; x && x !== document.documentElement; x = x.parentElement) {
      const c = css(x);
      const b = x.getBoundingClientRect();
      if (b.width <= 1 || b.height <= 1) break;
      const clipX = c.overflowX !== 'visible';
      const clipY = c.overflowY !== 'visible';
      const right = Math.max(r.right - b.right, b.left - r.left);
      const below = Math.max(r.bottom - b.bottom, b.top - r.top);
      if (/auto|scroll/.test(c.overflowX) || /auto|scroll/.test(c.overflowY)) {
        // Scrolled out of sight: over nothing.
        if (right > 1.5 || below > 1.5) fits = false;
        break;
      }
      if (clipX && right > 1.5) {
        add(c.textOverflow === 'ellipsis' ? 'shortened' : 'cut', e, text, right);
        fits = false;
        break;
      }
      // Letters are lower than their line: a few pixels of it may go.
      if (clipY && below > (r.height / Math.max(1, Math.round(r.height / parseFloat(s.fontSize) / 1.4))) * 0.3) {
        add(c.webkitLineClamp !== 'none' ? 'shortened' : 'cut', e, text, below);
        fits = false;
        break;
      }
      const draws = c.backgroundColor !== 'rgba(0, 0, 0, 0)' || parseFloat(c.borderInlineStartWidth) + parseFloat(c.borderInlineEndWidth) > 0;
      if (!box && draws && c.display !== 'inline') {
        box = true;
        if (right > 1.5) {
          add('sticks out', e, text, right);
          fits = false;
          break;
        }
      }
      if (c.position === 'fixed' || c.position === 'absolute') break;
    }
    // A word that did not fit its line, broken where no reader would break it.
    if (range.getClientRects().length > 1)
      for (const m of text.matchAll(/[\p{L}\p{M}\p{N}'’]{4,}/gu)) {
        if (/[\p{Script=Han}\p{Script=Hiragana}\p{Script=Katakana}\p{Script=Hangul}\p{Script=Thai}]/u.test(m[0])) continue;
        const word = document.createRange();
        word.setStart(n, m.index);
        word.setEnd(n, m.index + m[0].length);
        const lines = new Set([...word.getClientRects()].filter((q) => q.width > 1).map((q) => Math.round(q.top / 4)));
        if (lines.size > 1 && s.hyphens !== 'auto') {
          add('broken word', e, `${m[0]} in: ${text}`, 0);
          break;
        }
      }
    if (fits && r.right > innerWidth + 1.5 && wide > 1) add('sticks out', e, text, r.right - innerWidth);
    if (fits) for (const q of range.getClientRects()) if (q.width > 2) drawn.push({ q, e, text });
  }
  if (wide > 1) out.push({ how: 'page too wide', where: '', text: '', by: wide });
  // Two texts over each other, neither in a layer of its own.
  const layer = (e) => {
    for (let x = e; x; x = x.parentElement) if (/fixed|sticky|absolute/.test(css(x).position) || css(x).transform !== 'none') return x;
    return null;
  };
  drawn.sort((a, b) => a.q.top - b.q.top);
  for (let i = 0; i < drawn.length; i++)
    for (let j = i + 1; j < drawn.length && drawn[j].q.top < drawn[i].q.bottom; j++) {
      const [a, b] = [drawn[i], drawn[j]];
      if (a.e === b.e) continue;
      const x = Math.min(a.q.right, b.q.right) - Math.max(a.q.left, b.q.left);
      const y = Math.min(a.q.bottom, b.q.bottom) - Math.max(a.q.top, b.q.top);
      if (x > 3 && y > Math.min(a.q.height, b.q.height) * 0.4 && layer(a.e) === layer(b.e)) add('over another', a.e, `${a.text.trim()} / ${b.text.trim()}`, x);
    }
  return out;
}

// -------------------------------------------------------------------- the run

const get = async (path) => {
  const r = await fetch(`${base}/api/v1${path}`).catch(() => undefined);
  return r?.ok ? r.json() : undefined;
};
const first = async (path, of = (x) => x) => {
  const list = of(await get(path));
  return Array.isArray(list) ? list[0]?.id : undefined;
};
/** The app's pages, with what the home has first in each list. */
async function pages() {
  const [room, list, person, device, rule] = await Promise.all([first('/places', (x) => x?.filter((p) => p.type === 'room')), first('/lists'), first('/people'), first('/devices'), first('/automation/rules', (x) => x?.map((r) => r.document))]);
  const settings = ['home', 'people', 'region', 'notifications', 'chat', 'calendar', 'holidays', 'quiet', 'adaptive', 'energy', 'browser', 'menu', 'devices', 'phones', 'signin', 'tokens', 'assistants', 'homes', 'connection', 'remote_link', 'networks', 'marketplace', 'backup', 'updates', 'safe', 'about', 'changes', 'technical'];
  return [
    '/', room && `/room/${room}`, '/lists', list && `/lists/${list}`, '/calendar', '/chat', '/energy', '/energy/electricity', '/energy/rooms', '/energy/now', '/radar', '/devices', device && `/device/${encodeURIComponent(device)}`, '/automation', rule && `/automation/rules/${rule}`, rule && `/automation/rules/${rule}/runs`, '/automation/rules/new',
    '/notifications', '/people', person && `/people/${person}`, '/places', '/plan', '/networks', '/modules', '/add', '/settings', ...settings.map((s) => `/settings/${s}`),
  ].filter(Boolean);
}

/** Waits until the page has drawn itself: nothing new in it for a moment. */
async function drawn() {
  let before = '';
  for (let i = 0, still = 0; i < 40 && still < 3; i++) {
    await wait(150);
    const now = await run(() => `${document.body?.innerText.length ?? 0} ${document.getElementsByTagName('*').length} ${document.querySelectorAll('[aria-busy=true], .skeleton').length}`);
    still = now === before && Number(now.split(' ')[0]) > 40 ? still + 1 : 0;
    before = now;
  }
}

let script;
/** The browser says it is in the language too, so dates and numbers are written as people there read them. */
const { userAgent } = await ask('Browser.getVersion');
const named = { device: (await get('/devices')) ?? [], lists: (await get('/lists')) ?? [] };
const look = async (lang, width, page) => {
  if (script) await ask('Page.removeScriptToEvaluateOnNewDocument', { identifier: script });
  script = (await ask('Page.addScriptToEvaluateOnNewDocument', { source: `(${begin})(${JSON.stringify(lang)})` })).identifier;
  await ask('Emulation.setUserAgentOverride', { userAgent: userAgent.replace('Headless', ''), acceptLanguage: lang === 'pseudo' || lang === 'en' ? 'en-GB' : lang });
  await ask('Emulation.setDeviceMetricsOverride', { width, height: width < 700 ? 780 : 1000, deviceScaleFactor: 1, mobile: width < 700 });
  const [path, opens] = page.split(' @');
  await ask('Page.navigate', { url: base + path.replace(/^\/(device|lists)\/(.+)/, (_, of, name) => `/${of}/${named[of].find((d) => d.name === name)?.id ?? name}`) });
  await drawn();
  if (!(await run(() => !!document.getElementById('app')))) throw new Error(`${base} did not answer ${path} with the app`);
  if (opens) {
    await run((selector) => document.querySelector(selector)?.click(), opens);
    await drawn();
  }
  const found = await run(misfits);
  if (shots) {
    mkdirSync(shots, { recursive: true });
    const { data } = await ask('Page.captureScreenshot', { format: 'png', captureBeyondViewport: true });
    writeFileSync(join(shots, `${lang}-${width}${args.includes('--dark') ? '-dark' : ''}${page.replace(/[^\w-]+/g, '_')}.png`), Buffer.from(data, 'base64'));
  }
  return found;
};

let listed = 0;
let shortened = 0;
try {
  const paths = option('page')?.split(',') ?? (await pages());
  for (const width of widths) {
    const seen = new Set();
    for (const page of paths) {
      const known = new Set(everything ? [] : (await look('en', width, page)).map((m) => `${m.how} ${m.where}`));
      for (const lang of langs)
        for (const m of await look(lang, width, page)) {
          const key = `${m.how} ${m.where}`;
          if (known.has(key) || seen.has(key)) continue;
          if (m.how === 'shortened' && !everything) {
            shortened++;
            continue;
          }
          seen.add(key);
          listed++;
          console.log(`${width} ${lang} ${page}: ${m.how}${m.by ? ` by ${m.by} px` : ''}: ${m.where}: ${m.text}`);
        }
    }
  }
} finally {
  browser.kill();
  await wait(500);
  rmSync(profile, { recursive: true, force: true, maxRetries: 5, retryDelay: 200 });
}
console.log(`${listed} listed, ${shortened} more end in "…" by their style`);
process.exit(listed ? 1 : 0);
