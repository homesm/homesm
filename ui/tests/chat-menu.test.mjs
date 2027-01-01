// The menu and the phone's bar with chat (app.tsx;
// docs/contracts/api.md, "Menus and presets"): for a person who has chat,
// Chat stands in the place of Notifications, there and on the phone's bar,
// with its badge, and /notifications leads to the row Home; a person without
// chat, and a home with chat off, keep the Notifications page and the menu as
// they were. Chat is hidden by its own id, as every item is.
import assert from 'node:assert/strict';
import { after, before, test } from 'node:test';
import { h } from 'preact';
import { done, draw, load, settle } from './harness.mjs';

let app, system, menu, chatState, notifications;
const ids = (items) => items.map(app.navId);
const admin = { person: { id: 'u_amy', name: 'Amy' }, rights: { home: 'administer' } };
const home = (extra = {}) => ({ name: 'Home', home: 'p_home', version: '0', setup_needed: false, safe_mode: false, time_zone: 'UTC', ...extra });
const hiding = (hidden) => ({ hidden, folded: false, presets: [], not_shown: { menu: hidden, settings: [], home_screen: [] } });

before(async () => {
  system = await load('/src/state/system.ts');
  menu = await load('/src/state/menu.ts');
  chatState = await load('/src/state/chat.ts');
  notifications = (await load('/src/state/notifications.ts')).notifications;
  app = await load('/src/app.tsx');
});
after(done);

/** The menu as it was before chat: every item an administrator sees, and the bar's four with More (shell/bar.ts: for one who may configure the home, Calendar under More). */
const BEFORE = ['home', 'lists', 'calendar', 'plan', 'places', 'automation', 'devices', 'notifications', 'people', 'settings'];
const BAR_BEFORE = ['home', 'lists', 'automation', 'notifications'];

test('with chat off, and for a person without chat, the menu and the phone\'s bar are as they were', () => {
  menu.menu.value = hiding([]);
  // Chat off in the home, the person with chat in their rights.
  system.setSystem(home());
  system.session.value = { ...admin, chat: true };
  assert.deepEqual(ids(app.navShown()), BEFORE);
  assert.deepEqual(ids(app.phoneBar(app.navShown()).bar), BAR_BEFORE);
  // Chat on, the person without it.
  system.setSystem(home({ chat: true }));
  system.session.value = { ...admin, chat: undefined };
  assert.deepEqual(ids(app.navShown()), BEFORE);
  assert.deepEqual(ids(app.phoneBar(app.navShown()).bar), BAR_BEFORE);
  assert.deepEqual(ids(app.phoneBar(app.navShown()).more), ['calendar', 'plan', 'places', 'devices', 'people', 'settings']);
});

test('for a person who has chat, Chat stands in the place of Notifications, in the menu and on the bar, with chat\'s badge', () => {
  menu.menu.value = hiding([]);
  system.setSystem(home({ chat: true }));
  system.session.value = { ...admin, chat: true };
  assert.deepEqual(ids(app.navShown()), BEFORE.map((x) => (x === 'notifications' ? 'chat' : x)));
  // Home, Lists, Chat, Automation and More.
  const { bar, more } = app.phoneBar(app.navShown());
  assert.deepEqual(ids(bar).sort(), ['automation', 'chat', 'home', 'lists']);
  assert.ok(more.length > 0);
  // The badge: conversations with unread, mentions, and notifications whose buttons wait.
  chatState.chatCount.value = { unread: 2, mentions: 1 };
  notifications.value = [{ id: 'n_1', at: '2026-11-24T08:00:00Z', message: 'Close?', importance: 'normal', actions: [{ id: 'y', label: 'Yes' }] }, { id: 'n_2', at: '2026-11-24T08:00:00Z', message: 'Hi', importance: 'normal' }];
  const chatItem = app.navShown().find((n) => app.navId(n) === 'chat');
  assert.equal(chatItem.badge(), 4);
  chatState.chatCount.value = undefined;
  notifications.value = null;
});

test('chat is hidden by its own id, by the person or a preset; hiding notifications hides nothing of chat', () => {
  system.setSystem(home({ chat: true }));
  system.session.value = { ...admin, chat: true };
  menu.menu.value = hiding(['chat']);
  assert.equal(ids(app.navShown()).includes('chat'), false);
  assert.equal(ids(app.navShown()).includes('notifications'), false, 'Notifications does not come back in its place');
  menu.menu.value = hiding(['notifications']);
  assert.equal(ids(app.navShown()).includes('chat'), true);
  // Settings › Menu and a preset list chat among the items to hide, by its id.
  assert.ok(menu.menuItems.value.some((m) => m.id === 'chat'));
  assert.equal(menu.menuItems.value.find((m) => m.id === 'chat').shown(), true);
  system.session.value = { ...admin, chat: undefined };
  assert.equal(menu.menuItems.value.find((m) => m.id === 'chat').shown(), false, 'not offered to a person without chat');
  menu.menu.value = hiding([]);
});

test('/notifications leads a person who has chat to the row Home, and shows the Notifications page to anyone else', async () => {
  const replaced = [];
  const was = globalThis.history.replaceState;
  globalThis.history.replaceState = (_s, _t, url) => replaced.push(url);
  globalThis.dispatchEvent ??= () => true;
  system.setSystem(home({ chat: true }));
  system.session.value = { ...admin, chat: true };
  await draw(h(app.NotificationsRoute, {}));
  await settle();
  assert.deepEqual(replaced, ['/chat/notifications']);
  // Without chat: the Notifications page, as it was, and nothing leads away.
  system.session.value = { ...admin, chat: undefined };
  const drawn = app.NotificationsRoute();
  assert.equal(drawn.type.name, 'Lazy', 'the Notifications page, loaded when first opened (kit/lazy.tsx)');
  assert.notEqual(drawn.type, app.NotificationsRoute);
  system.setSystem(home());
  system.session.value = { ...admin, chat: true };
  assert.equal(app.NotificationsRoute().type.name, 'Lazy', 'with chat off in the home too');
  globalThis.history.replaceState = was;
});
