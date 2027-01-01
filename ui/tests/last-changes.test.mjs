// Smaller things of the modules' and the app's screens (docs/development/ui.md): what the
// banner of developer mode and the description editor say, one register and
// each language's own pronouns in the editor, Share and Install, a refused
// item that shows its refusal alone, one sentence for a copy the browser did
// not allow and one export for one press, HTTPS named beside HTTP, every kind
// with its name, the editor's kinds and capabilities named once each, a
// module's devices counted with the digit, and the German tile of a device
// that stopped answering a moment ago.
import assert from 'node:assert/strict';
import { readdirSync, readFileSync } from 'node:fs';
import { after, before, beforeEach, test } from 'node:test';
import { h } from 'preact';
import { answers, done, draw, everyLanguage, load, requests, settle } from './harness.mjs';

const read = (path) => readFileSync(new URL(path, import.meta.url), 'utf8');
const LANGS = everyLanguage();
let en, toasts, live, system;
const all = () => ({ en, ...LANGS });
/** One text in English, German, Polish and Italian. */
const inFour = (k) => Object.fromEntries(['en', 'de', 'pl', 'it'].map((l) => [l, all()[l][k]]));
const said = (v) => (typeof v === 'string' ? v : Object.values(v).join(' '));

before(async () => {
  en = (await load('/src/text/en.ts')).default;
  toasts = (await load('/src/state/toasts.ts')).toasts;
  live = await load('/src/state/live.ts');
  system = await load('/src/state/system.ts');
});
after(done);

beforeEach(() => {
  requests.length = 0;
  toasts.value = [];
  system.session.value = { person: { id: 'u_amy', name: 'Amy' }, rights: { home: 'administer' } };
  system.setSystem({ name: 'Home', version: '0', setup_needed: false, safe_mode: false, time_zone: 'UTC', languages: ['en'] });
});

test('the banner of developer mode says what is set up, in four languages', () => {
  assert.deepEqual(
    inFour('banner.developer_mode'),
    {
      en: 'Developer mode: a program of your own is set up as a module.',
      de: 'Entwicklermodus: Ein eigenes Programm ist als Modul eingerichtet.',
      pl: 'Tryb programisty: twój własny program działa jako moduł.',
      it: 'Modalità sviluppatore: un tuo programma è configurato come modulo.',
    },
  );
});

test('the editor says no more than it checked, in four languages', () => {
  assert.deepEqual(
    inFour('describe.fits'),
    {
      en: 'No problem found in the format. Saving checks the rest.',
      de: 'Im Format wurde kein Problem gefunden. Beim Speichern wird der Rest geprüft.',
      pl: 'Nie znaleziono problemów w formacie. Resztę sprawdzi zapisanie.',
      it: 'Nessun problema trovato nel formato. Il salvataggio controlla il resto.',
    },
  );
});

test('a language that speaks to the person as to a friend does so in every text of the app', () => {
  // The polite forms of each: its pronouns and, where they tell, the endings of its verbs.
  const polite = {
    et: /(^|[^\p{L}])(teie|teil|teid|teile)(?![\p{L}])/iu,
    fi: /(^|[^\p{L}])(te|teidän|teille|teitä)(?![\p{L}])/iu,
    it: /(^|[^\p{L}])(Lei|Suo|Sua|Suoi|Sue)(?![\p{L}])/u,
    lt: /(^|[^\p{L}])(jūs|jūsų|jums|jus)(?![\p{L}])/iu,
    lv: /(^|[^\p{L}])(jūs|jūsu|jums)(?![\p{L}])/iu,
    pl: /(^|[^\p{L}])(Pan|Pani|Pana|Panu|Państwo|Państwa)(?![\p{L}])/u,
    pt: /(^|[^\p{L}])(o senhor|a senhora)(?![\p{L}])/iu,
    ro: /(^|[^\p{L}])(dumneavoastră|dvs)(?![\p{L}])/iu,
    sl: /(^|[^\p{L}])(vi|vaš\p{L}*|vam|vas|vami|ste|boste|niste)(?![\p{L}])|\p{L}+(ite|ete|ajte|ijte)(?![\p{L}])/iu,
    sv: /(^|[^\p{L}])(Ni|Er|Ert|Era)(?![\p{L}])/u,
    uk: /(^|[^\p{L}’'])(ви|вам|вас|ваш\p{L}*|вами)(?![\p{L}’'])|\p{L}+(іть|ете|єте|айте|яйте|уйте|ійте|юйте|іться|итеся|етеся)(?![\p{L}])/iu,
  };
  for (const [l, form] of Object.entries(polite)) {
    const left = Object.entries(LANGS[l])
      // A placeholder ({site}) is no word, what is quoted is a name or a text of its own, and the key Delete is
      // English; some words only end as a polite form does (default, recorded, curly, blinds, even).
      .filter(([, v]) => form.test(said(v).replace(/[»«“”„][^»«“”„]*[»«“”„]|\{\w+\}/g, '').replace(/\b(Delete|privzete|posnete|zavite|[Rr]olete)\b|[Нн]авіть/g, '')))
      .map(([k]) => k);
    assert.deepEqual(left, [], `${l}: ${left.join(', ')}`);
  }
});

