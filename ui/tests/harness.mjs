// The UI's tests run the app's own modules in Node: Vite, which builds the
// UI, loads them as it does for `npm run dev` (TypeScript, JSX, the texts'
// virtual module), and Node's own test runner runs the tests. No package is
// added for it. What a module needs of a browser is stood in for here:
// `fetch` is the test's own (it sees every request the app makes), the page
// is a small tree of plain objects that Preact draws into (`page`), and the
// texts are English's, so a test reads the sentences a person would.
//
//   node --test "tests/*.test.mjs"        in ui/, after npm ci
import { readdirSync, readFileSync } from 'node:fs';
import { fileURLToPath } from 'node:url';
import { createServer } from 'vite';

const root = fileURLToPath(new URL('..', import.meta.url));

/** Every request the app made since the last `requests.length = 0`: its method, its path under /api/v1 and its body. */
export const requests = [];
/** What the core answers: set by a test, called with (method, path, body). It answers the JSON of a good answer, `refused(status, code)`, or a Response of its own (a file). */
let answer = () => ({});
export function answers(f) {
  answer = f;
}
/** An answer the core refuses with: the API's error shape under a status. */
export const refused = (status, code, field) => ({ refusedWith: status, error: { code, message: code, ...(field ? { field } : {}) } });

let english = {};
/** The texts served in place of English's, while a test reads another language. */
let served;

/** The texts of every language the app has beside English, by its tag. */
export const everyLanguage = () => {
  const dir = new URL('../src/text/locales/', import.meta.url);
  return Object.fromEntries(readdirSync(dir).map((f) => [f.replace('.json', ''), JSON.parse(readFileSync(new URL(f, dir), 'utf8'))]));
};

/** The texts the app reads from now on: a language's own (`src/text/locales/<code>.json`) over English's, or English's again; then `setLanguage(code)`. */
export function servedTexts(code) {
  served = code === 'en' ? undefined : { ...english, ...JSON.parse(readFileSync(new URL(`../src/text/locales/${code}.json`, import.meta.url), 'utf8')) };
}

globalThis.fetch = async (url, init = {}) => {
  const path = String(url);
  // The texts of a language, as `npm run dev` serves them.
  if (path.includes('homesm-texts')) return new Response(JSON.stringify(served ?? english), { status: 200 });
  const method = init.method ?? 'GET';
  // JSON as the API takes it; anything else (a form of files) as it was given.
  const body = typeof init.body === 'string' ? JSON.parse(init.body) : init.body;
  const at = path.replace(/^.*\/api\/v1/, '');
  requests.push({ method, path: at, body });
  // A request the page stops ends at once, as a browser ends it.
  const stopped = new Promise((_, no) => init.signal?.addEventListener('abort', () => no(new DOMException('stopped', 'AbortError'))));
  if (init.signal?.aborted) throw new DOMException('stopped', 'AbortError');
  const said = (await Promise.race([answer(method, at, body), stopped])) ?? {};
  // A file the core sends, as the test made it.
  if (said instanceof Response) return said;
  const status = said.refusedWith ?? 200;
  const json = status === 200 ? said : { error: said.error };
  return new Response(JSON.stringify(json), { status, headers: { 'content-type': 'application/json' } });
};

// ---------------------------------------------------------------- the page

/** The dialogs opened as modals, in the order opened; one closed or taken out of the page no longer counts, as a browser takes it out of the top layer. */
const modals = new Set();
/** The page a node stands in: the element `draw` drew it in, under the body, or null. A browser shows one page; the tests keep every page they drew. */
const pageOf = (n) => {
  let x = n;
  while (x?.parentNode && x.parentNode !== globalThis.document?.body) x = x.parentNode;
  return x?.parentNode ? x : null;
};

