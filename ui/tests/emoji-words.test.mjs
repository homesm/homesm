// Which languages' words suggest an emoji (src/emoji/words.ts,
// docs/development/ui.md, "The Calendar tab"): the UI language's are read
// with the module, the browser's other languages and English only once a
// title has no word of those read, and what showed none is then drawn again.
import assert from 'node:assert/strict';
import { after, test } from 'node:test';
import { effect } from '@preact/signals';
import { done, load, modulesRead, settle } from './harness.mjs';

after(done);

const languages = () => [...modulesRead].filter((m) => m.startsWith('/src/emoji/words/')).map((m) => m.slice(17, -3)).sort();

test("the UI language's words come first, the browser's others and English once a title needs them", async () => {
  Object.assign(navigator, { language: 'pl', languages: ['pl', 'fr-FR', 'xx'] });
  await (await load('/src/text/t.ts')).setLanguage('pl');
  const { iconFor } = await load('/src/emoji/words.ts');
  assert.equal(iconFor('Basen z Mią'), '🏊');
  assert.equal(iconFor(''), undefined);
  assert.equal(iconFor('…'), undefined);
  assert.deepEqual(languages(), ['pl']);

  const shown = [];
  const stop = effect(() => void shown.push(iconFor('Swimming')));
  assert.deepEqual(shown, [undefined]);
  for (let i = 0; i < 200 && shown.at(-1) === undefined; i++) await settle();
  stop();
  assert.equal(shown.at(-1), '🏊');
  assert.deepEqual(languages(), ['en', 'fr', 'pl']);
  assert.equal(iconFor('Anniversaire'), '🎂');
  // What no language has a word for asks for no more.
  assert.equal(iconFor('Xyzzy'), undefined);
  await settle();
  assert.deepEqual(languages(), ['en', 'fr', 'pl']);
});