test('a description, a recipe and an item have the pronoun of the language’s own word for them', () => {
  // German: eine Beschreibung and eine Vorlage are "sie", ein Eintrag is "er".
  for (const k of ['share.refused_text', 'share.next', 'share.code.reserved_word', 'share.code.names_device', 'share.code.names_place', 'market.refused.code.host_written_out']) {
    assert.match(said(LANGS.de[k]), /(^|[\s,])[Ss]ie\b/, k);
    assert.doesNotMatch(said(LANGS.de[k]), /\b[Ee]s (enthält|nennt|trägt|schreibt|in HomeSM)/, k);
  }
  // Where nothing before names it, the item is named: der Eintrag.
  assert.match(LANGS.de['market.error.item_refused_code'], /Der Autor des Eintrags kann sie ändern:$/);
  assert.match(LANGS.de['market.remove_text'], /^Was er installiert hat/);
  assert.match(LANGS.de['share.code.built_in_id'], /^Ihre ID/);
  assert.match(LANGS.de['market.reach.looks_for_detail'], /^Was er sonst/);
  // The item that takes the place of a built-in description is "er".
  assert.match(LANGS.de['market.built_in'], /^Er tritt an die Stelle /);
  // Italian: una descrizione is feminine; Polish: dodatek is masculine.
  assert.match(LANGS.it['share.refused_text'], /^Modificala in HomeSM e salvala, poi condividila /);
  assert.match(LANGS.pl['market.remove_text'], /^To, co zainstalował,/);
});

test('the module row keeps the line ends of its health: each file not loaded on a line of its own', () => {
  const css = read('../src/styles/pages.css');
  assert.match(css, /\.module-line \{[^}]*white-space: pre-line;/);
});

test('HTTPS is named where HTTP is', () => {
  for (const [l, d] of Object.entries(all())) {
    for (const k of ['describe.intro', 'share.code.protocol_not_open', 'describe.check.other_module']) assert.match(d[k], /HTTP(?!S).{1,12}HTTPS/, `${l}: ${k}`);
  }
  const guide = read('../../docs/adding-your-own.md');
  assert.match(guide, /HTTP or HTTPS, MQTT or Modbus/);
  assert.doesNotMatch(guide, /HTTP, HTTPS, MQTT|plain or HTTPS/);
  assert.match(read('../../docs/development/own-module.md'), /HTTP or HTTPS, MQTT or Modbus/);
  assert.match(read('../../crates/homesm-described/src/setup.rs'), /Devices on HTTP or HTTPS, MQTT or Modbus TCP are listed/);
});

test('every kind of the contract has its name and its plural in every language, the phone first', () => {
  const kinds = [...read('../../contracts/kinds.yaml').matchAll(/^ {2}- id: ([a-z_]+)$/gm)].map((m) => m[1]);
  assert.ok(kinds.includes('phone') && kinds.length > 70, `${kinds.length} kinds`);
  for (const [l, d] of Object.entries(all())) {
    const missing = kinds.flatMap((k) => [`kind.${k}`, `kinds.${k}`]).filter((k) => !d[k]);
    assert.deepEqual(missing, [], l);
  }
  assert.deepEqual([en['kind.phone'], LANGS.de['kind.phone'], LANGS.pl['kind.phone'], LANGS.it['kind.phone']], ['Phone', 'Telefon', 'Telefon', 'Telefono']);
});

