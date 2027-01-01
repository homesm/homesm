// Chat's pictures (src/chat/remake.ts, Attach.tsx, Picture.tsx and the
// writing field's part of them; docs/development/ui.md, "Chat").
// Node has no canvas and no picture decoder: the
// test stands in for the smallest part of them the page uses. A picture file
// is a Blob that says its size in pixels (`photo`); `createImageBitmap` gives
// that size or fails as a browser fails for a file that is no picture; a
// canvas records what is drawn on it and gives, for `toBlob`, as many bytes
// as the test's `bytes(type, quality, width, height)` says, in the type asked
// for (or PNG for WebP where `webp` is false, as a browser that writes no WebP
// does). What this does not cover: real decoding, a camera's turn
// (`imageOrientation` is only checked to be asked for), the canvas's real
// bytes and that they carry no place or camera data (a canvas writes none:
// the core's own scan is the check of that), the browser's file chooser and
// camera, the native <dialog>'s Escape and focus, and object addresses' memory.
import assert from 'node:assert/strict';
import { after, before, beforeEach, test } from 'node:test';
import { h, render } from 'preact';
import { signal } from '@preact/signals';
import { answers, done, draw, load, openNewest, refused, requests, settle, sockets } from './harness.mjs';

// The browser's local storage, kept for the test.
const kept = new Map();
globalThis.localStorage = { getItem: (k) => kept.get(k) ?? null, setItem: (k, v) => kept.set(k, String(v)), removeItem: (k) => kept.delete(k) };

// ---------------------------------------------------------------- stand-ins

/** Object addresses made and revoked, as the page asked for them. */
const made = [];
const revoked = new Set();
URL.createObjectURL = (b) => {
  const u = `blob:test/${made.length}`;
  made.push({ url: u, blob: b });
  return u;
};
URL.revokeObjectURL = (u) => revoked.add(u);

/** Whether the stand-in canvas writes WebP, and how many bytes it gives. */
let webp = true;
let bytes = (_type, q, w, h) => Math.round(w * h * q * 0.4);
const canvases = [];
const plain = document.createElement;
document.createElement = (name) => {
  if (name !== 'canvas') return plain(name);
  const c = {
    width: 0,
    height: 0,
    drawn: [],
    asked: [],
    getContext: () => ({ fillStyle: '', fillRect() {}, drawImage: (img, _x, _y, w, h) => c.drawn.push({ img, w, h }) }),
    toBlob(done, type, q) {
      c.asked.push({ type, q });
      const t = type === 'image/webp' && !webp ? 'image/png' : type;
      done(new Blob([new Uint8Array(bytes(t, q, c.width, c.height))], { type: t }));
    },
  };
  canvases.push(c);
  return c;
};
/** The photos the page read, each with how it was asked to be read and whether it was let go. */
const bitmaps = [];
globalThis.createImageBitmap = async (file, opts) => {
  if (!file.photo) throw new DOMException('not a picture', 'InvalidStateError');
  const b = { ...file.photo, opts, closed: false, close() {
    this.closed = true;
  } };
  bitmaps.push(b);
  return b;
};
/** A photo file as a camera writes one, its place and camera data in it. */
const photo = (width, height) => Object.assign(new Blob(['\xff\xd8\xff\xe1Exif GPS 51.51N -0.14E Pixel 9'], { type: 'image/jpeg' }), { photo: { width, height }, name: 'IMG_0001.jpg' });

// The steps of the page's history, and Back.
const pushed = [];
let backs = 0;
const onWindow = new Map();
globalThis.addEventListener = (type, f) => onWindow.set(type, [...(onWindow.get(type) ?? []), f]);
globalThis.removeEventListener = (type, f) => onWindow.set(type, (onWindow.get(type) ?? []).filter((x) => x !== f));
globalThis.dispatchEvent = () => true;
history.pushState = (state) => {
  pushed.push(state);
  history.state = state;
};
history.back = () => {
  backs++;
  history.state = null;
  for (const f of onWindow.get('popstate') ?? []) f({ type: 'popstate' });
};
/** Back, as the browser or the phone's Back button does it. */
const back = () => {
  history.state = null;
  for (const f of onWindow.get('popstate') ?? []) f({ type: 'popstate' });
};

// ---------------------------------------------------------------- the page

const E = 'k3m9q2rt7a4x';
const AT = '2026-11-24T08:00:00.000Z';
const socket = () => sockets.at(-1);
const tick = () => new Promise((r) => setImmediate(r));
let remake, shrink, writer, picture, conversation, panel, system, live;

