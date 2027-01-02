// A person's notifications are the same in every home of an installation: one of another home names that home, and not by
// their ids the rule or the device there, which this home does not know (docs/development/ui.md).
import assert from 'node:assert/strict';
import { after, test } from 'node:test';
import { h } from 'preact';
import { answers, done, draw, load, refused, settle } from './harness.mjs';

after(done);

test('a notification of another home says that home, and who caused it only where it is a person', async () => {
  const system = await load('/src/state/system.ts');
  system.setSystem({ name: 'Garden flat', home: 'p_flat', version: '0', time_zone: 'UTC' });
  system.session.value = { person: { id: 'u_amy', name: 'Amy' }, rights: { home: 'administer' }, homes: 2 };
  const at = new Date().toISOString();
  const note = (id, home, cause) => ({ id, home, title: id, message: 'Text', importance: 'normal', at, answered: 'dismissed', cause });
  const said = {
    '/installation': { homes: [{ id: 'p_flat', name: 'Garden flat' }, { id: 'p_house', name: 'House' }] },
    '/notifications': [note('Letterbox', 'p_house', { by: 'rule', id: 'letterbox_mail' }), note('Wish', 'p_house', { by: 'person', id: 'u_amy' }), note('Alarm', 'p_house', { by: 'device', id: 'd_x6gugwjnpb' }), note('Window', 'p_flat', { by: 'rule', id: 'window_open' })],
    '/people': [{ id: 'u_amy', name: 'Amy' }],
    '/automation/rules': [{ document: { id: 'window_open', name: 'Window left open' } }],
  };
  // The channels and the commands are other cards' (unread.test.mjs).
  answers((_method, path) => said[path] ?? (path.startsWith('/people/') ? refused(500, 'internal') : []));
  const { NotificationsPage } = await load('/src/pages/Notifications.tsx');
  const page = await draw(h(NotificationsPage, {}));
  await settle();
  const row = (title) => page.all((n) => n.is('note') && n.textContent.includes(title))[0].textContent;
  assert.match(row('Letterbox'), /^House · Letterbox/);
  assert.doesNotMatch(row('Letterbox'), /by the rule|letterbox_mail/);
  assert.doesNotMatch(row('Alarm'), /d_x6gugwjnpb/);
  assert.match(row('Wish'), /by Amy/);
  assert.match(row('Window'), /by the rule “Window left open”/);
});