test('the description editor’s lists of kinds and capabilities: every entry named in every language, no name twice in four of them, the German in German words', () => {
  const dir = new URL('../../contracts/capabilities/', import.meta.url);
  const caps = readdirSync(dir).map((f) => readFileSync(new URL(f, dir), 'utf8').match(/^id: ([a-z0-9_]+)$/m)[1]);
  const kinds = [...read('../../contracts/kinds.yaml').matchAll(/^ {2}- id: ([a-z_]+)$/gm)].map((m) => m[1]);
  assert.ok(caps.includes('location') && caps.length > 90, `${caps.length} capabilities`);
  for (const [l, d] of Object.entries(all())) {
    for (const [prefix, ids] of [['cap', caps], ['kind', kinds]]) {
      const names = ids.map((id) => d[`${prefix}.${id}`]);
      assert.deepEqual(ids.filter((id, i) => !names[i]), [], `${l} ${prefix}`);
      if (['en', 'de', 'pl', 'it'].includes(l)) assert.deepEqual(names.filter((n, i) => names.indexOf(n) !== i), [], `${l} ${prefix} twice`);
    }
  }
  const de = LANGS.de;
  assert.deepEqual([de['cap.location'], LANGS.pl['cap.location'], LANGS.it['cap.location']], ['Standort', 'Gdzie jest', 'Dove si trova']);
  const english = /Access Point|Tracker|Topic|Computer|Mediaplayer|Switch|\bNAS\b|Server/;
  assert.deepEqual(kinds.flatMap((k) => [de[`kind.${k}`], de[`kinds.${k}`]]).filter((n) => english.test(n)), []);
});

test('a module’s devices are counted with the digit in each language', async () => {
  const { setLanguage, t } = await load('/src/text/t.ts');
  for (const [l, d] of Object.entries(all())) {
    const forms = d['modules.devices_line'];
    for (const [f, text] of Object.entries(forms)) assert.match(text, /\{count\}/, `${l}.${f}`);
  }
  // Every count of devices in a sentence: its one form with the digit too, as its other forms and the other
  // languages write it. A title ("A new device") and "its device" count nothing.
  const counts = ['outcome.group_parts', 'home.offline', 'new.kept_all', 'pair.joined', 'pair.closed_joined', 'updates.can_update', 'updates.others_current'];
  for (const [l, d] of Object.entries(all())) {
    for (const k of counts) for (const [f, text] of Object.entries(d[k])) assert.match(text, /\{count\}/, `${l}: ${k}.${f}`);
  }
  await setLanguage('en');
  assert.equal(t('modules.devices_line', { count: 1 }), '1 device');
  assert.equal(t('home.offline', { count: 1 }), '1 device does not answer');
});

test('the German tile of a device that stopped answering a moment ago', async () => {
  const values = await load('/src/controls/values.tsx');
  assert.equal(LANGS.de['quality.unavailable_just_now'], 'Keine Antwort mehr, zuletzt gerade eben');
  const device = { id: 'd', module: 'x', availability: 'offline', parts: [] };
  const at = (s) => new Date(Date.now() - s * 1000).toISOString();
  assert.equal(values.qualityText({ at: at(10), quality: 'unavailable' }, device), 'No answer, last heard a moment ago');
  assert.equal(values.qualityText({ at: at(600), quality: 'unavailable' }, device), 'No answer, last heard 10 minutes ago');
});