/** A node of the page: what Preact needs of an element or a text, and nothing else. */
class Node {
  constructor(type, name) {
    this.nodeType = type;
    this.localName = name;
    this.nodeName = name?.toUpperCase();
    this.childNodes = [];
    this.parentNode = null;
    this.attributes = {};
    this.listeners = {};
    // Custom properties (--x) are set through setProperty, as Preact sets them.
    this.style = { setProperty(name, value) { this[name] = value; }, removeProperty(name) { delete this[name]; } };
    this.data = '';
  }
  get firstChild() {
    return this.childNodes[0] ?? null;
  }
  get nextSibling() {
    const all = this.parentNode?.childNodes;
    return all ? (all[all.indexOf(this) + 1] ?? null) : null;
  }
  get isConnected() {
    return true;
  }
  contains(n) {
    for (let x = n; x; x = x.parentNode) if (x === this) return true;
    return false;
  }
  /** The nearest element around it, itself first, that carries the one class asked for (".cal-page"). */
  closest(selector) {
    for (let x = this; x; x = x.parentNode) if (x.is?.(selector.slice(1))) return x;
    return null;
  }
  insertBefore(child, before) {
    child.remove();
    child.parentNode = this;
    const i = before ? this.childNodes.indexOf(before) : -1;
    if (i < 0) this.childNodes.push(child);
    else this.childNodes.splice(i, 0, child);
    return child;
  }
  appendChild(child) {
    return this.insertBefore(child, null);
  }
  append(child) {
    this.insertBefore(child, null);
  }
  removeChild(child) {
    const i = this.childNodes.indexOf(child);
    if (i >= 0) this.childNodes.splice(i, 1);
    child.parentNode = null;
    return child;
  }
  remove() {
    this.parentNode?.removeChild(this);
  }
  setAttribute(name, value) {
    this.attributes[name] = String(value);
  }
  removeAttribute(name) {
    delete this.attributes[name];
  }
  getAttribute(name) {
    return this.attributes[name] ?? null;
  }
  // Preact names an event as the component wrote it ("Click") where the element does not say
  // that it knows the event: kept under the plain name, with the name to hand back.
  addEventListener(type, f) {
    this.listeners[type.toLowerCase()] = { type, f };
  }
  removeEventListener(type) {
    delete this.listeners[type.toLowerCase()];
  }
  /** Something a person does here: the element's own handler is called, and one there must be. */
  fire(type, event = {}) {
    const l = this.listeners[type];
    if (!l) throw new Error(`nothing listens for ${type} on <${this.localName}> "${this.textContent.slice(0, 60)}"`);
    return l.f.call(this, { type: l.type, target: this, currentTarget: this, preventDefault() {}, stopPropagation() {}, ...event });
  }
  // A <dialog>, opened as the app opens one. While one is open as a modal in a page, what is
  // outside the one opened last there is inert: nothing there takes the focus, as in a browser.
  showModal() {
    this.open = true;
    this.opener = document.activeElement;
    modals.add(this);
  }
  // Closed, it gives the focus back to what had it, and says so a moment later; one only taken out of the page does neither.
  close() {
    if (!this.open) return;
    this.open = false;
    modals.delete(this);
    this.opener?.focus();
    setTimeout(() => this.listeners.close && this.fire('close'));
  }
  /** Takes the focus (`document.activeElement`), unless the modal dialog opened last in its page holds it not. */
  focus() {
    for (const d of modals) if (!pageOf(d)) modals.delete(d);
    const page = pageOf(this);
    const top = [...modals].filter((d) => page && pageOf(d) === page).at(-1);
    if (top && !top.contains(this)) return;
    document.activeElement = this;
  }
  /** Nothing is laid out here: no element has a size, unless a test gives it one (layout.mjs). */
  getBoundingClientRect() {
    return { left: 0, right: 0, top: 0, bottom: 0, width: 0, height: 0 };
  }
  /** The words a person reads here, in the order they stand. */
  get textContent() {
    return this.nodeType === 3 ? this.data : this.childNodes.map((c) => c.textContent).join('');
  }
  set textContent(text) {
    for (const c of [...this.childNodes]) this.removeChild(c);
    if (text) this.appendChild(document.createTextNode(text));
  }
  /** Every element under this one that `test` holds for, in the order they stand. */
  all(test) {
    const out = [];
    for (const c of this.childNodes) {
      if (c.nodeType !== 1) continue;
      if (test(c)) out.push(c);
      out.push(...c.all(test));
    }
    return out;
  }
  /** Whether it carries the class. */
  is(cls) {
    return (this.attributes.class ?? '').split(/\s+/).includes(cls);
  }
  /** Presses it, as a person does. */
  click() {
    return this.fire('click');
  }
}

const text = (data) => Object.assign(new Node(3), { data: String(data) });
// A text area has its value and its spell checking as properties, as a browser's has (empty, and on):
// Preact sets them there.
const element = (name) => Object.assign(new Node(1, name), name === 'textarea' ? { value: '', spellcheck: true } : {});
const body = element('body');
const stand = (value) => Object.defineProperty(globalThis, value[0], { value: value[1], configurable: true, writable: true });
/** What the page listens for on the document (`visibilitychange`), for `hide()`. */
const onDocument = new Map();
stand(['document', { createElement: element, createElementNS: (_ns, name) => element(name), createTextNode: text, documentElement: element('html'), body, addEventListener: (type, f) => onDocument.set(type, [...(onDocument.get(type) ?? []), f]), removeEventListener() {}, visibilityState: 'visible', hidden: false }]);
/** The tab is hidden (true) or shown again (false), as a browser says it. */
export function hide(hidden) {
  document.hidden = hidden;
  document.visibilityState = hidden ? 'hidden' : 'visible';
  for (const f of onDocument.get('visibilitychange') ?? []) f({ type: 'visibilitychange' });
}

