// A dialog gives the focus back to what opened it (kit/dialog.tsx), also
// where the page draws it only while it is open and takes it out of the page
// to close it: the browser gives the focus back only for one that was closed.
import assert from 'node:assert/strict';
import { h } from 'preact';
import { after, test } from 'node:test';
import { done, draw, load, settle } from './harness.mjs';

after(done);

test('a sheet drawn only while it is open gives the focus back, and says once that it closed', async () => {
  const { Dialog, openDialogs } = await load('/src/kit/dialog.tsx');
  const { signal } = await import('@preact/signals');
  const { useSignalEffect } = await import('@preact/signals');
  const { useState } = await import('preact/hooks');
  const shown = signal(false);
  let closed = 0;
  const Page = () => {
    const [open, setOpen] = useState(false);
    useSignalEffect(() => setOpen(shown.value));
    return h('div', null, h('button', { onClick: () => (shown.value = true) }, 'Lamp'), open && h(Dialog, { open: true, title: 'Lamp', onClose: () => (closed++, (shown.value = false)) }, h('input', {})));
  };
  const page = await draw(h(Page, {}));
  const lamp = page.all((n) => n.localName === 'button')[0];
  for (const close of [(d) => d.all((n) => n.attributes['aria-label'] === 'Close')[0].click(), (d) => d.close()]) {
    closed = 0;
    lamp.focus();
    lamp.click();
    await settle();
    const dialog = page.all((n) => n.localName === 'dialog')[0];
    dialog.all((n) => n.localName === 'input')[0].focus();
    assert.notEqual(document.activeElement, lamp);
    // Its X, then Escape, which the browser answers by closing it.
    close(dialog);
    await settle();
    assert.equal(page.all((n) => n.localName === 'dialog').length, 0);
    assert.equal(document.activeElement, lamp, 'the focus is back');
    assert.equal(closed, 1, 'closed once');
    assert.equal(openDialogs.value.length, 0);
  }
});