test('a copy the browser did not allow says so once, in four languages; no other sentence is left for it', async () => {
  assert.deepEqual(
    inFour('common.copy_refused'),
    {
      en: 'Your browser did not allow copying.',
      de: 'Dein Browser hat das Kopieren nicht erlaubt.',
      pl: 'Twoja przeglądarka nie pozwoliła na kopiowanie.',
      it: 'Il tuo browser non ha permesso di copiare.',
    },
  );
  for (const d of Object.values(all())) for (const k of ['share.copy_failed', 'assistants.copy_by_hand']) assert.equal(d[k], undefined, k);
  // Every place that copies uses the one helper.
  for (const f of ['lists/out/Files.tsx', 'pages/settings/Share.tsx', 'pages/settings/AiConnections.tsx', 'pages/settings/RemoteLink.tsx', 'pages/settings/TwoStep.tsx', 'pages/Settings.tsx', 'editor/say.tsx']) {
    const src = read(`../src/${f}`);
    assert.doesNotMatch(src, /navigator\.clipboard/, f);
    assert.match(src, /kit\/copy/, f);
  }
  const { copyAndSay } = await load('/src/kit/copy.ts');
  globalThis.navigator.clipboard = { writeText: () => Promise.reject(new DOMException('Document is not focused.', 'NotAllowedError')) };
  try {
    assert.equal(await copyAndSay('a'), false);
    assert.equal(await copyAndSay('b'), false);
    assert.deepEqual(
      toasts.value.map((x) => x.text),
      ['Your browser did not allow copying.'],
    );
  } finally {
    delete globalThis.navigator.clipboard;
  }
});

test('one press of "Copy as text" asks for one export, and a refused copy is not the home’s failure', async () => {
  const { ListFiles } = await load('/src/lists/out/Files.tsx');
  answers(() => ({}));
  const page = await draw(h(ListFiles, { list: { id: 'l_1', name: 'Shopping', kind: 'shopping' }, control: false }));
  const copy = page.all((n) => n.localName === 'button' && n.textContent.includes('Copy as text'))[0];
  assert.ok(copy, 'Copy as text is shown');
  copy.click();
  await settle();
  assert.deepEqual(
    requests.filter((r) => r.path.includes('/export')).map((r) => r.path),
    ['/lists/l_1/export?format=text'],
  );
  assert.deepEqual(
    toasts.value.map((x) => x.text),
    ['Your browser did not allow copying.'],
  );
  // The same export stands to copy by hand: no second press, no second export.
  const field = page.all((n) => n.localName === 'textarea')[0];
  assert.ok(field, 'the list as text is shown to copy by hand');
  assert.equal(field.value ?? field.getAttribute('value'), '{}');
  assert.ok(page.textContent.includes('The list as text: select all of it and copy it.'));
});

test('the clipboard’s write starts within the press and takes the export when it comes', async () => {
  const { ListFiles } = await load('/src/lists/out/Files.tsx');
  answers(() => ({}));
  let written = null;
  let asked = 0;
  globalThis.ClipboardItem = class {
    constructor(items) {
      this.items = items;
    }
  };
  globalThis.navigator.clipboard = {
    write: (items) => {
      asked++;
      // Before the export is answered: the item holds a text still being made.
      assert.equal(requests.filter((r) => r.path.includes('/export')).length, 1);
      return items[0].items['text/plain'].then((blob) => blob.text()).then((text) => (written = text));
    },
  };
  try {
    const page = await draw(h(ListFiles, { list: { id: 'l_2', name: 'Chores', kind: 'shopping' }, control: false }));
    page.all((n) => n.localName === 'button' && n.textContent.includes('Copy as text'))[0].click();
    await settle();
    assert.equal(asked, 1);
    assert.equal(written, '{}');
    assert.deepEqual(
      requests.filter((r) => r.path.includes('/export')).map((r) => r.path),
      ['/lists/l_2/export?format=text'],
    );
    assert.deepEqual(
      toasts.value.map((x) => x.text),
      ['Copied. Paste it wherever you like.'],
    );
    assert.equal(page.all((n) => n.localName === 'textarea').length, 0);
  } finally {
    delete globalThis.navigator.clipboard;
    delete globalThis.ClipboardItem;
  }
});