const people = [
  { id: 'u_amy', name: 'Amy', colour: 'teal', admin: true },
  { id: 'u_bob', name: 'Bob', colour: 'amber' },
];
const header = (id, seq, extra = {}) => ({
  id,
  kind: 'direct',
  scope: 'home',
  name: null,
  members: [{ kind: 'person', id: 'u_amy', role: 'member' }, { kind: 'person', id: 'u_bob', role: 'member' }],
  people,
  seq,
  epoch: E,
  expired_before: 0,
  start: 0,
  pins: [],
  mine: { alerts: 'all' },
  ...extra,
});
const msg = (place, extra = {}) => ({ id: `m_${place}`, place, rev: place, wording: place, at: AT, kind: 'text', author: { kind: 'person', id: 'u_bob' }, parts: [{ kind: 'text', text: `m${place}`, alt: `m${place}` }], ...extra });
const withPicture = (place, attachment) => msg(place, { parts: [], attachment: { kind: 'picture', from: 'person', ...attachment } });
const all = (page, test) => page.all(test);
const fileField = (page) => all(page, (n) => n.localName === 'input' && n.attributes.type === 'file')[0];
const button = (page, label) => all(page, (n) => n.localName === 'button' && (n.textContent.trim() === label || n.attributes['aria-label'] === label))[0];
const alerts = (page) => all(page, (n) => n.attributes.role === 'alert').map((n) => n.textContent.trim());
const field = (page) => all(page, (n) => n.localName === 'textarea')[0];
const type = (el, value) => el.fire('input', { currentTarget: { value, selectionStart: value.length } });
const choose = async (page, f) => {
  fileField(page).fire('change', { currentTarget: { files: [f], value: 'C:\\fakepath\\IMG_0001.jpg' } });
  await settle();
};
const send = async (page) => {
  button(page, 'Send').click();
  await settle();
};
/** The writing field of a direct conversation with Bob, alone. */
const writing = (props = {}) => draw(h(writer.Writer, { cv: 'cv_bob', h: header('cv_bob', 3), me: 'u_amy', online: true, endReply() {}, endEdit() {}, epoch: E, ...props }));
const stored = (body, extra = {}) => ({ epoch: E, message: { ...withPicture(4, { id: 'cp_1', small: true, width: 1600, height: 1200 }), author: { kind: 'person', id: 'u_amy' }, parts: body.parts, ...extra } });
/** A picture's bytes as the core serves them. */
const file = (type = 'image/webp', n = 100) => new Response(new Blob([new Uint8Array(n)], { type }), { status: 200, headers: { 'content-type': type } });

before(async () => {
  live = await load('/src/state/live.ts');
  live.places.value = [];
  system = await load('/src/state/system.ts');
  system.session.value = { person: { id: 'u_amy', name: 'Amy' }, rights: { home: 'control' }, chat: true };
  system.setSystem({ name: 'Home', home: 'p_home', version: '0', setup_needed: false, safe_mode: false, time_zone: 'UTC', chat: true });
  remake = await load('/src/chat/remake.ts');
  shrink = await load('/src/kit/shrink.ts');
  writer = await load('/src/chat/Writer.tsx');
  picture = await load('/src/chat/Picture.tsx');
  conversation = await load('/src/chat/Conversation.tsx');
  panel = await load('/src/state/panel.ts');
  live.startEvents();
  socket().open();
});
// When the file ends, every page it drew is taken down and the event connection stops, so that neither a
// page's timers (a message's day, a card's next minute) nor the connection's keep-alive hold the file open.
// Only the timers for leaving a topic run on, at most 10 s, and send nothing.
after(async () => {
  for (const at of [...document.body.childNodes]) render(null, at);
  live.stopEvents();
  await done();
});
beforeEach(() => {
  requests.length = 0;
  // The people are known already: no read of them among the requests.
  system.people.value = [];
  answers(() => ({}));
  webp = true;
  bytes = (_type, q, w, h) => Math.round(w * h * q * 0.4);
  panel.panel.value = null;
  openNewest();
});

// ---------------------------------------------------------------- made anew

test('a photo is made anew on a canvas: at most 1,600 px on its longer side, its small form 320, WebP, and its quality lowered until it is at most 512 KiB and 16 KiB', async () => {
  const before_ = canvases.length;
  const r = await remake.remake(photo(4000, 3000));
  assert.equal(typeof r, 'object');
  assert.deepEqual([r.width, r.height], [1600, 1200]);
  const [big, small] = canvases.slice(before_);
  assert.deepEqual([big.width, big.height], [0, 0], 'the canvas lets its pixels go');
  assert.deepEqual(big.drawn.map((d) => [d.w, d.h]), [[1600, 1200]]);
  assert.deepEqual(small.drawn.map((d) => [d.w, d.h]), [[320, 240]]);
  // 1600 × 1200 × q × 0.4 bytes: 0.86, 0.78 and 0.7 are too large, 0.6 is 460,800 B.
  assert.deepEqual(big.asked.map((a) => a.q), [0.86, 0.78, 0.7, 0.6]);
  assert.equal(r.picture.type, 'image/webp');
  assert.ok(r.picture.size <= remake.PICTURE_MAX);
  assert.ok(r.small.size <= remake.SMALL_MAX);
  // What goes is the canvas's own bytes, never the file's.
  assert.equal((await r.picture.text()).includes('GPS'), false);
  // Read as its camera turned it, and let go.
  assert.deepEqual(bitmaps.at(-1).opts, { imageOrientation: 'from-image' });
  assert.equal(bitmaps.at(-1).closed, true);
});

