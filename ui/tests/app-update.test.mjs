// HomeSM's own update, Settings › Updates and the notice on the other pages
// (docs/development/ui.md, "Updates of HomeSM"): what is new, the one
// question before anything is downloaded, the steps, the restart, how it
// ended, and what there is instead where HomeSM does not install it.
import assert from 'node:assert/strict';
import { after, before, beforeEach, test } from 'node:test';
import { h } from 'preact';
import { answers, done, draw, load, refused, requests, settle } from './harness.mjs';

const NOTES = 'https://github.com/homesm/homesm/releases/tag/v0.2.0';
const available = (x) => ({ version: '0.2.0', build: '9c41d7e', released: '2026-11-12T09:00:00.000Z', notes: NOTES, changes: '- The calendar shows a week on a phone.\n- Lists open faster.', bytes: 34393702, minutes: 2, ...x });
const state = (x) => ({ installed: { version: '0.1.0', build: '5728ccb' }, installed_as: 'archive', installs_itself: true, channel: 'stable', automatic: true, checked: new Date().toISOString(), ...x });
const last = (x) => ({ version: '0.2.0', build: '9c41d7e', at: new Date().toISOString(), ...x });

let Page, app, dialog, live, toasts, now, asked;
before(async () => {
  app = await load('/src/app.tsx');
  Page = (await load('/src/pages/settings/AppUpdate.tsx')).AppUpdateSection;
  dialog = await load('/src/kit/dialog.tsx');
  live = await load('/src/state/live.ts');
  toasts = (await load('/src/state/toasts.ts')).toasts;
  const system = await load('/src/state/system.ts');
  system.setSystem({ name: 'Home', version: '0.1.0', setup_needed: false, safe_mode: false, time_zone: 'UTC', languages: ['en'] });
  system.session.value = { person: { id: 'u_amy', name: 'Amy' }, rights: { home: 'administer' }, installation: { rights: 'administer' } };
});
after(done);
beforeEach(() => {
  requests.length = 0;
  toasts.value = [];
  live.update.value = undefined;
  asked = undefined;
  answers((method, path, body) => {
    if (path === '/system/update/install') return (asked = body) && { ...now, install: { version: body.version, build: body.build, state: 'downloading', bytes_done: 0, bytes_total: 34393702 } };
    if (method === 'PATCH') return (now = { ...now, ...body, available: undefined });
    return now;
  });
});

const page = async (x) => {
  now = state(x);
  const drawn = await draw(h('div', null, h(Page, {}), h(dialog.ConfirmHost, {})));
  await settle();
  return drawn;
};
const button = (at, name) => at.all((n) => n.localName === 'button' && n.textContent === name)[0];
const link = (at, name) => at.all((n) => n.localName === 'a' && n.textContent === name)[0];
const press = async (at, name) => {
  const b = button(at, name);
  assert.ok(b, `${name} in: ${at.textContent}`);
  b.click();
  await settle();
};
const sent = () => requests.filter((r) => r.method !== 'GET').map((r) => `${r.method} ${r.path}`);

test('opening the page looks, and says what runs and that nothing newer is there', async () => {
  const p = await page();
  assert.deepEqual(sent(), ['POST /system/update/check']);
  assert.match(p.textContent, /Version 0\.1\.0 is installed\./);
  assert.match(p.textContent, /Last looked/);
  assert.match(p.textContent, /HomeSM is up to date\./);
  assert.equal(button(p, 'Update'), undefined);
});

test('a newer version says what is new, asks once, and only then installs', async () => {
  const p = await page({ available: available() });
  assert.match(p.textContent, /Version 0\.2\.0 is available/);
  assert.deepEqual(p.all((n) => n.localName === 'li').map((n) => n.textContent), ['The calendar shows a week on a phone.', 'Lists open faster.']);
  assert.equal(link(p, 'Full release notes').attributes.href, NOTES);
  await press(p, 'Update');
  const question = p.all((n) => n.localName === 'dialog')[0];
  assert.match(question.textContent, /Update HomeSM to version 0\.2\.0\?/);
  assert.match(question.textContent.replace(/\s/g, ' '), /Downloads 34 MB and takes about 2 minutes\. At the end HomeSM restarts, and the app is away for a moment\./);
  assert.equal(asked, undefined);
  await press(question, 'Not now');
  assert.equal(asked, undefined);
  await press(p, 'Update');
  await press(p.all((n) => n.localName === 'dialog')[0], 'Update');
  assert.deepEqual(asked, { version: '0.2.0', build: '9c41d7e' });
  assert.match(p.textContent, /Downloading version 0\.2\.0…/);
  assert.equal(button(p, 'Update'), undefined);
  assert.equal(button(p, 'Look for updates now'), undefined);
});

test('a refused install says why and leaves the offer', async () => {
  const p = await page({ available: available() });
  answers((_method, path) => (path === '/system/update/install' ? refused(409, 'conflict') : now));
  await press(p, 'Update');
  await press(p.all((n) => n.localName === 'dialog')[0], 'Update');
  assert.equal(toasts.value.length, 1);
  assert.ok(button(p, 'Update'));
});

test('the notes are text: markup in them shows as it was written', async () => {
  const p = await page({ available: available({ changes: 'Mostly <b>small</b> things.\n\n- One\n- <img src=x>\nAnd [more](javascript:alert(1)).' }) });
  assert.match(p.textContent, /Mostly <b>small<\/b> things\./);
  assert.deepEqual(p.all((n) => n.localName === 'li').map((n) => n.textContent), ['One', '<img src=x>']);
  assert.equal(p.all((n) => n.localName === 'b' || n.localName === 'img').length, 0);
  assert.equal(p.all((n) => n.localName === 'a').length, 1);
});