test('a refused item shows its refusal and nothing that contradicts it', async () => {
  const { InstallDialog } = await load('/src/pages/settings/Marketplace.tsx');
  const item = { id: 'kira.counter', kind: 'device_descriptions', label: 'official', name: 'Kira counter', versions: [], installable: true };
  const props = { item, version: '1.0.0', market: null, onClose() {}, onDone() {}, onStale() {} };
  const refusal = { refusedWith: 422, error: { code: 'item_refused', message: 'refused', refusal: { code: 'host_written_out', file: 'kira.counter.device.yaml' } } };
  const install = (page) => page.all((n) => n.localName === 'button' && n.textContent === 'Install')[0];
  const off = (button) => button.disabled === true || button.getAttribute('disabled') !== null;
  // Refused at the look: the refusal alone, nothing of what installing does, and no Install.
  answers((method, path) => (path.endsWith('/preview') ? refusal : {}));
  const page = await draw(h(InstallDialog, props));
  const text = page.textContent;
  assert.match(text, /Nothing was installed/);
  assert.doesNotMatch(text, /This item contacts/);
  assert.doesNotMatch(text, /are checked and added/);
  assert.doesNotMatch(text, /Looking at what it contacts/);
  assert.ok(off(install(page)), 'Install cannot be pressed');
  // A version the core looked at: its lines, under "This item contacts", and what installing does.
  const looked = { sha256: 'a', descriptions: [{ id: 'kira.counter', reach: [], changed: false }], reach_changed: false };
  answers((method, path) => (path.endsWith('/preview') ? looked : {}));
  const good = await draw(h(InstallDialog, props));
  assert.match(good.textContent, /This item contacts.*Nothing\./);
  assert.match(good.textContent, /are checked and added/);
  assert.ok(!off(install(good)));
  // Refused at the install: the same, and the same install is not sent again.
  answers((method, path) => (path.endsWith('/preview') ? looked : refusal));
  const late = await draw(h(InstallDialog, props));
  install(late).click();
  await settle();
  assert.match(late.textContent, /Nothing was installed/);
  assert.doesNotMatch(late.textContent, /are checked and added|Looking at what it contacts/);
  assert.ok(off(install(late)), 'Install cannot be pressed again');
});

test('Share and Install say a value the rule refuses in the rule’s sentence, with its field and line, as the editor does', async () => {
  const { ShareDialog } = await load('/src/pages/settings/Share.tsx');
  const { InstallDialog } = await load('/src/pages/settings/Marketplace.tsx');
  const schema = en['share.code.schema'];
  const text = 'format: 1\nid: kira.counter\nmaker: Kira\nmodel: 0x50\n';
  const share = (sentence) => ({
    file: { name: 'kira.counter.device.yaml', text, sha256: '0'.repeat(64), bytes: text.length },
    item: { name: 'Kira 0x50' },
    refused: [{ code: 'schema', line: 4, column: 8, length: 4, at: '/model', sentence }],
    marked: [],
    more: false,
  });
  for (const [sentence, says] of [
    ['digits', 'model: write this number in plain digits, such as 8080 or -0.5.'],
    ['text', 'model: a text belongs here: put the value in quotes.'],
    ['quotes', 'model: write this value in quotes.'],
  ]) {
    answers(() => share(sentence));
    const page = await draw(h(ShareDialog, { kind: 'device_description', id: 'kira.counter', onClose() {} }));
    await settle();
    assert.ok(page.textContent.includes(says), `${sentence}: ${page.textContent}`);
    assert.ok(page.textContent.includes('Line 4, column 8'), page.textContent);
    if (sentence !== 'quotes') assert.ok(!page.textContent.includes(schema), `${sentence}: the general sentence of schema is not said`);
  }
  // A refusal of schema without a sentence keeps the code's text.
  answers(() => ({ ...share(undefined), refused: [{ code: 'schema', line: 4, column: 8, length: 4, at: '/model' }] }));
  const general = await draw(h(ShareDialog, { kind: 'device_description', id: 'kira.counter', onClose() {} }));
  await settle();
  assert.ok(general.textContent.includes(schema));
  // Install: the rule's sentence at its file, line and field.
  const item = { id: 'kira.counter', kind: 'device_descriptions', label: 'official', name: 'Kira counter', versions: [], installable: true };
  const props = { item, version: '1.0.0', market: null, onClose() {}, onDone() {}, onStale() {} };
  const refusal = { refusedWith: 422, error: { code: 'item_refused', message: 'refused', refusal: { code: 'schema', file: 'counter.device.yaml', line: 4, at: '/model', sentence: 'digits' } } };
  answers((method, path) => (path.endsWith('/preview') ? refusal : {}));
  const page = await draw(h(InstallDialog, props));
  assert.ok(page.textContent.includes('In counter.device.yaml, line 4: model: write this number in plain digits, such as 8080 or -0.5.'), page.textContent);
  assert.ok(!page.textContent.includes(schema));
});