test('where the browser writes no WebP the picture is a JPEG, and a photo smaller than the limit is not made larger', async () => {
  webp = false;
  const r = await remake.remake(photo(800, 600));
  assert.equal(r.picture.type, 'image/jpeg');
  assert.equal(r.small.type, 'image/jpeg');
  assert.deepEqual([r.width, r.height], [800, 600]);
  assert.deepEqual(shrink.fit(1200, 4000, 1600), { width: 480, height: 1600 });
  assert.deepEqual(shrink.fit(100, 50, 1600), { width: 100, height: 50 });
});

test('a file that is no picture, an empty or a huge one, and a picture that stays too large at every quality are told, not sent', async () => {
  assert.equal(await remake.remake(new Blob(['%PDF-1.7'], { type: 'image/jpeg' })), 'unreadable');
  assert.equal(await remake.remake(new Blob([])), 'unreadable');
  assert.equal(await remake.remake({ size: shrink.FILE_MAX + 1 }), 'too_big');
  bytes = () => remake.PICTURE_MAX + 1;
  assert.equal(await remake.remake(photo(4000, 3000)), 'too_big');
  assert.equal(bitmaps.at(-1).closed, true);
  // The small form alone too large: no picture either.
  bytes = (_t, _q, w) => (w > 400 ? 1000 : remake.SMALL_MAX + 1);
  assert.equal(await remake.remake(photo(4000, 3000)), 'too_big');

  const page = await writing();
  await choose(page, new Blob(['not a picture']));
  assert.deepEqual(alerts(page), ['This file cannot be read as a picture.']);
  bytes = () => remake.PICTURE_MAX + 1;
  await choose(page, photo(4000, 3000));
  assert.deepEqual(alerts(page), ['This picture stays larger than 512 KB. Choose another one.']);
  assert.equal(requests.length, 0);
});

// ---------------------------------------------------------------- sending

test('a picture is offered only while the home answers; chosen, it shows from the device and goes with no words: uploaded with its small form, then the message that names it', async () => {
  const off = await writing({ online: false });
  assert.equal(button(off, 'Add to the message'), undefined, 'no picture, and nothing of the home to link');

  answers((method, path, body) => {
    if (method === 'POST' && path === '/chat/pictures') return { id: 'cp_1', width: 1600, height: 1200 };
    if (method === 'POST' && path === '/chat/conversations/cv_bob/messages') return stored(body);
  });
  const page = await writing();
  // "+" opens a sheet whose first row opens the device's own chooser, in the press itself.
  let opened = 0;
  fileField(page).click = () => opened++;
  button(page, 'Add to the message').click();
  await settle();
  assert.equal(button(page, 'List'), undefined, 'only kinds the person has any of');
  button(page, 'Picture or photo').click();
  assert.equal(opened, 1);
  await settle();
  assert.equal(button(page, 'Picture or photo'), undefined, 'the sheet is gone');
  assert.equal(fileField(page).attributes.accept, 'image/*');
  await choose(page, photo(4000, 3000));
  const preview = all(page, (n) => n.localName === 'img')[0];
  assert.equal(preview.attributes.alt, 'The picture to send');
  const shown = made.find((m) => m.url === preview.attributes.src);
  assert.equal(shown.blob.type, 'image/webp');
  assert.deepEqual(
    requests.filter((r) => r.method !== 'GET'),
    [],
    'nothing leaves the device before Send',
  );

  requests.length = 0;
  await send(page);
  assert.deepEqual(requests.map((r) => `${r.method} ${r.path}`), ['POST /chat/pictures', 'POST /chat/conversations/cv_bob/messages']);
  const form = requests[0].body;
  assert.equal(form.get('picture').size, shown.blob.size);
  assert.equal(form.get('picture').type, 'image/webp');
  assert.ok(form.get('small').size <= remake.SMALL_MAX);
  assert.equal((await form.get('picture').text()).includes('GPS'), false);
  const body = requests[1].body;
  assert.equal(body.picture, 'cp_1');
  assert.deepEqual(body.parts, []);
  assert.match(body.client_id, /^[0-9a-f]{32}$/);
  // Sent: the preview is gone, and so are its bytes.
  assert.equal(all(page, (n) => n.localName === 'img').length, 0);
  assert.ok(revoked.has(shown.url));
});

