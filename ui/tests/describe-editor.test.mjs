// The description editor's own check and form (docs/development/ui.md, "The
// description editor"): the example HTTPS description the contracts hold
// gives no local problem; a header's name that cannot carry the key is
// refused, as the module refuses it; the form shows "A key in a header"
// with its two fields.
import assert from 'node:assert/strict';
import { readdirSync, readFileSync } from 'node:fs';
import { after, before, test } from 'node:test';
import { h } from 'preact';
import { done, draw, load } from './harness.mjs';

const EXAMPLE = readFileSync(new URL('../../contracts/examples/device-descriptions/example-https-plug.device.yaml', import.meta.url), 'utf8');
let check, system, parseYaml, printYaml;

before(async () => {
  check = await load('/src/describe/check.ts');
  system = await load('/src/state/system.ts');
  ({ parseYaml, printYaml } = await load('/src/describe/yaml.ts'));
  // The catalogue's parts the example uses, as contracts/capabilities and
  // kinds.yaml say them, so that the check reads them as the app does.
  system.catalogue.value = {
    capabilities: [
      { id: 'onoff', title: 'On and off', values: [{ id: 'on', title: 'On', type: 'boolean' }], commands: [{ id: 'turn_on', title: 'Turn on' }, { id: 'turn_off', title: 'Turn off' }, { id: 'toggle', title: 'Toggle' }] },
      { id: 'power_measurement', title: 'Power', values: [{ id: 'power', title: 'Power', type: 'number', unit: 'watt' }] },
    ],
    kinds: [{ id: 'plug', title: 'Plug' }],
  };
});
after(done);

