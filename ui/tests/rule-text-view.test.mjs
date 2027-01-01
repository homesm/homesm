// The rule editor's text view as a person sees it (docs/development/ui.md,
// "The text view"): the whole rule in one field that is edited as any text,
// its long lines wrapped and none scrolling sideways, a wrapped line further
// in than any line begins, and the text without those breaks.
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { after, before, test } from 'node:test';
import { h } from 'preact';
import { done, draw, load, settle } from './harness.mjs';

let editor, state, parse;
before(async () => {
  const system = await load('/src/state/system.ts');
  system.session.value = { person: { id: 'u_amy', name: 'Amy' }, rights: { home: 'administer' } };
  system.people.value = [{ id: 'u_amy', name: 'Amy' }];
  editor = await load('/src/editor/EditorPage.tsx');
  state = await load('/src/editor/state.ts');
  parse = await load('/src/editor/parse.ts');
});
after(done);

const LONG = 'The washing machine in the cellar has finished and the door is still closed, please hang it up before the evening';
const RULE = {
  format: 1,
  type: 'rule',
  id: 'washing',
  name: 'Washing',
  when: [{ id: 'a', kind: 'time', at: '19:00' }],
  then: [{ id: 's1', do: 'if', branches: [{ when: { bool: true }, then: [{ id: 's2', do: 'notify', to: ['u_amy'], message: [{ text: LONG }] }] }] }],
};

test('a wrapped line goes on further in than the deepest line begins', () => {
  assert.equal(editor.wrapIndent(''), 2);
  assert.equal(editor.wrapIndent('rule "A"\nwhen\n  at 19:00\n'), 4);
  assert.equal(editor.wrapIndent('a\n      deep\n  less\n              \n'), 8, 'a line of blanks alone counts for nothing');
});

test('the field holds the rule as it is, each line whole however it wraps, and what is typed is applied', async () => {
  state.start(structuredClone(RULE), false);
  const page = await draw(h(editor.TextView, {}));
  await settle();
  const field = page.all((n) => n.attributes.role === 'textbox')[0];
  const text = parse.printDoc(state.doc.value);
  assert.equal(field.attributes['aria-multiline'], 'true');
  assert.equal(page.all((n) => (n.attributes.id ?? n.id) === field.attributes['aria-labelledby'])[0].textContent, 'The rule as text');
  assert.equal(field.textContent, text, 'what is copied is the text, without a break where it wraps');
  const long = text.split('\n').find((l) => l.includes(LONG));
  assert.ok(long, text);
  assert.equal(field.style['--wrap-indent'], `${long.search(/\S/) + 2}ch`);
  // What a browser does as one types: the field's text changes, and it says so.
  field.childNodes[0].data = text.replace('19:00', '20:30');
  const typed = field.childNodes[0];
  field.fire('input', { target: field });
  await settle();
  assert.equal(field.childNodes[0], typed, 'the field is left as typed: its caret and its undo stay');
  field.fire('blur', { target: field });
  await settle();
  assert.deepEqual(page.all((n) => n.is('field-error')).map((n) => n.textContent), []);
  assert.equal(state.doc.value.when[0].at, '20:30');
  assert.equal(state.doc.value.then[0].branches[0].then[0].message[0].text, LONG);
  // Changed elsewhere, the field follows.
  state.edit(['name'], 'Laundry');
  await settle();
  assert.match(field.textContent, /^rule "Laundry"/);
});

test('a browser that refuses to edit an element as plain text has a textarea, edited as before', async () => {
  const proto = Object.getPrototypeOf(document.body);
  // Refused as Firefox before 136 does it, and kept as something else.
  for (const set of [
    () => {
      throw new SyntaxError('An invalid or illegal string was specified');
    },
    () => undefined,
  ]) {
    Object.defineProperty(proto, 'contentEditable', { configurable: true, get: () => 'inherit', set });
    try {
      state.start(structuredClone(RULE), false);
      const page = await draw(h(editor.TextView, {}));
      await settle();
      const field = page.all((n) => n.localName === 'textarea')[0];
      const text = parse.printDoc(state.doc.value);
      assert.equal(field.value, text);
      assert.ok(!field.readOnly && !field.attributes.readonly, 'it can be edited');
      assert.equal(page.all((n) => n.attributes.role === 'textbox').length, 0);
      field.value = text.replace('19:00', '20:30');
      field.fire('input', { target: field, currentTarget: field });
      await settle();
      field.fire('blur', { target: field });
      await settle();
      assert.equal(state.doc.value.when[0].at, '20:30');
    } finally {
      delete proto.contentEditable;
    }
  }
});

test('its style wraps: nothing to scroll sideways', () => {
  const css = readFileSync(new URL('../src/editor/editor.css', import.meta.url), 'utf8');
  const rule = /\n\.rule-text\s*\{([^}]*)\}/.exec(css)?.[1] ?? '';
  assert.match(rule, /white-space:\s*pre-wrap/);
  assert.match(rule, /overflow-wrap:\s*anywhere/);
  assert.match(rule, /text-indent:[^;]*--wrap-indent[^;]*hanging each-line/);
  assert.ok(!rule.includes('overflow-x'), rule);
});