test('a picture with words, in reply, written at a wall panel: "Who is writing?" is asked before it is uploaded, and the message goes with via', async () => {
  answers((method, path, body) => {
    if (path === '/chat/pictures') return { id: 'cp_2' };
    if (path.endsWith('/messages')) return stored(body);
  });
  const asked = [];
  const page = await writing({
    replying: { to: 'm_3', label: 'Bob: m3', home: false },
    panel: 'pn_kitchen',
    who: async () => {
      asked.push(requests.length);
      return { panel: 'pn_kitchen', as: 'u_amy' };
    },
  });
  await choose(page, photo(1000, 1000));
  type(field(page), 'The garden');
  await settle();
  await send(page);
  assert.deepEqual(asked, [0]);
  const body = requests.find((r) => r.path.endsWith('/messages')).body;
  assert.deepEqual(body.parts, [{ kind: 'text', text: 'The garden' }]);
  assert.equal(body.reply_to, 'm_3');
  assert.deepEqual(body.via, { panel: 'pn_kitchen', as: 'u_amy' });
  assert.equal(body.picture, 'cp_2');
});

test('words typed while a picture is sent stay in the field, and only the words sent with it go', async () => {
  let go;
  const held = new Promise((r) => (go = r));
  answers((method, path, body) => {
    if (path === '/chat/pictures') return held.then(() => ({ id: 'cp_5' }));
    if (path.endsWith('/messages')) return stored(body);
  });
  const page = await writing();
  await choose(page, photo(1000, 1000));
  type(field(page), 'The garden');
  await settle();
  await send(page);
  // While it uploads, the person goes on writing.
  type(field(page), 'The garden, and the shed');
  await settle();
  go();
  await settle();
  assert.deepEqual(requests.find((r) => r.path.endsWith('/messages')).body.parts, [{ kind: 'text', text: 'The garden' }]);
  const f = field(page);
  assert.equal(f.value ?? f.attributes.value, ', and the shed');
  const draftOf = (cv) => JSON.parse([...kept].find(([k]) => k.startsWith('homesm.chat.drafts.'))?.[1] ?? '{}')[cv];
  assert.equal(draftOf('cv_bob'), ', and the shed', 'kept as the draft too');
  // Words sent changed meanwhile: the whole field stays, nothing typed is lost.
  let go2;
  const held2 = new Promise((r) => (go2 = r));
  answers((method, path, body) => (path === '/chat/pictures' ? held2.then(() => ({ id: 'cp_7' })) : path.endsWith('/messages') ? stored(body) : {}));
  type(field(page), 'Shed');
  await settle();
  await choose(page, photo(1000, 1000));
  await send(page);
  type(field(page), 'The shed, at last');
  await settle();
  go2();
  await settle();
  assert.deepEqual(requests.filter((r) => r.path.endsWith('/messages')).at(-1).body.parts, [{ kind: 'text', text: 'Shed' }]);
  const f1 = field(page);
  assert.equal(f1.value ?? f1.attributes.value, 'The shed, at last');
  // Nothing typed meanwhile: the field is empty after it, as after any message.
  const page2 = await writing({ cv: 'cv_bob2' });
  answers((method, path, body) => (path === '/chat/pictures' ? { id: 'cp_6' } : path.endsWith('/messages') ? stored(body) : {}));
  await choose(page2, photo(1000, 1000));
  type(field(page2), 'Only this');
  await settle();
  await send(page2);
  const f2 = field(page2);
  assert.equal(f2.value ?? f2.attributes.value, '');
});

test('an upload can be stopped: nothing is written, the picture stays, and Send sends it after all', async () => {
  let hold = true;
  answers((method, path, body) => {
    if (path === '/chat/pictures') return hold ? new Promise(() => {}) : { id: 'cp_3' };
    if (path.endsWith('/messages')) return stored(body);
  });
  const page = await writing();
  await choose(page, photo(2000, 1000));
  button(page, 'Send').click();
  await settle();
  assert.match(page.textContent, /Sending the picture…/);
  assert.equal(button(page, 'Add to the message'), undefined, 'no other picture while one goes');
  button(page, 'Stop').click();
  await settle();
  assert.doesNotMatch(page.textContent, /Sending the picture/);
  assert.deepEqual(alerts(page), []);
  assert.ok(all(page, (n) => n.localName === 'img').length, 'the picture stays');
  assert.equal(requests.some((r) => r.path.endsWith('/messages')), false);
  hold = false;
  await send(page);
  assert.deepEqual(requests.map((r) => r.path), ['/chat/pictures', '/chat/pictures', '/chat/conversations/cv_bob/messages']);
});