/** The example with its connection's line changed. */
const withConnection = (line) => EXAMPLE.replace(/^ {2}http: \{base: "https:\/\/\{host\}:8443".*$/m, line);

test('the example HTTPS description gives no local problem', () => {
  const { doc, problems } = check.checkText(EXAMPLE);
  assert.ok(doc, 'its YAML is read');
  assert.deepEqual(problems, []);
  // The check reads the catalogue: a capability it does not hold is a problem.
  const other = check.checkText(EXAMPLE.replace('- capability: power_measurement', '- capability: power_meter'));
  assert.ok(other.problems.some((p) => p.at === 'parts/0/capabilities/1/capability'), JSON.stringify(other.problems));
});

test('a header’s name that cannot carry the key is refused', () => {
  const refusal = 'the header sign-in needs a header name';
  for (const name of ['Host', 'content-type', 'Cookie', 'Proxy-Authorization', 'X-Forwarded-For', 'X Api Key', 'X_Api_Key', 'A'.repeat(65)]) {
    const { problems } = check.checkText(withConnection(`  http: {base: "https://{host}:8443", auth: header, header: "${name}", key: "{api_key}", timeout: PT5S}`));
    const at = problems.filter((p) => p.at === 'connection/http/header');
    assert.ok(at.some((p) => p.text.startsWith(refusal)), `${name}: ${JSON.stringify(problems)}`);
  }
  // A name the module takes, in any case, passes.
  for (const name of ['X-Api-Key', 'authorization', 'Api-Key-2']) {
    const { problems } = check.checkText(withConnection(`  http: {base: "https://{host}:8443", auth: header, header: ${name}, key: "{api_key}", timeout: PT5S}`));
    assert.deepEqual(problems, [], name);
  }
  // No name at all is refused too, and a key is needed.
  const none = check.checkText(withConnection('  http: {base: "https://{host}:8443", auth: header, timeout: PT5S}'));
  assert.ok(none.problems.some((p) => p.at === 'connection/http/header'), JSON.stringify(none.problems));
});

test('the form shows "A key in a header" with its two fields', async () => {
  const { DescriptionForm } = await load('/src/describe/form.tsx');
  const doc = parseYaml(EXAMPLE);
  const page = await draw(h(DescriptionForm, { doc, edit: () => {} }));
  const valueOf = (n) => n.value ?? n.attributes.value;
  const fieldOf = (label) => {
    const l = page.all((n) => n.localName === 'label' && n.textContent.startsWith(label))[0];
    assert.ok(l, `a field "${label}" in ${page.textContent}`);
    const id = l.attributes.for;
    return page.all((n) => n.attributes.id === id)[0];
  };
  // The sign-in is the header's, named in the app's words.
  const auth = fieldOf('Signing in');
  assert.equal(valueOf(auth), 'header');
  const chosen = auth.all((n) => n.localName === 'option' && n.attributes.value === 'header')[0];
  assert.equal(chosen?.textContent, 'A key in a header');
  // Its two fields: the header's name and the key, with the description's values.
  assert.equal(valueOf(fieldOf('Header name')), 'X-Api-Key');
  assert.equal(valueOf(fieldOf('Key')), '{api_key}');
  // Another sign-in shows neither.
  const bearer = parseYaml(withConnection('  http: {base: "https://{host}:8443", auth: bearer, token: "{api_key}"}'));
  const other = await draw(h(DescriptionForm, { doc: bearer, edit: () => {} }));
  assert.ok(!other.all((n) => n.localName === 'label').some((n) => n.textContent.startsWith('Header name')), other.textContent);
});

// The rule of how a value is written (docs/contracts/device-descriptions.md), as the module and Share apply it
// (crates/homesm-described, written.rs): its four sentences, in English as the tests read the app.
const SENTENCE = {
  quotes: (field) => `${field}: write this value in quotes. A text that begins with a digit, +, -, . or ~, or is yes, no, on, off, true, false, y, n or null, needs quotes.`,
  digits: (field) => `${field}: write this number in plain digits, such as 8080 or -0.5.`,
  property: (field) => `${field}: a description holds no tag, anchor, alias or merge key.`,
  text: (field) => `${field}: a text belongs here: put the value in quotes.`,
};
const ruleSaid = (problems) => problems.filter((p) => Object.values(SENTENCE).some((f) => p.text.endsWith(f('').slice(2)) && p.text.includes(': ')));

test('what the rule takes, this reader reads as written; what it refuses, it says with its sentence', async () => {
  const { written } = await load('/src/describe/written.ts');
  // Taken: each read by the editor's reader as the same text, number or truth.
  for (const raw of ['Plug One', 'PT30S', '/path?x=1', 'tele/{topic}', 'admin', 'GET', 'Plug 1_000', 'a1.2.3', 'x-12', 'SDM120-Modbus']) {
    assert.equal(written(raw, false), 'text', raw);
    assert.deepEqual(parseYaml(`v: ${raw}\n`), { v: raw }, raw);
  }
  for (const raw of ['"3EM"', "'1_000'", '"yes"', "'12:30'"]) {
    assert.equal(written(raw.slice(1, -1), true), 'text', raw);
    assert.deepEqual(parseYaml(`v: ${raw}\n`), { v: raw.slice(1, -1) }, raw);
  }
  for (const raw of ['0', '-0', '8080', '-40', '-0.5', '0.5', '1.0', '12.25', '1000']) {
    assert.equal(written(raw, false), 'number', raw);
    assert.deepEqual(parseYaml(`v: ${raw}\n`), { v: Number(raw) }, raw);
  }
  // A whole number in hex: 0x and one to eight hex digits, in either case, read by the editor's reader as that number.
  for (const [raw, n] of [['0x1F', 31], ['0x1f', 31], ['0x0', 0], ['0x0156', 342], ['0x000C', 12], ['0xaBcD1234', 0xabcd1234], ['0xFFFFFFFF', 4294967295]]) {
    assert.equal(written(raw, false), 'number', raw);
    assert.deepEqual(parseYaml(`v: ${raw}\n`), { v: n }, raw);
  }
  for (const raw of ['true', 'false']) {
    assert.equal(written(raw, false), 'truth', raw);
    assert.deepEqual(parseYaml(`v: ${raw}\n`), { v: raw === 'true' }, raw);
  }
  assert.equal(written('', false), 'empty');
  // Refused, each with its sentence.
  for (const raw of ['1_000', '+12', '0o17', '0b101', '1e3', '.5', '010', '.inf', '-.inf', '.nan', '1.', '00.5', '0X1F', '-0x1F', '+0x1F', '0x1_F', '0x123456789']) assert.equal(written(raw, false), 'digits', raw);
  for (const raw of ['~', 'Yes', 'yes', 'ON', 'off', 'Null', 'null', 'y', 'N', 'True', 'FALSE', '2021-03-04', '12:30', '1.2.3', '192.168.1.5', '-x', '3EM', '.hidden', '0x', '0xG1']) {
    assert.equal(written(raw, false), 'quotes', raw);
  }
  // Through the whole check, at the model's place: the field and the sentence at the line.
  const base = readFileSync(new URL('../../contracts/share-cases/quoted-model.device.yaml', import.meta.url), 'utf8');
  const at = (v) => check.checkText(base.replace('model: "1000"', `model: ${v}`)).problems;
  // Where only a text may stand, every value the rule refuses but for a property, and every number or truth, gets
  // one sentence; digits are said only where a number may stand.
  for (const v of ['1_000', 'Yes', '', '3EM', '0x1F', '0X1F', '~']) assert.deepEqual(at(v), [{ at: 'Line 5', text: SENTENCE.text('model') }], v);
  assert.deepEqual(at('!mine Plug'), [{ at: 'Line 5', text: SENTENCE.property('model') }]);
  const unit = (v) => ruleOf(`unit: ${v}\n`).map((r) => r.sentence);
  assert.deepEqual(unit('0X1F'), ['digits']);
  assert.deepEqual(unit('0x'), ['quotes']);
  assert.deepEqual(unit('0x1F'), []);
  assert.ok(at('1000').some((p) => p.at === 'Line 5' && p.text === SENTENCE.text('model')), JSON.stringify(at('1000')));
  assert.ok(at('true').some((p) => p.at === 'Line 5' && p.text === SENTENCE.text('model')), JSON.stringify(at('true')));
  assert.deepEqual(ruleSaid(at('"3EM"')), []);
  // A payload or a body may be empty; nothing else may.
  assert.deepEqual(ruleSaid(check.checkText(`${base}    body:\n`).problems), []);
});

/** What the rule says of a file, as the shared cases write it: place (a JSON pointer), line and sentence. */
const ruleOf = (text) => {
  const { problems } = check.checkText(text);
  const words = Object.keys(SENTENCE);
  return ruleSaid(problems).map((p) => {
    const sentence = words.find((w) => p.text.endsWith(SENTENCE[w]('').slice(2)));
    const field = p.text.slice(0, p.text.length - SENTENCE[sentence]('').length);
    return { at: field ? `/${field}` : '', line: Number(/[0-9]+/.exec(p.at)?.[0]), sentence };
  });
};

test('the shared cases get the rule’s refusals the module and Share give: place, line and sentence', () => {
  const cases = new URL('../../contracts/share-cases/', import.meta.url);
  const read = (file) => readFileSync(new URL(file, cases), 'utf8');
  const list = JSON.parse(read('cases.json'));
  let ran = 0;
  let ruled = 0;
  for (const c of list.cases.filter((c) => c.file.endsWith('.device.yaml'))) {
    assert.deepEqual(ruleOf(read(c.file)), c.rule ?? [], c.file);
    if (c.rule) {
      assert.equal(c.verdict, 'refused', c.file);
      assert.deepEqual(c.codes, ['schema'], c.file);
      ruled++;
    }
    ran++;
  }
  assert.ok(ran >= 90, `${ran} cases`);
  assert.ok(ruled >= 30, `${ruled} cases the rule refuses`);
  // Every refused written-… case is one of the rule's, but the file of only a comment.
  for (const c of list.cases.filter((c) => c.file.startsWith('written-') && c.verdict === 'refused' && c.file !== 'written-comment-only.device.yaml')) assert.ok(c.rule, c.file);
  // Every example is written by the rule.
  const examples = new URL('../../contracts/examples/device-descriptions/', import.meta.url);
  for (const file of readdirSync(examples)) {
    const { problems } = check.checkText(readFileSync(new URL(file, examples), 'utf8'));
    assert.deepEqual(ruleSaid(problems), [], `${file}: ${JSON.stringify(problems)}`);
  }
});

// The forms where the three sides once read a file otherwise, each with the
// places, lines and sentences all three give (the module's written.rs and
// the marketplace's tools/test/written.test.mjs hold the same table).
const FORMS = [
  ['n: [0x1F, 0X1F, 0x, 0x1_F, 0x123456789, -0x1F]\n',[['/n/1', 1, 'digits'], ['/n/2', 1, 'quotes'], ['/n/3', 1, 'digits'], ['/n/4', 1, 'digits'], ['/n/5', 1, 'digits']]],
  ['m:\n  ? k\n  : 0o1\n', [['/m/k', 3, 'digits']]],
  ['s:\n  - ? k\n    : 0o1\n', [['/s/0/k', 3, 'digits']]],
  ['? k\n: 0o1\nj: 1\n', [['/k', 2, 'digits']]],
  ['m:\n  ? k\n  :\n    0o1\n', [['/m/k', 4, 'digits']]],
  ['m:\n  ? k\n  : yes\n', [['/m/k', 3, 'quotes']]],
  ['m:\n  ? k\n  ? j\n  l: 1\n', [['/m/k', 2, 'quotes'], ['/m/j', 3, 'quotes']]],
  ['m:\n  ? [a]\n  : 0o1\n', [['/m', 3, 'digits']]],
  ['m:\n  {a: 1}: 0o1\n', [['/m', 2, 'digits']]],
  ['m:\n  [a]: 0o1\n', [['/m', 2, 'digits']]],
  ['m:\n  ? k : 0o1\n', [['/m', 2, 'quotes']]],
  ['x:\n  -\n', [['/x/0', 2, 'quotes']]],
  ['l:\n  - -\n', [['/l/0/0', 2, 'quotes']]],
  ['l:\n  - a\n  -\n  - b\n', [['/l/1', 3, 'quotes']]],
  ['m: {k: 1,000}\n', [['/m/000', 1, 'quotes']]],
  ['m: {a, b: 1}\n', [['/m/a', 1, 'quotes']]],
  ['s: [a,\n  0o1]\n', [['/s/1', 2, 'digits']]],
  ['s:\n  - [1,\n     2,\n     0o3]\n', [['/s/0/2', 4, 'digits']]],
  ['match:\n  - {mdns_txt: {ver: 2}, mdns_name: 12345}\n', [['/match/0/mdns_txt/ver', 2, 'text'], ['/match/0/mdns_name', 2, 'text']]],
  ['connection:\n  modbus: {host: 12, transport: 1}\n', [['/connection/modbus/host', 2, 'text'], ['/connection/modbus/transport', 2, 'text']]],
  ['polls:\n  - http: {body: {$arg: 1, n: 1}}\n', [['/polls/0/http/body/$arg', 2, 'text']]],
  ['--- !mine\nx: 1\n', [['', 1, 'property']]],
  ['# hi\n', []],
];

test('the forms the three sides say alike', () => {
  for (const [text, want] of FORMS) assert.deepEqual(ruleOf(text), want.map(([at, line, sentence]) => ({ at, line, sentence })), JSON.stringify(text));
  // What every reader takes: a byte order mark, an end marker, a directive.
  for (const text of ['\ufeffmodel: "x"\n', 'x: 1\n...\n', '%YAML 1.2\n---\nx: 1\n']) assert.deepEqual(parseYaml(text), text.startsWith('\ufeff') ? { model: 'x' } : { x: 1 }, JSON.stringify(text));
  // What no YAML reader takes, the editor does not take either.
  for (const text of ['x: @x\n', 'x: `x\n', 'x: %x\n', 'x: a: b\n', 's: [a, |]\n', 'x: 1\n...\ny: 2\n']) assert.throws(() => parseYaml(text), /line/, JSON.stringify(text));
});

test('what the editor writes, the rule takes', () => {
  const doc = { format: 1, model: '3EM', title: 'Yes', user: 'admin', path: '/relay?on=1', offset: -0.5, tiny: 1e-7, tinier: 1.5e-21, large: 1e21, larger: 1.25e22, body: { a: null }, notes: '12:30', on: true };
  const text = printYaml(doc);
  assert.deepEqual(parseYaml(text), doc, text);
  assert.match(text, /^tinier: 0\.0000000000000000000015$/m);
  assert.match(text, /^large: 1000000000000000000000$/m);
  const { problems } = check.checkText(text);
  assert.deepEqual(ruleSaid(problems), [], text);
});

test('a number written in hex: the form shows it as written, and the editor writes it so', async () => {
  const { DescriptionForm } = await load('/src/describe/form.tsx');
  const eastron = readFileSync(new URL('../../contracts/examples/device-descriptions/eastron-sdm120.device.yaml', import.meta.url), 'utf8');
  const { doc, problems, hex } = check.checkText(eastron);
  assert.deepEqual(ruleSaid(problems), []);
  assert.equal(doc.parts[0].capabilities[0].values.power.modbus.address, 12);
  assert.equal(hex.get('parts/0/capabilities/0/values/power/modbus/address'), '0x000C');
  // The form's field of the register's address shows it as the author wrote it.
  const page = await draw(h(DescriptionForm, { doc, edit: () => {}, written: { hex, typed: () => {} } }));
  const address = page.all((n) => n.localName === 'label' && n.textContent.startsWith('Register'))[0];
  assert.ok(address, page.textContent);
  const field = page.all((n) => n.attributes.id === address.attributes.for)[0];
  assert.equal(field.value ?? field.attributes.value, '0x000C');
  // Without the places, the same number in plain digits.
  const plain = await draw(h(DescriptionForm, { doc, edit: () => {} }));
  const a2 = plain.all((n) => n.localName === 'label' && n.textContent.startsWith('Register'))[0];
  const f2 = plain.all((n) => n.attributes.id === a2.attributes.for)[0];
  assert.equal(f2.value ?? f2.attributes.value, '12');
  // Written again: each address as the manual writes it; a changed one in hex, with as many digits.
  const again = printYaml(doc, hex);
  for (const raw of ['0x0000', '0x0006', '0x000C', '0x0048']) assert.ok(again.includes(`address: ${raw},`), again);
  const changed = structuredClone(doc);
  changed.parts[0].capabilities[0].values.power.modbus.address = 0x1f;
  assert.ok(printYaml(changed, hex).includes('address: 0x001F,'));
  assert.deepEqual(parseYaml(again), doc);
  assert.deepEqual(ruleSaid(check.checkText(again).problems), []);
});

test('a number written in hex stays in hex when the form removes the list item before it', async () => {
  const { heldHex, hexIn } = await load('/src/describe/yaml.ts');
  const eastron = readFileSync(new URL('../../contracts/examples/device-descriptions/eastron-sdm120.device.yaml', import.meta.url), 'utf8');
  const { doc, hex } = check.checkText(eastron);
  const imported = 'parts/0/capabilities/1/values/imported/modbus/address';
  assert.equal(hex.get(imported), '0x0048');
  // As the editor's edit does it: the forms go with what holds them, then the edit removes capability 0.
  const next = structuredClone(doc);
  const held = heldHex(next, hex);
  next.parts[0].capabilities.splice(0, 1);
  const moved = hexIn(next, held);
  assert.equal(moved.get('parts/0/capabilities/0/values/imported/modbus/address'), '0x0048');
  assert.equal(moved.has(imported), false);
  assert.equal(moved.has('parts/0/capabilities/0/values/power/modbus/address'), false);
  const written = printYaml(next, moved);
  assert.ok(written.includes('address: 0x0048,'), written);
  assert.equal((written.match(/address: 0x/g) ?? []).length, 1, written);
  // Reordered: each address keeps its own form, and no number takes another's.
  const swapped = structuredClone(doc);
  const kept = heldHex(swapped, hex);
  swapped.parts[0].capabilities.reverse();
  const reordered = printYaml(swapped, hexIn(swapped, kept));
  for (const raw of ['0x0000', '0x0006', '0x000C', '0x0048']) assert.ok(reordered.includes(`address: ${raw},`), reordered);
  assert.ok(reordered.includes('scale: 1000'), reordered);
  assert.deepEqual(parseYaml(reordered), swapped);
});

test('a Modbus port and unit in hex: shown as written, and hex typed there is that number', async () => {
  const { DescriptionForm } = await load('/src/describe/form.tsx');
  const eastron = readFileSync(new URL('../../contracts/examples/device-descriptions/eastron-sdm120.device.yaml', import.meta.url), 'utf8');
  const text = eastron.replace('port: "{port}", unit: "{unit}"', 'port: 0x1F6, unit: 0x01');
  const { doc, problems, hex } = check.checkText(text);
  assert.deepEqual(ruleSaid(problems), []);
  assert.equal(doc.connection.modbus.port, 502);
  const typed = new Map();
  const edits = [];
  const edit = (path, f) => {
    const o = {};
    f(o);
    edits.push([path.join('/'), o]);
  };
  const page = await draw(h(DescriptionForm, { doc, edit, written: { hex, typed: (at, raw) => typed.set(at, raw) } }));
  const field = (name) => {
    const label = page.all((n) => n.localName === 'label' && n.textContent.startsWith(name))[0];
    assert.ok(label, page.textContent);
    return page.all((n) => n.attributes.id === label.attributes.for)[0];
  };
  const port = field('Port');
  assert.equal(port.value ?? port.attributes.value, '0x1F6');
  const unit = field('Modbus address');
  assert.equal(unit.value ?? unit.attributes.value, '0x01');
  // Typed in hex: the number, and its form for the writer.
  port.value = '0x1f7';
  port.fire('input');
  assert.deepEqual(edits.at(-1), ['connection/modbus', { port: 503 }]);
  assert.equal(typed.get('connection/modbus/port'), '0x1f7');
  // A setting's placeholder stays a text, and no hex form is kept for it.
  port.value = '{port}';
  port.fire('input');
  assert.deepEqual(edits.at(-1), ['connection/modbus', { port: '{port}' }]);
  assert.equal(typed.get('connection/modbus/port'), null);
});

test('Share is offered on a file of one’s own that was not loaded, by the id it names', async () => {
  const { shareTarget } = await load('/src/describe/flow.ts');
  const file = readFileSync(new URL('../../contracts/share-cases/number-model.device.yaml', import.meta.url), 'utf8');
  const none = new Set();
  // A saved one of the person's own, by its id; a file the module did not load, by the id its text names.
  assert.equal(shareTarget('own:acme.plug', '', none, parseYaml), 'acme.plug');
  assert.equal(shareTarget('file:mine.device.yaml', file, none, parseYaml), 'acme.plug_1000');
  // Not when a loaded description has that id (Share would give that one's verdict), nor without an id.
  assert.equal(shareTarget('file:mine.device.yaml', file, new Set(['acme.plug_1000']), parseYaml), null);
  assert.equal(shareTarget('file:mine.device.yaml', 'format: 1\nid: [\n', none, parseYaml), null);
  assert.equal(shareTarget('file:mine.device.yaml', 'format: 1\n', none, parseYaml), null);
  // Never on a built-in one, one from the marketplace or a new one.
  for (const origin of ['built-in:tasmota.plug', 'market:kira-dev.plug', 'new']) assert.equal(shareTarget(origin, file, none, parseYaml), null);
});