test('long notes are folded until asked for, a few lines more are not', async () => {
  const points = (n) => Array.from({ length: n }, (_, i) => `- Change ${i + 1}.`).join('\n');
  let p = await page({ available: available({ changes: points(30) }) });
  assert.equal(p.all((n) => n.localName === 'li').length, 10);
  await press(p, 'Show more');
  assert.equal(p.all((n) => n.localName === 'li').length, 30);
  assert.equal(button(p, 'Show more'), undefined);
  p = await page({ available: available({ changes: points(12) }) });
  assert.equal(p.all((n) => n.localName === 'li').length, 12);
  assert.equal(button(p, 'Show more'), undefined);
});

test('the Android app downloads the new file, and any other HomeSM only tells', async () => {
  const download = 'https://github.com/homesm/homesm/releases/download/v0.2.0/homesm-server-0.2.0-android.apk';
  let p = await page({ installed_as: 'android_app', installs_itself: false, available: available({ download }) });
  assert.equal(link(p, 'Download').attributes.href, download);
  assert.match(p.textContent, /Android asks you before it installs the new version\./);
  assert.equal(button(p, 'Update'), undefined);
  p = await page({ installed_as: 'unknown', installs_itself: false, available: available({ bytes: undefined, minutes: undefined }) });
  assert.match(p.textContent, /Version 0\.2\.0 is available/);
  assert.equal(button(p, 'Update') ?? link(p, 'Download'), undefined);
});

test('a release without a file for this machine says so', async () => {
  const p = await page({ available: available({ bytes: undefined, minutes: undefined }) });
  assert.match(p.textContent, /This release has no file for this machine/);
  assert.equal(button(p, 'Update'), undefined);
});

test('an update that failed says why in words, and is offered again', async () => {
  for (const [reason, words] of [
    ['download', 'The download did not work.'],
    ['storage', 'Check the free space.'],
    ['not_started', 'The new version could not be started on this machine.'],
  ]) {
    const p = await page({ available: available(), last: last({ outcome: 'failed', reason, detail: 'the connection ended after 12582912 bytes' }) });
    assert.match(p.textContent, /Version 0\.2\.0 was not installed/);
    assert.ok(p.textContent.includes(words), p.textContent);
    assert.ok(!p.textContent.includes('12582912'));
    assert.ok(button(p, 'Update'));
  }
});

test('after an update the page says when the version was installed', async () => {
  const p = await page({ installed: { version: '0.2.0', build: '9c41d7e' }, last: last({ outcome: 'installed' }) });
  assert.match(p.textContent, /Version 0\.2\.0 was installed/);
  assert.ok(!p.textContent.includes('is installed.'), p.textContent);
});

test('why nothing can be offered, and the channel', async () => {
  let p = await page({ checked: undefined, problem: { code: 'off', message: 'HomeSM was started with no address for its updates' } });
  assert.match(p.textContent, /started with updates turned off/);
  assert.equal(p.all((n) => n.localName === 'select').length, 0);
  p = await page({ problem: { code: 'unreachable', message: 'no route' } });
  assert.match(p.textContent, /HomeSM could not look for updates just now\. Try again later\./);
  p = await page({ problem: { code: 'refused', word: 'channel', message: 'the file is for the dev channel' } });
  assert.match(p.textContent, /did not pass HomeSM’s checks/);
  assert.match(p.textContent, /Finished versions\. The right choice for most homes\./);
  requests.length = 0;
  const select = p.all((n) => n.localName === 'select')[0];
  select.value = 'beta';
  select.fire('change');
  await settle();
  assert.deepEqual(requests.map((r) => [r.method, r.path, r.body]), [['PATCH', '/system/update', { channel: 'beta' }]]);
  assert.match(p.textContent, /New versions a little earlier\./);
});

test('with the look by itself turned off, opening the page looks for nothing, and the button still does', async () => {
  const p = await page();
  const on = p.all((n) => n.attributes?.role === 'switch')[0];
  assert.match(p.textContent, /Look for new versions automatically\s*HomeSM looks for a new version of itself once a day and when this page is opened\./);
  assert.equal(String(on.attributes['aria-checked'] ?? on.getAttribute('aria-checked')), 'true');
  requests.length = 0;
  on.click();
  await settle();
  assert.deepEqual(requests.map((r) => [r.method, r.path, r.body]), [['PATCH', '/system/update', { automatic: false }]]);
  assert.doesNotMatch(p.textContent, /once a day/);
  // Looked a moment ago: what that found still stands.
  assert.match(p.textContent, /HomeSM is up to date\./);

  // Opened again days later: nothing is asked for, and nothing is claimed.
  requests.length = 0;
  live.update.value = undefined;
  const later = await page({ automatic: false, checked: new Date(Date.now() - 3 * 86400_000).toISOString() });
  assert.deepEqual(sent(), []);
  assert.match(later.textContent, /Last looked 3 days ago/);
  assert.doesNotMatch(later.textContent, /up to date/);
  now = state({ automatic: false });
  await press(later, 'Look for updates now');
  assert.deepEqual(sent(), ['POST /system/update/check']);
  assert.match(later.textContent, /HomeSM is up to date\./);
});

test('while HomeSM restarts the page waits, and loads again once it answers', async () => {
  await page({ available: available() });
  let answered = 0;
  let loaded = 0;
  location.reload = () => loaded++;
  answers((_method, path) => (path === '/health' && ++answered === 1 ? refused(503, 'service_unavailable') : now));
  live.update.value = { ...now, install: { version: '0.2.0', build: '9c41d7e', state: 'restarting' } };
  await settle();
  assert.equal(app.restarting.value, 'restart');
  await settle(1300);
  assert.equal(loaded, 0);
  await settle(1300);
  assert.equal(loaded, 1);
  app.restarting.value = false;
});