test('the limits\' refusals are said in words, and a message refused for pace goes again with the same key and the picture kept, uploaded once', async () => {
  const page = await writing();
  await choose(page, photo(1600, 1600));
  const said = async (refusal) => {
    answers((_m, path) => (path === '/chat/pictures' ? refusal : {}));
    await send(page);
    return alerts(page);
  };
  assert.deepEqual(await said(refused(413, 'too_large')), ['The hub takes pictures of at most 512 KB, and this one is larger.']);
  // Known by its code, as the contract names it, whatever the status; and by 413 from something in front of the hub.
  assert.deepEqual(await said(refused(400, 'too_large')), ['The hub takes pictures of at most 512 KB, and this one is larger.']);
  assert.deepEqual(await said({ refusedWith: 413, error: { code: 'internal', message: '' } }), ['The hub takes pictures of at most 512 KB, and this one is larger.']);
  assert.deepEqual(await said({ refusedWith: 429, error: { code: 'limit_reached', limit: 'chat_uploads', retry_after_s: 3, message: '' } }), ['The hub is taking other pictures. Try again in 3 s.']);
  assert.deepEqual(await said({ refusedWith: 429, error: { code: 'limit_reached', limit: 'chat_uploads', message: '' } }), ['Five of your pictures are not in a message yet. Try again in a few minutes.']);
  assert.deepEqual(await said(refused(507, 'storage_low')), ['The hub has no room left for chat.']);
  assert.deepEqual(await said(refused(400, 'invalid')), ['The hub did not take this picture.']);

  requests.length = 0;
  let pace = true;
  answers((_m, path, body) => {
    if (path === '/chat/pictures') return { id: 'cp_4' };
    if (pace) return { refusedWith: 429, error: { code: 'limit_reached', limit: 'chat_pace', retry_after_s: 2, message: '' } };
    return stored(body);
  });
  await send(page);
  assert.deepEqual(alerts(page), ['You are writing fast. Try again in 2 s.']);
  pace = false;
  await send(page);
  assert.deepEqual(requests.map((r) => r.path), ['/chat/pictures', '/chat/conversations/cv_bob/messages', '/chat/conversations/cv_bob/messages']);
  assert.equal(requests[1].body.client_id, requests[2].body.client_id);
  assert.equal(requests[2].body.picture, 'cp_4');
  assert.equal(all(page, (n) => n.localName === 'img').length, 0);
});

test('a picture the core kept for longer than its 10 minutes unused is uploaded again, and a message with a picture keeps the limit of its words', async () => {
  const attach = await load('/src/chat/Attach.tsx');
  const toasts = (await load('/src/state/toasts.ts')).toasts;
  let pace = true;
  answers((_m, path, body) => {
    if (path === '/chat/pictures') return { id: 'cp_11' };
    if (pace) return { refusedWith: 429, error: { code: 'limit_reached', limit: 'chat_pace', retry_after_s: 2, message: '' } };
    return stored(body);
  });
  const page = await writing();
  await choose(page, photo(1000, 1000));
  await send(page);
  pace = false;
  const now = Date.now;
  Date.now = () => now() + attach.UNUSED_MS + 1;
  try {
    await send(page);
  } finally {
    Date.now = now;
  }
  assert.deepEqual(requests.map((r) => r.path), ['/chat/pictures', '/chat/conversations/cv_bob/messages', '/chat/pictures', '/chat/conversations/cv_bob/messages']);

  requests.length = 0;
  toasts.value = [];
  await choose(page, photo(1000, 1000));
  type(field(page), 'x'.repeat(4001));
  await settle();
  await send(page);
  assert.equal(requests.length, 0);
  assert.match(toasts.value.map((x) => x.text).join(' '), /at most 4,000 characters/);
});

test('a picture taken away, or another chosen in its place, lets its bytes go; the field asks for the home when it stopped answering', async () => {
  const on = signal(true);
  const page = await draw(h(() => h(writer.Writer, { cv: 'cv_bob', h: header('cv_bob', 3), me: 'u_amy', online: on.value, endReply() {}, endEdit() {}, epoch: E })));
  await choose(page, photo(1000, 800));
  const first = all(page, (n) => n.localName === 'img')[0].attributes.src;
  await choose(page, photo(900, 800));
  const second = all(page, (n) => n.localName === 'img')[0].attributes.src;
  assert.notEqual(first, second);
  assert.ok(revoked.has(first));
  on.value = false;
  await settle();
  assert.equal(button(page, 'Add to the message'), undefined);
  await send(page);
  assert.deepEqual(alerts(page), ['A picture needs the home to answer.']);
  assert.equal(requests.length, 0);
  button(page, 'Take the picture away').click();
  await settle();
  assert.ok(revoked.has(second));
  assert.equal(all(page, (n) => n.localName === 'img').length, 0);
});