/**
 * The event connection's socket, as a test plays the core: every socket the
 * page opened, in order. `open()` lets it open, `got` is what the page sent
 * (parsed), `say(m)` is a message from the core.
 */
export const sockets = [];
class TestSocket {
  static CONNECTING = 0;
  static OPEN = 1;
  static CLOSING = 2;
  static CLOSED = 3;
  constructor(url) {
    this.url = url;
    this.readyState = 0;
    this.got = [];
    sockets.push(this);
  }
  open() {
    this.readyState = 1;
    this.onopen?.();
  }
  send(s) {
    this.got.push(JSON.parse(s));
  }
  say(m) {
    this.onmessage?.({ data: JSON.stringify(m) });
  }
  close() {
    if (this.readyState === 3) return;
    this.readyState = 3;
    this.onclose?.();
  }
}
stand(['WebSocket', TestSocket]);
/** Lets the page's newest socket open, when it is still opening: turning panel mode on or off opens the connection anew. */
export function openNewest() {
  const s = sockets.at(-1);
  if (s?.readyState === 0) s.open();
}
stand(['location', { pathname: '/', search: '', hash: '', href: 'http://localhost/', origin: 'http://localhost', assign() {} }]);
stand(['history', { state: null, pushState() {}, replaceState() {} }]);
stand(['localStorage', { getItem: () => null, setItem() {}, removeItem() {} }]);
stand(['sessionStorage', { getItem: () => null, setItem() {}, removeItem() {} }]);
stand(['navigator', { language: 'en', languages: ['en'], onLine: true, userAgent: 'Node' }]);
stand(['addEventListener', () => {}]);
stand(['removeEventListener', () => {}]);
stand(['matchMedia', () => ({ matches: false, addEventListener() {}, removeEventListener() {} })]);
stand(['window', globalThis]);

// ---------------------------------------------------------------- the app

let server;
/** Modules Vite is reading now, and how many it was ever asked for. */
let reading = 0;
let asked = 0;
/** The modules of the app that were read, by their path under ui/: one a page imports only when it needs it is not here before. */
export const modulesRead = new Set();

/** Loads a module of the app by its path under ui/ ("/src/pages/add/connect.ts"). The first call starts Vite and reads the English texts. */
export async function load(path) {
  if (!server) {
    server = await createServer({
      root,
      logLevel: 'error',
      appType: 'custom',
      server: { middlewareMode: true, ws: false, hmr: false, watch: null },
      optimizeDeps: { noDiscovery: true, include: [] },
    });
    const ssr = server.environments.ssr;
    const fetchModule = ssr.fetchModule.bind(ssr);
    ssr.fetchModule = async (...of) => {
      reading++;
      asked++;
      modulesRead.add(String(of[0]).replace(/^.*(?=\/src\/)/, ''));
      try {
        return await fetchModule(...of);
      } finally {
        reading--;
      }
    };
    english = (await server.ssrLoadModule('/src/text/en.ts')).default;
    await (await server.ssrLoadModule('/src/text/t.ts')).setLanguage('en');
  }
  return server.ssrLoadModule(path);
}

/** Ends Vite: called once, after the last test of a file. */
export async function done() {
  await server?.close();
  server = undefined;
}

/**
 * Lets what the app began settle: its promises, its redraws and the effects of what it drew. A page
 * or a part loaded when it is first shown is waited for however long that takes, and settles after it.
 * The time passes in short steps: on a busy machine the process may stand still for longer than `ms`,
 * and one timer of that length would then end together with the app's own (Preact runs an effect 35 ms
 * after the redraw, by a timer that sets another), before what they do.
 */
export async function settle(ms = 120) {
  for (let before = -1; before !== asked || reading; ) {
    before = asked;
    for (let left = ms; left > 0; left -= 10) await new Promise((r) => setTimeout(r, Math.min(left, 10)));
  }
}

/** Draws a component of the app into a page of its own and answers the page's root, once it has settled. */
export async function draw(vnode) {
  const { render } = await import('preact');
  const at = element('div');
  body.appendChild(at);
  render(vnode, at);
  await settle();
  return at;
}

/** A module as the API answers one, with what a test says of it. */
export const module_ = (m) => ({ id: 'x', name: 'X', version: '1', enabled: true, state: 'running', restarts: 0, devices: 0, offers: [], setup: [], setup_flows: [], connects: [], brands: [], networks: [], ...m });
