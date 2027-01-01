// A set-up step's text to copy (docs/contracts/module-protocol.md, "Steps"):
// Copy puts the text on the clipboard and says "Copied", to a screen reader
// too; where the browser does not allow it, the text is selected for the
// person to copy by hand, and a line says so.
import assert from 'node:assert/strict';
import { after, test } from 'node:test';
import { h } from 'preact';
import { done, draw, load, settle } from './harness.mjs';

after(done);

const KEY = 'dGhpcyBpcyBhbiBleGFtcGxlIGtleSwgbm90IHJlYWw=';
const step = { kind: 'done', title: 'This machine’s public key', copy: { text: KEY, caption: 'Public key, for the server' } };
const BY_HAND = 'Your browser did not allow copying. The text is selected: copy it from there.';

async function drawn() {
  const { StepParts } = await load('/src/pages/StepParts.tsx');
  const page = await draw(h(StepParts, { step }));
  const button = page.all((n) => n.localName === 'button')[0];
  const box = page.all((n) => n.localName === 'pre')[0];
  const status = page.all((n) => n.getAttribute('role') === 'status')[0];
  return { page, button, box, status };
}

test('Copy puts the text on the clipboard and says Copied', async () => {
  let written;
  navigator.clipboard = { writeText: async (text) => void (written = text) };
  const { page, button, box, status } = await drawn();
  assert.ok(page.textContent.includes('Public key, for the server'), page.textContent);
  assert.equal(box.textContent, KEY);
  assert.equal(button.textContent, 'Copy');
  button.click();
  await settle();
  assert.equal(written, KEY);
  assert.equal(button.textContent, 'Copied');
  assert.equal(status.textContent, 'Copied');
  assert.ok(!page.textContent.includes(BY_HAND));
});

test('where the browser refuses the clipboard, the text is selected and a line says so', async () => {
  navigator.clipboard = { writeText: async () => Promise.reject(new Error('NotAllowedError')) };
  document.execCommand = () => false;
  document.querySelector = () => null;
  let selected;
  window.getSelection = () => ({ selectAllChildren: (n) => void (selected = n) });
  const { button, box, status } = await drawn();
  button.click();
  await settle();
  assert.equal(selected, box);
  assert.equal(status.textContent, BY_HAND);
  assert.equal(button.textContent, 'Copy');
  delete navigator.clipboard;
  delete document.execCommand;
  delete document.querySelector;
  delete window.getSelection;
});