test('in a conversation the sent picture shows as a message of its own', async () => {
  answers((method, path, body) => {
    if (path === '/chat/pictures') return { id: 'cp_9', width: 1600, height: 1200 };
    if (path.endsWith('/messages') && method === 'POST') return { epoch: E, message: { ...stored(body).message, id: 'm_4', attachment: { kind: 'picture', from: 'person', id: 'cp_9', small: true, width: 1600, height: 1200 } } };
    if (path === '/chat/pictures/cp_9/small') return file();
  });
  const page = await draw(h(conversation.ConversationPage, { cv: 'cv_bob' }));
  await tick();
  socket().say({ type: 'state', topic: 'chat:cv_bob', data: { epoch: E, conversation: header('cv_bob', 3), messages: [msg(3)], more: false, expired_before: 0 } });
  await settle();
  await choose(page, photo(4000, 3000));
  await send(page);
  const pic = all(page, (n) => n.localName === 'button' && n.is('chat-pic'))[0];
  assert.ok(pic, 'the message with its picture is in the list');
  assert.match(all(pic, (n) => n.localName === 'img')[0].attributes.alt, /^Picture from Amy, /);
});

// ---------------------------------------------------------------- shown

/** A picture message drawn on its own, as it changes. */
async function shownPicture(m) {
  const cur = signal(m);
  const page = await draw(h(() => h(picture.Picture, { m: cur.value, from: 'Bob' })));
  await settle();
  return { page, cur };
}

test('the small form is fetched with the session and shown inline with its text; a tap shows the whole picture in a view of the page, with the writer, the time and Save, never a new tab', async () => {
  const asked = [];
  const real = globalThis.fetch;
  globalThis.fetch = (url, init) => {
    asked.push({ url, init });
    return real(url, init);
  };
  answers((_m, path) => (path.endsWith('/small') ? file('image/webp', 10) : file('image/jpeg', 500)));
  const { page } = await shownPicture(withPicture(5, { id: 'cp_5', small: true, width: 1600, height: 1200 }));
  globalThis.fetch = real;
  assert.equal(asked[0].url, '/api/v1/chat/pictures/cp_5/small');
  assert.equal(asked[0].init.credentials, 'same-origin');
  const img = all(page, (n) => n.localName === 'img')[0];
  assert.match(img.attributes.alt, /^Picture from Bob, 0?8:00/);
  assert.match(img.attributes.src, /^blob:/);
  assert.equal(all(page, (n) => n.attributes.target === '_blank').length, 0);

  const opener = all(page, (n) => n.localName === 'button' && n.is('chat-pic'))[0];
  let focused = 0;
  opener.focus = () => focused++;
  opener.click();
  // The view is a part of its own, loaded when a picture is first opened.
  await settle(400);
  const view = all(page, (n) => n.localName === 'dialog')[0];
  assert.ok(view.open);
  assert.match(view.textContent, /Bob, 0?8:00/);
  assert.ok(requests.some((r) => r.path === '/chat/pictures/cp_5'));
  const whole = all(view, (n) => n.localName === 'img')[0];
  assert.equal(whole.attributes.alt, img.attributes.alt);
  const save = all(view, (n) => n.localName === 'a')[0];
  assert.equal(save.textContent.trim(), 'Save to this device');
  assert.equal(save.attributes.download, 'picture-cp_5.jpg');
  assert.equal(save.attributes.href, whole.attributes.src);
  assert.deepEqual(pushed.at(-1), { chatPicture: 'cp_5' });

  // Escape: the browser closes the dialog. The step of history it stood on is taken back, the whole picture let go, the focus given back.
  const backsBefore = backs;
  view.close();
  view.fire('close');
  await settle();
  assert.equal(all(page, (n) => n.localName === 'dialog').length, 0);
  assert.equal(backs, backsBefore + 1);
  assert.ok(revoked.has(whole.attributes.src));
  assert.equal(revoked.has(img.attributes.src), false, 'the small form stays while the message shows');
  assert.equal(focused, 1);

  // A tap outside the picture.
  opener.click();
  await settle();
  const again = all(page, (n) => n.localName === 'dialog')[0];
  again.fire('click', { target: again });
  await settle();
  assert.equal(all(page, (n) => n.localName === 'dialog').length, 0);

  // Back.
  opener.click();
  await settle();
  const backsNow = backs;
  back();
  await settle();
  assert.equal(all(page, (n) => n.localName === 'dialog').length, 0);
  assert.equal(backs, backsNow, 'Back took the step itself');
  assert.equal(focused, 3);
});

test('a picture the core no longer keeps (410) or one from a camera the reader may not see (403) is said in words; a picture removed or expired lets its bytes go', async () => {
  answers(() => refused(410, 'not_found'));
  const a = await shownPicture(withPicture(6, { id: 'cp_6', small: true }));
  assert.match(a.page.textContent, /Picture no longer kept/);
  answers(() => refused(403, 'forbidden'));
  const b = await shownPicture(withPicture(7, { id: 'cp_7', from: 'camera' }));
  assert.match(b.page.textContent, /A picture from a camera you cannot see/);
  assert.doesNotMatch(b.page.textContent, /cp_7/);

  answers(() => file());
  const c = await shownPicture(withPicture(8, { id: 'cp_8', small: true }));
  const src = all(c.page, (n) => n.localName === 'img')[0].attributes.src;
  c.cur.value = withPicture(8, { id: 'cp_8', small: true, gone: true });
  await settle();
  assert.match(c.page.textContent, /Picture no longer kept/);
  assert.ok(revoked.has(src));

  const mark = made.length;
  const d = await shownPicture(withPicture(9, { id: 'cp_9', small: true }));
  d.page.all((n) => n.localName === 'button' && n.is('chat-pic'))[0].click();
  await settle();
  const open = made.slice(mark).map((m) => m.url);
  // Removed while its view is open: the view goes, and with it every address of its bytes.
  d.cur.value = msg(9, { removed: true, parts: [] });
  await settle();
  assert.equal(all(d.page, (n) => n.localName === 'dialog').length, 0);
  assert.equal(open.length, 2, 'the small form and the whole picture');
  assert.ok(open.every((u) => revoked.has(u)));
});

test('a camera\'s still is fetched once, whole, and its view uses it; its states coming and no answer; at a wall panel the panel is named and nothing is saved', async () => {
  panel.panel.value = { page: '', id: 'pn_kitchen' };
  openNewest();
  answers(() => file('image/jpeg'));
  const coming = await shownPicture(msg(10, { author: { kind: 'home' }, attachment: { kind: 'picture', from: 'camera', state: 'coming' } }));
  assert.match(coming.page.textContent, /The camera's picture is coming…/);
  coming.cur.value = msg(10, { author: { kind: 'home' }, attachment: { kind: 'picture', from: 'camera', state: 'no_answer' } });
  await settle();
  assert.match(coming.page.textContent, /The camera did not answer/);

  requests.length = 0;
  coming.cur.value = msg(10, { author: { kind: 'home' }, attachment: { kind: 'picture', from: 'camera', id: 'cp_10', width: 1920, height: 1080 } });
  await settle();
  assert.deepEqual(requests.map((r) => r.path), ['/chat/pictures/cp_10?panel=pn_kitchen']);
  coming.page.all((n) => n.localName === 'button' && n.is('chat-pic'))[0].click();
  await settle();
  const view = all(coming.page, (n) => n.localName === 'dialog')[0];
  assert.ok(all(view, (n) => n.localName === 'img').length);
  assert.equal(requests.length, 1, 'the still is not fetched again');
  assert.equal(all(view, (n) => n.localName === 'a').length, 0, 'no Save at a wall panel');
});

test('at a wall panel a still the picture routes refuse there is shown as a picture from a camera it cannot see, naming no camera', async () => {
  panel.panel.value = { page: '', id: 'pn_kitchen' };
  openNewest();
  // The sign-in may see the doorbell, but its card is not on the screen this panel shows.
  answers((_m, path) => (path.includes('?panel=pn_kitchen') ? refused(403, 'forbidden') : file('image/jpeg')));
  const { page } = await shownPicture(msg(11, { author: { kind: 'home' }, attachment: { kind: 'picture', from: 'camera', id: 'cp_11', width: 1920, height: 1080 } }));
  // Pictures drawn by the tests before ask again with the panel named: only this one's requests count.
  assert.deepEqual(requests.map((r) => r.path).filter((p) => p.startsWith('/chat/pictures/cp_11')), ['/chat/pictures/cp_11?panel=pn_kitchen']);
  assert.match(page.textContent, /A picture from a camera you cannot see/);
  assert.doesNotMatch(page.textContent, /cp_11|doorbell/i);
  assert.equal(all(page, (n) => n.localName === 'img' || (n.localName === 'button' && n.is('chat-pic'))).length, 0, 'nothing to open');
});

test('a camera\'s still the reader may not see arrives live as hidden: said in words, and never fetched', async () => {
  const page = await draw(h(conversation.ConversationPage, { cv: 'cv_door' }));
  await tick();
  const ring = (rev, attachment) => msg(4, { rev, author: { kind: 'home' }, parts: [{ kind: 'text', text: 'Someone at the door', alt: 'Someone at the door' }], attachment: { kind: 'picture', from: 'camera', ...attachment } });
  socket().say({ type: 'state', topic: 'chat:cv_door', data: { epoch: E, conversation: header('cv_door', 4), messages: [msg(3), ring(4, { state: 'coming' })], more: false, expired_before: 0 } });
  await settle();
  assert.match(page.textContent, /The camera's picture is coming…/);
  requests.length = 0;
  socket().say({ type: 'changed', topic: 'chat:cv_door', data: { epoch: E, seq: 5, message: ring(5, { hidden: true }) } });
  await settle();
  assert.match(page.textContent, /A picture from a camera you cannot see/);
  assert.doesNotMatch(page.textContent, /The camera's picture is coming/);
  assert.deepEqual(requests.filter((r) => r.path.startsWith('/chat/pictures')), []);
});

test('a picture is fetched only while it is in or near the view, and its bytes are let go when it leaves it; what the core refused stays said', async () => {
  // The browser's IntersectionObserver, as the test moves the picture in and out of view.
  const observers = [];
  globalThis.IntersectionObserver = class {
    constructor(f, opts) {
      this.f = f;
      this.opts = opts;
      observers.push(this);
    }
    observe(el) {
      this.el = el;
    }
    disconnect() {
      this.el = undefined;
    }
  };
  const seen = async (io, yes) => {
    io.f([{ target: io.el, isIntersecting: yes }]);
    await settle();
  };
  try {
    requests.length = 0;
    answers(() => file());
    const mark = made.length;
    const { page } = await shownPicture(withPicture(12, { id: 'cp_12', small: true, width: 1600, height: 1200 }));
    const io = observers.at(-1);
    assert.equal(io.opts.rootMargin, '50% 0px');
    // Pictures drawn by the tests before stay drawn: only this one's requests count.
    const of = (cp) => requests.filter((r) => r.path.startsWith(`/chat/pictures/${cp}`)).map((r) => r.path);
    assert.deepEqual(of('cp_12'), [], 'not fetched out of view');
    assert.ok(all(page, (n) => n.is('chat-pic-wait')).length, 'its place is kept');
    await seen(io, true);
    assert.deepEqual(of('cp_12'), ['/chat/pictures/cp_12/small']);
    const src = all(page, (n) => n.localName === 'img')[0].attributes.src;
    assert.ok(made.slice(mark).some((m) => m.url === src));
    await seen(io, false);
    assert.ok(revoked.has(src), 'out of view, its bytes go');
    assert.equal(all(page, (n) => n.localName === 'img').length, 0);
    await seen(io, true);
    assert.equal(of('cp_12').length, 2, 'back in view, fetched again');

    requests.length = 0;
    answers(() => refused(410, 'not_found'));
    const g = await shownPicture(withPicture(13, { id: 'cp_13', small: true }));
    const gio = observers.at(-1);
    await seen(gio, true);
    assert.match(g.page.textContent, /Picture no longer kept/);
    assert.equal(gio.el !== undefined, true, 'still watched while it says so');
    await seen(gio, false);
    await seen(gio, true);
    assert.match(g.page.textContent, /Picture no longer kept/);
    assert.equal(of('cp_13').length, 1, 'a picture no longer kept is not asked for again');
  } finally {
    delete globalThis.IntersectionObserver;
  }
});

test('an upload still going when the field shows another conversation is stopped, and no message is written', async () => {
  let stopping;
  const real = globalThis.fetch;
  globalThis.fetch = (url, init) => {
    if (String(url).endsWith('/chat/pictures')) stopping = init.signal;
    return real(url, init);
  };
  try {
    answers((_m, path) => (path === '/chat/pictures' ? new Promise(() => {}) : {}));
    const cv = signal('cv_bob');
    const page = await draw(h(() => h(writer.Writer, { cv: cv.value, h: header(cv.value, 3), me: 'u_amy', online: true, endReply() {}, endEdit() {}, epoch: E })));
    await choose(page, photo(1000, 1000));
    requests.length = 0;
    button(page, 'Send').click();
    await settle();
    assert.equal(stopping.aborted, false);
    cv.value = 'cv_cy';
    await settle();
    assert.equal(stopping.aborted, true);
    assert.equal(requests.some((r) => r.path.endsWith('/messages')), false);
    assert.doesNotMatch(page.textContent, /Sending the picture/);
  } finally {
    globalThis.fetch = real;
  }
});
